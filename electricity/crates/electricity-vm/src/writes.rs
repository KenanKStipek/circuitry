//! Which step wrote a node (#1106), ported from `core/resume.py`'s own half of it.
//!
//! In a group that can write a node more than once ([`written_again`]), `meta.writes`
//! has an entry for each step that began: `by` is its place, `n` the order in the
//! group, and `before` what was there, as far as a run that starts from a step needs
//! it. `exec::noted` writes it in a run, and [`crate::rewind`] reads it. Here is what
//! both know about its form.

use crate::exec::dynamic::{names_of_ops, region_ops};
use electricity_bytecode::{LoopFlow, LoopSpec, NodeKind, Op, Region};
use electricity_value::{Dict, IntValue, Value};
use std::collections::BTreeSet;

const MAX_N: i64 = 1 << 53;

fn key(name: &str) -> Value {
    Value::Str(name.to_string())
}

fn get<'a>(dict: &'a Dict, name: &str) -> Option<&'a Value> {
    dict.get(&key(name))
}

/// Whether the passes of the loop *op* run at the same time. Without a name, they also
/// write the same nodes.
pub(crate) fn is_parallel(op: &Op) -> bool {
    let NodeKind::Control(Region::Loop { spec, flow, .. }) = &op.kind else {
        return false;
    };
    *flow == LoopFlow::Tree && matches!(spec, LoopSpec::Each { .. })
}

/// `core/resume.py::written_again`: the names in this group whose node can be written
/// more than once.
pub(crate) fn written_again(effects: &[Op], cleanup: &[Op]) -> BTreeSet<String> {
    let mut seen = BTreeSet::new();
    let mut again = BTreeSet::new();
    for op in effects.iter().chain(cleanup) {
        let names = names_of_ops(std::slice::from_ref(op));
        again.extend(names.intersection(&seen).cloned());
        if op.name.is_none() {
            match &op.kind {
                NodeKind::Control(Region::Loop { .. }) => again.extend(names.iter().cloned()),
                NodeKind::Control(Region::If { then_, else_, .. }) => {
                    again.extend(written_again(region_ops(then_), &[]));
                    let else_ops = else_.as_deref().map_or(&[][..], region_ops);
                    again.extend(written_again(else_ops, &[]));
                }
                _ => {}
            }
        }
        seen.extend(names);
    }
    again
}

/// `core/resume.py::_places`: each place where a named step of *effects* can stand in
/// `by`, with its name.
fn places(effects: &[Op], prefix: &str, found: &mut BTreeSet<(String, String)>) {
    for (index, op) in effects.iter().enumerate() {
        let place = format!("{prefix}{index}");
        if let Some(name) = &op.name {
            found.insert((name.clone(), place));
            continue;
        }
        match &op.kind {
            NodeKind::Control(Region::If { then_, else_, .. }) => {
                places(region_ops(then_), &format!("{place}.then."), found);
                if let Some(else_) = else_ {
                    places(region_ops(else_), &format!("{place}.else."), found);
                }
            }
            NodeKind::Control(Region::Loop { body, .. }) if is_parallel(op) => {
                let names = names_of_ops(region_ops(body)).into_iter();
                found.extend(names.map(|name| (name, place.clone())));
            }
            NodeKind::Control(Region::Loop { body, .. }) => {
                places(region_ops(body), &format!("{place}.body."), found);
            }
            _ => {}
        }
    }
}

/// `core/resume.py::has_writes_for`: whether *writes* is about these effects.
pub(crate) fn fits(writes: &Dict, effects: &[Op], cleanup: &[Op], prefix: &str) -> bool {
    if written_again(effects, cleanup).is_empty() {
        return false;
    }
    let mut there = BTreeSet::new();
    places(effects, prefix, &mut there);
    let cleanup = names_of_ops(cleanup).into_iter();
    there.extend(cleanup.map(|name| (name, "finally".to_string())));
    writes.iter().all(|(name, entry)| {
        let (Some(name), Some(entry)) = (name.as_str(), entry.as_dict()) else {
            return false;
        };
        let head = of_pass(name);
        std::iter::once(entry)
            .chain(before(entry).filter_map(Value::as_dict))
            .filter_map(by)
            .all(|by| {
                by.strip_prefix(head).is_some_and(|place| {
                    there.contains(&(name[head.len()..].to_string(), place.to_string()))
                })
            })
    })
}

