//! `if`/`conditional` in `mode: cel`, ported from `core/
//! conditional.py::ConditionalRuntime`.
//!
//! A *named* `if` creates its own node (`value`/`meta`) and fires
//! balanced `effect_start`/`effect_complete`; an *unnamed* `if` is
//! transparent -- its selected branch's effects write directly into
//! *parent* (the enclosing scope), it has no `value`/`meta` of its own,
//! and it fires neither hook (issue #431: "no hooks for
//! an unnamed `if`").

use super::begin_again;
use super::condition_model::Judgement;
use super::dynamic::now_iso;
use super::ended::note_cut_off;
use super::resume::{Level, RegionResume, Resume};
use super::stop::RegionStop;
use super::unnamed::{self, RecordPlace, RecordRegion};
use super::{
    BoxExecFuture, CtxChain, CtxSource, cel_decision_inputs, decision_payload, execute_op,
    interrupted_text, key, normalize_labels, store_err, wrap_effect_error,
};
use crate::{
    CancellationToken, Frame, NodeRef, RunContext, RunObserver, Slot, Store, VmError,
    node_from_entries,
};
use electricity_bytecode::{Condition, NodeKind, OnError, Op, Region};
use electricity_value::Value;
use indexmap::IndexMap;
use std::collections::HashSet;

/// Runs *op* (a compiled `if`) against *store*. *parent* is the node a
/// *named* `if` creates its own child under, or the node an *unnamed*
/// `if`'s branch effects write directly into. *ctx_chain* is the
/// caller's own not-yet-materialized rendering context (see
/// [`super::CtxSource`]) -- used as-is, never extended with an entry of
/// this `if`'s own (`core/conditional.py::ConditionalRuntime.execute`
/// takes `ctx` directly, with no `ctx_override` parameter of its own:
/// an `if`, unlike a `dynamic`, never introduces a scope of its own for
/// anything *outside* its own branch loop). [`decide_and_run`] resolves
/// this chain itself, fresh, every time it is actually needed -- never
/// once, up front -- see that function's own doc comment for why.
#[allow(clippy::too_many_arguments)]
pub(crate) fn execute_conditional<'a>(
    op: &'a Op,
    store: &'a Store,
    parent: &'a NodeRef,
    ctx_chain: &'a CtxChain,
    frame: &'a Frame,
    run_ctx: &'a RunContext<'a>,
    observer: &'a dyn RunObserver,
    token: &'a CancellationToken,
    // `cof run --resume` (issue #727, #573): a named `if` whose saved
    // node did not finish continues inside the branch its condition
    // selects again, when that matches the branch the saved node
    // itself took (`decide_and_run`'s own `saved_branch`/`resume_active`
    // computation) -- `core/conditional.py::ConditionalRuntime.resume`.
    resume: Resume,
    place: Option<RecordPlace>,
    // `--until`: the step before this `if` was the last one. The question is
    // asked and recorded, and the run stops there.
    question_only: bool,
) -> BoxExecFuture<'a> {
    Box::pin(async move {
        let NodeKind::Control(Region::If {
            cond,
            then_,
            else_,
            threshold,
        }) = &op.kind
        else {
            unreachable!("execute_conditional is only ever dispatched for Region::If")
        };

        match &op.name {
            Some(name) => {
                let node = store.ensure_dict(parent, key(name)).map_err(store_err)?;
                // `core/conditional.py::ConditionalRuntime.execute`'s own
                // `saved_branch = meta.get("branch") if self.resume else
                // None` -- read before `write_conditional_meta_start`
                // resets `meta` below, the same "read the saved record
                // before this run's own fields overwrite it" order
                // `loop_.rs`'s own resume_from computation and `use_.rs`'s
                // own `saved_child_run` already use.
                let saved_branch: Option<String> = if resume.is_saved() {
                    match store.peek(&node, &key("meta")) {
                        Some(crate::Slot::Node(meta)) => branch_of(store, &meta),
                        _ => None,
                    }
                } else {
                    None
                };
                store.set_leaf(&node, key("value"), Value::None);
                let meta = store.ensure_dict(&node, key("meta")).map_err(store_err)?;
                // `--from` a step in here goes on after the decision. A condition of
                // another kind than the recorded one has no answer of its own then.
                let same_kind = matches!(
                    store.peek(&meta, &key("mode")),
                    Some(crate::Slot::Value(Value::Str(ref mode))) if mode == cond.mode()
                );
                super::condition_model::forget_question(
                    &meta,
                    resume.placed().is_some() && same_kind,
                );
                write_conditional_meta_start(store, &meta, cond, *threshold, op.labels.as_ref());
                if resume == Resume::No && meta.borrow().contains_key(&key("branch")) {
                    // Its steps run anew. If the question fails now, a later
                    // resume must not take this branch, and what is in it,
                    // for this run's.
                    store.set_leaf(&meta, key("branch"), Value::None);
                }

                // An optional label (#861), rendered against the same
                // context the condition itself evaluates against,
                // right before this decision's own start fires.
                let live_root = super::live_scope::LiveRoot::new(ctx_chain, store, frame);
                let (own_label, own_label_warning) =
                    super::render_effect_label(op.label.as_ref(), &live_root);
                if let Some(warning) = own_label_warning {
                    let name_repr = Value::Str(name.to_string()).py_repr();
                    log::warn!("Conditional {name_repr}: {warning}");
                }
                if let Some(own_label) = &own_label {
                    store.set_leaf(&meta, key("label"), Value::Str(own_label.clone()));
                } else {
                    super::pop_leaf(&meta, "label");
                }

                let effect_path = frame.effect_path(&op.path);
                let instance = observer.effect_start(&effect_path, own_label.as_deref());
                let own_chain = super::scope::enter_container(store, ctx_chain, frame, name, &node);
                let result = decide_and_run(
                    op,
                    cond,
                    then_,
                    else_,
                    store,
                    &node,
                    Some((&node, &meta)),
                    &own_chain,
                    &frame.within(name),
                    run_ctx,
                    observer,
                    token,
                    BranchResume::of(resume, saved_branch, None),
                    question_only,
                    None,
                    None,
                )
                .await;
                if result == Err(VmError::Stopped) {
                    store.set_leaf(&node, key("value"), Value::None);
                }
                // `cli/events.py::EventLog.on_complete` reads the node's
                // own `meta.error` for the `end` event, never the
                // exception `decide_and_run` returned -- the two diverge
                // for a condition error absorbed by `on_error: skip`/
                // `continue` (meta.error is set, but `decide_and_run`
                // still returns `Ok`) and for an interrupted branch
                // (`decide_and_run` returns `Err(Cancelled)`, but
                // meta.error is never written for a cancellation).
                // Issue #513's totals hook: every named `if` counts
                // (CEL adds 0, since it carries no `tokens_*`), but
                // only once its question is answered: a cancellation
                // in the branch sets `meta.completed_at`, one in the
                // question leaves it `None`.
                if super::completed_at_is_truthy(store, &meta) || result == Err(VmError::Stopped) {
                    observer.record_totals(&store.snapshot(&meta));
                }
                observer.effect_complete(
                    &effect_path,
                    instance,
                    node_error(store, &meta).as_deref(),
                    super::completed_at_is_truthy(store, &meta),
                );
                result
            }
            None => {
                let mut saved_branch = None;
                let mut saved_next = None;
                let mut record = None;
                if let Some(place) = place.as_ref().filter(|place| place.keeps_record()) {
                    if resume.is_saved() {
                        if let Some(saved) = unnamed::saved_record(store, place, op) {
                            saved_branch = branch_of(store, &saved);
                            saved_next = match store.peek(&saved, &key("next")) {
                                Some(Slot::Value(next)) => super::loop_::small_int(Some(next)),
                                _ => None,
                            };
                        }
                    }
                    // Until the condition is answered, or a run that is killed meanwhile
                    // would have the next one begin the branch again.
                    let mut outcome = vec![(
                        "branch",
                        saved_branch.clone().map_or(Value::None, Value::Str),
                    )];
                    if let (Some(_), Some(next)) = (&saved_branch, saved_next) {
                        outcome.push(("next", Value::from(i64::from(next))));
                    }
                    record = Some(unnamed::start_record(store, place, op, &outcome)?);
                }
                let result = decide_and_run(
                    op,
                    cond,
                    then_,
                    else_,
                    store,
                    parent,
                    None,
                    ctx_chain,
                    frame,
                    run_ctx,
                    observer,
                    token,
                    BranchResume::of(resume, saved_branch, saved_next),
                    question_only,
                    place.as_ref(),
                    record.as_ref(),
                )
                .await;
                if let (Some(record), false) = (&record, result == Err(VmError::Stopped)) {
                    if let Err(err) = &result {
                        note_branch_failure(store, op, record, err);
                        note_cut_off(store, record, err);
                        let text = match err {
                            VmError::Cancelled => interrupted_text(token),
                            other => other.to_string(),
                        };
                        store.set_leaf(record, key("error"), Value::Str(text));
                    }
                    store.set_leaf(record, key("completed_at"), Value::Str(now_iso()));
                }
                result
            }
        }
    })
}

