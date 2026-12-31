//! The document that a run ran: which of its steps a path in the state belongs to, what a decision
//! asks, and what a step reads.

use std::collections::HashMap;
use std::path::Path;

use electricity_compiler::inspect::{Format, InspectOptions, Outline, Read, Step, inspect};
use oscilloscope_core::plan::UsedText;
use serde_json::Value;

#[derive(Default)]
pub struct RunDocument {
    /// Every step, by its `document_path`.
    steps: HashMap<String, Step>,
    /// The `document_path`s at one place in the state, `iter_<N>` for each pass. Two steps have the
    /// same place when they are in the two branches of an `if` without a name.
    places: HashMap<String, Vec<String>>,
    /// The conditions without a name, by the place around them.
    unnamed: HashMap<String, Vec<String>>,
    /// Which step comes first, by its `document_path`.
    order: HashMap<String, usize>,
    /// Of each step of a used document, by its `document_path`, where the `use` step is that runs it.
    used_by: HashMap<String, String>,
}

/// A value that something read.
#[derive(Debug, Clone, PartialEq)]
pub struct Found<'a> {
    /// As the document names it, `prime.review.value`.
    pub reference: &'a str,
    /// The step in the state whose value it is.
    pub step: Option<String>,
    pub value: &'a Value,
}

impl RunDocument {
    /// The document alone: a `use` has no steps in it.
    pub fn read(text: &str, path: &Path) -> Self {
        Self::read_with(text, path, &[])
    }

    /// The document with the steps of those in *used*, each in the `use` step that runs it.
    pub fn read_with(text: &str, path: &Path, used: &[UsedText]) -> Self {
        let mut document = RunDocument::default();
        let mut steps = outline(text, path).steps;
        document.fold_in(&mut steps, used);
        document.add(&steps, "prime");
        document
    }

    fn fold_in(&mut self, steps: &mut [Step], used: &[UsedText]) {
        for step in steps {
            let place = step.state_path.as_ref();
            if let Some((place, document)) = place.zip(step.uses.as_ref())
                && let Some(text) = text_that_ran(used, place, &document.document.text)
            {
                step.steps = outline(&text.text, &text.file).steps;
                for inside in &mut step.steps {
                    self.move_into(inside, &step.document_path, place);
                }
            }
            self.fold_in(&mut step.steps, used);
        }
    }

    /// *step* is one of the document that the `use` step *user* runs, whose place in the state is
    /// *place*.
    fn move_into(&mut self, step: &mut Step, user: &str, place: &str) {
        let moved = |id: &str| format!("{user}.use.{id}");
        step.document_path = moved(&step.document_path);
        step.state_path = step.state_path.as_deref().map(|own| place_in(place, own));
        for read in &mut step.reads {
            read.step = read.step.as_deref().map(moved);
            read.document_path = moved(&read.document_path);
        }
        let id = step.document_path.clone();
        self.used_by.insert(id, place.to_string());
        for inside in &mut step.steps {
            self.move_into(inside, user, place);
        }
    }

    fn add(&mut self, steps: &[Step], around: &str) {
        for step in steps {
            let place = step.state_path.as_deref();
            let by_place = match place {
                Some(place) => self.places.entry(place.to_string()),
                None => self.unnamed.entry(around.to_string()),
            };
            by_place.or_default().push(step.document_path.clone());
            let nth = self.order.len();
            self.order.insert(step.document_path.clone(), nth);
            self.add(&step.steps, place.unwrap_or(around));
            let without_steps = Step {
                steps: Vec::new(),
                ..step.clone()
            };
            self.steps.insert(step.document_path.clone(), without_steps);
        }
    }

    /// The step that wrote *path*, `prime.triage.fix.iter_0.patch`, in *state*.
    pub fn step(&self, path: &str, state: &Value) -> Option<&Step> {
        let steps: Vec<&Step> = self.steps_at(path);
        if steps.len() < 2 {
            return steps.first().copied();
        }
        // Both branches of an `if` can have a step with this name.
        let in_its_branch = steps
            .iter()
            .find(|step| self.is_in_branch(step, path, state));
        let meta = inside(state, &path.split('.').collect::<Vec<_>>());
        let has = |name: &str| meta.is_some_and(|node| node.pointer(name).is_some());
        let kind = match (has("/meta/prompt_type"), has("/meta/provider")) {
            (true, _) => Some("prompt"),
            (_, true) => Some("tool"),
            _ => None,
        };
        let of_its_kind = steps.iter().find(|step| Some(step.kind.as_str()) == kind);
        in_its_branch.or(of_its_kind).or(steps.first()).copied()
    }

