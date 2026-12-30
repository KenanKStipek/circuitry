//! `osi` while runs wait for a person. Most of it needs no engine: the
//! folder of questions is all that these runs write, and the test holds
//! their locks. One test is on both engines, gated as in
//! `e2e_tui_pty.rs`.

mod support;

use std::path::Path;
use std::time::{Duration, Instant};

use electricity_ask::folder::{
    OpenQuestion, Outcome, QuestionsOfRun, Sent, look_at_runs_in, send, timestamp,
};
use electricity_value::{Dict, Value};
use support::{
    AutoKill, DrainedPty, TestHome, drain_continuously, e2e_electricity_enabled, e2e_enabled,
    open_pty, osi_command, send_bytes, spawn_osi_in_its_terminal, spawn_osi_on_pty,
    spawn_osi_on_pty_with_env, wait_for_screen_text_gone, wait_for_screen_texts, wait_with_timeout,
    write_doc,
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
    // Somebody else is faster.
    let runs = look_at_runs_in(&home.path().join("questions")).unwrap();
    let mut second = second;
    second.send(Value::from("me"), "terminal").unwrap();
    std::thread::sleep(Duration::from_millis(400));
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

#[test]
fn ctrl_g_gives_the_terminal_to_an_editor_and_takes_it_back() {
    let home = TestHome::new();
    let _asks = ask_for_lines(&home);
    let editor = write_doc(home.path(), "an editor", EDITOR);
    std::fs::set_permissions(&editor, std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
    let editor = format!("'{}' --wait", editor.display());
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
        send_bytes(&mut master, b"\x03");
        wait_for(&captured, &["interrupted"]);
        send_bytes(&mut master, format!("{line}\rend\r").as_bytes());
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
    send_bytes(&mut master, b"g");
    wait_for(&captured, &["Tape ·", "Waited", "for you"]);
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