/// What `decide_and_run` knows of the branch that was taken before.
enum BranchResume {
    /// `--from` a step in here: the decision is taken as it was recorded, and
    /// nothing is asked.
    Placed { then: bool, rest: Resume },
    /// The branch of the saved node, if there is one: it goes on in there when
    /// the condition selects it again. *next* is what the record of an unnamed
    /// `if` says after `--until`: the first effect of the branch that the run
    /// didn't get to. Its steps have no namespace of their own, so a node with
    /// the name of a later one can be that of another step.
    Saved {
        branch: Option<String>,
        next: Option<u32>,
        /// What the `if` was told about what is there.
        resume: Resume,
    },
}

impl BranchResume {
    fn of(resume: Resume, branch: Option<String>, next: Option<u32>) -> Self {
        let Some(cursor) = resume.placed() else {
            return BranchResume::Saved {
                branch,
                next,
                resume,
            };
        };
        match cursor.level() {
            Level::Branch { then } => BranchResume::Placed {
                then: *then,
                rest: cursor.rest(),
            },
            level => unreachable!("an `if` was given {level:?}"),
        }
    }
}

/// The branch that a node's `meta`, or a record, says was taken.
fn branch_of(store: &Store, record: &NodeRef) -> Option<String> {
    match store.peek(record, &key("branch")) {
        Some(Slot::Value(Value::Str(ref branch))) => Some(branch.clone()),
        _ => None,
    }
}

/// The condition of an unnamed `if` is answered: what its *record* kept of an earlier run
/// goes.
fn record_branch(store: &Store, record: &NodeRef, branch: Option<&str>) {
    super::pop_leaf(record, "next");
    let branch = branch.map_or(Value::None, Value::from);
    store.set_leaf(record, key("branch"), branch);
}

/// `core/conditional.py::ConditionalRuntime._note_branch_failure`: *op*'s `on_error` only
/// takes a failure of the condition, and `meta.error` can be that of either. So *meta* says
/// if the branch failed (`super::ended`).
fn note_branch_failure(store: &Store, op: &Op, meta: &NodeRef, error: &VmError) {
    if op.on_error != OnError::Fail && !error.is_fatal() {
        store.set_leaf(meta, key("branch_failed"), Value::Bool(true));
    }
}

