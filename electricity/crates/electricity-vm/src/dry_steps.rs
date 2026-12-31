//! `core/dry_steps.py`, ported: what a dry run of `cof` left in a saved state is still to
//! do (#1272). electricity never makes a dry run, but goes on with such states.

use crate::exec::is_truthy;
use crate::writes::{key, of_pass};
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
pub fn forget_dry_run(root: &mut Value, last_run: &Value) -> bool {
    let since = last_run
        .as_dict()
        .filter(|last_run| get(last_run, "dry_run") == Some(&Value::Bool(true)))
        .and_then(|last_run| get(last_run, "started_at"))
        .and_then(Value::as_str)
        .filter(|since| !since.is_empty());
    forget_in(root, since)
}

fn ended_dry(record: &Dict, since: Option<&str>) -> bool {
    if get(record, "dry_run") == Some(&Value::Bool(true)) {
        return true;
    }
    let ended = get(record, "completed_at").and_then(Value::as_str);
    // Both engines write these in UTC, so that their order is the one of the texts.
    since.is_some_and(|since| ended.is_some_and(|ended| ended >= since))
}

/// Whether something in *node* was only a dry run.
fn forget_in(node: &mut Value, since: Option<&str>) -> bool {
    let Some(node) = node.as_dict_mut() else {
        return false;
    };
    // Out of the node, so that both can be changed.
    let mut meta = match dict_in(node, "meta") {
        Some(meta) => std::mem::take(meta),
        None => return !forget_steps(node, &mut Dict::new(), since).is_empty(),
    };
    let is_dry = forget_in_step(node, &mut meta, since);
    node.insert(key("meta"), Value::Dict(meta));
    is_dry
}

fn forget_in_step(node: &mut Dict, meta: &mut Dict, since: Option<&str>) -> bool {
    if NEVER_RAN.iter().any(|mark| is_truthy(get(meta, mark))) {
        return false;
    }
    let was_dry = ended_dry(meta, since);
    if was_dry && get(meta, "orchestration").is_some() {
        // A `use` whose document didn't run. Steps that are there are of an earlier run,
        // and nothing tells any more what that one was given.
        leave_only_that_it_began(node, meta);
        return true;
    }
    let dry = forget_steps(node, meta, since);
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
    let planned = dry.iter().any(|name| {
        let below = get(node, name).and_then(Value::as_dict);
        below.is_some_and(|below| get(below, "meta").is_some())
    });
    if let (true, Some(Value::List(plans))) = (planned, meta.get_mut(&key("iterations"))) {
        // A reflector that planned in the dry run. Its record says that it was done.
        plans.pop();
    }
    true
}

/// The names of what in *node* was only a dry run. *meta* is that of *node*, or empty.
fn forget_steps(node: &mut Dict, meta: &mut Dict, since: Option<&str>) -> BTreeSet<String> {
    let mut dry = BTreeSet::new();
    // By what the names of its steps begin with in `meta.writes` and `meta.unnamed`: those
    // of each pass of a loop.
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
                let inner = forget_steps(pass, &mut Dict::new(), since);
                let is_dry = !inner.is_empty();
                of_passes.insert(format!("{name}."), inner);
                is_dry
            }
            None => forget_in(below, since),
        };
        if is_dry {
            dry.insert(name);
        }
    }
    let writes = dict_in(meta, "writes").map(std::mem::take);
    let mut writes = writes.unwrap_or_default();
    for entry in writes.values_mut().filter_map(Value::as_dict_mut) {
        let Some(Value::List(versions)) = entry.get_mut(&key("before")) else {
            continue;
        };
        for version in versions.iter_mut().filter_map(Value::as_dict_mut) {
            if let Some(node) = version.get_mut(&key("node")) {
                forget_in(node, since);
            }
        }
    }
    let mut passes = BTreeSet::new();
    for (place, record) in dict_in(meta, "unnamed").into_iter().flatten() {
        let (Some(place), Some(record)) = (place.as_str(), record.as_dict_mut()) else {
            continue;
        };
        let head = of_pass(place);
        let names = if head.is_empty() {
            Some(&dry)
        } else {
            of_passes.get(head)
        };
        let wrote_a_dry_one = |step: &Value| {
            let Some(step) = step.as_str() else {
                return false;
            };
            names.is_some_and(|names| names.contains(step))
                && is_in(place, get(&writes, &format!("{head}{step}")))
        };
        let steps = match get(record, "steps") {
            Some(Value::List(steps)) => &steps[..],
            _ => &[],
        };
        if ended_dry(record, since) || steps.iter().any(wrote_a_dry_one) {
            record.insert(key("completed_at"), Value::None);
            record.insert(key("error"), Value::None);
            passes.insert(head.trim_end_matches('.').to_string());
        }
    }
    if let Some(place) = dict_in(meta, "writes") {
        *place = writes;
    }
    passes.remove("");
    dry.append(&mut passes);
    dry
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

/// Whether the `if` or loop at *place* has the step that wrote a node last, of which
/// `meta.writes` has *entry*. Without one, only one step can write it.
fn is_in(place: &str, entry: Option<&Value>) -> bool {
    let Some(by) = entry.and_then(Value::as_dict).and_then(crate::writes::by) else {
        return true;
    };
    by.strip_prefix(place)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
}

fn leave_only_that_it_began(node: &mut Dict, meta: &mut Dict) {
    let began = get(meta, "created_at").cloned().unwrap_or(Value::None);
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
