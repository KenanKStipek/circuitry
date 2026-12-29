//! PTY tests for issue #864: the Tape's own running-prompt row and
//! preview line, the run's own reports as captions, pass labels, a
//! kept row that has left the state, and an `http` tool's row and
//! pane. Run against both engines, gated the same way
//! `e2e_tui_pty.rs` is: `OSI_E2E_COF=1`/`OSI_E2E_ELECTRICITY=1` with
//! `cof`/`electricity` on `PATH`, a temporary `HOME`, stripped
//! credentials, a hard per-test timeout. Every wait below is for
//! everything the test then reads off that screen at once, never for
//! a number of seconds.

mod support;

use std::ffi::{OsStr, OsString};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::time::{Duration, Instant};

use support::{
    TestHome, assert_no_leftover_process, drain_continuously, e2e_electricity_enabled, e2e_enabled,
    open_pty, patient, resize_pty, scripted_config, send_bytes, show_the_tape, spawn_osi_on_pty,
    spawn_osi_on_pty_with_env, wait_for_screen, wait_for_screen_text, wait_for_screen_texts,
    wait_for_step_start, wait_with_timeout, write_doc,
};

/// Polls *events_path* until it carries a `run_end` line, bounded at
/// *timeout*.
fn wait_for_run_end(events_path: &std::path::Path, timeout: Duration) {
    let timeout = patient(timeout);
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

/// The running row's own line (containing `●` and `needle`), and the
/// line right under it (its preview), in a screen built by
/// [`support::screen_grid`].
fn running_row_and_preview<'a>(screen: &'a str, needle: &str) -> (&'a str, &'a str) {
    let lines: Vec<&str> = screen.lines().collect();
    let row_idx = lines
        .iter()
        .position(|l| l.contains('\u{25cf}') && l.contains(needle))
        .unwrap_or_else(|| panic!("no running row for {needle:?} in screen:\n{screen}"));
    let preview = lines.get(row_idx + 1).copied().unwrap_or("");
    (lines[row_idx], preview)
}

/// *line*, with its pane's own left border (`│`) and the spaces around
/// it stripped, so a check for what the row's own text starts with
/// isn't defeated by the border column every row in a
/// [`support::screen_grid`] capture still carries.
fn strip_pane_border(line: &str) -> &str {
    line.trim_start_matches(|c: char| c == '│' || c.is_whitespace())
}

/// *line* cut to the list pane's own width at 187 columns (`118`,
/// `design/frames/tape--build--187x61.mock`'s own `region r2`)
/// -- the detail pane past that column changes for reasons that
/// have nothing to do with the list row a caller is actually
/// comparing, so two screens' otherwise-identical list rows must
/// never read as different just because the side pane did.
fn list_column(line: &str) -> &str {
    match line.char_indices().nth(118) {
        Some((i, _)) => &line[..i],
        None => line,
    }
}

