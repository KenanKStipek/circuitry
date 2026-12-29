//! What a run does between a signal and the turn of the thread that waits for
//! signals, which can be milliseconds on a busy computer (#1147). Here that
//! thread never gets its turn (`ELECTRICITY_TEST_HOLD_SIGNALS`), so nothing is
//! left to luck: from the signal on, no step, attempt or pass begins, and the run
//! ends as interrupted.
//!
//! ```sh
//! cargo test -p electricity-cli --features test-tools --test signals_held_back
//! ```

#![cfg(feature = "test-tools")]

use electricity_platform::test_support::{end_group, only_home, own_group, signal_group};
use serde_json::Value;
use std::fs;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// A folder with a document, in which a run of it takes place.
struct Run {
    folder: PathBuf,
}

impl Drop for Run {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.folder);
    }
}

/// Ended with everything it started, however the test ends.
struct Started(Child);

impl Drop for Started {
    fn drop(&mut self) {
        end_group(self.0.id());
        let _ = self.0.wait();
    }
}

impl Run {
    fn of(name: &str, document: &str) -> Self {
        let name = format!("electricity-held-back-{name}-{}", std::process::id());
        let run = Run {
            folder: std::env::temp_dir().join(name),
        };
        fs::create_dir_all(&run.folder).unwrap();
        fs::write(run.folder.join("doc.yml"), document).unwrap();
        fs::write(
            run.folder.join("config.json"),
            r#"{"runtime": {"concurrency_groups": {"one": 1}}}"#,
        )
        .unwrap();
        run
    }

    fn start(&self) -> Started {
        let mut command = Command::new(env!("CARGO_BIN_EXE_electricity"));
        only_home(&mut command, &self.folder);
        let path = std::env::var_os("PATH").unwrap_or_default();
        let paths = [self.folder.clone()].into_iter();
        let path = std::env::join_paths(paths.chain(std::env::split_paths(&path))).unwrap();
        command.env("PATH", path);
        command.env("ELECTRICITY_TEST_HOLD_SIGNALS", "1");
        command.current_dir(&self.folder);
        command.args(["config.json", "doc.yml", "--out", "out.json"]);
        command.args(["--events", "events.jsonl"]);
        command.stdin(Stdio::null());
        command.stdout(fs::File::create(self.folder.join("stdout")).unwrap());
        command.stderr(fs::File::create(self.folder.join("stderr")).unwrap());
        own_group(&mut command);
        Started(command.spawn().unwrap())
    }

    fn text(&self, name: &str) -> String {
        fs::read_to_string(self.folder.join(name)).unwrap_or_default()
    }

    /// Waits for the end of the run, and returns its exit code and its summary.
    fn ended(&self, mut started: Started) -> (Option<i32>, Value) {
        let deadline = Instant::now() + Duration::from_secs(30);
        let status = loop {
            if let Some(status) = started.0.try_wait().unwrap() {
                break status;
            }
            assert!(Instant::now() < deadline, "it never ended");
            std::thread::sleep(Duration::from_millis(10));
        };
        let said = format!("{}{}", self.text("stdout"), self.text("stderr"));
        let summary = serde_json::from_str(&self.text("stdout")).expect(&said);
        (status.code(), summary)
    }

    /// Waits for the end of a run that was interrupted, and returns its state.
    fn interrupted(&self, started: Started, exit_code: i32, error: &str) -> Value {
        let (code, summary) = self.ended(started);
        assert_eq!(code, Some(exit_code), "{summary}");
        assert_eq!(summary["ok"], false);
        assert_eq!(summary["error"], error);
        let events = self.text("events.jsonl");
        let end: Value = serde_json::from_str(events.lines().last().unwrap()).unwrap();
        assert_eq!((&end["ev"], &end["ok"]), (&"run_end".into(), &false.into()));
        serde_json::from_str(&self.text("out.json")).unwrap()
    }
}

/// What a run left.
#[cfg(unix)]
struct Ended {
    /// The tools that ran, by name.
    tries: Vec<String>,
    state: Value,
    events: String,
}

