//! The folder in which the questions of a run wait (`tests/ask/test_folder.py`).

use electricity_ask::folder::{
    OpenQuestion, Outcome, QuestionsOfRun, WaitingRun, hold, let_go, questions_dir_of, send,
    waiting_runs_in,
};
use electricity_platform::private_files::temp_dir;
use electricity_value::{Dict, Value};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Barrier;
use std::time::{Duration, Instant};

const WAIT: Duration = Duration::from_secs(20);

/// A folder for questions, for one test.
struct Place(PathBuf);

impl Place {
    fn new() -> Self {
        let base = std::env::temp_dir().join("e-ask-");
        Place(temp_dir(&base).unwrap())
    }

    fn questions(&self) -> PathBuf {
        self.0.join("state").join("questions")
    }

    fn run(&self) -> QuestionsOfRun {
        QuestionsOfRun::new(
            "run-1",
            dict(&[("started_at", "2026-12-28T10:00:00+00:00")]),
        )
        .within(self.questions())
    }

    fn waiting(&self) -> WaitingRun {
        let mut runs = waiting_runs_in(&self.questions()).unwrap();
        assert_eq!(runs.len(), 1);
        runs.remove(0)
    }

    fn is_empty(&self) -> bool {
        std::fs::read_dir(self.questions())
            .unwrap()
            .next()
            .is_none()
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn dict(entries: &[(&str, &str)]) -> Dict {
    let entries = entries.iter();
    entries
        .map(|(key, it)| (Value::from(*key), Value::from(*it)))
        .collect()
}

fn go() -> Dict {
    dict(&[("path", "prime.go")])
}

/// What a run does: it takes the first answer that isn't "wrong".
fn answered(question: &mut OpenQuestion) -> Value {
    let deadline = Instant::now() + WAIT;
    while Instant::now() < deadline {
        match question.answer() {
            None => std::thread::sleep(Duration::from_millis(5)),
            Some(sent) if sent.unread.is_some() || sent.given == Value::from("wrong") => {
                question
                    .refuse(&sent, vec!["that is wrong".to_string()])
                    .unwrap();
            }
            Some(sent) => {
                question.take();
                return sent.given;
            }
        }
    }
    panic!("no answer came");
}

#[test]
fn a_question_is_listed_refused_and_taken() {
    let place = Place::new();
    let mut run = place.run();
    let mut question = run.ask(go()).unwrap();
    let waiting = place.waiting();
    let get = |data: &Dict, key: &str| data.get(&Value::from(key)).cloned();
    assert_eq!(get(&waiting.data, "run_id"), Some(Value::from("run-1")));
    assert_eq!(
        get(&waiting.questions[0].data, "id"),
        Some(Value::from("run-1/1"))
    );
    let answer = |text: &str| {
        send(
            &waiting,
            &waiting.questions[0],
            Value::from(text),
            "osi",
            WAIT,
        )
    };
    std::thread::scope(|scope| {
        let taken = scope.spawn(|| answered(&mut question));
        assert_eq!(
            answer("wrong"),
            Ok(Outcome::Refused(vec!["that is wrong".to_string()]))
        );
        assert_eq!(answer("yes"), Ok(Outcome::Taken));
        assert_eq!(taken.join().unwrap(), Value::from("yes"));
    });
    assert_eq!(answer("late"), Ok(Outcome::Another));
    drop(run);
    assert!(place.is_empty());
    assert_eq!(answer("late"), Ok(Outcome::Gone));
}

#[test]
fn of_many_answers_in_one_moment_one_counts() {
    let place = Place::new();
    let mut run = place.run();
    for turn in 0..40 {
        let mut question = run.ask(go()).unwrap();
        turn_with(&place, turn, move || answered(&mut question));
    }
}

/// Eight answers at once, of which *takes* has to get one.
fn turn_with(place: &Place, turn: usize, takes: impl FnOnce() -> Value + Send) {
    let waiting = place.waiting();
    let start = Barrier::new(8);
    std::thread::scope(|scope| {
        let taken = scope.spawn(takes);
        let told = [0i64, 1, 2, 3, 4, 5, 6, 7].map(|who| {
            let (start, waiting) = (&start, &waiting);
            scope.spawn(move || {
                start.wait();
                let source = format!("program {who}");
                let question = &waiting.questions[0];
                send(waiting, question, Value::from(who), &source, WAIT).unwrap()
            })
        });
        let told = told.map(|each| each.join().unwrap());
        let taken = taken.join().unwrap();
        for (who, outcome) in (0i64..).zip(told) {
            let wanted = match Value::from(who) == taken {
                true => Outcome::Taken,
                false => Outcome::Another,
            };
            assert_eq!(
                outcome, wanted,
                "turn {turn}, program {who}, taken {taken:?}"
            );
        }
    });
}

#[test]
fn a_run_that_stops_says_so_to_an_answer_that_has_just_come() {
    let place = Place::new();
    let mut run = place.run();
    let question = run.ask(go()).unwrap();
    let waiting = place.waiting();
    let outcome = std::thread::scope(|scope| {
        let sending = scope.spawn(|| {
            send(
                &waiting,
                &waiting.questions[0],
                Value::from(1i64),
                "osi",
                WAIT,
            )
        });
        let file = waiting.questions[0].folder.join("answer.json");
        let deadline = Instant::now() + WAIT;
        while !file.exists() {
            assert!(Instant::now() < deadline, "the answer never came");
            std::thread::sleep(Duration::from_millis(1));
        }
        drop(question);
        drop(run);
        sending.join().unwrap()
    });
    let why = "the run doesn't wait for this answer any more".to_string();
    assert_eq!(outcome, Ok(Outcome::Refused(vec![why])));
    assert!(place.is_empty());
}

#[test]
fn what_is_no_answer_has_a_reason() {
    let place = Place::new();
    let mut run = place.run();
    let question = run.ask(go()).unwrap();
    let file = place.waiting().questions[0].folder.join("answer.json");
    let of_version = |version| format!("it is of version {version}, and this run reads version 1");
    let no_source = "its 'from' has to say where it comes from";
    for (text, why) in [
        (
            r#"{"v": 2, "answer": 1, "from": "osi", "at": ""}"#,
            of_version("2").as_str(),
        ),
        (
            r#"{"answer": 1, "from": "osi", "at": ""}"#,
            &of_version("null"),
        ),
        (r#"{"v": 1, "from": "osi", "at": ""}"#, "it has no 'answer'"),
        (r#"{"v": 1, "answer": 1}"#, no_source),
        (r#"{"v": 1, "answer": 1, "from": "a\nb"}"#, no_source),
        ("[1]", "it isn't a JSON object"),
    ] {
        std::fs::write(&file, text).unwrap();
        assert_eq!(
            question.answer().unwrap().unread.as_deref(),
            Some(why),
            "{text}"
        );
    }
    // Somebody may still be writing it.
    std::fs::write(&file, r#"{"v": 1, "ans"#).unwrap();
    assert_eq!(question.answer(), None);
    let written = std::time::SystemTime::now() - Duration::from_secs(60);
    let opened = std::fs::File::options().write(true).open(&file).unwrap();
    opened.set_modified(written).unwrap();
    assert_eq!(
        question.answer().unwrap().unread.as_deref(),
        Some("it isn't JSON")
    );
}

#[cfg(unix)]
#[test]
fn a_link_in_the_place_of_an_answer_isnt_followed() {
    let place = Place::new();
    let mut run = place.run();
    let question = run.ask(go()).unwrap();
    let file = place.waiting().questions[0].folder.join("answer.json");
    std::fs::write(place.0.join("elsewhere"), "{}").unwrap();
    std::os::unix::fs::symlink(place.0.join("elsewhere"), &file).unwrap();
    assert_eq!(
        question.answer().unwrap().unread.as_deref(),
        Some("it is a link")
    );
    std::fs::remove_file(&file).unwrap();
    assert!(
        Command::new("mkfifo")
            .arg(&file)
            .status()
            .unwrap()
            .success()
    );
    assert_eq!(
        question.answer().unwrap().unread.as_deref(),
        Some("it isn't a file")
    );
}

#[cfg(unix)]
#[test]
fn only_the_user_can_read_it() {
    use std::os::unix::fs::PermissionsExt;
    let place = Place::new();
    let mut run = place.run();
    let question = run.ask(go()).unwrap();
    question.write_clock(1000, false).unwrap();
    question.send(Value::from(1i64), "terminal").unwrap();
    let mut folders = vec![place.questions()];
    let mut seen = 0;
    while let Some(folder) = folders.pop() {
        assert_eq!(folder.metadata().unwrap().permissions().mode() & 0o077, 0);
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            assert_eq!(
                path.metadata().unwrap().permissions().mode() & 0o077,
                0,
                "{path:?}"
            );
            seen += 1;
            if path.is_dir() {
                folders.push(path);
            }
        }
    }
    assert_eq!(seen, 7);
    std::fs::set_permissions(place.questions(), PermissionsExt::from_mode(0o750)).unwrap();
    let refused = place.run().ask(go()).unwrap_err().to_string();
    let shown = place.questions().display().to_string();
    let said = format!("Other users can open {shown}. Run: chmod 700 '{shown}'");
    assert_eq!(
        refused,
        format!("The folder for questions can't be used: {said}")
    );
}

#[test]
fn the_countdown_is_held_only_for_a_while() {
    let place = Place::new();
    let mut run = place.run();
    let question = run.ask(go()).unwrap();
    let waiting = place.waiting().questions.remove(0);
    assert!(!question.is_held());
    hold(&waiting.folder, "osi");
    assert!(question.is_held());
    let_go(&waiting.folder);
    assert!(!question.is_held());
    let file = waiting.folder.join("hold.json");
    std::fs::write(
        &file,
        r#"{"by": "osi", "until": "2999-01-01T00:00:00+00:00"}"#,
    )
    .unwrap();
    assert!(!question.is_held());
    assert_eq!(waiting.remaining(), None);
    question.write_clock(60_000, true).unwrap();
    assert_eq!(waiting.remaining(), Some((Duration::from_secs(60), true)));
    question.write_clock(60_000, false).unwrap();
    let clock = waiting.clock().unwrap();
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(waiting.clock(), Some(clock));
    assert_eq!((clock.remaining_ms, clock.stands), (60_000, false));
    let (left, stands) = waiting.remaining().unwrap();
    assert!(!stands && left < Duration::from_secs(60) && left > Duration::from_secs(40));
}

#[test]
fn who_was_first_is_there_until_the_run_has_looked() {
    let place = Place::new();
    let mut run = place.run();
    let mut question = run.ask(go()).unwrap();
    let waiting = place.waiting().questions.remove(0);
    assert_eq!(waiting.answered_from(), None);
    assert!(question.send(Value::from("yes"), "terminal").unwrap());
    assert_eq!(waiting.answered_from().as_deref(), Some("terminal"));
    question.take();
    assert_eq!(waiting.answered_from(), None);
}

/// `cof` asks, and this crate answers, forty times with eight answers at once.
/// `ASK_TEST_PYTHON` is a Python that has Circuitry; without it nothing is tested.
#[test]
fn a_run_of_cof_takes_one_of_many_answers() {
    let Some(python) = std::env::var_os("ASK_TEST_PYTHON") else {
        return;
    };
    let place = Place::new();
    let script = r#"
import sys, time
from circuitry.ask.folder import QuestionsOfRun
run = QuestionsOfRun("run-1", dict)
for turn in range(40):
    question = run.ask({"path": "prime.go"})
    print("asked", flush=True)
    deadline = time.monotonic() + 20
    while (sent := question.answer()) is None:
        assert time.monotonic() < deadline, "no answer came"
        time.sleep(0.005)
    question.take()
    print(sent.given, flush=True)
    sys.stdin.readline()
run.close()
"#;
    let mut run = Command::new(python)
        .args(["-c", script])
        .env("CIRCUITRY_QUESTIONS_DIR", place.questions())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut said = std::io::BufRead::lines(std::io::BufReader::new(run.stdout.take().unwrap()));
    let mut next = run.stdin.take().unwrap();
    for turn in 0..40 {
        assert_eq!(said.next().unwrap().unwrap(), "asked");
        turn_with(&place, turn, || {
            Value::from(said.next().unwrap().unwrap().parse::<i64>().unwrap())
        });
        std::io::Write::write_all(&mut next, b"\n").unwrap();
    }
    assert!(run.wait().unwrap().success());
    assert!(place.is_empty());
}

#[test]
fn the_folder_of_another_environment_is_named_by_its_own_variables() {
    let home = std::env::temp_dir().join("home");
    let of = |variables: &[(&str, PathBuf)]| {
        let of = |name: &str| variables.iter().find(|(it, _)| *it == name);
        questions_dir_of(Some(&home), |name| Some(of(name)?.1.clone().into())).unwrap()
    };
    let usual = home.join(".local").join("state");
    let within = |state: &Path| state.join("circuitry").join("questions");
    assert_eq!(of(&[]), within(&usual));
    let state = home.join("elsewhere");
    assert_eq!(of(&[("XDG_STATE_HOME", state.clone())]), within(&state));
    // One that isn't whole counts for nothing.
    assert_eq!(of(&[("XDG_STATE_HOME", "state".into())]), within(&usual));
    let own = home.join("q");
    let both = [
        ("XDG_STATE_HOME", state),
        ("CIRCUITRY_QUESTIONS_DIR", own.clone()),
    ];
    assert_eq!(of(&both), own);
    assert!(questions_dir_of(None, |_| None).is_err());
}
