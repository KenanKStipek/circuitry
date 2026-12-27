//! One place has many names here: `C:\Program Files`, `c:/PROGRA~1`,
//! `\\?\C:\Program Files\`, `C:\x\..\Program Files. `, a drive that stands for
//! a folder, a junction. So nothing is decided by how a path is written. The
//! system is asked for the name of what it opens, that name is compared, and a
//! path that it can't say that of, or would read in a way of its own, is
//! refused.

use super::{MAX_LINKS, NotFollowed, is_around, through_another_folder, too_many_links};
use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::path::{Component, Path, PathBuf, Prefix};
use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, FILE_FLAG_BACKUP_SEMANTICS, FILE_ID_INFO, FileIdInfo,
    GetFileInformationByHandle, GetFileInformationByHandleEx,
};

/// Where *path* leads by the system's own word (`GetFinalPathNameByHandle`):
/// links and junctions followed, long names, the letter case it has on disk.
/// Without `\\?\`, unless the name means something else without it.
pub fn canonical(path: &Path) -> io::Result<PathBuf> {
    path.canonicalize().map(plainly_written)
}

/// Where the document or folder at *path* is. A drive that the system has no
/// name for (some that a program provides) is still one that a document can be
/// on: there it is where its path says.
pub fn located(path: &Path) -> io::Result<PathBuf> {
    canonical(path).or_else(|stopped| match path.metadata() {
        Ok(_) => std::path::absolute(path).map(plainly_written),
        Err(_) => Err(stopped),
    })
}

/// *path*, which the system gave, as people write it: `C:\x` for `\\?\C:\x`,
/// `\\server\share\x` for `\\?\UNC\server\share\x`. One with a name in it that
/// is only taken as it is behind `\\?\` stays as it was.
fn plainly_written(path: PathBuf) -> PathBuf {
    let mut parts = path.components();
    let mut plain = match parts.next() {
        Some(Component::Prefix(prefix)) => match prefix.kind() {
            Prefix::VerbatimDisk(drive) => PathBuf::from(format!("{}:\\", drive as char)),
            Prefix::VerbatimUNC(server, share) => {
                let mut start = OsString::from(r"\\");
                start.push(server);
                start.push(r"\");
                start.push(share);
                start.push(r"\");
                PathBuf::from(start)
            }
            _ => return path,
        },
        _ => return path,
    };
    for part in parts {
        match part {
            Component::RootDir => {}
            Component::Normal(name) if is_plain_name(name) => plain.push(name),
            _ => return path,
        }
    }
    plain
}

/// Whether *name* is the name of a file or folder and nothing else: no stream
/// of one (`file:stream`), no device (`NUL`, `com1.txt`), nothing that the
/// system would drop from it (a dot or a space at its end), and no `/`, which
/// is a part of a name behind `\\?\` and divides names everywhere else.
fn is_plain_name(name: &OsStr) -> bool {
    let name = name.to_string_lossy();
    let strange = |c: char| c < ' ' || matches!(c, '<' | '>' | ':' | '"' | '/' | '|' | '?' | '*');
    if name.is_empty() || name.ends_with(['.', ' ']) || name.contains(strange) {
        return false;
    }
    let stem = name.split('.').next().unwrap_or_default();
    let stem = stem.trim_end_matches(' ').to_uppercase();
    if matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$" | "CLOCK$"
    ) {
        return false;
    }
    let port = stem.strip_prefix("COM").or(stem.strip_prefix("LPT"));
    let is_port = port.is_some_and(|number| {
        let mut digits = number.chars();
        let digit = digits
            .next()
            .is_some_and(|c| c.is_ascii_digit() || matches!(c, '¹' | '²' | '³'));
        digit && digits.next().is_none()
    });
    !is_port
}

fn has_plain_names(path: &Path) -> bool {
    path.components().all(|part| match part {
        Component::Normal(name) => is_plain_name(name),
        _ => true,
    })
}

fn is_verbatim(path: &Path) -> bool {
    matches!(path.components().next(), Some(Component::Prefix(prefix)) if prefix.kind().is_verbatim())
}

/// What tells one file or folder from every other, whatever its name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileId {
    Long { volume: u64, file: [u8; 16] },
    Short { volume: u32, file: u64 },
}

