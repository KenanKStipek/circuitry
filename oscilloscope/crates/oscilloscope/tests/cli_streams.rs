//! Which stream `osi`'s own CLI-parsing errors land on (#422): a
//! usage error (exit 2) must print to stderr, same as every
//! other error osi reports; `--help`/`--version` (exit 0) still print
//! to stdout, like any other successful output. Needs no `cof`.

use std::io::Read;
use std::os::unix::fs::PermissionsExt;
use std::process::{Command, Stdio};
use std::time::Duration;

/// Issue #649: every spawn of `osi` in this file points history at
/// its own throwaway directory, never the real one -- a bare `HOME`
/// override alone isn't enough, since an inherited `XDG_STATE_HOME`
/// or `OSI_HISTORY_DIR` from the ambient environment would still
/// win over it. Called right after `.env("HOME", ...)` at every
/// spawn site below.
fn isolate_history(cmd: &mut Command, home: &std::path::Path) {
    cmd.env("OSI_HISTORY_DIR", home.join("history"));
    cmd.env_remove("XDG_STATE_HOME");
    cmd.env_remove("OSI_HISTORY");
    // Issue #698: same discipline for the run registry -- every
    // bare-`osi` test in this file discovers runs through it.
    cmd.env("OSI_RUNS_DIR", home.join("runs"));
    cmd.env("CIRCUITRY_QUESTIONS_DIR", home.join("questions"));
    cmd.env_remove("XDG_RUNTIME_DIR");
}

fn run(args: &[&str]) -> std::process::Output {
    let home = tempfile::tempdir().expect("temp home");
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_osi"));
    cmd.args(args).env("HOME", home.path());
    isolate_history(&mut cmd, home.path());
    cmd.stdin(Stdio::null()).output().expect("spawn osi")
}

