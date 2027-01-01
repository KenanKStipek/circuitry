//! End-to-end tests for run history (issue #649) against a real
//! `cof` (enabled only with `OSI_E2E_COF=1` and `cof` on `PATH`, same
//! as `e2e_cof.rs`) and, for issue #650's own gap, a real
//! `electricity` too (`OSI_E2E_ELECTRICITY=1`, same as
//! `e2e_electricity.rs`). Every spawn below points `OSI_HISTORY_DIR`
//! at this test's own temp directory, on top of the usual isolated
//! `HOME` (`support::TestHome`) -- belt and suspenders against ever
//! touching the real `~/.local/state/circuitry/osi/history`.

mod support;

use std::os::unix::io::AsRawFd;
use std::time::{Duration, Instant};

use oscilloscope_core::history;
use oscilloscope_core::plan::PlanTree;
use support::{
    AutoKill, ELECTRICITY_CONFIG, SCRIPTED_CONFIG, SLOW_DOC, TestHome, drain_continuously,
    e2e_electricity_enabled, e2e_enabled, open_pty, osi_command, osi_electricity_command,
    scripted_config, send_bytes, spawn_osi_on_pty, wait_for_screen_text, wait_for_step_start,
    wait_with_timeout, wait_with_timeout_capturing_stdout,
    wait_with_timeout_capturing_stdout_and_stderr, write_doc,
};

fn run_once(
    home: &TestHome,
    history_dir: &std::path::Path,
    doc: &std::path::Path,
    config: &std::path::Path,
    work: &std::path::Path,
    run_dir_name: &str,
) -> (std::process::ExitStatus, String) {
    let run_dir = work.join(run_dir_name);
    let child = osi_command(home)
        .arg(doc)
        .arg(config)
        .arg("--out-dir")
        .arg(&run_dir)
        .arg("--log")
        .env("OSI_HISTORY_DIR", history_dir)
        .current_dir(work)
        .spawn()
        .expect("spawn osi");
    wait_with_timeout_capturing_stdout(child, Duration::from_secs(30))
}

#[test]
fn two_runs_of_one_document_leave_two_records_with_the_same_document_hash() {
    if !e2e_enabled() {
        eprintln!("skipping: OSI_E2E_COF not set or cof not on PATH");
        return;
    }
    let home = TestHome::new();
    let history_dir = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let doc = write_doc(
        work.path(),
        "do.yml",
        "effects:\n  - name: hello\n    type: tool\n    provider: shell\n    params:\n      command: echo\n      args: [\"hi\"]\n",
    );
    let config = write_doc(work.path(), "config.json", SCRIPTED_CONFIG);

    let (status1, stdout1) = run_once(
        &home,
        history_dir.path(),
        &doc,
        &config,
        work.path(),
        "run1",
    );
    assert!(status1.success(), "stdout:\n{stdout1}");
    let (status2, stdout2) = run_once(
        &home,
        history_dir.path(),
        &doc,
        &config,
        work.path(),
        "run2",
    );
    assert!(status2.success(), "stdout:\n{stdout2}");

    let document = std::fs::canonicalize(&doc)
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let records = history::read_records(history_dir.path(), &document);
    assert_eq!(records.len(), 2, "expected two records, got {records:?}");
    assert_eq!(records[0].document_hash, records[1].document_hash);
    assert!(records[0].document_hash.is_some());
    assert_ne!(records[0].run_id, records[1].run_id);
    for record in &records {
        assert_eq!(record.outcome, history::Outcome::Ok);
        assert_eq!(record.engine.as_deref(), Some("cof"));
        assert_eq!(record.config.as_deref(), config.to_str());
    }
    // `run_dir` is made absolute, not symlink-resolved: it's read
    // back before the directory it names necessarily still exists,
    // so this must match the path as given (`work`'s own, already
    // absolute), never a `canonicalize`d one (macOS's own `/tmp` ->
    // `/private/tmp` symlink would otherwise make this flaky).
    assert_eq!(
        records[0].run_dir.as_deref(),
        work.path().join("run1").to_str()
    );
    assert_eq!(
        records[1].run_dir.as_deref(),
        work.path().join("run2").to_str()
    );
}

