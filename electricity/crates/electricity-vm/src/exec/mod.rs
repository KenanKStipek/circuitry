//! The per-container execution modules -- `dynamic` (chain/
//! tree), `conditional` (CEL `if`), and this module's own [`tool`]
//! (the real `run_tool` dispatch seam).
//!
//! This module also hosts the handful of helpers every container
//! executor needs (the single-effect dispatcher [`execute_op`], the
//! `ctx`/override merge, the `meta.labels`/interrupt-text/error-wrap
//! conventions) -- shared, rather than duplicated, between
//! `dynamic.rs` and `conditional.rs`.

mod begin_again;
pub(crate) mod child_templates;
pub mod condition_model;
pub mod conditional;
pub(crate) mod decision;
pub mod disabled;
pub mod dynamic;
pub(crate) mod ended;
pub(crate) mod live_scope;
pub mod loop_;
pub(crate) mod noted;
pub mod prompt;
pub mod reflector;
pub mod report;
pub mod resume;
pub(crate) mod scope;
pub mod stop;
pub mod tool;
pub(crate) mod tree_passes;
pub(crate) mod unnamed;
pub mod use_;
pub mod yield_;

use crate::{
    CancellationToken, Frame, NodeRef, RunContext, RunObserver, Store, StoreError, VmError,
};
use electricity_bytecode::{LeafKind, NodeKind, Op, Region};
use electricity_value::Value;
use ended::{CUT_OFF, REFUSED};
use indexmap::IndexMap;
use resume::Resume;
use std::future::Future;
use std::pin::Pin;

/// `capability_gate.py::as_the_document_reads_it`: what the enclosing document
/// may read (`meta.error`) of an *error* from the user's model provider, or
/// from a server that the user's settings name. To a library's it doesn't say
/// where that is: that is one of the user's settings, and can hold a key.
pub(crate) fn error_for_document(runtime_config: &Value, error: String) -> String {
    use electricity_tools::http_conventions::{addresses_in, hide_addresses};
    fn collect(value: &Value, known: &mut Vec<String>) {
        match value {
            Value::Str(text) => known.extend(addresses_in(text)),
            Value::List(items) => items.iter().for_each(|item| collect(item, known)),
            Value::Dict(dict) => dict.values().for_each(|item| collect(item, known)),
            _ => {}
        }
    }
    if electricity_compiler::library::came_in(runtime_config).is_none() {
        return error;
    }
    let mut known = Vec::new();
    for key in ["adapters", "plugins"] {
        let settings = runtime_config
            .as_dict()
            .and_then(|config| config.get(&Value::from(key)));
        settings
            .into_iter()
            .for_each(|value| collect(value, &mut known));
    }
    for (_, value) in std::env::vars_os() {
        known.extend(addresses_in(&value.to_string_lossy()));
    }
    hide_addresses(&error, &known)
}

/// `core/dynamic.py::DynamicRuntime._execute_effect`'s own four
/// outcomes (`"disabled"`/`"resumed"`/`"reported"`/`"ran"`), collapsed
/// to the one distinction a resumed chain/branch/pass actually acts on
/// (issue #727): whether *this* child counts as "a real divergence
/// point", after which every later sibling reruns regardless of its
/// own saved node. [`ExecOutcome::Ran`] is cof's `"ran"` alone; every
/// other outcome -- disabled, skipped via `--resume`, or *any* report
/// that actually dispatched (named or not: `_execute_effect`'s own
/// `return "reported" if is_report else "ran"` names every report, not
/// only an unnamed one) -- is [`ExecOutcome::NotRan`].
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum ExecOutcome {
    Ran,
    NotRan,
    /// It had failed before the restart, with this error, and nothing had taken that.
    HadFailed(VmError),
}

impl ExecOutcome {
    /// What had failed before the restart fails again, where the step stands.
    pub(crate) fn handed_on(self) -> Result<ExecOutcome, VmError> {
        match self {
            ExecOutcome::HadFailed(error) => Err(error),
            outcome => Ok(outcome),
        }
    }
}

/// A recursive async executor's own return type -- every container
/// executor in this crate recurses into its own children (a `dynamic`'s
/// body can hold another `dynamic`/`if`, an `if` branch can too), and an
/// `async fn` cannot call itself (or a sibling that calls it back)
/// without this indirection: a directly-recursive `async fn`'s own
/// future would have to contain itself, an infinite size the compiler
/// rejects. Boxing erases the size, at the cost of one heap allocation
/// per container frame -- `electricity-vm`'s test-tools-era frames are
/// shallow enough (an `if` inside a `dynamic` inside a `dynamic`, never
/// a deep recursive data structure) for that cost to be the right trade
/// against the alternative (a hand-written state machine per container
/// kind).
pub(crate) type BoxExecFuture<'a> = Pin<Box<dyn Future<Output = Result<(), VmError>> + 'a>>;

/// [`execute_op`]'s own return type -- [`ExecOutcome`] rather than
/// plain `()`, so its four callers (a chain/branch/pass loop, `use`'s
/// own entry) can tell a real dispatch apart from one that didn't
/// count toward resume eligibility. Never a [`BoxExecFuture`] itself:
/// unlike `execute_dynamic`/`execute_loop`/`execute_conditional`/
/// `execute_use` (each a `BoxExecFuture` in its own right, called from
/// several places besides `execute_op`), `execute_op` has exactly these
/// four callers, all in this crate, all able to take the richer type.
pub(crate) type BoxExecOutcomeFuture<'a> =
    Pin<Box<dyn Future<Output = Result<ExecOutcome, VmError>> + 'a>>;

/// POSIX signal numbers `core/dynamic.py::_error_text` branches on --
/// matching [`crate::CancellationToken`]'s own doc comment (`SIGTERM`
/// 15, `SIGHUP` 1; `SIGINT` is 2, but never needs its own arm below --
/// see [`interrupted_text`]'s own comment).
const SIGTERM: i32 = 15;
const SIGHUP: i32 = 1;

/// Python's `core/dynamic.py::_error_text`'s own signal-name fallback --
/// the text an interrupted [`crate::VmError::Cancelled`] is reported as
/// (a dynamic's own `meta.error`, a run's own failure text) once a
/// caller resolves it through *token*, or what a run says that has reached
/// one of its limits (#1170). Every real call site in this
/// crate builds that text through this function, so the three wordings
/// here are the only ones any of them ever produce.
pub(crate) fn interrupted_text(token: &CancellationToken) -> String {
    if let Some(error) = token.limit_error() {
        return error;
    }
    match token.signum() {
        Some(SIGTERM) => "Interrupted (SIGTERM)".to_string(),
        Some(SIGHUP) => "Interrupted (SIGHUP)".to_string(),
        // `Some(SIGINT)`, and -- defensively, since this is only ever
        // called once `token.is_set()` is already known true -- any
        // other/missing signum too. Deliberately one arm, not two: a
        // dedicated `Some(SIGINT)` match next to this would just
        // repeat it (PR #440 of issue #431).
        _ => "Interrupted (Ctrl-C/SIGINT)".to_string(),
    }
}

