//! A PTY test for issue #734: on a run whose own `run_start` was an
//! hour ago, `osi watch`'s own single-run Signal still follows Now
//! (the sweep stays on screen, and its marks move with real time),
//! and reads its second marks in the shared elapsed format
//! (`1h00m..s`), never a raw second count. The run itself is
//! synthetic -- a fake engine process standing in for `cof`, and
//! hand-written `events.jsonl`/`state.live.json` -- so the hour
//! doesn't have to actually pass; only the few seconds between the
//! test's own two screen reads do.

mod support;

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use support::{
    TestHome, assert_no_leftover_process, drain_continuously, open_pty, screen_grid, send_bytes,
    spawn_osi_on_pty, wait_for_screen, wait_for_screen_text, wait_with_timeout,
};

/// A fake engine standing in for `cof`, named `cof` itself so a
/// `ps`-based liveness check elsewhere in this epic's own tests
/// would see it as one too -- bounded the way issue #661 requires
/// of every fake: it ends the moment it's reparented (this test
/// process going away) or after 60s either way, never an unbounded
/// `while True: sleep` loop.
const FAKE_COF_SCRIPT: &str = r#"#!/usr/bin/env python3
import os, time
parent = os.getppid()
end = time.time() + 60
while time.time() < end and os.getppid() == parent:
    time.sleep(0.2)
"#;

/// Writes [`FAKE_COF_SCRIPT`] to `bin_dir/cof`, executable. A short-
/// lived child process writes it, so this test process never holds
/// it open for writing (the same ETXTBSY concern `e2e_tui_pty.rs`'s
/// own `write_engine_double` documents).
fn write_fake_cof(bin_dir: &Path) -> PathBuf {
    let path = bin_dir.join("cof");
    let mut writer = Command::new("/bin/sh")
        .arg("-c")
        .arg("cat > \"$1\" && chmod 755 \"$1\"")
        .arg("sh")
        .arg(&path)
        .stdin(Stdio::piped())
        .spawn()
        .expect("start the fake cof's writer");
    std::io::Write::write_all(
        &mut writer.stdin.take().unwrap(),
        FAKE_COF_SCRIPT.as_bytes(),
    )
    .expect("write the fake cof");
    assert!(
        writer.wait().unwrap().success(),
        "writing the fake cof failed"
    );
    path
}

fn rfc3339(t: chrono::DateTime<chrono::Utc>) -> String {
    t.format("%Y-%m-%dT%H:%M:%S.%3fZ").to_string()
}

/// The marks row itself -- the one line carrying `Now HH:MM:SS` --
/// never the header, which shows its own, separately formatted
/// elapsed time too and would make a comparison against the whole
/// screen pass even with a frozen trace underneath it.
fn now_marks_row(screen: &str) -> Option<&str> {
    screen.lines().find(|line| {
        let Some(idx) = line.find("Now ") else {
            return false;
        };
        let clock: Vec<char> = line[idx + 4..].chars().take(8).collect();
        clock.len() == 8
            && clock[0].is_ascii_digit()
            && clock[1].is_ascii_digit()
            && clock[2] == ':'
            && clock[3].is_ascii_digit()
            && clock[4].is_ascii_digit()
            && clock[5] == ':'
            && clock[6].is_ascii_digit()
            && clock[7].is_ascii_digit()
    })
}

