//! `cli/kept_steps.py`, ported: what a run that goes on with a saved state (`--resume`,
//! `--from`) says about the steps that it keeps: that there was nothing left to do, and
//! that the document of a finished `use` has changed since; and, before a run goes on after
//! a restart, which documents that it had begun have changed.

use electricity_compiler::library;
use electricity_compiler::project_root::child_confinement_root;
use electricity_value::{Dict, Value};
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};

fn get<'a>(dict: &'a Dict, name: &str) -> Option<&'a Value> {
    dict.get(&Value::from(name))
}

fn text<'a>(dict: &'a Dict, name: &str) -> Option<&'a str> {
    get(dict, name).and_then(Value::as_str)
}

fn meta_of(node: &Dict) -> Option<&Dict> {
    get(node, "meta").and_then(Value::as_dict)
}

/// The nodes in *node*, by name.
fn below(node: &Dict) -> impl Iterator<Item = (&str, &Dict)> {
    node.iter()
        .filter_map(|(name, below)| Some((name.as_str()?, below.as_dict()?)))
        .filter(|(name, _)| !matches!(*name, "value" | "meta"))
}

/// What a resumed run says that *began* then, if all the steps in *root* had ended before:
/// that none was left, and when the last one ended. (The `completed_at` of the run itself
/// can be that of another one that found nothing to do.) The steps of the root's
/// `finally:`, *runs_always*, don't count.
pub(crate) fn nothing_to_do(
    root: &Dict,
    began: &str,
    runs_always: &BTreeSet<String>,
) -> Option<String> {
    // If an effect inside of another one ran, so did that one.
    let records = meta_of(root).and_then(|meta| get(meta, "unnamed")?.as_dict());
    let records = records.into_iter().flat_map(|records| records.values());
    // A disabled one ends in every run anew.
    let named = below(root)
        .filter(|(name, _)| !runs_always.contains(*name))
        .filter_map(|(_, node)| meta_of(node))
        .filter(|meta| get(meta, "disabled") != Some(&Value::Bool(true)));
    let ended = records
        .filter_map(Value::as_dict)
        .chain(named)
        .filter_map(|record| text(record, "completed_at"))
        .max()
        .filter(|ended| *ended < began)?;
    let Ok(then) = chrono::DateTime::parse_from_rfc3339(ended) else {
        return Some("Nothing to do: this run had finished.".to_string());
    };
    let then = then.with_timezone(&chrono::Local);
    let day = match then.date_naive() == chrono::Local::now().date_naive() {
        true => String::new(),
        false => then.format("on %Y-%m-%d ").to_string(),
    };
    let time = then.format("%H:%M");
    Some(format!(
        "Nothing to do: this run had finished {day}at {time}."
    ))
}

/// A `use` of a file that had ended.
struct KeptUse<'a> {
    path: String,
    meta: &'a Dict,
    document: &'a str,
    sha256: &'a str,
    /// The folder that the library document around it came in.
    came_in: Option<PathBuf>,
}

/// A warning for each document that a finished `use` in *root*, the node *root_name*, ran,
/// and that has changed since. The run kept what ended before *began*.
pub(crate) fn changed_documents(
    root: &Dict,
    root_name: &str,
    began: &str,
    runtime: Option<&Value>,
    came_in: Option<&Path>,
) -> Vec<String> {
    let mut uses = Vec::new();
    find_kept_uses(root, root_name, began, runtime, came_in, &mut uses);
    let mut changed: Vec<(&str, String)> = Vec::new();
    // Another step can have run the document as it is now.
    let mut has_changed: HashMap<(&str, &str), bool> = HashMap::new();
    for kept in uses {
        let is_another = *has_changed
            .entry((kept.document, kept.sha256))
            .or_insert_with(|| is_another(&kept, runtime, Path::new("")));
        if is_another
            && !changed
                .iter()
                .any(|(document, _)| *document == kept.document)
        {
            changed.push((kept.document, kept.path));
        }
    }
    let warn = |(document, path)| {
        format!(
            "{document} changed since the run that this one goes on with. {path} had finished, \
             so its result is kept. To run it again, start there with --from."
        )
    };
    changed.into_iter().map(warn).collect()
}