/// A streamed prompt in a labelled pass, run
/// against the design's own recorded-run document and its staged
/// `pi` (`oscilloscope/design/fixtures/streaming/`), first on `PATH`
/// for the engine under test only.
fn check_streaming_labelled_pass(engine: Option<&str>) {
    let home = TestHome::new();
    let out_dir = tempfile::tempdir().unwrap();
    let events_path = out_dir.path().join("events.jsonl");

    let manifest = env!("CARGO_MANIFEST_DIR");
    let fixture_dir = std::path::Path::new(manifest).join("../../design/fixtures/streaming");
    let doc = fixture_dir.join("streaming.yml");
    let config = fixture_dir.join("config.json");
    let fakes = fixture_dir.join("fakes");

    let mut path_val = OsString::from(&fakes);
    path_val.push(":");
    path_val.push(std::env::var_os("PATH").unwrap());

    let (master, slave) = open_pty();
    resize_pty(&slave, 187, 61);
    let mut master = master;
    let captured = drain_continuously(master.try_clone().expect("dup the pty master"));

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
    let child = spawn_osi_on_pty_with_env(&home, &slave, &args, &[("PATH", path_val.as_os_str())]);

    show_the_tape(&mut master, &captured);
    wait_for_step_start(
        &events_path,
        "prime.parts.iter_0.draw",
        Duration::from_secs(30),
    );

    // Previews are off until `p`.
    send_bytes(&mut master, b"p");
    // The running row says `thinking` followed by a time.
    let thinking = wait_for_screen(&captured, Duration::from_secs(30), |s| {
        let (row, _) = match std::panic::catch_unwind(|| running_row_and_preview(s, "draw")) {
            Ok(v) => v,
            Err(_) => return false,
        };
        row.contains("thinking")
    });
    let (thinking_row, _) = running_row_and_preview(&thinking, "draw");
    assert!(
        thinking_row.contains("thinking"),
        "the running row must say thinking while the model thinks: {thinking_row:?}"
    );

    // Later, `writing` followed by a time; while it writes, the line
    // under the row starts with `⋯ `.
    let writing_a = wait_for_screen(&captured, Duration::from_secs(30), |s| {
        let (row, preview) = match std::panic::catch_unwind(|| running_row_and_preview(s, "draw")) {
            Ok(v) => v,
            Err(_) => return false,
        };
        row.contains("writing") && strip_pane_border(preview).starts_with("\u{22ef} ")
    });
    let (row_a, preview_a) = running_row_and_preview(&writing_a, "draw");
    assert!(
        row_a.contains("writing"),
        "the running row must say writing once the model writes: {row_a:?}"
    );
    assert!(
        strip_pane_border(preview_a).starts_with("\u{22ef} "),
        "the preview line must start with its own ellipsis: {preview_a:?}"
    );
    let preview_a_owned = preview_a.to_string();

    // Its text is different on a later screen (compared by the
    // list column alone: the detail pane beside it changes for
    // reasons that have nothing to do with this row), the
    // pass's own report has its row, the pass is named by its label, and no row says `iter_0` -- all at once,
    // the one screen this waits for.
    let writing_b = wait_for_screen(&captured, Duration::from_secs(30), |s| {
        let (row, preview) = match std::panic::catch_unwind(|| running_row_and_preview(s, "draw")) {
            Ok(v) => v,
            Err(_) => return false,
        };
        row.contains("writing")
            && !preview.is_empty()
            && list_column(preview) != list_column(&preview_a_owned)
            && s.contains("\u{25b8} roof \u{203a} drawing the roof")
            && s.contains("roof \u{203a} draw")
            && !s.contains("iter_0")
    });
    let (_, preview_b) = running_row_and_preview(&writing_b, "draw");
    assert_ne!(
        list_column(&preview_a_owned),
        list_column(preview_b),
        "the preview line must move on as the reply keeps streaming"
    );
    assert!(
        writing_b.contains("\u{25b8} roof \u{203a} drawing the roof"),
        "the pass's own report must have its row:\n{writing_b}"
    );
    assert!(
        writing_b.contains("roof \u{203a} draw"),
        "the pass must be named by its label: {writing_b:?}"
    );
    assert!(
        !writing_b.contains("iter_0"),
        "no row may say iter_0 once its pass has a label: {writing_b:?}"
    );

    // The second pass: its own report and label.
    wait_for_step_start(
        &events_path,
        "prime.parts.iter_1.draw",
        Duration::from_secs(30),
    );
    wait_for_screen_texts(
        &captured,
        &[
            "\u{25b8} door \u{203a} drawing the door",
            "door \u{203a} draw",
        ],
        Duration::from_secs(30),
    );

    wait_for_run_end(&events_path, Duration::from_secs(60));
    let ended = wait_for_screen_texts(
        &captured,
        &["Ended", "roof \u{203a} draw", "door \u{203a} draw"],
        Duration::from_secs(30),
    );
    assert!(
        !ended.contains("iter_0") && !ended.contains("iter_1"),
        "no row may say iter_0/iter_1 once every pass has a label: {ended}"
    );

    // Selected, a finished prompt's pane shows Reply above Prompt
    // Sent. `g` goes to the run itself, above the list's first row
    // (issue #908); one `Down` from there is the `parts` loop, and the
    // next the first pass's own `draw`, or its report, when that came
    // first within the same moment.
    send_bytes(&mut master, b"g");
    send_bytes(&mut master, b"\x1b[B");
    send_bytes(&mut master, b"\x1b[B");
    let draw_selected = "roof \u{203a} draw \u{b7} Selected";
    let second_row = wait_for_screen(&captured, Duration::from_secs(10), |s| {
        s.contains(draw_selected) || s.contains("iter_0 \u{b7} Selected")
    });
    if !second_row.contains(draw_selected) {
        send_bytes(&mut master, b"\x1b[B");
    }
    let selected = wait_for_screen_texts(
        &captured,
        &[draw_selected, "Reply", "Prompt Sent"],
        Duration::from_secs(10),
    );
    let reply_at = selected.find("Reply").expect("a Reply section in the pane");
    let prompt_sent_at = selected
        .find("Prompt Sent")
        .expect("a Prompt Sent section in the pane");
    assert!(
        prompt_sent_at < reply_at,
        "a finished prompt's pane must show Prompt Sent above Reply:\n{selected}"
    );

    send_bytes(&mut master, b"q");
    let status = wait_with_timeout(child, Duration::from_secs(30));
    assert!(status.success(), "osi should exit 0, got {status:?}");
    assert_no_leftover_process(out_dir.path());
}

