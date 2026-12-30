//! Ports `core/prompt_compose.py`'s composition checks — each
//! fragment's syntax, set-delimiter tags refused, unknown names
//! resolved scope-aware, collisions between declared prompts and
//! effects, references to non-text effects, cycles among declared
//! prompts. The `type: yield` effect's own compile step belongs to
//! `compile::compile_document`;
//! this module only handles its role in composition (a `yield` is
//! text-producing, so it is a valid bare/dotted `{{> name}}` target).
//!
//! Called from `compile::compile_document` right after
//! [`crate::prompt_files::compile_declared_prompts`], matching
//! `core/compiler.py::compile_orchestration`'s order: the composition
//! checks run before any effect compiles.
//!
//! # Known divergence
//!
//! Every `.trim()` this module calls where `core/prompt_compose.py`
//! calls `.strip()` (a `{{> name}}` tag's own captured name, an
//! effect's `type`) shares `electricity-template`'s own documented
//! `\x1c`-`\x1f` divergence (see that crate's module docs): Python's
//! `str.strip()` treats the C0 control characters `\x1c`-`\x1f` (FS/GS/
//! RS/US) as whitespace; Rust's `char::is_whitespace` does not. Needs
//! one of these four control characters padding a tag name or a
//! `type:` value.

use crate::finding::{Code, Finding};
use crate::prompt_files::resolve_text_or_file;
use crate::{CompileError, DocumentOrigin};
use electricity_value::Value;
use indexmap::IndexMap;
use regex::Regex;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

/// A `{{> name}}` name: a declared prompt or effect name, optionally
/// dotted (`pipeline.outline`) to reach a nested/composed effect's
/// state -- `core/prompt_compose.py`'s `_NAME_SHAPE`.
fn name_shape_matches(name: &str) -> bool {
    name.split('.').all(is_plain_identifier) && !name.is_empty()
}

fn is_plain_identifier(segment: &str) -> bool {
    let mut chars = segment.chars();
    match chars.next() {
        Some(c) if c == '_' || c.is_ascii_alphabetic() => {}
        _ => return false,
    }
    chars.all(|c| c == '_' || c.is_ascii_alphanumeric())
}

/// Every distinct name a `{{> name}}` tag in *text* names -- `core/
/// prompt_compose.py`'s `_PARTIAL_TAG`/`partial_references`, which
/// returns a `set[str]` (a name repeated in the same text, e.g. `'{{>
/// nope}} {{> nope}}'`, is reported once, not once per occurrence): the
/// sigil must immediately follow `{{` with no leading whitespace, and
/// `{{{>x}}}` (a "no escape" tag, not a partial) is excluded.
pub(crate) fn partial_references(text: &str) -> BTreeSet<String> {
    let text: &str = &electricity_template::without_quotes(text, 'x');
    let bytes = text.as_bytes();
    let mut names = BTreeSet::new();
    let mut i = 0;
    while let Some(offset) = text[i..].find("{{>") {
        let start = i + offset;
        // Exclude `{{{>` -- that opening brace makes it a `{{{ ... }}}`
        // no-escape tag, not a partial (mirrors the regex's negative
        // lookbehind `(?<!\{)`).
        if start > 0 && bytes[start - 1] == b'{' {
            i = start + 3;
            continue;
        }
        let after = start + 3;
        // The regex's capture group is `[^}]*` -- it can only extend up
        // to (never past) the first literal `}` in the remainder, so
        // the tag closes only if THAT `}` is immediately followed by a
        // second one. A lone `}` (not doubled) makes the whole `{{>`
        // attempt not match at all, the same way the regex itself
        // fails to match there and backtracking can never place the
        // closing `}}` any earlier (every character the group could
        // still give up is itself non-`}`): `{{>a}b}}` is plain text,
        // not a malformed partial, exactly like Python's own `_PARTIAL_
        // TAG.finditer` sees it -- unlike a naive `find("}}")`, which
        // would wrongly treat the LAST `}}` in the remainder as the
        // close and extract `"a}b"`.
        match text[after..].find('}') {
            Some(brace_offset) => {
                let brace_idx = after + brace_offset;
                if bytes.get(brace_idx + 1) == Some(&b'}') {
                    let name = text[after..brace_idx].trim().to_string();
                    names.insert(name);
                    i = brace_idx + 2;
                } else {
                    i = start + 3;
                }
            }
            None => break,
        }
    }
    names
}

/// Container fields whose values are lists of child effect dicts,
/// walked when collecting every effect name anywhere in the document
/// (not into a `use` effect's own child document -- that compiles
/// separately) -- `core/prompt_compose.py`'s `_CHILD_LISTS`.
pub(crate) const CHILD_LISTS: [&str; 6] = ["effects", "steps", "body", "then", "else", "finally"];

/// Effect types whose value is prose text a declared prompt/`{{> name}}`
/// may splice in -- `core/prompt_compose.py`'s `_TEXT_PRODUCING_TYPES`,
/// folded into [`effect_is_text_producing`] since a `prompt`'s own
/// qualification depends on its `prompt_type`.
pub(crate) fn effect_is_text_producing(effect_type: &str, effect: &Value) -> bool {
    if effect_type == "yield" {
        return true;
    }
    if effect_type != "prompt" {
        return false;
    }
    match dict_get(effect, "prompt_type") {
        None | Some(Value::None) => true,
        Some(Value::Str(s)) => s == "text",
        _ => false,
    }
}

/// Effect types whose named children nest under the container's own
/// name in real state (`prime.<name>.<child>.value`), so a bare `{{>
/// child}}` never resolves to one -- only the dotted form (`{{>
/// name.child}}`) does, from anywhere in the document --
/// `core/prompt_compose.py`'s `_SCOPE_INTRODUCING_TYPES`.
fn is_scope_introducing(effect_type: &str) -> bool {
    effect_type == "if" || effect_type == "dynamic"
}

pub(crate) fn dict_get<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    value.as_dict()?.get(&Value::Str(key.to_string()))
}

/// `str(effect.get("type") or "").strip().lower()` -- a falsy `type`
/// (missing, `None`, `False`, a numeric zero, or any empty `str`/
/// `bytes`/`list`/`dict`) becomes `""` before `str()` is ever applied,
/// so only a *truthy non-string* value (`5`, say) is stringified at
/// all -- Python's own `str(5)` gives `"5"`, never this port's earlier
/// blanket `""` for any non-`Str` value.
fn effect_type_of(effect: &Value) -> String {
    let value = dict_get(effect, "type");
    let raw = if is_truthy(value) {
        value.map(Value::py_str).unwrap_or_default()
    } else {
        String::new()
    };
    raw.trim().to_lowercase()
}

fn effect_name_of(effect: &Value) -> Option<&str> {
    match dict_get(effect, "name") {
        Some(Value::Str(s)) if !s.is_empty() => Some(s.as_str()),
        _ => None,
    }
}

/// Python truthiness for the `effects or steps` fallback: a missing key,
/// `None`, `False`, a numeric zero, and any empty `str`/`bytes`/`list`/
/// `dict` are falsy; everything else is truthy.
fn is_truthy(value: Option<&Value>) -> bool {
    match value {
        None => false,
        Some(Value::None) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Int(i)) => !i.is_zero(),
        Some(Value::Float(f)) => *f != 0.0,
        Some(Value::Str(s)) => !s.is_empty(),
        Some(Value::Bytes(b)) => !b.is_empty(),
        Some(Value::List(items)) => !items.is_empty(),
        Some(Value::Dict(d)) => !d.is_empty(),
        Some(Value::Date(_)) | Some(Value::DateTime(..)) => true,
    }
}

/// The top-level `effects` list, falling back to `steps` by
/// truthiness -- `orch.get("effects") or orch.get("steps") or []`.
pub(crate) fn effects_or_steps(document: &Value) -> &[Value] {
    let effects = dict_get(document, "effects");
    let chosen = if is_truthy(effects) {
        effects
    } else {
        dict_get(document, "steps")
    };
    match chosen {
        Some(Value::List(items)) => items,
        _ => &[],
    }
}

pub(crate) fn finally_list(document: &Value) -> &[Value] {
    match dict_get(document, "finally") {
        Some(Value::List(items)) => items,
        _ => &[],
    }
}

/// Every effect name anywhere in *document*, flattened regardless of
/// nesting -- `core/prompt_compose.py`'s `all_effect_names`. Used for
/// the declared-prompt/effect-name collision check and -- once
/// `compile::compile_document` wires it in -- `Program.effect_names`.
///
/// Walks with an explicit stack rather than recursion, so a document as
/// deep as [`electricity_value::MAX_DEPTH`] allows can't overflow the
/// stack here either (`electricity-value`'s own [`Drop`](electricity_value::Value)
/// impl uses the same shape, for the same reason).
pub(crate) fn all_effect_names(document: &Value) -> BTreeSet<String> {
    let mut names = BTreeSet::new();

    let mut pending: Vec<&Value> = Vec::new();
    pending.extend(effects_or_steps(document).iter());
    pending.extend(finally_list(document).iter());

    while let Some(effect) = pending.pop() {
        let Some(dict) = effect.as_dict() else {
            continue;
        };
        if let Some(Value::Str(name)) = dict.get(&Value::Str("name".to_string())) {
            if !name.is_empty() {
                names.insert(name.clone());
            }
        }
        for field in CHILD_LISTS {
            if let Some(Value::List(items)) = dict.get(&Value::Str(field.to_string())) {
                pending.extend(items.iter());
            }
        }
    }

    names
}

