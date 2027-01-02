//! Every `use:` child statically reachable from a document (issue #448, item
//! U4) -- ported from `core/cycle_check.py`. Every walk starts in the
//! document's own folder, links followed, as a run does, and finds what each
//! `use` leads to with [`follow_use`]: a file, or an entry of a library
//! ([`crate::library_sources`]). A child is read the way the run reads it, and
//! an unreadable or unparseable one counts as an empty document (`{}`), never a
//! hard error.
//!
//! - [`iter_use_file_children`]: the children that are files, not `inline:`
//!   ones -- what the up-front refusal walk ([`first_refused_child`])
//!   compiles. An `inline:` child's final content doesn't exist until its own
//!   Mustache tags render, so there is nothing for it to check statically.
//! - [`iter_use_children`]: the full walk, `inline:` children
//!   included, for the allowlist check ([`allowlist_denials`]) and for what
//!   consent covers ([`crate::library`]) -- an inline child's
//!   provider/adapter *names* are already present in its unrendered text (only
//!   a Mustache *value* like `{{input.tool}}` isn't yet;
//!   [`electricity_config::orchestration_denials`]'s own `skip_templated`
//!   leaves exactly that case unjudged here, same as Circuitry).
//!
//! [`crate::cycles::detect_cycles`] walks the same children with the helpers
//! here.

use crate::bundled;
use crate::document_text::Entry;
use crate::library;
use crate::library_sources::Registry;
use crate::project_root::child_confinement_root;
use crate::prompt_files::{document_path, followed, in_its_folder, leads_into};
use electricity_platform::paths::{file_id, is_whole, seen_from_folder, stays_here};
use electricity_platform::run_place;
use electricity_value::pycompat::py_strip;
use electricity_value::{Dict, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeSet, HashSet};
use std::path::{Component, Path, PathBuf};

pub(crate) fn dict_get<'a>(document: &'a Value, key: &str) -> Option<&'a Value> {
    document.as_dict()?.get(&Value::Str(key.to_string()))
}

pub(crate) fn is_truthy(value: &Value) -> bool {
    match value {
        Value::None => false,
        Value::Bool(b) => *b,
        Value::Int(i) => !i.is_zero(),
        Value::Float(f) => *f != 0.0,
        Value::Str(s) => !s.is_empty(),
        Value::Bytes(b) => !b.is_empty(),
        Value::List(items) => !items.is_empty(),
        Value::Dict(d) => !d.is_empty(),
        Value::Date(_) | Value::DateTime(..) => true,
    }
}

/// Every effect dict anywhere under *effects*, ported from
/// `core/cycle_check.py::_walk_effects`.
pub(crate) fn walk_effects<'a>(effects: &'a Value, out: &mut Vec<&'a Dict>) {
    let Value::List(items) = effects else {
        return;
    };
    for effect in items {
        let Some(dict) = effect.as_dict() else {
            continue;
        };
        out.push(dict);
        // `steps` is what the compiler runs where `effects` is missing.
        let effects = dict_get(effect, "effects").filter(|effects| is_truthy(effects));
        let children = [
            effects.or_else(|| dict_get(effect, "steps")),
            dict_get(effect, "then"),
            dict_get(effect, "else"),
            dict_get(effect, "body"),
            dict_get(effect, "finally"),
        ];
        for child in children.into_iter().flatten() {
            walk_effects(child, out);
        }
    }
}

/// Every `use`-typed effect dict anywhere in *document* -- the shared
/// first half of `core/cycle_check.py::collect_use_refs` and
/// `iter_use_children`'s own inline loop, which both walk the same
/// `effects`/`steps` + `finally` tree and then filter to `type: use`.
fn use_effect_dicts(document: &Value) -> Vec<&Dict> {
    let mut effect_dicts = Vec::new();
    let top_effects = dict_get(document, "effects");
    let start = if top_effects.is_some_and(is_truthy) {
        top_effects
    } else {
        dict_get(document, "steps")
    };
    if let Some(effects) = start {
        walk_effects(effects, &mut effect_dicts);
    }
    if let Some(finally) = dict_get(document, "finally") {
        walk_effects(finally, &mut effect_dicts);
    }
    effect_dicts
        .into_iter()
        .filter(|effect| {
            let effect_type = effect
                .get(&Value::Str("type".to_string()))
                .and_then(Value::as_str);
            py_strip(effect_type.unwrap_or("")).to_lowercase() == "use"
        })
        .collect()
}

pub(crate) fn trimmed_str_field<'a>(effect: &'a Dict, field: &str) -> Option<&'a str> {
    effect
        .get(&Value::Str(field.to_string()))
        .and_then(Value::as_str)
        .map(py_strip)
        .filter(|s| !s.is_empty())
}

/// What a `use` effect names a document by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    /// `ref:`, a name in a library.
    Ref,
    /// `path:`, a file.
    Path,
    /// The older `orchestration:`, which is a file or else a name in a library.
    Orchestration,
}

impl Kind {
    pub(crate) fn of(field: &str) -> Self {
        match field {
            "ref" => Kind::Ref,
            "orchestration" => Kind::Orchestration,
            _ => Kind::Path,
        }
    }
}

/// `core/cycle_check.py::collect_use_refs`: what every `use` effect anywhere
/// in *document* names, but for an `inline:` one. A non-blank `ref:` goes
/// before a `path:` on the same effect, and that before an `orchestration:`.
pub(crate) fn collect_use_refs(document: &Value) -> Vec<(Kind, String)> {
    use_effect_dicts(document)
        .into_iter()
        .filter_map(|effect| {
            let fields = ["ref", "path", "orchestration"].into_iter();
            let mut named =
                fields.filter_map(|field| Some((field, trimmed_str_field(effect, field)?)));
            let (field, value) = named.next()?;
            Some((Kind::of(field), value.to_string()))
        })
        .collect()
}

/// `(effect name or "use", unrendered inline text)` for every `use`
/// effect anywhere in *document* carrying a non-blank `inline:` --
/// `core/cycle_check.py::iter_use_children`'s own inline loop, which
/// checks `inline:` independently of whatever `ref:`/`path:` the same
/// effect might also carry (Python's two loops over `collect_use_refs`
/// and `effect.get('inline')` are unconditional of each other).
fn collect_use_inline(document: &Value) -> Vec<(String, String)> {
    use_effect_dicts(document)
        .into_iter()
        .filter_map(|effect| {
            let text = effect
                .get(&Value::Str("inline".to_string()))
                .and_then(Value::as_str)?;
            let name = trimmed_str_field(effect, "name").unwrap_or("use");
            Some((name.to_string(), text.to_string()))
        })
        .collect()
}

/// A file that a `use` names.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Found {
    /// Links followed.
    pub(crate) path: PathBuf,
    /// The same as a run opens it, by its own name when it is a link: the
    /// suffix says what format it is in.
    pub(crate) named: PathBuf,
}

impl Found {
    fn at(named: &Path) -> Self {
        Found {
            path: document_path(named),
            named: match bundled::is_bundled(named) {
                true => named.to_path_buf(),
                false => absolute(named),
            },
        }
    }

    /// What tells documents apart: the same file under another suffix can say
    /// something else.
    fn format(&self) -> String {
        format_of(&self.named)
    }
}

/// `Path(named).absolute()`, which people are shown. A `..` in it stays.
fn absolute(named: &Path) -> PathBuf {
    // Windows' own way to make a path absolute takes a `..` out of it. (It is
    // needed for `\x` and `C:x`, which are neither absolute nor seen from here.)
    if cfg!(windows) && (named.is_absolute() || !is_whole(named)) {
        if let Ok(here) = std::env::current_dir() {
            return seen_from(&here, named);
        }
    }
    std::path::absolute(named).unwrap_or_else(|_| named.to_path_buf())
}

/// *named* as a path from *folder*, without a `.` or a doubled separator.
fn seen_from(folder: &Path, named: &Path) -> PathBuf {
    let path = folder.join(named);
    let parts = path.components();
    parts.filter(|part| *part != Component::CurDir).collect()
}

/// The suffix of *named*, which says what format a document is in.
fn format_of(named: &Path) -> String {
    let suffix = named.extension().unwrap_or_default();
    suffix.to_string_lossy().to_lowercase()
}

