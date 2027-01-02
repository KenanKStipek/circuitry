//! electricity-tools: the `ToolPlugin` trait, the per-attempt plugin
//! builder, the process API, and electricity's native tool providers
//! (DESIGN.md §8.1) -- [`ToolPlugin`] v2, [`ToolCall`], [`ToolError`],
//! [`PyExc`], [`ErrorCause`], [`ToolResult::validate`],
//! [`registry::build_plugin`], one module per provider, and
//! [`subprocess_tool`] for every command tool in
//! [`electricity_bytecode::command_tools`]; plus [`agent_cli`], the shared half
//! `electricity-adapters`' `claude_code`/`pi` build on (issue #520).
//!
//! `#[async_trait]` (not a native `async fn` in a public trait) makes
//! [`ToolPlugin`] object-safe: a provider is looked up by name at run
//! time, the same dynamic dispatch Circuitry's own `ToolPlugin`
//! `Protocol` gets for free from Python's duck typing.

use async_trait::async_trait;
use electricity_bytecode::OwnNames;
use electricity_value::{CancellationToken, Value};
use std::collections::HashMap;
use std::fmt;
use std::rc::Rc;

pub mod agent;
pub mod agent_cli;
pub mod agent_live;
pub mod ask;
pub mod cel;
pub mod clock;
pub mod diff_patch;
mod difflib;
pub mod env_vars;
pub mod ffmpeg;
pub mod fs;
mod generated;
pub mod gpg;
pub mod hash;
pub mod http;
pub mod http_client;
pub mod http_conventions;
pub mod json;
pub mod output_limit;
// `PLUGIN_NAMES` itself lives in `electricity-bytecode` (issue #511): the
// refusal walker there needs it to tell a known-but-unbuilt cof plugin
// from one that is not a cof plugin at all, and can't depend on this
// crate (which already depends on it) to get it. Re-exported here under
// the same path so every existing `electricity_tools::plugin_names::
// PLUGIN_NAMES` reference keeps working unchanged.
pub use electricity_bytecode::plugin_names;
pub mod pdf_render;
pub mod process;
pub mod programs_of_run;
pub mod regex;
pub mod registry;
pub mod run_processes;
pub mod secrets;
pub mod service;
pub mod shell;
pub mod subprocess_tool;
pub mod systemone;
#[cfg(feature = "test-tools")]
pub mod test_tools;
pub mod uuid;
pub mod validate_yaml;

/// The one canonical Python-exception-class-name enum every crate that
/// needs to report one shares -- `electricity_value::pycompat::PyExc`'s
/// own doc comment; PR #454: this crate and
/// `electricity-vm::adapter` each used to keep their own copy.
pub use electricity_value::pycompat::PyExc;
pub use output_limit::OutputLimit;
pub use registry::{build_plugin, build_plugin_beside, supported_names};

