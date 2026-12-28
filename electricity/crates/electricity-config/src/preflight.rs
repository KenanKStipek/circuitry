//! The pure half of `cli/runtime_shim.py`'s preflight (issue #495):
//! classification (`classify_preflight_results`, with
//! Python's own hard/soft split) and the two formatters
//! (`format_preflight_errors`/`format_preflight_warnings`). The driver
//! itself -- building each referenced adapter/tool from the config's
//! own runtime block and awaiting `check()` -- cannot live in this
//! crate (it depends only on `electricity-value`/`electricity-json`,
//! and can't reach `electricity-vm`'s `Adapter` trait without a
//! dependency cycle); that half is `electricity` (lib)'s own
//! `src/preflight.rs`.
//!
//! [`CheckResult`] mirrors `electricity_vm::adapter::CheckResult`
//! (itself mirroring `preflight.py::CheckResult`) rather than reusing
//! it, for the same dependency-direction reason.

use crate::allowlist::{effects_or_steps, format_list, type_of, walk_orchestration_refs};
use electricity_bytecode::{ConditionMode, condition_mode, condition_tool};
use electricity_value::Value;
use std::collections::HashMap;

/// `preflight.py::CheckResult`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CheckResult {
    pub ok: bool,
    pub missing: Vec<String>,
    pub message: Option<String>,
}

/// `cli/allowlist.py::AdapterUsage`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdapterUsage {
    pub effect_name: Option<String>,
    pub on_error: String,
    /// The adapters of the effect's attempts after its first attempt on
    /// this one, in order: what a failure on this adapter moves on to.
    /// Empty for a model-mode condition, which has no other attempt.
    pub later_adapters: Vec<String>,
    /// The adapters of the effect's attempts before its first attempt on
    /// this one, in order. When one of them is ready, this adapter is a
    /// spare for the effect (see [`is_spare_usage`]).
    pub earlier_adapters: Vec<String>,
}

fn get<'a>(dict: &'a electricity_value::Dict, key: &str) -> Option<&'a Value> {
    dict.get(&Value::Str(key.to_string()))
}

/// Whether an `if:`/`while:` value is judged by the document's own chat
/// adapter. A condition that is no map reads as `mode: model`, as in
/// `core/decision.py::condition_mode`.
fn asks_the_document_adapter(condition: Option<&Value>) -> bool {
    condition
        .and_then(Value::as_dict)
        .is_none_or(|condition| condition_mode(condition) == ConditionMode::Model)
}

fn normalized_on_error(effect: &electricity_value::Dict, valid: &[&str]) -> String {
    match get(effect, "on_error").and_then(Value::as_str) {
        Some(value) if valid.contains(&value) => value.to_string(),
        _ => "fail".to_string(),
    }
}

/// `allowlist.py::collect_adapter_usages`: for each adapter name the
/// orchestration references, every effect that uses it and that
/// effect's `on_error` handling. Walks only `effects` (never `steps`)
/// at the root, inside `dynamic`/`reflector`, plus the root's and
/// `dynamic`'s own `finally:` -- a different, narrower traversal than
/// [`walk_orchestration_refs`]'s own (that one also reads `steps` and
/// never descends into a model-mode `if`/`while` condition as a usage
/// of its own).
///
/// *run_adapter* is the run's own adapter, a prompt's attempt after its
/// `provider:`, and the first attempt of a prompt without one
/// (`electricity_vm`'s `exec::prompt::build_attempts`); it goes into each
/// usage's `earlier_adapters` or `later_adapters` and records no usage of
/// its own.
pub fn collect_adapter_usages(
    document: &Value,
    run_adapter: Option<&str>,
) -> HashMap<String, Vec<AdapterUsage>> {
    let mut usages = HashMap::new();
    let Some(orch) = document.as_dict() else {
        return usages;
    };
    let default_adapter = get(orch, "adapter")
        .and_then(Value::as_str)
        .map(electricity_value::pycompat::py_strip)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let run_adapter = run_adapter.filter(|s| !s.is_empty());
    walk_effects_usages(
        get(orch, "effects"),
        default_adapter.as_deref(),
        run_adapter,
        &mut usages,
    );
    walk_effects_usages(
        get(orch, "finally"),
        default_adapter.as_deref(),
        run_adapter,
        &mut usages,
    );
    usages
}

fn effect_name_of(effect: &electricity_value::Dict) -> Option<String> {
    get(effect, "name")
        .and_then(Value::as_str)
        .map(str::to_string)
}

