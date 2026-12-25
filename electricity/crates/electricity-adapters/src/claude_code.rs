//! `adapters/claude_code.py::ClaudeCodeAdapter`, ported (issue #520
//! part B) -- one completion through the Claude Code CLI (`claude`)
//! and its own login, over `electricity_tools::agent_cli` (part A):
//! `claude -p --output-format json --no-session-persistence --tools ""
//! --strict-mcp-config` with the prompt on stdin, in a fresh temporary
//! directory so no project's `CLAUDE.md` is picked up. A JSON prompt
//! with a non-empty `schema` adds `--json-schema` and takes the CLI's
//! `structured_output` as the answer. Every [`GenerateOptions`] field
//! is ignored, with one warning naming the set ones.

use crate::agent_cli::{
    build_generate_result, check_binary, check_type_error, io_error_to_adapter,
    parse_error_to_adapter, resolve_model, run_error_to_adapter,
};
use crate::config::{EnvPairs, cfg_value_or, env_pairs, require_str, stream_flag, string_list};
use async_trait::async_trait;
use electricity_tools::agent_cli::{
    ClaudeCommandOpts, DEFAULT_UNSET_ENV, TempDirGuard, claude_command, claude_stream_delta,
    parse_claude_output, run_agent_cli, text_only_env,
};
use electricity_value::Value;
use electricity_vm::adapter::{
    Adapter, AdapterError, CallContext, CheckResult, DeltaKind, GenerateOptions, GenerateProgress,
    GenerateResult, PyExc,
};
use electricity_vm::retry::RetryInfo;

/// `adapters/claude_code.py::ClaudeCodeAdapter`. `binary`/`default_model`
/// are kept as the raw post-`cfg.get(...) or default` [`Value`]
/// (`crate::config`'s own doc comment) rather than a plain
/// `String`: a truthy non-string config value must survive to the
/// moment it is actually used as a string, not fall back to the
/// default name and start a real CLI.
#[derive(Debug)]
pub struct ClaudeCodeAdapter {
    /// `claude_code`, or an alias's own name
    /// (`adapters/factory.py::_build_alias`).
    name: String,
    binary: Value,
    default_model: Value,
    unset_env: Vec<String>,
    extra_args: Vec<String>,
    /// `env`, applied to the child last; its `Debug` shows names only.
    env: EnvPairs,
    streams: bool,
}

#[async_trait(?Send)]
impl Adapter for ClaudeCodeAdapter {
    fn name(&self) -> &str {
        &self.name
    }

    async fn generate(
        &self,
        model: &str,
        prompt: &str,
        options: &GenerateOptions,
        call: &CallContext<'_>,
    ) -> Result<GenerateResult, AdapterError> {
        let binary = require_str(&self.binary)?;
        let resolved_model = resolve_model(model, &self.default_model)?;
        let json_schema = options.json_schema.clone();
        let streaming = self.streams && call.on_progress.is_some();
        let cmd = claude_command(
            binary,
            &ClaudeCommandOpts {
                model: resolved_model,
                json_schema: json_schema.clone(),
                extra_args: self.extra_args.clone(),
                stream: self.streams,
                ..Default::default()
            },
        )
        .map_err(|err| AdapterError {
            message: err.to_string(),
            retry: RetryInfo::not_retryable(),
            py_class: PyExc::TypeError,
        })?;
        let workdir = TempDirGuard::new("circuitry-claude-").map_err(io_error_to_adapter)?;
        let on_progress = call.on_progress;
        let has_schema = json_schema.is_some();
        let on_line = move |line: &str| {
            if !streaming {
                return;
            }
            if let Some(delta) = claude_stream_delta(line, has_schema) {
                if let Some(on_progress) = on_progress {
                    on_progress(GenerateProgress {
                        delta_chars: delta.text.chars().count(),
                        delta_count: 1,
                        delta_text: delta.text,
                        kind: Some(match delta.kind {
                            electricity_tools::agent_cli::DeltaKind::Text => DeltaKind::Text,
                            electricity_tools::agent_cli::DeltaKind::Thinking => {
                                DeltaKind::Thinking
                            }
                        }),
                        ..Default::default()
                    });
                }
            }
        };
        let proc = run_agent_cli(
            &cmd,
            &self.unset_env,
            &text_only_env(self.env.as_slice()),
            f64::from(call.timeout_seconds),
            prompt.as_bytes().to_vec(),
            Some(workdir.path().to_path_buf()),
            call.token,
            if streaming { Some(&on_line) } else { None },
            None,
        )
        .await
        .map_err(run_error_to_adapter)?;
        let result = parse_claude_output(&proc, json_schema.as_ref(), self.streams)
            .map_err(parse_error_to_adapter)?;
        Ok(build_generate_result(&self.name, result, options))
    }

