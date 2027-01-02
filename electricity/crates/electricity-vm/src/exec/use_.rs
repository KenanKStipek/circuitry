//! `use` effect execution (`core/use.py::UseRuntime.execute`) --
//! issue #469. A child orchestration, loaded from a `path:`, looked up in a
//! library by a `ref:` or rendered from `inline:`, runs isolated ([`run_isolated`], shared
//! with decomposition) and its outputs are mapped back
//! under the parent node in one of three modes (explicit `outputs:`,
//! auto-generated from the child's own `interface.outputs`, or full
//! passthrough of the child's own `prime` children).
//!
//! **Child observability.** [`run_isolated_inner`] (this file's own
//! private half of [`run_isolated`], not just a thin pass-through --
//! see that function's own doc comment for why) wraps whatever
//! [`RunObserver`] it is handed in a [`ChildObserver`] before ever
//! calling [`crate::exec::dynamic::execute_dynamic`] with it: every
//! child effect path the child's own execution reports is already
//! correctly namespaced under the parent (`Frame::nested`/
//! `Frame::effect_path`, threaded through *frame* -- no path rewriting
//! of its own is needed here), but the child *root*'s own
//! `effect_start`/`effect_complete` pair resolves to exactly the same
//! path the `use` effect's own node already represents
//! (`frame.effect_path(&EffectPath::root())`, the same composition
//! `Frame::nested`'s own doc comment and tests pin), so forwarding it
//! too would duplicate that node's own start/end pair
//! (`core/use.py:43-56`'s own `_relative_child_path`/
//! `_namespaced_effect_cb`, `None` for the child root specifically).
//! [`ChildObserver`] drops exactly that one pair and forwards every
//! other hook unchanged -- including a nested child's own
//! `register_child_graft`/`clear_graft` calls, which already compose
//! correctly without any extra work here, since each nests at its own,
//! deeper `Frame::effect_path`.
//!
//! [`run_isolated_inner`] registers the child's own live root with the
//! *parent* observer exactly once, before the child's own execution
//! ever starts ([`RunObserver::register_child_graft`]) -- `core/
//! use.py::_child_on_write`/`_grafted_snapshot`'s own seam (#462's
//! `graft_child_write`/`clear_graft` hooks, reshaped by issue #662 into
//! a one-time registration rather than a per-write push), so a
//! live-state mirror can read the child's own current content lazily,
//! straight off that root, every time it actually publishes, rather
//! than from a snapshot [`ChildObserver::write`] pushed up front. It
//! clears that graft ([`RunObserver::clear_graft`]) the moment the
//! child's own execution finishes, success or failure, before
//! [`run_isolated`] ever returns to its caller -- so [`execute_use`]'s
//! own merge write always lands after the graft is gone, never racing
//! it. This is generic to *any* [`run_isolated`] caller (`use`
//! and decomposition): both need the identical "a
//! child root's own pair is a duplicate; the parent should see the
//! child's own running state" behaviour, so it lives here rather than
//! being re-derived once per caller.
//!
//! [`run_isolated_inner`] (not [`run_isolated`] itself) is what
//! [`execute_use`] actually calls: it hands back the child [`Store`]
//! *and* the run's own verdict as two separate values, rather than
//! losing the (possibly partially populated) store the moment
//! execution fails the way [`run_isolated`]'s own `Result<Store,
//! VmError>` return type would. `core/use.py`'s own `child_store`
//! local variable keeps pointing at the same, now partially-written
//! `Store` object regardless of whether `DynamicRuntime.execute`
//! raised (Python's references survive an exception; Rust's owned
//! return value does not) -- `meta.child_errors`/`record_children`'s
//! own "graft whatever the child produced" rule (both of which recover
//! state from a *failed* child run, not just a successful one) need
//! exactly that same partial store back, so [`execute_use`] calls the
//! private two-value helper directly instead of the public,
//! single-value wrapper it hands to every other caller (M1-L2
//! included). [`run_isolated`]'s own public signature is unchanged
//! either way -- this is purely an internal split of its own body.
//!
//! **Seam note.** `electricity_compiler::pipeline::apply_declared_inputs`
//! (the top-level `-e` path's own default-fill/require/coerce mutation,
//! `core/interface_inputs.py::check_interface_inputs`'s real body) was
//! `fn`, not `pub fn` -- widened to `pub` (and re-exported) rather than
//! duplicated a second time here, since this module's own `interface.
//! inputs` check against a `use` child's rendered inputs is exactly the
//! same mutation against a different *namespace* (rendered inputs, not
//! the CLI `-e` text-only one `build_input_namespace`'s own preamble
//! builds) -- a minimal, additive visibility change, not a reshape of its behaviour.

use super::ended::{CUT_OFF, note_cut_off};
use super::resume::{Level, Resume};
use super::stop::StopAfter;
use crate::adapter::{Adapter, SetTimeout};
use crate::exec::child_templates::{Around, render_child_document, render_child_text};
use crate::exec::live_scope::LiveRoot;
use crate::exec::prompt::{allowed_adapters, is_unbuildable};
use crate::exec::{CtxChain, key, store_err};
use crate::observer::{InstanceId, ProgressData};
use crate::params::ParamsCtx;
use crate::rewind::{Child, ChildLoader};
use crate::store::{Slot, node_from_entries};
use crate::{CancellationToken, Frame, NodeRef, RunContext, RunObserver, Store, VmError};
use electricity_bytecode::{
    EffectPath, ExpectCondition, OnError, Op, Program, ResumeMode, UseOp, UseSource,
};
use electricity_compiler::library_sources::{Entry, Registry};
use electricity_compiler::prompt_files::leads_into;
use electricity_compiler::use_children::{
    NamedUse, find_file, find_orchestration_file, is_surely_a_path, not_found_message,
    ref_not_found_message, two_files_warning,
};
use electricity_compiler::{bundled, document_rules, library};
use electricity_config::default_models;
use electricity_value::pycompat::{PyExc, py_strip};
use electricity_value::{Dict, Value};
use indexmap::IndexMap;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::rc::Rc;

/// `core/use.py`'s own `_CHILD_ROOT`.
const CHILD_ROOT: &str = "prime";

fn now_iso() -> Value {
    Value::Str(now_text())
}

fn now_text() -> String {
    use chrono::SecondsFormat;
    chrono::Utc::now().to_rfc3339_opts(SecondsFormat::Micros, false)
}

/// Python truthiness, for the handful of raw config/interface values
/// this file reads directly off an uncompiled [`Value`] (`runtime.
/// state.record_children`, a `required:`/interface-outputs entry, a
/// child's own `meta.error`).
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

fn pop_leaf(node: &NodeRef, key: &str) {
    node.borrow_mut().shift_remove(&Value::Str(key.to_string()));
}

fn set_leaf(store: &Store, node: &NodeRef, key: &str, value: Value) {
    store.set_leaf(node, Value::Str(key.to_string()), value);
}

/// *node*'s own *key*, materialized (`Value::None` when absent) --
/// `core/use.py`'s own plain `meta.get(key)`/`node[key]` reads, for
/// building a `meta.attempts` entry off keys [`attempt_once`] already
/// wrote onto *node* through the ordinary [`set_leaf`] path.
fn read_key(store: &Store, node: &NodeRef, key: &str) -> Value {
    let slot = node.borrow().get(&Value::Str(key.to_string())).cloned();
    match slot {
        None => Value::None,
        Some(Slot::Value(v)) => v,
        Some(Slot::Node(child)) => store.snapshot(&child),
    }
}

/// `core/use.py::_take_child_record`, used at the *start* of every
/// attempt but the first: drops every child effect a previous attempt
/// left under *node* -- everything but `value`/`meta` -- so this
/// attempt's own child run starts from a clean node rather than mixing
/// with whatever the last one left (issue #659). Safe against
/// [`crate::store::Node::watermark`]'s own invariant (`store.rs`'s own
/// doc comment): that invariant guards a `prime`/loop-name *container*
/// node some sibling step's own chain-flow overlay watermarks by entry
/// count, never an individual effect's own node like this one -- no
/// overlay is ever built with a `use` effect's own node as its
/// `fallback`.
fn clear_child_record(node: &NodeRef) {
    put_records(node, IndexMap::new());
    node.borrow_mut()
        .retain(|key, _| matches!(key, Value::Str(s) if s == "value" || s == "meta"));
}

/// What the first attempt of a `use` knows of the child that ran before.
enum ChildResume<'a> {
    No,
    Saved(&'a SavedChildRun),
    /// `--from` a step in it, of the document with this hash.
    At {
        sha256: Option<&'a str>,
        rest: Resume,
    },
}

/// `core/use.py::_SavedChildRun` (issue #727, #567): what a saved,
/// unfinished `use` node says about its child's last run -- `--resume`
/// continues inside the child only when it would run the same document
/// (`orchestration_sha256`) with the same inputs, compared through
/// [`saved_form`] (Python's own `_saved_form`'s equivalent: dict
/// equality is already order-insensitive on both sides, the same as
/// Python's own `==`, so the one real gap a JSON round trip closes
/// here is a `Date`/`DateTime`/`Bytes` value -- recorded as a saved
/// run's own `meta.inputs` can only ever be a JSON-native `Value`
/// (loaded back off a JSON `--state` file), but a freshly rendered
/// literal `inputs:` value, from the document's own YAML 1.1 syntax,
/// still can be one of those three), as the run that left the record;
/// a child whose output the `use`'s own `expect:` judged false runs
/// from its start too (reused whole, it would hand the same output to
/// the same check and fail again on every resume).
struct SavedChildRun {
    inputs: Value,
    orchestration_sha256: Value,
    expect_failed: bool,
    /// After a restart: what the `expect:` of this try had said already.
    expect: Option<Value>,
    /// Those that had failed before the one in which the run ended.
    attempts: Vec<Value>,
    /// What the `use` was told, and so its child.
    resume: Resume,
}

/// `core/use.py::_saved_form` -- *value* as it would read back from a
/// JSON `--state` file: every `Date`/`DateTime`/`Bytes` leaf (anywhere
/// in a `Dict`/`List`, however deep) replaced by the same string
/// [`electricity_json::writer`]'s own `DefaultStr` mode already writes
/// for it, everything else untouched. No `sort_keys` step of Python's
/// own version has anything to do here -- `Value::Dict`'s `PartialEq`
/// is already order-insensitive, matching Python dict equality.
fn saved_form(value: &Value) -> Value {
    match value {
        Value::Bytes(_) | Value::Date(_) | Value::DateTime(..) => Value::Str(value.py_str()),
        Value::List(items) => Value::List(items.iter().map(saved_form).collect()),
        Value::Dict(entries) => Value::Dict(
            entries
                .iter()
                .map(|(k, v)| (k.clone(), saved_form(v)))
                .collect(),
        ),
        _ => value.clone(),
    }
}

impl SavedChildRun {
    /// `core/use.py::_SavedChildRun.of`. `None` if nothing in *node* can be gone on with.
    /// A `use` that has ended keeps its child's steps only with *record_children* (or as
    /// its output). While it runs, the state has them in any case (#1230).
    fn of(
        store: &Store,
        node: &NodeRef,
        meta: &NodeRef,
        record_children: bool,
        resume: &Resume,
    ) -> Option<Self> {
        let has_ended = is_truthy(Some(&read_key(store, meta, "completed_at")));
        if has_ended && !record_children {
            return None;
        }
        let waited_for_next_attempt =
            !has_ended && is_truthy(Some(&read_key(store, meta, "error")));
        if waited_for_next_attempt {
            clear_child_record(node); // That one begins with nothing.
        }
        let expect = read_key(store, meta, "expect");
        let result = |it: &Dict| it.get(&Value::from("result")).cloned();
        let expect_failed = matches!(&expect, Value::Dict(it) if !is_truthy(result(it).as_ref()));
        let has_said = matches!(&expect, Value::Dict(it) if result(it).is_some());
        let after_restart = resume
            .try_since()
            .is_some_and(|since| !super::ended::of_earlier_try(store, meta, since));
        let attempts = match read_key(store, meta, "attempts") {
            Value::List(ref attempts) if !has_ended => attempts.clone(),
            _ => Vec::new(),
        };
        Some(SavedChildRun {
            inputs: read_key(store, meta, "inputs"),
            orchestration_sha256: read_key(store, meta, "orchestration_sha256"),
            expect_failed: expect_failed && !waited_for_next_attempt && !after_restart,
            expect: (after_restart && has_said && !waited_for_next_attempt).then_some(expect),
            resume: resume.clone(),
            attempts: attempts
                .into_iter()
                .filter(|each| matches!(each, Value::Dict(_)))
                .collect(),
        })
    }

    fn matches(&self, digest: &str, inputs: &Dict) -> bool {
        if self.expect_failed {
            return false;
        }
        if self.orchestration_sha256 != Value::Str(digest.to_string()) {
            return false;
        }
        saved_form(&self.inputs) == saved_form(&Value::Dict(inputs.clone()))
    }
}

/// `core/use.py::_CHILD_RECORDS`: what the `meta` of a `use` has of its child's root, where
/// the child's effects go into its node.
pub const CHILD_RECORDS: [&str; 4] = [
    "unnamed",
    "writes",
    "child_finished",
    super::dynamic::FAILED_BRANCHES,
];

fn records_of(node: &NodeRef) -> IndexMap<Value, Slot> {
    let Some(Slot::Node(meta)) = node.borrow().get(&key("meta")).cloned() else {
        return IndexMap::new();
    };
    let meta = meta.borrow();
    CHILD_RECORDS
        .into_iter()
        .filter_map(|name| meta.get(&key(name)).cloned().map(|slot| (key(name), slot)))
        .collect()
}

/// `core/use.py::_records_of_child`: whether the root of a child, whose `meta` is *meta*,
/// had finished, and the branches of its document need to know.
pub fn child_has_finished<T>(meta: &IndexMap<Value, T>, as_value: impl Fn(&T) -> Value) -> bool {
    let get = |name: &str| meta.get(&key(name)).map(&as_value);
    meta.contains_key(&key("writes"))
        && get("flow") == Some(Value::from("tree"))
        && is_truthy(get("completed_at").as_ref())
        && !is_truthy(get("error").as_ref())
}

/// `core/use.py::_put_records`, in the `meta` of the `use` *node*.
fn put_records(node: &NodeRef, records: IndexMap<Value, Slot>) {
    let Some(Slot::Node(meta)) = node.borrow().get(&key("meta")).cloned() else {
        return;
    };
    let mut meta = meta.borrow_mut();
    for name in CHILD_RECORDS {
        meta.shift_remove(&key(name));
    }
    meta.extend(records);
}

/// `core/use.py::_take_child_record`, in the form of a child's root -- every key but
/// `value`/`meta` *node* carries, removed and returned, preserving each one's own
/// [`Slot`] (a grafted loop's `last` stays an alias of its own sibling,
/// not a flattened copy -- see [`graft_child_record`]'s own doc
/// comment for why that identity matters).
fn take_child_record(node: &NodeRef) -> IndexMap<Value, Slot> {
    let keys: Vec<Value> = node
        .borrow()
        .iter()
        .filter(|(key, _)| !matches!(key, Value::Str(s) if s == "value" || s == "meta"))
        .map(|(key, _)| key.clone())
        .collect();
    let mut records = records_of(node);
    put_records(node, IndexMap::new());
    let had_finished = records.shift_remove(&key("child_finished"));
    if matches!(had_finished, Some(Slot::Value(Value::Bool(true)))) {
        records.insert(key("completed_at"), Slot::Value(Value::Bool(true)));
    }
    let meta = Slot::Node(node_from_entries(records));
    let mut taken = IndexMap::from([(key("meta"), meta)]);
    let mut node_map = node.borrow_mut();
    for key in keys {
        if let Some(slot) = node_map.shift_remove(&key) {
            taken.insert(key, slot);
        }
    }
    taken
}

/// `core/use.py::_child_record_copy` -- the child's effects as one
/// attempt left them, in the same saved form [`Store::saved`] gives a
/// live node (a named loop's own `last` as its `{"$ref": "iter_<N>"}`
/// reference, not the live node it aliases): a snapshot, not a
/// [`Slot::Node`] alias, so nothing a *later* attempt does to the real
/// child tree reaches an already-recorded entry.
fn child_record_value(store: &Store, child_prime: &NodeRef) -> Value {
    let mut saved = store.saved(child_prime);
    if let Value::Dict(dict) = &mut saved {
        dict.shift_remove(&Value::Str("value".to_string()));
        dict.shift_remove(&Value::Str("meta".to_string()));
    }
    saved
}

/// One `meta.attempts` entry -- `core/use.py::_attempt_entry`, same
/// keys, same order.
#[allow(clippy::too_many_arguments)]
fn attempt_entry(
    store: &Store,
    effect_node: &NodeRef,
    meta_node: &NodeRef,
    created_at: Value,
    completed_at: Value,
    error: Option<String>,
    children: Option<Value>,
) -> Value {
    let mut entry = Dict::new();
    entry.insert(Value::from("created_at"), created_at);
    entry.insert(Value::from("completed_at"), completed_at);
    entry.insert(Value::from("value"), read_key(store, effect_node, "value"));
    entry.insert(
        Value::from("error"),
        error.map(Value::Str).unwrap_or(Value::None),
    );
    entry.insert(
        Value::from("child_errors"),
        read_key(store, meta_node, "child_errors"),
    );
    entry.insert(Value::from("expect"), read_key(store, meta_node, "expect"));
    if let Some(children) = children {
        entry.insert(Value::from("children"), children);
    }
    Value::Dict(entry)
}

/// Gives the *observer* what the checks of this run's own *attempts* have spent, if one
/// asked a model. What the *earlier* ones spent is in the totals of the run that made them.
fn record_totals(
    store: &Store,
    meta_node: &NodeRef,
    attempts: &[Value],
    earlier: usize,
    observer: &dyn RunObserver,
) {
    let own = &attempts[earlier..];
    if !super::condition_model::attempts_report_expect_tokens(own) {
        return;
    }
    let mut meta = store.snapshot(meta_node);
    if let (true, Some(meta)) = (earlier > 0, meta.as_dict_mut()) {
        meta.insert(Value::from("attempts"), Value::List(own.to_vec()));
    }
    observer.record_totals(&meta);
}

/// `core/use.py::_write_attempts` -- `meta.attempts`, always written as
/// `meta`'s last key: both engines compare state by insertion order, so
/// this pops before it sets, exactly like [`pop_leaf`]+[`set_leaf`]
/// everywhere else in this module that must stay last (`retries_used`).
fn write_attempts(store: &Store, meta_node: &NodeRef, attempts: &[Value]) {
    pop_leaf(meta_node, "attempts");
    set_leaf(store, meta_node, "attempts", Value::List(attempts.to_vec()));
}

// `core/use.py::_resolve_reference` -- walks a dotted path through
// *ctx*. `crate::params::ParamsCtx::resolve_from` is the exact same
// walk (a mapping segment by exact key, a list segment by Python-
// style, negative-wrapping index, `None` on any missing key/out-of-
// range index/non-container segment) against any `ParamsCtx` -- a
// plain already-materialized `Value` or, since issue #463 (PR #482),
// a live `LiveRoot` -- so this module calls that shared
// primitive directly rather than keeping its own second copy of it;
// only the *caller's* contract around a `None` result (no `default:`,
// passed through rather than raised -- `crate::params`'s own doc
// comment) stays `use_.rs`'s own.

/// `"Orchestration {label} validation failed:\n  - ..."` -- the shape
/// both a file/legacy child's own structural errors and an unknown
/// `group:` reference share (`core/use.py:498-502`/`:898-902`). Not
/// `electricity_compiler::RunCheckError`'s own `Display` (that
/// variant's text has no *label* of its own -- the top-level document
/// is always "the" document being checked, where a `use` child's own
/// message must name which child).
/// A non-generated child's own enclosing-document ceiling (#772 rule 2):
/// recomputed fresh from its own text, fully resolved (host default/pin
/// included the same way the root document's own is) -- `core/use.py::
/// UseRuntime._check_generated_document`'s own `_fresh_ceiling` helper.
fn fresh_ceiling(
    document: &Value,
    runtime_config: &Value,
) -> (
    bool,
    std::collections::BTreeSet<String>,
    std::collections::BTreeSet<String>,
    String,
) {
    let host_pin = crate::generated_doc::host_shell_pin(runtime_config);
    (
        false,
        crate::generated_doc::static_tool_providers(document),
        crate::generated_doc::resolved_shell_allowlist(
            &crate::generated_doc::static_shell_allowed_commands(document),
            host_pin.as_ref(),
        ),
        String::new(),
    )
}

/// Python's own `repr(sorted(x))` for a set of plain strings -- single
/// quotes, exactly matching `f"{sorted(x)!r}"` for a `set[str]` of
/// provider names (every one of which is ASCII).
fn py_repr_sorted(items: &std::collections::BTreeSet<String>) -> String {
    let inner = items
        .iter()
        .map(|s| format!("'{s}'"))
        .collect::<Vec<_>>()
        .join(", ");
    format!("[{inner}]")
}

fn validation_failed_text(label: &str, errors: &[String]) -> String {
    let mut text = format!("Orchestration {label} validation failed:");
    for error in errors {
        text.push_str(&format!("\n  - {error}"));
    }
    text
}

/// `core/use.py::_clean_yaml_fences` -- moved to `electricity-yaml`
/// (issue #521, §2): `electricity-tools`'s own `validate_yaml` tool
/// needs it too, and that crate cannot depend on this one. Every
/// existing caller of `exec::use_::clean_yaml_fences` (this file's own
/// `load_child`, `tests/use_corpus.rs`) is unaffected.
pub use electricity_yaml::clean_yaml_fences;