/// `core/resume.py::_of_pass`: what the names of the list that *place* is in begin with.
/// A loop has those of each pass, since a pass has no `meta`.
fn of_pass(place: &str) -> &str {
    match place.split_once('.') {
        Some((first, _)) if is_pass(first) => &place[..=first.len()],
        _ => "",
    }
}

fn is_pass(name: &str) -> bool {
    name.strip_prefix("iter_")
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

/// The key of *name* in the list that *place* is in.
fn key_at(place: &str, name: &str) -> Value {
    Value::Str(format!("{}{name}", of_pass(place)))
}

pub(crate) fn by(entry: &Dict) -> Option<&str> {
    get(entry, "by").and_then(Value::as_str)
}

fn number(entry: &Dict, name: &str) -> i64 {
    match get(entry, name) {
        Some(Value::Int(IntValue::Small(n))) => *n,
        _ => 0,
    }
}

pub(crate) fn n(entry: &Dict) -> i64 {
    number(entry, "n")
}

fn before(entry: &Dict) -> impl Iterator<Item = &Value> {
    match get(entry, "before") {
        Some(Value::List(versions)) => versions.as_slice(),
        _ => &[],
    }
    .iter()
}

/// What the step of *entry* wrote over.
pub(crate) enum NodeBefore<'a> {
    Node(&'a Dict),
    Nothing,
    /// A later step had written over it, and has been taken back since.
    Gone,
}

pub(crate) fn node_before(entry: &Dict) -> NodeBefore<'_> {
    if get(entry, "before").is_none() {
        return NodeBefore::Nothing;
    }
    match before(entry).next().and_then(Value::as_dict) {
        Some(version) if number(version, "to") == n(entry) => get(version, "node")
            .and_then(Value::as_dict)
            .map_or(NodeBefore::Nothing, NodeBefore::Node),
        _ => NodeBefore::Gone,
    }
}

/// `core/resume.py::last_write`: who wrote *name* last in the list that *place* is in.
pub(crate) fn last_write<'a>(writes: &'a Dict, place: &str, name: &str) -> Option<&'a Dict> {
    writes.get(&key_at(place, name)).and_then(Value::as_dict)
}

/// `core/resume.py::writes_of`: the names in the list that *place* is in.
pub(crate) fn names_at(writes: &Dict, place: &str) -> BTreeSet<String> {
    let head = of_pass(place);
    writes
        .keys()
        .filter_map(|name| name.as_str()?.strip_prefix(head))
        .map(str::to_string)
        .collect()
}

/// `core/resume.py::forget_unnamed_records` for *pass*, with its dot.
pub(crate) fn forget_pass(writes: &mut Dict, pass: &str) {
    writes.retain(|name, _| name.as_str().is_none_or(|name| !name.starts_with(pass)));
}

/// `core/resume.py::own_node`: what the effect *name* at *place* left. *in_branch* of a
/// tree, what another branch wrote over it says nothing: they run at the same time.
pub(crate) enum Own<'a> {
    /// The run hasn't got to it.
    Nothing,
    /// The node that is there.
    There,
    Before(&'a Dict),
    /// A later step wrote over it, so it had ended.
    WrittenOver,
}

pub(crate) fn own<'a>(writes: &'a Dict, place: &str, name: &str, in_branch: bool) -> Own<'a> {
    let Some((entry, writer)) = last_write(writes, place, name).and_then(|e| Some((e, by(e)?)))
    else {
        return Own::Nothing;
    };
    if writer == place {
        return Own::There;
    }
    let is_apart = in_branch && part_of(writer) != part_of(place);
    if !is_apart && place_order(writer) < place_order(place) {
        return Own::Nothing;
    }
    let unknown = match is_apart {
        true => Own::Nothing,
        false => Own::WrittenOver,
    };
    before(entry)
        .filter_map(Value::as_dict)
        .filter(|version| by(version) == Some(place))
        .find_map(|version| get(version, "node")?.as_dict())
        .map_or(unknown, Own::Before)
}

