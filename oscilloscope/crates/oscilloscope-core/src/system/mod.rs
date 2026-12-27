//! What this crate needs from the operating system: one interface, and
//! behind it `unix.rs` and `windows.rs`. Everything else here says what
//! it wants and never which system it is on.

#[cfg(unix)]
#[path = "unix.rs"]
mod of_this_system;
#[cfg(windows)]
#[path = "windows.rs"]
mod of_this_system;

pub(crate) use of_this_system::{
    Signals, exit_code, file_identity, forward, kill_group, liveness, processes, try_lock, unlock,
};
pub use of_this_system::{
    ask_to_stop, create_private_dir, end_now, in_its_own_group, is_running, open_to_others, private,
};
