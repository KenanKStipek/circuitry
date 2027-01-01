//! What begins again finds what was there before it began the first time, and nothing that it
//! had left itself (#1273, #1276), ported from `core/resume.py`'s own half of it.
//!
//! `meta.writes` has what was there. A group that can write no node again has no `writes`:
//! there, `meta.created_at` says whether the run itself wrote a node ([`Frame::since`]), and
//! what was in its place before that is gone.

use super::dynamic::{names_of_ops, region_ops};
use super::ended;
use super::resume::Resume;
use super::unnamed::{self, RecordPlace, RecordRegion};
use super::{CtxChain, CtxSource, ExecOutcome, is_truthy, key, noted, pop_leaf};
use crate::writes::{is_from, is_parallel};
use crate::{Frame, NodeRef, Slot, Store};
use electricity_bytecode::{EffectPath, LeafKind, NodeKind, Op, Region};
use electricity_value::Value;
use std::collections::BTreeSet;

type IsLater<'a> = &'a dyn Fn(&str, i64) -> bool;

/// The nodes of a list of steps, and what tells about them.
pub(super) struct Nodes<'a> {
    pub(super) store: &'a Store,
    pub(super) frame: &'a Frame,
    /// Where the steps write.
    pub(super) nodes: &'a NodeRef,
    /// The node whose `meta` tells about them.
    pub(super) holder: &'a NodeRef,
    /// In a branch of a tree, which goes on with copies of its nodes: those of the group.
    around: Option<&'a NodeRef>,
}

impl<'a> Nodes<'a> {
    pub(super) fn of_group(store: &'a Store, frame: &'a Frame, node: &'a NodeRef) -> Self {
        Nodes {
            store,
            frame,
            nodes: node,
            holder: node,
            around: None,
        }
    }

    pub(super) fn of_region(
        store: &'a Store,
        frame: &'a Frame,
        nodes: &'a NodeRef,
        records: &'a RecordRegion,
    ) -> Self {
        Nodes {
            store,
            frame,
            nodes,
            holder: records.node(),
            around: records.around(),
        }
    }

    fn of_place(
        store: &'a Store,
        frame: &'a Frame,
        nodes: &'a NodeRef,
        place: &'a RecordPlace,
    ) -> Self {
        Nodes {
            store,
            frame,
            nodes,
            holder: &place.node,
            around: place.before.first(),
        }
    }

    /// `core/resume.py::_put_back`: the step *name* of *ops* hasn't begun yet.
    fn put_back(
        &self,
        place: &str,
        name: &str,
        is_later: IsLater<'_>,
        has_earlier: bool,
        ops: &[Op],
    ) {
        let (store, holder) = (self.store, self.holder);
        match noted::last_writer(store, holder, place, name) {
            None if has_earlier => return,
            None => {
                // With `writes`, what isn't in there is from before the group began.
                if !noted::has_writes(store, holder) {
                    self.take_away(name);
                }
            }
            Some((by, n)) if !is_later(&by, n) => return,
            Some(_) => {
                let is_known =
                    noted::take_back_known(store, holder, self.nodes, place, name, is_later, None);
                if !is_known {
                    noted::forget_writer(store, holder, place, name);
                    if has_earlier {
                        say_unknown(self.frame, ops, name);
                    } else {
                        self.take_away(name);
                    }
                } else if noted::last_writer(store, holder, place, name).is_some() {
                    // An earlier step has the name, too, and what it left counts.
                    self.show_around(name);
                    return;
                }
            }
        }
        unnamed::forget_end(store, self.nodes, name);
        self.show_around(name);
    }

    /// `core/resume.py::_take_away`: what the run itself has written of *name* goes, and what
    /// was there before it began stays.
    fn take_away(&self, name: &str) {
        let node = self.store.child(self.nodes, &key(name)).ok().flatten();
        if let (Some(since), Some(node)) = (self.frame.since(), node) {
            if loses_all(self.store, &node, since) {
                pop_leaf(self.nodes, name);
            }
        }
    }

