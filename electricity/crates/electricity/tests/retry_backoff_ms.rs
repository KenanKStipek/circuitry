//! `retries.backoff_ms`: `0` means no wait between attempts; only a
//! missing value gets the default of 1000 (#926). A retried prompt, tool
//! and `use` each fail their first attempt and pass their second, run
//! through `electricity::run_orchestration` on tokio's paused clock, so
//! the time the run advances is exactly the backoff it slept.

use electricity::run::RunRequest;
use electricity_vm::CancellationToken;
use indexmap::IndexMap;
use std::fs;
use std::path::PathBuf;
use std::time::Duration;

const REPLIES: &str = "\
prime.ask:
  - error: {kind: server_error}
  - text: hello
prime.check:
  - text: 'no'
  - text: 'yes'
prime.child:
  - text: 'no'
  - text: 'yes'
";

fn document(retries: &str) -> String {
    format!(
        "\
name: backoff
adapter: scripted
model: m
effects:
  - type: prompt
    name: ask
    template: hi
    retries: {retries}
  - type: tool
    name: check
    provider: json
    params: {{mode: parse, input: '{{\"a\": 1}}'}}
    retries: {retries}
    expect: {{mode: model, template: 'ok?'}}
  - type: use
    name: child
    inline: |
      effects:
        - type: tool
          name: t
          provider: json
          params: {{mode: parse, input: '1'}}
    retries: {retries}
    expect: {{mode: model, template: 'ok?'}}
"
    )
}

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "electricity-retry-backoff-ms-{name}-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// Runs the three retried effects under *retries*, returning how far
/// tokio's paused clock advanced over the run.
async fn run_with_retries(name: &str, retries: &str) -> Duration {
    let dir = temp_dir(name);
    let replies_path = dir.join("replies.yaml");
    fs::write(&replies_path, REPLIES).unwrap();
    let config_path = dir.join("config.json");
    let config = serde_json::json!({
        "runtime": {"adapters": {"scripted": {"replies_file": replies_path}}}
    });
    fs::write(&config_path, config.to_string()).unwrap();
    let doc_path = dir.join("orchestration.yml");
    fs::write(&doc_path, document(retries)).unwrap();

    let req = RunRequest {
        config_path: Some(config_path),
        orchestration_path: doc_path,
        text: None,
        inputs: IndexMap::new(),
        out_path: None,
        pretty: false,
        live_state_path: None,
        events_path: None,
        profile_path: None,
        allow_capabilities: Vec::new(),
        config_warnings: Vec::new(),
        adapter_override: None,
        model_override: None,
        label_override: None,
        armed: true,
        state_path: None,
        resume: false,
        resume_default_out: None,
        force: false,
        steps: Default::default(),
        limits: Default::default(),
        answers: None,
        no_ask: true,
        arguments: None,
        goes_on_with: None,
    };
    let token = CancellationToken::new();
    let started = tokio::time::Instant::now();
    let result = electricity::run_orchestration(&req, &token).await;
    let elapsed = started.elapsed();
    fs::remove_dir_all(&dir).unwrap();

    assert!(result.ok, "{:?}", result.error);
    let state = electricity::out::render_state(&result.state.unwrap(), false).unwrap();
    let state: serde_json::Value = serde_json::from_str(&state).unwrap();
    for effect in ["ask", "check", "child"] {
        assert_eq!(
            state["prime"][effect]["meta"]["retries_used"], 1,
            "{effect} retried once"
        );
    }
    elapsed
}

#[tokio::test(start_paused = true)]
async fn backoff_ms_zero_retries_without_waiting() {
    let elapsed = run_with_retries("zero", "{max_attempts: 2, backoff_ms: 0}").await;
    assert_eq!(elapsed, Duration::ZERO);
}

/// The first retry's wait is drawn from `0..=backoff_ms`; three draws
/// from `0..=1000` are all zero about once in a billion runs.
#[tokio::test(start_paused = true)]
async fn a_missing_backoff_ms_waits_up_to_the_1000_ms_default() {
    let elapsed = run_with_retries("missing", "{max_attempts: 2}").await;
    assert!(elapsed > Duration::ZERO, "{elapsed:?}");
    assert!(elapsed <= Duration::from_millis(3000), "{elapsed:?}");
}