fn walk_effects_usages(
    effects: Option<&Value>,
    default_adapter: Option<&str>,
    run_adapter: Option<&str>,
    usages: &mut HashMap<String, Vec<AdapterUsage>>,
) {
    let Some(Value::List(items)) = effects else {
        return;
    };
    for effect in items {
        let Some(effect) = effect.as_dict() else {
            continue;
        };
        let etype = get(effect, "type").and_then(Value::as_str).unwrap_or("");
        let effect_name = effect_name_of(effect);

        match etype {
            "prompt" => {
                let on_error = normalized_on_error(effect, &["fail", "skip", "continue"]);
                let primary = get(effect, "provider").and_then(Value::as_str);
                let primary_adapter = primary.and_then(crate::allowlist::provider_token_to_adapter);
                let adapter_name = primary_adapter
                    .clone()
                    .or_else(|| default_adapter.map(str::to_string));
                let mut fallback_names = Vec::new();
                if let Some(Value::List(fallbacks)) = get(effect, "provider_fallbacks") {
                    for token in fallbacks {
                        if let Some(name) = token
                            .as_str()
                            .and_then(crate::allowlist::provider_token_to_adapter)
                        {
                            fallback_names.push(name);
                        }
                    }
                }
                // The prompt's attempts in `exec::prompt::build_attempts`'s order:
                // its `provider:`, the run's adapter, then its fallbacks. Without
                // `provider:` the first attempt is the run's adapter, or the
                // document's `adapter:` when the run's is not known.
                let first_attempt = primary_adapter
                    .or_else(|| run_adapter.map(str::to_string))
                    .or_else(|| default_adapter.map(str::to_string));
                let attempt_adapters: Vec<String> = first_attempt
                    .into_iter()
                    .chain(run_adapter.map(str::to_string))
                    .chain(fallback_names.iter().cloned())
                    .collect();
                for name in adapter_name.into_iter().chain(fallback_names) {
                    let (earlier_adapters, later_adapters) =
                        match attempt_adapters.iter().position(|attempt| *attempt == name) {
                            Some(first) => (
                                attempt_adapters[..first].to_vec(),
                                attempt_adapters[first + 1..].to_vec(),
                            ),
                            // The document's `adapter:` when the run's adapter is a
                            // different one: the run never tries it.
                            None => (Vec::new(), attempt_adapters.clone()),
                        };
                    usages.entry(name).or_default().push(AdapterUsage {
                        effect_name: effect_name.clone(),
                        on_error: on_error.clone(),
                        later_adapters,
                        earlier_adapters,
                    });
                }
            }
            "dynamic" => {
                walk_effects_usages(get(effect, "effects"), default_adapter, run_adapter, usages);
                walk_effects_usages(get(effect, "finally"), default_adapter, run_adapter, usages);
            }
            "if" | "conditional" => {
                if asks_the_document_adapter(get(effect, "if")) {
                    if let Some(name) = default_adapter {
                        let on_error = normalized_on_error(effect, &["fail", "skip", "continue"]);
                        usages
                            .entry(name.to_string())
                            .or_default()
                            .push(AdapterUsage {
                                effect_name: effect_name.clone(),
                                on_error,
                                later_adapters: Vec::new(),
                                earlier_adapters: Vec::new(),
                            });
                    }
                }
                walk_effects_usages(get(effect, "then"), default_adapter, run_adapter, usages);
                walk_effects_usages(get(effect, "else"), default_adapter, run_adapter, usages);
            }
            "loop" => {
                let while_def = get(effect, "while");
                if while_def.is_some() && asks_the_document_adapter(while_def) {
                    if let Some(name) = default_adapter {
                        let on_error = normalized_on_error(effect, &["fail", "break", "continue"]);
                        usages
                            .entry(name.to_string())
                            .or_default()
                            .push(AdapterUsage {
                                effect_name: effect_name.clone(),
                                on_error,
                                later_adapters: Vec::new(),
                                earlier_adapters: Vec::new(),
                            });
                    }
                }
                walk_effects_usages(get(effect, "body"), default_adapter, run_adapter, usages);
            }
            "reflector" => {
                walk_effects_usages(get(effect, "effects"), default_adapter, run_adapter, usages);
            }
            _ => {}
        }
    }
}

/// `allowlist.py::is_hard_adapter_dependency`: soft only when there is
/// at least one recorded usage and every one of them tolerates failure.
pub fn is_hard_adapter_dependency(name: &str, usages: &HashMap<String, Vec<AdapterUsage>>) -> bool {
    match usages.get(name) {
        None => true,
        Some(items) if items.is_empty() => true,
        Some(items) => items.iter().any(|u| u.on_error == "fail"),
    }
}

/// `allowlist.py::skippable_effect_names`.
pub fn skippable_effect_names(
    name: &str,
    usages: &HashMap<String, Vec<AdapterUsage>>,
) -> Vec<String> {
    usages
        .get(name)
        .into_iter()
        .flatten()
        .filter(|u| u.on_error != "fail")
        .map(|u| effect_name_or_unnamed(u.effect_name.as_deref()))
        .collect()
}

/// `allowlist.py::is_spare_usage`: whether the effect reaches this
/// usage's adapter only as a spare -- an attempt before it is on an
/// adapter not in *unavailable*, which answers first. A spare never makes
/// the adapter a dependency of the effect.
pub fn is_spare_usage(usage: &AdapterUsage, unavailable: &[String]) -> bool {
    usage
        .earlier_adapters
        .iter()
        .any(|earlier| !unavailable.contains(earlier))
}

/// `allowlist.py::dependent_usages`: *usages* without the spare ones
/// ([`is_spare_usage`]); an adapter left with no usage has no entry.
pub fn dependent_usages(
    usages: &HashMap<String, Vec<AdapterUsage>>,
    unavailable: &[String],
) -> HashMap<String, Vec<AdapterUsage>> {
    usages
        .iter()
        .filter_map(|(name, items)| {
            let kept: Vec<AdapterUsage> = items
                .iter()
                .filter(|u| !is_spare_usage(u, unavailable))
                .cloned()
                .collect();
            if kept.is_empty() {
                None
            } else {
                Some((name.clone(), kept))
            }
        })
        .collect()
}

/// `allowlist.py::spare_effect_names`: names of effects that reach *name*
/// only as a spare.
pub fn spare_effect_names(
    name: &str,
    usages: &HashMap<String, Vec<AdapterUsage>>,
    unavailable: &[String],
) -> Vec<String> {
    usages
        .get(name)
        .into_iter()
        .flatten()
        .filter(|u| is_spare_usage(u, unavailable))
        .map(|u| effect_name_or_unnamed(u.effect_name.as_deref()))
        .collect()
}

