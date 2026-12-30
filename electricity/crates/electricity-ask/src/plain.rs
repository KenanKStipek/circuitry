//! A form as plain text that is answered line by line (`ask/plain.py`).
//!
//! [`PlainForm`] says what to show and takes the lines that are typed; it writes and
//! reads nothing itself. It is the form of terminals that can't draw, and of screen
//! readers: no colour carries a meaning, and no line is drawn over another one.
//! `tests/ask/plain.json` holds both engines to the same screens.

use crate::answers::{NEEDS_AN_ANSWER, fields_of, given, shows, still_fitting};
use crate::folder::int_of;
use crate::form::{Choice, Field, Kind, Slot};
use crate::texts::{as_text, get, json, one_line};
use crate::{Places, check_answer, default_answer, joined};
use electricity_value::pycompat::py_strip;
use electricity_value::{Dict, Value};

/// What takes the default away from a field that needs no answer.
const NOTHING: &str = "-";
const MAX_SHOWN: usize = 80;
/// How much of each field is in the line that says what a form came to, and how
/// long that line can be.
const MAX_IN_A_LINE: usize = 30;
const LINE: usize = 79;
const NEXT_LINE: &str = "Next line: ";
const FOR_ALL: &str = "Enter sends them, and a number changes that one: ";

/// What comes of a line.
#[derive(Debug, Clone, PartialEq)]
pub enum Reply {
    /// To show, and the next line is for what it asks.
    Show(String),
    /// The whole answer.
    Answer(Value),
}

pub struct PlainForm<'a> {
    form: &'a Value,
    fields: Vec<Field>,
    is_single: bool,
    places: Option<&'a dyn Places>,
    answers: Dict,
    /// The lines so far of a text that has several.
    lines: Vec<String>,
    page: Option<String>,
    /// The field that is asked, or None for the look at all answers.
    current: Option<usize>,
}

impl<'a> PlainForm<'a> {
    /// *form* is [`crate::Form::data`].
    pub fn new(form: &'a Value, places: Option<&'a dyn Places>) -> Self {
        let (fields, is_single) = fields_of(form);
        let mut plain = PlainForm {
            form,
            fields,
            is_single,
            places,
            answers: Dict::new(),
            lines: Vec::new(),
            page: None,
            current: None,
        };
        plain.current = plain.walk().1;
        plain
    }

    /// With what still fits of an answer to the form as it was before it changed.
    pub fn filled_in(mut self, filled_in: Option<&Value>) -> Self {
        self.answers = still_fitting(&self.fields, self.is_single, filled_in, self.places);
        self.current = self.walk().1;
        self
    }

    /// What is asked now. Above the first one belongs [`introduction`].
    pub fn asked(&mut self) -> String {
        let Some(at) = self.current else {
            return self.all_answers();
        };
        let mut shown = self.question(at);
        for line in &self.lines {
            shown.push_str(&format!("{line}\n"));
        }
        shown + &self.prompt(at)
    }

    /// The next *line* that was typed, without its line break.
    pub fn take(&mut self, line: &str) -> Reply {
        let Some(at) = self.current else {
            return self.take_for_all(line);
        };
        if has_lines(&self.fields[at]) {
            if let Some(line) = line.strip_suffix('\\') {
                self.lines.push(line.to_string());
                return Reply::Show(NEXT_LINE.to_string());
            }
        }
        let mut lines = std::mem::take(&mut self.lines);
        lines.push(line.to_string());
        let typed = lines.join("\n");
        if let Some(why) = no_such_number(&self.fields[at], py_strip(&typed)) {
            return Reply::Show(format!("{why}\n{}", self.prompt(at)));
        }
        let meant = self.meant(at, &typed);
        match given(&self.fields[at], &meant, self.places) {
            Ok(value) => {
                let name = Value::from(self.fields[at].name.as_str());
                self.answers.insert(name, value);
                self.go_on()
            }
            Err(why) => {
                let said = match why.as_str() {
                    NEEDS_AN_ANSWER => "This needs an answer.".to_string(),
                    why => format!("That can't be taken: {why}"),
                };
                Reply::Show(format!("{said}\n{}", self.prompt(at)))
            }
        }
    }

