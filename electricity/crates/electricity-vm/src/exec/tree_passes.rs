//! `core/tree_passes.py`: which passes of a named loop with `flow: tree` have finished
//! (#1221). `meta.finished_passes` has the ones that ended well, and `meta.item_digests`
//! the digest of the item of each pass that has begun. `--resume` keeps a finished pass
//! and goes on in one that has begun, if the loop still has the same item there.

use super::key;
use crate::rewind::pass_number;
use crate::store::hydrate_slot;
use crate::{NodeRef, Slot, Store};
use electricity_value::Value;
use std::collections::BTreeSet;

const FINISHED: &str = "finished_passes";
const DIGESTS: &str = "item_digests";

/// As many hex digits of the SHA-256 as tell two items of one place apart.
const DIGITS: usize = 16;

/// What is saved of the *item* of a pass: it can be long, or secret. `None` if it can't be
/// written as JSON. Then its pass isn't known again.
pub(crate) fn item_digest(item: &Value) -> Value {
    match super::use_::canonical_json_digest(item) {
        Ok(digest) => Value::from(&digest[..DIGITS]),
        Err(_) => Value::None,
    }
}

/// An older version left no such list.
pub(super) fn has_finished_passes(store: &Store, meta: &NodeRef) -> bool {
    matches!(
        store.peek(meta, &key(FINISHED)),
        Some(Slot::Value(Value::List(_)))
    )
}

/// The loop has no passes that a later run could keep, or none yet: which of the two lists in
/// its *meta* go. `progress` comes after the digests, as in a loop that is new.
pub(super) fn forget(meta: &NodeRef, finished: bool, digests: bool) {
    if finished {
        super::pop_leaf(meta, FINISHED);
    }
    if digests && meta.borrow().contains_key(&key(DIGESTS)) {
        super::pop_leaf(meta, DIGESTS);
        super::pop_leaf(meta, "progress");
    }
}

/// `core/tree_passes.py::passes_with_the_same_items`: how many passes at the beginning of a loop
/// whose passes run in turn had the item that is in *items* now. The next one hasn't begun, or
/// had another. None if the state is from an older version, which didn't note them.
pub(super) fn passes_with_the_same_items(
    store: &Store,
    meta: &NodeRef,
    items: &[Value],
) -> Option<u32> {
    let Some(Slot::Value(Value::List(ref digests))) = store.peek(meta, &key(DIGESTS)) else {
        return None;
    };
    let is_same = |(digest, item): &(&Value, &Value)| {
        digest.as_str().is_some() && **digest == item_digest(item)
    };
    Some(digests.iter().zip(items).take_while(is_same).count() as u32)
}

/// The passes with *items* have begun, or are kept, in a loop whose passes run in turn.
pub(super) fn begin_in_turn(store: &Store, meta: &NodeRef, items: &[Value]) {
    let digests = items.iter().map(item_digest).collect();
    store.set_leaf(meta, key(DIGESTS), Value::List(digests));
}

pub(super) fn next_begins(meta: &NodeRef, item: &Value) {
    if let Some(Slot::Value(Value::List(digests))) = meta.borrow_mut().get_mut(&key(DIGESTS)) {
        digests.push(item_digest(item));
    }
}

/// The passes of the loop with this *node*, one for each of *items*.
pub(super) struct TreePasses<'a> {
    store: &'a Store,
    node: &'a NodeRef,
    meta: &'a NodeRef,
    items: &'a [Value],
    /// Those that a `--resume` doesn't run, and those that it goes on in.
    pub(super) kept: BTreeSet<u32>,
    pub(super) begun: BTreeSet<u32>,
}

impl<'a> TreePasses<'a> {
    fn new(store: &'a Store, node: &'a NodeRef, meta: &'a NodeRef, items: &'a [Value]) -> Self {
        TreePasses {
            store,
            node,
            meta,
            items,
            kept: BTreeSet::new(),
            begun: BTreeSet::new(),
        }
    }

    /// All of them run.
    pub(super) fn start(
        store: &'a Store,
        node: &'a NodeRef,
        meta: &'a NodeRef,
        items: &'a [Value],
    ) -> Self {
        let passes = Self::new(store, node, meta, items);
        passes.write([], Vec::new());
        passes
    }