/// `core/prompt_compose.py::inline_as_written` -- the document of an `inline:`
/// text before it is rendered, as far as it is one: something stands where a
/// value goes. Tells the names of its steps.
pub fn inline_as_written(text: &str) -> Option<Value> {
    // The group is there for a tag that puts in no value.
    static ANY_TAG: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\{\{\{[^{}]*\}\}\}|\{\{([#^/!=]?)[^{}]*\}\}").expect("a valid pattern")
    });
    let text = electricity_template::without_quotes(text, 'x');
    let without_tags = ANY_TAG.replace_all(&text, |tag: &regex::Captures<'_>| {
        let puts_in_nothing = tag.get(1).is_some_and(|sigil| !sigil.is_empty());
        if puts_in_nothing { "" } else { "0" }
    });
    electricity_yaml::load_yaml(&without_tags).ok()
}

/// The steps of the `inline:` child that *text* is, if it is one: a
/// `{{> name}}` in it that names one is left for its own steps.
fn names_of_child(effect: &Value, text: &str) -> BTreeSet<String> {
    let inline = effect
        .as_dict()
        .and_then(|effect| effect.get(&Value::Str("inline".to_string())))
        .and_then(Value::as_str);
    if inline != Some(text) || partial_references(text).is_empty() {
        return BTreeSet::new();
    }
    inline_as_written(text).map_or_else(BTreeSet::new, |child| all_effect_names(&child))
}

/// One node of the document's own effect tree, as
/// [`check_prompt_composition`] builds it -- an arena entry rather than
/// a `Value`-shaped recursive struct, so the tree can be built and
/// walked by plain `usize` index without the borrow-checker conflicts
/// real shared mutable references (Python's own dict-of-dicts) would
/// otherwise force.
struct EffectNode {
    effect_type: String,
    text_producing: bool,
    children: IndexMap<String, usize>,
}

/// The document's effect tree: index `0` is always the root (not itself
/// a real effect -- `core/prompt_compose.py`'s top-level `root` dict).
struct EffectTree {
    arena: Vec<EffectNode>,
}

impl EffectTree {
    fn new() -> (Self, usize) {
        let arena = vec![EffectNode {
            effect_type: String::new(),
            text_producing: false,
            children: IndexMap::new(),
        }];
        (EffectTree { arena }, 0)
    }

    /// Registers *name* as a child of *parent*, overwriting any earlier
    /// child of the same name with a *fresh*, empty-children node --
    /// `out[name] = {...}` in Python, which rebinds the dict key to a
    /// brand new dict object. A duplicate effect name within one scope
    /// is itself a later compile error (`core/compiler.py`'s own
    /// `_validate_name`/`_compile_effects_in_scope`, not run yet at this
    /// point in `compile_orchestration`'s own order), so this is
    /// reachable input, not just defensive code.
    fn register(
        &mut self,
        parent: usize,
        name: String,
        effect_type: String,
        text_producing: bool,
    ) -> usize {
        let idx = self.arena.len();
        self.arena.push(EffectNode {
            effect_type,
            text_producing,
            children: IndexMap::new(),
        });
        self.arena[parent].children.insert(name, idx);
        idx
    }

    fn child(&self, parent: usize, name: &str) -> Option<usize> {
        self.arena[parent].children.get(name).copied()
    }
}

/// The compile-time half of #406's composition checks against
/// *document* and its already-read *declared_prompts* -- `core/
/// prompt_compose.py::check_prompt_composition`.
///
/// *origin* resolves a `{file: ...}`-sourced `template`/`messages[].
/// content` the same best-effort way `_iter_composable_strings` does
/// (swallowing a [`CompileError`] rather than raising it -- a genuine
/// `file:` violation is [`crate::prompt_files::compile_declared_prompts`]/
/// the effect's own compile step's to raise, with the field name this
/// scan has lost).
pub(crate) fn check_prompt_composition(
    document: &Value,
    declared_prompts: &IndexMap<String, String>,
    origin: &DocumentOrigin,
) -> Result<(), CompileError> {
    let mut errors = Vec::new();

    errors.extend(declared_prompt_syntax_errors(declared_prompts));

    let all_names = all_effect_names(document);
    let mut overlap: Vec<&String> = declared_prompts
        .keys()
        .filter(|name| all_names.contains(name.as_str()))
        .collect();
    overlap.sort();
    for name in overlap {
        errors.push(Finding::at(
            "",
            Code::PromptReference,
            format!(
                "'{name}' is both a declared prompt and an effect name — \
             '{{{{> {name}}}}}' would be ambiguous."
            ),
        ));
    }

    let (mut tree, root) = EffectTree::new();
    let ctx = WalkCtx {
        declared: declared_prompts,
        origin,
        root,
    };
    walk_effects(
        effects_or_steps(document),
        "effects",
        &mut tree,
        root,
        &[root],
        &ctx,
        &mut errors,
    );
    walk_effects(
        finally_list(document),
        "finally",
        &mut tree,
        root,
        &[root],
        &ctx,
        &mut errors,
    );

    for (prompt_name, text) in declared_prompts {
        for name in partial_references(text) {
            let where_ = format!("prompts.{prompt_name}");
            if !name_shape_matches(&name) {
                errors.push(Finding::at(
                    &where_,
                    Code::PromptReference,
                    format!("{where_}: '{{{{> {name}}}}}' is not a valid name."),
                ));
                continue;
            }
            check_name(
                &name,
                &where_,
                &tree,
                root,
                &[root],
                declared_prompts,
                &mut errors,
            );
        }
    }

    errors.extend(declared_prompt_cycles(declared_prompts));

    let Some(first) = errors.first() else {
        return Ok(());
    };
    let body: String = errors
        .iter()
        .map(|e| format!("\n  - {}", e.message))
        .collect();
    let message = format!("Prompt composition errors:{body}");
    // One error for all of them, at the place of the first.
    Err(CompileError::new(Code::PromptReference, "", message).in_step(&first.path))
}

/// `core/prompt_compose.py::_is_tree_flow` -- canonicalized the same way
/// `lint.rs`'s own flow-alias warning does, duplicated rather than shared:
/// a 4-entry alias list is cheaper to repeat here than a dependency
/// between the two modules for it.
pub(crate) fn is_tree_flow(value: Option<&Value>) -> bool {
    if !is_truthy(value) {
        return false;
    }
    let raw = value.map(Value::py_str).unwrap_or_default();
    matches!(
        raw.trim().to_lowercase().as_str(),
        "tree" | "tree_of_thought" | "tot"
    )
}

/// `effect.get("flow") or effect.get("strategy")`'s truthy-OR -- the exact
/// same fallback `core/compiler.py`'s own `_normalize_flow(effect.get(
/// "flow") or effect.get("strategy") or "chain")` resolves with, unlike
/// `Option::or_else`'s missing-key-only fallback (which would miss a
/// `flow: ""`/`flow: null` alongside a real `strategy: tree`).
pub(crate) fn flow_or_strategy(effect: &Value) -> Option<&Value> {
    let flow = dict_get(effect, "flow");
    if is_truthy(flow) {
        flow
    } else {
        dict_get(effect, "strategy")
    }
}

pub(crate) fn tree_container_label(
    effect_path: Option<&str>,
    name: Option<&str>,
    kind: &str,
) -> String {
    match effect_path {
        None => "the document's own top-level 'flow: tree'".to_string(),
        Some(path) => match name {
            Some(n) if !n.is_empty() => format!("the 'flow: tree' {kind} '{n}' ('{path}')"),
            _ => format!("the 'flow: tree' {kind} at '{path}'"),
        },
    }
}

/// The id of the list *source_path* and *target_path* -- each the sequence
/// of `(list id, index within that list)` steps from the document root
/// down to one effect -- first diverge under, or `None` when neither
/// diverges from the other -- `core/prompt_compose.py::_tree_divergence`.
fn tree_divergence(
    source_path: &[(usize, usize)],
    target_path: &[(usize, usize)],
) -> Option<usize> {
    for ((src_list, src_idx), (tgt_list, tgt_idx)) in source_path.iter().zip(target_path.iter()) {
        if src_list != tgt_list {
            return None;
        }
        if src_idx != tgt_idx {
            return Some(*src_list);
        }
    }
    None
}

/// Every effect name a `{{> name}}` tag in *text* ultimately names,
/// expanding through *declared* prompts transitively the same way
/// `_expand` splices them at render time -- `core/prompt_compose.py::
/// _effect_references`: a reference reached only through one or more
/// `prompts:` entries still lands, once spliced, at the position of the
/// effect whose own template/message included the first `{{> name}}`.
/// Declared-prompt cycles are already [`check_prompt_composition`]'s own
/// error, raised before this ever runs; *seen* here is just the ordinary
/// recursion-safety a caller that skipped that check would still need.
fn effect_references(text: &str, declared: &IndexMap<String, String>) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut stack = vec![text.to_string()];
    while let Some(current) = stack.pop() {
        for name in partial_references(&current) {
            if !name_shape_matches(&name) {
                continue;
            }
            let head = name.split('.').next().unwrap_or(&name).to_string();
            if let Some(prompt_text) = declared.get(&head) {
                if seen.insert(head) {
                    stack.push(prompt_text.clone());
                }
                continue;
            }
            names.insert(name);
        }
    }
    names
}

/// Bundles the values that stay constant across every recursive
/// [`walk_tree_siblings`] call -- the same reasoning as [`WalkCtx`] above.
struct TreeSiblingCtx<'a> {
    origin: &'a DocumentOrigin,
    declared: &'a IndexMap<String, String>,
}

