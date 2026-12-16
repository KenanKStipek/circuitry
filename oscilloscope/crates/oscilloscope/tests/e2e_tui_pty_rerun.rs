//! A PTY test for issue #870: `osi watch` follows a new run that
//! starts in the directory it is watching. Runs a short document
//! directly under the engine (no `osi` wrapper, same pattern as
//! `e2e_tui_pty_shapes_attach.rs`), into one run directory, with
//! `osi watch` on that directory from before the first run until
//! after the second: the second run's own counter, rows and header
//! must be its own, never the first's. A second check reruns the
//! same shape with the first engine stopped (never ending) before
//! the second starts. Gated like `e2e_tui_pty_shapes.rs`:
//! `OSI_E2E_COF=1`/`OSI_E2E_ELECTRICITY=1`.

mod support;

use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use oscilloscope_core::history;
use support::{
    ELECTRICITY_CONFIG, SCRIPTED_CONFIG, TestHome, assert_no_leftover_process,
    e2e_electricity_enabled, e2e_enabled, open_pty, resize_pty, send_bytes, spawn_osi_on_pty,
    wait_for_screen, wait_for_step_start, wait_with_timeout, write_doc,
};

/// Two quick tool steps: `step_a` stays running for long enough
/// (6s) that a second run's own early screen -- caught right after
/// its own `step_a` starts, before its own `step_b` ever does -- is
/// never a coin flip with real engine startup time (`osi`'s own,
/// spawned fresh for every test here, included), and `step_b`'s own
/// row, finished only once each run's own `step_a` has, is what
/// proves nothing of a replaced run's own finished rows survives.
const DOC: &str = "\
effects:
  - type: tool
    name: step_a
    provider: shell
    params: {command: sleep, args: [\"6\"], allowed_commands: [sleep]}
  - type: tool
    name: step_b
    provider: shell
    params: {command: echo, args: [\"done\"], allowed_commands: [echo]}
";

fn engine_command(engine: &str, home: &TestHome, doc: &Path, config: &Path) -> Command {
    let mut cmd = if engine == "cof" {
        let mut cmd = Command::new("cof");
        cmd.arg("run")
            .arg(doc)
            .arg("--config")
            .arg(config)
            .arg("--quiet");
        cmd
    } else {
        let mut cmd = Command::new("electricity");
        cmd.arg(config).arg(doc);
        cmd
    };
    cmd.env("HOME", home.path())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    for key in [
        "OPENAI_API_KEY",
        "ANTHROPIC_API_KEY",
        "CYBERDINER_TOKEN",
        "CYBERDINER_EXPO_URL",
    ] {
        cmd.env_remove(key);
    }
    cmd
}

/// Spawns *engine* against `run_dir`'s own `--out`/`--events`/
/// `--live-state` -- the same ones every spawn into this run
/// directory shares, truncated and rewritten by each fresh one
/// (DESIGN.md §1.1).
fn spawn_engine(engine: &str, home: &TestHome, doc: &Path, config: &Path, run_dir: &Path) -> Child {
    engine_command(engine, home, doc, config)
        .arg("--live-state")
        .arg(run_dir.join("state.live.json"))
        .arg("--out")
        .arg(run_dir.join("state.json"))
        .arg("--events")
        .arg(run_dir.join("events.jsonl"))
        .spawn()
        .expect("spawn the engine")
}

/// The first `run_start` event's own `run_id` carried in
/// *events_path* right now, or `None`.
fn run_start_id(events_path: &Path) -> Option<String> {
    let text = std::fs::read_to_string(events_path).ok()?;
    text.lines().find_map(|line| {
        let v: serde_json::Value = serde_json::from_str(line).ok()?;
        if v.get("ev").and_then(|e| e.as_str()) == Some("run_start") {
            v.get("run_id").and_then(|r| r.as_str()).map(str::to_string)
        } else {
            None
        }
    })
}

/// Polls *events_path* until a `run_start` names a run other than
/// *previous_run_id*, bounded at *timeout* -- never merely a `start`
/// at some known path, which a second engine's own fresh process can
/// race (`events_path` may still hold the *previous* run's own
/// matching line for a moment after the new engine is spawned but
/// before it has truncated the file).
fn wait_for_a_different_run_start(
    events_path: &Path,
    previous_run_id: &str,
    timeout: Duration,
) -> String {
    let start = Instant::now();
    loop {
        if let Ok(text) = std::fs::read_to_string(events_path) {
            for line in text.lines() {
                let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else {
                    continue;
                };
                if v.get("ev").and_then(|e| e.as_str()) != Some("run_start") {
                    continue;
                }
                if let Some(id) = v.get("run_id").and_then(|r| r.as_str()) {
                    if id != previous_run_id {
                        return id.to_string();
                    }
                }
            }
        }
        if start.elapsed() > timeout {
            panic!(
                "{events_path:?} never carried a run_start other than {previous_run_id:?} within {timeout:?}"
            );
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Polls *events_path* until it carries a `run_end` line, bounded at
/// *timeout*.
fn wait_for_run_end(events_path: &Path, timeout: Duration) {
    let start = Instant::now();
    loop {
        if let Ok(text) = std::fs::read_to_string(events_path) {
            let ended = text.lines().any(|line| {
                serde_json::from_str::<serde_json::Value>(line)
                    .ok()
                    .and_then(|v| v.get("ev").and_then(|e| e.as_str()).map(str::to_string))
                    .as_deref()
                    == Some("run_end")
            });
            if ended {
                return;
            }
        }
        if start.elapsed() > timeout {
            panic!("{events_path:?} never carried a run_end event within {timeout:?}");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// The Tape's own bottom-line `N/M Effects` figure, or `None`.
fn effects_counter(screen: &str) -> Option<(u64, u64)> {
    for (idx, _) in screen.match_indices(" Effects") {
        let before = &screen[..idx];
        let Some(slash) = before.rfind('/') else {
            continue;
        };
        let start = before[..slash]
            .rfind(|c: char| !c.is_ascii_digit())
            .map_or(0, |i| i + 1);
        let (Ok(count), Ok(total)) = (
            before[start..slash].parse::<u64>(),
            before[slash + 1..].parse::<u64>(),
        ) else {
            continue;
        };
        return Some((count, total));
    }
    None
}

fn write_fixture(engine: &str, work: &Path) -> (std::path::PathBuf, std::path::PathBuf) {
    let doc = write_doc(work, "do.yml", DOC);
    let config = write_doc(
        work,
        "config.json",
        if engine == "cof" {
            SCRIPTED_CONFIG
        } else {
            ELECTRICITY_CONFIG
        },
    );
    (doc, config)
}

/// Acceptance criterion 1: two runs of the same document in a row
/// into one directory, with `osi watch` on it throughout -- during
/// and after the second run, the counter and the rows are the
/// second run's only, and the header reads Running, then Ended.
/// Acceptance criterion 3: history has one entry per run.
fn check_rerun(engine: &str) {
    let home = TestHome::new();
    let work = tempfile::tempdir().unwrap();
    let run_dir = tempfile::tempdir().unwrap();
    let (doc, config) = write_fixture(engine, work.path());
    let events_path = run_dir.path().join("events.jsonl");

    let engine1 = spawn_engine(engine, &home, &doc, &config, run_dir.path());
    wait_for_step_start(&events_path, "prime.step_a", Duration::from_secs(30));

    let (master, slave_path) = open_pty();
    resize_pty(&slave_path, 187, 61);
    let mut master = master;
    let captured_buf = support::drain_continuously(master.try_clone().expect("dup the pty master"));
    let osi_child = spawn_osi_on_pty(
        &home,
        &slave_path,
        &[
            std::ffi::OsStr::new("watch"),
            run_dir.path().as_os_str(),
            std::ffi::OsStr::new("--plan"),
            doc.as_os_str(),
        ],
    );

    let screen = || {
        let whole = captured_buf.lock().unwrap().clone();
        support::screen_grid(&whole, 187, 61).join("\n")
    };

    let status1 = wait_with_timeout(engine1, Duration::from_secs(30));
    assert!(
        status1.success(),
        "the first engine run should exit 0, got {status1:?}"
    );
    wait_for_run_end(&events_path, Duration::from_secs(10));
    wait_for_screen(&captured_buf, Duration::from_secs(15), |s| {
        s.contains("Ended")
    });
    std::thread::sleep(Duration::from_millis(300));
    let end_screen1 = screen();
    assert_eq!(
        effects_counter(&end_screen1),
        Some((3, 3)),
        "the first run must end at 3/3 effects:\n{end_screen1}"
    );
    assert!(
        end_screen1.contains("\u{2713}") && end_screen1.lines().any(|l| l.contains("step_b")),
        "the first run's own step_b must show finished:\n{end_screen1}"
    );

    let run1_id = run_start_id(&events_path).expect("the first run must have a run_start");

    // The second run starts in the same directory while osi keeps
    // watching -- the engine truncates events.jsonl and state.live.json
    // and writes a fresh run_start.
    let engine2 = spawn_engine(engine, &home, &doc, &config, run_dir.path());
    wait_for_a_different_run_start(&events_path, &run1_id, Duration::from_secs(30));
    wait_for_step_start(&events_path, "prime.step_a", Duration::from_secs(30));
    // Caught mid-flight: step_a is running again, step_b has not
    // started yet this run -- a window `step_a`'s own 2s sleep makes
    // comfortably wide.
    std::thread::sleep(Duration::from_millis(400));
    let mid_screen = screen();
    assert!(
        mid_screen.contains("\u{25cf} Running"),
        "the header must read Running once the second run has started:\n{mid_screen}"
    );
    if let Some((count, total)) = effects_counter(&mid_screen) {
        assert!(
            count < total,
            "the second run's own counter must not already read the first run's 3/3: {mid_screen}"
        );
    }
    let step_b_row = mid_screen.lines().find(|l| l.contains("step_b"));
    assert!(
        step_b_row.is_none_or(|row| !row.contains('\u{2713}')),
        "no finished row of the first run may be left once the second has started: {mid_screen}"
    );

    let status2 = wait_with_timeout(engine2, Duration::from_secs(30));
    assert!(
        status2.success(),
        "the second engine run should exit 0, got {status2:?}"
    );
    wait_for_run_end(&events_path, Duration::from_secs(10));
    wait_for_screen(&captured_buf, Duration::from_secs(15), |s| {
        s.contains("Ended")
    });
    std::thread::sleep(Duration::from_millis(300));
    let end_screen2 = screen();
    assert_eq!(
        effects_counter(&end_screen2),
        Some((3, 3)),
        "the second run must also end at 3/3 effects:\n{end_screen2}"
    );

    send_bytes(&mut master, b"q");
    let status = wait_with_timeout(osi_child, Duration::from_secs(20));
    assert!(status.success(), "osi should exit 0, got {status:?}");

    let records = history::read_all_records(&home.path().join("history"));
    assert_eq!(
        records.len(),
        2,
        "history must have one entry per ended run, got {records:?}"
    );
    assert_ne!(
        records[0].run_id, records[1].run_id,
        "the two history entries must name two different runs"
    );

    assert_no_leftover_process(work.path());
}

/// Acceptance criterion 2: a run that is replaced while it is still
/// running (the first engine stopped, a second started in the same
/// directory) -- `osi watch` follows the second, and the replaced
/// run, which never ended, gets no history entry of its own.
fn check_replaced_while_running(engine: &str) {
    let home = TestHome::new();
    let work = tempfile::tempdir().unwrap();
    let run_dir = tempfile::tempdir().unwrap();
    let (doc, config) = write_fixture(engine, work.path());
    let events_path = run_dir.path().join("events.jsonl");

    let engine1 = spawn_engine(engine, &home, &doc, &config, run_dir.path());
    wait_for_step_start(&events_path, "prime.step_a", Duration::from_secs(30));

    let (master, slave_path) = open_pty();
    resize_pty(&slave_path, 187, 61);
    let mut master = master;
    let captured_buf = support::drain_continuously(master.try_clone().expect("dup the pty master"));
    let osi_child = spawn_osi_on_pty(
        &home,
        &slave_path,
        &[
            std::ffi::OsStr::new("watch"),
            run_dir.path().as_os_str(),
            std::ffi::OsStr::new("--plan"),
            doc.as_os_str(),
        ],
    );

    let screen = || {
        let whole = captured_buf.lock().unwrap().clone();
        support::screen_grid(&whole, 187, 61).join("\n")
    };
    wait_for_screen(&captured_buf, Duration::from_secs(15), |s| {
        s.contains("\u{25cf} Running")
    });

    let run1_id = run_start_id(&events_path).expect("the first run must have a run_start");

    // The first engine is stopped -- SIGKILL, not a graceful
    // SIGTERM: a cancelled-but-written final state would itself be
    // an ended run, with a history entry of its own -- this test's
    // own point is a replacement with no final write of any kind,
    // never writing `run_end` nor reaching a completed state at all,
    // before the second engine starts in the same directory.
    let engine1_pid = engine1.id();
    unsafe {
        libc::kill(engine1_pid as i32, libc::SIGKILL);
    }
    let _ = wait_with_timeout(engine1, Duration::from_secs(10));

    let engine2 = spawn_engine(engine, &home, &doc, &config, run_dir.path());
    wait_for_a_different_run_start(&events_path, &run1_id, Duration::from_secs(30));
    wait_for_step_start(&events_path, "prime.step_a", Duration::from_secs(30));
    std::thread::sleep(Duration::from_millis(400));
    let mid_screen = screen();
    assert!(
        mid_screen.contains("\u{25cf} Running"),
        "osi must follow the second run once the first is replaced while still running:\n{mid_screen}"
    );

    let status2 = wait_with_timeout(engine2, Duration::from_secs(30));
    assert!(
        status2.success(),
        "the second engine run should exit 0, got {status2:?}"
    );
    wait_for_run_end(&events_path, Duration::from_secs(10));
    wait_for_screen(&captured_buf, Duration::from_secs(15), |s| {
        s.contains("Ended")
    });
    std::thread::sleep(Duration::from_millis(300));
    let end_screen2 = screen();
    assert_eq!(
        effects_counter(&end_screen2),
        Some((3, 3)),
        "the second run must end at 3/3 effects:\n{end_screen2}"
    );

    send_bytes(&mut master, b"q");
    let status = wait_with_timeout(osi_child, Duration::from_secs(20));
    assert!(status.success(), "osi should exit 0, got {status:?}");

    let records = history::read_all_records(&home.path().join("history"));
    assert_eq!(
        records.len(),
        1,
        "the replaced run, which never ended, must get no history entry of its own: {records:?}"
    );

    assert_no_leftover_process(work.path());
}

#[test]
fn osi_watch_follows_a_second_run_in_the_same_directory() {
    if !e2e_enabled() {
        eprintln!("skipping: OSI_E2E_COF not set or cof not on PATH");
        return;
    }
    check_rerun("cof");
}

#[test]
fn osi_watch_follows_a_second_run_in_the_same_directory_on_electricity() {
    if !e2e_electricity_enabled() {
        eprintln!("skipping: OSI_E2E_ELECTRICITY not set or electricity not on PATH");
        return;
    }
    check_rerun("electricity");
}

#[test]
fn osi_watch_follows_a_run_that_replaces_one_still_going() {
    if !e2e_enabled() {
        eprintln!("skipping: OSI_E2E_COF not set or cof not on PATH");
        return;
    }
    check_replaced_while_running("cof");
}

#[test]
fn osi_watch_follows_a_run_that_replaces_one_still_going_on_electricity() {
    if !e2e_electricity_enabled() {
        eprintln!("skipping: OSI_E2E_ELECTRICITY not set or electricity not on PATH");
        return;
    }
    check_replaced_while_running("electricity");
}
