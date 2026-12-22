//! End-to-end TUI test against a real `cof`, on a real pseudo-
//! terminal (issue #434's Tests section): `osi`'s own stdout/stderr
//! are a pty slave, not a pipe, so `effective_log_mode` picks the
//! interactive TUI exactly as it would on a human's own terminal.
//! Gated the same way `e2e_cof.rs` is: `OSI_E2E_COF=1` and `cof` on
//! `PATH`, a temporary `HOME`, the scripted adapter, stripped
//! credentials, a hard per-test timeout.
//!
//! No extra pty crate: `posix_openpt`/`grantpt`/`unlockpt`/`ptsname`
//! are already available through `libc`, a dependency of this crate's
//! own binary too (`main.rs`'s own `stdin_hung_up`).

mod support;

use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use support::{
    AutoKill, DrainedPty, ELECTRICITY_CONFIG, SCRIPTED_CONFIG, SIGNAL_DELAY, TestHome,
    assert_no_leftover_process, complete_frames, diagnose_stalled_wait, drain_continuously,
    e2e_electricity_enabled, e2e_enabled, engine_pid_for_doc, open_pty, osi_command,
    registry_json_entries, screen_grid, screen_grid_fg, scripted_config, send_bytes,
    spawn_osi_on_pty, spawn_osi_on_pty_with_env, wait_for_screen, wait_for_screen_text,
    wait_for_screen_text_gone, wait_for_screen_texts, wait_for_step_start, wait_with_timeout,
    write_doc,
};

/// The `(row, col)` of the first `glyph` character on whichever grid
/// row contains `line_needle` -- so a colour check reads the same
/// cell its own text check already found, not a coordinate guessed
/// from the layout.
fn find_glyph(grid: &[String], line_needle: &str, glyph: char) -> Option<(usize, usize)> {
    for (row, line) in grid.iter().enumerate() {
        if line.contains(line_needle) {
            if let Some(col) = line.chars().position(|c| c == glyph) {
                return Some((row, col));
            }
        }
    }
    None
}

/// The `(row, col)` of the first occurrence of `needle` anywhere in
/// `grid` -- used to compare two stations' own rail positions left
/// to right, since the rail draws every station on the same row.
fn find_text(grid: &[String], needle: &str) -> Option<(usize, usize)> {
    for (row, line) in grid.iter().enumerate() {
        if let Some(col) = line.find(needle) {
            return Some((row, col));
        }
    }
    None
}