/// A plain `Value::Str` key -- shorthand for the many literal dict keys
/// (`"value"`, `"meta"`, `"created_at"`, ...) this crate's own meta
/// construction writes.
pub(crate) fn key(s: &str) -> Value {
    Value::Str(s.to_string())
}

/// Removes *name* from *node* directly, without going through
/// [`crate::Store::set_leaf`] -- the Rust counterpart of `meta.pop(name,
/// None)`. Every call site that renders an effect's own `label:` (#861)
/// uses this when the render comes back empty, so a node reused across
/// passes (an unnamed loop, a `--resume`) never keeps an earlier pass's
/// label once a later one renders nothing.
pub(crate) fn pop_leaf(node: &crate::NodeRef, name: &str) {
    node.borrow_mut().shift_remove(&key(name));
}

/// One `decision` line's own payload (#628): `kind`, `mode`, then
/// *outcome* (`branch` for an `if`; `continue`/`iteration` for a
/// `while`), then *inputs* (`values`[/`unset`] for a CEL condition;
/// `answer` for a model one), then `error` when present -- in exactly
/// the order [`crate::RunObserver::decision`] writes them, mirroring
/// `core/store/store.py::Store.fire_decision`'s own dict-literal
/// build.
pub(crate) fn decision_payload(
    kind: &str,
    mode: &str,
    outcome: Vec<(&str, Value)>,
    inputs: Vec<(&str, Value)>,
    error: Option<&str>,
) -> Value {
    let mut payload = IndexMap::new();
    payload.insert(key("kind"), key(kind));
    payload.insert(key("mode"), key(mode));
    for (field, value) in outcome {
        payload.insert(key(field), value);
    }
    for (field, value) in inputs {
        payload.insert(key(field), value);
    }
    if let Some(error) = error {
        payload.insert(key("error"), Value::Str(error.to_string()));
    }
    Value::Dict(payload)
}

/// A CEL condition's own `decision` line inputs (#628): `values`[/
/// `unset`], computed by [`electricity_cel::decision_inputs`] from
/// *state* -- the same narrowed-or-whole value
/// [`live_scope::build_cel_state`] already built for the evaluation
/// itself. Never panics -- an expression that cannot even parse
/// already surfaced that as this evaluation's own failure; this
/// bookkeeping falls back to an empty `values` rather than masking it
/// with one of its own.
pub(crate) fn cel_decision_inputs(expr: &str, state: &Value) -> Vec<(&'static str, Value)> {
    match electricity_cel::decision_inputs(expr, state) {
        Ok((values, unset)) => {
            let mut inputs = vec![("values", values)];
            if !unset.is_empty() {
                inputs.push((
                    "unset",
                    Value::List(unset.into_iter().map(Value::Str).collect()),
                ));
            }
            inputs
        }
        Err(_) => vec![("values", Value::Dict(IndexMap::new()))],
    }
}

/// [`crate::StoreError`] as a [`VmError`] -- every `Store` call in this
/// crate's own containers is one this crate's own code already proved
/// well-formed (a tracked parent, a target key that exists), so this
/// conversion exists only so `?` type-checks; it is never expected to
/// actually propagate in a document that compiled.
pub(crate) fn store_err(err: StoreError) -> VmError {
    VmError::Message(err.to_string())
}

