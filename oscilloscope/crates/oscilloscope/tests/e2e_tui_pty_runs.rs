//! End-to-end tests for Runs, which bare `osi` opens, on a real
//! pseudo-terminal against a real `cof` (`OSI_E2E_COF=1`) and a real
//! `electricity` (`OSI_E2E_ELECTRICITY=1`). Every `osi` here has
//! `OSI_PROCESS_SCAN=0`, so it finds the runs of its own temporary
//! registry only.

mod support;

use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use support::{
    AutoKill, DrainedPty, ELECTRICITY_CONFIG, SCRIPTED_CONFIG, SIGNAL_DELAY, SLOW_DOC, TestHome,
    assert_no_leftover_process, complete_frames, drain_continuously, e2e_electricity_enabled,
    e2e_enabled, engine_pid_for_doc, open_pty, osi_command, registry_json_entries, resize_pty,
    screen_grid, scripted_config, send_bytes, spawn_osi_on_pty, wait_for_registry_entries,
    wait_for_screen, wait_for_screen_texts, wait_for_step_start, wait_with_timeout, write_doc,
};

/// One test at a time: each starts several engines, and a loaded machine
/// makes them miss their deadlines.
static RUNS_LOCK: Mutex<()> = Mutex::new(());

const WAIT: Duration = Duration::from_secs(20);

fn lock() -> MutexGuard<'static, ()> {
    let lock = RUNS_LOCK.lock();
    lock.unwrap_or_else(std::sync::PoisonError::into_inner)
}

struct Engine {
    name: &'static str,
    config: &'static str,
}

const COF: Engine = Engine {
    name: "cof",
    config: SCRIPTED_CONFIG,
};
const ELECTRICITY: Engine = Engine {
    name: "electricity",
    config: ELECTRICITY_CONFIG,
};

fn cof_enabled() -> bool {
    let enabled = e2e_enabled();
    if !enabled {
        eprintln!("skipping: OSI_E2E_COF not set");
    }
    enabled
}

fn electricity_enabled() -> bool {
    let enabled = e2e_electricity_enabled();
    if !enabled {
        eprintln!("skipping: OSI_E2E_ELECTRICITY not set");
    }
    enabled
}

/// The runs a test starts, and the osi that shows them.
struct Bench {
    home: TestHome,
    work: tempfile::TempDir,
    outs: Vec<tempfile::TempDir>,
    launched: Vec<AutoKill>,
}

impl Bench {
    fn new() -> Self {
        Bench {
            home: TestHome::new(),
            work: tempfile::tempdir().unwrap(),
            outs: Vec::new(),
            launched: Vec::new(),
        }
    }

    fn runs_dir(&self) -> PathBuf {
        self.home.path().join("runs")
    }

    /// Starts `document`, already written as `name`, with `osi --log`.
    fn launch(&mut self, engine: &str, name: &str, config: &str, extra: &[&str]) -> usize {
        let out = tempfile::tempdir().unwrap();
        let child = osi_command(&self.home)
            .current_dir(self.work.path())
            .arg(self.work.path().join(name))
            .arg(self.work.path().join(config))
            .args(["--engine", engine, "--log", "--out-dir"])
            .arg(out.path())
            .args(extra)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("spawn osi --log");
        self.launched.push(AutoKill::new(child));
        self.outs.push(out);
        self.outs.len() - 1
    }

    fn write(&self, name: &str, text: &str) -> PathBuf {
        write_doc(self.work.path(), name, text)
    }

    /// A run of a document that sleeps for `seconds`, once its step runs
    /// and the registry has it.
    fn start_sleeping(&mut self, engine: &Engine, name: &str, seconds: u32, extra: &[&str]) {
        self.write(name, &SLOW_DOC.replace("60", &seconds.to_string()));
        self.write("config.json", engine.config);
        let i = self.launch(engine.name, name, "config.json", extra);
        self.wait_until_running(i);
    }

    fn wait_until_running(&mut self, i: usize) {
        let out = self.outs[i].path();
        wait_for_step_start(&out.join("events.jsonl"), "prime.slow", WAIT);
        let runs_dir = self.runs_dir();
        wait_for_registry_entries(&runs_dir, i + 1, WAIT);
        self.launched[i].set_engine_pid(engine_pid_for_doc(&runs_dir, out));
    }

