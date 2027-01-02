//! The preflight driver (issue #495): builds each adapter and
//! tool a raw document references from *config*'s own runtime block
//! (never the merged `effective.runtime` -- a document-level
//! `runtime.adapters.scripted.replies_file` is invisible to preflight
//! but used by the run; only a document's adapter aliases and libraries are carried
//! over, [`preflight_runtime`]), and awaits/calls `check()`. The pure half
//! (`classify_preflight_results`, the two formatters,
//! `collect_adapter_usages`) lives in `electricity_config::preflight`,
//! which cannot reach `electricity_vm::adapter::Adapter` without a
//! dependency cycle.
//!
//! [`unbuildable_known_adapter`] (issue #495):
//! a Python-known adapter name this build cannot build at all refuses
//! the whole run with the preview marker, before preflight ever tries
//! to build it -- not an ordinary preflight failure.

use electricity_compiler::Entry;
use electricity_compiler::use_children::{RefProblem, check_use_refs};
use electricity_config::preflight::{self, CheckResult as PreflightCheckResult};
use electricity_tools::ToolRegistry;
use electricity_value::{CancellationToken, Value};
use electricity_vm::adapter::{
    Adapter, AdapterError, AdapterRegistry, CallContext, CheckResult, GenerateOptions,
    GenerateResult, PyExc,
};
use electricity_vm::exec::tool::resolve_plugin;
use futures::FutureExt;
use std::panic::AssertUnwindSafe;
use std::path::Path;

/// Issue #495: the run-default adapter placeholder
/// for a Circuitry-known name (`electricity_vm::adapter_names::
/// ADAPTER_NAMES`) this build has no builder for at all. Installed
/// only when a `use` effect alone makes a run's own `needs_real_
/// adapter` true -- a real `prompt`/model-condition effect that could
/// ever actually call [`Adapter::generate`] is still refused outright
/// in this milestone, so *this* placeholder's own `generate` is never
/// reachable yet either; it exists so that day's `use` effect doesn't
/// have to refuse the whole run just because its own document/config
/// happens to name an adapter this crate can't build *yet*.
pub struct PlaceholderAdapter {
    name: String,
}

impl PlaceholderAdapter {
    pub fn new(name: String) -> Self {
        PlaceholderAdapter { name }
    }
}

#[async_trait::async_trait(?Send)]
impl Adapter for PlaceholderAdapter {
    fn name(&self) -> &str {
        &self.name
    }