/// The [`FileId`] of what is at *path*, links followed.
pub fn file_id(path: &Path) -> Option<FileId> {
    let opened = File::options()
        .access_mode(0)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)
        .ok()?;
    let handle = opened.as_raw_handle();
    // SAFETY: `handle` is open until the end of this function, and each call
    // writes one structure of the size that it is given.
    unsafe {
        let mut long: FILE_ID_INFO = std::mem::zeroed();
        let size = std::mem::size_of::<FILE_ID_INFO>() as u32;
        if GetFileInformationByHandleEx(handle, FileIdInfo, (&raw mut long).cast(), size) != 0 {
            return Some(FileId::Long {
                volume: long.VolumeSerialNumber,
                file: long.FileId.Identifier,
            });
        }
        let mut short: BY_HANDLE_FILE_INFORMATION = std::mem::zeroed();
        if GetFileInformationByHandle(handle, &mut short) == 0 {
            return None;
        }
        Some(FileId::Short {
            volume: short.dwVolumeSerialNumber,
            file: (u64::from(short.nFileIndexHigh) << 32) | u64::from(short.nFileIndexLow),
        })
    }
}

/// Whether *path* says by itself where it leads, whatever folder it is seen
/// from. That is more than an absolute path: `C:x` leads to where the drive's
/// own working directory is, and `\x` to the drive that this one is on.
pub fn is_whole(path: &Path) -> bool {
    matches!(
        path.components().next(),
        Some(Component::Prefix(_) | Component::RootDir)
    )
}

/// `Path(folder) / path`: *path* as it is seen from *folder*. Where that is on
/// drive `C:`, `C:x` is the `x` in it, as in Python. (`Path::join` has it lead
/// from the drive's own working directory, whatever the folder.)
pub fn seen_from_folder(folder: &Path, path: &Path) -> PathBuf {
    let drive = |path: &Path| match path.components().next() {
        Some(Component::Prefix(prefix)) => Some(prefix.as_os_str().to_ascii_lowercase()),
        _ => None,
    };
    let its_drive = drive(path).filter(|_| !path.has_root());
    if its_drive.is_none() || its_drive != drive(folder) {
        return folder.join(path);
    }
    let mut names = path.components();
    names.next();
    folder.join(names.as_path())
}

/// Whether to look at *path* would mean to ask another computer, which gets to
/// know who asks, or a device. A share that *root* is on is neither.
pub fn is_elsewhere(path: &Path, root: &Path) -> bool {
    let share = |path: &Path| match path.components().next() {
        Some(Component::Prefix(prefix)) => match prefix.kind() {
            Prefix::UNC(server, share) | Prefix::VerbatimUNC(server, share) => {
                Some([server, share].map(|name| name.to_string_lossy().to_lowercase()))
            }
            _ => None,
        },
        _ => None,
    };
    match path.components().next() {
        Some(Component::Prefix(prefix)) => match prefix.kind() {
            Prefix::Disk(_) | Prefix::VerbatimDisk(_) => false,
            Prefix::UNC(..) | Prefix::VerbatimUNC(..) => share(path) != share(root),
            Prefix::DeviceNS(_) | Prefix::Verbatim(_) => true,
        },
        _ => false,
    }
}

/// Whether *path*, which somebody else wrote, is a path to a file and nothing
/// else, so that it can be looked at from *root*.
pub fn stays_here(path: &Path, root: &Path) -> bool {
    !is_elsewhere(path, root) && has_plain_names(path)
}

/// The user's own folder, `%USERPROFILE%`.
pub fn home() -> Option<OsString> {
    std::env::home_dir().map(PathBuf::into_os_string)
}

/// `str(Path(text))`: with `\`, without doubled or trailing separators, and
/// without `.`.
pub fn written_by_python(text: &str) -> String {
    let parts = Path::new(text).components();
    let path: PathBuf = parts.filter(|part| *part != Component::CurDir).collect();
    match path.as_os_str().is_empty() {
        true => ".".to_string(),
        false => path.to_string_lossy().into_owned(),
    }
}

