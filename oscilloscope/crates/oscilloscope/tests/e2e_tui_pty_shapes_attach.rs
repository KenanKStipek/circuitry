//! A PTY test for issue #857's own late-attach rule: `osi watch`
//! attached to a run that is already well under way shows everything
//! the events file holds from before the attach -- the finished
//! rows with their clock time and duration, the `while` loop that
//! ended before the attach as a finished loop, and the effects
//! counter. Runs the reproduction document directly under the
//! engine (no `osi` wrapper), waits until both passes of the
//! `while` loop have ended, then starts `osi watch` pointed at that
//! run directory. Gated like `e2e_tui_pty_shapes.rs`:
//! `OSI_E2E_COF=1`/`OSI_E2E_ELECTRICITY=1`.

mod support;

use std::ffi::OsStr;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

use support::{
    TestHome, assert_no_leftover_process, e2e_electricity_enabled, e2e_enabled, open_pty,
    resize_pty, scripted_config, send_bytes, spawn_osi_on_pty, wait_for_screen,
    wait_for_step_start, wait_with_timeout, write_doc,
};

const DOC: &str = "\
adapter: scripted
model: scripted-model
interface:
  inputs:
    items: {type: array, default: [1, 2, 3]}
effects:
  - type: loop
    name: passes
    max_iterations: 6
    while:
      mode: cel
      expr: \"state.iter.count < 2\"
    body:
      - type: use
        name: pass
        path: gap-pass.yml
        outputs:
          said: {path: prime.ask.value}
  - type: loop
    name: items
    each: {in: \"input.items\", as: \"item\"}
    body:
      - type: tool
        name: nap
        provider: shell
        params: {command: sleep, args: [\"1\"], allowed_commands: [sleep]}
  - type: dynamic
    name: fan
    flow: tree
    effects:
      - {type: tool, name: a, provider: shell, params: {command: sleep, args: [\"3\"], allowed_commands: [sleep]}}
      - {type: tool, name: b, provider: shell, params: {command: sleep, args: [\"3\"], allowed_commands: [sleep]}}
      - {type: tool, name: c, provider: shell, params: {command: sleep, args: [\"3\"], allowed_commands: [sleep]}}
      - {type: tool, name: d, provider: shell, params: {command: sleep, args: [\"3\"], allowed_commands: [sleep]}}
finally:
  - type: use
    name: wrapup
    path: gap-wrapup.yml
";

const GAP_PASS: &str = "\
effects:
  - type: prompt
    name: ask
    template: \"one question for this pass\"
  - type: tool
    name: settle
    provider: shell
    params: {command: sleep, args: [\"4\"], allowed_commands: [sleep]}
";

const GAP_WRAPUP: &str = "\
effects:
  - type: tool
    name: tidy
    provider: json
    params: {mode: stringify, input: {done: true}}
  - type: tool
    name: note
    provider: json
    params: {mode: stringify, input: {noted: true}}
";

const REPLIES: &str = "\
prime.passes.iter_0.pass.ask:
  - text: \"first answer\"
    tokens_sent: 3000
    tokens_received: 500
prime.passes.iter_1.pass.ask:
  - text: \"second answer\"
    tokens_sent: 3200
    tokens_received: 400
";

fn check(engine: &str) {
    let home = TestHome::new();
    let work = tempfile::tempdir().unwrap();
    let run_dir = tempfile::tempdir().unwrap();
    let replies = write_doc(work.path(), "replies.yaml", REPLIES);
    let doc = write_doc(work.path(), "do.yml", DOC);
    write_doc(work.path(), "gap-pass.yml", GAP_PASS);
    write_doc(work.path(), "gap-wrapup.yml", GAP_WRAPUP);
    let config = write_doc(work.path(), "config.json", &scripted_config(&replies));
    let events_path = run_dir.path().join("events.jsonl");

    let mut engine_cmd = if engine == "cof" {
        let mut cmd = Command::new("cof");
        cmd.arg("run")
            .arg(&doc)
            .arg("--config")
            .arg(&config)
            .arg("--quiet");
        cmd
    } else {
        let mut cmd = Command::new("electricity");
        cmd.arg(&config).arg(&doc);
        cmd
    };
    engine_cmd
        .arg("--live-state")
        .arg(run_dir.path().join("state.live.json"))
        .arg("--out")
        .arg(run_dir.path().join("state.json"))
        .arg("--events")
        .arg(&events_path)
        .env("HOME", home.path())
        .current_dir(work.path())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    for key in [
        "OPENAI_API_KEY",
        "ANTHROPIC_API_KEY",
        "CYBERDINER_TOKEN",
        "CYBERDINER_EXPO_URL",
    ] {
        engine_cmd.env_remove(key);
    }
    let engine_child = engine_cmd.spawn().expect("spawn the engine");

    // Both passes of the `while` loop have ended (its own `end`
    // line, not merely its last pass's) before `osi watch` ever
    // attaches -- the run is still well under way at that point
    // (`items`/`fan`/`finally:` haven't started yet).
    wait_for_step_start(
        &events_path,
        "prime.items.iter_0.nap",
        Duration::from_secs(30),
    );

    let (master, slave_path) = open_pty();
    resize_pty(&slave_path, 187, 61);
    let mut master = master;
    let captured_buf = support::drain_continuously(master.try_clone().expect("dup the pty master"));
    let run_dir_arg = run_dir.path().as_os_str();
    let doc_arg = doc.as_os_str();
    let child = spawn_osi_on_pty(
        &home,
        &slave_path,
        &[
            OsStr::new("watch"),
            run_dir_arg,
            OsStr::new("--plan"),
            doc_arg,
        ],
    );

    // Waits for the rows this test then reads, not for a fixed delay
    // after the first frame: both passes' own `ask` rows and the
    // finished loop's own row come from the events file, which osi
    // reads after it has drawn the screen once.
    wait_for_screen(&captured_buf, Duration::from_secs(20), |s| {
        s.contains("TAPE")
            && s.contains("iter_0 \u{203a} pass \u{203a} ask")
            && s.contains("iter_1 \u{203a} pass \u{203a} ask")
            && s.lines()
                .any(|l| l.contains("\u{27f3} passes") && l.contains("2 passes"))
    });
    let attach_screen = {
        let whole = captured_buf.lock().unwrap().clone();
        support::screen_grid(support::complete_frames(&whole), 187, 61).join("\n")
    };

    // Both prompts that finished before osi attached have a row of
    // their own, with the clock time of their own end, and neither
    // reads a false zero -- the real tokens check is conditional
    // below, on whether this engine's own `end` lines carry token
    // keys (#855): without them, and with no state snapshot ever
    // taken before each pass's own `use` collapsed it (this
    // instance attached only after both had already finished),
    // there is nothing left to read the figures from at all, and
    // the row correctly reads an em dash, never a false zero.
    let engine_has_tokens = std::fs::read_to_string(&events_path)
        .unwrap_or_default()
        .lines()
        .any(|line| {
            serde_json::from_str::<serde_json::Value>(line)
                .ok()
                .is_some_and(|v| {
                    v.get("ev").and_then(|e| e.as_str()) == Some("end")
                        && v.get("tokens_sent").is_some()
                })
        });
    for (iter, tokens) in [
        (0, "\u{2191}3.0k \u{2193}500"),
        (1, "\u{2191}3.2k \u{2193}400"),
    ] {
        let row = attach_screen
            .lines()
            .find(|l| l.contains(&format!("iter_{iter}")) && l.contains("ask"))
            .unwrap_or_else(|| {
                panic!(
                    "no row for pass {iter}'s own prompt right after attaching:\n{attach_screen}"
                )
            });
        assert!(
            !row.contains("\u{2191}0 \u{2193}0"),
            "pass {iter}'s own prompt must never read a false zero right after attaching: {row:?}"
        );
        assert!(
            row[..16].contains(':'),
            "pass {iter}'s own prompt must carry its own clock time right after attaching: {row:?}"
        );
        if engine_has_tokens {
            assert!(
                row.contains(tokens),
                "pass {iter}'s own prompt must carry its real tokens right after attaching: {row:?}"
            );
        }
    }

    // The `while` loop that ended before osi attached reads as a
    // finished loop, never `pass 2 of up to 6`.
    let loop_row = attach_screen
        .lines()
        .find(|l| l.contains("\u{27f3} passes"))
        .unwrap_or_else(|| {
            panic!("no story line for the while loop right after attaching:\n{attach_screen}")
        });
    assert!(
        !loop_row.contains("of up to") && loop_row.contains("2 passes"),
        "the while loop that ended before osi attached must read as finished: {loop_row:?}"
    );

    // The engine finishes the rest of the run (`items`, `fan`,
    // `finally:`) while osi stays attached.
    let status = wait_with_timeout(engine_child, Duration::from_secs(30));
    assert!(status.success(), "the engine should exit 0, got {status:?}");
    wait_for_run_end(&events_path, Duration::from_secs(10));
    wait_for_screen(&captured_buf, Duration::from_secs(15), |s| {
        s.contains("Ended")
    });
    std::thread::sleep(Duration::from_millis(300));
    let end_screen = {
        let whole = captured_buf.lock().unwrap().clone();
        support::screen_grid(support::complete_frames(&whole), 187, 61).join("\n")
    };
    assert!(
        end_screen.contains("7.1 kt"),
        "the run's own real totals once both prompts finished; screen:\n{end_screen}"
    );
    assert!(
        end_screen.contains("20/20"),
        "the effects counter must end at 20/20; screen:\n{end_screen}"
    );
    assert!(
        end_screen.contains("17 Done"),
        "the Tape's own Done count must count every finished step; screen:\n{end_screen}"
    );

    send_bytes(&mut master, b"q");
    let status = wait_with_timeout(child, Duration::from_secs(20));
    assert!(status.success(), "osi should exit 0, got {status:?}");

    assert_no_leftover_process(work.path());
}

/// Polls *events_path* until it carries a `run_end` line, bounded at
/// *timeout*.
fn wait_for_run_end(events_path: &Path, timeout: Duration) {
    let start = std::time::Instant::now();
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

#[test]
fn osi_watch_attached_late_shows_what_ended_before_it_attached() {
    if !e2e_enabled() {
        eprintln!("skipping: OSI_E2E_COF not set or cof not on PATH");
        return;
    }
    check("cof");
}

#[test]
fn osi_watch_attached_late_shows_what_ended_before_it_attached_on_electricity() {
    if !e2e_electricity_enabled() {
        eprintln!("skipping: OSI_E2E_ELECTRICITY not set or electricity not on PATH");
        return;
    }
    check("electricity");
}
