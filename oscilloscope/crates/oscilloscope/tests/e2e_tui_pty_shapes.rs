//! A PTY test for issue #857, run against the issue's own
//! reproduction document (a `while` loop whose body is a `use:
//! path:` child with declared `outputs:`, an `each` loop, a tree
//! `dynamic`, and a `finally:` with two steps quick enough to start
//! and end between two reads of the state): Totals never go down
//! and read 7.1 kt once both prompts have finished, a finished
//! prompt whose own node has since left the state keeps its last
//! known counts and clock time, the Store lists both after the run,
//! the effects counter never shows a total below its count and ends
//! at 20/20, `finally:` reads Ahead until it starts, the `while`
//! loop never lists a pass that hasn't started and reads as a
//! finished loop once it has, a chain loop is never called wider
//! than 1, and the two quick `finally:` steps still get a row of
//! their own on the Tape. Run against both engines, gated the same
//! way `e2e_tui_pty.rs` is: `OSI_E2E_COF=1`/`OSI_E2E_ELECTRICITY=1`
//! with `cof`/`electricity` on `PATH`, a temporary `HOME`, the
//! scripted adapter, stripped credentials, a hard per-test timeout.
//! Every wait below is for something the events file or the screen
//! itself already shows, never a fixed number of seconds, so this
//! reads the same on a loaded machine as on an idle one.

mod support;

use std::ffi::OsStr;
use std::path::Path;
use std::time::{Duration, Instant};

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

