//! The model-adapter seam (issue #449, item 4) --
//! `adapters/base.py`/`adapters/factory.py`, ported. The trait lives in
//! this crate, not `electricity-adapters`, following DESIGN.md §2's own
//! dependency direction: the VM defines the trait boundary, and the
//! crate that implements concrete adapters (`electricity-adapters`)
//! depends on this one, never the reverse.
//!
//! [`Adapter`] itself has no stub implementor in this crate -- every
//! concrete adapter (the Rust `scripted` adapter, `host_claude`'s
//! registration stub, the real providers) lives in `electricity-adapters`.
//! [`AdapterRegistry`] holds *builders* (one per adapter name), not
//! instances, because a non-default adapter is built fresh for every
//! attempt (`adapters/factory.py::build_adapter`'s own per-call
//! semantics, mirrored by [`AdapterRegistry::build`]) -- its own reply
//! queue (the scripted adapter) or per-call state must restart each
//! time, exactly as it would under Python's own `_resolve_adapter`
//! (`core/prompt.py`).

use async_trait::async_trait;
use electricity_bytecode::{EffectPath, OwnNames};
use electricity_value::Value;
use std::collections::{BTreeSet, HashMap};
use std::fmt;

use crate::CancellationToken;
use crate::retry::RetryInfo;

/// `preflight.py::CheckResult`, mirrored here rather than reused from
/// `electricity-tools` -- this crate must not depend on that crate
/// (DESIGN.md §2's dependency direction: tools/adapters depend on vm,
/// never the reverse), so the two small structs stay independent
/// copies of the same Python shape instead of sharing a type.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CheckResult {
    pub ok: bool,
    pub missing: Vec<String>,
    pub message: Option<String>,
}

/// One rendered conversation turn (`adapters/base.py::ChatMessage`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatMessage {
    /// `system | user | assistant | tool`.
    pub role: String,
    pub content: String,
}

/// An image for a vision model (`adapters/base.py::ImageInput`) --
/// exactly one of *data*/*url* is set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageInput {
    pub data: Option<Vec<u8>>,
    pub media_type: Option<String>,
    pub url: Option<String>,
}

/// One delta of a streamed reply, handed to a streaming adapter's own
/// `on_progress` callback (`adapters/base.py::GenerateProgress`, field
/// for field). `delta_count` is always `1` (one call per provider
/// chunk). `tokens_sent`/`tokens_received` are the provider's own
/// exact figures once it has reported them on this call (Anthropic's
/// `message_start` reports `tokens_sent` before any text arrives;
/// every streaming protocol reports `tokens_received` only on its
/// final event) -- `None` until then.
#[derive(Debug, Clone, PartialEq)]
pub struct GenerateProgress {
    pub delta_chars: usize,
    pub delta_count: u32,
    pub tokens_sent: Option<i64>,
    pub tokens_received: Option<i64>,
    /// The characters this delta actually added (`""` for a delta that
    /// carries no text, e.g. Anthropic's own `message_start`) --
    /// `adapters/base.py::GenerateProgress.delta_text` (issue #856).
    /// Never put in `--events`' own `progress` line.
    pub delta_text: String,
    /// `adapters/base.py::GenerateProgress.kind` -- `None` (the
    /// default) means either "this protocol has no separate thinking
    /// channel" or "not text".
    pub kind: Option<DeltaKind>,
}

/// `adapters/base.py::GenerateProgress.kind`'s two values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeltaKind {
    Text,
    Thinking,
}

impl Default for GenerateProgress {
    fn default() -> Self {
        GenerateProgress {
            delta_chars: 0,
            delta_count: 1,
            tokens_sent: None,
            tokens_received: None,
            delta_text: String::new(),
            kind: None,
        }
    }
}

/// Per-call generation settings a `prompt` effect hands its adapter
/// (`adapters/base.py::GenerateOptions`, field for field). Streaming's
/// own progress callback is not one of these fields -- see
/// [`CallContext::on_progress`] -- since it is borrowed for the one
/// call rather than owned data a cloned/compared `GenerateOptions`
/// would need to carry.
#[derive(Debug, Clone, PartialEq)]
pub struct GenerateOptions {
    pub temperature: Option<f64>,
    pub max_tokens: Option<i64>,
    pub stop: Vec<String>,
    /// Every other key of the effect's `params:`, raw -- goes to the
    /// provider unchanged, in whatever slot its own API keeps them.
    pub params: Value,
    pub deterministic: bool,
    /// Whether `temperature` is the 0 that `deterministic` adds: an adapter
    /// leaves that one out for a model that refuses it, and never one the
    /// document set.
    pub temperature_is_from_deterministic: bool,
    pub messages: Vec<ChatMessage>,
    pub images: Vec<ImageInput>,
    pub json_schema: Option<Value>,
}

impl Default for GenerateOptions {
    fn default() -> Self {
        GenerateOptions {
            temperature: None,
            max_tokens: None,
            stop: Vec::new(),
            params: Value::None,
            deterministic: false,
            temperature_is_from_deterministic: false,
            messages: Vec::new(),
            images: Vec::new(),
            json_schema: None,
        }
    }
}

/// What a successful [`Adapter::generate`] call reports
/// (`adapters/base.py::GenerateResult`, field for field).
#[derive(Debug, Clone, PartialEq)]
pub struct GenerateResult {
    pub text: String,
    pub raw: Value,
    pub tokens_sent: Option<i64>,
    pub tokens_received: Option<i64>,
    /// Input tokens the provider read from its own cache / wrote to it,
    /// each set only when the provider's reply carries that count (even
    /// when it is 0) -- `None` otherwise, never a placeholder zero.
    /// `tokens_sent` already counts both either way (#627).
    pub tokens_cached_in: Option<i64>,
    pub tokens_cache_write: Option<i64>,
    pub finish_reason: Option<String>,
    pub warnings: Vec<String>,
    pub cost_usd: Option<f64>,
    /// The sources of the answer, `{title, url, ...}` each, in the order
    /// the text refers to them: empty when a provider that can search
    /// didn't, `None` for one that reports no sources.
    pub citations: Option<Vec<Value>>,
}

