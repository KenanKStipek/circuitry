use std::fs::{DirBuilder, File, Metadata, OpenOptions};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// A file that *options* creates is for its owner only, from the start.
pub fn private(options: &mut OpenOptions) -> &mut OpenOptions {
    options.mode(0o600)
}

/// *options* open no link that is the last name of a path.
pub fn not_through_links(options: &mut OpenOptions) -> &mut OpenOptions {
    options.custom_flags(libc::O_NOFOLLOW)
}

/// Creates the folder *dir* for its owner only.
pub fn create_dir(dir: &Path) -> io::Result<()> {
    DirBuilder::new().mode(0o700).create(dir)
}

/// [`super::replace`]. Here a file can be replaced whoever has it open, so
/// there is nothing to wait for.
pub fn replace_within(from: &Path, to: &Path, _wait: Duration) -> io::Result<()> {
    std::fs::rename(from, to)
}

/// `mkdtemp`: a new folder for its owner only, at *base* with six random
/// letters behind it.
pub fn temp_dir(base: &Path) -> io::Result<PathBuf> {
    use std::ffi::{CString, OsStr};
    use std::os::unix::ffi::OsStrExt;
    let mut template = base.as_os_str().as_bytes().to_vec();
    template.extend(b"XXXXXX");
    let mut template = CString::new(template)
        .map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "temp dir prefix contains a NUL byte",
            )
        })?
        .into_bytes_with_nul();
    // SAFETY: `template` is a NUL-terminated, mutable buffer long enough for
    // `mkdtemp` to rewrite its own trailing `XXXXXX` in place; its return value
    // is either that same pointer (success) or NULL with `errno` set (failure).
    let result = unsafe { libc::mkdtemp(template.as_mut_ptr() as *mut libc::c_char) };
    if result.is_null() {
        return Err(io::Error::last_os_error());
    }
    template.pop();
    Ok(PathBuf::from(OsStr::from_bytes(&template)))
}

/// Locks *file* for this opening of it, and whether that worked: `false` when
/// somebody else has it.
pub fn try_lock(file: &File) -> io::Result<bool> {
    // SAFETY: a plain `flock` on a descriptor that is open.
    if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
        return Ok(true);
    }
    let err = io::Error::last_os_error();
    match err.raw_os_error() {
        Some(libc::EWOULDBLOCK) => Ok(false),
        _ => Err(err),
    }
}

/// Gives back what [`try_lock`] got.
pub fn unlock(file: &File) {
    // SAFETY: as above.
    unsafe {
        libc::flock(file.as_raw_fd(), libc::LOCK_UN);
    }
}

/// Writes *body* to the file at *path*, as whatever that is.
pub fn write_whole(path: &Path, body: &[u8]) -> io::Result<()> {
    std::fs::write(path, body)
}

/// When a file was changed: seconds since 1970, rounded down, and nanoseconds
/// after that.
pub fn modified(metadata: &Metadata) -> (i64, i64) {
    (metadata.mtime(), metadata.mtime_nsec())
}

/// `os.stat(path).st_mode`.
pub fn st_mode(_path: &Path, metadata: &Metadata) -> u32 {
    metadata.mode()
}

/// Whether *err* says that links lead in a circle.
pub fn is_link_loop(err: &io::Error) -> bool {
    err.raw_os_error() == Some(libc::ELOOP)
}