/// Python truthiness for the handful of raw state values this crate's
/// own `--resume` skip check reads directly off an uncompiled [`Value`]
/// (`meta.completed_at`/`meta.error`) -- matches every other private
/// copy of this same check already in this crate (`exec::use_`'s own
/// `is_truthy`, `exec::loop_`'s own record_children helpers).
pub(crate) fn is_truthy(value: Option<&Value>) -> bool {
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

/// `core.resume.effect_completed_ok` (issue #727): *node*'s own `meta`
/// shows a finished run -- `completed_at` truthy and `error` falsy --
/// the one condition `--resume` skips a named effect's node for
/// (`dynamic.py::DynamicRuntime._execute_effect`'s own check, this
/// crate's single shared copy of it). `false` for a node with no
/// tracked `meta` child at all (never started).
pub(crate) fn effect_completed_ok(store: &Store, node: &NodeRef) -> bool {
    let Ok(Some(meta)) = store.child(node, &key("meta")) else {
        return false;
    };
    unnamed::record_completed_ok(store, &meta)
}

/// *meta*'s own `completed_at`, Python-truthy -- `cli/runtime_shim.py::
/// _TotalsAccumulator.observe`'s own `meta.get("completed_at")` guard,
/// decided here, by every container, from whichever `Store`/`NodeRef`
/// it already has in scope at its own [`crate::RunObserver::
/// effect_complete`] call, and carried through that hook's own
/// *completed_at_is_truthy* parameter from there on (issue #506:
/// `electricity` (lib)'s own
/// `Observer::effect_complete` used to re-derive this by walking the
/// *run's* own root store, segment by segment, from *path* alone --
/// which can never see a node still isolated in its own `use` child's
/// or tree branch's own `Store` at the exact moment its own
/// `effect_complete` fires, so it silently guessed `true` there
/// regardless, over-counting `effects_run` for a successful `reflector`
/// -- the one effect type whose own success never writes a
/// `completed_at` at all, issue #506's own bug-compatible rule --
/// inside either container shape). Every other site this crate ever
/// calls `effect_complete` from already writes a real `completed_at`
/// timestamp immediately beforehand on every exit path that reaches
/// that call at all, so this reads back `true` there every time; a
/// cancellation a container's own `except`-shaped guard lets fall
/// through to its own unconditional `effect_complete` call without
/// ever refreshing `completed_at` (`exec::conditional`'s own named
/// `if`) reads back `false` here instead of the old walk's own
/// store-local lucky guess.
pub(crate) fn completed_at_is_truthy(store: &Store, meta: &NodeRef) -> bool {
    match store.peek(meta, &key("completed_at")) {
        Some(crate::Slot::Value(v)) => v.as_str().is_some_and(|s| !s.is_empty()),
        _ => false,
    }
}

/// `dict(self.defn.labels) if self.defn.labels else None`
/// (`core/dynamic.py`/`core/conditional.py`) -- an absent *or* empty
/// `labels:` both read back as `meta.labels: null`, since an empty dict
/// is falsy in Python.
pub(crate) fn normalize_labels(labels: Option<&Value>) -> Value {
    match labels {
        Some(Value::Dict(map)) if !map.is_empty() => Value::Dict(map.clone()),
        _ => Value::None,
    }
}

/// `core/label.py::render_effect_label` (#861) -- an effect's own
/// `label:` (never the run's own top-level one, `electricity::label::
/// render_document_label`; a different template with a different job,
/// despite sharing `clean_label`), rendered against *ctx* -- the same
/// context its other templates see at the moment it starts. Returns
/// `(label, warning)`: *label* is `None` for no template, or empty
/// after cleaning; *warning* is set, *label* `None`, when rendering
/// raised -- plus one more step a run's own label never needs: the
/// text is scrubbed ([`electricity_redaction::redact`]) the way every
/// other text an event line or the state already carries is, since this
/// context, unlike a run's own label's, can hold a resolved secret.
/// Scrubbed before [`electricity_template::clean_label`]'s own
/// 64-character cut as well as after it, so a token-shaped value
/// longer than the cut doesn't lose the trailing segment
/// [`electricity_redaction::redact`]'s shape rules need to recognize it
/// and survive the cut unredacted.
pub(crate) fn render_effect_label<R: electricity_template::ScopeRoot>(
    label: Option<&electricity_bytecode::TemplateText>,
    ctx: &R,
) -> (Option<String>, Option<String>) {
    let Some(template) = label else {
        return (None, None);
    };
    match electricity_template::render_template_with_root_and_escape(
        &template.source,
        ctx,
        "label",
        false,
    ) {
        Ok(rendered) => {
            let scrubbed = electricity_redaction::redact(Value::Str(rendered));
            let scrubbed = scrubbed.as_str().unwrap_or("").to_string();
            let cleaned = electricity_template::clean_label(&scrubbed);
            if cleaned.is_empty() {
                (None, None)
            } else {
                let redacted = electricity_redaction::redact(Value::Str(cleaned));
                (Some(redacted.as_str().unwrap_or("").to_string()), None)
            }
        }
        Err(err) => (
            None,
            Some(format!("{err}; the run continues without a label.")),
        ),
    }
}

#[cfg(test)]
mod render_effect_label_tests {
    use super::render_effect_label;
    use electricity_bytecode::{Escape, TemplateText};
    use electricity_value::{Dict, Value};

    fn ctx(key: &str, value: &str) -> Value {
        let mut dict = Dict::new();
        dict.insert(Value::from(key), Value::from(value));
        Value::Dict(dict)
    }

    #[test]
    fn a_token_shaped_value_longer_than_the_cut_is_still_scrubbed() {
        // A JWT-shaped value over 64 characters, scrubbed before
        // `clean_label`'s own cut as well as after it (#861): cutting
        // first would leave a two-segment prefix (no second dot yet),
        // which no longer looks like a JWT at all, and would pass
        // through unredacted.
        let jwt = format!("eyJhbGciOiJIUzI1NiJ9.{}.{}", "p".repeat(50), "s".repeat(10));
        assert!(jwt.len() > 64);
        let template = TemplateText::new("{{token}}", false, Escape::None);
        let (label, warning) = render_effect_label(Some(&template), &ctx("token", &jwt));
        assert_eq!(label.as_deref(), Some("***REDACTED***"));
        assert!(warning.is_none());
    }
}

/// The `ctx` a container's own children render/evaluate against --
/// `ctx = store.state if ctx_override is None else {**ctx_override,
/// self.defn.name: dyn}` (`core/dynamic.py::DynamicRuntime.execute`), where
/// *live* is this call's own fresh [`crate::Store::snapshot`] of
/// *store.state*'s Rust counterpart (recomputed by the caller
/// immediately before every use, never cached, so a chain's later
/// sibling sees an earlier one's writes the same way Python's live dict
/// reference does -- see `exec::dynamic`'s own module doc comment).
///
/// A chain entry is either [`CtxSource::Live`] -- re-snapshotted fresh
/// every time [`live_ctx`] is called, so a write anywhere underneath it
/// (including one made *after* this entry joined the chain, however
/// many `dynamic` levels down) is always visible -- or
/// [`CtxSource::Frozen`], a `Value` already materialized once and never
/// refreshed. `Frozen` is correct for exactly one case left in this
/// crate: a tree's own one-time `dict(ctx)` snapshot (DESIGN.md §5.5),
/// taken right before dispatch and shared by every branch, matching
/// Python's own single snapshot moment -- nothing else can mutate any
/// of a tree's own ancestors while its branches run (each writes into
/// its own isolated store until the merge), so there is nothing further
/// for a `Frozen` entry to miss.
///
/// An `if` branch's own per-step `scope_ctx` overlay (runtime-semantics §2.4) is
/// *not* a second `Frozen` case, even though it is also rebuilt fresh
/// from the branch's own *unmodified* starting chain on every single
/// step (never from the previous step's own overlay, exactly as
/// Python's `scope_ctx(base_ctx, local)` always re-reads `base_ctx`,
/// never the previous iteration's own rebuilt `ctx` -- see
/// `exec::conditional`'s own `build_overlay`). Unlike a tree, nothing
/// stops a branch's *own* later step from creating a container nested
/// two or more `dynamic` levels under an ancestor the overlay already
/// covers (`state.prime.<outer>.<sibling>.<grandchild>`) -- so the
/// overlay has to go on being live for everything underneath it, not
/// just the one level `scope_ctx` itself touches. `build_overlay`
/// builds it as a *detached* [`NodeRef`] (never attached to the real
/// store tree) whose own [`crate::store::Slot`]s are cloned, not
/// snapshotted: a [`crate::store::Slot::Node`] clone is an `Rc` clone of
/// the live node itself, so the overlay's own `prime` entry (and every
/// other key it carries forward from the chain it was built from) stays
/// exactly as live as Python's own `{**ctx, **local}` dict-literal
/// construction, which allocates a new top-level dict but never copies
/// what each of its *values* point to. It is pushed as a
/// [`CtxSource::Live`] entry, resolved through [`live_ctx`] exactly like
/// any other live node (a detached node is an ordinary `NodeRef` in
/// every other respect). This overlay must stay live, not frozen,
/// unlike the tree's case above (PR #440): the branch's own later
/// steps keep mutating this detached node's own ancestors while the
/// overlay is in use, so a `Frozen(Value)` snapshot taken here would
/// silently go stale.
///
/// Either way, Python's own `ctx = store.state if ctx_override is None
/// else {**ctx_override, self.defn.name: dyn}` never actually copies a
/// nested dict -- the dict literal/spread only ever touches the *top*
/// level, so every nested value `ctx_override` already carried
/// (including `ctx["prime"]`, however many `dynamic` levels up it came
/// from) is the exact same live object `store.state` itself mutates, and
/// the one key added on top (`self.defn.name: dyn`) is itself a live
/// reference, never a copy -- so a Rust `Value`, once cloned out of
/// a [`Store::snapshot`], can never reproduce that by staying put: it
/// has to be rebuilt from the *live* [`NodeRef`] chain (or, for the
/// overlay, a detached one sharing the same live `Slot`s) at the moment
/// it is actually used instead.
#[derive(Clone)]
pub(crate) enum CtxSource {
    Live(NodeRef),
    Frozen(Value),
}

/// The override chain behind an as-yet-unmaterialized `ctx` -- see
/// [`CtxSource`]. Cloning a chain is a handful of `Rc`/`Value` clones
/// (cheap: an `Rc` clone is a refcount bump, and the whole chain is at
/// most as many entries deep as the document has `dynamic`/`if` levels
/// of nesting), never a store walk of its own.
pub(crate) type CtxChain = Vec<CtxSource>;

/// Collapses *chain* into the one `Value` CEL/template rendering (or a
/// further-nested `dynamic`'s own `ctx_override`) actually reads --
/// `{**chain[0], **chain[1], ..., **chain[-1]}` (`core/dynamic.py::
/// DynamicRuntime.execute`'s own repeated top-level dict-spread,
/// unrolled: see this module's own doc comment above), with every
/// [`CtxSource::Live`] entry's own [`Store::snapshot`] taken fresh right
/// here, not at whatever earlier moment that entry joined the chain.
///
/// Known limitation (issue #431, PR #440; #442; tracked as
/// #463): [`Store::snapshot`] deep-copies the *entire* subtree under a
/// `Live` entry's own node, so a call here is O(the live state
/// reachable from that node), not Python's O(1) live-reference read.
/// Quadratic in state size over a long chain of deeply nested
/// containers -- most visibly, a named loop's own accumulated
/// `iter_<N>` children, re-copied in full on every single render of
/// every later pass (the `loop_perf` test in `tests/
/// loop_perf.rs` measures this directly).
///
/// This function fixes only the one constant-factor waste that stays
/// strictly inside it: the old version called [`Store::snapshot`] and
/// then `.clone()`d every one of its top-level entries *again* while
/// folding them into *merged* -- doubling the cost of every entry not
/// already shared by `Rc`. Taking `resolved`'s own `Value::Dict` by
/// value and moving its entries into *merged* (`for (k, v) in map`,
/// `IndexMap`'s own `IntoIterator`) instead of cloning them a second
/// time removes that double-clone, with no behaviour change: every M0
/// case and every new loop case in this PR stays byte-identical
/// (the existing golden corpora, and loop's own conformance cases run
/// on both engines -- control flow like this is covered by running
/// real documents, not a golden-corpus replay).
///
/// A `tool` leaf's own render and an `if`/`while` condition no longer
/// call this function at all (issue #463, PR #482): `exec::live_scope`
/// resolves both lazily, a dotted segment at a time, off the live
/// store itself. This function stays the real cost for every caller
/// that still needs it: a `use` effect's own input render/`expect:`
/// (`exec::use_`'s own call sites aren't narrowed either, left as a
/// follow-up to PR #482: a `use` effect's own retry
/// loop does resolve its `{from:}`/template inputs lazily now through
/// the same [`crate::exec::live_scope::LiveRoot`], but its `expect:`'s
/// own `state` argument still collapses through this function, exactly
/// like `exec::tool`'s does, below), `evaluate_expect`'s own `state`
/// argument for both leaf kinds (deliberately not narrowed --
/// `exec::live_scope`'s own module doc comment), a CEL expression this
/// crate can't collect static paths for (`exec::live_scope::
/// build_cel_state`'s own fallback), and a tree dispatch's one-time
/// `Frozen` snapshot (DESIGN.md §5.5, paid once per dispatch, already
/// cheap). `electricity_value::Value`'s `Dict`/`List` still hold
/// plain, non-shared children (`#[derive(Clone)]` is a full deep
/// clone) -- untouched by #463, which solved the loop case by never
/// reaching this function in the first place for the two call sites
/// that dominated it, rather than by making this function itself
/// cheaper to call.
pub(crate) fn live_ctx(chain: &CtxChain, store: &Store) -> Value {
    let mut merged: IndexMap<Value, Value> = IndexMap::new();
    for source in chain {
        let mut resolved = match source {
            CtxSource::Live(node) => store.snapshot(node),
            CtxSource::Frozen(value) => value.clone(),
        };
        // `Value` has a hand-written `Drop` impl (iterative dropping,
        // regardless of depth), so a plain `if let Value::Dict(map) =
        // resolved` (a by-value move of just that one field) is
        // `E0509`: Rust forbids partially moving a field out of a type
        // that implements `Drop`. `std::mem::take` through `&mut`
        // sidesteps that -- it swaps the map out for an empty one
        // (trivially dropped when *resolved* itself goes out of scope)
        // rather than destructuring *resolved* itself.
        if let Value::Dict(ref mut map) = resolved {
            for (k, v) in std::mem::take(map) {
                merged.insert(k, v);
            }
        }
    }
    Value::Dict(merged)
}

/// `core/dynamic.py::DynamicRuntime._effect_path` -- *container_name*
/// (this container's own name, never the full state path) plus *child*'s
/// own name, or just *container_name* alone for an unnamed child (an
/// unnamed `if` has no state node/path segment of its own).
pub(crate) fn effect_label(container_name: &str, child: &Op) -> String {
    match &child.name {
        Some(name) => format!("{container_name}.{name}"),
        None => container_name.to_string(),
    }
}

/// Wraps *err* with *label*'s own `"<label>: <message>"` prefix
/// (`core/dynamic.py`'s chain-flow wrap, `RuntimeError(f"{effect_path}:
/// {e}")`, where `effect_path` is [`effect_label`]'s own result, not a
/// full state path -- PR #440 of issue #431: a nested
/// `dynamic`'s own wrap must read `"<its own name>.<child>"`, never
/// `"<child's full path>"`) -- except a cancellation, which Python's own
/// `except Exception` (never `BaseException`) never catches, so it
/// always propagates unwrapped here too.
pub(crate) fn wrap_effect_error(label: &str, err: VmError) -> VmError {
    if err.is_fatal() {
        return err;
    }
    match err {
        // A typed tool failure keeps its own `cause` through the wrap --
        // `message` grows the label prefix, and `py_class` becomes
        // `RuntimeError` (PR #454: #442's own tree
        // text needs the error to survive a chain/tree wrap as a typed
        // `Raised`, not collapse to a bare `VmError::Message`;
        // `core/dynamic.py`'s own `raise
        // RuntimeError(...) from e` means the *wrapping* exception is
        // always a `RuntimeError`, never `e`'s own class -- `cause_class`
        // remembers *e*'s own `py_class` for `VmError::displayed_class`'s
        // one-level unwrap, discarding `e`'s own `cause_class` rather
        // than propagating it further, so a doubly-wrapped error's own
        // displayed class is `RuntimeError` (the inner wrap), never the
        // original leaf failure's class two levels down).
        VmError::Raised {
            py_class,
            message,
            cause,
            ..
        } => VmError::Raised {
            py_class: electricity_tools::PyExc::RuntimeError,
            message: format!("{label}: {message}"),
            cause,
            cause_class: Some(py_class),
        },
        other => VmError::Message(format!("{label}: {other}")),
    }
}

/// Dispatches one compiled `Op` -- a `tool` leaf (through
/// [`tool::execute_tool`]), a nested `dynamic`/`finally:`-wrapped
/// `dynamic` (through [`dynamic::execute_dynamic`]), or an `if`
/// (through [`conditional::execute_conditional`]). *parent* is the
/// `NodeRef` *op* itself writes under (`store.ensure_dict(parent,
/// op.name)` for a named effect; passed straight through for a
/// transparent, unnamed `if`). *ctx_chain* is the caller's own
/// not-yet-materialized rendering context (see [`CtxSource`]) -- a
/// `tool` leaf collapses it into a `Value` with [`live_ctx`] right
/// here, at the moment it is actually needed; a nested `dynamic` or
/// `if` child gets the chain itself, unresolved -- [`dynamic::
/// execute_dynamic`] extends it with its own enclosing scope (a scope
/// re-merge), and [`conditional::execute_conditional`] resolves it
/// itself, fresh, for the condition and for every branch step (that
/// module's own doc comment: freezing it once here, before the branch
/// even starts, would hit the same live-ancestors hazard PR #440
/// fixed) -- exactly mirroring
/// `core/dynamic.py::_execute_effect`'s own per-effect-type dispatch,
/// where only a `dynamic`/`if` child ever receives `ctx` as an
/// `ctx_override`/live reference rather than a resolved value.
///
/// `prompt`/`use`/`yield`/`reflector`/`loop`/a `mode: model` `if` are all
/// refused before a real run ever starts (`first_unsupported`),
/// so reaching one here is a defect, not a reachable document shape --
/// reported as [`VmError::NotImplemented`] rather than panicking.
#[allow(clippy::too_many_arguments)]
pub(crate) fn execute_op<'a>(
    op: &'a Op,
    store: &'a Store,
    parent: &'a NodeRef,
    ctx_chain: &'a CtxChain,
    frame: &'a Frame,
    run_ctx: &'a RunContext<'a>,
    observer: &'a dyn RunObserver,
    token: &'a CancellationToken,
    // `cof run --resume` (issue #727): whether *this specific* child,
    // if named, should be skipped (reusing its saved node as-is) when
    // that node already shows a finished run -- `core/dynamic.py::
    // DynamicRuntime._execute_effect`'s own `resume_active` parameter,
    // decided per child by the caller (a chain/tree dynamic, a loop
    // body, a conditional branch, `use`'s own entry), never read from
    // an ambient flag here. `false` for an ordinary (non-resumed) run,
    // and for every call this crate made before this parameter existed.
    resume: Resume,
    // `cof run --resume` (#584): a finished `use`'s inputs, resolved
    // now, are checked against its recorded `meta.inputs` -- changed,
    // it reruns (and so does everything after it in the chain)
    // instead of being skipped whole. `false` for a tree-flow branch
    // (`dynamic.rs`'s own tree dispatch): each branch is already
    // checked and skipped independently, with no "later in the chain"
    // to protect, and is out of scope for this check (#584) --
    // `core/dynamic.py::DynamicRuntime._execute_effect`'s own
    // `check_use_input_change` parameter.
    check_use_input_change: bool,
    // Where an unnamed `if` or loop keeps its record (#1116); nothing for
    // every other effect, and in a `finally:`, which no resume ever skips.
    place: Option<unnamed::RecordPlace>,
    // `--until` ended with the step before: *op* is an `if` whose question is
    // asked and recorded, and that goes no further.
    question_only: bool,
    // The list that *op* is in, if its steps run one after the other: when a resumed
    // run gets to the first one that isn't reused, those after it run again, too.
    list: &'a [Op],
) -> BoxExecOutcomeFuture<'a> {
    Box::pin(async move {
        let reused = resume == Resume::Reused;
        observer.step_begins();
        let own_place = place.clone();
        let outcome = dispatch_op(
            op,
            store,
            parent,
            ctx_chain,
            frame,
            run_ctx,
            observer,
            token,
            resume,
            check_use_input_change,
            place,
            question_only,
            list,
        )
        .await;
        if matches!(outcome, Err(VmError::Refused { .. })) {
            ended::note_refusal(store, parent, op, own_place.as_ref());
        }
        // As cof hands the state over after each step, whether it failed or not: also the
        // end of an `if` or a loop without a name. One that is reused has changed nothing.
        if !matches!(outcome, Ok(ExecOutcome::NotRan | ExecOutcome::HadFailed(_))) {
            observer.write();
        }
        if let (Some(stop), Some(_)) = (frame.stop_after(), &op.name) {
            let is_report = matches!(&op.kind, NodeKind::Leaf(leaf) if matches!(leaf.as_ref(), LeafKind::Report(_)));
            let ended = match &outcome {
                Ok(ExecOutcome::Ran | ExecOutcome::HadFailed(_)) => true,
                // A step that is reused doesn't end in this run.
                Ok(ExecOutcome::NotRan) => op.enabled == is_report && !reused,
                Err(error) => !error.is_fatal(),
            };
            if ended {
                stop.effect_ended(&frame.effect_path(&op.path));
            }
        }
        outcome
    })
}