#[test]
fn osi_watch_signal_follows_now_an_hour_into_a_run() {
    let home = TestHome::new();
    let run_dir = tempfile::tempdir().unwrap();
    let bin_dir = tempfile::tempdir().unwrap();
    let fake_cof = write_fake_cof(bin_dir.path());
    let mut fake = Command::new(&fake_cof)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn the fake cof");
    let fake_pid = fake.id();

    let now = chrono::Utc::now();
    let run_start = now - chrono::Duration::seconds(3600);
    let ask_start = run_start + chrono::Duration::seconds(1);
    let ask_done = now - chrono::Duration::seconds(6);

    let events = format!(
        concat!(
            "{{\"v\":1,\"seq\":0,\"ts\":\"{run_start}\",\"ev\":\"run_start\",\"run_id\":\"r1\",",
            "\"orchestration\":\"pipelines/nightly-report.yml\",\"config\":null,",
            "\"engine\":\"cof 0.1.0\",\"pid\":{fake_pid}}}\n",
            "{{\"v\":1,\"seq\":1,\"ts\":\"{ask_start}\",\"ev\":\"start\",\"id\":1,\"path\":\"prime.ask\"}}\n",
            "{{\"v\":1,\"seq\":2,\"ts\":\"{ask_done}\",\"ev\":\"end\",\"id\":1,\"path\":\"prime.ask\",\"ok\":true,\"ms\":1}}\n",
            "{{\"v\":1,\"seq\":3,\"ts\":\"{ask_done}\",\"ev\":\"start\",\"id\":2,\"path\":\"prime.wait\"}}\n",
        ),
        run_start = rfc3339(run_start),
        ask_start = rfc3339(ask_start),
        ask_done = rfc3339(ask_done),
        fake_pid = fake_pid,
    );
    std::fs::write(run_dir.path().join("events.jsonl"), events).unwrap();

    let state = format!(
        concat!(
            "{{\"input\":{{}},\"runtime\":{{\"last_run\":{{\"orchestration_path\":",
            "\"pipelines/nightly-report.yml\"}}}},\"_run_id\":\"r1\",\"_timestamp\":\"{now}\",",
            "\"prime\":{{\"ask\":{{\"value\":\"ok\",\"meta\":{{\"type\":\"prompt\",",
            "\"created_at\":\"{ask_start}\",\"completed_at\":\"{ask_done}\",",
            "\"tokens_sent\":1200,\"tokens_received\":40,\"adapter\":\"scripted\",",
            "\"model\":\"m\"}}}},",
            "\"wait\":{{\"meta\":{{\"type\":\"tool\",\"provider\":\"shell\",",
            "\"created_at\":\"{ask_done}\"}}}}}}}}",
        ),
        now = rfc3339(now),
        ask_start = rfc3339(ask_start),
        ask_done = rfc3339(ask_done),
    );
    std::fs::write(run_dir.path().join("state.live.json"), state).unwrap();

    let (master, slave_path) = open_pty();
    let mut master = master;
    let captured_buf = drain_continuously(master.try_clone().expect("dup the pty master"));
    let run_dir_arg = run_dir.path().as_os_str();
    let child = spawn_osi_on_pty(&home, &slave_path, &[OsStr::new("watch"), run_dir_arg]);

    wait_for_screen_text(&captured_buf, "nightly-report.yml", Duration::from_secs(20));
    send_bytes(&mut master, b"1");
    wait_for_screen_text(&captured_buf, "SIGNAL", Duration::from_secs(10));
    // The chip switches the instant "SIGNAL" lands, a redraw tick or
    // two before the chart's own cells (sent well after it in the
    // same differential frame) are certain to have arrived too --
    // waited for here rather than assumed after a fixed delay.
    let screen_a = wait_for_screen_text(&captured_buf, "\u{2503}", Duration::from_secs(10));
    let marks_a = now_marks_row(&screen_a)
        .unwrap_or_else(|| panic!("expected a marks row with a Now label; screen:\n{screen_a}"));
    assert!(
        marks_a.contains("1h00m"),
        "expected the marks row itself, not the header, in the elapsed format; row:\n{marks_a}"
    );
    assert!(
        !marks_a.contains("3600s") && !marks_a.contains("3601s"),
        "a mark must never read as a bare second count; row:\n{marks_a}"
    );

    std::thread::sleep(Duration::from_secs(2));
    let screen_b = {
        let whole = captured_buf.lock().unwrap().clone();
        screen_grid(&whole, 200, 60).join("\n")
    };
    let marks_b = now_marks_row(&screen_b)
        .unwrap_or_else(|| panic!("expected a marks row with a Now label; screen:\n{screen_b}"));
    assert_ne!(
        marks_a, marks_b,
        "expected the marks row itself to have moved between two screens two seconds apart"
    );

    send_bytes(&mut master, b"q");
    let status = wait_with_timeout(child, Duration::from_secs(30));
    assert!(status.success(), "osi watch should exit 0, got {status:?}");

    let _ = fake.kill();
    let _ = fake.wait();

    assert_no_leftover_process(run_dir.path());
}

