//! The folder in which the questions of a run wait (`tests/ask/test_folder.py`).

use electricity_ask::folder::{
    OpenQuestion, Outcome, QuestionsOfRun, WaitingRun, all_runs_in, forget, goes_on_already, hold,
    leave_answer, let_go, look_at_all_runs_in, look_at_runs_in, questions_dir_of, send,
    waiting_runs_in, went_on_in,
};
use electricity_ask::kept_state::KeptState;
use electricity_platform::private_files::temp_dir;
use electricity_value::{Dict, Value};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::rc::Rc;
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
fn an_answer_counts_that_comes_while_a_refused_one_is_cleared_away() {
    let place = Place::new();
    let mut run = place.run();
    let mut question = run.ask(go()).unwrap();
    let folder = question.folder.clone();
    let waiting = &place.waiting();
    let answer = |text: &str, source: &str| {
        let answer = Value::from(text);
        send(waiting, &waiting.questions[0], answer, source, WAIT).unwrap()
    };
    std::thread::scope(|scope| {
        let first = scope.spawn(|| answer("no", "osi"));
        while question.answer().is_none() {
            std::thread::sleep(Duration::from_millis(5));
        }
        // A run says first why it refuses an answer, and then clears it away: here in between.
        let wrong = std::fs::read_to_string(folder.join("answer.json")).unwrap();
        let refused = wrong.trim_end().strip_suffix('}').unwrap();
        let refused = format!("{refused}, \"errors\": [\"that is wrong\"]}}");
        std::fs::write(folder.join("refused.json"), refused).unwrap();
        let why = vec!["that is wrong".to_string()];
        assert_eq!(first.join().unwrap(), Outcome::Refused(why));
        let second = scope.spawn(|| answer("yes", "studio"));
        std::thread::sleep(Duration::from_millis(200));
        assert!(!second.is_finished());
        std::fs::remove_file(folder.join("answer.json")).unwrap();
        assert_eq!(answered(&mut question), Value::from("yes"));
        assert_eq!(second.join().unwrap(), Outcome::Taken);
    });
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
fn a_question_that_closes_goes_before_its_answer_is_refused() {
    let place = Place::new();
    let mut run = place.run();
    for turn in 0..200 {
        let question = run.ask(go()).unwrap();
        assert!(question.send(Value::from("yes"), "osi").unwrap());
        let folder = question.folder.clone();
        let looks = Barrier::new(2);
        std::thread::scope(|scope| {
            let looking = scope.spawn(|| {
                let deadline = Instant::now() + WAIT;
                looks.wait();
                while !folder.join("refused.json").exists() {
                    assert!(Instant::now() < deadline, "the answer was never refused");
                }
                folder.join("question.json").exists()
            });
            looks.wait();
            drop(question);
            assert!(!looking.join().unwrap(), "turn {turn}: it is still there");
        });
        assert_eq!(tree(&folder), ["refused.json"]);
    }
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

fn written(folder: &Path, files: &[(&str, &str)]) {
    for (name, data) in files {
        let file = folder.join(name);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, data).unwrap();
    }
}

/// Every path in *folder*. Links are named, and not followed.
fn tree(folder: &Path) -> Vec<String> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(folder).unwrap().flatten() {
        let name = entry.file_name().into_string().unwrap();
        if entry.file_type().unwrap().is_dir() {
            let inside = tree(&entry.path());
            found.extend(inside.into_iter().map(|it| format!("{name}/{it}")));
        }
        found.push(name);
    }
    found.sort();
    found
}

fn ages(file: &Path, seconds: u64) {
    let at = std::time::SystemTime::now() - Duration::from_secs(seconds);
    let file = std::fs::File::options().write(true).open(file).unwrap();
    file.set_modified(at).unwrap();
}

