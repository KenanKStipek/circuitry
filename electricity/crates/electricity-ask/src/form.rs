//! Params to a form, or to what is wrong with them (`ask/form.py`, "The form").

use crate::answers::{given, nothing, shows};
use crate::texts::{
    QUOTES, YES_AND_NO, as_text, did_you_mean, get, is_blank, json, not_a_text, one_line, quoted,
    several_lines, shown, what_it_is,
};
use crate::{Places, Problem};
use electricity_cel::{free_identifiers, validate_syntax};
use electricity_value::pycompat::py_strip;
use electricity_value::{Dict, Value};
use std::collections::HashMap;

const FIELD_KEYS: [&str; 13] = [
    "question", "type", "options", "other", "order", "lines", "min", "max", "format", "default",
    "required", "when", "page",
];
const FORM_KEYS: [&str; 5] = ["title", "details", "countdown", "question", "fields"];
/// The keys that need other fields around them.
const ONLY_IN_FIELDS: [&str; 2] = ["when", "page"];
const OPTION_KEYS: [&str; 4] = ["value", "label", "description", "preview"];
const FORMATS: [&str; 5] = ["date", "time", "date-time", "file", "folder"];
/// What somebody writes who wants a field for a password.
const SECRET_WORDS: [&str; 9] = [
    "password",
    "passphrase",
    "secret",
    "token",
    "credential",
    "credentials",
    "api-key",
    "api_key",
    "pin",
];
/// Words of CEL that one of the two parsers takes for a name.
const CEL_WORDS: [&str; 21] = [
    "as",
    "break",
    "const",
    "continue",
    "else",
    "false",
    "for",
    "function",
    "if",
    "import",
    "in",
    "let",
    "loop",
    "namespace",
    "null",
    "package",
    "return",
    "true",
    "var",
    "void",
    "while",
];

const MAX_FIELDS: usize = 100;
const MAX_OPTIONS: usize = 1000;
const MAX_LINES: i64 = 50;
/// What `countdown: true` stands for.
const DEFAULT_COUNTDOWN_MS: u64 = 3_600_000;
const MAX_COUNTDOWN_MS: u64 = 365 * 86_400_000;

/// The form of an `ask` step.
#[derive(Debug, Clone, PartialEq)]
pub struct Form {
    /// All that a place which shows the question needs.
    pub data: Value,
    pub countdown_ms: Option<u64>,
}

/// What [`read_form`] made of the params.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Reading {
    /// There if there are no problems and nothing was left open.
    pub form: Option<Form>,
    pub problems: Vec<Problem>,
    /// The fields that surely have no default, so nobody else can answer them.
    /// Only looked for if there are no problems.
    pub without_default: Vec<String>,
}

pub struct ReadOptions<'a> {
    /// The step's name, the title of a form that has none.
    pub step: &'a str,
    /// If a value is only known when the step runs. What depends on such a
    /// value isn't checked; the rest is.
    pub is_open: &'a dyn Fn(&Value) -> bool,
    /// If `params_json` may add keys.
    pub more_to_come: bool,
    /// Without it, no file is looked for.
    pub places: Option<&'a dyn Places>,
}

/// A value, or that it is only known when the step runs.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Slot<T> {
    Open,
    Known(T),
}
use Slot::{Known, Open};

impl<T> Slot<T> {
    fn is_open(&self) -> bool {
        matches!(self, Open)
    }

    pub(crate) fn known(&self) -> Option<&T> {
        match self {
            Known(value) => Some(value),
            Open => None,
        }
    }
}

/// The type of a field's answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    String,
    Integer,
    Number,
    Boolean,
    Array,
}

impl Kind {
    const ALL: [Kind; 5] = [
        Kind::String,
        Kind::Integer,
        Kind::Number,
        Kind::Boolean,
        Kind::Array,
    ];

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Kind::String => "string",
            Kind::Integer => "integer",
            Kind::Number => "number",
            Kind::Boolean => "boolean",
            Kind::Array => "array",
        }
    }

    pub(crate) fn of_name(name: &str) -> Option<Kind> {
        Kind::ALL.into_iter().find(|kind| kind.as_str() == name)
    }

    pub(crate) fn of(value: &Value) -> Option<Kind> {
        match value {
            Value::Bool(_) => Some(Kind::Boolean),
            Value::Int(_) => Some(Kind::Integer),
            Value::Float(_) => Some(Kind::Number),
            Value::Str(_) => Some(Kind::String),
            _ => None,
        }
    }

    pub(crate) fn is_numeric(self) -> bool {
        matches!(self, Kind::Integer | Kind::Number)
    }
}

