//! `core/scope.py`'s `enter_container` and `with_own_writes`: a value's full
//! path is the names above it, from everywhere (#1095).
//!
//! Python copies the dicts on the way to a node; here each level is an overlay
//! with one entry, over what was there.

use super::live_scope::{LiveStep, chain_first_segment};
use super::loop_::{layered, layered_watermarked, single_live};
use super::{CtxChain, CtxSource, key};
use crate::{Frame, NodeRef, Slot, Store, node_from_entries};
use electricity_value::Value;
use indexmap::IndexMap;
use std::rc::Rc;

/// What the steps in the container *name* read, which starts now under *frame*
/// with the live *node*: *chain* with it at its full path. In an `if` branch or
/// a loop's body also at `prime.<name>`, as the steps after it read it, unless
/// that is the name of the outermost container around.
pub(crate) fn enter_container(
    store: &Store,
    chain: &CtxChain,
    frame: &Frame,
    name: &str,
    node: &NodeRef,
) -> CtxChain {
    let around = frame.scope_names();
    let mut chain = chain.clone();
    if frame.in_body() && around.get(1).map(String::as_str) != Some(name) {
        chain = place_node(store, chain, &["prime".to_string(), name.to_string()], node);
    }
    let mut path = around.to_vec();
    path.push(name.to_string());
    place_node(store, chain, &path, node)
}

/// [`with_own_writes`] on the overlay after a step, which has the *local*
/// writes at `prime.<name>` anyway.
pub(crate) fn after_a_step(
    store: &Store,
    overlay: NodeRef,
    frame: &Frame,
    write_node: &NodeRef,
    local: &IndexMap<Value, Slot>,
) -> NodeRef {
    if frame.scope_names().len() < 2 {
        return overlay;
    }
    with_own_writes(store, overlay, frame, write_node, local)
}

/// *base* with the *local* writes also at the full
/// path of *write_node*, the container that they are in, if that isn't there
/// anyway. An unnamed `if` or loop writes into the container around it, and in
/// a branch of a tree nobody sees that one before the tree is done.
pub(crate) fn with_own_writes(
    store: &Store,
    base: NodeRef,
    frame: &Frame,
    write_node: &NodeRef,
    local: &IndexMap<Value, Slot>,
) -> NodeRef {
    let names = frame.scope_names();
    if local.is_empty() || names.is_empty() {
        return base;
    }
    let mut there = Some(Slot::Node(Rc::clone(&base)));
    for name in names {
        there = there
            .and_then(as_node)
            .and_then(|outer| store.peek(&outer, &key(name)));
    }
    if matches!(&there, Some(Slot::Node(node)) if Rc::ptr_eq(node, write_node)) {
        return base;
    }
    let node = layered_watermarked(local.clone(), there.and_then(as_node));
    place_over(store, &base, names, &node).unwrap_or(base)
}

/// *base* with *node* at the path *names*, or `None` if it is there already.
pub(crate) fn place_over(
    store: &Store,
    base: &NodeRef,
    names: &[String],
    node: &NodeRef,
) -> Option<NodeRef> {
    placed(store, Some(Slot::Node(Rc::clone(base))), names, node)
}

fn place_node(store: &Store, mut chain: CtxChain, names: &[String], node: &NodeRef) -> CtxChain {
    if let Some(base) = single_live(&chain) {
        return match place_over(store, base, names, node) {
            Some(top) => vec![CtxSource::Live(top)],
            None => chain,
        };
    }
    let Some((head, rest)) = names.split_first() else {
        return chain;
    };
    let around = chain_first_segment(&chain, store, head).map(|step| match step {
        LiveStep::Node(node) => Slot::Node(node),
        LiveStep::Value(value) => Slot::Value(value),
    });
    if let Some(inner) = placed(store, around, rest, node) {
        let top = IndexMap::from([(key(head), Slot::Node(inner))]);
        chain.push(CtxSource::Live(node_from_entries(top)));
    }
    chain
}

/// What stands *around* the path, with *node* at the end of it.
fn placed(
    store: &Store,
    around: Option<Slot>,
    names: &[String],
    node: &NodeRef,
) -> Option<NodeRef> {
    let Some((head, rest)) = names.split_first() else {
        let there = matches!(&around, Some(Slot::Node(n)) if Rc::ptr_eq(n, node));
        return (!there).then(|| Rc::clone(node));
    };
    let outer = around.and_then(as_node);
    let next = outer.as_ref().and_then(|o| store.peek(o, &key(head)));
    let inner = placed(store, next, rest, node)?;
    let entries = IndexMap::from([(key(head), Slot::Node(inner))]);
    Some(layered(entries, outer))
}

/// *slot* as a node to look in, if it is a dict.
fn as_node(slot: Slot) -> Option<NodeRef> {
    match slot {
        Slot::Node(node) => Some(node),
        Slot::Value(Value::Dict(ref map)) => Some(node_from_entries(
            map.iter()
                .map(|(k, v)| (k.clone(), Slot::Value(v.clone())))
                .collect(),
        )),
        Slot::Value(_) => None,
    }
}