/// *meta*'s own current `error` value, if it is a string -- what
/// [`execute_conditional`] reports to `effect_complete` instead of
/// whatever `decide_and_run` itself returned (see that call site).
fn node_error(store: &Store, meta: &NodeRef) -> Option<String> {
    match &store.snapshot(meta) {
        Value::Dict(map) => match map.get(&key("error")) {
            Some(Value::Str(text)) => Some(text.clone()),
            _ => None,
        },
        _ => None,
    }
}

/// `meta["created_at"] = ...` through `meta["labels"] = ...`
/// (`core/conditional.py::ConditionalRuntime.execute`) -- the 6 keys, in
/// exactly this order, every named `if` node's `meta` starts with.
fn write_conditional_meta_start(
    store: &Store,
    meta: &NodeRef,
    cond: &Condition,
    threshold: f64,
    labels: Option<&Value>,
) {
    store.set_leaf(meta, key("created_at"), Value::Str(now_iso()));
    store.set_leaf(meta, key("completed_at"), Value::None);
    store.set_leaf(meta, key("error"), Value::None);
    super::pop_leaf(meta, "branch_failed");
    store.set_leaf(meta, key("mode"), Value::Str(cond.mode().to_string()));
    let threshold = match cond {
        Condition::Decision(decision) => decision.threshold,
        Condition::Cel { .. } | Condition::Model { .. } => threshold,
    };
    store.set_leaf(meta, key("threshold"), Value::Float(threshold));
    store.set_leaf(meta, key("labels"), normalize_labels(labels));
}

