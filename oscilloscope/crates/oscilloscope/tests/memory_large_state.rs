//! Issue #865: `osi watch` on a finished run with a large state keeps
//! what the state adds to its resident memory within a small multiple
//! of the state file, once it has read the run and drawn it once. What
//! the state adds is the large run's resident memory less osi's own on
//! a tiny run of the same shape, so the bound doesn't depend on how
//! big the binary is (a debug build alone is about 45 MB).
//!
//! Needs no engine: the run directories are generated here, a chain
//! loop of `use` children with long tool outputs and long prompts
//! sent. Skipped where `ps` can't report a process's resident memory.

mod support;

use std::ffi::OsStr;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

use serde_json::{Value, json};
use support::{
    TestHome, open_pty, resize_pty, send_bytes, show_the_tape, spawn_osi_on_pty, wait_for_screen,
    wait_with_timeout,
};

const LARGE_STATE_BYTES: usize = 10_000_000;
const TINY_STATE_BYTES: usize = 200_000;
const STAGES: usize = 20;
/// One parsed copy of the state measures at about 2.2 times the file
/// above the tiny run, so 4 catches a second copy while leaving room
/// for platform and allocator differences.
const MAX_STATE_MULTIPLE: u64 = 4;

const MAIN_DOC: &str = "\
interface:
  inputs:
    stages: {type: array}