/// What a run that was killed has left, in all its parts.
fn dead(within: &Path, name: &str) -> PathBuf {
    let folder = within.join(name);
    let run = format!(r#"{{"v": 1, "run_id": "{name}"}}"#);
    let question = r#"{"v": 1, "id": "dead/1", "path": "prime.go"}"#;
    let files = [
        ("run.json", run.as_str()),
        ("lock", ""),
        (".0123456789abcdef", "{"),
        ("1/question.json", question),
        ("1/clock.json", "{}"),
        ("1/hold.json", "{}"),
        ("1/.fedcba9876543210", ""),
        (".2/question.json", question),
        ("3/answer.json", "{}"),
        ("3/refused.json", "{}"),
    ];
    written(&folder, &files);
    ages(&folder.join("3/answer.json"), 3600);
    ages(&folder.join("3/refused.json"), 3600);
    folder
}

/// A place whose folder is there.
fn made() -> (Place, PathBuf) {
    let place = Place::new();
    std::fs::create_dir_all(place.0.join("state")).unwrap();
    electricity_platform::private_files::create_dir(&place.questions()).unwrap();
    let questions = place.questions();
    (place, questions)
}

#[test]
fn a_dead_run_goes_completely() {
    let (place, questions) = made();
    dead(&questions, "dead");
    assert!(waiting_runs_in(&questions).unwrap().is_empty());
    assert!(place.is_empty(), "{:?}", tree(&questions));
}

#[test]
fn a_folder_that_is_no_run_is_left_alone() {
    let abouts = [
        r#"{"scripts": "mine"}"#,
        "[1]",
        "no JSON",
        r#"{"v": 1, "run_id": "another"}"#,
        r#"{"run_id": "thesis"}"#,
        r#"{"v": true, "run_id": "thesis"}"#,
        r#"{"v": 2, "run_id": "thesis"}"#,
    ];
    for about in abouts {
        let (place, questions) = made();
        let theirs = dead(&questions, "thesis");
        written(&theirs, &[("run.json", about), ("chapters/1.md", "work")]);
        let before = tree(&theirs);
        assert!(waiting_runs_in(&questions).unwrap().is_empty(), "{about}");
        let mut run = place.run();
        let mut question = run.ask(go()).unwrap();
        assert_eq!(place.waiting().questions.len(), 1);
        question.take();
        drop(run);
        assert_eq!(tree(&theirs), before, "{about}");
    }
}

#[test]
fn whoever_only_looks_removes_nothing() {
    let (_place, questions) = made();
    dead(&questions, "dead");
    let before = tree(&questions);
    assert!(look_at_runs_in(&questions).unwrap().is_empty());
    assert_eq!(tree(&questions), before);
}

#[test]
fn what_others_have_put_into_a_run_stays() {
    for theirs in [
        "notes.md",
        ".notes",
        "1/.notes",
        ".2/notes.md",
        "1/chapters/1.md",
    ] {
        let (_place, questions) = made();
        let folder = dead(&questions, "dead");
        written(&folder, &[(theirs, "work")]);
        for _ in 0..2 {
            assert!(waiting_runs_in(&questions).unwrap().is_empty());
        }
        let around = Path::new(theirs).ancestors();
        let around = around.map(|it| it.to_str().unwrap().to_string());
        let mut stays: Vec<String> = around.filter(|it| !it.is_empty()).collect();
        stays.sort();
        assert_eq!(tree(&folder), stays);
    }
    let (place, questions) = made();
    let mut run = place.run();
    let mut first = run.ask(go()).unwrap();
    let second = run.ask(go()).unwrap();
    let folder = questions.join("run-1");
    written(&folder, &[("1/notes.md", "work"), ("2/notes.md", "work")]);
    first.take();
    drop((first, second, run));
    assert_eq!(tree(&folder), [".1", ".1/notes.md", ".2", ".2/notes.md"]);
}

#[cfg(unix)]
#[test]
fn a_link_to_a_folder_isnt_followed() {
    use std::os::unix::fs::symlink;
    let (place, questions) = made();
    let elsewhere = dead(&place.0.join("elsewhere"), "linked");
    let before = tree(&elsewhere);
    symlink(&elsewhere, questions.join("linked")).unwrap();
    let dead = dead(&questions, "dead");
    symlink(elsewhere.join("1"), dead.join("4")).unwrap();
    // Its run is there, as somebody who copies it might think.
    let lock = std::fs::File::options()
        .write(true)
        .open(elsewhere.join("lock"));
    let lock = lock.unwrap();
    assert!(electricity_platform::private_files::try_lock(&lock).unwrap());
    let mut run = place.run();
    let mut question = run.ask(go()).unwrap();
    std::fs::remove_dir_all(&question.folder).unwrap();
    symlink(elsewhere.join("1"), &question.folder).unwrap();
    assert!(waiting_runs_in(&questions).unwrap().is_empty());
    question.take();
    drop((question, run, lock));
    assert!(waiting_runs_in(&questions).unwrap().is_empty());
    assert_eq!(tree(&elsewhere), before);
    assert_eq!(tree(&dead), ["4"]);
    assert!(questions.join("linked").is_symlink());
}

#[test]
fn what_has_become_of_an_answer_stays_for_a_minute() {
    for name in ["3/answer.json", "3/refused.json"] {
        let (place, questions) = made();
        let file = dead(&questions, "dead").join(name);
        ages(&file, 50);
        assert!(waiting_runs_in(&questions).unwrap().is_empty());
        assert!(file.exists());
        ages(&file, 61);
        assert!(waiting_runs_in(&questions).unwrap().is_empty());
        assert!(place.is_empty(), "{:?}", tree(&questions));
    }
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

/// What a run that can go on has left: an open question, and one with an answer.
fn paused(place: &Place) -> WaitingRun {
    let folder = dead(&place.questions(), "dead");
    let question = |number: u32, path: &str| {
        format!(
            r#"{{"v": 1, "id": "dead/{number}", "path": "{path}", "form": {{"single": true}}, "asked_at": "then"}}"#
        )
    };
    let (go, b) = (question(1, "prime.go"), question(2, "prime.b"));
    let files = [
        ("state.json", "{}"),
        ("1/question.json", go.as_str()),
        (
            "1/clock.json",
            r#"{"remaining_ms": 5000, "at": "2020-01-01T00:00:00+00:00", "stands": false}"#,
        ),
        ("2/question.json", b.as_str()),
        (
            "2/answer.json",
            r#"{"v": 1, "answer": "yes", "from": "osi", "at": "later"}"#,
        ),
    ];
    written(&folder, &files);
    ages(&folder.join("2/answer.json"), 3600);
    let mut runs = all_runs_in(&place.questions()).unwrap();
    assert_eq!(runs.len(), 1);
    runs.remove(0)
}

fn form(title: Option<&str>) -> Value {
    let single = (Value::from("single"), Value::Bool(true));
    let title = title.map(|title| (Value::from("title"), Value::from(title)));
    Value::Dict([single].into_iter().chain(title).collect())
}

fn asks(path: &str, form: Value) -> Dict {
    let mut question = dict(&[("path", path), ("asked_at", "now")]);
    question.insert(Value::from("form"), form);
    question
}

fn text_in(data: &Dict, key: &str) -> String {
    let text = data.get(&Value::from(key)).and_then(Value::as_str);
    text.unwrap_or_default().to_string()
}

#[test]
fn a_run_that_can_go_on_stays_and_its_countdown_stands() {
    let (place, questions) = made();
    let run = paused(&place);
    assert!(run.is_paused && !run.is_there());
    let answered: Vec<bool> = run.questions.iter().map(|it| it.is_answered()).collect();
    assert_eq!(answered, [false, true]);
    let left = run.questions[0].remaining();
    assert_eq!(left, Some((Duration::from_secs(5), true)));
    // Whoever only knows of runs that are there leaves it alone.
    assert!(waiting_runs_in(&questions).unwrap().is_empty());
    assert!(look_at_runs_in(&questions).unwrap().is_empty());
    assert!(run.folder.exists());
    std::fs::remove_file(run.folder.join("state.json")).unwrap();
    assert!(waiting_runs_in(&questions).unwrap().is_empty());
    assert!(!run.folder.exists());
}

#[test]
fn an_answer_stays_beside_a_question_whose_run_is_not_there() {
    let (place, _) = made();
    let run = paused(&place);
    assert_eq!(look_at_all_runs_in(&place.questions()).unwrap(), [run]);
    let run = &all_runs_in(&place.questions()).unwrap()[0];
    let [go, b] = &run.questions[..] else {
        panic!("{:?}", run.questions)
    };
    let leave = |question| leave_answer(question, Value::from("yes"), "osi").unwrap();
    assert!(!go.is_answered());
    assert_eq!(leave(go), Outcome::Waits);
    assert_eq!(go.answered_from().as_deref(), Some("osi"));
    // Whoever was first counts.
    assert_eq!((leave(go), leave(b)), (Outcome::Another, Outcome::Another));
    std::fs::remove_dir_all(&go.folder).unwrap();
    assert_eq!(leave(go), Outcome::Gone);
}

/// The lock of a paused run in other hands, as long as the file is there.
fn lock_of(run: &WaitingRun) -> std::fs::File {
    let mut options = std::fs::File::options();
    let options = options.read(true).write(true).create(true).truncate(false);
    options.open(run.folder.join("lock")).unwrap()
}

#[test]
fn whoever_lists_the_runs_keeps_none_from_going_on() {
    for is_forgotten in [false, true] {
        let (place, _) = made();
        let before = paused(&place);
        // To see whether the run is there.
        let looks = lock_of(&before);
        assert!(electricity_platform::private_files::try_share_lock(&looks).unwrap());
        let looking = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            drop(looks);
        });
        if is_forgotten {
            forget(&before).unwrap();
            assert!(place.is_empty());
        } else {
            place.run().take_over(&before).unwrap();
            assert!(!before.folder.exists());
        }
        looking.join().unwrap();
    }
}

