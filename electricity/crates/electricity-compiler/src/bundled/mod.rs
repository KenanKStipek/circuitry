//! Circuitry's own library of orchestrations, `cof`'s
//! `src/circuitry/curation/`, which is part of this program: no file of it is
//! on the disk. Each has a path all the same, under [`root`], so that a
//! document from it is found, read, digested and confined as any other is.
//! Nothing under that path is ever looked up on the disk, and nothing on the
//! disk is found there.

mod files;

use electricity_value::Value;
use std::collections::BTreeSet;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::OnceLock;

/// The folder that is only in this program. Its name can't be mistaken for a
/// real one.
const PROGRAM: &str = "(circuitry)";
const LIBRARY: &str = "curation";

/// Where the bundled library is (`cli/registry.py::_curation_dir`).
pub fn root() -> PathBuf {
    Path::new("/").join(PROGRAM).join(LIBRARY)
}

/// Whether *path* is one that only this program has, whether or not there is
/// anything. Never look for it on the disk.
pub(crate) fn owns(path: &Path) -> bool {
    path.is_absolute() && path.components().nth(1) == Some(Component::Normal(PROGRAM.as_ref()))
}

/// `cli/document_consent.py::is_bundled`: whether the file at *path*, resolved,
/// is one of Circuitry's own library: a part of the program, which nobody is
/// asked about once more when a document uses it.
pub fn is_bundled(path: &Path) -> bool {
    path.starts_with(root())
}

/// *path* in the bundled library, as [`files::FILES`] has it. `None` for one
/// that leads out of it, or through a folder that isn't there.
fn name_of(path: &Path) -> Option<String> {
    let mut folders: Vec<&str> = Vec::new();
    for part in path.strip_prefix(root()).ok()?.components() {
        match part {
            Component::Normal(name) => folders.push(name.to_str()?),
            Component::ParentDir => {
                let folder = folders.join("/") + "/";
                let is_there = files::FILES
                    .iter()
                    .any(|(name, _)| name.starts_with(&folder));
                if !is_there {
                    return None;
                }
                folders.pop()?;
            }
            _ => {}
        }
    }
    Some(folders.join("/"))
}

/// What the file at *path* in the bundled library holds.
pub fn read(path: &Path) -> Option<&'static [u8]> {
    let wanted = name_of(path)?;
    let (_, data) = files::FILES.iter().find(|(name, _)| *name == wanted)?;
    Some(data)
}

/// `Path.is_file`, in this program and on the disk.
pub(crate) fn is_file(path: &Path) -> bool {
    match owns(path) {
        true => read(path).is_some(),
        false => path.is_file(),
    }
}

/// How long the file at *path* is, in this program or on the disk. `None` when
/// what is there is no regular file.
pub(crate) fn file_size(path: &Path) -> io::Result<Option<u64>> {
    if owns(path) {
        let data = read(path).ok_or(io::ErrorKind::NotFound)?;
        return Ok(Some(data.len() as u64));
    }
    let metadata = std::fs::metadata(path)?;
    Ok(metadata.is_file().then_some(metadata.len()))
}

/// One entry of the manifest.
struct Entry {
    name: String,
    file: String,
}

/// `cli/registry.py::load_index`, what a name is looked up in.
fn index() -> &'static [Entry] {
    static INDEX: OnceLock<Vec<Entry>> = OnceLock::new();
    INDEX.get_or_init(|| {
        let data = read(&root().join("manifest.json")).unwrap_or_default();
        let manifest = electricity_json::loads(&String::from_utf8_lossy(data));
        let manifest = manifest.unwrap_or(Value::None);
        let entries = manifest
            .as_dict()
            .and_then(|manifest| manifest.get(&Value::from("entries"))?.as_list());
        let text = |entry: &Value, key: &str| {
            let text = entry.as_dict()?.get(&Value::from(key))?.as_str()?;
            Some(text.to_string())
        };
        entries
            .unwrap_or_default()
            .iter()
            .filter_map(|entry| {
                Some(Entry {
                    name: text(entry, "name")?,
                    file: text(entry, "file")?,
                })
            })
            .collect()
    })
}

/// `cli/registry.py::resolve_bundled`: the file that the library has for
/// *name*, by the manifest or by its path, never out of the library: a
/// document can name anything here.
pub(crate) fn resolve(name: &str) -> Option<PathBuf> {
    let in_manifest = index().iter().find_map(|entry| {
        let file = root().join(&entry.file);
        let is_named = name_matches(name, &entry.name, &python_stem(&entry.file));
        (is_named && is_file(&file)).then_some(file)
    });
    in_manifest.or_else(|| {
        if !name.contains(['/', '_', '-']) {
            return None;
        }
        let slashed = name.replace('-', "_");
        [".yml", ".yaml"]
            .map(|suffix| root().join(format!("{slashed}{suffix}")))
            .into_iter()
            .find(|file| is_file(file))
    })
}

