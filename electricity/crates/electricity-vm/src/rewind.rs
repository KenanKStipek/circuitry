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
use crate::exec::unnamed::FROM_EARLIER_STEP;
use crate::frame::same_entry;
use crate::totals::effect_totals_fields;
use electricity_bytecode::{
    LeafKind, LoopFlow, LoopSpec, NodeKind, OnError, Op, ReflectorOp, Region, ResumeMode, UseOp,
};
use electricity_value::{Dict, IntValue, Value};
use std::collections::BTreeSet;
use std::rc::Rc;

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
    /// They are the steps of an `if` or a loop without a name.
    in_unnamed: bool,
    /// What the keys of the records begin with.
    prefix: String,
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

/// `core/resume.py::effect_completed_ok` for a node's `meta`, or a record.
pub(crate) fn finished_ok(meta: Option<&Dict>) -> bool {
    meta.is_some_and(|meta| is_truthy(get(meta, "completed_at")) && !is_truthy(get(meta, "error")))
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

/// `core/rewind.py::rewind`. *prime* is the node of *root* as an earlier run
/// saved it.
pub fn rewind(
    root: &Op,
    prime: &Value,
    from_path: Option<&str>,
    set_values: &[(String, Value)],
    load: &ChildLoader,
    now: &str,
) -> Result<Rewound, String> {
    if from_path.is_none() && set_values.len() > 1 {
        return Err("More than one --set needs --from, which says where the run begins.".into());
    }
    let root_name = root.name.as_deref().unwrap_or("prime");
    let Some(mut prime) = prime.as_dict().cloned() else {
        return Err("The saved state has no steps in it.".into());
    };
    let mut notes = Vec::new();
    let mut decisions = Vec::new();
    let mut cursor = Vec::new();

    let first_mode = if from_path.is_none() {
        Mode::Set
    } else {
        Mode::Edit
    };
    let starts = set_values
        .iter()
        .map(|(path, value)| ("--set", path.as_str(), first_mode, Some(value)))
        .chain(from_path.map(|path| ("--from", path, Mode::From, None)));
    for (option, path, mode, value) in starts {
        let mut walk = Walk {
            option,
            path,
            now,
            mode,
            value,
            notes: &mut notes,
            decisions: &mut decisions,
        };
        let Some(steps) = steps_below(root_name, path) else {
            let reached = reached_names(effects_of(root), &prime);
            return Err(walk.error(format!(
                "A step's path begins with '{root_name}.'{}",
                there_are(&reached, root_name)
            )));
        };
        let region = group_region(root);
        let levels = in_group(&mut walk, region, &mut prime, &steps, root_name, load)?;
        if mode != Mode::Edit {
            cursor = levels;
        }
    }
    if let Some(from_path) = from_path {
        for (path, _) in set_values {
            if !is_edited(&prime, path) {
                return Err(format!(
                    "--set {path}: The run starts at {from_path}, and this step comes after it \
                     or is it. Set a step before it."
                ));
            }
        }
    }
    let (reused, steps) = what_is_reused(root_name, &prime, &decisions);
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

fn is_edited(prime: &Dict, path: &str) -> bool {
    meta_at(prime, path).and_then(|meta| get(meta, "edited")) == Some(&Value::Bool(true))
}

/// A container on the way to the step hasn't finished yet.
fn reopen(node: &mut Dict) {
    meta_mut(node);
    node.insert(key("value"), Value::None);
    let meta = meta_mut(node);
    meta.insert(key("completed_at"), Value::None);
    meta.insert(key("error"), Value::None);
    remove(meta, "finally_error");
}

fn reached_names(effects: &[Op], nodes: &Dict) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    for effect in effects {
        for name in names(effect) {
            if was_reached(get(nodes, &name)) && !found.contains(&name) {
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

/// `core/resume.py::is_from_earlier_step`.
fn is_from_earlier_step(node: Option<&Value>) -> bool {
    node.and_then(Value::as_dict)
        .and_then(|node| meta(node, FROM_EARLIER_STEP))
        == Some(&Value::Bool(true))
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

fn in_group(
    walk: &mut Walk<'_>,
    region: &Region,
    node: &mut Dict,
    steps: &[&str],
    path: &str,
    load: &ChildLoader,
) -> Result<Vec<Level>, String> {
    let finished = finished_ok(get_dict(node, "meta"));
    let effects = group_effects(region);
    let cleanup = cleanup_of(region);
    if walk.mode != Mode::Edit {
        reopen(node);
        let kept = names_of_ops(effects);
        for name in names_of_ops(cleanup).difference(&kept) {
            remove(node, name);
        }
    }
    let list = List {
        holder: node,
        pass: None,
        in_unnamed: false,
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
    let index = position(walk, effects, &list, name, path, cleanup)?;
    let effect = &effects[index];
    let record_key = format!("{}{index}", list.prefix);
    let mut keep = None;
    if walk.mode != Mode::Edit && effect.name.is_none() {
        for inner_name in names(effect) {
            if is_from_earlier_step(get(list.nodes(), &inner_name)) {
                let node = dict_mut(list.nodes_mut(), &inner_name);
                remove(meta_mut(node), FROM_EARLIER_STEP);
            }
        }
    }

    if walk.mode != Mode::Edit {
        let others: Vec<usize> = match tree_finished {
            None => (index + 1..effects.len()).collect(),
            Some(finished) => {
                let kept: Vec<usize> = (0..effects.len())
                    .filter(|i| {
                        *i != index
                            && (finished
                                || finished_ok(saved(&effects[*i], &list, &list.record_key(*i))))
                    })
                    .collect();
                let others = (0..effects.len())
                    .filter(|i| *i != index && !kept.contains(i))
                    .collect();
                keep = Some(kept);
                others
            }
        };
        let kept = names_without(effects, &others);
        for i in others {
            drop_effect(&mut list, &effects[i], i, &kept);
        }
    }
    let level = |done: bool| Level::Effect {
        at: index,
        done,
        keep: keep.clone(),
    };

    if let Some(inner) = inside(walk, effect, &mut list, &record_key, steps, path, load)? {
        return Ok([vec![level(false)], inner].concat());
    }
    if walk.mode == Mode::From {
        let kept = names_without(effects, &[index]);
        let earlier = earlier_plans(effect, list.nodes());
        drop_effect(&mut list, effect, index, &kept);
        if !earlier.is_empty() {
            let node = dict_mut(list.nodes_mut(), name);
            node.insert(key("value"), Value::None);
            meta_mut(node).insert(key("iterations"), Value::List(earlier));
        }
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
    let step = dict_mut(list.nodes_mut(), name);
    meta_mut(step);
    step.insert(key("value"), walk.value.cloned().unwrap_or(Value::None));
    let meta = meta_mut(step);
    meta.insert(key("edited"), Value::Bool(true));
    meta.insert(key("error"), Value::None);
    if !is_truthy(get(meta, "completed_at")) {
        meta.insert(key("completed_at"), key(walk.now));
    }
    Ok(vec![level(true)])
}

/// The names that all of *effects* but those at *left_out* write.
fn names_without(effects: &[Op], left_out: &[usize]) -> BTreeSet<String> {
    let mut all = BTreeSet::new();
    for (i, effect) in effects.iter().enumerate() {
        if !left_out.contains(&i) {
            all.extend(names(effect));
        }
    }
    all
}

fn drop_effect(list: &mut List<'_>, effect: &Op, index: usize, kept: &BTreeSet<String>) {
    for dropped in names(effect).difference(kept) {
        remove(list.nodes_mut(), dropped);
    }
    let record_key = list.record_key(index);
    forget_records(list.holder, &record_key);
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
) -> Result<usize, String> {
    let places: Vec<usize> = (0..effects.len())
        .filter(|i| names(&effects[*i]).contains(name))
        .collect();
    let nodes = list.nodes();
    let reached = there_are(&reached_names(effects, nodes), path);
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
    // An earlier step has the same name, and the run got only to that one.
    let is_of_earlier = |index: usize| {
        (!list.in_unnamed && is_from_earlier_step(get(nodes, name)))
            || places.iter().take_while(|i| **i < index).any(|i| {
                let record = record(&effects[*i], list.holder, &list.record_key(*i));
                record.is_some_and(|record| run_ended_in(&effects[*i], record))
            })
    };
    let found = places.iter().rev().find(|index| {
        let effect = &effects[**index];
        effect.enabled
            && (effect.name.is_none() || !is_of_earlier(**index))
            && was_reached(get(nodes, name))
            && ran_it(effect, list, &list.record_key(**index), name)
    });
    if let Some(index) = found {
        return Ok(*index);
    }
    if !places.iter().any(|i| effects[*i].enabled) {
        return Err(walk.error(format!("{path}.{name} is disabled, so it never runs.")));
    }
    Err(walk.error(format!("The run never got to {path}.{name}.{reached}")))
}

/// False if *effect* is an unnamed `if` that is known to have taken another
/// branch than the one that *name* is in, or to have ended before it.
fn ran_it(effect: &Op, list: &List<'_>, record_key: &str, name: &str) -> bool {
    let NodeKind::Control(region @ Region::If { .. }) = &effect.kind else {
        return true;
    };
    if effect.name.is_some() {
        return true;
    }
    let Some(record) = record(effect, list.holder, record_key) else {
        return true;
    };
    taken_branch(record)
        .is_some_and(|then| names_of_ops(reached(branch(region, then), record)).contains(name))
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

/// `core/rewind.py::_run_ended_in`: *effect* is an unnamed `if` or loop with this
/// *record*. It may have passed over an error if its `on_error` says so.
fn run_ended_in(effect: &Op, record: &Dict) -> bool {
    let failed = is_truthy(get(record, "error")) && effect.on_error == OnError::Fail;
    failed || !is_truthy(get(record, "completed_at"))
}

/// The `meta` of what an earlier run saved of *effect*, or its record.
fn saved<'a>(effect: &Op, list: &'a List<'_>, record_key: &str) -> Option<&'a Dict> {
    match &effect.name {
        Some(name) => get_dict(get_dict(list.nodes(), name)?, "meta"),
        None => record(effect, list.holder, record_key),
    }
}

fn forget_records(holder: &mut Dict, record_key: &str) {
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
    if restarts && walk.mode != Mode::Edit {
        starts_again(walk, &own, "it has 'resume: restart'")?;
        return Ok(None);
    }
    let node = dict_mut(list.nodes_mut(), steps[0]);
    let levels = match &effect.kind {
        NodeKind::Control(region) => in_group(walk, region, node, rest, &own, load)?,
        NodeKind::Leaf(leaf) => match leaf.as_ref() {
            LeafKind::Use(use_op) => in_use(walk, use_op, steps[0], node, rest, &own, load)?,
            LeafKind::Reflector(reflector) => {
                in_reflector(walk, reflector, node, rest, &own, load)?
            }
            _ => return Err(walk.error(format!("{own} is one step, with no steps in it."))),
        },
    };
    Ok(Some(levels))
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
        let nodes = match &effect.name {
            Some(own_name) => dict_mut(list.nodes_mut(), own_name),
            None => list.nodes_mut(),
        };
        return Err(walk.error(format!(
            "The run took the '{}' branch of {own}, and {} is in '{}'.{}",
            branch_name(then),
            repr(name),
            branch_name(!then),
            there_are(&reached_names(effects, nodes), own)
        )));
    }
    let of_branch = branch_name(then);
    let list = match &effect.name {
        Some(own_name) => {
            let node = dict_mut(list.nodes_mut(), own_name);
            if walk.mode != Mode::Edit {
                reopen(node);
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
                in_unnamed: false,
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
                in_unnamed: true,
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
    let NodeKind::Control(Region::Loop {
        spec,
        flow,
        body,
        collect,
        ..
    }) = &effect.kind
    else {
        unreachable!("only a loop is given to in_loop");
    };
    let tree = *flow == LoopFlow::Tree && matches!(spec, LoopSpec::Each { .. });
    let Some(own_name) = &effect.name else {
        return in_unnamed_loop(walk, effect, tree, list, record_key, steps, own, load);
    };
    let node = dict_mut(list.nodes_mut(), own_name);
    let mut passes: Vec<u32> = node
        .iter()
        .filter(|(_, value)| value.as_dict().is_some())
        .filter_map(|(name, _)| pass_number(name.as_str()?))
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
    let whole_pass = steps.len() == 1;
    if whole_pass && walk.mode != Mode::From {
        return Err(walk.error(format!(
            "{own}.{} is a pass. Only the value of a step can be set.",
            steps[0]
        )));
    }
    let mut level_keep = None;
    if walk.mode != Mode::Edit {
        let finished = finished_ok(get_dict(node, "meta"));
        let ok = numbers(meta(node, "completed_passes"));
        let failed = numbers(meta(node, "failed_passes"));
        let keep: Vec<u32> = passes
            .iter()
            .copied()
            .filter(|i| match tree {
                true => *i != n && (ok.contains(i) || (finished && failed.contains(i))),
                false => *i < n,
            })
            .collect();
        for i in &passes {
            if *i != n && !keep.contains(i) {
                remove(node, &iter(i));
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
        let failed = of_keep(&failed);
        if failed.is_empty() {
            remove(meta, "failed_passes");
        } else {
            meta.insert(key("failed_passes"), number_list(&failed));
        }
        for spent in SPENT {
            remove(meta, spent);
        }
        remove(node, "last");
        remove(node, "collected");
        reopen(node);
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
    if whole_pass {
        node.insert(key(steps[0]), Value::Dict(Dict::new()));
        forget_records(node, steps[0]);
        let first = Level::Effect {
            at: 0,
            done: false,
            keep: None,
        };
        return Ok(Some(vec![level, first]));
    }
    let list = List {
        holder: node,
        pass: Some(steps[0]),
        in_unnamed: false,
        prefix: format!("{}.", steps[0]),
    };
    let path = format!("{own}.{}", steps[0]);
    let body = region_ops(body);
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
    if tree {
        starts_again(walk, &what, "its passes run at the same time")?;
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
            if get(record, "passes").and_then(number).unwrap_or(0) > n {
                record.insert(key("passes"), Value::from(i64::from(n)));
            }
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
        in_unnamed: true,
        prefix: format!("{record_key}.body."),
    };
    let inner = in_effects(walk, region_ops(body), list, steps, own, load, None, &[])?;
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
) -> Result<Vec<Level>, String> {
    let is_step = |name: &Value| !matches!(name.as_str(), Some("value" | "meta"));
    if !node.keys().any(is_step) {
        return Err(walk.error(format!(
            "The state has no steps of what {own} ran. With 'runtime.state.record_children: \
             true' a run records them. Start at {own}, or run it again with that setting."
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
    let inner = in_group(walk, region, node, steps, own, child.load.as_ref())?;
    let level = Level::Child {
        sha256: child.sha256,
    };
    Ok([vec![level], inner].concat())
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
        if finished_ok(inner) || failed_inside {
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

fn in_reflector(
    walk: &mut Walk<'_>,
    reflector: &ReflectorOp,
    node: &mut Dict,
    steps: &[&str],
    own: &str,
    load: &ChildLoader,
) -> Result<Vec<Level>, String> {
    meta_mut(node);
    let begun = Planning::last_of(reflector, node);
    let generated_key = reflector.generated_key.as_str();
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
            remove(node, INNER);
            Vec::new()
        } else {
            in_group(walk, &reflector.inner, inner_node, &steps[1..], &path, load)?
        };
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
        let plan = plans_of(node)
            .get(at)
            .and_then(Value::as_dict)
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
            remove(generated, steps[1]);
            Vec::new()
        } else {
            let use_op = plan_use_op(reflector, plan, None);
            let plan_node = dict_mut(generated, steps[1]);
            in_use(walk, &use_op, steps[1], plan_node, &steps[2..], &path, load)?
        };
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
        if let Some(Value::List(plans)) = meta_mut(node).get_mut(&key("iterations")) {
            plans.truncate(kept_plans);
        }
        if let Some(generated) = node
            .get_mut(&key(generated_key))
            .and_then(Value::as_dict_mut)
        {
            for n in iterations {
                if n > k || (planning && n == k) {
                    remove(generated, &format!("iter_{n}"));
                }
            }
        }
        reopen(node);
    }
    let level = Level::Iteration {
        iteration: k,
        planning,
    };
    Ok([vec![level], inner].concat())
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
fn what_is_reused(root_name: &str, prime: &Dict, decisions: &[Dict]) -> (Value, Vec<String>) {
    let mut reused = Reused::default();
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
    /// `--resume`: the steps as they were saved.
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
    let (cursor, done): (&[Level], bool) = match start {
        // What isn't reused has no node any more, or one that is open again.
        Start::At { prime, cursor, .. } => (
            cursor,
            prime
                .as_dict()
                .and_then(|prime| meta_at(prime, path))
                .is_some_and(|meta| is_truthy(get(meta, "completed_at"))),
        ),
        _ => (&[], false),
    };
    let region = group_region(root);
    let effects = group_effects(region);
    let mut problem =
        until_in_effects(effects, &steps, root_name, cursor, cleanup_of(region), done);
    if let (Some(BEFORE), Start::At { from_path, .. }) = (problem.as_deref(), start) {
        problem = Some(format!(
            "The run starts at {from_path}, so this step is reused and doesn't run."
        ));
    }
    if let (None, Start::Saved(Value::Dict(prime))) = (&problem, start) {
        let list = SavedList {
            holder: prime,
            nodes: prime,
            prefix: String::new(),
        };
        if resume_keeps(effects, &list, &steps, load, is_tree(region)) {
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

/// Whether an ordinary `--resume` reuses the step: it and all that comes before
/// it finished.
fn resume_keeps(
    effects: &[Op],
    list: &SavedList<'_>,
    steps: &[&str],
    load: &ChildLoader,
    tree: bool,
) -> bool {
    for (index, effect) in effects.iter().enumerate() {
        let holds = names(effect).contains(steps[0]);
        if !effect.enabled || (tree && !holds) {
            continue;
        }
        let record_key = format!("{}{index}", list.prefix);
        let saved = match &effect.name {
            Some(name) => get_dict(list.nodes, name).and_then(|node| get_dict(node, "meta")),
            None => record(effect, list.holder, &record_key),
        };
        let is_report = matches!(&effect.kind, NodeKind::Leaf(leaf) if matches!(leaf.as_ref(), LeafKind::Report(_)));
        match (finished_ok(saved), holds) {
            (true, true) => return true,
            (false, true) => {
                return saved.is_some_and(|meta| {
                    resume_keeps_inside(effect, meta, list, &record_key, steps, load)
                });
            }
            (false, false) if !is_report => return false,
            _ => {}
        }
    }
    false
}

fn resume_keeps_inside(
    effect: &Op,
    meta: &Dict,
    list: &SavedList<'_>,
    record_key: &str,
    steps: &[&str],
    load: &ChildLoader,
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
            list.is_some_and(|list| resume_keeps(effects, &list, rest, load, false))
        }
        NodeKind::Control(Region::Loop {
            flow, spec, body, ..
        }) => {
            let tree = *flow == LoopFlow::Tree && matches!(spec, LoopSpec::Each { .. });
            let (Some(node), Some(n), false) = (node, pass_number(rest[0]), tree) else {
                return false;
            };
            let finished = numbers(get(meta, "completed_passes"));
            let Some(pass) = get_dict(node, rest[0]).filter(|_| rest.len() > 1) else {
                return false;
            };
            if (0..n).any(|i| !finished.contains(&i)) {
                return false;
            }
            let list = SavedList {
                holder: node,
                nodes: pass,
                prefix: format!("{}.", rest[0]),
            };
            finished.contains(&n) || resume_keeps(region_ops(body), &list, &rest[1..], load, false)
        }
        NodeKind::Control(region) => {
            effect.resume_mode != ResumeMode::Restart
                && own(String::new()).is_some_and(|list| {
                    resume_keeps(group_effects(region), &list, rest, load, is_tree(region))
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
                resume_keeps(group_effects(region), &list, rest, load, is_tree(region))
            })
        }
    }
}

fn until_in_effects(
    effects: &[Op],
    steps: &[&str],
    path: &str,
    cursor: &[Level],
    cleanup: &[Op],
    done: bool,
) -> Option<String> {
    let name = steps[0];
    let mut problem = None;
    let mut found = false;
    for (index, effect) in effects.iter().enumerate() {
        if names(effect).contains(name) {
            found = true;
            problem = until_at(effect, index, steps, path, cursor, done);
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
    let there: Vec<String> = names_of_ops(effects)
        .iter()
        .map(|name| format!("{path}.{name}"))
        .collect();
    Some(format!(
        "There is no step {} in {path}. There are: {}.",
        repr(name),
        there.join(", ")
    ))
}

fn until_at(
    effect: &Op,
    index: usize,
    steps: &[&str],
    path: &str,
    cursor: &[Level],
    done: bool,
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
    let rest = if named { &steps[1..] } else { steps };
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
                return until_in_effects(effects, rest, &own, &inside[1..], &[], done);
            }
            let both = [region_ops(then_), else_.as_deref().map_or(&[], region_ops)];
            for effects in both {
                if names_of_ops(effects).contains(rest[0]) {
                    return until_in_effects(effects, rest, &own, &[], &[], done);
                }
            }
            until_in_effects(&both.concat(), rest, &own, &[], &[], done)
        }
        NodeKind::Control(Region::Loop { body, .. }) => {
            let body = region_ops(body);
            if !named {
                return until_in_effects(body, rest, &own, &[], &[], false);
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
            until_in_effects(body, &rest[1..], &here, inner, &[], done)
        }
        NodeKind::Control(region) => until_in_effects(
            group_effects(region),
            rest,
            &own,
            inside,
            cleanup_of(region),
            done,
        ),
        NodeKind::Leaf(leaf) => match leaf.as_ref() {
            LeafKind::Use(_) | LeafKind::Reflector(_) => done.then(|| BEFORE.to_string()),
            _ => Some(format!("{own} is one step, with no steps in it.")),
        },
    }
}
