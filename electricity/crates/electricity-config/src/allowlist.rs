//! `cli/allowlist.py`'s own static `enabled_adapters`/`enabled_tools`
//! enforcement, and the two `runtime_config` entries `cli/runtime_shim.
//! py::run` installs from a resolved [`CircuitryConfig`]
//! (`allowlist_gate.py::install_allowlists`, and the run's own
//! `_capability_allow`) -- the seam issue #431 leaves for
//! this module to shape, documented in `electricity/docs/spec/
//! vm-lanes.md`.
//!
//! **The shape picked (M0-H).** [`check_allowlist`] walks *only* the
//! document's own top-level `adapter:`/tool-`provider:`/prompt-
//! `provider:` text -- not `use:` children (`cli/allowlist.py::
//! check_allowlist`'s own `iter_use_children` loop). `use` was
//! unsupported content in M0-H (issue #431's Scope section) and was
//! refused outright once the structural/compile checks ran; a `use`
//! child's own adapter/tool references were therefore never reachable
//! through *any* M0-H run, so walking them here checked text no run
//! could ever act on. [`check_allowlist`] itself is unchanged by
//! issue #448, item U4(b): it still walks only the
//! top-level document, since this crate (`electricity-config`) cannot
//! depend back on `electricity-compiler`, which is where the walk that
//! finds `use` children now lives (`electricity_compiler::use_children::
//! iter_use_children`/`allowlist_denials`, that crate's own row in
//! `electricity/docs/spec/vm-lanes.md`). `electricity`'s own run wiring
//! calls *that* composed function in place of this module's own
//! [`check_allowlist`] now, so a document whose `use` child violates the
//! allowlist is rejected by this allowlist's own denial message after
//! all, not only by the later refusal. [`orchestration_denials`] (below)
//! is the per-document half both [`check_allowlist`] and that composed
//! walk call, with different `skip_templated`/`include_document_adapter`
//! arguments for the top-level document versus a `use` child.
//! [`walk_orchestration_refs`] still ports every other branch of
//! Circuitry's own walk (`prompt`/`tool`/
//! `dynamic`/`if`/`conditional`/`loop`/`reflector`), even where M0-H's
//! own VM never executes one (`loop`/`reflector`/`prompt` effects are
//! themselves refused) -- this function only reads document *text*, so
//! there is no extra cost to keeping it complete and no VM-side
//! behaviour it could get out of sync with.

use crate::config::CircuitryConfig;
use crate::util::is_truthy;
use electricity_bytecode::condition_tool;
use electricity_value::pycompat::py_strip;
use electricity_value::{Dict, Value};
use std::collections::BTreeSet;

/// `allowlist_gate.py::adapter_denial`.
pub fn adapter_denial(name: &str, allowed: Option<&[String]>) -> Option<String> {
    match allowed {
        None => None,
        Some(list) if list.iter().any(|a| a == name) => None,
        Some(list) => Some(format!(
            "adapter '{name}' not in enabled_adapters allowlist (enabled: {})",
            format_list(list)
        )),
    }
}

/// `allowlist_gate.py::tool_denial`.
pub fn tool_denial(name: &str, allowed: Option<&[String]>) -> Option<String> {
    match allowed {
        None => None,
        Some(list) if list.iter().any(|a| a == name) => None,
        Some(list) => Some(format!(
            "tool '{name}' not in enabled_tools allowlist (enabled: {})",
            format_list(list)
        )),
    }
}

/// Python `repr(list_of_str)` -- `allowed`'s own `{enabled!r}`-style
/// interpolation (`f"... (enabled: {allowed})"`, where `allowed` is a
/// Python `list[str]`, formatted with `str()`, which for a list defers
/// to each element's own `repr()`).
pub(crate) fn format_list(items: &[String]) -> String {
    let inner = items
        .iter()
        .map(|s| Value::Str(s.clone()).py_repr())
        .collect::<Vec<_>>()
        .join(", ");
    format!("[{inner}]")
}

/// `allowlist.py::_provider_token_to_adapter` -- also the per-effect
/// read issue #518 uses to judge whether a profile
/// `provider:` override on an enabled prompt names an adapter
/// Circuitry knows but this build cannot build.
pub fn provider_token_to_adapter(token: &str) -> Option<String> {
    let parsed = py_strip(token);
    if parsed.is_empty() {
        return None;
    }
    match parsed.split_once(':') {
        Some((head, _)) => {
            let head = py_strip(head);
            if head.is_empty() {
                None
            } else {
                Some(head.to_string())
            }
        }
        None => Some(parsed.to_string()),
    }
}