/// [`execute_op`] itself.
#[allow(clippy::too_many_arguments)]
fn dispatch_op<'a>(
    op: &'a Op,
    store: &'a Store,
    parent: &'a NodeRef,
    ctx_chain: &'a CtxChain,
    frame: &'a Frame,
    run_ctx: &'a RunContext<'a>,
    observer: &'a dyn RunObserver,
    token: &'a CancellationToken,
    resume: Resume,
    check_use_input_change: bool,
    place: Option<unnamed::RecordPlace>,
    question_only: bool,
    list: &'a [Op],
) -> BoxExecOutcomeFuture<'a> {
    let mut resume = resume;
    let asks_nodes = resume.is_saved();
    let asks_inputs = check_use_input_change && !resume.is_after_restart();
    Box::pin(async move {
        // Wired now (`core/
        // dynamic.py::DynamicRuntime._execute_effect`'s own single
        // `is_enabled` check, before dispatching to any effect type,
        // leaf or container -- disabling a container disables its
        // whole subtree because nothing inside it ever gets this far).
        // `op.enabled` is `true` for every `Op` orchestration YAML
        // alone ever compiles to -- only a profile's own `effects.
        // <path>.enabled: false` (`electricity_compiler::overrides::
        // apply_effect_overrides`, issue #518) ever sets it
        // `false`, so this branch stays unreachable for a run with no
        // `--profile` (or a profile with no `effects:` entries).
        //
        // Python's own order (`core/disabled.py::write_disabled_node`):
        // write the node first, *then* fire the balanced `effect_start`/
        // `effect_complete` pair around it, then `on_write`
        // (`store.write()`'s own hook here) -- never start-before-write,
        // unlike every other leaf/container's own hook pairing in this
        // crate, which always has real work to report *between* start
        // and complete.
        // `--from`: this run takes the effect as it was recorded, whatever a profile says
        // of it now.
        if resume == Resume::Reused {
            return Ok(ExecOutcome::NotRan);
        }
        if disabled::skip_disabled(op, &Value::None) {
            if let Some(name) = &op.name {
                if let Some(place) = &place {
                    noted::note(store, parent, name, place);
                }
                let effect_path = frame.effect_path(&op.path);
                disabled::write_disabled_node(store, parent, op)?;
                // A report never fires `effect_start`/`effect_complete`,
                // disabled or not (`core/disabled.py::write_disabled_node`'s
                // own `fire_hooks=False` for a report) -- a disabled named
                // report still writes its skip node above, just as silently,
                // and still reaches `on_write` like any other disabled effect.
                let is_report = matches!(&op.kind, NodeKind::Leaf(leaf) if matches!(leaf.as_ref(), LeafKind::Report(_)));
                if !is_report {
                    let instance = observer.effect_start(&effect_path, None);
                    observer.effect_complete(&effect_path, instance, None, true);
                }
                observer.write();
            }
            return Ok(ExecOutcome::NotRan);
        }
        // `cof run --resume` (issue #727): a named effect whose own node
        // already shows a finished run is skipped outright -- no
        // `effect_start`/`effect_complete`, no write, this run reuses it
        // exactly as saved (`core/dynamic.py::DynamicRuntime.
        // _execute_effect`'s own `"resumed"` outcome). Checked after the
        // disabled check above, never before: a disabled effect is always
        // disabled, resume or not (Python's own `is_enabled` check comes
        // first too).
        if resume.is_saved() {
            if let (None, Some(place)) = (&op.name, &place) {
                if let Some(record) = unnamed::saved_record(store, place, op) {
                    if let Some(ended) = ended::outcome(store, op, &record, &resume) {
                        return Ok(ended);
                    }
                }
            }
            if let Some(name) = &op.name {
                let existing = match noted::saved_step(store, parent, name, place.as_ref()) {
                    noted::SavedStep::Nothing => None,
                    // Its inputs aren't there any more. It had ended, and that counts.
                    noted::SavedStep::WrittenOver => return Ok(ExecOutcome::NotRan),
                    noted::SavedStep::Node(existing) => Some(existing),
                };
                let meta = |node: &NodeRef| store.child(node, &key("meta")).ok().flatten();
                let ended = existing.and_then(|node| {
                    let ended = ended::outcome(store, op, &meta(&node)?, &resume)?;
                    Some((node, ended))
                });
                if let Some((existing, ended)) = ended {
                    let use_op = match &op.kind {
                        NodeKind::Leaf(leaf) if asks_inputs => match leaf.as_ref() {
                            LeafKind::Use(use_op) => Some(use_op),
                            _ => None,
                        },
                        _ => None,
                    };
                    let use_inputs_changed = match use_op {
                        Some(use_op) => {
                            let live_root = live_scope::LiveRoot::new(ctx_chain, store, frame);
                            use_::use_rerun_for_changed_inputs(
                                use_op, name, &existing, store, &live_root, frame, run_ctx,
                            )
                            .await
                        }
                        None => false,
                    };
                    if !use_inputs_changed {
                        return Ok(ended);
                    }
                }
            }
        }
        if resume.is_saved() && begin_again::begins_again(store, frame, parent, op, place.as_ref())
        {
            resume = Resume::No;
        }
        if let Some(name) = op.name.as_ref().filter(|_| resume.is_saved()) {
            // `core/resume.py::begin_step`: it has only what an earlier run left.
            let node = store.child(parent, &key(name)).ok().flatten();
            if node.is_some_and(|node| !node.borrow().contains_key(&key("meta"))) {
                resume = Resume::No;
            }
        }
        if let Some(place) = &place {
            resume = noted::begin_step(store, parent, op, place, resume);
            let is_report = matches!(&op.kind, NodeKind::Leaf(leaf) if matches!(leaf.as_ref(), LeafKind::Report(_)));
            if asks_nodes && !is_report && !list.is_empty() {
                if let Some((records, index)) = place.in_list() {
                    begin_again::forget_ends(store, frame, parent, list, index + 1, &records);
                }
            }
        }
        if let Some(name) = &op.name {
            // `core/resume.py::begin_step`: what the node says of a step that didn't
            // run. Where the node was noted, it belongs to the step that was before.
            let node = store.child(parent, &key(name)).ok().flatten();
            let meta = node.and_then(|node| store.child(&node, &key("meta")).ok()?);
            if tool::is_question(op) {
                let meta = meta.as_ref().map(|meta| store.saved(meta));
                let question = meta.as_ref().and_then(|meta| {
                    let question = meta.as_dict()?.get(&key("question"))?;
                    question.as_dict()?.get(&key("id"))?.as_str()
                });
                let goes_on = resume.is_saved() && meta.is_some();
                if let Some(answers) = frame.answers() {
                    let path = frame.effect_path(&op.path).to_string();
                    answers.step_begins(&path, goes_on, question, frame.began_again());
                }
            }
            if let Some(meta) = meta {
                pop_leaf(&meta, "disabled");
                pop_leaf(&meta, "edited");
                pop_leaf(&meta, REFUSED);
                pop_leaf(&meta, CUT_OFF);
            }
        }
        // Only an `if` or a loop without a name keeps a record of its own.
        let place = place.filter(|_| op.name.is_none());
        match &op.kind {
            NodeKind::Leaf(leaf) => match leaf.as_ref() {
                LeafKind::Tool(tool_op) => {
                    // Issue #463: no longer a `live_ctx` snapshot taken
                    // eagerly here -- `execute_tool`'s own render/
                    // `expect:` call sites resolve `live_scope::
                    // LiveRoot` lazily, the same way every other leaf
                    // kind below already receives `ctx_chain`
                    // unresolved.
                    let live_root = live_scope::LiveRoot::new(ctx_chain, store, frame);
                    tool::execute_tool(
                        op, tool_op, store, parent, &live_root, frame, run_ctx, observer, token,
                    )
                    .await
                    .map(|()| ExecOutcome::Ran)
                }
                LeafKind::Prompt(prompt_op) => prompt::execute_prompt(
                    op, prompt_op, store, parent, ctx_chain, frame, run_ctx, observer, token,
                )
                .await
                .map(|()| ExecOutcome::Ran),
                LeafKind::Use(use_op) => use_::execute_use(
                    op, use_op, store, parent, ctx_chain, frame, run_ctx, observer, token, resume,
                )
                .await
                .map(|()| ExecOutcome::Ran),
                LeafKind::Reflector(reflector_op) => reflector::execute_reflector(
                    op,
                    reflector_op,
                    store,
                    parent,
                    ctx_chain,
                    frame,
                    run_ctx,
                    observer,
                    token,
                    resume,
                )
                .await
                .map(|()| ExecOutcome::Ran),
                LeafKind::Yield(yield_op) => yield_::execute_yield(
                    op, yield_op, store, parent, ctx_chain, frame, run_ctx, observer, token,
                )
                .await
                .map(|()| ExecOutcome::Ran),
                LeafKind::Report(report_op) => {
                    report::execute_report(
                        op, report_op, store, parent, ctx_chain, frame, run_ctx, observer,
                    )
                    .await;
                    // `core/dynamic.py::_execute_effect`'s own `return
                    // "reported" if is_report else "ran"` -- every
                    // report that dispatches, named or not, is
                    // `NotRan` for resume purposes (this module's own
                    // `ExecOutcome` doc comment).
                    Ok(ExecOutcome::NotRan)
                }
            },
            NodeKind::Control(region) => match region {
                Region::If { .. } => conditional::execute_conditional(
                    op,
                    store,
                    parent,
                    ctx_chain,
                    frame,
                    run_ctx,
                    observer,
                    token,
                    resume,
                    place,
                    question_only,
                )
                .await
                .map(|()| ExecOutcome::Ran),
                Region::Block { .. } | Region::Parallel { .. } | Region::TryFinally { .. } => {
                    // Issue #516 §4(c): every nested `dynamic` reached
                    // through this generic dispatch (the document root
                    // dynamic never goes through `execute_op` at all --
                    // `execute_root`/a `use` child's own root dynamic
                    // call `dynamic::execute_dynamic` directly) is one
                    // display level deeper than whatever ambient depth
                    // *frame* already carries.
                    let nested_frame = frame.with_display_depth(
                        crate::complexity::depth::dynamic_nested_dynamic_child(
                            frame.display_depth(),
                        ),
                    );
                    dynamic::execute_dynamic(
                        op,
                        store,
                        parent,
                        ctx_chain,
                        &nested_frame,
                        run_ctx,
                        observer,
                        token,
                        resume,
                        false,
                    )
                    .await
                    .map(|()| ExecOutcome::Ran)
                }
                Region::Loop {
                    // Not read here: `op.name` below is the same
                    // value (`compile_loop`'s own `validated_name`),
                    // and `execute_loop` already receives `op`.
                    name: _,
                    spec,
                    body,
                    flow,
                    max_concurrency,
                    max_iterations,
                    min_iterations,
                    collect,
                } => loop_::execute_loop(
                    op,
                    spec,
                    body,
                    *flow,
                    *max_concurrency,
                    *max_iterations,
                    *min_iterations,
                    collect.as_deref(),
                    store,
                    parent,
                    ctx_chain,
                    frame,
                    run_ctx,
                    observer,
                    resume,
                    place,
                    token,
                )
                .await
                .map(|()| ExecOutcome::Ran),
            },
        }
    })
}

