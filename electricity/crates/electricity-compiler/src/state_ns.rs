//! Ports `core/state_ns.py` -- the root-namespace contract for
//! orchestration state. Checks a by-reference `{from: <path>}` leaf's
//! path, a loop `each.in` path, and a `mode: cel` expression's
//! `state.<key>` paths (via [`electricity_cel::state_paths`]) against
//! the enclosing loops' bindings, plus the bare-`{{name}}` reference
//! check against a document's declared `interface.inputs` names.
//!
//! `validate_cel_syntax` here is `core/cel_eval.py`'s own function of
//! the same name, not `core/state_ns.py`'s (Python re-exports it via
//! `core/compiler.py`'s own `from .cel_eval import validate_cel_syntax`
//! import) -- kept in this module since every call site in this crate
//! is itself a `state_ns`-flavored check (`_compile_expect`/
//! `_compile_conditional`/`_compile_loop` always pair it with
//! `validate_cel_expr` immediately beside it in `core/compiler.py`).

use crate::CompileError;
use crate::compose::{effects_or_steps, finally_list};
use crate::finding::{Code, Correction, StateName};
use electricity_value::{Dict, Value};
use regex::Regex;
use std::collections::BTreeSet;
use std::ops::Range;
use std::sync::LazyLock;

/// `core/state_ns.py`'s `NAMESPACES` -- the only legal root namespaces.
pub(crate) const NAMESPACES: [&str; 3] = ["input", "prime", "runtime"];

fn is_namespace(root: &str) -> bool {
    NAMESPACES.contains(&root)
}

/// `core/state_ns.py::migrate_legacy_state`'s own `input`-namespace
/// rule, applied to *inline* (the CLI's own `-e` entries, already
/// JSON-sniffed and string-restored -- `pipeline::cli_input_namespace`'s
/// own input): an `input` key, if present, wins outright -- every other
/// key in *inline* is ignored, and the returned namespace is that
/// key's own value if it is a dict, or empty otherwise (Python's
/// `if INPUT_NS in state: return state` followed by
/// `cli/runtime_shim.py::run`'s own `if not isinstance(input_ns, dict):
/// input_ns = {}`). Otherwise every key that is neither a namespace
/// name (`NAMESPACES`) nor `_`-prefixed is lifted into the returned
/// namespace -- a key named `prime`/`runtime`, or `_`-prefixed, is
/// never lifted and so can never satisfy a declared `interface.inputs`
/// entry of the same name via `-e` (`core/state_ns.py`'s own
/// `key not in NAMESPACES and not key.startswith("_")`).
pub fn migrate_legacy_input_namespace(
    inline: &indexmap::IndexMap<String, Value>,
) -> indexmap::IndexMap<String, Value> {
    let state = migrate_legacy_state(inline.clone());
    match state.get("input") {
        Some(Value::Dict(dict)) => dict
            .iter()
            .filter_map(|(k, v)| match k {
                Value::Str(s) => Some((s.clone(), v.clone())),
                _ => None,
            })
            .collect(),
        _ => indexmap::IndexMap::new(),
    }
}

/// `core/state_ns.py::migrate_legacy_state`, in full -- the whole root,
/// not just [`migrate_legacy_input_namespace`]'s own `input`-only
/// projection of it (PR #441: a root key `-e`
/// supplies that is itself a namespace name (`prime`/`runtime`) or
/// `_`-prefixed must survive at the root, not be silently dropped just
/// because it was never going to be lifted under `input`).
///
/// *inline* already present under its own `input` key wins outright and
/// is returned completely untouched, same other keys included --
/// Python's own `if INPUT_NS in state: return state` returns the *whole*
/// dict, not just its `input` entry, so `-e input={...} -e extra=2`
/// keeps `extra` at the root exactly as `-e extra=2` alone would lift
/// it there if `input` were absent. Otherwise, every key that is
/// neither a namespace name nor `_`-prefixed is popped off the root (in
/// its own original order) and reinserted, in that same order, under a
/// fresh `input` key appended at the very end -- Python's own
/// `state.pop(key)` loop followed by `state[INPUT_NS] = input_ns`; a
/// namespace-named or `_`-prefixed key is left exactly where it already
/// was, never lifted, never reordered.
pub fn migrate_legacy_state(
    inline: indexmap::IndexMap<String, Value>,
) -> indexmap::IndexMap<String, Value> {
    if inline.contains_key("input") {
        return inline;
    }
    let mut state = indexmap::IndexMap::new();
    let mut input_ns: Dict = Dict::new();
    for (key, value) in inline {
        if is_namespace(&key) || key.starts_with('_') {
            state.insert(key, value);
        } else {
            input_ns.insert(Value::Str(key), value);
        }
    }
    state.insert("input".to_string(), Value::Dict(input_ns));
    state
}

/// The part of *path* that decides what it is rooted at: `items`, or
/// `state.items`.
fn first_name(path: &str) -> String {
    let (root, rest) = split_first_segment(path);
    match split_first_segment(rest).0 {
        name if root == "state" && !name.is_empty() => format!("{root}.{name}"),
        _ => root.to_string(),
    }
}