fn get<'a>(dict: &'a Dict, key: &str) -> Option<&'a Value> {
    dict.get(&Value::Str(key.to_string()))
}

fn effect_list<'a>(effect: &'a Dict, key: &str) -> Option<&'a [Value]> {
    get(effect, key).and_then(Value::as_list)
}

/// `allowlist.py::_type_of`: the type *effect* runs as. The compiler trims
/// and lowercases it, so a walk that didn't would miss what it runs.
pub(crate) fn type_of(effect: &Dict) -> String {
    let name = get(effect, "type").and_then(Value::as_str).unwrap_or("");
    py_strip(name).to_lowercase()
}

/// `effect.get("effects") or effect.get("steps")`.
pub(crate) fn effects_or_steps(effect: &Dict) -> Option<&Value> {
    get(effect, "effects")
        .filter(|effects| is_truthy(Some(effects)))
        .or_else(|| get(effect, "steps"))
}

/// `allowlist.py::_walk_effects`.
fn walk_effects(
    effects: Option<&Value>,
    adapters: &mut BTreeSet<String>,
    tools: &mut BTreeSet<String>,
) {
    let Some(Value::List(effects)) = effects else {
        return;
    };
    for effect in effects {
        let Some(effect) = effect.as_dict() else {
            continue;
        };
        match type_of(effect).as_str() {
            "prompt" => {
                if let Some(primary) = get(effect, "provider").and_then(Value::as_str) {
                    if let Some(name) = provider_token_to_adapter(primary) {
                        adapters.insert(name);
                    }
                }
                for token in effect_list(effect, "provider_fallbacks").unwrap_or(&[]) {
                    if let Some(token) = token.as_str() {
                        if let Some(name) = provider_token_to_adapter(token) {
                            adapters.insert(name);
                        }
                    }
                }
            }
            "tool" => {
                if let Some(provider) = get(effect, "provider").and_then(Value::as_str) {
                    let provider = py_strip(provider);
                    if !provider.is_empty() {
                        tools.insert(provider.to_string());
                    }
                }
            }
            "dynamic" => {
                walk_effects(effects_or_steps(effect), adapters, tools);
                walk_effects(get(effect, "finally"), adapters, tools);
            }
            "if" | "conditional" => {
                tools.extend(condition_tool(effect).map(str::to_string));
                walk_effects(get(effect, "then"), adapters, tools);
                walk_effects(get(effect, "else"), adapters, tools);
            }
            "loop" => {
                tools.extend(condition_tool(effect).map(str::to_string));
                walk_effects(get(effect, "body"), adapters, tools);
            }
            "reflector" => {
                walk_effects(effects_or_steps(effect), adapters, tools);
            }
            _ => {}
        }
    }
}

/// `allowlist.py::walk_orchestration_refs`.
pub fn walk_orchestration_refs(
    document: &Value,
    include_document_adapter: bool,
) -> (BTreeSet<String>, BTreeSet<String>) {
    let mut adapters = BTreeSet::new();
    let mut tools = BTreeSet::new();
    if let Some(orch) = document.as_dict() {
        if include_document_adapter {
            if let Some(top_adapter) = get(orch, "adapter").and_then(Value::as_str) {
                let top_adapter = py_strip(top_adapter);
                if !top_adapter.is_empty() {
                    adapters.insert(top_adapter.to_string());
                }
            }
        }
        // `orch.get("effects") or orch.get("steps")`: Python's `or`
        // falls back on an explicit `null`/`[]` `effects`, not only an
        // absent one.
        walk_effects(effects_or_steps(orch), &mut adapters, &mut tools);
        walk_effects(get(orch, "finally"), &mut adapters, &mut tools);
    }
    (adapters, tools)
}

/// `allowlist.py::orchestration_denials`. Public (issue #448, item
/// U4): *skip_templated* and
/// *include_document_adapter* are Python's own named keyword
/// parameters -- `cli/allowlist.py::check_allowlist`'s own per-child
/// loop passes `skip_templated=True, include_document_adapter=False`
/// for each `use` child it walks (`iter_use_children`), never for the
/// top-level document itself ([`check_allowlist`]'s own call below).
/// The `use` effect's own runtime check (vm-lanes.md's `exec/use_.rs`
/// row) calls this directly, per freshly-loaded child, the same way.
///
/// *skip_templated* leaves a name with a Mustache tag in it (an
/// unrendered `inline:` child's `provider: "{{input.tool}}"`) unjudged:
/// it only becomes a name once rendered, and the run-time gate checks
/// it then.
pub fn orchestration_denials(
    document: &Value,
    enabled_adapters: Option<&[String]>,
    enabled_tools: Option<&[String]>,
    skip_templated: bool,
    include_document_adapter: bool,
) -> Vec<String> {
    let (adapter_refs, tool_refs) = walk_orchestration_refs(document, include_document_adapter);
    let skip = |name: &str| skip_templated && name.contains("{{");
    let mut errors: Vec<String> = adapter_refs
        .iter()
        .filter(|name| !skip(name))
        .filter_map(|name| adapter_denial(name, enabled_adapters))
        .collect();
    errors.extend(
        tool_refs
            .iter()
            .filter(|name| !skip(name))
            .filter_map(|name| tool_denial(name, enabled_tools)),
    );
    errors
}