impl GenerateResult {
    /// An answer of which nothing but its *text* is known.
    pub fn new(text: impl Into<String>) -> Self {
        GenerateResult {
            text: text.into(),
            raw: Value::Dict(Default::default()),
            tokens_sent: None,
            tokens_received: None,
            tokens_cached_in: None,
            tokens_cache_write: None,
            finish_reason: None,
            warnings: Vec::new(),
            cost_usd: None,
            citations: None,
        }
    }
}

/// What [`Adapter::generate`] needs beyond *model*/*prompt*/*options*
/// (issue #449) -- replaces Python's `core.effect_identity.
/// current_call_path` contextvar with an explicit argument, since this
/// VM has no thread-local/contextvar-equivalent of its own. *path* is
/// the effect's own **concretized** [`EffectPath`] (loop passes
/// resolved to their real index, DESIGN.md's own `concretize`) -- the
/// scripted adapter's own reply-queue key (issue #449 item
/// 4; `adapters/scripted.py`).
pub struct CallContext<'a> {
    pub path: &'a EffectPath,
    /// The limit that somebody set for the whole call. `None` when nobody
    /// did: the adapter's own limits hold then (issue #1164).
    pub timeout: Option<SetTimeout>,
    pub token: &'a CancellationToken,
    /// Called once per chunk a streaming adapter reads from its
    /// provider (`adapters/base.py::GenerateOptions.on_progress`,
    /// ported here rather than onto [`GenerateOptions`] itself: this
    /// callback is borrowed for the one call, never owned/cloned/
    /// compared data a [`GenerateOptions`] value would need to
    /// carry). An adapter that does not stream a given call never
    /// calls it; `None` for a call with no live-progress bookkeeping
    /// at all (every non-prompt call site).
    pub on_progress: Option<&'a dyn Fn(GenerateProgress)>,
}

/// What ends a call to a model that takes too long, for `meta.live.limit`.
#[derive(Debug, Clone, PartialEq)]
pub enum CallLimit {
    /// Seconds for the whole call, and the setting they come from, if somebody set them.
    Whole {
        seconds: f64,
        set_by: Option<String>,
    },
    /// Seconds without anything from the server or the program, before the first byte and after it.
    Silence { first_byte: f64, between: f64 },
}

impl CallLimit {
    /// `reply_limit.py::ReplyLimit.as_live`.
    pub(crate) fn as_live(&self) -> Value {
        let mut told = electricity_value::Dict::new();
        let mut tell = |name: &str, value: Value| {
            told.insert(Value::Str(name.to_string()), value);
        };
        match self {
            CallLimit::Whole { seconds, set_by } => {
                tell("whole_s", number(*seconds));
                if let Some(setting) = set_by {
                    tell("set_by", Value::Str(setting.clone()));
                }
            }
            CallLimit::Silence {
                first_byte,
                between,
            } => {
                tell("first_byte_s", number(*first_byte));
                tell("silence_s", number(*between));
            }
        }
        Value::Dict(told)
    }
}

fn number(seconds: f64) -> Value {
    if seconds.fract() == 0.0 {
        Value::from(seconds as i64)
    } else {
        Value::Float(seconds)
    }
}

/// A failed [`Adapter::generate`]/[`Adapter::check`]/registry build --
/// `adapters/_retry.py::AdapterCallError`'s own shape (a message plus a
/// [`RetryInfo`]), widened with a Python exception class name for the
/// same reason [`electricity_tools::PyExc`] exists on the tool side.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdapterError {
    pub message: String,
    pub retry: RetryInfo,
    pub py_class: PyExc,
}

/// The one canonical Python-exception-class enum
/// (`electricity_value::pycompat::PyExc`'s own doc comment) -- this
/// module used to keep its own 5-variant copy, justified by a
/// dependency-direction rule that doesn't actually hold here: this
/// crate (`electricity-vm`) already depends on `electricity-tools`
/// (PR #454).
pub use electricity_tools::PyExc;

pub use electricity_config::SetTimeout;

impl fmt::Display for AdapterError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.message)
    }
}

impl std::error::Error for AdapterError {}

/// `adapters/base.py::Adapter` (the `Protocol`), plus the three
/// optional hooks (`check`/`list_models`/`accepts_images`) folded
/// directly into the trait -- unlike Python's own structural-typing
/// shim (`call_check`/`call_list_models`), every Rust [`Adapter`]
/// implementor provides all of them; one that genuinely has nothing
/// useful to report for `check`/`list_models` returns an always-ready
/// [`CheckResult`]/an empty list, matching what Python's own shim
/// falls back to for an adapter missing the hook entirely.
#[async_trait(?Send)]
pub trait Adapter {
    fn name(&self) -> &str;

    async fn generate(
        &self,
        model: &str,
        prompt: &str,
        options: &GenerateOptions,
        call: &CallContext<'_>,
    ) -> Result<GenerateResult, AdapterError>;

    /// `preflight.py`'s own per-adapter readiness probe -- `async`
    /// (PR #454: `ollama.py`'s own `check()`
    /// probes the daemon over the network, `adapters/ollama.py:220-`,
    /// so a synchronous signature here would have forced porting that
    /// adapter to widen this trait's own "final and complete" method).
    async fn check(&self) -> CheckResult;

