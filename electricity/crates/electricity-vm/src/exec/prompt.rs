//! `prompt` effect execution (`core/prompt.py::PromptRuntime.execute`) --
//! issue #498 (M1-G). Covers rendering (through [`crate::compose::
//! render_with_composition`], no-escape), the pre-dispatch `meta`
//! block, the `provider:`/default/`provider_fallbacks` attempt chain,
//! per-attempt adapter resolution/build, generation options and
//! assets, decoding (including JSON-schema validation), the retry
//! loop, `on_error`, and the run's token/cost totals. Model-mode
//! `if`/`while`/`expect` (G2), complexity scoring/routing (K2) and
//! decomposition (L2) are out of scope -- the one call-site placeholder
//! for each is marked below.

pub(crate) mod answers;
mod decode;
mod live;
mod options;

use std::rc::Rc;

use crate::adapter::{GenerateProgress, SetTimeout};
use crate::exec::{CtxChain, CtxSource, live_scope};
use crate::observer::{InstanceId, ProgressData};
use crate::{CancellationToken, Frame, NodeRef, RunContext, RunObserver, Store, VmError};
use electricity_bytecode::effects::{PromptContent, PromptOp, PromptType, Role};
use electricity_bytecode::{EffectPath, OnError, Op, ParamNode};
use electricity_config::default_models;
use electricity_value::{Dict, Value};

fn key(name: &str) -> Value {
    Value::Str(name.to_string())
}

fn set_leaf(store: &Store, node: &NodeRef, name: &str, value: Value) {
    store.set_leaf(node, key(name), value);
}

fn pop_leaf(node: &NodeRef, name: &str) {
    node.borrow_mut().shift_remove(&key(name));
}

/// Drops the four cache-count keys their shared seed (below) sets to
/// `Value::None` placeholders, on an exit path that never finishes a
/// dispatch attempt at all -- these are absent when not reported,
/// unlike `tokens_sent`/`tokens_received`, which stay null.
fn clear_unreported_cache_fields(meta_node: &NodeRef) {
    for name in [
        "tokens_cached_in",
        "tokens_cache_write",
        "tokens_cached_in_total",
        "tokens_cache_write_total",
    ] {
        let still_unset = matches!(
            meta_node.borrow().get(&key(name)),
            None | Some(crate::store::Slot::Value(Value::None))
        );
        if still_unset {
            pop_leaf(meta_node, name);
        }
    }
}

fn now_iso() -> Value {
    use chrono::SecondsFormat;
    Value::Str(chrono::Utc::now().to_rfc3339_opts(SecondsFormat::Micros, false))
}

/// `cli.redaction.redact(str(e))`, applied to a plain message string --
/// every caller here already has a bare `String`, never a `Value`.
fn redact_str(message: &str) -> String {
    let mut redacted = electricity_redaction::redact(Value::Str(message.to_string()));
    // `Value` has a hand-written `Drop` impl, so a plain `match
    // redacted { Value::Str(s) => s, ... }` (moving `s` out by value) is
    // `E0509` -- matching through `&mut` and swapping the field out
    // with `std::mem::take` instead (`exec::mod`'s own `live_ctx`
    // comment, same root cause) sidesteps that.
    if let Value::Str(s) = &mut redacted {
        std::mem::take(s)
    } else {
        redacted.py_str()
    }
}

/// `meta.warnings` (a plain list, or absent) -- read out by value
/// (never cloned) through the same `&mut`/`mem::take` pattern
/// [`redact_str`] uses, for the same reason.
fn warnings_list(store: &Store, node: &NodeRef) -> Vec<Value> {
    match store.peek(node, &key("warnings")) {
        Some(crate::Slot::Value(mut value)) => {
            if let Value::List(items) = &mut value {
                std::mem::take(items)
            } else {
                Vec::new()
            }
        }
        _ => Vec::new(),
    }
}

/// *of_the_reply* is the run's config for a warning that can quote what the
/// model's server sent ([`super::error_for_document`]).
fn push_warning(
    store: &Store,
    meta_node: &NodeRef,
    name: &str,
    mut warning: String,
    of_the_reply: Option<&Value>,
) {
    // `logger.warning("prompt %r: %s", name, w)` -- Python's `%r` is
    // `repr(name)`, never Rust's own `{:?}` (double-quoted) Debug form.
    // `log::warn!` carries this, the same as every other
    // `_add_warnings` line -- there is no second, `RunObserver::warning`
    // channel for it (PR #502: once that hook is
    // wired to stderr, a second call here would print every prompt
    // warning twice).
    let name_repr = Value::Str(name.to_string()).py_repr();
    log::warn!("prompt {name_repr}: {warning}");
    if let Some(runtime_config) = of_the_reply {
        warning = super::error_for_document(runtime_config, warning);
    }
    let mut current = warnings_list(store, meta_node);
    current.push(Value::Str(warning));
    set_leaf(store, meta_node, "warnings", Value::List(current));
}

pub(crate) fn role_str(role: Role) -> &'static str {
    match role {
        Role::System => "system",
        Role::User => "user",
        Role::Assistant => "assistant",
        Role::Tool => "tool",
    }
}

pub(crate) fn prompt_type_str(prompt_type: PromptType) -> &'static str {
    match prompt_type {
        PromptType::Text => "text",
        PromptType::Json => "json",
        PromptType::Boolean => "boolean",
        PromptType::Tool => "tool",
        PromptType::Number => "number",
        PromptType::Array => "array",
        PromptType::Object => "object",
    }
}

/// A prompt's own `inputs:`/`params:` -- always a literal dict or
/// absent (`effects::PromptOp::inputs`/`model_params`'s own doc
/// comment: the compiler only ever emits `ParamNode::Literal` for
/// either, never a `{from:}`/Mustache leaf).
pub(crate) fn raw_dict(node: &Option<ParamNode>) -> Option<&Dict> {
    match node {
        Some(ParamNode::Literal(Value::Dict(dict))) => Some(dict),
        _ => None,
    }
}

/// `self.defn.schema` read as Python reads it: `{}` is falsy, so an
/// empty schema means no schema at all, not "validate against
/// nothing" (`prompt.py:1199-1203`, `:1357`). The compiler only
/// rejects a missing schema (`core/compiler.py:1536-1537`), never an
/// empty one, so `PromptOp::schema` can legitimately hold `Some({})`.
fn truthy_schema(schema: &Option<Value>) -> Option<&Value> {
    match schema {
        Some(value @ Value::Dict(dict)) if !dict.is_empty() => Some(value),
        _ => None,
    }
}

/// `_cap_reply_text`: 2000 *code points*, not bytes.
fn cap_reply_text(text: &str) -> String {
    const CAP: usize = 2000;
    let char_count = text.chars().count();
    if char_count <= CAP {
        return text.to_string();
    }
    let truncated: String = text.chars().take(CAP).collect();
    format!("{truncated}... [truncated, {char_count} chars total]")
}

/// `_Attempt`: one entry of a prompt's chain of adapters to try.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Attempt {
    adapter: String,
    /// The model that runs, empty when the adapter picks one itself.
    model: String,
    /// Whether nobody chose `model`: it is the adapter's built-in default.
    model_is_built_in: bool,
}

/// `_parse_provider_token`: `adapter` or `adapter:model` as `(adapter,
/// model)`, the model empty when the token names none; an empty token is the
/// run's adapter.
fn parse_provider_token<'a>(token: &'a str, run_adapter: &'a str) -> (&'a str, &'a str) {
    let parsed = electricity_value::pycompat::py_strip(token);
    if parsed.is_empty() {
        return (run_adapter, "");
    }
    let (adapter, model) = parsed.split_once(':').unwrap_or((parsed, ""));
    (
        electricity_value::pycompat::py_strip(adapter),
        electricity_value::pycompat::py_strip(model),
    )
}

/// `_build_attempts`: the adapters to try, in order, each with its model. One
/// that names no model gets *default_model*; when nobody chose that one,
/// *unchosen* is the global default, and each gets its adapter's own.
fn build_attempts(
    prompt: &PromptOp,
    default_model: &str,
    unchosen: Option<&str>,
    run_adapter: &str,
    run_model: &str,
    runtime_config: &Value,
) -> Vec<Attempt> {
    let attempt = |token: &str| {
        let (adapter, model) = parse_provider_token(token, run_adapter);
        let (model, model_is_built_in) = match unchosen {
            _ if !model.is_empty() => (model.to_string(), false),
            None => (default_model.to_string(), false),
            Some(_) if adapter == run_adapter => (
                run_model.to_string(),
                default_models::model_argument(adapter, run_model, runtime_config) != run_model,
            ),
            Some(global_default) => {
                let choice =
                    default_models::unchosen_model(adapter, Some(runtime_config), global_default);
                (choice.model, choice.built_in)
            }
        };
        Attempt {
            adapter: adapter.to_string(),
            model,
            model_is_built_in,
        }
    };
    let mut attempts: Vec<Attempt> = prompt
        .provider
        .iter()
        .map(String::as_str)
        .chain([run_adapter])
        .chain(prompt.provider_fallbacks.iter().map(String::as_str))
        .map(attempt)
        .collect();
    let mut seen = std::collections::HashSet::new();
    attempts.retain(|attempt| seen.insert((attempt.adapter.clone(), attempt.model.clone())));
    attempts
}

/// Issue #498: *name* (already resolved through its alias
/// target, if any -- #656) is Circuitry-known (`electricity_vm::
/// adapter_names::ADAPTER_NAMES`) but this build has no builder for it
/// at all -- never an ordinary "unknown adapter" failure, a fatal
/// refusal instead.
pub(super) fn is_unbuildable(name: &str, run_ctx: &RunContext<'_>) -> bool {
    crate::adapter_names::ADAPTER_NAMES.contains(&name)
        && !run_ctx
            .adapters
            .supported_names()
            .contains(&name.to_string())
}

/// `allowlist_gate.py::allowed_adapters` -- the run's `enabled_adapters`,
/// or `None` (default-open) when `_allowlists.adapters` isn't a list.
pub(super) fn allowed_adapters(runtime_config: &Value) -> Option<Vec<String>> {
    let entry = runtime_config
        .as_dict()?
        .get(&key("_allowlists"))?
        .as_dict()?
        .get(&key("adapters"))?;
    match entry {
        Value::List(items) => Some(
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect(),
        ),
        _ => None,
    }
}

/// What an error calls the time limit of a prompt.
const PROMPT_TIMEOUT_SETTING: &str = "the prompt's `timeout_ms`";

/// `_attempt_timeout_seconds`. *timeout_ms* is the effect's own
/// `timeout_ms` already resolved for this attempt (issue #564). `None` when
/// nobody set a limit.
fn attempt_timeout(
    adapter_name: &str,
    timeout_ms: Option<i64>,
    run_ctx: &RunContext<'_>,
) -> Option<SetTimeout> {
    let adapter_budget =
        electricity_config::configured_timeout_seconds(adapter_name, Some(run_ctx.runtime_config))
            .or_else(|| run_ctx.adapter_timeout.clone());
    // `if timeout_ms:` -- a negative value is still truthy (issue #536):
    // `crate::exec::effect_timeout_seconds` ports cof's own `max(1,
    // ceil(ms / 1000))` rule for it, same as `tool::resolve_timeout_
    // seconds`.
    let effect_budget = match timeout_ms {
        Some(ms) if ms != 0 => SetTimeout {
            seconds: crate::exec::effect_timeout_seconds(ms),
            setting: Some(PROMPT_TIMEOUT_SETTING.to_string()),
        },
        _ => return adapter_budget,
    };
    match adapter_budget {
        Some(adapter_budget) if adapter_budget.seconds < effect_budget.seconds => {
            Some(adapter_budget)
        }
        _ => Some(effect_budget),
    }
}

enum AttemptAdapter {
    Default(Rc<dyn crate::adapter::Adapter>),
    Built(Box<dyn crate::adapter::Adapter>),
}

impl AttemptAdapter {
    fn as_ref(&self) -> &dyn crate::adapter::Adapter {
        match self {
            AttemptAdapter::Default(rc) => rc.as_ref(),
            AttemptAdapter::Built(boxed) => boxed.as_ref(),
        }
    }
}

struct AttemptEntry {
    adapter: String,
    model: String,
    status: &'static str,
    error: Option<String>,
    tokens_sent: Option<i64>,
    tokens_received: Option<i64>,
    /// #627: included in the entry only when not `None` -- unlike
    /// `tokens_sent`/`tokens_received`, which are always present.
    tokens_cached_in: Option<i64>,
    tokens_cache_write: Option<i64>,
    /// Issue #660: set on the generate-error and build-error branches,
    /// never on the decode/schema-failure branch, after
    /// `tokens_received`, before `raw_reply` -- an entry never has
    /// both these and `raw_reply`.
    error_code: Option<String>,
    http_status: Option<u16>,
    raw_reply: Option<String>,
}

impl AttemptEntry {
    fn into_value(self) -> Value {
        let mut dict = Dict::new();
        dict.insert(key("adapter"), Value::Str(self.adapter));
        dict.insert(key("model"), Value::Str(self.model));
        dict.insert(key("status"), Value::Str(self.status.to_string()));
        dict.insert(
            key("error"),
            self.error.map(Value::Str).unwrap_or(Value::None),
        );
        dict.insert(
            key("tokens_sent"),
            self.tokens_sent.map(Value::from).unwrap_or(Value::None),
        );
        dict.insert(
            key("tokens_received"),
            self.tokens_received.map(Value::from).unwrap_or(Value::None),
        );
        if let Some(tokens_cached_in) = self.tokens_cached_in {
            dict.insert(key("tokens_cached_in"), Value::from(tokens_cached_in));
        }
        if let Some(tokens_cache_write) = self.tokens_cache_write {
            dict.insert(key("tokens_cache_write"), Value::from(tokens_cache_write));
        }
        if let Some(error_code) = self.error_code {
            dict.insert(key("error_code"), Value::Str(error_code));
        }
        if let Some(http_status) = self.http_status {
            dict.insert(key("http_status"), Value::from(i64::from(http_status)));
        }
        if let Some(raw_reply) = self.raw_reply {
            dict.insert(key("raw_reply"), Value::Str(raw_reply));
        }
        Value::Dict(dict)
    }
}

