//! `run_tool`: the VM's own tool-dispatch entry point -- looks a `tool`
//! effect's `provider:` up in an [`electricity_tools::ToolRegistry`] and
//! runs it. The dispatch seam itself is final (nothing here is edited
//! to wire a new provider in; callers only build the registry they
//! pass to it); *provider* normalization already matches `plugins/
//! factory.py::build_plugin`'s own `.strip().lower()` (below), and the
//! "unknown provider" text is already exact -- [`electricity_tools::
//! build_plugin`]'s own `"Unknown plugin: 'x'. Supported plugins:
//! ..."`, naming Circuitry's full registry (`electricity_tools::
//! plugin_names::PLUGIN_NAMES`), not just this crate's own
//! [`electricity_tools::ToolRegistry`].
//!
//! [`execute_tool`] is the owning entry point for a `tool`
//! effect -- a close port of `core/tool.py::ToolRuntime.execute`. It
//! owns:
//!
//! - the `meta` reset at the start of every attempt;
//! - the `require_tool` allowlist check and the `allowed_commands`
//!   dispatch-time literal check (`_reject_templated_security_params`/
//!   `_reject_params_json_security_overrides`);
//! - rendering `params`/`params_json` ([`crate::params`]);
//! - `retries`/full-jitter backoff (capped at 60 s) between attempts, a
//!   [`crate::Limiter`] slot held per attempt and released before that
//!   attempt's own backoff sleep, and a CEL `expect:` evaluated against
//!   each successful attempt's own result;
//! - redacting and 64 KiB-capping the result before it is written at
//!   all ([`electricity_redaction`]);
//! - writing the outcome into the store and reporting it to the
//!   [`crate::RunObserver`];
//! - checking the [`CancellationToken`] between attempts and during the
//!   backoff/limiter wait -- unlike an ordinary attempt failure, a
//!   cancellation here bypasses `on_error` entirely (see
//!   [`crate::VmError::Cancelled`]'s own doc comment).
//!
//! The HTTP-family status-code/`Retry-After` machinery (`core/tool.py`'s
//! own `_HTTP_FAMILY_PROVIDERS`/`_is_retryable_failure`) is issue #485's
//! own fill: [`http_family_provider`] below, `meta.status_code`
//! and `Retry-After`-aware backoff in [`execute_tool`]'s own result
//! branch. Still deliberately out of scope for M0-H, all because the
//! only provider this milestone ever dispatches through [`run_tool`] is
//! `json` (issue #431's Scope section):
//! - `meta.binary` (`core/tool.py:822-823`) is generic across every
//!   provider instead, so this gate wires it here:
//!   `json`'s own `ToolResult.raw` never carries a `binary` key, so the
//!   write is still a no-op for every M0 case;
//! - `expect: {mode: model, ...}` -- refused before a run starts
//!   ([`electricity_bytecode::refusal::first_unsupported`]), so
//!   [`ToolOp::expect`] is never anything but
//!   [`electricity_bytecode::ExpectCondition::Cel`] by the time this
//!   function sees it.

mod ask;
pub(crate) use ask::is_question;
mod live;

use crate::adapter::SetTimeout;
use crate::params::{
    ParamsCtx, RenderParamsError, RenderParamsJsonError, deep_merge_params, render_params,
    render_params_json,
};
use crate::store::Slot;
use crate::{CancellationToken, Frame, RunContext, RunObserver, VmError};
use electricity_bytecode::{ExpectCondition, OnError, Op, ParamNode, ToolOp};
use electricity_compiler::library;
use electricity_compiler::tool_param_check::{Given, ParamProblem, param_problems};
use electricity_tools::{ToolCall, ToolRegistry, ToolResult};
use electricity_value::{Dict, Value};
use indexmap::IndexMap;

/// Either half of the plugin a `tool` effect ends up dispatching
/// through -- [`resolve_plugin`]'s own result. An embedder's own
/// long-lived [`electricity_tools::ToolPlugin`] instance borrows
/// straight through; one [`electricity_tools::build_plugin`] just
/// built owns its own box (PR #454: resolving
/// *before* the limiter slot is acquired, as `core/tool.py::
/// ToolRuntime.execute` does, needs a value this enum's own caller can
/// hold across that wait -- a bare `&dyn ToolPlugin` can't borrow from
/// a `Box` [`resolve_plugin`] itself only just created and is about to
/// drop).
pub enum ResolvedPlugin<'a> {
    Registered(&'a dyn electricity_tools::ToolPlugin),
    Built(Box<dyn electricity_tools::ToolPlugin>),
}

impl ResolvedPlugin<'_> {
    pub fn as_dyn(&self) -> &dyn electricity_tools::ToolPlugin {
        match self {
            ResolvedPlugin::Registered(plugin) => *plugin,
            ResolvedPlugin::Built(plugin) => plugin.as_ref(),
        }
    }
}

/// Looks *provider* (a tool effect's own `provider:`) up in *registry*,
/// falling through to [`electricity_tools::build_plugin`] -- `core/
/// tool.py::ToolRuntime.execute`'s own `build_plugin(...)` call,
/// `tool.py:702`, which runs *before* that same attempt's limiter wait
/// (`tool.py:724`) -- [`execute_tool`] calls this first, outside its
/// own acquire `select!`, so a per-plugin config error fails the
/// attempt immediately, never waiting for a concurrency slot it will
/// only turn around and release unused (PR #454).
///
/// *registry* (still [`crate::RunContext::registry`]) is tried first --
/// an embedder's own long-lived [`electricity_tools::ToolPlugin`]
/// instance (or a test double, as this module's own unit tests below
/// still register) always wins when one is registered under
/// *provider*'s own normalized name. Only a *provider* with no such
/// entry falls through to [`electricity_tools::build_plugin`] (issue
/// #449, item 2) -- called fresh on *this* call, i.e. once
/// per attempt, exactly where `core/tool.py::ToolRuntime.execute` calls
/// Python's own `build_plugin` every attempt -- so a per-plugin config
/// error on that path fails just the one attempt. `json` is never
/// registered as a singleton on the production path
/// (`electricity::tool_registry`) for exactly this reason: every
/// attempt builds its own fresh [`electricity_tools::json::JsonTool`]
/// through this same fallback, the way any other `build_plugin`-only
/// provider would.
///
/// `Err` is a typed [`electricity_tools::ToolError`] (PR #454 --
/// a previous revision wrapped it into a bare
/// `VmError::Tool(String)` right here, throwing its own *py_class*/
/// *cause* away before [`execute_tool`] could ever classify a failure
/// for retry or report its real exception class) -- `build_plugin`'s
/// own exact unknown-plugin text (naming Circuitry's **full**
/// registry, [`electricity_tools::PyExc::ValueError`]) for a *provider*
/// neither *registry* nor `build_plugin` knows.
pub fn resolve_plugin<'a>(
    registry: &'a ToolRegistry,
    provider: &str,
    runtime_config: &Value,
) -> Result<ResolvedPlugin<'a>, electricity_tools::ToolError> {
    let normalized = electricity_value::pycompat::py_strip(provider).to_lowercase();
    if let Some(plugin) = registry.get(&normalized) {
        return Ok(ResolvedPlugin::Registered(plugin));
    }
    let own = registry.own_names();
    let plugin = electricity_tools::build_plugin_beside(&normalized, runtime_config, own)?;
    Ok(ResolvedPlugin::Built(plugin))
}

/// Dispatches *params* (already rendered -- `params.rs`'s own job:
/// `{from: ...}` resolved, templates rendered, `params_json`
/// deep-merged; out of scope for this function) through *plugin*
/// ([`resolve_plugin`]'s own result, resolved by the caller *before*
/// this call). *runtime_config* is the merged `runtime:` block
/// [`crate::RunContext::runtime_config`] carries, read again here only
/// for the [`electricity_tools::ToolCall::config`] slice *plugin*'s own
/// `execute` receives (`resolve_plugin`'s own build already read it
/// once, for the build itself; a plugin's own `execute`, e.g. `shell`'s
/// host pin, can still need the same slice again at dispatch time).
///
/// `Err` is the resolved plugin's own raised
/// [`electricity_tools::ToolError`], unchanged. [`execute_tool`] is the
/// one place this crate ever turns it into a [`VmError::Raised`].
#[allow(clippy::too_many_arguments)]
pub async fn run_tool(
    plugin: &ResolvedPlugin<'_>,
    provider: &str,
    params: Value,
    runtime_config: &Value,
    timeout_seconds: u32,
    token: &CancellationToken,
    armed: bool,
    secret_headers: &[String],
    scrub: Option<&dyn Fn(&str) -> String>,
    on_live: Option<&dyn Fn(electricity_tools::process::LiveTail)>,
    on_agent_live: Option<&dyn Fn(electricity_value::Value)>,
    agent_attempt: u32,
    agent_earlier_attempts: Option<(Option<i64>, Option<i64>)>,
    limited: bool,
    confine_to: Option<&str>,
) -> Result<electricity_tools::ToolResult, electricity_tools::ToolError> {
    let normalized = electricity_value::pycompat::py_strip(provider).to_lowercase();
    let config = electricity_tools::registry::plugin_config_slice(runtime_config, &normalized);
    let output_limit = electricity_tools::output_limit::resolve_output_limit(
        &params,
        &normalized,
        runtime_config,
        limited,
    )?;
    let call = ToolCall {
        timeout_seconds,
        config: &config,
        token,
        armed,
        secret_headers,
        scrub,
        on_live,
        on_agent_live,
        agent_attempt,
        agent_earlier_attempts,
        limited,
        confine_to,
        output_limit: Some(&output_limit),
    };
    let result = plugin.as_dyn().execute(params, &call).await;
    // `core/tool.py::_USERS_SERVERS`, of which electricity has this one.
    if normalized != "systemone" {
        return result;
    }
    let shown = |text: String| super::error_for_document(runtime_config, text);
    match result {
        Ok(mut result) => {
            result.stderr = result.stderr.map(shown);
            Ok(result)
        }
        Err(mut err) => {
            err.message = shown(err.message);
            Err(err)
        }
    }
}

/// `core/tool.py::DEFAULT_TOOL_TIMEOUT_SECONDS`.
const DEFAULT_TOOL_TIMEOUT_SECONDS: u32 = 300;

/// `core/tool.py`'s own constants: what an error of a tool's `expect:` calls
/// the limit that it has.
const EFFECT_TIMEOUT_SETTING: &str = "the tool's `timeout_ms`";
const CONFIG_TIMEOUT_SETTING: &str = "`runtime.tools.timeout_seconds`";

/// `core/tool.py::_SECURITY_SENSITIVE_PARAM_KEYS`.
const SECURITY_SENSITIVE_PARAM_KEYS: [&str; 1] = ["allowed_commands"];

/// `core/tool.py::_PARAMS_JSON_FORBIDDEN_KEYS`.
const PARAMS_JSON_FORBIDDEN_KEYS: [&str; 2] = ["allowed_commands", "shell"];

/// `plugins/http.py::_LIMITED_SAVE_TO`.
const LIMITED_SAVE_TO: &str = "only a document run by path may save a response to a file (a \
     limited document, a library entry or a generated plan cannot)";

/// `core/tool.py::_HTTP_FAMILY_PROVIDERS` -- a local copy, not a call
/// into `crate::retry`'s own private `is_http_family_provider` (issue
/// #485's own scope note: `retry.rs` is final apart from later fixes to
/// `parse_retry_after_seconds` itself, issue #778 step 7 included).
/// *provider* is the
/// tool's own `provider:` as written, never normalized -- a ` HTTP `
/// provider still dispatches the `http` plugin (`resolve_plugin`'s own
/// `.strip().lower()`) but is never classified HTTP family, so
/// `meta.status_code` is never written for it and every one of its
/// failures stays unconditionally retryable, exactly as
/// `crate::retry::is_tool_failure_retryable` already keeps for any
/// non-HTTP-family provider.
fn http_family_provider(provider: &str) -> bool {
    matches!(
        provider,
        "http" | "web_fetch" | "webhook" | "linear" | "systemone"
    )
}

/// `core/tool.py::ToolRuntime._resolve_timeout_seconds`. *runtime_config*
/// is the merged `runtime:` block [`RunContext::runtime_config`] carries;
/// a configured `runtime.tools.timeout_seconds` there applies, otherwise
/// this falls through to [`DEFAULT_TOOL_TIMEOUT_SECONDS`]. A `timeout_ms:
/// {from: ...}` is read from *ctx* here, for
/// each attempt (issue #564), and fails with the text `tool`'s own
/// `meta.error` records.
fn resolve_timeout_seconds<R: ParamsCtx>(
    tool: &ToolOp,
    name: &str,
    ctx: &R,
    runtime_config: &Value,
) -> Result<SetTimeout, String> {
    let timeout_ms = crate::exec::resolve_timeout_ms(
        tool.timeout_ms.as_ref(),
        ctx,
        &format!("Tool effect '{name}'"),
    )?;
    // `if self.defn.timeout_ms:` -- falsy, so an explicit `timeout_ms: 0`
    // falls through to `runtime.tools.timeout_seconds` exactly like an
    // absent one does. A negative `timeout_ms` is still truthy (issue
    // #536): `crate::exec::effect_timeout_seconds` ports the same
    // `max(1, ceil(ms / 1000))` rule cof applies to it.
    let (seconds, setting) = match timeout_ms.filter(|&ms| ms != 0) {
        Some(ms) => (
            crate::exec::effect_timeout_seconds(ms),
            EFFECT_TIMEOUT_SETTING,
        ),
        None => (
            configured_timeout_seconds(runtime_config),
            CONFIG_TIMEOUT_SETTING,
        ),
    };
    Ok(SetTimeout {
        seconds,
        setting: Some(setting.to_string()),
    })
}

/// The rest of `_resolve_timeout_seconds`, without a `timeout_ms`.
fn configured_timeout_seconds(runtime_config: &Value) -> u32 {
    let raw = runtime_config
        .as_dict()
        .and_then(|d| d.get(&Value::Str("tools".to_string())))
        .and_then(Value::as_dict)
        .and_then(|d| d.get(&Value::Str("timeout_seconds".to_string())));
    match raw {
        None | Some(Value::None) => DEFAULT_TOOL_TIMEOUT_SECONDS,
        // `max(1, int(raw))` -- a negative/zero value floors to 1, same as
        // any other `int(raw)` result.
        Some(value) => match python_int_floor(value) {
            Some(n) => n.clamp(1, i64::from(u32::MAX)) as u32,
            // `except (TypeError, ValueError): logger.warning("Invalid
            // runtime.tools.timeout_seconds=%r; using %ds", raw,
            // DEFAULT_TOOL_TIMEOUT_SECONDS); return
            // DEFAULT_TOOL_TIMEOUT_SECONDS` (issue #442).
            None => {
                log::warn!(
                    "Invalid runtime.tools.timeout_seconds={}; using {}s",
                    value.py_repr(),
                    DEFAULT_TOOL_TIMEOUT_SECONDS
                );
                DEFAULT_TOOL_TIMEOUT_SECONDS
            }
        },
    }
}

/// `int(raw)`, as far as [`resolve_timeout_seconds`] needs it: `bool`/
/// `int`/`float` coerce the way CPython's `int()` does (including
/// negative values -- the caller's own `max(1, ...)` floors those, just
/// as Python's does), a numeric `str` parses the same way (PEP 515
/// underscores -- `"1_000"` -- included, via
/// [`strip_python_int_underscores`]); anything else (including a
/// non-numeric `str`, a hex literal like `"0x10"`, or a float literal
/// like `"1.5"` -- `int()` takes a base-10 digit string only) is
/// `None`, this function's caller's cue to fall back to the default
/// rather than Python's own `ValueError`/`TypeError` text (never
/// surfaced in state, so there is nothing here to match byte for
/// byte).
fn python_int_floor(value: &Value) -> Option<i64> {
    match value {
        Value::Bool(b) => Some(i64::from(*b)),
        Value::Int(i) => i.to_string().parse().ok(),
        Value::Float(f) if f.is_finite() => Some(f.trunc() as i64),
        Value::Str(s) => strip_python_int_underscores(s.trim())?.parse().ok(),
        _ => None,
    }
}

/// Python's PEP 515 digit-separator rule, as far as
/// [`python_int_floor`] needs it: an `_` is valid only directly between
/// two ASCII digits -- never leading, trailing, doubled, or next to a
/// sign. Returns `None` (an invalid literal, same as CPython's `int()`
/// would raise on it) on any other placement; otherwise every `_` is
/// stripped and the remaining text returned. A value with no `_` at all
/// is returned unchanged.
fn strip_python_int_underscores(s: &str) -> Option<String> {
    if !s.contains('_') {
        return Some(s.to_string());
    }
    let chars: Vec<char> = s.chars().collect();
    for (i, c) in chars.iter().enumerate() {
        if *c != '_' {
            continue;
        }
        let prev_digit = i > 0 && chars[i - 1].is_ascii_digit();
        let next_digit = i + 1 < chars.len() && chars[i + 1].is_ascii_digit();
        if !prev_digit || !next_digit {
            return None;
        }
    }
    Some(chars.into_iter().filter(|c| *c != '_').collect())
}

/// `core/allowlist_gate.py::allowed_tools`/`_installed` -- the run's
/// `enabled_tools`, or `None` (default-open) when
/// *runtime_config*`._allowlists.tools` isn't a list.
fn allowed_tools(runtime_config: &Value) -> Option<Vec<String>> {
    let entry = runtime_config
        .as_dict()?
        .get(&Value::Str("_allowlists".to_string()))?
        .as_dict()?
        .get(&Value::Str("tools".to_string()))?;
    match entry {
        Value::List(items) => Some(
            items
                .iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect(),
        ),
        _ => None,
    }
}

/// `core/allowlist_gate.py::require_tool`/`tool_denial` -- `Err` with the
/// exact `AllowlistError` text once *provider* (canonicalised the way
/// `build_plugin` canonicalises it) isn't in the run's `enabled_tools`.
pub(crate) fn require_tool(provider: &str, runtime_config: &Value) -> Result<(), String> {
    let normalized = electricity_value::pycompat::py_strip(provider).to_lowercase();
    let Some(allowed) = allowed_tools(runtime_config) else {
        return Ok(());
    };
    if allowed.iter().any(|name| name == &normalized) {
        return Ok(());
    }
    let allowed_repr = Value::List(allowed.into_iter().map(Value::Str).collect()).py_repr();
    Err(format!(
        "tool '{normalized}' not in enabled_tools allowlist (enabled: {allowed_repr})"
    ))
}

/// A tool's own `params:`, already compiled -- always [`ParamNode::Map`]
/// (`electricity-compiler::compile::params::build_tool_params` always
/// calls [`ParamNode`]'s own dict-building arm for a `Dict` value, and a
/// document's `params:` is only ever accepted as a mapping at compile
/// time).
fn tool_params_map(params: &ParamNode) -> &IndexMap<Value, ParamNode> {
    match params {
        ParamNode::Map(map) => map,
        _ => unreachable!("electricity-compiler always compiles a tool's params as ParamNode::Map"),
    }
}

/// `core/tool.py::_reject_templated_security_params`'s own dispatch-time
/// literal check, against the *compiled* (unrendered) params tree --
/// `check_no_reference` (`electricity-compiler::compile::params`)
/// already rejects a by-reference `{from: ...}` leaf anywhere inside a
/// security-sensitive key at *compile* time, so the only shapes left for
/// this dispatch-time check to catch are a list item that isn't a plain
/// literal string (compiled to anything but [`ParamNode::Template`]) or
/// one that is a string but still carries literal `{{` template syntax
/// (compiled to [`ParamNode::Template`] either way -- every string param
/// leaf is, regardless of whether it actually uses Mustache syntax; see
/// `electricity-compiler::compile::params::build_param_node`'s own `Str`
/// arm). A value that isn't a list at all is never checked further,
/// matching Python's own `if not isinstance(value, list): continue`.
fn reject_security_sensitive_literal(params: &IndexMap<Value, ParamNode>) -> Result<(), String> {
    let by_reference_text = |key: &str| {
        format!(
            "params.{key} must be a literal list of strings; a by-reference \
             '{{from: ...}}' value is not honoured for this security-sensitive setting."
        )
    };
    for key_name in SECURITY_SENSITIVE_PARAM_KEYS {
        let Some(node) = params.get(&Value::Str(key_name.to_string())) else {
            continue;
        };
        match node {
            ParamNode::List(items) => {
                for item in items {
                    match item {
                        ParamNode::Template(text) => {
                            if text.source.contains("{{") {
                                return Err(format!(
                                    "params.{key_name} must be a literal list of strings; \
                                     a templated value is not honoured for this \
                                     security-sensitive setting."
                                ));
                            }
                        }
                        _ => return Err(by_reference_text(key_name)),
                    }
                }
            }
            // A top-level `{from: ...}` reference would already have
            // failed to compile (`check_no_reference`); kept here anyway
            // so this function stays correct even if that compile-time
            // mirror's own coverage ever narrows.
            ParamNode::From { .. } => return Err(by_reference_text(key_name)),
            _ => {}
        }
    }
    Ok(())
}

/// `core/tool.py::_reject_params_json_security_overrides` -- `Err` the
/// moment a rendered `params_json` overlay tries to set
/// [`PARAMS_JSON_FORBIDDEN_KEYS`] at its own top level.
fn reject_params_json_override(overlay: &Dict) -> Result<(), String> {
    let overridden: Vec<&str> = PARAMS_JSON_FORBIDDEN_KEYS
        .into_iter()
        .filter(|key| overlay.contains_key(&Value::Str(key.to_string())))
        .collect();
    if overridden.is_empty() {
        return Ok(());
    }
    let repr = Value::List(overridden.into_iter().map(Value::from).collect()).py_repr();
    Err(format!(
        "params_json must not set {repr}: security-sensitive settings are only \
         honoured from a document's literal params block."
    ))
}

/// `plugins/systemone.py::reject_overlay_within` -- `params_json` is
/// rendered at run time and can carry generated content, so it never
/// sets `within`: only a document's own literal params do. Checked for
/// `http` and `systemone` only, the same two providers `within` ever
/// applies to.
fn reject_overlay_within(overlay: &Dict) -> Result<(), String> {
    if overlay.contains_key(&Value::Str("within".to_string())) {
        return Err(
            "params_json must not set 'within': it is only honoured from a \
             document's literal params block."
                .to_string(),
        );
    }
    Ok(())
}

/// `plugins/agent.py::reject_overlay_prompt` -- `params_json` is rendered
/// at run time and can carry generated content, so it never supplies
/// `prompt` as `{file: {from: ...}, within: ...}` (a trust boundary, like
/// `systemone`'s `within`), and never replaces a `prompt` the document
/// reads from a file (*prompt_from_file*).
fn reject_overlay_prompt(overlay: &Dict, prompt_from_file: bool) -> Result<(), String> {
    let Some(value) = overlay.get(&Value::Str("prompt".to_string())) else {
        return Ok(());
    };
    if electricity_compiler::prompt_files::is_dispatch_file(value) {
        return Err(
            "params_json must not set params.prompt to {file: {from: <state path>}, \
             within: <dir>}: a prompt file is only honoured from a document's literal \
             params block."
                .to_string(),
        );
    }
    if prompt_from_file {
        return Err(
            "params_json must not set params.prompt: this effect reads params.prompt \
             from a file ({file: {from: <state path>}, within: <dir>}), which \
             params_json cannot replace."
                .to_string(),
        );
    }
    Ok(())
}

/// One `agent` effect's own `params.prompt` of `{file: {from: <state
/// path>}, within: <dir>}` (issue #591), read once before the first
/// attempt (`resolve_agent_prompt_file`'s own caller caches this): the
/// text sent to the session, the `{file, within}` form `meta.
/// params_rendered.prompt` keeps instead of the text, and the `meta.
/// template_files` record.
struct AgentPromptFile {
    text: String,
    form: Dict,
    record: Dict,
}

fn resolve_agent_prompt_file<R: ParamsCtx>(
    source: &electricity_bytecode::DispatchFile,
    ctx: &R,
    tool_name: &str,
) -> Result<AgentPromptFile, String> {
    let raw_path = ctx.resolve_from(&source.path_from);
    let within_value = source
        .within_from
        .as_deref()
        .and_then(|path| ctx.resolve_from(path));
    let read = electricity_compiler::prompt_files::read_dispatch_file(
        source,
        raw_path.as_ref(),
        within_value.as_ref(),
        "params.prompt",
        &format!("Tool effect '{tool_name}'"),
    )?;
    let mut form = Dict::new();
    form.insert(
        Value::Str("file".to_string()),
        Value::Str(read.path.clone()),
    );
    form.insert(
        Value::Str("within".to_string()),
        Value::Str(read.within.clone()),
    );
    let mut record = Dict::new();
    record.insert(
        Value::Str("field".to_string()),
        Value::Str("params.prompt".to_string()),
    );
    record.insert(Value::Str("path".to_string()), Value::Str(read.path));
    record.insert(Value::Str("sha256".to_string()), Value::Str(read.sha256));
    record.insert(
        Value::Str("chars".to_string()),
        Value::from(read.chars as i64),
    );
    Ok(AgentPromptFile {
        text: read.text,
        form,
        record,
    })
}

/// `plugins/http.py::reject_limited_save_to` -- a limited document's
/// `http` effect never saves a file, whatever supplied `save_to` or
/// `within` (`params_json`, or a profile that switched the provider to
/// `http`), checked against the fully rendered params at dispatch.
fn reject_limited_save_to(params: &Dict) -> Result<(), String> {
    for key in ["save_to", "within"] {
        if params.contains_key(&Value::Str(key.to_string())) {
            return Err(format!("HttpPlugin: params['{key}']: {LIMITED_SAVE_TO}."));
        }
    }
    Ok(())
}

/// `core/tool.py::_scrub_result` (issue #725): *result* with every
/// secret this dispatch resolved replaced by its placeholder, wherever
/// the plugin's own output echoes it.
fn scrub_result(
    secrets: &electricity_tools::secrets::SecretValues,
    result: ToolResult,
) -> ToolResult {
    ToolResult {
        value: secrets.scrub(&result.value),
        raw: secrets.scrub(&result.raw),
        stdout: result.stdout.as_deref().map(|s| secrets.scrub_str(s)),
        stderr: result.stderr.as_deref().map(|s| secrets.scrub_str(s)),
        ..result
    }
}

/// `core/tool.py::_capped_raw` -- redacts *raw*, JSON-round-trips it
/// (`core/tool.py`'s own docstring: callers serialize state with plain
/// `json.dumps`, so a raw value only `default=str` can encode must
/// already be normalized here), then replaces it with the truncation
/// marker once that encoding is over [`electricity_redaction::
/// RAW_META_MAX_BYTES`].
fn capped_raw(raw: Value) -> Value {
    let redacted = electricity_redaction::redact(raw);
    let encoded = match electricity_json::dumps_default_str(
        &redacted,
        electricity_json::WriteMode {
            indent: None,
            sort_keys: false,
            ensure_ascii: false,
            separators: electricity_json::Separators::Default,
        },
    ) {
        Ok(text) => text,
        // `except (TypeError, ValueError): return redacted` -- an
        // unhashable/incomparable dict key, which can't occur for a
        // `Value` already held in a `Dict` (every key already proved
        // hashable to get there).
        Err(_) => return redacted,
    };
    match electricity_redaction::cap_raw(encoded.as_bytes()) {
        None => electricity_json::loads(&encoded).unwrap_or(redacted),
        Some(marker) => {
            let mut dict = Dict::new();
            dict.insert(Value::Str("_truncated".to_string()), Value::Bool(true));
            dict.insert(
                Value::Str("_original_bytes".to_string()),
                Value::from(marker.original_bytes as i64),
            );
            dict.insert(
                Value::Str("_preview".to_string()),
                Value::Str(marker.preview),
            );
            Value::Dict(dict)
        }
    }
}

/// `datetime.now(timezone.utc).isoformat()` -- the conformance/golden-
/// corpus normalizer only ever matches the `YYYY-MM-DDTHH:MM:SS` prefix
/// (`electricity/scripts/_run_corpus.py::_ISO_TS_RE`), so this only has
/// to produce that shape, not byte-identical microsecond/offset text.
fn now_iso() -> Value {
    use chrono::SecondsFormat;
    Value::Str(chrono::Utc::now().to_rfc3339_opts(SecondsFormat::Micros, false))
}

/// Test-only now: `execute_tool`'s own `setdefault`-shaped check reads
/// the node's own `IndexMap` directly (`contains_key`), since this
/// function's `None`-on-either collapsing can't tell a `Slot::Node`
/// apart from an absent key; only this module's own tests still read a
/// plain leaf value back out this way.
#[cfg(test)]
fn get_leaf(node: &crate::NodeRef, key: &str) -> Option<Value> {
    match node.borrow().get(&Value::Str(key.to_string())) {
        Some(Slot::Value(v)) => Some(v.clone()),
        _ => None,
    }
}

