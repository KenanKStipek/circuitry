//! `core/whole_file.py`, ported: files of which nobody ever finds half. Each is
//! written under another name beside its place, and then renamed.

use super::{
    REPLACE_WAIT, is_out_of_room, may_create_in, own_as, private, replace_within, to_replace,
};
use crate::errors::strerror;
use std::fs::{File, Metadata, OpenOptions};
use std::hash::{BuildHasher, Hasher, RandomState};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// As many links as Linux follows.
const MAX_LINKS: usize = 40;

/// Another program can replace the file just when this one looks what is there.
const MAX_TRIES: usize = 100;

/// Whose a new file is, and who else gets at it.
#[derive(Clone, Copy)]
pub enum NewFile<'a> {
    /// For its owner only.
    Private,
    /// As the umask has it.
    Usual,
    /// As the file with this metadata.
    OwnedAs(&'a Metadata),
}

/// Puts a new file with *body* where *path* is, in one step. It is on the disk, and
/// `new` is true of it, before it gets its name. *wait*: as [`replace_within`] has it.
pub fn replace_file(path: &Path, body: &[u8], new: NewFile, wait: Duration) -> io::Result<()> {
    let Some(name) = path.file_name() else {
        return Err(io::ErrorKind::InvalidInput.into());
    };
    let random = RandomState::new().build_hasher().finish();
    let mut beside = std::ffi::OsString::from(".");
    beside.push(name);
    beside.push(format!(".{random:016x}.tmp"));
    replace_by_way_of(&path.with_file_name(beside), path, body, new, wait)
}

/// *beside* must be a new file: nobody can have put a link there.
fn replace_by_way_of(
    beside: &Path,
    path: &Path,
    body: &[u8],
    new: NewFile,
    wait: Duration,
) -> io::Result<()> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    if !matches!(new, NewFile::Usual) {
        private(&mut options);
    }
    let file = options.open(beside)?;
    let replaced = written(file, body, new).and_then(|()| replace_within(beside, path, wait));
    if replaced.is_err() {
        let _ = std::fs::remove_file(beside);
    }
    replaced
}

/// Closes *file*, too: on Windows an open one can't be renamed.
fn written(mut file: File, body: &[u8], new: NewFile) -> io::Result<()> {
    file.write_all(body)?;
    if let NewFile::OwnedAs(before) = new {
        own_as(&file, before)?;
    }
    file.sync_all()
}

/// Writes *body* to *path*: whoever ends the program meanwhile leaves the old file or the
/// new one.
///
/// A link stays, and the file behind it is replaced. A file that is there keeps its owner
/// and its permissions, and a new one gets the usual ones. What can't be replaced is
/// written in place: a device, a pipe, a file in a folder where none may be created, one
/// with an access control list. But when the disk is full, the old file stays.
pub fn write_whole(path: &Path, body: &[u8]) -> io::Result<()> {
    match replaced(path, body) {
        Ok(true) => Ok(()),
        // What was there can only be lost if it is written over now.
        Err(err) if is_out_of_room(&err) => Err(err),
        Ok(false) | Err(_) => std::fs::write(path, body),
    }
}

fn replaced(path: &Path, body: &[u8]) -> io::Result<bool> {
    for _ in 0..MAX_TRIES {
        let Some(file) = file_behind(path)? else {
            return Ok(false);
        };
        // Through *path*: the system may refuse to follow a link that another user has made.
        let before = match to_replace(path, &file) {
            Ok(Some(before)) => before,
            Ok(None) => continue,
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                replace_file(&file, body, NewFile::Usual, REPLACE_WAIT)?;
                return Ok(true);
            }
            Err(err) => return Err(err),
        };
        replace_file(&file, body, NewFile::OwnedAs(&before), REPLACE_WAIT)?;
        return Ok(true);
    }
    Ok(false)
}

/// Why [`write_whole`] can't write to *path*, as far as that shows without trying, or
/// `None`. A pipe or a device isn't opened: that can wait, or do something.
pub fn why_not_written(path: &Path) -> Option<String> {
    let found = match path.metadata() {
        Ok(found) => found,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return why_not_made(path),
        Err(err) => return Some(strerror(&err)),
    };
    if found.is_dir() {
        return Some("Is a directory".to_string());
    }
    if !found.is_file() {
        return None;
    }
    let opened = OpenOptions::new().write(true).open(path);
    opened.err().map(|err| strerror(&err))
}

