//! What a document from a library may do -- `cli/document_consent.py`, for the
//! one kind that electricity runs: a file inside the library cache. Whatever
//! string names it, that is fetched content (issue #337), so somebody else
//! wrote it. It is limited, and it needs the consent that `cof trust` records
//! for anything beyond talking to the user's own model.
//!
//! electricity never writes that consent, and asks nobody: what isn't on
//! record, or given to the one run (`--allow-capabilities`), is refused.

use crate::CompileError;
use crate::digest::{prompt_file_bytes, referenced_files, relative_label};
use crate::prompt_files::resolve_prompt_file_path;
use crate::use_children::{
    collect_use_paths, inline_children, iter_own_files, iter_use_children, own_files,
    resolve_reference,
};
use electricity_config::required_capabilities;
use electricity_value::{Dict, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

/// `core/use.py::LIBRARY_ROOT_KEY`: the `runtime_config` key for the folder
/// that the enclosing library document came in. Absent for the user's own.
/// Set by the run, never by a document.
pub const LIBRARY_ROOT_KEY: &str = "_library_root";

/// The folder under [`LIBRARY_ROOT_KEY`], if the enclosing document has one.
pub fn came_in(runtime_config: &Value) -> Option<&Path> {
    let root = runtime_config
        .as_dict()?
        .get(&Value::from(LIBRARY_ROOT_KEY))?;
    root.as_str().map(Path::new)
}

fn env_vars() -> HashMap<String, String> {
    std::env::vars_os()
        .filter_map(|(key, value)| Some((key.into_string().ok()?, value.into_string().ok()?)))
        .collect()
}

/// Whether *path* is inside the library cache. *runtime* is a config's own
/// `runtime:` block, whose sources can keep a cache elsewhere.
pub fn is_cached(path: &Path, runtime: Option<&Value>) -> bool {
    electricity_config::is_cache_path(path, &env_vars(), std::env::home_dir().as_deref(), runtime)
}

/// [`electricity_config::cached_tree_root`]: the tree that one source fetched
/// at one commit, with *path* in it.
pub(crate) fn cached_tree_root(path: &Path, runtime: Option<&Value>) -> Option<PathBuf> {
    electricity_config::cached_tree_root(
        path,
        &env_vars(),
        std::env::home_dir().as_deref(),
        runtime,
    )
}

/// `cli/library_sources.py::library_root`, for a document in the cache: the
/// folder it came in. A file it names there is its own; any other is one of
/// the user's. That is the tree it was fetched in, or its own directory where
/// that isn't known.
pub fn library_root(path: &Path, runtime: Option<&Value>) -> PathBuf {
    let document = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    cached_tree_root(&document, runtime)
        .unwrap_or_else(|| document.parent().unwrap_or(&document).to_path_buf())
}

/// `cli/document_consent.py::Approval`: what consent for one document is
/// about, the document and all it brings along, as they are now.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Approval {
    /// What the consent is recorded under.
    pub digest: String,
    /// The files it brings along by `use: path:`: resolved path ->
    /// [`file_digest`]. A run compares each with what it finds when it gets
    /// there.
    pub files: BTreeMap<String, String>,
}

/// `cli/document_consent.py::approval_for`: what a yes to the document at
/// *path* covers. That is the document itself ([`file_digest`]), every file it
/// brings along ([`iter_own_files`]), and the profiles that came with it: all
/// of it is the document's own content, so what was approved covers it as it
/// was. A document that brings nothing along keeps the digest of its own
/// bytes.
pub fn approval_for(
    path: &Path,
    document: &Value,
    runtime: Option<&Value>,
) -> Result<Approval, CompileError> {
    let came_in = library_root(path, runtime);
    let own = file_digest(path, document, &came_in)?;
    let folder = folder_of(path);
    let mut files = BTreeMap::new();
    let mut brought = Vec::new();
    for (file, child) in iter_own_files(document, path, &came_in) {
        let digest = file_digest(&file, &child, &came_in)?;
        brought.push((relative_label(&folder, &file), digest.clone()));
        files.insert(file.display().to_string(), digest);
    }
    for file in profiles_beside(&folder) {
        // One that can't be read is none that a run can use.
        if let Ok(data) = crate::file_cache::read_cached(&file) {
            let digest = format!("{:x}", Sha256::digest(&data));
            brought.push((relative_label(&folder, &file), digest));
        }
    }
    if brought.is_empty() {
        return Ok(Approval { digest: own, files });
    }
    brought.sort();
    let mut parts = vec![own.as_str()];
    parts.extend(
        brought
            .iter()
            .flat_map(|(label, digest)| [label.as_str(), digest]),
    );
    Ok(Approval {
        digest: digest_of("document", parts.into_iter().map(str::as_bytes)),
        files,
    })
}

