//! `electricity::run_orchestration`'s own run wiring (issue #431's
//! run-wiring steps 1-19), exercised directly against real temporary
//! documents -- most cases here fail before execution ever starts
//! (config, load, allowlist, effective-settings, pre/post-state-check,
//! refusal errors -- none of which need a real VM at all); a few now
//! exercise [`electricity_vm::execute_root`]'s own real interpreter
//! end to end.

use electricity::run::{RunRequest, Signal};
use electricity_vm::CancellationToken;
use indexmap::IndexMap;
use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "electricity-run-wiring-test-{name}-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn write(dir: &Path, name: &str, contents: &str) -> PathBuf {
    let path = dir.join(name);
    fs::write(&path, contents).unwrap();
    path
}

fn request(config_path: PathBuf, orchestration_path: PathBuf) -> RunRequest {
    RunRequest {
        config_path: Some(config_path),
        orchestration_path,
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
    }
}

async fn run(req: &RunRequest) -> electricity::RunResult {
    let token = CancellationToken::new();
    electricity::run_orchestration(req, &token).await
}

#[tokio::test]
async fn a_missing_config_file_writes_no_state_at_all() {
    let dir = temp_dir("missing-config");
    let doc = write(&dir, "doc.yml", "effects: []\n");
    let req = request(dir.join("does-not-exist.json"), doc);

    let result = run(&req).await;

    assert!(!result.ok);
    assert!(result.state.is_none());
    assert!(result.error.unwrap().starts_with("Config file not found:"));
    assert!(result.signal.is_none());
}

#[tokio::test]
async fn a_structural_check_failure_still_seeds_input_from_e_values() {
    // `-e` values reach `state["input"]`
    // at the seed step (run-wiring step 4), *before* the document is
    // even loaded -- so a structural failure (step 14, long after)
    // still carries them, exactly as `cof run`'s own `_load_state`
    // does.
    let dir = temp_dir("structural-failure-with-e");
    let config = write(&dir, "config.json", "{}");
    let doc = write(&dir, "doc.yml", "{}\n");
    let mut req = request(config, doc);
    req.inputs.insert("name".to_string(), "World".to_string());
    req.inputs.insert("count".to_string(), "5".to_string());

    let result = run(&req).await;

    assert!(!result.ok);
    let state = result
        .state
        .expect("a structural failure still writes state");
    let input = state
        .as_dict()
        .unwrap()
        .get(&electricity_value::Value::Str("input".to_string()))
        .unwrap()
        .as_dict()
        .unwrap();
    assert_eq!(
        input.get(&electricity_value::Value::Str("name".to_string())),
        Some(&electricity_value::Value::Str("World".to_string()))
    );
    assert_eq!(
        input.get(&electricity_value::Value::Str("count".to_string())),
        Some(&electricity_value::Value::Int(5.into()))
    );
}

#[tokio::test]
async fn a_missing_required_input_keeps_an_earlier_input_keys_own_default() {
    // A failure *inside*
    // `check_interface_inputs` itself still mirrors Python's own
    // in-place mutation of `state["input"]` as far as it got.
    let dir = temp_dir("partial-interface-failure");
    let config = write(&dir, "config.json", "{}");
    let doc = write(
        &dir,
        "doc.yml",
        "interface:\n  inputs:\n    a:\n      type: integer\n      default: 3\n    b:\n      type: string\n      required: true\neffects: []\n",
    );
    let req = request(config, doc);

    let result = run(&req).await;

    assert!(!result.ok);
    assert_eq!(
        result.error.as_deref(),
        Some("missing required input 'b' declared in orchestration interface.")
    );
    let state = result.state.expect("a step-10 failure still writes state");
    let input = state
        .as_dict()
        .unwrap()
        .get(&electricity_value::Value::Str("input".to_string()))
        .unwrap()
        .as_dict()
        .unwrap();
    assert_eq!(
        input.get(&electricity_value::Value::Str("a".to_string())),
        Some(&electricity_value::Value::Int(3.into()))
    );
    assert!(!input.contains_key(&electricity_value::Value::Str("b".to_string())));
}

#[tokio::test]
async fn a_structural_check_failure_still_writes_out_state() {
    let dir = temp_dir("structural-failure");
    let config = write(&dir, "config.json", "{}");
    // No `effects:`/`steps:` key at all -- a schema validation failure,
    // the same shape `check_for_run` always reports.
    let doc = write(&dir, "doc.yml", "{}\n");
    let req = request(config, doc);

    let result = run(&req).await;

    assert!(!result.ok);
    let state = result
        .state
        .expect("a structural failure still writes state");
    let error = result.error.expect("a structural failure reports an error");
    assert!(error.starts_with("Orchestration validation failed:"));

    let dict = state.as_dict().unwrap();
    // A structural failure happens in `post_state_checks` (run-wiring
    // step 14), *after* `_run_id`/`_timestamp`/`runtime.last_run`/
    // `effective_settings`/`plugins` are already written (steps
    // 11-13) -- so the full top-level key order is already present,
    // matching the golden run corpus's own `json_parse_failure` case
    // (`input, runtime, _run_id, _timestamp` -- no `prime`, since
    // `execute_root` is never reached).
    assert_eq!(
        dict.keys().map(|k| k.as_str().unwrap()).collect::<Vec<_>>(),
        vec!["input", "runtime", "_run_id", "_timestamp"]
    );
    let runtime = dict
        .get(&electricity_value::Value::Str("runtime".to_string()))
        .unwrap()
        .as_dict()
        .unwrap();
    let last_run = runtime
        .get(&electricity_value::Value::Str("last_run".to_string()))
        .unwrap()
        .as_dict()
        .unwrap();
    // The full shape: `document_hash` is computed independently of
    // compilation (this module's own `run_orchestration` doc comment),
    // so even this structural failure gets every `last_run` key steps
    // 11-13 always write, not a sparse `setdefault`-only shape.
    assert_eq!(
        last_run
            .keys()
            .map(|k| k.as_str().unwrap())
            .collect::<Vec<_>>(),
        vec![
            "run_id",
            "orchestration_path",
            "document_hash",
            "dry_run",
            "validate_only",
            "verbose",
            "started_at",
            "completed_at",
            "totals",
        ]
    );
    let plugins = runtime
        .get(&electricity_value::Value::Str("plugins".to_string()))
        .unwrap()
        .as_dict()
        .unwrap();
    assert_eq!(
        plugins
            .keys()
            .map(|k| k.as_str().unwrap())
            .collect::<Vec<_>>(),
        vec!["contract_version", "configured", "loaded", "events"]
    );
}

#[tokio::test]
async fn a_bad_e_value_against_a_required_input_is_an_ordinary_failure_with_state() {
    let dir = temp_dir("missing-required-input");
    let config = write(&dir, "config.json", "{}");
    let doc = write(
        &dir,
        "doc.yml",
        "interface:\n  inputs:\n    name:\n      type: string\n      required: true\neffects: []\n",
    );
    let req = request(config, doc);

    let result = run(&req).await;

    assert!(!result.ok);
    assert!(
        result
            .error
            .unwrap()
            .contains("missing required input 'name'")
    );
    assert!(result.state.is_some());
}

#[tokio::test]
async fn an_unsupported_effect_is_refused_with_no_state_written() {
    let dir = temp_dir("refusal");
    let config = write(&dir, "config.json", "{}");
    // An `mcp` tool provider (an M2 plugin, #448) is still refused --
    // `validate_yaml` (issue #521) is runnable now, so this
    // test was swapped to a provider that stays refused until the M2
    // plugin bridge.
    let doc = write(
        &dir,
        "doc.yml",
        "effects:\n  - name: ask\n    type: tool\n    provider: mcp\n    params: {server: own, tool: ask}\n",
    );
    let req = request(config, doc);

    let result = run(&req).await;

    assert!(!result.ok);
    assert!(
        result.state.is_none(),
        "a refusal must write no state at all"
    );
    let error = result.error.unwrap();
    assert!(error.contains(electricity_bytecode::PREVIEW_MARKER));
    assert!(error.contains("prime.ask"));
}