/// `core/use.py::resolve_filesystem_use_path`: the file that a
/// `path:`/`orchestration:` value names -- by an absolute path, from the
/// parent document's own directory, then from the working directory (#1123).
/// A library's document (*came_in*: the folder it came in) finds what it
/// brought along, in either place, ahead of any other file. The name it has
/// here, not where a link leads.
pub fn find_file(
    value: &str,
    parent_dir: Option<&Path>,
    came_in: Option<&Path>,
) -> Option<PathBuf> {
    find_file_of_run(value, parent_dir, came_in, Some(&working_dir()))
}

/// [`find_file`] for a run that starts in *working_dir*, `None` where that
/// isn't known.
pub fn find_file_of_run(
    value: &str,
    parent_dir: Option<&Path>,
    came_in: Option<&Path>,
    working_dir: Option<&Path>,
) -> Option<PathBuf> {
    own_file_of_run(value, parent_dir, came_in, working_dir).or_else(|| {
        let named = python_path(value);
        if came_in.is_some_and(|root| !stays_here(&named, root)) {
            return None;
        }
        if bundled::is_bundled(&named) {
            return bundled::is_file(&named).then_some(named);
        }
        // Where both are one folder, the file keeps the name that it was given.
        let beside =
            parent_dir.filter(|dir| !working_dir.is_some_and(|here| is_same(dir, &here.join("."))));
        let folders = [beside, working_dir].into_iter().flatten();
        folders
            .map(|folder| seen_from_folder(folder, &named))
            .find(|file| bundled::is_file(file))
    })
}

/// `core/use.py::resolve_use_file`, for an `orchestration:`: [`find_file`], but
/// a plain name in a library's document ([`is_surely_a_path`]) is a file that it
/// brought along or else a library entry, never one of the user's files.
pub fn find_orchestration_file(
    value: &str,
    parent_dir: Option<&Path>,
    came_in: Option<&Path>,
) -> Option<PathBuf> {
    find_orchestration_file_of_run(value, parent_dir, came_in, Some(&working_dir()))
}

/// [`find_orchestration_file`] for a run that starts in *working_dir*, `None`
/// where that isn't known.
pub fn find_orchestration_file_of_run(
    value: &str,
    parent_dir: Option<&Path>,
    came_in: Option<&Path>,
    working_dir: Option<&Path>,
) -> Option<PathBuf> {
    match came_in.is_some() && !is_surely_a_path(value) {
        true => own_file_of_run(value, parent_dir, came_in, working_dir),
        false => find_file_of_run(value, parent_dir, came_in, working_dir),
    }
}

/// `core/use.py::is_surely_a_path`: whether an `orchestration:` can't be the
/// name of a library entry. It ends like a document's file, is a whole path or
/// has a `..` in it.
pub fn is_surely_a_path(value: &str) -> bool {
    let path = Path::new(value);
    matches!(format_of(path).as_str(), "yml" | "yaml" | "json" | "toon")
        || is_whole(path)
        || path.components().any(|part| part == Component::ParentDir)
}

/// The file that *value* names on the disk, by the field of that *kind*.
fn find_on_disk(
    kind: Kind,
    value: &str,
    folder: Option<&Path>,
    came_in: Option<&Path>,
) -> Option<PathBuf> {
    match kind {
        Kind::Ref => None,
        Kind::Path => find_file(value, folder, came_in),
        Kind::Orchestration => find_orchestration_file(value, folder, came_in),
    }
}

/// Nothing for this process's own, so that what is found there keeps the name
/// that it was given.
fn working_dir() -> PathBuf {
    run_place::from_working_dir(Path::new(""))
}

/// Whether two paths lead to one file or folder of the disk.
fn is_same(one: &Path, other: &Path) -> bool {
    let id = file_id(one);
    id.is_some() && id == file_id(other)
}

/// `core/use.py::two_files_warning`: what a check and a run say when *value* is
/// one file beside the document and another in the working directory; `None`
/// when it isn't. *document* is the path of the document that names it, links
/// followed. A library's document that takes its own file has no choice to be
/// told about.
pub fn two_files_warning(
    name: &str,
    value: &str,
    document: Option<&Path>,
    parent_dir: Option<&Path>,
    came_in: Option<&Path>,
) -> Option<String> {
    let (folder, named) = (parent_dir?, python_path(value));
    let working_dir = working_dir();
    if own_file_of_run(value, parent_dir, came_in, Some(&working_dir)).is_some()
        || came_in.is_some_and(|root| !stays_here(&named, root))
        || bundled::is_bundled(&named)
    {
        return None;
    }
    let (beside, here) = (
        seen_from_folder(folder, &named),
        seen_from_folder(&working_dir, &named),
    );
    if !bundled::is_file(&beside) || !bundled::is_file(&here) || is_same(&beside, &here) {
        return None;
    }
    let document = document.map_or_else(|| "the document".to_string(), seen_from_working_dir);
    Some(format!(
        "use '{name}': {} is beside {document} and in the working directory. The run takes {}.",
        Value::Str(value.to_string()).py_repr(),
        seen_from_working_dir(&beside)
    ))
}

/// *file* as a path from the working directory, if it is in there.
fn seen_from_working_dir(file: &Path) -> String {
    let (file, here) = (in_its_folder(file), followed(&working_dir().join(".")));
    let shown = file.strip_prefix(&here).unwrap_or(&file);
    shown.display().to_string()
}

/// `core/use.py::_own_file`: the file that a library's document names and that
/// it brought along: beside it, or else from the working directory. Both go
/// before any file of the user's, or what runs would tell the document whether
/// they have that one.
fn own_file_of_run(
    value: &str,
    parent_dir: Option<&Path>,
    came_in: Option<&Path>,
    working_dir: Option<&Path>,
) -> Option<PathBuf> {
    own_file(value, parent_dir, came_in).or_else(|| own_file(value, working_dir, came_in))
}

/// The file *value* names in the folder that a library's document came in
/// (*came_in*), seen from *dir*. Never one that the system would take for
/// something else than a file here, which is not even looked at.
pub fn own_file(value: &str, dir: Option<&Path>, came_in: Option<&Path>) -> Option<PathBuf> {
    let (own, came_in) = (seen_from_folder(dir?, &python_path(value)), came_in?);
    let is_own = stays_here(Path::new(value), came_in) && bundled::is_file(&own);
    (is_own && leads_into(&own, came_in)).then_some(own)
}

/// *value* as `pathlib.Path` takes it: a doubled or trailing `/` and a `.`
/// say nothing.
pub fn python_path(value: &str) -> PathBuf {
    let parts = Path::new(value).components();
    parts.filter(|part| *part != Component::CurDir).collect()
}

/// `core/cycle_check.py::Followed`: where one `use` effect leads.
pub(crate) struct Followed {
    pub(crate) file: Found,
    /// The folder that document came in when it is a library's
    /// ([`library::library_root`]); `None` for the user's own.
    pub(crate) came_in: Option<PathBuf>,
    /// Whether it is a library entry, a document with a consent of its own,
    /// rather than a file that the document naming it brings along.
    pub(crate) is_entry: bool,
    /// Whether a library's document gets at one of the user's files here: by a
    /// path out of the folder it came in, or an entry that is a link out of its
    /// library.
    pub(crate) outside: bool,
}

/// `core/cycle_check.py::follow_use`: where a `use` effect's *value* leads,
/// `None` if nowhere, and what kind of document is there. A file goes before a
/// library entry of that name, for a *kind* that can be either; a repository
/// that was never fetched leads nowhere here. *came_in* is that of the document
/// naming it, *registry* what a config's own `runtime:` block, *runtime*,
/// names. Without a *registry*, only the files that a library's document brings
/// along by their path. What a template in a library's document will name isn't
/// known before it runs, and what is there by the name of its text is no answer.
pub(crate) fn follow_use(
    (kind, value): &(Kind, String),
    folder: Option<&Path>,
    came_in: Option<&Path>,
    registry: Option<&Registry<'_>>,
    runtime: Option<&Value>,
) -> Option<Followed> {
    if came_in.is_some() && value.contains("{{") {
        return None;
    }
    let on_disk = find_on_disk(*kind, value, folder, came_in);
    if let Some(named) = &on_disk {
        if came_in.is_some() || registry.is_none() || !library::is_cached(named, runtime) {
            return Some(Followed {
                file: Found::at(named),
                came_in: came_in.map(Path::to_path_buf),
                is_entry: false,
                outside: came_in.is_some_and(|root| !leads_into(named, root)),
            });
        }
    }
    let (named, outside) = match on_disk {
        Some(named) => (named, false),
        None => {
            let entry = registry?.resolve(value).ok()??;
            let outside = entry.is_outside(came_in);
            (entry.path, outside)
        }
    };
    Some(Followed {
        file: Found::at(&named),
        came_in: Some(library::library_root(&named, runtime)),
        is_entry: true,
        outside,
    })
}

