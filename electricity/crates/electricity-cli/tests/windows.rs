//! What a run does with the programs it starts on Windows, where there are no
//! process groups and no signals: `process_tool_signals.rs` and `signals.rs`
//! are about the same on a Unix.

#![cfg(windows)]

use electricity_platform::process::{image_of, start_time};
use electricity_platform::stop;
use electricity_platform::test_support::{only_home, own_group};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

struct Home(PathBuf);

impl Home {
    fn new(tag: &str) -> Self {
        let path = std::env::temp_dir().join(format!("e-windows-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Home(path)
    }

    /// Starts a run of *doc*, without a console.
    fn run(&self, doc: &str) -> Run {
        let file = self.0.join("doc.yml");
        fs::write(&file, doc).unwrap();
        let mut command = Command::new(env!("CARGO_BIN_EXE_electricity"));
        only_home(&mut command, &self.0);
        own_group(&mut command);
        command.env("PATH", std::env::var_os("PATH").unwrap_or_default());
        command.current_dir(&self.0).arg("run").arg(&file);
        command.arg("--out").arg(self.0.join("out.json"));
        command.stdout(Stdio::null()).stderr(Stdio::null());
        Run(command.spawn().unwrap())
    }

    fn state(&self) -> serde_json::Value {
        serde_json::from_str(&fs::read_to_string(self.0.join("out.json")).unwrap()).unwrap()
    }

    /// The number that a step wrote to the file *name*, once it is there.
    fn pid_in(&self, name: &str) -> u32 {
        let mut pid = None;
        wait_until("a step wrote its pid", || {
            let text = fs::read_to_string(self.0.join(name)).unwrap_or_default();
            pid = text.trim().parse().ok();
            pid.is_some()
        });
        pid.unwrap()
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct Run(Child);

impl Run {
    fn exit_code(&mut self) -> Option<i32> {
        let mut status = None;
        wait_until("the run ended", || {
            status = self.0.try_wait().unwrap();
            status.is_some()
        });
        status.unwrap().code()
    }
}

impl Drop for Run {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn wait_until(what: &str, mut is_so: impl FnMut() -> bool) {
    let until = Instant::now() + Duration::from_secs(60);
    while !is_so() {
        assert!(Instant::now() < until, "not within 60 s: {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// A script for Git's `sh` that starts a `sleep`, writes its pid to the file
/// *name*, and waits for it.
fn with_child(name: &str) -> String {
    format!("sleep 300 & cat /proc/$!/winpid > {name}; wait")
}

fn shell_step(name: &str, script: &str, more: &str) -> String {
    format!(
        "  - name: {name}\n    type: tool\n    provider: shell\n{more}    params:\n      \
         command: sh\n      allowed_commands: [sh]\n      args: ['-c', '{script}']\n"
    )
}

fn is_gone(pid: u32) -> bool {
    start_time(pid).ok().flatten().is_none() || image_of(pid).is_none()
}

#[test]
fn a_request_to_stop_ends_the_step_runs_finally_and_exits_130() {
    let home = Home::new("stop");
    let doc = format!(
        "effects:\n{}finally:\n  - name: cleanup\n    type: tool\n    provider: json\n    \
         params: {{mode: parse, input: '1'}}\n",
        shell_step("slow", &with_child("pid"), "")
    );
    let mut run = home.run(&doc);
    let pid = home.pid_in("pid");
    assert!(!is_gone(pid));
    stop::request(run.0.id()).unwrap();
    assert_eq!(run.exit_code(), Some(130));
    wait_until("the step's own child ended", || is_gone(pid));
    let state = home.state();
    assert_eq!(state["prime"]["cleanup"]["value"], 1, "{state}");
    assert!(
        stop::request(run.0.id()).is_err(),
        "nobody is there any more"
    );
}

#[test]
fn a_second_request_ends_the_run_at_once() {
    let home = Home::new("twice");
    let doc = format!(
        "effects:\n{}finally:\n{}",
        shell_step("slow", &with_child("first"), ""),
        shell_step("cleanup", &with_child("second"), "")
    );
    let mut run = home.run(&doc);
    home.pid_in("first");
    stop::request(run.0.id()).unwrap();
    let pid = home.pid_in("second");
    stop::request(run.0.id()).unwrap();
    assert_eq!(run.exit_code(), Some(130));
    wait_until("the cleanup's own child ended", || is_gone(pid));
    assert!(!home.0.join("out.json").exists());
}

/// The pids of what the process *pid*, which started at *since*, has started itself
/// and still runs. A process names its parent by a pid alone. That of `csrss.exe`
/// ended when the system had started, and any run can get its pid: so what is older
/// than the run isn't the run's.
fn children_of(pid: u32, since: u64) -> Vec<u32> {
    let look = format!("(Get-CimInstance Win32_Process -Filter 'ParentProcessId={pid}').ProcessId");
    let mut shell = Command::new("powershell");
    let found = shell.args(["-NoProfile", "-Command", &look]).output();
    let found = found.unwrap();
    assert!(found.status.success(), "{found:?}");
    let pids = String::from_utf8_lossy(&found.stdout);
    let pids = pids.split_whitespace().map(|pid| pid.parse().unwrap());
    pids.filter(|pid| started_at(*pid) >= Some(since)).collect()
}

fn started_at(pid: u32) -> Option<u64> {
    start_time(pid).ok()??.parse().ok()
}

/// The second one can find the run starting the cleanup's process, which isn't
/// in a job of its own yet, and would stay (#1083).
#[test]
fn a_second_request_right_after_the_first_leaves_nothing_running() {
    for gap in 0..=10 {
        let home = Home::new(&format!("close-{gap}"));
        let doc = format!(
            "effects:\n{}finally:\n{}",
            shell_step("slow", &with_child("first"), ""),
            shell_step("cleanup", &with_child("second"), "")
        );
        let mut run = home.run(&doc);
        let pid = run.0.id();
        let since = started_at(pid).unwrap();
        home.pid_in("first");
        stop::request(pid).unwrap();
        let second_at = Instant::now() + Duration::from_millis(gap);
        while Instant::now() < second_at {
            std::hint::spin_loop();
        }
        // (Again until it ends: two can become one before the run sees them.)
        wait_until("the run ended", || {
            let _ = stop::request(pid);
            run.0.try_wait().unwrap().is_some()
        });
        assert_eq!(run.exit_code(), Some(130));
        let left = children_of(pid, since);
        assert!(left.is_empty(), "{gap} ms: {left:?}");
    }
}

#[test]
fn a_step_over_its_time_is_ended_with_what_it_started() {
    let home = Home::new("timeout");
    let more = "    timeout_ms: 10000\n    on_error: continue\n";
    let doc = format!("effects:\n{}", shell_step("slow", &with_child("pid"), more));
    let mut run = home.run(&doc);
    let pid = home.pid_in("pid");
    assert_eq!(run.exit_code(), Some(0));
    wait_until("the step's own child ended", || is_gone(pid));
}

/// What a finished step left running is there for the steps after it, and ends
/// with the run.
#[test]
fn what_a_step_left_running_ends_with_the_run() {
    let home = Home::new("left");
    let leave = "sleep 300 > /dev/null 2>&1 & cat /proc/$!/winpid > pid";
    let look = "touch looking; until test -e seen; do sleep 0.1; done";
    let steps = shell_step("leave", leave, "") + &shell_step("look", look, "");
    let mut run = home.run(&format!("effects:\n{steps}"));
    wait_until("the next step started", || home.0.join("looking").exists());
    assert!(!is_gone(home.pid_in("pid")));
    fs::write(home.0.join("seen"), "").unwrap();
    assert_eq!(run.exit_code(), Some(0));
    let pid = home.pid_in("pid");
    wait_until("what the step left ended", || is_gone(pid));
}

/// A run that is itself ended by force leaves nothing behind either.
#[test]
fn what_a_run_started_ends_with_the_run() {
    let home = Home::new("killed");
    let mut run = home.run(&format!(
        "effects:\n{}",
        shell_step("slow", &with_child("pid"), "")
    ));
    let pid = home.pid_in("pid");
    run.0.kill().unwrap();
    wait_until("the step's own child ended", || is_gone(pid));
}

/// Not a test: the service that `a_service_lasts_as_long_as_the_run` starts.
/// This program can be one, and PowerShell takes up to a minute to start.
#[test]
#[ignore = "the service of a_service_lasts_as_long_as_the_run"]
fn serve() {
    let Ok(port) = fs::read_to_string("port") else {
        return;
    };
    let listener = std::net::TcpListener::bind(format!("127.0.0.1:{port}")).unwrap();
    fs::write("pid", std::process::id().to_string()).unwrap();
    listener.incoming().for_each(drop);
}

/// `shell: true` is `cmd.exe`, and a service is there for the steps after it
/// until the run ends.
#[test]
fn a_service_lasts_as_long_as_the_run() {
    let home = Home::new("service");
    let port = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().port()
    };
    fs::write(home.0.join("port"), port.to_string()).unwrap();
    let this = std::env::current_exe().unwrap().display().to_string();
    let this = this.replace('\'', "''");
    // (It gives up before `exit_code` does, so that a failure says why.)
    let doc = format!(
        "effects:\n  - name: start\n    type: tool\n    provider: service\n    params:\n      \
         action: start\n      name: web\n      shell: true\n      command: 'echo \"up & away\" \
         && \"{this}\" serve --exact --ignored --nocapture'\n      \
         ready: {port}\n      ready_timeout_ms: 30000\n  - name: status\n    type: tool\n    \
         provider: service\n    params: {{action: status, name: web}}\n"
    );
    let mut run = home.run(&doc);
    let code = run.exit_code();
    let state = home.state();
    assert_eq!(code, Some(0), "{state}");
    assert_eq!(state["prime"]["start"]["value"]["ready"], true, "{state}");
    assert_eq!(
        state["prime"]["status"]["value"]["running"], true,
        "{state}"
    );
    let holders = &state["prime"]["status"]["value"]["port_holders"];
    assert_eq!(holders[0]["ours"], true, "{state}");
    let log = log_of(&state);
    assert!(log.starts_with("\"up & away\""), "{log}");
    let pid = home.pid_in("pid");
    wait_until("the service ended", || is_gone(pid));
}

fn log_of(state: &serde_json::Value) -> String {
    let path = state["prime"]["start"]["value"]["log"].as_str().unwrap();
    fs::read_to_string(Path::new(path)).unwrap()
}

/// A document from another system gives the same values with Windows' line ends,
/// and a run's output is UTF-8.
#[test]
fn a_document_with_windows_line_ends_gives_the_same_values() {
    let doc = "effects:\n  - name: say\n    type: tool\n    provider: json\n    params:\n      \
               mode: parse\n      input: |\n        [\"grüß\n        \", \"x\"]\n  - name: file\n    \
               type: yield\n    template: |\n      one ü\n      two\n";
    let doc = doc.replace("grüß\n        ", "grüß");
    let values = [doc.clone(), doc.replace('\n', "\r\n")].map(|doc| {
        let home = Home::new("lines");
        let mut run = home.run(&doc);
        assert_eq!(run.exit_code(), Some(0));
        let state = home.state();
        [
            state["prime"]["say"]["value"].clone(),
            state["prime"]["file"]["value"].clone(),
        ]
    });
    assert_eq!(values[0][0][0], "grüß");
    assert_eq!(values[0][1], "one ü\ntwo\n");
    assert_eq!(values[0], values[1]);
}
