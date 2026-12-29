//! The form of a question as the page shows it, and what somebody writes into it. The page never
//! handles the values of an answer: it says what is chosen and typed, and the answer is made here.

use electricity_ask::{Places, look_at_answer};
use electricity_json::WriteMode;
use electricity_value::{Dict, Value};
use serde::{Deserialize, Serialize};
use specta::Type;

#[derive(Debug, Clone, PartialEq, Serialize, Type)]
pub struct Form {
    pub title: String,
    pub details: Option<String>,
    /// It has one field, and the answer is its value.
    pub is_single: bool,
    pub fields: Vec<FormField>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Type)]
pub struct FormField {
    pub name: String,
    pub question: String,
    pub kind: FieldKind,
    /// None if the answer is written, not chosen.
    pub options: Option<Vec<FormOption>>,
    /// Beside the options one can write an answer of one's own.
    pub takes_own: bool,
    /// The options are put in an order.
    pub is_ordered: bool,
    /// How many lines there are to write in, if more than one.
    pub lines: Option<u32>,
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub format: Option<String>,
    pub is_required: bool,
    pub page: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Type)]
#[serde(rename_all = "lowercase")]
pub enum FieldKind {
    Text,
    Integer,
    Number,
    Boolean,
    List,
}

#[derive(Debug, Clone, PartialEq, Serialize, Type)]
pub struct FormOption {
    pub label: String,
    pub description: Option<String>,
    pub preview: Option<String>,
}

/// What somebody has put into one field so far.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, Type)]
#[serde(default)]
pub struct FieldDraft {
    /// What is typed. Of a list without options, each line is an entry.
    pub text: String,
    /// The places of what is chosen, in the order in which it is to be. The entries of `own` have
    /// the places after the last option.
    pub chosen: Vec<u32>,
    /// The answers of one's own beside the options. Only the chosen ones count.
    pub own: Vec<String>,
    pub yes: Option<bool>,
}

/// What there is to say of a draft.
#[derive(Debug, Clone, PartialEq, Serialize, Type)]
pub struct LookedAt {
    /// Of each field, whether it is asked now.
    pub asked: Vec<bool>,
    pub problems: Vec<FieldProblem>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Type)]
pub struct FieldProblem {
    /// The field's place. None if it is about the whole answer.
    pub field: Option<u32>,
    /// `needs an answer`
    pub message: String,
}

fn get<'a>(dict: &'a Dict, key: &str) -> Option<&'a Value> {
    dict.get(&Value::from(key))
}

fn text(dict: &Dict, key: &str) -> Option<String> {
    Some(get(dict, key)?.as_str()?.to_string())
}

fn is_set(dict: &Dict, key: &str) -> bool {
    get(dict, key).and_then(Value::as_bool) == Some(true)
}

fn list<'a>(dict: &'a Dict, key: &str) -> Option<&'a [Value]> {
    get(dict, key).and_then(Value::as_list)
}

/// The value as one would type it.
pub(crate) fn as_typed(value: &Value) -> String {
    match value {
        Value::Str(text) => text.clone(),
        Value::None => String::new(),
        other => electricity_json::dumps(other, WriteMode::COMPACT).unwrap_or_default(),
    }
}

fn is_same(left: &Value, right: &Value) -> bool {
    // `1` and `true` are two values, and as text they differ.
    left == right && as_typed(left) == as_typed(right)
}

fn fields(form: &Value) -> impl Iterator<Item = &Dict> {
    let fields = form.as_dict().and_then(|form| list(form, "fields"));
    fields.unwrap_or_default().iter().filter_map(Value::as_dict)
}

fn is_single(form: &Value) -> bool {
    form.as_dict().is_some_and(|form| is_set(form, "single"))
}

impl Form {
    /// *form* is the `form` of a `question.json`.
    pub fn of(form: &Value) -> Self {
        let own = |key: &str| form.as_dict().and_then(|form| text(form, key));
        Form {
            title: own("title").unwrap_or_default(),
            details: own("details"),
            is_single: is_single(form),
            fields: fields(form).map(FormField::of).collect(),
        }
    }
}