/// `cli/document_consent.py::file_digest`: one file of a library's document as
/// consent sees it, its bytes, the text of each prompt file it names, and
/// which file each `use: path:` in it leads to. *came_in* is the folder the
/// document came in.
///
/// By name, because a link can lead somewhere else tomorrow. A prompt file
/// counts wherever it is, so that `cof trust` and a run get the same whatever
/// the settings and the folder either was started with; a run still refuses
/// one outside the document's own folder. No document is shown this digest: it
/// could tell what is in such a file.
pub fn file_digest(path: &Path, document: &Value, came_in: &Path) -> Result<String, CompileError> {
    let data = crate::file_cache::read_cached(path)
        .map_err(|err| CompileError(format!("could not read {}: {err}", path.display())))?;
    let folder = folder_of(path);
    let mut leads_to: Vec<Vec<u8>> = Vec::new();
    let refs: BTreeMap<&str, &Value> = referenced_files(document).collect();
    for (name, value) in refs {
        let file = resolve_prompt_file_path(value, "file", &folder, None);
        if let Some(text) = file.ok().and_then(|(_, file)| prompt_file_bytes(&file)) {
            leads_to.extend([b"prompt".to_vec(), name.into(), text]);
        }
    }
    let files: BTreeSet<_> = own_files(document, Some(&folder), came_in)
        .into_iter()
        .collect();
    for (name, file) in files {
        let label = relative_label(&folder, &file);
        leads_to.extend([b"use".to_vec(), name.into(), label.into()]);
    }
    if leads_to.is_empty() {
        return Ok(format!("{:x}", Sha256::digest(&data)));
    }
    let parts = std::iter::once(&data).chain(&leads_to);
    Ok(digest_of("file", parts.map(Vec::as_slice)))
}

/// `cli/document_consent.py::_digest_of`: SHA-256 of *kind* and *parts*, each
/// behind its own length, so that nothing can move from one into the next
/// unseen. It starts with a byte that no document can have, as they are UTF-8:
/// this is never the digest of a document's bytes alone.
fn digest_of<'a>(kind: &'a str, parts: impl Iterator<Item = &'a [u8]>) -> String {
    let mut hasher = Sha256::new_with_prefix([0xff]);
    for part in std::iter::once(kind.as_bytes()).chain(parts) {
        hasher.update((part.len() as u64).to_be_bytes());
        hasher.update(part);
    }
    format!("{:x}", hasher.finalize())
}

/// The folder that the document at *path* is in, links followed.
fn folder_of(path: &Path) -> PathBuf {
    let resolved = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    resolved.parent().unwrap_or(&resolved).to_path_buf()
}

/// `cli/profiles.py::profiles_beside`: every profile that came with a document
/// in *folder*, in the folder next to it.
fn profiles_beside(folder: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(folder.join("profiles")) else {
        return Vec::new();
    };
    let files = entries.flatten().map(|entry| entry.path());
    files
        .filter(|file| {
            let suffix = file.extension().unwrap_or_default().to_ascii_lowercase();
            (suffix == "yml" || suffix == "yaml") && file.is_file()
        })
        .collect()
}

/// What one library document may do.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Limits {
    /// The capabilities it may use.
    pub ceiling: BTreeSet<String>,
    /// The files it brings along, as approved ([`Approval::files`]).
    pub approved_files: BTreeMap<String, String>,
    /// The folder it came in.
    pub came_in: PathBuf,
}

impl Limits {
    /// Puts them where the run looks for them, in its `runtime_config`.
    pub fn install(&self, runtime_config: &mut Dict) {
        let ceiling = self.ceiling.iter().cloned().map(Value::Str).collect();
        let files = self
            .approved_files
            .iter()
            .map(|(path, digest)| (Value::Str(path.clone()), Value::Str(digest.clone())))
            .collect();
        let came_in = self.came_in.display().to_string();
        for (key, value) in [
            (
                electricity_config::CAPABILITY_CEILING_KEY,
                Value::List(ceiling),
            ),
            (electricity_config::APPROVED_FILES_KEY, Value::Dict(files)),
            (LIBRARY_ROOT_KEY, Value::Str(came_in)),
        ] {
            runtime_config.insert(Value::from(key), value);
        }
    }
}