#[test]
#[cfg(unix)] // No folder in which a file is open gets another name elsewhere.
fn whoever_was_faster_has_the_folder() {
    let (place, questions) = made();
    let before = paused(&place);
    let held = lock_of(&before);
    assert!(electricity_platform::private_files::try_lock(&held).unwrap());
    let (from, to) = (before.folder.clone(), questions.join("run-7"));
    let faster = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(100));
        std::fs::rename(from, to).unwrap();
    });
    let since = Instant::now();
    let taken = place.run().take_over(&before);
    assert_eq!(taken, Err(goes_on_already()));
    // It doesn't wait for the whole second that somebody may look.
    assert!(since.elapsed() < Duration::from_millis(900));
    faster.join().unwrap();
    drop(held);
}

#[test]
fn a_paused_run_is_forgotten_unless_it_goes_on() {
    let (place, _) = made();
    let before = paused(&place);
    let mut run = place.run();
    run.take_over(&before).unwrap();
    let own = place.questions().join("run-1");
    let there = tree(&own);
    // As somebody has it who looked before.
    assert_eq!(forget(&before), Err(goes_on_already()));
    let now = WaitingRun {
        folder: own.clone(),
        ..before
    };
    assert_eq!(forget(&now), Err(goes_on_already()));
    assert_eq!(tree(&own), there);
    drop(run);

    forget(&paused(&place)).unwrap();
    assert!(place.is_empty());
}

