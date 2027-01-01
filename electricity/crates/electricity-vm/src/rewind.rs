//! Where a run begins that starts from a step of an earlier one (#1106),
//! ported from `core/rewind.py`, whose docstring says what the cursor means.
//!
//! [`rewind`] takes what an earlier run saved of its steps and the path of one
//! of them, and gives back the steps as they were when the run got there, the
//! place in the document, and what is reused. It is pure: nothing is read (but
//! through the [`ChildLoader`] that it is given), asked or run. A corpus that
//! Python writes compares the two (`tests/rewind_corpus.rs`).

use crate::Level;
use crate::exec::dynamic::{names_of_ops, region_ops};
use crate::exec::is_truthy;
use crate::exec::reflector::{plan_ended, plan_use_op};
use crate::exec::tree_passes::item_digest;
use crate::frame::same_entry;
use crate::totals::effect_totals_fields;
use crate::writes::{self, NodeBefore, Own, TakenBack, drop_bad_writes, is_parallel};
use electricity_bytecode::{
    LeafKind, LoopSpec, NodeKind, OnError, Op, ReflectorOp, Region, ResumeMode, UseOp,
};
use electricity_value::{Dict, IntValue, Value};
use std::collections::{BTreeSet, HashMap};
use std::rc::Rc;
use std::sync::LazyLock;

/// The document that a `use` ran, compiled, and what loads its own.
pub struct Child {
    pub root: Op,
    /// None if it isn't asked whether it changed.
    pub sha256: Option<String>,
    pub load: Rc<ChildLoader>,
}

/// Gives the child of the `use` with this name, whose node is the third
/// argument, or the sentence that says why it can't be had.
pub type ChildLoader = dyn Fn(&UseOp, &str, &Dict) -> Result<Child, String>;

/// `core/rewind.py::Rewound`.
#[derive(Debug)]
pub struct Rewound {
    /// The node of the document's root.
    pub prime: Value,
    pub cursor: Vec<Level>,
    pub reused: Value,
    /// The paths of the steps, not of the groups around them, that are reused.
    pub steps: Vec<String>,
    pub notes: Vec<String>,
}

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    /// The step runs.
    From,
    /// It counts as finished, with a value that was given.
    Set,
    /// The same, and nothing after it is dropped.
    Edit,
}

struct Walk<'a> {
    option: &'static str,
    path: &'a str,
    now: &'a str,
    mode: Mode,
    value: Option<&'a Value>,
    notes: &'a mut Vec<String>,
    /// What the reused questions of the `if`s around the step took.
    decisions: &'a mut Vec<Dict>,
    /// The paths of the step that the run starts from and of those after it. What still
    /// stands there is from an earlier try, pass or run, so it doesn't count as reused. (It
    /// does if a step before them, which has the same name, has left it.)
    runs_again: &'a mut BTreeSet<String>,
}

impl Walk<'_> {
    fn error(&self, sentence: impl std::fmt::Display) -> String {
        format!("{} {}: {sentence}", self.option, self.path)
    }
}

const SPENT: [&str; 9] = [
    "tokens_sent",
    "tokens_received",
    "tokens_cached_in",
    "tokens_cache_write",
    "tokens_sent_total",
    "tokens_received_total",
    "tokens_cached_in_total",
    "tokens_cache_write_total",
    "cost_usd",
];

/// One list of effects: the node that has its unnamed ones on record, and where
/// in it the nodes of its steps are (itself, or a pass of a named loop).
struct List<'a> {
    holder: &'a mut Dict,
    pass: Option<&'a str>,
    names: &'a mut Names,
    /// What the keys of the records begin with.
    prefix: String,
}

/// `core/rewind.py::_Names`: the steps of a group, with those in its `if`s and loops
/// without a name, write into the same nodes. What is known of them on the way.
#[derive(Default)]
struct Names {
    /// The group's node as it was before it began.
    left: Dict,
    /// Those of the steps that come after it, and aren't kept.
    later: BTreeSet<String>,
    /// The branches that are kept, if the group is a `flow: tree`.
    kept_branches: Option<Vec<usize>>,
}

impl Names {
    fn with(left: Dict) -> Self {
        Names {
            left,
            ..Names::default()
        }
    }
}

impl List<'_> {
    fn nodes(&self) -> &Dict {
        nodes_in(self.holder, self.pass)
    }

    fn nodes_mut(&mut self) -> &mut Dict {
        match self.pass {
            None => self.holder,
            Some(pass) => dict_mut(self.holder, pass),
        }
    }
}

fn nodes_in<'a>(holder: &'a Dict, pass: Option<&str>) -> &'a Dict {
    match pass {
        None => holder,
        Some(pass) => get_dict(holder, pass).expect("the pass was looked up before"),
    }
}

fn key(name: &str) -> Value {
    Value::Str(name.to_string())
}

fn get<'a>(dict: &'a Dict, name: &str) -> Option<&'a Value> {
    dict.get(&key(name))
}

fn get_dict<'a>(dict: &'a Dict, name: &str) -> Option<&'a Dict> {
    get(dict, name).and_then(Value::as_dict)
}

/// The dict at *name*, which an empty one becomes if there is none.
fn dict_mut<'a>(dict: &'a mut Dict, name: &str) -> &'a mut Dict {
    let slot = dict.entry(key(name)).or_insert(Value::None);
    if slot.as_dict().is_none() {
        *slot = Value::Dict(Dict::new());
    }
    slot.as_dict_mut().expect("it is a dict now")
}

fn meta_mut(node: &mut Dict) -> &mut Dict {
    dict_mut(node, "meta")
}

fn meta<'a>(node: &'a Dict, name: &str) -> Option<&'a Value> {
    get(get_dict(node, "meta")?, name)
}

fn remove(dict: &mut Dict, name: &str) -> Option<Value> {
    dict.shift_remove(&key(name))
}

/// What *holder* says of who wrote the nodes of its group.
fn writes_in(holder: &Dict) -> Option<&Dict> {
    get_dict(get_dict(holder, "meta")?, "writes")
}

fn writes_in_mut(holder: &mut Dict) -> Option<&mut Dict> {
    let meta = holder.get_mut(&key("meta"))?.as_dict_mut()?;
    meta.get_mut(&key("writes"))?.as_dict_mut()
}

/// `core/rewind.py::_part`.
fn part(left: &Dict, name: &str) -> Dict {
    get_dict(left, name).cloned().unwrap_or_default()
}

/// `core/rewind.py::_as_left`.
fn as_left(nodes: &mut Dict, name: &str, left: &Dict) {
    match get(left, name) {
        Some(node) => {
            nodes.insert(key(name), node.clone());
        }
        None => {
            remove(nodes, name);
        }
    }
}

/// `core/resume.py::effect_completed_ok` for a node's `meta`, or a record.
pub fn finished_ok(meta: Option<&Dict>) -> bool {
    meta.is_some_and(|meta| is_truthy(get(meta, "completed_at")) && !is_truthy(get(meta, "error")))
}

/// `core/resume.py::has_ended`, of the *meta* of a saved node.
pub fn ended_in_try(meta: Option<&Dict>, since: &str) -> bool {
    let has = |meta: &Dict, field: &str| meta.contains_key(&Value::from(field));
    meta.is_some_and(|meta| {
        let ended = get(meta, "completed_at");
        let is_older = ended
            .and_then(Value::as_str)
            .is_some_and(|ended| ended < since);
        is_truthy(ended)
            && !(is_older && is_truthy(get(meta, "error")))
            && (!has(meta, "attempts") || has(meta, "retries_used"))
            && !has(meta, crate::exec::ended::REFUSED)
            && !has(meta, crate::exec::ended::CUT_OFF)
    })
}

fn names(op: &Op) -> BTreeSet<String> {
    names_of_ops(std::slice::from_ref(op))
}

fn effects_of(op: &Op) -> &[Op] {
    match &op.kind {
        NodeKind::Control(region) => group_effects(region),
        NodeKind::Leaf(_) => &[],
    }
}

fn group_effects(region: &Region) -> &[Op] {
    match region {
        Region::TryFinally { body, .. } => region_ops(body),
        region => region_ops(region),
    }
}

fn cleanup_of(region: &Region) -> &[Op] {
    match region {
        Region::TryFinally { finally, .. } => region_ops(finally),
        _ => &[],
    }
}

/// The names that only the steps of the `finally:` of *op* write, a `dynamic` or the root.
pub fn names_only_in_finally(op: &Op) -> BTreeSet<String> {
    &names_of_ops(cleanup_of(group_region(op))) - &names_of_ops(effects_of(op))
}

fn is_tree(region: &Region) -> bool {
    match region {
        Region::TryFinally { body, .. } => is_tree(body),
        region => matches!(region, Region::Parallel { .. }),
    }
}

/// The region of the root, or of any `dynamic`.
fn group_region(op: &Op) -> &Region {
    match &op.kind {
        NodeKind::Control(region) => region,
        NodeKind::Leaf(_) => unreachable!("{} is no group", op.path),
    }
}

pub(crate) fn pass_number(name: &str) -> Option<u32> {
    let digits = name.strip_prefix("iter_")?;
    let plain = digits.bytes().all(|b| b.is_ascii_digit());
    (plain && (digits == "0" || !digits.starts_with('0')))
        .then(|| digits.parse().ok())
        .flatten()
}

fn numbers(value: Option<&Value>) -> Vec<u32> {
    match value {
        Some(Value::List(items)) => items.iter().filter_map(number).collect(),
        _ => Vec::new(),
    }
}

fn number(value: &Value) -> Option<u32> {
    crate::exec::loop_::small_int(Some(value.clone()))
}

fn number_list(numbers: &[u32]) -> Value {
    Value::List(numbers.iter().map(|n| Value::from(i64::from(*n))).collect())
}

