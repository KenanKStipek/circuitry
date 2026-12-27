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
    create_dir, is_link_loop, modified, not_through_links, private, replace_within, st_mode,
    temp_dir, try_lock, unlock, write_whole,
};

use std::path::Path;
use std::time::Duration;

/// How long [`replace`] waits for a program that has the file open.
pub const REPLACE_WAIT: Duration = Duration::from_secs(2);

/// Puts the file *from* where *to* is, in one step.
pub fn replace(from: &Path, to: &Path) -> std::io::Result<()> {
    replace_within(from, to, REPLACE_WAIT)
}
