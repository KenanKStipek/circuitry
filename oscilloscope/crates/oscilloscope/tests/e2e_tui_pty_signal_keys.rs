//! A PTY test for issue #956: the Signal's keys while a run goes on.
//! `tab` goes to Biggest Calls and back, also where they take the
//! ledger's place; `+/-` zoom the chart, `←→` move its cursor and `n`
//! goes back to now. Run against both engines, gated the same way
//! `e2e_tui_pty.rs` is: `OSI_E2E_COF=1`/`OSI_E2E_ELECTRICITY=1` with
//! `cof`/`electricity` on `PATH`.

mod support;

use std::ffi::OsStr;
use std::path::Path;
use std::time::Duration;

use support::{
    TestHome, assert_no_leftover_process, e2e_electricity_enabled, e2e_enabled, open_pty,
    resize_pty, send_bytes, spawn_osi_on_pty, wait_for_screen, wait_for_step_start,
    wait_with_timeout, write_doc,
};

const LONG: Duration = Duration::from_secs(20);

/// Where the chart starts on a terminal of 100 to 149 columns.
const CHART_X: usize = 44;

/// The chart's column with the first `┃` on the axis: the cursor's, or
/// now's when there is none.
fn mark_on_the_axis(screen: &str) -> Option<usize> {
    let axis = screen.lines().find(|line| line.contains('┬'))?;
    axis.chars().skip(CHART_X).position(|c| c == '┃')
}

/// Whether the label under the axis is now's: `Now` and the time. The
/// key bar has `n Now` too.
fn label_is_now(screen: &str) -> bool {
    let mut after = screen.split("Now ").skip(1);
    after.any(|text| text.starts_with(|c: char| c.is_ascii_digit()))
}

fn check(engine: &str) {
    let home = TestHome::new();
    let work = tempfile::tempdir().unwrap();
    let out_dir = tempfile::tempdir().unwrap();
    let doc = write_doc(
        work.path(),
        "do.yml",
        "\
effects:
  - type: tool
    name: fixer
    provider: agent
    params: {engine: pi, prompt: Fix the bug., tools: [read, bash, edit]}
  - type: tool
    name: slow
    provider: shell
    params: {command: sleep, args: [\"90\"], allowed_commands: [sleep]}
",
    );
    let fakes = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/agent_live_fakes");
    let fake_pi = std::fs::canonicalize(fakes.join("fake_pi.py")).expect("fake_pi.py exists");
    let config = serde_json::json!({
        "runtime": {"plugins": {"agent": {"pi": {"binary": fake_pi}}}},
    });
    let config = write_doc(work.path(), "config.json", &config.to_string());

    let (mut master, slave_path) = open_pty();
    resize_pty(&slave_path, 120, 45);
    let captured = support::drain_continuously(master.try_clone().expect("dup the pty master"));
    let child = spawn_osi_on_pty(
        &home,
        &slave_path,
        &[
            doc.as_os_str(),
            config.as_os_str(),
            OsStr::new("--engine"),
            OsStr::new(engine),
            OsStr::new("--out-dir"),
            out_dir.path().as_os_str(),
        ],
    );
    wait_for_step_start(
        &out_dir.path().join("events.jsonl"),
        "prime.slow",
        Duration::from_secs(40),
    );
    let has = |screen: &str, texts: &[&str]| texts.iter().all(|text| screen.contains(text));

    send_bytes(&mut master, b"1");
    wait_for_screen(&captured, LONG, |s| {
        has(
            s,
            &["PHASE", "Biggest Calls", "CONTEXT", "❯ ● slow", "tab Calls"],
        )
    });

    // The agent is the only call; `enter` opens its step.
    send_bytes(&mut master, b"\t");
    wait_for_screen(&captured, LONG, |s| {
        has(s, &["❯ ✓ fixer", "tab Phases"]) && !s.contains("❯ ● slow")
    });
    send_bytes(&mut master, b"\r");
    wait_for_screen(&captured, LONG, |s| has(s, &["Fix the bug.", "[ ] Step"]));
    send_bytes(&mut master, b"\x1b");
    wait_for_screen(&captured, LONG, |s| {
        has(s, &["PHASE", "❯ ✓ fixer", "tab Phases"])
    });

    // Below 40 rows they take the ledger's place.
    resize_pty(&slave_path, 120, 30);
    wait_for_screen(&captured, LONG, |s| {
        has(s, &["CONTEXT", "❯ ✓ fixer"]) && !s.contains("PHASE")
    });
    send_bytes(&mut master, b"\t");
    wait_for_screen(&captured, LONG, |s| {
        has(s, &["PHASE", "tab Calls"]) && !s.contains("CONTEXT")
    });

    // A column of 100 ms or less is a run of 7 seconds: long enough for
    // `+` to have a step.
    wait_for_screen(&captured, LONG, |s| {
        s.contains("Whole Run · 0.1s per Column")
    });
    send_bytes(&mut master, b"+");
    wait_for_screen(&captured, LONG, |s| {
        s.contains(" ms per Column") && label_is_now(s) && !s.contains("Whole Run")
    });
    // `Home`, then `→` three times and `←` once.
    send_bytes(&mut master, b"\x1b[H");
    wait_for_screen(&captured, LONG, |s| {
        mark_on_the_axis(s) == Some(0) && s.contains("/min") && !label_is_now(s)
    });
    send_bytes(&mut master, b"\x1b[C\x1b[C\x1b[C");
    wait_for_screen(&captured, LONG, |s| mark_on_the_axis(s) == Some(3));
    send_bytes(&mut master, b"\x1b[D");
    wait_for_screen(&captured, LONG, |s| mark_on_the_axis(s) == Some(2));
    send_bytes(&mut master, b"n");
    wait_for_screen(&captured, LONG, |s| {
        label_is_now(s) && !s.contains("Whole Run") && mark_on_the_axis(s) > Some(60)
    });
    // `-` stays on the whole run once it is there.
    send_bytes(&mut master, b"----------");
    wait_for_screen(&captured, LONG, |s| {
        s.contains("Whole Run") && label_is_now(s)
    });

    send_bytes(&mut master, b"q");
    wait_for_screen(&captured, LONG, |s| s.contains("cancel the run"));
    send_bytes(&mut master, b"y");
    wait_with_timeout(child, Duration::from_secs(30));
    assert_no_leftover_process(out_dir.path());
}

#[test]
fn cof_signal_keys_reach_the_biggest_calls_and_the_chart() {
    if !e2e_enabled() {
        return;
    }
    check("cof");
}

#[test]
fn electricity_signal_keys_reach_the_biggest_calls_and_the_chart() {
    if !e2e_electricity_enabled() {
        return;
    }
    check("electricity");
}