/// The sequence of `(list id, index within that list)` steps from the
/// document root down to one effect -- `core/prompt_compose.py`'s own
/// tuple-of-tuples path.
type TreeSiblingPath = Vec<(usize, usize)>;

/// One pending `{{> name}}` reference: the referencing effect's own path,
/// its `where` label, the name it names, and the bare-lookup scope chain
/// (innermost first, as indices into [`BareScopes`]) active at that point.
type TreeSiblingPending = (TreeSiblingPath, String, String, Vec<usize>);

/// The bare-name lookup scopes `walk_tree_siblings` builds -- an arena of
/// `name -> position` maps, by index, mirroring `core/prompt_compose.py::
/// tree_sibling_warnings`'s own `out`/`bare_chain` dicts: a named `if`'s
/// own branch gets a fresh scope that is also pushed onto the bare-lookup
/// chain; a named `dynamic`'s gets a fresh scope that never is (so nothing
/// placed there is ever found by a bare lookup, from anywhere).
struct BareScopes {
    scopes: Vec<IndexMap<String, TreeSiblingPath>>,
}

impl BareScopes {
    fn new() -> (Self, usize) {
        (
            BareScopes {
                scopes: vec![IndexMap::new()],
            },
            0,
        )
    }

    fn new_scope(&mut self) -> usize {
        let idx = self.scopes.len();
        self.scopes.push(IndexMap::new());
        idx
    }

    fn register(&mut self, scope: usize, name: &str, path: TreeSiblingPath) {
        self.scopes[scope].insert(name.to_string(), path);
    }

    fn get(&self, scope: usize, name: &str) -> Option<&TreeSiblingPath> {
        self.scopes[scope].get(name)
    }
}

#[allow(clippy::too_many_arguments)]
fn walk_tree_siblings(
    effects: &[Value],
    parent_path: &[(usize, usize)],
    flow_is_tree: bool,
    label: String,
    container_path: &str,
    prefix: &str,
    out: usize,
    bare_chain: &[usize],
    list_flow: &mut Vec<bool>,
    list_label: &mut Vec<String>,
    scopes: &mut BareScopes,
    dotted_positions: &mut IndexMap<String, TreeSiblingPath>,
    pending: &mut Vec<TreeSiblingPending>,
    ctx: &TreeSiblingCtx<'_>,
) {
    let list_id = list_flow.len();
    list_flow.push(flow_is_tree);
    list_label.push(label);

    for (idx, effect) in effects.iter().enumerate() {
        let mut here = parent_path.to_vec();
        here.push((list_id, idx));
        let effect_path = format!("{container_path}[{idx}]");
        let name = effect_name_of(effect);
        let effect_type = effect_type_of(effect);

        if let Some(name) = name {
            if effect_is_text_producing(&effect_type, effect) {
                scopes.register(out, name, here.clone());
                if !prefix.is_empty() {
                    dotted_positions.insert(format!("{prefix}{name}"), here.clone());
                }
            }
        }

        for text in composable_strings(effect, ctx.origin) {
            for ref_name in effect_references(&text, ctx.declared) {
                pending.push((
                    here.clone(),
                    effect_path.clone(),
                    ref_name,
                    bare_chain.to_vec(),
                ));
            }
        }

        let mut child_prefix = prefix.to_string();
        let mut child_out = out;
        let mut child_bare_chain = bare_chain.to_vec();
        if let Some(n) = name {
            if is_scope_introducing(&effect_type) {
                child_prefix = format!("{prefix}{n}.");
                child_out = scopes.new_scope();
                if effect_type == "if" {
                    child_bare_chain.push(child_out);
                }
            }
        }

        match effect_type.as_str() {
            "dynamic" | "reflector" => {
                // A `reflector` is never in `is_scope_introducing` -- so
                // `child_prefix`/`child_out`/`child_bare_chain` above are
                // already just *prefix*/*out*/*bare_chain* unchanged for
                // one -- its own children stay bare-visible at the level
                // the reflector itself sits, the same as a loop's body.
                let child_flow = is_tree_flow(flow_or_strategy(effect));
                let kind = effect_type.as_str();
                walk_tree_siblings(
                    effects_or_steps(effect),
                    &here,
                    child_flow,
                    tree_container_label(Some(&effect_path), name, kind),
                    &format!("{effect_path}.effects"),
                    &child_prefix,
                    child_out,
                    &child_bare_chain,
                    list_flow,
                    list_label,
                    scopes,
                    dotted_positions,
                    pending,
                    ctx,
                );
                if effect_type == "dynamic" {
                    walk_tree_siblings(
                        finally_list(effect),
                        &here,
                        false,
                        String::new(),
                        &format!("{effect_path}.finally"),
                        &child_prefix,
                        child_out,
                        &child_bare_chain,
                        list_flow,
                        list_label,
                        scopes,
                        dotted_positions,
                        pending,
                        ctx,
                    );
                }
            }
            "loop" => {
                let body = match dict_get(effect, "body") {
                    Some(Value::List(items)) => items.as_slice(),
                    _ => &[],
                };
                // A loop's own `body` dispatches sequentially within one
                // pass regardless of the loop's own flow (`LoopRuntime`'s
                // per-pass dispatch in `core/loop.py` is a plain `for`
                // loop over its body) -- `flow: tree` on a loop only
                // changes whether *different passes* run concurrently, and
                // a pass has no name of its own a `{{> name}}` could
                // single out. The loop's own flow is never read here.
                walk_tree_siblings(
                    body,
                    &here,
                    false,
                    String::new(),
                    &format!("{effect_path}.body"),
                    &child_prefix,
                    child_out,
                    &child_bare_chain,
                    list_flow,
                    list_label,
                    scopes,
                    dotted_positions,
                    pending,
                    ctx,
                );
            }
            "if" | "conditional" => {
                let then_branch = match dict_get(effect, "then") {
                    Some(Value::List(items)) => items.as_slice(),
                    _ => &[],
                };
                let else_branch = match dict_get(effect, "else") {
                    Some(Value::List(items)) => items.as_slice(),
                    _ => &[],
                };
                walk_tree_siblings(
                    then_branch,
                    &here,
                    false,
                    String::new(),
                    &format!("{effect_path}.then"),
                    &child_prefix,
                    child_out,
                    &child_bare_chain,
                    list_flow,
                    list_label,
                    scopes,
                    dotted_positions,
                    pending,
                    ctx,
                );
                walk_tree_siblings(
                    else_branch,
                    &here,
                    false,
                    String::new(),
                    &format!("{effect_path}.else"),
                    &child_prefix,
                    child_out,
                    &child_bare_chain,
                    list_flow,
                    list_label,
                    scopes,
                    dotted_positions,
                    pending,
                    ctx,
                );
            }
            _ => {}
        }
    }
}

/// `cof check` advisories for a `{{> name}}` that names an effect which
/// cannot be guaranteed to have run yet, because it sits -- or the
/// reference itself sits -- somewhere a `flow: tree` container dispatches
/// with no fixed order among its own members -- `core/prompt_compose.py::
/// tree_sibling_warnings` (#405).
///
/// Unlike [`check_prompt_composition`]'s errors, a reference this finds
/// nothing wrong with still compiles and still runs the same either way:
/// this is advisory only, the same kind `lint.rs`'s own warnings are.
///
/// A bare `{{> name}}` is resolved with the exact scope chain
/// [`check_name`] uses, not a flat, whole-document namespace: innermost
/// scope first (a named `if`'s own branch -- shared between its `then` and
/// `else`, never threaded back up past it), then the document root. A
/// named `dynamic`'s (or `reflector`'s) children are never in that chain
/// at all, even from a sibling in the same container -- only the dotted
/// form (`{{> container_name.child}}`) reaches them, resolved from the
/// document root regardless of where the reference itself sits.
///
/// A reference reached only through a declared prompt (`{{> intro}}` where
/// `intro`'s own text contains `{{> a}}`) is followed transitively
/// ([`effect_references`]) and checked against the *including* effect's
/// own position, the same position Circuitry's render-time splicing lands
/// it at regardless of how many declared prompts it passed through.
pub(crate) fn tree_sibling_warnings(
    document: &Value,
    origin: &DocumentOrigin,
    declared: &IndexMap<String, String>,
) -> Vec<Finding> {
    let mut list_flow: Vec<bool> = Vec::new();
    let mut list_label: Vec<String> = Vec::new();
    let (mut scopes, root_scope) = BareScopes::new();
    let mut dotted_positions: IndexMap<String, TreeSiblingPath> = IndexMap::new();
    let mut pending: Vec<TreeSiblingPending> = Vec::new();
    let ctx = TreeSiblingCtx { origin, declared };

    let root_flow = is_tree_flow(flow_or_strategy(document));
    walk_tree_siblings(
        effects_or_steps(document),
        &[],
        root_flow,
        tree_container_label(None, None, "dynamic"),
        "effects",
        "",
        root_scope,
        &[root_scope],
        &mut list_flow,
        &mut list_label,
        &mut scopes,
        &mut dotted_positions,
        &mut pending,
        &ctx,
    );
    walk_tree_siblings(
        finally_list(document),
        &[],
        false,
        String::new(),
        "finally",
        "",
        root_scope,
        &[root_scope],
        &mut list_flow,
        &mut list_label,
        &mut scopes,
        &mut dotted_positions,
        &mut pending,
        &ctx,
    );

    let mut warnings: BTreeMap<String, &str> = BTreeMap::new();
    for (source_path, where_, name, bare_chain) in &pending {
        let target_path = if name.contains('.') {
            dotted_positions.get(name)
        } else {
            bare_chain
                .iter()
                .rev()
                .find_map(|scope| scopes.get(*scope, name))
        };
        let Some(target_path) = target_path else {
            continue;
        };
        if target_path == source_path {
            continue;
        }
        let Some(list_id) = tree_divergence(source_path, target_path) else {
            continue;
        };
        if !list_flow[list_id] {
            continue;
        }
        warnings.insert(
            format!(
                "{where_}: '{{{{> {name}}}}}' names '{name}', and both it and this reference sit \
             inside {} — tree children dispatch in no fixed order, so this can render '' \
             whenever '{name}' has not completed yet.",
                list_label[list_id]
            ),
            where_,
        );
    }
    let sibling = |(message, at)| Finding::at(at, Code::SiblingReference, message);
    warnings.into_iter().map(sibling).collect()
}

