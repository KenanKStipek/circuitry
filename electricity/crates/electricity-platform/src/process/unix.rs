use std::ffi::OsStr;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus};

/// Before *command* starts. *own_session*: apart from this process's terminal
/// and signals, in a session and process group of its own.
///
/// A `pre_exec` closure is installed unconditionally, not only for
/// *own_session* -- Rust's std only takes its `posix_spawn(2)` fast path when
/// it's absent, and that fast path can only report a generic `ENOENT` for *any*
/// `current_dir` failure on at least one platform this runs on (confirmed
/// directly: an identical `Command` whose `cwd` names a plain file reports
/// `NotFound`/`ENOENT` via `posix_spawn`, but `NotADirectoryError`/`ENOTDIR`
/// -- the real reason -- once *any* `pre_exec` forces plain `fork`+`exec`
/// instead, the only path that actually runs `chdir` and reports its own real
/// errno). What describes a failed start needs the latter, in both the isolated
/// and non-isolated case, to match Python's own `_posixsubprocess` (which never
/// takes a `posix_spawn` shortcut for this).
///
/// `setsid()`, not merely `process_group(0)` (PR #467) -- Python's own
/// `start_new_session=True` calls `setsid()`, detaching the child from any
/// controlling terminal entirely. `process_group(0)` alone only calls `setpgid`:
/// the child stays in the *session* of whatever terminal started this run, in a
/// background process group, so a child that reads or writes the inherited tty
/// (`ffmpeg`'s own startup `tcsetattr`, a `cat` reading stdin) is stopped by
/// `SIGTTOU`/`SIGTTIN` until a timeout kills it -- invisible in CI (no tty) but
/// reproducible with any real terminal, or a pty in a test.
pub fn prepare(command: &mut Command, own_session: bool) {
    // SAFETY: `setsid` is async-signal-safe, and nothing else runs in there.
    unsafe {
        command.pre_exec(move || {
            if own_session && libc::setsid() == -1 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
}

/// After it started. The kernel keeps track of a group by itself.
pub fn started(_pid: u32) -> io::Result<()> {
    Ok(())
}

/// The process *pid* has ended, and what it left running may go on.
pub fn let_go(_pid: u32) {}

/// The process *pid* is of no interest any more.
pub fn forget(_pid: u32) {}

/// `core/cancellation.py::kill_process_group` -- best-effort `SIGKILL`
/// of *pid*'s whole process group; a no-op once the group has already
/// exited.
pub fn kill_group(pid: u32) {
    let pid = pid as libc::pid_t;
    // SAFETY: plain libc getpgid/kill/killpg calls on a pid that this process
    // itself spawned (or the no-op early return below if it's already gone) --
    // no raw pointers, no aliasing.
    unsafe {
        let pgid = libc::getpgid(pid);
        if pgid == -1 {
            // ESRCH (or any other errno): already gone -- no-op,
            // matching `proc.poll() is not None` returning early.
            return;
        }
        if pgid == libc::getpgrp() {
            // The child shares this interpreter's own process
            // group -- `killpg` here would take this process down
            // with it, so kill just the child (#357).
            libc::kill(pid, libc::SIGKILL);
            return;
        }
        // `ESRCH`/`EPERM` both ignored -- the macOS zombie case:
        // once a first `SIGKILL` has killed the group's last live
        // member, a second `killpg` at the same, still-correctly-
        // owned pgid can raise `EPERM` before anything reaps it.
        libc::killpg(pgid, libc::SIGKILL);
    }
}

/// `core/cancellation.py::_repeat_group_kill` -- a raw `killpg` on the
/// remembered, already-isolated *pgid* (`pid == pgid`, since `setsid`
/// made the child its own session/group leader) -- bypasses
/// [`kill_group`]'s own `getpgid(pid)` precheck entirely,
/// deliberately: once the group's own leader has been reaped, that
/// lookup always reports ESRCH, even while a grandchild forked into the
/// same, still-valid pgid keeps the whole group alive -- a pgid can
/// never be reused while any member of it still lives, so repeating the
/// exact same `killpg` call is always safe and never reaches a
/// different, unrelated process.
pub fn kill_own_group(pgid: u32) {
    // SAFETY: a plain libc `killpg` on a pgid this process itself isolated at
    // spawn time; errors (`ESRCH`/`EPERM`) are both ignored, same as
    // `kill_group`'s own last call.
    unsafe {
        libc::killpg(pgid as libc::pid_t, libc::SIGKILL);
    }
}

/// [`kill_own_group`], and whether nothing was left of the group. It takes the
/// exit code of the group's leader, since a group lasts until somebody has.
pub fn kill_own_group_and_look(pgid: u32) -> bool {
    let pgid = pgid as libc::pid_t;
    // SAFETY: plain libc calls on a group this process itself made, and no
    // status is asked for.
    unsafe {
        libc::waitpid(pgid, std::ptr::null_mut(), libc::WNOHANG);
        libc::killpg(pgid, libc::SIGKILL) == -1
            && io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
    }
}

/// `proc.returncode`: `-signum` for a process that a signal killed.
pub fn exit_code(status: &ExitStatus) -> i32 {
    match status.code() {
        Some(code) => code,
        None => status.signal().map(|signal| -signal).unwrap_or(-1),
    }
}

/// `shutil.which`'s own `_access_check`: exists, `os.access(path,
/// os.X_OK)`, and not a directory -- `os.access` (PR #467),
/// not a manual permission-bit check: it asks the kernel
/// directly, honouring ACLs/setuid/filesystem mount flags a plain
/// `mode & 0o111` check can't see.
pub fn is_executable(path: &Path) -> bool {
    if path.is_dir() {
        return false;
    }
    let Ok(c_path) = std::ffi::CString::new(path.as_os_str().as_bytes()) else {
        return false;
    };
    // SAFETY: a plain libc `access` syscall on a NUL-free path.
    unsafe { libc::access(c_path.as_ptr(), libc::X_OK) == 0 }
}

/// The folders in *path_variable*, a `PATH`. An empty entry is the working
/// directory.
pub fn folders_in(path_variable: &OsStr) -> Vec<PathBuf> {
    std::env::split_paths(path_variable).collect()
}

/// The names that the file of the program *name* can have.
pub fn file_names(name: &str) -> Vec<String> {
    vec![name.to_string()]
}

/// What starts *argv*. *is_shell*: it is what [`shell_command`] gave.
pub fn command(argv: &[String], _is_shell: bool) -> Command {
    let mut command = Command::new(&argv[0]);
    command.args(&argv[1..]);
    command
}

/// The command that has the system's shell run *text*.
pub fn shell_command(text: &str) -> Vec<String> {
    vec!["/bin/sh".to_string(), "-c".to_string(), text.to_string()]
}
