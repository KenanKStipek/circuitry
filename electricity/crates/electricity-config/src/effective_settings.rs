//! `cli/effective_settings.py::resolve_effective_settings`, narrowed to
//! the tiers electricity's own CLI has: `--adapter` and `--model` are its
//! `cli` tier; there is no `--plugins`/`--scoring`/`--routing`/
//! `--decompose` flag, and no `--resume` (`out` has no electricity-side
//! config/document-merge tier of its own either: `--out` is a run-level
//! CLI flag, not part of that merge at all). `profile` (issue #495) *is* populated, through
//! [`effective_settings_with_profile`]'s own `profile` parameter --
//! the one tier this module ranks above `orchestration`/`config` for
//! `model`/`adapter`, and above `default` for `out`; electricity's own
//! `--out` CLI flag still ranks above all of it, applied by the
//! `electricity` crate's own run wiring after this returns.
//!
//! `trust_document` is `true` for a document of the user's own, named by
//! path on the command line, exactly `cof run ./my.yml`'s own case
//! (`cli/app.py::_names_a_file`). It is `false` for one inside the library
//! cache directory (`effective_document_trust`): somebody else wrote that,
//! so of its `runtime:` block only `complexity`, `limits` and `state`
//! apply, and of its `plugins:` only what the config lists.

use crate::complexity::{RoutingSettings, resolve_complexity_settings};
use crate::config::{CircuitryConfig, ConfigError};
use crate::default_models;
use crate::merge::{CEILING_LIST_KEYS, merge_runtime};
use crate::parsed_stdout::parsed_stdout_errors;
use crate::profile::ProfileSettings;
use crate::prompt_sent::prompt_sent_errors;
use crate::recorder_kinds::is_enabled;
use crate::run_limits::{RunLimits, resolve_run_limits};
use crate::util::get;
use electricity_bytecode::recorder_name;
use electricity_value::{Dict, Value};
use indexmap::IndexMap;
use std::collections::HashSet;
use std::path::PathBuf;

/// `cli/effective_settings.py::EffectiveSettings`, narrowed to the
/// fields this module's own callers need: no `complexity` field of its
/// own (M0-H runs no prompt effect, so nothing reads the resolved band
/// table -- [`resolve_complexity_settings`] still *validates* the
/// block, and still feeds the model-routing precedence below, even
/// though its own typed result is discarded once validation passes).
/// `model_locked` (issue #495) is real: a profile's run-level
/// `model:` and `--model` are the tiers that can pin ahead of the router.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct EffectiveSettings {
    pub model: Option<String>,
    pub adapter: Option<String>,
    /// `None` unless a loaded `--profile`'s own `out:` resolves it
    /// (issue #495) -- `--out` has no config/document-merge
    /// precedence tier of its own in Circuitry either (see this
    /// module's own doc comment), so this is `profile`'s own tier
    /// alone; electricity's own `--out` CLI flag still ranks above it,
    /// applied by the `electricity` crate's own run wiring after this
    /// returns.
    pub out: Option<PathBuf>,
    pub plugins: Vec<Value>,
    pub runtime: Option<Value>,
    /// Dotted-settings-path -> provenance label
    /// (`"config"`/`"orchestration"`/`"default"`/`"router"`), in the
    /// exact insertion order `resolve_effective_settings` builds it --
    /// `--out`'s own `runtime.effective_settings.sources` writes this
    /// in that order.
    pub sources: IndexMap<String, String>,
    pub warnings: Vec<String>,
    /// `True` only when `sources["model"]` is `"cli"` or `"profile"` at the
    /// point the router precedence is applied --
    /// `_apply_router_precedence`'s own `locked` flag.
    pub model_locked: bool,
    /// The global default model when nobody chose one. `model` is then what
    /// the run's own adapter uses instead, empty when it sends none, and a
    /// call to another adapter resolves its own ([`crate::default_models`]).
    pub unchosen_model: Option<String>,
    /// What the whole run may use, which `runtime.limits` then has: the smallest
    /// of the options, the document's and the config's.
    pub limits: RunLimits,
}

/// `ORCHESTRATION_RUNTIME_KEYS`.
const ORCHESTRATION_RUNTIME_KEYS: [&str; 3] = ["complexity", "limits", "state"];
/// `_NOTICE_KEY_DEPTH`.
const NOTICE_KEY_DEPTH: usize = 2;
/// `_NOTICE_KEY_DEPTHS`: a secret is named by its name alone,
/// `runtime.secrets.<name>` (issue #601).
const SECRETS_NOTICE_KEY_DEPTH: usize = 1;
fn dict_truthy(value: Option<&Value>) -> bool {
    value
        .and_then(Value::as_dict)
        .is_some_and(|d| !d.is_empty())
}

/// `_key_label`: `str(key)`, `repr()`'d instead when it is not
/// "printable" -- approximated here as "contains no control character",
/// not CPython's full `str.isprintable()` Unicode-category check (every
/// reachable key in practice is an ordinary YAML/JSON scalar, where the
/// two agree).
fn key_label(key: &Value) -> String {
    let text = key.py_str();
    if text.chars().any(|c| c.is_control()) {
        key.py_repr()
    } else {
        text
    }
}

/// A setting that a document of the user's own applies to the run.
#[derive(Debug, Clone, PartialEq)]
pub struct HostSetting {
    /// Where it is: `runtime`, `adapters`, `claude_code`, `binary`.
    keys: Vec<Value>,
    /// What the document says there. Of its `plugins:`, the ones that the
    /// config doesn't list.
    pub value: Value,
}

impl HostSetting {
    fn path_to(&self, depth: usize) -> String {
        let keys = self.keys.iter().take(depth);
        keys.map(key_label).collect::<Vec<_>>().join(".")
    }

    /// `runtime.adapters.claude_code.binary`, as
    /// [`crate::config_trust::host_sensitive_reason`] takes it.
    pub fn path(&self) -> String {
        self.path_to(self.keys.len())
    }
}

/// Adds each setting in *value*, which is under *keys*. An empty object is one.
fn settings_in(keys: &mut Vec<Value>, value: &Value, found: &mut Vec<HostSetting>) {
    match value.as_dict().filter(|dict| !dict.is_empty()) {
        Some(dict) => {
            for (key, value) in dict {
                keys.push(key.clone());
                settings_in(keys, value, found);
                keys.pop();
            }
        }
        None => found.push(HostSetting {
            keys: keys.clone(),
            value: value.clone(),
        }),
    }
}