/// `plugins/base.py::ToolResult`, field for field. `PartialEq` only, not
/// `Eq`: `cost_usd` is an `Option<f64>`, which has no total order.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolResult {
    pub value: Value,
    /// Always a dict (`core/tool.py`'s own meta.raw convention) -- a
    /// plugin that has nothing to report returns an empty one, never
    /// `Value::None`.
    pub raw: Value,
    pub stdout: Option<String>,
    pub stderr: Option<String>,
    pub exit_code: Option<i32>,
    /// Whether the tool call itself succeeded -- `false` is the one
    /// signal `ToolRuntime` treats as a failure without an
    /// exception (`plugins/base.py::ToolResult.ok`'s own doc comment).
    pub ok: bool,
    /// `true` when `value` is the parsed JSON of `stdout` (`parse: json` on a
    /// subprocess-family plugin, `plugins/base.py::ToolResult.stdout_parsed`).
    /// `runtime.state.parsed_stdout: drop` keeps such a `stdout` out of
    /// state (#592).
    pub stdout_parsed: bool,
    /// `plugins/base.py::ToolResult.tokens_sent`/`.tokens_received` --
    /// `None` for every provider but `systemone` (issue #724), which
    /// reports a server's own `usage.input_tokens`/`usage.output_tokens`
    /// on a successful answer only, never on a returned failure or a
    /// raised one. `exec/tool.rs` writes these into `meta.tokens_sent`/
    /// `meta.tokens_received` and the run's own token totals the same
    /// way a prompt's adapter reply does.
    pub tokens_sent: Option<i64>,
    pub tokens_received: Option<i64>,
    /// `plugins/base.py::ToolResult.tokens_cached_in`/`.tokens_cache_write`
    /// (#627): cache reads/writes behind `tokens_sent` (which already
    /// includes them), each `None` unless the plugin's own call reported
    /// one. Only `agent` sets these today.
    pub tokens_cached_in: Option<i64>,
    pub tokens_cache_write: Option<i64>,
    /// `plugins/base.py::ToolResult.cost_usd` -- `None` for every
    /// provider but `agent` (issue #720), which reports the CLI's own
    /// running cost figure on every `ToolResult` it returns, `ok: false`
    /// included (`agent.py`'s own `_Session.result` sets it either way,
    /// the same total `raw.cost` carries) -- only a turn that raises
    /// outright, with no `ToolResult` at all, has none. `exec/tool.rs`
    /// writes this into `meta.cost_usd` the same way a prompt's adapter
    /// reply does; unlike `tokens_sent`/`tokens_received`, it has no
    /// `_total` accumulation across a pass's retried attempts (cof's own
    /// `agent.py`/`core/tool.py` never sum a cost across attempts
    /// either).
    pub cost_usd: Option<f64>,
}

impl ToolResult {
    /// `ToolResult(value=..., raw=..., ...)`'s own defaults: `stdout`/
    /// `stderr`/`exit_code` all `None`, `ok: true`.
    pub fn new(value: Value, raw: Value) -> Self {
        ToolResult {
            value,
            raw,
            stdout: None,
            stderr: None,
            exit_code: None,
            ok: true,
            stdout_parsed: false,
            tokens_sent: None,
            tokens_received: None,
            tokens_cached_in: None,
            tokens_cache_write: None,
            cost_usd: None,
        }
    }

    /// The result of a process that ran to its end.
    pub(crate) fn of_process(value: Value, raw: Value, done: process::Completed) -> Self {
        ToolResult {
            stdout: Some(done.stdout),
            stderr: Some(done.stderr),
            exit_code: Some(done.exit_code),
            ..ToolResult::new(value, raw)
        }
    }

    /// `plugins/base.py::validate_tool_result`'s own contract check --
    /// an empty result means "satisfies the contract". `stdout`/
    /// `stderr`/`ok`'s own Python `isinstance` checks have no Rust
    /// counterpart here (this struct's own field types already make
    /// them unconditionally true), so only the two checks a `Value`-
    /// typed `raw`/`i32`-typed `exit_code` can actually still fail
    /// remain: `raw` must be a dict, and a non-`None` `exit_code` must
    /// not be negative.
    pub fn validate(&self, plugin_name: &str) -> Vec<String> {
        let mut diagnostics = Vec::new();
        if !matches!(self.raw, Value::Dict(_)) {
            diagnostics.push(format!(
                "{plugin_name}: 'raw' must be dict, got {}",
                self.raw.type_name()
            ));
        }
        if let Some(exit_code) = self.exit_code {
            if exit_code < 0 {
                diagnostics.push(format!(
                    "{plugin_name}: 'exit_code' must be >= 0, got {exit_code}"
                ));
            }
        }
        diagnostics
    }
}

