//! What a document from a library may do -- `cli/document_consent.py`, for the
//! one kind that electricity runs: a file inside the library cache. Whatever
//! string names it, that is fetched content (issue #337), so somebody else
//! wrote it. It is limited, and it needs the consent that `cof trust` records
//! for anything beyond talking to the user's own model.
//!
//! electricity never writes that consent, and asks nobody: what isn't on
//! record, or given to the one run (`--allow-capabilities`), is refused.

use crate::CompileError;
use crate::digest::{document_content_digest, relative_label};
use crate::project_root::child_confinement_root;
use crate::use_children::{
    collect_use_paths, iter_own_files, iter_use_children, resolve_reference,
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
/// about, the document and every file it brings along by `use: path:`, as
/// they are now.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Approval {
    /// What the consent is recorded under.
    pub digest: String,
    /// Those files: resolved path -> content digest. A run compares each with
    /// what it finds when it gets there.
    pub files: BTreeMap<String, String>,
}

/// `cli/document_consent.py::approval_for`: the document's own content digest,
/// and that of every file it brings along ([`iter_own_files`]). Such a file is
/// the document's own content, so what was approved covers it as it was. A
/// document that brings none keeps the digest of its own bytes.
pub fn approval_for(
    path: &Path,
    document: &Value,
    runtime: Option<&Value>,
) -> Result<Approval, CompileError> {
    let root = library_root(path, runtime);
    let own = document_content_digest(path, document, &root)?;
    let resolved = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let base = resolved.parent().unwrap_or(&resolved);
    let mut files = BTreeMap::new();
    let mut brought = Vec::new();
    for (file, child) in iter_own_files(document, path) {
        // The boundary the run gives it, so that every file it can read
        // there is hashed here.
        let dir = file.parent().unwrap_or(&file);
        let boundary = child_confinement_root(dir, runtime, Some(&root));
        let digest = document_content_digest(&file, &child, &boundary)?;
        brought.push((relative_label(base, &file), digest.clone()));
        files.insert(file.display().to_string(), digest);
    }
    if brought.is_empty() {
        return Ok(Approval { digest: own, files });
    }
    brought.sort();
    let mut hasher = Sha256::new();
    hasher.update(own.as_bytes());
    for (label, digest) in brought {
        hasher.update((label.len() as u64).to_be_bytes());
        hasher.update(label.as_bytes());
        hasher.update(digest.as_bytes());
    }
    Ok(Approval {
        digest: format!("{:x}", hasher.finalize()),
        files,
    })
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
/// that is on record or this run was given it (*allowed*). The refusal
/// otherwise, naming the document *label*.
pub fn limits_of(
    label: &str,
    path: &Path,
    document: &Value,
    required: &BTreeSet<String>,
    runtime: Option<&Value>,
    allowed: &BTreeSet<String>,
) -> Result<Limits, String> {
    // A document that can't be read again matches no record (fails closed).
    let approval = approval_for(path, document, runtime).unwrap_or_default();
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
    for (_, child) in iter_use_children(document, Some(path)) {
        required.extend(required_capabilities(&child));
    }
    let own_files = iter_own_files(document, path);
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
    limits_of(label, path, document, &required, runtime, allowed)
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
        let Some(file) = resolve_reference(&value, dir) else {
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
    Ok(())
}
