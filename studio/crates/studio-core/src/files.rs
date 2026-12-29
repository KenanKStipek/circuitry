//! The text files of the open folder: read with a version, and written only over what was read. The
//! page names a file by its path in the folder, and nothing outside the folder can be named.

use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use specta::Type;

/// Nobody writes a longer text by hand, and an editor gets slow with it.
const MOST_BYTES: u64 = 2_000_000;

/// Folders that hold what other programs made.
const LEFT_OUT: [&str; 4] = ["node_modules", "target", "venv", "__pycache__"];

/// A file's text as the editor has it: every line ends with `\n`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Type)]
pub struct FileText {
    pub text: String,
    pub version: Version,
}

/// Which content a file had: a digest of its bytes, so that a file that was only touched, or changed
/// and changed back, is still the same.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct Version(String);

/// What came of a write.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Type)]
#[serde(tag = "result", rename_all = "lowercase")]
pub enum Written {
    Saved {
        version: Version,
    },
    /// Nothing was written: the file isn't what the page has seen. `now` is what is there, or
    /// nothing if the file is gone.
    Changed {
        now: Option<FileText>,
    },
}

/// Whether a folder or a file with this name is never shown: hidden ones, and what programs make.
pub fn is_left_out(name: &str) -> bool {
    name.starts_with('.') || LEFT_OUT.contains(&name)
}

/// The file that `name` (`prompts/review.md`) means in the folder `root`. It may not exist yet.
pub fn locate(root: &Path, name: &str) -> Result<PathBuf, String> {
    let refused = || format!("“{name}” isn’t a name for a file in this folder");
    let is_plain = |part: &str| {
        !part.is_empty()
            && !is_left_out(part)
            && part.trim() == part
            && !part.ends_with('.')
            && !part.contains(['\\', ':', '<', '>', '"', '|', '?', '*'])
            && !part.contains(char::is_control)
    };
    if !name.split('/').all(is_plain) {
        return Err(refused());
    }
    let path = root.join(name);
    // A link may lead out of the folder: what is there of the path has to be inside.
    let there = path.ancestors().find(|part| part.exists());
    let inside = there
        .and_then(|part| part.canonicalize().ok())
        .zip(root.canonicalize().ok())
        .is_some_and(|(part, root)| part.starts_with(root));
    if inside { Ok(path) } else { Err(refused()) }
}

/// What the page calls the file at *path*, if it is in the open *folder*.
pub fn name_in(folder: &Path, path: &Path) -> Option<String> {
    let folder = folder.canonicalize().ok()?;
    let path = path.canonicalize().ok()?;
    let parts = path.strip_prefix(folder).ok()?.components();
    let parts = parts.map(|part| part.as_os_str().to_string_lossy());
    Some(parts.collect::<Vec<_>>().join("/"))
}

/// What is in the file now, or nothing if there is no such file.
pub fn read(root: &Path, name: &str) -> Result<Option<FileText>, String> {
    let path = locate(root, name)?;
    let Some(bytes) = bytes(&path, name)? else {
        return Ok(None);
    };
    Ok(Some(FileText {
        text: with_newlines(decoded(&bytes, name)?),
        version: version(&bytes),
    }))
}

/// The text of a file that a document names, which may be outside the open folder. Nothing for what
/// isn't a text that [`read`] would give: `/dev/zero`, or gigabytes.
pub(crate) fn text_at(path: &Path) -> Option<String> {
    let bytes = bytes(path, "").ok()??;
    Some(with_newlines(std::str::from_utf8(&bytes).ok()?))
}

