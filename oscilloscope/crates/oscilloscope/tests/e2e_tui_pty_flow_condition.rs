//! A PTY test for issue #945: on the Flow, the Selected pane of a
//! decision with a model-mode condition keeps the spaces of its text.
//! Run against
//! both engines, gated the same way `e2e_tui_pty.rs` is:
//! `OSI_E2E_COF=1`/`OSI_E2E_ELECTRICITY=1` with `cof`/`electricity`
//! on `PATH`.

mod support;

use std::ffi::OsStr;
use std::time::Duration;

use support::{
    TestHome, assert_no_leftover_process, e2e_electricity_enabled, e2e_enabled, open_pty,
    resize_pty, scripted_config, send_bytes, spawn_osi_on_pty, wait_for_screen, wait_with_timeout,
    write_doc,
};

const DOC: &str = "\
adapter: scripted
model: scripted-model
interface:
  inputs:
    request: {type: string, default: \"add a flag\"}
effects:
  - type: if
    name: needs_plan
    if:
      mode: model
      template: \"Does this request touch more than one file? {{input.request}}\"
    then:
      - type: tool
        name: plan
        provider: shell
        params: {command: \"true\", allowed_commands: [\"true\"]}
";

const REPLIES: &str = "prime.needs_plan: [{text: \"yes\"}]\n";

fn check(engine: &str) {
    let home = TestHome::new();
    let work = tempfile::tempdir().unwrap();
    let out_dir = tempfile::tempdir().unwrap();
    let replies = write_doc(work.path(), "replies.yaml", REPLIES);
    let doc = write_doc(work.path(), "do.yml", DOC);
    let config = write_doc(work.path(), "config.json", &scripted_config(&replies));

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
    wait_for_screen(&captured_buf, Duration::from_secs(20), |s| {
        s.contains("FLOW") && s.contains("\u{2713} needs_plan")
    });
    // `←` selects the decision's own phase.
    send_bytes(&mut master, b"\x1b[D");
    wait_for_screen(&captured_buf, Duration::from_secs(20), |s| {
        s.contains("Does this request touch more than one file?")
    });

    send_bytes(&mut master, b"q");
    let status = wait_with_timeout(child, Duration::from_secs(20));
    assert!(status.success(), "osi should exit 0, got {status:?}");
    assert_no_leftover_process(work.path());
}

#[test]
fn a_model_mode_condition_keeps_its_spaces() {
    if !e2e_enabled() {
        eprintln!("skipping: OSI_E2E_COF not set or cof not on PATH");
        return;
    }
    check("cof");
}

#[test]
fn a_model_mode_condition_keeps_its_spaces_on_electricity() {
    if !e2e_electricity_enabled() {
        eprintln!("skipping: OSI_E2E_ELECTRICITY not set or electricity not on PATH");
        return;
    }
    check("electricity");
}