impl FormField {
    fn of(field: &Dict) -> Self {
        let number = |key: &str| as_typed(get(field, key)?).parse::<f64>().ok();
        let option = |option: &Value| {
            let option = option.as_dict()?;
            Some(FormOption {
                label: text(option, "label").unwrap_or_default(),
                description: text(option, "description"),
                preview: text(option, "preview"),
            })
        };
        let options = list(field, "options");
        FormField {
            name: text(field, "name").unwrap_or_default(),
            question: text(field, "question").unwrap_or_default(),
            kind: match text(field, "type").as_deref() {
                Some("integer") => FieldKind::Integer,
                Some("number") => FieldKind::Number,
                Some("boolean") => FieldKind::Boolean,
                Some("array") => FieldKind::List,
                _ => FieldKind::Text,
            },
            options: options.map(|all| all.iter().filter_map(option).collect()),
            takes_own: is_set(field, "other"),
            is_ordered: is_set(field, "order"),
            lines: number("lines").map(|lines| lines as u32),
            min: number("min"),
            max: number("max"),
            format: text(field, "format"),
            is_required: is_set(field, "required"),
            page: text(field, "page"),
        }
    }
}

fn values_of_options(field: &Dict) -> Option<Vec<&Value>> {
    let options = list(field, "options")?.iter();
    let options = options.filter_map(Value::as_dict);
    Some(options.filter_map(|it| get(it, "value")).collect())
}

/// Whether the answer to *field* is a switch: true or false without options.
fn is_switch(field: &Dict) -> bool {
    get(field, "type").and_then(Value::as_str) == Some("boolean")
}

/// What the fields have when the form opens: their defaults.
pub fn first_draft(form: &Value) -> Vec<FieldDraft> {
    let draft = |field: &Dict| {
        let mut draft = FieldDraft::default();
        let Some(default) = get(field, "default") else {
            return draft;
        };
        let entries = match default {
            Value::List(entries) => entries.as_slice(),
            one => std::slice::from_ref(one),
        };
        if let Some(options) = values_of_options(field) {
            for entry in entries {
                let option = options.iter().position(|option| is_same(option, entry));
                let place = option.unwrap_or_else(|| {
                    draft.own.push(as_typed(entry));
                    options.len() + draft.own.len() - 1
                });
                draft.chosen.push(place as u32);
            }
        } else if is_switch(field) {
            draft.yes = default.as_bool();
        } else {
            let entries = entries.iter().map(as_typed);
            draft.text = entries.collect::<Vec<_>>().join("\n");
        }
        draft
    };
    fields(form).map(draft).collect()
}

/// The answer to one field. A field that somebody has cleared is `null`: without a value it would
/// get its default.
fn answer_to(field: &Dict, draft: &FieldDraft) -> Value {
    let is_list = get(field, "type").and_then(Value::as_str) == Some("array");
    if let Some(options) = values_of_options(field) {
        let value_at = |place: &u32| {
            let place = *place as usize;
            match options.get(place) {
                Some(option) => Some((*option).clone()),
                None => {
                    let own = draft.own.get(place - options.len())?;
                    // As an empty line in a list without options.
                    if is_list && own.trim().is_empty() {
                        return None;
                    }
                    Some(Value::from(own.as_str()))
                }
            }
        };
        let mut chosen = draft.chosen.iter().filter_map(value_at);
        return match is_list {
            true => Value::List(chosen.collect()),
            false => chosen.next().unwrap_or(Value::None),
        };
    }
    if is_switch(field) {
        return draft.yes.map_or(Value::None, Value::Bool);
    }
    if !is_list {
        return Value::from(draft.text.as_str());
    }
    let default = list(field, "default").unwrap_or_default();
    let texts: Vec<String> = default.iter().map(as_typed).collect();
    if !default.is_empty() && draft.text == texts.join("\n") {
        return Value::List(default.to_vec());
    }
    let lines = draft.text.lines().map(str::trim);
    let lines = lines.filter(|line| !line.is_empty());
    let entry = |line: &str| match texts.iter().position(|text| text == line) {
        // An entry that was there stays a number or true or false.
        Some(at) => default[at].clone(),
        None => Value::from(line),
    };
    Value::List(lines.map(entry).collect())
}

/// What is asked and what is wrong, and the answer that is to be sent.
pub fn look_at(
    form: &Value,
    draft: &[FieldDraft],
    places: Option<&dyn Places>,
) -> (LookedAt, Value) {
    let names: Vec<String> = names(form);
    let empty = FieldDraft::default();
    let drafts = draft.iter().chain(std::iter::repeat(&empty));
    let mut answers = fields(form).zip(drafts);
    let answer = match is_single(form) {
        true => answers
            .next()
            .map_or(Value::None, |(field, draft)| answer_to(field, draft)),
        false => {
            let answers = names.iter().zip(answers);
            let answers = answers.map(|(name, (field, draft))| {
                (Value::from(name.as_str()), answer_to(field, draft))
            });
            Value::Dict(answers.collect())
        }
    };
    let looked = look_at_answer(form, &answer, places);
    let problems = looked.problems.iter();
    let problems = problems.map(|problem| FieldProblem {
        field: names
            .iter()
            .position(|name| *name == problem.at)
            .map(|at| at as u32),
        message: problem.message.clone(),
    });
    let said = LookedAt {
        asked: names
            .iter()
            .map(|name| looked.asked.contains(name))
            .collect(),
        problems: problems.map(|it| at_the_only_field(form, it)).collect(),
    };
    (said, looked.answer)
}