/// `core/resume.py::started_at`: the `n` that a run goes back to which starts from the
/// step of *entry*. The passes of a `flow: tree` loop without a name start again
/// together, so for a step in one it is where the loop began. (*loop_n*: the `n` of the
/// record at a place, or 0.)
pub(crate) fn started_at(entry: &Dict, loop_n: &dyn Fn(&str) -> i64) -> i64 {
    let n = n(entry);
    let began = by(entry).map_or(0, loop_n);
    if 0 < began && began < n { began } else { n }
}

/// `core/resume.py::next_number`: that of the next step that begins in the list that
/// *place* is in.
pub(crate) fn next_number(writes: &Dict, noted: &BTreeSet<String>, place: &str) -> i64 {
    let entries = noted
        .iter()
        .filter_map(|name| last_write(writes, place, name));
    1 + entries.map(n).max().unwrap_or(0)
}

/// `core/resume.py::note_writer`, without what goes on: the effect *name* at *place*
/// begins, and finds *there*. *noted* are the names of the group. *in_branch* of a tree, it
/// keeps what other branches wrote, for [`sort_writers`].
pub(crate) fn note(
    writes: &mut Dict,
    noted: &BTreeSet<String>,
    place: &str,
    name: &str,
    there: Option<Value>,
    in_branch: bool,
    loop_n: &dyn Fn(&str) -> i64,
) {
    let now = next_number(writes, noted, place);
    let of_others = noted.iter().filter(|other| *other != name);
    let mut begun: Vec<i64> = of_others
        .filter_map(|other| last_write(writes, place, other))
        .map(|entry| started_at(entry, loop_n))
        .collect();
    let last = match writes.get_mut(&key_at(place, name)) {
        Some(Value::Dict(entry)) => Some(std::mem::take(entry)),
        _ => None,
    };
    let last_n = last.as_ref().map_or(0, n);
    if let (Some(last), "finally") = (&last, place) {
        begun.push(started_at(last, loop_n)); // A run can still start from the step before it.
    }
    let mut entry = Dict::from([(key("by"), key(place)), (key("n"), Value::from(now))]);
    begun.push(started_at(&entry, loop_n));
    if last.is_some() || there.is_some() {
        let version = |by: Value, n: i64, to: i64| {
            Dict::from([
                (key("by"), by),
                (key("n"), Value::from(n)),
                (key("to"), Value::from(to)),
            ])
        };
        let writer = last.as_ref().and_then(by).map_or(Value::None, key);
        let mut newest = version(writer, last_n, now);
        newest.extend(there.map(|node| (key("node"), node)));
        let mut versions = vec![Value::Dict(newest)];
        if let Some(mut last) = last {
            match last.get_mut(&key("before")) {
                Some(Value::List(before)) => versions.append(before),
                _ => versions.push(Value::Dict(version(Value::None, 0, last_n))),
            }
        }
        versions.retain(|version| {
            let version = version.as_dict().expect("a version is a dict");
            let seen = n(version)..number(version, "to");
            begun.iter().any(|start| seen.contains(&(start - 1))) || in_branch && is_beside(version)
        });
        entry.insert(key("before"), Value::List(versions));
    }
    writes.insert(key_at(place, name), Value::Dict(entry));
}

/// `core/resume.py::place_order`: for comparing two places of one group.
pub(crate) fn place_order(place: &str) -> Vec<u64> {
    if place == "finally" {
        return vec![u64::MAX];
    }
    place
        .split('.')
        .filter_map(|part| part.parse().ok())
        .collect()
}

/// `core/resume.py::_part_of`: the number of the branch or pass that *place* is in.
pub(crate) fn part_of(place: &str) -> u64 {
    let first = place.split_once('.').map_or(place, |(first, _)| first);
    let number = first.strip_prefix("iter_").unwrap_or(first);
    number.parse().unwrap_or(u64::MAX)
}

/// `core/resume.py::_is_beside`: whether *version* is of a branch that ran at the same time.
/// What was there before the branches began has a `node`, or was nobody's, or is of a
/// `finally:`.
fn is_beside(version: &Dict) -> bool {
    get(version, "node").is_none() && by(version).is_some_and(|by| by != "finally")
}