/// `core/rewind.py::rewind`. *saved* is the node of *root* as an earlier run
/// saved it.
pub fn rewind(
    root: &Op,
    saved: &Value,
    from_path: Option<&str>,
    set_values: &[(String, Value)],
    load: &ChildLoader,
    now: &str,
) -> Result<Rewound, String> {
    if from_path.is_none() && set_values.len() > 1 {
        return Err("More than one --set needs --from, which says where the run begins.".into());
    }
    let root_name = root.name.as_deref().unwrap_or("prime");
    let mut prime = saved.clone();
    drop_bad_writes(&mut prime);
    let Some(mut prime) = prime.as_dict_mut().map(std::mem::take) else {
        return Err("The saved state has no steps in it.".into());
    };
    let mut notes = Vec::new();
    let mut decisions = Vec::new();
    let mut runs_again = BTreeSet::new();
    let mut cursor = Vec::new();

    let of_values = |mode: Mode| {
        let values = set_values.iter();
        values.map(move |(path, value)| ("--set", path.as_str(), mode, Some(value)))
    };
    let starts: Vec<(&'static str, &str, Mode, Option<&Value>)> = match from_path {
        None => of_values(Mode::Set).collect(),
        Some(path) => std::iter::once(("--from", path, Mode::From, None))
            .chain(of_values(Mode::Edit))
            .collect(),
    };
    for (option, path, mode, value) in starts {
        let mut walk = Walk {
            option,
            path,
            now,
            mode,
            value,
            notes: &mut notes,
            decisions: &mut decisions,
            runs_again: &mut runs_again,
        };
        let Some(steps) = steps_below(root_name, path) else {
            let reached = reached_names(effects_of(root), &prime, &prime, "");
            return Err(walk.error(format!(
                "A step's path begins with '{root_name}.'{}",
                there_are(&reached, root_name)
            )));
        };
        let region = group_region(root);
        let left = Dict::new();
        if let (Some(because), true) = (tree_because(region, &left), mode != Mode::Edit) {
            return Err(walk.error(format!(
                "A run can't start in {root_name}, because {because}. Run the document again."
            )));
        }
        let levels = in_group(&mut walk, region, &mut prime, &steps, root_name, load, left);
        match levels {
            Ok(levels) if mode != Mode::Edit => cursor = levels.unwrap_or_default(),
            Ok(_) => {}
            Err(sentence)
                if mode != Mode::Edit
                    || sentence.contains(WRITTEN_OVER)
                    || starts_at_the_reflector(&sentence) =>
            {
                return Err(sentence);
            }
            Err(_) => {
                // Is it a step at all, and one that the run got to?
                let set = [(path.to_string(), value.cloned().unwrap_or(Value::None))];
                let alone = rewind(root, saved, None, &set, load, now).map(drop);
                alone.or_else(|sentence| match starts_at_the_reflector(&sentence) {
                    true => Ok(()),
                    false => Err(sentence),
                })?;
                return Err(format!(
                    "--set {path}: The run starts at {}, and this step comes after it or is \
                     it. Set a step before it.",
                    from_path.unwrap_or_default()
                ));
            }
        }
    }
    let (reused, steps) = what_is_reused(root_name, &prime, &decisions, runs_again);
    Ok(Rewound {
        prime: Value::Dict(prime),
        cursor,
        reused,
        steps,
        notes,
    })
}

fn steps_below<'a>(root_name: &str, path: &'a str) -> Option<Vec<&'a str>> {
    let mut steps: Vec<&str> = path.split('.').collect();
    if steps[0] != root_name || steps.len() < 2 || steps.contains(&"") {
        return None;
    }
    steps.remove(0);
    Some(steps)
}

/// The `meta` of the node at *path*, whose first part is the root itself.
fn meta_at<'a>(prime: &'a Dict, path: &str) -> Option<&'a Dict> {
    let node = path
        .split('.')
        .skip(1)
        .try_fold(prime, |node, part| get_dict(node, part))?;
    get_dict(node, "meta")
}

/// A `finally:` wrote it, so the step's value isn't there any more.
const WRITTEN_OVER: &str = ": A step in the 'finally:' of ";

/// The step is in a reflector that can only be started as a whole
/// (`core/rewind.py::_StartAtReflectorError`).
const NEVER_RAN: &str = " and never ran";
const TOO_LONG: &str = " steps, and max_effects is ";
const PLANNED_AGAIN: &str = " planned again and wrote over what was in ";
const LEFT_IN_INNER: &str = " began on what the one before had left in ";

fn starts_at_the_reflector(sentence: &str) -> bool {
    [NEVER_RAN, TOO_LONG, PLANNED_AGAIN, LEFT_IN_INNER]
        .iter()
        .any(|part| sentence.contains(part))
}

/// `core/rewind.py::_has_all_writes`: an error if the steps of the group at *path* can
/// write a node again, and its *node* doesn't say what was there before.
fn has_all_writes(
    walk: &Walk<'_>,
    node: &mut Dict,
    effects: &[Op],
    cleanup: &[Op],
    prefix: &str,
    path: &str,
) -> Result<(), String> {
    if writes_in(node).is_some_and(|writes| writes::fits(writes, effects, cleanup, prefix)) {
        return Ok(());
    }
    if writes_in(node).is_some() {
        remove(meta_mut(node), "writes");
    }
    let again = writes::written_again(effects, cleanup);
    if again.is_empty() {
        return Ok(());
    }
    let names: Vec<String> = again.iter().map(|name| format!("{path}.{name}")).collect();
    let what_to_do = match path.contains('.') {
        true => format!("Start at {path}"),
        false => "Run the document again".to_string(),
    };
    Err(walk.error(format!(
        "The run can have written these more than once: {}. The state doesn't say what was \
         there before, as it is from an older version or for another document. {what_to_do}.",
        names.join(", ")
    )))
}

/// A container on the way to the step hasn't finished yet. (*left*: see [`Names`].)
fn reopen(node: &mut Dict, left: &Dict) {
    meta_mut(node);
    let value = get(left, "value").cloned().unwrap_or(Value::None);
    node.insert(key("value"), value);
    let meta = meta_mut(node);
    meta.insert(key("completed_at"), Value::None);
    meta.insert(key("error"), Value::None);
    remove(meta, "finally_error");
    remove(meta, "child_finished");
}

/// The steps that the run got to, since the group began if its *holder* tells.
fn reached_names(effects: &[Op], nodes: &Dict, holder: &Dict, prefix: &str) -> Vec<String> {
    let place = format!("{prefix}0");
    let has_begun = |name: &str| {
        writes_in(holder).is_none_or(|writes| writes::last_write(writes, &place, name).is_some())
    };
    let mut found: Vec<String> = Vec::new();
    for effect in effects {
        for name in names(effect) {
            if was_reached(get(nodes, &name)) && has_begun(&name) && !found.contains(&name) {
                found.push(name);
            }
        }
    }
    found
}

fn was_reached(node: Option<&Value>) -> bool {
    let meta = node
        .and_then(Value::as_dict)
        .and_then(|node| get_dict(node, "meta"));
    // A reflector has no `created_at`.
    meta.is_some_and(|meta| is_truthy(get(meta, "created_at")) || get(meta, "iterations").is_some())
}

fn there_are(names: &[String], place: &str) -> String {
    if names.is_empty() {
        return format!(" The run got to no step in {place}.");
    }
    let paths: Vec<String> = names.iter().map(|name| format!("{place}.{name}")).collect();
    format!(" The run got to: {}.", paths.join(", "))
}

fn repr(text: &str) -> String {
    key(text).py_repr()
}

/// The levels in a group, or None if it starts again as a whole.
fn in_group(
    walk: &mut Walk<'_>,
    region: &Region,
    node: &mut Dict,
    steps: &[&str],
    path: &str,
    load: &ChildLoader,
    left: Dict,
) -> Result<Option<Vec<Level>>, String> {
    if let (Some(because), true) = (tree_because(region, &left), walk.mode != Mode::Edit) {
        is_there(walk, node, steps, path, &left)?;
        starts_again(walk, path, &because)?;
        return Ok(None);
    }
    let finished = finished_ok(get_dict(node, "meta"));
    let effects = group_effects(region);
    let cleanup = cleanup_of(region);
    let mut names = Names::with(left);
    has_all_writes(walk, node, effects, cleanup, "", path)?;
    if walk.mode != Mode::Edit {
        reopen(node, &names.left);
        for name in names_of_ops(cleanup) {
            if writes_in(node).is_none() {
                as_left(node, &name, &names.left);
            } else {
                let taken = writes_in_mut(node).map(|writes| {
                    writes::take_back(writes, "", &name, &|by, _| by == "finally", None)
                });
                put_back(node, &name, taken);
            }
            if writes_in(node).is_none_or(|writes| writes::last_write(writes, "", &name).is_none())
            {
                walk.runs_again.insert(format!("{path}.{name}"));
            }
        }
    }
    let list = List {
        holder: node,
        pass: None,
        names: &mut names,
        prefix: String::new(),
    };
    let tree_finished = is_tree(region).then_some(finished);
    in_effects(
        walk,
        effects,
        list,
        steps,
        path,
        load,
        tree_finished,
        cleanup,
    )
    .map(Some)
}

/// The step among *effects*.
#[allow(clippy::too_many_arguments)]
fn in_effects(
    walk: &mut Walk<'_>,
    effects: &[Op],
    mut list: List<'_>,
    steps: &[&str],
    path: &str,
    load: &ChildLoader,
    tree_finished: Option<bool>,
    cleanup: &[Op],
) -> Result<Vec<Level>, String> {
    let name = steps[0];
    let is_tree = tree_finished.is_some();
    let index = position(walk, effects, &list, name, path, cleanup, is_tree)?;
    let effect = &effects[index];
    let record_key = list.record_key(index);
    let mut keep = None;

    if walk.mode != Mode::Edit {
        let others: Vec<usize> = match tree_finished {
            None => (index + 1..effects.len()).collect(),
            Some(finished) => {
                let is_kept = |i: &usize| {
                    *i != index
                        && (finished || has_ended(&effects[*i], saved(&effects[*i], &list, *i)))
                };
                let kept: Vec<usize> = (0..effects.len()).filter(is_kept).collect();
                let others = (0..effects.len())
                    .filter(|i| *i != index && !kept.contains(i))
                    .collect();
                list.names.kept_branches = Some(kept.clone());
                keep = Some(kept);
                others
            }
        };
        for i in others {
            list.names.later.extend(names(&effects[i]));
            let record_key = list.record_key(i);
            forget_records(list.holder, &record_key);
        }
    }
    let level = |done: bool| Level::Effect {
        at: index,
        done,
        keep: keep.clone(),
    };

    if let Some(inner) = inside(walk, effect, &mut list, &record_key, steps, path, load)? {
        if effect.name.is_some() {
            drop_later(walk, &mut list, &record_key, name, path, &BTreeSet::new())?;
        }
        return Ok([vec![level(false)], inner].concat());
    }
    if walk.mode == Mode::From {
        let earlier = earlier_plans(effect, list.nodes());
        drop_later(walk, &mut list, &record_key, name, path, &names(effect))?;
        if !earlier.is_empty() && get(list.nodes(), name).is_none() {
            let node = dict_mut(list.nodes_mut(), name);
            node.insert(key("value"), Value::None);
            meta_mut(node).insert(key("iterations"), Value::List(earlier));
        }
        forget_records(list.holder, &record_key);
        return Ok(vec![level(false)]);
    }
    let is_group = match &effect.kind {
        NodeKind::Control(_) => true,
        NodeKind::Leaf(leaf) => matches!(leaf.as_ref(), LeafKind::Reflector(_)),
    };
    if is_group {
        return Err(walk.error(format!(
            "{path}.{name} is a group of steps. Only the value of a step can be set."
        )));
    }
    drop_later(walk, &mut list, &record_key, name, path, &BTreeSet::new())?;
    let step = dict_mut(list.nodes_mut(), name);
    meta_mut(step);
    step.insert(key("value"), walk.value.cloned().unwrap_or(Value::None));
    let meta = meta_mut(step);
    meta.shift_remove(&key("disabled"));
    meta.insert(key("edited"), Value::Bool(true));
    meta.insert(key("error"), Value::None);
    if !is_truthy(get(meta, "completed_at")) {
        meta.insert(key("completed_at"), key(walk.now));
    }
    Ok(vec![level(true)])
}

