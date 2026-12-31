//! Signal-handling integration tests (issue #431's acceptance criteria
//! -- "Signals (CLI integration tests on Linux and macOS, `test-tools`
//! feature, temporary `HOME`, bounded time, own process group killed on
//! teardown)").
//!
//! `#![cfg(feature = "test-tools")]` below: this whole file compiles to
//! nothing without that feature, so the ordinary `cargo test --workspace`
//! gate (which never enables it) never even builds it, let alone runs
//! or skips anything here -- PR #441: before this
//! gate existed, un-ignoring a test in this file without it would have
//! made `cargo test --workspace` build a binary that refuses every
//! `sleep`/`fail` dispatch (`extra_allowed_providers` is empty without
//! the feature), failing for an unrelated reason.
//!
//! Run explicitly:
//! ```sh
//! cargo test -p electricity-cli --features test-tools --test signals
//! ```
//! (`.github/workflows/electricity.yml`'s own `fmt-clippy-test` job
//! runs exactly this, on both its Linux and macOS runners, as its own
//! step right after the default `cargo test --workspace`).
//!
//! Every child runs in its own process group (`process_group(0)`, so a
//! signal aimed at the group never reaches this test binary's own), and
//! [`Child::drop`]'s own `TestChild` wrapper SIGKILLs that whole group
//! on teardown -- including a panicking assertion -- so a timed-out or
//! still-sleeping child is never left behind as an orphan.

#![cfg(feature = "test-tools")]

use electricity_platform::test_support::{end_group, only_home, own_group, signal_group};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

fn bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_electricity"))
}

struct TempHome {
    path: PathBuf,
}

impl TempHome {
    fn new(tag: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "electricity-signals-test-{tag}-{}",
            std::process::id()
        ));
        fs::create_dir_all(&path).unwrap();
        TempHome { path }
    }

    fn write(&self, name: &str, contents: &str) -> PathBuf {
        let path = self.path.join(name);
        fs::write(&path, contents).unwrap();
        path
    }
}

impl Drop for TempHome {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

/// A spawned `electricity` child in its own process group, SIGKILLed
/// (the whole group, not just this one pid) on drop -- including when a
/// test panics partway through, so a sleeping child is never left
/// running after the test that started it ends.
struct TestChild {
    child: Child,
}

impl TestChild {
    fn send(&self, signum: i32) {
        // Negative pid: signal the whole process group, not just the
        // one pid -- `process_group(0)` below made this child its own
        // group leader, so this never reaches the test binary itself.
        signal_group(self.child.id(), signum);
    }

