//! What an answer to a form comes to, or what is wrong with it (`ask/form.py`,
//! "Answers").

use crate::form::{Choice, Field, Kind, kind_of_choices};
use crate::texts::{
    as_text, did_you_mean, get, is_blank, json, not_a_text, quoted, shown, what_it_is,
};
use crate::{PlaceKind, Places, Problem};
use chrono::NaiveDate;
use electricity_cel::{evaluate_names, free_identifiers};
use electricity_value::number_text::{py_float_of_text, py_int_of_text};
use electricity_value::pycompat::py_strip;
use electricity_value::{Dict, Value};
use std::collections::HashSet;

/// How many options a message names.
const NAMED_OPTIONS: usize = 10;
pub(crate) const NEEDS_AN_ANSWER: &str = "needs an answer";
const TRUE_WORDS: [&str; 6] = ["true", "t", "yes", "y", "on", "1"];
const FALSE_WORDS: [&str; 6] = ["false", "f", "no", "n", "off", "0"];

/// The step's value for *answer* to *form* ([`crate::Form::data`]).
///
/// # Errors
///
/// What is wrong with the answer: one problem for a field.
pub fn check_answer(
    form: &Value,
    answer: &Value,
    places: Option<&dyn Places>,
) -> Result<Value, Vec<Problem>> {
    let (fields, single) = fields_of(form);
    if single {
        let mut given = Dict::new();
        given.insert("value".into(), answer.clone());
        return only_value(values(&fields, &given, places));
    }
    match answer {
        Value::Dict(answer) => values(&fields, answer, places).map(Value::Dict),
        other => {
            let names: Vec<&str> = fields.iter().map(|field| field.name.as_str()).collect();
            let message = format!(
                "the answer must have a value for each field ({}), not be {}",
                names.join(", "),
                what_it_is(other)
            );
            Err(vec![Problem::new("", message)])
        }
    }
}

/// The step's value if every default counts.
///
/// # Errors
///
/// Same as [`check_answer`].
pub fn default_answer(form: &Value, places: Option<&dyn Places>) -> Result<Value, Vec<Problem>> {
    let (fields, single) = fields_of(form);
    let values = values(&fields, &Dict::new(), places);
    if single {
        return only_value(values);
    }
    values.map(Value::Dict)
}

/// What there is to say of an answer that somebody still writes.
#[derive(Debug, Clone, PartialEq)]
pub struct Looked {
    /// The names of the fields that are asked now, in their order: those without a
    /// `when`, and those whose `when` is true. One that depends on a wrong answer
    /// isn't among them.
    pub asked: Vec<String>,
    /// The answer without the fields that aren't asked: what is to be sent.
    pub answer: Value,
    /// One for a field, whose name is in `at`.
    pub problems: Vec<Problem>,
    /// The step's value, if there are no problems.
    pub value: Option<Value>,
    /// Of each field: `null` for one that is wrong or isn't asked.
    pub values: Dict,
}

/// As [`check_answer`], for a form that is being filled in: what was written into a
/// field that isn't asked any more isn't a mistake, and which ones are asked is said.
pub fn look_at_answer(form: &Value, answer: &Value, places: Option<&dyn Places>) -> Looked {
    let (fields, single) = fields_of(form);
    let given = match (single, answer) {
        (true, answer) => {
            let mut given = Dict::new();
            given.insert("value".into(), answer.clone());
            given
        }
        (false, Value::Dict(given)) => given.clone(),
        (false, _) => {
            let problems = check_answer(form, answer, places).err().unwrap_or_default();
            return Looked {
                asked: Vec::new(),
                answer: answer.clone(),
                problems,
                value: None,
                values: Dict::new(),
            };
        }
    };
    let mut asked = Vec::new();
    let (values, problems) = judge(&fields, &given, places, &mut |field, is_asked| {
        if is_asked {
            asked.push(field.name.clone());
        }
        is_asked
    });
    let is_sent = |name: &Value| match name {
        Value::Str(name) => asked.contains(name) || !fields.iter().any(|field| field.name == *name),
        _ => true,
    };
    let answer = match single {
        true => answer.clone(),
        false => {
            let mut sent = given.clone();
            sent.retain(|name, _| is_sent(name));
            Value::Dict(sent)
        }
    };
    let value = match single {
        true => get(&values, "value").cloned().unwrap_or(Value::None),
        false => Value::Dict(values.clone()),
    };
    Looked {
        asked,
        answer,
        value: problems.is_empty().then_some(value),
        problems,
        values,
    }
}

