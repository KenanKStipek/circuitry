//! `osi` while runs wait for a person. Most of it needs no engine: the
//! folder of questions is all that these runs write, and the test holds
//! their locks. One test is on both engines, gated as in
//! `e2e_tui_pty.rs`.

mod support;

use std::path::Path;
use std::time::{Duration, Instant};

use electricity_ask::folder::{
    OpenQuestion, Outcome, QuestionsOfRun, Sent, goes_on_already, look_at_all_runs_in,
    look_at_runs_in, send, timestamp,
};
use electricity_value::{Dict, Value};
use support::{
    AutoKill, DrainedPty, TestHome, drain_continuously, e2e_electricity_enabled, e2e_enabled,
    open_pty, osi_command, resize_pty, send_bytes, spawn_engine_in_its_terminal,
    spawn_osi_in_its_terminal, spawn_osi_on_pty, spawn_osi_on_pty_with_env,
    wait_for_screen_text_gone, wait_for_screen_texts, wait_with_timeout, write_doc,
};

const WAIT: Duration = Duration::from_secs(30);

fn dict(entries: &[(&str, &str)]) -> Dict {
    let entries = entries.iter();
    Dict::from_iter(entries.map(|(key, value)| (Value::from(*key), Value::from(*value))))
}

/// A run that asks, as long as what this gives back is kept.
fn ask(home: &TestHome, run_id: &str, question: &str) -> (OpenQuestion, QuestionsOfRun) {
    ask_with_files(home, run_id, question, &dict(&[]))
}

/// The same for a run that was told in its *arguments* to write its events and its state.
fn ask_with_files(
    home: &TestHome,
    run_id: &str,
    question: &str,
    arguments: &Dict,
) -> (OpenQuestion, QuestionsOfRun) {
    let mut run = run_of(home, run_id, arguments);
    let form = serde_json::json!({"fields": [{"question": question}]});
    (ask_form(&mut run, "prime.ship.go", &form), run)
}

fn run_of(home: &TestHome, run_id: &str, arguments: &Dict) -> QuestionsOfRun {
    let mut about = dict(&[("document", "ship.yml"), ("cwd", "work")]);
    about.insert(Value::from("arguments"), Value::Dict(arguments.clone()));
    QuestionsOfRun::new(run_id, about).within(home.path().join("questions"))
}

/// The step at *path* asks with *form*.
fn ask_form(run: &mut QuestionsOfRun, path: &str, form: &serde_json::Value) -> OpenQuestion {
    let mut asked = dict(&[("path", path)]);
    let now = timestamp(chrono::Utc::now());
    asked.insert(Value::from("asked_at"), Value::from(now.as_str()));
    let form = electricity_json::loads(&form.to_string()).unwrap();
    asked.insert(Value::from("form"), form);
    run.ask(asked).unwrap()
}

