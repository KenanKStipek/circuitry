//! A PTY test for issue #941: on a terminal of 80×24 the Flow's track is
//! one glyph for each phase, on one row, and the phases still waiting
//! share the row below it; from 100 columns the stations are back. Run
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

/// `work` runs three calls at once until the test cancels the run.
const DOC: &str = "\
effects:
  - type: tool
    name: fetch
    provider: shell
    params: {command: \"true\", allowed_commands: [\"true\"]}
  - type: dynamic
    name: work
    flow: tree
    effects:
      - type: tool
        name: red
        provider: shell
        params: {command: sleep, args: [\"60\"], allowed_commands: [sleep]}
      - type: tool
        name: green
        provider: shell
        params: {command: sleep, args: [\"60\"], allowed_commands: [sleep]}
      - type: tool
        name: blue
        provider: shell
        params: {command: sleep, args: [\"60\"], allowed_commands: [sleep]}
  - type: tool
    name: pack
    provider: shell
    params: {command: \"true\", allowed_commands: [\"true\"]}
  - type: tool
    name: send
    provider: shell
    params: {command: \"true\", allowed_commands: [\"true\"]}
";

fn check(engine: &str) {
    let home = TestHome::new();
    let work = tempfile::tempdir().unwrap();
    let out_dir = tempfile::tempdir().unwrap();
    let doc = write_doc(work.path(), "do.yml", DOC);
    let config = write_doc(work.path(), "config.json", ELECTRICITY_CONFIG);

    let (master, slave_path) = open_pty();
    resize_pty(&slave_path, 80, 24);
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
        s.contains("Running")
    });
    let in_one_row = |s: &str| {
        s.contains("FLOW")
            && s.contains("\u{2502} run  \u{2713}\u{25cf}\u{b7}\u{b7} 2/4 work ")
            && s.contains("\u{2502} ahead  pack \u{b7} send ")
            && ["red", "green", "blue"]
                .iter()
                .all(|item| s.contains(&format!("\u{2550} \u{25cf} {item} ")))
            && !s.contains("\u{25be} Now")
    };
    send_bytes(&mut master, b"2");
    wait_for_screen(&captured_buf, Duration::from_secs(20), in_one_row);

    resize_pty(&slave_path, 100, 30);
    wait_for_screen(&captured_buf, Duration::from_secs(20), |s| {
        s.contains("\u{2713} fetch \u{2500}\u{2500} \u{25cf} work ")
            && s.contains("\u{25be} Now")
            && s.contains("Story")
            && !s.contains("2/4 work")
    });
    resize_pty(&slave_path, 80, 24);
    wait_for_screen(&captured_buf, Duration::from_secs(20), in_one_row);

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
fn the_track_is_one_row_at_80_columns() {
    if !e2e_enabled() {
        eprintln!("skipping: OSI_E2E_COF not set or cof not on PATH");
        return;
    }
    check("cof");
}

#[test]
fn the_track_is_one_row_at_80_columns_on_electricity() {
    if !e2e_electricity_enabled() {
        eprintln!("skipping: OSI_E2E_ELECTRICITY not set or electricity not on PATH");
        return;
    }
    check("electricity");
}