fn why_not_made(path: &Path) -> Option<String> {
    let file = match file_behind(path) {
        Ok(Some(file)) => file,
        Err(err) if path.is_symlink() => return Some(strerror(&err)),
        _ => path.to_path_buf(),
    };
    let mut folder = file.parent().unwrap_or(Path::new("")).to_path_buf();
    if !path.is_symlink() {
        // The folders that aren't there are made with the file.
        while !folder.as_os_str().is_empty() && !folder.exists() {
            folder.pop();
        }
    }
    if folder.as_os_str().is_empty() {
        folder.push(".");
    }
    let why = match folder.metadata() {
        Err(_) => "No such file or directory",
        Ok(found) if !found.is_dir() => "Not a directory",
        Ok(_) if !may_create_in(&folder) => "Permission denied",
        Ok(_) => return None,
    };
    Some(why.to_string())
}

/// The file to which the links from *path* lead, which needn't be there yet. `None` if
/// something else is there, or a link of the system's own to what a program has open:
/// `/dev/stdout`.
fn file_behind(path: &Path) -> io::Result<Option<PathBuf>> {
    let mut path = path.to_path_buf();
    for _ in 0..MAX_LINKS {
        let Some(name) = path.file_name() else {
            return Ok(None);
        };
        let folder = match path.parent() {
            Some(folder) if !folder.as_os_str().is_empty() => folder.canonicalize()?,
            _ => Path::new(".").canonicalize()?,
        };
        path = folder.join(name);
        let found = match path.symlink_metadata() {
            Ok(found) => found,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Some(path)),
            Err(err) => return Err(err),
        };
        if !found.is_symlink() {
            return Ok(found.is_file().then_some(path));
        }
        if folder.starts_with("/dev") || folder.starts_with("/proc") {
            return Ok(None);
        }
        path = folder.join(path.read_link()?);
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::private_files::temp_dir;
    use crate::test_support::symlink;
    use std::fs;

    fn folder(name: &str) -> PathBuf {
        temp_dir(&std::env::temp_dir().join(format!("e-whole-{name}-"))).unwrap()
    }

    fn names(folder: &Path) -> Vec<String> {
        let entries = fs::read_dir(folder).unwrap();
        let mut names: Vec<_> = entries
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn a_file_is_replaced_and_nothing_else_is_left() {
        let dir = folder("replaced");
        let file = dir.join("state.json");
        for text in ["a longer text", "short"] {
            write_whole(&file, text.as_bytes()).unwrap();
            assert_eq!(fs::read_to_string(&file).unwrap(), text);
        }
        assert_eq!(names(&dir), ["state.json"]);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_link_stays_and_the_file_behind_it_is_replaced() {
        let dir = folder("link");
        fs::create_dir(dir.join("runs")).unwrap();
        let (file, near, far) = (dir.join("runs/7.json"), dir.join("near"), dir.join("far"));
        symlink(Path::new("runs/7.json"), &near);
        symlink(&near, &far);
        // The first time, it leads to a file that isn't there yet.
        for text in ["one", "two"] {
            write_whole(&far, text.as_bytes()).unwrap();
            assert_eq!(fs::read_to_string(&file).unwrap(), text);
        }
        assert!(near.is_symlink() && far.is_symlink());
        assert_eq!(names(&dir.join("runs")), ["7.json"]);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_link_that_waits_under_the_other_name_is_not_followed() {
        let dir = folder("planted");
        let (file, beside, victim) = (dir.join("file"), dir.join("beside"), dir.join("victim"));
        fs::write(&victim, "keep").unwrap();
        symlink(&victim, &beside);
        let refused =
            replace_by_way_of(&beside, &file, b"new", NewFile::Private, REPLACE_WAIT).unwrap_err();
        assert_eq!(refused.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read_to_string(&victim).unwrap(), "keep");
        assert_eq!(names(&dir), ["beside", "victim"]);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn what_cannot_be_written_shows_before_and_nothing_is_left_behind() {
        let dir = folder("before");
        let (file, near) = (dir.join("file"), dir.join("near"));
        fs::write(&file, "old").unwrap();
        symlink(Path::new("gone/7.json"), &near);
        let why = |path: &Path| why_not_written(path);
        for good in [&file, &dir.join("new"), &dir.join("new/er/file")] {
            assert_eq!(why(good), None, "{}", good.display());
        }
        assert_eq!(why(&dir).as_deref(), Some("Is a directory"));
        assert_eq!(why(&near).as_deref(), Some("No such file or directory"));
        #[cfg(unix)]
        {
            let below = why(&file.join("x"));
            assert_eq!(below.as_deref(), Some("Not a directory"));
            assert_eq!(why(Path::new("/dev/stdout")), None);
        }
        assert_eq!(names(&dir), ["file", "near"]);
        assert_eq!(fs::read_to_string(&file).unwrap(), "old");
        fs::remove_dir_all(&dir).unwrap();
    }

    // On Windows a file that is just being replaced can't be looked at.
    #[cfg(unix)]
    #[test]
    fn of_several_writers_the_last_one_wins_whole() {
        let dir = folder("several");
        let file = dir.join("file");
        let texts = ["a".repeat(200_000), "b".to_string(), "c".repeat(90_000)];
        write_whole(&file, texts[0].as_bytes()).unwrap();
        std::thread::scope(|scope| {
            let writers: Vec<_> = (texts.iter())
                .map(|text| {
                    let file = &file;
                    scope.spawn(move || {
                        for _ in 0..20 {
                            write_whole(file, text.as_bytes()).unwrap();
                        }
                    })
                })
                .collect();
            while writers.iter().any(|writer| !writer.is_finished()) {
                let text = fs::read_to_string(&file).unwrap();
                assert!(texts.contains(&text), "{} bytes", text.len());
            }
        });
        assert_eq!(names(&dir), ["file"]);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    mod on_unix {
        use super::*;
        use crate::private_files::without_waiting;
        use std::os::unix::fs::{MetadataExt, PermissionsExt};

        fn mode(path: &Path) -> u32 {
            path.metadata().unwrap().mode() & 0o7777
        }

        fn set_mode(path: &Path, mode: u32) {
            fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
        }

        #[test]
        fn a_file_keeps_its_permissions_and_a_new_one_gets_the_usual_ones() {
            let dir = folder("mode");
            let (file, usual) = (dir.join("file"), dir.join("usual"));
            fs::write(&usual, "").unwrap();
            write_whole(&file, b"one").unwrap();
            assert_eq!(mode(&file), mode(&usual));
            for kept in [0o600, 0o664, 0o755] {
                set_mode(&file, kept);
                let before = file.metadata().unwrap().ino();
                write_whole(&file, b"two").unwrap();
                assert_eq!(mode(&file), kept);
                assert_ne!(file.metadata().unwrap().ino(), before, "it was replaced");
            }
            fs::remove_dir_all(&dir).unwrap();
        }

        #[test]
        fn a_file_that_may_not_be_written_stays_as_it_is() {
            if unsafe { libc::geteuid() } == 0 {
                return; // It may write every file.
            }
            let dir = folder("read-only");
            let file = dir.join("file");
            fs::write(&file, "old").unwrap();
            set_mode(&file, 0o444);
            assert_eq!(why_not_written(&file).as_deref(), Some("Permission denied"));
            let refused = write_whole(&file, b"new").unwrap_err();
            assert_eq!(refused.kind(), io::ErrorKind::PermissionDenied);
            assert_eq!(fs::read_to_string(&file).unwrap(), "old");
            fs::remove_dir_all(&dir).unwrap();
        }

        #[test]
        fn a_file_in_a_folder_where_none_may_be_created_is_written_in_place() {
            let dir = folder("closed");
            let file = dir.join("file");
            fs::write(&file, "a longer old text").unwrap();
            set_mode(&dir, 0o500);
            let beside = why_not_written(&dir.join("new/file"));
            let here = why_not_written(&file);
            let written = write_whole(&file, b"new");
            set_mode(&dir, 0o700);
            if unsafe { libc::geteuid() } != 0 {
                assert_eq!(beside.as_deref(), Some("Permission denied"));
            }
            assert_eq!(here, None);
            written.unwrap();
            assert_eq!(fs::read_to_string(&file).unwrap(), "new");
            fs::remove_dir_all(&dir).unwrap();
        }

        #[test]
        fn a_device_is_written_to() {
            write_whole(Path::new("/dev/null"), b"text").unwrap();
            assert!(!Path::new("/dev/null").metadata().unwrap().is_file());
            assert_eq!(file_behind(Path::new("/dev/stdout")).unwrap(), None);
        }

        #[test]
        fn a_named_pipe_is_written_to() {
            let dir = folder("pipe");
            let pipe = dir.join("pipe");
            let name = std::ffi::CString::new(pipe.to_str().unwrap()).unwrap();
            // SAFETY: `name` ends with a NUL, and is there for as long as the call takes.
            assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
            // Open at both ends, so nobody waits for anybody.
            let mut reader = OpenOptions::new();
            let reader = without_waiting(reader.read(true).write(true));
            let mut reader = reader.open(&pipe).unwrap();
            write_whole(&pipe, b"text").unwrap();
            let mut text = [0; 4];
            io::Read::read_exact(&mut reader, &mut text).unwrap();
            assert_eq!(&text, b"text");
            assert_eq!(names(&dir), ["pipe"]);
            fs::remove_dir_all(&dir).unwrap();
        }
    }
}
