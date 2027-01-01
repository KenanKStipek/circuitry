//! Which answer of `--answers` a step gets (`tests/ask/test_sources.py`).

use electricity_ask::{Answer, Answers, Question, ReadOptions, read_form};
use electricity_value::{CancellationToken, Dict, Value};

fn answers(given: &[(&str, Value)], no_ask: bool) -> Answers {
    let given = given
        .iter()
        .map(|(key, value)| (Value::from(*key), value.clone()));
    Answers::new(&Dict::from_iter(given), no_ask)
}

/// The answer for a step at *path* that asks for a text.
async fn take(
    answers: &Answers,
    path: &str,
    stop: Option<&CancellationToken>,
) -> Result<Option<Answer>, String> {
    let params = Dict::from_iter([(Value::from("question"), Value::from("Which?"))]);
    let options = ReadOptions {
        step: "go",
        is_open: &|_| false,
        more_to_come: false,
        places: None,
    };
    let question = Question {
        form: &read_form(&params, &options).form.unwrap(),
        places: None,
        by_model: false,
        on_open: &|_, _| {},
    };
    answers.take(path, &question, stop).await
}

fn text(text: &str) -> Value {
    Value::from(text)
}

fn given(value: &str) -> Result<Option<Answer>, String> {
    Ok(Some(Answer::Given(text(value))))
}

#[tokio::test]
async fn a_key_needs_no_pass_numbers_and_the_one_with_the_most_wins() {
    let answers = answers(
        &[
            ("prime.all.go", text("any")),
            ("prime.all.iter_1.go", text("one")),
            ("prime.a.iter_2.b.go", text("inner")),
        ],
        false,
    );
    for (path, wanted) in [
        ("prime.all.iter_0.go", "any"),
        ("prime.all.iter_1.go", "one"),
        ("prime.all.iter_10.go", "any"),
        ("prime.a.iter_2.b.iter_7.go", "inner"),
    ] {
        assert_eq!(take(&answers, path, None).await, given(wanted), "{path}");
    }
    for path in [
        "prime.a.iter_1.b.go",
        "prime.all.go.deeper",
        "prime.all.iter_x.go",
    ] {
        assert_eq!(take(&answers, path, None).await, Ok(None), "{path}");
    }
}

#[tokio::test]
async fn a_list_has_one_answer_for_each_time() {
    let list = Value::List(vec![text("a"), text("b")]);
    let answers = answers(&[("prime.all.go", list)], true);
    assert_eq!(
        take(&answers, "prime.all.iter_0.go", None).await,
        given("a")
    );
    assert_eq!(
        take(&answers, "prime.all.iter_1.go", None).await,
        given("b")
    );
    let said = "--answers has no answer left for prime.all.go: 2 in the list";
    assert_eq!(
        take(&answers, "prime.all.iter_2.go", None).await,
        Err(said.to_string())
    );
}

#[tokio::test]
async fn the_default_counts_with_no_ask_and_after_a_stop() {
    let asks = answers(&[], false);
    let stop = CancellationToken::new();
    assert_eq!(take(&asks, "prime.go", Some(&stop)).await, Ok(None));
    stop.request(2);
    assert_eq!(
        take(&asks, "prime.go", Some(&stop)).await,
        Ok(Some(Answer::Default))
    );
    assert_eq!(
        take(&answers(&[], true), "prime.go", None).await,
        Ok(Some(Answer::Default))
    );
}

#[tokio::test]
async fn a_run_goes_on_behind_the_answers_that_its_steps_have_used_up() {
    let dict = |of: Vec<(&str, Value)>| {
        let of = of.into_iter().map(|(key, value)| (Value::from(key), value));
        Value::Dict(Dict::from_iter(of))
    };
    let (now, before) = ("2026-12-31T10:00:00+00:00", "2026-12-31T08:00:00+00:00");
    for (ended, error, was_cut_off, next_one) in [
        (Some(now), None, false, "second"),
        (Some(now), Some("pink isn't one of them"), false, "second"),
        // It was cut off, so it begins again.
        (None, None, false, "first"),
        (Some(now), Some("stopped"), true, "first"),
        // It had failed before this try, which does it again.
        (Some(before), Some("pink isn't one of them"), false, "first"),
    ] {
        let list = Value::List(vec![text("first"), text("second")]);
        let answers = answers(&[("prime.a", list)], false);
        let mut meta = vec![
            ("completed_at", ended.map_or(Value::None, text)),
            ("error", error.map_or(Value::None, text)),
            ("question", dict(vec![("from", text("answers"))])),
        ];
        meta.extend(was_cut_off.then_some(("cut_off", Value::Bool(true))));
        let state = dict(vec![(
            "prime",
            dict(vec![("a", dict(vec![("meta", dict(meta))]))]),
        )]);
        answers.go_on_from(&state, "prime", "2026-12-31T09:00:00+00:00");
        let found = take(&answers, "prime.a", None).await;
        assert_eq!(found, given(next_one), "{ended:?}, {error:?}");
    }
}
