//! A PTY test for issue #870: `osi watch` follows a new run that
//! starts in the directory it is watching. Runs a short document
//! directly under the engine (no `osi` wrapper, same pattern as
//! `e2e_tui_pty_shapes_attach.rs`), into one run directory, with
//! `osi watch` on that directory from before the first run until
//! after the second: the second run's own counter, rows and header
//! must be its own, never the first's. A second check reruns the
//! same shape with the first engine stopped (never ending) before
//! the second starts. Gated like `e2e_tui_pty_shapes.rs`:
//! `OSI_E2E_COF=1`/`OSI_E2E_ELECTRICITY=1`, except the check that
//! writes its run directory by hand, which needs no engine.

mod support;

use std::fs::File;
use std::io::Read;
use std::os::fd::{FromRawFd, IntoRawFd};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use oscilloscope_core::history;
use support::{
    DrainedPty, ELECTRICITY_CONFIG, SCRIPTED_CONFIG, TestHome, assert_no_leftover_process,
    e2e_electricity_enabled, e2e_enabled, open_pty, osi_command, patient, resize_pty, send_bytes,
    show_the_tape, spawn_osi_on_pty, wait_for_step_start, wait_with_timeout, write_doc,
};

/// [`support::wait_for_screen`], but replayed at this file's own
/// 187x61 (the size every PTY here is actually resized to) rather
/// than that helper's hard-coded 200x60 -- a mismatched replay size
/// can lay a cursor-positioned write out at the wrong cell.
fn wait_for_screen(
    captured_buf: &DrainedPty,
    timeout: Duration,
    done: impl Fn(&str) -> bool,
) -> String {
    let timeout = patient(timeout);
    let deadline = Instant::now() + timeout;
    loop {
        let whole = captured_buf.lock().unwrap().clone();
        let screen = support::screen_grid(support::complete_frames(&whole), 187, 61).join("\n");
        if done(&screen) {
            return screen;
        }
        if Instant::now() >= deadline {
            panic!("screen never matched within {timeout:?}; screen:\n{screen}");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Waits for *captured_buf*'s own background drain thread to stop
/// reading -- the process on the other end of the pty/pipe has
/// already exited by the time a caller reaches this (`wait_with_
/// timeout` already returned), but that thread's own last read can
/// still land after this point; reading the buffer straight away
/// risks missing whatever bytes were in flight at that exact moment.
fn wait_for_drain_to_stop(captured_buf: &DrainedPty, timeout: Duration) {
    let timeout = patient(timeout);
    let deadline = Instant::now() + timeout;
    loop {
        if captured_buf.stop_reason().is_some() {
            return;
        }
        if Instant::now() >= deadline {
            panic!("the drain thread never stopped reading within {timeout:?}");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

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

/// The run that gets stopped in `--log`/`--glance`'s own check that
/// a run replaced while it is still going never leaks an ended
/// effect of its own into the one that replaces it: `quick` ends
/// fast, giving this run at least one ended effect before it's
/// stopped (without it, the run being replaced never ends anything
/// at all, and a count of the second run's own ended effects that
/// happened to include the first run's -- never fixed to reset
/// between them -- would read the same either way). `step_a`'s own
/// minute-long sleep is never meant to finish -- this run is always
/// the one the test stops outright, not merely the one it outlasts,
/// unlike `DOC`'s own 6s, which depended on outlasting everything
/// the test did before stopping it; under load, that margin was not
/// always there.
const DOC_REPLACED_WHILE_RUNNING: &str = "\
effects:
  - type: tool
    name: quick
    provider: shell
    params: {command: echo, args: [\"go\"], allowed_commands: [echo]}
  - type: tool
    name: step_a
    provider: shell
    params: {command: sleep, args: [\"60\"], allowed_commands: [sleep]}
  - type: tool
    name: step_b
    provider: shell
    params: {command: echo, args: [\"done\"], allowed_commands: [echo]}
";

/// [`DOC_REPLACED_WHILE_RUNNING`]'s own replacement, for the second
/// engine in that same check: the same shape (so the second run's
/// own `quick` is the same step `DOC_REPLACED_WHILE_RUNNING`'s own
/// `quick` would collide with, if the model were never reset), but
/// with a `step_a` that actually finishes -- this run is the one the
/// test lets run to completion.
const DOC_REPLACEMENT: &str = "\
effects:
  - type: tool
    name: quick
    provider: shell
    params: {command: echo, args: [\"go\"], allowed_commands: [echo]}
  - type: tool
    name: step_a
    provider: shell
    params: {command: sleep, args: [\"1\"], allowed_commands: [sleep]}
  - type: tool
    name: step_b
    provider: shell
    params: {command: echo, args: [\"done\"], allowed_commands: [echo]}
";

/// [`DOC_REPLACEMENT`] with a `step_a` that runs until the test creates
/// `release` (at most 60 s) instead of for one second: the test, not a
/// `sleep`, decides when the second run ends, so a watch that has to be
/// seen showing it running has as long as it needs to draw it.
fn doc_replacement_held(release: &Path) -> String {
    format!(
        "\
effects:
  - type: tool
    name: quick
    provider: shell
    params: {{command: echo, args: [\"go\"], allowed_commands: [echo]}}
  - type: tool
    name: step_a
    provider: shell
    params: {{command: sh, args: [\"-c\", \"i=0; while [ ! -f '{}' ] && [ $i -lt 600 ]; do sleep 0.1; i=$((i+1)); done\"], allowed_commands: [sh]}}
  - type: tool
    name: step_b
    provider: shell
    params: {{command: echo, args: [\"done\"], allowed_commands: [echo]}}
",
        release.display()
    )
}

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
    let timeout = patient(timeout);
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
    let timeout = patient(timeout);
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

fn write_fixture(
    engine: &str,
    work: &Path,
    doc_text: &str,
) -> (std::path::PathBuf, std::path::PathBuf) {
    let doc = write_doc(work, "do.yml", doc_text);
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
    let (doc, config) = write_fixture(engine, work.path(), DOC);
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

    let status1 = wait_with_timeout(engine1, Duration::from_secs(30));
    assert!(
        status1.success(),
        "the first engine run should exit 0, got {status1:?}"
    );
    show_the_tape(&mut master, &captured_buf);
    wait_for_run_end(&events_path, Duration::from_secs(10));
    // The first run's own end, with its step_b row finished. osi
    // writes a frame in several pieces, so every wait here is for
    // all of what it reads off the screen at once -- a screen caught
    // between two pieces has the new header over the frame before
    // it.
    wait_for_screen(&captured_buf, Duration::from_secs(15), |s| {
        s.contains("Ended")
            && effects_counter(s) == Some((3, 3))
            && s.lines()
                .any(|l| l.contains("step_b") && l.contains('\u{2713}'))
    });

    let run1_id = run_start_id(&events_path).expect("the first run must have a run_start");

    // The second run starts in the same directory while osi keeps
    // watching -- the engine truncates events.jsonl and state.live.json
    // and writes a fresh run_start.
    let engine2 = spawn_engine(engine, &home, &doc, &config, run_dir.path());
    wait_for_a_different_run_start(&events_path, &run1_id, Duration::from_secs(30));
    wait_for_step_start(&events_path, "prime.step_a", Duration::from_secs(30));
    // Caught mid-flight: step_a is running again, step_b has not
    // started yet this run -- `DOC`'s own 6s sleep on step_a makes
    // this a comfortably wide window. The screen must come to read
    // Running with a counter short of its total (never the first
    // run's 3/3) and no finished step_b row left over from the first
    // run -- all three on one screen, since the header alone can be
    // the first piece of a frame whose counter and rows are still
    // the frame before it.
    wait_for_screen(&captured_buf, Duration::from_secs(15), |s| {
        s.contains("\u{25cf} Running")
            && effects_counter(s).is_some_and(|(count, total)| count < total)
            && s.lines()
                .find(|l| l.contains("step_b"))
                .is_none_or(|row| !row.contains('\u{2713}'))
    });

    // The tick that switched pushes the new run's own lines after
    // clearing the buffers they land in, not before -- the Story
    // (screen `2`, Flow) must already hold the second run's own
    // `run started` line (the Story shows a name, never the raw
    // `run_id`), and never the first run's own. Pushed before the
    // clear instead, both would be gone: the first run's own
    // backlog, wiped along with the very line the switch itself just
    // added.
    send_bytes(&mut master, b"2");
    let story_screen = wait_for_screen(&captured_buf, Duration::from_secs(15), |s| {
        s.contains("run started")
    });
    assert_eq!(
        story_screen.matches("run started").count(),
        1,
        "the story must hold exactly the second run's own run started line, never the first run's: {story_screen}"
    );
    send_bytes(&mut master, b"0");
    wait_for_screen(&captured_buf, Duration::from_secs(15), |s| {
        effects_counter(s).is_some()
    });

    let status2 = wait_with_timeout(engine2, Duration::from_secs(30));
    assert!(
        status2.success(),
        "the second engine run should exit 0, got {status2:?}"
    );
    wait_for_run_end(&events_path, Duration::from_secs(10));
    wait_for_screen(&captured_buf, Duration::from_secs(15), |s| {
        s.contains("Ended") && effects_counter(s) == Some((3, 3))
    });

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
    let (doc, config) = write_fixture(engine, work.path(), DOC);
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

    show_the_tape(&mut master, &captured_buf);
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
    wait_for_screen(&captured_buf, Duration::from_secs(15), |s| {
        s.contains("\u{25cf} Running")
    });

    let status2 = wait_with_timeout(engine2, Duration::from_secs(30));
    assert!(
        status2.success(),
        "the second engine run should exit 0, got {status2:?}"
    );
    wait_for_run_end(&events_path, Duration::from_secs(10));
    wait_for_screen(&captured_buf, Duration::from_secs(15), |s| {
        s.contains("Ended") && effects_counter(s) == Some((3, 3))
    });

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

/// [`support::wait_for_screen`]'s own counterpart for a plain,
/// non-TTY stream: polls the raw bytes accumulated so far, with no
/// grid replay at all, since `--log`'s own output is a plain append-
/// only stream, never a redrawn screen.
fn wait_for_stdout(
    captured_buf: &DrainedPty,
    timeout: Duration,
    done: impl Fn(&str) -> bool,
) -> String {
    let timeout = patient(timeout);
    let deadline = Instant::now() + timeout;
    loop {
        let text = String::from_utf8_lossy(&captured_buf.lock().unwrap()).into_owned();
        if done(&text) {
            return text;
        }
        if Instant::now() >= deadline {
            panic!("osi watch --log's own stdout never matched within {timeout:?}:\n{text}");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// `osi watch <dir> --log` follows a run that replaces one still
/// going, the same way the TUI does, when the switch (a fresh
/// `run_start`, or the live state's own run id changing) is
/// observed before the replaced run's own pid goes away -- the only
/// order this is ever reachable in, since a plain watch exits the
/// moment it notices that pid is gone with nothing left to follow.
fn check_plain_log_follows_a_replacement_still_going(engine: &str) {
    let home = TestHome::new();
    let work = tempfile::tempdir().unwrap();
    let run_dir = tempfile::tempdir().unwrap();
    let (doc, config) = write_fixture(engine, work.path(), DOC_REPLACED_WHILE_RUNNING);
    let doc2 = write_doc(work.path(), "do2.yml", DOC_REPLACEMENT);
    let events_path = run_dir.path().join("events.jsonl");

    let engine1 = spawn_engine(engine, &home, &doc, &config, run_dir.path());
    wait_for_step_start(&events_path, "prime.step_a", Duration::from_secs(30));

    let mut watch = osi_command(&home);
    watch
        .arg("watch")
        .arg(run_dir.path())
        .arg("--plan")
        .arg(&doc2)
        .arg("--log");
    let mut child = watch.spawn().expect("spawn osi watch --log");
    let stdout = child.stdout.take().expect("piped stdout");
    // SAFETY: `into_raw_fd` hands this descriptor to the new `File`
    // outright; `stdout` is never used again once it's been taken.
    let stdout_file = unsafe { File::from_raw_fd(stdout.into_raw_fd()) };
    let captured_buf = support::drain_continuously(stdout_file);
    // Drained on its own thread and discarded, same reasoning as
    // `wait_with_timeout_capturing_stdout`'s own stderr handling: an
    // unread pipe can fill and block osi's own write to it forever.
    let mut stderr_pipe = child.stderr.take().expect("piped stderr");
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stderr_pipe.read_to_end(&mut buf);
    });

    let run1_id = run_start_id(&events_path).expect("the first run must have a run_start");
    wait_for_stdout(&captured_buf, Duration::from_secs(15), |text| {
        text.contains("run started")
    });

    // The second engine starts in the same directory while the
    // first is still going -- osi must observe the switch before
    // anything notices the first engine's own pid is gone. It runs
    // `doc2`, never `doc`: `doc`'s own `step_a` is never meant to
    // finish, and this run needs to.
    let engine2 = spawn_engine(engine, &home, &doc2, &config, run_dir.path());
    let run2_id = wait_for_a_different_run_start(&events_path, &run1_id, Duration::from_secs(30));
    let text = wait_for_stdout(&captured_buf, Duration::from_secs(15), |text| {
        text.matches("run started").count() >= 2
    });
    let marker_positions: Vec<_> = text.match_indices("run started").collect();
    assert_eq!(
        marker_positions.len(),
        2,
        "expected exactly two run-started lines:\n{text}"
    );
    let (second_at, _) = marker_positions[1];
    assert!(
        text[second_at..].contains(&run2_id),
        "the second run started line must name the second run's own id:\n{text}"
    );

    // Stopped only now that the switch has already been observed --
    // left running any longer would mean two engines writing the
    // very same --events/--out/--live-state paths at once.
    let engine1_pid = engine1.id();
    unsafe {
        libc::kill(engine1_pid as i32, libc::SIGKILL);
    }
    let _ = wait_with_timeout(engine1, Duration::from_secs(10));

    let status2 = wait_with_timeout(engine2, Duration::from_secs(30));
    assert!(
        status2.success(),
        "the second engine run should exit 0, got {status2:?}"
    );
    wait_for_run_end(&events_path, Duration::from_secs(10));

    let status = wait_with_timeout(child, Duration::from_secs(20));
    assert!(
        status.success(),
        "osi watch --log should exit 0 once the second run ends, got {status:?}"
    );

    wait_for_drain_to_stop(&captured_buf, Duration::from_secs(5));
    let text = String::from_utf8_lossy(&captured_buf.lock().unwrap()).into_owned();
    assert!(
        text[second_at..].contains("step_b"),
        "the second run's own lines must print after its own run started line:\n{text}"
    );

    // Only a switch resets the model for the second run -- without
    // one, the first run's own `quick` (ended before it was stopped)
    // would still be sitting in it, and the second run's own full
    // pass over the very same step would read as its second one.
    let records = history::read_all_records(&home.path().join("history"));
    assert_eq!(
        records.len(),
        1,
        "the replaced run, which never ended, must get no history entry of its own: {records:?}"
    );
    let quick = records[0].steps.get("quick").unwrap_or_else(|| {
        panic!("the second run's own entry must have a quick step: {records:?}")
    });
    assert_eq!(
        quick.passes, 1,
        "quick's own pass must be the second run's only, never the first run's added in: {records:?}"
    );

    assert_no_leftover_process(work.path());
}

#[test]
fn osi_watch_log_follows_a_run_that_replaces_one_still_going() {
    if !e2e_enabled() {
        eprintln!("skipping: OSI_E2E_COF not set or cof not on PATH");
        return;
    }
    check_plain_log_follows_a_replacement_still_going("cof");
}

#[test]
fn osi_watch_log_follows_a_run_that_replaces_one_still_going_on_electricity() {
    if !e2e_electricity_enabled() {
        eprintln!("skipping: OSI_E2E_ELECTRICITY not set or electricity not on PATH");
        return;
    }
    check_plain_log_follows_a_replacement_still_going("electricity");
}

/// The glance line's own status word (`running`/`ok`/...) followed
/// by its elapsed time, e.g. `"running 1.2s"` -> `Some(1.2)`.
fn glance_elapsed_seconds(screen: &str, status_word: &str) -> Option<f64> {
    let idx = screen.find(status_word)?;
    let rest = screen[idx + status_word.len()..].trim_start();
    let token = rest.split_whitespace().next()?;
    token.strip_suffix('s').and_then(|s| s.parse::<f64>().ok())
}

/// `osi watch <dir> --glance` follows a second run started in the
/// same directory: the rewritten-in-place line drops back to
/// `running`, with its own elapsed time measured from the second
/// run's own start rather than accumulated since the first, once
/// the second run has started.
fn check_glance_follows_a_second_run(engine: &str) {
    let home = TestHome::new();
    let work = tempfile::tempdir().unwrap();
    let run_dir = tempfile::tempdir().unwrap();
    let (doc, config) = write_fixture(engine, work.path(), DOC_REPLACED_WHILE_RUNNING);
    let release = work.path().join("release");
    let doc2 = write_doc(work.path(), "do2.yml", &doc_replacement_held(&release));
    let events_path = run_dir.path().join("events.jsonl");

    // `--glance`'s own loop exits the moment the run it's watching
    // ends (same narrowing as `--log`'s), so the switch is only ever
    // reachable while the first engine is still going -- the second
    // engine must start, and be observed, before the first engine
    // exits, same ordering as `check_plain_log_follows_a_replacement_
    // still_going`.
    let engine1 = spawn_engine(engine, &home, &doc, &config, run_dir.path());
    wait_for_step_start(&events_path, "prime.step_a", Duration::from_secs(30));

    let (master, slave_path) = open_pty();
    resize_pty(&slave_path, 187, 61);
    // Kept alive for this whole function -- dropping the pty master
    // early would close the slave end out from under `osi` too.
    let _master = master.try_clone().expect("dup the pty master");
    let captured_buf = support::drain_continuously(master);
    let osi_child = spawn_osi_on_pty(
        &home,
        &slave_path,
        &[
            std::ffi::OsStr::new("watch"),
            run_dir.path().as_os_str(),
            std::ffi::OsStr::new("--plan"),
            doc2.as_os_str(),
            std::ffi::OsStr::new("--glance"),
        ],
    );

    // Waits for the first run's own elapsed time to climb past 3s
    // before the second engine ever starts -- a wide enough gap that
    // the second run's own, freshly reset elapsed time (checked
    // below) can never be mistaken for one merely still accumulating
    // off the first run's own start.
    wait_for_screen(&captured_buf, Duration::from_secs(15), |s| {
        s.contains("running ") && glance_elapsed_seconds(s, "running").is_some_and(|e| e >= 3.0)
    });

    let run1_id = run_start_id(&events_path).expect("the first run must have a run_start");

    // `doc2`, never `doc`: `doc`'s own `step_a` is never meant to
    // finish, and this run needs to.
    let engine2 = spawn_engine(engine, &home, &doc2, &config, run_dir.path());
    wait_for_a_different_run_start(&events_path, &run1_id, Duration::from_secs(30));
    wait_for_step_start(&events_path, "prime.step_a", Duration::from_secs(30));
    wait_for_screen(&captured_buf, Duration::from_secs(15), |s| {
        // The first run's line read at least 3 s above and only grows, so
        // anything under 3 s is the second run's own.
        s.contains("running ") && glance_elapsed_seconds(s, "running").is_some_and(|e| e < 3.0)
    });
    std::fs::write(&release, b"").expect("release the second run's step_a");

    // Stopped only now that the switch has already been observed --
    // left running any longer would mean two engines writing the
    // very same --events/--out/--live-state paths at once.
    let engine1_pid = engine1.id();
    unsafe {
        libc::kill(engine1_pid as i32, libc::SIGKILL);
    }
    let _ = wait_with_timeout(engine1, Duration::from_secs(10));

    let status2 = wait_with_timeout(engine2, Duration::from_secs(30));
    assert!(
        status2.success(),
        "the second engine run should exit 0, got {status2:?}"
    );
    wait_for_run_end(&events_path, Duration::from_secs(10));
    let status = wait_with_timeout(osi_child, Duration::from_secs(20));
    assert!(status.success(), "osi should exit 0, got {status:?}");
    // A pty master's own read, on this platform, never reports EOF
    // just because the only process holding its slave open has
    // exited (confirmed directly: a trivial child on a bare pty,
    // with no extra master-side descriptor of its own, still leaves
    // the master blocked on read forever) -- `wait_for_drain_to_stop`
    // would never return here. Waiting for the text this assertion
    // already needs, the same way every other read of this buffer
    // in this file does, is this file's own answer to the exact same
    // race: osi exiting doesn't mean this thread's own last read of
    // its output has already landed in the buffer.
    let final_screen =
        wait_for_screen(&captured_buf, Duration::from_secs(5), |s| s.contains("ok "));
    assert!(
        final_screen.contains("ok "),
        "the second run must end ok too:\n{final_screen}"
    );

    // Only a switch resets the model for the second run -- without
    // one, the first run's own `quick` (ended before it was stopped)
    // would still be sitting in it, and the second run's own full
    // pass over the very same step would read as its second one.
    let records = history::read_all_records(&home.path().join("history"));
    assert_eq!(
        records.len(),
        1,
        "the replaced run, which never ended, must get no history entry of its own: {records:?}"
    );
    let quick = records[0].steps.get("quick").unwrap_or_else(|| {
        panic!("the second run's own entry must have a quick step: {records:?}")
    });
    assert_eq!(
        quick.passes, 1,
        "quick's own pass must be the second run's only, never the first run's added in: {records:?}"
    );

    assert_no_leftover_process(work.path());
}

#[test]
fn osi_watch_glance_follows_a_second_run_in_the_same_directory() {
    if !e2e_enabled() {
        eprintln!("skipping: OSI_E2E_COF not set or cof not on PATH");
        return;
    }
    check_glance_follows_a_second_run("cof");
}

#[test]
fn osi_watch_glance_follows_a_second_run_in_the_same_directory_on_electricity() {
    if !e2e_electricity_enabled() {
        eprintln!("skipping: OSI_E2E_ELECTRICITY not set or electricity not on PATH");
        return;
    }
    check_glance_follows_a_second_run("electricity");
}

/// A run's final state as both engines write it, for a run named
/// *run_id* that ended with *error*.
fn final_state_of(run_id: &str, error: Option<&str>) -> String {
    let now = chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string();
    let error = error.map(|message| serde_json::json!({"type": "ToolError", "message": message}));
    serde_json::json!({
        "_run_id": run_id,
        "prime": {"meta": {"created_at": now, "completed_at": now, "error": error}},
        "runtime": {"last_run": {
            "run_id": run_id,
            "started_at": now,
            "completed_at": now,
            "document_hash": "h1",
        }},
    })
    .to_string()
}

/// Issue #970: an engine writes `--out` last, so a run can end with an
/// earlier run's `state.json` still in the directory. The finished
/// screen and the run-end line are the followed run's all the same.
/// The files are written by hand, with this process as the engine, so
/// that moment lasts for as long as the test needs it.
#[test]
fn osi_watch_shows_the_run_it_followed_over_an_earlier_runs_state_json() {
    let home = TestHome::new();
    let work = tempfile::tempdir().unwrap();
    let run_dir = tempfile::tempdir().unwrap();
    let doc = write_doc(work.path(), "do.yml", DOC);
    let now = chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string();
    let run_start = serde_json::json!({
        "v": 1, "seq": 0, "ts": now, "ev": "run_start", "run_id": "run-2",
        "orchestration": "do.yml", "pid": std::process::id(), "engine": "electricity 0.1.0",
    });
    let run_end = serde_json::json!({
        "v": 1, "seq": 1, "ts": now, "ev": "run_end", "ok": true, "error": null, "signal": null,
    });
    std::fs::write(
        run_dir.path().join("state.json"),
        final_state_of("run-1", Some("boom")),
    )
    .unwrap();
    std::fs::write(
        run_dir.path().join("state.live.json"),
        final_state_of("run-2", None),
    )
    .unwrap();
    std::fs::write(
        run_dir.path().join("events.jsonl"),
        format!("{run_start}\n{run_end}\n"),
    )
    .unwrap();

    let (mut master, slave_path) = open_pty();
    resize_pty(&slave_path, 187, 61);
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
    wait_for_screen(&captured_buf, Duration::from_secs(15), |s| {
        s.contains("Ended")
    });
    send_bytes(&mut master, b"2");
    let story = wait_for_screen(&captured_buf, Duration::from_secs(15), |s| {
        s.contains("run started")
    });
    assert!(
        story
            .lines()
            .any(|l| l.contains("\u{25a0} run ") && l.contains("  ok")),
        "the story's run-end line must be the followed run's: {story}"
    );

    send_bytes(&mut master, b"q");
    let status = wait_with_timeout(osi_child, Duration::from_secs(20));
    assert!(status.success(), "osi should exit 0, got {status:?}");
    let records = history::read_all_records(&home.path().join("history"));
    let run_ids: Vec<&str> = records.iter().map(|r| r.run_id.as_str()).collect();
    assert_eq!(run_ids, ["run-2"]);
}
