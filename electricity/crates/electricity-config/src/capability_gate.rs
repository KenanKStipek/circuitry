//! `circuitry.capability_gate`, ported -- the run's own consented
//! capability ceiling, and the check a `tool`/`use`/decomposition
//! call makes against it before running.
//!
//! All three are pure reads/set-differences of *runtime_config*. A `tool`
//! effect, a `use` child and a `mode: decision` condition are checked with
//! [`require_within_ceiling`] before they run, a decomposition plan with
//! [`capabilities_beyond_ceiling`] (`cli/document_consent.py`'s own
//! interactive prompt is out of electricity's scope, not just unbuilt).

use electricity_value::Value;
use std::collections::BTreeSet;
use std::fmt;

/// `circuitry.capability_gate.CAPABILITY_CEILING_KEY` -- the
/// `runtime_config` key holding the run's capability ceiling.
pub const CAPABILITY_CEILING_KEY: &str = "_capability_ceiling";

/// `circuitry.capability_gate.APPROVED_FILES_KEY`: the files that the
/// enclosing library document brings along by `use: path:`, as they were
/// approved with it (resolved path -> content digest). Set by the gate, never
/// by a document.
pub const APPROVED_FILES_KEY: &str = "_approved_files";

/// `circuitry.capability_gate.CAPABILITY_ALLOW_KEY`: the capabilities this
/// one run was given on its command line, whatever document asks.
pub const CAPABILITY_ALLOW_KEY: &str = "_capability_allow";

/// `circuitry.capability_gate.CapabilityConsentError` -- a document or
/// generated plan needs a capability nobody consented to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapabilityConsentError {
    pub message: String,
}

impl fmt::Display for CapabilityConsentError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.message)
    }
}

impl std::error::Error for CapabilityConsentError {}

/// `circuitry.capability_gate.capability_ceiling` -- the installed
/// ceiling, or `None` when this run has none (no `_capability_ceiling`
/// key, or one that isn't a list).
pub fn capability_ceiling(runtime_config: &Value) -> Option<BTreeSet<String>> {
    let entry = runtime_config
        .as_dict()?
        .get(&Value::Str(CAPABILITY_CEILING_KEY.to_string()))?;
    match entry {
        Value::List(items) => Some(
            items
                .iter()
                .filter_map(|item| item.as_str().map(str::to_string))
                .collect(),
        ),
        _ => None,
    }
}

/// `circuitry.capability_gate.allowed_for_this_run`: what
/// [`CAPABILITY_ALLOW_KEY`] holds.
pub fn allowed_for_this_run(runtime_config: &Value) -> BTreeSet<String> {
    runtime_config
        .as_dict()
        .and_then(|config| config.get(&Value::from(CAPABILITY_ALLOW_KEY))?.as_list())
        .unwrap_or(&[])
        .iter()
        .filter_map(|name| name.as_str().map(str::to_string))
        .collect()
}

/// `circuitry.capability_gate.is_approved_file`: whether the file at *path*
/// is one that was approved with the enclosing library document, and still
/// what it was then.
pub fn is_approved_file(path: &str, digest: &str, runtime_config: &Value) -> bool {
    runtime_config
        .as_dict()
        .and_then(|config| config.get(&Value::from(APPROVED_FILES_KEY))?.as_dict())
        .and_then(|files| files.get(&Value::from(path))?.as_str())
        == Some(digest)
}

/// `circuitry.capability_gate.capabilities_beyond_ceiling` --
/// *required* capabilities this run's ceiling (if any) does not cover;
/// empty when there is no ceiling installed at all (unrestricted).
pub fn capabilities_beyond_ceiling(
    required: &BTreeSet<String>,
    runtime_config: &Value,
) -> BTreeSet<String> {
    match capability_ceiling(runtime_config) {
        None => BTreeSet::new(),
        Some(ceiling) => required.difference(&ceiling).cloned().collect(),
    }
}