/// Issue #522 (M1-L2b): `RefusalReason::DecompositionEnabled` no
/// longer fires at all -- `Supported::current().decomposition` is
/// `true` now, so a config enabling decomposition runs rather than
/// refusing. This is the same config issue #516's own
/// `decomposition_enabled_is_refused_with_no_state_written` test used
/// to refuse; the refusal itself is still exercised directly against
/// `Supported::m0`/a hand-built `Supported` in
/// `electricity-bytecode::refusal`'s own unit tests.
#[tokio::test]
async fn decomposition_enabled_runs() {
    let dir = temp_dir("decomposition-enabled");
    let config = write(
        &dir,
        "config.json",
        r#"{"runtime": {"complexity": {"scoring": {"enabled": true}, "decomposition": {"enabled": true}}}}"#,
    );
    let doc = write(&dir, "doc.yml", "effects: []\n");
    let req = request(config, doc);

    let result = run(&req).await;

    assert!(result.ok, "expected success, got: {:?}", result.error);
}

/// The narrowing's other half: a config that only turns on
/// scoring/routing (never decomposition) must run, not refuse --
/// issue #516 wires those two into `prompt` here.
#[tokio::test]
async fn scoring_and_routing_enabled_without_decomposition_runs() {
    let dir = temp_dir("scoring-routing-no-decomposition");
    let config = write(
        &dir,
        "config.json",
        r#"{"runtime": {"complexity": {"scoring": {"enabled": true}, "routing": {"enabled": true, "bands": [{"model": "m"}]}}}}"#,
    );
    let doc = write(&dir, "doc.yml", "effects: []\n");
    let req = request(config, doc);

    let result = run(&req).await;

    assert!(result.ok, "expected success, got: {:?}", result.error);
}

/// A document naming its own top-level `adapter:` is refused the same
/// way, before the VM would otherwise run it fine (`json`/`dynamic`
/// only) -- preflight would fail this one with the config's
/// own missing-adapter text instead; this build has no builder for
/// `litellm` at all, so it refuses up front and permanently, before
/// preflight is ever reached.
#[tokio::test]
async fn a_document_level_adapter_is_refused_with_no_state_written() {
    let dir = temp_dir("document-adapter-refusal");
    let config = write(&dir, "config.json", "{}");
    // `litellm` (a Python-SDK-only adapter, out of scope for issue
    // #503) stays the unbuildable example here -- `openai`
    // became a real, buildable adapter in that same change.
    let doc = write(
        &dir,
        "doc.yml",
        "adapter: litellm\neffects:\n  - name: parse\n    type: tool\n    provider: json\n    params: {mode: parse, input: '{\"a\": 1}'}\n",
    );
    let req = request(config, doc);

    let result = run(&req).await;

    assert!(!result.ok);
    assert!(
        result.state.is_none(),
        "a refusal must write no state at all"
    );
    let error = result.error.unwrap();
    assert!(error.contains(electricity_bytecode::PREVIEW_MARKER));
    assert!(error.contains("litellm"));
    assert!(error.contains("refused permanently"), "{error}");
    assert!(!error.contains("later milestone"), "{error}");
}

/// Issue #513's own Interfaces §8: a document whose only call reaching
/// the run's own default adapter is a model-mode `if` must still build
/// the *real* adapter (`has_prompt_effects`'s own `Condition::Model`
/// arm, `needs_real_adapter`) rather than the `_noop`
/// placeholder a document with no prompt effects at all gets --
/// `_noop` is never preflight-checked, so a real adapter name that
/// fails preflight (here, `scripted` with no replies file configured)
/// is the proof this document's own model `if` was recognized: a
/// regression that stopped treating a model condition as needing a
/// real adapter would make this run succeed trivially against
/// `_noop` instead of failing preflight against `scripted`.
#[tokio::test]
async fn a_document_whose_only_model_call_is_an_if_builds_the_real_default_adapter() {
    let dir = temp_dir("model-if-default-adapter");
    let config = write(&dir, "config.json", "{}");
    let doc = write(
        &dir,
        "doc.yml",
        "adapter: scripted\nmodel: test\neffects:\n  - name: gate\n    type: if\n    if:\n      mode: model\n      template: \"ok?\"\n    then: []\n",
    );
    let req = request(config, doc);

    let result = run(&req).await;

    assert!(!result.ok, "expected a preflight failure, got: {result:?}");
    let error = result.error.clone().unwrap();
    assert!(
        error.contains("adapter:scripted") && error.contains("scripted-replies.yaml"),
        "expected a real scripted-adapter preflight failure, got: {result:?}"
    );
}