/// A run that asks for a text of several lines.
fn ask_for_lines(home: &TestHome) -> (OpenQuestion, QuestionsOfRun) {
    let mut run = run_of(home, "ed170000-run", &dict(&[]));
    let field = serde_json::json!({"name": "value", "question": "What next?", "lines": 4});
    let form = serde_json::json!({"single": true, "fields": [field]});
    (ask_form(&mut run, "prime.ship.go", &form), run)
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

/// Somebody opens a run that already only waits: its last step before the question is long over.
#[test]
fn enter_on_runs_opens_a_run_that_only_waits_on_its_question() {
    let home = TestHome::new();
    let run_dir = tempfile::tempdir().unwrap();
    let run_id = "5ee00000-run";
    let begun = timestamp(chrono::Utc::now());
    let events = run_dir.path().join("events.jsonl");
    let live_state = run_dir.path().join("state.live.json");
    let line = |event: serde_json::Value| {
        let mut line = event;
        line["v"] = 1.into();
        line["ts"] = begun.as_str().into();
        format!("{line}\n")
    };
    let step = "prime.ship.go";
    let pid = std::process::id();
    let lines = [
        serde_json::json!({"ev": "run_start", "run_id": run_id, "engine": "cof", "pid": pid}),
        serde_json::json!({"ev": "start", "id": 1, "path": "prime.draft"}),
        serde_json::json!({"ev": "end", "id": 1, "path": "prime.draft", "ok": true, "ms": 1}),
        serde_json::json!({"ev": "start", "id": 2, "path": "prime.ship"}),
        serde_json::json!({"ev": "start", "id": 3, "path": step}),
        serde_json::json!({"ev": "ask", "id": 3, "path": step}),
    ];
    std::fs::write(&events, lines.map(line).concat()).unwrap();
    let meta = |end: Option<&str>| serde_json::json!({"created_at": begun, "completed_at": end, "provider": "shell"});
    let mut asking = meta(None);
    asking["provider"] = "ask".into();
    asking["params_rendered"] = serde_json::json!({"question": "Publish this?"});
    asking["question"] = serde_json::json!({"id": format!("{run_id}/1"), "asked_at": begun});
    let state = serde_json::json!({
        "runtime": {"last_run": {"run_id": run_id, "started_at": begun}},
        "prime": {"value": null, "meta": {"created_at": begun, "completed_at": null},
            "draft": {"value": "", "meta": meta(Some(&begun))},
            "ship": {"value": null, "meta": {"created_at": begun, "completed_at": null},
                "go": {"value": null, "meta": asking}}}
    });
    std::fs::write(&live_state, state.to_string()).unwrap();
    let arguments = dict(&[
        ("events", events.to_str().unwrap()),
        ("live_state", live_state.to_str().unwrap()),
    ]);
    let _question = ask_with_files(&home, run_id, "Publish this?", &arguments);

    let (mut master, slave) = open_pty();
    let captured = drain_continuously(master.try_clone().expect("dup the pty master"));
    let osi = AutoKill::new(spawn_osi_on_pty(&home, &slave, &[]));
    wait_for(&captured, &["? 1 Waits for You", "Publish this?"]);
    send_bytes(&mut master, b"\r");
    let pane = ["go · Selected", "Publish this?", "cof answer 5ee00000"];
    wait_for(&captured, &[&["FLOW"][..], &pane].concat());
    send_bytes(&mut master, b"0");
    wait_for(&captured, &[&["TAPE"][..], &pane].concat());
    send_bytes(&mut master, b"q");
    let status = wait_with_timeout(osi.into_inner(), WAIT);
    assert!(status.success(), "{status:?}");
}

/// The questions of a run that writes no files, one after the other, and what is typed for them.
#[test]
fn a_opens_the_form_of_the_selected_run_and_every_key_is_the_forms() {
    let home = TestHome::new();
    let run_id = "a5c00000-run";
    let (first, mut run) = ask(&home, run_id, "What next?");
    let form = serde_json::json!({"fields": [{"question": "Who?"}]});
    let second = ask_form(&mut run, "prime.ship.who", &form);

    let (mut master, slave) = open_pty();
    let captured = drain_continuously(master.try_clone().expect("dup the pty master"));
    let osi = AutoKill::new(spawn_osi_on_pty(&home, &slave, &[]));
    wait_for(&captured, &["What next?", "a Answer"]);
    send_bytes(&mut master, b"a");
    wait_for(&captured, &["go asks · 1 of 2", "ctrl+c Quit"]);
    // Keys of osi are text here, and a paste is one text.
    send_bytes(&mut master, b"q?T0 ");
    send_bytes(&mut master, b"\x1b[200~pasted\rtwo\x1b[201~");
    wait_for(&captured, &["q?T0 pasted two"]);
    send_bytes(&mut master, b"\x1b");
    wait_for_screen_text_gone(&captured, "go asks · 1 of 2", WAIT);
    // The next one, and then the first with what was typed.
    send_bytes(&mut master, b"a");
    wait_for(&captured, &["who asks · 2 of 2"]);
    send_bytes(&mut master, b"\x1b");
    wait_for_screen_text_gone(&captured, "who asks · 2 of 2", WAIT);
    send_bytes(&mut master, b"a");
    wait_for(&captured, &["go asks · 1 of 2", "q?T0 pasted two"]);
    send_bytes(&mut master, b"\r");
    let sent = wait_for_the_answer(&first);
    assert_eq!(sent.source, "osi");
    refuse(&first, &sent, "that is no plan");
    wait_for(&captured, &["that is no plan", "q?T0 pasted two"]);
    send_bytes(&mut master, b"\x15plan\r");
    let mut first = first;
    assert_eq!(answer_text(&wait_for_the_answer(&first)), "plan");
    first.take();
    wait_for(&captured, &["who asks · 2 of 2"]);
    // Somebody else is faster, and osi has seen whose answer waits before the run takes it: it
    // looks at the question again (every 30 ms) before it shows another key.
    let runs = look_at_runs_in(&home.path().join("questions")).unwrap();
    let mut second = second;
    second.send(Value::from("me"), "terminal").unwrap();
    send_bytes(&mut master, b"late\r");
    wait_for(&captured, &["hasn't looked at an earlier answer"]);
    std::thread::sleep(Duration::from_millis(100));
    send_bytes(&mut master, b"comer");
    wait_for(&captured, &["latecomer"]);
    second.take();
    wait_for(&captured, &["who was answered in the terminal"]);
    assert_eq!(runs.len(), 1);
    send_bytes(&mut master, b"q");
    let status = wait_with_timeout(osi.into_inner(), WAIT);
    assert!(status.success(), "{status:?}");
}

/// What osi has sent, as its run finds it.
#[track_caller]
fn wait_for_the_answer(question: &OpenQuestion) -> Sent {
    let deadline = Instant::now() + WAIT;
    loop {
        if let Some(sent) = question.answer() {
            return sent;
        }
        assert!(Instant::now() < deadline, "osi has sent no answer");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn refuse(question: &OpenQuestion, sent: &Sent, why: &str) {
    question.refuse(sent, vec![why.to_string()]).unwrap();
}

/// The only text in an answer.
fn answer_text(sent: &Sent) -> String {
    let given = &sent.given;
    let only = given.as_dict().and_then(|it| it.values().next());
    let text = only.unwrap_or(given).as_str();
    text.unwrap_or_default().to_string()
}

/// An editor that says how it was started, adds the lines that are typed until one is `end`, and
/// isn't ended by Ctrl-C.
const EDITOR: &str = "#!/bin/sh
trap 'echo interrupted' INT
echo \"the editor has $1\"
while :; do
  read -r line || continue
  test \"$line\" = end && exit
  echo \"$line\" >> \"$2\"
done
";

/// The command of [`EDITOR`].
fn editor_in(home: &TestHome) -> String {
    let editor = write_doc(home.path(), "an editor", EDITOR);
    let mode = std::os::unix::fs::PermissionsExt::from_mode(0o700);
    std::fs::set_permissions(&editor, mode).unwrap();
    format!("'{}' --wait", editor.display())
}

/// osi would wait for the editor for ever.
#[test]
fn a_signal_that_ends_osi_ends_the_editor_too() {
    let home = TestHome::new();
    let _asks = ask_for_lines(&home);
    let editor = editor_in(&home);
    let (mut master, slave) = open_pty();
    let captured = drain_continuously(master.try_clone().expect("dup the pty master"));
    let env = [("EDITOR", editor.as_ref()), ("VISUAL", "".as_ref())];
    let osi = spawn_osi_in_its_terminal(&home, &slave, &[], &env);
    let pid = osi.id() as libc::pid_t;
    let osi = AutoKill::new(osi);
    wait_for(&captured, &["What next?", "a Answer"]);
    send_bytes(&mut master, b"a\x07");
    wait_for(&captured, &["the editor has --wait"]);
    // SAFETY: it takes no pointer, and the program is this test's child.
    unsafe { libc::kill(pid, libc::SIGTERM) };
    let status = wait_with_timeout(osi.into_inner(), WAIT);
    assert_eq!(status.code(), Some(143), "{status:?}");
}

#[test]
fn ctrl_g_gives_the_terminal_to_an_editor_and_takes_it_back() {
    let home = TestHome::new();
    let _asks = ask_for_lines(&home);
    let editor = editor_in(&home);
    let (mut master, slave) = open_pty();
    let captured = drain_continuously(master.try_clone().expect("dup the pty master"));
    let env = [("EDITOR", editor.as_ref()), ("VISUAL", "".as_ref())];
    let osi = AutoKill::new(spawn_osi_in_its_terminal(&home, &slave, &[], &env));
    wait_for(&captured, &["What next?", "a Answer"]);
    send_bytes(&mut master, b"a");
    wait_for(&captured, &["go asks", "ctrl+g opens your editor"]);
    // Twice: nothing of the first time is in the way.
    for (line, text) in [("q?", "planq?"), ("Ta", "planq?Ta")] {
        send_bytes(
            &mut master,
            if line == "q?" { b"plan\x07" } else { b"\x07" },
        );
        wait_for(&captured, &["the editor has --wait"]);
        // Some shells say so only once they have read a line.
        send_bytes(&mut master, format!("\x03{line}\r").as_bytes());
        wait_for(&captured, &["interrupted"]);
        send_bytes(&mut master, b"end\r");
        wait_for(
            &captured,
            &[text, "Runs", "Totals", "a Answer", "ctrl+c Quit"],
        );
    }
    send_bytes(&mut master, b"\x1b");
    wait_for_screen_text_gone(&captured, "ctrl+c Quit", WAIT);
    send_bytes(&mut master, b"q");
    let status = wait_with_timeout(osi.into_inner(), WAIT);
    assert!(status.success(), "{status:?}");
}

/// Typed into a form that is never sent.
const UNSENT: &str = "unsent-73914";

/// No file in *folder* has what was typed.
#[track_caller]
fn assert_kept_nowhere(folder: &Path) {
    for entry in std::fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            assert_kept_nowhere(&path);
        } else {
            let bytes = std::fs::read(&path).unwrap();
            let has_it = String::from_utf8_lossy(&bytes).contains(UNSENT);
            assert!(!has_it, "{} has what was typed", path.display());
        }
    }
}

#[test]
fn ctrl_c_on_runs_leaves_osi_and_lets_the_countdown_go_on() {
    let home = TestHome::new();
    let (question, _run) = ask_for_lines(&home);
    question.write_clock(600_000, false).unwrap();
    let (mut master, slave) = open_pty();
    let captured = drain_continuously(master.try_clone().expect("dup the pty master"));
    let osi = AutoKill::new(spawn_osi_on_pty(&home, &slave, &[]));
    wait_for(&captured, &["What next?", "a Answer"]);
    send_bytes(&mut master, b"a");
    send_bytes(&mut master, UNSENT.as_bytes());
    wait_for(&captured, &[UNSENT, "ctrl+c Quit"]);
    assert!(question.is_held());
    send_bytes(&mut master, b"\x03");
    let status = wait_with_timeout(osi.into_inner(), WAIT);
    assert_eq!(status.code(), Some(130), "{status:?}");
    assert!(!question.is_held() && question.answer().is_none());
    assert_kept_nowhere(home.path());
}

#[test]
fn an_editor_that_is_not_there_is_said_in_the_form() {
    let home = TestHome::new();
    let _asks = ask_for_lines(&home);
    let (mut master, slave) = open_pty();
    let captured = drain_continuously(master.try_clone().expect("dup the pty master"));
    let env = [
        ("EDITOR", "no-such-editor".as_ref()),
        ("VISUAL", "".as_ref()),
    ];
    let osi = AutoKill::new(spawn_osi_on_pty_with_env(&home, &slave, &[], &env));
    wait_for(&captured, &["What next?", "a Answer"]);
    send_bytes(&mut master, b"aplan\x07");
    let said = "The editor 'no-such-editor' can't be opened";
    wait_for(&captured, &[said, "plan", "go asks"]);
    send_bytes(&mut master, b"\x03");
    let status = wait_with_timeout(osi.into_inner(), WAIT);
    assert_eq!(status.code(), Some(130), "{status:?}");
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

/// One branch asks and one works for two seconds. Then the run only waits, until it has
/// an answer from somewhere else.
const DOCUMENT: &str = "\
name: ship
effects:
  - type: dynamic
    name: both
    flow: tree
    effects:
      - type: tool
        name: work
        provider: shell
        params: {command: sleep, args: [\"2\"], allowed_commands: [sleep]}
      - {type: tool, name: go, provider: ask, params: {question: Publish this?, options: [now, later]}}
";

fn a_run_waits_until_it_has_an_answer(engine: &str) {
    let home = TestHome::new();
    let work = tempfile::tempdir().unwrap();
    let document = write_doc(work.path(), "ship.yml", DOCUMENT);
    let config = write_doc(work.path(), "config.json", "{}");
    let run_dir = work.path().join("run");
    let (mut master, slave) = open_pty();
    let captured = drain_continuously(master.try_clone().expect("dup the pty master"));
    let args = [
        document.as_os_str(),
        config.as_os_str(),
        "--engine".as_ref(),
        engine.as_ref(),
        "--out-dir".as_ref(),
        run_dir.as_os_str(),
    ];
    let osi = AutoKill::new(spawn_osi_on_pty(&home, &slave, &args));
    wait_for(&captured, &["● Running", "both › go asks", "Publish this?"]);
    wait_for(&captured, &["? Waits for You", "both › go asks"]);
    assert_eq!(bells(&captured), 1);

    std::thread::sleep(Duration::from_millis(1500));
    let waiting = look_at_runs_in(&home.path().join("questions")).unwrap();
    let [run] = waiting.as_slice() else {
        panic!("{} runs wait", waiting.len());
    };
    let answer = Value::from("now");
    let taken = send(run, &run.questions[0], answer, "cof answer", WAIT).unwrap();
    assert!(matches!(taken, Outcome::Taken));
    wait_for(&captured, &["✓ Ended"]);
    send_bytes(&mut master, b"0");
    wait_for(&captured, &["Tape ·", "Run · Ended", "Waited", "for you"]);
    send_bytes(&mut master, b"q");
    let status = wait_with_timeout(osi.into_inner(), WAIT);
    assert!(status.success(), "{status:?}");

    let records = oscilloscope_core::history::read_all_records(&home.path().join("history"));
    let [record] = records.as_slice() else {
        panic!("{} records", records.len());
    };
    let from_start_to_end =
        oscilloscope_core::observe::duration_seconds(&record.started_at, &record.ended_at);
    let waited = from_start_to_end.unwrap() - record.wall_s;
    assert!(
        waited > 1.4,
        "{waited} s of waiting aren't in the run's time"
    );
}

#[test]
fn a_run_waits_until_it_has_an_answer_on_cof() {
    if !e2e_enabled() {
        eprintln!("skipping: OSI_E2E_COF not set");
        return;
    }
    a_run_waits_until_it_has_an_answer("cof");
}

#[test]
fn a_run_waits_until_it_has_an_answer_on_electricity() {
    if !e2e_electricity_enabled() {
        eprintln!("skipping: OSI_E2E_ELECTRICITY not set");
        return;
    }
    a_run_waits_until_it_has_an_answer("electricity");
}

/// One field of every kind.
const EVERY_KIND: &str = "\
name: ship
effects:
  - type: tool
    name: go
    provider: ask
    params:
      title: Every kind
      fields:
        what: {options: [{value: publish, label: Publish It}, {value: stop}], other: true}
        text: {}
        lines: {lines: 3}
        whole: {type: integer, min: 1}
        number: {type: number}
        sure: {type: boolean}
        some: {type: array, options: [red, green, blue]}
        order: {type: array, options: [first, second, third], order: true}
        list: {type: array}
        date: {format: date}
        time: {format: time}
        moment: {format: date-time}
        file: {format: file}
        folder: {format: folder}
        none: {required: false}
";

/// For each field of [`EVERY_KIND`].
const TYPED: [(&str, &str); 15] = [
    ("\x1b[B\x1b[Blater\t", "later"),
    ("a \"text\"\t", "a \"text\""),
    ("one\ntwo\t", "two"),
    ("12\t", "12"),
    ("0.50\t", "0.50"),
    (" \t", "sure"),
    (" \x1b[C\x1b[C \t", "■ blue"),
    ("\x1b[B\x1b[B \x1b[1;3A\x1b[1;3A\x1b[B \t", "1. ■ third"),
    ("a\n22\t", "22"),
    ("2026-12-30\t", "2026-12-30"),
    ("14:30\t", "14:30"),
    ("2026-12-30 14:3", "2026-12-30 14:3"),
    ("1\r", "2026-12-30 14:31"),
    ("Cargo.toml\r", "Cargo.toml"),
    ("src\r", "src"),
];

/// What is typed, and what the form has after it.
type Typed = [(&'static str, &'static str)];

/// The answer to `go` of *document* as the state of the run has it, letter by letter, and
/// where it is from. It is typed in osi, or without it in the terminal of the run.
fn typed_answer(engine: &str, document: &str, typed: &Typed, in_osi: bool) -> (String, String) {
    let home = TestHome::new();
    let work = tempfile::tempdir().unwrap();
    let document = write_doc(work.path(), "ship.yml", document);
    let config = write_doc(work.path(), "config.json", "{}");
    let (mut master, slave) = open_pty();
    let captured = drain_continuously(master.try_clone().expect("dup the pty master"));
    let state = work.path().join("state.json");
    let program = if in_osi {
        let out_dir = work.path().as_os_str();
        let args = ["--engine".as_ref(), engine.as_ref(), "--out-dir".as_ref()];
        let args = [
            &[document.as_os_str(), config.as_os_str()],
            &args[..],
            &[out_dir],
        ]
        .concat();
        let osi = AutoKill::new(spawn_osi_on_pty(&home, &slave, &args));
        wait_for(&captured, &["? Waits for You", "a Answer"]);
        send_bytes(&mut master, b"a");
        osi
    } else {
        let options = ["--config".as_ref(), config.as_os_str(), "--out".as_ref()];
        let args = [
            &["run".as_ref(), document.as_os_str()],
            &options[..],
            &[state.as_os_str()],
        ]
        .concat();
        AutoKill::new(spawn_engine_in_its_terminal(engine, &home, &slave, &args))
    };
    wait_for(&captured, &["esc Later"]);
    for (keys, shown) in typed {
        send_bytes(&mut master, keys.as_bytes());
        wait_for(&captured, &[shown]);
    }
    send_bytes(&mut master, b"\r");
    if in_osi {
        wait_for(&captured, &["✓ Ended"]);
        // The run can have ended while the form still hands the answer over, and every key is
        // the form's until it is gone.
        wait_for_screen_text_gone(&captured, "esc Later", WAIT);
        send_bytes(&mut master, b"q");
    }
    let status = wait_with_timeout(program.into_inner(), WAIT);
    assert!(status.success(), "{status:?}");
    let state = electricity_json::loads(&std::fs::read_to_string(state).unwrap()).unwrap();
    let within = |node: &Value, key: &str| node.as_dict()?.get(&Value::from(key)).cloned();
    let steps = within(&state, "prime").unwrap();
    let step = within(&steps, "go").or_else(|| within(&within(&steps, "both")?, "go"));
    let step = step.unwrap();
    let asked = within(&within(&step, "meta").unwrap(), "question").unwrap();
    let from = within(&asked, "from").unwrap();
    let value = within(&step, "value").unwrap();
    let value = electricity_json::dumps(&value, electricity_json::WriteMode::COMPACT).unwrap();
    (value, from.as_str().unwrap().to_string())
}

fn an_answer_from_osi_is_that_of_the_terminal(engine: &str) {
    let one: &Typed = &[("\x1b[B", "❯ 2. later")];
    let every = r#"{"what": "later", "text": "a \"text\"", "lines": "one\ntwo", "whole": 12, "number": 0.5, "sure": true, "some": ["red", "blue"], "order": ["third", "first"], "list": ["a", "22"], "date": "2026-12-30", "time": "14:30", "moment": "2026-12-30T14:31", "file": "Cargo.toml", "folder": "src", "none": null}"#;
    for (document, typed, answer) in [(DOCUMENT, one, "\"later\""), (EVERY_KIND, &TYPED, every)] {
        let expected = |from: &str| (answer.to_string(), from.to_string());
        assert_eq!(
            typed_answer(engine, document, typed, false),
            expected("terminal")
        );
        assert_eq!(typed_answer(engine, document, typed, true), expected("osi"));
    }
}

#[test]
fn an_answer_from_osi_is_that_of_the_terminal_on_cof() {
    if !e2e_enabled() {
        eprintln!("skipping: OSI_E2E_COF not set");
        return;
    }
    an_answer_from_osi_is_that_of_the_terminal("cof");
}

#[test]
fn an_answer_from_osi_is_that_of_the_terminal_on_electricity() {
    if !e2e_electricity_enabled() {
        eprintln!("skipping: OSI_E2E_ELECTRICITY not set");
        return;
    }
    an_answer_from_osi_is_that_of_the_terminal("electricity");
}

/// A run that osi has started is stopped while somebody types.
fn ctrl_c_stops_the_run_and_closes_the_form(engine: &str) {
    let home = TestHome::new();
    let work = tempfile::tempdir().unwrap();
    let text = "effects: [{type: tool, name: go, provider: ask, params: {question: What next?}}]";
    let document = write_doc(work.path(), "ship.yml", text);
    let config = write_doc(work.path(), "config.json", "{}");
    let (mut master, slave) = open_pty();
    let captured = drain_continuously(master.try_clone().expect("dup the pty master"));
    let options = ["--engine".as_ref(), engine.as_ref(), "--out-dir".as_ref()];
    let args = [&[document.as_os_str(), config.as_os_str()], &options[..]].concat();
    let args = [&args[..], &[work.path().as_os_str()]].concat();
    let osi = AutoKill::new(spawn_osi_on_pty(&home, &slave, &args));
    wait_for(&captured, &["? Waits for You", "a Answer"]);
    send_bytes(&mut master, b"a");
    send_bytes(&mut master, UNSENT.as_bytes());
    wait_for(&captured, &[UNSENT, "ctrl+c Stop the Run"]);
    send_bytes(&mut master, b"\x03");
    wait_for_screen_text_gone(&captured, "ctrl+c Stop the Run", WAIT);
    let status = wait_with_timeout(osi.into_inner(), WAIT);
    assert_eq!(status.code(), Some(130), "{status:?}");
    assert_kept_nowhere(home.path());
    assert_kept_nowhere(work.path());
}

#[test]
fn ctrl_c_stops_the_run_and_closes_the_form_on_cof() {
    if !e2e_enabled() {
        eprintln!("skipping: OSI_E2E_COF not set");
        return;
    }
    ctrl_c_stops_the_run_and_closes_the_form("cof");
}

#[test]
fn ctrl_c_stops_the_run_and_closes_the_form_on_electricity() {
    if !e2e_electricity_enabled() {
        eprintln!("skipping: OSI_E2E_ELECTRICITY not set");
        return;
    }
    ctrl_c_stops_the_run_and_closes_the_form("electricity");
}

/// Leaves a run of `cof` behind that was killed while it asked *question*.
fn put_aside(home: &TestHome, run_id: &str, work: &Path, question: &str) {
    write_doc(work, "ship.yml", "effects: []");
    let mut about = dict(&[("document", "ship.yml"), ("engine", "cof")]);
    about.insert(Value::from("cwd"), Value::from(work.to_str().unwrap()));
    let arguments = dict(&[("orchestration", "ship.yml")]);
    about.insert(Value::from("arguments"), Value::Dict(arguments));
    let questions = home.path().join("questions");
    let mut run = QuestionsOfRun::new(run_id, about).within(questions.clone());
    let field = serde_json::json!({"name": "value", "question": question, "type": "string"});
    let form = serde_json::json!({"single": true, "fields": [field]});
    // Neither tidies up.
    std::mem::forget(ask_form(&mut run, "prime.ship.go", &form));
    std::mem::forget(run);
    std::fs::write(questions.join(run_id).join("state.json"), "{}").unwrap();
    // Nobody holds the lock of one that is gone.
    std::fs::remove_file(questions.join(run_id).join("lock")).unwrap();
}

#[test]
fn that_no_engine_is_installed_is_said_before_anybody_types() {
    let home = TestHome::new();
    let work = tempfile::tempdir().unwrap();
    put_aside(&home, "b0a70000-run", work.path(), "Ship it?");
    let (mut master, slave) = open_pty();
    let captured = drain_continuously(master.try_clone().expect("dup the pty master"));
    let nothing = work.path().join("bin");
    let path = [("PATH", nothing.as_os_str())];
    let osi = AutoKill::new(spawn_osi_on_pty_with_env(&home, &slave, &[], &path));
    wait_for(&captured, &["can't go on · ", "Ship it?"]);
    send_bytes(&mut master, b"a");
    wait_for(&captured, &["this run can't go on: cof isn't installed"]);
    // No form has it.
    send_bytes(&mut master, b"q");
    let status = wait_with_timeout(osi.into_inner(), WAIT);
    assert!(status.success(), "{status:?}");
}

/// The list says that it can't, and the line has the name of its file at every width, and the
/// command where that fits.
#[test]
fn why_a_run_cannot_go_on_fits_into_the_line() {
    let home = TestHome::new();
    let work = tempfile::tempdir().unwrap();
    put_aside(&home, "b0a70000-run", work.path(), "Ship it?");
    let about = home.path().join("questions/b0a70000-run/run.json");
    let text = std::fs::read_to_string(&about).unwrap();
    let other = text.replacen('{', "{\"document_hash\": \"another\",", 1);
    std::fs::write(&about, other).unwrap();
    let (mut master, slave) = open_pty();
    let captured = drain_continuously(master.try_clone().expect("dup the pty master"));
    let osi = AutoKill::new(spawn_osi_on_pty(&home, &slave, &[]));
    let reason = "can't go on: ship.yml has changed";
    let command = ". All the same: cof run --resume b0a70000 --force";
    let whole = format!("{reason}{command}");
    wait_for(&captured, &["can't go on · ", &whole]);
    send_bytes(&mut master, b"a");
    wait_for(&captured, &[&format!("this run {whole}")]);
    resize_pty(&slave, 80, 24);
    wait_for_screen_text_gone(&captured, "All the same", WAIT);
    wait_for(&captured, &[&format!("this run {reason}")]);
    send_bytes(&mut master, b"q");
    let status = wait_with_timeout(osi.into_inner(), WAIT);
    assert!(status.success(), "{status:?}");
}

/// An engine that writes its files as every engine does, and then finds that somebody else has
/// taken the paused run over: once there is a file `go` beside its `found`.
const LATE_ENGINE: &str = r#"#!/bin/sh
if [ "$1" != run ]; then echo "--events PATH --live-state PATH"; exit 0; fi
while [ $# -gt 0 ]; do
  case "$1" in --events) events=$2;; --live-state) state=$2;; esac
  shift
done
echo '{"v":1,"seq":0,"ts":"2026-12-30T10:00:00Z","ev":"run_start","run_id":"1a7e0000-run"}' > "$events"
echo '{"runtime":{"last_run":{"run_id":"1a7e0000-run"}}}' > "$state"
echo > "$HOME/found"
tries=0
until [ -e "$HOME/go" ] || [ $tries -ge 300 ]; do sleep 0.1; tries=$((tries + 1)); done
echo "$OSI_LATE_ENGINE_SAYS" >&2
exit 1
"#;

/// osi stays on Runs, with the run of whoever was faster.
#[test]
fn whoever_is_second_to_go_on_with_a_run_is_shown_the_run_of_the_first() {
    let home = TestHome::new();
    let work = tempfile::tempdir().unwrap();
    put_aside(&home, "b0a70000-run", work.path(), "Ship it?");
    let _other = ask(&home, "4ew00000-run", "Publish this?");
    let bin = work.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    // Another process writes it: a fork of another test can't hold it open then.
    let written = std::process::Command::new("/bin/sh")
        .args(["-c", "printf %s \"$1\" > \"$2\" && chmod 755 \"$2\"", "sh"])
        .args([LATE_ENGINE.as_ref(), bin.join("cof").as_os_str()])
        .status();
    assert!(written.unwrap().success());
    let paths = [bin, "/usr/bin".into(), "/bin".into()];
    let path = std::env::join_paths(paths).unwrap();
    let says = goes_on_already().to_string();
    let env = [
        ("PATH", path.as_os_str()),
        ("OSI_LATE_ENGINE_SAYS", says.as_ref()),
    ];

    let (mut master, slave) = open_pty();
    let captured = drain_continuously(master.try_clone().expect("dup the pty master"));
    let osi = AutoKill::new(spawn_osi_on_pty_with_env(&home, &slave, &[], &env));
    wait_for(&captured, &["paused, not running", "Publish this?"]);
    send_bytes(&mut master, b"\x1b[B");
    wait_for(&captured, &["x Forget"]);
    send_bytes(&mut master, b"a");
    wait_for(&captured, &["Your answer starts the run again"]);
    send_bytes(&mut master, b"yes");
    wait_for(&captured, &["yes"]);
    send_bytes(&mut master, b"\r");
    wait_for(&captured, &["starting the run again"]);
    let deadline = Instant::now() + WAIT;
    while !home.path().join("found").exists() {
        assert!(Instant::now() < deadline, "osi started no engine");
        std::thread::sleep(Duration::from_millis(20));
    }
    let runs = look_at_all_runs_in(&home.path().join("questions")).unwrap();
    let paused = runs.iter().find(|run| run.is_paused).unwrap();
    let mut first = run_of(&home, "0f1a5700-run", &dict(&[]));
    first.take_over(paused).unwrap();
    let form = serde_json::json!({"single": true, "fields": [
        {"name": "value", "question": "Tell the others?", "type": "string"}]});
    let _asked = ask_form(&mut first, "prime.ship.go", &form);
    std::fs::write(home.path().join("go"), "").unwrap();

    wait_for(&captured, &["the run didn't start", says.as_str()]);
    // It is the first in the list, and the cursor was on the second.
    send_bytes(&mut master, b"a");
    wait_for(&captured, &["❯ Tell the others?"]);
    send_bytes(&mut master, b"\x1b");
    wait_for_screen_text_gone(&captured, "❯ Tell the others?", WAIT);
    send_bytes(&mut master, b"q");
    let status = wait_with_timeout(osi.into_inner(), WAIT);
    assert!(status.success(), "{status:?}");
}

/// The engine of a run that osi has started goes while a question is open. The answer in another
/// osi starts it again, and what was done isn't done again.
fn an_answer_lets_a_run_go_on_whose_engine_has_gone(engine: &str, signal: i32) {
    let home = TestHome::new();
    let work = tempfile::tempdir().unwrap();
    let note = |name: &str, text: &str| {
        let command = format!("echo {text} >> '{}/steps.txt'", work.path().display());
        serde_json::json!({"name": name, "type": "tool", "provider": "shell",
            "params": {"command": "sh", "allowed_commands": ["sh"], "args": ["-c", command]}})
    };
    let go = serde_json::json!({"name": "go", "type": "tool", "provider": "ask",
        "params": {"question": "Ship it?", "options": ["now", "later"]}});
    let effects = [note("first", "one"), go, note("last", "{{prime.go.value}}")];
    let text = &serde_json::json!({ "effects": effects }).to_string();
    let document = write_doc(work.path(), "ship.yml", text);
    let config = write_doc(work.path(), "config.json", "{}");
    let out = work.path().join("out");
    let steps = || std::fs::read_to_string(work.path().join("steps.txt")).unwrap();

    let (mut master, slave) = open_pty();
    let captured = drain_continuously(master.try_clone().expect("dup the pty master"));
    let options = ["--engine".as_ref(), engine.as_ref(), "--out-dir".as_ref()];
    let args = [&[document.as_os_str(), config.as_os_str()], &options[..]].concat();
    let args = [&args[..], &[out.as_os_str()]].concat();
    let osi = AutoKill::new(spawn_osi_on_pty(&home, &slave, &args));
    wait_for(&captured, &["? Waits for You", "a Answer"]);
    let runs = look_at_runs_in(&home.path().join("questions")).unwrap();
    let pid = runs[0].data.get(&Value::from("pid")).unwrap();
    let pid: i32 = pid.as_int().unwrap().to_string().parse().unwrap();
    // SAFETY: it takes no pointer, and the engine is one that this test has started.
    assert_eq!(unsafe { libc::kill(pid, signal) }, 0);
    wait_for(&captured, &["? Paused, Not Running"]);
    send_bytes(&mut master, b"q");
    wait_with_timeout(osi.into_inner(), WAIT);
    assert_eq!(steps(), "one\n");

    let (mut master, slave) = open_pty();
    let captured = drain_continuously(master.try_clone().expect("dup the pty master"));
    let osi = AutoKill::new(spawn_osi_on_pty(&home, &slave, &[]));
    wait_for(&captured, &["1 Waits for You", "paused, not running"]);
    send_bytes(&mut master, b"a");
    wait_for(&captured, &["Your answer starts the run again"]);
    send_bytes(&mut master, b"2");
    send_bytes(&mut master, b"\r");
    wait_for(&captured, &["✓ Ended"]);
    send_bytes(&mut master, b"q");
    let status = wait_with_timeout(osi.into_inner(), WAIT);
    assert!(status.success(), "{status:?}");
    assert_eq!(steps(), "one\nlater\n");
    assert_eq!(names_in(&home.path().join("questions")), [""; 0]);
}

#[test]
fn an_answer_lets_a_run_go_on_whose_engine_has_gone_on_cof() {
    if !e2e_enabled() {
        eprintln!("skipping: OSI_E2E_COF not set");
        return;
    }
    an_answer_lets_a_run_go_on_whose_engine_has_gone("cof", libc::SIGKILL);
    an_answer_lets_a_run_go_on_whose_engine_has_gone("cof", libc::SIGTERM);
}

#[test]
fn an_answer_lets_a_run_go_on_whose_engine_has_gone_on_electricity() {
    if !e2e_electricity_enabled() {
        eprintln!("skipping: OSI_E2E_ELECTRICITY not set");
        return;
    }
    an_answer_lets_a_run_go_on_whose_engine_has_gone("electricity", libc::SIGKILL);
    an_answer_lets_a_run_go_on_whose_engine_has_gone("electricity", libc::SIGTERM);
}