/// `core/conditional.py::ConditionalRuntime._decide_and_run` --
/// evaluates *cond* (CEL or model mode, #513 -- a
/// `Condition::Model` arm below dispatches to `condition_model::
/// evaluate_model_condition`), selects exactly one of
/// *then_*/*else_*, and runs that branch's own effects in order against
/// *branch_parent*, rebuilding the within-branch scope overlay
/// (`scope_ctx`/`local_writes`, runtime-semantics §2.4) after each one. *named* is
/// `Some((value_node, meta_node))` for a named `if`, `None` for an
/// unnamed (transparent) one -- every `meta`/`value` write below is a
/// no-op when it is `None`, exactly mirroring Python's own `if node:`/
/// `if meta:` guards.
///
/// Python's own `ctx` parameter (what *ctx_chain* stands in for) is a
/// live reference: `base_ctx = ctx` binds no new object, so
/// `base_ctx.get("prime")` -- read again by every `scope_ctx` call
/// below -- always sees whatever that live object currently holds,
/// including a write an *earlier* branch step just made through an
/// already-existing ancestor path (`state.prime.<dynamic>.<name>`, any
/// number of `dynamic` levels deep, however many steps ago that
/// ancestor's own container was created). This function never
/// resolves *ctx_chain* into one `Value` and keeps using that -- a
/// single such snapshot, taken once up front, cannot reproduce
/// liveness: `Value` is owned data, not a reference, so it would
/// freeze every nested value exactly as it stood at that one moment --
/// the same live-ancestors hazard PR #440 fixed, which applies in two
/// places here: *ctx_chain* itself (fixed by threading the chain this
/// far at all, rather than a resolved `ctx: &Value`), and the overlay
/// this function rebuilds after every branch step ([`build_overlay`]):
/// a [`super::CtxSource::Frozen`] `Value` for that overlay would be
/// just as wrong one level down, because a branch's own *later* step
/// can create a container nested two or more `dynamic` levels under an
/// ancestor the overlay already covers
/// (`state.prime.<outer>.<sibling>.<grandchild>`), and a `Frozen`
/// snapshot taken before that container existed can never gain it, no
/// matter how many times it gets rebuilt from a *fresh* chain read
/// afterward -- the snapshot itself is already inert data one level
/// down. `build_overlay` instead builds the overlay as a
/// *detached* [`crate::NodeRef`] whose own [`crate::Slot`]s are cloned
/// (not snapshotted) from *ctx_chain*'s current state plus *local* --
/// a [`crate::Slot::Node`] clone is an `Rc` clone of the live node
/// itself, reproducing Python's own `{**ctx, **local}` dict-literal
/// construction exactly (a new top-level dict, but every value inside
/// it the same object the source held) -- and pushes it as a
/// [`super::CtxSource::Live`] entry, resolved through [`super::
/// live_ctx`] exactly like any other live node. The one wrinkle this
/// keeps faithfully: `build_overlay`'s own `parent = ctx.get("prime")`
/// read happens once, from *ctx_chain* as it stood *before* the current
/// step ran -- so a sibling container the *next* step itself creates
/// isn't in that overlay; [`super::scope::enter_container`] puts it there
/// when it starts (#1095). The branch's own first
/// step runs against *ctx_chain* exactly as received -- never wrapped
/// in an overlay at all, since nothing has been written yet to build
/// one from.
#[allow(clippy::too_many_arguments)]
async fn decide_and_run<'a>(
    op: &'a Op,
    cond: &'a Condition,
    then_: &'a Region,
    else_: &'a Option<Box<Region>>,
    store: &'a Store,
    branch_parent: &'a NodeRef,
    named: Option<(&'a NodeRef, &'a NodeRef)>,
    ctx_chain: &'a CtxChain,
    frame: &'a Frame,
    run_ctx: &'a RunContext<'a>,
    observer: &'a dyn RunObserver,
    token: &'a CancellationToken,
    // `cof run --resume` (#573): the branch *op*'s own saved node took
    // last time, or `None` for an unnamed `if` (never resumable) or a
    // first/non-resumed run. Compared against the branch this call
    // actually selects, below, once the condition is (re-)evaluated.
    branch_resume: BranchResume,
    question_only: bool,
    // Where an unnamed `if` is, and its record there, if it keeps one (#1116).
    place: Option<&'a RecordPlace>,
    record: Option<&'a NodeRef>,
) -> Result<(), VmError> {
    // Set only by a *successful* evaluation by a model below --
    // its own `answer`/`adapter`/`model`/`tokens_*` write happens after
    // `condition_result`/`branch` are written (the success key order,
    // issue #513 Scope §1), unlike the model arm's own failure paths,
    // which write those fields themselves, before `on_error` runs.
    let mut model_reply_after: Option<Judgement<'a>> = None;
    let effect_path = frame.effect_path(&op.path);
    let branches = begin_again::Branches {
        store,
        frame,
        path: &effect_path,
        nodes: branch_parent,
        parts: [
            ("then", region_ops(then_)),
            ("else", else_.as_deref().map_or(&[][..], region_ops)),
        ]
        .into_iter()
        .filter_map(|(part, ops)| match (named, place) {
            (Some((node, _)), _) => {
                Some((RecordRegion::of_part(node, part, Default::default()), ops))
            }
            (None, place) => Some((place?.region(part), ops)),
        })
        .collect(),
    };
    let mut branches_chain = ctx_chain;
    let begun_chain;
    let asked_chain;
    let ctx_chain = match &branch_resume {
        BranchResume::Saved { resume, .. } if resume.is_saved() => {
            asked_chain = branches.left_out_of(ctx_chain);
            &asked_chain
        }
        _ => ctx_chain,
    };
    let result = match cond {
        _ if matches!(branch_resume, BranchResume::Placed { .. }) => {
            matches!(branch_resume, BranchResume::Placed { then: true, .. })
        }
        Condition::Cel { expr, strict } => {
            // Issue #463: `state` is only the subtrees *expr* actually
            // reads, walked live (`live_scope::build_cel_state`), not a
            // whole-tree `live_ctx` snapshot -- `evaluate_condition`
            // already narrows internally by the same path list, so this
            // is the same result, just without paying to materialize
            // everything else in `ctx_chain` first.
            let state = super::live_scope::build_cel_state(ctx_chain, store, expr);
            match electricity_cel::evaluate_condition(expr, &state, *strict) {
                Ok(b) => {
                    // Written right after the evaluation above and
                    // before the chosen branch starts (#628) -- the
                    // `Err` arm below writes its own, at each of its
                    // own exit points, since none of them falls
                    // through to here.
                    if observer.wants_decisions() {
                        observer.decision(
                            &effect_path,
                            &decision_payload(
                                "if",
                                "cel",
                                vec![(
                                    "branch",
                                    Value::Str(if b { "then" } else { "else" }.to_string()),
                                )],
                                cel_decision_inputs(expr, &state),
                                None,
                            ),
                        );
                    }
                    b
                }
                Err(_) if token.is_signalled() => return Err(VmError::Cancelled),
                Err(e) => {
                    let text = e.to_string();
                    if let Some(record) = record {
                        record_branch(store, record, None);
                        store.set_leaf(record, key("error"), Value::Str(text.clone()));
                    }
                    if let Some((_, meta)) = named {
                        store.set_leaf(meta, key("error"), Value::Str(text.clone()));
                        store.set_leaf(meta, key("completed_at"), Value::Str(now_iso()));
                    }
                    match op.on_error {
                        // `core/cel_eval.py::CelEvaluationError` propagates
                        // bare (never wrapped in anything else), so this
                        // keeps that class, not a bare `VmError::Message`.
                        OnError::Fail => {
                            if observer.wants_decisions() {
                                observer.decision(
                                    &effect_path,
                                    &decision_payload(
                                        "if",
                                        "cel",
                                        vec![("branch", Value::None)],
                                        cel_decision_inputs(expr, &state),
                                        Some(&text),
                                    ),
                                );
                            }
                            return Err(VmError::Raised {
                                py_class: electricity_tools::PyExc::CelEvaluationError,
                                message: text,
                                cause: electricity_tools::ErrorCause::None,
                                cause_class: None,
                            });
                        }
                        OnError::Skip => {
                            if observer.wants_decisions() {
                                observer.decision(
                                    &effect_path,
                                    &decision_payload(
                                        "if",
                                        "cel",
                                        vec![("branch", Value::None)],
                                        cel_decision_inputs(expr, &state),
                                        Some(&text),
                                    ),
                                );
                            }
                            if let Some((node, _)) = named {
                                let mut v = IndexMap::new();
                                v.insert(key("result"), Value::None);
                                v.insert(key("branch"), Value::None);
                                v.insert(key("effects"), Value::Dict(IndexMap::new()));
                                store.set_leaf(node, key("value"), Value::Dict(v));
                            }
                            return Ok(());
                        }
                        OnError::Continue => {
                            // `core/conditional.py`'s own `logger.warning("Conditional
                            // %r: condition failed (%s); on_error=continue, taking
                            // the else branch", self.defn.name or "<unnamed>", e)`
                            // (issue #442).
                            log::warn!(
                                "Conditional {}: condition failed ({text}); on_error=continue, taking the else branch",
                                Value::Str(
                                    op.name.clone().unwrap_or_else(|| "<unnamed>".to_string())
                                )
                                .py_repr()
                            );
                            if observer.wants_decisions() {
                                observer.decision(
                                    &effect_path,
                                    &decision_payload(
                                        "if",
                                        "cel",
                                        vec![("branch", Value::Str("else".to_string()))],
                                        cel_decision_inputs(expr, &state),
                                        Some(&text),
                                    ),
                                );
                            }
                            false
                        }
                        OnError::Break => {
                            unreachable!("a conditional's own on_error is never `break`")
                        }
                    }
                }
            }
        }
        // `condition_model::judge_condition` -- issues #513, #1000.
        // The outer `Err` here is fatal (a cancellation); every other
        // failure (render, dispatch, parse) comes back inside the
        // verdict instead, for the same `on_error` handling the CEL arm
        // above already does.
        Condition::Model { .. } | Condition::Decision(_) => {
            // #778: a frame-carrying root, not a bare
            // `super::live_ctx` snapshot -- a bare reference inside
            // *template* must still resolve through this frame's own
            // enclosing-container fallback chain.
            let live_root = super::live_scope::LiveRoot::new(ctx_chain, store, frame);
            let (judgement, verdict) = Box::pin(super::condition_model::judge_condition(
                super::condition_model::ConditionKind::If,
                cond,
                op.name.as_deref(),
                &live_root,
                &effect_path,
                frame,
                run_ctx,
                token,
            ))
            .await?;
            let inputs = judgement.inputs();
            match verdict {
                Ok(passed) => {
                    model_reply_after = Some(judgement);
                    // Written right after the evaluation above and
                    // before the chosen branch starts (#628) -- the
                    // `Err` arm below writes its own, at each of its
                    // own exit points, since none of them falls
                    // through to here.
                    if observer.wants_decisions() {
                        observer.decision(
                            &effect_path,
                            &decision_payload(
                                "if",
                                cond.mode(),
                                vec![(
                                    "branch",
                                    Value::Str(if passed { "then" } else { "else" }.to_string()),
                                )],
                                inputs,
                                None,
                            ),
                        );
                    }
                    passed
                }
                Err(failure) => {
                    let text = failure.message;
                    if let Some(record) = record {
                        record_branch(store, record, None);
                        store.set_leaf(record, key("error"), Value::Str(text.clone()));
                    }
                    if let Some((_, meta)) = named {
                        store.set_leaf(meta, key("error"), Value::Str(text.clone()));
                        store.set_leaf(meta, key("completed_at"), Value::Str(now_iso()));
                        write_model_condition_reply(store, meta, run_ctx, &judgement);
                    }
                    match op.on_error {
                        // The failure's own class (`TemplateError` for a
                        // render failure, the adapter's own class for a
                        // dispatch failure, `AnswerParseError` for an
                        // unparseable reply) survives here, never a bare
                        // `VmError::Message`.
                        OnError::Fail => {
                            if observer.wants_decisions() {
                                observer.decision(
                                    &effect_path,
                                    &decision_payload(
                                        "if",
                                        cond.mode(),
                                        vec![("branch", Value::None)],
                                        inputs,
                                        Some(&text),
                                    ),
                                );
                            }
                            return Err(VmError::Raised {
                                py_class: failure.py_class,
                                message: text,
                                cause: electricity_tools::ErrorCause::None,
                                cause_class: None,
                            });
                        }
                        OnError::Skip => {
                            if observer.wants_decisions() {
                                observer.decision(
                                    &effect_path,
                                    &decision_payload(
                                        "if",
                                        cond.mode(),
                                        vec![("branch", Value::None)],
                                        inputs,
                                        Some(&text),
                                    ),
                                );
                            }
                            if let Some((node, _)) = named {
                                let mut v = IndexMap::new();
                                v.insert(key("result"), Value::None);
                                v.insert(key("branch"), Value::None);
                                v.insert(key("effects"), Value::Dict(IndexMap::new()));
                                store.set_leaf(node, key("value"), Value::Dict(v));
                            }
                            return Ok(());
                        }
                        OnError::Continue => {
                            log::warn!(
                                "Conditional {}: condition failed ({text}); on_error=continue, taking the else branch",
                                Value::Str(
                                    op.name.clone().unwrap_or_else(|| "<unnamed>".to_string())
                                )
                                .py_repr()
                            );
                            if observer.wants_decisions() {
                                observer.decision(
                                    &effect_path,
                                    &decision_payload(
                                        "if",
                                        cond.mode(),
                                        vec![("branch", Value::Str("else".to_string()))],
                                        inputs,
                                        Some(&text),
                                    ),
                                );
                            }
                            false
                        }
                        OnError::Break => {
                            unreachable!("a conditional's own on_error is never `break`")
                        }
                    }
                }
            }
        }
    };

    if let Some((_, meta)) = named {
        // Also if the condition failed: its branch is yet to come.
        store.set_leaf(meta, key("completed_at"), Value::None);
    }
    let branch_ops: &[Op] = select_branch_ops(result, then_, else_);
    let branch_label = if result { "then" } else { "else" };
    // `core/conditional.py::ConditionalRuntime.execute`'s own
    // `resume_active = saved_branch is not None and saved_branch ==
    // branch` -- the condition is re-evaluated every time (above), even
    // under resume; this branch's own steps only skip via `--resume`
    // when it is the exact branch the saved node took.
    let (branch_resume, saved_next) = match branch_resume {
        BranchResume::Placed { rest, .. } => (rest, None),
        BranchResume::Saved {
            branch,
            next,
            resume,
        } if branch.as_deref() == Some(branch_label) => (resume, next),
        BranchResume::Saved { resume, .. } => {
            if resume.is_saved() {
                // An earlier try took the other one, or none: what it left there goes, too.
                begun_chain = branches.forget(branches_chain);
                branches_chain = &begun_chain;
            }
            (Resume::No, None)
        }
    };
    let ctx_chain = branches_chain;
    let continues = branch_resume != Resume::No;
    let goes_on = branch_resume.clone();
    let mut region = RegionResume::new(branch_resume);

    if let Some((_, meta)) = named {
        if !meta.borrow().contains_key(&key("condition_result")) {
            // An earlier run's is there already. It comes after the new answer.
            super::pop_leaf(meta, "branch");
        }
        store.set_leaf(meta, key("condition_result"), Value::Bool(result));
        store.set_leaf(meta, key("branch"), Value::Str(branch_label.to_string()));
    }
    if let Some(record) = record {
        record_branch(store, record, Some(branch_label));
    }
    if let (Some((node, _)), false) = (named, continues) {
        unnamed::forget_records(store, node, None);
    }
    if let Some(judgement) = model_reply_after {
        if let Some((_, meta)) = named {
            write_model_condition_reply(store, meta, run_ctx, &judgement);
        }
    }
    let runs_before = |index: usize| {
        if let Some(record) = record {
            store.set_leaf(record, key("next"), Value::from(index as i64));
        }
    };
    if question_only {
        match (named, saved_next) {
            (Some((node, _)), _) if !continues => {
                let records = RecordRegion::of_group(node, Default::default());
                for ops in [region_ops(then_), else_.as_deref().map_or(&[], region_ops)] {
                    unnamed::forget_effects(store, node, ops, 0, &records);
                }
                super::noted::restart(store, node);
            }
            (None, Some(next)) => runs_before(next as usize),
            (None, None) if !continues => runs_before(0),
            _ => {}
        }
        return Err(VmError::Stopped);
    }
    let records = match (named, place) {
        (Some((node, _)), _) => {
            let prefix = format!("{branch_label}.");
            let noted = super::noted::start(store, node, branch_ops, &[], &prefix, continues);
            Some(RecordRegion::of_part(node, branch_label, noted))
        }
        (None, Some(place)) => Some(place.region(branch_label)),
        (None, None) => None,
    };
    if let (true, Some(records)) = (goes_on.is_saved(), &records) {
        let first = saved_next.map(|next| next as usize);
        begin_again::forget_what_runs_again(
            store,
            frame,
            branch_parent,
            branch_ops,
            records,
            &goes_on,
            first,
        );
    }
    let branch = if result {
        Some(then_)
    } else {
        else_.as_deref()
    };
    let own_names: HashSet<Value> = branch
        .map(|region| super::dynamic::region_effect_names(region, None))
        .unwrap_or_default()
        .into_iter()
        .map(Value::Str)
        .collect();
    let baseline: HashSet<Value> = branch_parent.borrow().keys().cloned().collect();
    // The branch's own first step runs against *ctx_chain* exactly as
    // received -- still live. From the second step on, `step_chain`
    // holds a single [`CtxSource::Live`] entry pointing at a *detached*
    // overlay node ([`build_overlay`]), rebuilt *from ctx_chain again*
    // (never from the previous overlay) every time -- see
    // `decide_and_run`'s own doc comment above.
    let mut step_chain: CtxChain = ctx_chain.clone();
    let mut executed: Vec<Value> = Vec::new();
    let mut failure: Option<VmError> = None;

    // Issue #516 §4(c): an `if` branch's own children all run one
    // display level deeper than the conditional itself -- the same
    // ambient bump `core/conditional.py::ConditionalRuntime.execute`
    // gives every branch effect (`depth=self.depth + 1`, `:313-410`).
    let branch_frame = frame
        .with_display_depth(crate::complexity::depth::branch_or_body_ambient(
            frame.display_depth(),
        ))
        .for_a_body();
    let mut stop = RegionStop::new(&branch_frame, |first| match (named, &records) {
        (Some((node, _)), Some(records)) => {
            unnamed::forget_effects(store, node, branch_ops, first, records);
        }
        _ => runs_before(first),
    });

    for (index, child_op) in branch_ops.iter().enumerate() {
        if saved_next.is_some_and(|next| next as usize == index) {
            if let Some(records) = records.as_ref().filter(|_| region.asks_nodes()) {
                begin_again::forget_ends(store, frame, branch_parent, branch_ops, index, records);
            }
            region.ran();
        }
        let question_only = stop.only_asks(child_op, &region)?;
        let resume = region.goes_into(index);
        let goes_on = resume != Resume::No;
        let place = records.as_ref().map(|records| records.place(index));
        let result = if token.stops_before_next(stop.stopping().is_some()) {
            Err(VmError::Cancelled)
        } else {
            execute_op(
                child_op,
                store,
                branch_parent,
                &step_chain,
                &branch_frame,
                run_ctx,
                observer,
                token,
                resume,
                true,
                place.clone(),
                question_only,
                branch_ops,
            )
            .await
            .and_then(super::ExecOutcome::handed_on)
        };
        match result {
            Ok(outcome) => {
                if outcome == super::ExecOutcome::Ran {
                    region.ran();
                }
                stop.after(region.set_at() == Some(index), &region)?;
                let is_disabled = match outcome {
                    super::ExecOutcome::NotRan if goes_on => {
                        super::noted::was_disabled(store, branch_parent, child_op, place.as_ref())
                    }
                    _ => !child_op.enabled,
                };
                executed.push(effect_record(child_op, index, is_disabled));
                let local = local_writes(branch_parent, &baseline, &own_names);
                // `core/scope.py::scope_ctx`'s own early return (`if not
                // local: return ctx`): nothing has been written at this
                // branch's own level yet, so the next step keeps the
                // chain exactly as received -- still live, all the way
                // up -- rather than being handed an overlay built from
                // an empty `local`, whose own cloned `prime` snapshot
                // would predate whatever that next step itself goes on
                // to create and could never gain it.
                step_chain = if local.is_empty() {
                    ctx_chain.clone()
                } else {
                    let overlay = build_overlay(ctx_chain, &local);
                    vec![CtxSource::Live(super::scope::after_a_step(
                        store,
                        overlay,
                        frame,
                        branch_parent,
                        &local,
                    ))]
                };
            }
            Err(e) => {
                if e == VmError::Stopped {
                    stop.ended_inside();
                    return Err(e);
                }
                stop.failed();
                failure = Some(if e.is_fatal() {
                    e
                } else {
                    match &child_op.name {
                        // `core/conditional.py`'s own per-branch-step wrap,
                        // `raise RuntimeError(f"{effect_name}: {_branch_exc}")
                        // from _branch_exc` -- [`wrap_effect_error`] is the
                        // same `<label>: <message>` wrap `dynamic.rs`'s own
                        // chain/tree dispatch uses, so a `Raised` branch
                        // failure keeps its own class through an `if`'s
                        // wrap too (issue #442's tree-failure-class-names
                        // item, #537 -- this one surfaced as a bare
                        // `VmError::Message` losing the class outright,
                        // not merely a one-level cause-class mismatch).
                        Some(name) => wrap_effect_error(name, e),
                        None => e,
                    }
                });
                break;
            }
        }
    }

    if let Some(err) = failure {
        // `core/conditional.py::ConditionalRuntime._decide_and_run`'s own
        // `except BaseException` (#796): both `meta.error` -- the
        // interrupt's own text, the same every other cancelled container
        // uses -- and `meta.completed_at` are written, the same pair an
        // interrupted `dynamic`/`use`/named loop already records, so the
        // caller's `node_error`/`completed_at_is_truthy` report this
        // `if`'s own `end` event `ok: false` instead of `true`.
        // `cof run --resume` only skips a finished effect once
        // `completed_at` is truthy *and* there is no error, so the
        // truthy `error` alone already keeps this branch resumable
        // regardless of `completed_at`. `VmError::Refused` (no Python
        // equivalent) is fatal the same way -- never
        // absorbed, never retried -- but is *not* Cancelled: PR #462
        // treats a refusal as a failure for recording
        // purposes, same as an ordinary one (`value`/`meta.error`/
        // `completed_at` all written, the `end` event's own error text
        // read off `meta.error` by the caller's `node_error` just as for
        // any other failure), and fatal only for control purposes
        // (`on_error`/retries never catch it, and it still propagates
        // raw here).
        if matches!(err, VmError::Cancelled) {
            if let Some((node, meta)) = named {
                // `core/conditional.py::ConditionalRuntime._decide_and_run`'s
                // own `except BaseException` writes `node["value"]` the
                // same shape a branch failure's own `except Exception`
                // already does -- never left `None` the way the earlier
                // revision of this fix did.
                store.set_leaf(
                    node,
                    key("value"),
                    branch_value(result, branch_label, executed),
                );
                note_cut_off(store, meta, &err);
                store.set_leaf(meta, key("error"), Value::Str(interrupted_text(token)));
                store.set_leaf(meta, key("completed_at"), Value::Str(now_iso()));
            }
            return Err(err);
        }
        if let Some((node, meta)) = named {
            store.set_leaf(
                node,
                key("value"),
                branch_value(result, branch_label, executed),
            );
            note_branch_failure(store, op, meta, &err);
            note_cut_off(store, meta, &err);
            store.set_leaf(meta, key("error"), Value::Str(err.to_string()));
            store.set_leaf(meta, key("completed_at"), Value::Str(now_iso()));
        }
        return Err(err);
    }

    stop.at_the_end()?;
    if let Some((node, meta)) = named {
        store.set_leaf(
            node,
            key("value"),
            branch_value(result, branch_label, executed),
        );
        store.set_leaf(meta, key("completed_at"), Value::Str(now_iso()));
    }
    Ok(())
}

