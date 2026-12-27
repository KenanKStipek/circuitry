//! Starting a program so that it can be ended together with everything it has
//! started itself, and finding programs by name.
//!
//! How to: [`prepare`] a command, start it, and tell this module with
//! [`started`]. From then on [`kill_group`] and [`kill_own_group`] end it with
//! all it started, by its pid. In the end [`let_go`] when it may leave
//! something running behind, or [`forget`].

#[cfg(unix)]
#[path = "unix.rs"]
mod system;
#[cfg(windows)]
#[path = "windows.rs"]
mod system;

pub use system::{
    command, exit_code, file_names, folders_in, forget, is_executable, kill_group, kill_own_group,
    kill_own_group_and_look, let_go, prepare, shell_command, started,
};
#[cfg(windows)]
pub use system::{
    group_is_running, image_of, listeners, seconds_since_boot, start_time, started_as_service,
    started_by, without_window,
};

#[cfg(test)]
mod tests {
    #[test]
    fn this_test_binary_can_be_executed() {
        assert!(super::is_executable(&std::env::current_exe().unwrap()));
        assert!(!super::is_executable(&std::env::temp_dir()));
    }
}
