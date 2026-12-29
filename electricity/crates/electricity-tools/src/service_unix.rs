//! What `service` asks of a Unix: `/proc` where there is one, `ps`, `lsof` and
//! `sysctl` elsewhere, and signals to a process group.

use super::imp::runtime_error;
use crate::{CheckResult, ToolError};
use std::fs;
use std::io;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

const HELPER_TIMEOUT: Duration = Duration::from_secs(10);

fn is_linux_proc() -> bool {
    Path::new("/proc/self/stat").exists()
}

/// `core/cancellation.py`'s own locale/zone-independent helper env.
/// Runs on a dedicated OS thread, never the caller's: every call site
/// that can run on the async runtime's own thread (as opposed to a
/// `TeardownOnCancel::drop` dedicated thread, which can block freely)
/// reaches this through `tokio::task::spawn_blocking`. A `ps`/`lsof`
/// that outlives [`HELPER_TIMEOUT`] is killed outright, not merely
/// abandoned.
fn helper(cmd: &[&str]) -> Option<(String, bool)> {
    let owned: Vec<String> = cmd.iter().map(|s| s.to_string()).collect();
    let (tx, rx) = std::sync::mpsc::channel();
    let (pid_tx, pid_rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut command = Command::new(&owned[0]);
        command.args(&owned[1..]);
        command.env("LC_ALL", "C");
        command.env("TZ", "UTC");
        command.stdin(Stdio::null());
        command.stdout(Stdio::piped());
        command.stderr(Stdio::piped());
        match command.spawn() {
            Ok(child) => {
                let _ = pid_tx.send(child.id());
                let _ = tx.send(child.wait_with_output());
            }
            Err(e) => {
                let _ = tx.send(Err(e));
            }
        }
    });
    match rx.recv_timeout(HELPER_TIMEOUT) {
        Ok(Ok(output)) => Some((
            String::from_utf8_lossy(&output.stdout).into_owned(),
            output.status.success(),
        )),
        _ => {
            if let Ok(pid) = pid_rx.try_recv() {
                unsafe {
                    libc::kill(pid as libc::pid_t, libc::SIGKILL);
                }
            }
            None
        }
    }
}

fn pid_exists(pid: u32) -> bool {
    let ret = unsafe { libc::kill(pid as libc::pid_t, 0) };
    if ret == 0 {
        return true;
    }
    io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH)
}

/// `core/cancellation.py::boot_time`.
pub(super) fn boot_time() -> Result<i64, ToolError> {
    if is_linux_proc() {
        let text = fs::read_to_string("/proc/stat")
            .map_err(|e| runtime_error(format!("service: cannot read /proc/stat: {e}")))?;
        for line in text.lines() {
            if let Some(rest) = line.strip_prefix("btime ") {
                if let Ok(v) = rest.trim().parse::<i64>() {
                    return Ok(v);
                }
            }
        }
        return Err(runtime_error("service: no btime in /proc/stat."));
    }
    if let Some((stdout, _)) = helper(&["sysctl", "-n", "kern.boottime"]) {
        if let Some(sec) = extract_sysctl_sec(&stdout) {
            return Ok(sec);
        }
    }
    Err(runtime_error(
        "service: cannot read the boot time (sysctl -n kern.boottime).",
    ))
}

/// `re.search(r"sec\s*=\s*(\d+)", ...)`.
fn extract_sysctl_sec(text: &str) -> Option<i64> {
    let idx = text.find("sec")?;
    let rest = text[idx + 3..].trim_start();
    let rest = rest.strip_prefix('=')?.trim_start();
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() {
        None
    } else {
        digits.parse().ok()
    }
}

/// `core/cancellation.py::process_start_time`.
pub(super) fn process_start_time(pid: u32) -> Result<Option<String>, ToolError> {
    if is_linux_proc() {
        let text = match fs::read_to_string(format!("/proc/{pid}/stat")) {
            Ok(t) => t,
            Err(_) => return Ok(None),
        };
        let Some(idx) = text.rfind(')') else {
            return Ok(None);
        };
        let fields: Vec<&str> = text[idx + 2..].split_whitespace().collect();
        return Ok(fields.get(19).map(|s| s.to_string()));
    }
    if let Some((stdout, success)) = helper(&["ps", "-o", "lstart=", "-p", &pid.to_string()]) {
        let value = stdout.trim();
        if success && !value.is_empty() {
            return Ok(Some(value.to_string()));
        }
    }
    if !pid_exists(pid) {
        return Ok(None);
    }
    Err(runtime_error(format!(
        "service: cannot read the start time of pid {pid} (ps -o lstart=)."
    )))
}