/// `core/resume.py::sort_writers`: of the branches that wrote one name at the same time,
/// the last one in the document is noted as its last writer. The merge keeps the node of
/// that one.
pub(crate) fn sort_writers(writes: &mut Dict) {
    for entry in writes.values_mut().filter_map(Value::as_dict_mut) {
        let earlier = before(entry).filter_map(Value::as_dict);
        let mut places: Vec<String> = std::iter::once(&*entry)
            .chain(earlier.take_while(|version| is_beside(version)))
            .filter_map(by)
            .map(str::to_string)
            .collect();
        places.sort_by_key(|place| std::cmp::Reverse(part_of(place)));
        let mut places = places.into_iter().map(Value::Str);
        if let (Some(by), Some(place)) = (entry.get_mut(&key("by")), places.next()) {
            *by = place;
        }
        if let Some(Value::List(versions)) = entry.get_mut(&key("before")) {
            let versions = versions.iter_mut().filter_map(Value::as_dict_mut);
            for (version, place) in versions.zip(places) {
                version.insert(key("by"), place);
            }
        }
    }
}

/// Which steps of a list wrote a node: those before some place in it, or those from there
/// on.
pub(crate) enum WrittenFrom {
    /// `meta.writes` doesn't tell.
    Unknown,
    /// The last one was one before it.
    Before,
    /// The last one was one from there on, and one before it wrote it earlier.
    Both,
    Here,
}

/// Whether *by* is *place* or comes after it. What is in another branch of a tree
/// (*in_branch*) doesn't: it runs at the same time.
pub(crate) fn is_from(by: &str, place: &str, in_branch: bool) -> bool {
    place_order(by) >= place_order(place) && (!in_branch || part_of(by) == part_of(place))
}

/// Who wrote *name*, seen from *place*, which can be *in_branch* of a tree.
pub(crate) fn written_from(writes: &Dict, place: &str, name: &str, in_branch: bool) -> WrittenFrom {
    let Some(entry) = last_write(writes, place, name) else {
        return WrittenFrom::Unknown;
    };
    let is_before = |version: &Dict| by(version).map(|by| !is_from(by, place, in_branch));
    if is_before(entry) == Some(true) {
        return WrittenFrom::Before;
    }
    let mut versions = before(entry).filter_map(Value::as_dict);
    match versions.any(|version| is_before(version) == Some(true)) {
        true => WrittenFrom::Both,
        false => WrittenFrom::Here,
    }
}

/// Nobody has written *name* since the group of *place* began.
pub(crate) fn forget_writer(writes: &mut Dict, place: &str, name: &str) {
    writes.shift_remove(&key_at(place, name));
}

/// What [`take_back`] found.
pub(crate) enum TakenBack {
    /// Nothing was written later.
    Same,
    /// The node that was there, or none.
    Node(Option<Value>),
    /// It isn't known any more.
    Gone,
}

/// `core/resume.py::take_back`: undoes what was written of *name* later than some
/// moment. *begun*: the moment is when the step with this number began.
pub(crate) fn take_back(
    writes: &mut Dict,
    place: &str,
    name: &str,
    is_later: &dyn Fn(&str, i64) -> bool,
    begun: Option<i64>,
) -> TakenBack {
    let later = |version: &Dict| by(version).is_some_and(|by| is_later(by, n(version)));
    let name = key_at(place, name);
    let Some(entry) = writes.get_mut(&name).and_then(Value::as_dict_mut) else {
        return TakenBack::Same;
    };
    if !later(entry) {
        return TakenBack::Same;
    }
    let versions = match get(entry, "before") {
        Some(Value::List(versions)) => Some(versions.as_slice()),
        _ => None,
    };
    let earlier = versions.unwrap_or(&[]);
    let kept = earlier
        .iter()
        .position(|version| !version.as_dict().is_some_and(later))
        .unwrap_or(earlier.len());
    let last = earlier.get(kept).and_then(Value::as_dict);
    if let (Some(begun), Some(_)) = (begun, versions) {
        if last.is_none_or(|last| begun > number(last, "to")) {
            return TakenBack::Gone;
        }
    }
    let node = last.and_then(|last| get(last, "node")).cloned();
    let Some((last, writer)) = last.and_then(|last| Some((last, by(last)?))) else {
        writes.shift_remove(&name);
        return TakenBack::Node(node);
    };
    *entry = Dict::from([
        (key("by"), key(writer)),
        (key("n"), Value::from(n(last))),
        (key("before"), Value::List(earlier[kept + 1..].to_vec())),
    ]);
    TakenBack::Node(node)
}

