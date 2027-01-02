//! What a document from a library may do -- `cli/document_consent.py`. That is
//! an entry of one of the user's sources ([`crate::library_sources`]), or a file
//! inside the library cache, which is fetched content whatever string names it
//! (issue #337). Somebody else wrote it, so it is limited, and it needs the
//! consent that `cof trust` records for anything beyond talking to the user's
//! own model. A yes given to `cof` counts here: both compute the same digest.
//!
//! electricity never writes that consent, and asks nobody: what isn't on
//! record, or given to the one run (`--allow-capabilities`), is refused.

use crate::CompileError;
use crate::bundled;
use crate::digest::{prompt_file_bytes, referenced_files, relative_label};
use crate::document_text::Entry;
use crate::library_sources::{Registry, wrong_source};
use crate::project_root::project_root_by_any_link;
use crate::prompt_files::{document_path, path_is_inside, resolve_prompt_file_path};
use crate::use_children::{iter_use_children, load_child, names_the_users_file, uses};
use electricity_bytecode::OwnNames;
use electricity_config::preflight::preflight_refs;
use electricity_config::required_capabilities;
use electricity_platform::run_place;
use electricity_value::{Dict, Value, pycompat::py_strip};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};

/// `core/use.py::LIBRARY_ROOT_KEY`: the `runtime_config` key for the folder
/// that the enclosing library document came in. Absent for the user's own.
/// Set by the run, never by a document.
pub const LIBRARY_ROOT_KEY: &str = "_library_root";

/// `capability_gate.py::CHECKS_A_PLAN_KEY`: the `runtime_config` key that says
/// that the document that runs is the planner of a decomposition, so what it
/// checks with `validate_yaml` will run as a limited document. Set by the run,
/// never by a document.
pub const CHECKS_A_PLAN_KEY: &str = "_checks_a_plan";

/// The folder under [`LIBRARY_ROOT_KEY`], if the enclosing document has one.
pub fn came_in(runtime_config: &Value) -> Option<&Path> {
    let root = runtime_config
        .as_dict()?
        .get(&Value::from(LIBRARY_ROOT_KEY))?;
    root.as_str().map(Path::new)
}

/// Whether *path* is inside the library cache. *runtime* is a config's own
/// `runtime:` block, whose sources can keep a cache elsewhere.
pub fn is_cached(path: &Path, runtime: Option<&Value>) -> bool {
    !bundled::is_bundled(path)
        && electricity_config::is_cache_path(
            path,
            &run_place::variables(),
            run_place::home_dir().as_deref(),
            runtime,
        )
}

/// [`electricity_config::cached_tree_root`]: the tree that one source fetched
/// at one commit, with *path* in it.
pub(crate) fn cached_tree_root(path: &Path, runtime: Option<&Value>) -> Option<PathBuf> {
    electricity_config::cached_tree_root(
        path,
        &run_place::variables(),
        run_place::home_dir().as_deref(),
        runtime,
    )
}

/// `cli/library_sources.py::library_root`: the folder that the library document
/// at *path* came in. A file it names there is its own; any other is one of the
/// user's. That is the tree it was fetched in, or its own directory where that
/// isn't known. An entry of a source on the user's disk came in that source's
/// folder, or in the whole project around it when that is wider, which is as
/// far as the entry's own `{file: ...}` may reach. What it is asked about goes by
/// this, so a config file that is a link counts wherever it leads.
pub fn library_root(path: &Path, runtime: Option<&Value>) -> PathBuf {
    let document = document_path(path);
    let folder = document.parent().unwrap_or(&document).to_path_buf();
    if is_cached(&document, runtime) {
        return cached_tree_root(&document, runtime).unwrap_or(folder);
    }
    let roots = Registry::from_runtime(runtime).map(|registry| registry.roots());
    let around = roots
        .unwrap_or_default()
        .into_iter()
        .filter(|root| path_is_inside(&document, root));
    let Some(innermost) = around.max_by_key(|root| root.components().count()) else {
        return folder;
    };
    let project = project_root_by_any_link(&folder);
    match path_is_inside(&innermost, &project) {
        true => project,
        false => innermost,
    }
}