pub(crate) fn fields_of(form: &Value) -> (Vec<Field>, bool) {
    let Some(form) = form.as_dict() else {
        return (Vec::new(), false);
    };
    let entries = get(form, "fields").and_then(Value::as_list).unwrap_or(&[]);
    let fields = entries
        .iter()
        .filter_map(Value::as_dict)
        .map(Field::of_data);
    let single = get(form, "single").and_then(Value::as_bool);
    (fields.collect(), single.unwrap_or(false))
}

/// The value of the one field of a `question`.
fn only_value(values: Result<Dict, Vec<Problem>>) -> Result<Value, Vec<Problem>> {
    match values {
        Ok(values) => Ok(get(&values, "value").cloned().unwrap_or(Value::None)),
        Err(problems) => Err(problems
            .into_iter()
            .map(|problem| Problem::new("", problem.message))
            .collect()),
    }
}

fn values(
    fields: &[Field],
    answer: &Dict,
    places: Option<&dyn Places>,
) -> Result<Dict, Vec<Problem>> {
    // An answer to a field that isn't asked is a mistake.
    let (values, problems) = judge(fields, answer, places, &mut |_, _| true);
    match problems.is_empty() {
        true => Ok(values),
        false => Err(problems),
    }
}

/// *takes* hears of each field whether it is asked, and says whether what the answer
/// has for it counts.
fn judge(
    fields: &[Field],
    answer: &Dict,
    places: Option<&dyn Places>,
    takes: &mut dyn FnMut(&Field, bool) -> bool,
) -> (Dict, Vec<Problem>) {
    let mut problems = Vec::new();
    for name in answer.keys() {
        let named = |field: &Field| matches!(name, Value::Str(name) if *name == field.name);
        if fields.iter().any(named) {
            continue;
        }
        let name = match name {
            Value::Str(name) => name.clone(),
            Value::None => "null".to_string(),
            other if Kind::of(other).is_some() => json(other),
            other => what_it_is(other).to_string(),
        };
        let (hint, meant) = did_you_mean(&name, fields.iter().map(|field| field.name.as_str()));
        problems.push(Problem {
            meant,
            ..Problem::new("", format!("there is no field {}.{hint}", quoted(&name)))
        });
        if let Some(problem) = problems.last_mut() {
            problem.key = Some(name);
        }
    }
    let mut values = Dict::new();
    // Fields whose answer is wrong: what depends on them isn't judged.
    let mut unsure: HashSet<String> = HashSet::new();
    for field in fields {
        let key = Value::Str(field.name.clone());
        let mut wrong = |message: String| problems.push(Problem::new(&field.name, message));
        let value = if let Some(when) = field.when.as_ref().and_then(|when| when.known()) {
            let reads = free_identifiers(when).unwrap_or_default();
            let known = values
                .iter()
                .filter_map(|(name, value): (&Value, &Value)| Some((name.as_str()?, value)));
            if reads.iter().any(|name| unsure.contains(name)) {
                takes(field, false);
                Err(None)
            } else {
                let is_asked = shows(when, known);
                let counts = takes(field, is_asked == Some(true));
                match is_asked {
                    None => Err(Some(format!(
                        "its 'when' gives neither true nor false here: {when}"
                    ))),
                    Some(false)
                        if counts && answer.get(&key).is_some_and(|value| !value.is_none()) =>
                    {
                        Err(Some(format!(
                            "isn't asked here, because its 'when' is false: {when}"
                        )))
                    }
                    Some(false) => Ok(Value::None),
                    Some(true) => answered(field, answer.get(&key), places).map_err(Some),
                }
            }
        } else {
            takes(field, true);
            answered(field, answer.get(&key), places).map_err(Some)
        };
        let value = value.unwrap_or_else(|why| {
            if let Some(why) = why {
                wrong(why);
            }
            unsure.insert(field.name.clone());
            Value::None
        });
        values.insert(key, value);
    }
    (values, problems)
}

/// The value of a *field* that is asked; *raw* if the answer names it.
fn answered(
    field: &Field,
    raw: Option<&Value>,
    places: Option<&dyn Places>,
) -> Result<Value, String> {
    let default = field.default.as_ref().and_then(|default| default.known());
    match raw.or(default) {
        Some(raw) => given(field, raw, places),
        None if is_required(field) => Err(NEEDS_AN_ANSWER.to_string()),
        None => Ok(nothing(kind_of(field))),
    }
}