/// What kind of failure a [`ToolError`] carries, for retry
/// classification (`core/tool.py::ToolRuntime._is_retryable_failure`,
/// `adapters/_retry.py::classify_exception`) -- the same three-way
/// split an adapter dispatch failure gets, shared by every HTTP-family
/// tool (`http`, `web_fetch`, `webhook`, `linear`) once
/// `execute_tool`'s own HTTP branch wires against it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ErrorCause {
    /// No classification -- every other non-HTTP-family tool failure (a
    /// timeout, a validation error, ...), always retryable
    /// (`core/tool.py`'s own fallback: "there is no status to classify").
    None,
    /// The request never got a reply at all -- a `URLError`/timeout/
    /// connection failure, matching `RETRYABLE_CURL_EXIT_CODES`'s own
    /// condition. Always retryable.
    NoReply,
    /// An HTTP response was received with this status; *retry_after* is
    /// the provider's own `Retry-After` header value, verbatim, when
    /// present.
    Http {
        status: u16,
        retry_after: Option<String>,
    },
    /// A prompt's bare `SchemaValidationError` re-raise (electricity
    /// M1-L2b, issue #522): the planner's whole rejected `plan` reply,
    /// kept in full so the decomposition call site
    /// (`electricity_vm::decompose::maybe_decompose`) can recover it
    /// as `meta.decomposition.raw_payload` even after a chain/tree wrap
    /// (`retry.rs`'s own exhaustive match on this enum treats this
    /// variant like [`ErrorCause::None`] -- never retried by status,
    /// only by the decode/schema-failure rule `exec/prompt.rs` already
    /// applies independently of *cause*). `core/decompose.py::
    /// _rejected_payload_text`'s own chain walk has no equivalent here:
    /// `electricity_vm::exec::wrap_effect_error` keeps *cause*
    /// unchanged through every wrap, so the cause set at the leaf
    /// survives to whatever ancestor reads it.
    SchemaRejected { raw_response_text: String },
    /// `plugins/_subprocess.py::ParseFailure` (issue #576): `parse: json`
    /// on empty or invalid stdout -- the process's own raw stdout/
    /// stderr/exit code (already secret-scrubbed), so a failed effect
    /// still records them the way a successful run of the same tool
    /// would. `exec/tool.rs`'s own failure block writes these three
    /// into `meta.stdout`/`meta.stderr`/`meta.exit_code`, the same as
    /// `core/tool.py` reads them off the raised exception's own
    /// attributes. `retry.rs`'s own exhaustive match on this enum
    /// treats this variant like [`ErrorCause::None`] -- never retried
    /// by status; a subprocess tool is never HTTP-family anyway.
    ParseFailureRawOutput {
        stdout: String,
        stderr: String,
        exit_code: i32,
    },
    /// `plugins/_subprocess.py::ProcessExitError` (issue #963): a
    /// process-backed tool's own process exited non-zero without
    /// `allow_nonzero`. `exec/tool.rs`'s own failure block writes
    /// *exit_code* into `meta.exit_code` and leaves `meta.stdout`/
    /// `meta.stderr` null. Never set for a timeout, a missing binary or a
    /// cancelled call, which have no exit code to record. Retried like
    /// [`ErrorCause::None`].
    ProcessExit { exit_code: i32 },
    /// `core/output_limit.py::OutputLimitExceeded` (issue #1093), or a limit
    /// that is no number: never tried again, it would be the same. What a
    /// stopped program had printed, for `meta.stdout`/`meta.stderr`.
    OutputLimit(Option<output_limit::Printed>),
}

/// A tool call's own raised error (as opposed to [`ToolResult::ok`]
/// `false`, a returned failure) -- the text a `meta.error` entry carries
/// when a plugin raises rather than returning an unsuccessful result.
///
/// Typed (issue #449, widening the M0-H `ToolError(String)`
/// tuple struct): *py_class* names the Python exception class #442's
/// multi-failure tree text needs; *cause* is what `execute_tool`'s own
/// retry classification (`electricity_vm::retry`) reads once an
/// HTTP-family tool can actually produce something other than
/// [`ErrorCause::None`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolError {
    pub py_class: PyExc,
    pub message: String,
    pub cause: ErrorCause,
}

