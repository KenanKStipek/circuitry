//! PTY tests for issue #933: `osi watch --plan` compiles the plan
//! with the watched run's own inputs, and a plan it can't compile is
//! said on the status line, never written to the terminal under the
//! TUI. A run that starts in the same directory gets its own plan.
//! Gated like the other engine PTY suites:
//! `OSI_E2E_COF=1`/`OSI_E2E_ELECTRICITY=1`.

mod support;

use std::ffi::OsStr;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use support::{
    AutoKill, ELECTRICITY_CONFIG, TestHome, assert_no_leftover_process, e2e_electricity_enabled,
    e2e_enabled, engine_pid_for_doc, open_pty, osi_command, resize_pty, send_bytes, show_the_tape,
    spawn_osi_on_pty, wait_for_registry_entries, wait_for_screen, wait_for_step_start,
    wait_with_timeout, write_doc,
};

/// A document with a required input: `hold` keeps the run going while
/// osi watches it, so `later` is still to come.
const DOC: &str = "\
interface:
  inputs:
    name: {type: string, required: true}
effects:
  - name: first
    type: tool
    provider: shell
    params: {command: echo, args: [\"hi\"]}
  - name: hold
    type: tool
    provider: shell
    params: {command: sleep, args: [\"60\"], allowed_commands: [sleep]}
  - name: later
    type: tool
    provider: shell
    params: {command: echo, args: [\"bye\"]}
";

/// A quick document with no inputs, for the run a broken plan watches.
const QUICK_DOC: &str = "\
effects:
  - name: only
    type: tool
    provider: shell
    params: {command: echo, args: [\"hi\"]}
";

/// A document osi can't compile against that run: its required input
/// is one the run never had.
const PLAN_NEEDING_AN_INPUT: &str = "\
interface:
  inputs:
    missing_input: {type: string, required: true}
effects:
  - name: only
    type: tool
    provider: shell
    params: {command: echo, args: [\"hi\"]}
";

/// A document that compiles, with a `use` child that doesn't (issue
/// #943): its one tool names no `provider`.
const PLAN_WITH_A_BROKEN_USE: &str = "\
effects:
  - name: only
    type: tool
    provider: shell
    params: {command: echo, args: [\"hi\"]}
  - name: part
    type: use
    path: broken.yml
";
const BROKEN_PART: &str = "effects:\n  - name: nameless_tool\n    type: tool\n";

fn spawn_engine(
    engine: &str,
    work: &Path,
    doc: &Path,
    input: &str,
    run_dir: &Path,
    home: &TestHome,
) -> Child {
    let config = write_doc(work, "config.json", ELECTRICITY_CONFIG);
    let mut cmd = if engine == "cof" {
        let mut cmd = Command::new("cof");
        cmd.arg("run")
            .arg(doc)
            .arg("--config")
            .arg(&config)
            .arg("--quiet");
        cmd
    } else {
        let mut cmd = Command::new("electricity");
        cmd.arg(&config).arg(doc);
        cmd
    };
    cmd.arg("-e")
        .arg(input)
        .arg("--live-state")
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
    cmd.spawn().expect("spawn the engine")
}

/// `osi watch --plan` starts while the run has written nothing yet, so
/// the run's inputs are only known once its first state lands: the
/// plan compiles then, and `later`, which hasn't started, is drawn as
/// waiting on the Tape and on the Flow.
fn later_step_waits(engine: &str) {
    let home = TestHome::new();
    let work = tempfile::tempdir().unwrap();
    let run_dir = tempfile::tempdir().unwrap();
    let doc = write_doc(work.path(), "do.yml", DOC);

    let (master, slave_path) = open_pty();
    resize_pty(&slave_path, 160, 45);
    let mut master = master;
    let captured_buf = support::drain_continuously(master.try_clone().expect("dup the pty master"));
    let osi = spawn_osi_on_pty(
        &home,
        &slave_path,
        &[
            OsStr::new("watch"),
            run_dir.path().as_os_str(),
            OsStr::new("--plan"),
            doc.as_os_str(),
        ],
    );
    let engine_child = spawn_engine(
        engine,
        work.path(),
        &doc,
        "name=World",
        run_dir.path(),
        &home,
    );

    show_the_tape(&mut master, &captured_buf);
    wait_for_screen(&captured_buf, Duration::from_secs(30), |s| {
        s.contains("TAPE")
            && s.lines().any(|l| l.contains("● hold"))
            && s.lines()
                .any(|l| l.contains("ahead") && l.contains("later"))
    });
    send_bytes(&mut master, b"2");
    let flow = wait_for_screen(&captured_buf, Duration::from_secs(20), |s| {
        s.contains("FLOW")
            && s.lines()
                .any(|l| l.contains("● hold") && l.contains("· later"))
    });
    assert!(
        !flow.contains("couldn't compile a plan"),
        "the run's own inputs compile the plan; screen:\n{flow}"
    );

    send_bytes(&mut master, b"q");
    let status = wait_with_timeout(osi, Duration::from_secs(20));
    assert!(status.success(), "osi watch should exit 0, got {status:?}");
    // A SIGTERM: the engine ends its own `sleep` step as it exits.
    unsafe {
        libc::kill(engine_child.id() as i32, libc::SIGTERM);
    }
    wait_with_timeout(engine_child, Duration::from_secs(20));
    assert_no_leftover_process(work.path());
}

#[test]
fn osi_watch_compiles_the_plan_with_the_runs_own_inputs() {
    if !e2e_enabled() {
        eprintln!("skipping: OSI_E2E_COF not set or cof not on PATH");
        return;
    }
    later_step_waits("cof");
}

#[test]
fn osi_watch_compiles_the_plan_with_the_runs_own_inputs_on_electricity() {
    if !e2e_electricity_enabled() {
        eprintln!("skipping: OSI_E2E_ELECTRICITY not set or electricity not on PATH");
        return;
    }
    later_step_waits("electricity");
}

/// A plan osi can't compile is said on the status line with its
/// `reason`; nothing of it reaches the terminal outside the TUI's own
/// frames, and the header row reads only the header.
fn plan_failure_is_said_on_the_status_line(engine: &str, plan_doc: &str, reason: &str) {
    let home = TestHome::new();
    let work = tempfile::tempdir().unwrap();
    let run_dir = tempfile::tempdir().unwrap();
    let doc = write_doc(work.path(), "quick.yml", QUICK_DOC);
    let plan = write_doc(work.path(), "plan.yml", plan_doc);
    write_doc(work.path(), "broken.yml", BROKEN_PART);
    let engine_status = wait_with_timeout(
        spawn_engine(
            engine,
            work.path(),
            &doc,
            "name=World",
            run_dir.path(),
            &home,
        ),
        Duration::from_secs(30),
    );
    assert!(engine_status.success(), "the engine should exit 0");
    // As of an engine that wrote no hash: with one, osi knows that this
    // plan isn't of the text that ran.
    for name in ["state.live.json", "state.json"] {
        let file = run_dir.path().join(name);
        let state = std::fs::read(&file).expect("a state of the run");
        let mut state: serde_json::Value = serde_json::from_slice(&state).unwrap();
        state["runtime"]["last_run"]["document_hash"] = serde_json::Value::Null;
        std::fs::write(&file, state.to_string()).unwrap();
    }

    let (master, slave_path) = open_pty();
    resize_pty(&slave_path, 160, 45);
    let mut master = master;
    let captured_buf = support::drain_continuously(master.try_clone().expect("dup the pty master"));
    let osi = spawn_osi_on_pty(
        &home,
        &slave_path,
        &[
            OsStr::new("watch"),
            run_dir.path().as_os_str(),
            OsStr::new("--plan"),
            plan.as_os_str(),
        ],
    );

    show_the_tape(&mut master, &captured_buf);
    let screen = wait_for_screen(&captured_buf, Duration::from_secs(30), |s| {
        let rows: Vec<&str> = s.lines().collect();
        rows.first().is_some_and(|r| r.contains("TAPE"))
            && rows
                .get(43)
                .is_some_and(|r| r.contains("couldn't compile a plan"))
    });
    let rows: Vec<&str> = screen.lines().collect();
    assert!(
        rows[43].contains(reason),
        "the status line says why: {:?}",
        rows[43]
    );
    let header = rows[0];
    assert!(
        !header.contains("couldn't")
            && !header.contains("observations")
            && !header.contains("osi:")
            && header.trim_end().ends_with(|c: char| c.is_ascii_digit()),
        "the header row reads only the header (ending on its clock): {header:?}"
    );
    let whole = captured_buf.lock().unwrap().clone();
    let first_frame = whole
        .windows(8)
        .position(|w| w == b"\x1b[?1049h")
        .expect("the TUI's own alternate screen");
    let before_tui = String::from_utf8_lossy(&whole[..first_frame]);
    assert!(
        !before_tui.contains("couldn't compile a plan"),
        "nothing about the plan is written outside the TUI: {before_tui:?}"
    );

    send_bytes(&mut master, b"q");
    let status = wait_with_timeout(osi, Duration::from_secs(20));
    assert!(status.success(), "osi watch should exit 0, got {status:?}");
    assert_no_leftover_process(work.path());
}

#[test]
fn a_plan_osi_watch_cant_compile_is_said_on_the_status_line() {
    if !e2e_enabled() {
        eprintln!("skipping: OSI_E2E_COF not set or cof not on PATH");
        return;
    }
    plan_failure_is_said_on_the_status_line("cof", PLAN_NEEDING_AN_INPUT, "missing_input");
}

#[test]
fn a_plan_osi_watch_cant_compile_is_said_on_the_status_line_on_electricity() {
    if !e2e_electricity_enabled() {
        eprintln!("skipping: OSI_E2E_ELECTRICITY not set or electricity not on PATH");
        return;
    }
    plan_failure_is_said_on_the_status_line("electricity", PLAN_NEEDING_AN_INPUT, "missing_input");
}

#[test]
fn a_use_child_osi_watch_cant_compile_is_said_on_the_status_line() {
    if !e2e_enabled() {
        eprintln!("skipping: OSI_E2E_COF not set or cof not on PATH");
        return;
    }
    plan_failure_is_said_on_the_status_line("cof", PLAN_WITH_A_BROKEN_USE, "for part (broken.yml:");
}

#[test]
fn a_use_child_osi_watch_cant_compile_is_said_on_the_status_line_on_electricity() {
    if !e2e_electricity_enabled() {
        eprintln!("skipping: OSI_E2E_ELECTRICITY not set or electricity not on PATH");
        return;
    }
    plan_failure_is_said_on_the_status_line(
        "electricity",
        PLAN_WITH_A_BROKEN_USE,
        "for part (broken.yml:",
    );
}

/// A document whose loop runs once per item of its own `items` input.
const EACH_DOC: &str = "\
interface:
  inputs:
    items: {type: array, required: true}
effects:
  - name: per_item
    type: loop
    each: {in: input.items, as: item}
    body:
      - name: say
        type: tool
        provider: shell
        params: {command: echo, args: [\"hi\"]}
";

/// What the document gains between its two runs: `hold` keeps the
/// second run going, so `publish` is still to come.
const EACH_DOC_ADDED_STEPS: &str = "  - name: hold
    type: tool
    provider: shell
    params: {command: sleep, args: [\"60\"], allowed_commands: [sleep]}
  - name: publish
    type: tool
    provider: shell
    params: {command: echo, args: [\"bye\"]}
";

/// One `osi watch --plan` over two runs of one document in one
/// directory: the Flow shows the first run's two passes, then the
/// second run's four. The document gains two steps between the runs,
/// and the one the second run hasn't reached is drawn as waiting,
/// which only a plan compiled for that run can say.
fn each_run_has_its_own_plan(engine: &str) {
    let home = TestHome::new();
    let work = tempfile::tempdir().unwrap();
    let run_dir = tempfile::tempdir().unwrap();
    let doc = write_doc(work.path(), "each.yml", EACH_DOC);
    let first = wait_with_timeout(
        spawn_engine(
            engine,
            work.path(),
            &doc,
            "items=[1, 2]",
            run_dir.path(),
            &home,
        ),
        Duration::from_secs(30),
    );
    assert!(first.success(), "the first run should exit 0");

    let (master, slave_path) = open_pty();
    resize_pty(&slave_path, 160, 45);
    let mut master = master;
    let captured_buf = support::drain_continuously(master.try_clone().expect("dup the pty master"));
    let osi = spawn_osi_on_pty(
        &home,
        &slave_path,
        &[
            OsStr::new("watch"),
            run_dir.path().as_os_str(),
            OsStr::new("--plan"),
            doc.as_os_str(),
        ],
    );
    show_the_tape(&mut master, &captured_buf);
    wait_for_screen(&captured_buf, Duration::from_secs(30), |s| {
        s.contains("TAPE") && s.contains("per_item")
    });
    send_bytes(&mut master, b"2");
    let first_flow = wait_for_screen(&captured_buf, Duration::from_secs(20), |s| {
        s.contains("FLOW") && s.contains("per_item") && s.contains("2 passes")
    });
    assert!(!first_flow.contains("publish"), "screen:\n{first_flow}");

    write_doc(
        work.path(),
        "each.yml",
        &format!("{EACH_DOC}{EACH_DOC_ADDED_STEPS}"),
    );
    let second = spawn_engine(
        engine,
        work.path(),
        &doc,
        "items=[1, 2, 3, 4]",
        run_dir.path(),
        &home,
    );
    let second_flow = wait_for_screen(&captured_buf, Duration::from_secs(30), |s| {
        s.contains("FLOW")
            && s.contains("4 passes")
            && s.lines()
                .any(|l| l.contains("● hold") && l.contains("· publish"))
    });
    assert!(!second_flow.contains("2 passes"), "screen:\n{second_flow}");

    send_bytes(&mut master, b"q");
    let status = wait_with_timeout(osi, Duration::from_secs(20));
    assert!(status.success(), "osi watch should exit 0, got {status:?}");
    // A SIGTERM: the engine ends its own `sleep` step as it exits.
    unsafe {
        libc::kill(second.id() as i32, libc::SIGTERM);
    }
    wait_with_timeout(second, Duration::from_secs(20));
    assert_no_leftover_process(work.path());
}

#[test]
fn osi_watch_compiles_each_runs_own_plan() {
    if !e2e_enabled() {
        eprintln!("skipping: OSI_E2E_COF not set or cof not on PATH");
        return;
    }
    each_run_has_its_own_plan("cof");
}

#[test]
fn osi_watch_compiles_each_runs_own_plan_on_electricity() {
    if !e2e_electricity_enabled() {
        eprintln!("skipping: OSI_E2E_ELECTRICITY not set or electricity not on PATH");
        return;
    }
    each_run_has_its_own_plan("electricity");
}

/// A live run opened from Runs, which bare `osi` opens, launched by
/// `osi <doc> -e name=World --log`: the plan compiles from the
/// registry's own document and the run's own inputs, so `later` is
/// drawn as waiting.
fn attached_run_has_its_plan(engine: &str) {
    let home = TestHome::new();
    let work = tempfile::tempdir().unwrap();
    let out = tempfile::tempdir().unwrap();
    let doc = write_doc(work.path(), "do.yml", DOC);
    let config = write_doc(work.path(), "config.json", ELECTRICITY_CONFIG);
    let mut launch = osi_command(&home);
    launch
        .current_dir(work.path())
        .arg(&doc)
        .arg(&config)
        .arg("--engine")
        .arg(engine)
        .arg("-e")
        .arg("name=World")
        .arg("--out-dir")
        .arg(out.path())
        .arg("--log")
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut launcher = AutoKill::new(launch.spawn().expect("spawn osi --log"));
    wait_for_step_start(
        &out.path().join("events.jsonl"),
        "prime.hold",
        Duration::from_secs(30),
    );
    let runs_dir = home.path().join("runs");
    wait_for_registry_entries(&runs_dir, 1, Duration::from_secs(10));
    launcher.set_engine_pid(engine_pid_for_doc(&runs_dir, out.path()));

    let (master, slave_path) = open_pty();
    resize_pty(&slave_path, 160, 45);
    let mut master = master;
    let captured_buf = support::drain_continuously(master.try_clone().expect("dup the pty master"));
    let attached = AutoKill::new(spawn_osi_on_pty(&home, &slave_path, &[]));

    wait_for_screen(&captured_buf, Duration::from_secs(30), |s| {
        s.contains("● 1 Running")
    });
    send_bytes(&mut master, b"\r");
    wait_for_screen(&captured_buf, Duration::from_secs(20), |s| {
        s.contains("FLOW")
    });
    send_bytes(&mut master, b"0");

    wait_for_screen(&captured_buf, Duration::from_secs(30), |s| {
        s.contains("TAPE")
            && s.lines().any(|l| l.contains("● hold"))
            && s.lines()
                .any(|l| l.contains("ahead") && l.contains("later"))
    });

    send_bytes(&mut master, b"q");
    let status = wait_with_timeout(attached.into_inner(), Duration::from_secs(30));
    assert!(
        status.success(),
        "q on an attached run should exit 0, got {status:?}"
    );
    drop(launcher);
    assert_no_leftover_process(out.path());
}

#[test]
fn an_attached_run_compiles_its_plan_with_its_own_inputs() {
    if !e2e_enabled() {
        eprintln!("skipping: OSI_E2E_COF not set or cof not on PATH");
        return;
    }
    attached_run_has_its_plan("cof");
}

#[test]
fn an_attached_run_compiles_its_plan_with_its_own_inputs_on_electricity() {
    if !e2e_electricity_enabled() {
        eprintln!("skipping: OSI_E2E_ELECTRICITY not set or electricity not on PATH");
        return;
    }
    attached_run_has_its_plan("electricity");
}
