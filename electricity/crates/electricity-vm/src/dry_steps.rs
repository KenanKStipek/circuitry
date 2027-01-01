//! `core/dry_steps.py`, ported: what a dry run of `cof` left in a saved state is still to
//! do (#1272). electricity never makes a dry run, but goes on with such states.

use crate::exec::is_truthy;
use crate::writes::{by, key, of_pass};
use electricity_value::{Dict, Value};
use std::collections::{BTreeMap, BTreeSet};

/// A step with one of these in its `meta` doesn't run in any run.
const NEVER_RAN: [&str; 2] = ["disabled", "edited"];
/// The lists of a loop's passes that have ended.
const PASS_LISTS: [&str; 3] = ["completed_passes", "finished_passes", "failed_passes"];

fn get<'a>(dict: &'a Dict, name: &str) -> Option<&'a Value> {
    dict.get(&key(name))
}

fn dict_in<'a>(dict: &'a mut Dict, name: &str) -> Option<&'a mut Dict> {
    dict.get_mut(&key(name)).and_then(Value::as_dict_mut)
}

/// Takes back that the steps of a dry run in *root* have ended, the node with the steps of
/// a saved state, and with them the groups, loops and `if`s around them. *last_run* is the
/// state's `runtime.last_run`: if that was a dry run, all that has ended since it began is
/// of a dry run. True if there was something.
///
/// With *takes_back*, for `--resume`, a node that several steps write is again what a real
/// run had left in it. `--from` does that itself, and needs to know what began.
pub fn forget_dry_run(root: &mut Value, last_run: &Value, takes_back: bool) -> bool {
    let since = last_run
        .as_dict()
        .filter(|last_run| get(last_run, "dry_run") == Some(&Value::Bool(true)))
        .and_then(|last_run| get(last_run, "started_at"))
        .and_then(Value::as_str)
        .filter(|since| !since.is_empty());
    DryRun { since, takes_back }.forget_in(root)
}

struct DryRun<'a> {
    since: Option<&'a str>,
    takes_back: bool,
}

