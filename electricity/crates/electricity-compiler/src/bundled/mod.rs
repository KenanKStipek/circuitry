//! Circuitry's own library of orchestrations, `cof`'s
//! `src/circuitry/curation/`, which is part of this program: no file of it is
//! on the disk. Each has a path all the same, under [`root`], so that a
//! document from it is found, read, digested and confined as any other is.
//! Nothing under that path is ever looked up on the disk, and nothing on the
//! disk is found there.

mod files;

use electricity_platform::paths::{NotFollowed, is_around, through_another_folder};
use electricity_value::Value;
use std::borrow::Cow;
use std::collections::BTreeSet;
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};
use std::sync::OnceLock;

/// The folder that is only in this program. Its name can't be mistaken for a
/// real one.
const PROGRAM: &str = "(circuitry)";
const LIBRARY: &str = "curation";

/// Where the bundled library is (`cli/registry.py::_curation_dir`). On Windows
/// it is on no drive, and so nothing that the system finds can be there.
pub fn root() -> PathBuf {
    [std::path::MAIN_SEPARATOR_STR, PROGRAM, LIBRARY]
        .iter()
        .collect()
}

/// The path of *file* in it, where that is one.
fn path_of(file: &str) -> Option<BundledPath> {
    BundledPath::of(&root().join(crate::use_children::python_path(file)))
}

/// A path that leads into the bundled library. Only [`BundledPath::of`] makes
/// one, and whatever reads the library or treats a document as part of it asks
/// for one, so nothing else says what is in this program and what is on the
/// disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BundledPath {
    /// As it was written.
    path: PathBuf,
    /// Where it leads, as [`files::FILES`] has it. `None` when that is through
    /// a folder which isn't there.
    name: Option<String>,
}

impl BundledPath {
    /// *path* as one in the library, whether there is anything or not. `None`
    /// when it doesn't begin there or a `..` in it leads out, if only on the
    /// way: how a path begins doesn't say where it leads. That one is a path of
    /// the disk like any other, with every link in it followed.
    pub fn of(path: &Path) -> Option<Self> {
        let mut parts = path.components();
        for part in root().components() {
            if parts.next()? != part {
                return None;
            }
        }
        let mut names: Vec<Cow<'_, str>> = Vec::new();
        let mut is_found = true;
        for part in parts {
            match part {
                // (No file of the library has a name that isn't UTF-8.)
                Component::Normal(name) => names.push(name.to_string_lossy()),
                Component::ParentDir => {
                    is_found &= is_folder(&names.join("/"));
                    names.pop()?;
                }
                _ => {}
            }
        }
        Some(BundledPath {
            path: path.to_path_buf(),
            name: is_found.then(|| names.join("/")),
        })
    }

    /// `electricity_platform::paths::follow`. There are no links in the
    /// library.
    pub(crate) fn follow(&self, only_in: &[&Path]) -> Result<PathBuf, NotFollowed> {
        let mut so_far = PathBuf::new();
        let mut parts = self.path.components();
        while let Some(part) = parts.next() {
            if part != Component::ParentDir {
                so_far.push(part);
            } else if only_in.is_empty() || is_around(&so_far, only_in) {
                so_far.pop();
            } else {
                so_far.push(part);
                so_far.extend(parts);
                let why = through_another_folder();
                return Err(NotFollowed { so_far, why });
            }
        }
        Ok(so_far)
    }

    /// What the file there holds, if there is one.
    pub fn read(&self) -> Option<&'static [u8]> {
        let wanted = self.name.as_deref()?;
        let (_, data) = files::FILES.iter().find(|(name, _)| *name == wanted)?;
        Some(data)
    }
}

/// Whether the library has a folder of that *name*, itself included (`""`).
fn is_folder(name: &str) -> bool {
    let is_in_it = |file: &str| match file.strip_prefix(name) {
        Some(rest) => name.is_empty() || rest.starts_with('/'),
        None => false,
    };
    files::FILES.iter().any(|(file, _)| is_in_it(file))
}

/// `cli/document_consent.py::is_bundled`: whether *path* leads into Circuitry's
/// own library ([`BundledPath::of`]). A document there is a part of the program,
/// which nobody is asked about once more when another one uses it.
pub fn is_bundled(path: &Path) -> bool {
    BundledPath::of(path).is_some()
}

/// What the system says of a file that isn't there.
fn not_there() -> io::Error {
    io::Error::from_raw_os_error(2) // `ENOENT`, and Windows' `ERROR_FILE_NOT_FOUND`.
}

/// `Path.is_file`, in this program and on the disk.
pub(crate) fn is_file(path: &Path) -> bool {
    match BundledPath::of(path) {
        Some(bundled) => bundled.read().is_some(),
        None => path.is_file(),
    }
}

