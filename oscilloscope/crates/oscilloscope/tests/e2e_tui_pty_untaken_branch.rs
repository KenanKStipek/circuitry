//! A PTY test for issue #993: while a named `if` runs, the Flow and the
//! Tape show the branch it took and not the other one, and count one
//! step as running. Run against both engines, gated the same way
//! `e2e_tui_pty.rs` is: `OSI_E2E_COF=1`/`OSI_E2E_ELECTRICITY=1` with
//! `cof`/`electricity` on `PATH`.

mod support;

use std::ffi::OsStr;
use std::time::Duration;

use support::{
    ELECTRICITY_CONFIG, TestHome, assert_no_leftover_process, e2e_electricity_enabled, e2e_enabled,
    open_pty, resize_pty, send_bytes, spawn_osi_on_pty, wait_for_screen, wait_with_timeout,
    write_doc,
};

/// `fix` runs until the test cancels the run. `reply` never does, alone
/// in the branch or in a group.
const DOC: &str = "\
effects:
  - type: if
    name: triage
    if: {mode: cel, expr: \"state.input.bug == 'yes'\"}
    then:
      - type: tool
        name: fix
        provider: shell
        params: {command: sleep, args: [\"60\"], allowed_commands: [sleep]}
    else:
      - type: tool
        name: reply
        provider: shell
        params: {command: \"true\", allowed_commands: [\"true\"]}
      - type: dynamic
        name: more
        effects:
          - type: tool
            name: tidy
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
    resize_pty(&slave_path, 100, 30);
    let mut master = master;
    let captured_buf = support::drain_continuously(master.try_clone().expect("dup the pty master"));
    let child = spawn_osi_on_pty(
        &home,
        &slave_path,
        &[
            doc.as_os_str(),
            config.as_os_str(),
            OsStr::new("-e"),
            OsStr::new("bug=yes"),
            OsStr::new("--engine"),
            OsStr::new(engine),
            OsStr::new("--out-dir"),
            out_dir.path().as_os_str(),
        ],
    );
    let only_fix = |s: &str| {
        s.contains("\u{25cf} fix ")
            && !["reply", "more", "tidy"]
                .iter()
                .any(|step| s.contains(step))
    };
    wait_for_screen(&captured_buf, Duration::from_secs(60), |s| {
        s.contains("FLOW") && s.contains("triage  1 running") && only_fix(s)
    });
    send_bytes(&mut master, b"0");
    wait_for_screen(&captured_buf, Duration::from_secs(20), |s| {
        s.contains("TAPE") && s.contains("\u{b7} 1 Running") && only_fix(s)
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
fn a_branch_not_taken_is_not_running() {
    if !e2e_enabled() {
        eprintln!("skipping: OSI_E2E_COF not set or cof not on PATH");
        return;
    }
    check("cof");
}

#[test]
fn a_branch_not_taken_is_not_running_on_electricity() {
    if !e2e_electricity_enabled() {
        eprintln!("skipping: OSI_E2E_ELECTRICITY not set or electricity not on PATH");
        return;
    }
    check("electricity");
}