#[test]
fn the_run_that_goes_on_has_the_folder_and_its_questions() {
    let (place, questions) = made();
    let before = paused(&place);
    let mut run = place.run();
    run.take_over(&before).unwrap();
    assert!(!before.folder.exists());
    // Nobody waits for an answer to them yet.
    assert!(look_at_runs_in(&questions).unwrap().is_empty());
    assert!(!run.has_answer("prime.b", &form(None)));
    assert!(goes_on_at(&mut run, "prime.b", None).is_empty());
    assert!(goes_on_at(&mut run, "prime.go", None).is_empty());
    assert!(run.has_answer("prime.b", &form(None)));
    assert!(!run.has_answer("prime.b", &form(Some("Another"))));
    assert!(!run.has_answer("prime.go", &form(None)));
    assert!(look_at_runs_in(&questions).unwrap().is_empty());

    let again = run.ask(asks("prime.go", form(None))).unwrap();
    let there = place.waiting();
    assert_eq!(there.folder, questions.join("run-1"));
    assert_eq!(there.questions.len(), 1);
    assert_eq!(text_in(&there.data, "run_id"), "run-1");
    assert_eq!(text_in(&there.data, "continues"), "dead");
    assert_eq!(went_on_in(&questions, "dead"), Some(there.data));
    assert_eq!(went_on_in(&questions, "run-1"), None);
    assert_eq!(again.id, "run-1/1");
    assert_eq!(text_in(&again.data, "asked_at"), "then");
    assert_eq!(again.remaining, Some(Duration::from_secs(5)));
    // Its number is one that no question has had.
    let new = run.ask(asks("prime.new", form(None))).unwrap();
    assert_eq!(new.id, "run-1/4");
    let other = run.ask(asks("prime.b", form(Some("Another")))).unwrap();
    assert_eq!(text_in(&other.data, "asked_at"), "now");
    assert_eq!(text_in(&other.data, "filled_in"), "yes");
    assert_eq!(other.answer(), None);
}

/// The numbers of the questions that count for no step any more.
fn goes_on_at(run: &mut QuestionsOfRun, path: &str, asked: Option<&str>) -> Vec<String> {
    let gone = run.step_begins(path, true, asked);
    let name = |it: &std::path::Path| it.file_name().unwrap().to_string_lossy().into_owned();
    gone.iter().map(|it| name(&it.folder)).collect()
}

