//! What is said of an answer while somebody still writes it.

use electricity_ask::{Looked, check_answer, look_at_answer};
use electricity_value::Value;

fn json(text: &str) -> Value {
    electricity_json::loads(text).unwrap()
}

/// Two fields that each depend on the one before.
fn form() -> Value {
    json(
        r#"{"title": "Notes", "single": false, "fields": [
        {"name": "what", "question": "?", "type": "string", "required": true,
         "options": [{"value": "go", "label": "Go"}, {"value": "change", "label": "Change"}]},
        {"name": "words", "question": "?", "type": "integer", "min": 5, "required": true,
         "when": "what == 'change'"},
        {"name": "sure", "question": "?", "type": "boolean", "required": true,
         "when": "words != null && words > 100"}]}"#,
    )
}

fn looked(answer: &str) -> (Vec<String>, Vec<String>, Looked) {
    let looked = look_at_answer(&form(), &json(answer), None);
    let wrong = looked.problems.iter().map(|problem| problem.at.clone());
    (looked.asked.clone(), wrong.collect(), looked)
}

#[test]
fn a_field_is_asked_once_what_it_depends_on_is_known() {
    let (asked, wrong, _) = looked("{}");
    assert_eq!((asked, wrong), (vec!["what".into()], vec!["what".into()]));
    let (asked, wrong, _) = looked(r#"{"what": "change", "words": "3"}"#);
    let of_change = vec!["what".to_string(), "words".into()];
    // `sure` reads a wrong answer: nobody knows yet if it is asked.
    assert_eq!((asked, wrong), (of_change.clone(), vec!["words".into()]));
    let (asked, wrong, _) = looked(r#"{"what": "change", "words": "101"}"#);
    assert_eq!(asked, ["what", "words", "sure"]);
    assert_eq!(wrong, ["sure"]);
    let (asked, wrong, _) = looked(r#"{"what": "change", "words": "100"}"#);
    assert_eq!((asked, wrong), (of_change, vec![]));
}

#[test]
fn what_was_written_into_a_field_that_isnt_asked_any_more_isnt_sent() {
    let answer = r#"{"what": "Go", "words": "101", "sure": true}"#;
    assert!(check_answer(&form(), &json(answer), None).is_err());
    let (asked, wrong, looked) = looked(answer);
    assert_eq!((asked, wrong), (vec!["what".into()], vec![]));
    assert_eq!(looked.answer, json(r#"{"what": "Go"}"#));
    let value = json(r#"{"what": "go", "words": null, "sure": null}"#);
    assert_eq!(looked.value.as_ref(), Some(&value));
    assert_eq!(check_answer(&form(), &looked.answer, None), Ok(value));
}

#[test]
fn a_name_that_no_field_has_stays_a_mistake() {
    let (_, wrong, looked) = looked(r#"{"what": "go", "wrods": 1}"#);
    assert_eq!(wrong, [""]);
    assert!(looked.problems[0].message.contains("Did you mean"));
    let looked = look_at_answer(&form(), &json("3"), None);
    assert_eq!(looked.problems.len(), 1);
    assert!(looked.asked.is_empty());
}

#[test]
fn a_question_alone_has_its_answer_as_it_is() {
    let form = json(
        r#"{"title": "How many?", "single": true, "fields": [
        {"name": "value", "question": "How many?", "type": "integer", "required": true}]}"#,
    );
    let looked = look_at_answer(&form, &json(r#""12""#), None);
    assert_eq!(looked.answer, json(r#""12""#));
    assert_eq!(looked.value, Some(json("12")));
    assert_eq!(looked.asked, ["value"]);
    let looked = look_at_answer(&form, &json(r#""many""#), None);
    assert_eq!((looked.problems.len(), looked.value), (1, None));
}
