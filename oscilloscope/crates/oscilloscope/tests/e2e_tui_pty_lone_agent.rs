//! PTY tests for issue #956: an agent that is the only running call has
//! its row in the Tape's record, its finished tool calls under it and
//! its open one on the Now row.
//! Gated like the other engine PTY suites:
//! `OSI_E2E_COF=1`/`OSI_E2E_ELECTRICITY=1`.

mod support;

use std::ffi::OsStr;
use std::os::unix::fs::PermissionsExt;
use std::process::{Command, Stdio};
use std::time::Duration;

use support::{
    TestHome, assert_no_leftover_process, e2e_electricity_enabled, e2e_enabled, open_pty,
    resize_pty, send_bytes, show_the_tape, spawn_osi_on_pty, wait_for_screen, wait_with_timeout,
    write_doc,
};

/// A `pi` that runs a command, reads three times, and then is in a
/// command until a file named `next` appears next to it, its parent
/// has gone, or a minute has passed.
const FAKE_PI: &str = r#"#!/usr/bin/env python3
import json, os, sys, time
if "--version" in sys.argv:
    print("pi 0.0.0-fake"); sys.exit(0)
next_file = os.path.join(os.path.dirname(os.path.abspath(__file__)), "next")
parent = os.getppid()
def out(o):
    sys.stdout.write(json.dumps(o) + "\n"); sys.stdout.flush()
def turn(said, calls):
    out({"type": "turn_start"})
    content = [{"type": "text", "text": said}] + [
        {"type": "toolCall", "id": i, "name": tool, "arguments": args} for i, tool, args in calls]
    out({"type": "message_end", "message": {"role": "assistant", "model": "fake-model-1",
         "usage": {"input": 1200, "output": 40, "cacheRead": 0, "cacheWrite": 0, "cost": {"total": 0.01}},
         "content": content, "stopReason": "toolUse" if calls else "stop"}})
    for i, tool, args in calls:
        out({"type": "tool_execution_start", "toolCallId": i, "toolName": tool, "args": args})
        if i == "c5":
            end = time.time() + 60
            while time.time() < end and os.getppid() == parent and not os.path.exists(next_file):
                time.sleep(0.05)
        out({"type": "tool_execution_end", "toolCallId": i, "toolName": tool, "isError": False,
             "result": {"content": []}})
    out({"type": "turn_end"})
out({"type": "session", "id": "fake-session-1", "cwd": "."})
turn("Starting the shop.", [("c1", "bash", {"command": "task serve"})])
turn("Reading the plan.", [("c2", "read", {"path": "plan.md"}), ("c3", "read", {"path": "shop.md"}),
                           ("c4", "grep", {"pattern": "window"})])
turn("Ordering a window.", [("c5", "bash", {"command": "task order"})])
turn("All good.", [])
out({"type": "agent_end"})
"#;

/// Whether `lines` appear in `screen` one right under the other, each
/// with its own texts in order.
fn rows_read(screen: &str, rows: &[&[&str]]) -> bool {
    let has = |line: &&str, texts: &[&str]| {
        let mut rest = *line;
        texts.iter().all(|text| match rest.find(text) {
            Some(at) => {
                rest = &rest[at + text.len()..];
                true
            }
            None => false,
        })
    };
    let lines: Vec<&str> = screen.lines().collect();
    lines
        .windows(rows.len())
        .any(|lines| lines.iter().zip(rows).all(|(line, texts)| has(line, texts)))
}

fn a_lone_agents_calls_are_on_the_tape(engine: &str) {
    let home = TestHome::new();
    let work = tempfile::tempdir().unwrap();
    let run_dir = tempfile::tempdir().unwrap();
    let fake_pi = write_doc(work.path(), "fake_pi.py", FAKE_PI);
    std::fs::set_permissions(&fake_pi, std::fs::Permissions::from_mode(0o755)).unwrap();
    let doc = write_doc(
        work.path(),
        "verify.yml",
        &format!(
            "name: shop\neffects:\n  - name: verify\n    type: dynamic\n    flow: chain\n    effects:\n      \
             - name: build\n        type: tool\n        provider: shell\n        \
             params: {{command: sleep, args: [\"1.2\"], allowed_commands: [sleep]}}\n      \
             - name: walk\n        type: tool\n        provider: agent\n        \
             params: {{engine: pi, prompt: Walk through., tools: [read, bash, grep], transcript: {}}}\n",
            work.path().join("walk.jsonl").display()
        ),
    );
    let config = serde_json::json!({
        "runtime": {"plugins": {"agent": {"pi": {"binary": fake_pi.to_string_lossy()}}}},
    });
    let config = write_doc(work.path(), "config.json", &config.to_string());

    let (mut master, slave_path) = open_pty();
    resize_pty(&slave_path, 160, 45);
    let captured_buf = support::drain_continuously(master.try_clone().expect("dup the pty master"));
    let osi = spawn_osi_on_pty(
        &home,
        &slave_path,
        &[
            OsStr::new("watch"),
            run_dir.path().as_os_str(),
            OsStr::new("--plan"),
            doc.as_os_str(),
        ],
    );
    let mut cmd = Command::new(engine);
    cmd.arg("run").arg(&doc).arg("--config").arg(&config);
    cmd.arg("--quiet")
        .arg("--live-state")
        .arg(run_dir.path().join("state.live.json"))
        .arg("--out")
        .arg(run_dir.path().join("state.json"))
        .arg("--events")
        .arg(run_dir.path().join("events.jsonl"))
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
        cmd.env_remove(key);
    }
    let engine_child = cmd.spawn().expect("spawn the engine");

    show_the_tape(&mut master, &captured_buf);
    wait_for_screen(&captured_buf, Duration::from_secs(30), |s| {
        rows_read(
            s,
            &[
                &["✓ build"],
                &["● walk", "turn 3"],
                &["✓ bash", "task serve", "Starting the shop."],
                &["+ 3 reads and searches"],
            ],
        ) && rows_read(s, &[&["━━ Now"], &["● bash", "task order", "Ordering"]])
    });

    std::fs::write(work.path().join("next"), "").unwrap();
    let status = wait_with_timeout(engine_child, Duration::from_secs(30));
    assert!(status.success(), "the run should end ok, got {status:?}");
    let ended = wait_for_screen(&captured_buf, Duration::from_secs(20), |s| {
        s.contains("Run Ended") && rows_read(s, &[&["✓ build"], &["✓ walk"]])
    });
    assert!(
        !ended.contains("reads and searches"),
        "a finished agent has one row; screen:\n{ended}"
    );

    send_bytes(&mut master, b"q");
    let status = wait_with_timeout(osi, Duration::from_secs(20));
    assert!(status.success(), "osi watch should exit 0, got {status:?}");
    assert_no_leftover_process(work.path());
}

#[test]
fn a_lone_agents_calls_are_on_the_tape_on_cof() {
    if !e2e_enabled() {
        eprintln!("skipping: OSI_E2E_COF not set or cof not on PATH");
        return;
    }
    a_lone_agents_calls_are_on_the_tape("cof");
}

#[test]
fn a_lone_agents_calls_are_on_the_tape_on_electricity() {
    if !e2e_electricity_enabled() {
        eprintln!("skipping: OSI_E2E_ELECTRICITY not set or electricity not on PATH");
        return;
    }
    a_lone_agents_calls_are_on_the_tape("electricity");
}