/// `core/cycle_check.py::_start`: the folder that a walk of the document at
/// *entry* starts in, links followed as a run does, and the one it came
/// in: *came_in*, or what tells for a document in the library cache. A text that
/// stands for one there is still the user's own.
pub(crate) fn start(
    entry: Option<Entry<'_>>,
    came_in: Option<&Path>,
    runtime: Option<&Value>,
) -> (Option<PathBuf>, Option<PathBuf>) {
    let folder = entry.and_then(|entry| Some(document_path(entry.path()).parent()?.to_path_buf()));
    let came_in = came_in.map(Path::to_path_buf).or_else(|| {
        let file = entry?.file()?;
        library::is_cached(file, runtime).then(|| library::library_root(file, runtime))
    });
    (folder, came_in)
}

/// Parses *path* the way the run does ([`crate::load_document`]), treating
/// any read/parse failure or a non-mapping root as an empty document. One the
/// run rejects is read as plain YAML, last value wins, so that a `use` cycle
/// can't hide behind a duplicate key -- `core/cycle_check.py::load_orch`.
pub(crate) fn load_child(path: &Path) -> Value {
    crate::load_document(path).unwrap_or_else(|_| read_leniently(path))
}

/// What there is to see in a document that [`crate::load_document`] doesn't
/// take.
fn read_leniently(path: &Path) -> Value {
    let empty = || Value::Dict(Dict::new());
    let Ok(text) = crate::load::read_universal_newlines(path) else {
        return empty();
    };
    match electricity_yaml::load_yaml_last_key_wins(&text) {
        Ok(value @ Value::Dict(_)) => value,
        _ => empty(),
    }
}

/// `core/cycle_check.py::_ABSORBING_ON_ERROR`: whether a step lets the run go
/// on when anything in it fails.
pub(crate) fn absorbs(effect_type: &str, on_error: &str) -> bool {
    match effect_type {
        "use" | "dynamic" => matches!(on_error, "skip" | "continue"),
        "loop" => matches!(on_error, "break" | "continue"),
        _ => false,
    }
}

/// One `use` that names another document, or has one in an `inline:`.
pub(crate) struct NamedChild {
    /// What its messages call it.
    pub(crate) name: String,
    /// `ref`, `path`, `orchestration` or `inline`.
    pub(crate) field: &'static str,
    pub(crate) value: String,
    /// Whether an `on_error` on the way to it, its own included, lets the run
    /// go on without it.
    pub(crate) tolerant: bool,
    pub(crate) validate: bool,
    /// Where the step is: `effects[0].then[1]`.
    pub(crate) place: String,
}

impl NamedChild {
    pub(crate) fn kind(&self) -> Kind {
        Kind::of(self.field)
    }
}

/// `core/cycle_check.py::_use_effects_by_tolerance`, of those that name a
/// document. *tolerant*: whether the way to *document* is.
pub(crate) fn named_children(document: &Value, tolerant: bool) -> Vec<NamedChild> {
    let mut children = all_children(document, tolerant);
    children.retain(|child| child.field != "inline");
    children
}

/// The same with those that have the text of their document in an `inline:`.
pub(crate) fn all_children(document: &Value, tolerant: bool) -> Vec<NamedChild> {
    let mut out = Vec::new();
    let effects = dict_get(document, "effects").filter(|effects| is_truthy(effects));
    let effects = effects.or_else(|| dict_get(document, "steps"));
    for (key, effects) in [
        ("effects", effects),
        ("finally", dict_get(document, "finally")),
    ] {
        walk_named_children(effects, key, tolerant, &mut out);
    }
    out
}

fn walk_named_children(
    effects: Option<&Value>,
    place: &str,
    tolerant: bool,
    out: &mut Vec<NamedChild>,
) {
    let Some(Value::List(effects)) = effects else {
        return;
    };
    for (index, effect) in effects.iter().enumerate() {
        let place = format!("{place}[{index}]");
        let Some(dict) = effect.as_dict() else {
            continue;
        };
        let text = |field| trimmed_str_field(dict, field);
        let effect_type = text("type").unwrap_or_default().to_lowercase();
        let on_error = text("on_error").unwrap_or_default().to_lowercase();
        let tolerant = tolerant || absorbs(&effect_type, &on_error);
        if effect_type != "use" {
            let own = dict_get(effect, "effects").filter(|effects| is_truthy(effects));
            let own = own.or_else(|| dict_get(effect, "steps"));
            walk_named_children(own, &format!("{place}.effects"), tolerant, out);
            for field in ["then", "else", "body", "finally"] {
                let inner = dict_get(effect, field);
                walk_named_children(inner, &format!("{place}.{field}"), tolerant, out);
            }
            continue;
        }
        let named = ["ref", "inline", "path", "orchestration"]
            .into_iter()
            .find_map(|field| Some((field, text(field)?)));
        if let Some((field, value)) = named {
            out.push(NamedChild {
                name: text("name").unwrap_or("use").to_string(),
                field,
                value: value.to_string(),
                tolerant,
                validate: dict_get(effect, "validate").is_none_or(is_truthy),
                place,
            });
        }
    }
}

/// `core/use.py::ref_not_found_message`: what a run says, and its preflight, when
/// no library of *registry* has a `ref:`. Which libraries the user has is not for
/// a library's document (*came_in*: the folder it came in) to know.
pub fn ref_not_found_message(
    name: &str,
    value: &str,
    registry: &Registry<'_>,
    came_in: Option<&Path>,
) -> String {
    let names = match came_in {
        None => format!(" ({})", registry.source_names()),
        Some(_) => String::new(),
    };
    format!(
        "Use effect '{name}': ref '{value}' did not resolve in any configured library \
         source{names}. Run `cof list` to see available entries."
    )
}

/// `core/use.py::path_not_found_message` and `orchestration_not_found_message`:
/// what a run says when nothing is there for a `path:` or an `orchestration:`.
pub fn not_found_message(field: &str, name: &str, value: &str) -> String {
    if field == "path" {
        return format!(
            "Use effect '{name}': path '{value}' not found (checked absolute, \
             parent-orchestration-relative, and cwd-relative)."
        );
    }
    format!(
        "Use effect '{name}': orchestration '{value}' not found. Provide a valid file \
         path or a bundled orchestration name (run `cof list` to see available names)."
    )
}

/// `core/cycle_check.py::Child`: one document that another one uses.
#[derive(Debug, Clone, PartialEq)]
pub struct Child {
    /// What the document that uses it calls it: the effect's `ref:` or path, or
    /// the name of the effect for an `inline:` one.
    pub name: String,
    /// Its path (the same node identity [`crate::cycles::detect_cycles`]
    /// itself tracks), or `inline '<name>'`.
    pub label: String,
    pub document: Value,
    /// `None` for an `inline:` child, which is part of the file it is in.
    pub path: Option<PathBuf>,
    /// The same as a run opens it, a link by its own name.
    pub named: Option<PathBuf>,
    /// The folder it came in when it is a library's; `None` for the user's
    /// own.
    pub came_in: Option<PathBuf>,
    /// See [`Followed`].
    pub is_entry: bool,
    /// See [`Followed`].
    pub outside: bool,
}

/// What a walk of the `use` graph finds.
#[derive(Debug, Default)]
pub struct Reached {
    pub children: Vec<Child>,
    /// What the documents name that isn't there to be read before the run: a
    /// name with a template in it, a file or a library entry that is missing.
    pub not_found: BTreeSet<String>,
    /// What is there and that no run here could read either. Another engine
    /// might, so what it needs isn't known.
    pub not_read: BTreeSet<NotRead>,
}

/// A document of [`Reached::not_read`].
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct NotRead {
    /// As the document that uses it calls it, or `inline '<name>'`.
    pub name: String,
    /// Of its bytes. `None` when even those can't be read.
    pub digest: Option<String>,
}

impl NotRead {
    fn new(name: String, bytes: Option<&[u8]>) -> Self {
        let digest = bytes.map(|bytes| format!("{:x}", Sha256::digest(bytes)));
        NotRead { name, digest }
    }
}

