//! electricity-config: `config.json` -> effective settings for an
//! electricity run (issue #431's Scope section). Ports:
//!
//! - [`resolve_config`]: `cli/config.py::resolve_config`'s explicit-path
//!   branch -- `SANE_DEFAULTS` deep-merged with the named file, then the
//!   `CIRCUITRY_*` environment overlays (`_apply_env_vars`). Electricity's
//!   positional `<config.json>` is always that explicit path (DESIGN.md
//!   §11): there is no global/project config discovery and no
//!   `CIRCUITRY_CONFIG` env var of its own ([`config`] module docs).
//! - [`merge_runtime`]: `cli/effective_settings.py::_merge_runtime` --
//!   a document's `runtime:` block deep-merged over the config's
//!   (`plugins`/`adapters` one level deeper than the rest), with the
//!   shell `allowed_commands` ceiling re-intersected afterward
//!   regardless of trust ([`merge`] module docs).
//! - [`effective_settings`]: `resolve_effective_settings`, narrowed to
//!   the tiers electricity's own CLI has ([`effective_settings`][mod]
//!   module docs).
//! - [`validate_complexity`]/[`validate_persistence`]: the two
//!   pre-checks `electricity-compiler`'s own crate docs listed as a
//!   known divergence until now --
//!   [`complexity::resolve_complexity_settings`] and
//!   [`persistence::validate_persistence_block`]'s own validation,
//!   raising Circuitry's own text for a malformed `runtime.complexity`/
//!   `runtime.persistence` block.
//! - [`allowlist::check_allowlist`]/[`allowlist::allowlists`]/
//!   [`allowlist::capability_allow`]: the `enabled_adapters`/
//!   `enabled_tools`/`enabled_plugins` allowlist seam issue #431
//!   left for this crate to shape ([`allowlist`] module docs).
//! - [`dotenv`]: `python-dotenv`'s own `dotenv_values` parsing and
//!   `${VAR}` interpolation (issue #468) -- the pure parser only;
//!   `electricity-cli` owns the path resolution, ownership/mode checks
//!   and precedence that port `cli/config.py::load_user_env` around it
//!   ([`dotenv`] module docs).
//!
//! [mod]: crate::effective_settings

mod allowlist;
mod capabilities;
mod capability_gate;
mod complexity;
mod config;
pub mod config_trust;
mod default_model_names;
pub mod default_models;
pub mod dotenv;
mod effective_settings;
mod last_run;
mod merge;
mod parsed_stdout;
mod persistence;
pub mod preflight;
mod profile;
mod prompt_sent;
mod recorder_kinds;
pub mod run_limits;
mod runtime_env_secrets;
mod timeout;
mod util;

pub use allowlist::{
    Allowlists, adapter_denial, allowlists, capability_allow, check_allowlist,
    orchestration_denials, profile_provider_denials, provider_token_to_adapter, require_adapter,
    tool_denial, walk_orchestration_refs,
};
pub use capabilities::{
    ASK, ENV, FS_READ, FS_WRITE, FetchedTree, NETWORK, PYTHON_EVAL, Params, SHELL, allow_option,
    cache_root, cached_tree_root, capabilities_of, consented_capabilities, expand_user,
    fetched_tree, image_capabilities, is_cache_path, prompt_capabilities, refusal_message,
    required_capabilities, safe_dir_name, tool_capabilities,
};
pub use capability_gate::{
    APPROVED_FILES_KEY, CAPABILITY_ALLOW_KEY, CAPABILITY_CEILING_KEY, CapabilityConsentError,
    allow_hint, allowed_for_this_run, capabilities_beyond_ceiling, capability_ceiling,
    is_approved_file, require_within_ceiling,
};
pub use complexity::{
    ComplexityBand, ComplexitySettings, DecompositionSettings, RoutingSettings, SCORE_MAX,
    SCORE_MIN, ScoringSettings, SplittingSettings, resolve_complexity_settings,
};
pub use config::{
    CircuitryConfig, ConfigError, ConfigForRun, ConfigLayer, discover_project_config,
    global_config_path, resolve_config, resolve_config_for_run, strerror, trust_store_path,
};
pub use effective_settings::{
    EffectiveSettings, HostSetting, RunOptions, applied_host_settings, effective_settings,
    effective_settings_with_profile,
};
pub use electricity_platform::paths::located;
pub use last_run::{
    LastRun, has_redacted_secrets, last_run_path, read_last_run, redacted_env_pairs,
    redacted_set_pairs, write_last_run,
};
pub use merge::merge_runtime;
pub use parsed_stdout::{drops_parsed_stdout, parsed_stdout_errors};
pub use persistence::{persistence_enabled, recorder_kinds};
pub use profile::{
    HOST_KEYS, ProfileError, ProfileSettings, collect_orchestration_condition_paths,
    collect_orchestration_effect_paths, condition_target_message, profile_name_from_path,
    settings_from_raw, validate_effect_paths, validate_profile_routing_pins,
};
pub use prompt_sent::{PromptSentSetting, prompt_sent_errors, prompt_sent_setting};
pub use runtime_env_secrets::runtime_env_secret_errors;
pub use timeout::{SetTimeout, adapter_timeout_setting, configured_timeout_seconds};