    /// The step at *path*, or the nearest one around it, with its path: a pass is in its loop, and a
    /// step of a used document, or one that a model wrote, is in the step that runs it.
    pub fn nearest<'a>(&self, path: &'a str, state: &Value) -> Option<(&'a str, &Step)> {
        let around = path.rmatch_indices('.').map(|(at, _)| &path[..at]);
        let mut paths = std::iter::once(path).chain(around);
        paths.find_map(|path| Some((path, self.step(path, state)?)))
    }

    /// The loop without a name around the step at *path* whose steps are written in *group*.
    pub fn unnamed_loop_in(&self, group: &str, path: &str, state: &Value) -> Option<&Step> {
        let (_, step) = self.nearest(path, state)?;
        let (place, _) = without_passes(group);
        let unnamed = self.unnamed.get(&place)?.iter();
        let mut around = unnamed.filter_map(|id| self.steps.get(id));
        around.find(|it| {
            it.kind == "loop" && starts_with_place(&step.document_path, &it.document_path)
        })
    }

    /// Whether more than one step can write *path*.
    pub fn is_shared(&self, path: &str) -> bool {
        self.steps_at(path).len() > 1
    }

    fn steps_at(&self, path: &str) -> Vec<&Step> {
        let (place, _) = without_passes(path);
        // The step that writes a reflector's plan runs in its `inner`.
        let outside = || self.places.get(&place.replace(".inner.", "."));
        let steps = self.places.get(&place).or_else(outside);
        let steps = steps.into_iter().flatten();
        steps.filter_map(|id| self.steps.get(id)).collect()
    }

    /// Whether *step* is in the branch that the `if` around it says it took.
    fn is_in_branch(&self, step: &Step, path: &str, state: &Value) -> bool {
        let taken = |word: &str| {
            let (decides, _) = step.document_path.rsplit_once(&format!(".{word}["))?;
            let place = self.steps.get(decides)?.state_path.as_deref()?;
            let decided = in_the_same_pass(place, path, false, state)?;
            let node = inside(state, &decided.split('.').collect::<Vec<_>>())?;
            Some(node.pointer("/meta/branch")?.as_str()? == word)
        };
        taken("then").or_else(|| taken("else")) == Some(true)
    }

    /// Where the step at *document_path* is among all of them.
    pub fn place_of(&self, document_path: &str) -> Option<usize> {
        self.order.get(document_path).copied()
    }

    /// The step that decided at *path* with its *field*, `if` or `while`. One without a name says the
    /// path of what is around it, so it is only known when there is no other one there.
    pub fn deciding(&self, path: &str, field: &str) -> Option<&Step> {
        let (place, _) = without_passes(path);
        let decides = |id: &String| {
            let step = self.steps.get(id)?;
            let asks = step.condition.as_ref().is_some_and(|it| it.field == field);
            asks.then_some(step)
        };
        let named = self.places.get(&place).into_iter().flatten();
        if let Some(step) = named.filter_map(decides).next() {
            return Some(step);
        }
        // In a loop it is asked in a pass, and it stands in the loop.
        let around = place.strip_suffix(".iter_<N>").unwrap_or(&place);
        let mut unnamed = self.unnamed.get(around)?.iter().filter_map(decides);
        unnamed.next().filter(|_| unnamed.next().is_none())
    }

    /// The question that the engine asks right after the step at *path*: the row that asks it, its
    /// field (`if` or `while`), and for a `while` how many passes there are then.
    pub fn question_after(
        &self,
        path: &str,
        state: &Value,
    ) -> Option<(String, &'static str, Option<u32>)> {
        let step = self.step(path, state)?;
        let (list, nth) = step.document_path.rsplit_once('[')?;
        let nth: usize = nth.trim_end_matches(']').parse().ok()?;
        let (around, _) = path.rsplit_once('.')?;
        let asks =
            |step: &Step, field: &str| step.condition.as_ref().is_some_and(|it| it.field == field);
        if let Some(next) = self.steps.get(&format!("{list}[{}]", nth + 1)) {
            let row = match &next.name {
                Some(name) => format!("{around}.{}", name.text),
                None => around.to_string(),
            };
            return asks(next, "if").then_some((row, "if", None));
        }
        let holder = self.steps.get(list.strip_suffix(".body")?)?;
        if !asks(holder, "while") {
            return None;
        }
        match around.rsplit_once('.') {
            Some((row, pass)) if pass_index(pass).is_some() => {
                Some((row.to_string(), "while", Some(pass_index(pass)? + 1)))
            }
            // Without a name its passes have no place of their own.
            _ => Some((around.to_string(), "while", None)),
        }
    }

    /// The steps of each `finally:` of the document around what is at *path*: where each one is in
    /// *state*.
    pub fn cleaned_up_around(&self, path: &str, state: &Value) -> Vec<String> {
        let nearest = self.nearest(path, state);
        let place = nearest.map_or("", |(_, step)| &step.document_path);
        let is_around = |holder: &str| {
            holder.is_empty() || starts_with_place(place, holder.trim_end_matches('.'))
        };
        let mut found: Vec<(usize, String)> = Vec::new();
        for (place, other) in &self.steps {
            let Some((holder, _)) = place.rsplit_once("finally[") else {
                continue;
            };
            let at = other.state_path.as_deref().filter(|_| is_around(holder));
            let at = at.and_then(|at| in_the_same_pass(at, path, false, state));
            found.extend(at.map(|at| (self.order[place], at)));
        }
        found.sort();
        found.into_iter().map(|(_, it)| it).collect()
    }

    /// The step at *place*, its `document_path`, and all steps in it that a run can get to before it
    /// ends after the one at *until*, or all of them.
    pub fn inside(&self, place: &str, until: Option<&str>) -> Vec<&Step> {
        let is_in = |step: &Step, place: &str| starts_with_place(&step.document_path, place);
        let mut steps: Vec<&Step> = self.steps.values().collect();
        steps.retain(|step| is_in(step, place));
        steps.sort_by_key(|step| self.order[&step.document_path]);
        let Some(last) = until.and_then(|until| self.steps.get(until)) else {
            return steps;
        };
        // An earlier pass of a loop around both gets to what comes after it.
        let loops = steps.iter().filter(|step| step.kind == "loop");
        let mut around = loops.filter(|step| is_in(last, &step.document_path));
        let around = around.next().map(|step| step.document_path.clone());
        let end = self.order[&last.document_path];
        steps.retain(|step| {
            let is_again = around.as_ref().is_some_and(|around| is_in(step, around));
            is_again || is_in(step, &last.document_path) || self.order[&step.document_path] < end
        });
        steps
    }

    /// The names of the steps in the branch *word* (`then`, `else`) of *step*.
    pub fn names_in(&self, step: &Step, word: &str) -> Vec<String> {
        let branch = format!("{}.{word}[", step.document_path);
        let steps = (0..).map_while(|nth| self.steps.get(&format!("{branch}{nth}]")));
        let names = steps.map(|step| match &step.name {
            Some(name) => name.text.clone(),
            None => step.kind.clone(),
        });
        names.collect()
    }

    /// What *step* reads, as it is in *state*: for the step at *path*, or for its question, which
    /// is asked in the pass *path* names. With *field*, only what that field of it reads.
    pub fn reads<'a>(
        &'a self,
        step: &'a Step,
        field: Option<&str>,
        path: &str,
        state: &'a Value,
    ) -> Vec<Found<'a>> {
        let place = field.map(|field| format!("{}.{field}", step.document_path));
        let in_field = |read: &&Read| {
            let place = place.as_deref();
            place.is_none_or(|place| starts_with_place(&read.document_path, place))
        };
        let mut found: Vec<Found> = Vec::new();
        for read in step.reads.iter().filter(in_field) {
            if found.iter().any(|known| known.reference == read.path) {
                continue;
            }
            let used_by = self.used_by.get(&step.document_path);
            found.extend(self.find(read, used_by, path, state));
        }
        found
    }

    /// *used_by* is the place of the `use` step whose document reads it.
    fn find<'a>(
        &self,
        read: &'a Read,
        used_by: Option<&String>,
        path: &str,
        state: &'a Value,
    ) -> Option<Found<'a>> {
        let reference = read.path.as_str();
        let parts: Vec<&str> = reference.split('.').collect();
        let written_by = read.step.as_ref().and_then(|step| self.steps.get(step));
        let Some(place) = written_by.and_then(|step| step.state_path.as_deref()) else {
            if let Some(user) = used_by {
                // The inputs of the run aren't those of a document that it uses.
                let ("input", name) = (parts[0], &parts[1..]) else {
                    return None;
                };
                let user = in_the_same_pass(user, path, false, state)?;
                let user = inside(state, &user.split('.').collect::<Vec<_>>())?;
                return Some(Found {
                    reference,
                    step: None,
                    value: inside(user.pointer("/meta/inputs")?, name)?,
                });
            }
            return Some(Found {
                reference,
                step: None,
                value: inside(state, &parts)?,
            });
        };
        let name = place.rsplit('.').next()?;
        let at = parts.iter().rposition(|part| *part == name)?;
        let one_back = parts[..at].contains(&"prev");
        let step = in_the_same_pass(place, path, one_back, state)?;
        let node = inside(state, &step.split('.').collect::<Vec<_>>())?;
        Some(Found {
            reference,
            value: inside(node, &parts[at + 1..])?,
            step: Some(step),
        })
    }
}