/// One of a field's `options`.
#[derive(Debug, Clone)]
pub(crate) struct Choice {
    pub value: Slot<Value>,
    pub label: Slot<String>,
    pub description: Option<Slot<String>>,
    pub preview: Option<Slot<String>>,
}

/// One field of a form. Without anything open, its [`Field::to_data`] is an
/// entry of the form's `fields`.
#[derive(Debug, Clone)]
pub(crate) struct Field {
    pub name: String,
    pub question: Slot<String>,
    pub kind: Slot<Kind>,
    pub options: Option<Slot<Vec<Choice>>>,
    pub other: Slot<bool>,
    pub order: Slot<bool>,
    pub lines: Option<Slot<Value>>,
    pub min: Option<Slot<Value>>,
    pub max: Option<Slot<Value>>,
    pub format: Option<Slot<String>>,
    pub required: Slot<bool>,
    pub default: Option<Slot<Value>>,
    pub when: Option<Slot<String>>,
    pub page: Option<Slot<String>>,
}

impl Field {
    fn new(name: &str) -> Field {
        Field {
            name: name.to_string(),
            question: Known(name.to_string()),
            kind: Open,
            options: None,
            other: Known(false),
            order: Known(false),
            lines: None,
            min: None,
            max: None,
            format: None,
            required: Known(true),
            default: None,
            when: None,
            page: None,
        }
    }

    pub(crate) fn choices(&self) -> Option<&[Choice]> {
        self.options.as_ref()?.known().map(Vec::as_slice)
    }

    /// If something is open that a default has to fit.
    fn has_open(&self) -> bool {
        fn open<T>(slot: &Option<Slot<T>>) -> bool {
            slot.as_ref().is_some_and(Slot::is_open)
        }
        self.kind.is_open()
            || open(&self.options)
            || self.other.is_open()
            || self.order.is_open()
            || open(&self.min)
            || open(&self.max)
            || open(&self.format)
            || self.required.is_open()
            || self
                .choices()
                .is_some_and(|all| all.iter().any(|c| c.value.is_open() || c.label.is_open()))
    }

    fn to_data(&self) -> Value {
        let mut data = Dict::new();
        put(&mut data, "name", Some(self.name.as_str().into()));
        put(&mut data, "question", text_of(Some(&self.question)));
        put(
            &mut data,
            "type",
            self.kind.known().map(|kind| kind.as_str().into()),
        );
        let choices = self.choices().map(|all| {
            let written = all.iter().map(|choice| {
                let mut data = Dict::new();
                put(&mut data, "value", choice.value.known().cloned());
                put(&mut data, "label", text_of(Some(&choice.label)));
                put(
                    &mut data,
                    "description",
                    text_of(choice.description.as_ref()),
                );
                put(&mut data, "preview", text_of(choice.preview.as_ref()));
                Value::Dict(data)
            });
            Value::List(written.collect())
        });
        put(&mut data, "options", choices);
        let only_true = |slot: &Slot<bool>| (*slot == Known(true)).then_some(Value::Bool(true));
        put(&mut data, "other", only_true(&self.other));
        put(&mut data, "order", only_true(&self.order));
        let known = |slot: &Option<Slot<Value>>| slot.as_ref().and_then(Slot::known).cloned();
        put(&mut data, "lines", known(&self.lines));
        put(&mut data, "min", known(&self.min));
        put(&mut data, "max", known(&self.max));
        put(&mut data, "format", text_of(self.format.as_ref()));
        put(
            &mut data,
            "required",
            self.required.known().map(|on| Value::Bool(*on)),
        );
        put(&mut data, "default", known(&self.default));
        put(&mut data, "when", text_of(self.when.as_ref()));
        put(&mut data, "page", text_of(self.page.as_ref()));
        Value::Dict(data)
    }