/// `if self.defn.timeout_ms:` then `max(1, math.ceil(timeout_ms /
/// 1000))` (`core/tool.py:519-520`) -- a truthy `timeout_ms` (set and
/// non-zero, negative included) always wins over any other budget,
/// rounded up to whole seconds and floored at 1 so a negative or
/// sub-second value still times out quickly rather than falling back
/// to "no timeout set" (issue #536). Shared by `tool::resolve_timeout_
/// seconds` and `prompt::attempt_timeout`, the two sites that
/// read an effect's own `timeout_ms`.
pub(crate) fn effect_timeout_seconds(timeout_ms: i64) -> u32 {
    let quotient = timeout_ms / 1000;
    let remainder = timeout_ms % 1000;
    let ceil_seconds = if remainder > 0 {
        quotient + 1
    } else {
        quotient
    };
    ceil_seconds.clamp(1, i64::from(u32::MAX)) as u32
}

/// `core/timeout_ref.py::resolve_timeout_ms` (issue #564): an effect's
/// `timeout_ms` for one attempt -- a literal as written, a
/// `{from: <path>, default: <int>}` read from *ctx* now. A path that is
/// missing (or holds `null`) takes the `default`, or fails without one;
/// anything but a positive integer fails, naming the path. *effect_label*
/// is the failure text's prefix (`Tool effect 'name'`).
pub(crate) fn resolve_timeout_ms<R: crate::params::ParamsCtx>(
    timeout_ms: Option<&electricity_bytecode::effects::TimeoutMs>,
    ctx: &R,
    effect_label: &str,
) -> Result<Option<i64>, String> {
    use electricity_bytecode::effects::TimeoutMs;
    let from = match timeout_ms {
        None => return Ok(None),
        Some(TimeoutMs::Literal(ms)) => return Ok(Some(*ms)),
        Some(TimeoutMs::From(from)) => from,
    };
    let resolved = ctx.resolve_from(&from.path);
    match &resolved {
        None | Some(Value::None) => match from.default {
            Some(default) => Ok(Some(default)),
            None => Err(format!(
                "{effect_label}: timeout_ms '{{from: {}}}' did not resolve to a value and has no default.",
                from.path
            )),
        },
        // A positive integer too big for `i64` saturates, like a literal's.
        Some(Value::Int(ms)) if !ms.is_zero() && !ms.is_negative() => Ok(Some(match ms {
            electricity_value::int_value::IntValue::Small(n) => *n,
            electricity_value::int_value::IntValue::Big(_) => i64::MAX,
        })),
        Some(other) => Err(format!(
            "{effect_label}: timeout_ms '{{from: {}}}' resolved to {}; expected a positive integer.",
            from.path,
            other.py_repr()
        )),
    }
}