/// `allowlist.py::soft_dependency_outcomes`: what each failure-tolerant
/// effect using *name* does when it is unavailable, `(falls_back, skips)`.
/// `falls_back` pairs the first later attempt's adapter not in
/// *unavailable* with the effects that fall back to it, in order of
/// first appearance; `skips` names the effects with no such attempt left.
pub fn soft_dependency_outcomes(
    name: &str,
    usages: &HashMap<String, Vec<AdapterUsage>>,
    unavailable: &[String],
) -> (Vec<(String, Vec<String>)>, Vec<String>) {
    let mut falls_back: Vec<(String, Vec<String>)> = Vec::new();
    let mut skips = Vec::new();
    for usage in usages.get(name).into_iter().flatten() {
        if usage.on_error == "fail" {
            continue;
        }
        let effect = effect_name_or_unnamed(usage.effect_name.as_deref());
        let target = usage
            .later_adapters
            .iter()
            .find(|later| later.as_str() != name && !unavailable.contains(later));
        match target {
            None => skips.push(effect),
            Some(target) => match falls_back.iter_mut().find(|(t, _)| t == target) {
                Some((_, effects)) => effects.push(effect),
                None => falls_back.push((target.clone(), vec![effect])),
            },
        }
    }
    (falls_back, skips)
}

/// `allowlist.py::hard_effect_names`.
pub fn hard_effect_names(name: &str, usages: &HashMap<String, Vec<AdapterUsage>>) -> Vec<String> {
    usages
        .get(name)
        .into_iter()
        .flatten()
        .filter(|u| u.on_error == "fail")
        .map(|u| effect_name_or_unnamed(u.effect_name.as_deref()))
        .collect()
}

/// `u.effect_name or "<unnamed>"` (`allowlist.py:255`, `:265`): Python's
/// `or` falls through on an empty string too, not only `None` -- the
/// schema's `NamePattern` blocks an effect from actually naming itself
/// `""` today, so this only matters if that ever changes.
fn effect_name_or_unnamed(effect_name: Option<&str>) -> String {
    match effect_name {
        Some(name) if !name.is_empty() => name.to_string(),
        _ => "<unnamed>".to_string(),
    }
}

/// One adapter's raw preflight result: its name and its `check()`.
pub type PreflightResult = (String, CheckResult);

/// [`classify_preflight_results`]'s own `(hard, soft)` return pair.
pub type ClassifiedPreflightResults = (Vec<PreflightResult>, Vec<PreflightResult>);

/// `runtime_shim.py::classify_preflight_results`: splits raw preflight
/// results into `(hard, soft)`. *known_adapter_names* is Circuitry's
/// own full registry (`electricity_vm::adapter_names::ADAPTER_NAMES`,
/// passed in by the caller so this crate never depends on
/// `electricity-vm`). *run_adapter* is the run's own adapter: a soft
/// result's warning says an effect falls back to the first later
/// attempt's adapter not reported unavailable here, or skips when none
/// is left (#920). An effect that reaches a failing adapter only after an
/// attempt on an adapter not failing here has it as a spare (#931): the
/// spare never makes the adapter required, and the warning says the effect
/// loses it as a fallback.
pub fn classify_preflight_results(
    document: &Value,
    results: Vec<PreflightResult>,
    known_adapter_names: &[&str],
    run_adapter: Option<&str>,
) -> ClassifiedPreflightResults {
    let usages = collect_adapter_usages(document, run_adapter);
    let unavailable: Vec<String> = results
        .iter()
        .filter(|(label, result)| !result.ok && label.starts_with("adapter:"))
        .map(|(label, _)| label["adapter:".len()..].to_string())
        .collect();
    let dependent = dependent_usages(&usages, &unavailable);
    let mut hard = Vec::new();
    let mut soft = Vec::new();
    for (label, result) in results {
        if result.ok || !label.starts_with("adapter:") {
            hard.push((label, result));
            continue;
        }
        let adapter_name = label["adapter:".len()..].to_string();
        let normalized = electricity_value::pycompat::py_strip(&adapter_name).to_lowercase();
        let spares = spare_effect_names(&adapter_name, &usages, &unavailable);
        // An adapter every effect reaches only as a spare is never required.
        if !known_adapter_names.contains(&normalized.as_str())
            || ((dependent.contains_key(&adapter_name) || spares.is_empty())
                && is_hard_adapter_dependency(&adapter_name, &dependent))
        {
            let required_by = hard_effect_names(&adapter_name, &dependent);
            if !required_by.is_empty() {
                let mut message = format!(
                    "adapter '{adapter_name}' unavailable; required by effects {}",
                    format_list(&required_by)
                );
                if let Some(msg) = non_empty_message(&result.message) {
                    message.push_str(&format!(" ({msg})"));
                }
                hard.push((
                    label,
                    CheckResult {
                        ok: false,
                        missing: result.missing,
                        message: Some(message),
                    },
                ));
            } else {
                hard.push((label, result));
            }
            continue;
        }
        let (falls_back, skips) = soft_dependency_outcomes(&adapter_name, &dependent, &unavailable);
        let mut outcomes: Vec<String> = falls_back
            .iter()
            .map(|(target, effects)| {
                format!(
                    "effects {} will fall back to '{target}'",
                    format_list(effects)
                )
            })
            .collect();
        if !skips.is_empty() || (outcomes.is_empty() && spares.is_empty()) {
            outcomes.push(format!("effects {} will skip", format_list(&skips)));
        }
        if !spares.is_empty() {
            outcomes.push(format!(
                "effects {} lose it as a fallback",
                format_list(&spares)
            ));
        }
        let mut message = format!(
            "adapter '{adapter_name}' unavailable; {}",
            outcomes.join("; ")
        );
        if let Some(msg) = non_empty_message(&result.message) {
            message.push_str(&format!(" ({msg})"));
        }
        soft.push((
            label,
            CheckResult {
                ok: false,
                missing: result.missing,
                message: Some(message),
            },
        ));
    }
    (hard, soft)
}

/// `allowlist.py::ToolUsage`: one step's use of a tool, its own or its
/// `mode: decision` condition's.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ToolUsage {
    effect_name: String,
    /// Whether the run goes on when the step fails: its own `on_error` says
    /// so, or that of a group around it.
    may_fail: bool,
}