/// Each declared prompt validated on its own, before it is ever spliced
/// anywhere -- `core/prompt_compose.py::_declared_prompt_syntax_errors`.
///
/// A template nested past [`electricity_template`]'s own section-depth
/// limit ([`electricity_template::TokensError::TooDeeplyNested`]) is
/// not reported here: Circuitry has no such limit at all (`cof check`
/// tokenizes a 65-deep declared prompt exactly like any other and
/// passes it; electricity's own render-time limit is the documented
/// #403 divergence), so treating it as a compile-time error here would
/// make this check stricter than Circuitry's own -- the same reasoning
/// [`electricity_template::template_syntax_error`] already documents
/// for its own `Depth` case. The set-delimiter scan below simply has no
/// tokens to look at for such a prompt (tokenizing stopped at the
/// depth limit before producing any).
fn declared_prompt_syntax_errors(declared: &IndexMap<String, String>) -> Vec<Finding> {
    let mut errors = Vec::new();
    for (name, text) in declared {
        let text = electricity_template::without_quotes(text, 'x');
        match electricity_template::tokens(&text) {
            Err(electricity_template::TokensError::TooDeeplyNested(_)) => {}
            Err(reason) => {
                errors.push(Finding::at(
                    format!("prompts.{name}"),
                    Code::TemplateSyntax,
                    format!("prompts.{name}: malformed Mustache template: {reason}"),
                ));
            }
            Ok(tokens) => {
                if tokens
                    .iter()
                    .any(|tag| matches!(tag, electricity_template::TokenKind::SetDelimiter(_)))
                {
                    errors.push(Finding::at(
                        format!("prompts.{name}"),
                        Code::PromptReference,
                        format!(
                            "prompts.{name}: '{{{{=...=}}}}' (set-delimiter) is not \
                         allowed inside a declared prompt — it would change the \
                         delimiters of the template that includes it."
                        ),
                    ));
                }
            }
        }
    }
    errors
}

/// The exact scalar fields `{{> name}}` composition is checked in,
/// besides `messages[].content` (handled separately below) -- `core/
/// prompt_compose.py`'s `_COMPOSABLE_SCALAR_FIELDS`. Only `template`
/// may be `{file: ...}`-shaped among these (#396 §3); `prompt`/
/// `inline`/`params_json` are always plain strings, so a non-string
/// value there is simply skipped, exactly as Python's own
/// `elif field == "template":` guard does.
const COMPOSABLE_SCALAR_FIELDS: [&str; 4] = ["template", "prompt", "inline", "params_json"];

/// Every string in *effect* that `{{> name}}` composition actually
/// sees -- `core/prompt_compose.py::_iter_composable_strings`: the
/// scalar fields above, every message's `content`, every string
/// anywhere inside a tool's `params`, and -- only for a `use` effect --
/// every string anywhere inside `inputs`.
fn composable_strings(effect: &Value, origin: &DocumentOrigin) -> Vec<String> {
    let mut found = Vec::new();
    for field in COMPOSABLE_SCALAR_FIELDS {
        match dict_get(effect, field) {
            Some(Value::Str(text)) => found.push(text.clone()),
            Some(value) if field == "template" => {
                if let Ok(text) = resolve_text_or_file(value, "template", origin) {
                    found.push(text);
                }
            }
            _ => {}
        }
    }
    if let Some(Value::List(messages)) = dict_get(effect, "messages") {
        for message in messages {
            match dict_get(message, "content") {
                Some(Value::Str(text)) => found.push(text.clone()),
                Some(value) => {
                    if let Ok(text) = resolve_text_or_file(value, "messages[].content", origin) {
                        found.push(text);
                    }
                }
                None => {}
            }
        }
    }
    if let Some(params) = dict_get(effect, "params") {
        walk_strings(params, &mut found);
    }
    if effect_type_of(effect) == "use" {
        if let Some(inputs) = dict_get(effect, "inputs") {
            walk_strings(inputs, &mut found);
        }
    }
    found
}

/// Every string anywhere inside *value*, recursing through any nesting
/// of dicts/lists -- `core/prompt_compose.py::_walk_strings`.
fn walk_strings(value: &Value, found: &mut Vec<String>) {
    match value {
        Value::Str(s) => found.push(s.clone()),
        Value::Dict(dict) => {
            for v in dict.values() {
                walk_strings(v, found);
            }
        }
        Value::List(items) => {
            for v in items {
                walk_strings(v, found);
            }
        }
        _ => {}
    }
}

/// Checks one `{{> name}}` reference, recording any error into *errors*
/// -- `core/prompt_compose.py::check_name`. *bare_chain* is innermost
/// scope first: a bare lookup checks it from the end backward, then
/// falls back to *root* (document-wide bare visibility); a dotted
/// lookup always resolves from *root*, regardless of where the
/// reference itself sits.
fn check_name(
    name: &str,
    where_: &str,
    tree: &EffectTree,
    root: usize,
    bare_chain: &[usize],
    declared: &IndexMap<String, String>,
    errors: &mut Vec<Finding>,
) {
    let head = name.split('.').next().unwrap_or(name);
    if declared.contains_key(head) {
        if name.contains('.') {
            errors.push(Finding::at(
                where_,
                Code::PromptReference,
                format!(
                    "{where_}: '{{{{> {name}}}}}' names declared prompt '{head}', \
                 which has no nested state — a declared prompt is plain text, \
                 never dotted."
                ),
            ));
        }
        return;
    }
    if !name.contains('.') {
        for scope in bare_chain.iter().rev() {
            if let Some(idx) = tree.child(*scope, head) {
                let node = &tree.arena[idx];
                if !node.text_producing {
                    errors.push(Finding::at(
                        where_,
                        Code::PromptReference,
                        format!(
                            "{where_}: '{{{{> {name}}}}}' names effect '{head}' (type \
                         '{}'), which is neither a 'yield' nor a text 'prompt'.",
                            node.effect_type
                        ),
                    ));
                }
                return;
            }
        }
        errors.push(Finding::at(
            where_,
            Code::PromptReference,
            format!("{where_}: '{{{{> {name}}}}}' does not name a declared prompt or effect."),
        ));
        return;
    }
    let Some(mut idx) = tree.child(root, head) else {
        errors.push(Finding::at(
            where_,
            Code::PromptReference,
            format!("{where_}: '{{{{> {name}}}}}' does not name a declared prompt or effect."),
        ));
        return;
    };
    let segments: Vec<&str> = name.split('.').collect();
    for seg in &segments[1..] {
        match tree.child(idx, seg) {
            Some(next) => idx = next,
            None => {
                if is_scope_introducing(&tree.arena[idx].effect_type) {
                    errors.push(Finding::at(
                        where_,
                        Code::PromptReference,
                        format!(
                            "{where_}: '{{{{> {name}}}}}' does not name a declared \
                         prompt or effect."
                        ),
                    ));
                }
                return;
            }
        }
    }
    let node = &tree.arena[idx];
    if !node.text_producing {
        errors.push(Finding::at(
            where_,
            Code::PromptReference,
            format!(
                "{where_}: '{{{{> {name}}}}}' names effect '{}' (type '{}'), which is \
             neither a 'yield' nor a text 'prompt'.",
                segments[segments.len() - 1],
                node.effect_type
            ),
        ));
    }
}

/// Bundles the values that stay constant across every recursive
/// [`walk_effects`] call, to keep its own argument count under
/// clippy's `too_many_arguments` limit. *root* is the tree's own root
/// index (always `0`, see [`EffectTree::new`]) -- carried here rather
/// than derived from `out` at each call site, since a dotted lookup
/// always resolves from the document root, never from the current
/// container (`core/prompt_compose.py::check_name`'s own "Dotted lookup
/// always resolves from `root`, regardless of where the reference
/// itself sits").
struct WalkCtx<'a> {
    declared: &'a IndexMap<String, String>,
    origin: &'a DocumentOrigin,
    root: usize,
}