/// Hard-errors unless a by-reference `{from: <path>}` leaf has a legal
/// root: rooted at `input.`/`prime.`/`runtime.`, or a binding of an
/// enclosing loop (`each.as`, `iter`). Ports
/// `core/state_ns.py::validate_reference_path`.
pub(crate) fn validate_reference_path(
    path: &str,
    label: &str,
    effect_path: &str,
    loop_names: &BTreeSet<String>,
) -> Result<(), CompileError> {
    let where_ = format!("{label} at '{effect_path}'");
    if path.is_empty() {
        return Err(CompileError::new(
            Code::UnknownStatePath,
            "",
            format!("{where_}: '{{from: ...}}' needs a non-empty path."),
        ));
    }
    let (root, rest) = split_first_segment(path);
    if is_namespace(root) || loop_names.contains(root) {
        return Ok(());
    }
    if root == "state" {
        let rest_root = split_first_segment(rest).0;
        if is_namespace(rest_root) {
            return Err(CompileError::new(
                Code::UnknownStatePath,
                "",
                format!(
                    "{where_}: 'state.' is a CEL-only binding; outside CEL, paths are \
                 root-relative. Write '{rest}' instead of '{path}'."
                ),
            )
            .with_fix(Correction::Replace(rest.to_string())));
        }
    }
    let bindings = loop_bindings_desc(loop_names);
    Err(CompileError::new(
        Code::UnknownStatePath,
        "",
        format!(
            "{where_}: '{path}' is not rooted at a state namespace or an enclosing \
         loop binding (loop bindings in scope: {bindings}). Write \
         'input.{path}' for caller-supplied values or 'prime.<effect>.value' \
         for effect outputs."
        ),
    )
    .with_fix(Correction::StateName(StateName {
        written: first_name(path),
        roots: BTreeSet::new(),
        loop_names: loop_names.clone(),
    })))
}

/// Hard-errors unless a loop `each.in` path is rooted at a namespace.
/// Ports `core/state_ns.py::validate_each_in_path`.
pub(crate) fn validate_each_in_path(
    path: &str,
    effect_path: &str,
    loop_names: &BTreeSet<String>,
) -> Result<(), CompileError> {
    let (root, rest) = split_first_segment(path);
    if is_namespace(root) || loop_names.contains(root) {
        return Ok(());
    }
    if root == "state" {
        let rest_root = split_first_segment(rest).0;
        if is_namespace(rest_root) {
            return Err(CompileError::new(
                Code::UnknownStatePath,
                "",
                format!(
                    "Loop each.in at '{effect_path}': 'state.' is a CEL-only \
                 binding; outside CEL, paths are root-relative. \
                 Write '{rest}' instead of '{path}'."
                ),
            )
            .with_fix(Correction::Replace(rest.to_string())));
        }
        let suffix = if rest.is_empty() { "<key>" } else { rest };
        return Err(CompileError::new(
            Code::UnknownStatePath,
            "",
            format!(
                "Loop each.in at '{effect_path}': '{path}' is not rooted at a \
             state namespace. Write 'input.{suffix}' for caller-supplied \
             values or 'prime.{suffix}' for effect outputs."
            ),
        )
        .with_fix(Correction::StateName(StateName {
            written: first_name(path),
            roots: BTreeSet::new(),
            loop_names: loop_names.clone(),
        })));
    }
    let bindings = loop_bindings_desc(loop_names);
    if path.is_empty() {
        return Err(CompileError::new(
            Code::UnknownStatePath,
            "",
            format!(
                "Loop each.in at '{effect_path}' must be a dot path rooted at \
             'input.', 'prime.', or 'runtime.' (e.g. 'input.items'), or an \
             enclosing loop binding (loop bindings in scope: {bindings})."
            ),
        ));
    }
    Err(CompileError::new(
        Code::UnknownStatePath,
        "",
        format!(
            "Loop each.in at '{effect_path}': bare key '{path}' is not rooted \
         at a state namespace or an enclosing loop binding (loop bindings \
         in scope: {bindings}). Write 'input.{path}' for caller-supplied \
         values or 'prime.{path}' for effect outputs."
        ),
    )
    .with_fix(Correction::StateName(StateName {
        written: first_name(path),
        roots: BTreeSet::new(),
        loop_names: loop_names.clone(),
    })))
}

/// `path.partition(".")` -- the first dot-separated segment, and
/// everything after the first `.` (empty if there is none).
fn split_first_segment(path: &str) -> (&str, &str) {
    match path.split_once('.') {
        Some((root, rest)) => (root, rest),
        None => (path, ""),
    }
}

fn loop_bindings_desc(loop_names: &BTreeSet<String>) -> String {
    if loop_names.is_empty() {
        "none here".to_string()
    } else {
        loop_names.iter().cloned().collect::<Vec<_>>().join(", ")
    }
}

/// Hard-errors on `state.<key>` where `<key>` is not a namespace, taken
/// off the CEL parse tree -- a quoted `'state.topic'` is a string
/// literal, not a violation. An expression that does not parse is left
/// alone here (`core/cel_eval.py::validate_cel_syntax` reports that
/// separately, with the parser's own message). Ports
/// `core/state_ns.py::validate_cel_expr`.
/// CEL's own type names -- always legal bare, in every expression.
pub(crate) const TYPE_NAMES: [&str; 10] = [
    "bool",
    "bytes",
    "double",
    "int",
    "list",
    "map",
    "null_type",
    "string",
    "type",
    "uint",
];

/// Display order for a `roots` set in the "is not defined" message
/// ("'state', 'value' and 'meta' are the only roots", never
/// alphabetical).
const ROOT_ORDER: [&str; 3] = ["state", "value", "meta"];

fn format_roots(roots: &BTreeSet<String>) -> String {
    let quoted: Vec<String> = ROOT_ORDER
        .iter()
        .filter(|root| roots.contains(**root))
        .map(|root| format!("'{root}'"))
        .collect();
    match quoted.len() {
        1 => format!("{} is the only root", quoted[0]),
        _ => format!(
            "{} and {} are the only roots",
            quoted[..quoted.len() - 1].join(", "),
            quoted[quoted.len() - 1]
        ),
    }
}