/// `circuitry.capability_gate.allow_hint`: the way past a refusal that `cof
/// trust` can't help with, because only the run finds out what is needed.
pub fn allow_hint(capabilities: &BTreeSet<String>) -> String {
    let names: Vec<&str> = capabilities.iter().map(String::as_str).collect();
    format!(
        "To allow it for one run, pass `--allow-capabilities {}`.",
        names.join(",")
    )
}

/// `circuitry.capability_gate.require_within_ceiling`: `Err` unless
/// *required* fits the run's ceiling.
pub fn require_within_ceiling(
    label: &str,
    required: &BTreeSet<String>,
    runtime_config: &Value,
) -> Result<(), CapabilityConsentError> {
    let beyond = capabilities_beyond_ceiling(required, runtime_config);
    if beyond.is_empty() {
        return Ok(());
    }
    let comma_joined =
        |names: &BTreeSet<String>| names.iter().cloned().collect::<Vec<_>>().join(", ");
    let mut consented = comma_joined(&capability_ceiling(runtime_config).unwrap_or_default());
    if consented.is_empty() {
        consented = "none".to_string();
    }
    Err(CapabilityConsentError {
        message: format!(
            "{label} needs {}, beyond this document's consented capabilities ({consented}). {}",
            comma_joined(&beyond),
            allow_hint(&beyond)
        ),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use electricity_value::Dict;

    fn runtime_config_with_ceiling(names: &[&str]) -> Value {
        let mut dict = Dict::new();
        dict.insert(
            Value::Str(CAPABILITY_CEILING_KEY.to_string()),
            Value::List(names.iter().map(|n| Value::Str(n.to_string())).collect()),
        );
        Value::Dict(dict)
    }

    #[test]
    fn a_requirement_beyond_the_ceiling_is_named_with_what_was_consented_to() {
        let network = BTreeSet::from(["network".to_string()]);
        let refused = |ceiling: &[&str]| {
            let config = runtime_config_with_ceiling(ceiling);
            require_within_ceiling("tool 'systemone'", &network, &config)
                .unwrap_err()
                .message
        };
        assert_eq!(
            refused(&[]),
            "tool 'systemone' needs network, beyond this document's consented capabilities (none). \
             To allow it for one run, pass `--allow-capabilities network`."
        );
        assert_eq!(
            refused(&["shell", "fs-write"]),
            "tool 'systemone' needs network, beyond this document's consented capabilities \
             (fs-write, shell). To allow it for one run, pass `--allow-capabilities network`."
        );
    }

    #[test]
    fn a_requirement_within_the_ceiling_or_without_one_passes() {
        let network = BTreeSet::from(["network".to_string()]);
        for config in [
            runtime_config_with_ceiling(&["network"]),
            Value::Dict(Dict::new()),
        ] {
            assert!(require_within_ceiling("tool 'systemone'", &network, &config).is_ok());
        }
    }

    #[test]
    fn no_ceiling_key_means_unrestricted() {
        assert_eq!(capability_ceiling(&Value::Dict(Dict::new())), None);
    }

    #[test]
    fn capabilities_beyond_ceiling_is_empty_when_unrestricted() {
        let required: BTreeSet<String> = ["shell", "http"].iter().map(|s| s.to_string()).collect();
        assert_eq!(
            capabilities_beyond_ceiling(&required, &Value::Dict(Dict::new())),
            BTreeSet::new()
        );
    }

    #[test]
    fn capabilities_beyond_ceiling_finds_what_the_ceiling_does_not_cover() {
        let runtime_config = runtime_config_with_ceiling(&["shell"]);
        let required: BTreeSet<String> = ["shell", "http"].iter().map(|s| s.to_string()).collect();
        let beyond = capabilities_beyond_ceiling(&required, &runtime_config);
        assert_eq!(beyond, BTreeSet::from(["http".to_string()]));
    }

    #[test]
    fn a_ceiling_covering_everything_required_finds_nothing_beyond_it() {
        let runtime_config = runtime_config_with_ceiling(&["shell", "http"]);
        let required: BTreeSet<String> = ["shell"].iter().map(|s| s.to_string()).collect();
        assert!(capabilities_beyond_ceiling(&required, &runtime_config).is_empty());
    }
}
