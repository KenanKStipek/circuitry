//! The lines of a stream, one for each question (`tests/ask/test_lines.py`).

use electricity_ask::{Answer, Answers, Lines, MAX_LINE_BYTES, Question, ReadOptions, read_form};
use electricity_value::{CancellationToken, Dict, Value};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

/// The lines of *content*, and how many bytes were asked for.
fn lines_of(content: impl Into<Vec<u8>>) -> (Lines, Arc<AtomicUsize>) {
    let (content, read) = (content.into(), Arc::new(AtomicUsize::new(0)));
    let count = read.clone();
    let lines = Lines::new(move || Ok(content.get(count.fetch_add(1, Ordering::SeqCst)).copied()));
    (lines, read)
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

fn line(text: &str) -> Result<Option<String>, String> {
    Ok(Some(text.to_string()))
}

#[tokio::test]
async fn a_line_is_read_when_it_is_asked_for_and_nothing_after_it() {
    let (lines, read) = lines_of("one\ntwo\r\nthree");
    let read = || read.load(Ordering::SeqCst);
    assert_eq!(read(), 0);
    assert_eq!((lines.next().await, read()), (line("one"), 4));
    assert_eq!((lines.next().await, read()), (line("two"), 9));
    assert_eq!(lines.next().await, line("three"));
    let after = read();
    assert_eq!(lines.next().await, Ok(None));
    assert_eq!((lines.next().await, read()), (Ok(None), after));
}

#[tokio::test]
async fn the_rest_of_a_line_that_is_too_long_is_no_answer() {
    let (lines, read) = lines_of(format!("{}\nnext\n", "x".repeat(MAX_LINE_BYTES + 5)));
    let refused = lines.next().await;
    assert_eq!(refused, Err("it is longer than 1 MiB".to_string()));
    // What follows is read when somebody asks: it may be endless.
    assert_eq!(read.load(Ordering::SeqCst), MAX_LINE_BYTES + 1);
    assert_eq!(lines.next().await, line("next"));
}

#[tokio::test]
async fn a_stop_ends_the_wait_of_what_cleans_up() {
    let silent = Lines::new(|| {
        std::thread::sleep(Duration::from_secs(600));
        Ok(None)
    });
    let answers = Answers::new(&Dict::new(), false).or_from(Some(silent));
    let stop = CancellationToken::new();
    let taken = async {
        tokio::join!(take(&answers, "prime.go", Some(&stop)), async {
            tokio::time::sleep(Duration::from_millis(50)).await;
            stop.request(2);
        })
        .0
    };
    let taken = tokio::time::timeout(Duration::from_secs(60), taken).await;
    assert_eq!(taken, Ok(Ok(Some(Answer::Default))));
}