/// The one failure a pass's own fallback chain ended on -- enough to
/// decide whether this pass retries, and what the final error looks
/// like if it doesn't.
struct LastFailure {
    retry: crate::retry::RetryInfo,
    /// `Some` only for a decode/schema failure (`decode_failed`/
    /// `schema_invalid`) -- the bare `(class, message)` `_retry_info_for`'s
    /// own exhaustion path re-raises as-is, rather than wrapping in
    /// `"All adapter attempts failed: ..."`.
    bare: Option<(electricity_tools::PyExc, String)>,
    /// `ErrorCause::SchemaRejected` (issue #522, §3) for a bare
    /// `SchemaValidationError` re-raise whose reply text is non-empty;
    /// `ErrorCause::None` for every other failure (an
    /// `AnswerParseError`, a malformed schema, an adapter failure, a
    /// timeout, or an empty reply never carry one).
    cause: electricity_tools::ErrorCause,
}

enum PassOutcome {
    Success {
        value: Value,
        tokens_sent: Option<i64>,
        tokens_received: Option<i64>,
        tokens_cached_in: Option<i64>,
        tokens_cache_write: Option<i64>,
        cost_usd: Option<f64>,
        citations: Option<Vec<Value>>,
        attempts_meta: Vec<Value>,
        winner_adapter: String,
        winner_model: String,
    },
    Failed {
        attempts_meta: Vec<Value>,
        failure: LastFailure,
    },
}

/// A failure this pass's own chain never gets to classify at all --
/// propagates past the whole retry loop (issue #498).
enum HardStop {
    /// `AllowlistError` -- a denied `provider:`/fallback; still recorded
    /// like an ordinary failure by the *caller* (the previous pass's
    /// own `attempts_meta`, per the explanation below), just never retried.
    Allowlist(String),
    /// A `prompt` inside a `use` child named an adapter this
    /// build has no builder for at all -- fatal, never recorded as an
    /// attempt, never absorbed by `on_error`.
    Refused(VmError),
}

/// `_decode_and_validate`. `Ok` the decoded value; `Err` the message,
/// `_decode_failure_status`'s own status string, and the Python
/// exception class the failure text would carry.
fn decode_and_validate(
    prompt: &PromptOp,
    meta_node: &NodeRef,
    store: &Store,
    text: &str,
) -> Result<Value, (String, &'static str, electricity_tools::PyExc)> {
    if matches!(prompt.prompt_type, PromptType::Boolean | PromptType::Number) {
        set_leaf(store, meta_node, "answer", Value::Str(text.to_string()));
    }
    let decoded = decode::decode_output(prompt.prompt_type, text).map_err(|message| {
        (
            message,
            "decode_failed",
            electricity_tools::PyExc::AnswerParseError,
        )
    })?;
    if let Some(schema) = truthy_schema(&prompt.schema) {
        if matches!(
            prompt.prompt_type,
            PromptType::Json | PromptType::Object | PromptType::Array
        ) {
            validate_schema(schema, &decoded)?;
        }
    }
    Ok(decoded)
}

fn validate_schema(
    schema: &Value,
    decoded: &Value,
) -> Result<(), (String, &'static str, electricity_tools::PyExc)> {
    if matches!(decoded, Value::None) {
        return Err((
            "JSON schema validation failed: model returned None (JSON could not be parsed). \
             Check the model's response format."
                .to_string(),
            "schema_invalid",
            electricity_tools::PyExc::SchemaValidationError,
        ));
    }
    match electricity_schema::validate_prompt_schema(schema, decoded) {
        electricity_schema::PromptSchemaCheck::Valid => Ok(()),
        electricity_schema::PromptSchemaCheck::Invalid(message) => Err((
            format!("Schema validation failed: {message}"),
            "schema_invalid",
            electricity_tools::PyExc::SchemaValidationError,
        )),
        // A malformed schema itself (`jsonschema.SchemaError`) is
        // never `_decode_failure_status`'s `schema_invalid` -- its
        // default `"failed"`, and never forced-retryable either
        // (issue #498).
        electricity_schema::PromptSchemaCheck::SchemaError(message) => {
            Err((message, "failed", electricity_tools::PyExc::RuntimeError))
        }
    }
}

/// `_record_reply`: `finish_reason`/warnings, replacing (not
/// accumulating onto) whatever an earlier attempt/pass left.
fn record_reply(
    store: &Store,
    meta_node: &NodeRef,
    name: &str,
    result: &crate::adapter::GenerateResult,
    option_warnings: &[String],
    runtime_config: &Value,
) {
    pop_leaf(meta_node, "finish_reason");
    let mut warnings: Vec<String> = result.warnings.clone();
    if let Some(finish_reason) = &result.finish_reason {
        set_leaf(
            store,
            meta_node,
            "finish_reason",
            Value::Str(finish_reason.clone()),
        );
        match finish_reason.as_str() {
            // Many servers send it for a full context window, too.
            "length" => warnings.push(format!(
                "the reply was cut off by the length limit (finish_reason: {finish_reason}); \
                 raise params.max_tokens, or, if the model's context window is full, shorten \
                 the prompt or use a model with a larger context"
            )),
            "max_tokens" | "max_output_tokens" => warnings.push(format!(
                "the reply was cut off by the length limit (finish_reason: {finish_reason}); \
                 raise params.max_tokens"
            )),
            // `adapters/base.py::CONTEXT_WINDOW_FINISH_REASONS` (issue #1165).
            "model_context_window_exceeded" | "model_length" => warnings.push(format!(
                "the reply was cut off because the model's context window is full \
                 (finish_reason: {finish_reason}); shorten the prompt or use a model with a \
                 larger context, a higher params.max_tokens doesn't help"
            )),
            _ => {}
        }
    }
    if !option_warnings.is_empty() {
        set_leaf(
            store,
            meta_node,
            "warnings",
            Value::List(option_warnings.iter().cloned().map(Value::Str).collect()),
        );
    } else {
        pop_leaf(meta_node, "warnings");
    }
    for warning in warnings {
        push_warning(store, meta_node, name, warning, Some(runtime_config));
    }
}