#[test]
fn a_usage_error_prints_to_stderr_not_stdout() {
    let out = run(&["--bogus-flag", "do-thing.yml"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(
        out.stdout.is_empty(),
        "stdout should be empty: {:?}",
        String::from_utf8_lossy(&out.stdout)
    );
    assert!(
        !out.stderr.is_empty(),
        "the usage error should be on stderr"
    );
}

#[test]
fn no_args_without_a_tty_lists_discovered_runs_on_stdout_and_exits_0() {
    // No orchestration, and `Command::output()` always pipes stdout
    // (never a TTY) -- a usage error no longer applies here at all.
    // `OSI_RUNS_DIR` is isolated
    // above, but the process scan one of its three sources runs is
    // deliberately machine-wide (not just this test's own isolated
    // environment), so this only asserts the exit code and that
    // nothing goes to stderr -- never that stdout itself is empty,
    // which a real orchestration already running elsewhere on the
    // same machine could legitimately make false.
    let out = run(&[]);
    assert_eq!(out.status.code(), Some(0));
    assert!(out.stderr.is_empty());
}

#[test]
fn help_prints_to_stdout_not_stderr() {
    let out = run(&["--help"]);
    assert_eq!(out.status.code(), Some(0));
    assert!(!out.stdout.is_empty());
    assert!(
        out.stderr.is_empty(),
        "stderr should be empty: {:?}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn version_prints_to_stdout_not_stderr() {
    let out = run(&["--version"]);
    assert_eq!(out.status.code(), Some(0));
    assert!(!out.stdout.is_empty());
    assert!(out.stderr.is_empty());
}

#[test]
fn a_dash_e_input_reaches_the_plan_compile() {
    // A document with a required `interface.inputs` entry only
    // compiles into a real plan once the matching `-e` reaches
    // `electricity::check_options` via osi's own CLI, not just
    // electricity-compiler's own already-tested behavior one layer
    // down. Observable here only indirectly, through the "couldn't
    // compile a plan" fallback notice on stderr (O-1 has no plan-
    // rendering UI yet) -- `--engine electricity` with a config but
    // with the binary itself not on PATH still reaches the plan
    // compile before the later launch failure, so this needs no real
    // engine at all. PATH is pointed at an empty directory rather than
    // relying on `electricity` simply not being installed on whatever
    // machine runs this: with it on PATH, this
    // would spawn a real engine under a real HOME instead.
    let work = tempfile::tempdir().unwrap();
    let empty_path = work.path().join("empty-path");
    std::fs::create_dir(&empty_path).unwrap();
    let home = work.path().join("home");
    std::fs::create_dir(&home).unwrap();
    let doc = work.path().join("do.yml");
    std::fs::write(
        &doc,
        "interface:\n  inputs:\n    name:\n      type: string\n      required: true\neffects:\n  - name: hello\n    type: tool\n    provider: shell\n    params:\n      command: echo\n      args: [\"hi\"]\n",
    )
    .unwrap();
    let config = work.path().join("config.json");
    std::fs::write(&config, "{}").unwrap();
    let out_dir = work.path().join("out");

    let mut without_input_cmd = Command::new(env!("CARGO_BIN_EXE_osi"));
    without_input_cmd
        .arg(&doc)
        .arg(&config)
        .arg("--engine")
        .arg("electricity")
        .arg("--out-dir")
        .arg(&out_dir)
        .env("PATH", &empty_path)
        .env("HOME", &home);
    isolate_history(&mut without_input_cmd, &home);
    let without_input = without_input_cmd
        .stdin(Stdio::null())
        .output()
        .expect("spawn osi");
    let stderr = String::from_utf8_lossy(&without_input.stderr);
    assert!(
        stderr.contains("couldn't compile a plan"),
        "stderr:\n{stderr}"
    );

    let mut with_input_cmd = Command::new(env!("CARGO_BIN_EXE_osi"));
    with_input_cmd
        .arg(&doc)
        .arg(&config)
        .arg("-e")
        .arg("name=World")
        .arg("--engine")
        .arg("electricity")
        .arg("--out-dir")
        .arg(&out_dir)
        .env("PATH", &empty_path)
        .env("HOME", &home);
    isolate_history(&mut with_input_cmd, &home);
    let with_input = with_input_cmd
        .stdin(Stdio::null())
        .output()
        .expect("spawn osi");
    let stderr = String::from_utf8_lossy(&with_input.stderr);
    assert!(
        !stderr.contains("couldn't compile a plan"),
        "stderr:\n{stderr}"
    );
}

#[test]
fn an_existing_world_accessible_out_dir_is_warned_about_not_chmodded() {
    // osi must never force a pre-existing --out-dir to 0700 (it
    // didn't create it, and chmod'ing a directory outside its own run
    // directory is an unrequested, possibly even EPERM-failing,
    // change) -- it only warns on stderr. `--engine electricity` with
    // a config but with the `electricity` binary itself not on PATH
    // reaches the launch-failure path (exit 1) only *after*
    // `create_run_dir` has already run (moved to immediately
    // before the spawn) -- with no `cof` needed at all, so this never
    // touches the owner's own real `cof`/HOME either. PATH is
    // pointed at an empty directory and HOME at a scratch one rather
    // than relying on the ambient environment.
    let work = tempfile::tempdir().unwrap();
    let empty_path = work.path().join("empty-path");
    std::fs::create_dir(&empty_path).unwrap();
    let home = work.path().join("home");
    std::fs::create_dir(&home).unwrap();
    let doc = work.path().join("do.yml");
    std::fs::write(&doc, "effects: []\n").unwrap();
    let config = work.path().join("config.json");
    std::fs::write(&config, "{}").unwrap();
    let out_dir = work.path().join("out");
    std::fs::create_dir(&out_dir).unwrap();
    std::fs::set_permissions(&out_dir, std::fs::Permissions::from_mode(0o777)).unwrap();

    let mut cmd = Command::new(env!("CARGO_BIN_EXE_osi"));
    cmd.arg(&doc)
        .arg(&config)
        .arg("--engine")
        .arg("electricity")
        .arg("--out-dir")
        .arg(&out_dir)
        .env("PATH", &empty_path)
        .env("HOME", &home);
    isolate_history(&mut cmd, &home);
    let out = cmd.stdin(Stdio::null()).output().expect("spawn osi");

    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("group- or world-accessible"),
        "stderr:\n{stderr}"
    );
    let mode = std::fs::metadata(&out_dir).unwrap().permissions().mode();
    assert_eq!(
        mode & 0o777,
        0o777,
        "a pre-existing out-dir's mode must be left untouched"
    );
}

#[test]
fn watch_says_what_its_waiting_for_when_the_live_state_file_is_not_there_yet() {
    // An existing but still-empty run directory (a run that
    // hasn't started writing yet, or never will) looks identical to a
    // silent hang without this.
    let dir = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_osi"));
    cmd.arg("watch").arg(dir.path()).env("HOME", home.path());
    isolate_history(&mut cmd, home.path());
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn osi watch");

    let mut stderr = child.stderr.take().unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        // The notice interpolates a path, so it reaches the pipe in
        // several separate writes; a reader that stops at the first
        // chunk containing "waiting for" can see that phrase before
        // the path itself has arrived. Collect raw bytes and only
        // stop once a newline follows "waiting for" (the notice's own
        // line is complete), decoding once at the end so a multi-byte
        // character split across two reads isn't garbled mid-stream.
        let mut buf = [0u8; 4096];
        let mut collected: Vec<u8> = Vec::new();
        loop {
            match stderr.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    collected.extend_from_slice(&buf[..n]);
                    let needle = b"waiting for";
                    if let Some(pos) = collected.windows(needle.len()).position(|w| w == needle) {
                        if collected[pos + needle.len()..].contains(&b'\n') {
                            break;
                        }
                    }
                }
                Err(_) => break,
            }
        }
        let _ = tx.send(String::from_utf8_lossy(&collected).into_owned());
    });
    let collected = rx
        .recv_timeout(Duration::from_secs(30))
        .unwrap_or_else(|_| "<no output within 30s>".to_string());

    let _ = child.kill();
    let _ = child.wait();

    assert!(collected.contains("waiting for"), "stderr:\n{collected}");
    assert!(
        collected.contains("state.live.json"),
        "stderr:\n{collected}"
    );
}