fn is_required(field: &Field) -> bool {
    field.required.known() == Some(&true)
}

fn kind_of(field: &Field) -> Kind {
    field.kind.known().copied().unwrap_or(Kind::String)
}

/// What *when* gives; `None` if it fails or gives something else.
pub(crate) fn shows<'a>(
    when: &str,
    values: impl Iterator<Item = (&'a str, &'a Value)>,
) -> Option<bool> {
    evaluate_names(when, values).ok()?.as_bool()
}

pub(crate) fn nothing(kind: Kind) -> Value {
    match kind {
        Kind::Array => Value::List(Vec::new()),
        _ => Value::None,
    }
}

/// What the *fields* still take of *filled_in*, an answer to their form as it was before
/// it changed (`ask/form.py::still_fitting`).
pub(crate) fn still_fitting(
    fields: &[Field],
    is_single: bool,
    filled_in: Option<&Value>,
    places: Option<&dyn Places>,
) -> Dict {
    let filled_in = filled_in.filter(|it| !it.is_none());
    let looked = fields.iter().filter_map(|field| {
        let name = Value::from(field.name.as_str());
        let raw = match is_single {
            true => filled_in?,
            false => filled_in?.as_dict()?.get(&name)?,
        };
        Some((name, given(field, raw, places).ok()?))
    });
    looked.collect()
}

/// The value of *field* for *raw*, or why it isn't an answer to it.
pub(crate) fn given(
    field: &Field,
    raw: &Value,
    places: Option<&dyn Places>,
) -> Result<Value, String> {
    let kind = kind_of(field);
    if kind == Kind::Array {
        return list(field, raw);
    }
    if is_blank(raw) {
        return match is_required(field) {
            true => Err(NEEDS_AN_ANSWER.to_string()),
            false => Ok(Value::None),
        };
    }
    let value = match field.choices() {
        Some(choices) => of_choices(field, choices, raw, kind)?,
        None => of_type(raw, kind)?,
    };
    if kind.is_numeric() {
        let (min, max) = limits(field);
        if let Some(min) = min.filter(|min| value.py_lt(min).unwrap_or(false)) {
            return Err(format!(
                "must be at least {}, not {}",
                json(min),
                json(&value)
            ));
        }
        if let Some(max) = max.filter(|max| value.py_gt(max).unwrap_or(false)) {
            return Err(format!(
                "must be at most {}, not {}",
                json(max),
                json(&value)
            ));
        }
    }
    match (&value, field.format.as_ref().and_then(|name| name.known())) {
        (Value::Str(text), Some(name)) => formatted(name, text, places).map(Value::Str),
        _ => Ok(value),
    }
}

fn limits(field: &Field) -> (Option<&Value>, Option<&Value>) {
    let min = field.min.as_ref().and_then(|limit| limit.known());
    (min, field.max.as_ref().and_then(|limit| limit.known()))
}

fn list(field: &Field, raw: &Value) -> Result<Value, String> {
    let choices = field.choices();
    let kind = choices.and_then(kind_of_choices).unwrap_or(Kind::String);
    let entries = match raw {
        Value::Str(text) => match choices.and_then(|all| find(all, raw, kind)) {
            Some(whole) => vec![value_of(whole).clone()],
            None => split(text)?,
        },
        Value::None => Vec::new(),
        Value::List(entries) => entries.clone(),
        other => return Err(format!("must be a list, not {}", what_it_is(other))),
    };
    let mut values: Vec<Value> = Vec::new();
    for (index, entry) in entries.iter().enumerate() {
        let value = list_entry(field, choices, entry, kind, &values);
        values.push(value.map_err(|why| format!("entry {}: {why}", index + 1))?);
    }
    if let (Some(choices), Some(false)) = (choices, field.order.known()) {
        // In the order of the options; an answer of one's own comes last.
        values.sort_by_cached_key(|value| {
            let place = choices
                .iter()
                .position(|choice| same(value_of(choice), value));
            place.unwrap_or(choices.len())
        });
    }
    if values.is_empty() {
        return match is_required(field) {
            true => Err(NEEDS_AN_ANSWER.to_string()),
            false => Ok(Value::List(values)),
        };
    }
    let count: Value = (values.len() as i64).into();
    let (min, max) = limits(field);
    if let Some(min) = min.filter(|min| count.py_lt(min).unwrap_or(false)) {
        return Err(format!(
            "needs at least {}, not {}",
            json(min),
            values.len()
        ));
    }
    if let Some(max) = max.filter(|max| count.py_gt(max).unwrap_or(false)) {
        return Err(format!("takes at most {}, not {}", json(max), values.len()));
    }
    Ok(Value::List(values))
}