/// `core/prompt_compose.py::check_prompt_composition`'s nested `walk`.
fn walk_effects(
    effects: &[Value],
    container_path: &str,
    tree: &mut EffectTree,
    out: usize,
    bare_chain: &[usize],
    ctx: &WalkCtx<'_>,
    errors: &mut Vec<Finding>,
) {
    // First pass: every sibling's own name is registered before any
    // reference at this level is checked, so a forward reference to a
    // later sibling resolves (Python's own two-pass `walk`).
    for effect in effects {
        if let Some(name) = effect_name_of(effect) {
            let effect_type = effect_type_of(effect);
            let text_producing = effect_is_text_producing(&effect_type, effect);
            tree.register(out, name.to_string(), effect_type, text_producing);
        }
    }

    for (idx, effect) in effects.iter().enumerate() {
        let effect_path = format!("{container_path}[{idx}]");
        for text in composable_strings(effect, ctx.origin) {
            let own = names_of_child(effect, &text);
            for name in partial_references(&text) {
                if own.contains(name.split('.').next().unwrap_or(&name)) {
                    continue;
                }
                if !name_shape_matches(&name) {
                    errors.push(Finding::at(
                        &effect_path,
                        Code::PromptReference,
                        format!("{effect_path}: '{{{{> {name}}}}}' is not a valid name."),
                    ));
                    continue;
                }
                check_name(
                    &name,
                    &effect_path,
                    tree,
                    ctx.root,
                    bare_chain,
                    ctx.declared,
                    errors,
                );
            }
        }

        let name = effect_name_of(effect);
        let effect_type = effect_type_of(effect);
        let mut next_out = out;
        let mut next_bare_chain = bare_chain.to_vec();
        if let Some(name) = name {
            if is_scope_introducing(&effect_type) {
                let child_idx = tree.child(out, name).expect("registered above");
                next_out = child_idx;
                if effect_type == "if" {
                    next_bare_chain.push(child_idx);
                }
            }
        }
        for field in CHILD_LISTS {
            if let Some(Value::List(items)) = dict_get(effect, field) {
                walk_effects(
                    items,
                    &format!("{effect_path}.{field}"),
                    tree,
                    next_out,
                    &next_bare_chain,
                    ctx,
                    errors,
                );
            }
        }
    }
}

/// One error per cycle found among declared prompts' own `{{> name}}`
/// refs -- `core/prompt_compose.py::_declared_prompt_cycles`.
fn declared_prompt_cycles(declared: &IndexMap<String, String>) -> Vec<Finding> {
    let graph: IndexMap<&str, BTreeSet<String>> = declared
        .iter()
        .map(|(name, text)| {
            let refs: BTreeSet<String> = partial_references(text)
                .into_iter()
                .filter(|r| declared.contains_key(r.as_str()))
                .collect();
            (name.as_str(), refs)
        })
        .collect();

    let mut errors = Vec::new();
    let mut visited: BTreeSet<&str> = BTreeSet::new();

    let mut starts: Vec<&str> = graph.keys().copied().collect();
    starts.sort();
    for start in starts {
        if visited.contains(start) {
            continue;
        }
        let mut on_path: BTreeSet<&str> = BTreeSet::new();
        let mut path: Vec<&str> = Vec::new();
        if let Some(cycle_start) =
            dfs_find_cycle(start, &graph, &mut visited, &mut on_path, &mut path)
        {
            let idx = path.iter().position(|n| *n == cycle_start).unwrap_or(0);
            let mut cycle: Vec<&str> = path[idx..].to_vec();
            cycle.push(cycle_start);
            errors.push(Finding::at(
                "",
                Code::PromptReference,
                format!("cycle among declared prompts: {}", cycle.join(" -> ")),
            ));
        }
    }
    errors
}

fn dfs_find_cycle<'a>(
    node: &'a str,
    graph: &IndexMap<&'a str, BTreeSet<String>>,
    visited: &mut BTreeSet<&'a str>,
    on_path: &mut BTreeSet<&'a str>,
    path: &mut Vec<&'a str>,
) -> Option<&'a str> {
    if on_path.contains(node) {
        return Some(node);
    }
    if visited.contains(node) {
        return None;
    }
    visited.insert(node);
    on_path.insert(node);
    path.push(node);
    if let Some(neighbors) = graph.get(node) {
        let mut sorted_neighbors: Vec<&str> = neighbors.iter().map(String::as_str).collect();
        sorted_neighbors.sort();
        for neighbor_text in sorted_neighbors {
            // `neighbor_text` borrows from `graph`'s `BTreeSet<String>`,
            // but every name in it is also a key of `declared`/`graph`
            // itself (filtered when the graph was built) -- look the
            // matching `&'a str` key back up so the recursive call's
            // lifetime is `'a`, not tied to this borrow of `graph`.
            let neighbor = *graph.keys().find(|k| **k == neighbor_text).unwrap();
            if let Some(cycle_at) = dfs_find_cycle(neighbor, graph, visited, on_path, path) {
                return Some(cycle_at);
            }
        }
    }
    path.pop();
    on_path.remove(node);
    None
}

#[cfg(test)]
mod tests {
    use super::{all_effect_names, check_prompt_composition};
    use crate::DocumentOrigin;
    use crate::finding::messages;
    use electricity_value::{Dict, Value};
    use indexmap::IndexMap;
    use std::collections::BTreeSet;
    use std::path::PathBuf;

    fn origin() -> DocumentOrigin {
        DocumentOrigin::File {
            document_dir: PathBuf::from("/doc"),
            confinement_root: PathBuf::from("/doc"),
        }
    }

    fn sibling_warnings(doc: &Value, declared: &IndexMap<String, String>) -> Vec<String> {
        messages(super::tree_sibling_warnings(doc, &origin(), declared))
    }

    fn names(items: &[&str]) -> BTreeSet<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    fn effect_with(name: Value, children: &[(&str, Vec<Value>)]) -> Value {
        let mut dict = Dict::new();
        dict.insert(Value::Str("name".to_string()), name);
        for (field, items) in children {
            dict.insert(Value::Str((*field).to_string()), Value::List(items.clone()));
        }
        Value::Dict(dict)
    }

    fn effect(name: &str, etype: &str, extra: Vec<(&str, Value)>) -> Value {
        let mut dict = Dict::new();
        dict.insert(Value::Str("name".to_string()), Value::Str(name.to_string()));
        dict.insert(
            Value::Str("type".to_string()),
            Value::Str(etype.to_string()),
        );
        for (k, v) in extra {
            dict.insert(Value::Str(k.to_string()), v);
        }
        Value::Dict(dict)
    }

    fn document(effects: Vec<Value>) -> Value {
        let mut dict = Dict::new();
        dict.insert(Value::Str("effects".to_string()), Value::List(effects));
        Value::Dict(dict)
    }

    fn template_effect(name: &str, etype: &str, template: &str) -> Value {
        effect(
            name,
            etype,
            vec![("template", Value::Str(template.to_string()))],
        )
    }

    fn declared(pairs: &[(&str, &str)]) -> IndexMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn document_without_prompts_or_partials_passes_through() {
        let doc = document(vec![template_effect("a", "yield", "plain text")]);
        assert_eq!(
            check_prompt_composition(&doc, &IndexMap::new(), &origin()),
            Ok(())
        );
    }

    #[test]
    fn declared_prompt_referencing_an_unknown_name_fails() {
        let doc = document(vec![]);
        let decl = declared(&[("greeting", "hi {{> nope}}")]);
        let err = check_prompt_composition(&doc, &decl, &origin()).unwrap_err();
        assert_eq!(
            err.0,
            "Prompt composition errors:\n  - prompts.greeting: '{{> nope}}' does \
             not name a declared prompt or effect."
        );
    }

    #[test]
    fn yield_effect_is_a_valid_bare_reference() {
        let doc = document(vec![
            template_effect("hook", "yield", "hooked"),
            template_effect("body", "yield", "{{> hook}}"),
        ]);
        assert_eq!(
            check_prompt_composition(&doc, &IndexMap::new(), &origin()),
            Ok(())
        );
    }

    #[test]
    fn text_prompt_effect_is_a_valid_bare_reference() {
        let doc = document(vec![
            template_effect("hook", "prompt", "hooked"),
            template_effect("body", "yield", "{{> hook}}"),
        ]);
        assert_eq!(
            check_prompt_composition(&doc, &IndexMap::new(), &origin()),
            Ok(())
        );
    }

    #[test]
    fn non_text_effect_reference_fails() {
        let doc = document(vec![
            effect("t1", "tool", vec![]),
            template_effect("body", "yield", "{{> t1}}"),
        ]);
        let err = check_prompt_composition(&doc, &IndexMap::new(), &origin()).unwrap_err();
        assert_eq!(
            err.0,
            "Prompt composition errors:\n  - effects[1]: '{{> t1}}' names effect \
             't1' (type 'tool'), which is neither a 'yield' nor a text 'prompt'."
        );
    }

    #[test]
    fn json_prompt_is_not_text_producing() {
        let mut t1 = effect(
            "t1",
            "prompt",
            vec![
                ("template", Value::Str("x".to_string())),
                ("prompt_type", Value::Str("json".to_string())),
            ],
        );
        let _ = &mut t1;
        let doc = document(vec![t1, template_effect("body", "yield", "{{> t1}}")]);
        let err = check_prompt_composition(&doc, &IndexMap::new(), &origin()).unwrap_err();
        assert!(err.0.contains("neither a 'yield' nor a text 'prompt'"));
    }

    #[test]
    fn declared_prompt_and_effect_name_collide() {
        let doc = document(vec![template_effect("greeting", "yield", "x")]);
        let decl = declared(&[("greeting", "hi")]);
        let err = check_prompt_composition(&doc, &decl, &origin()).unwrap_err();
        assert_eq!(
            err.0,
            "Prompt composition errors:\n  - 'greeting' is both a declared prompt \
             and an effect name — '{{> greeting}}' would be ambiguous."
        );
    }

    #[test]
    fn cycle_among_declared_prompts_is_reported() {
        let decl = declared(&[("a", "{{> b}}"), ("b", "{{> a}}")]);
        let doc = document(vec![]);
        let err = check_prompt_composition(&doc, &decl, &origin()).unwrap_err();
        assert_eq!(
            err.0,
            "Prompt composition errors:\n  - cycle among declared prompts: a -> b -> a"
        );
    }