#[test]
fn watch_with_no_events_stream_warns_once_instead_of_hanging_silently() {
    // A run directory from a bare `cof run --live-state ... --out
    // ...` (no `--events`) gives `osi watch` no pid to probe, and an
    // aborted run never writes a completed state either — the
    // decision here is no staleness timeout (a quiet
    // run can be quiet for a long time), just a once-only stderr
    // notice of what watch is relying on instead (Ctrl-C), so a user
    // attached to a run that goes on to abort isn't left looking at a
    // silent hang with no explanation at all. This run deliberately
    // never ends (no `runtime.last_run.completed_at`, no `events
    // .jsonl`), so the test kills `osi watch` itself once the warning
    // has been seen rather than waiting for it to exit on its own.
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("state.live.json"),
        r#"{"runtime":{"last_run":{"completed_at":null}},"prime":{"value":null,"meta":{"completed_at":null}}}"#,
    )
    .unwrap();

    let home = tempfile::tempdir().unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_osi"));
    cmd.arg("watch").arg(dir.path()).env("HOME", home.path());
    isolate_history(&mut cmd, home.path());
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn osi watch");

    // A plain blocking `read` can't be bounded by this test's own
    // deadline once it's already inside the call, so the read itself
    // runs on its own thread: the main thread polls that thread (which
    // osi watch, left running forever with nothing left to report,
    // can't ever finish on its own) against a hard deadline instead.
    let mut stderr = child.stderr.take().unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut buf = [0u8; 4096];
        let mut collected = String::new();
        loop {
            match stderr.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    collected.push_str(&String::from_utf8_lossy(&buf[..n]));
                    if collected.contains("--events") && collected.contains("Ctrl-C") {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
        let _ = tx.send(collected);
    });

    let collected = rx
        .recv_timeout(Duration::from_secs(30))
        .unwrap_or_else(|_| "<no output within 30s>".to_string());

    let _ = child.kill();
    let _ = child.wait();

    assert!(collected.contains("--events"), "stderr:\n{collected}");
    assert!(collected.contains("Ctrl-C"), "stderr:\n{collected}");
}

/// `OSI_THEME` picks the theme, and the pre-rename `OSP_THEME` is not read at
/// all (#606: osi was never released under the old name, so there is no
/// fallback). The theme is resolved before any engine is looked up, and
/// electricity without a config stops right after it, so neither invocation
/// needs `cof` or electricity on `PATH`.
#[test]
fn osi_theme_is_read_and_the_old_osp_theme_is_ignored() {
    let dir = tempfile::tempdir().expect("temp dir");
    let doc = dir.path().join("doc.yml");
    std::fs::write(&doc, "effects: []\n").expect("write doc");
    let empty_bin = dir.path().join("bin");
    std::fs::create_dir(&empty_bin).expect("bin dir");
    let home = dir.path().join("home");
    std::fs::create_dir(&home).expect("home dir");
    let run_with = |var: &str| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_osi"));
        cmd.arg(&doc)
            .args(["--engine", "electricity"])
            .env_remove("OSI_THEME")
            .env_remove("OSP_THEME")
            .env(var, "bogus")
            .env("PATH", &empty_bin)
            .env("HOME", &home);
        isolate_history(&mut cmd, &home);
        cmd.stdin(Stdio::null()).output().expect("spawn osi")
    };

    let new_name = run_with("OSI_THEME");
    let stderr = String::from_utf8_lossy(&new_name.stderr);
    assert_eq!(new_name.status.code(), Some(2), "{stderr}");
    assert!(stderr.contains("osi: unknown theme \"bogus\""), "{stderr}");

    let old_name = run_with("OSP_THEME");
    let stderr = String::from_utf8_lossy(&old_name.stderr);
    assert!(
        !stderr.contains("unknown theme"),
        "OSP_THEME must not be read: {stderr}"
    );
    assert!(stderr.contains("electricity needs a config"), "{stderr}");
}