fn branch_of(place: &str) -> Option<u64> {
    writes::place_order(place).first().copied()
}

/// The `n` of the record at *place*, or 0.
fn loop_n(holder: &Dict, place: &str) -> i64 {
    let record = get_dict(holder, "meta")
        .and_then(|meta| get_dict(meta, "unnamed"))
        .and_then(|records| get_dict(records, place));
    record.map_or(0, writes::n)
}

/// `core/rewind.py::_drop_later`: takes back what was written after the step *name* at
/// *place* had begun, and what is its *own*, if it runs again.
fn drop_later(
    walk: &mut Walk<'_>,
    list: &mut List<'_>,
    place: &str,
    name: &str,
    path: &str,
    own: &BTreeSet<String>,
) -> Result<(), String> {
    if walk.mode == Mode::Edit {
        return Ok(());
    }
    let noted = writes_in(list.holder)
        .map(|writes| writes::names_at(writes, place))
        .unwrap_or_default();
    let entry_of = |holder: &Dict, name: &str| {
        let entry = writes::last_write(writes_in(holder)?, place, name)?;
        let began = writes::started_at(entry, &|place| loop_n(holder, place));
        Some((began, branch_of(writes::by(entry)?)))
    };
    let begun = entry_of(list.holder, name).map(|(began, _)| began);
    let branch = branch_of(place);
    let kept = list.names.kept_branches.clone();
    // The branches of a tree don't wait for each other: what another one wrote goes, all of
    // it, if that branch isn't kept.
    let is_later = |by: &str, n: i64| {
        (kept.is_some() && branch_of(by) != branch) || begun.is_some_and(|begun| n >= begun)
    };
    let mut others: BTreeSet<&String> = list.names.later.iter().chain(own).collect();
    others.extend(&noted);
    let others: Vec<String> = others.into_iter().cloned().collect();
    for other in &others {
        let Some((_, by)) = entry_of(list.holder, other) else {
            let left = std::mem::take(&mut list.names.left);
            as_left(list.nodes_mut(), other, &left);
            list.names.left = left;
            walk.runs_again.insert(format!("{path}.{other}"));
            continue;
        };
        let is_kept = |kept: &Vec<usize>| by.is_some_and(|by| kept.contains(&(by as usize)));
        if (other == name && own.is_empty()) || kept.as_ref().is_some_and(is_kept) {
            continue;
        }
        let start = begun.filter(|_| kept.is_none() || by == branch);
        let taken = writes_in_mut(list.holder)
            .map(|writes| writes::take_back(writes, place, other, &is_later, start));
        if matches!(taken, Some(TakenBack::Gone)) {
            return Err(walk.error(format!(
                "What {path}.{other} was when {path}.{name} began isn't in the state any more. \
                 Start at a step after it, or run the document again."
            )));
        }
        put_back(list.nodes_mut(), other, taken);
        // Whether a step before this one has left what is there now.
        let is_of_before = writes_in(list.holder)
            .and_then(|writes| writes::by(writes::last_write(writes, place, other)?))
            .is_some_and(|by| {
                (kept.is_some() && branch_of(by) != branch)
                    || writes::place_order(by) < writes::place_order(place)
            });
        if (list.names.later.contains(other) || own.contains(other)) && !is_of_before {
            walk.runs_again.insert(format!("{path}.{other}"));
        }
    }
    Ok(())
}

/// What [`writes::take_back`] found is the node of *name* again.
fn put_back(nodes: &mut Dict, name: &str, taken: Option<TakenBack>) {
    match taken {
        Some(TakenBack::Node(Some(node))) => {
            nodes.insert(key(name), node);
        }
        Some(TakenBack::Node(None)) => {
            remove(nodes, name);
        }
        _ => {}
    }
}

impl List<'_> {
    fn record_key(&self, index: usize) -> String {
        format!("{}{index}", self.prefix)
    }
}

fn position(
    walk: &Walk<'_>,
    effects: &[Op],
    list: &List<'_>,
    name: &str,
    path: &str,
    cleanup: &[Op],
    is_tree: bool,
) -> Result<usize, String> {
    let places: Vec<usize> = (0..effects.len())
        .filter(|i| names(&effects[*i]).contains(name))
        .collect();
    let nodes = list.nodes();
    let reached = reached_names(effects, nodes, list.holder, &list.prefix);
    let reached = there_are(&reached, path);
    if places.is_empty() {
        if names_of_ops(cleanup).contains(name) {
            return Err(walk.error(format!(
                "{path}.{name} is in a 'finally:', which always runs at the end. Name a step \
                 before it."
            )));
        }
        return Err(walk.error(format!(
            "There is no step {} in {path}.{reached}",
            repr(name)
        )));
    }
    let places: Vec<usize> = places.into_iter().filter(|i| effects[*i].enabled).collect();
    let Some(first) = places.first() else {
        return Err(walk.error(format!("{path}.{name} is disabled, so it never runs.")));
    };
    let never = || walk.error(format!("The run never got to {path}.{name}.{reached}"));
    if !was_reached(get(nodes, name)) {
        return Err(never());
    }
    let writes = writes_in(list.holder);
    let entry = writes.and_then(|writes| writes::last_write(writes, &list.record_key(0), name));
    let writer = entry.and_then(writes::by);
    if writer == Some("finally") {
        return Err(format!(
            "{} {}{WRITTEN_OVER}{path} wrote over it.",
            walk.option, walk.path
        ));
    }
    // One in the other branch is from an earlier pass.
    let place = writer.and_then(|by| by.strip_prefix(&list.prefix));
    let index = place.and_then(|place| place.split('.').next()?.parse().ok());
    let entry = entry.filter(|_| index.is_some());
    let index: usize = index.unwrap_or(*first);
    if !is_tree {
        went_on_to(walk, &effects[..index], list, name, path, entry)?;
    }
    if !places.contains(&index) || (entry.is_none() && writes.is_some()) {
        return Err(never());
    }
    Ok(index)
}

/// `core/rewind.py::_went_on_to`: an error if the run didn't go on from each effect
/// *before* the step, or has begun one of them again since it got to *name*.
fn went_on_to(
    walk: &Walk<'_>,
    before: &[Op],
    list: &List<'_>,
    name: &str,
    path: &str,
    entry: Option<&Dict>,
) -> Result<(), String> {
    for (i, effect) in before.iter().enumerate() {
        if !effect.enabled {
            continue;
        }
        let place = list.record_key(i);
        let step = match &effect.name {
            Some(own) => format!("{path}.{own}"),
            None => match &effect.kind {
                NodeKind::Control(Region::If { .. }) => "the if before it".to_string(),
                _ => "the loop before it".to_string(),
            },
        };
        let of = |own: &String| writes::last_write(writes_in(list.holder)?, &place, own);
        if let (Some(entry), Some(other)) = (entry, effect.name.as_ref().and_then(of)) {
            let order = |entry: &Dict| writes::by(entry).map(writes::place_order);
            if writes::n(other) > writes::n(entry) && order(other) < order(entry) {
                return Err(walk.error(format!(
                    "The run didn't get to {path}.{name} again after {step}. Start there."
                )));
            }
        }
        let saved = saved(effect, list, i);
        if effect.name.is_none() && saved.is_none() {
            continue; // A report, or the state of an older version.
        }
        if !has_ended(effect, saved) {
            return Err(walk.error(format!(
                "The run never got to {path}.{name}, because {step} didn't finish. Start there."
            )));
        }
    }
    Ok(())
}

/// `core/rewind.py::_has_ended`: whether the run went on after *effect*, of which *meta*
/// is left: it finished, or its `on_error` passed over that it failed.
fn has_ended(effect: &Op, meta: Option<&Dict>) -> bool {
    meta.is_some_and(|meta| {
        let failed = is_truthy(get(meta, "error")) && effect.on_error == OnError::Fail;
        is_truthy(get(meta, "completed_at")) && !failed
    })
}

/// The branch that the `if` with this `meta` or record took, as `then` or not.
fn taken_branch(meta: &Dict) -> Option<bool> {
    match get(meta, "branch").and_then(Value::as_str) {
        Some("then") => Some(true),
        Some("else") => Some(false),
        _ => None,
    }
}

fn branch(region: &Region, then: bool) -> &[Op] {
    match region {
        Region::If { then_, .. } if then => region_ops(then_),
        Region::If { else_, .. } => else_.as_deref().map_or(&[], region_ops),
        _ => &[],
    }
}

/// The effects of the branch of an `if` that the run got to: `--until` can end it
/// before the others, and its record says where.
fn reached<'a>(effects: &'a [Op], record: &Dict) -> &'a [Op] {
    let next = get(record, "next").and_then(number).map(|n| n as usize);
    &effects[..next.unwrap_or(effects.len()).min(effects.len())]
}

fn branch_name(then: bool) -> &'static str {
    if then { "then" } else { "else" }
}

/// `core/resume.py::saved_unnamed_record`.
fn record<'a>(effect: &Op, holder: &'a Dict, record_key: &str) -> Option<&'a Dict> {
    let kind = match &effect.kind {
        NodeKind::Control(Region::If { .. }) => "if",
        NodeKind::Control(Region::Loop { .. }) => "loop",
        _ => return None,
    };
    let record = get_dict(get_dict(get_dict(holder, "meta")?, "unnamed")?, record_key)?;
    let steps = Value::List(names(effect).into_iter().map(Value::Str).collect());
    (get(record, "type") == Some(&key(kind)) && get(record, "steps") == Some(&steps))
        .then_some(record)
}

/// The `meta` of what an earlier run saved of *effect*, which stands at *index*, or its
/// record.
fn saved<'a>(effect: &Op, list: &'a List<'_>, index: usize) -> Option<&'a Dict> {
    saved_at(effect, list.holder, list.nodes(), &list.record_key(index))
}