    fn wait_timeout(&mut self, timeout: Duration) -> Option<std::process::ExitStatus> {
        let deadline = std::time::Instant::now() + timeout;
        loop {
            if let Ok(Some(status)) = self.child.try_wait() {
                return Some(status);
            }
            if std::time::Instant::now() >= deadline {
                return None;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

impl Drop for TestChild {
    fn drop(&mut self) {
        end_group(self.child.id());
        let _ = self.child.wait();
    }
}

/// A document whose root blocks for a long time (`sleep`'s own
/// `params.seconds`) with a `finally:` that itself blocks briefly --
/// long enough for every test here to send a signal mid-flight and
/// still have time left to observe its effect, short enough that a
/// test that *doesn't* get interrupted (a bug) still fails on its own
/// timeout rather than hanging the suite.
const LONG_SLEEP_DOC: &str = "\
effects:
  - name: slow
    type: tool
    provider: sleep
    params: {seconds: 60}
finally:
  - name: cleanup
    type: tool
    provider: sleep
    params: {seconds: 5}
";

/// [`LONG_SLEEP_DOC`] with a `finally:` that outlasts every wait here.
fn long_finally_doc() -> String {
    LONG_SLEEP_DOC.replace("seconds: 5}", "seconds: 60}")
}

/// *extra_args* should not itself include `--live-state`: this
/// function always adds its own, to *home*'s own `live-state.json`,
/// since [`wait_until_running`] needs it as a readiness probe
/// regardless of whether a given test cares about its contents.
fn spawn(home: &TempHome, config: &Path, doc: &Path, extra_args: &[&str]) -> TestChild {
    let mut cmd = Command::new(bin());
    only_home(&mut cmd, &home.path);
    cmd.env("PATH", std::env::var("PATH").unwrap_or_default());
    cmd.args([config.to_str().unwrap(), doc.to_str().unwrap()]);
    cmd.args(["--live-state", live_state_path(home).to_str().unwrap()]);
    cmd.args(extra_args);
    cmd.stdout(Stdio::piped());
    cmd.stderr(Stdio::piped());
    own_group(&mut cmd);
    let child = cmd.spawn().expect("spawn electricity");
    TestChild { child }
}

fn live_state_path(home: &TempHome) -> PathBuf {
    home.path.join("live-state.json")
}

/// Waits for *home*'s own `--live-state` file to exist -- its first
/// write is synchronous, and happens well after signals are armed (the
/// very first thing `run_action` does) but before `execute_root` ever
/// starts, so its existence is firm evidence the signal handler is
/// already installed, unlike a fixed sleep: on a quiet machine a few
/// milliseconds is enough, but a busy one sharing this machine with
/// other work on a shared machine can stretch process
/// startup well past what looked like a safe fixed margin in testing
/// -- confirmed directly on a loaded machine (PR #441):
/// a 200ms fixed sleep here was intermittently too short
/// under load, sending SIGINT before the handler was installed and
/// letting the OS's own default disposition kill the child instead.
fn wait_until_running(home: &TempHome) {
    let path = live_state_path(home);
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    while !path.exists() {
        if std::time::Instant::now() >= deadline {
            panic!(
                "electricity never wrote its own first --live-state at {} within 30s",
                path.display()
            );
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Waits until the run's `--live-state` shows every step in `paths`
/// (dotted, from the state root) with a `meta.created_at`, so a signal
/// sent next lands while those steps run rather than merely once the
/// file exists at all (which happens before `execute_root` even
/// starts) -- duplicated from `signals_loop.rs`, as these test
/// binaries don't share helpers. Returns the parsed state at the
/// moment the wait succeeded, so a caller can assert about some other
/// path's absence from that exact snapshot instead of re-reading the
/// file.
fn wait_until_started(home: &TempHome, paths: &[&str]) -> serde_json::Value {
    let path = live_state_path(home);
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    loop {
        let text = fs::read_to_string(&path).unwrap_or_default();
        if let Ok(state) = serde_json::from_str::<serde_json::Value>(&text) {
            let started = paths.iter().all(|dotted| {
                let node = dotted.split('.').fold(&state, |node, key| &node[key]);
                node["meta"]["created_at"].is_string()
            });
            if started {
                return state;
            }
        }
        if std::time::Instant::now() >= deadline {
            panic!(
                "{} never showed {paths:?} running within 30s: {text}",
                path.display()
            );
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Waits for *path* to exist -- used where `--live-state` can't stand in
/// for "this step has actually started". `--live-state` is written at
/// most once per interval, a `use` child's steps included (the mirror
/// reads the child's live root at each write), so a step that starts and
/// finishes between two writes never shows there at all, and polling for
/// it could hang. The blocking step's own script creates *path* only once
/// it actually starts running, which works regardless of when the live
/// state is written.
fn wait_for_file(path: &Path) {
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    while !path.exists() {
        if std::time::Instant::now() >= deadline {
            panic!("{} never appeared within 30s", path.display());
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// *out*'s own `prime.cleanup` node (the `finally:` step [`LONG_SLEEP_DOC`]
/// declares) is present with a real value -- `finally:` actually ran,
/// not merely that the run exited with the right code (PR #441:
/// no signal test checked this before).
fn assert_finally_ran(out: &Path) {
    let state: serde_json::Value = serde_json::from_str(&fs::read_to_string(out).unwrap()).unwrap();
    assert!(
        !state["prime"]["cleanup"].is_null(),
        "finally: never ran: {state}"
    );
}

#[test]
fn sigint_exits_130_runs_finally_and_writes_out() {
    let home = TempHome::new("sigint");
    let config = home.write("config.json", "{}");
    let doc = home.write("doc.yml", LONG_SLEEP_DOC);
    let out = home.path.join("out.json");
    let events = home.path.join("events.jsonl");
    let mut child = spawn(
        &home,
        &config,
        &doc,
        &[
            "--out",
            out.to_str().unwrap(),
            "--events",
            events.to_str().unwrap(),
        ],
    );
    wait_until_running(&home);
    child.send(libc::SIGINT);
    let status = child
        .wait_timeout(Duration::from_secs(30))
        .expect("electricity exited after SIGINT");
    assert_eq!(status.code(), Some(130));
    assert!(out.exists());
    assert_finally_ran(&out);
    let events_text = fs::read_to_string(&events).unwrap();
    let run_end = events_text.lines().last().unwrap();
    assert!(run_end.contains("\"run_end\""));
    assert!(run_end.contains("\"SIGINT\""));
}

/// Issue #963: a process the run's own cancellation killed did not fail
/// by its exit code, so `meta.exit_code` stays null.
#[test]
fn sigint_leaves_the_exit_code_of_a_killed_process_step_null() {
    let home = TempHome::new("sigint-exit-code");
    let config = home.write("config.json", "{}");
    let doc = home.write(
        "doc.yml",
        "\
effects:
  - name: slow
    type: tool
    provider: shell
    params: {command: sleep, args: [\"30\"], allowed_commands: [sleep]}
",
    );
    let out = home.path.join("out.json");
    let mut child = spawn(&home, &config, &doc, &["--out", out.to_str().unwrap()]);
    wait_until_started(&home, &["prime.slow"]);
    child.send(libc::SIGINT);
    let status = child
        .wait_timeout(Duration::from_secs(30))
        .expect("electricity exited after SIGINT");
    assert_eq!(status.code(), Some(130));
    let state: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&out).unwrap()).unwrap();
    let meta = &state["prime"]["slow"]["meta"];
    assert_eq!(meta["provider"], "shell", "{state}");
    assert!(meta["exit_code"].is_null(), "{state}");
}

#[cfg(unix)] // Windows has no such signal.
#[test]
fn sigterm_exits_143() {
    let home = TempHome::new("sigterm");
    let config = home.write("config.json", "{}");
    let doc = home.write("doc.yml", LONG_SLEEP_DOC);
    let out = home.path.join("out.json");
    let events = home.path.join("events.jsonl");
    let mut child = spawn(
        &home,
        &config,
        &doc,
        &[
            "--out",
            out.to_str().unwrap(),
            "--events",
            events.to_str().unwrap(),
        ],
    );
    wait_until_running(&home);
    child.send(libc::SIGTERM);
    let status = child
        .wait_timeout(Duration::from_secs(30))
        .expect("electricity exited after SIGTERM");
    assert_eq!(status.code(), Some(143));
    assert!(out.exists());
    assert_finally_ran(&out);
    // SIGTERM/SIGHUP's own run_end.signal was
    // untested (neither test passed --events before).
    let events_text = fs::read_to_string(&events).unwrap();
    let run_end = events_text.lines().last().unwrap();
    assert!(run_end.contains("\"run_end\""));
    assert!(run_end.contains("\"SIGTERM\""));
}

#[cfg(unix)] // Windows has no such signal.
#[test]
fn sighup_exits_129() {
    let home = TempHome::new("sighup");
    let config = home.write("config.json", "{}");
    let doc = home.write("doc.yml", LONG_SLEEP_DOC);
    let out = home.path.join("out.json");
    let events = home.path.join("events.jsonl");
    let mut child = spawn(
        &home,
        &config,
        &doc,
        &[
            "--out",
            out.to_str().unwrap(),
            "--events",
            events.to_str().unwrap(),
        ],
    );
    wait_until_running(&home);
    child.send(libc::SIGHUP);
    let status = child
        .wait_timeout(Duration::from_secs(30))
        .expect("electricity exited after SIGHUP");
    assert_eq!(status.code(), Some(129));
    assert!(out.exists());
    assert_finally_ran(&out);
    let events_text = fs::read_to_string(&events).unwrap();
    let run_end = events_text.lines().last().unwrap();
    assert!(run_end.contains("\"run_end\""));
    assert!(run_end.contains("\"SIGHUP\""));
}

/// `nohup electricity ...` (SIGHUP already
/// `SIG_IGN` on entry) must stay ignored -- a SIGHUP sent to the child
/// does nothing at all, not even cancel the run; a *different* signal
/// (SIGINT) still cancels it normally afterwards.
#[cfg(unix)] // Windows has no such signal.
#[test]
fn a_sighup_ignored_on_entry_nohup_never_cancels_the_run() {
    use std::os::unix::process::CommandExt as _;
    let home = TempHome::new("nohup");
    let config = home.write("config.json", "{}");
    let doc = home.write("doc.yml", LONG_SLEEP_DOC);
    let out = home.path.join("out.json");
    let mut cmd = Command::new(bin());
    only_home(&mut cmd, &home.path);
    cmd.env("PATH", std::env::var("PATH").unwrap_or_default());
    cmd.args([config.to_str().unwrap(), doc.to_str().unwrap()]);
    cmd.args(["--live-state", live_state_path(&home).to_str().unwrap()]);
    cmd.args(["--out", out.to_str().unwrap()]);
    cmd.stdout(Stdio::piped());
    cmd.stderr(Stdio::piped());
    own_group(&mut cmd);
    // SIG_IGN on SIGHUP before exec -- exactly what `nohup` itself does,
    // and what `sighup_is_already_ignored` (`main.rs`) checks for; a
    // child's own disposition set this way survives `exec` unchanged.
    unsafe {
        cmd.pre_exec(|| {
            if libc::signal(libc::SIGHUP, libc::SIG_IGN) == libc::SIG_ERR {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut child = TestChild {
        child: cmd
            .spawn()
            .expect("spawn electricity under a SIG_IGN SIGHUP"),
    };
    wait_until_running(&home);
    child.send(libc::SIGHUP);
    std::thread::sleep(Duration::from_millis(500));
    assert!(
        child.child.try_wait().unwrap().is_none(),
        "a SIGHUP ignored on entry must never cancel the run"
    );
    child.send(libc::SIGINT);
    let status = child
        .wait_timeout(Duration::from_secs(30))
        .expect("electricity exited after SIGINT");
    assert_eq!(status.code(), Some(130));
    assert!(out.exists());
}

#[cfg(unix)] // Windows has no such signal.
#[test]
fn a_double_sighup_still_exits_129_cleanly() {
    let home = TempHome::new("double-sighup");
    let config = home.write("config.json", "{}");
    let doc = home.write("doc.yml", LONG_SLEEP_DOC);
    let out = home.path.join("out.json");
    let mut child = spawn(&home, &config, &doc, &["--out", out.to_str().unwrap()]);
    wait_until_running(&home);
    child.send(libc::SIGHUP);
    std::thread::sleep(Duration::from_millis(10));
    // SIGHUP is never a second signal (issue #431's Signals section) --
    // a second one here must not race the first's own cleanup to an
    // early/different exit.
    child.send(libc::SIGHUP);
    let status = child
        .wait_timeout(Duration::from_secs(30))
        .expect("electricity exited after a double SIGHUP");
    assert_eq!(status.code(), Some(129));
    assert!(out.exists());
}

/// Ctrl+C in a terminal that closes at once: both signals wait when the process
/// has its turn again, and the hangup must not make a second one of the interrupt.
#[cfg(unix)] // Windows has no such signal.
#[test]
fn a_sigint_and_a_sighup_at_once_still_run_finally() {
    const DOC: &str = "\
effects:
  - {name: slow, type: tool, provider: sleep, params: {seconds: 90}}
finally:
  - {name: cleanup, type: tool, provider: json, params: {mode: parse, input: \"1\"}}
";
    for round in 0..8 {
        let home = TempHome::new(&format!("sigint-sighup-{round}"));
        let config = home.write("config.json", "{}");
        let doc = home.write("doc.yml", DOC);
        let out = home.path.join("out.json");
        let mut child = spawn(&home, &config, &doc, &["--out", out.to_str().unwrap()]);
        wait_until_started(&home, &["prime.slow"]);
        for signum in [libc::SIGSTOP, libc::SIGINT, libc::SIGHUP, libc::SIGCONT] {
            child.send(signum);
        }
        let status = child.wait_timeout(Duration::from_secs(30));
        let code = status.expect("it ended").code();
        assert!(matches!(code, Some(129 | 130)), "{code:?}");
        assert_finally_ran(&out);
    }
}

#[test]
fn a_second_sigint_during_a_blocking_finally_exits_immediately_with_no_out() {
    let home = TempHome::new("double-sigint");
    let config = home.write("config.json", "{}");
    let doc = home.write("doc.yml", &long_finally_doc());
    let out = home.path.join("out.json");
    let events = home.path.join("events.jsonl");
    let mut child = spawn(
        &home,
        &config,
        &doc,
        &[
            "--out",
            out.to_str().unwrap(),
            "--events",
            events.to_str().unwrap(),
        ],
    );
    wait_until_running(&home);
    // The first SIGINT cancels the root `sleep` and starts `finally:`
    // (its own 60-second sleep) -- a second SIGINT shortly after, while
    // that `finally:` is still blocking, must exit at once rather than
    // waiting for it.
    child.send(libc::SIGINT);
    std::thread::sleep(Duration::from_millis(2000));
    child.send(libc::SIGINT);
    let status = child
        .wait_timeout(Duration::from_secs(30))
        .expect("a second SIGINT exits immediately, not after finally's own 60s sleep");
    assert_eq!(status.code(), Some(130));
    // No `--out` at all for a second-signal exit (issue #431's Signals
    // section: "no `--out`, no `run_end`").
    assert!(!out.exists());
    // The events file got at least one write
    // (run_start, and likely a start for the root `sleep`) before the
    // second signal cut the process off -- but never a run_end line,
    // which only `EventLog::run_end` (called after `execute_root`
    // returns) would ever add.
    if events.exists() {
        let events_text = fs::read_to_string(&events).unwrap();
        assert!(
            !events_text.contains("\"run_end\""),
            "a second-signal exit must never write run_end: {events_text}"
        );
    }
}

#[test]
fn a_queued_tree_branch_never_starts() {
    // A tree `dynamic` with `max_concurrency: 1` and two branches, the
    // first a long sleep and the second a `fail` tool that would
    // otherwise prove it ran by writing an error into the final state --
    // cancelling before the first branch finishes must mean the second
    // (queued) branch is never dispatched at all, so the final state
    // has no trace of it (DESIGN.md §6.5/§6.9's own "queued tree
    // branches never start" rule). The first one is there, cut off (#1238).
    const DOC: &str = "\
effects:
  - name: fanout
    type: dynamic
    flow: tree
    max_concurrency: 1
    effects:
      - name: first
        type: tool
        provider: sleep
        params: {seconds: 90}
      - name: second
        type: tool
        provider: fail
        params: {}
";
    let home = TempHome::new("queued-branch");
    let config = home.write("config.json", "{}");
    let doc = home.write("doc.yml", DOC);
    let out = home.path.join("out.json");
    let events = home.path.join("events.jsonl");
    let mut child = spawn(
        &home,
        &config,
        &doc,
        &[
            "--out",
            out.to_str().unwrap(),
            "--events",
            events.to_str().unwrap(),
        ],
    );
    let live_before_signal = wait_until_started(&home, &["prime.fanout.first"]);
    assert!(
        live_before_signal["prime"]["fanout"]["second"]["meta"]["created_at"].is_null(),
        "the second (queued) branch must not already be running when the \
         signal is sent, or the event-log check below (no start event for \
         it) would prove nothing: {live_before_signal}"
    );
    child.send(libc::SIGINT);
    let status = child
        .wait_timeout(Duration::from_secs(30))
        .expect("electricity exited after SIGINT");
    assert_eq!(status.code(), Some(130));
    let events_text = fs::read_to_string(&events).unwrap();
    assert!(
        events_text.contains("\"path\":\"prime.fanout.first\""),
        "the first branch must have logged its own start event: {events_text}"
    );
    assert!(
        !events_text.contains("\"path\":\"prime.fanout.second\""),
        "a queued branch must never have started: {events_text}"
    );
    let state: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&out).unwrap()).unwrap();
    let fanout = &state["prime"]["fanout"];
    let cut_off = &fanout["first"]["meta"];
    assert!(cut_off["created_at"].is_string() && cut_off["completed_at"].is_null());
    assert!(fanout["second"].is_null(), "{state}");
    assert_eq!(fanout["meta"]["error"], "Interrupted (Ctrl-C/SIGINT)");
}

/// Issue #469/#796 -- the
/// `runtime.state.record_children` config is off here, the common
/// case: a SIGINT while a `use` child is running must exit 130, leave
/// no trace of the child's own effect having run, and -- since #796 --
/// record the same `completed_at`/`error` an interrupted `dynamic`
/// already does, so the use node ends `ok: false` in `--events` and
/// `--resume` still reruns it (`error` is set *alongside*
/// `completed_at`, never without it). `VmError::Cancelled` still
/// bypasses `execute_use`'s own output-mapping/retry bookkeeping
/// entirely (the same rule every other container follows), so the
/// child's own full-passthrough keys (which only ever land on a
/// *successful* child run, or -- separately -- on a `record_children`
/// graft, exercised by this module's own
/// `sigint_during_a_use_child_with_record_children_keeps_its_finished_steps`)
/// never appear at all.
#[test]
fn sigint_during_a_use_child_without_record_children_exits_130_with_no_leftover_child_effects() {
    const DOC: &str = "\
effects:
  - name: wrapper
    type: use
    inline: |
      effects:
        - name: slow
          type: tool
          provider: sleep
          params: {seconds: 90}
finally:
  - name: cleanup
    type: tool
    provider: sleep
    params: {seconds: 5}
";
    let home = TempHome::new("sigint-use-child");
    let config = home.write("config.json", "{}");
    let doc = home.write("doc.yml", DOC);
    let out = home.path.join("out.json");
    let mut child = spawn(&home, &config, &doc, &["--out", out.to_str().unwrap()]);
    // The child's own step never gets merged onto the use node at all
    // once cancelled (the very thing this test proves below), so this
    // wait is what establishes the precondition the assertions below
    // rely on: the child's step was actually running -- not merely
    // that `--live-state` existed -- when the signal was sent.
    wait_until_started(&home, &["prime.wrapper.slow"]);
    child.send(libc::SIGINT);
    let status = child
        .wait_timeout(Duration::from_secs(30))
        .expect("electricity exited after SIGINT");
    assert_eq!(status.code(), Some(130));
    assert!(out.exists());
    assert_finally_ran(&out);
    let state: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&out).unwrap()).unwrap();
    let wrapper = &state["prime"]["wrapper"];
    assert!(
        !wrapper["meta"]["completed_at"].is_null(),
        "#796: a use node cancelled mid-child must still record \
         completed_at, the same way an interrupted dynamic does: {state}"
    );
    assert_eq!(
        wrapper["meta"]["error"], "Interrupted (Ctrl-C/SIGINT)",
        "got {state}"
    );
    assert!(
        wrapper.get("slow").is_none(),
        "the child's own effect must never be merged onto the use node \
         when the run was cancelled before it finished: {state}"
    );
    assert!(
        wrapper["meta"]["child_errors"].is_null(),
        "cof's own cancellation path (`except BaseException`) never \
         collects child_errors, record_children or not: {state}"
    );
}

/// Issue #727/#796 follow-up: with `runtime.state.record_children` on, a
/// `use` cancelled mid-child must keep the same shape
/// `core/use.py::UseRuntime.execute`'s own `except BaseException`
/// leaves -- the finished step's record grafted onto the use node
/// unchanged, the in-progress one grafted with its own meta so far but
/// no `completed_at`, `meta.child_errors` left `None` (never the
/// interrupt text) -- and, since #796, the use node's own
/// `completed_at`/`error` recorded the same way an interrupted
/// `dynamic` already does.
#[test]
fn sigint_during_a_use_child_with_record_children_keeps_its_finished_steps() {
    let home = TempHome::new("sigint-use-child-record-children");
    let started = home.path.join("started");
    const DOC_TEMPLATE: &str = "\
effects:
  - name: wrapper
    type: use
    inline: |
      effects:
        - name: quick
          type: tool
          provider: json
          params: {mode: parse, input: '{\"ok\": true}'}
        - name: slow
          type: tool
          provider: shell
          params:
            command: bash
            args: [\"-c\", \"touch started; exec sleep 60\"]
            allowed_commands: [\"bash\"]
            cwd: \"HOME_PATH_PLACEHOLDER\"
finally:
  - name: cleanup
    type: tool
    provider: sleep
    params: {seconds: 5}
";
    let doc_text = DOC_TEMPLATE.replace(
        "HOME_PATH_PLACEHOLDER",
        &home.path.display().to_string().replace('\\', "/"),
    );
    let config = home.write(
        "config.json",
        r#"{"runtime": {"state": {"record_children": true}}}"#,
    );
    let doc = home.write("doc.yml", &doc_text);
    let out = home.path.join("out.json");
    let mut child = spawn(&home, &config, &doc, &["--out", out.to_str().unwrap()]);
    wait_until_running(&home);
    wait_for_file(&started);
    child.send(libc::SIGINT);
    let status = child
        .wait_timeout(Duration::from_secs(30))
        .expect("electricity exited after SIGINT");
    assert_eq!(status.code(), Some(130));
    assert!(out.exists());
    assert_finally_ran(&out);
    let state: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&out).unwrap()).unwrap();
    let wrapper = &state["prime"]["wrapper"];
    assert!(
        !wrapper["meta"]["completed_at"].is_null(),
        "#796: a use node cancelled mid-child must still record \
         completed_at, the same way an interrupted dynamic does: {state}"
    );
    assert_eq!(
        wrapper["meta"]["error"], "Interrupted (Ctrl-C/SIGINT)",
        "got {state}"
    );
    assert!(
        wrapper["meta"]["child_errors"].is_null(),
        "cof's own cancellation path never collects child_errors, even \
         with record_children on: {state}"
    );
    assert!(
        !wrapper["quick"]["meta"]["completed_at"].is_null(),
        "the child's own finished step must survive the graft: {state}"
    );
    assert!(
        wrapper["slow"]["meta"]["created_at"].is_string(),
        "the child's own in-progress step must still be grafted, with \
         whatever meta it got to: {state}"
    );
    assert!(
        wrapper["slow"]["meta"]["completed_at"].is_null(),
        "the child's own in-progress step must never look finished: {state}"
    );
}

/// Not `#[ignore]`: proves the test harness itself (process group,
/// signal delivery, teardown) works today, without needing any
/// effect type's own support -- a `--help` child isn't long-running, so SIGINT just has to reach it
/// (or it finishes before the signal does, either is fine) without
/// hanging or leaking a process.
#[cfg(unix)] // On Windows, nobody hears an interrupt that is too early.
#[test]
fn the_test_harness_can_spawn_and_signal_a_child_without_hanging() {
    let home = TempHome::new("harness-smoke");
    let mut cmd = Command::new(bin());
    only_home(&mut cmd, &home.path);
    cmd.arg("--help");
    cmd.stdout(Stdio::piped());
    cmd.stderr(Stdio::piped());
    own_group(&mut cmd);
    let mut child = TestChild {
        child: cmd.spawn().unwrap(),
    };
    child.send(libc::SIGINT);
    let status = child
        .wait_timeout(Duration::from_secs(30))
        .expect("a --help child exits promptly");
    // `--help` has no run to interrupt, so it never arms any signal
    // handler of its own -- either it already finished (exit 0) or
    // SIGINT's own default disposition ended it before that (a
    // signal-terminated `ExitStatus` reports via `.signal()`, not
    // `.code()`); either is a pass for this smoke test, which only
    // cares that nothing hung and the child is accounted for.
    use std::io::Write as _;
    use std::os::unix::process::ExitStatusExt as _;
    assert!(status.code().is_some() || status.signal().is_some());
    let _ = std::io::stdout().flush();
}

/// `prime.x`: 2 replies; `prime.y`: 1 -- fixed counts
/// `electricity-cli/tests/leftover_export.rs`'s own
/// `LEFTOVER_EXPORT_FIXTURE` also uses, so a reader comparing the two
/// files sees the identical fixture and expected result. The
/// `test-tools`-only register hook's own `check()` call leaves these
/// fully untouched (it never dispatches `generate()`) -- the exact
/// shape `generate_scripted_corpus.py`'s own
/// `a_single_preflight_only_instance_reports_every_path_at_its_full_count`
/// merge case already verifies against Circuitry's own
/// `ScriptedAdapter.check`/`_merge_leftover_replies`, the functions
/// `cof run`'s own preflight and `atexit` hook call for a document
/// whose top-level `adapter: scripted` is never actually dispatched.
const LEFTOVER_EXPORT_FIXTURE: &str =
    "prime.x:\n  - text: one\n  - text: two\nprime.y:\n  - text: only\n";

fn expected_leftover_export_counts() -> serde_json::Value {
    serde_json::json!({"prime.x": 2, "prime.y": 1})
}

/// [`spawn`], plus the `test-tools`-only register hook
/// (`ELECTRICITY_TEST_SCRIPTED_REGISTER_REPLIES_FILE`) and the export
/// target (`CIRCUITRY_TEST_SCRIPTED_LEFTOVER_REPLIES_FILE`) issue
/// #478's own exit-path tests below need -- *home*'s own
/// `replies.yaml` is always [`LEFTOVER_EXPORT_FIXTURE`].
fn spawn_with_leftover_export_hook(
    home: &TempHome,
    config: &Path,
    doc: &Path,
    extra_args: &[&str],
    export: &Path,
) -> TestChild {
    let replies = home.write("replies.yaml", LEFTOVER_EXPORT_FIXTURE);
    let mut cmd = Command::new(bin());
    only_home(&mut cmd, &home.path);
    cmd.env("PATH", std::env::var("PATH").unwrap_or_default());
    cmd.env("ELECTRICITY_TEST_SCRIPTED_REGISTER_REPLIES_FILE", &replies);
    cmd.env("CIRCUITRY_TEST_SCRIPTED_LEFTOVER_REPLIES_FILE", export);
    cmd.args([config.to_str().unwrap(), doc.to_str().unwrap()]);
    cmd.args(["--live-state", live_state_path(home).to_str().unwrap()]);
    cmd.args(extra_args);
    cmd.stdout(Stdio::piped());
    cmd.stderr(Stdio::piped());
    own_group(&mut cmd);
    TestChild {
        child: cmd
            .spawn()
            .expect("spawn electricity with the leftover-export register hook"),
    }
}

fn assert_export_has_the_fixtures_full_counts(export: &Path) {
    let text = fs::read_to_string(export)
        .unwrap_or_else(|e| panic!("export file {} should exist: {e}", export.display()));
    let got: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(got, expected_leftover_export_counts());
}

/// Issue #478's own exit-path wiring: `electricity::write_leftover_export`
/// runs on a *first* SIGINT's own handled exit (130), writing the
/// register hook's own registered full counts -- exactly as it would
/// on an ordinary exit 0/1 (`tests/leftover_export.rs`'s own
/// `test-tools`-gated coverage).
#[test]
fn sigint_exit_writes_the_registered_full_counts() {
    let home = TempHome::new("sigint-export-hook");
    let config = home.write("config.json", "{}");
    let doc = home.write("doc.yml", LONG_SLEEP_DOC);
    let out = home.path.join("out.json");
    let export = home.path.join("leftover-export.json");
    let mut child = spawn_with_leftover_export_hook(
        &home,
        &config,
        &doc,
        &["--out", out.to_str().unwrap()],
        &export,
    );
    wait_until_running(&home);
    child.send(libc::SIGINT);
    let status = child
        .wait_timeout(Duration::from_secs(30))
        .expect("electricity exited after SIGINT");
    assert_eq!(status.code(), Some(130));
    assert!(out.exists());
    assert_export_has_the_fixtures_full_counts(&export);
}

/// The same proof as above, for SIGTERM's own handled exit (143).
#[cfg(unix)] // Windows has no such signal.
#[test]
fn sigterm_exit_writes_the_registered_full_counts() {
    let home = TempHome::new("sigterm-export-hook");
    let config = home.write("config.json", "{}");
    let doc = home.write("doc.yml", LONG_SLEEP_DOC);
    let out = home.path.join("out.json");
    let export = home.path.join("leftover-export.json");
    let mut child = spawn_with_leftover_export_hook(
        &home,
        &config,
        &doc,
        &["--out", out.to_str().unwrap()],
        &export,
    );
    wait_until_running(&home);
    child.send(libc::SIGTERM);
    let status = child
        .wait_timeout(Duration::from_secs(30))
        .expect("electricity exited after SIGTERM");
    assert_eq!(status.code(), Some(143));
    assert!(out.exists());
    assert_export_has_the_fixtures_full_counts(&export);
}

/// The same proof as above, for SIGHUP's own handled exit (129).
#[cfg(unix)] // Windows has no such signal.
#[test]
fn sighup_exit_writes_the_registered_full_counts() {
    let home = TempHome::new("sighup-export-hook");
    let config = home.write("config.json", "{}");
    let doc = home.write("doc.yml", LONG_SLEEP_DOC);
    let out = home.path.join("out.json");
    let export = home.path.join("leftover-export.json");
    let mut child = spawn_with_leftover_export_hook(
        &home,
        &config,
        &doc,
        &["--out", out.to_str().unwrap()],
        &export,
    );
    wait_until_running(&home);
    child.send(libc::SIGHUP);
    let status = child
        .wait_timeout(Duration::from_secs(30))
        .expect("electricity exited after SIGHUP");
    assert_eq!(status.code(), Some(129));
    assert!(out.exists());
    assert_export_has_the_fixtures_full_counts(&export);
}

/// A *second* SIGINT's own hard `std::process::exit` skips every
/// destructor, `write_leftover_export`'s own call site included
/// (issue #431's Signals section: "no `--out`, no `run_end`" for a
/// second-signal exit; the same `arm_signals`-armed hard exit never
/// reaches `main`'s own tail at all) -- the export must stay absent
/// even though the register hook ran and an instance is sitting in
/// the registry, same as Python's own `os._exit` skipping `atexit`.
#[test]
fn a_second_sigint_still_writes_no_export_even_though_an_instance_is_registered() {
    let home = TempHome::new("double-sigint-export-hook");
    let config = home.write("config.json", "{}");
    let doc = home.write("doc.yml", &long_finally_doc());
    let out = home.path.join("out.json");
    let export = home.path.join("leftover-export.json");
    let mut child = spawn_with_leftover_export_hook(
        &home,
        &config,
        &doc,
        &["--out", out.to_str().unwrap()],
        &export,
    );
    wait_until_running(&home);
    child.send(libc::SIGINT);
    std::thread::sleep(Duration::from_millis(2000));
    child.send(libc::SIGINT);
    let status = child
        .wait_timeout(Duration::from_secs(30))
        .expect("electricity exited after a second SIGINT");
    assert_eq!(status.code(), Some(130));
    assert!(!out.exists());
    assert!(
        !export.exists(),
        "a second signal's own hard exit must never write the export, \
         even though the register hook already ran"
    );
}

/// What *wait* gives. A wait for something that electricity never does would hold
/// the tests up for ever: after 30 seconds this one fails, and says *what* it was.
#[cfg(unix)]
fn within_30_seconds<T: Send + 'static>(
    what: &str,
    wait: impl FnOnce() -> T + Send + 'static,
) -> T {
    let (done, is_done) = std::sync::mpsc::channel();
    std::thread::spawn(move || done.send(wait()));
    let given = is_done.recv_timeout(Duration::from_secs(30));
    given.unwrap_or_else(|_| panic!("{what}"))
}

/// A run that is over: what is left to write, and to whom a signal goes then.
#[cfg(unix)]
mod after_the_run {
    use super::*;
    use std::ffi::CString;
    use std::io::{Read, Write};
    use std::os::fd::{AsRawFd, FromRawFd};
    use std::os::unix::process::{CommandExt, ExitStatusExt};

    /// Longer than what a pipe holds.
    fn long_state(home: &TempHome) -> (PathBuf, PathBuf) {
        let long = "x".repeat(300_000);
        let document = format!("effects:\n  - {{name: a, type: yield, template: {long}}}\n");
        (
            home.write("config.json", "{}"),
            home.write("doc.yml", &document),
        )
    }

    fn command(home: &TempHome, args: &[&Path]) -> Command {
        let mut command = Command::new(bin());
        only_home(&mut command, &home.path);
        command.args(args).current_dir(&home.path);
        command.stdout(Stdio::piped()).stderr(Stdio::piped());
        own_group(&mut command);
        command
    }

    /// Waits until there is something to read, and leaves it there.
    fn wait_for_output(child: &TestChild) {
        let mut ready = libc::pollfd {
            fd: child.child.stdout.as_ref().unwrap().as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: one descriptor, which `child` keeps open.
        assert_eq!(unsafe { libc::poll(&mut ready, 1, 30_000) }, 1);
    }

    #[test]
    fn a_signal_ends_electricity_while_nobody_reads_the_state() {
        for signum in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
            let home = TempHome::new("unread-state");
            let (config, document) = long_state(&home);
            let mut child = TestChild {
                child: command(&home, &[&config, &document]).spawn().unwrap(),
            };
            wait_for_output(&child);
            child.send(signum);
            let status = child.wait_timeout(Duration::from_secs(30));
            assert_eq!(status.expect("it goes on").signal(), Some(signum));
        }
    }

    #[test]
    fn a_hangup_that_nohup_ignores_stays_ignored() {
        let home = TempHome::new("nohup-state");
        let (config, document) = long_state(&home);
        let mut command = command(&home, &[&config, &document]);
        // SAFETY: `signal` may be called between a fork and an exec.
        unsafe {
            command.pre_exec(|| {
                libc::signal(libc::SIGHUP, libc::SIG_IGN);
                Ok(())
            });
        }
        let mut child = TestChild {
            child: command.spawn().unwrap(),
        };
        wait_for_output(&child);
        child.send(libc::SIGHUP);
        let stdout = child.child.stdout.take().unwrap();
        let state = read_to_the_end(stdout);
        serde_json::from_str::<serde_json::Value>(&state).unwrap();
        let status = child.wait_timeout(Duration::from_secs(30)).unwrap();
        assert_eq!(status.code(), Some(0));
    }

    /// A pipe with a name: who writes to it waits for who reads.
    fn named_pipe(home: &TempHome, name: &str) -> PathBuf {
        let path = home.path.join(name);
        let c_path = CString::new(path.to_str().unwrap()).unwrap();
        // SAFETY: the path ends in a zero.
        assert_eq!(unsafe { libc::mkfifo(c_path.as_ptr(), 0o600) }, 0);
        path
    }

    fn read_to_the_end(mut from: impl Read + Send + 'static) -> String {
        within_30_seconds("electricity never wrote it", move || {
            let mut text = String::new();
            // A signal while electricity waits for the reader of a named pipe can
            // have it open that a second time, and the first time ends with nothing.
            while text.is_empty() {
                from.read_to_string(&mut text).unwrap();
                std::thread::sleep(Duration::from_millis(1));
            }
            text
        })
    }

    /// For a [`named_pipe`]: until electricity opens it, this waits.
    fn open(pipe: PathBuf) -> fs::File {
        let what = format!("electricity never opened {}", pipe.display());
        within_30_seconds(&what, move || fs::File::open(pipe).unwrap())
    }

    fn assert_interrupted(child: &mut TestChild) {
        let status = child.wait_timeout(Duration::from_secs(30));
        let code = status.expect("it goes on").code();
        let summary = read_to_the_end(child.child.stdout.take().unwrap());
        assert_eq!(code, Some(130), "{summary}");
        let summary: serde_json::Value = serde_json::from_str(&summary).unwrap();
        assert_eq!(summary["error"], "Interrupted (Ctrl-C/SIGINT)");
    }

    #[test]
    fn a_signal_while_out_is_written_leaves_it_whole() {
        let home = TempHome::new("signal-in-out");
        let (config, document) = long_state(&home);
        let out = named_pipe(&home, "out.json");
        let args = [&config, &document, Path::new("--out"), &out];
        let mut child = TestChild {
            child: command(&home, &args).spawn().unwrap(),
        };
        // It has the pipe open now, and can't write all of it before this reads.
        let out = open(out);
        child.send(libc::SIGINT);
        let state: serde_json::Value = serde_json::from_str(&read_to_the_end(out)).unwrap();
        assert_eq!(
            state["prime"]["a"]["value"].as_str().unwrap().len(),
            300_000
        );
        assert_interrupted(&mut child);
    }

    #[test]
    fn a_signal_while_the_leftover_replies_are_written_leaves_them_whole() {
        let home = TempHome::new("signal-in-export");
        let (config, document) = long_state(&home);
        let replies = home.write("replies.yaml", LEFTOVER_EXPORT_FIXTURE);
        let export = named_pipe(&home, "export.json");
        let (events, out) = (home.path.join("events.jsonl"), home.path.join("out.json"));
        let mut args = vec![config.as_path(), &document, Path::new("--out"), &out];
        args.extend([Path::new("--events"), &events]);
        let mut command = command(&home, &args);
        command.env("ELECTRICITY_TEST_SCRIPTED_REGISTER_REPLIES_FILE", replies);
        command.env("CIRCUITRY_TEST_SCRIPTED_LEFTOVER_REPLIES_FILE", &export);
        let mut child = TestChild {
            child: command.spawn().unwrap(),
        };
        wait_for_the_runs_end(&events);
        // It is on its way to the pipe, or waits there for its reader.
        std::thread::sleep(Duration::from_millis(200));
        child.send(libc::SIGINT);
        let replies = read_to_the_end(open(export));
        let replies: serde_json::Value = serde_json::from_str(&replies).unwrap();
        assert_eq!(replies, expected_leftover_export_counts());
        assert_interrupted(&mut child);
        assert!(out.exists());
    }

    fn wait_for_the_runs_end(events: &Path) {
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        while !fs::read_to_string(events).is_ok_and(|text| text.contains("run_end")) {
            assert!(std::time::Instant::now() < deadline, "the run never ended");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// A run whose output goes to a pipe that is full. It has written `--out`, and
    /// waits with its summary for somebody who reads.
    fn waits_with_its_summary(home: &TempHome) -> (TestChild, fs::File) {
        let mut ends = [0; 2];
        // SAFETY: two new descriptors, each owned by one file from here on.
        let (reader, mut writer) = unsafe {
            assert_eq!(libc::pipe(ends.as_mut_ptr()), 0);
            for end in ends {
                libc::fcntl(end, libc::F_SETFD, libc::FD_CLOEXEC);
            }
            (
                fs::File::from_raw_fd(ends[0]),
                fs::File::from_raw_fd(ends[1]),
            )
        };
        // SAFETY: plain calls on a descriptor that `writer` keeps open.
        let blocks = |flag: i32| unsafe { libc::fcntl(writer.as_raw_fd(), libc::F_SETFL, flag) };
        blocks(libc::O_NONBLOCK);
        while (&writer).write(b" ").is_ok() {}
        blocks(0);
        writer.flush().unwrap();

        let (config, document) = long_state(home);
        let (events, out) = (home.path.join("events.jsonl"), home.path.join("out.json"));
        let mut args = vec![config.as_path(), &document, Path::new("--out"), &out];
        args.extend([Path::new("--events"), &events]);
        let mut command = command(home, &args);
        command.stdout(writer);
        let child = TestChild {
            child: command.spawn().unwrap(),
        };
        wait_for_the_runs_end(&events);
        std::thread::sleep(Duration::from_millis(200));
        (child, reader)
    }

    #[test]
    fn a_signal_while_the_summary_is_written_leaves_it_whole_and_counts() {
        let home = TempHome::new("signal-in-summary");
        let (mut child, reader) = waits_with_its_summary(&home);
        child.send(libc::SIGINT);
        serde_json::from_str::<serde_json::Value>(&read_to_the_end(reader)).unwrap();
        let status = child.wait_timeout(Duration::from_secs(30)).unwrap();
        assert_eq!(status.code(), Some(130));
    }

    #[test]
    fn a_second_signal_ends_a_summary_that_nobody_reads() {
        let home = TempHome::new("unread-summary");
        let (mut child, _reader) = waits_with_its_summary(&home);
        child.send(libc::SIGINT);
        child.send(libc::SIGTERM);
        let status = child.wait_timeout(Duration::from_secs(30));
        let code = status.expect("it goes on").code();
        assert!(matches!(code, Some(130 | 143)), "{code:?}");
    }
}

/// Programs of `runtime.secrets`, and the checks before a run.
#[cfg(unix)]
mod what_a_run_waits_for {
    use super::*;
    use std::io::Read;
    use std::time::Instant;

    /// A run whose `shell` gets a secret from a program that notes the pids of
    /// itself and of one that it starts, and waits for the file `go`, or for the
    /// end of electricity.
    fn with_a_secret(home: &TempHome, document: &str) -> TestChild {
        let script = "echo $$ > pids; sleep 60 & echo $! >> pids; touch started; \
             echo SEK''RET; echo SEK''RET >&2; until [ -e go ] || ! kill -0 $PPID; do sleep 0.02; done; kill $!";
        let config = serde_json::json!({"runtime": {
            "secrets": {"one": {"command": ["sh", "-c", script]}},
            "plugins": {"shell": {"env": {"A": {"secret": "one"}}}}}});
        let config = home.write("config.json", &config.to_string());
        let document = home.write("doc.yml", document);
        let mut command = Command::new(bin());
        only_home(&mut command, &home.path);
        command.env("PATH", std::env::var("PATH").unwrap_or_default());
        command.args([&config, &document]).current_dir(&home.path);
        command.args(["--out", "out.json", "--events", "events.jsonl"]);
        command.args(["--live-state", "live-state.json"]);
        command.stdout(fs::File::create(home.path.join("stdout")).unwrap());
        command.stderr(fs::File::create(home.path.join("stderr")).unwrap());
        own_group(&mut command);
        TestChild {
            child: command.spawn().unwrap(),
        }
    }

    const STEP: &str = "{name: a, type: tool, provider: shell, on_error: continue, params: \
         {command: touch, args: [ran], allowed_commands: [touch]}}";

    /// Nothing is left of the secret's program, and nothing tells what it printed.
    fn assert_no_trace(home: &TempHome) {
        for pid in fs::read_to_string(home.path.join("pids")).unwrap().lines() {
            let pid: i32 = pid.parse().unwrap();
            let deadline = std::time::Instant::now() + Duration::from_secs(30);
            // SAFETY: signal 0 only asks whether the process is there.
            while unsafe { libc::kill(pid, 0) } == 0 {
                assert!(std::time::Instant::now() < deadline, "{pid} still runs");
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        for name in [
            "out.json",
            "events.jsonl",
            "live-state.json",
            "stdout",
            "stderr",
        ] {
            let text = fs::read_to_string(home.path.join(name)).unwrap_or_default();
            assert!(!text.contains("SEKRET"), "{name}: {text}");
        }
    }

    #[test]
    fn a_first_signal_ends_a_secrets_program() {
        let home = TempHome::new("secret");
        let mut child = with_a_secret(&home, &format!("effects:\n  - {STEP}\n"));
        wait_for_file(&home.path.join("started"));
        child.send(libc::SIGINT);
        let status = child.wait_timeout(Duration::from_secs(30));
        assert_eq!(status.expect("it goes on").code(), Some(130));
        assert_no_trace(&home);
        assert!(!home.path.join("ran").exists());
        let state = fs::read_to_string(home.path.join("out.json")).unwrap();
        let state: serde_json::Value = serde_json::from_str(&state).unwrap();
        assert!(state["prime"]["a"]["meta"]["error"].is_null(), "{state}");
    }

    /// The signal comes in the body, and the secret is one of `finally:`.
    fn in_a_finally(home: &TempHome) -> TestChild {
        let document = format!(
            "effects:\n  - {{name: slow, type: tool, provider: sleep, params: {{seconds: 90}}}}\n\
             finally:\n  - {STEP}\n"
        );
        let child = with_a_secret(home, &document);
        wait_until_started(home, &["prime.slow"]);
        child.send(libc::SIGINT);
        wait_for_file(&home.path.join("started"));
        child
    }

    #[test]
    fn a_signal_from_before_leaves_the_secret_of_a_finally_alone() {
        let home = TempHome::new("secret-finally");
        let mut child = in_a_finally(&home);
        home.write("go", "");
        let status = child.wait_timeout(Duration::from_secs(30));
        assert_eq!(status.expect("it goes on").code(), Some(130));
        assert!(home.path.join("ran").exists());
        assert_no_trace(&home);
    }

    #[test]
    fn a_second_signal_ends_the_secrets_program_of_a_finally() {
        let home = TempHome::new("secret-second");
        let mut child = in_a_finally(&home);
        child.send(libc::SIGINT);
        let status = child.wait_timeout(Duration::from_secs(30));
        assert_eq!(status.expect("it goes on").code(), Some(130));
        assert!(!home.path.join("ran").exists() && !home.path.join("out.json").exists());
        assert_no_trace(&home);
    }

    /// Nothing can end the lookup of a host name, which takes as long as a name
    /// server doesn't answer. The run is over all the same.
    #[test]
    fn a_signal_does_not_wait_for_what_nothing_can_end() {
        let home = TempHome::new("lookup");
        let config = home.write("config.json", "{}");
        let document = "effects:\n  - {name: slow, type: tool, provider: sleep, \
             params: {seconds: 60, blocking: true}}\n";
        let document = home.write("doc.yml", document);
        let out = home.path.join("out.json");
        let mut child = spawn(&home, &config, &document, &["--out", out.to_str().unwrap()]);
        wait_until_started(&home, &["prime.slow"]);
        child.send(libc::SIGINT);
        let status = child.wait_timeout(Duration::from_secs(30));
        assert_eq!(status.expect("it goes on").code(), Some(130));
        assert!(out.exists());
    }

    #[test]
    fn a_signal_ends_the_wait_for_an_adapter_before_the_run() {
        // It takes the question, and never answers.
        let model = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = model.local_addr().unwrap();
        for (signum, code) in [
            (libc::SIGINT, 130),
            (libc::SIGTERM, 143),
            (libc::SIGHUP, 129),
        ] {
            let home = TempHome::new("adapter-check");
            let config = format!(
                r#"{{"runtime": {{"adapters": {{"ollama": {{"base_url": "http://{address}"}}}}}}}}"#
            );
            let config = home.write("config.json", &config);
            let document = format!("adapter: ollama\neffects:\n  - {STEP}\n");
            let document = home.write("doc.yml", &document);
            let out = home.path.join("out.json");
            let mut child = spawn(&home, &config, &document, &["--out", out.to_str().unwrap()]);
            let model = model.try_clone().unwrap();
            let asked = within_30_seconds("no adapter was asked", move || model.accept().unwrap());
            let since = Instant::now();
            child.send(signum);
            // The check gives up after two seconds by itself.
            let hung_up = move || (&asked.0).read_to_end(&mut Vec::new());
            within_30_seconds("it still waits", hung_up).unwrap();
            assert!(since.elapsed() < Duration::from_millis(1500));
            let status = child.wait_timeout(Duration::from_secs(30));
            assert_eq!(status.expect("it goes on").code(), Some(code));
            // It never began, so there is nothing to save.
            assert!(!out.exists());
        }
    }
}
