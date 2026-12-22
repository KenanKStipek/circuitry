//! PTY tests for issue #943: the steps of a `use: path:` child that
//! requires an input are part of the plan, so the ones still to come
//! are drawn as waiting, whichever way osi came to show the run.
//! Gated like the other engine PTY suites:
//! `OSI_E2E_COF=1`/`OSI_E2E_ELECTRICITY=1`.

mod support;

use std::ffi::OsStr;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use support::{
    AutoKill, DrainedPty, ELECTRICITY_CONFIG, TestHome, assert_no_leftover_process,
    e2e_electricity_enabled, e2e_enabled, engine_pid_for_doc, open_pty, osi_command, resize_pty,
    send_bytes, show_the_tape, spawn_osi_on_pty, wait_for_registry_entries, wait_for_screen,
    wait_for_step_start, wait_with_timeout, write_doc,
};

const MAIN_DOC: &str = "\
effects:
  - name: build
    type: use
    path: parts/build.yml
    inputs: {target: \"x\"}
";

/// `compile` keeps the run going, so `test` is still to come.
const PART_DOC: &str = "\
interface:
  inputs:
    target: {type: string, required: true}
effects:
  - name: compile
    type: tool
    provider: shell
    params: {command: sleep, args: [\"60\"], allowed_commands: [sleep]}
  - name: test
    type: tool
    provider: shell
    params: {command: sleep, args: [\"1\"], allowed_commands: [sleep]}
";

fn write_documents(work: &Path) -> PathBuf {
    std::fs::create_dir(work.join("parts")).unwrap();
    write_doc(&work.join("parts"), "build.yml", PART_DOC);
    write_doc(work, "main.yml", MAIN_DOC)
}

fn child_steps_are_on_the_tape_and_the_flow(captured_buf: &DrainedPty, master: &mut File) {
    show_the_tape(master, captured_buf);
    wait_for_screen(captured_buf, Duration::from_secs(30), |s| {
        s.contains("TAPE")
            && s.contains("1 Running")
            && s.lines().any(|l| l.contains("● build "))
            && s.lines().any(|l| l.contains("● compile "))
    });
    send_bytes(master, b"2");
    wait_for_screen(captured_buf, Duration::from_secs(20), |s| {
        s.contains("FLOW")
            && s.contains("● build")
            && s.contains("╠═ ● compile")
            && s.contains("╚═ · test")
    });
}

/// `osi <doc>`: the plan of the run osi itself starts.
fn own_run(engine: &str) {
    let home = TestHome::new();
    let work = tempfile::tempdir().unwrap();
    let out = tempfile::tempdir().unwrap();
    let doc = write_documents(work.path());
    let config = write_doc(work.path(), "config.json", ELECTRICITY_CONFIG);

    let (mut master, slave_path) = open_pty();
    resize_pty(&slave_path, 160, 45);
    let captured_buf = support::drain_continuously(master.try_clone().expect("dup the pty master"));
    let mut osi = AutoKill::new(spawn_osi_on_pty(
        &home,
        &slave_path,
        &[
            doc.as_os_str(),
            config.as_os_str(),
            OsStr::new("--engine"),
            OsStr::new(engine),
            OsStr::new("--out-dir"),
            out.path().as_os_str(),
        ],
    ));
    let runs_dir = home.path().join("runs");
    wait_for_registry_entries(&runs_dir, 1, Duration::from_secs(30));
    osi.set_engine_pid(engine_pid_for_doc(&runs_dir, out.path()));

    child_steps_are_on_the_tape_and_the_flow(&captured_buf, &mut master);
    drop(osi);
    assert_no_leftover_process(out.path());
}

/// One run watched twice: `osi watch --plan` on its directory, then
/// opened from Runs, which bare `osi` opens.
fn watched_and_attached_run(engine: &str) {
    let home = TestHome::new();
    let work = tempfile::tempdir().unwrap();
    let out = tempfile::tempdir().unwrap();
    let doc = write_documents(work.path());
    let config = write_doc(work.path(), "config.json", ELECTRICITY_CONFIG);
    let mut launch = osi_command(&home);
    launch
        .current_dir(work.path())
        .arg(&doc)
        .arg(&config)
        .arg("--engine")
        .arg(engine)
        .arg("--out-dir")
        .arg(out.path())
        .arg("--log")
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut launcher = AutoKill::new(launch.spawn().expect("spawn osi --log"));
    wait_for_step_start(
        &out.path().join("events.jsonl"),
        "prime.build.compile",
        Duration::from_secs(30),
    );
    let runs_dir = home.path().join("runs");
    wait_for_registry_entries(&runs_dir, 1, Duration::from_secs(10));
    launcher.set_engine_pid(engine_pid_for_doc(&runs_dir, out.path()));

    let watch = [
        OsStr::new("watch"),
        out.path().as_os_str(),
        OsStr::new("--plan"),
        doc.as_os_str(),
    ];
    for args in [&watch[..], &[]] {
        let (mut master, slave_path) = open_pty();
        resize_pty(&slave_path, 160, 45);
        let captured_buf =
            support::drain_continuously(master.try_clone().expect("dup the pty master"));
        let osi = AutoKill::new(spawn_osi_on_pty(&home, &slave_path, args));
        if args.is_empty() {
            wait_for_screen(&captured_buf, Duration::from_secs(30), |s| {
                s.contains("● 1 Running")
            });
            send_bytes(&mut master, b"\r");
            wait_for_screen(&captured_buf, Duration::from_secs(20), |s| {
                s.contains("FLOW")
            });
        }
        child_steps_are_on_the_tape_and_the_flow(&captured_buf, &mut master);
        send_bytes(&mut master, b"q");
        let status = wait_with_timeout(osi.into_inner(), Duration::from_secs(30));
        assert!(status.success(), "q should exit 0, got {status:?}");
    }
    drop(launcher);
    assert_no_leftover_process(out.path());
}

#[test]
fn a_run_osi_starts_plans_a_use_child_that_requires_an_input() {
    if !e2e_enabled() {
        eprintln!("skipping: OSI_E2E_COF not set or cof not on PATH");
        return;
    }
    own_run("cof");
}

#[test]
fn a_run_osi_starts_plans_a_use_child_that_requires_an_input_on_electricity() {
    if !e2e_electricity_enabled() {
        eprintln!("skipping: OSI_E2E_ELECTRICITY not set or electricity not on PATH");
        return;
    }
    own_run("electricity");
}

#[test]
fn a_watched_or_attached_run_plans_a_use_child_that_requires_an_input() {
    if !e2e_enabled() {
        eprintln!("skipping: OSI_E2E_COF not set or cof not on PATH");
        return;
    }
    watched_and_attached_run("cof");
}

#[test]
fn a_watched_or_attached_run_plans_a_use_child_that_requires_an_input_on_electricity() {
    if !e2e_electricity_enabled() {
        eprintln!("skipping: OSI_E2E_ELECTRICITY not set or electricity not on PATH");
        return;
    }
    watched_and_attached_run("electricity");
}