/// `allowlist.py::check_allowlist`, narrowed as this module's own doc
/// comment describes.
pub fn check_allowlist(document: &Value, config: &CircuitryConfig) -> Vec<String> {
    orchestration_denials(
        document,
        config.enabled_adapters.as_deref(),
        config.enabled_tools.as_deref(),
        false,
        true,
    )
}

/// `allowlist_gate.py::require_adapter`: *name*, canonicalised the way
/// `build_adapter` canonicalises it (`.strip().lower()`), must be in
/// *allowed* (`None` is default-open) -- preflight's own run-default
/// adapter resolution, right before the build (`cli/runtime_shim.py:917`).
pub fn require_adapter(name: &str, allowed: Option<&[String]>) -> Result<(), String> {
    let normalized = electricity_value::pycompat::py_strip(name).to_lowercase();
    match adapter_denial(&normalized, allowed) {
        Some(denial) => Err(denial),
        None => Ok(()),
    }
}

/// `allowlist.py::profile_provider_denials`: a profile's per-effect
/// `provider` overrides are checked on their own, since a profile swaps
/// an effect's adapter after the document itself was already checked.
/// *effects* is `ProfileSettings::effects`, already sorted by
/// `IndexMap`'s own insertion order from the raw YAML -- Python's own
/// `sorted(effects)` reorders by path, so this sorts explicitly too.
pub fn profile_provider_denials(
    effects: &indexmap::IndexMap<String, Dict>,
    enabled_adapters: Option<&[String]>,
) -> Vec<String> {
    let mut paths: Vec<&String> = effects.keys().collect();
    paths.sort();
    paths
        .into_iter()
        .filter_map(|path| {
            let token = get(&effects[path], "provider").and_then(Value::as_str)?;
            let name = provider_token_to_adapter(token)?;
            let denial = adapter_denial(&name, enabled_adapters)?;
            Some(format!("profile override for '{path}': {denial}"))
        })
        .collect()
}

/// `allowlist_gate.py::ALLOWLISTS_KEY`'s own value shape
/// (`{"adapters": [...] | None, "tools": [...] | None}`) --
/// `install_allowlists`'s own run-time write, here as a typed pair
/// issue #431's run wiring installs into its own
/// `runtime_config` bag.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Allowlists {
    pub adapters: Option<Vec<String>>,
    pub tools: Option<Vec<String>>,
}

/// `allowlist_gate.py::install_allowlists`'s own resolved value, read
/// off a [`CircuitryConfig`] directly (electricity has no separate
/// `enabled_adapters`/`enabled_tools` CLI override to rank above it).
pub fn allowlists(config: &CircuitryConfig) -> Allowlists {
    Allowlists {
        adapters: config.enabled_adapters.clone(),
        tools: config.enabled_tools.clone(),
    }
}