    /// `core/resume.py::_show_around`.
    fn show_around(&self, name: &str) {
        let Some(around) = self.around else {
            return;
        };
        if !around.borrow().contains_key(&key(name)) {
            return;
        }
        match self.store.child(self.nodes, &key(name)) {
            Ok(Some(node)) => {
                let copy = crate::store::hydrate_slot(self.store.saved(&node));
                around.borrow_mut().insert(key(name), copy);
            }
            _ => pop_leaf(around, name),
        }
    }

    /// `core/resume.py::forget_names`: the same for all steps in *ops* that are at *place*, or
    /// in what is there: a branch of a tree or of an `if`, or a `finally:`.
    pub(super) fn forget_names<'n>(
        &self,
        names: impl IntoIterator<Item = &'n String>,
        place: &str,
        ops: &[Op],
    ) {
        for name in names {
            self.put_back(place, name, &|by, _| is_in(by, place), false, ops);
        }
    }

    /// `core/resume.py::forget_shared`: the same for *names* that several branches of a tree
    /// have.
    pub(super) fn forget_shared(&self, names: &BTreeSet<String>) {
        let (store, holder) = (self.store, self.holder);
        for name in names {
            let is_noted = noted::last_writer(store, holder, "", name).is_some();
            let has_writes = noted::has_writes(store, holder);
            if !is_noted && self.frame.since().is_some() && !has_writes {
                self.take_away(name);
            } else if !(is_noted || has_writes)
                || !noted::take_back_known(store, holder, self.nodes, "", name, &|_, _| true, None)
            {
                pop_leaf(self.nodes, name);
                noted::forget_writer(store, holder, "", name);
            }
            unnamed::forget_end(store, self.nodes, name);
        }
    }
}

/// Whether *by* is *place*, or in what is there.
fn is_in(by: &str, place: &str) -> bool {
    by.strip_prefix(place)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
}

/// `core/resume.py::_say_unknown`, of the step *name* in *ops*.
fn say_unknown(frame: &Frame, ops: &[Op], name: &str) {
    let path = path_of(ops, name).map(|op| frame.effect_path(&op.path).to_string());
    log::warn!(
        "{}: the state doesn't say what this was before the steps that begin again now, so they \
         find what they had left there themselves. If one of them reads it, run the document \
         again from its start.",
        path.unwrap_or_else(|| name.to_string())
    );
}

/// The step *name* that writes where *ops* do.
fn path_of<'a>(ops: &'a [Op], name: &str) -> Option<&'a Op> {
    ops.iter().find_map(|op| match (&op.name, &op.kind) {
        (Some(own), _) => (own == name).then_some(op),
        (None, NodeKind::Control(Region::If { then_, else_, .. })) => {
            let in_else = || path_of(region_ops(else_.as_deref()?), name);
            path_of(region_ops(then_), name).or_else(in_else)
        }
        (None, NodeKind::Control(Region::Loop { body, .. })) => path_of(region_ops(body), name),
        _ => None,
    })
}

/// `core/resume.py::forget_ends`: a resumed run has to do *ops* from the one at *first*
/// on, whatever is saved of them. What an earlier try had left of them goes. What was there
/// before the run began stays, but keeps only what it produced: the state can be saved before
/// such a step begins, and the run that goes on with it would take the step for done (#1052).
/// *nodes* and *records* are as in [`unnamed::forget_effects`], or those of an unnamed `if`.
pub(super) fn forget_ends(
    store: &Store,
    frame: &Frame,
    nodes: &NodeRef,
    ops: &[Op],
    first: usize,
    records: &RecordRegion,
) {
    let before = names_of_ops(&ops[..first]);
    let place = records.key_of(first);
    let there = Nodes::of_region(store, frame, nodes, records);
    for name in names_of_ops(&ops[first..]) {
        let has_earlier = before.contains(&name);
        there.put_back(
            &place,
            &name,
            &|by, _| is_from(by, &place),
            has_earlier,
            ops,
        );
    }
    for index in first..ops.len() {
        unnamed::forget_record(store, there.holder, &records.key_of(index));
    }
}