impl ToolError {
    /// A plain message, defaulting to `RuntimeError`/[`ErrorCause::None`]
    /// -- every M0-H plugin error that doesn't yet classify itself more
    /// precisely (the `json` tool's own parse/mode failures, none of
    /// which Python ever raises as anything but a bare `ValueError`/
    /// `RuntimeError` text match) uses this constructor; a plugin that
    /// does know its own class/cause builds [`ToolError`] directly.
    pub fn message(message: impl Into<String>) -> Self {
        ToolError {
            py_class: PyExc::RuntimeError,
            message: message.into(),
            cause: ErrorCause::None,
        }
    }
}

impl fmt::Display for ToolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.message)
    }
}

impl std::error::Error for ToolError {}

/// `preflight.py::CheckResult`, field for field -- a tool plugin's own
/// `check()` outcome (dependency/environment readiness), independent of
/// whether it can actually [`ToolPlugin::execute`] anything right now.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CheckResult {
    pub ok: bool,
    /// `"env:VAR_NAME"`/`"binary:name"`/`"library:dotted.path"`/
    /// `"host:url"` -- `preflight.py`'s own small grammar.
    pub missing: Vec<String>,
    pub message: Option<String>,
}

/// What [`ToolPlugin::execute`] needs that isn't *params* itself
/// (issue #449, item 1) -- `core/tool.py::ToolRuntime.
/// execute`'s own per-attempt call carries all four of these to the
/// plugin it dispatches to, none of them through *params*:
///
/// - *timeout_seconds*: already resolved by the caller
///   (`ToolRuntime._resolve_timeout_seconds`'s own `timeout_ms`-vs-
///   `runtime.tools.timeout_seconds`-vs-default policy);
/// - *config*: `runtime.plugins.<name>` (read, never written, by a
///   plugin's own builder in [`registry::build_plugin`] -- a plugin's
///   `execute` almost never needs it again once built, but a few
///   (`shell`'s own host pin) read it at dispatch time too);
/// - *token*: this run's own [`CancellationToken`], so a plugin that
///   runs a subprocess ([`process::run_tracked`]) or waits on I/O can
///   stop promptly on cancellation instead of only being dropped from
///   outside;
/// - *armed*: `true` only for a CLI-driven run (`cli/runtime_shim.py`'s
///   own distinction between a `cof run` process and an embedded/
///   library call) -- `process::RunOpts::new_session`'s own policy
///   (`core/cancellation.py::run_tracked`'s own doc comment: a child
///   only ever gets its own process group while the run is armed)
///   reads this, not *token* itself.
/// - *on_live*: `Some` only for a process-backed tool the caller wants
///   `meta.live` published for while it runs (#741) --
///   [`process::run_tracked`]'s own readers call it, already throttled
///   to at most once a second plus one trailing call after a second of
///   quiet, with the current tail/byte-count snapshot; the caller
///   assembles and publishes the actual `meta.live` value. `None` for
///   every other provider, including the agent CLIs and `http`, which
///   never call it even when it is `Some`.
pub struct ToolCall<'a> {
    pub timeout_seconds: u32,
    pub config: &'a Value,
    pub token: &'a CancellationToken,
    pub armed: bool,
    /// Issue #725: the (lower-cased) names of an `http` effect's own
    /// `headers` whose value `electricity_vm::exec::tool` resolved from a
    /// `{secret: ...}` reference, before building this call -- empty for
    /// every other provider, and for `http` when no header came from a
    /// secret. `HttpPlugin::execute` reads this for two things only:
    /// `params.redirects`' own default (`strip_auth` instead of `follow`
    /// when non-empty), and which headers a followed cross-origin
    /// redirect strips alongside `Authorization`.
    pub secret_headers: &'a [String],
    /// Issue #725: scrubs every secret this dispatch resolved out of a
    /// string, `electricity_tools::secrets::SecretValues::scrub_str`'s own
    /// callback -- always `Some` (issue #600 widened this past `http`:
    /// every provider gets it, since the closure is a cheap no-op when
    /// this dispatch resolved no secret). `HttpPlugin::execute` applies it
    /// to an error body *before* cutting it to `ERROR_EXCERPT_MAX_CHARS`
    /// (`plugins/http.py::HttpPlugin.execute`'s own `scrub_secrets`
    /// parameter); a subprocess-backed tool's own `parse: json` error
    /// applies it to stdout the same way before its own excerpt is cut
    /// (`plugins/_subprocess.py::_parse_json_stdout`'s own `scrub`
    /// parameter).
    pub scrub: Option<&'a dyn Fn(&str) -> String>,
    pub on_live: Option<&'a dyn Fn(process::LiveTail)>,
    /// Issue #720 (#636's own `meta.live` for the `agent` tool): called
    /// with the already-built `meta.live` [`Value`] snapshot while an
    /// `agent` effect's session runs. Unlike [`ToolCall::on_live`], which
    /// hands the caller a raw tail/byte-count and lets it build `meta.live`
    /// itself, [`crate::agent::AgentPlugin::execute`] builds the whole
    /// value (`agent_live::LiveTracker`'s own shape) and this is just the
    /// write -- `None` for every provider but `agent`.
    pub on_agent_live: Option<&'a dyn Fn(Value)>,
    /// The attempt number (1-based) this dispatch is on -- only
    /// `agent`'s own `meta.live.attempt` reads it; every other provider
    /// ignores it.
    pub agent_attempt: u32,
    /// `core/tool.py`'s own `total_tokens_sent`/`total_tokens_received`,
    /// the run's own totals *before* this attempt -- `Some` only once
    /// `agent_attempt > 1`, the same `attempt_index > 0` gate
    /// `core/tool.py`'s own call applies; `None` on the first attempt and
    /// for every other provider. Only `agent`'s own `meta.live.
    /// earlier_attempts` reads it.
    pub agent_earlier_attempts: Option<(Option<i64>, Option<i64>)>,
    /// `ToolDefinition.limited`: true for a tool effect compiled from a
    /// document not run by path. Only [`crate::systemone::SystemOnePlugin`]
    /// reads this.
    pub limited: bool,
    /// `ToolDefinition.confine_to`: the project a limited `systemone`
    /// effect's `within` must stay inside; `None` when not limited, or a
    /// limited document with no project of its own.
    pub confine_to: Option<&'a str>,
    /// The most this step may bring back (`max_output_mb`, issue #1093);
    /// `None` outside a run's own step.
    pub output_limit: Option<&'a OutputLimit>,
}

