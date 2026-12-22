//! PTY tests for the screen `osi doc.yml` opens a run on (issue #956):
//! its Flow, with no other screen drawn ahead of it. Below 80 columns
//! that is the Tape, and the Flow once the terminal is wide enough. Run
//! against both engines, gated the same way `e2e_tui_pty.rs` is:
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

/// `wait` runs until the test cancels the run.
const DOC: &str = "\
effects:
  - type: tool
    name: fetch
    provider: shell
    params: {command: \"true\", allowed_commands: [\"true\"]}
  - type: tool
    name: wait
    provider: shell
    params: {command: sleep, args: [\"60\"], allowed_commands: [sleep]}
";

/// Each screen's own name in the header. The two share no letter in the
/// same place, so one drawn over the other is written out whole.
const FLOW: &str = "FLOW";
const TAPE: &str = "TAPE";

fn check(engine: &str, columns: u16, first: &str, other: &str, widened_to: Option<u16>) {
    let home = TestHome::new();
    let work = tempfile::tempdir().unwrap();
    let out_dir = tempfile::tempdir().unwrap();
    let doc = write_doc(work.path(), "do.yml", DOC);
    let config = write_doc(work.path(), "config.json", ELECTRICITY_CONFIG);

    let (mut master, slave_path) = open_pty();
    resize_pty(&slave_path, columns, 30);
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
        s.contains(first) && s.contains("wait") && s.contains("Running")
    });
    let captured = captured_buf.lock().unwrap().clone();
    assert!(
        !captured
            .windows(other.len())
            .any(|bytes| bytes == other.as_bytes()),
        "expected no frame with {other:?} by the time {first:?} shows the running step; got:\n{:?}",
        String::from_utf8_lossy(&captured)
    );

    if let Some(columns) = widened_to {
        resize_pty(&slave_path, columns, 30);
        wait_for_screen(&captured_buf, Duration::from_secs(20), |s| {
            s.contains(other) && !s.contains(first)
        });
    }

    send_bytes(&mut master, b"q");
    wait_for_screen(&captured_buf, Duration::from_secs(20), |s| {
        s.contains("cancel the run")
    });
    send_bytes(&mut master, b"y");
    let status = wait_with_timeout(child, Duration::from_secs(60));
    assert_eq!(status.code(), Some(130), "osi should exit 130 (cancelled)");
    assert_no_leftover_process(work.path());
}

#[test]
fn a_run_opens_on_its_flow() {
    if !e2e_enabled() {
        eprintln!("skipping: OSI_E2E_COF not set or cof not on PATH");
        return;
    }
    check("cof", 120, FLOW, TAPE, None);
}

#[test]
fn a_run_opens_on_its_flow_on_electricity() {
    if !e2e_electricity_enabled() {
        eprintln!("skipping: OSI_E2E_ELECTRICITY not set or electricity not on PATH");
        return;
    }
    check("electricity", 120, FLOW, TAPE, None);
}

#[test]
fn a_run_opens_on_its_tape_at_70_columns_and_shows_its_flow_at_100() {
    if !e2e_enabled() {
        eprintln!("skipping: OSI_E2E_COF not set or cof not on PATH");
        return;
    }
    check("cof", 70, TAPE, FLOW, Some(100));
}

#[test]
fn a_run_opens_on_its_tape_at_70_columns_and_shows_its_flow_at_100_on_electricity() {
    if !e2e_electricity_enabled() {
        eprintln!("skipping: OSI_E2E_ELECTRICITY not set or electricity not on PATH");
        return;
    }
    check("electricity", 70, TAPE, FLOW, Some(100));
}