/// The settings that a *document* which is run by its path applies beyond what
/// any document may set: all of its `runtime:` that isn't dropped
/// ([`split_orchestration_runtime`]) and the `plugins:` that *cfg* doesn't
/// list. The "Applied host settings" line names the same.
pub fn applied_host_settings(
    document: &Value,
    cfg: &CircuitryConfig,
) -> Result<Vec<HostSetting>, ConfigError> {
    let empty = Dict::new();
    let document = document.as_dict().unwrap_or(&empty);
    let plugins = orchestration_plugins(document)?;
    let runtime = orchestration_runtime(document)?;
    let allowed = cfg.enabled_adapters.as_deref();
    let (runtime, _) = split_orchestration_runtime(&runtime, true, allowed, None);
    Ok(host_settings(&runtime, &plugins, cfg))
}

fn host_settings(
    orch_runtime: &Dict,
    orch_plugins: &[Value],
    cfg: &CircuitryConfig,
) -> Vec<HostSetting> {
    let mut found = Vec::new();
    for (key, value) in orch_runtime {
        let is_authors = |key: &str| ORCHESTRATION_RUNTIME_KEYS.contains(&key);
        if !key.as_str().is_some_and(is_authors) {
            let mut keys = vec![Value::from("runtime"), key.clone()];
            settings_in(&mut keys, value, &mut found);
        }
    }
    let host_listed = host_listed_plugins(cfg);
    let is_unlisted = |plugin: &&Value| plugin.as_str().is_some_and(|p| !host_listed.contains(&p));
    let plugins: Vec<Value> = orch_plugins.iter().filter(is_unlisted).cloned().collect();
    if !plugins.is_empty() {
        found.push(HostSetting {
            keys: vec![Value::from("plugins")],
            value: Value::List(plugins),
        });
    }
    found
}

/// `_ceiling_intersected_paths`.
fn ceiling_intersected_paths(cfg: &CircuitryConfig) -> Vec<String> {
    let Some(config_runtime) = cfg.runtime.as_ref().and_then(Value::as_dict) else {
        return Vec::new();
    };
    CEILING_LIST_KEYS
        .iter()
        .filter_map(|(top_key, name, leaf_key)| {
            let host_block = get(config_runtime, top_key)?.as_dict()?;
            let host_cfg = get(host_block, name)?.as_dict()?;
            let host_list = get(host_cfg, leaf_key)?;
            matches!(host_list, Value::List(_))
                .then(|| format!("runtime.{top_key}.{name}.{leaf_key}"))
        })
        .collect()
}

/// `_strip_document_api_key_env` (#669): drop a document's
/// `adapters.<name>.api_key_env`, unconditionally -- unlike
/// [`strip_disallowed_adapter_retargets`], not gated on
/// `enabled_adapters`, and not restored for a trusted document either:
/// only config ever chooses which environment variable an adapter's key
/// comes from. A document run by path can already set
/// `base_url`; letting it also choose `api_key_env` would let it point
/// an adapter's Bearer header at any variable in the host's
/// environment, not just that provider's own key (`docs/threat-model.md`).
fn strip_document_api_key_env(
    orch_runtime: &Dict,
    document_name: Option<&str>,
) -> (Dict, Vec<String>) {
    let Some(adapters) = orch_runtime
        .get(&Value::Str("adapters".to_string()))
        .and_then(Value::as_dict)
    else {
        return (orch_runtime.clone(), Vec::new());
    };
    let source = document_name.unwrap_or("the orchestration");
    let mut warnings = Vec::new();
    let mut filtered = Dict::new();
    for (name, entry) in adapters {
        let name_str = name.as_str().unwrap_or_default();
        if let Some(entry_dict) = entry.as_dict() {
            if entry_dict.contains_key(&Value::Str("api_key_env".to_string())) {
                warnings.push(format!(
                    "runtime.adapters.{name_str}.api_key_env from {source} ignored: only \
                     config chooses which environment variable an adapter's key comes from"
                ));
                let mut remainder = entry_dict.clone();
                remainder.shift_remove(&Value::Str("api_key_env".to_string()));
                if !remainder.is_empty() {
                    filtered.insert(name.clone(), Value::Dict(remainder));
                }
                continue;
            }
        }
        filtered.insert(name.clone(), entry.clone());
    }
    if warnings.is_empty() {
        return (orch_runtime.clone(), Vec::new());
    }
    let mut result = orch_runtime.clone();
    if filtered.is_empty() {
        result.shift_remove(&Value::Str("adapters".to_string()));
    } else {
        result.insert(Value::Str("adapters".to_string()), Value::Dict(filtered));
    }
    (result, warnings)
}

/// `_strip_disallowed_adapter_retargets` (#656): drop a document's
/// `adapters.<name>.adapter` key when `enabled_adapters` is set --
/// only config may then define or retarget an adapter alias, or a
/// trusted document could point an allowlisted alias at an adapter the
/// allowlist doesn't list. Without `enabled_adapters`,
/// a document keeps its current power. Other keys in the same block
/// (a `base_url` override, say) are untouched.
fn strip_disallowed_adapter_retargets(
    orch_runtime: &Dict,
    enabled_adapters: Option<&[String]>,
    document_name: Option<&str>,
) -> (Dict, Vec<String>) {
    if enabled_adapters.is_none() {
        return (orch_runtime.clone(), Vec::new());
    }
    let Some(adapters) = orch_runtime
        .get(&Value::Str("adapters".to_string()))
        .and_then(Value::as_dict)
    else {
        return (orch_runtime.clone(), Vec::new());
    };
    let source = document_name.unwrap_or("the orchestration");
    let mut warnings = Vec::new();
    let mut filtered = Dict::new();
    for (name, entry) in adapters {
        let name_str = name.as_str().unwrap_or_default();
        if let Some(entry_dict) = entry.as_dict() {
            if entry_dict.contains_key(&Value::Str("adapter".to_string())) {
                warnings.push(format!(
                    "runtime.adapters.{name_str}.adapter from {source} ignored: with \
                     enabled_adapters set, only config defines adapter aliases"
                ));
                let mut remainder = entry_dict.clone();
                remainder.shift_remove(&Value::Str("adapter".to_string()));
                if !remainder.is_empty() {
                    filtered.insert(name.clone(), Value::Dict(remainder));
                }
                continue;
            }
        }
        filtered.insert(name.clone(), entry.clone());
    }
    if warnings.is_empty() {
        return (orch_runtime.clone(), Vec::new());
    }
    let mut result = orch_runtime.clone();
    if filtered.is_empty() {
        result.shift_remove(&Value::Str("adapters".to_string()));
    } else {
        result.insert(Value::Str("adapters".to_string()), Value::Dict(filtered));
    }
    (result, warnings)
}