    #[test]
    fn invalid_partial_name_is_rejected() {
        let doc = document(vec![template_effect("a", "yield", "{{> 1bad}}")]);
        let err = check_prompt_composition(&doc, &IndexMap::new(), &origin()).unwrap_err();
        assert_eq!(
            err.0,
            "Prompt composition errors:\n  - effects[0]: '{{> 1bad}}' is not a valid name."
        );
    }

    #[test]
    fn set_delimiter_inside_a_declared_prompt_is_rejected() {
        let decl = declared(&[("a", "{{=<% %>=}}")]);
        let doc = document(vec![]);
        let err = check_prompt_composition(&doc, &decl, &origin()).unwrap_err();
        assert_eq!(
            err.0,
            "Prompt composition errors:\n  - prompts.a: '{{=...=}}' (set-delimiter) \
             is not allowed inside a declared prompt — it would change the \
             delimiters of the template that includes it."
        );
    }

    #[test]
    fn malformed_declared_prompt_is_reported_as_its_own_error() {
        let decl = declared(&[("a", "{{#open}}")]);
        let doc = document(vec![]);
        let err = check_prompt_composition(&doc, &decl, &origin()).unwrap_err();
        assert!(
            err.0.contains("prompts.a: malformed Mustache template:"),
            "unexpected error: {}",
            err.0
        );
    }

    #[test]
    fn bare_reference_does_not_cross_a_named_if_boundary() {
        let then_branch = vec![template_effect("inner", "yield", "hi")];
        let mut branch = effect("branch", "if", vec![]);
        branch
            .as_dict_mut()
            .unwrap()
            .insert(Value::Str("then".to_string()), Value::List(then_branch));
        let doc = document(vec![
            branch,
            template_effect("outer", "yield", "{{> inner}}"),
        ]);
        let err = check_prompt_composition(&doc, &IndexMap::new(), &origin()).unwrap_err();
        assert_eq!(
            err.0,
            "Prompt composition errors:\n  - effects[1]: '{{> inner}}' does not \
             name a declared prompt or effect."
        );
    }

    #[test]
    fn dotted_reference_reaches_into_a_named_if_from_anywhere() {
        let then_branch = vec![template_effect("inner", "yield", "hi")];
        let mut branch = effect("branch", "if", vec![]);
        branch
            .as_dict_mut()
            .unwrap()
            .insert(Value::Str("then".to_string()), Value::List(then_branch));
        let doc = document(vec![
            branch,
            template_effect("outer", "yield", "{{> branch.inner}}"),
        ]);
        assert_eq!(
            check_prompt_composition(&doc, &IndexMap::new(), &origin()),
            Ok(())
        );
    }

    #[test]
    fn a_sibling_inside_the_same_named_if_branch_can_bare_reference_another() {
        let then_branch = vec![
            template_effect("inner", "yield", "hi"),
            template_effect("inner2", "yield", "{{> inner}}"),
        ];
        let mut branch = effect("branch", "if", vec![]);
        branch
            .as_dict_mut()
            .unwrap()
            .insert(Value::Str("then".to_string()), Value::List(then_branch));
        let doc = document(vec![branch]);
        assert_eq!(
            check_prompt_composition(&doc, &IndexMap::new(), &origin()),
            Ok(())
        );
    }

    #[test]
    fn a_named_loops_body_stays_bare_visible_outside_it() {
        let body = vec![template_effect("inner", "yield", "hi")];
        let mut loop_effect = effect("myloop", "loop", vec![]);
        loop_effect
            .as_dict_mut()
            .unwrap()
            .insert(Value::Str("body".to_string()), Value::List(body));
        let doc = document(vec![
            loop_effect,
            template_effect("outer", "yield", "{{> inner}}"),
        ]);
        assert_eq!(
            check_prompt_composition(&doc, &IndexMap::new(), &origin()),
            Ok(())
        );
    }

    #[test]
    fn a_missing_dotted_segment_under_a_named_if_is_an_unknown_name() {
        let then_branch = vec![template_effect("inner", "yield", "hi")];
        let mut branch = effect("branch", "if", vec![]);
        branch
            .as_dict_mut()
            .unwrap()
            .insert(Value::Str("then".to_string()), Value::List(then_branch));
        let doc = document(vec![
            branch,
            template_effect("outer", "yield", "{{> branch.missing}}"),
        ]);
        let err = check_prompt_composition(&doc, &IndexMap::new(), &origin()).unwrap_err();
        assert_eq!(
            err.0,
            "Prompt composition errors:\n  - effects[1]: '{{> branch.missing}}' \
             does not name a declared prompt or effect."
        );
    }

    #[test]
    fn a_dotted_reference_past_an_untracked_container_is_trusted() {
        let body = vec![template_effect("inner", "yield", "hi")];
        let mut loop_effect = effect("myloop", "loop", vec![]);
        loop_effect
            .as_dict_mut()
            .unwrap()
            .insert(Value::Str("body".to_string()), Value::List(body));
        let doc = document(vec![
            loop_effect,
            template_effect("outer", "yield", "{{> myloop.whatever}}"),
        ]);
        assert_eq!(
            check_prompt_composition(&doc, &IndexMap::new(), &origin()),
            Ok(())
        );
    }

    #[test]
    fn forward_reference_to_a_later_sibling_resolves() {
        let doc = document(vec![
            template_effect("first", "yield", "{{> second}}"),
            template_effect("second", "yield", "hi"),
        ]);
        assert_eq!(
            check_prompt_composition(&doc, &IndexMap::new(), &origin()),
            Ok(())
        );
    }

    #[test]
    fn declared_prompt_wins_over_a_same_named_effect_without_double_reporting() {
        // The collision is already reported once by the overlap check;
        // `check_name` must not also report a "does not name" error for
        // the same reference.
        let doc = document(vec![template_effect("greeting", "yield", "x")]);
        let decl = declared(&[("greeting", "hi")]);
        let referencing = document(vec![template_effect("ref", "yield", "{{> greeting}}")]);
        let mut combined_effects = match &referencing {
            Value::Dict(d) => match d.get(&Value::Str("effects".to_string())).unwrap() {
                Value::List(items) => items.clone(),
                _ => unreachable!(),
            },
            _ => unreachable!(),
        };
        combined_effects.extend(match &doc {
            Value::Dict(d) => match d.get(&Value::Str("effects".to_string())).unwrap() {
                Value::List(items) => items.clone(),
                _ => unreachable!(),
            },
            _ => unreachable!(),
        });
        let combined = document(combined_effects);
        let err = check_prompt_composition(&combined, &decl, &origin()).unwrap_err();
        assert_eq!(
            err.0,
            "Prompt composition errors:\n  - 'greeting' is both a declared prompt \
             and an effect name — '{{> greeting}}' would be ambiguous."
        );
    }

    #[test]
    fn dotted_reference_to_a_declared_prompt_is_rejected() {
        let doc = document(vec![template_effect("ref", "yield", "{{> greeting.x}}")]);
        let decl = declared(&[("greeting", "hi")]);
        let err = check_prompt_composition(&doc, &decl, &origin()).unwrap_err();
        assert_eq!(
            err.0,
            "Prompt composition errors:\n  - effects[0]: '{{> greeting.x}}' names \
             declared prompt 'greeting', which has no nested state — a declared \
             prompt is plain text, never dotted."
        );
    }

    #[test]
    fn collects_names_nested_under_if_loop_dynamic_and_finally() {
        let a = effect_with(
            Value::Str("a".to_string()),
            &[
                ("then", vec![effect_with(Value::Str("b".to_string()), &[])]),
                ("else", vec![effect_with(Value::Str("c".to_string()), &[])]),
                ("body", vec![effect_with(Value::Str("d".to_string()), &[])]),
                (
                    "finally",
                    vec![effect_with(Value::Str("e".to_string()), &[])],
                ),
            ],
        );
        let mut doc = Dict::new();
        doc.insert(Value::Str("effects".to_string()), Value::List(vec![a]));
        doc.insert(
            Value::Str("finally".to_string()),
            Value::List(vec![effect_with(Value::Str("f".to_string()), &[])]),
        );

        let result = all_effect_names(&Value::Dict(doc));

        assert_eq!(result, names(&["a", "b", "c", "d", "e", "f"]));
    }

    #[test]
    fn non_string_and_empty_names_are_skipped() {
        let mut doc = Dict::new();
        doc.insert(
            Value::Str("effects".to_string()),
            Value::List(vec![
                effect_with(Value::Int(123.into()), &[]),
                effect_with(Value::Str(String::new()), &[]),
                effect_with(Value::Str("kept".to_string()), &[]),
            ]),
        );

        let result = all_effect_names(&Value::Dict(doc));

        assert_eq!(result, names(&["kept"]));
    }

    #[test]
    fn an_empty_effects_list_falls_back_to_steps() {
        let mut doc = Dict::new();
        doc.insert(Value::Str("effects".to_string()), Value::List(Vec::new()));
        doc.insert(
            Value::Str("steps".to_string()),
            Value::List(vec![effect_with(Value::Str("s".to_string()), &[])]),
        );

        let result = all_effect_names(&Value::Dict(doc));

        assert_eq!(result, names(&["s"]));
    }

    #[test]
    fn dotted_self_reference_from_inside_the_same_named_if_resolves() {
        // Regression for the dotted-lookup bug: `check_name`'s dotted
        // branch must resolve from the document root, not from the
        // current container -- otherwise `branch.inner`, referenced
        // from a sibling inside `branch` itself, wrongly reports
        // "does not name a declared prompt or effect".
        let then_branch = vec![
            template_effect("inner", "yield", "hi"),
            template_effect("inner2", "yield", "{{> branch.inner}}"),
        ];
        let mut branch = effect("branch", "if", vec![]);
        branch
            .as_dict_mut()
            .unwrap()
            .insert(Value::Str("then".to_string()), Value::List(then_branch));
        let doc = document(vec![branch]);
        assert_eq!(
            check_prompt_composition(&doc, &IndexMap::new(), &origin()),
            Ok(())
        );
    }