/// Waits until `pattern` has appeared anywhere in `buf` so far, or
/// panics (with `pattern` and the replayed screen) once `timeout`
/// runs out without it. `#[track_caller]` so that panic points at
/// the call site, not this function's own `panic!`.
#[track_caller]
fn wait_for_pattern(buf: &DrainedPty, pattern: &[u8], timeout: Duration) {
    let deadline = Instant::now() + timeout;
    loop {
        let whole = buf.lock().unwrap().clone();
        if whole.windows(pattern.len()).any(|w| w == pattern) {
            return;
        }
        if Instant::now() >= deadline {
            let screen = screen_grid(complete_frames(&whole), 200, 60).join("\n");
            let why = buf
                .stop_reason()
                .unwrap_or_else(|| "still reading".to_string());
            let diagnostics = diagnose_stalled_wait(None);
            panic!(
                "{:?} never appeared within {timeout:?} ({why}); screen:\n{screen}\n{diagnostics}",
                String::from_utf8_lossy(pattern)
            );
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// [`wait_for_pattern`], but only looking at bytes written at or
/// after `since_len` -- some labels this screen draws (a tree loop's
/// own breadcrumbed pass containers, "pass 1 of 2") can share a
/// substring with what a *different* action is meant to produce (the
/// Time screen's own `⏎`-expanded pass rows, "pass 1"), already
/// on screen from selecting the row at all, well before the action
/// under test ever runs -- scanning the whole buffer would let that
/// stale match satisfy this wait immediately, before the real thing
/// has happened at all.
#[track_caller]
fn wait_for_pattern_since(buf: &DrainedPty, since_len: usize, pattern: &[u8], timeout: Duration) {
    let deadline = Instant::now() + timeout;
    loop {
        let whole = buf.lock().unwrap().clone();
        if whole[since_len..]
            .windows(pattern.len())
            .any(|w| w == pattern)
        {
            return;
        }
        if Instant::now() >= deadline {
            let screen = screen_grid(complete_frames(&whole), 200, 60).join("\n");
            let why = buf
                .stop_reason()
                .unwrap_or_else(|| "still reading".to_string());
            let diagnostics = diagnose_stalled_wait(None);
            panic!(
                "{:?} never appeared within {timeout:?} ({why}); screen:\n{screen}\n{diagnostics}",
                String::from_utf8_lossy(pattern)
            );
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Polls *events_path* until it carries a `run_end` line, bounded at
/// *timeout* -- issue #780's history test needs each of its own
/// history-building runs to have genuinely ended (not merely
/// started) before quitting the TUI, since `HistoryHandle::write`
/// itself is a no-op for a run that hasn't.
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

/// [`wait_for_pattern`], read straight off `master` itself rather
/// than a [`drain_continuously`] buffer -- the one test below that
/// needs to close `master` itself afterward can't hand it to
/// `drain_continuously` first (that moves it into a thread that owns
/// it for good; dropping a mere *clone* of the fd would leave the
/// real pty master still open under the thread's own copy, which is
/// exactly the one thing that test exists to not do). Non-blocking,
/// so a quiet stretch between frames can never block this past its
/// own deadline.
///
/// `carry` accumulates every byte ever read off `master` across every
/// call sharing it -- a `read()` can return far more than just the
/// bytes up to a first match (osi's own writes don't line up with
/// this function's own chunk boundaries at all), so a second call
/// waiting for a later pattern must still be able to see bytes this
/// call already consumed from the fd but had no reason to return.
#[track_caller]
fn wait_for_pattern_on_master(
    master: &mut File,
    carry: &mut Vec<u8>,
    pattern: &[u8],
    timeout: Duration,
) {
    use std::io::Read;
    if carry.windows(pattern.len()).any(|w| w == pattern) {
        return;
    }
    let fd = master.as_raw_fd();
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    assert!(flags >= 0, "fcntl F_GETFL failed");
    assert_eq!(
        unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) },
        0,
        "fcntl F_SETFL O_NONBLOCK failed"
    );
    let started = Instant::now();
    let deadline = started + timeout;
    let mut chunk = [0u8; 4096];
    let mut stopped_early: Option<String> = None;
    while Instant::now() < deadline {
        match master.read(&mut chunk) {
            Ok(0) => {
                stopped_early = Some("EOF, read returned 0".to_string());
                break;
            }
            Ok(n) => {
                carry.extend_from_slice(&chunk[..n]);
                if carry.windows(pattern.len()).any(|w| w == pattern) {
                    return;
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(e) => {
                stopped_early = Some(format!("read error: {e}"));
                break;
            }
        }
    }
    let screen = screen_grid(complete_frames(carry), 200, 60).join("\n");
    let diagnostics = diagnose_stalled_wait(None);
    let elapsed = started.elapsed();
    let why = match stopped_early {
        Some(reason) => format!(
            "stopped reading after {elapsed:?} ({reason}), short of the {timeout:?} this wait was given"
        ),
        None => format!("never appeared within the full {timeout:?}"),
    };
    panic!("pattern {pattern:?} {why}; screen:\n{screen}\n{diagnostics}");
}

#[test]
fn a_short_run_renders_in_the_tui_and_exits_cleanly_with_no_leftovers() {
    if !e2e_enabled() {
        eprintln!("skipping: OSI_E2E_COF not set or cof not on PATH");
        return;
    }
    let home = TestHome::new();
    let work = tempfile::tempdir().unwrap();
    let out_dir = tempfile::tempdir().unwrap();
    let doc = write_doc(
        work.path(),
        "do.yml",
        "effects:\n  - name: hello\n    type: tool\n    provider: shell\n    params:\n      command: echo\n      args: [\"hi\"]\n",
    );
    let config = write_doc(work.path(), "config.json", SCRIPTED_CONFIG);

    let (master, slave_path) = open_pty();
    // Drained continuously from the moment the pty exists (the same
    // reasoning `wait_with_timeout_capturing_stdout` applies to a
    // plain pipe in `e2e_cof.rs`, but doubly so here: a TUI redrawing
    // at up to 10Hz can fill a pty's own small kernel buffer in well
    // under a second, and nothing draining it would make osi's own
    // writes block). Reading happens on a dup'd fd so `master` itself
    // stays free for this test to write a key press back.
    let mut master = master;
    let captured_buf = drain_continuously(master.try_clone().expect("dup the pty master"));

    let doc_arg = doc.as_os_str();
    let config_arg = config.as_os_str();
    let out_dir_arg = out_dir.path().as_os_str();
    let child = spawn_osi_on_pty(
        &home,
        &slave_path,
        &[doc_arg, config_arg, OsStr::new("--out-dir"), out_dir_arg],
    );

    // The run finishes almost at once (an `echo`), but the TUI now
    // stays open on that final state -- `q` (no confirm, nothing
    // left running) is what actually leaves it. Waited for on the
    // header's own `Ended`, not a fixed delay: on a loaded machine
    // `cof` can still be running the echo when a fixed delay expires,
    // and `q` while it's still running opens a confirm-cancel dialog
    // instead of quitting, which this test never answers -- hanging
    // it all the way to the hard timeout below (issue #795).
    wait_for_pattern(&captured_buf, b"\x1b[?1049h", Duration::from_secs(20));
    wait_for_pattern(&captured_buf, b"Ended", Duration::from_secs(20));
    send_bytes(&mut master, b"q");

    // This bounds only how long osi itself takes to notice `q` and
    // exit from here, not the two waits above -- their own clock
    // has already run out by the time this one starts.
    let status = wait_with_timeout(child, Duration::from_secs(45));
    assert!(status.success(), "osi should exit 0, got {status:?}");

    // The same grace period every other test here gives
    // the draining thread to catch up on whatever osi wrote between
    // its last read and actually exiting — the alternate-screen exit
    // sequence included — before this one reads the captured buffer.
    std::thread::sleep(Duration::from_millis(200));
    let captured = captured_buf.lock().unwrap().clone();
    let rendered = String::from_utf8_lossy(&captured);
    // The alternate screen's own entry/exit sequences (DESIGN.md
    // §6.3's terminal safety) prove the TUI, not the plain `--log`
    // stream, actually ran -- `--log` or a non-TTY writes neither.
    assert!(
        rendered.contains("\u{1b}[?1049h"),
        "expected an alternate-screen entry sequence; got:\n{rendered:?}"
    );
    assert!(
        rendered.contains("\u{1b}[?1049l"),
        "expected an alternate-screen exit sequence; got:\n{rendered:?}"
    );

    // DESIGN.md §6.3 / this repository's own lane rules: nothing osi
    // or cof started is still running, and no part of this test
    // created an `osi-*` directory under the real system temp dir in
    // the first place (`--out-dir` above kept it inside `out_dir`,
    // this test's own, already-cleaned-up tempdir).
    assert_no_leftover_process(work.path());
}

/// Issue #704: once a run has ended, `↓` moves the selection to
/// another finished row, `enter` opens it full-screen, and `]` steps
/// to the next effect in plan order -- the full-screen title changes
/// to name it, proving the key actually moved the selection rather
/// than just redrawing the same step.
#[test]
fn after_a_run_ends_down_and_enter_browse_a_row_and_bracket_steps_to_the_next() {
    if !e2e_enabled() {
        eprintln!("skipping: OSI_E2E_COF not set or cof not on PATH");
        return;
    }
    let home = TestHome::new();
    let work = tempfile::tempdir().unwrap();
    let out_dir = tempfile::tempdir().unwrap();
    let doc = write_doc(
        work.path(),
        "do.yml",
        "effects:\n  - name: alpha\n    type: tool\n    provider: shell\n    params:\n      command: sleep\n      args: [\"1\"]\n      allowed_commands: [\"sleep\"]\n  - name: beta\n    type: tool\n    provider: shell\n    params:\n      command: sleep\n      args: [\"1\"]\n      allowed_commands: [\"sleep\"]\n  - name: gamma\n    type: tool\n    provider: shell\n    params:\n      command: sleep\n      args: [\"1\"]\n      allowed_commands: [\"sleep\"]\n",
    );
    let config = write_doc(work.path(), "config.json", SCRIPTED_CONFIG);

    let (master, slave_path) = open_pty();
    let mut master = master;
    let captured_buf = drain_continuously(master.try_clone().expect("dup the pty master"));

    let doc_arg = doc.as_os_str();
    let config_arg = config.as_os_str();
    let out_dir_arg = out_dir.path().as_os_str();
    let child = spawn_osi_on_pty(
        &home,
        &slave_path,
        &[doc_arg, config_arg, OsStr::new("--out-dir"), out_dir_arg],
    );

    wait_for_pattern(&captured_buf, b"\x1b[?1049h", Duration::from_secs(20));
    let screen = wait_for_screen_texts(
        &captured_buf,
        &["Ended", "alpha", "beta", "gamma"],
        Duration::from_secs(20),
    );
    assert!(
        screen.contains("alpha") && screen.contains("beta") && screen.contains("gamma"),
        "expected all three rows on the ended Tape; screen:\n{screen}"
    );

    // The run's just ended: the selection starts on the last row the
    // plan ran (issue #704 rule 1's own default target, "gamma"
    // here) and the detail pane shows the run summary -- two ↑
    // actually move the selection, landing on "alpha", never back on
    // "gamma" itself (which would show the summary again, the same
    // as any other selection landing back on that exact row does).
    std::thread::sleep(SIGNAL_DELAY);
    send_bytes(&mut master, b"\x1b[A\x1b[A");
    std::thread::sleep(SIGNAL_DELAY);
    send_bytes(&mut master, b"\r");
    let screen = wait_for_screen_text_gone(&captured_buf, "Tape \u{b7} ", Duration::from_secs(10));
    assert!(
        !screen.contains("Tape \u{b7} "),
        "expected enter to open the full-screen step; screen:\n{screen}"
    );
    assert!(
        screen.contains("alpha \u{b7} Selected"),
        "expected alpha's own full-screen step; screen:\n{screen}"
    );

    // `]` steps to the next effect in plan order -- "beta", never
    // "gamma" (the run's own default end target, two steps further).
    std::thread::sleep(SIGNAL_DELAY);
    send_bytes(&mut master, b"]");
    let screen = wait_for_screen_text(
        &captured_buf,
        "beta \u{b7} Selected",
        Duration::from_secs(10),
    );
    assert!(
        screen.contains("beta \u{b7} Selected"),
        "expected stepping to reach the next effect; screen:\n{screen}"
    );

    send_bytes(&mut master, b"\x1b");
    std::thread::sleep(SIGNAL_DELAY);
    send_bytes(&mut master, b"q");
    let status = wait_with_timeout(child, Duration::from_secs(30));
    assert!(status.success(), "osi should exit 0, got {status:?}");
    std::thread::sleep(Duration::from_millis(200));
    assert_no_leftover_process(work.path());
}

/// Issue #716: `Tab` moves focus from the Tape's own list to its
/// detail pane -- down-arrow then scrolls the pane while the list's
/// own selection stays exactly where it was, proven by the detail
/// pane's own title (`breadcrumb (dot) Selected`) still naming the
/// same row; `Tab` again gives down-arrow back to the list, which
/// now does move the selection, naming the next row in plan order
/// instead.
#[test]
fn tab_focuses_the_detail_pane_and_down_scrolls_it_while_the_list_stays() {
    if !e2e_enabled() {
        eprintln!("skipping: OSI_E2E_COF not set or cof not on PATH");
        return;
    }
    let home = TestHome::new();
    let work = tempfile::tempdir().unwrap();
    let out_dir = tempfile::tempdir().unwrap();
    let doc = write_doc(
        work.path(),
        "do.yml",
        "effects:\n  - name: alpha\n    type: tool\n    provider: shell\n    params:\n      command: sleep\n      args: [\"1\"]\n      allowed_commands: [\"sleep\"]\n  - name: beta\n    type: tool\n    provider: shell\n    params:\n      command: sleep\n      args: [\"1\"]\n      allowed_commands: [\"sleep\"]\n  - name: gamma\n    type: tool\n    provider: shell\n    params:\n      command: sleep\n      args: [\"1\"]\n      allowed_commands: [\"sleep\"]\n",
    );
    let config = write_doc(work.path(), "config.json", SCRIPTED_CONFIG);

    let (master, slave_path) = open_pty();
    let mut master = master;
    let captured_buf = drain_continuously(master.try_clone().expect("dup the pty master"));

    let doc_arg = doc.as_os_str();
    let config_arg = config.as_os_str();
    let out_dir_arg = out_dir.path().as_os_str();
    let child = spawn_osi_on_pty(
        &home,
        &slave_path,
        &[doc_arg, config_arg, OsStr::new("--out-dir"), out_dir_arg],
    );

    wait_for_pattern(&captured_buf, b"\x1b[?1049h", Duration::from_secs(20));
    wait_for_screen_text(&captured_buf, "Ended", Duration::from_secs(20));

    std::thread::sleep(SIGNAL_DELAY);
    send_bytes(&mut master, b"\x1b[A\x1b[A");
    let screen = wait_for_screen_text(
        &captured_buf,
        "alpha \u{b7} Selected",
        Duration::from_secs(10),
    );
    assert!(
        screen.contains("alpha \u{b7} Selected"),
        "expected alpha selected before Tab; screen:\n{screen}"
    );

    std::thread::sleep(SIGNAL_DELAY);
    send_bytes(&mut master, b"\t");
    std::thread::sleep(SIGNAL_DELAY);
    send_bytes(&mut master, b"\x1b[B");
    std::thread::sleep(SIGNAL_DELAY);
    let whole = captured_buf.lock().unwrap().clone();
    let screen = support::screen_grid(complete_frames(&whole), 120, 40).join("\n");
    assert!(
        screen.contains("alpha \u{b7} Selected"),
        "expected the list's own selection to stay on alpha while the pane has focus; screen:\n{screen}"
    );

    send_bytes(&mut master, b"\t");
    std::thread::sleep(SIGNAL_DELAY);
    send_bytes(&mut master, b"\x1b[B");
    let screen = wait_for_screen_text(
        &captured_buf,
        "beta \u{b7} Selected",
        Duration::from_secs(10),
    );
    assert!(
        screen.contains("beta \u{b7} Selected"),
        "expected down-arrow to move the list's own selection again once Tab gave it back; screen:\n{screen}"
    );

    std::thread::sleep(SIGNAL_DELAY);
    send_bytes(&mut master, b"q");
    let status = wait_with_timeout(child, Duration::from_secs(30));
    assert!(status.success(), "osi should exit 0, got {status:?}");
    std::thread::sleep(Duration::from_millis(200));
    assert_no_leftover_process(work.path());
}

/// Issue #710: while a run is live, the Tape's own Now band sits at
/// the list's own vertical centre -- `(L - h) / 2` rows down from the
/// list's own first content row, `L` the list's own height (33, at
/// this pty's own 120x40: the Tape's inner area is 35 rows, less 2
/// for the rule and Totals row) and `h` the Now area's own (2 here:
/// the band line plus the one plain tool step actually running, no
/// preview or slots rule) -- rounding down on an uneven split, which
/// this one isn't. The window pads blank above instead of drifting
/// with the run's own progress: none of this three-step chain's own
/// past ever reaches the 15 rows 120x40 needs above the band, so the
/// band sits at the same row (absolute row 17: row 0 the header, row
/// 1 the pane's own top border, then 15 more) whichever of the three
/// steps happens to be the one running when this reads the screen.
/// Every wait here (the alternate screen opening, the first step
/// starting, the TUI drawing alpha's own row as running, `Ended`,
/// the exit wait) is its own named step with its own cap, summing
/// to 95s; the run itself finishes in about 3s.
#[test]
fn the_now_band_sits_at_the_lists_own_vertical_centre_during_a_live_run() {
    if !e2e_enabled() {
        eprintln!("skipping: OSI_E2E_COF not set or cof not on PATH");
        return;
    }
    let home = TestHome::new();
    let work = tempfile::tempdir().unwrap();
    let out_dir = tempfile::tempdir().unwrap();
    let doc = write_doc(
        work.path(),
        "do.yml",
        "effects:\n  - name: alpha\n    type: tool\n    provider: shell\n    params:\n      command: sleep\n      args: [\"1\"]\n      allowed_commands: [\"sleep\"]\n  - name: beta\n    type: tool\n    provider: shell\n    params:\n      command: sleep\n      args: [\"1\"]\n      allowed_commands: [\"sleep\"]\n  - name: gamma\n    type: tool\n    provider: shell\n    params:\n      command: sleep\n      args: [\"1\"]\n      allowed_commands: [\"sleep\"]\n",
    );
    let config = write_doc(work.path(), "config.json", SCRIPTED_CONFIG);

    let (master, slave_path) = open_pty();
    let mut master = master;
    let captured_buf = drain_continuously(master.try_clone().expect("dup the pty master"));

    let doc_arg = doc.as_os_str();
    let config_arg = config.as_os_str();
    let out_dir_arg = out_dir.path().as_os_str();
    let child = spawn_osi_on_pty(
        &home,
        &slave_path,
        &[doc_arg, config_arg, OsStr::new("--out-dir"), out_dir_arg],
    );

    const ALTERNATE_SCREEN_WAIT: Duration = Duration::from_secs(20);
    const FIRST_STEP_WAIT: Duration = Duration::from_secs(20);
    const RUNNING_ROW_WAIT: Duration = Duration::from_secs(5);
    const ENDED_WAIT: Duration = Duration::from_secs(20);
    const EXIT_WAIT: Duration = Duration::from_secs(30);
    wait_for_pattern(&captured_buf, b"\x1b[?1049h", ALTERNATE_SCREEN_WAIT);
    wait_for_step_start(
        &out_dir.path().join("events.jsonl"),
        "prime.alpha",
        FIRST_STEP_WAIT,
    );
    // The engine's own start event can land before the TUI has drawn
    // the matching frame -- wait for alpha's own running row, not a
    // fixed delay, so a slow draw under load doesn't read the screen
    // one frame too early.
    wait_for_screen_text(&captured_buf, "\u{25cf} alpha", RUNNING_ROW_WAIT);

    let whole = captured_buf.lock().unwrap().clone();
    let screen = support::screen_grid(complete_frames(&whole), 200, 60);
    let now_row = screen
        .iter()
        .position(|line| line.contains("\u{2501}\u{2501} Now"))
        .unwrap_or_else(|| panic!("expected a Now band on screen; got:\n{}", screen.join("\n")));
    assert_eq!(
        now_row,
        2 + 15,
        "expected the Now band centred at row 17; screen:\n{}",
        screen.join("\n")
    );

    wait_for_pattern(&captured_buf, b"Ended", ENDED_WAIT);
    send_bytes(&mut master, b"q");
    let status = wait_with_timeout(child, EXIT_WAIT);
    assert!(status.success(), "osi should exit 0, got {status:?}");

    std::thread::sleep(Duration::from_millis(200));
    assert_no_leftover_process(work.path());
}

/// A run this `osi` launched has a registry entry while it's live --
/// named by its own document and run directory in bare `osi`'s own
/// non-TTY list too -- and that entry is gone once the run ends.
/// Every wait here (two 20s pattern waits, a 10s poll, a 10s wait for
/// `Ended`, a 30s exit wait) is its own named step with its own cap;
/// none of them is a bare sleep, and none shares a cap with any
/// other.
#[test]
fn a_launched_run_appears_in_the_registry_while_live_and_is_gone_after_it_exits() {
    if !e2e_enabled() {
        eprintln!("skipping: OSI_E2E_COF not set or cof not on PATH");
        return;
    }
    let home = TestHome::new();
    let work = tempfile::tempdir().unwrap();
    let out_dir = tempfile::tempdir().unwrap();
    // The step runs until this test creates `release` (at most 60 s), so
    // the run is certainly still live when bare `osi` lists it below; a
    // fixed `sleep` could end first on a loaded machine.
    let release = work.path().join("release");
    let doc = write_doc(
        work.path(),
        "do.yml",
        &format!(
            "effects:\n  - name: slow\n    type: tool\n    provider: shell\n    params:\n      command: sh\n      args: [\"-c\", \"i=0; while [ ! -f '{}' ] && [ $i -lt 600 ]; do sleep 0.1; i=$((i+1)); done\"]\n      allowed_commands: [\"sh\"]\n",
            release.display()
        ),
    );
    let config = write_doc(work.path(), "config.json", SCRIPTED_CONFIG);

    let (master, slave_path) = open_pty();
    let mut master = master;
    let captured_buf = drain_continuously(master.try_clone().expect("dup the pty master"));

    let doc_arg = doc.as_os_str();
    let config_arg = config.as_os_str();
    let out_dir_arg = out_dir.path().as_os_str();
    let mut child = AutoKill::new(spawn_osi_on_pty(
        &home,
        &slave_path,
        &[doc_arg, config_arg, OsStr::new("--out-dir"), out_dir_arg],
    ));

    wait_for_pattern(&captured_buf, b"\x1b[?1049h", Duration::from_secs(20));
    wait_for_step_start(
        &out_dir.path().join("events.jsonl"),
        "prime.slow",
        Duration::from_secs(20),
    );

    let runs_dir = home.path().join("runs");
    // The entry is written once `run_start` is known, not instantly
    // at spawn -- polled rather than slept for a fixed delay, capped
    // at the 10s deadline just below (this step's own cap, not an
    // overall one shared with any other wait in this test).
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut entries = Vec::new();
    while Instant::now() < deadline {
        entries = registry_json_entries(&runs_dir);
        if !entries.is_empty() {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(
        entries.len(),
        1,
        "expected exactly one registry entry while the run is live, in {runs_dir:?}"
    );
    let entry: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&entries[0]).unwrap()).unwrap();
    assert_eq!(entry["engine"], "cof");
    assert_eq!(
        std::fs::canonicalize(entry["run_dir"].as_str().unwrap()).unwrap(),
        std::fs::canonicalize(out_dir.path()).unwrap()
    );
    assert_eq!(
        entry["launcher"].as_str().unwrap(),
        format!("osi {}", env!("CARGO_PKG_VERSION"))
    );
    // So this test's own cleanup can kill the engine directly, by its
    // own pid, if `AutoKill`'s drop ever has to fall back to killing
    // the launcher outright.
    child.set_engine_pid(engine_pid_for_doc(&runs_dir, out_dir.path()));

    // Bare `osi`, without a TTY, lists this same run while it's
    // still live -- the content check the registry entry's own
    // assertions above can't give: a liveness or process-scan defect
    // that makes a real `cof` run look dead (or unmatched) would
    // prune the entry above right out from under this list, or never
    // list it via the scan either.
    let discover = osi_command(&home)
        .current_dir(work.path())
        .output()
        .expect("spawn bare osi");
    assert!(discover.status.success());
    let discover_stdout = String::from_utf8_lossy(&discover.stdout);
    // Matched by this run's own, already-canonicalized orchestration
    // path (the registry entry's own `orchestration` field), not a
    // bare "do.yml" -- every pty test in this binary writes a
    // document of that same name, and `OSI_PROCESS_SCAN` is left on
    // for this one test (the one that exercises the scan itself), so
    // a "do.yml" match could just as well land on a different test's
    // own concurrently-running run.
    let own_orchestration = entry["orchestration"].as_str().unwrap();
    let discover_line = discover_stdout
        .lines()
        .find(|l| l.contains(own_orchestration))
        .unwrap_or_else(|| {
            panic!(
                "expected a line naming this run's own document ({own_orchestration}), got:\n{discover_stdout}"
            )
        });
    assert!(discover_line.contains("cof"));
    // The registry always wins over the process scan for a run found
    // by both (discovery.rs's own doc comment: deduplicated by pid,
    // registry entries added first) -- so the run directory bare
    // `osi` lists here is the registry entry's own `run_dir`, read
    // moments ago, not the scan's own cwd-derived guess. Checked
    // against that exact field, with the expected directory, the
    // entry and the line all shown on failure, rather than leaving a
    // mismatch with no way to tell which source actually won.
    let entry_run_dir = entry["run_dir"].as_str().unwrap();
    assert!(
        discover_line.contains(entry_run_dir),
        "expected the run directory {entry_run_dir:?} (from the registry entry {entry}) in: \
         {discover_line:?}"
    );
    assert_eq!(
        registry_json_entries(&runs_dir).len(),
        1,
        "discovery must not have disturbed the still-live entry"
    );
    std::fs::write(&release, b"").expect("release the step");

    // `q` opens a confirm-cancel dialog instead of quitting outright
    // as long as osi's own `child.try_wait()` hasn't yet observed the
    // engine exit -- waited out here on the header's own `Ended`
    // (the same fix #694 already gave the slow-streaming tests
    // above), rather than fighting that dialog from a test with no
    // plan to assert on it.
    wait_for_pattern(&captured_buf, b"Ended", Duration::from_secs(10));
    send_bytes(&mut master, b"q");
    let status = wait_with_timeout(child.into_inner(), Duration::from_secs(30));
    assert!(status.success(), "osi should exit 0, got {status:?}");

    std::thread::sleep(Duration::from_millis(200));
    let remaining = registry_json_entries(&runs_dir).len();
    assert_eq!(
        remaining, 0,
        "expected the registry entry to be gone once the run ended"
    );

    assert_no_leftover_process(work.path());
}

/// Issue #626 (updated by #678): `0`/`2` switch screens during a
/// live run, and the screen each one draws actually changes on
/// screen -- the Tape (its own list and Totals row) on `0`, screen
/// 2's own orchestration pane on `2`.
#[test]
fn screen_keys_switch_screens_during_a_live_run() {
    if !e2e_enabled() {
        eprintln!("skipping: OSI_E2E_COF not set or cof not on PATH");
        return;
    }
    let home = TestHome::new();
    let work = tempfile::tempdir().unwrap();
    let out_dir = tempfile::tempdir().unwrap();
    let doc = write_doc(
        work.path(),
        "do.yml",
        "effects:\n  - name: slow\n    type: tool\n    provider: shell\n    params:\n      command: tail\n      args: [\"-f\", \"/dev/null\"]\n      allowed_commands: [\"tail\"]\n",
    );
    let config = write_doc(work.path(), "config.json", SCRIPTED_CONFIG);

    let (master, slave_path) = open_pty();
    let mut master = master;
    let captured_buf = drain_continuously(master.try_clone().expect("dup the pty master"));

    let doc_arg = doc.as_os_str();
    let config_arg = config.as_os_str();
    let out_dir_arg = out_dir.path().as_os_str();
    let child = spawn_osi_on_pty(
        &home,
        &slave_path,
        &[doc_arg, config_arg, OsStr::new("--out-dir"), out_dir_arg],
    );

    wait_for_pattern(&captured_buf, b"\x1b[?1049h", Duration::from_secs(20));
    wait_for_step_start(
        &out_dir.path().join("events.jsonl"),
        "prime.slow",
        Duration::from_secs(20),
    );
    // Default is the Tape; this run is still live.
    wait_for_screen_texts(
        &captured_buf,
        &["Run Started", "Totals"],
        Duration::from_secs(10),
    );

    // `Flow ·` is the rail pane's own title, drawn only on the Flow
    // screen -- waited for on the rendered screen rather than a
    // fixed delay, since a key press only redraws the cells that
    // changed and a styled run is split by escapes in the raw
    // stream.
    send_bytes(&mut master, b"2");
    wait_for_screen_text(&captured_buf, "Flow \u{b7}", Duration::from_secs(10));

    // Same reasoning; `Tape ·` is the Tape's own pane title.
    send_bytes(&mut master, b"0");
    wait_for_screen_text(&captured_buf, "Tape \u{b7}", Duration::from_secs(10));

    // `q` while still running asks first; confirming both cancels
    // and leaves once the engine actually exits.
    send_bytes(&mut master, b"q");
    // Confirming a live-run cancel with `y` only works once the
    // confirm dialog is actually on screen -- a fixed delay here
    // raced it on a loaded machine (osi dropped the `y`, never
    // quit, and this hit its own exit wait's hard cap).
    wait_for_screen_text(&captured_buf, "cancel the run", Duration::from_secs(10));
    send_bytes(&mut master, b"y");
    // A live-run cancel kills the step's own subprocess before
    // osi can exit -- more headroom than a plain quit needs.
    let status = wait_with_timeout(child, Duration::from_secs(60));
    assert_eq!(
        status.code(),
        Some(130),
        "osi should exit 130 (cancelled), got {status:?}"
    );

    assert_no_leftover_process(work.path());
}

/// Issue #695: `3` opens the Store screen during a live run, with
/// the finished prompt's own tile on the area diagram and its own
/// row in the Largest Stores table; `↑↓` move the table's cursor,
/// `enter` opens the selected store's own step full-screen and
/// `esc` returns.
#[test]
fn pressing_3_during_a_live_run_opens_the_store_screen() {
    if !e2e_enabled() {
        eprintln!("skipping: OSI_E2E_COF not set or cof not on PATH");
        return;
    }
    let home = TestHome::new();
    let work = tempfile::tempdir().unwrap();
    let out_dir = tempfile::tempdir().unwrap();
    let replies = write_doc(
        work.path(),
        "replies.yaml",
        "prime.ask:\n  - text: \"hello back\"\n    tokens_sent: 3\n    tokens_received: 5\nprime.again:\n  - text: \"hi again\"\n    tokens_sent: 2\n    tokens_received: 4\n",
    );
    let doc = write_doc(
        work.path(),
        "do.yml",
        "adapter: scripted\nmodel: scripted-model\neffects:\n  - name: ask\n    type: prompt\n    template: \"hi\"\n  - name: again\n    type: prompt\n    template: \"hi again\"\n  - name: slow\n    type: tool\n    provider: shell\n    params:\n      command: tail\n      args: [\"-f\", \"/dev/null\"]\n      allowed_commands: [\"tail\"]\n",
    );
    let config = write_doc(work.path(), "config.json", &scripted_config(&replies));

    let (master, slave_path) = open_pty();
    let mut master = master;
    let captured_buf = drain_continuously(master.try_clone().expect("dup the pty master"));

    let doc_arg = doc.as_os_str();
    let config_arg = config.as_os_str();
    let out_dir_arg = out_dir.path().as_os_str();
    let child = spawn_osi_on_pty(
        &home,
        &slave_path,
        &[doc_arg, config_arg, OsStr::new("--out-dir"), out_dir_arg],
    );

    wait_for_pattern(&captured_buf, b"\x1b[?1049h", Duration::from_secs(20));
    wait_for_step_start(
        &out_dir.path().join("events.jsonl"),
        "prime.slow",
        Duration::from_secs(20),
    );
    std::thread::sleep(SIGNAL_DELAY);

    let before_3 = captured_buf.lock().unwrap().len();
    send_bytes(&mut master, b"3");
    wait_for_pattern_since(&captured_buf, before_3, b"STORE", Duration::from_secs(10));
    {
        let whole = captured_buf.lock().unwrap().clone();
        let screen = support::screen_grid(complete_frames(&whole), 200, 60).join("\n");
        assert!(
            screen.contains("STORE"),
            "expected the Store screen's own chip after pressing 3; screen:\n{screen}"
        );
        assert!(
            screen.contains("Largest Stores"),
            "expected the Largest Stores table after pressing 3; screen:\n{screen}"
        );
        assert!(
            screen.contains("ask · 8 t"),
            "expected the finished prompt's own tile or row, with its own tokens, to show on the Store screen; screen:\n{screen}"
        );
    }

    // Two token-bearing stores (`ask` and `again`), so `↓`/`↑` has
    // somewhere to actually move the cursor to -- a single-row table
    // would let the cursor stay put and still pass a check that only
    // looks for *some* redraw, which the ticking clock alone already
    // guarantees.
    // The table's own two rows (`ask` and `again`) are both already
    // on screen before either arrow key -- only the cursor glyph
    // itself moves, so waiting for either row's own text as new
    // bytes (`wait_for_pattern_since`) would wait for text that was
    // never going to be redrawn at all. Waited for on the rendered
    // screen grid instead, for the cursor actually being on the row
    // it belongs on.
    // `wait_for_screen` only ever returns once its own predicate has
    // held, and panics with the screen otherwise, so there is
    // nothing left here for a further assert to check.
    send_bytes(&mut master, b"\x1b[B");
    wait_for_screen(&captured_buf, Duration::from_secs(10), |screen| {
        screen
            .lines()
            .any(|l| l.contains('❯') && l.contains("again"))
    });

    send_bytes(&mut master, b"\x1b[A");
    wait_for_screen(&captured_buf, Duration::from_secs(10), |screen| {
        screen
            .lines()
            .any(|l| l.contains('❯') && l.contains("ask") && !l.contains("again"))
    });

    send_bytes(&mut master, b"\r");
    wait_for_screen_text(&captured_buf, "Selected", Duration::from_secs(10));
    send_bytes(&mut master, b"\x1b");
    std::thread::sleep(Duration::from_millis(400));

    // `q` while still running asks first; confirming both cancels
    // and leaves once the engine actually exits.
    send_bytes(&mut master, b"q");
    // Confirming a live-run cancel with `y` only works once the
    // confirm dialog is actually on screen -- a fixed delay here
    // raced it on a loaded machine (osi dropped the `y`, never
    // quit, and this hit its own exit wait's hard cap).
    wait_for_screen_text(&captured_buf, "cancel the run", Duration::from_secs(10));
    send_bytes(&mut master, b"y");
    // A live-run cancel kills the step's own subprocess before
    // osi can exit -- more headroom than a plain quit needs.
    let status = wait_with_timeout(child, Duration::from_secs(60));
    assert_eq!(
        status.code(),
        Some(130),
        "osi should exit 130 (cancelled), got {status:?}"
    );

    assert_no_leftover_process(work.path());
}

/// 100 columns and up at 30 rows and up shows the Largest Stores
/// table beside Readings; below 30 rows (still 100 columns and up)
/// Readings drops and the table keeps three rows; so does dropping
/// below 100 columns on width alone, with 30 rows to spare -- all
/// three picked up on the TUI's own next redraw, with no key needed.
#[test]
fn resizing_the_store_screen_drops_readings_below_30_rows() {
    if !e2e_enabled() {
        eprintln!("skipping: OSI_E2E_COF not set or cof not on PATH");
        return;
    }
    let home = TestHome::new();
    let work = tempfile::tempdir().unwrap();
    let out_dir = tempfile::tempdir().unwrap();
    let replies = write_doc(
        work.path(),
        "replies.yaml",
        "prime.ask:\n  - text: \"hello back\"\n    tokens_sent: 3\n    tokens_received: 5\n",
    );
    let doc = write_doc(
        work.path(),
        "do.yml",
        "adapter: scripted\nmodel: scripted-model\neffects:\n  - name: ask\n    type: prompt\n    template: \"hi\"\n  - name: slow\n    type: tool\n    provider: shell\n    params:\n      command: tail\n      args: [\"-f\", \"/dev/null\"]\n      allowed_commands: [\"tail\"]\n",
    );
    let config = write_doc(work.path(), "config.json", &scripted_config(&replies));

    let (master, slave_path) = open_pty();
    let mut master = master;
    let captured_buf = drain_continuously(master.try_clone().expect("dup the pty master"));
    let doc_arg = doc.as_os_str();
    let config_arg = config.as_os_str();
    let out_dir_arg = out_dir.path().as_os_str();
    let child = spawn_osi_on_pty(
        &home,
        &slave_path,
        &[doc_arg, config_arg, OsStr::new("--out-dir"), out_dir_arg],
    );

    wait_for_pattern(&captured_buf, b"\x1b[?1049h", Duration::from_secs(20));
    wait_for_step_start(
        &out_dir.path().join("events.jsonl"),
        "prime.slow",
        Duration::from_secs(20),
    );
    std::thread::sleep(SIGNAL_DELAY);

    resize_pty(&slave_path, 120, 30);
    let before_3 = captured_buf.lock().unwrap().len();
    send_bytes(&mut master, b"3");
    wait_for_pattern_since(
        &captured_buf,
        before_3,
        b"Readings",
        Duration::from_secs(10),
    );

    // Checked against new bytes actually having arrived, not just
    // the condition below -- it already holds from the first wait
    // at the top of this test, so a resize that drew nothing at all
    // (`resize_pty` silently doing nothing) would otherwise still
    // read as the TUI having picked it up.
    let before_resize = captured_buf.lock().unwrap().len();
    resize_pty(&slave_path, 120, 24);
    wait_for_screen(&captured_buf, Duration::from_secs(10), |screen| {
        captured_buf.lock().unwrap().len() > before_resize
            && !screen.contains("Readings")
            && screen.contains("Largest Stores")
    });

    // 80-99 columns drops Readings too, on width alone -- back to 30
    // rows (plenty), but narrow enough that the chart/table pane no
    // longer has room for a second pane beside it.
    let before_narrow = captured_buf.lock().unwrap().len();
    resize_pty(&slave_path, 90, 30);
    wait_for_screen(&captured_buf, Duration::from_secs(10), |screen| {
        captured_buf.lock().unwrap().len() > before_narrow
            && !screen.contains("Readings")
            && screen.contains("Largest Stores")
    });

    send_bytes(&mut master, b"q");
    // Confirming a live-run cancel with `y` only works once the
    // confirm dialog is actually on screen -- a fixed delay here
    // raced it on a loaded machine (osi dropped the `y`, never
    // quit, and this hit its own exit wait's hard cap).
    wait_for_screen_text(&captured_buf, "cancel the run", Duration::from_secs(10));
    send_bytes(&mut master, b"y");
    // A live-run cancel kills the step's own subprocess before
    // osi can exit -- more headroom than a plain quit needs.
    let status = wait_with_timeout(child, Duration::from_secs(60));
    assert_eq!(
        status.code(),
        Some(130),
        "osi should exit 130 (cancelled), got {status:?}"
    );
    assert_no_leftover_process(work.path());
}

/// §4: below 80 columns only the Tape is offered -- shrinking the
/// terminal while the Store is on screen bounces straight back to
/// the Tape, picked up on the TUI's own next redraw with no key
/// needed.
#[test]
fn resizing_below_80_columns_bounces_store_back_to_the_tape() {
    if !e2e_enabled() {
        eprintln!("skipping: OSI_E2E_COF not set or cof not on PATH");
        return;
    }
    let home = TestHome::new();
    let work = tempfile::tempdir().unwrap();
    let out_dir = tempfile::tempdir().unwrap();
    let (mut master, slave_path, child, captured_buf) =
        spawn_scripted_run_on_tape(&home, work.path(), out_dir.path());

    send_bytes(&mut master, b"3");
    wait_for_pattern(&captured_buf, b"STORE", Duration::from_secs(10));

    let before_60 = captured_buf.lock().unwrap().len();
    resize_pty(&slave_path, 60, 24);
    wait_for_pattern_since(&captured_buf, before_60, b"Tape", Duration::from_secs(10));
    {
        let whole = captured_buf.lock().unwrap().clone();
        let screen = support::screen_grid(complete_frames(&whole), 200, 60).join("\n");
        assert!(
            screen.contains("Tape"),
            "expected the Tape's own panel title once the terminal is too narrow for Store; screen:\n{screen}"
        );
        assert!(
            !screen.contains("STORE"),
            "the Store must not still be offered below 80 columns; screen:\n{screen}"
        );
    }

    send_bytes(&mut master, b"q");
    // Confirming a live-run cancel with `y` only works once the
    // confirm dialog is actually on screen -- a fixed delay here
    // raced it on a loaded machine (osi dropped the `y`, never
    // quit, and this hit its own exit wait's hard cap).
    wait_for_screen_text(&captured_buf, "cancel the run", Duration::from_secs(10));
    send_bytes(&mut master, b"y");
    // A live-run cancel kills the step's own subprocess before
    // osi can exit -- more headroom than a plain quit needs.
    let status = wait_with_timeout(child, Duration::from_secs(60));
    assert_eq!(
        status.code(),
        Some(130),
        "osi should exit 130 (cancelled), got {status:?}"
    );
    assert_no_leftover_process(work.path());
}

/// Issue #691's own acceptance item: pressing `2` during a live
/// `cof` run of a document with a named `if` opens the Flow screen
/// with the decision's own `◆` row and a matching story line;
/// `→`/`←` scroll the rail and turn follow off, then back on once
/// the scroll lands Now back in view; `⏎` opens the selection
/// full-screen and back; `f` toggles follow (the title's own `·
/// Following` marker); `?` opens Flow's own Help listing §4's own
/// keys, `esc` closes it. Every check reads the replayed screen
/// (`support::screen_grid`), not the raw byte stream, since a
/// differential redraw only retransmits the cells that changed.
#[test]
fn pressing_2_during_a_live_run_opens_the_flow_screen() {
    if !e2e_enabled() {
        eprintln!("skipping: OSI_E2E_COF not set or cof not on PATH");
        return;
    }
    let home = TestHome::new();
    let work = tempfile::tempdir().unwrap();
    let out_dir = tempfile::tempdir().unwrap();
    let doc = write_doc(
        work.path(),
        "do.yml",
        "effects:\n  - name: gate\n    type: if\n    if:\n      mode: cel\n      expr: \"true\"\n    then:\n      - name: slow\n        type: tool\n        provider: shell\n        params:\n          command: tail\n          args: [\"-f\", \"/dev/null\"]\n          allowed_commands: [\"tail\"]\n",
    );
    let config = write_doc(work.path(), "config.json", SCRIPTED_CONFIG);

    let (master, slave_path) = open_pty();
    let mut master = master;
    let captured_buf = drain_continuously(master.try_clone().expect("dup the pty master"));

    let doc_arg = doc.as_os_str();
    let config_arg = config.as_os_str();
    let out_dir_arg = out_dir.path().as_os_str();
    let child = spawn_osi_on_pty(
        &home,
        &slave_path,
        &[doc_arg, config_arg, OsStr::new("--out-dir"), out_dir_arg],
    );

    wait_for_pattern(&captured_buf, b"\x1b[?1049h", Duration::from_secs(20));
    wait_for_step_start(
        &out_dir.path().join("events.jsonl"),
        "prime.gate.slow",
        Duration::from_secs(20),
    );
    std::thread::sleep(SIGNAL_DELAY);

    send_bytes(&mut master, b"2");
    // The Tape's own detail pane can already show `→ then` before the
    // key lands, so the arrival of the Flow screen is read from the
    // replayed screen itself: its rail pane's title (`Flow ·`) is
    // drawn on no other screen. `meta.branch` reaches the live state
    // once cof writes it, and the TUI picks it up on its next poll, so
    // the decision row is polled for the same way rather than guessed
    // with a fixed sleep.
    let screen = wait_for_screen_text(&captured_buf, "Flow \u{b7}", Duration::from_secs(10));
    assert!(
        screen.contains("Flow \u{b7}"),
        "expected the Flow screen's own rail pane after pressing 2; screen:\n{screen}"
    );
    // The run's own level: `gate` is its one phase, `slow` the call
    // opened below it, and the Story names the branch it took. The
    // breadcrumb row (`run`) is drawn by the Flow alone.
    let screen = wait_for_screen_texts(
        &captured_buf,
        &[
            "■ Start",
            "◆",
            "● gate",
            "╚═ ● slow",
            "■ End",
            "Story",
            "run",
        ],
        Duration::from_secs(10),
    );
    {
        assert!(
            screen.contains("■ Start"),
            "expected the run's own Start sentinel after pressing 2; screen:\n{screen}"
        );
        assert!(
            screen.contains("◆"),
            "expected the named if's own decision row after pressing 2; screen:\n{screen}"
        );
        assert!(
            screen.contains("gate"),
            "expected gate's own row after pressing 2; screen:\n{screen}"
        );
        assert!(
            screen.contains("slow"),
            "expected the taken branch's own row after pressing 2; screen:\n{screen}"
        );
        assert!(
            screen.contains("■ End"),
            "expected the run's own End sentinel after pressing 2; screen:\n{screen}"
        );
        assert!(
            screen.contains("Story"),
            "expected the Story pane's own border title after pressing 2; screen:\n{screen}"
        );
        let breadcrumb_line = screen
            .lines()
            .find(|line| line.trim_matches('│').trim() == "run");
        assert!(
            breadcrumb_line.is_some(),
            "expected the level rail's own breadcrumb row (`run`) after pressing 2, a row \
             only the level rail draws; screen:\n{screen}"
        );
    }

    // → turns follow off, and ← then selects a phase; `f` follows
    // again.
    let before_right = captured_buf.lock().unwrap().len();
    send_bytes(&mut master, b"\x1b[C");
    std::thread::sleep(Duration::from_millis(400));
    assert!(
        captured_buf.lock().unwrap().len() > before_right,
        "pressing → drew nothing at all"
    );
    send_bytes(&mut master, b"\x1b[D");
    wait_for_screen(&captured_buf, Duration::from_secs(10), |screen| {
        screen.contains("Flow \u{b7}") && !screen.contains("Following")
    });
    send_bytes(&mut master, b"f");
    wait_for_screen_text(&captured_buf, "Following", Duration::from_secs(10));

    send_bytes(&mut master, b"\r");
    wait_for_screen_text(&captured_buf, "Selected", Duration::from_secs(10));
    send_bytes(&mut master, b"\r");
    std::thread::sleep(Duration::from_millis(500));

    // Toggling follow off then back on nets back to the same
    // title (`· Following` present once more) -- a live run's own
    // continuous spinner redraws regardless of either key, so the
    // single off state in between is not a reliable thing for a
    // real PTY to observe; the off state itself is a buffer-level
    // unit test (`keys::tests::flow_left_right_scroll_and_turn_
    // follow_off`).
    send_bytes(&mut master, b"f");
    std::thread::sleep(Duration::from_millis(300));
    send_bytes(&mut master, b"f");
    wait_for_screen_text(&captured_buf, "Following", Duration::from_secs(10));

    send_bytes(&mut master, b"?");
    wait_for_screen_texts(
        &captured_buf,
        &["Help", "select a phase"],
        Duration::from_secs(10),
    );
    send_bytes(&mut master, b"\x1b");
    std::thread::sleep(Duration::from_millis(500));

    send_bytes(&mut master, b"q");
    // Confirming a live-run cancel with `y` only works once the
    // confirm dialog is actually on screen -- a fixed delay here
    // raced it on a loaded machine (osi dropped the `y`, never
    // quit, and this hit its own exit wait's hard cap).
    wait_for_screen_text(&captured_buf, "cancel the run", Duration::from_secs(10));
    send_bytes(&mut master, b"y");
    // A live-run cancel kills the step's own subprocess before
    // osi can exit -- more headroom than a plain quit needs.
    let status = wait_with_timeout(child, Duration::from_secs(60));
    assert_eq!(
        status.code(),
        Some(130),
        "osi should exit 130 (cancelled), got {status:?}"
    );

    assert_no_leftover_process(work.path());
}

/// `↓`/`↑` select a row of the running phase opened below the
/// Flow's track, here a live loop's own passes, which turns follow
/// off; `f` turns it back on.
#[test]
fn flow_up_down_select_a_live_loops_own_lanes() {
    if !e2e_enabled() {
        eprintln!("skipping: OSI_E2E_COF not set or cof not on PATH");
        return;
    }
    let home = TestHome::new();
    let work = tempfile::tempdir().unwrap();
    let out_dir = tempfile::tempdir().unwrap();
    let doc = write_doc(
        work.path(),
        "do.yml",
        "interface:\n  inputs:\n    items: {type: array, default: [\"a\", \"b\", \"c\", \"d\"]}\neffects:\n  - type: loop\n    name: fan\n    each:\n      in: input.items\n    flow: tree\n    max_concurrency: 4\n    body:\n      - name: slow\n        type: tool\n        provider: shell\n        params:\n          command: tail\n          args: [\"-f\", \"/dev/null\"]\n          allowed_commands: [\"tail\"]\n",
    );
    let config = write_doc(work.path(), "config.json", SCRIPTED_CONFIG);

    let (master, slave_path) = open_pty();
    let mut master = master;
    let captured_buf = drain_continuously(master.try_clone().expect("dup the pty master"));

    let doc_arg = doc.as_os_str();
    let config_arg = config.as_os_str();
    let out_dir_arg = out_dir.path().as_os_str();
    let child = spawn_osi_on_pty(
        &home,
        &slave_path,
        &[doc_arg, config_arg, OsStr::new("--out-dir"), out_dir_arg],
    );

    wait_for_pattern(&captured_buf, b"\x1b[?1049h", Duration::from_secs(20));
    // Every lane is real and running at once (`max_concurrency: 4`),
    // so no row is a pass that hasn't started.
    wait_for_step_start(
        &out_dir.path().join("events.jsonl"),
        "prime.fan.iter_3.slow",
        Duration::from_secs(20),
    );
    std::thread::sleep(SIGNAL_DELAY);

    send_bytes(&mut master, b"2");
    wait_for_screen_texts(
        &captured_buf,
        &["4 at once", "╠═ ● a", "╠═ ● b", "╠═ ● c", "╚═ ● d"],
        Duration::from_secs(10),
    );

    // Following is on the first running lane, `a`: `↓` goes on to `b`,
    // which the Selected pane then names, and the title loses
    // `Following`.
    send_bytes(&mut master, b"\x1b[B");
    wait_for_screen(&captured_buf, Duration::from_secs(10), |screen| {
        screen.contains("iter_1 \u{203a} slow \u{b7} Selected") && !screen.contains("Following")
    });

    // `f` brings `Following` back.
    send_bytes(&mut master, b"f");
    wait_for_screen_text(&captured_buf, "Following", Duration::from_secs(10));

    send_bytes(&mut master, b"q");
    // Confirming a live-run cancel with `y` only works once the
    // confirm dialog is actually on screen -- a fixed delay here
    // raced it on a loaded machine (osi dropped the `y`, never
    // quit, and this hit its own exit wait's hard cap).
    wait_for_screen_text(&captured_buf, "cancel the run", Duration::from_secs(10));
    send_bytes(&mut master, b"y");
    // A live-run cancel kills the step's own subprocess before
    // osi can exit -- more headroom than a plain quit needs.
    let status = wait_with_timeout(child, Duration::from_secs(60));
    assert_eq!(
        status.code(),
        Some(130),
        "osi should exit 130 (cancelled), got {status:?}"
    );

    assert_no_leftover_process(work.path());
}

/// [`flow_levels_walk_a_while_loops_own_passes_and_back_out_to_the_run`]
/// and its electricity twin share this document: each pass's own
/// `slow` step holds until the test writes its own release file (at
/// most 60 s) -- every key and read the test makes while a pass is
/// current happens while that pass's `slow` step is still running,
/// instead of racing a fixed sleep.
fn doc_while_with_held_second_pass(release_1: &Path, release_2: &Path) -> String {
    format!(
        "effects:\n  - name: rounds\n    type: loop\n    while:\n      mode: cel\n      expr: \"state.iter.count < 2\"\n    max_iterations: 5\n    body:\n      - name: quick\n        type: tool\n        provider: shell\n        params:\n          command: sleep\n          args: [\"0\"]\n          allowed_commands: [\"sleep\"]\n      - name: slow\n        type: tool\n        provider: shell\n        params:\n          command: sh\n          args: [\"-c\", \"if [ {{{{_loop_index}}}} -eq 0 ]; then f='{}'; else f='{}'; fi; i=0; while [ ! -f $f ] && [ $i -lt 600 ]; do sleep 0.1; i=$((i+1)); done\"]\n          allowed_commands: [\"sh\"]\n  - name: after\n    type: tool\n    provider: shell\n    params:\n      command: sleep\n      args: [\"0.1\"]\n      allowed_commands: [\"sleep\"]\n",
        release_1.display(),
        release_2.display()
    )
}

/// `t` shows the Flow's timeline and `t` again its stations, while
/// the run goes on; `↓` there selects the next call. Two passes run at once,
/// each holding until the test ends the run.
fn t_toggles_the_flows_timeline(config_text: &str, engine: &[&str]) {
    let home = TestHome::new();
    let work = tempfile::tempdir().unwrap();
    let out_dir = tempfile::tempdir().unwrap();
    let doc = write_doc(
        work.path(),
        "do.yml",
        "interface:\n  inputs:\n    items: {type: array, default: [\"a\", \"b\"]}\neffects:\n  - type: loop\n    name: fan\n    each:\n      in: input.items\n    flow: tree\n    max_concurrency: 2\n    body:\n      - name: slow\n        type: tool\n        provider: shell\n        params:\n          command: tail\n          args: [\"-f\", \"/dev/null\"]\n          allowed_commands: [\"tail\"]\n",
    );
    let config = write_doc(work.path(), "config.json", config_text);

    let (master, slave_path) = open_pty();
    let mut master = master;
    let captured_buf = drain_continuously(master.try_clone().expect("dup the pty master"));
    let mut args = vec![doc.as_os_str(), config.as_os_str()];
    args.extend(engine.iter().map(OsStr::new));
    args.extend([OsStr::new("--out-dir"), out_dir.path().as_os_str()]);
    let child = spawn_osi_on_pty(&home, &slave_path, &args);

    wait_for_pattern(&captured_buf, b"\x1b[?1049h", Duration::from_secs(20));
    for pass in ["prime.fan.iter_0.slow", "prime.fan.iter_1.slow"] {
        wait_for_step_start(
            &out_dir.path().join("events.jsonl"),
            pass,
            Duration::from_secs(20),
        );
    }

    let stations = |screen: &str| {
        [
            "\u{25be} Now",
            "t Timeline",
            "\u{2191}\u{2193} Lane",
            "Following",
        ]
        .iter()
        .all(|text| screen.contains(text))
            && !screen.contains("per column")
    };
    send_bytes(&mut master, b"2");
    wait_for_screen(&captured_buf, Duration::from_secs(10), stations);

    // The two passes overlap, so each has a row of its own.
    send_bytes(&mut master, b"t");
    wait_for_screen(&captured_buf, Duration::from_secs(10), |screen| {
        [
            "run \u{203a} timeline",
            "per column",
            "2 at once \u{b7} 2 rows",
            "\u{2560}\u{2550} a ",
            "\u{255a}\u{2550} b ",
            "t Stations",
            "\u{2191}\u{2193} Call",
            "Following",
        ]
        .iter()
        .all(|text| screen.contains(text))
            && !screen.contains("\u{25be} Now")
    });

    // `↓` goes on from the followed call to the one below it.
    send_bytes(&mut master, b"\x1b[B");
    wait_for_screen(&captured_buf, Duration::from_secs(10), |screen| {
        screen.contains("iter_1 \u{203a} slow \u{b7} Selected")
            && screen.contains("run \u{203a} timeline")
            && !screen.contains("Following")
    });
    send_bytes(&mut master, b"f");
    wait_for_screen_texts(
        &captured_buf,
        &["Following", "run \u{203a} timeline"],
        Duration::from_secs(10),
    );

    send_bytes(&mut master, b"t");
    wait_for_screen(&captured_buf, Duration::from_secs(10), stations);

    send_bytes(&mut master, b"q");
    wait_for_screen_text(&captured_buf, "cancel the run", Duration::from_secs(10));
    send_bytes(&mut master, b"y");
    let status = wait_with_timeout(child, Duration::from_secs(60));
    assert_eq!(status.code(), Some(130), "osi's exit after a cancel");
    assert_no_leftover_process(work.path());
}

#[test]
fn t_toggles_the_flows_timeline_on_cof() {
    if !e2e_enabled() {
        eprintln!("skipping: OSI_E2E_COF not set or cof not on PATH");
        return;
    }
    t_toggles_the_flows_timeline(SCRIPTED_CONFIG, &[]);
}

#[test]
fn t_toggles_the_flows_timeline_on_electricity() {
    if !e2e_electricity_enabled() {
        eprintln!("skipping: OSI_E2E_ELECTRICITY not set or electricity not on PATH");
        return;
    }
    t_toggles_the_flows_timeline(ELECTRICITY_CONFIG, &["--engine", "electricity"]);
}

/// Issue #863's own levels, on a sequential `while` loop of two
/// passes (a quick step, then one that holds until the test
/// releases it), followed by one more step: while the passes run,
/// with no key pressed, the Flow stays at the run's own level with
/// the running pass opened below the track; `enter` on the loop goes
/// into that pass; `[` and `]` walk to the other pass and back; `esc`
/// shows the run's own level again; `f` follows there.
#[test]
fn flow_levels_walk_a_while_loops_own_passes_and_back_out_to_the_run() {
    if !e2e_enabled() {
        eprintln!("skipping: OSI_E2E_COF not set or cof not on PATH");
        return;
    }
    let home = TestHome::new();
    let work = tempfile::tempdir().unwrap();
    let out_dir = tempfile::tempdir().unwrap();
    let release_1 = work.path().join("release-1");
    let release_2 = work.path().join("release-2");
    let doc = write_doc(
        work.path(),
        "do.yml",
        &doc_while_with_held_second_pass(&release_1, &release_2),
    );
    let config = write_doc(work.path(), "config.json", SCRIPTED_CONFIG);

    let (master, slave_path) = open_pty();
    let mut master = master;
    let captured_buf = drain_continuously(master.try_clone().expect("dup the pty master"));

    let doc_arg = doc.as_os_str();
    let config_arg = config.as_os_str();
    let out_dir_arg = out_dir.path().as_os_str();
    let child = spawn_osi_on_pty(
        &home,
        &slave_path,
        &[doc_arg, config_arg, OsStr::new("--out-dir"), out_dir_arg],
    );

    wait_for_pattern(&captured_buf, b"\x1b[?1049h", Duration::from_secs(20));
    wait_for_step_start(
        &out_dir.path().join("events.jsonl"),
        "prime.rounds.iter_0.slow",
        Duration::from_secs(20),
    );
    std::thread::sleep(SIGNAL_DELAY);

    send_bytes(&mut master, b"2");
    // Pass 1 is live, no key pressed yet: the run's own level, with
    // the running pass opened below it.
    wait_for_screen_texts(
        &captured_buf,
        &[
            "■ Start",
            "● rounds",
            "■ End",
            "pass 1 of ≤5",
            "╠═ ● slow",
            "╚═ ✓ quick",
        ],
        Duration::from_secs(10),
    );

    // Only now does pass 1's `slow` step end.
    std::fs::write(&release_1, b"").expect("release pass 1's slow step");

    // Pass 2 starts on its own, with follow still on and no key
    // pressed -- the level stays the run's own.
    wait_for_step_start(
        &out_dir.path().join("events.jsonl"),
        "prime.rounds.iter_1.slow",
        Duration::from_secs(20),
    );
    wait_for_screen_texts(
        &captured_buf,
        &[
            "■ Start",
            "pass 2 of ≤5",
            "╠═ ● slow",
            "╚═ ✓ quick",
            "Following",
        ],
        Duration::from_secs(10),
    );

    // `→` turns follow off, `←` selects the last phase and then
    // the loop's own, and
    // `enter` goes into its running pass: the breadcrumb names it and
    // the track holds its own two steps.
    send_bytes(&mut master, b"\x1b[C");
    wait_for_screen(&captured_buf, Duration::from_secs(10), |screen| {
        screen.contains("Flow \u{b7}") && !screen.contains("Following")
    });
    send_bytes(&mut master, b"\x1b[D");
    wait_for_screen_text(
        &captured_buf,
        "after \u{b7} Selected",
        Duration::from_secs(10),
    );
    send_bytes(&mut master, b"\x1b[D");
    wait_for_screen_text(
        &captured_buf,
        "\u{256d}\u{2500} rounds",
        Duration::from_secs(10),
    );
    send_bytes(&mut master, b"\r");
    wait_for_screen(&captured_buf, Duration::from_secs(10), |screen| {
        screen.contains("rounds 2 of ≤5")
            && screen.contains("✓ quick")
            && screen.contains("● slow")
            && !screen.contains("■ Start")
    });

    // `[` shows pass 1 again: its own breadcrumb, both of its steps
    // (long since finished), and no `Following` any more.
    send_bytes(&mut master, b"[");
    wait_for_screen(&captured_buf, Duration::from_secs(10), |screen| {
        screen.contains("rounds 1 of ≤5")
            && screen.contains("quick")
            && screen.contains("slow")
            && !screen.contains("Following")
    });

    // `]` shows pass 2 again, still with follow off.
    send_bytes(&mut master, b"]");
    wait_for_screen(&captured_buf, Duration::from_secs(10), |screen| {
        screen.contains("rounds 2 of ≤5") && !screen.contains("Following")
    });

    // `esc` shows the run's own level: the loop collapsed to one
    // station, naming its own progress, between the run's own
    // Start and End.
    send_bytes(&mut master, b"\x1b");
    wait_for_screen(&captured_buf, Duration::from_secs(10), |screen| {
        screen.contains("■ Start")
            && screen.contains("rounds")
            && screen.contains("2 of ≤5")
            && screen.contains("■ End")
    });

    // `enter` on the loop's own station goes back in, to its last
    // pass's own two steps.
    send_bytes(&mut master, b"\r");
    wait_for_screen(&captured_buf, Duration::from_secs(10), |screen| {
        screen.contains("rounds 2 of ≤5") && screen.contains("quick") && screen.contains("slow")
    });

    // `f` follows again, at the run's own level.
    send_bytes(&mut master, b"f");
    wait_for_screen_texts(
        &captured_buf,
        &["Following", "■ Start", "pass 2 of ≤5"],
        Duration::from_secs(10),
    );

    // Every key and read above has happened while pass 2's `slow`
    // step was still parked on `release_2` -- only now does it end.
    std::fs::write(&release_2, b"").expect("release pass 2's slow step");

    wait_for_pattern(&captured_buf, b"Ended", Duration::from_secs(30));
    send_bytes(&mut master, b"q");
    let status = wait_with_timeout(child, Duration::from_secs(30));
    assert!(status.success(), "osi should exit 0, got {status:?}");

    assert_no_leftover_process(work.path());
}

/// [`flow_levels_walk_a_while_loops_own_passes_and_back_out_to_the_run`],
/// against a real `electricity` build instead of `cof`.
#[test]
fn flow_levels_walk_a_while_loops_own_passes_and_back_out_to_the_run_on_electricity() {
    if !e2e_electricity_enabled() {
        eprintln!("skipping: OSI_E2E_ELECTRICITY not set or electricity not on PATH");
        return;
    }
    let home = TestHome::new();
    let work = tempfile::tempdir().unwrap();
    let out_dir = tempfile::tempdir().unwrap();
    let release_1 = work.path().join("release-1");
    let release_2 = work.path().join("release-2");
    let doc = write_doc(
        work.path(),
        "do.yml",
        &doc_while_with_held_second_pass(&release_1, &release_2),
    );
    let config = write_doc(work.path(), "config.json", ELECTRICITY_CONFIG);

    let (master, slave_path) = open_pty();
    let mut master = master;
    let captured_buf = drain_continuously(master.try_clone().expect("dup the pty master"));

    let doc_arg = doc.as_os_str();
    let config_arg = config.as_os_str();
    let out_dir_arg = out_dir.path().as_os_str();
    let child = spawn_osi_on_pty(
        &home,
        &slave_path,
        &[
            doc_arg,
            config_arg,
            OsStr::new("--engine"),
            OsStr::new("electricity"),
            OsStr::new("--out-dir"),
            out_dir_arg,
        ],
    );

    wait_for_pattern(&captured_buf, b"\x1b[?1049h", Duration::from_secs(20));
    wait_for_step_start(
        &out_dir.path().join("events.jsonl"),
        "prime.rounds.iter_0.slow",
        Duration::from_secs(20),
    );
    std::thread::sleep(SIGNAL_DELAY);

    send_bytes(&mut master, b"2");
    wait_for_screen_texts(
        &captured_buf,
        &[
            "■ Start",
            "● rounds",
            "■ End",
            "pass 1 of ≤5",
            "╠═ ● slow",
            "╚═ ✓ quick",
        ],
        Duration::from_secs(10),
    );

    std::fs::write(&release_1, b"").expect("release pass 1's slow step");

    wait_for_step_start(
        &out_dir.path().join("events.jsonl"),
        "prime.rounds.iter_1.slow",
        Duration::from_secs(20),
    );
    wait_for_screen_texts(
        &captured_buf,
        &[
            "■ Start",
            "pass 2 of ≤5",
            "╠═ ● slow",
            "╚═ ✓ quick",
            "Following",
        ],
        Duration::from_secs(10),
    );

    // `→` turns follow off, `←` selects the last phase and then
    // the loop's own, and
    // `enter` goes into its running pass: the breadcrumb names it and
    // the track holds its own two steps.
    send_bytes(&mut master, b"\x1b[C");
    wait_for_screen(&captured_buf, Duration::from_secs(10), |screen| {
        screen.contains("Flow \u{b7}") && !screen.contains("Following")
    });
    send_bytes(&mut master, b"\x1b[D");
    wait_for_screen_text(
        &captured_buf,
        "after \u{b7} Selected",
        Duration::from_secs(10),
    );
    send_bytes(&mut master, b"\x1b[D");
    wait_for_screen_text(
        &captured_buf,
        "\u{256d}\u{2500} rounds",
        Duration::from_secs(10),
    );
    send_bytes(&mut master, b"\r");
    wait_for_screen(&captured_buf, Duration::from_secs(10), |screen| {
        screen.contains("rounds 2 of ≤5")
            && screen.contains("✓ quick")
            && screen.contains("● slow")
            && !screen.contains("■ Start")
    });

    send_bytes(&mut master, b"[");
    wait_for_screen(&captured_buf, Duration::from_secs(10), |screen| {
        screen.contains("rounds 1 of ≤5")
            && screen.contains("quick")
            && screen.contains("slow")
            && !screen.contains("Following")
    });

    send_bytes(&mut master, b"]");
    wait_for_screen(&captured_buf, Duration::from_secs(10), |screen| {
        screen.contains("rounds 2 of ≤5") && !screen.contains("Following")
    });

    send_bytes(&mut master, b"\x1b");
    wait_for_screen(&captured_buf, Duration::from_secs(10), |screen| {
        screen.contains("■ Start")
            && screen.contains("rounds")
            && screen.contains("2 of ≤5")
            && screen.contains("■ End")
    });

    send_bytes(&mut master, b"\r");
    wait_for_screen(&captured_buf, Duration::from_secs(10), |screen| {
        screen.contains("rounds 2 of ≤5") && screen.contains("quick") && screen.contains("slow")
    });

    // `f` follows again, at the run's own level.
    send_bytes(&mut master, b"f");
    wait_for_screen_texts(
        &captured_buf,
        &["Following", "■ Start", "pass 2 of ≤5"],
        Duration::from_secs(10),
    );

    // Every key and read above has happened while pass 2's `slow`
    // step was still parked on `release_2` -- only now does it end.
    std::fs::write(&release_2, b"").expect("release pass 2's slow step");

    wait_for_pattern(&captured_buf, b"Ended", Duration::from_secs(30));
    send_bytes(&mut master, b"q");
    let status = wait_with_timeout(child, Duration::from_secs(30));
    assert!(status.success(), "osi should exit 0, got {status:?}");

    assert_no_leftover_process(work.path());
}

/// Issue #693 item 4: two unnamed `if`s sharing the same host, one
/// resolving `then` and the other `else`: the Flow's Story reads each
/// one's own condition and branch, never the other's.
#[test]
fn two_unnamed_ifs_on_one_host_each_read_their_own_decision() {
    if !e2e_enabled() {
        eprintln!("skipping: OSI_E2E_COF not set or cof not on PATH");
        return;
    }
    let home = TestHome::new();
    let work = tempfile::tempdir().unwrap();
    let out_dir = tempfile::tempdir().unwrap();
    let doc = write_doc(
        work.path(),
        "do.yml",
        "effects:\n  - type: if\n    if:\n      mode: cel\n      expr: \"true\"\n    then:\n      - name: a_then\n        type: tool\n        provider: shell\n        params:\n          command: sleep\n          args: [\"0.1\"]\n          allowed_commands: [\"sleep\"]\n    else:\n      - name: a_else\n        type: tool\n        provider: shell\n        params:\n          command: sleep\n          args: [\"0.1\"]\n          allowed_commands: [\"sleep\"]\n  - type: if\n    if:\n      mode: cel\n      expr: \"false\"\n    then:\n      - name: b_then\n        type: tool\n        provider: shell\n        params:\n          command: sleep\n          args: [\"0.1\"]\n          allowed_commands: [\"sleep\"]\n    else:\n      - name: b_else\n        type: tool\n        provider: shell\n        params:\n          command: sleep\n          args: [\"0.1\"]\n          allowed_commands: [\"sleep\"]\n",
    );
    let config = write_doc(work.path(), "config.json", SCRIPTED_CONFIG);

    let (master, slave_path) = open_pty();
    let mut master = master;
    let captured_buf = drain_continuously(master.try_clone().expect("dup the pty master"));

    let doc_arg = doc.as_os_str();
    let config_arg = config.as_os_str();
    let out_dir_arg = out_dir.path().as_os_str();
    let child = spawn_osi_on_pty(
        &home,
        &slave_path,
        &[doc_arg, config_arg, OsStr::new("--out-dir"), out_dir_arg],
    );

    wait_for_pattern(&captured_buf, b"\x1b[?1049h", Duration::from_secs(20));
    let screen = wait_for_screen_text(&captured_buf, "Ended", Duration::from_secs(20));
    assert!(
        screen.contains("Ended"),
        "expected the run to have ended; screen:\n{screen}"
    );

    std::thread::sleep(SIGNAL_DELAY);
    send_bytes(&mut master, b"2");
    let screen = wait_for_screen_text(&captured_buf, "Flow \u{b7}", Duration::from_secs(10));
    assert!(
        screen.contains("Flow \u{b7}"),
        "expected the Flow screen after pressing 2; screen:\n{screen}"
    );

    // Each decision's own branch, in the Story in plan order.
    let screen = wait_for_screen_texts(
        &captured_buf,
        &[
            "\u{2713} a_then",
            "\u{2713} b_else",
            "if true \u{2192} then",
            "if false \u{2192} else",
        ],
        Duration::from_secs(10),
    );
    assert!(
        screen.find("if true \u{2192} then") < screen.find("if false \u{2192} else"),
        "expected a's decision above b's; screen:\n{screen}"
    );

    send_bytes(&mut master, b"q");
    let status = wait_with_timeout(child, Duration::from_secs(30));
    assert!(status.success(), "osi should exit 0, got {status:?}");
    std::thread::sleep(Duration::from_millis(200));
    assert_no_leftover_process(work.path());
}

/// Issue #779: an unnamed `if` (`a`) whose taken branch is an empty
/// `else`, so neither of its own branches ever gets a real step: the
/// Story reads it as settled with nothing run (`→ none`), and its step
/// keeps its place on the Flow's track before the step of a later
/// unnamed `if` (`b`), in plan order.
#[test]
fn an_unnamed_ifs_decision_without_evidence_draws_before_a_later_resolved_one() {
    if !e2e_enabled() {
        eprintln!("skipping: OSI_E2E_COF not set or cof not on PATH");
        return;
    }
    let home = TestHome::new();
    let work = tempfile::tempdir().unwrap();
    let out_dir = tempfile::tempdir().unwrap();
    let doc = write_doc(
        work.path(),
        "do.yml",
        "effects:\n  - type: if\n    if:\n      mode: cel\n      expr: \"false\"\n    then:\n      - name: a_then\n        type: tool\n        provider: shell\n        params:\n          command: sleep\n          args: [\"0.1\"]\n          allowed_commands: [\"sleep\"]\n  - type: if\n    if:\n      mode: cel\n      expr: \"true\"\n    then:\n      - name: b_then\n        type: tool\n        provider: shell\n        params:\n          command: sleep\n          args: [\"0.1\"]\n          allowed_commands: [\"sleep\"]\n",
    );
    let config = write_doc(work.path(), "config.json", SCRIPTED_CONFIG);

    let (master, slave_path) = open_pty();
    let mut master = master;
    let captured_buf = drain_continuously(master.try_clone().expect("dup the pty master"));

    let doc_arg = doc.as_os_str();
    let config_arg = config.as_os_str();
    let out_dir_arg = out_dir.path().as_os_str();
    let child = spawn_osi_on_pty(
        &home,
        &slave_path,
        &[doc_arg, config_arg, OsStr::new("--out-dir"), out_dir_arg],
    );

    wait_for_pattern(&captured_buf, b"\x1b[?1049h", Duration::from_secs(20));
    let screen = wait_for_screen_text(&captured_buf, "Ended", Duration::from_secs(20));
    assert!(
        screen.contains("Ended"),
        "expected the run to have ended; screen:\n{screen}"
    );

    std::thread::sleep(SIGNAL_DELAY);
    send_bytes(&mut master, b"2");
    let screen = wait_for_screen_text(&captured_buf, "Flow \u{b7}", Duration::from_secs(10));
    assert!(
        screen.contains("Flow \u{b7}"),
        "expected the Flow screen after pressing 2; screen:\n{screen}"
    );
    wait_for_screen_texts(
        &captured_buf,
        &[
            "\u{b7} a_then",
            "\u{2713} b_then",
            "if false \u{2192} none",
            "if true \u{2192} then",
        ],
        Duration::from_secs(10),
    );

    let whole = captured_buf.lock().unwrap().clone();
    let grid = support::screen_grid(complete_frames(&whole), 200, 60);
    let screen = grid.join("\n");
    let (a_row, a_col) = find_text(&grid, "\u{b7} a_then")
        .unwrap_or_else(|| panic!("expected a's own step on the track; screen:\n{screen}"));
    let (b_row, b_col) = find_text(&grid, "\u{2713} b_then")
        .unwrap_or_else(|| panic!("expected b's own step on the track; screen:\n{screen}"));
    assert_eq!(a_row, b_row, "expected one track; screen:\n{screen}");
    assert!(
        a_col < b_col,
        "expected a's step before b's, in plan order; screen:\n{screen}"
    );

    send_bytes(&mut master, b"q");
    let status = wait_with_timeout(child, Duration::from_secs(30));
    assert!(status.success(), "osi should exit 0, got {status:?}");
    std::thread::sleep(Duration::from_millis(200));
    assert_no_leftover_process(work.path());
}

/// §4: at 80×24 the Flow's own Story pane drops, picked up on the TUI's own next redraw with no key needed; below
/// 80 columns the Flow isn't offered at all, bouncing to the Tape
/// the same way the Signal does.
#[test]
fn resizing_the_flow_screen_drops_the_story_pane_then_bounces_to_the_tape() {
    if !e2e_enabled() {
        eprintln!("skipping: OSI_E2E_COF not set or cof not on PATH");
        return;
    }
    let home = TestHome::new();
    let work = tempfile::tempdir().unwrap();
    let out_dir = tempfile::tempdir().unwrap();
    let (mut master, slave_path, child, captured_buf) =
        spawn_scripted_run_on_tape(&home, work.path(), out_dir.path());

    let before_2 = captured_buf.lock().unwrap().len();
    send_bytes(&mut master, b"2");
    wait_for_pattern_since(&captured_buf, before_2, b"Story", Duration::from_secs(10));

    // Checked against new bytes having actually arrived since this
    // resize, not just the condition below -- a previous frame could
    // already happen to show no Story pane.
    let before_80 = captured_buf.lock().unwrap().len();
    resize_pty(&slave_path, 80, 24);
    wait_for_screen(&captured_buf, Duration::from_secs(10), |screen| {
        captured_buf.lock().unwrap().len() > before_80
            && !screen.contains("Story")
            && screen.contains("slow")
    });

    let before_60 = captured_buf.lock().unwrap().len();
    resize_pty(&slave_path, 60, 24);
    wait_for_pattern_since(&captured_buf, before_60, b"Tape", Duration::from_secs(10));
    {
        let whole = captured_buf.lock().unwrap().clone();
        let screen = support::screen_grid(complete_frames(&whole), 200, 60).join("\n");
        assert!(
            screen.contains("Tape"),
            "expected the Tape's own panel title once the terminal is too narrow for Flow; screen:\n{screen}"
        );
        assert!(
            !screen.contains("Flow"),
            "Flow must not still be offered below 80 columns; screen:\n{screen}"
        );
    }

    send_bytes(&mut master, b"q");
    // Confirming a live-run cancel with `y` only works once the
    // confirm dialog is actually on screen -- a fixed delay here
    // raced it on a loaded machine (osi dropped the `y`, never
    // quit, and this hit its own exit wait's hard cap).
    wait_for_screen_text(&captured_buf, "cancel the run", Duration::from_secs(10));
    send_bytes(&mut master, b"y");
    // A live-run cancel kills the step's own subprocess before
    // osi can exit -- more headroom than a plain quit needs.
    let status = wait_with_timeout(child, Duration::from_secs(60));
    assert_eq!(
        status.code(),
        Some(130),
        "osi should exit 130 (cancelled), got {status:?}"
    );
    assert_no_leftover_process(work.path());
}

/// Issue #688: pressing `1` opens the Signal screen during a live
/// run, with the Now sweep on the trace and the running step's own
/// name below it; `←`/`→` scrub the cursor and `n` returns it to
/// Now; `+`/`-` zoom the column width; `⏎` opens the step under the
/// cursor full-screen and `esc` returns; `0` goes back to the Tape.
#[test]
fn pressing_1_during_a_live_run_opens_the_signal_screen() {
    if !e2e_enabled() {
        eprintln!("skipping: OSI_E2E_COF not set or cof not on PATH");
        return;
    }
    let home = TestHome::new();
    let work = tempfile::tempdir().unwrap();
    let out_dir = tempfile::tempdir().unwrap();
    let (mut master, _slave_path, child, captured_buf) =
        spawn_scripted_run_on_tape(&home, work.path(), out_dir.path());

    send_bytes(&mut master, b"1");
    // The replayed screen, not the bytes drawn since the key press: a
    // screen switch redraws only the cells that changed, so text that
    // sits in the same cells on both screens is never sent again.
    let screen = wait_for_screen_texts(
        &captured_buf,
        &["SIGNAL", "┃", "slow"],
        Duration::from_secs(10),
    );
    assert!(
        screen.contains("SIGNAL"),
        "expected the Signal screen's own chip after pressing 1; got:\n{screen}"
    );
    assert!(
        screen.contains('┃'),
        "expected the Now sweep on the trace; got:\n{screen}"
    );
    assert!(
        screen.contains("slow"),
        "expected the running step's own row; got:\n{screen}"
    );

    // Scrub left, then right, then zoom in and out, then back to
    // Now -- this fixture's own single, always-running step gives
    // no second step for a scrub to change the selection to, and a
    // live run's own spinner redraws regardless of any key here, so
    // this only checks that none of these keys breaks the screen;
    // the cursor's own distinct rendering, separate from the Now
    // sweep, is a buffer-level unit test (`tui.rs`'s own
    // `a_scrubbed_cursor_is_drawn_distinctly_from_the_now_sweep`).
    for key in [&b"\x1b[D"[..], b"\x1b[C", b"+", b"-", b"n"] {
        send_bytes(&mut master, key);
        std::thread::sleep(Duration::from_millis(300));
    }
    {
        let snapshot = captured_buf.lock().unwrap().clone();
        let rendered = String::from_utf8_lossy(&snapshot);
        assert!(
            rendered.contains("Signal"),
            "the Signal screen must still be showing after scrub/zoom/n; got:\n{rendered:?}"
        );
    }

    let before_enter = captured_buf.lock().unwrap().len();
    send_bytes(&mut master, b"\r");
    std::thread::sleep(Duration::from_millis(300));
    send_bytes(&mut master, b"\x1b");
    std::thread::sleep(Duration::from_millis(300));
    {
        let after = captured_buf.lock().unwrap()[before_enter..].to_vec();
        let rendered = String::from_utf8_lossy(&after);
        assert!(
            rendered.contains("Signal"),
            "expected the Signal screen back after ⏎ then esc; got:\n{rendered:?}"
        );
    }

    let before_0 = captured_buf.lock().unwrap().len();
    send_bytes(&mut master, b"0");
    wait_for_pattern_since(&captured_buf, before_0, b"TAPE", Duration::from_secs(10));
    {
        let after = captured_buf.lock().unwrap()[before_0..].to_vec();
        let rendered = String::from_utf8_lossy(&after);
        assert!(
            rendered.contains("TAPE"),
            "expected the Tape's own chip after pressing 0; got:\n{rendered:?}"
        );
    }

    send_bytes(&mut master, b"q");
    // Confirming a live-run cancel with `y` only works once the
    // confirm dialog is actually on screen -- a fixed delay here
    // raced it on a loaded machine (osi dropped the `y`, never
    // quit, and this hit its own exit wait's hard cap).
    wait_for_screen_text(&captured_buf, "cancel the run", Duration::from_secs(10));
    send_bytes(&mut master, b"y");
    // A live-run cancel kills the step's own subprocess before
    // osi can exit -- more headroom than a plain quit needs.
    let status = wait_with_timeout(child, Duration::from_secs(60));
    assert_eq!(
        status.code(),
        Some(130),
        "osi should exit 130 (cancelled), got {status:?}"
    );

    assert_no_leftover_process(work.path());
}

/// 120×30 and up shows the Now pane with Readings beside it;
/// 80-119 drops Readings and keeps the Now pane's own running rows
/// alone -- picked up on the TUI's own next redraw, with no key of
/// its own needed.
#[test]
fn resizing_the_signal_screen_drops_readings_at_80_columns() {
    if !e2e_enabled() {
        eprintln!("skipping: OSI_E2E_COF not set or cof not on PATH");
        return;
    }
    let home = TestHome::new();
    let work = tempfile::tempdir().unwrap();
    let out_dir = tempfile::tempdir().unwrap();
    let (mut master, slave_path, child, captured_buf) =
        spawn_scripted_run_on_tape(&home, work.path(), out_dir.path());

    send_bytes(&mut master, b"1");
    wait_for_pattern(&captured_buf, b"Readings", Duration::from_secs(10));

    // Checked against new bytes having actually arrived since this
    // resize, not just the condition below -- a previous frame could
    // already happen to show no Readings pane.
    let before_80 = captured_buf.lock().unwrap().len();
    resize_pty(&slave_path, 80, 24);
    wait_for_screen(&captured_buf, Duration::from_secs(10), |screen| {
        captured_buf.lock().unwrap().len() > before_80
            && !screen.contains("Readings")
            && screen.contains("slow")
    });

    send_bytes(&mut master, b"q");
    // Confirming a live-run cancel with `y` only works once the
    // confirm dialog is actually on screen -- a fixed delay here
    // raced it on a loaded machine (osi dropped the `y`, never
    // quit, and this hit its own exit wait's hard cap).
    wait_for_screen_text(&captured_buf, "cancel the run", Duration::from_secs(10));
    send_bytes(&mut master, b"y");
    // A live-run cancel kills the step's own subprocess before
    // osi can exit -- more headroom than a plain quit needs.
    let status = wait_with_timeout(child, Duration::from_secs(60));
    assert_eq!(
        status.code(),
        Some(130),
        "osi should exit 130 (cancelled), got {status:?}"
    );
    assert_no_leftover_process(work.path());
}

/// §4: below 80 columns only the Tape is offered -- shrinking the
/// terminal while Signal is on screen bounces straight back to the
/// Tape, picked up on the TUI's own next redraw with no key needed.
#[test]
fn resizing_below_80_columns_bounces_signal_back_to_the_tape() {
    if !e2e_enabled() {
        eprintln!("skipping: OSI_E2E_COF not set or cof not on PATH");
        return;
    }
    let home = TestHome::new();
    let work = tempfile::tempdir().unwrap();
    let out_dir = tempfile::tempdir().unwrap();
    let (mut master, slave_path, child, captured_buf) =
        spawn_scripted_run_on_tape(&home, work.path(), out_dir.path());

    send_bytes(&mut master, b"1");
    wait_for_pattern(&captured_buf, b"SIGNAL", Duration::from_secs(10));

    let before_60 = captured_buf.lock().unwrap().len();
    resize_pty(&slave_path, 60, 24);
    // The header band's own chip is past the right edge at 60
    // columns and never drawn at all -- true of the Tape's own too,
    // not something this resize changes -- so the Tape's own panel
    // title is the one piece of chrome at this width that still
    // says which screen is on.
    wait_for_pattern_since(&captured_buf, before_60, b"Tape", Duration::from_secs(10));
    {
        let after = captured_buf.lock().unwrap()[before_60..].to_vec();
        let rendered = String::from_utf8_lossy(&after);
        assert!(
            rendered.contains("Tape"),
            "expected the Tape's own panel title once the terminal is too narrow for Signal; got:\n{rendered:?}"
        );
        assert!(
            !rendered.contains("Signal"),
            "Signal must not still be offered below 80 columns; got:\n{rendered:?}"
        );
    }

    send_bytes(&mut master, b"q");
    // Confirming a live-run cancel with `y` only works once the
    // confirm dialog is actually on screen -- a fixed delay here
    // raced it on a loaded machine (osi dropped the `y`, never
    // quit, and this hit its own exit wait's hard cap).
    wait_for_screen_text(&captured_buf, "cancel the run", Duration::from_secs(10));
    send_bytes(&mut master, b"y");
    // A live-run cancel kills the step's own subprocess before
    // osi can exit -- more headroom than a plain quit needs.
    let status = wait_with_timeout(child, Duration::from_secs(60));
    assert_eq!(
        status.code(),
        Some(130),
        "osi should exit 130 (cancelled), got {status:?}"
    );
    assert_no_leftover_process(work.path());
}

/// Issue #635: the Flow screen keeps rebuilding while it's on
/// display, from the run's own state/event/log changes, not only
/// from a key press -- `2` is pressed once, immediately, well before
/// the `if` has even been reached, and every assertion after that
/// waits for the screen to update entirely on its own.
#[test]
fn the_flow_screen_updates_live_without_a_further_key_press() {
    if !e2e_enabled() {
        eprintln!("skipping: OSI_E2E_COF not set or cof not on PATH");
        return;
    }
    let home = TestHome::new();
    let work = tempfile::tempdir().unwrap();
    let out_dir = tempfile::tempdir().unwrap();
    let doc = write_doc(
        work.path(),
        "do.yml",
        "effects:\n  - name: gate\n    type: if\n    if:\n      mode: cel\n      expr: \"true\"\n    then:\n      - name: quick\n        type: tool\n        provider: shell\n        params:\n          command: sleep\n          args: [\"0.3\"]\n          allowed_commands: [\"sleep\"]\n      - name: slow\n        type: tool\n        provider: shell\n        params:\n          command: tail\n          args: [\"-f\", \"/dev/null\"]\n          allowed_commands: [\"tail\"]\n",
    );
    let config = write_doc(work.path(), "config.json", SCRIPTED_CONFIG);

    let (master, slave_path) = open_pty();
    let mut master = master;
    let captured_buf = drain_continuously(master.try_clone().expect("dup the pty master"));

    let doc_arg = doc.as_os_str();
    let config_arg = config.as_os_str();
    let out_dir_arg = out_dir.path().as_os_str();
    let child = spawn_osi_on_pty(
        &home,
        &slave_path,
        &[doc_arg, config_arg, OsStr::new("--out-dir"), out_dir_arg],
    );

    wait_for_pattern(&captured_buf, b"\x1b[?1049h", Duration::from_secs(20));
    // Pressed at once, before `gate` has even been reached (never
    // `wait_for_step_start` first, the way the ordinary Flow-screen
    // test above does) -- every assertion from here on checks that
    // the screen already on display keeps catching up by itself.
    send_bytes(&mut master, b"2");

    let before_decision = captured_buf.lock().unwrap().len();
    // Waited for on the rendered screen grid, not a raw byte
    // pattern: osi draws the rail's own cursor-positioning escapes
    // between "→" and "then", so the two are never one contiguous
    // byte run to search for -- only `screen_grid`'s own replay puts
    // them on the same line with the space the rendered screen shows.
    wait_for_screen_text(&captured_buf, "→ then", Duration::from_secs(20));
    {
        let after = captured_buf.lock().unwrap()[before_decision..].to_vec();
        let rendered = String::from_utf8_lossy(&after);
        assert!(
            rendered.contains("◆"),
            "expected the named if's own decision row to appear with no further key press; got:\n{rendered:?}"
        );
    }

    // `quick` is the only step in this document that can ever
    // finish (`slow` never does, and `gate` stays `Running` for as
    // long as `slow` does) -- so ✓ (as its own three UTF-8 bytes,
    // never split across writes even though a differential redraw
    // can still put an SGR code on either side of it, the same
    // reason `s`'s own assertion above checks for "tate" rather
    // than "state") appearing anywhere at all is this document's own
    // one unambiguous sign that `quick` turned ✓ with no further key
    // press.
    wait_for_pattern(&captured_buf, "✓".as_bytes(), Duration::from_secs(45));
    {
        let full = captured_buf.lock().unwrap().clone();
        let rendered = String::from_utf8_lossy(&full);
        assert!(
            rendered.contains('✓'),
            "expected the running `quick` step to turn ✓ with no further key press; got:\n{rendered:?}"
        );
    }

    send_bytes(&mut master, b"q");
    // Confirming a live-run cancel with `y` only works once the
    // confirm dialog is actually on screen -- a fixed delay here
    // raced it on a loaded machine (osi dropped the `y`, never
    // quit, and this hit its own exit wait's hard cap).
    wait_for_screen_text(&captured_buf, "cancel the run", Duration::from_secs(10));
    send_bytes(&mut master, b"y");
    // A live-run cancel kills the step's own subprocess before
    // osi can exit -- more headroom than a plain quit needs.
    let status = wait_with_timeout(child, Duration::from_secs(60));
    assert_eq!(
        status.code(),
        Some(130),
        "osi should exit 130 (cancelled), got {status:?}"
    );

    assert_no_leftover_process(work.path());
}

/// Issue #535: `--no-animation` still gives a real, running TUI (the
/// same alternate-screen entry/exit and clean exit the plain run
/// above gets) -- the flag only ever stops the highlight fade and
/// the scope icon's own trace from moving, never the TUI itself.
#[test]
fn a_short_run_with_no_animation_still_renders_and_exits_cleanly() {
    if !e2e_enabled() {
        eprintln!("skipping: OSI_E2E_COF not set or cof not on PATH");
        return;
    }
    let home = TestHome::new();
    let work = tempfile::tempdir().unwrap();
    let out_dir = tempfile::tempdir().unwrap();
    let doc = write_doc(
        work.path(),
        "do.yml",
        "effects:\n  - name: hello\n    type: tool\n    provider: shell\n    params:\n      command: echo\n      args: [\"hi\"]\n",
    );
    let config = write_doc(work.path(), "config.json", SCRIPTED_CONFIG);

    let (master, slave_path) = open_pty();
    let mut master = master;
    let captured_buf = drain_continuously(master.try_clone().expect("dup the pty master"));

    let doc_arg = doc.as_os_str();
    let config_arg = config.as_os_str();
    let out_dir_arg = out_dir.path().as_os_str();
    let child = spawn_osi_on_pty(
        &home,
        &slave_path,
        &[
            doc_arg,
            config_arg,
            OsStr::new("--out-dir"),
            out_dir_arg,
            OsStr::new("--no-animation"),
        ],
    );

    // Waited for on the header's own `Ended`, not a fixed delay: the
    // run finishes almost at once (an `echo`), but on a loaded
    // machine `cof` can still be running it when a fixed delay
    // expires, and `q` while it's still running opens a confirm-
    // cancel dialog this test never answers (issue #795).
    wait_for_pattern(&captured_buf, b"\x1b[?1049h", Duration::from_secs(20));
    wait_for_pattern(&captured_buf, b"Ended", Duration::from_secs(20));
    send_bytes(&mut master, b"q");

    // Bounds only osi's own time to exit from here, not the two
    // waits above, whose own clock has already run out.
    let status = wait_with_timeout(child, Duration::from_secs(45));
    assert!(
        status.success(),
        "osi --no-animation should exit 0, got {status:?}"
    );

    std::thread::sleep(Duration::from_millis(200));
    let captured = captured_buf.lock().unwrap().clone();
    let rendered = String::from_utf8_lossy(&captured);
    assert!(
        rendered.contains("\u{1b}[?1049h"),
        "expected an alternate-screen entry sequence; got:\n{rendered:?}"
    );
    assert!(
        rendered.contains("\u{1b}[?1049l"),
        "expected an alternate-screen exit sequence; got:\n{rendered:?}"
    );
    assert_no_leftover_process(work.path());
}

/// A SIGTERM must always
/// be honoured, including on the finished screen (DESIGN.md §6.3: the
/// run already ended on its own, and the TUI is just showing its
/// final state until the user leaves it) -- not only while the engine
/// is still going, the only shape `a_forwarded_sigterm_in_the_tui_
/// exits_143` exercises. The engine already exited with its own
/// `code`, so there is nothing left to cancel; osi's own exit code is
/// that same one, not 143 -- SIGTERM here means "stop showing me the
/// finished screen", not "the run failed after all".
#[test]
fn a_forwarded_sigterm_on_the_finished_screen_still_exits_promptly() {
    if !e2e_enabled() {
        eprintln!("skipping: OSI_E2E_COF not set or cof not on PATH");
        return;
    }
    let home = TestHome::new();
    let work = tempfile::tempdir().unwrap();
    let out_dir = tempfile::tempdir().unwrap();
    let doc = write_doc(
        work.path(),
        "do.yml",
        "effects:\n  - name: hello\n    type: tool\n    provider: shell\n    params:\n      command: echo\n      args: [\"hi\"]\n",
    );
    let config = write_doc(work.path(), "config.json", SCRIPTED_CONFIG);

    let (master, slave_path) = open_pty();
    let captured_buf = drain_continuously(master);

    let doc_arg = doc.as_os_str();
    let config_arg = config.as_os_str();
    let out_dir_arg = out_dir.path().as_os_str();
    let child = spawn_osi_on_pty(
        &home,
        &slave_path,
        &[doc_arg, config_arg, OsStr::new("--out-dir"), out_dir_arg],
    );
    let pid = child.id() as i32;

    // Waited for on the header's own `Ended`, not a fixed delay: the
    // `echo` finishes almost at once, but on a loaded machine `cof`
    // can still be running it well past a fixed delay -- sending
    // SIGTERM before the TUI has actually reached the finished
    // screen would hit the still-running engine instead, exiting 143
    // rather than 0 (issue #795).
    wait_for_pattern(&captured_buf, b"\x1b[?1049h", Duration::from_secs(20));
    wait_for_pattern(&captured_buf, b"Ended", Duration::from_secs(20));
    unsafe {
        libc::kill(pid, libc::SIGTERM);
    }

    // Bounds only osi's own time to exit from here, not the two
    // waits above, whose own clock has already run out.
    let status = wait_with_timeout(child, Duration::from_secs(45));
    assert!(
        status.success(),
        "the run itself already succeeded; a SIGTERM on the finished screen must not turn that \
         into a failure, got {status:?}"
    );

    std::thread::sleep(Duration::from_millis(200));
    let captured = captured_buf.lock().unwrap().clone();
    let rendered = String::from_utf8_lossy(&captured);
    assert!(
        rendered.contains("\u{1b}[?1049l"),
        "expected an alternate-screen exit sequence after the forwarded signal; got:\n{rendered:?}"
    );

    assert_no_leftover_process(work.path());
}

/// The terminal-restore half of issue #434's own acceptance criterion
/// ("a test proves raw mode and the alternate screen are left on ...
/// a forwarded signal, through ... a pseudo-terminal test"): a
/// SIGINT delivered mid-run still leaves the alternate-screen exit
/// sequence on the pty, the same as a clean exit, because `do_run`'s
/// signal-forwarding loop only ever returns normally (dropping
/// `TerminalGuard`) -- it never `exit`s out from under it.
#[test]
fn a_forwarded_sigint_still_restores_the_terminal() {
    if !e2e_enabled() {
        eprintln!("skipping: OSI_E2E_COF not set or cof not on PATH");
        return;
    }
    let home = TestHome::new();
    let work = tempfile::tempdir().unwrap();
    let out_dir = tempfile::tempdir().unwrap();
    let doc = write_doc(
        work.path(),
        "do.yml",
        "effects:\n  - name: slow\n    type: tool\n    provider: shell\n    params:\n      command: tail\n      args: [\"-f\", \"/dev/null\"]\n      allowed_commands: [\"tail\"]\n",
    );
    let config = write_doc(work.path(), "config.json", SCRIPTED_CONFIG);

    let (master, slave_path) = open_pty();
    let captured_buf = drain_continuously(master);

    let doc_arg = doc.as_os_str();
    let config_arg = config.as_os_str();
    let out_dir_arg = out_dir.path().as_os_str();
    let child = spawn_osi_on_pty(
        &home,
        &slave_path,
        &[doc_arg, config_arg, OsStr::new("--out-dir"), out_dir_arg],
    );
    let pid = child.id() as i32;

    // Waits for the TUI to have actually entered the alternate screen
    // before sending SIGINT, rather than a fixed sleep: a fixed delay
    // long enough to cover a `cof run --help` probe plus a plan
    // compile plus raw-mode/pty setup on a cold, loaded machine was
    // observed to still occasionally lose the race (flaking at both
    // 1.5s and 3s) -- the *actual* signal osi's own render loop is
    // ready matters, not a guess at how long getting there takes.
    wait_for_pattern(&captured_buf, b"\x1b[?1049h", Duration::from_secs(20));
    // Waits for cof's own start event on the running step, rather
    // than a fixed delay after the pattern wait above (issue #433's
    // comments: the same flakiness #444 already removed from
    // e2e_cof.rs/e2e_electricity.rs this way) -- a fixed delay long
    // enough to cover `cof`'s own cold start installing its own
    // `SIGINT` handling was still observed to occasionally lose the
    // race under load, with `cof` exiting 1 (not "Interrupted") when
    // the signal arrived during its own early start-up instead.
    wait_for_step_start(
        &out_dir.path().join("events.jsonl"),
        "prime.slow",
        Duration::from_secs(20),
    );
    unsafe {
        libc::kill(pid, libc::SIGINT);
    }

    let status = wait_with_timeout(child, Duration::from_secs(30));
    assert_eq!(status.code(), Some(130), "got {status:?}");

    // A brief grace period for the draining thread to catch up on
    // whatever osi wrote between its last read and actually exiting
    // (DESIGN.md §6.3: the alternate-screen exit sequence is part of
    // that).
    std::thread::sleep(Duration::from_millis(200));
    let captured = captured_buf.lock().unwrap().clone();
    let rendered = String::from_utf8_lossy(&captured);
    assert!(
        rendered.contains("\u{1b}[?1049h"),
        "expected an alternate-screen entry sequence; got:\n{rendered:?}"
    );
    assert!(
        rendered.contains("\u{1b}[?1049l"),
        "expected an alternate-screen exit sequence after the forwarded signal; got:\n{rendered:?}"
    );

    assert_no_leftover_process(work.path());
}

/// A forwarded `SIGTERM` must reach the engine as
/// a real `SIGTERM`, not be silently turned into a `SIGINT` the way
/// the TUI's own `cancel_once` used to — osi itself still exits with
/// the POSIX `128+signum` code either way (143), but only because
/// this asserts the *right* one.
#[test]
fn a_forwarded_sigterm_in_the_tui_exits_143() {
    if !e2e_enabled() {
        eprintln!("skipping: OSI_E2E_COF not set or cof not on PATH");
        return;
    }
    let home = TestHome::new();
    let work = tempfile::tempdir().unwrap();
    let out_dir = tempfile::tempdir().unwrap();
    let doc = write_doc(
        work.path(),
        "do.yml",
        "effects:\n  - name: slow\n    type: tool\n    provider: shell\n    params:\n      command: tail\n      args: [\"-f\", \"/dev/null\"]\n      allowed_commands: [\"tail\"]\n",
    );
    let config = write_doc(work.path(), "config.json", SCRIPTED_CONFIG);

    let (master, slave_path) = open_pty();
    let captured_buf = drain_continuously(master);

    let doc_arg = doc.as_os_str();
    let config_arg = config.as_os_str();
    let out_dir_arg = out_dir.path().as_os_str();
    let child = spawn_osi_on_pty(
        &home,
        &slave_path,
        &[doc_arg, config_arg, OsStr::new("--out-dir"), out_dir_arg],
    );
    let pid = child.id() as i32;

    wait_for_pattern(&captured_buf, b"\x1b[?1049h", Duration::from_secs(20));
    wait_for_step_start(
        &out_dir.path().join("events.jsonl"),
        "prime.slow",
        Duration::from_secs(20),
    );
    unsafe {
        libc::kill(pid, libc::SIGTERM);
    }

    let status = wait_with_timeout(child, Duration::from_secs(30));
    assert_eq!(status.code(), Some(143), "got {status:?}");

    std::thread::sleep(Duration::from_millis(200));
    let captured = captured_buf.lock().unwrap().clone();
    let rendered = String::from_utf8_lossy(&captured);
    assert!(
        rendered.contains("\u{1b}[?1049l"),
        "expected an alternate-screen exit sequence after the forwarded signal; got:\n{rendered:?}"
    );

    assert_no_leftover_process(work.path());
}

/// `SIGHUP`'s own exit code (129) — and the rule that a `SIGHUP`
/// must never wait for a key: the terminal is gone
/// by definition, so this must leave the instant the engine does,
/// never pausing on the finished screen the way a run that simply
/// completes on its own now does.
#[test]
fn a_forwarded_sighup_in_the_tui_exits_129() {
    if !e2e_enabled() {
        eprintln!("skipping: OSI_E2E_COF not set or cof not on PATH");
        return;
    }
    let home = TestHome::new();
    let work = tempfile::tempdir().unwrap();
    let out_dir = tempfile::tempdir().unwrap();
    let doc = write_doc(
        work.path(),
        "do.yml",
        "effects:\n  - name: slow\n    type: tool\n    provider: shell\n    params:\n      command: tail\n      args: [\"-f\", \"/dev/null\"]\n      allowed_commands: [\"tail\"]\n",
    );
    let config = write_doc(work.path(), "config.json", SCRIPTED_CONFIG);

    let (master, slave_path) = open_pty();
    let captured_buf = drain_continuously(master);

    let doc_arg = doc.as_os_str();
    let config_arg = config.as_os_str();
    let out_dir_arg = out_dir.path().as_os_str();
    let child = spawn_osi_on_pty(
        &home,
        &slave_path,
        &[doc_arg, config_arg, OsStr::new("--out-dir"), out_dir_arg],
    );
    let pid = child.id() as i32;

    wait_for_pattern(&captured_buf, b"\x1b[?1049h", Duration::from_secs(20));
    wait_for_step_start(
        &out_dir.path().join("events.jsonl"),
        "prime.slow",
        Duration::from_secs(20),
    );
    unsafe {
        libc::kill(pid, libc::SIGHUP);
    }

    let status = wait_with_timeout(child, Duration::from_secs(30));
    assert_eq!(status.code(), Some(129), "got {status:?}");

    std::thread::sleep(Duration::from_millis(200));
    let captured = captured_buf.lock().unwrap().clone();
    let rendered = String::from_utf8_lossy(&captured);
    assert!(
        rendered.contains("\u{1b}[?1049l"),
        "expected an alternate-screen exit sequence after the forwarded signal; got:\n{rendered:?}"
    );

    assert_no_leftover_process(work.path());
}

/// A driver that merely closes its
/// end of the pty and exits, with no signal sent at all, leaves osi
/// without even a SIGHUP -- the slave was never its own *controlling*
/// terminal (`spawn_osi_on_pty`'s own `setsid`, with no `TIOCSCTTY`
/// and, on top, `open_slave`'s own `O_NOCTTY`), so nothing tells the
/// kernel to send one. Before the fix, `event::poll`/`read` never
/// actually errored at all:
/// crossterm's own event source checks only `POLLIN` on the tty fd,
/// never `POLLHUP`, and a hung-up pty slave sets both at once (EOF
/// counts as "readable") -- so crossterm just kept calling a 0-byte
/// `read()` in a tight inner loop until its own poll timeout ran out,
/// then returned cleanly with nothing to show for it, over and over.
/// A whole CPU core spun for as long as the engine (here, a `tail -f`
/// that never finishes on its own) kept running, and every signal
/// sent at it, SIGTERM included, went unanswered -- not because the
/// loop ever stopped reaching its own top, but because nothing in it
/// ever noticed anything was wrong. osi must now notice the dead
/// terminal on its own (`stdin_hung_up`'s own raw, non-blocking
/// `poll(2)`, checked before ever calling into crossterm at all):
/// cancel the engine, and exit promptly -- in practice within a
/// couple of redraw ticks, never minutes.
#[test]
fn a_closed_pty_master_mid_run_with_no_signal_still_exits_promptly_with_no_leftovers() {
    if !e2e_enabled() {
        eprintln!("skipping: OSI_E2E_COF not set or cof not on PATH");
        return;
    }
    let home = TestHome::new();
    let work = tempfile::tempdir().unwrap();
    let out_dir = tempfile::tempdir().unwrap();
    let doc = write_doc(
        work.path(),
        "do.yml",
        "effects:\n  - name: slow\n    type: tool\n    provider: shell\n    params:\n      command: tail\n      args: [\"-f\", \"/dev/null\"]\n      allowed_commands: [\"tail\"]\n",
    );
    let config = write_doc(work.path(), "config.json", SCRIPTED_CONFIG);

    let (mut master, slave_path) = open_pty();
    let mut master_carry = Vec::new();

    let doc_arg = doc.as_os_str();
    let config_arg = config.as_os_str();
    let out_dir_arg = out_dir.path().as_os_str();
    let child = spawn_osi_on_pty(
        &home,
        &slave_path,
        &[doc_arg, config_arg, OsStr::new("--out-dir"), out_dir_arg],
    );

    wait_for_pattern_on_master(
        &mut master,
        &mut master_carry,
        b"\x1b[?1049h",
        Duration::from_secs(20),
    );
    wait_for_step_start(
        &out_dir.path().join("events.jsonl"),
        "prime.slow",
        Duration::from_secs(20),
    );

    // Close the master without
    // ever sending osi a signal of any kind -- no clone of this fd
    // survives anywhere else (`wait_for_pattern_on_master` read
    // straight off this same `File`, never a `drain_continuously`
    // clone), so this is the whole pty master actually going away.
    let closed_at = Instant::now();
    drop(master);

    // A generous hard cap (the real incident spun for 13 minutes); the
    // point of this assertion is that it panics long before reaching
    // it if the bug ever came back, not that it needs to be this
    // loose.
    let status = wait_with_timeout(child, Duration::from_secs(15));
    let elapsed = closed_at.elapsed();
    assert!(
        status.code().is_some(),
        "osi should have exited on its own, got {status:?}"
    );
    // 101 is a Rust panic: ratatui's own `Terminal::drop` reporting a
    // failed cursor restore with `eprintln!` on the dead terminal.
    assert_ne!(
        status.code(),
        Some(101),
        "osi panicked on its way out of a lost terminal"
    );
    // The acceptance bound ("within 3s"), with a
    // little slack for a loaded CI runner.
    assert!(
        elapsed < Duration::from_secs(4),
        "osi took {elapsed:?} to notice its terminal was gone -- it should be a couple of \
         redraw ticks, not spinning"
    );

    assert_no_leftover_process(work.path());
}

/// [`a_closed_pty_master_mid_run_with_no_signal_still_exits_promptly_with_no_leftovers`],
/// on the *finished* screen instead -- the run already ended on its
/// own (DESIGN.md §6.3's "the engine exiting does not, on its own,
/// end this loop"), so there is no engine left to cancel at all, only
/// the TUI's own loop still polling a long-gone terminal for a `q`
/// that will now never come. The second
/// combination (`mid`/`finished`), and the one case `cancel_for_lost_
/// terminal`'s own `exit_status.is_none()` check has nothing to do.
#[test]
fn a_closed_pty_master_on_the_finished_screen_with_no_signal_still_exits_promptly() {
    if !e2e_enabled() {
        eprintln!("skipping: OSI_E2E_COF not set or cof not on PATH");
        return;
    }
    let home = TestHome::new();
    let work = tempfile::tempdir().unwrap();
    let out_dir = tempfile::tempdir().unwrap();
    let doc = write_doc(
        work.path(),
        "do.yml",
        "effects:\n  - name: hello\n    type: tool\n    provider: shell\n    params:\n      command: echo\n      args: [\"hi\"]\n",
    );
    let config = write_doc(work.path(), "config.json", SCRIPTED_CONFIG);

    let (mut master, slave_path) = open_pty();
    let mut master_carry = Vec::new();

    let doc_arg = doc.as_os_str();
    let config_arg = config.as_os_str();
    let out_dir_arg = out_dir.path().as_os_str();
    let child = spawn_osi_on_pty(
        &home,
        &slave_path,
        &[doc_arg, config_arg, OsStr::new("--out-dir"), out_dir_arg],
    );

    // Waited for on the header's own `Ended`, not a fixed delay: the
    // `echo` finishes almost at once, but on a loaded machine `cof`
    // can still be running it well past a fixed delay, which this
    // test's own `elapsed` check below would then blame on osi
    // taking too long to notice the closed terminal (issue #795).
    wait_for_pattern_on_master(
        &mut master,
        &mut master_carry,
        b"\x1b[?1049h",
        Duration::from_secs(20),
    );
    wait_for_pattern_on_master(
        &mut master,
        &mut master_carry,
        b"Ended",
        Duration::from_secs(20),
    );

    let closed_at = Instant::now();
    drop(master);

    // Bounds only osi's own time to exit from here, not the two
    // waits above, whose own clock has already run out.
    let status = wait_with_timeout(child, Duration::from_secs(45));
    let elapsed = closed_at.elapsed();
    // The run itself finished fine before the terminal went away, so
    // osi ends with the run's own exit code: 0, never a panic's 101.
    assert_eq!(
        status.code(),
        Some(0),
        "osi should exit 0 after a successful run when its terminal is gone, got {status:?}"
    );
    assert!(
        elapsed < Duration::from_secs(4),
        "osi took {elapsed:?} to notice its terminal was gone on the finished screen -- it \
         should be a couple of redraw ticks, not spinning"
    );

    assert_no_leftover_process(work.path());
}

/// real Ctrl-C keypress never generates a `SIGINT` at all once the
/// TUI has entered raw mode — the byte `0x03` reaches osi as a plain
/// key, and `keys::Action::CtrlC` is the only thing that can still
/// cancel the run and make osi exit 130 the way a real forwarded
/// SIGINT otherwise would.
#[test]
fn ctrl_c_byte_in_the_tui_cancels_and_exits_130() {
    if !e2e_enabled() {
        eprintln!("skipping: OSI_E2E_COF not set or cof not on PATH");
        return;
    }
    let home = TestHome::new();
    let work = tempfile::tempdir().unwrap();
    let out_dir = tempfile::tempdir().unwrap();
    let doc = write_doc(
        work.path(),
        "do.yml",
        "effects:\n  - name: slow\n    type: tool\n    provider: shell\n    params:\n      command: tail\n      args: [\"-f\", \"/dev/null\"]\n      allowed_commands: [\"tail\"]\n",
    );
    let config = write_doc(work.path(), "config.json", SCRIPTED_CONFIG);

    let (master, slave_path) = open_pty();
    let mut master = master;
    let captured_buf = drain_continuously(master.try_clone().expect("dup the pty master"));

    let doc_arg = doc.as_os_str();
    let config_arg = config.as_os_str();
    let out_dir_arg = out_dir.path().as_os_str();
    let child = spawn_osi_on_pty(
        &home,
        &slave_path,
        &[doc_arg, config_arg, OsStr::new("--out-dir"), out_dir_arg],
    );

    wait_for_pattern(&captured_buf, b"\x1b[?1049h", Duration::from_secs(20));
    wait_for_step_start(
        &out_dir.path().join("events.jsonl"),
        "prime.slow",
        Duration::from_secs(20),
    );
    send_bytes(&mut master, b"\x03");

    let status = wait_with_timeout(child, Duration::from_secs(30));
    assert_eq!(status.code(), Some(130), "got {status:?}");

    std::thread::sleep(Duration::from_millis(200));
    let captured = captured_buf.lock().unwrap().clone();
    let rendered = String::from_utf8_lossy(&captured);
    assert!(
        rendered.contains("\u{1b}[?1049l"),
        "expected an alternate-screen exit sequence after Ctrl-C; got:\n{rendered:?}"
    );

    assert_no_leftover_process(work.path());
}

/// `osi watch`'s own TUI (DESIGN.md §6.3): attaches to a run `osi`
/// did not start, renders it in the alternate screen the same as a
/// live `osi <doc>` would, and exits cleanly once the run ends, with
/// no confirm needed (watch owns no engine to cancel).
#[test]
fn osi_watch_renders_in_the_tui_and_exits_cleanly() {
    if !e2e_enabled() {
        eprintln!("skipping: OSI_E2E_COF not set or cof not on PATH");
        return;
    }
    let home = TestHome::new();
    let work = tempfile::tempdir().unwrap();
    let run_dir = tempfile::tempdir().unwrap();
    let doc = write_doc(
        work.path(),
        "do.yml",
        "effects:\n  - name: hello\n    type: tool\n    provider: shell\n    params:\n      command: echo\n      args: [\"hi\"]\n",
    );
    let config = write_doc(work.path(), "config.json", SCRIPTED_CONFIG);

    let mut cof = Command::new("cof");
    cof.arg("run")
        .arg(&doc)
        .arg("--config")
        .arg(&config)
        .arg("--quiet")
        .arg("--live-state")
        .arg(run_dir.path().join("state.live.json"))
        .arg("--out")
        .arg(run_dir.path().join("state.json"))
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
        cof.env_remove(key);
    }
    let cof_status = wait_with_timeout(cof.spawn().expect("spawn cof"), Duration::from_secs(30));
    assert!(cof_status.success());

    let (master, slave_path) = open_pty();
    let mut master = master;
    let captured_buf = drain_continuously(master.try_clone().expect("dup the pty master"));
    let run_dir_arg = run_dir.path().as_os_str();
    let child = spawn_osi_on_pty(&home, &slave_path, &[OsStr::new("watch"), run_dir_arg]);

    // The run `cof` already finished before `osi watch` ever
    // attached, so the TUI shows the finished screen immediately --
    // `q` detaches it, same as the run test above. Waited for on the
    // header's own `Ended`, not a fixed delay, the same as every
    // other finished-screen test here.
    wait_for_pattern(&captured_buf, b"\x1b[?1049h", Duration::from_secs(20));
    wait_for_pattern(&captured_buf, b"Ended", Duration::from_secs(20));
    send_bytes(&mut master, b"q");

    // Bounds only osi's own time to exit from here, not the two
    // waits above, whose own clock has already run out.
    let status = wait_with_timeout(child, Duration::from_secs(45));
    assert!(status.success(), "osi watch should exit 0, got {status:?}");

    std::thread::sleep(Duration::from_millis(200));
    let captured = captured_buf.lock().unwrap().clone();
    let rendered = String::from_utf8_lossy(&captured);
    assert!(
        rendered.contains("\u{1b}[?1049h"),
        "expected an alternate-screen entry sequence; got:\n{rendered:?}"
    );
    assert!(
        rendered.contains("\u{1b}[?1049l"),
        "expected an alternate-screen exit sequence; got:\n{rendered:?}"
    );

    assert_no_leftover_process(work.path());
}

/// Issue #695: `3` opens the Store screen under `osi watch` too,
/// not only a live `osi <doc>` run -- `osi watch` owns no engine of
/// its own, so the run this attaches to is a separate, still-
/// running `cof` process this test spawns and cleans up itself.
#[test]
fn pressing_3_during_osi_watch_of_a_live_run_opens_the_store_screen() {
    if !e2e_enabled() {
        eprintln!("skipping: OSI_E2E_COF not set or cof not on PATH");
        return;
    }
    let home = TestHome::new();
    let work = tempfile::tempdir().unwrap();
    let run_dir = tempfile::tempdir().unwrap();
    let replies = write_doc(
        work.path(),
        "replies.yaml",
        "prime.ask:\n  - text: \"hello back\"\n    tokens_sent: 3\n    tokens_received: 5\n",
    );
    let doc = write_doc(
        work.path(),
        "do.yml",
        "adapter: scripted\nmodel: scripted-model\neffects:\n  - name: ask\n    type: prompt\n    template: \"hi\"\n  - name: slow\n    type: tool\n    provider: shell\n    params:\n      command: tail\n      args: [\"-f\", \"/dev/null\"]\n      allowed_commands: [\"tail\"]\n",
    );
    let config = write_doc(work.path(), "config.json", &scripted_config(&replies));
    let events_path = run_dir.path().join("events.jsonl");

    let mut cof = Command::new("cof");
    cof.arg("run")
        .arg(&doc)
        .arg("--config")
        .arg(&config)
        .arg("--quiet")
        .arg("--live-state")
        .arg(run_dir.path().join("state.live.json"))
        .arg("--events")
        .arg(&events_path)
        .arg("--out")
        .arg(run_dir.path().join("state.json"))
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
        cof.env_remove(key);
    }
    let cof_child = cof.spawn().expect("spawn cof");

    wait_for_step_start(&events_path, "prime.slow", Duration::from_secs(20));

    let (master, slave_path) = open_pty();
    let mut master = master;
    let captured_buf = drain_continuously(master.try_clone().expect("dup the pty master"));
    let run_dir_arg = run_dir.path().as_os_str();
    let child = spawn_osi_on_pty(&home, &slave_path, &[OsStr::new("watch"), run_dir_arg]);

    wait_for_pattern(&captured_buf, b"\x1b[?1049h", Duration::from_secs(20));
    std::thread::sleep(SIGNAL_DELAY);

    let before_3 = captured_buf.lock().unwrap().len();
    send_bytes(&mut master, b"3");
    wait_for_pattern_since(&captured_buf, before_3, b"STORE", Duration::from_secs(10));
    {
        let whole = captured_buf.lock().unwrap().clone();
        let screen = support::screen_grid(complete_frames(&whole), 200, 60).join("\n");
        assert!(
            screen.contains("STORE"),
            "expected the Store screen's own chip after pressing 3 under osi watch; screen:\n{screen}"
        );
        assert!(
            screen.contains("Largest Stores"),
            "expected the Largest Stores table after pressing 3 under osi watch; screen:\n{screen}"
        );
        assert!(
            screen.contains("ask · 8 t"),
            "expected the finished prompt's own store, with its own tokens, to show on the Store screen; screen:\n{screen}"
        );
    }

    // `q` under `osi watch` detaches immediately, no confirm needed
    // (watch owns no engine to cancel) -- the still-running `cof`
    // process is this test's own, ended below.
    send_bytes(&mut master, b"q");
    let status = wait_with_timeout(child, Duration::from_secs(30));
    assert!(status.success(), "osi watch should exit 0, got {status:?}");

    // A SIGTERM, not a kill: `cof`'s own signal handling ends its
    // step itself before it exits, rather than leaving an orphaned
    // `tail` for nothing to reap once this `cof` is gone.
    unsafe {
        libc::kill(cof_child.id() as i32, libc::SIGTERM);
    }
    wait_with_timeout(cof_child, Duration::from_secs(10));

    assert_no_leftover_process(work.path());
}

/// `osi watch` writes its own registry entry for a run it did not
/// launch (a separate, still-running `cof` process this test spawns
/// directly), and removes it again on detach -- while the watched
/// run itself keeps running underneath.
#[test]
fn osi_watch_writes_its_own_registry_entry_and_removes_it_on_detach() {
    if !e2e_enabled() {
        eprintln!("skipping: OSI_E2E_COF not set or cof not on PATH");
        return;
    }
    let home = TestHome::new();
    let work = tempfile::tempdir().unwrap();
    let run_dir = tempfile::tempdir().unwrap();
    let doc = write_doc(
        work.path(),
        "do.yml",
        "effects:\n  - name: slow\n    type: tool\n    provider: shell\n    params:\n      command: tail\n      args: [\"-f\", \"/dev/null\"]\n      allowed_commands: [\"tail\"]\n",
    );
    let config = write_doc(work.path(), "config.json", SCRIPTED_CONFIG);
    let events_path = run_dir.path().join("events.jsonl");

    let mut cof = Command::new("cof");
    cof.arg("run")
        .arg(&doc)
        .arg("--config")
        .arg(&config)
        .arg("--quiet")
        .arg("--live-state")
        .arg(run_dir.path().join("state.live.json"))
        .arg("--events")
        .arg(&events_path)
        .arg("--out")
        .arg(run_dir.path().join("state.json"))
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
        cof.env_remove(key);
    }
    let cof_child = cof.spawn().expect("spawn cof");

    wait_for_step_start(&events_path, "prime.slow", Duration::from_secs(20));

    let (master, slave_path) = open_pty();
    let mut master = master;
    let captured_buf = drain_continuously(master.try_clone().expect("dup the pty master"));
    let run_dir_arg = run_dir.path().as_os_str();
    let child = spawn_osi_on_pty(&home, &slave_path, &[OsStr::new("watch"), run_dir_arg]);

    wait_for_pattern(&captured_buf, b"\x1b[?1049h", Duration::from_secs(20));

    let runs_dir = home.path().join("runs");
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut entries = Vec::new();
    while Instant::now() < deadline {
        entries = registry_json_entries(&runs_dir);
        if !entries.is_empty() {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(
        entries.len(),
        1,
        "expected exactly one registry entry while the watch is live, in {runs_dir:?}"
    );
    let entry: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&entries[0]).unwrap()).unwrap();
    assert_eq!(
        entry["launcher"].as_str().unwrap(),
        format!("osi {} watch", env!("CARGO_PKG_VERSION"))
    );

    // `q` under `osi watch` detaches immediately -- the watched
    // `cof` process keeps running underneath, this test's own to
    // end below.
    send_bytes(&mut master, b"q");
    let status = wait_with_timeout(child, Duration::from_secs(30));
    assert!(status.success(), "osi watch should exit 0, got {status:?}");

    let remaining = registry_json_entries(&runs_dir).len();
    assert_eq!(
        remaining, 0,
        "expected the watch's own registry entry to be gone once it detached"
    );

    // A SIGTERM, not a kill: `cof`'s own signal handling ends its
    // step itself before it exits, rather than leaving an orphaned
    // `tail` for nothing to reap once this `cof` is gone.
    unsafe {
        libc::kill(cof_child.id() as i32, libc::SIGTERM);
    }
    wait_with_timeout(cof_child, Duration::from_secs(10));

    assert_no_leftover_process(work.path());
}

// Issue #698 (design v1 part 5): the Select screen's own PTY tests
// (two live runs listed, exactly one attaching straight away, no
// live runs showing the empty Select's Recent Runs table, and the
// `esc` round trip back to Select) live in their own file,
// `e2e_tui_pty_select.rs` -- every one of them reads `discover_runs`'s
// own machine-wide `ps` scan, which would also see any `cof`/
// `electricity` process another test in *this* file's own thread
// pool happens to have live at the same moment (`cargo test` runs
// each test binary in turn, but a single binary's own `#[test]`
// functions run concurrently across threads by default); kept to a
// file with nothing else in it, serialised among themselves with a
// shared lock, they see a clean process table instead.

/// A fake engine standing in for a real `cof`/`electricity`, used
/// only by the two regression tests below (#494): parses out the one
/// flag `osi` always passes regardless of engine or capability
/// detection, `--out <path>`, sleeps long enough that `osi`'s own TUI
/// loop has certainly already polled this run's directory at least
/// once while it was still empty, then writes `events.jsonl`/
/// `state.live.json`/the `--out` file itself all at once and exits --
/// exactly the shape DESIGN.md §1.1 describes for a real engine
/// ("writes its last events and its final state and exits at once"),
/// with no real `cof`/`electricity` build needed on `PATH` at all.
/// Its own content comes entirely from three environment variables
/// (`OSI_DOUBLE_EVENTS`/`OSI_DOUBLE_STATE`/`OSI_DOUBLE_EXIT`) a test
/// sets before spawning `osi`, so one script serves both an ok and a
/// failed run.
const ENGINE_DOUBLE_SCRIPT: &str = r#"#!/bin/sh
set -eu
if [ "${1:-}" = "--help" ]; then
  printf '%s\n' "usage: --events PATH --live-state PATH"
  exit 0
fi
out=""
prev=""
for arg in "$@"; do
  if [ "$prev" = "--out" ]; then
    out="$arg"
  fi
  prev="$arg"
done
if [ -z "$out" ]; then
  exit 2
fi
run_dir=$(dirname "$out")
sleep "${OSI_DOUBLE_DELAY_S:-0.3}"
printf '%s' "$OSI_DOUBLE_EVENTS" > "$run_dir/events.jsonl"
printf '%s' "$OSI_DOUBLE_STATE" > "$run_dir/state.live.json"
printf '%s' "$OSI_DOUBLE_STATE" > "$out"
exit "${OSI_DOUBLE_EXIT:-0}"
"#;

/// Writes [`ENGINE_DOUBLE_SCRIPT`] to `bin_dir/name`, executable. A
/// short-lived child process writes it, so this test process never
/// holds it open for writing: a fork from another test thread would
/// keep such a handle until its own exec, and starting the double
/// meanwhile fails with ETXTBSY on Linux (#623).
fn write_engine_double(bin_dir: &Path, name: &str) -> PathBuf {
    let path = bin_dir.join(name);
    let mut writer = std::process::Command::new("/bin/sh")
        .arg("-c")
        .arg("cat > \"$1\" && chmod 755 \"$1\"")
        .arg("sh")
        .arg(&path)
        .stdin(std::process::Stdio::piped())
        .spawn()
        .expect("start the engine double's writer");
    std::io::Write::write_all(
        &mut writer.stdin.take().unwrap(),
        ENGINE_DOUBLE_SCRIPT.as_bytes(),
    )
    .expect("write engine double");
    assert!(
        writer.wait().unwrap().success(),
        "writing the engine double failed"
    );
    path
}

/// `PATH`, with `bin_dir` prepended -- so `ElectricityEngine::detect`/
/// `command` find the engine double in `bin_dir` ahead of any real
/// `electricity` build that happens to also be on this machine's own
/// `PATH`.
fn path_with(bin_dir: &Path) -> OsString {
    let mut paths = vec![bin_dir.to_path_buf()];
    if let Some(existing) = std::env::var_os("PATH") {
        paths.extend(std::env::split_paths(&existing));
    }
    std::env::join_paths(paths).expect("join PATH")
}

/// Issue #494: `run_tui`'s own loop used to stop polling the instant
/// `try_wait` first reported the engine's exit, so a fast-exiting
/// engine's last events and final write -- already sitting on disk
/// by the time `try_wait` can possibly see the exit at all, since a
/// process's own writes always happen-before its own exit -- were
/// simply never read again. The header kept showing the run
/// `aborted`, with `effects 0/1`, forever (nothing left running to
/// ever change it) -- reproduced here with a fake engine (no real
/// `cof`/`electricity` needed) that writes a complete, successful
/// final state only after `osi` has certainly already polled this
/// run's own, still-empty directory at least once.
#[test]
fn a_fast_exiting_engine_shows_the_real_ok_ending_not_aborted() {
    let home = TestHome::new();
    let work = tempfile::tempdir().unwrap();
    let out_dir = tempfile::tempdir().unwrap();
    let bin_dir = tempfile::tempdir().unwrap();
    write_engine_double(bin_dir.path(), "electricity");

    let doc = write_doc(
        work.path(),
        "do.yml",
        "effects:\n  - name: hello\n    type: tool\n    provider: shell\n    params:\n      command: echo\n      args: [\"hi\"]\n",
    );
    let config = write_doc(work.path(), "config.json", ELECTRICITY_CONFIG);

    let events = concat!(
        "{\"v\":1,\"seq\":0,\"ts\":\"2024-01-01T00:00:00Z\",\"ev\":\"run_start\",\"run_id\":\"r\"}\n",
        "{\"v\":1,\"seq\":1,\"ts\":\"2024-01-01T00:00:00Z\",\"ev\":\"start\",\"id\":1,\"path\":\"prime.hello\"}\n",
        "{\"v\":1,\"seq\":2,\"ts\":\"2024-01-01T00:00:00Z\",\"ev\":\"end\",\"id\":1,\"path\":\"prime.hello\",\"ok\":true,\"ms\":1}\n",
        "{\"v\":1,\"seq\":3,\"ts\":\"2024-01-01T00:00:00Z\",\"ev\":\"run_end\",\"ok\":true}\n",
    );
    let state = concat!(
        "{\"runtime\":{\"last_run\":{\"completed_at\":\"2024-01-01T00:00:00Z\",",
        "\"totals\":{\"wall_time_s\":0.01,\"effects_run\":2,\"tokens_sent\":0,\"tokens_received\":0,\"cost_usd\":0.0}}},",
        "\"prime\":{\"value\":true,\"meta\":{\"created_at\":\"2024-01-01T00:00:00Z\",\"completed_at\":\"2024-01-01T00:00:00Z\",\"error\":null,\"flow\":\"chain\"},",
        "\"hello\":{\"value\":\"hi\\n\",\"meta\":{\"created_at\":\"2024-01-01T00:00:00Z\",\"completed_at\":\"2024-01-01T00:00:00Z\",\"exit_code\":0,\"provider\":\"shell\",\"stdout\":\"hi\\n\",\"stderr\":\"\",\"error\":null}}}}",
    );

    let (master, slave_path) = open_pty();
    let mut master = master;
    let captured_buf = drain_continuously(master.try_clone().expect("dup the pty master"));

    let doc_arg = doc.as_os_str();
    let config_arg = config.as_os_str();
    let out_dir_arg = out_dir.path().as_os_str();
    let path_env = path_with(bin_dir.path());
    let child = spawn_osi_on_pty_with_env(
        &home,
        &slave_path,
        &[
            doc_arg,
            config_arg,
            OsStr::new("--engine"),
            OsStr::new("electricity"),
            OsStr::new("--out-dir"),
            out_dir_arg,
        ],
        &[
            ("PATH", path_env.as_os_str()),
            ("OSI_DOUBLE_EVENTS", OsStr::new(events)),
            ("OSI_DOUBLE_STATE", OsStr::new(state)),
            ("OSI_DOUBLE_EXIT", OsStr::new("0")),
        ],
    );

    wait_for_pattern(&captured_buf, b"\x1b[?1049h", Duration::from_secs(20));
    // The engine double sleeps 0.3s before writing anything at all
    // (comfortably more than one of the TUI's own ~30ms poll ticks),
    // then writes and exits in one burst. Waited for on the header's
    // own `Ended`, not a fixed delay: this `assert` below reads every
    // byte drawn up to that point, so it still sees an `aborted` the
    // bug would have shown earlier, and no longer risks reading the
    // screen before the double has actually written anything on a
    // loaded machine.
    wait_for_pattern(&captured_buf, b"Ended", Duration::from_secs(10));
    let rendered_before_switch = captured_buf.lock().unwrap().clone();
    assert!(
        !String::from_utf8_lossy(&rendered_before_switch).contains("aborted"),
        "the TUI showed the finished run as aborted instead of ok; got:\n{:?}",
        String::from_utf8_lossy(&rendered_before_switch)
    );

    // The effects count moved to screen 2's own orchestration pane
    // title (issue #626): switching onto it repaints essentially
    // every cell (a different screen entirely, not a small diff off
    // the overview still on screen), so the final `2/2` lands in one
    // contiguous burst a substring search can actually see -- unlike
    // searching the overview's own already-drawn `done` digit, which
    // a differential redraw only ever retransmits as a single cell
    // (`\x1b[28;42H2` here), never the surrounding `/2 effects` text
    // it sits inside.
    let before_len = captured_buf.lock().unwrap().len();
    send_bytes(&mut master, b"2");
    wait_for_pattern_since(&captured_buf, before_len, b"2/2", Duration::from_secs(10));

    send_bytes(&mut master, b"q");
    let status = wait_with_timeout(child, Duration::from_secs(30));
    assert!(status.success(), "osi should exit 0, got {status:?}");

    assert_no_leftover_process(work.path());
}

/// [`a_fast_exiting_engine_shows_the_real_ok_ending_not_aborted`], for
/// a run that failed instead -- the same gap must not turn a real
/// `failed` ending into `aborted` either.
#[test]
fn a_fast_exiting_engine_shows_the_real_failed_ending_not_aborted() {
    let home = TestHome::new();
    let work = tempfile::tempdir().unwrap();
    let out_dir = tempfile::tempdir().unwrap();
    let bin_dir = tempfile::tempdir().unwrap();
    write_engine_double(bin_dir.path(), "electricity");

    let doc = write_doc(
        work.path(),
        "do.yml",
        "effects:\n  - name: boom\n    type: tool\n    provider: shell\n    params:\n      command: ls\n      args: [\"/nonexistent-osi-494-path\"]\n",
    );
    let config = write_doc(work.path(), "config.json", ELECTRICITY_CONFIG);

    let events = concat!(
        "{\"v\":1,\"seq\":0,\"ts\":\"2024-01-01T00:00:00Z\",\"ev\":\"run_start\",\"run_id\":\"r\"}\n",
        "{\"v\":1,\"seq\":1,\"ts\":\"2024-01-01T00:00:00Z\",\"ev\":\"start\",\"id\":1,\"path\":\"prime.boom\"}\n",
        "{\"v\":1,\"seq\":2,\"ts\":\"2024-01-01T00:00:00Z\",\"ev\":\"end\",\"id\":1,\"path\":\"prime.boom\",\"ok\":false,\"ms\":1,\"error\":\"/bin/ls failed (exit 1): ls: cannot access\"}\n",
        "{\"v\":1,\"seq\":3,\"ts\":\"2024-01-01T00:00:00Z\",\"ev\":\"run_end\",\"ok\":false,\"error\":\"boom: /bin/ls failed (exit 1)\"}\n",
    );
    let state = concat!(
        "{\"runtime\":{\"last_run\":{\"completed_at\":\"2024-01-01T00:00:00Z\",",
        "\"totals\":{\"wall_time_s\":0.01,\"effects_run\":1,\"tokens_sent\":0,\"tokens_received\":0,\"cost_usd\":0.0}}},",
        "\"prime\":{\"value\":false,\"meta\":{\"created_at\":\"2024-01-01T00:00:00Z\",\"completed_at\":\"2024-01-01T00:00:00Z\",\"error\":\"boom: /bin/ls failed (exit 1)\"},",
        "\"boom\":{\"value\":null,\"meta\":{\"created_at\":\"2024-01-01T00:00:00Z\",\"completed_at\":\"2024-01-01T00:00:00Z\",\"exit_code\":null,\"provider\":\"shell\",\"stdout\":null,\"stderr\":null,\"error\":\"/bin/ls failed (exit 1)\"}}}}",
    );

    let (master, slave_path) = open_pty();
    let mut master = master;
    let captured_buf = drain_continuously(master.try_clone().expect("dup the pty master"));

    let doc_arg = doc.as_os_str();
    let config_arg = config.as_os_str();
    let out_dir_arg = out_dir.path().as_os_str();
    let path_env = path_with(bin_dir.path());
    let child = spawn_osi_on_pty_with_env(
        &home,
        &slave_path,
        &[
            doc_arg,
            config_arg,
            OsStr::new("--engine"),
            OsStr::new("electricity"),
            OsStr::new("--out-dir"),
            out_dir_arg,
        ],
        &[
            ("PATH", path_env.as_os_str()),
            ("OSI_DOUBLE_EVENTS", OsStr::new(events)),
            ("OSI_DOUBLE_STATE", OsStr::new(state)),
            ("OSI_DOUBLE_EXIT", OsStr::new("1")),
        ],
    );

    // Waited for on the header's own `Failed`, not a fixed delay:
    // `q` while the engine double hasn't yet written its final state
    // opens a confirm-cancel dialog this test never answers. Checked
    // against the header row alone (the first line of the replayed
    // screen), not the whole screen: the selected step's own Status
    // line also draws `Failed`, and that can show before the engine
    // double's own exit has actually reached the header.
    wait_for_pattern(&captured_buf, b"\x1b[?1049h", Duration::from_secs(20));
    wait_for_screen(&captured_buf, Duration::from_secs(10), |screen| {
        screen.lines().next().is_some_and(|l| l.contains("Failed"))
    });
    send_bytes(&mut master, b"q");

    // Bounds only osi's own time to exit from here, not the two
    // waits above, whose own clock has already run out.
    let status = wait_with_timeout(child, Duration::from_secs(40));
    assert_eq!(status.code(), Some(1), "got {status:?}");

    std::thread::sleep(Duration::from_millis(200));
    let captured = captured_buf.lock().unwrap().clone();
    let rendered = String::from_utf8_lossy(&captured);
    assert!(
        !rendered.contains("aborted"),
        "the TUI showed the finished run as aborted instead of failed; got:\n{rendered:?}"
    );
    // The Tape's own header band (issue #678) carries the status
    // glyph and word together, `✗ Failed` -- the icon trace just
    // ahead of it is in the same failed colour now (§9's
    // icon-in-the-word-osi rule), so ratatui's own diff can reuse
    // that run's SGR code across the cursor jump between them
    // rather than emitting a fresh one right before the glyph.
    assert!(
        rendered.contains("✗ Failed"),
        "the TUI never showed the header's own failed status; got:\n{rendered:?}"
    );

    assert_no_leftover_process(work.path());
}

/// Resizes an already-open pty's own window (issue #678's four size
/// classes): `TIOCSWINSZ` on a freshly opened slave fd, the same way
/// `open_pty` sets the initial size -- the kernel delivers `SIGWINCH`
/// to the pty's own foreground process group on its own, which is
/// what tells crossterm's `event::read()` (osi's own event loop) a
/// resize happened at all, with no signal of this test's own to send.
fn resize_pty(slave_path: &Path, cols: u16, rows: u16) {
    let slave = File::options()
        .read(true)
        .write(true)
        .open(slave_path)
        .unwrap_or_else(|e| panic!("opening pty slave {slave_path:?} for TIOCSWINSZ: {e}"));
    let ws = libc::winsize {
        ws_row: rows,
        ws_col: cols,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    if unsafe { libc::ioctl(slave.as_raw_fd(), libc::TIOCSWINSZ as _, &ws) } != 0 {
        panic!("TIOCSWINSZ failed: {}", std::io::Error::last_os_error());
    }
}

fn spawn_scripted_run_on_tape(
    home: &TestHome,
    work: &Path,
    out_dir: &Path,
) -> (File, PathBuf, std::process::Child, DrainedPty) {
    let doc = write_doc(
        work,
        "do.yml",
        "effects:\n  - name: slow\n    type: tool\n    provider: shell\n    params:\n      command: tail\n      args: [\"-f\", \"/dev/null\"]\n      allowed_commands: [\"tail\"]\n",
    );
    let config = write_doc(work, "config.json", SCRIPTED_CONFIG);
    let (master, slave_path) = open_pty();
    let captured_buf = drain_continuously(master.try_clone().expect("dup the pty master"));
    let doc_arg = doc.as_os_str();
    let config_arg = config.as_os_str();
    let out_dir_arg = out_dir.as_os_str();
    let child = spawn_osi_on_pty(
        home,
        &slave_path,
        &[doc_arg, config_arg, OsStr::new("--out-dir"), out_dir_arg],
    );
    wait_for_pattern(&captured_buf, b"\x1b[?1049h", Duration::from_secs(20));
    wait_for_step_start(
        &out_dir.join("events.jsonl"),
        "prime.slow",
        Duration::from_secs(20),
    );
    std::thread::sleep(SIGNAL_DELAY);
    (master, slave_path, child, captured_buf)
}

/// Issue #678's own key map: `p` toggles the Tape's prompt previews
/// off and back on -- a finished prompt's own preview line (`›`)
/// disappears, then reappears.
#[test]
fn pressing_p_on_the_tape_toggles_previews() {
    if !e2e_enabled() {
        eprintln!("skipping: OSI_E2E_COF not set or cof not on PATH");
        return;
    }
    let home = TestHome::new();
    let work = tempfile::tempdir().unwrap();
    let out_dir = tempfile::tempdir().unwrap();
    let doc = write_doc(
        work.path(),
        "do.yml",
        "adapter: scripted\nmodel: scripted-model\neffects:\n  - name: ask\n    type: prompt\n    template: \"hi\"\n  - name: slow\n    type: tool\n    provider: shell\n    params:\n      command: tail\n      args: [\"-f\", \"/dev/null\"]\n      allowed_commands: [\"tail\"]\n",
    );
    let replies = write_doc(
        work.path(),
        "replies.yaml",
        "prime.ask:\n  - text: \"hello back\"\n    tokens_sent: 3\n    tokens_received: 5\n",
    );
    let config = write_doc(work.path(), "config.json", &scripted_config(&replies));
    let (master, slave_path) = open_pty();
    let mut master = master;
    let captured_buf = drain_continuously(master.try_clone().expect("dup the pty master"));
    let child = spawn_osi_on_pty(
        &home,
        &slave_path,
        &[
            doc.as_os_str(),
            config.as_os_str(),
            OsStr::new("--out-dir"),
            out_dir.path().as_os_str(),
        ],
    );
    wait_for_pattern(&captured_buf, b"\x1b[?1049h", Duration::from_secs(20));
    wait_for_step_start(
        &out_dir.path().join("events.jsonl"),
        "prime.slow",
        Duration::from_secs(20),
    );
    wait_for_screen_text(&captured_buf, "\u{203a}", Duration::from_secs(10));

    // Checked against new bytes having actually arrived since `p`,
    // not just the condition below -- the preview line is already on
    // screen beforehand, so its absence alone cannot tell this apart
    // from a `p` that drew nothing at all.
    let before_p = captured_buf.lock().unwrap().len();
    send_bytes(&mut master, b"p");
    wait_for_screen(&captured_buf, Duration::from_secs(10), |screen| {
        captured_buf.lock().unwrap().len() > before_p && !screen.contains('\u{203a}')
    });

    let before_p2 = captured_buf.lock().unwrap().len();
    send_bytes(&mut master, b"p");
    wait_for_screen(&captured_buf, Duration::from_secs(10), |screen| {
        captured_buf.lock().unwrap().len() > before_p2 && screen.contains('\u{203a}')
    });

    send_bytes(&mut master, b"q");
    // Confirming a live-run cancel with `y` only works once the
    // confirm dialog is actually on screen -- a fixed delay here
    // raced it on a loaded machine (osi dropped the `y`, never
    // quit, and this hit its own exit wait's hard cap).
    wait_for_screen_text(&captured_buf, "cancel the run", Duration::from_secs(10));
    send_bytes(&mut master, b"y");
    // A live-run cancel kills the step's own subprocess before
    // osi can exit -- more headroom than a plain quit needs.
    let status = wait_with_timeout(child, Duration::from_secs(60));
    assert_eq!(
        status.code(),
        Some(130),
        "osi should exit 130 (cancelled, the \"slow\" tool was still running); got {status:?}"
    );
    assert_no_leftover_process(work.path());
}

/// Issue #678's own key map: `t` on the Tape swaps the token column
/// for the deviation-from-usual view -- a finished row's own bar
/// (`\u{25b0}`) gives way to a `\u{2014}` (no history yet), and `t` again
/// brings the bar back.
#[test]
fn pressing_t_on_the_tape_toggles_the_tokens_view() {
    if !e2e_enabled() {
        eprintln!("skipping: OSI_E2E_COF not set or cof not on PATH");
        return;
    }
    let home = TestHome::new();
    let work = tempfile::tempdir().unwrap();
    let out_dir = tempfile::tempdir().unwrap();
    let doc = write_doc(
        work.path(),
        "do.yml",
        "adapter: scripted\nmodel: scripted-model\neffects:\n  - name: ask\n    type: prompt\n    template: \"hi\"\n  - name: slow\n    type: tool\n    provider: shell\n    params:\n      command: tail\n      args: [\"-f\", \"/dev/null\"]\n      allowed_commands: [\"tail\"]\n",
    );
    let replies = write_doc(
        work.path(),
        "replies.yaml",
        "prime.ask:\n  - text: \"hello back\"\n    tokens_sent: 3\n    tokens_received: 5\n",
    );
    let config = write_doc(work.path(), "config.json", &scripted_config(&replies));
    let (master, slave_path) = open_pty();
    let mut master = master;
    let captured_buf = drain_continuously(master.try_clone().expect("dup the pty master"));
    let child = spawn_osi_on_pty(
        &home,
        &slave_path,
        &[
            doc.as_os_str(),
            config.as_os_str(),
            OsStr::new("--out-dir"),
            out_dir.path().as_os_str(),
        ],
    );
    wait_for_pattern(&captured_buf, b"\x1b[?1049h", Duration::from_secs(20));
    wait_for_step_start(
        &out_dir.path().join("events.jsonl"),
        "prime.slow",
        Duration::from_secs(20),
    );
    wait_for_screen_text(&captured_buf, "\u{25b0}", Duration::from_secs(10));

    send_bytes(&mut master, b"t");
    wait_for_screen(&captured_buf, Duration::from_secs(10), |screen| {
        screen.contains("vs Usual") || screen.contains('\u{2014}')
    });

    send_bytes(&mut master, b"q");
    // Confirming a live-run cancel with `y` only works once the
    // confirm dialog is actually on screen -- a fixed delay here
    // raced it on a loaded machine (osi dropped the `y`, never
    // quit, and this hit its own exit wait's hard cap).
    wait_for_screen_text(&captured_buf, "cancel the run", Duration::from_secs(10));
    send_bytes(&mut master, b"y");
    // A live-run cancel kills the step's own subprocess before
    // osi can exit -- more headroom than a plain quit needs.
    let status = wait_with_timeout(child, Duration::from_secs(60));
    assert_eq!(
        status.code(),
        Some(130),
        "osi should exit 130 (cancelled, the \"slow\" tool was still running); got {status:?}"
    );
    assert_no_leftover_process(work.path());
}

/// Issue #780: a step's recorded interval carries its own tokens and
/// cost from state even when it has id-paired `--events` coverage of
/// its own, which `osi` always writes for an attached run -- without
/// that fix, every history record's own steps had timing but never
/// tokens, so neither figure below could ever appear. Three finished
/// TUI runs of a three-step document (a prompt, a short sleep, a
/// second prompt) build that history; the fourth run's own Tape then
/// shows `usually N t` on the second prompt's row while it's still
/// ahead (queued behind the sleep), and pressing `t` shows a real
/// deviation (`+20%`) for the first prompt once it has finished, not
/// `—`.
#[test]
fn history_across_four_runs_shows_usual_tokens_and_a_deviation() {
    if !e2e_enabled() {
        eprintln!("skipping: OSI_E2E_COF not set or cof not on PATH");
        return;
    }
    let home = TestHome::new();
    let work = tempfile::tempdir().unwrap();
    let doc = write_doc(
        work.path(),
        "do.yml",
        "adapter: scripted\nmodel: scripted-model\neffects:\n  - name: ask\n    type: prompt\n    template: \"hi\"\n  - name: pause\n    type: tool\n    provider: shell\n    params:\n      command: sleep\n      args: [\"2\"]\n      allowed_commands: [\"sleep\"]\n  - name: again\n    type: prompt\n    template: \"hi again\"\n",
    );
    // The three history-building runs: `ask` always replies with the
    // same 150 tokens total, `again` with the same 100 -- a fixed
    // point `history::StepStats::tokens_p50` resolves to exactly
    // once there are three of them (`P50_MIN_RUNS`). Run through the
    // real TUI, not `--log`: only its own redraw loop ever calls
    // `RunModel::observe` with state, the one path that records a
    // step's own tokens at all (issue #780).
    let replies_history = write_doc(
        work.path(),
        "replies_history.yaml",
        "prime.ask:\n  - text: \"hello back\"\n    tokens_sent: 100\n    tokens_received: 50\nprime.again:\n  - text: \"hi again back\"\n    tokens_sent: 80\n    tokens_received: 20\n",
    );
    let config_history = write_doc(
        work.path(),
        "config_history.json",
        &scripted_config(&replies_history),
    );
    for i in 0..3 {
        let out_dir = tempfile::tempdir().unwrap();
        let (master, slave_path) = open_pty();
        let mut master = master;
        let captured_buf = drain_continuously(master.try_clone().expect("dup the pty master"));
        let child = spawn_osi_on_pty(
            &home,
            &slave_path,
            &[
                doc.as_os_str(),
                config_history.as_os_str(),
                OsStr::new("--out-dir"),
                out_dir.path().as_os_str(),
            ],
        );
        wait_for_pattern(&captured_buf, b"\x1b[?1049h", Duration::from_secs(20));
        // This loop runs three full `osi` lifetimes back to back, each
        // with its own real `cof` run (a prompt, a 2s sleep tool, a
        // second prompt) -- under heavy contention (parallel e2e
        // tests sharing few CPUs) a single one of those three can
        // legitimately take much longer than the happy-path 30s this
        // used to allow, so both waits below give it more room than a
        // one-shot test needs.
        wait_for_run_end(
            &out_dir.path().join("events.jsonl"),
            Duration::from_secs(90),
        );
        // A tick for the TUI's own redraw loop to observe the ended
        // state and let `HistoryHandle::write` fire before `q` tears
        // the whole process down.
        std::thread::sleep(Duration::from_millis(500));
        send_bytes(&mut master, b"q");
        let status = wait_with_timeout(child, Duration::from_secs(90));
        assert!(
            status.success(),
            "history run {i} should exit 0, got {status:?}"
        );
    }

    // The fourth, live run: `ask` replies with 180 tokens this time
    // (100 sent, 80 received) -- +20% over the 150-token usual the
    // three runs above just recorded.
    let replies_live = write_doc(
        work.path(),
        "replies_live.yaml",
        "prime.ask:\n  - text: \"hello back\"\n    tokens_sent: 100\n    tokens_received: 80\nprime.again:\n  - text: \"hi again back\"\n    tokens_sent: 80\n    tokens_received: 20\n",
    );
    let config_live = write_doc(
        work.path(),
        "config_live.json",
        &scripted_config(&replies_live),
    );
    let out_dir = tempfile::tempdir().unwrap();
    let (master, slave_path) = open_pty();
    let mut master = master;
    let captured_buf = drain_continuously(master.try_clone().expect("dup the pty master"));
    let child = spawn_osi_on_pty(
        &home,
        &slave_path,
        &[
            doc.as_os_str(),
            config_live.as_os_str(),
            OsStr::new("--out-dir"),
            out_dir.path().as_os_str(),
        ],
    );
    wait_for_pattern(&captured_buf, b"\x1b[?1049h", Duration::from_secs(20));
    // `pause` has started, so `ask` has already finished and
    // `again` is still ahead, queued behind it.
    wait_for_step_start(
        &out_dir.path().join("events.jsonl"),
        "prime.pause",
        Duration::from_secs(20),
    );

    {
        let screen = wait_for_screen_text(&captured_buf, "usually 100 t", Duration::from_secs(10));
        assert!(
            screen.contains("usually 100 t"),
            "expected the still-ahead `again` row to show its own usual tokens from history; got:\n{screen}"
        );
    }

    send_bytes(&mut master, b"t");
    {
        // Checked on the `ask` row itself, not merely anywhere on
        // screen: the Totals row already shows its own `+20%` (180
        // actual against a 150-token usual-so-far) before `t` is
        // even pressed, so a bare `screen.contains("+20%")` would
        // pass whether or not the `t` view's own per-step deviation
        // ever drew at all.
        // Waited for, too, not only checked: the Totals row can show
        // its own `+20%` the moment `ask` ends (its `end` line
        // carries its tokens), before the `t` view has drawn, so a
        // wait for the bare text can return the screen from before
        // the key took effect.
        wait_for_screen(&captured_buf, Duration::from_secs(10), |screen| {
            screen
                .lines()
                .any(|line| line.contains("ask") && line.contains("+20%"))
        });
    }

    send_bytes(&mut master, b"q");
    // Confirming a live-run cancel with `y` only works once the
    // confirm dialog is actually on screen -- a fixed delay here
    // raced it on a loaded machine (osi dropped the `y`, never
    // quit, and this hit its own exit wait's hard cap).
    wait_for_screen_text(&captured_buf, "cancel the run", Duration::from_secs(10));
    send_bytes(&mut master, b"y");
    // A live-run cancel kills the step's own subprocess before
    // osi can exit -- more headroom than a plain quit needs.
    let status = wait_with_timeout(child, Duration::from_secs(60));
    assert_eq!(
        status.code(),
        Some(130),
        "osi should exit 130 (cancelled, \"pause\" was still sleeping); got {status:?}"
    );
    assert_no_leftover_process(work.path());
}

/// Issue #627/#780: once an adapter reports cached input (`meta.
/// tokens_cached_in` on a finished effect), the Totals row shows it
/// right after the sent figure, as a muted parenthetical. The test
/// patches a real, finished run's own state file to carry the key, so
/// it doesn't depend on which adapters record it (issue #627).
#[test]
fn totals_row_shows_cached_input_from_a_patched_state_file() {
    if !e2e_enabled() {
        eprintln!("skipping: OSI_E2E_COF not set or cof not on PATH");
        return;
    }
    let home = TestHome::new();
    let work = tempfile::tempdir().unwrap();
    let run_dir = tempfile::tempdir().unwrap();
    let doc = write_doc(
        work.path(),
        "do.yml",
        "adapter: scripted\nmodel: scripted-model\neffects:\n  - name: ask\n    type: prompt\n    template: \"hi\"\n",
    );
    let replies = write_doc(
        work.path(),
        "replies.yaml",
        "prime.ask:\n  - text: \"hello back\"\n    tokens_sent: 100\n    tokens_received: 50\n",
    );
    let config = write_doc(work.path(), "config.json", &scripted_config(&replies));

    let mut cof = Command::new("cof");
    cof.arg("run")
        .arg(&doc)
        .arg("--config")
        .arg(&config)
        .arg("--quiet")
        .arg("--live-state")
        .arg(run_dir.path().join("state.live.json"))
        .arg("--out")
        .arg(run_dir.path().join("state.json"))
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
        cof.env_remove(key);
    }
    let cof_status = wait_with_timeout(cof.spawn().expect("spawn cof"), Duration::from_secs(30));
    assert!(cof_status.success());

    // Stands in for issue #627's own engine-side change: a real
    // adapter would write this key itself, next to `tokens_sent`,
    // on the finished node -- never in `runtime.last_run.totals`,
    // which no real engine writes it to either yet, so the header's
    // own fallback (summed from every node that reported one) is
    // what's actually under test here.
    let state_path = run_dir.path().join("state.json");
    let mut state: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&state_path).unwrap()).unwrap();
    state["prime"]["ask"]["meta"]["tokens_cached_in"] = serde_json::json!(40);
    std::fs::write(&state_path, serde_json::to_string(&state).unwrap()).unwrap();

    let (master, slave_path) = open_pty();
    let mut master = master;
    let captured_buf = drain_continuously(master.try_clone().expect("dup the pty master"));
    let child = spawn_osi_on_pty(
        &home,
        &slave_path,
        &[OsStr::new("watch"), run_dir.path().as_os_str()],
    );
    wait_for_pattern(&captured_buf, b"\x1b[?1049h", Duration::from_secs(20));
    let screen = wait_for_screen_text(&captured_buf, "(40 t cached)", Duration::from_secs(10));
    assert!(
        screen.contains("(40 t cached)"),
        "expected the Totals row to show the patched node's own cached input; got:\n{screen}"
    );

    send_bytes(&mut master, b"q");
    let status = wait_with_timeout(child, Duration::from_secs(30));
    assert!(status.success(), "osi watch should exit 0, got {status:?}");
    assert_no_leftover_process(work.path());
}

/// Issue #684: with follow off and the Now band's own row scrolled
/// out of the list's window, the status line says so and names `f`
/// -- otherwise nothing on screen below 100 columns tells the user
/// how to get Now back in view.
#[test]
fn follow_off_with_now_out_of_view_shows_a_status_line_notice() {
    if !e2e_enabled() {
        eprintln!("skipping: OSI_E2E_COF not set or cof not on PATH");
        return;
    }
    let home = TestHome::new();
    let work = tempfile::tempdir().unwrap();
    let out_dir = tempfile::tempdir().unwrap();
    // Prompts, not tool steps: two or more finished tool steps under
    // a second merge into one `N quick steps` row the Tape never
    // lists at all (`fold::is_quick_step`) -- this test needs 30
    // separate rows above the Now band to push it out of the list's
    // own window, each with a row of its own.
    let mut steps = String::new();
    let mut replies = String::new();
    for i in 0..30 {
        steps.push_str(&format!(
            "  - name: step{i}\n    type: prompt\n    template: \"go {i}\"\n"
        ));
        replies.push_str(&format!(
            "prime.step{i}:\n  - text: \"ok {i}\"\n    tokens_sent: 1\n    tokens_received: 1\n"
        ));
    }
    let doc = write_doc(
        work.path(),
        "do.yml",
        &format!(
            "adapter: scripted\nmodel: scripted-model\neffects:\n{steps}  - name: slow\n    type: tool\n    provider: shell\n    params:\n      command: tail\n      args: [\"-f\", \"/dev/null\"]\n      allowed_commands: [\"tail\"]\n"
        ),
    );
    let replies_doc = write_doc(work.path(), "replies.yaml", &replies);
    let config = write_doc(work.path(), "config.json", &scripted_config(&replies_doc));
    let (master, slave_path) = open_pty();
    let mut master = master;
    let captured_buf = drain_continuously(master.try_clone().expect("dup the pty master"));
    let child = spawn_osi_on_pty(
        &home,
        &slave_path,
        &[
            doc.as_os_str(),
            config.as_os_str(),
            OsStr::new("--out-dir"),
            out_dir.path().as_os_str(),
        ],
    );
    wait_for_pattern(&captured_buf, b"\x1b[?1049h", Duration::from_secs(20));
    resize_pty(&slave_path, 80, 24);
    wait_for_step_start(
        &out_dir.path().join("events.jsonl"),
        "prime.slow",
        Duration::from_secs(20),
    );
    std::thread::sleep(SIGNAL_DELAY);

    {
        let screen = wait_for_screen_text(&captured_buf, "Now ", Duration::from_secs(10));
        assert!(
            screen.contains("Now "),
            "expected the Now band visible by default while following; got:\n{screen}"
        );
    }

    send_bytes(&mut master, b"g");
    {
        let screen = wait_for_screen_text(&captured_buf, "follow is off", Duration::from_secs(10));
        assert!(
            !screen.contains("\u{2501}\u{2501} Now"),
            "expected the Now band's own rule scrolled out of view after g; got:\n{screen}"
        );
        assert!(
            screen.contains("follow is off") && screen.contains(" f "),
            "expected the status line to say follow is off and name f; got:\n{screen}"
        );
    }

    send_bytes(&mut master, b"q");
    // Confirming a live-run cancel with `y` only works once the
    // confirm dialog is actually on screen -- a fixed delay here
    // raced it on a loaded machine (osi dropped the `y`, never
    // quit, and this hit its own exit wait's hard cap).
    wait_for_screen_text(&captured_buf, "cancel the run", Duration::from_secs(10));
    send_bytes(&mut master, b"y");
    // A live-run cancel kills the step's own subprocess before
    // osi can exit -- more headroom than a plain quit needs.
    let status = wait_with_timeout(child, Duration::from_secs(60));
    assert_eq!(
        status.code(),
        Some(130),
        "osi should exit 130 (cancelled, the \"slow\" tool was still running); got {status:?}"
    );
    assert_no_leftover_process(work.path());
}

/// Issue #738: the Help overlay opens over the Tape on its Keys page
/// (the key bar's own keys, including the movement aliases and
/// `/`/`e` the key bar itself does not show), and `←→` reaches its
/// Key page (§3.7's glyph/line/colour legend). Closing it (any key,
/// `esc` included) is checked directly against `keys::App::
/// handle_key`, with no pty involved, by `keys::tests::esc_closes_
/// the_help_overlay`.
#[test]
fn the_help_overlay_opens_on_the_tapes_keys_and_pages_to_its_key() {
    if !e2e_enabled() {
        eprintln!("skipping: OSI_E2E_COF not set or cof not on PATH");
        return;
    }
    let home = TestHome::new();
    let work = tempfile::tempdir().unwrap();
    let out_dir = tempfile::tempdir().unwrap();
    let (mut master, slave_path, child, captured_buf) =
        spawn_scripted_run_on_tape(&home, work.path(), out_dir.path());
    // Below the room the merged page (issue #738) needs, the Tape's
    // own Help stays paged -- this test is about that fallback, not
    // the default 120x40 pty, which already has room to merge.
    resize_pty(&slave_path, 80, 24);
    std::thread::sleep(Duration::from_millis(300));

    // `?` opens on the Keys page, the same order the merged page reads in.
    send_bytes(&mut master, b"?");
    let screen = wait_for_screen_texts(
        &captured_buf,
        &[
            "Help · Tape · Keys",
            "tokens:",
            "usual",
            "filter rows",
            "errors only",
        ],
        Duration::from_secs(10),
    );
    assert!(
        screen.contains("tokens:") && screen.contains("usual"),
        "expected the Tape's own t key listed; got:\n{screen}"
    );
    assert!(
        screen.contains("filter rows") && screen.contains("errors only"),
        "expected the movement aliases' own / and e rows; got:\n{screen}"
    );

    send_bytes(&mut master, "\x1b[C".as_bytes());
    let screen = wait_for_screen_texts(
        &captured_buf,
        &["Help · Tape · Key", "done · failed", "running · ahead"],
        Duration::from_secs(10),
    );
    assert!(
        screen.contains("Help · Tape · Key") && !screen.contains("Help · Tape · Keys"),
        "expected the Key page's own title; got:\n{screen}"
    );
    assert!(
        screen.contains("running · ahead"),
        "expected the Key page's own glyph legend; got:\n{screen}"
    );

    send_bytes(&mut master, "\x1b[D".as_bytes());
    wait_for_screen_text(&captured_buf, "Help · Tape · Keys", Duration::from_secs(10));

    send_bytes(&mut master, b"\x1b");
    std::thread::sleep(Duration::from_millis(300));

    send_bytes(&mut master, b"q");
    // Confirming a live-run cancel with `y` only works once the
    // confirm dialog is actually on screen -- a fixed delay here
    // raced it on a loaded machine (osi dropped the `y`, never
    // quit, and this hit its own exit wait's hard cap).
    wait_for_screen_text(&captured_buf, "cancel the run", Duration::from_secs(10));
    send_bytes(&mut master, b"y");
    // A live-run cancel kills the step's own subprocess before
    // osi can exit -- more headroom than a plain quit needs.
    let status = wait_with_timeout(child, Duration::from_secs(60));
    assert_eq!(
        status.code(),
        Some(130),
        "osi should exit 130 (cancelled, the \"slow\" tool was still running); got {status:?}"
    );
    assert_no_leftover_process(work.path());
}

/// Issue #738: at 120x30 the Tape's own Help has the room to merge
/// its keys and its Key onto one page -- the title carries no page
/// suffix, both halves show together, and `T` still cycles the
/// theme (and its own banner) with the overlay open.
#[test]
fn the_tapes_help_overlay_merges_on_one_page_at_120x30() {
    if !e2e_enabled() {
        eprintln!("skipping: OSI_E2E_COF not set or cof not on PATH");
        return;
    }
    let home = TestHome::new();
    let work = tempfile::tempdir().unwrap();
    let out_dir = tempfile::tempdir().unwrap();
    let (mut master, slave_path, child, captured_buf) =
        spawn_scripted_run_on_tape(&home, work.path(), out_dir.path());
    resize_pty(&slave_path, 120, 30);
    std::thread::sleep(Duration::from_millis(300));

    send_bytes(&mut master, b"?");
    let screen = wait_for_screen_texts(
        &captured_buf,
        &[
            "Help · Tape",
            "select a row",
            "tokens:",
            "done · failed",
            "running · ahead",
        ],
        Duration::from_secs(10),
    );
    assert!(
        !screen.contains("Help · Tape · Key") && !screen.contains("Help · Tape · Keys"),
        "expected the merged page's own title, with no page suffix; got:\n{screen}"
    );
    assert!(
        screen.contains("select a row") && screen.contains("tokens:"),
        "expected §4's own Tape keys on the merged page; got:\n{screen}"
    );
    assert!(
        screen.contains("done · failed") && screen.contains("running · ahead"),
        "expected §3.7's own glyph legend on the merged page; got:\n{screen}"
    );

    // Issue #738: a Key symbol's own cell colour changes with the
    // theme, not only the text around it staying put -- this reads the
    // same cell's own colour before and after T, at whatever colour
    // depth the test terminal's own `COLORTERM` makes osi pick.
    let before_bytes = captured_buf.lock().unwrap().clone();
    let before_grid = screen_grid(complete_frames(&before_bytes), 200, 60);
    let (glyph_row, glyph_col) =
        find_glyph(&before_grid, "done · failed", '✓').unwrap_or_else(|| {
            panic!("expected a ✓ cell on the \"done · failed\" row:\n{before_grid:?}")
        });
    let before_fg =
        screen_grid_fg(complete_frames(&before_bytes), 200, 60)[glyph_row][glyph_col].clone();
    assert!(
        before_fg.is_some(),
        "expected the ✓ Key symbol to carry a colour of its own before T"
    );

    send_bytes(&mut master, b"T");
    let screen = wait_for_screen_texts(
        &captured_buf,
        &["theme: ", "done · failed"],
        Duration::from_secs(10),
    );
    assert!(
        screen.contains("Key"),
        "expected the Help overlay to stay open after T; got:\n{screen}"
    );
    // The new theme repaints the whole screen in several writes, so the
    // ✓ cell may still carry the old colour when the theme banner shows;
    // read it again until it changes or the deadline passes.
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    let (after_grid, after_fg) = loop {
        let after_bytes = captured_buf.lock().unwrap().clone();
        let after_grid = screen_grid(complete_frames(&after_bytes), 200, 60);
        let fg = find_glyph(&after_grid, "done · failed", '✓').map(|(row, col)| {
            screen_grid_fg(complete_frames(&after_bytes), 200, 60)[row][col].clone()
        });
        if fg.as_ref().is_some_and(|fg| *fg != before_fg) || std::time::Instant::now() >= deadline {
            break (after_grid, fg);
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    let after_fg = after_fg.unwrap_or_else(|| {
        panic!("expected a ✓ cell on the \"done · failed\" row after T:\n{after_grid:?}")
    });
    assert_ne!(
        before_fg, after_fg,
        "expected the ✓ Key symbol's own cell colour to change after T, not just the text around it"
    );

    send_bytes(&mut master, b"\x1b");
    std::thread::sleep(Duration::from_millis(300));

    send_bytes(&mut master, b"q");
    // Confirming a live-run cancel with `y` only works once the
    // confirm dialog is actually on screen -- a fixed delay here
    // raced it on a loaded machine (osi dropped the `y`, never
    // quit, and this hit its own exit wait's hard cap).
    wait_for_screen_text(&captured_buf, "cancel the run", Duration::from_secs(10));
    send_bytes(&mut master, b"y");
    // A live-run cancel kills the step's own subprocess before
    // osi can exit -- more headroom than a plain quit needs.
    let status = wait_with_timeout(child, Duration::from_secs(60));
    assert_eq!(
        status.code(),
        Some(130),
        "osi should exit 130 (cancelled, the \"slow\" tool was still running); got {status:?}"
    );
    assert_no_leftover_process(work.path());
}

/// Issue #738: `?` on the Signal, the Flow and the Store each show
/// that screen's own Help, named in the title, with that screen's
/// own Key -- not the Tape's.
#[test]
fn the_help_overlay_lists_each_other_screens_own_key() {
    if !e2e_enabled() {
        eprintln!("skipping: OSI_E2E_COF not set or cof not on PATH");
        return;
    }
    let home = TestHome::new();
    let work = tempfile::tempdir().unwrap();
    let out_dir = tempfile::tempdir().unwrap();
    let (mut master, _slave_path, child, captured_buf) =
        spawn_scripted_run_on_tape(&home, work.path(), out_dir.path());

    send_bytes(&mut master, b"1");
    send_bytes(&mut master, b"?");
    let screen = wait_for_screen_texts(
        &captured_buf,
        &["Help · Signal", "scrub the cursor", "finished prompt"],
        Duration::from_secs(10),
    );
    assert!(
        screen.contains("scrub the cursor") && screen.contains("finished prompt"),
        "expected the Signal's own keys and Key; got:\n{screen}"
    );
    send_bytes(&mut master, b"\x1b");
    std::thread::sleep(Duration::from_millis(300));

    send_bytes(&mut master, b"2");
    send_bytes(&mut master, b"?");
    let screen = wait_for_screen_texts(
        &captured_buf,
        &["Help · Flow", "select a phase", "a phase or step: done"],
        Duration::from_secs(10),
    );
    assert!(
        screen.contains("select a phase") && screen.contains("a phase or step: done"),
        "expected the Flow's own keys and Key; got:\n{screen}"
    );
    send_bytes(&mut master, b"\x1b");
    std::thread::sleep(Duration::from_millis(300));

    send_bytes(&mut master, b"3");
    send_bytes(&mut master, b"?");
    let screen = wait_for_screen_texts(
        &captured_buf,
        &[
            "Help · Store",
            "select a row",
            "area is its share of tokens",
        ],
        Duration::from_secs(10),
    );
    assert!(
        screen.contains("select a row") && screen.contains("area is its share of tokens"),
        "expected the Store's own keys and Key; got:\n{screen}"
    );
    send_bytes(&mut master, b"\x1b");
    std::thread::sleep(Duration::from_millis(300));

    send_bytes(&mut master, b"0");
    send_bytes(&mut master, b"q");
    // Confirming a live-run cancel with `y` only works once the
    // confirm dialog is actually on screen -- a fixed delay here
    // raced it on a loaded machine (osi dropped the `y`, never
    // quit, and this hit its own exit wait's hard cap).
    wait_for_screen_text(&captured_buf, "cancel the run", Duration::from_secs(10));
    send_bytes(&mut master, b"y");
    // A live-run cancel kills the step's own subprocess before
    // osi can exit -- more headroom than a plain quit needs.
    let status = wait_with_timeout(child, Duration::from_secs(60));
    assert_eq!(
        status.code(),
        Some(130),
        "osi should exit 130 (cancelled, the \"slow\" tool was still running); got {status:?}"
    );
    assert_no_leftover_process(work.path());
}

/// Issue #678's own size classes: 120×30 (list beside its detail
/// pane) → 80×24 (list alone, no detail pane) → 60×24 (glyph, name
/// and the token column only) → 60×16 (too small) and back up again
/// -- each resize picked up on the TUI's own next redraw, with no key
/// of its own needed.
#[test]
fn resizing_through_the_tapes_four_size_classes_and_back() {
    if !e2e_enabled() {
        eprintln!("skipping: OSI_E2E_COF not set or cof not on PATH");
        return;
    }
    let home = TestHome::new();
    let work = tempfile::tempdir().unwrap();
    let out_dir = tempfile::tempdir().unwrap();
    let (mut master, slave_path, child, captured_buf) =
        spawn_scripted_run_on_tape(&home, work.path(), out_dir.path());

    {
        let captured = captured_buf.lock().unwrap().clone();
        let rendered = String::from_utf8_lossy(&captured);
        assert!(
            rendered.contains("Selected"),
            "expected the detail pane's own title at 120x30; got:\n{rendered:?}"
        );
    }

    let before_80 = captured_buf.lock().unwrap().len();
    resize_pty(&slave_path, 80, 24);
    wait_for_screen(&captured_buf, Duration::from_secs(10), |screen| {
        captured_buf.lock().unwrap().len() > before_80 && !screen.contains("Selected")
    });

    let before_60 = captured_buf.lock().unwrap().len();
    resize_pty(&slave_path, 60, 24);
    wait_for_screen(&captured_buf, Duration::from_secs(10), |screen| {
        captured_buf.lock().unwrap().len() > before_60 && screen.contains("slow")
    });

    let before_too_small = captured_buf.lock().unwrap().len();
    resize_pty(&slave_path, 60, 16);
    wait_for_pattern_since(
        &captured_buf,
        before_too_small,
        b"needs",
        Duration::from_secs(10),
    );
    {
        let after = captured_buf.lock().unwrap()[before_too_small..].to_vec();
        let rendered = String::from_utf8_lossy(&after);
        assert!(
            rendered.contains("needs") && rendered.contains("log"),
            "expected the too-small notice naming the minimum and --log; got:\n{rendered:?}"
        );
    }

    let before_back = captured_buf.lock().unwrap().len();
    resize_pty(&slave_path, 120, 30);
    wait_for_pattern_since(
        &captured_buf,
        before_back,
        b"Selected",
        Duration::from_secs(10),
    );

    send_bytes(&mut master, b"q");
    // Confirming a live-run cancel with `y` only works once the
    // confirm dialog is actually on screen -- a fixed delay here
    // raced it on a loaded machine (osi dropped the `y`, never
    // quit, and this hit its own exit wait's hard cap).
    wait_for_screen_text(&captured_buf, "cancel the run", Duration::from_secs(10));
    send_bytes(&mut master, b"y");
    // A live-run cancel kills the step's own subprocess before
    // osi can exit -- more headroom than a plain quit needs.
    let status = wait_with_timeout(child, Duration::from_secs(60));
    assert_eq!(
        status.code(),
        Some(130),
        "osi should exit 130 (cancelled, the \"slow\" tool was still running); got {status:?}"
    );
    assert_no_leftover_process(work.path());
}

/// Issue #678's own key map: `↑`/`↓` move the Tape's own selection
/// (off the running row `follow` picked by default, onto the
/// finished `ask` prompt above it), `enter` opens that row's own
/// step full-screen (the list's own bordered title, always `Tape
/// · …`, disappears -- `draw_tape` skips `draw_tape_list` entirely
/// while full-screen), and `esc` closes it back to the normal
/// side-by-side layout.
#[test]
fn arrow_keys_enter_and_esc_move_and_open_a_step_on_the_tape() {
    if !e2e_enabled() {
        eprintln!("skipping: OSI_E2E_COF not set or cof not on PATH");
        return;
    }
    let home = TestHome::new();
    let work = tempfile::tempdir().unwrap();
    let out_dir = tempfile::tempdir().unwrap();
    let doc = write_doc(
        work.path(),
        "do.yml",
        "adapter: scripted\nmodel: scripted-model\neffects:\n  - name: ask\n    type: prompt\n    template: \"hi\"\n  - name: slow\n    type: tool\n    provider: shell\n    params:\n      command: tail\n      args: [\"-f\", \"/dev/null\"]\n      allowed_commands: [\"tail\"]\n",
    );
    let replies = write_doc(
        work.path(),
        "replies.yaml",
        "prime.ask:\n  - text: \"hello back\"\n    tokens_sent: 3\n    tokens_received: 5\n",
    );
    let config = write_doc(work.path(), "config.json", &scripted_config(&replies));
    let (master, slave_path) = open_pty();
    let mut master = master;
    let captured_buf = drain_continuously(master.try_clone().expect("dup the pty master"));
    let child = spawn_osi_on_pty(
        &home,
        &slave_path,
        &[
            doc.as_os_str(),
            config.as_os_str(),
            OsStr::new("--out-dir"),
            out_dir.path().as_os_str(),
        ],
    );
    wait_for_pattern(&captured_buf, b"\x1b[?1049h", Duration::from_secs(20));
    wait_for_step_start(
        &out_dir.path().join("events.jsonl"),
        "prime.slow",
        Duration::from_secs(20),
    );
    std::thread::sleep(SIGNAL_DELAY);

    {
        let captured = captured_buf.lock().unwrap().clone();
        let rendered = String::from_utf8_lossy(&captured);
        assert!(
            rendered.contains("Tape \u{b7}"),
            "expected the list's own bordered title before any key; got:\n{rendered:?}"
        );
    }

    let before_up = captured_buf.lock().unwrap().len();
    send_bytes(&mut master, b"\x1b[A");
    wait_for_pattern_since(&captured_buf, before_up, b"ask", Duration::from_secs(10));
    {
        let after = captured_buf.lock().unwrap()[before_up..].to_vec();
        let rendered = String::from_utf8_lossy(&after);
        assert!(
            rendered.contains("ask"),
            "expected the detail pane to follow the selection up onto ask; got:\n{rendered:?}"
        );
    }

    let before_enter = captured_buf.lock().unwrap().len();
    send_bytes(&mut master, b"\r");
    wait_for_pattern_since(
        &captured_buf,
        before_enter,
        b"Prompt Sent",
        Duration::from_secs(10),
    );
    {
        let after = captured_buf.lock().unwrap()[before_enter..].to_vec();
        let rendered = String::from_utf8_lossy(&after);
        assert!(
            rendered.contains("Prompt Sent"),
            "expected the full-screen step view's own content; got:\n{rendered:?}"
        );
        assert!(
            !rendered.contains("Tape \u{b7}"),
            "expected the list's own bordered title gone while full-screen; got:\n{rendered:?}"
        );
    }

    let before_esc = captured_buf.lock().unwrap().len();
    send_bytes(&mut master, b"\x1b");
    wait_for_pattern_since(&captured_buf, before_esc, b"Tape", Duration::from_secs(10));
    {
        let after = captured_buf.lock().unwrap()[before_esc..].to_vec();
        let rendered = String::from_utf8_lossy(&after);
        assert!(
            rendered.contains("Tape \u{b7}"),
            "expected the list's own bordered title back after esc; got:\n{rendered:?}"
        );
    }

    send_bytes(&mut master, b"q");
    // Confirming a live-run cancel with `y` only works once the
    // confirm dialog is actually on screen -- a fixed delay here
    // raced it on a loaded machine (osi dropped the `y`, never
    // quit, and this hit its own exit wait's hard cap).
    wait_for_screen_text(&captured_buf, "cancel the run", Duration::from_secs(10));
    send_bytes(&mut master, b"y");
    // A live-run cancel kills the step's own subprocess before
    // osi can exit -- more headroom than a plain quit needs.
    let status = wait_with_timeout(child, Duration::from_secs(60));
    assert_eq!(
        status.code(),
        Some(130),
        "osi should exit 130 (cancelled, the \"slow\" tool was still running); got {status:?}"
    );
    assert_no_leftover_process(work.path());
}

/// Issue #678's own key map: `c` cancels the run after a
/// confirmation, the same as `q` does, but never quits osi itself --
/// the TUI stays up afterward, now showing the run's own Ended state,
/// until a later `q` actually exits it.
#[test]
fn pressing_c_cancels_the_run_without_quitting_the_tui() {
    if !e2e_enabled() {
        eprintln!("skipping: OSI_E2E_COF not set or cof not on PATH");
        return;
    }
    let home = TestHome::new();
    let work = tempfile::tempdir().unwrap();
    let out_dir = tempfile::tempdir().unwrap();
    let (mut master, _slave_path, child, captured_buf) =
        spawn_scripted_run_on_tape(&home, work.path(), out_dir.path());

    let before_c = captured_buf.lock().unwrap().len();
    send_bytes(&mut master, b"c");
    wait_for_pattern_since(&captured_buf, before_c, b"ancel", Duration::from_secs(10));
    {
        let after = captured_buf.lock().unwrap()[before_c..].to_vec();
        let rendered = String::from_utf8_lossy(&after);
        assert!(
            rendered.to_lowercase().contains("cancel"),
            "expected the cancel confirmation dialog; got:\n{rendered:?}"
        );
    }

    let before_y = captured_buf.lock().unwrap().len();
    send_bytes(&mut master, b"y");
    wait_for_pattern_since(&captured_buf, before_y, b"Ended", Duration::from_secs(20));
    {
        let after = captured_buf.lock().unwrap()[before_y..].to_vec();
        let rendered = String::from_utf8_lossy(&after);
        assert!(
            rendered.contains("Ended"),
            "expected the Tape to show the run's own Ended state after cancelling; got:\n{rendered:?}"
        );
    }

    send_bytes(&mut master, b"q");
    let status = wait_with_timeout(child, Duration::from_secs(30));
    assert_eq!(
        status.code(),
        Some(130),
        "osi should still exit 130 (the run itself was cancelled); got {status:?}"
    );
    assert_no_leftover_process(work.path());
}

/// Issue #678's own §5: the detail pane stays down to 100 columns,
/// not just 120 -- only below 100 does the Tape drop to one pane.
#[test]
fn the_tapes_detail_pane_still_shows_at_100x30() {
    if !e2e_enabled() {
        eprintln!("skipping: OSI_E2E_COF not set or cof not on PATH");
        return;
    }
    let home = TestHome::new();
    let work = tempfile::tempdir().unwrap();
    let out_dir = tempfile::tempdir().unwrap();
    let (mut master, slave_path, child, captured_buf) =
        spawn_scripted_run_on_tape(&home, work.path(), out_dir.path());

    let before_100 = captured_buf.lock().unwrap().len();
    resize_pty(&slave_path, 100, 30);
    wait_for_pattern_since(
        &captured_buf,
        before_100,
        b"Selected",
        Duration::from_secs(10),
    );
    {
        let after = captured_buf.lock().unwrap()[before_100..].to_vec();
        let rendered = String::from_utf8_lossy(&after);
        assert!(
            rendered.contains("Selected"),
            "expected the detail pane's own title at 100x30; got:\n{rendered:?}"
        );
    }

    send_bytes(&mut master, b"q");
    // Confirming a live-run cancel with `y` only works once the
    // confirm dialog is actually on screen -- a fixed delay here
    // raced it on a loaded machine (osi dropped the `y`, never
    // quit, and this hit its own exit wait's hard cap).
    wait_for_screen_text(&captured_buf, "cancel the run", Duration::from_secs(10));
    send_bytes(&mut master, b"y");
    // A live-run cancel kills the step's own subprocess before
    // osi can exit -- more headroom than a plain quit needs.
    let status = wait_with_timeout(child, Duration::from_secs(60));
    assert_eq!(
        status.code(),
        Some(130),
        "osi should exit 130 (cancelled, the \"slow\" tool was still running); got {status:?}"
    );
    assert_no_leftover_process(work.path());
}

/// Issue #684: at 100-119 columns the list pane's own share of the
/// terminal falls short of the Tape's own full title -- the
/// previews clause is dropped whole, with a trailing ellipsis,
/// rather than the border clipping the text mid-word.
#[test]
fn the_tapes_list_title_shortens_instead_of_clipping_at_100x30() {
    if !e2e_enabled() {
        eprintln!("skipping: OSI_E2E_COF not set or cof not on PATH");
        return;
    }
    let home = TestHome::new();
    let work = tempfile::tempdir().unwrap();
    let out_dir = tempfile::tempdir().unwrap();
    let (mut master, slave_path, child, captured_buf) =
        spawn_scripted_run_on_tape(&home, work.path(), out_dir.path());

    let before_100 = captured_buf.lock().unwrap().len();
    resize_pty(&slave_path, 100, 30);
    wait_for_pattern_since(
        &captured_buf,
        before_100,
        b"Selected",
        Duration::from_secs(10),
    );
    std::thread::sleep(Duration::from_millis(300));
    let whole = captured_buf.lock().unwrap().clone();
    let screen = support::screen_grid(complete_frames(&whole), 200, 60).join("\n");
    let title_row = screen
        .lines()
        .find(|l| l.contains("Tape ·"))
        .unwrap_or_default();
    assert!(
        title_row.contains('⋯'),
        "expected the title's own dropped clause to end in an ellipsis at 100x30; got:\n{title_row}"
    );
    assert!(
        !title_row.contains("Previews"),
        "expected the previews clause dropped whole, not clipped mid-word, at 100x30; got:\n{title_row}"
    );

    send_bytes(&mut master, b"q");
    // Confirming a live-run cancel with `y` only works once the
    // confirm dialog is actually on screen -- a fixed delay here
    // raced it on a loaded machine (osi dropped the `y`, never
    // quit, and this hit its own exit wait's hard cap).
    wait_for_screen_text(&captured_buf, "cancel the run", Duration::from_secs(10));
    send_bytes(&mut master, b"y");
    // A live-run cancel kills the step's own subprocess before
    // osi can exit -- more headroom than a plain quit needs.
    let status = wait_with_timeout(child, Duration::from_secs(60));
    assert_eq!(
        status.code(),
        Some(130),
        "osi should exit 130 (cancelled, the \"slow\" tool was still running); got {status:?}"
    );
    assert_no_leftover_process(work.path());
}

/// Issue #675's acceptance: a slow-streaming prompt's running row
/// shows its own live token figures growing, then settles to the
/// exact ones once it finishes. A raw loopback server stands in for
/// a real `ollama`, answering with newline-delimited JSON deltas on
/// its own real delay -- the scripted adapter's own `chunks` deliver
/// every delta at once, with no delay between them to observe at
/// all.
fn spawn_slow_ollama_mock() -> std::net::SocketAddr {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        let Ok((mut stream, _)) = listener.accept() else {
            return;
        };
        let mut buf = [0u8; 8192];
        let _ = stream.read(&mut buf);
        // Nothing streamed yet -- the running row reads "waiting for
        // the first token" for as long as this lasts.
        std::thread::sleep(Duration::from_millis(1500));
        let _ = stream.write_all(
            b"HTTP/1.1 200 OK\r\nContent-Type: application/x-ndjson\r\nConnection: close\r\n\r\n",
        );
        let _ = stream.write_all(b"{\"model\":\"demo\",\"response\":\"Thanks \",\"done\":false}\n");
        let _ = stream.flush();
        std::thread::sleep(Duration::from_millis(1200));
        let _ = stream
            .write_all(b"{\"model\":\"demo\",\"response\":\"for the report.\",\"done\":false}\n");
        let _ = stream.flush();
        std::thread::sleep(Duration::from_millis(300));
        let _ = stream.write_all(
            b"{\"model\":\"demo\",\"response\":\"\",\"done\":true,\"done_reason\":\"stop\",\"prompt_eval_count\":8,\"eval_count\":4}\n",
        );
        let _ = stream.flush();
    });
    addr
}

#[test]
fn a_slow_streaming_prompt_shows_live_token_figures_then_settles() {
    if !e2e_enabled() {
        eprintln!("skipping: OSI_E2E_COF not set or cof not on PATH");
        return;
    }
    let home = TestHome::new();
    let work = tempfile::tempdir().unwrap();
    let out_dir = tempfile::tempdir().unwrap();
    let addr = spawn_slow_ollama_mock();
    let doc = write_doc(
        work.path(),
        "do.yml",
        "effects:\n  - name: ask\n    type: prompt\n    template: \"Say hi.\"\n",
    );
    let config = write_doc(
        work.path(),
        "config.json",
        &format!(
            "{{\"default_adapter\":\"ollama\",\"default_model\":\"demo\",\"runtime\":{{\"adapters\":{{\"ollama\":{{\"base_url\":\"http://{addr}\"}}}}}}}}"
        ),
    );

    let (master, slave_path) = open_pty();
    let mut master = master;
    let captured_buf = drain_continuously(master.try_clone().expect("dup the pty master"));

    let doc_arg = doc.as_os_str();
    let config_arg = config.as_os_str();
    let out_dir_arg = out_dir.path().as_os_str();
    let child = spawn_osi_on_pty(
        &home,
        &slave_path,
        &[doc_arg, config_arg, OsStr::new("--out-dir"), out_dir_arg],
    );

    wait_for_pattern(&captured_buf, b"\x1b[?1049h", Duration::from_secs(20));
    wait_for_pattern(&captured_buf, "t/s".as_bytes(), Duration::from_secs(10));
    {
        let captured = captured_buf.lock().unwrap().clone();
        let rendered = String::from_utf8_lossy(&captured);
        assert!(
            rendered.contains("\u{2193}\u{2248}"),
            "expected the running row's own received estimate marker while streaming; got:\n{rendered:?}"
        );
    }

    wait_for_pattern(
        &captured_buf,
        "\u{2191}8 \u{2193}4".as_bytes(),
        Duration::from_secs(20),
    );
    {
        let captured = captured_buf.lock().unwrap().clone();
        let rendered = String::from_utf8_lossy(&captured);
        assert!(
            rendered.contains("\u{2191}8 \u{2193}4"),
            "expected the finished prompt's own exact token figures (prompt_eval_count 8, eval_count 4); got:\n{rendered:?}"
        );
    }

    // The prompt's final figures land a moment before the run itself
    // ends, and `q` on a run that is still live only asks for a
    // confirmation this test never answers: wait for the header's own
    // `Ended` first. Every wait is its own named step, so a slow runner
    // fails on the step that lagged rather than on the exit.
    wait_for_pattern(&captured_buf, "Ended".as_bytes(), Duration::from_secs(30));
    send_bytes(&mut master, b"q");
    let status = wait_with_timeout(child, Duration::from_secs(30));
    assert!(status.success(), "osi should exit 0, got {status:?}");
    std::thread::sleep(Duration::from_millis(200));
    assert_no_leftover_process(work.path());
}

/// [`a_slow_streaming_prompt_shows_live_token_figures_then_settles`],
/// against a real `electricity` build instead of `cof`: the same
/// mock, the same document, the same figures, since both engines
/// write the identical `meta.live` shape (issue #674's PR #683) and
/// drive `on_progress` from the same NDJSON deltas (`run_curl_
/// streaming`'s own `on_line`).
#[test]
fn a_slow_streaming_prompt_shows_live_token_figures_then_settles_on_electricity() {
    if !e2e_electricity_enabled() {
        eprintln!("skipping: OSI_E2E_ELECTRICITY not set or electricity not on PATH");
        return;
    }
    let home = TestHome::new();
    let work = tempfile::tempdir().unwrap();
    let out_dir = tempfile::tempdir().unwrap();
    let addr = spawn_slow_ollama_mock();
    let doc = write_doc(
        work.path(),
        "do.yml",
        "effects:\n  - name: ask\n    type: prompt\n    template: \"Say hi.\"\n",
    );
    let config = write_doc(
        work.path(),
        "config.json",
        &format!(
            "{{\"default_adapter\":\"ollama\",\"default_model\":\"demo\",\"runtime\":{{\"adapters\":{{\"ollama\":{{\"base_url\":\"http://{addr}\"}}}}}}}}"
        ),
    );

    let (master, slave_path) = open_pty();
    let mut master = master;
    let captured_buf = drain_continuously(master.try_clone().expect("dup the pty master"));

    let doc_arg = doc.as_os_str();
    let config_arg = config.as_os_str();
    let out_dir_arg = out_dir.path().as_os_str();
    let child = spawn_osi_on_pty(
        &home,
        &slave_path,
        &[
            doc_arg,
            config_arg,
            OsStr::new("--engine"),
            OsStr::new("electricity"),
            OsStr::new("--out-dir"),
            out_dir_arg,
        ],
    );

    wait_for_pattern(&captured_buf, b"\x1b[?1049h", Duration::from_secs(20));
    wait_for_pattern(&captured_buf, "t/s".as_bytes(), Duration::from_secs(10));
    {
        let captured = captured_buf.lock().unwrap().clone();
        let rendered = String::from_utf8_lossy(&captured);
        assert!(
            rendered.contains("\u{2193}\u{2248}"),
            "expected the running row's own received estimate marker while streaming; got:\n{rendered:?}"
        );
    }

    wait_for_pattern(
        &captured_buf,
        "\u{2191}8 \u{2193}4".as_bytes(),
        Duration::from_secs(20),
    );
    {
        let captured = captured_buf.lock().unwrap().clone();
        let rendered = String::from_utf8_lossy(&captured);
        assert!(
            rendered.contains("\u{2191}8 \u{2193}4"),
            "expected the finished prompt's own exact token figures (prompt_eval_count 8, eval_count 4); got:\n{rendered:?}"
        );
    }

    // The prompt's final figures land a moment before the run itself
    // ends, and `q` on a run that is still live only asks for a
    // confirmation this test never answers: wait for the header's own
    // `Ended` first. Every wait is its own named step, so a slow runner
    // fails on the step that lagged rather than on the exit.
    wait_for_pattern(&captured_buf, "Ended".as_bytes(), Duration::from_secs(30));
    send_bytes(&mut master, b"q");
    let status = wait_with_timeout(child, Duration::from_secs(30));
    assert!(status.success(), "osi should exit 0, got {status:?}");
    std::thread::sleep(Duration::from_millis(200));
    assert_no_leftover_process(work.path());
}

/// Issue #703's own PTY acceptance item: a running agent session
/// (the reference `fake_pi.py`, issue #637) shows its turn and
/// current tool right on the Tape's own row while it runs, and
/// `enter` opens the one shared Agent block with the transcript tail
/// growing as further tool calls start. Every wait below is its own
/// named step with its own cap, never a bare sleep.
#[test]
fn a_running_agent_shows_its_turn_and_tool_live_and_the_block_grows_on_enter() {
    if !e2e_enabled() {
        eprintln!("skipping: OSI_E2E_COF not set or cof not on PATH");
        return;
    }
    let home = TestHome::new();
    let work = tempfile::tempdir().unwrap();
    let out_dir = tempfile::tempdir().unwrap();
    let fake_pi = std::fs::canonicalize(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/agent_live_fakes/fake_pi.py"),
    )
    .expect("fake_pi.py exists");
    // An absolute transcript path -- the agent tool writes it
    // relative to its own `cwd`, which this test's own `cof`
    // process never sets to `work.path()` itself, so a relative name
    // here would otherwise land wherever the test binary's own
    // process happened to start from.
    let transcript_path = work.path().join("agent_transcript.jsonl");
    let doc = write_doc(
        work.path(),
        "do.yml",
        &format!(
            "effects:\n  - name: fixer\n    type: tool\n    provider: agent\n    params:\n      engine: pi\n      prompt: \"Fix the bug.\"\n      tools: [read, bash, edit]\n      transcript: {}\n",
            transcript_path.display()
        ),
    );
    let config = write_doc(
        work.path(),
        "config.json",
        &serde_json::json!({
            "default_adapter": "scripted",
            "default_model": "scripted-model",
            "runtime": {
                "adapters": {"scripted": {}},
                "plugins": {"agent": {"pi": {"binary": fake_pi.to_string_lossy()}}},
            },
        })
        .to_string(),
    );

    let (master, slave_path) = open_pty();
    let mut master = master;
    let captured_buf = drain_continuously(master.try_clone().expect("dup the pty master"));

    let doc_arg = doc.as_os_str();
    let config_arg = config.as_os_str();
    let out_dir_arg = out_dir.path().as_os_str();
    let child = spawn_osi_on_pty(
        &home,
        &slave_path,
        &[doc_arg, config_arg, OsStr::new("--out-dir"), out_dir_arg],
    );

    wait_for_pattern(&captured_buf, b"\x1b[?1049h", Duration::from_secs(20));
    wait_for_step_start(
        &out_dir.path().join("events.jsonl"),
        "prime.fixer",
        Duration::from_secs(20),
    );

    // The fake's own first tool call (`bash`) starts right after its
    // first turn's `message_end`, well before that call's own 2.5s
    // sleep ends -- the Tape row must show the turn and that running
    // tool while it's still in flight, not just the session's own
    // elapsed time.
    let screen = wait_for_screen_texts(
        &captured_buf,
        &["turn 1", "bash", "Tape \u{b7} "],
        Duration::from_secs(15),
    );
    assert!(
        screen.contains("turn 1"),
        "expected the running turn on the Tape row; screen:\n{screen}"
    );
    assert!(
        screen.contains("bash"),
        "expected the running tool on the Tape row; screen:\n{screen}"
    );

    // At this width (120 columns) the Tape's own list and its
    // detail pane already share the screen while following, so the
    // list's own title ("Tape \u{b7} ") is the one thing `enter`'s own
    // full-screen step view removes -- its own detail pane already
    // drew Asked/Turn beside the list, so checking for those alone
    // after `enter` would prove nothing `enter` itself did.
    assert!(
        screen.contains("Tape \u{b7} "),
        "expected the Tape's own list before \u{23ce}; screen:\n{screen}"
    );
    send_bytes(&mut master, b"\r");
    let screen = wait_for_screen_text_gone(&captured_buf, "Tape \u{b7} ", Duration::from_secs(10));
    assert!(
        !screen.contains("Tape \u{b7} "),
        "expected \u{23ce} to open the full-screen step, dropping the list's own title; screen:\n{screen}"
    );
    assert!(
        screen.contains("Asked"),
        "expected the Agent block's own Asked field after \u{23ce}; screen:\n{screen}"
    );
    assert!(
        screen.contains("Turn"),
        "expected the Agent block's own Turn field after \u{23ce}; screen:\n{screen}"
    );
    assert!(
        screen.contains("\u{203a} bash"),
        "expected the first tool call in the transcript tail; screen:\n{screen}"
    );

    // The transcript tail grows: the second tool call (`edit`)
    // appears once its own turn starts, well after the first screen
    // above was captured -- the tail's own `\u{203a}`-prefixed line,
    // never the Tools field's own `edit \u{d7}1`, which would already
    // match without the tail growing at all.
    let screen = wait_for_screen_text(&captured_buf, "\u{203a} edit", Duration::from_secs(15));
    assert!(
        screen.contains("\u{203a} edit"),
        "expected the transcript tail to grow with the second tool call; screen:\n{screen}"
    );

    // The run ends on its own (the fake needs no signal); `q` leaves
    // the now-finished screen the same way every other test here
    // does.
    wait_for_screen_text(&captured_buf, "Ended", Duration::from_secs(30));
    std::thread::sleep(SIGNAL_DELAY);
    send_bytes(&mut master, b"q");
    let status = wait_with_timeout(child, Duration::from_secs(30));
    assert!(status.success(), "osi should exit 0, got {status:?}");
    std::thread::sleep(Duration::from_millis(200));
    assert_no_leftover_process(work.path());
}
/// The Totals row's own token figure, parsed out of a replayed
/// screen -- `" ↑<sent> ↓<received> · <total> t "`
/// (`tui::draw_totals_row`), read as the figure right after the
/// row's own `·`, the same one a human reads as the run's tokens so
/// far. `None` before the Totals row has drawn at all.
fn totals_tokens(screen: &str) -> Option<u64> {
    let line = screen.lines().find(|l| l.contains("Totals"))?;
    let after_dot = line.split('·').nth(1)?;
    let digits: String = after_dot
        .trim_start()
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == ',')
        .collect();
    digits.replace(',', "").parse().ok()
}