#[test]
fn a_failed_run_is_recorded_as_failed_and_never_feeds_the_statistics() {
    if !e2e_enabled() {
        eprintln!("skipping: OSI_E2E_COF not set or cof not on PATH");
        return;
    }
    let home = TestHome::new();
    let history_dir = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let doc = write_doc(
        work.path(),
        "do.yml",
        "effects:\n  - name: boom\n    type: tool\n    provider: shell\n    params:\n      command: \"false\"\n",
    );
    let config = write_doc(work.path(), "config.json", SCRIPTED_CONFIG);

    let (status, stdout) = run_once(
        &home,
        history_dir.path(),
        &doc,
        &config,
        work.path(),
        "run1",
    );
    assert!(!status.success(), "stdout:\n{stdout}");

    let document = std::fs::canonicalize(&doc)
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let records = history::read_records(history_dir.path(), &document);
    assert_eq!(records.len(), 1, "expected one record, got {records:?}");
    assert_eq!(records[0].outcome, history::Outcome::Failed);

    let stats = history::compute_stats(
        &records,
        records[0].document_hash.as_deref(),
        &PlanTree::empty(),
    );
    assert_eq!(
        stats.same_hash_ok_count, 0,
        "a failed run must not count as ok"
    );
    assert!(stats.whole_run.is_none());
}

/// Issue #780: `--log` never runs the TUI's own redraw loop, the
/// one path `RunModel::observe` ever gets called from before this
/// fix -- `RunModel::backfill_from_final_state`, called right
/// before `HistoryHandle::write`, must still have filled in a
/// prompt's own tokens by the time the record is written.
#[test]
fn a_log_runs_history_record_carries_a_prompts_own_tokens() {
    if !e2e_enabled() {
        eprintln!("skipping: OSI_E2E_COF not set or cof not on PATH");
        return;
    }
    let home = TestHome::new();
    let history_dir = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let doc = write_doc(
        work.path(),
        "do.yml",
        "adapter: scripted\nmodel: scripted-model\neffects:\n  - name: ask\n    type: prompt\n    template: \"hi\"\n",
    );
    let replies = write_doc(
        work.path(),
        "replies.yaml",
        "prime.ask:\n  - text: \"hello back\"\n    tokens_sent: 100\n    tokens_received: 50\n",
    );
    let config = write_doc(work.path(), "config.json", &scripted_config(&replies));

    let (status, stdout) = run_once(
        &home,
        history_dir.path(),
        &doc,
        &config,
        work.path(),
        "run1",
    );
    assert!(status.success(), "stdout:\n{stdout}");

    let document = std::fs::canonicalize(&doc)
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let records = history::read_records(history_dir.path(), &document);
    assert_eq!(records.len(), 1, "expected one record, got {records:?}");
    let step = records[0]
        .steps
        .values()
        .find(|s| s.tokens_sent.is_some())
        .unwrap_or_else(|| {
            panic!(
                "expected a step with recorded tokens, got {:?}",
                records[0].steps
            )
        });
    assert_eq!(step.tokens_sent, Some(100));
    assert_eq!(step.tokens_received, Some(50));
}

#[test]
fn no_history_and_history_off_read_nothing_and_create_nothing() {
    if !e2e_enabled() {
        eprintln!("skipping: OSI_E2E_COF not set or cof not on PATH");
        return;
    }
    let home = TestHome::new();
    let work = tempfile::tempdir().unwrap();
    let doc = write_doc(
        work.path(),
        "do.yml",
        "effects:\n  - name: hello\n    type: tool\n    provider: shell\n    params:\n      command: echo\n      args: [\"hi\"]\n",
    );
    let config = write_doc(work.path(), "config.json", SCRIPTED_CONFIG);

    for flag in ["--no-history", "OSI_HISTORY=off"] {
        // Never created by `tempfile` itself (unlike `tempdir()`,
        // which exists the moment it's made) -- a path under one
        // that's never touched at all, so its own non-existence
        // after the run proves nothing was ever written there.
        let container = tempfile::tempdir().unwrap();
        let history_dir = container.path().join("history");
        let run_dir = work.path().join(format!("run-{}", flag.replace('=', "-")));
        let mut cmd = osi_command(&home);
        cmd.arg(&doc)
            .arg(&config)
            .arg("--out-dir")
            .arg(&run_dir)
            .arg("--log")
            .env("OSI_HISTORY_DIR", &history_dir)
            .current_dir(work.path());
        if flag == "--no-history" {
            cmd.arg("--no-history");
        } else {
            cmd.env("OSI_HISTORY", "off");
        }
        let (status, stdout) = wait_with_timeout_capturing_stdout(
            cmd.spawn().expect("spawn osi"),
            Duration::from_secs(30),
        );
        assert!(status.success(), "stdout:\n{stdout}");
        assert!(
            !history_dir.exists(),
            "{flag} must create no history directory at all"
        );
    }
}