    /// The field that [`Field::to_data`] wrote.
    pub(crate) fn of_data(data: &Dict) -> Field {
        let text = |given: &Dict, key: &str| get(given, key)?.as_str().map(str::to_string);
        let known = |key: &str| get(data, key).cloned().map(Known);
        let on = |key: &str, otherwise: bool| {
            Known(get(data, key).and_then(Value::as_bool).unwrap_or(otherwise))
        };
        let choice = |written: &Value| {
            let given = written.as_dict()?;
            Some(Choice {
                value: Known(get(given, "value")?.clone()),
                label: Known(text(given, "label").unwrap_or_default()),
                description: text(given, "description").map(Known),
                preview: text(given, "preview").map(Known),
            })
        };
        let options = get(data, "options").and_then(Value::as_list);
        Field {
            question: Known(text(data, "question").unwrap_or_default()),
            kind: Known(
                text(data, "type")
                    .and_then(|name| Kind::of_name(&name))
                    .unwrap_or(Kind::String),
            ),
            options: options.map(|all| Known(all.iter().filter_map(choice).collect())),
            other: on("other", false),
            order: on("order", false),
            lines: known("lines"),
            min: known("min"),
            max: known("max"),
            format: text(data, "format").map(Known),
            required: on("required", true),
            default: known("default"),
            when: text(data, "when").map(Known),
            page: text(data, "page").map(Known),
            ..Field::new(&text(data, "name").unwrap_or_default())
        }
    }
}

fn put(data: &mut Dict, key: &str, value: Option<Value>) {
    if let Some(value) = value {
        data.insert(key.into(), value);
    }
}

fn text_of(slot: Option<&Slot<String>>) -> Option<Value> {
    slot?.known().map(|text| text.as_str().into())
}

/// The form of an `ask` step with these *params*.
pub fn read_form(params: &Dict, options: &ReadOptions) -> Reading {
    let mut reader = Reader {
        options,
        problems: Vec::new(),
        left_open: false,
        countdown_ms: None,
    };
    let form = reader.form(params);
    if !reader.problems.is_empty() {
        return Reading {
            problems: reader.problems,
            ..Reading::default()
        };
    }
    let (Some(draft), false) = (form, options.more_to_come) else {
        return Reading::default();
    };
    let without_default = without_default(&draft.fields);
    let form = (!reader.left_open).then(|| Form {
        data: draft.to_data(),
        countdown_ms: reader.countdown_ms,
    });
    Reading {
        form,
        problems: Vec::new(),
        without_default,
    }
}

struct Draft {
    title: Slot<String>,
    details: Option<Slot<String>>,
    single: bool,
    fields: Vec<Field>,
}

impl Draft {
    fn to_data(&self) -> Value {
        let mut data = Dict::new();
        put(&mut data, "title", text_of(Some(&self.title)));
        put(&mut data, "details", text_of(self.details.as_ref()));
        put(&mut data, "single", Some(Value::Bool(self.single)));
        let fields = self.fields.iter().map(Field::to_data).collect();
        put(&mut data, "fields", Some(Value::List(fields)));
        Value::Dict(data)
    }
}

struct Reader<'a> {
    options: &'a ReadOptions<'a>,
    problems: Vec<Problem>,
    left_open: bool,
    countdown_ms: Option<u64>,
}