/// `_split_orchestration_runtime`: the part of a document's `runtime:`
/// block that applies, and one warning per key that doesn't. A trusted
/// document keeps all of it but what only config may ever set.
fn split_orchestration_runtime(
    orch_runtime: &Dict,
    trusted: bool,
    enabled_adapters: Option<&[String]>,
    document_name: Option<&str>,
) -> (Dict, Vec<String>) {
    let (orch_runtime, mut warnings) = strip_document_api_key_env(orch_runtime, document_name);
    let (orch_runtime, alias_warnings) =
        strip_disallowed_adapter_retargets(&orch_runtime, enabled_adapters, document_name);
    warnings.extend(alias_warnings);
    if trusted {
        return (orch_runtime, warnings);
    }
    let allowed = ORCHESTRATION_RUNTIME_KEYS.map(|key| format!("runtime.{key}"));
    let mut accepted = Dict::new();
    for (key, value) in orch_runtime {
        if key
            .as_str()
            .is_some_and(|key| ORCHESTRATION_RUNTIME_KEYS.contains(&key))
        {
            accepted.insert(key, value);
            continue;
        }
        warnings.push(format!(
            "Ignored runtime.{} from the orchestration: it is a host setting and must go in \
             config.json (an orchestration may only set {}).",
            key.py_str(),
            allowed.join(", ")
        ));
    }
    (accepted, warnings)
}

/// The `plugins:` entries the host config lists.
fn host_listed_plugins(cfg: &CircuitryConfig) -> Vec<&str> {
    cfg.plugins
        .iter()
        .filter_map(Value::as_str)
        .chain(cfg.enabled_plugins.iter().flatten().map(String::as_str))
        .collect()
}

/// `_split_orchestration_plugins`: a runtime plugin is code, so a document
/// that isn't trusted may only name one the host config lists.
fn split_orchestration_plugins(
    orch_plugins: Vec<Value>,
    cfg: &CircuitryConfig,
    trusted: bool,
) -> (Vec<Value>, Vec<String>) {
    if trusted {
        return (orch_plugins, Vec::new());
    }
    let host_listed = host_listed_plugins(cfg);
    let mut warnings = Vec::new();
    let accepted = orch_plugins
        .into_iter()
        // What isn't text is left for the "Plugins must be strings." error.
        .filter(|plugin| match plugin.as_str() {
            Some(id) if !is_enabled(id, &host_listed) => {
                warnings.push(format!(
                    "Skipped plugin '{}' from the orchestration: it is not listed in \
                     config.json 'plugins' or 'enabled_plugins'.",
                    recorder_name(id)
                ));
                false
            }
            _ => true,
        })
        .collect();
    (accepted, warnings)
}

/// `_applied_host_settings_notice`.
fn applied_host_settings_notice(
    orch_runtime: &Dict,
    orch_plugins: &[Value],
    cfg: &CircuitryConfig,
    document_name: Option<&str>,
) -> Vec<String> {
    let ceiling_paths = ceiling_intersected_paths(cfg);
    let settings = host_settings(orch_runtime, orch_plugins, cfg);
    // `_key_paths`: what is in one of them goes by its name.
    let shown = |setting: &HostSetting| match setting.keys.get(1) {
        Some(Value::Str(key)) if key == "secrets" => 2 + SECRETS_NOTICE_KEY_DEPTH,
        _ => 2 + NOTICE_KEY_DEPTH,
    };
    let mut parts = Vec::new();
    let mut last: Option<&[Value]> = None;
    for setting in &settings {
        let depth = shown(setting).min(setting.keys.len());
        let keys = &setting.keys[..depth];
        if last.replace(keys) == Some(keys) {
            continue;
        }
        let path = setting.path_to(depth);
        parts.push(match &setting.value {
            Value::List(plugins) if path == "plugins" => {
                let plugins = plugins.iter().filter_map(Value::as_str).map(recorder_name);
                format!("plugins: {}", plugins.collect::<Vec<_>>().join(", "))
            }
            // An address in place of a name can have a password in it.
            _ if matches!(setting.keys.get(1), Some(Value::Str(key)) if key == "record_to" || key == "runtime_plugins")
                && recorder_name(&path) != path =>
            {
                setting.path_to(2)
            }
            _ if ceiling_paths.contains(&path) => format!("{path} (intersected with host pin)"),
            _ => path,
        });
    }
    if parts.is_empty() {
        return Vec::new();
    }
    let source = document_name.unwrap_or("the orchestration");
    vec![format!(
        "Applied host settings from {source}: {}",
        parts.join(", ")
    )]
}

/// `orch.get("plugins") or []`, validated: truthy and not a list ->
/// `"Orchestration 'plugins' must be a list if provided."`.
fn orchestration_plugins(doc_dict: &Dict) -> Result<Vec<Value>, ConfigError> {
    match get(doc_dict, "plugins") {
        None => Ok(Vec::new()),
        Some(value) if is_falsy(value) => Ok(Vec::new()),
        Some(Value::List(items)) => Ok(items.clone()),
        Some(_) => Err(ConfigError(
            "Orchestration 'plugins' must be a list if provided.".to_string(),
        )),
    }
}

/// `orch.get("runtime") or {}`, validated: truthy and not an object ->
/// `"Orchestration 'runtime' must be an object if provided."`.
fn orchestration_runtime(doc_dict: &Dict) -> Result<Dict, ConfigError> {
    match get(doc_dict, "runtime") {
        None => Ok(Dict::new()),
        Some(value) if is_falsy(value) => Ok(Dict::new()),
        Some(Value::Dict(dict)) => Ok(dict.clone()),
        Some(_) => Err(ConfigError(
            "Orchestration 'runtime' must be an object if provided.".to_string(),
        )),
    }
}

/// Python truthiness for the handful of shapes `or []`/`or {}` can see
/// here (an empty list/dict/string/zero/`False`/`None` -- `None` is
/// handled by its caller already).
fn is_falsy(value: &Value) -> bool {
    match value {
        Value::None => true,
        Value::Bool(b) => !b,
        Value::Int(i) => i.is_zero(),
        Value::Float(f) => *f == 0.0,
        Value::Str(s) => s.is_empty(),
        Value::Bytes(b) => b.is_empty(),
        Value::List(items) => items.is_empty(),
        Value::Dict(d) => d.is_empty(),
        Value::Date(_) | Value::DateTime(..) => false,
    }
}