/// `core/resume.py::forget_pass`: the pass *name* of the loop with this *node* begins again,
/// or the loop no longer has it.
pub(super) fn forget_pass(store: &Store, frame: &Frame, node: &NodeRef, name: &str, ops: &[Op]) {
    if let Ok(Some(nodes)) = store.child(node, &key(name)) {
        let of_pass = Nodes {
            nodes: &nodes,
            ..Nodes::of_group(store, frame, node)
        };
        for step in names_of_ops(ops) {
            of_pass.put_back(&format!("{name}."), &step, &|_, _| true, false, ops);
        }
        if nodes.borrow().is_empty() {
            pop_leaf(node, name);
        }
    }
    unnamed::forget_record(store, node, name);
    noted::forget_pass(store, node, name);
}

/// `core/resume.py::_begins_again`: whether the unfinished *op* begins again as a whole: one
/// step, a loop without a name, or a reflector that has no plan to go on in. Then what it had
/// left goes, and what was there before it is there again.
pub(super) fn begins_again(
    store: &Store,
    frame: &Frame,
    parent: &NodeRef,
    op: &Op,
    place: Option<&RecordPlace>,
) -> bool {
    if let NodeKind::Leaf(leaf) = &op.kind {
        let Some(name) = &op.name else {
            return false;
        };
        let Ok(Some(node)) = store.child(parent, &key(name)) else {
            return false;
        };
        let goes_on = match leaf.as_ref() {
            LeafKind::Reflector(reflector) => {
                super::reflector::goes_on_in_a_plan(store, reflector, &node)
            }
            LeafKind::Use(_) => true,
            _ => super::tool::is_question(op),
        };
        if goes_on {
            return false;
        }
        let ops = std::slice::from_ref(op);
        match place {
            Some(place) => {
                let nodes = Nodes::of_place(store, frame, parent, place);
                nodes.put_back(&place.key, name, &|by, _| by == place.key, false, ops);
            }
            None => {
                let nodes = Nodes::of_group(store, frame, parent);
                nodes.take_away(name);
                unnamed::forget_end(store, parent, name);
            }
        }
        return true;
    }
    let NodeKind::Control(Region::Loop { body, .. }) = &op.kind else {
        return false;
    };
    let Some(place) = place.filter(|_| op.name.is_none()) else {
        return false;
    };
    // It had begun, also if its steps have changed since (`--force`).
    let Some(record) = unnamed::saved_record_of_kind(store, place, op) else {
        return true;
    };
    let steps = region_ops(body);
    if noted::has_writes(store, &place.node) {
        let field = if is_parallel(op) { "n" } else { noted::FIRST_N };
        let first = noted::number_in(store, &record, field).filter(|first| *first > 0);
        let is_later = |by: &str, n: i64| match first {
            Some(first) => n >= first,
            None => is_in(by, &place.key),
        };
        let nodes = Nodes::of_place(store, frame, parent, place);
        for name in names_of_ops(steps) {
            let is_known = noted::take_back_known(
                store,
                nodes.holder,
                parent,
                &place.key,
                &name,
                &is_later,
                first,
            );
            if !is_known {
                say_unknown(frame, steps, &name);
            }
            nodes.show_around(&name);
        }
    } else {
        for name in names_of_ops(steps) {
            let node = store.child(parent, &key(&name)).ok().flatten();
            if node.is_some_and(|node| node.borrow().contains_key(&key("meta"))) {
                say_unknown(frame, steps, &name);
            }
        }
    }
    unnamed::forget_record(store, &place.node, &place.key);
    true
}

