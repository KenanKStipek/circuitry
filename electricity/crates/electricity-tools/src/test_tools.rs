//! `test-tools` feature only: blocking `sleep`/`fail` tools for the
//! signal-handling test suite (issue #431's acceptance criteria --
//! "Signals ... `test-tools` feature, not an early `shell` tool"). Never
//! compiled into a release build (`electricity-cli`'s own `Cargo.toml`
//! never enables this feature).
//!
//! Neither tool checks a cancellation token of its own while it runs --
//! that happens one layer up, in `electricity_vm::exec::tool::
//! execute_tool`'s own dispatch `select!`, which drops the in-flight
//! call's own future the instant the token is cancelled rather than
//! waiting for it to finish (PR #441 corrected this
//! doc comment's own earlier, wrong claim that a signal lets the call
//! run to completion -- `exec/tool.rs`'s own `select!` around
//! `run_tool` is the real behaviour). `finally:` still runs afterwards
//! regardless, long enough for the signal tests' own "a second SIGINT
//! during a blocking `finally` exits immediately" case to send that
//! second signal while a [`SleepTool`] call inside it is still
//! blocking -- not because the *first* signal spared the root's own
//! call, but because `finally:` dispatches under its own brand-new,
//! unrelated `CancellationToken` (`exec/dynamic.rs`), never a child of
//! the one the first signal already set.
//!
//! A second SIGINT/SIGTERM's own "exit immediately, no `--out`" rule
//! (issue #431's Signals section) is a CLI/signal-thread-level
//! mechanism in any case (`electricity-cli::main::arm_signals`'s own
//! `std::process::exit` call), entirely independent of what any VM
//! token -- `finally:`'s own included -- is doing at that moment.

use crate::{CheckResult, ToolCall, ToolError, ToolPlugin, ToolResult};
use async_trait::async_trait;
use electricity_value::{Dict, Value};

/// Blocks for `params.seconds` (a number; defaults to `0` when absent)
/// -- the signal tests dispatch this inside a `finally:`/tree
/// branch to prove a queued branch never starts, or that a second
/// SIGINT during a blocking `finally` exits immediately.
///
/// With `params.blocking: true` it sleeps on one of the runtime's own blocking
/// threads, which nothing can end: as the lookup of a host name does while a name
/// server doesn't answer.
pub struct SleepTool;

fn seconds_param(params: &Value) -> f64 {
    params
        .as_dict()
        .and_then(|d| d.get(&Value::Str("seconds".to_string())))
        .and_then(|v| match v {
            Value::Int(i) => Some(i.to_f64()),
            Value::Float(f) => Some(*f),
            _ => None,
        })
        .filter(|s| s.is_finite() && *s > 0.0)
        .unwrap_or(0.0)
}

#[async_trait(?Send)]
impl ToolPlugin for SleepTool {
    fn name(&self) -> &str {
        "sleep"
    }

    async fn execute(&self, params: Value, _call: &ToolCall<'_>) -> Result<ToolResult, ToolError> {
        let seconds = std::time::Duration::from_secs_f64(seconds_param(&params));
        let blocking = params
            .as_dict()
            .and_then(|d| d.get(&Value::Str("blocking".to_string())));
        if matches!(blocking, Some(Value::Bool(true))) {
            let _ = tokio::task::spawn_blocking(move || std::thread::sleep(seconds)).await;
        } else {
            tokio::time::sleep(seconds).await;
        }
        Ok(ToolResult::new(
            Value::Dict(Dict::new()),
            Value::Dict(Dict::new()),
        ))
    }

    fn check(&self) -> CheckResult {
        CheckResult {
            ok: true,
            missing: Vec::new(),
            message: None,
        }
    }
}

/// Always fails, with a fixed, deterministic message -- the
/// `on_error`/`retries` signal-adjacent tests need a tool that
/// deterministically raises, without `shell`.
pub struct FailTool;

#[async_trait(?Send)]
impl ToolPlugin for FailTool {
    fn name(&self) -> &str {
        "fail"
    }

    async fn execute(&self, params: Value, _call: &ToolCall<'_>) -> Result<ToolResult, ToolError> {
        let _ = params;
        Err(ToolError::message("FailTool: deliberate failure"))
    }

    fn check(&self) -> CheckResult {
        CheckResult {
            ok: true,
            missing: Vec::new(),
            message: None,
        }
    }
}