fn saved_at<'a>(effect: &Op, holder: &'a Dict, nodes: &'a Dict, place: &str) -> Option<&'a Dict> {
    let Some(name) = &effect.name else {
        return record(effect, holder, place);
    };
    let node = match writes_in(holder).map(|writes| writes::own(writes, place, name, false)) {
        None | Some(Own::There) => get_dict(nodes, name)?,
        Some(Own::Before(node)) => node,
        Some(Own::WrittenOver) => return Some(&ENDED),
        Some(Own::Nothing) => return None,
    };
    get_dict(node, "meta")
}

/// The `meta` of `core/resume.py::WRITTEN_OVER`.
static ENDED: LazyLock<Dict> =
    LazyLock::new(|| Dict::from([(key("completed_at"), Value::Bool(true))]));

fn forget_records(holder: &mut Dict, record_key: &str) {
    if record_key.starts_with("iter_") && !record_key.contains('.') {
        if let Some(writes) = writes_in_mut(holder) {
            writes::forget_pass(writes, &format!("{record_key}."));
        }
    }
    let Some(meta) = holder.get_mut(&key("meta")).and_then(Value::as_dict_mut) else {
        return;
    };
    let Some(records) = meta.get_mut(&key("unnamed")).and_then(Value::as_dict_mut) else {
        return;
    };
    let below = format!("{record_key}.");
    records.retain(|name, _| {
        name.as_str()
            .is_none_or(|name| name != record_key && !name.starts_with(&below))
    });
    if records.is_empty() {
        remove(meta, "unnamed");
    }
}

/// The levels in *effect*, or None if the run begins at (or after) it.
fn inside(
    walk: &mut Walk<'_>,
    effect: &Op,
    list: &mut List<'_>,
    record_key: &str,
    steps: &[&str],
    path: &str,
    load: &ChildLoader,
) -> Result<Option<Vec<Level>>, String> {
    if effect.name.is_some() && steps.len() == 1 {
        return Ok(None);
    }
    let (rest, own) = match effect.name {
        Some(_) => (&steps[1..], format!("{path}.{}", steps[0])),
        None => (steps, path.to_string()),
    };
    let restarts = match &effect.kind {
        NodeKind::Control(Region::If { .. }) => {
            return in_if(walk, effect, list, record_key, rest, &own, load).map(Some);
        }
        NodeKind::Control(Region::Loop { .. }) => {
            return in_loop(walk, effect, list, record_key, rest, &own, load);
        }
        NodeKind::Control(_) => effect.resume_mode == ResumeMode::Restart,
        NodeKind::Leaf(leaf) => {
            matches!(leaf.as_ref(), LeafKind::Use(op) if op.resume_mode == ResumeMode::Restart)
        }
    };
    let left = left_before(walk, list, record_key, steps[0], &own)?;
    let node = dict_mut(list.nodes_mut(), steps[0]);
    if restarts && walk.mode != Mode::Edit {
        is_there(walk, node, rest, &own, &left)?;
        starts_again(walk, &own, "it has 'resume: restart'")?;
        return Ok(None);
    }
    match &effect.kind {
        NodeKind::Control(region) => in_group(walk, region, node, rest, &own, load, left),
        NodeKind::Leaf(leaf) => match leaf.as_ref() {
            LeafKind::Use(use_op) => in_use(walk, use_op, steps[0], node, rest, &own, load),
            LeafKind::Reflector(reflector) => {
                in_reflector(walk, reflector, node, rest, &own, load, &left).map(Some)
            }
            _ => Err(walk.error(format!("{own} is one step, with no steps in it."))),
        },
    }
}

/// `core/rewind.py::_left_before`: the node of the group *name* at *place*, at the path
/// *own*, as it was before the group began.
fn left_before(
    walk: &Walk<'_>,
    list: &List<'_>,
    place: &str,
    name: &str,
    own: &str,
) -> Result<Dict, String> {
    let entry = writes_in(list.holder).and_then(|writes| writes::last_write(writes, place, name));
    match entry.map(writes::node_before) {
        None => Ok(part(&list.names.left, name)),
        Some(NodeBefore::Node(node)) => Ok(node.clone()),
        Some(NodeBefore::Gone) if walk.mode != Mode::Edit => Err(walk.error(format!(
            "What was in {own} when it began isn't in the state any more. Start at a step after \
             it, or run the document again."
        ))),
        Some(NodeBefore::Nothing | NodeBefore::Gone) => Ok(Dict::new()),
    }
}

/// A branch of a tree begins with no nodes, and the tree with those that are there.
const BEGAN_ON_LEFT: &str =
    "its steps run at the same time, and began on what was left there before";

/// `core/rewind.py::_tree_because`: why a run can't start in one branch of the group, or
/// None.
fn tree_because(region: &Region, left: &Dict) -> Option<String> {
    if !is_tree(region) {
        return None;
    }
    if !left.is_empty() {
        return Some(BEGAN_ON_LEFT.to_string());
    }
    let mut seen = BTreeSet::new();
    for effect in group_effects(region) {
        let names = names(effect);
        // The node is that of the last branch.
        if let Some(name) = names.intersection(&seen).next() {
            return Some(format!(
                "its steps run at the same time, and more than one of its branches writes {}",
                repr(name)
            ));
        }
        seen.extend(names);
    }
    None
}

/// `core/rewind.py::_is_there`: an error if the run got to no such step since the group of
/// *node* began on what was *left*.
fn is_there(
    walk: &Walk<'_>,
    node: &Dict,
    steps: &[&str],
    own: &str,
    left: &Dict,
) -> Result<(), String> {
    let nothing = Dict::new();
    let (mut node, mut left, mut own) = (node, left, own.to_string());
    for step in steps {
        let mut there: Vec<String> = node
            .iter()
            .filter(|(name, inner)| inner.as_dict().is_some() && left.get(*name) != Some(*inner))
            .filter_map(|(name, _)| name.as_str())
            .filter(|name| !matches!(*name, "value" | "meta"))
            .map(str::to_string)
            .collect();
        there.sort_unstable();
        // A loop also has the last pass once more, and `collected`.
        if there.iter().any(|name| pass_number(name).is_some()) {
            there.retain(|name| pass_number(name).is_some());
        }
        let inner = get_dict(node, step).filter(|_| there.iter().any(|name| name == step));
        let Some(inner) = inner else {
            return Err(walk.error(format!(
                "There is no step {} in {own}.{}",
                repr(step),
                there_are(&there, &own)
            )));
        };
        node = inner;
        left = get_dict(left, step).unwrap_or(&nothing);
        own = format!("{own}.{step}");
    }
    Ok(())
}

fn starts_again(walk: &mut Walk<'_>, own: &str, because: &str) -> Result<(), String> {
    if walk.mode != Mode::From {
        return Err(walk.error(format!(
            "{own} would start again from its first step, because {because}. Set a step outside \
             of it."
        )));
    }
    walk.notes.push(format!(
        "{own} starts again from its first step, because {because}."
    ));
    Ok(())
}

fn in_if(
    walk: &mut Walk<'_>,
    effect: &Op,
    list: &mut List<'_>,
    record_key: &str,
    steps: &[&str],
    own: &str,
    load: &ChildLoader,
) -> Result<Vec<Level>, String> {
    let left = match &effect.name {
        Some(own_name) => left_before(walk, list, record_key, own_name, own)?,
        None => Dict::new(),
    };
    let region = group_region(effect);
    let name = steps[0];
    let in_branch = |then: bool| names_of_ops(branch(region, then)).contains(name);
    let taken = match &effect.name {
        Some(own_name) => {
            get_dict(dict_mut(list.nodes_mut(), own_name), "meta").and_then(taken_branch)
        }
        None => match record(effect, list.holder, record_key) {
            Some(record) => taken_branch(record),
            None => match (in_branch(true), in_branch(false)) {
                (then, other) if then != other => Some(then),
                _ => {
                    return Err(walk.error(format!(
                        "The state doesn't say which branch of the 'if' ran, and both have a \
                         step {}. It is from an older version. Start at a step before the 'if'.",
                        repr(name)
                    )));
                }
            },
        },
    };
    let Some(then) = taken else {
        return Err(walk.error(format!("The run took no branch of {own}.")));
    };
    let effects = branch(region, then);
    if !in_branch(then) && in_branch(!then) {
        let of_branch = branch_name(then);
        let reached = match &effect.name {
            Some(own_name) => {
                let node = dict_mut(list.nodes_mut(), own_name);
                reached_names(effects, node, node, &format!("{of_branch}."))
            }
            None => {
                let prefix = format!("{record_key}.{of_branch}.");
                reached_names(effects, list.nodes(), list.holder, &prefix)
            }
        };
        return Err(walk.error(format!(
            "The run took the '{}' branch of {own}, and {} is in '{}'.{}",
            branch_name(then),
            repr(name),
            branch_name(!then),
            there_are(&reached, own)
        )));
    }
    let of_branch = branch_name(then);
    if let (None, Some(record)) = (&effect.name, record(effect, list.holder, record_key)) {
        // What there is of a later one is from before.
        let got_to = reached(effects, record);
        if !names_of_ops(got_to).contains(name) {
            let prefix = format!("{record_key}.{of_branch}.");
            let names = reached_names(got_to, list.nodes(), list.holder, &prefix);
            return Err(walk.error(format!(
                "The run never got to {own}.{name}.{}",
                there_are(&names, own)
            )));
        }
    }
    let mut own_names = Names::with(left);
    let list = match &effect.name {
        Some(own_name) => {
            let node = dict_mut(list.nodes_mut(), own_name);
            has_all_writes(walk, node, effects, &[], &format!("{of_branch}."), own)?;
            if walk.mode != Mode::Edit {
                reopen(node, &own_names.left);
                let meta = meta_mut(node);
                let asked = SPENT
                    .iter()
                    .filter_map(|field| Some((key(field), remove(meta, field)?)))
                    .collect();
                walk.decisions.push(asked);
            }
            List {
                holder: node,
                pass: None,
                names: &mut own_names,
                prefix: format!("{of_branch}."),
            }
        }
        None => {
            if walk.mode != Mode::Edit {
                reopen_record(effect, list.holder, record_key);
            }
            List {
                holder: &mut *list.holder,
                pass: list.pass,
                names: &mut *list.names,
                prefix: format!("{record_key}.{of_branch}."),
            }
        }
    };
    let inner = in_effects(walk, effects, list, steps, own, load, None, &[])?;
    Ok([vec![Level::Branch { then }], inner].concat())
}