/// `meta["answer"]` (`meta["probability"]` for a decision model, issue
/// #1000) through `meta["tokens_received"]`, plus
/// `tokens_cached_in`/`tokens_cache_write` when the reply carries them
/// -- the keys an `if` judged by a model writes, whether the call succeeded (then appended after `condition_result`/
/// `branch`) or failed (then written before them, issue #513 Scope
/// §1). *judgement* holds no answer for a dry run, a render failure or an
/// adapter failure -- `answer`/`tokens_sent`/`tokens_received` are
/// `null` then; a parse failure still has a reply, so they hold it.
fn write_model_condition_reply(
    store: &Store,
    meta: &NodeRef,
    run_ctx: &RunContext<'_>,
    judgement: &Judgement<'_>,
) {
    for (field, value) in judgement.meta(run_ctx) {
        store.set_leaf(meta, key(field), value);
    }
    let tokens = judgement.tokens();
    let count = |tokens: Option<i64>| tokens.map(Value::from).unwrap_or(Value::None);
    store.set_leaf(meta, key("tokens_sent"), count(tokens.sent));
    store.set_leaf(meta, key("tokens_received"), count(tokens.received));
    if let Some(cached_in) = tokens.cached_in {
        store.set_leaf(meta, key("tokens_cached_in"), Value::from(cached_in));
    }
    if let Some(cache_write) = tokens.cache_write {
        store.set_leaf(meta, key("tokens_cache_write"), Value::from(cache_write));
    }
}