const KEPT_DOC: &str = "\
adapter: scripted
model: scripted-model
interface:
  inputs:
    items: {type: array, default: [1, 2]}
effects:
  - type: loop
    name: passes
    each: {in: \"input.items\", as: \"n\"}
    body:
      - type: use
        name: pass
        path: gap-pass.yml
        outputs:
          said: {path: prime.ask.value}
";

const KEPT_GAP_PASS: &str = "\
effects:
  - type: prompt
    name: ask
    template: \"one question for this pass\"
  - type: tool
    name: settle
    provider: shell
    params: {command: sleep, args: [\"8\"], allowed_commands: [sleep]}
";

const KEPT_REPLIES: &str = "\
prime.passes.iter_0.pass.ask:
  - text: \"first answer words here\"
    tokens_sent: 3000
    tokens_received: 500
prime.passes.iter_1.pass.ask:
  - text: \"second answer words here\"
    tokens_sent: 3200
    tokens_received: 400
";

/// A kept row -- a `use` child that declared
/// `outputs:`, one scripted prompt and a tool that takes a few
/// seconds, inside an `each` loop (the existing shapes fixtures under
/// `oscilloscope/tests/fixtures/` show the form).
fn check_kept_row(engine: Option<&str>) {
    let home = TestHome::new();
    let work = tempfile::tempdir().unwrap();
    let out_dir = tempfile::tempdir().unwrap();
    let replies = write_doc(work.path(), "replies.yaml", KEPT_REPLIES);
    let doc = write_doc(work.path(), "do.yml", KEPT_DOC);
    write_doc(work.path(), "gap-pass.yml", KEPT_GAP_PASS);
    let config = write_doc(work.path(), "config.json", &scripted_config(&replies));

    let (master, slave) = open_pty();
    resize_pty(&slave, 160, 40);
    let mut master = master;
    let captured = drain_continuously(master.try_clone().expect("dup the pty master"));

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
    let child = spawn_osi_on_pty(&home, &slave, &args);

    show_the_tape(&mut master, &captured);
    // Previews are off until `p`.
    wait_for_screen_text(&captured, "Tape \u{b7}", Duration::from_secs(20));
    send_bytes(&mut master, b"p");
    // Wait for a screen that shows both at once: the first pass's
    // own kept row (its reply's first words, and on the line under
    // it the prompt it was asked) and a still-running row
    // (`\u{25cf}`) -- confirming "while the run is still going" right
    // before acting on it, rather than racing a step-start event
    // whose own screen draw could lag behind it.
    wait_for_screen(&captured, Duration::from_secs(30), |s| {
        let lines: Vec<&str> = s.lines().collect();
        let kept_row_shows_its_prompt = lines.windows(2).any(|pair| {
            pair[0].contains("first an") && pair[1].contains("one question for this pass")
        });
        kept_row_shows_its_prompt && s.contains('\u{25cf}')
    });

    // `g` goes to the run itself; below it are the phase's row and then
    // its first step, the kept one.
    send_bytes(&mut master, b"g");
    send_bytes(&mut master, b"\x1b[B\x1b[B");
    let selected = wait_for_screen_texts(
        &captured,
        &[
            "Reply \u{b7}",
            "Prompt Sent \u{b7}",
            "the full text left the state with its use child",
        ],
        Duration::from_secs(10),
    );
    let reply_at = selected.find("Reply").expect("a Reply section in the pane");
    let prompt_sent_at = selected
        .find("Prompt Sent")
        .expect("a Prompt Sent section in the pane");
    assert!(
        prompt_sent_at < reply_at,
        "the kept row's pane must show Prompt Sent above Reply:\n{selected}"
    );

    send_bytes(&mut master, b"q");
    // Confirming a live-run cancel with `y` only works once the
    // confirm dialog is actually on screen -- a fixed delay here
    // raced it on a loaded machine.
    wait_for_screen_text(&captured, "cancel the run", Duration::from_secs(10));
    send_bytes(&mut master, b"y");
    let _status = wait_with_timeout(child, Duration::from_secs(30));

    assert_no_leftover_process(work.path());
}

/// Holds the test server's `POST` answers until the test releases them.
#[derive(Default)]
struct HttpRelease {
    released: std::sync::Mutex<bool>,
    changed: std::sync::Condvar,
}

impl HttpRelease {
    /// Lets every held and every later `POST` answer.
    fn release(&self) {
        *self.released.lock().unwrap() = true;
        self.changed.notify_all();
    }

    /// Waits until [`Self::release`] has been called, at most a minute.
    fn wait(&self) {
        let guard = self.released.lock().unwrap();
        let _ = self
            .changed
            .wait_timeout_while(guard, Duration::from_secs(60), |released| !*released)
            .unwrap();
    }
}

/// How long the test server waits for the rest of a request before it
/// answers with what it has.
const HTTP_TEST_READ_TIMEOUT: Duration = Duration::from_secs(5);

/// Reads one HTTP request off *stream*: up to the end of its headers
/// (`\r\n\r\n`), then its body by `Content-Length`. A read that
/// returns part of the request, or is interrupted, is followed by
/// another; the end of the stream or any other read error (a read
/// timeout among them) stops it with what has arrived so far.
fn read_http_request(stream: &mut impl Read) -> Vec<u8> {
    let mut request = Vec::new();
    let mut buf = [0u8; 4096];
    let mut wanted: Option<usize> = None;
    loop {
        if wanted.is_none() {
            if let Some(end) = request.windows(4).position(|w| w == b"\r\n\r\n") {
                let headers_len = end + 4;
                wanted = Some(headers_len + http_content_length(&request[..end]));
            }
        }
        if let Some(total) = wanted {
            if request.len() >= total {
                return request;
            }
        }
        match stream.read(&mut buf) {
            Ok(0) => return request,
            Ok(n) => request.extend_from_slice(&buf[..n]),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => return request,
        }
    }
}

/// The `Content-Length` header's value in *headers*, or 0 without one.
fn http_content_length(headers: &[u8]) -> usize {
    String::from_utf8_lossy(headers)
        .lines()
        .skip(1)
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            if name.trim().eq_ignore_ascii_case("content-length") {
                value.trim().parse().ok()
            } else {
                None
            }
        })
        .unwrap_or(0)
}

/// A plain `GET`/`POST` server for the `http` tool check: it reads
/// the whole request first (at most [`HTTP_TEST_READ_TIMEOUT`] per
/// read), then a `POST` answers with a small JSON body once the test
/// has released it (at most a minute later), so the test reads the
/// call's running row while the call is still waiting; anything else
/// answers `404`. Talks to nothing but the engine under test on this
/// loopback port.
fn handle_http_test_connection(mut stream: TcpStream, release: &HttpRelease) {
    let _ = stream.set_read_timeout(Some(HTTP_TEST_READ_TIMEOUT));
    let request = read_http_request(&mut stream);
    let request = String::from_utf8_lossy(&request);
    let method = request
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().next())
        .unwrap_or("");
    let (status, content_type, body): (&str, &str, &[u8]) = if method == "POST" {
        release.wait();
        (
            "200 OK",
            "application/json",
            b"{\"id\": 7, \"name\": \"gizmo\"}",
        )
    } else {
        ("404 Not Found", "text/plain", b"not found")
    };
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(response.as_bytes());
    let _ = stream.write_all(body);
    let _ = stream.flush();
}