/// The record of *effect*, opened again; None if there is none.
fn reopen_record<'a>(effect: &Op, holder: &'a mut Dict, record_key: &str) -> Option<&'a mut Dict> {
    record(effect, holder, record_key)?;
    let record = dict_mut(dict_mut(meta_mut(holder), "unnamed"), record_key);
    record.insert(key("completed_at"), Value::None);
    record.insert(key("error"), Value::None);
    Some(record)
}

fn in_loop(
    walk: &mut Walk<'_>,
    effect: &Op,
    list: &mut List<'_>,
    record_key: &str,
    steps: &[&str],
    own: &str,
    load: &ChildLoader,
) -> Result<Option<Vec<Level>>, String> {
    let NodeKind::Control(Region::Loop { body, collect, .. }) = &effect.kind else {
        unreachable!("only a loop is given to in_loop");
    };
    let tree = is_parallel(effect);
    let Some(own_name) = &effect.name else {
        return in_unnamed_loop(walk, effect, tree, list, record_key, steps, own, load);
    };
    let loop_left = left_before(walk, list, record_key, own_name, own)?;
    let node = dict_mut(list.nodes_mut(), own_name);
    if tree && walk.mode != Mode::Edit && !loop_left.is_empty() {
        is_there(walk, node, steps, own, &loop_left)?;
        starts_again(walk, own, BEGAN_ON_LEFT)?;
        return Ok(None);
    }
    let ok = numbers(meta(node, "completed_passes"));
    let failed = numbers(meta(node, "failed_passes"));
    // Without those that are still there from before the loop began.
    let mut passes: Vec<u32> = node
        .iter()
        .filter(|(_, value)| value.as_dict().is_some())
        .filter_map(|(name, value)| Some((pass_number(name.as_str()?)?, name, value)))
        .filter(|(n, name, value)| {
            ok.contains(n) || failed.contains(n) || loop_left.get(*name) != Some(*value)
        })
        .map(|(n, _, _)| n)
        .collect();
    passes.sort_unstable();
    let iter = |n: &u32| format!("iter_{n}");
    let Some(n) = pass_number(steps[0]).filter(|n| passes.contains(n)) else {
        let there: Vec<String> = passes.iter().map(iter).collect();
        return Err(walk.error(format!(
            "There is no pass {} in {own}.{}",
            repr(steps[0]),
            there_are(&there, own)
        )));
    };
    let has_ended =
        |i: &u32| ok.contains(i) || (effect.on_error == OnError::Continue && failed.contains(i));
    if let (false, Some(behind)) = (tree, (0..n).find(|i| !has_ended(i))) {
        return Err(walk.error(format!(
            "The run never got to {own}.iter_{n}, because {own}.iter_{behind} didn't finish. \
             Start there."
        )));
    }
    let whole_pass = steps.len() == 1;
    if whole_pass && walk.mode != Mode::From {
        return Err(walk.error(format!(
            "{own}.{} is a pass. Only the value of a step can be set.",
            steps[0]
        )));
    }
    let mut level_keep = None;
    if walk.mode != Mode::Edit {
        // A failed pass that `on_error` let the loop go on after has ended, too.
        let passed_over = |i: &u32| effect.on_error != OnError::Fail && failed.contains(i);
        let keep: Vec<u32> = passes
            .iter()
            .copied()
            .filter(|i| match tree {
                true => *i != n && (ok.contains(i) || passed_over(i)),
                false => *i < n,
            })
            .collect();
        // A run that ended in here has dropped the passes that were left from before.
        let left_passes = loop_left
            .keys()
            .filter_map(|name| pass_number(name.as_str()?));
        let of_both: BTreeSet<u32> = passes.iter().copied().chain(left_passes).collect();
        for i in &of_both {
            if *i != n && !keep.contains(i) {
                walk.runs_again.insert(format!("{own}.{}", iter(i)));
                as_left(node, &iter(i), &loop_left);
                forget_records(node, &iter(i));
            }
        }
        let of_keep = |all: &[u32]| -> Vec<u32> {
            all.iter().copied().filter(|i| keep.contains(i)).collect()
        };
        let meta = meta_mut(node);
        if let (Some(Value::List(labels)), false) = (meta.get_mut(&key("pass_labels")), tree) {
            labels.truncate(n as usize);
        }
        meta.insert(key("completed_passes"), number_list(&of_keep(&ok)));
        if let Some(Value::List(_)) = get(meta, "finished_passes") {
            let finished = of_keep(&numbers(get(meta, "finished_passes")));
            meta.insert(key("finished_passes"), number_list(&finished));
        }
        let failed = of_keep(&failed);
        if failed.is_empty() {
            remove(meta, "failed_passes");
        } else {
            meta.insert(key("failed_passes"), number_list(&failed));
        }
        for spent in SPENT {
            remove(meta, spent);
        }
        as_left(node, "last", &loop_left);
        as_left(node, "collected", &loop_left);
        reopen(node, &loop_left);
        level_keep = tree.then_some(keep);
    } else if collect.is_some() {
        walk.notes.push(format!(
            "{own}.collected keeps the values from before the change."
        ));
    }
    let level = Level::Pass {
        pass: n,
        keep: level_keep,
    };
    let left = part(&loop_left, steps[0]);
    if whole_pass {
        walk.runs_again.insert(format!("{own}.{}", steps[0]));
        node.insert(key(steps[0]), Value::Dict(left));
        forget_records(node, steps[0]);
        let first = Level::Effect {
            at: 0,
            done: false,
            keep: None,
        };
        return Ok(Some(vec![level, first]));
    }
    let path = format!("{own}.{}", steps[0]);
    let body = region_ops(body);
    has_all_writes(walk, node, body, &[], "", &path)?;
    let list = List {
        holder: node,
        pass: Some(steps[0]),
        names: &mut Names::with(left),
        prefix: format!("{}.", steps[0]),
    };
    let inner = in_effects(walk, body, list, &steps[1..], &path, load, None, &[])?;
    Ok(Some([vec![level], inner].concat()))
}

#[allow(clippy::too_many_arguments)]
fn in_unnamed_loop(
    walk: &mut Walk<'_>,
    effect: &Op,
    tree: bool,
    list: &mut List<'_>,
    record_key: &str,
    steps: &[&str],
    own: &str,
    load: &ChildLoader,
) -> Result<Option<Vec<Level>>, String> {
    let what = format!("the loop without a name in {own}");
    let last = |holder: &Dict| {
        let entry = writes::last_write(writes_in(holder)?, record_key, steps[0])?;
        Some(writes::n(entry))
    };
    let (last, began) = (last(list.holder), loop_n(list.holder, record_key));
    let from_before = last.is_some_and(|last| last < began);
    if tree {
        is_there(walk, list.nodes(), steps, own, &Dict::new())?;
        starts_again(walk, &what, "its passes run at the same time")?;
        if from_before {
            return Err(walk.error(format!(
                "The run didn't get to {own}.{} again when {what} ran the last time. Start at a \
                 step that it got to then.",
                steps[0]
            )));
        }
        return Ok(None);
    }
    let pass = record(effect, list.holder, record_key).and_then(|record| get(record, "pass"));
    let Some(n) = pass.and_then(number) else {
        return Err(walk.error(format!(
            "The state doesn't say which pass of {what} was the last. Start at a step before the \
             loop, or give the loop a name and run it again."
        )));
    };
    if walk.mode != Mode::Edit {
        if let Some(record) = reopen_record(effect, list.holder, record_key) {
            let passes = get(record, "passes").and_then(number).unwrap_or(0).min(n);
            record.insert(key("passes"), Value::from(i64::from(passes)));
        }
        walk.notes.push(format!(
            "The passes of {what} write over each other. The run starts in the last one, pass {n}."
        ));
    }
    let NodeKind::Control(Region::Loop { body, .. }) = &effect.kind else {
        unreachable!("only a loop is given to in_unnamed_loop");
    };
    let list = List {
        holder: &mut *list.holder,
        pass: list.pass,
        names: &mut *list.names,
        prefix: format!("{record_key}.body."),
    };
    let inner = in_effects(walk, region_ops(body), list, steps, own, load, None, &[])?;
    if from_before && walk.mode != Mode::Edit {
        return Err(walk.error(format!(
            "The run didn't get to {own}.{} again in the last pass of {what}, pass {n}. Start at \
             a step that it got to in that pass.",
            steps[0]
        )));
    }
    let level = Level::Pass {
        pass: n,
        keep: None,
    };
    Ok(Some([vec![level], inner].concat()))
}

fn in_use(
    walk: &mut Walk<'_>,
    use_op: &UseOp,
    name: &str,
    node: &mut Dict,
    steps: &[&str],
    own: &str,
    load: &ChildLoader,
) -> Result<Option<Vec<Level>>, String> {
    let is_step = |name: &Value| !matches!(name.as_str(), Some("value" | "meta"));
    if !node.keys().any(is_step) {
        return Err(walk.error(format!(
            "The state has no steps of what {own} ran. With 'runtime.state.record_children: \
             true' a run records them. Start at {own}, or run it again with that setting."
        )));
    }
    if failed_before_its_steps(node) {
        return Err(walk.error(format!(
            "{own} failed before its first step. Start at {own}."
        )));
    }
    let child = load(use_op, name, node).map_err(|sentence| walk.error(sentence))?;
    let recorded = meta(node, "orchestration_sha256")
        .and_then(Value::as_str)
        .map(str::to_string);
    if child.sha256.is_some() && child.sha256 != recorded {
        return Err(walk.error(format!(
            "What {own} runs has changed since, or depends on values that aren't in the state. \
             Start at {own}."
        )));
    }
    if walk.mode == Mode::Edit {
        walk.notes.push(format!(
            "The value of {own} is still the one from before the change."
        ));
    }
    let region = group_region(&child.root);
    let load = child.load.as_ref();
    let inner = in_group(walk, region, node, steps, own, load, Dict::new())?;
    let level = Level::Child {
        sha256: child.sha256,
    };
    Ok(inner.map(|inner| [vec![level], inner].concat()))
}

fn has_redacted(value: &Value) -> bool {
    match value {
        Value::Str(text) => text.contains(electricity_redaction::REDACTED),
        Value::List(items) => items.iter().any(has_redacted),
        Value::Dict(dict) => dict.iter().any(|(k, v)| has_redacted(k) || has_redacted(v)),
        _ => false,
    }
}

/// The reflector's own `effects:`, which Python compiles as a group of this name.
const INNER: &str = "inner";

fn plans_of(node: &Dict) -> &[Value] {
    match meta(node, "iterations") {
        Some(Value::List(plans)) => plans,
        _ => &[],
    }
}