/// `cli/document_consent.py::Approval`: what consent for one document is
/// about, the document and all it uses, as they are now.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Approval {
    /// What the consent is recorded under.
    pub digest: String,
    /// The same where the document is the one that is run: a profile that
    /// came with it can apply then, so those count too.
    pub as_root: String,
    /// It and each file it uses: resolved path -> [`file_digest`]. A run
    /// compares each with what it finds when it gets there.
    pub files: BTreeMap<String, String>,
}

/// `cli/document_consent.py::approval_for`: what a yes to the document at
/// *path* covers. That is the document, every file it uses by `use: path:`, and
/// every library entry it uses, with all that those use in turn: a changed one
/// can change what the document does with what it may do. One that uses nothing
/// keeps the digest of its own bytes.
pub fn approval_for(
    path: &Path,
    document: &Value,
    runtime: Option<&Value>,
) -> Result<Approval, CompileError> {
    let mut approving = Approving {
        registry: &Registry::from_runtime(runtime).map_err(wrong_source)?,
        runtime,
        known: HashMap::new(),
    };
    let approval = approving.approve(path, document, false)?;
    let mut as_root = vec![approval.digest.clone()];
    for file in profiles_beside(&folder_of(path)) {
        // One that can't be read is none that a run can use.
        if let Ok(data) = crate::file_cache::read_cached(&file) {
            let name = file.file_name().unwrap_or_default().to_string_lossy();
            as_root.extend([name.into_owned(), format!("{:x}", Sha256::digest(&data))]);
        }
    }
    Ok(Approval {
        as_root: match as_root.len() {
            1 => approval.digest.clone(),
            _ => digest_of("with profiles", as_root.iter().map(String::as_bytes)),
        },
        ..approval
    })
}

/// `cli/document_consent.py::_approve`, for one [`approval_for`].
struct Approving<'a> {
    registry: &'a Registry<'a>,
    runtime: Option<&'a Value>,
    /// The entries worked out so far, each once.
    known: HashMap<PathBuf, Approval>,
}

/// What one document of [`Approving`] uses.
struct Uses {
    root: PathBuf,
    folder: PathBuf,
    came_in: PathBuf,
    /// Whether another document uses this one.
    nested: bool,
    /// It and each file it brings along, with its digest.
    files: BTreeMap<PathBuf, String>,
    /// The same for the entries it uses.
    entry_files: BTreeMap<String, String>,
    /// What its own digest is of.
    used: BTreeSet<Vec<String>>,
}

impl Approving<'_> {
    fn approve(
        &mut self,
        path: &Path,
        document: &Value,
        nested: bool,
    ) -> Result<Approval, CompileError> {
        let mut own = Uses {
            root: document_path(path),
            folder: folder_of(path),
            came_in: library_root(path, self.runtime),
            nested,
            files: BTreeMap::new(),
            entry_files: BTreeMap::new(),
            used: BTreeSet::new(),
        };
        let root = own.root.clone();
        self.visit(&root, document, path, &mut own)?;
        let digest = match own.used.len() {
            1 => own.files[&root].clone(),
            _ => digest_of("document", own.used.iter().flatten().map(String::as_bytes)),
        };
        let mut files = own.entry_files;
        let named = |(file, digest): (PathBuf, String)| (file.display().to_string(), digest);
        files.extend(own.files.into_iter().map(named));
        let approval = Approval {
            digest,
            as_root: String::new(),
            files,
        };
        self.known.insert(root, approval.clone());
        Ok(approval)
    }

    /// Adds the *document* in *file*, which is opened as *named*, to *own*, with
    /// all that it uses.
    fn visit(
        &mut self,
        file: &Path,
        document: &Value,
        named: &Path,
        own: &mut Uses,
    ) -> Result<(), CompileError> {
        let label = relative_label(&own.folder, file);
        let digest = match own.nested && bundled::is_bundled(named) {
            // Which one it is, not what this version has in it.
            true => format!("bundled {}", relative_label(&bundled::root(), file)),
            false => file_digest(named, document, &own.came_in)?,
        };
        if file == own.root {
            // Until it is worked out, for what leads back here.
            let so_far = Approval {
                digest: digest_of("a cycle", std::iter::once(digest.as_bytes())),
                ..Approval::default()
            };
            self.known.insert(file.to_path_buf(), so_far);
        }
        own.used
            .insert(vec!["file".to_string(), label.clone(), digest.clone()]);
        own.files.insert(file.to_path_buf(), digest);
        let registry = Some(self.registry);
        for (value, found) in uses(
            document,
            file.parent(),
            &own.came_in,
            registry,
            self.runtime,
        ) {
            let (path, named) = (&found.file.path, &found.file.named);
            if !found.is_entry {
                if !own.files.contains_key(path) {
                    self.visit(path, &load_child(named), named, own)?;
                }
                continue;
            }
            let entry = match self.known.get(path) {
                Some(entry) => entry.clone(),
                None => self.approve(named, &load_child(named), true)?,
            };
            own.used.insert(vec![
                "entry".to_string(),
                label.clone(),
                value,
                entry.digest,
            ]);
            own.entry_files.extend(entry.files);
        }
        Ok(())
    }
}

