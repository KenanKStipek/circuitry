//! What an `if` or a loop without a name leaves behind (#1116), ported from
//! `core/resume.py`'s own half of it.
//!
//! Such an effect has no node. What it decided and whether it finished is in
//! `meta.unnamed.<key>` of the group around it, and `--resume` asks that
//! record what it asks a node's `meta` elsewhere. The key is the effect's
//! place: its index in a group (`1`), under the branch in an `if`
//! (`then.0`), under the pass in a named loop, whose passes have no `meta`
//! (`iter_2.0`), and under the outer one's own key in an unnamed one
//! (`1.then.0`, `1.body.2`).

use super::dynamic::{names_of_ops, op_effect_names};
use super::{is_truthy, key, store_err};
use crate::{NodeRef, Slot, Store, VmError};
use electricity_bytecode::{NodeKind, Op, Region};
use electricity_value::Value;

/// In a node's `meta`: see [`is_from_earlier_step`].
pub(crate) const FROM_EARLIER_STEP: &str = "from_earlier_step";

/// The node that keeps the records, and where in it the effects of one
/// region are: `iter_2` or `1.then`, or nothing for a group's own effects.
#[derive(Clone)]
pub(crate) struct RecordRegion {
    node: NodeRef,
    prefix: Option<String>,
}

/// Where one unnamed `if` or loop keeps its record.
#[derive(Clone)]
pub(crate) struct RecordPlace {
    node: NodeRef,
    key: String,
}

impl RecordRegion {
    pub(crate) fn of_group(node: &NodeRef) -> Self {
        RecordRegion {
            node: node.clone(),
            prefix: None,
        }
    }

    pub(crate) fn of_part(node: &NodeRef, part: &str) -> Self {
        RecordRegion {
            node: node.clone(),
            prefix: Some(part.to_string()),
        }
    }

    /// Drops what an earlier run recorded here.
    pub(crate) fn forget(&self, store: &Store) {
        forget_records(store, &self.node, self.prefix.as_deref());
    }

    fn key_of(&self, index: usize) -> String {
        match &self.prefix {
            Some(prefix) => format!("{prefix}.{index}"),
            None => index.to_string(),
        }
    }

    /// Where *op*, the effect at *index* of this region, keeps its record;
    /// nothing for an effect that has a node, or never keeps anything.
    pub(crate) fn place(&self, op: &Op, index: usize) -> Option<RecordPlace> {
        if op.name.is_some() || kind_of(op).is_none() {
            return None;
        }
        Some(RecordPlace {
            node: self.node.clone(),
            key: self.key_of(index),
        })
    }
}

impl RecordPlace {
    /// `core/resume.py::nested_record_key`: the region (`then`, `else`,
    /// `body`) of the effect whose own record is here.
    pub(crate) fn region(&self, region: &str) -> RecordRegion {
        RecordRegion::of_part(&self.node, &format!("{}.{region}", self.key))
    }
}

fn kind_of(op: &Op) -> Option<&'static str> {
    match &op.kind {
        NodeKind::Control(Region::If { .. }) => Some("if"),
        NodeKind::Control(Region::Loop { .. }) => Some("loop"),
        _ => None,
    }
}

fn step_names(op: &Op) -> Vec<Value> {
    op_effect_names(op).into_iter().map(Value::Str).collect()
}

/// `core/resume.py::saved_unnamed_record`: what an earlier run recorded at
/// *place*, unless it is about something else: after `--force` with an edited
/// document, another `if` or loop can stand there.
pub(crate) fn saved_record(store: &Store, place: &RecordPlace, op: &Op) -> Option<NodeRef> {
    let child = |node: &NodeRef, name: &str| store.child(node, &key(name)).ok().flatten();
    let records = child(&child(&place.node, "meta")?, "unnamed")?;
    let record = child(&records, &place.key)?;
    let same = |field: &str, expected: Value| matches!(store.peek(&record, &key(field)), Some(Slot::Value(ref saved)) if *saved == expected);
    (same("type", Value::from(kind_of(op)?)) && same("steps", Value::List(step_names(op))))
        .then_some(record)
}

/// `core/resume.py::start_unnamed_record`: a new record at *place*, with
/// *outcome* as the field that says what the effect decided.
pub(crate) fn start_record(
    store: &Store,
    place: &RecordPlace,
    op: &Op,
    outcome: &[(&str, Value)],
) -> Result<NodeRef, VmError> {
    let meta = store
        .ensure_dict(&place.node, key("meta"))
        .map_err(store_err)?;
    let records = store
        .ensure_dict(&meta, key("unnamed"))
        .map_err(store_err)?;
    let record = store
        .ensure_dict(&records, key(&place.key))
        .map_err(store_err)?;
    record.borrow_mut().clear();
    let kind = kind_of(op).expect("only an `if` or a loop has a record place");
    store.set_leaf(&record, key("type"), Value::from(kind));
    store.set_leaf(&record, key("steps"), Value::List(step_names(op)));
    for (field, value) in outcome {
        store.set_leaf(&record, key(field), value.clone());
    }
    store.set_leaf(&record, key("completed_at"), Value::None);
    store.set_leaf(&record, key("error"), Value::None);
    Ok(record)
}