/// What the `use` step at *place* in the state, which names *document*, has run.
pub fn text_that_ran<'a>(
    used: &'a [UsedText],
    place: &str,
    document: &str,
) -> Option<&'a UsedText> {
    let path = place.replace("iter_<N>", "iter_*");
    let mut used = used.iter();
    used.find(|used| used.path == path && used.document == document.trim())
}

/// Where the state has a step that is at *own* in its document, when the `use` step at *place* runs
/// that.
pub fn place_in(place: &str, own: &str) -> String {
    format!("{place}{}", own.strip_prefix("prime").unwrap_or(own))
}

/// The steps of a plan that a model wrote: each one's name and type.
pub fn steps_of_a_plan(text: &str) -> Vec<(Option<String>, String)> {
    let steps = outline(text, Path::new("plan.yml")).steps;
    let named = steps.into_iter().map(|step| {
        let name = step.name.map(|name| name.text);
        (name, step.kind)
    });
    named.collect()
}

fn outline(text: &str, path: &Path) -> Outline {
    let options = InspectOptions {
        format: Format::of(path).unwrap_or_default(),
        ..InspectOptions::default()
    };
    inspect(text, &options).outline
}

pub fn starts_with_place(document_path: &str, place: &str) -> bool {
    let rest = document_path.strip_prefix(place);
    rest.is_some_and(|rest| rest.is_empty() || rest.starts_with(['.', '[']))
}