/// `core/prompt_files.py::real_path`: where *path* leads, with every link in it
/// followed, whether there is anything or not.
///
/// *only_in*: the folders that a path somebody else wrote may lead into; none
/// for any. As on Unix, it stops at a `..` out of any other, unless that is
/// above one. It also stops at one behind a link. The system takes the `..` off
/// the name before it looks at the link, a Unix after, so the two would open
/// different files.
pub fn follow(path: &Path, only_in: &[&Path]) -> Result<PathBuf, NotFollowed> {
    let stop = |why| NotFollowed {
        so_far: std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf()),
        why,
    };
    // (Behind `\\?\` a name is only itself, but for a file's streams. One with
    // a `/` in it would be several as soon as it is written without that.)
    let is_plain = match is_verbatim(path) {
        true => path.components().all(|part| match part {
            Component::Normal(name) => !name.to_string_lossy().contains([':', '/']),
            _ => true,
        }),
        false => has_plain_names(path),
    };
    if !is_plain {
        return Err(stop(io::Error::other(
            "Windows takes a name in it for something else",
        )));
    }
    let whole = if path.is_absolute() {
        path.to_path_buf()
    } else if is_whole(path) {
        std::path::absolute(path).map_err(stop)?
    } else {
        std::env::current_dir().map_err(stop)?.join(path)
    };
    if !only_in.is_empty() {
        if only_in.iter().all(|root| is_elsewhere(&whole, root)) {
            return Err(stop(through_another_folder()));
        }
        let mut named = PathBuf::new();
        for part in whole.components() {
            if part != Component::ParentDir {
                named.push(part);
                continue;
            }
            let here = real(&named)?;
            if !named.pop() {
                continue;
            }
            if !is_around(&here, only_in) || here.parent() != Some(real(&named)?.as_path()) {
                return Err(stop(through_another_folder()));
            }
        }
    }
    real(&std::path::absolute(&whole).map_err(stop)?)
}

/// [`follow`], for a whole path without `..`.
fn real(path: &Path) -> Result<PathBuf, NotFollowed> {
    let mut path = path.to_path_buf();
    let mut links = 0;
    loop {
        let stop = |why| {
            Err(NotFollowed {
                so_far: path.clone(),
                why,
            })
        };
        // The longest part of it that is there, and the names behind that.
        let mut here = path.clone();
        let mut missing: Vec<OsString> = Vec::new();
        let target = loop {
            let stopped = match canonical(&here) {
                Ok(mut real) => {
                    real.extend(missing.iter().rev());
                    return Ok(real);
                }
                Err(stopped) => stopped,
            };
            match here.symlink_metadata() {
                Ok(found) if found.file_type().is_symlink() => {
                    links += 1;
                    if links > MAX_LINKS {
                        return stop(too_many_links());
                    }
                    match std::fs::read_link(&here) {
                        Ok(target) => break target,
                        Err(why) => return stop(why),
                    }
                }
                // It is there, and the system doesn't say where.
                Ok(_) => return stop(stopped),
                Err(why) if is_not_there(&why) => {
                    let Some(name) = here.file_name().map(OsStr::to_os_string) else {
                        return stop(why);
                    };
                    missing.push(name);
                    here.pop();
                }
                Err(why) => return stop(why),
            }
        };
        let folder = here.parent().unwrap_or(&here);
        let mut next = match std::path::absolute(folder.join(target)) {
            Ok(next) => next,
            Err(why) => return stop(why),
        };
        next.extend(missing.iter().rev());
        path = next;
    }
}

fn is_not_there(why: &io::Error) -> bool {
    matches!(
        why.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
    )
}

#[cfg(test)]
mod tests {
    use super::super::path_is_inside;
    use super::*;
    use crate::test_support;

