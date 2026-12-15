//! A PTY test for issue #857: on a long, nested, `use`-heavy run
//! (a `while` loop whose body is a `use` child with declared
//! `outputs:`), Totals never go down, a finished prompt whose own
//! node has since left the state keeps its last known counts, the
//! Store lists it after the run, the effects counter ends at its
//! own real total, `finally:` reads Ahead until it starts, and no
//! row exists for a pass of the `while` loop that never ran. Run
//! against both engines, gated the same way `e2e_tui_pty.rs` is:
//! `OSI_E2E_COF=1`/`OSI_E2E_ELECTRICITY=1` with `cof`/`electricity`
//! on `PATH`, a temporary `HOME`, the scripted adapter, stripped
//! credentials, a hard per-test timeout. The two engines run this
//! document at very different speeds, so this samples the screen
//! repeatedly while the run is still going, rather than waiting for
//! one specific mid-run instant either engine might already be past.

mod support;

use std::ffi::OsStr;
use std::time::{Duration, Instant};

use support::{
    TestHome, assert_no_leftover_process, e2e_electricity_enabled, e2e_enabled, open_pty,
    scripted_config, send_bytes, spawn_osi_on_pty, wait_for_screen, wait_with_timeout, write_doc,
};

/// The reproduction document issue #857 measured the bug with,
/// trimmed to `use: inline:` (so this test needs only one file) and
/// to shorter real sleeps (so it still finishes well inside this
/// test's own timeout): a `while` loop whose `max_iterations` (4) is
/// well above the two passes it actually runs, each one a `use`
/// child with declared `outputs:` -- so its own prompt and tool drop
/// out of state the moment that pass's `use` completes, exactly the
/// shape that made Totals, the Store and the effects counter read
/// wrong. `settle`'s own 1s sleep is real time, long enough for
/// osi's own poll to catch the prompt already finished before its
/// `use` parent collapses it.
const DOC: &str = "\
adapter: scripted
model: scripted-model
interface:
  inputs:
    items: {type: array, default: [1, 2]}
effects:
  - type: loop
    name: passes
    max_iterations: 4
    while:
      mode: cel
      expr: \"state.iter.count < 2\"
    body:
      - type: use
        name: pass
        outputs:
          said: {path: prime.ask.value}
        inline: |
          effects:
            - type: prompt
              name: ask
              template: \"one question for this pass\"
            - type: tool
              name: settle
              provider: shell
              params: {command: sleep, args: [\"1\"], allowed_commands: [sleep]}
  - type: loop
    name: items
    each: {in: \"input.items\", as: \"item\"}
    body:
      - type: tool
        name: nap
        provider: shell
        params: {command: sleep, args: [\"0.3\"], allowed_commands: [sleep]}
finally:
  - type: use
    name: wrapup
    inline: |
      effects:
        - type: tool
          name: tidy
          provider: json
          params: {mode: stringify, input: {done: true}}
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

/// Runs [`DOC`] under `osi`, on `cof` when `engine` is `None`, else
/// `osi --engine <engine>`.
fn check(engine: Option<&str>) {
    let home = TestHome::new();
    let work = tempfile::tempdir().unwrap();
    let out_dir = tempfile::tempdir().unwrap();
    let replies = write_doc(work.path(), "replies.yaml", REPLIES);
    let doc = write_doc(work.path(), "do.yml", DOC);
    let config = write_doc(work.path(), "config.json", &scripted_config(&replies));

    let (master, slave_path) = open_pty();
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

    // Sampled repeatedly while the run is still going (both engines
    // finish this document in well under 10s), rather than at one
    // specific mid-run instant -- the two engines run it at very
    // different speeds, so a wait tied to one specific step start
    // can land after the other engine has already finished the
    // whole run.
    let mut samples: Vec<String> = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        std::thread::sleep(Duration::from_millis(150));
        let whole = captured_buf.lock().unwrap().clone();
        let screen = support::screen_grid(&whole, 187, 61).join("\n");
        let ended = screen.contains("Ended");
        samples.push(screen);
        if ended || Instant::now() >= deadline {
            break;
        }
    }
    assert!(
        samples.iter().any(|s| s.contains("Ended")),
        "osi never reached Ended within 20s; last screen:\n{}",
        samples.last().cloned().unwrap_or_default()
    );

    // Rule 1: Totals never go down, sample to sample.
    let totals: Vec<Option<f64>> = samples.iter().map(|s| totals_tokens(s)).collect();
    for w in totals.windows(2) {
        if let (Some(a), Some(b)) = (w[0], w[1]) {
            assert!(
                b >= a,
                "Totals went down, {a} -> {b}; all samples: {totals:?}"
            );
        }
    }

    // Rule 2: no finished prompt ever reads as if it had never run --
    // a row named `ask`, already done (`✓`), with no tokens at
    // all. `↑0 ↓0` elsewhere (the pristine Starting screen's
    // own Totals row, say) is correct: nothing has run there yet.
    if let Some(bad) = samples.iter().find(|s| {
        s.lines()
            .any(|l| l.contains("ask") && l.contains('✓') && l.contains("↑0 ↓0"))
    }) {
        panic!("found a finished prompt reading as if it had never run:\n{bad}");
    }

    // Rule 5: no row exists for a pass of the `while` loop that
    // never ran, at any point in the run.
    assert!(
        !samples
            .iter()
            .any(|s| s.contains("iter_2") || s.contains("iter_3")),
        "no row for a while-loop pass that never ran should ever be listed"
    );

    // Rule 4 (`finally:`): `wrapup`'s own tool never reads as
    // running before both prompts have finished (3.5 kt + 3.6 kt is
    // 7.1 kt, both passes' own totals).
    assert!(
        !samples.iter().any(|s| {
            let before_both_done = totals_tokens(s).is_none_or(|kt| kt < 7100.0);
            before_both_done
                && s.lines()
                    .any(|l| l.contains("tidy") && l.contains('\u{25cf}'))
        }),
        "`wrapup.tidy` must not read as running before the main body finished"
    );

    let whole = captured_buf.lock().unwrap().clone();
    let final_screen = support::screen_grid(&whole, 187, 61).join("\n");
    assert!(
        final_screen.contains("7.1 kt"),
        "the run's own real totals once both prompts finished; screen:\n{final_screen}"
    );
    assert!(
        final_screen.contains("13/13"),
        "the effects counter must end at its own real total; screen:\n{final_screen}"
    );

    // The run finishes well inside this test's own patience, but
    // the TUI stays open on that final state -- `q` (no confirm,
    // nothing left running) is what actually leaves it (the same
    // rule `e2e_tui_pty.rs`'s own simplest test documents).
    let mut master = master;
    send_bytes(&mut master, b"3");
    wait_for_screen(&captured_buf, Duration::from_secs(10), |screen| {
        screen.contains("STORE")
    });
    {
        let whole = captured_buf.lock().unwrap().clone();
        let screen = support::screen_grid(&whole, 187, 61).join("\n");
        assert!(
            screen.contains("3.5 kt") && screen.contains("3.6 kt"),
            "the Store must list both finished prompts, with their own real tokens, after the run; screen:\n{screen}"
        );
        assert!(
            screen.contains("2 with tokens"),
            "the Store's own Readings must count both finished prompts; screen:\n{screen}"
        );
    }
    send_bytes(&mut master, b"q");
    let status = wait_with_timeout(child, Duration::from_secs(20));
    assert!(status.success(), "osi should exit 0, got {status:?}");

    assert_no_leftover_process(work.path());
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