/// `runtime_config["_capability_allow"]`: `--allow-capabilities`' own
/// parsed set, deduplicated and sorted (`cli/app.py::
/// _parse_allow_capabilities` already returns a `frozenset`, so `cli/
/// runtime_shim.py::run`'s own `sorted(req.allow_capabilities)` is
/// sorting an already-distinct set) -- this lands verbatim in `state.
/// runtime.effective_settings.runtime._capability_allow` on every run
/// (every conformance case's own `expected.out.json` carries it), so a
/// repeated name on the command line (`--allow-capabilities
/// shell,shell`) must not survive into a second engine's own output as
/// a duplicate. Also read by a `use: ref:` child's own capability-
/// consent re-check (`core/use.py::UseRuntime._capability_allow_
/// override`), which electricity does not build yet (DESIGN.md's own
/// `use: {ref: ...}` refusal) -- that half of the port has no
/// observable effect on any document electricity runs today, kept so a
/// later `use: ref:` port finds the plumbing already in place.
pub fn capability_allow(allow_capabilities: &[String]) -> Vec<String> {
    let mut sorted = allow_capabilities.to_vec();
    sorted.sort();
    sorted.dedup();
    sorted
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc_from_pairs(pairs: Vec<(&str, Value)>) -> Value {
        let mut dict = Dict::new();
        for (k, v) in pairs {
            dict.insert(Value::Str(k.to_string()), v);
        }
        Value::Dict(dict)
    }

    #[test]
    fn a_default_open_allowlist_denies_nothing() {
        assert_eq!(adapter_denial("openai", None), None);
        assert_eq!(tool_denial("shell", None), None);
    }

    #[test]
    fn require_adapter_normalizes_before_checking() {
        let allowed = vec!["scripted".to_string()];
        assert!(require_adapter(" Scripted ", Some(&allowed)).is_ok());
        let err = require_adapter("ollama", Some(&allowed)).unwrap_err();
        assert_eq!(
            err,
            "adapter 'ollama' not in enabled_adapters allowlist (enabled: ['scripted'])"
        );
    }

    #[test]
    fn require_adapter_is_default_open_with_no_allowlist() {
        assert!(require_adapter("anything", None).is_ok());
    }

    #[test]
    fn profile_provider_denials_names_the_effect_path() {
        let mut effects = indexmap::IndexMap::new();
        let mut override_dict = Dict::new();
        override_dict.insert(Value::Str("provider".to_string()), Value::from("ollama"));
        effects.insert("step".to_string(), override_dict);
        let allowed = vec!["scripted".to_string()];
        let denials = profile_provider_denials(&effects, Some(&allowed));
        assert_eq!(
            denials,
            vec![
                "profile override for 'step': adapter 'ollama' not in enabled_adapters allowlist (enabled: ['scripted'])"
                    .to_string()
            ]
        );
    }

    #[test]
    fn profile_provider_denials_is_empty_when_every_override_is_allowed() {
        let mut effects = indexmap::IndexMap::new();
        let mut override_dict = Dict::new();
        override_dict.insert(Value::Str("provider".to_string()), Value::from("scripted"));
        effects.insert("step".to_string(), override_dict);
        let allowed = vec!["scripted".to_string()];
        assert!(profile_provider_denials(&effects, Some(&allowed)).is_empty());
    }

    #[test]
    fn a_strict_allowlist_denies_an_unlisted_name() {
        let allowed = vec!["ollama".to_string()];
        let denial = adapter_denial("openai", Some(&allowed)).unwrap();
        assert_eq!(
            denial,
            "adapter 'openai' not in enabled_adapters allowlist (enabled: ['ollama'])"
        );
    }

    #[test]
    fn walk_collects_a_tool_effects_provider() {
        let mut tool_effect = Dict::new();
        tool_effect.insert(Value::Str("type".to_string()), Value::from("tool"));
        tool_effect.insert(Value::Str("provider".to_string()), Value::from("json"));
        let document = doc_from_pairs(vec![(
            "effects",
            Value::List(vec![Value::Dict(tool_effect)]),
        )]);
        let (adapters, tools) = walk_orchestration_refs(&document, true);
        assert!(adapters.is_empty());
        assert_eq!(tools, BTreeSet::from(["json".to_string()]));
    }

    fn condition_effect(etype: &str, field: &str, mode: &str) -> Value {
        let mut condition = Dict::new();
        condition.insert(Value::Str("mode".to_string()), Value::from(mode));
        let mut effect = Dict::new();
        effect.insert(Value::Str("type".to_string()), Value::from(etype));
        effect.insert(Value::Str(field.to_string()), Value::Dict(condition));
        Value::Dict(effect)
    }

    #[test]
    fn walk_collects_the_tool_a_decision_condition_asks_through() {
        for (etype, field) in [("if", "if"), ("conditional", "if"), ("loop", "while")] {
            for (mode, expected) in [
                ("decision", BTreeSet::from(["systemone".to_string()])),
                ("model", BTreeSet::new()),
                ("cel", BTreeSet::new()),
            ] {
                for place in ["effects", "finally"] {
                    let effect = condition_effect(etype, field, mode);
                    let document = doc_from_pairs(vec![(place, Value::List(vec![effect]))]);
                    let (adapters, tools) = walk_orchestration_refs(&document, true);
                    assert!(adapters.is_empty());
                    assert_eq!(tools, expected, "{etype} {mode} in {place}");
                }
            }
        }
    }

    #[test]
    fn walk_recurses_through_dynamic_if_and_loop() {
        let mut inner_tool = Dict::new();
        inner_tool.insert(Value::Str("type".to_string()), Value::from("tool"));
        inner_tool.insert(Value::Str("provider".to_string()), Value::from("shell"));
        let mut if_effect = Dict::new();
        if_effect.insert(Value::Str("type".to_string()), Value::from("if"));
        if_effect.insert(
            Value::Str("then".to_string()),
            Value::List(vec![Value::Dict(inner_tool)]),
        );
        let mut dynamic = Dict::new();
        dynamic.insert(Value::Str("type".to_string()), Value::from("dynamic"));
        dynamic.insert(
            Value::Str("effects".to_string()),
            Value::List(vec![Value::Dict(if_effect)]),
        );
        let document = doc_from_pairs(vec![("effects", Value::List(vec![Value::Dict(dynamic)]))]);
        let (_, tools) = walk_orchestration_refs(&document, true);
        assert_eq!(tools, BTreeSet::from(["shell".to_string()]));
    }

    #[test]
    fn check_allowlist_denies_an_unlisted_tool() {
        let mut tool_effect = Dict::new();
        tool_effect.insert(Value::Str("type".to_string()), Value::from("tool"));
        tool_effect.insert(Value::Str("provider".to_string()), Value::from("shell"));
        let document = doc_from_pairs(vec![(
            "effects",
            Value::List(vec![Value::Dict(tool_effect)]),
        )]);
        let config = CircuitryConfig {
            enabled_tools: Some(vec!["json".to_string()]),
            ..CircuitryConfig::default()
        };
        let errors = check_allowlist(&document, &config);
        assert_eq!(errors.len(), 1);
        assert!(errors[0].contains("tool 'shell'"));
    }

    #[test]
    fn check_allowlist_denies_a_decision_condition_whose_tool_is_unlisted() {
        let document = doc_from_pairs(vec![(
            "effects",
            Value::List(vec![condition_effect("loop", "while", "decision")]),
        )]);
        let config = |tool: &str| CircuitryConfig {
            enabled_tools: Some(vec![tool.to_string()]),
            ..CircuitryConfig::default()
        };
        assert_eq!(
            check_allowlist(&document, &config("json")),
            vec!["tool 'systemone' not in enabled_tools allowlist (enabled: ['json'])"]
        );
        assert!(check_allowlist(&document, &config("systemone")).is_empty());
    }

    #[test]
    fn capability_allow_is_empty_with_no_allow_capabilities() {
        assert_eq!(capability_allow(&[]), Vec::<String>::new());
    }

    #[test]
    fn capability_allow_sorts_the_given_names() {
        assert_eq!(
            capability_allow(&["network".to_string(), "shell".to_string()]),
            vec!["network".to_string(), "shell".to_string()]
        );
        assert_eq!(
            capability_allow(&["shell".to_string(), "fs-write".to_string()]),
            vec!["fs-write".to_string(), "shell".to_string()]
        );
    }

    #[test]
    fn capability_allow_deduplicates_a_repeated_name() {
        assert_eq!(
            capability_allow(&["shell".to_string(), "shell".to_string()]),
            vec!["shell".to_string()]
        );
    }

    #[test]
    fn orchestration_denials_skips_a_templated_name_only_when_asked() {
        let mut tool_effect = Dict::new();
        tool_effect.insert(Value::Str("type".to_string()), Value::from("tool"));
        tool_effect.insert(
            Value::Str("provider".to_string()),
            Value::from("{{input.tool}}"),
        );
        let document = doc_from_pairs(vec![(
            "effects",
            Value::List(vec![Value::Dict(tool_effect)]),
        )]);
        let enabled_tools = vec!["json".to_string()];

        // A top-level document is judged as written -- a literal template
        // there is not going to render into something else.
        let strict = orchestration_denials(&document, None, Some(&enabled_tools), false, true);
        assert_eq!(strict.len(), 1);

        // A `use` child's own templated provider is left unjudged here --
        // it only becomes a name once rendered.
        let skipped = orchestration_denials(&document, None, Some(&enabled_tools), true, true);
        assert!(skipped.is_empty());
    }

    #[test]
    fn orchestration_denials_can_leave_the_document_adapter_out() {
        let document = doc_from_pairs(vec![("adapter", Value::from("openai"))]);
        let enabled_adapters = vec!["ollama".to_string()];

        let with_document_adapter =
            orchestration_denials(&document, Some(&enabled_adapters), None, false, true);
        assert_eq!(with_document_adapter.len(), 1);

        // A `use` child's own top-level `adapter:` is dead text (it runs
        // on the adapter object its parent already built), so a child's
        // own walk never judges it.
        let without_document_adapter =
            orchestration_denials(&document, Some(&enabled_adapters), None, false, false);
        assert!(without_document_adapter.is_empty());
    }
}