#[allow(clippy::too_many_arguments)]
async fn generate_with_fallbacks(
    name: &str,
    op_path: &EffectPath,
    prompt: &PromptOp,
    attempts: &[Attempt],
    prompt_sent: &str,
    built: &options::BuiltOptions,
    messages: &[crate::adapter::ChatMessage],
    images: &[crate::adapter::ImageInput],
    json_schema: Option<&Value>,
    meta_node: &NodeRef,
    store: &Store,
    option_warnings: &[String],
    timeout_ms: Option<i64>,
    run_ctx: &RunContext<'_>,
    call_path: &EffectPath,
    token: &CancellationToken,
    observer: &dyn RunObserver,
    instance: InstanceId,
    live_attempt: &mut u32,
) -> Result<PassOutcome, HardStop> {
    let mut attempts_meta: Vec<Value> = Vec::new();
    let mut last_failure: Option<LastFailure> = None;

    for attempt in attempts {
        let Attempt {
            adapter: adapter_name,
            model: model_name,
            ..
        } = attempt;
        // `run_tracked`'s own `RunCancelledBySignal` (a `BaseException`)
        // fires at once and is never recorded as an attempt nor
        // absorbed by `on_error` -- the same contract `exec/tool.rs`'s
        // own cancellation check already has (follow-up).
        // Checked before *every* fallback attempt, not
        // just the first, so a token cancelled between two attempts
        // (e.g. while an earlier one was still building/dispatching)
        // stops the chain before the next one ever dispatches.
        if token.is_set() {
            return Err(HardStop::Refused(VmError::Cancelled));
        }
        // Resolved alias -> target before the check (#656): a used
        // alias of `litellm` gets the same refusal a direct `provider:
        // litellm` gets, naming `litellm`, not the alias.
        let normalized_name = electricity_value::pycompat::py_strip(adapter_name).to_lowercase();
        let resolved_name = crate::adapter::alias_target(&normalized_name, run_ctx.runtime_config)
            .unwrap_or(normalized_name);
        if is_unbuildable(&resolved_name, run_ctx) {
            return Err(HardStop::Refused(VmError::Refused {
                refusal: electricity_bytecode::Refusal {
                    path: op_path.clone(),
                    reason: electricity_bytecode::RefusalReason::UnsupportedAdapter(resolved_name),
                },
                child_label: None,
            }));
        }

        let is_default = adapter_name == run_ctx.default_adapter.name();
        let adapter_holder = if is_default {
            AttemptAdapter::Default(Rc::clone(&run_ctx.default_adapter))
        } else {
            if let Err(denial) = electricity_config::require_adapter(
                adapter_name,
                allowed_adapters(run_ctx.runtime_config).as_deref(),
            ) {
                return Err(HardStop::Allowlist(denial));
            }
            match run_ctx.adapters.build(adapter_name, run_ctx.runtime_config) {
                Ok(adapter) => AttemptAdapter::Built(adapter),
                Err(err) => {
                    attempts_meta.push(
                        AttemptEntry {
                            adapter: adapter_name.clone(),
                            model: model_name.clone(),
                            status: "failed",
                            error: Some(redact_str(&err.message)),
                            tokens_sent: None,
                            tokens_received: None,
                            tokens_cached_in: None,
                            tokens_cache_write: None,
                            error_code: err.retry.error_code.as_deref().map(redact_str),
                            http_status: err.retry.status,
                            raw_reply: None,
                        }
                        .into_value(),
                    );
                    last_failure = Some(LastFailure {
                        retry: err.retry,
                        bare: None,
                        cause: electricity_tools::ErrorCause::None,
                    });
                    *live_attempt += 1;
                    continue;
                }
            }
        };

        let timeout = attempt_timeout(adapter_name, timeout_ms, run_ctx);
        let generate_options = crate::adapter::GenerateOptions {
            temperature: built.temperature,
            max_tokens: built.max_tokens,
            stop: built.stop.clone(),
            params: built.params.clone(),
            deterministic: prompt.deterministic,
            temperature_is_from_deterministic: built.temperature_is_from_deterministic,
            messages: messages.to_vec(),
            images: images.to_vec(),
            json_schema: json_schema.cloned(),
        };

        // `core/prompt.py::PromptRuntime._live_attempt` (#674/#676),
        // ported: `meta.live` is written for *every* attempt (streaming
        // or not) right before dispatch, updated from a streaming
        // adapter's own progress callback, and always removed once
        // this attempt's own `generate()` call resolves -- success,
        // failure or cancellation alike. No lock/background publisher
        // thread is needed the way Python's own port has one: this
        // executor is single-threaded, so `on_progress` runs
        // synchronously on the same stack as the `.await` below, and
        // `Cell`/`RefCell` give it the one mutation point it needs.
        let streaming = adapter_holder.as_ref().streams();
        // `getattr(adapter, "distinguishes_thinking", False) is True` in
        // Python (issue #856) -- only `pi`/`claude_code` ever set this.
        let distinguishes_phases = adapter_holder.as_ref().distinguishes_thinking();
        let attempt_number = *live_attempt;
        let tokens_sent_estimate = live::estimate_tokens(prompt_sent);
        let live_state = std::cell::RefCell::new(live::LiveAttemptState::new(
            adapter_holder.as_ref().call_limit(timeout.as_ref()),
        ));
        // Tokio's own clock (never `std::time::Instant`): a test that
        // pauses time (`#[tokio::test(start_paused = true)]`) only fakes
        // this one, and the wait below (`tokio::time::sleep_until`) has
        // to read a deadline on the same clock it sleeps against.
        let next_meta_due = std::cell::Cell::new(None::<tokio::time::Instant>);
        let last_progress_fired_at = std::cell::Cell::new(None::<std::time::Instant>);
        // Set whenever `on_progress` updates `live_state` inside the 1 s
        // throttle window below -- the trailing-publish wait arm around
        // the `generate` call flushes it on its own once that window
        // ends, even if no further delta ever arrives (`agent_live.py`'s
        // own `LivePublisher._loop`, ported: an update inside the window
        // still goes out when the window ends).
        let pending_meta = std::cell::Cell::new(false);
        // `on_progress` notifies this whenever an update becomes pending
        // inside the throttle window, so the wait loop below recomputes
        // its own deadline from the fresh `next_meta_due` right away
        // instead of sleeping out a delay it computed before the update
        // was ever pending (issue #887).
        let wake_notify = tokio::sync::Notify::new();
        set_leaf(
            store,
            meta_node,
            "live",
            live_state.borrow().snapshot(
                attempt_number,
                adapter_name,
                model_name,
                streaming,
                tokens_sent_estimate,
                distinguishes_phases,
            ),
        );
        observer.write_passing();

        struct ClearLiveOnDrop<'a> {
            meta_node: &'a NodeRef,
            observer: &'a dyn RunObserver,
            store: &'a Store,
            pending_meta: &'a std::cell::Cell<bool>,
            live_state: &'a std::cell::RefCell<live::LiveAttemptState>,
            attempt_number: u32,
            adapter_name: &'a str,
            model_name: &'a str,
            streaming: bool,
            tokens_sent_estimate: i64,
            distinguishes_phases: bool,
        }
        impl Drop for ClearLiveOnDrop<'_> {
            fn drop(&mut self) {
                // `core/prompt.py`'s own `_live_attempt` `finally:` --
                // `LivePublisher.close()` publishes a still-pending
                // snapshot before the caller unsets `meta.live`, on
                // every exit (success, failure or cancellation alike).
                if self.pending_meta.get() {
                    let snapshot = self.live_state.borrow().snapshot(
                        self.attempt_number,
                        self.adapter_name,
                        self.model_name,
                        self.streaming,
                        self.tokens_sent_estimate,
                        self.distinguishes_phases,
                    );
                    set_leaf(self.store, self.meta_node, "live", snapshot);
                    self.observer.write_passing();
                }
                pop_leaf(self.meta_node, "live");
                self.observer.write_passing();
            }
        }
        let _clear_live = ClearLiveOnDrop {
            meta_node,
            observer,
            store,
            pending_meta: &pending_meta,
            live_state: &live_state,
            attempt_number,
            adapter_name,
            model_name,
            streaming,
            tokens_sent_estimate,
            distinguishes_phases,
        };

        let on_progress = |progress: GenerateProgress| {
            live_state.borrow_mut().apply(&progress);
            let now = std::time::Instant::now();
            let tokio_now = tokio::time::Instant::now();
            let meta_due = match next_meta_due.get() {
                Some(due) => tokio_now >= due,
                None => true,
            };
            if meta_due {
                let snapshot = live_state.borrow().snapshot(
                    attempt_number,
                    adapter_name,
                    model_name,
                    streaming,
                    tokens_sent_estimate,
                    distinguishes_phases,
                );
                set_leaf(store, meta_node, "live", snapshot);
                observer.write_passing();
                next_meta_due.set(Some(tokio_now + std::time::Duration::from_secs(1)));
                pending_meta.set(false);
            } else {
                // The due time cannot move while an update is pending:
                // wake the wait only when one becomes pending.
                if !pending_meta.replace(true) {
                    wake_notify.notify_one();
                }
            }
            if progress.delta_chars == 0 {
                return;
            }
            let progress_due = match last_progress_fired_at.get() {
                Some(fired_at) => now.duration_since(fired_at) >= std::time::Duration::from_secs(1),
                None => true,
            };
            if !progress_due {
                return;
            }
            last_progress_fired_at.set(Some(now));
            let state = live_state.borrow();
            let data = ProgressData {
                tokens_received_estimate: state.tokens_received_estimate(),
                chars_received: state.chars_received(),
                tokens_sent: state.tokens_sent(),
                tokens_sent_estimate,
            };
            observer.progress(call_path, instance, attempt_number, &data);
        };
        let call = crate::adapter::CallContext {
            path: call_path,
            timeout,
            token,
            on_progress: streaming.then_some(&on_progress as &dyn Fn(GenerateProgress)),
        };

        // The backoff sleep and the limiter acquire already race
        // `token.cancelled()` (this function's own caller); the
        // dispatch itself didn't -- a real HTTP adapter would
        // otherwise wait out Ctrl-C/SIGTERM for the whole call, up to
        // its own timeout, and then record it as a failed attempt
        // (follow-up). Dropping the
        // `generate` future (what `select!` does to the losing branch)
        // is what actually aborts an in-flight HTTP connection.
        //
        // Two more arms publish a `meta.live` update that landed inside
        // `on_progress`'s own 1 s throttle window when that window ends,
        // even if no further delta ever arrives: `wake_notify` re-enters
        // the loop when an update becomes pending (`pending_meta`, set by
        // `on_progress` above), and the timer then sleeps until that
        // update is due.
        let mut generate_fut = std::pin::pin!(adapter_holder.as_ref().generate(
            // Empty, the adapter fills in the same name and knows that nobody
            // asked for it (`default_models::model_argument`).
            if attempt.model_is_built_in {
                ""
            } else {
                model_name
            },
            prompt_sent,
            &generate_options,
            &call,
        ));
        let generate_outcome = loop {
            // When nothing is pending, this just idles far out (replaced
            // the moment something becomes pending, below, or whenever
            // `generate_fut`/`token` resolve first) -- never a fixed
            // tick: `wake_notify` below wakes this loop the instant an
            // update becomes pending, so it recomputes this deadline
            // immediately rather than sleeping out whatever it started
            // with (issue #887).
            let wake_until = match next_meta_due.get() {
                Some(due) if pending_meta.get() => due,
                _ => tokio::time::Instant::now() + std::time::Duration::from_secs(3600),
            };
            tokio::select! {
                biased;
                () = token.cancelled() => return Err(HardStop::Refused(VmError::Cancelled)),
                result = &mut generate_fut => break result,
                () = wake_notify.notified() => {}
                () = tokio::time::sleep_until(wake_until) => {
                    if pending_meta.get() {
                        pending_meta.set(false);
                        let snapshot = live_state.borrow().snapshot(
                            attempt_number,
                            adapter_name,
                            model_name,
                            streaming,
                            tokens_sent_estimate,
                            distinguishes_phases,
                        );
                        set_leaf(store, meta_node, "live", snapshot);
                        observer.write_passing();
                        next_meta_due.set(Some(
                            tokio::time::Instant::now() + std::time::Duration::from_secs(1),
                        ));
                    }
                }
            }
        };
        drop(_clear_live);
        *live_attempt += 1;
        match generate_outcome {
            Err(mut err) => {
                err.message = super::error_for_document(run_ctx.runtime_config, err.message);
                attempts_meta.push(
                    AttemptEntry {
                        adapter: adapter_name.clone(),
                        model: model_name.clone(),
                        status: "failed",
                        error: Some(redact_str(&err.message)),
                        tokens_sent: None,
                        tokens_received: None,
                        tokens_cached_in: None,
                        tokens_cache_write: None,
                        error_code: err.retry.error_code.as_deref().map(redact_str),
                        http_status: err.retry.status,
                        raw_reply: None,
                    }
                    .into_value(),
                );
                last_failure = Some(LastFailure {
                    retry: err.retry,
                    bare: None,
                    cause: electricity_tools::ErrorCause::None,
                });
            }
            Ok(result) => {
                let config = run_ctx.runtime_config;
                record_reply(store, meta_node, name, &result, option_warnings, config);
                match decode_and_validate(prompt, meta_node, store, &result.text) {
                    Ok(decoded_value) => {
                        attempts_meta.push(
                            AttemptEntry {
                                adapter: adapter_name.clone(),
                                model: model_name.clone(),
                                status: "succeeded",
                                error: None,
                                tokens_sent: result.tokens_sent,
                                tokens_received: result.tokens_received,
                                tokens_cached_in: result.tokens_cached_in,
                                tokens_cache_write: result.tokens_cache_write,
                                error_code: None,
                                http_status: None,
                                raw_reply: None,
                            }
                            .into_value(),
                        );
                        return Ok(PassOutcome::Success {
                            value: decoded_value,
                            tokens_sent: result.tokens_sent,
                            tokens_received: result.tokens_received,
                            tokens_cached_in: result.tokens_cached_in,
                            tokens_cache_write: result.tokens_cache_write,
                            cost_usd: result.cost_usd,
                            citations: result.citations,
                            attempts_meta,
                            winner_adapter: adapter_name.clone(),
                            winner_model: model_name.clone(),
                        });
                    }
                    Err((message, status, py_class)) => {
                        attempts_meta.push(
                            AttemptEntry {
                                adapter: adapter_name.clone(),
                                model: model_name.clone(),
                                status,
                                error: Some(redact_str(&message)),
                                tokens_sent: result.tokens_sent,
                                tokens_received: result.tokens_received,
                                tokens_cached_in: result.tokens_cached_in,
                                tokens_cache_write: result.tokens_cache_write,
                                error_code: None,
                                http_status: None,
                                raw_reply: Some(cap_reply_text(&result.text)),
                            }
                            .into_value(),
                        );
                        let retry = match status {
                            "decode_failed" | "schema_invalid" => {
                                crate::retry::RetryInfo::retryable()
                            }
                            _ => crate::retry::RetryInfo::not_retryable(),
                        };
                        // Issue #522 §3: a bare `SchemaValidationError`
                        // re-raise keeps the attempt's own full reply
                        // text (never the capped copy `attempts_meta`
                        // carries) as `ErrorCause::SchemaRejected`, so
                        // decomposition can recover the planner's
                        // rejected `plan` reply even through a
                        // chain/tree wrap -- never for an
                        // `AnswerParseError`, never for an empty reply.
                        let cause = if py_class == electricity_tools::PyExc::SchemaValidationError
                            && !result.text.is_empty()
                        {
                            electricity_tools::ErrorCause::SchemaRejected {
                                raw_response_text: result.text.clone(),
                            }
                        } else {
                            electricity_tools::ErrorCause::None
                        };
                        let bare = match status {
                            "decode_failed" | "schema_invalid" => Some((py_class, message)),
                            _ => None,
                        };
                        last_failure = Some(LastFailure { retry, bare, cause });
                    }
                }
            }
        }
    }

    Ok(PassOutcome::Failed {
        attempts_meta,
        failure: last_failure.unwrap_or(LastFailure {
            retry: crate::retry::RetryInfo::not_retryable(),
            bare: None,
            cause: electricity_tools::ErrorCause::None,
        }),
    })
}

/// Running `tokens_sent`/`tokens_received`/`tokens_cached_in`/
/// `tokens_cache_write` totals across a prompt's retries -- the latter
/// two stay `None` (never written to `meta` at all) until at least one
/// attempt reports one, unlike the first two.
#[derive(Default)]
struct TokenTotals {
    sent: Option<i64>,
    received: Option<i64>,
    cached_in: Option<i64>,
    cache_write: Option<i64>,
}

/// Accumulates every attempt entry's non-`None` token fields into
/// *totals* -- `None` until the first real value, matching Python's own
/// `(total_tokens_sent or 0) + sent`.
fn accumulate_tokens(totals: &mut TokenTotals, attempts_meta: &[Value]) {
    for entry in attempts_meta {
        let Some(dict) = entry.as_dict() else {
            continue;
        };
        if let Some(Value::Int(electricity_value::IntValue::Small(n))) =
            dict.get(&key("tokens_sent"))
        {
            totals.sent = Some(totals.sent.unwrap_or(0) + n);
        }
        if let Some(Value::Int(electricity_value::IntValue::Small(n))) =
            dict.get(&key("tokens_received"))
        {
            totals.received = Some(totals.received.unwrap_or(0) + n);
        }
        if let Some(Value::Int(electricity_value::IntValue::Small(n))) =
            dict.get(&key("tokens_cached_in"))
        {
            totals.cached_in = Some(totals.cached_in.unwrap_or(0) + n);
        }
        if let Some(Value::Int(electricity_value::IntValue::Small(n))) =
            dict.get(&key("tokens_cache_write"))
        {
            totals.cache_write = Some(totals.cache_write.unwrap_or(0) + n);
        }
    }
}

/// One `meta.attempts` entry for a prompt -- `core/prompt.py::_attempt_entry`'s
/// counterpart, same field order. A prompt has no `expect` to carry,
/// unlike `exec::tool`/`exec::use_`'s own entries.
#[allow(clippy::too_many_arguments)]
fn attempt_entry(
    created_at: Value,
    completed_at: Value,
    value: Value,
    error: Option<String>,
    fallback_attempts: Vec<Value>,
    tokens_sent: Value,
    tokens_received: Value,
    tokens_cached_in: Option<i64>,
    tokens_cache_write: Option<i64>,
) -> Value {
    let mut entry = Dict::new();
    entry.insert(key("created_at"), created_at);
    entry.insert(key("completed_at"), completed_at);
    entry.insert(key("value"), value);
    entry.insert(key("error"), error.map(Value::Str).unwrap_or(Value::None));
    entry.insert(key("fallback_attempts"), Value::List(fallback_attempts));
    entry.insert(key("tokens_sent"), tokens_sent);
    entry.insert(key("tokens_received"), tokens_received);
    // #627: included only when not `None`, unlike the two above.
    if let Some(tokens_cached_in) = tokens_cached_in {
        entry.insert(key("tokens_cached_in"), Value::from(tokens_cached_in));
    }
    if let Some(tokens_cache_write) = tokens_cache_write {
        entry.insert(key("tokens_cache_write"), Value::from(tokens_cache_write));
    }
    Value::Dict(entry)
}

/// `core/prompt.py::_write_attempts` -- `meta.attempts`, always written as
/// `meta`'s last key -- same contract as `exec::use_::write_attempts`.
fn write_attempts(store: &Store, meta_node: &NodeRef, attempts: &[Value]) {
    pop_leaf(meta_node, "attempts");
    set_leaf(store, meta_node, "attempts", Value::List(attempts.to_vec()));
}

/// The last entry of `fallback_attempts`'s own `tokens_sent`/`tokens_received`
/// -- `None` when the chain never ran (always present otherwise, since
/// `generate_with_fallbacks` tries at least one provider).
fn last_fallback_tokens(attempts_meta: &[Value]) -> (Value, Value, Option<i64>, Option<i64>) {
    fn small_int(dict: &Dict, field: &str) -> Option<i64> {
        match dict.get(&key(field)) {
            Some(Value::Int(electricity_value::IntValue::Small(n))) => Some(*n),
            _ => None,
        }
    }
    attempts_meta
        .last()
        .and_then(Value::as_dict)
        .map(|dict| {
            (
                dict.get(&key("tokens_sent"))
                    .cloned()
                    .unwrap_or(Value::None),
                dict.get(&key("tokens_received"))
                    .cloned()
                    .unwrap_or(Value::None),
                small_int(dict, "tokens_cached_in"),
                small_int(dict, "tokens_cache_write"),
            )
        })
        .unwrap_or((Value::None, Value::None, None, None))
}

/// `core/prompt.py`'s own per-attempt entry `error` for an ordinary
/// (non-decode/schema) chain failure: `str(generation_error)`, already
/// the same text as the chain's own last fallback entry (`last_error`
/// there is the same exception that entry's own `error` field redacted).
/// Reading it back off `attempts_meta`'s own last entry, already
/// redacted at the point it was recorded, is that same value -- never
/// `"All adapter attempts failed: ..."`, which `core/prompt.py` only
/// ever raises once the whole retry loop gives up, not per attempt.
fn last_fallback_error(attempts_meta: &[Value]) -> Option<String> {
    attempts_meta
        .last()
        .and_then(Value::as_dict)
        .and_then(|dict| dict.get(&key("error")))
        .and_then(Value::as_str)
        .map(str::to_string)
}