/// Runs a document whose tools note their names in `tries`, of which one sends
/// SIGTERM. Every signal is in the process before that tool ends.
#[cfg(unix)]
fn after_sigterm(name: &str, document: &str) -> Ended {
    let run = Run::of(name, &with_tools(document));
    let state = run.interrupted(run.start(), 143, "Interrupted (SIGTERM)");
    Ended {
        tries: run.text("tries").lines().map(str::to_string).collect(),
        state,
        events: run.text("events.jsonl"),
    }
}

/// `run: X` is a tool that notes X, and `stop: X` one that sends the signal, too.
#[cfg(unix)]
fn with_tools(document: &str) -> String {
    let tool = |name: &str, script: &str| {
        format!(
            "type: tool, provider: shell, params: {{command: sh, allowed_commands: [sh], \
             args: [\"-c\", \"echo {name} >> tries; {script}\"]}}"
        )
    };
    let line = |line: &str| {
        for (what, script) in [
            ("run: ", "true"),
            ("stop: ", "kill -TERM $PPID"),
            ("fail: ", "kill -TERM $PPID; exit 3"),
        ] {
            if let Some((before, name)) = line.split_once(what) {
                let end = name.find([',', '}']).unwrap();
                let (name, rest) = name.split_at(end);
                let tool = tool(name, script);
                return format!("{before}name: {name}, {tool}{rest}");
            }
        }
        line.to_string()
    };
    document.lines().map(|l| line(l) + "\n").collect()
}

#[cfg(unix)]
#[test]
fn no_further_attempt_of_a_tool() {
    for backoff_ms in [0, 10] {
        let document = format!(
            "effects:\n  - {{fail: a, on_error: continue, \
             retries: {{max_attempts: 3, backoff_ms: {backoff_ms}}}}}\n"
        );
        let Ended { tries, state, .. } = after_sigterm("retry", &document);
        assert_eq!(tries, ["a"]);
        assert_eq!(state["prime"]["meta"]["error"], "Interrupted (SIGTERM)");
    }
}

#[cfg(unix)]
#[test]
fn no_further_attempt_of_a_use() {
    let document = "\
effects:
  - name: child
    type: use
    retries: {max_attempts: 3, backoff_ms: 10}
    inline: |
      effects:
        - {fail: a}
";
    assert_eq!(after_sigterm("use", document).tries, ["a"]);
}

#[cfg(unix)]
#[test]
fn no_next_step_of_a_chain() {
    let Ended { tries, state, .. } =
        after_sigterm("chain", "effects:\n  - {stop: a}\n  - {run: b}\n");
    assert_eq!(tries, ["a"]);
    // The signal can have come before the step's end or after it.
    assert!(state["prime"]["a"]["meta"]["error"].is_null(), "{state}");
}