#[test]
fn a_fourth_runs_glance_line_shows_the_history_eta_while_earlier_ones_show_the_loop_eta_or_none() {
    if !e2e_enabled() {
        eprintln!("skipping: OSI_E2E_COF not set or cof not on PATH");
        return;
    }
    let home = TestHome::new();
    let history_dir = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let doc = write_doc(
        work.path(),
        "do.yml",
        "effects:\n  - name: hello\n    type: tool\n    provider: shell\n    params:\n      command: echo\n      args: [\"hi\"]\n",
    );
    let config = write_doc(work.path(), "config.json", SCRIPTED_CONFIG);

    for i in 0..3 {
        let (status, stdout) = run_once(
            &home,
            history_dir.path(),
            &doc,
            &config,
            work.path(),
            &format!("run{i}"),
        );
        assert!(status.success(), "stdout:\n{stdout}");
    }

    let run_dir = work.path().join("run-glance");
    let child = osi_command(&home)
        .arg(&doc)
        .arg(&config)
        .arg("--out-dir")
        .arg(&run_dir)
        .arg("--glance")
        .env("OSI_HISTORY_DIR", history_dir.path())
        .current_dir(work.path())
        .spawn()
        .expect("spawn osi --glance");
    let (status, stdout) = wait_with_timeout_capturing_stdout(child, Duration::from_secs(30));
    assert!(status.success(), "stdout:\n{stdout}");
    // Three prior ok runs of the same document hash meet the p50
    // threshold (issue #649): the fourth run's own final `--glance`
    // line shows the history ETA, not the innermost loop's own.
    assert!(
        stdout.contains("ETA ~") && !stdout.contains("loop ETA ~"),
        "stdout:\n{stdout}"
    );
}

#[test]
fn watch_on_a_finished_run_directory_adds_one_record_and_a_second_watch_adds_none() {
    if !e2e_enabled() {
        eprintln!("skipping: OSI_E2E_COF not set or cof not on PATH");
        return;
    }
    let home = TestHome::new();
    let history_dir = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let doc = write_doc(
        work.path(),
        "do.yml",
        "effects:\n  - name: hello\n    type: tool\n    provider: shell\n    params:\n      command: echo\n      args: [\"hi\"]\n",
    );
    let config = write_doc(work.path(), "config.json", SCRIPTED_CONFIG);
    let run_dir = work.path().join("run");
    let child = osi_command(&home)
        .arg(&doc)
        .arg(&config)
        .arg("--out-dir")
        .arg(&run_dir)
        .arg("--log")
        .env("OSI_HISTORY", "off")
        .current_dir(work.path())
        .spawn()
        .expect("spawn osi");
    let (status, stdout, _) =
        wait_with_timeout_capturing_stdout_and_stderr(child, Duration::from_secs(30));
    assert!(status.success(), "stdout:\n{stdout}");

    let document = std::fs::canonicalize(&doc)
        .unwrap()
        .to_string_lossy()
        .into_owned();

    let watch1 = osi_command(&home)
        .arg("watch")
        .arg(&run_dir)
        .arg("--plan")
        .arg(&doc)
        .arg("--log")
        .env("OSI_HISTORY_DIR", history_dir.path())
        .spawn()
        .expect("spawn osi watch");
    let (status1, stdout1, _) =
        wait_with_timeout_capturing_stdout_and_stderr(watch1, Duration::from_secs(30));
    assert!(status1.success(), "stdout:\n{stdout1}");
    let records_after_first_watch = history::read_records(history_dir.path(), &document);
    assert_eq!(
        records_after_first_watch.len(),
        1,
        "expected one record, got {records_after_first_watch:?}"
    );

    let watch2 = osi_command(&home)
        .arg("watch")
        .arg(&run_dir)
        .arg("--plan")
        .arg(&doc)
        .arg("--log")
        .env("OSI_HISTORY_DIR", history_dir.path())
        .spawn()
        .expect("spawn osi watch (second time)");
    let (status2, stdout2, _) =
        wait_with_timeout_capturing_stdout_and_stderr(watch2, Duration::from_secs(30));
    assert!(status2.success(), "stdout:\n{stdout2}");
    let records_after_second_watch = history::read_records(history_dir.path(), &document);
    assert_eq!(
        records_after_second_watch.len(),
        1,
        "the second watch of the same finished run must add no record: {records_after_second_watch:?}"
    );
    assert_eq!(
        records_after_first_watch[0].run_id,
        records_after_second_watch[0].run_id
    );
}