#[cfg(test)]
mod effect_timeout_seconds_tests {
    use super::effect_timeout_seconds;

    #[test]
    fn a_negative_timeout_ms_floors_to_one_second() {
        assert_eq!(effect_timeout_seconds(-5000), 1);
    }

    #[test]
    fn a_sub_second_positive_timeout_ms_rounds_up() {
        assert_eq!(effect_timeout_seconds(500), 1);
    }

    #[test]
    fn an_exact_whole_second_timeout_ms_is_unchanged() {
        assert_eq!(effect_timeout_seconds(5000), 5);
        assert_eq!(effect_timeout_seconds(5001), 6);
    }

    #[test]
    fn a_negative_sub_second_timeout_ms_still_floors_to_one() {
        assert_eq!(effect_timeout_seconds(-500), 1);
    }
}

#[cfg(test)]
mod resolve_timeout_ms_tests {
    use super::resolve_timeout_ms;
    use electricity_bytecode::effects::{TimeoutFrom, TimeoutMs};
    use electricity_value::{Dict, Value};

    fn from(path: &str, default: Option<i64>) -> Option<TimeoutMs> {
        Some(TimeoutMs::From(TimeoutFrom {
            path: path.to_string(),
            default,
        }))
    }

    fn ctx(ms: Value) -> Value {
        let mut input = Dict::new();
        input.insert(Value::from("ms"), ms);
        let mut root = Dict::new();
        root.insert(Value::from("input"), Value::Dict(input));
        Value::Dict(root)
    }