/// Hard-errors on `state.<key>` where `<key>` is not a namespace, or on
/// a bare (free) name CEL cannot resolve. Ports
/// `core/state_ns.py::validate_cel_expr`.
///
/// `roots` is every bare name this CEL site itself binds -- `state`
/// everywhere, plus `value` and `meta` for `expect:`. Beyond those,
/// CEL's own type names and a macro variable (inside its own macro's
/// body) are always legal bare; every other free name is a hard error,
/// naming the first such name in source order.
pub(crate) fn validate_cel_expr(
    expr: &str,
    effect_path: &str,
    extra_names: &BTreeSet<String>,
    roots: &BTreeSet<String>,
) -> Result<(), CompileError> {
    let Ok((paths, names)) = electricity_cel::state_paths_and_free_identifiers(expr) else {
        return Ok(());
    };
    for path in paths {
        let key = path.split('.').nth(1).unwrap_or("");
        if !is_namespace(key) && !extra_names.contains(key) {
            let extra_desc = loop_bindings_suffix(extra_names);
            return Err(CompileError::new(
                Code::UnknownStatePath,
                "",
                format!(
                    "CEL expression at '{effect_path}': 'state.{key}' does not \
                 name a state namespace ('state' binds to the state root). \
                 Write 'state.input.{key}' for caller-supplied values or \
                 'state.prime.{key}' for effect outputs.{extra_desc}"
                ),
            )
            .with_fix(Correction::StateName(StateName {
                written: format!("state.{key}"),
                roots: roots.clone(),
                loop_names: extra_names.clone(),
            })));
        }
    }

    // An over-long expression is left to validate_cel_syntax's own
    // length error, the same way a parse failure is left alone above:
    // free_identifiers has no length cap of its own (matching
    // state_paths), so without this an expression that happens to
    // contain a bare name would report that instead of being too long.
    if expr.chars().count() > electricity_cel::MAX_EXPR_LENGTH {
        return Ok(());
    }
    for name in names {
        if roots.contains(&name) || TYPE_NAMES.contains(&name.as_str()) {
            continue;
        }
        if extra_names.contains(&name) {
            return Err(CompileError::new(
                Code::UnknownStatePath,
                "",
                format!(
                    "CEL expression at '{effect_path}': '{name}' is a loop binding: \
                 in CEL, write 'state.{name}'."
                ),
            )
            .with_fix(Correction::StateName(StateName {
                written: name.clone(),
                roots: roots.clone(),
                loop_names: extra_names.clone(),
            })));
        }
        if is_namespace(&name) {
            return Err(CompileError::new(
                Code::UnknownStatePath,
                "",
                format!(
                    "CEL expression at '{effect_path}': '{name}' is a state namespace: \
                 in CEL, write 'state.{name}'."
                ),
            )
            .with_fix(Correction::StateName(StateName {
                written: name.clone(),
                roots: roots.clone(),
                loop_names: extra_names.clone(),
            })));
        }
        let extra_desc = loop_bindings_suffix(extra_names);
        return Err(CompileError::new(
            Code::UnknownStatePath,
            "",
            format!(
                "CEL expression at '{effect_path}': '{name}' is not defined ({}). \
             Write 'state.input.{name}' for caller-supplied values or \
             'state.prime.{name}' for effect outputs.{extra_desc}",
                format_roots(roots)
            ),
        )
        .with_fix(Correction::StateName(StateName {
            written: name.clone(),
            roots: roots.clone(),
            loop_names: extra_names.clone(),
        })));
    }
    Ok(())
}

fn loop_bindings_suffix(extra_names: &BTreeSet<String>) -> String {
    if extra_names.is_empty() {
        String::new()
    } else {
        format!(
            " Names bound by an enclosing loop here: {}.",
            extra_names.iter().cloned().collect::<Vec<_>>().join(", ")
        )
    }
}

/// Compile-time check for a single `mode: cel` expression -- ports
/// `core/cel_eval.py::validate_cel_syntax` (re-exported, not redefined,
/// by `core/compiler.py`), wrapping
/// [`electricity_cel::validate_syntax`]'s bare error with this crate's
/// own `effect_path`/`effect_name`/`label` addressing context, exactly
/// the way Python's version does.
pub(crate) fn validate_cel_syntax(
    expr: &str,
    effect_path: &str,
    effect_name: Option<&str>,
    label: &str,
) -> Result<(), CompileError> {
    let mut where_ = format!("{label} at '{effect_path}'");
    if let Some(name) = effect_name {
        if !name.is_empty() {
            where_ = format!("{where_} (effect '{name}')");
        }
    }
    match electricity_cel::validate_syntax(expr) {
        Ok(()) => Ok(()),
        Err(err) if err.is_parse_error() => Err(CompileError::new(
            Code::CelSyntax,
            "",
            format!(
                "{where_}: {err} Expression: {}",
                Value::Str(expr.to_string()).py_repr()
            ),
        )),
        Err(err) => Err(CompileError::new(
            Code::CelSyntax,
            "",
            format!("{where_}: {err}"),
        )),
    }
}

/// The input names a document declares in its `interface.inputs`.
/// Ports `core/state_ns.py::declared_input_names`.
pub(crate) fn declared_input_names(document: &Value) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    let Some(interface) = document
        .as_dict()
        .and_then(|d| d.get(&Value::Str("interface".to_string())))
        .and_then(Value::as_dict)
    else {
        return names;
    };
    let Some(inputs) = interface
        .get(&Value::Str("inputs".to_string()))
        .and_then(Value::as_dict)
    else {
        return names;
    };
    for key in inputs.keys() {
        if let Value::Str(s) = key {
            names.insert(s.clone());
        }
    }
    names
}