/// `allowlist.py::collect_tool_usages`: for each tool that *document* uses,
/// every step that needs it. Walks as [`walk_orchestration_refs`] does.
fn collect_tool_usages(document: &Value) -> HashMap<String, Vec<ToolUsage>> {
    let mut usages = HashMap::new();
    if let Some(orch) = document.as_dict() {
        walk_tool_usages(effects_or_steps(orch), false, &mut usages);
        walk_tool_usages(get(orch, "finally"), false, &mut usages);
    }
    usages
}

fn walk_tool_usages(
    effects: Option<&Value>,
    group_may_fail: bool,
    usages: &mut HashMap<String, Vec<ToolUsage>>,
) {
    let Some(Value::List(effects)) = effects else {
        return;
    };
    for effect in effects.iter().filter_map(Value::as_dict) {
        let etype = type_of(effect);
        let goes_on = match etype.as_str() {
            "loop" => ["break", "continue"],
            _ => ["skip", "continue"],
        };
        let may_fail = group_may_fail || normalized_on_error(effect, &goes_on) != "fail";
        let tool = match etype.as_str() {
            "tool" => get(effect, "provider")
                .and_then(Value::as_str)
                .map(electricity_value::pycompat::py_strip),
            _ => condition_tool(effect),
        };
        if let Some(tool) = tool.filter(|tool| !tool.is_empty()) {
            usages.entry(tool.to_string()).or_default().push(ToolUsage {
                effect_name: effect_name_or_unnamed(effect_name_of(effect).as_deref()),
                may_fail,
            });
        }
        // An `if`'s own `on_error` is about its condition alone: a step in a
        // branch that fails goes past it.
        let inside = match etype.as_str() {
            "if" | "conditional" => group_may_fail,
            _ => may_fail,
        };
        let children: &[Option<&Value>] = match etype.as_str() {
            "dynamic" => &[effects_or_steps(effect), get(effect, "finally")],
            "reflector" => &[effects_or_steps(effect)],
            "if" | "conditional" => &[get(effect, "then"), get(effect, "else")],
            "loop" => &[get(effect, "body")],
            _ => &[],
        };
        for effects in children {
            walk_tool_usages(*effects, inside, usages);
        }
    }
}

/// The part of `runtime_shim.py::classify_preflight_results` about tools
/// (`_classify_missing_tool`), for what [`classify_preflight_results`] left
/// hard: a tool that isn't ready is soft when each step that needs it may
/// fail, or a group around it (#1081). *known_tool_names* are the tools that
/// build: one that doesn't (no such name, wrong settings) is a mistake, and
/// never optional. *still_runs* is the document without the steps that a run
/// with `--from` reuses (`electricity_vm::rewind::still_runs`): a tool that only
/// those need is in neither list.
pub fn classify_missing_tools(
    document: &Value,
    still_runs: Option<&Value>,
    results: Vec<PreflightResult>,
    known_tool_names: &[&str],
) -> ClassifiedPreflightResults {
    let usages = collect_tool_usages(still_runs.unwrap_or(document));
    let mut hard = Vec::new();
    let mut soft = Vec::new();
    for (label, mut result) in results {
        let missing = label.strip_prefix("tool:").filter(|_| !result.ok);
        let Some(tool) = missing.filter(|tool| known_tool_names.contains(tool)) else {
            hard.push((label, result));
            continue;
        };
        let names = |may_fail: bool| -> Vec<String> {
            let steps = usages.get(tool).into_iter().flatten();
            let steps = steps.filter(|step| step.may_fail == may_fail);
            steps.map(|step| step.effect_name.clone()).collect()
        };
        let (optional, required) = (names(true), names(false));
        if optional.is_empty() {
            if !required.is_empty() || still_runs.is_none() {
                hard.push((label, result));
            }
            continue;
        }
        let decides = match required.is_empty() {
            true => format!(
                "effects {} will fail and the run goes on",
                format_list(&optional)
            ),
            false => format!("required by effects {}", format_list(&required)),
        };
        let mut message = format!("tool '{tool}' unavailable; {decides}");
        if let Some(reason) = non_empty_message(&result.message) {
            message.push_str(&format!(" ({reason})"));
        }
        result.message = Some(message);
        match required.is_empty() {
            true => soft.push((label, result)),
            false => hard.push((label, result)),
        }
    }
    (hard, soft)
}

/// `runtime_shim.py::format_preflight_errors`.
pub fn format_preflight_errors(results: &[(String, CheckResult)]) -> Vec<String> {
    results
        .iter()
        .filter(|(_, r)| !r.ok)
        .map(|(label, r)| {
            let mut parts = vec![format!("{label}: not ready")];
            if !r.missing.is_empty() {
                parts.push(format!("missing {}", format_list(&r.missing)));
            }
            if let Some(message) = non_empty_message(&r.message) {
                parts.push(message.to_string());
            }
            parts.join(" \u{2014} ")
        })
        .collect()
}

/// `runtime_shim.py::format_preflight_warnings`.
pub fn format_preflight_warnings(results: &[(String, CheckResult)]) -> Vec<String> {
    results
        .iter()
        .map(|(label, r)| {
            let mut message = non_empty_message(&r.message)
                .map(str::to_string)
                .unwrap_or_else(|| format!("{label}: not ready"));
            if !r.missing.is_empty() {
                message.push_str(&format!(" (missing {})", format_list(&r.missing)));
            }
            message
        })
        .collect()
}

/// `r.message` (truthy, `runtime_shim.py`'s own `if r.message:`/`r.message
/// or ...`): Python never treats an empty string as present. No real
/// check constructs `CheckResult { message: Some(String::new()), .. }`
/// today; this only matters if one ever does.
fn non_empty_message(message: &Option<String>) -> Option<&str> {
    message.as_deref().filter(|m| !m.is_empty())
}

/// `walk_orchestration_refs`, re-exported under this module so the
/// preflight driver (`electricity` lib's `src/preflight.rs`) can build
/// preflight's own `(adapter_refs, tool_refs)` pair without a second
/// public path into [`crate::allowlist`].
pub fn preflight_refs(
    document: &Value,
    include_document_adapter: bool,
) -> (Vec<String>, Vec<String>) {
    let (adapters, tools) = walk_orchestration_refs(document, include_document_adapter);
    (adapters.into_iter().collect(), tools.into_iter().collect())
}