fn list_entry(
    field: &Field,
    choices: Option<&[Choice]>,
    entry: &Value,
    kind: Kind,
    earlier: &[Value],
) -> Result<Value, String> {
    if is_blank(entry) {
        return Err("is empty".to_string());
    }
    if let Some(choices) = choices {
        let value = of_choices(field, choices, entry, kind)?;
        if earlier.iter().any(|other| same(&value, other)) {
            return Err(format!("{} is there twice", shown(&value)));
        }
        return Ok(value);
    }
    match entry {
        Value::Float(number) if !number.is_finite() => {
            Err("must be a number that has an end".to_string())
        }
        entry if Kind::of(entry).is_some() => Ok(entry.clone()),
        entry => Err(format!(
            "must be a text, a number, true or false, not {}",
            what_it_is(entry)
        )),
    }
}

/// The list that a text stands for: JSON, or `New, Fixed`.
fn split(raw: &str) -> Result<Vec<Value>, String> {
    if py_strip(raw).starts_with('[') {
        let read = electricity_json::loads(raw).ok();
        let entries = read.as_ref().and_then(Value::as_list);
        let entries = entries.ok_or_else(|| format!("{} isn't a list", quoted(raw)))?;
        return Ok(entries.to_vec());
    }
    let parts = raw.split(',').map(py_strip);
    Ok(parts
        .filter(|part| !part.is_empty())
        .map(Value::from)
        .collect())
}

/// `1`, `1.0` and `true` are three values.
fn same(left: &Value, right: &Value) -> bool {
    Kind::of(left) == Kind::of(right) && left.py_eq(right)
}

fn value_of(choice: &Choice) -> &Value {
    static NONE: Value = Value::None;
    choice.value.known().unwrap_or(&NONE)
}

fn label_of(choice: &Choice) -> &str {
    choice.label.known().map_or("", String::as_str)
}

fn of_choices(field: &Field, choices: &[Choice], raw: &Value, kind: Kind) -> Result<Value, String> {
    if let Some(found) = find(choices, raw, kind) {
        return Ok(value_of(found).clone());
    }
    if field.other.known() == Some(&true) {
        return of_type(raw, kind);
    }
    let mut hint = String::new();
    match raw {
        Value::Str(text) if kind == Kind::String => {
            hint = did_you_mean(text, choices.iter().filter_map(|c| value_of(c).as_str())).0;
        }
        Value::Str(_) => {}
        other => {
            of_type(other, kind)?;
        }
    }
    let named: Vec<String> = choices
        .iter()
        .take(NAMED_OPTIONS)
        .map(|c| shown(value_of(c)))
        .collect();
    let mut named = named.join(", ");
    if choices.len() > NAMED_OPTIONS {
        named.push_str(&format!(" and {} more", choices.len() - NAMED_OPTIONS));
    }
    Err(format!(
        "{} isn't one of the options ({named}).{hint}",
        shown(raw)
    ))
}

/// The option that *raw* names: by its value, else by its label.
fn find<'a>(choices: &'a [Choice], raw: &Value, kind: Kind) -> Option<&'a Choice> {
    let by_value = |value: &Value| {
        let is_number = |value: &Value| Kind::of(value).is_some_and(Kind::is_numeric);
        choices
            .iter()
            .find(|choice| same(value_of(choice), value))
            .or_else(|| {
                let equal = |c: &&Choice| is_number(value_of(c)) && value_of(c).py_eq(value);
                choices.iter().filter(|_| is_number(value)).find(equal)
            })
    };
    let Value::Str(written) = raw else {
        return by_value(raw);
    };
    if kind == Kind::String {
        if let Some(found) = by_value(raw) {
            return Some(found);
        }
    } else if let Some(found) = of_type(raw, kind).ok().and_then(|value| by_value(&value)) {
        return Some(found);
    }
    let text = py_strip(written);
    let lowered = text.to_lowercase();
    let find = |matches: &dyn Fn(&Choice) -> bool| choices.iter().find(|choice| matches(choice));
    find(&|choice| value_of(choice).as_str() == Some(text))
        .or_else(|| find(&|choice| label_of(choice) == text))
        .or_else(|| find(&|choice| as_text(value_of(choice)).to_lowercase() == lowered))
        .or_else(|| find(&|choice| label_of(choice).to_lowercase() == lowered))
}