/// An `http` tool's row and pane, against a
/// server this test starts itself on a free loopback port -- the
/// first call's own URL carries a user name and a query string (the
/// engine's own redaction, not this test, keeps them off every row
/// and pane this checks), the second's `on_error: continue` so the
/// run goes on once it fails.
fn check_http_tool(engine: Option<&str>) {
    let home = TestHome::new();
    let work = tempfile::tempdir().unwrap();
    let out_dir = tempfile::tempdir().unwrap();
    let events_path = out_dir.path().join("events.jsonl");

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind a free loopback port");
    let port = listener.local_addr().expect("local_addr").port();
    let release = std::sync::Arc::new(HttpRelease::default());
    let server_release = std::sync::Arc::clone(&release);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            match stream {
                Ok(stream) => {
                    let release = std::sync::Arc::clone(&server_release);
                    std::thread::spawn(move || handle_http_test_connection(stream, &release));
                }
                Err(_) => break,
            }
        }
    });

    let doc_text = format!(
        "effects:\n  - type: tool\n    name: create\n    provider: http\n    params:\n      url: \"http://alice@127.0.0.1:{port}/widgets?token=secret123\"\n      method: POST\n      json: {{name: gizmo}}\n  - type: tool\n    name: missing\n    provider: http\n    on_error: continue\n    params:\n      url: \"http://127.0.0.1:{port}/nope\"\n      method: GET\n"
    );
    let doc = write_doc(work.path(), "do.yml", &doc_text);
    let config = write_doc(work.path(), "config.json", "{}");

    let (master, slave) = open_pty();
    resize_pty(&slave, 160, 40);
    let mut master = master;
    let captured = drain_continuously(master.try_clone().expect("dup the pty master"));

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
    let child = spawn_osi_on_pty(&home, &slave, &args);

    show_the_tape(&mut master, &captured);
    wait_for_step_start(&events_path, "prime.create", Duration::from_secs(30));
    let host_port = format!("127.0.0.1:{port}");
    let running = wait_for_screen(&captured, Duration::from_secs(30), |s| {
        s.lines().any(|l| {
            l.contains('\u{25cf}')
                && l.contains("create")
                && l.contains("POST")
                && l.contains(host_port.as_str())
        })
    });
    assert!(
        !running.contains("alice") && !running.contains("secret123"),
        "no row may show the user name or query string:\n{running}"
    );
    release.release();

    wait_for_run_end(&events_path, Duration::from_secs(30));
    // One wait for everything this reads off the ended screen:
    // the finished call's own row (its status and the reply's own
    // summary) and the failed call's own row (its call and 404).
    let ended = wait_for_screen(&captured, Duration::from_secs(10), |s| {
        if !s.contains("Ended") {
            return false;
        }
        let create_ok = s
            .lines()
            .any(|l| l.contains("create") && l.contains("200") && l.contains("POST"));
        let missing_ok = s
            .lines()
            .any(|l| l.contains("missing") && l.contains("GET") && l.contains("404"));
        create_ok && missing_ok
    });
    assert!(
        !ended.contains("alice") && !ended.contains("secret123"),
        "no row may show the user name or query string:\n{ended}"
    );

    send_bytes(&mut master, b"q");
    let status = wait_with_timeout(child, Duration::from_secs(30));
    assert!(status.success(), "osi should exit 0, got {status:?}");
    assert_no_leftover_process(work.path());
}