/// `allowlist.py::_provider_token_to_adapter`, re-exported under this
/// module for the same reason [`preflight_refs`] is -- preflight's own
/// driver (`image_asset_warnings`) needs it too.
pub fn provider_token_to_adapter(token: &str) -> Option<String> {
    crate::allowlist::provider_token_to_adapter(token)
}

#[cfg(test)]
mod tests {
    use super::*;
    use electricity_value::Dict;

    fn doc(effects: Vec<Value>) -> Value {
        let mut dict = Dict::new();
        dict.insert(Value::Str("effects".to_string()), Value::List(effects));
        Value::Dict(dict)
    }

    fn doc_with_adapter(adapter: &str, effects: Vec<Value>) -> Value {
        let mut dict = Dict::new();
        dict.insert(Value::Str("adapter".to_string()), Value::from(adapter));
        dict.insert(Value::Str("effects".to_string()), Value::List(effects));
        Value::Dict(dict)
    }

    fn prompt(name: &str, on_error: Option<&str>) -> Value {
        let mut dict = Dict::new();
        dict.insert(Value::Str("type".to_string()), Value::from("prompt"));
        dict.insert(Value::Str("name".to_string()), Value::from(name));
        if let Some(oe) = on_error {
            dict.insert(Value::Str("on_error".to_string()), Value::from(oe));
        }
        Value::Dict(dict)
    }

    fn ok() -> CheckResult {
        CheckResult {
            ok: true,
            ..Default::default()
        }
    }

    fn failed(message: &str) -> CheckResult {
        CheckResult {
            ok: false,
            missing: Vec::new(),
            message: Some(message.to_string()),
        }
    }

    #[test]
    fn an_ok_result_is_always_hard() {
        let document = doc(vec![]);
        let (hard, soft) = classify_preflight_results(
            &document,
            vec![("adapter:scripted".to_string(), ok())],
            &["scripted"],
            None,
        );
        assert_eq!(hard.len(), 1);
        assert!(soft.is_empty());
    }

    #[test]
    fn a_tool_failure_is_always_hard() {
        let document = doc(vec![]);
        let (hard, soft) = classify_preflight_results(
            &document,
            vec![("tool:awk".to_string(), failed("not ready"))],
            &[],
            None,
        );
        assert_eq!(hard.len(), 1);
        assert!(soft.is_empty());
    }

    #[test]
    fn an_unknown_adapter_name_is_hard_even_with_no_usages() {
        let document = doc(vec![]);
        let (hard, soft) = classify_preflight_results(
            &document,
            vec![("adapter:bogus".to_string(), failed("oops"))],
            &[],
            None,
        );
        assert_eq!(hard.len(), 1);
        assert!(soft.is_empty());
        assert_eq!(hard[0].1.message.as_deref(), Some("oops"));
    }

    #[test]
    fn no_usages_of_a_known_adapter_is_hard() {
        let document = doc(vec![]);
        let (hard, soft) = classify_preflight_results(
            &document,
            vec![("adapter:scripted".to_string(), failed("oops"))],
            &["scripted"],
            None,
        );
        assert_eq!(hard.len(), 1);
        assert!(soft.is_empty());
    }

    #[test]
    fn a_mixed_fail_and_skip_usage_is_hard_and_names_the_failing_effect() {
        let document = doc_with_adapter(
            "scripted",
            vec![prompt("a", Some("fail")), prompt("b", Some("skip"))],
        );
        let (hard, soft) = classify_preflight_results(
            &document,
            vec![("adapter:scripted".to_string(), failed("down"))],
            &["scripted"],
            None,
        );
        assert_eq!(hard.len(), 1);
        assert!(soft.is_empty());
        assert_eq!(
            hard[0].1.message.as_deref(),
            Some("adapter 'scripted' unavailable; required by effects ['a'] (down)")
        );
    }

    #[test]
    fn an_all_skip_usage_is_soft() {
        let document = doc_with_adapter(
            "scripted",
            vec![prompt("a", Some("skip")), prompt("b", Some("continue"))],
        );
        let (hard, soft) = classify_preflight_results(
            &document,
            vec![("adapter:scripted".to_string(), failed("down"))],
            &["scripted"],
            None,
        );
        assert!(hard.is_empty());
        assert_eq!(soft.len(), 1);
        assert_eq!(
            soft[0].1.message.as_deref(),
            Some("adapter 'scripted' unavailable; effects ['a', 'b'] will skip (down)")
        );
    }

    #[test]
    fn an_unnamed_effect_reports_unnamed() {
        let document = doc_with_adapter("scripted", vec![prompt("", Some("skip"))]);
        let (hard, soft) = classify_preflight_results(
            &document,
            vec![("adapter:scripted".to_string(), failed("down"))],
            &["scripted"],
            None,
        );
        assert!(hard.is_empty());
        assert_eq!(
            soft[0].1.message.as_deref(),
            Some("adapter 'scripted' unavailable; effects ['<unnamed>'] will skip (down)")
        );
    }

    /// [`hard_effect_names`]'s own side of the same empty-string-is-
    /// unnamed rule (`allowlist.py:265`'s `u.effect_name or
    /// "<unnamed>"`), not just [`skippable_effect_names`]'s.
    #[test]
    fn an_unnamed_hard_effect_reports_unnamed() {
        let document = doc_with_adapter("scripted", vec![prompt("", Some("fail"))]);
        let (hard, soft) = classify_preflight_results(
            &document,
            vec![("adapter:scripted".to_string(), failed("down"))],
            &["scripted"],
            None,
        );
        assert!(soft.is_empty());
        assert_eq!(
            hard[0].1.message.as_deref(),
            Some("adapter 'scripted' unavailable; required by effects ['<unnamed>'] (down)")
        );
    }