/// DESIGN.md §8.1's shared tool-plugin trait, mirroring `plugins/
/// base.py::ToolPlugin`.
#[async_trait(?Send)]
pub trait ToolPlugin {
    fn name(&self) -> &str;
    async fn execute(&self, params: Value, call: &ToolCall<'_>) -> Result<ToolResult, ToolError>;
    /// Never panics -- a misbehaving `check()` degrades to `ok: false`
    /// (DESIGN.md §8.1's own comment); the registry, not this
    /// trait, is what actually has to enforce that by catching a panic
    /// at the call site.
    fn check(&self) -> CheckResult;
}

/// A name -> plugin lookup, kept for a caller (`electricity` (lib)'s own
/// `tool_registry()`) that still wants one long-lived instance per
/// provider rather than [`registry::build_plugin`]'s own per-attempt
/// build -- `json` (and, behind `test-tools`, `sleep`/`fail`) have no
/// per-plugin config to go stale between attempts, so a singleton
/// instance is harmless for them; a provider whose builder actually
/// reads `runtime.plugins.<name>` (`shell`, for one) is built
/// fresh per attempt through [`registry::build_plugin`] instead,
/// **not** registered here. An app's own tools (`electricity::Host`) are, for
/// as long as its run takes.
#[derive(Default)]
pub struct ToolRegistry {
    plugins: HashMap<String, Rc<dyn ToolPlugin>>,
    own_names: OwnNames,
}

impl ToolRegistry {
    pub fn new() -> Self {
        ToolRegistry::default()
    }