/// Mustache tag keys: `{{name}}`, `{{{name}}}`, `{{&name}}`, and the
/// section forms `{{#name}}`/`{{^name}}`/`{{/name}}`. Comments and
/// partials never match because `!`/`>` are in neither character class.
fn mustache_tag_regex() -> &'static regex::Regex {
    use std::sync::OnceLock;
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    RE.get_or_init(|| {
        regex::Regex::new(r"\{\{\{?\s*[#^/&]?\s*([A-Za-z0-9_.\-]+)\s*\}?\}\}").unwrap()
    })
}

/// Hard-errors on bare `{{name}}` refs to this document's declared
/// inputs. A name also shadowed by an effect in scope is not flagged:
/// under the bare-sibling-reference rule, that name no longer reaches
/// the declared input at all (#778). Ports
/// `core/state_ns.py::validate_bare_input_refs`.
pub(crate) fn validate_bare_input_refs(document: &Value) -> Result<(), CompileError> {
    let declared = declared_input_names(document);
    if declared.is_empty() {
        return Ok(());
    }
    let root_scope = root_effect_names(document);
    let (effects, finally) = (effects_or_steps(document), finally_list(document));
    let no_loop = BTreeSet::new();
    walk_bare_refs(effects, &declared, "effects", &root_scope, &no_loop)?;
    walk_bare_refs(finally, &declared, "finally", &root_scope, &no_loop)
}

/// The names right under `prime` in the document's state.
pub(crate) fn root_effect_names(document: &Value) -> BTreeSet<String> {
    let mut names = effect_names(effects_or_steps(document));
    names.extend(effect_names(finally_list(document)));
    names
}

/// The names a bare reference's own runtime fallback would shadow a
/// declared input with: every named effect dict in *effects*, plus --
/// because it writes straight into the enclosing namespace instead of
/// its own -- the names inside an unnamed `if`'s own `then`/`else` or
/// an unnamed loop's own `body`, at any depth through further unnamed
/// `if`/loop nesting. A named `if`/loop owns its own node, so its
/// children stay out of this set. Ports `core/state_ns.py::_effect_names`
/// (`core/dynamic.py::_region_effect_names`'s own rule).
fn effect_names(effects: &[Value]) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    for effect in effects {
        let Some(dict) = effect.as_dict() else {
            continue;
        };
        if let Some(Value::Str(name)) = dict.get(&Value::Str("name".to_string())) {
            names.insert(name.clone());
            continue;
        }
        let effect_type = dict.get(&Value::Str("type".to_string()));
        match effect_type {
            Some(Value::Str(t)) if t == "conditional" || t == "if" => {
                for field in ["then", "else"] {
                    let children = dict.get(&Value::Str(field.to_string()));
                    if let Some(Value::List(children)) = children {
                        names.extend(effect_names(children));
                    }
                }
            }
            Some(Value::Str(t)) if t == "loop" => {
                if let Some(Value::List(children)) = dict.get(&Value::Str("body".to_string())) {
                    names.extend(effect_names(children));
                }
            }
            _ => {}
        }
    }
    names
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

const CHILD_LISTS: [&str; 6] = ["effects", "steps", "body", "then", "else", "finally"];

fn walk_bare_refs(
    effects: &[Value],
    declared: &BTreeSet<String>,
    container_path: &str,
    names_in_scope: &BTreeSet<String>,
    loop_names: &BTreeSet<String>,
) -> Result<(), CompileError> {
    for (idx, effect) in effects.iter().enumerate() {
        let Some(dict) = effect.as_dict() else {
            continue;
        };
        let effect_path = format!("{container_path}[{idx}]");
        let inner_loop_names = loop_names | &own_loop_names(dict);
        for (field, text) in iter_template_strings(dict) {
            check_bare_refs(
                &text,
                declared,
                names_in_scope,
                &inner_loop_names,
                &format!("{effect_path}.{field}"),
            )?;
        }
        // A nested dynamic/reflector's own body and `finally:` share one
        // scope -- union them once so either child list sees the
        // other's names, not just its own (matches
        // `core/state_ns.py::_walk_bare_refs`).
        let own_effects = match dict.get(&Value::Str("effects".to_string())) {
            Some(Value::List(items)) => items.as_slice(),
            _ => match dict.get(&Value::Str("steps".to_string())) {
                Some(Value::List(items)) => items.as_slice(),
                _ => &[],
            },
        };
        let own_finally = match dict.get(&Value::Str("finally".to_string())) {
            Some(Value::List(items)) => items.as_slice(),
            _ => &[],
        };
        let own_children: BTreeSet<String> = effect_names(own_effects)
            .into_iter()
            .chain(effect_names(own_finally))
            .collect();
        let mut child_scope = names_in_scope.clone();
        child_scope.extend(own_children);
        for field in CHILD_LISTS {
            if let Some(Value::List(children)) = dict.get(&Value::Str(field.to_string())) {
                walk_bare_refs(
                    children,
                    declared,
                    &format!("{effect_path}.{field}"),
                    &child_scope,
                    &inner_loop_names,
                )?;
            }
        }
    }
    Ok(())
}

/// What *effect* binds for its body, if it is a loop.
fn own_loop_names(effect: &electricity_value::Dict) -> BTreeSet<String> {
    let field = |name: &str| effect.get(&Value::Str(name.to_string()));
    let mut names = BTreeSet::new();
    if let Some(each) = field("each").and_then(Value::as_dict) {
        names.insert(
            each.get(&Value::Str("as".to_string()))
                .filter(|name| is_truthy(name))
                .map_or_else(|| "item".to_string(), Value::py_str),
        );
    }
    if !names.is_empty() || field("while").is_some() {
        names.insert("iter".to_string());
    }
    names
}