/// What a reflector planned before its last planning. In a loop without a name
/// it plans in the same node in each pass, and its planner may read what became
/// of the last plan.
fn earlier_plans(effect: &Op, nodes: &Dict) -> Vec<Value> {
    let (NodeKind::Leaf(leaf), Some(name)) = (&effect.kind, effect.name.as_deref()) else {
        return Vec::new();
    };
    match (leaf.as_ref(), get_dict(nodes, name)) {
        (LeafKind::Reflector(reflector), Some(node)) => {
            plans_of(node)[..Planning::last_of(reflector, node).first].to_vec()
        }
        _ => Vec::new(),
    }
}

/// `core/rewind.py::_Planning`: where the last planning of a reflector is on its
/// record. In a loop without a name, and after a `--resume`, the record also has
/// the plans of before.
struct Planning {
    /// The place of iteration 0.
    first: usize,
    iteration: usize,
    /// How many plans come before this one.
    records: usize,
}

impl Planning {
    fn last_of(reflector: &ReflectorOp, node: &Dict) -> Self {
        let plans = plans_of(node);
        let of = |plan: &Value, name: &str| get(plan.as_dict()?, name).cloned();
        let first = plans
            .iter()
            .rposition(|plan| of(plan, "i") == Some(Value::from(0)))
            .unwrap_or(0);
        let inner = get_dict(node, INNER).and_then(|inner| get_dict(inner, "meta"));
        let failed_inside = meta(node, "error")
            .and_then(Value::as_str)
            .is_some_and(|error| error.starts_with("inner_failed"));
        // The run ended while the planner was asked again for a refused plan.
        let asks_again = plans.last().is_some_and(|last| {
            let got_on = ["error", "stop", "plan_text"];
            is_truthy(of(last, "repairs").as_ref())
                && !got_on.iter().any(|name| is_truthy(of(last, name).as_ref()))
        });
        if finished_ok(inner) || failed_inside || asks_again {
            // It has a record. One of an older version may have none.
            let last = first.max(plans.len().saturating_sub(1));
            return Planning {
                first,
                iteration: last - first,
                records: last,
            };
        }
        // The run ended in this planning, which has no record yet.
        let records = plans.len();
        let iteration = records - first;
        let goes_on = plans.last().is_none_or(|last| {
            !is_truthy(of(last, "error").as_ref())
                && !is_truthy(of(last, "stop").as_ref())
                && plan_ended(last, get_dict(node, &reflector.generated_key))
                && iteration < reflector.max_iterations as usize
        });
        Planning {
            first: if goes_on { first } else { records },
            iteration: if goes_on { iteration } else { 0 },
            records,
        }
    }
}

/// `core/rewind.py::_has_its_planning`: an error if the state has lost what the
/// reflector had in its `inner` steps when the run got to the step in `plan`, or in
/// the last planning. Each planning runs in the same nodes, begins on what is there,
/// and its planner may read that.
fn has_its_planning(
    walk: &Walk<'_>,
    begun: &Planning,
    plan: Option<u32>,
    own: &str,
    left: &Dict,
) -> Result<(), String> {
    match plan {
        Some(plan) if begun.iteration > plan as usize => Err(walk.error(format!(
            "After plan {plan}, {own}{PLANNED_AGAIN}{own}.{INNER}. Start at {own}."
        ))),
        // The plans of before that aren't in what was left are of a run that --resume
        // took up.
        None if begun.iteration > 0 || begun.first > plans_of(left).len() => {
            Err(walk.error(format!(
                "The last planning of {own}{LEFT_IN_INNER}{own}.{INNER}, and wrote over it. \
                 Start at {own}."
            )))
        }
        _ => Ok(()),
    }
}

/// `core/rewind.py::_failed_before_its_steps`: whether what the `use` of *node* names was
/// refused. The steps that are there are then those of an earlier run of it.
fn failed_before_its_steps(node: &Dict) -> bool {
    is_truthy(meta(node, "error")) && matches!(meta(node, "inputs"), Some(Value::None))
}

/// `core/rewind.py::_why_not_in_plan`: why no run can start in the plan of *record*, or
/// None. If it never ran, what stands in its place is from another plan.
fn why_not_in_plan(record: &Dict, node: &Dict, max_effects: u32) -> Option<String> {
    let error = get(record, "error").and_then(Value::as_str).unwrap_or("");
    let refused = ["invalid_plan", "parse_failed"]
        .iter()
        .any(|kind| error.starts_with(kind));
    if refused || (error.starts_with("generated_exec_failed") && failed_before_its_steps(node)) {
        return Some(format!(
            "was refused{NEVER_RAN}: {}",
            error.trim_end_matches('.')
        ));
    }
    let no_steps = Some(format!("has no steps,{NEVER_RAN}"));
    if is_truthy(get(record, "stop")) {
        return match is_truthy(get(record, "done")) {
            true => Some(format!("said that it was done,{NEVER_RAN}")),
            false => no_steps,
        };
    }
    match get(get_dict(record, "parsed")?, "effects") {
        // Its `steps` would run instead, however many there are.
        effects if !is_truthy(effects) => no_steps,
        Some(Value::List(effects)) if effects.len() > max_effects as usize => {
            Some(format!("has {}{TOO_LONG}{max_effects}", effects.len()))
        }
        _ => None,
    }
}

fn in_reflector(
    walk: &mut Walk<'_>,
    reflector: &ReflectorOp,
    node: &mut Dict,
    steps: &[&str],
    own: &str,
    load: &ChildLoader,
    left: &Dict,
) -> Result<Vec<Level>, String> {
    meta_mut(node);
    let begun = Planning::last_of(reflector, node);
    let generated_key = reflector.generated_key.as_str();
    let left_plans = part(left, generated_key);
    let mut iterations: Vec<u32> = get_dict(node, generated_key)
        .into_iter()
        .flat_map(Dict::keys)
        .filter_map(|name| pass_number(name.as_str()?))
        .collect();
    iterations.sort_unstable();
    let only_a_step = |walk: &Walk<'_>, path: &str| {
        walk.error(format!(
            "{path} is a group of steps. Only the value of a step can be set."
        ))
    };

    let (k, planning, kept_plans, inner) = if steps[0] == INNER && get_dict(node, INNER).is_some() {
        let path = format!("{own}.{INNER}");
        let inner_node = dict_mut(node, INNER);
        let inner = if steps.len() == 1 {
            if walk.mode != Mode::From {
                return Err(only_a_step(walk, &path));
            }
            None
        } else {
            let left = part(left, INNER);
            in_group(
                walk,
                &reflector.inner,
                inner_node,
                &steps[1..],
                &path,
                load,
                left,
            )?
        };
        if inner.is_none() {
            as_left(node, INNER, left);
            walk.runs_again.insert(path);
        }
        (begun.iteration as u32, true, begun.records, inner)
    } else if steps[0] == generated_key && steps.len() > 1 {
        let place = format!("{own}.{generated_key}");
        let path = format!("{place}.{}", steps[1]);
        let k = pass_number(steps[1]).filter(|_| {
            get_dict(node, generated_key)
                .and_then(|generated| get_dict(generated, steps[1]))
                .is_some()
        });
        let Some(k) = k else {
            let there: Vec<String> = iterations.iter().map(|n| format!("iter_{n}")).collect();
            return Err(walk.error(format!(
                "There is no plan {} in {place}.{}",
                repr(steps[1]),
                there_are(&there, &place)
            )));
        };
        let at = begun.first + k as usize;
        let record = plans_of(node).get(at).and_then(Value::as_dict);
        let plan_node = part(&part(node, generated_key), steps[1]);
        let why =
            record.and_then(|record| why_not_in_plan(record, &plan_node, reflector.max_effects));
        if let Some(why) = why {
            return Err(walk.error(format!("The plan of {path} {why}. Start at {own}.")));
        }
        let plan = record
            .and_then(|record| get(record, "parsed"))
            .filter(|plan| plan.as_dict().is_some() && !has_redacted(plan))
            .cloned();
        let Some(plan) = plan else {
            return Err(walk.error(format!(
                "The state doesn't have all of the plan of {path}. Start at {own}."
            )));
        };
        let generated = dict_mut(node, generated_key);
        let inner = if steps.len() == 2 {
            if walk.mode != Mode::From {
                return Err(only_a_step(walk, &path));
            }
            None
        } else {
            let use_op = plan_use_op(reflector, plan, None);
            let plan_node = dict_mut(generated, steps[1]);
            in_use(walk, &use_op, steps[1], plan_node, &steps[2..], &path, load)?
        };
        if inner.is_none() {
            as_left(generated, steps[1], &left_plans);
            walk.runs_again.insert(path);
        }
        (k, false, at + 1, inner)
    } else {
        let inner = get_dict(node, INNER).map(|_| INNER.to_string());
        let there: Vec<String> = inner
            .into_iter()
            .chain(
                iterations
                    .iter()
                    .map(|n| format!("{generated_key}.iter_{n}")),
            )
            .collect();
        return Err(walk.error(format!(
            "There is no step {} in {own}.{}",
            repr(steps[0]),
            there_are(&there, own)
        )));
    };

    if walk.mode != Mode::Edit {
        has_its_planning(walk, &begun, (!planning).then_some(k), own, left)?;
        if let Some(Value::List(plans)) = meta_mut(node).get_mut(&key("iterations")) {
            plans.truncate(kept_plans);
        }
        if let Some(generated) = node
            .get_mut(&key(generated_key))
            .and_then(Value::as_dict_mut)
        {
            for n in iterations {
                if n > k || (planning && n == k) {
                    as_left(generated, &format!("iter_{n}"), &left_plans);
                    walk.runs_again
                        .insert(format!("{own}.{generated_key}.iter_{n}"));
                }
            }
        }
        reopen(node, left);
    }
    let level = Level::Iteration {
        iteration: k,
        planning,
    };
    Ok([vec![level], inner.unwrap_or_default()].concat())
}

/// `core/rewind.py::_milliseconds`: how long a step took, rounded as Python does.
fn milliseconds(meta: &Dict) -> i64 {
    let at = |name: &str| {
        let text = get(meta, name)?.as_str()?;
        chrono::DateTime::parse_from_rfc3339(text).ok()
    };
    let (Some(begin), Some(end)) = (at("created_at"), at("completed_at")) else {
        return 0;
    };
    let micros = (end - begin).num_microseconds().unwrap_or(0);
    let ms = (micros as f64 / 1e6 * 1000.0).round_ties_even() as i64;
    ms.max(0)
}