    fn open_osi(&self) -> Screen {
        let (master, slave) = open_pty();
        let captured = drain_continuously(master.try_clone().expect("dup the pty master"));
        let osi = AutoKill::new(spawn_osi_on_pty(&self.home, &slave, &[]));
        Screen {
            master,
            slave,
            captured,
            osi,
        }
    }

    fn finish(self) {
        drop(self.launched);
        for out in &self.outs {
            assert_no_leftover_process(out.path());
        }
    }
}

struct Screen {
    master: std::fs::File,
    slave: PathBuf,
    captured: DrainedPty,
    osi: AutoKill,
}

impl Screen {
    fn press(&mut self, keys: &[u8]) {
        send_bytes(&mut self.master, keys);
    }

    #[track_caller]
    fn wait_for(&self, texts: &[&str]) -> String {
        let screen = wait_for_screen_texts(&self.captured, texts, WAIT);
        for text in texts {
            assert!(screen.contains(text), "{text:?} isn't in:\n{screen}");
        }
        screen
    }

    /// Waits for the selected run's line to have `text`.
    #[track_caller]
    fn wait_for_selected(&self, text: &str) -> String {
        let selected = |screen: &str| {
            let mut lines = screen.lines();
            lines.any(|line| line.contains('❯') && line.contains(text))
        };
        let screen = wait_for_screen(&self.captured, WAIT, selected);
        assert!(selected(&screen), "{text:?} isn't selected in:\n{screen}");
        screen
    }

    fn quit(mut self) -> DrainedPty {
        self.press(b"q");
        let status = wait_with_timeout(self.osi.into_inner(), Duration::from_secs(30));
        assert!(status.success(), "osi should exit 0, got {status:?}");
        self.captured
    }
}

#[track_caller]
fn line_with<'a>(screen: &'a str, needle: &str) -> &'a str {
    let line = screen.lines().find(|l| l.contains(needle));
    line.unwrap_or_else(|| panic!("no line with {needle:?} in:\n{screen}"))
}

/// Two runs are listed; `enter` opens the selected one on its Flow and
/// `esc` comes back with it still selected, though the other has ended
/// since. The ended one stays until `x`, then is an earlier run, which
/// `enter` opens as well.
fn runs_open_end_and_are_dismissed(engine: &Engine) {
    let _guard = lock();
    let mut bench = Bench::new();
    bench.start_sleeping(engine, "short.yml", 12, &[]);
    bench.start_sleeping(engine, "long.yml", 60, &[]);
    let mut osi = bench.open_osi();
    osi.wait_for(&["● 2 Running", "short.yml", "long.yml"]);
    osi.press(b"j");
    osi.wait_for_selected("long.yml");
    osi.press(b"\r");
    let screen = osi.wait_for(&["FLOW"]);
    assert!(line_with(&screen, "FLOW").contains("long.yml"), "{screen}");

    let short = bench.outs[0].path().join("events.jsonl");
    let ended = || std::fs::read_to_string(&short).is_ok_and(|t| t.contains("run_end"));
    let deadline = std::time::Instant::now() + Duration::from_secs(40);
    while !ended() && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(100));
    }
    osi.press(b"\x1b");
    osi.wait_for(&["● 1 Running", "✓ 1 Ended", "short.yml"]);
    let screen = osi.wait_for_selected("long.yml");
    assert!(!screen.contains("FLOW"), "{screen}");

    // `x` on a running run does nothing.
    osi.press(b"x");
    osi.press(b"j");
    osi.wait_for_selected("short.yml");
    osi.press(b"x");
    let gone = |s: &str| s.contains("● 1 Running") && !s.contains("Ended");
    let screen = wait_for_screen(&osi.captured, WAIT, gone);
    assert!(gone(&screen), "{screen}");
    assert!(screen.contains("long.yml"), "{screen}");
    assert_eq!(registry_json_entries(&bench.runs_dir()).len(), 1);
    osi.quit();
    bench.finish();
}

#[test]
fn runs_open_end_and_are_dismissed_on_cof() {
    if cof_enabled() {
        runs_open_end_and_are_dismissed(&COF);
    }
}