#[allow(clippy::too_many_arguments)]
fn finish_failure(
    store: &Store,
    meta_node: &NodeRef,
    effect_node: &NodeRef,
    op: &Op,
    effect_path: &EffectPath,
    instance: InstanceId,
    observer: &dyn RunObserver,
    attempt_started_at: Value,
    attempts_meta: Vec<Value>,
    attempt_index: u32,
    message: String,
    py_class: electricity_tools::PyExc,
    cause: electricity_tools::ErrorCause,
    from_last_attempt: bool,
    mut recorded_attempts: Vec<Value>,
    // Once it has a signal, the failure is the interrupt's, as a tool's is. `None`:
    // a step of the prompt's plan failed before any signal.
    token: Option<&CancellationToken>,
) -> Result<(), VmError> {
    if token.is_some_and(CancellationToken::is_set) {
        return Err(VmError::Cancelled);
    }
    // Issue #660: the top-level fields come from the attempt whose
    // error ended the effect -- the last entry of this pass's own
    // chain, read before it moves into the `fallback_attempts` list.
    // Only when `from_last_attempt` (the attempts-exhausted call site):
    // every other call site's `attempts_meta` is either empty (no
    // attempt ever ran) or a stale earlier pass's chain (a
    // timeout-resolve, limiter, or allowlist failure on a retry pass),
    // and that pass's error is not an attempt failure at all -- the
    // same reason this attempt gets no fallback_attempts of its own
    // below (#668).
    let final_fields = if from_last_attempt {
        attempts_meta.last().and_then(Value::as_dict).map(|dict| {
            (
                dict.get(&key("error_code")).cloned(),
                dict.get(&key("http_status")).cloned(),
            )
        })
    } else {
        None
    };
    set_leaf(
        store,
        meta_node,
        "fallback_attempts",
        Value::List(if from_last_attempt {
            attempts_meta
        } else {
            Vec::new()
        }),
    );
    set_leaf(store, meta_node, "fallback_recovered", Value::Bool(false));
    let redacted = redact_str(&message);
    set_leaf(store, meta_node, "error", Value::Str(redacted.clone()));
    if let Some((error_code, http_status)) = final_fields {
        if let Some(error_code) = error_code {
            set_leaf(store, meta_node, "error_code", error_code);
        }
        if let Some(http_status) = http_status {
            set_leaf(store, meta_node, "http_status", http_status);
        }
    }
    let completed_at = now_iso();
    set_leaf(store, meta_node, "completed_at", completed_at.clone());
    clear_unreported_cache_fields(meta_node);
    if attempt_index > 0 {
        set_leaf(
            store,
            meta_node,
            "retries_used",
            Value::from(i64::from(attempt_index)),
        );
        if from_last_attempt {
            // Resynced to the node's own deciding fields, which land a
            // little later than what the failing attempt recorded for
            // itself in the loop (#668): completed_at, and error -- a
            // chain-exhaustion failure's entry held only that attempt's
            // own last fallback error, not the wrapped "All adapter
            // attempts failed: ..." text `message` wraps it in. The tokens
            // stay those of the attempt's last call (#1082); meta's own stay
            // empty, because no reply counts as the prompt's.
            if let Some(last) = recorded_attempts.last_mut().and_then(Value::as_dict_mut) {
                last.insert(key("completed_at"), completed_at);
                last.insert(key("error"), Value::Str(redacted.clone()));
            }
        } else {
            // This attempt never reached its own fallback chain (an
            // unresolved timeout_ms reference, a limiter error, or an
            // allowlist denial between attempts) -- it gets an entry of
            // its own rather than re-dating an earlier attempt's.
            recorded_attempts.push(attempt_entry(
                attempt_started_at,
                completed_at,
                Value::None,
                Some(redacted.clone()),
                Vec::new(),
                Value::None,
                Value::None,
                None,
                None,
            ));
        }
        write_attempts(store, meta_node, &recorded_attempts);
    }
    if matches!(op.on_error, OnError::Skip | OnError::Continue) {
        set_leaf(store, effect_node, "value", Value::None);
    }
    observer.record_totals(&store.snapshot(meta_node));
    observer.effect_complete(
        effect_path,
        instance,
        Some(&redacted),
        super::completed_at_is_truthy(store, meta_node),
    );
    observer.write();
    if op.on_error == OnError::Fail {
        return Err(VmError::Raised {
            py_class,
            message,
            cause,
            cause_class: None,
        });
    }
    Ok(())
}

