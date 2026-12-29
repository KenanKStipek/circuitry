//! Integration tests for the `electricity` binary. Every invocation runs
//! with a temporary `HOME` and no credential environment variables, per the
//! repository's rule for subprocess tests (never touch the real `HOME`).

use electricity_platform::test_support::only_home;
use std::env;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

/// *path* as a message has it in a command: in quotes when a shell would read
/// it as something else, as every one with a `\`.
fn quoted(path: &std::path::Path) -> String {
    match path.to_str().unwrap() {
        text if text.contains('\\') => format!("'{text}'"),
        text => text.to_string(),
    }
}

fn bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_electricity"))
}

/// A document that fails at run time regardless of whether
/// `electricity_vm::execute_root` is still a stub or the
/// real interpreter (issue #431's golden run corpus's own
/// `json_parse_failure` case: `prime.broken: JsonPlugin: parse mode
/// requires params['input'] as a string.`) -- unlike `effects: []`
/// (which the stub also fails today, but will *succeed* once the real
/// interpreter lands), every test below that only needs an ordinary ``--out``-
/// writing failure, not any particular error text, uses this instead
/// (PR #441).
const FAILURE_DOC: &str = "\
effects:\n  - name: broken\n    type: tool\n    provider: json\n    params: {mode: parse, input: 123}\n";

/// A temporary `HOME` directory, removed when the test ends.
struct TempHome {
    path: PathBuf,
}

impl TempHome {
    fn new(tag: &str) -> Self {
        let path =
            env::temp_dir().join(format!("electricity-cli-test-{tag}-{}", std::process::id()));
        fs::create_dir_all(&path).expect("create temp HOME");
        Self { path }
    }

    /// `config.json` under this home, written with *contents* (`"{}"`
    /// for every test that doesn't care what's in it).
    fn config(&self, contents: &str) -> PathBuf {
        let path = self.path.join("config.json");
        fs::write(&path, contents).unwrap();
        path
    }
}

impl Drop for TempHome {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn command(tag: &str) -> (Command, TempHome) {
    let home = TempHome::new(tag);
    let mut cmd = Command::new(bin());
    only_home(&mut cmd, &home.path);
    cmd.env("PATH", env::var("PATH").unwrap_or_default());
    (cmd, home)
}

#[test]
fn version_prints_exact_preview_string_and_exits_zero() {
    let (mut cmd, _home) = command("version");
    let output = cmd.arg("--version").output().unwrap();
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(
        stdout.trim(),
        format!("electricity {} (preview)", env!("CARGO_PKG_VERSION"))
    );
}

#[test]
fn help_prints_usage_and_preview_notice_and_exits_zero() {
    let (mut cmd, _home) = command("help");
    let output = cmd.arg("--help").output().unwrap();
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("Usage: electricity"));
    assert!(stdout.contains("preview"));
}

/// `electricity <config.json> <doc>` runs the document check first
/// (issue #431's run-wiring table). An empty document is one of the
/// few checks fully resolvable without a real VM, so its exact text
/// -- not just a marker naming an unsupported effect type -- is a stable
/// thing to assert here. An ordinary run failure's own error lives in
/// the stdout JSON payload, never on stderr (PR #441:
/// `cli/app.py::run`'s own non-TTY failure path prints no `Error:`
/// line on stderr at all, only `Warning:` ones).
#[test]
fn run_request_fails_with_the_checks_own_error_text_and_exit_code_one() {
    let (mut cmd, home) = command("run");
    let config = home.config("{}");
    let doc = home.path.join("doc.yml");
    fs::write(&doc, "").unwrap();
    let output = cmd
        .args([config.to_str().unwrap(), doc.to_str().unwrap()])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stderr.is_empty(), "{:?}", output.stderr);
    let payload: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let error = payload["error"].as_str().unwrap();
    // The "required property" text past the location is the Rust
    // `jsonschema` crate's own (third-party) wording, not required to
    // match Circuitry's Python `jsonschema` text word for word
    // (DESIGN.md §1/§12) -- only the "Orchestration validation failed:"
    // wrapper and the location are Circuitry's own.
    assert!(error.starts_with("Orchestration validation failed:\n  - top level: "));
    assert!(error.contains("required property"), "{error}");
}

