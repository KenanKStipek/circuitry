//! The entries of `scripts/generate-ask-forms.py`, as this crate makes them.

use electricity_ask::{PlaceKind, Places, Problem, ReadOptions, check_answer, read_form};
use electricity_value::{Dict, Value};

/// The forms, and the pretend disk that they were read with.
pub struct Corpus {
    pub forms: Vec<Value>,
    files: Vec<Value>,
    folders: Vec<Value>,
    home: Option<String>,
}

impl Corpus {
    pub fn of(whole: &Value) -> Corpus {
        let get = |key: &str| {
            whole
                .as_dict()
                .and_then(|whole| whole.get(&Value::from(key)))
        };
        let list = |key: &str| get(key).and_then(Value::as_list).unwrap_or(&[]).to_vec();
        Corpus {
            forms: list("forms"),
            files: list("files"),
            folders: list("folders"),
            home: get("home").and_then(Value::as_str).map(str::to_string),
        }
    }
}

impl Places for Corpus {
    fn kind(&self, path: &str) -> Option<PlaceKind> {
        let path = Value::from(path);
        if self.files.contains(&path) {
            return Some(PlaceKind::File);
        }
        self.folders.contains(&path).then_some(PlaceKind::Folder)
    }

    fn home(&self) -> Option<String> {
        self.home.clone()
    }
}

/// `{from: ...}`, or a text with a tag in it.
fn known_later(value: &Value) -> bool {
    match value {
        Value::Str(text) => text.contains("{{"),
        Value::Dict(written) => written.get(&Value::from("from")).is_some_and(|from| {
            from.as_str().is_some()
                && written
                    .keys()
                    .all(|key| matches!(key.as_str(), Some("from" | "default" | "as")))
        }),
        _ => false,
    }
}

fn dict<const N: usize>(entries: [(&str, Value); N]) -> Dict {
    entries
        .into_iter()
        .map(|(key, value)| (key.into(), value))
        .collect()
}

fn problems(all: &[Problem]) -> Value {
    let written = all.iter().map(|problem| {
        let mut entry = dict([
            ("at", problem.at.as_str().into()),
            ("message", problem.message.as_str().into()),
        ]);
        for (name, text) in [("key", &problem.key), ("meant", &problem.meant)] {
            if let Some(text) = text {
                entry.insert(name.into(), text.as_str().into());
            }
        }
        Value::Dict(entry)
    });
    Value::List(written.collect())
}

/// *entry* again, with what this crate makes of its params and its answers.
pub fn looked_at(entry: &Value, corpus: &Corpus) -> Value {
    let entry = entry.as_dict().expect("an entry");
    let written = &entry[&Value::from("params")];
    let params = written.as_dict().expect("params");
    let mut options = ReadOptions {
        step: "go",
        is_open: &known_later,
        more_to_come: false,
        places: None,
    };
    let checked = read_form(params, &options);
    let without = checked
        .without_default
        .iter()
        .map(|name| name.as_str().into());
    let check = dict([
        ("errors", problems(&checked.problems)),
        ("without_default", Value::List(without.collect())),
    ]);
    let mut made = dict([("params", written.clone()), ("check", Value::Dict(check))]);
    options.is_open = &|_| false;
    options.places = Some(corpus);
    let reading = read_form(params, &options);
    let Some(form) = reading.form else {
        made.insert("errors".into(), problems(&reading.problems));
        return Value::Dict(made);
    };
    made.insert("form".into(), form.data.clone());
    if let Some(ms) = form.countdown_ms {
        made.insert("countdown_ms".into(), (ms as i64).into());
    }
    let answers = entry
        .get(&Value::from("answers"))
        .and_then(Value::as_list)
        .unwrap_or(&[]);
    let answers = answers.iter().map(|given| {
        let given = given.as_dict().expect("an answer")[&Value::from("answer")].clone();
        let result = match check_answer(&form.data, &given, Some(corpus)) {
            Ok(value) => ("value", value),
            Err(wrong) => ("errors", problems(&wrong)),
        };
        Value::Dict(dict([("answer", given), result]))
    });
    made.insert("answers".into(), Value::List(answers.collect()));
    Value::Dict(made)
}
