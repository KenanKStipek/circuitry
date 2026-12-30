//! Issue #461's follow-up to `signals.rs` (issue #431's own acceptance
//! criteria): SIGINT mid-`loop`, chain and tree flow -- the two
//! "Cancellation tests" sub-section cases #461's own test plan called
//! for, left unbuilt by PR #466. A
//! fresh file, not an edit to `signals.rs` itself
//! (see `docs/spec/vm-lanes.md` for which file owns this): same helpers, duplicated rather than
//! shared across `tests/` binaries, same convention `signals.rs`'s own
//! module doc comment explains (process group per child, SIGKILLed on
//! `Drop`, a `--live-state` readiness probe instead of a fixed sleep).
//!
//! Run explicitly:
//! ```sh
//! cargo test -p electricity-cli --features test-tools --test signals_loop
//! ```
//! (wired into `.github/workflows/electricity.yml` alongside `signals.rs`).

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
            "electricity-signals-loop-test-{tag}-{}",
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

struct TestChild {
    child: Child,
}

impl TestChild {
    fn send(&self, signum: i32) {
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

fn live_state_path(home: &TempHome) -> PathBuf {
    home.path.join("live-state.json")
}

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

/// Waits until the run's `--live-state` shows every step in `paths`
/// (dotted, from the state root) with a `meta.created_at`, so a signal
/// sent next lands while those steps run. The file merely existing is
/// not enough here: its first write happens before `execute_root`
/// starts, so a signal sent then can arrive before the loop is reached
/// at all, and the loop then has nothing to record.
fn wait_until_started(home: &TempHome, paths: &[&str]) {
    let path = live_state_path(home);
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    loop {
        let started = fs::read_to_string(&path)
            .ok()
            .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
            .is_some_and(|state| {
                paths.iter().all(|dotted| {
                    let node = dotted.split('.').fold(&state, |node, key| &node[key]);
                    node["meta"]["created_at"].is_string()
                })
            });
        if started {
            return;
        }
        if std::time::Instant::now() >= deadline {
            panic!(
                "{} never showed {paths:?} running within 30s: {}",
                path.display(),
                fs::read_to_string(&path).unwrap_or_default()
            );
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// A named chain `each` loop of 3 sleeping passes: SIGINT mid-pass-0
/// must stop the loop before pass 1 ever starts (chain flow runs one
/// pass at a time, so "no new pass starts" here just means the loop
/// never reaches `iter_1`), exit 130, still run `finally:`, and write
/// `--out` with cof's own interrupted-loop shape (#574, `core/loop.py`'s
/// own `except BaseException`): the loop records the interrupt exactly
/// like a failure -- `completed_passes`, `completed_at`, the interrupt
/// text as `meta.error` and `value.termination.detail` -- and the
/// cancellation still propagates past `on_error`. Pass 0's own
/// `iter_0` exists already (created up front, before that pass's body
/// ever dispatches), but its in-flight `sleep` never completes, so the
/// pass isn't in `completed_passes`.
const CHAIN_SLEEP_LOOP_DOC: &str = "\
effects:
  - name: seed
    type: tool
    provider: json
    params: {mode: parse, input: \"[1, 2, 3]\"}
  - name: shots
    type: loop
    each: {in: \"prime.seed.value\", as: item}
    body:
      - name: step
        type: tool
        provider: sleep
        params: {seconds: 90}
finally:
  - name: cleanup
    type: tool
    provider: sleep
    params: {seconds: 5}
";

#[test]
fn sigint_mid_chain_loop_pass_exits_130_runs_finally_and_starts_no_new_pass() {
    let home = TempHome::new("chain");
    let config = home.write("config.json", "{}");
    let doc = home.write("doc.yml", CHAIN_SLEEP_LOOP_DOC);
    let out = home.path.join("out.json");
    let mut child = spawn(&home, &config, &doc, &["--out", out.to_str().unwrap()]);
    wait_until_started(&home, &["prime.shots.iter_0.step"]);
    child.send(libc::SIGINT);
    let status = child
        .wait_timeout(Duration::from_secs(30))
        .expect("electricity exited after SIGINT");
    assert_eq!(status.code(), Some(130));
    assert!(out.exists());
    let state: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&out).unwrap()).unwrap();
    assert!(
        !state["prime"]["cleanup"].is_null(),
        "finally: never ran: {state}"
    );
    let shots = &state["prime"]["shots"];
    assert!(
        shots["iter_0"]["step"]["meta"]["completed_at"].is_null(),
        "pass 0's own in-flight sleep must never have completed: {state}"
    );
    assert!(
        shots["iter_1"].is_null(),
        "a cancelled chain loop must start no new pass after the signal: {state}"
    );
    assert_interrupt_recorded(shots, &state);
}

/// The loop's own record of an interrupt (#574): the failure path's own
/// `value`/`meta` writes, with no completed pass and the interrupt text.
fn assert_interrupt_recorded(shots: &serde_json::Value, state: &serde_json::Value) {
    assert_eq!(
        shots["value"],
        serde_json::json!({
            "iterations": 0,
            "termination": {"reason": "error", "detail": "Interrupted (Ctrl-C/SIGINT)"},
            "effects_by_iteration": [],
        }),
        "an interrupted loop records the failure-path value: {state}"
    );
    assert_eq!(
        shots["meta"]["error"], "Interrupted (Ctrl-C/SIGINT)",
        "an interrupted loop records the interrupt as its error: {state}"
    );
    assert!(
        shots["meta"]["completed_at"].is_string(),
        "an interrupted loop records its completed_at: {state}"
    );
    assert_eq!(
        shots["meta"]["completed_passes"],
        serde_json::json!([]),
        "no pass finished before the interrupt: {state}"
    );
}

/// A named tree `each` loop of 3 sleeping branches, `max_concurrency: 2`:
/// SIGINT while two are already running must mean the third (queued)
/// branch never starts at all (DESIGN.md's own "queued tree branches
/// never start" rule, already proven for `dynamic` in `signals.rs`'s own
/// `a_queued_tree_branch_never_starts` -- this is its `loop`-flavoured
/// twin), exit 130, and `finally:` still runs. The two that had begun
/// are in the loop's node, still open, and none is in `finished_passes`:
/// that is what `--resume` goes on from (#1221).
const TREE_SLEEP_LOOP_DOC: &str = "\
effects:
  - name: seed
    type: tool
    provider: json
    params: {mode: parse, input: \"[1, 2, 3]\"}
  - name: shots
    type: loop
    flow: tree
    max_concurrency: 2
    each: {in: \"prime.seed.value\", as: item}
    body:
      - name: step
        type: tool
        provider: sleep
        params: {seconds: 90}
finally:
  - name: cleanup
    type: tool
    provider: sleep
    params: {seconds: 5}
";

#[test]
fn sigint_mid_tree_loop_dispatch_exits_130_runs_finally_and_never_starts_the_queued_branch() {
    let home = TempHome::new("tree");
    let config = home.write("config.json", "{}");
    let doc = home.write("doc.yml", TREE_SLEEP_LOOP_DOC);
    let out = home.path.join("out.json");
    let mut child = spawn(&home, &config, &doc, &["--out", out.to_str().unwrap()]);
    wait_until_started(
        &home,
        &["prime.shots.iter_0.step", "prime.shots.iter_1.step"],
    );
    child.send(libc::SIGINT);
    let status = child
        .wait_timeout(Duration::from_secs(30))
        .expect("electricity exited after SIGINT");
    assert_eq!(status.code(), Some(130));
    assert!(out.exists());
    let state: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&out).unwrap()).unwrap();
    assert!(
        !state["prime"]["cleanup"].is_null(),
        "finally: never ran: {state}"
    );
    let shots = &state["prime"]["shots"];
    assert!(
        shots["iter_2"].is_null(),
        "the third (queued) branch must never have started: {state}"
    );
    for pass in ["iter_0", "iter_1"] {
        let meta = &shots[pass]["step"]["meta"];
        assert!(
            meta["created_at"].is_string() && meta["completed_at"].is_null(),
            "{pass} had begun and its step was cut off: {state}"
        );
    }
    assert_eq!(
        shots["meta"]["finished_passes"],
        serde_json::json!([]),
        "no pass finished before the interrupt: {state}"
    );
    assert_interrupt_recorded(shots, &state);
}