/// Issue #650: run history on a real `electricity`, not just `cof`
/// -- the record's own `engine` field names it correctly.
#[test]
fn an_electricity_run_is_recorded_with_its_own_engine_name() {
    if !e2e_electricity_enabled() {
        eprintln!("skipping: OSI_E2E_ELECTRICITY not set or electricity not on PATH");
        return;
    }
    let home = TestHome::new();
    let history_dir = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let doc = write_doc(
        work.path(),
        "do.yml",
        "effects:\n  - name: hello\n    type: tool\n    provider: json\n    params: {mode: parse, input: \"\\\"hi\\\"\"}\n",
    );
    let config = write_doc(work.path(), "config.json", ELECTRICITY_CONFIG);

    let run_dir = work.path().join("run");
    let child = osi_electricity_command(&home)
        .arg(&doc)
        .arg(&config)
        .arg("--out-dir")
        .arg(&run_dir)
        .arg("--log")
        .env("OSI_HISTORY_DIR", history_dir.path())
        .current_dir(work.path())
        .spawn()
        .expect("spawn osi --engine electricity");
    let (status, stdout) = wait_with_timeout_capturing_stdout(child, Duration::from_secs(30));
    assert!(status.success(), "stdout:\n{stdout}");

    let document = std::fs::canonicalize(&doc)
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let records = history::read_records(history_dir.path(), &document);
    assert_eq!(records.len(), 1, "expected one record, got {records:?}");
    assert_eq!(records[0].outcome, history::Outcome::Ok);
    assert_eq!(records[0].engine.as_deref(), Some("electricity"));
}