fn branch_value(result: bool, branch_label: &str, executed: Vec<Value>) -> Value {
    let mut v = IndexMap::new();
    v.insert(key("result"), Value::Bool(result));
    v.insert(key("branch"), Value::Str(branch_label.to_string()));
    v.insert(key("effects"), Value::List(executed));
    Value::Dict(v)
}

fn region_ops(region: &Region) -> &[Op] {
    match region {
        Region::Block { ops, .. } => ops.as_slice(),
        _ => unreachable!("an if branch is always compiled as Region::Block"),
    }
}

fn select_branch_ops<'a>(
    result: bool,
    then_: &'a Region,
    else_: &'a Option<Box<Region>>,
) -> &'a [Op] {
    if result {
        region_ops(then_)
    } else {
        match else_ {
            Some(region) => region_ops(region),
            None => &[],
        }
    }
}

/// `ConditionalRuntime._effect_record` -- `index`/`type`/`name`, in that
/// order; `type` is the Python class name [`Op::python_type_name`]
/// already reproduces. A disabled op's own record additionally carries
/// `disabled: true`, always last.
fn effect_record(op: &Op, index: usize, is_disabled: bool) -> Value {
    let mut m = IndexMap::new();
    m.insert(key("index"), Value::from(index as i64));
    m.insert(key("type"), Value::from(op.python_type_name()));
    m.insert(
        key("name"),
        match &op.name {
            Some(n) => Value::from(n.as_str()),
            None => Value::None,
        },
    );
    if is_disabled {
        m.insert(key("disabled"), Value::Bool(true));
    }
    Value::Dict(m)
}