/// Whether events_path already carries an end event for step_path --
/// used to confirm a growth the Totals row showed was actually
/// observed while the step was still running, not merely after it
/// had already finished (a slow poll could otherwise still pass the
/// "it grew" assertion with nothing left running at all).
fn step_has_ended(events_path: &Path, step_path: &str) -> bool {
    let Ok(text) = std::fs::read_to_string(events_path) else {
        return false;
    };
    text.lines().any(|line| {
        if line.trim().is_empty() {
            return false;
        }
        let Ok(value) = serde_json::from_str::<serde_json::Value>(line) else {
            return false;
        };
        value.get("ev").and_then(|v| v.as_str()) == Some("end")
            && value.get("path").and_then(|v| v.as_str()) == Some(step_path)
    })
}

/// Polls the replayed screen until the Totals row's own token figure
/// reads strictly above `above`, bounded at `timeout` -- panics with
/// the last screen it saw if it never does, same shape as
/// `wait_for_screen_text`.
fn wait_for_totals_tokens_above(
    captured_buf: &Arc<Mutex<Vec<u8>>>,
    above: u64,
    timeout: Duration,
) -> (String, u64) {
    let deadline = Instant::now() + timeout;
    loop {
        let whole = captured_buf.lock().unwrap().clone();
        let screen = support::screen_grid(complete_frames(&whole), 200, 60).join("\n");
        if let Some(tokens) = totals_tokens(&screen) {
            if tokens > above {
                return (screen, tokens);
            }
        }
        if Instant::now() >= deadline {
            panic!(
                "the Totals row never grew past {above} within {timeout:?}; last screen:\n{screen}"
            );
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Issue #702's acceptance item: a PTY test with the fake `pi` used
/// by the recorded `agent_live_pi` fixture -- the Totals row's own
/// token figure grows while the agent tool runs (its own two tool
/// calls, ~5s total), not only once the step finishes.
#[test]
fn the_totals_row_grows_while_an_agent_session_runs() {
    if !e2e_enabled() {
        eprintln!("skipping: OSI_E2E_COF not set or cof not on PATH");
        return;
    }
    let home = TestHome::new();
    let work = tempfile::tempdir().unwrap();
    let out_dir = tempfile::tempdir().unwrap();
    let fake_pi = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/agent_live_fakes/fake_pi.py")
        .canonicalize()
        .expect("fake_pi.py must exist");
    let doc = write_doc(
        work.path(),
        "do.yml",
        "effects:\n  - name: fixer\n    type: tool\n    provider: agent\n    params:\n      engine: pi\n      prompt: \"Fix the bug.\"\n      tools: [read, bash, edit]\n",
    );
    let config = write_doc(
        work.path(),
        "config.json",
        &format!(
            "{{\"default_adapter\":\"scripted\",\"default_model\":\"scripted-model\",\"runtime\":{{\"plugins\":{{\"agent\":{{\"pi\":{{\"binary\":{:?}}}}}}}}}}}",
            fake_pi.to_string_lossy()
        ),
    );

    let (master, slave_path) = open_pty();
    let mut master = master;
    let captured_buf = drain_continuously(master.try_clone().expect("dup the pty master"));

    let doc_arg = doc.as_os_str();
    let config_arg = config.as_os_str();
    let out_dir_arg = out_dir.path().as_os_str();
    let child = spawn_osi_on_pty(
        &home,
        &slave_path,
        &[doc_arg, config_arg, OsStr::new("--out-dir"), out_dir_arg],
    );

    let events_path = out_dir.path().join("events.jsonl");
    wait_for_pattern(&captured_buf, b"\x1b[?1049h", Duration::from_secs(20));
    wait_for_step_start(&events_path, "prime.fixer", Duration::from_secs(20));
    // Named, polling waits capped by a generous deadline, never a
    // fixed sleep: the fake's own two tool calls together run for
    // only ~5s, so 20s per wait leaves ample room under load while
    // still failing well short of the outer per-test timeout.
    let (early, early_tokens) =
        wait_for_totals_tokens_above(&captured_buf, 0, Duration::from_secs(20));
    assert!(
        !step_has_ended(&events_path, "prime.fixer"),
        "the agent should still be running the moment the Totals row first counts it:\n{early}"
    );

    let (later, later_tokens) =
        wait_for_totals_tokens_above(&captured_buf, early_tokens, Duration::from_secs(20));
    assert!(
        !step_has_ended(&events_path, "prime.fixer"),
        "the agent should still be running when the Totals row grows further: {early_tokens} then {later_tokens}:\n{later}"
    );

    wait_for_pattern(&captured_buf, "Ended".as_bytes(), Duration::from_secs(30));
    send_bytes(&mut master, b"q");
    let status = wait_with_timeout(child, Duration::from_secs(30));
    assert!(status.success(), "osi should exit 0, got {status:?}");
    std::thread::sleep(Duration::from_millis(200));
    assert_no_leftover_process(work.path());
}

/// Issue #715: a count of 1,000 or more never shows a thousands
/// separator, on any screen -- three scripted prompts total 1,234,
/// 35,000,000 and 1,200,000,000 tokens between sent and received, so
/// the Tape, Signal, Flow and Store all draw at least one figure deep
/// in `kt`/`Mt`/`Gt` territory.
#[test]
fn large_token_figures_never_show_thousands_separators_on_any_screen() {
    if !e2e_enabled() {
        eprintln!("skipping: OSI_E2E_COF not set or cof not on PATH");
        return;
    }
    let home = TestHome::new();
    let work = tempfile::tempdir().unwrap();
    let out_dir = tempfile::tempdir().unwrap();
    let replies = write_doc(
        work.path(),
        "replies.yaml",
        "prime.small:\n  - text: \"ok\"\n    tokens_sent: 234\n    tokens_received: 1000\nprime.million:\n  - text: \"ok\"\n    tokens_sent: 5000000\n    tokens_received: 30000000\nprime.billion:\n  - text: \"ok\"\n    tokens_sent: 200000000\n    tokens_received: 1000000000\n",
    );
    let doc = write_doc(
        work.path(),
        "do.yml",
        "adapter: scripted\nmodel: scripted-model\neffects:\n  - name: small\n    type: prompt\n    template: \"hi\"\n  - name: million\n    type: prompt\n    template: \"hi\"\n  - name: billion\n    type: prompt\n    template: \"hi\"\n",
    );
    let config = write_doc(work.path(), "config.json", &scripted_config(&replies));

    let (master, slave_path) = open_pty();
    let mut master = master;
    let captured_buf = drain_continuously(master.try_clone().expect("dup the pty master"));
    let child = spawn_osi_on_pty(
        &home,
        &slave_path,
        &[
            doc.as_os_str(),
            config.as_os_str(),
            OsStr::new("--out-dir"),
            out_dir.path().as_os_str(),
        ],
    );
    wait_for_pattern(&captured_buf, b"\x1b[?1049h", Duration::from_secs(20));
    wait_for_pattern(&captured_buf, "Ended".as_bytes(), Duration::from_secs(20));
    std::thread::sleep(SIGNAL_DELAY);

    let tape = wait_for_screen_text(&captured_buf, "TAPE", Duration::from_secs(10));
    assert_no_thousands_separator(&tape, "Tape");

    send_bytes(&mut master, b"1");
    let signal = wait_for_screen_text(&captured_buf, "SIGNAL", Duration::from_secs(10));
    assert_no_thousands_separator(&signal, "Signal");

    send_bytes(&mut master, b"2");
    let flow = wait_for_screen_text(&captured_buf, "FLOW", Duration::from_secs(10));
    assert_no_thousands_separator(&flow, "Flow");

    send_bytes(&mut master, b"3");
    let store = wait_for_screen_text(&captured_buf, "STORE", Duration::from_secs(10));
    assert_no_thousands_separator(&store, "Store");

    send_bytes(&mut master, b"q");
    let status = wait_with_timeout(child, Duration::from_secs(30));
    assert!(status.success(), "osi should exit 0, got {status:?}");
    std::thread::sleep(Duration::from_millis(200));
    assert_no_leftover_process(work.path());
}

/// Issue #741: while a `shell` step is still running, its own Tape
/// detail pane shows `meta.live`'s bounded stdout tail as a
/// `── Output (live) ───` section -- read off the replayed screen
/// (`support::screen_grid`), never the bytes drawn since a key, the
/// same rule every other PTY test here follows.
#[test]
fn a_running_shell_steps_detail_pane_shows_its_live_output() {
    if !e2e_enabled() {
        eprintln!("skipping: OSI_E2E_COF not set or cof not on PATH");
        return;
    }
    let home = TestHome::new();
    let work = tempfile::tempdir().unwrap();
    let out_dir = tempfile::tempdir().unwrap();
    // Prints "tick-1" (built with arithmetic expansion, never that
    // literal text in the command line itself -- the Tape's own
    // Command field would otherwise satisfy a plain `contains("tick-
    // 1")` from the argv text alone, before the subprocess has ever
    // run), pauses long enough for the test to observe it mid-run,
    // then prints "tick-2" and exits -- the pause is what keeps this
    // step `Running` (not already `Ended`) while the assertion below
    // runs.
    // A trivial second step follows `work` so the run's own
    // default end-of-run selection (the last plan row -- the same
    // rule `after_a_run_ends_down_and_enter_browse_a_row_and_
    // bracket_steps_to_the_next` relies on) lands on it, never on
    // `work` itself; one ↑ then reaches `work`'s own detail pane
    // instead of the run-level summary a selection matching the
    // last-reached row always shows.
    let doc = write_doc(
        work.path(),
        "do.yml",
        "effects:\n  - name: work\n    type: tool\n    provider: shell\n    params:\n      command: bash\n      args: [\"-c\", \"echo tick-$((1)); sleep 6; echo tick-$((2))\"]\n      allowed_commands: [\"bash\"]\n  - name: after\n    type: tool\n    provider: uuid\n",
    );
    let config = write_doc(work.path(), "config.json", SCRIPTED_CONFIG);

    let (master, slave_path) = open_pty();
    let mut master = master;
    let captured_buf = drain_continuously(master.try_clone().expect("dup the pty master"));

    let doc_arg = doc.as_os_str();
    let config_arg = config.as_os_str();
    let out_dir_arg = out_dir.path().as_os_str();
    let child = spawn_osi_on_pty(
        &home,
        &slave_path,
        &[doc_arg, config_arg, OsStr::new("--out-dir"), out_dir_arg],
    );

    wait_for_pattern(&captured_buf, b"\x1b[?1049h", Duration::from_secs(20));
    let screen = wait_for_screen_texts(
        &captured_buf,
        &["── Output (live) ", "tick-1"],
        Duration::from_secs(20),
    );
    assert!(
        screen.contains("── Output (live) "),
        "expected a live Output section while the step still runs; screen:\n{screen}"
    );
    assert!(screen.contains("tick-1"), "screen:\n{screen}");
    assert!(!screen.contains("tick-2"), "screen:\n{screen}");

    wait_for_screen_text(&captured_buf, "Ended", Duration::from_secs(20));
    std::thread::sleep(SIGNAL_DELAY);
    send_bytes(&mut master, b"\x1b[A");
    let screen = wait_for_screen_texts(
        &captured_buf,
        &["work · Selected", "── Output ", "tick-1", "tick-2"],
        Duration::from_secs(10),
    );
    assert!(
        !screen.contains("Output (live)"),
        "expected the live section gone once the step finished; screen:\n{screen}"
    );
    assert!(screen.contains("── Output "), "screen:\n{screen}");
    assert!(
        screen.contains("tick-1") && screen.contains("tick-2"),
        "screen:\n{screen}"
    );

    send_bytes(&mut master, b"q");
    let status = wait_with_timeout(child, Duration::from_secs(30));
    assert!(status.success(), "osi should exit 0, got {status:?}");
    std::thread::sleep(Duration::from_millis(200));
    assert_no_leftover_process(work.path());
}

/// A comma with a digit on both sides is a thousands separator in
/// every token figure this screen ever draws -- nothing else in the
/// chrome puts a digit directly against a comma, and no axis label
/// ever carries one either (`format_shared_axis_label` only ever
/// prints a plain count or a `k`-scaled one, never a comma).
fn assert_no_thousands_separator(screen: &str, screen_name: &str) {
    let chars: Vec<char> = screen.chars().collect();
    for (i, &c) in chars.iter().enumerate() {
        if c != ',' || i == 0 || i + 1 >= chars.len() {
            continue;
        }
        assert!(
            !(chars[i - 1].is_ascii_digit() && chars[i + 1].is_ascii_digit()),
            "expected no thousands-separated token figure on the {screen_name} screen; screen:\n{screen}"
        );
    }
}

/// Issue #737's own document: the Now area's own tree over a real
/// live run with a loop inside a loop, each wide enough to run more
/// than one pass at once, plus a plain step beside them -- no row
/// marked running sits above the Now band, two distinct `files`
/// loops each read their own `2 of 2 Slots Busy`, their own labels
/// stay distinct, and their own queued count drops from three to one
/// as the first wave of passes finishes.
#[test]
fn nested_loops_now_area_is_a_tree_with_no_running_row_above_the_band() {
    if !e2e_enabled() {
        eprintln!("skipping: OSI_E2E_COF not set or cof not on PATH");
        return;
    }
    let home = TestHome::new();
    let work = tempfile::tempdir().unwrap();
    let out_dir = tempfile::tempdir().unwrap();
    let doc = write_doc(
        work.path(),
        "do.yml",
        "interface:\n  inputs:\n    groups: {type: array, default: [\"a\", \"b\"]}\n    files: {type: array, default: [1, 2, 3, 4, 5]}\neffects:\n  - name: setup\n    type: tool\n    provider: shell\n    params: {command: sleep, args: [\"1\"], allowed_commands: [\"sleep\"]}\n  - name: work\n    type: dynamic\n    flow: tree\n    effects:\n      - name: groups\n        type: loop\n        flow: tree\n        max_concurrency: 2\n        each: {in: input.groups, as: g}\n        body:\n          - name: files\n            type: loop\n            flow: tree\n            max_concurrency: 2\n            each: {in: input.files, as: f}\n            body:\n              - name: build\n                type: dynamic\n                effects:\n                  - name: compile\n                    type: tool\n                    provider: shell\n                    params: {command: sleep, args: [\"4\"], allowed_commands: [\"sleep\"]}\n                  - name: check\n                    type: tool\n                    provider: shell\n                    params: {command: sleep, args: [\"2\"], allowed_commands: [\"sleep\"]}\n      - name: watcher\n        type: tool\n        provider: shell\n        params: {command: sleep, args: [\"40\"], allowed_commands: [\"sleep\"]}\n  - name: done\n    type: tool\n    provider: shell\n    params: {command: echo, args: [\"done\"], allowed_commands: [\"echo\"]}\n",
    );
    let config = write_doc(work.path(), "config.json", SCRIPTED_CONFIG);

    let (master, slave_path) = open_pty();
    let mut master = master;
    let captured_buf = drain_continuously(master.try_clone().expect("dup the pty master"));
    let child = spawn_osi_on_pty(
        &home,
        &slave_path,
        &[
            doc.as_os_str(),
            config.as_os_str(),
            OsStr::new("--out-dir"),
            out_dir.path().as_os_str(),
        ],
    );

    wait_for_pattern(&captured_buf, b"\x1b[?1049h", Duration::from_secs(20));
    wait_for_step_start(
        &out_dir.path().join("events.jsonl"),
        "prime.work.groups.iter_0.files.iter_0.build.compile",
        Duration::from_secs(20),
    );
    resize_pty(&slave_path, 187, 56);
    std::thread::sleep(SIGNAL_DELAY);

    let early = wait_for_screen_text(&captured_buf, "Passes Queued", Duration::from_secs(10));
    assert_now_area_has_no_running_row_above_the_band(&early);
    let busy_lines: Vec<&str> = early.lines().filter(|l| l.contains("Slots Busy")).collect();
    assert!(
        busy_lines.len() >= 3,
        "expected the groups loop and both files loops each to read their own Slots Busy; got:\n{early}"
    );
    for want in ["iter_0", "iter_1"] {
        assert!(
            busy_lines
                .iter()
                .any(|l| l.contains(want) && l.contains("files") && l.contains("2 of 2")),
            "expected a '{want} › files' loop row reading '2 of 2'; got:\n{early}"
        );
    }
    assert!(
        busy_lines
            .iter()
            .filter(|l| l.contains("files"))
            .any(|l| l.contains("3 Passes Queued")),
        "expected a files loop to read 3 Passes Queued before its first wave finishes; got:\n{early}"
    );
    assert_tree_rows_are_distinct(&early);

    // Once the second wave (`iter_2`) of *both* files loops has
    // started -- not just one of them, so a laggard loop can never
    // make this flake -- each still-running files loop reads one
    // pass left queued, never three.
    wait_for_step_start(
        &out_dir.path().join("events.jsonl"),
        "prime.work.groups.iter_0.files.iter_2.build.compile",
        Duration::from_secs(15),
    );
    wait_for_step_start(
        &out_dir.path().join("events.jsonl"),
        "prime.work.groups.iter_1.files.iter_2.build.compile",
        Duration::from_secs(15),
    );
    std::thread::sleep(SIGNAL_DELAY);
    let later = wait_for_screen_text(&captured_buf, "1 Pass Queued", Duration::from_secs(10));
    assert_now_area_has_no_running_row_above_the_band(&later);
    let later_busy_lines: Vec<&str> = later.lines().filter(|l| l.contains("Slots Busy")).collect();
    assert!(
        later_busy_lines
            .iter()
            .filter(|l| l.contains("files"))
            .all(|l| !l.contains("3 Passes Queued") && !l.contains("2 Passes Queued")),
        "expected every files loop to read at most one pass queued once both second waves have started; got:\n{later}"
    );
    assert!(
        later_busy_lines
            .iter()
            .filter(|l| l.contains("files"))
            .any(|l| l.contains("1 Pass Queued")),
        "expected a files loop to read 1 Pass Queued; got:\n{later}"
    );
    assert_tree_rows_are_distinct(&later);

    // The document's own `watcher` (a 40s sleep, well past every
    // loop pass above) is what the run's own end actually waits on.
    wait_for_pattern(&captured_buf, b"Ended", Duration::from_secs(60));
    send_bytes(&mut master, b"q");
    let status = wait_with_timeout(child, Duration::from_secs(30));
    assert!(status.success(), "osi should exit 0, got {status:?}");
    std::thread::sleep(Duration::from_millis(200));
    assert_no_leftover_process(work.path());
}

/// Issue #739: a finished prompt whose reply is JSON reads a short
/// summary on the Tape row, never raw JSON -- an object with a
/// `summary` field, an object of lists (its own first keys), an
/// array of strings (its own count, then the first item's own first
/// words), a plain-text reply that merely holds JSON as a string
/// (parsed and summarised the same as if it had arrived typed), and
/// ordinary plain text (kept to today's first-words rule, unaffected).
#[test]
fn json_replies_read_as_short_summaries_not_raw_json() {
    if !e2e_enabled() {
        eprintln!("skipping: OSI_E2E_COF not set or cof not on PATH");
        return;
    }
    let home = TestHome::new();
    let work = tempfile::tempdir().unwrap();
    let out_dir = tempfile::tempdir().unwrap();
    let replies = write_doc(
        work.path(),
        "replies.yaml",
        r#"prime.plan:
  - {text: '{"summary": "Parser fixed."}', tokens_sent: 120, tokens_received: 30}
prime.edits:
  - {text: '{"edits": [1, 2], "files": [1, 2, 3]}', tokens_sent: 150, tokens_received: 40}
prime.items:
  - {text: '["first item text", "second"]', tokens_sent: 90, tokens_received: 12}
prime.stringjson:
  - {text: '{"summary": "Parsed ok."}', tokens_sent: 70, tokens_received: 10}
prime.plain:
  - {text: "Hello there. More words follow.", tokens_sent: 20, tokens_received: 3}
"#,
    );
    let doc = write_doc(
        work.path(),
        "do.yml",
        r#"adapter: scripted
model: scripted-model
effects:
  - name: plan
    type: prompt
    prompt_type: json
    template: "plan"
    schema: {type: object}
  - name: edits
    type: prompt
    prompt_type: json
    template: "edits"
    schema: {type: object}
  - name: items
    type: prompt
    prompt_type: json
    template: "items"
    schema: {type: array}
  - name: stringjson
    type: prompt
    template: "stringjson"
  - name: plain
    type: prompt
    template: "plain"
  - name: slow
    type: tool
    provider: shell
    params:
      command: tail
      args: ["-f", "/dev/null"]
      allowed_commands: ["tail"]
"#,
    );
    let config = write_doc(work.path(), "config.json", &scripted_config(&replies));

    let (master, slave_path) = open_pty();
    let mut master = master;
    let captured_buf = drain_continuously(master.try_clone().expect("dup the pty master"));

    let doc_arg = doc.as_os_str();
    let config_arg = config.as_os_str();
    let out_dir_arg = out_dir.path().as_os_str();
    let child = spawn_osi_on_pty(
        &home,
        &slave_path,
        &[doc_arg, config_arg, OsStr::new("--out-dir"), out_dir_arg],
    );

    wait_for_pattern(&captured_buf, b"\x1b[?1049h", Duration::from_secs(20));
    wait_for_step_start(
        &out_dir.path().join("events.jsonl"),
        "prime.slow",
        Duration::from_secs(20),
    );
    std::thread::sleep(SIGNAL_DELAY);

    let whole = captured_buf.lock().unwrap().clone();
    let screen = support::screen_grid(complete_frames(&whole), 200, 60).join("\n");

    let row_text = |name: &str| -> String {
        screen
            .lines()
            .find(|l| l.contains(&format!("✓ {name}")))
            .map(|l| l.trim_end().to_string())
            .unwrap_or_default()
    };

    let rows = [
        ("plan", row_text("plan")),
        ("edits", row_text("edits")),
        ("items", row_text("items")),
        ("stringjson", row_text("stringjson")),
        ("plain", row_text("plain")),
    ];
    for (name, row) in &rows {
        assert!(
            !row.is_empty(),
            "expected a finished row for {name}; screen:\n{screen}"
        );
        assert!(
            !row.contains("{\"") && !row.contains("[\""),
            "expected {name}'s own row to read a summary, never raw JSON; row: {row:?}"
        );
    }
    let row = |name: &str| rows.iter().find(|(n, _)| *n == name).unwrap().1.as_str();

    assert!(
        row("plan").contains("Parser fixed."),
        "expected plan's own summary field to lead; row: {:?}",
        row("plan")
    );
    // The composite "first keys" result is never cut itself, only
    // by the row's own real column downstream (DESIGN.md) -- at this
    // width that leaves `edits`' own first key, `files`' second one
    // cut away, same as any other reply long enough to hit the same
    // column.
    assert!(
        row("edits").contains("edits 2 item"),
        "expected edits' own first key; row: {:?}",
        row("edits")
    );
    assert!(
        row("items").contains("2 items") && row("items").contains("first"),
        "expected items' own count and first item's own words; row: {:?}",
        row("items")
    );
    assert!(
        row("stringjson").contains("Parsed ok."),
        "expected a plain-text reply holding JSON to be parsed and summarised; row: {:?}",
        row("stringjson")
    );
    assert!(
        row("plain").contains("Hello there."),
        "expected plain text to keep its own first-words rule; row: {:?}",
        row("plain")
    );

    send_bytes(&mut master, b"q");
    // Confirming a live-run cancel with `y` only works once the
    // confirm dialog is actually on screen -- a fixed delay here
    // raced it on a loaded machine (osi dropped the `y`, never
    // quit, and this hit its own exit wait's hard cap).
    wait_for_screen_text(&captured_buf, "cancel the run", Duration::from_secs(10));
    send_bytes(&mut master, b"y");
    // A live-run cancel kills the step's own subprocess before
    // osi can exit -- more headroom than a plain quit needs.
    let status = wait_with_timeout(child, Duration::from_secs(60));
    assert_eq!(
        status.code(),
        Some(130),
        "osi should exit 130 (cancelled), got {status:?}"
    );

    assert_no_leftover_process(work.path());
}

/// No two running *loops* in the Now area's own tree (between the
/// `━━ Now` band and the first row ahead) read the same line -- the
/// list pane's own half only, the same cut
/// [`assert_now_area_has_no_running_row_above_the_band`] already
/// makes. A running *leaf*'s own relative label may legitimately
/// coincide across two different loops (`iter_0 › build › compile`
/// under both `iter_0 › files` and `iter_1 › files`, the same way
/// two files in two different folders can share a name), so only a
/// loop's own line -- `⟳` -- is ever checked here.
fn assert_tree_rows_are_distinct(screen: &str) {
    let lines: Vec<&str> = screen.lines().collect();
    let now_row = lines
        .iter()
        .position(|l| l.contains("━━ Now"))
        .unwrap_or_else(|| panic!("expected a Now band on screen; got:\n{screen}"));
    let tree: Vec<&str> = lines[now_row + 1..]
        .iter()
        .map(|l| l.split("││").next().unwrap_or(l))
        .take_while(|l| l.contains('●') || l.contains('⟳'))
        .filter(|l| l.contains('⟳'))
        .collect();
    let mut seen = std::collections::HashSet::new();
    for line in &tree {
        assert!(
            seen.insert(*line),
            "two running loops read the same line {line:?}; got:\n{screen}"
        );
    }
}

/// No row marked running (`●`) sits above the `━━ Now` band -- every
/// running row, loop or leaf, is the Now area's own tree below it.
/// Only the Tape's own list pane counts: the header's and the
/// detail pane's own `● Running` status words are not Tape rows at
/// all, so every line is cut at the list pane's own right edge (the
/// first `││`, the border between it and the detail pane) first.
fn assert_now_area_has_no_running_row_above_the_band(screen: &str) {
    let lines: Vec<&str> = screen.lines().collect();
    let list_start = lines
        .iter()
        .position(|l| l.contains("╭─ Tape"))
        .unwrap_or_else(|| panic!("expected the Tape's own pane on screen; got:\n{screen}"));
    let now_row = lines
        .iter()
        .position(|l| l.contains("━━ Now"))
        .unwrap_or_else(|| panic!("expected a Now band on screen; got:\n{screen}"));
    let above: Vec<&str> = lines[list_start + 1..now_row]
        .iter()
        .map(|l| l.split("││").next().unwrap_or(l))
        .filter(|l| l.contains('●'))
        .collect();
    assert!(
        above.is_empty(),
        "expected no running row above the Now band; got:\n{above:?}\nscreen:\n{screen}"
    );
}

/// Asserts that, from `bytes[0]` on, every byte lies inside one of the
/// synchronized-update sequences (`CSI ? 2026 h`/`l`) or strictly
/// between a matching pair -- nothing osi writes through its backend
/// after the alternate screen is entered ever lands outside a frame
/// (issue #881) -- except for exactly one stretch trailing the very
/// last frame, required to be the show-cursor sequence and nothing
/// else: dropping `FullScreenTerminal` shows the cursor again and
/// hands that write to the terminal on its own, never wrapped in a
/// frame of its own. Panics with the offending stretch of bytes and
/// where it fell otherwise, or if that trailing sequence is missing
/// or isn't exactly the show-cursor one.
#[track_caller]
fn assert_every_byte_is_part_of_a_complete_synchronized_frame(bytes: &[u8]) {
    const BEGIN: &[u8] = b"\x1b[?2026h";
    const END: &[u8] = b"\x1b[?2026l";
    const SHOW_CURSOR: &[u8] = b"\x1b[?25h";
    let mut i = 0usize;
    let mut frames = 0usize;
    loop {
        if i >= bytes.len() {
            panic!(
                "expected the show-cursor sequence to trail the last frame; found nothing \
                 after it"
            );
        }
        let begin_at = bytes[i..]
            .windows(BEGIN.len())
            .position(|w| w == BEGIN)
            .map(|p| i + p);
        let Some(begin_at) = begin_at else {
            assert_eq!(
                &bytes[i..],
                SHOW_CURSOR,
                "expected nothing but the show-cursor sequence after the last frame; found \
                 {} byte(s): {:?}",
                bytes[i..].len(),
                String::from_utf8_lossy(&bytes[i..])
            );
            break;
        };
        assert_eq!(
            begin_at,
            i,
            "found {} byte(s) outside any synchronized-update frame, right before the next \
             one began: {:?}",
            begin_at - i,
            String::from_utf8_lossy(&bytes[i..begin_at])
        );
        let after_begin = begin_at + BEGIN.len();
        let end_at = bytes[after_begin..]
            .windows(END.len())
            .position(|w| w == END)
            .map(|p| after_begin + p)
            .unwrap_or_else(|| {
                panic!("a synchronized-update begin sequence at byte {begin_at} has no matching end sequence")
            });
        i = end_at + END.len();
        frames += 1;
    }
    assert!(
        frames > 0,
        "expected at least one synchronized-update frame in the capture"
    );
}

/// Issue #881's own PTY acceptance item: on a real pseudo-terminal,
/// every byte osi writes once the alternate screen is up lies between
/// a synchronized-update begin and end sequence -- never split across
/// more than one `write`, and never any cell content drawn outside
/// either one.
#[test]
fn every_byte_after_the_alternate_screen_lies_inside_a_synchronized_frame() {
    if !e2e_enabled() {
        eprintln!("skipping: OSI_E2E_COF not set or cof not on PATH");
        return;
    }
    let home = TestHome::new();
    let work = tempfile::tempdir().unwrap();
    let out_dir = tempfile::tempdir().unwrap();
    let doc = write_doc(
        work.path(),
        "do.yml",
        "effects:\n  - name: slow\n    type: tool\n    provider: shell\n    params:\n      command: sleep\n      args: [\"2\"]\n      allowed_commands: [\"sleep\"]\n",
    );
    let config = write_doc(work.path(), "config.json", SCRIPTED_CONFIG);

    let (master, slave_path) = open_pty();
    let mut master = master;
    let captured_buf = drain_continuously(master.try_clone().expect("dup the pty master"));

    let doc_arg = doc.as_os_str();
    let config_arg = config.as_os_str();
    let out_dir_arg = out_dir.path().as_os_str();
    let child = spawn_osi_on_pty(
        &home,
        &slave_path,
        &[doc_arg, config_arg, OsStr::new("--out-dir"), out_dir_arg],
    );

    wait_for_pattern(&captured_buf, b"\x1b[?1049h", Duration::from_secs(20));
    // `REDRAW_INTERVAL` forces a redraw at least once a second even
    // with nothing else changing, so this alone gives several frames
    // while the run is still live, on top of whatever the header's
    // own elapsed time and the run actually finishing draw.
    std::thread::sleep(Duration::from_millis(1500));
    wait_for_screen_text(&captured_buf, "Ended", Duration::from_secs(20));
    send_bytes(&mut master, b"q");
    let status = wait_with_timeout(child, Duration::from_secs(45));
    assert!(status.success(), "osi should exit 0, got {status:?}");

    // The exit sequence itself, not a fixed delay, is what bounds
    // this wait: osi's own process can exit before everything it
    // wrote has actually drained through the pty into this capture.
    wait_for_pattern(&captured_buf, b"\x1b[?1049l", Duration::from_secs(10));
    let captured = captured_buf.lock().unwrap().clone();
    let alt_screen_enter = captured
        .windows(8)
        .position(|w| w == b"\x1b[?1049h")
        .expect("alternate screen entry sequence");
    // The alternate-screen *exit* sequence, written straight to
    // stdout by `TerminalGuard`'s own restore once the TUI loop has
    // already ended, and the plain exit summary printed right after
    // it: neither one goes through the backend this checks, and
    // nothing requires them to -- only what osi draws while the
    // alternate screen is up is ever wrapped in a synchronized-update
    // frame at all.
    let alt_screen_leave = captured[alt_screen_enter + 8..]
        .windows(8)
        .position(|w| w == b"\x1b[?1049l")
        .map(|p| alt_screen_enter + 8 + p)
        .expect("alternate screen exit sequence");
    assert_every_byte_is_part_of_a_complete_synchronized_frame(
        &captured[alt_screen_enter + 8..alt_screen_leave],
    );

    assert_no_leftover_process(work.path());
}

/// Issue #883: a key written into the terminal before osi starts
/// sits in the line discipline's own input queue, still in canonical
/// mode (nothing has put the tty into raw mode yet). Without a flush
/// of that queue right after raw mode begins, osi's own first read of
/// stdin returns it one key late: `2` typed ahead of time only takes
/// effect once a *later*, real key arrives, acting as whichever
/// screen `2` opens rather than whatever that later key itself does.
#[test]
fn a_key_typed_before_osi_starts_has_no_effect_even_after_a_later_key() {
    if !e2e_enabled() {
        eprintln!("skipping: OSI_E2E_COF not set or cof not on PATH");
        return;
    }
    let home = TestHome::new();
    let work = tempfile::tempdir().unwrap();
    let out_dir = tempfile::tempdir().unwrap();
    let doc = write_doc(
        work.path(),
        "do.yml",
        "effects:\n  - name: hello\n    type: tool\n    provider: shell\n    params:\n      command: echo\n      args: [\"hi\"]\n",
    );
    let config = write_doc(work.path(), "config.json", SCRIPTED_CONFIG);

    let (master, slave_path) = open_pty();
    let mut master = master;
    let captured_buf = drain_continuously(master.try_clone().expect("dup the pty master"));

    // Written to the pty's master side before osi is even spawned --
    // exactly what a key typed in the instant between launching osi
    // and its first frame would deliver. `2` would open the Flow
    // screen if osi ever acted on it.
    send_bytes(&mut master, b"2");

    let doc_arg = doc.as_os_str();
    let config_arg = config.as_os_str();
    let out_dir_arg = out_dir.path().as_os_str();
    let child = spawn_osi_on_pty(
        &home,
        &slave_path,
        &[doc_arg, config_arg, OsStr::new("--out-dir"), out_dir_arg],
    );

    wait_for_pattern(&captured_buf, b"\x1b[?1049h", Duration::from_secs(20));
    wait_for_screen_text(&captured_buf, "Tape \u{b7}", Duration::from_secs(20));

    // A later key that changes nothing lasting on screen: `p` toggles
    // previews on, a second `p` toggles them back off. If the early
    // `2` was never discarded, osi's first read of stdin after raw
    // mode began would return it right here, switching to the Flow
    // screen instead of toggling anything.
    send_bytes(&mut master, b"p");
    send_bytes(&mut master, b"p");
    // `?` opens the Help overlay, titled with whichever screen is
    // actually open -- `Help \u{b7} Flow` rather than `Help \u{b7}
    // Tape` is exactly what the early `2` acted on late would show,
    // so waiting for the Tape's own title (never a fixed delay) is
    // what actually proves both `p`s were read, not merely that no
    // screen change happened to land before an arbitrary sleep ran
    // out.
    send_bytes(&mut master, b"?");
    let screen = wait_for_screen_text(&captured_buf, "Help \u{b7} Tape", Duration::from_secs(10));
    assert!(
        !screen.contains("Flow \u{b7}") && !screen.contains("Help \u{b7} Flow"),
        "a key typed before osi started should never be acted on later; screen:\n{screen}"
    );
    send_bytes(&mut master, b"?");
    wait_for_screen_text(&captured_buf, "Tape \u{b7}", Duration::from_secs(10));

    // Waited for before quitting, the same way the other short-run
    // tests do: `q` while the run is still going opens a confirm-
    // cancel dialog this test never answers, hanging all the way to
    // its own exit wait's hard timeout instead of exiting cleanly.
    wait_for_screen_text(&captured_buf, "Ended", Duration::from_secs(20));
    send_bytes(&mut master, b"q");
    let status = wait_with_timeout(child, Duration::from_secs(45));
    assert!(status.success(), "osi should exit 0, got {status:?}");

    assert_no_leftover_process(work.path());
}

/// Issue #883, on the `osi watch` path: the terminal's own input
/// queue is flushed when osi takes the terminal over there too, so a
/// key typed before osi started is dropped attaching to a run as it
/// is starting one.
#[test]
fn a_key_typed_before_osi_watch_starts_has_no_effect_even_after_a_later_key() {
    if !e2e_enabled() {
        eprintln!("skipping: OSI_E2E_COF not set or cof not on PATH");
        return;
    }
    let home = TestHome::new();
    let work = tempfile::tempdir().unwrap();
    let run_dir = tempfile::tempdir().unwrap();
    let doc = write_doc(
        work.path(),
        "do.yml",
        "effects:\n  - name: hello\n    type: tool\n    provider: shell\n    params:\n      command: echo\n      args: [\"hi\"]\n",
    );
    let config = write_doc(work.path(), "config.json", SCRIPTED_CONFIG);

    let mut cof = Command::new("cof");
    cof.arg("run")
        .arg(&doc)
        .arg("--config")
        .arg(&config)
        .arg("--quiet")
        .arg("--live-state")
        .arg(run_dir.path().join("state.live.json"))
        .arg("--out")
        .arg(run_dir.path().join("state.json"))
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
        cof.env_remove(key);
    }
    let cof_status = wait_with_timeout(cof.spawn().expect("spawn cof"), Duration::from_secs(30));
    assert!(cof_status.success());

    let (master, slave_path) = open_pty();
    let mut master = master;
    let captured_buf = drain_continuously(master.try_clone().expect("dup the pty master"));

    // Same timing `a_key_typed_before_osi_starts_has_no_effect_even_
    // after_a_later_key` exercises for a plain run, written before
    // `osi watch` is even spawned.
    send_bytes(&mut master, b"2");

    let run_dir_arg = run_dir.path().as_os_str();
    let child = spawn_osi_on_pty(&home, &slave_path, &[OsStr::new("watch"), run_dir_arg]);

    wait_for_pattern(&captured_buf, b"\x1b[?1049h", Duration::from_secs(20));
    wait_for_screen_text(&captured_buf, "Tape \u{b7}", Duration::from_secs(20));

    send_bytes(&mut master, b"p");
    send_bytes(&mut master, b"p");
    send_bytes(&mut master, b"?");
    let screen = wait_for_screen_text(&captured_buf, "Help \u{b7} Tape", Duration::from_secs(10));
    assert!(
        !screen.contains("Flow \u{b7}") && !screen.contains("Help \u{b7} Flow"),
        "a key typed before osi watch started should never be acted on later; screen:\n{screen}"
    );

    // `q` under `osi watch` detaches at once, no confirm needed.
    send_bytes(&mut master, b"\x1b");
    wait_for_screen_text(&captured_buf, "Tape \u{b7}", Duration::from_secs(10));
    send_bytes(&mut master, b"q");
    let status = wait_with_timeout(child, Duration::from_secs(45));
    assert!(status.success(), "osi watch should exit 0, got {status:?}");

    assert_no_leftover_process(work.path());
}