/// Issue #650: a document's own history pools runs from both
/// engines under the same `document_hash` -- the whole-run and
/// per-step statistics (`history::compute_stats`) never cared which
/// engine a run used, only the hash, and this is the one place that
/// actually runs the identical document on both to prove it.
#[test]
fn history_pools_a_cof_run_and_an_electricity_run_of_the_same_document() {
    if !e2e_enabled() {
        eprintln!("skipping: OSI_E2E_COF not set or cof not on PATH");
        return;
    }
    if !e2e_electricity_enabled() {
        eprintln!("skipping: OSI_E2E_ELECTRICITY not set or electricity not on PATH");
        return;
    }
    let cof_home = TestHome::new();
    let electricity_home = TestHome::new();
    let history_dir = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let doc = write_doc(
        work.path(),
        "do.yml",
        "effects:\n  - name: hello\n    type: tool\n    provider: json\n    params: {mode: parse, input: \"\\\"hi\\\"\"}\n",
    );
    let cof_config = write_doc(work.path(), "cof_config.json", SCRIPTED_CONFIG);
    let electricity_config = write_doc(work.path(), "electricity_config.json", ELECTRICITY_CONFIG);

    let cof_run_dir = work.path().join("cof_run");
    let cof_child = osi_command(&cof_home)
        .arg(&doc)
        .arg(&cof_config)
        .arg("--out-dir")
        .arg(&cof_run_dir)
        .arg("--log")
        .env("OSI_HISTORY_DIR", history_dir.path())
        .current_dir(work.path())
        .spawn()
        .expect("spawn osi (cof)");
    let (cof_status, cof_stdout) =
        wait_with_timeout_capturing_stdout(cof_child, Duration::from_secs(30));
    assert!(cof_status.success(), "cof stdout:\n{cof_stdout}");

    let electricity_run_dir = work.path().join("electricity_run");
    let electricity_child = osi_electricity_command(&electricity_home)
        .arg(&doc)
        .arg(&electricity_config)
        .arg("--out-dir")
        .arg(&electricity_run_dir)
        .arg("--log")
        .env("OSI_HISTORY_DIR", history_dir.path())
        .current_dir(work.path())
        .spawn()
        .expect("spawn osi --engine electricity");
    let (electricity_status, electricity_stdout) =
        wait_with_timeout_capturing_stdout(electricity_child, Duration::from_secs(30));
    assert!(
        electricity_status.success(),
        "electricity stdout:\n{electricity_stdout}"
    );

    let document = std::fs::canonicalize(&doc)
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let records = history::read_records(history_dir.path(), &document);
    assert_eq!(records.len(), 2, "expected two records, got {records:?}");
    assert!(records.iter().all(|r| r.outcome == history::Outcome::Ok));
    assert_eq!(records[0].document_hash, records[1].document_hash);
    let engines: std::collections::BTreeSet<Option<&str>> =
        records.iter().map(|r| r.engine.as_deref()).collect();
    assert_eq!(
        engines,
        std::collections::BTreeSet::from([Some("cof"), Some("electricity")])
    );

    let stats = history::compute_stats(
        &records,
        records[0].document_hash.as_deref(),
        &PlanTree::empty(),
    );
    let whole_run = stats.whole_run;
    assert!(
        whole_run.is_none(),
        "2 runs is still below the 3-run threshold -- both engines' runs still count toward it: {whole_run:?}"
    );
    assert_eq!(stats.same_hash_ok_count, 2);
}

/// Issue #943: the steps of a `use: path:` child that requires an
/// input are recorded by name, never folded into `(other)`. The run's
/// working directory holds the child, and the run's document is in its
/// `document_dir`.
fn use_childs_steps_are_named(engine: &str, document_dir: &str) {
    let home = TestHome::new();
    let history_dir = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    std::fs::create_dir(work.path().join("parts")).unwrap();
    write_doc(
        &work.path().join("parts"),
        "build.yml",
        "interface:\n  inputs:\n    target: {type: string, required: true}\neffects:\n  - name: compile\n    type: tool\n    provider: shell\n    params: {command: echo, args: [\"a\"]}\n  - name: test\n    type: tool\n    provider: shell\n    params: {command: echo, args: [\"b\"]}\n",
    );
    let document_dir = work.path().join(document_dir);
    std::fs::create_dir_all(&document_dir).unwrap();
    let doc = write_doc(
        &document_dir,
        "main.yml",
        "effects:\n  - name: build\n    type: use\n    path: parts/build.yml\n    inputs: {target: \"x\"}\n",
    );
    let config = write_doc(work.path(), "config.json", ELECTRICITY_CONFIG);
    let child = osi_command(&home)
        .arg("--engine")
        .arg(engine)
        .arg(&doc)
        .arg(&config)
        .arg("--out-dir")
        .arg(work.path().join("run"))
        .arg("--log")
        .env("OSI_HISTORY_DIR", history_dir.path())
        .current_dir(work.path())
        .spawn()
        .expect("spawn osi");
    let (status, stdout) = wait_with_timeout_capturing_stdout(child, Duration::from_secs(30));
    assert!(status.success(), "stdout:\n{stdout}");

    let document = std::fs::canonicalize(&doc)
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let records = history::read_records(history_dir.path(), &document);
    assert_eq!(records.len(), 1, "expected one record, got {records:?}");
    let steps: Vec<&str> = records[0].steps.keys().map(String::as_str).collect();
    assert_eq!(steps, ["build", "build.compile", "build.test"]);
}

#[test]
fn a_record_names_the_steps_of_a_use_child_that_requires_an_input() {
    if !e2e_enabled() {
        eprintln!("skipping: OSI_E2E_COF not set or cof not on PATH");
        return;
    }
    use_childs_steps_are_named("cof", ".");
}