/// `cli/document_consent.py::file_digest`: one file of a library's document as
/// consent sees it, its bytes, the text of each prompt file it names, and
/// which file each `use: path:` in it leads to. *path* is the name it is
/// opened by, whose suffix says what format it is read as; *came_in* the folder
/// the document came in.
///
/// By name, because a link can lead somewhere else tomorrow. A prompt file
/// counts wherever it is, so that `cof trust` and a run get the same whatever
/// the settings and the folder either was started with; a run still refuses
/// one outside the document's own folder. No document is shown this digest: it
/// could tell what is in such a file.
pub fn file_digest(path: &Path, document: &Value, came_in: &Path) -> Result<String, CompileError> {
    let data = crate::file_cache::read_cached(path)
        .map_err(|err| CompileError::other(format!("could not read {}: {err}", path.display())))?;
    let folder = folder_of(path);
    let mut leads_to: Vec<Vec<u8>> = Vec::new();
    let suffix = path.extension().map(|suffix| suffix.to_string_lossy());
    let suffix = suffix.map_or(String::new(), |suffix| {
        format!(".{}", suffix.to_lowercase())
    });
    if suffix != ".yml" && suffix != ".yaml" {
        // The same bytes can say something else in another format.
        leads_to.extend([b"format".to_vec(), suffix.into()]);
    }
    let refs: BTreeMap<&str, &Value> = referenced_files(document).collect();
    for (name, value) in refs {
        let file = resolve_prompt_file_path(value, "file", &folder, None);
        if let Some(text) = file.ok().and_then(|(_, file)| prompt_file_bytes(&file)) {
            leads_to.extend([b"prompt".to_vec(), name.into(), text]);
        }
    }
    let files: BTreeSet<_> = uses(document, Some(&folder), came_in, None, None)
        .into_iter()
        .map(|(name, found)| (name, found.file.path))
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
    let document = document_path(path);
    document.parent().unwrap_or(&document).to_path_buf()
}

/// `cli/profiles.py::profiles_beside`: every profile that came with a document
/// in *folder*, in the folder next to it, by name.
fn profiles_beside(folder: &Path) -> Vec<PathBuf> {
    if bundled::is_bundled(folder) {
        return Vec::new();
    }
    let Ok(entries) = std::fs::read_dir(folder.join("profiles")) else {
        return Vec::new();
    };
    let files = entries.flatten().map(|entry| entry.path());
    let mut files: Vec<PathBuf> = files
        .filter(|file| {
            let suffix = file.extension().unwrap_or_default().to_ascii_lowercase();
            (suffix == "yml" || suffix == "yaml") && file.is_file()
        })
        .collect();
    files.sort();
    files
}