use electricity_value::Value;

/// Issue #431's run-wiring step 6 (inside `resolve_effective_settings`,
/// before the concurrency limiter): `resolve_complexity_settings`'s own
/// validation of *effective_runtime*'s `complexity` block. `document`
/// is accepted (electricity-compiler's own `pipeline::pre_state_checks`
/// calls this with both), but unused -- Circuitry's own
/// `resolve_complexity_settings` reads only the merged `runtime` mapping,
/// never the raw document, and this crate's callers always have that
/// mapping to hand directly.
pub fn validate_complexity(
    document: &Value,
    effective_runtime: Option<&Value>,
) -> Result<(), ConfigError> {
    let _ = document;
    complexity::resolve_complexity_settings(effective_runtime)?;
    Ok(())
}

/// Issue #431's run-wiring step 9 (after the concurrency limiter, before
/// `check_interface_inputs`): `build_persistence_backend`'s own
/// validation of *effective_runtime*'s `persistence` block -- the
/// backend-alias lookup and each backend's own required-field checks,
/// never an actual connection (see [`persistence`] module docs).
/// *document* is accepted for the same reason [`validate_complexity`]
/// accepts it, and is equally unused.
pub fn validate_persistence(
    document: &Value,
    effective_runtime: Option<&Value>,
) -> Result<(), ConfigError> {
    let _ = document;
    persistence::validate_persistence_block(effective_runtime).map_err(ConfigError)
}

#[cfg(test)]
mod tests {
    use super::*;
    use electricity_value::Dict;

    #[test]
    fn validate_complexity_raises_the_same_text_resolve_complexity_settings_would() {
        let mut routing = Dict::new();
        routing.insert(Value::Str("enabled".to_string()), Value::Bool(true));
        let mut complexity = Dict::new();
        complexity.insert(Value::Str("routing".to_string()), Value::Dict(routing));
        let mut runtime = Dict::new();
        runtime.insert(
            Value::Str("complexity".to_string()),
            Value::Dict(complexity),
        );
        let err = validate_complexity(&Value::Dict(Dict::new()), Some(&Value::Dict(runtime)))
            .unwrap_err();
        assert!(err.0.contains("no bands are defined"));
    }

    #[test]
    fn validate_complexity_is_ok_when_the_block_is_absent() {
        assert!(validate_complexity(&Value::Dict(Dict::new()), None).is_ok());
    }

    #[test]
    fn validate_persistence_raises_for_an_unsupported_backend() {
        let mut persistence = Dict::new();
        persistence.insert(Value::Str("enabled".to_string()), Value::Bool(true));
        persistence.insert(Value::Str("backend".to_string()), Value::from("dynamodb"));
        let mut runtime = Dict::new();
        runtime.insert(
            Value::Str("persistence".to_string()),
            Value::Dict(persistence),
        );
        let err = validate_persistence(&Value::Dict(Dict::new()), Some(&Value::Dict(runtime)))
            .unwrap_err();
        assert!(err.0.starts_with("Unsupported persistence backend"));
    }

    #[test]
    fn validate_persistence_is_ok_when_the_block_is_absent() {
        assert!(validate_persistence(&Value::Dict(Dict::new()), None).is_ok());
    }
}
