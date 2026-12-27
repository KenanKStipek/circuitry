//! Every literal
//! `use:` child statically reachable from a document (issue #448, item U4) -- ported from
//! `core/cycle_check.py::iter_use_children`. Two walks, both built on
//! [`collect_use_paths`]/[`collect_use_inline`]:
//!
//! - [`iter_use_path_children`]: path/`orchestration:` children only
//!   (no `inline:`), the one both the up-front refusal walk and this
//!   module's own tests use when only a *file* child can matter --
//!   the refusal walk compiles each child the same way the parent was
//!   compiled, and an `inline:` child's final content doesn't exist
//!   until its own Mustache tags render, so there is nothing for it to
//!   check statically either way.
//! - [`iter_use_children`]: the full walk, `inline:` children
//!   included, for the allowlist check (`cli/allowlist.py::
//!   check_allowlist`'s own `iter_use_children` port) -- an inline
//!   child's provider/adapter *names* are already present in its
//!   unrendered text (only a Mustache *value* like `{{input.tool}}`
//!   isn't yet; [`electricity_config::orchestration_denials`]'s own
//!   `skip_templated` leaves exactly that case unjudged here, same as
//!   Circuitry).
//!
//! [`first_refused_child`] and [`allowlist_denials`] are the two
//! composed checks `electricity` (lib)'s own run wiring calls; wiring
//! either into a real run's own per-`use`-child runtime check (as
//! opposed to this up-front, literal-children-only prediction) is a
//! separate job (`electricity/docs/spec/vm-lanes.md`'s own
//! `exec/use_.rs` row).
//!
//! A non-blank `ref:` on the same effect takes priority over `path:`/
//! `orchestration:`, exactly as `core/cycle_check.py::
//! collect_use_refs`'s own `elif` chain does -- but, unlike Circuitry,
//! contributes no child at all: a compiled document never carries
//! `ref:` (DESIGN.md §4 rejects it at compile time), and this walk
//! runs over *raw*, uncompiled documents, so resolving one here would
//! mean porting the library registry lookup that `core/cycle_check.py::
//! follow_use` does for `ref:` -- out of scope for a
//! static prediction the real per-child runtime check still has the
//! final word over.
//!
//! [`crate::cycles::detect_cycles`] walks the same children with the
//! helpers here. Every walk starts in the document's own folder, links
//! followed, as a run does, and finds what each `use` leads to with
//! [`follow_use`]; a child is read the way the run reads it, and
//! an unreadable or unparseable one counts as an empty document (`{}`),
//! never a hard error.

use crate::library;
use crate::prompt_files::{document_path, leads_into};
use electricity_platform::paths::{is_whole, stays_here};
use electricity_value::pycompat::py_strip;
use electricity_value::{Dict, Value};
use std::collections::{BTreeSet, HashSet};
use std::fs;
use std::path::{Component, Path, PathBuf};

fn dict_get<'a>(document: &'a Value, key: &str) -> Option<&'a Value> {
    document.as_dict()?.get(&Value::Str(key.to_string()))
}

fn is_truthy(value: &Value) -> bool {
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
fn walk_effects<'a>(effects: &'a Value, out: &mut Vec<&'a Dict>) {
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

fn trimmed_str_field<'a>(effect: &'a Dict, field: &str) -> Option<&'a str> {
    effect
        .get(&Value::Str(field.to_string()))
        .and_then(Value::as_str)
        .map(py_strip)
        .filter(|s| !s.is_empty())
}

/// Every literal `path:`/`orchestration:` value named by a `use`
/// effect anywhere in *document* -- `core/cycle_check.py::
/// collect_use_refs`'s own `elif` chain: a non-blank `ref:` takes
/// priority over `path:`/`orchestration:` on the same effect and, since
/// this walk never resolves one (this module's own doc comment),
/// contributes no child at all rather than falling through to `path:`.
pub(crate) fn collect_use_paths(document: &Value) -> Vec<String> {
    use_effect_dicts(document)
        .into_iter()
        .filter_map(|effect| {
            if trimmed_str_field(effect, "ref").is_some() {
                return None;
            }
            trimmed_str_field(effect, "path")
                .or_else(|| trimmed_str_field(effect, "orchestration"))
                .map(str::to_string)
        })
        .collect()
}