/// `core/resume.py::drop_bad_writes`: removes each `meta.writes` below *node* that no
/// run has written so. A state is data that somebody can hand over. True if there was one.
pub fn drop_bad_writes(node: &mut Value) -> bool {
    let Some(node) = node.as_dict_mut() else {
        return false;
    };
    let mut dropped = false;
    if let Some(meta) = node.get_mut(&key("meta")).and_then(Value::as_dict_mut) {
        if get(meta, "writes").is_some_and(|writes| !is_writes(writes)) {
            meta.shift_remove(&key("writes"));
            dropped = true;
        }
        let writes = meta.get_mut(&key("writes")).and_then(Value::as_dict_mut);
        for entry in writes.into_iter().flat_map(|writes| writes.values_mut()) {
            let entry = entry.as_dict_mut().and_then(|e| e.get_mut(&key("before")));
            let Some(Value::List(versions)) = entry else {
                continue;
            };
            for version in versions.iter_mut().filter_map(Value::as_dict_mut) {
                if let Some(node) = version.get_mut(&key("node")) {
                    dropped |= drop_bad_writes(node);
                }
            }
        }
    }
    for (name, child) in node.iter_mut() {
        if !matches!(name.as_str(), Some("value" | "meta")) {
            dropped |= drop_bad_writes(child);
        }
    }
    dropped
}

fn is_writes(writes: &Value) -> bool {
    writes.as_dict().is_some_and(|writes| {
        writes
            .iter()
            .all(|(name, entry)| name.as_str().is_some() && is_entry(entry))
    })
}

fn is_entry(entry: &Value) -> bool {
    let Some(entry) = entry.as_dict() else {
        return false;
    };
    let versions = match get(entry, "before") {
        None => &[][..],
        Some(Value::List(versions)) => versions,
        Some(_) => return false,
    };
    let whole = |version: &Dict, name: &str| match get(version, name) {
        Some(Value::Int(IntValue::Small(n))) => Some(*n),
        _ => None,
    };
    let written =
        |version: &Dict| matches!(get(version, "by"), Some(Value::Str(by)) if is_place(by));
    let mut newer = match whole(entry, "n") {
        Some(n) if (1..MAX_N).contains(&n) && written(entry) => n,
        _ => return false,
    };
    for (i, version) in versions.iter().enumerate() {
        let Some(version) = version.as_dict() else {
            return false;
        };
        let (Some(n), Some(to)) = (whole(version, "n"), whole(version, "to")) else {
            return false;
        };
        // One from before the group began is the first.
        let first = i + 1 == versions.len() && n == 0;
        let nobody = matches!(get(version, "by"), None | Some(Value::None));
        let node = get(version, "node").is_none_or(|node| node.as_dict().is_some());
        if !(0 <= n && n < to && to <= newer && node) {
            return false;
        }
        if !(nobody && first || n > 0 && written(version)) {
            return false;
        }
        newer = n;
    }
    true
}

/// `core/resume.py::_PLACE`.
fn is_place(place: &str) -> bool {
    let is_index =
        |part: &str| (1..=9).contains(&part.len()) && part.bytes().all(|b| b.is_ascii_digit());
    if place == "finally" {
        return true;
    }
    let mut parts: Vec<&str> = place.split('.').collect();
    let is_pass = parts[0].strip_prefix("iter_").is_some_and(is_index);
    if parts.len() > 1 && (is_pass || matches!(parts[0], "then" | "else")) {
        parts.remove(0);
    }
    parts.len() % 2 == 1
        && parts.iter().enumerate().all(|(i, part)| match i % 2 {
            0 => is_index(part),
            _ => matches!(*part, "then" | "else" | "body"),
        })
}
