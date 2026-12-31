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
use super::noted::{self, Noted};
use super::{is_truthy, key, store_err};
use crate::writes::WrittenFrom;
use crate::{NodeRef, Slot, Store, VmError};
use electricity_bytecode::{NodeKind, Op, Region};
use electricity_value::Value;

/// The node that keeps the records, and where in it the effects of one
/// region are: `iter_2` or `1.then`, or nothing for a group's own effects.
#[derive(Clone)]
pub(crate) struct RecordRegion {
    node: NodeRef,
    prefix: Option<String>,
    noted: Noted,
    before: Vec<NodeRef>,
    shared_since: Option<i64>,
}

/// Where one effect stands: an unnamed `if` or loop keeps its record there, and a named
/// step is noted by it (`exec::noted`).
#[derive(Clone)]
pub(crate) struct RecordPlace {
    pub(crate) node: NodeRef,
    pub(crate) key: String,
    /// The names whose writers *node* tells about.
    pub(crate) noted: Noted,
    /// In a branch of a tree, whose own nodes begin empty: those around it, the nearest
    /// first.
    pub(crate) before: Vec<NodeRef>,
    /// In a pass of a `flow: tree` loop without a name, which began with this number: all
    /// steps in it have the loop's place, and nothing in it keeps a record.
    pub(crate) shared_since: Option<i64>,
}

impl RecordRegion {
    pub(crate) fn of_group(node: &NodeRef, noted: Noted) -> Self {
        RecordRegion {
            node: node.clone(),
            prefix: None,
            noted,
            before: Vec::new(),
            shared_since: None,
        }
    }

    pub(crate) fn of_part(node: &NodeRef, part: &str, noted: Noted) -> Self {
        RecordRegion {
            prefix: Some(part.to_string()),
            ..RecordRegion::of_group(node, noted)
        }
    }

    /// Where the steps of a group's `finally:` stand, all of them.
    pub(crate) fn finally(&self) -> RecordPlace {
        RecordPlace {
            key: "finally".to_string(),
            ..self.place(0)
        }
    }

    /// The same for the branches of a tree.
    pub(crate) fn of_branches(self) -> Self {
        RecordRegion {
            before: vec![self.node.clone()],
            ..self
        }
    }

    /// Drops what an earlier run recorded here, in a pass of a named loop.
    pub(crate) fn forget(&self, store: &Store) {
        forget_records(store, &self.node, self.prefix.as_deref());
        if let Some(pass) = &self.prefix {
            noted::forget_pass(store, &self.node, pass);
        }
    }

    fn key_of(&self, index: usize) -> String {
        match &self.prefix {
            Some(prefix) => format!("{prefix}.{index}"),
            None => index.to_string(),
        }
    }

    /// Where the effect at *index* of this region stands.
    pub(crate) fn place(&self, index: usize) -> RecordPlace {
        RecordPlace {
            node: self.node.clone(),
            key: match (&self.prefix, self.shared_since) {
                (Some(shared), Some(_)) => shared.clone(),
                _ => self.key_of(index),
            },
            noted: self.noted.clone(),
            before: self.before.clone(),
            shared_since: self.shared_since,
        }
    }
}

impl RecordPlace {
    /// The list that it is in, and its index there.
    pub(crate) fn in_list(&self) -> Option<(RecordRegion, usize)> {
        let (list, index) = match self.key.rsplit_once('.') {
            Some((list, index)) => (Some(list), index),
            None => (None, self.key.as_str()),
        };
        let region = RecordRegion {
            prefix: list.map(str::to_string),
            before: self.before.clone(),
            ..RecordRegion::of_group(&self.node, self.noted.clone())
        };
        Some((region, index.parse().ok()?))
    }