#[cfg(unix)]
#[test]
fn no_next_step_of_an_if() {
    let document = "\
effects:
  - name: choice
    type: if
    if: {mode: cel, expr: \"true\"}
    then:
      - {stop: a}
      - {run: b}
";
    let Ended {
        tries,
        state,
        events,
    } = after_sigterm("if", document);
    assert_eq!(tries, ["a"]);
    assert!(
        events.contains(".a\"") && !events.contains(".b\""),
        "{events}"
    );
    let error = &state["prime"]["choice"]["meta"]["error"];
    assert_eq!(error, "Interrupted (SIGTERM)");
}

#[cfg(unix)]
#[test]
fn no_branch_of_a_tree_that_waits_for_its_turn() {
    // For one of the tree's workers, or for a slot of its group.
    for (tree, tool) in [
        ("max_concurrency: 1", ""),
        ("on_error: fail", ", group: one"),
    ] {
        let document = format!(
            "effects:\n  - name: fan\n    type: dynamic\n    flow: tree\n    {tree}\n    \
             effects:\n      - {{stop: a{tool}}}\n      - {{run: b{tool}}}\n"
        );
        assert_eq!(after_sigterm("tree", &document).tries, ["a"], "{tree}");
    }
}

#[cfg(unix)]
#[test]
fn no_next_pass_of_a_loop() {
    for flow in ["chain", "tree"] {
        let document = format!(
            "effects:\n  - {{name: list, type: tool, provider: json, \
             params: {{mode: parse, input: \"[1, 2, 3]\"}}}}\n  \
             - name: passes\n    type: loop\n    flow: {flow}\n    \
             max_concurrency: 1\n    each: {{in: prime.list.value, as: item}}\n    max_iterations: 5\n    \
             body:\n      - {{stop: a}}\n"
        );
        assert_eq!(after_sigterm("each", &document).tries, ["a"], "{flow}");
    }
    let document = "\
effects:
  - name: passes
    type: loop
    while: {mode: cel, expr: \"true\"}
    max_iterations: 5
    body:
      - {stop: a}
";
    assert_eq!(after_sigterm("while", document).tries, ["a"]);
}

#[cfg(unix)]
#[test]
fn no_further_attempt_of_a_prompt() {
    let document = "\
adapter: claude_code
effects:
  - name: ask
    type: prompt
    model: some
    template: hi
    on_error: continue
    retries: {max_attempts: 3, backoff_ms: 10}
";
    let run = Run::of("prompt", document);
    // Written by another process: one that this one starts for another test could
    // otherwise still hold it open for writing when it is started (ETXTBSY).
    let script = "#!/bin/sh\\ncat > /dev/null\\necho a >> $(dirname $0)/tries\\nkill -TERM $PPID\\nexit 1\\n";
    let write = format!("printf '{script}' > claude && chmod 700 claude");
    let mut sh = Command::new("sh");
    let written = sh.args(["-c", &write]).current_dir(&run.folder).status();
    assert!(written.unwrap().success());
    run.interrupted(run.start(), 143, "Interrupted (SIGTERM)");
    assert_eq!(run.text("tries"), "a\n");
}

#[cfg(unix)]
#[test]
fn a_run_whose_last_step_gets_the_signal_is_no_success() {
    let Ended { tries, state, .. } = after_sigterm("last", "effects:\n  - {stop: a}\n");
    assert_eq!(tries, ["a"]);
    assert_eq!(state["prime"]["meta"]["error"], "Interrupted (SIGTERM)");
}

/// As in cof: the step was interrupted, whatever it says itself.
#[cfg(unix)]
#[test]
fn a_last_step_that_fails_after_the_signal_was_interrupted() {
    let Ended {
        tries,
        state,
        events,
    } = after_sigterm("last-fails", "effects:\n  - {fail: a}\n");
    assert_eq!(tries, ["a"]);
    let meta = &state["prime"]["a"]["meta"];
    assert!(
        meta["error"].is_null() && meta["completed_at"].is_null(),
        "{state}"
    );
    assert_eq!(state["prime"]["meta"]["error"], "Interrupted (SIGTERM)");
    let ends = |line: &&str| line.contains("\"ev\":\"end\"") && line.contains("\"prime.a\"");
    assert_eq!(events.lines().find(ends), None);
    assert!(events.contains("\"signal\":\"SIGTERM\""), "{events}");
}

/// The run's own failure stays its own when the signal comes after it (#799).
#[cfg(unix)]
#[test]
fn a_failure_before_the_signal_stays_the_runs_own() {
    let document = "\
effects:
  - {name: a, type: tool, provider: json, params: {mode: parse, input: no}}
finally:
  - {stop: b}
";
    for (name, document) in [
        ("failed", document.to_string()),
        (
            "child-failed",
            format!(
                "effects:\n  - name: child\n    type: use\n    inline: |\n{}",
                document
                    .lines()
                    .map(|line| format!("      {line}\n"))
                    .collect::<String>()
            ),
        ),
    ] {
        let run = Run::of(name, &with_tools(&document));
        let (code, summary) = run.ended(run.start());
        assert_eq!(code, Some(1), "{summary}");
        assert!(
            summary["error"].as_str().unwrap().contains("prime.a"),
            "{summary}"
        );
        assert_eq!(run.text("tries"), "b\n");
    }
}

/// The first secret's program sends the signal, and the second's never starts.
#[cfg(unix)]
#[test]
fn a_signal_while_a_secret_is_fetched_interrupts_the_step() {
    let run = Run::of("secret", &with_tools("effects:\n  - {run: a}\n"));
    let config = r#"{"runtime": {
        "secrets": {
            "one": {"command": ["sh", "-c", "echo one >> tries; kill -TERM $PPID; echo 1"]},
            "two": {"command": ["sh", "-c", "echo two >> tries; echo 2"]}},
        "plugins": {"shell": {"env": {"A": {"secret": "one"}, "B": {"secret": "two"}}}}}}"#;
    fs::write(run.folder.join("config.json"), config).unwrap();
    let state = run.interrupted(run.start(), 143, "Interrupted (SIGTERM)");
    assert_eq!(run.text("tries"), "one\n");
    assert!(state["prime"]["a"]["meta"]["error"].is_null(), "{state}");
}