    /// The loop goes on where an earlier run left it. What isn't kept goes, so that a run
    /// that is killed before it gets there doesn't take it for its own.
    pub(super) fn go_on(
        store: &'a Store,
        node: &'a NodeRef,
        meta: &'a NodeRef,
        items: &'a [Value],
    ) -> Self {
        if !has_finished_passes(store, meta) {
            return Self::start(store, node, meta, items);
        }
        let mut passes = Self::new(store, node, meta, items);
        let saved = match store.peek(meta, &key(DIGESTS)) {
            Some(Slot::Value(Value::List(ref saved))) => saved.clone(),
            _ => Vec::new(),
        };
        let mut digests = Vec::new();
        for (i, (digest, item)) in saved.into_iter().zip(items).enumerate() {
            let is_there = || matches!(store.child(node, &pass_key(i as u32)), Ok(Some(_)));
            if digest.as_str().is_some() && is_there() && digest == item_digest(item) {
                digests.resize(i, Value::None);
                digests.push(digest);
                passes.begun.insert(i as u32);
            }
        }
        let finished = super::loop_::pass_numbers(store, meta, FINISHED);
        passes.kept = finished
            .into_iter()
            .filter(|i| passes.begun.remove(i))
            .collect();

        let names: Vec<Value> = node.borrow().keys().cloned().collect();
        for name in names {
            let name = name.as_str().unwrap_or_default();
            let is_gone = |i: &u32| !passes.kept.contains(i) && !passes.begun.contains(i);
            if pass_number(name).as_ref().is_some_and(is_gone) {
                super::pop_leaf(node, name);
                super::unnamed::forget_record(store, node, name);
                super::noted::forget_pass(store, node, name);
            }
        }
        for name in ["last", "collected"] {
            super::pop_leaf(node, name);
        }
        for name in ["completed_passes", "failed_passes"] {
            super::pop_leaf(meta, name);
        }
        if let Some(Slot::Value(Value::List(ref labels))) = store.peek(meta, &key("pass_labels")) {
            let to = passes.kept.last().map_or(0, |last| *last + 1);
            let labels = (0..to).zip(labels).map(|(i, label)| {
                let is_kept = passes.kept.contains(&i);
                if is_kept { label.clone() } else { Value::None }
            });
            let labels = labels.collect();
            store.set_leaf(meta, key("pass_labels"), Value::List(labels));
        }
        passes.write(passes.kept.iter().copied(), digests);
        passes
    }

    /// `--from` a step in one of them: the others in *keep* are reused, and so are the
    /// *failed* ones of them, which `on_error` had passed over.
    pub(super) fn start_from(
        store: &'a Store,
        node: &'a NodeRef,
        meta: &'a NodeRef,
        items: &'a [Value],
        keep: &[u32],
        failed: &[u32],
    ) -> Self {
        let passes = Self::new(store, node, meta, items);
        let reused: BTreeSet<u32> = keep
            .iter()
            .copied()
            .filter(|i| (*i as usize) < items.len())
            .collect();
        let mut digests = Vec::new();
        for i in &reused {
            digests.resize(*i as usize, Value::None);
            digests.push(item_digest(&items[*i as usize]));
        }
        let finished = reused.iter().copied().filter(|i| !failed.contains(i));
        passes.write(finished, digests);
        passes
    }

    fn write(&self, finished: impl IntoIterator<Item = u32>, digests: Vec<Value>) {
        let finished = finished.into_iter().map(|i| Value::from(i64::from(i)));
        let finished = Value::List(finished.collect());
        self.store.set_leaf(self.meta, key(FINISHED), finished);
        self.store
            .set_leaf(self.meta, key(DIGESTS), Value::List(digests));
    }

    /// What an earlier run left of pass *index*. A copy: the loop's own node stays as it
    /// was until its passes come together.
    pub(super) fn node_to_go_on_in(&self, index: u32) -> Option<Slot> {
        let node = self
            .store
            .child(self.node, &pass_key(index))
            .ok()
            .flatten()?;
        Some(hydrate_slot(self.store.saved(&node)))
    }

    /// Pass *index* begins. Its branch has its node already, so no state shows what stood
    /// there before the loop began as that of a pass that has begun.
    pub(super) fn begins(&self, index: u32) {
        let digest = item_digest(&self.items[index as usize]);
        self.change(DIGESTS, |digests| {
            if digests.len() <= index as usize {
                digests.resize(index as usize + 1, Value::None);
            }
            digests[index as usize] = digest;
        });
    }

    pub(super) fn has_finished(&self, index: u32) {
        let number = Value::from(i64::from(index));
        self.change(FINISHED, |finished| {
            let is_before = |other: &Value| other.as_int() < number.as_int();
            let at = finished.partition_point(is_before);
            if finished.get(at) != Some(&number) {
                finished.insert(at, number.clone());
            }
        });
    }

    fn change(&self, field: &str, change: impl FnOnce(&mut Vec<Value>)) {
        if let Some(Slot::Value(Value::List(list))) = self.meta.borrow_mut().get_mut(&key(field)) {
            change(list);
        }
    }

    /// The nodes of the passes stand in their order, as after a run in one go.
    pub(super) fn put_in_order(&self) {
        if self.kept.is_empty() && self.begun.is_empty() {
            return;
        }
        let mut node = self.node.borrow_mut();
        for i in 0..self.items.len() as u32 {
            if let Some(pass) = node.shift_remove(&pass_key(i)) {
                node.insert(pass_key(i), pass);
            }
        }
    }
}

fn pass_key(index: u32) -> Value {
    key(&format!("iter_{index}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `tests/core/test_tree_passes.py` has the same table.
    #[test]
    fn the_digest_of_an_item() {
        for (item, digest) in [
            (r#""a.txt""#, "3e85a3efed13c615"),
            ("1", "6b86b273ff34fce1"),
            ("1.0", "d0ff5974b6aa52cf"),
            ("1180591620717411303424", "acd0f1dd559f310f"),
            ("5e-324", "c46e7ca1be4c8734"),
            ("NaN", "d5b592c05dc25b50"),
            (r#""é 😀 \u007f""#, "c8a7d1fcea465d8d"),
            (
                r#"{"b": [null, true], "a": {"é": {}, "z": []}}"#,
                "41bd48232ab7aa6c",
            ),
            (
                r#"{"a": {"z": [], "é": {}}, "b": [null, true]}"#,
                "41bd48232ab7aa6c",
            ),
        ] {
            let parsed = electricity_json::loads(item).unwrap();
            assert_eq!(item_digest(&parsed), Value::from(digest), "{item}");
        }
    }
}