    async fn generate(
        &self,
        _model: &str,
        _prompt: &str,
        _options: &GenerateOptions,
        _call: &CallContext<'_>,
    ) -> Result<GenerateResult, AdapterError> {
        Err(AdapterError {
            message: crate::format_config_refusal(&format!("adapter '{}'", self.name)),
            retry: electricity_vm::retry::RetryInfo::not_retryable(),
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

/// One of preflight's own ordered results.
pub type PreflightResult = (String, PreflightCheckResult);

/// `payload.downcast_ref::<&str>()`/`::<String>()`, Rust's own closest
/// equivalent to Python's `str(exc)` for a caught panic -- most panics
/// (`panic!("...")`, `.unwrap()`, an assertion) carry one of these two
/// payload types; anything else reports a fixed placeholder rather
/// than nothing at all.
fn panic_message(payload: Box<dyn std::any::Any + Send>) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "Box<dyn Any>".to_string()
    }
}

/// Issue #495: a panicking `check()` is caught here,
/// becoming `ok: false` with electricity's own `check() panicked: ...`
/// text -- Python's own `check() raised {Type}: {exc}` names a Python
/// exception class this crate has no equivalent of.
async fn call_adapter_check(adapter: &dyn Adapter) -> PreflightCheckResult {
    match AssertUnwindSafe(adapter.check()).catch_unwind().await {
        Ok(result) => PreflightCheckResult {
            ok: result.ok,
            missing: result.missing,
            message: result.message,
        },
        Err(payload) => PreflightCheckResult {
            ok: false,
            missing: Vec::new(),
            message: Some(format!("check() panicked: {}", panic_message(payload))),
        },
    }
}

/// [`call_adapter_check`]'s own tool-side counterpart --
/// [`electricity_tools::ToolPlugin::check`] is synchronous, so this
/// needs no `catch_unwind` future adapter of its own.
fn call_tool_check(tool: &dyn electricity_tools::ToolPlugin) -> PreflightCheckResult {
    match std::panic::catch_unwind(AssertUnwindSafe(|| tool.check())) {
        Ok(result) => PreflightCheckResult {
            ok: result.ok,
            missing: result.missing,
            message: result.message,
        },
        Err(payload) => PreflightCheckResult {
            ok: false,
            missing: Vec::new(),
            message: Some(format!("check() panicked: {}", panic_message(payload))),
        },
    }
}

/// The first (sorted) adapter name *document*
/// references that is in Circuitry's own full registry
/// (`electricity_vm::adapter_names::ADAPTER_NAMES`) but has no builder
/// in *adapters* -- the whole run is refused for it, named, before
/// preflight is ever run. `None` when every referenced name is either
/// buildable here or not in Circuitry's registry at all (preflight's
/// own job to report that one as an ordinary "unknown adapter"
/// failure). Each reference is resolved through its alias target
/// first (#656, *runtime_config* is the merged runtime), so a used
/// alias of `litellm` gets this refusal naming `litellm`, not the
/// alias.
pub fn unbuildable_known_adapter(
    document: &Value,
    adapters: &AdapterRegistry,
    runtime_config: &Value,
) -> Option<String> {
    let (mut adapter_refs, _tool_refs) = preflight::preflight_refs(document, true);
    adapter_refs.sort();
    let buildable = adapters.supported_names();
    adapter_refs.into_iter().find_map(|name| {
        let normalized = electricity_value::pycompat::py_strip(&name).to_lowercase();
        let resolved = electricity_vm::adapter::alias_target(&normalized, runtime_config)
            .unwrap_or(normalized);
        (electricity_vm::adapter_names::ADAPTER_NAMES.contains(&resolved.as_str())
            && !buildable.contains(&resolved))
        .then_some(resolved)
    })
}

/// [`unbuildable_known_adapter`]'s own tool-side counterpart. Walks
/// the raw document's tool references, *including a disabled one*
/// (unlike the refusal walker, which skips a disabled subtree
/// entirely, issue #518's own Scope §4): a document can only
/// ever disable an effect through a profile overlay, so this has to
/// read the raw document, before any overlay exists, to see a tool a
/// profile might disable. Without this, a disabled tool naming a
/// plugin Circuitry knows (`electricity_tools::plugin_names::
/// PLUGIN_NAMES`) but this build has no builder for would reach
/// preflight's own "Unknown plugin" error instead of the preview
/// refusal electricity would otherwise give an *enabled* one -- a
/// silent divergence from `cof run`, which would call that plugin's
/// real `check()`.
pub fn unbuildable_known_tool_plugin(document: &Value) -> Option<String> {
    let (_adapter_refs, mut tool_refs) = preflight::preflight_refs(document, true);
    tool_refs.sort();
    let buildable = electricity_tools::supported_names();
    tool_refs.into_iter().find(|name| {
        let normalized = electricity_value::pycompat::py_strip(name).to_lowercase();
        electricity_tools::plugin_names::PLUGIN_NAMES.contains(&normalized.as_str())
            && !buildable.contains(&normalized)
    })
}

/// `cli/runtime_shim.py::preflight_runtime` -- *config_runtime* plus
/// the adapter aliases (`runtime.adapters.<alias>.adapter`) *run_runtime*
/// defines, and its libraries. An alias only the document defines would
/// otherwise be an unknown adapter to preflight, and a `ref:` into a library
/// that only it names a missing one; nothing else of the document's `runtime:`
/// is carried over.
pub fn preflight_runtime(
    config_runtime: Option<&Value>,
    run_runtime: Option<&Value>,
    adapters: &AdapterRegistry,
) -> Option<Value> {
    let adapters_key = Value::Str("adapters".to_string());
    let run_value = run_runtime.cloned().unwrap_or(Value::None);
    let run_adapters = run_runtime
        .and_then(Value::as_dict)
        .and_then(|d| d.get(&adapters_key))
        .and_then(Value::as_dict);
    let aliases: Vec<(&Value, &Value)> = run_adapters
        .into_iter()
        .flatten()
        .filter(|(name, _)| matches!(name, Value::Str(name) if adapters.is_alias(name, &run_value)))
        .collect();
    let library_key = Value::Str("library".to_string());
    let run_dict = run_runtime.and_then(Value::as_dict);
    let library = run_dict.and_then(|run| run.get(&library_key));
    if aliases.is_empty() && library.is_none() {
        return config_runtime.cloned();
    }
    let mut runtime = config_runtime
        .and_then(Value::as_dict)
        .cloned()
        .unwrap_or_default();
    if let Some(library) = library {
        runtime.insert(library_key, library.clone());
    }
    if aliases.is_empty() {
        return Some(Value::Dict(runtime));
    }
    let mut merged = match runtime.get(&adapters_key) {
        Some(Value::Dict(dict)) => dict.clone(),
        _ => electricity_value::Dict::new(),
    };
    for (name, entry) in aliases {
        merged.insert(name.clone(), entry.clone());
    }
    runtime.insert(adapters_key, Value::Dict(merged));
    Some(Value::Dict(runtime))
}

/// `cli/runtime_shim.py::classify_preflight_results`'s own
/// `is_known_adapter`, for the names *results* failed on: Circuitry's
/// full registry, the app's own ([`crate::Host`]), and each alias in *runtime* that builds. A name
/// that is neither is hard, never skippable.
pub fn known_adapter_names(
    results: &[PreflightResult],
    runtime: Option<&Value>,
    adapters: &AdapterRegistry,
) -> Vec<String> {
    let runtime_value = runtime.cloned().unwrap_or(Value::None);
    let mut known = Vec::from_iter(adapters.known_names());
    for (label, result) in results {
        let Some(name) = label.strip_prefix("adapter:") else {
            continue;
        };
        let normalized = electricity_value::pycompat::py_strip(name).to_lowercase();
        if !result.ok
            && !known.contains(&normalized)
            && adapters.is_alias(&normalized, &runtime_value)
            && adapters.build(&normalized, &runtime_value).is_ok()
        {
            known.push(normalized);
        }
    }
    known
}

/// `cli/runtime_shim.py::variables_of_adapters`: the environment variables with the keys of
/// the adapters that are ready in *results*, the ones of [`run_preflight`], as far as the run
/// wouldn't start without them.
pub fn variables_of_adapters(
    document: &Value,
    results: &[PreflightResult],
    runtime: Option<&Value>,
    adapters: &AdapterRegistry,
    run_adapter: &str,
) -> Vec<String> {
    let runtime_value = runtime.cloned().unwrap_or(Value::None);
    let variable_of = |at: usize| {
        let (label, result) = &results[at];
        let name = label.strip_prefix("adapter:").filter(|_| result.ok)?;
        let adapter = adapters.build(name, &runtime_value).ok()?;
        let variable = adapter.key_variable().filter(|name| !name.is_empty())?;
        let mut without = results.to_vec();
        without[at].1 = PreflightCheckResult {
            ok: false,
            missing: vec![format!("env:{variable}")],
            message: None,
        };
        let known = known_adapter_names(&without, runtime, adapters);
        let known: Vec<&str> = known.iter().map(String::as_str).collect();
        let (hard, _soft) =
            preflight::classify_preflight_results(document, without, &known, Some(run_adapter));
        let stops_it = hard.iter().any(|(found, its)| found == label && !its.ok);
        stops_it.then(|| variable.to_string())
    };
    (0..results.len()).filter_map(variable_of).collect()
}

/// The tools that *results* failed on and that do build: they are there, and
/// only not ready.
pub fn known_tool_names(
    results: &[PreflightResult],
    runtime: Option<&Value>,
    tools: &ToolRegistry,
) -> Vec<String> {
    let runtime = runtime.cloned().unwrap_or(Value::None);
    results
        .iter()
        .filter(|(_, result)| !result.ok)
        .filter_map(|(label, _)| label.strip_prefix("tool:"))
        .filter(|name| resolve_plugin(tools, name, &runtime).is_ok())
        .map(str::to_string)
        .collect()
}

/// The first part of `cli/runtime_shim.py::preflight`: a failure for each `ref:`
/// that the run couldn't follow, before any effect runs
/// ([`electricity_compiler::use_children::check_use_refs`]), and those that an
/// `on_error` absorbs, which are only told about. *document* is without the steps
/// that this run doesn't take, *came_in* the folder that a library's document
/// came in.
pub fn library_refs(
    document: &Value,
    entry: Entry<'_>,
    came_in: Option<&Path>,
    runtime: Option<&Value>,
) -> Result<(Vec<PreflightResult>, Vec<PreflightResult>), String> {
    let problems = check_use_refs(document, Some(entry), came_in, runtime)?;
    let (absorbed, hard): (Vec<_>, Vec<_>) =
        problems.into_iter().partition(|found| found.is_absorbed);
    let failure = |found: RefProblem| {
        let result = PreflightCheckResult {
            ok: false,
            missing: Vec::new(),
            message: Some(found.message),
        };
        (format!("library_ref:{}", found.reference), result)
    };
    Ok((
        hard.into_iter().map(failure).collect(),
        absorbed.into_iter().map(failure).collect(),
    ))
}

/// `cli/runtime_shim.py::preflight`, narrowed to what this milestone
/// needs (issue #495's "Out of scope"): its library refs are
/// [`library_refs`], there is no `runtime_plugin:` preflight (a config with runtime plugins is already
/// refused before this point), and `skip_adapter_check` is always
/// `false` (electricity has no `RunRequest.adapter`-equivalent
/// injected-adapter path). Callers run [`unbuildable_known_adapter`]
/// first -- this function assumes every referenced adapter name is
/// either genuinely unknown or buildable in *adapters*. A signal ends the
/// check that waits, and no other one begins: the results are then only
/// those from before it.
pub async fn run_preflight(
    document: &Value,
    config_runtime: Option<&Value>,
    adapters: &AdapterRegistry,
    tools: &ToolRegistry,
    token: &CancellationToken,
) -> Vec<PreflightResult> {
    let (mut adapter_refs, mut tool_refs) = preflight::preflight_refs(document, true);
    adapter_refs.sort();
    tool_refs.sort();
    let runtime_value = config_runtime.cloned().unwrap_or(Value::None);

    let mut results = Vec::with_capacity(adapter_refs.len() + tool_refs.len());
    for name in adapter_refs {
        let label = format!("adapter:{name}");
        let result = match adapters.build(&name, &runtime_value) {
            Ok(adapter) => tokio::select! {
                biased;
                () = token.cancelled() => return results,
                result = call_adapter_check(adapter.as_ref()) => result,
            },
            Err(err) if err.py_class == PyExc::RuntimeError => PreflightCheckResult {
                ok: true,
                missing: Vec::new(),
                message: Some(format!("deferred (runtime-injected): {}", err.message)),
            },
            Err(err) => PreflightCheckResult {
                ok: false,
                missing: Vec::new(),
                message: Some(err.message),
            },
        };
        results.push((label, result));
    }

    for name in tool_refs {
        if token.is_set() {
            return results;
        }
        let label = format!("tool:{name}");
        let result = match resolve_plugin(tools, &name, &runtime_value) {
            Ok(tool) => call_tool_check(tool.as_dyn()),
            Err(err) => PreflightCheckResult {
                ok: false,
                missing: Vec::new(),
                message: Some(err.message),
            },
        };
        results.push((label, result));
    }

    results
}

/// `cli/runtime_shim.py::image_asset_warnings`. *merged_runtime* is
/// `effective.runtime` (unlike [`run_preflight`]'s own
/// *config_runtime*) -- an adapter actually built for this check must
/// see the same runtime config the run itself would build it with.
pub fn image_asset_warnings(
    document: &Value,
    default_adapter: &str,
    merged_runtime: Option<&Value>,
    adapters: &AdapterRegistry,
) -> Vec<String> {
    let mut warnings = Vec::new();
    let runtime_value = merged_runtime.cloned().unwrap_or(Value::None);
    if let Some(orch) = document.as_dict() {
        let effects = orch.get(&Value::Str("effects".to_string()));
        walk_images(
            effects,
            default_adapter,
            &runtime_value,
            adapters,
            &mut warnings,
        );
    }
    warnings
}

/// `None` (no warning -- an unknown name, left to the checks that
/// report it) for a `ValueError` build failure, `Some(false)` (warn)
/// for a `RuntimeError` one (runtime-injected, relays text only), else
/// `Some(adapter.accepts_images())`.
fn takes_images(name: &str, runtime_value: &Value, adapters: &AdapterRegistry) -> Option<bool> {
    match adapters.build(name, runtime_value) {
        Ok(adapter) => Some(adapter.accepts_images()),
        Err(err) if err.py_class == PyExc::RuntimeError => Some(false),
        Err(_) => None,
    }
}

fn get<'a>(dict: &'a electricity_value::Dict, key: &str) -> Option<&'a Value> {
    dict.get(&Value::Str(key.to_string()))
}