    /// The run hasn't taken the answer.
    pub fn refused(&mut self, why: &str) -> String {
        self.current = None;
        format!("The answer can't be taken: {why}\n{}", self.all_answers())
    }

    fn go_on(&mut self) -> Reply {
        let (shown, next) = self.walk();
        self.current = next;
        match next {
            None if shown.len() < 2 => self.done(),
            _ => Reply::Show(self.asked()),
        }
    }

    fn done(&mut self) -> Reply {
        let answer = match self.is_single {
            true => self.answer_at(0),
            false => {
                let shown = self.walk().0;
                let entry = |at: usize| (Value::from(&*self.fields[at].name), self.answer_at(at));
                Value::Dict(shown.into_iter().map(entry).collect())
            }
        };
        match check_answer(self.form, &answer, self.places) {
            Ok(_) => Reply::Answer(answer),
            Err(problems) => {
                let why = joined(problems.iter().map(|it| it.sentence("")).collect());
                Reply::Show(self.refused(&why))
            }
        }
    }

    /// The fields that are shown and have an answer, up to the first without one,
    /// and that one.
    fn walk(&self) -> (Vec<usize>, Option<usize>) {
        let mut values = Dict::new();
        let mut shown = Vec::new();
        for (at, field) in self.fields.iter().enumerate() {
            let name = Value::from(field.name.as_str());
            if let Some(when) = field.when.as_ref().and_then(|when| when.known()) {
                let known = values.iter();
                let known = known.filter_map(|(name, it): (&Value, _)| Some((name.as_str()?, it)));
                if shows(when, known) != Some(true) {
                    values.insert(name, Value::None);
                    continue;
                }
            }
            let Some(answer) = self.answers.get(&name) else {
                return (shown, Some(at));
            };
            values.insert(name, answer.clone());
            shown.push(at);
        }
        (shown, None)
    }

    fn answer_at(&self, at: usize) -> Value {
        let name = Value::from(self.fields[at].name.as_str());
        self.answers.get(&name).cloned().unwrap_or(Value::None)
    }

    // What is shown.

    fn question(&mut self, at: usize) -> String {
        let field = &self.fields[at];
        let mut lines = vec![String::new()];
        let page = field.page.as_ref().and_then(|page| page.known()).cloned();
        if let Some(page) = page.clone().filter(|_| page != self.page) {
            lines.extend([page, String::new()]);
        }
        self.page = page;
        lines.push(question_of(field).to_string());
        let numbered = is_numbered(field);
        for (at, option) in field.choices().unwrap_or(&[]).iter().enumerate() {
            let before = match numbered {
                true => format!("  {}. ", at + 1),
                false => "  - ".to_string(),
            };
            let about = known_text(option.description.as_ref());
            let about = about.map_or(String::new(), |about| format!(": {about}"));
            lines.push(format!("{before}{}{about}", label_of(option)));
            let preview = known_text(option.preview.as_ref()).unwrap_or_default();
            lines.extend(preview.lines().map(|line| {
                let shown = format!("     {line}");
                shown.trim_end().to_string()
            }));
        }
        lines.join("\n") + "\n"
    }

    fn prompt(&self, at: usize) -> String {
        let field = &self.fields[at];
        let needs_one = is_on(&field.required);
        let on_enter = match self.held(at) {
            Some(held) if needs_one => format!(" (Enter: {})", set_off(shown_value(field, &held))),
            Some(held) => {
                let held = set_off(shown_value(field, &held));
                format!(" (Enter: {held}, {NOTHING}: nothing)")
            }
            None if needs_one => String::new(),
            None => " (Enter: nothing)".to_string(),
        };
        format!("{}{on_enter}: ", what_to_type(field))
    }

    fn all_answers(&self) -> String {
        let shown = self.walk().0;
        if shown.is_empty() {
            return "\nNothing has to be answered here.\nEnter goes on: ".to_string();
        }
        let mut lines = vec![String::new(), "Your answers:".to_string()];
        for (number, at) in shown.into_iter().enumerate() {
            let question = question_of(&self.fields[at]);
            let between = match question.ends_with(['?', ':']) {
                true => " ",
                false => ": ",
            };
            let value = shown_value(&self.fields[at], &self.answer_at(at));
            lines.push(format!("  {}. {question}{between}{value}", number + 1));
        }
        lines.join("\n") + "\n" + FOR_ALL
    }

