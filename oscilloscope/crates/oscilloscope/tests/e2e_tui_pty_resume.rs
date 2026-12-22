//! PTY tests for issue #936: a run started from a saved state
//! (`--state saved.json --resume state`) keeps the plan's order on
//! the Flow and on the Tape, and a step the saved state holds as
//! finished reads as waiting when this run is going to run it again.
//! Gated like the other engine PTY suites:
//! `OSI_E2E_COF=1`/`OSI_E2E_ELECTRICITY=1`.

mod support;

use std::ffi::OsStr;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use support::{
    ELECTRICITY_CONFIG, TestHome, assert_no_leftover_process, e2e_electricity_enabled, e2e_enabled,
    open_pty, resize_pty, send_bytes, show_the_tape, spawn_osi_on_pty, wait_for_screen,
    wait_with_timeout, write_doc,
};

/// `b` fails without a file named `go`, so the first run leaves `a`
/// and the `finally:` step `d` finished. With `go`, `b` runs until a
/// file named `next` appears (a minute at most), then `c` holds the
/// run. `a` and `d` last longer than a second, so osi draws each on a
/// row of its own instead of folding it into a quick-steps row.
const DOC: &str = "\
name: order-repro
effects:
  - name: a
    type: tool
    provider: shell
    params: {command: sleep, args: [\"1.2\"], allowed_commands: [sleep]}
  - name: b
    type: tool
    provider: shell
    params:
      command: sh
      args: [\"-c\", \"test -f go || exit 1; n=0; while [ $n -lt 600 ]; do test -f next && exit 0; n=$((n+1)); sleep 0.1; done\"]
      allowed_commands: [sh]
  - name: c
    type: tool
    provider: shell
    params: {command: sleep, args: [\"60\"], allowed_commands: [sleep]}
finally:
  - name: d
    type: tool
    provider: shell
    params: {command: sleep, args: [\"1.2\"], allowed_commands: [sleep]}
";

fn spawn_engine(engine: &str, work: &Path, doc: &Path, args: &[&OsStr], home: &TestHome) -> Child {
    let config = write_doc(work, "config.json", ELECTRICITY_CONFIG);
    let mut cmd = Command::new(engine);
    cmd.arg("run")
        .arg(doc)
        .arg("--config")
        .arg(&config)
        .arg("--quiet");
    cmd.args(args)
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

/// Whether `texts` appear on one line of `screen`, in that order.
fn one_line_reads(screen: &str, texts: &[&str]) -> bool {
    screen.lines().any(|line| {
        let mut rest = line;
        texts.iter().all(|text| match rest.find(text) {
            Some(at) => {
                rest = &rest[at + text.len()..];
                true
            }
            None => false,
        })
    })
}

/// Whether `texts` appear in `screen` on lines of their own, each
/// below the one ahead of it in `texts`.
fn lines_read(screen: &str, texts: &[&str]) -> bool {
    let mut lines = screen.lines();
    texts
        .iter()
        .all(|text| lines.any(|line| line.contains(text)))
}

/// The step the status line names as the newest one finished is
/// `step`: a saved step that waits is never the one, though it
/// finished last in the saved run.
fn status_line_names(screen: &str, step: &str) -> bool {
    screen.contains(&format!("✓ {step} finished"))
}

fn resumed_run_keeps_the_plans_order(engine: &str) {
    let home = TestHome::new();
    let work = tempfile::tempdir().unwrap();
    let run_dir = tempfile::tempdir().unwrap();
    let doc = write_doc(work.path(), "order.yml", DOC);
    let saved = work.path().join("saved.json");

    let first = spawn_engine(
        engine,
        work.path(),
        &doc,
        &[OsStr::new("--out"), saved.as_os_str()],
        &home,
    );
    let status = wait_with_timeout(first, Duration::from_secs(60));
    assert!(!status.success(), "`b` fails without `go`, got {status:?}");
    let saved_state: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&saved).unwrap()).unwrap();
    for step in ["a", "d"] {
        assert!(
            saved_state["prime"][step]["meta"]["completed_at"].is_string(),
            "the first run finishes `{step}`"
        );
    }
    std::fs::write(work.path().join("go"), "").unwrap();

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
        &[
            OsStr::new("--state"),
            saved.as_os_str(),
            OsStr::new("--resume"),
            OsStr::new("state"),
            OsStr::new("--live-state"),
            run_dir.path().join("state.live.json").as_os_str(),
            OsStr::new("--out"),
            run_dir.path().join("state.json").as_os_str(),
            OsStr::new("--events"),
            run_dir.path().join("events.jsonl").as_os_str(),
        ],
        &home,
    );

    show_the_tape(&mut master, &captured_buf);
    let tape = wait_for_screen(&captured_buf, Duration::from_secs(30), |s| {
        s.contains("Phase 2 of 4 · 1 Running")
            && lines_read(s, &["✓ a", "● b", "━━ Now", "● b", "c · d"])
            && status_line_names(s, "a")
    });
    assert!(
        !tape.contains("✓ d"),
        "`d` isn't finished in this run; screen:\n{tape}"
    );
    send_bytes(&mut master, b"2");
    let flow = wait_for_screen(&captured_buf, Duration::from_secs(20), |s| {
        s.contains("FLOW")
            && one_line_reads(s, &["■ Start", "✓ a", "● b", "· c", "· d", "■ End"])
            && status_line_names(s, "a")
    });
    assert!(
        !flow.contains("✓ d"),
        "`d` isn't finished in this run; screen:\n{flow}"
    );

    // `b` lasts longer than a second too.
    std::thread::sleep(Duration::from_millis(1100));
    std::fs::write(work.path().join("next"), "").unwrap();
    wait_for_screen(&captured_buf, Duration::from_secs(20), |s| {
        one_line_reads(s, &["■ Start", "✓ a", "✓ b", "● c", "· d", "■ End"])
            && status_line_names(s, "b")
    });
    send_bytes(&mut master, b"0");
    wait_for_screen(&captured_buf, Duration::from_secs(20), |s| {
        s.contains("Phase 3 of 4 · 1 Running")
            && lines_read(s, &["✓ a", "✓ b", "● c", "━━ Now", "● c", "ahead"])
            && status_line_names(s, "b")
    });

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
fn a_resumed_run_keeps_the_plans_order_on_the_flow_and_the_tape() {
    if !e2e_enabled() {
        eprintln!("skipping: OSI_E2E_COF not set or cof not on PATH");
        return;
    }
    resumed_run_keeps_the_plans_order("cof");
}

#[test]
fn a_resumed_run_keeps_the_plans_order_on_the_flow_and_the_tape_on_electricity() {
    if !e2e_electricity_enabled() {
        eprintln!("skipping: OSI_E2E_ELECTRICITY not set or electricity not on PATH");
        return;
    }
    resumed_run_keeps_the_plans_order("electricity");
}