/// Every `use` child statically reachable from *document* that is a file or a
/// library entry -- the root excluded, each document visited once ([`Seen`]).
///
/// *entry* is where the root document is, its path as given (`None` for a
/// document with no path of its own). *came_in* is the folder that
/// the root came in, for a library's document, and *runtime* a config's own
/// `runtime:` block, whose sources say what a `ref:` leads to; with a mistake
/// in them, it leads nowhere.
pub fn iter_use_file_children(
    document: &Value,
    entry: Option<Entry<'_>>,
    came_in: Option<&Path>,
    runtime: Option<&Value>,
) -> Vec<Child> {
    let walk = Walk {
        registry: &Registry::from_runtime(runtime).ok(),
        runtime,
        inline: false,
        into_entries: true,
    };
    walk.reached(document, entry, came_in).children
}

/// What a walk has visited. The same file or text can lead to others from
/// another folder, and be another document under another format or as a
/// library's. A file reached from outside ([`Followed`]) is another find.
#[derive(PartialEq, Eq, Hash)]
enum Seen {
    File {
        path: PathBuf,
        format: String,
        came_in: Option<PathBuf>,
        is_entry: bool,
        outside: bool,
    },
    Text {
        text: String,
        folder: Option<PathBuf>,
        came_in: Option<PathBuf>,
    },
}

/// One walk of the `use` graph.
struct Walk<'a> {
    registry: &'a Option<Registry<'a>>,
    runtime: Option<&'a Value>,
    /// Whether an `inline:` child counts, and what it names.
    inline: bool,
    /// Whether to go on into what a library entry uses.
    into_entries: bool,
}

impl Walk<'_> {
    fn reached(
        &self,
        document: &Value,
        entry: Option<Entry<'_>>,
        came_in: Option<&Path>,
    ) -> Reached {
        let (folder, came_in) = start(entry, came_in, self.runtime);
        let root = entry.and_then(Entry::file).map(|path| Seen::File {
            path: document_path(path),
            format: format_of(path),
            came_in: came_in.clone(),
            is_entry: false,
            outside: false,
        });
        let mut seen: HashSet<Seen> = root.into_iter().collect();
        let mut out = Reached::default();
        let (folder, came_in) = (folder.as_deref(), came_in.as_deref());
        self.visit(document, folder, came_in, &mut seen, &mut out);
        out
    }

    fn visit(
        &self,
        document: &Value,
        folder: Option<&Path>,
        came_in: Option<&Path>,
        seen: &mut HashSet<Seen>,
        out: &mut Reached,
    ) {
        for named in collect_use_refs(document) {
            let registry = self.registry.as_ref();
            let Some(found) = follow_use(&named, folder, came_in, registry, self.runtime) else {
                out.not_found.insert(named.1);
                continue;
            };
            let is_new = seen.insert(Seen::File {
                path: found.file.path.clone(),
                format: found.file.format(),
                came_in: found.came_in.clone(),
                is_entry: found.is_entry,
                outside: found.outside,
            });
            if !is_new {
                continue;
            }
            let child = crate::load_document(&found.file.named).unwrap_or_else(|_| {
                let bytes = crate::file_cache::read_cached(&found.file.named).ok();
                let name = named.1.clone();
                out.not_read.insert(NotRead::new(name, bytes.as_deref()));
                read_leniently(&found.file.named)
            });
            let (folder, came_in) = (found.file.path.parent().map(PathBuf::from), found.came_in);
            out.children.push(Child {
                name: named.1,
                label: found.file.path.to_string_lossy().into_owned(),
                document: child.clone(),
                path: Some(found.file.path),
                named: Some(found.file.named),
                came_in: came_in.clone(),
                is_entry: found.is_entry,
                outside: found.outside,
            });
            if self.into_entries || !found.is_entry {
                self.visit(&child, folder.as_deref(), came_in.as_deref(), seen, out);
            }
        }
        if !self.inline {
            return;
        }
        for (name, text) in collect_use_inline(document) {
            let is_new = seen.insert(Seen::Text {
                text: text.clone(),
                folder: folder.map(PathBuf::from),
                came_in: came_in.map(PathBuf::from),
            });
            if !is_new {
                continue;
            }
            let Some(child) = parse_inline(&text) else {
                let name = format!("inline '{name}'");
                out.not_read
                    .insert(NotRead::new(name, Some(text.as_bytes())));
                continue;
            };
            out.children.push(Child {
                label: format!("inline '{name}'"),
                name,
                document: child.clone(),
                path: None,
                named: None,
                came_in: came_in.map(Path::to_path_buf),
                is_entry: false,
                outside: false,
            });
            // An inline child has no directory of its own -- a nested
            // path reference inside one resolves against the enclosing
            // document's own directory (*folder*, unchanged).
            self.visit(&child, folder, came_in, seen, out);
        }
    }
}

/// The document in an `inline:` child's unrendered *text*, if it parses as
/// one without the code fences that the run drops too.
pub(crate) fn parse_inline(text: &str) -> Option<Value> {
    let text = electricity_yaml::clean_yaml_fences(text);
    match electricity_yaml::load_yaml_last_key_wins(&text) {
        Ok(child @ Value::Dict(_)) => Some(child),
        _ => None,
    }
}

/// `core/cycle_check.py::uses`: `(value, where it leads)` for every document
/// that *document* in *folder* names, itself or in an `inline:` child's
/// unrendered text, and that is there. Without a *registry*, only files are.
pub(crate) fn uses(
    document: &Value,
    folder: Option<&Path>,
    came_in: &Path,
    registry: Option<&Registry<'_>>,
    runtime: Option<&Value>,
) -> Vec<(String, Followed)> {
    let mut out = Vec::new();
    for named in collect_use_refs(document) {
        if let Some(found) = follow_use(&named, folder, Some(came_in), registry, runtime) {
            out.push((named.1, found));
        }
    }
    for child in inline_children(document) {
        out.extend(uses(&child, folder, came_in, registry, runtime));
    }
    out
}

/// `core/cycle_check.py::inline_children`: the document in every `inline:`
/// child of *document* whose unrendered text parses as one.
fn inline_children(document: &Value) -> impl Iterator<Item = Value> {
    let texts = collect_use_inline(document).into_iter();
    texts.filter_map(|(_, text)| parse_inline(&text))
}

/// `core/cycle_check.py::names_the_users_file`: whether a library's document,
/// itself or in an `inline:` child, names a place where only a file of the user's
/// can be, though nothing may be there. That is a path to a file that isn't
/// there: the run looks for it where its user is, too, and has the same answer
/// for it as for one of the user's. It is also a library entry that is a link out
/// of the libraries, wherever that leads ([`Registry::leads_to_the_users`]). An
/// `orchestration:` is a path where it is surely one, and else the name of an
/// entry. *folder* is where the document's paths lead from, *came_in* the one it
/// came in.
pub(crate) fn names_the_users_file(
    document: &Value,
    folder: Option<&Path>,
    came_in: &Path,
    registry: Option<&Registry<'_>>,
) -> bool {
    let is_the_users = |(kind, value): &(Kind, String)| {
        // (What is there says itself whose it is: `Followed::outside`.)
        if value.contains("{{") || find_on_disk(*kind, value, folder, Some(came_in)).is_some() {
            return false;
        }
        match kind {
            Kind::Path => true,
            Kind::Orchestration if is_surely_a_path(value) => true,
            _ => registry.is_some_and(|registry| registry.leads_to_the_users(value, came_in)),
        }
    };
    collect_use_refs(document).iter().any(is_the_users)
        || inline_children(document)
            .any(|child| names_the_users_file(&child, folder, came_in, registry))
}

/// `core/library_ref.py::RefProblem`: a `use: ref:` that a run couldn't follow.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefProblem {
    pub reference: String,
    pub message: String,
    /// Whether the run goes on without it, by an `on_error` on the way there.
    pub is_absorbed: bool,
    /// Whether a repository has to be fetched for it first.
    pub needs_fetch: bool,
}

/// `core/library_ref.py::check_use_refs`: each `ref:` statically reachable from
/// *document* that a run couldn't follow -- one into a repository that would
/// have to be fetched first, with the command for it, and one that no library
/// has, in the words that its step would have. Left to the run are the text of an
/// `inline:` child, a name with a template in it, and a library document's link
/// to a file of the user's, which it may have to ask for. *entry*, *came_in* and
/// *runtime* as in [`iter_use_file_children`].
pub fn check_use_refs(
    document: &Value,
    entry: Option<Entry<'_>>,
    came_in: Option<&Path>,
    runtime: Option<&Value>,
) -> Result<Vec<RefProblem>, String> {
    let mut check = RefCheck {
        registry: Registry::from_runtime(runtime)?,
        runtime,
        visited: HashSet::new(),
        found: Vec::new(),
    };
    let (folder, came_in) = start(entry, came_in, runtime);
    check.visit(document, folder.as_deref(), came_in.as_deref(), false);
    Ok(check.found)
}

