//! Bare `osi` while runs wait for a person. It needs no engine: the
//! folder of questions is all that these runs write, and the test holds
//! their locks.

mod support;

use std::path::Path;
use std::time::Duration;

use electricity_ask::folder::{OpenQuestion, QuestionsOfRun, timestamp};
use electricity_value::{Dict, Value};
use support::{
    AutoKill, DrainedPty, TestHome, drain_continuously, open_pty, osi_command, send_bytes,
    spawn_osi_on_pty, wait_for_screen_texts, wait_with_timeout,
};

const WAIT: Duration = Duration::from_secs(30);

fn dict(entries: &[(&str, &str)]) -> Dict {
    let entries = entries.iter();
    Dict::from_iter(entries.map(|(key, value)| (Value::from(*key), Value::from(*value))))
}

/// A run that asks, as long as what this gives back is kept.
fn ask(home: &TestHome, run_id: &str, question: &str) -> (OpenQuestion, QuestionsOfRun) {
    let about = dict(&[("document", "ship.yml"), ("cwd", "work")]);
    let mut run = QuestionsOfRun::new(run_id, about).within(home.path().join("questions"));
    let field = Value::Dict(dict(&[("question", question)]));
    let mut form = Dict::default();
    form.insert(Value::from("fields"), Value::List(vec![field]));
    let mut asked = dict(&[("path", "prime.ship.go")]);
    let now = timestamp(chrono::Utc::now());
    asked.insert(Value::from("asked_at"), Value::from(now.as_str()));
    asked.insert(Value::from("form"), Value::Dict(form));
    (run.ask(asked).unwrap(), run)
}

fn bells(captured: &DrainedPty) -> usize {
    let raw = captured.lock().unwrap();
    raw.iter().filter(|byte| **byte == 7).count()
}

#[track_caller]
fn wait_for(captured: &DrainedPty, texts: &[&str]) {
    let screen = wait_for_screen_texts(captured, texts, WAIT);
    for text in texts {
        assert!(screen.contains(text), "{text:?} isn't in:\n{screen}");
    }
}

fn names_in(folder: &Path) -> Vec<String> {
    let names = std::fs::read_dir(folder).unwrap();
    let names = names.map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned());
    let mut names = Vec::from_iter(names);
    names.sort();
    names
}

#[test]
fn a_new_question_rings_the_bell_once_and_an_old_one_does_not() {
    let home = TestHome::new();
    let _old = ask(&home, "0ld00000-run", "Publish this?");
    std::thread::sleep(Duration::from_millis(5));
    let (mut master, slave) = open_pty();
    let captured = drain_continuously(master.try_clone().expect("dup the pty master"));
    let osi = AutoKill::new(spawn_osi_on_pty(&home, &slave, &[]));
    wait_for(&captured, &["? 1 Waits for You", "Publish this?"]);
    assert_eq!(bells(&captured), 0);

    let _new = ask(&home, "4ew00000-run", "Tell the others?");
    let command = "cof answer 4ew00000";
    wait_for(
        &captured,
        &["? 2 Wait for You", "Tell the others?", command],
    );
    send_bytes(&mut master, b"\r");
    wait_for(&captured, &["started without files to watch"]);
    // It looks at the folder again meanwhile.
    std::thread::sleep(Duration::from_millis(2500));
    assert_eq!(bells(&captured), 1);

    send_bytes(&mut master, b"q");
    let status = wait_with_timeout(osi.into_inner(), WAIT);
    assert!(status.success(), "{status:?}");
    // osi has taken nothing away.
    let questions = home.path().join("questions");
    assert_eq!(names_in(&questions), ["0ld00000-run", "4ew00000-run"]);
}

#[test]
fn without_a_terminal_the_list_says_which_run_waits_and_what_to_type() {
    let home = TestHome::new();
    let _asks = ask(&home, "0ld00000-run", "Publish this?");
    let mut osi = osi_command(&home);
    osi.env("OSI_PROCESS_SCAN", "0");
    let said = osi.output().unwrap();
    let stdout = String::from_utf8(said.stdout).unwrap();
    assert!(stdout.starts_with("work/ship.yml  "), "{stdout}");
    let end = "  waits  cof answer 0ld00000\n";
    assert!(
        stdout.ends_with(end) && stdout.lines().count() == 1,
        "{stdout}"
    );
    assert!(said.stderr.is_empty() && said.status.success());
}