#[derive(Default)]
struct Reused {
    effects: i64,
    ms: i64,
    spent: indexmap::IndexMap<&'static str, Value>,
    steps: Vec<String>,
    /// See [`Walk::runs_again`].
    runs_again: BTreeSet<String>,
}

impl Reused {
    fn spend(&mut self, meta: &Dict) {
        for (field, value) in effect_totals_fields(meta) {
            let sum = match (self.spent.get(field), value) {
                (Some(Value::Float(sum)), Value::Float(n)) => Value::from(sum + n),
                (Some(Value::Int(IntValue::Small(sum))), Value::Int(IntValue::Small(n))) => {
                    Value::from(sum + n)
                }
                (_, value) => value,
            };
            self.spent.insert(field, sum);
        }
    }

    /// True if *node* is or holds an effect that finished.
    fn visit(&mut self, node: &Dict, path: &str) -> bool {
        if self.runs_again.contains(path) {
            return false;
        }
        let meta = get_dict(node, "meta");
        // Its `last` is one of its passes once more.
        let is_loop = meta.is_some_and(|meta| get(meta, "completed_passes").is_some());
        let mut inner = false;
        for (name, value) in node {
            let (Some(name), Some(value)) = (name.as_str(), value.as_dict()) else {
                continue;
            };
            if matches!(name, "meta" | "value" | "collected") || (is_loop && name == "last") {
                continue;
            }
            inner |= self.visit(value, &format!("{path}.{name}"));
        }
        let Some(meta) = meta.filter(|meta| is_truthy(get(meta, "completed_at"))) else {
            return inner;
        };
        self.effects += 1;
        self.spend(meta);
        if !inner {
            self.ms += milliseconds(meta);
            self.steps.push(path.to_string());
        }
        true
    }
}

/// `core/rewind.py::_what_is_reused`.
fn what_is_reused(
    root_name: &str,
    prime: &Dict,
    decisions: &[Dict],
    runs_again: BTreeSet<String>,
) -> (Value, Vec<String>) {
    let mut reused = Reused {
        runs_again,
        ..Reused::default()
    };
    for (name, node) in prime {
        if let (Some(name), Some(node)) = (name.as_str(), node.as_dict()) {
            if !matches!(name, "meta" | "value") {
                reused.visit(node, &format!("{root_name}.{name}"));
            }
        }
    }
    for spent in decisions {
        reused.spend(spent);
    }
    let mut totals = Dict::new();
    totals.insert(key("effects"), Value::from(reused.effects));
    totals.insert(key("ms"), Value::from(reused.ms));
    totals.insert(key("tokens_sent"), Value::from(0));
    totals.insert(key("tokens_received"), Value::from(0));
    for field in [
        "tokens_sent",
        "tokens_received",
        "tokens_cached_in",
        "tokens_cache_write",
        "cost_usd",
    ] {
        if let Some(sum) = reused.spent.shift_remove(field) {
            totals.insert(key(field), sum);
        }
    }
    (Value::Dict(totals), reused.steps)
}

/// `core/rewind.py::still_runs`: *document* without the steps, and the
/// questions, that a run from *cursor* reuses. A loop, a `use` and a reflector
/// on the way are left whole.
pub fn still_runs(document: &Value, cursor: &[Level]) -> Value {
    let Some(mut group) = document.as_dict().cloned() else {
        return document.clone();
    };
    let name = match is_truthy(get(&group, "effects")) {
        true => "effects",
        false => "steps",
    };
    let left = effects_still_run(get(&group, name), cursor);
    group.insert(key(name), left);
    Value::Dict(group)
}

fn effects_still_run(effects: Option<&Value>, cursor: &[Level]) -> Value {
    let (Some(Value::List(effects)), [Level::Effect { at, done, keep }, rest @ ..]) =
        (effects, cursor)
    else {
        return Value::List(Vec::new());
    };
    let left = effects.iter().enumerate().filter_map(|(i, effect)| {
        if i == *at {
            return (!done).then(|| effect_still_runs(effect, rest));
        }
        let runs = match keep {
            Some(keep) => !keep.contains(&i),
            None => i > *at,
        };
        runs.then(|| effect.clone())
    });
    Value::List(left.collect())
}

fn effect_still_runs(effect: &Value, inside: &[Level]) -> Value {
    match (effect.as_dict(), inside) {
        (Some(of), [Level::Branch { then }, rest @ ..]) => {
            let left = effects_still_run(get(of, branch_name(*then)), rest);
            let mut of = of.clone();
            for name in ["if", "then", "else"] {
                remove(&mut of, name);
            }
            of.insert(key(branch_name(*then)), left);
            Value::Dict(of)
        }
        (_, [Level::Effect { .. }, ..]) => still_runs(effect, inside),
        _ => effect.clone(),
    }
}

/// `core/rewind.py::kept_library_refs`: those of `runtime.library_refs` that the
/// reused steps have used. *saved* and *rewound* are the root's node before and
/// after [`rewind`].
pub fn kept_library_refs(entries: &[Value], saved: &Value, rewound: &Value) -> Vec<Value> {
    let mut before = LibraryRefs::default();
    before.visit(saved);
    let mut after = LibraryRefs::default();
    after.visit(rewound);
    let names =
        |refs: &LibraryRefs<'_>, entry: &Value| refs.found.iter().any(|pin| same_entry(entry, pin));
    entries
        .iter()
        .filter(|entry| entry.as_dict().is_some())
        .filter(|entry| names(&after, entry) || (after.hidden && !names(&before, entry)))
        .cloned()
        .collect()
}

/// The library entries that steps name, and whether a `use` that finished is
/// there without its own steps.
#[derive(Default)]
struct LibraryRefs<'a> {
    found: Vec<&'a Value>,
    hidden: bool,
}

impl<'a> LibraryRefs<'a> {
    fn visit(&mut self, node: &'a Value) {
        let Some(node) = node.as_dict() else {
            return;
        };
        let children: Vec<&Value> = node
            .iter()
            .filter(|(name, value)| {
                !matches!(name.as_str(), Some("meta" | "value" | "collected"))
                    && value.as_dict().is_some()
            })
            .map(|(_, value)| value)
            .collect();
        if let Some(meta) = get_dict(node, "meta") {
            self.found
                .extend(get(meta, "library_ref").filter(|pin| pin.as_dict().is_some()));
            self.hidden |= children.is_empty()
                && is_truthy(get(meta, "orchestration_sha256"))
                && is_truthy(get(meta, "completed_at"));
        }
        for child in children {
            self.visit(child);
        }
    }
}

/// What the run of [`until_error`] starts with.
pub enum Start<'a> {
    /// Its first step.
    Anew,
    /// `--resume`: the whole state, with the steps as they were saved.
    Saved(&'a Value),
    /// `--from` or `--set` at this step.
    At {
        from_path: &'a str,
        prime: &'a Value,
        cursor: &'a [Level],
    },
}

const BEFORE: &str = "before";

/// `core/rewind.py::until_error`: why no run can end after the step at *path*,
/// or None.
pub fn until_error(root: &Op, path: &str, start: &Start<'_>, load: &ChildLoader) -> Option<String> {
    let root_name = root.name.as_deref().unwrap_or("prime");
    let Some(steps) = steps_below(root_name, path) else {
        return Some(format!(
            "--until {path}: A step's path begins with '{root_name}.'"
        ));
    };
    let (cursor, node): (&[Level], Option<&Dict>) = match start {
        Start::At { prime, cursor, .. } => (cursor, prime.as_dict()),
        _ => (&[], None),
    };
    // What isn't reused has no node any more, or one that is open again.
    let done = node
        .and_then(|prime| meta_at(prime, path))
        .is_some_and(|meta| is_truthy(get(meta, "completed_at")));
    let region = group_region(root);
    let effects = group_effects(region);
    let there = There { node, load, done };
    let cleanup = cleanup_of(region);
    let mut problem = until_in_effects(effects, &steps, root_name, cursor, cleanup, there);
    if let (Some(BEFORE), Start::At { from_path, .. }) = (problem.as_deref(), start) {
        problem = Some(format!(
            "The run starts at {from_path}, so this step is reused and doesn't run."
        ));
    }
    let saved = match start {
        Start::Saved(state) => state.as_dict(),
        _ => None,
    };
    let prime = saved.and_then(|state| get_dict(state, root_name));
    if let (None, Some(state), Some(prime)) = (&problem, saved, prime) {
        let list = SavedList {
            holder: prime,
            nodes: prime,
            prefix: String::new(),
        };
        let scope = Scope {
            names: by_name(state).collect(),
            prime: HashMap::new(),
        };
        if resume_keeps(effects, &list, &steps, load, &scope, is_tree(region)) {
            problem = Some(
                "This step is finished in the saved state, and --resume doesn't run it again. \
                 Use --from to say where the run begins."
                    .to_string(),
            );
        }
    }
    problem.map(|problem| format!("--until {path}: {problem}"))
}

/// A [`List`] that is only read.
struct SavedList<'a> {
    holder: &'a Dict,
    nodes: &'a Dict,
    prefix: String,
}

/// What a loop can read, to find the list of its `each`.
#[derive(Clone, Default)]
struct Scope<'a> {
    names: HashMap<&'a str, &'a Value>,
    /// What is in `prime`.
    prime: HashMap<&'a str, &'a Value>,
}

impl<'a> Scope<'a> {
    /// `core/scope.py::scope_ctx`.
    fn with(&self, nodes: &'a Dict) -> Self {
        let mut scope = self.clone();
        scope.names.extend(by_name(nodes));
        scope.prime.extend(by_name(nodes));
        scope
    }

    /// `core/loop.py::collection_at`. Empty if there is no list.
    fn collection_at(&self, path: &str) -> &'a [Value] {
        let mut parts = path.split('.').filter(|part| !part.is_empty());
        let first = match parts.next() {
            Some("prime") => parts.next().and_then(|name| self.prime.get(name)),
            Some(name) => self.names.get(name),
            None => None,
        };
        let inside = |value: &'a Value, name| get(value.as_dict()?, name);
        match first.and_then(|first| parts.try_fold(*first, inside)) {
            Some(Value::List(items)) => items,
            _ => &[],
        }
    }
}

fn by_name(dict: &Dict) -> impl Iterator<Item = (&str, &Value)> {
    let with_name = |(name, value)| Some((Value::as_str(name)?, value));
    dict.iter().filter_map(with_name)
}