#[test]
fn a_missing_config_file_fails_with_circuitrys_own_text_and_writes_no_out() {
    let (mut cmd, home) = command("missing-config");
    let doc = home.path.join("doc.yml");
    fs::write(&doc, "effects: []\n").unwrap();
    let out = home.path.join("out.json");
    let output = cmd
        .args([
            "no-such-config.json",
            doc.to_str().unwrap(),
            "--out",
            out.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.starts_with("Error: Config file not found:"),
        "{stderr}"
    );
    assert!(!out.exists());
}

/// A missing orchestration file prints `cof`'s own "Orchestration not
/// found" text on *stdout* (not stderr, and not the ordinary `{"ok":
/// false, ...}` JSON payload either -- `cof` resolves the document in
/// the CLI layer, before `run()`'s own JSON-output logic is ever
/// reached, same as a config error -- PR #441).
#[test]
fn a_missing_orchestration_file_fails_with_cofs_own_text_and_writes_no_out() {
    let (mut cmd, home) = command("missing-orchestration");
    let config = home.config("{}");
    let out = home.path.join("out.json");
    let output = cmd
        .args([
            config.to_str().unwrap(),
            "no-such-doc.yml",
            "--out",
            out.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stderr.is_empty(), "{:?}", output.stderr);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(stdout, "Error: Orchestration not found: no-such-doc.yml\n");
    assert!(!out.exists());
}

/// The missing-document check runs before `-e` is ever parsed (PR #441):
/// a malformed `-e` alongside a missing document
/// still exits 1 (the missing-document text), not 2 (the `-e` usage
/// error) -- matching `cof`'s own order (`_resolve_orchestration`
/// before `_parse_env_vars`).
#[test]
fn a_missing_orchestration_file_wins_over_a_malformed_e_value() {
    let (mut cmd, home) = command("missing-orchestration-bad-e");
    let config = home.config("{}");
    let output = cmd
        .args([config.to_str().unwrap(), "no-such-doc.yml", "-e", "badtext"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(stdout, "Error: Orchestration not found: no-such-doc.yml\n");
}

/// A config-resolution warning (`electricity-config`'s own "Unknown
/// environment" `log::warn!`, issue #442) fires at `cof run`'s own
/// point in its resolution order -- config first, before the missing-
/// orchestration check -- so it must still print even though the
/// orchestration-not-found error then ends the run before
/// `run_orchestration` is ever reached (PR #452: the
/// warning must not be lost just because this invocation never runs
/// anything).
#[test]
fn a_config_warning_still_prints_when_the_orchestration_is_missing() {
    let (mut cmd, home) = command("missing-orchestration-config-warning");
    let config = home.config("{\"environment\": \"staging\"}");
    let output = cmd
        .args([config.to_str().unwrap(), "no-such-doc.yml"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(
        stderr,
        "WARNING: Unknown environment 'staging'; falling back to 'dev'. Valid: ('dev', 'prod', 'test')\n"
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(stdout, "Error: Orchestration not found: no-such-doc.yml\n");
}

#[test]
fn known_run_flag_in_first_position_is_a_run_request() {
    let (mut cmd, home) = command("run-flag-first");
    let config = home.config("{}");
    let doc = home.path.join("doc.yml");
    fs::write(&doc, "effects: []\n").unwrap();
    let output = cmd
        .args([
            "--profile",
            "p",
            config.to_str().unwrap(),
            doc.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    // `--profile` is now a real path (issue #495): `p` doesn't
    // exist relative to this process's own cwd, so the run fails with
    // electricity's own not-found text (DESIGN §6.11) -- exit 1, the
    // ordinary run-failure JSON payload on stdout, not stderr (PR #441).
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stderr.is_empty(), "{:?}", output.stderr);
    let payload: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(
        payload["error"]
            .as_str()
            .unwrap()
            .contains("Profile 'p' not found")
    );
}

#[test]
fn no_arguments_is_a_usage_error_with_exit_code_two() {
    let (mut cmd, _home) = command("usage-error");
    let output = cmd.output().unwrap();
    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("Usage: electricity"));
}

#[test]
fn unknown_flag_is_a_usage_error_with_exit_code_two() {
    let (mut cmd, _home) = command("bogus-flag");
    let output = cmd.arg("--bogus").output().unwrap();
    assert_eq!(output.status.code(), Some(2));
}

/// `--dump-ir` wiring: `effects: []` has no structural, concurrency-
/// configuration, compile, group, or cycle error, so the document check
/// succeeds and `--dump-ir` prints the resulting `Program` as the
/// documented `{"ir_version": "unstable", "program": ...}` wrapper.
/// `--dump-ir` never runs anything, so it has no VM/refusal of its own
/// either.
#[test]
fn dump_ir_prints_the_program_json_and_exits_zero() {
    let (mut cmd, home) = command("dump-ir");
    let doc = home.path.join("doc.yml");
    fs::write(&doc, "effects: []\n").unwrap();
    let output = cmd
        .args(["config.json", doc.to_str().unwrap(), "--dump-ir"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(0));
    assert!(output.stderr.is_empty(), "{:?}", output.stderr);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let value: serde_json::Value = serde_json::from_str(&stdout).expect("valid JSON on stdout");
    assert_eq!(value["ir_version"], "unstable");
    assert!(value["program"].is_object());
}

#[test]
fn dump_ir_flag_before_positionals_is_also_recognized() {
    let (mut cmd, home) = command("dump-ir-first");
    let doc = home.path.join("doc.yml");
    fs::write(&doc, "effects: []\n").unwrap();
    let output = cmd
        .args(["--dump-ir", "config.json", doc.to_str().unwrap()])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(0));
    assert!(output.stderr.is_empty(), "{:?}", output.stderr);
}

#[test]
fn help_mentions_dump_ir_is_unstable() {
    let (mut cmd, _home) = command("help-dump-ir");
    let output = cmd.arg("--help").output().unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("--dump-ir"));
    assert!(stdout.contains("Unstable"));
}

/// A document with a required input: `--dump-ir -e` reaches the IR
/// (issue #429 -- `--dump-ir` is otherwise unusable on any document
/// that declares one).
#[test]
fn dump_ir_with_e_on_a_required_input_exits_zero_with_the_program_json() {
    let (mut cmd, home) = command("dump-ir-e");
    let doc = home.path.join("doc.yml");
    fs::write(
        &doc,
        "interface:\n  inputs:\n    name:\n      type: string\n      required: true\neffects: []\n",
    )
    .unwrap();
    let output = cmd
        .args([
            "config.json",
            doc.to_str().unwrap(),
            "--dump-ir",
            "-e",
            "name=World",
        ])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(0));
    assert!(output.stderr.is_empty(), "{:?}", output.stderr);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let value: serde_json::Value = serde_json::from_str(&stdout).expect("valid JSON on stdout");
    assert_eq!(value["ir_version"], "unstable");
    assert!(value["program"].is_object());
}

/// The same document, without `-e`: the exact check's own message a
/// plain run of it would report, not a generic failure.
#[test]
fn dump_ir_without_e_on_a_required_input_fails_with_the_missing_input_message() {
    let (mut cmd, home) = command("dump-ir-no-e");
    let doc = home.path.join("doc.yml");
    fs::write(
        &doc,
        "interface:\n  inputs:\n    name:\n      type: string\n      required: true\neffects: []\n",
    )
    .unwrap();
    let output = cmd
        .args(["config.json", doc.to_str().unwrap(), "--dump-ir"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(
        stderr.trim_end(),
        "missing required input 'name' declared in orchestration interface."
    );
}

/// A document that only declares content the M0-H VM actually runs is
/// never refused -- [`FAILURE_DOC`] fails at run time regardless of
/// whether `execute_root` is still a stub or the real
/// interpreter, so this is an *ordinary* failure, not the preview
/// refusal: `--out`/`--events`/`--live-state` are written, same as any
/// other failed run (issue #431's run-wiring step 20).
#[test]
fn run_request_with_every_new_flag_writes_out_events_and_live_state_on_an_ordinary_failure() {
    let (mut cmd, home) = command("run-new-flags");
    let config = home.config("{}");
    let doc = home.path.join("doc.yml");
    fs::write(&doc, FAILURE_DOC).unwrap();
    let out = home.path.join("out.json");
    let events = home.path.join("events.jsonl");
    let live_state = home.path.join("live.json");
    let output = cmd
        .args([
            config.to_str().unwrap(),
            doc.to_str().unwrap(),
            "--out",
            out.to_str().unwrap(),
            "--pretty",
            "--events",
            events.to_str().unwrap(),
            "--live-state",
            live_state.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    // On failure, stdout carries the `{"ok": false, ...}` payload
    // regardless of `--out` (issue #431's "CLI output" decision).
    let stdout = String::from_utf8_lossy(&output.stdout);
    let payload: serde_json::Value = serde_json::from_str(&stdout).expect("JSON on stdout");
    assert_eq!(payload["ok"], false);
    assert_eq!(payload["state_out"], out.to_str().unwrap());

    assert!(out.exists());
    assert!(events.exists());
    assert!(live_state.exists());
    // `--pretty` governs `--out`'s own file -- sorted keys, 2-space
    // indent.
    let out_text = fs::read_to_string(&out).unwrap();
    assert!(out_text.starts_with("{\n  \"_run_id\""));
    let events_text = fs::read_to_string(&events).unwrap();
    assert!(
        events_text
            .lines()
            .next()
            .unwrap()
            .contains("\"run_start\"")
    );
    assert!(events_text.lines().last().unwrap().contains("\"run_end\""));
    // `--live-state` is always written compact (never `--pretty`,
    // matching `cli/live_state.py`'s own `dumps_saved_state(state)`
    // with no `pretty=` kwarg) -- so this compares parsed content, not
    // bytes, when `--pretty` was given for `--out`.
    let live_state_text = fs::read_to_string(&live_state).unwrap();
    let out_value: serde_json::Value = serde_json::from_str(&out_text).unwrap();
    let live_state_value: serde_json::Value = serde_json::from_str(&live_state_text).unwrap();
    assert_eq!(out_value, live_state_value);
}

/// Without `--pretty`, `--live-state`'s final write is byte-identical
/// to `--out` (issue #431's acceptance criteria).
#[test]
fn live_state_is_byte_identical_to_out_without_pretty() {
    let (mut cmd, home) = command("live-state-byte-identical");
    let config = home.config("{}");
    let doc = home.path.join("doc.yml");
    fs::write(&doc, FAILURE_DOC).unwrap();
    let out = home.path.join("out.json");
    let live_state = home.path.join("live.json");
    let output = cmd
        .args([
            config.to_str().unwrap(),
            doc.to_str().unwrap(),
            "--out",
            out.to_str().unwrap(),
            "--live-state",
            live_state.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(
        fs::read_to_string(&out).unwrap(),
        fs::read_to_string(&live_state).unwrap()
    );
}

/// The same four flags, but written `--flag=value` instead of `--flag
/// value` -- `cof`'s own Click parser accepts both forms for a value
/// flag (PR #432).
#[test]
fn run_request_with_every_new_flag_in_equals_form_also_writes_out() {
    let (mut cmd, home) = command("run-new-flags-equals");
    let config = home.config("{}");
    let doc = home.path.join("doc.yml");
    fs::write(&doc, FAILURE_DOC).unwrap();
    let out = home.path.join("out.json");
    let events = home.path.join("events.jsonl");
    let live_state = home.path.join("live.json");
    let output = cmd
        .args([
            config.to_str().unwrap().to_string(),
            doc.to_str().unwrap().to_string(),
            format!("--out={}", out.to_str().unwrap()),
            format!("--events={}", events.to_str().unwrap()),
            format!("--live-state={}", live_state.to_str().unwrap()),
        ])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(out.exists());
    assert!(events.exists());
    assert!(live_state.exists());
}

/// A document naming unsupported content (here, a `prompt` effect
/// against `litellm`, a Circuitry-known adapter with no electricity
/// builder) is refused with the preview marker before any file is
/// written at all -- even when `--out`/`--events`/`--live-state` are
/// all given.
#[test]
fn an_unsupported_effect_is_refused_with_no_files_written() {
    let (mut cmd, home) = command("refusal");
    let config = home.config("{}");
    let doc = home.path.join("doc.yml");
    fs::write(
        &doc,
        "effects:\n  - name: ask\n    type: prompt\n    provider: litellm\n    template: \"hi\"\n",
    )
    .unwrap();
    let out = home.path.join("out.json");
    let events = home.path.join("events.jsonl");
    let live_state = home.path.join("live.json");
    let output = cmd
        .args([
            config.to_str().unwrap(),
            doc.to_str().unwrap(),
            "--out",
            out.to_str().unwrap(),
            "--events",
            events.to_str().unwrap(),
            "--live-state",
            live_state.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stderr.is_empty(), "{:?}", output.stderr);
    let payload: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let error = payload["error"].as_str().unwrap();
    assert!(
        error.contains(electricity_bytecode::PREVIEW_MARKER),
        "{error}"
    );
    assert!(!out.exists());
    assert!(!events.exists());
    assert!(!live_state.exists());
}

/// A document naming the `mcp` provider (an M2 plugin, not yet ported
/// to electricity) is refused the same way as any other unsupported
/// content, with no file written at all. This test used to name a
/// `loop`'s own `while:` in `mode: model`, then `validate_yaml`
/// (before #513 and #521 each in turn made their own
/// test's provider runnable); it was swapped again to a provider that
/// stays refused until the M2 plugin bridge, keeping the "refused,
/// nothing written" assertion covered.
#[test]
fn an_mcp_provider_is_refused_with_no_files_written() {
    let (mut cmd, home) = command("mcp-provider");
    let config = home.config("{}");
    let doc = home.path.join("doc.yml");
    fs::write(
        &doc,
        "effects:\n  - name: step\n    type: tool\n    provider: mcp\n    \
         params: {server: own, tool: a}\n",
    )
    .unwrap();
    let out = home.path.join("out.json");
    let events = home.path.join("events.jsonl");
    let live_state = home.path.join("live.json");
    let output = cmd
        .args([
            config.to_str().unwrap(),
            doc.to_str().unwrap(),
            "--out",
            out.to_str().unwrap(),
            "--events",
            events.to_str().unwrap(),
            "--live-state",
            live_state.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stderr.is_empty(), "{:?}", output.stderr);
    let payload: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let error = payload["error"].as_str().unwrap();
    assert!(
        error.contains(electricity_bytecode::PREVIEW_MARKER),
        "{error}"
    );
    assert!(!out.exists());
    assert!(!events.exists());
    assert!(!live_state.exists());
}

/// A document naming its own top-level `adapter:` is refused the same
/// way, with no file written at all, even though the rest of the
/// document (`json`/`dynamic` only) is otherwise fully supported --
/// `litellm` (a Python-SDK-only adapter, out of scope for
/// issue #503) has no electricity-side adapter build at all, so
/// the stateless refusal (`unbuildable_known_adapter`)
/// fires before preflight (issue #495) is ever reached, not
/// because preflight itself is unported. `openai` used to be this
/// test's own example; it became a real, buildable adapter in that
/// same change, so it now reaches a real preflight failure instead (see the Python
/// conformance case `document-adapter-preflight-not-ready`).
#[test]
fn a_document_level_adapter_is_refused_with_no_files_written() {
    let (mut cmd, home) = command("document-adapter-refusal");
    let config = home.config("{}");
    let doc = home.path.join("doc.yml");
    fs::write(
        &doc,
        "adapter: litellm\neffects:\n  - name: parse\n    type: tool\n    provider: json\n    params: {mode: parse, input: '{\"a\": 1}'}\n",
    )
    .unwrap();
    let out = home.path.join("out.json");
    let events = home.path.join("events.jsonl");
    let live_state = home.path.join("live.json");
    let output = cmd
        .args([
            config.to_str().unwrap(),
            doc.to_str().unwrap(),
            "--out",
            out.to_str().unwrap(),
            "--events",
            events.to_str().unwrap(),
            "--live-state",
            live_state.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stderr.is_empty(), "{:?}", output.stderr);
    let payload: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let error = payload["error"].as_str().unwrap();
    assert!(
        error.contains(electricity_bytecode::PREVIEW_MARKER),
        "{error}"
    );
    assert!(error.contains("litellm"), "{error}");
    assert!(error.contains("refused permanently"), "{error}");
    assert!(!error.contains("later milestone"), "{error}");
    assert!(!out.exists());
    assert!(!events.exists());
    assert!(!live_state.exists());
}

/// A boolean flag given `=value` is a usage error, not silently
/// accepted or ignored.
#[test]
fn a_boolean_flag_with_an_equals_value_is_a_usage_error() {
    let (mut cmd, home) = command("pretty-equals");
    let doc = home.path.join("doc.yml");
    fs::write(&doc, "effects: []\n").unwrap();
    let output = cmd
        .args(["config.json", doc.to_str().unwrap(), "--pretty=true"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
}

/// A malformed `-e` (no `=`) gets Circuitry's own exact
/// `cli/app.py::_parse_env_vars` message and this preview's usage-error
/// exit code.
#[test]
fn malformed_e_value_is_a_usage_error_with_circuitrys_own_message() {
    let (mut cmd, home) = command("run-e-malformed");
    // A real (if empty) config file: config resolution is step 1 of
    // issue #431's run-wiring table, strictly before `-e` parsing
    // (step 2, `cli/app.py`'s own `resolve_config` at line ~1127 vs.
    // `_parse_env_vars` at ~1261/1270) -- a missing config file would
    // otherwise mask this test's own bad-`-e` assertion behind "Config
    // file not found" instead.
    let config = home.config("{}");
    let doc = home.path.join("doc.yml");
    fs::write(&doc, "effects: []\n").unwrap();
    let output = cmd
        .args([
            config.to_str().unwrap(),
            doc.to_str().unwrap(),
            "-e",
            "badtext",
        ])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("Invalid -e format: 'badtext' (expected KEY=VALUE)"),
        "{stderr}"
    );
}

/// Same ordering as
/// [`a_config_warning_still_prints_when_the_orchestration_is_missing`],
/// for the other early-exit path: a malformed `-e` still ends the run
/// (exit 2) after config resolution's own warning has already printed
/// (PR #452).
#[test]
fn a_config_warning_still_prints_before_a_malformed_e_value_error() {
    let (mut cmd, home) = command("run-e-malformed-config-warning");
    let config = home.config("{\"environment\": \"staging\"}");
    let doc = home.path.join("doc.yml");
    fs::write(&doc, "effects: []\n").unwrap();
    let output = cmd
        .args([
            config.to_str().unwrap(),
            doc.to_str().unwrap(),
            "-e",
            "badtext",
        ])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&output.stderr);
    let mut lines = stderr.lines();
    assert_eq!(
        lines.next(),
        Some(
            "WARNING: Unknown environment 'staging'; falling back to 'dev'. Valid: ('dev', 'prod', 'test')"
        )
    );
    assert!(
        stderr.contains("Invalid -e format: 'badtext' (expected KEY=VALUE)"),
        "{stderr}"
    );
}

/// A `CIRCUITRY_MODEL` environment overlay outranks both the config
/// file's own `default_model` and `SANE_DEFAULTS` (issue #431's run-
/// wiring step 1: `SANE_DEFAULTS`, the named file deep-merged on top,
/// then `CIRCUITRY_*` env overlays) -- observed through `runtime.
/// effective_settings.model` in `--out`, written even for this
/// document's own structural failure (which happens after that field
/// is set, run-wiring step 14).
#[test]
fn a_circuitry_env_overlay_outranks_the_config_files_own_default_model() {
    let home = TempHome::new("env-overlay");
    let config = home.config(r#"{"default_model": "from-config-file"}"#);
    let doc = home.path.join("doc.yml");
    fs::write(&doc, "{}\n").unwrap();
    let out = home.path.join("out.json");
    let mut cmd = Command::new(bin());
    only_home(&mut cmd, &home.path);
    cmd.env("PATH", env::var("PATH").unwrap_or_default());
    cmd.env("CIRCUITRY_MODEL", "from-env-overlay");
    let output = cmd
        .args([
            config.to_str().unwrap(),
            doc.to_str().unwrap(),
            "--out",
            out.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    let state: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&out).unwrap()).unwrap();
    assert_eq!(
        state["runtime"]["effective_settings"]["model"],
        "from-env-overlay"
    );
    assert_eq!(
        state["runtime"]["effective_settings"]["sources"]["model"],
        "config"
    );
}

/// A run that succeeds its document check but fails at run time
/// ([`FAILURE_DOC`]) with no `--out` at all: on failure, stdout always
/// carries the JSON payload regardless of `--out` (issue #431's "CLI
/// output" decision) -- `state_out` is `null` since none was given.
#[test]
fn a_failure_with_no_out_flag_still_prints_the_json_payload_on_stdout() {
    let (mut cmd, home) = command("no-out-failure");
    let config = home.config("{}");
    let doc = home.path.join("doc.yml");
    fs::write(&doc, FAILURE_DOC).unwrap();
    let output = cmd
        .args([config.to_str().unwrap(), doc.to_str().unwrap()])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    let stdout = String::from_utf8_lossy(&output.stdout);
    let payload: serde_json::Value = serde_json::from_str(&stdout).expect("JSON on stdout");
    assert_eq!(payload["ok"], false);
    assert_eq!(payload["state_out"], serde_json::Value::Null);
    assert!(!payload["error"].as_str().unwrap().is_empty());
}

/// A profile's own `out:` (DESIGN §6.11), with no `--out` flag at all,
/// is where `cof run` actually writes the state (`main.rs:710`'s
/// `effective_out_path` falls back to `RunResult::out_path`) -- and
/// `runtime.effective_settings.out` in that written file must name the
/// same path, not `null` (PR #497): Python's own
/// `effective_settings` always records whichever of `--out`/profile/
/// default actually applies (`cli/runtime_shim.py:708`), never only a
/// literal `--out` flag. Checked directly against a real `cof run
/// --profile p` with no `--out`, a profile naming the same `out:` path,
/// and an equivalent failing document: it writes its state to that
/// path and records `"sources": {"out": "profile", ...}` with
/// `"effective_settings": {"out": "<that path>", ...}` there -- never
/// `null` -- exactly this test's own two assertions below.
#[test]
fn a_profiles_out_is_both_written_to_and_recorded_with_no_out_flag() {
    let (mut cmd, home) = command("profile-out-no-flag");
    let config = home.config("{}");
    let doc = home.path.join("doc.yml");
    fs::write(&doc, FAILURE_DOC).unwrap();
    let profile_out = home.path.join("profile-out.json");
    let profile = home.path.join("p.yml");
    fs::write(
        &profile,
        format!("out: {}\n", profile_out.to_str().unwrap()),
    )
    .unwrap();
    let output = cmd
        .args([
            config.to_str().unwrap(),
            doc.to_str().unwrap(),
            "--profile",
            profile.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    let stdout = String::from_utf8_lossy(&output.stdout);
    let payload: serde_json::Value = serde_json::from_str(&stdout).expect("JSON on stdout");
    assert_eq!(
        payload["state_out"].as_str().unwrap(),
        profile_out.to_str().unwrap()
    );
    let state: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&profile_out).unwrap()).unwrap();
    assert_eq!(
        state["runtime"]["effective_settings"]["out"]
            .as_str()
            .unwrap(),
        profile_out.to_str().unwrap()
    );
    assert_eq!(
        state["runtime"]["effective_settings"]["sources"]["out"],
        "profile"
    );
}

/// A profile's own `persistence:` block (DESIGN §6.11) reaches the
/// same preview refusal as a document/config-level `runtime.
/// persistence` (issue #431's "Out of scope": persistence isn't built
/// in this milestone at all) -- the profile-layered merge
/// (`effective_settings_with_profile`'s own `persistence` tier)
/// reaches `persistence_is_configured` exactly like every other
/// source, so this refuses up front, no files written, the same as
/// the unconditional (no-profile) case.
#[test]
fn a_profiles_persistence_block_is_refused_with_no_files_written() {
    let (mut cmd, home) = command("profile-persistence-refusal");
    let config = home.config("{}");
    let doc = home.path.join("doc.yml");
    fs::write(&doc, "effects: []\n").unwrap();
    let persisted = home.path.join("state.jsonl");
    let profile = home.path.join("p.yml");
    fs::write(
        &profile,
        format!(
            "persistence:\n  backend: jsonl-file\n  path: {}\n",
            persisted.to_str().unwrap()
        ),
    )
    .unwrap();
    let out = home.path.join("out.json");
    let output = cmd
        .args([
            config.to_str().unwrap(),
            doc.to_str().unwrap(),
            "--profile",
            profile.to_str().unwrap(),
            "--out",
            out.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    let payload: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let error = payload["error"].as_str().unwrap();
    assert!(
        error.contains(electricity_bytecode::PREVIEW_MARKER),
        "{error}"
    );
    assert!(error.contains("runtime.persistence"), "{error}");
    assert!(!out.exists());
    assert!(!persisted.exists());
}

/// A failure *before* effective settings is ever resolved (the
/// document's own structural check, step 5 -- document loading, then
/// the allowlist check, both run before a `--profile` is even parsed)
/// reports only the plain `--out`: a loaded profile's own `out:`
/// (DESIGN §6.11) is irrelevant here because the profile is never
/// reached at all, matching DESIGN §6.11's "a profile failure's `--out`
/// is the plain `--out` only" (`lib.rs`'s own `resolved_out_path` doc
/// comment) -- this is the same rule one step earlier, for a failure
/// that never even gets as far as loading the profile.
#[test]
fn a_failure_before_the_profile_is_ever_loaded_writes_only_the_plain_out_flag() {
    let (mut cmd, home) = command("failure-before-profile-load");
    let config = home.config("{}");
    let doc = home.path.join("doc.yml");
    fs::write(&doc, "").unwrap();
    let profile_out = home.path.join("profile-out.json");
    let profile = home.path.join("p.yml");
    fs::write(
        &profile,
        format!("out: {}\n", profile_out.to_str().unwrap()),
    )
    .unwrap();
    let plain_out = home.path.join("plain-out.json");
    let output = cmd
        .args([
            config.to_str().unwrap(),
            doc.to_str().unwrap(),
            "--profile",
            profile.to_str().unwrap(),
            "--out",
            plain_out.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    let payload: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        payload["state_out"].as_str().unwrap(),
        plain_out.to_str().unwrap()
    );
    assert!(plain_out.exists());
    assert!(!profile_out.exists());
}

/// Issue #778's own step 5: a `$defs` chain of 10000 single-hop
/// `$ref`s in a `prompt` effect's own `schema:` is refused at compile
/// time now, well under 200 hops -- `core/compiler.py`'s own match on
/// `cof run`, confirmed directly. This replaces the
/// regression this test used to cover (the same chain used to
/// overflow electricity's real main-thread native stack before
/// `validate_prompt_schema` moved to a dedicated large-stack thread);
/// a schema refused at compile time never reaches that function with
/// a real instance at all, so main-thread stack safety for a chain
/// this long is no longer something a real document can exercise --
/// `ref_chain_stack_safety.rs`'s own tests keep pinning that lower-
/// level guarantee directly.
#[test]
fn a_ten_thousand_hop_ref_chain_in_a_prompt_schema_is_refused_at_compile_time() {
    let (mut cmd, home) = command("ref-chain-10000");
    let mut defs = serde_json::Map::new();
    for i in 0..10000 {
        defs.insert(
            format!("L{i}"),
            serde_json::json!({"$ref": format!("#/$defs/L{}", i + 1)}),
        );
    }
    defs.insert("L10000".to_string(), serde_json::json!({"type": "object"}));
    let schema = serde_json::json!({"$defs": defs, "$ref": "#/$defs/L0"});
    let doc = serde_json::json!({
        "name": "chain",
        "adapter": "scripted",
        "model": "m",
        "effects": [{
            "type": "prompt",
            "name": "c0",
            "prompt_type": "json",
            "on_error": "continue",
            "schema": schema,
            "template": "c0",
        }],
    });
    let doc_path = home.path.join("doc.yml");
    fs::write(&doc_path, serde_json::to_string(&doc).unwrap()).unwrap();
    let replies_path = home.path.join("replies.yml");
    let replies = serde_json::json!({"prime.c0": [{"text": "{}"}]});
    fs::write(&replies_path, serde_json::to_string(&replies).unwrap()).unwrap();
    let config = home.config(
        &serde_json::json!({
            "runtime": {"adapters": {"scripted": {"replies_file": replies_path.to_str().unwrap()}}},
        })
        .to_string(),
    );
    let out = home.path.join("out.json");
    let output = cmd
        .args([
            config.to_str().unwrap(),
            doc_path.to_str().unwrap(),
            "--out",
            out.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    let payload: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        payload["error"].as_str().unwrap(),
        "Prompt 'c0': schema is not a valid JSON Schema: \
         $ref chain is too long (limit 200 consecutive references)"
    );
    assert!(out.exists());
}

/// `electricity run <doc>` (issue #728): the same document the legacy
/// positional form runs, with `--config` given explicitly, succeeds
/// with the same stdout contract (no `--out`: the state JSON on
/// stdout).
#[test]
fn run_subcommand_with_an_explicit_config_succeeds() {
    let (mut cmd, home) = command("run-sub-explicit-config");
    let config = home.config("{}");
    let doc = home.path.join("doc.yml");
    fs::write(&doc, "effects: []\n").unwrap();
    let output = cmd
        .args([
            "run",
            doc.to_str().unwrap(),
            "--config",
            config.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(0), "{:?}", output.stderr);
    let payload: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(payload["input"].is_object());
}

/// A document whose own path resolves inside the library cache
/// directory is gated on capability consent exactly as a library-name
/// run would be (issue #337's own anti-bypass rule, ported for issue
/// #728) -- refused with `cof`'s own text and exit code with no
/// `--allow-capabilities`, then allowed once it covers what the
/// document needs.
#[test]
fn run_subcommand_refuses_a_shell_document_inside_the_library_cache_path() {
    let (mut cmd, home) = command("run-sub-cache-path-refused");
    let cache_dir = home.path.join("cache");
    let library_dir = cache_dir.join("circuitry").join("library").join("src");
    fs::create_dir_all(&library_dir).unwrap();
    let doc = library_dir.join("doc.yml");
    fs::write(
        &doc,
        "effects:\n  - name: ok\n    type: tool\n    provider: shell\n    \
         params: {command: 'true', allowed_commands: ['true']}\n",
    )
    .unwrap();
    let config = home.config("{}");
    cmd.env("XDG_CACHE_HOME", &cache_dir);
    let output = cmd
        .args([
            "run",
            doc.to_str().unwrap(),
            "--config",
            config.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1), "{:?}", output.stderr);
    let payload: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let error = payload["error"].as_str().unwrap();
    // The label is the path exactly as given on the command line, not
    // resolved/canonicalized -- matching `cof run`'s own
    // `str(orchestration_path)` (the `is_cache_path` *check* resolves
    // symlinks to find the cache directory; the refusal's own label
    // does not).
    assert_eq!(
        error,
        format!(
            "'{}' needs capabilities nobody has consented to: shell. Run `cof trust {}` to \
             review and approve it, or pass `--allow-capabilities shell` for a scripted/CI \
             run.",
            doc.display(),
            quoted(&doc),
        )
    );
}

/// Same document and cache path as above, this time with
/// `--allow-capabilities shell` -- the run proceeds, and the installed
/// ceiling (`runtime.effective_settings.runtime._capability_ceiling`)
/// records what was actually consented, sorted, matching `cof run`'s
/// own `install_capability_ceiling`.
#[test]
fn run_subcommand_allows_a_shell_document_inside_the_library_cache_path_with_allow_capabilities() {
    let (mut cmd, home) = command("run-sub-cache-path-allowed");
    let cache_dir = home.path.join("cache");
    let library_dir = cache_dir.join("circuitry").join("library").join("src");
    fs::create_dir_all(&library_dir).unwrap();
    let doc = library_dir.join("doc.yml");
    fs::write(
        &doc,
        "effects:\n  - name: ok\n    type: tool\n    provider: shell\n    \
         params: {command: 'true', allowed_commands: ['true']}\n",
    )
    .unwrap();
    let config = home.config("{}");
    cmd.env("XDG_CACHE_HOME", &cache_dir);
    let output = cmd
        .args([
            "run",
            doc.to_str().unwrap(),
            "--config",
            config.to_str().unwrap(),
            "--allow-capabilities",
            "shell",
        ])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(0), "{:?}", output.stderr);
    let state: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        state["prime"]["ok"]["meta"]["error"],
        serde_json::Value::Null
    );
    // Its templates can read this, so nothing of the user's settings is here.
    assert_eq!(
        state["runtime"]["effective_settings"]["runtime"],
        serde_json::json!({})
    );
}

/// A `mode: decision` condition in a cached library document needs the
/// consent the `systemone` tool needs (issue #1000): refused without it, and
/// asked for by the same capabilities.
#[test]
fn run_subcommand_refuses_a_decision_condition_inside_the_library_cache_path_as_its_tool() {
    let refusal = |tag: &str, effect: &str| {
        let (mut cmd, home) = command(tag);
        let cache_dir = home.path.join("cache");
        let library_dir = cache_dir.join("circuitry").join("library").join("src");
        fs::create_dir_all(&library_dir).unwrap();
        let doc = library_dir.join("doc.yml");
        fs::write(&doc, format!("effects:\n  - {effect}\n")).unwrap();
        let config = home.config("{}");
        cmd.env("XDG_CACHE_HOME", &cache_dir);
        let output = cmd
            .args([
                "run",
                doc.to_str().unwrap(),
                "--config",
                config.to_str().unwrap(),
            ])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1), "{:?}", output.stderr);
        let payload: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        let error = payload["error"].as_str().unwrap();
        error.replace(doc.to_str().unwrap(), "<doc>")
    };
    let tool = refusal(
        "run-sub-cache-path-systemone",
        "{type: tool, name: gate, provider: systemone, params: {model: m, state: x, \
         questions: {q: {type: noul, instructions: 'Is it?'}}}}",
    );
    assert!(
        tool.starts_with("'<doc>' needs capabilities nobody has consented to: "),
        "{tool}"
    );
    let ask = "{mode: decision, model: m, question: 'Is it?', state: x}";
    let step = "{type: yield, name: step, template: x}";
    assert_eq!(
        refusal(
            "run-sub-cache-path-decision-if",
            &format!("{{type: if, name: gate, if: {ask}, then: [{step}]}}"),
        ),
        tool
    );
    assert_eq!(
        refusal(
            "run-sub-cache-path-decision-while",
            &format!("{{type: loop, name: gate, max_iterations: 1, while: {ask}, body: [{step}]}}"),
        ),
        tool
    );
}

/// A path run *outside* the library cache directory is never gated,
/// `--allow-capabilities` or not (every other test above already runs
/// a `shell` document this way without it) -- `_capability_ceiling` is
/// absent, not an empty list, the same as before issue #728's own
/// cache-path gate existed at all.
#[test]
fn run_subcommand_installs_no_capability_ceiling_outside_the_cache_path() {
    let (mut cmd, home) = command("run-sub-no-cache-path-ceiling");
    let doc = home.path.join("doc.yml");
    fs::write(
        &doc,
        "effects:\n  - name: ok\n    type: tool\n    provider: shell\n    \
         params: {command: 'true', allowed_commands: ['true']}\n",
    )
    .unwrap();
    let config = home.config("{}");
    let output = cmd
        .args([
            "run",
            doc.to_str().unwrap(),
            "--config",
            config.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(0), "{:?}", output.stderr);
    let state: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(
        state["runtime"]["effective_settings"]["runtime"]
            .get("_capability_ceiling")
            .is_none()
    );
}

/// `--allow-capabilities`/`--adapter`/`--quiet` (issue #728): all three
/// parse and don't themselves change an ordinary run's outcome.
#[test]
fn run_subcommand_accepts_allow_capabilities_adapter_and_quiet() {
    let (mut cmd, home) = command("run-sub-new-flags");
    let config = home.config("{}");
    let doc = home.path.join("doc.yml");
    fs::write(&doc, "effects: []\n").unwrap();
    let output = cmd
        .args([
            "run",
            doc.to_str().unwrap(),
            "--config",
            config.to_str().unwrap(),
            "--allow-capabilities",
            "shell,network",
            "--adapter",
            "claude_code",
            "--quiet",
        ])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(0), "{:?}", output.stderr);
    // `--adapter` actually ranked as the `cli` source, beating the
    // config's own `default_adapter` ("ollama", `SANE_DEFAULTS`) --
    // not merely parsed and dropped.
    let state: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        state["runtime"]["effective_settings"]["adapter"],
        "claude_code"
    );
    assert_eq!(
        state["runtime"]["effective_settings"]["sources"]["adapter"],
        "cli"
    );
}

/// `--model` (issue #1178), under `run` and in the older form without it.
#[test]
fn a_model_on_the_command_line_beats_the_documents_own() {
    let (_, home) = command("run-model");
    let config = home.config("{}");
    let doc = home.path.join("doc.yml");
    fs::write(&doc, "model: own\neffects: []\n").unwrap();
    let (doc, config) = (doc.to_str().unwrap(), config.to_str().unwrap());
    for args in [
        ["run", doc, "--config", config, "--model=chosen"],
        [config, doc, "--quiet", "--model", "chosen"],
    ] {
        let (mut cmd, _home) = command("run-model-form");
        let output = cmd.args(args).output().unwrap();
        assert_eq!(output.status.code(), Some(0), "{:?}", output.stderr);
        let state: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        let settings = &state["runtime"]["effective_settings"];
        assert_eq!(settings["model"], "chosen");
        assert_eq!(settings["sources"]["model"], "cli");
    }
}

/// `electricity run` with no orchestration positional (issue #728):
/// `cof run`'s own "Missing orchestration" text, on stdout, exit 1 --
/// not a usage error (exit 2), since the positional stands in for
/// `--last` there (not implemented here -- #727's own scope).
#[test]
fn run_subcommand_with_no_orchestration_fails_with_cofs_own_text_and_exit_one() {
    let (mut cmd, home) = command("run-sub-missing-orchestration");
    let config = home.config("{}");
    let output = cmd
        .args(["run", "--config", config.to_str().unwrap()])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(
        stdout,
        "Error: Missing orchestration. Use --last or provide a path/name.\n"
    );
}

/// `--resume last` with no `--state <file>` and no stash at all (issue
/// #760): `cof run`'s own `_resolve_resume_state` fails this with a
/// `typer.BadParameter` the caller re-raises as `typer.Exit(code=1)` --
/// a pre-run refusal, exit 1, writing no `--out` at all, never a raw
/// CLI usage error (exit 2). `command()`'s own sandboxed `HOME` has no
/// `.config/circuitry/last-run.json` of its own, so this is "no
/// previous run", not one of `--resume last`'s other refusals.
#[test]
fn run_subcommand_resume_last_with_no_state_is_refused_with_exit_one_and_writes_nothing() {
    let (mut cmd, home) = command("run-sub-resume-last-no-state");
    let config = home.config("{}");
    let doc = home.path.join("doc.yml");
    fs::write(&doc, FAILURE_DOC).unwrap();
    let out = home.path.join("out.json");
    let output = cmd
        .args([
            "run",
            doc.to_str().unwrap(),
            "--config",
            config.to_str().unwrap(),
            "--resume",
            "last",
            "--out",
            out.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stderr.is_empty(), "{:?}", output.stderr);
    let payload: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let error = payload["error"].as_str().unwrap();
    assert!(error.contains("No previous run found"), "{error}");
    assert!(!out.exists());
}

/// `--resume <run-id>` with no `--state <file>` (issue #727): cof's own
/// run-id lookup needs `runtime.persistence`, which stays refused on
/// electricity -- refused the same way as `--resume last` above, not a
/// usage error either.
#[test]
fn run_subcommand_resume_run_id_with_no_state_is_refused_with_exit_one_and_writes_nothing() {
    let (mut cmd, home) = command("run-sub-resume-run-id-no-state");
    let config = home.config("{}");
    let doc = home.path.join("doc.yml");
    fs::write(&doc, FAILURE_DOC).unwrap();
    let out = home.path.join("out.json");
    let output = cmd
        .args([
            "run",
            doc.to_str().unwrap(),
            "--config",
            config.to_str().unwrap(),
            "--resume",
            "01234567-89ab-cdef-0123-456789abcdef",
            "--out",
            out.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stderr.is_empty(), "{:?}", output.stderr);
    let payload: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let error = payload["error"].as_str().unwrap();
    assert!(error.contains("runtime.persistence"), "{error}");
    assert!(error.contains("--state <file>"), "{error}");
    assert!(!out.exists());
}

/// `cli/app.py::run_cmd`'s own `_print_run_warnings(cfg.resolution_
/// warnings())` runs between "Orchestration not found" and its own
/// `Tip: ...` line -- a discovered-but-skipped project config's
/// warning must still reach stderr when the run ends this early, not
/// only on one that gets far enough to reach the ordinary
/// `print_stderr_contract` copy of the same text.
#[test]
fn run_subcommand_still_prints_a_config_warning_when_the_orchestration_is_not_found() {
    let (mut cmd, home) = command("run-sub-missing-doc-config-warning");
    let cwd = home.path.join("cwd");
    fs::create_dir_all(&cwd).unwrap();
    fs::write(
        cwd.join("circuitry.config.json"),
        r#"{"default_model": "from-project"}"#,
    )
    .unwrap();
    let output = cmd
        .current_dir(&cwd)
        .args(["run", "no-such-doc.yml"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(stdout, "Error: Orchestration not found: no-such-doc.yml\n");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("Warning: Skipped project config"),
        "{stderr}"
    );
    assert!(stderr.contains("not trusted"), "{stderr}");
}

/// Config discovery (issue #728): with no `--config`, `CIRCUITRY_CONFIG`
/// is honored, same order as `cli/config.py::resolve_config`.
#[test]
fn run_subcommand_discovers_config_via_circuitry_config_env_var() {
    let (mut cmd, home) = command("run-sub-circuitry-config-env");
    let config = home.config(r#"{"default_model": "from-env-var"}"#);
    let doc = home.path.join("doc.yml");
    fs::write(&doc, "effects: []\n").unwrap();
    cmd.env("CIRCUITRY_CONFIG", config.to_str().unwrap());
    let output = cmd.args(["run", doc.to_str().unwrap()]).output().unwrap();
    assert_eq!(output.status.code(), Some(0), "{:?}", output.stderr);
    // Not just the exit code -- the discovered file's own setting must
    // actually have been applied, not merely ignored without failing.
    let state: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        state["runtime"]["effective_settings"]["model"],
        "from-env-var"
    );
}

/// A discovered project config (`circuitry.config.json` in the working
/// directory) with no trust store entry and no
/// `CIRCUITRY_TRUST_PROJECT_CONFIG` is skipped, with the same warning
/// text `cli/config_trust.py::ProjectConfigStatus.skip_warning` writes
/// (issue #728's config-discovery branch). The run still succeeds (the
/// built-in defaults apply instead).
#[test]
fn run_subcommand_skips_an_untrusted_discovered_project_config() {
    let (mut cmd, home) = command("run-sub-untrusted-project-config");
    let cwd = home.path.join("cwd");
    fs::create_dir_all(&cwd).unwrap();
    let project_config = cwd.join("circuitry.config.json");
    fs::write(&project_config, r#"{"default_model": "from-project"}"#).unwrap();
    let doc = cwd.join("doc.yml");
    fs::write(&doc, "effects: []\n").unwrap();
    let output = cmd
        .current_dir(&cwd)
        .args(["run", "doc.yml"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(0), "{:?}", output.stderr);
    let stderr = String::from_utf8_lossy(&output.stderr);
    // `std::env::current_dir()` inside the child resolves any symlink
    // in the path (e.g. macOS's `/var` -> `/private/var`), so the
    // message's own path is compared against the canonicalized form,
    // not the possibly-unresolved one this test built *cwd* from.
    // (Windows leaves it as it was given.)
    let resolved = match cfg!(windows) {
        true => project_config,
        false => fs::canonicalize(&project_config).unwrap(),
    };
    let expected = format!(
        "Skipped project config {}: it is not trusted, so none of its settings apply. Review \
         it, then run `cof trust {}` to apply it.",
        resolved.display(),
        quoted(&resolved),
    );
    assert!(stderr.contains(&expected), "{stderr}");
    // The skip isn't merely reported -- the skipped file's setting must
    // not have been applied either; the built-in default model stands.
    let state: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_ne!(
        state["runtime"]["effective_settings"]["model"],
        "from-project"
    );
}

/// `CIRCUITRY_TRUST_PROJECT_CONFIG` (issue #728's config-discovery
/// branch) trusts a discovered project config with no store entry at
/// all, and so it applies silently (no skip warning).
#[test]
fn run_subcommand_env_var_trusts_a_discovered_project_config() {
    let (mut cmd, home) = command("run-sub-env-trusted-project-config");
    let cwd = home.path.join("cwd");
    fs::create_dir_all(&cwd).unwrap();
    fs::write(
        cwd.join("circuitry.config.json"),
        r#"{"default_model": "from-project"}"#,
    )
    .unwrap();
    let doc = cwd.join("doc.yml");
    fs::write(&doc, "effects: []\n").unwrap();
    cmd.env("CIRCUITRY_TRUST_PROJECT_CONFIG", "1");
    let output = cmd
        .current_dir(&cwd)
        .args(["run", "doc.yml"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(0), "{:?}", output.stderr);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!stderr.contains("Skipped project config"), "{stderr}");
    // Trusted, not just unreported-as-skipped -- the project config's
    // own setting was actually applied.
    let state: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        state["runtime"]["effective_settings"]["model"],
        "from-project"
    );
}

/// `electricity run <doc> --bogus` (issue #728): an unknown option
/// under the new subcommand is still a usage error, exit 2, with the
/// same `Error: No such option: --bogus` core `cof run` itself prints
/// (inside its own Rich panel -- DESIGN.md's own row on why the rest
/// of that panel isn't reproduced).
#[test]
fn run_subcommand_unknown_flag_is_a_usage_error() {
    let (mut cmd, home) = command("run-sub-unknown-flag");
    let doc = home.path.join("doc.yml");
    fs::write(&doc, "effects: []\n").unwrap();
    let output = cmd
        .args(["run", doc.to_str().unwrap(), "--bogus"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("Error: No such option: --bogus"),
        "stderr: {stderr}"
    );
}

/// `cof run` has no `-V`/`--version`/`-h` of its own -- each is itself
/// an unrecognized option there, unlike the legacy form (issue #728).
#[test]
fn run_subcommand_rejects_short_version_and_help_flags() {
    for flag in ["-V", "--version", "-h"] {
        let (mut cmd, home) = command(&format!("run-sub-no-{}", flag.trim_start_matches('-')));
        let doc = home.path.join("doc.yml");
        fs::write(&doc, "effects: []\n").unwrap();
        let output = cmd
            .args(["run", doc.to_str().unwrap(), flag])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2), "{flag}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains(&format!("Error: No such option: {flag}")),
            "{flag} stderr: {stderr}"
        );
    }
}

/// `-c`/`-o` are `cof run`'s own short aliases for `--config`/`--out`.
#[test]
fn run_subcommand_accepts_short_config_and_out_aliases() {
    let (mut cmd, home) = command("run-sub-short-aliases");
    let doc = home.path.join("doc.yml");
    fs::write(&doc, "effects: []\n").unwrap();
    let config = home.config("{}");
    let out = home.path.join("out.json");
    let output = cmd
        .args([
            "run",
            doc.to_str().unwrap(),
            "-c",
            config.to_str().unwrap(),
            "-o",
            out.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(out.exists(), "status: {:?}", output.status);
}

/// `-s` is `--state`'s own short alias (issue #727), matching cof's.
#[test]
fn run_subcommand_accepts_short_state_alias() {
    let (mut cmd, home) = command("run-sub-short-state-alias");
    let doc = home.path.join("doc.yml");
    fs::write(
        &doc,
        "effects:\n  - name: a\n    type: tool\n    provider: uuid\n",
    )
    .unwrap();
    let config = home.config("{}");
    let out = home.path.join("out.json");
    let first = cmd
        .args([
            "run",
            doc.to_str().unwrap(),
            "--config",
            config.to_str().unwrap(),
            "--out",
            out.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(first.status.code(), Some(0), "{:?}", first.stderr);
    let saved_a = {
        let state: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&out).unwrap()).unwrap();
        state["prime"]["a"]["value"].clone()
    };

    let mut cmd2 = Command::new(bin());
    only_home(&mut cmd2, &home.path);
    cmd2.env("PATH", env::var("PATH").unwrap_or_default());
    let resumed_out = home.path.join("resumed.json");
    let second = cmd2
        .args([
            "run",
            doc.to_str().unwrap(),
            "--config",
            config.to_str().unwrap(),
            "-s",
            out.to_str().unwrap(),
            "--resume",
            "state",
            "-o",
            resumed_out.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(second.status.code(), Some(0), "{:?}", second.stderr);
    let resumed: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&resumed_out).unwrap()).unwrap();
    assert_eq!(
        resumed["prime"]["a"]["value"], saved_a,
        "-s named the same state file --state would -- the already-finished effect was skipped"
    );
}

/// DESIGN.md §6.8: `--resume` with no explicit `--out` of its own
/// defaults `--out` to the `--state` file itself -- so a resumed run
/// writes back to the exact file it resumed from, with no `--out` on
/// the command line at all.
#[test]
fn run_subcommand_resume_with_no_out_writes_back_to_the_state_file() {
    let (mut cmd, home) = command("run-sub-resume-out-default");
    let doc = home.path.join("doc.yml");
    fs::write(
        &doc,
        "effects:\n  - name: a\n    type: tool\n    provider: uuid\n",
    )
    .unwrap();
    let config = home.config("{}");
    let state_path = home.path.join("state.json");
    let first = cmd
        .args([
            "run",
            doc.to_str().unwrap(),
            "--config",
            config.to_str().unwrap(),
            "--out",
            state_path.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(first.status.code(), Some(0), "{:?}", first.stderr);
    let first_mtime = fs::metadata(&state_path).unwrap().modified().unwrap();

    let mut cmd2 = Command::new(bin());
    only_home(&mut cmd2, &home.path);
    cmd2.env("PATH", env::var("PATH").unwrap_or_default());
    let second = cmd2
        .args([
            "run",
            doc.to_str().unwrap(),
            "--config",
            config.to_str().unwrap(),
            "--state",
            state_path.to_str().unwrap(),
            "--resume",
            "state",
        ])
        .output()
        .unwrap();
    assert_eq!(second.status.code(), Some(0), "{:?}", second.stderr);
    // No --out at all, and yet stdout names the file --state itself named:
    // that is where the final state went (a run that saves none would print
    // it there instead).
    let printed: serde_json::Value = serde_json::from_slice(&second.stdout).unwrap();
    assert_eq!(printed["ok"], true);
    assert_eq!(printed["state_out"], state_path.to_str().unwrap());
    let second_mtime = fs::metadata(&state_path).unwrap().modified().unwrap();
    assert!(
        second_mtime >= first_mtime,
        "the --state file was never written back to"
    );
    let state: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&state_path).unwrap()).unwrap();
    assert!(state["prime"]["a"]["meta"]["completed_at"].is_string());
}

/// `--last` stash path, beside the global config (issue #760).
fn last_run_path(home: &std::path::Path) -> PathBuf {
    home.join(".config").join("circuitry").join("last-run.json")
}

/// Every ordinary run writes the stash (issue #760) -- success or
/// failure, and with the same shape `cof run`'s own `_save_last_run`
/// writes: the orchestration path as given, the redacted `-e` list,
/// and a flag this engine has no equivalent of (`tail`) still present
/// as `false`, not simply absent.
#[test]
fn run_subcommand_writes_the_last_run_stash_with_cofs_own_shape() {
    let (mut cmd, home) = command("run-sub-last-stash-write");
    let config = home.config("{}");
    let doc = home.path.join("doc.yml");
    fs::write(&doc, FAILURE_DOC).unwrap();
    let out = home.path.join("out.json");
    let output = cmd
        .args([
            "run",
            doc.to_str().unwrap(),
            "--config",
            config.to_str().unwrap(),
            "-e",
            "name=World",
            "-e",
            "OPENAI_API_KEY=sk-test-1234567890abcdef1234567890abcdef",
            "--out",
            out.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1), "{:?}", output.stderr);

    let stash_path = last_run_path(&home.path);
    let stash: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&stash_path).unwrap()).unwrap();
    assert_eq!(stash["orchestration"], doc.to_str().unwrap());
    assert_eq!(stash["out"], out.to_str().unwrap());
    assert_eq!(stash["trust_document"], true);
    assert_eq!(stash["remote_library_source"], false);
    assert_eq!(stash["tail"], false);
    assert_eq!(stash["print_state"], false);
    let env_vars = stash["env_vars"].as_array().unwrap();
    assert_eq!(env_vars[0], "name=World");
    // The secret-shaped value is redacted before the stash ever reaches
    // disk -- the raw value never appears anywhere in the file.
    assert_eq!(env_vars[1], "OPENAI_API_KEY=***REDACTED***");
    let raw = fs::read_to_string(&stash_path).unwrap();
    assert!(!raw.contains("sk-test-1234567890abcdef1234567890abcdef"));
}

/// `--last` replays the stashed run's own arguments, and never
/// rewrites the stash it just read (issue #760) -- a replay is not
/// itself a new "last run" to remember.
#[test]
fn run_subcommand_last_replays_without_rewriting_the_stash() {
    let (mut cmd, home) = command("run-sub-last-replay");
    let config = home.config("{}");
    let doc = home.path.join("doc.yml");
    fs::write(
        &doc,
        "interface:\n  inputs:\n    name: {type: string, default: 'none'}\n\
         effects:\n  - name: a\n    type: tool\n    provider: uuid\n",
    )
    .unwrap();
    let out = home.path.join("out.json");
    let first = cmd
        .args([
            "run",
            doc.to_str().unwrap(),
            "--config",
            config.to_str().unwrap(),
            "-e",
            "name=World",
            "--out",
            out.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(first.status.code(), Some(0), "{:?}", first.stderr);

    let stash_path = last_run_path(&home.path);
    let stash_before = fs::read_to_string(&stash_path).unwrap();

    let mut cmd2 = Command::new(bin());
    only_home(&mut cmd2, &home.path);
    cmd2.env("PATH", env::var("PATH").unwrap_or_default());
    let replayed = cmd2.args(["run", "--last"]).output().unwrap();
    assert_eq!(replayed.status.code(), Some(0), "{:?}", replayed.stderr);

    let state: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&out).unwrap()).unwrap();
    assert_eq!(state["input"]["name"], "World");
    assert_eq!(fs::read_to_string(&stash_path).unwrap(), stash_before);
}

/// `--last` with no stash at all fails the same way a real `cof run
/// --last` does: a usage error (exit 2), not the exit-1 plain-text
/// shape every other `--resume`/`--last` refusal in this file uses
/// (confirmed directly against a real `cof run --last`, issue #760).
#[test]
fn run_subcommand_last_with_no_stash_is_a_usage_error() {
    let (mut cmd, _home) = command("run-sub-last-no-stash");
    let output = cmd.args(["run", "--last"]).output().unwrap();
    assert_eq!(output.status.code(), Some(2), "{:?}", output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("No previous run found. Run an orchestration first."),
        "{stderr}"
    );
}

/// A stash whose `-e` values were redacted (a credential-shaped value
/// from an earlier run) refuses to replay via `--last` rather than
/// sending the literal redaction marker as a real value (issue #760).
#[test]
fn run_subcommand_last_refuses_a_stash_with_redacted_secrets() {
    let (mut cmd, home) = command("run-sub-last-redacted");
    let doc = home.path.join("doc.yml");
    fs::write(&doc, FAILURE_DOC).unwrap();
    let stash_dir = home.path.join(".config").join("circuitry");
    fs::create_dir_all(&stash_dir).unwrap();
    fs::write(
        stash_dir.join("last-run.json"),
        serde_json::json!({
            "orchestration": doc.to_str().unwrap(),
            "env_vars": ["OPENAI_API_KEY=***REDACTED***"],
        })
        .to_string(),
    )
    .unwrap();
    let output = cmd.args(["run", "--last"]).output().unwrap();
    assert_eq!(output.status.code(), Some(1), "{:?}", output.stderr);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.starts_with("Error: previous run included redacted secrets in -e values.\n"),
        "{stdout}"
    );
}

/// Same refusal, but for the marker embedded in a URL-shaped value's
/// own query string (a stashed `-e url=...?token=...`), not a bare
/// `=***REDACTED***` suffix.
#[test]
fn run_subcommand_last_refuses_a_stash_with_a_redacted_url_query_value() {
    let (mut cmd, home) = command("run-sub-last-redacted-url-query");
    let doc = home.path.join("doc.yml");
    fs::write(&doc, FAILURE_DOC).unwrap();
    let stash_dir = home.path.join(".config").join("circuitry");
    fs::create_dir_all(&stash_dir).unwrap();
    fs::write(
        stash_dir.join("last-run.json"),
        serde_json::json!({
            "orchestration": doc.to_str().unwrap(),
            "env_vars": ["url=https://h/?token=***REDACTED***"],
        })
        .to_string(),
    )
    .unwrap();
    let output = cmd.args(["run", "--last"]).output().unwrap();
    assert_eq!(output.status.code(), Some(1), "{:?}", output.stderr);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.starts_with("Error: previous run included redacted secrets in -e values.\n"),
        "{stdout}"
    );
}

/// The legacy form's own first positional already is the config path
/// -- `--config`/`-c` there is rejected as redundant rather than
/// silently ignored (issue #728).
#[test]
fn legacy_form_rejects_an_explicit_config_flag() {
    let (mut cmd, home) = command("legacy-rejects-config-flag");
    let config = home.config("{}");
    let doc = home.path.join("doc.yml");
    fs::write(&doc, "effects: []\n").unwrap();
    let output = cmd
        .args([
            config.to_str().unwrap(),
            doc.to_str().unwrap(),
            "--config",
            config.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
}

/// `--help`'s own usage text names every option `electricity run`
/// accepts (issue #728) -- ties the help text to the actual parser the
/// way `usage_text_matches_supported_current_for_every_gated_effect_type`
/// already ties it to `Supported::current()`.
#[test]
fn help_text_names_every_run_subcommand_option() {
    let (mut cmd, _home) = command("help-run-options");
    let output = cmd.arg("--help").output().unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("electricity run [orchestration.yml]"));
    for flag in [
        "--config",
        "--allow-capabilities",
        "--adapter",
        "--model",
        "--label",
        "--quiet",
    ] {
        assert!(stdout.contains(flag), "--help is missing {flag}: {stdout}");
    }
}

/// `name:` in the document, rendered once against this run's inputs
/// (#752, #908): `--out`'s `runtime.last_run.label` and `--events`' own
/// `run_start.label` (right after `orchestration`) both carry it.
#[test]
fn run_subcommand_renders_the_document_name_from_an_input() {
    let (mut cmd, home) = command("run-sub-label-from-input");
    let config = home.config("{}");
    let doc = home.path.join("doc.yml");
    fs::write(
        &doc,
        "name: 'ticket {{input.ticket}}'\n\
         interface:\n  inputs:\n    ticket: {type: string, default: '42'}\n\
         effects:\n  - type: tool\n    name: t\n    provider: json\n    \
         params: {input: '1'}\n",
    )
    .unwrap();
    let out = home.path.join("out.json");
    let events = home.path.join("events.jsonl");
    let output = cmd
        .args([
            "run",
            doc.to_str().unwrap(),
            "--config",
            config.to_str().unwrap(),
            "--out",
            out.to_str().unwrap(),
            "--events",
            events.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(0), "{:?}", output.stderr);
    let state: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&out).unwrap()).unwrap();
    assert_eq!(state["runtime"]["last_run"]["label"], "ticket 42");
    let events_text = fs::read_to_string(&events).unwrap();
    let run_start_line = events_text.lines().next().unwrap();
    let run_start: serde_json::Value = serde_json::from_str(run_start_line).unwrap();
    assert_eq!(run_start["label"], "ticket 42");
    // Checked against the raw line text, not `serde_json::Value`'s own
    // key iteration -- without the `preserve_order` feature (not enabled
    // in this crate's `Cargo.toml`), its `Value::Object` is a sorted
    // map, not insertion order.
    let expected_fragment = "\"orchestration\":\"doc.yml\",\"label\":\"ticket 42\",\"config\":";
    assert!(
        run_start_line.contains(expected_fragment),
        "{run_start_line}"
    );
}

/// `--label` is literal text, never rendered, and wins over the
/// document's own `name:` (#752, #908).
#[test]
fn run_subcommand_label_flag_overrides_the_document_and_is_not_rendered() {
    let (mut cmd, home) = command("run-sub-label-flag-wins");
    let config = home.config("{}");
    let doc = home.path.join("doc.yml");
    fs::write(
        &doc,
        "name: 'from the document'\neffects:\n  - type: tool\n    name: t\n    \
         provider: json\n    params: {input: '1'}\n",
    )
    .unwrap();
    let out = home.path.join("out.json");
    let output = cmd
        .args([
            "run",
            doc.to_str().unwrap(),
            "--config",
            config.to_str().unwrap(),
            "--out",
            out.to_str().unwrap(),
            "--label",
            "{{input.ticket}}",
        ])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(0), "{:?}", output.stderr);
    let state: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&out).unwrap()).unwrap();
    assert_eq!(state["runtime"]["last_run"]["label"], "{{input.ticket}}");
}

/// A missing input renders empty -- no label, no warning (#752).
#[test]
fn run_subcommand_missing_input_is_no_label_no_warning() {
    let (mut cmd, home) = command("run-sub-label-missing-input");
    let config = home.config("{}");
    let doc = home.path.join("doc.yml");
    fs::write(
        &doc,
        "name: '{{input.ticket}}'\neffects:\n  - type: tool\n    name: t\n    \
         provider: json\n    params: {input: '1'}\n",
    )
    .unwrap();
    let out = home.path.join("out.json");
    let output = cmd
        .args([
            "run",
            doc.to_str().unwrap(),
            "--config",
            config.to_str().unwrap(),
            "--out",
            out.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(0), "{:?}", output.stderr);
    assert!(output.stderr.is_empty(), "{:?}", output.stderr);
    let state: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&out).unwrap()).unwrap();
    assert!(state["runtime"]["last_run"].get("label").is_none());
}

/// A malformed `name:` template warns once, on stderr, and the run
/// still succeeds -- the same text `cof run` prints (#752).
#[test]
fn run_subcommand_malformed_name_template_warns_once_and_succeeds() {
    let (mut cmd, home) = command("run-sub-label-malformed");
    let config = home.config("{}");
    let doc = home.path.join("doc.yml");
    fs::write(
        &doc,
        "name: '{{#open'\neffects:\n  - type: tool\n    name: t\n    \
         provider: json\n    params: {input: '1'}\n",
    )
    .unwrap();
    let out = home.path.join("out.json");
    let output = cmd
        .args([
            "run",
            doc.to_str().unwrap(),
            "--config",
            config.to_str().unwrap(),
            "--out",
            out.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(0), "{:?}", output.stderr);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(
        stderr.trim(),
        "Warning: name: malformed Mustache template: unclosed tag at line 1; the run \
         continues without a name."
    );
    let state: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&out).unwrap()).unwrap();
    assert!(state["runtime"]["last_run"].get("label").is_none());
}

/// A non-string `name:` is a structural-check error, same as any
/// other wrong-typed top-level key (#908) -- never a warning.
#[test]
fn run_subcommand_non_string_name_is_a_structural_error() {
    let (mut cmd, home) = command("run-sub-label-non-string");
    let config = home.config("{}");
    let doc = home.path.join("doc.yml");
    fs::write(
        &doc,
        "name: 123\neffects:\n  - type: tool\n    name: t\n    \
         provider: json\n    params: {input: '1'}\n",
    )
    .unwrap();
    let output = cmd
        .args([
            "run",
            doc.to_str().unwrap(),
            "--config",
            config.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1), "{:?}", output.stderr);
    let payload: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        payload["error"],
        "Orchestration validation failed:\n  - name: 123 is not of type 'string'"
    );
}

/// A top-level `label:` is refused at load, saying to use `name:`
/// (#908) -- the same text `cof run` prints.
#[test]
fn run_subcommand_top_level_label_is_refused_saying_to_use_name() {
    let (mut cmd, home) = command("run-sub-label-refused");
    let config = home.config("{}");
    let doc = home.path.join("doc.yml");
    fs::write(
        &doc,
        "label: 'ticket 42'\neffects:\n  - type: tool\n    name: t\n    \
         provider: json\n    params: {input: '1'}\n",
    )
    .unwrap();
    let output = cmd
        .args([
            "run",
            doc.to_str().unwrap(),
            "--config",
            config.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1), "{:?}", output.stderr);
    let payload: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        payload["error"],
        "Orchestration validation failed:\n  - top level: key 'label' is now 'name' — use name: instead."
    );
}

/// Control characters and an overlong label are cleaned the same way
/// `cof run` cleans them (#752).
#[test]
fn run_subcommand_cleans_control_characters_and_overlong_labels() {
    let (mut cmd, home) = command("run-sub-label-control-chars");
    let config = home.config("{}");
    let doc = home.path.join("doc.yml");
    fs::write(
        &doc,
        "name: \"{{input.raw}}\"\n\
         interface:\n  inputs:\n    raw: {type: string, required: true}\n\
         effects:\n  - type: tool\n    name: t\n    provider: json\n    \
         params: {input: '1'}\n",
    )
    .unwrap();
    let out = home.path.join("out.json");
    let raw = format!("a\x1b[31mb\x07c{}", "x".repeat(70));
    let output = cmd
        .args([
            "run",
            doc.to_str().unwrap(),
            "--config",
            config.to_str().unwrap(),
            "--out",
            out.to_str().unwrap(),
            "-e",
            &format!("raw={raw}"),
        ])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(0), "{:?}", output.stderr);
    let state: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&out).unwrap()).unwrap();
    let label = state["runtime"]["last_run"]["label"].as_str().unwrap();
    let expected: String = format!("abc{}", "x".repeat(70)).chars().take(64).collect();
    assert_eq!(label, expected);
    assert_eq!(label.chars().count(), 64);
}

/// Only the root document's `name:` counts -- a `use` child's own is
/// never read, rendered, or surfaced (#752).
#[test]
fn run_subcommand_use_childs_name_is_ignored() {
    let (mut cmd, home) = command("run-sub-label-use-child-ignored");
    let config = home.config("{}");
    fs::write(
        home.path.join("child.yml"),
        "name: 'child label should never surface'\neffects:\n  - type: tool\n    \
         name: ct\n    provider: json\n    params: {input: '1'}\n",
    )
    .unwrap();
    let doc = home.path.join("parent.yml");
    fs::write(
        &doc,
        "name: 'parent label'\neffects:\n  - type: use\n    name: child_use\n    \
         path: child.yml\n",
    )
    .unwrap();
    let out = home.path.join("out.json");
    let output = cmd
        .args([
            "run",
            doc.to_str().unwrap(),
            "--config",
            config.to_str().unwrap(),
            "--out",
            out.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(0), "{:?}", output.stderr);
    let state: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&out).unwrap()).unwrap();
    assert_eq!(state["runtime"]["last_run"]["label"], "parent label");
}

/// issue #584: a saved state with no `input` mapping at all (one
/// predating the key, written by hand here rather than by an older
/// binary) is treated as `{}`, the same as `cli/app.py`'s own
/// `saved_input.get(key)` default -- so the same `-e` still warns
/// about every key as a change from `None`, rather than the state's
/// own missing `input` silently suppressing the warning.
#[test]
fn resume_with_no_saved_input_mapping_still_warns_with_none_as_old() {
    let (mut cmd, home) = command("resume-no-input-mapping");
    let doc = home.path.join("doc.yml");
    fs::write(
        &doc,
        "interface:\n  inputs:\n    x: {type: string, default: a}\n\
         effects:\n  - name: a\n    type: tool\n    provider: uuid\n",
    )
    .unwrap();
    let config = home.config("{}");
    let state_path = home.path.join("state.json");
    let first = cmd
        .args([
            "run",
            doc.to_str().unwrap(),
            "--config",
            config.to_str().unwrap(),
            "--out",
            state_path.to_str().unwrap(),
            "-e",
            "x=a",
        ])
        .output()
        .unwrap();
    assert_eq!(first.status.code(), Some(0), "{:?}", first.stderr);

    let mut state: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&state_path).unwrap()).unwrap();
    state.as_object_mut().unwrap().remove("input");
    fs::write(&state_path, serde_json::to_string(&state).unwrap()).unwrap();

    let mut cmd2 = Command::new(bin());
    only_home(&mut cmd2, &home.path);
    cmd2.env("PATH", env::var("PATH").unwrap_or_default());
    let second = cmd2
        .args([
            "run",
            doc.to_str().unwrap(),
            "--config",
            config.to_str().unwrap(),
            "--state",
            state_path.to_str().unwrap(),
            "--resume",
            "state",
            "--force",
            "-e",
            "x=b",
        ])
        .output()
        .unwrap();
    assert_eq!(second.status.code(), Some(0), "{:?}", second.stderr);
    let stderr = String::from_utf8_lossy(&second.stderr);
    assert!(
        stderr.contains(
            "Resuming with changed input(s): x: None -> 'b'. Other finished effects keep \
             their saved results."
        ),
        "{stderr}"
    );
}

/// The legacy `electricity <config.json> <doc>` form has no `--label`
/// of its own -- an unrecognized option there, same as any other.
#[test]
fn legacy_form_does_not_accept_label_flag() {
    let (mut cmd, home) = command("legacy-rejects-label-flag");
    let config = home.config("{}");
    let doc = home.path.join("doc.yml");
    fs::write(&doc, "effects: []\n").unwrap();
    let output = cmd
        .args([
            config.to_str().unwrap(),
            doc.to_str().unwrap(),
            "--label",
            "text",
        ])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
}