#[test]
fn a_step_that_begins_anew_has_no_answer_from_before() {
    let (place, _) = made();
    let mut run = place.run();
    run.take_over(&paused(&place)).unwrap();
    // Not even if it had gone on, and what is around it makes another attempt.
    assert!(goes_on_at(&mut run, "prime.b", Some("dead/2")).is_empty());
    assert!(run.has_answer("prime.b", &form(None)));
    let gone = run.step_begins("prime.b", false, Some("dead/2"));
    assert!(gone.len() == 1 && gone[0].is_answered());
    assert!(!run.has_answer("prime.b", &form(None)));
    // Nor has one that says nothing of itself.
    for path in ["prime.b", "prime.go"] {
        let asked = run.ask(asks(path, form(None))).unwrap();
        assert!(asked.answer().is_none() && !asked.id.ends_with("/1"));
        assert_eq!(text_in(&asked.data, "asked_at"), "now");
        assert!(!asked.data.contains_key(&Value::from("filled_in")));
    }
    drop(run);
    assert!(place.is_empty());
}

#[test]
fn of_two_questions_at_one_path_the_state_says_which_is_the_one_of_the_step() {
    for (asked, goes) in [
        (Some("dead/5"), vec!["2"]),
        (Some("dead/2"), vec!["5"]),
        (Some("run-0/2"), vec!["5"]),
        (Some("dead/7"), vec!["2", "5"]),
        (None, vec!["2", "5"]),
    ] {
        let (place, _) = made();
        let before = paused(&place);
        let other = std::fs::read_to_string(before.folder.join("2/question.json")).unwrap();
        let other = other.replace("dead/2", "dead/5");
        written(&before.folder, &[("5/question.json", &other)]);
        let mut run = place.run();
        run.take_over(&before).unwrap();
        assert_eq!(goes_on_at(&mut run, "prime.b", asked), goes);
        assert_eq!(run.has_answer("prime.b", &form(None)), goes == ["5"]);
    }
}

#[test]
fn what_is_left_of_half_a_question_goes_when_the_run_goes_on() {
    let answer = r#"{"v": 1, "answer": "typed", "from": "osi", "at": "now"}"#;
    for name in ["7", ".7"] {
        for files in [&[][..], &["answer.json"], &["answer.json", "refused.json"]] {
            let (place, questions) = made();
            let before = paused(&place);
            std::fs::create_dir(before.folder.join(name)).unwrap();
            for file in files {
                written(&before.folder, &[(&format!("{name}/{file}"), answer)]);
            }
            let mut run = place.run();
            run.take_over(&before).unwrap();
            let is_there = |name: &str| questions.join("run-1").join(name).exists();
            assert!(!is_there("7") && !is_there(".7"), "{name} {files:?}");
            // Its number isn't given again.
            let new = run.ask(asks("prime.new", form(None))).unwrap();
            assert_eq!(new.id, "run-1/8");
            drop((new, run));
            assert!(place.is_empty());
        }
    }
}

#[test]
fn a_question_goes_that_was_answered_from_elsewhere() {
    let (place, questions) = made();
    let mut run = place.run();
    run.take_over(&paused(&place)).unwrap();
    goes_on_at(&mut run, "prime.go", None);
    run.needs_no_person("prime.go");
    run.needs_no_person("prime.b"); // Whose step hasn't begun.
    let is_there = |number: &str| questions.join("run-1").join(number).exists();
    assert_eq!((is_there("1"), is_there("2")), (false, true));
}

