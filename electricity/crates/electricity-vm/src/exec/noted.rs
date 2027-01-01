//! `meta.writes` while a run goes on (#1106): [`crate::writes`] says what is in it.
//!
//! It is one plain value in the `meta` of a group's node, so that a step's entry is
//! replaced in place and nothing in it is ever a live node.

use super::dynamic::names_of_ops;
use super::key;
use super::resume::Resume;
use super::unnamed::RecordPlace;
use crate::store::hydrate_slot;
use crate::writes::{self, Own, TakenBack};
use crate::{NodeRef, Slot, Store};
use electricity_bytecode::{LeafKind, NodeKind, Op, ResumeMode};
use electricity_value::{Dict, IntValue, Value};
use std::collections::BTreeSet;
use std::rc::Rc;

/// The names that a group's `meta.writes` tells about (`core/store/store.py::Store.noted`).
pub(crate) type Noted = Rc<BTreeSet<String>>;

/// *with* the `meta.writes` of *node*, if it has one.
fn with_writes<T>(store: &Store, node: &NodeRef, with: impl FnOnce(&mut Dict) -> T) -> Option<T> {
    let meta = store.child(node, &key("meta")).ok()??;
    let mut meta = meta.borrow_mut();
    let slot = meta.get_mut(&key("writes"))?;
    if let Slot::Node(loaded) = slot {
        let loaded = store.saved(loaded);
        *slot = Slot::Value(loaded);
    }
    match slot {
        Slot::Value(Value::Dict(writes)) => Some(with(writes)),
        _ => None,
    }
}

/// The `n` of the record that *node* has at a place, or 0.
fn loop_n(store: &Store, node: &NodeRef) -> impl Fn(&str) -> i64 {
    let child = |node: &NodeRef, name: &str| store.child(node, &key(name)).ok().flatten();
    let records = child(node, "meta").and_then(|meta| child(&meta, "unnamed"));
    move |place| {
        let record = records.as_ref().and_then(|records| child(records, place));
        match record.and_then(|record| store.peek(&record, &key("n"))) {
            Some(Slot::Value(Value::Int(IntValue::Small(n)))) => n,
            _ => 0,
        }
    }
}

/// `core/resume.py::FIRST_N`: in the record of a loop without a name whose passes run in turn,
/// until it has ended without an error, the number of the first step of its first pass.
pub(crate) const FIRST_N: &str = "first_n";

/// The records in *node* of what has no name, with their places.
fn records_of(store: &Store, node: &NodeRef) -> Vec<(String, NodeRef)> {
    let child = |node: &NodeRef, name: &str| store.child(node, &key(name)).ok().flatten();
    let Some(records) = child(node, "meta").and_then(|meta| child(&meta, "unnamed")) else {
        return Vec::new();
    };
    let places: Vec<Value> = records.borrow().keys().cloned().collect();
    let record = |place: Value| {
        let record = child(&records, place.as_str()?)?;
        Some((place.as_str()?.to_string(), record))
    };
    places.into_iter().filter_map(record).collect()
}

/// The number that a *record* has in *field*.
pub(crate) fn number_in(store: &Store, record: &NodeRef, field: &str) -> Option<i64> {
    match store.peek(record, &key(field)) {
        Some(Slot::Value(Value::Int(IntValue::Small(n)))) => Some(n),
        _ => None,
    }
}

/// `core/resume.py::_first_of_open_loops`: in the list whose names begin with *head*.
fn first_of_open_loops(store: &Store, node: &NodeRef, head: &str) -> Vec<i64> {
    let records = records_of(store, node).into_iter();
    records
        .filter(|(place, _)| writes::of_pass(place) == head)
        .filter_map(|(_, record)| number_in(store, &record, FIRST_N))
        .collect()
}