/// A request that arrives in two pieces, the first ending inside the
/// method, reads whole: its method and its body.
#[test]
fn the_http_test_server_reads_a_request_sent_in_two_pieces() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind a free loopback port");
    let addr = listener.local_addr().expect("local_addr");
    let client = std::thread::spawn(move || {
        let mut stream = TcpStream::connect(addr).expect("connect");
        stream.set_nodelay(true).expect("set_nodelay");
        stream.write_all(b"PO").expect("write the first piece");
        stream.flush().expect("flush");
        // Gives the server's first read the first piece on its own.
        std::thread::sleep(Duration::from_millis(200));
        stream
            .write_all(b"ST /widgets HTTP/1.1\r\nHost: x\r\ncontent-length: 5\r\n\r\nhello")
            .expect("write the second piece");
        stream.flush().expect("flush");
        // Holds the connection open: the server must stop at the
        // body's end, not at the end of the stream.
        let mut rest = Vec::new();
        let _ = stream.read_to_end(&mut rest);
    });
    let (mut stream, _) = listener.accept().expect("accept");
    stream
        .set_read_timeout(Some(HTTP_TEST_READ_TIMEOUT))
        .expect("set_read_timeout");
    let request = read_http_request(&mut stream);
    drop(stream);
    client.join().expect("client thread");
    assert_eq!(
        String::from_utf8_lossy(&request),
        "POST /widgets HTTP/1.1\r\nHost: x\r\ncontent-length: 5\r\n\r\nhello"
    );
}

