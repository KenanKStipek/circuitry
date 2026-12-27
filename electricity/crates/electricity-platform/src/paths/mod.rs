//! Where a path leads. Everything that decides what a document may read
//! compares paths from here: [`located`], [`canonical`] and [`follow`] all
//! give the name that the system itself has for a place, spelled one way.

use std::fmt;
use std::io;
use std::path::{Path, PathBuf};

#[cfg(unix)]
#[path = "unix.rs"]
mod system;
#[cfg(windows)]
#[path = "windows.rs"]
mod system;

pub use system::{
    FileId, canonical, file_id, follow, home, is_elsewhere, is_whole, located, seen_from_folder,
    stays_here, written_by_python,
};

/// [`follow`] didn't get to the end. What `so_far` leads to isn't known, so
/// nothing is opened because of where that is.
#[derive(Debug)]
pub struct NotFollowed {
    pub so_far: PathBuf,
    pub why: io::Error,
}

impl fmt::Display for NotFollowed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&crate::errors::strerror(&self.why))
    }
}

/// As many links as one path may lead through. (Linux follows as many, macOS 32.)
pub const MAX_LINKS: usize = 40;

/// `core/prompt_files.py::path_is_inside`: *path* is *root* itself or lies
/// under it; both already resolved.
pub fn path_is_inside(path: &Path, root: &Path) -> bool {
    path == root || path.starts_with(root)
}

/// Whether *folder* is inside one of *roots*, or one of them inside it.
pub fn is_around(folder: &Path, roots: &[&Path]) -> bool {
    let is_around = |root: &&Path| path_is_inside(folder, root) || path_is_inside(root, folder);
    roots.iter().any(is_around)
}

/// Why [`follow`] stops at a `..` or a link.
pub fn through_another_folder() -> io::Error {
    io::Error::other("it leads through another folder")
}

fn too_many_links() -> io::Error {
    io::Error::other("Too many levels of symbolic links")
}

/// What follows the `~` of a path that starts in the user's own folder: the
/// rest without its separator, empty for `~` alone. `None` for any other path.
pub fn after_home(path: &str) -> Option<&str> {
    let rest = path.strip_prefix('~')?;
    match rest.chars().next() {
        None => Some(rest),
        Some(first) if std::path::is_separator(first) => Some(&rest[1..]),
        Some(_) => None,
    }
}

/// `str(Path(path).expanduser())`: a leading `~` is the user's own folder. (Not
/// `~name`: that of another account.)
pub fn expanded_by_python(path: &str) -> String {
    let written = written_by_python(path);
    let home = home().and_then(|home| home.into_string().ok());
    let home = home.filter(|home| !home.is_empty());
    match (after_home(&written), home) {
        (Some(rest), Some(home)) => written_by_python(&format!("{home}/{rest}")),
        _ => written,
    }
}
