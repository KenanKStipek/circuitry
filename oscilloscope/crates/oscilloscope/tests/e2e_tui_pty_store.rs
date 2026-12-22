//! A PTY test for issue #956: the Store lists the file an agent edited
//! and the run's call out, has both on one row at 80×24, and searches
//! keys and values with `/`. Run against both engines, gated the same
//! way `e2e_tui_pty.rs` is: `OSI_E2E_COF=1`/`OSI_E2E_ELECTRICITY=1` with
//! `cof`/`electricity` on `PATH`.

mod support;

use std::ffi::OsStr;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::time::Duration;

use support::{
    TestHome, assert_no_leftover_process, e2e_electricity_enabled, e2e_enabled, open_pty,
    resize_pty, send_bytes, spawn_osi_on_pty, wait_for_screen, wait_for_step_start,
    wait_with_timeout, write_doc,
};

/// What an earlier run of the document left in the agent's transcript.
const EARLIER: &str = r#"{"t": "2026-01-01T00:00:01+00:00", "type": "tool_start", "id": 1, "tool": "write", "target": "earlier.md"}
{"t": "2026-01-01T00:00:02+00:00", "type": "tool_end", "id": 1, "ok": true}
"#;

const LONG: Duration = Duration::from_secs(20);

fn answer(mut stream: TcpStream) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let mut request = Vec::new();
    let mut piece = [0; 1024];
    while !request.ends_with(b"}") {
        match stream.read(&mut piece) {
            Ok(read) if read > 0 => request.extend_from_slice(&piece[..read]),
            _ => break,
        }
    }
    let body = r#"{"id": 7, "made": "a gizmo"}"#;
    let _ = write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
}

fn check(engine: &str) {
    let home = TestHome::new();
    let work = tempfile::tempdir().unwrap();
    let out_dir = tempfile::tempdir().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind a free loopback port");
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || listener.incoming().flatten().for_each(answer));

    let transcript = write_doc(work.path(), "fixer.jsonl", EARLIER);
    let doc = write_doc(
        work.path(),
        "do.yml",
        &format!(
            "\
effects:
  - type: tool
    name: fixer
    provider: agent
    params: {{engine: pi, prompt: Fix the bug., tools: [read, bash, edit], transcript: {}}}
  - type: tool
    name: create
    provider: http
    params:
      url: \"http://alice@127.0.0.1:{port}/widgets?token=secret123\"
      method: POST
      json: {{name: widget}}
  - type: tool
    name: slow
    provider: shell
    params: {{command: sleep, args: [\"60\"], allowed_commands: [sleep]}}
",
            transcript.display()
        ),
    );
    let fakes = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/agent_live_fakes");
    let fake_pi = std::fs::canonicalize(fakes.join("fake_pi.py")).expect("fake_pi.py exists");
    let config = serde_json::json!({
        "runtime": {"plugins": {"agent": {"pi": {"binary": fake_pi}}}},
    });
    let config = write_doc(work.path(), "config.json", &config.to_string());

    let (master, slave_path) = open_pty();
    resize_pty(&slave_path, 120, 30);
    let mut master = master;
    let captured = support::drain_continuously(master.try_clone().expect("dup the pty master"));
    let child = spawn_osi_on_pty(
        &home,
        &slave_path,
        &[
            doc.as_os_str(),
            config.as_os_str(),
            OsStr::new("--engine"),
            OsStr::new(engine),
            OsStr::new("--out-dir"),
            out_dir.path().as_os_str(),
        ],
    );
    wait_for_step_start(
        &out_dir.path().join("events.jsonl"),
        "prime.slow",
        Duration::from_secs(40),
    );

    let call = format!("POST 127.0.0.1:{port}/widgets");
    let has = |screen: &str, texts: &[&str]| texts.iter().all(|text| screen.contains(text));
    send_bytes(&mut master, b"3");
    let screen = wait_for_screen(&captured, LONG, |screen| {
        has(
            screen,
            &["Files · 1", "src/MARKER_PATH.py", "Calls Out · 1", &call],
        )
    });
    assert!(
        !screen.contains("earlier.md"),
        "an earlier run's:\n{screen}"
    );

    // The last row is the call: what was sent, and what came back.
    send_bytes(&mut master, b"G");
    let screen = wait_for_screen(&captured, LONG, |screen| {
        has(screen, &["Request", "\"widget\"", "Reply", "\"a gizmo\""])
    });
    assert!(
        !screen.contains("alice") && !screen.contains("secret123"),
        "no user name or query string is shown:\n{screen}"
    );

    resize_pty(&slave_path, 80, 24);
    let one_row = "Files 1 · src/MARKER_PATH.py   Calls Out 1";
    wait_for_screen(&captured, LONG, |screen| {
        has(screen, &[one_row, "fixer", "create"]) && !screen.contains("Files · 1")
    });

    send_bytes(&mut master, b"/");
    wait_for_screen(&captured, LONG, |screen| {
        screen.contains("search keys and values")
    });
    send_bytes(&mut master, b"GIZMO\r");
    wait_for_screen(&captured, LONG, |screen| {
        has(
            screen,
            &["with \"GIZMO\"", "create", "Files none   Calls Out 1"],
        ) && !screen.contains("fixer")
    });
    // The row of the two sections opens during a search too.
    send_bytes(&mut master, b"G");
    wait_for_screen(&captured, LONG, |screen| screen.contains("❯ Files none"));
    send_bytes(&mut master, b"\r");
    wait_for_screen(&captured, LONG, |screen| {
        has(screen, &["▾ Files", "shell commands can write files"])
    });
    resize_pty(&slave_path, 120, 30);
    wait_for_screen(&captured, LONG, |screen| {
        has(screen, &["no file matches the search", "Calls Out · 1"]) && !screen.contains("fixer")
    });
    send_bytes(&mut master, b"\x1b");
    wait_for_screen(&captured, LONG, |screen| {
        has(screen, &["fixer", "Files · 1"]) && !screen.contains("GIZMO")
    });
    send_bytes(&mut master, b"/zzz\r");
    wait_for_screen(&captured, LONG, |screen| {
        has(
            screen,
            &["nothing has \"zzz\"", "no call matches the search"],
        )
    });

    // The quit asks first, and only then takes the `y`.
    send_bytes(&mut master, b"q");
    wait_for_screen(&captured, LONG, |screen| screen.contains("cancel the run"));
    send_bytes(&mut master, b"y");
    let status = wait_with_timeout(child, Duration::from_secs(60));
    assert_eq!(status.code(), Some(130), "a cancelled run, got {status:?}");
    assert_no_leftover_process(work.path());
}

#[test]
fn the_store_lists_files_and_calls_out_and_searches_on_cof() {
    if !e2e_enabled() {
        eprintln!("skipping: OSI_E2E_COF not set or cof not on PATH");
        return;
    }
    check("cof");
}

#[test]
fn the_store_lists_files_and_calls_out_and_searches_on_electricity() {
    if !e2e_electricity_enabled() {
        eprintln!("skipping: OSI_E2E_ELECTRICITY not set or electricity not on PATH");
        return;
    }
    check("electricity");
}
