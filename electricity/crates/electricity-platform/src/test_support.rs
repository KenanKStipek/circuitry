//! For the tests of the crates above this one, which run on both systems.

use std::path::Path;
use std::process::Command;

/// A file that a test wrote can be executed. On Windows, its name says that.
pub fn make_executable(_path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(_path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
}

/// A symbolic link at *link*. (On Windows, for a user who may make one: an
/// administrator, or anybody in developer mode.)
pub fn symlink(target: &Path, link: &Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, link).unwrap();
    #[cfg(windows)]
    {
        let seen_from_link = link.parent().unwrap_or(link).join(target);
        match seen_from_link.is_dir() {
            true => std::os::windows::fs::symlink_dir(target, link).unwrap(),
            false => std::os::windows::fs::symlink_file(target, link).unwrap(),
        }
    }
}

/// *command* gets nothing of this environment but what a program needs to
/// start at all: `HOME` (*home*, which is the user's folder for it) and, on
/// Windows, where the system is and what a program's name ends in.
pub fn only_home(command: &mut Command, home: &Path) {
    command.env_clear();
    command.env("HOME", home);
    #[cfg(windows)]
    {
        command.env("USERPROFILE", home);
        for name in ["SystemRoot", "PATHEXT", "TEMP", "TMP"] {
            if let Some(value) = std::env::var_os(name) {
                command.env(name, value);
            }
        }
    }
}

/// *command* gets a process group of its own, and on Windows no console.
pub fn own_group(command: &mut Command) {
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(command, 0);
    #[cfg(windows)]
    crate::process::without_window(command);
}

/// Sends *signum* to the group of the process *pid* that [`own_group`] started.
/// On Windows there is only an interrupt, by [`crate::stop`].
pub fn signal_group(pid: u32, signum: i32) {
    #[cfg(unix)]
    // SAFETY: a plain `kill` of a group that a test started.
    unsafe {
        libc::kill(-(pid as libc::pid_t), signum);
    }
    #[cfg(windows)]
    {
        assert_eq!(signum, 2, "no such signal here");
        crate::stop::request(pid).unwrap();
    }
}

/// Ends the group of the process *pid* that [`own_group`] started, if it runs.
pub fn end_group(pid: u32) {
    #[cfg(unix)]
    signal_group(pid, libc::SIGKILL);
    #[cfg(windows)]
    {
        let pid = pid.to_string();
        let mut end = Command::new("taskkill");
        let _ = end.args(["/F", "/T", "/PID", &pid]).output();
    }
}