/// `core/resume.py::forget_unnamed_records`: drops what an earlier run
/// recorded in *node*, all of it or what is under the key *under*.
pub(crate) fn forget_records(store: &Store, node: &NodeRef, under: Option<&str>) {
    let Ok(Some(meta)) = store.child(node, &key("meta")) else {
        return;
    };
    let Ok(Some(records)) = store.child(&meta, &key("unnamed")) else {
        return;
    };
    let under = under.map(|part| format!("{part}."));
    records.borrow_mut().retain(|name, _| match (&under, name) {
        (Some(under), Value::Str(name)) => !name.starts_with(under.as_str()),
        (Some(_), _) => true,
        (None, _) => false,
    });
    if records.borrow().is_empty() {
        meta.borrow_mut().shift_remove(&key("unnamed"));
    }
}

/// `core/resume.py::forget_unnamed_record`: drops the record at *record_key* in
/// *node*, and those of what is in it.
pub(crate) fn forget_record(store: &Store, node: &NodeRef, record_key: &str) {
    forget_records(store, node, Some(record_key));
    let Ok(Some(meta)) = store.child(node, &key("meta")) else {
        return;
    };
    let Ok(Some(records)) = store.child(&meta, &key("unnamed")) else {
        return;
    };
    records.borrow_mut().shift_remove(&key(record_key));
    if records.borrow().is_empty() {
        meta.borrow_mut().shift_remove(&key("unnamed"));
    }
}

/// `core/resume.py::forget_effects`: drops what an earlier run saved of *ops*
/// from the one at *first* on. *nodes* has their nodes, and is that of a group,
/// a named `if` or a pass of a named loop.
///
/// A name that a step in an unnamed `if` or loop before *first* writes, too,
/// stays, because its value can still be read. If an op from *first* on has that
/// name itself, the node says that it isn't from that one
/// ([`is_from_earlier_step`]).
/// *ended_inside*: the run ended in the op before *first*, which has to go on in
/// its own steps, so their nodes stay as they are.
pub(crate) fn forget_effects(
    store: &Store,
    nodes: &NodeRef,
    ops: &[Op],
    first: usize,
    ended_inside: bool,
    records: &RecordRegion,
) {
    let kept = names_of_ops(&ops[..first]);
    for stale in names_of_ops(&ops[first..]).difference(&kept) {
        nodes.borrow_mut().shift_remove(&key(stale));
    }
    let own = ops[first..].iter().filter_map(|op| op.name.as_ref());
    for name in own.filter(|name| !ended_inside && kept.contains(*name)) {
        let Ok(Some(node)) = store.child(nodes, &key(name)) else {
            continue;
        };
        if let Ok(Some(meta)) = store.child(&node, &key("meta")) {
            store.set_leaf(&meta, key(FROM_EARLIER_STEP), Value::Bool(true));
        }
    }
    for index in first..ops.len() {
        forget_record(store, &records.node, &records.key_of(index));
    }
}

/// `core/resume.py::is_from_earlier_step`: *node* is what a step in an unnamed
/// `if` or loop left, and the later op with the same name hasn't begun.
pub(crate) fn is_from_earlier_step(store: &Store, node: &NodeRef) -> bool {
    let Ok(Some(meta)) = store.child(node, &key("meta")) else {
        return false;
    };
    matches!(
        store.peek(&meta, &key(FROM_EARLIER_STEP)),
        Some(Slot::Value(Value::Bool(true)))
    )
}

/// `core/resume.py::effect_completed_ok` for a record, or a node's `meta`:
/// `completed_at` is set and `error` isn't.
pub(crate) fn record_completed_ok(store: &Store, record: &NodeRef) -> bool {
    let completed_at = match store.peek(record, &key("completed_at")) {
        Some(Slot::Value(v)) => is_truthy(Some(&v)),
        Some(Slot::Node(n)) => !n.borrow().is_empty(),
        None => false,
    };
    if !completed_at {
        return false;
    }
    match store.peek(record, &key("error")) {
        Some(Slot::Value(v)) => !is_truthy(Some(&v)),
        Some(Slot::Node(n)) => n.borrow().is_empty(),
        None => true,
    }
}