impl DryRun<'_> {
    fn ended_in_it(&self, record: &Dict) -> bool {
        if get(record, "dry_run") == Some(&Value::Bool(true)) {
            return true;
        }
        let ended = get(record, "completed_at").and_then(Value::as_str);
        // Both engines write these in UTC, so that their order is the one of the texts.
        self.since
            .is_some_and(|since| ended.is_some_and(|ended| ended >= since))
    }

    /// Whether something in *node* was only a dry run.
    fn forget_in(&self, node: &mut Value) -> bool {
        let Some(node) = node.as_dict_mut() else {
            return false;
        };
        // Out of the node, so that both can be changed.
        let mut meta = match dict_in(node, "meta") {
            Some(meta) => std::mem::take(meta),
            None => return !self.forget_steps(node, &mut Dict::new()).is_empty(),
        };
        let is_dry = self.forget_in_step(node, &mut meta);
        node.insert(key("meta"), Value::Dict(meta));
        is_dry
    }

    fn forget_in_step(&self, node: &mut Dict, meta: &mut Dict) -> bool {
        if NEVER_RAN.iter().any(|mark| is_truthy(get(meta, mark))) {
            return false;
        }
        let was_dry = self.ended_in_it(meta);
        if was_dry && get(meta, "orchestration").is_some() {
            // A `use` whose document didn't run. Steps that are there are of an earlier run,
            // and nothing tells any more what that one was given.
            leave_only_that_it_began(node, meta);
            return true;
        }
        let dry = self.forget_steps(node, meta);
        if !was_dry && dry.is_empty() {
            return false;
        }
        let has_steps = steps(node, meta)
            .iter()
            .any(|name| get(node, name).is_some_and(|below| below.as_dict().is_some()));
        if !has_steps {
            leave_only_that_it_began(node, meta);
            return true;
        }
        node.insert(key("value"), Value::None);
        meta.insert(key("completed_at"), Value::None);
        meta.insert(key("error"), Value::None);
        for name in ["dry_run", "finally_error", "child_finished"] {
            meta.shift_remove(&key(name));
        }
        forget_passes(node, meta, &dry);
        if let Some(Value::List(plans)) = meta.get_mut(&key("iterations")) {
            plans.retain(|plan| !is_dry_plan(plan));
        }
        true
    }

    /// The names of what in *node* was only a dry run. *meta* is that of *node*, or empty.
    fn forget_steps(&self, node: &mut Dict, meta: &mut Dict) -> BTreeSet<String> {
        let mut dry = BTreeSet::new();
        // By what the names of its steps begin with in `meta.writes` and `meta.unnamed`:
        // those of each pass of a loop.
        let mut of_passes: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for name in steps(node, meta) {
            let Some(below) = node.get_mut(&key(&name)) else {
                continue;
            };
            let pass = below
                .as_dict_mut()
                .filter(|below| is_pass(&name) && get(below, "meta").is_none());
            let is_dry = match pass {
                Some(pass) => {
                    let inner = self.forget_steps(pass, &mut Dict::new());
                    let is_dry = !inner.is_empty();
                    of_passes.insert(format!("{name}."), inner);
                    is_dry
                }
                None => self.forget_in(below),
            };
            if is_dry {
                dry.insert(name);
            }
        }
        let is_dry = |head: &str, step: &str| {
            let names = if head.is_empty() {
                Some(&dry)
            } else {
                of_passes.get(head)
            };
            names.is_some_and(|names| names.contains(step))
        };
        // By the same names, the places of the steps whose node is of a dry run.
        let mut writers: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        if let Some(writes) = dict_in(meta, "writes") {
            let names: Vec<Value> = writes.keys().cloned().collect();
            for name in names {
                let Some(name) = name.as_str() else { continue };
                let places = self.forget_versions(writes, name);
                let places = writers.entry(name.to_string()).or_insert(places);
                let head = of_pass(name);
                let step = &name[head.len()..];
                if !is_dry(head, step) {
                    continue;
                }
                let writer = get(writes, name).and_then(Value::as_dict).and_then(by);
                places.extend(writer.map(str::to_string));
                let nodes = match head.strip_suffix('.') {
                    Some(pass) => dict_in(node, pass),
                    None => Some(&mut *node),
                };
                if let Some(nodes) = nodes.filter(|_| self.takes_back) {
                    take_back(writes, name, nodes, step);
                }
            }
        }
        let mut passes = BTreeSet::new();
        for (place, record) in dict_in(meta, "unnamed").into_iter().flatten() {
            let (Some(place), Some(record)) = (place.as_str(), record.as_dict_mut()) else {
                continue;
            };
            let head = of_pass(place);
            let steps = match get(record, "steps") {
                Some(Value::List(steps)) => &steps[..],
                _ => &[],
            };
            let mut steps = steps.iter().filter_map(Value::as_str);
            let has_a_dry_one = steps.any(|step| match writers.get(&format!("{head}{step}")) {
                Some(places) => places.iter().any(|by| is_in(place, by)),
                // Only one step can write it.
                None => is_dry(head, step),
            });
            if has_a_dry_one || self.ended_in_it(record) {
                record.insert(key("completed_at"), Value::None);
                record.insert(key("error"), Value::None);
                passes.insert(head.trim_end_matches('.').to_string());
            }
        }
        passes.remove("");
        dry.append(&mut passes);
        dry
    }

    /// The places of the steps whose node is of a dry run among those that *name* was
    /// before.
    fn forget_versions(&self, writes: &mut Dict, name: &str) -> BTreeSet<String> {
        let entry = dict_in(writes, name).and_then(|entry| entry.get_mut(&key("before")));
        let Some(Value::List(versions)) = entry else {
            return BTreeSet::new();
        };
        let mut places = BTreeSet::new();
        for version in versions.iter_mut().filter_map(Value::as_dict_mut) {
            let node = version.get_mut(&key("node"));
            if node.is_some_and(|node| self.forget_in(node)) {
                places.extend(by(version).map(str::to_string));
            }
        }
        places
    }
}

