//! The form of an `ask` step in a document that somebody writes, as a run will show it.

use std::path::Path;

use electricity_ask::{ReadOptions, read_form};
use electricity_compiler::inspect::Format;
use electricity_compiler::questions::known_when_it_runs;
use electricity_value::{Dict, Value};
use serde::Serialize;
use specta::Type;

use crate::answer_form::{self, FieldDraft, Form, LookedAt};
use crate::questions::AnswerPlaces;

#[derive(Debug, Clone, PartialEq, Serialize, Type)]
pub struct FormPreview {
    /// None if there is too much wrong with it to show it.
    pub form: Option<Form>,
    pub draft: Vec<FieldDraft>,
    pub looked: LookedAt,
    /// What is wrong with the form: `fields.what.options: is empty`.
    pub problems: Vec<String>,
    /// Some of it is only known when the step runs. Where a text is, its template is shown.
    pub is_open: bool,
}

/// The texts that a person reads, for which a template can stand.
const TEXTS: [&str; 6] = [
    "title",
    "details",
    "question",
    "label",
    "description",
    "preview",
];

/// The form of the *step* (`effects[1]`) of the document with this *text*, with the *draft* that
/// somebody tries it with, or its defaults. None if there is no such step, or it asks nothing.
pub fn preview(
    document: &Path,
    text: &str,
    step: &str,
    draft: Option<Vec<FieldDraft>>,
    home: &Path,
) -> Option<FormPreview> {
    let whole = match Format::of(document).unwrap_or_default() {
        Format::Json => electricity_json::loads(text).ok()?,
        Format::Toon => return None,
        Format::Yaml => electricity_yaml::load_yaml(text).ok()?,
    };
    let effect = at(&whole, step)?.as_dict()?;
    let get = |key: &str| effect.get(&Value::from(key));
    if get("provider")?.as_str()?.trim().to_lowercase() != "ask" {
        return None;
    }
    let empty = Dict::new();
    let params = get("params").and_then(Value::as_dict).unwrap_or(&empty);
    let options = ReadOptions {
        step: get("name").and_then(Value::as_str).unwrap_or("ask"),
        is_open: &known_when_it_runs,
        more_to_come: get("params_json").is_some_and(|value| !value.is_none()),
        places: None,
    };
    let reading = read_form(params, &options);
    let problems = reading.problems.iter();
    let problems = problems.map(|it| it.sentence("")).collect();
    let is_open = reading.form.is_none() && reading.problems.is_empty();
    let shown = match reading.form {
        Some(form) => Some(form),
        None => {
            let options = ReadOptions {
                is_open: &|_| false,
                more_to_come: false,
                ..options
            };
            read_form(&with_stand_ins(params), &options).form
        }
    };
    let Some(form) = shown.map(|form| form.data) else {
        return Some(FormPreview {
            form: None,
            draft: Vec::new(),
            looked: LookedAt {
                asked: Vec::new(),
                problems: Vec::new(),
            },
            problems,
            is_open,
        });
    };
    let first = answer_form::first_draft(&form);
    let draft = draft.filter(|draft| draft.len() == first.len());
    let draft = draft.unwrap_or(first);
    let works_in = document.parent().unwrap_or(document).to_path_buf();
    let places = AnswerPlaces::new(works_in, home);
    Some(FormPreview {
        form: Some(Form::of(&form)),
        looked: answer_form::look_at(&form, &draft, Some(&places)).0,
        draft,
        problems,
        is_open,
    })
}

/// What is at `effects[1].effects[0]`.
fn at<'a>(document: &'a Value, path: &str) -> Option<&'a Value> {
    let mut parts = path.split(['.', '[']).filter(|part| !part.is_empty());
    parts.try_fold(document, |found, part| {
        match (found, part.strip_suffix(']')) {
            (Value::List(entries), Some(place)) => entries.get(place.parse::<usize>().ok()?),
            (Value::Dict(entries), None) => entries.get(&Value::from(part)),
            _ => None,
        }
    })
}