#[test]
fn a_record_names_the_steps_of_a_use_child_that_requires_an_input_on_electricity() {
    if !e2e_electricity_enabled() {
        eprintln!("skipping: OSI_E2E_ELECTRICITY not set or electricity not on PATH");
        return;
    }
    use_childs_steps_are_named("electricity", ".");
}

#[test]
fn a_record_names_the_steps_of_a_use_child_found_from_the_working_directory() {
    if !e2e_enabled() {
        eprintln!("skipping: OSI_E2E_COF not set or cof not on PATH");
        return;
    }
    use_childs_steps_are_named("cof", "docs");
}

#[test]
fn a_record_names_the_steps_of_a_use_child_found_from_the_working_directory_on_electricity() {
    if !e2e_electricity_enabled() {
        eprintln!("skipping: OSI_E2E_ELECTRICITY not set or electricity not on PATH");
        return;
    }
    use_childs_steps_are_named("electricity", "docs");
}

/// Issue #953: with osi still open on a run's ended screen, its record
/// is already in the history; quitting adds nothing. The run ends with
/// its history file locked by this test: the ended screen is drawn all
/// the same, and the record is written once the lock is let go. `watch`
/// opens `osi watch` on a run whose own osi records no history.
fn a_run_is_recorded_while_osi_stays_open(engine: &str, config: &str, watch: bool) {
    let home = TestHome::new();
    let work = tempfile::tempdir().unwrap();
    let doc = write_doc(work.path(), "a.yml", &SLOW_DOC.replace("60", "4"));
    let config = write_doc(work.path(), "config.json", config);
    let run_dir = work.path().join("run");
    let run_args = [
        doc.as_os_str(),
        config.as_os_str(),
        "--engine".as_ref(),
        engine.as_ref(),
        "--out-dir".as_ref(),
        run_dir.as_os_str(),
    ];
    let _launcher = watch.then(|| {
        let launcher = AutoKill::new(
            osi_command(&home)
                .args(run_args)
                .args(["--log", "--no-history"])
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .expect("spawn osi --log"),
        );
        wait_for_step_start(
            &run_dir.join("events.jsonl"),
            "prime.slow",
            Duration::from_secs(20),
        );
        launcher
    });

    let (mut master, slave_path) = open_pty();
    let captured = drain_continuously(master.try_clone().expect("dup the pty master"));
    let watch_args = ["watch".as_ref(), run_dir.as_os_str()];
    let args: &[&std::ffi::OsStr] = if watch { &watch_args } else { &run_args };
    let document = std::fs::canonicalize(&doc).unwrap();
    let history_dir = home.path().join("history");
    history::ensure_history_dir(&history_dir).unwrap();
    let file = history::history_file_path(&history_dir, &document.to_string_lossy());
    let lock = std::fs::File::create(file.with_extension("jsonl.lock")).unwrap();
    assert_eq!(unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX) }, 0);

    let osi = AutoKill::new(spawn_osi_on_pty(&home, &slave_path, args));
    wait_for_screen_text(&captured, "Ended", Duration::from_secs(40));
    let recorded = || {
        std::fs::read_to_string(&file)
            .unwrap_or_default()
            .lines()
            .count()
    };
    assert_eq!(recorded(), 0, "nothing is written past the lock");
    drop(lock);
    let deadline = Instant::now() + Duration::from_secs(30);
    while recorded() == 0 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(recorded(), 1, "recorded with osi still open");

    send_bytes(&mut master, b"q");
    let status = wait_with_timeout(osi.into_inner(), Duration::from_secs(30));
    assert!(status.success(), "got {status:?}");
    assert_eq!(recorded(), 1, "quitting adds nothing");
}

#[test]
fn a_run_is_recorded_while_osi_stays_open_on_cof() {
    if !e2e_enabled() {
        eprintln!("skipping: OSI_E2E_COF not set or cof not on PATH");
        return;
    }
    a_run_is_recorded_while_osi_stays_open("cof", SCRIPTED_CONFIG, false);
    a_run_is_recorded_while_osi_stays_open("cof", SCRIPTED_CONFIG, true);
}