/// How long the file at *path* is, in this program or on the disk. `None` when
/// what is there is no regular file.
pub fn file_size(path: &Path) -> io::Result<Option<u64>> {
    if let Some(bundled) = BundledPath::of(path) {
        return match bundled.read() {
            Some(data) => Ok(Some(data.len() as u64)),
            None if bundled.name.is_some_and(|name| is_folder(&name)) => Ok(None),
            None => Err(not_there()),
        };
    }
    let metadata = std::fs::metadata(path)?;
    Ok(metadata.is_file().then_some(metadata.len()))
}

/// What the file at *path* begins with, *limit* bytes at the most, in this
/// program or on the disk.
pub fn read_start(path: &Path, limit: u64) -> io::Result<Vec<u8>> {
    let mut data = Vec::new();
    match BundledPath::of(path) {
        Some(bundled) => {
            let all = bundled.read().ok_or_else(not_there)?;
            all.take(limit).read_to_end(&mut data)?;
        }
        None => {
            let file = std::fs::File::open(path)?;
            file.take(limit).read_to_end(&mut data)?;
        }
    }
    Ok(data)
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
        let data = path_of("manifest.json").and_then(|file| file.read());
        let data = data.unwrap_or_default();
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
    let there = |file: &str| Some(path_of(file).filter(|file| file.read().is_some())?.path);
    let in_manifest = index().iter().find_map(|entry| {
        let is_named = name_matches(name, &entry.name, &python_stem(Path::new(&entry.file)));
        is_named.then(|| there(&entry.file))?
    });
    in_manifest.or_else(|| {
        if !name.contains(['/', '_', '-']) {
            return None;
        }
        let slashed = name.replace('-', "_");
        let mut suffixes = [".yml", ".yaml"].into_iter();
        suffixes.find_map(|suffix| there(&format!("{slashed}{suffix}")))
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
pub(crate) fn python_stem(file: &Path) -> String {
    let name = file.file_name().unwrap_or_default().to_string_lossy();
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
        BundledPath::of(&resolve(name)?)?.name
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
            "/etc/hosts",
            "manifest",
            "manifest.json",
        ] {
            assert_eq!(found(name), None, "{name}");
        }
        // Nor does one find a file that is on the disk.
        let file = std::env::temp_dir().join(format!("e_bundled_{}.yml", std::process::id()));
        std::fs::write(&file, "effects: []").unwrap();
        let name = file.with_extension("").to_str().unwrap().to_string();
        let result = resolve(&name);
        std::fs::remove_file(&file).unwrap();
        assert_eq!(result, None);
    }

    #[test]
    fn every_entry_of_the_manifest_is_there() {
        assert!(index().len() > 20);
        for entry in index() {
            assert!(is_file(&root().join(&entry.file)), "{}", entry.file);
            assert!(resolve(&entry.name).is_some(), "{}", entry.name);
        }
    }

    /// `cof` takes `..` out of a name before it looks where that leads, so this
    /// one finds a document there. Here it has left the library.
    #[test]
    fn a_name_that_leaves_the_library_finds_nothing_where_cof_finds_a_document() {
        assert_eq!(found("../curation/learn/hello"), None);
    }

    #[test]
    fn a_path_in_the_library_stays_in_it() {
        for (path, name) in [
            ("/(circuitry)/curation", Some("")),
            (
                "/(circuitry)/curation/learn/hello.yml",
                Some("learn/hello.yml"),
            ),
            (
                "/(circuitry)/curation/patterns/../utilities/critique.yml",
                Some("utilities/critique.yml"),
            ),
            (
                "//(circuitry)/./curation//learn/./hello.yml/",
                Some("learn/hello.yml"),
            ),
            ("/(circuitry)/curation/nowhere.yml", Some("nowhere.yml")),
            // There is nothing to go up from, as on the disk.
            ("/(circuitry)/curation/nowhere/../learn/hello.yml", None),
            ("/(circuitry)/curation/learn/hello.yml/../hello.yml", None),
        ] {
            if cfg!(windows) && path.starts_with("//") {
                continue; // The name of another computer.
            }
            let bundled = BundledPath::of(Path::new(path)).expect(path);
            assert_eq!(bundled.name.as_deref(), name, "{path}");
            let is_there = name.is_some_and(|name| name.ends_with("hello.yml"));
            let is_there = is_there || path.ends_with("critique.yml");
            assert_eq!(bundled.read().is_some(), is_there, "{path}");
            assert_eq!(is_file(Path::new(path)), is_there, "{path}");
            assert!(!Path::new(path).exists(), "{path}");
        }
        let folder = root().join("learn");
        assert_eq!(file_size(&folder).unwrap(), None);
        let missing = file_size(&root().join("nowhere.yml")).unwrap_err();
        assert_eq!(missing.kind(), io::ErrorKind::NotFound);
    }

    /// However it begins, a path is on the disk when it leads there.
    #[test]
    fn a_path_that_leads_out_of_the_library_is_one_of_the_disk() {
        let dir = std::env::temp_dir().join(format!("e_bundled_out_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let dir = electricity_platform::paths::canonical(&dir).unwrap();
        let secret = dir.join("secret.txt");
        std::fs::write(&secret, "x").unwrap();
        let names = secret
            .components()
            .filter(|part| matches!(part, Component::Normal(_)));
        let on_drive: PathBuf = names.collect();
        for way in [
            "/",
            "/(circuitry)",
            "/(circuitry)/..",
            "/(circuitry)/curation/..",
            "/(circuitry)/curation/../..",
            "/(circuitry)/curation/../curation",
            "/(circuitry)/../(circuitry)/curation",
            "/(circuitry)/curation/learn/../../..",
            "/(circuitry)/curation/learn/hello.yml/../../../..",
            "/(circuitry)/curation/nowhere/../../..",
            "/(circuitry)/curation/learn/../../curation/learn/hello.yml",
            "/../(circuitry)/curation/learn/hello.yml",
            "/x/../(circuitry)/curation/learn/hello.yml",
            "/(Circuitry)/curation/learn/hello.yml",
            "(circuitry)/curation/learn/hello.yml",
        ] {
            assert_eq!(BundledPath::of(Path::new(way)), None, "{way}");
            let further = Path::new(way).join(&on_drive);
            assert_eq!(BundledPath::of(&further), None, "{way}");
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink(&secret, dir.join("link")).unwrap();
        #[cfg(unix)]
        for way in ["/(circuitry)/..", "/(circuitry)/curation/learn/../../.."] {
            // So the links in it are followed.
            let link = Path::new(way).join(dir.strip_prefix("/").unwrap());
            let link = link.join("link");
            assert_eq!(crate::prompt_files::real_path(&link).unwrap(), secret);
            assert!(!crate::prompt_files::leads_into(&link, &dir));
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Windows has more ways to write a path. The library is on no drive, and
    /// no name of the system's is one in it.
    #[cfg(windows)]
    #[test]
    fn a_path_of_windows_is_in_the_library_only_as_it_is_written_there() {
        let hello = r"\(circuitry)\curation\learn\hello.yml";
        for path in [
            hello,
            r"\(circuitry)/curation\.\learn/hello.yml",
            r"\(circuitry)\curation\utilities\..\learn\hello.yml",
        ] {
            assert!(is_bundled(Path::new(path)), "{path}");
            assert!(is_file(Path::new(path)), "{path}");
        }
        for path in [
            format!(r"C:{hello}"),
            format!(r"\\?\C:{hello}"),
            format!(r"\\.\C:{hello}"),
            format!(r"\\?{hello}"),
            format!(r"\\.{hello}"),
            format!(r"\{hello}"),
            r"\(circuitry).\curation\learn\hello.yml".to_string(),
            r"\(circuitry)\curation \learn\hello.yml".to_string(),
            r"\(circuitry)\..\Users".to_string(),
            r"\(circuitry)\curation\..\..\Users".to_string(),
            r"\(circuitry)\curation\learn\..\../..\Users".to_string(),
        ] {
            assert!(!is_bundled(Path::new(&path)), "{path}");
        }
        // In the library, a name is only itself, whatever the system would drop.
        for path in ["hello.yml.", "hello.yml ", "hello.yml::$DATA", "HELLO.YML"] {
            let path = root().join("learn").join(path);
            assert!(is_bundled(&path) && !is_file(&path), "{path:?}");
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

    /// The same when a step names the file.
    #[test]
    fn a_step_of_a_document_of_it_reads_files_of_it() {
        let folder = root().join("learn").display().to_string();
        let source = electricity_bytecode::DispatchFile {
            path_from: "input.path".to_string(),
            within: Some(folder),
            within_from: None,
            confine_to: Some(root().display().to_string()),
        };
        let read = |file: &str| {
            let file = Value::from(file);
            crate::prompt_files::read_dispatch_file(&source, Some(&file), None, "template", "x")
        };
        if cfg!(windows) {
            return; // A path without a drive is no absolute one there.
        }
        let hello = BundledPath::of(&root().join("learn/hello.yml")).unwrap();
        for file in [
            "hello.yml",
            "../learn/hello.yml",
            "/(circuitry)/curation/learn/hello.yml",
        ] {
            let text = read(file).unwrap().text;
            assert_eq!(text.as_bytes(), hello.read().unwrap(), "{file}");
        }
        for (file, why) in [
            ("nowhere.yml", "does not exist"),
            ("", "expected a file path"),
            (".", "is not a regular file"),
            ("../utilities/critique.yml", "resolves outside 'within'"),
        ] {
            let refused = read(file).unwrap_err();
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
            assert_eq!(python_stem(Path::new(file)), stem, "{file}");
        }
        // A whole path, written as the system writes it.
        let file = root().join("learn").join("hello.yml");
        assert_eq!(python_stem(&file), "hello");
    }
}