    fn prompt_with_providers(
        name: &str,
        provider: Option<&str>,
        fallbacks: &[&str],
        on_error: &str,
    ) -> Value {
        let mut dict = Dict::new();
        dict.insert(Value::Str("type".to_string()), Value::from("prompt"));
        dict.insert(Value::Str("name".to_string()), Value::from(name));
        if let Some(provider) = provider {
            dict.insert(Value::Str("provider".to_string()), Value::from(provider));
        }
        if !fallbacks.is_empty() {
            dict.insert(
                Value::Str("provider_fallbacks".to_string()),
                Value::List(fallbacks.iter().map(|f| Value::from(*f)).collect()),
            );
        }
        dict.insert(Value::Str("on_error".to_string()), Value::from(on_error));
        Value::Dict(dict)
    }

    fn soft_messages(soft: &[PreflightResult]) -> Vec<&str> {
        soft.iter()
            .map(|(_, result)| result.message.as_deref().unwrap_or(""))
            .collect()
    }

    /// Issue #920: a prompt's own `provider:` is only its first attempt;
    /// the run's adapter is the next one.
    #[test]
    fn a_provider_with_the_run_adapter_behind_it_falls_back() {
        let document = doc(vec![prompt_with_providers(
            "headline",
            Some("anthropic"),
            &[],
            "skip",
        )]);
        let (hard, soft) = classify_preflight_results(
            &document,
            vec![("adapter:anthropic".to_string(), failed("down"))],
            &["anthropic"],
            Some("scripted"),
        );
        assert!(hard.is_empty());
        assert_eq!(
            soft_messages(&soft),
            vec![
                "adapter 'anthropic' unavailable; effects ['headline'] will fall back to 'scripted' (down)"
            ]
        );
    }

    #[test]
    fn an_effect_whose_only_attempt_is_unavailable_skips() {
        let document = doc_with_adapter(
            "groq",
            vec![prompt_with_providers("greeting", None, &[], "skip")],
        );
        let (_, soft) = classify_preflight_results(
            &document,
            vec![("adapter:groq".to_string(), failed("down"))],
            &["groq"],
            Some("groq"),
        );
        assert_eq!(
            soft_messages(&soft),
            vec!["adapter 'groq' unavailable; effects ['greeting'] will skip (down)"]
        );
    }

    #[test]
    fn effects_that_fall_back_and_effects_that_skip_share_one_warning() {
        let document = doc_with_adapter(
            "groq",
            vec![
                prompt_with_providers("greeting", None, &[], "skip"),
                prompt_with_providers("headline", None, &["scripted"], "continue"),
            ],
        );
        let (hard, soft) = classify_preflight_results(
            &document,
            vec![
                ("adapter:groq".to_string(), failed("down")),
                ("adapter:scripted".to_string(), ok()),
            ],
            &["groq", "scripted"],
            Some("groq"),
        );
        assert_eq!(hard.len(), 1);
        assert_eq!(
            soft_messages(&soft),
            vec![
                "adapter 'groq' unavailable; effects ['headline'] will fall back to 'scripted'; \
                 effects ['greeting'] will skip (down)"
            ]
        );
    }

    #[test]
    fn an_unavailable_fallback_is_passed_over_for_the_next_available_one() {
        let document = doc_with_adapter(
            "groq",
            vec![
                prompt_with_providers("summary", None, &["openai", "scripted"], "skip"),
                prompt_with_providers("tagline", None, &["openai"], "skip"),
            ],
        );
        let (hard, soft) = classify_preflight_results(
            &document,
            vec![
                ("adapter:groq".to_string(), failed("down")),
                ("adapter:openai".to_string(), failed("off")),
                ("adapter:scripted".to_string(), ok()),
            ],
            &["groq", "openai", "scripted"],
            Some("groq"),
        );
        assert_eq!(hard.len(), 1);
        assert_eq!(
            soft_messages(&soft),
            vec![
                "adapter 'groq' unavailable; effects ['summary'] will fall back to 'scripted'; \
                 effects ['tagline'] will skip (down)",
                "adapter 'openai' unavailable; effects ['summary'] will fall back to 'scripted'; \
                 effects ['tagline'] will skip (off)",
            ]
        );
    }

    fn hard_messages(hard: &[PreflightResult]) -> Vec<&str> {
        hard.iter()
            .filter(|(_, result)| !result.ok)
            .map(|(_, result)| result.message.as_deref().unwrap_or(""))
            .collect()
    }

    fn failed_missing(missing: &str) -> CheckResult {
        CheckResult {
            ok: false,
            missing: vec![missing.to_string()],
            message: None,
        }
    }

    const SPARE_ADAPTERS: &[&str] = &["anthropic", "openai", "scripted"];

    /// Issue #931: an adapter a prompt reaches only after an attempt on an
    /// adapter preflight did not report unavailable is a spare: it warns, it
    /// never blocks, whatever the prompt's `on_error`.
    #[test]
    fn a_prompt_that_reaches_an_unavailable_adapter_only_as_a_spare_warns() {
        for on_error in ["fail", "skip"] {
            let document = doc_with_adapter(
                "scripted",
                vec![prompt_with_providers(
                    "headline",
                    None,
                    &["openai"],
                    on_error,
                )],
            );
            let (hard, soft) = classify_preflight_results(
                &document,
                vec![
                    ("adapter:scripted".to_string(), ok()),
                    (
                        "adapter:openai".to_string(),
                        failed_missing("env:OPENAI_API_KEY"),
                    ),
                ],
                SPARE_ADAPTERS,
                Some("scripted"),
            );
            assert!(hard_messages(&hard).is_empty(), "on_error: {on_error}");
            assert_eq!(
                format_preflight_warnings(&soft),
                vec![
                    "adapter 'openai' unavailable; effects ['headline'] lose it as a fallback \
                     (missing ['env:OPENAI_API_KEY'])"
                ],
                "on_error: {on_error}"
            );
        }
    }