fn pop_leaf(node: &crate::NodeRef, key: &str) {
    node.borrow_mut().shift_remove(&Value::Str(key.to_string()));
}

fn set_leaf(store: &crate::Store, node: &crate::NodeRef, key: &str, value: Value) {
    store.set_leaf(node, Value::Str(key.to_string()), value);
}

/// *node*'s own *key*, materialized (`Value::None` when absent) --
/// `core/tool.py`'s own plain `meta.get(key)` reads, for building a
/// `meta.attempts` entry -- `exec::use_::read_key`'s own counterpart.
fn read_key(store: &crate::Store, node: &crate::NodeRef, key: &str) -> Value {
    let slot = node.borrow().get(&Value::Str(key.to_string())).cloned();
    match slot {
        None => Value::None,
        Some(Slot::Value(v)) => v,
        Some(Slot::Node(child)) => store.snapshot(&child),
    }
}

fn has_key(node: &crate::NodeRef, key: &str) -> bool {
    node.borrow().contains_key(&Value::Str(key.to_string()))
}

/// One `meta.attempts` entry for a tool -- `core/tool.py::_attempt_entry`'s
/// counterpart. `exit_code`/`status_code` are included only when this
/// attempt's own `meta` carries them -- today, every tool sets
/// `exit_code` (`None` for a non-process plugin) and only the
/// HTTP-family plugins ever set `status_code`.
fn attempt_entry(
    store: &crate::Store,
    meta_node: &crate::NodeRef,
    created_at: Value,
    completed_at: Value,
    value: Value,
    error: Option<String>,
) -> Value {
    let mut entry = Dict::new();
    entry.insert(Value::from("created_at"), created_at);
    entry.insert(Value::from("completed_at"), completed_at);
    entry.insert(Value::from("value"), value);
    entry.insert(
        Value::from("error"),
        error.map(Value::Str).unwrap_or(Value::None),
    );
    entry.insert(Value::from("expect"), read_key(store, meta_node, "expect"));
    if has_key(meta_node, "exit_code") {
        entry.insert(
            Value::from("exit_code"),
            read_key(store, meta_node, "exit_code"),
        );
    }
    if has_key(meta_node, "status_code") {
        entry.insert(
            Value::from("status_code"),
            read_key(store, meta_node, "status_code"),
        );
    }
    Value::Dict(entry)
}

/// `core/tool.py::_write_attempts` -- `meta.attempts`, always written as
/// `meta`'s last key -- same contract as `exec::use_::write_attempts`.
fn write_attempts(store: &crate::Store, meta_node: &crate::NodeRef, attempts: &[Value]) {
    pop_leaf(meta_node, "attempts");
    set_leaf(store, meta_node, "attempts", Value::List(attempts.to_vec()));
}

/// Everything rendering a tool's `params`/`params_json`/top-level
/// `prompt`/`model` (`core/tool.py::ToolRuntime.execute`'s own render
/// block, up to and including `rendered = {**top_level, **params}`) can
/// fail with, already flattened to its own `Display` text -- the only
/// thing a caller here ever needs it for.
fn render_tool_call<R: ParamsCtx>(
    name: &str,
    tool: &ToolOp,
    ctx: &R,
    declared_prompts: &indexmap::IndexMap<String, String>,
    effect_names: &std::collections::BTreeSet<String>,
    runtime_config: &Value,
) -> Result<Dict, String> {
    let mut rendered: Dict = Dict::new();
    if let Some(prompt) = &tool.prompt {
        let text = crate::compose::render_with_composition(
            &prompt.source,
            ctx,
            declared_prompts,
            effect_names,
            "prompt",
            matches!(prompt.escape, electricity_bytecode::Escape::Html),
        )?;
        rendered.insert(Value::Str("prompt".to_string()), Value::Str(text));
    }
    if let Some(model) = &tool.model {
        rendered.insert(Value::Str("model".to_string()), Value::Str(model.clone()));
    }

    // A `cel` effect's own params are literal (#723): `electricity-compiler::
    // compile::params::build_cel_params` already parsed and scope-checked
    // `expr` as written, so they are never rendered -- no `{from: ...}` read,
    // no Mustache render, never set by `params_json` (`build_cel_params`
    // rejects that at compile time, so `tool.params_json` is always `None`
    // here). `dict(self.defn.params)` in `core/tool.py::ToolRuntime.execute`.
    if let ParamNode::Literal(Value::Dict(literal)) = &tool.params {
        for (key, value) in literal {
            rendered.insert(key.clone(), value.clone());
        }
        return Ok(rendered);
    }

    reject_security_sensitive_literal(tool_params_map(&tool.params))?;
    let mut params = render_params(
        name,
        tool_params_map(&tool.params),
        ctx,
        declared_prompts,
        effect_names,
    )
    .map_err(|err: RenderParamsError| err.to_string())?;
    if let Some(params_json) = &tool.params_json {
        let overlay = render_params_json(&params_json.source, ctx, declared_prompts, effect_names)
            .map_err(|err: RenderParamsJsonError| err.to_string())?;
        reject_params_json_override(&overlay)?;
        let normalized_provider =
            electricity_value::pycompat::py_strip(&tool.provider).to_lowercase();
        if normalized_provider == "systemone" || normalized_provider == "http" {
            reject_overlay_within(&overlay)?;
        }
        if normalized_provider == "agent" {
            reject_overlay_prompt(&overlay, tool.prompt_file.is_some())?;
        }
        params = deep_merge_params(params, overlay);
    }
    if tool.limited
        && electricity_value::pycompat::py_strip(&tool.provider).to_lowercase() == "http"
    {
        reject_limited_save_to(&params)?;
    }
    for (key, value) in params {
        rendered.insert(key, value);
    }
    // What the tool turned out to be asked for, on top of its own tags: a file
    // a template named, say.
    electricity_config::require_within_ceiling(
        &format!("tool '{}'", tool.provider),
        &electricity_config::tool_capabilities(
            &tool.provider,
            Some(&rendered),
            electricity_config::Params::Final,
        ),
        runtime_config,
    )
    .map_err(|err| err.message)?;
    Ok(rendered)
}

/// What the tool would refuse of *rendered*, or what it leaves out of it. A step
/// without `params_json` is only refused for a value that the tool would do
/// something else with, as a check has looked at the rest.
fn check_rendered_params(
    tool: &ToolOp,
    name: &str,
    rendered: &Value,
) -> Result<Vec<String>, String> {
    let given = Given {
        is_rendered: true,
        ..Given::default()
    };
    let none = Dict::new();
    let problems = param_problems(&tool.provider, rendered.as_dict().unwrap_or(&none), &given);
    let has_params_json = tool.params_json.is_some();
    let (refused, left_out): (Vec<_>, Vec<_>) = problems
        .into_iter()
        .filter(|it| has_params_json || (it.is_error && it.is_strict))
        .partition(|it| it.is_error);
    if !refused.is_empty() {
        let refused: Vec<String> = refused.into_iter().map(|it| it.sentence).collect();
        return Err(format!("Tool effect '{name}': {}", refused.join("; ")));
    }
    // `cel` has literal params, and nothing of its own to leave out.
    if left_out.is_empty() {
        return Ok(Vec::new());
    }
    // A check has said it of a name that the document itself has.
    let own = tool_params_map(&tool.params);
    let is_news = |problem: &ParamProblem| {
        !(problem.is_unknown_name()
            && problem
                .key
                .as_ref()
                .is_some_and(|key| own.contains_key(key)))
    };
    let news = left_out.into_iter().filter(is_news);
    Ok(news.map(|problem| problem.sentence).collect())
}

/// The `cel` tool's own dispatch (#723): `plugins/cel.py::CelPlugin.
/// evaluate`, called by `core/tool.py::ToolRuntime.execute` directly
/// (`isinstance(plugin, CelPlugin)`) instead of through `plugin.execute`
/// -- *rendered* is this effect's own literal params
/// ([`render_tool_call`]'s own cel branch above), *ctx* the same live
/// scope an `if`/`while` CEL condition at this position would see
/// ([`ParamsCtx::cel_state`], the same narrowed read an `if`/`while`
/// CEL condition at this position gets). No I/O, no capability, no
/// plugin registry.
fn evaluate_cel_tool<R: ParamsCtx>(
    rendered: &Value,
    ctx: &R,
) -> Result<ToolResult, electricity_tools::ToolError> {
    let dict = rendered.as_dict();
    let expr = dict
        .and_then(|d| d.get(&Value::Str("expr".to_string())))
        .and_then(Value::as_str)
        .expect("build_cel_params guarantees params.expr is a non-empty string");
    let strict = matches!(
        dict.and_then(|d| d.get(&Value::Str("strict".to_string()))),
        Some(Value::Bool(true))
    );
    let state = ctx.cel_state(expr);
    // `core/cel_eval.py::evaluate_cel_value` raises `CelEvaluationError` for
    // every evaluation failure, including a strict unset path and a result
    // with no JSON form; the schema mismatch below is a plain `ValueError`
    // (`plugins/cel.py::CelPlugin.evaluate`).
    let value = electricity_cel::evaluate_value(expr, &state, strict).map_err(|err| {
        electricity_tools::ToolError {
            py_class: electricity_tools::PyExc::CelEvaluationError,
            message: err.to_string(),
            cause: electricity_tools::ErrorCause::None,
        }
    })?;
    if let Some(Value::Dict(_)) = dict.and_then(|d| d.get(&Value::Str("schema".to_string()))) {
        let schema = dict
            .and_then(|d| d.get(&Value::Str("schema".to_string())))
            .expect("just matched Some(Value::Dict(_)) above");
        match electricity_schema::cel_schema_errors(schema, &value) {
            electricity_schema::SchemaErrorList::Valid => {}
            electricity_schema::SchemaErrorList::Invalid(errors) => {
                return Err(electricity_tools::ToolError {
                    py_class: electricity_tools::PyExc::ValueError,
                    message: format!(
                        "cel: the result does not match params.schema: {}",
                        errors.join("; ")
                    ),
                    cause: electricity_tools::ErrorCause::None,
                });
            }
            electricity_schema::SchemaErrorList::SchemaError(message) => {
                return Err(electricity_tools::ToolError {
                    py_class: electricity_tools::PyExc::ValueError,
                    message,
                    cause: electricity_tools::ErrorCause::None,
                });
            }
        }
    }
    let mut raw = Dict::new();
    raw.insert(Value::Str("expr".to_string()), Value::Str(expr.to_string()));
    Ok(ToolResult::new(value, Value::Dict(raw)))
}

/// `core/tool.py::ToolRuntime._secret_headers` (issue #725): which of
/// *compiled*'s literal `params.headers` references are actually
/// present in *rendered*'s own `headers`, by header name -- the
/// detection half only, no resolution (cof's own split: `_secret_headers`
/// never calls `dispatch_secrets.resolve`, so `meta.params_rendered` can
/// already show the placeholder before any resolution is attempted,
/// below). Runs for every `http` dispatch, not only when *compiled* is
/// non-empty: `headers` can still name a `{secret: ...}`-shaped value
/// some other way (`params_json`, a list of pairs instead of a
/// mapping), which is always an error. `Ok(None)` when `headers` names
/// no secret at all (the common case, including every non-`http` tool,
/// whose `compiled` is always empty); `Err` when a header's rendered
/// value looks like a reference but isn't honoured -- a mapping's value
/// that doesn't match a literal one at the same header name exactly, or
/// any secret-shaped value reached through a list of pairs instead of a
/// mapping at all.
fn find_secret_headers(
    name: &str,
    compiled: &IndexMap<String, electricity_bytecode::secrets::SecretRef>,
    rendered: &Value,
) -> Result<
    Option<IndexMap<String, electricity_bytecode::secrets::SecretRef>>,
    electricity_tools::ToolError,