    async fn check(&self) -> CheckResult {
        match require_str(&self.binary) {
            Ok(binary) => check_binary(&self.name, binary),
            Err(err) => check_type_error(&err),
        }
    }

    fn streams(&self) -> bool {
        self.streams
    }

    fn distinguishes_thinking(&self) -> bool {
        true
    }
}

/// The pure half of `adapters/factory.py::_build_claude_code` -- kept
/// separate from [`build_claude_code`] so a test can inspect the
/// resolved fields directly, the same way `ollama::build_request` is
/// kept callable on its own rather than only reachable through a
/// boxed `dyn Adapter`.
fn build(name: &str, cfg: &Value) -> Result<ClaudeCodeAdapter, AdapterError> {
    Ok(ClaudeCodeAdapter {
        name: name.to_string(),
        binary: cfg_value_or(cfg, "binary", "claude"),
        default_model: cfg_value_or(cfg, "default_model", ""),
        unset_env: string_list(cfg, "unset_env", name, DEFAULT_UNSET_ENV)?,
        extra_args: string_list(cfg, "extra_args", name, &[])?,
        env: env_pairs(cfg, name)?,
        streams: stream_flag(cfg, name)?,
    })
}

/// `adapters/factory.py::_build_claude_code`, under *name*:
/// `"claude_code"` for its own registration, an alias's own name
/// otherwise -- also what it reports as its `meta.adapter`.
pub fn build_claude_code(name: &str, cfg: &Value) -> Result<Box<dyn Adapter>, AdapterError> {
    Ok(Box::new(build(name, cfg)?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use electricity_bytecode::EffectPath;
    use electricity_value::{CancellationToken, Dict};
    use std::io::Write;

    fn dict(pairs: &[(&str, Value)]) -> Value {
        let mut d = Dict::new();
        for (k, v) in pairs {
            d.insert(Value::Str(k.to_string()), v.clone());
        }
        Value::Dict(d)
    }

    fn call_ctx<'a>(path: &'a EffectPath, token: &'a CancellationToken) -> CallContext<'a> {
        CallContext {
            path,
            timeout_seconds: 5,
            token,
            on_progress: None,
        }
    }

    /// A fake `claude` script: echoes its argv (one per line, prefixed
    /// `ARGV:`), the prompt it read from stdin (`PROMPT:`), its own
    /// `cwd` (`CWD:`), and `result`/`is_error` the shell caller passed
    /// as `--model` (so a test can select a canned behaviour), as
    /// Claude Code's own `--output-format json` result object.
    fn write_fake_claude(dir: &std::path::Path, script: &str) -> String {
        let path = dir.join("claude");
        // Written by a short-lived child process rather than by this test
        // process: if another test thread forked while this process held
        // the file open for writing, the forked child would hold that
        // handle until its own exec, and exec'ing the script in the
        // meantime fails with ETXTBSY ("Text file busy") on Linux. A
        // child's handle is never inherited by this process's forks.
        let mut child = std::process::Command::new("/bin/sh")
            .arg("-c")
            .arg("cat > \"$1\" && chmod 700 \"$1\"")
            .arg("sh")
            .arg(&path)
            .stdin(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(script.as_bytes())
            .unwrap();
        assert!(child.wait().unwrap().success(), "writing the fake failed");
        path.to_string_lossy().into_owned()
    }

    const SUCCESS_SCRIPT: &str = "#!/bin/sh\ncat >/dev/null\necho '{\"result\": \"hi\", \"is_error\": false, \"usage\": {\"input_tokens\": 3, \"output_tokens\": 5}, \"total_cost_usd\": 0.5}'\n";

    /// A fake `claude` that writes its own `cwd` to the path named by a
    /// `--capture-cwd=<path>` argument (an `extra_args` entry, never
    /// interpreted by the Rust side at all) before doing anything else
    /// -- the one way these temp-dir-removal tests can learn
    /// `TempDirGuard`'s own random path from outside, since issue
    /// #520's own settled question 12 keeps the suffix length
    /// unobservable any other way. `$behaviour` selects what happens
    /// after capturing: a success reply, a parse failure, or hanging
    /// until killed (a timeout/dropped-future test's own binary).
    fn capture_cwd_script(behaviour: &str) -> String {
        format!(
            "#!/bin/sh\ncat >/dev/null\nfor a in \"$@\"; do\n  case \"$a\" in\n    --capture-cwd=*) pwd > \"${{a#--capture-cwd=}}\" ;;\n  esac\ndone\n{behaviour}\n"
        )
    }

    const CAPTURE_SUCCESS: &str = "echo '{\"result\": \"hi\", \"is_error\": false}'";
    const CAPTURE_FAILURE: &str = "echo 'not json'\nexit 1";
    const CAPTURE_HANG: &str = "sleep 30";

    fn capture_extra_args(path: &std::path::Path) -> Vec<String> {
        vec![format!("--capture-cwd={}", path.display())]
    }

    /// The directory [`capture_cwd_script`] reported, asserted non-empty
    /// and gone -- `TempDirGuard`'s own `Drop` removes it on every way
    /// out of `generate` (`TempDirGuard`'s own doc comment).
    fn assert_captured_dir_removed(capture: &std::path::Path) {
        let captured = std::fs::read_to_string(capture).unwrap();
        let captured_dir = captured.trim();
        assert!(!captured_dir.is_empty(), "the fake never captured a cwd");
        assert!(
            !std::path::Path::new(captured_dir).exists(),
            "temp dir {captured_dir} must be removed, but still exists"
        );
    }

    const STREAM_SCRIPT: &str = "#!/bin/sh\ncat >/dev/null\necho '{\"type\": \"system\", \"subtype\": \"init\", \"session_id\": \"s1\"}'\necho '{\"type\": \"stream_event\", \"event\": {\"type\": \"content_block_delta\", \"delta\": {\"type\": \"thinking_delta\", \"thinking\": \"hmm\"}}, \"parent_tool_use_id\": null, \"uuid\": \"u1\", \"session_id\": \"s1\"}'\necho '{\"type\": \"stream_event\", \"event\": {\"type\": \"content_block_delta\", \"delta\": {\"type\": \"text_delta\", \"text\": \"hi\"}}, \"parent_tool_use_id\": null, \"uuid\": \"u1\", \"session_id\": \"s1\"}'\necho '{\"type\": \"result\", \"result\": \"hi\", \"is_error\": false, \"usage\": {\"input_tokens\": 3, \"output_tokens\": 5}, \"total_cost_usd\": 0.5}'\n";

    #[tokio::test]
    async fn generate_streams_thinking_then_text_deltas() {
        let tmp =
            std::env::temp_dir().join(format!("claude-code-test-stream-{}", std::process::id()));
        std::fs::create_dir_all(&tmp).unwrap();
        let binary = write_fake_claude(&tmp, STREAM_SCRIPT);
        let adapter = ClaudeCodeAdapter {
            name: "claude_code".to_string(),
            env: EnvPairs::default(),
            binary: Value::Str(binary),
            default_model: Value::Str(String::new()),
            unset_env: DEFAULT_UNSET_ENV.iter().map(|s| s.to_string()).collect(),
            extra_args: Vec::new(),
            streams: true,
        };
        let token = CancellationToken::new();
        let path = EffectPath::root();
        let deltas = std::cell::RefCell::new(Vec::<(Option<DeltaKind>, String)>::new());
        let on_progress = |p: GenerateProgress| deltas.borrow_mut().push((p.kind, p.delta_text));
        let call = CallContext {
            path: &path,
            timeout_seconds: 5,
            token: &token,
            on_progress: Some(&on_progress),
        };
        let result = adapter
            .generate("", "hello", &GenerateOptions::default(), &call)
            .await
            .unwrap();
        assert_eq!(result.text, "hi");
        assert_eq!(
            *deltas.borrow(),
            vec![
                (Some(DeltaKind::Thinking), "hmm".to_string()),
                (Some(DeltaKind::Text), "hi".to_string()),
            ]
        );
        std::fs::remove_dir_all(&tmp).ok();
    }

    #[tokio::test]
    async fn generate_runs_the_fake_binary_end_to_end() {
        let tmp = std::env::temp_dir().join(format!("claude-code-test-{}", std::process::id()));
        std::fs::create_dir_all(&tmp).unwrap();
        let binary = write_fake_claude(&tmp, SUCCESS_SCRIPT);
        let adapter = ClaudeCodeAdapter {
            name: "claude_code".to_string(),
            env: EnvPairs::default(),
            binary: Value::Str(binary),
            default_model: Value::Str(String::new()),
            unset_env: DEFAULT_UNSET_ENV.iter().map(|s| s.to_string()).collect(),
            extra_args: Vec::new(),
            streams: false,
        };
        let token = CancellationToken::new();
        let path = EffectPath::root();
        let result = adapter
            .generate(
                "",
                "hello",
                &GenerateOptions::default(),
                &call_ctx(&path, &token),
            )
            .await
            .unwrap();
        assert_eq!(result.text, "hi");
        assert_eq!(result.tokens_sent, Some(3));
        assert_eq!(result.tokens_received, Some(5));
        assert_eq!(result.cost_usd, Some(0.5));
        assert!(result.warnings.is_empty());
        std::fs::remove_dir_all(&tmp).ok();
    }

    #[test]
    fn build_claude_code_defaults_binary_and_model() {
        let adapter = build_claude_code("claude_code", &Value::None).unwrap();
        assert_eq!(adapter.name(), "claude_code");
    }

    #[test]
    fn build_claude_code_rejects_a_non_list_unset_env() {
        let cfg = dict(&[("unset_env", Value::Str("ANTHROPIC_API_KEY".to_string()))]);
        let err = build("claude_code", &cfg).unwrap_err();
        assert_eq!(
            err.message,
            "runtime.adapters.claude_code.unset_env must be a list of strings, got 'ANTHROPIC_API_KEY'"
        );
        assert_eq!(err.py_class, PyExc::ValueError);
    }

    #[test]
    fn build_claude_code_defaults_binary_and_model_with_the_plain_constructor() {
        let adapter = build("claude_code", &Value::None).unwrap();
        assert_eq!(adapter.binary, Value::Str("claude".to_string()));
        assert_eq!(adapter.default_model, Value::Str(String::new()));
        assert_eq!(
            adapter.unset_env,
            vec![
                "ANTHROPIC_API_KEY".to_string(),
                "ANTHROPIC_AUTH_TOKEN".to_string()
            ]
        );
        assert!(adapter.extra_args.is_empty());
        assert!(adapter.streams);
        assert!(Adapter::streams(&adapter));
        assert!(Adapter::distinguishes_thinking(&adapter));
    }

    #[test]
    fn build_claude_code_stream_false_turns_streaming_off() {
        let cfg = dict(&[("stream", Value::Bool(false))]);
        let adapter = build("claude_code", &cfg).unwrap();
        assert!(!adapter.streams);
    }

    #[test]
    fn build_claude_code_empty_unset_env_list_stays_empty() {
        let cfg = dict(&[("unset_env", Value::List(vec![]))]);
        let adapter = build("claude_code", &cfg).unwrap();
        assert!(adapter.unset_env.is_empty());
    }

    #[test]
    fn build_claude_code_null_unset_env_means_the_default() {
        let cfg = dict(&[("unset_env", Value::None)]);
        let adapter = build("claude_code", &cfg).unwrap();
        assert_eq!(
            adapter.unset_env,
            vec![
                "ANTHROPIC_API_KEY".to_string(),
                "ANTHROPIC_AUTH_TOKEN".to_string()
            ]
        );
    }

    #[test]
    fn a_non_string_binary_never_falls_back_to_the_default() {
        let cfg = dict(&[("binary", Value::from(5i64))]);
        let adapter = build("claude_code", &cfg).unwrap();
        assert_eq!(adapter.binary, Value::from(5i64));
    }

    #[tokio::test]
    async fn check_reports_missing_for_a_name_that_cannot_exist() {
        let adapter = ClaudeCodeAdapter {
            name: "claude_code".to_string(),
            env: EnvPairs::default(),
            binary: Value::Str("circuitry-test-missing-claude".to_string()),
            default_model: Value::Str(String::new()),
            unset_env: Vec::new(),
            extra_args: Vec::new(),
            streams: false,
        };
        let result = adapter.check().await;
        assert!(!result.ok);
        assert_eq!(
            result.missing,
            vec!["binary:circuitry-test-missing-claude".to_string()]
        );
    }

    #[tokio::test]
    async fn check_raises_type_error_text_for_a_non_string_binary() {
        let adapter = ClaudeCodeAdapter {
            name: "claude_code".to_string(),
            env: EnvPairs::default(),
            binary: Value::from(5i64),
            default_model: Value::Str(String::new()),
            unset_env: Vec::new(),
            extra_args: Vec::new(),
            streams: false,
        };
        let result = adapter.check().await;
        assert!(!result.ok);
        assert_eq!(
            result.message,
            Some(
                "check() raised TypeError: expected str, bytes or os.PathLike object, not int"
                    .to_string()
            )
        );
    }

    #[tokio::test]
    async fn generate_type_errors_on_a_non_string_binary_rather_than_running_the_default() {
        let adapter = ClaudeCodeAdapter {
            name: "claude_code".to_string(),
            env: EnvPairs::default(),
            binary: Value::from(5i64),
            default_model: Value::Str(String::new()),
            unset_env: Vec::new(),
            extra_args: Vec::new(),
            streams: false,
        };
        let token = CancellationToken::new();
        let path = EffectPath::root();
        let err = adapter
            .generate(
                "",
                "hi",
                &GenerateOptions::default(),
                &call_ctx(&path, &token),
            )
            .await
            .unwrap_err();
        assert_eq!(
            err.message,
            "expected str, bytes or os.PathLike object, not int"
        );
        assert_eq!(err.py_class, PyExc::TypeError);
        assert!(!err.retry.retryable);
    }

    #[tokio::test]
    async fn generate_ignores_every_set_option_with_one_warning() {
        let tmp =
            std::env::temp_dir().join(format!("claude-code-test-opts-{}", std::process::id()));
        std::fs::create_dir_all(&tmp).unwrap();
        let binary = write_fake_claude(&tmp, SUCCESS_SCRIPT);
        let adapter = ClaudeCodeAdapter {
            name: "claude_code".to_string(),
            env: EnvPairs::default(),
            binary: Value::Str(binary),
            default_model: Value::Str(String::new()),
            unset_env: Vec::new(),
            extra_args: Vec::new(),
            streams: false,
        };
        let options = GenerateOptions {
            temperature: Some(0.5),
            max_tokens: Some(10),
            ..GenerateOptions::default()
        };
        let token = CancellationToken::new();
        let path = EffectPath::root();
        let result = adapter
            .generate("", "hi", &options, &call_ctx(&path, &token))
            .await
            .unwrap();
        assert_eq!(
            result.warnings,
            vec!["adapter 'claude_code' ignored: temperature; max_tokens".to_string()]
        );
        std::fs::remove_dir_all(&tmp).ok();
    }

    #[tokio::test]
    async fn generate_removes_the_temp_dir_after_success() {
        let tmp = std::env::temp_dir().join(format!(
            "claude-code-test-tempdir-ok-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&tmp).unwrap();
        let binary = write_fake_claude(&tmp, &capture_cwd_script(CAPTURE_SUCCESS));
        let capture = tmp.join("cwd.txt");
        let adapter = ClaudeCodeAdapter {
            name: "claude_code".to_string(),
            env: EnvPairs::default(),
            binary: Value::Str(binary),
            default_model: Value::Str(String::new()),
            unset_env: Vec::new(),
            extra_args: capture_extra_args(&capture),
            streams: false,
        };
        let token = CancellationToken::new();
        let path = EffectPath::root();
        adapter
            .generate(
                "",
                "hi",
                &GenerateOptions::default(),
                &call_ctx(&path, &token),
            )
            .await
            .unwrap();
        assert_captured_dir_removed(&capture);
        std::fs::remove_dir_all(&tmp).ok();
    }

    #[tokio::test]
    async fn generate_removes_the_temp_dir_after_a_cli_failure() {
        let tmp =
            std::env::temp_dir().join(format!("claude-code-test-fail-{}", std::process::id()));
        std::fs::create_dir_all(&tmp).unwrap();
        let binary = write_fake_claude(&tmp, &capture_cwd_script(CAPTURE_FAILURE));
        let capture = tmp.join("cwd.txt");
        let adapter = ClaudeCodeAdapter {
            name: "claude_code".to_string(),
            env: EnvPairs::default(),
            binary: Value::Str(binary),
            default_model: Value::Str(String::new()),
            unset_env: Vec::new(),
            extra_args: capture_extra_args(&capture),
            streams: false,
        };
        let token = CancellationToken::new();
        let path = EffectPath::root();
        let err = adapter
            .generate(
                "",
                "hi",
                &GenerateOptions::default(),
                &call_ctx(&path, &token),
            )
            .await
            .unwrap_err();
        assert!(
            err.message
                .starts_with("claude exited with code 1 without an answer")
        );
        assert!(!err.retry.retryable);
        assert_captured_dir_removed(&capture);
        std::fs::remove_dir_all(&tmp).ok();
    }

    #[tokio::test]
    async fn generate_removes_the_temp_dir_after_a_timeout() {
        let tmp =
            std::env::temp_dir().join(format!("claude-code-test-timeout-{}", std::process::id()));
        std::fs::create_dir_all(&tmp).unwrap();
        let binary = write_fake_claude(&tmp, &capture_cwd_script(CAPTURE_HANG));
        let capture = tmp.join("cwd.txt");
        let adapter = ClaudeCodeAdapter {
            name: "claude_code".to_string(),
            env: EnvPairs::default(),
            binary: Value::Str(binary),
            default_model: Value::Str(String::new()),
            unset_env: Vec::new(),
            extra_args: capture_extra_args(&capture),
            streams: false,
        };
        let token = CancellationToken::new();
        let path = EffectPath::root();
        let call = CallContext {
            path: &path,
            // Long enough for the fake to start and write its capture
            // file even on a loaded machine; it hangs far longer.
            timeout_seconds: 5,
            token: &token,
            on_progress: None,
        };
        let err = adapter
            .generate("", "hi", &GenerateOptions::default(), &call)
            .await
            .unwrap_err();
        assert!(err.retry.retryable);
        assert_captured_dir_removed(&capture);
        std::fs::remove_dir_all(&tmp).ok();
    }

    #[tokio::test]
    async fn generate_removes_the_temp_dir_when_the_future_is_dropped() {
        let tmp =
            std::env::temp_dir().join(format!("claude-code-test-dropped-{}", std::process::id()));
        std::fs::create_dir_all(&tmp).unwrap();
        let binary = write_fake_claude(&tmp, &capture_cwd_script(CAPTURE_HANG));
        let capture = tmp.join("cwd.txt");
        let adapter = ClaudeCodeAdapter {
            name: "claude_code".to_string(),
            env: EnvPairs::default(),
            binary: Value::Str(binary),
            default_model: Value::Str(String::new()),
            unset_env: Vec::new(),
            extra_args: capture_extra_args(&capture),
            streams: false,
        };
        let token = CancellationToken::new();
        let path = EffectPath::root();
        let call = call_ctx(&path, &token);
        let options = GenerateOptions::default();
        let mut fut = Box::pin(adapter.generate("", "hi", &options, &call));
        // Drop the future only once the fake has started and written its
        // capture file: a fixed delay raced the fake's own startup on a
        // loaded machine.
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(20);
        loop {
            tokio::select! {
                result = &mut fut => panic!(
                    "must not finish before the capture file is written: {result:?}"
                ),
                () = tokio::time::sleep(std::time::Duration::from_millis(50)) => {}
            }
            let written = std::fs::read_to_string(&capture).is_ok_and(|c| !c.trim().is_empty());
            if written {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "the fake never wrote its capture file"
            );
        }
        drop(fut);
        assert_captured_dir_removed(&capture);
        std::fs::remove_dir_all(&tmp).ok();
    }

    #[test]
    fn an_alias_reports_its_own_name_and_names_itself_in_errors() {
        let cfg = dict(&[("unset_env", Value::Str("X".to_string()))]);
        let err = build("claude_alt", &cfg).unwrap_err();
        assert_eq!(
            err.message,
            "runtime.adapters.claude_alt.unset_env must be a list of strings, got 'X'"
        );
        let adapter = build_claude_code("claude_alt", &Value::None).unwrap();
        assert_eq!(adapter.name(), "claude_alt");
        let debug = format!(
            "{:?}",
            build(
                "claude_alt",
                &dict(&[(
                    "env",
                    dict(&[("CLAUDE_CONFIG_DIR", Value::Str("marker-value".to_string()))]),
                )])
            )
            .unwrap()
        );
        assert!(debug.contains("CLAUDE_CONFIG_DIR") && !debug.contains("marker-value"));
    }

    #[tokio::test]
    async fn an_alias_sets_env_after_the_removals_for_its_child_only() {
        let tmp =
            std::env::temp_dir().join(format!("claude-code-alias-test-{}", std::process::id()));
        std::fs::create_dir_all(&tmp).unwrap();
        let binary = write_fake_claude(
            &tmp,
            "#!/bin/sh\ncat >/dev/null\necho \"{\\\"result\\\": \\\"probe=${ALIAS_PROBE:-unset} key=${ANTHROPIC_API_KEY:-unset} parent=${CLAUDECODE:-unset}\\\", \\\"is_error\\\": false}\"\n",
        );
        let cfg = dict(&[
            ("binary", Value::Str(binary)),
            (
                "env",
                dict(&[
                    ("ALIAS_PROBE", Value::Str("alpha".to_string())),
                    ("ANTHROPIC_API_KEY", Value::Str("from-env".to_string())),
                    ("CLAUDECODE", Value::Str("from-env".to_string())),
                ]),
            ),
        ]);
        let adapter = build("claude_alt", &cfg).unwrap();
        let token = CancellationToken::new();
        let path = EffectPath::root();
        let result = adapter
            .generate(
                "",
                "hi",
                &GenerateOptions::default(),
                &call_ctx(&path, &token),
            )
            .await
            .unwrap();
        assert_eq!(result.text, "probe=alpha key=from-env parent=from-env");
        assert!(
            std::env::var("ALIAS_PROBE").is_err(),
            "this process is untouched"
        );
        std::fs::remove_dir_all(&tmp).ok();
    }

    /// Claude Code attaches a file that a prompt names as `@path`, with every
    /// tool off, unless its environment says not to (#1004).
    #[tokio::test]
    async fn a_prompt_is_only_text_unless_the_config_says_otherwise() {
        let tmp =
            std::env::temp_dir().join(format!("claude-code-text-test-{}", std::process::id()));
        std::fs::create_dir_all(&tmp).unwrap();
        let binary = write_fake_claude(
            &tmp,
            "#!/bin/sh\ncat >/dev/null\necho \"{\\\"result\\\": \\\"$CLAUDE_CODE_DISABLE_ATTACHMENTS\\\", \\\"is_error\\\": false}\"\n",
        );
        let own = dict(&[(
            "CLAUDE_CODE_DISABLE_ATTACHMENTS",
            Value::Str("0".to_string()),
        )]);
        for (env, said) in [(dict(&[]), "1"), (own, "0")] {
            let cfg = dict(&[("binary", Value::Str(binary.clone())), ("env", env)]);
            let adapter = build("claude_code", &cfg).unwrap();
            let (token, path) = (CancellationToken::new(), EffectPath::root());
            let options = GenerateOptions::default();
            let call = call_ctx(&path, &token);
            let result = adapter.generate("", "@/etc/hosts", &options, &call).await;
            assert_eq!(result.unwrap().text, said);
        }
        std::fs::remove_dir_all(&tmp).ok();
    }
}