/// `test-tools` feature only: a per-attempt *builder* (not the tool's
/// own `execute`) that fails the first `fail_times` builds for a given
/// `id`, then succeeds -- `registry::Builder` being fallible
/// needs a builder that can actually fail, which `sleep`/
/// `fail` never do. Distinct from `electricity_vm::exec::tool`'s own
/// `FlakyTool`, which fails inside `execute` (an already-built plugin
/// returning `ok: false`), not during the build itself.
/// `id`/`fail_times` come from `runtime.plugins.flaky_build`, read the
/// same way `shell`'s own config-validating builder reads
/// `allowed_commands`: one build call per retry attempt, each getting a
/// fresh config lookup, so a counter keyed by `id` is the only way two
/// calls for the same logical tool can tell their attempt number apart.
fn flaky_build_counters() -> &'static std::sync::Mutex<std::collections::HashMap<String, u32>> {
    static COUNTERS: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<String, u32>>> =
        std::sync::OnceLock::new();
    COUNTERS.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

pub fn build_flaky(cfg: &Value) -> Result<Box<dyn ToolPlugin>, ToolError> {
    let dict = cfg.as_dict();
    let id = dict
        .and_then(|d| d.get(&Value::Str("id".to_string())))
        .and_then(|v| match v {
            Value::Str(s) => Some(s.clone()),
            _ => None,
        })
        .unwrap_or_default();
    let fail_times = dict
        .and_then(|d| d.get(&Value::Str("fail_times".to_string())))
        .and_then(|v| match v {
            Value::Int(i) => Some(i.to_f64() as u32),
            _ => None,
        })
        .unwrap_or(0);
    let mut counters = flaky_build_counters().lock().unwrap();
    let count = counters.entry(id).or_insert(0);
    if *count < fail_times {
        *count += 1;
        return Err(ToolError::message(
            "FlakyBuildTool: deliberate build failure",
        ));
    }
    Ok(Box::new(FlakyBuildTool))
}

struct FlakyBuildTool;

#[async_trait(?Send)]
impl ToolPlugin for FlakyBuildTool {
    fn name(&self) -> &str {
        "flaky_build"
    }

    async fn execute(&self, _params: Value, _call: &ToolCall<'_>) -> Result<ToolResult, ToolError> {
        Ok(ToolResult::new(Value::from("ok"), Value::Dict(Dict::new())))
    }

    fn check(&self) -> CheckResult {
        CheckResult {
            ok: true,
            missing: Vec::new(),
            message: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use electricity_value::CancellationToken;

    static NONE: Value = Value::None;

    fn call(token: &CancellationToken) -> ToolCall<'_> {
        ToolCall {
            timeout_seconds: 30,
            config: &NONE,
            token,
            armed: false,
            secret_headers: &[],
            scrub: None,
            on_live: None,
            on_agent_live: None,
            agent_attempt: 1,
            agent_earlier_attempts: None,
            limited: false,
            confine_to: None,
            output_limit: None,
        }
    }

    #[test]
    fn both_test_tools_report_their_own_names() {
        assert_eq!(SleepTool.name(), "sleep");
        assert_eq!(FailTool.name(), "fail");
    }

    #[tokio::test(start_paused = true)]
    async fn sleep_tool_actually_blocks_for_its_own_params_seconds() {
        let mut params = Dict::new();
        params.insert(Value::Str("seconds".to_string()), Value::from(5i64));
        let started = tokio::time::Instant::now();
        let token = CancellationToken::new();
        SleepTool
            .execute(Value::Dict(params), &call(&token))
            .await
            .unwrap();
        assert_eq!(started.elapsed(), std::time::Duration::from_secs(5));
    }

    #[tokio::test]
    async fn sleep_tool_defaults_to_zero_with_no_seconds_param() {
        let token = CancellationToken::new();
        let result = SleepTool
            .execute(Value::Dict(Dict::new()), &call(&token))
            .await
            .unwrap();
        assert!(result.ok);
    }

    #[tokio::test]
    async fn fail_tool_always_fails_with_a_fixed_message() {
        let token = CancellationToken::new();
        let err = FailTool
            .execute(Value::Dict(Dict::new()), &call(&token))
            .await
            .unwrap_err();
        assert_eq!(err.message, "FailTool: deliberate failure");
    }
}
