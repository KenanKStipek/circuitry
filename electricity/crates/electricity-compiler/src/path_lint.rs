//! Warnings about paths of state that read nothing, or not what they look
//! like (#1095): ports `core/path_lint.py`, whose module docstring lists them.
//! [`StatePaths`] knows every named step of a document and where it is, and
//! follows a path from where it is written. A name that it doesn't know, or
//! that two steps have, gets no warning. A name that nothing in the document
//! can have written, and one that puts a whole step into a text (#1231), are
//! looked for only where a text is rendered ([`reads`]), never in the words
//! around a tag.

use crate::compile::params::{param_reference, reference_path_only};
use crate::compose::{
    all_effect_names, effect_is_text_producing, flow_or_strategy, inline_as_written, is_tree_flow,
    partial_references, tree_container_label,
};
use crate::finding::{Code, Correction, Finding};
use crate::state_ns::{
    NAMESPACES, declared_input_names, is_truthy, iter_template_strings, nested_strings,
};
use electricity_pyre::is_py_word_char;
use electricity_value::difflib::close_names;
use electricity_value::pycompat::py_strip;
use electricity_value::{Dict, Value};
use regex::Regex;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::ops::Range;
use std::sync::LazyLock;

/// `core/path_lint.py::CHILD_KEYS` -- deliberately narrower than
/// `structural.rs`'s own `CHILD_KEYS`: a legacy top-level `steps:` is
/// handled once, by `lint.rs`'s `lint_effects_or_steps`, not walked as a
/// nested child key too.
pub(crate) const CHILD_KEYS: [&str; 5] = ["effects", "then", "else", "body", "finally"];

/// `core/path_lint.py::_ITER_SEGMENT`. `\d` (not `[0-9]`) to match Python's
/// own Unicode digit class -- `prime.outer.iter_١` (an Arabic-Indic
/// digit) warns in cof too.
static ITER_SEGMENT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^iter_\d+$").expect("static regex"));