/// `cli/document_consent.py::resolve_consent`, never asking: the limits of
/// the library document at *path* that needs *required*, once consent for
/// what it is now (*approval*) is on record or this run was given it
/// (*allowed*). The refusal otherwise, naming the document *label*.
pub fn limits_of(
    label: &str,
    path: &Path,
    approval: Approval,
    required: &BTreeSet<String>,
    runtime: Option<&Value>,
    allowed: &BTreeSet<String>,
) -> Result<Limits, String> {
    let consented = std::env::home_dir()
        .map(|home| electricity_config::trust_store_path(&home))
        .and_then(|store| electricity_config::consented_capabilities(&approval.digest, &store))
        .unwrap_or_default();
    let ceiling: BTreeSet<String> = consented.union(allowed).cloned().collect();
    let missing: BTreeSet<String> = required.difference(&ceiling).cloned().collect();
    if !missing.is_empty() {
        return Err(electricity_config::refusal_message(label, &missing));
    }
    Ok(Limits {
        ceiling,
        approved_files: approval.files,
        came_in: library_root(path, runtime),
    })
}

/// The gate for one library document before a run
/// (`cli/document_consent.py::enforce_consent`): [`limits_of`] it with all it
/// and its statically reachable `use` children need. A `use: path:` to a file
/// outside the folder it came in reads one of the user's, `fs-read`.
fn gate(
    label: &str,
    path: &Path,
    document: &Value,
    runtime: Option<&Value>,
    allowed: &BTreeSet<String>,
) -> Result<Limits, String> {
    let came_in = library_root(path, runtime);
    let mut required = required_capabilities(document);
    for (_, child) in iter_use_children(document, Some(path), Some(&came_in)) {
        required.extend(required_capabilities(&child));
    }
    let own_files = iter_own_files(document, path, &came_in);
    if own_files
        .iter()
        .any(|(file, _)| !file.starts_with(&came_in))
    {
        required.insert(electricity_config::FS_READ.to_string());
    }
    if required.is_empty() {
        return Ok(Limits {
            ceiling: allowed.clone(),
            approved_files: BTreeMap::new(),
            came_in,
        });
    }
    // A document that can't be read again matches no record (fails closed).
    let approval = approval_for(path, document, runtime).unwrap_or_default();
    limits_of(label, path, approval, &required, runtime, allowed)
}

/// `cli/document_consent.py::enforce_consent`, called once before a run of
/// the document at *path*: its [`Limits`] when it is a library's, `None` for
/// the user's own, which may do anything. What the user's own document uses
/// from the library is gated here too, each entry on its own.
pub fn enforce_consent(
    path: &Path,
    document: &Value,
    runtime: Option<&Value>,
    allowed: &BTreeSet<String>,
) -> Result<Option<Limits>, String> {
    if is_cached(path, runtime) {
        let label = path.display().to_string();
        return gate(&label, path, document, runtime, allowed).map(Some);
    }
    let mut seen = HashSet::new();
    gate_entries(document, path.parent(), runtime, allowed, &mut seen)?;
    Ok(None)
}

/// `cli/document_consent.py::ref_child_requirements`: [`gate`]s every file in
/// the library cache that the user's own *document* names by its path, or
/// that a file it brings along does.
fn gate_entries(
    document: &Value,
    dir: Option<&Path>,
    runtime: Option<&Value>,
    allowed: &BTreeSet<String>,
    seen: &mut HashSet<PathBuf>,
) -> Result<(), String> {
    for value in collect_use_paths(document) {
        let Some(file) = resolve_reference(&value, dir, None) else {
            continue;
        };
        if !seen.insert(file.clone()) {
            continue;
        }
        let Ok(child) = crate::load_document(&file) else {
            continue;
        };
        if is_cached(&file, runtime) {
            gate(&file.display().to_string(), &file, &child, runtime, allowed)?;
        } else {
            gate_entries(&child, file.parent(), runtime, allowed, seen)?;
        }
    }
    for child in inline_children(document) {
        gate_entries(&child, dir, runtime, allowed, seen)?;
    }
    Ok(())
}