fn walk_images(
    effects: Option<&Value>,
    default_adapter: &str,
    runtime_value: &Value,
    adapters: &AdapterRegistry,
    warnings: &mut Vec<String>,
) {
    let Some(Value::List(items)) = effects else {
        return;
    };
    for effect in items {
        let Some(effect) = effect.as_dict() else {
            continue;
        };
        let etype = get(effect, "type").and_then(Value::as_str).unwrap_or("");
        match etype {
            "prompt" => warn_for_prompt(effect, default_adapter, runtime_value, adapters, warnings),
            "dynamic" | "reflector" => {
                walk_images(
                    get(effect, "effects"),
                    default_adapter,
                    runtime_value,
                    adapters,
                    warnings,
                );
            }
            "if" | "conditional" => {
                walk_images(
                    get(effect, "then"),
                    default_adapter,
                    runtime_value,
                    adapters,
                    warnings,
                );
                walk_images(
                    get(effect, "else"),
                    default_adapter,
                    runtime_value,
                    adapters,
                    warnings,
                );
            }
            "loop" => {
                walk_images(
                    get(effect, "body"),
                    default_adapter,
                    runtime_value,
                    adapters,
                    warnings,
                );
            }
            _ => {}
        }
    }
}

fn has_image_asset(effect: &electricity_value::Dict) -> bool {
    get(effect, "assets")
        .and_then(Value::as_list)
        .is_some_and(|assets| {
            assets.iter().any(|a| {
                a.as_dict()
                    .and_then(|d| get(d, "kind"))
                    .and_then(Value::as_str)
                    == Some("image")
            })
        })
}