/// `core.scope.local_writes` -- the top-level keys *node* gained since
/// *baseline*, plus any of *own_names* even if already present in
/// *baseline* (a step shadowing an enclosing name of the same spelling
/// still counts as local to this branch). Returns [`Slot`]s, not a
/// snapshot [`Value`]: a [`Slot::Node`] clones its `Rc`, so a container
/// one of the branch's own steps just created stays the *same* live
/// node once it lands in [`build_overlay`]'s own detached map, exactly
/// as Python's `{key: state[key] for key in ...}` carries the same live
/// dict object forward, never a copy of it.
fn local_writes(
    node: &NodeRef,
    baseline: &HashSet<Value>,
    own_names: &HashSet<Value>,
) -> IndexMap<Value, Slot> {
    node.borrow()
        .iter()
        .filter(|(k, _)| !baseline.contains(*k) || own_names.contains(*k))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect()
}

/// Every entry of *chain*'s own top-level map, [`Slot`]s rather than
/// resolved values -- [`super::live_ctx`]'s own merge loop, stopping one
/// level short of turning each entry into an owned [`Value`]. A
/// [`CtxSource::Live`] entry's own map is flattened through
/// [`crate::store::Node::flat_entries`] -- not a plain `.iter()`/Deref
/// read of the node's own direct entries, which would silently drop
/// every key reachable only through a [`crate::store::Node::fallback`]
/// (issue #501: a loop body's `ctx_chain` can now be
/// one of `exec::loop_`'s own overlay nodes, carrying only that pass's/
/// step's own local keys directly, with everything else -- `item`,
/// `input`, `prime`'s own sibling entries -- one or more fallback hops
/// down) -- a [`Slot::Node`] clone inside that flattened map is still an
/// `Rc` clone (the live node itself, not a copy of its contents); a
/// [`CtxSource::Frozen`] entry (a tree's own one-time snapshot,
/// DESIGN.md §5.5 -- already a plain `Value` with nothing further live
/// underneath it to preserve) has its own top-level dict entries
/// wrapped as opaque [`Slot::Value`] leaves.
fn chain_slots(chain: &CtxChain) -> IndexMap<Value, Slot> {
    let mut merged: IndexMap<Value, Slot> = IndexMap::new();
    for source in chain {
        match source {
            CtxSource::Live(node) => {
                for (k, v) in node.borrow().flat_entries() {
                    merged.insert(k, v);
                }
            }
            CtxSource::Frozen(Value::Dict(map)) => {
                for (k, v) in map {
                    merged.insert(k.clone(), Slot::Value(v.clone()));
                }
            }
            CtxSource::Frozen(_) => {}
        }
    }
    merged
}