effects:
  - type: loop
    name: stages
    each: {in: \"input.stages\", as: \"stage\"}
    body:
      - type: use
        name: stage
        path: stage.yml
        inputs: {stage: \"{{stage}}\"}
  - type: prompt
    name: wrapup
    template: \"Sum up every stage.\"
";

const STAGE_DOC: &str = "\
interface:
  inputs:
    stage: {type: string}
effects:
  - type: tool
    name: fetch
    provider: shell
    params: {command: cat, args: [\"{{input.stage}}.log\"], allowed_commands: [cat]}
  - type: prompt
    name: read
    template: \"Read the log of {{input.stage}}.\"
";

/// Log-like text of about `bytes` bytes, different for every `seed`.
fn text(seed: usize, bytes: usize) -> String {
    let mut out = String::with_capacity(bytes + 100);
    let mut line = 0usize;
    while out.len() < bytes {
        let checksum = (seed * 7919 + line * 104_729) % 1_000_003;
        out.push_str(&format!(
            "stage {seed} record {line}: offset {} checksum {checksum:07} status ok\n",
            line * 512
        ));
        line += 1;
    }
    out
}

fn ts(second: usize) -> String {
    format!("2026-01-01T12:{:02}:{:02}.000Z", second / 60, second % 60)
}

/// Writes `do.yml`, `stage.yml`, `state.json` and `events.jsonl` for
/// a finished run of about `state_bytes` into `dir`; returns the state
/// file's size.
fn write_run(dir: &Path, state_bytes: usize) -> u64 {
    // Half of each stage's share goes to the tool's output (kept as
    // both its value and its `stdout`), half to the prompt sent.
    let per_stage = state_bytes / STAGES;
    let mut stages = serde_json::Map::new();
    let mut events: Vec<Value> = vec![json!({
        "ev": "run_start", "run_id": "memory-865", "orchestration": "do.yml",
        "config": null, "engine": "cof 0.1.0", "pid": 0,
    })];
    let mut ident = 0usize;
    let mut second = 0usize;
    let mut node_events = |path: &str, at: usize, ok_extra: Value, events: &mut Vec<Value>| {
        events.push(json!({"ts": ts(at), "ev": "start", "id": ident, "path": path}));
        let mut end = json!({"ts": ts(at + 1), "ev": "end", "id": ident, "path": path, "ok": true, "ms": 1000});
        if let (Some(end), Some(extra)) = (end.as_object_mut(), ok_extra.as_object()) {
            end.extend(extra.clone());
        }
        events.push(end);
        ident += 1;
    };
    for s in 0..STAGES {
        let base = format!("prime.stages.iter_{s}.stage");
        let stdout = text(s, per_stage / 4);
        let prompt = format!("Read the log of s{s}.\n{}", text(s + STAGES, per_stage / 2));
        let fetch = json!({
            "value": stdout,
            "meta": {
                "created_at": ts(second), "completed_at": ts(second + 1),
                "provider": "shell", "error": null, "stdout": stdout, "stderr": "",
                "exit_code": 0, "waiting_for": null,
                "params_rendered": {"command": "cat", "args": [format!("s{s}.log")], "allowed_commands": ["cat"]},
            },
        });
        node_events(&base, second, json!({}), &mut events);
        node_events(&format!("{base}.fetch"), second, json!({}), &mut events);
        let read = json!({
            "value": format!("Stage s{s} read."),
            "meta": {
                "created_at": ts(second + 1), "completed_at": ts(second + 2),
                "adapter": "scripted", "model": "scripted-model", "prompt_type": "text",
                "prompt_sent": prompt, "prompt_chars": prompt.len(),
                "tokens_sent": prompt.len() / 4, "tokens_received": 4,
                "tokens_sent_total": prompt.len() / 4, "tokens_received_total": 4,
                "error": null, "waiting_for": null,
            },
        });
        node_events(
            &format!("{base}.read"),
            second + 1,
            json!({"tokens_sent": prompt.len() / 4, "tokens_received": 4}),
            &mut events,
        );
        let stage = json!({
            "value": null,
            "meta": {
                "created_at": ts(second), "completed_at": ts(second + 2),
                "orchestration": "stage.yml", "inline": false, "error": null,
                "inputs": {"stage": format!("s{s}")},
            },
            "fetch": fetch,
            "read": read,
        });
        stages.insert(format!("iter_{s}"), json!({ "stage": stage }));
        second += 2;
    }
    let wrapup_at = second;
    node_events(
        "prime.wrapup",
        wrapup_at,
        json!({"tokens_sent": 5, "tokens_received": 3}),
        &mut events,
    );
    stages.insert(
        "value".into(),
        json!({"iterations": STAGES, "termination": {"reason": "collection_exhausted"}}),
    );
    stages.insert(
        "meta".into(),
        json!({
            "created_at": ts(0), "completed_at": ts(wrapup_at), "error": null,
            "mode": "each", "each_in_path": "input.stages", "each_as": "stage",
            "progress": {"done": STAGES, "total": STAGES},
        }),
    );
    let state = json!({
        "input": {"stages": (0..STAGES).map(|s| format!("s{s}")).collect::<Vec<_>>()},
        "_run_id": "memory-865",
        "runtime": {"last_run": {
            "run_id": "memory-865",
            "started_at": ts(0),
            "completed_at": ts(wrapup_at + 2),
        }},
        "prime": {
            "value": true,
            "meta": {"created_at": ts(0), "completed_at": ts(wrapup_at + 1), "flow": "chain"},
            "stages": stages,
            "wrapup": {
                "value": "Every stage read.",
                "meta": {
                    "created_at": ts(wrapup_at), "completed_at": ts(wrapup_at + 1),
                    "adapter": "scripted", "model": "scripted-model", "prompt_type": "text",
                    "prompt_sent": "Sum up every stage.", "tokens_sent": 5, "tokens_received": 3,
                    "error": null,
                },
            },
        },
    });
    events.push(json!({"ts": ts(wrapup_at + 2), "ev": "run_end", "ok": true}));
    let state_text = serde_json::to_string(&state).expect("serialize the state");
    std::fs::write(dir.join("do.yml"), MAIN_DOC).expect("write do.yml");
    std::fs::write(dir.join("stage.yml"), STAGE_DOC).expect("write stage.yml");
    std::fs::write(dir.join("state.json"), &state_text).expect("write state.json");
    let mut lines = String::new();
    for (seq, mut event) in events.into_iter().enumerate() {
        if let Some(object) = event.as_object_mut() {
            object.insert("v".into(), json!(1));
            object.insert("seq".into(), json!(seq));
            if !object.contains_key("ts") {
                object.insert("ts".into(), json!(ts(0)));
            }
        }
        lines.push_str(&serde_json::to_string(&event).expect("serialize an event"));
        lines.push('\n');
    }
    std::fs::write(dir.join("events.jsonl"), lines).expect("write events.jsonl");
    state_text.len() as u64
}

/// `pid`'s resident memory in bytes, or `None` where `ps` can't say.
fn resident_bytes(pid: u32) -> Option<u64> {
    let out = Command::new("ps")
        .args(["-o", "rss=", "-p", &pid.to_string()])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let kib: u64 = String::from_utf8_lossy(&out.stdout).trim().parse().ok()?;
    (kib > 0).then_some(kib * 1024)
}

/// Starts `osi watch` on `run_dir` on a pty, waits until it has drawn
/// the replies only the state holds, and returns its resident memory
/// then, or `None` where `ps` can't read it.
fn resident_after_first_draw(run_dir: &Path) -> Option<u64> {
    let home = TestHome::new();
    let (master, slave_path) = open_pty();
    resize_pty(&slave_path, 200, 60);
    let mut master = master;
    let captured_buf = support::drain_continuously(master.try_clone().expect("dup the pty master"));
    let plan = run_dir.join("do.yml");
    let child = spawn_osi_on_pty(
        &home,
        &slave_path,
        &[
            OsStr::new("watch"),
            run_dir.as_os_str(),
            OsStr::new("--plan"),
            plan.as_os_str(),
        ],
    );
    show_the_tape(&mut master, &captured_buf);
    // The last stage's prompt row and the last step, each with its
    // reply, which only the state holds: osi has read the whole run
    // and drawn it.
    let last = STAGES - 1;
    wait_for_screen(&captured_buf, Duration::from_secs(30), |s| {
        s.contains("TAPE")
            && s.lines().any(|l| {
                l.contains(&format!("s{last} \u{203a} read"))
                    && l.contains(&format!("Stage s{last} read."))
            })
            && s.lines()
                .any(|l| l.contains("wrapup") && l.contains("Every stage read."))
    });
    let resident = resident_bytes(child.id());
    send_bytes(&mut master, b"q");
    wait_with_timeout(child, Duration::from_secs(10));
    resident
}

#[test]
fn watching_a_finished_run_with_a_large_state_adds_under_four_times_the_state() {
    if resident_bytes(std::process::id()).is_none() {
        eprintln!("skipping: `ps` can't report resident memory here");
        return;
    }
    let tiny_dir = tempfile::tempdir().expect("tempdir");
    write_run(tiny_dir.path(), TINY_STATE_BYTES);
    let large_dir = tempfile::tempdir().expect("tempdir");
    let state_bytes = write_run(large_dir.path(), LARGE_STATE_BYTES);
    assert!(
        state_bytes >= LARGE_STATE_BYTES as u64 * 9 / 10,
        "the generated state is {state_bytes} bytes, short of the {LARGE_STATE_BYTES} asked for"
    );

    let baseline = resident_after_first_draw(tiny_dir.path())
        .expect("`ps` reports the resident memory of a running osi");
    let resident = resident_after_first_draw(large_dir.path())
        .expect("`ps` reports the resident memory of a running osi");
    let added = resident.saturating_sub(baseline);
    eprintln!(
        "osi holds {:.1} MB for a {:.1} MB state, {:.1} MB on a tiny run: the state adds {:.1} times itself",
        resident as f64 / 1e6,
        state_bytes as f64 / 1e6,
        baseline as f64 / 1e6,
        added as f64 / state_bytes as f64
    );
    assert!(
        added < MAX_STATE_MULTIPLE * state_bytes,
        "the {:.1} MB state adds {:.1} MB to osi ({:.1} MB on a tiny run, {:.1} MB on this one), \
         over {MAX_STATE_MULTIPLE} times the state",
        state_bytes as f64 / 1e6,
        added as f64 / 1e6,
        baseline as f64 / 1e6,
        resident as f64 / 1e6,
    );
}