fn names(form: &Value) -> Vec<String> {
    fields(form)
        .map(|field| text(field, "name").unwrap_or_default())
        .collect()
}

fn at_the_only_field(form: &Value, problem: FieldProblem) -> FieldProblem {
    let field = problem.field.or(is_single(form).then_some(0));
    FieldProblem { field, ..problem }
}

/// What the run said of an answer that it refused, each at its field: `what: needs an answer`.
pub fn refused(form: &Value, errors: Vec<String>) -> Vec<FieldProblem> {
    let names = names(form);
    let at_its_field = |error: String| {
        let named = error.split_once(": ").and_then(|(name, message)| {
            let field = names.iter().position(|it| it == name)?;
            Some((field as u32, message.to_string()))
        });
        let (field, message) = named.map_or((None, error), |(at, message)| (Some(at), message));
        at_the_only_field(form, FieldProblem { field, message })
    };
    errors.into_iter().map(at_its_field).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn form(text: &str) -> Value {
        electricity_json::loads(text).unwrap()
    }

    /// Every kind of field, each with a default.
    fn every_kind() -> Value {
        form(
            r#"{"title": "T", "fields": [
            {"name": "one", "question": "One?", "type": "integer", "required": true, "default": 2,
             "options": [{"value": 1, "label": "One"}, {"value": 2, "label": "Two"}]},
            {"name": "own", "question": "?", "type": "string", "required": true, "other": true,
             "options": [{"value": "a", "label": "A"}], "default": "mine"},
            {"name": "some", "question": "?", "type": "array", "order": true, "required": false,
             "options": [{"value": "x", "label": "X"}, {"value": "y", "label": "Y"}], "default": ["y", "x"]},
            {"name": "free", "question": "?", "type": "array", "required": true, "default": [1, true, "t"]},
            {"name": "yes", "question": "?", "type": "boolean", "required": true, "default": false},
            {"name": "much", "question": "?", "type": "number", "min": 0.5, "max": 9, "required": false, "default": 1.5},
            {"name": "text", "question": "?", "type": "string", "lines": 3, "required": false, "default": "a\nb"},
            {"name": "why", "question": "?", "type": "string", "required": true, "when": "one == 1"}]}"#,
        )
    }

    fn sent(form: &Value, draft: &[FieldDraft]) -> String {
        let (looked, answer) = look_at(form, draft, None);
        assert_eq!(looked.problems, []);
        let text = electricity_json::dumps(&answer, WriteMode::COMPACT).unwrap();
        text.replace("\": ", "\":").replace(", ", ",")
    }

    #[test]
    fn the_first_draft_is_the_defaults_with_their_own_types() {
        let form = every_kind();
        let expected = r#"{"one":2,"own":"mine","some":["y","x"],"free":[1,true,"t"],"yes":false,"much":"1.5","text":"a\nb"}"#;
        assert_eq!(sent(&form, &first_draft(&form)), expected);
    }

    #[test]
    fn every_answer_of_ones_own_in_a_default_stays_and_at_its_place() {
        let of = |more: &str| {
            let form = form(&format!(
                r#"{{"title": "T", "single": true, "fields": [{{"name": "value", "question": "?",
                "type": "array", "required": true, "other": true, {more},
                "options": [{{"value": "a", "label": "A"}}, {{"value": "b", "label": "B"}}]}}]}}"#
            ));
            let draft = first_draft(&form);
            (form, draft)
        };
        let (several, mut draft) = of(r#""default": ["x", "y"]"#);
        assert_eq!(draft[0].own, ["x", "y"]);
        assert_eq!(sent(&several, &draft), r#"["x","y"]"#);
        // What somebody changes leaves the others as they are.
        draft[0].chosen.push(0);
        draft[0].own[1] = "z".to_string();
        assert_eq!(sent(&several, &draft), r#"["x","z","a"]"#);
        draft[0].chosen.remove(0);
        assert_eq!(sent(&several, &draft), r#"["z","a"]"#);

        let (ordered, mut draft) = of(r#""order": true, "default": ["x", "a"]"#);
        assert_eq!(draft[0].chosen, [2, 0]);
        assert_eq!(sent(&ordered, &draft), r#"["x","a"]"#);
        draft[0].chosen.reverse();
        assert_eq!(sent(&ordered, &draft), r#"["a","x"]"#);
        // One whose text was taken out is no entry any more.
        draft[0].own[0] = " ".to_string();
        assert_eq!(sent(&ordered, &draft), r#"["a"]"#);
        // A place that nothing has is no answer.
        draft[0].chosen = vec![1, 9];
        assert_eq!(sent(&ordered, &draft), r#"["b"]"#);
    }

    #[test]
    fn a_field_that_was_cleared_does_not_get_its_default_back() {
        let form = every_kind();
        let mut draft = first_draft(&form);
        draft[5].text.clear();
        draft[6].text.clear();
        draft[2].chosen.clear();
        let (looked, answer) = look_at(&form, &draft, None);
        assert_eq!(looked.problems, []);
        let value = electricity_ask::check_answer(&form, &answer, None).unwrap();
        let value = value.as_dict().unwrap();
        assert_eq!(get(value, "much"), Some(&Value::None));
        assert_eq!(get(value, "text"), Some(&Value::None));
        assert_eq!(get(value, "some"), Some(&Value::List(Vec::new())));
        draft[4].yes = None;
        let (looked, _) = look_at(&form, &draft, None);
        let needed = FieldProblem {
            field: Some(4),
            message: "needs an answer".to_string(),
        };
        assert_eq!(looked.problems, [needed]);
    }

    #[test]
    fn a_line_that_was_there_keeps_its_type_and_a_new_one_is_a_text() {
        let form = every_kind();
        let mut draft = first_draft(&form);
        draft[3].text = "true\n\n 1 \n12".to_string();
        assert!(sent(&form, &draft).contains(r#""free":[true,1,"12"]"#));
    }

    #[test]
    fn what_a_hidden_field_has_is_not_sent_and_a_shown_one_is_asked() {
        let form = every_kind();
        let mut draft = first_draft(&form);
        draft[7].text = "because".to_string();
        assert!(!sent(&form, &draft).contains("because"));
        assert_eq!(look_at(&form, &draft, None).0.asked.last(), Some(&false));
        draft[0].chosen = vec![0];
        assert!(sent(&form, &draft).contains(r#""why":"because""#));
        assert_eq!(look_at(&form, &draft, None).0.asked.last(), Some(&true));
    }

    #[test]
    fn what_is_wrong_with_the_only_field_stands_at_it() {
        let form = form(
            r#"{"title": "How many?", "single": true, "fields": [
            {"name": "value", "question": "How many?", "type": "integer", "min": 3, "required": true}]}"#,
        );
        let draft = FieldDraft {
            text: "2".to_string(),
            ..FieldDraft::default()
        };
        let (looked, _) = look_at(&form, &[draft], None);
        assert_eq!(looked.problems[0].field, Some(0));
        assert_eq!(looked.problems[0].message, "must be at least 3, not 2");
        let refused = refused(&form, vec!["must be at least 3, not 2".to_string()]);
        assert_eq!(refused, looked.problems);
    }

    #[test]
    fn a_refusal_of_the_run_is_put_at_its_field() {
        let errors = [
            "own: needs an answer",
            "there is no field 'x'.",
            "https: no field",
        ];
        let errors = errors.map(str::to_string).to_vec();
        let fields = refused(&every_kind(), errors).into_iter();
        let fields: Vec<_> = fields.map(|it| (it.field, it.message)).collect();
        assert_eq!(fields[0], (Some(1), "needs an answer".to_string()));
        assert_eq!(fields[1], (None, "there is no field 'x'.".to_string()));
        assert_eq!(fields[2], (None, "https: no field".to_string()));
    }

    /// The forms that both engines were tried with, and their answers.
    #[test]
    fn every_recorded_form_is_shown_and_its_defaults_are_the_same() {
        let file = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let file = file.join("../../../tests/ask/forms.json");
        let recorded = form(&std::fs::read_to_string(file).unwrap());
        let mut shown = 0;
        for entry in list(recorded.as_dict().unwrap(), "forms").unwrap() {
            let Some(form) = get(entry.as_dict().unwrap(), "form") else {
                continue;
            };
            shown += 1;
            let view = Form::of(form);
            let draft = first_draft(form);
            assert_eq!(view.fields.len(), draft.len());
            assert!(view.fields.iter().all(|field| !field.question.is_empty()));
            let (looked, answer) = look_at(form, &draft, None);
            let defaults = electricity_ask::default_answer(form, None);
            match looked.problems.is_empty() {
                true => assert_eq!(
                    electricity_ask::check_answer(form, &answer, None),
                    defaults,
                    "{form:?}"
                ),
                false => assert!(defaults.is_err(), "{form:?}: {looked:?}"),
            }
        }
        assert!(shown > 30, "{shown}");
    }
}