/// Whether the profile at *profile* came with the document at *path*, so that
/// a yes to the document covers it ([`Approval::as_root`]).
pub fn is_profile_beside(profile: &Path, path: &Path) -> bool {
    let Some((folder, name)) = profile.parent().zip(profile.file_name()) else {
        return false;
    };
    profiles_beside(&folder_of(path)).contains(&document_path(folder).join(name))
}

/// What one library document may do.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Limits {
    /// The capabilities it may use.
    pub ceiling: BTreeSet<String>,
    /// The files it uses, as approved ([`Approval::files`]).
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
/// *digest*, what it is now, is on record or this run was given it
/// (*allowed*). The refusal otherwise, naming the document *label*. *files* as
/// in [`Approval::files`].
pub fn limits_of(
    label: &str,
    path: &Path,
    digest: &str,
    files: BTreeMap<String, String>,
    required: &BTreeSet<String>,
    runtime: Option<&Value>,
    allowed: &BTreeSet<String>,
) -> Result<Limits, String> {
    let found = limits_or_missing(path, digest, files, required, runtime, allowed);
    found.map_err(|missing| {
        let option = electricity_config::allow_option(&missing, &BTreeSet::new(), None);
        refusal(label, path, &missing, &option)
    })
}

fn refusal(label: &str, path: &Path, missing: &BTreeSet<String>, option: &str) -> String {
    match bundled::is_bundled(path) {
        true => bundled::refusal_message(label, missing, option),
        false => electricity_config::refusal_message(label, missing, option),
    }
}

/// [`limits_of`], or what nobody has consented to.
fn limits_or_missing(
    path: &Path,
    digest: &str,
    files: BTreeMap<String, String>,
    required: &BTreeSet<String>,
    runtime: Option<&Value>,
    allowed: &BTreeSet<String>,
) -> Result<Limits, BTreeSet<String>> {
    let consented = run_place::home_dir()
        .map(|home| electricity_config::trust_store_path(&home))
        .and_then(|store| electricity_config::consented_capabilities(digest, &store))
        .unwrap_or_default();
    let ceiling: BTreeSet<String> = consented.union(allowed).cloned().collect();
    let missing: BTreeSet<String> = required.difference(&ceiling).cloned().collect();
    if !missing.is_empty() {
        return Err(missing);
    }
    Ok(Limits {
        ceiling,
        approved_files: files,
        came_in: library_root(path, runtime),
    })
}

/// `cli/document_consent.py::required_capabilities`, for the library document at
/// *path*: what it and its statically reachable `use` children need. A `use:
/// path:` to a file outside the folder it came in, or an entry that is a link to
/// one, reads one of the user's, `fs-read`. It is the same where nothing is
/// there: a document that ran only then would know that.
pub fn needed_by(path: &Path, document: &Value, runtime: Option<&Value>) -> BTreeSet<String> {
    let came_in = library_root(path, runtime);
    let mut required = required_capabilities(document);
    let registry = Registry::from_runtime(runtime).ok();
    let names_one = |document: &Value, folder: Option<&Path>, came_in: &Path| {
        names_the_users_file(document, folder, came_in, registry.as_ref())
    };
    let mut reads = names_one(document, Some(&folder_of(path)), &came_in);
    for child in iter_use_children(
        document,
        Some(Entry::File(path)),
        Some(&came_in),
        runtime,
        true,
    ) {
        required.extend(required_capabilities(&child.document));
        reads |= child.outside;
        // (An `inline:` child's were looked for in the document it is in.)
        if let Some((file, came_in)) = child.path.as_ref().zip(child.came_in.as_deref()) {
            reads = reads || names_one(&child.document, file.parent(), came_in);
        }
    }
    if reads {
        required.insert(electricity_config::FS_READ.to_string());
    }
    required
}