    #[test]
    fn dotted_self_reference_from_inside_a_named_dynamic_resolves() {
        let body = vec![
            template_effect("inner", "yield", "hi"),
            template_effect("inner2", "yield", "{{> loop_ns.inner}}"),
        ];
        let mut dynamic_effect = effect("loop_ns", "dynamic", vec![]);
        dynamic_effect
            .as_dict_mut()
            .unwrap()
            .insert(Value::Str("effects".to_string()), Value::List(body));
        let doc = document(vec![dynamic_effect]);
        assert_eq!(
            check_prompt_composition(&doc, &IndexMap::new(), &origin()),
            Ok(())
        );
    }

    #[test]
    fn dotted_reference_inside_a_named_if_to_a_non_root_name_is_rejected() {
        // The reverse direction of the same bug: a dotted name must
        // resolve from the root even when it happens to match a name
        // nested only inside the current container -- `inner` here is
        // `branch`'s own child, not a document-root name, so
        // `{{> inner.x}}` must be rejected even from right beside it.
        let then_branch = vec![
            template_effect("inner", "yield", "hi"),
            template_effect("inner2", "yield", "{{> inner.x}}"),
        ];
        let mut branch = effect("branch", "if", vec![]);
        branch
            .as_dict_mut()
            .unwrap()
            .insert(Value::Str("then".to_string()), Value::List(then_branch));
        let doc = document(vec![branch]);
        let err = check_prompt_composition(&doc, &IndexMap::new(), &origin()).unwrap_err();
        assert_eq!(
            err.0,
            "Prompt composition errors:\n  - effects[0].then[1]: '{{> inner.x}}' \
             does not name a declared prompt or effect."
        );
    }

    #[test]
    fn tool_params_partial_reference_is_checked() {
        let mut t1 = effect("t1", "tool", vec![]);
        let mut params = Dict::new();
        params.insert(
            Value::Str("command".to_string()),
            Value::Str("echo {{> nope}}".to_string()),
        );
        t1.as_dict_mut()
            .unwrap()
            .insert(Value::Str("params".to_string()), Value::Dict(params));
        let doc = document(vec![t1]);
        let err = check_prompt_composition(&doc, &IndexMap::new(), &origin()).unwrap_err();
        assert_eq!(
            err.0,
            "Prompt composition errors:\n  - effects[0]: '{{> nope}}' does not \
             name a declared prompt or effect."
        );
    }

    #[test]
    fn use_inputs_partial_reference_is_checked() {
        let mut u1 = effect("u1", "use", vec![]);
        let mut inputs = Dict::new();
        inputs.insert(
            Value::Str("x".to_string()),
            Value::Str("{{> nope}}".to_string()),
        );
        u1.as_dict_mut()
            .unwrap()
            .insert(Value::Str("inputs".to_string()), Value::Dict(inputs));
        let doc = document(vec![u1]);
        let err = check_prompt_composition(&doc, &IndexMap::new(), &origin()).unwrap_err();
        assert_eq!(
            err.0,
            "Prompt composition errors:\n  - effects[0]: '{{> nope}}' does not \
             name a declared prompt or effect."
        );
    }

    #[test]
    fn non_use_effects_inputs_field_is_not_composable() {
        // `inputs` on a prompt/yield effect is a prompt-local value
        // merged into context as-is, never a template -- only a `use`
        // effect's own `inputs` are rendered/scanned.
        let mut p1 = template_effect("p1", "yield", "hi");
        let mut inputs = Dict::new();
        inputs.insert(
            Value::Str("x".to_string()),
            Value::Str("{{> nope}}".to_string()),
        );
        p1.as_dict_mut()
            .unwrap()
            .insert(Value::Str("inputs".to_string()), Value::Dict(inputs));
        let doc = document(vec![p1]);
        assert_eq!(
            check_prompt_composition(&doc, &IndexMap::new(), &origin()),
            Ok(())
        );
    }

    #[test]
    fn prompt_scalar_field_partial_reference_is_checked() {
        let mut p1 = effect("p1", "reflector", vec![]);
        p1.as_dict_mut().unwrap().insert(
            Value::Str("prompt".to_string()),
            Value::Str("hi {{> nope}}".to_string()),
        );
        let doc = document(vec![p1]);
        let err = check_prompt_composition(&doc, &IndexMap::new(), &origin()).unwrap_err();
        assert_eq!(
            err.0,
            "Prompt composition errors:\n  - effects[0]: '{{> nope}}' does not \
             name a declared prompt or effect."
        );
    }

    #[test]
    fn a_declared_prompt_nested_past_the_depth_limit_is_not_a_compile_time_error() {
        // Circuitry has no section-depth limit at all; electricity's
        // own render-time limit (MAX_SECTION_DEPTH) is the documented
        // #403 divergence -- reporting it here would make this check
        // stricter than Circuitry's own, exactly like `template_syntax_
        // error`'s own `Depth` handling.
        let n = electricity_template::MAX_SECTION_DEPTH + 1;
        let open: String = (0..n).map(|_| "{{#a}}").collect();
        let close: String = (0..n).map(|_| "{{/a}}").collect();
        let text = format!("{open}x{close}");
        let decl = declared(&[("deep", text.as_str())]);
        let doc = document(vec![]);
        assert_eq!(check_prompt_composition(&doc, &decl, &origin()), Ok(()));
    }

    #[test]
    fn a_repeated_partial_reference_in_one_text_is_reported_once() {
        let doc = document(vec![template_effect("a", "yield", "{{> nope}} {{> nope}}")]);
        let err = check_prompt_composition(&doc, &IndexMap::new(), &origin()).unwrap_err();
        assert_eq!(
            err.0,
            "Prompt composition errors:\n  - effects[0]: '{{> nope}}' does not \
             name a declared prompt or effect."
        );
    }

    #[test]
    fn a_text_that_is_quoted_names_nothing() {
        let quoted = electricity_template::as_template("{{> nope}} {{doc}} {{", false);
        let doc = document(vec![template_effect(
            "a",
            "yield",
            &format!("{quoted}{{{{x}}}}"),
        )]);
        let decl = declared(&[("intro", quoted.as_str())]);
        assert_eq!(check_prompt_composition(&doc, &decl, &origin()), Ok(()));

        let other = format!("{quoted}{{{{=<% %>=}}}}");
        let err = check_prompt_composition(&doc, &declared(&[("intro", &other)]), &origin());
        assert!(
            err.unwrap_err()
                .0
                .contains("(set-delimiter) is not allowed")
        );

        let steps = "- {type: yield, name: a, template: '{{x}}'}\n- {type: yield, name: b, \
                     template: '{{y}}'}";
        let steps =
            super::inline_as_written(&electricity_template::as_template(steps, false)).unwrap();
        assert_eq!(steps.as_list().unwrap().len(), 2);
    }

    #[test]
    fn a_lone_unmatched_brace_inside_a_partial_tag_is_plain_text_not_an_error() {
        // `_PARTIAL_TAG`'s own `[^}]*` capture group can only extend up
        // to the first literal `}`, so `{{>a}b}}` never closes as a
        // partial at all (the single `}` after `a` isn't doubled) --
        // Python's regex simply doesn't match here, so `cof check`
        // passes this template untouched. A naive `find("}}")` would
        // instead treat the trailing `}}` as the close and extract the
        // invalid name `"a}b"`.
        let doc = document(vec![template_effect("a", "yield", "{{>a}b}}")]);
        assert_eq!(
            check_prompt_composition(&doc, &IndexMap::new(), &origin()),
            Ok(())
        );
    }

    #[test]
    fn a_truthy_non_string_effect_type_is_stringified_in_the_error_message() {
        // `str(effect.get("type") or "").strip().lower()`: a truthy
        // non-string `type` (an int, say) is still stringified by
        // Python's own `str()`, not collapsed to `""` the way a falsy
        // one (`0`, `None`, missing) is.
        let mut t1 = effect("t1", "placeholder", vec![]);
        t1.as_dict_mut()
            .unwrap()
            .insert(Value::Str("type".to_string()), Value::Int(5.into()));
        let doc = document(vec![t1, template_effect("body", "yield", "{{> t1}}")]);
        let err = check_prompt_composition(&doc, &IndexMap::new(), &origin()).unwrap_err();
        assert_eq!(
            err.0,
            "Prompt composition errors:\n  - effects[1]: '{{> t1}}' names effect \
             't1' (type '5'), which is neither a 'yield' nor a text 'prompt'."
        );
    }

    fn document_with_flow(flow: &str, effects: Vec<Value>) -> Value {
        let mut doc = document(effects);
        doc.as_dict_mut()
            .unwrap()
            .insert(Value::Str("flow".to_string()), Value::Str(flow.to_string()));
        doc
    }