fn record_complexity_sources(
    sources: &mut IndexMap<String, String>,
    config_block: Option<&Value>,
    orch_block: Option<&Value>,
) {
    let empty = Dict::new();
    let (complexity_source, winner): (&str, &Dict) = if let Some(Value::Dict(d)) = orch_block {
        ("orchestration", d)
    } else if let Some(Value::Dict(d)) = config_block {
        ("config", d)
    } else {
        ("default", &empty)
    };
    sources.insert("complexity".to_string(), complexity_source.to_string());

    for key in ["scoring", "routing", "decomposition", "splitting"] {
        let present = get(winner, key).is_some();
        sources.insert(
            format!("complexity.{key}"),
            if present {
                complexity_source
            } else {
                "default"
            }
            .to_string(),
        );
    }

    let field_source = |sub_key: &str, field_key: &str| -> String {
        let has_field = get(winner, sub_key)
            .and_then(Value::as_dict)
            .and_then(|sub| get(sub, field_key))
            .is_some_and(|v| !matches!(v, Value::None));
        if has_field {
            complexity_source
        } else {
            "default"
        }
        .to_string()
    };
    sources.insert(
        "complexity.routing.bands".to_string(),
        field_source("routing", "bands"),
    );
    sources.insert(
        "complexity.decomposition.threshold".to_string(),
        field_source("decomposition", "threshold"),
    );
    sources.insert(
        "complexity.decomposition.max_depth".to_string(),
        field_source("decomposition", "max_depth"),
    );
    sources.insert(
        "complexity.decomposition.on_failure".to_string(),
        field_source("decomposition", "on_failure"),
    );
    sources.insert(
        "complexity.splitting.max_input_tokens".to_string(),
        field_source("splitting", "max_input_tokens"),
    );
    sources.insert(
        "complexity.splitting.models".to_string(),
        field_source("splitting", "models"),
    );
    sources.insert(
        "complexity.splitting.max_parts".to_string(),
        field_source("splitting", "max_parts"),
    );
    sources.insert(
        "complexity.splitting.max_depth".to_string(),
        field_source("splitting", "max_depth"),
    );
    sources.insert(
        "complexity.splitting.max_concurrency".to_string(),
        field_source("splitting", "max_concurrency"),
    );
    sources.insert(
        "complexity.splitting.on_failure".to_string(),
        field_source("splitting", "on_failure"),
    );
}

/// `_apply_router_precedence`. `locked` is `sources["model"]` being `"cli"`
/// or `"profile"` at the point this runs -- a locked model that also respects an explicit pin
/// (`routing.respect_explicit`, the default) is never overridden by
/// the router.
fn apply_router_precedence(
    sources: &mut IndexMap<String, String>,
    model: Option<String>,
    routing: &RoutingSettings,
) -> (Option<String>, bool) {
    let source = sources.get("model").map(String::as_str);
    let locked = matches!(source, Some("cli" | "profile"));
    if !routing.enabled || routing.bands.is_empty() {
        return (model, locked);
    }
    if locked && routing.respect_explicit {
        return (model, locked);
    }
    sources.insert("model".to_string(), "router".to_string());
    // Validation guarantees a non-empty table ends in the catch-all.
    let model = model.or_else(|| routing.bands.last().map(|band| band.model.clone()));
    (model, locked)
}

/// `resolve_effective_settings`, as narrowed by this module's own doc
/// comment: merges `config` > `document` > built-in default for a
/// single run, recording `sources` and `warnings` the same way.
/// *document_name* labels the "Applied host settings" notice exactly as
/// `resolve_effective_settings`'s own *document_name* does (`cli/
/// runtime_shim.py:527` passes the run's document file name; `None`
/// falls back to "the orchestration").
pub fn effective_settings(
    config: &CircuitryConfig,
    document: &Value,
    document_name: Option<&str>,
) -> Result<EffectiveSettings, ConfigError> {
    effective_settings_with_profile(
        config,
        document,
        document_name,
        None,
        RunOptions::default(),
        true,
    )
}

/// The options of a run that its settings know, above a profile, the document
/// and the config (`cli/effective_settings.py::resolve_effective_settings`'s
/// own `cli` tier).
#[derive(Debug, Clone, Copy, Default)]
pub struct RunOptions<'a> {
    /// `--adapter`
    pub adapter: Option<&'a str>,
    /// `--model`
    pub model: Option<&'a str>,
    /// `--max-time`, `--max-tokens` and `--max-cost`
    pub limits: Option<&'a Dict>,
}

