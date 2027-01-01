use super::Access;
use std::fs::{DirBuilder, File, Metadata, OpenOptions, Permissions};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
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

/// As [`not_through_links`], and opening a pipe doesn't wait for its other end.
pub fn without_waiting(options: &mut OpenOptions) -> &mut OpenOptions {
    options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
}

/// Who gets into the folder *dir*.
pub fn access(dir: &Path) -> io::Result<Access> {
    let (link, found) = (dir.symlink_metadata()?, dir.metadata()?);
    // SAFETY: it has no preconditions, and doesn't fail.
    let user = unsafe { libc::geteuid() };
    Ok(if link.uid() != user || found.uid() != user {
        Access::OfAnotherUser
    } else if found.mode() & 0o077 != 0 {
        Access::OpenToOthers
    } else {
        Access::OnlyTheUser
    })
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
    locked(file, libc::LOCK_EX)
}

/// As [`try_lock`], but others can have it at the same time, if they ask for no
/// more than this.
pub fn try_share_lock(file: &File) -> io::Result<bool> {
    locked(file, libc::LOCK_SH)
}

fn locked(file: &File, how: libc::c_int) -> io::Result<bool> {
    // SAFETY: a plain `flock` on a descriptor that is open.
    if unsafe { libc::flock(file.as_raw_fd(), how | libc::LOCK_NB) } == 0 {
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

/// What the file at *path* is before it is replaced, if that may be done. `None` if it
/// isn't *file* any more.
pub fn to_replace(path: &Path, file: &Path) -> io::Result<Option<Metadata>> {
    let (found, named) = (path.metadata()?, file.symlink_metadata()?);
    let opened = OpenOptions::new().write(true).open(path)?;
    if has_access_list(&opened) {
        return Err(io::ErrorKind::Unsupported.into());
    }
    Ok(((found.dev(), found.ino()) == (named.dev(), named.ino())).then_some(found))
}

/// Whether a file may be created in *folder*.
pub fn may_create_in(folder: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let Ok(folder) = std::ffi::CString::new(folder.as_os_str().as_bytes()) else {
        return false;
    };
    // SAFETY: `folder` ends with a NUL, and is there for as long as the call takes.
    unsafe { libc::access(folder.as_ptr(), libc::W_OK | libc::X_OK) == 0 }
}

/// Gives *file* the owner and the permissions of the one with *before*.
pub fn own_as(file: &File, before: &Metadata) -> io::Result<()> {
    let now = file.metadata()?;
    if (now.uid(), now.gid()) != (before.uid(), before.gid()) {
        std::os::unix::fs::fchown(file, Some(before.uid()), Some(before.gid()))?;
    }
    // The folder can give its new files one.
    if has_access_list(file) {
        return Err(io::ErrorKind::Unsupported.into());
    }
    file.set_permissions(Permissions::from_mode(before.mode() & 0o7777))
}

/// Whether there is an access control list for *file*, or the system doesn't say. The
/// group's part of its permissions is then what anybody in the list can have at most:
/// without the list, or with another one, they would be for others than before.
#[cfg(target_os = "linux")]
fn has_access_list(file: &File) -> bool {
    let name = c"system.posix_acl_access";
    // SAFETY: *file* is open, and nothing is written for a size of 0.
    let size = unsafe { libc::fgetxattr(file.as_raw_fd(), name.as_ptr(), std::ptr::null_mut(), 0) };
    size >= 0
        || !matches!(
            io::Error::last_os_error().raw_os_error(),
            Some(libc::ENODATA | libc::ENOTSUP)
        )
}

/// Elsewhere the permissions don't depend on such a list.
#[cfg(not(target_os = "linux"))]
fn has_access_list(_file: &File) -> bool {
    false
}

/// Whether the disk is full, or fails.
pub fn is_out_of_room(err: &io::Error) -> bool {
    matches!(
        err.raw_os_error(),
        Some(libc::ENOSPC | libc::EDQUOT | libc::EFBIG | libc::EIO)
    )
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn a_shared_lock_is_for_many_and_keeps_off_an_exclusive_one() {
        let dir = temp_dir(&std::env::temp_dir().join("e-share-")).unwrap();
        let open = || {
            let mut options = OpenOptions::new();
            let options = options.create(true).truncate(false).write(true);
            options.open(dir.join("lock")).unwrap()
        };
        let (one, other, third) = (open(), open(), open());
        assert!(try_share_lock(&one).unwrap());
        assert!(try_share_lock(&other).unwrap());
        assert!(!try_lock(&third).unwrap());
        drop((one, other));
        // A program that another test starts just now has them open until it begins.
        let deadline = Instant::now() + Duration::from_secs(20);
        while !try_lock(&third).unwrap() {
            assert!(Instant::now() < deadline, "somebody still has the lock");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(!try_share_lock(&open()).unwrap());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn who_gets_into_a_folder() {
        let dir = temp_dir(&std::env::temp_dir().join("e-access-")).unwrap();
        assert_eq!(access(&dir).unwrap(), Access::OnlyTheUser);
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o710)).unwrap();
        assert_eq!(access(&dir).unwrap(), Access::OpenToOthers);
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(access(&dir).is_err());
    }
}