/// Runs *prompt* (a `prompt` effect's own compiled fields) against
/// *store*, under *parent*, with *ctx_chain* the not-yet-materialized
/// rendering context. See this module's own doc comment.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn execute_prompt(
    op: &Op,
    prompt: &PromptOp,
    store: &Store,
    parent: &NodeRef,
    ctx_chain: &CtxChain,
    frame: &Frame,
    run_ctx: &RunContext<'_>,
    observer: &dyn RunObserver,
    token: &CancellationToken,
) -> Result<(), VmError> {
    let name = op
        .name
        .as_deref()
        .expect("a prompt effect's own Op always carries a name");
    let effect_node = store
        .ensure_dict(parent, key(name))
        .map_err(super::store_err)?;
    if !effect_node.borrow().contains_key(&key("value")) {
        set_leaf(store, &effect_node, "value", Value::None);
    }
    let meta_node = store
        .ensure_dict(&effect_node, key("meta"))
        .map_err(super::store_err)?;

    // `effective_ctx = dict(ctx); effective_ctx.update(defn.inputs)` --
    // a raw, top-level-only overlay: appended as one more `Frozen`
    // entry at the end of the chain, so it wins every key it sets
    // without materializing anything `ctx_chain` doesn't already carry.
    let mut render_chain = ctx_chain.clone();
    if let Some(inputs) = raw_dict(&prompt.inputs) {
        render_chain.push(CtxSource::Frozen(Value::Dict(inputs.clone())));
    }
    let render_root = live_scope::LiveRoot::new(&render_chain, store, frame);

    // Validated before the run starts (`pre_input_checks`); a bad value that
    // got here anyway fails the run rather than recording the text in full.
    let prompt_sent_setting = electricity_config::prompt_sent_setting(Some(run_ctx.runtime_config))
        .map_err(|message| VmError::Raised {
            py_class: electricity_tools::PyExc::ValueError,
            message,
            cause: electricity_tools::ErrorCause::None,
            cause_class: None,
        })?;

    let render_result = render_prompt(prompt, &render_root, run_ctx, name);
    let (messages, prompt_sent, template_files) = match render_result {
        Ok(rendered) => rendered,
        Err(failure) => {
            let RenderFailure { message, py_class } = failure;
            // No model was asked, so nothing that an earlier pass or run left of
            // its answer is this one's, nor are its tokens spent again.
            meta_node.borrow_mut().clear();
            set_leaf(store, &meta_node, "created_at", now_iso());
            set_leaf(store, &meta_node, "error", Value::Str(redact_str(&message)));
            set_leaf(store, &meta_node, "completed_at", now_iso());
            set_leaf(store, &effect_node, "value", Value::None);
            let (label, label_warning) =
                super::render_effect_label(op.label.as_ref(), &render_root);
            if let Some(warning) = label_warning {
                let name_repr = Value::Str(name.to_string()).py_repr();
                log::warn!("Prompt {name_repr}: {warning}");
            }
            if let Some(label) = &label {
                set_leaf(store, &meta_node, "label", Value::Str(label.clone()));
            } else {
                pop_leaf(&meta_node, "label");
            }
            let effect_path = frame.effect_path(&op.path);
            let instance = observer.effect_start(&effect_path, label.as_deref());
            observer.record_totals(&store.snapshot(&meta_node));
            observer.effect_complete(
                &effect_path,
                instance,
                Some(&redact_str(&message)),
                super::completed_at_is_truthy(store, &meta_node),
            );
            observer.write();
            if op.on_error == OnError::Fail {
                return Err(VmError::Raised {
                    py_class,
                    message,
                    cause: electricity_tools::ErrorCause::None,
                    cause_class: None,
                });
            }
            return Ok(());
        }
    };

    frame.note_question(&frame.effect_path(&op.path), &prompt_sent);

    // `resolved_model = defn.model or self.model` (`prompt.py:513`) --
    // Python's `or` is falsy for `""` too, not just `None` (PR #502): a
    // document that writes `model: ""` still
    // falls back to the run's own default model, `model_reason:
    // "default"`.
    let explicit_model = prompt.model.as_deref().filter(|m| !m.is_empty());
    let mut resolved_model = explicit_model
        .map(str::to_string)
        .unwrap_or_else(|| run_ctx.model.to_string());
    let run_adapter = run_ctx.default_adapter.name();
    // Nobody chose a model: each adapter in the chain gets its own default,
    // and the record names the one tried first.
    let mut unchosen = match explicit_model {
        Some(_) => None,
        None => default_models::global_default_if_unchosen(run_ctx.runtime_config),
    };
    let attempts_with = |model: &str, unchosen: Option<&str>| {
        build_attempts(
            prompt,
            model,
            unchosen,
            run_adapter,
            run_ctx.model,
            run_ctx.runtime_config,
        )
    };
    let mut recorded_adapter = run_adapter.to_string();
    if unchosen.is_some() {
        let first = attempts_with(&resolved_model, unchosen).swap_remove(0);
        recorded_adapter = first.adapter;
        resolved_model = first.model;
    }
    // A model that `provider: "adapter:model"` names (#1102) is the first
    // attempt's alone: the rest of the chain has `resolved_model`, and
    // `chain_reason` says who chose that one.
    let mut chain_reason = if explicit_model.is_some() {
        "explicit"
    } else if default_models::is_profile_model(run_ctx.runtime_config) {
        "profile"
    } else {
        "default"
    };
    let provider = prompt.provider.as_deref().unwrap_or("");
    let from_provider = match parse_provider_token(provider, run_adapter) {
        (_, "") => None,
        named => Some(named),
    };
    let (recorded_adapter, recorded_model, model_reason) = match from_provider {
        Some((adapter, model)) => (adapter.to_string(), model.to_string(), "explicit"),
        None => (recorded_adapter, resolved_model.clone(), chain_reason),
    };

    set_leaf(store, &meta_node, "created_at", now_iso());
    set_leaf(store, &meta_node, "completed_at", Value::None);
    set_leaf(store, &meta_node, "adapter", Value::Str(recorded_adapter));
    set_leaf(store, &meta_node, "model", Value::Str(recorded_model));
    set_leaf(store, &meta_node, "model_reason", Value::from(model_reason));
    set_leaf(
        store,
        &meta_node,
        "prompt_type",
        Value::Str(prompt_type_str(prompt.prompt_type).to_string()),
    );
    // What `runtime.state.prompt_sent` leaves of the text, plus the two
    // fields that describe all of it (#577). Only this record is shaped:
    // `prompt_sent` itself stays whole for everything below.
    set_leaf(
        store,
        &meta_node,
        "prompt_sent",
        match prompt_sent_setting.record_text(&prompt_sent) {
            Some(text) => Value::Str(text),
            None => Value::None,
        },
    );
    set_leaf(
        store,
        &meta_node,
        "prompt_sent_sha256",
        Value::Str(super::use_::sha256_hex(prompt_sent.as_bytes())),
    );
    set_leaf(
        store,
        &meta_node,
        "prompt_chars",
        Value::from(prompt_sent.chars().count() as i64),
    );
    set_leaf(store, &meta_node, "tokens_sent", Value::None);
    set_leaf(store, &meta_node, "tokens_received", Value::None);
    // Seeded here, right next to the field each belongs with, so a
    // first-time assignment later keeps this position instead of
    // appending after whatever else this pass has written by then.
    set_leaf(store, &meta_node, "tokens_cached_in", Value::None);
    set_leaf(store, &meta_node, "tokens_cache_write", Value::None);
    set_leaf(store, &meta_node, "tokens_sent_total", Value::None);
    set_leaf(store, &meta_node, "tokens_received_total", Value::None);
    set_leaf(store, &meta_node, "tokens_cached_in_total", Value::None);
    set_leaf(store, &meta_node, "tokens_cache_write_total", Value::None);
    set_leaf(store, &meta_node, "error", Value::None);
    set_leaf(store, &meta_node, "dry_run", Value::Bool(run_ctx.dry_run));
    set_leaf(
        store,
        &meta_node,
        "fallback_attempts",
        Value::List(Vec::new()),
    );
    set_leaf(store, &meta_node, "fallback_recovered", Value::Bool(false));
    pop_leaf(&meta_node, "retries_used");
    pop_leaf(&meta_node, "decomposition");
    pop_leaf(&meta_node, "answer");
    // Cleared here, once per pass, not per attempt -- a pass that ends
    // up making only one attempt must not keep a reused node's earlier
    // pass's meta.attempts around (#668).
    pop_leaf(&meta_node, "attempts");
    pop_leaf(&meta_node, "finish_reason");
    pop_leaf(&meta_node, "warnings");
    pop_leaf(&meta_node, "assets");
    pop_leaf(&meta_node, "cost_usd");
    pop_leaf(&meta_node, "citations");
    pop_leaf(&meta_node, "template_files");
    pop_leaf(&meta_node, "error_code");
    pop_leaf(&meta_node, "http_status");
    pop_leaf(&meta_node, "live");
    set_leaf(store, &meta_node, "waiting_for", Value::None);
    if !template_files.is_empty() {
        set_leaf(
            store,
            &meta_node,
            "template_files",
            Value::List(template_files),
        );
    }
    // `_score_and_route` (`prompt.py:546-556`, issue #516/M1-K2), right
    // after `meta.waiting_for` is set and before `effect_start` fires:
    // scores the effect when scoring is on, and may replace
    // `resolved_model`/`model_reason` with the router's (or a pin's)
    // choice. The `?` here only ever carries the unknown-pinned-band
    // `ValueError` (issue #516 §3) -- raised before `effect_start`, so
    // no start/complete pair fires and `on_error` never sees it.
    let (complexity_meta, routed_model) = crate::complexity::score_and_route(
        op,
        prompt,
        &prompt_sent,
        frame.display_depth(),
        run_ctx,
    )?;
    if let Some(complexity_value) = &complexity_meta {
        set_leaf(store, &meta_node, "complexity", complexity_value.clone());
    } else {
        pop_leaf(&meta_node, "complexity");
    }
    if let Some(routed) = routed_model {
        unchosen = None;
        resolved_model = routed;
        chain_reason = "router";
        if from_provider.is_none() {
            set_leaf(store, &meta_node, "adapter", Value::from(run_adapter));
            let model = Value::Str(resolved_model.clone());
            set_leaf(store, &meta_node, "model", model);
            set_leaf(store, &meta_node, "model_reason", Value::from(chain_reason));
        }
    }
    observer.write();

    // An optional label (#861), rendered against the same context the
    // prompt's own template did, right before start fires.
    let (label, label_warning) = super::render_effect_label(op.label.as_ref(), &render_root);
    if let Some(warning) = label_warning {
        let name_repr = Value::Str(name.to_string()).py_repr();
        log::warn!("Prompt {name_repr}: {warning}");
    }
    if let Some(label) = &label {
        set_leaf(store, &meta_node, "label", Value::Str(label.clone()));
    } else {
        pop_leaf(&meta_node, "label");
    }

    let effect_path = frame.effect_path(&op.path);
    let instance = observer.effect_start(&effect_path, label.as_deref());

    let (max_attempts, backoff_ms): (u32, u32) = match prompt.retries {
        Some(policy) => (policy.max_attempts, policy.backoff_ms),
        None => {
            let raw = run_ctx
                .runtime_config
                .as_dict()
                .and_then(|dict| dict.get(&key("default_prompt_retries")))
                .cloned()
                .unwrap_or_else(|| Value::from(1i64));
            let parsed =
                electricity_value::pycompat::py_int(&raw).map_err(|err| VmError::Raised {
                    py_class: err.py_class,
                    message: err.message,
                    cause: electricity_tools::ErrorCause::None,
                    cause_class: None,
                })?;
            (parsed.clamp(0, i64::from(u32::MAX)) as u32, 1000)
        }
    };

    // What it asks of whoever runs the model, as the document wrote it: the
    // walk that asked about it up front is not the only guard.
    if let Err(err) = electricity_config::require_within_ceiling(
        &format!("prompt '{name}'"),
        &prompt.needs,
        run_ctx.runtime_config,
    ) {
        return finish_failure(
            store,
            &meta_node,
            &effect_node,
            op,
            &effect_path,
            instance,
            observer,
            Value::None,
            Vec::new(),
            0,
            err.message,
            electricity_tools::PyExc::ValueError,
            electricity_tools::ErrorCause::None,
            false,
            Vec::new(),
            Some(token),
        );
    }

    // Issue #522 (M1-L2b): `_maybe_decompose` runs right here in Python
    // too (`prompt.py:617-659`) -- before the generation options, the
    // assets and the attempt chain, all of which a decomposed prompt
    // never touches at all.
    let decomposition = match crate::decompose::maybe_decompose(
        op,
        prompt,
        complexity_meta.as_ref(),
        &prompt_sent,
        &resolved_model,
        &render_chain,
        store,
        frame,
        run_ctx,
        observer,
        token,
    )
    .await
    {
        Ok(result) => result,
        // `_validate_plan`'s own uncaught-`ValueError` escape (issue
        // #528's own comment, `decompose::validate_plan`'s own doc
        // comment): in Python this reaches `maybe_decompose`'s own
        // caller with no `DecompositionResult` at all, so `meta.
        // decomposition` never gets set -- matching that here needs
        // catching it *before* `?` would otherwise just propagate it
        // unexamined (this function's own long-standing contract, in
        // `maybe_decompose`'s own doc comment, that an `Err` from it is
        // always fatal) and routing it through the same `on_error` this
        // effect's own generation failures use, not a decomposition-
        // specific "invalid_plan"/`on_failure` one.
        Err(VmError::Raised {
            py_class,
            message,
            cause,
            ..
        }) => {
            return finish_failure(
                store,
                &meta_node,
                &effect_node,
                op,
                &effect_path,
                instance,
                observer,
                Value::None,
                Vec::new(),
                0,
                message,
                py_class,
                cause,
                false,
                Vec::new(),
                Some(token),
            );
        }
        Err(err) => return Err(err),
    };

    let mut dispatch_model = resolved_model.clone();
    if let Some(result) = decomposition {
        set_leaf(store, &meta_node, "decomposition", result.meta);
        // `runtime.state.record_children` (issue #672):
        // `decompose::maybe_decompose` already filtered this to the
        // child's own declared effects, the same `Slot`-preserving copy
        // a `use` child's own `graft_child_record` gives -- grafted
        // here, before the posture match, since `core/decompose.py::
        // _execute_plan`/`_execute_split_plan` grafts in a `finally`
        // regardless of what the child run comes to: a fallback
        // dispatch (`Posture::Dispatch`) or a `Posture::Fail` only ever
        // touches `value`/`meta` on this same node, never a sibling key
        // a graft wrote, so grafting first and letting either posture's
        // own write happen after leaves both intact (issue #682).
        let child_record = result.child_record;
        if !child_record.is_empty() {
            let mut node_map = effect_node.borrow_mut();
            for (key, slot) in child_record {
                node_map.insert(key, slot);
            }
        }
        match result.posture {
            crate::decompose::Posture::Decomposed(value) => {
                set_leaf(store, &effect_node, "value", value);
                set_leaf(store, &meta_node, "completed_at", now_iso());
                clear_unreported_cache_fields(&meta_node);
                observer.record_totals(&store.snapshot(&meta_node));
                observer.effect_complete(
                    &effect_path,
                    instance,
                    None,
                    super::completed_at_is_truthy(store, &meta_node),
                );
                observer.write();
                return Ok(());
            }
            crate::decompose::Posture::Fail { reason, error } => {
                return finish_failure(
                    store,
                    &meta_node,
                    &effect_node,
                    op,
                    &effect_path,
                    instance,
                    observer,
                    Value::None,
                    Vec::new(),
                    0,
                    crate::decompose::failure_text(name, reason, &error),
                    electricity_tools::PyExc::DecompositionError,
                    electricity_tools::ErrorCause::None,
                    false,
                    Vec::new(),
                    (!result.by_step).then_some(token),
                );
            }
            crate::decompose::Posture::Dispatch { fallback_model } => {
                if let Some(model) = fallback_model {
                    dispatch_model = model;
                    unchosen = None;
                }
            }
        }
    }

    let built_options = match options::build_options(
        name,
        raw_dict(&prompt.model_params)
            .map(|d| Value::Dict(d.clone()))
            .as_ref(),
        prompt.deterministic,
    ) {
        Ok(built) => built,
        Err(message) => {
            return finish_failure(
                store,
                &meta_node,
                &effect_node,
                op,
                &effect_path,
                instance,
                observer,
                Value::None,
                Vec::new(),
                0,
                message,
                electricity_tools::PyExc::ValueError,
                electricity_tools::ErrorCause::None,
                false,
                Vec::new(),
                Some(token),
            );
        }
    };

    let mut images = Vec::new();
    let mut asset_meta = Vec::new();
    for (index, asset) in prompt.assets.iter().enumerate() {
        let label = format!("assets[{index}].ref");
        let rendered_ref = match electricity_template::render_template_with_root(
            &asset.reference,
            &render_root,
            &label,
        ) {
            Ok(rendered) => electricity_value::pycompat::py_strip(&rendered).to_string(),
            Err(err) => {
                return finish_failure(
                    store,
                    &meta_node,
                    &effect_node,
                    op,
                    &effect_path,
                    instance,
                    observer,
                    Value::None,
                    Vec::new(),
                    0,
                    err.to_string(),
                    electricity_tools::PyExc::TemplateError,
                    electricity_tools::ErrorCause::None,
                    false,
                    Vec::new(),
                    Some(token),
                );
            }
        };
        // The message leaves the ref out: a URL can carry what the document
        // wanted to send with it.
        let loaded = match asset.kind.as_str() {
            "image" => electricity_config::require_within_ceiling(
                &format!("prompt '{name}': the image at assets[{index}]"),
                &electricity_config::image_capabilities(&rendered_ref),
                run_ctx.runtime_config,
            )
            .map_err(|err| err.message),
            _ => Ok(()),
        }
        .and_then(|()| options::load_asset(&asset.kind, &rendered_ref));
        match loaded {
            Ok(options::LoadedAsset::Image { image, record }) => {
                images.push(image);
                asset_meta.push(record);
            }
            Ok(options::LoadedAsset::NonImageWarning(warning)) => {
                push_warning(store, &meta_node, name, warning, None);
            }
            Err(message) => {
                return finish_failure(
                    store,
                    &meta_node,
                    &effect_node,
                    op,
                    &effect_path,
                    instance,
                    observer,
                    Value::None,
                    Vec::new(),
                    0,
                    message,
                    electricity_tools::PyExc::ValueError,
                    electricity_tools::ErrorCause::None,
                    false,
                    Vec::new(),
                    Some(token),
                );
            }
        }
    }
    if !asset_meta.is_empty() {
        set_leaf(store, &meta_node, "assets", Value::List(asset_meta));
    }

    let json_schema = if matches!(
        prompt.prompt_type,
        PromptType::Json | PromptType::Object | PromptType::Array
    ) {
        truthy_schema(&prompt.schema).cloned()
    } else {
        None
    };

    let too_large = crate::large_prompt::large_prompt_warning(
        prompt,
        &prompt_sent,
        &messages,
        &render_root,
        run_ctx,
    );
    if let Some(warning) = too_large {
        push_warning(store, &meta_node, name, warning, None);
    }

    let option_warnings: Vec<String> = warnings_list(store, &meta_node)
        .into_iter()
        .filter_map(|v| v.as_str().map(str::to_string))
        .collect();

    let attempts = attempts_with(&dispatch_model, unchosen);
    let call_path = effect_path.clone();

    let mut attempts_meta_outer: Vec<Value> = Vec::new();
    // Every attempt this pass makes, oldest first (#668) -- written to
    // meta.attempts only once more than one attempt has run, exactly
    // when meta.retries_used is also set.
    let mut retry_attempts: Vec<Value> = Vec::new();
    let mut totals = TokenTotals::default();
    let mut next_delay_ms = backoff_ms;
    // `meta.live.attempt` (#674/#676): numbered across every
    // `(adapter, model)` this prompt effect tries, continuing from
    // wherever the last retry pass left off -- never reset per pass.
    let mut live_attempt: u32 = 0;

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

        let attempt_started_at = now_iso();

        // Per attempt, from the state this attempt sees (issue #564). A
        // reference that can't resolve fails the effect outright instead
        // of retrying: a retry reads the same state.
        let timeout_ms = match super::resolve_timeout_ms(
            prompt.timeout_ms.as_ref(),
            &render_root,
            &format!("Prompt effect '{name}'"),
        ) {
            Ok(timeout_ms) => timeout_ms,
            Err(message) => {
                return finish_failure(
                    store,
                    &meta_node,
                    &effect_node,
                    op,
                    &effect_path,
                    instance,
                    observer,
                    attempt_started_at,
                    attempts_meta_outer,
                    attempt_index,
                    message,
                    electricity_tools::PyExc::ValueError,
                    electricity_tools::ErrorCause::None,
                    false,
                    retry_attempts.clone(),
                    Some(token),
                );
            }
        };

        let acquire_future = run_ctx
            .limiter
            .acquire_reporting(prompt.group.as_deref(), |event| match event {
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
        let acquired = tokio::select! {
            biased;
            result = acquire_future => Some(result),
            () = token.cancelled() => None,
        };
        let guard = match acquired {
            None => return Err(VmError::Cancelled),
            Some(Err(limiter_err)) => {
                return finish_failure(
                    store,
                    &meta_node,
                    &effect_node,
                    op,
                    &effect_path,
                    instance,
                    observer,
                    attempt_started_at,
                    attempts_meta_outer,
                    attempt_index,
                    limiter_err.to_string(),
                    electricity_tools::PyExc::RuntimeError,
                    electricity_tools::ErrorCause::None,
                    false,
                    retry_attempts.clone(),
                    Some(token),
                );
            }
            Some(Ok(guard)) => guard,
        };

        let outcome = generate_with_fallbacks(
            name,
            &op.path,
            prompt,
            &attempts,
            &prompt_sent,
            &built_options,
            &chat_messages(&messages),
            &images,
            json_schema.as_ref(),
            &meta_node,
            store,
            &option_warnings,
            timeout_ms,
            run_ctx,
            &call_path,
            token,
            observer,
            instance,
            &mut live_attempt,
        )
        .await;
        drop(guard);

        match outcome {
            Err(HardStop::Refused(err)) => return Err(err),
            Err(HardStop::Allowlist(message)) => {
                return finish_failure(
                    store,
                    &meta_node,
                    &effect_node,
                    op,
                    &effect_path,
                    instance,
                    observer,
                    attempt_started_at,
                    attempts_meta_outer,
                    attempt_index,
                    message,
                    electricity_tools::PyExc::AllowlistError,
                    electricity_tools::ErrorCause::None,
                    false,
                    retry_attempts.clone(),
                    Some(token),
                );
            }
            Ok(PassOutcome::Success {
                value,
                tokens_sent,
                tokens_received,
                tokens_cached_in,
                tokens_cache_write,
                cost_usd,
                citations,
                attempts_meta,
                winner_adapter,
                winner_model,
            }) => {
                accumulate_tokens(&mut totals, &attempts_meta);
                set_leaf(
                    store,
                    &meta_node,
                    "tokens_sent_total",
                    totals.sent.map(Value::from).unwrap_or(Value::None),
                );
                set_leaf(
                    store,
                    &meta_node,
                    "tokens_received_total",
                    totals.received.map(Value::from).unwrap_or(Value::None),
                );
                if let Some(cached_in_total) = totals.cached_in {
                    set_leaf(
                        store,
                        &meta_node,
                        "tokens_cached_in_total",
                        Value::from(cached_in_total),
                    );
                } else {
                    pop_leaf(&meta_node, "tokens_cached_in_total");
                }
                if let Some(cache_write_total) = totals.cache_write {
                    set_leaf(
                        store,
                        &meta_node,
                        "tokens_cache_write_total",
                        Value::from(cache_write_total),
                    );
                } else {
                    pop_leaf(&meta_node, "tokens_cache_write_total");
                }
                let value_for_entry = value.clone();
                set_leaf(store, &effect_node, "value", value);
                set_leaf(
                    store,
                    &meta_node,
                    "tokens_sent",
                    tokens_sent.map(Value::from).unwrap_or(Value::None),
                );
                set_leaf(
                    store,
                    &meta_node,
                    "tokens_received",
                    tokens_received.map(Value::from).unwrap_or(Value::None),
                );
                if let Some(tokens_cached_in) = tokens_cached_in {
                    set_leaf(
                        store,
                        &meta_node,
                        "tokens_cached_in",
                        Value::from(tokens_cached_in),
                    );
                } else {
                    pop_leaf(&meta_node, "tokens_cached_in");
                }
                if let Some(tokens_cache_write) = tokens_cache_write {
                    set_leaf(
                        store,
                        &meta_node,
                        "tokens_cache_write",
                        Value::from(tokens_cache_write),
                    );
                } else {
                    pop_leaf(&meta_node, "tokens_cache_write");
                }
                if let Some(cost_usd) = cost_usd {
                    set_leaf(store, &meta_node, "cost_usd", Value::from(cost_usd));
                }
                if let Some(citations) = citations {
                    set_leaf(store, &meta_node, "citations", Value::List(citations));
                }
                let recovered = attempts_meta.len() > 1;
                let fallback_attempts_for_entry = attempts_meta.clone();
                set_leaf(
                    store,
                    &meta_node,
                    "fallback_attempts",
                    Value::List(attempts_meta),
                );
                set_leaf(
                    store,
                    &meta_node,
                    "fallback_recovered",
                    Value::Bool(recovered),
                );
                let completed_at = now_iso();
                set_leaf(store, &meta_node, "completed_at", completed_at.clone());
                set_leaf(store, &meta_node, "adapter", Value::Str(winner_adapter));
                set_leaf(store, &meta_node, "model", Value::Str(winner_model));
                if recovered {
                    set_leaf(store, &meta_node, "model_reason", Value::from(chain_reason));
                }
                if attempt_index > 0 {
                    set_leaf(
                        store,
                        &meta_node,
                        "retries_used",
                        Value::from(i64::from(attempt_index)),
                    );
                }
                retry_attempts.push(attempt_entry(
                    attempt_started_at,
                    completed_at,
                    value_for_entry,
                    None,
                    fallback_attempts_for_entry,
                    tokens_sent.map(Value::from).unwrap_or(Value::None),
                    tokens_received.map(Value::from).unwrap_or(Value::None),
                    tokens_cached_in,
                    tokens_cache_write,
                ));
                if attempt_index > 0 {
                    write_attempts(store, &meta_node, &retry_attempts);
                }
                observer.record_totals(&store.snapshot(&meta_node));
                observer.effect_complete(
                    &effect_path,
                    instance,
                    None,
                    super::completed_at_is_truthy(store, &meta_node),
                );
                observer.write();
                return Ok(());
            }
            Ok(PassOutcome::Failed {
                attempts_meta,
                failure,
            }) => {
                // As a tool's failure: once the signal is there, it is the
                // interrupt's.
                if token.is_set() {
                    return Err(VmError::Cancelled);
                }
                accumulate_tokens(&mut totals, &attempts_meta);
                set_leaf(
                    store,
                    &meta_node,
                    "tokens_sent_total",
                    totals.sent.map(Value::from).unwrap_or(Value::None),
                );
                set_leaf(
                    store,
                    &meta_node,
                    "tokens_received_total",
                    totals.received.map(Value::from).unwrap_or(Value::None),
                );
                if let Some(cached_in_total) = totals.cached_in {
                    set_leaf(
                        store,
                        &meta_node,
                        "tokens_cached_in_total",
                        Value::from(cached_in_total),
                    );
                } else {
                    pop_leaf(&meta_node, "tokens_cached_in_total");
                }
                if let Some(cache_write_total) = totals.cache_write {
                    set_leaf(
                        store,
                        &meta_node,
                        "tokens_cache_write_total",
                        Value::from(cache_write_total),
                    );
                } else {
                    pop_leaf(&meta_node, "tokens_cache_write_total");
                }
                attempts_meta_outer = attempts_meta;

                let cause = failure.cause.clone();
                // This attempt's own entry carries the chain's last
                // failure as-is -- `core/prompt.py`'s own `str(
                // generation_error)` -- never the generic
                // "All adapter attempts failed: ..." text `message`
                // below wraps it in, which only ever becomes this
                // pass's own `meta.error` once every attempt is spent
                // (the `finish_failure` call below, past the retry
                // check). Computed before `failure.bare` moves into
                // `message` just below.
                let entry_error = match &failure.bare {
                    Some((_, message)) => redact_str(message),
                    None => last_fallback_error(&attempts_meta_outer).unwrap_or_default(),
                };
                let (message, py_class) = match failure.bare {
                    Some((py_class, message)) => (message, py_class),
                    None => {
                        let repr = Value::List(attempts_meta_outer.clone()).py_repr();
                        (
                            format!("All adapter attempts failed: {repr}"),
                            electricity_tools::PyExc::RuntimeError,
                        )
                    }
                };
                let (entry_tokens_sent, entry_tokens_received, entry_cached_in, entry_cache_write) =
                    last_fallback_tokens(&attempts_meta_outer);
                retry_attempts.push(attempt_entry(
                    attempt_started_at,
                    now_iso(),
                    Value::None,
                    Some(entry_error),
                    attempts_meta_outer.clone(),
                    entry_tokens_sent,
                    entry_tokens_received,
                    entry_cached_in,
                    entry_cache_write,
                ));

                let is_last_attempt = attempt_index + 1 >= max_attempts;
                if !failure.retry.retryable || is_last_attempt {
                    return finish_failure(
                        store,
                        &meta_node,
                        &effect_node,
                        op,
                        &effect_path,
                        instance,
                        observer,
                        // Unused: from_last_attempt (true) only ever
                        // resyncs the entry recorded_attempts already
                        // carries for this attempt, never appends one.
                        Value::None,
                        attempts_meta_outer,
                        attempt_index,
                        message,
                        py_class,
                        cause,
                        true,
                        retry_attempts,
                        Some(token),
                    );
                }
                // The finished attempts, readable (and on --live-state)
                // before the next one starts (#668).
                write_attempts(store, &meta_node, &retry_attempts);
                next_delay_ms =
                    crate::retry::next_backoff_delay_ms(&failure.retry, attempt_index, backoff_ms);
                observer.write();
            }
        }
    }

    // `range(max_attempts)` with `max_attempts <= 0` runs zero passes
    // (issue #498: no `max(1, ...)` for a prompt's own retry policy) --
    // `execute()` then falls out of the `try` with `completed_at: None`
    // and no `effect_complete` at all, exactly like this.
    Ok(())
}

fn chat_messages(messages: &[(Role, String)]) -> Vec<crate::adapter::ChatMessage> {
    messages
        .iter()
        .map(|(role, content)| crate::adapter::ChatMessage {
            role: role_str(*role).to_string(),
            content: content.clone(),
        })
        .collect()
}

/// A prompt that failed to render or read: the message and the Python class
/// it would have raised.
struct RenderFailure {
    message: String,
    py_class: electricity_tools::PyExc,
}

impl From<String> for RenderFailure {
    fn from(message: String) -> Self {
        RenderFailure {
            message,
            py_class: electricity_tools::PyExc::TemplateError,
        }
    }
}

/// One `file: {from: ...}` source read at dispatch (issue #578): its text,
/// and its `meta.template_files` record.
fn read_dispatch_file<R: crate::params::ParamsCtx>(
    source: &electricity_bytecode::DispatchFile,
    root: &R,
    field: &str,
    prompt_name: &str,
) -> Result<(String, Value), RenderFailure> {
    let raw_path = root.resolve_from(&source.path_from);
    let within_value = source
        .within_from
        .as_deref()
        .and_then(|path| root.resolve_from(path));
    let read = electricity_compiler::prompt_files::read_dispatch_file(
        source,
        raw_path.as_ref(),
        within_value.as_ref(),
        field,
        &format!("Prompt effect '{prompt_name}'"),
    )
    .map_err(|message| RenderFailure {
        message,
        py_class: electricity_tools::PyExc::PromptFileError,
    })?;
    let mut record = Dict::new();
    record.insert(key("field"), Value::Str(field.to_string()));
    record.insert(key("path"), Value::Str(read.path));
    record.insert(key("sha256"), Value::Str(read.sha256));
    record.insert(key("chars"), Value::from(read.chars as i64));
    Ok((read.text, Value::Dict(record)))
}

/// `_read_dispatch_files` + `_render_messages` + `_materialize_input`:
/// `template` wins whenever the IR carries it (the compiler already
/// resolved that truthiness check); otherwise the rendered messages,
/// flattened as `meta.prompt_sent`. Returns the *typed* messages (for
/// [`chat_messages`]) alongside the flattened text, and one
/// `meta.template_files` record per file read at dispatch (a
/// `file: {from: ...}` source's text is used verbatim, never rendered).
#[allow(clippy::type_complexity)]
fn render_prompt<R: crate::params::ParamsCtx>(
    prompt: &PromptOp,
    root: &R,
    run_ctx: &RunContext<'_>,
    prompt_name: &str,
) -> Result<(Vec<(Role, String)>, String, Vec<Value>), RenderFailure> {
    match &prompt.content {
        PromptContent::Template(text) => {
            let rendered = crate::compose::render_with_composition(
                &text.source,
                root,
                run_ctx.declared_prompts,
                run_ctx.effect_names,
                "template",
                false,
            )?;
            Ok((Vec::new(), rendered, Vec::new()))
        }
        PromptContent::TemplateFile(source) => {
            let (text, record) = read_dispatch_file(source, root, "template", prompt_name)?;
            Ok((Vec::new(), text, vec![record]))
        }
        PromptContent::Messages(messages) => {
            // Every file is read before any message renders, like Python's
            // `_read_dispatch_files`, so a bad file fails the effect first.
            let mut files: Vec<Option<String>> = Vec::with_capacity(messages.len());
            let mut records = Vec::new();
            for (index, message) in messages.iter().enumerate() {
                match &message.file {
                    Some(source) => {
                        let field = format!("messages[{index}].content");
                        let (text, record) = read_dispatch_file(source, root, &field, prompt_name)?;
                        files.push(Some(text));
                        records.push(record);
                    }
                    None => files.push(None),
                }
            }
            let mut rendered = Vec::with_capacity(messages.len());
            let mut flattened = Vec::with_capacity(messages.len());
            for (index, message) in messages.iter().enumerate() {
                let content = match files[index].take() {
                    Some(text) => text,
                    None => {
                        let label = format!("messages[{index}].content");
                        crate::compose::render_with_composition(
                            &message.content.source,
                            root,
                            run_ctx.declared_prompts,
                            run_ctx.effect_names,
                            &label,
                            false,
                        )?
                    }
                };
                flattened.push(format!("{}: {content}", role_str(message.role)));
                rendered.push((message.role, content));
            }
            Ok((rendered, flattened.join("\n\n"), records))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Limiter;
    use crate::adapter::AdapterRegistry;
    use electricity_config::ComplexitySettings;
    use electricity_tools::ToolRegistry;
    use std::collections::BTreeSet;
    use std::path::Path;

    /// A bare-minimum [`RunContext`] -- mirrors `electricity_vm::lib`'s
    /// own `execute_root_runs_an_empty_document_to_completion` test
    /// helper, built fresh here since these helpers (`build_attempts`,
    /// `attempt_timeout`, ...) are module-private.
    fn test_run_ctx<'a>(
        registry: &'a ToolRegistry,
        limiter: &'a Limiter,
        runtime_config: &'a Value,
        complexity: &'a ComplexitySettings,
        declared_prompts: &'a indexmap::IndexMap<String, String>,
        effect_names: &'a BTreeSet<String>,
        adapters: &'a AdapterRegistry,
    ) -> RunContext<'a> {
        RunContext {
            registry,
            limiter,
            model: "m",
            adapter: "_noop",
            runtime_config,
            dry_run: false,
            armed: false,
            adapters,
            default_adapter: Rc::new(crate::adapter::NoopAdapter),
            model_locked: false,
            adapter_timeout: Some(120.into()),
            complexity,
            decomposition_depth: 0,
            orchestration_dir: Path::new("."),
            declared_prompts,
            effect_names,
            supported: electricity_bytecode::Supported::m0(&[]),
        }
    }

    fn prompt_op() -> PromptOp {
        PromptOp {
            content: PromptContent::Template(electricity_bytecode::template::TemplateText::new(
                "",
                true,
                electricity_bytecode::template::Escape::None,
            )),
            prompt_type: PromptType::Text,
            schema: None,
            model: None,
            provider: None,
            provider_fallbacks: Vec::new(),
            routing_override: None,
            model_params: None,
            timeout_ms: None,
            deterministic: false,
            inputs: None,
            assets: Vec::new(),
            needs: Default::default(),
            retries: None,
            description: None,
            group: None,
            split_budget_tokens: None,
            split_enabled: None,
            split_max_parts: None,
            split_separator: None,
            split_merge_template: None,
        }
    }

    #[test]
    fn parse_provider_token_blank_is_the_runs_adapter() {
        assert_eq!(parse_provider_token("", "scripted"), ("scripted", ""));
        assert_eq!(parse_provider_token("   ", "scripted"), ("scripted", ""));
    }

    #[test]
    fn parse_provider_token_with_no_colon_names_no_model() {
        assert_eq!(parse_provider_token("other", "scripted"), ("other", ""));
    }

    #[test]
    fn parse_provider_token_splits_on_the_first_colon_and_strips_both_halves() {
        assert_eq!(parse_provider_token(" a : b ", "scripted"), ("a", "b"));
        // `a:` -- an empty model half names no model.
        assert_eq!(parse_provider_token("a:", "scripted"), ("a", ""));
        // A later colon (inside the model half) is kept, not split on.
        assert_eq!(parse_provider_token("a:b:c", "scripted"), ("a", "b:c"));
    }

    #[test]
    fn parse_provider_token_never_lowercases_the_adapter_half() {
        assert_eq!(
            parse_provider_token("Scripted:M2", "scripted"),
            ("Scripted", "M2")
        );
    }

    /// [`build_attempts`] for a run whose model `m` somebody chose.
    fn chosen_attempts(op: &PromptOp) -> Vec<(String, String)> {
        build_attempts(op, "m", None, "scripted", "m", &Value::None)
            .into_iter()
            .map(|attempt| (attempt.adapter, attempt.model))
            .collect()
    }

    #[test]
    fn build_attempts_gives_each_adapter_its_own_default_when_nobody_chose() {
        let mut runtime = Dict::new();
        runtime.insert(
            key(default_models::UNCHOSEN_MODEL_KEY),
            Value::from("llama3.1:8b"),
        );
        let mut op = prompt_op();
        op.provider = Some("groq".to_string());
        op.provider_fallbacks = vec!["claude_code".to_string(), "xai:mine".to_string()];
        let attempts = build_attempts(
            &op,
            "llama3.1:8b",
            Some("llama3.1:8b"),
            "ollama",
            "llama3.1:8b",
            &Value::Dict(runtime),
        );
        let attempt = |adapter: &str, model: &str, model_is_built_in| Attempt {
            adapter: adapter.to_string(),
            model: model.to_string(),
            model_is_built_in,
        };
        assert_eq!(
            attempts,
            vec![
                attempt("groq", default_models::built_in_default("groq"), true),
                attempt("ollama", "llama3.1:8b", false),
                attempt("claude_code", "", false),
                attempt("xai", "mine", false),
            ]
        );
    }

    #[test]
    fn build_attempts_inserts_provider_at_the_front() {
        let mut op = prompt_op();
        op.provider = Some("scripted:other".to_string());
        assert_eq!(
            chosen_attempts(&op),
            vec![
                ("scripted".to_string(), "other".to_string()),
                ("scripted".to_string(), "m".to_string()),
            ]
        );
    }

    #[test]
    fn build_attempts_appends_fallbacks_after_the_default() {
        let mut op = prompt_op();
        op.provider_fallbacks = vec!["scripted:m2".to_string(), "scripted:m3".to_string()];
        assert_eq!(
            chosen_attempts(&op),
            vec![
                ("scripted".to_string(), "m".to_string()),
                ("scripted".to_string(), "m2".to_string()),
                ("scripted".to_string(), "m3".to_string()),
            ]
        );
    }

    #[test]
    fn build_attempts_dedupes_exact_pairs_keeping_the_first_occurrence() {
        let mut op = prompt_op();
        op.provider = Some("scripted:m".to_string());
        op.provider_fallbacks = vec!["scripted:m".to_string(), "scripted:m2".to_string()];
        // `provider:` duplicates the (default adapter, default model)
        // pair build_attempts starts from -- kept once, at the front.
        assert_eq!(
            chosen_attempts(&op),
            vec![
                ("scripted".to_string(), "m".to_string()),
                ("scripted".to_string(), "m2".to_string()),
            ]
        );
    }

    fn of_the_prompt(seconds: u32) -> Option<SetTimeout> {
        Some(SetTimeout {
            seconds,
            setting: Some("the prompt's `timeout_ms`".to_string()),
        })
    }

    #[test]
    fn a_prompts_limit_is_what_somebody_set_and_none_when_nobody_did() {
        let registry = ToolRegistry::new();
        let limiter = Limiter::new();
        let runtime_config =
            electricity_json::loads(r#"{"adapters": {"a": {"timeout_seconds": 60}}}"#).unwrap();
        let complexity = ComplexitySettings::default();
        let declared_prompts = indexmap::IndexMap::new();
        let effect_names = BTreeSet::new();
        let adapters = AdapterRegistry::new();
        let mut run_ctx = test_run_ctx(
            &registry,
            &limiter,
            &runtime_config,
            &complexity,
            &declared_prompts,
            &effect_names,
            &adapters,
        );
        run_ctx.adapter_timeout = None;
        let own = SetTimeout {
            seconds: 60,
            setting: Some("`runtime.adapters.a.timeout_seconds`".to_string()),
        };
        assert_eq!(attempt_timeout("b", None, &run_ctx), None);
        assert_eq!(
            attempt_timeout("b", Some(300_000), &run_ctx),
            of_the_prompt(300)
        );
        assert_eq!(attempt_timeout("a", Some(300_000), &run_ctx), Some(own));
        assert_eq!(
            attempt_timeout("a", Some(60_000), &run_ctx),
            of_the_prompt(60)
        );
    }

    #[test]
    fn attempt_timeout_with_no_timeout_ms_is_the_adapter_budget() {
        let registry = ToolRegistry::new();
        let limiter = Limiter::new();
        let runtime_config = Value::None;
        let complexity = ComplexitySettings::default();
        let declared_prompts = indexmap::IndexMap::new();
        let effect_names = BTreeSet::new();
        let adapters = AdapterRegistry::new();
        let run_ctx = test_run_ctx(
            &registry,
            &limiter,
            &runtime_config,
            &complexity,
            &declared_prompts,
            &effect_names,
            &adapters,
        );
        assert_eq!(
            attempt_timeout("scripted", None, &run_ctx),
            Some(120.into())
        );
        // `0` is "unset", same as `None` (`_attempt_timeout_seconds`'s
        // own `if timeout_ms` truthiness check).
        assert_eq!(
            attempt_timeout("scripted", Some(0), &run_ctx),
            Some(120.into())
        );
    }

    #[test]
    fn attempt_timeout_rounds_up_and_caps_at_the_adapter_budget() {
        let registry = ToolRegistry::new();
        let limiter = Limiter::new();
        let runtime_config = Value::None;
        let complexity = ComplexitySettings::default();
        let declared_prompts = indexmap::IndexMap::new();
        let effect_names = BTreeSet::new();
        let adapters = AdapterRegistry::new();
        let run_ctx = test_run_ctx(
            &registry,
            &limiter,
            &runtime_config,
            &complexity,
            &declared_prompts,
            &effect_names,
            &adapters,
        );
        // 1ms still rounds up to at least one second.
        assert_eq!(
            attempt_timeout("scripted", Some(1), &run_ctx),
            of_the_prompt(1)
        );
        // 1500ms -> 2s, under the 120s adapter budget.
        assert_eq!(
            attempt_timeout("scripted", Some(1500), &run_ctx),
            of_the_prompt(2)
        );
        assert_eq!(
            attempt_timeout("scripted", Some(121_000), &run_ctx),
            Some(120.into())
        );
    }

    #[test]
    fn attempt_timeout_with_a_negative_timeout_ms_floors_to_one_second() {
        let registry = ToolRegistry::new();
        let limiter = Limiter::new();
        let runtime_config = Value::None;
        let complexity = ComplexitySettings::default();
        let declared_prompts = indexmap::IndexMap::new();
        let effect_names = BTreeSet::new();
        let adapters = AdapterRegistry::new();
        let run_ctx = test_run_ctx(
            &registry,
            &limiter,
            &runtime_config,
            &complexity,
            &declared_prompts,
            &effect_names,
            &adapters,
        );
        // A negative `timeout_ms` is still truthy in cof (issue #536).
        assert_eq!(
            attempt_timeout("scripted", Some(-5000), &run_ctx),
            of_the_prompt(1)
        );
    }

    #[test]
    fn cap_reply_text_leaves_a_short_reply_untouched() {
        assert_eq!(cap_reply_text("hello"), "hello");
    }

    #[test]
    fn cap_reply_text_truncates_by_code_points_not_bytes() {
        let text: String = "é".repeat(2001);
        let capped = cap_reply_text(&text);
        assert!(capped.ends_with("... [truncated, 2001 chars total]"));
        let (prefix, _) = capped.split_once("...").unwrap();
        assert_eq!(prefix.chars().count(), 2000);
    }

    #[test]
    fn truthy_schema_treats_an_empty_dict_as_none() {
        assert_eq!(truthy_schema(&None), None);
        assert_eq!(truthy_schema(&Some(Value::Dict(Dict::new()))), None);
        let mut non_empty = Dict::new();
        non_empty.insert(key("type"), Value::Str("object".to_string()));
        let schema = Value::Dict(non_empty);
        assert_eq!(truthy_schema(&Some(schema.clone())), Some(&schema));
    }

    /// Issue #660: `finish_failure`'s top-level fields come from the last
    /// attempt only at the attempts-exhausted call site -- every other
    /// call site's `attempts_meta` can be a stale earlier pass's chain
    /// (a timeout-resolve or limiter failure on a retry pass, an
    /// allowlist denial), whose own error is not an attempt failure at
    /// all and must not borrow that chain's fields.
    #[test]
    fn finish_failure_only_reads_the_last_attempt_when_it_ended_the_effect() {
        use crate::observer::NullObserver;

        let stale_attempt = AttemptEntry {
            adapter: "scripted".to_string(),
            model: "m".to_string(),
            status: "failed",
            error: Some("pass 0 failure".to_string()),
            tokens_sent: None,
            tokens_received: None,
            tokens_cached_in: None,
            tokens_cache_write: None,
            error_code: Some("bad_request".to_string()),
            http_status: Some(400),
            raw_reply: None,
        }
        .into_value();

        let op = Op {
            path: EffectPath::root(),
            name: Some("ask".to_string()),
            kind: electricity_bytecode::NodeKind::Leaf(Box::new(
                electricity_bytecode::LeafKind::Prompt(prompt_op()),
            )),
            on_error: OnError::Continue,
            labels: None,
            enabled: true,
            resume_mode: electricity_bytecode::ResumeMode::Continue,
            label: None,
        };

        // Not the attempts-exhausted call site: a later pass's own error
        // (a timeout-resolve failure, say) ended the effect, with the
        // *previous* pass's chain passed in only for `fallback_attempts`'
        // own sake.
        let store = Store::new();
        let effect_node = store.ensure_dict(&store.root, key("ask")).unwrap();
        let meta_node = store.ensure_dict(&effect_node, key("meta")).unwrap();
        finish_failure(
            &store,
            &meta_node,
            &effect_node,
            &op,
            &EffectPath::root(),
            0,
            &NullObserver,
            Value::Str("attempt-1-start".to_string()),
            vec![stale_attempt.clone()],
            1,
            "timeout_ms reference vanished".to_string(),
            electricity_tools::PyExc::ValueError,
            electricity_tools::ErrorCause::None,
            false,
            vec![
                AttemptEntry {
                    adapter: "scripted".to_string(),
                    model: "m".to_string(),
                    status: "failed",
                    error: Some("pass 0 failure".to_string()),
                    tokens_sent: None,
                    tokens_received: None,
                    tokens_cached_in: None,
                    tokens_cache_write: None,
                    error_code: None,
                    http_status: None,
                    raw_reply: None,
                }
                .into_value(),
            ],
            None,
        )
        .unwrap();
        let meta = store.snapshot(&meta_node);
        let dict = meta.as_dict().unwrap();
        assert_eq!(dict.get(&key("error_code")), None);
        assert_eq!(dict.get(&key("http_status")), None);
        // Not the attempts-exhausted call site, so no chain of its own --
        // this attempt (index 1) gets its own entry appended, not the
        // earlier attempt's (index 0) re-dated (#668).
        let attempts = dict.get(&key("attempts")).and_then(Value::as_list).unwrap();
        assert_eq!(attempts.len(), 2);
        let second = attempts[1].as_dict().unwrap();
        assert_eq!(
            second.get(&key("created_at")),
            Some(&Value::Str("attempt-1-start".to_string()))
        );
        assert_eq!(
            second.get(&key("error")),
            Some(&Value::Str("timeout_ms reference vanished".to_string()))
        );
        assert_eq!(
            second.get(&key("fallback_attempts")),
            Some(&Value::List(Vec::new()))
        );

        // The attempts-exhausted call site: the same chain, now read as
        // this pass's own attempts that actually ended the effect.
        let store = Store::new();
        let effect_node = store.ensure_dict(&store.root, key("ask")).unwrap();
        let meta_node = store.ensure_dict(&effect_node, key("meta")).unwrap();
        finish_failure(
            &store,
            &meta_node,
            &effect_node,
            &op,
            &EffectPath::root(),
            0,
            &NullObserver,
            Value::None,
            vec![stale_attempt],
            0,
            "All adapter attempts failed".to_string(),
            electricity_tools::PyExc::RuntimeError,
            electricity_tools::ErrorCause::None,
            true,
            Vec::new(),
            None,
        )
        .unwrap();
        let meta = store.snapshot(&meta_node);
        let dict = meta.as_dict().unwrap();
        assert_eq!(
            dict.get(&key("error_code")),
            Some(&Value::Str("bad_request".to_string()))
        );
        assert_eq!(dict.get(&key("http_status")), Some(&Value::from(400i64)));
    }

    // Issue #887: a pending `meta.live` update must be published when the
    // one-second interval is up, whether or not another delta arrives --
    // the wait that publishes it is re-armed whenever one becomes
    // pending, never a fixed delay computed once when there was nothing
    // to flush yet.

    fn live_chars(store: &Store, name: &str) -> Option<i64> {
        let snapshot = store.snapshot(&store.root);
        let live = snapshot
            .as_dict()?
            .get(&key(name))?
            .as_dict()?
            .get(&key("meta"))?
            .as_dict()?
            .get(&key("live"))?
            .as_dict()?;
        match live.get(&key("chars_received")) {
            Some(Value::Int(electricity_value::IntValue::Small(n))) => Some(*n),
            _ => None,
        }
    }

    fn has_live_key(store: &Store, name: &str) -> bool {
        let snapshot = store.snapshot(&store.root);
        snapshot
            .as_dict()
            .and_then(|root| root.get(&key(name)))
            .and_then(Value::as_dict)
            .and_then(|node| node.get(&key("meta")))
            .and_then(Value::as_dict)
            .is_some_and(|meta| meta.contains_key(&key("live")))
    }

    /// Every state write, as the `chars_received` the live state showed
    /// at that moment (`None` with no `live` key).
    struct RecordingObserver {
        store: Rc<Store>,
        history: std::cell::RefCell<Vec<Option<i64>>>,
    }
    impl RunObserver for RecordingObserver {
        fn write(&self) {
            self.history
                .borrow_mut()
                .push(live_chars(&self.store, "ask"));
        }
    }
    impl RecordingObserver {
        fn new(store: &Rc<Store>) -> Self {
            Self {
                store: Rc::clone(store),
                history: std::cell::RefCell::new(Vec::new()),
            }
        }

        /// The writes that showed a live state with characters in it.
        fn published(&self) -> Vec<i64> {
            self.history
                .borrow()
                .iter()
                .filter_map(|chars| chars.filter(|n| *n > 0))
                .collect()
        }
    }

    fn streaming_prompt_test_op() -> Op {
        Op {
            path: EffectPath::root(),
            name: Some("ask".to_string()),
            kind: electricity_bytecode::NodeKind::Leaf(Box::new(
                electricity_bytecode::LeafKind::Prompt(prompt_op()),
            )),
            on_error: OnError::Fail,
            labels: None,
            enabled: true,
            resume_mode: electricity_bytecode::ResumeMode::Continue,
            label: None,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn streaming_run_ctx<'a>(
        registry: &'a ToolRegistry,
        limiter: &'a Limiter,
        runtime_config: &'a Value,
        complexity: &'a ComplexitySettings,
        declared_prompts: &'a indexmap::IndexMap<String, String>,
        effect_names: &'a BTreeSet<String>,
        adapters: &'a AdapterRegistry,
        default_adapter: Rc<dyn crate::adapter::Adapter>,
    ) -> RunContext<'a> {
        RunContext {
            default_adapter,
            ..test_run_ctx(
                registry,
                limiter,
                runtime_config,
                complexity,
                declared_prompts,
                effect_names,
                adapters,
            )
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_pending_live_update_still_publishes_at_the_intervals_end_with_no_further_delta() {
        use crate::adapter::{
            Adapter, AdapterError, CallContext, CheckResult, GenerateOptions, GenerateProgress,
            GenerateResult,
        };
        use crate::observer::NullObserver;

        struct FakeAdapter {
            store: Rc<Store>,
        }

        #[async_trait::async_trait(?Send)]
        impl Adapter for FakeAdapter {
            fn name(&self) -> &str {
                "fake"
            }

            async fn generate(
                &self,
                _model: &str,
                _prompt: &str,
                _options: &GenerateOptions,
                call: &CallContext<'_>,
            ) -> Result<GenerateResult, AdapterError> {
                let on_progress = call
                    .on_progress
                    .expect("a streaming adapter always gets an on_progress callback");
                let delta = |text: &str| GenerateProgress {
                    delta_chars: text.len(),
                    delta_text: text.to_string(),
                    ..Default::default()
                };

                on_progress(delta("abcde"));
                assert_eq!(live_chars(&self.store, "ask"), Some(5));

                tokio::time::sleep(std::time::Duration::from_millis(300)).await;
                on_progress(delta("fghij"));
                // Throttled: the store still shows the first delta alone.
                assert_eq!(live_chars(&self.store, "ask"), Some(5));

                tokio::time::sleep(std::time::Duration::from_millis(300)).await;
                on_progress(delta("klmno"));
                assert_eq!(live_chars(&self.store, "ask"), Some(5));

                // Past the one-second interval, with no further delta: the
                // pending update (all three deltas) is published on its
                // own.
                tokio::time::sleep(std::time::Duration::from_millis(500)).await;
                assert_eq!(live_chars(&self.store, "ask"), Some(15));

                Ok(GenerateResult {
                    text: "abcdefghijklmno".to_string(),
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

            async fn check(&self) -> CheckResult {
                CheckResult::default()
            }

            fn streams(&self) -> bool {
                true
            }
        }

        let store = Rc::new(Store::new());
        let op = streaming_prompt_test_op();
        let registry = ToolRegistry::new();
        let limiter = Limiter::new();
        let runtime_config = Value::None;
        let complexity = ComplexitySettings::default();
        let declared_prompts = indexmap::IndexMap::new();
        let effect_names = BTreeSet::new();
        let adapters = AdapterRegistry::new();
        let run_ctx = streaming_run_ctx(
            &registry,
            &limiter,
            &runtime_config,
            &complexity,
            &declared_prompts,
            &effect_names,
            &adapters,
            Rc::new(FakeAdapter {
                store: Rc::clone(&store),
            }),
        );
        let token = CancellationToken::new();
        let ctx_chain: CtxChain = vec![CtxSource::Live(Rc::clone(&store.root))];

        execute_prompt(
            &op,
            &prompt_op(),
            &store,
            &store.root,
            &ctx_chain,
            &Frame::root(),
            &run_ctx,
            &NullObserver,
            &token,
        )
        .await
        .unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn a_steady_stream_of_deltas_still_publishes_once_per_interval_on_the_clock() {
        use crate::adapter::{
            Adapter, AdapterError, CallContext, CheckResult, GenerateOptions, GenerateProgress,
            GenerateResult,
        };

        struct FakeAdapter {
            store: Rc<Store>,
        }

        #[async_trait::async_trait(?Send)]
        impl Adapter for FakeAdapter {
            fn name(&self) -> &str {
                "fake"
            }

            async fn generate(
                &self,
                _model: &str,
                _prompt: &str,
                _options: &GenerateOptions,
                call: &CallContext<'_>,
            ) -> Result<GenerateResult, AdapterError> {
                let on_progress = call
                    .on_progress
                    .expect("a streaming adapter always gets an on_progress callback");
                let delta = |ch: &str| GenerateProgress {
                    delta_chars: 1,
                    delta_text: ch.to_string(),
                    ..Default::default()
                };

                on_progress(delta("a"));
                assert_eq!(live_chars(&self.store, "ask"), Some(1));
                for ch in ["b", "c", "d", "e"] {
                    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                    on_progress(delta(ch));
                }
                // Four deltas faster than the interval: still showing the
                // very first one, not the latest.
                assert_eq!(live_chars(&self.store, "ask"), Some(1));

                // Past the first interval's end, with no delta landing
                // exactly on it: the clock, not the next delta, published
                // what had accumulated by then.
                tokio::time::sleep(std::time::Duration::from_millis(250)).await;
                assert_eq!(live_chars(&self.store, "ask"), Some(5));

                on_progress(delta("f"));
                for ch in ["g", "h", "i", "j"] {
                    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                    on_progress(delta(ch));
                }
                assert_eq!(live_chars(&self.store, "ask"), Some(5));

                tokio::time::sleep(std::time::Duration::from_millis(250)).await;
                assert_eq!(live_chars(&self.store, "ask"), Some(10));

                Ok(GenerateResult {
                    text: "abcdefghij".to_string(),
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

            async fn check(&self) -> CheckResult {
                CheckResult::default()
            }

            fn streams(&self) -> bool {
                true
            }
        }

        let store = Rc::new(Store::new());
        let op = streaming_prompt_test_op();
        let registry = ToolRegistry::new();
        let limiter = Limiter::new();
        let runtime_config = Value::None;
        let complexity = ComplexitySettings::default();
        let declared_prompts = indexmap::IndexMap::new();
        let effect_names = BTreeSet::new();
        let adapters = AdapterRegistry::new();
        let run_ctx = streaming_run_ctx(
            &registry,
            &limiter,
            &runtime_config,
            &complexity,
            &declared_prompts,
            &effect_names,
            &adapters,
            Rc::new(FakeAdapter {
                store: Rc::clone(&store),
            }),
        );
        let token = CancellationToken::new();
        let ctx_chain: CtxChain = vec![CtxSource::Live(Rc::clone(&store.root))];
        let observer = RecordingObserver::new(&store);

        execute_prompt(
            &op,
            &prompt_op(),
            &store,
            &store.root,
            &ctx_chain,
            &Frame::root(),
            &run_ctx,
            &observer,
            &token,
        )
        .await
        .unwrap();

        // The first delta at once, then one publish per interval: never
        // one per delta, and never two for one interval.
        assert_eq!(observer.published(), vec![1, 5, 10]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_pending_live_update_is_flushed_before_meta_live_is_cleared_at_the_calls_end() {
        use crate::adapter::{
            Adapter, AdapterError, CallContext, CheckResult, GenerateOptions, GenerateProgress,
            GenerateResult,
        };

        struct FakeAdapter;

        #[async_trait::async_trait(?Send)]
        impl Adapter for FakeAdapter {
            fn name(&self) -> &str {
                "fake"
            }

            async fn generate(
                &self,
                _model: &str,
                _prompt: &str,
                _options: &GenerateOptions,
                call: &CallContext<'_>,
            ) -> Result<GenerateResult, AdapterError> {
                let on_progress = call
                    .on_progress
                    .expect("a streaming adapter always gets an on_progress callback");
                on_progress(GenerateProgress {
                    delta_chars: 1,
                    delta_text: "a".to_string(),
                    ..Default::default()
                });
                tokio::time::sleep(std::time::Duration::from_millis(300)).await;
                on_progress(GenerateProgress {
                    delta_chars: 1,
                    delta_text: "b".to_string(),
                    ..Default::default()
                });
                // The call ends here, well inside the throttle window,
                // with the second delta still pending.
                Ok(GenerateResult {
                    text: "ab".to_string(),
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

            async fn check(&self) -> CheckResult {
                CheckResult::default()
            }

            fn streams(&self) -> bool {
                true
            }
        }

        let store = Rc::new(Store::new());
        let op = streaming_prompt_test_op();
        let registry = ToolRegistry::new();
        let limiter = Limiter::new();
        let runtime_config = Value::None;
        let complexity = ComplexitySettings::default();
        let declared_prompts = indexmap::IndexMap::new();
        let effect_names = BTreeSet::new();
        let adapters = AdapterRegistry::new();
        let run_ctx = streaming_run_ctx(
            &registry,
            &limiter,
            &runtime_config,
            &complexity,
            &declared_prompts,
            &effect_names,
            &adapters,
            Rc::new(FakeAdapter),
        );
        let token = CancellationToken::new();
        let ctx_chain: CtxChain = vec![CtxSource::Live(Rc::clone(&store.root))];
        let observer = RecordingObserver::new(&store);

        execute_prompt(
            &op,
            &prompt_op(),
            &store,
            &store.root,
            &ctx_chain,
            &Frame::root(),
            &run_ctx,
            &observer,
            &token,
        )
        .await
        .unwrap();

        assert!(observer.history.borrow().contains(&Some(2)));
        assert!(!has_live_key(&store, "ask"));
    }

    #[tokio::test(start_paused = true)]
    async fn a_cancellation_with_a_live_update_pending_returns_at_once_and_leaves_no_live_key() {
        use crate::adapter::{
            Adapter, AdapterError, CallContext, CheckResult, GenerateOptions, GenerateProgress,
            GenerateResult,
        };

        struct FakeAdapter;

        #[async_trait::async_trait(?Send)]
        impl Adapter for FakeAdapter {
            fn name(&self) -> &str {
                "fake"
            }

            async fn generate(
                &self,
                _model: &str,
                _prompt: &str,
                _options: &GenerateOptions,
                call: &CallContext<'_>,
            ) -> Result<GenerateResult, AdapterError> {
                let on_progress = call
                    .on_progress
                    .expect("a streaming adapter always gets an on_progress callback");
                on_progress(GenerateProgress {
                    delta_chars: 1,
                    delta_text: "a".to_string(),
                    ..Default::default()
                });
                tokio::time::sleep(std::time::Duration::from_millis(300)).await;
                on_progress(GenerateProgress {
                    delta_chars: 1,
                    delta_text: "b".to_string(),
                    ..Default::default()
                });
                // An update is now pending (due a further 700 ms out);
                // cancel before it is ever published.
                call.token.request(2);
                tokio::task::yield_now().await;
                std::future::pending::<()>().await;
                unreachable!("the cancellation branch must win first")
            }

            async fn check(&self) -> CheckResult {
                CheckResult::default()
            }

            fn streams(&self) -> bool {
                true
            }
        }

        let store = Rc::new(Store::new());
        let op = streaming_prompt_test_op();
        let registry = ToolRegistry::new();
        let limiter = Limiter::new();
        let runtime_config = Value::None;
        let complexity = ComplexitySettings::default();
        let declared_prompts = indexmap::IndexMap::new();
        let effect_names = BTreeSet::new();
        let adapters = AdapterRegistry::new();
        let run_ctx = streaming_run_ctx(
            &registry,
            &limiter,
            &runtime_config,
            &complexity,
            &declared_prompts,
            &effect_names,
            &adapters,
            Rc::new(FakeAdapter),
        );
        let token = CancellationToken::new();
        let ctx_chain: CtxChain = vec![CtxSource::Live(Rc::clone(&store.root))];
        let observer = RecordingObserver::new(&store);
        let started = tokio::time::Instant::now();

        let err = execute_prompt(
            &op,
            &prompt_op(),
            &store,
            &store.root,
            &ctx_chain,
            &Frame::root(),
            &run_ctx,
            &observer,
            &token,
        )
        .await
        .unwrap_err();

        assert_eq!(err, VmError::Cancelled);
        assert_eq!(started.elapsed(), std::time::Duration::from_millis(300));
        // The update that was pending went out before `live` was removed.
        assert_eq!(observer.published(), vec![1, 2]);
        assert!(!has_live_key(&store, "ask"));
    }
}