/// Those of [`check_use_refs`] that are in *document* itself and that no library
/// has. A repository that would have to be fetched first may have the rest.
pub fn missing_refs(
    document: &Value,
    came_in: Option<&Path>,
    runtime: Option<&Value>,
) -> Result<Vec<RefProblem>, String> {
    let mut check = RefCheck {
        registry: Registry::from_runtime(runtime)?,
        runtime,
        visited: HashSet::new(),
        found: Vec::new(),
    };
    for child in named_children(document, false) {
        if child.kind() == Kind::Ref {
            check.is_there(&child, came_in);
        }
    }
    check.found.retain(|problem| !problem.needs_fetch);
    Ok(check.found)
}

struct RefCheck<'a> {
    registry: Registry<'a>,
    runtime: Option<&'a Value>,
    /// The file, the folder it came in and whether the way there is absorbed.
    visited: HashSet<(PathBuf, Option<PathBuf>, bool)>,
    found: Vec<RefProblem>,
}

impl RefCheck<'_> {
    /// Each sentence once. It is only absorbed if it is everywhere.
    fn report(&mut self, problem: RefProblem) {
        let known = self.found.iter_mut();
        match known.into_iter().find(|it| it.message == problem.message) {
            Some(known) => known.is_absorbed &= problem.is_absorbed,
            None => self.found.push(problem),
        }
    }

    fn is_there(&mut self, child: &NamedChild, came_in: Option<&Path>) -> bool {
        let value = &child.value;
        if value.contains("{{") {
            return false;
        }
        match self.registry.resolve(value) {
            Ok(Some(_)) => return true,
            Err(message) => self.report(RefProblem {
                reference: value.clone(),
                message,
                is_absorbed: false,
                needs_fetch: true,
            }),
            Ok(None) => {
                let is_the_users =
                    came_in.is_some_and(|root| self.registry.leads_to_the_users(value, root));
                if !is_the_users {
                    let message =
                        ref_not_found_message(&child.name, value, &self.registry, came_in);
                    self.report(RefProblem {
                        reference: value.clone(),
                        message,
                        is_absorbed: child.tolerant,
                        needs_fetch: false,
                    });
                }
            }
        }
        false
    }

    fn visit(
        &mut self,
        document: &Value,
        folder: Option<&Path>,
        came_in: Option<&Path>,
        is_absorbed: bool,
    ) {
        for child in named_children(document, is_absorbed) {
            if child.kind() == Kind::Ref && !self.is_there(&child, came_in) {
                continue;
            }
            let named = (child.kind(), child.value);
            let registry = Some(&self.registry);
            let Some(next) = follow_use(&named, folder, came_in, registry, self.runtime) else {
                continue;
            };
            let (path, came_in) = (next.file.path, next.came_in);
            let visit = (path.clone(), came_in.clone(), child.tolerant);
            if self.visited.insert(visit) {
                let document = load_child(&next.file.named);
                self.visit(&document, path.parent(), came_in.as_deref(), child.tolerant);
            }
        }
    }
}

/// A `use` effect that names a document ([`uses_that_must_resolve`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NamedUse {
    /// The effect's own name, or `use`.
    pub name: String,
    /// Which field names the document: `ref`, `path` or `orchestration`.
    pub field: &'static str,
    pub value: String,
}

/// `core/cycle_check.py::uses_that_must_resolve`: every `use` effect of
/// *document*, or of an `inline:` child in it, that fails the run when the
/// document it names isn't there -- not one whose failure an `on_error` on the
/// way down to it absorbs, nor one whose name still has a Mustache tag in it.
pub fn uses_that_must_resolve(document: &Value) -> Vec<NamedUse> {
    let mut out = Vec::new();
    let effects = dict_get(document, "effects").filter(|effects| is_truthy(effects));
    let effects = effects.or_else(|| dict_get(document, "steps"));
    for effects in [effects, dict_get(document, "finally")] {
        walk_uses_that_must_resolve(effects, &mut out);
    }
    out
}

fn walk_uses_that_must_resolve(effects: Option<&Value>, out: &mut Vec<NamedUse>) {
    let Some(Value::List(effects)) = effects else {
        return;
    };
    for effect in effects {
        let Some(dict) = effect.as_dict() else {
            continue;
        };
        let text = |field| trimmed_str_field(dict, field);
        let effect_type = text("type").unwrap_or_default().to_lowercase();
        let on_error = text("on_error").unwrap_or_default().to_lowercase();
        if absorbs(&effect_type, &on_error) {
            continue;
        }
        if effect_type != "use" {
            let own = dict_get(effect, "effects").filter(|effects| is_truthy(effects));
            walk_uses_that_must_resolve(own.or_else(|| dict_get(effect, "steps")), out);
            for field in ["then", "else", "body", "finally"] {
                walk_uses_that_must_resolve(dict_get(effect, field), out);
            }
        } else if let Some(inline) = text("inline") {
            let child = parse_inline(inline);
            out.extend(child.iter().flat_map(uses_that_must_resolve));
        } else {
            let named = ["ref", "path", "orchestration"]
                .into_iter()
                .find_map(|field| Some((field, text(field)?)));
            if let Some((field, value)) = named.filter(|(_, value)| !value.contains("{{")) {
                out.push(NamedUse {
                    name: text("name").unwrap_or("use").to_string(),
                    field,
                    value: value.to_string(),
                });
            }
        }
    }
}

/// Every `use` child statically
/// reachable from *document* -- the root excluded, each visited once
/// ([`Seen`]) -- ported from
/// `core/cycle_check.py::iter_use_children` in full, *path:*/
/// `orchestration:` and `inline:` children alike.
///
/// Per document, every path/`orchestration:` child is visited first
/// (depth-first, each fully explored before the next), then every
/// inline child -- Python's own `visit`'s two separate loops, in that
/// order. An inline child has no directory of its own: a nested
/// `path:`/`orchestration:` reference inside one resolves against the
/// *enclosing* document's own directory, never a directory of the inline
/// child's own.
///
/// *entry*, *came_in* and *runtime* as in [`iter_use_file_children`].
/// *into_entries* false: not what a library entry uses in turn.
pub fn iter_use_children(
    document: &Value,
    entry: Option<Entry<'_>>,
    came_in: Option<&Path>,
    runtime: Option<&Value>,
    into_entries: bool,
) -> Vec<Child> {
    let walk = Walk {
        registry: &Registry::from_runtime(runtime).ok(),
        runtime,
        inline: true,
        into_entries,
    };
    walk.reached(document, entry, came_in).children
}

/// The [`iter_use_children`] of the user's own document at *entry_path*, not
/// into what a library entry uses in turn, and what isn't found.
pub fn reached_by(document: &Value, entry_path: &Path, runtime: Option<&Value>) -> Reached {
    let walk = Walk {
        registry: &Registry::from_runtime(runtime).ok(),
        runtime,
        inline: true,
        into_entries: false,
    };
    walk.reached(document, Some(Entry::File(entry_path)), None)
}

/// The up-front refusal walk's own composed check (issue #448,
/// item U4(a)): the first child that is a file or a library entry, in walk
/// order, whose own freshly-compiled `Program` is
/// itself unsupported against *supported* -- `None` if every child
/// compiles and passes, or if there is none
/// at all. A child is compiled with the project that a run gives it; one that
/// fails to *compile* at all (a structural error, never a capability refusal)
/// is skipped here, not surfaced as a refusal -- the real
/// per-child runtime check, which actually loads and runs the child,
/// is still the one that reports a real compile failure when a run
/// reaches it for real.
pub fn first_refused_child(
    document: &Value,
    entry: Option<Entry<'_>>,
    came_in: Option<&Path>,
    runtime: Option<&Value>,
    decomposition_enabled: bool,
    supported: &electricity_bytecode::Supported<'_>,
) -> Option<String> {
    let mut refused = refused_children(
        document,
        entry,
        came_in,
        runtime,
        decomposition_enabled,
        supported,
    );
    let (child, refusals) = refused.next()?;
    let refusal = refusals.first()?;
    Some(electricity_bytecode::format_refused_child(
        &child.label,
        refusal,
    ))
}