    /// `core/resume.py::nested_record_key`: the region (`then`, `else`,
    /// `body`) of the effect whose own record is here.
    pub(crate) fn region(&self, region: &str) -> RecordRegion {
        RecordRegion {
            node: self.node.clone(),
            prefix: Some(match self.shared_since {
                Some(_) => self.key.clone(),
                None => format!("{}.{region}", self.key),
            }),
            noted: self.noted.clone(),
            before: self.before.clone(),
            shared_since: self.shared_since,
        }
    }

    /// The passes of the `flow: tree` loop here, which begins with the number *since* on
    /// what is in *nodes*.
    pub(crate) fn passes(&self, since: i64, nodes: &NodeRef) -> RecordRegion {
        let before = std::iter::once(nodes).chain(&self.before);
        RecordRegion {
            prefix: Some(self.key.clone()),
            before: before.cloned().collect(),
            shared_since: Some(self.shared_since.unwrap_or(since)),
            ..self.region("body")
        }
    }

    /// Whether the unnamed `if` or loop here keeps a record.
    pub(crate) fn keeps_record(&self) -> bool {
        self.shared_since.is_none()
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
/// a named `if` or a pass of a named loop. What an op before *first* wrote stays.
pub(crate) fn forget_effects(
    store: &Store,
    nodes: &NodeRef,
    ops: &[Op],
    first: usize,
    records: &RecordRegion,
) {
    let kept = names_of_ops(&ops[..first]);
    let place = records.key_of(first);
    for name in names_of_ops(&ops[first..]) {
        let noted = noted::take_back_from(store, &records.node, nodes, &place, &name);
        if !noted && !kept.contains(&name) {
            nodes.borrow_mut().shift_remove(&key(&name));
        }
    }
    for index in first..ops.len() {
        forget_record(store, &records.node, &records.key_of(index));
    }
}

/// `core/resume.py::forget_ends`: a resumed run has to do *ops* from the one at *first*
/// on, whatever is saved of them, so their nodes keep only what they produced. The state can
/// be saved before such a step begins, and the run that goes on with it would take the step
/// for done (#1052). *nodes* and *records* are as in [`forget_effects`], or those of an
/// unnamed `if`.
pub(crate) fn forget_ends(
    store: &Store,
    nodes: &NodeRef,
    ops: &[Op],
    first: usize,
    records: &RecordRegion,
) {
    let holder = &records.node;
    let before = names_of_ops(&ops[..first]);
    let place = records.key_of(first);
    for name in names_of_ops(&ops[first..]) {
        let counts = match noted::written_from(store, holder, &place, &name) {
            WrittenFrom::Unknown => before.contains(&name),
            WrittenFrom::Before => true,
            WrittenFrom::Both => noted::take_back_from(store, holder, nodes, &place, &name),
            WrittenFrom::Here => {
                noted::forget_writer(store, holder, &place, &name);
                false
            }
        };
        if counts {
            continue;
        }
        forget_end(store, nodes, &name);
    }
    for index in first..ops.len() {
        forget_record(store, holder, &records.key_of(index));
    }
}

/// The step *name* in *nodes* hasn't ended, and none below it.
pub(crate) fn forget_end(store: &Store, nodes: &NodeRef, name: &str) {
    if let Ok(Some(node)) = store.child(nodes, &key(name)) {
        super::pop_leaf(&node, "meta");
        forget_ends_below(store, &node);
    }
}

/// `core/resume.py::forget_ends_below`: no step below *node* has ended, and each keeps
/// only what it produced.
pub(crate) fn forget_ends_below(store: &Store, node: &NodeRef) {
    let mut nodes = vec![node.clone()];
    while let Some(node) = nodes.pop() {
        let steps: Vec<Value> = node.borrow().keys().cloned().collect();
        for step in steps {
            if matches!(step.as_str(), Some("value" | "meta")) {
                continue;
            }
            if let Ok(Some(below)) = store.child(&node, &step) {
                super::pop_leaf(&below, "meta");
                nodes.push(below);
            }
        }
    }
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