fn group_has_running_member(pgid: u32) -> bool {
    if is_linux_proc() {
        let Ok(entries) = fs::read_dir("/proc") else {
            return false;
        };
        for entry in entries.flatten() {
            let Some(name) = entry.file_name().to_str().map(|s| s.to_string()) else {
                continue;
            };
            if !name.chars().all(|c| c.is_ascii_digit()) {
                continue;
            }
            let Ok(text) = fs::read_to_string(entry.path().join("stat")) else {
                continue;
            };
            let Some(idx) = text.rfind(')') else {
                continue;
            };
            let fields: Vec<&str> = text[idx + 2..].split_whitespace().collect();
            if fields.len() > 2
                && fields[2] == pgid.to_string()
                && fields[0] != "Z"
                && fields[0] != "X"
            {
                return true;
            }
        }
        return false;
    }
    let Some((stdout, success)) = helper(&["ps", "-A", "-o", "pgid=,stat="]) else {
        return true; // cannot tell: never call a group gone without proof
    };
    if !success {
        return true;
    }
    for line in stdout.lines() {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() >= 2 && parts[0] == pgid.to_string() && !parts[1].starts_with('Z') {
            return true;
        }
    }
    false
}

pub(super) fn group_exists(pgid: u32) -> bool {
    let ret = unsafe { libc::killpg(pgid as libc::pid_t, 0) };
    if ret != 0 && io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH) {
        return false;
    }
    group_has_running_member(pgid)
}

/// What a service is sent to end it, one after the other: the first with
/// `grace_ms` until the next.
pub(super) const ENDINGS: &[(i32, &str)] =
    &[(libc::SIGTERM, "SIGTERM"), (libc::SIGKILL, "SIGKILL")];

/// What came of [`end_group`].
pub(super) enum Sent {
    Yes,
    /// There is no such group any more.
    Gone,
    /// Only zombies left (macOS), or not ours.
    Refused,
}

/// Sends *signal* to the process group *pgid*.
pub(super) fn end_group(pgid: u32, signal: i32) -> Sent {
    // SAFETY: a plain `killpg`.
    if unsafe { libc::killpg(pgid as libc::pid_t, signal) } == 0 {
        return Sent::Yes;
    }
    match io::Error::last_os_error().raw_os_error() {
        Some(libc::ESRCH) => Sent::Gone,
        _ => Sent::Refused,
    }
}

/// After a service started, as the leader of a session of its own.
pub(super) fn started(_pid: u32) -> io::Result<()> {
    Ok(())
}

/// What a message says of a port whose holder can't be told.
pub(super) const HOW_TO_SEE_HOLDERS: &str = " (install lsof to see its pid, command and cwd)";

/// The pids that listen on *port*, as far as that can be told.
pub(super) fn listeners(port: i64) -> Vec<i64> {
    if crate::process::which("lsof").is_none() {
        return Vec::new();
    }
    let address = format!("-iTCP:{port}");
    let Some((out, _)) = helper(&["lsof", "-nP", &address, "-sTCP:LISTEN", "-Fp"]) else {
        return Vec::new();
    };
    let mut pids: Vec<i64> = out
        .lines()
        .filter_map(|l| l.strip_prefix('p'))
        .filter_map(|s| s.parse::<i64>().ok())
        .collect();
    pids.sort_unstable();
    pids.dedup();
    pids
}

/// Whoever holds a port: its command, its working directory and its group.
pub(super) struct Described {
    pub(super) command: Option<String>,
    pub(super) cwd: Option<String>,
    pub(super) pgid: Option<i64>,
}

