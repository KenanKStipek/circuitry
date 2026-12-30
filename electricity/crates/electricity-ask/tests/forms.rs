//! `tests/ask/forms.json`: what `cof` makes of forms and answers, and that this
//! crate makes the same of them.

use electricity_ask::{
    Places, PlainForm, Problem, ReadOptions, Reply, check_answer, default_answer, has_its_answer,
    introduction, read_form,
};
use electricity_json::{WriteMode, dumps, load_json};
use electricity_value::{Dict, Value};

mod support;
use support::Corpus;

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
fn looked_at(entry: &Value, corpus: &Corpus) -> Value {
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

fn json(value: &Value) -> String {
    dumps(value, WriteMode::COMPACT).expect("JSON")
}

fn difference(made: &str, expected: &str) -> Option<String> {
    let same = made
        .bytes()
        .zip(expected.bytes())
        .take_while(|(a, b)| a == b);
    let at = same.count().saturating_sub(60);
    let end = |text: &str| text.chars().skip(at).take(300).collect::<String>();
    (made != expected).then(|| {
        let (here, cof) = (end(made), end(expected));
        format!(
            "{}\n  here: …{here}\n  cof:  …{cof}",
            expected.chars().take(700).collect::<String>()
        )
    })
}

fn compare(path: &str) {
    let text = std::fs::read_to_string(path).expect("the forms");
    let corpus = Corpus::of(&load_json(&text).expect("JSON"));
    assert!(corpus.forms.len() > 100);
    let differences: Vec<String> = corpus
        .forms
        .iter()
        .filter_map(|entry| difference(&json(&looked_at(entry, &corpus)), &json(entry)))
        .collect();
    let shown = differences[..differences.len().min(10)].join("\n\n");
    assert!(shown.is_empty(), "{} differ:\n{shown}", differences.len());
}

#[test]
fn makes_of_each_form_what_cof_makes_of_it() {
    let here = env!("CARGO_MANIFEST_DIR");
    compare(&format!("{here}/../../../tests/ask/forms.json"));
}

/// Made by `electricity/scripts/generate_random_ask_forms.py`; more of them in
/// the file that `ELECTRICITY_ASK_FORMS` names.
#[test]
fn makes_of_random_forms_what_cof_makes_of_them() {
    let here = env!("CARGO_MANIFEST_DIR");
    compare(&format!("{here}/tests/golden/random_forms.json"));
    if let Ok(more) = std::env::var("ELECTRICITY_ASK_FORMS") {
        compare(&more);
    }
}

fn read(params: &str) -> Result<Value, Vec<Problem>> {
    let params = load_json(params).expect("JSON");
    let options = ReadOptions {
        step: "go",
        is_open: &|_| false,
        more_to_come: false,
        places: None,
    };
    let reading = read_form(params.as_dict().unwrap_or(&Dict::new()), &options);
    reading.form.map(|form| form.data).ok_or(reading.problems)
}

#[test]
fn long_details_say_how_much_is_missing() {
    let details = "é".repeat(200_003);
    let form = read(&format!(
        r#"{{"question": "Fine?", "details": "{details}"}}"#
    ))
    .expect("a form");
    let shown = form
        .as_dict()
        .and_then(|form| form.get(&Value::from("details")));
    let expected = format!("{}\n… and 3 more characters", "é".repeat(200_000));
    assert_eq!(shown.and_then(Value::as_str), Some(expected.as_str()));
}

#[test]
fn the_defaults_are_an_answer() {
    let form =
        read(r#"{"fields": {"a": {"default": "x"}, "b": {"when": "a == 'y'"}}}"#).expect("a form");
    let value = default_answer(&form, None).expect("a value");
    assert_eq!(json(&value), r#"{"a": "x", "b": null}"#);
    let form = read(r#"{"question": "?"}"#).expect("a form");
    let problems = default_answer(&form, None).expect_err("no default");
    assert_eq!(problems[0].sentence(""), "needs an answer");
}

#[test]
fn a_place_is_named_from_its_root() {
    let problems = read(r#"{"fields": {"what": {"requird": true}}}"#).expect_err("a typo");
    let sentence = "params.fields.what: unknown key 'requird'. Did you mean 'required'?";
    assert_eq!(problems[0].sentence("params"), sentence);
    let form = read(r#"{"question": "?", "options": [1, 2]}"#).expect("a form");
    assert!(check_answer(&form, &Value::from(3_i64), None).is_err());
}

fn at<'a>(entry: &'a Dict, key: &str) -> Option<&'a Value> {
    entry.get(&Value::from(key))
}

fn text<'a>(entry: &'a Dict, key: &str) -> &'a str {
    at(entry, key).and_then(Value::as_str).expect("a text")
}

/// The plain form, line by line; more of them in the file that
/// `ELECTRICITY_ASK_PLAIN` names.
#[test]
fn shows_the_plain_form_as_cof_does() {
    let here = env!("CARGO_MANIFEST_DIR");
    type_into(&format!("{here}/../../../tests/ask/plain.json"));
    if let Ok(more) = std::env::var("ELECTRICITY_ASK_PLAIN") {
        type_into(&more);
    }
}

fn type_into(path: &str) {
    let written = std::fs::read_to_string(path).expect("the forms");
    let corpus = Corpus::of(&load_json(&written).expect("JSON"));
    let places: Option<&dyn Places> = Some(&corpus);
    assert!(corpus.forms.len() > 30);
    for entry in &corpus.forms {
        let entry = entry.as_dict().expect("an entry");
        let params = at(entry, "params").and_then(Value::as_dict);
        let params = params.expect("params");
        let reading = read_form(
            params,
            &ReadOptions {
                step: "go",
                is_open: &|_| false,
                more_to_come: false,
                places,
            },
        );
        let form = reading.form.expect("a form").data;
        let question = at(entry, "question").and_then(Value::as_dict);
        let question = question.expect("a question");
        let filled_in = question.get(&Value::from("filled_in"));
        let mut plain = PlainForm::new(&form, places).filled_in(filled_in);
        let above = introduction(question, "Ctrl-D puts it off.", places);
        assert_eq!(above + &plain.asked(), text(entry, "shown"));
        let mut answer = None;
        for typed in at(entry, "lines").and_then(Value::as_list).expect("lines") {
            let [line, shown] = typed.as_list().expect("a line") else {
                panic!("a line and what is shown");
            };
            let shown = shown.as_str().expect("a text");
            match plain.take(line.as_str().expect("a line")) {
                Reply::Show(reply) => assert_eq!(reply, shown, "{params:?} {line:?}"),
                Reply::Answer(given) => answer = Some(given),
            }
        }
        assert_eq!(answer.as_ref(), at(entry, "answer"), "{params:?}");
        if let Some(answer) = answer {
            let value = check_answer(&form, &answer, places).expect("a value");
            let said = has_its_answer("prime.go", &form, &value, None);
            assert_eq!(said, text(entry, "said"));
        }
        assert_eq!(plain.asked(), text(entry, "again"));
    }
}