/// A comment, or a tag that reads: its sign and its path.
static TAG: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?s)\{\{!.*?\}\}|\{\{\{?\s*([#^/&]?)\s*([A-Za-z0-9_.\-]+)\s*\}?\}\}")
        .expect("static regex")
});
static PATH: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z0-9_.\-]+$").expect("static regex"));
/// A tag that can bring a whole part of a document, such as a step.
static WHOLE_PART: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\{\{[{&#^>]").expect("static regex"));

/// Any tag, up to its own end: `{{a}}}` is one and the brace after it.
static ANY_TAG: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?s)\{\{\{.*?\}\}\}|\{\{\s*([#^/!]?).*?\}\}").expect("static regex")
});
/// In JSON, a quote that opens or closes a string, or what a backslash escapes.
static QUOTE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?s)\\.|(")"#).expect("static regex"));

/// Input types whose section has no names of its own.
const SCALAR_TYPES: [&str; 4] = ["string", "number", "integer", "boolean"];

/// What a loop's own node has besides its passes.
const LOOP_KEYS: [&str; 3] = ["value", "meta", "collected"];

/// The steps of each name that are there, by their index in
/// [`StatePaths::steps`].
type Scope = HashMap<String, Vec<usize>>;

/// From the top, each list of effects and the index in it.
type Position = Vec<(usize, usize)>;

/// `core/path_lint.py::_Step`.
struct Step {
    name: String,
    position: Position,
    container: Option<usize>,
    is_loop: bool,
    is_tree: bool,
    /// What its `.value` is called; empty if there is none that would help.
    value: &'static str,
    /// What a loop calls its item and its passes.
    binds: BTreeSet<String>,
    /// The scope that its own path leads to.
    steps: usize,
}

/// `core/path_lint.py::_Place`: what a step can name, and where it stands.
#[derive(Clone, Default)]
struct Place {
    position: Position,
    /// Where `prime.<name>` is looked up: the outermost first.
    scopes: Vec<usize>,
    loops: Vec<usize>,
    /// Where a `<name>` without `prime.` is looked up: also in the groups around.
    short: Vec<usize>,
    container: Option<usize>,
    /// In a `reflector`, whose steps read its own node.
    in_reflector: bool,
}

impl Place {
    /// For a declared prompt. Its tags read what is around the `{{> name}}` that
    /// it goes into, so a short name can be a key of a section there.
    fn any() -> Self {
        Place {
            scopes: vec![0],
            ..Place::default()
        }
    }
}

/// `core/path_lint.py::_Read`: a path that a rendered text reads.
struct Read {
    path: String,
    /// The field of the step that has the text, and the path's bytes in it.
    at: String,
    range: Range<usize>,
    /// Whether a fix can be made here: not in a section's name, whose end has
    /// it too, nor in a text that quotes another.
    can_fix: bool,
    /// In a section whose items can have names of their own.
    in_items: bool,
    /// The braces of a tag that puts the value there into the text, but not as
    /// a value of JSON: there the whole step can be meant.
    braces: Option<(&'static str, &'static str)>,
}

impl Read {
    /// The path of its field, in the step or the declared prompt at *where_*.
    fn place(&self, where_: &str) -> String {
        match self.at.as_str() {
            "" => where_.to_string(),
            at => format!("{where_}.{at}"),
        }
    }
}

/// `core/path_lint.py::_OwnNames`: the names that a step brings to its own
/// texts.
#[derive(Default)]
struct OwnNames {
    bound: BTreeSet<String>,
    /// Inputs and steps of an `inline:` child.
    inputs: BTreeSet<String>,
    steps: BTreeSet<String>,
    /// Whether nothing tells the names of the `inline:` child.
    unknown_child: bool,
}

/// The sentence for a path that is always empty, and what to write instead.
type Gap = (String, Option<String>);

/// What is wrong with a path: the path up to there, the code, the sentence.
type Wrong = (String, Code, String);

/// `core/path_lint.py::StatePaths`.
pub(crate) struct StatePaths {
    steps: Vec<Step>,
    scopes: Vec<Scope>,
    /// The lists of effects so far, and for one of branches what to call the
    /// tree.
    lists: Vec<Option<String>>,
    places: HashMap<String, Place>,
    named: Scope,
    declared: BTreeSet<String>,
    /// The paths of the inputs that are a text, a number, or a yes or no.
    scalars: BTreeSet<String>,
    /// Every name of a step, wherever it is.
    step_names: BTreeSet<String>,
    /// What a loop binds, or a step is called.
    bound: BTreeSet<String>,
    /// A step without a name writes its own steps where nothing tells.
    writes_unknown_names: bool,
    /// Whether a run starts with what the one before it wrote.
    keeps_state: bool,
}

fn get<'a>(dict: &'a Dict, key: &str) -> Option<&'a Value> {
    dict.get(&Value::Str(key.to_string()))
}

impl StatePaths {
    pub(crate) fn new(document: &Value, effects: Option<&Value>) -> Self {
        let declared = declared_input_names(document);
        let step_names = all_effect_names(document);
        let mut paths = StatePaths {
            steps: Vec::new(),
            scopes: vec![Scope::new()],
            lists: Vec::new(),
            places: HashMap::new(),
            named: Scope::new(),
            scalars: scalar_inputs(document, &declared),
            declared,
            bound: step_names.clone(),
            step_names,
            writes_unknown_names: false,
            keeps_state: keeps_state(document),
        };
        let at_the_top = Place {
            scopes: vec![0],
            short: vec![0],
            ..Place::default()
        };
        let tree = is_tree(document).then(|| tree_container_label(None, None, "dynamic"));
        let finally = document.as_dict().and_then(|dict| get(dict, "finally"));
        paths.add(effects, "effects", tree, &at_the_top, &[0]);
        paths.add(finally, "finally", None, &at_the_top, &[0]);
        paths
    }

    fn new_scope(&mut self, scope: Scope) -> usize {
        self.scopes.push(scope);
        self.scopes.len() - 1
    }

    /// `core/path_lint.py::StatePaths._add`: adds the steps of the list at
    /// *path*; *targets* are the scopes that have them as their own.
    fn add(
        &mut self,
        effects: Option<&Value>,
        path: &str,
        tree: Option<String>,
        around: &Place,
        targets: &[usize],
    ) {
        let Some(Value::List(effects)) = effects else {
            return;
        };
        let list = self.lists.len();
        self.lists.push(tree);
        for (index, effect) in effects.iter().enumerate() {
            let Some(dict) = effect.as_dict() else {
                continue;
            };
            let here = format!("{path}[{index}]");
            let kind = match get(dict, "type") {
                Some(Value::Str(kind)) => py_strip(kind).to_lowercase(),
                _ => String::new(),
            };
            let name = match get(dict, "name") {
                Some(Value::Str(name)) => name.clone(),
                _ => String::new(),
            };
            let named = !name.is_empty();
            if matches!(kind.as_str(), "reflector" | "use") && !named {
                self.writes_unknown_names = true;
            }
            let mut binds = BTreeSet::new();
            if kind == "loop" {
                binds.extend(["iter", "_loop_index"].map(String::from));
            }
            if let Some(each) = get(dict, "each").and_then(Value::as_dict) {
                let item = get(each, "as").filter(|name| is_truthy(name));
                binds.insert(item.map_or_else(|| "item".to_string(), Value::py_str));
            }
            self.bound.extend(binds.iter().cloned());
            let own_steps = self.new_scope(Scope::new());
            let step = self.steps.len();
            let mut place = around.clone();
            place.position.push((list, index));
            self.steps.push(Step {
                name: name.clone(),
                position: place.position.clone(),
                container: around.container,
                is_loop: kind == "loop",
                is_tree: is_tree(effect),
                value: value_word(effect, dict, &kind),
                binds,
                steps: own_steps,
            });
            if named && !targets.is_empty() {
                for target in targets {
                    let scope = &mut self.scopes[*target];
                    scope.entry(name.clone()).or_default().push(step);
                }
                self.named.entry(name.clone()).or_default().push(step);
            }

            let mut within = place.clone();
            within.short.push(own_steps);
            within.in_reflector |= kind == "reflector";
            let mut inner = vec![own_steps];
            let mut tree = None;
            if named {
                within.container = Some(step);
            }
            if matches!(kind.as_str(), "if" | "conditional" | "loop") {
                if !named {
                    // Without a name it writes into what is around it.
                    inner.extend(targets);
                }
                if kind == "loop" {
                    within.loops.push(step);
                    if named {
                        let itself = Scope::from([(name.clone(), vec![step])]);
                        within.scopes.push(self.new_scope(itself));
                    }
                }
                within.scopes.push(own_steps);
            } else if kind != "dynamic" {
                // The steps of a `reflector` read its own node and not the
                // state, so there is no path to give them.
                inner.clear();
                within.scopes.clear();
                for index in &around.loops {
                    let name = self.steps[*index].name.clone();
                    if !name.is_empty() {
                        self.scopes.push(Scope::from([(name, vec![*index])]));
                        within.scopes.push(self.scopes.len() - 1);
                    }
                }
            } else if self.steps[step].is_tree {
                tree = Some(tree_container_label(Some(&here), Some(&name), "dynamic"));
            }

            // A loop's own `while` and `each` are read where its body is.
            let own = if kind == "loop" {
                within.clone()
            } else {
                place
            };
            self.places.insert(here.clone(), own);
            for key in CHILD_KEYS {
                let tree = if key == "effects" { tree.take() } else { None };
                let child_path = format!("{here}.{key}");
                self.add(get(dict, key), &child_path, tree, &within, &inner);
            }
        }
    }

    /// `core/path_lint.py::StatePaths.warnings`: what to say about the paths
    /// in *effect*, the one at *where_*, without those in the effects in it.
    /// Each path is named once.
    pub(crate) fn warnings(&self, effect: &Dict, where_: &str) -> Vec<Finding> {
        let Some(place) = self.places.get(where_) else {
            return Vec::new();
        };
        let mut found = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        for (text, names_of_child) in reference_strings(effect) {
            for (names, partial) in paths_in(text) {
                if names_of_child.contains(names[0]) {
                    continue;
                }
                let Some((path, code, message)) = self.follow(names, partial.as_deref(), place)
                else {
                    continue;
                };
                if seen.insert(path) {
                    found.push(Finding::at(where_, code, format!("{where_}: {message}")));
                }
            }
        }
        let (mut reads, own) = (reads(effect, &self.scalars), own_names(effect));
        found.extend(self.gaps(&reads, where_, Some(place), &own));
        reads.extend(merge_reads(effect, &self.scalars));
        found.extend(self.whole_steps(&reads, where_, place, &own, None));
        found
    }

    /// `core/path_lint.py::StatePaths.prompt_warnings`: the same for a
    /// declared prompt, which any step can use.
    pub(crate) fn prompt_warnings(&self, text: &str, where_: &str) -> Vec<Finding> {
        let reads = reads_in(text, "", &self.scalars);
        let own = OwnNames::default();
        let mut found = self.gaps(&reads, where_, None, &own);
        found.extend(self.whole_steps(&reads, where_, &Place::any(), &own, None));
        found
    }

    /// `core/path_lint.py::StatePaths.file_warnings`: the whole steps in the
    /// *text* of the *file* that *effect* takes the field *at* from, or a
    /// declared prompt, for which it is `None`.
    pub(crate) fn file_warnings(
        &self,
        effect: Option<&Dict>,
        where_: &str,
        at: &str,
        file: &str,
        text: &str,
    ) -> Vec<Finding> {
        let reads = reads_in(text, at, &self.scalars);
        let Some(effect) = effect else {
            let own = OwnNames::default();
            return self.whole_steps(&reads, where_, &Place::any(), &own, Some(file));
        };
        let Some(place) = self.places.get(where_) else {
            return Vec::new();
        };
        self.whole_steps(&reads, where_, place, &own_names(effect), Some(file))
    }

    /// `core/path_lint.py::StatePaths._whole_steps`: what to say about each of
    /// *reads* that puts a whole step into a text.
    fn whole_steps(
        &self,
        reads: &[Read],
        where_: &str,
        place: &Place,
        own: &OwnNames,
        file: Option<&str>,
    ) -> Vec<Finding> {
        let mut found = Vec::new();
        let mut seen: HashSet<&str> = HashSet::new();
        for read in reads {
            let path = read.path.as_str();
            let Some((opening, closing)) = read.braces.filter(|_| !seen.contains(path)) else {
                continue;
            };
            let Some(word) = self.whole_step(read, place, own) else {
                continue;
            };
            seen.insert(path);
            let in_file = file.map_or_else(String::new, |file| format!(" in '{file}'"));
            let message = format!(
                "{where_}: `{opening}{path}{closing}`{in_file} is the whole step, with its times \
                 and cost. Its {word} is `{opening}{path}.value{closing}`."
            );
            let mut finding = Finding::at(read.place(where_), Code::WholeStep, message);
            let is_same =
                |other: &&Read| other.at == read.at && other.path == path && other.braces.is_some();
            if read.can_fix && reads.iter().filter(is_same).count() == 1 {
                let fix = Correction::Rewrite(read.range.clone(), format!("{path}.value"));
                finding = finding.with_fix(fix);
            }
            found.push(finding);
        }
        found
    }

    /// `core/path_lint.py::StatePaths._whole_step`: what to call the value of
    /// the step that *read* names as a whole at *place*. `None` if it doesn't,
    /// or if nothing of the step is there yet.
    fn whole_step(&self, read: &Read, place: &Place, own: &OwnNames) -> Option<&'static str> {
        let mut names: Vec<&str> = read.path.split('.').collect();
        let root = names[0];
        let in_child = read.at == "inline";
        if place.in_reflector || own.bound.contains(root) || (in_child && own.unknown_child) {
            return None;
        }
        let short_place;
        let mut place = place;
        if root == "prime" && names.len() > 1 {
            names.remove(0);
            if self.bound.contains("prime") || (in_child && own.steps.contains(names[0])) {
                return None;
            }
        } else {
            // Such a name can also be an input, what a loop around or a prompt
            // brings, a key of the item of a section, or a name of a child.
            let is_bound = |index: &usize| self.steps[*index].binds.contains(root);
            if in_child
                || read.in_items
                || self.declared.contains(root)
                || place.loops.iter().any(is_bound)
            {
                return None;
            }
            short_place = Place {
                scopes: place.short.clone(),
                ..place.clone()
            };
            place = &short_place;
        }
        if self.follow(names.clone(), None, place).is_some() {
            return None;
        }
        let mut scopes = place.scopes.iter().rev().map(|scope| &self.scopes[*scope]);
        let mut scope = scopes.find(|scope| scope.contains_key(names[0]))?;
        let mut in_a_pass = false;
        let mut names = names.into_iter().peekable();
        while let Some(name) = names.next() {
            let steps = scope.get(name)?;
            let mut each = steps.iter().map(|index| &self.steps[*index]);
            if !in_a_pass && each.clone().any(|step| self.runs_later(place, step)) {
                return None;
            }
            if names.peek().is_none() {
                let is_there = |step: &Step| in_a_pass || self.can_be_read(place, step);
                if !each
                    .clone()
                    .all(|step| is_there(step) && !step.value.is_empty())
                {
                    return None;
                }
                let word = each.next()?.value;
                return Some(if each.all(|step| step.value == word) {
                    word
                } else {
                    "value"
                });
            }
            let step = &self.steps[self.the_one(steps, place)?];
            scope = &self.scopes[step.steps];
            if step.is_loop {
                if !is_pass(names.next()?) {
                    return None;
                }
                in_a_pass = true;
            }
        }
        None
    }

    /// `core/path_lint.py::StatePaths._gaps`: what to say about *reads* that
    /// can only be empty. Each name is said once.
    fn gaps(
        &self,
        reads: &[Read],
        where_: &str,
        place: Option<&Place>,
        own: &OwnNames,
    ) -> Vec<Finding> {
        let mut found = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        for read in reads {
            let mut names = read.path.split('.');
            let root = names.next().unwrap_or_default();
            let names: Vec<&str> = names.collect();
            if names.is_empty()
                || names.contains(&"")
                || own.bound.contains(root)
                || (own.unknown_child && read.at == "inline" && root != "state")
            {
                continue;
            }
            let gap = match (root, place) {
                ("state", _) => self.state_gap(&names, read),
                ("input", _) if !own.inputs.contains(names[0]) && !read.in_items => {
                    self.input_gap(names[0])
                }
                ("prime", Some(place)) if !own.steps.contains(names[0]) => {
                    self.step_gap(&names, place)
                }
                _ => None,
            };
            let name = format!("{root}.{}", names[0]);
            let Some((message, instead)) = gap else {
                continue;
            };
            if !seen.insert(name.clone()) {
                continue;
            }
            let wrong = if root == "state" { &read.path } else { &name };
            let end = read.range.start + wrong.len();
            let message = format!("{where_}: {message}");
            let mut finding = Finding::at(read.place(where_), Code::UnknownStatePath, message);
            finding.fix = instead
                .filter(|_| read.can_fix && is_only(&name, read, reads))
                .map(|instead| Correction::Rewrite(read.range.start..end, instead));
            found.push(finding);
        }
        found
    }

    /// `core/path_lint.py::StatePaths._state_gap`: for `state.` in a template.
    fn state_gap(&self, names: &[&str], read: &Read) -> Option<Gap> {
        if self.bound.contains("state") {
            return None;
        }
        let why = format!(
            "'{}' has no value in a template — only expressions have 'state'.",
            read.path
        );
        let name = names[0];
        if NAMESPACES.contains(&name) {
            let path = names.join(".");
            return Some((format!("{why} Write '{path}'."), Some(path)));
        }
        if read.in_items {
            return None;
        }
        let message = format!(
            "{why} Write 'input.{name}' for a caller's value or 'prime.{name}.value' for a step's."
        );
        Some((message, None))
    }

    /// `core/path_lint.py::StatePaths._input_gap`.
    fn input_gap(&self, name: &str) -> Option<Gap> {
        let declared = &self.declared;
        if declared.is_empty() || declared.contains(name) || self.bound.contains("input") {
            return None;
        }
        let close = close_names(name, declared);
        let message = format!(
            "'input.{name}' is none of the inputs that this document declares, so it is empty \
             unless a caller gives it anyway.{}",
            did_you_mean("input", &close)
        );
        Some((
            message,
            the_only(&close).map(|name| format!("input.{name}")),
        ))
    }

    /// `core/path_lint.py::StatePaths._step_gap`: for a step that nothing can
    /// have written yet, or that isn't there.
    fn step_gap(&self, names: &[&str], place: &Place) -> Option<Gap> {
        if place.in_reflector || self.bound.contains("prime") {
            return None;
        }
        if names[0] == "meta" {
            return None; // The run's own, there before its first step.
        }
        let mut scopes = place.scopes.iter().rev().map(|scope| &self.scopes[*scope]);
        let Some(mut scope) = scopes.find(|scope| scope.contains_key(names[0])) else {
            if self.writes_unknown_names || self.step_names.contains(names[0]) {
                return None;
            }
            let close = close_names(names[0], &self.readable(place));
            let message = format!(
                "'prime.{}' has no value — no step has this name.{}",
                names[0],
                did_you_mean("prime", &close)
            );
            return Some((
                message,
                the_only(&close).map(|name| format!("prime.{name}")),
            ));
        };
        for (at, name) in names.iter().enumerate() {
            let step = &self.steps[self.the_one(scope.get(*name)?, place)?];
            if self.runs_later(place, step) && !self.keeps_state {
                let path = names[..=at].join(".");
                let message = format!(
                    "'prime.{path}' has no value yet in this run — '{name}' runs after this step."
                );
                return Some((message, None));
            }
            if step.is_loop {
                return None;
            }
            scope = &self.scopes[step.steps];
        }
        None
    }

    /// `core/path_lint.py::StatePaths._readable`: the steps that
    /// `prime.<name>` can mean at *place*.
    fn readable(&self, place: &Place) -> BTreeSet<String> {
        let scopes = place.scopes.iter().flat_map(|scope| &self.scopes[*scope]);
        let can_be_read = |steps: &[usize]| {
            self.the_one(steps, place)
                .is_some_and(|index| self.can_be_read(place, &self.steps[index]))
        };
        scopes
            .filter(|(_, steps)| can_be_read(steps))
            .map(|(name, _)| name.clone())
            .collect()
    }

    /// `core/path_lint.py::StatePaths._can_be_read`: whether *step* has run
    /// when the one at *place* reads it.
    fn can_be_read(&self, place: &Place, step: &Step) -> bool {
        step.position != place.position
            && !self.runs_later(place, step)
            && self.tree_between(place, step).is_none()
    }

    /// `core/path_lint.py::StatePaths._runs_later`: whether *step* stands
    /// after *place* in the same list of steps, one after another, and no loop
    /// has run it before.
    fn runs_later(&self, place: &Place, step: &Step) -> bool {
        let mut both = place.position.iter().zip(&step.position);
        let Some(depth) = both.position(|(one, other)| one != other) else {
            return false;
        };
        let ((list, index), (other_list, other_index)) =
            (place.position[depth], step.position[depth]);
        // A loop without a name has what its pass before wrote.
        let again = place.loops.iter().any(|index| {
            let around = &self.steps[*index];
            around.name.is_empty() && around.position.len() <= depth
        });
        list == other_list && index < other_index && self.lists[list].is_none() && !again
    }

    /// `core/path_lint.py::StatePaths._follow`.
    fn follow(&self, names: Vec<&str>, partial: Option<&str>, place: &Place) -> Option<Wrong> {
        let mut scopes = place.scopes.iter().rev().map(|scope| &self.scopes[*scope]);
        let Some(mut scope) = scopes.find(|scope| scope.contains_key(names[0])) else {
            return match partial {
                None => self.elsewhere(names[0], place),
                Some(_) => None,
            };
        };
        // What a pass that is done has written doesn't run next to the reader.
        let mut running = true;
        let mut at = 0;
        while at < names.len() {
            let index = self.the_one(scope.get(names[at])?, place)?;
            let step = &self.steps[index];
            let path = names[..=at].join(".");
            if running && partial.is_none() {
                if let Some((tree, has_pass_before)) = self.tree_between(place, step) {
                    let message = neighbor_message(&path, tree, has_pass_before);
                    return Some((path, Code::SiblingReference, message));
                }
            }
            scope = &self.scopes[step.steps];
            at += 1;
            if step.is_loop && at < names.len() {
                let key = names[at];
                let inside = running && place.loops.contains(&index);
                let is_step = scope.contains_key(key);
                if let Some(message) = loop_message(&path, key, step, is_step, inside, partial) {
                    return Some((format!("{path}.{key}"), Code::LoopReference, message));
                }
                if !is_pass(key) {
                    return None;
                }
                running = false;
                at += 1;
            }
        }
        None
    }

    /// `core/path_lint.py::StatePaths._elsewhere`: for a name that nothing
    /// has from the top, the path of the only step that has it.
    fn elsewhere(&self, name: &str, place: &Place) -> Option<Wrong> {
        let [step] = self.named.get(name)?.as_slice() else {
            return None;
        };
        let within = self.steps[*step].container?;
        let mut names = vec![name];
        let mut container = Some(within);
        while let Some(index) = container.filter(|index| !place.loops.contains(index)) {
            let step = &self.steps[index];
            if step.is_loop {
                names.push("last");
            }
            names.push(&step.name);
            container = step.container;
        }
        names.reverse();
        let from_the_top = |scope: &usize| self.scopes[*scope].contains_key(names[0]);
        if !place.scopes.iter().any(from_the_top) {
            return None;
        }
        let why = format!(
            "'prime.{name}' has no value here — '{name}' is a step in '{}', and that is part \
             of its path.",
            self.steps[within].name
        );
        let path = names.join(".");
        Some(match self.follow(names, None, place) {
            Some((_, code, message)) => (name.to_string(), code, format!("{why} {message}")),
            None => (
                name.to_string(),
                Code::UnknownStatePath,
                format!("{why} From here it is 'prime.{path}'."),
            ),
        })
    }

    /// `core/path_lint.py::StatePaths._tree_between`: what to call the tree
    /// that has the two in different branches, and whether a pass before this
    /// one has run it.
    fn tree_between(&self, place: &Place, step: &Step) -> Option<(&str, bool)> {
        let mut both = place.position.iter().zip(&step.position);
        let depth = both.position(|(one, other)| one != other)?;
        let list = place.position[depth].0;
        if list != step.position[depth].0 {
            return None;
        }
        let tree = self.lists[list].as_deref()?;
        Some((tree, self.runs_again(place, depth)))
    }

    /// `core/path_lint.py::StatePaths._runs_again`: whether a loop without a
    /// name runs the container at *depth* above *place* again where its last
    /// run has written. What runs next to others, a branch of a tree or a pass
    /// of a loop that is one, starts with nothing.
    fn runs_again(&self, place: &Place, depth: usize) -> bool {
        for up in (1..=depth).rev() {
            let mut loops = place.loops.iter().map(|index| &self.steps[*index]);
            let is_tree = match loops.find(|step| step.position.len() == up) {
                Some(step) if step.name.is_empty() && !step.is_tree => return true,
                Some(step) => step.is_tree,
                None => false,
            };
            if is_tree || self.lists[place.position[up - 1].0].is_some() {
                return false;
            }
        }
        false
    }

    /// `core/path_lint.py::_the_one`: the step that a name means. A `then` and
    /// an `else` can have one each: then it is the one around the reader, if
    /// any.
    fn the_one(&self, steps: &[usize], place: &Place) -> Option<usize> {
        if let [step] = steps {
            return Some(*step);
        }
        let around = |step: &&usize| place.position.starts_with(&self.steps[**step].position);
        steps.iter().find(around).copied()
    }
}

fn kind_of(effect: &Dict) -> String {
    match get(effect, "type").filter(|kind| is_truthy(kind)) {
        Some(kind) => py_strip(&kind.py_str()).to_lowercase(),
        None => String::new(),
    }
}

/// `core/path_lint.py::_own_names`.
fn own_names(effect: &Dict) -> OwnNames {
    let given = get(effect, "inputs").and_then(Value::as_dict);
    let inputs: BTreeSet<String> = given
        .into_iter()
        .flat_map(|given| given.keys().map(Value::py_str))
        .collect();
    if kind_of(effect) != "use" {
        return OwnNames {
            bound: inputs,
            ..OwnNames::default()
        };
    }
    let Some(inline) = get(effect, "inline").and_then(Value::as_str) else {
        return OwnNames::default();
    };
    let brings_a_part = WHOLE_PART.is_match(&electricity_template::without_quotes(inline, 'x'));
    match inline_as_written(inline).filter(|child| child.as_dict().is_some() && !brings_a_part) {
        Some(child) => OwnNames {
            inputs: &inputs | &declared_input_names(&child),
            steps: all_effect_names(&child),
            ..OwnNames::default()
        },
        None => OwnNames {
            unknown_child: true,
            ..OwnNames::default()
        },
    }
}

/// `core/path_lint.py::_value_word`: what the `.value` of a step is called. A
/// group, a loop, a reflector and a `use` without `outputs` have their steps
/// instead, and get no word.
fn value_word(effect: &Value, dict: &Dict, kind: &str) -> &'static str {
    let has_outputs = || get(dict, "outputs").is_some_and(|outputs| outputs.as_dict().is_some());
    match kind {
        "yield" | "prompt" if effect_is_text_producing(kind, effect) => "text",
        "prompt" | "tool" | "report" => "value",
        "use" if has_outputs() => "value",
        _ => "",
    }
}

/// `core/path_lint.py::_keeps_state`.
fn keeps_state(document: &Value) -> bool {
    document
        .as_dict()
        .and_then(|document| get(document, "runtime")?.as_dict())
        .and_then(|runtime| get(runtime, "persistence")?.as_dict())
        .and_then(|persistence| get(persistence, "enabled"))
        .is_some_and(is_truthy)
}

/// `core/path_lint.py::_scalar_inputs`.
fn scalar_inputs(document: &Value, declared: &BTreeSet<String>) -> BTreeSet<String> {
    let inputs = document
        .as_dict()
        .and_then(|document| get(document, "interface")?.as_dict())
        .and_then(|interface| get(interface, "inputs")?.as_dict());
    let is_scalar = |name: &&String| {
        let type_ = inputs
            .and_then(|inputs| get(inputs, name)?.as_dict())
            .and_then(|input| get(input, "type")?.as_str());
        type_.is_some_and(|type_| SCALAR_TYPES.contains(&type_))
    };
    declared
        .iter()
        .filter(is_scalar)
        .map(|name| format!("input.{name}"))
        .collect()
}

/// `core/path_lint.py::_reads`: every path in the texts of *effect* that are
/// rendered, and in its `{from: <path>}`, without those of the effects in it.
fn reads(effect: &Dict, scalars: &BTreeSet<String>) -> Vec<Read> {
    let kind = kind_of(effect);
    let given = get(effect, "inputs").filter(|_| kind == "use");
    // Any other value of an input goes to the child as it is.
    let inputs: Dict = given
        .and_then(Value::as_dict)
        .into_iter()
        .flatten()
        .filter(|(_, value)| value.as_str().is_some() || reference_path_only(value).is_some())
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect();
    let inputs = Value::Dict(inputs);
    let mut texts = iter_template_strings(effect);
    // In their place, for a name is reported where it comes first.
    let is_input = |(at, _): &(String, String)| at.starts_with("inputs");
    let place = texts.iter().position(is_input).unwrap_or(texts.len());
    texts.retain(|text| !is_input(text));
    texts.splice(place..place, nested_strings(&inputs, "inputs"));
    let mut add = |value: Option<&Value>, at: &str| {
        texts.extend(value.map_or_else(Vec::new, |value| nested_strings(value, at)));
    };
    let expect = get(effect, "expect").and_then(Value::as_dict);
    add(
        expect.and_then(|expect| get(expect, "template")),
        "expect.template",
    );
    add(get(effect, "label"), "label");
    add(get(effect, "timeout_ms"), "timeout_ms");
    if let Some(Value::List(assets)) = get(effect, "assets") {
        for (index, asset) in assets.iter().enumerate() {
            let source = asset.as_dict().and_then(|asset| get(asset, "ref"));
            let source = source.filter(|source| source.as_str().is_some());
            add(source, &format!("assets[{index}].ref"));
        }
    }
    if kind == "report" {
        add(get(effect, "message"), "message");
        add(get(effect, "data"), "data");
    }
    // `{file: {from: <path>}, within: {from: <path>}}`
    for key in ["template", "messages"] {
        let nested = get(effect, key).map_or_else(Vec::new, |value| nested_strings(value, key));
        // The compiler refuses a `within` from anything but an input.
        texts.extend(nested.into_iter().filter(|(at, text)| {
            at.ends_with(".file.from")
                || (at.ends_with(".within.from") && text.starts_with("input."))
        }));
    }
    let provider = get(effect, "provider").and_then(Value::as_str);
    if kind == "tool" && provider.is_some_and(|name| py_strip(name).to_lowercase() == "cel") {
        // The expression, which is never rendered.
        texts.retain(|(at, _)| at != "params.expr");
    }
    let mut references = Vec::new();
    add_references(&inputs, "inputs", &mut references);
    if let Some(params) = get(effect, "params") {
        add_references(params, "params", &mut references);
    }
    for key in ["template", "messages", "timeout_ms", "while", "if", "data"] {
        match get(effect, key) {
            Some(value) if param_reference(value).is_some() => references.push(key.to_string()),
            Some(value) => add_references(value, key, &mut references),
            None => {}
        }
    }
    let mut found = Vec::new();
    for (at, text) in texts {
        let within = |place: &String| at.strip_prefix(place.as_str())?.strip_prefix('.');
        if let Some(key) = references.iter().find_map(within) {
            // The compiler refuses `state.` there. A `default` is never rendered.
            if key != "from" || !PATH.is_match(&text) || text.starts_with("state.") {
                continue;
            }
            found.push(Read {
                range: 0..text.len(),
                path: text,
                at,
                can_fix: true,
                in_items: false,
                braces: None,
            });
        } else {
            found.extend(reads_in(&text, &at, scalars));
        }
    }
    found
}

/// `core/path_lint.py::_merge_reads`: the paths in the `split.merge.template`
/// of a prompt. `parts` is the list of the answers there. Apart from [`reads`],
/// for the prompt that puts them together also has steps that aren't in the
/// document.
fn merge_reads(effect: &Dict, scalars: &BTreeSet<String>) -> Vec<Read> {
    let template = get(effect, "split")
        .and_then(|split| get(split.as_dict()?, "merge"))
        .and_then(|merge| get(merge.as_dict()?, "template")?.as_str())
        .filter(|_| kind_of(effect) == "prompt");
    let mut found = template.map_or_else(Vec::new, |template| {
        reads_in(template, "split.merge.template", scalars)
    });
    found.retain(|read| read.path.split('.').next() != Some("parts"));
    found
}

/// `core/path_lint.py::_references`: adds the place of every `{from: <path>}`
/// in *container*, the one at *at*. It isn't one itself: a parameter can be
/// called `from` (#1109).
fn add_references(container: &Value, at: &str, found: &mut Vec<String>) {
    let children: Vec<(String, &Value)> = match container {
        Value::Dict(dict) => dict
            .iter()
            .map(|(key, child)| (format!("{at}.{}", key.py_str()), child))
            .collect(),
        Value::List(items) => items
            .iter()
            .enumerate()
            .map(|(index, child)| (format!("{at}[{index}]"), child))
            .collect(),
        _ => return,
    };
    for (place, child) in children {
        if param_reference(child).is_some() {
            found.push(place);
        } else {
            add_references(child, &place, found);
        }
    }
}

/// `core/path_lint.py::_reads_in`.
fn reads_in(text: &str, at: &str, scalars: &BTreeSet<String>) -> Vec<Read> {
    let plain = electricity_template::without_quotes(text, 'x');
    if plain.contains("{{=") {
        return Vec::new(); // Other delimiters: the tags aren't where they look to be.
    }
    let mut found = Vec::new();
    let mut sections: Vec<bool> = Vec::new();
    let json_values = json_values(&plain, at);
    for tag in TAG.captures_iter(&plain) {
        let Some(path) = tag.get(2) else {
            continue;
        };
        let sign = tag.get(1).map_or("", |sign| sign.as_str());
        if sign == "/" {
            sections.pop();
            continue;
        }
        let opens = matches!(sign, "#" | "^");
        let braces = match sign {
            _ if tag[0].starts_with("{{{") => ("{{{", "}}}"),
            "&" => ("{{&", "}}"),
            _ => ("{{", "}}"),
        };
        found.push(Read {
            path: path.as_str().to_string(),
            at: at.to_string(),
            range: path.range(),
            can_fix: plain == text && !opens,
            in_items: sections.contains(&true),
            braces: (!opens && !json_values.contains(&tag.get_match().start())).then_some(braces),
        });
        if opens {
            sections.push(sign == "#" && !scalars.contains(path.as_str()));
        }
    }
    found
}

/// `core/path_lint.py::_json_values`: where the tags start that stand for a
/// value in the JSON that *plain* is, outside of quotes: a text that is JSON
/// with `null` for each of them. `params_json` has to be JSON, so there the
/// quotes are enough to go by if sections or anything else leave that open.
fn json_values(plain: &str, at: &str) -> HashSet<usize> {
    let (mut text, mut end) = (String::new(), 0);
    let (mut in_quotes, mut has_sections) = (false, false);
    let mut values = HashSet::new();
    for tag in ANY_TAG.captures_iter(plain) {
        let range = tag.get_match().range();
        let between = &plain[end..range.start];
        let quotes = QUOTE.captures_iter(between);
        in_quotes ^= quotes.filter(|quote| quote.get(1).is_some()).count() % 2 == 1;
        text.push_str(between);
        end = range.end;
        match tag.get(1).map_or("", |sign| sign.as_str()) {
            "#" | "^" | "/" => has_sections = true,
            "!" => {}
            _ => {
                text.push_str("null");
                if !in_quotes {
                    values.insert(range.start);
                }
            }
        }
    }
    if values.is_empty() {
        return values;
    }
    text.push_str(&plain[end..]);
    let (is_json, is_open) = match electricity_json::loads(&text) {
        _ if has_sections => (false, true),
        // A tag alone has no JSON around it.
        Ok(value) => (matches!(value, Value::Dict(_) | Value::List(_)), false),
        Err(_) => (false, true),
    };
    if is_json || (is_open && at == "params_json") {
        values
    } else {
        HashSet::new()
    }
}

/// `core/path_lint.py::_is_only`: whether *read* is the one place of its text
/// that has *name*.
fn is_only(name: &str, read: &Read, reads: &[Read]) -> bool {
    let has_it = |other: &&Read| {
        let rest = other.path.strip_prefix(name);
        other.at == read.at && rest.is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
    };
    reads.iter().filter(has_it).count() == 1
}

fn the_only(close: &[String]) -> Option<&String> {
    match close {
        [name] => Some(name),
        _ => None,
    }
}

fn did_you_mean(root: &str, close: &[String]) -> String {
    if close.is_empty() {
        return String::new();
    }
    let names: Vec<String> = close
        .iter()
        .map(|name| format!("'{root}.{name}'"))
        .collect();
    format!(" Did you mean {}?", names.join(" or "))
}

fn is_pass(name: &str) -> bool {
    name == "last" || name == "prev" || ITER_SEGMENT.is_match(name)
}

fn is_tree(container: &Value) -> bool {
    is_tree_flow(flow_or_strategy(container))
}

/// `core/path_lint.py::_paths`: the names of each path in *text* below
/// `prime`, and the whole name for one that is written as `{{> loop.step}}`,
/// which reads the same state.
fn paths_in(text: &str) -> Vec<(Vec<&str>, Option<String>)> {
    let mut found: Vec<_> = state_paths(text)
        .into_iter()
        .map(|path| (path.split('.').collect(), None))
        .collect();
    for name in partial_references(text) {
        // The set has names of its own; these are the same ones in *text*.
        let Some(start) = text.find(name.as_str()).filter(|_| name.contains('.')) else {
            continue;
        };
        let written = &text[start..start + name.len()];
        found.push((written.split('.').collect(), Some(name)));
    }
    found
}

/// Python's `\bprime((?:\.\w+)+)`, without the first `.`. A scan rather
/// than a regex because `is_py_word_char` is CPython 3.11's own `\w`, not
/// Rust's wider Unicode word class.
fn state_paths(text: &str) -> Vec<&str> {
    const HEAD: &str = "prime.";
    let mut found = Vec::new();
    let mut from = 0;
    while let Some(offset) = text[from..].find(HEAD) {
        let start = from + offset;
        from = start + HEAD.len();
        let before = text[..start].chars().next_back();
        if before.is_some_and(is_py_word_char) {
            continue;
        }
        let mut end = from;
        loop {
            let rest = &text[end..];
            let name = rest.find(|ch| !is_py_word_char(ch)).unwrap_or(rest.len());
            if name == 0 {
                // The `.` before it belongs to the text.
                end -= 1;
                break;
            }
            end += name;
            if !text[end..].starts_with('.') {
                break;
            }
            end += 1;
        }
        if end > from {
            found.push(&text[from..end]);
            from = end;
        }
    }
    found
}

/// `core/path_lint.py::_reference_strings`: every string an effect renders or
/// evaluates, minus its child effect lists. With an `inline:` child come the
/// names of its steps: a path that starts with one is the child's own. The
/// paths in a `use`'s `outputs:` all are.
fn reference_strings(effect: &Dict) -> Vec<(&str, BTreeSet<String>)> {
    fn collect<'v>(value: &'v Value, found: &mut Vec<&'v str>) {
        match value {
            Value::Str(text) => found.push(text),
            Value::Dict(dict) => dict.values().for_each(|sub| collect(sub, found)),
            Value::List(items) => items.iter().for_each(|sub| collect(sub, found)),
            _ => {}
        }
    }

    let kind = get(effect, "type").and_then(Value::as_str);
    let kind = kind.unwrap_or_default();
    let is_use = py_strip(kind).to_lowercase() == "use";
    let mut all = Vec::new();
    for (key, value) in effect {
        let key = key.as_str().unwrap_or_default();
        if CHILD_KEYS.contains(&key) || (is_use && key == "outputs") {
            continue;
        }
        let child = value.as_str().filter(|_| key == "inline");
        let own = child
            .and_then(inline_as_written)
            .map_or_else(BTreeSet::new, |child| all_effect_names(&child));
        let mut found = Vec::new();
        collect(value, &mut found);
        all.extend(found.into_iter().map(|text| (text, own.clone())));
    }
    all
}

fn neighbor_message(path: &str, tree: &str, has_pass_before: bool) -> String {
    let reads = if has_pass_before {
        "reads the pass before here, and nothing in the first one"
    } else {
        "has no value here"
    };
    format!(
        "'prime.{path}' {reads} — it is in another branch of {tree}, and the \
         branches run at the same time and don't see each other. Read it in a step after the \
         tree, or use 'flow: chain'."
    )
}

/// `core/path_lint.py::_loop_message`: the warning for *key* below the loop at
/// the path *loop_path*, read in its own body or not (*inside*). *partial* is
/// the whole name of a `{{> name}}`; the fix is then written as one too.
fn loop_message(
    loop_path: &str,
    key: &str,
    step: &Step,
    is_step: bool,
    inside: bool,
    partial: Option<&str>,
) -> Option<String> {
    let written = |path: &str| match partial {
        None => format!("prime.{path}.value"),
        Some(_) => format!("{{{{> {path}}}}}"),
    };
    let in_the_pass = |step: &str| match partial {
        None => format!("{{{{prime.{step}.value}}}}"),
        Some(_) => format!("{{{{> {step}}}}}"),
    };
    let tag = match partial {
        None => format!("prime.{loop_path}.{key}"),
        Some(name) => format!("{{{{> {name}}}}}"),
    };
    let last_fix = written(&format!("{loop_path}.last.<step>"));
    let current_pass = in_the_pass("<step>");

    if key == "prev" {
        if !inside {
            return Some(format!(
                "'{tag}' has no value outside the loop — 'prev' is the pass before, for the \
                 steps of its body. Use '{last_fix}' for the last pass."
            ));
        }
        return step.is_tree.then(|| {
            format!(
                "'{tag}' has no value in a loop with 'flow: tree' — its passes run at the same \
                 time, so there is none before. Use 'flow: chain' if the body needs the pass \
                 before."
            )
        });
    }
    if inside && key == "last" {
        return Some(format!(
            "'{tag}' inside the loop it names resolves to the previous pass at best — 'last' \
             is written when the loop completes. Use '{current_pass}' for the current pass; \
             '{last_fix}' is only meaningful after the loop."
        ));
    }
    if inside && is_pass(key) {
        let pass = key.strip_prefix("iter_").unwrap_or(key);
        return Some(format!(
            "'{tag}' names a fixed pass of the loop it sits inside. It does not fail — it \
             resolves to pass {pass}'s output in every iteration, so every later pass reads \
             stale data. Use '{current_pass}' for the current pass; iter_<N> is only \
             meaningful outside the loop."
        ));
    }
    if !is_step || LOOP_KEYS.contains(&key) || is_pass(key) {
        return None;
    }
    let never = format!(
        "'{tag}' never resolves — 'prime.{loop_path}' is the loop's own node (iter_<N>, last, \
         collected, meta), not a scope its body steps live in. Use "
    );
    let collected_fix = written(&format!("{loop_path}.collected"));
    Some(if inside {
        let fix = in_the_pass(key);
        format!("{never}'{fix}' for the current pass, or '{collected_fix}' after the loop.")
    } else {
        let fix = written(&format!("{loop_path}.last.{key}"));
        format!(
            "{never}'{fix}' for the last pass, or 'collect: {key}' on the loop and \
             '{collected_fix}' for all of them."
        )
    })
}