> {
    let headers_value = rendered
        .as_dict()
        .and_then(|d| d.get(&Value::Str("headers".to_string())));
    let is_dict = matches!(headers_value, Some(Value::Dict(_)));
    let pairs: Vec<(Value, Value)> = match headers_value {
        Some(Value::Dict(headers)) => headers
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect(),
        Some(Value::List(items)) => items
            .iter()
            .filter_map(|item| match item {
                Value::List(pair) if pair.len() == 2 => Some((pair[0].clone(), pair[1].clone())),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    };
    let mut found: IndexMap<String, electricity_bytecode::secrets::SecretRef> = IndexMap::new();
    for (key, value) in &pairs {
        if !electricity_bytecode::secrets::has_secret_key(value) {
            continue;
        }
        let header_name = key.py_str();
        let rendered_ref = electricity_bytecode::secrets::secret_ref(value);
        let compiled_ref = compiled.get(&header_name);
        if !is_dict || rendered_ref.is_none() || compiled_ref != rendered_ref.as_ref() {
            return Err(electricity_tools::ToolError::message(format!(
                "Tool effect '{name}' params.headers.{header_name}: a {{secret: ...}} \
                 value is honoured only when the document writes it in params.headers \
                 itself."
            )));
        }
        found.insert(
            header_name,
            compiled_ref
                .cloned()
                .expect("compiled_ref == rendered_ref.as_ref(), checked above"),
        );
    }
    if found.is_empty() {
        return Ok(None);
    }
    Ok(Some(found))
}

/// The second half of [`find_secret_headers`]'s own split: actually
/// resolves *detected*'s references (caching each in *secrets* for the
/// rest of this dispatch), replacing their values in *headers* --
/// *rendered*'s own `headers`, already known to be a mapping (the only
/// shape [`find_secret_headers`] ever returns `Some` for).
async fn resolve_detected_headers(
    headers: &Dict,
    detected: &IndexMap<String, electricity_bytecode::secrets::SecretRef>,
    runtime_config: &Value,
    token: &CancellationToken,
    armed: bool,
    secrets: &mut electricity_tools::secrets::SecretValues,
) -> Result<Dict, electricity_tools::ToolError> {
    let mut new_headers = headers.clone();
    for (header_name, secret_ref) in detected {
        let resolved = secrets
            .resolve(
                &secret_ref.name,
                &secret_ref.prefix,
                runtime_config,
                token,
                armed,
            )
            .await?;
        new_headers.insert(Value::Str(header_name.clone()), Value::Str(resolved));
    }
    Ok(new_headers)
}

/// `core/tool.py::ToolRuntime._runtime_with_env_secrets` (issue #725):
/// *runtime_config* with every `{secret: ...}` value of this provider's
/// own `runtime.plugins.<name>.env` resolved, caching each in *secrets*.
/// `Ok(None)` (use *runtime_config* unchanged) whenever that `env` names
/// no secret at all -- true for every provider that reads no host `env`
/// override, and for one that does but whose `env` is plain strings.
async fn resolve_env_secrets(
    provider: &str,
    runtime_config: &Value,
    token: &CancellationToken,
    armed: bool,
    secrets: &mut electricity_tools::secrets::SecretValues,
) -> Result<Option<Value>, electricity_tools::ToolError> {
    let normalized = electricity_value::pycompat::py_strip(provider).to_lowercase();
    let Some(plugins) = runtime_config
        .as_dict()
        .and_then(|d| d.get(&Value::Str("plugins".to_string())))
        .and_then(Value::as_dict)
    else {
        return Ok(None);
    };
    let Some(Value::Dict(cfg)) = plugins.get(&Value::Str(normalized.clone())) else {
        return Ok(None);
    };
    let Some(Value::Dict(env)) = cfg.get(&Value::Str("env".to_string())) else {
        return Ok(None);
    };
    for (var, value) in env {
        if let Some(problem) = electricity_bytecode::secrets::secret_ref_error(value)
            .filter(|_| electricity_bytecode::secrets::has_secret_key(value))
        {
            return Err(electricity_tools::ToolError::message(format!(
                "runtime.plugins.{normalized}.env.{}: {problem}.",
                var.py_str()
            )));
        }
    }
    let refs: Vec<(Value, electricity_bytecode::secrets::SecretRef)> = env
        .iter()
        .filter_map(|(var, value)| {
            electricity_bytecode::secrets::secret_ref(value).map(|r| (var.clone(), r))
        })
        .collect();
    if refs.is_empty() {
        return Ok(None);
    }
    let mut new_env = env.clone();
    for (var, secret_ref) in refs {
        let resolved = secrets
            .resolve(
                &secret_ref.name,
                &secret_ref.prefix,
                runtime_config,
                token,
                armed,
            )
            .await?;
        new_env.insert(var, Value::Str(resolved));
    }
    let mut new_cfg = cfg.clone();
    new_cfg.insert(Value::Str("env".to_string()), Value::Dict(new_env));
    let mut new_plugins = plugins.clone();
    new_plugins.insert(Value::Str(normalized), Value::Dict(new_cfg));
    let mut new_runtime = runtime_config
        .as_dict()
        .cloned()
        .expect("checked Some(Dict) above via plugins lookup");
    new_runtime.insert(Value::Str("plugins".to_string()), Value::Dict(new_plugins));
    Ok(Some(Value::Dict(new_runtime)))
}

/// A single `tool` effect's own owning entry point -- a close port of
/// `core/tool.py::ToolRuntime.execute`. See this module's own doc
/// comment for the full behavioural mapping and this milestone's
/// deliberately out-of-scope pieces.
#[allow(clippy::too_many_arguments)]
pub async fn execute_tool<R: ParamsCtx>(
    op: &Op,
    tool: &ToolOp,
    store: &crate::Store,
    parent: &crate::NodeRef,
    ctx: &R,
    frame: &Frame,
    run_ctx: &RunContext<'_>,
    observer: &dyn RunObserver,
    token: &CancellationToken,
) -> Result<(), VmError> {
    // `ToolRuntime.__init__`'s own `drops_parsed_stdout` read (#592).
    // Validated before the run starts (`pre_input_checks`); a bad value that
    // got here anyway fails the run rather than recording the text in full.
    let drop_parsed_stdout = electricity_config::drops_parsed_stdout(Some(run_ctx.runtime_config))
        .map_err(|message| VmError::Raised {
            py_class: electricity_tools::PyExc::ValueError,
            message,
            cause: electricity_tools::ErrorCause::None,
            cause_class: None,
        })?;
    let name = op
        .name
        .as_deref()
        .expect("a tool effect's own Op always carries a name");
    let name_key = Value::Str(name.to_string());

    let effect_node = store
        .ensure_dict(parent, name_key)
        .map_err(|err| VmError::tool(err.to_string()))?;
    // `node.setdefault("value", None)` -- a plain presence check, unlike
    // `get_leaf`'s own `None`-on-promoted-dict behaviour, so a `Slot::Node`
    // already there (e.g. a nested-dict value written by an earlier
    // attempt) is never clobbered back to a leaf `None`.
    if !effect_node
        .borrow()
        .contains_key(&Value::Str("value".to_string()))
    {
        set_leaf(store, &effect_node, "value", Value::None);
    }
    let meta_node = store
        .ensure_dict(&effect_node, Value::Str("meta".to_string()))
        .map_err(|err| VmError::tool(err.to_string()))?;
    // Cleared here, once per pass, not per attempt -- a pass that ends
    // up making only one attempt must not keep a reused node's earlier
    // pass's meta.attempts around (#668).
    pop_leaf(&meta_node, "attempts");

    // An optional label (#861), rendered against the same context
    // params/params_json render against, right before start fires --
    // `logger.warning("Tool %r: %s", ...)` on a render failure, the
    // same `log::warn!`-only convention (no `meta.warnings`) every
    // other label warning in this PR uses.
    let (label, label_warning) = super::render_effect_label(op.label.as_ref(), ctx);
    if let Some(warning) = label_warning {
        let name_repr = Value::Str(name.to_string()).py_repr();
        log::warn!("Tool {name_repr}: {warning}");
    }
    if let Some(label) = &label {
        set_leaf(store, &meta_node, "label", Value::Str(label.clone()));
    } else {
        pop_leaf(&meta_node, "label");
    }

    // `store.fire_effect_start(self.defn.name, node)` -- before
    // `require_tool`, so a denial below leaves this call's own
    // start/complete pair unbalanced, exactly as Python's own
    // `AllowlistError` (never caught, so `fire_effect_complete` is never
    // reached either) does.
    let effect_path = frame.effect_path(&op.path);
    let instance = observer.effect_start(&effect_path, label.as_deref());

    let is_ask = ask::is_ask(&tool.provider);
    // A question is asked once: another attempt would take another answer.
    let max_attempts = match is_ask {
        true => 1,
        false => tool.retries.max_attempts.max(1),
    };
    let base_backoff_ms = tool.retries.backoff_ms;

    if let Err(denial) = require_tool(&tool.provider, run_ctx.runtime_config) {
        return Err(VmError::tool(denial));
    }
    // Whatever put this effect here, it does no more than the document was
    // consented for: a generated plan is checked as a whole before it runs,
    // and this holds for what that check can't see.
    electricity_config::require_within_ceiling(
        &format!("tool '{}'", tool.provider),
        &electricity_config::capabilities_of(&tool.provider),
        run_ctx.runtime_config,
    )
    .map_err(|err| VmError::tool(err.message))?;
    // An app's own tool has no capability that somebody could consent to.
    if electricity_config::capability_ceiling(run_ctx.runtime_config).is_some() {
        let own = run_ctx.registry.own_names();
        if let Some(refused) = library::refused_own_tool(&tool.provider, own) {
            return Err(VmError::tool(refused));
        }
    }

    // The secrets this pass resolved (issue #725): resolved once, at
    // dispatch, and scrubbed out of everything the plugin returns or
    // raises -- one `SecretValues` for this whole effect dispatch, not
    // per attempt, so a retried attempt reuses the same cached value
    // rather than resolving (and risking a different answer from) a
    // `command` secret twice.
    let mut dispatch_secrets = electricity_tools::secrets::SecretValues::new();
    let mut next_delay_ms = base_backoff_ms;
    // Every attempt this pass makes, oldest first (#668) -- written to
    // meta.attempts only once more than one attempt has run, exactly
    // when meta.retries_used is also set.
    let mut retry_attempts: Vec<Value> = Vec::new();
    // `core/tool.py`'s own `total_tokens_sent`/`total_tokens_received`
    // locals (issue #724): accumulated across every attempt of this
    // pass, written to `meta.tokens_sent_total`/`.tokens_received_total`
    // whenever a plugin result carries a token count -- `systemone` is
    // the only provider that ever does.
    let mut total_tokens_sent: Option<i64> = None;
    let mut total_tokens_received: Option<i64> = None;
    // #627: same accumulation, but absent from `meta` entirely until at
    // least one attempt reports one -- unlike the two above, which
    // `meta` always carries, `null` or not.
    let mut total_tokens_cached_in: Option<i64> = None;
    let mut total_tokens_cache_write: Option<i64> = None;
    // Issue #720: an `agent` effect's `params.prompt` of `{file: {from:
    // <state path>}, within: <dir>}` (issue #591) is read once, before
    // the first attempt -- a retry and the session's own repair turn use
    // that same text (`core/tool.py:871-879`'s own `attempt_index == 0`
    // guard, ported as a cache filled on the first attempt and reused by
    // every later one, rather than re-checking an index each time).
    let is_agent_provider =
        electricity_value::pycompat::py_strip(&tool.provider).to_lowercase() == "agent";
    let mut agent_prompt_file: Option<Result<AgentPromptFile, String>> = None;
    for attempt_index in 0..max_attempts {
        if attempt_index > 0 {
            if token.is_set() {
                return Err(VmError::Cancelled);
            }
            tokio::select! {
                // First: a signal that came while this slept starts no attempt.
                biased;
                () = token.cancelled() => return Err(VmError::Cancelled),
                () = tokio::time::sleep(std::time::Duration::from_millis(u64::from(next_delay_ms))) => {}
            }
        }

        // The per-attempt `meta` reset, in Python's own order. `created_at`
        // is set only on this pass's first attempt (#421): the start of a
        // retried tool's final attempt is not when it started.
        let attempt_started_at = now_iso();
        if attempt_index == 0 {
            set_leaf(store, &meta_node, "created_at", attempt_started_at.clone());
        }
        set_leaf(store, &meta_node, "completed_at", Value::None);
        set_leaf(
            store,
            &meta_node,
            "provider",
            Value::Str(tool.provider.clone()),
        );
        set_leaf(store, &meta_node, "error", Value::None);
        set_leaf(store, &meta_node, "stdout", Value::None);
        set_leaf(store, &meta_node, "stderr", Value::None);
        set_leaf(store, &meta_node, "exit_code", Value::None);
        pop_leaf(&meta_node, "binary");
        pop_leaf(&meta_node, "status_code");
        pop_leaf(&meta_node, "raw");
        pop_leaf(&meta_node, "expect");
        pop_leaf(&meta_node, "question");
        pop_leaf(&meta_node, "retries_used");
        pop_leaf(&meta_node, "tokens_sent");
        pop_leaf(&meta_node, "tokens_received");
        pop_leaf(&meta_node, "tokens_sent_total");
        pop_leaf(&meta_node, "tokens_received_total");
        pop_leaf(&meta_node, "tokens_cached_in");
        pop_leaf(&meta_node, "tokens_cache_write");
        pop_leaf(&meta_node, "tokens_cached_in_total");
        pop_leaf(&meta_node, "tokens_cache_write_total");
        pop_leaf(&meta_node, "cost_usd");
        pop_leaf(&meta_node, "stdout_chars");
        pop_leaf(&meta_node, "stdout_sha256");
        pop_leaf(&meta_node, "template_files");
        pop_leaf(&meta_node, "warnings");
        pop_leaf(&meta_node, "params_rendered");
        pop_leaf(&meta_node, "dry_run");
        pop_leaf(&meta_node, "live");
        set_leaf(store, &meta_node, "waiting_for", Value::None);
        // Published the moment a fresh attempt's own `meta` is visible,
        // the same way `--live-state` would catch up with Python's own
        // plain dict mutations here (never behind a `store.set` of their
        // own, but always live through the same shared node) --
        // electricity's own live-state mirror only ever learns a run changed shape by
        // polling `RunObserver::write`'s own call count, never by
        // diffing the store itself.
        observer.write();

        let mut failure: Option<electricity_tools::ToolError> = None;
        // Issue #485: `meta.status_code`'s own value, when a
        // returned result's `raw.status` was an int *and* this
        // provider is HTTP family (`is_http_family_provider`, below).
        // Threaded past the big `match` below so the retry
        // classification after it can pass the real status instead of
        // M0-H's own hard-coded `None` (`core/tool.py::ToolRuntime.
        // _is_retryable_failure`'s own *status_code* argument).
        let mut http_status_for_retry: Option<u16> = None;
        // The plugin's own *original* `result.raw.headers`'s own
        // `retry-after`/`Retry-After` value, captured before
        // `capped_raw` redacts/consumes `result.raw` below. Only ever
        // set on an `ok: false` returned result -- never a raised
        // failure or a failed `expect:` (issue #485).
        let mut retry_after_for_backoff: Option<String> = None;
        // Issue #724: this attempt's own `result.tokens_sent`/
        // `.tokens_received`, threaded past the big `match` below the
        // same way -- written to `meta.tokens_sent`/`.tokens_received`
        // only once this attempt is the one that decided the pass's
        // outcome (the tail end below, success only).
        let mut attempt_tokens_sent: Option<i64> = None;
        let mut attempt_tokens_received: Option<i64> = None;
        let mut attempt_tokens_cached_in: Option<i64> = None;
        let mut attempt_tokens_cache_write: Option<i64> = None;
        // Issue #720: `agent`'s own `cost_usd`, written to `meta.cost_usd`
        // only once this attempt is the one that decided the pass's
        // outcome -- the same "attempt, not total" rule `tokens_sent`/
        // `tokens_received` (not their own `_total` siblings) already
        // follow; `agent` is the only provider that ever reports one.
        let mut attempt_cost_usd: Option<f64> = None;
        // `core/tool.py:838-840`'s own `retryable = True` on *any* failed
        // `expect:` check, raised or not, overriding whatever this
        // provider's own HTTP-family status/cause classification would
        // otherwise say -- unlike an HTTP status, a failed `expect:`
        // carries no classification of its own, and the motivating case
        // (a flaky image-generation result) is exactly "try again".
        // Set only in the two `expect` branches below, never the
        // dispatch-failure branch
        // above them.
        let mut expect_failed = false;
        // `core/tool.py`'s own `timeout_unresolved` (issue #564): a
        // `timeout_ms: {from: ...}` with no usable value is never
        // retried -- a retry reads the same state.
        let mut timeout_unresolved = false;
        // This attempt's own `meta.attempts` entry value (#668): `None`
        // unless dispatch actually reached a result -- the effect
        // node's own `value` leaf isn't reset per attempt, so reading
        // it back here on an early failure could show a reused node's
        // earlier pass.
        let mut entry_value = Value::None;
        // `core/tool.py`'s own `secret_unresolved` (issue #725): a
        // secret that failed to resolve, or a header that looks like a
        // reference but isn't the document's own literal one, is never
        // retried -- a retry would hit the same failure.
        let mut secret_unresolved = false;
        // Issue #720 (#591): a prompt file that could not be read is
        // never retried either -- a retry reads the same file; read
        // strictly *before* `render_tool_call` so a failure here --
        // like Python's own `core/tool.py:871-879`, outside its own
        // params-render `try` entirely -- never reaches params
        // rendering at all, and so never writes `meta.params_rendered`/
        // `.template_files` for this attempt (`c591-agent-prompt-file`'s
        // own `missing_file`/`outside_within`/`not_utf8` effects pin
        // this: `meta` stops at `waiting_for`, with neither key).
        let mut prompt_file_unread = false;
        // #772: a dispatch-time refusal (this document carries limits,
        // and this attempt's final provider/params break one of them)
        // is never retried either -- a retry would see the same
        // provider and the same rendered params.
        let mut dispatch_refused = false;
        let mut param_warnings: Vec<String> = Vec::new();
        if is_agent_provider && attempt_index == 0 {
            if let Some(source) = &tool.prompt_file {
                agent_prompt_file = Some(resolve_agent_prompt_file(source, ctx, name));
            }
        }
        if let Some(Err(message)) = &agent_prompt_file {
            prompt_file_unread = true;
            failure = Some(electricity_tools::ToolError::message(message.clone()));
        }

        if let (true, Some(refused)) = (is_ask, ask::refused_of(tool)) {
            failure = Some(refused);
        }

        let render_result = if failure.is_some() {
            None
        } else {
            Some(render_tool_call(
                name,
                tool,
                ctx,
                run_ctx.declared_prompts,
                run_ctx.effect_names,
                run_ctx.runtime_config,
            ))
        };
        match render_result {
            None => {}
            Some(Err(message)) => {
                failure = Some(electricity_tools::ToolError::message(message));
            }
            Some(Ok(mut rendered)) => {
                let mut agent_prompt_record: Option<Dict> = None;
                if let Some(Ok(resolved)) = &agent_prompt_file {
                    rendered.insert(
                        Value::Str("prompt".to_string()),
                        Value::Dict(resolved.form.clone()),
                    );
                    agent_prompt_record = Some(resolved.record.clone());
                }
                let rendered_value = Value::Dict(rendered);

                // The authoritative check (#772): right before this tool
                // effect dispatches, on every attempt, against its final
                // provider and params -- after Mustache rendering and the
                // params_json merge above, which the compile-time check on
                // the parsed child document (`exec::use_`'s own
                // generated-document check) never sees. A no-op when this
                // document carries no limits.
                if failure.is_none() {
                    let dispatch_violations = crate::generated_doc::dispatch_errors(
                        &tool.provider,
                        rendered_value.as_dict(),
                        frame,
                        name,
                        run_ctx.registry.own_names(),
                    );
                    if !dispatch_violations.is_empty() {
                        dispatch_refused = true;
                        failure = Some(electricity_tools::ToolError::message(
                            dispatch_violations.join("; "),
                        ));
                    }
                }

                let is_http =
                    electricity_value::pycompat::py_strip(&tool.provider).to_lowercase() == "http";

                // Issue #725: which of an `http` effect's literal
                // `params.headers` secret reference(s) are present this
                // attempt (and validated against whatever `params_json`
                // may have changed about `headers` since compile time) --
                // detection only, so the placeholder below can be written
                // into `meta.params_rendered` before any resolution is
                // even attempted, matching cof's own ordering.
                let detected_headers = if is_http {
                    find_secret_headers(name, &tool.secret_headers, &rendered_value)
                } else {
                    Ok(None)
                };
                if let Err(err) = &detected_headers {
                    secret_unresolved = true;
                    failure = Some(err.clone());
                }

                // `plugin_params` in `core/tool.py`: the headers a resolved
                // secret actually dispatches with; `rendered_value` itself
                // (and therefore `meta.params_rendered`) keeps the
                // placeholder-shaped reference, never the real value.
                let mut dispatch_value = rendered_value.clone();
                // Issue #720: the dispatched `params.prompt` is the file's
                // real text; `rendered_value` (and so `meta.params_rendered`)
                // already carries the `{file, within}` form instead, inserted
                // above -- the same split `dispatch_secrets`' own resolved
                // headers use below.
                if let Some(Ok(resolved)) = &agent_prompt_file {
                    if let Value::Dict(dict) = &mut dispatch_value {
                        dict.insert(
                            Value::Str("prompt".to_string()),
                            Value::Str(resolved.text.clone()),
                        );
                    }
                }
                let mut params_rendered_record =
                    electricity_redaction::redact(rendered_value.clone());
                if let Ok(Some(detected)) = &detected_headers {
                    if let Value::Dict(record) = &mut params_rendered_record {
                        if let Some(Value::Dict(headers_record)) =
                            record.get_mut(&Value::Str("headers".to_string()))
                        {
                            for (header_name, secret_ref) in detected {
                                headers_record.insert(
                                    Value::Str(header_name.clone()),
                                    Value::Str(secret_ref.placeholder()),
                                );
                            }
                        }
                    }
                }
                set_leaf(store, &meta_node, "params_rendered", params_rendered_record);
                if let Some(record) = agent_prompt_record {
                    set_leaf(
                        store,
                        &meta_node,
                        "template_files",
                        Value::List(vec![Value::Dict(record)]),
                    );
                }

                // The actual resolution, only once detection succeeded --
                // a value that fails to resolve (the Keychain, a command
                // or an environment variable) never reaches the plugin,
                // but the placeholder above is already written.
                let mut secret_header_names: Vec<String> = Vec::new();
                if failure.is_none() {
                    if let Ok(Some(detected)) = &detected_headers {
                        let headers_dict = rendered_value
                            .as_dict()
                            .and_then(|d| d.get(&Value::Str("headers".to_string())))
                            .and_then(Value::as_dict)
                            .expect("find_secret_headers only returns Some when headers is a Dict");
                        match resolve_detected_headers(
                            headers_dict,
                            detected,
                            run_ctx.runtime_config,
                            token,
                            run_ctx.armed,
                            &mut dispatch_secrets,
                        )
                        .await
                        {
                            Ok(new_headers) => {
                                // The (lower-cased) header names a secret
                                // actually resolved this attempt --
                                // `HttpPlugin`'s own redirect default and
                                // cross-origin header-stripping set
                                // (`ToolCall::secret_headers`).
                                secret_header_names =
                                    detected.keys().map(|key| key.to_lowercase()).collect();
                                if let Value::Dict(dict) = &mut dispatch_value {
                                    dict.insert(
                                        Value::Str("headers".to_string()),
                                        Value::Dict(new_headers),
                                    );
                                }
                            }
                            Err(err) => {
                                secret_unresolved = true;
                                failure = Some(err);
                            }
                        }
                    }
                }

                // What the run filled in, and what `params_json` brings, is
                // known only now (#1179, #1262).
                if failure.is_none() {
                    match check_rendered_params(tool, name, &dispatch_value) {
                        Ok(warnings) => param_warnings = warnings,
                        Err(message) => {
                            dispatch_refused = true;
                            failure = Some(electricity_tools::ToolError::message(message));
                        }
                    }
                }

                // Issue #725: this provider's own `runtime.plugins.<name>.
                // env` secret reference(s), resolved the same way, for
                // every provider (not just `http`) and every attempt (a
                // retry may read a different host env override, though
                // never a different *document*).
                let env_secret_result = if failure.is_none() {
                    resolve_env_secrets(
                        &tool.provider,
                        run_ctx.runtime_config,
                        token,
                        run_ctx.armed,
                        &mut dispatch_secrets,
                    )
                    .await
                } else {
                    Ok(None)
                };
                if let Err(err) = &env_secret_result {
                    secret_unresolved = true;
                    failure = Some(err.clone());
                }
                let effective_runtime_config: Value = match &env_secret_result {
                    Ok(Some(modified)) => modified.clone(),
                    _ => run_ctx.runtime_config.clone(),
                };

                // This attempt's own timeout budget, read after the params
                // render and before the plugin is built, as in Python
                // (issue #564).
                let timeout_result =
                    resolve_timeout_seconds(tool, name, ctx, &effective_runtime_config);
                timeout_unresolved = timeout_result.is_err();
                let limit = timeout_result.clone().ok();
                let timeout_seconds = limit.as_ref().map_or(0, |limit| limit.seconds);

                // `core/tool.py::ToolRuntime.execute`'s own
                // `build_plugin(...)` call (`tool.py:702`) runs *before*
                // that same attempt's limiter wait (`tool.py:724`) --
                // resolved here, outside the acquire `select!` below, so
                // a per-plugin config error fails this attempt at once,
                // never waiting for (and then releasing unused) a
                // concurrency slot (PR #454). A secret that already
                // failed to resolve above skips straight to that same
                // failure, never reaching `resolve_plugin` at all.
                let plugin_result = if let Some(err) = &failure {
                    Err(err.clone())
                } else {
                    match timeout_result {
                        Err(message) => Err(electricity_tools::ToolError {
                            py_class: electricity_tools::PyExc::ValueError,
                            message,
                            cause: electricity_tools::ErrorCause::None,
                        }),
                        Ok(_) => resolve_plugin(
                            run_ctx.registry,
                            &tool.provider,
                            &effective_runtime_config,
                        ),
                    }
                };
                match plugin_result {
                    Err(err) => {
                        failure = Some(err);
                    }
                    Ok(resolved) => {
                        let group = tool.group.as_deref();
                        let acquire_future = async {
                            // A question takes no place from other steps.
                            if is_ask {
                                return Ok(None);
                            }
                            let acquired =
                                run_ctx
                                    .limiter
                                    .acquire_reporting(group, |event| match event {
                                        crate::limiter::SlotEvent::Waiting(label) => {
                                            set_leaf(
                                                store,
                                                &meta_node,
                                                "waiting_for",
                                                Value::Str(label.to_string()),
                                            );
                                            observer.write_passing();
                                        }
                                        crate::limiter::SlotEvent::Acquired => {
                                            set_leaf(store, &meta_node, "waiting_for", Value::None);
                                            observer.write_passing();
                                        }
                                    });
                            acquired.await.map(Some)
                        };
                        // Biased: a free slot must be taken even if the token
                        // is already cancelled, never raced against it -- Python's
                        // own `_acquire_one` (`core/concurrency.py`) takes a free
                        // slot with a non-blocking `sem.acquire(blocking=False)`
                        // and returns before ever looking at the cancellation
                        // token, which is only checked once this call actually
                        // has to block. Listing the work branch first only
                        // matters because of `biased;`: tokio polls branches in
                        // source order and takes the first *ready* one, instead
                        // of picking at random among every branch that happens to
                        // be ready on the same poll.
                        let acquired = tokio::select! {
                            biased;
                            result = acquire_future => Some(result),
                            () = token.cancelled() => None,
                        };

                        match acquired {
                            None => return Err(VmError::Cancelled),
                            Some(Err(limiter_err)) => {
                                failure = Some(electricity_tools::ToolError::message(
                                    limiter_err.to_string(),
                                ));
                            }
                            Some(Ok(guard)) => {
                                // `run_tool`'s own future is not itself
                                // cancellation-aware (it has no token to check),
                                // so this `select!` is the only thing standing
                                // between a cancelled run and a tool dispatch
                                // that blocks indefinitely -- a hit here, like
                                // every other cancellation point in this
                                // function, is `VmError::Cancelled` and bypasses
                                // `on_error` entirely, never folded into an
                                // ordinary `VmError::Raised` failure.
                                // Biased, for the same reason as the acquire
                                // `select!` above: a `run_tool` future that is
                                // already finished at the first poll (an
                                // instantly-completed json tool, say) must keep
                                // its result, never race a concurrent
                                // cancellation to a coin flip -- Python's own
                                // `ToolRuntime.execute` (`core/tool.py`) has no
                                // cancellation check once a dispatched call has
                                // actually returned, only before the next attempt.
                                //
                                let normalized_provider =
                                    electricity_value::pycompat::py_strip(&tool.provider)
                                        .to_lowercase();
                                let is_cel = normalized_provider == "cel";
                                let is_agent = normalized_provider == "agent";
                                let live_state = live::publishes_live(&normalized_provider)
                                    .then(live::LiveToolState::new);
                                if let Some(state) = &live_state {
                                    set_leaf(store, &meta_node, "live", state.empty_snapshot());
                                    observer.write_passing();
                                }
                                let on_live_closure = live_state.as_ref().map(|state| {
                                    |mut tail: electricity_tools::process::LiveTail| {
                                        // A tail can carry anything the process
                                        // printed, a resolved env secret included,
                                        // so it is scrubbed the way cof's own
                                        // `_on_live` scrubs it (#741, #725).
                                        if !dispatch_secrets.is_empty() {
                                            tail.stdout_tail = dispatch_secrets.scrub_live_tail(
                                                &dispatch_secrets.scrub_str(&tail.stdout_tail),
                                            );
                                            tail.stderr_tail = dispatch_secrets.scrub_live_tail(
                                                &dispatch_secrets.scrub_str(&tail.stderr_tail),
                                            );
                                        }
                                        set_leaf(store, &meta_node, "live", state.snapshot(tail));
                                        observer.write_passing();
                                    }
                                });
                                let on_live: Option<&dyn Fn(electricity_tools::process::LiveTail)> =
                                    on_live_closure.as_ref().map(|f| f as _);
                                // Issue #720 (#636's own `meta.live`, built
                                // entirely by `AgentPlugin::execute` itself
                                // through `agent_live::LiveTracker`) -- this
                                // closure is just the write, same `set_leaf`/
                                // `observer.write()` pair `on_live_closure`
                                // above uses for a process-backed tool.
                                let on_agent_live_closure = is_agent.then_some(|value: Value| {
                                    set_leaf(store, &meta_node, "live", value);
                                    observer.write_passing();
                                });
                                let on_agent_live: Option<&dyn Fn(Value)> =
                                    on_agent_live_closure.as_ref().map(|f| f as _);
                                struct ClearLiveOnDrop<'a> {
                                    meta_node: &'a crate::NodeRef,
                                    observer: &'a dyn RunObserver,
                                }
                                impl Drop for ClearLiveOnDrop<'_> {
                                    fn drop(&mut self) {
                                        pop_leaf(self.meta_node, "live");
                                        self.observer.write_passing();
                                    }
                                }
                                let _clear_live =
                                    (live_state.is_some() || is_agent).then(|| ClearLiveOnDrop {
                                        meta_node: &meta_node,
                                        observer,
                                    });
                                // Issue #725: an http dispatch's own error
                                // excerpt is scrubbed before it is cut, so
                                // no part of a secret survives the cut
                                // (`plugins/http.py::HttpPlugin.execute`'s
                                // own `scrub_secrets`). Issue #600 widens
                                // this to every provider: a subprocess
                                // tool's own `parse: json` error excerpt
                                // needs the same scrub-before-cut, and
                                // `SecretValues::scrub_str` is a cheap
                                // clone-and-return when this dispatch
                                // resolved no secret at all.
                                let scrub_closure = |s: &str| dispatch_secrets.scrub_str(s);
                                let scrub: Option<&dyn Fn(&str) -> String> = Some(&scrub_closure);
                                // The signal can have come while this waited for its slot.
                                if token.is_set() {
                                    return Err(VmError::Cancelled);
                                }
                                let dispatch = tokio::select! {
                                    biased;
                                    result = async {
                                        if is_cel || is_ask {
                                            // Its value isn't held to the limit, but a
                                            // setting that is no number fails it too.
                                            let limit = electricity_tools::output_limit::resolve_output_limit(
                                                &dispatch_value,
                                                &normalized_provider,
                                                &effective_runtime_config,
                                                tool.limited,
                                            );
                                            match limit {
                                                Err(err) => Err(err),
                                                Ok(_) if is_cel => evaluate_cel_tool(&dispatch_value, ctx),
                                                Ok(_) => {
                                                    let path = effect_path.to_string();
                                                    let on_open = |record: &electricity_value::Dict, countdown_ms: Option<u64>| {
                                                        set_leaf(store, &meta_node, "question", Value::Dict(record.clone()));
                                                        observer.write();
                                                        observer.ask(&effect_path, instance, countdown_ms);
                                                    };
                                                    let is_given = std::cell::Cell::new(false);
                                                    let on_given = || {
                                                        let from = (Value::from("from"), Value::from("answers"));
                                                        let given = Value::Dict(Dict::from_iter([from]));
                                                        set_leaf(store, &meta_node, "question", given);
                                                        is_given.set(true);
                                                    };
                                                    let asked =
                                                        ask::answer(dispatch_value, name, &path, frame, &on_open, &on_given);
                                                    match asked.await {
                                                        Ok((result, record)) => {
                                                            set_leaf(store, &meta_node, "question", record);
                                                            Ok(result)
                                                        }
                                                        Err(err) => {
                                                            // Nobody is asked any more, and there is no answer.
                                                            if !is_given.get() {
                                                                pop_leaf(&meta_node, "question");
                                                            }
                                                            Err(err)
                                                        }
                                                    }
                                                }
                                            }
                                        } else {
                                            run_tool(
                                                &resolved,
                                                &tool.provider,
                                                dispatch_value,
                                                &effective_runtime_config,
                                                timeout_seconds,
                                                token,
                                                run_ctx.armed,
                                                &secret_header_names,
                                                scrub,
                                                on_live,
                                                on_agent_live,
                                                attempt_index + 1,
                                                (attempt_index > 0)
                                                    .then_some((total_tokens_sent, total_tokens_received)),
                                                tool.limited,
                                                tool.confine_to.as_deref(),
                                            ).await
                                        }
                                    } => Some(result),
                                    () = token.cancelled() => None,
                                };
                                // `meta.live` is removed before this
                                // attempt's own result/error is written, so
                                // the final node is byte-identical to a run
                                // with no live publishing at all (#741) --
                                // explicit, not merely left for this
                                // scope's own end, so it happens before the
                                // result-handling code below writes this
                                // attempt's own final meta values. For an
                                // agent effect specifically, a cancelled
                                // attempt is the one exception: `plugins/
                                // agent.py`'s own `except Exception` never
                                // catches the interrupt, so cof's own
                                // `meta.live` survives in final state as
                                // the one surviving record of that
                                // attempt's session and transcript -- the
                                // guard is forgotten rather than dropped so
                                // its own `Drop` impl never runs.
                                let is_cancelled_outcome = dispatch.is_none()
                                    || (token.is_set()
                                        && matches!(&dispatch, Some(Err(err)) if err.message == "cancelled"));
                                if is_agent && is_cancelled_outcome {
                                    std::mem::forget(_clear_live);
                                } else {
                                    drop(_clear_live);
                                }
                                // Released before this attempt's own backoff
                                // sleep (and before a model-mode `expect:` would
                                // run, if M0-H ever dispatched one) -- a
                                // retrying/`expect`-checking attempt must never
                                // hold its slot while it isn't actually using it.
                                // Also unconditionally the right thing to do on
                                // the cancelled branch above: the slot is never
                                // held past this `select!`, cancelled or not.
                                drop(guard);

                                let Some(dispatch) = dispatch else {
                                    if is_ask {
                                        pop_leaf(&meta_node, "question");
                                    }
                                    return Err(VmError::Cancelled);
                                };
                                // A process-
                                // backed tool's own `run_tracked` returns
                                // `Err(ProcError::Cancelled)` *synchronously*
                                // -- before its first `.await` -- the moment
                                // cancellation was already set when dispatch
                                // started, which `subprocess_tool.rs`/
                                // `shell.rs`/`ffmpeg.rs` all turn into the
                                // exact same `ToolError::message("cancelled")`.
                                // Against `biased;` above, that makes the
                                // `run_tool(...)` branch already `Ready` on
                                // the select!'s very first poll, so it
                                // always wins over `token.cancelled()` in
                                // exactly that case -- turning a real
                                // cancellation into an ordinary, `on_error`-
                                // recordable tool failure instead of
                                // `VmError::Cancelled`. Caught here by its
                                // exact, narrow text: a signal that came
                                // during an ordinary tool's call leaves that
                                // one's own success or failure alone.
                                if token.is_set()
                                    && matches!(&dispatch, Err(err) if err.message == "cancelled")
                                {
                                    return Err(VmError::Cancelled);
                                }
                                match dispatch {
                                    Err(err) => failure = Some(err),
                                    Ok(result) => {
                                        // Issue #725: every secret this dispatch
                                        // resolved, replaced wherever the
                                        // plugin's own result echoes it, before
                                        // any of it is written to the store.
                                        let result = if dispatch_secrets.is_empty() {
                                            result
                                        } else {
                                            scrub_result(&dispatch_secrets, result)
                                        };
                                        let value_for_expect = result.value.clone();
                                        entry_value = value_for_expect.clone();
                                        set_leaf(store, &effect_node, "value", result.value);
                                        match result.stdout {
                                            // `runtime.state.parsed_stdout: drop`
                                            // (#592): the parsed text's length
                                            // and digest, never the text.
                                            Some(stdout)
                                                if drop_parsed_stdout && result.stdout_parsed =>
                                            {
                                                set_leaf(store, &meta_node, "stdout", Value::None);
                                                set_leaf(
                                                    store,
                                                    &meta_node,
                                                    "stdout_chars",
                                                    Value::from(stdout.chars().count() as i64),
                                                );
                                                set_leaf(
                                                    store,
                                                    &meta_node,
                                                    "stdout_sha256",
                                                    Value::Str(super::use_::sha256_hex(
                                                        stdout.as_bytes(),
                                                    )),
                                                );
                                            }
                                            stdout => set_leaf(
                                                store,
                                                &meta_node,
                                                "stdout",
                                                stdout.map(Value::Str).unwrap_or(Value::None),
                                            ),
                                        }
                                        set_leaf(
                                            store,
                                            &meta_node,
                                            "stderr",
                                            result
                                                .stderr
                                                .clone()
                                                .map(Value::Str)
                                                .unwrap_or(Value::None),
                                        );
                                        set_leaf(
                                            store,
                                            &meta_node,
                                            "exit_code",
                                            result
                                                .exit_code
                                                .map(|code| Value::from(i64::from(code)))
                                                .unwrap_or(Value::None),
                                        );
                                        // Issue #485: `meta.status_code`,
                                        // HTTP-family providers only (`core/
                                        // tool.py`'s own `_HTTP_FAMILY_PROVIDERS`
                                        // gate), the provider's own *as-written*
                                        // spelling, and only when `raw.status` is
                                        // an int -- written for a 2xx result too,
                                        // not just a failing one. `retry_after` is
                                        // read from the plugin's own *unredacted*
                                        // `raw.headers` here, before `capped_raw`
                                        // below redacts/consumes `result.raw`.
                                        if http_family_provider(&tool.provider) {
                                            if let Some(Value::Int(
                                                electricity_value::IntValue::Small(n),
                                            )) = result.raw.as_dict().and_then(|d| {
                                                d.get(&Value::Str("status".to_string()))
                                            }) {
                                                if let Ok(status_u16) = u16::try_from(*n) {
                                                    http_status_for_retry = Some(status_u16);
                                                    set_leaf(
                                                        store,
                                                        &meta_node,
                                                        "status_code",
                                                        Value::Int(
                                                            electricity_value::IntValue::Small(*n),
                                                        ),
                                                    );
                                                }
                                            }
                                            if !result.ok {
                                                retry_after_for_backoff = result
                                                    .raw
                                                    .as_dict()
                                                    .and_then(|d| {
                                                        d.get(&Value::Str("headers".to_string()))
                                                    })
                                                    .and_then(|h| h.as_dict())
                                                    .and_then(|headers| {
                                                        headers
                                                            .get(&Value::Str(
                                                                "retry-after".to_string(),
                                                            ))
                                                            .or_else(|| {
                                                                headers.get(&Value::Str(
                                                                    "Retry-After".to_string(),
                                                                ))
                                                            })
                                                    })
                                                    .and_then(|v| match v {
                                                        Value::Str(s) => Some(s.clone()),
                                                        _ => None,
                                                    });
                                            }
                                        }
                                        // Generic across every provider (`core/
                                        // tool.py:822-823`): a `meta.binary` write
                                        // this gate owns, not the HTTP-
                                        // family status-code machinery -- `json`
                                        // never sets `raw.binary`, so this is a
                                        // no-op for M0's own output; a later
                                        // provider (`shell`, `http`, ...) whose
                                        // `raw` carries one needs no change here.
                                        if let Some(binary) = result
                                            .raw
                                            .as_dict()
                                            .and_then(|d| d.get(&Value::Str("binary".to_string())))
                                            .cloned()
                                        {
                                            set_leaf(store, &meta_node, "binary", binary);
                                        }
                                        set_leaf(store, &meta_node, "raw", capped_raw(result.raw));
                                        if !param_warnings.is_empty() {
                                            let name_repr = Value::Str(name.to_string()).py_repr();
                                            for warning in &param_warnings {
                                                log::warn!("tool {name_repr}: {warning}");
                                            }
                                            let warnings =
                                                param_warnings.iter().cloned().map(Value::Str);
                                            let warnings = Value::List(warnings.collect());
                                            set_leaf(store, &meta_node, "warnings", warnings);
                                        }
                                        // Issue #724: spent whether this attempt
                                        // succeeds or not -- an earlier, failed
                                        // attempt's usage still counts toward this
                                        // pass's total.
                                        attempt_tokens_sent = result.tokens_sent;
                                        attempt_tokens_received = result.tokens_received;
                                        attempt_tokens_cached_in = result.tokens_cached_in;
                                        attempt_tokens_cache_write = result.tokens_cache_write;
                                        attempt_cost_usd = result.cost_usd;
                                        if let Some(sent) = result.tokens_sent {
                                            total_tokens_sent =
                                                Some(total_tokens_sent.unwrap_or(0) + sent);
                                            set_leaf(
                                                store,
                                                &meta_node,
                                                "tokens_sent_total",
                                                Value::from(total_tokens_sent.expect("just set")),
                                            );
                                        }
                                        if let Some(received) = result.tokens_received {
                                            total_tokens_received =
                                                Some(total_tokens_received.unwrap_or(0) + received);
                                            set_leaf(
                                                store,
                                                &meta_node,
                                                "tokens_received_total",
                                                Value::from(
                                                    total_tokens_received.expect("just set"),
                                                ),
                                            );
                                        }
                                        if let Some(cached_in) = result.tokens_cached_in {
                                            total_tokens_cached_in = Some(
                                                total_tokens_cached_in.unwrap_or(0) + cached_in,
                                            );
                                            set_leaf(
                                                store,
                                                &meta_node,
                                                "tokens_cached_in_total",
                                                Value::from(
                                                    total_tokens_cached_in.expect("just set"),
                                                ),
                                            );
                                        }
                                        if let Some(cache_write) = result.tokens_cache_write {
                                            total_tokens_cache_write = Some(
                                                total_tokens_cache_write.unwrap_or(0) + cache_write,
                                            );
                                            set_leaf(
                                                store,
                                                &meta_node,
                                                "tokens_cache_write_total",
                                                Value::from(
                                                    total_tokens_cache_write.expect("just set"),
                                                ),
                                            );
                                        }

                                        if !result.ok {
                                            let message = result
                                                .stderr
                                                .filter(|s| !s.is_empty())
                                                .unwrap_or_else(|| {
                                                    format!(
                                                        "{} tool reported failure (ok=False)",
                                                        tool.provider
                                                    )
                                                });
                                            failure = Some(electricity_tools::ToolError::message(
                                                message,
                                            ));
                                        } else if let Some(expect) = &tool.expect {
                                            match expect {
                                                ExpectCondition::Cel { expr } => {
                                                    let meta_snapshot = store.snapshot(&meta_node);
                                                    let mut expect_meta = IndexMap::new();
                                                    expect_meta.insert(
                                                        Value::from("mode"),
                                                        Value::from("cel"),
                                                    );
                                                    expect_meta.insert(
                                                        Value::from("expr"),
                                                        Value::from(expr.as_str()),
                                                    );
                                                    // Deliberately *not* narrowed through
                                                    // `exec::live_scope::build_cel_state`: unlike
                                                    // `evaluate_condition`, `evaluate_expect`
                                                    // converts its whole `state` with no
                                                    // internal `project` of its own, so an unread
                                                    // big int elsewhere in `state` already makes
                                                    // it raise today (its own doc comment) --
                                                    // narrowing here would silently drop that and
                                                    // change behaviour, which issue #463 is
                                                    // explicitly not about.
                                                    let state = ctx.whole();
                                                    match electricity_cel::evaluate_expect(
                                                        expr,
                                                        &value_for_expect,
                                                        &meta_snapshot,
                                                        &state,
                                                    ) {
                                                        Ok(passed) => {
                                                            expect_meta.insert(
                                                                Value::from("result"),
                                                                Value::Bool(passed),
                                                            );
                                                            set_leaf(
                                                                store,
                                                                &meta_node,
                                                                "expect",
                                                                Value::Dict(expect_meta),
                                                            );
                                                            if !passed {
                                                                expect_failed = true;
                                                                failure = Some(
                                                                    electricity_tools::ToolError::message(
                                                                        format!("expect failed: {expr}"),
                                                                    ),
                                                                );
                                                            }
                                                        }
                                                        // `core/cel_eval.py::evaluate_cel_expect`
                                                        // converts `value`/`meta`/`state` before
                                                        // its own `try`/`except`, so the matching
                                                        // `ValueError("overflow")` reaches
                                                        // `core/tool.py` uncaught -- never a
                                                        // `CelEvaluationError`, never a failed
                                                        // expectation. `core/tool.py`'s own
                                                        // `except Exception as expect_exc:
                                                        // failure = expect_exc` catches it exactly
                                                        // like any other attempt failure (retried
                                                        // up to this step's own `retries:`
                                                        // policy), but `meta.expect` is never set
                                                        // (the escape happens before
                                                        // `core/expect.py` would set it) and
                                                        // `meta.error`/the bare, uncaught
                                                        // `ValueError` an exhausted `on_error:
                                                        // fail` re-raises both read "overflow",
                                                        // not "expect failed: ...".
                                                        Err(cel_err) if cel_err.is_overflow() => {
                                                            expect_failed = true;
                                                            failure = Some(electricity_tools::ToolError {
                                                                py_class: electricity_tools::PyExc::ValueError,
                                                                message: "overflow".to_string(),
                                                                cause: electricity_tools::ErrorCause::None,
                                                            });
                                                        }
                                                        Err(cel_err) => {
                                                            expect_meta.insert(
                                                                Value::from("error"),
                                                                Value::from(
                                                                    cel_err.to_string().as_str(),
                                                                ),
                                                            );
                                                            expect_meta.insert(
                                                                Value::from("result"),
                                                                Value::Bool(false),
                                                            );
                                                            set_leaf(
                                                                store,
                                                                &meta_node,
                                                                "expect",
                                                                Value::Dict(expect_meta),
                                                            );
                                                            expect_failed = true;
                                                            failure = Some(
                                                                electricity_tools::ToolError::message(
                                                                    format!("expect failed: {expr}"),
                                                                ),
                                                            );
                                                        }
                                                    }
                                                }
                                                // `condition_model::evaluate_model_expect` --
                                                // issue #513. *timeout_seconds* is this tool's
                                                // own resolved timeout (`resolve_timeout_seconds`
                                                // above), never the run adapter budget (that's
                                                // only for `if`/`while`/a `use` expect). A
                                                // `Raised` error (a render or adapter failure)
                                                // is always retried here, same as every other
                                                // dispatch failure this provider's own retry
                                                // loop already handles -- only `Fatal` (a
                                                // cancellation) returns early.
                                                ExpectCondition::Model { template } => {
                                                    let meta_snapshot = store.snapshot(&meta_node);
                                                    // #778: *ctx* itself (a frame-carrying
                                                    // root), not `ctx.whole()`'s plain-`Value` snapshot --
                                                    // a bare reference inside *template* must still
                                                    // resolve through *ctx*'s own enclosing-container
                                                    // fallback chain.
                                                    match super::condition_model::evaluate_model_expect(
                                                        template,
                                                        &value_for_expect,
                                                        &meta_snapshot,
                                                        ctx,
                                                        &effect_path,
                                                        limit,
                                                        run_ctx,
                                                        token,
                                                    )
                                                    .await
                                                    {
                                                        Ok(outcome) => {
                                                            let summary =
                                                                super::condition_model::expect_model_summary(
                                                                    &template.source,
                                                                );
                                                            set_leaf(
                                                                store,
                                                                &meta_node,
                                                                "expect",
                                                                outcome.meta,
                                                            );
                                                            if !outcome.passed {
                                                                expect_failed = true;
                                                                failure = Some(
                                                                    electricity_tools::ToolError::message(
                                                                        format!("expect failed: {summary}"),
                                                                    ),
                                                                );
                                                            }
                                                        }
                                                        Err(super::condition_model::ExpectCallError::Fatal(e)) => {
                                                            return Err(e);
                                                        }
                                                        Err(super::condition_model::ExpectCallError::Raised {
                                                            message,
                                                            py_class,
                                                        }) => {
                                                            expect_failed = true;
                                                            failure = Some(electricity_tools::ToolError {
                                                                py_class,
                                                                message,
                                                                cause: electricity_tools::ErrorCause::None,
                                                            });
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }

        let exit_code = match failure.as_ref().map(|failure| &failure.cause) {
            Some(electricity_tools::ErrorCause::ProcessExit { exit_code }) => Some(*exit_code),
            Some(_) => None,
            None => match read_key(store, &meta_node, "exit_code") {
                Value::Int(electricity_value::IntValue::Small(exit_code)) => {
                    i32::try_from(exit_code).ok()
                }
                _ => None,
            },
        };
        if exit_code.is_some_and(|exit_code| token.may_be_shutdown(exit_code)) {
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        }
        // As in cof: a step that fails once the signal is there was interrupted.
        // Nothing of it is recorded as a failure, so `--resume` runs it again.
        if failure.is_some() && token.is_set() {
            return Err(VmError::Cancelled);
        }

        let completed_at = now_iso();
        set_leaf(store, &meta_node, "completed_at", completed_at.clone());

        if let Some(failure) = failure {
            // Issue #725: a raised failure echoing a secret (its own
            // text, or a server's error body `http_error_excerpt`
            // folded in) never carries the value into `meta.error`
            // either -- a new message text, so no cause/traceback
            // carries it.
            let failure = if dispatch_secrets.is_empty() {
                failure
            } else {
                electricity_tools::ToolError {
                    message: dispatch_secrets.scrub_str(&failure.message),
                    ..failure
                }
            };
            set_leaf(
                store,
                &meta_node,
                "error",
                Value::Str(failure.message.clone()),
            );
            // Issue #576: `plugins/_subprocess.py::ParseFailure`'s own
            // raw-output fields -- a `parse: json` failure still
            // records them, the same raw-output fields a successful
            // run of the same tool already gets. A process that exited
            // non-zero (#963) records its exit code alone.
            match &failure.cause {
                electricity_tools::ErrorCause::ParseFailureRawOutput {
                    stdout,
                    stderr,
                    exit_code,
                } => {
                    set_leaf(store, &meta_node, "stdout", Value::Str(stdout.clone()));
                    set_leaf(store, &meta_node, "stderr", Value::Str(stderr.clone()));
                    set_leaf(
                        store,
                        &meta_node,
                        "exit_code",
                        Value::from(i64::from(*exit_code)),
                    );
                }
                electricity_tools::ErrorCause::ProcessExit { exit_code } => {
                    set_leaf(
                        store,
                        &meta_node,
                        "exit_code",
                        Value::from(i64::from(*exit_code)),
                    );
                }
                electricity_tools::ErrorCause::OutputLimit(Some(printed)) => {
                    let (stdout, stderr) =
                        printed.recorded(|text| dispatch_secrets.scrub_cut(text));
                    set_leaf(store, &meta_node, "stdout", Value::Str(stdout));
                    set_leaf(store, &meta_node, "stderr", Value::Str(stderr));
                }
                _ => {}
            }
            retry_attempts.push(attempt_entry(
                store,
                &meta_node,
                attempt_started_at.clone(),
                completed_at.clone(),
                entry_value.clone(),
                Some(failure.message.clone()),
            ));
            let is_last_attempt = attempt_index + 1 >= max_attempts;
            // `core/tool.py::ToolRuntime._is_retryable_failure` -- every
            // non-HTTP-family provider (every provider this crate can
            // build today: `json`, plus `sleep`/`fail` under
            // `test-tools`) retries on any failure, unchanged from
            // M0-H; the HTTP-family tool is what first makes
            // *retryable* ever come back `false` here for a dispatch
            // failure -- never for a failed `expect:`, which is always
            // retryable regardless of provider (`expect_failed` above).
            let retryable = !timeout_unresolved
                && !secret_unresolved
                && !prompt_file_unread
                && !dispatch_refused
                && !matches!(failure.cause, electricity_tools::ErrorCause::OutputLimit(_))
                && crate::retry::is_tool_failure_retryable(
                    &tool.provider,
                    http_status_for_retry,
                    Some(&failure.cause),
                    expect_failed,
                );
            if !is_last_attempt && retryable {
                // Issue #485: a provider's own `Retry-After`
                // overrides the computed backoff -- only ever present
                // for an `ok: false` returned result
                // (`retry_after_for_backoff`'s own doc comment above:
                // never set for a raised failure or a failed
                // `expect:`).
                next_delay_ms = crate::retry::next_backoff_delay_ms(
                    &crate::retry::RetryInfo {
                        retryable: true,
                        status: http_status_for_retry,
                        retry_after: retry_after_for_backoff.clone(),
                        error_code: None,
                    },
                    attempt_index,
                    base_backoff_ms,
                );
                // The finished attempts, readable (and on --live-state)
                // before the next one starts (#668).
                write_attempts(store, &meta_node, &retry_attempts);
                observer.write();
                continue;
            }
            // `core/tool.py`'s own exception-handler rewrite (`tool.py:
            // 1104-1111`): a raised failure (or a result that failed
            // `expect:`) never reached this attempt's own `Ok(result)`
            // branch above, so the per-attempt reset at the top of this
            // loop already popped `tokens_sent_total`/`.received_total`
            // from `meta` -- carried forward from an earlier attempt that
            // did report usage, they are written back here, before
            // `retries_used`/`meta.attempts` below, so `attempts` stays
            // the last key of `meta`, same order cof keeps.
            if let Some(sent) = total_tokens_sent {
                set_leaf(store, &meta_node, "tokens_sent_total", Value::from(sent));
            }
            if let Some(received) = total_tokens_received {
                set_leaf(
                    store,
                    &meta_node,
                    "tokens_received_total",
                    Value::from(received),
                );
            }
            if let Some(cached_in) = total_tokens_cached_in {
                set_leaf(
                    store,
                    &meta_node,
                    "tokens_cached_in_total",
                    Value::from(cached_in),
                );
            }
            if let Some(cache_write) = total_tokens_cache_write {
                set_leaf(
                    store,
                    &meta_node,
                    "tokens_cache_write_total",
                    Value::from(cache_write),
                );
            }
            // Set on failure too (#421), same as success below -- absent,
            // not 0, when the first attempt is also the last.
            if attempt_index > 0 {
                set_leaf(
                    store,
                    &meta_node,
                    "retries_used",
                    Value::from(i64::from(attempt_index)),
                );
                write_attempts(store, &meta_node, &retry_attempts);
            }
            // #866: also fires when this failed pass's only spend was a
            // model-mode `expect:` check on one of its attempts, retried ones
            // included -- such a check never sets `tokens_sent_total`/
            // `.received_total` above, which only ever carry the tool's own
            // dispatch call. `write_attempts` above already ran, so this
            // snapshot's own `meta.attempts` carries every attempt's `expect`,
            // retried ones included.
            if is_ask
                || !param_warnings.is_empty()
                || total_tokens_sent.is_some()
                || total_tokens_received.is_some()
                || super::condition_model::attempts_report_expect_tokens(&retry_attempts)
            {
                observer.record_totals(&store.snapshot(&meta_node));
            }
            if matches!(op.on_error, OnError::Skip | OnError::Continue) {
                set_leaf(store, &effect_node, "value", Value::None);
            }
            observer.effect_complete(
                &effect_path,
                instance,
                Some(&failure.message),
                super::completed_at_is_truthy(store, &meta_node),
            );
            // The final store write for this effect (whichever
            // `on_error` branch below actually returns) -- same
            // contract as the per-attempt reset's own `observer.
            // write()` above, just for the terminal state instead of a
            // fresh attempt's.
            observer.write();
            if op.on_error == OnError::Fail {
                return Err(failure.into());
            }
            return Ok(());
        }

        retry_attempts.push(attempt_entry(
            store,
            &meta_node,
            attempt_started_at,
            completed_at,
            entry_value,
            None,
        ));
        if attempt_index > 0 {
            set_leaf(
                store,
                &meta_node,
                "retries_used",
                Value::from(i64::from(attempt_index)),
            );
        }
        // Issue #724: the attempt that decided this pass's own outcome --
        // unlike `tokens_sent_total`/`tokens_received_total` above, only
        // ever written once the attempt actually succeeds. `record_totals`
        // is only called here when this provider actually reported a
        // token count (`systemone` is the only one that ever does), or
        // when a model-mode `expect:` check ran on any attempt of this
        // pass (#866, retried ones included -- the summed value
        // `effect_totals_fields` reads back off this snapshot already
        // covers every one of them) -- every other tool's own success
        // stays exactly as it was before, with no new `Totals` event.
        let reported_tokens = attempt_tokens_sent.is_some()
            || attempt_tokens_received.is_some()
            || attempt_tokens_cached_in.is_some()
            || attempt_tokens_cache_write.is_some()
            || attempt_cost_usd.is_some()
            || super::condition_model::attempts_report_expect_tokens(&retry_attempts);
        if let Some(sent) = attempt_tokens_sent {
            set_leaf(store, &meta_node, "tokens_sent", Value::from(sent));
        }
        if let Some(received) = attempt_tokens_received {
            set_leaf(store, &meta_node, "tokens_received", Value::from(received));
        }
        if let Some(cached_in) = attempt_tokens_cached_in {
            set_leaf(
                store,
                &meta_node,
                "tokens_cached_in",
                Value::from(cached_in),
            );
        }
        if let Some(cache_write) = attempt_tokens_cache_write {
            set_leaf(
                store,
                &meta_node,
                "tokens_cache_write",
                Value::from(cache_write),
            );
        }
        if let Some(cost) = attempt_cost_usd {
            set_leaf(store, &meta_node, "cost_usd", Value::Float(cost));
        }
        // `meta.attempts` is written last of all (#668), after
        // `tokens_sent`/`tokens_received`/`cost_usd` above -- same order
        // `core/tool.py`'s own success path keeps, and before
        // `record_totals` below, so that call's own snapshot already carries
        // every attempt's `expect`, retried ones included (#866).
        if attempt_index > 0 {
            write_attempts(store, &meta_node, &retry_attempts);
        }
        // The `answer` line of `--events` is made of an `ask` step's `meta`, and
        // the warnings of an `end` line.
        if reported_tokens || is_ask || !param_warnings.is_empty() {
            observer.record_totals(&store.snapshot(&meta_node));
        }
        observer.effect_complete(
            &effect_path,
            instance,
            None,
            super::completed_at_is_truthy(store, &meta_node),
        );
        observer.write();
        return Ok(());
    }
    unreachable!("the attempt loop always returns on its last iteration")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_negative_timeout_ms_still_resolves_to_one_second() {
        let mut params = IndexMap::new();
        params.insert(Value::from("mode"), template("stringify"));
        params.insert(Value::from("input"), template("1"));
        let mut tool = tool_op(params);
        tool.timeout_ms = Some(electricity_bytecode::effects::TimeoutMs::Literal(-5000));
        assert_eq!(
            resolve_timeout_seconds(&tool, "t", &Value::None, &Value::None)
                .map(|limit| limit.seconds),
            Ok(1)
        );
    }

    #[test]
    fn an_unknown_provider_lists_pythons_full_registry() {
        let registry = ToolRegistry::new();
        let err = match resolve_plugin(&registry, "bogus", &Value::None) {
            Err(err) => err,
            Ok(_) => panic!("expected an unknown-plugin error"),
        };
        assert!(err.message.starts_with("Unknown plugin: 'bogus'."));
        assert_eq!(err.py_class, electricity_tools::PyExc::ValueError);
    }

    #[tokio::test]
    async fn a_provider_name_is_normalized_before_dispatch() {
        let registry = ToolRegistry::new();
        let resolved = resolve_plugin(&registry, "  JSON ", &Value::None).unwrap();
        let token = CancellationToken::new();
        let err = run_tool(
            &resolved,
            "  JSON ",
            Value::None,
            &Value::None,
            300,
            &token,
            false,
            &[],
            None,
            None,
            None,
            1,
            None,
            false,
            None,
        )
        .await
        .unwrap_err();
        assert_eq!(
            err.message,
            "JsonPlugin: parse mode requires params['input'] as a string."
        );
    }

    #[tokio::test]
    async fn a_built_providers_own_error_is_wrapped() {
        let registry = ToolRegistry::new();
        let resolved = resolve_plugin(&registry, "json", &Value::None).unwrap();
        let token = CancellationToken::new();
        let err = run_tool(
            &resolved,
            "json",
            Value::None,
            &Value::None,
            300,
            &token,
            false,
            &[],
            None,
            None,
            None,
            1,
            None,
            false,
            None,
        )
        .await
        .unwrap_err();
        assert_eq!(
            err.message,
            "JsonPlugin: parse mode requires params['input'] as a string."
        );
    }

    fn tool_op(params: IndexMap<Value, ParamNode>) -> ToolOp {
        ToolOp {
            provider: "json".to_string(),
            params: ParamNode::Map(params),
            params_json: None,
            prompt: None,
            model: None,
            timeout_ms: None,
            retries: electricity_bytecode::RetryPolicy::default(),
            expect: None,
            description: None,
            group: None,
            secret_headers: IndexMap::new(),
            prompt_file: None,
            limited: false,
            confine_to: None,
        }
    }

    fn tool_node(on_error: OnError) -> Op {
        Op {
            path: electricity_bytecode::EffectPath::root().push_name("fetch"),
            name: Some("fetch".to_string()),
            kind: electricity_bytecode::NodeKind::Leaf(Box::new(
                electricity_bytecode::LeafKind::Tool(tool_op(IndexMap::new())),
            )),
            on_error,
            labels: None,
            enabled: true,
            resume_mode: electricity_bytecode::ResumeMode::Continue,
            label: None,
        }
    }

    fn literal(value: Value) -> ParamNode {
        ParamNode::Literal(value)
    }

    fn template(source: &str) -> ParamNode {
        ParamNode::Template(electricity_bytecode::TemplateText::new(
            source.to_string(),
            true,
            electricity_bytecode::Escape::Html,
        ))
    }

    fn default_run_ctx<'a>(
        registry: &'a ToolRegistry,
        limiter: &'a crate::Limiter,
        runtime_config: &'a Value,
    ) -> RunContext<'a> {
        // Leaked (test-only helper, called many times across this
        // module's own tests): every M1-A field below has no test here
        // that reads it, so there is nothing to thread a real lifetime
        // through -- a `'static` default is simpler than adding four
        // more parameters to every one of this function's own callers.
        let adapters: &'a crate::adapter::AdapterRegistry =
            Box::leak(Box::new(crate::adapter::AdapterRegistry::new()));
        let complexity: &'a electricity_config::ComplexitySettings =
            Box::leak(Box::new(electricity_config::ComplexitySettings::default()));
        let dir: &'static std::path::PathBuf = Box::leak(Box::new(std::path::PathBuf::from(".")));
        let declared_prompts: &'a indexmap::IndexMap<String, String> =
            Box::leak(Box::new(indexmap::IndexMap::new()));
        let effect_names: &'a std::collections::BTreeSet<String> =
            Box::leak(Box::new(std::collections::BTreeSet::new()));
        RunContext {
            registry,
            limiter,
            model: "",
            adapter: "_noop",
            runtime_config,
            dry_run: false,
            armed: false,
            adapters,
            default_adapter: std::rc::Rc::new(crate::adapter::NoopAdapter),
            model_locked: false,
            adapter_timeout: Some(120.into()),
            complexity,
            decomposition_depth: 0,
            orchestration_dir: dir.as_path(),
            declared_prompts,
            effect_names,
            supported: electricity_bytecode::Supported::m0(&[]),
        }
    }

    fn json_registry() -> ToolRegistry {
        let mut registry = ToolRegistry::new();
        registry.register(Box::new(electricity_tools::json::JsonTool));
        registry
    }

    #[tokio::test]
    async fn a_successful_call_writes_value_and_meta_in_pythons_own_key_order() {
        let mut params = IndexMap::new();
        params.insert(Value::from("mode"), template("stringify"));
        let mut input = IndexMap::new();
        input.insert(Value::from("a"), literal(Value::from(1i64)));
        params.insert(Value::from("input"), ParamNode::Map(input));

        let op = Op {
            kind: electricity_bytecode::NodeKind::Leaf(Box::new(
                electricity_bytecode::LeafKind::Tool(tool_op(params.clone())),
            )),
            ..tool_node(OnError::Fail)
        };
        let tool = tool_op(params);
        let store = crate::Store::new();
        let registry = json_registry();
        let limiter = crate::Limiter::new();
        let runtime_config = Value::None;
        let run_ctx = default_run_ctx(&registry, &limiter, &runtime_config);
        let token = CancellationToken::new();

        execute_tool(
            &op,
            &tool,
            &store,
            &store.root,
            &Value::None,
            &Frame::root(),
            &run_ctx,
            &crate::NullObserver,
            &token,
        )
        .await
        .unwrap();

        let snapshot = store.snapshot(&store.root);
        let root = snapshot.as_dict().unwrap();
        let node = root.get(&Value::from("fetch")).unwrap().as_dict().unwrap();
        assert_eq!(
            node.keys().collect::<Vec<_>>(),
            vec![&Value::from("value"), &Value::from("meta"),]
        );
        assert_eq!(
            node.get(&Value::from("value")),
            Some(&Value::from("{\"a\": 1}"))
        );

        let meta = node.get(&Value::from("meta")).unwrap().as_dict().unwrap();
        assert_eq!(
            meta.keys().collect::<Vec<_>>(),
            vec![
                &Value::from("created_at"),
                &Value::from("completed_at"),
                &Value::from("provider"),
                &Value::from("error"),
                &Value::from("stdout"),
                &Value::from("stderr"),
                &Value::from("exit_code"),
                &Value::from("waiting_for"),
                &Value::from("params_rendered"),
                &Value::from("raw"),
            ]
        );
        assert_eq!(meta.get(&Value::from("error")), Some(&Value::None));
        assert_eq!(
            meta.get(&Value::from("provider")),
            Some(&Value::from("json"))
        );
    }

    #[tokio::test]
    async fn a_process_backed_tool_publishes_meta_live_while_running_and_clears_it_after() {
        struct FakeLiveTool;
        #[async_trait::async_trait(?Send)]
        impl electricity_tools::ToolPlugin for FakeLiveTool {
            fn name(&self) -> &str {
                "shell"
            }
            async fn execute(
                &self,
                _params: Value,
                call: &electricity_tools::ToolCall<'_>,
            ) -> Result<electricity_tools::ToolResult, electricity_tools::ToolError> {
                let on_live = call.on_live.expect("shell always gets an on_live callback");
                on_live(electricity_tools::process::LiveTail {
                    stdout_tail: "hi".to_string(),
                    stderr_tail: String::new(),
                    stdout_bytes: 2,
                    stderr_bytes: 0,
                });
                Ok(electricity_tools::ToolResult::new(
                    Value::from("ok"),
                    Value::None,
                ))
            }
            fn check(&self) -> electricity_tools::CheckResult {
                electricity_tools::CheckResult {
                    ok: true,
                    missing: Vec::new(),
                    message: None,
                }
            }
        }

        let mut tool = tool_op(IndexMap::new());
        tool.provider = "shell".to_string();
        let op = Op {
            kind: electricity_bytecode::NodeKind::Leaf(Box::new(
                electricity_bytecode::LeafKind::Tool(tool.clone()),
            )),
            ..tool_node(OnError::Fail)
        };
        let store = crate::Store::new();
        let mut registry = ToolRegistry::new();
        registry.register(Box::new(FakeLiveTool));
        let limiter = crate::Limiter::new();
        let runtime_config = Value::None;
        let run_ctx = default_run_ctx(&registry, &limiter, &runtime_config);
        let token = CancellationToken::new();

        execute_tool(
            &op,
            &tool,
            &store,
            &store.root,
            &Value::None,
            &Frame::root(),
            &run_ctx,
            &crate::NullObserver,
            &token,
        )
        .await
        .unwrap();

        let snapshot = store.snapshot(&store.root);
        let root = snapshot.as_dict().unwrap();
        let node = root.get(&Value::from("fetch")).unwrap().as_dict().unwrap();
        let meta = node.get(&Value::from("meta")).unwrap().as_dict().unwrap();
        // `meta.live` is gone from the final node (#741): the
        // plugin above did publish one while it ran, but it must never
        // survive into this attempt's own final write.
        assert!(meta.get(&Value::from("live")).is_none());
    }

    #[tokio::test]
    async fn a_provider_outside_the_live_set_never_gets_an_on_live_callback() {
        struct AssertNoLiveTool;
        #[async_trait::async_trait(?Send)]
        impl electricity_tools::ToolPlugin for AssertNoLiveTool {
            fn name(&self) -> &str {
                "http"
            }
            async fn execute(
                &self,
                _params: Value,
                call: &electricity_tools::ToolCall<'_>,
            ) -> Result<electricity_tools::ToolResult, electricity_tools::ToolError> {
                assert!(call.on_live.is_none());
                Ok(electricity_tools::ToolResult::new(Value::None, Value::None))
            }
            fn check(&self) -> electricity_tools::CheckResult {
                electricity_tools::CheckResult {
                    ok: true,
                    missing: Vec::new(),
                    message: None,
                }
            }
        }

        let mut tool = tool_op(IndexMap::new());
        tool.provider = "http".to_string();
        let op = Op {
            kind: electricity_bytecode::NodeKind::Leaf(Box::new(
                electricity_bytecode::LeafKind::Tool(tool.clone()),
            )),
            ..tool_node(OnError::Fail)
        };
        let store = crate::Store::new();
        let mut registry = ToolRegistry::new();
        registry.register(Box::new(AssertNoLiveTool));
        let limiter = crate::Limiter::new();
        let runtime_config = Value::None;
        let run_ctx = default_run_ctx(&registry, &limiter, &runtime_config);
        let token = CancellationToken::new();

        execute_tool(
            &op,
            &tool,
            &store,
            &store.root,
            &Value::None,
            &Frame::root(),
            &run_ctx,
            &crate::NullObserver,
            &token,
        )
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn an_unknown_mode_fails_and_on_error_fail_propagates() {
        let mut params = IndexMap::new();
        params.insert(Value::from("mode"), template("bogus"));
        let op = Op {
            kind: electricity_bytecode::NodeKind::Leaf(Box::new(
                electricity_bytecode::LeafKind::Tool(tool_op(params.clone())),
            )),
            ..tool_node(OnError::Fail)
        };
        let tool = tool_op(params);
        let store = crate::Store::new();
        let registry = json_registry();
        let limiter = crate::Limiter::new();
        let runtime_config = Value::None;
        let run_ctx = default_run_ctx(&registry, &limiter, &runtime_config);
        let token = CancellationToken::new();

        let err = execute_tool(
            &op,
            &tool,
            &store,
            &store.root,
            &Value::None,
            &Frame::root(),
            &run_ctx,
            &crate::NullObserver,
            &token,
        )
        .await
        .unwrap_err();
        assert_eq!(err.to_string(), "json: unknown mode 'bogus'");
    }

    #[tokio::test]
    async fn an_unresolved_from_reference_names_the_effect_not_the_provider() {
        // `core/tool.py::ToolRuntime.execute` calls `_render_params`
        // with `name=self.defn.name` (the effect's own name, `fetch`
        // here), never `self.defn.provider` (`json`) -- the message
        // this produces is `meta.error` and the propagated error text.
        let mut params = IndexMap::new();
        params.insert(
            Value::from("n"),
            ParamNode::From {
                path: "input.missing".to_string(),
                default: None,
                as_json: false,
            },
        );
        let op = Op {
            kind: electricity_bytecode::NodeKind::Leaf(Box::new(
                electricity_bytecode::LeafKind::Tool(tool_op(params.clone())),
            )),
            ..tool_node(OnError::Fail)
        };
        let tool = tool_op(params);
        let store = crate::Store::new();
        let registry = json_registry();
        let limiter = crate::Limiter::new();
        let runtime_config = Value::None;
        let run_ctx = default_run_ctx(&registry, &limiter, &runtime_config);
        let token = CancellationToken::new();

        let err = execute_tool(
            &op,
            &tool,
            &store,
            &store.root,
            &Value::None,
            &Frame::root(),
            &run_ctx,
            &crate::NullObserver,
            &token,
        )
        .await
        .unwrap_err();
        assert_eq!(
            err.to_string(),
            "Tool effect 'fetch' param 'params.n': '{from: input.missing}' did not \
             resolve to a value."
        );
    }

    #[tokio::test]
    async fn a_tool_beyond_the_consented_capabilities_never_runs() {
        let op = tool_node(OnError::Fail);
        let mut tool = tool_op(IndexMap::new());
        tool.provider = "shell".to_string();
        let registry = json_registry();
        let limiter = crate::Limiter::new();
        let ceiling = Value::List(vec![Value::from("network")]);
        let runtime_config =
            Value::Dict(Dict::from([(Value::from("_capability_ceiling"), ceiling)]));
        let store = crate::Store::new();
        let err = execute_tool(
            &op,
            &tool,
            &store,
            &store.root,
            &Value::None,
            &Frame::root(),
            &default_run_ctx(&registry, &limiter, &runtime_config),
            &crate::NullObserver,
            &CancellationToken::new(),
        )
        .await
        .unwrap_err();
        assert_eq!(
            err.to_string(),
            "tool 'shell' needs shell, beyond this document's consented capabilities (network). \
             To allow it for one run, pass `--allow-capabilities shell`."
        );
    }

    #[tokio::test]
    async fn an_allowlist_denial_leaves_an_empty_meta_and_no_effect_complete() {
        let op = tool_node(OnError::Fail);
        let tool = tool_op(IndexMap::new());
        let store = crate::Store::new();
        let registry = json_registry();
        let limiter = crate::Limiter::new();
        let mut allowlists = Dict::new();
        let mut tools_entry = Dict::new();
        tools_entry.insert(
            Value::from("tools"),
            Value::List(vec![Value::from("other")]),
        );
        allowlists.insert(Value::from("_allowlists"), Value::Dict(tools_entry));
        let runtime_config = Value::Dict(allowlists);
        let run_ctx = default_run_ctx(&registry, &limiter, &runtime_config);
        let token = CancellationToken::new();

        struct CountingObserver(std::cell::Cell<u32>);
        impl RunObserver for CountingObserver {
            fn effect_complete(
                &self,
                _path: &electricity_bytecode::EffectPath,
                _instance: crate::observer::InstanceId,
                _error: Option<&str>,
                _completed_at_is_truthy: bool,
            ) {
                self.0.set(self.0.get() + 1);
            }
        }
        let observer = CountingObserver(std::cell::Cell::new(0));

        let err = execute_tool(
            &op,
            &tool,
            &store,
            &store.root,
            &Value::None,
            &Frame::root(),
            &run_ctx,
            &observer,
            &token,
        )
        .await
        .unwrap_err();
        assert_eq!(
            err.to_string(),
            "tool 'json' not in enabled_tools allowlist (enabled: ['other'])"
        );
        assert_eq!(observer.0.get(), 0);

        let snapshot = store.snapshot(&store.root);
        let node = snapshot
            .as_dict()
            .unwrap()
            .get(&Value::from("fetch"))
            .unwrap()
            .as_dict()
            .unwrap();
        assert_eq!(node.get(&Value::from("value")), Some(&Value::None));
        let meta = node.get(&Value::from("meta")).unwrap().as_dict().unwrap();
        assert!(meta.is_empty());
    }

    #[tokio::test]
    async fn on_error_skip_writes_a_null_value_and_returns_ok() {
        let mut params = IndexMap::new();
        params.insert(Value::from("mode"), template("bogus"));
        let op = Op {
            kind: electricity_bytecode::NodeKind::Leaf(Box::new(
                electricity_bytecode::LeafKind::Tool(tool_op(params.clone())),
            )),
            ..tool_node(OnError::Skip)
        };
        let tool = tool_op(params);
        let store = crate::Store::new();
        let registry = json_registry();
        let limiter = crate::Limiter::new();
        let runtime_config = Value::None;
        let run_ctx = default_run_ctx(&registry, &limiter, &runtime_config);
        let token = CancellationToken::new();

        execute_tool(
            &op,
            &tool,
            &store,
            &store.root,
            &Value::None,
            &Frame::root(),
            &run_ctx,
            &crate::NullObserver,
            &token,
        )
        .await
        .unwrap();

        let snapshot = store.snapshot(&store.root);
        let node = snapshot
            .as_dict()
            .unwrap()
            .get(&Value::from("fetch"))
            .unwrap()
            .as_dict()
            .unwrap();
        assert_eq!(node.get(&Value::from("value")), Some(&Value::None));
        let meta = node.get(&Value::from("meta")).unwrap().as_dict().unwrap();
        assert_eq!(
            meta.get(&Value::from("error")),
            Some(&Value::from("json: unknown mode 'bogus'"))
        );
    }

    #[tokio::test]
    async fn params_json_overriding_allowed_commands_is_refused() {
        let mut params = IndexMap::new();
        params.insert(Value::from("mode"), template("parse"));
        params.insert(Value::from("input"), template("{}"));
        let mut tool = tool_op(params);
        tool.params_json = Some(electricity_bytecode::TemplateText::new(
            "{\"allowed_commands\": [\"ls\"]}".to_string(),
            true,
            electricity_bytecode::Escape::Html,
        ));
        let op = Op {
            kind: electricity_bytecode::NodeKind::Leaf(Box::new(
                electricity_bytecode::LeafKind::Tool(tool.clone()),
            )),
            ..tool_node(OnError::Fail)
        };
        let store = crate::Store::new();
        let registry = json_registry();
        let limiter = crate::Limiter::new();
        let runtime_config = Value::None;
        let run_ctx = default_run_ctx(&registry, &limiter, &runtime_config);
        let token = CancellationToken::new();

        let err = execute_tool(
            &op,
            &tool,
            &store,
            &store.root,
            &Value::None,
            &Frame::root(),
            &run_ctx,
            &crate::NullObserver,
            &token,
        )
        .await
        .unwrap_err();
        assert_eq!(
            err.to_string(),
            "params_json must not set ['allowed_commands']: security-sensitive \
             settings are only honoured from a document's literal params block."
        );
    }

    #[tokio::test]
    async fn params_json_setting_within_on_an_http_effect_is_refused_even_rendered_from_state() {
        // Issue #726: `within`/`save_to` is only ever honoured from the
        // document's own literal `params`, never a `params_json` overlay --
        // including one whose raw text is a template that only becomes the
        // JSON object `{"within": ...}` once rendered, from a prior
        // effect's own state, which the compiler's own literal-JSON sniff
        // at compile time can never see.
        let mut params = IndexMap::new();
        params.insert(Value::from("url"), template("http://127.0.0.1:1/"));
        let mut tool = tool_op(params);
        tool.provider = "http".to_string();
        tool.params_json = Some(electricity_bytecode::TemplateText::new(
            "{{{prime.payload.value}}}".to_string(),
            true,
            electricity_bytecode::Escape::Html,
        ));
        let op = Op {
            kind: electricity_bytecode::NodeKind::Leaf(Box::new(
                electricity_bytecode::LeafKind::Tool(tool.clone()),
            )),
            ..tool_node(OnError::Fail)
        };
        let store = crate::Store::new();
        let registry = json_registry();
        let limiter = crate::Limiter::new();
        let runtime_config = Value::None;
        let run_ctx = default_run_ctx(&registry, &limiter, &runtime_config);
        let token = CancellationToken::new();
        let mut prime = Dict::new();
        let mut payload = Dict::new();
        payload.insert(
            Value::from("value"),
            Value::from("{\"within\": \"/etc/circuitry-test-725\"}"),
        );
        prime.insert(Value::from("payload"), Value::Dict(payload));
        let mut ctx = Dict::new();
        ctx.insert(Value::from("prime"), Value::Dict(prime));
        let ctx = Value::Dict(ctx);

        let err = execute_tool(
            &op,
            &tool,
            &store,
            &store.root,
            &ctx,
            &Frame::root(),
            &run_ctx,
            &crate::NullObserver,
            &token,
        )
        .await
        .unwrap_err();
        assert_eq!(
            err.to_string(),
            "params_json must not set 'within': it is only honoured from a document's \
             literal params block."
        );
    }

    #[tokio::test]
    async fn params_json_setting_within_on_a_systemone_effect_is_refused() {
        let mut params = IndexMap::new();
        params.insert(Value::from("model"), template("m"));
        params.insert(Value::from("state"), template("s"));
        let mut tool = tool_op(params);
        tool.provider = "systemone".to_string();
        tool.params_json = Some(electricity_bytecode::TemplateText::new(
            "{\"within\": \"/tmp\"}".to_string(),
            true,
            electricity_bytecode::Escape::Html,
        ));
        let op = Op {
            kind: electricity_bytecode::NodeKind::Leaf(Box::new(
                electricity_bytecode::LeafKind::Tool(tool.clone()),
            )),
            ..tool_node(OnError::Fail)
        };
        let store = crate::Store::new();
        let registry = json_registry();
        let limiter = crate::Limiter::new();
        let runtime_config = Value::None;
        let run_ctx = default_run_ctx(&registry, &limiter, &runtime_config);
        let token = CancellationToken::new();

        let err = execute_tool(
            &op,
            &tool,
            &store,
            &store.root,
            &Value::None,
            &Frame::root(),
            &run_ctx,
            &crate::NullObserver,
            &token,
        )
        .await
        .unwrap_err();
        assert_eq!(
            err.to_string(),
            "params_json must not set 'within': it is only honoured from a document's \
             literal params block."
        );
    }

    #[tokio::test]
    async fn a_limited_documents_rendered_params_json_naming_save_to_is_refused() {
        // Issue #726: a limited document's `http` effect never saves a
        // file -- `ToolOp::limited`, checked against the fully merged,
        // rendered params, catches a `save_to` a templated `params_json`
        // only introduces once rendered, which neither the compiler's
        // literal-params check (nothing in this effect's own literal
        // `params` ever names `save_to`) nor its literal-JSON `params_json`
        // sniff (a raw template, not literal JSON, at compile time) can see.
        let mut params = IndexMap::new();
        params.insert(Value::from("url"), template("http://127.0.0.1:1/"));
        let mut tool = tool_op(params);
        tool.provider = "http".to_string();
        tool.limited = true;
        tool.params_json = Some(electricity_bytecode::TemplateText::new(
            "{{{prime.payload.value}}}".to_string(),
            true,
            electricity_bytecode::Escape::Html,
        ));
        let op = Op {
            kind: electricity_bytecode::NodeKind::Leaf(Box::new(
                electricity_bytecode::LeafKind::Tool(tool.clone()),
            )),
            ..tool_node(OnError::Fail)
        };
        let store = crate::Store::new();
        let registry = json_registry();
        let limiter = crate::Limiter::new();
        let runtime_config = Value::None;
        let run_ctx = default_run_ctx(&registry, &limiter, &runtime_config);
        let token = CancellationToken::new();
        let mut prime = Dict::new();
        let mut payload = Dict::new();
        payload.insert(
            Value::from("value"),
            Value::from("{\"save_to\": \"evil.bin\"}"),
        );
        prime.insert(Value::from("payload"), Value::Dict(payload));
        let mut ctx = Dict::new();
        ctx.insert(Value::from("prime"), Value::Dict(prime));
        let ctx = Value::Dict(ctx);

        let err = execute_tool(
            &op,
            &tool,
            &store,
            &store.root,
            &ctx,
            &Frame::root(),
            &run_ctx,
            &crate::NullObserver,
            &token,
        )
        .await
        .unwrap_err();
        assert_eq!(
            err.to_string(),
            "HttpPlugin: params['save_to']: only a document run by path may save a \
             response to a file (a limited document, a library entry or a generated \
             plan cannot)."
        );
    }

    #[tokio::test]
    async fn a_templated_allowed_commands_item_is_refused() {
        let allowed = vec![template("rm {{input.target}}")];
        let mut params = IndexMap::new();
        params.insert(Value::from("mode"), template("parse"));
        params.insert(Value::from("input"), template("{}"));
        params.insert(Value::from("allowed_commands"), ParamNode::List(allowed));
        let op = Op {
            kind: electricity_bytecode::NodeKind::Leaf(Box::new(
                electricity_bytecode::LeafKind::Tool(tool_op(params.clone())),
            )),
            ..tool_node(OnError::Fail)
        };
        let tool = tool_op(params);
        let store = crate::Store::new();
        let registry = json_registry();
        let limiter = crate::Limiter::new();
        let runtime_config = Value::None;
        let run_ctx = default_run_ctx(&registry, &limiter, &runtime_config);
        let token = CancellationToken::new();

        let err = execute_tool(
            &op,
            &tool,
            &store,
            &store.root,
            &Value::None,
            &Frame::root(),
            &run_ctx,
            &crate::NullObserver,
            &token,
        )
        .await
        .unwrap_err();
        assert_eq!(
            err.to_string(),
            "params.allowed_commands must be a literal list of strings; a templated \
             value is not honoured for this security-sensitive setting."
        );
    }

    #[tokio::test]
    async fn a_cel_expect_failure_retries_then_fails_with_the_exact_text() {
        let mut params = IndexMap::new();
        params.insert(Value::from("mode"), template("parse"));
        params.insert(Value::from("input"), template("1"));
        let mut tool = tool_op(params);
        tool.retries = electricity_bytecode::RetryPolicy {
            max_attempts: 2,
            backoff_ms: 0,
        };
        tool.expect = Some(ExpectCondition::Cel {
            expr: "value == 2".to_string(),
        });
        let op = Op {
            kind: electricity_bytecode::NodeKind::Leaf(Box::new(
                electricity_bytecode::LeafKind::Tool(tool.clone()),
            )),
            ..tool_node(OnError::Skip)
        };
        let store = crate::Store::new();
        let registry = json_registry();
        let limiter = crate::Limiter::new();
        let runtime_config = Value::None;
        let run_ctx = default_run_ctx(&registry, &limiter, &runtime_config);
        let token = CancellationToken::new();

        execute_tool(
            &op,
            &tool,
            &store,
            &store.root,
            &Value::None,
            &Frame::root(),
            &run_ctx,
            &crate::NullObserver,
            &token,
        )
        .await
        .unwrap();

        let snapshot = store.snapshot(&store.root);
        let node = snapshot
            .as_dict()
            .unwrap()
            .get(&Value::from("fetch"))
            .unwrap()
            .as_dict()
            .unwrap();
        let meta = node.get(&Value::from("meta")).unwrap().as_dict().unwrap();
        assert_eq!(
            meta.get(&Value::from("error")),
            Some(&Value::from("expect failed: value == 2"))
        );
        let expect_meta = meta.get(&Value::from("expect")).unwrap().as_dict().unwrap();
        assert_eq!(
            expect_meta.get(&Value::from("mode")),
            Some(&Value::from("cel"))
        );
        assert_eq!(
            expect_meta.get(&Value::from("result")),
            Some(&Value::Bool(false))
        );
        assert_eq!(
            meta.get(&Value::from("retries_used")),
            Some(&Value::from(1i64))
        );
    }

    #[tokio::test]
    async fn an_overflowing_cel_expect_retries_then_fails_with_overflow_text() {
        // Issue #400: `value` itself is too large for CEL's 64-bit
        // `int` -- `evaluate_cel_expect`'s own `_to_cel` conversion
        // raises a bare `ValueError("overflow")` before Circuitry's own
        // `evaluate_expect` ever gets a `CelEvaluationError` to catch,
        // so `core/tool.py`'s attempt loop sees it exactly like any
        // other attempt exception: retried like normal, `meta.error`
        // reads "overflow" (not "expect failed: ..."), and `meta.expect`
        // is never set at all (a failed, non-raising expectation sets
        // it; this never reaches that code).
        let mut params = IndexMap::new();
        params.insert(Value::from("mode"), template("parse"));
        params.insert(Value::from("input"), template("1180591620717411303424"));
        let mut tool = tool_op(params);
        tool.retries = electricity_bytecode::RetryPolicy {
            max_attempts: 2,
            backoff_ms: 0,
        };
        tool.expect = Some(ExpectCondition::Cel {
            expr: "value == value".to_string(),
        });
        let op = Op {
            kind: electricity_bytecode::NodeKind::Leaf(Box::new(
                electricity_bytecode::LeafKind::Tool(tool.clone()),
            )),
            ..tool_node(OnError::Skip)
        };
        let store = crate::Store::new();
        let registry = json_registry();
        let limiter = crate::Limiter::new();
        let runtime_config = Value::None;
        let run_ctx = default_run_ctx(&registry, &limiter, &runtime_config);
        let token = CancellationToken::new();

        execute_tool(
            &op,
            &tool,
            &store,
            &store.root,
            &Value::None,
            &Frame::root(),
            &run_ctx,
            &crate::NullObserver,
            &token,
        )
        .await
        .unwrap();

        let snapshot = store.snapshot(&store.root);
        let node = snapshot
            .as_dict()
            .unwrap()
            .get(&Value::from("fetch"))
            .unwrap()
            .as_dict()
            .unwrap();
        let meta = node.get(&Value::from("meta")).unwrap().as_dict().unwrap();
        assert_eq!(
            meta.get(&Value::from("error")),
            Some(&Value::from("overflow"))
        );
        assert!(!meta.contains_key(&Value::from("expect")));
        assert_eq!(
            meta.get(&Value::from("retries_used")),
            Some(&Value::from(1i64))
        );
    }

    #[tokio::test]
    async fn a_raising_cel_expect_fails_with_expect_failed_text_not_the_cel_error() {
        // `core/expect.py::evaluate_expect` catches `CelEvaluationError`
        // itself and returns `passed=False` with the error text folded
        // into `meta.expect.error` -- `tool.py` never sees a raised
        // exception here, so the failure text it writes is the same
        // `expect failed: {expr}` an ordinary failing (non-raising)
        // `expect:` gets, not the CEL evaluator's own error text.
        let mut params = IndexMap::new();
        params.insert(Value::from("mode"), template("parse"));
        params.insert(Value::from("input"), template("{}"));
        let mut tool = tool_op(params);
        tool.retries = electricity_bytecode::RetryPolicy {
            max_attempts: 1,
            backoff_ms: 0,
        };
        tool.expect = Some(ExpectCondition::Cel {
            expr: "value.missing == 1".to_string(),
        });
        let op = Op {
            kind: electricity_bytecode::NodeKind::Leaf(Box::new(
                electricity_bytecode::LeafKind::Tool(tool.clone()),
            )),
            ..tool_node(OnError::Skip)
        };
        let store = crate::Store::new();
        let registry = json_registry();
        let limiter = crate::Limiter::new();
        let runtime_config = Value::None;
        let run_ctx = default_run_ctx(&registry, &limiter, &runtime_config);
        let token = CancellationToken::new();

        execute_tool(
            &op,
            &tool,
            &store,
            &store.root,
            &Value::None,
            &Frame::root(),
            &run_ctx,
            &crate::NullObserver,
            &token,
        )
        .await
        .unwrap();

        let snapshot = store.snapshot(&store.root);
        let node = snapshot
            .as_dict()
            .unwrap()
            .get(&Value::from("fetch"))
            .unwrap()
            .as_dict()
            .unwrap();
        let meta = node.get(&Value::from("meta")).unwrap().as_dict().unwrap();
        assert_eq!(
            meta.get(&Value::from("error")),
            Some(&Value::from("expect failed: value.missing == 1"))
        );
        let expect_meta = meta.get(&Value::from("expect")).unwrap().as_dict().unwrap();
        assert_eq!(
            expect_meta.get(&Value::from("result")),
            Some(&Value::Bool(false))
        );
        assert!(expect_meta.contains_key(&Value::from("error")));
    }

    #[tokio::test]
    async fn a_passing_cel_expect_succeeds_on_the_first_attempt() {
        let mut params = IndexMap::new();
        params.insert(Value::from("mode"), template("parse"));
        params.insert(Value::from("input"), template("2"));
        let mut tool = tool_op(params);
        tool.expect = Some(ExpectCondition::Cel {
            expr: "value == 2".to_string(),
        });
        let op = Op {
            kind: electricity_bytecode::NodeKind::Leaf(Box::new(
                electricity_bytecode::LeafKind::Tool(tool.clone()),
            )),
            ..tool_node(OnError::Fail)
        };
        let store = crate::Store::new();
        let registry = json_registry();
        let limiter = crate::Limiter::new();
        let runtime_config = Value::None;
        let run_ctx = default_run_ctx(&registry, &limiter, &runtime_config);
        let token = CancellationToken::new();

        execute_tool(
            &op,
            &tool,
            &store,
            &store.root,
            &Value::None,
            &Frame::root(),
            &run_ctx,
            &crate::NullObserver,
            &token,
        )
        .await
        .unwrap();

        let snapshot = store.snapshot(&store.root);
        let node = snapshot
            .as_dict()
            .unwrap()
            .get(&Value::from("fetch"))
            .unwrap()
            .as_dict()
            .unwrap();
        let meta = node.get(&Value::from("meta")).unwrap().as_dict().unwrap();
        assert_eq!(meta.get(&Value::from("error")), Some(&Value::None));
        let expect_meta = meta.get(&Value::from("expect")).unwrap().as_dict().unwrap();
        assert_eq!(
            expect_meta.get(&Value::from("result")),
            Some(&Value::Bool(true))
        );
    }

    /// `core/tool.py::ToolRuntime.execute`'s own `with concurrency_cm:`
    /// ends before a `mode: model` `expect:` -- issue #513's own test
    /// list, item "the tool limiter slot is free during the expect
    /// call". Blocks inside `generate()` until released, so the test
    /// below can observe the slot while the call is still pending.
    struct BlockingAdapter {
        started: std::rc::Rc<tokio::sync::Notify>,
        release: std::rc::Rc<tokio::sync::Notify>,
    }

    #[async_trait::async_trait(?Send)]
    impl crate::adapter::Adapter for BlockingAdapter {
        fn name(&self) -> &str {
            "fake"
        }

        async fn generate(
            &self,
            _model: &str,
            _prompt: &str,
            _options: &crate::adapter::GenerateOptions,
            _call: &crate::adapter::CallContext<'_>,
        ) -> Result<crate::adapter::GenerateResult, crate::adapter::AdapterError> {
            self.started.notify_one();
            self.release.notified().await;
            Ok(crate::adapter::GenerateResult {
                text: "yes".to_string(),
                raw: Value::None,
                tokens_sent: None,
                tokens_received: None,
                tokens_cached_in: None,
                tokens_cache_write: None,
                finish_reason: None,
                warnings: Vec::new(),
                cost_usd: None,
                citations: None,
            })
        }

        async fn check(&self) -> crate::adapter::CheckResult {
            crate::adapter::CheckResult {
                ok: true,
                ..Default::default()
            }
        }
    }

    #[tokio::test]
    async fn the_tool_limiter_slot_is_free_during_a_model_expects_dispatch() {
        let mut params = IndexMap::new();
        params.insert(Value::from("mode"), template("parse"));
        params.insert(Value::from("input"), template("{\"ok\": true}"));
        let mut tool = tool_op(params);
        tool.expect = Some(ExpectCondition::Model {
            template: electricity_bytecode::TemplateText::new(
                "ok?",
                false,
                electricity_bytecode::Escape::Html,
            ),
        });
        let op = Op {
            kind: electricity_bytecode::NodeKind::Leaf(Box::new(
                electricity_bytecode::LeafKind::Tool(tool.clone()),
            )),
            ..tool_node(OnError::Fail)
        };
        let store = crate::Store::new();
        let registry = json_registry();
        let limiter = crate::Limiter::with_limits(Some(1), []);
        let runtime_config = Value::None;
        let adapters = crate::adapter::AdapterRegistry::new();
        let complexity = electricity_config::ComplexitySettings::default();
        let dir = std::path::PathBuf::from(".");
        let declared_prompts: indexmap::IndexMap<String, String> = indexmap::IndexMap::new();
        let effect_names: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
        let started = std::rc::Rc::new(tokio::sync::Notify::new());
        let release = std::rc::Rc::new(tokio::sync::Notify::new());
        let adapter = std::rc::Rc::new(BlockingAdapter {
            started: started.clone(),
            release: release.clone(),
        });
        let run_ctx = RunContext {
            registry: &registry,
            limiter: &limiter,
            model: "m",
            adapter: "fake",
            runtime_config: &runtime_config,
            dry_run: false,
            armed: false,
            adapters: &adapters,
            default_adapter: adapter,
            model_locked: false,
            adapter_timeout: Some(120.into()),
            complexity: &complexity,
            decomposition_depth: 0,
            orchestration_dir: dir.as_path(),
            declared_prompts: &declared_prompts,
            effect_names: &effect_names,
            supported: electricity_bytecode::Supported::m0(&[]),
        };
        let token = CancellationToken::new();
        let empty_ctx = Value::None;
        let frame = Frame::root();

        let run = execute_tool(
            &op,
            &tool,
            &store,
            &store.root,
            &empty_ctx,
            &frame,
            &run_ctx,
            &crate::NullObserver,
            &token,
        );
        let probe = async {
            started.notified().await;
            let guard = run_ctx.limiter.try_acquire(None);
            assert!(
                matches!(guard, Ok(Some(_))),
                "the limiter slot must be free while a model expect's own dispatch is pending, got {guard:?}"
            );
            release.notify_one();
        };
        let (result, ()) = tokio::join!(run, probe);
        result.expect("the run must still succeed once the expect call returns");
    }

    #[tokio::test]
    async fn a_model_mode_expects_raised_adapter_failure_is_an_ordinary_tool_failure() {
        // `default_run_ctx`'s own default adapter is `NoopAdapter`, so
        // the model expect's own call always fails the same way a real
        // run's own unconfigured adapter would -- this probes that
        // `ExpectCondition::Model` reaches `condition_model::
        // evaluate_model_expect` for real (issue #513), never
        // `unreachable!()`, and that a `Raised` failure becomes an
        // ordinary tool failure, its own message (not an `expect
        // failed: ...` summary -- that's only for a false/unparseable
        // answer, never a raised one), with `meta.expect` left absent
        // (popped at attempt start, never written again on this path).
        let mut params = IndexMap::new();
        params.insert(Value::from("mode"), template("parse"));
        params.insert(Value::from("input"), template("2"));
        let mut tool = tool_op(params);
        tool.expect = Some(ExpectCondition::Model {
            template: electricity_bytecode::TemplateText::new(
                "well?",
                false,
                electricity_bytecode::Escape::None,
            ),
        });
        let op = Op {
            kind: electricity_bytecode::NodeKind::Leaf(Box::new(
                electricity_bytecode::LeafKind::Tool(tool.clone()),
            )),
            ..tool_node(OnError::Fail)
        };
        let store = crate::Store::new();
        let registry = json_registry();
        let limiter = crate::Limiter::new();
        let runtime_config = Value::None;
        let run_ctx = default_run_ctx(&registry, &limiter, &runtime_config);
        let token = CancellationToken::new();

        let err = execute_tool(
            &op,
            &tool,
            &store,
            &store.root,
            &Value::None,
            &Frame::root(),
            &run_ctx,
            &crate::NullObserver,
            &token,
        )
        .await
        .unwrap_err();
        assert!(
            matches!(
                err,
                VmError::Raised { ref message, .. }
                    if message == "_noop adapter: no real adapter is configured for this run"
            ),
            "expected the noop adapter's own failure, got: {err:?}"
        );

        let snapshot = store.snapshot(&store.root);
        let node = snapshot
            .as_dict()
            .unwrap()
            .get(&Value::from("fetch"))
            .unwrap()
            .as_dict()
            .unwrap();
        let meta = node.get(&Value::from("meta")).unwrap().as_dict().unwrap();
        assert_eq!(meta.get(&Value::from("expect")), None);
    }

    /// Captures the *timeout* a tool's own model `expect:`
    /// dispatches with, replying `"yes"` so the attempt succeeds.
    #[derive(Default)]
    struct TimeoutCapturingAdapter {
        seen: std::cell::RefCell<Option<crate::adapter::SetTimeout>>,
    }

    #[async_trait::async_trait(?Send)]
    impl crate::adapter::Adapter for TimeoutCapturingAdapter {
        fn name(&self) -> &str {
            "fake"
        }

        async fn generate(
            &self,
            _model: &str,
            _prompt: &str,
            _options: &crate::adapter::GenerateOptions,
            call: &crate::adapter::CallContext<'_>,
        ) -> Result<crate::adapter::GenerateResult, crate::adapter::AdapterError> {
            self.seen.replace(call.timeout.clone());
            Ok(crate::adapter::GenerateResult {
                text: "yes".to_string(),
                raw: Value::None,
                tokens_sent: Some(1),
                tokens_received: Some(1),
                tokens_cached_in: None,
                tokens_cache_write: None,
                finish_reason: None,
                warnings: Vec::new(),
                cost_usd: None,
                citations: None,
            })
        }

        async fn check(&self) -> crate::adapter::CheckResult {
            crate::adapter::CheckResult {
                ok: true,
                ..Default::default()
            }
        }
    }

    /// A tool's own model `expect:` (#513) must
    /// dispatch with [`resolve_timeout_seconds`]'s own result (this
    /// tool's `timeout_ms: 5000` resolves to 5s) -- never `run_ctx.
    /// adapter_timeout` (120 here), which is only for `if`/
    /// `while`/a `use` expect instead (that's `use_.rs`'s own call
    /// site, pinned by its own sibling test).
    #[tokio::test]
    async fn a_tools_model_expect_dispatches_with_the_tools_own_resolved_timeout() {
        let mut params = IndexMap::new();
        params.insert(Value::from("mode"), template("parse"));
        params.insert(Value::from("input"), template("{\"ok\": true}"));
        let mut tool = tool_op(params);
        tool.timeout_ms = Some(electricity_bytecode::effects::TimeoutMs::Literal(5000));
        tool.expect = Some(ExpectCondition::Model {
            template: electricity_bytecode::TemplateText::new(
                "ok?",
                false,
                electricity_bytecode::Escape::Html,
            ),
        });
        let op = Op {
            kind: electricity_bytecode::NodeKind::Leaf(Box::new(
                electricity_bytecode::LeafKind::Tool(tool.clone()),
            )),
            ..tool_node(OnError::Fail)
        };
        let store = crate::Store::new();
        let registry = json_registry();
        let limiter = crate::Limiter::new();
        let runtime_config = Value::None;
        let adapters = crate::adapter::AdapterRegistry::new();
        let complexity = electricity_config::ComplexitySettings::default();
        let dir = std::path::PathBuf::from(".");
        let declared_prompts: indexmap::IndexMap<String, String> = indexmap::IndexMap::new();
        let effect_names: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
        let adapter = std::rc::Rc::new(TimeoutCapturingAdapter::default());
        let run_ctx = RunContext {
            registry: &registry,
            limiter: &limiter,
            model: "m",
            adapter: "fake",
            runtime_config: &runtime_config,
            dry_run: false,
            armed: false,
            adapters: &adapters,
            default_adapter: adapter.clone(),
            model_locked: false,
            adapter_timeout: Some(120.into()),
            complexity: &complexity,
            decomposition_depth: 0,
            orchestration_dir: dir.as_path(),
            declared_prompts: &declared_prompts,
            effect_names: &effect_names,
            supported: electricity_bytecode::Supported::m0(&[]),
        };
        let token = CancellationToken::new();

        execute_tool(
            &op,
            &tool,
            &store,
            &store.root,
            &Value::None,
            &Frame::root(),
            &run_ctx,
            &crate::NullObserver,
            &token,
        )
        .await
        .expect("a model expect answered 'yes' must succeed");

        assert_eq!(
            adapter.seen.take(),
            Some(crate::adapter::SetTimeout {
                seconds: 5,
                setting: Some(EFFECT_TIMEOUT_SETTING.to_string()),
            }),
            "a tool's own model expect must dispatch with its own resolved timeout, \
             never run_ctx.adapter_timeout"
        );
    }

    #[tokio::test]
    async fn a_tools_own_json_dispatch_reports_no_tokens_but_its_model_expect_still_does() {
        // #866: `json` never reports a token count of its own, so
        // `attempt_tokens_sent`/`.received` stay `None` -- this tool's only
        // spend is its own `expect:` check's, and `record_totals` must still
        // fire for it to reach `runtime.last_run.totals` at all.
        let mut params = IndexMap::new();
        params.insert(Value::from("mode"), template("parse"));
        params.insert(Value::from("input"), template("{\"ok\": true}"));
        let mut tool = tool_op(params.clone());
        tool.expect = Some(ExpectCondition::Model {
            template: electricity_bytecode::TemplateText::new(
                "ok?",
                false,
                electricity_bytecode::Escape::Html,
            ),
        });
        let op = Op {
            kind: electricity_bytecode::NodeKind::Leaf(Box::new(
                electricity_bytecode::LeafKind::Tool(tool.clone()),
            )),
            ..tool_node(OnError::Fail)
        };
        let store = crate::Store::new();
        let registry = json_registry();
        let limiter = crate::Limiter::new();
        let runtime_config = Value::None;
        let adapters = crate::adapter::AdapterRegistry::new();
        let complexity = electricity_config::ComplexitySettings::default();
        let dir = std::path::PathBuf::from(".");
        let declared_prompts: indexmap::IndexMap<String, String> = indexmap::IndexMap::new();
        let effect_names: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
        let adapter = std::rc::Rc::new(TimeoutCapturingAdapter::default());
        let run_ctx = RunContext {
            registry: &registry,
            limiter: &limiter,
            model: "m",
            adapter: "fake",
            runtime_config: &runtime_config,
            dry_run: false,
            armed: false,
            adapters: &adapters,
            default_adapter: adapter,
            model_locked: false,
            adapter_timeout: Some(120.into()),
            complexity: &complexity,
            decomposition_depth: 0,
            orchestration_dir: dir.as_path(),
            declared_prompts: &declared_prompts,
            effect_names: &effect_names,
            supported: electricity_bytecode::Supported::m0(&[]),
        };
        let token = CancellationToken::new();

        #[derive(Default)]
        struct CapturingObserver {
            calls: std::cell::Cell<u32>,
            last: std::cell::RefCell<Option<Value>>,
        }
        impl RunObserver for CapturingObserver {
            fn record_totals(&self, meta: &Value) {
                self.calls.set(self.calls.get() + 1);
                *self.last.borrow_mut() = Some(meta.clone());
            }
        }
        let observer = CapturingObserver::default();

        execute_tool(
            &op,
            &tool,
            &store,
            &store.root,
            &Value::None,
            &Frame::root(),
            &run_ctx,
            &observer,
            &token,
        )
        .await
        .expect("a model expect answered 'yes' must succeed");

        assert_eq!(
            observer.calls.get(),
            1,
            "the expect-only spend must still reach record_totals"
        );
        let last = observer
            .last
            .borrow()
            .clone()
            .expect("record_totals was called");
        let expect_meta = last
            .as_dict()
            .unwrap()
            .get(&Value::from("expect"))
            .unwrap()
            .as_dict()
            .unwrap();
        assert_eq!(
            expect_meta.get(&Value::from("tokens_sent")),
            Some(&Value::from(1i64))
        );
        assert_eq!(
            expect_meta.get(&Value::from("tokens_received")),
            Some(&Value::from(1i64))
        );
        assert!(
            !last
                .as_dict()
                .unwrap()
                .contains_key(&Value::from("tokens_sent")),
            "the json tool's own dispatch never sets tokens_sent directly -- only its expect: check did"
        );
    }

    /// Answers a tool's own model `expect:` `"no"` on the first call, then
    /// `"yes"` on every call after -- so a step with `retries.max_attempts:
    /// 2` retries once and succeeds, the same shape as a `tool` effect
    /// whose `expect:` check fails on its first attempt.
    #[derive(Default)]
    struct SequencedExpectAdapter {
        calls: std::cell::Cell<u32>,
    }

    #[async_trait::async_trait(?Send)]
    impl crate::adapter::Adapter for SequencedExpectAdapter {
        fn name(&self) -> &str {
            "fake"
        }

        async fn generate(
            &self,
            _model: &str,
            _prompt: &str,
            _options: &crate::adapter::GenerateOptions,
            _call: &crate::adapter::CallContext<'_>,
        ) -> Result<crate::adapter::GenerateResult, crate::adapter::AdapterError> {
            let call_index = self.calls.get();
            self.calls.set(call_index + 1);
            let (text, tokens_sent) = if call_index == 0 {
                ("no", 5)
            } else {
                ("yes", 9)
            };
            Ok(crate::adapter::GenerateResult {
                text: text.to_string(),
                raw: Value::None,
                tokens_sent: Some(tokens_sent),
                tokens_received: Some(1),
                tokens_cached_in: None,
                tokens_cache_write: None,
                finish_reason: None,
                warnings: Vec::new(),
                cost_usd: None,
                citations: None,
            })
        }

        async fn check(&self) -> crate::adapter::CheckResult {
            crate::adapter::CheckResult {
                ok: true,
                ..Default::default()
            }
        }
    }

    /// #866: a retried model-mode `expect:` check's tokens must reach
    /// `record_totals` summed over every attempt, not just the one that
    /// ran last -- the first attempt's failed `expect:` spent tokens too.
    #[tokio::test]
    async fn a_retried_model_expect_sums_every_attempts_tokens_into_record_totals() {
        let mut params = IndexMap::new();
        params.insert(Value::from("mode"), template("parse"));
        params.insert(Value::from("input"), template("{\"ok\": true}"));
        let mut tool = tool_op(params);
        tool.retries = electricity_bytecode::RetryPolicy {
            max_attempts: 2,
            backoff_ms: 1,
        };
        tool.expect = Some(ExpectCondition::Model {
            template: electricity_bytecode::TemplateText::new(
                "is this ok?",
                false,
                electricity_bytecode::Escape::Html,
            ),
        });
        let op = Op {
            kind: electricity_bytecode::NodeKind::Leaf(Box::new(
                electricity_bytecode::LeafKind::Tool(tool.clone()),
            )),
            ..tool_node(OnError::Fail)
        };
        let store = crate::Store::new();
        let registry = json_registry();
        let limiter = crate::Limiter::new();
        let runtime_config = Value::None;
        let adapters = crate::adapter::AdapterRegistry::new();
        let complexity = electricity_config::ComplexitySettings::default();
        let dir = std::path::PathBuf::from(".");
        let declared_prompts: indexmap::IndexMap<String, String> = indexmap::IndexMap::new();
        let effect_names: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
        let adapter = std::rc::Rc::new(SequencedExpectAdapter::default());
        let run_ctx = RunContext {
            registry: &registry,
            limiter: &limiter,
            model: "m",
            adapter: "fake",
            runtime_config: &runtime_config,
            dry_run: false,
            armed: false,
            adapters: &adapters,
            default_adapter: adapter,
            model_locked: false,
            adapter_timeout: Some(120.into()),
            complexity: &complexity,
            decomposition_depth: 0,
            orchestration_dir: dir.as_path(),
            declared_prompts: &declared_prompts,
            effect_names: &effect_names,
            supported: electricity_bytecode::Supported::m0(&[]),
        };
        let token = CancellationToken::new();

        #[derive(Default)]
        struct CapturingObserver {
            last: std::cell::RefCell<Option<Value>>,
        }
        impl RunObserver for CapturingObserver {
            fn record_totals(&self, meta: &Value) {
                *self.last.borrow_mut() = Some(meta.clone());
            }
        }
        let observer = CapturingObserver::default();

        execute_tool(
            &op,
            &tool,
            &store,
            &store.root,
            &Value::None,
            &Frame::root(),
            &run_ctx,
            &observer,
            &token,
        )
        .await
        .expect("the retried model expect must eventually succeed");

        let last = observer
            .last
            .borrow()
            .clone()
            .expect("record_totals was called");
        let last = last.as_dict().unwrap();
        let attempts = last
            .get(&Value::from("attempts"))
            .unwrap()
            .as_list()
            .unwrap();
        assert_eq!(
            attempts.len(),
            2,
            "record_totals's own snapshot must already carry both attempts, the retried \
             `expect:` check's included, not just the one an earlier attempt wrote: {last:?}"
        );
        let second_expect = attempts[1]
            .as_dict()
            .unwrap()
            .get(&Value::from("expect"))
            .unwrap()
            .as_dict()
            .unwrap();
        assert_eq!(
            second_expect.get(&Value::from("tokens_sent")),
            Some(&Value::from(9i64)),
            "the succeeding attempt's own expect: tokens_sent must already be in the \
             snapshot record_totals saw: {last:?}"
        );
    }

    #[tokio::test]
    async fn a_non_string_param_key_survives_to_the_json_tools_own_stringify_boundary() {
        let mut inner = IndexMap::new();
        inner.insert(Value::Bool(true), template("yes-value"));
        inner.insert(Value::from(1i64), template("one-value"));
        let mut params = IndexMap::new();
        params.insert(Value::from("mode"), template("stringify"));
        params.insert(Value::from("input"), ParamNode::Map(inner));
        let op = Op {
            kind: electricity_bytecode::NodeKind::Leaf(Box::new(
                electricity_bytecode::LeafKind::Tool(tool_op(params.clone())),
            )),
            ..tool_node(OnError::Fail)
        };
        let tool = tool_op(params);
        let store = crate::Store::new();
        let registry = json_registry();
        let limiter = crate::Limiter::new();
        let runtime_config = Value::None;
        let run_ctx = default_run_ctx(&registry, &limiter, &runtime_config);
        let token = CancellationToken::new();

        execute_tool(
            &op,
            &tool,
            &store,
            &store.root,
            &Value::None,
            &Frame::root(),
            &run_ctx,
            &crate::NullObserver,
            &token,
        )
        .await
        .unwrap();

        let snapshot = store.snapshot(&store.root);
        let node = snapshot
            .as_dict()
            .unwrap()
            .get(&Value::from("fetch"))
            .unwrap()
            .as_dict()
            .unwrap();
        // `True` and `1` collide as dict keys under Python's own numeric-
        // tower equality, so only the last-written entry survives.
        assert_eq!(
            node.get(&Value::from("value")),
            Some(&Value::from("{\"true\": \"one-value\"}"))
        );
    }

    #[tokio::test]
    async fn a_contended_group_slot_reports_waiting_for_then_clears_it() {
        let op = tool_node(OnError::Fail);
        let mut params = IndexMap::new();
        params.insert(Value::from("mode"), template("parse"));
        params.insert(Value::from("input"), template("1"));
        let mut tool = tool_op(params);
        tool.group = Some("io".to_string());
        let op = Op {
            kind: electricity_bytecode::NodeKind::Leaf(Box::new(
                electricity_bytecode::LeafKind::Tool(tool.clone()),
            )),
            ..op
        };
        let store = crate::Store::new();
        let registry = json_registry();
        let limiter = crate::Limiter::with_limits(None, [("io".to_string(), 1)]);
        let runtime_config = Value::None;
        let run_ctx = default_run_ctx(&registry, &limiter, &runtime_config);
        let token = CancellationToken::new();

        let holder = limiter.acquire(Some("io")).await.unwrap();

        let effect_node = store
            .ensure_dict(&store.root, Value::from("fetch"))
            .unwrap();
        let meta_node = store
            .ensure_dict(&effect_node, Value::from("meta"))
            .unwrap();

        // `Store.set`'s own `on_write` is what drives `cof run
        // --live-state` (`tool.py`'s `_on_wait`/`_on_acquired`); this
        // crate's own equivalent is `RunObserver::write`, which must
        // fire from inside the `acquire_reporting` callback too, not
        // just from the per-attempt `meta` writes `execute_tool` makes
        // on its own.
        struct CountingObserver(std::cell::Cell<u32>);
        impl RunObserver for CountingObserver {
            fn write(&self) {
                self.0.set(self.0.get() + 1);
            }
        }
        let observer = CountingObserver(std::cell::Cell::new(0));

        let run = async {
            execute_tool(
                &op,
                &tool,
                &store,
                &store.root,
                &Value::None,
                &Frame::root(),
                &run_ctx,
                &observer,
                &token,
            )
            .await
            .unwrap();
        };
        tokio::pin!(run);

        for _ in 0..4 {
            tokio::select! {
                _ = &mut run => unreachable!("must not finish while the group slot is held"),
                _ = tokio::task::yield_now() => {}
            }
        }
        assert_eq!(get_leaf(&meta_node, "waiting_for"), Some(Value::from("io")));
        // 2 by now: the per-attempt `meta` reset's own write, then the
        // `Waiting` event's -- not just the latter, since the reset
        // fires its own `observer.write()` too (this same contract,
        // just for the start of a fresh attempt rather than a limiter
        // event).
        assert_eq!(
            observer.0.get(),
            2,
            "the per-attempt reset's own write, then one for the Waiting event"
        );
        drop(holder);
        run.await;
        assert_eq!(get_leaf(&meta_node, "waiting_for"), Some(Value::None));
        // 2 more: `Acquired`, then the final store write once the
        // (successful) attempt completes.
        assert_eq!(
            observer.0.get(),
            4,
            "a write for Acquired, then one more for the final store write"
        );
    }

    #[tokio::test]
    async fn a_build_error_never_waits_for_the_limiter_or_sets_waiting_for() {
        // `core/tool.py::ToolRuntime.
        // execute` builds the plugin (`tool.py:702`) *before* the
        // limiter wait (`tool.py:724`), so a per-plugin config error
        // fails the attempt without ever touching the limiter. Proven
        // here by holding the *only* slot in a group this tool
        // dispatches into, then dispatching a provider `resolve_plugin`
        // can never resolve -- if the build happened after acquiring
        // (the old ordering), this call would hang forever waiting for
        // the held slot; instead it must return promptly, having never
        // set `meta.waiting_for` at all.
        let mut tool = tool_op(IndexMap::new());
        tool.provider = "bogus".to_string();
        tool.group = Some("io".to_string());
        tool.retries = electricity_bytecode::RetryPolicy {
            max_attempts: 1,
            backoff_ms: 0,
        };
        let op = Op {
            kind: electricity_bytecode::NodeKind::Leaf(Box::new(
                electricity_bytecode::LeafKind::Tool(tool.clone()),
            )),
            ..tool_node(OnError::Fail)
        };
        let store = crate::Store::new();
        let registry = ToolRegistry::new();
        let limiter = crate::Limiter::with_limits(None, [("io".to_string(), 1)]);
        let runtime_config = Value::None;
        let run_ctx = default_run_ctx(&registry, &limiter, &runtime_config);
        let token = CancellationToken::new();

        // Hold the group's only slot for the whole call -- a build
        // that incorrectly waited on it first would never see it
        // freed within this test's own timeout.
        let holder = limiter.acquire(Some("io")).await.unwrap();

        let result = tokio::time::timeout(
            std::time::Duration::from_millis(200),
            execute_tool(
                &op,
                &tool,
                &store,
                &store.root,
                &Value::None,
                &Frame::root(),
                &run_ctx,
                &crate::NullObserver,
                &token,
            ),
        )
        .await
        .expect("a build error must fail immediately, never waiting on the held slot");
        assert!(
            result
                .unwrap_err()
                .to_string()
                .starts_with("Unknown plugin: 'bogus'.")
        );

        let effect_node = store
            .ensure_dict(&store.root, Value::from("fetch"))
            .unwrap();
        let meta_node = store
            .ensure_dict(&effect_node, Value::from("meta"))
            .unwrap();
        assert_eq!(get_leaf(&meta_node, "waiting_for"), Some(Value::None));
        drop(holder);
    }

    /// A test-only [`electricity_tools::ToolPlugin`] that fails its
    /// first *fail_times* calls (an `ok: false` [`electricity_tools::
    /// ToolResult`], never a raised error, so it exercises the `not
    /// result.ok` branch `JsonPlugin` never takes), then succeeds --
    /// covering `meta.retries_used` and the `not ok` failure text, which
    /// the real `json` tool's own deterministic output can never reach
    /// (`ToolRuntime.execute`'s own `retries_used`/`not result.ok`
    /// branches need a provider whose result can differ attempt to
    /// attempt; `json`'s never does).
    struct FlakyTool {
        fail_times: u32,
        calls: std::cell::Cell<u32>,
    }

    #[async_trait::async_trait(?Send)]
    impl electricity_tools::ToolPlugin for FlakyTool {
        fn name(&self) -> &str {
            "flaky"
        }

        async fn execute(
            &self,
            _params: Value,
            _call: &electricity_tools::ToolCall<'_>,
        ) -> Result<electricity_tools::ToolResult, electricity_tools::ToolError> {
            let call = self.calls.get();
            self.calls.set(call + 1);
            if call < self.fail_times {
                let mut result =
                    electricity_tools::ToolResult::new(Value::None, Value::Dict(Dict::new()));
                result.ok = false;
                result.stderr = Some(format!("flaky: attempt {call} failed"));
                return Ok(result);
            }
            Ok(electricity_tools::ToolResult::new(
                Value::from("ok"),
                Value::Dict(Dict::new()),
            ))
        }

        fn check(&self) -> electricity_tools::CheckResult {
            electricity_tools::CheckResult {
                ok: true,
                missing: Vec::new(),
                message: None,
            }
        }
    }

    #[tokio::test]
    async fn a_not_ok_result_fails_without_an_exception_and_retries_record_retries_used() {
        let mut tool = tool_op(IndexMap::new());
        tool.provider = "flaky".to_string();
        tool.retries = electricity_bytecode::RetryPolicy {
            max_attempts: 3,
            backoff_ms: 0,
        };
        let op = Op {
            kind: electricity_bytecode::NodeKind::Leaf(Box::new(
                electricity_bytecode::LeafKind::Tool(tool.clone()),
            )),
            ..tool_node(OnError::Fail)
        };
        let store = crate::Store::new();
        let mut registry = ToolRegistry::new();
        registry.register(Box::new(FlakyTool {
            fail_times: 1,
            calls: std::cell::Cell::new(0),
        }));
        let limiter = crate::Limiter::new();
        let runtime_config = Value::None;
        let run_ctx = default_run_ctx(&registry, &limiter, &runtime_config);
        let token = CancellationToken::new();

        execute_tool(
            &op,
            &tool,
            &store,
            &store.root,
            &Value::None,
            &Frame::root(),
            &run_ctx,
            &crate::NullObserver,
            &token,
        )
        .await
        .unwrap();

        let snapshot = store.snapshot(&store.root);
        let node = snapshot
            .as_dict()
            .unwrap()
            .get(&Value::from("fetch"))
            .unwrap()
            .as_dict()
            .unwrap();
        assert_eq!(node.get(&Value::from("value")), Some(&Value::from("ok")));
        let meta = node.get(&Value::from("meta")).unwrap().as_dict().unwrap();
        assert_eq!(meta.get(&Value::from("error")), Some(&Value::None));
        assert_eq!(
            meta.get(&Value::from("retries_used")),
            Some(&Value::from(1i64))
        );
    }

    #[tokio::test]
    async fn a_build_error_fails_one_attempt_and_is_retried_like_any_other_failure() {
        // `registry::Builder` is now
        // fallible, like `plugins/factory.py::_build_shell`/
        // `plugin_env_override`, which validate their own config and
        // raise. `flaky_build` (`test-tools` feature) fails its first
        // build, succeeds on the second -- dispatched entirely through
        // `resolve_plugin`'s own fallback to `electricity_tools::
        // build_plugin` (never registered in `registry` directly), so
        // this exercises the real per-attempt rebuild, not a stand-in.
        let mut plugins = Dict::new();
        let mut flaky_build_cfg = Dict::new();
        flaky_build_cfg.insert(
            Value::from("id"),
            Value::from("a_build_error_fails_one_attempt_and_is_retried"),
        );
        flaky_build_cfg.insert(Value::from("fail_times"), Value::from(1i64));
        plugins.insert(Value::from("flaky_build"), Value::Dict(flaky_build_cfg));
        let mut runtime = Dict::new();
        runtime.insert(Value::from("plugins"), Value::Dict(plugins));
        let runtime_config = Value::Dict(runtime);

        let mut tool = tool_op(IndexMap::new());
        tool.provider = "flaky_build".to_string();
        tool.retries = electricity_bytecode::RetryPolicy {
            max_attempts: 2,
            backoff_ms: 0,
        };
        let op = Op {
            kind: electricity_bytecode::NodeKind::Leaf(Box::new(
                electricity_bytecode::LeafKind::Tool(tool.clone()),
            )),
            ..tool_node(OnError::Fail)
        };
        let store = crate::Store::new();
        let registry = ToolRegistry::new();
        let limiter = crate::Limiter::new();
        let run_ctx = default_run_ctx(&registry, &limiter, &runtime_config);
        let token = CancellationToken::new();

        execute_tool(
            &op,
            &tool,
            &store,
            &store.root,
            &Value::None,
            &Frame::root(),
            &run_ctx,
            &crate::NullObserver,
            &token,
        )
        .await
        .unwrap();

        let snapshot = store.snapshot(&store.root);
        let node = snapshot
            .as_dict()
            .unwrap()
            .get(&Value::from("fetch"))
            .unwrap()
            .as_dict()
            .unwrap();
        assert_eq!(node.get(&Value::from("value")), Some(&Value::from("ok")));
        let meta = node.get(&Value::from("meta")).unwrap().as_dict().unwrap();
        assert_eq!(meta.get(&Value::from("error")), Some(&Value::None));
        assert_eq!(
            meta.get(&Value::from("retries_used")),
            Some(&Value::from(1i64))
        );
        assert_eq!(meta.get(&Value::from("waiting_for")), Some(&Value::None));
    }

    #[tokio::test]
    async fn a_not_ok_result_with_no_stderr_uses_the_default_failure_text() {
        struct AlwaysNotOk;
        #[async_trait::async_trait(?Send)]
        impl electricity_tools::ToolPlugin for AlwaysNotOk {
            fn name(&self) -> &str {
                "flaky"
            }
            async fn execute(
                &self,
                _params: Value,
                _call: &electricity_tools::ToolCall<'_>,
            ) -> Result<electricity_tools::ToolResult, electricity_tools::ToolError> {
                let mut result =
                    electricity_tools::ToolResult::new(Value::None, Value::Dict(Dict::new()));
                result.ok = false;
                Ok(result)
            }
            fn check(&self) -> electricity_tools::CheckResult {
                electricity_tools::CheckResult {
                    ok: true,
                    missing: Vec::new(),
                    message: None,
                }
            }
        }

        let mut tool = tool_op(IndexMap::new());
        tool.provider = "flaky".to_string();
        let op = Op {
            kind: electricity_bytecode::NodeKind::Leaf(Box::new(
                electricity_bytecode::LeafKind::Tool(tool.clone()),
            )),
            ..tool_node(OnError::Fail)
        };
        let store = crate::Store::new();
        let mut registry = ToolRegistry::new();
        registry.register(Box::new(AlwaysNotOk));
        let limiter = crate::Limiter::new();
        let runtime_config = Value::None;
        let run_ctx = default_run_ctx(&registry, &limiter, &runtime_config);
        let token = CancellationToken::new();

        let err = execute_tool(
            &op,
            &tool,
            &store,
            &store.root,
            &Value::None,
            &Frame::root(),
            &run_ctx,
            &crate::NullObserver,
            &token,
        )
        .await
        .unwrap_err();
        assert_eq!(err.to_string(), "flaky tool reported failure (ok=False)");
    }

    #[tokio::test]
    async fn a_parse_json_failures_own_raw_output_is_recorded_on_meta() {
        // Issue #576: a `parse: json` failure (`ErrorCause::
        // ParseFailureRawOutput`) still records `meta.stdout`/
        // `meta.stderr`/`meta.exit_code`, the same raw-output fields a
        // successful run of the same tool already gets.
        struct ParseFailsTool;
        #[async_trait::async_trait(?Send)]
        impl electricity_tools::ToolPlugin for ParseFailsTool {
            fn name(&self) -> &str {
                "parsey"
            }
            async fn execute(
                &self,
                _params: Value,
                _call: &electricity_tools::ToolCall<'_>,
            ) -> Result<electricity_tools::ToolResult, electricity_tools::ToolError> {
                Err(electricity_tools::ToolError {
                    py_class: electricity_tools::PyExc::ValueError,
                    message: "parsey parse: json: stdout is not valid JSON (exit 1): \
                              Expecting value: line 1 column 1 (char 0); stdout begins \
                              'not json'"
                        .to_string(),
                    cause: electricity_tools::ErrorCause::ParseFailureRawOutput {
                        stdout: "not json".to_string(),
                        stderr: "warn\n".to_string(),
                        exit_code: 1,
                    },
                })
            }
            fn check(&self) -> electricity_tools::CheckResult {
                electricity_tools::CheckResult {
                    ok: true,
                    missing: Vec::new(),
                    message: None,
                }
            }
        }

        let mut tool = tool_op(IndexMap::new());
        tool.provider = "parsey".to_string();
        let op = Op {
            kind: electricity_bytecode::NodeKind::Leaf(Box::new(
                electricity_bytecode::LeafKind::Tool(tool.clone()),
            )),
            ..tool_node(OnError::Continue)
        };
        let store = crate::Store::new();
        let mut registry = ToolRegistry::new();
        registry.register(Box::new(ParseFailsTool));
        let limiter = crate::Limiter::new();
        let runtime_config = Value::None;
        let run_ctx = default_run_ctx(&registry, &limiter, &runtime_config);
        let token = CancellationToken::new();

        execute_tool(
            &op,
            &tool,
            &store,
            &store.root,
            &Value::None,
            &Frame::root(),
            &run_ctx,
            &crate::NullObserver,
            &token,
        )
        .await
        .unwrap();

        let snapshot = store.snapshot(&store.root);
        let node = snapshot
            .as_dict()
            .unwrap()
            .get(&Value::from("fetch"))
            .unwrap()
            .as_dict()
            .unwrap();
        let meta = node.get(&Value::from("meta")).unwrap().as_dict().unwrap();
        assert_eq!(
            meta.get(&Value::from("stdout")),
            Some(&Value::from("not json"))
        );
        assert_eq!(
            meta.get(&Value::from("stderr")),
            Some(&Value::from("warn\n"))
        );
        assert_eq!(
            meta.get(&Value::from("exit_code")),
            Some(&Value::from(1i64))
        );
    }

    #[tokio::test]
    async fn meta_binary_is_set_generically_from_any_providers_own_raw_binary_key() {
        // `core/tool.py:822-823`'s own
        // `if "binary" in result.raw: meta["binary"] = result.raw[
        // "binary"]` is generic across every provider, not the
        // HTTP-family write -- `json` never produces one, so this
        // uses a test-only tool whose `raw` does.
        struct BinaryTool;
        #[async_trait::async_trait(?Send)]
        impl electricity_tools::ToolPlugin for BinaryTool {
            fn name(&self) -> &str {
                "binary_tool"
            }
            async fn execute(
                &self,
                _params: Value,
                _call: &electricity_tools::ToolCall<'_>,
            ) -> Result<electricity_tools::ToolResult, electricity_tools::ToolError> {
                let mut raw = Dict::new();
                raw.insert(Value::from("binary"), Value::from("/usr/bin/widget"));
                Ok(electricity_tools::ToolResult::new(
                    Value::from("ok"),
                    Value::Dict(raw),
                ))
            }
            fn check(&self) -> electricity_tools::CheckResult {
                electricity_tools::CheckResult {
                    ok: true,
                    missing: Vec::new(),
                    message: None,
                }
            }
        }

        let mut tool = tool_op(IndexMap::new());
        tool.provider = "binary_tool".to_string();
        let op = Op {
            kind: electricity_bytecode::NodeKind::Leaf(Box::new(
                electricity_bytecode::LeafKind::Tool(tool.clone()),
            )),
            ..tool_node(OnError::Fail)
        };
        let store = crate::Store::new();
        let mut registry = ToolRegistry::new();
        registry.register(Box::new(BinaryTool));
        let limiter = crate::Limiter::new();
        let runtime_config = Value::None;
        let run_ctx = default_run_ctx(&registry, &limiter, &runtime_config);
        let token = CancellationToken::new();

        execute_tool(
            &op,
            &tool,
            &store,
            &store.root,
            &Value::None,
            &Frame::root(),
            &run_ctx,
            &crate::NullObserver,
            &token,
        )
        .await
        .unwrap();

        let snapshot = store.snapshot(&store.root);
        let node = snapshot
            .as_dict()
            .unwrap()
            .get(&Value::from("fetch"))
            .unwrap()
            .as_dict()
            .unwrap();
        let meta = node.get(&Value::from("meta")).unwrap().as_dict().unwrap();
        assert_eq!(
            meta.get(&Value::from("binary")),
            Some(&Value::from("/usr/bin/widget"))
        );
    }

    #[tokio::test]
    async fn meta_binary_is_popped_at_the_start_of_the_next_attempt() {
        // `core/tool.py:662`'s own `meta.pop("binary", None)` at every
        // attempt start -- a reused node (an unnamed loop's next pass,
        // or this effect's own next attempt) must not keep a prior
        // pass's `binary` sitting next to a provider that never sets
        // one, the same reason `stdout`/`stderr`/`raw` are reset too.
        let mut tool = tool_op(IndexMap::new());
        tool.provider = "json".to_string();
        let op = Op {
            kind: electricity_bytecode::NodeKind::Leaf(Box::new(
                electricity_bytecode::LeafKind::Tool(tool.clone()),
            )),
            ..tool_node(OnError::Fail)
        };
        let store = crate::Store::new();
        let registry = ToolRegistry::new();
        let limiter = crate::Limiter::new();
        let runtime_config = Value::None;
        let run_ctx = default_run_ctx(&registry, &limiter, &runtime_config);
        let token = CancellationToken::new();

        let effect_node = store
            .ensure_dict(&store.root, Value::from("fetch"))
            .unwrap();
        let meta_node = store
            .ensure_dict(&effect_node, Value::from("meta"))
            .unwrap();
        set_leaf(&store, &meta_node, "binary", Value::from("/usr/bin/stale"));

        execute_tool(
            &op,
            &tool,
            &store,
            &store.root,
            &Value::None,
            &Frame::root(),
            &run_ctx,
            &crate::NullObserver,
            &token,
        )
        .await
        .unwrap_err();

        let snapshot = store.snapshot(&store.root);
        let node = snapshot
            .as_dict()
            .unwrap()
            .get(&Value::from("fetch"))
            .unwrap()
            .as_dict()
            .unwrap();
        let meta = node.get(&Value::from("meta")).unwrap().as_dict().unwrap();
        assert_eq!(meta.get(&Value::from("binary")), None);
    }

    /// A test-only [`electricity_tools::ToolPlugin`] that always raises
    /// a typed [`electricity_tools::ToolError`] -- PR #454's own
    /// probe: "a FailTool returning `ErrorCause::NoReply`/
    /// `PyExc::ValueError` reaches `execute_tool` with both fields
    /// intact".
    struct RaisingTool;

    #[async_trait::async_trait(?Send)]
    impl electricity_tools::ToolPlugin for RaisingTool {
        fn name(&self) -> &str {
            "raising"
        }

        async fn execute(
            &self,
            _params: Value,
            _call: &electricity_tools::ToolCall<'_>,
        ) -> Result<electricity_tools::ToolResult, electricity_tools::ToolError> {
            Err(electricity_tools::ToolError {
                py_class: electricity_tools::PyExc::ValueError,
                message: "no reply from the server".to_string(),
                cause: electricity_tools::ErrorCause::NoReply,
            })
        }

        fn check(&self) -> electricity_tools::CheckResult {
            electricity_tools::CheckResult {
                ok: true,
                missing: Vec::new(),
                message: None,
            }
        }
    }

    #[tokio::test]
    async fn a_raised_tool_errors_class_and_cause_reach_execute_tool_intact() {
        let mut tool = tool_op(IndexMap::new());
        tool.provider = "raising".to_string();
        tool.retries = electricity_bytecode::RetryPolicy {
            max_attempts: 1,
            backoff_ms: 0,
        };
        let op = Op {
            kind: electricity_bytecode::NodeKind::Leaf(Box::new(
                electricity_bytecode::LeafKind::Tool(tool.clone()),
            )),
            ..tool_node(OnError::Fail)
        };
        let store = crate::Store::new();
        let mut registry = ToolRegistry::new();
        registry.register(Box::new(RaisingTool));
        let limiter = crate::Limiter::new();
        let runtime_config = Value::None;
        let run_ctx = default_run_ctx(&registry, &limiter, &runtime_config);
        let token = CancellationToken::new();

        let err = execute_tool(
            &op,
            &tool,
            &store,
            &store.root,
            &Value::None,
            &Frame::root(),
            &run_ctx,
            &crate::NullObserver,
            &token,
        )
        .await
        .unwrap_err();

        let VmError::Raised {
            py_class,
            message,
            cause,
            ..
        } = err
        else {
            panic!("expected a VmError::Raised, got a different VmError variant");
        };
        assert_eq!(py_class, electricity_tools::PyExc::ValueError);
        assert_eq!(cause, electricity_tools::ErrorCause::NoReply);
        assert_eq!(message, "no reply from the server");
    }

    /// A test-only [`electricity_tools::ToolPlugin`] that reports tokens
    /// on a successful first attempt, then raises on every attempt
    /// after -- `core/tool.py`'s own exception-handler rewrite
    /// (`tool.py:1104-1111`, issue #724): the pass's own final failure
    /// still carries the earlier attempt's own total.
    struct TokensThenRaisingTool {
        calls: std::cell::Cell<u32>,
    }

    #[async_trait::async_trait(?Send)]
    impl electricity_tools::ToolPlugin for TokensThenRaisingTool {
        fn name(&self) -> &str {
            "tokens_then_raising"
        }

        async fn execute(
            &self,
            _params: Value,
            _call: &electricity_tools::ToolCall<'_>,
        ) -> Result<electricity_tools::ToolResult, electricity_tools::ToolError> {
            let call = self.calls.get();
            self.calls.set(call + 1);
            if call == 0 {
                let mut result =
                    electricity_tools::ToolResult::new(Value::None, Value::Dict(Dict::new()));
                result.ok = false;
                result.stderr = Some("tokens_then_raising: attempt 0 failed".to_string());
                result.tokens_sent = Some(5);
                result.tokens_received = Some(7);
                return Ok(result);
            }
            Err(electricity_tools::ToolError {
                py_class: electricity_tools::PyExc::ValueError,
                message: "no reply from the server".to_string(),
                cause: electricity_tools::ErrorCause::NoReply,
            })
        }

        fn check(&self) -> electricity_tools::CheckResult {
            electricity_tools::CheckResult {
                ok: true,
                missing: Vec::new(),
                message: None,
            }
        }
    }

    /// Issue #668: the token totals an earlier, token-reporting attempt
    /// left behind are restored before `retries_used`/`meta.attempts`
    /// are written, not after -- `attempts` must stay the last key of
    /// `meta` on this path too, same as on the success path.
    #[tokio::test]
    async fn a_raised_failure_after_an_earlier_successful_attempt_still_carries_its_tokens_total() {
        let mut tool = tool_op(IndexMap::new());
        tool.provider = "tokens_then_raising".to_string();
        tool.retries = electricity_bytecode::RetryPolicy {
            max_attempts: 2,
            backoff_ms: 0,
        };
        let op = Op {
            kind: electricity_bytecode::NodeKind::Leaf(Box::new(
                electricity_bytecode::LeafKind::Tool(tool.clone()),
            )),
            ..tool_node(OnError::Fail)
        };
        let store = crate::Store::new();
        let mut registry = ToolRegistry::new();
        registry.register(Box::new(TokensThenRaisingTool {
            calls: std::cell::Cell::new(0),
        }));
        let limiter = crate::Limiter::new();
        let runtime_config = Value::None;
        let run_ctx = default_run_ctx(&registry, &limiter, &runtime_config);
        let token = CancellationToken::new();

        execute_tool(
            &op,
            &tool,
            &store,
            &store.root,
            &Value::None,
            &Frame::root(),
            &run_ctx,
            &crate::NullObserver,
            &token,
        )
        .await
        .unwrap_err();

        let snapshot = store.snapshot(&store.root);
        let node = snapshot
            .as_dict()
            .unwrap()
            .get(&Value::from("fetch"))
            .unwrap()
            .as_dict()
            .unwrap();
        let meta = node.get(&Value::from("meta")).unwrap().as_dict().unwrap();
        assert_eq!(
            meta.get(&Value::from("tokens_sent_total")),
            Some(&Value::from(5))
        );
        assert_eq!(
            meta.get(&Value::from("tokens_received_total")),
            Some(&Value::from(7))
        );
        assert_eq!(meta.keys().last(), Some(&Value::from("attempts")));
    }

    #[tokio::test]
    async fn a_huge_raw_value_is_capped_through_execute_tools_own_wiring() {
        // The real `json` tool's own `ToolResult.raw` is always a tiny
        // `{"mode": "..."}` -- the 64 KiB cap can never fire through it.
        // This mock plugin returns a `raw` well past the cap so this
        // test exercises `execute_tool`'s own `capped_raw` wiring end to
        // end, not just `electricity_redaction::cap_raw`'s own (already
        // golden-tested) unit behaviour.
        struct HugeRawTool;
        #[async_trait::async_trait(?Send)]
        impl electricity_tools::ToolPlugin for HugeRawTool {
            fn name(&self) -> &str {
                "huge_raw"
            }
            async fn execute(
                &self,
                _params: Value,
                _call: &electricity_tools::ToolCall<'_>,
            ) -> Result<electricity_tools::ToolResult, electricity_tools::ToolError> {
                let mut raw = Dict::new();
                let body = "a".repeat(electricity_redaction::RAW_META_MAX_BYTES + 1);
                raw.insert(Value::from("body"), Value::from(body.as_str()));
                Ok(electricity_tools::ToolResult::new(
                    Value::from("ok"),
                    Value::Dict(raw),
                ))
            }
            fn check(&self) -> electricity_tools::CheckResult {
                electricity_tools::CheckResult {
                    ok: true,
                    missing: Vec::new(),
                    message: None,
                }
            }
        }

        let mut tool = tool_op(IndexMap::new());
        tool.provider = "huge_raw".to_string();
        let op = Op {
            kind: electricity_bytecode::NodeKind::Leaf(Box::new(
                electricity_bytecode::LeafKind::Tool(tool.clone()),
            )),
            ..tool_node(OnError::Fail)
        };
        let store = crate::Store::new();
        let mut registry = ToolRegistry::new();
        registry.register(Box::new(HugeRawTool));
        let limiter = crate::Limiter::new();
        let runtime_config = Value::None;
        let run_ctx = default_run_ctx(&registry, &limiter, &runtime_config);
        let token = CancellationToken::new();

        execute_tool(
            &op,
            &tool,
            &store,
            &store.root,
            &Value::None,
            &Frame::root(),
            &run_ctx,
            &crate::NullObserver,
            &token,
        )
        .await
        .unwrap();

        let snapshot = store.snapshot(&store.root);
        let node = snapshot
            .as_dict()
            .unwrap()
            .get(&Value::from("fetch"))
            .unwrap()
            .as_dict()
            .unwrap();
        let meta = node.get(&Value::from("meta")).unwrap().as_dict().unwrap();
        let raw = meta.get(&Value::from("raw")).unwrap().as_dict().unwrap();
        // Exact values, not just key presence: `{"body": "<N+1 a's>"}`
        // is plain ASCII with no redaction-sensitive shape, so its own
        // `json.dumps` encoding (`core/tool.py::_capped_raw`'s own
        // separators, matched byte for byte against
        // `electricity-json/src/writer.rs`) is computable here directly,
        // the same way `generate_tool_runtime_corpus.py`'s own
        // `cap_raw_cases` compute `_capped_raw`'s own
        // `_original_bytes`/`_preview` fields from a real encoded byte
        // string.
        let encoded = format!(
            "{{\"body\": \"{}\"}}",
            "a".repeat(electricity_redaction::RAW_META_MAX_BYTES + 1)
        );
        assert_eq!(
            raw.get(&Value::from("_truncated")),
            Some(&Value::Bool(true))
        );
        assert_eq!(
            raw.get(&Value::from("_original_bytes")),
            Some(&Value::from(encoded.len() as i64))
        );
        assert_eq!(
            raw.get(&Value::from("_preview")),
            Some(&Value::from(
                &encoded[..electricity_redaction::RAW_META_MAX_BYTES]
            ))
        );
    }

    #[tokio::test]
    // Cancellation point 1 of 3 this module tests directly: suspended in the
    // backoff sleep, where `token.cancelled()` is the only ready branch.
    async fn a_cancelled_token_stops_a_queued_retry() {
        let mut params = IndexMap::new();
        params.insert(Value::from("mode"), template("bogus"));
        let mut tool = tool_op(params.clone());
        tool.retries = electricity_bytecode::RetryPolicy {
            max_attempts: 5,
            backoff_ms: 60_000,
        };
        let op = Op {
            kind: electricity_bytecode::NodeKind::Leaf(Box::new(
                electricity_bytecode::LeafKind::Tool(tool.clone()),
            )),
            ..tool_node(OnError::Fail)
        };
        let store = crate::Store::new();
        let registry = json_registry();
        let limiter = crate::Limiter::new();
        let runtime_config = Value::None;
        let run_ctx = default_run_ctx(&registry, &limiter, &runtime_config);
        let token = CancellationToken::new();

        let run = async {
            execute_tool(
                &op,
                &tool,
                &store,
                &store.root,
                &Value::None,
                &Frame::root(),
                &run_ctx,
                &crate::NullObserver,
                &token,
            )
            .await
        };
        tokio::pin!(run);

        for _ in 0..4 {
            tokio::select! {
                _ = &mut run => unreachable!("must still be sleeping its backoff"),
                _ = tokio::task::yield_now() => {}
            }
        }
        token.request(2);
        let err = run.await.unwrap_err();
        assert_eq!(err, VmError::Cancelled);
    }

    #[tokio::test]
    // Cancellation point 2 of 3: the limiter wait (already exercised
    // indirectly by `a_contended_group_slot_reports_waiting_for_then_
    // clears_it`'s own `Waiting` assertions, but this test is the one
    // that actually cancels the token while blocked there and checks
    // the function returns `Err(VmError::Cancelled)`, not an ordinary
    // `VmError::Raised` failure or a successful completion once the slot
    // frees up later).
    async fn a_cancelled_token_stops_a_queued_limiter_wait() {
        let mut params = IndexMap::new();
        params.insert(Value::from("mode"), template("parse"));
        params.insert(Value::from("input"), template("1"));
        let mut tool = tool_op(params);
        tool.group = Some("io".to_string());
        let op = Op {
            kind: electricity_bytecode::NodeKind::Leaf(Box::new(
                electricity_bytecode::LeafKind::Tool(tool.clone()),
            )),
            ..tool_node(OnError::Fail)
        };
        let store = crate::Store::new();
        let registry = json_registry();
        let limiter = crate::Limiter::with_limits(None, [("io".to_string(), 1)]);
        let runtime_config = Value::None;
        let run_ctx = default_run_ctx(&registry, &limiter, &runtime_config);
        let token = CancellationToken::new();

        // Hold the only `io` slot for the whole test -- never dropped,
        // so `execute_tool`'s own wait never resolves on its own.
        let _holder = limiter.acquire(Some("io")).await.unwrap();

        let run = async {
            execute_tool(
                &op,
                &tool,
                &store,
                &store.root,
                &Value::None,
                &Frame::root(),
                &run_ctx,
                &crate::NullObserver,
                &token,
            )
            .await
        };
        tokio::pin!(run);

        for _ in 0..4 {
            tokio::select! {
                _ = &mut run => unreachable!("must not finish while the group slot is held"),
                _ = tokio::task::yield_now() => {}
            }
        }
        token.request(2);
        let err = run.await.unwrap_err();
        assert_eq!(err, VmError::Cancelled);
    }

    #[tokio::test]
    // Cancellation point 3 of 3: inside `run_tool`'s own dispatch --
    // `run_tool`'s future carries no token of its own, so this is the
    // one point where a cancellation hit depends entirely on
    // `execute_tool`'s own `select!` racing it against the dispatch,
    // not on anything the dispatched plugin itself checks.
    async fn a_cancelled_token_stops_a_tool_dispatch_in_flight() {
        struct PendingForeverTool;
        #[async_trait::async_trait(?Send)]
        impl electricity_tools::ToolPlugin for PendingForeverTool {
            fn name(&self) -> &str {
                "pending_forever"
            }
            async fn execute(
                &self,
                _params: Value,
                _call: &electricity_tools::ToolCall<'_>,
            ) -> Result<electricity_tools::ToolResult, electricity_tools::ToolError> {
                std::future::pending::<()>().await;
                unreachable!("never resolves")
            }
            fn check(&self) -> electricity_tools::CheckResult {
                electricity_tools::CheckResult {
                    ok: true,
                    missing: Vec::new(),
                    message: None,
                }
            }
        }

        let mut tool = tool_op(IndexMap::new());
        tool.provider = "pending_forever".to_string();
        let op = Op {
            kind: electricity_bytecode::NodeKind::Leaf(Box::new(
                electricity_bytecode::LeafKind::Tool(tool.clone()),
            )),
            ..tool_node(OnError::Fail)
        };
        let store = crate::Store::new();
        let mut registry = ToolRegistry::new();
        registry.register(Box::new(PendingForeverTool));
        let limiter = crate::Limiter::new();
        let runtime_config = Value::None;
        let run_ctx = default_run_ctx(&registry, &limiter, &runtime_config);
        let token = CancellationToken::new();

        let run = async {
            execute_tool(
                &op,
                &tool,
                &store,
                &store.root,
                &Value::None,
                &Frame::root(),
                &run_ctx,
                &crate::NullObserver,
                &token,
            )
            .await
        };
        tokio::pin!(run);

        for _ in 0..4 {
            tokio::select! {
                _ = &mut run => unreachable!("must still be waiting on the pending dispatch"),
                _ = tokio::task::yield_now() => {}
            }
        }
        token.request(2);
        let err = run.await.unwrap_err();
        assert_eq!(err, VmError::Cancelled);
    }

    #[tokio::test]
    // A free slot is taken all the same, but the tool doesn't start (#1147):
    // the signal can have come while the call was being prepared, or while it
    // waited for the slot.
    async fn a_signal_before_the_dispatch_starts_no_tool() {
        let mut params = IndexMap::new();
        params.insert(Value::from("mode"), template("parse"));
        params.insert(Value::from("input"), template("1"));
        let tool = tool_op(params);
        let op = Op {
            kind: electricity_bytecode::NodeKind::Leaf(Box::new(
                electricity_bytecode::LeafKind::Tool(tool.clone()),
            )),
            ..tool_node(OnError::Fail)
        };
        let store = crate::Store::new();
        let registry = json_registry();
        let limiter = crate::Limiter::new();
        let runtime_config = Value::None;
        let run_ctx = default_run_ctx(&registry, &limiter, &runtime_config);
        let token = CancellationToken::new();
        token.mark(2);

        let result = execute_tool(
            &op,
            &tool,
            &store,
            &store.root,
            &Value::None,
            &Frame::root(),
            &run_ctx,
            &crate::NullObserver,
            &token,
        )
        .await;

        assert_eq!(result, Err(VmError::Cancelled));
        let snapshot = store.snapshot(&store.root);
        let node = snapshot.as_dict().unwrap().get(&Value::from("fetch"));
        let node = node.unwrap().as_dict().unwrap();
        assert_eq!(node.get(&Value::from("value")), Some(&Value::None));
    }

    #[tokio::test]
    // What a process-backed tool's `run_tracked` does when the signal comes just
    // before it starts anything: it returns `Err(Cancelled)` synchronously,
    // before its first `.await`, turned into `ToolError::message("cancelled")`
    // by `subprocess_tool.rs`/`shell.rs`/`ffmpeg.rs` alike. Against `biased;`,
    // that makes the dispatch `select!`'s `run_tool(...)` branch already `Ready`
    // on its very first poll, so it wins over `token.cancelled()` -- this must
    // still come back as `VmError::Cancelled`, not an ordinary,
    // `on_error`-recordable failure.
    async fn a_dispatch_that_itself_says_cancelled_is_no_failure_of_the_tool() {
        struct SynchronouslyCancelledTool;
        #[async_trait::async_trait(?Send)]
        impl electricity_tools::ToolPlugin for SynchronouslyCancelledTool {
            fn name(&self) -> &str {
                "synchronously_cancelled"
            }
            async fn execute(
                &self,
                _params: Value,
                call: &electricity_tools::ToolCall<'_>,
            ) -> Result<electricity_tools::ToolResult, electricity_tools::ToolError> {
                // No `.await` at all -- mirrors `run_tracked`'s own
                // `if token.is_set() { return Err(ProcError::Cancelled) }`
                // ahead of `Popen`, which never yields either.
                call.token.request(2);
                Err(electricity_tools::ToolError::message("cancelled"))
            }
            fn check(&self) -> electricity_tools::CheckResult {
                electricity_tools::CheckResult {
                    ok: true,
                    missing: Vec::new(),
                    message: None,
                }
            }
        }

        let mut tool = tool_op(IndexMap::new());
        tool.provider = "synchronously_cancelled".to_string();
        let op = Op {
            kind: electricity_bytecode::NodeKind::Leaf(Box::new(
                electricity_bytecode::LeafKind::Tool(tool.clone()),
            )),
            ..tool_node(OnError::Fail)
        };
        let store = crate::Store::new();
        let mut registry = ToolRegistry::new();
        registry.register(Box::new(SynchronouslyCancelledTool));
        let limiter = crate::Limiter::new();
        let runtime_config = Value::None;
        let run_ctx = default_run_ctx(&registry, &limiter, &runtime_config);
        let token = CancellationToken::new();

        let err = execute_tool(
            &op,
            &tool,
            &store,
            &store.root,
            &Value::None,
            &Frame::root(),
            &run_ctx,
            &crate::NullObserver,
            &token,
        )
        .await
        .unwrap_err();
        assert_eq!(err, VmError::Cancelled);
    }

    #[tokio::test]
    // The same race's other ready branch: with the slot held elsewhere,
    // `acquire_reporting`'s own future is genuinely pending (not ready)
    // at the select's first poll, so `token.cancelled()` is the only
    // ready branch here -- no race, `biased;` only decides *which* ready
    // branch wins when more than one is.
    async fn a_cancelled_token_before_the_call_with_the_slot_held_cancels_after_waiting_for() {
        for _ in 0..20 {
            let mut params = IndexMap::new();
            params.insert(Value::from("mode"), template("parse"));
            params.insert(Value::from("input"), template("1"));
            let mut tool = tool_op(params);
            tool.group = Some("io".to_string());
            let op = Op {
                kind: electricity_bytecode::NodeKind::Leaf(Box::new(
                    electricity_bytecode::LeafKind::Tool(tool.clone()),
                )),
                ..tool_node(OnError::Fail)
            };
            let store = crate::Store::new();
            let registry = json_registry();
            let limiter = crate::Limiter::with_limits(None, [("io".to_string(), 1)]);
            let runtime_config = Value::None;
            let run_ctx = default_run_ctx(&registry, &limiter, &runtime_config);
            let token = CancellationToken::new();

            // Held for the whole attempt -- never dropped before the
            // call below returns, so the group slot is never actually
            // free for it to take.
            let _holder = limiter.acquire(Some("io")).await.unwrap();
            token.request(2);

            let err = execute_tool(
                &op,
                &tool,
                &store,
                &store.root,
                &Value::None,
                &Frame::root(),
                &run_ctx,
                &crate::NullObserver,
                &token,
            )
            .await
            .unwrap_err();
            assert_eq!(err, VmError::Cancelled);

            let snapshot = store.snapshot(&store.root);
            let node = snapshot
                .as_dict()
                .unwrap()
                .get(&Value::from("fetch"))
                .unwrap()
                .as_dict()
                .unwrap();
            let meta = node.get(&Value::from("meta")).unwrap().as_dict().unwrap();
            assert_eq!(
                meta.get(&Value::from("waiting_for")),
                Some(&Value::from("io"))
            );
        }
    }

    #[tokio::test(start_paused = true)]
    // The signal comes while the first attempt runs, which was interrupted then,
    // or while the second one waits for its time. That one doesn't begin: what the
    // first one said stays in `meta.error`, and `retries_used` is never set.
    async fn a_signal_before_a_due_retry_starts_none() {
        /// Fails; the signal comes meanwhile if it has a token.
        struct FailingTool(Option<CancellationToken>);
        #[async_trait::async_trait(?Send)]
        impl electricity_tools::ToolPlugin for FailingTool {
            fn name(&self) -> &str {
                "failing"
            }
            async fn execute(
                &self,
                _params: Value,
                _call: &electricity_tools::ToolCall<'_>,
            ) -> Result<electricity_tools::ToolResult, electricity_tools::ToolError> {
                if let Some(token) = &self.0 {
                    token.mark(2);
                }
                Err(electricity_tools::ToolError::message("it failed"))
            }
            fn check(&self) -> electricity_tools::CheckResult {
                electricity_tools::CheckResult {
                    ok: true,
                    missing: Vec::new(),
                    message: None,
                }
            }
        }

        for while_it_waits in [false, true].repeat(10) {
            let mut tool = tool_op(IndexMap::new());
            tool.provider = "failing".to_string();
            tool.retries = electricity_bytecode::RetryPolicy {
                max_attempts: 2,
                backoff_ms: 60_000,
            };
            let op = Op {
                kind: electricity_bytecode::NodeKind::Leaf(Box::new(
                    electricity_bytecode::LeafKind::Tool(tool.clone()),
                )),
                ..tool_node(OnError::Fail)
            };
            let store = crate::Store::new();
            let token = CancellationToken::new();
            let mut registry = ToolRegistry::new();
            let during = (!while_it_waits).then(|| token.clone());
            registry.register(Box::new(FailingTool(during)));
            let limiter = crate::Limiter::new();
            let runtime_config = Value::None;
            let run_ctx = default_run_ctx(&registry, &limiter, &runtime_config);

            let frame = Frame::root();
            let mark = async {
                token.mark(2);
                std::future::pending::<()>().await;
            };
            let result = tokio::select! {
                biased;
                result = execute_tool(
                    &op,
                    &tool,
                    &store,
                    &store.root,
                    &runtime_config,
                    &frame,
                    &run_ctx,
                    &crate::NullObserver,
                    &token,
                ) => result,
                () = mark => unreachable!(),
            };
            assert_eq!(result, Err(VmError::Cancelled));

            let snapshot = store.snapshot(&store.root);
            let node = snapshot.as_dict().unwrap().get(&Value::from("fetch"));
            let meta = node.unwrap().as_dict().unwrap().get(&Value::from("meta"));
            let meta = meta.unwrap().as_dict().unwrap();
            let error = meta.get(&Value::from("error"));
            let failed = Value::from("it failed");
            let expected = if while_it_waits {
                &failed
            } else {
                &Value::None
            };
            assert_eq!(error, Some(expected));
            assert!(!meta.contains_key(&Value::from("retries_used")));
        }
    }

    /// A test-only HTTP-family [`electricity_tools::ToolPlugin`]
    /// double, registered as `http` itself (`http_family_provider`'s
    /// own exact-spelling check) -- a scripted queue of `(status,
    /// headers, ok)` results, exercising `meta.status_code` and the
    /// status-classified retry branch without a real socket (issue
    /// #485; the real `HttpPlugin`'s own end-to-end behaviour is
    /// pinned by `electricity-tools`' own `tests/http_plugin.rs`
    /// instead).
    type ScriptedHttpResponse = (i64, Vec<(&'static str, &'static str)>, bool);

    struct HttpShapedTool {
        responses: std::cell::RefCell<std::collections::VecDeque<ScriptedHttpResponse>>,
    }

    #[async_trait::async_trait(?Send)]
    impl electricity_tools::ToolPlugin for HttpShapedTool {
        fn name(&self) -> &str {
            "http"
        }

        async fn execute(
            &self,
            _params: Value,
            _call: &electricity_tools::ToolCall<'_>,
        ) -> Result<electricity_tools::ToolResult, electricity_tools::ToolError> {
            let (status, headers, ok) = self
                .responses
                .borrow_mut()
                .pop_front()
                .expect("HttpShapedTool: scripted response queue exhausted");
            let mut headers_dict = Dict::new();
            for (k, v) in headers {
                headers_dict.insert(Value::from(k), Value::from(v));
            }
            let mut raw = Dict::new();
            raw.insert(Value::from("status"), Value::from(status));
            raw.insert(Value::from("headers"), Value::Dict(headers_dict));
            let mut result = electricity_tools::ToolResult::new(Value::from("v"), Value::Dict(raw));
            result.ok = ok;
            if !ok {
                result.stderr = Some(format!("HTTP {status}: reason"));
            }
            Ok(result)
        }

        fn check(&self) -> electricity_tools::CheckResult {
            electricity_tools::CheckResult {
                ok: true,
                missing: Vec::new(),
                message: None,
            }
        }
    }

    fn http_tool_op(max_attempts: u32) -> ToolOp {
        let mut tool = tool_op(IndexMap::new());
        tool.provider = "http".to_string();
        tool.retries = electricity_bytecode::RetryPolicy {
            max_attempts,
            backoff_ms: 0,
        };
        tool
    }

    #[tokio::test]
    async fn a_429_with_retry_after_zero_then_200_retries_once_and_writes_status_code() {
        let tool = http_tool_op(3);
        let op = Op {
            kind: electricity_bytecode::NodeKind::Leaf(Box::new(
                electricity_bytecode::LeafKind::Tool(tool.clone()),
            )),
            ..tool_node(OnError::Fail)
        };
        let store = crate::Store::new();
        let mut registry = ToolRegistry::new();
        registry.register(Box::new(HttpShapedTool {
            responses: std::cell::RefCell::new(
                vec![
                    (429i64, vec![("retry-after", "0")], false),
                    (200i64, vec![], true),
                ]
                .into(),
            ),
        }));
        let limiter = crate::Limiter::new();
        let runtime_config = Value::None;
        let run_ctx = default_run_ctx(&registry, &limiter, &runtime_config);
        let token = CancellationToken::new();

        execute_tool(
            &op,
            &tool,
            &store,
            &store.root,
            &Value::None,
            &Frame::root(),
            &run_ctx,
            &crate::NullObserver,
            &token,
        )
        .await
        .unwrap();

        let snapshot = store.snapshot(&store.root);
        let node = snapshot
            .as_dict()
            .unwrap()
            .get(&Value::from("fetch"))
            .unwrap()
            .as_dict()
            .unwrap();
        let meta = node.get(&Value::from("meta")).unwrap().as_dict().unwrap();
        assert_eq!(
            meta.get(&Value::from("status_code")),
            Some(&Value::from(200i64))
        );
        assert_eq!(
            meta.get(&Value::from("retries_used")),
            Some(&Value::from(1i64))
        );
        assert_eq!(meta.get(&Value::from("error")), Some(&Value::None));
    }

    #[tokio::test]
    async fn a_401_is_not_retried_even_with_retries_configured() {
        let tool = http_tool_op(3);
        let op = Op {
            kind: electricity_bytecode::NodeKind::Leaf(Box::new(
                electricity_bytecode::LeafKind::Tool(tool.clone()),
            )),
            ..tool_node(OnError::Continue)
        };
        let store = crate::Store::new();
        let mut registry = ToolRegistry::new();
        registry.register(Box::new(HttpShapedTool {
            responses: std::cell::RefCell::new(vec![(401i64, vec![], false)].into()),
        }));
        let limiter = crate::Limiter::new();
        let runtime_config = Value::None;
        let run_ctx = default_run_ctx(&registry, &limiter, &runtime_config);
        let token = CancellationToken::new();

        execute_tool(
            &op,
            &tool,
            &store,
            &store.root,
            &Value::None,
            &Frame::root(),
            &run_ctx,
            &crate::NullObserver,
            &token,
        )
        .await
        .unwrap();

        let snapshot = store.snapshot(&store.root);
        let node = snapshot
            .as_dict()
            .unwrap()
            .get(&Value::from("fetch"))
            .unwrap()
            .as_dict()
            .unwrap();
        let meta = node.get(&Value::from("meta")).unwrap().as_dict().unwrap();
        assert_eq!(
            meta.get(&Value::from("status_code")),
            Some(&Value::from(401i64))
        );
        assert!(!meta.contains_key(&Value::from("retries_used")));
        assert_eq!(
            meta.get(&Value::from("error")),
            Some(&Value::from("HTTP 401: reason"))
        );
    }

    #[tokio::test]
    async fn a_dispatch_time_refusal_is_recorded_and_never_retried() {
        // #772: a generated document's tool effect outside the ceiling is
        // refused right before it dispatches -- the refusal never reaches
        // `resolve_plugin` at all (`shell` is never registered below), and
        // a retry would see the same provider and the same rendered
        // params, so it must not retry even with retries configured.
        let mut tool = tool_op(IndexMap::from([(
            Value::Str("command".to_string()),
            literal(Value::Str("echo".to_string())),
        )]));
        tool.provider = "shell".to_string();
        tool.retries = electricity_bytecode::RetryPolicy {
            max_attempts: 3,
            backoff_ms: 0,
        };
        let op = Op {
            kind: electricity_bytecode::NodeKind::Leaf(Box::new(
                electricity_bytecode::LeafKind::Tool(tool.clone()),
            )),
            ..tool_node(OnError::Continue)
        };
        let store = crate::Store::new();
        let registry = ToolRegistry::new();
        let limiter = crate::Limiter::new();
        let runtime_config = Value::None;
        let run_ctx = default_run_ctx(&registry, &limiter, &runtime_config);
        let token = CancellationToken::new();
        let frame = Frame::root().with_document_tool_providers(
            std::collections::BTreeSet::new(),
            std::collections::BTreeSet::new(),
            true,
            "prime.plan_it".to_string(),
            true,
        );

        execute_tool(
            &op,
            &tool,
            &store,
            &store.root,
            &Value::None,
            &frame,
            &run_ctx,
            &crate::NullObserver,
            &token,
        )
        .await
        .unwrap();

        let snapshot = store.snapshot(&store.root);
        let node = snapshot
            .as_dict()
            .unwrap()
            .get(&Value::from("fetch"))
            .unwrap()
            .as_dict()
            .unwrap();
        let meta = node.get(&Value::from("meta")).unwrap().as_dict().unwrap();
        assert!(!meta.contains_key(&Value::from("retries_used")));
        let error = meta
            .get(&Value::from("error"))
            .and_then(Value::as_str)
            .unwrap();
        assert!(error.contains("'shell'"), "{error}");
        assert!(error.contains("prime.plan_it"), "{error}");
    }

    #[tokio::test]
    async fn params_json_setting_shell_is_refused() {
        // #772: `shell` joined `allowed_commands` as a key params_json
        // may never set -- security-sensitive settings are only ever
        // honoured from a document's own literal params block.
        let mut params = IndexMap::new();
        params.insert(Value::from("command"), template("touch x"));
        let mut tool = tool_op(params);
        tool.provider = "service".to_string();
        tool.params_json = Some(electricity_bytecode::TemplateText::new(
            "{\"shell\": true}".to_string(),
            true,
            electricity_bytecode::Escape::Html,
        ));
        let op = Op {
            kind: electricity_bytecode::NodeKind::Leaf(Box::new(
                electricity_bytecode::LeafKind::Tool(tool.clone()),
            )),
            ..tool_node(OnError::Fail)
        };
        let store = crate::Store::new();
        let registry = ToolRegistry::new();
        let limiter = crate::Limiter::new();
        let runtime_config = Value::None;
        let run_ctx = default_run_ctx(&registry, &limiter, &runtime_config);
        let token = CancellationToken::new();

        let err = execute_tool(
            &op,
            &tool,
            &store,
            &store.root,
            &Value::None,
            &Frame::root(),
            &run_ctx,
            &crate::NullObserver,
            &token,
        )
        .await
        .unwrap_err();
        assert_eq!(
            err.to_string(),
            "params_json must not set ['shell']: security-sensitive \
             settings are only honoured from a document's literal params block."
        );
    }

    #[tokio::test]
    async fn a_generated_service_string_shell_value_is_refused_like_a_literal_true() {
        // #772: the dispatch check decides `shell` with the same
        // string-aware boolean coercion the service plugin itself uses --
        // a string like "y" is truthy there too, so it must be refused
        // the same way `shell: true` is.
        let tool_params = IndexMap::from([
            (
                Value::Str("command".to_string()),
                literal(Value::Str("touch x".to_string())),
            ),
            (
                Value::Str("shell".to_string()),
                literal(Value::Str("y".to_string())),
            ),
        ]);
        let mut tool = tool_op(tool_params);
        tool.provider = "service".to_string();
        let op = Op {
            kind: electricity_bytecode::NodeKind::Leaf(Box::new(
                electricity_bytecode::LeafKind::Tool(tool.clone()),
            )),
            ..tool_node(OnError::Continue)
        };
        let store = crate::Store::new();
        let registry = ToolRegistry::new();
        let limiter = crate::Limiter::new();
        let runtime_config = Value::None;
        let run_ctx = default_run_ctx(&registry, &limiter, &runtime_config);
        let token = CancellationToken::new();
        let frame = Frame::root().with_document_tool_providers(
            std::collections::BTreeSet::from(["service".to_string()]),
            std::collections::BTreeSet::new(),
            true,
            "prime.plan_it".to_string(),
            true,
        );

        execute_tool(
            &op,
            &tool,
            &store,
            &store.root,
            &Value::None,
            &frame,
            &run_ctx,
            &crate::NullObserver,
            &token,
        )
        .await
        .unwrap();

        let snapshot = store.snapshot(&store.root);
        let node = snapshot
            .as_dict()
            .unwrap()
            .get(&Value::from("fetch"))
            .unwrap()
            .as_dict()
            .unwrap();
        let meta = node.get(&Value::from("meta")).unwrap().as_dict().unwrap();
        let error = meta
            .get(&Value::from("error"))
            .and_then(Value::as_str)
            .unwrap();
        assert!(error.contains("shell: true"), "{error}");
    }

    #[tokio::test]
    async fn a_500_retries_and_a_differently_spelled_http_provider_does_not_classify_by_status() {
        // Provider spelling (issue #485): " HTTP " still dispatches
        // this same plugin instance (registered under its own
        // normalized name by `ToolRegistry::get`'s own lookup key --
        // this test registers the double under `"http"` and dispatches
        // it by provider `" HTTP "`, which `resolve_plugin` normalizes
        // to `"http"` before the registry lookup), but `tool.provider`
        // itself (unnormalized) is what `http_family_provider` checks,
        // so this is *not* classified HTTP family: no `status_code` is
        // ever written, and a 500 retries unconditionally exactly as
        // any non-HTTP-family provider's failure would.
        let mut tool = http_tool_op(2);
        tool.provider = " HTTP ".to_string();
        let op = Op {
            kind: electricity_bytecode::NodeKind::Leaf(Box::new(
                electricity_bytecode::LeafKind::Tool(tool.clone()),
            )),
            ..tool_node(OnError::Fail)
        };
        let store = crate::Store::new();
        let mut registry = ToolRegistry::new();
        registry.register(Box::new(HttpShapedTool {
            responses: std::cell::RefCell::new(
                vec![(500i64, vec![], false), (200i64, vec![], true)].into(),
            ),
        }));
        let limiter = crate::Limiter::new();
        let runtime_config = Value::None;
        let run_ctx = default_run_ctx(&registry, &limiter, &runtime_config);
        let token = CancellationToken::new();

        execute_tool(
            &op,
            &tool,
            &store,
            &store.root,
            &Value::None,
            &Frame::root(),
            &run_ctx,
            &crate::NullObserver,
            &token,
        )
        .await
        .unwrap();

        let snapshot = store.snapshot(&store.root);
        let node = snapshot
            .as_dict()
            .unwrap()
            .get(&Value::from("fetch"))
            .unwrap()
            .as_dict()
            .unwrap();
        let meta = node.get(&Value::from("meta")).unwrap().as_dict().unwrap();
        assert!(!meta.contains_key(&Value::from("status_code")));
        assert_eq!(
            meta.get(&Value::from("retries_used")),
            Some(&Value::from(1i64))
        );
    }

    fn cel_params(pairs: Vec<(&str, Value)>) -> Dict {
        let mut dict = Dict::new();
        for (key, value) in pairs {
            dict.insert(Value::Str(key.to_string()), value);
        }
        dict
    }

    fn cel_tool_op(params: Dict) -> ToolOp {
        ToolOp {
            provider: "cel".to_string(),
            params: ParamNode::Literal(Value::Dict(params)),
            params_json: None,
            prompt: None,
            model: None,
            timeout_ms: None,
            retries: electricity_bytecode::RetryPolicy::default(),
            expect: None,
            description: None,
            group: None,
            secret_headers: IndexMap::new(),
            prompt_file: None,
            limited: false,
            confine_to: None,
        }
    }

    async fn run_cel(ctx: &Value, params: Dict) -> IndexMap<Value, Value> {
        let tool = cel_tool_op(params);
        let op = Op {
            kind: electricity_bytecode::NodeKind::Leaf(Box::new(
                electricity_bytecode::LeafKind::Tool(ToolOp {
                    provider: tool.provider.clone(),
                    params: tool.params.clone(),
                    params_json: None,
                    prompt: None,
                    model: None,
                    timeout_ms: None,
                    retries: electricity_bytecode::RetryPolicy::default(),
                    expect: None,
                    description: None,
                    group: None,
                    secret_headers: IndexMap::new(),
                    prompt_file: None,
                    limited: false,
                    confine_to: None,
                }),
            )),
            ..tool_node(OnError::Continue)
        };
        let store = crate::Store::new();
        let registry = ToolRegistry::new();
        let limiter = crate::Limiter::new();
        let runtime_config = Value::None;
        let run_ctx = default_run_ctx(&registry, &limiter, &runtime_config);
        let token = CancellationToken::new();
        execute_tool(
            &op,
            &tool,
            &store,
            &store.root,
            ctx,
            &Frame::root(),
            &run_ctx,
            &crate::NullObserver,
            &token,
        )
        .await
        .unwrap();
        let snapshot = store.snapshot(&store.root);
        snapshot
            .as_dict()
            .unwrap()
            .get(&Value::from("fetch"))
            .unwrap()
            .as_dict()
            .unwrap()
            .clone()
    }

    #[tokio::test]
    async fn cel_sets_value_and_raw_from_the_enclosing_scope() {
        let mut input = Dict::new();
        input.insert(Value::from("a"), Value::from(1i64));
        let mut state = Dict::new();
        state.insert(Value::from("input"), Value::Dict(input));
        let ctx = Value::Dict(state);

        let params = cel_params(vec![("expr", Value::from("state.input.a == 1"))]);
        let node = run_cel(&ctx, params).await;
        assert_eq!(node.get(&Value::from("value")), Some(&Value::from(true)));
        let meta = node.get(&Value::from("meta")).unwrap().as_dict().unwrap();
        let raw = meta.get(&Value::from("raw")).unwrap().as_dict().unwrap();
        assert_eq!(
            raw.get(&Value::from("expr")),
            Some(&Value::from("state.input.a == 1"))
        );
        assert_eq!(meta.get(&Value::from("error")), Some(&Value::None));
    }

    #[tokio::test]
    async fn cel_an_unset_path_is_null_without_strict() {
        let ctx = Value::Dict(Dict::new());
        let params = cel_params(vec![("expr", Value::from("state.prime.missing.value"))]);
        let node = run_cel(&ctx, params).await;
        assert_eq!(node.get(&Value::from("value")), Some(&Value::None));
        let meta = node.get(&Value::from("meta")).unwrap().as_dict().unwrap();
        assert_eq!(meta.get(&Value::from("error")), Some(&Value::None));
    }

    #[tokio::test]
    async fn cel_an_unset_path_fails_under_strict() {
        let ctx = Value::Dict(Dict::new());
        let params = cel_params(vec![
            ("expr", Value::from("state.prime.missing.value")),
            ("strict", Value::from(true)),
        ]);
        let node = run_cel(&ctx, params).await;
        let meta = node.get(&Value::from("meta")).unwrap().as_dict().unwrap();
        assert_eq!(
            meta.get(&Value::from("error")),
            Some(&Value::from(
                "CEL expression 'state.prime.missing.value' reads unset state path \
                 'state.prime.missing.value' and is marked strict."
            ))
        );
    }

    #[tokio::test]
    async fn cel_a_schema_mismatch_fails_naming_the_path() {
        let ctx = Value::Dict(Dict::new());
        let mut schema = Dict::new();
        schema.insert(Value::from("type"), Value::from("number"));
        let params = cel_params(vec![
            ("expr", Value::from("'not a number'")),
            ("schema", Value::Dict(schema)),
        ]);
        let node = run_cel(&ctx, params).await;
        let meta = node.get(&Value::from("meta")).unwrap().as_dict().unwrap();
        assert_eq!(
            meta.get(&Value::from("error")),
            Some(&Value::from(
                "cel: the result does not match params.schema: (root): 'not a number' is not of type 'number'"
            ))
        );
    }

    /// A test-only [`electricity_tools::ToolPlugin`] whose own `value`
    /// grows by one `"x"` character each call (`core/tool.py`'s own
    /// test suite's `fs` counter fake, in-process): a provider whose
    /// result actually differs attempt to attempt, the way `meta.
    /// attempts` (#668) needs to prove more than one entry ever gets
    /// recorded. `exit_codes` lets a test drive a retry off `meta.
    /// exit_code` instead of the tally itself -- `ok` always stays
    /// `true` regardless, the same contract `shell`'s own `allow_nonzero`
    /// gives a nonzero exit in `core/tool.py`.
    struct CountingTool {
        calls: std::cell::Cell<u32>,
        exit_codes: Vec<i32>,
    }

    #[async_trait::async_trait(?Send)]
    impl electricity_tools::ToolPlugin for CountingTool {
        fn name(&self) -> &str {
            "counting"
        }

        async fn execute(
            &self,
            _params: Value,
            _call: &electricity_tools::ToolCall<'_>,
        ) -> Result<electricity_tools::ToolResult, electricity_tools::ToolError> {
            let call = self.calls.get() as usize;
            self.calls.set(self.calls.get() + 1);
            let mut result = electricity_tools::ToolResult::new(
                Value::from("x".repeat(call + 1)),
                Value::Dict(Dict::new()),
            );
            result.exit_code = self.exit_codes.get(call).copied();
            Ok(result)
        }

        fn check(&self) -> electricity_tools::CheckResult {
            electricity_tools::CheckResult {
                ok: true,
                missing: Vec::new(),
                message: None,
            }
        }
    }

    fn counting_registry(exit_codes: Vec<i32>) -> ToolRegistry {
        let mut registry = ToolRegistry::new();
        registry.register(Box::new(CountingTool {
            calls: std::cell::Cell::new(0),
            exit_codes,
        }));
        registry
    }

    async fn run_counting_tool(
        tool: &mut ToolOp,
        registry: &ToolRegistry,
        store: &crate::Store,
    ) -> Result<(), VmError> {
        tool.provider = "counting".to_string();
        let op = Op {
            kind: electricity_bytecode::NodeKind::Leaf(Box::new(
                electricity_bytecode::LeafKind::Tool(tool.clone()),
            )),
            ..tool_node(OnError::Fail)
        };
        let limiter = crate::Limiter::new();
        let runtime_config = Value::None;
        let run_ctx = default_run_ctx(registry, &limiter, &runtime_config);
        let token = CancellationToken::new();
        execute_tool(
            &op,
            tool,
            store,
            &store.root,
            &Value::None,
            &Frame::root(),
            &run_ctx,
            &crate::NullObserver,
            &token,
        )
        .await
    }

    fn fetch_meta(store: &crate::Store) -> Dict {
        let snapshot = store.snapshot(&store.root);
        let node = snapshot
            .as_dict()
            .unwrap()
            .get(&Value::from("fetch"))
            .unwrap()
            .as_dict()
            .unwrap()
            .clone();
        node.get(&Value::from("meta"))
            .unwrap()
            .as_dict()
            .unwrap()
            .clone()
    }

    #[tokio::test]
    async fn attempts_absent_when_only_one_attempt_ran() {
        let mut tool = tool_op(IndexMap::new());
        tool.retries = electricity_bytecode::RetryPolicy {
            max_attempts: 3,
            backoff_ms: 0,
        };
        tool.expect = Some(ExpectCondition::Cel {
            expr: "value == 'x'".to_string(),
        });
        let registry = counting_registry(vec![]);
        let store = crate::Store::new();
        run_counting_tool(&mut tool, &registry, &store)
            .await
            .unwrap();

        let meta = fetch_meta(&store);
        assert_eq!(meta.get(&Value::from("attempts")), None);
        assert_eq!(meta.get(&Value::from("retries_used")), None);
    }

    #[tokio::test]
    async fn attempts_tool_passes_on_third_attempt_expect_driven() {
        let mut tool = tool_op(IndexMap::new());
        tool.retries = electricity_bytecode::RetryPolicy {
            max_attempts: 3,
            backoff_ms: 0,
        };
        tool.expect = Some(ExpectCondition::Cel {
            expr: "value == 'xxx'".to_string(),
        });
        let registry = counting_registry(vec![]);
        let store = crate::Store::new();
        run_counting_tool(&mut tool, &registry, &store)
            .await
            .unwrap();

        let meta = fetch_meta(&store);
        assert_eq!(
            meta.get(&Value::from("retries_used")),
            Some(&Value::from(2i64))
        );
        let keys: Vec<&Value> = meta.keys().collect();
        assert_eq!(keys.last(), Some(&&Value::from("attempts")));

        let attempts = meta
            .get(&Value::from("attempts"))
            .unwrap()
            .as_list()
            .unwrap();
        assert_eq!(attempts.len(), 3);
        assert_eq!(
            attempts[0].as_dict().unwrap().get(&Value::from("value")),
            Some(&Value::from("x"))
        );
        assert_eq!(
            attempts[2].as_dict().unwrap().get(&Value::from("value")),
            Some(&Value::from("xxx"))
        );
        assert_eq!(
            attempts[2].as_dict().unwrap().get(&Value::from("error")),
            Some(&Value::None)
        );
    }

    #[tokio::test]
    async fn attempts_tool_passes_on_third_attempt_exit_code_driven() {
        let mut tool = tool_op(IndexMap::new());
        tool.retries = electricity_bytecode::RetryPolicy {
            max_attempts: 3,
            backoff_ms: 0,
        };
        tool.expect = Some(ExpectCondition::Cel {
            expr: "meta.exit_code == 0".to_string(),
        });
        let registry = counting_registry(vec![1, 1, 0]);
        let store = crate::Store::new();
        run_counting_tool(&mut tool, &registry, &store)
            .await
            .unwrap();

        let meta = fetch_meta(&store);
        assert_eq!(
            meta.get(&Value::from("retries_used")),
            Some(&Value::from(2i64))
        );
        let attempts = meta
            .get(&Value::from("attempts"))
            .unwrap()
            .as_list()
            .unwrap();
        assert_eq!(attempts.len(), 3);
        let exit_codes: Vec<&Value> = attempts
            .iter()
            .map(|a| a.as_dict().unwrap().get(&Value::from("exit_code")).unwrap())
            .collect();
        assert_eq!(
            exit_codes,
            vec![&Value::from(1i64), &Value::from(1i64), &Value::from(0i64)]
        );
    }

    #[tokio::test]
    async fn attempts_entry_key_order() {
        let mut tool = tool_op(IndexMap::new());
        tool.retries = electricity_bytecode::RetryPolicy {
            max_attempts: 3,
            backoff_ms: 0,
        };
        tool.expect = Some(ExpectCondition::Cel {
            expr: "value == 'xx'".to_string(),
        });
        let registry = counting_registry(vec![]);
        let store = crate::Store::new();
        run_counting_tool(&mut tool, &registry, &store)
            .await
            .unwrap();

        let meta = fetch_meta(&store);
        let attempts = meta
            .get(&Value::from("attempts"))
            .unwrap()
            .as_list()
            .unwrap();
        for entry in attempts {
            let keys: Vec<&Value> = entry.as_dict().unwrap().keys().collect();
            assert_eq!(
                keys,
                vec![
                    &Value::from("created_at"),
                    &Value::from("completed_at"),
                    &Value::from("value"),
                    &Value::from("error"),
                    &Value::from("expect"),
                    &Value::from("exit_code"),
                ]
            );
        }
    }

    #[tokio::test]
    async fn attempts_on_error_continue_keeps_every_attempt() {
        let mut tool = tool_op(IndexMap::new());
        tool.retries = electricity_bytecode::RetryPolicy {
            max_attempts: 2,
            backoff_ms: 0,
        };
        // Never satisfiable -- both attempts fail the same way.
        tool.expect = Some(ExpectCondition::Cel {
            expr: "value == 'never matches'".to_string(),
        });
        tool.provider = "counting".to_string();
        let op = Op {
            kind: electricity_bytecode::NodeKind::Leaf(Box::new(
                electricity_bytecode::LeafKind::Tool(tool.clone()),
            )),
            ..tool_node(OnError::Continue)
        };
        let registry = counting_registry(vec![]);
        let store = crate::Store::new();
        let limiter = crate::Limiter::new();
        let runtime_config = Value::None;
        let run_ctx = default_run_ctx(&registry, &limiter, &runtime_config);
        let token = CancellationToken::new();
        execute_tool(
            &op,
            &tool,
            &store,
            &store.root,
            &Value::None,
            &Frame::root(),
            &run_ctx,
            &crate::NullObserver,
            &token,
        )
        .await
        .unwrap();

        let meta = fetch_meta(&store);
        let attempts = meta
            .get(&Value::from("attempts"))
            .unwrap()
            .as_list()
            .unwrap();
        assert_eq!(attempts.len(), 2);
        assert!(
            attempts
                .iter()
                .all(|a| { a.as_dict().unwrap().get(&Value::from("error")) != Some(&Value::None) })
        );
        assert_eq!(
            meta.get(&Value::from("retries_used")),
            Some(&Value::from(1i64))
        );
    }

    #[tokio::test]
    async fn attempts_is_reset_on_a_reused_node() {
        let mut tool = tool_op(IndexMap::new());
        tool.retries = electricity_bytecode::RetryPolicy {
            max_attempts: 3,
            backoff_ms: 0,
        };
        let registry = counting_registry(vec![]);
        let store = crate::Store::new();

        // A previous pass left a stale meta.attempts/retries_used on this
        // same node -- an unnamed loop's own next pass reuses it exactly
        // this way.
        let effect_node = store
            .ensure_dict(&store.root, Value::from("fetch"))
            .unwrap();
        let meta_node = store
            .ensure_dict(&effect_node, Value::from("meta"))
            .unwrap();
        set_leaf(&store, &meta_node, "retries_used", Value::from(2i64));
        let mut stale_entry = Dict::new();
        stale_entry.insert(Value::from("created_at"), Value::from("T"));
        stale_entry.insert(Value::from("completed_at"), Value::from("T"));
        stale_entry.insert(Value::from("value"), Value::None);
        stale_entry.insert(Value::from("error"), Value::from("boom"));
        stale_entry.insert(Value::from("expect"), Value::None);
        stale_entry.insert(Value::from("exit_code"), Value::None);
        write_attempts(&store, &meta_node, &[Value::Dict(stale_entry)]);

        run_counting_tool(&mut tool, &registry, &store)
            .await
            .unwrap();

        let meta = fetch_meta(&store);
        assert_eq!(meta.get(&Value::from("attempts")), None);
        assert_eq!(meta.get(&Value::from("retries_used")), None);
    }
}