    /// `adapters.models.call_list_models`'s own fallback -- `[]` for an
    /// adapter that can't list models (most of them; only a handful of
    /// Python adapters implement this hook at all).
    fn list_models(&self) -> Vec<String> {
        Vec::new()
    }

    /// The environment variable with its key (`api_key_env` in Python), or None for an
    /// adapter without one.
    fn key_variable(&self) -> Option<&str> {
        None
    }

    /// Whether this adapter accepts image inputs at all --
    /// `image_asset_warnings` (`runtime_shim.py:1610-1640`) warns once
    /// per run when a prompt attaches
    /// an image to an adapter that can't use it. `false` for every
    /// adapter that doesn't override this -- the common case; only a
    /// handful of Python adapters accept images at all.
    fn accepts_images(&self) -> bool {
        false
    }

    /// Whether this adapter instance sends `stream: true` and calls
    /// [`CallContext::on_progress`] (`getattr(adapter, "streams",
    /// False) is True` in Python, read off a config-built boolean
    /// field rather than a trait default any struct literal might
    /// accidentally pick up via `..Default::default()`): `false` for
    /// every adapter that doesn't override this -- most of them;
    /// only `ollama`/`openai`/`anthropic`/the OpenAI-compatible family/
    /// `scripted`/`pi`/`claude_code` ever stream.
    fn streams(&self) -> bool {
        false
    }

    /// What ends a call that takes too long: what [`Adapter::generate`]
    /// goes by for the same *timeout* (`adapters/base.py::adapter_reply_limit`).
    /// `None` for an adapter that can't say.
    fn call_limit(&self, _timeout: Option<&SetTimeout>) -> Option<CallLimit> {
        None
    }

    /// Whether this adapter's own event stream tells a thinking delta
    /// from a text one (`getattr(adapter, "distinguishes_thinking",
    /// False) is True` in Python, issues #856, #868) -- `false` for
    /// every adapter that doesn't override this.
    fn distinguishes_thinking(&self) -> bool {
        false
    }
}

/// The default-adapter placeholder for a run with no real adapter
/// configured -- the [`Adapter`] counterpart to the `adapter: &str`
/// `"_noop"` sentinel [`crate::RunContext`] already carries forward
/// from M0-H (that field's own doc comment). [`NoopAdapter::generate`]
/// is never actually reachable in M0 (every `prompt` effect is refused
/// before a run starts), so it reports [`AdapterError`] rather than a
/// fake success, same as every other M1-A stub.
pub struct NoopAdapter;

#[async_trait(?Send)]
impl Adapter for NoopAdapter {
    fn name(&self) -> &str {
        "_noop"
    }

    async fn generate(
        &self,
        _model: &str,
        _prompt: &str,
        _options: &GenerateOptions,
        _call: &CallContext<'_>,
    ) -> Result<GenerateResult, AdapterError> {
        Err(AdapterError {
            message: "_noop adapter: no real adapter is configured for this run".to_string(),
            retry: RetryInfo::not_retryable(),
            py_class: PyExc::RuntimeError,
        })
    }

    async fn check(&self) -> CheckResult {
        CheckResult {
            ok: true,
            ..Default::default()
        }
    }
}

/// A builder: the name the built instance should report (its own
/// registry name, or an alias's) and `runtime.adapters.<name>`'s own
/// config slice in, a fresh [`Adapter`] instance out --
/// `adapters/factory.py`'s own per-adapter builder callables,
/// registered under their canonical lower-case name. Every builder
/// takes a name now (#656: any registered adapter except
/// `host_claude` can be an alias's target), not only `claude_code`/
/// `pi`'s own.
pub type AdapterBuilder = Box<dyn Fn(&str, &Value) -> Result<Box<dyn Adapter>, AdapterError>>;

/// `adapters/factory.py::ADAPTER_REGISTRY` plus `build_adapter`, ported
/// -- a name -> builder lookup, built fresh per call
/// ([`AdapterRegistry::build`]) rather than holding long-lived
/// instances, so a non-default adapter (`core/prompt.py::_resolve_adapter`)
/// restarts any per-call state (a scripted adapter's reply queue) every
/// attempt, exactly as Python's own `build_adapter` call does.
#[derive(Default)]
pub struct AdapterRegistry {
    builders: HashMap<String, AdapterBuilder>,
}

/// `runtime.adapters.<name>` as a dict, when it is one.
fn adapter_entry<'a>(runtime_config: &'a Value, name: &str) -> Option<&'a electricity_value::Dict> {
    runtime_config
        .as_dict()?
        .get(&Value::Str("adapters".to_string()))?
        .as_dict()?
        .get(&Value::Str(name.to_string()))?
        .as_dict()
}

fn sets_adapter(entry: &electricity_value::Dict) -> bool {
    entry.contains_key(&Value::Str("adapter".to_string()))
}

