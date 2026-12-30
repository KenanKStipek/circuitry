//! What somebody has put into a form so far, and the answer that it is
//! (`ask/draft.py`). Circuitry Studio uses it, too.

use crate::Places;
use crate::answers::{Looked, fields_of, look_at_answer, still_fitting};
use crate::form::{Field, Kind};
use crate::plain::kind_of;
use crate::texts::as_text;
use electricity_value::pycompat::py_strip;
use electricity_value::{Dict, Value};

/// What is in one field.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Draft {
    /// What is typed. Of a list without options, each line is an entry.
    pub text: String,
    /// The places of what is chosen, in the order in which it is to be. The entries of
    /// `own` have the places after the last option.
    pub chosen: Vec<usize>,
    /// The answers of one's own beside the options. Only the chosen ones count.
    pub own: Vec<String>,
    pub yes: Option<bool>,
}

pub(crate) fn is_switch(field: &Field) -> bool {
    kind_of(field) == Kind::Boolean && field.choices().is_none()
}

/// The value as one would type it.
pub fn as_typed(value: &Value) -> String {
    match value {
        Value::None => String::new(),
        value => as_text(value),
    }
}

fn is_same(left: &Value, right: &Value) -> bool {
    // `1` and `true` are two values, and as text they differ.
    left == right && as_typed(left) == as_typed(right)
}

fn default_of(field: &Field) -> Option<&Value> {
    field.default.as_ref()?.known()
}

/// What the fields of *form* have when it opens: their defaults.
pub fn first_drafts(form: &Value) -> Vec<Draft> {
    drafts_with(form, None, None)
}

/// As [`first_drafts`], with what still fits of *filled_in*, which somebody has answered
/// before the form changed (`filled_in` in `question.json`).
pub fn drafts_with(
    form: &Value,
    filled_in: Option<&Value>,
    places: Option<&dyn Places>,
) -> Vec<Draft> {
    let (fields, is_single) = fields_of(form);
    let kept = still_fitting(&fields, is_single, filled_in, places);
    let first = |field: &Field| {
        let kept = kept.get(&Value::from(field.name.as_str()));
        first_draft(field, kept.or(default_of(field)))
    };
    fields.iter().map(first).collect()
}

fn first_draft(field: &Field, first: Option<&Value>) -> Draft {
    let mut draft = Draft::default();
    let Some(first) = first.filter(|it| !it.is_none()) else {
        return draft;
    };
    let entries = match first {
        Value::List(entries) => entries.as_slice(),
        one => std::slice::from_ref(one),
    };
    if let Some(options) = field.choices() {
        for entry in entries {
            let is_it = |value: Option<&Value>| value.is_some_and(|value| is_same(value, entry));
            let option = options.iter().position(|it| is_it(it.value.known()));
            let place = option.unwrap_or_else(|| {
                draft.own.push(as_typed(entry));
                options.len() + draft.own.len() - 1
            });
            draft.chosen.push(place);
        }
    } else if is_switch(field) {
        draft.yes = first.as_bool();
    } else {
        let entries: Vec<String> = entries.iter().map(as_typed).collect();
        draft.text = entries.join("\n");
    }
    draft
}

/// The answer to one field. A field that somebody has cleared is `null`: without a
/// value it would get its default.
fn answer_to(field: &Field, draft: &Draft) -> Value {
    let is_list = kind_of(field) == Kind::Array;
    if let Some(options) = field.choices() {
        let value_at = |place: &usize| match options.get(*place) {
            Some(option) => option.value.known().cloned(),
            None => {
                let own = draft.own.get(place - options.len())?;
                // As an empty line in a list without options.
                (!is_list || !py_strip(own).is_empty()).then(|| Value::from(own.as_str()))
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
    let default = default_of(field).and_then(Value::as_list);
    let default = default.unwrap_or_default();
    let texts: Vec<String> = default.iter().map(as_typed).collect();
    if !default.is_empty() && draft.text == texts.join("\n") {
        return Value::List(default.to_vec());
    }
    let lines = draft.text.split('\n').map(py_strip);
    let lines = lines.filter(|line| !line.is_empty());
    let entry = |line: &str| match texts.iter().position(|text| text == line) {
        // An entry that was there stays a number or true or false.
        Some(at) => default[at].clone(),
        None => Value::from(line),
    };
    Value::List(lines.map(entry).collect())
}

/// What is asked and what is wrong, and the answer that is to be sent. A field without
/// a draft is empty.
pub fn look_at_drafts(form: &Value, drafts: &[Draft], places: Option<&dyn Places>) -> Looked {
    let (fields, is_single) = fields_of(form);
    let empty = Draft::default();
    let drafts = drafts.iter().chain(std::iter::repeat(&empty));
    let mut answers = fields.iter().zip(drafts).map(|(field, draft)| {
        let answer = answer_to(field, draft);
        (Value::from(field.name.as_str()), answer)
    });
    let answer = match is_single {
        true => answers.next().map_or(Value::None, |(_, answer)| answer),
        false => Value::Dict(answers.collect::<Dict>()),
    };
    look_at_answer(form, &answer, places)
}
