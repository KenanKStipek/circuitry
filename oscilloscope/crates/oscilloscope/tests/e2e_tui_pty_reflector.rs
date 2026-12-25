//! A PTY test for issue #998: while a `reflector` plans, the Flow and the
//! Tape show the planning step that runs, once, and count it once. Run
//! against both engines, gated the same way `e2e_tui_pty.rs` is:
//! `OSI_E2E_COF=1`/`OSI_E2E_ELECTRICITY=1` with `cof`/`electricity` on
//! `PATH`.

mod support;

use std::ffi::OsStr;
use std::time::Duration;

use support::{
    ELECTRICITY_CONFIG, TestHome, assert_no_leftover_process, e2e_electricity_enabled, e2e_enabled,
    open_pty, resize_pty, send_bytes, spawn_osi_on_pty, wait_for_screen, wait_with_timeout,
    write_doc,
};

/// `think` runs until the test cancels the run.
const DOC: &str = "\
effects:
  - type: reflector
    name: follow_up
    effects:
      - type: tool
        name: think
        provider: shell
        params: {command: sleep, args: [\"60\"], allowed_commands: [sleep]}
      - type: yield
        name: propose_steps
        template: \"done: true\"
";

fn check(engine: &str) {
    let home = TestHome::new();
    let work = tempfile::tempdir().unwrap();
    let out_dir = tempfile::tempdir().unwrap();
    let doc = write_doc(work.path(), "do.yml", DOC);
    let config = write_doc(work.path(), "config.json", ELECTRICITY_CONFIG);

    let (master, slave_path) = open_pty();
    resize_pty(&slave_path, 100, 30);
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
    let one_think =
        |s: &str| s.matches("\u{25cf} think ").count() == 1 && s.contains("0/5 Effects");
    wait_for_screen(&captured_buf, Duration::from_secs(60), |s| {
        s.contains("FLOW") && s.contains("follow_up  1 running") && one_think(s)
    });
    send_bytes(&mut master, b"0");
    wait_for_screen(&captured_buf, Duration::from_secs(20), |s| {
        s.contains("TAPE") && s.contains("\u{b7} 2 Running") && one_think(s)
    });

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
fn a_reflectors_planning_step_shows_once() {
    if !e2e_enabled() {
        eprintln!("skipping: OSI_E2E_COF not set or cof not on PATH");
        return;
    }
    check("cof");
}

#[test]
fn a_reflectors_planning_step_shows_once_on_electricity() {
    if !e2e_electricity_enabled() {
        eprintln!("skipping: OSI_E2E_ELECTRICITY not set or electricity not on PATH");
        return;
    }
    check("electricity");
}