#[test]
fn runs_open_end_and_are_dismissed_on_electricity() {
    if electricity_enabled() {
        runs_open_end_and_are_dismissed(&ELECTRICITY);
    }
}

/// A finished run is still listed by an osi started after it, and once
/// dismissed it is an earlier one, which opens read-only.
fn a_finished_run_outlives_osi_and_then_is_an_earlier_one(engine: &Engine) {
    let _guard = lock();
    let mut bench = Bench::new();
    bench.start_sleeping(engine, "quick.yml", 1, &[]);
    let launched = bench.launched.remove(0).into_inner();
    let status = wait_with_timeout(launched, Duration::from_secs(30));
    assert!(status.success(), "got {status:?}");

    let osi = bench.open_osi();
    osi.wait_for(&["◌ Nothing Running", "✓ 1 Ended", "quick.yml"]);
    osi.quit();
    let mut osi = bench.open_osi();
    osi.wait_for(&["✓ 1 Ended", "quick.yml"]);
    osi.press(b"X");
    let earlier = |s: &str| !s.contains("Ended") && s.contains("quick.yml");
    let screen = wait_for_screen(&osi.captured, WAIT, earlier);
    assert!(earlier(&screen), "{screen}");
    assert_eq!(registry_json_entries(&bench.runs_dir()).len(), 0);
    osi.press(b"\r");
    let screen = osi.wait_for(&["FLOW"]);
    assert!(line_with(&screen, "FLOW").contains("quick.yml"), "{screen}");
    osi.press(b"\x1b");
    osi.wait_for(&["◌ Nothing Running", "quick.yml"]);
    osi.quit();
    bench.finish();
}

#[test]
fn a_finished_run_outlives_osi_and_then_is_an_earlier_one_on_cof() {
    if cof_enabled() {
        a_finished_run_outlives_osi_and_then_is_an_earlier_one(&COF);
    }
}

#[test]
fn a_finished_run_outlives_osi_and_then_is_an_earlier_one_on_electricity() {
    if electricity_enabled() {
        a_finished_run_outlives_osi_and_then_is_an_earlier_one(&ELECTRICITY);
    }
}

/// With many finished runs in the registry the list is drawn before all
/// of them are read, and `q` doesn't wait for the rest.
#[test]
fn q_is_answered_while_finished_runs_are_still_being_read() {
    const RUNS: usize = 600;
    let _guard = lock();
    let bench = Bench::new();
    let work = bench.work.path();
    bench.write("quick.yml", SLOW_DOC);
    let runs_dir = bench.runs_dir();
    oscilloscope_core::registry::ensure_runs_dir(&runs_dir).unwrap();
    for n in 0..RUNS {
        let run_id = format!("run-{n}");
        let event = |ev: &str, rest: &str| {
            format!(
                "{{\"ev\":\"{ev}\",\"ts\":\"2026-01-01T00:00:00Z\",\"run_id\":\"{run_id}\"{rest}}}\n"
            )
        };
        let events = work.join(format!("{run_id}.jsonl"));
        let text = event("run_start", "") + &event("run_end", ",\"ok\":false");
        std::fs::write(&events, text).unwrap();
        let entry = serde_json::json!({
            "run_id": run_id,
            "orchestration": work.join("quick.yml"),
            "config": null,
            "engine": "cof",
            "pid": 1,
            "launcher": "osi",
            "run_dir": work.join("gone"),
            "events": events,
            "live_state": work.join("gone").join(format!("{run_id}.live.json")),
            "started_at": "2026-01-01T00:00:00Z",
            "ended_at": "2026-01-01T00:00:00Z",
            "ok": false,
        });
        let path = oscilloscope_core::registry::registry_file_path(&runs_dir, &run_id);
        std::fs::write(path, entry.to_string()).unwrap();
    }

    let osi = bench.open_osi();
    osi.wait_for(&["✗ ", " Failed"]);
    let captured = osi.quit();
    let raw = captured.lock().unwrap().clone();
    // The last frame before osi left the alternate screen.
    let leave = b"\x1b[?1049l";
    let left = raw.windows(leave.len()).rposition(|bytes| bytes == leave);
    let drawn = complete_frames(&raw[..left.unwrap()]);
    let screen = screen_grid(drawn, 200, 60).join("\n");
    let header = line_with(&screen, " Failed");
    let failed = header.split("✗ ").nth(1).and_then(|s| s.split(' ').next());
    let failed: usize = failed.unwrap().parse().unwrap();
    assert!((1..RUNS).contains(&failed), "{screen}");
}