/// `cli/document_consent.py::EarlierRun`: a run that was put aside, as far as the one that
/// goes on with it has to know what its `--allow-capabilities` gave.
pub struct EarlierRun {
    pub capabilities: BTreeSet<String>,
    /// The documents that were asked about then ([`noted`]), as they were.
    pub documents: BTreeMap<String, String>,
    /// Library entries that it had begun, and that have changed since. Only a template can
    /// name one, and nothing else finds it before the run gets there.
    pub changed: Vec<PathBuf>,
    /// What goes on with it.
    pub command: String,
}

impl EarlierRun {
    /// What it gave to the document that is *noted* so now.
    fn gave(&self, noted: Option<&(String, String)>) -> BTreeSet<String> {
        match noted.is_some_and(|(name, digest)| self.documents.get(name) == Some(digest)) {
            true => self.capabilities.clone(),
            false => BTreeSet::new(),
        }
    }
}

/// `cli/document_consent.py::_noted`: how a run that is put aside says which document was
/// asked about. One of Circuitry's own library is called the same by both engines, and is a
/// part of the program.
fn noted(path: &Path, digest: &str) -> Option<(String, String)> {
    if bundled::is_bundled(path) {
        let file = document_path(path);
        let name = relative_label(&bundled::root(), &file);
        return Some((format!("bundled {name}"), String::new()));
    }
    (!digest.is_empty()).then(|| (path.display().to_string(), digest.to_string()))
}

/// `cli/document_consent.py::Granted`: what one run's document may do.
pub struct Granted {
    /// None for the user's own document, which may do anything.
    pub limits: Option<Limits>,
    /// What `--allow-capabilities` gives to any other document, now or to the earlier run.
    pub allowed: BTreeSet<String>,
    /// The documents that were asked about, for a run that goes on with this one.
    pub documents: BTreeMap<String, String>,
}

/// The gate for one library document before a run
/// (`cli/document_consent.py::enforce_consent`): [`limits_of`] it, with all that is
/// [`needed_by`] it. *is_root*: it is the document that is run, so a profile
/// can apply to it.
fn gate(
    path: &Path,
    document: &Value,
    runtime: Option<&Value>,
    given: &BTreeSet<String>,
    earlier: Option<&EarlierRun>,
    is_root: bool,
    granted: &mut Granted,
) -> Result<Limits, String> {
    let required = needed_by(path, document, runtime);
    let without_limits = |ceiling: BTreeSet<String>| Limits {
        ceiling,
        approved_files: BTreeMap::new(),
        came_in: library_root(path, runtime),
    };
    if required.is_empty() && !is_root {
        return Ok(without_limits(given.clone()));
    }
    // A document that can't be read again matches no record (fails closed).
    let approval = approval_for(path, document, runtime).unwrap_or_default();
    let digest = match is_root {
        true => &approval.as_root,
        false => &approval.digest,
    };
    let noted = noted(path, digest);
    let mut allowed = given.clone();
    allowed.extend(
        earlier
            .map(|run| run.gave(noted.as_ref()))
            .unwrap_or_default(),
    );
    if is_root {
        granted.allowed.clone_from(&allowed);
    }
    granted.documents.extend(noted);
    if required.is_empty() {
        return Ok(without_limits(allowed));
    }
    let found = limits_or_missing(path, digest, approval.files, &required, runtime, &allowed);
    found.map_err(|missing| {
        let goes_on = earlier.map(|run| run.command.as_str());
        let option = electricity_config::allow_option(&missing, given, goes_on);
        refusal(&path.display().to_string(), path, &missing, &option)
    })
}

/// `cli/document_consent.py::ref_child_requirements`: every library entry that
/// the user's own *document*, where *entry* says, uses, each to be asked about on its own.
/// What it uses in turn is part of it.
pub fn entries_used(
    entry: Entry<'_>,
    document: &Value,
    runtime: Option<&Value>,
) -> Vec<(PathBuf, Value)> {
    let children = iter_use_children(document, Some(entry), None, runtime, false).into_iter();
    children
        .filter(|child| child.is_entry)
        .filter_map(|child| {
            // One that the run can't read either is the run's to report.
            let file = child.named?;
            let entry = crate::load_document(&file).ok()?;
            Some((file, entry))
        })
        .collect()
}