/// The document of each `use` in *node* that had begun, hasn't ended, and would run another
/// text now, and the library entry that it is or belongs to. What is inside of one begins
/// again with it. The run worked in *folder*, and can have noted a path from there.
pub(crate) fn begun_and_changed(
    node: &Dict,
    folder: &Path,
    runtime: Option<&Value>,
    came_in: Option<&Path>,
    entry: Option<&Path>,
    found: &mut Vec<(PathBuf, Option<PathBuf>)>,
) {
    let meta = meta_of(node);
    let (mut inside, mut entry) = (came_in.map(Path::to_path_buf), entry);
    let ran = meta.and_then(|meta| {
        let document = text(meta, "resolved_path")?;
        let file = seen_from(folder, document);
        Some((meta, document, file, text(meta, "orchestration_sha256")?))
    });
    if let Some((meta, document, file, sha256)) = &ran {
        if text(meta, "completed_at").is_some_and(|ended| !ended.is_empty()) {
            return;
        }
        let is_fetched = fetched_as(meta).is_some();
        let is_cached = library::is_cached(file, runtime);
        if is_fetched || is_cached {
            entry = entry.or(Some(file));
        }
        let begun = KeptUse {
            path: String::new(),
            meta,
            document,
            sha256,
            came_in: inside.clone(),
        };
        if is_another(&begun, runtime, folder) {
            found.push((file.clone(), entry.map(Path::to_path_buf)));
            return;
        }
        if is_fetched || inside.is_none() && is_cached {
            inside = Some(library::library_root(file, runtime));
        }
    }
    let is_loop = meta.is_some_and(|meta| get(meta, "completed_passes").is_some());
    for (_, node) in below(node).filter(|(name, _)| !(is_loop && *name == "last")) {
        begun_and_changed(node, folder, runtime, inside.as_deref(), entry, found);
    }
}

fn find_kept_uses<'a>(
    node: &'a Dict,
    path: &str,
    before: &str,
    runtime: Option<&Value>,
    came_in: Option<&Path>,
    found: &mut Vec<KeptUse<'a>>,
) {
    let meta = meta_of(node);
    let mut inside = came_in.map(Path::to_path_buf);
    let ran = meta.and_then(|meta| {
        let document = text(meta, "resolved_path")?;
        Some((meta, document, text(meta, "orchestration_sha256")?))
    });
    if let Some((meta, document, sha256)) = ran {
        if text(meta, "completed_at").is_some_and(|ended| ended < before) {
            found.push(KeptUse {
                path: path.to_string(),
                meta,
                document,
                sha256,
                came_in: inside.clone(),
            });
        }
        let file = Path::new(document);
        if fetched_as(meta).is_some() || inside.is_none() && library::is_cached(file, runtime) {
            inside = Some(library::library_root(file, runtime));
        }
    }
    let is_loop = meta.is_some_and(|meta| get(meta, "completed_passes").is_some());
    for (name, node) in below(node).filter(|(name, _)| !(is_loop && *name == "last")) {
        let path = format!("{path}.{name}");
        find_kept_uses(node, &path, before, runtime, inside.as_deref(), found);
    }
}

fn fetched_as(meta: &Dict) -> Option<&Dict> {
    get(meta, "library_ref").and_then(Value::as_dict)
}

/// Where *path* is that a run in *folder* has noted. What is a part of this program is in no
/// folder.
fn seen_from(folder: &Path, path: &str) -> PathBuf {
    match electricity_compiler::bundled::is_bundled(Path::new(path)) {
        true => PathBuf::from(path),
        false => folder.join(path),
    }
}

/// Whether the document isn't the one any more that *kept* ran, in *folder*. False if it can't
/// be read: then there is none to compare.
fn is_another(kept: &KeptUse, runtime: Option<&Value>, folder: &Path) -> bool {
    let file = &seen_from(folder, kept.document);
    let pin = fetched_as(kept.meta);
    let confinement_root = match pin.and_then(|pin| text(pin, "cache_path")) {
        Some(fetched) => seen_from(folder, fetched),
        None => {
            let document = electricity_compiler::prompt_files::document_path(file);
            let folder = document.parent().unwrap_or(&document);
            let came_in = kept.came_in.as_deref().filter(|_| pin.is_none());
            child_confinement_root(folder, runtime, came_in)
        }
    };
    electricity_compiler::load_document(file)
        .and_then(|document| {
            electricity_compiler::document_content_digest(file, &document, &confinement_root)
        })
        .is_ok_and(|now| now != kept.sha256)
}