/// An interrupted read is retried, not taken as the end of the request.
#[test]
fn the_http_test_server_retries_an_interrupted_read() {
    struct InterruptedOnce {
        interrupted: bool,
        data: std::io::Cursor<&'static [u8]>,
    }
    impl Read for InterruptedOnce {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            if !self.interrupted {
                self.interrupted = true;
                return Err(std::io::ErrorKind::Interrupted.into());
            }
            self.data.read(buf)
        }
    }
    let mut reader = InterruptedOnce {
        interrupted: false,
        data: std::io::Cursor::new(b"GET /nope HTTP/1.1\r\nHost: x\r\n\r\n"),
    };
    assert_eq!(
        read_http_request(&mut reader),
        b"GET /nope HTTP/1.1\r\nHost: x\r\n\r\n"
    );
}

#[test]
fn a_streamed_prompt_in_a_labelled_pass() {
    if !e2e_enabled() {
        eprintln!("skipping: OSI_E2E_COF not set or cof not on PATH");
        return;
    }
    check_streaming_labelled_pass(None);
}

#[test]
fn a_streamed_prompt_in_a_labelled_pass_on_electricity() {
    if !e2e_electricity_enabled() {
        eprintln!("skipping: OSI_E2E_ELECTRICITY not set or electricity not on PATH");
        return;
    }
    check_streaming_labelled_pass(Some("electricity"));
}

#[test]
fn a_kept_row_keeps_what_it_showed() {
    if !e2e_enabled() {
        eprintln!("skipping: OSI_E2E_COF not set or cof not on PATH");
        return;
    }
    check_kept_row(None);
}

#[test]
fn a_kept_row_keeps_what_it_showed_on_electricity() {
    if !e2e_electricity_enabled() {
        eprintln!("skipping: OSI_E2E_ELECTRICITY not set or electricity not on PATH");
        return;
    }
    check_kept_row(Some("electricity"));
}

#[test]
fn an_http_tool_shows_its_call_status_and_summary() {
    if !e2e_enabled() {
        eprintln!("skipping: OSI_E2E_COF not set or cof not on PATH");
        return;
    }
    check_http_tool(None);
}

#[test]
fn an_http_tool_shows_its_call_status_and_summary_on_electricity() {
    if !e2e_electricity_enabled() {
        eprintln!("skipping: OSI_E2E_ELECTRICITY not set or electricity not on PATH");
        return;
    }
    check_http_tool(Some("electricity"));
}
