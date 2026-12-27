//! The pictures that a run's values name. The page asks for one by the value and its place among
//! them, never by a path, and gets only what is a picture in the folder that the run works in.

use std::io::Read;
use std::path::{Path, PathBuf};

use base64::Engine;
use serde_json::Value;

use crate::run_view::Moment;

const ENDINGS: [&str; 5] = ["png", "jpg", "jpeg", "gif", "webp"];
/// So many of a value's pictures are looked for.
const MOST: usize = 24;
/// The largest picture that is read, in bytes.
const LARGEST: u64 = 20 * 1024 * 1024;

/// A picture that a value names.
#[derive(Debug, PartialEq)]
pub(crate) struct Image {
    /// As the value has it.
    pub name: String,
    path: PathBuf,
}

impl Moment<'_> {
    /// The pictures that a value names and that are there.
    pub(crate) fn images(&self, id: &str) -> Vec<Image> {
        let files = &self.reader.files;
        let document = files.document.as_deref();
        let folder = files.started_in.as_deref();
        let folder = folder.or(document.and_then(Path::parent));
        let node = self.flat.get(id);
        match (folder, node) {
            (Some(folder), Some(node)) => images_in(node.value, folder),
            _ => Vec::new(),
        }
    }
}

impl Image {
    /// Its content as a `data:` address.
    pub fn read(&self) -> Result<String, String> {
        let name = &self.name;
        let failed = |error: std::io::Error| format!("{name} can't be read: {error}");
        let file = std::fs::File::open(&self.path).map_err(failed)?;
        let mut bytes = Vec::new();
        let mut part = file.take(LARGEST + 1);
        part.read_to_end(&mut bytes).map_err(failed)?;
        if bytes.len() as u64 > LARGEST {
            return Err(format!("{name} is larger than 20 MB"));
        }
        // What it is called says nothing of what is in it.
        let kind = kind_of(&bytes).ok_or_else(|| format!("{name} isn't a picture"))?;
        let text = base64::engine::general_purpose::STANDARD.encode(&bytes);
        Ok(format!("data:{kind};base64,{text}"))
    }
}

fn images_in(value: &Value, folder: &Path) -> Vec<Image> {
    let mut names = Vec::new();
    collect_names(value, &mut names);
    let Ok(folder) = folder.canonicalize() else {
        return Vec::new();
    };
    let images = names.into_iter().filter_map(|name| {
        // Links are followed first, so none leads out of the folder.
        let path = folder.join(name).canonicalize().ok()?;
        let is_ours = path.starts_with(&folder) && path.is_file();
        is_ours.then(|| Image {
            name: name.to_string(),
            path,
        })
    });
    images.collect()
}

/// The texts in a value that are the name of a picture and nothing else.
fn collect_names<'v>(value: &'v Value, names: &mut Vec<&'v str>) {
    match value {
        Value::String(text) => {
            let name = text.trim();
            let ending = Path::new(name).extension().and_then(|end| end.to_str());
            let is_picture = ending.is_some_and(|end| {
                let same = |known: &&str| end.eq_ignore_ascii_case(known);
                ENDINGS.iter().any(|known| same(known))
            });
            let is_name = is_picture && name.len() < 1024 && !name.contains(['\n', '\0']);
            if is_name && names.len() < MOST && !names.contains(&name) {
                names.push(name);
            }
        }
        Value::Array(items) => items.iter().for_each(|item| collect_names(item, names)),
        Value::Object(keys) => keys.values().for_each(|item| collect_names(item, names)),
        _ => {}
    }
}

fn kind_of(bytes: &[u8]) -> Option<&'static str> {
    match bytes {
        [0x89, b'P', b'N', b'G', ..] => Some("image/png"),
        [0xff, 0xd8, 0xff, ..] => Some("image/jpeg"),
        [b'G', b'I', b'F', b'8', ..] => Some("image/gif"),
        [
            b'R',
            b'I',
            b'F',
            b'F',
            _,
            _,
            _,
            _,
            b'W',
            b'E',
            b'B',
            b'P',
            ..,
        ] => Some("image/webp"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\nrest";

    fn names(value: Value, folder: &Path) -> Vec<String> {
        let images = images_in(&value, folder).into_iter();
        images.map(|image| image.name).collect()
    }

    #[test]
    fn a_value_names_only_pictures_in_the_folder_of_the_run() {
        let outside = tempfile::tempdir().unwrap();
        let folder = outside.path().join("project");
        std::fs::create_dir_all(folder.join("out")).unwrap();
        for file in ["secret.png", "project/out/a.PNG", "project/out/notes.txt"] {
            std::fs::write(outside.path().join(file), PNG).unwrap();
        }
        let whole = folder.join("out/a.PNG").to_string_lossy().into_owned();
        assert_eq!(names(json!("out/a.PNG\n"), &folder), ["out/a.PNG"]);
        assert_eq!(names(json!(whole), &folder), [whole.as_str()]);
        let more = json!({"files": ["out/a.PNG", "out/gone.png", "out/notes.txt"], "n": 1});
        assert_eq!(names(more, &folder), ["out/a.PNG"]);
        let secret = outside.path().join("secret.png");
        for name in ["../secret.png", &secret.to_string_lossy()] {
            assert_eq!(names(json!(name), &folder), [""; 0], "{name}");
        }
        assert_eq!(names(json!("I wrote out/a.PNG"), &folder), [""; 0]);
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&secret, folder.join("link.png")).unwrap();
            assert_eq!(names(json!("link.png"), &folder), [""; 0]);
        }
    }

    #[test]
    fn a_picture_is_known_by_what_is_in_it_and_isnt_too_large() {
        let folder = tempfile::tempdir().unwrap();
        let address = |bytes: &[u8]| {
            std::fs::write(folder.path().join("a.png"), bytes).unwrap();
            images_in(&json!("a.png"), folder.path())[0].read()
        };
        assert_eq!(
            address(PNG).unwrap(),
            "data:image/png;base64,iVBORw0KGgpyZXN0"
        );
        assert!(
            address(b"\xff\xd8\xff")
                .unwrap()
                .starts_with("data:image/jpeg")
        );
        let error = address(b"<svg onload='x'/>").unwrap_err();
        assert_eq!(error, "a.png isn't a picture");
        let file = std::fs::File::create(folder.path().join("a.png")).unwrap();
        file.set_len(LARGEST + 1).unwrap();
        let error = images_in(&json!("a.png"), folder.path())[0]
            .read()
            .unwrap_err();
        assert_eq!(error, "a.png is larger than 20 MB");
    }
}