#[test]
fn a_run_is_recorded_while_osi_stays_open_on_electricity() {
    if !e2e_electricity_enabled() {
        eprintln!("skipping: OSI_E2E_ELECTRICITY not set or electricity not on PATH");
        return;
    }
    a_run_is_recorded_while_osi_stays_open("electricity", ELECTRICITY_CONFIG, false);
    a_run_is_recorded_while_osi_stays_open("electricity", ELECTRICITY_CONFIG, true);
}

/// Somebody may look the next morning for a start that the engine refused before the first step.
/// The engine writes no state then (#1275), and osi records the run all the same: in the log, a
/// second time in the same folder, and with its screen still open.
fn a_refused_start_is_recorded_as_failed(engine: &str, config: &str) {
    let home = TestHome::new();
    let work = tempfile::tempdir().unwrap();
    let doc = write_doc(
        work.path(),
        "do.yml",
        "effects:\n  - {name: bad, type: tool}\n",
    );
    let config = write_doc(work.path(), "config.json", config);
    let run_dir = work.path().join("run");
    let args = [
        doc.as_os_str(),
        config.as_os_str(),
        "--engine".as_ref(),
        engine.as_ref(),
        "--out-dir".as_ref(),
        run_dir.as_os_str(),
    ];
    let document = std::fs::canonicalize(&doc).unwrap();
    let records =
        || history::read_records(&home.path().join("history"), &document.to_string_lossy());

    for count in 1..=2 {
        let child = osi_command(&home).args(args).arg("--log").spawn().unwrap();
        let (status, stdout) = wait_with_timeout_capturing_stdout(child, Duration::from_secs(30));
        assert_eq!(status.code(), Some(1), "{stdout}");
        let records = records();
        assert_eq!(records.len(), count, "{records:?}");
        let last = records.last().unwrap();
        assert_eq!(last.outcome, history::Outcome::Failed);
        assert_eq!(
            (last.effects_run, last.engine.as_deref()),
            (0, Some(engine))
        );
        let name = oscilloscope_core::names::run_name(&last.run_id);
        let summary = format!("■ run {name}  failed: Orchestration validation failed:");
        assert!(stdout.contains(&summary), "{summary}\n{stdout}");
    }

    let (mut master, slave_path) = open_pty();
    let captured = drain_continuously(master.try_clone().expect("dup the pty master"));
    let osi = AutoKill::new(spawn_osi_on_pty(&home, &slave_path, &args));
    let deadline = Instant::now() + Duration::from_secs(30);
    while records().len() < 3 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(records().len(), 3, "recorded with osi still open");
    let name = oscilloscope_core::names::run_name(&records()[2].run_id);
    wait_for_screen_text(&captured, &name, Duration::from_secs(30));
    send_bytes(&mut master, b"q");
    let status = wait_with_timeout(osi.into_inner(), Duration::from_secs(30));
    assert_eq!(status.code(), Some(1));
    assert_eq!(records().len(), 3, "quitting adds nothing");
}

#[test]
fn a_refused_start_is_recorded_as_failed_on_cof() {
    if !e2e_enabled() {
        eprintln!("skipping: OSI_E2E_COF not set or cof not on PATH");
        return;
    }
    a_refused_start_is_recorded_as_failed("cof", SCRIPTED_CONFIG);
}

#[test]
fn a_refused_start_is_recorded_as_failed_on_electricity() {
    if !e2e_electricity_enabled() {
        eprintln!("skipping: OSI_E2E_ELECTRICITY not set or electricity not on PATH");
        return;
    }
    a_refused_start_is_recorded_as_failed("electricity", ELECTRICITY_CONFIG);
}

