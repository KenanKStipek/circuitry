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
mod whole_file;

pub use system::{
    access, create_dir, is_link_loop, modified, not_through_links, private, replace_within,
    st_mode, temp_dir, try_lock, try_share_lock, unlock, without_waiting,
};
pub use whole_file::{NewFile, replace_file, why_not_written, write_whole};

use system::{is_out_of_room, may_create_in, own_as, to_replace};

use std::path::Path;
use std::time::Duration;

/// Who gets into a folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    OnlyTheUser,
    /// It, or the link to it, is another user's.
    OfAnotherUser,
    OpenToOthers,
}

/// How long [`replace`] waits for a program that has the file open.
pub const REPLACE_WAIT: Duration = Duration::from_secs(2);

/// Puts the file *from* where *to* is, in one step.
pub fn replace(from: &Path, to: &Path) -> std::io::Result<()> {
    replace_within(from, to, REPLACE_WAIT)
}