/// Every (field-label, text) pair the runtime Mustache-renders -- ports
/// `core/state_ns.py::_iter_template_strings`.
pub(crate) fn iter_template_strings(effect: &electricity_value::Dict) -> Vec<(String, String)> {
    let mut found = Vec::new();
    for field in ["template", "prompt", "inline", "params_json"] {
        if let Some(Value::Str(s)) = effect.get(&Value::Str(field.to_string())) {
            found.push((field.to_string(), s.clone()));
        }
    }
    if let Some(Value::List(messages)) = effect.get(&Value::Str("messages".to_string())) {
        for (i, message) in messages.iter().enumerate() {
            if let Some(Value::Str(content)) = message
                .as_dict()
                .and_then(|d| d.get(&Value::Str("content".to_string())))
            {
                found.push((format!("messages[{i}].content"), content.clone()));
            }
        }
    }
    for field in ["inputs", "params"] {
        if let Some(value) = effect.get(&Value::Str(field.to_string())) {
            found.extend(nested_strings(value, field));
        }
    }
    for field in ["while", "if"] {
        let Some(condition) = effect
            .get(&Value::Str(field.to_string()))
            .and_then(Value::as_dict)
        else {
            continue;
        };
        for key in ["template", "question", "state", "criteria"] {
            if let Some(value) = condition.get(&Value::Str(key.to_string())) {
                found.extend(nested_strings(value, &format!("{field}.{key}")));
            }
        }
    }
    found
}

pub(crate) fn nested_strings(value: &Value, prefix: &str) -> Vec<(String, String)> {
    match value {
        Value::Str(s) => vec![(prefix.to_string(), s.clone())],
        Value::Dict(d) => d
            .iter()
            .flat_map(|(key, child)| {
                let key_str = match key {
                    Value::Str(s) => s.clone(),
                    other => other.py_str(),
                };
                nested_strings(child, &format!("{prefix}.{key_str}"))
            })
            .collect(),
        Value::List(items) => items
            .iter()
            .enumerate()
            .flat_map(|(i, child)| nested_strings(child, &format!("{prefix}[{i}]")))
            .collect(),
        _ => Vec::new(),
    }
}

