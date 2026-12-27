//! `circuitry/default_models.py`, ported: the model each adapter uses when
//! nobody chose one, and what an error says about it. The names themselves
//! are generated ([`crate::default_model_names`]).

use crate::default_model_names::{CHOOSES_ITS_OWN_MODEL, DEFAULT_MODELS};
use crate::util::get;
use electricity_value::Value;

/// `UNCHOSEN_MODEL_KEY`: the `runtime_config` key holding the global default
/// model when nobody chose one; absent otherwise.
pub const UNCHOSEN_MODEL_KEY: &str = "_unchosen_model";

/// `PROFILE_MODEL_KEY`: the `runtime_config` key, `true` inside a document
/// whose `use` step a profile gave a model.
pub const PROFILE_MODEL_KEY: &str = "_profile_model";

/// `UnchosenModel`: what a call to one adapter uses when nobody chose a model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnchosenModel {
    /// Empty when no model is sent.
    pub model: String,
    /// `sources["model"]`: `config` or `default`.
    pub source: &'static str,
    /// Whether `model` is the adapter's entry in [`DEFAULT_MODELS`].
    pub built_in: bool,
}

/// `DEFAULT_MODELS[adapter]`, `""` for an adapter without one.
pub fn built_in_default(adapter: &str) -> &'static str {
    DEFAULT_MODELS
        .iter()
        .find(|(name, _)| *name == adapter)
        .map_or("", |(_, model)| model)
}

/// `unchosen_model`: `runtime.adapters.<name>.default_model`, else the
/// adapter's built-in default (an alias has its target's), else none for an
/// adapter that picks one itself, else *global_default*.
pub fn unchosen_model(
    adapter_name: &str,
    runtime: Option<&Value>,
    global_default: &str,
) -> UnchosenModel {
    let normalized = |name: &str| electricity_value::pycompat::py_strip(name).to_lowercase();
    let mut name = normalized(adapter_name);
    let entry = runtime
        .and_then(Value::as_dict)
        .and_then(|runtime| get(runtime, "adapters"))
        .and_then(Value::as_dict)
        .and_then(|adapters| get(adapters, &name))
        .and_then(Value::as_dict);
    let text = |key: &str| {
        entry
            .and_then(|entry| get(entry, key))
            .and_then(Value::as_str)
    };
    let choice = |model: &str, source, built_in| UnchosenModel {
        model: model.to_string(),
        source,
        built_in,
    };
    if let Some(configured) = text("default_model").filter(|model| !model.is_empty()) {
        return choice(configured, "config", false);
    }
    if let Some(target) = text("adapter") {
        name = normalized(target);
    }
    match built_in_default(&name) {
        "" if CHOOSES_ITS_OWN_MODEL.contains(&name.as_str()) => choice("", "default", false),
        "" => choice(global_default, "config", false),
        model => choice(model, "default", true),
    }
}

/// The global default model, when nobody chose one for this run.
pub fn global_default_if_unchosen(runtime_config: &Value) -> Option<&str> {
    get(runtime_config.as_dict()?, UNCHOSEN_MODEL_KEY)?.as_str()
}

/// Whether the model of the run is the one that a profile gave the `use` step
/// that called this document ([`PROFILE_MODEL_KEY`]).
pub fn is_profile_model(runtime_config: &Value) -> bool {
    runtime_config
        .as_dict()
        .and_then(|config| get(config, PROFILE_MODEL_KEY))
        == Some(&Value::Bool(true))
}

/// `model_argument`: *model*, the run's own, as the adapter gets it. Empty
/// when it is the adapter's built-in default and nobody chose it: the adapter
/// then fills in the same name, and knows where it came from when the
/// provider doesn't have it.
pub fn model_argument<'a>(adapter_name: &str, model: &'a str, runtime_config: &Value) -> &'a str {
    match global_default_if_unchosen(runtime_config) {
        Some(global_default) => {
            let choice = unchosen_model(adapter_name, Some(runtime_config), global_default);
            if choice.built_in && choice.model == model {
                ""
            } else {
                model
            }
        }
        None => model,
    }
}

/// `_UNKNOWN_MODEL_PHRASES`: what a provider's 400 says when it doesn't know
/// the model. A 404 says it by itself.
const UNKNOWN_MODEL_PHRASES: &[&str] = &[
    "model_not_found",
    "model_not_available",
    "model_not_supported",
    "model_decommissioned",
    "invalid_model",
    "model not exist",
    "model does not exist",
    "not a valid model",
];

/// `unknown_default_model_hint`: the sentence an error gets when the provider
/// doesn't have the built-in default of *adapter_name* and nobody asked for
/// it; empty for any other failure. *adapter_name* is `None` when somebody
/// chose the model that was sent.
pub fn unknown_default_model_hint(
    adapter_name: Option<&str>,
    status: Option<u16>,
    body: &str,
) -> String {
    let Some(name) = adapter_name else {
        return String::new();
    };
    let unknown = match status {
        Some(404) => true,
        Some(400) => {
            let body = body.to_lowercase();
            UNKNOWN_MODEL_PHRASES
                .iter()
                .any(|phrase| body.contains(phrase))
        }
        _ => false,
    };
    if !unknown {
        return String::new();
    }
    format!(
        "(nobody chose a model, so this is the built-in default of {}: set one with `model:` \
         in the document or `runtime.adapters.{name}.default_model` in the config)",
        Value::Str(name.to_string()).py_repr()
    )
}
