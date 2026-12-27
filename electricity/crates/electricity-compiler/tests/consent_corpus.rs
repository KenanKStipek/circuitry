//! What a yes to a library's document covers, over random trees of documents
//! recorded from Circuitry (`scripts/generate_consent_corpus.py`): the same
//! digests, of the same files, for the same capabilities. A yes given to `cof`
//! holds on electricity only if they are.

use electricity_compiler::Entry;
use electricity_compiler::library::{approval_for, entries_used, library_root, needed_by};
use electricity_compiler::load_document;
use electricity_compiler::use_children::iter_use_children;
use electricity_platform::paths::canonical;
use electricity_platform::test_support::{symlink, with_slashes};
use electricity_value::{Dict, Value};
use std::path::{Path, PathBuf};

const RECORDED: &str = include_str!("golden/consent.json");

/// The tree of one case on the disk, removed with it.
struct Tree(PathBuf);

impl Drop for Tree {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn get<'a>(value: &'a Value, key: &str) -> &'a Value {
    &value.as_dict().unwrap()[&Value::from(key)]
}

fn pairs(value: &Value) -> impl Iterator<Item = (&str, &str)> {
    let entries = value.as_dict().unwrap().iter();
    entries.map(|(key, value)| (key.as_str().unwrap(), value.as_str().unwrap()))
}

fn plant(case: &Value, number: usize) -> Tree {
    let temp = canonical(&std::env::temp_dir()).unwrap();
    let root = temp.join(format!(
        "electricity-consent-{}-{number}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&root);
    let place = |name: &str| {
        let path = root.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        path
    };
    for (name, text) in pairs(get(case, "files")) {
        std::fs::write(place(name), text).unwrap();
    }
    for (name, target) in pairs(get(case, "links")) {
        symlink(Path::new(target), &place(name));
    }
    Tree(root)
}

/// Whether a document of the *case* that is planted at *root* names another
/// through a folder that isn't there, by `./sub/../d2.yml` without a `sub`. A
/// Unix finds nothing there. Windows, and Python there, take `sub/..` off the
/// name before they look: a run opens that document, a yes covers it, and what
/// was recorded on a Unix says neither.
fn holds_on_a_unix_only(case: &Value, root: &Path) -> bool {
    pairs(get(case, "files")).any(|(name, text)| {
        let folder = root.join(name).parent().unwrap().to_path_buf();
        let mut named = text.split("./sub/../").skip(1);
        !folder.join("sub").is_dir()
            && named.any(|rest| {
                let end = rest.find(['"', '\\']).unwrap();
                folder.join(&rest[..end]).is_file()
            })
    })
}

/// Whether the document at *path* uses an entry that is a link out of the
/// fetched repository into a folder that is a library, too. A Unix goes the way
/// of the link step by step and stops where a `..` leads out of the repository:
/// the entry counts as one of the user's files, `fs-read`. Windows, and Python
/// there, only say where a link ends, which is in a library. (What
/// `cof library refresh` fetches has no links.)
fn uses_a_link_into_a_library(path: &Path, runtime: &Value, root: &Path) -> bool {
    let (document, runtime) = (load(path), Some(runtime));
    let came_in = library_root(path, runtime);
    let children = iter_use_children(
        &document,
        Some(Entry::File(path)),
        Some(&came_in),
        runtime,
        true,
    );
    let is_in = |file: &Option<PathBuf>, folder: &str| {
        let folder = root.join(folder);
        file.as_ref().is_some_and(|file| file.starts_with(folder))
    };
    children.iter().any(|child| {
        let ends_in_a_library = is_in(&child.path, "shelf") || is_in(&child.path, "other");
        is_in(&child.named, "cache") && ends_in_a_library
    })
}

/// *value* with `<root>` in its texts as *root*, with the separators of a Unix.
fn placed(value: &Value, root: &Path) -> Value {
    let root = with_slashes(&root.display().to_string());
    let text = |text: &str| Value::Str(text.replace("<root>", &root));
    match value {
        Value::Str(value) => text(value),
        Value::List(items) => {
            let placed = |item| placed(item, Path::new(&root));
            Value::List(items.iter().map(placed).collect())
        }
        Value::Dict(entries) => {
            let placed = |(key, item): (&Value, &Value)| {
                (text(key.as_str().unwrap()), placed(item, Path::new(&root)))
            };
            Value::Dict(entries.iter().map(placed).collect())
        }
        other => other.clone(),
    }
}

/// As `core/cycle_check.py::load_orch`: a document that can't be read has
/// nothing in it.
fn load(path: &Path) -> Value {
    load_document(path).unwrap_or_else(|_| Value::Dict(Dict::new()))
}

fn list(texts: impl IntoIterator<Item = String>) -> Value {
    Value::List(texts.into_iter().map(Value::Str).collect())
}

fn found(path: &Path, runtime: &Value) -> Value {
    let shown = |path: &str| Value::Str(with_slashes(path));
    let (document, runtime) = (load(path), Some(runtime));
    let approval = approval_for(path, &document, runtime).unwrap();
    let files = approval.files.into_iter();
    let entries = entries_used(Entry::File(path), &document, runtime).into_iter();
    let entries = entries.map(|(file, entry)| {
        let digest = approval_for(&file, &entry, runtime).unwrap().digest;
        Value::List(vec![
            shown(&file.display().to_string()),
            Value::Str(digest),
            list(needed_by(&file, &entry, runtime)),
        ])
    });
    let found = [
        ("path", shown(&path.display().to_string())),
        ("digest", Value::Str(approval.digest)),
        ("as_root", Value::Str(approval.as_root)),
        (
            "files",
            Value::Dict(files.map(|(k, v)| (shown(&k), Value::Str(v))).collect()),
        ),
        ("needs", list(needed_by(path, &document, runtime))),
        ("entries", Value::List(entries.collect())),
    ];
    Value::Dict(found.map(|(key, value)| (Value::from(key), value)).into())
}

#[test]
fn a_yes_covers_what_it_covers_in_cof() {
    let others =
        std::env::var_os("CONSENT_CORPUS").map(|path| std::fs::read_to_string(path).unwrap());
    let recorded = electricity_json::loads(others.as_deref().unwrap_or(RECORDED)).unwrap();
    let mut documents = 0;
    let mut wrong = Vec::new();
    for (number, case) in recorded.as_list().unwrap().iter().enumerate() {
        let tree = plant(case, number);
        if cfg!(windows) && holds_on_a_unix_only(case, &tree.0) {
            continue;
        }
        let runtime = placed(get(case, "runtime"), &tree.0);
        for expected in get(case, "documents").as_list().unwrap() {
            let expected = placed(expected, &tree.0);
            let path = PathBuf::from(get(&expected, "path").as_str().unwrap());
            if cfg!(windows) && uses_a_link_into_a_library(&path, &runtime, &tree.0) {
                continue;
            }
            let found = found(&path, &runtime);
            if found != expected {
                let path = path.display();
                wrong.push(format!(
                    "case {number}: {path}\n  here: {found:?}\n  cof:  {expected:?}"
                ));
            }
            documents += 1;
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    assert!(documents > 300, "{documents}");
}