    #[test]
    fn an_unavailable_first_choice_stays_required() {
        let document = doc(vec![prompt_with_providers(
            "headline",
            Some("openai"),
            &[],
            "fail",
        )]);
        let (hard, soft) = classify_preflight_results(
            &document,
            vec![
                ("adapter:openai".to_string(), failed("off")),
                ("adapter:scripted".to_string(), ok()),
            ],
            SPARE_ADAPTERS,
            Some("scripted"),
        );
        assert!(soft.is_empty());
        assert_eq!(
            hard_messages(&hard),
            vec!["adapter 'openai' unavailable; required by effects ['headline'] (off)"]
        );
    }

    #[test]
    fn an_optional_unavailable_first_choice_falls_back_or_skips() {
        let document = doc(vec![prompt_with_providers(
            "headline",
            Some("openai"),
            &[],
            "skip",
        )]);
        let (hard, soft) = classify_preflight_results(
            &document,
            vec![
                ("adapter:openai".to_string(), failed("off")),
                ("adapter:scripted".to_string(), ok()),
            ],
            SPARE_ADAPTERS,
            Some("scripted"),
        );
        assert!(hard_messages(&hard).is_empty());
        assert_eq!(
            soft_messages(&soft),
            vec![
                "adapter 'openai' unavailable; effects ['headline'] will fall back to 'scripted' (off)"
            ]
        );
        let (hard, soft) = classify_preflight_results(
            &document,
            vec![("adapter:openai".to_string(), failed("off"))],
            SPARE_ADAPTERS,
            Some("openai"),
        );
        assert!(hard_messages(&hard).is_empty());
        assert_eq!(
            soft_messages(&soft),
            vec!["adapter 'openai' unavailable; effects ['headline'] will skip (off)"]
        );
    }

    #[test]
    fn a_fallback_behind_only_unavailable_attempts_stays_required() {
        let document = doc(vec![prompt_with_providers(
            "headline",
            Some("anthropic"),
            &["openai"],
            "fail",
        )]);
        let (hard, soft) = classify_preflight_results(
            &document,
            vec![
                ("adapter:anthropic".to_string(), failed("down")),
                ("adapter:openai".to_string(), failed("off")),
            ],
            SPARE_ADAPTERS,
            Some("anthropic"),
        );
        assert!(soft.is_empty());
        assert_eq!(
            hard_messages(&hard),
            vec![
                "adapter 'anthropic' unavailable; required by effects ['headline'] (down)",
                "adapter 'openai' unavailable; required by effects ['headline'] (off)",
            ]
        );
    }

    #[test]
    fn a_spare_behind_an_unavailable_first_choice_warns() {
        let document = doc(vec![prompt_with_providers(
            "headline",
            Some("anthropic"),
            &["openai"],
            "skip",
        )]);
        let (hard, soft) = classify_preflight_results(
            &document,
            vec![
                ("adapter:anthropic".to_string(), failed("down")),
                ("adapter:openai".to_string(), failed("off")),
                ("adapter:scripted".to_string(), ok()),
            ],
            SPARE_ADAPTERS,
            Some("scripted"),
        );
        assert!(hard_messages(&hard).is_empty());
        assert_eq!(
            soft_messages(&soft),
            vec![
                "adapter 'anthropic' unavailable; effects ['headline'] will fall back to 'scripted' (down)",
                "adapter 'openai' unavailable; effects ['headline'] lose it as a fallback (off)",
            ]
        );
    }

    #[test]
    fn the_spare_group_comes_last_in_one_warning() {
        let document = doc(vec![
            prompt_with_providers("greeting", Some("openai"), &[], "skip"),
            prompt_with_providers("headline", Some("scripted"), &["openai"], "fail"),
            prompt_with_providers("summary", Some("openai"), &["scripted"], "continue"),
        ]);
        let (hard, soft) = classify_preflight_results(
            &document,
            vec![
                ("adapter:openai".to_string(), failed("off")),
                ("adapter:scripted".to_string(), ok()),
            ],
            SPARE_ADAPTERS,
            Some("openai"),
        );
        assert!(hard_messages(&hard).is_empty());
        assert_eq!(
            soft_messages(&soft),
            vec![
                "adapter 'openai' unavailable; effects ['summary'] will fall back to 'scripted'; \
                 effects ['greeting'] will skip; effects ['headline'] lose it as a fallback (off)"
            ]
        );
    }

    #[test]
    fn a_required_adapter_names_only_the_prompts_that_require_it_not_its_spares() {
        let document = doc(vec![
            prompt_with_providers("greeting", Some("openai"), &[], "fail"),
            prompt_with_providers("headline", Some("scripted"), &["openai"], "fail"),
        ]);
        let (hard, soft) = classify_preflight_results(
            &document,
            vec![
                ("adapter:openai".to_string(), failed("off")),
                ("adapter:scripted".to_string(), ok()),
            ],
            SPARE_ADAPTERS,
            Some("openai"),
        );
        assert!(soft.is_empty());
        assert_eq!(
            hard_messages(&hard),
            vec!["adapter 'openai' unavailable; required by effects ['greeting'] (off)"]
        );
    }