    #[test]
    fn no_timeout_and_a_literal_never_read_the_context() {
        assert_eq!(
            resolve_timeout_ms(None, &Value::None, "Tool effect 't'"),
            Ok(None)
        );
        assert_eq!(
            resolve_timeout_ms(
                Some(&TimeoutMs::Literal(-5000)),
                &Value::None,
                "Tool effect 't'"
            ),
            Ok(Some(-5000))
        );
    }

    #[test]
    fn a_positive_integer_is_read_from_state() {
        let timeout_ms = from("input.ms", Some(9));
        assert_eq!(
            resolve_timeout_ms(
                timeout_ms.as_ref(),
                &ctx(Value::from(2500)),
                "Tool effect 't'"
            ),
            Ok(Some(2500))
        );
    }

    #[test]
    fn a_missing_or_null_path_takes_the_default() {
        let timeout_ms = from("input.nope", Some(7000));
        assert_eq!(
            resolve_timeout_ms(timeout_ms.as_ref(), &ctx(Value::from(1)), "Tool effect 't'"),
            Ok(Some(7000))
        );
        let timeout_ms = from("input.ms", Some(7000));
        assert_eq!(
            resolve_timeout_ms(timeout_ms.as_ref(), &ctx(Value::None), "Tool effect 't'"),
            Ok(Some(7000))
        );
    }