pub(super) fn describe(pid: i64) -> Described {
    let command = helper(&["ps", "-o", "command=", "-p", &pid.to_string()])
        .filter(|(_, ok)| *ok)
        .map(|(out, _)| out.trim().to_string())
        .filter(|s| !s.is_empty());
    let mut cwd = if is_linux_proc() {
        fs::read_link(format!("/proc/{pid}/cwd"))
            .ok()
            .map(|p| p.to_string_lossy().into_owned())
    } else {
        None
    };
    if cwd.is_none() && crate::process::which("lsof").is_some() {
        if let Some((out, ok)) = helper(&["lsof", "-a", "-p", &pid.to_string(), "-d", "cwd", "-Fn"])
        {
            if ok {
                for line in out.lines() {
                    if let Some(rest) = line.strip_prefix('n') {
                        cwd = Some(rest.to_string());
                        break;
                    }
                }
            }
        }
    }
    let pgid = {
        let g = unsafe { libc::getpgid(pid as libc::pid_t) };
        if g == -1 { None } else { Some(g as i64) }
    };
    Described { command, cwd, pgid }
}

pub(super) fn check() -> CheckResult {
    if !is_linux_proc() && crate::process::which("ps").is_none() {
        return CheckResult {
            ok: false,
            missing: vec!["binary:ps".to_string()],
            message: None,
        };
    }
    if crate::process::which("lsof").is_none() {
        return CheckResult {
            ok: true,
            missing: Vec::new(),
            message: Some(
                "lsof not found: a port held by another process is still detected, \
                 but without its pid, command and cwd."
                    .to_string(),
            ),
        };
    }
    CheckResult {
        ok: true,
        missing: Vec::new(),
        message: None,
    }
}

#[cfg(test)]
mod tests {
    use super::super::imp::{ChildGuard, wait_ready};
    use super::*;
    use std::time::Instant;

    fn is_zombie(pid: u32) -> bool {
        if is_linux_proc() {
            let Ok(text) = fs::read_to_string(format!("/proc/{pid}/stat")) else {
                return false;
            };
            let Some(idx) = text.rfind(')') else {
                return false;
            };
            return text[idx + 2..].split_whitespace().next() == Some("Z");
        }
        let Some((stdout, success)) = helper(&["ps", "-o", "stat=", "-p", &pid.to_string()]) else {
            return false;
        };
        success && stdout.trim_start().starts_with('Z')
    }

    /// A `start` cancelled before its record is even saved --
    /// dropped while awaiting `process_start_time_nb`/
    /// `boot_time_nb`, before `wait_ready` ever runs -- must not
    /// leave a zombie behind: nothing else ever calls `wait()` on
    /// that exact child once its owning `ChildGuard` is gone,
    /// unpolled (#844).
    #[test]
    fn a_child_guard_reaps_its_child_when_dropped_unpolled() {
        let child = std::process::Command::new("sh")
            .args(["-c", "exit 0"])
            .spawn()
            .unwrap();
        let pid = child.id();
        let deadline = Instant::now() + Duration::from_secs(30);
        while !is_zombie(pid) {
            assert!(
                Instant::now() < deadline,
                "the child never became a zombie to reap"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        drop(ChildGuard::new(child));
        let deadline = Instant::now() + Duration::from_secs(30);
        while is_zombie(pid) {
            assert!(
                Instant::now() < deadline,
                "the child should have been reaped by now"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// A `start` with no `ready` at all must poll the child
    /// exactly once -- the only check it has -- and report an
    /// exit it catches that way the same as any other exit before
    /// `ready`, never as a running service with no readiness
    /// check (#844). Driving `wait_ready` directly, once the
    /// child is already a zombie, is what makes this
    /// deterministic: going through `execute` leaves the single
    /// poll racing the child's own exit, which a fast enough
    /// machine can win.
    #[tokio::test]
    async fn a_command_that_exits_at_once_with_no_ready_reports_the_exit() {
        let child = std::process::Command::new("false").spawn().unwrap();
        let pid = child.id();
        let deadline = Instant::now() + Duration::from_secs(30);
        while !is_zombie(pid) {
            assert!(
                Instant::now() < deadline,
                "the child never became a zombie to wait on"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let result = wait_ready(
            pid,
            Some(ChildGuard::new(child)),
            None,
            Duration::from_secs(1),
        )
        .await;
        assert_eq!(
            result,
            Some("exited with code 1 before it was ready".to_string())
        );
    }
}