/// `core/resume.py::_loses_all`: whether nothing is left of *node* without what was written
/// *since* then.
fn loses_all(store: &Store, node: &NodeRef, since: &str) -> bool {
    let child = |node: &NodeRef, name: &str| store.child(node, &key(name)).ok().flatten();
    let meta = child(node, "meta");
    let has = |field: &str| {
        let meta = meta.as_ref();
        meta.is_some_and(|meta| meta.borrow().contains_key(&key(field)))
    };
    let is_edited = meta.as_ref().is_some_and(|meta| {
        matches!(store.peek(meta, &key("edited")), Some(Slot::Value(value)) if is_truthy(Some(&value)))
    });
    // A value that `--set` gave is nothing that the run has written.
    let mut is_own = !is_edited && meta.as_ref().is_some_and(|m| is_since(store, m, since));
    let plans = meta
        .as_ref()
        .and_then(|meta| match store.peek(meta, &key("iterations")) {
            Some(Slot::Value(Value::List(ref plans))) => Some(plans.clone()),
            _ => None,
        });
    if let (Some(mut plans), Some(meta)) = (plans, &meta) {
        // A reflector has no `created_at`.
        is_own = has_planned(store, node, since);
        if is_own {
            let is_first = |plan: &Value| {
                let i = plan.as_dict().and_then(|plan| plan.get(&key("i")));
                i == Some(&Value::from(0))
            };
            plans.truncate(plans.iter().rposition(is_first).unwrap_or(0));
            is_own = plans.is_empty();
            store.set_leaf(meta, key("iterations"), Value::List(plans));
        }
    }
    let last = child(node, "last");
    let has_last = || {
        let is_it = |pass: NodeRef| {
            last.as_ref()
                .is_some_and(|last| std::rc::Rc::ptr_eq(last, &pass))
        };
        passes_in(node)
            .iter()
            .any(|name| child(node, name).is_some_and(is_it))
    };
    let is_alias = has_last();
    for name in steps_in(node) {
        if name == "last" && is_alias {
            continue;
        }
        if child(node, &name).is_some_and(|below| loses_all(store, &below, since)) {
            pop_leaf(node, &name);
        }
    }
    if is_alias && !has_last() {
        pop_leaf(node, "last");
    }
    if is_own {
        if has("min_iterations") {
            pop_leaf(node, "collected"); // Of a loop.
        }
        pop_leaf(node, "value");
        pop_leaf(node, "meta");
    }
    node.borrow().is_empty()
}

fn is_since(store: &Store, meta: &NodeRef, since: &str) -> bool {
    // Both engines write this in UTC, so that their order is the one of the texts.
    matches!(store.peek(meta, &key("created_at")), Some(Slot::Value(Value::Str(ref at))) if at.as_str() >= since)
}

/// `core/resume.py::_has_planned`: whether the reflector with this *node* has made a plan
/// *since* then.
fn has_planned(store: &Store, node: &NodeRef, since: &str) -> bool {
    let child = |node: &NodeRef, name: &str| store.child(node, &key(name)).ok().flatten();
    let own_meta = |node: &NodeRef| child(node, "meta").filter(|meta| is_since(store, meta, since));
    steps_in(node).iter().any(|name| {
        let Some(below) = child(node, name) else {
            return false;
        };
        let has_ended = own_meta(&below)
            .and_then(|meta| store.peek(&meta, &key("completed_at")))
            .is_some_and(|at| matches!(at, Slot::Value(at) if is_truthy(Some(&at))));
        let is_own =
            |plan: &String| child(&below, plan).is_some_and(|plan| own_meta(&plan).is_some());
        has_ended || passes_in(&below).iter().any(is_own)
    })
}

/// `core/resume.py::_steps_of`.
fn steps_in(node: &NodeRef) -> Vec<String> {
    let node = node.borrow();
    let names = node.keys().filter_map(Value::as_str);
    names
        .filter(|name| !matches!(*name, "value" | "meta"))
        .map(str::to_string)
        .collect()
}

fn passes_in(node: &NodeRef) -> Vec<String> {
    let mut names = steps_in(node);
    names.retain(|name| crate::rewind::pass_number(name).is_some());
    names
}

