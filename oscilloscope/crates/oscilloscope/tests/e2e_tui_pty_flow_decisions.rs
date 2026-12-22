//! A PTY test for issue #941: on the Flow, a finished phase hangs its
//! failed steps, its warnings and its decisions below its station. Run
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

/// `work` fails, warns and decides; `wait` keeps the run going until
/// the test cancels it. The `if` without a name leaves nothing in the
/// state.
const DOC: &str = "\
interface:
  inputs:
    items: {type: array, default: [1, 2]}
effects:
  - type: dynamic
    name: work
    effects:
      - type: loop
        name: each
        each: {in: \"input.items\", as: \"item\"}
        body:
          - type: if
            name: gate
            if: {mode: cel, expr: \"1 > 2\"}
            then:
              - {type: report, message: not here}
      - type: tool
        name: lint
        provider: shell
        on_error: continue
        params: {command: \"false\", allowed_commands: [\"false\"]}
      - type: report
        level: warning
        message: low disk
      - type: if
        if: {mode: cel, expr: \"2 > 1\"}
        then:
          - {type: report, message: going on}
  - type: tool
    name: wait
    provider: shell
    params: {command: sleep, args: [\"60\"], allowed_commands: [sleep]}
";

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
        s.contains("Running")
    });
    send_bytes(&mut master, b"2");
    wait_for_screen(&captured_buf, Duration::from_secs(20), |s| {
        s.contains("FLOW")
            && s.contains("● wait")
            && s.contains(
                "\u{2514} \u{2717} lint failed  \u{25b2} low disk  \u{25c6} gate \u{2192} else \u{d7}2  +1 routine",
            )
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
fn a_finished_phase_hangs_what_happened_in_it() {
    if !e2e_enabled() {
        eprintln!("skipping: OSI_E2E_COF not set or cof not on PATH");
        return;
    }
    check("cof");
}

#[test]
fn a_finished_phase_hangs_what_happened_in_it_on_electricity() {
    if !e2e_electricity_enabled() {
        eprintln!("skipping: OSI_E2E_ELECTRICITY not set or electricity not on PATH");
        return;
    }
    check("electricity");
}
