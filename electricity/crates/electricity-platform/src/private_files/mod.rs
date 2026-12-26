//! Files that are the user's own. On Unix their mode says so (`0600`, `0700`);
//! on Windows they are private by where they are, in the user's profile folder,
//! which no other user can read. And the ways to write a file so that nobody
//! ever sees half of it.

#[cfg(unix)]
#[path = "unix.rs"]
mod system;
#[cfg(windows)]
#[path = "windows.rs"]
mod system;

pub use system::{
    create_dir, is_link_loop, modified, not_through_links, private, replace, st_mode, temp_dir,
    try_lock, unlock, write_whole,
};