fn warn_for_prompt(
    effect: &electricity_value::Dict,
    default_adapter: &str,
    runtime_value: &Value,
    adapters: &AdapterRegistry,
    warnings: &mut Vec<String>,
) {
    if !has_image_asset(effect) {
        return;
    }
    let primary = get(effect, "provider").and_then(Value::as_str);
    let primary_name = primary
        .and_then(preflight::provider_token_to_adapter)
        .unwrap_or_else(|| default_adapter.to_string());
    let mut names = vec![primary_name];
    if let Some(Value::List(fallbacks)) = get(effect, "provider_fallbacks") {
        for token in fallbacks {
            if let Some(token) = token.as_str() {
                if let Some(name) = preflight::provider_token_to_adapter(token) {
                    names.push(name);
                }
            }
        }
    }
    let name_display = get(effect, "name")
        .map(Value::py_str)
        .unwrap_or_else(|| "None".to_string());
    let mut seen = std::collections::HashSet::new();
    for name in names {
        if name.is_empty() || !seen.insert(name.clone()) {
            continue;
        }
        if takes_images(&name, runtime_value, adapters) == Some(false) {
            warnings.push(format!(
                "prompt '{name_display}' has image assets, but adapter '{name}' cannot send \
                 images; it will run without them"
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use electricity_value::Dict;

    /// Of an app that has no tools of its own.
    async fn run_preflight(
        document: &Value,
        config_runtime: Option<&Value>,
        adapters: &AdapterRegistry,
        token: &CancellationToken,
    ) -> Vec<PreflightResult> {
        let tools = ToolRegistry::new();
        super::run_preflight(document, config_runtime, adapters, &tools, token).await
    }

    fn doc_with_adapter(adapter: &str, effects: Vec<Value>) -> Value {
        let mut dict = Dict::new();
        dict.insert(Value::Str("adapter".to_string()), Value::from(adapter));
        dict.insert(Value::Str("effects".to_string()), Value::List(effects));
        Value::Dict(dict)
    }

    #[tokio::test]
    async fn results_are_ordered_adapters_then_tools_each_sorted() {
        let document = doc_with_adapter("scripted", vec![]);
        let mut dict = document.as_dict().unwrap().clone();
        dict.insert(
            Value::Str("effects".to_string()),
            Value::List(vec![tool_effect("awk"), tool_effect("json")]),
        );
        let document = Value::Dict(dict);
        let adapters = electricity_adapters::build_registry();
        let results = run_preflight(&document, None, &adapters, &CancellationToken::new()).await;
        let labels: Vec<&str> = results.iter().map(|(l, _)| l.as_str()).collect();
        assert_eq!(labels, vec!["adapter:scripted", "tool:awk", "tool:json"]);
    }

    #[tokio::test]
    async fn no_check_begins_after_a_signal() {
        let adapters = electricity_adapters::build_registry();
        let token = CancellationToken::new();
        token.mark(2);
        let tools = Value::List(vec![tool_effect("json")]);
        for document in [
            doc_with_adapter("scripted", vec![]),
            dict_of(vec![("effects", tools)]),
        ] {
            let results = run_preflight(&document, None, &adapters, &token).await;
            assert_eq!(results, vec![], "{document:?}");
        }
    }

    fn tool_effect(provider: &str) -> Value {
        let mut dict = Dict::new();
        dict.insert(Value::Str("type".to_string()), Value::from("tool"));
        dict.insert(Value::Str("provider".to_string()), Value::from(provider));
        Value::Dict(dict)
    }

    fn dict_of(pairs: Vec<(&str, Value)>) -> Value {
        let mut dict = Dict::new();
        for (k, v) in pairs {
            dict.insert(Value::Str(k.to_string()), v);
        }
        Value::Dict(dict)
    }

    fn adapters_of(runtime: &Value) -> &Dict {
        runtime
            .as_dict()
            .unwrap()
            .get(&Value::Str("adapters".to_string()))
            .unwrap()
            .as_dict()
            .unwrap()
    }

    #[test]
    fn preflight_runtime_merges_only_the_aliases_the_run_defines() {
        let registry = electricity_adapters::build_registry();
        let config = dict_of(vec![
            (
                "adapters",
                dict_of(vec![(
                    "claude_code",
                    dict_of(vec![("binary", Value::from("from-config"))]),
                )]),
            ),
            ("max_concurrency", Value::from(3i64)),
        ]);
        let run = dict_of(vec![
            (
                "adapters",
                dict_of(vec![
                    (
                        "claude_alt",
                        dict_of(vec![
                            ("adapter", Value::from("claude_code")),
                            ("binary", Value::from("alt-bin")),
                        ]),
                    ),
                    // an entry that sets no `adapter` is not an alias
                    (
                        "scripted",
                        dict_of(vec![("replies_file", Value::from("document.yaml"))]),
                    ),
                    // overrides the config's own claude_code entry: not an alias
                    (
                        "claude_code",
                        dict_of(vec![("binary", Value::from("from-document"))]),
                    ),
                ]),
            ),
            ("max_concurrency", Value::from(99i64)),
            ("persistence", dict_of(vec![("enabled", Value::from(true))])),
        ]);

        let merged = preflight_runtime(Some(&config), Some(&run), &registry).unwrap();
        let merged_dict = merged.as_dict().unwrap();
        // nothing but `adapters` comes from the document's runtime
        assert_eq!(
            merged_dict.get(&Value::Str("max_concurrency".to_string())),
            Some(&Value::from(3i64))
        );
        assert!(!merged_dict.contains_key(&Value::Str("persistence".to_string())));
        let adapters = adapters_of(&merged);
        let mut names: Vec<&str> = adapters.keys().filter_map(Value::as_str).collect();
        names.sort();
        assert_eq!(names, vec!["claude_alt", "claude_code"]);
        // the alias is carried over whole; the config's own entry is untouched
        assert_eq!(
            adapters.get(&Value::Str("claude_alt".to_string())),
            run.as_dict()
                .unwrap()
                .get(&Value::Str("adapters".to_string()))
                .unwrap()
                .as_dict()
                .unwrap()
                .get(&Value::Str("claude_alt".to_string()))
        );
        assert_eq!(
            adapters
                .get(&Value::Str("claude_code".to_string()))
                .unwrap()
                .as_dict()
                .unwrap()
                .get(&Value::Str("binary".to_string())),
            Some(&Value::from("from-config"))
        );
    }

    #[test]
    fn preflight_runtime_without_an_alias_returns_the_config_runtime_unchanged() {
        let registry = electricity_adapters::build_registry();
        let config = dict_of(vec![("max_concurrency", Value::from(3i64))]);
        let run = dict_of(vec![(
            "adapters",
            dict_of(vec![(
                "scripted",
                dict_of(vec![("replies_file", Value::from("document.yaml"))]),
            )]),
        )]);
        assert_eq!(
            preflight_runtime(Some(&config), Some(&run), &registry),
            Some(config.clone())
        );
        assert_eq!(preflight_runtime(None, None, &registry), None);
    }

    #[test]
    fn preflight_runtime_has_the_libraries_of_the_run() {
        let registry = electricity_adapters::build_registry();
        let of = |name: &str| dict_of(vec![("library", Value::from(name))]);
        let config = dict_of(vec![
            ("library", Value::from("the config's")),
            ("max_concurrency", Value::from(3i64)),
        ]);
        let merged = preflight_runtime(Some(&config), Some(&of("the run's")), &registry);
        let expected = dict_of(vec![
            ("library", Value::from("the run's")),
            ("max_concurrency", Value::from(3i64)),
        ]);
        assert_eq!(merged, Some(expected));
        assert_eq!(
            preflight_runtime(None, Some(&of("the run's")), &registry),
            Some(of("the run's"))
        );
    }

    #[tokio::test]
    async fn preflight_finds_an_alias_only_the_document_defines() {
        let registry = electricity_adapters::build_registry();
        let document = doc_with_adapter("claude_alt", vec![]);
        let run = dict_of(vec![(
            "adapters",
            dict_of(vec![(
                "claude_alt",
                dict_of(vec![
                    ("adapter", Value::from("claude_code")),
                    ("binary", Value::from("circuitry-test-missing-claude")),
                ]),
            )]),
        )]);
        let runtime = preflight_runtime(None, Some(&run), &registry);
        let results = run_preflight(
            &document,
            runtime.as_ref(),
            &registry,
            &CancellationToken::new(),
        )
        .await;
        let (label, result) = &results[0];
        assert_eq!(label, "adapter:claude_alt");
        assert_eq!(
            result.missing,
            vec!["binary:circuitry-test-missing-claude".to_string()]
        );
        // without the carry-over it is an unknown adapter
        let results = run_preflight(&document, None, &registry, &CancellationToken::new()).await;
        assert!(
            results[0]
                .1
                .message
                .as_deref()
                .unwrap()
                .starts_with("Unknown adapter: 'claude_alt'")
        );
    }

    #[tokio::test]
    async fn config_runtime_not_the_merged_runtime_is_used() {
        let document = doc_with_adapter("scripted", vec![]);
        let mut adapters_cfg = Dict::new();
        let mut scripted_cfg = Dict::new();
        scripted_cfg.insert(
            Value::Str("replies_file".to_string()),
            Value::from("no-such-replies.yaml"),
        );
        adapters_cfg.insert(
            Value::Str("scripted".to_string()),
            Value::Dict(scripted_cfg),
        );
        let mut runtime = Dict::new();
        runtime.insert(
            Value::Str("adapters".to_string()),
            Value::Dict(adapters_cfg),
        );
        let adapters = electricity_adapters::build_registry();
        let results = run_preflight(
            &document,
            Some(&Value::Dict(runtime)),
            &adapters,
            &CancellationToken::new(),
        )
        .await;
        assert_eq!(results.len(), 1);
        assert!(!results[0].1.ok);
        assert!(
            results[0]
                .1
                .message
                .as_deref()
                .unwrap()
                .contains("no-such-replies.yaml")
        );
    }

    #[tokio::test]
    async fn host_claude_is_reported_as_deferred() {
        let document = doc_with_adapter("host_claude", vec![]);
        let adapters = electricity_adapters::build_registry();
        let results = run_preflight(&document, None, &adapters, &CancellationToken::new()).await;
        assert_eq!(results.len(), 1);
        assert!(results[0].1.ok);
        assert!(
            results[0]
                .1
                .message
                .as_deref()
                .unwrap()
                .starts_with("deferred (runtime-injected): ")
        );
    }

    #[tokio::test]
    async fn an_unknown_adapter_reports_the_factory_message() {
        let document = doc_with_adapter("bogus", vec![]);
        let adapters = electricity_adapters::build_registry();
        let results = run_preflight(&document, None, &adapters, &CancellationToken::new()).await;
        assert_eq!(results.len(), 1);
        assert!(!results[0].1.ok);
        assert!(
            results[0]
                .1
                .message
                .as_deref()
                .unwrap()
                .starts_with("Unknown adapter: 'bogus'.")
        );
    }

    #[tokio::test]
    async fn a_tool_build_error_is_reported() {
        let mut dict = Dict::new();
        dict.insert(
            Value::Str("effects".to_string()),
            Value::List(vec![tool_effect("bogus")]),
        );
        let document = Value::Dict(dict);
        let adapters = electricity_adapters::build_registry();
        let results = run_preflight(&document, None, &adapters, &CancellationToken::new()).await;
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].0, "tool:bogus");
        assert!(!results[0].1.ok);
    }

    #[test]
    fn unbuildable_known_adapter_names_a_python_known_rust_unbuilt_adapter() {
        // `openai` became buildable in issue #503; `litellm`
        // (a Python-SDK-only adapter, out of scope for that issue) stays
        // the unbuilt example.
        let document = doc_with_adapter("litellm", vec![]);
        let adapters = electricity_adapters::build_registry();
        assert_eq!(
            unbuildable_known_adapter(&document, &adapters, &Value::None),
            Some("litellm".to_string())
        );
    }

    #[test]
    fn unbuildable_known_adapter_resolves_a_used_aliass_target_first() {
        // #656: a used alias of `litellm` gets this refusal naming
        // `litellm`, not the alias.
        let document = doc_with_adapter("litellm_alt", vec![]);
        let mut adapters_cfg = Dict::new();
        let mut alias_entry = Dict::new();
        alias_entry.insert(
            Value::Str("adapter".to_string()),
            Value::Str("litellm".to_string()),
        );
        adapters_cfg.insert(
            Value::Str("litellm_alt".to_string()),
            Value::Dict(alias_entry),
        );
        let mut runtime = Dict::new();
        runtime.insert(
            Value::Str("adapters".to_string()),
            Value::Dict(adapters_cfg),
        );
        let adapters = electricity_adapters::build_registry();
        assert_eq!(
            unbuildable_known_adapter(&document, &adapters, &Value::Dict(runtime)),
            Some("litellm".to_string())
        );
    }

    #[test]
    fn unbuildable_known_adapter_is_none_for_a_buildable_name() {
        let document = doc_with_adapter("scripted", vec![]);
        let adapters = electricity_adapters::build_registry();
        assert_eq!(
            unbuildable_known_adapter(&document, &adapters, &Value::None),
            None
        );
    }

    fn doc_with_effects(effects: Vec<Value>) -> Value {
        let mut dict = Dict::new();
        dict.insert(Value::Str("effects".to_string()), Value::List(effects));
        Value::Dict(dict)
    }

    #[test]
    fn unbuildable_known_tool_plugin_names_a_python_known_rust_unbuilt_plugin() {
        let document = doc_with_effects(vec![tool_effect("comfyui")]);
        assert_eq!(
            unbuildable_known_tool_plugin(&document),
            Some("comfyui".to_string())
        );
    }

    #[test]
    fn unbuildable_known_tool_plugin_is_none_for_a_buildable_name() {
        let document = doc_with_effects(vec![tool_effect("json")]);
        assert_eq!(unbuildable_known_tool_plugin(&document), None);
    }

    #[test]
    fn unbuildable_known_tool_plugin_is_none_for_a_genuinely_unknown_name() {
        let document = doc_with_effects(vec![tool_effect("bogus")]);
        assert_eq!(unbuildable_known_tool_plugin(&document), None);
    }

    #[test]
    fn unbuildable_known_adapter_is_none_for_a_genuinely_unknown_name() {
        let document = doc_with_adapter("bogus", vec![]);
        let adapters = electricity_adapters::build_registry();
        assert_eq!(
            unbuildable_known_adapter(&document, &adapters, &Value::None),
            None
        );
    }

    /// Not reachable from a real run yet (a `use` effect is the only
    /// way to install [`PlaceholderAdapter`], and nothing in a `use`
    /// child can call [`Adapter::generate`] in this milestone either)
    /// -- exercised directly so its message text stays pinned to
    /// `format_config_refusal`'s own phrasing (#497),
    /// `{VERSION}` included, not a hand-written duplicate of it.
    #[tokio::test]
    async fn placeholder_adapter_generate_uses_format_config_refusals_own_phrasing() {
        let path = electricity_bytecode::EffectPath::root().push_name("p");
        let token = electricity_value::CancellationToken::new();
        let call = CallContext {
            path: &path,
            timeout: Some(30.into()),
            token: &token,
            on_progress: None,
        };
        let adapter = PlaceholderAdapter::new("openai".to_string());
        let err = adapter
            .generate("gpt", "hi", &GenerateOptions::default(), &call)
            .await
            .unwrap_err();
        assert_eq!(
            err.message,
            crate::format_config_refusal("adapter 'openai'")
        );
        assert!(err.message.contains(crate::VERSION));
    }

    /// `inspect` in electricity-compiler has no registry to ask.
    #[test]
    fn the_permanently_refused_adapters_are_the_ones_without_a_builder() {
        let buildable = electricity_adapters::build_registry().supported_names();
        let refused: Vec<&str> = electricity_vm::adapter_names::ADAPTER_NAMES
            .iter()
            .copied()
            .filter(|name| !buildable.iter().any(|built| built == name))
            .collect();
        assert_eq!(refused, electricity_bytecode::PERMANENTLY_REFUSED_ADAPTERS);
    }

    fn prompt_with_image(name: &str, provider: &str) -> Value {
        let mut asset = Dict::new();
        asset.insert(Value::Str("kind".to_string()), Value::from("image"));
        let mut dict = Dict::new();
        dict.insert(Value::Str("type".to_string()), Value::from("prompt"));
        dict.insert(Value::Str("name".to_string()), Value::from(name));
        dict.insert(Value::Str("provider".to_string()), Value::from(provider));
        dict.insert(
            Value::Str("assets".to_string()),
            Value::List(vec![Value::Dict(asset)]),
        );
        Value::Dict(dict)
    }

    #[test]
    fn host_claude_warns_because_it_relays_text_only() {
        let document = doc_with_adapter("scripted", vec![prompt_with_image("p", "host_claude")]);
        let adapters = electricity_adapters::build_registry();
        let warnings = image_asset_warnings(&document, "scripted", None, &adapters);
        assert_eq!(
            warnings,
            vec![
                "prompt 'p' has image assets, but adapter 'host_claude' cannot send images; it will run without them"
                    .to_string()
            ]
        );
    }

    #[test]
    fn an_unknown_adapter_name_never_warns() {
        let document = doc_with_adapter("scripted", vec![prompt_with_image("p", "bogus")]);
        let adapters = electricity_adapters::build_registry();
        assert!(image_asset_warnings(&document, "scripted", None, &adapters).is_empty());
    }

    #[test]
    fn an_unnamed_prompt_renders_as_the_literal_none() {
        let mut asset = Dict::new();
        asset.insert(Value::Str("kind".to_string()), Value::from("image"));
        let mut dict = Dict::new();
        dict.insert(Value::Str("type".to_string()), Value::from("prompt"));
        dict.insert(
            Value::Str("provider".to_string()),
            Value::from("host_claude"),
        );
        dict.insert(
            Value::Str("assets".to_string()),
            Value::List(vec![Value::Dict(asset)]),
        );
        let document = doc_with_adapter("scripted", vec![Value::Dict(dict)]);
        let adapters = electricity_adapters::build_registry();
        let warnings = image_asset_warnings(&document, "scripted", None, &adapters);
        assert_eq!(
            warnings,
            vec![
                "prompt 'None' has image assets, but adapter 'host_claude' cannot send images; it will run without them"
                    .to_string()
            ]
        );
    }

    #[test]
    fn duplicate_adapter_names_across_primary_and_fallback_warn_once() {
        let mut asset = Dict::new();
        asset.insert(Value::Str("kind".to_string()), Value::from("image"));
        let mut dict = Dict::new();
        dict.insert(Value::Str("type".to_string()), Value::from("prompt"));
        dict.insert(Value::Str("name".to_string()), Value::from("p"));
        dict.insert(
            Value::Str("provider".to_string()),
            Value::from("host_claude"),
        );
        dict.insert(
            Value::Str("provider_fallbacks".to_string()),
            Value::List(vec![Value::from("host_claude")]),
        );
        dict.insert(
            Value::Str("assets".to_string()),
            Value::List(vec![Value::Dict(asset)]),
        );
        let document = doc_with_adapter("scripted", vec![Value::Dict(dict)]);
        let adapters = electricity_adapters::build_registry();
        let warnings = image_asset_warnings(&document, "scripted", None, &adapters);
        assert_eq!(warnings.len(), 1);
    }

    #[test]
    fn no_image_assets_means_no_warning() {
        let mut dict = Dict::new();
        dict.insert(Value::Str("type".to_string()), Value::from("prompt"));
        dict.insert(Value::Str("name".to_string()), Value::from("p"));
        dict.insert(
            Value::Str("provider".to_string()),
            Value::from("host_claude"),
        );
        let document = doc_with_adapter("scripted", vec![Value::Dict(dict)]);
        let adapters = electricity_adapters::build_registry();
        assert!(image_asset_warnings(&document, "scripted", None, &adapters).is_empty());
    }

    #[test]
    fn the_walk_descends_into_dynamic_if_and_loop() {
        for wrapper_type in ["dynamic", "if", "loop", "reflector"] {
            let inner = prompt_with_image("p", "host_claude");
            let mut wrapper = Dict::new();
            wrapper.insert(Value::Str("type".to_string()), Value::from(wrapper_type));
            let key = match wrapper_type {
                "if" => "then",
                "loop" => "body",
                _ => "effects",
            };
            wrapper.insert(Value::Str(key.to_string()), Value::List(vec![inner]));
            let document = doc_with_adapter("scripted", vec![Value::Dict(wrapper)]);
            let adapters = electricity_adapters::build_registry();
            let warnings = image_asset_warnings(&document, "scripted", None, &adapters);
            assert_eq!(
                warnings.len(),
                1,
                "wrapper type {wrapper_type} was not walked"
            );
        }
    }
}
