use super::{MAX_LINKS, NotFollowed, is_around, through_another_folder, too_many_links};
use std::collections::VecDeque;
use std::ffi::OsString;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};

/// `fs::canonicalize`.
pub fn canonical(path: &Path) -> io::Result<PathBuf> {
    path.canonicalize()
}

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
    Some(PathBuf::from(OsString::from_vec(name)))
}

/// Elsewhere a link has no permissions of its own.
#[cfg(not(target_os = "macos"))]
fn as_opened(_path: &Path) -> Option<PathBuf> {
    None
}

/// What tells one file or folder from every other, whatever its name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileId {
    dev: u64,
    ino: u64,
}

/// The [`FileId`] of what is at *path*, links followed.
pub fn file_id(path: &Path) -> Option<FileId> {
    let metadata = std::fs::metadata(path).ok()?;
    Some(FileId {
        dev: metadata.dev(),
        ino: metadata.ino(),
    })
}

/// Whether *path* says by itself where it leads, whatever folder it is seen
/// from.
pub fn is_whole(path: &Path) -> bool {
    path.is_absolute()
}

/// `Path(folder) / path`: *path* as it is seen from *folder*.
pub fn seen_from_folder(folder: &Path, path: &Path) -> PathBuf {
    folder.join(path)
}

/// Whether to look at *path* would mean to ask another computer or a device,
/// one that *root* isn't on. Here every path is one of the file system's.
pub fn is_elsewhere(_path: &Path, _root: &Path) -> bool {
    false
}

/// Whether *path*, which somebody else wrote, is a path to a file and nothing
/// else, so that it can be looked at from *root*.
pub fn stays_here(_path: &Path, _root: &Path) -> bool {
    true
}

/// The user's own folder as `$HOME` has it.
pub fn home() -> Option<OsString> {
    std::env::var_os("HOME")
}

/// `str(Path(text))`: without doubled or trailing separators, and without `.`.
pub fn written_by_python(text: &str) -> String {
    let absolute = text.starts_with('/');
    let segments: Vec<&str> = text
        .split('/')
        .filter(|segment| !segment.is_empty() && *segment != ".")
        .collect();
    match (absolute, segments.is_empty()) {
        (true, _) => format!("/{}", segments.join("/")),
        (false, true) => ".".to_string(),
        (false, false) => segments.join("/"),
    }
}

/// `core/prompt_files.py::real_path`: where *path* leads, with every link in it
/// followed, whether there is anything or not -- `fs::canonicalize` needs all of
/// it to exist.
///
/// *only_in*: the folders that a path somebody else wrote may lead into; none
/// for any. It stops at a `..` out of any other, unless that is above one:
/// `../there/../lib/x.yml` is a file only where `there` is a folder, so what is
/// found by it would tell. For the same reason it stops at a link that is in none
/// of them. Only a link in one of them that has a whole path goes through any link
/// on its way: how the user gets to their folder is in it.
pub fn follow(path: &Path, only_in: &[&Path]) -> Result<PathBuf, NotFollowed> {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        let here = std::env::current_dir().map_err(|why| NotFollowed {
            so_far: path.to_path_buf(),
            why,
        })?;
        here.join(path)
    };

    let mut queue: VecDeque<OsString> = VecDeque::new();
    push_components(&absolute, &mut queue);

    let mut resolved = PathBuf::from("/");
    let mut links = 0;
    // Whether the path goes along a link in one of the folders that has a whole
    // path, and how many parts come after that.
    let (mut by_whole_path, mut after_it) = (false, 0);

    while let Some(part) = queue.pop_front() {
        if queue.len() < after_it {
            by_whole_path = false;
        }
        if part == ".." {
            if !only_in.is_empty() && !is_around(&resolved, only_in) {
                resolved.push(part);
                resolved.extend(queue);
                return Err(NotFollowed {
                    so_far: resolved,
                    why: through_another_folder(),
                });
            }
            resolved.pop();
            continue;
        }
        let here = resolved.join(&part);
        let found = std::fs::symlink_metadata(&here);
        if !found.is_ok_and(|meta| meta.file_type().is_symlink()) {
            resolved = here; // It is no link, or isn't there.
            continue;
        }
        links += 1;
        let target = if links > MAX_LINKS {
            Err(too_many_links())
        } else {
            std::fs::read_link(&here)
        };
        let is_in_one = is_around(&here, only_in);
        let target = match target {
            Ok(_) if !only_in.is_empty() && !is_in_one && !by_whole_path => {
                Err(through_another_folder())
            }
            target => target,
        };
        let target = match target {
            Ok(target) => target,
            Err(why) => {
                // (`join` of nothing would leave a `/` at the end.)
                let mut so_far = here;
                so_far.extend(queue);
                return Err(NotFollowed { so_far, why });
            }
        };
        if is_in_one {
            (by_whole_path, after_it) = (target.is_absolute(), queue.len());
        }
        if target.is_absolute() {
            resolved = PathBuf::from("/");
        }
        let mut target_queue: VecDeque<OsString> = VecDeque::new();
        push_components(&target, &mut target_queue);
        target_queue.append(&mut queue);
        queue = target_queue;
    }
    Ok(resolved)
}

fn push_components(path: &Path, queue: &mut VecDeque<OsString>) {
    for component in path.components() {
        match component {
            Component::Normal(part) => queue.push_back(part.to_os_string()),
            Component::ParentDir => queue.push_back(OsString::from("..")),
            Component::CurDir | Component::RootDir | Component::Prefix(_) => {}
        }
    }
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