/// `core/resume.py::forget_what_runs_again`: a run that was told *resume* goes on in *ops*. What
/// an earlier try had left of those that run again goes before the first one of them begins. In
/// a branch or a pass, a step finds copies of what is there now, and an `if` without a name in
/// there hands them on. From the one at *first* on, all of them run again.
pub(super) fn forget_what_runs_again(
    store: &Store,
    frame: &Frame,
    nodes: &NodeRef,
    ops: &[Op],
    records: &RecordRegion,
    resume: &Resume,
    first: Option<usize>,
) {
    for (index, op) in ops.iter().enumerate() {
        if first == Some(index) {
            forget_ends(store, frame, nodes, ops, index, records);
            return;
        }
        let is_report =
            matches!(&op.kind, NodeKind::Leaf(leaf) if matches!(**leaf, LeafKind::Report(_)));
        if !op.enabled || is_report {
            continue; // Neither makes what comes after it run again.
        }
        let place = records.place(index);
        let meta = match &op.name {
            None => unnamed::saved_record(store, &place, op),
            Some(name) => match noted::saved_step(store, nodes, name, Some(&place)) {
                noted::SavedStep::Nothing => None,
                noted::SavedStep::WrittenOver => continue,
                noted::SavedStep::Node(node) => store.child(&node, &key("meta")).ok().flatten(),
            },
        };
        match meta.and_then(|meta| ended::outcome(store, op, &meta, resume)) {
            Some(ExecOutcome::HadFailed(_)) => return, // Nothing after it runs.
            Some(_) => continue,
            None => {}
        }
        forget_ends(store, frame, nodes, ops, index + 1, records);
        begins_again(store, frame, nodes, op, Some(&place));
        forget_what_runs_again_in(store, frame, nodes, op, &place, resume);
        return;
    }
}

/// `core/resume.py::forget_what_runs_again_in`: the same in the branch that *op* at *place* had
/// taken, if that is an `if` without a name. Whether it is taken again is still to be asked: if
/// not, all of it goes.
pub(super) fn forget_what_runs_again_in(
    store: &Store,
    frame: &Frame,
    nodes: &NodeRef,
    op: &Op,
    place: &RecordPlace,
    resume: &Resume,
) {
    let (None, NodeKind::Control(Region::If { then_, else_, .. })) = (&op.name, &op.kind) else {
        return;
    };
    let Some(record) = unnamed::saved_record(store, place, op) else {
        return;
    };
    let branch = match store.peek(&record, &key("branch")) {
        Some(Slot::Value(Value::Str(ref branch))) => branch.clone(),
        _ => return,
    };
    let ops = match branch.as_str() {
        "then" => region_ops(then_),
        "else" => else_.as_deref().map_or(&[][..], region_ops),
        _ => return,
    };
    let next = noted::number_in(store, &record, "next").and_then(|next| usize::try_from(next).ok());
    let records = place.region(&branch);
    forget_what_runs_again(store, frame, nodes, ops, &records, resume, next);
}

/// The two branches of an `if` whose question is asked again: where it stands, and what an
/// earlier try had left in there.
pub(super) struct Branches<'a> {
    pub(super) store: &'a Store,
    pub(super) frame: &'a Frame,
    /// That of the container that they write into.
    pub(super) path: &'a EffectPath,
    /// Where their steps write.
    pub(super) nodes: &'a NodeRef,
    /// The record place of each, with its steps.
    pub(super) parts: Vec<(RecordRegion, &'a [Op])>,
}

