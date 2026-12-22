//! PTY tests for the screen a run opens on (issue #956): its Flow, with
//! no other screen drawn ahead of it. Below 80 columns that is the Tape,
//! and the Flow once the terminal is wide enough, on a finished run too,
//! where a resize is all there is to draw for. Run against both engines, gated the same way `e2e_tui_pty.rs` is:
//! `OSI_E2E_COF=1`/`OSI_E2E_ELECTRICITY=1` with `cof`/`electricity`
//! on `PATH`.

mod support;

use std::ffi::OsStr;
use std::process::Stdio;
use std::time::{Duration, Instant};

use support::{
    DrainedPty, ELECTRICITY_CONFIG, TestHome, assert_no_leftover_process, e2e_electricity_enabled,
    e2e_enabled, open_pty, osi_command, resize_pty, send_bytes, spawn_osi_on_pty, wait_for_screen,
    wait_with_timeout, write_doc,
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

/// Ends on its own, once `osi watch` has had time to draw it running.
const SHORT_DOC: &str = "\
effects:
  - type: tool
    name: wait
    provider: shell
    params: {command: sleep, args: [\"4\"], allowed_commands: [sleep]}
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

/// Waits until osi has written nothing for a second: a finished run
/// whose last frame is drawn.
fn wait_until_quiet(captured_buf: &DrainedPty) {
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut seen = captured_buf.lock().unwrap().len();
    let mut since = Instant::now();
    while since.elapsed() < Duration::from_secs(1) {
        assert!(Instant::now() < deadline, "osi never stopped drawing");
        std::thread::sleep(Duration::from_millis(50));
        let len = captured_buf.lock().unwrap().len();
        if len != seen {
            seen = len;
            since = Instant::now();
        }
    }
}

/// The screen after each complete frame (`CSI ? 2026 h`...`l`) that ends
/// past the first `from` bytes of `captured`.
fn screens_after(captured: &[u8], from: usize) -> Vec<String> {
    const FRAME_END: &[u8] = b"\x1b[?2026l";
    (from..captured.len())
        .filter(|&end| captured[from..=end].ends_with(FRAME_END))
        .map(|end| support::screen_grid(&captured[..=end], 200, 60).join("\n"))
        .collect()
}

/// A run that ends while the terminal is 70 columns wide shows its Flow
/// once widened to 100, and its Tape once narrowed again, no key sent,
/// and no other frame, an empty one included, ahead of either.
fn check_a_finished_run(engine: &str, watched: bool) {
    let home = TestHome::new();
    let work = tempfile::tempdir().unwrap();
    let out_dir = tempfile::tempdir().unwrap();
    let doc = write_doc(work.path(), "do.yml", SHORT_DOC);
    let config = write_doc(work.path(), "config.json", ELECTRICITY_CONFIG);
    let run_args = [
        doc.as_os_str(),
        config.as_os_str(),
        OsStr::new("--engine"),
        OsStr::new(engine),
        OsStr::new("--out-dir"),
        out_dir.path().as_os_str(),
    ];

    let (mut master, slave_path) = open_pty();
    resize_pty(&slave_path, 70, 30);
    let captured_buf = support::drain_continuously(master.try_clone().expect("dup the pty master"));
    let (osi, launcher) = if watched {
        let launcher = osi_command(&home)
            .current_dir(work.path())
            .args(run_args)
            .arg("--log")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn osi --log");
        let watch_args = [OsStr::new("watch"), out_dir.path().as_os_str()];
        let osi = spawn_osi_on_pty(&home, &slave_path, &watch_args);
        (osi, Some(launcher))
    } else {
        (spawn_osi_on_pty(&home, &slave_path, &run_args), None)
    };
    wait_for_screen(&captured_buf, Duration::from_secs(60), |s| {
        s.contains(TAPE) && s.contains("Running")
    });
    wait_for_screen(&captured_buf, Duration::from_secs(60), |s| {
        s.contains(TAPE) && s.contains("Run Ended")
    });
    wait_until_quiet(&captured_buf);

    for (columns, shown, other) in [(100, FLOW, TAPE), (70, TAPE, FLOW)] {
        let before = captured_buf.lock().unwrap().len();
        resize_pty(&slave_path, columns, 30);
        // The kernel signals a terminal's own processes; this osi has no
        // controlling terminal (`spawn_osi_on_pty`), and a finished run
        // redraws for nothing else.
        let sent = unsafe { libc::kill(osi.id() as i32, libc::SIGWINCH) };
        assert_eq!(sent, 0, "SIGWINCH to osi");
        let is_right = |s: &str| s.contains(shown) && !s.contains(other) && s.contains("wait");
        wait_for_screen(&captured_buf, Duration::from_secs(10), is_right);
        wait_until_quiet(&captured_buf);
        let captured = captured_buf.lock().unwrap().clone();
        let screens = screens_after(&captured, before);
        assert!(!screens.is_empty(), "no frame at {columns} columns");
        for (n, screen) in screens.iter().enumerate() {
            assert!(
                is_right(screen),
                "frame {} of {} at {columns} columns isn't the one with {shown:?}:\n{screen}",
                n + 1,
                screens.len()
            );
        }
        let since = &captured[before..];
        assert!(
            !since
                .windows(other.len())
                .any(|bytes| bytes == other.as_bytes()),
            "expected no frame with {other:?} at {columns} columns; got:\n{:?}",
            String::from_utf8_lossy(since)
        );
    }

    send_bytes(&mut master, b"q");
    let status = wait_with_timeout(osi, Duration::from_secs(20));
    assert!(status.success(), "osi should exit 0, got {status:?}");
    if let Some(launcher) = launcher {
        let status = wait_with_timeout(launcher, Duration::from_secs(20));
        assert!(status.success(), "osi --log should exit 0, got {status:?}");
    }
    assert_no_leftover_process(work.path());
}

#[test]
fn a_finished_run_shows_its_flow_once_widened_and_its_tape_once_narrowed() {
    if !e2e_enabled() {
        eprintln!("skipping: OSI_E2E_COF not set or cof not on PATH");
        return;
    }
    check_a_finished_run("cof", false);
}

#[test]
fn a_finished_run_shows_its_flow_once_widened_and_its_tape_once_narrowed_on_electricity() {
    if !e2e_electricity_enabled() {
        eprintln!("skipping: OSI_E2E_ELECTRICITY not set or electricity not on PATH");
        return;
    }
    check_a_finished_run("electricity", false);
}

#[test]
fn a_finished_watched_run_shows_its_flow_once_widened_and_its_tape_once_narrowed() {
    if !e2e_enabled() {
        eprintln!("skipping: OSI_E2E_COF not set or cof not on PATH");
        return;
    }
    check_a_finished_run("cof", true);
}

#[test]
fn a_finished_watched_run_shows_its_flow_once_widened_and_its_tape_once_narrowed_on_electricity() {
    if !e2e_electricity_enabled() {
        eprintln!("skipping: OSI_E2E_ELECTRICITY not set or electricity not on PATH");
        return;
    }
    check_a_finished_run("electricity", true);
}