/// `core/loop.py::PASS_KEY`.
fn is_pass(name: &str) -> bool {
    name.strip_prefix("iter_").is_some_and(|n| {
        n == "0" || !n.starts_with('0') && !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())
    })
}

fn steps(node: &Dict, meta: &Dict) -> Vec<String> {
    let of_loop = is_loop(meta);
    let is_step = |name: &&str| match *name {
        "value" | "meta" => false,
        // What its passes have, once more.
        "last" | "collected" => !of_loop,
        _ => true,
    };
    let names = node.keys().filter_map(Value::as_str).filter(is_step);
    names.map(str::to_string).collect()
}

fn is_loop(meta: &Dict) -> bool {
    PASS_LISTS.iter().any(|name| get(meta, name).is_some())
}

/// Whether the `if` or loop at *place* has the step at *by* in it.
fn is_in(place: &str, by: &str) -> bool {
    by.strip_prefix(place)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
}

/// Whether no step in *node* has come to an end.
fn only_began(node: &Value) -> bool {
    let Some(node) = node.as_dict() else {
        return true;
    };
    let ended = |meta: &Dict| {
        let mut ends = ["completed_at", "error"].iter();
        ends.any(|name| is_truthy(get(meta, name)))
    };
    if get(node, "meta")
        .and_then(Value::as_dict)
        .is_some_and(ended)
    {
        return false;
    }
    node.iter()
        .filter(|(name, _)| !matches!(name.as_str(), Some("value" | "meta")))
        .all(|(_, below)| only_began(below))
}

/// If *step* in *nodes* is only of a dry run, it gets the last node again that isn't, if
/// there is one. (*name*: that of the step in *writes*.)
fn take_back(writes: &mut Dict, name: &str, nodes: &mut Dict, step: &str) {
    if !get(nodes, step).is_none_or(only_began) {
        return;
    }
    let entry = get(writes, name).and_then(Value::as_dict);
    let Some(Value::List(versions)) = entry.and_then(|entry| get(entry, "before")) else {
        return;
    };
    let node_of = |version: &Value| get(version.as_dict()?, "node").cloned();
    let found = versions.iter().enumerate().find_map(|(place, version)| {
        let node = node_of(version).filter(|node| !only_began(node))?;
        Some((place, version.as_dict()?, node))
    });
    let Some((place, version, node)) = found else {
        return;
    };
    let entry = by(version).map(|writer| {
        Value::Dict(Dict::from([
            (key("by"), key(writer)),
            (key("n"), get(version, "n").cloned().unwrap_or(Value::None)),
            (key("before"), Value::List(versions[place + 1..].to_vec())),
        ]))
    });
    nodes.insert(key(step), node);
    match entry {
        Some(entry) => {
            writes.insert(key(name), entry);
        }
        None => {
            writes.shift_remove(&key(name));
        }
    }
}

/// Whether the planner of a reflector wasn't asked for *plan*. One that says itself that
/// all is done has a text.
fn is_dry_plan(plan: &Value) -> bool {
    plan.as_dict().is_some_and(|plan| {
        get(plan, "done") == Some(&Value::Bool(true)) && !is_truthy(get(plan, "plan_text"))
    })
}

fn leave_only_that_it_began(node: &mut Dict, meta: &mut Dict) {
    // A tool has only the second.
    let began = ["created_at", "completed_at"].map(|name| get(meta, name));
    let began = began.into_iter().find(|time| is_truthy(*time)).flatten();
    let began = began.cloned().unwrap_or(Value::None);
    *node = Dict::from([(key("value"), Value::None)]);
    *meta = Dict::from([
        (key("created_at"), began),
        (key("completed_at"), Value::None),
        (key("error"), Value::None),
    ]);
}

fn forget_passes(node: &mut Dict, meta: &mut Dict, dry: &BTreeSet<String>) {
    if !is_loop(meta) {
        return;
    }
    for name in PASS_LISTS {
        if let Some(Value::List(passes)) = meta.get_mut(&key(name)) {
            passes.retain(|n| !dry.contains(&format!("iter_{}", n.py_str())));
        }
    }
    for name in ["last", "collected"] {
        node.shift_remove(&key(name));
    }
}