/// The params with something to show in place of what is only known when the step runs: a text has
/// its template, options are one of it, and a limit or a default isn't there.
fn with_stand_ins(params: &Dict) -> Dict {
    let template = |value: &Value| match value {
        Value::Str(_) => value.clone(),
        other => {
            let from = other.as_dict().and_then(|it| it.get(&Value::from("from")));
            Value::from(format!(
                "{{{{{}}}}}",
                from.map(electricity_ask::as_typed).unwrap_or_default()
            ))
        }
    };
    let stand_in = |key: &Value, value: &Value| {
        let key = key.as_str().unwrap_or_default();
        match value {
            open if known_when_it_runs(open) => match key {
                "options" => Some(Value::List(vec![template(open)])),
                "value" => Some(template(open)),
                text if TEXTS.contains(&text) => Some(template(open)),
                _ => None,
            },
            Value::Dict(inside) => Some(Value::Dict(with_stand_ins(inside))),
            Value::List(entries) => {
                let entries = entries.iter().map(|entry| match entry {
                    Value::Dict(inside) => Value::Dict(with_stand_ins(inside)),
                    other => other.clone(),
                });
                Some(Value::List(entries.collect()))
            }
            other => Some(other.clone()),
        }
    };
    let shown = params
        .iter()
        .filter_map(|(key, value)| Some((key.clone(), stand_in(key, value)?)));
    let mut shown: Dict = shown.collect();
    let options = params.get(&Value::from("options"));
    if options.is_some_and(known_when_it_runs) {
        // The template that stands in for the options is a text, and not the default.
        shown.retain(|key, value| match key.as_str() {
            Some("default") => false,
            Some("type") => value.as_str() == Some("array"),
            _ => true,
        });
    }
    shown
}

#[cfg(test)]
mod tests {
    use super::*;

    fn of(params: &str, draft: Option<Vec<FieldDraft>>) -> FormPreview {
        let text = format!(
            "effects:\n- {{type: prompt, name: a, template: x}}\n- type: static\n  name: in\n  \
             effects:\n  - {{type: tool, name: go, provider: Ask, params: {params}}}\n"
        );
        let step = "effects[1].effects[0]";
        let document = Path::new("/nowhere/a.yml");
        preview(document, &text, step, draft, Path::new("/nowhere")).unwrap()
    }

    #[test]
    fn a_form_is_shown_with_what_is_tried_in_it() {
        let params = "{question: Go?, options: [yes please, 'no'], default: 'no'}";
        let shown = of(params, None);
        assert_eq!(shown.problems, [] as [String; 0]);
        assert!(!shown.is_open);
        assert_eq!(shown.draft[0].chosen, [1]);
        let shown = of(params, Some(vec![FieldDraft::default()]));
        assert_eq!(shown.looked.problems[0].message, "needs an answer");
        // The form has another number of fields since.
        assert_eq!(of(params, Some(Vec::new())).draft[0].chosen, [1]);
    }

    #[test]
    fn a_mistake_is_said_with_its_place() {
        let shown = of("{fields: {a: {question: A?, lines: 0}}}", None);
        assert_eq!(shown.form, None);
        assert!(
            shown.problems[0].starts_with("fields.a.lines: "),
            "{shown:?}"
        );
    }

    #[test]
    fn a_template_stands_where_its_text_will_be() {
        let shown = of(
            "{details: '{{{prime.draft.value}}}', fields: {what: {question: 'For {{input.who}}?', \
             options: {from: prime.names.value}, default: a}, n: {type: integer, min: '{{prime.n}}', \
             default: 3}}}",
            None,
        );
        assert_eq!(shown.problems, [] as [String; 0]);
        assert!(shown.is_open);
        let form = shown.form.unwrap();
        assert_eq!(form.details.as_deref(), Some("{{{prime.draft.value}}}"));
        assert_eq!(form.fields[0].question, "For {{input.who}}?");
        let options = form.fields[0].options.as_ref().unwrap();
        assert_eq!(options[0].label, "{{prime.names.value}}");
        assert_eq!(
            (form.fields[1].min, shown.draft[1].text.as_str()),
            (None, "3")
        );
    }

    #[test]
    fn a_step_that_asks_nothing_has_no_form() {
        let text = "effects:\n- {type: prompt, name: a, template: x}\n";
        let of = |step: &str| preview(Path::new("a.yml"), text, step, None, Path::new(""));
        assert_eq!(of("effects[0]"), None);
        assert_eq!(of("effects[7]"), None);
        assert_eq!(of("nothing"), None);
    }
}
