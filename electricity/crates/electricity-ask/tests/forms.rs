//! `tests/ask/forms.json`: what `cof` makes of forms and answers, and that this
//! crate makes the same of them.

use electricity_ask::{Problem, ReadOptions, check_answer, default_answer, read_form};
use electricity_json::{WriteMode, dumps, load_json};
use electricity_value::{Dict, Value};

mod support;
use support::{Corpus, looked_at};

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