    fn take_for_all(&mut self, line: &str) -> Reply {
        let shown = self.walk().0;
        let typed = py_strip(line);
        if typed.is_empty() || shown.is_empty() {
            return self.done();
        }
        let chosen = number(typed).and_then(|number| shown.get(number.checked_sub(1)?));
        let Some(chosen) = chosen else {
            return Reply::Show(format!("That isn't one of the numbers.\n{FOR_ALL}"));
        };
        self.current = Some(*chosen);
        Reply::Show(self.asked())
    }

    // What is meant.

    /// What counts if nothing is typed.
    fn held(&self, at: usize) -> Option<Value> {
        let field = &self.fields[at];
        let answered = self.answers.get(&Value::from(field.name.as_str()));
        answered
            .or_else(|| field.default.as_ref()?.known())
            .cloned()
    }

    fn meant(&self, at: usize, typed: &str) -> Value {
        let field = &self.fields[at];
        let text = py_strip(typed);
        let held = self.held(at);
        if text.is_empty() {
            return held.unwrap_or(Value::None);
        }
        if text == NOTHING && held.is_some() && !is_on(&field.required) {
            return Value::None;
        }
        if !is_numbered(field) {
            return Value::from(typed);
        }
        if kind_of(field) != Kind::Array {
            return meant_by(field, text).unwrap_or_else(|| Value::from(typed));
        }
        let parts = numbers_in(text).unwrap_or_else(|| {
            let parts = text.split(',').map(py_strip);
            parts.filter(|part| !part.is_empty()).collect()
        });
        let each: Vec<Option<Value>> = parts.iter().map(|part| meant_by(field, part)).collect();
        if each.iter().all(Option::is_none) {
            // An option can have a comma in its label.
            return Value::from(typed);
        }
        let each = each.into_iter().zip(parts);
        let each = each.map(|(meant, part)| meant.unwrap_or_else(|| part.into()));
        Value::List(each.collect())
    }
}

/// If *text* is nothing but numbers, with commas or spaces between, those.
fn numbers_in(text: &str) -> Option<Vec<&str>> {
    let parts = text.split([',', ' ']).filter(|part| !part.is_empty());
    let parts: Vec<&str> = parts.collect();
    let are_numbers = parts.iter().all(|part| number(part).is_some());
    are_numbers.then_some(parts)
}

/// What to say if *text* has a number that no option has: a slip, also where an
/// answer of one's own is allowed.
fn no_such_number(field: &Field, text: &str) -> Option<String> {
    if !is_numbered(field) || (kind_of(field) != Kind::Array && number(text).is_none()) {
        return None;
    }
    let numbers = numbers_in(text)?;
    let wrong = numbers
        .into_iter()
        .find(|number| option_at(field, number).is_none())?;
    let own = match is_on(&field.other) {
        true => " An answer of your own that is a number goes in quotes.",
        false => "",
    };
    let count = field.choices()?.len();
    Some(format!(
        "There is no {wrong}: the numbers go from 1 to {count}.{own}"
    ))
}

/// The value of the option with the number *text*, or a number of one's own without
/// its quotes. None if *text* is neither.
fn meant_by(field: &Field, text: &str) -> Option<Value> {
    option_at(field, text).or_else(|| {
        let own = text.strip_prefix('"')?.strip_suffix('"')?;
        number(own).map(|_| Value::from(own))
    })
}

pub(crate) fn is_on(slot: &Slot<bool>) -> bool {
    slot.known() == Some(&true)
}

pub(crate) fn kind_of(field: &Field) -> Kind {
    field.kind.known().copied().unwrap_or(Kind::String)
}

pub(crate) fn known_text(slot: Option<&Slot<String>>) -> Option<&str> {
    slot?.known().map(String::as_str)
}

pub(crate) fn question_of(field: &Field) -> &str {
    known_text(Some(&field.question)).unwrap_or_default()
}

pub(crate) fn label_of(option: &Choice) -> &str {
    known_text(Some(&option.label)).unwrap_or_default()
}

pub(crate) fn has_lines(field: &Field) -> bool {
    let lines = field.lines.as_ref().and_then(|lines| lines.known());
    lines.is_some_and(|lines| lines.py_gt(&Value::from(1i64)).unwrap_or(false))
}