/// Runs opens with one run going too, that run selected.
#[test]
fn one_running_run_is_shown_on_runs_and_selected() {
    if !cof_enabled() {
        return;
    }
    let _guard = lock();
    let mut bench = Bench::new();
    bench.start_sleeping(&COF, "a.yml", 60, &[]);
    let osi = bench.open_osi();
    osi.wait_for(&["● 1 Running"]);
    let screen = osi.wait_for_selected("a.yml");
    assert!(!screen.contains("FLOW"), "{screen}");
    osi.quit();
    bench.finish();
}

/// Two runs of one document are told apart by a name each.
#[test]
fn two_runs_of_one_document_have_different_names() {
    if !cof_enabled() {
        return;
    }
    let _guard = lock();
    let mut bench = Bench::new();
    bench.start_sleeping(&COF, "same.yml", 60, &[]);
    bench.start_sleeping(&COF, "same.yml", 60, &[]);
    let osi = bench.open_osi();
    let screen = osi.wait_for(&["● 2 Running"]);
    let names: Vec<String> = screen
        .lines()
        .filter(|line| line.contains("same.yml"))
        .map(|line| {
            let text = line.trim_start_matches(['│', ' ', '❯', '●']);
            text.split("same.yml").next().unwrap().trim().to_string()
        })
        .collect();
    assert_eq!(names.len(), 2, "{screen}");
    assert!(names.iter().all(|name| !name.is_empty()), "{screen}");
    assert_ne!(names[0], names[1], "{screen}");
    osi.quit();
    bench.finish();
}

/// With three finished runs of its document in the history, a run says
/// when it will end.
#[test]
fn a_run_says_when_it_ends_once_its_history_knows() {
    if !cof_enabled() {
        return;
    }
    let _guard = lock();
    let mut bench = Bench::new();
    bench.write("do.yml", &SLOW_DOC.replace("60", "10"));
    bench.write("config.json", COF.config);
    for _ in 0..3 {
        bench.launch(COF.name, "do.yml", "config.json", &[]);
    }
    for launched in bench.launched.drain(..) {
        let status = wait_with_timeout(launched.into_inner(), Duration::from_secs(40));
        assert!(status.success(), "got {status:?}");
    }
    let i = bench.launch(COF.name, "do.yml", "config.json", &[]);
    let events = bench.outs[i].path().join("events.jsonl");
    wait_for_step_start(&events, "prime.slow", WAIT);
    let osi = bench.open_osi();
    osi.wait_for(&["● 1 Running", "✓ 3 Ended", "s left"]);
    osi.quit();
    bench.finish();
}

/// What the clock's first row says a column stands for, in seconds.
fn seconds_per_column(screen: &str) -> Option<f64> {
    let (before, _) = screen.split_once("s per column")?;
    before.rsplit(' ').next()?.parse().ok()
}

/// The clock's row of times, below its first row.
fn clock_times(screen: &str) -> Option<String> {
    let mut lines = screen.lines();
    lines.find(|line| line.contains("s per column"))?;
    lines.next().map(str::to_string)
}