/// Puts `input.` before the name of *tag*, if that is all there is to do: no
/// section's name (its end has it too), nothing inside of a section (whose
/// items may have it), no name that a loop around it binds too, and no other
/// tag with the same mistake.
fn bare_input_fix(
    text: &str,
    tag: Range<usize>,
    declared: &BTreeSet<String>,
    names_in_scope: &BTreeSet<String>,
    loop_names: &BTreeSet<String>,
) -> Option<Correction> {
    static SECTION: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\{\{\{?\s*[#^/=]").expect("static regex"));
    let is_bare = |other: &regex::Captures<'_>| {
        let root = split_first_segment(&other[1]).0.to_string();
        declared.contains(&root) && !names_in_scope.contains(&root) && !is_namespace(&root)
    };
    if loop_names.contains(split_first_segment(&text[tag.clone()]).0) {
        return None;
    }
    let mut tags = mustache_tag_regex().captures_iter(text);
    if SECTION.is_match(text) || tags.by_ref().filter(is_bare).count() != 1 {
        return None;
    }
    Some(Correction::BareInput(tag))
}

fn check_bare_refs(
    text: &str,
    declared: &BTreeSet<String>,
    names_in_scope: &BTreeSet<String>,
    loop_names: &BTreeSet<String>,
    location: &str,
) -> Result<(), CompileError> {
    let text: &str = &electricity_template::without_quotes(text, 'x');
    for capture in mustache_tag_regex().captures_iter(text) {
        let key = &capture[1];
        let root = key.split('.').next().unwrap_or(key);
        if is_namespace(root) {
            continue;
        }
        if names_in_scope.contains(root) {
            continue;
        }
        if declared.contains(root) {
            let name = capture.get(1).map_or(0..0, |name| name.range());
            let mistake = CompileError::new(
                Code::BareInput,
                location,
                format!(
                    "Template at '{location}': bare '{{{{{key}}}}}' refers to \
                 declared interface input '{root}'. Caller inputs live \
                 under the 'input' namespace; write \
                 '{{{{input.{key}}}}}'."
                ),
            );
            return Err(
                match bare_input_fix(text, name, declared, names_in_scope, loop_names) {
                    Some(fix) => mistake.with_fix(fix),
                    None => mistake,
                },
            );
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use electricity_value::Dict;

    fn names(items: &[&str]) -> BTreeSet<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    fn state_only() -> BTreeSet<String> {
        names(&["state"])
    }

    fn expect_roots() -> BTreeSet<String> {
        names(&["state", "value", "meta"])
    }

    #[test]
    fn reference_path_accepts_a_namespace_root() {
        assert!(validate_reference_path("input.x", "label", "p", &BTreeSet::new()).is_ok());
        assert!(validate_reference_path("prime.x.value", "label", "p", &BTreeSet::new()).is_ok());
    }

    #[test]
    fn reference_path_accepts_a_loop_binding() {
        assert!(validate_reference_path("item.name", "label", "p", &names(&["item"])).is_ok());
    }

    #[test]
    fn reference_path_rejects_empty() {
        let err = validate_reference_path("", "Use effect 'x' input 'y'", "p", &BTreeSet::new())
            .unwrap_err();
        assert_eq!(
            err.0,
            "Use effect 'x' input 'y' at 'p': '{from: ...}' needs a non-empty path."
        );
    }

    #[test]
    fn reference_path_rejects_state_prefixed() {
        let err =
            validate_reference_path("state.input.x", "label", "p", &BTreeSet::new()).unwrap_err();
        assert!(err.0.contains("'state.' is a CEL-only binding"));
        assert!(err.0.contains("Write 'input.x' instead of 'state.input.x'"));
    }

    #[test]
    fn reference_path_rejects_bare_key() {
        let err = validate_reference_path("items", "label", "p", &BTreeSet::new()).unwrap_err();
        assert!(err.0.contains("not rooted at a state namespace"));
        assert!(err.0.contains("none here"));
    }

    #[test]
    fn each_in_path_accepts_namespace_and_loop_binding() {
        assert!(validate_each_in_path("input.items", "p", &BTreeSet::new()).is_ok());
        assert!(validate_each_in_path("item.rows", "p", &names(&["item"])).is_ok());
    }

    #[test]
    fn each_in_path_rejects_state_prefixed() {
        let err = validate_each_in_path("state.input.x", "p", &BTreeSet::new()).unwrap_err();
        assert!(err.0.contains("'state.' is a CEL-only binding"));
    }

    #[test]
    fn each_in_path_rejects_bare_key() {
        let err = validate_each_in_path("items", "p", &BTreeSet::new()).unwrap_err();
        assert!(err.0.contains("bare key 'items'"));
    }

    #[test]
    fn each_in_path_rejects_empty() {
        let err = validate_each_in_path("", "p", &BTreeSet::new()).unwrap_err();
        assert!(err.0.contains("must be a dot path rooted at"));
    }

    #[test]
    fn cel_expr_accepts_namespace_paths() {
        assert!(
            validate_cel_expr("state.input.x == 1", "p", &BTreeSet::new(), &state_only()).is_ok()
        );
    }

    #[test]
    fn cel_expr_accepts_loop_binding() {
        assert!(
            validate_cel_expr("state.item.x == 1", "p", &names(&["item"]), &state_only()).is_ok()
        );
    }

    #[test]
    fn cel_expr_rejects_non_namespace_key() {
        let err = validate_cel_expr("state.bogus.x == 1", "p", &BTreeSet::new(), &state_only())
            .unwrap_err();
        assert!(
            err.0
                .contains("'state.bogus' does not name a state namespace")
        );
    }

    #[test]
    fn cel_expr_swallows_a_parse_failure() {
        assert!(validate_cel_expr("state.a ==", "p", &BTreeSet::new(), &state_only()).is_ok());
    }

    #[test]
    fn cel_expr_rejects_a_bare_loop_binding() {
        let err = validate_cel_expr(
            "unit.text == 'a'",
            "prime.effects[0].body[0]",
            &names(&["unit", "iter"]),
            &state_only(),
        )
        .unwrap_err();
        assert_eq!(
            err.0,
            "CEL expression at 'prime.effects[0].body[0]': 'unit' is a loop \
             binding: in CEL, write 'state.unit'."
        );
    }

    #[test]
    fn cel_expr_rejects_a_leading_dot_loop_binding() {
        // `.unit` (`cel`'s own absolute-scope form) is a bare name the
        // same as `unit` is -- `free_identifiers` strips the leading
        // dot before this check ever sees it (issue #657/#658).
        let err = validate_cel_expr(
            ".unit.text == 'a'",
            "prime.effects[0].body[0]",
            &names(&["unit", "iter"]),
            &state_only(),
        )
        .unwrap_err();
        assert_eq!(
            err.0,
            "CEL expression at 'prime.effects[0].body[0]': 'unit' is a loop \
             binding: in CEL, write 'state.unit'."
        );
    }

    #[test]
    fn cel_expr_rejects_a_bare_namespace() {
        let err = validate_cel_expr(
            "input.x == 1",
            "prime.effects[0]",
            &BTreeSet::new(),
            &state_only(),
        )
        .unwrap_err();
        assert_eq!(
            err.0,
            "CEL expression at 'prime.effects[0]': 'input' is a state namespace: \
             in CEL, write 'state.input'."
        );
    }

    #[test]
    fn cel_expr_rejects_an_undefined_bare_name() {
        let err = validate_cel_expr(
            "stat.input.x == 1",
            "prime.effects[0]",
            &BTreeSet::new(),
            &state_only(),
        )
        .unwrap_err();
        assert_eq!(
            err.0,
            "CEL expression at 'prime.effects[0]': 'stat' is not defined ('state' \
             is the only root). Write 'state.input.stat' for caller-supplied \
             values or 'state.prime.stat' for effect outputs."
        );
    }

    #[test]
    fn cel_expr_undefined_name_message_lists_loop_bindings_in_scope() {
        let err = validate_cel_expr(
            "stat == 1",
            "prime.effects[0]",
            &names(&["iter", "unit"]),
            &state_only(),
        )
        .unwrap_err();
        assert!(
            err.0
                .ends_with("Names bound by an enclosing loop here: iter, unit.")
        );
    }

    #[test]
    fn cel_expr_undefined_name_message_in_expect_lists_all_three_roots() {
        let err = validate_cel_expr(
            "stat == 1",
            "prime.effects[0]",
            &BTreeSet::new(),
            &expect_roots(),
        )
        .unwrap_err();
        assert!(
            err.0
                .contains("('state', 'value' and 'meta' are the only roots)")
        );
    }

    #[test]
    fn cel_expr_type_names_are_always_allowed_bare() {
        assert!(
            validate_cel_expr(
                "type(1) == int && bool(1) == true",
                "p",
                &BTreeSet::new(),
                &state_only(),
            )
            .is_ok()
        );
    }

    #[test]
    fn cel_expr_value_and_meta_allowed_only_with_the_expect_roots() {
        assert!(
            validate_cel_expr(
                "has(value.x) && meta.error == null",
                "prime.effects[0]",
                &BTreeSet::new(),
                &expect_roots(),
            )
            .is_ok()
        );
        let err = validate_cel_expr(
            "has(value.x)",
            "prime.effects[0]",
            &BTreeSet::new(),
            &state_only(),
        )
        .unwrap_err();
        assert!(err.0.contains("'value' is not defined"));
    }

    #[test]
    fn cel_expr_macro_variables_are_bound() {
        assert!(
            validate_cel_expr(
                "state.input.items.all(v, v > 0)",
                "p",
                &BTreeSet::new(),
                &state_only(),
            )
            .is_ok()
        );
    }

    #[test]
    fn cel_expr_a_macro_variable_named_like_a_loop_binding_is_allowed() {
        assert!(
            validate_cel_expr(
                "state.input.items.all(unit, unit > 0)",
                "p",
                &names(&["unit"]),
                &state_only(),
            )
            .is_ok()
        );
    }

    #[test]
    fn cel_expr_first_free_name_in_source_order_is_reported() {
        let err = validate_cel_expr(
            "unit == 1 && stat == 2",
            "p",
            &BTreeSet::new(),
            &state_only(),
        )
        .unwrap_err();
        assert!(err.0.contains("'unit' is not defined"));
    }

    #[test]
    fn cel_syntax_reports_empty() {
        let err = validate_cel_syntax("", "p", None, "CEL expression").unwrap_err();
        assert_eq!(err.0, "CEL expression at 'p': expression is empty.");
    }

    #[test]
    fn cel_syntax_reports_a_parse_failure_with_the_expression_repr() {
        let err =
            validate_cel_syntax("state.a ==", "p", Some("cond"), "CEL expression").unwrap_err();
        assert!(
            err.0
                .starts_with("CEL expression at 'p' (effect 'cond'): expression does not parse (")
        );
        assert!(err.0.ends_with("Expression: 'state.a =='"));
    }

    #[test]
    fn cel_syntax_reports_a_too_deep_member_chain_with_no_expression_repeated_back() {
        let expr = format!(
            "state{}",
            ".a".repeat(electricity_cel::MAX_CEL_NESTING_DEPTH + 1)
        );
        let err = validate_cel_syntax(&expr, "p", Some("cond"), "CEL expression").unwrap_err();
        assert_eq!(
            err.0,
            format!(
                "CEL expression at 'p' (effect 'cond'): expression is nested too deeply (limit {})",
                electricity_cel::MAX_CEL_NESTING_DEPTH
            )
        );
    }

    #[test]
    fn cel_syntax_reports_deep_paren_nesting_the_same_clean_way_issue_629() {
        // The issue's own example: parens around a short accessor are
        // well past the explicit limit on their own, and trip `cel`'s
        // own parser recursion limit before this crate's own
        // `check_nesting_depth` ever gets a tree to walk -- same
        // location prefix, same one-line text, never the raw parser
        // dump or the whole expression repeated.
        let expr = format!("{}state.input.missing{}", "(".repeat(150), ")".repeat(150));
        let err = validate_cel_syntax(&expr, "p", Some("cond"), "CEL expression").unwrap_err();
        assert_eq!(
            err.0,
            format!(
                "CEL expression at 'p' (effect 'cond'): expression is nested too deeply (limit {})",
                electricity_cel::MAX_CEL_NESTING_DEPTH
            )
        );
    }

    #[test]
    fn bare_input_refs_pass_when_nothing_declared() {
        let document = Value::Dict(Dict::new());
        assert!(validate_bare_input_refs(&document).is_ok());
    }

    #[test]
    fn bare_input_refs_rejects_a_declared_name() {
        let mut interface = Dict::new();
        let mut inputs = Dict::new();
        inputs.insert(Value::Str("topic".to_string()), Value::Dict(Dict::new()));
        interface.insert(Value::Str("inputs".to_string()), Value::Dict(inputs));

        let mut effect = Dict::new();
        effect.insert(
            Value::Str("type".to_string()),
            Value::Str("prompt".to_string()),
        );
        effect.insert(Value::Str("name".to_string()), Value::Str("p".to_string()));
        effect.insert(
            Value::Str("template".to_string()),
            Value::Str("{{topic}}".to_string()),
        );

        let mut document = Dict::new();
        document.insert(Value::Str("interface".to_string()), Value::Dict(interface));
        document.insert(
            Value::Str("effects".to_string()),
            Value::List(vec![Value::Dict(effect)]),
        );

        let err = validate_bare_input_refs(&Value::Dict(document)).unwrap_err();
        assert!(
            err.0
                .contains("bare '{{topic}}' refers to declared interface input 'topic'")
        );
        assert!(err.0.contains("write '{{input.topic}}'"));
    }

    #[test]
    fn bare_input_refs_allows_a_name_shadowed_by_an_effect_in_scope() {
        // #778: an effect named the same as a declared input shadows it
        // for a bare reference -- the document compiles, and the bare
        // reference resolves to the effect at run time, never the
        // declared input.
        let mut interface = Dict::new();
        let mut inputs = Dict::new();
        inputs.insert(Value::Str("x".to_string()), Value::Dict(Dict::new()));
        interface.insert(Value::Str("inputs".to_string()), Value::Dict(inputs));

        let mut effect_x = Dict::new();
        effect_x.insert(
            Value::Str("type".to_string()),
            Value::Str("tool".to_string()),
        );
        effect_x.insert(Value::Str("name".to_string()), Value::Str("x".to_string()));

        let mut reader = Dict::new();
        reader.insert(
            Value::Str("type".to_string()),
            Value::Str("tool".to_string()),
        );
        reader.insert(
            Value::Str("name".to_string()),
            Value::Str("reader".to_string()),
        );
        reader.insert(
            Value::Str("template".to_string()),
            Value::Str("{{x.value}}".to_string()),
        );

        let mut document = Dict::new();
        document.insert(Value::Str("interface".to_string()), Value::Dict(interface));
        document.insert(
            Value::Str("effects".to_string()),
            Value::List(vec![Value::Dict(effect_x), Value::Dict(reader)]),
        );

        assert!(validate_bare_input_refs(&Value::Dict(document)).is_ok());
    }

    #[test]
    fn bare_input_refs_rejects_a_declared_name_shadowed_only_inside_a_named_if() {
        // A named `if` owns its own node -- its children's names do not
        // escape into the enclosing namespace, so a bare reference at
        // the root still collides with the declared input.
        let mut interface = Dict::new();
        let mut inputs = Dict::new();
        inputs.insert(Value::Str("x".to_string()), Value::Dict(Dict::new()));
        interface.insert(Value::Str("inputs".to_string()), Value::Dict(inputs));

        let mut effect_x = Dict::new();
        effect_x.insert(
            Value::Str("type".to_string()),
            Value::Str("tool".to_string()),
        );
        effect_x.insert(Value::Str("name".to_string()), Value::Str("x".to_string()));

        let mut named_if = Dict::new();
        named_if.insert(Value::Str("type".to_string()), Value::Str("if".to_string()));
        named_if.insert(
            Value::Str("name".to_string()),
            Value::Str("gate".to_string()),
        );
        named_if.insert(
            Value::Str("then".to_string()),
            Value::List(vec![Value::Dict(effect_x)]),
        );

        let mut reader = Dict::new();
        reader.insert(
            Value::Str("type".to_string()),
            Value::Str("tool".to_string()),
        );
        reader.insert(
            Value::Str("name".to_string()),
            Value::Str("reader".to_string()),
        );
        reader.insert(
            Value::Str("template".to_string()),
            Value::Str("{{x.value}}".to_string()),
        );

        let mut document = Dict::new();
        document.insert(Value::Str("interface".to_string()), Value::Dict(interface));
        document.insert(
            Value::Str("effects".to_string()),
            Value::List(vec![Value::Dict(named_if), Value::Dict(reader)]),
        );

        let err = validate_bare_input_refs(&Value::Dict(document)).unwrap_err();
        assert!(
            err.0
                .contains("bare '{{x.value}}' refers to declared interface input 'x'")
        );
    }

    #[test]
    fn bare_input_refs_allows_a_name_in_a_text_that_is_quoted() {
        let quoted = electricity_template::as_template("{{doc}} {{", false);
        let check = |text: &str| {
            check_bare_refs(
                text,
                &names(&["doc"]),
                &names(&[]),
                &names(&[]),
                "effects[0]",
            )
        };
        assert!(check(&quoted).is_ok());
        assert!(check(&format!("{quoted}{{{{doc}}}}")).is_err());
    }

    #[test]
    fn bare_input_refs_allows_namespaced_refs() {
        let mut interface = Dict::new();
        let mut inputs = Dict::new();
        inputs.insert(Value::Str("topic".to_string()), Value::Dict(Dict::new()));
        interface.insert(Value::Str("inputs".to_string()), Value::Dict(inputs));

        let mut effect = Dict::new();
        effect.insert(
            Value::Str("type".to_string()),
            Value::Str("prompt".to_string()),
        );
        effect.insert(Value::Str("name".to_string()), Value::Str("p".to_string()));
        effect.insert(
            Value::Str("template".to_string()),
            Value::Str("{{input.topic}}".to_string()),
        );

        let mut document = Dict::new();
        document.insert(Value::Str("interface".to_string()), Value::Dict(interface));
        document.insert(
            Value::Str("effects".to_string()),
            Value::List(vec![Value::Dict(effect)]),
        );

        assert!(validate_bare_input_refs(&Value::Dict(document)).is_ok());
    }

    fn inline(pairs: Vec<(&str, Value)>) -> indexmap::IndexMap<String, Value> {
        pairs.into_iter().map(|(k, v)| (k.to_string(), v)).collect()
    }

    #[test]
    fn plain_keys_are_lifted_under_input() {
        let result = migrate_legacy_input_namespace(&inline(vec![(
            "name",
            Value::Str("World".to_string()),
        )]));
        assert_eq!(result.get("name"), Some(&Value::Str("World".to_string())));
    }

    #[test]
    fn underscore_prefixed_keys_are_never_lifted() {
        let result =
            migrate_legacy_input_namespace(&inline(vec![("_token", Value::Str("x".to_string()))]));
        assert!(result.is_empty());
    }

    #[test]
    fn namespace_named_keys_are_never_lifted() {
        let result = migrate_legacy_input_namespace(&inline(vec![("prime", Value::from(5i64))]));
        assert!(result.is_empty());
    }

    #[test]
    fn an_input_key_wins_outright_and_nothing_else_is_lifted() {
        let mut nested = Dict::new();
        nested.insert(Value::Str("name".to_string()), Value::Str("W".to_string()));
        let result = migrate_legacy_input_namespace(&inline(vec![
            ("input", Value::Dict(nested)),
            ("other", Value::Str("ignored".to_string())),
        ]));
        assert_eq!(result.get("name"), Some(&Value::Str("W".to_string())));
        assert_eq!(result.get("other"), None);
    }

    #[test]
    fn a_non_dict_input_key_becomes_an_empty_namespace() {
        let result = migrate_legacy_input_namespace(&inline(vec![("input", Value::from(5i64))]));
        assert!(result.is_empty());
    }
}
