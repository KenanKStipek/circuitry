use super::Access;
use std::fs::{File, Metadata, OpenOptions};
use std::hash::{BuildHasher, Hasher};
use std::io;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, UNIX_EPOCH};
use windows_sys::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_CANT_RESOLVE_FILENAME, ERROR_LOCK_VIOLATION, ERROR_SHARING_VIOLATION,
};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_FLAG_OPEN_REPARSE_POINT, LOCKFILE_EXCLUSIVE_LOCK, LOCKFILE_FAIL_IMMEDIATELY, LockFileEx,
    UnlockFile,
};
use windows_sys::Win32::System::IO::OVERLAPPED;

/// A file that *options* creates is the user's by the folder it is in.
pub fn private(options: &mut OpenOptions) -> &mut OpenOptions {
    options
}

/// *options* open no link that is the last name of a path.
pub fn not_through_links(options: &mut OpenOptions) -> &mut OpenOptions {
    options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
}

/// As [`not_through_links`]. Nothing waits here when it is opened.
pub fn without_waiting(options: &mut OpenOptions) -> &mut OpenOptions {
    not_through_links(options)
}

/// Who gets into the folder *dir*, which is private by where it is.
pub fn access(dir: &Path) -> io::Result<Access> {
    dir.metadata()?;
    Ok(Access::OnlyTheUser)
}

/// Creates the folder *dir*, the user's by the one it is in.
pub fn create_dir(dir: &Path) -> io::Result<()> {
    std::fs::create_dir(dir)
}