/// `t` shows the runs on one clock, `+/-` zoom and `←→` scroll there, a
/// run opened from it comes back to it, and `t` shows the blocks again.
fn t_shows_the_runs_on_one_clock(engine: &Engine) {
    let _guard = lock();
    let mut bench = Bench::new();
    bench.start_sleeping(engine, "short.yml", 3, &[]);
    bench.start_sleeping(engine, "long.yml", 90, &[]);
    let mut osi = bench.open_osi();
    resize_pty(&osi.slave, 80, 24);
    osi.wait_for(&["● 1 Running", "✓ 1 Ended"]);
    osi.press(b"t");
    let screen = osi.wait_for(&["one clock", "all runs", "Now ", "┃"]);
    assert!(line_with(&screen, "✓ short").contains(" ok"), "{screen}");
    let running = line_with(&screen, "● long");
    assert!(running.contains("├ slow ─"), "{screen}");
    assert!(running.contains("─┃"), "{screen}");
    // The axis grows with the runs, until there is something to zoom.
    let zoomable = |s: &str| seconds_per_column(s).is_some_and(|by| by >= 0.5);
    let screen = wait_for_screen(&osi.captured, WAIT, zoomable);
    assert!(zoomable(&screen), "{screen}");
    osi.press(b"++++++");
    osi.wait_for(&["0.1s per column", "Now "]);
    osi.press(b"\x1b[B");
    osi.wait_for_selected("✓ short");
    // Keys are handled in order: once the selection has moved, the clock
    // has scrolled as far as it goes.
    osi.press(&[b"\x1b[D".repeat(80), b"\x1b[A".to_vec()].concat());
    let screen = osi.wait_for_selected("● long");
    assert!(!screen.contains("Now "), "{screen}");
    // Its first phase can start in a later column than the run itself.
    assert!(line_with(&screen, "✓ short").contains("├ slow"), "{screen}");
    let start = clock_times(&screen);
    osi.press(b"\x1b[D\x1b[B");
    let screen = osi.wait_for_selected("✓ short");
    assert_eq!(clock_times(&screen), start, "{screen}");
    let moved = |s: &str| clock_times(s).is_some() && clock_times(s) != start;
    osi.press(b"\x1b[C");
    let screen = wait_for_screen(&osi.captured, WAIT, moved);
    assert!(moved(&screen), "{screen}");
    osi.press(b"\x1b[D");
    let back = |s: &str| clock_times(s) == start;
    let screen = wait_for_screen(&osi.captured, WAIT, back);
    assert!(back(&screen), "{screen}");
    osi.press(b"----------");
    let whole = |s: &str| zoomable(s) && s.contains("Now ");
    let screen = wait_for_screen(&osi.captured, WAIT, whole);
    assert!(whole(&screen), "{screen}");
    osi.press(b"\r");
    osi.wait_for(&["FLOW"]);
    osi.press(b"\x1b");
    osi.wait_for(&["one clock", "RUNS"]);
    osi.press(b"t");
    let blocks = |s: &str| s.contains("RUNS") && !s.contains("one clock");
    let screen = wait_for_screen(&osi.captured, WAIT, blocks);
    assert!(blocks(&screen), "{screen}");
    osi.quit();
    bench.finish();
}

#[test]
fn t_shows_the_runs_on_one_clock_on_cof() {
    if cof_enabled() {
        t_shows_the_runs_on_one_clock(&COF);
    }
}

#[test]
fn t_shows_the_runs_on_one_clock_on_electricity() {
    if electricity_enabled() {
        t_shows_the_runs_on_one_clock(&ELECTRICITY);
    }
}