fn number(text: &str) -> Option<usize> {
    let is_one = (1..=9).contains(&text.len()) && text.bytes().all(|byte| byte.is_ascii_digit());
    text.parse().ok().filter(|_| is_one)
}

/// If its options have numbers. They have none if one could be meant by itself.
pub(crate) fn is_numbered(field: &Field) -> bool {
    field.choices().is_some_and(|options| {
        !options.iter().any(|option| {
            let value = option.value.known().map(as_text).unwrap_or_default();
            [value.as_str(), label_of(option)]
                .iter()
                .any(|text| number(py_strip(text)).is_some())
        })
    })
}

/// The value of the option with this *text* as its number.
fn option_at(field: &Field, text: &str) -> Option<Value> {
    let option = field.choices()?.get(number(text)?.checked_sub(1)?)?;
    option.value.known().cloned()
}

fn what_to_type(field: &Field) -> String {
    let kind = kind_of(field);
    let several = kind == Kind::Array;
    let mut what = if field.choices().is_some() {
        let mut what = match (is_numbered(field), several) {
            (true, true) => "Numbers or names, with commas between",
            (true, false) => "Number or name",
            (false, true) => "Some of them, with commas between",
            (false, false) => "One of them",
        }
        .to_string();
        if is_on(&field.order) {
            what.push_str(", in your order");
        }
        if is_on(&field.other) {
            what.push_str(", or an answer of your own");
        }
        what
    } else if has_lines(field) {
        "Text, with \\ at the end of a line for another one".to_string()
    } else {
        let of_format = match known_text(field.format.as_ref()) {
            Some("date") => Some("Date, such as 2026-12-30"),
            Some("time") => Some("Time, such as 14:30"),
            Some("date-time") => Some("Date and time, such as 2026-12-30T14:30"),
            Some("file") => Some("Path of a file"),
            Some("folder") => Some("Path of a folder"),
            _ => None,
        };
        let of_kind = match kind {
            Kind::String => "Text",
            Kind::Integer => "Whole number",
            Kind::Number => "Number",
            Kind::Boolean => "Yes or no",
            Kind::Array => "List, with commas between",
        };
        of_format.unwrap_or(of_kind).to_string()
    };
    let limit = |slot: &Option<Slot<Value>>| slot.as_ref()?.known().map(json);
    match (limit(&field.min), limit(&field.max)) {
        (None, None) => {}
        (Some(low), Some(high)) if low == high => {
            let of_them = if several { " of them" } else { "" };
            what.push_str(&format!(", {low}{of_them}"));
        }
        (Some(low), Some(high)) => what.push_str(&format!(", {low} to {high}")),
        (Some(low), None) => what.push_str(&format!(", at least {low}")),
        (None, Some(high)) => what.push_str(&format!(", at most {high}")),
    }
    what
}

/// The *value* of *field* on one line, as its options name it.
pub(crate) fn shown_value(field: &Field, value: &Value) -> String {
    cut(whole_value(field, value), MAX_SHOWN)
}

fn whole_value(field: &Field, value: &Value) -> String {
    let shown = match value {
        Value::None => String::new(),
        Value::List(values) => {
            let each: Vec<String> = values.iter().map(|it| shown_one(field, it)).collect();
            // A comma doesn't show where a sentence, or an entry with commas, ends.
            match each.iter().any(|one| one.contains([' ', ',', '.'])) {
                true => each.join("; "),
                false => each.join(", "),
            }
        }
        value => return shown_one(field, value),
    };
    match shown.is_empty() {
        true => "nothing".to_string(),
        false => shown,
    }
}

/// *text* inside of a sentence: in quotes, unless it is one word.
fn set_off(text: String) -> String {
    let in_word = |ch: char| ch.is_ascii_alphanumeric() || !ch.is_ascii();
    match text.chars().all(in_word) {
        true => text,
        false => format!("\"{text}\""),
    }
}

fn shown_one(field: &Field, value: &Value) -> String {
    let is_it = |option: &&Choice| {
        let known = option.value.known();
        known.is_some_and(|known| Kind::of(known) == Kind::of(value) && known.py_eq(value))
    };
    if let Some(option) = field.choices().unwrap_or(&[]).iter().find(is_it) {
        return label_of(option).to_string();
    }
    match value {
        Value::Bool(true) => "yes".to_string(),
        Value::Bool(false) => "no".to_string(),
        value => one_line(&as_text(value)),
    }
}