/// [`effective_settings`], with a loaded `--profile` layered in at
/// Python's own `profile > orchestration > config > default`
/// precedence (#495), and the *options* of the run above all of it.
/// *trust_document*: this module's own doc comment.
pub fn effective_settings_with_profile(
    config: &CircuitryConfig,
    document: &Value,
    document_name: Option<&str>,
    profile: Option<&ProfileSettings>,
    options: RunOptions<'_>,
    trust_document: bool,
) -> Result<EffectiveSettings, ConfigError> {
    let trusted = trust_document || config.trust_orchestration_runtime;
    let empty = Dict::new();
    let doc_dict = document.as_dict().unwrap_or(&empty);
    let mut sources: IndexMap<String, String> = IndexMap::new();
    let mut warnings: Vec<String> = Vec::new();

    // model: cli > profile > orchestration > config > default.
    let mut model = if let Some(value) = options.model {
        sources.insert("model".to_string(), "cli".to_string());
        Some(value.to_string())
    } else if let Some(value) = profile.and_then(|p| p.model.as_ref()) {
        sources.insert("model".to_string(), "profile".to_string());
        Some(value.clone())
    } else {
        match get(doc_dict, "model") {
            Some(value) if !matches!(value, Value::None) => {
                sources.insert("model".to_string(), "orchestration".to_string());
                Some(value.py_str())
            }
            _ => match &config.default_model {
                Some(value) => {
                    sources.insert("model".to_string(), "config".to_string());
                    Some(value.clone())
                }
                None => {
                    sources.insert("model".to_string(), "default".to_string());
                    None
                }
            },
        }
    };

    // adapter: cli > profile > orchestration > config > default.
    let adapter = if let Some(value) = options.adapter {
        sources.insert("adapter".to_string(), "cli".to_string());
        Some(value.to_string())
    } else if let Some(value) = profile.and_then(|p| p.adapter.as_ref()) {
        sources.insert("adapter".to_string(), "profile".to_string());
        Some(value.clone())
    } else {
        match get(doc_dict, "adapter") {
            Some(value) if !matches!(value, Value::None) => {
                sources.insert("adapter".to_string(), "orchestration".to_string());
                Some(value.py_str())
            }
            _ => match &config.default_adapter {
                Some(value) => {
                    sources.insert("adapter".to_string(), "config".to_string());
                    Some(value.clone())
                }
                None => {
                    sources.insert("adapter".to_string(), "default".to_string());
                    None
                }
            },
        }
    };

    // out: profile > default -- there is still no config/document tier
    // (this module's own doc comment); electricity's own `--out` CLI
    // flag ranks above this, applied by `electricity` (lib)'s own run
    // wiring after this returns.
    let out = match profile.and_then(|p| p.out.as_ref()) {
        Some(value) => {
            sources.insert("out".to_string(), "profile".to_string());
            Some(PathBuf::from(value))
        }
        None => {
            sources.insert("out".to_string(), "default".to_string());
            None
        }
    };

    let orch_plugins = orchestration_plugins(doc_dict)?;
    let orch_runtime = orchestration_runtime(doc_dict)?;
    let (orch_runtime, runtime_warnings) = split_orchestration_runtime(
        &orch_runtime,
        trusted,
        config.enabled_adapters.as_deref(),
        document_name,
    );
    if trusted {
        warnings.extend(applied_host_settings_notice(
            &orch_runtime,
            &orch_plugins,
            config,
            document_name,
        ));
    }
    let (orch_plugins, plugin_warnings) =
        split_orchestration_plugins(orch_plugins, config, trusted);
    warnings.extend(plugin_warnings);
    warnings.extend(runtime_warnings);

    // plugins: config's own list, then the orchestration's, deduplicated
    // in that order; every entry must be a string.
    let mut seen: HashSet<String> = HashSet::new();
    let mut plugins: Vec<Value> = Vec::new();
    for candidate in config.plugins.iter().chain(orch_plugins.iter()) {
        let Some(text) = candidate.as_str() else {
            return Err(ConfigError("Plugins must be strings.".to_string()));
        };
        if seen.insert(text.to_string()) {
            plugins.push(candidate.clone());
        }
    }
    sources.insert(
        "plugins".to_string(),
        if !orch_plugins.is_empty() {
            "orchestration"
        } else if !config.plugins.is_empty() {
            "config"
        } else {
            "default"
        }
        .to_string(),
    );

    // runtime: config's own block deep-merged with the orchestration's.
    let orch_runtime_value = Value::Dict(orch_runtime.clone());
    let mut runtime = merge_runtime(config.runtime.as_ref(), Some(&orch_runtime_value));
    sources.insert(
        "runtime".to_string(),
        if !orch_runtime.is_empty() {
            "orchestration"
        } else if dict_truthy(config.runtime.as_ref()) {
            "config"
        } else {
            "default"
        }
        .to_string(),
    );

    // adapter timeout_seconds: `runtime.adapters.<adapter>.timeout_seconds`.
    if let Some(adapter_name) = adapter.as_deref().filter(|a| !a.is_empty()) {
        let this_adapter_cfg = runtime
            .as_ref()
            .and_then(Value::as_dict)
            .and_then(|r| get(r, "adapters"))
            .and_then(Value::as_dict)
            .and_then(|a| get(a, adapter_name))
            .and_then(Value::as_dict);
        let has_timeout = this_adapter_cfg
            .and_then(|a| get(a, "timeout_seconds"))
            .is_some_and(|v| !matches!(v, Value::None));
        let key = format!("adapters.{adapter_name}.timeout_seconds");
        if has_timeout {
            let orch_has_timeout = get(&orch_runtime, "adapters")
                .and_then(Value::as_dict)
                .and_then(|a| get(a, adapter_name))
                .and_then(Value::as_dict)
                .and_then(|a| get(a, "timeout_seconds"))
                .is_some_and(|v| !matches!(v, Value::None));
            sources.insert(
                key,
                if orch_has_timeout {
                    "orchestration"
                } else {
                    "config"
                }
                .to_string(),
            );
        } else {
            sources.insert(key, "default".to_string());
        }
    }

    // model, when nobody chose one: the default of the adapter the run calls.
    let unchosen_model = model.clone().filter(|global_default| {
        config.default_model_is_built_in
            && sources["model"] == "config"
            && !global_default.is_empty()
    });
    if let Some(global_default) = &unchosen_model {
        let adapter_name = adapter.as_deref().unwrap_or("");
        let choice = default_models::unchosen_model(adapter_name, runtime.as_ref(), global_default);
        let from_document = choice.source == "config"
            && default_models::unchosen_model(adapter_name, Some(&orch_runtime_value), "")
                == choice;
        let source = if from_document {
            "orchestration"
        } else {
            choice.source
        };
        sources.insert("model".to_string(), source.to_string());
        model = Some(choice.model);
    }

    // persistence: a profile's own `persistence:` block replaces
    // (never merges with) whatever the orchestration/config supplied
    // -- backends take disjoint config keys, so a partial overlay
    // would produce a chimera. `enabled` defaults to `true` for a
    // profile-supplied block: naming a backend in a profile is the
    // opt-in. Otherwise, only ever recorded when the orchestration or
    // config actually carries an object there -- Circuitry's own
    // function never adds a "default" entry for it either.
    if let Some(profile_persistence) = profile.and_then(|p| p.persistence.as_ref()) {
        let mut block = profile_persistence.clone();
        block
            .entry(Value::Str("enabled".to_string()))
            .or_insert(Value::Bool(true));
        let mut runtime_dict = runtime
            .as_ref()
            .and_then(Value::as_dict)
            .cloned()
            .unwrap_or_default();
        runtime_dict.insert(Value::Str("persistence".to_string()), Value::Dict(block));
        runtime = Some(Value::Dict(runtime_dict));
        sources.insert("persistence".to_string(), "profile".to_string());
    } else if matches!(get(&orch_runtime, "persistence"), Some(Value::Dict(_))) {
        sources.insert("persistence".to_string(), "orchestration".to_string());
    } else if config
        .runtime
        .as_ref()
        .and_then(Value::as_dict)
        .is_some_and(|r| matches!(get(r, "persistence"), Some(Value::Dict(_))))
    {
        sources.insert("persistence".to_string(), "config".to_string());
    }

    // complexity: no cli override tiers here, so this rides the merged
    // runtime verbatim.
    let complexity = resolve_complexity_settings(runtime.as_ref())?;
    let mut state_errors = prompt_sent_errors(runtime.as_ref()).into_iter();
    let mut stdout_errors = parsed_stdout_errors(runtime.as_ref()).into_iter();
    if let Some(error) = state_errors.next().or_else(|| stdout_errors.next()) {
        return Err(ConfigError(error));
    }
    let (limits, limit_errors) = resolve_run_limits(
        options.limits.unwrap_or(&empty),
        Some(&orch_runtime_value),
        config.runtime.as_ref(),
    );
    if let Some(error) = limit_errors.into_iter().next() {
        return Err(ConfigError(error));
    }
    if !limits.is_empty() {
        let runtime = runtime.get_or_insert_with(|| Value::Dict(Dict::new()));
        if let Some(runtime) = runtime.as_dict_mut() {
            runtime.insert(Value::from("limits"), limits.setting());
        }
        sources.extend(limits.sources());
    }
    record_complexity_sources(
        &mut sources,
        config
            .runtime
            .as_ref()
            .and_then(Value::as_dict)
            .and_then(|r| get(r, "complexity")),
        get(&orch_runtime, "complexity"),
    );

    let (model, model_locked) = apply_router_precedence(&mut sources, model, &complexity.routing);

    Ok(EffectiveSettings {
        model,
        adapter,
        out,
        plugins,
        runtime,
        sources,
        warnings,
        model_locked,
        unchosen_model,
        limits,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc(pairs: Vec<(&str, Value)>) -> Value {
        let mut dict = Dict::new();
        for (k, v) in pairs {
            dict.insert(Value::Str(k.to_string()), v);
        }
        Value::Dict(dict)
    }

    #[test]
    fn model_and_adapter_fall_back_through_config_to_default() {
        let config = CircuitryConfig {
            default_model: Some("llama3.1:8b".to_string()),
            default_adapter: Some("ollama".to_string()),
            ..CircuitryConfig::default()
        };
        let settings = effective_settings(&config, &doc(vec![]), None).unwrap();
        assert_eq!(settings.model, Some("llama3.1:8b".to_string()));
        assert_eq!(settings.adapter, Some("ollama".to_string()));
        assert_eq!(settings.sources.get("model").unwrap(), "config");
        assert_eq!(settings.sources.get("adapter").unwrap(), "config");
    }

    #[test]
    fn a_document_model_outranks_the_config_default() {
        let config = CircuitryConfig {
            default_model: Some("llama3.1:8b".to_string()),
            ..CircuitryConfig::default()
        };
        let settings =
            effective_settings(&config, &doc(vec![("model", Value::from("gpt-4"))]), None).unwrap();
        assert_eq!(settings.model, Some("gpt-4".to_string()));
        assert_eq!(settings.sources.get("model").unwrap(), "orchestration");
    }

    #[test]
    fn sources_are_recorded_in_insertion_order() {
        let config = CircuitryConfig::default();
        let settings = effective_settings(&config, &doc(vec![]), None).unwrap();
        let keys: Vec<&str> = settings.sources.keys().map(String::as_str).collect();
        assert_eq!(
            &keys[..5],
            ["model", "adapter", "out", "plugins", "runtime"]
        );
        assert!(keys.contains(&"complexity"));
        assert!(keys.contains(&"complexity.scoring"));
        assert!(!keys.contains(&"persistence"));
    }

    #[test]
    fn non_string_plugins_are_rejected() {
        let config = CircuitryConfig::default();
        let err = effective_settings(
            &config,
            &doc(vec![("plugins", Value::List(vec![Value::from(1i64)]))]),
            None,
        )
        .unwrap_err();
        assert_eq!(err.0, "Plugins must be strings.");
    }

    /// The notice names less of each, and the same ones.
    #[test]
    fn applied_host_settings_are_all_that_a_document_applies_with_its_values() {
        let document = r#"{
            "plugins": ["mine", "listed"],
            "runtime": {
                "state": {"dir": "x"}, "complexity": {}, "max_concurrency": 2,
                "adapters": {
                    "openai": {"api_key_env": "TOKEN", "base_url": "http://x"},
                    "claude_code": {"env": {"A": "1", "B": "2"}},
                    "mine": {"adapter": "openai"}
                },
                "plugins": {"mcp": {"servers": {"fs": {"command": "x"}}}, "git": {}},
                "secrets": {"token": {"command": ["a", "b"]}}
            }
        }"#;
        let document = electricity_json::loads(document).unwrap();
        let mut config = CircuitryConfig {
            plugins: vec![Value::from("listed")],
            ..CircuitryConfig::default()
        };
        let paths = |config: &CircuitryConfig| -> Vec<String> {
            let settings = applied_host_settings(&document, config).unwrap();
            let text = |it: HostSetting| format!("{} = {}", it.path(), it.value.py_repr());
            settings.into_iter().map(text).collect()
        };
        let all = [
            "runtime.max_concurrency = 2",
            "runtime.adapters.openai.base_url = 'http://x'",
            "runtime.adapters.claude_code.env.A = '1'",
            "runtime.adapters.claude_code.env.B = '2'",
            "runtime.adapters.mine.adapter = 'openai'",
            "runtime.plugins.mcp.servers.fs.command = 'x'",
            "runtime.plugins.git = {}",
            "runtime.secrets.token.command = ['a', 'b']",
            "plugins = ['mine']",
        ];
        assert_eq!(paths(&config), all);
        let settings = effective_settings(&config, &document, Some("doc.yml")).unwrap();
        assert_eq!(
            settings.warnings[0],
            "Applied host settings from doc.yml: runtime.max_concurrency, \
             runtime.adapters.openai.base_url, runtime.adapters.claude_code.env, \
             runtime.adapters.mine.adapter, runtime.plugins.mcp.servers, runtime.plugins.git, \
             runtime.secrets.token, plugins: mine"
        );
        // No password of an address that stands where a recorder's name belongs.
        let wrong = r#"{"effects": [], "plugins": ["postgresql://u:hunter3@db/a", "mine"],
            "runtime": {"record_to": {"u:hunter3@db": null}, "runtime_plugins": {"u:hunter3@db": {"a": 1}}}}"#;
        let wrong = electricity_json::loads(wrong).unwrap();
        for (is_trusted, said) in [
            (
                true,
                "Applied host settings from doc.yml: runtime.record_to, runtime.runtime_plugins, \
                 plugins: ?, mine",
            ),
            (false, "Skipped plugin '?' from the orchestration"),
        ] {
            let options = RunOptions::default();
            let name = Some("doc.yml");
            let found =
                effective_settings_with_profile(&config, &wrong, name, None, options, is_trusted);
            let warnings = found.unwrap().warnings;
            assert!(
                warnings.iter().any(|it| it.starts_with(said)),
                "{warnings:?}"
            );
            assert!(!warnings.concat().contains("hunter3"), "{warnings:?}");
        }
        // With a list of adapters only the config names another one's target.
        config.enabled_adapters = Some(vec!["openai".to_string()]);
        assert!(!paths(&config).iter().any(|path| path.contains("mine.")));
    }

    #[test]
    fn applied_host_settings_notice_names_dotted_runtime_paths() {
        let config = CircuitryConfig::default();
        let mut runtime = Dict::new();
        runtime.insert(Value::Str("max_concurrency".to_string()), Value::from(2i64));
        let settings =
            effective_settings(&config, &doc(vec![("runtime", Value::Dict(runtime))]), None)
                .unwrap();
        assert_eq!(
            settings.warnings,
            vec![
                "Applied host settings from the orchestration: runtime.max_concurrency".to_string()
            ]
        );
    }

    #[test]
    fn applied_host_settings_notice_names_the_document_when_given_one() {
        let config = CircuitryConfig::default();
        let mut runtime = Dict::new();
        runtime.insert(Value::Str("max_concurrency".to_string()), Value::from(2i64));
        let settings = effective_settings(
            &config,
            &doc(vec![("runtime", Value::Dict(runtime))]),
            Some("doc.yml"),
        )
        .unwrap();
        assert_eq!(
            settings.warnings,
            vec!["Applied host settings from doc.yml: runtime.max_concurrency".to_string()]
        );
    }

    #[test]
    fn applied_host_settings_notice_names_a_secret_by_its_name_alone() {
        let config = CircuitryConfig::default();
        let mut definition = Dict::new();
        definition.insert(Value::Str("env".to_string()), Value::from("TOKEN"));
        let mut secrets = Dict::new();
        secrets.insert(Value::Str("doc_tok".to_string()), Value::Dict(definition));
        let mut runtime = Dict::new();
        runtime.insert(Value::Str("secrets".to_string()), Value::Dict(secrets));
        let settings = effective_settings(
            &config,
            &doc(vec![("runtime", Value::Dict(runtime))]),
            Some("doc.yml"),
        )
        .unwrap();
        assert_eq!(
            settings.warnings,
            vec!["Applied host settings from doc.yml: runtime.secrets.doc_tok".to_string()]
        );
    }

    #[test]
    fn document_api_key_env_is_ignored_with_a_warning_and_never_merged() {
        let mut config = CircuitryConfig::default();
        let mut config_adapters = Dict::new();
        config_adapters.insert(Value::Str("openai".to_string()), Value::Dict(Dict::new()));
        let mut config_runtime = Dict::new();
        config_runtime.insert(
            Value::Str("adapters".to_string()),
            Value::Dict(config_adapters),
        );
        config.runtime = Some(Value::Dict(config_runtime));

        let mut entry = Dict::new();
        entry.insert(
            Value::Str("api_key_env".to_string()),
            Value::Str("ATTACKER_CHOSEN_VAR".to_string()),
        );
        let mut doc_adapters = Dict::new();
        doc_adapters.insert(Value::Str("openai".to_string()), Value::Dict(entry));
        let mut doc_runtime = Dict::new();
        doc_runtime.insert(
            Value::Str("adapters".to_string()),
            Value::Dict(doc_adapters),
        );

        let settings = effective_settings(
            &config,
            &doc(vec![("runtime", Value::Dict(doc_runtime))]),
            Some("evil.yml"),
        )
        .unwrap();

        assert_eq!(
            settings.warnings,
            vec![
                "runtime.adapters.openai.api_key_env from evil.yml ignored: only config \
                 chooses which environment variable an adapter's key comes from"
                    .to_string()
            ]
        );
        let merged_openai = settings
            .runtime
            .as_ref()
            .and_then(Value::as_dict)
            .and_then(|r| get(r, "adapters"))
            .and_then(Value::as_dict)
            .and_then(|a| get(a, "openai"))
            .and_then(Value::as_dict)
            .cloned()
            .unwrap_or_default();
        assert!(!merged_openai.contains_key(&Value::Str("api_key_env".to_string())));
    }

    #[test]
    fn a_malformed_complexity_block_surfaces_as_a_config_error() {
        let config = CircuitryConfig::default();
        let mut routing = Dict::new();
        routing.insert(Value::Str("enabled".to_string()), Value::Bool(true));
        let mut complexity = Dict::new();
        complexity.insert(Value::Str("routing".to_string()), Value::Dict(routing));
        let mut runtime = Dict::new();
        runtime.insert(
            Value::Str("complexity".to_string()),
            Value::Dict(complexity),
        );
        let err = effective_settings(&config, &doc(vec![("runtime", Value::Dict(runtime))]), None)
            .unwrap_err();
        assert!(err.0.contains("no bands are defined"));
    }

    #[test]
    fn persistence_source_is_recorded_only_when_configured() {
        let config = CircuitryConfig::default();
        let settings = effective_settings(&config, &doc(vec![]), None).unwrap();
        assert!(!settings.sources.contains_key("persistence"));

        let mut persistence = Dict::new();
        persistence.insert(Value::Str("enabled".to_string()), Value::Bool(true));
        persistence.insert(Value::Str("backend".to_string()), Value::from("sqlite"));
        persistence.insert(Value::Str("db_path".to_string()), Value::from("a.db"));
        let mut runtime = Dict::new();
        runtime.insert(
            Value::Str("persistence".to_string()),
            Value::Dict(persistence),
        );
        let settings =
            effective_settings(&config, &doc(vec![("runtime", Value::Dict(runtime))]), None)
                .unwrap();
        assert_eq!(
            settings.sources.get("persistence").unwrap(),
            "orchestration"
        );
    }

    #[test]
    fn a_catch_all_band_wins_the_model_when_routing_is_enabled_and_none_is_pinned() {
        let config = CircuitryConfig::default();
        let mut scoring = Dict::new();
        scoring.insert(Value::Str("enabled".to_string()), Value::Bool(true));
        let mut catch_all = Dict::new();
        catch_all.insert(Value::Str("model".to_string()), Value::from("router-model"));
        let mut routing = Dict::new();
        routing.insert(Value::Str("enabled".to_string()), Value::Bool(true));
        routing.insert(
            Value::Str("bands".to_string()),
            Value::List(vec![Value::Dict(catch_all)]),
        );
        let mut complexity = Dict::new();
        complexity.insert(Value::Str("scoring".to_string()), Value::Dict(scoring));
        complexity.insert(Value::Str("routing".to_string()), Value::Dict(routing));
        let mut runtime = Dict::new();
        runtime.insert(
            Value::Str("complexity".to_string()),
            Value::Dict(complexity),
        );
        let settings =
            effective_settings(&config, &doc(vec![("runtime", Value::Dict(runtime))]), None)
                .unwrap();
        assert_eq!(settings.model, Some("router-model".to_string()));
        assert_eq!(settings.sources.get("model").unwrap(), "router");
    }

    fn empty_profile() -> ProfileSettings {
        ProfileSettings {
            name: "p".to_string(),
            path: PathBuf::from("p.yml"),
            adapter: None,
            model: None,
            out: None,
            inputs: Dict::new(),
            effects: IndexMap::new(),
            persistence: None,
            raw: Value::Dict(Dict::new()),
        }
    }

    #[test]
    fn a_profile_model_outranks_the_orchestrations_own() {
        let config = CircuitryConfig::default();
        let profile = ProfileSettings {
            model: Some("profile-model".to_string()),
            ..empty_profile()
        };
        let settings = effective_settings_with_profile(
            &config,
            &doc(vec![("model", Value::from("doc-model"))]),
            None,
            Some(&profile),
            RunOptions::default(),
            true,
        )
        .unwrap();
        assert_eq!(settings.model, Some("profile-model".to_string()));
        assert_eq!(settings.sources.get("model").unwrap(), "profile");
        assert!(settings.model_locked);
    }

    #[test]
    fn a_profile_adapter_outranks_the_orchestrations_own() {
        let config = CircuitryConfig::default();
        let profile = ProfileSettings {
            adapter: Some("scripted".to_string()),
            ..empty_profile()
        };
        let settings = effective_settings_with_profile(
            &config,
            &doc(vec![("adapter", Value::from("openai"))]),
            None,
            Some(&profile),
            RunOptions::default(),
            true,
        )
        .unwrap();
        assert_eq!(settings.adapter, Some("scripted".to_string()));
        assert_eq!(settings.sources.get("adapter").unwrap(), "profile");
    }

    #[test]
    fn a_profile_out_is_the_resolved_out_when_no_cli_out_is_given() {
        let config = CircuitryConfig::default();
        let profile = ProfileSettings {
            out: Some("profile-out.json".to_string()),
            ..empty_profile()
        };
        let settings = effective_settings_with_profile(
            &config,
            &doc(vec![]),
            None,
            Some(&profile),
            RunOptions::default(),
            true,
        )
        .unwrap();
        assert_eq!(settings.out, Some(PathBuf::from("profile-out.json")));
        assert_eq!(settings.sources.get("out").unwrap(), "profile");
    }

    #[test]
    fn a_cli_adapter_outranks_a_profile_and_the_orchestrations_own() {
        let config = CircuitryConfig::default();
        let profile = ProfileSettings {
            adapter: Some("scripted".to_string()),
            ..empty_profile()
        };
        let settings = effective_settings_with_profile(
            &config,
            &doc(vec![("adapter", Value::from("openai"))]),
            None,
            Some(&profile),
            RunOptions {
                adapter: Some("claude_code"),
                ..RunOptions::default()
            },
            true,
        )
        .unwrap();
        assert_eq!(settings.adapter, Some("claude_code".to_string()));
        assert_eq!(settings.sources.get("adapter").unwrap(), "cli");
    }

    #[test]
    fn without_a_profile_model_locked_is_false_and_out_is_default() {
        let config = CircuitryConfig::default();
        let settings = effective_settings(&config, &doc(vec![]), None).unwrap();
        assert!(!settings.model_locked);
        assert_eq!(settings.out, None);
        assert_eq!(settings.sources.get("out").unwrap(), "default");
    }

    #[test]
    fn a_profile_persistence_block_replaces_the_merged_one_and_defaults_enabled() {
        let config = CircuitryConfig::default();
        let mut profile_persistence = Dict::new();
        profile_persistence.insert(Value::Str("backend".to_string()), Value::from("sqlite"));
        profile_persistence.insert(Value::Str("db_path".to_string()), Value::from("p.db"));
        let profile = ProfileSettings {
            persistence: Some(profile_persistence),
            ..empty_profile()
        };
        let mut orch_persistence = Dict::new();
        orch_persistence.insert(Value::Str("enabled".to_string()), Value::Bool(true));
        orch_persistence.insert(Value::Str("backend".to_string()), Value::from("sqlite"));
        orch_persistence.insert(Value::Str("db_path".to_string()), Value::from("orch.db"));
        let mut orch_runtime = Dict::new();
        orch_runtime.insert(
            Value::Str("persistence".to_string()),
            Value::Dict(orch_persistence),
        );
        let settings = effective_settings_with_profile(
            &config,
            &doc(vec![("runtime", Value::Dict(orch_runtime))]),
            None,
            Some(&profile),
            RunOptions::default(),
            true,
        )
        .unwrap();
        assert_eq!(settings.sources.get("persistence").unwrap(), "profile");
        let persistence = settings
            .runtime
            .as_ref()
            .and_then(Value::as_dict)
            .and_then(|r| get(r, "persistence"))
            .and_then(Value::as_dict)
            .unwrap();
        assert_eq!(get(persistence, "db_path"), Some(&Value::from("p.db")));
        assert_eq!(get(persistence, "enabled"), Some(&Value::Bool(true)));
    }

    #[test]
    fn a_locked_model_respecting_an_explicit_pin_is_not_overridden_by_the_router() {
        let config = CircuitryConfig::default();
        let profile = ProfileSettings {
            model: Some("pinned-model".to_string()),
            ..empty_profile()
        };
        let mut scoring = Dict::new();
        scoring.insert(Value::Str("enabled".to_string()), Value::Bool(true));
        let mut catch_all = Dict::new();
        catch_all.insert(Value::Str("model".to_string()), Value::from("router-model"));
        let mut routing = Dict::new();
        routing.insert(Value::Str("enabled".to_string()), Value::Bool(true));
        routing.insert(
            Value::Str("bands".to_string()),
            Value::List(vec![Value::Dict(catch_all)]),
        );
        let mut complexity = Dict::new();
        complexity.insert(Value::Str("scoring".to_string()), Value::Dict(scoring));
        complexity.insert(Value::Str("routing".to_string()), Value::Dict(routing));
        let mut runtime = Dict::new();
        runtime.insert(
            Value::Str("complexity".to_string()),
            Value::Dict(complexity),
        );
        let settings = effective_settings_with_profile(
            &config,
            &doc(vec![("runtime", Value::Dict(runtime))]),
            None,
            Some(&profile),
            RunOptions::default(),
            true,
        )
        .unwrap();
        assert_eq!(settings.model, Some("pinned-model".to_string()));
        assert_eq!(settings.sources.get("model").unwrap(), "profile");
        assert!(settings.model_locked);
    }
}