/// Issue #940: a run registry or history directory open to others is
/// named on the status line of a run opened from Runs, the second when
/// the run's end is recorded, and nothing is written to stderr, which
/// would land on the drawn frame.
fn an_open_state_directory_warns_on_the_status_line(engine: &Engine) {
    let _guard = lock();
    let mut bench = Bench::new();
    for dir in ["runs", "history"] {
        let dir = bench.home.path().join(dir);
        std::fs::create_dir(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    bench.start_sleeping(engine, "a.yml", 12, &[]);
    let mut osi = bench.open_osi();
    osi.wait_for(&["● 1 Running"]);
    osi.press(b"\r");
    let screen = osi.wait_for(&["FLOW", "▸ run registry directory"]);
    assert!(line_with(&screen, "FLOW").contains("a.yml"), "{screen}");
    let texts = ["FLOW", "▸ history directory"];
    let screen = wait_for_screen_texts(&osi.captured, &texts, Duration::from_secs(40));
    assert!(screen.contains(texts[1]), "{screen}");
    assert!(line_with(&screen, "FLOW").contains("a.yml"), "{screen}");
    let captured = osi.quit();
    let written = String::from_utf8_lossy(&captured.lock().unwrap()).into_owned();
    for warning in ["osi: run registry directory", "osi: history directory"] {
        assert!(
            !written.contains(warning),
            "nothing goes to stderr while the TUI is up"
        );
    }
    bench.finish();
}

#[test]
fn an_open_state_directory_warns_on_the_status_line_on_cof() {
    if cof_enabled() {
        an_open_state_directory_warns_on_the_status_line(&COF);
    }
}

#[test]
fn an_open_state_directory_warns_on_the_status_line_on_electricity() {
    if electricity_enabled() {
        an_open_state_directory_warns_on_the_status_line(&ELECTRICITY);
    }
}

/// Every distinct SGR background colour parameter list (`\x1b[...m`
/// where the parameters contain `48;`) in *raw* -- used to check
/// that a theme switch actually painted something different, since
/// this crate's own `screen_grid` strips every escape sequence and
/// keeps only the text.
fn background_codes(raw: &str) -> std::collections::HashSet<String> {
    let mut codes = std::collections::HashSet::new();
    let mut rest = raw;
    while let Some(start) = rest.find("\u{1b}[") {
        rest = &rest[start + 2..];
        let Some(end) = rest.find('m') else { break };
        let seq = &rest[..end];
        if seq.contains("48;") {
            codes.insert(seq.to_string());
        }
        rest = &rest[end + 1..];
    }
    codes
}

/// A document with one scripted prompt -- a value for the Store to
/// list -- followed by a long-running tool step,
/// so the run stays live through this test's own navigation;
/// document-level `adapter`/`model`, paired with [`scripted_config`]'s
/// own replies file, the same shape `e2e_tui_pty.rs`'s own Store test
/// uses.
const THEME_DOC: &str = "adapter: scripted\nmodel: scripted-model\neffects:\n  - name: ask\n    type: prompt\n    template: \"hi\"\n  - name: slow\n    type: tool\n    provider: shell\n    params:\n      command: sleep\n      args: [\"60\"]\n      allowed_commands: [\"sleep\"]\n";

const THEME_REPLIES: &str =
    "prime.ask:\n  - text: \"hi there\"\n    tokens_sent: 200\n    tokens_received: 200\n";

/// Issue #714: `T` cycles the theme on Runs, on a run opened from it, on
/// the runs' clock and back on the blocks: one theme for all of them, so
/// each press names the one after the last.
#[test]
fn t_cycles_one_theme_across_runs_a_run_and_the_clock() {
    if !cof_enabled() {
        return;
    }
    let _guard = lock();
    let mut bench = Bench::new();
    bench.write("a.yml", THEME_DOC);
    let replies = bench.write("replies.yaml", THEME_REPLIES);
    bench.write("config.json", &scripted_config(&replies));
    let i = bench.launch(COF.name, "a.yml", "config.json", &[]);
    bench.wait_until_running(i);
    // The finished prompt's tokens are in the live state a poll later.
    std::thread::sleep(SIGNAL_DELAY);
    let mut osi = bench.open_osi();
    osi.wait_for(&["● 1 Running"]);
    osi.press(b"\r");
    osi.wait_for(&["FLOW"]);
    osi.press(b"3");
    osi.wait_for(&["STORE", "hi there"]);
    let backgrounds = |osi: &Screen| {
        let whole = osi.captured.lock().unwrap().clone();
        background_codes(&String::from_utf8_lossy(complete_frames(&whole)))
    };
    // A named theme paints the whole screen's background, which
    // `terminal` leaves to the terminal: the frames after `T` hold a
    // background the ones before it don't.
    let before = backgrounds(&osi);
    osi.press(b"T");
    osi.wait_for(&["theme: dracula"]);
    let after = backgrounds(&osi);
    assert!(after.difference(&before).next().is_some(), "{after:?}");
    osi.press(b"\x1b");
    osi.wait_for(&["● 1 Running"]);
    osi.press(b"T");
    osi.wait_for(&["theme: nord"]);
    osi.press(b"t");
    osi.wait_for(&["one clock"]);
    osi.press(b"T");
    osi.wait_for(&["theme: solarized-dark", "one clock"]);
    osi.press(b"t");
    osi.wait_for(&["● 1 Running"]);
    osi.quit();
    bench.finish();
}