/// The run *before* had died right after it had taken an answer to its first question.
fn has_taken(before: &WaitingRun, ended: bool, source: &str) {
    let answer = format!(r#"{{"v": 1, "answer": "go", "from": "{source}", "at": "later"}}"#);
    let completed_at = if ended { "\"now\"" } else { "null" };
    let state = format!(
        r#"{{"prime": {{"go": {{"meta": {{"completed_at": {completed_at}, "question": {{"id": "dead/1"}}}}}}}}}}"#
    );
    written(
        &before.folder,
        &[("1/answer.json", &answer), ("state.json", &state)],
    );
    std::fs::rename(before.folder.join("1"), before.folder.join(".1")).unwrap();
    std::fs::remove_dir_all(before.folder.join("2")).unwrap();
}

#[test]
fn a_run_that_dies_once_it_has_an_answer_does_not_ask_again() {
    for ended in [false, true] {
        let (place, questions) = made();
        let before = paused(&place);
        has_taken(&before, ended, "osi");
        // Nobody is asked, also if no other question is open, and the run can go on.
        let found = all_runs_in(&questions).unwrap().remove(0);
        assert!(found.is_paused && found.questions.is_empty());
        let state = std::fs::read_to_string(found.folder.join("state.json")).unwrap();
        let state = electricity_json::loads(&state).unwrap();
        let as_text = |state: &Value| {
            electricity_json::dumps(state, electricity_json::WriteMode::COMPACT).ok()
        };
        let kept = KeptState::new(move || state.clone(), as_text, |_| {});
        let mut run = place.run().with_state(Some(Rc::new(kept)));
        run.take_over(&found).unwrap();
        assert!(goes_on_at(&mut run, "prime.go", Some("dead/1")).is_empty());
        // If its step has ended, nobody needs the answer any more, and nobody sees it.
        assert_eq!(run.has_answer("prime.go", &form(None)), !ended);
        let own = questions.join("run-1");
        assert_eq!(own.join("1").exists(), !ended);
        assert!(!own.join(".1").exists());
        if !ended {
            let mut again = run.ask(asks("prime.go", form(None))).unwrap();
            assert_eq!(again.id, "run-1/1");
            assert_eq!(text_in(&again.data, "asked_at"), "then");
            let sent = again.answer().unwrap();
            assert_eq!(
                (sent.given, sent.source.as_str()),
                (Value::from("go"), "osi")
            );
            again.take();
        }
        drop(run);
        assert!(place.is_empty());
    }
}

#[test]
fn a_question_that_nobody_waited_for_any_more_is_no_answer() {
    let (place, questions) = made();
    has_taken(&paused(&place), false, "run");
    assert!(all_runs_in(&questions).unwrap().is_empty());
    assert!(place.is_empty());
}

#[test]
fn of_many_that_go_on_with_a_run_one_does() {
    let (place, _) = made();
    let before = paused(&place);
    let start = Barrier::new(8);
    let ended = Barrier::new(8);
    let took: Vec<bool> = std::thread::scope(|scope| {
        let each = |number: usize| {
            let (before, start, ended, place) = (&before, &start, &ended, &place);
            scope.spawn(move || {
                let about = dict(&[]);
                let mut run =
                    QuestionsOfRun::new(format!("run-{number}"), about).within(place.questions());
                start.wait();
                let took = run.take_over(before).is_ok();
                ended.wait();
                took
            })
        };
        let runs: Vec<_> = (0..8).map(each).collect();
        runs.into_iter().map(|run| run.join().unwrap()).collect()
    });
    assert_eq!(took.iter().filter(|took| **took).count(), 1);
}

#[test]
fn a_run_that_died_while_it_took_the_folder_over_has_lost_nothing() {
    let (place, questions) = made();
    let before = paused(&place);
    // Its `run.json` was there already, and the folder didn't have its new name yet.
    let about = r#"{"v": 1, "run_id": "run-1", "continues": "dead"}"#;
    written(&before.folder, &[("run.json", about)]);
    assert_eq!(went_on_in(&questions, "dead"), None);
    let mut runs = all_runs_in(&questions).unwrap();
    let still = runs.remove(0);
    assert_eq!((still.is_paused, still.questions.len()), (true, 2));
    assert_eq!(text_in(&still.data, "run_id"), "dead");
    place.run().take_over(&still).unwrap();
}

#[test]
fn a_folder_that_cannot_be_taken_over_says_why() {
    let (place, questions) = made();
    let before = paused(&place);
    // Nothing can be put in the place of a folder.
    std::fs::rename(
        before.folder.join("lock"),
        before.folder.join("not-the-lock"),
    )
    .unwrap();
    std::fs::create_dir(before.folder.join("lock")).unwrap();
    let error = place.run().take_over(&before).unwrap_err().to_string();
    assert!(
        error.starts_with("The folder for questions can't be used: "),
        "{error}"
    );
    std::fs::remove_dir_all(questions.join("dead")).unwrap();
    let error = place.run().take_over(&before).unwrap_err().to_string();
    assert_eq!(error, "Somebody else goes on with this run already.");
}

#[test]
fn a_run_of_a_step_ends_with_the_one_around_it() {
    let (place, questions) = made();
    let run = paused(&place);
    let about = r#"{"v": 1, "run_id": "dead", "within": "outer"}"#;
    written(&run.folder, &[("run.json", about)]);
    assert!(all_runs_in(&questions).unwrap().is_empty());
    assert!(place.is_empty());
}