pub fn pass_index(segment: &str) -> Option<u32> {
    segment.strip_prefix("iter_")?.parse().ok()
}

/// `prime.fix.iter_2.patch` as the outline has it, and its passes.
fn without_passes(path: &str) -> (String, Vec<u32>) {
    let mut passes = Vec::new();
    let segments = path.split('.').map(|segment| {
        let pass = pass_index(segment);
        passes.extend(pass);
        pass.map_or(segment, |_| "iter_<N>")
    });
    let place = segments.collect::<Vec<_>>().join(".");
    (place, passes)
}

/// The path of the step at *place* that the step at *path* sees: in the passes both are in, or the
/// one before with *one_back*, and in the last pass of a loop that only the first is in.
fn in_the_same_pass(place: &str, path: &str, one_back: bool, state: &Value) -> Option<String> {
    let mut own: Vec<&str> = path.split('.').collect();
    let open = place.split('.').filter(|part| *part == "iter_<N>").count();
    let mut nth = 0;
    let mut found: Vec<String> = Vec::new();
    for part in place.split('.') {
        if part != "iter_<N>" {
            if own.get(found.len()).is_some_and(|own| *own != part) {
                own.clear();
            }
            found.push(part.to_string());
            continue;
        }
        nth += 1;
        let shared = own.get(found.len()).and_then(|own| pass_index(own));
        let pass = match shared {
            Some(pass) if one_back && nth == open => pass.checked_sub(1)?,
            Some(pass) => pass,
            None => {
                let parts: Vec<&str> = found.iter().map(String::as_str).collect();
                let passes = inside(state, &parts)?.as_object()?.keys();
                passes.filter_map(|key| pass_index(key)).max()?
            }
        };
        found.push(format!("iter_{pass}"));
    }
    Some(found.join("."))
}

