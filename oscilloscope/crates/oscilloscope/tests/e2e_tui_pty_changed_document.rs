//! PTY tests for issue #1225: a run has the steps of the text that ran,
//! whatever has become of its document. Gated like the other engine PTY
//! suites: `OSI_E2E_COF=1`/`OSI_E2E_ELECTRICITY=1`.

mod support;

use std::ffi::OsStr;
use std::fs::File;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

use support::{
    AutoKill, DrainedPty, ELECTRICITY_CONFIG, TestHome, assert_no_leftover_process,
    e2e_electricity_enabled, e2e_enabled, open_pty, resize_pty, send_bytes, spawn_osi_on_pty,
    wait_for_screen, wait_for_step_start, wait_with_timeout, write_doc,
};

const LONG: Duration = Duration::from_secs(30);

/// `hold` lasts until the run is ended.
const HOLD: &str = "  - name: hold
    type: tool
    provider: shell
    params: {command: sleep, args: [\"60\"], allowed_commands: [sleep]}
";

fn echo(name: &str) -> String {
    format!("  - {{name: {name}, type: tool, provider: shell, params: {{command: echo}}}}\n")
}

fn before() -> String {
    format!("effects:\n{}{HOLD}{}", echo("extracted"), echo("published"))
}

fn after() -> String {
    format!("effects:\n{}{HOLD}{}", echo("source"), echo("whole"))
}

const RELEASE_CHANGED: &str = "release.yml has changed since this run began";

/// Ends its process group's leader with a SIGTERM: the engine ends its own
/// `sleep` step as it exits.
fn end(run: AutoKill) {
    let run = run.into_inner();
    unsafe {
        libc::kill(run.id() as i32, libc::SIGTERM);
    }
    wait_with_timeout(run, LONG);
}

/// A run without osi, as far as its step `held`.
fn start_engine(
    engine: &str,
    work: &Path,
    doc: &Path,
    run_dir: &Path,
    home: &TestHome,
    held: &str,
) -> AutoKill {
    let config = write_doc(work, "config.json", ELECTRICITY_CONFIG);
    let mut cmd = Command::new(engine);
    match engine {
        "cof" => cmd
            .args(["run", "--quiet"])
            .arg(doc)
            .arg("--config")
            .arg(&config),
        _ => cmd.arg(&config).arg(doc),
    };
    cmd.arg("--live-state")
        .arg(run_dir.join("state.live.json"))
        .arg("--out")
        .arg(run_dir.join("state.json"))
        .arg("--events")
        .arg(run_dir.join("events.jsonl"))
        .env("HOME", home.path())
        .current_dir(work)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    for key in [
        "OPENAI_API_KEY",
        "ANTHROPIC_API_KEY",
        "CYBERDINER_TOKEN",
        "CYBERDINER_EXPO_URL",
    ] {
        cmd.env_remove(key);
    }
    let run = AutoKill::new(cmd.spawn().expect("spawn the engine"));
    wait_for_step_start(&run_dir.join("events.jsonl"), held, LONG);
    run
}

struct Screen {
    master: File,
    captured: DrainedPty,
    osi: AutoKill,
}

impl Screen {
    fn open(home: &TestHome, args: &[&OsStr]) -> Screen {
        let (master, slave_path) = open_pty();
        resize_pty(&slave_path, 160, 45);
        let captured = support::drain_continuously(master.try_clone().expect("dup the pty master"));
        let osi = AutoKill::new(spawn_osi_on_pty(home, &slave_path, args));
        let screen = Screen {
            master,
            captured,
            osi,
        };
        // What is typed before it is up is dropped.
        screen.wait(|s| s.contains("FLOW"));
        screen
    }

    fn watch(home: &TestHome, run_dir: &Path, doc: &Path) -> Screen {
        let args = [
            OsStr::new("watch"),
            run_dir.as_os_str(),
            OsStr::new("--plan"),
            doc.as_os_str(),
        ];
        Screen::open(home, &args)
    }

    #[track_caller]
    fn wait(&self, is_there: impl Fn(&str) -> bool) -> String {
        wait_for_screen(&self.captured, LONG, is_there)
    }

    /// The screen of *key*, whose header has *title*, once it has all of *texts*.
    #[track_caller]
    fn show(&mut self, key: &[u8], title: &str, texts: &[&str]) -> String {
        send_bytes(&mut self.master, key);
        self.wait(|s| {
            let header = s.lines().next().unwrap_or_default();
            header.contains(title) && texts.iter().all(|text| s.contains(text))
        })
    }

    /// *code* is the run's own, or 0 while it goes on.
    #[track_caller]
    fn quit(mut self, code: i32) {
        send_bytes(&mut self.master, b"q");
        let status = wait_with_timeout(self.osi.into_inner(), LONG);
        assert_eq!(status.code(), Some(code), "{status:?}");
    }
}

#[track_caller]
fn has_none_of(screen: &str, steps: &[&str]) {
    for step in steps {
        assert!(
            !screen.contains(step),
            "`{step}` isn't this run's; screen:\n{screen}"
        );
    }
}

/// Every screen has the steps that ran, and none of the new ones, with the
/// sentence on its status line; and the run's own pane has it.
#[track_caller]
fn shows_only_what_ran(screen: &mut Screen) {
    let ran = ["extracted", RELEASE_CHANGED];
    // The new text's, and what the old one had still to come, which nobody
    // knows any more.
    let others = ["source", "whole", "published"];
    for (key, title) in [(b"2", "FLOW"), (b"3", "STORE"), (b"0", "TAPE")] {
        has_none_of(&screen.show(key, title, &ran), &others);
    }
    screen.show(b"g", "TAPE", &["Run Started · Selected", "Note"]);
}

fn a_changed_documents_run_has_its_own_steps(engine: &str) {
    let home = TestHome::new();
    let work = tempfile::tempdir().unwrap();
    let run_dir = tempfile::tempdir().unwrap();
    let doc = write_doc(work.path(), "release.yml", &before());
    let run = start_engine(
        engine,
        work.path(),
        &doc,
        run_dir.path(),
        &home,
        "prime.hold",
    );

    // The same text: the step to come is there, and nothing is said.
    let mut same = Screen::watch(&home, run_dir.path(), &doc);
    let flow = same.show(b"2", "FLOW", &["● hold", "· published"]);
    has_none_of(&flow, &["has changed"]);
    same.quit(0);

    write_doc(work.path(), "release.yml", &after());
    let mut live = Screen::watch(&home, run_dir.path(), &doc);
    shows_only_what_ran(&mut live);
    end(run);
    live.wait(|s| !s.contains("Running"));
    shows_only_what_ran(&mut live);
    live.quit(143);

    let mut ended = Screen::watch(&home, run_dir.path(), &doc);
    shows_only_what_ran(&mut ended);
    ended.quit(143);
    assert_no_leftover_process(work.path());
}

/// osi has the text of a run that it starts, also when somebody looks at the
/// run later.
fn a_run_that_osi_started_keeps_its_steps(engine: &str) {
    let home = TestHome::new();
    let work = tempfile::tempdir().unwrap();
    let out = tempfile::tempdir().unwrap();
    let doc = write_doc(work.path(), "release.yml", &before());
    let config = write_doc(work.path(), "config.json", ELECTRICITY_CONFIG);
    let args = [
        doc.as_os_str(),
        config.as_os_str(),
        OsStr::new("--engine"),
        OsStr::new(engine),
        OsStr::new("--out-dir"),
        out.path().as_os_str(),
    ];
    let mut own = Screen::open(&home, &args);
    let flow = own.show(b"2", "FLOW", &["● hold", "· published"]);
    has_none_of(&flow, &["has changed"]);
    write_doc(work.path(), "release.yml", &after());
    let flow = own.wait(|s| s.contains(RELEASE_CHANGED));
    assert!(flow.contains("· published"), "screen:\n{flow}");
    has_none_of(&flow, &["source", "whole"]);
    own.show(b"0", "TAPE", &["published"]);
    own.show(b"g", "TAPE", &["Run Started · Selected", "Note"]);

    let mut later = Screen::watch(&home, out.path(), &doc);
    let steps = ["● hold", "· published", RELEASE_CHANGED];
    has_none_of(&later.show(b"2", "FLOW", &steps), &["source", "whole"]);
    later.quit(0);

    // Ctrl-C, twice: the second doesn't wait.
    send_bytes(&mut own.master, b"\x03");
    wait_with_timeout(own.osi.into_inner(), LONG);
    assert_no_leftover_process(work.path());
}

fn a_changed_used_document_is_left_out_by_itself(engine: &str) {
    let home = TestHome::new();
    let work = tempfile::tempdir().unwrap();
    let run_dir = tempfile::tempdir().unwrap();
    write_doc(work.path(), "part.yml", &before());
    let release = "  - {name: part, type: use, path: part.yml}\n";
    let release = format!("effects:\n{}{release}{}", echo("first"), echo("last"));
    let doc = write_doc(work.path(), "release.yml", &release);
    let held = "prime.part.hold";
    let run = start_engine(engine, work.path(), &doc, run_dir.path(), &home, held);

    let mut same = Screen::watch(&home, run_dir.path(), &doc);
    let flow = same.show(b"2", "FLOW", &["hold", "published", "last"]);
    has_none_of(&flow, &["changed since"]);
    same.quit(0);

    write_doc(work.path(), "part.yml", &after());
    let mut changed = Screen::watch(&home, run_dir.path(), &doc);
    let sentence = "part.yml has changed since this run began";
    let flow = changed.show(b"2", "FLOW", &["hold", "last", sentence]);
    has_none_of(&flow, &["source", "whole", "published"]);
    changed.quit(0);
    end(run);
    assert_no_leftover_process(work.path());
}

/// A `use` with outputs has none of its steps in the state once it has ended, so
/// the state doesn't say any more which text the `use` in it ran.
fn a_changed_document_stays_out_after_the_use_around_it(engine: &str) {
    let home = TestHome::new();
    let work = tempfile::tempdir().unwrap();
    let run_dir = tempfile::tempdir().unwrap();
    let go = work.path().join("go");
    // It gives up by itself after half a minute.
    let gate = format!(
        "  - name: gate
    type: tool
    provider: shell
    params:
      command: sh
      args: [\"-c\", \"i=0; while [ ! -e '{}' ] && [ $i -lt 300 ]; do i=$((i+1)); sleep 0.1; done\"]
      allowed_commands: [sh]
",
        go.display()
    );
    let inner = format!("effects:\n{}{gate}", echo("extracted"));
    write_doc(work.path(), "inner.yml", &inner);
    let outer = "effects:\n  - {name: inner, type: use, path: inner.yml}\n";
    write_doc(work.path(), "outer.yml", outer);
    let outer = "  - name: outer
    type: use
    path: outer.yml
    outputs: {text: prime.inner.extracted.value}
";
    let doc = write_doc(
        work.path(),
        "release.yml",
        &format!("effects:\n{outer}{HOLD}"),
    );
    let held = "prime.outer.inner.gate";
    let run = start_engine(engine, work.path(), &doc, run_dir.path(), &home, held);

    write_doc(work.path(), "inner.yml", &after());
    let sentence = "inner.yml has changed since this run began";
    let mut changed = Screen::watch(&home, run_dir.path(), &doc);
    let flow = changed.show(b"2", "FLOW", &["● gate", sentence]);
    has_none_of(&flow, &["source", "whole"]);

    std::fs::write(&go, "").unwrap();
    changed.wait(|s| s.contains("● hold"));
    // The state has lost the step by now, or does so with its next writing.
    let has_lost_it = || {
        let state = std::fs::read(run_dir.path().join("state.live.json")).ok()?;
        let state: serde_json::Value = serde_json::from_slice(&state).ok()?;
        let outer = state.pointer("/prime/outer")?;
        Some(outer.get("inner").is_none())
    };
    let deadline = std::time::Instant::now() + LONG;
    while has_lost_it() != Some(true) {
        let is_late = std::time::Instant::now() > deadline;
        assert!(!is_late, "the state never lost the steps of `outer`");
        std::thread::sleep(Duration::from_millis(50));
    }
    // osi looks at the documents every two seconds.
    std::thread::sleep(Duration::from_secs(5));
    for (key, title) in [(b"0", "TAPE"), (b"3", "STORE"), (b"2", "FLOW")] {
        let screen = changed.show(key, title, &["hold", sentence]);
        has_none_of(&screen, &["source", "whole"]);
    }
    changed.quit(0);
    end(run);
    assert_no_leftover_process(work.path());
}

#[test]
fn a_changed_document_stays_out_after_the_use_around_it_on_cof() {
    if e2e_enabled() {
        a_changed_document_stays_out_after_the_use_around_it("cof");
    }
}

#[test]
fn a_changed_document_stays_out_after_the_use_around_it_on_electricity() {
    if e2e_electricity_enabled() {
        a_changed_document_stays_out_after_the_use_around_it("electricity");
    }
}

/// `then` and `else` have a step of one name, with a document each.
fn the_side_that_didnt_run_hasnt_changed(engine: &str) {
    let home = TestHome::new();
    let work = tempfile::tempdir().unwrap();
    let run_dir = tempfile::tempdir().unwrap();
    write_doc(work.path(), "quick.yml", &before());
    write_doc(work.path(), "full.yml", &after());
    let release = "effects:
  - type: if
    name: route
    if: {mode: cel, expr: \"1 == 1\"}
    then: [{name: build, type: use, path: quick.yml}]
    else: [{name: build, type: use, path: full.yml}]
";
    let doc = write_doc(work.path(), "release.yml", release);
    let held = "prime.route.build.hold";
    let run = start_engine(engine, work.path(), &doc, run_dir.path(), &home, held);

    let mut same = Screen::watch(&home, run_dir.path(), &doc);
    let flow = same.show(b"2", "FLOW", &["● hold", "published"]);
    has_none_of(&flow, &["changed since"]);
    same.quit(0);

    write_doc(work.path(), "quick.yml", &after());
    let mut changed = Screen::watch(&home, run_dir.path(), &doc);
    let sentence = "quick.yml has changed since this run began";
    let flow = changed.show(b"2", "FLOW", &["● hold", sentence]);
    has_none_of(&flow, &["published"]);
    changed.quit(0);
    end(run);
    assert_no_leftover_process(work.path());
}

#[test]
fn the_side_that_didnt_run_hasnt_changed_on_cof() {
    if e2e_enabled() {
        the_side_that_didnt_run_hasnt_changed("cof");
    }
}

#[test]
fn the_side_that_didnt_run_hasnt_changed_on_electricity() {
    if e2e_electricity_enabled() {
        the_side_that_didnt_run_hasnt_changed("electricity");
    }
}

#[test]
fn a_changed_documents_run_has_its_own_steps_on_cof() {
    if e2e_enabled() {
        a_changed_documents_run_has_its_own_steps("cof");
    }
}

#[test]
fn a_changed_documents_run_has_its_own_steps_on_electricity() {
    if e2e_electricity_enabled() {
        a_changed_documents_run_has_its_own_steps("electricity");
    }
}

#[test]
fn a_run_that_osi_started_keeps_its_steps_on_cof() {
    if e2e_enabled() {
        a_run_that_osi_started_keeps_its_steps("cof");
    }
}

#[test]
fn a_run_that_osi_started_keeps_its_steps_on_electricity() {
    if e2e_electricity_enabled() {
        a_run_that_osi_started_keeps_its_steps("electricity");
    }
}

#[test]
fn a_changed_used_document_is_left_out_by_itself_on_cof() {
    if e2e_enabled() {
        a_changed_used_document_is_left_out_by_itself("cof");
    }
}

#[test]
fn a_changed_used_document_is_left_out_by_itself_on_electricity() {
    if e2e_electricity_enabled() {
        a_changed_used_document_is_left_out_by_itself("electricity");
    }
}