/// `[A-Za-z_][A-Za-z0-9_]*`, the whole string (`re.fullmatch`) -- the
/// same shape `electricity-adapters::config::resolve_api_key_env`
/// checks at build time, duplicated here (not shared) because this
/// crate must not depend on that one (DESIGN.md §2's dependency
/// direction).
fn is_env_name(name: &str) -> bool {
    let mut chars = name.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// `adapters/factory.py::_ALWAYS_KEYED_ADAPTERS` -- adapters that always
/// send a credential, so `api_key_env: ""` is rejected for them like any
/// other invalid name, unlike the OpenAI-compatible self-hosted family.
const ALWAYS_KEYED_ADAPTERS: &[&str] = &[
    "openai",
    "anthropic",
    "replicate",
    "watsonx",
    "azure-openai",
];

fn value_error(message: String) -> AdapterError {
    AdapterError {
        message,
        retry: RetryInfo::not_retryable(),
        py_class: PyExc::ValueError,
    }
}

impl AdapterRegistry {
    pub fn new() -> Self {
        AdapterRegistry::default()
    }

    /// Registers *builder* under *name* (already Circuitry's own
    /// canonical lower-case spelling -- this registry does not
    /// re-normalize a registration the way [`AdapterRegistry::build`]
    /// normalizes a *lookup*).
    pub fn register(&mut self, name: &str, builder: AdapterBuilder) {
        self.builders.insert(name.to_string(), builder);
    }

    /// `adapters/factory.py::alias_names` for one name: whether
    /// `runtime.adapters.<name>` sets `adapter`, valid alias or not.
    pub fn is_alias(&self, name: &str, runtime_config: &Value) -> bool {
        adapter_entry(runtime_config, name).is_some_and(sets_adapter)
    }

    /// `adapters/factory.py::alias_config_errors` -- why each alias in
    /// *runtime_config* does not build, in name order; `[]` when all
    /// do. Every alias in the merged runtime is checked up front here,
    /// whether or not any effect actually selects it (#656). A
    /// litellm-target alias is skipped -- litellm itself stays
    /// unbuildable in this engine (it embeds the Python `litellm`
    /// package, which electricity neither embeds nor calls out to),
    /// refused only when actually used, never merely for being
    /// defined -- unless the alias's own name collides with a
    /// built-in adapter, which is reported regardless of its target.
    pub fn alias_config_errors(&self, runtime_config: &Value) -> Vec<String> {
        let mut names = alias_names(runtime_config);
        names.sort();
        names
            .into_iter()
            .filter(|name| {
                self.known_names().contains(name)
                    || alias_target(name, runtime_config).as_deref() != Some("litellm")
            })
            .filter_map(|name| match self.build(&name, runtime_config) {
                Err(e) if e.py_class == PyExc::ValueError => Some(e.message),
                _ => None,
            })
            .collect()
    }

    /// `adapters/factory.py::adapter_api_key_env_errors` -- why each
    /// `runtime.adapters.<name>.api_key_env` is invalid, in name order;
    /// `[]` when every one present is a valid environment-variable name
    /// (or, for an adapter that doesn't always need one, `""`, an
    /// explicit "no key"). Checked for every adapter entry -- built-in or
    /// alias -- whether or not any effect selects it, the same way
    /// [`AdapterRegistry::alias_config_errors`] checks every alias
    /// target.
    ///
    /// An alias's own entry is checked against its *target*'s rule (an
    /// alias of `openai` rejects `""` exactly as `openai` itself does),
    /// not its own name's -- the same substitution actually building the
    /// alias makes when it calls the target's builder with the alias's
    /// settings.
    pub fn adapter_api_key_env_errors(&self, runtime_config: &Value) -> Vec<String> {
        let Some(adapters) = runtime_config
            .as_dict()
            .and_then(|d| d.get(&Value::Str("adapters".to_string())))
            .and_then(Value::as_dict)
        else {
            return Vec::new();
        };
        let mut names: Vec<String> = adapters
            .keys()
            .filter_map(|k| k.as_str().map(str::to_string))
            .collect();
        names.sort();
        names
            .into_iter()
            .filter_map(|name| {
                let entry = adapters.get(&Value::Str(name.clone()))?.as_dict()?;
                let raw = entry.get(&Value::Str("api_key_env".to_string()))?;
                let target = entry
                    .get(&Value::Str("adapter".to_string()))
                    .and_then(Value::as_str)
                    .map(str::to_lowercase)
                    .unwrap_or_else(|| name.clone());
                let allow_empty = !ALWAYS_KEYED_ADAPTERS.contains(&target.as_str());
                match raw {
                    Value::Str(s)
                        if (!s.is_empty() || allow_empty) && (s.is_empty() || is_env_name(s)) =>
                    {
                        None
                    }
                    other => Some(format!(
                        "runtime.adapters.{name}.api_key_env must be an environment \
                         variable name, got {}",
                        other.py_repr()
                    )),
                }
            })
            .collect()
    }

    /// Every name *this registry* actually has a builder for, sorted --
    /// what this crate (not Circuitry's own full registry,
    /// [`crate::adapter_names::ADAPTER_NAMES`]) can build right now.
    /// Not used by [`AdapterRegistry::build`]'s own unknown-adapter
    /// message (PR #454); kept for a caller that
    /// wants to know what's actually buildable, e.g. a `--list-adapters`
    /// CLI command.
    pub fn supported_names(&self) -> Vec<String> {
        let mut names: Vec<String> = self.builders.keys().cloned().collect();
        names.sort();
        names
    }

    /// Circuitry's adapters, built here or not, and the app's own
    /// (`electricity::Host`): those that only this registry has.
    pub fn known_names(&self) -> BTreeSet<String> {
        let own = OwnNames {
            adapters: self.builders.keys().cloned().collect(),
            ..OwnNames::default()
        };
        own.all_adapters()
    }

    /// `adapters/factory.py::build_adapter`. *adapter_name* is
    /// normalized (`.strip().lower()`) before lookup; *runtime_config*
    /// is the merged `runtime:` block, from which this reads
    /// `runtime.adapters.<adapter_name>`.
    ///
    /// The unknown-adapter message's own "Supported adapters" list is
    /// *not* this registry's own key set -- it is
    /// [`crate::adapter_names::ADAPTER_NAMES`], Circuitry's **full**
    /// registry, and the app's own (PR #454: `supported_names` alone
    /// only ever lists what this one Rust crate has built so far,
    /// empty through M1-A -- not what `build_adapter`'s own message
    /// would say for the same *adapter_name*).
    pub fn build(
        &self,
        adapter_name: &str,
        runtime_config: &Value,
    ) -> Result<Box<dyn Adapter>, AdapterError> {
        let normalized = electricity_value::pycompat::py_strip(adapter_name).to_lowercase();
        if self.is_alias(&normalized, runtime_config) {
            return self.build_alias(&normalized, runtime_config);
        }
        let builder = self.builders.get(normalized.as_str()).ok_or_else(|| {
            let supported = Vec::from_iter(self.known_names()).join(", ");
            AdapterError {
                message: format!(
                    "Unknown adapter: {}. Supported adapters: {supported}. Check runtime.adapters.<adapter_name> and default_adapter/adapter resolution.",
                    Value::Str(normalized.clone()).py_repr()
                ),
                retry: RetryInfo::not_retryable(),
                py_class: PyExc::ValueError,
            }
        })?;
        let cfg = adapter_config_slice(runtime_config, &normalized);
        builder(&normalized, &cfg)
    }
}

impl AdapterRegistry {
    /// `adapters/factory.py::_build_alias`: the target adapter built
    /// from the alias's own settings, under the alias's name. The
    /// target's own `runtime.adapters` entry is not consulted. Any
    /// registered adapter can be a target except `host_claude` (#656).
    fn build_alias(
        &self,
        name: &str,
        runtime_config: &Value,
    ) -> Result<Box<dyn Adapter>, AdapterError> {
        if crate::adapter_names::ADAPTER_NAMES.contains(&name) {
            return Err(value_error(format!(
                "runtime.adapters.{name}.adapter is set, but {} is a built-in adapter; \
                 an alias needs a name of its own",
                Value::Str(name.to_string()).py_repr()
            )));
        }
        if self.builders.contains_key(name) {
            return Err(value_error(format!(
                "runtime.adapters.{name}.adapter is set, but {} is an adapter of the app that \
                 runs this; an alias needs a name of its own",
                Value::Str(name.to_string()).py_repr()
            )));
        }
        let entry = adapter_entry(runtime_config, name).expect("is_alias found this entry");
        let raw_target = entry
            .get(&Value::Str("adapter".to_string()))
            .expect("is_alias found the adapter key");
        let target = match raw_target {
            Value::Str(text) => Some(electricity_value::pycompat::py_strip(text).to_lowercase()),
            _ => None,
        };
        let builder = target
            .as_deref()
            .and_then(|target| self.builders.get(target));
        let Some(builder) = builder else {
            let itself_alias = target.as_deref().is_some_and(|target| {
                !crate::adapter_names::ADAPTER_NAMES.contains(&target)
                    && adapter_entry(runtime_config, target).is_some_and(sets_adapter)
            });
            return Err(value_error(format!(
                "runtime.adapters.{name}.adapter must name a built-in adapter, got {}{}",
                raw_target.py_repr(),
                if itself_alias {
                    ", which is itself an alias"
                } else {
                    ""
                }
            )));
        };
        if target.as_deref() == Some("host_claude") {
            return Err(value_error(format!(
                "runtime.adapters.{name}.adapter cannot be 'host_claude': it is supplied \
                 at run time by circuitry-mcp, never built from config"
            )));
        }
        let mut settings = entry.clone();
        settings.shift_remove(&Value::Str("adapter".to_string()));
        builder(name, &Value::Dict(settings)).map_err(|err| {
            // A builder's own `ValueError`/`TypeError` for a malformed setting
            // (`adapters/factory.py::_build_alias`'s own `except (ValueError,
            // TypeError)`): named with the alias's own block, unless the
            // message already does (the CLI targets' `env`/`unset_env`/
            // `extra_args` errors above, built with *name* already) -- then
            // it is kept verbatim, never prefixed twice.
            if !matches!(err.py_class, PyExc::ValueError | PyExc::TypeError) {
                return err;
            }
            let prefix = format!("runtime.adapters.{name}");
            if err.message.starts_with(&prefix) {
                return err;
            }
            value_error(format!("{prefix}: {}", err.message))
        })
    }
}

/// The normalised `adapter` target `runtime.adapters.<name>` names, when
/// *name* is an alias (`adapters/factory.py::build_adapter`'s own alias
/// branch, the target half) -- `None` when *name* isn't an alias at all,
/// or its `adapter` key isn't a string. Used to resolve alias -> target
/// before every "known but unbuildable" check (#656): a used alias of
/// `litellm` must get the same refusal a direct `provider: litellm`
/// gets, naming `litellm`, not the alias -- whether or not the target
/// itself is a valid one (an invalid target is `_build_alias`'s own
/// config-error to report, not this function's).
pub fn alias_target(name: &str, runtime_config: &Value) -> Option<String> {
    let entry = adapter_entry(runtime_config, name)?;
    match entry.get(&Value::Str("adapter".to_string()))? {
        Value::Str(text) => Some(electricity_value::pycompat::py_strip(text).to_lowercase()),
        _ => None,
    }
}

/// `adapters/factory.py::alias_names` -- every `runtime.adapters` entry
/// that sets `adapter`, whether or not it is a valid alias (building it
/// reports what is wrong).
pub fn alias_names(runtime_config: &Value) -> Vec<String> {
    let Some(adapters) = runtime_config
        .as_dict()
        .and_then(|d| d.get(&Value::Str("adapters".to_string())))
        .and_then(Value::as_dict)
    else {
        return Vec::new();
    };
    adapters
        .iter()
        .filter_map(|(name, entry)| {
            let name = name.as_str()?;
            let entry = entry.as_dict()?;
            sets_adapter(entry).then(|| name.to_string())
        })
        .collect()
}

/// `(runtime or {}).get("adapters") or {}`, then `.get(adapter_name) or
/// {}` -- `runtime.adapters.<adapter_name>`, the same falsy-defaulting
/// convention [`electricity_tools`]'s own plugin config slice uses.
fn adapter_config_slice(runtime_config: &Value, adapter_name: &str) -> Value {
    let adapters = runtime_config
        .as_dict()
        .and_then(|d| d.get(&Value::Str("adapters".to_string())))
        .and_then(Value::as_dict);
    match adapters.and_then(|d| d.get(&Value::Str(adapter_name.to_string()))) {
        Some(Value::Dict(dict)) => Value::Dict(dict.clone()),
        _ => Value::Dict(Default::default()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct NotImplementedAdapter;

    #[async_trait(?Send)]
    impl Adapter for NotImplementedAdapter {
        fn name(&self) -> &str {
            "stub"
        }

        async fn generate(
            &self,
            _model: &str,
            _prompt: &str,
            _options: &GenerateOptions,
            _call: &CallContext<'_>,
        ) -> Result<GenerateResult, AdapterError> {
            Err(AdapterError {
                message: "stub adapter: not implemented".to_string(),
                retry: RetryInfo::not_retryable(),
                py_class: PyExc::RuntimeError,
            })
        }

        async fn check(&self) -> CheckResult {
            CheckResult {
                ok: true,
                ..Default::default()
            }
        }
    }

    #[test]
    fn an_unregistered_adapter_name_lists_pythons_full_registry() {
        // PR #454: the message names Circuitry's
        // full registry (`adapter_names::ADAPTER_NAMES`), not this
        // registry's own (possibly empty, as it is through M1-A) set
        // of registered builders.
        let registry = AdapterRegistry::new();
        let err = match registry.build("bogus", &Value::None) {
            Err(err) => err,
            Ok(_) => panic!("expected an unknown-adapter error"),
        };
        assert!(
            err.message
                .starts_with("Unknown adapter: 'bogus'. Supported adapters: ")
        );
        assert!(err.message.contains("ollama"));
        assert!(err.message.contains("anthropic"));
        assert!(err.message.ends_with(
            "Check runtime.adapters.<adapter_name> and default_adapter/adapter resolution."
        ));
    }

    #[test]
    fn an_adapter_circuitry_supports_but_this_crate_cannot_build_yet_is_still_unknown_here() {
        // `ollama` is in Circuitry's own registry (and so in the
        // "Supported adapters" list the message above names), but this
        // crate has no builder for it yet.
        let registry = AdapterRegistry::new();
        let err = match registry.build("ollama", &Value::None) {
            Err(err) => err,
            Ok(_) => panic!("expected an unknown-adapter error"),
        };
        assert!(err.message.starts_with("Unknown adapter: 'ollama'."));
    }

    #[test]
    fn build_normalizes_whitespace_and_case_before_lookup() {
        let mut registry = AdapterRegistry::new();
        registry.register(
            "stub",
            Box::new(|_name, _cfg| Ok(Box::new(NotImplementedAdapter) as Box<dyn Adapter>)),
        );
        let adapter = registry.build(" STUB ", &Value::None).unwrap();
        assert_eq!(adapter.name(), "stub");
    }

    #[tokio::test]
    async fn a_stub_adapter_reports_not_implemented_rather_than_a_fake_success() {
        let token = CancellationToken::new();
        let path = EffectPath::root();
        let call = CallContext {
            path: &path,
            timeout: Some(30.into()),
            token: &token,
            on_progress: None,
        };
        let err = NotImplementedAdapter
            .generate("m", "p", &GenerateOptions::default(), &call)
            .await
            .unwrap_err();
        assert_eq!(err.message, "stub adapter: not implemented");
    }

    #[tokio::test]
    async fn check_is_async_and_accepts_images_defaults_to_false() {
        // PR #454: `check` is `async` (an adapter
        // like `ollama`'s own probes the daemon over the network), and
        // every adapter that doesn't override `accepts_images` reports
        // `false`.
        assert!(NoopAdapter.check().await.ok);
        assert!(!NoopAdapter.accepts_images());
        assert!(NotImplementedAdapter.check().await.ok);
        assert!(!NotImplementedAdapter.accepts_images());
    }

    struct NamedStub(String);

    #[async_trait(?Send)]
    impl Adapter for NamedStub {
        fn name(&self) -> &str {
            &self.0
        }

        async fn generate(
            &self,
            _model: &str,
            _prompt: &str,
            _options: &GenerateOptions,
            _call: &CallContext<'_>,
        ) -> Result<GenerateResult, AdapterError> {
            unreachable!("never generated")
        }

        async fn check(&self) -> CheckResult {
            CheckResult::default()
        }
    }

    fn alias_registry() -> AdapterRegistry {
        let mut registry = AdapterRegistry::new();
        for base in ["claude_code", "pi", "openai", "host_claude"] {
            registry.register(
                base,
                Box::new(|name, cfg| {
                    let seen = cfg
                        .as_dict()
                        .map(|d| {
                            d.keys()
                                .filter_map(Value::as_str)
                                .collect::<Vec<_>>()
                                .join(",")
                        })
                        .unwrap_or_default();
                    Ok(Box::new(NamedStub(format!("{name}[{seen}]"))) as Box<dyn Adapter>)
                }),
            );
        }
        registry
    }

    fn runtime(adapters: Value) -> Value {
        let mut d = electricity_value::Dict::new();
        d.insert(Value::Str("adapters".to_string()), adapters);
        Value::Dict(d)
    }

    fn entry(pairs: &[(&str, Value)]) -> Value {
        let mut d = electricity_value::Dict::new();
        for (k, v) in pairs {
            d.insert(Value::Str((*k).to_string()), v.clone());
        }
        Value::Dict(d)
    }

    fn build_err(registry: &AdapterRegistry, name: &str, runtime: &Value) -> String {
        match registry.build(name, runtime) {
            Err(err) => {
                assert_eq!(err.py_class, PyExc::ValueError);
                err.message
            }
            Ok(_) => panic!("expected a config error"),
        }
    }

    #[test]
    fn an_alias_builds_its_target_from_its_own_settings_under_its_own_name() {
        let registry = alias_registry();
        let rt = runtime(entry(&[
            (
                "claude_code",
                entry(&[("binary", Value::Str("base".to_string()))]),
            ),
            (
                "claude_alt",
                entry(&[
                    ("adapter", Value::Str(" Claude_Code ".to_string())),
                    ("binary", Value::Str("alt".to_string())),
                ]),
            ),
        ]));
        let alias = registry.build("claude_alt", &rt).unwrap();
        // the `adapter` key is consumed; the alias's own settings pass on,
        // the target's own block untouched.
        assert_eq!(alias.name(), "claude_alt[binary]");
        assert_eq!(
            registry.build("claude_code", &rt).unwrap().name(),
            "claude_code[binary]"
        );
        assert!(registry.is_alias("claude_alt", &rt));
        assert!(!registry.is_alias("claude_code", &rt));
    }

    #[test]
    fn an_alias_can_target_any_registered_adapter_except_host_claude() {
        let registry = alias_registry();
        let rt = runtime(entry(&[(
            "openai_alt",
            entry(&[("adapter", Value::Str("openai".to_string()))]),
        )]));
        assert_eq!(
            registry.build("openai_alt", &rt).unwrap().name(),
            "openai_alt[]"
        );
    }

    #[test]
    fn alias_target_resolves_an_aliass_declared_target_whether_or_not_it_is_valid() {
        let rt = runtime(entry(&[
            (
                "a",
                entry(&[("adapter", Value::Str(" LiteLLM ".to_string()))]),
            ),
            ("b", entry(&[("binary", Value::Str("x".to_string()))])),
        ]));
        assert_eq!(alias_target("a", &rt), Some("litellm".to_string()));
        assert_eq!(alias_target("b", &rt), None);
        assert_eq!(alias_target("nonexistent", &rt), None);
    }

    #[test]
    fn an_entry_without_adapter_is_not_an_alias() {
        let registry = alias_registry();
        let rt = runtime(entry(&[(
            "claude_alt",
            entry(&[("binary", Value::Str("x".to_string()))]),
        )]));
        assert!(
            registry
                .build("claude_alt", &rt)
                .err()
                .unwrap()
                .message
                .starts_with("Unknown adapter: 'claude_alt'.")
        );
    }

    #[test]
    fn an_alias_with_a_bad_target_is_a_config_error_naming_it() {
        let registry = alias_registry();
        let rt = runtime(entry(&[
            (
                "a",
                entry(&[("adapter", Value::Str("nonesuch".to_string()))]),
            ),
            ("c", entry(&[("adapter", Value::from(5i64))])),
            ("d", entry(&[("adapter", Value::Str("e".to_string()))])),
            ("e", entry(&[("adapter", Value::Str("pi".to_string()))])),
            (
                "h",
                entry(&[("adapter", Value::Str("host_claude".to_string()))]),
            ),
        ]));
        assert_eq!(
            build_err(&registry, "a", &rt),
            "runtime.adapters.a.adapter must name a built-in adapter, got 'nonesuch'"
        );
        assert_eq!(
            build_err(&registry, "c", &rt),
            "runtime.adapters.c.adapter must name a built-in adapter, got 5"
        );
        assert_eq!(
            build_err(&registry, "d", &rt),
            "runtime.adapters.d.adapter must name a built-in adapter, got 'e', which is itself an alias"
        );
        assert_eq!(
            build_err(&registry, "h", &rt),
            "runtime.adapters.h.adapter cannot be 'host_claude': it is supplied at run time by \
             circuitry-mcp, never built from config"
        );
    }

    #[test]
    fn an_alias_named_like_a_built_in_adapter_is_a_config_error() {
        let registry = alias_registry();
        let rt = runtime(entry(&[
            (
                "pi",
                entry(&[("adapter", Value::Str("claude_code".to_string()))]),
            ),
            (
                "openai",
                entry(&[("adapter", Value::Str("pi".to_string()))]),
            ),
        ]));
        for name in ["pi", "openai"] {
            assert_eq!(
                build_err(&registry, name, &rt),
                format!(
                    "runtime.adapters.{name}.adapter is set, but '{name}' is a built-in adapter; \
                     an alias needs a name of its own"
                )
            );
        }
    }

    #[test]
    fn alias_config_errors_skips_a_litellm_target_alias_but_not_a_builtin_named_one() {
        // litellm has no builder in this registry (as in the real one --
        // it stays unbuildable in electricity), so building it always
        // fails; a defined but unused alias of it must not be reported,
        // but a name that collides with a built-in adapter still must be,
        // regardless of its target (#656).
        let registry = alias_registry();
        let rt = runtime(entry(&[
            (
                "unused_litellm_alias",
                entry(&[("adapter", Value::Str("litellm".to_string()))]),
            ),
            (
                "openai",
                entry(&[("adapter", Value::Str("litellm".to_string()))]),
            ),
        ]));
        let errors = registry.alias_config_errors(&rt);
        assert_eq!(
            errors,
            vec![
                "runtime.adapters.openai.adapter is set, but 'openai' is a built-in adapter; \
                 an alias needs a name of its own"
                    .to_string()
            ]
        );
    }

    #[test]
    fn a_builders_own_value_error_for_a_malformed_setting_is_named_for_the_alias() {
        // `adapters/factory.py::_build_anthropic`'s own `max_tokens` int()
        // failure, ported: a builder's own `ValueError`/`TypeError` for a
        // malformed setting (never one that already names the alias's own
        // block, see the next test) is reported as `runtime.adapters.
        // <alias>: <the builder's own message>` (#656).
        let mut registry = AdapterRegistry::new();
        registry.register(
            "int_like",
            Box::new(|_name, cfg| {
                let raw = cfg
                    .as_dict()
                    .and_then(|d| d.get(&Value::Str("max_tokens".to_string())));
                match raw {
                    Some(value @ Value::Str(_)) => Err(AdapterError {
                        message: format!(
                            "invalid literal for int() with base 10: {}",
                            value.py_repr()
                        ),
                        retry: RetryInfo::not_retryable(),
                        py_class: PyExc::ValueError,
                    }),
                    _ => Ok(Box::new(NamedStub("ok".to_string())) as Box<dyn Adapter>),
                }
            }),
        );
        let rt = runtime(entry(&[(
            "my_alias",
            entry(&[
                ("adapter", Value::Str("int_like".to_string())),
                ("max_tokens", Value::Str("x".to_string())),
            ]),
        )]));
        assert_eq!(
            build_err(&registry, "my_alias", &rt),
            "runtime.adapters.my_alias: invalid literal for int() with base 10: 'x'"
        );
    }

    #[test]
    fn a_builders_own_error_already_naming_the_aliass_block_is_kept_verbatim() {
        // The CLI targets' own `env`/`unset_env`/`extra_args` errors
        // (`electricity-adapters::config::env_pairs`, built with the
        // alias's own name already) must never be prefixed twice.
        let mut registry = AdapterRegistry::new();
        registry.register(
            "env_like",
            Box::new(|name, _cfg| {
                Err(AdapterError {
                    message: format!(
                        "runtime.adapters.{name}.env must be a mapping of variable names \
                         to strings, got str"
                    ),
                    retry: RetryInfo::not_retryable(),
                    py_class: PyExc::ValueError,
                })
            }),
        );
        let rt = runtime(entry(&[(
            "my_alias",
            entry(&[("adapter", Value::Str("env_like".to_string()))]),
        )]));
        assert_eq!(
            build_err(&registry, "my_alias", &rt),
            "runtime.adapters.my_alias.env must be a mapping of variable names to strings, got str"
        );
    }

    #[test]
    fn adapter_api_key_env_errors_rejects_an_invalid_name() {
        let rt = runtime(entry(&[(
            "openai",
            entry(&[("api_key_env", Value::Str("not a name!".to_string()))]),
        )]));
        let registry = AdapterRegistry::new();
        assert_eq!(
            registry.adapter_api_key_env_errors(&rt),
            vec![
                "runtime.adapters.openai.api_key_env must be an environment variable name, \
                 got 'not a name!'"
                    .to_string()
            ]
        );
    }

    #[test]
    fn adapter_api_key_env_errors_rejects_a_non_string() {
        let rt = runtime(entry(&[(
            "openai",
            entry(&[("api_key_env", Value::from(5i64))]),
        )]));
        let registry = AdapterRegistry::new();
        assert_eq!(
            registry.adapter_api_key_env_errors(&rt),
            vec![
                "runtime.adapters.openai.api_key_env must be an environment variable name, \
                 got 5"
                    .to_string()
            ]
        );
    }

    #[test]
    fn adapter_api_key_env_errors_accepts_empty_string_and_valid_names_checked_in_name_order() {
        let rt = runtime(entry(&[
            (
                "nvidia-nim",
                entry(&[("api_key_env", Value::Str(String::new()))]),
            ),
            (
                "openai",
                entry(&[("api_key_env", Value::Str("OPENAI_TEAM_KEY".to_string()))]),
            ),
        ]));
        let registry = AdapterRegistry::new();
        assert_eq!(
            registry.adapter_api_key_env_errors(&rt),
            Vec::<String>::new()
        );
    }

    #[test]
    fn adapter_api_key_env_errors_rejects_empty_string_for_an_always_keyed_adapter() {
        let rt = runtime(entry(&[
            (
                "anthropic",
                entry(&[("api_key_env", Value::Str(String::new()))]),
            ),
            (
                "claude_team",
                entry(&[
                    ("adapter", Value::Str("anthropic".to_string())),
                    ("api_key_env", Value::Str(String::new())),
                ]),
            ),
        ]));
        let registry = AdapterRegistry::new();
        assert_eq!(
            registry.adapter_api_key_env_errors(&rt),
            vec![
                "runtime.adapters.anthropic.api_key_env must be an environment variable \
                 name, got ''"
                    .to_string(),
                "runtime.adapters.claude_team.api_key_env must be an environment variable \
                 name, got ''"
                    .to_string(),
            ]
        );
    }

    #[test]
    fn adapter_api_key_env_errors_checks_every_adapter_entry_not_just_aliases() {
        // Not just aliases: a built-in adapter's own block is checked, the
        // same way an alias's target is (#656).
        let rt = runtime(entry(&[
            (
                "groq",
                entry(&[("api_key_env", Value::Str("bad-name".to_string()))]),
            ),
            (
                "my_alias",
                entry(&[
                    ("adapter", Value::Str("groq".to_string())),
                    ("api_key_env", Value::Str("also bad".to_string())),
                ]),
            ),
        ]));
        let registry = AdapterRegistry::new();
        assert_eq!(
            registry.adapter_api_key_env_errors(&rt),
            vec![
                "runtime.adapters.groq.api_key_env must be an environment variable name, \
                 got 'bad-name'"
                    .to_string(),
                "runtime.adapters.my_alias.api_key_env must be an environment variable name, \
                 got 'also bad'"
                    .to_string(),
            ]
        );
    }
}
