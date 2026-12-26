//! `core/prompt_files.py::document_path`: where a document is.

use std::io;
use std::path::{Path, PathBuf};

/// Where the document or folder at *path* is, links followed. macOS opens what
/// is behind a link that can't be read, too, where `canonicalize` stops, and
/// says itself where that is: for a document, such a link is like any other.
pub fn located(path: &Path) -> io::Result<PathBuf> {
    path.canonicalize()
        .or_else(|stopped| as_opened(path).ok_or(stopped))
}

/// The path that macOS has for what it opens at *path*.
#[cfg(target_os = "macos")]
fn as_opened(path: &Path) -> Option<PathBuf> {
    use std::os::fd::AsRawFd;
    use std::os::unix::ffi::OsStringExt;
    use std::os::unix::fs::OpenOptionsExt;

    let mut how = std::fs::OpenOptions::new();
    let how = how.read(true).custom_flags(libc::O_NONBLOCK);
    let opened = how.open(path).ok()?;
    let mut name = vec![0u8; libc::PATH_MAX as usize];
    // SAFETY: `F_GETPATH` writes at most `PATH_MAX` bytes, as many as `name`
    // has, and `opened` is open until the end of this function.
    let result = unsafe { libc::fcntl(opened.as_raw_fd(), libc::F_GETPATH, name.as_mut_ptr()) };
    if result == -1 {
        return None;
    }
    name.truncate(name.iter().position(|byte| *byte == 0)?);
    Some(PathBuf::from(std::ffi::OsString::from_vec(name)))
}

/// Elsewhere a link has no permissions of its own.
#[cfg(not(target_os = "macos"))]
fn as_opened(_path: &Path) -> Option<PathBuf> {
    None
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    #[test]
    fn it_finds_what_is_behind_a_link_that_cannot_be_read() {
        let dir = std::env::temp_dir().join(format!("electricity-located-{}", std::process::id()));
        let folder = dir.join("real");
        std::fs::create_dir_all(&folder).unwrap();
        let dir = dir.canonicalize().unwrap();
        std::fs::write(folder.join("file"), "x").unwrap();
        for (link, target) in [("a", "real/file"), ("b", "real"), ("gone", "nowhere")] {
            std::os::unix::fs::symlink(target, dir.join(link)).unwrap();
            let mut chmod = std::process::Command::new("/bin/chmod");
            let changed = chmod.args(["-h", "000"]).arg(dir.join(link)).status();
            assert!(changed.unwrap().success());
        }
        assert!(dir.join("a").canonicalize().is_err());
        assert_eq!(located(&dir.join("a")).unwrap(), dir.join("real/file"));
        assert_eq!(located(&dir.join("b/file")).unwrap(), dir.join("real/file"));
        assert!(located(&dir.join("gone")).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