    /// A folder of its own for a test, by the name that the system has for it.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("e-paths-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Scratch(canonical(&dir).unwrap())
        }

        fn file(&self, name: &str) -> PathBuf {
            let path = self.0.join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, "x").unwrap();
            path
        }

        fn folder(&self, name: &str) -> PathBuf {
            let path = self.0.join(name);
            std::fs::create_dir_all(&path).unwrap();
            path
        }

        /// A junction, which needs no special right to make.
        fn junction(&self, name: &str, target: &Path) -> PathBuf {
            let link = self.0.join(name);
            test_support::junction(target, &link);
            link
        }

        /// A symbolic link, where this user may make one.
        fn link(&self, name: &str, target: &Path) -> Option<PathBuf> {
            let link = self.0.join(name);
            std::os::windows::fs::symlink_file(target, &link).ok()?;
            Some(link)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn leads_into(path: &Path, root: &Path) -> bool {
        follow(path, &[root]).is_ok_and(|real| path_is_inside(&real, root))
    }

    /// Whether *path*, seen from *root*, leads into it.
    fn inside(root: &Path, path: &str) -> bool {
        leads_into(&root.join(path), root)
    }

    /// The short name of what is at *path*, where the drive has those.
    fn short_name(path: &Path) -> Option<PathBuf> {
        use std::os::windows::ffi::{OsStrExt, OsStringExt};
        use windows_sys::Win32::Storage::FileSystem::GetShortPathNameW;
        let long: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
        let mut short = vec![0u16; 1024];
        // SAFETY: both buffers live through the call, and it is told their size.
        let len = unsafe { GetShortPathNameW(long.as_ptr(), short.as_mut_ptr(), 1024) };
        let short = PathBuf::from(OsString::from_wide(&short[..len as usize]));
        (len > 0 && short != path).then_some(short)
    }

    /// What `PureWindowsPath(folder) / path` gives in Python.
    #[test]
    fn a_path_with_a_drive_only_is_seen_from_a_folder_on_that_drive() {
        for (folder, path, seen) in [
            (r"C:\flows", "C:x.yml", r"C:\flows\x.yml"),
            (r"C:\flows", r"c:sub\x.yml", r"C:\flows\sub\x.yml"),
            (r"C:\flows", r"C:..\x.yml", r"C:\flows\..\x.yml"),
            (r"C:\flows", "D:x.yml", "D:x.yml"),
            (r"C:\flows", r"C:\x.yml", r"C:\x.yml"),
            (r"C:\flows", "x.yml", r"C:\flows\x.yml"),
            (r"\\host\share\flows", "C:x.yml", "C:x.yml"),
            ("", "C:x.yml", "C:x.yml"),
        ] {
            let found = seen_from_folder(Path::new(folder), Path::new(path));
            assert_eq!(found, Path::new(seen), "{path} from {folder}");
        }
    }

    #[test]
    fn a_path_inside_is_inside_however_it_is_written() {
        let scratch = Scratch::new("inside");
        let own = scratch.folder("Own Folder");
        scratch.file("Own Folder/Sub/File.yml");
        for path in [
            "Sub/File.yml",
            r"Sub\File.yml",
            r".\Sub/.\File.yml",
            r"Sub\..\Sub\File.yml",
            "SUB/file.YML",
            "Sub//File.yml",
            r"..\Own Folder\Sub\File.yml",
            "gone.yml",
            r"gone\..\Sub\File.yml",
            r"Sub\gone\x.yml",
        ] {
            assert!(inside(&own, path), "{path}");
        }
        let file = own.join(r"Sub\File.yml");
        let text = file.to_str().unwrap().to_string();
        for path in [
            text.clone(),
            text.to_uppercase(),
            text.replace('\\', "/"),
            format!(r"\\?\{text}"),
        ] {
            assert_eq!(follow(Path::new(&path), &[]).unwrap(), file, "{path}");
            assert!(inside(&own, &path), "{path}");
        }
        if let Some(short) = short_name(&file) {
            assert_eq!(follow(&short, &[]).unwrap(), file);
            assert!(leads_into(&short, &own));
        }
    }

    #[test]
    fn a_path_that_leads_out_is_outside_however_it_is_written() {
        let scratch = Scratch::new("outside");
        let own = scratch.folder("own");
        let secret = scratch.file("secret.yml");
        scratch.file("own2/secret.yml");
        let drive = secret.to_str().unwrap()[..2].to_string();
        let on_drive = secret.to_str().unwrap()[2..].to_string();
        for path in [
            r"..\secret.yml".to_string(),
            "../secret.yml".to_string(),
            r"..\OWN\..\secret.yml".to_string(),
            r"..\own2\secret.yml".to_string(),
            r"sub\..\..\secret.yml".to_string(),
            r"..\gone\..\own\x.yml".to_string(),
            r"..\own2\..\own\x.yml".to_string(),
            "..".to_string(),
            secret.to_str().unwrap().to_string(),
            format!(r"\\?\{}", secret.display()),
            format!(r"\\.\{}", secret.display()),
            on_drive,
            format!("{drive}secret.yml"),
            format!("{drive}..\\secret.yml"),
        ] {
            assert!(!inside(&own, &path), "{path}");
        }
        if let Some(short) = short_name(&secret) {
            assert!(!leads_into(&short, &own));
        }
    }

    #[test]
    fn a_name_that_means_something_else_is_refused() {
        let scratch = Scratch::new("names");
        let own = scratch.folder("own");
        scratch.file("own/file.yml");
        for path in [
            "file.yml:stream",
            "file.yml::$DATA",
            "file.yml.",
            "file.yml ",
            "file.yml. .",
            r"sub.\file.yml",
            r"sub \..\file.yml",
            "NUL",
            "nul.yml",
            r"sub\con.yml",
            "COM1",
            "lpt9.txt",
            "aux .yml",
            "CONIN$",
            "file?.yml",
        ] {
            assert!(!inside(&own, path), "{path}");
            assert!(follow(&own.join(path), &[]).is_err(), "{path}");
            assert!(!stays_here(Path::new(path), &own), "{path}");
        }
        for name in [
            "command.yml",
            "com10.yml",
            "null",
            ".hidden",
            "a.b.c",
            "naïve ü",
        ] {
            assert!(is_plain_name(OsStr::new(name)), "{name}");
        }
    }

    /// Behind `\\?\`, `gone/../../x` is one name, and three without that.
    #[test]
    fn a_slash_in_a_name_is_refused() {
        let scratch = Scratch::new("slash");
        let own = scratch.folder("own");
        scratch.file("secret.yml");
        for path in [r"gone\a/../../../secret.yml", "a/../../secret.yml", "a/b"] {
            let path = PathBuf::from(format!(r"\\?\{}\{path}", own.display()));
            assert!(!leads_into(&path, &own), "{path:?}");
            assert!(follow(&path, &[]).is_err(), "{path:?}");
            assert!(!stays_here(&path, &own), "{path:?}");
            assert_eq!(plainly_written(path.clone()).as_os_str(), path.as_os_str());
        }
    }

    #[test]
    fn another_computer_is_never_asked() {
        let own = Path::new(r"C:\own");
        let share = Path::new(r"\\Server\Share\own");
        for path in [
            r"\\server\share\x.yml",
            "//server/share/x.yml",
            r"\\?\UNC\server\share\x.yml",
            r"\\.\pipe\x",
            r"\\?\GLOBALROOT\Device\x",
            r"\\localhost\c$\own\x.yml",
        ] {
            let path = Path::new(path);
            assert!(is_whole(path), "{path:?}");
            assert!(is_elsewhere(path, own), "{path:?}");
            assert!(!stays_here(path, own), "{path:?}");
            assert!(!leads_into(path, own), "{path:?}");
        }
        for path in [r"\\server\share\own\x.yml", r"\\?\UNC\server\SHARE\own"] {
            assert!(!is_elsewhere(Path::new(path), share), "{path}");
        }
        assert!(is_elsewhere(Path::new(r"\\server\other\own"), share));
        for path in ["x.yml", r"C:\x.yml", r"\x.yml", "C:x.yml", r"\\?\C:\x.yml"] {
            assert!(!is_elsewhere(Path::new(path), own), "{path}");
        }
        for path in [r"\x.yml", "/x.yml", "C:x.yml", "c:"] {
            assert!(is_whole(Path::new(path)), "{path}");
        }
        assert!(!is_whole(Path::new(r"x\y")));
    }

    #[test]
    fn a_junction_is_where_it_leads() {
        let scratch = Scratch::new("junction");
        let own = scratch.folder("own");
        let other = scratch.folder("other");
        scratch.file("other/secret.yml");
        scratch.file("own/sub/file.yml");
        scratch.junction("own/out", &other);
        scratch.junction("own/in", &own.join("sub"));
        scratch.junction("own/gone", &scratch.0.join("not there"));
        scratch.junction("way-in", &own);
        for path in [
            r"out\secret.yml",
            r"OUT\secret.yml",
            r"out\not-there.yml",
            r"out\..\sub\file.yml",
            r"gone\x.yml",
        ] {
            assert!(!inside(&own, path), "{path}");
        }
        assert!(inside(&own, r"in\file.yml"));
        assert!(leads_into(&scratch.0.join(r"way-in\sub\file.yml"), &own));
        assert_eq!(
            follow(&own.join(r"gone\x.yml"), &[]).unwrap(),
            scratch.0.join(r"not there\x.yml")
        );
        // What the system opens at this one is beside the junction.
        assert_eq!(
            follow(&own.join(r"out\..\sub\file.yml"), &[]).unwrap(),
            own.join(r"sub\file.yml")
        );
    }

    #[test]
    fn a_symbolic_link_is_where_it_leads() {
        let scratch = Scratch::new("symlink");
        let own = scratch.folder("own");
        let secret = scratch.file("secret.yml");
        let Some(_) = scratch.link("own/out.yml", &secret) else {
            return; // This user may not make one.
        };
        scratch.link("own/back.yml", Path::new(r"..\secret.yml"));
        scratch.link("own/gone.yml", Path::new(r"..\gone.yml"));
        scratch.link("own/circle.yml", Path::new("circle.yml"));
        scratch.link("own/fine.yml", Path::new(r"sub\x.yml"));
        for path in ["out.yml", "back.yml", "gone.yml", "circle.yml"] {
            assert!(!inside(&own, path), "{path}");
        }
        assert!(inside(&own, "fine.yml"));
        assert_eq!(
            follow(&own.join("circle.yml"), &[])
                .unwrap_err()
                .to_string(),
            "Too many levels of symbolic links"
        );
    }

    #[test]
    fn one_place_has_one_id() {
        let scratch = Scratch::new("id");
        let own = scratch.folder("own");
        let junction = scratch.junction("same", &own);
        let id = file_id(&own).unwrap();
        assert_eq!(file_id(&junction), Some(id));
        assert_eq!(file_id(&scratch.0.join("OWN")), Some(id));
        assert_ne!(file_id(&scratch.0), Some(id));
        assert_eq!(file_id(&scratch.0.join("gone")), None);
    }

    #[test]
    fn a_path_longer_than_260_is_like_any_other() {
        let scratch = Scratch::new("long");
        let mut long = scratch.0.clone();
        for _ in 0..8 {
            long.push("a folder with a name of fifty letters, or about so");
        }
        std::fs::create_dir_all(&long).unwrap();
        let file = long.join("file.yml");
        std::fs::write(&file, "x").unwrap();
        assert!(file.as_os_str().len() > 260);
        assert_eq!(follow(&file, &[]).unwrap(), file);
        assert!(leads_into(&file, &scratch.0));
        assert!(!leads_into(&scratch.0.join("x.yml"), &long));
    }

    #[test]
    fn a_name_only_the_system_can_write_keeps_its_prefix() {
        for (given, plain) in [
            (r"\\?\C:\a\b.yml", r"C:\a\b.yml"),
            (r"\\?\C:\", r"C:\"),
            (r"\\?\UNC\server\share\a", r"\\server\share\a"),
            (r"\\?\C:\a.\b", r"\\?\C:\a.\b"),
            (r"\\?\C:\nul", r"\\?\C:\nul"),
            (r"\\?\Volume{x}\a", r"\\?\Volume{x}\a"),
        ] {
            let got = plainly_written(PathBuf::from(given));
            assert_eq!(got.as_os_str(), OsStr::new(plain));
        }
    }

    #[test]
    fn paths_are_written_as_python_writes_them() {
        for (given, written) in [
            ("a/./b//c/", r"a\b\c"),
            (".", "."),
            ("", "."),
            (r"C:/x\y", r"C:\x\y"),
            ("../a", r"..\a"),
        ] {
            assert_eq!(written_by_python(given), written);
        }
    }
}
