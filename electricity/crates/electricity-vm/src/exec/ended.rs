//! What had ended before this run, and how a failure from before a restart is handed on
//! (`core/resume.py`).

use super::resume::Resume;
use super::unnamed::{self, RecordPlace};
use super::{ExecOutcome, is_truthy, key};
use crate::{NodeRef, Slot, Store, VmError};
use electricity_bytecode::effects::UseSource;
use electricity_bytecode::{LeafKind, NodeKind, OnError, Op, Region};
use electricity_value::Value;

/// In the `meta` of a step that electricity can't run, and of the groups around it: no
/// `on_error` has taken that, so after a restart it hasn't ended. Cof can run it.
pub(crate) const REFUSED: &str = "refused";

/// `core/resume.py::CUT_OFF`: in the `meta` of a container, or the record of one without a
/// name, whose `error` isn't a failure, because a signal or a limit had stopped the run in
/// there. It has a `completed_at`, too, but steps of it still have to be done.
pub(crate) const CUT_OFF: &str = "cut_off";

/// `core/resume.py::note_cut_off`: a container ends with *error*, which its *meta* gets.
pub(crate) fn note_cut_off(store: &Store, meta: &NodeRef, error: &VmError) {
    if matches!(error, VmError::Cancelled | VmError::ChildChanged(_)) {
        store.set_leaf(meta, key(CUT_OFF), Value::Bool(true));
    }
}

pub(crate) fn note_refusal(store: &Store, parent: &NodeRef, op: &Op, place: Option<&RecordPlace>) {
    let child = |node: &NodeRef, name: &str| store.child(node, &key(name)).ok().flatten();
    let meta = match &op.name {
        Some(name) => child(parent, name).and_then(|node| child(&node, "meta")),
        None => place.and_then(|place| unnamed::saved_record(store, place, op)),
    };
    if let Some(meta) = meta {
        store.set_leaf(&meta, key(REFUSED), Value::Bool(true));
    }
}

/// `core/resume.py::of_earlier_try`: whether a step with this *meta* had failed before the
/// try that began at *since*.
pub(crate) fn of_earlier_try(store: &Store, meta: &NodeRef, since: &str) -> bool {
    // Both engines write these in UTC, so that their order is the one of the texts.
    let ended = store.peek(meta, &key("completed_at"));
    let is_older = matches!(ended, Some(Slot::Value(Value::Str(ref ended))) if !ended.is_empty() && ended.as_str() < since);
    is_older && is_set(store, meta, "error")
}

fn is_set(store: &Store, meta: &NodeRef, field: &str) -> bool {
    match store.peek(meta, &key(field)) {
        Some(Slot::Value(value)) => is_truthy(Some(&value)),
        Some(Slot::Node(node)) => !node.borrow().is_empty(),
        None => false,
    }
}

/// `core/resume.py::has_ended`, of the *meta* of a node, or of the record of an `if` or a
/// loop without a name: it finished, with an error in the try that began at *since*, or
/// without.
pub(crate) fn has_ended(store: &Store, meta: &NodeRef, since: &str) -> bool {
    let has = |field: &str| meta.borrow().contains_key(&key(field));
    // In the pause before its next try, a tool has the end of the one before.
    is_set(store, meta, "completed_at")
        && (!has("attempts") || has("retries_used"))
        && !has(REFUSED)
        && !has(CUT_OFF)
        && !of_earlier_try(store, meta, since)
}

/// Whether what is there of a step counts for a run that was told *resume*: the one place
/// that says it.
pub(crate) fn counts(store: &Store, meta: &NodeRef, resume: &Resume) -> bool {
    unnamed::record_completed_ok(store, meta)
        || resume
            .try_since()
            .is_some_and(|since| has_ended(store, meta, since))
}

/// What becomes of *op*, whose node has this *meta*, without running it. None if it runs.
pub(crate) fn outcome(
    store: &Store,
    op: &Op,
    meta: &NodeRef,
    resume: &Resume,
) -> Option<ExecOutcome> {
    if !counts(store, meta, resume) {
        return None;
    }
    let since = resume.try_since();
    let failure = since.map(|since| failure_to_hand_on(store, op, meta, since));
    let failed = failure.flatten().map(ExecOutcome::HadFailed);
    Some(failed.unwrap_or(ExecOutcome::NotRan))
}

/// `core/resume.py::failure_to_hand_on`: what *op* failed with when it ended, as its *meta*
/// has it. None if it hasn't ended, had no error, or its `on_error` had passed over that.
pub(crate) fn failure_to_hand_on(
    store: &Store,
    op: &Op,
    meta: &NodeRef,
    since: &str,
) -> Option<VmError> {
    let text_of = |field: &str| match store.peek(meta, &key(field)) {
        Some(Slot::Value(Value::Str(ref text))) => Some(text.clone()),
        _ => None,
    };
    let text = text_of("error").filter(|_| has_ended(store, meta, since))?;
    let is_branch = matches!(op.kind, NodeKind::Control(Region::If { .. }))
        && is_set(store, meta, "branch_failed");
    if op.on_error != OnError::Fail && !is_branch {
        return None;
    }
    let NodeKind::Leaf(leaf) = &op.kind else {
        return Some(VmError::tool(text));
    };
    match leaf.as_ref() {
        LeafKind::Report(_) => None,
        LeafKind::Use(use_op) => {
            let given = match &use_op.source {
                UseSource::Ref(named)
                | UseSource::Path(named)
                | UseSource::Orchestration(named) => Some(named.clone()),
                UseSource::Inline(_) | UseSource::InlineDocument(_) => None,
            };
            let label = text_of("resolved_path").or(given);
            let label = label.unwrap_or_else(|| "inline".to_string());
            let name = op.name.as_deref().unwrap_or_default();
            Some(VmError::tool(format!("use '{name}' -> {label}: {text}")))
        }
        _ => Some(VmError::tool(text)),
    }
}
