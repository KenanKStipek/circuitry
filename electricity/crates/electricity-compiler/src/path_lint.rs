//! Warnings about paths of state that read nothing, or not what they look
//! like (#1095): ports `core/path_lint.py`, whose module docstring lists them.
//! [`StatePaths`] knows every named step of a document and where it is, and
//! follows a path from where it is written. A name that it doesn't know, or
//! that two steps have, gets no warning.

use crate::compose::{
    all_effect_names, flow_or_strategy, inline_as_written, is_tree_flow, partial_references,
    tree_container_label,
};
use crate::finding::{Code, Finding};
use electricity_pyre::is_py_word_char;
use electricity_value::pycompat::py_strip;
use electricity_value::{Dict, Value};
use regex::Regex;
use std::collections::{BTreeSet, HashMap, HashSet};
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
    container: Option<usize>,
}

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
}

fn get<'a>(dict: &'a Dict, key: &str) -> Option<&'a Value> {
    dict.get(&Value::Str(key.to_string()))
}

impl StatePaths {
    pub(crate) fn new(document: &Value, effects: Option<&Value>) -> Self {
        let mut paths = StatePaths {
            steps: Vec::new(),
            scopes: vec![Scope::new()],
            lists: Vec::new(),
            places: HashMap::new(),
            named: Scope::new(),
        };
        let at_the_top = Place {
            scopes: vec![0],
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
        found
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