/// Whether an ordinary `--resume` reuses the step: it and all that comes before
/// it finished. *scope* is what is around the *effects* to read.
fn resume_keeps(
    effects: &[Op],
    list: &SavedList<'_>,
    steps: &[&str],
    load: &ChildLoader,
    scope: &Scope<'_>,
    tree: bool,
) -> bool {
    let scope = scope.with(list.nodes);
    let holds = |effect: &Op| names(effect).contains(steps[0]);
    let mut kept = false;
    for (index, effect) in effects.iter().enumerate() {
        if !effect.enabled || (tree && !holds(effect)) {
            continue;
        }
        let record_key = format!("{}{index}", list.prefix);
        let saved = saved_at(effect, list.holder, list.nodes, &record_key);
        let is_report = matches!(&effect.kind, NodeKind::Leaf(leaf) if matches!(leaf.as_ref(), LeafKind::Report(_)));
        if finished_ok(saved) {
            kept |= holds(effect);
        } else if holds(effect) {
            return saved.is_some_and(|meta| {
                resume_keeps_inside(effect, meta, list, &record_key, steps, load, &scope)
            });
        } else if !is_report {
            // What comes after it runs again, also another step of that name.
            let mut after = effects[index..].iter().filter(|effect| effect.enabled);
            return kept && !after.any(holds);
        }
    }
    kept
}

fn resume_keeps_inside(
    effect: &Op,
    meta: &Dict,
    list: &SavedList<'_>,
    record_key: &str,
    steps: &[&str],
    load: &ChildLoader,
    scope: &Scope<'_>,
) -> bool {
    let (node, rest) = match &effect.name {
        Some(name) => (get_dict(list.nodes, name), &steps[1..]),
        None => (None, steps),
    };
    if rest.is_empty() {
        return false;
    }
    let own = |prefix: String| {
        node.map(|node| SavedList {
            holder: node,
            nodes: node,
            prefix,
        })
    };
    match &effect.kind {
        NodeKind::Control(region @ Region::If { .. }) => {
            let Some(then) = taken_branch(meta) else {
                return false;
            };
            let of_branch = branch_name(then);
            let list = match node {
                Some(_) => own(format!("{of_branch}.")),
                None => Some(SavedList {
                    prefix: format!("{record_key}.{of_branch}."),
                    ..*list
                }),
            };
            let effects = reached(branch(region, then), meta);
            list.is_some_and(|list| resume_keeps(effects, &list, rest, load, scope, false))
        }
        NodeKind::Control(Region::Loop { body, spec, .. }) => {
            let (Some(node), Some(n)) = (node, pass_number(rest[0])) else {
                return false;
            };
            let tree = is_parallel(effect);
            let finished = numbers(get(
                meta,
                if tree {
                    "finished_passes"
                } else {
                    "completed_passes"
                },
            ));
            let Some(pass) = get_dict(node, rest[0]).filter(|_| rest.len() > 1) else {
                return false;
            };
            let mut scope = scope.clone();
            let mut items: &[Value] = &[];
            if let LoopSpec::Each {
                in_path, as_name, ..
            } = spec
            {
                items = scope.collection_at(in_path);
                scope.names.remove(as_name.as_str());
                let item = items.get(n as usize);
                scope
                    .names
                    .extend(item.map(|item| (as_name.as_str(), item)));
            }
            let in_turn = || (0..n).all(|i| finished.contains(&i));
            let is_each = matches!(spec, LoopSpec::Each { .. });
            let is_same = |(digest, item): (&Value, &Value)| {
                digest.as_str().is_some() && *digest == item_digest(item)
            };
            // A pass runs again if another item is at its place now. In a loop whose passes run
            // in turn, so do all after it.
            let is_kept = match (tree, get(meta, "item_digests")) {
                (true, Some(Value::List(digests))) => {
                    let mut passes = digests.iter().zip(items);
                    passes.nth(n as usize).is_some_and(is_same)
                }
                (true, _) => false,
                (false, Some(Value::List(digests))) if is_each => {
                    let same = digests.iter().zip(items).take_while(|pass| is_same(*pass));
                    in_turn() && same.count() > n as usize
                }
                (false, _) => in_turn(),
            };
            if !is_kept {
                return false;
            }
            let list = SavedList {
                holder: node,
                nodes: pass,
                prefix: format!("{}.", rest[0]),
            };
            finished.contains(&n)
                || resume_keeps(region_ops(body), &list, &rest[1..], load, &scope, false)
        }
        NodeKind::Control(region) => {
            effect.resume_mode != ResumeMode::Restart
                && own(String::new()).is_some_and(|list| {
                    let tree = is_tree(region);
                    resume_keeps(group_effects(region), &list, rest, load, scope, tree)
                })
        }
        NodeKind::Leaf(leaf) => {
            let (LeafKind::Use(use_op), Some(name)) = (leaf.as_ref(), &effect.name) else {
                return false;
            };
            if use_op.resume_mode == ResumeMode::Restart {
                return false;
            }
            let Some(Ok(child)) = node.map(|node| load(use_op, name, node)) else {
                return false;
            };
            if child.sha256.as_deref() != get(meta, "orchestration_sha256").and_then(Value::as_str)
            {
                return false;
            }
            own(String::new()).is_some_and(|list| {
                let region = group_region(&child.root);
                let load = child.load.as_ref();
                let mut scope = Scope::default();
                scope
                    .names
                    .extend(get(meta, "inputs").map(|inputs| ("input", inputs)));
                resume_keeps(
                    group_effects(region),
                    &list,
                    rest,
                    load,
                    &scope,
                    is_tree(region),
                )
            })
        }
    }
}

/// `core/rewind.py::_There`: what the state that the run starts with has where `--until` is
/// looked for.
#[derive(Clone, Copy)]
struct There<'a> {
    node: Option<&'a Dict>,
    load: &'a ChildLoader,
    /// The step itself finished.
    done: bool,
}

impl There<'_> {
    fn inside(self, name: &str) -> Self {
        There {
            node: self.node.and_then(|node| get_dict(node, name)),
            ..self
        }
    }
}

fn until_in_effects(
    effects: &[Op],
    steps: &[&str],
    path: &str,
    cursor: &[Level],
    cleanup: &[Op],
    there: There<'_>,
) -> Option<String> {
    let name = steps[0];
    let mut problem = None;
    let mut found = false;
    for (index, effect) in effects.iter().enumerate() {
        if names(effect).contains(name) {
            found = true;
            problem = until_at(effect, index, steps, path, cursor, there);
            problem.as_ref()?;
        }
    }
    if found {
        return problem;
    }
    if names_of_ops(cleanup).contains(name) {
        return Some(format!(
            "{path}.{name} is in a 'finally:', which always runs at the end. Name a step before \
             it."
        ));
    }
    let listed: Vec<String> = names_of_ops(effects)
        .iter()
        .map(|name| format!("{path}.{name}"))
        .collect();
    Some(format!(
        "There is no step {} in {path}. There are: {}.",
        repr(name),
        listed.join(", ")
    ))
}

fn until_at(
    effect: &Op,
    index: usize,
    steps: &[&str],
    path: &str,
    cursor: &[Level],
    there: There<'_>,
) -> Option<String> {
    let named = effect.name.is_some();
    let own = match named {
        true => format!("{path}.{}", steps[0]),
        false => path.to_string(),
    };
    if !effect.enabled {
        return Some(format!(
            "{path}.{} is disabled, so it never runs.",
            steps[0]
        ));
    }
    let is_the_step = named && steps.len() == 1;
    let mut inside: &[Level] = &[];
    if let Some(Level::Effect {
        at,
        done: was_set,
        keep,
    }) = cursor.first()
    {
        if index == *at {
            if *was_set {
                return (!is_the_step).then(|| BEFORE.to_string());
            }
            inside = &cursor[1..];
        } else if keep
            .as_ref()
            .map_or(index < *at, |keep| keep.contains(&index))
        {
            return Some(BEFORE.to_string());
        }
    }
    if is_the_step {
        return None;
    }
    let (rest, there) = match named {
        true => (&steps[1..], there.inside(steps[0])),
        false => (steps, there),
    };
    match &effect.kind {
        NodeKind::Control(region @ Region::If { then_, else_, .. }) => {
            if let Some(Level::Branch { then }) = inside.first() {
                let effects = branch(region, *then);
                if !names_of_ops(effects).contains(rest[0]) {
                    return Some(format!(
                        "The run is in the '{}' branch of {own}, without this step.",
                        branch_name(*then)
                    ));
                }
                return until_in_effects(effects, rest, &own, &inside[1..], &[], there);
            }
            let both = [region_ops(then_), else_.as_deref().map_or(&[], region_ops)];
            // Both branches can have a group of this name, and the path fits one of them.
            let mut problem = None;
            for effects in both {
                if names_of_ops(effects).contains(rest[0]) {
                    problem = until_in_effects(effects, rest, &own, &[], &[], there);
                    problem.as_ref()?;
                }
            }
            problem.or_else(|| until_in_effects(&both.concat(), rest, &own, &[], &[], there))
        }
        NodeKind::Control(Region::Loop { body, .. }) => {
            let body = region_ops(body);
            if !named {
                // It is written in each pass.
                let there = There {
                    done: false,
                    ..there
                };
                return until_in_effects(body, rest, &own, &[], &[], there);
            }
            let Some(n) = pass_number(rest[0]).filter(|_| rest.len() > 1) else {
                let first = names_of_ops(body).into_iter().next().unwrap_or_default();
                return Some(format!(
                    "Name a step in a pass of the loop {own}, as in {own}.iter_0.{first}."
                ));
            };
            let mut inner: &[Level] = &[];
            if let Some(Level::Pass { pass, keep }) = inside.first() {
                if keep.as_ref().map_or(n < *pass, |keep| keep.contains(&n)) {
                    return Some(BEFORE.to_string());
                }
                if n == *pass {
                    inner = &inside[1..];
                }
            }
            let here = format!("{own}.{}", rest[0]);
            let there = there.inside(rest[0]);
            until_in_effects(body, &rest[1..], &here, inner, &[], there)
        }
        NodeKind::Control(region) => until_in_effects(
            group_effects(region),
            rest,
            &own,
            inside,
            cleanup_of(region),
            there,
        ),
        NodeKind::Leaf(leaf) => match leaf.as_ref() {
            LeafKind::Use(use_op) => {
                // Where the run doesn't start in it, what it will run isn't known yet.
                let node = there.node.filter(|_| !inside.is_empty())?;
                let child = (there.load)(use_op, steps[0], node).ok()?;
                let region = group_region(&child.root);
                let there = There {
                    load: child.load.as_ref(),
                    ..there
                };
                let effects = group_effects(region);
                until_in_effects(effects, rest, &own, &inside[1..], cleanup_of(region), there)
            }
            LeafKind::Reflector(_) => there.done.then(|| BEFORE.to_string()),
            _ => Some(format!("{own} is one step, with no steps in it.")),
        },
    }
}
