//! A PTY test for issue #944: on the Flow, each finished pass of a
//! tree loop reads the time its own steps took together. Run against
//! both engines, gated the same way `e2e_tui_pty.rs` is:
//! `OSI_E2E_COF=1`/`OSI_E2E_ELECTRICITY=1` with `cof`/`electricity`
//! on `PATH`.

mod support;

use std::ffi::OsStr;
use std::time::Duration;

use support::{
    ELECTRICITY_CONFIG, TestHome, assert_no_leftover_process, e2e_electricity_enabled, e2e_enabled,
    open_pty, resize_pty, send_bytes, spawn_osi_on_pty, wait_for_screen, wait_with_timeout,
    write_doc,
};

/// Two passes at once, each with two one-second steps in turn.
const DOC: &str = "\
interface:
  inputs:
    items: {type: array, default: [1, 2]}
effects:
  - type: loop
    name: fan
    flow: tree
    max_concurrency: 2
    each: {in: \"input.items\", as: \"item\"}
    body:
      - type: tool
        name: first
        provider: shell
        params: {command: sleep, args: [\"1\"], allowed_commands: [sleep]}
      - type: tool
        name: second
        provider: shell
        params: {command: sleep, args: [\"1\"], allowed_commands: [sleep]}
";

/// The seconds a finished lane of the band reads, for every row of
/// `screen` with one (`═╦═ ✓ pass 1   2.0s`).
fn finished_lane_seconds(screen: &str) -> Vec<f64> {
    screen
        .lines()
        .filter(|l| {
            ['\u{2566}', '\u{2560}', '\u{255a}']
                .iter()
                .any(|j| l.contains(*j))
        })
        .filter_map(|l| {
            let lane = &l[l.find("\u{2713} pass ")?..];
            lane.split_whitespace()
                .find_map(|word| word.strip_suffix('s')?.parse().ok())
        })
        .collect()
}

fn check(engine: &str) {
    let home = TestHome::new();
    let work = tempfile::tempdir().unwrap();
    let out_dir = tempfile::tempdir().unwrap();
    let doc = write_doc(work.path(), "do.yml", DOC);
    let config = write_doc(work.path(), "config.json", ELECTRICITY_CONFIG);

    let (master, slave_path) = open_pty();
    resize_pty(&slave_path, 160, 45);
    let mut master = master;
    let captured_buf = support::drain_continuously(master.try_clone().expect("dup the pty master"));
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
    wait_for_screen(&captured_buf, Duration::from_secs(60), |s| {
        s.contains("Ended")
    });
    send_bytes(&mut master, b"2");
    let flow = wait_for_screen(&captured_buf, Duration::from_secs(20), |s| {
        s.contains("FLOW") && s.contains("\u{2713} pass 1") && s.contains("\u{2713} pass 2")
    });
    let seconds = finished_lane_seconds(&flow);
    assert!(
        seconds.len() == 2 && seconds.iter().all(|s| *s >= 2.0),
        "each finished pass reads the time of both its steps, got {seconds:?}; screen:\n{flow}"
    );

    send_bytes(&mut master, b"q");
    let status = wait_with_timeout(child, Duration::from_secs(20));
    assert!(status.success(), "osi should exit 0, got {status:?}");
    assert_no_leftover_process(work.path());
}

#[test]
fn a_finished_pass_reads_how_long_its_steps_took() {
    if !e2e_enabled() {
        eprintln!("skipping: OSI_E2E_COF not set or cof not on PATH");
        return;
    }
    check("cof");
}

#[test]
fn a_finished_pass_reads_how_long_its_steps_took_on_electricity() {
    if !e2e_electricity_enabled() {
        eprintln!("skipping: OSI_E2E_ELECTRICITY not set or electricity not on PATH");
        return;
    }
    check("electricity");
}