/// The document has a prompt in a file of its own, which counts for its hash. Nobody has written
/// to either, so the finished screen doesn't say so.
fn a_refused_start_has_the_document_that_it_began_with(engine: &str, config: &str) {
    let home = TestHome::new();
    let work = tempfile::tempdir().unwrap();
    write_doc(work.path(), "ask.md", "Which?");
    let doc = write_doc(
        work.path(),
        "do.yml",
        "interface: {inputs: {who: {type: string, required: true}}}\n\
         effects:\n  - {name: ask, type: prompt, template: {file: ask.md}}\n",
    );
    let config = write_doc(work.path(), "config.json", config);
    let run_dir = work.path().join("run");
    let args = [
        doc.as_os_str(),
        config.as_os_str(),
        "--engine".as_ref(),
        engine.as_ref(),
        "--out-dir".as_ref(),
        run_dir.as_os_str(),
    ];
    let (mut master, slave_path) = open_pty();
    let captured = drain_continuously(master.try_clone().expect("dup the pty master"));
    let osi = AutoKill::new(spawn_osi_on_pty(&home, &slave_path, &args));
    wait_for_screen_text(&captured, "who", Duration::from_secs(30));
    // It looks at the document every two seconds.
    std::thread::sleep(Duration::from_millis(2500));
    let screen = wait_for_screen_text(&captured, "who", Duration::from_secs(30));
    assert!(!screen.contains("changed"), "{screen}");
    send_bytes(&mut master, b"q");
    wait_with_timeout(osi.into_inner(), Duration::from_secs(30));
}

#[test]
fn a_refused_start_has_the_document_that_it_began_with_on_cof() {
    if !e2e_enabled() {
        eprintln!("skipping: OSI_E2E_COF not set or cof not on PATH");
        return;
    }
    a_refused_start_has_the_document_that_it_began_with("cof", SCRIPTED_CONFIG);
}

#[test]
fn a_refused_start_has_the_document_that_it_began_with_on_electricity() {
    if !e2e_electricity_enabled() {
        eprintln!("skipping: OSI_E2E_ELECTRICITY not set or electricity not on PATH");
        return;
    }
    a_refused_start_has_the_document_that_it_began_with("electricity", ELECTRICITY_CONFIG);
}

/// A record's phases on a real engine: each says whether it did work,
/// which an `if` whose branch didn't run did not.
fn phases_say_whether_they_did_work(engine: &str) {
    let home = TestHome::new();
    let history_dir = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let phase = |name: &str, condition: &str| {
        format!(
            "  - name: {name}\n    type: if\n    if: {{mode: cel, expr: \"{condition}\"}}\n    then:\n      - name: work\n        type: tool\n        provider: json\n        params: {{mode: parse, input: \"1\"}}\n"
        )
    };
    let doc = write_doc(
        work.path(),
        "do.yml",
        &format!(
            "effects:\n  - name: check\n    type: tool\n    provider: json\n    params: {{mode: parse, input: \"1\"}}\n{}{}",
            phase("fix", "1 > 2"),
            phase("ship", "2 > 1"),
        ),
    );
    let config = write_doc(work.path(), "config.json", ELECTRICITY_CONFIG);
    let child = osi_command(&home)
        .arg("--engine")
        .arg(engine)
        .arg(&doc)
        .arg(&config)
        .arg("--out-dir")
        .arg(work.path().join("run"))
        .arg("--log")
        .env("OSI_HISTORY_DIR", history_dir.path())
        .current_dir(work.path())
        .spawn()
        .expect("spawn osi");
    let (status, stdout) = wait_with_timeout_capturing_stdout(child, Duration::from_secs(30));
    assert!(status.success(), "stdout:\n{stdout}");

    let document = std::fs::canonicalize(&doc)
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let records = history::read_records(history_dir.path(), &document);
    assert_eq!(records.len(), 1, "expected one record, got {records:?}");
    let did_work: Vec<(&str, bool)> = records[0]
        .phases
        .iter()
        .map(|(name, phase)| (name.as_str(), phase.did_work))
        .collect();
    assert_eq!(did_work, [("check", true), ("fix", false), ("ship", true)]);
}

#[test]
fn a_records_phases_say_whether_they_did_work() {
    if !e2e_enabled() {
        eprintln!("skipping: OSI_E2E_COF not set or cof not on PATH");
        return;
    }
    phases_say_whether_they_did_work("cof");
}

#[test]
fn a_records_phases_say_whether_they_did_work_on_electricity() {
    if !e2e_electricity_enabled() {
        eprintln!("skipping: OSI_E2E_ELECTRICITY not set or electricity not on PATH");
        return;
    }
    phases_say_whether_they_did_work("electricity");
}