impl Branches<'_> {
    /// What is there now of their steps, by name.
    fn left(&self) -> Vec<(String, Value)> {
        let names: BTreeSet<String> = self
            .parts
            .iter()
            .flat_map(|(_, ops)| names_of_ops(ops))
            .collect();
        let node = |name: String| {
            let node = self.store.child(self.nodes, &key(&name)).ok()??;
            Some((name, self.store.snapshot(&node)))
        };
        names.into_iter().filter_map(node).collect()
    }

    /// `core/conditional.py::ConditionalRuntime._forget_branches`: what an earlier try had left
    /// in them goes. Gives *chain* for the branch that begins, which finds copies of it.
    pub(super) fn forget(&self, chain: &CtxChain) -> CtxChain {
        let left = self.left();
        for (records, ops) in &self.parts {
            forget_ends(self.store, self.frame, self.nodes, ops, 0, records);
        }
        self.with_others(chain, left, self.nodes)
    }

    /// `core/conditional.py::ConditionalRuntime._without_its_own`: *chain* without what an
    /// earlier try had left in them: the question is asked again, and finds what it found then.
    /// The nodes stay where they are, since the branch may go on with them, or the run may be
    /// killed before there is an answer.
    pub(super) fn left_out_of(&self, chain: &CtxChain) -> CtxChain {
        let Some((first, _)) = self.parts.first() else {
            return chain.clone();
        };
        let left = self.left();
        let has_writes = noted::has_writes(self.store, first.node());
        if left.is_empty() || !(has_writes || self.frame.since().is_some()) {
            return chain.clone();
        }
        let before = crate::store::new_node();
        for (name, _) in &left {
            if let Ok(Some(node)) = self.store.child(self.nodes, &key(name)) {
                let copy = crate::store::hydrate_slot(self.store.saved(&node));
                before.borrow_mut().insert(key(name), copy);
            }
        }
        let holder = noted::copy_of_writes(self.store, first.node());
        for (records, ops) in &self.parts {
            let there = Nodes {
                store: self.store,
                frame: self.frame,
                nodes: &before,
                holder: &holder,
                around: None,
            };
            let place = records.key_of(0);
            for name in names_of_ops(ops) {
                there.put_back(&place, &name, &|by, _| is_from(by, &place), false, ops);
            }
        }
        self.with_others(chain, left, &before)
    }

    /// `core/scope.py::with_other_nodes`: *chain* with the nodes that are in *now* where it has
    /// those that were *left*. A step finds a node at several paths.
    fn with_others(&self, chain: &CtxChain, left: Vec<(String, Value)>, now: &NodeRef) -> CtxChain {
        let others: Vec<(Value, Value, Option<Value>)> = left
            .into_iter()
            .map(|(name, there)| {
                let new = self.store.child(now, &key(&name)).ok().flatten();
                (key(&name), there, new.map(|new| self.store.snapshot(&new)))
            })
            .filter(|(_, there, new)| new.as_ref() != Some(there))
            .collect();
        if others.is_empty() {
            return chain.clone();
        }
        let path = self.path.to_string();
        let mut names: BTreeSet<String> = path.split('.').map(str::to_string).collect();
        names.insert("prime".to_string());
        let mut ctx = super::live_ctx(chain, self.store);
        match replace_nodes(&mut ctx, &names, &others) {
            true => vec![CtxSource::Frozen(ctx)],
            false => chain.clone(),
        }
    }
}

/// Whether *ctx* had one of the nodes that *others* names, each with what takes its place.
fn replace_nodes(
    ctx: &mut Value,
    names: &BTreeSet<String>,
    others: &[(Value, Value, Option<Value>)],
) -> bool {
    let Some(ctx) = ctx.as_dict_mut() else {
        return false;
    };
    let mut changed = false;
    for name in names.iter().map(|name| key(name)) {
        if others.iter().all(|(other, ..)| *other != name) {
            if let Some(inner) = ctx.get_mut(&name) {
                changed |= replace_nodes(inner, names, others);
            }
        }
    }
    for (name, there, new) in others {
        if ctx.get(name) != Some(there) {
            continue;
        }
        changed = true;
        match new {
            Some(new) => {
                ctx.insert(name.clone(), new.clone());
            }
            None => {
                ctx.shift_remove(name);
            }
        }
    }
    changed
}