/// *raw* as a value of *kind*; a text is read as an input of a run is.
pub(crate) fn of_type(raw: &Value, kind: Kind) -> Result<Value, String> {
    let wanted = match kind {
        Kind::String | Kind::Array => {
            return match raw {
                Value::Str(_) => Ok(raw.clone()),
                other => Err(not_a_text(other)),
            };
        }
        Kind::Integer => "a whole number",
        Kind::Number => "a number",
        Kind::Boolean => "true or false",
    };
    let value = match raw {
        Value::Str(text) => {
            of_text(text, kind).ok_or_else(|| format!("must be {wanted}, not {}", quoted(text)))?
        }
        other => other.clone(),
    };
    let is = Kind::of(&value);
    if is != Some(kind) && !(kind == Kind::Number && is == Some(Kind::Integer)) {
        let shown = match &value {
            Value::Float(number) if number.is_finite() => json(&value),
            other => what_it_is(other).to_string(),
        };
        return Err(format!("must be {wanted}, not {shown}"));
    }
    match value {
        Value::Float(number) if !number.is_finite() => {
            Err("must be a number that has an end".to_string())
        }
        value => Ok(value),
    }
}

fn of_text(text: &str, kind: Kind) -> Option<Value> {
    let whole = || py_int_of_text(text).map(Value::Int);
    match kind {
        Kind::Integer => whole(),
        Kind::Number => whole().or_else(|| py_float_of_text(text).map(Value::Float)),
        _ => {
            let word = py_strip(text).to_lowercase();
            let is_on = TRUE_WORDS.contains(&word.as_str());
            (is_on || FALSE_WORDS.contains(&word.as_str())).then_some(Value::Bool(is_on))
        }
    }
}

fn formatted(name: &str, value: &str, places: Option<&dyn Places>) -> Result<String, String> {
    let text = py_strip(value);
    let example = match name {
        "file" => return existing(PlaceKind::File, value, places),
        "folder" => return existing(PlaceKind::Folder, value, places),
        "date" if is_date(text) => return Ok(text.to_string()),
        "time" if is_time(text) => return Ok(text.to_string()),
        "date-time" => {
            if let (Some(date), Some(time)) = (text.get(..10), text.get(11..)) {
                if is_date(date) && is_time(time) && matches!(&text[10..11], "T" | " ") {
                    return Ok(format!("{date}T{time}"));
                }
            }
            "a date and a time, such as 2026-12-30T14:30"
        }
        "date" => "a date, such as 2026-12-30",
        _ => "a time, such as 14:30",
    };
    Err(format!("must be {example}, not {}", quoted(value)))
}

/// *text* as numbers if it is digits in groups of these *lengths*, with
/// *between* between them.
fn digit_groups<const N: usize>(
    text: &str,
    between: char,
    lengths: [usize; N],
) -> Option<[u32; N]> {
    let parts: Vec<&str> = text.split(between).collect();
    if parts.len() != N {
        return None;
    }
    let mut numbers = [0; N];
    for (at, part) in parts.iter().enumerate() {
        if part.len() != lengths[at] || !part.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        numbers[at] = part.parse().ok()?;
    }
    Some(numbers)
}

/// The years of Python's `date`: 1 to 9999.
fn is_date(text: &str) -> bool {
    digit_groups(text, '-', [4, 2, 2]).is_some_and(|[year, month, day]| {
        year > 0 && NaiveDate::from_ymd_opt(year as i32, month, day).is_some()
    })
}

fn is_time(text: &str) -> bool {
    digit_groups(text, ':', [2, 2]).is_some_and(|[hour, minute]| hour < 24 && minute < 60)
}

fn existing(kind: PlaceKind, value: &str, places: Option<&dyn Places>) -> Result<String, String> {
    let Some(places) = places else {
        return Ok(value.to_string());
    };
    let path = match value.strip_prefix("~/") {
        None => value.to_string(),
        Some(rest) => match places.home() {
            Some(home) => format!("{}/{rest}", home.trim_end_matches('/')),
            None => {
                let shown = quoted(value);
                return Err(format!("{shown} is in the home folder, and there is none"));
            }
        },
    };
    let name = kind.as_str();
    match places.kind(&path) {
        None => Err(format!("there is no {name} {}", quoted(value))),
        Some(found) if found != kind => Err(format!(
            "{} is a {}, not a {name}",
            quoted(value),
            found.as_str()
        )),
        Some(_) => Ok(path),
    }
}
