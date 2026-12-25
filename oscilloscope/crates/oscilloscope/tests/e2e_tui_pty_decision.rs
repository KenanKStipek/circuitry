//! A PTY test for issue #1000: a named `if` with `mode: decision` shows
//! the probability it was decided on, beside the branch in the Flow's
//! Story and against its threshold in the Selected pane. The decision
//! model is a small HTTP server inside the test. Run against both
//! engines, gated the same way `e2e_tui_pty.rs` is:
//! `OSI_E2E_COF=1`/`OSI_E2E_ELECTRICITY=1` with `cof`/`electricity` on
//! `PATH`.

mod support;

use std::ffi::OsStr;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::time::Duration;

use support::{
    TestHome, assert_no_leftover_process, e2e_electricity_enabled, e2e_enabled, open_pty,
    resize_pty, send_bytes, spawn_osi_on_pty, wait_for_screen, wait_with_timeout, write_doc,
};

const DOC: &str = "\
effects:
  - type: if
    name: triage
    if:
      mode: decision
      model: jev-latest
      question: \"Does this report describe a bug?\"
      state: \"It crashes on start.\"
      threshold: 0.7
    then:
      - type: tool
        name: fix
        provider: shell
        params: {command: \"true\", allowed_commands: [\"true\"]}
";

const ANSWER: &str = r#"{"model":"jev-1.14.0","answers":{"condition":{"type":"noul","noul":0.93}},"usage":{"input_tokens":193,"output_tokens":10}}"#;

/// Reads one request to the end of its body, then sends [`ANSWER`]: a
/// client still writing when the connection closes would see an error.
fn answer(stream: TcpStream) -> std::io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(10)))?;
    let mut request = BufReader::new(stream);
    let mut body_length = 0;
    loop {
        let mut line = String::new();
        request.read_line(&mut line)?;
        if line.trim_end().is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
        {
            body_length = value.trim().parse().expect("a content-length");
        }
    }
    request.read_exact(&mut vec![0; body_length])?;
    write!(
        request.get_mut(),
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{ANSWER}",
        ANSWER.len()
    )
}

/// The port of a decision model that gives every question 0.93.
fn start_decision_model() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind a free loopback port");
    let port = listener.local_addr().expect("local_addr").port();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            if let Err(error) = answer(stream) {
                eprintln!("the decision model couldn't answer: {error}");
            }
        }
    });
    port
}

fn check(engine: &str) {
    let home = TestHome::new();
    let work = tempfile::tempdir().unwrap();
    let out_dir = tempfile::tempdir().unwrap();
    let doc = write_doc(work.path(), "do.yml", DOC);
    let base_url = format!("http://127.0.0.1:{}", start_decision_model());
    let config = serde_json::json!({
        "runtime": {"plugins": {"systemone": {"base_url": base_url}}}
    });
    let config = write_doc(work.path(), "config.json", &config.to_string());

    let (master, slave_path) = open_pty();
    resize_pty(&slave_path, 160, 45);
    let mut master = master;
    let captured_buf = support::drain_continuously(master.try_clone().expect("dup the pty master"));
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
    wait_for_screen(&captured_buf, Duration::from_secs(60), |s| {
        s.contains("Ended")
    });
    send_bytes(&mut master, b"2");
    wait_for_screen(&captured_buf, Duration::from_secs(20), |s| {
        s.contains("FLOW") && s.contains("Story") && s.contains("\u{2192} then \u{b7} 0.93")
    });
    // `←` selects the decision's own phase.
    send_bytes(&mut master, b"\x1b[D");
    wait_for_screen(&captured_buf, Duration::from_secs(20), |s| {
        s.contains("decision  Does this report describe a bug?") && s.contains("0.93 \u{2265} 0.7")
    });

    send_bytes(&mut master, b"q");
    let status = wait_with_timeout(child, Duration::from_secs(20));
    assert!(status.success(), "osi should exit 0, got {status:?}");
    assert_no_leftover_process(work.path());
}

#[test]
fn a_decision_models_probability_is_beside_the_branch() {
    if !e2e_enabled() {
        eprintln!("skipping: OSI_E2E_COF not set or cof not on PATH");
        return;
    }
    check("cof");
}

#[test]
fn a_decision_models_probability_is_beside_the_branch_on_electricity() {
    if !e2e_electricity_enabled() {
        eprintln!("skipping: OSI_E2E_ELECTRICITY not set or electricity not on PATH");
        return;
    }
    check("electricity");
}