/// Every `ref:` value named by a `use` effect anywhere in *document*.
fn collect_use_refs(document: &Value) -> impl Iterator<Item = String> {
    let effects = use_effect_dicts(document).into_iter();
    effects.filter_map(|effect| trimmed_str_field(effect, "ref").map(str::to_string))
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
    /// What tells documents apart: the same file under another suffix can say
    /// something else.
    fn format(&self) -> String {
        format_of(&self.named)
    }
}

/// The suffix of *named*, which says what format a document is in.
fn format_of(named: &Path) -> String {
    let suffix = named.extension().unwrap_or_default();
    suffix.to_string_lossy().to_lowercase()
}

/// Resolves a `path:`/`orchestration:` value: absolute path, then the
/// working directory, then the parent document's own directory --
/// `core/use.py::resolve_filesystem_use_path`, without the library lookup
/// that `core/cycle_check.py::follow_use` falls back to (DESIGN.md §4:
/// electricity never resolves a library reference). A library's document
/// (*came_in*: the folder it came in) finds what it brought along ahead of
/// all that, whatever the working directory happens to hold.
pub(crate) fn resolve_reference(
    value: &str,
    parent_dir: Option<&Path>,
    came_in: Option<&Path>,
) -> Option<Found> {
    resolve_reference_from(None, value, parent_dir, came_in)
}

/// [`resolve_reference`] for a run in *working_dir*; `None` is this process's
/// own.
fn resolve_reference_from(
    working_dir: Option<&Path>,
    value: &str,
    parent_dir: Option<&Path>,
    came_in: Option<&Path>,
) -> Option<Found> {
    let named = own_file(value, parent_dir, came_in).or_else(|| {
        let candidate = python_path(value);
        if came_in.is_some_and(|root| !stays_here(&candidate, root)) {
            return None;
        }
        let relative = parent_dir.map(|dir| dir.join(&candidate));
        let here = match working_dir {
            Some(dir) => dir.join(candidate),
            None => candidate,
        };
        std::iter::once(here)
            .chain(relative)
            .find(|candidate| candidate.is_file())
    })?;
    Some(Found {
        path: document_path(&named),
        named: std::path::absolute(&named).unwrap_or(named),
    })
}

/// The file *value* names in the folder that a library's document came in
/// (*came_in*), seen from the document's own *dir*. Never one that the system
/// would take for something else than a file here, which is not even looked at.
pub fn own_file(value: &str, dir: Option<&Path>, came_in: Option<&Path>) -> Option<PathBuf> {
    let (own, came_in) = (dir?.join(python_path(value)), came_in?);
    let is_own = stays_here(Path::new(value), came_in) && own.is_file();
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
    /// Whether it is a library's document that the user's own one names,
    /// rather than a file that the document naming it brings along.
    pub(crate) is_entry: bool,
    /// Whether a library's document gets at one of the user's files by it.
    pub(crate) outside: bool,
}

/// `core/cycle_check.py::follow_use`: [`resolve_reference`], and what kind of
/// document is there. *came_in* is that of the document naming it, *runtime*
/// a config's own `runtime:` block.
pub(crate) fn follow_use(
    value: &str,
    folder: Option<&Path>,
    came_in: Option<&Path>,
    runtime: Option<&Value>,
) -> Option<Followed> {
    follow_use_from(None, value, folder, came_in, runtime)
}

/// [`follow_use`] for a run in *working_dir*; `None` is this process's own.
fn follow_use_from(
    working_dir: Option<&Path>,
    value: &str,
    folder: Option<&Path>,
    came_in: Option<&Path>,
    runtime: Option<&Value>,
) -> Option<Followed> {
    let file = resolve_reference_from(working_dir, value, folder, came_in)?;
    let outside = came_in.is_some_and(|root| !leads_into(&file.named, root));
    let is_entry = came_in.is_none() && library::is_cached(&file.path, runtime);
    let came_in = match is_entry {
        true => Some(library::library_root(&file.path, runtime)),
        false => came_in.map(Path::to_path_buf),
    };
    Some(Followed {
        file,
        came_in,
        is_entry,
        outside,
    })
}

/// The folder that a walk of the document at *entry_path* starts in, links
/// followed as a run does.
pub(crate) fn start_folder(entry_path: Option<&Path>) -> Option<PathBuf> {
    let entry = entry_path?;
    document_path(entry).parent().map(Path::to_path_buf)
}