/// `cli/registry.py::_name_matches`: exact, dash for underscore, by the last
/// segment, or by the file's own name.
pub(crate) fn name_matches(query: &str, name: &str, stem: &str) -> bool {
    let normal = |name: &str| name.replace('-', "_");
    if query == name || query == stem || normal(query) == normal(name) {
        return true;
    }
    name.rsplit_once('/')
        .is_some_and(|(_, tail)| query == tail || normal(query) == normal(tail))
}

/// `Path(file).stem`: the last segment of *file* without its suffix, all of it
/// for one that starts with its only dot.
pub(crate) fn python_stem(file: &str) -> String {
    let name = file.trim_end_matches('/').rsplit('/').next();
    let name = name.unwrap_or_default();
    match name.rfind('.') {
        Some(dot) if dot > 0 && dot + 1 < name.len() => name[..dot].to_string(),
        _ => name.to_string(),
    }
}

/// What [`electricity_config::refusal_message`] is for a document of the bundled
/// library, whose path is one that `cof trust` can't open.
pub fn refusal_message(label: &str, missing: &BTreeSet<String>) -> String {
    let names = |between: &str| missing.iter().cloned().collect::<Vec<_>>().join(between);
    format!(
        "'{label}' needs capabilities nobody has consented to: {}. It comes with Circuitry: say \
         yes to it once in a `cof run`, or pass `--allow-capabilities {}` for a scripted/CI run.",
        names(", "),
        names(","),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(name: &str) -> Option<String> {
        name_of(&resolve(name)?)
    }

    #[test]
    fn a_name_finds_its_document_as_cof_finds_it() {
        for (name, file) in [
            ("utilities/critique", "utilities/critique.yml"),
            ("critique", "utilities/critique.yml"),
            ("agent-loop", "agents/agent_loop.yml"),
            ("agents/agent-loop", "agents/agent_loop.yml"),
            // By the manifest's first: `agents/decompose` has the name too.
            ("utilities/decompose", "utilities/decompose.yml"),
            // By its path.
            ("utilities/../learn/hello", "learn/hello.yml"),
        ] {
            assert_eq!(found(name).as_deref(), Some(file), "{name}");
        }
        for name in [
            "",
            "Critique",
            "utilities",
            "nowhere/../learn/hello",
            "../../etc/passwd",
            "../curation/learn/hello",
            "/etc/hosts",
            "manifest",
            "manifest.json",
        ] {
            assert_eq!(found(name), None, "{name}");
        }
    }

    #[test]
    fn every_entry_of_the_manifest_is_there() {
        assert!(index().len() > 20);
        for entry in index() {
            assert!(read(&root().join(&entry.file)).is_some(), "{}", entry.file);
            assert!(resolve(&entry.name).is_some(), "{}", entry.name);
        }
    }

    /// The disk is never asked about a path in this program, nor the other way
    /// round.
    #[test]
    fn it_is_apart_from_the_disk() {
        let file = root().join("learn/hello.yml");
        assert!(is_file(&file));
        assert!(!file.exists());
        assert!(owns(&root().join("../../etc/hosts")));
        assert!(!is_file(&root().join("../../etc/hosts")));
        for real in ["/", "/etc/hosts", "(circuitry)/curation/learn/hello.yml"] {
            assert!(!owns(Path::new(real)), "{real}");
        }
    }

    /// As a file on the disk is, and none that is on the disk.
    #[test]
    fn a_document_of_it_reads_files_of_it() {
        let origin = crate::DocumentOrigin::LimitedFile {
            document_dir: root().join("learn"),
            confinement_root: root(),
        };
        let compile = |file: &str| {
            let text = format!("effects: [{{type: yield, name: y, template: {{file: '{file}'}}}}]");
            let document = electricity_yaml::load_yaml(&text).unwrap();
            crate::compile_document(&document, &origin).map(|program| format!("{program:?}"))
        };
        let program = compile("../utilities/refine.yml").unwrap();
        assert!(program.contains("Revises content to address feedback"));
        assert!(
            compile("nowhere.yml")
                .unwrap_err()
                .0
                .contains("nowhere.yml")
        );
        for (out, why) in [
            ("../../../etc/hosts", "resolves outside the project"),
            ("/etc/hosts", "must be a relative path"),
        ] {
            let refused = compile(out).unwrap_err().0;
            assert!(refused.contains(why), "{refused}");
        }
    }

    #[test]
    fn stems_are_pythons() {
        for (file, stem) in [
            ("a/b.yml", "b"),
            ("a.b.yml", "a.b"),
            ("a/.yml", ".yml"),
            ("a.", "a."),
            ("", ""),
        ] {
            assert_eq!(python_stem(file), stem, "{file}");
        }
    }
}