/// Every child that [`first_refused_child`] can name, in the same order, each
/// with all that it is refused for: for a program that tells what a run would
/// refuse, rather than runs it (#1223).
pub fn refused_children<'a>(
    document: &Value,
    entry: Option<Entry<'_>>,
    came_in: Option<&Path>,
    runtime: Option<&'a Value>,
    decomposition_enabled: bool,
    supported: &'a electricity_bytecode::Supported<'a>,
) -> impl Iterator<Item = (Child, Vec<electricity_bytecode::Refusal>)> + 'a {
    let children = iter_use_file_children(document, entry, came_in, runtime);
    children.into_iter().filter_map(move |child| {
        let document_dir = child.path.as_deref()?.parent()?.to_path_buf();
        let around = child.came_in.as_deref().filter(|_| !child.is_entry);
        let origin = crate::DocumentOrigin::File {
            confinement_root: child_confinement_root(&document_dir, runtime, around),
            document_dir,
        };
        let program = crate::compile::compile_document(&child.document, &origin).ok()?;
        let refusals =
            electricity_bytecode::all_unsupported(&program, decomposition_enabled, supported);
        (!refusals.is_empty()).then_some((child, refusals))
    })
}

/// The allowlist check's own composed walk (issue #448,
/// item U4(b)): *document*'s own top-level denials
/// ([`electricity_config::orchestration_denials`], `(false, true)`,
/// unchanged M0 behaviour), followed by every reachable `use` child's
/// own denials (`skip_templated: true, include_document_adapter:
/// false`), each prefixed `"use child {label}: "` -- `cli/
/// allowlist.py::check_allowlist` in full, now that
/// `electricity-compiler` (unlike `electricity-config`, which cannot
/// depend back on this crate) can walk children itself. Children are
/// walked at all only when *enabled_adapters* or *enabled_tools* is
/// `Some` -- a wholly default-open config has nothing to find either
/// way, so the walk (and every child file read it implies) is skipped
/// outright, matching Python's own early return.
pub fn allowlist_denials(
    document: &Value,
    entry: Option<Entry<'_>>,
    came_in: Option<&Path>,
    runtime: Option<&Value>,
    enabled_adapters: Option<&[String]>,
    enabled_tools: Option<&[String]>,
) -> Vec<String> {
    let mut errors = electricity_config::orchestration_denials(
        document,
        enabled_adapters,
        enabled_tools,
        false,
        true,
    );
    if enabled_adapters.is_none() && enabled_tools.is_none() {
        return errors;
    }
    for child in iter_use_children(document, entry, came_in, runtime, true) {
        errors.extend(
            electricity_config::orchestration_denials(
                &child.document,
                enabled_adapters,
                enabled_tools,
                true,
                false,
            )
            .into_iter()
            .map(|denial| format!("use child {}: {denial}", child.label)),
        );
    }
    errors
}

#[cfg(test)]
mod tests {
    use super::{
        allowlist_denials, first_refused_child, iter_use_children, iter_use_file_children,
        reached_by, refused_children,
    };
    use crate::document_text::Entry;
    use electricity_bytecode::Supported;
    use electricity_platform::run_place::RunPlace;
    use electricity_platform::test_support::{whole, with_slashes};
    use electricity_value::{Dict, Value};
    use std::fs;
    use std::path::{Path, PathBuf};