    #[test]
    fn tree_sibling_warnings_direct_siblings() {
        let doc = document_with_flow(
            "tree",
            vec![
                template_effect("a", "yield", "hello"),
                template_effect("b", "yield", "{{> a}}"),
            ],
        );
        let warnings = sibling_warnings(&doc, &IndexMap::new());
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("effects[1]"));
        assert!(warnings[0].contains("'{{> a}}'"));
        assert!(warnings[0].contains("flow: tree"));
    }

    #[test]
    fn tree_sibling_warnings_chain_siblings_are_silent() {
        let doc = document_with_flow(
            "chain",
            vec![
                template_effect("a", "yield", "hello"),
                template_effect("b", "yield", "{{> a}}"),
            ],
        );
        assert_eq!(
            sibling_warnings(&doc, &IndexMap::new()),
            Vec::<String>::new()
        );
    }

    #[test]
    fn tree_sibling_warnings_default_flow_is_chain() {
        let doc = document(vec![
            template_effect("a", "yield", "hello"),
            template_effect("b", "yield", "{{> a}}"),
        ]);
        assert_eq!(
            sibling_warnings(&doc, &IndexMap::new()),
            Vec::<String>::new()
        );
    }

    #[test]
    fn tree_sibling_warnings_nested_under_a_tree_sibling_also_warns() {
        let mut wrapper = effect("wrapper", "dynamic", vec![]);
        wrapper.as_dict_mut().unwrap().insert(
            Value::Str("effects".to_string()),
            Value::List(vec![template_effect("b", "yield", "{{> a}}")]),
        );
        let doc = document_with_flow(
            "tree",
            vec![template_effect("a", "yield", "hello"), wrapper],
        );
        let warnings = sibling_warnings(&doc, &IndexMap::new());
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("effects[1].effects[0]"));
    }

    #[test]
    fn tree_sibling_warnings_an_enclosing_container_that_already_finished_is_fine() {
        let mut wrapper = effect("wrapper", "dynamic", vec![]);
        wrapper.as_dict_mut().unwrap().insert(
            Value::Str("flow".to_string()),
            Value::Str("tree".to_string()),
        );
        wrapper.as_dict_mut().unwrap().insert(
            Value::Str("effects".to_string()),
            Value::List(vec![template_effect("a", "yield", "hello")]),
        );
        let doc = document_with_flow(
            "chain",
            vec![
                wrapper,
                template_effect("after", "yield", "{{> wrapper.a}}"),
            ],
        );
        assert_eq!(
            sibling_warnings(&doc, &IndexMap::new()),
            Vec::<String>::new()
        );
    }

    #[test]
    fn tree_sibling_warnings_a_loops_own_body_is_always_sequential() {
        let body = vec![
            template_effect("step1", "yield", "first"),
            template_effect("step2", "yield", "{{> step1}}"),
        ];
        let mut loop_effect = effect("numbers", "loop", vec![]);
        loop_effect.as_dict_mut().unwrap().insert(
            Value::Str("flow".to_string()),
            Value::Str("tree".to_string()),
        );
        loop_effect
            .as_dict_mut()
            .unwrap()
            .insert(Value::Str("body".to_string()), Value::List(body));
        let doc = document(vec![loop_effect]);
        assert_eq!(
            sibling_warnings(&doc, &IndexMap::new()),
            Vec::<String>::new()
        );
    }

    #[test]
    fn tree_sibling_warnings_a_loop_body_step_referencing_a_tree_sibling_still_warns() {
        let mut loop_effect = effect("numbers", "loop", vec![]);
        loop_effect.as_dict_mut().unwrap().insert(
            Value::Str("body".to_string()),
            Value::List(vec![template_effect("step1", "yield", "{{> a}}")]),
        );
        let doc = document_with_flow(
            "tree",
            vec![template_effect("a", "yield", "hello"), loop_effect],
        );
        let warnings = sibling_warnings(&doc, &IndexMap::new());
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("effects[1].body[0]"));
    }

    #[test]
    fn tree_sibling_warnings_finally_always_runs_after_the_whole_of_effects() {
        let mut wrapper = effect("wrapper", "dynamic", vec![]);
        wrapper.as_dict_mut().unwrap().insert(
            Value::Str("finally".to_string()),
            Value::List(vec![template_effect("cleanup", "yield", "{{> a}}")]),
        );
        let doc = document_with_flow(
            "tree",
            vec![template_effect("a", "yield", "hello"), wrapper],
        );
        let warnings = sibling_warnings(&doc, &IndexMap::new());
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("effects[1].finally[0]"));
    }

    #[test]
    fn tree_sibling_warnings_unresolved_names_are_silently_skipped() {
        let doc = document_with_flow("tree", vec![template_effect("a", "yield", "{{> nope}}")]);
        assert_eq!(
            sibling_warnings(&doc, &IndexMap::new()),
            Vec::<String>::new()
        );
    }

    #[test]
    fn tree_sibling_warnings_tree_siblings_inside_a_nested_dynamic_still_warn_via_dotted_name() {
        let mut wrapper = effect("wrapper", "dynamic", vec![]);
        wrapper.as_dict_mut().unwrap().insert(
            Value::Str("flow".to_string()),
            Value::Str("tree".to_string()),
        );
        wrapper.as_dict_mut().unwrap().insert(
            Value::Str("effects".to_string()),
            Value::List(vec![
                template_effect("b", "yield", "{{> a}}"),
                template_effect("c", "yield", "{{> wrapper.b}}"),
            ]),
        );
        let doc = document_with_flow(
            "chain",
            vec![template_effect("a", "yield", "hello"), wrapper],
        );
        let warnings = sibling_warnings(&doc, &IndexMap::new());
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("effects[1].effects[1]"));
        assert!(warnings[0].contains("'wrapper.b'"));
        assert!(warnings[0].contains("wrapper"));
    }

    #[test]
    fn tree_sibling_warnings_a_bare_reference_resolves_to_the_outer_scope_not_a_same_named_inner_one()
     {
        let mut w = effect("w", "dynamic", vec![]);
        w.as_dict_mut().unwrap().insert(
            Value::Str("flow".to_string()),
            Value::Str("tree".to_string()),
        );
        w.as_dict_mut().unwrap().insert(
            Value::Str("effects".to_string()),
            Value::List(vec![
                template_effect("a", "yield", "x"),
                template_effect("b", "yield", "{{> a}}"),
            ]),
        );
        let doc = document(vec![template_effect("a", "yield", "hi"), w]);
        assert_eq!(
            sibling_warnings(&doc, &IndexMap::new()),
            Vec::<String>::new()
        );
    }

    #[test]
    fn tree_sibling_warnings_the_same_reused_name_warns_when_the_outer_scope_is_the_tree_one() {
        let mut w = effect("w", "dynamic", vec![]);
        w.as_dict_mut().unwrap().insert(
            Value::Str("flow".to_string()),
            Value::Str("chain".to_string()),
        );
        w.as_dict_mut().unwrap().insert(
            Value::Str("effects".to_string()),
            Value::List(vec![
                template_effect("a", "yield", "x"),
                template_effect("b", "yield", "{{> a}}"),
            ]),
        );
        let doc = document_with_flow("tree", vec![template_effect("a", "yield", "hi"), w]);
        let warnings = sibling_warnings(&doc, &IndexMap::new());
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("effects[1].effects[1]"));
    }

    #[test]
    fn tree_sibling_warnings_a_reflectors_own_flow_tree_children_warn_too() {
        let plan = effect(
            "plan",
            "reflector",
            vec![
                ("flow", Value::Str("tree".to_string())),
                (
                    "effects",
                    Value::List(vec![
                        template_effect("a", "yield", "hello"),
                        template_effect("b", "yield", "{{> a}}"),
                    ]),
                ),
            ],
        );
        let doc = document(vec![plan]);
        let warnings = sibling_warnings(&doc, &IndexMap::new());
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("effects[0].effects[1]"));
        assert!(warnings[0].contains("reflector"));
    }

    #[test]
    fn tree_sibling_warnings_a_reflectors_own_children_stay_bare_visible_at_its_own_level() {
        let plan = effect(
            "plan",
            "reflector",
            vec![(
                "effects",
                Value::List(vec![template_effect("a", "yield", "hello")]),
            )],
        );
        let doc = document_with_flow(
            "tree",
            vec![plan, template_effect("after", "yield", "{{> a}}")],
        );
        let warnings = sibling_warnings(&doc, &IndexMap::new());
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("effects[1]"));
    }

    #[test]
    fn tree_sibling_warnings_strategy_is_honored_as_a_flow_alias_for_tree() {
        let mut doc = document(vec![
            template_effect("a", "yield", "hello"),
            template_effect("b", "yield", "{{> a}}"),
        ]);
        doc.as_dict_mut().unwrap().insert(
            Value::Str("strategy".to_string()),
            Value::Str("tree".to_string()),
        );
        let warnings = sibling_warnings(&doc, &IndexMap::new());
        assert_eq!(warnings.len(), 1);
    }

    #[test]
    fn tree_sibling_warnings_an_empty_effects_list_falls_through_to_steps() {
        let mut doc = document_with_flow("tree", vec![]);
        doc.as_dict_mut().unwrap().insert(
            Value::Str("steps".to_string()),
            Value::List(vec![
                template_effect("a", "yield", "hello"),
                template_effect("b", "yield", "{{> a}}"),
            ]),
        );
        let warnings = sibling_warnings(&doc, &IndexMap::new());
        assert_eq!(warnings.len(), 1);
    }

    #[test]
    fn tree_sibling_warnings_a_reference_reached_only_through_a_declared_prompt_still_warns() {
        let doc = document_with_flow(
            "tree",
            vec![
                template_effect("a", "yield", "hello"),
                template_effect("b", "yield", "{{> intro}}"),
            ],
        );
        let prompts = declared(&[("intro", "before: {{> a}}")]);
        let warnings = sibling_warnings(&doc, &prompts);
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("effects[1]"));
        assert!(warnings[0].contains("'a'"));
    }
}