/// The signal comes while the first of two adapters is asked. As in cof, `--out`
/// has what there is, and the events, which a document's first step begins, don't.
#[cfg(unix)]
#[test]
fn no_further_check_before_the_run() {
    let model = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = model.local_addr().unwrap();
    let document = "adapter: ollama\neffects:\n  - {run: a}\n  \
         - {name: b, type: prompt, provider: second, template: hi}\n";
    let run = Run::of("checks", &with_tools(document));
    let config = format!(
        r#"{{"default_model": "some", "runtime": {{"adapters": {{
            "ollama": {{"base_url": "http://{address}"}},
            "second": {{"adapter": "ollama", "base_url": "http://{address}"}}}}}}}}"#
    );
    fs::write(run.folder.join("config.json"), config).unwrap();
    // Asked again and again, so that nothing waits for ever.
    model.set_nonblocking(true).unwrap();
    let started = run.start();
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut asked = loop {
        match model.accept() {
            Ok((asked, _)) => break asked,
            Err(_) => assert!(Instant::now() < deadline, "no adapter was asked"),
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    signal_group(started.0.id(), 15);
    std::io::Write::write_all(&mut asked, b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n").unwrap();
    drop(asked);
    let (code, summary) = run.ended(started);
    assert_eq!(code, Some(143), "{summary}");
    assert_eq!(summary["error"], "Interrupted (SIGTERM)");
    assert!(model.accept().is_err(), "the second adapter was asked");
    assert!(!run.folder.join("events.jsonl").exists());
    let state: Value = serde_json::from_str(&run.text("out.json")).unwrap();
    assert!(state["prime"].is_null() && state["runtime"]["last_run"]["completed_at"].is_string());
    assert_eq!(run.text("tries"), "");
}

#[cfg(unix)]
#[test]
fn a_finally_runs_whole_and_the_signal_counts_after_it() {
    let before = "effects:\n  - {stop: a}\n  - {run: b}\nfinally:\n  - {run: c}\n  - {run: d}\n";
    assert_eq!(after_sigterm("finally", before).tries, ["a", "c", "d"]);
    let during = "\
effects:
  - name: part
    type: dynamic
    effects:
      - {run: a}
    finally:
      - {stop: b}
      - {run: c}
  - {run: d}
";
    assert_eq!(after_sigterm("in-finally", during).tries, ["a", "b", "c"]);
}

/// Also on Windows, where another program asks for it.
#[test]
fn a_request_from_outside_starts_no_next_step() {
    let document = "\
effects:
  - {name: slow, type: tool, provider: sleep, params: {seconds: 3}}
  - {name: next, type: tool, provider: json, params: {mode: parse, input: \"1\"}}
";
    let run = Run::of("outside", document);
    let started = run.start();
    let deadline = Instant::now() + Duration::from_secs(30);
    while !run.text("events.jsonl").contains("prime.slow") {
        assert!(Instant::now() < deadline, "the first step never started");
        std::thread::sleep(Duration::from_millis(10));
    }
    signal_group(started.0.id(), 2);
    let state = run.interrupted(started, 130, "Interrupted (Ctrl-C/SIGINT)");
    assert!(state["prime"]["next"].is_null(), "{state}");
}