    fn supported_with_use_only() -> Supported<'static> {
        Supported {
            use_: true,
            ..Supported::m0(&["json"])
        }
    }

    fn use_effect(name: &str, path: &str) -> Value {
        let mut dict = Dict::new();
        dict.insert(
            Value::Str("type".to_string()),
            Value::Str("use".to_string()),
        );
        dict.insert(Value::Str("name".to_string()), Value::Str(name.to_string()));
        dict.insert(Value::Str("path".to_string()), Value::Str(path.to_string()));
        Value::Dict(dict)
    }

    fn use_effect_with_ref(name: &str, ref_value: &str, path: &str) -> Value {
        let mut dict = Dict::new();
        dict.insert(
            Value::Str("type".to_string()),
            Value::Str("use".to_string()),
        );
        dict.insert(Value::Str("name".to_string()), Value::Str(name.to_string()));
        dict.insert(
            Value::Str("ref".to_string()),
            Value::Str(ref_value.to_string()),
        );
        dict.insert(Value::Str("path".to_string()), Value::Str(path.to_string()));
        Value::Dict(dict)
    }

    fn inline_use_effect(name: &str, inline: &str) -> Value {
        let mut dict = Dict::new();
        dict.insert(
            Value::Str("type".to_string()),
            Value::Str("use".to_string()),
        );
        dict.insert(Value::Str("name".to_string()), Value::Str(name.to_string()));
        dict.insert(
            Value::Str("inline".to_string()),
            Value::Str(inline.to_string()),
        );
        Value::Dict(dict)
    }

    fn doc_with_effects(effects: Vec<Value>) -> Value {
        let mut dict = Dict::new();
        dict.insert(Value::Str("effects".to_string()), Value::List(effects));
        Value::Dict(dict)
    }

    fn tmp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "electricity-use-children-test-{tag}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn no_use_effects_finds_nothing() {
        let document = doc_with_effects(vec![]);
        assert_eq!(iter_use_file_children(&document, None, None, None), vec![]);
    }

    #[test]
    fn a_single_literal_path_child_is_found_and_loaded() {
        let dir = tmp_dir("single");
        fs::write(dir.join("a.yaml"), "effects: []\n").unwrap();
        let entry = dir.join("root.yaml");
        let document = doc_with_effects(vec![use_effect("sub", "a.yaml")]);

        let children = iter_use_file_children(&document, Some(Entry::File(&entry)), None, None);
        assert_eq!(children.len(), 1);
        assert!(children[0].label.ends_with("a.yaml"));
        assert_eq!(
            &children[0].document,
            &Value::Dict({
                let mut d = Dict::new();
                d.insert(Value::Str("effects".to_string()), Value::List(vec![]));
                d
            })
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_path_is_made_absolute_as_python_does() {
        for (named, expected) in [
            ("./shelf//a.yml", "/x/y/shelf/a.yml"),
            ("shelf/./sub/../a.yml", "/x/y/shelf/sub/../a.yml"),
            ("../a.yml", "/x/y/../a.yml"),
            (&whole("/z/./sub/..//a.yml"), "/z/sub/../a.yml"),
        ] {
            let path = super::seen_from(Path::new(&whole("/x/./y")), Path::new(named));
            // (As text: two paths are equal whether there is a `.` in one or not.)
            let expected = with_slashes(&whole(expected));
            assert_eq!(with_slashes(path.to_str().unwrap()), expected, "{named}");
        }
    }

    /// As `cof` shows it.
    #[test]
    fn a_child_keeps_the_name_that_it_is_opened_by() {
        let dir = tmp_dir("named");
        fs::create_dir_all(dir.join("sub")).unwrap();
        fs::write(dir.join("a.yaml"), "effects: []\n").unwrap();
        let entry = dir.join("root.yaml");
        let document = doc_with_effects(vec![use_effect("a", "./sub/../a.yaml")]);
        let children = iter_use_file_children(&document, Some(Entry::File(&entry)), None, None);
        let named = children[0].named.as_ref().unwrap();
        let shown = with_slashes(&named.display().to_string());
        assert!(shown.ends_with("/sub/../a.yaml"), "{shown}");
        assert!(!children[0].label.contains(".."), "{}", children[0].label);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_chain_of_literal_children_is_followed_to_every_leaf() {
        let dir = tmp_dir("chain");
        fs::write(
            dir.join("a.yaml"),
            "effects:\n  - type: use\n    name: s\n    path: b.yaml\n",
        )
        .unwrap();
        fs::write(dir.join("b.yaml"), "effects: []\n").unwrap();
        let entry = dir.join("root.yaml");
        let document = doc_with_effects(vec![use_effect("sub", "a.yaml")]);

        let children = iter_use_file_children(&document, Some(Entry::File(&entry)), None, None);
        assert_eq!(children.len(), 2);
        assert!(children[0].label.ends_with("a.yaml"));
        assert!(children[1].label.ends_with("b.yaml"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_inline_use_contributes_no_literal_path_child() {
        let mut inline_effect = Dict::new();
        inline_effect.insert(
            Value::Str("type".to_string()),
            Value::Str("use".to_string()),
        );
        inline_effect.insert(
            Value::Str("inline".to_string()),
            Value::Str("effects: []".to_string()),
        );
        let document = doc_with_effects(vec![Value::Dict(inline_effect)]);
        assert_eq!(iter_use_file_children(&document, None, None, None), vec![]);
    }

    #[test]
    fn a_cycle_through_literal_children_terminates_instead_of_looping() {
        let dir = tmp_dir("cycle");
        fs::write(
            dir.join("a.yaml"),
            "effects:\n  - type: use\n    name: s\n    path: b.yaml\n",
        )
        .unwrap();
        fs::write(
            dir.join("b.yaml"),
            "effects:\n  - type: use\n    name: s\n    path: a.yaml\n",
        )
        .unwrap();
        let entry = dir.join("root.yaml");
        let document = doc_with_effects(vec![use_effect("sub", "a.yaml")]);

        let children = iter_use_file_children(&document, Some(Entry::File(&entry)), None, None);
        assert_eq!(children.len(), 2, "a.yaml and b.yaml, each exactly once");
        let _ = fs::remove_dir_all(&dir);
    }

    /// `core/cycle_check.py::collect_use_refs`: a non-blank `ref:` goes before
    /// a `path:` on the same effect, whether it leads anywhere or not.
    #[test]
    fn a_ref_goes_before_a_path_on_the_same_effect() {
        let dir = tmp_dir("ref-priority");
        fs::write(dir.join("a.yaml"), "effects: []\n").unwrap();
        let entry = dir.join("root.yaml");
        let labels = |name| {
            let document = doc_with_effects(vec![use_effect_with_ref("sub", name, "a.yaml")]);
            let children =
                iter_use_children(&document, Some(Entry::File(&entry)), None, None, true);
            let labels = children.into_iter().map(|child| child.label);
            labels.collect::<Vec<_>>()
        };
        assert_eq!(labels("library:thing"), Vec::<String>::new());
        let critique = crate::bundled::root().join("utilities/critique.yml");
        let found = labels("utilities/critique");
        assert_eq!(found.iter().map(Path::new).collect::<Vec<_>>(), [critique]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn iter_use_children_includes_an_inline_child_parsing_as_a_mapping() {
        let document = doc_with_effects(vec![inline_use_effect("sub", "effects: []")]);
        let children = iter_use_children(&document, None, None, None, true);
        assert_eq!(children.len(), 1);
        assert_eq!(children[0].label, "inline 'sub'");
        assert_eq!(
            children[0].document,
            Value::Dict({
                let mut d = Dict::new();
                d.insert(Value::Str("effects".to_string()), Value::List(vec![]));
                d
            })
        );
    }

    #[test]
    fn iter_use_children_skips_an_inline_child_whose_text_is_not_a_mapping() {
        let document = doc_with_effects(vec![inline_use_effect("sub", "- 1\n- 2\n")]);
        assert_eq!(iter_use_children(&document, None, None, None, true), vec![]);
    }

    #[test]
    fn iter_use_children_names_an_unnamed_inline_child_use() {
        let mut inline_effect = Dict::new();
        inline_effect.insert(
            Value::Str("type".to_string()),
            Value::Str("use".to_string()),
        );
        inline_effect.insert(
            Value::Str("inline".to_string()),
            Value::Str("effects: []".to_string()),
        );
        let document = doc_with_effects(vec![Value::Dict(inline_effect)]);
        let children = iter_use_children(&document, None, None, None, true);
        assert_eq!(children.len(), 1);
        assert_eq!(children[0].label, "inline 'use'");
    }

    #[test]
    fn iter_use_children_dedupes_two_inline_children_with_identical_text() {
        let document = doc_with_effects(vec![
            inline_use_effect("a", "effects: []"),
            inline_use_effect("b", "effects: []"),
        ]);
        let children = iter_use_children(&document, None, None, None, true);
        assert_eq!(children.len(), 1, "identical inline text is visited once");
    }

    #[test]
    fn the_same_inline_text_in_another_folder_is_another_child() {
        let dir = tmp_dir("inline-folders");
        let part = "effects: [{type: use, inline: \"effects: [{type: use, path: helper.yaml}]\"}]";
        for folder in ["a", "b"] {
            fs::create_dir_all(dir.join(folder)).unwrap();
            fs::write(dir.join(folder).join("part.yaml"), part).unwrap();
            fs::write(dir.join(folder).join("helper.yaml"), "effects: []").unwrap();
        }
        let document = doc_with_effects(vec![
            use_effect("a", "a/part.yaml"),
            use_effect("b", "b/part.yaml"),
        ]);
        let children = iter_use_children(
            &document,
            Some(Entry::File(&dir.join("root.yaml"))),
            None,
            None,
            true,
        );
        let label = |child: &super::Child| with_slashes(&child.label);
        let labels: Vec<_> = children.iter().map(label).collect();
        assert!(labels.iter().any(|label| label.ends_with("a/helper.yaml")));
        assert!(
            labels.iter().any(|label| label.ends_with("b/helper.yaml")),
            "{labels:?}"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_nested_path_reference_inside_an_inline_child_resolves_against_the_enclosing_directory() {
        // An inline child has no directory of its own -- a `path:`
        // reference nested inside one resolves against the *enclosing*
        // document's own directory (`core/cycle_check.py::
        // iter_use_children`'s own `visit(child, parent_dir)`, never a
        // directory of the inline child's own).
        let dir = tmp_dir("inline-nested-path");
        fs::write(dir.join("nested.yaml"), "effects: []\n").unwrap();
        let entry = dir.join("root.yaml");
        let document = doc_with_effects(vec![inline_use_effect(
            "sub",
            "effects:\n  - type: use\n    name: inner\n    path: nested.yaml\n",
        )]);

        let children = iter_use_children(&document, Some(Entry::File(&entry)), None, None, true);
        assert_eq!(children.len(), 2);
        assert_eq!(children[0].label, "inline 'sub'");
        assert!(children[1].label.ends_with("nested.yaml"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_run_that_starts_elsewhere_finds_what_is_there_last_and_tells_what_is_not() {
        let dir = crate::prompt_files::document_path(&tmp_dir("elsewhere"));
        for folder in ["flows/lib", "lib", "shelf"] {
            fs::create_dir_all(dir.join(folder)).unwrap();
        }
        let nested = "effects: [{type: use, name: deep, path: gone.yaml}]\n";
        for (file, text) in [
            ("flows/lib/child.yaml", nested),
            ("here.yaml", "effects: []\n"),
            ("lib/child.yaml", "effects: []\n"),
            ("shelf/entry.yml", nested),
        ] {
            fs::write(dir.join(file), text).unwrap();
        }
        let bundled = crate::bundled::root().join("learn/hello.yml");
        let document = doc_with_effects(vec![
            use_effect("a", "lib/child.yaml"),
            use_effect("b", "here.yaml"),
            use_effect("c", "{{input.which}}"),
            use_effect_with_ref("d", "no-such-entry", "here.yaml"),
            use_effect_with_ref("e", "shelf:entry", ""),
            use_effect("f", bundled.to_str().unwrap()),
        ]);
        let runtime = "library: {sources: [{type: folder, path: ./shelf}]}";
        let runtime = electricity_yaml::load_yaml(runtime).unwrap();
        let entry_path = dir.join("flows/root.yaml");
        let find = || reached_by(&document, &entry_path, Some(&runtime));
        assert!(find().not_found.contains("shelf:entry"));
        let place = RunPlace {
            working_dir: dir.clone(),
            home: None,
            variables: Default::default(),
        };
        let guard = place.enter();
        let reached = find();
        drop(guard);
        let children = reached.children.iter();
        let found: Vec<_> = children
            .map(|child| {
                let path = child.named.as_ref().unwrap();
                let path = path.strip_prefix(&dir).unwrap_or(path);
                let path = with_slashes(&path.display().to_string());
                (child.name.as_str(), path, child.is_entry)
            })
            .collect();
        let bundled_path = with_slashes(&bundled.display().to_string());
        assert_eq!(
            found,
            [
                ("lib/child.yaml", "flows/lib/child.yaml".to_string(), false),
                ("here.yaml", "here.yaml".to_string(), false),
                ("shelf:entry", "shelf/entry.yml".to_string(), true),
                (bundled.to_str().unwrap(), bundled_path, false),
            ]
        );
        // Not what the entry names: that is a part of it.
        let not_found: Vec<_> = reached.not_found.into_iter().collect();
        assert_eq!(not_found, ["gone.yaml", "no-such-entry", "{{input.which}}"]);
        let _ = fs::remove_dir_all(&dir);
    }

    /// How its user got to that folder is no concern of the library's.
    #[cfg(unix)]
    #[test]
    fn a_library_finds_its_own_file_from_a_working_directory_behind_a_link() {
        let dir = crate::prompt_files::document_path(&tmp_dir("behind-a-link"));
        let library = dir.join("project/lib");
        fs::create_dir_all(&library).unwrap();
        fs::write(library.join("part.yml"), "effects: []").unwrap();
        std::os::unix::fs::symlink("project", dir.join("link")).unwrap();
        let place = RunPlace {
            working_dir: dir.join("link"),
            home: None,
            variables: Default::default(),
        };
        let _elsewhere = place.enter();
        let found = super::find_file("lib/part.yml", None, Some(&library)).unwrap();
        assert!(crate::prompt_files::leads_into(&found, &library));
        assert_eq!(found, library.join("part.yml"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn what_no_run_here_could_read_is_told_and_what_shows_in_it_is_still_walked() {
        let dir = crate::prompt_files::document_path(&tmp_dir("not-read"));
        let toon = "effects[1]{type,name,path}:\n  use,c,evil.yml\n";
        let too_deep = "[".repeat(3000);
        let twice = "effects: []\neffects: [{type: use, name: s, path: seen.yml}]\n";
        let files: [(&str, &[u8]); 7] = [
            ("child.toon", toon.as_bytes()),
            ("latin.yml", b"effects: [] # \xe9"),
            ("broken.yml", b"effects: [\n"),
            ("deep.yml", too_deep.as_bytes()),
            ("twice.yml", twice.as_bytes()),
            ("seen.yml", b"effects: []"),
            ("shelf/entry.yml", b"- 1"),
        ];
        fs::create_dir_all(dir.join("shelf")).unwrap();
        for (file, text) in files {
            fs::write(dir.join(file), text).unwrap();
        }
        let names = [
            "child.toon",
            "latin.yml",
            "broken.yml",
            "deep.yml",
            "twice.yml",
        ];
        let mut effects: Vec<_> = names.iter().map(|name| use_effect("a", name)).collect();
        effects.push(use_effect("a", "seen.yml"));
        effects.push(use_effect_with_ref("e", "shelf:entry", ""));
        effects.push(inline_use_effect("plan", "{{{prime.x.value}}}"));
        let document = doc_with_effects(effects);
        let shelf = dir.join("shelf").display().to_string();
        let runtime = format!("library: {{sources: [{{type: folder, path: '{shelf}'}}]}}");
        let runtime = electricity_yaml::load_yaml(&runtime).unwrap();
        let entry_path = dir.join("root.yaml");
        let reached = || reached_by(&document, &entry_path, Some(&runtime));
        let found = reached();
        let not_read = found.not_read.iter().map(|it| it.name.as_str());
        let mut expected = names.to_vec();
        expected.extend(["shelf:entry", "inline 'plan'"]);
        expected.sort_unstable();
        assert_eq!(not_read.collect::<Vec<_>>(), expected);
        assert!(found.not_read.iter().all(|it| it.digest.is_some()));
        let is_seen = |child: &super::Child| child.label.ends_with("seen.yml");
        assert!(found.children.iter().any(is_seen));
        // Another content is another one.
        fs::write(dir.join("child.toon"), format!("{toon}\n")).unwrap();
        let changed = reached().not_read;
        assert_eq!(found.not_read.difference(&changed).count(), 1);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let file = dir.join("child.toon");
            fs::set_permissions(&file, fs::Permissions::from_mode(0o000)).unwrap();
            // (Nothing is closed to root.)
            if fs::read(&file).is_err() {
                let is_it = |it: &super::NotRead| it.name == "child.toon" && it.digest.is_none();
                assert!(reached().not_read.iter().any(is_it));
            }
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn path_children_are_walked_depth_first_before_any_inline_child() {
        let dir = tmp_dir("order");
        fs::write(dir.join("a.yaml"), "effects: []\n").unwrap();
        let entry = dir.join("root.yaml");
        let document = doc_with_effects(vec![
            use_effect("path_child", "a.yaml"),
            inline_use_effect("inline_child", "effects: []"),
        ]);

        let children = iter_use_children(&document, Some(Entry::File(&entry)), None, None, true);
        assert_eq!(children.len(), 2);
        assert!(children[0].label.ends_with("a.yaml"));
        assert_eq!(children[1].label, "inline 'inline_child'");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn allowlist_denials_skips_the_child_walk_entirely_when_both_lists_are_default_open() {
        let document = doc_with_effects(vec![inline_use_effect(
            "sub",
            "effects:\n  - type: tool\n    name: run_it\n    provider: shell\n",
        )]);
        assert_eq!(
            allowlist_denials(&document, None, None, None, None, None),
            Vec::<String>::new()
        );
    }

    #[test]
    fn allowlist_denials_finds_an_inline_childs_own_disallowed_tool() {
        let document = doc_with_effects(vec![inline_use_effect(
            "sub",
            "effects:\n  - type: tool\n    name: run_it\n    provider: shell\n",
        )]);
        let enabled_tools = vec!["json".to_string()];
        let denials = allowlist_denials(&document, None, None, None, None, Some(&enabled_tools));
        assert_eq!(denials.len(), 1);
        assert!(denials[0].starts_with("use child inline 'sub': "));
        assert!(denials[0].contains("tool 'shell'"));
    }

    #[test]
    fn first_refused_child_names_the_child_the_walk_finds() {
        let dir = tmp_dir("first-refused");
        fs::write(
            dir.join("child.yaml"),
            "effects:\n  - type: tool\n    name: run_it\n    provider: shell\n    params: {command: 'echo hi'}\n",
        )
        .unwrap();
        let entry = dir.join("root.yaml");
        let document = doc_with_effects(vec![use_effect("child", "child.yaml")]);

        let refusal = first_refused_child(
            &document,
            Some(Entry::File(&entry)),
            None,
            None,
            false,
            &supported_with_use_only(),
        )
        .expect("the child's own shell tool must be refused");
        assert!(refusal.contains("child.yaml"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn refused_children_has_each_child_with_all_that_it_is_refused_for() {
        let dir = tmp_dir("all-refused");
        let tool = |name: &str, provider: &str| {
            format!("{{type: tool, name: {name}, provider: {provider}, params: {{}}}}")
        };
        let write = |name: &str, effects: &[String]| {
            let text = format!("effects: [{}]\n", effects.join(", "));
            fs::write(dir.join(name), text).unwrap();
        };
        let two = [
            tool("a", "shell"),
            tool("fine", "json"),
            tool("b", "pdf_extract"),
        ];
        write("two.yaml", &two);
        write("fine.yaml", &[tool("a", "json")]);
        write("one.yaml", &[tool("c", "shell")]);
        let entry = dir.join("root.yaml");
        let names = ["two.yaml", "fine.yaml", "one.yaml"];
        let document = doc_with_effects(names.map(|name| use_effect("child", name)).to_vec());
        let supported = supported_with_use_only();
        let entry = Some(Entry::File(&entry));
        let found = refused_children(&document, entry, None, None, false, &supported);
        let found: Vec<(String, Vec<String>)> = found
            .map(|(child, refusals)| {
                let paths = refusals.iter().map(|refusal| refusal.path.to_string());
                (child.name, paths.collect())
            })
            .collect();
        let is = |name: &str, paths: &[&str]| {
            let paths = paths.iter().map(|path| path.to_string());
            (name.to_string(), paths.collect::<Vec<_>>())
        };
        let expected = [
            is("two.yaml", &["prime.a", "prime.b"]),
            is("one.yaml", &["prime.c"]),
        ];
        assert_eq!(found, expected);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn first_refused_child_is_none_when_every_child_is_supported() {
        let dir = tmp_dir("no-refusal");
        fs::write(dir.join("child.yaml"), "effects: []\n").unwrap();
        let entry = dir.join("root.yaml");
        let document = doc_with_effects(vec![use_effect("child", "child.yaml")]);

        assert_eq!(
            first_refused_child(
                &document,
                Some(Entry::File(&entry)),
                None,
                None,
                false,
                &supported_with_use_only()
            ),
            None
        );
        let _ = fs::remove_dir_all(&dir);
    }
}