/// [`super::replace`]. A program that reads *to* and doesn't let others replace
/// it meanwhile (most don't) is waited for, as long as *wait*: it keeps the
/// file open for as long as it takes to read it.
pub fn replace_within(from: &Path, to: &Path, wait: Duration) -> io::Result<()> {
    let until = Instant::now() + wait;
    loop {
        let err = match std::fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(err) => err,
        };
        let is_in_use = matches!(
            err.raw_os_error().map(|code| code as u32),
            Some(ERROR_ACCESS_DENIED | ERROR_SHARING_VIOLATION)
        );
        if !is_in_use || to.is_dir() || Instant::now() >= until {
            return Err(err);
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Writes *body* to the file at *path*, for a reader all at once: next to it
/// first, and then in its place. Something that is no file (`NUL`) is written to.
pub fn write_whole(path: &Path, body: &[u8]) -> io::Result<()> {
    let is_file = match path.symlink_metadata() {
        Ok(found) => found.is_file(),
        Err(err) => err.kind() == io::ErrorKind::NotFound,
    };
    let Some(name) = path.file_name().filter(|_| is_file) else {
        return std::fs::write(path, body);
    };
    let mut next = name.to_os_string();
    next.push(format!(".{}.tmp", std::process::id()));
    let next = path.with_file_name(next);
    let written = std::fs::write(&next, body).and_then(|()| super::replace(&next, path));
    if written.is_err() {
        let _ = std::fs::remove_file(&next);
    }
    written
}

/// When a file was changed: seconds since 1970, rounded down, and nanoseconds
/// after that.
pub fn modified(metadata: &Metadata) -> (i64, i64) {
    let Ok(modified) = metadata.modified() else {
        return (0, 0);
    };
    match modified.duration_since(UNIX_EPOCH) {
        Ok(after) => (after.as_secs() as i64, i64::from(after.subsec_nanos())),
        Err(before) => {
            let before = before.duration();
            match i64::from(before.subsec_nanos()) {
                0 => (-(before.as_secs() as i64), 0),
                nanos => (-(before.as_secs() as i64) - 1, 1_000_000_000 - nanos),
            }
        }
    }
}

/// `os.stat(path).st_mode` as Python makes one up here: a folder, or a file that
/// can be written unless it is read-only, and executed if its name says so.
pub fn st_mode(path: &Path, metadata: &Metadata) -> u32 {
    let writes = match metadata.permissions().readonly() {
        true => 0o444,
        false => 0o666,
    };
    if metadata.is_dir() {
        return 0o040_000 | writes | 0o111;
    }
    let ending = path.extension().unwrap_or_default().to_ascii_lowercase();
    let runs = ["exe", "bat", "cmd", "com"]
        .iter()
        .any(|end| ending == *end);
    0o100_000 | writes | if runs { 0o111 } else { 0 }
}

/// Whether *err* says that links lead in a circle.
pub fn is_link_loop(err: &io::Error) -> bool {
    err.raw_os_error() == Some(ERROR_CANT_RESOLVE_FILENAME as i32)
}

/// `tempfile.mkdtemp`: a new folder at *base* with random letters behind it.
pub fn temp_dir(base: &Path) -> io::Result<PathBuf> {
    loop {
        let random = std::hash::RandomState::new().build_hasher().finish();
        let mut path = base.as_os_str().to_os_string();
        path.push(format!("{random:016x}"));
        match std::fs::create_dir(&path) {
            Ok(()) => return Ok(PathBuf::from(path)),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        }
    }
}

/// Locks *file* for this opening of it, and whether that worked: `false` when
/// somebody else has it.
pub fn try_lock(file: &File) -> io::Result<bool> {
    locked(file, LOCKFILE_EXCLUSIVE_LOCK)
}

/// As [`try_lock`], but others can have it at the same time, if they ask for no
/// more than this.
pub fn try_share_lock(file: &File) -> io::Result<bool> {
    locked(file, 0)
}

fn locked(file: &File, how: u32) -> io::Result<bool> {
    // SAFETY: `file` is open, and the structure lives through the call, which
    // doesn't go on in the background: the file wasn't opened for that.
    let locked = unsafe {
        let mut whence: OVERLAPPED = std::mem::zeroed();
        let how = how | LOCKFILE_FAIL_IMMEDIATELY;
        LockFileEx(file.as_raw_handle(), how, 0, 1, 0, &mut whence)
    };
    if locked != 0 {
        return Ok(true);
    }
    let err = io::Error::last_os_error();
    match err.raw_os_error().map(|code| code as u32) {
        Some(ERROR_LOCK_VIOLATION) => Ok(false),
        _ => Err(err),
    }
}

/// Gives back what [`try_lock`] got.
pub fn unlock(file: &File) {
    // SAFETY: `file` is open.
    unsafe {
        UnlockFile(file.as_raw_handle(), 0, 0, 1, 0);
    }
}

#[cfg(test)]
mod tests {
    use super::super::replace;
    use super::*;
    use std::io::Read;
    use windows_sys::Win32::Storage::FileSystem::{FILE_SHARE_READ, FILE_SHARE_WRITE};

    #[test]
    fn a_file_is_replaced_while_another_program_reads_it() {
        let dir = temp_dir(&std::env::temp_dir().join("e-replace-")).unwrap();
        let (new, file) = (dir.join("new"), dir.join("file"));
        std::fs::write(&file, "old").unwrap();
        // As Python and most other programs open a file: nobody may replace it.
        let reader = std::thread::spawn({
            let mut opened = OpenOptions::new()
                .read(true)
                .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
                .open(&file)
                .unwrap();
            move || {
                std::thread::sleep(Duration::from_millis(300));
                let mut text = String::new();
                opened.read_to_string(&mut text).unwrap();
                text
            }
        });
        std::fs::write(&new, "new").unwrap();
        replace(&new, &file).unwrap();
        assert_eq!(reader.join().unwrap(), "old");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "new");
        assert!(!new.exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_lock_is_for_one_at_a_time() {
        let dir = temp_dir(&std::env::temp_dir().join("e-lock-")).unwrap();
        let open = || File::create(dir.join(".lock")).unwrap();
        let (one, other) = (open(), open());
        assert!(try_lock(&one).unwrap());
        assert!(!try_lock(&other).unwrap());
        unlock(&one);
        assert!(try_lock(&other).unwrap());
        unlock(&other);
        assert!(try_share_lock(&one).unwrap());
        assert!(try_share_lock(&other).unwrap());
        assert!(!try_lock(&open()).unwrap());
        drop((one, other));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