/// `cli/runtime_shim.py::run`, `consent_runtime`: a config's *runtime* with the
/// libraries that the user's own *document* names, where the run finds what it
/// uses.
pub fn consent_runtime(document: &Value, runtime: Option<&Value>) -> Option<Value> {
    let library = Value::from("library");
    let own = document
        .as_dict()
        .and_then(|document| document.get(&Value::from("runtime"))?.as_dict())
        .and_then(|runtime| Some((library.clone(), runtime.get(&library)?.clone())));
    match own {
        None => runtime.cloned(),
        Some(own) => electricity_config::merge_runtime(runtime, Some(&Value::Dict([own].into()))),
    }
}

/// `cli/document_consent.py::enforce_consent`, called once before a run of
/// the document at *entry*: its [`Limits`] when it is a library's, `None` for
/// the user's own, which may do anything. A text is always that. What the user's own document uses
/// from a library is gated here too, each entry on its own. *runtime* is the
/// config's own `runtime:` block, with the libraries that the user's own
/// document names. *earlier* is the run that this one goes on with after a restart.
pub fn enforce_consent(
    entry: Entry<'_>,
    document: &Value,
    runtime: Option<&Value>,
    given: &BTreeSet<String>,
    earlier: Option<&EarlierRun>,
) -> Result<Granted, String> {
    Registry::from_runtime(runtime)?;
    let mut granted = Granted {
        limits: None,
        allowed: given.clone(),
        documents: BTreeMap::new(),
    };
    if let Some(path) = entry.file().filter(|path| is_cached(path, runtime)) {
        let limits = gate(path, document, runtime, given, earlier, true, &mut granted)?;
        granted.limits = Some(limits);
        return Ok(granted);
    }
    let mut used = entries_used(entry, document, runtime);
    if let Some(earlier) = earlier {
        let known: Vec<PathBuf> = used.iter().map(|(file, _)| document_path(file)).collect();
        for file in &earlier.changed {
            if !known.contains(&document_path(file)) {
                used.extend(crate::load_document(file).ok().map(|it| (file.clone(), it)));
            }
        }
        granted.allowed.extend(earlier.capabilities.iter().cloned());
    }
    for (file, used) in used {
        gate(&file, &used, runtime, given, earlier, false, &mut granted)?;
    }
    Ok(granted)
}

/// Why a library's document can't have the tool *provider*, if that is one of
/// the app that runs it: no capability says what it can do, so nobody can
/// consent to it.
pub fn refused_own_tool(provider: &str, own: &OwnNames) -> Option<String> {
    let name = py_strip(provider).to_lowercase();
    own.tools.contains(&name).then(|| {
        format!(
            "tool '{name}' belongs to the app that runs this, and a document from a library \
             can't use it."
        )
    })
}

/// [`refused_own_tool`], as far as it can be known before a run of the document
/// at *entry*: for its own steps if it is a library's, or else for those of each
/// library entry that it uses. Arguments as in [`enforce_consent`].
pub fn refused_own_tools(
    entry: Entry<'_>,
    document: &Value,
    runtime: Option<&Value>,
    own: &OwnNames,
) -> Vec<String> {
    if own.tools.is_empty() {
        return Vec::new();
    }
    let limited = match entry.file().filter(|path| is_cached(path, runtime)) {
        Some(path) => vec![(path.to_path_buf(), document.clone())],
        None => entries_used(entry, document, runtime),
    };
    let mut refused = Vec::new();
    for (path, document) in limited {
        let came_in = library_root(&path, runtime);
        let entry = Some(Entry::File(&path));
        let used = iter_use_children(&document, entry, Some(&came_in), runtime, true);
        let used = used.into_iter().map(|child| child.document);
        for document in std::iter::once(document).chain(used) {
            let (_, tools) = preflight_refs(&document, false);
            let why = tools.iter().filter_map(|it| refused_own_tool(it, own));
            refused.extend(why.map(|why| format!("{}: {why}", path.display())));
        }
    }
    refused.dedup();
    refused
}