/// `core/use.py::_validate_inline_yaml` -- `Ok(())` once *cleaned* (as
/// a parsed [`Value`]) is confirmed a mapping with an `effects` key and
/// passes `structural_errors`; `Err` the first violation's own text(s). Its
/// own paths lead from *folder*.
pub fn validate_inline_yaml(
    parsed: &Value,
    folder: Option<&Path>,
    runtime_config: &Value,
) -> Result<(), Vec<String>> {
    let Some(dict) = parsed.as_dict() else {
        return Err(vec![
            "Inline orchestration must be a YAML mapping with an 'effects' key.".to_string(),
        ]);
    };
    if !dict.contains_key(&Value::Str("effects".to_string())) {
        return Err(vec![
            "Inline orchestration is missing required 'effects' key.".to_string(),
        ]);
    }
    let mut errors = electricity_compiler::structural_errors(parsed);
    if errors.is_empty() {
        let came_in = library::came_in(runtime_config);
        errors = document_rules::inline_rule_errors(parsed, folder, came_in, Some(runtime_config));
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}

/// `hashlib.sha256(cleaned.encode("utf-8")).hexdigest()` -- the full
/// lowercase hex digest; [`Frame::push_use`]'s own identity is this
/// string's first 16 characters, applied by the caller.
/// `core/expect.py::expect_failure_summary`'s own model-mode half --
/// the CEL half is just `defn.expr`, used verbatim everywhere above.
/// Whitespace-collapsed and capped at 80 characters (Python's own
/// `collapsed[:80]` is a codepoint slice, matched here with `chars()`
/// rather than a byte slice).
fn expect_model_summary(source: &str) -> String {
    let collapsed = source.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.chars().count() <= 80 {
        collapsed
    } else {
        let truncated: String = collapsed.chars().take(80).collect();
        format!("{truncated}...")
    }
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    format!("{:x}", hasher.finalize())
}

/// `core/use.py::_canonical_json_digest` -- a reflector-generated
/// document's own `meta.orchestration_sha256` (#810): sha256 of its
/// canonical JSON text. Compact separators, and keys pre-sorted by
/// [`electricity_json::canonical_key_order`] (then written with
/// `sort_keys: false`, which only ever affects an unordered `Dict`,
/// never this one) so the digest never depends on the model's own key
/// order, matching on both engines. The ordering helper itself lives in
/// `electricity-json`, rather than a private copy here -- always this
/// JSON-text-then-type order, never `electricity`'s own `out.rs`
/// `--pretty`-only `pretty_key_order` (#778), so an existing plan's
/// digest never changes because of that issue.
pub fn canonical_json_digest(value: &Value) -> Result<String, String> {
    let ordered = electricity_json::canonical_key_order(value).map_err(|e| e.to_string())?;
    let mode = electricity_json::WriteMode {
        indent: None,
        sort_keys: false,
        ensure_ascii: false,
        separators: electricity_json::Separators::Compact,
    };
    let canonical =
        electricity_json::dumps_default_str(&ordered, mode).map_err(|e| e.to_string())?;
    Ok(sha256_hex(canonical.as_bytes()))
}

/// `core/outputs.py::normalize_one_output`, against a raw interface-
/// outputs *spec* value directly (not nested under an effect's own
/// `outputs:` key the way `electricity-compiler::compile::leaves`'s
/// own private copy is) -- this crate reads a *child*'s declared
/// `interface.outputs` at run time, long after that document compiled.
fn normalize_one_output_runtime(spec: &Value, context: &str, key: &str) -> Result<String, String> {
    match spec {
        Value::Str(s) => {
            let path = s.trim();
            if path.is_empty() {
                Err(format!(
                    "{context}: output '{key}' is an empty string. \
                     Give it a state path — {key}: {{path: prime.<effect>.value}}."
                ))
            } else {
                Ok(path.to_string())
            }
        }
        Value::Dict(d) => {
            let declared = d
                .get(&Value::Str("path".to_string()))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            match declared {
                Some(declared) => Ok(declared.to_string()),
                None => Err(format!(
                    "{context}: output '{key}' has no 'path'. \
                     Canonical form is {key}: {{path: prime.<effect>.value}} \
                     (the bare string {key}: prime.<effect>.value is also accepted)."
                )),
            }
        }
        other => Err(format!(
            "{context}: output '{key}' must be an object with a 'path' key \
             (canonical) or a bare state-path string (shorthand); got {}.",
            other.type_name()
        )),
    }
}

/// `core/outputs.py::normalize_outputs`, against the raw
/// `interface.outputs` value directly -- `None` for an absent/falsy
/// value, matching Python's own `if not raw: return None`.
pub fn normalize_outputs_runtime(
    raw: Option<&Value>,
    context: &str,
) -> Result<Option<IndexMap<String, String>>, String> {
    let Some(raw) = raw.filter(|v| is_truthy(Some(v))) else {
        return Ok(None);
    };
    let Value::Dict(dict) = raw else {
        return Err(format!(
            "{context}: outputs must be a mapping of name -> {{path: <state path>}}, not {}.",
            raw.type_name()
        ));
    };
    let mut normalized = IndexMap::new();
    for (key, spec) in dict {
        let key_str = match key {
            Value::Str(s) => s.clone(),
            other => other.py_str(),
        };
        normalized.insert(
            key_str.clone(),
            normalize_one_output_runtime(spec, context, &key_str)?,
        );
    }
    Ok(Some(normalized))
}

/// `core/use.py::_resolve_dot_path` -- a dict-only walk (never a list
/// index, unlike [`crate::params::ParamsCtx::resolve_from`]'s own
/// by-reference-input walk):
/// `Value::None` the moment any segment is missing or the current
/// value isn't a dict.
pub fn resolve_dot_path(state: &Value, dot_path: &str) -> Value {
    let mut current = state.clone();
    for part in dot_path.split('.') {
        let Some(next) = current
            .as_dict()
            .and_then(|d| d.get(&Value::Str(part.to_string())))
        else {
            return Value::None;
        };
        current = next.clone();
    }
    current
}

/// `core/use.py::_collect_child_errors` -- `{path, error}` for every
/// node anywhere under *node* whose own `meta.error` is truthy, walked
/// recursively through every nested container. *prefix* is the dotted
/// path built up so far; the child root itself reports as
/// [`CHILD_ROOT`] (`"prime"`), matching Python's own `prefix or
/// _CHILD_ROOT`.
pub fn collect_child_errors(node: &Value, prefix: &str) -> Vec<(String, Value)> {
    let mut errors = Vec::new();
    let Some(dict) = node.as_dict() else {
        return errors;
    };
    if let Some(meta) = dict
        .get(&Value::Str("meta".to_string()))
        .and_then(Value::as_dict)
    {
        let error = meta.get(&Value::Str("error".to_string()));
        if is_truthy(error) {
            let path = if prefix.is_empty() {
                CHILD_ROOT.to_string()
            } else {
                prefix.to_string()
            };
            errors.push((path, error.cloned().unwrap_or(Value::None)));
        }
    }
    for (key, value) in dict {
        let Value::Str(key_str) = key else { continue };
        if key_str == "value" || key_str == "meta" {
            continue;
        }
        if value.as_dict().is_some() {
            let child_prefix = if prefix.is_empty() {
                key_str.clone()
            } else {
                format!("{prefix}.{key_str}")
            };
            errors.extend(collect_child_errors(value, &child_prefix));
        }
    }
    errors
}

/// `core/use.py::_graft_child_record` -- every key of *child_prime*
/// except `value`/`meta` copied onto *node*, preserving node identity
/// (a [`Slot::Node`] copies as an `Rc` clone of the exact same live
/// child, not a flattened snapshot -- the same aliasing [`Store::
/// merge`]'s own doc comment explains matters for a loop's `last`).
pub fn graft_child_record(node: &NodeRef, child_prime: &NodeRef) {
    let entries: Vec<(Value, Slot)> = child_prime
        .borrow()
        .iter()
        .filter(|(key, _)| !matches!(key, Value::Str(s) if s == "value" || s == "meta"))
        .map(|(key, slot)| (key.clone(), slot.clone()))
        .collect();
    let mut node_map = node.borrow_mut();
    for (key, slot) in entries {
        node_map.insert(key, slot);
    }
    drop(node_map);
    let mut records = records_of(child_prime);
    if let Some(Slot::Node(meta)) = child_prime.borrow().get(&key("meta")) {
        let as_value = |slot: &Slot| match slot {
            Slot::Value(value) => value.clone(),
            Slot::Node(_) => Value::None, // None of the three that count.
        };
        if child_has_finished(&meta.borrow(), as_value) {
            records.insert(key("child_finished"), Slot::Value(Value::Bool(true)));
        }
    }
    put_records(node, records);
}

/// `allowlist_gate.py::allowed_adapters`/`allowed_tools`, against
/// `runtime_config._allowlists.{adapters,tools}` -- `None` (default
/// open) unless that entry is a list. `pub(crate)` (issue #521, §5):
/// `decompose::validate_plan`'s own allowlist check reads the same
/// `runtime_config` entry `_check_allowlists` does.
pub(crate) fn allowlist_names(runtime_config: &Value, key: &str) -> Option<Vec<String>> {
    let entry = runtime_config
        .as_dict()?
        .get(&Value::Str("_allowlists".to_string()))?
        .as_dict()?
        .get(&Value::Str(key.to_string()))?;
    match entry {
        Value::List(items) => Some(
            items
                .iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect(),
        ),
        _ => None,
    }
}

/// `core/concurrency.py::parse_concurrency_groups`'s own known-name
/// set, read off the run's already-merged `runtime_config` (the same
/// value [`RunContext::runtime_config`] carries, which still holds the
/// document+config `runtime.concurrency_groups` block verbatim --
/// `electricity` (lib)'s own `build_runtime_config` only ever *adds*
/// `_orchestration_dir`/`_allowlists`/`_capability_allow` to it, never
/// removes an existing key).
fn known_concurrency_group_names(runtime_config: &Value) -> BTreeSet<String> {
    runtime_config
        .as_dict()
        .and_then(|d| d.get(&Value::Str("concurrency_groups".to_string())))
        .and_then(Value::as_dict)
        .map(|d| {
            d.keys()
                .filter_map(|k| k.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

/// `runtime.state.record_children` (config), off the same
/// `runtime_config` value. `pub(crate)`: `decompose::maybe_decompose`
/// reads the same setting for its own child graft (issue #672),
/// the same reuse `core/decompose.py` makes of `core/use.py`'s own
/// `_record_children_enabled`.
pub(crate) fn record_children_enabled(runtime_config: &Value) -> bool {
    runtime_config
        .as_dict()
        .and_then(|d| d.get(&Value::Str("state".to_string())))
        .and_then(Value::as_dict)
        .map(|d| is_truthy(d.get(&Value::Str("record_children".to_string()))))
        .unwrap_or(false)
}

/// What a `use` effect names.
enum Found {
    /// A file, by the name that it is opened by.
    File(PathBuf),
    Entry(Entry),
}

/// `core/use.py::UseRuntime._find_orchestration`: what the `use` effect *name*
/// names by *source*, which is no `inline:` one. A `ref:` is looked up in the
/// user's libraries, a `path:` on the disk, an `orchestration:` on the disk and
/// then in the libraries. A plain name in a library's document is never one of the
/// user's files.
fn find_orchestration(
    name: &str,
    source: &UseSource,
    orchestration_dir: &Path,
    runtime_config: &Value,
) -> Result<Found, String> {
    let came_in = library::came_in(runtime_config);
    match source {
        UseSource::Ref(value) => {
            if let Some(entry) = find_library_entry(name, value, runtime_config)? {
                return Ok(Found::Entry(entry));
            }
            let registry = Registry::from_runtime(Some(runtime_config))?;
            Err(ref_not_found_message(name, value, &registry, came_in))
        }
        UseSource::Path(value) => {
            let file = find_file(value, Some(orchestration_dir), came_in);
            check_file_reach(name, value, file.as_deref(), runtime_config)?;
            file.map(Found::File)
                .ok_or_else(|| not_found_message("path", name, value))
        }
        UseSource::Orchestration(value) => {
            let file = find_orchestration_file(value, Some(orchestration_dir), came_in);
            // (A file that the document may not open is as good as none, or
            // what runs would tell it that there is one.)
            let may_open = |file: &Path| {
                came_in.is_none_or(|root| leads_into(file, root)) || may_read_files(runtime_config)
            };
            if !file.as_deref().is_some_and(may_open) {
                if let Some(entry) = find_library_entry(name, value, runtime_config)? {
                    return Ok(Found::Entry(entry));
                }
            }
            if is_surely_a_path(value) {
                check_file_reach(name, value, file.as_deref(), runtime_config)?;
            }
            file.map(Found::File)
                .ok_or_else(|| not_found_message("orchestration", name, value))
        }
        UseSource::Inline(_) | UseSource::InlineDocument(_) => {
            unreachable!("an inline child is no document of its own")
        }
    }
}

/// `core/use.py::UseRuntime._check_file_reach`: a *file* outside the folder that
/// a library document came in is one of the user's, so before it is opened, the
/// document needs `fs-read`. One that is nowhere gets the same answer, or the
/// document could tell which files the user has.
fn check_file_reach(
    name: &str,
    value: &str,
    file: Option<&Path>,
    runtime_config: &Value,
) -> Result<(), String> {
    let Some(came_in) = library::came_in(runtime_config) else {
        return Ok(());
    };
    if file.is_some_and(|file| leads_into(file, came_in)) {
        return Ok(());
    }
    electricity_config::require_within_ceiling(
        &format!(
            "use '{name}': {}, not in the document's own folder,",
            Value::Str(value.to_string()).py_repr()
        ),
        &BTreeSet::from([electricity_config::FS_READ.to_string()]),
        runtime_config,
    )
    .map_err(|err| err.message)
}

/// `core/use.py::UseRuntime._may_read_files`: whether the enclosing document may
/// read the user's files.
fn may_read_files(runtime_config: &Value) -> bool {
    let fs_read = BTreeSet::from([electricity_config::FS_READ.to_string()]);
    electricity_config::capabilities_beyond_ceiling(&fs_read, runtime_config).is_empty()
}

/// `core/use.py::UseRuntime._find_library_entry`. An `Err` for a repository that
/// was never fetched, which only the user's own document is told.
fn find_library_entry(
    name: &str,
    value: &str,
    runtime_config: &Value,
) -> Result<Option<Entry>, String> {
    let mut registry = Registry::from_runtime(Some(runtime_config))?;
    let came_in = library::came_in(runtime_config);
    if let Some(came_in) = came_in.filter(|_| !may_read_files(runtime_config)) {
        registry = registry.without_links_out(came_in);
    }
    match registry.resolve(value) {
        Err(_) if came_in.is_some() => Ok(None),
        found => found.map_err(|why| format!("Use effect '{name}': {why}")),
    }
}

/// `core/use.py::UseRuntime._check_plan_documents`: refuses a reflector's
/// *plan* that uses a document which isn't there, before any of its steps
/// runs. Each one is looked up as its own step would, so that a library's
/// document reads here what it would read there.
fn check_plan_documents(
    plan: &Value,
    orchestration_dir: &Path,
    runtime_config: &Value,
) -> Result<(), Vec<String>> {
    let mut errors = Vec::new();
    for named in electricity_compiler::use_children::uses_that_must_resolve(plan) {
        let NamedUse { name, field, value } = named;
        let source = match field {
            "ref" => UseSource::Ref(value),
            "orchestration" => UseSource::Orchestration(value),
            _ => UseSource::Path(value),
        };
        let found = find_orchestration(&name, &source, orchestration_dir, runtime_config);
        errors.extend(found.err());
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}

/// A loaded, validated, parsed child document, ready to compile --
/// [`load_child`]'s own result.
struct LoadedChild {
    /// The tags of an inline child that name one of its steps as well as one
    /// of the document around it.
    clashes: Vec<String>,
    document: Value,
    /// The path as resolved/displayed (`meta.resolved_path`'s own
    /// value for a file child), or `"inline"`.
    label: String,
    /// [`Frame::push_use`]'s own cycle-detection key.
    identity: String,
    /// The full hex digest (`meta.orchestration_sha256`).
    digest: String,
    document_dir: PathBuf,
    /// What it was compiled as.
    #[cfg(test)]
    origin: electricity_compiler::DocumentOrigin,
    /// `None` for an inline child (`meta.resolved_path` stays `null`).
    resolved_path: Option<String>,
    /// What compiling it gave, from the bytes that consent saw too.
    program: Result<Program, String>,
    /// What consent sees of it, from the bytes that *document* was read from:
    /// all that a library entry is, or this one file of the library document
    /// that uses it. Empty for any other child.
    approval: library::Approval,
    /// The folder that it came in, for a library entry: it is limited, and
    /// needs consent of its own.
    entry_root: Option<PathBuf>,
    /// What the state has of the library entry that it was looked up as.
    pin: Option<Value>,
}

/// `core/use.py::UseRuntime._limits_of_child`: capability consent for this
/// child, checked. Returns the `runtime_config` it runs under where that
/// differs from this document's own (*runtime_config*).
///
/// In the user's own document, which may do anything, a library entry must have
/// been consented to by its own digest, and runs under that. In a library's
/// document, a child may need no more than that document was consented for,
/// which covers every file and entry it uses, as they were. Any other, because
/// only a template names it or because it changed since, could steer what the
/// document does with what was approved, even one that needs nothing itself: it
/// runs only where nothing holds but what this run was given for any document.
/// What the user approved for an entry on its own doesn't count here: that yes
/// is not this document's to borrow.
fn limits_of_child(
    name: &str,
    loaded: &LoadedChild,
    runtime_config: &Value,
) -> Result<Option<Value>, String> {
    let required = electricity_config::required_capabilities(&loaded.document);
    let allowed = electricity_config::allowed_for_this_run(runtime_config);
    let mut config = runtime_config.as_dict().cloned().unwrap_or_default();
    let Some(ceiling) = electricity_config::capability_ceiling(runtime_config) else {
        if loaded.entry_root.is_none() {
            return Ok(None);
        }
        let limits = library::limits_of(
            &loaded.label,
            Path::new(&loaded.identity),
            &loaded.approval.digest,
            loaded.approval.files.clone(),
            &required,
            Some(runtime_config),
            &allowed,
        )
        .map_err(|refusal| format!("use '{name}': child {refusal}"))?;
        limits.install(&mut config);
        return Ok(Some(Value::Dict(config)));
    };
    let label = format!("use '{name}': child {}", loaded.label);
    // (An `inline:` child is part of the file it is in, and Circuitry's own are
    // part of the program: the path that was opened says so.)
    let opened = loaded.resolved_path.as_deref().map(Path::new);
    let is_approved = opened.is_none_or(bundled::is_bundled)
        || electricity_config::is_approved_file(
            &loaded.identity,
            &loaded.approval.digest,
            runtime_config,
        );
    if !is_approved {
        let needs: BTreeSet<String> = ceiling.union(&required).cloned().collect();
        if !needs.is_subset(&allowed) {
            return Err(format!(
                "{label} isn't among the files that were approved with this document, as they \
                 were: a template named it, or it changed. {}",
                electricity_config::allow_hint(&needs)
            ));
        }
    }
    electricity_config::require_within_ceiling(&label, &required, runtime_config)
        .map_err(|err| err.message)?;
    let Some(root) = &loaded.entry_root else {
        return Ok(None);
    };
    let root = Value::Str(root.display().to_string());
    config.insert(Value::from(library::LIBRARY_ROOT_KEY), root);
    Ok(Some(Value::Dict(config)))
}

/// The document that a `use` stands in, as far as loading its child needs it.
struct Surroundings<'a> {
    runtime_config: &'a Value,
    orchestration_dir: &'a Path,
    declared_prompts: &'a IndexMap<String, String>,
    effect_names: &'a BTreeSet<String>,
}

impl<'a> Surroundings<'a> {
    fn of(run_ctx: &RunContext<'a>) -> Self {
        Surroundings {
            runtime_config: run_ctx.runtime_config,
            orchestration_dir: run_ctx.orchestration_dir,
            declared_prompts: run_ctx.declared_prompts,
            effect_names: run_ctx.effect_names,
        }
    }
}

/// Why a child can't be loaded, as one text, and each reason by itself where
/// there is more than one.
#[derive(Debug)]
struct LoadError {
    message: String,
    reasons: Vec<String>,
}

impl From<String> for LoadError {
    fn from(message: String) -> Self {
        LoadError {
            message,
            reasons: Vec::new(),
        }
    }
}

/// `core/use.py::UseRuntime._load_child_orch`, *validate*'s own
/// structural check included (Python's own `if self.defn.validate:
/// errors = structural_errors(...)` sits inside the same function for
/// both source kinds).
///
/// *is_retry*: for a later attempt of a step, which was warned about already, or
/// for a look at a document that nothing runs of.
/// (`cof` looks a child up once for all of them.)
#[allow(clippy::too_many_arguments)]
fn load_child<R: ParamsCtx>(
    name: &str,
    source: &UseSource,
    validate: bool,
    parent_trusted: bool,
    ctx: &R,
    frame: &Frame,
    around: &Surroundings<'_>,
    is_retry: bool,
) -> Result<LoadedChild, LoadError> {
    let compile = |document: &Value, origin: &electricity_compiler::DocumentOrigin| {
        electricity_compiler::compile_document(document, origin).map_err(|err| err.0)
    };
    let (folder, config) = (Some(around.orchestration_dir), around.runtime_config);
    match source {
        UseSource::Inline(text) => {
            let here = Around {
                ctx,
                declared_prompts: around.declared_prompts,
                effect_names: around.effect_names,
                escape: matches!(text.escape, electricity_bytecode::Escape::Html),
            };
            let mut clashes = Vec::new();
            let child = render_child_text(&text.source, &here, &mut clashes)?;
            let cleaned = child.text;
            let document = if validate {
                // A calendar-invalid timestamp's bare `ValueError`
                // (issue #528's own comment) is never a `yaml.YAMLError`
                // `_validate_inline_yaml`'s own `except` could catch, so
                // it escapes uncaught -- no "Inline orchestration
                // validation failed:" wrapper, no `errors` list, just
                // the message alone, matched *before* any other parse
                // error is turned into an ordinary error-list entry.
                //
                // Parsed once: the inline text's own cost of parsing
                // doesn't need paying three times over to tell these
                // three outcomes apart.
                match child.document {
                    Err(e @ electricity_yaml::YamlError::InvalidTimestampValue { .. }) => {
                        return Err(e.cof_message().into());
                    }
                    Err(e) => {
                        return Err(format!(
                            "Inline orchestration validation failed:\n  - YAML parse error: {e}"
                        )
                        .into());
                    }
                    Ok(parsed) => {
                        if let Err(errors) = validate_inline_yaml(&parsed, folder, config) {
                            return Err(format!(
                                "Inline orchestration validation failed:\n{}",
                                errors
                                    .iter()
                                    .map(|e| format!("  - {e}"))
                                    .collect::<Vec<_>>()
                                    .join("\n")
                            )
                            .into());
                        }
                        parsed
                    }
                }
            } else {
                let parsed = child.document.map_err(|e| e.cof_message())?;
                if parsed.as_dict().is_none() {
                    return Err(
                        "Inline orchestration must be a YAML mapping with an 'effects' key."
                            .to_string()
                            .into(),
                    );
                }
                parsed
            };
            let digest = sha256_hex(cleaned.as_bytes());
            let identity = format!("inline:{}", &digest[..16]);
            // Inline children inherit the current `orchestration_dir`
            // unchanged (`core/use.py::_load_child_orch`'s own
            // inline branch never re-roots it) -- a `{file:}` prompt
            // source is refused outright for `DocumentOrigin::
            // Generated` regardless, so no confinement root is ever
            // actually consulted for this origin.
            let document_dir = around.orchestration_dir.to_path_buf();
            let origin = electricity_compiler::DocumentOrigin::Generated;
            Ok(LoadedChild {
                clashes,
                program: compile(&document, &origin),
                document,
                label: "inline".to_string(),
                identity,
                digest,
                document_dir,
                #[cfg(test)]
                origin,
                resolved_path: None,
                approval: Default::default(),
                entry_root: None,
                pin: None,
            })
        }
        UseSource::InlineDocument(doc) => {
            // Every string leaf composes against *ctx* exactly as an
            // ordinary 'inline:' field's own text does -- the parsed
            // document is new (#778), but the plan's own effects still
            // see the reflector's enclosing scope the same way.
            let here = Around {
                ctx,
                declared_prompts: around.declared_prompts,
                effect_names: around.effect_names,
                escape: true,
            };
            let mut clashes = Vec::new();
            let rendered = render_child_document(doc, &here, &mut clashes)?;
            let document = if validate {
                if let Err(errors) = validate_inline_yaml(&rendered, folder, config) {
                    let list: Vec<String> = errors.iter().map(|e| format!("  - {e}")).collect();
                    return Err(LoadError {
                        message: format!(
                            "Inline orchestration validation failed:\n{}",
                            list.join("\n")
                        ),
                        reasons: errors,
                    });
                }
                rendered
            } else {
                if rendered.as_dict().is_none() {
                    return Err(
                        "Inline orchestration must be a YAML mapping with an 'effects' key."
                            .to_string()
                            .into(),
                    );
                }
                rendered
            };
            let digest = canonical_json_digest(&document)?;
            let identity = format!("inline:{}", &digest[..16]);
            let document_dir = around.orchestration_dir.to_path_buf();
            let origin = electricity_compiler::DocumentOrigin::Generated;
            Ok(LoadedChild {
                clashes,
                program: compile(&document, &origin),
                document,
                label: "inline".to_string(),
                identity,
                digest,
                document_dir,
                #[cfg(test)]
                origin,
                resolved_path: None,
                approval: Default::default(),
                entry_root: None,
                pin: None,
            })
        }
        UseSource::Ref(_) | UseSource::Path(_) | UseSource::Orchestration(_) => {
            let runtime_config = around.runtime_config;
            let found = find_orchestration(name, source, around.orchestration_dir, runtime_config)?;
            let (resolved, entry) = match found {
                Found::File(file) => {
                    if !is_retry {
                        warn_of_two_files(name, source, frame, around);
                    }
                    (file, None)
                }
                Found::Entry(entry) => (entry.path.clone(), Some(entry)),
            };
            let pin = entry.as_ref().map(|entry| entry.as_pin(now_text()));
            if let (Some(entry), Some(pin)) = (&entry, &pin) {
                frame.library_pins().record(pin.clone());
                if !is_retry && !entry.also_in.is_empty() {
                    let reference = Value::Str(entry.reference.clone()).py_repr();
                    log::warn!(
                        "use '{name}': ref {reference} matched multiple sources; using {}:{} \
                         (also in: {})",
                        entry.source,
                        entry.reference,
                        entry.also_in.join(", ")
                    );
                }
            }
            let identity_path = electricity_compiler::prompt_files::document_path(&resolved);
            let identity = identity_path.display().to_string();
            let document_dir = identity_path
                .parent()
                .unwrap_or(&identity_path)
                .to_path_buf();
            let came_in = library::came_in(runtime_config);
            // `_confinement_root_for`: what was fetched stays inside that, what
            // a library's document brings along inside the folder they came in.
            let confinement_root = match &entry {
                Some(Entry {
                    fetched: Some(tree),
                    ..
                }) => tree.folder.clone(),
                _ => electricity_compiler::project_root::child_confinement_root(
                    &document_dir,
                    Some(runtime_config),
                    came_in.filter(|_| entry.is_none()),
                ),
            };
            // `_is_library_child`: what the library was asked for, or a file in
            // the library cache that the user's own document names by its path
            // (#337). What a library's document names by a path came with it, or
            // was asked about just above as one of the user's files.
            let is_entry = entry.is_some()
                || came_in.is_none() && library::is_cached(&identity_path, Some(runtime_config));
            let entry_root =
                is_entry.then(|| library::library_root(&resolved, Some(runtime_config)));
            // One on-disk read per file for this child's own
            // load/digest/compile cycle (#405): dropped at this match arm's
            // own closing brace, so nothing here crosses a suspension point
            // -- see `electricity_compiler::file_cache::enter`'s own doc
            // comment.
            let _use_child_file_cache = electricity_compiler::file_cache::enter();
            let document = electricity_compiler::load_document(&resolved).map_err(|e| e.0)?;
            if validate {
                let mut errors = electricity_compiler::structural_errors(&document);
                if errors.is_empty() {
                    let file = Some(electricity_compiler::Entry::File(&resolved));
                    errors =
                        document_rules::rule_errors(&document, file, came_in, Some(runtime_config));
                }
                if !errors.is_empty() {
                    return Err(
                        validation_failed_text(&resolved.display().to_string(), &errors).into(),
                    );
                }
            }
            let digest = electricity_compiler::document_content_digest(
                &resolved,
                &document,
                &confinement_root,
            )
            .map_err(|e| e.0)?;
            let is_limited = electricity_config::capability_ceiling(runtime_config).is_some();
            let approval = match entry_root.as_deref().or(came_in) {
                Some(_) if !is_limited => {
                    library::approval_for(&resolved, &document, Some(runtime_config))
                        .map_err(|e| e.0)?
                }
                Some(root) => library::Approval {
                    digest: library::file_digest(&resolved, &document, root).map_err(|e| e.0)?,
                    ..Default::default()
                },
                None => Default::default(),
            };
            let label = resolved.display().to_string();
            // A child named by path is part of the code its caller runs, so
            // it gets its parent's trust: a prompt's `file: {from: ...}`
            // `within` is then free (`File`) or stays inside the child's
            // project (`LimitedFile`), issue #578. One from the library is
            // someone else's document.
            let origin = if parent_trusted && !is_entry {
                electricity_compiler::DocumentOrigin::File {
                    document_dir: document_dir.clone(),
                    confinement_root,
                }
            } else {
                electricity_compiler::DocumentOrigin::LimitedFile {
                    document_dir: document_dir.clone(),
                    confinement_root,
                }
            };
            Ok(LoadedChild {
                clashes: Vec::new(),
                program: compile(&document, &origin),
                document,
                label: label.clone(),
                identity,
                digest,
                document_dir: document_dir.clone(),
                #[cfg(test)]
                origin,
                resolved_path: Some(label),
                approval,
                entry_root,
                pin,
            })
        }
    }
}

/// Everything [`attempt_once`] can fail with that the retry loop in
/// [`execute_use`] needs to classify -- `core/use.py`'s own `except
/// Exception`/`except (ValueError, RecursionError)` split, plus the
/// two electricity-only control errors ([`VmError::Cancelled`]/
/// [`VmError::Refused`]) that bypass this classification entirely
/// (`VmError::is_fatal()`).
enum AttemptProblem {
    /// `VmError::Cancelled` or `VmError::Refused`, already fully
    /// formed -- propagated immediately by [`execute_use`].
    Fatal(VmError),
    /// A `ValueError`/`RecursionError`-class failure -- never retried,
    /// whatever attempt this is.
    NotRetried { message: String, py_class: PyExc },
    /// Anything else (the child's own propagated failure, a failed
    /// `expect:`) -- retried while attempts remain. Always a
    /// `RuntimeError` class, same as Python's own wrap. *child_record*
    /// is the child's own `prime` [`NodeRef`] (`record_children` only,
    /// and only for a failure the child's own run raised), carried out
    /// so [`execute_use`] can graft it once -- never twice, never for a
    /// retried attempt -- only if this attempt turns out to be the
    /// last one.
    Retryable {
        message: String,
        child_record: Option<NodeRef>,
        /// Whether the child's run failed, and not what came after it.
        by_child: bool,
    },
}

/// `core/use.py::UseRuntime._warn_of_two_files`: once in a run for each use,
/// however often it runs.
fn warn_of_two_files(name: &str, source: &UseSource, frame: &Frame, around: &Surroundings<'_>) {
    let (UseSource::Path(value) | UseSource::Orchestration(value)) = source else {
        return;
    };
    let warning = two_files_warning(
        name,
        value,
        frame.document().as_deref(),
        Some(around.orchestration_dir),
        library::came_in(around.runtime_config),
    );
    if let Some(warning) = warning.filter(|warning| frame.library_pins().is_first_time(warning)) {
        log::warn!("{warning}");
    }
}

fn warn_of_clashes(name: &str, use_op: &UseOp, clashes: &[String]) {
    let repr = |name: &str| Value::Str(name.to_string()).py_repr();
    let mut said = BTreeSet::new();
    for tag in clashes.iter().filter(|tag| said.insert(*tag)) {
        if matches!(use_op.source, UseSource::InlineDocument(_)) {
            let reflector = use_op.generating_effect_path_override.as_deref();
            log::warn!(
                "Reflector {}: {tag} names a step of the plan and one of the document around it; \
                 the plan's own counts.",
                repr(reflector.unwrap_or(name))
            );
        } else {
            log::warn!(
                "Use {}: {tag} names a step of the child and one of the document around it; the \
                 child's own counts. Rename one of them to read both.",
                repr(name)
            );
        }
    }
}

/// The adapter and the model that a called document runs with.
struct ChildModel {
    adapter_name: String,
    adapter: Rc<dyn Adapter>,
    model: String,
    model_locked: bool,
    timeout: Option<SetTimeout>,
    /// The child's `runtime_config`, when a profile chose its model.
    runtime_config: Option<Value>,
}

/// `UseRuntime._model_for_child` (#1115): the run's own adapter and model, or
/// what a profile says for this step. A model chosen there is one the user
/// chose, as one for the whole run is; the child's `runtime_config` says so.
fn model_for_child(
    op: &Op,
    use_op: &UseOp,
    run_ctx: &RunContext<'_>,
    child_config: &Value,
) -> Result<ChildModel, AttemptProblem> {
    let mut child = ChildModel {
        adapter_name: run_ctx.adapter.to_string(),
        adapter: Rc::clone(&run_ctx.default_adapter),
        model: run_ctx.model.to_string(),
        model_locked: run_ctx.model_locked,
        timeout: run_ctx.adapter_timeout.clone(),
        runtime_config: None,
    };
    let provider = use_op.provider.as_deref().unwrap_or_default();
    let (adapter_name, named_model) = provider.split_once(':').unwrap_or((provider, ""));
    let adapter_name = py_strip(adapter_name);
    if !adapter_name.is_empty() && adapter_name != run_ctx.default_adapter.name() {
        let normalized = adapter_name.to_lowercase();
        let resolved =
            crate::adapter::alias_target(&normalized, child_config).unwrap_or(normalized);
        if is_unbuildable(&resolved, run_ctx) {
            return Err(AttemptProblem::Fatal(VmError::Refused {
                refusal: electricity_bytecode::Refusal {
                    path: op.path.clone(),
                    reason: electricity_bytecode::RefusalReason::UnsupportedAdapter(resolved),
                },
                child_label: None,
            }));
        }
        electricity_config::require_adapter(
            adapter_name,
            allowed_adapters(child_config).as_deref(),
        )
        .map_err(not_retried)?;
        child.adapter = run_ctx
            .adapters
            .build(adapter_name, child_config)
            .map_err(|err| not_retried(err.message))?
            .into();
        child.adapter_name = child.adapter.name().to_string();
        child.timeout =
            electricity_config::configured_timeout_seconds(adapter_name, Some(child_config));
        if let Some(global_default) = default_models::global_default_if_unchosen(child_config) {
            child.model =
                default_models::unchosen_model(adapter_name, Some(child_config), global_default)
                    .model;
        }
    }
    let chosen = match py_strip(named_model) {
        "" => use_op.model.as_deref().unwrap_or_default(),
        named => named,
    };
    if !chosen.is_empty() {
        let mut config = child_config.as_dict().cloned().unwrap_or_default();
        config.shift_remove(&Value::from(default_models::UNCHOSEN_MODEL_KEY));
        config.insert(
            Value::from(default_models::PROFILE_MODEL_KEY),
            Value::Bool(true),
        );
        child.runtime_config = Some(Value::Dict(config));
        child.model = chosen.to_string();
        child.model_locked = true;
    }
    Ok(child)
}

/// The child is refused, for each of *reasons*, which *message* has together.
fn refused(
    out: &mut Option<Vec<String>>,
    reasons: Vec<String>,
    message: impl FnOnce(&[String]) -> String,
) -> AttemptProblem {
    let message = message(&reasons);
    *out = Some(reasons);
    not_retried(message)
}

fn not_retried(message: String) -> AttemptProblem {
    AttemptProblem::NotRetried {
        message,
        py_class: PyExc::ValueError,
    }
}

/// *use_op*'s inputs, resolved now, the same way [`attempt_once`]
/// resolves them right before it records `meta.inputs`: loaded,
/// compiled (for its own `interface.inputs`), rendered against *ctx*,
/// then run through [`electricity_compiler::apply_declared_inputs`]
/// (defaults filled, declared-typed values coerced) -- never the
/// retry/record-children machinery `attempt_once` itself threads
/// through, since `cof run --resume`'s own check (#584) that a
/// finished `use`'s inputs still match its recorded ones never
/// performs or records a real attempt. `None` on any failure to
/// resolve (the child no longer loads or compiles, a newly missing
/// required input, ...) -- the caller then treats that as a mismatch,
/// so the real run surfaces the failure normally.
///
/// Copies the input-rendering loop and interface pre-check
/// `attempt_once` (below) runs for a real attempt -- Python's own
/// `UseRuntime.resolved_inputs_match_recorded` shares `_render_inputs`
/// with `UseRuntime.execute` instead, which this function has no
/// equivalent of to share with (`attempt_once`'s own retry/record-
/// children machinery, this doc comment's own first paragraph). Keep
/// the two in sync by hand until something unifies them.
async fn resolved_inputs_now<R: ParamsCtx>(
    use_op: &UseOp,
    name: &str,
    ctx: &R,
    frame: &Frame,
    run_ctx: &RunContext<'_>,
) -> Option<IndexMap<Value, Value>> {
    let loaded = load_child(
        name,
        &use_op.source,
        use_op.validate,
        use_op.parent_trusted,
        ctx,
        frame,
        &Surroundings::of(run_ctx),
        false,
    )
    .ok()?;
    let child_program = loaded.program.ok()?;

    let mut rendered_inputs: IndexMap<Value, Value> = IndexMap::new();
    let mut unresolved: std::collections::HashMap<String, String> =
        std::collections::HashMap::new();
    if let Some(electricity_bytecode::ParamNode::Map(entries)) = &use_op.inputs {
        for (key, node) in entries {
            let value = match node {
                electricity_bytecode::ParamNode::From { path, as_json, .. } => {
                    let resolved = ctx.resolve_from(path).unwrap_or(Value::None);
                    if matches!(resolved, Value::None) {
                        if let Value::Str(key_str) = key {
                            unresolved.insert(key_str.clone(), path.clone());
                        }
                        resolved
                    } else if *as_json {
                        Value::Str(crate::params::serialize_as_json(&resolved).ok()?)
                    } else {
                        resolved
                    }
                }
                electricity_bytecode::ParamNode::Template(text) => Value::Str(
                    crate::compose::render_with_composition(
                        &text.source,
                        ctx,
                        run_ctx.declared_prompts,
                        run_ctx.effect_names,
                        &format!("inputs.{}", key.py_str()),
                        matches!(text.escape, electricity_bytecode::Escape::Html),
                    )
                    .ok()?,
                ),
                electricity_bytecode::ParamNode::Literal(value) => value.clone(),
                electricity_bytecode::ParamNode::Map(_)
                | electricity_bytecode::ParamNode::List(_) => return None,
            };
            rendered_inputs.insert(key.clone(), value);
        }
    }

    let interface = child_program.interface.as_ref().and_then(Value::as_dict);
    let iface_inputs = interface
        .and_then(|d| d.get(&Value::Str("inputs".to_string())))
        .and_then(Value::as_dict);
    if let Some(iface_inputs) = iface_inputs {
        for (key, spec) in iface_inputs {
            let Value::Str(key_str) = key else { continue };
            let Some(spec_dict) = spec.as_dict() else {
                continue;
            };
            if is_truthy(spec_dict.get(&Value::Str("required".to_string())))
                && unresolved.contains_key(key_str)
            {
                return None;
            }
        }
        electricity_compiler::apply_declared_inputs(&mut rendered_inputs, iface_inputs).ok()?;
    }

    Some(rendered_inputs)
}

/// `core/use.py::child_loader`: what [`crate::rewind::rewind`] asks for the
/// document that a `use` ran. It is loaded as a run would, with what *state* has
/// for the values in it, and nothing of it runs.
pub fn child_loader(
    runtime_config: &Value,
    orchestration_dir: &Path,
    program: &Program,
    state: Rc<Value>,
) -> Rc<ChildLoader> {
    let runtime_config = runtime_config.clone();
    let orchestration_dir = orchestration_dir.to_path_buf();
    let declared_prompts = program.prompts.clone();
    let effect_names = program.effect_names.clone();
    Rc::new(move |use_op, name, node| {
        let around = Surroundings {
            runtime_config: &runtime_config,
            orchestration_dir: &orchestration_dir,
            declared_prompts: &declared_prompts,
            effect_names: &effect_names,
        };
        let unreadable = |error: String| {
            let name = Value::from(name).py_repr();
            format!("What {name} runs can't be read: {error}")
        };
        let loaded = load_child(
            name,
            &use_op.source,
            use_op.validate,
            use_op.parent_trusted,
            state.as_ref(),
            &Frame::root(),
            &around,
            true,
        )
        .map_err(|error| unreadable(error.message))?;
        let limits = limits_of_child(name, &loaded, &runtime_config).map_err(unreadable)?;
        let program = loaded.program.map_err(unreadable)?;
        let load = child_loader(
            limits.as_ref().unwrap_or(&runtime_config),
            &loaded.document_dir,
            &program,
            Rc::new(state_of_child(node)),
        );
        // A plan comes from the state itself, and only its values can differ.
        let is_plan = matches!(use_op.source, UseSource::InlineDocument(_));
        Ok(Child {
            root: program.root,
            sha256: (!is_plan).then_some(loaded.digest),
            load,
        })
    })
}

/// What the templates of a child's own document read: its inputs, and the steps
/// that it left in *node*.
fn state_of_child(node: &Dict) -> Value {
    let text = |name: &str| Value::Str(name.to_string());
    let inputs = node
        .get(&text("meta"))
        .and_then(|meta| meta.as_dict()?.get(&text("inputs")).cloned())
        .filter(|inputs| inputs.as_dict().is_some())
        .unwrap_or_else(|| Value::Dict(Dict::new()));
    let steps = node
        .iter()
        .filter(|(name, _)| !matches!(name.as_str(), Some("value" | "meta")))
        .map(|(name, step)| (name.clone(), step.clone()))
        .collect();
    let mut state = Dict::new();
    state.insert(text("input"), inputs);
    state.insert(text(CHILD_ROOT), Value::Dict(steps));
    Value::Dict(state)
}

/// Whether a finished `use` *op*'s inputs, resolved now against *ctx*,
/// no longer match *existing*'s recorded `meta.inputs` -- the one
/// extra check `cof run --resume` (#584) makes, beyond
/// [`super::effect_completed_ok`], before skipping a finished `use`
/// whole. Compared with [`saved_form`], the same JSON-value comparison
/// [`SavedChildRun::matches`] uses for the unfinished-child case
/// (#567). Any failure to resolve answers `true` (changed): the
/// mismatch then surfaces normally, from the real run this effect is
/// about to make.
pub(crate) async fn use_rerun_for_changed_inputs<R: ParamsCtx>(
    use_op: &UseOp,
    name: &str,
    existing: &NodeRef,
    store: &Store,
    ctx: &R,
    frame: &Frame,
    run_ctx: &RunContext<'_>,
) -> bool {
    let Ok(Some(meta)) = store.child(existing, &Value::Str("meta".to_string())) else {
        return true;
    };
    let recorded = read_key(store, &meta, "inputs");
    if !matches!(recorded, Value::Dict(_)) {
        return true;
    }
    match resolved_inputs_now(use_op, name, ctx, frame, run_ctx).await {
        Some(resolved) => saved_form(&Value::Dict(resolved)) != saved_form(&recorded),
        None => true,
    }
}

/// One full attempt: load, allowlist, cycle, compile, render inputs,
/// check interface, run the child isolated, map outputs, evaluate
/// `expect:` -- `core/use.py::UseRuntime.execute`'s own per-attempt
/// try block. *label* is updated in place the moment a load succeeds,
/// mirroring Python's own reassignment of its local `label` variable
/// (read by [`execute_use`]'s own final `on_error: fail` wrap even when
/// a *later* step in the same attempt fails).
#[allow(clippy::too_many_arguments)]
async fn attempt_once<R: ParamsCtx>(
    op: &Op,
    use_op: &UseOp,
    name: &str,
    effect_node: &NodeRef,
    meta_node: &NodeRef,
    ctx: &R,
    frame: &Frame,
    run_ctx: &RunContext<'_>,
    observer: &dyn RunObserver,
    token: &CancellationToken,
    store: &Store,
    label: &mut String,
    record_children: bool,
    attempt_children: &mut Option<Value>,
    // The attempts before this one. Those of a run that this one goes on with are put
    // there as soon as that is known.
    attempts: &mut Vec<Value>,
    // `cof run --resume` (#567, #1230): what the saved state said about the
    // run that left it -- `None` unless this is the first attempt of a
    // resumed `use` of which it has the child's steps.
    // Not yet taken off *effect_node* (`core/use.py::execute`'s own
    // `_take_child_record(node)` call happens only after the child's
    // inputs render and its interface check passes, below -- an error
    // before that point must leave the saved record in place, since
    // this attempt never consulted it).
    child_resume: ChildResume<'_>,
    is_retry: bool,
    // `core/use.py::UseRuntime.refused`: `None` as soon as the child begins, and
    // each reason by itself where there is more than one before that.
    refusal: &mut Option<Vec<String>>,
) -> Result<(), AttemptProblem> {
    *refusal = Some(Vec::new());
    let loaded = load_child(
        name,
        &use_op.source,
        use_op.validate,
        use_op.parent_trusted,
        ctx,
        frame,
        &Surroundings::of(run_ctx),
        is_retry,
    )
    .map_err(|error| refused(refusal, error.reasons, |_| error.message))?;
    let child_limits =
        limits_of_child(name, &loaded, run_ctx.runtime_config).map_err(not_retried)?;
    if !is_retry {
        warn_of_clashes(name, use_op, &loaded.clashes);
    }
    *label = loaded.label.clone();
    set_leaf(
        store,
        meta_node,
        "orchestration_sha256",
        Value::Str(loaded.digest.clone()),
    );
    if let Some(resolved_path) = &loaded.resolved_path {
        set_leaf(
            store,
            meta_node,
            "resolved_path",
            Value::Str(resolved_path.clone()),
        );
    }
    if let Some(pin) = &loaded.pin {
        set_leaf(store, meta_node, "library_ref", pin.clone());
    } else {
        pop_leaf(meta_node, "library_ref");
    }

    if matches!(
        use_op.source,
        UseSource::Inline(_) | UseSource::InlineDocument(_)
    ) {
        // Before the first step, not in the middle (#1096).
        // Also what only the tests of this workspace build.
        let is_known = |name: &str| {
            electricity_tools::supported_names()
                .iter()
                .any(|it| it == name)
        };
        let unknown =
            electricity_compiler::provider_names::unknown_tool_errors(&loaded.document, &is_known);
        if !unknown.is_empty() {
            return Err(refused(refusal, unknown, |errors| errors.join("; ")));
        }
    }

    // `_check_allowlists` -- the child's own adapter/tool references
    // against this run's allowlists, templated references and the
    // child's own top-level `adapter:` both skipped.
    let denials = electricity_config::orchestration_denials(
        &loaded.document,
        allowlist_names(run_ctx.runtime_config, "adapters").as_deref(),
        allowlist_names(run_ctx.runtime_config, "tools").as_deref(),
        true,
        false,
    );
    if !denials.is_empty() {
        return Err(refused(refusal, denials, |denials| {
            format!(
                "use '{name}': child {} failed allowlist enforcement: {}",
                loaded.label,
                denials.join("; ")
            )
        }));
    }

    // Generated-document ceiling (#772): a generated child -- forced by
    // the reflector's own synthetic `use`, an inline child whose
    // structure only exists because it was rendered, or simply because
    // the document that carries *this* `use` effect is itself generated
    // (rule 2's inheritance: every nested document inside a generated
    // one is generated too, whatever its own shape looks like) -- may
    // never widen the shell allowlist or use a tool provider its
    // enclosing document doesn't use itself, beyond this effect's own
    // literal `allow_tools`. When the enclosing document is itself
    // generated, this effect's own `allow_tools` is part of that same
    // generated text and can never grant anything beyond the inherited
    // ceiling -- naming something beyond it is refused, not silently
    // ignored.
    let own_doc_is_generated = frame.document_is_generated();
    let enclosing_providers = frame.document_tool_providers().clone();
    let enclosing_shell_commands = frame.document_shell_commands().clone();
    // A path/ref/orchestration child loads from disk; it is its own,
    // independently trusted document unless the document that carries
    // this use effect is itself generated, in which case it inherits
    // that document's ceiling unchanged, same as a rendered inline
    // child would (#772: closes the gap where such a child always got
    // a fresh ceiling regardless of the enclosing document).
    let generated = match &use_op.source {
        UseSource::Ref(_) | UseSource::Path(_) | UseSource::Orchestration(_) => {
            own_doc_is_generated
        }
        UseSource::Inline(text) => {
            own_doc_is_generated
                || use_op.force_generated
                || crate::generated_doc::is_generated_inline(&text.source, &loaded.document)
        }
        // Only ever built by the reflector's own synthetic `use`,
        // always alongside `force_generated: true` -- never reaches
        // `is_generated_inline` (there is no unrendered template of its
        // own to compare the rendered document's shape against).
        UseSource::InlineDocument(_) => own_doc_is_generated || use_op.force_generated,
    };
    let (child_is_generated, child_tool_providers, child_shell_commands, child_generating_path) =
        if !generated {
            fresh_ceiling(&loaded.document, run_ctx.runtime_config)
        } else {
            // Run-absolute (#811), not local to this document -- see
            // `Frame::effect_path`'s own doc comment.
            let generating_effect_path = use_op
                .generating_effect_path_override
                .clone()
                .unwrap_or_else(|| frame.effect_path(&op.path).to_string());
            let mut errors = Vec::new();
            let overreach: std::collections::BTreeSet<String> = use_op
                .allow_tools
                .difference(&enclosing_providers)
                .cloned()
                .collect();
            if own_doc_is_generated && !overreach.is_empty() {
                errors.push(format!(
                    "generated effect '{generating_effect_path}' sets allow_tools to \
                     include {}, which the document that generated it was not itself \
                     allowed to use; a document generated at run time can't grant its \
                     own nested effects anything new this way.",
                    py_repr_sorted(&overreach)
                ));
            }
            let allowed_providers = if own_doc_is_generated {
                enclosing_providers.clone()
            } else {
                let mut p = enclosing_providers.clone();
                p.extend(use_op.allow_tools.iter().cloned());
                p
            };
            errors.extend(crate::generated_doc::generated_document_errors_with_shell(
                &loaded.document,
                Some(&allowed_providers),
                &generating_effect_path,
                Some(&enclosing_shell_commands),
                true,
            ));
            if !errors.is_empty() {
                return Err(refused(refusal, errors, |errors| errors.join("; ")));
            }
            (
                true,
                allowed_providers,
                enclosing_shell_commands.clone(),
                generating_effect_path,
            )
        };

    // Cycle detection -- the stack is per call path (`Frame::
    // push_use`'s own fresh `Vec`), checked after the allowlist check,
    // matching Python's own order.
    let parent_stack = frame.use_call_stack();
    if parent_stack.contains(&loaded.identity) {
        let mut chain: Vec<&str> = parent_stack.iter().map(String::as_str).collect();
        chain.push(&loaded.identity);
        return Err(AttemptProblem::NotRetried {
            message: format!("use '{name}': cycle detected — {}", chain.join(" → ")),
            py_class: PyExc::RecursionError,
        });
    }
    // `Frame::nested` composes the child's own root path onto the
    // use effect's own path in the *parent* -- the one thing that
    // actually namespaces every effect the child runs under this
    // node; `Frame::push_use` only ever extends the cycle-detection
    // stack, never the path prefix.
    // Issue #516 §4(c): the child document's own root `dynamic` is one
    // display level deeper than the `use` effect that spawned it,
    // whatever ambient depth *this* frame already carries.
    let child_frame = frame
        .nested(&op.path)
        .with_display_depth(crate::complexity::depth::use_child_root(
            frame.display_depth(),
        ))
        .restarting(name, use_op.resume_mode)
        .push_use(loaded.identity.clone())
        .with_document_tool_providers(
            child_tool_providers,
            child_shell_commands,
            child_is_generated,
            child_generating_path,
            // A use effect always has its own allow_tools field, so a
            // refusal inside this child always names it as the fix,
            // never the decomposition-plan fixed set.
            true,
        );

    let child_program = loaded.program.map_err(not_retried)?;
    // After the compiler, as some tools have sentences of their own there, and
    // before the first step (#1179).
    if matches!(
        use_op.source,
        UseSource::Inline(_) | UseSource::InlineDocument(_)
    ) {
        let wrong = electricity_compiler::tool_param_check::tool_param_errors(&loaded.document);
        if !wrong.is_empty() {
            return Err(refused(refusal, wrong, |errors| errors.join("; ")));
        }
    } else {
        let wrong = electricity_compiler::tool_param_check::tool_param_refusals(&loaded.document);
        if !wrong.is_empty() {
            return Err(not_retried(validation_failed_text(&loaded.label, &wrong)));
        }
    }
    // A step of this run can have written it.
    if electricity_compiler::questions::asks_itself(&loaded.document) {
        electricity_tools::programs_of_run::empty_program_stdin();
    }

    let known_groups = known_concurrency_group_names(run_ctx.runtime_config);
    let group_errors =
        electricity_compiler::groups::unknown_group_errors(&child_program, &known_groups);
    if !group_errors.is_empty() {
        return Err(refused(refusal, group_errors, |errors| {
            validation_failed_text(&loaded.label, errors)
        }));
    }

    if matches!(use_op.source, UseSource::InlineDocument(_)) {
        check_plan_documents(
            &loaded.document,
            &loaded.document_dir,
            child_limits.as_ref().unwrap_or(run_ctx.runtime_config),
        )
        .map_err(|errors| refused(refusal, errors, |errors| errors.join("; ")))?;
    }

    // Render `inputs:` -- a top-level `{from:}`/template/literal walk
    // (`core/use.py::_render_inputs`), never `crate::params`'s own
    // tool-shaped walk (this module's own doc comment). `resolved_
    // inputs_now` above duplicates this same walk and the interface
    // pre-check just below for #584's own resume check, which has no
    // real attempt of its own to share this one with; keep the two in
    // sync by hand until something unifies them.
    let mut rendered_inputs: IndexMap<Value, Value> = IndexMap::new();
    let mut unresolved: std::collections::HashMap<String, String> =
        std::collections::HashMap::new();
    if let Some(electricity_bytecode::ParamNode::Map(entries)) = &use_op.inputs {
        for (key, node) in entries {
            let value = match node {
                electricity_bytecode::ParamNode::From { path, as_json, .. } => {
                    let resolved = ctx.resolve_from(path).unwrap_or(Value::None);
                    if matches!(resolved, Value::None) {
                        if let Value::Str(key_str) = key {
                            unresolved.insert(key_str.clone(), path.clone());
                        }
                        resolved
                    } else if *as_json {
                        // `core/use.py::_render_inputs`: `as: json` only
                        // serializes a value that resolved; an unresolved
                        // one stays `None`.
                        crate::params::serialize_as_json(&resolved)
                            .map(Value::Str)
                            .map_err(|reason| {
                                not_retried(
                                    crate::params::RenderParamsError::NotSerializable {
                                        label: format!("inputs.{}", key.py_str()),
                                        reference_path: path.clone(),
                                        reason,
                                    }
                                    .to_string(),
                                )
                            })?
                    } else {
                        resolved
                    }
                }
                electricity_bytecode::ParamNode::Template(text) => {
                    let label_for_render = format!("inputs.{}", key.py_str());
                    crate::compose::render_with_composition(
                        &text.source,
                        ctx,
                        run_ctx.declared_prompts,
                        run_ctx.effect_names,
                        &label_for_render,
                        matches!(text.escape, electricity_bytecode::Escape::Html),
                    )
                    .map(Value::Str)
                    .map_err(not_retried)?
                }
                electricity_bytecode::ParamNode::Literal(value) => value.clone(),
                electricity_bytecode::ParamNode::Map(_)
                | electricity_bytecode::ParamNode::List(_) => {
                    unreachable!(
                        "electricity_compiler::compile::params::build_use_inputs only ever \
                         produces From/Template/Literal at a use effect's own top level"
                    )
                }
            };
            rendered_inputs.insert(key.clone(), value);
        }
    }

    // The interface check, with the unresolved-by-reference-required
    // pre-check ahead of it (checked first: `rendered_inputs` always
    // carries the key as `Value::None` in this case, so the shared
    // required-input check below never sees it as merely missing).
    let interface = child_program.interface.as_ref().and_then(Value::as_dict);
    let iface_inputs = interface
        .and_then(|d| d.get(&Value::Str("inputs".to_string())))
        .and_then(Value::as_dict);
    if let Some(iface_inputs) = iface_inputs {
        for (key, spec) in iface_inputs {
            let Value::Str(key_str) = key else { continue };
            let Some(spec_dict) = spec.as_dict() else {
                continue;
            };
            if is_truthy(spec_dict.get(&Value::Str("required".to_string()))) {
                if let Some(from_path) = unresolved.get(key_str) {
                    return Err(not_retried(format!(
                        "Use effect '{name}': required input '{key_str}' resolved to nothing \
                         from '{from_path}'."
                    )));
                }
            }
        }
        electricity_compiler::apply_declared_inputs(&mut rendered_inputs, iface_inputs)
            .map_err(|e| not_retried(format!("Use effect '{name}': {e}")))?;
    }

    let auto_outputs = if use_op.outputs.is_none() {
        let outputs_raw = interface.and_then(|d| d.get(&Value::Str("outputs".to_string())));
        normalize_outputs_runtime(
            outputs_raw,
            &format!("Use effect '{name}': child interface.outputs"),
        )
        .map_err(not_retried)?
    } else {
        None
    };
    let effective_outputs: Option<&IndexMap<String, String>> =
        use_op.outputs.as_ref().or(auto_outputs.as_ref());

    set_leaf(
        store,
        meta_node,
        "inputs",
        Value::Dict(rendered_inputs.clone()),
    );

    // Refused before the child ever runs -- a freshly compiled child
    // program the parent's own up-front walker could never have seen
    // (`first_unsupported`, rechecked here against the exact
    // `Supported` value the parent run was already checked against).
    if let Some(refusal) = electricity_bytecode::first_unsupported(
        &child_program,
        run_ctx.complexity.decomposition.enabled,
        &run_ctx.supported,
    ) {
        return Err(AttemptProblem::Fatal(VmError::Refused {
            refusal,
            child_label: Some(loaded.label.clone()),
        }));
    }

    let child_model = model_for_child(
        op,
        use_op,
        run_ctx,
        child_limits.as_ref().unwrap_or(run_ctx.runtime_config),
    )?;

    // `cof run --resume` (#567, #590): taken off *effect_node* only now
    // that the inputs rendered and the interface check above both
    // succeeded (`core/use.py::execute`'s own ordering) -- unconditionally,
    // the same as cof's own `_take_child_record` call, whether or not it
    // ends up matching; the record is gone from the node either way once
    // this attempt has reached this point. It matches only when
    // `use_op.resume_mode` is `Continue` (`restart` always drops it, even
    // on a match) and `SavedChildRun::matches` passes against this
    // attempt's own freshly rendered inputs and the child's own digest --
    // `loaded.digest` is `meta.orchestration_sha256`'s own value for this
    // run (set just above `attempt_once`'s own allowlist check).
    let mut said_before = None;
    let resume_child = match child_resume {
        // Whatever becomes of this run, no step of an earlier one stays under the
        // node: in an unnamed loop, that of the pass before.
        ChildResume::No => {
            clear_child_record(effect_node);
            None
        }
        ChildResume::Saved(saved) => {
            let taken = take_child_record(effect_node);
            let goes_on = use_op.resume_mode == ResumeMode::Continue
                && saved.matches(&loaded.digest, &rendered_inputs);
            if let Some(first) = saved.attempts.first().filter(|_| goes_on) {
                let created_at = first
                    .as_dict()
                    .and_then(|it| it.get(&Value::from("created_at")));
                let created_at = created_at.cloned().unwrap_or(Value::None);
                set_leaf(store, meta_node, "created_at", created_at);
                attempts.clone_from(&saved.attempts);
                write_attempts(store, meta_node, attempts);
            }
            if goes_on {
                said_before.clone_from(&saved.expect);
            }
            goes_on.then(|| (taken, saved.resume.clone()))
        }
        // `--from` a step in here: the place decides, also when the inputs are
        // others now.
        ChildResume::At { sha256, rest } => {
            if sha256.is_some_and(|recorded| recorded != loaded.digest) {
                let path = frame.effect_path(&op.path);
                return Err(AttemptProblem::Fatal(VmError::ChildChanged(format!(
                    "--from: What {path} runs has changed since. Start at {path}."
                ))));
            }
            Some((take_child_record(effect_node), rest))
        }
    };

    let mut initial_state = Dict::new();
    initial_state.insert(
        Value::Str("input".to_string()),
        Value::Dict(rendered_inputs),
    );
    let document_dir = loaded.document_dir.clone();
    let child_run_ctx = RunContext {
        registry: run_ctx.registry,
        limiter: run_ctx.limiter,
        model: &child_model.model,
        adapter: &child_model.adapter_name,
        runtime_config: child_model
            .runtime_config
            .as_ref()
            .or(child_limits.as_ref())
            .unwrap_or(run_ctx.runtime_config),
        dry_run: run_ctx.dry_run,
        armed: run_ctx.armed,
        adapters: run_ctx.adapters,
        default_adapter: child_model.adapter,
        model_locked: child_model.model_locked,
        adapter_timeout: child_model.timeout,
        complexity: run_ctx.complexity,
        // `core/use.py::_run_isolated_child`'s child `RunConfig` copies
        // `_decomposition_depth` unchanged (`use.py:877-879`) -- only
        // decomposition's own child increments it (`decompose.py:
        // 694-698`), so a `use` child must not count as one more level.
        decomposition_depth: run_ctx.decomposition_depth,
        orchestration_dir: &document_dir,
        declared_prompts: &child_program.prompts,
        effect_names: &child_program.effect_names,
        supported: run_ctx.supported,
    };

    *refusal = None;
    let (child_store, run_result) = run_isolated_inner(
        &child_program,
        Value::Dict(initial_state),
        resume_child,
        &child_frame,
        &child_run_ctx,
        observer,
        token,
        true,
    )
    .await;

    // `core/use.py::UseRuntime.execute`'s own `except BaseException`
    // (issue #727 follow-up): an interrupt is not an `Exception`, so it
    // never reaches cof's `_collect_child_errors` walk (that only runs
    // from the success/`except Exception` paths below) -- it grafts
    // whatever the child got to, when `record_children` asks, and
    // re-raises with `meta.child_errors` left at the `None` this
    // attempt's own reset already wrote, and no `meta.attempts` entry
    // at all (the caller's own `Fatal` propagation never reaches
    // `write_attempts`). Checked before the `meta.attempts[].children`/
    // `child_errors` collection below, which only apply to the
    // `except Exception` cof paths (an ordinary failure, a refusal, a
    // successful run) this `use` child's own cancellation never takes.
    if let Err(e @ (VmError::Cancelled | VmError::Stopped | VmError::ChildChanged(_))) = run_result
    {
        // `--until`: what the child has done is on the record either way, so that
        // the step can be read, and that a run can start from there.
        if record_children || e == VmError::Stopped {
            if let Ok(Some(child_prime_node)) =
                child_store.child(&child_store.root, &Value::Str(CHILD_ROOT.to_string()))
            {
                graft_child_record(effect_node, &child_prime_node);
            }
        }
        return Err(AttemptProblem::Fatal(e));
    }

    // `meta.attempts[].children` (issue #659): whenever this attempt
    // actually ran the child and `record_children` is on, whatever it
    // got to -- a success, an `expect` failure (grafted again below,
    // identically), or the child's own run raising mid-way. Taken here
    // once, regardless of outcome, rather than re-derived at each of
    // the three return points below.
    if record_children {
        if let Ok(Some(child_prime_node)) =
            child_store.child(&child_store.root, &Value::Str(CHILD_ROOT.to_string()))
        {
            *attempt_children = Some(child_record_value(&child_store, &child_prime_node));
        }
    }

    let child_snapshot = child_store.snapshot(&child_store.root);
    let child_prime_snapshot = child_snapshot
        .as_dict()
        .and_then(|d| d.get(&Value::Str(CHILD_ROOT.to_string())))
        .cloned()
        .unwrap_or(Value::None);
    let child_errors = collect_child_errors(&child_prime_snapshot, "");
    if !child_errors.is_empty() {
        let errors_value: Vec<Value> = child_errors
            .into_iter()
            .map(|(path, error)| {
                let mut d = Dict::new();
                d.insert(Value::Str("path".to_string()), Value::Str(path));
                d.insert(Value::Str("error".to_string()), error);
                Value::Dict(d)
            })
            .collect();
        set_leaf(store, meta_node, "child_errors", Value::List(errors_value));
    }

    match run_result {
        Err(VmError::Cancelled) => unreachable!("handled above, before the child_errors walk"),
        Err(VmError::Refused {
            refusal,
            child_label,
        }) => {
            // A refusal already labeled (a deeper nested `use` child's
            // own static check, or this same check a level up) keeps
            // its own label unchanged; one still `None` (`exec::prompt::
            // execute_prompt`'s own dispatch-time `UnsupportedAdapter`
            // check, which has no child document of its own to name)
            // is claimed by *this* level -- the nearest enclosing `use`
            // that actually ran the effect that raised it (issue #498).
            return Err(AttemptProblem::Fatal(VmError::Refused {
                refusal,
                child_label: child_label.or_else(|| Some(loaded.label.clone())),
            }));
        }
        Err(other) => {
            // `core/use.py`'s own `record_children` graft for *this*
            // failure mode -- the child's own run raising mid-way --
            // only ever happens from the outer `except`, once this
            // attempt's failure has already been decided final
            // (`use.py:1121-1127`); a retryable attempt's own `except`
            // (`use.py:1082-1094`) sets `meta["error"]` and loops again
            // with no graft at all. Grafting here unconditionally, before
            // that attempt's failure is known final, would let a retried
            // attempt's own record appear on the node mid-backoff, for
            // `--live-state` to see -- `clear_child_record`'s per-attempt
            // clear (issue #659) already drops a prior attempt's stale
            // keys at the next attempt's start, but that is a different
            // moment than this one. So the record is only *collected*
            // here (a live `NodeRef`, not a `Value` snapshot, to keep
            // `graft_child_record`'s own node-identity preservation) and
            // [`execute_use`] grafts it, only once it knows this attempt
            // will not be retried.
            let child_record = if record_children {
                child_store
                    .child(&child_store.root, &Value::Str(CHILD_ROOT.to_string()))
                    .ok()
                    .flatten()
            } else {
                None
            };
            return Err(AttemptProblem::Retryable {
                message: other.to_string(),
                child_record,
                by_child: true,
            });
        }
        Ok(()) => {}
    }

    match effective_outputs {
        Some(outputs) => {
            let mut result = Dict::new();
            for (output_key, child_path) in outputs {
                result.insert(
                    Value::Str(output_key.clone()),
                    resolve_dot_path(&child_snapshot, child_path),
                );
            }
            set_leaf(store, effect_node, "value", Value::Dict(result));
            if record_children {
                if let Ok(Some(child_prime_node)) =
                    child_store.child(&child_store.root, &Value::Str(CHILD_ROOT.to_string()))
                {
                    graft_child_record(effect_node, &child_prime_node);
                }
            }
        }
        None => {
            if let Ok(Some(child_prime_node)) =
                child_store.child(&child_store.root, &Value::Str(CHILD_ROOT.to_string()))
            {
                graft_child_record(effect_node, &child_prime_node);
            }
        }
    }

    // `meta.expect` is written on every attempt that reaches a
    // successful child run, pass or fail -- `core/use.py::UseRuntime.
    // execute` sets it unconditionally before deciding whether the
    // outcome fails the attempt (`use.py:1036-1047`), mirroring `core/
    // tool.py`'s own `expect_meta` block (`tool.rs`'s own CEL/model
    // arms). A CEL evaluation error and a model-mode answer-parse
    // failure are both ordinary attempt failures (retried, never
    // fatal); a `Raised` failure not in [`PyExc::is_value_error_class`]
    // or `RecursionError` is retried too (issue #513 settled question
    // 5), and only a fatal `VmError` out of `condition_model::
    // evaluate_model_expect` (a cancellation or a refusal reached
    // while rendering/dispatching) propagates as fatal.
    if let (Some(expect), Some(said)) = (&use_op.expect, &said_before) {
        set_leaf(store, meta_node, "expect", said.clone());
        let result = said
            .as_dict()
            .and_then(|said| said.get(&Value::from("result")));
        if !is_truthy(result) {
            let asked = match expect {
                ExpectCondition::Cel { expr } => expr.clone(),
                ExpectCondition::Model { template } => expect_model_summary(&template.source),
            };
            return Err(AttemptProblem::Retryable {
                message: format!("expect failed: {asked}"),
                child_record: None,
                by_child: false,
            });
        }
    } else if let Some(expect) = &use_op.expect {
        let value_snapshot = store.snapshot(effect_node);
        let value_for_expect = value_snapshot
            .as_dict()
            .and_then(|d| d.get(&Value::Str("value".to_string())))
            .cloned()
            .unwrap_or(Value::None);
        let meta_snapshot = store.snapshot(meta_node);
        // Deliberately *not* narrowed through `exec::live_scope::
        // build_cel_state` -- same call, same reasoning as `exec::
        // tool`'s own `expect:` state (that module's own doc comment):
        // `evaluate_expect` converts its whole `state` with no internal
        // `project` of its own, so narrowing here would silently change
        // behaviour issue #463 is not about.
        let state = ctx.whole();
        match expect {
            ExpectCondition::Cel { expr } => {
                let mut expect_meta = IndexMap::new();
                expect_meta.insert(Value::from("mode"), Value::from("cel"));
                expect_meta.insert(Value::from("expr"), Value::from(expr.as_str()));
                match electricity_cel::evaluate_expect(
                    expr,
                    &value_for_expect,
                    &meta_snapshot,
                    &state,
                ) {
                    Ok(passed) => {
                        expect_meta.insert(Value::from("result"), Value::Bool(passed));
                        set_leaf(store, meta_node, "expect", Value::Dict(expect_meta));
                        if !passed {
                            return Err(AttemptProblem::Retryable {
                                message: format!("expect failed: {expr}"),
                                child_record: None,
                                by_child: false,
                            });
                        }
                    }
                    Err(cel_err) if cel_err.is_overflow() => {
                        // `core/cel_eval.py::evaluate_cel_expect` converts
                        // `value`/`meta`/`state` before its own `try`/
                        // `except`, so the matching `ValueError("overflow")`
                        // reaches `core/use.py` uncaught -- never a
                        // `CelEvaluationError`, never a failed expectation.
                        // `meta.expect` is never set (the escape happens
                        // before `core/expect.py` would set it), and
                        // `core/use.py`'s own `except (ValueError,
                        // RecursionError)` re-raises immediately, with no
                        // retry, regardless of which attempt this is.
                        return Err(AttemptProblem::NotRetried {
                            message: "overflow".to_string(),
                            py_class: PyExc::ValueError,
                        });
                    }
                    Err(cel_err) => {
                        expect_meta.insert(
                            Value::from("error"),
                            Value::from(cel_err.to_string().as_str()),
                        );
                        expect_meta.insert(Value::from("result"), Value::Bool(false));
                        set_leaf(store, meta_node, "expect", Value::Dict(expect_meta));
                        return Err(AttemptProblem::Retryable {
                            message: format!("expect failed: {expr}"),
                            child_record: None,
                            by_child: false,
                        });
                    }
                }
            }
            // `condition_model::evaluate_model_expect` -- issue
            // #513. *timeout* here is the run adapter budget
            // (`run_ctx.adapter_timeout`), never a resolved
            // tool timeout -- a `use` effect has none of its own.
            // `Raised`'s own *py_class* decides the split `core/
            // use.py`'s `except (ValueError, RecursionError)` makes,
            // via `isinstance` -- so every `ValueError` subclass
            // counts, not just the bare class ([`PyExc::
            // is_value_error_class`]'s own doc comment; PR #514
            // named the real adapters'
            // `UnicodeDecodeError` for a non-UTF-8 response body as
            // the subclass this used to miss): not retried for that
            // set plus `RecursionError`, retried for everything else
            // (an adapter failure, always a `RuntimeError`/[`PyExc::
            // AdapterCallError`] class here, even a non-retryable
            // one).
            ExpectCondition::Model { template } => {
                // #778: *ctx* itself (a frame-carrying root),
                // not `state` (`ctx.whole()`'s plain-`Value` snapshot) --
                // a bare reference inside *template* must still resolve
                // through *ctx*'s own enclosing-container fallback chain.
                let effect_path = frame.effect_path(&op.path);
                let summary = expect_model_summary(&template.source);
                // What the child has done stays in the state while the model is asked: if the
                // run dies here, only the check is made again.
                let is_shown = effective_outputs.is_some() && !record_children;
                if is_shown {
                    observer.register_child_graft(&effect_path, &child_store.root);
                }
                let outcome = crate::exec::condition_model::evaluate_model_expect(
                    template,
                    &value_for_expect,
                    &meta_snapshot,
                    ctx,
                    &effect_path,
                    run_ctx.adapter_timeout.clone(),
                    run_ctx,
                    token,
                )
                .await;
                if is_shown {
                    observer.clear_graft(&effect_path, &child_store.root);
                }
                match outcome {
                    Ok(outcome) => {
                        set_leaf(store, meta_node, "expect", outcome.meta);
                        if !outcome.passed {
                            return Err(AttemptProblem::Retryable {
                                message: format!("expect failed: {summary}"),
                                child_record: None,
                                by_child: false,
                            });
                        }
                    }
                    Err(crate::exec::condition_model::ExpectCallError::Fatal(e)) => {
                        return Err(AttemptProblem::Fatal(e));
                    }
                    Err(crate::exec::condition_model::ExpectCallError::Raised {
                        message,
                        py_class,
                    }) => {
                        if py_class.is_value_error_class() || py_class == PyExc::RecursionError {
                            return Err(AttemptProblem::NotRetried { message, py_class });
                        }
                        return Err(AttemptProblem::Retryable {
                            message,
                            child_record: None,
                            by_child: false,
                        });
                    }
                }
            }
        }
    }

    set_leaf(store, meta_node, "completed_at", now_iso());
    Ok(())
}

/// Records this `use` effect's own cancellation (issue #796) --
/// pairs its `effect_start` with an `end` carrying the interrupt's
/// error text, and sets `meta.completed_at` alongside it, mirroring
/// `core/use.py::UseRuntime.execute`'s own `except BaseException`.
/// Without this, `effect_start` for this `use` is left unpaired (no
/// `end` event at all) and it never counts toward `runtime.last_run.
/// totals.effects_run`. `--resume` is unaffected: a later run still
/// reruns this `use` rather than skipping it, because `completed_at`
/// is set *alongside* `error`, never instead of it -- the same
/// resume-eligibility check that already requires both `completed_at`
/// truthy and no `error` reads this back as unfinished either way.
fn record_use_cancelled(
    store: &Store,
    meta_node: &NodeRef,
    effect_path: &EffectPath,
    instance: InstanceId,
    token: &CancellationToken,
    observer: &dyn RunObserver,
) -> VmError {
    let text = super::interrupted_text(token);
    note_cut_off(store, meta_node, &VmError::Cancelled);
    set_leaf(store, meta_node, "error", Value::Str(text.clone()));
    set_leaf(store, meta_node, "completed_at", now_iso());
    observer.effect_complete(
        effect_path,
        instance,
        Some(&text),
        super::completed_at_is_truthy(store, meta_node),
    );
    observer.write();
    VmError::Cancelled
}

/// `core/use.py::UseRuntime.execute` -- see this module's own doc
/// comment for the overall design. No longer a `live_ctx` snapshot
/// taken eagerly here (issue #463, PR #482): a `use`
/// effect's own input render/`expect:` call sites resolve
/// `live_scope::LiveRoot` lazily, the same way `exec::tool` already
/// does, so a `use` effect inside a loop is O(N) total, not O(N^2).
#[allow(clippy::too_many_arguments)]
pub(crate) async fn execute_use(
    op: &Op,
    use_op: &UseOp,
    store: &Store,
    parent: &NodeRef,
    ctx_chain: &CtxChain,
    frame: &Frame,
    run_ctx: &RunContext<'_>,
    observer: &dyn RunObserver,
    token: &CancellationToken,
    resume: Resume,
) -> Result<(), VmError> {
    let live_root = LiveRoot::new(ctx_chain, store, frame);
    execute_use_with_ctx(
        op, use_op, store, parent, &live_root, frame, run_ctx, observer, token, resume,
    )
    .await
}

/// [`execute_use`]'s own real body, generic over *ctx*'s own
/// [`ParamsCtx`] rather than requiring an already-resolved [`Value`]
/// (`R = Value` is still exactly that, so every existing caller --
/// `tests/use_corpus.rs`'s golden-corpus replay, from PR #472,
/// which cannot name a [`CtxChain`]/[`CtxSource`] of its own:
/// both are `pub(crate)` to `exec/mod.rs` -- keeps compiling and
/// behaving unchanged). `core/use.py`'s own `UseRuntime.execute(store,
/// ctx)` takes *ctx* the exact same reference way; this function is
/// the closer match to replay the corpus against, not a test-only
/// detour.
#[allow(clippy::too_many_arguments)]
pub async fn execute_use_with_ctx<R: ParamsCtx>(
    op: &Op,
    use_op: &UseOp,
    store: &Store,
    parent: &NodeRef,
    ctx: &R,
    frame: &Frame,
    run_ctx: &RunContext<'_>,
    observer: &dyn RunObserver,
    token: &CancellationToken,
    // `cof run --resume` (issue #727, #567): whether this `use` may
    // continue inside its child when the saved state has matching steps of
    // it -- `core/use.py::UseRuntime.resume`.
    // Read, below, before this run's own reset ever touches
    // `meta.inputs`/`meta.orchestration_sha256`/`meta.expect` -- the
    // exact saved values `_SavedChildRun` reads off the *prior* run's
    // own node (`UseRuntime.execute`'s own read-before-reset order).
    resume: Resume,
) -> Result<(), VmError> {
    execute_use_or_refuse(
        op, use_op, store, parent, ctx, frame, run_ctx, observer, token, resume, &mut None,
    )
    .await
}

/// [`execute_use_with_ctx`], which leaves in *refusal* why the child was refused
/// before any step of it could run, each reason by itself. `None` if it began,
/// whatever became of it then.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn execute_use_or_refuse<R: ParamsCtx>(
    op: &Op,
    use_op: &UseOp,
    store: &Store,
    parent: &NodeRef,
    ctx: &R,
    frame: &Frame,
    run_ctx: &RunContext<'_>,
    observer: &dyn RunObserver,
    token: &CancellationToken,
    resume: Resume,
    refusal: &mut Option<Vec<String>>,
) -> Result<(), VmError> {
    let name = op
        .name
        .as_deref()
        .expect("a use effect's own Op always carries a name");

    let effect_node = store
        .ensure_dict(parent, Value::Str(name.to_string()))
        .map_err(store_err)?;
    if !effect_node
        .borrow()
        .contains_key(&Value::Str("value".to_string()))
    {
        set_leaf(store, &effect_node, "value", Value::None);
    }
    let meta_node = store
        .ensure_dict(&effect_node, Value::Str("meta".to_string()))
        .map_err(store_err)?;

    // `core/use.py::UseRuntime.execute`'s own `saved_child_run` --
    // read before any reset below touches `meta`.
    let record_children = record_children_enabled(run_ctx.runtime_config);
    let saved_child_run = match resume.is_saved() {
        true => SavedChildRun::of(store, &effect_node, &meta_node, record_children, &resume),
        false => None,
    };

    let legacy_ref = match &use_op.source {
        UseSource::Ref(s) | UseSource::Path(s) | UseSource::Orchestration(s) => Some(s.clone()),
        UseSource::Inline(_) | UseSource::InlineDocument(_) => None,
    };
    let is_inline = matches!(
        use_op.source,
        UseSource::Inline(_) | UseSource::InlineDocument(_)
    );
    let mut label = legacy_ref.clone().unwrap_or_else(|| "inline".to_string());

    set_leaf(store, &meta_node, "created_at", now_iso());
    set_leaf(store, &meta_node, "completed_at", Value::None);
    set_leaf(
        store,
        &meta_node,
        "orchestration",
        legacy_ref.clone().map(Value::Str).unwrap_or(Value::None),
    );
    set_leaf(store, &meta_node, "inline", Value::Bool(is_inline));
    set_leaf(store, &meta_node, "resolved_path", Value::None);
    set_leaf(store, &meta_node, "validation_errors", Value::None);
    set_leaf(store, &meta_node, "error", Value::None);
    set_leaf(store, &meta_node, "child_errors", Value::None);
    super::pop_leaf(&meta_node, CUT_OFF);
    set_leaf(store, &meta_node, "inputs", Value::None);
    set_leaf(store, &meta_node, "orchestration_sha256", Value::None);
    pop_leaf(&meta_node, "expect");
    pop_leaf(&meta_node, "retries_used");
    pop_leaf(&meta_node, "attempts");
    pop_leaf(&meta_node, "dry_run");

    // An optional label (#861), rendered against the same context the
    // child's own inputs render against, right before this use's own
    // start fires -- never the `label` text just above, which names the
    // child orchestration for a verbose line, not this feature.
    let (own_label, own_label_warning) = super::render_effect_label(op.label.as_ref(), ctx);
    if let Some(warning) = own_label_warning {
        let name_repr = Value::Str(name.to_string()).py_repr();
        log::warn!("Use {name_repr}: {warning}");
    }
    if let Some(own_label) = &own_label {
        set_leaf(store, &meta_node, "label", Value::Str(own_label.clone()));
    } else {
        pop_leaf(&meta_node, "label");
    }

    let effect_path = frame.effect_path(&op.path);
    let instance: InstanceId = observer.effect_start(&effect_path, own_label.as_deref());

    if run_ctx.dry_run {
        set_leaf(store, &meta_node, "completed_at", now_iso());
        set_leaf(store, &meta_node, "dry_run", Value::Bool(true));
        observer.effect_complete(
            &effect_path,
            instance,
            None,
            super::completed_at_is_truthy(store, &meta_node),
        );
        observer.write();
        return Ok(());
    }

    let max_attempts = use_op.retries.max_attempts.max(1);
    let base_backoff_ms = use_op.retries.backoff_ms;
    let mut next_delay_ms = base_backoff_ms;
    let mut attempts: Vec<Value> = Vec::new();
    // How many of them are those of the run that this one goes on with.
    let mut earlier_attempts = 0;
    // `--until`'s step ended in an attempt that failed. The next attempt runs all
    // the same, and the list around this effect stops after it.
    let mut ended = false;

    for attempt_index in 0..max_attempts {
        if attempt_index > 0 {
            if token.is_set() {
                return Err(record_use_cancelled(
                    store,
                    &meta_node,
                    &effect_path,
                    instance,
                    token,
                    observer,
                ));
            }
            tokio::select! {
                // First: a signal that came while this slept starts no attempt.
                biased;
                () = token.cancelled() => return Err(record_use_cancelled(
                    store, &meta_node, &effect_path, instance, token, observer,
                )),
                () = tokio::time::sleep(std::time::Duration::from_millis(u64::from(next_delay_ms))) => {}
            }
        }

        set_leaf(store, &effect_node, "value", Value::None);
        if attempt_index > 0 {
            // The previous attempt's child effects: kept in its own
            // `meta.attempts` entry below when `record_children` asks,
            // never left under the node for this attempt's to mix with
            // (issue #659).
            clear_child_record(&effect_node);
        }
        let attempt_started_at = now_iso();
        if attempt_index == 0 {
            set_leaf(store, &meta_node, "created_at", attempt_started_at.clone());
        }
        set_leaf(store, &meta_node, "completed_at", Value::None);
        set_leaf(store, &meta_node, "error", Value::None);
        set_leaf(store, &meta_node, "child_errors", Value::None);
        set_leaf(store, &meta_node, "inputs", Value::None);
        set_leaf(store, &meta_node, "orchestration_sha256", Value::None);
        pop_leaf(&meta_node, "expect");
        pop_leaf(&meta_node, "retries_used");
        observer.write();

        let mut attempt_children: Option<Value> = None;
        // `core/use.py`'s own `if saved_child_run is not None and
        // attempt_index == 0`: only the first attempt ever resumes; a
        // retry reruns the whole child from scratch -- a later attempt
        // that reaches this point at all has already had its own
        // record removed by `clear_child_record` above, so this is
        // `None` for every attempt but the first either way. Not yet
        // taken off *effect_node* -- `attempt_once` itself does that,
        // only once the child's inputs render and its interface check
        // both succeed (that function's own doc comment).
        let child_resume = match (resume.placed(), &saved_child_run) {
            _ if attempt_index > 0 => ChildResume::No,
            (Some(cursor), _) => match cursor.level() {
                Level::Child { sha256 } => ChildResume::At {
                    sha256: sha256.as_deref(),
                    rest: cursor.rest(),
                },
                level => unreachable!("a `use` was given {level:?}"),
            },
            (None, Some(saved)) => ChildResume::Saved(saved),
            (None, None) => ChildResume::No,
        };
        let attempt_result = attempt_once(
            op,
            use_op,
            name,
            &effect_node,
            &meta_node,
            ctx,
            frame,
            run_ctx,
            observer,
            token,
            store,
            &mut label,
            record_children,
            &mut attempt_children,
            &mut attempts,
            child_resume,
            attempt_index > 0,
            refusal,
        )
        .await;

        // The attempts before this one, those of a run that this one goes on with included.
        let retries = u32::try_from(attempts.len()).unwrap_or(u32::MAX);
        if attempt_index == 0 {
            earlier_attempts = attempts.len();
        }

        // As a tool's failure: once the signal is there, it is the interrupt's.
        // Not the child's own one: its steps know which of the two came first.
        let attempt_result = match attempt_result {
            Err(
                AttemptProblem::NotRetried { .. }
                | AttemptProblem::Retryable {
                    by_child: false, ..
                },
            ) if token.is_signalled() => Err(AttemptProblem::Fatal(VmError::Cancelled)),
            result => result,
        };

        let entry_error = match &attempt_result {
            Ok(()) => None,
            Err(AttemptProblem::Fatal(e)) => Some(e.to_string()),
            Err(AttemptProblem::NotRetried { message, .. })
            | Err(AttemptProblem::Retryable { message, .. }) => Some(message.clone()),
        };
        if let (Some(reasons), Some(error)) = (refusal.as_mut(), &entry_error) {
            if reasons.is_empty() {
                reasons.push(error.clone());
            }
        }
        let entry_completed_at = if attempt_result.is_ok() {
            read_key(store, &meta_node, "completed_at")
        } else {
            now_iso()
        };
        let entry_children = if record_children {
            Some(
                attempt_children
                    .take()
                    .unwrap_or_else(|| Value::Dict(Dict::new())),
            )
        } else {
            None
        };
        attempts.push(attempt_entry(
            store,
            &effect_node,
            &meta_node,
            attempt_started_at,
            entry_completed_at,
            entry_error,
            entry_children,
        ));

        let (message, py_class, child_record) = match attempt_result {
            Ok(()) => {
                if let Some(stop) = frame.stop_after().filter(|_| ended) {
                    stop.hand_on();
                }
                if retries > 0 {
                    set_leaf(
                        store,
                        &meta_node,
                        "retries_used",
                        Value::from(i64::from(retries)),
                    );
                    write_attempts(store, &meta_node, &attempts);
                }
                // #866: a `use` makes no base call of its own, so this is the
                // only `record_totals` call its own spend ever reaches --
                // only fires when one of its own attempts ran a model-mode
                // `expect:` check, retried ones included.
                record_totals(store, &meta_node, &attempts, earlier_attempts, observer);
                observer.effect_complete(
                    &effect_path,
                    instance,
                    None,
                    super::completed_at_is_truthy(store, &meta_node),
                );
                observer.write();
                return Ok(());
            }
            Err(AttemptProblem::Fatal(VmError::Cancelled)) => {
                return Err(record_use_cancelled(
                    store,
                    &meta_node,
                    &effect_path,
                    instance,
                    token,
                    observer,
                ));
            }
            Err(AttemptProblem::Fatal(VmError::Stopped)) => {
                set_leaf(store, &effect_node, "value", Value::None);
                observer.effect_complete(&effect_path, instance, None, false);
                observer.write();
                return Err(VmError::Stopped);
            }
            Err(AttemptProblem::Fatal(
                refused @ (VmError::Refused { .. } | VmError::ChildChanged(_)),
            )) => {
                let text = refused.to_string();
                note_cut_off(store, &meta_node, &refused);
                set_leaf(store, &meta_node, "error", Value::Str(text.clone()));
                let completed_at = now_iso();
                set_leaf(store, &meta_node, "completed_at", completed_at.clone());
                if retries > 0 {
                    set_leaf(
                        store,
                        &meta_node,
                        "retries_used",
                        Value::from(i64::from(retries)),
                    );
                    if let Some(Value::Dict(last)) = attempts.last_mut() {
                        last.insert(Value::from("completed_at"), completed_at);
                    }
                    write_attempts(store, &meta_node, &attempts);
                }
                observer.effect_complete(
                    &effect_path,
                    instance,
                    Some(&text),
                    super::completed_at_is_truthy(store, &meta_node),
                );
                observer.write();
                return Err(refused);
            }
            Err(AttemptProblem::Fatal(other)) => return Err(other),
            Err(AttemptProblem::NotRetried { message, py_class }) => (message, py_class, None),
            Err(AttemptProblem::Retryable {
                message,
                child_record,
                ..
            }) => (message, PyExc::RuntimeError, child_record),
        };

        set_leaf(store, &meta_node, "error", Value::Str(message.clone()));
        let is_last_attempt = retries.saturating_add(1) >= max_attempts;
        // [`PyExc::is_value_error_class`] covers every `ValueError`
        // subclass Python's own `isinstance` check would (issue
        // #513; PR #514), not just the bare
        // class -- `RecursionError` itself is a `RuntimeError`
        // subclass, checked separately.
        let retryable = !(py_class.is_value_error_class() || py_class == PyExc::RecursionError);
        ended |= frame.stop_after().and_then(StopAfter::take).is_some();
        if !is_last_attempt && retryable {
            // The finished attempts, readable (and on --live-state)
            // before the next one starts (issue #659).
            write_attempts(store, &meta_node, &attempts);
            observer.write();
            next_delay_ms = crate::retry::next_backoff_delay_ms(
                &crate::retry::RetryInfo::retryable(),
                retries,
                base_backoff_ms,
            );
            continue;
        }

        // `record_children`'s own failure-path graft lands here, never
        // above the `continue` -- `core/use.py`'s own outer `except`
        // (`use.py:1121-1127`) only ever reaches `_graft_child_record`
        // once an attempt's failure is final, exactly this point.
        if let Some(child_record) = &child_record {
            graft_child_record(&effect_node, child_record);
        }

        let completed_at = now_iso();
        set_leaf(store, &meta_node, "completed_at", completed_at.clone());
        if retries > 0 {
            set_leaf(
                store,
                &meta_node,
                "retries_used",
                Value::from(i64::from(retries)),
            );
            if let Some(Value::Dict(last)) = attempts.last_mut() {
                last.insert(Value::from("completed_at"), completed_at);
            }
            write_attempts(store, &meta_node, &attempts);
        }
        if message.to_lowercase().contains("validation failed") {
            set_leaf(
                store,
                &meta_node,
                "validation_errors",
                Value::Str(message.clone()),
            );
        }

        // #866: a `use` makes no base call of its own, so this is the
        // only `record_totals` call its own spend ever reaches on a
        // final failure -- only fires when one of its own attempts ran
        // a model-mode `expect:` check, retried ones included.
        record_totals(store, &meta_node, &attempts, earlier_attempts, observer);
        if let Some(stop) = frame.stop_after().filter(|_| ended) {
            stop.hand_on();
        }
        return match op.on_error {
            OnError::Fail => {
                let wrapped = format!("use '{name}' -> {label}: {message}");
                observer.effect_complete(
                    &effect_path,
                    instance,
                    Some(&message),
                    super::completed_at_is_truthy(store, &meta_node),
                );
                observer.write();
                Err(VmError::Raised {
                    py_class: PyExc::RuntimeError,
                    message: wrapped,
                    cause: electricity_tools::ErrorCause::None,
                    cause_class: Some(py_class),
                })
            }
            OnError::Skip | OnError::Continue => {
                set_leaf(store, &effect_node, "value", Value::None);
                // This `use`'s own node still reports *message* -- the
                // absorbed failure stays this node's own record, exactly
                // like a `dynamic`'s own `meta.error` keeps the body's
                // failure rather than the signal (#272's rule) -- only
                // the exception this call returns differs.
                observer.effect_complete(
                    &effect_path,
                    instance,
                    Some(&message),
                    super::completed_at_is_truthy(store, &meta_node),
                );
                observer.write();
                // The interrupt is never lost just because this `use`'s
                // own on_error degraded a failure a nested effect's own
                // `on_error: fail` had already explicitly let win over
                // the very same signal (#799).
                if token.is_signalled() {
                    return Err(VmError::Cancelled);
                }
                Ok(())
            }
            OnError::Break => unreachable!("a use effect's own on_error is never Break"),
        };
    }
    unreachable!("the attempt loop always returns on its last iteration")
}

/// Wraps whatever [`RunObserver`] [`run_isolated_inner`] was handed:
/// drops the child root's own `effect_start`/`effect_complete` pair
/// (this module's own doc comment) and forwards every other hook
/// unchanged, `write()` included -- a child's own write is just an
/// ordinary store change as far as the parent's live-state mirror is
/// concerned (issue #662). [`run_isolated_inner`] registers the
/// child's own live root once, directly on *its own* `observer`
/// argument (not through this wrapper), before this wrapper's first
/// use; the mirror pulls the child's own current content lazily from
/// that root every time it actually publishes, the same way it
/// already does for a tree's own branches, so `write()` here never
/// needs to take -- or throttle -- a snapshot of its own at all (the
/// #472 bound: a long loop inside the child calling `write()` once per
/// leaf write now costs this wrapper nothing beyond the one forwarded
/// call).
struct ChildObserver<'a> {
    parent: &'a dyn RunObserver,
    root_path: EffectPath,
    /// Whether a `flow: tree` loop/dynamic inside this child forwards
    /// its own `dispatch` announcement to *parent* at all -- `true` for
    /// a `use` child (`core/use.py::UseRuntime.execute`'s own child
    /// `Store` wires `concurrent_dispatch=_namespaced_dispatch_cb(...)`),
    /// `false` for a decomposition child (`core/decompose.py::
    /// _build_child_store` never passes `concurrent_dispatch` at all,
    /// issue #682): the one difference between the two child shapes
    /// this one shared wrapper otherwise treats identically.
    forward_dispatch: bool,
}

impl RunObserver for ChildObserver<'_> {
    fn effect_start(&self, path: &EffectPath, label: Option<&str>) -> InstanceId {
        if *path == self.root_path {
            return 0;
        }
        self.parent.effect_start(path, label)
    }

    fn effect_complete(
        &self,
        path: &EffectPath,
        instance: InstanceId,
        error: Option<&str>,
        completed_at_is_truthy: bool,
    ) {
        if *path == self.root_path {
            return;
        }
        self.parent
            .effect_complete(path, instance, error, completed_at_is_truthy);
    }

    // A child loop's `dispatch` must carry the same absolute path its
    // own `start`/`end` events use (#483, matching `core/use.py`'s
    // `_namespaced_dispatch_cb`) -- and like every other hook here,
    // *path* already is that path: it comes from this crate's own
    // child [`Frame`], which composes every path through
    // [`Frame::effect_path`], already namespaced under the `use` node.
    // No rewriting needed; forward it unchanged.
    // A labelled loop's own `pass` line (#861) carries the same
    // absolute, already-namespaced path its `start`/`end` do -- same
    // reasoning as `dispatch` just below, forwarded unconditionally
    // (never gated on `forward_dispatch`: a pass names *this* loop's
    // own pass regardless of whether a tree dispatch above it also
    // announces concurrency).
    fn pass_started(&self, path: &EffectPath, iteration: usize, label: &str) {
        self.parent.pass_started(path, iteration, label);
    }

    fn dispatch(&self, path: &EffectPath, branches: usize, concurrency: usize) {
        if self.forward_dispatch {
            self.parent.dispatch(path, branches, concurrency);
        }
    }

    fn write(&self) {
        self.parent.write();
    }

    fn write_passing(&self) {
        self.parent.write_passing();
    }

    fn step_begins(&self) {
        self.parent.step_begins();
    }

    fn warning(&self, message: &str) {
        self.parent.warning(message);
    }

    // A report's own path is already namespaced under the `use` node
    // the same way `dispatch`'s own path is (`Frame::effect_path`) --
    // no rewriting needed, same as `dispatch`/`warning` above.
    fn report(
        &self,
        path: &EffectPath,
        level: electricity_bytecode::ReportLevel,
        message: &str,
        data: Option<&Value>,
    ) {
        self.parent.report(path, level, message, data);
    }

    fn record_totals(&self, meta: &Value) {
        self.parent.record_totals(meta);
    }

    // An `if`/`while` condition's own decision line (#628) carries the
    // same already-namespaced path as `report`/`dispatch` above -- no
    // rewriting needed, just forwarding.
    fn decision(&self, path: &EffectPath, payload: &Value) {
        self.parent.decision(path, payload);
    }

    // Without this override, a use child's own `if`/`while` would never
    // build a decision payload to forward at all -- the trait's own
    // default (`false`) shadows the parent observer's real answer.
    fn wants_decisions(&self) -> bool {
        self.parent.wants_decisions()
    }

    fn register_child_graft(&self, node_path: &EffectPath, child_root: &NodeRef) {
        self.parent.register_child_graft(node_path, child_root);
    }

    fn clear_graft(&self, node_path: &EffectPath, child_root: &NodeRef) {
        self.parent.clear_graft(node_path, child_root);
    }

    // Issue #465: a tree nested inside this `use` child registers its
    // own branches at its own, already-namespaced path (same reasoning
    // as `dispatch`, above) -- the branch `NodeRef`s themselves belong
    // to the child's own `Store`, not the parent run's store, but
    // `RunObserver::register_tree_branches`'s own contract only ever
    // reads one lazily, through whichever `Store` the caller happens
    // to resolve it with (`Store::saved` doesn't depend on `self`),
    // so forwarding the `NodeRef`s unchanged is correct regardless of
    // which store they came from -- the same reason `register_child_graft`
    // above can forward *child_root* unchanged too.
    fn register_tree_branches(&self, node_path: &EffectPath, branches: &[NodeRef]) {
        self.parent.register_tree_branches(node_path, branches);
    }

    fn clear_tree_branches(&self, node_path: &EffectPath, branches: &[NodeRef]) {
        self.parent.clear_tree_branches(node_path, branches);
    }

    // A streamed prompt's own progress line already carries its own,
    // already-namespaced path and the parent's own instance id (both
    // passed through unchanged, same reasoning as `dispatch`/`report`
    // above) -- no rewriting needed, just forwarding.
    fn ask(&self, path: &EffectPath, instance: InstanceId, countdown_ms: Option<u64>) {
        self.parent.ask(path, instance, countdown_ms);
    }

    fn progress(&self, path: &EffectPath, instance: InstanceId, attempt: u32, data: &ProgressData) {
        self.parent.progress(path, instance, attempt, data);
    }
}

/// [`run_isolated`]'s own private body -- see this module's own doc
/// comment for why *execute_use* calls this directly instead of the
/// public, signature-fixed wrapper.
#[allow(clippy::too_many_arguments)]
async fn run_isolated_inner(
    program: &Program,
    initial_state: Value,
    // `cof run --resume` (#567): the taken, still-live-aliased record
    // [`execute_use`]'s own caller seeds the child root with, when a
    // saved record matched -- inserted directly as a [`Slot::Node`]
    // under [`CHILD_ROOT`] after *initial_state* is applied (never
    // folded into *initial_state* itself, which only ever carries
    // plain [`Value`]s, incapable of representing a [`Slot::Node`]'s
    // own aliasing). `Some` also means this run resumes: threaded
    // straight into `execute_dynamic`'s own `resume_active`.
    resume_prime: Option<(IndexMap<Value, Slot>, Resume)>,
    frame: &Frame,
    run_ctx: &RunContext<'_>,
    observer: &dyn RunObserver,
    token: &CancellationToken,
    forward_dispatch: bool,
) -> (Store, Result<(), VmError>) {
    let child_store = Store::new();
    let mut initial_state = initial_state;
    if let Value::Dict(dict) = &mut initial_state {
        for (key, value) in std::mem::take(dict) {
            child_store.set_leaf(&child_store.root, key, value);
        }
    }
    let mut resume = Resume::No;
    if let Some((prime_entries, resume_prime)) = resume_prime {
        resume = resume_prime;
        child_store.root.borrow_mut().insert(
            Value::Str(CHILD_ROOT.to_string()),
            Slot::Node(node_from_entries(prime_entries)),
        );
    }
    let root_path = frame.effect_path(&EffectPath::root());
    // Registered once, before the child could have written anything --
    // a live-state mirror pulls this root's own current content lazily
    // every time it publishes (issue #662), rather than this call
    // pushing a snapshot of its own.
    observer.register_child_graft(&root_path, &child_store.root);
    let wrapped = ChildObserver {
        parent: observer,
        root_path: root_path.clone(),
        forward_dispatch,
    };
    let result = crate::exec::dynamic::execute_dynamic(
        &program.root,
        &child_store,
        &child_store.root,
        &Vec::new(),
        frame,
        run_ctx,
        &wrapped,
        token,
        resume,
        true,
    )
    .await;
    // Only its outputs may stay, so the end of its last step has to be saved before.
    observer.step_begins();
    observer.clear_graft(&root_path, &child_store.root);
    (child_store, result)
}

/// Runs *program* against a fresh, isolated [`Store`] seeded with
/// *initial_state* (never the parent's own store) -- there is no
/// `core/use.py::_run_isolated` to port this from: `UseRuntime.execute`
/// builds its own child `Store` inline, with no separate function of
/// its own. Shared by `use` and decomposition.
///
/// Returns the [`Store`] *and* the run's own result, always, rather
/// than discarding the store on an `Err` the way a plain `Result<Store,
/// VmError>` would: `core/decompose.py::_execute_plan`/
/// `_execute_split_plan` both graft `runtime.state.record_children`
/// onto the decomposing node in a `finally`, grafting whatever the
/// child got to even mid-failure -- the caller needs the store back on
/// every path to do the same.
pub async fn run_isolated(
    program: &Program,
    initial_state: Value,
    frame: &Frame,
    run_ctx: &RunContext<'_>,
    observer: &dyn RunObserver,
    token: &CancellationToken,
) -> (Store, Result<(), VmError>) {
    // `false`: never forwards a `dispatch` announcement -- the one
    // difference from `use`'s own direct call to `run_isolated_inner`
    // (`ChildObserver::forward_dispatch`'s own doc comment), matching
    // `core/decompose.py::_build_child_store`'s own omission of
    // `concurrent_dispatch` (issue #682). `None`: decomposition has no
    // `--resume` of its own (out of scope, issue #727).
    run_isolated_inner(
        program,
        initial_state,
        None,
        frame,
        run_ctx,
        observer,
        token,
        false,
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exec::CtxSource;
    use crate::observer::NullObserver;
    use electricity_bytecode::{LeafKind, NodeKind};
    use electricity_config::ComplexitySettings;
    use std::collections::BTreeSet;
    use std::rc::Rc;

    /// PR #472: a
    /// retryable child-run failure must *collect* its own
    /// `record_children` record, never apply it -- only [`execute_use`]
    /// applies it, and only once it knows this attempt is the last one.
    /// This white-box test calls [`attempt_once`] directly (its own
    /// private items aren't reachable from the `tests/` integration
    /// suite) against an inline child that always fails deterministically
    /// (`json` tool, `mode: parse` on malformed input, `on_error: fail`
    /// so the child's own run itself raises) and checks both halves of
    /// the contract: the failure is retryable and carries the child's
    /// own record, and *effect_node* -- the use node [`execute_use`]
    /// would later graft onto -- was not mutated by `attempt_once`
    /// itself.
    #[tokio::test]
    async fn a_retryable_child_failure_collects_its_own_record_children_without_applying_it() {
        let inline_yaml = "\
effects:\n  - type: tool\n    name: inner\n    provider: json\n    params: {mode: parse, input: \"not json\"}\n";
        let use_op = UseOp {
            resume_mode: electricity_bytecode::ResumeMode::Continue,
            parent_trusted: false,
            source: UseSource::Inline(electricity_bytecode::TemplateText::new(
                inline_yaml.to_string(),
                true,
                electricity_bytecode::Escape::Html,
            )),
            inputs: None,
            outputs: None,
            validate: true,
            retries: electricity_bytecode::RetryPolicy {
                max_attempts: 2,
                backoff_ms: 0,
            },
            expect: None,
            description: None,
            allow_tools: std::collections::BTreeSet::new(),
            force_generated: false,
            generating_effect_path_override: None,
            model: None,
            provider: None,
        };
        let op = Op {
            path: EffectPath::root().push_name("step"),
            name: Some("step".to_string()),
            kind: NodeKind::Leaf(Box::new(LeafKind::Use(use_op.clone()))),
            on_error: OnError::Fail,
            labels: None,
            enabled: true,
            resume_mode: electricity_bytecode::ResumeMode::Continue,
            label: None,
        };

        let store = Store::new();
        let effect_node = store
            .ensure_dict(&store.root, Value::Str("step".to_string()))
            .unwrap();
        set_leaf(&store, &effect_node, "value", Value::None);
        let meta_node = store
            .ensure_dict(&effect_node, Value::Str("meta".to_string()))
            .unwrap();

        let mut registry = electricity_tools::ToolRegistry::new();
        registry.register(Box::new(electricity_tools::json::JsonTool));
        let limiter = crate::Limiter::new();
        let runtime_config = Value::None;
        let adapters = crate::adapter::AdapterRegistry::new();
        let complexity = ComplexitySettings::default();
        let orchestration_dir = std::path::Path::new(".");
        let declared_prompts = indexmap::IndexMap::new();
        let effect_names = BTreeSet::new();
        let run_ctx = RunContext {
            registry: &registry,
            limiter: &limiter,
            model: "",
            adapter: "_noop",
            runtime_config: &runtime_config,
            dry_run: false,
            armed: false,
            adapters: &adapters,
            default_adapter: Rc::new(crate::adapter::NoopAdapter),
            model_locked: false,
            adapter_timeout: Some(120.into()),
            complexity: &complexity,
            decomposition_depth: 0,
            orchestration_dir,
            declared_prompts: &declared_prompts,
            effect_names: &effect_names,
            supported: electricity_bytecode::Supported::m0(&[]),
        };
        let frame = Frame::root();
        let observer = NullObserver;
        let token = CancellationToken::new();
        let mut label = "inline".to_string();

        let result = attempt_once(
            &op,
            &use_op,
            "step",
            &effect_node,
            &meta_node,
            &Value::None,
            &frame,
            &run_ctx,
            &observer,
            &token,
            &store,
            &mut label,
            true, // record_children
            &mut None,
            &mut Vec::new(),
            ChildResume::No,
            false,
            &mut None,
        )
        .await;

        let AttemptProblem::Retryable { child_record, .. } = result.expect_err(
            "a child whose own run fails must be a retryable AttemptProblem, not applied here",
        ) else {
            panic!("expected AttemptProblem::Retryable");
        };
        assert!(
            child_record.is_some(),
            "record_children was true and the child did run, so a record must be collected"
        );
        assert!(
            effect_node
                .borrow()
                .get(&Value::Str("inner".to_string()))
                .is_none(),
            "attempt_once must never graft record_children itself -- only execute_use, \
             once it knows this attempt is final, may"
        );

        // The collected record is still real, live child data -- grafting
        // it by hand (exactly what `execute_use` does once an attempt is
        // final) does carry the child's own content.
        graft_child_record(&effect_node, &child_record.unwrap());
        assert!(
            effect_node
                .borrow()
                .contains_key(&Value::Str("inner".to_string())),
            "the collected record must be the real child node, graftable by the caller"
        );
    }

    /// Issue #400: `value.result` is too large for CEL's 64-bit `int`
    /// -- `evaluate_cel_expect`'s own `_to_cel` conversion raises a bare
    /// `ValueError("overflow")` before Circuitry's own `evaluate_expect`
    /// ever gets a `CelEvaluationError` to catch, and `core/use.py`'s
    /// own `except (ValueError, RecursionError)` re-raises it
    /// immediately, with no retry regardless of `retries.max_attempts` --
    /// unlike `core/tool.py`'s attempt loop, which retries the same
    /// exception like any other.
    #[tokio::test]
    async fn an_overflowing_cel_expect_is_not_retried() {
        let inline_yaml = "effects:\n  - type: tool\n    name: inner\n    provider: json\n    params: {mode: parse, input: \"1180591620717411303424\"}\n";
        let mut outputs = indexmap::IndexMap::new();
        outputs.insert("result".to_string(), "prime.inner.value".to_string());
        let use_op = UseOp {
            resume_mode: electricity_bytecode::ResumeMode::Continue,
            parent_trusted: false,
            source: UseSource::Inline(electricity_bytecode::TemplateText::new(
                inline_yaml.to_string(),
                true,
                electricity_bytecode::Escape::Html,
            )),
            inputs: None,
            outputs: Some(outputs),
            validate: true,
            retries: electricity_bytecode::RetryPolicy {
                max_attempts: 3,
                backoff_ms: 0,
            },
            expect: Some(ExpectCondition::Cel {
                expr: "value.result == value.result".to_string(),
            }),
            description: None,
            allow_tools: std::collections::BTreeSet::new(),
            force_generated: false,
            generating_effect_path_override: None,
            model: None,
            provider: None,
        };
        let op = Op {
            path: EffectPath::root().push_name("step"),
            name: Some("step".to_string()),
            kind: NodeKind::Leaf(Box::new(LeafKind::Use(use_op.clone()))),
            on_error: OnError::Fail,
            labels: None,
            enabled: true,
            resume_mode: electricity_bytecode::ResumeMode::Continue,
            label: None,
        };

        let store = Store::new();
        let effect_node = store
            .ensure_dict(&store.root, Value::Str("step".to_string()))
            .unwrap();
        set_leaf(&store, &effect_node, "value", Value::None);
        let meta_node = store
            .ensure_dict(&effect_node, Value::Str("meta".to_string()))
            .unwrap();

        let mut registry = electricity_tools::ToolRegistry::new();
        registry.register(Box::new(electricity_tools::json::JsonTool));
        let limiter = crate::Limiter::new();
        let runtime_config = Value::None;
        let adapters = crate::adapter::AdapterRegistry::new();
        let complexity = ComplexitySettings::default();
        let orchestration_dir = std::path::Path::new(".");
        let declared_prompts = indexmap::IndexMap::new();
        let effect_names = BTreeSet::new();
        let run_ctx = RunContext {
            registry: &registry,
            limiter: &limiter,
            model: "",
            adapter: "_noop",
            runtime_config: &runtime_config,
            dry_run: false,
            armed: false,
            adapters: &adapters,
            default_adapter: Rc::new(crate::adapter::NoopAdapter),
            model_locked: false,
            adapter_timeout: Some(120.into()),
            complexity: &complexity,
            decomposition_depth: 0,
            orchestration_dir,
            declared_prompts: &declared_prompts,
            effect_names: &effect_names,
            supported: electricity_bytecode::Supported::m0(&[]),
        };
        let frame = Frame::root();
        let observer = NullObserver;
        let token = CancellationToken::new();
        let mut label = "inline".to_string();

        let result = attempt_once(
            &op,
            &use_op,
            "step",
            &effect_node,
            &meta_node,
            &Value::None,
            &frame,
            &run_ctx,
            &observer,
            &token,
            &store,
            &mut label,
            false,
            &mut None,
            &mut Vec::new(),
            ChildResume::No,
            false,
            &mut None,
        )
        .await;

        let AttemptProblem::NotRetried { message, py_class } =
            result.expect_err("an overflowing expect must be an AttemptProblem")
        else {
            panic!("expected AttemptProblem::NotRetried");
        };
        assert_eq!(message, "overflow");
        assert_eq!(py_class, electricity_tools::PyExc::ValueError);
        assert!(
            !meta_node
                .borrow()
                .contains_key(&Value::Str("expect".to_string())),
            "meta.expect must never be set for an overflowing expect"
        );
    }

    /// A fixed-error adapter for the model-expect classification tests
    /// below -- `AdapterError::py_class` is the only thing those tests
    /// care about.
    struct FailingAdapter {
        py_class: electricity_tools::PyExc,
    }

    #[async_trait::async_trait(?Send)]
    impl crate::adapter::Adapter for FailingAdapter {
        fn name(&self) -> &str {
            "fake"
        }

        async fn generate(
            &self,
            _model: &str,
            _prompt: &str,
            _options: &crate::adapter::GenerateOptions,
            _call: &crate::adapter::CallContext<'_>,
        ) -> Result<crate::adapter::GenerateResult, crate::adapter::AdapterError> {
            Err(crate::adapter::AdapterError {
                message: "boom".to_string(),
                retry: crate::retry::RetryInfo::not_retryable(),
                py_class: self.py_class,
            })
        }

        async fn check(&self) -> crate::adapter::CheckResult {
            crate::adapter::CheckResult {
                ok: true,
                ..Default::default()
            }
        }
    }

    /// Captures the *timeout* a `use` effect's own model
    /// `expect:` dispatches with, replying `"yes"` so the attempt
    /// succeeds -- issue #513: a `use` effect has no
    /// timeout of its own, so this call site must forward
    /// `run_ctx.adapter_timeout` verbatim, never a tool-shaped
    /// resolved value (that's `tool.rs`'s own call site instead).
    #[derive(Default)]
    struct TimeoutCapturingAdapter {
        seen: std::cell::RefCell<Option<crate::adapter::SetTimeout>>,
    }

    #[async_trait::async_trait(?Send)]
    impl crate::adapter::Adapter for TimeoutCapturingAdapter {
        fn name(&self) -> &str {
            "fake"
        }

        async fn generate(
            &self,
            _model: &str,
            _prompt: &str,
            _options: &crate::adapter::GenerateOptions,
            call: &crate::adapter::CallContext<'_>,
        ) -> Result<crate::adapter::GenerateResult, crate::adapter::AdapterError> {
            self.seen.replace(call.timeout.clone());
            Ok(crate::adapter::GenerateResult {
                text: "yes".to_string(),
                raw: Value::None,
                tokens_sent: Some(1),
                tokens_received: Some(1),
                tokens_cached_in: None,
                tokens_cache_write: None,
                finish_reason: None,
                warnings: Vec::new(),
                cost_usd: None,
                citations: None,
            })
        }

        async fn check(&self) -> crate::adapter::CheckResult {
            crate::adapter::CheckResult {
                ok: true,
                ..Default::default()
            }
        }
    }

    /// Issue #513: the outer `execute_use_with_ctx`
    /// retry check, not just `attempt_once`'s own `Raised`
    /// classification, must not retry a `TemplateError` -- a render
    /// failure in the expect template itself (subscripting a `bool`
    /// like a list, the same trigger `exec::prompt`'s own render-
    /// failure tests use), with `retries.max_attempts: 2` so a retry
    /// would be observable as a second attempt (`meta.retries_used`
    /// set).
    #[tokio::test]
    async fn a_uses_model_expect_template_error_is_not_retried_by_the_outer_loop() {
        let inline_yaml = "effects:\n  - type: tool\n    name: inner\n    provider: json\n    params: {mode: stringify, input: 1}\n";
        let use_op = UseOp {
            resume_mode: electricity_bytecode::ResumeMode::Continue,
            parent_trusted: false,
            source: UseSource::Inline(electricity_bytecode::TemplateText::new(
                inline_yaml.to_string(),
                true,
                electricity_bytecode::Escape::Html,
            )),
            inputs: None,
            outputs: None,
            validate: true,
            retries: electricity_bytecode::RetryPolicy {
                max_attempts: 2,
                backoff_ms: 0,
            },
            expect: Some(ExpectCondition::Model {
                template: electricity_bytecode::TemplateText::new(
                    "{{meta.inline.0}} ok?",
                    false,
                    electricity_bytecode::Escape::Html,
                ),
            }),
            description: None,
            allow_tools: std::collections::BTreeSet::new(),
            force_generated: false,
            generating_effect_path_override: None,
            model: None,
            provider: None,
        };
        let op = Op {
            path: EffectPath::root().push_name("step"),
            name: Some("step".to_string()),
            kind: NodeKind::Leaf(Box::new(LeafKind::Use(use_op.clone()))),
            on_error: OnError::Fail,
            labels: None,
            enabled: true,
            resume_mode: electricity_bytecode::ResumeMode::Continue,
            label: None,
        };

        let store = Store::new();
        let mut registry = electricity_tools::ToolRegistry::new();
        registry.register(Box::new(electricity_tools::json::JsonTool));
        let limiter = crate::Limiter::new();
        let runtime_config = Value::None;
        let adapters = crate::adapter::AdapterRegistry::new();
        let complexity = ComplexitySettings::default();
        let orchestration_dir = std::path::Path::new(".");
        let declared_prompts = indexmap::IndexMap::new();
        let effect_names = BTreeSet::new();
        let run_ctx = RunContext {
            registry: &registry,
            limiter: &limiter,
            model: "m",
            adapter: "fake",
            runtime_config: &runtime_config,
            dry_run: false,
            armed: false,
            adapters: &adapters,
            default_adapter: Rc::new(crate::adapter::NoopAdapter),
            model_locked: false,
            adapter_timeout: Some(120.into()),
            complexity: &complexity,
            decomposition_depth: 0,
            orchestration_dir,
            declared_prompts: &declared_prompts,
            effect_names: &effect_names,
            supported: electricity_bytecode::Supported::m0(&[]),
        };
        let frame = Frame::root();
        let observer = NullObserver;
        let token = CancellationToken::new();

        let err = execute_use_with_ctx(
            &op,
            &use_op,
            &store,
            &store.root,
            &Value::None,
            &frame,
            &run_ctx,
            &observer,
            &token,
            Resume::No,
        )
        .await
        .expect_err("a TemplateError-class expect failure must still fail the use effect");

        let VmError::Raised { cause_class, .. } = err else {
            panic!("expected VmError::Raised, got {err:?}")
        };
        assert_eq!(
            cause_class,
            Some(PyExc::TemplateError),
            "the outer loop must classify the final failure as TemplateError"
        );

        let snapshot = store.snapshot(&store.root);
        let step = snapshot
            .as_dict()
            .unwrap()
            .get(&Value::from("step"))
            .unwrap()
            .as_dict()
            .unwrap();
        let meta = step.get(&Value::from("meta")).unwrap().as_dict().unwrap();
        assert_eq!(
            meta.get(&Value::from("retries_used")),
            None,
            "a TemplateError must not be retried, so there is never a second attempt"
        );
    }

    #[tokio::test]
    async fn a_uses_model_expect_dispatches_with_the_run_adapter_budget() {
        let inline_yaml = "effects:\n  - type: tool\n    name: inner\n    provider: json\n    params: {mode: stringify, input: 1}\n";
        let use_op = UseOp {
            resume_mode: electricity_bytecode::ResumeMode::Continue,
            parent_trusted: false,
            source: UseSource::Inline(electricity_bytecode::TemplateText::new(
                inline_yaml.to_string(),
                true,
                electricity_bytecode::Escape::Html,
            )),
            inputs: None,
            outputs: None,
            validate: true,
            retries: electricity_bytecode::RetryPolicy {
                max_attempts: 1,
                backoff_ms: 0,
            },
            expect: Some(ExpectCondition::Model {
                template: electricity_bytecode::TemplateText::new(
                    "ok?",
                    false,
                    electricity_bytecode::Escape::Html,
                ),
            }),
            description: None,
            allow_tools: std::collections::BTreeSet::new(),
            force_generated: false,
            generating_effect_path_override: None,
            model: None,
            provider: None,
        };
        let op = Op {
            path: EffectPath::root().push_name("step"),
            name: Some("step".to_string()),
            kind: NodeKind::Leaf(Box::new(LeafKind::Use(use_op.clone()))),
            on_error: OnError::Fail,
            labels: None,
            enabled: true,
            resume_mode: electricity_bytecode::ResumeMode::Continue,
            label: None,
        };

        let store = Store::new();
        let effect_node = store
            .ensure_dict(&store.root, Value::Str("step".to_string()))
            .unwrap();
        set_leaf(&store, &effect_node, "value", Value::None);
        let meta_node = store
            .ensure_dict(&effect_node, Value::Str("meta".to_string()))
            .unwrap();

        let mut registry = electricity_tools::ToolRegistry::new();
        registry.register(Box::new(electricity_tools::json::JsonTool));
        let limiter = crate::Limiter::new();
        let runtime_config = Value::None;
        let adapters = crate::adapter::AdapterRegistry::new();
        let complexity = ComplexitySettings::default();
        let orchestration_dir = std::path::Path::new(".");
        let declared_prompts = indexmap::IndexMap::new();
        let effect_names = BTreeSet::new();
        let adapter = Rc::new(TimeoutCapturingAdapter::default());
        let run_ctx = RunContext {
            registry: &registry,
            limiter: &limiter,
            model: "m",
            adapter: "fake",
            runtime_config: &runtime_config,
            dry_run: false,
            armed: false,
            adapters: &adapters,
            default_adapter: adapter.clone(),
            model_locked: false,
            adapter_timeout: Some(77.into()),
            complexity: &complexity,
            decomposition_depth: 0,
            orchestration_dir,
            declared_prompts: &declared_prompts,
            effect_names: &effect_names,
            supported: electricity_bytecode::Supported::m0(&[]),
        };
        let frame = Frame::root();
        let observer = NullObserver;
        let token = CancellationToken::new();
        let mut label = "inline".to_string();

        let result = attempt_once(
            &op,
            &use_op,
            "step",
            &effect_node,
            &meta_node,
            &Value::None,
            &frame,
            &run_ctx,
            &observer,
            &token,
            &store,
            &mut label,
            false,
            &mut None,
            &mut Vec::new(),
            ChildResume::No,
            false,
            &mut None,
        )
        .await;
        assert!(result.is_ok(), "a model expect answered 'yes' must succeed");

        assert_eq!(
            adapter.seen.take(),
            Some(77.into()),
            "a use effect's own model expect must dispatch with run_ctx.adapter_timeout, \
             never a tool-shaped resolved timeout"
        );
    }

    #[tokio::test]
    async fn a_use_with_no_outputs_still_records_totals_for_its_own_model_expect() {
        // #866: a `use` effect makes no base call of its own, so this is
        // the only chance its own `expect:` check's tokens ever get to
        // `record_totals` -- without it, that spend never reaches
        // `runtime.last_run.totals` at all.
        let inline_yaml = "effects:\n  - type: tool\n    name: inner\n    provider: json\n    params: {mode: stringify, input: 1}\n";
        let use_op = UseOp {
            resume_mode: electricity_bytecode::ResumeMode::Continue,
            parent_trusted: false,
            source: UseSource::Inline(electricity_bytecode::TemplateText::new(
                inline_yaml.to_string(),
                true,
                electricity_bytecode::Escape::Html,
            )),
            inputs: None,
            outputs: None,
            validate: true,
            retries: electricity_bytecode::RetryPolicy {
                max_attempts: 1,
                backoff_ms: 0,
            },
            expect: Some(ExpectCondition::Model {
                template: electricity_bytecode::TemplateText::new(
                    "ok?",
                    false,
                    electricity_bytecode::Escape::Html,
                ),
            }),
            description: None,
            allow_tools: std::collections::BTreeSet::new(),
            force_generated: false,
            generating_effect_path_override: None,
            model: None,
            provider: None,
        };
        let op = Op {
            path: EffectPath::root().push_name("step"),
            name: Some("step".to_string()),
            kind: NodeKind::Leaf(Box::new(LeafKind::Use(use_op.clone()))),
            on_error: OnError::Fail,
            labels: None,
            enabled: true,
            resume_mode: electricity_bytecode::ResumeMode::Continue,
            label: None,
        };

        let store = Store::new();
        let mut registry = electricity_tools::ToolRegistry::new();
        registry.register(Box::new(electricity_tools::json::JsonTool));
        let limiter = crate::Limiter::new();
        let runtime_config = Value::None;
        let adapters = crate::adapter::AdapterRegistry::new();
        let complexity = ComplexitySettings::default();
        let orchestration_dir = std::path::Path::new(".");
        let declared_prompts = indexmap::IndexMap::new();
        let effect_names = BTreeSet::new();
        let adapter = Rc::new(TimeoutCapturingAdapter::default());
        let run_ctx = RunContext {
            registry: &registry,
            limiter: &limiter,
            model: "m",
            adapter: "fake",
            runtime_config: &runtime_config,
            dry_run: false,
            armed: false,
            adapters: &adapters,
            default_adapter: adapter,
            model_locked: false,
            adapter_timeout: Some(120.into()),
            complexity: &complexity,
            decomposition_depth: 0,
            orchestration_dir,
            declared_prompts: &declared_prompts,
            effect_names: &effect_names,
            supported: electricity_bytecode::Supported::m0(&[]),
        };
        let frame = Frame::root();
        let token = CancellationToken::new();

        #[derive(Default)]
        struct CapturingObserver {
            calls: std::cell::Cell<u32>,
            last: std::cell::RefCell<Option<Value>>,
        }
        impl RunObserver for CapturingObserver {
            fn record_totals(&self, meta: &Value) {
                self.calls.set(self.calls.get() + 1);
                *self.last.borrow_mut() = Some(meta.clone());
            }
        }
        let observer = CapturingObserver::default();

        execute_use_with_ctx(
            &op,
            &use_op,
            &store,
            &store.root,
            &Value::None,
            &frame,
            &run_ctx,
            &observer,
            &token,
            Resume::No,
        )
        .await
        .expect("a model expect answered 'yes' must succeed");

        assert_eq!(
            observer.calls.get(),
            1,
            "a use with no base call of its own must still reach record_totals for its own expect: check"
        );
        let last = observer
            .last
            .borrow()
            .clone()
            .expect("record_totals was called");
        let expect_meta = last
            .as_dict()
            .unwrap()
            .get(&Value::from("expect"))
            .unwrap()
            .as_dict()
            .unwrap();
        assert_eq!(
            expect_meta.get(&Value::from("tokens_sent")),
            Some(&Value::from(1i64))
        );
    }

    /// Issue #513's settled question 5: `core/use.py`'s own `except
    /// (ValueError, RecursionError)` split -- a raised model-expect
    /// failure is retried unless its own Python class is one of that
    /// pair. An `AdapterCallError` (what electricity's own real
    /// adapters raise for a transport-level failure, e.g.
    /// `electricity_adapters::openai`'s own non-zero-exit curl
    /// outcome) is retried even though that failure's own `RetryInfo`
    /// can be `not_retryable()` (`classify_curl_outcome`) -- the
    /// retry/fail split for an `expect:`'s own raised failure is
    /// decided by exception class alone, never by `RetryInfo`. A
    /// malformed response body (`non_json_error` and its siblings)
    /// raises plain `RuntimeError` instead, also retried here, since
    /// neither class is in [`PyExc::is_value_error_class`]'s set.
    #[tokio::test]
    async fn a_model_expects_adaptercallerror_failure_is_retried_despite_not_retryable() {
        let problem = model_expect_attempt_problem(electricity_tools::PyExc::AdapterCallError)
            .await
            .expect_err("an AdapterCallError-class failure must be an AttemptProblem");
        assert!(
            matches!(problem, AttemptProblem::Retryable { .. }),
            "expected Retryable"
        );
    }

    /// The other half of the same split: a `ValueError`-class failure
    /// (a template render failure's own `TemplateError` counts as one,
    /// that variant's own doc comment) is never retried.
    #[tokio::test]
    async fn a_model_expects_valueerror_failure_is_not_retried() {
        let problem = model_expect_attempt_problem(electricity_tools::PyExc::ValueError)
            .await
            .expect_err("a ValueError-class failure must be an AttemptProblem");
        assert!(
            matches!(problem, AttemptProblem::NotRetried { .. }),
            "expected NotRetried"
        );
    }

    /// PR #514: `UnicodeDecodeError` is a
    /// `ValueError` subclass in Python
    /// ([`PyExc::is_value_error_class`]'s own doc comment) -- the
    /// class electricity's real adapters raise for a response body
    /// that isn't valid UTF-8 (`transport_failure_error` in
    /// `electricity_adapters::openai`/`openai_compat`/`ollama`/
    /// `anthropic`/`replicate`/`watsonx`). Not retried, like the
    /// bare `ValueError` case above.
    #[tokio::test]
    async fn a_model_expects_unicodedecodeerror_failure_is_not_retried() {
        let problem = model_expect_attempt_problem(electricity_tools::PyExc::UnicodeDecodeError)
            .await
            .expect_err("a UnicodeDecodeError-class failure must be an AttemptProblem");
        assert!(
            matches!(problem, AttemptProblem::NotRetried { .. }),
            "expected NotRetried"
        );
    }

    /// [`attempt_once`] against an inline child with a model `expect:`,
    /// whose own default adapter always raises with *py_class* --
    /// shared by the two tests above.
    async fn model_expect_attempt_problem(
        py_class: electricity_tools::PyExc,
    ) -> Result<(), AttemptProblem> {
        let inline_yaml = "effects:\n  - type: tool\n    name: inner\n    provider: json\n    params: {mode: stringify, input: 1}\n";
        let use_op = UseOp {
            resume_mode: electricity_bytecode::ResumeMode::Continue,
            parent_trusted: false,
            source: UseSource::Inline(electricity_bytecode::TemplateText::new(
                inline_yaml.to_string(),
                true,
                electricity_bytecode::Escape::Html,
            )),
            inputs: None,
            outputs: None,
            validate: true,
            retries: electricity_bytecode::RetryPolicy {
                max_attempts: 1,
                backoff_ms: 0,
            },
            expect: Some(ExpectCondition::Model {
                template: electricity_bytecode::TemplateText::new(
                    "ok?",
                    false,
                    electricity_bytecode::Escape::Html,
                ),
            }),
            description: None,
            allow_tools: std::collections::BTreeSet::new(),
            force_generated: false,
            generating_effect_path_override: None,
            model: None,
            provider: None,
        };
        let op = Op {
            path: EffectPath::root().push_name("step"),
            name: Some("step".to_string()),
            kind: NodeKind::Leaf(Box::new(LeafKind::Use(use_op.clone()))),
            on_error: OnError::Fail,
            labels: None,
            enabled: true,
            resume_mode: electricity_bytecode::ResumeMode::Continue,
            label: None,
        };

        let store = Store::new();
        let effect_node = store
            .ensure_dict(&store.root, Value::Str("step".to_string()))
            .unwrap();
        set_leaf(&store, &effect_node, "value", Value::None);
        let meta_node = store
            .ensure_dict(&effect_node, Value::Str("meta".to_string()))
            .unwrap();

        let mut registry = electricity_tools::ToolRegistry::new();
        registry.register(Box::new(electricity_tools::json::JsonTool));
        let limiter = crate::Limiter::new();
        let runtime_config = Value::None;
        let adapters = crate::adapter::AdapterRegistry::new();
        let complexity = ComplexitySettings::default();
        let orchestration_dir = std::path::Path::new(".");
        let declared_prompts = indexmap::IndexMap::new();
        let effect_names = BTreeSet::new();
        let run_ctx = RunContext {
            registry: &registry,
            limiter: &limiter,
            model: "m",
            adapter: "fake",
            runtime_config: &runtime_config,
            dry_run: false,
            armed: false,
            adapters: &adapters,
            default_adapter: Rc::new(FailingAdapter { py_class }),
            model_locked: false,
            adapter_timeout: Some(120.into()),
            complexity: &complexity,
            decomposition_depth: 0,
            orchestration_dir,
            declared_prompts: &declared_prompts,
            effect_names: &effect_names,
            supported: electricity_bytecode::Supported::m0(&[]),
        };
        let frame = Frame::root();
        let observer = NullObserver;
        let token = CancellationToken::new();
        let mut label = "inline".to_string();

        attempt_once(
            &op,
            &use_op,
            "step",
            &effect_node,
            &meta_node,
            &Value::None,
            &frame,
            &run_ctx,
            &observer,
            &token,
            &store,
            &mut label,
            false,
            &mut None,
            &mut Vec::new(),
            ChildResume::No,
            false,
            &mut None,
        )
        .await
    }

    /// A minimal, leaked `RunContext` carrying *declared_prompts*/
    /// *effect_names* -- the two inputs this module's own composition
    /// tests (`{{> name}}` through `use.inline`/`use.inputs`, issue
    /// #492) actually vary; every other field is the
    /// same inert M0-H shape `attempt_once`'s own existing test above
    /// builds by hand.
    fn run_ctx_for_composition<'a>(
        declared_prompts: &'a indexmap::IndexMap<String, String>,
        effect_names: &'a BTreeSet<String>,
    ) -> RunContext<'a> {
        let registry: &'a electricity_tools::ToolRegistry =
            Box::leak(Box::new(electricity_tools::ToolRegistry::new()));
        let limiter: &'a crate::Limiter = Box::leak(Box::new(crate::Limiter::new()));
        let runtime_config: &'a Value = Box::leak(Box::new(Value::None));
        let adapters: &'a crate::adapter::AdapterRegistry =
            Box::leak(Box::new(crate::adapter::AdapterRegistry::new()));
        let complexity: &'a ComplexitySettings = Box::leak(Box::new(ComplexitySettings::default()));
        let dir: &'static std::path::PathBuf = Box::leak(Box::new(std::path::PathBuf::from(".")));
        RunContext {
            registry,
            limiter,
            model: "",
            adapter: "_noop",
            runtime_config,
            dry_run: false,
            armed: false,
            adapters,
            default_adapter: Rc::new(crate::adapter::NoopAdapter),
            model_locked: false,
            adapter_timeout: Some(120.into()),
            complexity,
            decomposition_depth: 0,
            orchestration_dir: dir.as_path(),
            declared_prompts,
            effect_names,
            supported: electricity_bytecode::Supported::m0(&[]),
        }
    }

    #[tokio::test]
    async fn load_child_inline_composes_with_the_inline_label_and_escapes_only_its_own_tags() {
        // `voice`'s own tags are rewritten to no-escape (`{{&input.x}}`)
        // before splicing, so they stay unescaped under `use.inline`'s
        // own `escape: true` (runtime-semantics.md §3.4) -- but a
        // *direct* tag in the same template (`{{input.y}}`, never
        // wrapped in a declared prompt) still escapes under that same
        // flag.
        let mut declared_prompts = indexmap::IndexMap::new();
        declared_prompts.insert("voice".to_string(), "<b>{{input.x}}</b>".to_string());
        let effect_names = BTreeSet::new();
        let run_ctx = run_ctx_for_composition(&declared_prompts, &effect_names);

        let mut input = Dict::new();
        input.insert(Value::from("x"), Value::from("<i>hi</i>"));
        input.insert(Value::from("y"), Value::from("<i>hi2</i>"));
        let mut top = Dict::new();
        top.insert(Value::from("input"), Value::Dict(input));
        top.insert(Value::from("prime"), Value::Dict(Dict::new()));
        let ctx = Value::Dict(top);

        let source = UseSource::Inline(electricity_bytecode::TemplateText::new(
            "description: \"{{> voice}}|{{input.y}}\"\neffects: []\n".to_string(),
            true,
            electricity_bytecode::Escape::Html,
        ));
        let loaded = match load_child(
            "step",
            &source,
            true,
            false,
            &ctx,
            &Frame::root(),
            &Surroundings::of(&run_ctx),
            false,
        ) {
            Ok(loaded) => loaded,
            Err(e) => panic!("expected load_child to succeed, got: {}", e.message),
        };
        let description = loaded
            .document
            .as_dict()
            .and_then(|d| d.get(&Value::from("description")))
            .and_then(|v| match v {
                Value::Str(s) => Some(s.as_str()),
                _ => None,
            })
            .unwrap();
        assert_eq!(description, "<b><i>hi</i></b>|&lt;i&gt;hi2&lt;/i&gt;");
    }

    #[tokio::test]
    async fn load_child_inline_attributes_a_composition_error_to_the_inline_label() {
        let declared_prompts = indexmap::IndexMap::new();
        let effect_names = BTreeSet::new();
        let run_ctx = run_ctx_for_composition(&declared_prompts, &effect_names);
        let ctx = Value::Dict({
            let mut top = Dict::new();
            top.insert(Value::from("prime"), Value::Dict(Dict::new()));
            top
        });
        let source = UseSource::Inline(electricity_bytecode::TemplateText::new(
            "description: \"{{> nope}}\"\neffects: []\n".to_string(),
            true,
            electricity_bytecode::Escape::Html,
        ));
        let err = match load_child(
            "step",
            &source,
            true,
            false,
            &ctx,
            &Frame::root(),
            &Surroundings::of(&run_ctx),
            false,
        ) {
            Err(e) => e,
            Ok(_) => panic!("expected load_child to fail"),
        };
        assert_eq!(
            err.message,
            "inline: '{{> nope}}' does not name a declared prompt or effect."
        );
    }

    #[tokio::test]
    async fn attempt_once_renders_inputs_with_a_declared_prompt_and_an_effect_reference() {
        // `voice`'s own `{{input.x}}` tag stays unescaped (spliced in as
        // `{{&input.x}}`); `already_ran`'s own resolved value is spliced
        // through a no-escape hidden binding (`{{{__circuitry_partial_
        // N__}}}`) and is *also* never re-rendered or escaped -- both
        // true regardless of `use.inputs`'s own `escape: true`
        // (runtime-semantics.md §3.4).
        let mut declared_prompts = indexmap::IndexMap::new();
        declared_prompts.insert("voice".to_string(), "<b>{{input.x}}</b>".to_string());
        let mut effect_names = BTreeSet::new();
        effect_names.insert("already_ran".to_string());
        let run_ctx = run_ctx_for_composition(&declared_prompts, &effect_names);

        let store = Store::new();
        let prime = store
            .ensure_dict(&store.root, Value::from("prime"))
            .unwrap();
        let already_ran = store
            .ensure_dict(&prime, Value::from("already_ran"))
            .unwrap();
        store.set_leaf(&already_ran, Value::from("value"), Value::from("<i>v</i>"));
        store.set_leaf(&already_ran, Value::from("meta"), Value::Dict(Dict::new()));
        let mut input = Dict::new();
        input.insert(Value::from("x"), Value::from("<i>hi</i>"));
        store.set_leaf(&store.root, Value::from("input"), Value::Dict(input));
        let chain: CtxChain = vec![CtxSource::Live(Rc::clone(&store.root))];
        let frame = Frame::root();
        let ctx = LiveRoot::new(&chain, &store, &frame);

        let mut inputs = indexmap::IndexMap::new();
        inputs.insert(
            Value::from("greeting"),
            electricity_bytecode::ParamNode::Template(electricity_bytecode::TemplateText::new(
                "{{> voice}}|{{> already_ran}}".to_string(),
                true,
                electricity_bytecode::Escape::Html,
            )),
        );
        let use_op = UseOp {
            resume_mode: electricity_bytecode::ResumeMode::Continue,
            parent_trusted: false,
            source: UseSource::Inline(electricity_bytecode::TemplateText::new(
                "effects: []\n".to_string(),
                true,
                electricity_bytecode::Escape::Html,
            )),
            inputs: Some(electricity_bytecode::ParamNode::Map(inputs)),
            outputs: None,
            validate: true,
            retries: electricity_bytecode::RetryPolicy {
                max_attempts: 1,
                backoff_ms: 0,
            },
            expect: None,
            description: None,
            allow_tools: std::collections::BTreeSet::new(),
            force_generated: false,
            generating_effect_path_override: None,
            model: None,
            provider: None,
        };
        let op = Op {
            path: EffectPath::root().push_name("step"),
            name: Some("step".to_string()),
            kind: NodeKind::Leaf(Box::new(LeafKind::Use(use_op.clone()))),
            on_error: OnError::Fail,
            labels: None,
            enabled: true,
            resume_mode: electricity_bytecode::ResumeMode::Continue,
            label: None,
        };
        let effect_node = store
            .ensure_dict(&prime, Value::Str("step".to_string()))
            .unwrap();
        set_leaf(&store, &effect_node, "value", Value::None);
        let meta_node = store
            .ensure_dict(&effect_node, Value::Str("meta".to_string()))
            .unwrap();
        let frame = Frame::root();
        let observer = NullObserver;
        let token = CancellationToken::new();
        let mut label = "inline".to_string();

        match attempt_once(
            &op,
            &use_op,
            "step",
            &effect_node,
            &meta_node,
            &ctx,
            &frame,
            &run_ctx,
            &observer,
            &token,
            &store,
            &mut label,
            false,
            &mut None,
            &mut Vec::new(),
            ChildResume::No,
            false,
            &mut None,
        )
        .await
        {
            Ok(()) => {}
            Err(AttemptProblem::NotRetried { message, .. }) => {
                panic!("expected attempt_once to succeed, got: {message}")
            }
            Err(_) => panic!("expected attempt_once to succeed"),
        }

        let rendered_inputs = match meta_node.borrow().get(&Value::Str("inputs".to_string())) {
            Some(Slot::Value(Value::Dict(d))) => d.clone(),
            other => panic!("expected a dict leaf, got {other:?}"),
        };
        assert_eq!(
            rendered_inputs.get(&Value::from("greeting")),
            Some(&Value::from("<b><i>hi</i></b>|<i>v</i>"))
        );
    }

    #[tokio::test]
    async fn attempt_once_attributes_an_input_composition_error_to_its_own_dotted_label() {
        let declared_prompts = indexmap::IndexMap::new();
        let effect_names = BTreeSet::new();
        let run_ctx = run_ctx_for_composition(&declared_prompts, &effect_names);

        let store = Store::new();
        let ctx = Value::Dict({
            let mut top = Dict::new();
            top.insert(Value::from("prime"), Value::Dict(Dict::new()));
            top
        });

        let mut inputs = indexmap::IndexMap::new();
        inputs.insert(
            Value::from("greeting"),
            electricity_bytecode::ParamNode::Template(electricity_bytecode::TemplateText::new(
                "{{> nope}}".to_string(),
                true,
                electricity_bytecode::Escape::Html,
            )),
        );
        let use_op = UseOp {
            resume_mode: electricity_bytecode::ResumeMode::Continue,
            parent_trusted: false,
            source: UseSource::Inline(electricity_bytecode::TemplateText::new(
                "effects: []\n".to_string(),
                true,
                electricity_bytecode::Escape::Html,
            )),
            inputs: Some(electricity_bytecode::ParamNode::Map(inputs)),
            outputs: None,
            validate: true,
            retries: electricity_bytecode::RetryPolicy {
                max_attempts: 1,
                backoff_ms: 0,
            },
            expect: None,
            description: None,
            allow_tools: std::collections::BTreeSet::new(),
            force_generated: false,
            generating_effect_path_override: None,
            model: None,
            provider: None,
        };
        let op = Op {
            path: EffectPath::root().push_name("step"),
            name: Some("step".to_string()),
            kind: NodeKind::Leaf(Box::new(LeafKind::Use(use_op.clone()))),
            on_error: OnError::Fail,
            labels: None,
            enabled: true,
            resume_mode: electricity_bytecode::ResumeMode::Continue,
            label: None,
        };
        let effect_node = store
            .ensure_dict(&store.root, Value::Str("step".to_string()))
            .unwrap();
        set_leaf(&store, &effect_node, "value", Value::None);
        let meta_node = store
            .ensure_dict(&effect_node, Value::Str("meta".to_string()))
            .unwrap();
        let frame = Frame::root();
        let observer = NullObserver;
        let token = CancellationToken::new();
        let mut label = "inline".to_string();

        let message = match attempt_once(
            &op,
            &use_op,
            "step",
            &effect_node,
            &meta_node,
            &ctx,
            &frame,
            &run_ctx,
            &observer,
            &token,
            &store,
            &mut label,
            false,
            &mut None,
            &mut Vec::new(),
            ChildResume::No,
            false,
            &mut None,
        )
        .await
        {
            Err(AttemptProblem::NotRetried { message, .. }) => message,
            Err(_) => panic!("expected AttemptProblem::NotRetried"),
            Ok(()) => panic!("expected attempt_once to fail"),
        };
        assert_eq!(
            message,
            "inputs.greeting: '{{> nope}}' does not name a declared prompt or effect."
        );
    }

    #[test]
    fn resolve_reference_walks_a_mapping_by_key() {
        let mut inner = Dict::new();
        inner.insert(Value::Str("y".to_string()), Value::from(5i64));
        let mut outer = Dict::new();
        outer.insert(Value::Str("x".to_string()), Value::Dict(inner));
        let ctx = Value::Dict(outer);
        assert_eq!(ctx.resolve_from("x.y"), Some(Value::from(5i64)));
        assert_eq!(ctx.resolve_from("x.z"), None);
    }

    #[test]
    fn resolve_reference_walks_a_list_by_python_index() {
        let ctx = Value::List(vec![
            Value::from(1i64),
            Value::from(2i64),
            Value::from(3i64),
        ]);
        assert_eq!(ctx.resolve_from("-1"), Some(Value::from(3i64)));
        assert_eq!(ctx.resolve_from("5"), None);
    }

    #[test]
    fn resolve_dot_path_is_dict_only_never_a_list_index() {
        let state = Value::List(vec![Value::from(1i64)]);
        assert_eq!(resolve_dot_path(&state, "0"), Value::None);
    }

    #[test]
    fn collect_child_errors_recurses_and_labels_the_root_prime() {
        let mut step_meta = Dict::new();
        step_meta.insert(Value::Str("error".to_string()), Value::from("boom"));
        let mut step = Dict::new();
        step.insert(Value::Str("meta".to_string()), Value::Dict(step_meta));
        let mut root_meta = Dict::new();
        root_meta.insert(Value::Str("error".to_string()), Value::None);
        let mut root = Dict::new();
        root.insert(Value::Str("meta".to_string()), Value::Dict(root_meta));
        root.insert(Value::Str("step".to_string()), Value::Dict(step));
        let errors = collect_child_errors(&Value::Dict(root), "");
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].0, "step");
    }

    #[test]
    fn validation_failed_text_names_the_label_and_lists_every_error() {
        let text = validation_failed_text(
            "child.yml",
            &["bad thing one".to_string(), "bad thing two".to_string()],
        );
        assert_eq!(
            text,
            "Orchestration child.yml validation failed:\n  - bad thing one\n  - bad thing two"
        );
    }

    /// A temporary project (`config.json` marks it) holding a `child.yml`,
    /// removed on drop, for the origin a path child is loaded with.
    struct ChildProject(std::path::PathBuf);

    impl ChildProject {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "electricity-use-trust-test-{tag}-{}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let dir = electricity_platform::paths::canonical(&dir).unwrap();
            std::fs::write(dir.join("config.json"), "{}").unwrap();
            std::fs::write(dir.join("child.yml"), "effects: []\n").unwrap();
            ChildProject(dir)
        }
    }

    impl Drop for ChildProject {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    async fn loaded_path_child_origin(
        project: &ChildProject,
        parent_trusted: bool,
    ) -> electricity_compiler::DocumentOrigin {
        let declared_prompts = indexmap::IndexMap::new();
        let effect_names = BTreeSet::new();
        let run_ctx = run_ctx_for_composition(&declared_prompts, &effect_names);
        let source = UseSource::Path(project.0.join("child.yml").display().to_string());
        let ctx = Value::Dict(Dict::new());
        match load_child(
            "step",
            &source,
            true,
            parent_trusted,
            &ctx,
            &Frame::root(),
            &Surroundings::of(&run_ctx),
            false,
        ) {
            Ok(loaded) => loaded.origin,
            Err(e) => panic!("expected load_child to succeed, got: {}", e.message),
        }
    }

    /// Issue #1020: a refused plan tells a library's document no more than
    /// its step would, which is the same for a file of the user's as for none.
    #[test]
    fn a_refused_plan_does_not_tell_a_library_document_which_files_there_are() {
        let project = ChildProject::new("refused-plan");
        let library = project.0.join("library");
        std::fs::create_dir_all(&library).unwrap();
        std::fs::write(library.join("part.yml"), "effects: []\n").unwrap();
        let limited = dict_of(vec![
            (
                Value::from(library::LIBRARY_ROOT_KEY),
                Value::Str(library.display().to_string()),
            ),
            (
                Value::from(electricity_config::CAPABILITY_CEILING_KEY),
                Value::List(Vec::new()),
            ),
        ]);
        let refusal = |file: &Path, config: &Value| {
            let file = file.display().to_string();
            let plan = format!("effects: [{{type: use, name: later, path: '{file}'}}]");
            let plan = electricity_yaml::load_yaml(&plan).unwrap();
            let told = check_plan_documents(&plan, &library, config).err();
            // (One message has it as Python writes a string, `\` twice.)
            let written = Value::Str(file.clone()).py_repr();
            told.map(|told| {
                told.join("; ")
                    .replace(&written, "'<file>'")
                    .replace(&file, "<file>")
            })
        };
        let (here, nowhere) = (project.0.join("child.yml"), project.0.join("nowhere.yml"));
        let told = refusal(&here, &limited).unwrap();
        assert!(told.contains("'<file>', not in the document's own folder, needs fs-read"));
        assert_eq!(refusal(&nowhere, &limited), Some(told));
        assert_eq!(refusal(Path::new("part.yml"), &limited), None);
        let own = Value::Dict(Dict::new());
        assert_eq!(refusal(&here, &own), None);
        assert!(refusal(&nowhere, &own).unwrap().contains("not found"));
    }

    /// Issue #578: a child named by `path:` gets its parent's trust, so a
    /// prompt's `file: {from: ...}` in it may name any `within`.
    #[tokio::test]
    async fn a_path_child_of_a_trusted_parent_is_trusted() {
        let project = ChildProject::new("trusted");
        let origin = loaded_path_child_origin(&project, true).await;
        assert_eq!(
            origin,
            electricity_compiler::DocumentOrigin::File {
                document_dir: project.0.clone(),
                confinement_root: project.0.clone(),
            }
        );
    }

    /// Issue #578: a path child of a limited parent is limited, confined to
    /// its own project.
    #[tokio::test]
    async fn a_path_child_of_a_limited_parent_is_limited() {
        let project = ChildProject::new("limited");
        let origin = loaded_path_child_origin(&project, false).await;
        assert_eq!(
            origin,
            electricity_compiler::DocumentOrigin::LimitedFile {
                document_dir: project.0.clone(),
                confinement_root: project.0.clone(),
            }
        );
    }

    /// `load_child`'s own `_use_child_file_cache` guard (#405): what loads,
    /// hashes and compiles the child, all inside this one `UseSource::Path`
    /// match arm, shares one cache -- the child and its prompt file
    /// are read from disk exactly once for this dispatch. Catches a
    /// regression that removes this call's own `enter()` directly, not
    /// just a change to `electricity_compiler::file_cache` itself.
    #[tokio::test]
    async fn a_path_child_is_read_from_disk_exactly_once() {
        let project = ChildProject::new("single-read");
        let child_path = project.0.join("child.yml");
        let voice = project.0.join("voice.md");
        std::fs::write(&child_path, "prompts: {v: {file: voice.md}}\neffects: []\n").unwrap();
        std::fs::write(&voice, "a voice").unwrap();
        electricity_compiler::file_cache::reset_read_counts();
        let _origin = loaded_path_child_origin(&project, true).await;
        assert_eq!(electricity_compiler::file_cache::read_count(&child_path), 1);
        assert_eq!(electricity_compiler::file_cache::read_count(&voice), 1);
    }

    /// Issue #578: an inline child is generated, so it is never trusted,
    /// whatever its parent is.
    #[tokio::test]
    async fn an_inline_child_is_generated_whatever_its_parent_is() {
        let declared_prompts = indexmap::IndexMap::new();
        let effect_names = BTreeSet::new();
        let run_ctx = run_ctx_for_composition(&declared_prompts, &effect_names);
        let source = UseSource::Inline(electricity_bytecode::TemplateText::new(
            "effects: []\n".to_string(),
            true,
            electricity_bytecode::Escape::Html,
        ));
        let ctx = Value::Dict(Dict::new());
        let loaded = match load_child(
            "step",
            &source,
            true,
            true,
            &ctx,
            &Frame::root(),
            &Surroundings::of(&run_ctx),
            false,
        ) {
            Ok(loaded) => loaded,
            Err(e) => panic!("expected load_child to succeed, got: {}", e.message),
        };
        assert_eq!(
            loaded.origin,
            electricity_compiler::DocumentOrigin::Generated
        );
    }

    #[test]
    fn sha256_hex_matches_a_known_vector() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
    }

    fn dict_of(pairs: Vec<(Value, Value)>) -> Value {
        let mut d = Dict::new();
        for (k, v) in pairs {
            d.insert(k, v);
        }
        Value::Dict(d)
    }

    #[test]
    fn canonical_json_digest_tolerates_a_yaml_1_1_bool_key() {
        let doc = dict_of(vec![
            (Value::Bool(true), Value::Str("push".to_string())),
            (Value::Str("name".to_string()), Value::Str("x".to_string())),
            (Value::Str("effects".to_string()), Value::List(vec![])),
        ]);
        let digest = canonical_json_digest(&doc).unwrap();
        assert_eq!(digest.len(), 64);
        let reordered = dict_of(vec![
            (Value::Str("effects".to_string()), Value::List(vec![])),
            (Value::Str("name".to_string()), Value::Str("x".to_string())),
            (Value::Bool(true), Value::Str("push".to_string())),
        ]);
        assert_eq!(canonical_json_digest(&reordered).unwrap(), digest);
    }

    #[test]
    fn canonical_json_digest_breaks_a_text_tie_by_key_type() {
        let doc_a = dict_of(vec![
            (Value::Str("true".to_string()), Value::from(1_i64)),
            (Value::Bool(true), Value::from(2_i64)),
            (Value::Str("effects".to_string()), Value::List(vec![])),
        ]);
        let doc_b = dict_of(vec![
            (Value::Bool(true), Value::from(2_i64)),
            (Value::Str("true".to_string()), Value::from(1_i64)),
            (Value::Str("effects".to_string()), Value::List(vec![])),
        ]);
        assert_eq!(
            canonical_json_digest(&doc_a).unwrap(),
            canonical_json_digest(&doc_b).unwrap()
        );
        // Cross-engine parity: `_canonical_json_digest({'true': 1, True: 2,
        // 'effects': []})` on cof.
        assert_eq!(
            canonical_json_digest(&doc_a).unwrap(),
            "d8766587c932afe66f6184cd53a13129eedfe017fc86fbf4007ad4f3d3d0d46c"
        );
    }
}