/// Writes the text if the file still is what `seen` says; without `seen`, if there is no file.
/// Lines that didn't change keep their line endings, and new ones get those of the others. The file
/// keeps its permissions, and a crash leaves either the old text or the new one.
pub fn write(
    root: &Path,
    name: &str,
    text: &str,
    seen: Option<&Version>,
) -> Result<Written, String> {
    let failed = |error: std::io::Error| format!("Can’t save {name}: {error}");
    let path = locate(root, name)?;
    let old = bytes(&path, name)?;
    if old.as_deref().map(version).as_ref() != seen {
        return Ok(Written::Changed {
            now: read(root, name)?,
        });
    }
    let new = match &old {
        Some(old) => with_endings_of(decoded(old, name)?, text),
        None => text.to_string(),
    };
    // A link stays a link: the file it leads to is written.
    let path = path.canonicalize().unwrap_or(path);
    let folder = path.parent().unwrap_or(root);
    std::fs::create_dir_all(folder).map_err(failed)?;
    let mut file = temporary_file(folder).map_err(failed)?;
    file.write_all(new.as_bytes()).map_err(failed)?;
    file.as_file().sync_all().map_err(failed)?;
    if old.is_some() {
        let permissions = std::fs::metadata(&path).map_err(failed)?.permissions();
        if permissions.readonly() {
            return Err(format!("Can’t save {name}: it is read-only"));
        }
        file.as_file()
            .set_permissions(permissions)
            .map_err(failed)?;
        file.persist(&path).map_err(|error| failed(error.error))?;
    } else if let Err(error) = file.persist_noclobber(&path) {
        if error.error.kind() == std::io::ErrorKind::AlreadyExists {
            return Ok(Written::Changed {
                now: read(root, name)?,
            });
        }
        return Err(failed(error.error));
    }
    Ok(Written::Saved {
        version: version(new.as_bytes()),
    })
}

/// With the permissions that any new file gets, not only its owner's.
fn temporary_file(folder: &Path) -> std::io::Result<tempfile::NamedTempFile> {
    let mut builder = tempfile::Builder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(std::fs::Permissions::from_mode(0o666));
    }
    builder.prefix(".studio-").tempfile_in(folder)
}

pub(crate) fn bytes(path: &Path, name: &str) -> Result<Option<Vec<u8>>, String> {
    let failed = |error: std::io::Error| format!("Can’t read {name}: {error}");
    match std::fs::metadata(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(failed(error)),
        Ok(about) if !about.is_file() => return Err(format!("{name} isn’t a file")),
        Ok(about) if about.len() > MOST_BYTES => {
            return Err(format!("{name} is too large to be written here"));
        }
        Ok(_) => {}
    }
    std::fs::read(path).map(Some).map_err(failed)
}

fn decoded<'b>(bytes: &'b [u8], name: &str) -> Result<&'b str, String> {
    std::str::from_utf8(bytes).map_err(|_| format!("{name} isn’t text in UTF-8"))
}

pub(crate) fn version(bytes: &[u8]) -> Version {
    let digest = Sha256::digest(bytes);
    Version(digest.iter().map(|byte| format!("{byte:02x}")).collect())
}

/// The text with `\n` at the end of every line.
fn with_newlines(text: &str) -> String {
    let lines: Vec<_> = lines(text).map(|(line, _)| line).collect();
    lines.join("\n")
}

/// Each line with what ends it: `\n`, `\r\n`, `\r`, or nothing for the last.
fn lines(text: &str) -> impl Iterator<Item = (&str, &str)> {
    let mut rest = Some(text);
    std::iter::from_fn(move || {
        let text = rest?;
        let Some(at) = text.find(['\r', '\n']) else {
            rest = None;
            return Some((text, ""));
        };
        let length = if text[at..].starts_with("\r\n") { 2 } else { 1 };
        rest = Some(&text[at + length..]);
        Some((&text[..at], &text[at..at + length]))
    })
}