#[tokio::test]
async fn a_config_default_model_is_recorded_as_its_own_source() {
    let dir = temp_dir("config-model");
    let config = write(&dir, "config.json", r#"{"default_model": "custom-model"}"#);
    // Deliberately structurally invalid (no effects at all) so this
    // test only needs to look at the pre-check failure's own partial
    // state, not wait on a VM that doesn't exist yet -- the config
    // merge already ran (step 6) by the time this fails.
    let doc = write(&dir, "doc.yml", "{}\n");
    let req = request(config, doc);

    let result = run(&req).await;
    assert!(!result.ok);
    assert!(!result.error.unwrap().starts_with("Config file"));
    // `runtime.effective_settings`/`sources` are written at step 13,
    // strictly *before* the structural check this document fails at
    // (step 14) -- so this structural failure's own state already
    // carries the config file's `default_model`, not just proves the
    // file parsed -- this test's own former
    // comment, claiming the opposite order, was stale.
    let state = result
        .state
        .expect("a pre-step-14 failure still writes state");
    let dict = state.as_dict().unwrap();
    let runtime = dict
        .get(&electricity_value::Value::Str("runtime".to_string()))
        .unwrap()
        .as_dict()
        .unwrap();
    let effective_settings = runtime
        .get(&electricity_value::Value::Str(
            "effective_settings".to_string(),
        ))
        .unwrap()
        .as_dict()
        .unwrap();
    assert_eq!(
        effective_settings.get(&electricity_value::Value::Str("model".to_string())),
        Some(&electricity_value::Value::Str("custom-model".to_string()))
    );
    let sources = effective_settings
        .get(&electricity_value::Value::Str("sources".to_string()))
        .unwrap()
        .as_dict()
        .unwrap();
    assert_eq!(
        sources.get(&electricity_value::Value::Str("model".to_string())),
        Some(&electricity_value::Value::Str("config".to_string()))
    );
}

#[tokio::test]
async fn an_unknown_tool_provider_is_refused_before_a_structural_error_elsewhere_would_fire() {
    let dir = temp_dir("unknown-provider");
    let config = write(&dir, "config.json", "{}");
    // `mcp` is a Circuitry plugin that electricity doesn't build.
    let doc = write(
        &dir,
        "doc.yml",
        "effects:\n  - name: broken\n    type: tool\n    provider: mcp\n    params: {server: own, tool: ask}\n",
    );
    let req = request(config, doc);

    let result = run(&req).await;
    assert!(!result.ok);
    assert!(result.state.is_none());
    assert!(result.error.unwrap().contains("mcp"));
}

/// A document that turns a (valid) `runtime.
/// persistence` block on is refused with the preview marker right
/// after that block's own validation, no state written -- a malformed
/// one still fails the ordinary way (`validate_persistence`'s own job,
/// inside `pre_state_checks`, run first).
#[tokio::test]
async fn a_configured_persistence_backend_is_refused_with_no_state_written() {
    let dir = temp_dir("persistence-refusal");
    let config = write(&dir, "config.json", "{}");
    let doc = write(
        &dir,
        "doc.yml",
        "runtime:\n  persistence:\n    enabled: true\n    backend: sqlite\n    db_path: a.db\neffects: []\n",
    );
    let req = request(config, doc);

    let result = run(&req).await;
    assert!(!result.ok);
    assert!(result.state.is_none());
    let error = result.error.unwrap();
    assert!(error.contains(electricity_bytecode::PREVIEW_MARKER));
    assert!(error.contains("runtime.persistence"));
}

/// `enabled: 1` (or any other Python-truthy
/// non-`true` value) must refuse exactly like `enabled: true` -- a
/// literal-`true`-only check would let this run and silently ignore
/// the persistence block, where `cof run` would write snapshots.
#[tokio::test]
async fn a_persistence_block_enabled_with_a_truthy_non_boolean_is_still_refused() {
    let dir = temp_dir("persistence-truthy-enabled");
    let config = write(&dir, "config.json", "{}");
    let doc = write(
        &dir,
        "doc.yml",
        "runtime:\n  persistence:\n    enabled: 1\n    backend: jsonl-file\n    path: runs.jsonl\neffects: []\n",
    );
    let req = request(config, doc);

    let result = run(&req).await;
    assert!(!result.ok);
    assert!(result.state.is_none());
    let error = result.error.unwrap();
    assert!(error.contains(electricity_bytecode::PREVIEW_MARKER));
    assert!(error.contains("runtime.persistence"));
}

/// A malformed persistence block still fails the ordinary way (the
/// validation itself, not the refusal) -- `pre_state_checks` catches
/// it before the refusal check runs.
#[tokio::test]
async fn a_malformed_persistence_backend_fails_validation_not_the_refusal() {
    let dir = temp_dir("persistence-malformed");
    let config = write(&dir, "config.json", "{}");
    let doc = write(
        &dir,
        "doc.yml",
        "runtime:\n  persistence:\n    enabled: true\n    backend: sqlite\neffects: []\n",
    );
    let req = request(config, doc);

    let result = run(&req).await;
    assert!(!result.ok);
    let error = result.error.unwrap();
    assert!(!error.contains(electricity_bytecode::PREVIEW_MARKER));
    assert!(error.contains("requires runtime.persistence.db_path"));
    // A validation failure (unlike the refusal) still writes state --
    // it's an ordinary pre_state_checks error.
    assert!(result.state.is_some());
}

/// A document that declares a runtime plugin by name is refused the
/// same way, naming it in the refusal text.
#[tokio::test]
async fn a_declared_runtime_plugin_is_refused_with_no_state_written() {
    let dir = temp_dir("plugins-refusal");
    let config = write(&dir, "config.json", "{}");
    let doc = write(&dir, "doc.yml", "plugins: [my-plugin]\neffects: []\n");
    let req = request(config, doc);

    let result = run(&req).await;
    assert!(!result.ok);
    assert!(result.state.is_none());
    let error = result.error.unwrap();
    assert!(error.contains(electricity_bytecode::PREVIEW_MARKER));
    assert!(error.contains("my-plugin"));
}

/// So is one with `runtime.record_to`, and the sentence names the kinds. An empty list records
/// nothing, here as in `cof`.
#[tokio::test]
async fn what_writes_a_run_down_is_refused_by_its_kinds() {
    let dir = temp_dir("record-to-refusal");
    let config = write(
        &dir,
        "config.json",
        r#"{"runtime": {"record_to": ["jsonl"]}}"#,
    );
    let own =
        "[sqlite, {kind: postgres, url: 'postgresql://u:hunter2@db/a'}, {module: 'my.recorder:R'}]";
    for (settings, kinds) in [
        ("", "runtime.record_to (jsonl) is not supported"),
        (
            own,
            "runtime.record_to (sqlite, postgres, my.recorder:R) is not supported",
        ),
        (
            "['postgresql://u:hunter3@db/a', {kind: 'u:hunter3@db'}, 'Server=db;PWD=hunter3', jsonl, \
             {module: 'nats://hunter3@h'}, hunter3a1b2c3d4e5f6, {module: my.RecorderForPostgres16}]",
            "runtime.record_to (?, ?, ?, jsonl, ?, ?, my.RecorderForPostgres16) is not supported",
        ),
        ("jsonl", "runtime.record_to is not supported"),
    ] {
        let runtime = if settings.is_empty() {
            String::new()
        } else {
            format!("runtime: {{record_to: {settings}}}\n")
        };
        let doc = write(&dir, "doc.yml", &format!("{runtime}effects: []\n"));
        let result = run(&request(config.clone(), doc)).await;
        assert!(!result.ok);
        assert!(result.state.is_none());
        let error = result.error.unwrap();
        assert!(error.contains(electricity_bytecode::PREVIEW_MARKER));
        assert!(error.contains(kinds), "{error}");
        assert!(error.contains("use `cof run` instead"));
        assert!(!error.contains("hunter3"), "{error}");
        assert!(!error.contains("hunter2"));
    }
    let doc = write(&dir, "doc.yml", "runtime: {record_to: []}\neffects: []\n");
    let result = run(&request(config, doc)).await;
    assert!(result.ok, "{:?}", result.error);
}

/// The real interpreter has landed: a document that passes every
/// check now really runs, through `execute_root`'s own real interpreter -- this
/// exercises the full `--events`/`--live-state`/`--out` pipeline
/// around a genuine success (run_start, the success's own run_end, the
/// final live-state write equalling `--out`).
#[tokio::test]
async fn a_document_that_passes_every_check_still_writes_full_observability_today() {
    let dir = temp_dir("full-pipeline");
    let config = write(&dir, "config.json", "{}");
    let doc = write(&dir, "doc.yml", "effects: []\n");
    // `run_orchestration` never writes `--out` itself -- that's
    // `electricity-cli`'s own job, from `RunResult::state` -- so this
    // compares `--live-state`'s own final write against the exact
    // bytes `electricity::out::render_state` would produce for that
    // same state, rather than a real `--out` file.
    let events_path = dir.join("events.jsonl");
    let live_state_path = dir.join("live-state.json");
    let req = RunRequest {
        config_path: Some(config),
        orchestration_path: doc,
        text: None,
        inputs: IndexMap::new(),
        out_path: None,
        pretty: false,
        live_state_path: Some(live_state_path.clone()),
        events_path: Some(events_path.clone()),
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

    let result = run(&req).await;
    assert!(result.ok, "{:?}", result.error);
    assert!(result.signal.is_none());

    let expected_out_text =
        electricity::out::render_state(result.state.as_ref().unwrap(), false).unwrap();
    let live_state_text = fs::read_to_string(&live_state_path).unwrap();
    assert_eq!(expected_out_text, live_state_text);

    let events_text = fs::read_to_string(&events_path).unwrap();
    let lines: Vec<&str> = events_text.lines().collect();
    assert!(lines.first().unwrap().contains("\"run_start\""));
    assert!(lines.last().unwrap().contains("\"run_end\""));
}

/// `run_start.config` names only the config file's own file name, the
/// same form `orchestration` already uses -- never the directory a
/// `--config` naming a path under a subdirectory also carries, since
/// that would differ between two runs of the exact same config file
/// from two different cwds (issue #697).
#[tokio::test]
async fn run_start_names_only_the_config_files_own_file_name() {
    let dir = temp_dir("config-subdirectory");
    let config_dir = dir.join("some").join("dir");
    fs::create_dir_all(&config_dir).unwrap();
    let config = write(&config_dir, "config.json", "{}");
    let doc = write(&dir, "doc.yml", "effects: []\n");
    let events_path = dir.join("events.jsonl");
    let req = RunRequest {
        config_path: Some(config),
        orchestration_path: doc,
        text: None,
        inputs: IndexMap::new(),
        out_path: None,
        pretty: false,
        live_state_path: None,
        events_path: Some(events_path.clone()),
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

    let result = run(&req).await;
    assert!(result.ok, "{:?}", result.error);

    let events_text = fs::read_to_string(&events_path).unwrap();
    let run_start: serde_json::Value =
        serde_json::from_str(events_text.lines().next().unwrap()).unwrap();
    assert_eq!(run_start["config"], serde_json::json!("config.json"));
}

/// A signal before the first step: nothing of the document has run, and the
/// events, which a document's first step begins, are never opened (#1153). As in
/// cof, no effect is counted either.
#[tokio::test]
async fn a_token_cancelled_before_the_run_is_an_interrupted_run_without_events() {
    let dir = temp_dir("pre-cancelled");
    let config = write(&dir, "config.json", "{}");
    let doc = write(
        &dir,
        "doc.yml",
        "effects:\n  - name: a\n    type: tool\n    provider: json\n    params: {mode: stringify, input: {}}\n",
    );
    let events_path = dir.join("events.jsonl");
    let req = RunRequest {
        config_path: Some(config),
        orchestration_path: doc,
        text: None,
        inputs: IndexMap::new(),
        out_path: None,
        pretty: false,
        live_state_path: None,
        events_path: Some(events_path.clone()),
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
    assert!(token.request(2)); // SIGINT -- stable POSIX number, no libc dep needed here
    let result = electricity::run_orchestration(&req, &token).await;

    assert!(!result.ok);
    assert_eq!(result.signal, Some(Signal::Sigint));
    assert_eq!(
        result.error.as_deref(),
        Some(Signal::Sigint.interrupt_text())
    );

    assert!(!events_path.exists());

    use electricity_value::Value;
    let dict = result.state.unwrap();
    let dict = dict.as_dict().unwrap();
    let runtime = dict
        .get(&Value::Str("runtime".to_string()))
        .unwrap()
        .as_dict()
        .unwrap();
    let last_run = runtime
        .get(&Value::Str("last_run".to_string()))
        .unwrap()
        .as_dict()
        .unwrap();
    let totals = last_run
        .get(&Value::Str("totals".to_string()))
        .unwrap()
        .as_dict()
        .unwrap();
    assert_eq!(
        totals.get(&Value::Str("effects_run".to_string())),
        Some(&Value::from(0i64))
    );
}

#[tokio::test]
async fn signal_is_none_for_an_uncancelled_failure() {
    let dir = temp_dir("no-signal");
    let config = write(&dir, "config.json", "{}");
    let doc = write(&dir, "doc.yml", "{}\n");
    let req = request(config, doc);

    let result = run(&req).await;
    assert_eq!(result.signal, None);
}

/// A signal already pending when a pre-
/// execution check fails (here, the same structural check [`signal_
/// is_none_for_an_uncancelled_failure`] uses) is reported as an
/// interrupted run -- the check's own real error text and exit 1, not
/// the interrupt text and the signal's own exit code -- matching
/// `cli/interrupts.py`'s own handler, which raises `KeyboardInterrupt`
/// in the main thread the instant a signal arrives, at whatever Python
/// bytecode boundary that happens to be, including mid-check; `run()`'s
/// own broad `except (Exception, KeyboardInterrupt)` never distinguishes
/// where that boundary fell.
#[tokio::test]
async fn a_signal_pending_when_a_pre_execution_check_fails_is_reported_as_interrupted() {
    let dir = temp_dir("signal-during-check");
    let config = write(&dir, "config.json", "{}");
    let doc = write(&dir, "doc.yml", "{}\n");
    let req = request(config, doc);

    let token = CancellationToken::new();
    assert!(token.request(2)); // SIGINT -- stable POSIX number
    let result = electricity::run_orchestration(&req, &token).await;

    assert!(!result.ok);
    assert_eq!(result.signal, Some(Signal::Sigint));
    assert_eq!(result.error.as_deref(), Some("Interrupted (Ctrl-C/SIGINT)"));
    assert!(result.state.is_some());
}

#[test]
fn signal_exit_codes_match_the_posix_convention() {
    assert_eq!(Signal::Sigint.exit_code(), 130);
    assert_eq!(Signal::Sigterm.exit_code(), 143);
    assert_eq!(Signal::Sighup.exit_code(), 129);
}

/// Without `--live-state`, `run_orchestration`
/// never needs a timer driver at all -- built on a bare `rt` Tokio
/// runtime (no `enable_time`/`enable_all`), the select-against-a-sleep-
/// tick loop this test's own document would otherwise panic inside
/// (`tokio::time::sleep` requires one) must never even be reached.
#[test]
fn a_run_with_no_live_state_never_touches_tokios_timer_driver() {
    let dir = temp_dir("no-live-state-no-timer");
    let config = write(&dir, "config.json", "{}");
    let doc = write(
        &dir,
        "doc.yml",
        "effects:\n  - name: a\n    type: tool\n    provider: json\n    params: {mode: stringify, input: {}}\n",
    );
    let req = RunRequest {
        config_path: Some(config),
        orchestration_path: doc,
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
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("a bare rt runtime with no timer driver");
    let result = runtime.block_on(async {
        let token = CancellationToken::new();
        electricity::run_orchestration(&req, &token).await
    });
    assert!(result.ok, "{:?}", result.error);
}

/// #1130: an embedder's own text, which is in no file at all, stands for a
/// document that isn't there. What it uses gets the files beside that path.
#[tokio::test]
async fn a_text_runs_as_the_document_that_it_stands_for() {
    let dir = temp_dir("text-as");
    let config = write(&dir, "config.json", "{}");
    write(
        &dir,
        "part.yml",
        "effects: [{type: yield, name: p, template: a part}]\n",
    );
    write(&dir, "voice.md", "the voice\n");
    let mut req = request(config, dir.join("issue.yml"));
    req.text = Some(electricity::DocumentText {
        bytes: b"prompts: {voice: {file: voice.md}}\neffects:\n\
                 - {type: yield, name: said, template: '{{> voice}}'}\n\
                 - {type: use, name: part, path: part.yml}\n"
            .to_vec(),
        read_from: PathBuf::from("an editor.yml"),
    });

    let result = run(&req).await;

    assert!(result.ok, "{:?}", result.error);
    let state = result.state.unwrap();
    let said = as_dict(dict_get(
        as_dict(dict_get(as_dict(&state), "prime")),
        "said",
    ));
    assert_eq!(dict_get(said, "value").as_str(), Some("the voice"));
    let last_run = as_dict(dict_get(
        as_dict(dict_get(as_dict(&state), "runtime")),
        "last_run",
    ));
    let issue = dir.join("issue.yml");
    assert_eq!(
        dict_get(last_run, "orchestration_path").as_str(),
        issue.to_str()
    );
    assert_eq!(
        dict_get(last_run, "text_path").as_str(),
        Some("an editor.yml")
    );
    assert!(!issue.exists());
}

fn dict_get<'a>(
    dict: &'a indexmap::IndexMap<electricity_value::Value, electricity_value::Value>,
    key: &str,
) -> &'a electricity_value::Value {
    dict.get(&electricity_value::Value::Str(key.to_string()))
        .unwrap_or_else(|| panic!("missing key {key}"))
}

fn as_dict(
    value: &electricity_value::Value,
) -> &indexmap::IndexMap<electricity_value::Value, electricity_value::Value> {
    value.as_dict().expect("expected a dict")
}

/// Issue #518: a profile that disables every prompt in the
/// document makes the run adapter-free through the existing
/// `has_prompt_effects` -- no `adapter:`/`default_adapter` anywhere,
/// and the overlay must have applied *before* that check for this to
/// succeed at all (the Hazards section's own ordering warning).
#[tokio::test]
async fn a_profile_disabling_every_prompt_runs_with_the_noop_adapter() {
    let dir = temp_dir("profile-disables-every-prompt");
    let config = write(&dir, "config.json", "{}");
    let doc = write(
        &dir,
        "doc.yml",
        "effects:\n  - type: prompt\n    name: p\n    template: hi\n",
    );
    let profile = write(&dir, "p.yml", "effects:\n  p:\n    enabled: false\n");
    let mut req = request(config, doc);
    req.profile_path = Some(profile);

    let result = run(&req).await;

    assert!(result.ok, "expected success, got: {:?}", result.error);
    let state = as_dict(result.state.as_ref().unwrap());
    let prime = as_dict(dict_get(state, "prime"));
    let meta = as_dict(dict_get(prime, "meta"));
    assert_eq!(
        dict_get(meta, "adapter"),
        &electricity_value::Value::Str("_noop".to_string())
    );
}

/// Issue #518, Scope §2: a profile `provider:`
/// naming a known-but-unbuildable adapter on an *enabled* prompt is
/// refused before the run, with no state written -- `litellm` stays
/// permanently unbuildable (#515), so this case can't regress as the
/// buildable-adapter set grows.
#[tokio::test]
async fn a_profile_provider_naming_an_unbuildable_adapter_on_an_enabled_prompt_is_refused() {
    let dir = temp_dir("profile-provider-unbuildable-enabled");
    let config = write(&dir, "config.json", "{}");
    let doc = write(
        &dir,
        "doc.yml",
        "effects:\n  - type: prompt\n    name: p\n    template: hi\n",
    );
    let profile = write(&dir, "p.yml", "effects:\n  p:\n    provider: litellm\n");
    let mut req = request(config, doc);
    req.profile_path = Some(profile);

    let result = run(&req).await;

    assert!(!result.ok);
    assert!(
        result.state.is_none(),
        "a refusal must write no state at all"
    );
    let error = result.error.unwrap();
    assert!(error.contains(electricity_bytecode::PREVIEW_MARKER));
    assert!(error.contains("litellm"));
}

/// The same profile, but on a *disabled* prompt -- never dispatched,
/// so the override's own provider is never even looked at (Scope §2:
/// "and only on an enabled prompt").
#[tokio::test]
async fn the_same_unbuildable_provider_on_a_disabled_prompt_runs() {
    let dir = temp_dir("profile-provider-unbuildable-disabled");
    let config = write(&dir, "config.json", "{}");
    let doc = write(
        &dir,
        "doc.yml",
        "effects:\n  - type: prompt\n    name: p\n    template: hi\n",
    );
    let profile = write(
        &dir,
        "p.yml",
        "effects:\n  p:\n    provider: litellm\n    enabled: false\n",
    );
    let mut req = request(config, doc);
    req.profile_path = Some(profile);

    let result = run(&req).await;

    assert!(result.ok, "expected success, got: {:?}", result.error);
}

/// Scope §2's second sentence: a profile that swaps
/// a *tool*'s provider to one this build doesn't support is refused by
/// the ordinary refusal walker (`UnsupportedToolProvider`), not by the
/// new unbuildable-adapter check above -- that one only ever looks at
/// a prompt's own provider.
#[tokio::test]
async fn a_profile_swapping_a_tools_provider_to_an_unsupported_one_is_refused_by_the_walker() {
    let dir = temp_dir("profile-tool-provider-unsupported");
    let config = write(&dir, "config.json", "{}");
    let doc = write(
        &dir,
        "doc.yml",
        "effects:\n  - type: tool\n    name: t\n    provider: json\n    params: {}\n",
    );
    let profile = write(&dir, "p.yml", "effects:\n  t:\n    provider: mcp\n");
    let mut req = request(config, doc);
    req.profile_path = Some(profile);

    let result = run(&req).await;

    assert!(!result.ok);
    assert!(
        result.state.is_none(),
        "a refusal must write no state at all"
    );
    let error = result.error.unwrap();
    assert!(error.contains("mcp"));
}

/// A *disabled* tool naming
/// a plugin Circuitry knows but this build can't build is still
/// refused with the preview marker, no state written -- the refusal
/// walker skips a disabled subtree entirely (issue #518 Scope §4), so
/// this has to come from a check that reads the raw document instead.
/// Before that check existed, this case reached preflight's own
/// "Unknown plugin" failure, a hard failure with `--out` written.
#[tokio::test]
async fn a_disabled_tool_naming_an_unbuildable_plugin_is_refused_with_the_marker() {
    let dir = temp_dir("disabled-tool-unbuildable-plugin");
    let config = write(&dir, "config.json", "{}");
    let doc = write(
        &dir,
        "doc.yml",
        "effects:\n  - type: tool\n    name: t\n    provider: comfyui\n    params: {}\n",
    );
    let profile = write(&dir, "p.yml", "effects:\n  t:\n    enabled: false\n");
    let mut req = request(config, doc);
    req.profile_path = Some(profile);

    let result = run(&req).await;

    assert!(!result.ok);
    assert!(
        result.state.is_none(),
        "a refusal must write no state at all"
    );
    let error = result.error.unwrap();
    assert!(error.contains(electricity_bytecode::PREVIEW_MARKER));
    assert!(error.contains("comfyui"));
}

/// Issue #724: `systemone` is runnable now -- no document naming it is
/// refused up front any more.
#[tokio::test]
async fn a_tool_naming_the_systemone_plugin_runs_for_real() {
    // Issue #724: `systemone` is runnable now. No mock HTTP server is
    // wired into this end-to-end harness, so this dispatches for real
    // against a loopback port nothing listens on -- an ordinary run
    // failure with state (the connection-refused `RuntimeError`), not
    // the preview refusal `systemone` used to get.
    let dir = temp_dir("systemone-runs");
    let config = write(
        &dir,
        "config.json",
        "{\"runtime\": {\"plugins\": {\"systemone\": {\"base_url\": \"http://127.0.0.1:1\"}}}}",
    );
    let doc = write(
        &dir,
        "doc.yml",
        "effects:\n  - type: tool\n    name: decide\n    provider: systemone\n    params:\n      model: m\n      state: s\n      questions: {q: {type: noul, instructions: i}}\n",
    );
    let req = request(config, doc);

    let result = run(&req).await;

    assert!(!result.ok);
    assert!(
        result.state.is_some(),
        "an ordinary run failure still writes state"
    );
    let error = result.error.unwrap();
    assert!(!error.contains(electricity_bytecode::PREVIEW_MARKER));
    assert!(error.contains("systemone server not reachable at"));
}

/// Issue #723: `cel` is runnable now, so this case now exercises the
/// real interpreter end to end instead of the preview refusal.
#[tokio::test]
async fn a_tool_naming_the_cel_plugin_runs_for_real() {
    let dir = temp_dir("cel-runs");
    let config = write(&dir, "config.json", "{}");
    let doc = write(
        &dir,
        "doc.yml",
        "effects:\n  - type: tool\n    name: computed\n    provider: cel\n    params:\n      expr: \"[1, 2, 3].filter(x, x > 1)\"\n",
    );
    let req = request(config, doc);

    let result = run(&req).await;

    assert!(result.ok, "{:?}", result.error);
    let state = result.state.unwrap();
    let computed = state
        .as_dict()
        .unwrap()
        .get(&electricity_value::Value::Str("prime".to_string()))
        .unwrap()
        .as_dict()
        .unwrap()
        .get(&electricity_value::Value::Str("computed".to_string()))
        .unwrap()
        .as_dict()
        .unwrap();
    assert_eq!(
        computed.get(&electricity_value::Value::Str("value".to_string())),
        Some(&electricity_value::Value::List(vec![
            electricity_value::Value::from(2_i64),
            electricity_value::Value::from(3_i64),
        ]))
    );
}

/// Issue #725: electricity now resolves `runtime.secrets.<name>`, so an
/// `http` header naming one is no longer refused up front -- it runs,
/// and fails at dispatch (never writing no state at all the way a
/// walker refusal does) when the secret isn't actually defined.
#[tokio::test]
async fn an_http_header_naming_an_undefined_secret_fails_the_effect_not_the_walker() {
    let dir = temp_dir("secret-header-undefined");
    let config = write(&dir, "config.json", "{}");
    let doc = write(
        &dir,
        "doc.yml",
        "effects:\n  - type: tool\n    name: call\n    provider: http\n    params:\n      url: http://127.0.0.1:1/\n      headers: {Authorization: {secret: api, prefix: \"Bearer \"}}\n",
    );
    let req = request(config, doc);

    let result = run(&req).await;

    assert!(!result.ok);
    assert!(
        !result
            .error
            .as_deref()
            .unwrap_or_default()
            .contains(electricity_bytecode::PREVIEW_MARKER),
        "a secret in an http header is a supported shape now, never the preview marker"
    );
    let state = result
        .state
        .expect("a dispatch failure still writes state, unlike a walker refusal");
    let dict = state.as_dict().unwrap();
    let prime = dict
        .get(&electricity_value::Value::Str("prime".to_string()))
        .unwrap()
        .as_dict()
        .unwrap();
    let call = prime
        .get(&electricity_value::Value::Str("call".to_string()))
        .unwrap()
        .as_dict()
        .unwrap();
    let meta = call
        .get(&electricity_value::Value::Str("meta".to_string()))
        .unwrap()
        .as_dict()
        .unwrap();
    assert_eq!(
        meta.get(&electricity_value::Value::Str("error".to_string())),
        Some(&electricity_value::Value::Str(
            "secret 'api' is not defined in runtime.secrets.".to_string()
        ))
    );
}

/// Issue #725: a secret in the host `env` of a tool the document names
/// now resolves (or fails the effect naming it) instead of being
/// refused up front.
#[tokio::test]
async fn a_secret_in_a_named_tools_host_env_fails_the_effect_when_undefined() {
    let dir = temp_dir("secret-env");
    let config = write(
        &dir,
        "config.json",
        r#"{"runtime": {"plugins": {"awk": {"env": {"TOKEN": {"secret": "api"}}}, "sed": {"env": {"X": {"secret": "other"}}}}}}"#,
    );
    let doc = write(
        &dir,
        "doc.yml",
        "effects:\n  - type: tool\n    name: run_it\n    provider: awk\n    params: {args: [\"{print}\"]}\n",
    );
    let req = request(config, doc);

    let result = run(&req).await;

    assert!(!result.ok);
    assert!(
        !result
            .error
            .as_deref()
            .unwrap_or_default()
            .contains(electricity_bytecode::PREVIEW_MARKER),
        "a secret in a subprocess tool's host env is a supported shape now"
    );
    let state = result
        .state
        .expect("a dispatch failure still writes state, unlike a walker refusal");
    let dict = state.as_dict().unwrap();
    let prime = dict
        .get(&electricity_value::Value::Str("prime".to_string()))
        .unwrap()
        .as_dict()
        .unwrap();
    let run_it = prime
        .get(&electricity_value::Value::Str("run_it".to_string()))
        .unwrap()
        .as_dict()
        .unwrap();
    let meta = run_it
        .get(&electricity_value::Value::Str("meta".to_string()))
        .unwrap()
        .as_dict()
        .unwrap();
    assert_eq!(
        meta.get(&electricity_value::Value::Str("error".to_string())),
        Some(&electricity_value::Value::Str(
            "secret 'api' is not defined in runtime.secrets.".to_string()
        ))
    );
}

/// Issue #725: a malformed host-config `runtime.plugins.<name>.env`
/// secret is never a run-start gate -- only the effect that actually
/// dispatches through that plugin ever sees it, with cof's own
/// dispatch-time text (`plugins/_subprocess.py::_runtime_with_env_secrets`:
/// `f"{path}: {problem}."`, no "a secret reference" wording -- that
/// phrasing belongs only to the document's own compile-time check).
#[tokio::test]
async fn a_malformed_host_config_env_secret_fails_only_the_effect_that_uses_it() {
    let dir = temp_dir("malformed-secret-env");
    let config = write(
        &dir,
        "config.json",
        r#"{"runtime": {"plugins": {"awk": {"env": {"TOKEN": {"secret": 5}}}}}}"#,
    );
    let doc = write(
        &dir,
        "doc.yml",
        "effects:\n  - type: tool\n    name: unused\n    provider: json\n    params: {mode: parse, input: '{}'}\n",
    );
    let req = request(config.clone(), doc);

    let result = run(&req).await;
    assert!(
        result.ok,
        "an unused plugin's malformed env secret must not gate the run: {:?}",
        result.error
    );

    let doc_using_it = write(
        &dir,
        "doc-using-it.yml",
        "effects:\n  - type: tool\n    name: run_it\n    provider: awk\n    params: {args: [\"{print}\"]}\n",
    );
    let req = request(config, doc_using_it);
    let result = run(&req).await;
    assert!(!result.ok);
    let state = result.state.expect("a dispatch failure still writes state");
    let dict = state.as_dict().unwrap();
    let prime = dict
        .get(&electricity_value::Value::Str("prime".to_string()))
        .unwrap()
        .as_dict()
        .unwrap();
    let run_it = prime
        .get(&electricity_value::Value::Str("run_it".to_string()))
        .unwrap()
        .as_dict()
        .unwrap();
    let meta = run_it
        .get(&electricity_value::Value::Str("meta".to_string()))
        .unwrap()
        .as_dict()
        .unwrap();
    let error = meta
        .get(&electricity_value::Value::Str("error".to_string()))
        .and_then(electricity_value::Value::as_str)
        .unwrap_or_default()
        .to_string();
    assert!(
        error.starts_with("runtime.plugins.awk.env.TOKEN:"),
        "{error}"
    );
    assert!(!error.contains("a secret reference"), "{error}");
}

/// Issue #725's acceptance (2): a well-defined secret reaches the
/// header, and the saved state, the events file, the live-state file
/// and the error text each carry no part of it at all -- only the
/// prefixed placeholder a server's own echo of it is replaced by.
#[tokio::test]
async fn a_secret_echoed_by_the_server_is_masked_everywhere_a_run_writes() {
    let secret_value = "sekrit-9f3c-value";
    let var = "ELECTRICITY_RUN_WIRING_SECRET_ECHO_TEST";
    // SAFETY: a test-local name no other test reads.
    unsafe {
        std::env::set_var(var, secret_value);
    }

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut buf = [0u8; 8192];
        let n = stream.read(&mut buf).unwrap();
        let request_text = String::from_utf8_lossy(&buf[..n]).to_string();
        let auth = request_text
            .lines()
            .find(|line| line.to_lowercase().starts_with("authorization:"))
            .and_then(|line| line.split_once(':').map(|(_, value)| value))
            .map(str::trim)
            .unwrap_or_default()
            .to_string();
        let body = format!("echo: {auth}");
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        );
        let _ = stream.write_all(response.as_bytes());
    });

    let dir = temp_dir("secret-echo");
    let config = write(
        &dir,
        "config.json",
        &format!(r#"{{"runtime": {{"secrets": {{"api": {{"env": "{var}"}}}}}}}}"#),
    );
    let doc = write(
        &dir,
        "doc.yml",
        &format!(
            "effects:\n  - type: tool\n    name: call\n    provider: http\n    params:\n      \
             url: http://{addr}/\n      headers: {{Authorization: {{secret: api, prefix: \"Bearer \"}}}}\n"
        ),
    );
    let events_path = dir.join("events.jsonl");
    let live_state_path = dir.join("live-state.json");
    let req = RunRequest {
        config_path: Some(config),
        orchestration_path: doc,
        text: None,
        inputs: IndexMap::new(),
        out_path: None,
        pretty: false,
        live_state_path: Some(live_state_path.clone()),
        events_path: Some(events_path.clone()),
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

    let result = run(&req).await;
    unsafe {
        std::env::remove_var(var);
    }

    assert!(result.ok, "{:?}", result.error);
    let state = result.state.as_ref().unwrap();
    let state_text = electricity::out::render_state(state, false).unwrap();
    let events_text = fs::read_to_string(&events_path).unwrap();
    let live_state_text = fs::read_to_string(&live_state_path).unwrap();

    let placeholder = "[secret:api]";
    assert!(
        state_text.contains(&format!("Bearer {placeholder}")),
        "the server's own echo must show the placeholder: {state_text}"
    );
    for (label, text) in [
        ("state", state_text.as_str()),
        ("events", events_text.as_str()),
        ("live-state", live_state_text.as_str()),
    ] {
        assert!(
            !text.contains(secret_value),
            "{label} must carry no part of the secret: {text}"
        );
        assert!(
            !text.contains(&secret_value[..4]),
            "{label} must carry no fragment of the secret either: {text}"
        );
    }
}

/// Issue #725's acceptance (2), the error-excerpt path: a secret that
/// straddles `http_error_excerpt`'s own 500-character cap, in a non-2xx
/// response body, is scrubbed before the cut -- so no fragment from
/// either side of it reaches the saved state, the events file or the
/// live-state file, matching the whole-value case above.
#[tokio::test]
async fn a_secret_straddling_the_error_excerpts_cut_leaves_no_fragment_in_any_run_artifact() {
    // Neither the first nor the last 4 characters are a word ("value",
    // "sekrit", ...) that might otherwise appear elsewhere in the
    // state/events/live-state JSON structure itself, which would make a
    // fragment check here a false positive rather than a real leak.
    let secret_value = "zq9x7f3c-electricity-725-fragment-k2wp9mdt";
    let var = "ELECTRICITY_RUN_WIRING_SECRET_FRAGMENT_TEST";
    // SAFETY: a test-local name no other test reads.
    unsafe {
        std::env::set_var(var, secret_value);
    }

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut buf = [0u8; 8192];
        let _ = stream.read(&mut buf);
        let body = format!("{}{secret_value}{}", "a".repeat(490), "b".repeat(200));
        assert!(body.find(secret_value).unwrap() < 500);
        assert!(body.find(secret_value).unwrap() + secret_value.len() > 500);
        let response = format!(
            "HTTP/1.1 400 Bad Request\r\nContent-Type: text/plain\r\nContent-Length: {}\r\n\
             Connection: close\r\n\r\n{body}",
            body.len()
        );
        let _ = stream.write_all(response.as_bytes());
    });

    let dir = temp_dir("secret-fragment");
    let config = write(
        &dir,
        "config.json",
        &format!(r#"{{"runtime": {{"secrets": {{"api": {{"env": "{var}"}}}}}}}}"#),
    );
    let doc = write(
        &dir,
        "doc.yml",
        &format!(
            "effects:\n  - type: tool\n    name: call\n    provider: http\n    on_error: \
             continue\n    params:\n      url: http://{addr}/\n      headers: \
             {{Authorization: {{secret: api, prefix: \"Bearer \"}}}}\n"
        ),
    );
    let events_path = dir.join("events.jsonl");
    let live_state_path = dir.join("live-state.json");
    let req = RunRequest {
        config_path: Some(config),
        orchestration_path: doc,
        text: None,
        inputs: IndexMap::new(),
        out_path: None,
        pretty: false,
        live_state_path: Some(live_state_path.clone()),
        events_path: Some(events_path.clone()),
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

    let result = run(&req).await;
    unsafe {
        std::env::remove_var(var);
    }

    assert!(result.ok, "{:?}", result.error);
    let state = result.state.as_ref().unwrap();
    let state_text = electricity::out::render_state(state, false).unwrap();
    let events_text = fs::read_to_string(&events_path).unwrap();
    let live_state_text = fs::read_to_string(&live_state_path).unwrap();

    assert!(
        state_text.contains("[secret:api]"),
        "the error excerpt must show the placeholder: {state_text}"
    );
    for (label, text) in [
        ("state", state_text.as_str()),
        ("events", events_text.as_str()),
        ("live-state", live_state_text.as_str()),
    ] {
        assert!(
            !text.contains(secret_value),
            "{label} must carry no part of the secret: {text}"
        );
        assert!(
            !text.contains(&secret_value[..4]),
            "{label} must carry no fragment from the start of the secret: {text}"
        );
        assert!(
            !text.contains(&secret_value[secret_value.len() - 4..]),
            "{label} must carry no fragment from the end of the secret: {text}"
        );
    }
}

/// Issue #511: a `provider:` that is not a cof plugin at all is never
/// refused by the walker (unlike the `comfyui` case just above, a
/// Circuitry-known plugin this build has no builder for) -- it reaches
/// preflight's own real "Unknown plugin" failure instead, the same as
/// `cof run`, with the same `--out` (`runtime.last_run`, no `prime`)
/// a real preflight failure always writes.
#[tokio::test]
async fn a_tool_naming_a_provider_that_is_not_a_cof_plugin_reaches_preflights_real_failure() {
    let dir = temp_dir("unknown-tool-provider");
    let config = write(&dir, "config.json", "{}");
    let doc = write(
        &dir,
        "doc.yml",
        "effects:\n  - type: tool\n    name: x\n    provider: nonexistent_tool\n    params: {}\n",
    );
    let req = request(config, doc);

    let result = run(&req).await;

    assert!(!result.ok);
    let error = result.error.unwrap();
    assert!(
        !error.contains(electricity_bytecode::PREVIEW_MARKER),
        "a genuinely unknown provider must never get the preview marker: {error}"
    );
    let supported_plugins = electricity_tools::plugin_names::PLUGIN_NAMES.join(", ");
    assert_eq!(
        error,
        format!(
            "Preflight failed: tool:nonexistent_tool: not ready — Unknown plugin: \
             'nonexistent_tool'. Supported plugins: {supported_plugins}. Check the \
             'provider' field on your tool effect. Re-run with --skip-preflight to bypass."
        )
    );
    let state = result
        .state
        .expect("a real preflight failure still has a state, unlike a walker refusal");
    let dict = state.as_dict().unwrap();
    assert!(
        dict.get(&electricity_value::Value::Str("prime".to_string()))
            .is_none(),
        "cof's own preflight failure writes runtime.last_run with no prime key"
    );
    assert!(
        dict.get(&electricity_value::Value::Str("runtime".to_string()))
            .is_some()
    );
}

/// Issue #656: a used alias of `litellm` named directly by the
/// document's own top-level `adapter:` is resolved to its target
/// before the unbuildable check, so it gets the same up-front,
/// stateless refusal naming `litellm` the document-level `adapter:
/// litellm` case gets above -- never the alias's own name.
#[tokio::test]
async fn a_document_level_adapter_alias_of_litellm_is_refused_naming_the_target() {
    let dir = temp_dir("document-adapter-alias-refusal");
    let config = write(
        &dir,
        "config.json",
        r#"{"runtime": {"adapters": {"my_litellm": {"adapter": "litellm"}}}}"#,
    );
    let doc = write(
        &dir,
        "doc.yml",
        "adapter: my_litellm\neffects:\n  - name: parse\n    type: tool\n    provider: json\n    params: {mode: parse, input: '{\"a\": 1}'}\n",
    );
    let req = request(config, doc);

    let result = run(&req).await;

    assert!(!result.ok);
    assert!(
        result.state.is_none(),
        "a refusal must write no state at all"
    );
    let error = result.error.unwrap();
    assert!(error.contains(electricity_bytecode::PREVIEW_MARKER));
    assert!(error.contains("litellm"));
    assert!(!error.contains("my_litellm"));
    assert!(error.contains("refused permanently"), "{error}");
}

/// Issue #656's own counterpart to
/// `a_profile_provider_naming_an_unbuildable_adapter_on_an_enabled_prompt_is_refused`:
/// a profile `provider:` naming a *litellm alias* on an enabled prompt is
/// resolved to `litellm` before the unbuildable check, so it is refused
/// the same way a direct `provider: litellm` override would be.
#[tokio::test]
async fn a_profile_provider_naming_a_litellm_alias_on_an_enabled_prompt_is_refused() {
    let dir = temp_dir("profile-provider-litellm-alias-enabled");
    let config = write(
        &dir,
        "config.json",
        r#"{"runtime": {"adapters": {"my_litellm": {"adapter": "litellm"}}}}"#,
    );
    let doc = write(
        &dir,
        "doc.yml",
        "effects:\n  - type: prompt\n    name: p\n    template: hi\n",
    );
    let profile = write(&dir, "p.yml", "effects:\n  p:\n    provider: my_litellm\n");
    let mut req = request(config, doc);
    req.profile_path = Some(profile);

    let result = run(&req).await;

    assert!(!result.ok);
    assert!(
        result.state.is_none(),
        "a refusal must write no state at all"
    );
    let error = result.error.unwrap();
    assert!(error.contains(electricity_bytecode::PREVIEW_MARKER));
    assert!(error.contains("litellm"));
    assert!(!error.contains("my_litellm"));
}

/// The same profile, but on a disabled prompt -- never dispatched, so
/// the override's own alias is never even looked at.
#[tokio::test]
async fn the_same_litellm_alias_provider_on_a_disabled_prompt_runs() {
    let dir = temp_dir("profile-provider-litellm-alias-disabled");
    let config = write(
        &dir,
        "config.json",
        r#"{"runtime": {"adapters": {"my_litellm": {"adapter": "litellm"}}}}"#,
    );
    let doc = write(
        &dir,
        "doc.yml",
        "effects:\n  - type: prompt\n    name: p\n    template: hi\n",
    );
    let profile = write(
        &dir,
        "p.yml",
        "effects:\n  p:\n    provider: my_litellm\n    enabled: false\n",
    );
    let mut req = request(config, doc);
    req.profile_path = Some(profile);

    let result = run(&req).await;

    assert!(result.ok, "expected success, got: {:?}", result.error);
}

/// Issue #656: a used alias of `litellm` that neither the document-level
/// refusal nor the profile-override refusal above ever sees -- a `use`
/// child's own content is never walked by either static check (both
/// doc comments say so) -- still gets the identical refusal, naming
/// `litellm`, the moment the VM actually dispatches that prompt
/// (`exec/prompt.rs`'s own `is_unbuildable`, resolved through the
/// alias's target first).
#[tokio::test]
async fn an_alias_of_litellm_inside_a_use_child_is_refused_at_dispatch_naming_the_target() {
    let dir = temp_dir("use-child-litellm-alias");
    let replies_path = write(&dir, "scripted-replies.yaml", "{}\n");
    let config = write(
        &dir,
        "config.json",
        &format!(
            r#"{{"runtime": {{"adapters": {{"my_litellm": {{"adapter": "litellm"}}, "scripted": {{"replies_file": "{}"}}}}}}}}"#,
            replies_path.display()
        ),
    );
    let doc = write(
        &dir,
        "doc.yml",
        "adapter: scripted\nmodel: m\neffects:\n  - type: use\n    name: child\n    inline: |\n      effects:\n        - type: prompt\n          name: p\n          provider: my_litellm\n          template: hi\n",
    );
    let req = request(config, doc);

    let result = run(&req).await;

    assert!(!result.ok, "expected a refusal, got: {result:?}");
    let error = result.error.unwrap();
    assert!(error.contains("litellm"), "{error}");
    assert!(!error.contains("my_litellm"), "{error}");
}

/// Issue #656: a litellm alias config defines but nothing in the
/// document ever selects is fine -- it is never built, so it never
/// reaches any of the three unbuildable checks above.
#[tokio::test]
async fn a_defined_but_unused_litellm_alias_is_fine() {
    let dir = temp_dir("unused-litellm-alias");
    let config = write(
        &dir,
        "config.json",
        r#"{"runtime": {"adapters": {"my_litellm": {"adapter": "litellm"}}}}"#,
    );
    let doc = write(
        &dir,
        "doc.yml",
        "effects:\n  - type: tool\n    name: parse\n    provider: json\n    params: {mode: parse, input: '{\"a\": 1}'}\n",
    );
    let req = request(config, doc);

    let result = run(&req).await;

    assert!(result.ok, "expected success, got: {:?}", result.error);
}

/// Issue #778: a document's own `runtime:` block can't inject any
/// of the private keys `build_runtime_config` installs
/// (`_orchestration_dir`, `_allowlists`, `_capability_allow`,
/// `_capability_ceiling`) -- not even `_capability_ceiling`, the one
/// key the old per-field-insert code left untouched whenever this run
/// has no real ceiling to install at all (`if let Some(ceiling) =
/// capability_ceiling` was the only write site, so a user-supplied
/// entry under that same key, with no real one to overwrite it, used
/// to survive into `effective_settings.runtime` verbatim).
#[tokio::test]
async fn a_documents_own_runtime_block_cannot_inject_any_private_runtime_key() {
    let dir = temp_dir("internal-runtime-keys-reset");
    let config = write(&dir, "config.json", "{}");
    let doc = write(
        &dir,
        "doc.yml",
        "runtime:\n  _orchestration_dir: /nowhere\n  _allowlists: {adapters: [nope], tools: [nope]}\n  _capability_allow: [fake]\n  _capability_ceiling: [fake]\neffects: []\n",
    );
    let req = request(config, doc);

    let result = run(&req).await;

    assert!(result.ok, "expected success, got: {:?}", result.error);
    let state = result.state.expect("a successful run writes state");
    let dict = state.as_dict().unwrap();
    let runtime = dict
        .get(&electricity_value::Value::Str("runtime".to_string()))
        .unwrap()
        .as_dict()
        .unwrap();
    let effective_settings = runtime
        .get(&electricity_value::Value::Str(
            "effective_settings".to_string(),
        ))
        .unwrap()
        .as_dict()
        .unwrap();
    let effective_runtime = effective_settings
        .get(&electricity_value::Value::Str("runtime".to_string()))
        .unwrap()
        .as_dict()
        .unwrap();

    assert_ne!(
        effective_runtime.get(&electricity_value::Value::Str(
            "_orchestration_dir".to_string()
        )),
        Some(&electricity_value::Value::Str("/nowhere".to_string())),
    );
    let allowlists = effective_runtime
        .get(&electricity_value::Value::Str("_allowlists".to_string()))
        .unwrap()
        .as_dict()
        .unwrap();
    assert_eq!(
        allowlists.get(&electricity_value::Value::Str("adapters".to_string())),
        Some(&electricity_value::Value::None),
    );
    assert_eq!(
        allowlists.get(&electricity_value::Value::Str("tools".to_string())),
        Some(&electricity_value::Value::None),
    );
    assert_eq!(
        effective_runtime.get(&electricity_value::Value::Str(
            "_capability_allow".to_string()
        )),
        Some(&electricity_value::Value::List(Vec::new())),
    );
    // No real ceiling installed on this run (it isn't running from
    // inside the library cache directory), so the key must be absent
    // entirely -- never the user-supplied `["fake"]`.
    assert_eq!(
        effective_runtime.get(&electricity_value::Value::Str(
            "_capability_ceiling".to_string()
        )),
        None,
    );
}

/// Only `cof check` proves `rules:` (#1318). A run says so once, wherever they are: in
/// the document, in one that it uses, or in an `inline:` of that one.
#[tokio::test]
async fn a_run_says_once_that_nobody_has_proven_the_rules() {
    let dir = temp_dir("rules-not-proven");
    let config = write(&dir, "config.json", "{}");
    let step = "effects:\n  - {type: yield, name: look, template: x}\n";
    let rules = "rules:\n  - {step: look, at_most: 1}\n";
    write(&dir, "plain.yml", step);
    write(&dir, "ruled.yml", &format!("{step}{rules}"));
    let inline = "effects:\n  - type: use\n    name: inner\n    inline: |\n      effects: [{type: yield, name: look, template: x}]\n      rules: [{step: look, at_most: 1}]\n";
    write(&dir, "inline.yml", inline);
    let using = |name: &str| format!("effects:\n  - {{type: use, name: u, path: {name}}}\n");

    for (document, is_said) in [
        (step.to_string(), false),
        (using("plain.yml"), false),
        (format!("{step}{rules}"), true),
        (using("ruled.yml"), true),
        (using("inline.yml"), true),
        (
            format!(
                "{}rules:\n  - {{step: look, at_most: 1}}\n",
                using("ruled.yml")
            ),
            true,
        ),
    ] {
        let doc = write(&dir, "doc.yml", &document);
        let result = run(&request(config.clone(), doc)).await;
        assert!(result.ok, "{document}: {:?}", result.error);
        let not_proven = electricity_compiler::document_rules::NOT_PROVEN;
        let said = result.warnings.iter().filter(|it| *it == not_proven);
        assert_eq!(said.count(), usize::from(is_said), "{document}");
    }
}

/// The paths of an `inline:` document lead from the folder of the one around it, also for
/// the steps that its rules name.
#[tokio::test]
async fn a_rule_of_an_inline_document_finds_the_steps_beside_the_document() {
    let dir = temp_dir("rules-inline-folder");
    let config = write(&dir, "config.json", "{}");
    write(
        &dir,
        "child.yml",
        "effects:\n  - {type: yield, name: look, template: x}\n",
    );
    for (step, is_ok) in [("look", true), ("lok", false)] {
        let text = format!(
            "effects:\n  - type: use\n    name: inner\n    inline: |\n      effects: [{{type: use, name: c, path: child.yml}}]\n      rules: [{{step: {step}, at_most: 1}}]\n"
        );
        let doc = write(&dir, "doc.yml", &text);
        let result = run(&request(config.clone(), doc)).await;
        assert_eq!(result.ok, is_ok, "{:?}", result.error);
        if !is_ok {
            let error = result.error.unwrap();
            assert!(
                error.contains("rules[0].step: there is no step 'lok'"),
                "{error}"
            );
        }
    }
}