fn inside<'a>(value: &'a Value, parts: &[&str]) -> Option<&'a Value> {
    parts.iter().try_fold(value, |value, part| match value {
        Value::Array(items) => items.get(part.parse::<usize>().ok()?),
        _ => value.get(part),
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const DOCUMENT: &str = "
effects:
  - type: loop
    name: outer
    each: {in: input.items, as: item}
    body:
      - type: loop
        name: fix
        max_iterations: 3
        while: {mode: model, template: '{{prime.review.value}} {{input.goal}} Again?'}
        body:
          - {type: prompt, name: patch, template: '{{prime.fix.prev.review.value}}'}
          - {type: prompt, name: review, template: '{{prime.patch.value}}'}
  - {type: prompt, name: sum, template: '{{prime.outer.last.fix.last.review.value}}'}
";

    fn state() -> Value {
        let pass = |n: u32| json!({"patch": {"value": format!("p{n}")}, "review": {"value": format!("r{n}")}});
        json!({"input": {"goal": "it works"}, "prime": {"outer": {
            "iter_0": {"fix": {"iter_0": pass(0)}},
            "iter_1": {"fix": {"iter_0": pass(10), "iter_1": pass(11)}},
        }}})
    }

    fn read_by(path: &str) -> Vec<(String, Value)> {
        let document = RunDocument::read(DOCUMENT, Path::new("a.yml"));
        let state = state();
        let (step, field) = match document.deciding(path, "while") {
            Some(step) => (step, Some("while")),
            None => (document.step(path, &state).unwrap(), None),
        };
        let reads = document.reads(step, field, path, &state);
        let reads = reads.into_iter();
        let read = reads.map(|read| (read.step.unwrap_or_default(), read.value.clone()));
        read.collect()
    }

    #[test]
    fn a_step_reads_from_its_own_pass_and_with_prev_from_the_one_before() {
        let review = read_by("prime.outer.iter_1.fix.iter_1.review");
        let patch = "prime.outer.iter_1.fix.iter_1.patch";
        assert_eq!(review, [(patch.to_string(), json!("p11"))]);
        let patch = read_by("prime.outer.iter_1.fix.iter_1.patch");
        assert_eq!(patch[0].1, json!("r10"));
        assert!(read_by("prime.outer.iter_1.fix.iter_0.patch").is_empty());
    }

    #[test]
    fn a_question_reads_from_the_pass_it_is_asked_after() {
        let asked = read_by("prime.outer.iter_1.fix");
        assert_eq!(asked[0].1, json!("r11"));
        assert_eq!(asked[1], (String::new(), json!("it works")));
    }

    #[test]
    fn a_step_outside_a_loop_reads_from_its_last_pass() {
        assert_eq!(read_by("prime.sum")[0].1, json!("r11"));
    }

    #[test]
    fn a_question_without_a_name_is_known_when_it_is_the_only_one_there() {
        let one = "effects: [{type: if, if: {mode: cel, expr: 'true'}, then: []}]";
        let one = RunDocument::read(one, Path::new("a.yml"));
        assert_eq!(
            one.deciding("prime", "if").unwrap().document_path,
            "effects[0]"
        );
        assert!(one.deciding("prime", "while").is_none());
        let step = "{type: if, if: {mode: cel, expr: 'true'}, then: []}";
        let two = format!("effects: [{step}, {step}]");
        let two = RunDocument::read(&two, Path::new("a.yml"));
        assert!(two.deciding("prime", "if").is_none());
    }

    #[test]
    fn what_a_group_gets_to_before_its_run_ends_has_the_earlier_passes_whole() {
        let text = "
effects:
  - type: dynamic
    name: room
    effects:
      - {type: tool, name: a, provider: cel}
      - type: loop
        name: again
        max_iterations: 2
        body:
          - {type: tool, name: b, provider: cel}
          - {type: tool, name: c, provider: cel}
      - {type: tool, name: d, provider: cel}
";
        let document = RunDocument::read(text, Path::new("a.yml"));
        let names = |until: Option<&str>| {
            let steps = document.inside("effects[0]", until).into_iter();
            let names = steps.map(|step| step.name.as_ref().unwrap().text.as_str());
            names.collect::<Vec<_>>().join(" ")
        };
        assert_eq!(names(None), "room a again b c d");
        assert_eq!(names(Some("effects[0].effects[0]")), "room a");
        assert_eq!(
            names(Some("effects[0].effects[1].body[0]")),
            "room a again b c"
        );
    }

    #[test]
    fn a_name_in_both_branches_is_the_step_of_the_branch_that_was_taken() {
        let both = "
effects:
  - type: if
    name: fine
    if: {mode: cel, expr: 'true'}
    then: [{type: yield, name: verdict, template: a}]
    else: [{type: prompt, name: verdict, template: b}]
  - type: if
    if: {mode: cel, expr: 'true'}
    then: [{type: yield, name: word, template: a}]
    else: [{type: prompt, name: word, template: b}]
";
        let both = RunDocument::read(both, Path::new("a.yml"));
        let kind = |path: &str, state: &Value| both.step(path, state).unwrap().kind.clone();
        for (branch, expected) in [("then", "yield"), ("else", "prompt")] {
            let state = json!({"prime": {"fine": {"meta": {"branch": branch}}}});
            assert_eq!(kind("prime.fine.verdict", &state), expected);
        }
        // Without a name the state doesn't have the branch, but what ran.
        let state = json!({"prime": {"word": {"meta": {"prompt_type": "text"}}}});
        assert_eq!(kind("prime.word", &state), "prompt");
    }
}