/// `core/resume.py::end_loop`: the loop without a name at *place* has ended without an error:
/// what was only kept for it goes.
pub(crate) fn end_loop(store: &Store, place: &RecordPlace, record: &NodeRef) {
    if record.borrow_mut().shift_remove(&key(FIRST_N)).is_none() {
        return;
    }
    let head = writes::of_pass(&place.key);
    let loops = first_of_open_loops(store, &place.node, head);
    with_writes(store, &place.node, |writes| {
        writes::end_loop(writes, head, &loops);
    });
}

/// `core/resume.py::next_number`, or None if the group doesn't note its writers.
pub(crate) fn next_number(store: &Store, place: &RecordPlace) -> Option<i64> {
    if place.noted.is_empty() {
        return None;
    }
    with_writes(store, &place.node, |writes| {
        writes::next_number(writes, &place.noted, &place.key)
    })
}

/// Sets it to an empty one, or removes it.
fn reset(store: &Store, node: &NodeRef, empty: bool) {
    let Ok(Some(meta)) = store.child(node, &key("meta")) else {
        return;
    };
    if empty {
        store.set_leaf(&meta, key("writes"), Value::Dict(Dict::new()));
    } else {
        super::pop_leaf(&meta, "writes");
    }
}

/// `core/resume.py::start_writes`: a group begins, or *goes_on* where an earlier run
/// left it.
pub(crate) fn start(
    store: &Store,
    node: &NodeRef,
    effects: &[Op],
    cleanup: &[Op],
    prefix: &str,
    goes_on: bool,
) -> Noted {
    let is_step = |name: &Value| !matches!(name.as_str(), Some("value" | "meta"));
    let begun = goes_on && node.borrow().keys().any(is_step);
    let noted = match begun {
        true => with_writes(store, node, |writes| {
            writes::fits(writes, effects, cleanup, prefix)
        })
        .unwrap_or(false),
        false => !writes::written_again(effects, cleanup).is_empty(),
    };
    if !(begun && noted) {
        reset(store, node, noted);
    }
    if !noted {
        return Noted::default();
    }
    let mut names = names_of_ops(effects);
    names.extend(names_of_ops(cleanup));
    Rc::new(names)
}

/// As if the group had just begun, if its nodes are noted.
pub(crate) fn restart(store: &Store, node: &NodeRef) {
    with_writes(store, node, Dict::clear);
}

/// `core/resume.py::forget_unnamed_records` for *pass* (`iter_2`).
pub(crate) fn forget_pass(store: &Store, node: &NodeRef, pass: &str) {
    let pass = format!("{pass}.");
    with_writes(store, node, |writes| writes::forget_pass(writes, &pass));
}

/// `core/resume.py::sort_notes`: puts what *node* has noted of its branches or passes in
/// their order. They ran at the same time, and each noted what it did when it got to it:
/// `meta.unnamed`, and `meta.writes` by the last writer.
pub(crate) fn sort(store: &Store, node: &NodeRef) {
    let child = |node: &NodeRef, name: &str| store.child(node, &key(name)).ok().flatten();
    if let Some(records) = child(node, "meta").and_then(|meta| child(&meta, "unnamed")) {
        let part = |place: &Value| writes::part_of(place.as_str().unwrap_or_default());
        records
            .borrow_mut()
            .sort_by_cached_key(|place, _| part(place));
    }
    let part = |entry: &Value| {
        entry
            .as_dict()
            .and_then(writes::by)
            .map_or(u64::MAX, writes::part_of)
    };
    with_writes(store, node, |writes| {
        writes.sort_by_cached_key(|_, entry| part(entry));
    });
}

/// What an earlier run left of a step.
pub(crate) enum SavedStep {
    Nothing,
    Node(NodeRef),
    /// `core/resume.py::WRITTEN_OVER`: it had ended, and its node isn't there.
    WrittenOver,
}

