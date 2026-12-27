//! The document that a run ran: which of its steps a path in the state belongs to, what a decision
//! asks, and what a step reads.

use std::collections::HashMap;
use std::path::Path;

use electricity_compiler::inspect::{Format, InspectOptions, Outline, Read, Step, inspect};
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
    pub fn read(text: &str, path: &Path) -> Self {
        let mut document = RunDocument::default();
        document.add(&outline(text, path).steps, "prime");
        document
    }

    fn add(&mut self, steps: &[Step], around: &str) {
        for step in steps {
            let place = step.state_path.as_deref();
            let by_place = match place {
                Some(place) => self.places.entry(place.to_string()),
                None => self.unnamed.entry(around.to_string()),
            };
            by_place.or_default().push(step.document_path.clone());
            self.add(&step.steps, place.unwrap_or(around));
            let without_steps = Step {
                steps: Vec::new(),
                ..step.clone()
            };
            self.steps.insert(step.document_path.clone(), without_steps);
        }
    }

    /// The step that wrote *path*, `prime.triage.fix.iter_0.patch`.
    pub fn step(&self, path: &str) -> Option<&Step> {
        let (place, _) = without_passes(path);
        // The step that writes a reflector's plan runs in its `inner`.
        let outside = || self.places.get(&place.replace(".inner.", "."));
        let steps = self.places.get(&place).or_else(outside)?;
        self.steps.get(steps.first()?)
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
        let mut unnamed = self.unnamed.get(&place)?.iter().filter_map(decides);
        unnamed.next().filter(|_| unnamed.next().is_none())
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
            found.extend(self.find(read, path, state));
        }
        found
    }

    fn find<'a>(&self, read: &'a Read, path: &str, state: &'a Value) -> Option<Found<'a>> {
        let reference = read.path.as_str();
        let parts: Vec<&str> = reference.split('.').collect();
        let written_by = read.step.as_ref().and_then(|step| self.steps.get(step));
        let Some(place) = written_by.and_then(|step| step.state_path.as_deref()) else {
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

fn starts_with_place(document_path: &str, place: &str) -> bool {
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
            None => (document.step(path).unwrap(), None),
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
}