impl Reader<'_> {
    fn wrong(&mut self, at: &str, message: impl Into<String>) {
        self.problems.push(Problem::new(at, message));
    }

    fn wrong_key(&mut self, at: &str, message: String, key: &str, meant: Option<String>) {
        self.problems.push(Problem {
            key: Some(key.to_string()),
            meant,
            ..Problem::new(at, message)
        });
    }

    fn look<'v>(&mut self, value: &'v Value) -> Slot<&'v Value> {
        if (self.options.is_open)(value) {
            self.left_open = true;
            return Open;
        }
        Known(value)
    }

    fn look_at<'v>(&mut self, given: &'v Dict, key: &str) -> Option<Slot<&'v Value>> {
        get(given, key).map(|value| self.look(value))
    }

    fn form(&mut self, params: &Dict) -> Option<Draft> {
        let written_fields = get(params, "fields");
        let question = get(params, "question");
        let Some(written_fields) = written_fields else {
            let beside = FIELD_KEYS[1..]
                .iter()
                .filter(|key| !ONLY_IN_FIELDS.contains(key));
            let known: Vec<&str> = FORM_KEYS.iter().chain(beside).copied().collect();
            self.keys(params, &known, "", &ONLY_IN_FIELDS);
            if question.is_none() {
                if !self.options.more_to_come {
                    self.wrong("", "needs a 'question', or 'fields' for a whole form");
                }
                return None;
            }
            let (title, details) = self.head(params);
            let shown = self.line(params, "question", "");
            if shown.is_none() && !self.problems.iter().any(|p| p.at == "question") {
                self.wrong("question", "is empty");
            }
            let field = self.field(params, "value", "", shown.clone(), None);
            if !self.problems.is_empty() {
                return None;
            }
            return Some(Draft {
                title: title.or(shown)?,
                details,
                single: true,
                fields: vec![field?],
            });
        };
        self.keys(params, &FORM_KEYS, "", &FIELD_KEYS);
        if question.is_some() {
            let message = "takes 'question' or 'fields', not both".to_string();
            self.wrong_key("", message, "question", None);
            return None;
        }
        let (title, details) = self.head(params);
        let written_fields = self.look(written_fields);
        let fields = self.fields(written_fields);
        self.problems.is_empty().then(|| Draft {
            title: title.unwrap_or_else(|| Known(self.options.step.to_string())),
            details,
            single: false,
            fields,
        })
    }

    fn head(&mut self, params: &Dict) -> (Option<Slot<String>>, Option<Slot<String>>) {
        let title = self.line(params, "title", "");
        let details = self.text(params, "details", "");
        self.countdown(params);
        (title, details)
    }

    fn keys(&mut self, given: &Dict, known: &[&str], at: &str, elsewhere: &[&str]) {
        for key in given.keys() {
            let Value::Str(key) = key else {
                self.wrong(at, format!("has a key that isn't a text: {QUOTES}"));
                continue;
            };
            if known.contains(&key.as_str()) {
                continue;
            }
            if elsewhere.contains(&key.as_str()) {
                let message = format!("'{key}' belongs to a field in 'fields', not here");
                self.wrong_key(at, message, key, None);
            } else {
                let (hint, meant) = did_you_mean(key, known.iter().copied());
                let message = format!("unknown key {}.{hint}", quoted(key));
                self.wrong_key(at, message, key, meant);
            }
        }
    }

    fn line(&mut self, given: &Dict, key: &str, at: &str) -> Option<Slot<String>> {
        self.shown_text(given, key, at, one_line)
    }

    fn text(&mut self, given: &Dict, key: &str, at: &str) -> Option<Slot<String>> {
        self.shown_text(given, key, at, several_lines)
    }

    fn shown_text(
        &mut self,
        given: &Dict,
        key: &str,
        at: &str,
        clean: fn(&str) -> String,
    ) -> Option<Slot<String>> {
        match self.look_at(given, key)? {
            Open => Some(Open),
            Known(Value::Str(text)) => {
                let shown = clean(text);
                (!py_strip(&shown).is_empty()).then_some(Known(shown))
            }
            Known(other) => {
                self.wrong(&inside(at, key), not_a_text(other));
                None
            }
        }
    }

    fn switch(&mut self, given: &Dict, key: &str, at: &str, otherwise: bool) -> Slot<bool> {
        match self.look_at(given, key) {
            None => Known(otherwise),
            Some(Open) => Open,
            Some(Known(Value::Bool(on))) => Known(*on),
            Some(Known(other)) => {
                let message = format!("must be true or false, not {}", what_it_is(other));
                self.wrong(&inside(at, key), message);
                Known(otherwise)
            }
        }
    }

    fn countdown(&mut self, params: &Dict) {
        const HOW: &str =
            "write it with a unit, such as 90s, 20m, 2h, 1d or 1h30m, or true for an hour";
        let Some(Known(value)) = self.look_at(params, "countdown") else {
            return;
        };
        let without_unit = format!("is a number without a unit: {HOW}");
        let text = match value {
            Value::Bool(false) => return,
            Value::Bool(true) => "true",
            Value::Int(_) | Value::Float(_) => return self.wrong("countdown", without_unit),
            Value::Str(text) => py_strip(text),
            other => {
                let message = format!("must be a time, not {}: {HOW}", what_it_is(other));
                return self.wrong("countdown", message);
            }
        };
        match text {
            "" | "false" => {}
            "true" => self.countdown_ms = Some(DEFAULT_COUNTDOWN_MS),
            text if is_plain_number(text) => self.wrong("countdown", without_unit),
            text => match duration_ms(text) {
                None => {
                    let message = format!("{} isn't a time: {HOW}", quoted(text));
                    self.wrong("countdown", message);
                }
                Some(0) => {
                    self.wrong("countdown", "must be longer than nothing; false means none");
                }
                Some(ms) if ms > MAX_COUNTDOWN_MS => {
                    self.wrong("countdown", "can't be longer than 365 days");
                }
                Some(ms) => self.countdown_ms = Some(ms),
            },
        }
    }

    fn fields(&mut self, given: Slot<&Value>) -> Vec<Field> {
        let mut fields = Vec::new();
        let given = match given {
            Open => return fields,
            Known(Value::Dict(given)) => given,
            Known(other) => {
                let it = what_it_is(other);
                self.wrong(
                    "fields",
                    format!("must be a mapping of names to fields, not {it}"),
                );
                return fields;
            }
        };
        if !(1..=MAX_FIELDS).contains(&given.len()) {
            let message = format!("must have 1 to {MAX_FIELDS} fields, not {}", given.len());
            self.wrong("fields", message);
            return fields;
        }
        let mut names: Vec<&str> = Vec::new();
        for (name, written) in given {
            let Value::Str(name) = name else {
                self.wrong("fields", format!("has a name that isn't a text: {QUOTES}"));
                continue;
            };
            if !is_name(name) {
                let message = format!(
                    "{} can't be the name of a field: use letters, digits and _, and no digit at the start",
                    quoted(name)
                );
                self.wrong_key("fields", message, name, None);
                continue;
            }
            let at = format!("fields.{name}");
            let nothing = Dict::new();
            let written = match written {
                Value::None => Ok(&nothing),
                other => match self.look(other) {
                    Known(Value::Dict(written)) => Ok(written),
                    unfit => Err(unfit),
                },
            };
            match written {
                Ok(written) => {
                    self.keys(written, &FIELD_KEYS, &at, &[]);
                    let shown = self.line(written, "question", &at);
                    fields.extend(self.field(written, name, &at, shown, Some(&names)));
                }
                Err(Open) => fields.push(Field {
                    when: Some(Open),
                    ..Field::new(name)
                }),
                Err(Known(other)) => {
                    self.wrong(&at, format!("must be a mapping, not {}", what_it_is(other)));
                }
            }
            names.push(name);
        }
        fields
    }

    /// *before* are the names of the fields before it, `None` for the one
    /// field of a `question`.
    fn field(
        &mut self,
        written: &Dict,
        name: &str,
        at: &str,
        question: Option<Slot<String>>,
        before: Option<&[&str]>,
    ) -> Option<Field> {
        let wrong_before = self.problems.len();
        let mut field = Field::new(name);
        if let Some(question) = question {
            field.question = question;
        }
        field.options = self.choices(written, at);
        field.kind = self.kind(written, field.options.as_ref(), at);
        self.switches(written, &mut field, at);
        self.limits(written, &mut field, at);
        self.format(written, &mut field, at);
        field.required = self.switch(written, "required", at, true);
        let when = before.and_then(|before| self.when(written, before, at));
        // Only a default for which all is known can be checked.
        if self.problems.len() == wrong_before {
            field.default = self.default(written, &field, at);
        }
        field.when = when;
        field.page = before.and_then(|_| self.line(written, "page", at));
        (self.problems.len() == wrong_before).then_some(field)
    }

    fn choices(&mut self, written: &Dict, at: &str) -> Option<Slot<Vec<Choice>>> {
        let at = &inside(at, "options");
        let options = match self.look_at(written, "options")? {
            Open => return Some(Open),
            Known(Value::List(options)) => options,
            Known(other) => {
                self.wrong(at, format!("must be a list, not {}", what_it_is(other)));
                return Some(Open);
            }
        };
        if !(1..=MAX_OPTIONS).contains(&options.len()) {
            let message = format!(
                "must have 1 to {MAX_OPTIONS} options, not {}",
                options.len()
            );
            self.wrong(at, message);
            return Some(Open);
        }
        let mut choices = Vec::with_capacity(options.len());
        for (index, option) in options.iter().enumerate() {
            choices.push(self.choice(option, &format!("{at}[{index}]")));
        }
        self.one_type(&choices, at);
        let mut seen: HashMap<(Option<&str>, String), usize> = HashMap::new();
        for (index, choice) in choices.iter().enumerate() {
            let Known(value) = &choice.value else {
                continue;
            };
            let kind = Kind::of(value).map(Kind::as_str);
            let first = *seen.entry((kind, as_text(value))).or_insert(index);
            if first != index {
                let place = match options[index] {
                    Value::Dict(_) => format!("{at}[{index}].value"),
                    _ => format!("{at}[{index}]"),
                };
                let twice = shown(value);
                self.wrong(
                    &place,
                    format!("{twice} is there twice: it is also options[{first}]"),
                );
            }
        }
        Some(Known(choices))
    }

    fn choice(&mut self, option: &Value, at: &str) -> Choice {
        let plain = |value: Slot<Value>| Choice {
            label: match &value {
                Known(value) => Known(one_line(&as_text(value))),
                Open => Open,
            },
            value,
            description: None,
            preview: None,
        };
        let written = match self.look(option) {
            Open => return plain(Open),
            Known(Value::Dict(written)) => written,
            Known(value) => return plain(self.choice_value(value, at)),
        };
        self.keys(written, &OPTION_KEYS, at, &[]);
        let value = match self.look_at(written, "value") {
            None => {
                self.wrong(at, "needs a 'value'");
                Open
            }
            Some(Open) => Open,
            Some(Known(value)) => self.choice_value(value, &inside(at, "value")),
        };
        let mut choice = plain(value);
        if let Some(label) = self.line(written, "label", at) {
            choice.label = label;
        }
        choice.description = self.line(written, "description", at);
        choice.preview = self.text(written, "preview", at);
        choice
    }

    fn choice_value(&mut self, value: &Value, at: &str) -> Slot<Value> {
        let it = what_it_is(value);
        match value {
            Value::Str(text) if py_strip(text).is_empty() => self.wrong(at, "is empty"),
            Value::Float(number) if !number.is_finite() => {
                self.wrong(at, "must be a number that has an end");
            }
            Value::Date(_) | Value::DateTime(..) => {
                let message =
                    format!("must be a text, a number, true or false, not {it}: {QUOTES}");
                self.wrong(at, message);
            }
            value if Kind::of(value).is_none() => {
                self.wrong(
                    at,
                    format!("must be a text, a number, true or false, not {it}"),
                );
            }
            value => return Known(value.clone()),
        }
        Open
    }

    fn one_type(&mut self, choices: &[Choice], at: &str) {
        let has = |kind: Kind| kinds_of(choices).any(|other| other == kind);
        let (texts, switches) = (has(Kind::String), has(Kind::Boolean));
        let numbers = has(Kind::Integer) || has(Kind::Number);
        match (texts, switches, numbers) {
            (true, true, false) => {
                let message = format!(
                    "has both texts and true or false: put quotes around all of them, such as 'yes' and 'no' ({YES_AND_NO})"
                );
                self.wrong(at, message);
            }
            (true, _, true) | (_, true, true) => {
                self.wrong(
                    at,
                    "must all be of one type: all texts, all numbers, or true and false",
                );
            }
            _ => {}
        }
    }

    fn kind(
        &mut self,
        written: &Dict,
        options: Option<&Slot<Vec<Choice>>>,
        at: &str,
    ) -> Slot<Kind> {
        let here = &inside(at, "type");
        let of_options = match options {
            None => None,
            Some(Open) => Some(Open),
            Some(Known(choices)) => Some(kind_of_choices(choices).map_or(Open, Known)),
        };
        let all = Kind::ALL.map(Kind::as_str);
        let name = match self.look_at(written, "type") {
            None => return of_options.unwrap_or(Known(Kind::String)),
            Some(Open) => return Open,
            Some(Known(Value::Str(name))) => name,
            Some(Known(other)) => {
                let it = what_it_is(other);
                self.wrong(here, format!("must be one of {}, not {it}", all.join(", ")));
                return Open;
            }
        };
        let Some(kind) = Kind::of_name(name) else {
            if !self.asks_for_a_secret(name, here) {
                let (hint, _) = did_you_mean(name, all.into_iter());
                let message = format!("{} isn't one of {}.{hint}", quoted(name), all.join(", "));
                self.wrong(here, message);
            }
            return Open;
        };
        let Some(Known(of_options)) = of_options else {
            return Known(kind);
        };
        let fits = kind == Kind::Array
            || kind == of_options
            || (kind == Kind::Number && of_options == Kind::Integer);
        if fits {
            return Known(kind);
        }
        let why = match of_options {
            Kind::Boolean => format!(" ({YES_AND_NO}: {QUOTES})"),
            _ => String::new(),
        };
        let of_options = of_options.as_str();
        self.wrong(
            here,
            format!("is {name}, but the options are of type {of_options}{why}"),
        );
        Open
    }

    fn asks_for_a_secret(&mut self, word: &str, at: &str) -> bool {
        let is_secret = SECRET_WORDS.contains(&py_strip(word).to_lowercase().as_str());
        if is_secret {
            let message = format!(
                "there is no {}, because answers are saved with the run: put a secret in runtime.secrets",
                quoted(word)
            );
            self.wrong(at, message);
        }
        is_secret
    }

    fn switches(&mut self, written: &Dict, field: &mut Field, at: &str) {
        let other = self.switch(written, "other", at, false);
        if get(written, "other").is_some() && field.options.is_none() {
            self.wrong(&inside(at, "other"), "needs 'options' to stand beside");
        } else {
            field.other = other;
        }
        let order = self.switch(written, "order", at, false);
        let is_list = matches!(field.kind, Open | Known(Kind::Array));
        if get(written, "order").is_some() && (field.options.is_none() || !is_list) {
            self.wrong(
                &inside(at, "order"),
                "is only for 'type: array' with 'options'",
            );
        } else {
            field.order = order;
        }
    }

    fn limits(&mut self, written: &Dict, field: &mut Field, at: &str) {
        let kind = field.kind.known().copied();
        if let Some(lines) = self.number(written, "lines", at, Kind::Integer) {
            let here = &inside(at, "lines");
            let in_range = lines.known().is_none_or(|lines| {
                !lines.py_lt(&1_i64.into()).unwrap_or(false)
                    && !lines.py_gt(&MAX_LINES.into()).unwrap_or(false)
            });
            if !matches!(kind, None | Some(Kind::String)) || field.options.is_some() {
                self.wrong(here, "is only for a text without 'options'");
            } else if !in_range {
                let lines = lines.known().map(json).unwrap_or_default();
                self.wrong(here, format!("must be 1 to {MAX_LINES}, not {lines}"));
            } else {
                field.lines = Some(lines);
            }
        }
        let limit_kind = match kind {
            Some(Kind::Integer | Kind::Array) => Kind::Integer,
            _ => Kind::Number,
        };
        for key in ["min", "max"] {
            let Some(limit) = self.number(written, key, at, limit_kind) else {
                continue;
            };
            let below_one = |limit: &Value| limit.py_lt(&1_i64.into()).unwrap_or(false);
            if matches!(kind, Some(Kind::String | Kind::Boolean)) {
                self.wrong(
                    &inside(at, key),
                    "is only for a number, or for how many of a list",
                );
            } else if kind == Some(Kind::Array) && limit.known().is_some_and(below_one) {
                self.wrong(
                    &inside(at, key),
                    "must be at least 1; 'required: false' allows none",
                );
            } else if key == "min" {
                field.min = Some(limit);
            } else {
                field.max = Some(limit);
            }
        }
        let Some(Known(low)) = &field.min else {
            return;
        };
        if let Some(Known(high)) = &field.max {
            if low.py_gt(high).unwrap_or(false) {
                let message = format!("is more than 'max': {} and {}", json(low), json(high));
                self.wrong(&inside(at, "min"), message);
            }
        }
        if let (Some(Kind::Array), Some(choices), Known(false)) =
            (kind, field.choices(), field.other)
        {
            let there = choices.len() as i64;
            if low.py_gt(&there.into()).unwrap_or(false) {
                let message = format!("is more than there are options: {} of {there}", json(low));
                self.wrong(&inside(at, "min"), message);
            }
        }
    }

    fn number(&mut self, written: &Dict, key: &str, at: &str, kind: Kind) -> Option<Slot<Value>> {
        let value = match self.look_at(written, key)? {
            Open => return Some(Open),
            Known(value) if is_blank(value) => return None,
            Known(value) => value,
        };
        Some(match crate::answers::of_type(value, kind) {
            Ok(value) => Known(value),
            Err(why) => {
                self.wrong(&inside(at, key), why);
                Open
            }
        })
    }

    fn format(&mut self, written: &Dict, field: &mut Field, at: &str) {
        let here = &inside(at, "format");
        let name = match self.look_at(written, "format") {
            None => return,
            Some(Open) => {
                field.format = Some(Open);
                return;
            }
            Some(Known(Value::Str(name))) => name,
            Some(Known(other)) => {
                let it = what_it_is(other);
                return self.wrong(
                    here,
                    format!("must be one of {}, not {it}", FORMATS.join(", ")),
                );
            }
        };
        if !FORMATS.contains(&name.as_str()) {
            if !self.asks_for_a_secret(name, here) {
                let (hint, _) = did_you_mean(name, FORMATS.into_iter());
                let message = format!(
                    "{} isn't one of {}.{hint}",
                    quoted(name),
                    FORMATS.join(", ")
                );
                self.wrong(here, message);
            }
        } else if !matches!(field.kind, Open | Known(Kind::String)) || field.options.is_some() {
            self.wrong(here, "is only for a text without 'options'");
        } else {
            field.format = Some(Known(name.clone()));
        }
    }

    fn when(&mut self, written: &Dict, before: &[&str], at: &str) -> Option<Slot<String>> {
        let here = &inside(at, "when");
        let when = match self.look_at(written, "when")? {
            Open => return Some(Open),
            Known(Value::Str(when)) => when,
            Known(other) => {
                self.wrong(
                    here,
                    format!("must be an expression, not {}", what_it_is(other)),
                );
                return Some(Open);
            }
        };
        let names = match validate_syntax(when) {
            Ok(()) => free_identifiers(when).ok(),
            Err(_) => None,
        };
        let names = names.filter(|all| !all.iter().any(|name| CEL_WORDS.contains(&name.as_str())));
        let Some(names) = names else {
            self.wrong(
                here,
                "can't be read as an expression, such as \"what == 'change'\"",
            );
            return Some(Open);
        };
        if let Some(name) = names.iter().find(|name| !before.contains(&name.as_str())) {
            let (hint, _) = did_you_mean(name, before.iter().copied());
            self.wrong(
                here,
                format!("reads '{name}', which isn't a field before this one.{hint}"),
            );
            return Some(Open);
        }
        Some(Known(when.clone()))
    }

    fn default(&mut self, written: &Dict, field: &Field, at: &str) -> Option<Slot<Value>> {
        let default = match self.look_at(written, "default")? {
            Open => return Some(Open),
            Known(default) if is_blank(default) => return None,
            Known(default) => default,
        };
        let has_open_entry = default
            .as_list()
            .is_some_and(|all| all.iter().any(|entry| self.look(entry).is_open()));
        // What it is checked against has to be known.
        if has_open_entry || field.has_open() {
            return Some(Open);
        }
        match given(field, default, self.options.places) {
            Ok(value) => Some(Known(value)),
            Err(why) => {
                self.wrong(&inside(at, "default"), why);
                None
            }
        }
    }
}