/// `core/resume.py::own_node`, of the step *name* that writes under *parent*.
pub(crate) fn saved_step(
    store: &Store,
    parent: &NodeRef,
    name: &str,
    place: Option<&RecordPlace>,
) -> SavedStep {
    let there = || match store.child(parent, &key(name)) {
        Ok(Some(node)) => SavedStep::Node(node),
        _ => SavedStep::Nothing,
    };
    let own = place.and_then(|place| {
        with_writes(store, &place.node, |writes| {
            match writes::own(writes, &place.key, name, !place.before.is_empty()) {
                Own::Nothing => Some(SavedStep::Nothing),
                Own::There => None,
                Own::WrittenOver => Some(SavedStep::WrittenOver),
                Own::Before(node) => match hydrate_slot(Value::Dict(node.clone())) {
                    Slot::Node(node) => Some(SavedStep::Node(node)),
                    Slot::Value(_) => Some(SavedStep::WrittenOver),
                },
            }
        })
    });
    own.flatten().unwrap_or_else(there)
}

/// `core/disabled.py::is_disabled_node`, of what an earlier run left of *op*, a step that
/// writes under *parent*. What a profile says of it now doesn't matter.
pub(crate) fn was_disabled(
    store: &Store,
    parent: &NodeRef,
    op: &Op,
    place: Option<&RecordPlace>,
) -> bool {
    let saved = op
        .name
        .as_deref()
        .map(|name| saved_step(store, parent, name, place));
    let Some(SavedStep::Node(node)) = saved else {
        return false;
    };
    let meta = store.child(&node, &key("meta")).ok().flatten();
    let disabled = meta.and_then(|meta| store.peek(&meta, &key("disabled")));
    matches!(disabled, Some(Slot::Value(Value::Bool(true))))
}

/// `core/resume.py::begin_step`: *op* at *place* begins, and isn't reused. Gives what it
/// is told: *resume*, or nothing if the node that is there is from another step.
pub(crate) fn begin_step(
    store: &Store,
    parent: &NodeRef,
    op: &Op,
    place: &RecordPlace,
    resume: Resume,
) -> Resume {
    let Some(name) = op
        .name
        .as_deref()
        .filter(|name| place.noted.contains(*name))
    else {
        return resume;
    };
    let is_last = with_writes(store, &place.node, |writes| {
        writes::last_write(writes, &place.key, name).and_then(writes::by) == Some(&place.key)
    });
    // The state can be saved after the step was noted, and before it has a node.
    let is_there = matches!(store.child(parent, &key(name)), Ok(Some(_)));
    if is_last != Some(true) || place.shared_since.is_some() || !is_there {
        note(store, parent, name, place);
        if is_last != Some(true) {
            if let Ok(Some(node)) = store.child(parent, &key(name)) {
                super::unnamed::forget_ends_below(store, &node);
            }
        }
        return Resume::No;
    }
    if resume == Resume::No || !can_go_on(op) {
        note(store, parent, name, place);
    }
    resume
}

/// `core/resume.py::note_writer`: the step *name* at *place* begins anew. In a pass of a
/// `flow: tree` loop without a name, only the first one of its name is noted.
pub(crate) fn note(store: &Store, parent: &NodeRef, name: &str, place: &RecordPlace) {
    if !place.noted.contains(name) {
        return;
    }
    let is_noted = |since: i64| {
        with_writes(store, &place.node, |writes| {
            let last = writes::last_write(writes, &place.key, name)?;
            Some(writes::by(last)? == place.key && writes::n(last) >= since)
        })
    };
    if place.shared_since.and_then(is_noted).flatten() == Some(true) {
        return;
    }
    let there = std::iter::once(parent)
        .chain(&place.before)
        .find_map(|nodes| store.child(nodes, &key(name)).ok().flatten())
        .map(|node| store.saved(&node));
    let loop_n = loop_n(store, &place.node);
    let loops = first_of_open_loops(store, &place.node, writes::of_pass(&place.key));
    with_writes(store, &place.node, |writes| {
        writes::note(
            writes,
            &place.noted,
            &place.key,
            name,
            there,
            &loop_n,
            &loops,
        );
    });
}