    /// A prompt without `provider:` tries the run's adapter first, so with
    /// a run adapter other than the document's `adapter:`, an attempt the
    /// run never makes does not make a later one a spare.
    #[test]
    fn a_prompt_without_provider_starts_on_the_run_adapter() {
        for (headline_on_error, errors, anthropic_warnings) in [
            (
                "fail",
                vec!["adapter 'anthropic' unavailable; required by effects ['headline'] (down)"],
                vec![],
            ),
            (
                "skip",
                vec![],
                vec!["adapter 'anthropic' unavailable; effects ['headline'] will skip (down)"],
            ),
        ] {
            let document = doc_with_adapter(
                "scripted",
                vec![
                    prompt_with_providers("greeting", Some("openai"), &[], "skip"),
                    prompt_with_providers("headline", None, &["anthropic"], headline_on_error),
                ],
            );
            let (hard, soft) = classify_preflight_results(
                &document,
                vec![
                    ("adapter:scripted".to_string(), ok()),
                    ("adapter:openai".to_string(), failed("off")),
                    ("adapter:anthropic".to_string(), failed("down")),
                ],
                SPARE_ADAPTERS,
                Some("openai"),
            );
            assert_eq!(
                hard_messages(&hard),
                errors,
                "on_error: {headline_on_error}"
            );
            let mut warnings =
                vec!["adapter 'openai' unavailable; effects ['greeting'] will skip (off)"];
            warnings.extend(anthropic_warnings);
            assert_eq!(
                soft_messages(&soft),
                warnings,
                "on_error: {headline_on_error}"
            );
        }
    }

    fn model_if(name: &str, on_error: Option<&str>) -> Value {
        let mut dict = Dict::new();
        dict.insert(Value::Str("type".to_string()), Value::from("if"));
        dict.insert(Value::Str("name".to_string()), Value::from(name));
        dict.insert(Value::Str("if".to_string()), Value::Dict(Dict::new()));
        if let Some(oe) = on_error {
            dict.insert(Value::Str("on_error".to_string()), Value::from(oe));
        }
        Value::Dict(dict)
    }

    fn model_while(name: &str, on_error: Option<&str>) -> Value {
        let mut dict = Dict::new();
        dict.insert(Value::Str("type".to_string()), Value::from("loop"));
        dict.insert(Value::Str("name".to_string()), Value::from(name));
        dict.insert(Value::Str("while".to_string()), Value::Dict(Dict::new()));
        if let Some(oe) = on_error {
            dict.insert(Value::Str("on_error".to_string()), Value::from(oe));
        }
        Value::Dict(dict)
    }

    #[test]
    fn a_model_mode_if_condition_is_a_usage_of_the_document_adapter() {
        let document = doc_with_adapter("scripted", vec![model_if("cond", Some("skip"))]);
        let usages = collect_adapter_usages(&document, None);
        assert_eq!(skippable_effect_names("scripted", &usages), vec!["cond"]);
    }

    #[test]
    fn a_model_mode_while_condition_is_a_usage_of_the_document_adapter() {
        let document = doc_with_adapter("scripted", vec![model_while("loop1", Some("break"))]);
        let usages = collect_adapter_usages(&document, None);
        assert_eq!(skippable_effect_names("scripted", &usages), vec!["loop1"]);
    }

    #[test]
    fn only_a_model_mode_condition_is_a_usage_of_the_document_adapter() {
        for (etype, field) in [("if", "if"), ("conditional", "if"), ("loop", "while")] {
            for (mode, expected) in [("model", 1), (" Decision ", 0), ("cel", 0)] {
                let condition = Dict::from([(Value::Str("mode".to_string()), Value::from(mode))]);
                let effect = Dict::from([
                    (Value::Str("type".to_string()), Value::from(etype)),
                    (Value::Str(field.to_string()), Value::Dict(condition)),
                ]);
                let document = doc_with_adapter("scripted", vec![Value::Dict(effect)]);
                let usages = collect_adapter_usages(&document, None);
                assert_eq!(
                    usages.get("scripted").map_or(0, Vec::len),
                    expected,
                    "{etype} {mode}"
                );
            }
        }
    }

    #[test]
    fn a_steps_only_document_has_no_usages() {
        let mut dict = Dict::new();
        dict.insert(
            Value::Str("steps".to_string()),
            Value::List(vec![prompt("a", None)]),
        );
        let document = Value::Dict(dict);
        let usages = collect_adapter_usages(&document, None);
        assert!(usages.is_empty());
    }

    #[test]
    fn format_preflight_errors_joins_with_an_em_dash() {
        let errors = format_preflight_errors(&[(
            "adapter:scripted".to_string(),
            CheckResult {
                ok: false,
                missing: vec!["env:OPENAI_API_KEY".to_string()],
                message: Some("down".to_string()),
            },
        )]);
        assert_eq!(
            errors,
            vec![
                "adapter:scripted: not ready \u{2014} missing ['env:OPENAI_API_KEY'] \u{2014} down"
                    .to_string()
            ]
        );
    }

    #[test]
    fn format_preflight_errors_skips_ok_results() {
        assert!(format_preflight_errors(&[("adapter:scripted".to_string(), ok())]).is_empty());
    }

    #[test]
    fn format_preflight_warnings_falls_back_to_not_ready() {
        let warnings = format_preflight_warnings(&[(
            "adapter:scripted".to_string(),
            CheckResult {
                ok: false,
                missing: vec![],
                message: None,
            },
        )]);
        assert_eq!(warnings, vec!["adapter:scripted: not ready".to_string()]);
    }

    /// Python's `r.message or f"{label}: not ready"` treats an empty
    /// string the same as `None` -- so does this, even though no real
    /// check constructs `Some(String::new())` today.
    #[test]
    fn format_preflight_warnings_treats_an_empty_message_as_absent() {
        let warnings = format_preflight_warnings(&[(
            "adapter:scripted".to_string(),
            CheckResult {
                ok: false,
                missing: vec![],
                message: Some(String::new()),
            },
        )]);
        assert_eq!(warnings, vec!["adapter:scripted: not ready".to_string()]);
    }

    /// Python's `if r.message:` is also falsy on an empty string.
    #[test]
    fn format_preflight_errors_treats_an_empty_message_as_absent() {
        let errors = format_preflight_errors(&[(
            "adapter:scripted".to_string(),
            CheckResult {
                ok: false,
                missing: vec![],
                message: Some(String::new()),
            },
        )]);
        assert_eq!(errors, vec!["adapter:scripted: not ready".to_string()]);
    }
}