/// The Totals row's own total, in tokens, or `None` -- the same
/// regex the issue's own reproduction check reads it with.
fn totals_tokens(screen: &str) -> Option<f64> {
    let start = screen.find("Totals ")? + "Totals ".len();
    let rest = &screen[start..];
    let kt_idx = rest.find("kt")?;
    let before = rest[..kt_idx].trim_end();
    let num_start = before
        .rfind(|c: char| !c.is_ascii_digit() && c != '.')
        .map_or(0, |i| i + 1);
    before[num_start..]
        .parse::<f64>()
        .ok()
        .map(|kt| kt * 1000.0)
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

/// Runs the document under `osi`, on `cof` when `engine` is `None`,
/// else `osi --engine <engine>`.
fn check(engine: Option<&str>) {
    let home = TestHome::new();
    let work = tempfile::tempdir().unwrap();
    let out_dir = tempfile::tempdir().unwrap();
    let replies = write_doc(work.path(), "replies.yaml", REPLIES);
    let doc = write_doc(work.path(), "do.yml", DOC);
    write_doc(work.path(), "gap-pass.yml", GAP_PASS);
    write_doc(work.path(), "gap-wrapup.yml", GAP_WRAPUP);
    let config = write_doc(work.path(), "config.json", &scripted_config(&replies));
    let events_path = out_dir.path().join("events.jsonl");

    let (master, slave_path) = open_pty();
    resize_pty(&slave_path, 187, 61);
    let captured_buf = support::drain_continuously(master.try_clone().expect("dup the pty master"));

    let doc_arg = doc.as_os_str();
    let config_arg = config.as_os_str();
    let out_dir_arg = out_dir.path().as_os_str();
    let mut args = vec![doc_arg, config_arg];
    if let Some(engine) = engine {
        args.push(OsStr::new("--engine"));
        args.push(OsStr::new(engine));
    }
    args.push(OsStr::new("--out-dir"));
    args.push(out_dir_arg);
    let child = spawn_osi_on_pty(&home, &slave_path, &args);

    let screen = || {
        let whole = captured_buf.lock().unwrap().clone();
        support::screen_grid(&whole, 187, 61).join("\n")
    };

    // One sample per real milestone the events file itself reports,
    // never a fixed delay -- the two engines run this document at
    // very different speeds.
    let mut samples: Vec<String> = Vec::new();
    wait_for_step_start(
        &events_path,
        "prime.passes.iter_0.pass.settle",
        Duration::from_secs(30),
    );
    std::thread::sleep(Duration::from_millis(200));
    samples.push(screen());
    wait_for_step_start(
        &events_path,
        "prime.passes.iter_1.pass.settle",
        Duration::from_secs(30),
    );
    std::thread::sleep(Duration::from_millis(200));
    samples.push(screen());
    wait_for_step_start(
        &events_path,
        "prime.items.iter_0.nap",
        Duration::from_secs(30),
    );
    std::thread::sleep(Duration::from_millis(200));
    samples.push(screen());
    wait_for_step_start(&events_path, "prime.fan.a", Duration::from_secs(30));
    std::thread::sleep(Duration::from_millis(200));
    samples.push(screen());
    wait_for_run_end(&events_path, Duration::from_secs(30));
    wait_for_screen(&captured_buf, Duration::from_secs(10), |s| {
        s.contains("Ended")
    });
    std::thread::sleep(Duration::from_millis(300));
    let end_screen = screen();
    samples.push(end_screen.clone());

    // Rule 1: Totals never go down, sample to sample, and read 7.1 kt
    // once both prompts have finished (every sample from the items
    // loop onward).
    let totals: Vec<Option<f64>> = samples.iter().map(|s| totals_tokens(s)).collect();
    for w in totals.windows(2) {
        if let (Some(a), Some(b)) = (w[0], w[1]) {
            assert!(
                b >= a,
                "Totals went down, {a} -> {b}; all samples: {totals:?}"
            );
        }
    }
    for t in &totals[2..] {
        assert!(
            t.is_some_and(|kt| (kt - 7100.0).abs() <= 60.0),
            "Totals must read 7.1 kt once both prompts have finished: {totals:?}"
        );
    }

    // Rule 2: no finished prompt ever reads as if it had never run,
    // and pass 1's own prompt keeps its counts once its own `use`
    // child has collapsed out of state (every sample from the items
    // loop onward).
    assert!(
        !samples.iter().any(|s| {
            s.lines()
                .any(|l| l.contains("ask") && l.contains('✓') && l.contains("↑0 ↓0"))
        }),
        "found a finished prompt reading as if it had never run"
    );
    for s in &samples[2..] {
        let row = s
            .lines()
            .find(|l| l.contains("iter_0") && l.contains("ask") && l.contains('✓'))
            .unwrap_or_default();
        assert!(
            row.contains("3.0k") && row.contains("500"),
            "pass 1's prompt must keep its counts after its use child completed: {row:?}"
        );
    }

    // Rule 5: no row exists for a pass of the `while` loop that
    // never ran, and the while loop claims no queued passes, at any
    // sampled point.
    if let Some(bad) = samples.iter().find(|s| {
        (2..6).any(|n| s.contains(&format!("iter_{n} › pass")))
            || s.lines()
                .any(|l| l.contains("⟳ passes") && l.contains("Queued"))
    }) {
        panic!(
            "no row or queued-passes claim for a while-loop pass that never ran should ever appear:\n{bad}"
        );
    }

    // Rule 4 (`finally:`): `wrapup`'s own steps never read as
    // running before both the `passes` and `items` loops finished.
    assert!(
        !samples[..4].iter().any(|s| {
            s.lines()
                .any(|l| (l.contains("tidy") || l.contains("note")) && l.contains('●'))
        }),
        "`wrapup`'s own steps must not read as running before the finally section starts"
    );

    // The `while` loop reads as a finished loop (its exact pass
    // count, never `max_iterations`) once it has ended -- checked
    // from the `fan` sample onward, well after `passes` itself has
    // finished (chain flow, so `items`/`fan` only ever start once it
    // has).
    let ended_loop_row = samples[3..]
        .iter()
        .find_map(|s| {
            s.lines()
                .find(|l| l.contains("⟳ passes"))
                .map(str::to_string)
        })
        .unwrap_or_default();
    assert!(
        !ended_loop_row.contains("of up to") && ended_loop_row.contains("2 passes"),
        "the while loop must read as a finished loop once it has ended: {ended_loop_row:?}"
    );

    // A chain loop (`passes`/`items`) is never called wider than 1.
    assert!(
        !samples
            .iter()
            .any(|s| regex_contains_wide(s, "passes") || regex_contains_wide(s, "items")),
        "a chain loop must never be called wider than 1"
    );

    // The effects counter never shows a total below its own count,
    // and ends at 20/20.
    for s in &samples {
        if let Some((count, total)) = effects_counter(s) {
            assert!(
                count <= total,
                "the effects counter's total must never be below its own count: {s}"
            );
        }
    }
    let (end_count, end_total) = effects_counter(&end_screen)
        .unwrap_or_else(|| panic!("the final screen must show an effects counter:\n{end_screen}"));
    assert_eq!(
        (end_count, end_total),
        (20, 20),
        "the effects counter must end at 20/20"
    );

    // Rule 6: the two quick `finally:` steps, each known only from
    // `--events` (never visible in state), still get a row of their
    // own on the Tape, naming both -- and the Tape's own Done count
    // counts them (17 real finished steps, never the 15 that would
    // result from them vanishing with no trace).
    let quick_row = end_screen
        .lines()
        .find(|l| l.contains("quick steps"))
        .unwrap_or_default();
    assert!(
        quick_row.contains("tidy") && quick_row.contains("note"),
        "the quick-steps row must name both finally: steps: {quick_row:?}"
    );
    assert!(
        end_screen.contains("17 Done"),
        "the Tape's own Done count must count both folded steps: {end_screen}"
    );

    // The Store lists both finished prompts, with their own real
    // tokens, after the run.
    let mut master = master;
    send_bytes(&mut master, b"3");
    wait_for_screen(&captured_buf, Duration::from_secs(10), |screen| {
        screen.contains("STORE")
    });
    {
        let screen = screen();
        assert!(
            screen.contains("3.5 kt") && screen.contains("3.6 kt"),
            "the Store must list both finished prompts, with their own real tokens, after the run; screen:\n{screen}"
        );
    }
    send_bytes(&mut master, b"q");
    let status = wait_with_timeout(child, Duration::from_secs(20));
    assert!(status.success(), "osi should exit 0, got {status:?}");

    assert_no_leftover_process(work.path());
}

/// Whether `screen` calls `name`'s own loop wider than 1 (`N wide`
/// with `N` not `1`, right after `name`).
fn regex_contains_wide(screen: &str, name: &str) -> bool {
    screen
        .lines()
        .any(|l| l.contains(name) && (1..10).any(|n| n != 1 && l.contains(&format!("{n} wide"))))
}

/// The Tape's own bottom-line `N/M Effects` figure (never the Run
/// panel's own `Effects N of M`, a different line entirely), or
/// `None`.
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

#[test]
fn a_use_heavy_while_loop_run_keeps_its_figures_right() {
    if !e2e_enabled() {
        eprintln!("skipping: OSI_E2E_COF not set or cof not on PATH");
        return;
    }
    check(None);
}

#[test]
fn a_use_heavy_while_loop_run_keeps_its_figures_right_on_electricity() {
    if !e2e_electricity_enabled() {
        eprintln!("skipping: OSI_E2E_ELECTRICITY not set or electricity not on PATH");
        return;
    }
    check(Some("electricity"));
}