/// `core/resume.py::can_go_on`: whether a resumed run can go into *op*.
pub(crate) fn can_go_on(op: &Op) -> bool {
    match &op.kind {
        NodeKind::Control(_) => op.resume_mode != ResumeMode::Restart,
        NodeKind::Leaf(leaf) => match leaf.as_ref() {
            LeafKind::Use(use_op) => use_op.resume_mode != ResumeMode::Restart,
            LeafKind::Reflector(_) => true,
            _ => false,
        },
    }
}

/// The same for a step of a group's `finally:`, at *place*. *goes_on*: the run had been
/// in there already, and a step that was noted there isn't noted again.
pub(crate) fn note_cleanup(
    store: &Store,
    node: &NodeRef,
    name: &str,
    place: &RecordPlace,
    goes_on: bool,
) {
    let is_noted = goes_on
        && with_writes(store, node, |writes| {
            writes::last_write(writes, &place.key, name).and_then(writes::by) == Some(&place.key)
        }) == Some(true);
    if !is_noted {
        note(store, node, name, place);
    }
}

/// `core/resume.py::take_back` for what stands at *place* or after it. False if
/// `meta.writes` of *holder* has nothing about *name*, whose node is in *nodes*.
pub(crate) fn take_back_from(
    store: &Store,
    holder: &NodeRef,
    nodes: &NodeRef,
    place: &str,
    name: &str,
) -> bool {
    let taken = with_writes(store, holder, |writes| {
        writes::last_write(writes, place, name)?;
        let is_later = |by: &str, _: i64| writes::is_from(by, place);
        Some(writes::take_back(writes, place, name, &is_later, None))
    });
    match taken.flatten() {
        None => return false,
        Some(TakenBack::Same | TakenBack::Gone) => {}
        Some(TakenBack::Node(Some(node))) => {
            nodes.borrow_mut().insert(key(name), hydrate_slot(node));
        }
        Some(TakenBack::Node(None)) => super::pop_leaf(nodes, name),
    }
    true
}

/// `core/resume.py::has_writes`.
pub(crate) fn has_writes(store: &Store, node: &NodeRef) -> bool {
    with_writes(store, node, |_| ()).is_some()
}

/// `core/resume.py::_take_back_known`, for the step *name* in *nodes*. False if it isn't known
/// any more what was there. Then nothing changes.
pub(crate) fn take_back_known(
    store: &Store,
    holder: &NodeRef,
    nodes: &NodeRef,
    place: &str,
    name: &str,
    is_later: &dyn Fn(&str, i64) -> bool,
    begun: Option<i64>,
) -> bool {
    let taken = with_writes(store, holder, |writes| {
        writes::take_back_known(writes, place, name, is_later, begun)
    });
    match taken {
        Some(TakenBack::Gone) => return false,
        None | Some(TakenBack::Same) => {}
        Some(TakenBack::Node(Some(node))) => {
            nodes.borrow_mut().insert(key(name), hydrate_slot(node));
        }
        Some(TakenBack::Node(None)) => super::pop_leaf(nodes, name),
    }
    true
}

/// A copy of the `meta.writes` of *node*, in the `meta` of a node of its own.
pub(super) fn copy_of_writes(store: &Store, node: &NodeRef) -> NodeRef {
    let copy = crate::store::new_node();
    let meta = crate::store::new_node();
    if let Some(writes) = with_writes(store, node, |writes| writes.clone()) {
        store.set_leaf(&meta, key("writes"), Value::Dict(writes));
    }
    copy.borrow_mut().insert(key("meta"), Slot::Node(meta));
    copy
}

/// The place of the step that wrote *name* last, and its number, in the list that *place* is in.
pub(crate) fn last_writer(
    store: &Store,
    holder: &NodeRef,
    place: &str,
    name: &str,
) -> Option<(String, i64)> {
    with_writes(store, holder, |writes| {
        let entry = writes::last_write(writes, place, name)?;
        Some((writes::by(entry)?.to_string(), writes::n(entry)))
    })
    .flatten()
}

pub(crate) fn forget_writer(store: &Store, holder: &NodeRef, place: &str, name: &str) {
    with_writes(store, holder, |writes| {
        writes::forget_writer(writes, place, name);
    });
}