/// Universal-newline text read, `None` for any IO/UTF-8 failure --
/// both "unreadable" to [`load_child`].
fn read_text_universal_newlines(path: &Path) -> Option<String> {
    let bytes = fs::read(path).ok()?;
    let text = String::from_utf8(bytes).ok()?;
    Some(text.replace("\r\n", "\n").replace('\r', "\n"))
}

/// Parses *path* the way the run does ([`crate::load_document`]), treating
/// any read/parse failure or a non-mapping root as an empty document. One the
/// run rejects is read as plain YAML, last value wins, so that a `use` cycle
/// can't hide behind a duplicate key -- `core/cycle_check.py::load_orch`.
pub(crate) fn load_child(path: &Path) -> Value {
    let empty = || Value::Dict(Dict::new());
    if let Ok(document) = crate::load_document(path) {
        return document;
    }
    let Some(text) = read_text_universal_newlines(path) else {
        return empty();
    };
    match electricity_yaml::load_yaml_last_key_wins(&text) {
        Ok(value @ Value::Dict(_)) => value,
        _ => empty(),
    }
}

/// `core/cycle_check.py::Child`: one document that another one uses.
#[derive(Debug, Clone, PartialEq)]
pub struct Child {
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
    /// Whether it is a library's document that the user's own one names.
    pub is_entry: bool,
    /// See [`Followed`].
    pub outside: bool,
}

/// `(label, child document)` for every literal `path:`/`orchestration:`
/// `use` child statically reachable from *document* -- the root
/// excluded, each document visited once ([`Seen`]) -- ported from
/// `core/cycle_check.py::iter_use_children`'s own path/orchestration
/// half.
///
/// *entry_path* is the root document's own path as given (`None` for a
/// document with no path of its own). *came_in* is the folder that
/// the root came in, for a library's document, and *runtime* a config's own
/// `runtime:` block, whose sources can keep a library cache of their own.
pub fn iter_use_path_children(
    document: &Value,
    entry_path: Option<&Path>,
    came_in: Option<&Path>,
    runtime: Option<&Value>,
) -> Vec<(String, Value)> {
    let walk = Walk {
        runtime,
        inline: false,
        into_entries: true,
        working_dir: None,
    };
    let reached = walk.reached(document, entry_path, came_in);
    let children = reached.children.into_iter();
    children
        .map(|child| (child.label, child.document))
        .collect()
}

/// What a walk has visited. The same file or text can lead to others from
/// another folder, and be another document under another format or as a
/// library's.
#[derive(PartialEq, Eq, Hash)]
enum Seen {
    File {
        path: PathBuf,
        format: String,
        came_in: Option<PathBuf>,
        is_entry: bool,
    },
    Text {
        text: String,
        folder: Option<PathBuf>,
        came_in: Option<PathBuf>,
    },
}

/// One walk of the `use` graph.
struct Walk<'a> {
    runtime: Option<&'a Value>,
    /// Whether an `inline:` child counts, and what it names.
    inline: bool,
    /// Whether to go on into what a library's document uses.
    into_entries: bool,
    /// Where the run is; `None` is this process's own working directory.
    working_dir: Option<&'a Path>,
}

/// What a walk finds, and what it doesn't.
#[derive(Debug, Default)]
pub struct Reached {
    pub children: Vec<Child>,
    /// What the documents name that isn't known before the run: a library
    /// entry (`ref:`), a path with a template in it, a file that isn't there.
    pub not_found: BTreeSet<String>,
}