    /// One with the *tools* of an app. *own_names* has their names, and those of
    /// its adapters, for what judges a document in the middle of the run.
    pub fn of_an_app(tools: impl Iterator<Item = Rc<dyn ToolPlugin>>, own_names: OwnNames) -> Self {
        let named = |tool: Rc<dyn ToolPlugin>| (tool.name().to_string(), tool);
        ToolRegistry {
            plugins: tools.map(named).collect(),
            own_names,
        }
    }

    pub fn own_names(&self) -> &OwnNames {
        &self.own_names
    }

    /// Registers *plugin* under its own [`ToolPlugin::name`], replacing
    /// any plugin already registered under that name.
    pub fn register(&mut self, plugin: Box<dyn ToolPlugin>) {
        self.plugins
            .insert(plugin.name().to_string(), plugin.into());
    }

    pub fn get(&self, provider: &str) -> Option<&dyn ToolPlugin> {
        self.plugins.get(provider).map(|plugin| plugin.as_ref())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct EchoTool;

    #[async_trait(?Send)]
    impl ToolPlugin for EchoTool {
        fn name(&self) -> &str {
            "echo"
        }

        async fn execute(
            &self,
            params: Value,
            _call: &ToolCall<'_>,
        ) -> Result<ToolResult, ToolError> {
            Ok(ToolResult::new(params, Value::Dict(Default::default())))
        }

        fn check(&self) -> CheckResult {
            CheckResult {
                ok: true,
                ..Default::default()
            }
        }
    }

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
    fn registry_looks_up_a_registered_plugin_by_its_own_name() {
        let mut registry = ToolRegistry::new();
        registry.register(Box::new(EchoTool));
        assert!(registry.get("echo").is_some());
        assert!(registry.get("missing").is_none());
    }

    #[tokio::test]
    async fn a_registered_plugin_executes_through_the_trait_object() {
        let mut registry = ToolRegistry::new();
        registry.register(Box::new(EchoTool));
        let plugin = registry.get("echo").unwrap();
        let token = CancellationToken::new();
        let result = plugin
            .execute(Value::Str("hi".to_string()), &call(&token))
            .await
            .unwrap();
        assert_eq!(result.value, Value::Str("hi".to_string()));
        assert!(result.ok);
    }

    #[test]
    fn validate_accepts_a_well_shaped_result() {
        let result = ToolResult::new(Value::None, Value::Dict(Default::default()));
        assert_eq!(result.validate("echo"), Vec::<String>::new());
    }

    #[test]
    fn validate_reports_a_non_dict_raw_by_its_python_type_name() {
        let result = ToolResult::new(Value::None, Value::Str("oops".to_string()));
        assert_eq!(
            result.validate("echo"),
            vec!["echo: 'raw' must be dict, got str".to_string()]
        );
    }

    #[test]
    fn validate_reports_a_negative_exit_code() {
        let mut result = ToolResult::new(Value::None, Value::Dict(Default::default()));
        result.exit_code = Some(-1);
        assert_eq!(
            result.validate("echo"),
            vec!["echo: 'exit_code' must be >= 0, got -1".to_string()]
        );
    }

    #[test]
    fn tool_error_message_defaults_to_runtime_error_with_no_cause() {
        let err = ToolError::message("boom");
        assert_eq!(err.py_class, PyExc::RuntimeError);
        assert_eq!(err.cause, ErrorCause::None);
        assert_eq!(err.to_string(), "boom");
    }
}