    #[test]
    fn a_missing_path_without_a_default_names_the_path() {
        let timeout_ms = from("input.nope", None);
        assert_eq!(
            resolve_timeout_ms(
                timeout_ms.as_ref(),
                &ctx(Value::from(1)),
                "Prompt effect 'p'"
            ),
            Err(
                "Prompt effect 'p': timeout_ms '{from: input.nope}' did not resolve to a value \
                 and has no default."
                    .to_string()
            )
        );
    }

    #[test]
    fn anything_but_a_positive_integer_fails_naming_the_path_and_the_value() {
        let timeout_ms = from("input.ms", Some(7000));
        for (value, shown) in [
            (Value::from("5000"), "'5000'"),
            (Value::Float(2.5), "2.5"),
            (Value::Bool(true), "True"),
            (Value::from(0), "0"),
            (Value::from(-5000), "-5000"),
            (Value::List(vec![Value::from(1)]), "[1]"),
        ] {
            assert_eq!(
                resolve_timeout_ms(timeout_ms.as_ref(), &ctx(value), "Tool effect 't'"),
                Err(format!(
                    "Tool effect 't': timeout_ms '{{from: input.ms}}' resolved to {shown}; \
                     expected a positive integer."
                )),
            );
        }
    }

    #[test]
    fn an_integer_too_big_for_i64_saturates_like_a_literal() {
        let huge = electricity_value::IntValue::parse_decimal(&"9".repeat(30)).unwrap();
        let timeout_ms = from("input.ms", None);
        assert_eq!(
            resolve_timeout_ms(
                timeout_ms.as_ref(),
                &ctx(Value::Int(huge)),
                "Tool effect 't'"
            ),
            Ok(Some(i64::MAX))
        );
    }
}

#[cfg(test)]
mod wrap_effect_error_tests {
    use super::wrap_effect_error;
    use crate::VmError;
    use electricity_tools::{ErrorCause, PyExc};

    #[test]
    fn a_raised_failures_cause_survives_the_chain_wrap_but_its_class_becomes_runtime_error() {
        // PR #454: a chain/tree wrap must keep
        // `VmError::Raised` a `Raised`, not collapse to a bare
        // `VmError::Message` -- a nested `dynamic`'s own error-collection
        // point (`execute_chain`/`execute_tree`, both of which call this
        // function) is exactly where #442's tree text would otherwise
        // lose the real exception class entirely.
        // `core/dynamic.py`'s own `raise RuntimeError(...)
        // from e` means the *wrapping* exception's own class is always
        // `RuntimeError`, never `e`'s class -- that survives one level
        // in as `cause_class` instead, for `VmError::displayed_class`.
        let raised = VmError::Raised {
            py_class: PyExc::ValueError,
            message: "no reply".to_string(),
            cause: ErrorCause::NoReply,
            cause_class: None,
        };
        let wrapped = wrap_effect_error("outer.fetch", raised);
        let VmError::Raised {
            py_class,
            message,
            cause,
            cause_class,
        } = wrapped
        else {
            panic!("expected a VmError::Raised to stay Raised through the wrap");
        };
        assert_eq!(py_class, PyExc::RuntimeError);
        assert_eq!(cause, ErrorCause::NoReply);
        assert_eq!(message, "outer.fetch: no reply");
        assert_eq!(cause_class, Some(PyExc::ValueError));
    }

    #[test]
    fn displayed_class_is_the_tools_own_class_before_any_wrap() {
        // A direct tool failure, never wrapped, displays its own real class --
        // Python's `err.__cause__ or err` with `__cause__` still `None`.
        let raised = VmError::Raised {
            py_class: PyExc::ValueError,
            message: "no reply".to_string(),
            cause: ErrorCause::NoReply,
            cause_class: None,
        };
        assert_eq!(raised.displayed_class(), Some(PyExc::ValueError));
    }

    #[test]
    fn displayed_class_is_runtime_error_for_a_doubly_wrapped_chain_failure() {
        // A nested chain failure (two container wraps deep) displays
        // `RuntimeError` -- the *inner* wrap's own class, one level in
        // from the outer wrap, never the original leaf failure's class
        // two levels down (`err.__cause__ or err` peels exactly one
        // level, same as `dynamic.py:56-57`).
        let raised = VmError::Raised {
            py_class: PyExc::ValueError,
            message: "no reply".to_string(),
            cause: ErrorCause::NoReply,
            cause_class: None,
        };
        let wrapped_once = wrap_effect_error("inner.fetch", raised);
        let wrapped_twice = wrap_effect_error("outer.inner", wrapped_once);
        assert_eq!(wrapped_twice.displayed_class(), Some(PyExc::RuntimeError));
    }

    #[test]
    fn a_cancellation_passes_through_the_wrap_unchanged() {
        let wrapped = wrap_effect_error("outer.fetch", VmError::Cancelled);
        assert_eq!(wrapped, VmError::Cancelled);
    }

    #[test]
    fn a_refusal_passes_through_the_wrap_unchanged() {
        // Issue #448, item U3: `VmError::Refused`
        // is fatal the same way `VmError::Cancelled` is (`VmError::
        // is_fatal`) -- never wrapped with an effect-path prefix through a
        // chain/tree container, even though, unlike a cancellation, it
        // still gets recorded like an ordinary failure on every
        // container's own node (PR #462,
        // `VmError::is_fatal`'s own doc comment) -- this wrap is strictly
        // a control-path no-op either way.
        let refused = VmError::Refused {
            refusal: electricity_bytecode::Refusal {
                path: electricity_bytecode::EffectPath::root().push_name("step"),
                reason: electricity_bytecode::RefusalReason::Loop,
            },
            child_label: Some("child.yaml".to_string()),
        };
        let wrapped = wrap_effect_error("outer.fetch", refused.clone());
        assert_eq!(wrapped, refused);
    }

    #[test]
    fn a_plain_message_still_collapses_to_message() {
        let wrapped = wrap_effect_error("outer.fetch", VmError::Message("boom".to_string()));
        assert_eq!(wrapped, VmError::Message("outer.fetch: boom".to_string()));
    }
}
