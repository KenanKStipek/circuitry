//! The texts of a form and of its messages (`ask/form.py`, "Texts").

use electricity_json::{WriteMode, dumps};
use electricity_value::difflib::only_close_name;
use electricity_value::pycompat::py_strip;
use electricity_value::{Dict, Value};

const MAX_TEXT: usize = 200_000;
/// A longer word gets no "Did you mean".
const MAX_MISSPELLED: usize = 100;

pub(crate) const QUOTES: &str = "put quotes around it";
pub(crate) const YES_AND_NO: &str = "YAML reads yes, no, on and off as true and false";

/// *text* as it may be shown on one line.
pub fn one_line(text: &str) -> String {
    one_line_as_it_is(text).trim_matches(' ').to_string()
}

/// [`one_line`], with the spaces around it.
pub(crate) fn one_line_as_it_is(text: &str) -> String {
    let shown = text.chars().filter_map(|ch| match ch {
        '\r' | '\n' | '\t' | '\u{2028}' | '\u{2029}' => Some(' '),
        _ => (!is_hidden_control(ch)).then_some(ch),
    });
    shown.collect()
}

/// *text* as it may be shown over several lines, and not too long.
pub fn several_lines(text: &str) -> String {
    let text = all_lines(text);
    let Some((cut, _)) = text.char_indices().nth(MAX_TEXT) else {
        return text;
    };
    let more = text[cut..].chars().count();
    format!("{}\n… and {more} more characters", &text[..cut])
}

/// All of *text*, without its control characters.
pub(crate) fn all_lines(text: &str) -> String {
    text.replace("\r\n", "\n")
        .replace(['\u{2028}', '\u{2029}'], "\n")
        .chars()
        .filter(|ch| matches!(ch, '\n' | '\t') || !is_hidden_control(*ch))
        .collect()
}

/// Control characters, and those that turn the direction of a text.
fn is_hidden_control(ch: char) -> bool {
    matches!(ch,
        '\0'..='\u{1f}' | '\u{7f}'..='\u{9f}' | '\u{61c}' | '\u{200e}' | '\u{200f}'
        | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

pub(crate) fn is_blank(value: &Value) -> bool {
    match value {
        Value::None => true,
        Value::Str(text) => py_strip(text).is_empty(),
        _ => false,
    }
}

pub(crate) fn quoted(text: &str) -> String {
    let shown = match text.char_indices().nth(80) {
        None => text.to_string(),
        Some((cut, _)) => format!("{}…", &text[..cut]),
    };
    Value::Str(shown).py_repr()
}

pub(crate) fn json(value: &Value) -> String {
    dumps(value, WriteMode::COMPACT).unwrap_or_default()
}

/// An option's value, as its label shows it.
pub(crate) fn as_text(value: &Value) -> String {
    match value {
        Value::Str(text) => text.clone(),
        other => json(other),
    }
}

pub(crate) fn shown(value: &Value) -> String {
    match value {
        Value::Str(text) => quoted(text),
        other => json(other),
    }
}

pub(crate) fn what_it_is(value: &Value) -> &'static str {
    match value {
        Value::None => "nothing",
        Value::Bool(true) => "true",
        Value::Bool(false) => "false",
        Value::Int(_) | Value::Float(_) => "a number",
        Value::Str(_) => "a text",
        Value::List(_) => "a list",
        Value::Dict(_) => "a mapping",
        Value::Date(_) | Value::DateTime(..) => "a date",
        Value::Bytes(_) => "something else",
    }
}

/// The end of a sentence about *value*, which should be a text.
pub(crate) fn not_a_text(value: &Value) -> String {
    let said = format!("must be a text, not {}", what_it_is(value));
    match value {
        Value::Bool(_) => format!("{said}: {QUOTES} ({YES_AND_NO})"),
        Value::Int(_) | Value::Float(_) | Value::Date(_) | Value::DateTime(..) => {
            format!("{said}: {QUOTES}")
        }
        _ => said,
    }
}

/// The end of a sentence about the unknown *name*, and what it was meant to be.
pub fn did_you_mean<'a>(
    name: &str,
    known: impl Iterator<Item = &'a str>,
) -> (String, Option<String>) {
    if name.chars().count() > MAX_MISSPELLED {
        return (String::new(), None);
    }
    let known = known.map(str::to_string).collect();
    match only_close_name(name, &known) {
        Some(meant) => (format!(" Did you mean '{meant}'?"), Some(meant)),
        None => (String::new(), None),
    }
}

/// What *given* has for *key*; `None` for a `null`, too.
pub(crate) fn get<'a>(given: &'a Dict, key: &str) -> Option<&'a Value> {
    given
        .get(&Value::Str(key.to_string()))
        .filter(|value| !value.is_none())
}