fn inside(at: &str, key: &str) -> String {
    if at.is_empty() {
        key.to_string()
    } else {
        format!("{at}.{key}")
    }
}

/// `[A-Za-z_][A-Za-z0-9_]*`
fn is_name(name: &str) -> bool {
    !name.starts_with(|ch: char| ch.is_ascii_digit())
        && !name.is_empty()
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

/// `[0-9]+(\.[0-9]+)?`
fn is_plain_number(text: &str) -> bool {
    let digits = |part: &str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
    match text.split_once('.') {
        Some((whole, rest)) => digits(whole) && digits(rest),
        None => digits(text),
    }
}

/// `1d2h3m4s` in milliseconds, with any of the four, in this order.
fn duration_ms(text: &str) -> Option<u64> {
    let mut rest = text;
    let mut seconds = 0;
    for (unit, length) in [('d', 86_400), ('h', 3_600), ('m', 60), ('s', 1)] {
        let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
        if (1..=9).contains(&digits) && rest[digits..].starts_with(unit) {
            seconds += rest[..digits].parse::<u64>().ok()? * length;
            rest = &rest[digits + 1..];
        }
    }
    rest.is_empty().then_some(seconds * 1000)
}

fn kinds_of(choices: &[Choice]) -> impl Iterator<Item = Kind> {
    choices
        .iter()
        .filter_map(|choice| Kind::of(choice.value.known()?))
}

/// What the values of *choices* are; `None` if that is open.
pub(crate) fn kind_of_choices(choices: &[Choice]) -> Option<Kind> {
    let first = kinds_of(choices).next()?;
    if kinds_of(choices).all(|kind| kind == first) {
        return Some(first);
    }
    kinds_of(choices)
        .all(Kind::is_numeric)
        .then_some(Kind::Number)
}

/// The fields that are asked if every default counts, and have none.
fn without_default(fields: &[Field]) -> Vec<String> {
    // `None` for a value that is open.
    let mut values: Vec<(&str, Option<Value>)> = Vec::new();
    let mut without = Vec::new();
    for field in fields {
        let value = match (is_asked(field, &values), &field.default, &field.required) {
            (None, _, _) => None,
            (Some(false), _, _) => Some(Value::None),
            (Some(true), Some(default), _) => default.known().cloned(),
            (Some(true), None, Known(true)) => {
                without.push(field.name.clone());
                None
            }
            (Some(true), None, Known(false)) => field.kind.known().map(|kind| nothing(*kind)),
            (Some(true), None, Open) => None,
        };
        values.push((&field.name, value));
    }
    without
}

/// `None` if that is open.
fn is_asked(field: &Field, values: &[(&str, Option<Value>)]) -> Option<bool> {
    let when = match &field.when {
        None => return Some(true),
        Some(when) => when.known()?,
    };
    let reads = free_identifiers(when).ok()?;
    let is_open = |name: &String| values.iter().any(|(n, v)| n == name && v.is_none());
    if reads.iter().any(is_open) {
        return None;
    }
    let known = values
        .iter()
        .filter_map(|(name, value)| Some((*name, value.as_ref()?)));
    shows(when, known)
}