/// `new`, whose lines end with `\n`, with the line endings of `old`.
fn with_endings_of(old: &str, new: &str) -> String {
    if !old.contains('\r') {
        return new.to_string();
    }
    let old: Vec<_> = lines(old).collect();
    let new: Vec<_> = new.split('\n').collect();
    let count = |ending: &str| old.iter().filter(|line| line.1 == ending).count();
    let usual = ["\n", "\r\n", "\r"]
        .into_iter()
        .max_by_key(|ending| count(ending));
    let same = |pairs: &mut dyn Iterator<Item = (&(&str, &str), &&str)>| {
        pairs.take_while(|(old, new)| old.0 == **new).count()
    };
    let above = same(&mut old.iter().zip(&new));
    let most_below = old.len().min(new.len()) - above;
    let below = same(&mut old.iter().rev().zip(new.iter().rev())).min(most_below);
    let mut text = String::new();
    for (index, line) in new.iter().enumerate() {
        text += line;
        if index + 1 == new.len() {
            break;
        }
        let kept = if index < above {
            old[index].1
        } else if index >= new.len() - below {
            old[index + old.len() - new.len()].1
        } else {
            ""
        };
        text += if kept.is_empty() {
            usual.unwrap_or("\n")
        } else {
            kept
        };
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    fn save(root: &Path, name: &str, text: &str) -> Written {
        let seen = read(root, name).unwrap().map(|file| file.version);
        write(root, name, text, seen.as_ref()).unwrap()
    }

    #[test]
    fn a_file_is_only_written_over_what_was_read() {
        let folder = folder();
        let path = folder.path().join("a.yml");
        std::fs::write(&path, "one\n").unwrap();
        let seen = read(folder.path(), "a.yml").unwrap().unwrap();
        std::fs::write(&path, "somebody else’s\n").unwrap();
        let result = write(folder.path(), "a.yml", "mine\n", Some(&seen.version)).unwrap();
        let Written::Changed { now: Some(now) } = result else {
            panic!("{result:?}");
        };
        assert_eq!(now.text, "somebody else’s\n");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), now.text);
        // Once that was seen, it can be written over.
        let result = write(folder.path(), "a.yml", "mine\n", Some(&now.version)).unwrap();
        let saved = read(folder.path(), "a.yml").unwrap().unwrap();
        assert_eq!(saved.text, "mine\n");
        assert_eq!(
            result,
            Written::Saved {
                version: saved.version
            }
        );
    }

    #[test]
    fn a_file_that_is_gone_or_came_meanwhile_is_told_about() {
        let folder = folder();
        let new = write(folder.path(), "sub/a.yml", "text", None).unwrap();
        let Written::Saved { version } = new else {
            panic!("{new:?}");
        };
        let again = write(folder.path(), "sub/a.yml", "other", None).unwrap();
        assert!(matches!(again, Written::Changed { now: Some(now) } if now.text == "text"));
        std::fs::remove_file(folder.path().join("sub/a.yml")).unwrap();
        let gone = write(folder.path(), "sub/a.yml", "other", Some(&version)).unwrap();
        assert_eq!(gone, Written::Changed { now: None });
        assert!(!folder.path().join("sub/a.yml").exists());
    }

    #[test]
    fn line_endings_and_a_missing_last_one_stay() {
        let folder = folder();
        let path = folder.path().join("a.yml");
        for (old, new, expected) in [
            ("a\r\nb", "a\nx\nb", "a\r\nx\r\nb"),
            ("a\r\nb\r\n", "a\nb\nc\n", "a\r\nb\r\nc\r\n"),
            ("a\nb", "a\nc", "a\nc"),
            // Only the lines that changed are touched.
            ("a\nb\r\nc\r\nd\n", "a\nb\nnew\nd\n", "a\nb\r\nnew\r\nd\n"),
            ("a\r\nb\nc\n", "b\nc\n", "b\nc\n"),
            ("a\rb\r", "a\nb\nc\n", "a\rb\rc\r"),
            ("\u{feff}a\r\n", "\u{feff}a\nb\n", "\u{feff}a\r\nb\r\n"),
        ] {
            std::fs::write(&path, old).unwrap();
            let shown = read(folder.path(), "a.yml").unwrap().unwrap().text;
            assert!(!shown.contains('\r'));
            save(folder.path(), "a.yml", &shown);
            assert_eq!(std::fs::read_to_string(&path).unwrap(), old);
            save(folder.path(), "a.yml", new);
            assert_eq!(std::fs::read_to_string(&path).unwrap(), expected);
        }
    }

    #[test]
    fn only_files_in_the_folder_have_a_name() {
        let folder = folder();
        let root = folder.path().join("open");
        std::fs::create_dir(&root).unwrap();
        std::fs::write(folder.path().join("secret.yml"), "").unwrap();
        for name in [
            "",
            "/etc/passwd",
            "../secret.yml",
            "a/../../secret.yml",
            "./a.yml",
            "a//b.yml",
            ".git/config",
            "a/.env",
            "C:\\x.yml",
            "C:x.yml",
            "a\\b.yml",
            "a.yml ",
            "a.",
            "a\n.yml",
            "node_modules/a.yml",
        ] {
            assert!(read(&root, name).is_err(), "{name:?}");
            assert!(write(&root, name, "", None).is_err(), "{name:?}");
        }
        assert_eq!(read(&root, "prompts/über uns.md"), Ok(None));
    }

    #[cfg(unix)]
    #[test]
    fn a_link_is_followed_only_inside_the_folder() {
        use std::os::unix::fs::symlink;
        let folder = folder();
        let root = folder.path().join("open");
        std::fs::create_dir(&root).unwrap();
        std::fs::write(folder.path().join("outside.yml"), "").unwrap();
        std::fs::write(root.join("real.yml"), "a").unwrap();
        symlink(folder.path().join("outside.yml"), root.join("out.yml")).unwrap();
        symlink(folder.path(), root.join("up")).unwrap();
        symlink("real.yml", root.join("in.yml")).unwrap();
        assert!(read(&root, "out.yml").is_err());
        assert!(write(&root, "up/new.yml", "", None).is_err());
        save(&root, "in.yml", "b");
        assert!(root.join("in.yml").is_symlink());
        assert_eq!(std::fs::read_to_string(root.join("real.yml")).unwrap(), "b");
    }

    #[cfg(unix)]
    #[test]
    fn permissions_stay_and_a_read_only_file_too() {
        use std::os::unix::fs::PermissionsExt;
        let folder = folder();
        let path = folder.path().join("a.yml");
        std::fs::write(&path, "a").unwrap();
        let set = |mode| std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode));
        set(0o750).unwrap();
        save(folder.path(), "a.yml", "b");
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o750
        );
        set(0o440).unwrap();
        let seen = read(folder.path(), "a.yml").unwrap().unwrap().version;
        assert!(write(folder.path(), "a.yml", "c", Some(&seen)).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "b");
        assert_eq!(std::fs::read_dir(folder.path()).unwrap().count(), 1);
    }

    #[test]
    fn what_is_not_text_is_not_opened() {
        let folder = folder();
        std::fs::write(folder.path().join("a.md"), [0xff, 0xfe, 0x00]).unwrap();
        let error = read(folder.path(), "a.md").unwrap_err();
        assert_eq!(error, "a.md isn’t text in UTF-8");
    }

    #[test]
    fn a_file_of_a_run_has_a_name_only_in_the_open_folder() {
        let outside = tempfile::tempdir().unwrap();
        let folder = outside.path().join("project");
        std::fs::create_dir_all(folder.join("flows")).unwrap();
        for file in ["a.yml", "project/flows/b.yml"] {
            std::fs::write(outside.path().join(file), "effects: []").unwrap();
        }
        let name = |path: &str| name_in(&folder, &outside.path().join(path));
        assert_eq!(name("project/flows/b.yml").unwrap(), "flows/b.yml");
        assert_eq!(name("a.yml"), None);
        assert_eq!(name("project/gone.yml"), None);
    }
}