/// *node*'s own top-level map as [`Slot`]s, or an empty one if *node*
/// isn't a tracked [`Slot::Node`] (nor a plain `Value::Dict` leaf) --
/// [`build_overlay`]'s own `parent = ctx.get("prime")` read. Uses
/// [`crate::store::Node::flat_entries`] for the same reason
/// [`chain_slots`] does: the `prime` node resolved out of *slot* can
/// itself be one of `exec::loop_`'s overlay nodes.
fn dict_slots(slot: Option<&Slot>) -> IndexMap<Value, Slot> {
    match slot {
        Some(Slot::Node(node)) => node.borrow().flat_entries(),
        Some(Slot::Value(Value::Dict(map))) => map
            .iter()
            .map(|(k, v)| (k.clone(), Slot::Value(v.clone())))
            .collect(),
        _ => IndexMap::new(),
    }
}

/// `core.scope.scope_ctx` -- `{**ctx, **local}`, with *local*
/// additionally merged one level inside `ctx["prime"]` so both the bare
/// (`{{step.value}}`) and `prime`-qualified (`{{prime.step.value}}`)
/// spellings resolve inside the branch -- built as a *detached* node
/// (never attached to *store*'s own tree; nothing but this `if`'s own
/// chain ever points at it), whose map holds cloned [`Slot`]s rather
/// than a deep-copied [`Value`]: Python's own `{**d}`/dict-literal
/// construction allocates a *new* dict object, but every *value* inside
/// it is the exact same object the source dict held -- so a `Slot::Node`
/// clone (an `Rc` clone, the live node itself) reproduces that exactly,
/// where cloning a already-materialized `Value` cannot (that copies the
/// whole subtree, permanently losing liveness below the top level --
/// the same live-ancestors hazard PR #440 fixed: `CtxSource::Frozen`
/// alone -- itself still a `Value` under the hood -- makes exactly the
/// same mistake one level later. A branch's *second* step
/// could see a sibling *earlier* step's own write, but a container that
/// sibling itself went on to create nested *two* `dynamic` levels under
/// an already-live ancestor (`prime.<outer>.<sibling>.<grandchild>`)
/// still couldn't, because the whole ancestor subtree had already been
/// snapshotted into inert data one level up). [`super::live_ctx`]
/// resolves straight through a [`CtxSource::Live`] entry pointing at
/// this node exactly as it would any other live node -- a detached node
/// is otherwise an ordinary [`NodeRef`], [`crate::Store::snapshot`]
/// included, it simply isn't reachable from *store*'s own root.
fn build_overlay(chain: &CtxChain, local: &IndexMap<Value, Slot>) -> NodeRef {
    let base = chain_slots(chain);
    let prime_key = key("prime");
    let parent_prime = dict_slots(base.get(&prime_key));

    let mut top = base;
    for (k, v) in local {
        top.insert(k.clone(), v.clone());
    }

    let mut prime = parent_prime;
    for (k, v) in local {
        prime.insert(k.clone(), v.clone());
    }
    top.insert(prime_key, Slot::Node(node_from_entries(prime)));

    node_from_entries(top)
}