#[test]
fn man_roff_prints_the_real_page_piped() {
    let out = run(&["man", "--roff"]);
    assert_eq!(out.status.code(), Some(0));
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains(".TH OSI 1"), "{stdout}");
    assert!(stdout.contains(".SH OPTIONS"), "{stdout}");
    assert!(stdout.contains(".SH EXIT STATUS"), "{stdout}");
}

#[test]
fn man_watch_roff_prints_the_real_page_piped() {
    let out = run(&["man", "watch", "--roff"]);
    assert_eq!(out.status.code(), Some(0));
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains(".TH OSI-WATCH 1"), "{stdout}");
    assert!(stdout.contains("osi-watch \\- "), "{stdout}");
}

/// `osi` with these theme files, `(name, text)`, in its config folder.
fn run_with_themes(files: &[(&str, &str)], args: &[&str]) -> (std::process::Output, String) {
    let home = tempfile::tempdir().expect("temp home");
    let themes = home.path().join(".config/circuitry/themes");
    std::fs::create_dir_all(&themes).expect("themes dir");
    for (name, text) in files {
        std::fs::write(themes.join(name), text).expect("write theme");
    }
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_osi"));
    cmd.args(args)
        .env("HOME", home.path())
        .env("OSI_PROCESS_SCAN", "0")
        .env_remove("OSI_THEME");
    isolate_history(&mut cmd, home.path());
    let out = cmd.stdin(Stdio::null()).output().expect("spawn osi");
    let themes = themes.to_str().expect("a UTF-8 temp path").to_string();
    (out, themes)
}

const PAPER: (&str, &str) = ("paper.toml", "base = \"solarized-light\"\n");
const BAD: (&str, &str) = (
    "bad.toml",
    "base = \"nord\"\n[colors]\naccnt = \"#ffffff\"\n",
);

#[test]
fn themes_lists_every_theme_with_where_it_is_from() {
    let (out, themes) = run_with_themes(&[PAPER, BAD], &["themes"]);
    assert_eq!(out.status.code(), Some(0));
    let stdout = String::from_utf8_lossy(&out.stdout);
    let lines: Vec<&str> = stdout.lines().collect();
    assert_eq!(lines.len(), 12, "{stdout}");
    assert_eq!(lines[0], "terminal          -      built in");
    assert_eq!(lines[1], "dracula           dark   built in");
    assert_eq!(
        lines[11],
        format!("paper             light  {themes}/paper.toml")
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        stderr,
        format!("osi: {themes}/bad.toml:3: there is no role \"accnt\"\n")
    );
}

#[test]
fn themes_json_has_the_same_list_and_the_problems() {
    let (out, themes) = run_with_themes(&[PAPER, BAD], &["themes", "--json"]);
    assert_eq!(out.status.code(), Some(0));
    let listing: serde_json::Value = serde_json::from_slice(&out.stdout).expect("JSON");
    let listed = listing["themes"].as_array().expect("themes");
    assert_eq!(listed.len(), 12);
    assert_eq!(
        listed[0],
        serde_json::json!({"name": "terminal", "dark": null, "origin": "built_in"})
    );
    assert_eq!(
        listed[11],
        serde_json::json!({
            "name": "paper",
            "dark": false,
            "origin": {"file": format!("{themes}/paper.toml")},
        })
    );
    assert_eq!(
        listing["problems"],
        serde_json::json!([{
            "path": format!("{themes}/bad.toml"),
            "line": 3,
            "message": "there is no role \"accnt\"",
        }])
    );
}

/// A theme of one's own is taken by name, an unknown name lists it, and
/// one whose file is bad is reported while osi goes on.
#[test]
fn theme_takes_an_own_theme_by_name() {
    let themed = |name| run_with_themes(&[PAPER, BAD], &["--log", "--theme", name]).0;
    assert_eq!(themed("paper").status.code(), Some(0));

    let unknown = themed("bogus");
    assert_eq!(unknown.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&unknown.stderr);
    assert!(stderr.contains("unknown theme \"bogus\""), "{stderr}");
    assert!(stderr.trim_end().ends_with("one-dark, paper"), "{stderr}");

    let bad = themed("bad");
    assert_eq!(bad.status.code(), Some(0));
    let stderr = String::from_utf8_lossy(&bad.stderr);
    assert!(stderr.contains("bad.toml:3: "), "{stderr}");
}