impl Walk<'_> {
    fn reached(
        &self,
        document: &Value,
        entry_path: Option<&Path>,
        came_in: Option<&Path>,
    ) -> Reached {
        let root = entry_path.map(|path| Seen::File {
            path: document_path(path),
            format: format_of(path),
            came_in: came_in.map(PathBuf::from),
            is_entry: false,
        });
        let mut seen: HashSet<Seen> = root.into_iter().collect();
        let mut out = Reached::default();
        let folder = start_folder(entry_path);
        self.visit(document, folder.as_deref(), came_in, &mut seen, &mut out);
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
        out.not_found.extend(collect_use_refs(document));
        for value in collect_use_paths(document) {
            let found = follow_use_from(self.working_dir, &value, folder, came_in, self.runtime);
            let Some(found) = found else {
                out.not_found.insert(value);
                continue;
            };
            let is_new = seen.insert(Seen::File {
                path: found.file.path.clone(),
                format: found.file.format(),
                came_in: found.came_in.clone(),
                is_entry: found.is_entry,
            });
            if !is_new {
                continue;
            }
            let child = load_child(&found.file.named);
            let (folder, came_in) = (found.file.path.parent().map(PathBuf::from), found.came_in);
            out.children.push(Child {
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
                continue;
            };
            out.children.push(Child {
                label: format!("inline '{name}'"),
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
fn parse_inline(text: &str) -> Option<Value> {
    let text = electricity_yaml::clean_yaml_fences(text);
    match electricity_yaml::load_yaml_last_key_wins(&text) {
        Ok(child @ Value::Dict(_)) => Some(child),
        _ => None,
    }
}

/// `core/cycle_check.py::uses`, without a registry: `(value, file)` for each
/// file that the library document *document* in *folder* names by its path,
/// itself or in an `inline:` child's unrendered text. *came_in* is the folder
/// it came in.
pub(crate) fn own_files(
    document: &Value,
    folder: Option<&Path>,
    came_in: &Path,
) -> Vec<(String, Found)> {
    let mut out = Vec::new();
    for value in collect_use_paths(document) {
        if let Some(file) = resolve_reference(&value, folder, Some(came_in)) {
            out.push((value, file));
        }
    }
    for child in inline_children(document) {
        out.extend(own_files(&child, folder, came_in));
    }
    out
}

/// Every file that the library document *document* (at *path*) uses by its
/// path -- one it names ([`own_files`]), or that another such file does. Each
/// once, the root left out. What `cli/document_consent.py::approval_for` walks,
/// but for library entries.
pub(crate) fn iter_own_files(document: &Value, path: &Path, came_in: &Path) -> Vec<(Found, Value)> {
    let root = document_path(path);
    let mut seen = HashSet::from([root.clone()]);
    let mut out = Vec::new();
    visit_own_files(document, root.parent(), came_in, &mut seen, &mut out);
    out
}

fn visit_own_files(
    document: &Value,
    folder: Option<&Path>,
    came_in: &Path,
    seen: &mut HashSet<PathBuf>,
    out: &mut Vec<(Found, Value)>,
) {
    for (_, file) in own_files(document, folder, came_in) {
        if !seen.insert(file.path.clone()) {
            continue;
        }
        let child = load_child(&file.named);
        out.push((file.clone(), child.clone()));
        visit_own_files(&child, file.path.parent(), came_in, seen, out);
    }
}

/// `core/cycle_check.py::inline_children`: the document in every `inline:`
/// child of *document* whose unrendered text parses as one.
fn inline_children(document: &Value) -> impl Iterator<Item = Value> {
    let texts = collect_use_inline(document).into_iter();
    texts.filter_map(|(_, text)| parse_inline(&text))
}

/// The first library entry that *document*, or an `inline:` child of it, names
/// and that electricity doesn't look up, as it is written: a `ref:`, or an
/// `orchestration:` that is no file here. *folder* and *came_in* are where its
/// own paths lead from.
pub(crate) fn names_a_library_entry(
    document: &Value,
    folder: Option<&Path>,
    came_in: Option<&Path>,
) -> Option<String> {
    let entry = |effect: &Dict| {
        if let Some(value) = trimmed_str_field(effect, "ref") {
            return Some(format!("ref: {value}"));
        }
        let value = trimmed_str_field(effect, "orchestration")
            .filter(|_| trimmed_str_field(effect, "path").is_none())?;
        let is_file = resolve_reference(value, folder, came_in).is_some();
        (!is_file).then(|| format!("orchestration: {value}"))
    };
    use_effect_dicts(document)
        .into_iter()
        .find_map(entry)
        .or_else(|| {
            inline_children(document)
                .find_map(|child| names_a_library_entry(&child, folder, came_in))
        })
}

/// `core/cycle_check.py::names_a_missing_file`: whether a library's document
/// names a file by its path, itself or in an `inline:` child, that isn't there.
/// The run looks for it where its user is, too, and has the same answer for it
/// as for one of the user's. An `orchestration:` that is no file can be the name
/// of a library entry, unless it ends like a file's, is a whole path or has a
/// `..` in it. *folder* is where its paths lead from, *came_in* the one it came
/// in.
pub(crate) fn names_a_missing_file(
    document: &Value,
    folder: Option<&Path>,
    came_in: Option<&Path>,
) -> bool {
    let is_surely_a_path = |value: &str| {
        let path = Path::new(value);
        matches!(format_of(path).as_str(), "yml" | "yaml" | "json" | "toon")
            || is_whole(path)
            || path.components().any(|part| part == Component::ParentDir)
    };
    let is_missing = |effect: &Dict| {
        if trimmed_str_field(effect, "ref").is_some() {
            return false;
        }
        let value = trimmed_str_field(effect, "path").or_else(|| {
            trimmed_str_field(effect, "orchestration").filter(|value| is_surely_a_path(value))
        });
        value.is_some_and(|value| {
            !value.contains("{{") && resolve_reference(value, folder, came_in).is_none()
        })
    };
    use_effect_dicts(document).into_iter().any(is_missing)
        || inline_children(document).any(|child| names_a_missing_file(&child, folder, came_in))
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
        // `core/cycle_check.py::_ABSORBING_ON_ERROR`.
        let absorbs = match effect_type.as_str() {
            "use" | "dynamic" => matches!(on_error.as_str(), "skip" | "continue"),
            "loop" => matches!(on_error.as_str(), "break" | "continue"),
            _ => false,
        };
        if absorbs {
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
/// *entry_path*, *came_in* and *runtime* as in [`iter_use_path_children`].
/// *into_entries* false: not what a library's document uses in turn.
pub fn iter_use_children(
    document: &Value,
    entry_path: Option<&Path>,
    came_in: Option<&Path>,
    runtime: Option<&Value>,
    into_entries: bool,
) -> Vec<Child> {
    let walk = Walk {
        runtime,
        inline: true,
        into_entries,
        working_dir: None,
    };
    walk.reached(document, entry_path, came_in).children
}

/// [`iter_use_children`] of the user's own document at *entry_path*, for a run
/// that another program starts in *working_dir*, and what can't be found from
/// there.
pub fn reached_from(document: &Value, entry_path: &Path, working_dir: &Path) -> Reached {
    let walk = Walk {
        runtime: None,
        inline: true,
        into_entries: true,
        working_dir: Some(working_dir),
    };
    walk.reached(document, Some(entry_path), None)
}

/// The up-front refusal walk's own composed check (issue #448,
/// item U4(a)): the first literal path
/// child, in walk order, whose own freshly-compiled `Program` is
/// itself unsupported against *supported* -- `None` if every child
/// compiles and passes, or if *document* has no literal path children
/// at all. A child's own directory is reconstructed from its resolved
/// label for [`crate::DocumentOrigin::File`] (the same shape
/// [`crate::compile::compile_document`] needs); a child that fails to
/// *compile* at all (a structural error, never a capability refusal)
/// is skipped here, not surfaced as a refusal -- the real
/// per-child runtime check, which actually loads and runs the child,
/// is still the one that reports a real compile failure when a run
/// reaches it for real.
pub fn first_refused_child(
    document: &Value,
    entry_path: Option<&Path>,
    came_in: Option<&Path>,
    runtime: Option<&Value>,
    decomposition_enabled: bool,
    supported: &electricity_bytecode::Supported<'_>,
) -> Option<String> {
    for (label, child) in iter_use_path_children(document, entry_path, came_in, runtime) {
        let child_dir = Path::new(&label)
            .parent()
            .map(PathBuf::from)
            .unwrap_or_default();
        let origin = crate::DocumentOrigin::File {
            document_dir: child_dir.clone(),
            confinement_root: child_dir,
        };
        let Ok(program) = crate::compile::compile_document(&child, &origin) else {
            continue;
        };
        if let Some(refusal) =
            electricity_bytecode::first_unsupported(&program, decomposition_enabled, supported)
        {
            return Some(electricity_bytecode::format_refused_child(&label, &refusal));
        }
    }
    None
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
    entry_path: Option<&Path>,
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
    for child in iter_use_children(document, entry_path, came_in, runtime, true) {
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
        allowlist_denials, first_refused_child, iter_use_children, iter_use_path_children,
        reached_from,
    };
    use electricity_bytecode::Supported;
    use electricity_platform::test_support::with_slashes;
    use electricity_value::{Dict, Value};
    use std::fs;
    use std::path::PathBuf;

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
        assert_eq!(iter_use_path_children(&document, None, None, None), vec![]);
    }

    #[test]
    fn a_single_literal_path_child_is_found_and_loaded() {
        let dir = tmp_dir("single");
        fs::write(dir.join("a.yaml"), "effects: []\n").unwrap();
        let entry = dir.join("root.yaml");
        let document = doc_with_effects(vec![use_effect("sub", "a.yaml")]);

        let children = iter_use_path_children(&document, Some(&entry), None, None);
        assert_eq!(children.len(), 1);
        let (label, child) = &children[0];
        assert!(label.ends_with("a.yaml"));
        assert_eq!(
            child,
            &Value::Dict({
                let mut d = Dict::new();
                d.insert(Value::Str("effects".to_string()), Value::List(vec![]));
                d
            })
        );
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

        let children = iter_use_path_children(&document, Some(&entry), None, None);
        assert_eq!(children.len(), 2);
        assert!(children[0].0.ends_with("a.yaml"));
        assert!(children[1].0.ends_with("b.yaml"));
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
        assert_eq!(iter_use_path_children(&document, None, None, None), vec![]);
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

        let children = iter_use_path_children(&document, Some(&entry), None, None);
        assert_eq!(children.len(), 2, "a.yaml and b.yaml, each exactly once");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_non_blank_ref_contributes_no_child_even_with_a_path_also_set() {
        // `core/cycle_check.py::collect_use_refs`'s own `elif` chain: a
        // non-blank `ref:` takes priority over `path:` on the same
        // effect -- and, since this walk never resolves a `ref:` at all
        // (this module's own doc comment), the effect contributes no
        // child, not the `path:` child Python's own `elif` would also
        // never reach.
        let dir = tmp_dir("ref-priority");
        fs::write(dir.join("a.yaml"), "effects: []\n").unwrap();
        let entry = dir.join("root.yaml");
        let document =
            doc_with_effects(vec![use_effect_with_ref("sub", "library:thing", "a.yaml")]);

        assert_eq!(
            iter_use_path_children(&document, Some(&entry), None, None),
            vec![]
        );
        assert_eq!(
            iter_use_children(&document, Some(&entry), None, None, true),
            vec![]
        );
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
        let children = iter_use_children(&document, Some(&dir.join("root.yaml")), None, None, true);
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

        let children = iter_use_children(&document, Some(&entry), None, None, true);
        assert_eq!(children.len(), 2);
        assert_eq!(children[0].label, "inline 'sub'");
        assert!(children[1].label.ends_with("nested.yaml"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_run_that_starts_elsewhere_finds_what_is_there_first_and_tells_what_is_not() {
        let dir = tmp_dir("reached-from");
        fs::create_dir_all(dir.join("flows/lib")).unwrap();
        fs::create_dir_all(dir.join("lib")).unwrap();
        fs::write(dir.join("flows/lib/child.yaml"), "effects: []\n").unwrap();
        fs::write(dir.join("flows/beside.yaml"), "effects: []\n").unwrap();
        let nested = "effects: [{type: use, name: deep, path: gone.yaml}]\n";
        fs::write(dir.join("lib/child.yaml"), nested).unwrap();
        let document = doc_with_effects(vec![
            use_effect("a", "lib/child.yaml"),
            use_effect("b", "beside.yaml"),
            use_effect("c", "{{input.which}}"),
            use_effect_with_ref("d", "review-loop", "beside.yaml"),
        ]);
        let reached = reached_from(&document, &dir.join("flows/root.yaml"), &dir);
        let labels = reached.children.iter();
        let labels: Vec<_> = labels.map(|child| with_slashes(&child.label)).collect();
        assert_eq!(labels.len(), 2, "{labels:?}");
        assert!(!labels[0].ends_with("flows/lib/child.yaml"), "{labels:?}");
        assert!(labels[1].ends_with("flows/beside.yaml"), "{labels:?}");
        let not_found: Vec<_> = reached.not_found.into_iter().collect();
        assert_eq!(not_found, ["gone.yaml", "review-loop", "{{input.which}}"]);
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

        let children = iter_use_children(&document, Some(&entry), None, None, true);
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
            Some(&entry),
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
    fn first_refused_child_is_none_when_every_child_is_supported() {
        let dir = tmp_dir("no-refusal");
        fs::write(dir.join("child.yaml"), "effects: []\n").unwrap();
        let entry = dir.join("root.yaml");
        let document = doc_with_effects(vec![use_effect("child", "child.yaml")]);

        assert_eq!(
            first_refused_child(
                &document,
                Some(&entry),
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