fn cut(text: String, most: usize) -> String {
    match text.char_indices().nth(most) {
        None => text,
        Some((at, _)) => format!("{}…", &text[..at]),
    }
}

/// What stands above the form of *question*, which is what `question.json` has.
/// *how* says what else can be done than to answer.
pub fn introduction(question: &Dict, how: &str, places: Option<&dyn Places>) -> String {
    let text = |given: &Dict, key: &str| {
        let text = get(given, key).and_then(Value::as_str);
        text.unwrap_or_default().to_string()
    };
    let form = get(question, "form").cloned().unwrap_or(Value::None);
    let (fields, is_single) = fields_of(&form);
    let form_texts = form.as_dict().cloned().unwrap_or_default();
    let document = one_line(&text(question, "document"));
    let mut head = vec![format!("{document} asks at {}:", text(question, "path"))];
    if get(question, "by_model").and_then(Value::as_bool) == Some(true) {
        head.push("A model wrote this question.".to_string());
    }
    let title = text(&form_texts, "title");
    if !is_single || fields.first().map(question_of) != Some(&title) {
        head.push(title);
    }
    let mut blocks = vec![head.join("\n")];
    let details = get(&form_texts, "details").and_then(Value::as_str);
    blocks.extend(details.map(|details| details.trim_matches('\n').to_string()));
    blocks.push(match int_of(question, "countdown_ms") {
        None => how.to_string(),
        Some(ms) => {
            let ends = match default_answer(&form, places) {
                Ok(_) => "the defaults count",
                Err(_) => "this step fails",
            };
            let after = duration(ms);
            format!(
                "Without an answer, {ends} in {after}. \
                 Each line that you type stops the clock for 5 minutes.\n{how}"
            )
        }
    });
    let blocks = blocks.into_iter().map(|block| format!("\n{block}\n"));
    blocks.collect()
}

/// *ms* as `countdown` is written: `1h30m`.
fn duration(ms: i64) -> String {
    let seconds = ms.div_euclid(1000) + i64::from(ms.rem_euclid(1000) > 0);
    let parts = [
        (seconds / 86400, "d"),
        (seconds / 3600 % 24, "h"),
        (seconds / 60 % 60, "m"),
        (seconds % 60, "s"),
    ];
    let parts = parts.iter().filter(|(count, _)| *count > 0);
    let shown: String = parts
        .map(|(count, unit)| format!("{count}{unit}"))
        .collect();
    match shown.is_empty() {
        true => "0s".to_string(),
        false => shown,
    }
}

/// The line that says what the question of the step at *path* came to: its *value*,
/// and *source* if that isn't this terminal.
pub fn has_its_answer(path: &str, form: &Value, value: &Value, source: Option<&str>) -> String {
    let from = source.map_or(String::new(), |source| format!(" from {source}"));
    let before = format!("{path} has its answer{from}: ");
    // Some of it, after a path that is too long for that line.
    let left = LINE.saturating_sub(before.chars().count());
    before + &cut(whole_answer(form, value), left.max(MAX_IN_A_LINE))
}

/// The *value* that *form* came to, as the line that stays of it has it.
pub(crate) fn whole_answer(form: &Value, value: &Value) -> String {
    let (fields, is_single) = fields_of(form);
    if let Some(field) = fields.first().filter(|_| is_single) {
        return whole_value(field, value);
    }
    let values = value.as_dict().cloned().unwrap_or_default();
    let each = fields.iter().filter_map(|field| {
        let value = get(&values, &field.name)?;
        let shown = cut(whole_value(field, value), MAX_IN_A_LINE);
        (!is_nothing(value)).then(|| format!("{}: {shown}", field.name))
    });
    let each: Vec<String> = each.collect();
    match each.is_empty() {
        true => "nothing".to_string(),
        false => each.join("; "),
    }
}

/// `null`, or an empty list.
pub(crate) fn is_nothing(value: &Value) -> bool {
    value.is_none() || value.as_list().is_some_and(<[Value]>::is_empty)
}