/// The strip's axis row -- the one line carrying its own bracket
/// corner (`└` or `┘`) -- never a step row or the detail's own axis
/// row below it, which can carry neither.
fn strip_axis_row(screen: &str) -> Option<&str> {
    screen
        .lines()
        .find(|line| line.contains('\u{2514}') || line.contains('\u{2518}'))
}

/// The bracket's own left and right column, within `row`, by the
/// first `└` and the last `┘` -- a character column (never a byte
/// offset: the row is full of multi-byte box-drawing and block
/// glyphs, so the two part ways past the first one), `None` for
/// either corner the window has scrolled past (issue #862's own
/// bracket only ever draws the corners it actually has room for).
fn bracket_columns(row: &str) -> (Option<usize>, Option<usize>) {
    let chars: Vec<char> = row.chars().collect();
    let left = chars.iter().position(|&c| c == '\u{2514}');
    let right = chars.iter().rposition(|&c| c == '\u{2518}');
    (left, right)
}

/// A PTY test for issue #862: on a live run several minutes long
/// with four prompts of escalating size, `-` zooms out past 1 min
/// per column to the whole-run fit (the title reading `Whole Run`,
/// and still `Log Scale`, never the old `Fixed Scale`), and `←`
/// scrubs the detail's own window, moving the run strip's own
/// bracket left with it. The run itself is synthetic, the same way
/// `osi_watch_signal_follows_now_an_hour_into_a_run` above is.
#[test]
fn osi_watch_signal_zooms_to_fit_and_scrubs_the_bracket() {
    let home = TestHome::new();
    let run_dir = tempfile::tempdir().unwrap();
    let bin_dir = tempfile::tempdir().unwrap();
    let fake_cof = write_fake_cof(bin_dir.path());
    let mut fake = Command::new(&fake_cof)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn the fake cof");
    let fake_pid = fake.id();

    let now = chrono::Utc::now();
    let run_start = now - chrono::Duration::seconds(300);
    let at = |offset_s: i64| run_start + chrono::Duration::seconds(offset_s);

    let events = format!(
        concat!(
            "{{\"v\":1,\"seq\":0,\"ts\":\"{run_start}\",\"ev\":\"run_start\",\"run_id\":\"r1\",",
            "\"orchestration\":\"pipelines/escalating.yml\",\"config\":null,",
            "\"engine\":\"cof 0.1.0\",\"pid\":{fake_pid}}}\n",
            "{{\"v\":1,\"seq\":1,\"ts\":\"{a1}\",\"ev\":\"start\",\"id\":1,\"path\":\"prime.ask1\"}}\n",
            "{{\"v\":1,\"seq\":2,\"ts\":\"{a1e}\",\"ev\":\"end\",\"id\":1,\"path\":\"prime.ask1\",\"ok\":true,\"ms\":1}}\n",
            "{{\"v\":1,\"seq\":3,\"ts\":\"{a2}\",\"ev\":\"start\",\"id\":2,\"path\":\"prime.ask2\"}}\n",
            "{{\"v\":1,\"seq\":4,\"ts\":\"{a2e}\",\"ev\":\"end\",\"id\":2,\"path\":\"prime.ask2\",\"ok\":true,\"ms\":1}}\n",
            "{{\"v\":1,\"seq\":5,\"ts\":\"{a3}\",\"ev\":\"start\",\"id\":3,\"path\":\"prime.ask3\"}}\n",
            "{{\"v\":1,\"seq\":6,\"ts\":\"{a3e}\",\"ev\":\"end\",\"id\":3,\"path\":\"prime.ask3\",\"ok\":true,\"ms\":1}}\n",
            "{{\"v\":1,\"seq\":7,\"ts\":\"{a4}\",\"ev\":\"start\",\"id\":4,\"path\":\"prime.ask4\"}}\n",
            "{{\"v\":1,\"seq\":8,\"ts\":\"{a4e}\",\"ev\":\"end\",\"id\":4,\"path\":\"prime.ask4\",\"ok\":true,\"ms\":1}}\n",
            "{{\"v\":1,\"seq\":9,\"ts\":\"{wait}\",\"ev\":\"start\",\"id\":5,\"path\":\"prime.wait\"}}\n",
        ),
        run_start = rfc3339(run_start),
        fake_pid = fake_pid,
        a1 = rfc3339(at(30)),
        a1e = rfc3339(at(31)),
        a2 = rfc3339(at(100)),
        a2e = rfc3339(at(101)),
        a3 = rfc3339(at(180)),
        a3e = rfc3339(at(181)),
        a4 = rfc3339(at(250)),
        a4e = rfc3339(at(251)),
        wait = rfc3339(at(290)),
    );
    std::fs::write(run_dir.path().join("events.jsonl"), events).unwrap();

    let state = format!(
        concat!(
            "{{\"input\":{{}},\"runtime\":{{\"last_run\":{{\"orchestration_path\":",
            "\"pipelines/escalating.yml\"}}}},\"_run_id\":\"r1\",\"_timestamp\":\"{now}\",",
            "\"prime\":{{",
            "\"ask1\":{{\"value\":\"ok\",\"meta\":{{\"type\":\"prompt\",",
            "\"created_at\":\"{a1}\",\"completed_at\":\"{a1e}\",",
            "\"tokens_sent\":50,\"tokens_received\":20,\"adapter\":\"scripted\",\"model\":\"m\"}}}},",
            "\"ask2\":{{\"value\":\"ok\",\"meta\":{{\"type\":\"prompt\",",
            "\"created_at\":\"{a2}\",\"completed_at\":\"{a2e}\",",
            "\"tokens_sent\":500,\"tokens_received\":200,\"adapter\":\"scripted\",\"model\":\"m\"}}}},",
            "\"ask3\":{{\"value\":\"ok\",\"meta\":{{\"type\":\"prompt\",",
            "\"created_at\":\"{a3}\",\"completed_at\":\"{a3e}\",",
            "\"tokens_sent\":5000,\"tokens_received\":2000,\"adapter\":\"scripted\",\"model\":\"m\"}}}},",
            "\"ask4\":{{\"value\":\"ok\",\"meta\":{{\"type\":\"prompt\",",
            "\"created_at\":\"{a4}\",\"completed_at\":\"{a4e}\",",
            "\"tokens_sent\":20000,\"tokens_received\":5000,\"adapter\":\"scripted\",\"model\":\"m\"}}}},",
            "\"wait\":{{\"meta\":{{\"type\":\"tool\",\"provider\":\"shell\",",
            "\"created_at\":\"{wait}\"}}}}}}}}",
        ),
        now = rfc3339(now),
        a1 = rfc3339(at(30)),
        a1e = rfc3339(at(31)),
        a2 = rfc3339(at(100)),
        a2e = rfc3339(at(101)),
        a3 = rfc3339(at(180)),
        a3e = rfc3339(at(181)),
        a4 = rfc3339(at(250)),
        a4e = rfc3339(at(251)),
        wait = rfc3339(at(290)),
    );
    std::fs::write(run_dir.path().join("state.live.json"), state).unwrap();

    let (master, slave_path) = open_pty();
    let mut master = master;
    let captured_buf = drain_continuously(master.try_clone().expect("dup the pty master"));
    let run_dir_arg = run_dir.path().as_os_str();
    let child = spawn_osi_on_pty(&home, &slave_path, &[OsStr::new("watch"), run_dir_arg]);

    wait_for_screen_text(&captured_buf, "escalating.yml", Duration::from_secs(20));
    send_bytes(&mut master, b"1");
    let screen_a = wait_for_screen_text(&captured_buf, "Log Scale", Duration::from_secs(10));
    let row_a = strip_axis_row(&screen_a)
        .unwrap_or_else(|| panic!("expected the strip's own axis row; screen:\n{screen_a}"));
    let (left_a, _) = bracket_columns(row_a);
    let left_a =
        left_a.unwrap_or_else(|| panic!("expected the bracket's own left corner; row:\n{row_a}"));

    // `←` scrubs the detail away from Now, turning follow off --
    // the bracket must move left with it.
    for _ in 0..20 {
        send_bytes(&mut master, b"\x1b[D");
        std::thread::sleep(Duration::from_millis(20));
    }
    let screen_b = wait_for_screen(&captured_buf, Duration::from_secs(10), |screen| {
        strip_axis_row(screen)
            .and_then(|row| bracket_columns(row).0)
            .is_some_and(|left| left < left_a)
    });
    let row_b = strip_axis_row(&screen_b)
        .unwrap_or_else(|| panic!("expected the strip's own axis row; screen:\n{screen_b}"));
    let (left_b, _) = bracket_columns(row_b);
    let left_b =
        left_b.unwrap_or_else(|| panic!("expected the bracket's own left corner; row:\n{row_b}"));
    assert!(
        left_b < left_a,
        "scrubbing left must move the bracket's own left corner left too: {left_b} vs {left_a}\nrow a: {row_a:?}\nrow b: {row_b:?}"
    );

    // `n` back to Now, then `-` past the coarsest zoom level fits
    // the whole run to the width -- waited for by the title's own
    // zoom text turning into `Whole Run`, never just `Log Scale`
    // (which has read true on every screen since `screen_a`, so
    // waiting for it again would return at once, before the zoom
    // keys below have actually taken effect).
    send_bytes(&mut master, b"n");
    std::thread::sleep(Duration::from_millis(100));
    for _ in 0..10 {
        send_bytes(&mut master, b"-");
        std::thread::sleep(Duration::from_millis(50));
    }
    let screen_c = wait_for_screen_text(&captured_buf, "Whole Run", Duration::from_secs(10));
    assert!(
        screen_c.contains("Whole Run") && screen_c.contains("Log Scale"),
        "the title must read Whole Run and still Log Scale, never Fixed Scale: {screen_c}"
    );
    let row_c = strip_axis_row(&screen_c)
        .unwrap_or_else(|| panic!("expected the strip's own axis row; screen:\n{screen_c}"));
    let (left_c, right_c) = bracket_columns(row_c);
    let left_c = left_c
        .unwrap_or_else(|| panic!("expected the bracket's own left corner at fit; row:\n{row_c}"));
    let right_c = right_c
        .unwrap_or_else(|| panic!("expected the bracket's own right corner at fit; row:\n{row_c}"));
    assert!(
        left_c <= 10,
        "fit must bring the bracket's own left corner near the strip's own start: {left_c}\nrow: {row_c:?}"
    );
    // Wide enough to tell `Whole Run` (the bracket spans nearly the
    // strip's own full width) from the coarsest fixed step short of
    // it: 1 s per column still shows well under the run's own 290 s
    // in a pane this narrow, so that step's own bracket falls well
    // short of the row's own end too, never close enough to pass
    // this bound by accident.
    let row_width = row_c.chars().count();
    assert!(
        right_c + 5 >= row_width,
        "fit must widen the bracket to the strip's own right edge, not just further than a one-second step would: {right_c} of {row_width}\nrow: {row_c:?}"
    );

    send_bytes(&mut master, b"q");
    let status = wait_with_timeout(child, Duration::from_secs(30));
    assert!(status.success(), "osi watch should exit 0, got {status:?}");

    let _ = fake.kill();
    let _ = fake.wait();

    assert_no_leftover_process(run_dir.path());
}
