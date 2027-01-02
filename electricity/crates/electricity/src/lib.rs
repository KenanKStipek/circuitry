//! The electricity library crate: [`run_orchestration`] (issue #431's
//! run-wiring steps 1-19) is the real VM run `electricity-cli`'s own
//! `Run` action drives -- resolve the config, seed and check the
//! document, refuse unsupported content, then execute
//! ([`electricity_vm::execute_root`]) with `--events`/
//! `--live-state` observing it. `--out`/stdout ([`out`]), `--events`
//! ([`events`]) and `--live-state` ([`live_state`]) are this crate's own
//! writers; [`state`] seeds a fresh run's store. `../../DESIGN.md` and
//! `../../docs/spec/vm-lanes.md` have the full M0-H lane ownership map
//! for this crate and its sibling VM-lane crates. [`dump_ir`] is a
//! separate, unstable debugging aid that runs the document check alone
//! and prints the result as JSON -- it never runs anything, so it has
//! no refusal of its own either.

use std::io::IsTerminal as _;
use std::path::Path;

pub mod events;
pub mod from_step;
pub mod host;
mod kept_steps;
pub mod label;
pub mod live_state;
pub mod out;
pub mod preflight;
mod questions;
pub use questions::read_answers;
pub mod paused_run;
pub mod run;
mod run_limits;
pub mod state;

/// `electricity_adapters::write_leftover_export` -- re-exported so
/// `electricity-cli`'s own exit path (the only caller) doesn't need
/// its own direct dependency on `electricity-adapters` just for this
/// one function (issue #478).
pub use electricity_adapters::write_leftover_export;
use electricity_ask::folder::QuestionsOfRun;
use electricity_ask::kept_state::KeptState;
use electricity_ask::terminal::RunTerminal;
pub use electricity_ask::terminal::others_write;
use electricity_ask::{PausedTime, People};
pub use electricity_platform::screen::put_back_at_the_end as put_terminal_back;
pub use electricity_platform::terminal::without_controls;
pub use electricity_vm::CancellationToken;
pub use host::Host;
pub use run::{DocumentText, RunRequest, RunResult, Signal};

/// `electricity_tools::service::join_pending_teardowns` -- re-exported
/// so `electricity-cli`'s own exit path (the only caller) doesn't need
/// its own direct dependency on `electricity-tools` just for this one
/// function (issue #721's own follow-up: a `service` teardown or stop
/// a cancelled run displaced must finish before the process exits).
pub use electricity_tools::service::join_pending_teardowns;

/// `electricity_tools::run_processes::kill_every_process` -- re-exported
/// the same way, so `electricity-cli`'s own signal-handling thread can end
/// everything the run has started on a genuine *second* SIGINT/SIGTERM
/// (#796, #1083) without its own direct dependency on `electricity-tools`.
pub use electricity_tools::run_processes::kill_every_process;

/// The example in the README, compiled.
#[cfg(doctest)]
#[doc = include_str!("../../../README.md")]
struct Readme;

/// The crate's version, taken from the workspace's `Cargo.toml`.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// `electricity <version> (preview)`, the string printed by `electricity --version`.
pub fn version_string() -> String {
    format!("electricity {VERSION} (preview)")
}

/// Parses the CLI's `-e key=value` entries, in order, into
/// [`electricity_compiler::CheckOptions`]'s own `inputs` shape --
/// `cli/app.py::_parse_env_vars`'s own `"=" not in entry` check and its
/// exact `BadParameter` text (issue #429: Circuitry's own message, not
/// third-party, so matched word for word), and its own `result[key] =
/// ...` dict-assignment semantics for a repeated key: an `IndexMap`'s
/// `insert` keeps a repeated key at its *first* occurrence's position
/// while taking the *new* value, exactly like a Python `dict`'s own
/// `__setitem__` does -- so `-e name=A -e name=B` behaves like cof's
/// own `-e name=A -e name=B` (`B` wins, in `name`'s original position).
pub fn parse_inputs(entries: &[String]) -> Result<indexmap::IndexMap<String, String>, String> {
    let mut result = indexmap::IndexMap::new();
    for entry in entries {
        match entry.split_once('=') {
            Some((key, value)) => {
                result.insert(key.to_string(), value.to_string());
            }
            None => {
                return Err(format!(
                    "Invalid -e format: {} (expected KEY=VALUE)",
                    python_repr_str(entry)
                ));
            }
        }
    }
    Ok(result)
}

/// Python `repr(s)` of a plain Rust `&str` -- [`parse_inputs`]'s own
/// malformed-entry message quotes the offending text the same way
/// Python's `{entry!r}` f-string interpolation does.
fn python_repr_str(s: &str) -> String {
    electricity_value::Value::Str(s.to_string()).py_repr()
}

/// The [`electricity_compiler::CheckOptions`] an `electricity` run of
/// *orchestration_path* against *config_path* checks against: trusting
/// the document and skipping preflight (issue #408's CLI section --
/// `first_unsupported` refuses a document naming a top-level `adapter:`
/// outright instead, exactly because this crate never runs the check
/// that flag would otherwise skip),
/// *config_path*'s own fully-resolved `runtime:` block --
/// `SANE_DEFAULTS`, the file deep-merged on top, then `CIRCUITRY_*`
/// env overlays, exactly [`run_orchestration`]'s own step 1
/// ([`config_runtime_block`], `None` only when resolving it fails
/// outright, lenient on purpose: this function has no error return of
/// its own to report that failure through, unlike `run_orchestration`
/// -- a caller that cares (this crate's own [`dump_ir`]) sees it
/// surface instead as whatever document/structural error a document
/// relying on that config would then fail with, same as the pre-#431
/// preview build's own latitude here) -- and *inputs* (the CLI's own
/// `-e key=value` pairs, [`parse_inputs`]'s own output -- issue #429)
/// passed straight through as `CheckOptions.inputs`. What another tool
/// in this workspace (`oscilloscope`, which links `electricity_
/// compiler` directly) should call to compile a document with exactly
/// the options a real `electricity` run would use for it, rather than
/// reimplementing this merge itself (PR #441: this
/// function's own `config_runtime_block` and `run_orchestration`'s own
/// step 1 now both go through `electricity_config::resolve_config`, so
/// `--dump-ir`/osi's own plan can no longer drift from what a real run
/// sees just because `CIRCUITRY_MODEL`-style env overlays, or a
/// config-file key `SANE_DEFAULTS` itself supplies, were never once
/// part of this function's own, narrower raw-file read).
pub fn check_options(
    config_path: &Path,
    inputs: &indexmap::IndexMap<String, String>,
) -> electricity_compiler::CheckOptions {
    electricity_compiler::CheckOptions {
        skip_preflight: true,
        trust_document: true,
        config_runtime: config_runtime_block(config_path),
        inputs: inputs.clone(),
        profile_inputs: indexmap::IndexMap::new(),
        own_names: Default::default(),
    }
}

/// *config_path*'s own fully-resolved `runtime:` block ([`check_options`]'s
/// own doc comment), or `None` when resolving the config fails outright.
fn config_runtime_block(config_path: &Path) -> Option<electricity_value::Value> {
    electricity_config::resolve_config(config_path, &current_env_vars())
        .ok()?
        .runtime
}

/// `{"ir_version": "unstable", "program": ...}`, 2-space indented, for
/// `electricity --dump-ir` (issue #408's CLI section). Not a contract:
/// nothing in this workspace reads this shape back, and it may change in
/// any release -- see `electricity_bytecode`'s crate docs.
///
/// Runs `electricity_compiler::check_for_run` first, with *config_path*'s
/// own `runtime:` block merged under the document's own the same way
/// [`run_orchestration`] does -- so a `--dump-ir` of a document that
/// relies on a config-defined `runtime.concurrency_groups`/
/// `max_concurrency` checks out the same way a `cof run`/plain run of it
/// would, rather than failing without the config file's own settings.
/// Its `Err` becomes this function's `Err`, with the exact text
/// `--dump-ir` writes to stderr on failure (the same text a plain run of
/// the same document would report).
///
/// *inputs* ([`parse_inputs`]'s own output, issue #429) is passed
/// through as `CheckOptions.inputs`, same as [`run_orchestration`]'s own
/// document check -- so a document with a required input needs `-e` on
/// `--dump-ir` too, exactly as it does on a plain run.
pub fn dump_ir(
    config_path: &Path,
    orchestration_path: &Path,
    inputs: &indexmap::IndexMap<String, String>,
) -> Result<String, String> {
    let options = check_options(config_path, inputs);
    let program = electricity_compiler::check_for_run(orchestration_path, &options)
        .map_err(|err| err.to_string())?;
    // `serde_json::json!` would `.unwrap()` internally on a `Program`
    // that fails to serialize (e.g. a non-UTF-8 `PathBuf` in
    // `DocumentInfo`) -- reporting that as an `Err` on stderr instead
    // of panicking matters here specifically, since a `--dump-ir`
    // failure is this crate's one promise never to crash.
    let program_value = serde_json::to_value(&program).map_err(|err| err.to_string())?;
    let mut wrapper = serde_json::Map::with_capacity(2);
    wrapper.insert(
        "ir_version".to_string(),
        serde_json::Value::from("unstable"),
    );
    wrapper.insert("program".to_string(), program_value);
    serde_json::to_string_pretty(&serde_json::Value::Object(wrapper)).map_err(|err| err.to_string())
}

// ---------------------------------------------------------------------
// run_orchestration -- issue #431's run-wiring steps 1-19
// ---------------------------------------------------------------------

use electricity_bytecode::{
    EffectPath, default_adapter_called_directly, first_unsupported, format_config_refusal,
    format_permanent_adapter_refusal, format_refusal, recorders_reason, runtime_plugins_reason,
};
use electricity_config::CircuitryConfig;
use electricity_config::run_limits::LimitKind;
use electricity_value::{Dict, Value};
use electricity_vm::totals::{effect_totals_fields, model_cost_unknown};
use electricity_vm::{Limiter, RunContext, RunObserver, Store};
use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

/// Extra tool providers this crate's own [`tool_registry`] dispatches
/// on top of `json` (always on -- [`electricity_bytecode::refusal::
/// Supported::allows_provider`]) -- just the `test-tools` cargo
/// feature's own `sleep`/`fail` when that feature is compiled in
/// (`electricity_bytecode::refusal::Supported::providers`). Empty in
/// every ordinary build -- `electricity-cli`'s own `Cargo.toml` never
/// enables this feature (that crate's own doc comment). This function
/// used to return the walker's *entire* provider allow-list
/// (`&["json"]`); the tools that start a
/// command, `fs`/`env_vars`/`hash`/`uuid`/`clock`,
/// `regex` and `http` are now each their own
/// capability flag on [`electricity_bytecode::refusal::Supported`]
/// instead, flipped in [`electricity_bytecode::refusal::Supported::
/// current`], so adding a native provider never needs to touch this
/// slice at all.
#[cfg(feature = "test-tools")]
fn extra_supported_providers() -> &'static [&'static str] {
    &["sleep", "fail"]
}

#[cfg(not(feature = "test-tools"))]
fn extra_supported_providers() -> &'static [&'static str] {
    &[]
}

/// A fresh tool registry: `json` (M0-H's only real provider), plus
/// `sleep`/`fail` when the `test-tools` feature is enabled -- the one
/// place both are ever registered, so [`extra_supported_providers`]
/// (the refusal walker's own extra allow-list) never drifts from what
/// the registry actually dispatches.
/// `json`, like every other provider this crate can build, now goes
/// through [`electricity_vm::exec::tool::resolve_plugin`]'s own
/// per-attempt [`electricity_tools::build_plugin`] fallback instead of
/// a long-lived singleton here (PR #454) -- a
/// production run's own [`electricity_vm::RunContext::registry`] is
/// left with nothing registered at all through M1-A; `test-tools`'
/// `sleep`/`fail` still register as singletons (stateless, so there is
/// nothing per-attempt for either to restart). The tools of *host* are in it
/// too.
fn tool_registry(host: &Host) -> electricity_tools::ToolRegistry {
    // `mut` is only exercised under `test-tools` -- a plain release
    // build's own registry is never mutated after construction, now
    // that `json` no longer registers a singleton here.
    #[allow(unused_mut)]
    let mut registry = host.tool_registry();
    #[cfg(feature = "test-tools")]
    {
        registry.register(Box::new(electricity_tools::test_tools::SleepTool));
        registry.register(Box::new(electricity_tools::test_tools::FailTool));
    }
    registry
}

/// Whether *runtime* (the already-merged, effective `runtime:` block)
/// configures persistence -- `runtime.persistence.enabled` is Python-
/// truthy (`electricity_config::persistence_enabled`, PR #441:
/// `1`/`"yes"` turn persistence on just as `true` does, not
/// only a literal boolean). `electricity_config::validate_persistence`,
/// called inside `pre_state_checks`, has already rejected anything
/// malformed by the time a caller ever reaches this; this only asks
/// whether the now-valid block actually turns the backend on,
/// Circuitry's own `build_persistence_backend`'s one truthy gate.
fn persistence_is_configured(runtime: Option<&Value>) -> bool {
    electricity_config::persistence_enabled(runtime)
}

/// `cli/runtime_shim.py::_has_prompt_effects`, ported over a compiled
/// [`electricity_bytecode::Program`]'s own root [`electricity_bytecode::Op`]
/// instead of a raw `*Definition` tree -- reachable
/// now that `use` runs: a document containing one of these needs the
/// *real* `effective.adapter`/`effective.model` names (`runtime.
/// effective_settings` and every container's own `meta.adapter`), not
/// the `_noop` sentinel every other document gets, even though M0-H
/// still refuses every one of these capabilities before ever building
/// a real adapter object -- a `use` child's own content is never
/// walked (Python's own check is conservative: *any* `use` effect
/// counts, since its content might not even exist yet at this point --
/// an inline child renders at run time). A disabled effect (`enabled:
/// false`) never runs, so it and everything nested under it are
/// skipped entirely, matching Python's own `is_enabled` guard ahead of
/// every other check in the function this ports.
fn has_prompt_effects(op: &electricity_bytecode::Op) -> bool {
    use electricity_bytecode::{Condition, ExpectCondition, LeafKind, LoopSpec, NodeKind, Region};

    fn region_has_prompt_effects(region: &Region) -> bool {
        match region {
            Region::Block { ops, .. } => ops.iter().any(has_prompt_effects),
            Region::Parallel { branches, .. } => branches.iter().any(has_prompt_effects),
            Region::TryFinally { body, finally } => {
                region_has_prompt_effects(body) || region_has_prompt_effects(finally)
            }
            Region::If {
                cond, then_, else_, ..
            } => {
                matches!(cond, Condition::Model { .. })
                    || region_has_prompt_effects(then_)
                    || else_.as_deref().is_some_and(region_has_prompt_effects)
            }
            Region::Loop { spec, body, .. } => {
                matches!(spec, LoopSpec::While(Condition::Model { .. }))
                    || region_has_prompt_effects(body)
            }
        }
    }

    if !op.enabled {
        return false;
    }
    match &op.kind {
        NodeKind::Leaf(leaf) => match leaf.as_ref() {
            LeafKind::Prompt(_) => true,
            LeafKind::Use(_) => true,
            LeafKind::Tool(tool) => {
                matches!(&tool.expect, Some(ExpectCondition::Model { .. }))
            }
            LeafKind::Reflector(reflector) => region_has_prompt_effects(&reflector.inner),
            LeafKind::Yield(_) | LeafKind::Report(_) => false,
        },
        NodeKind::Control(region) => region_has_prompt_effects(region),
    }
}

/// Issue #518, Scope §2: the first (in document order)
/// *enabled* prompt under *op* whose own `provider:` names an adapter
/// Circuitry's own registry knows (`electricity_vm::adapter_names::
/// ADAPTER_NAMES`) but this build has no builder for. A document can
/// also set a prompt's `provider:` directly (`compile/leaves.rs`'s own
/// `PromptOp::provider`), not only a profile override -- but that case
/// is already caught earlier, by `unbuildable_known_adapter` walking
/// the raw document (`allowlist.rs::walk_effects` collects a prompt's
/// own `provider:` the same way it collects the document's top-level
/// `adapter:`), so by the time this function runs on the overlaid
/// *program*, the only way an unbuildable name reaches it unrefused is
/// a profile override replacing a buildable (or absent) document value
/// with an unbuildable one. Never recurses into a `use` leaf (its
/// child is compiled, and so overlaid, independently at run time -- out
/// of scope here, same as every other static walk in this file) nor
/// into a disabled subtree (`op.enabled == false`): a disabled prompt's
/// provider, overridden or not, is never dispatched.
fn profile_provider_unbuildable(
    op: &electricity_bytecode::Op,
    adapters: &electricity_vm::adapter::AdapterRegistry,
    runtime_config: &Value,
) -> Option<String> {
    use electricity_bytecode::{LeafKind, NodeKind, Region};

    fn region_find(
        region: &Region,
        adapters: &electricity_vm::adapter::AdapterRegistry,
        runtime_config: &Value,
    ) -> Option<String> {
        match region {
            Region::Block { ops, .. } => ops
                .iter()
                .find_map(|op| profile_provider_unbuildable(op, adapters, runtime_config)),
            Region::Parallel { branches, .. } => branches
                .iter()
                .find_map(|op| profile_provider_unbuildable(op, adapters, runtime_config)),
            Region::TryFinally { body, finally } => region_find(body, adapters, runtime_config)
                .or_else(|| region_find(finally, adapters, runtime_config)),
            Region::If { then_, else_, .. } => region_find(then_, adapters, runtime_config)
                .or_else(|| {
                    else_
                        .as_deref()
                        .and_then(|r| region_find(r, adapters, runtime_config))
                }),
            Region::Loop { body, .. } => region_find(body, adapters, runtime_config),
        }
    }

    if !op.enabled {
        return None;
    }
    match &op.kind {
        NodeKind::Leaf(leaf) => match leaf.as_ref() {
            LeafKind::Prompt(prompt_op) => {
                let provider = prompt_op.provider.as_deref()?;
                let adapter_name = electricity_config::provider_token_to_adapter(provider)?;
                let normalized =
                    electricity_value::pycompat::py_strip(&adapter_name).to_lowercase();
                // Resolved through its alias target first (#656): a
                // profile override onto a used alias of `litellm`
                // gets this refusal naming `litellm`, not the alias.
                let resolved = electricity_vm::adapter::alias_target(&normalized, runtime_config)
                    .unwrap_or(normalized);
                let buildable = adapters.supported_names();
                if electricity_vm::adapter_names::ADAPTER_NAMES.contains(&resolved.as_str())
                    && !buildable.contains(&resolved)
                {
                    Some(resolved)
                } else {
                    None
                }
            }
            LeafKind::Reflector(reflector) => {
                region_find(&reflector.inner, adapters, runtime_config)
            }
            LeafKind::Tool(_) | LeafKind::Use(_) | LeafKind::Yield(_) | LeafKind::Report(_) => None,
        },
        NodeKind::Control(region) => region_find(region, adapters, runtime_config),
    }
}

/// *runtime*'s own `max_concurrency`/`concurrency_groups`, already
/// validated (the caller only ever reaches this after `electricity_
/// compiler::pre_state_checks` -- which runs the same parse internally
/// for its own config-error check -- has returned `Ok`) -- parsed again
/// here, directly, since that validation is `electricity-compiler`'s
/// own private helper, not a public seam this crate can call to get the
/// numbers back out. `electricity_vm::Limiter::with_limits` takes it
/// from here.
fn concurrency_limits(runtime: Option<&Value>) -> (Option<usize>, Vec<(String, usize)>) {
    let dict = runtime.and_then(Value::as_dict);
    let max_concurrency = dict
        .and_then(|d| d.get(&Value::Str("max_concurrency".to_string())))
        .and_then(Value::as_int)
        .map(|n| n.to_f64().max(0.0) as usize);
    let groups = dict
        .and_then(|d| d.get(&Value::Str("concurrency_groups".to_string())))
        .and_then(Value::as_dict)
        .map(|groups| {
            groups
                .iter()
                .filter_map(|(name, limit)| {
                    let name = name.as_str()?.to_string();
                    let limit = limit.as_int()?.to_f64().max(0.0) as usize;
                    Some((name, limit))
                })
                .collect()
        })
        .unwrap_or_default();
    (max_concurrency, groups)
}

/// *path*'s own directory, resolved (symlinks followed) the same way
/// Python's `orchestration_path.resolve().parent` is -- falling back to
/// the unresolved, merely-absolute form on an `io::Error` (a path that
/// no longer exists between the earlier load and here), since this
/// string only ever lands in `runtime.effective_settings.runtime.
/// _orchestration_dir` metadata, never anything this crate's own checks
/// rely on.
fn orchestration_dir_string(path: &std::path::Path) -> String {
    let resolved = electricity_compiler::prompt_files::document_path(path);
    resolved.parent().unwrap_or(&resolved).display().to_string()
}

/// *effective_runtime* (already deep-merged config+document), with the
/// three private keys `cli/runtime_shim.py::run` installs into its own
/// `runtime_config` bag before any tool dispatches -- `_orchestration_
/// dir`, `_allowlists`, `_capability_allow` (issue #431's run-wiring
/// step 8; `electricity-config`'s own `vm-lanes.md` row names this as
/// this module's first caller). The same `Value` this function returns is
/// both [`RunContext::runtime_config`] (what a tool dispatch actually
/// reads) and, after [`electricity_redaction::redact`], `state.runtime.
/// effective_settings.runtime` (confirmed byte-for-byte against the
/// golden run corpus's own `json_parse_failure` case) -- one value, not
/// two that could drift apart.
fn build_runtime_config(
    effective_runtime: Option<&Value>,
    cfg: &CircuitryConfig,
    orchestration_dir: &str,
    allow_capabilities: &[String],
    limits: Option<&electricity_compiler::library::Limits>,
    unchosen_model: Option<&str>,
) -> Value {
    let mut dict = effective_runtime
        .and_then(Value::as_dict)
        .cloned()
        .unwrap_or_default();
    // #778: drop every `_`-prefixed key the user-supplied runtime
    // config carried (the config, the project config, a profile, a
    // document's own `runtime:` block -- trusted documents included --
    // and `-e`) in one step, before any internal value below is
    // installed, matching cof's own one-step strip (`cli/runtime_shim.
    // py::run`). Without this, a user-supplied `_capability_ceiling`
    // would survive untouched whenever this run has no real ceiling to
    // install, and `effective_settings.runtime` would show it.
    dict.retain(|k, _| !matches!(k, Value::Str(s) if s.starts_with('_')));
    dict.insert(
        Value::Str("_orchestration_dir".to_string()),
        Value::Str(orchestration_dir.to_string()),
    );
    let allowlists = electricity_config::allowlists(cfg);
    let mut allowlists_dict = Dict::new();
    allowlists_dict.insert(
        Value::Str("adapters".to_string()),
        match allowlists.adapters {
            Some(names) => Value::List(names.into_iter().map(Value::Str).collect()),
            None => Value::None,
        },
    );
    allowlists_dict.insert(
        Value::Str("tools".to_string()),
        match allowlists.tools {
            Some(names) => Value::List(names.into_iter().map(Value::Str).collect()),
            None => Value::None,
        },
    );
    dict.insert(
        Value::Str("_allowlists".to_string()),
        Value::Dict(allowlists_dict),
    );
    dict.insert(
        Value::Str("_capability_allow".to_string()),
        Value::List(
            electricity_config::capability_allow(allow_capabilities)
                .into_iter()
                .map(Value::Str)
                .collect(),
        ),
    );
    // `capability_gate.py::install_capability_ceiling`: the user's own
    // document has no ceiling at all (no such key); one from the library
    // cache gets the consented set, even an empty one, with the files that
    // were approved with it and the folder it came in.
    if let Some(limits) = limits {
        limits.install(&mut dict);
    }
    if let Some(global_default) = unchosen_model {
        dict.insert(
            Value::from(electricity_config::default_models::UNCHOSEN_MODEL_KEY),
            Value::from(global_default),
        );
    }
    Value::Dict(dict)
}

/// `runtime.plugins` metadata (issue #431's run-wiring step 13):
/// `contract_version`/`configured` are real (the merged plugin-name
/// list `electricity_config::effective_settings` already resolved);
/// `loaded`/`events` are always empty -- M0-H has no plugin loader of
/// its own (`electricity-config`'s own crate docs: a document that
/// configures runtime plugins is refused with the preview marker, after
/// this validation, so nothing here is ever actually instantiated).
fn plugins_meta_value(configured: &[Value]) -> Value {
    let mut dict = Dict::new();
    dict.insert(
        Value::Str("contract_version".to_string()),
        Value::Str("1".to_string()),
    );
    dict.insert(
        Value::Str("configured".to_string()),
        Value::List(configured.to_vec()),
    );
    dict.insert(Value::Str("loaded".to_string()), Value::List(Vec::new()));
    dict.insert(Value::Str("events".to_string()), Value::List(Vec::new()));
    Value::Dict(dict)
}

/// Wall-clock UTC, second precision, no offset suffix --
/// `cli/runtime_shim.py::_now_iso`'s own `datetime.now(timezone.utc)
/// .isoformat()`-shaped timestamp (`started_at`/`completed_at`).
fn now_iso() -> String {
    chrono::Utc::now()
        .format("%Y-%m-%dT%H:%M:%S%.6f+00:00")
        .to_string()
}

/// *node*'s own *key*, materialized (`Value::None` when absent) --
/// the same read [`exec::use_::read_key`]-shaped helpers across this
/// codebase give a leaf that may be stored as either a [`Slot::Value`]
/// or (for a dict) a [`Slot::Node`].
fn peeked_value(store: &Store, node: &electricity_vm::NodeRef, key: &Value) -> Value {
    match store.peek(node, key) {
        Some(electricity_vm::Slot::Value(v)) => v,
        Some(electricity_vm::Slot::Node(n)) => store.snapshot(&n),
        None => Value::None,
    }
}

/// `cli/app.py::_warn_resumed_input_changes` (#584): a `--resume`
/// whose own `-e` overrides change a value from the saved run's --
/// named as `name: <old> -> <new>` (Python `repr`), in the interface's
/// declared order, then any undeclared ones sorted, through the usual
/// `log::warn!` channel (`WARNING: ...` on stderr, [`StderrWarnLogger`]
/// in `electricity-cli`) -- the same text either engine prints, never
/// `RunResult::warnings`' own `Warning: ...` lines. Only *overrides*'
/// own keys can ever differ from *old_values* (nothing else was
/// touched), so that is this function's only candidate set.
fn warn_resumed_input_changes(
    document: &Value,
    old_values: &indexmap::IndexMap<Value, Value>,
    overrides: &indexmap::IndexMap<Value, Value>,
) {
    let changed: Vec<(Value, Value, Value)> = overrides
        .iter()
        .filter(|(k, v)| old_values.get(*k).map(|old| old != *v).unwrap_or(true))
        .map(|(k, v)| {
            (
                k.clone(),
                old_values.get(k).cloned().unwrap_or(Value::None),
                v.clone(),
            )
        })
        .collect();
    if changed.is_empty() {
        return;
    }
    let declared_order: Vec<Value> = document
        .as_dict()
        .and_then(|d| d.get(&Value::Str("interface".to_string())))
        .and_then(Value::as_dict)
        .and_then(|d| d.get(&Value::Str("inputs".to_string())))
        .and_then(Value::as_dict)
        .map(|iface_inputs| {
            iface_inputs
                .keys()
                .filter(|k| changed.iter().any(|(ck, _, _)| ck == *k))
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    let mut remaining: Vec<Value> = changed
        .iter()
        .map(|(k, _, _)| k.clone())
        .filter(|k| !declared_order.contains(k))
        .collect();
    remaining.sort_by_key(Value::py_str);
    let parts: Vec<String> = declared_order
        .iter()
        .chain(remaining.iter())
        .map(|k| {
            let (_, old, new) = changed.iter().find(|(ck, _, _)| ck == k).unwrap();
            format!("{}: {} -> {}", k.py_str(), old.py_repr(), new.py_repr())
        })
        .collect();
    log::warn!(
        "Resuming with changed input(s): {}. Other finished effects keep their saved results.",
        parts.join(", ")
    );
}

/// `state.runtime.last_run.totals` (issue #431's run-wiring step 17/18):
/// `effects_run` counts every completed node, root and containers
/// included, whose own `meta.completed_at` is truthy -- `Observer::
/// effect_complete`'s own *completed_at_is_truthy* parameter
/// ([`electricity_vm::RunObserver::effect_complete`]'s own doc
/// comment), matching `_TotalsAccumulator.observe`'s identical check
/// exactly. Issue #506: that parameter used
/// to be re-derived here by walking *this run's own root* `Store` from
/// *path* alone, which could never see a node still isolated in its
/// own `use` child's or tree branch's own `Store` at the moment its
/// own `effect_complete` fired -- silently over-counting a successful
/// `reflector` inside either container shape (the one effect type
/// that never writes `completed_at` on success at all, so it's the one
/// call `Totals::observe_complete` below must not count). Every
/// caller now decides the parameter itself, from whichever store/node
/// it already has in scope.
/// `tokens_sent`/`tokens_received`/`cost_usd` (issue #498) are
/// real now -- `cli/runtime_shim.py::_TotalsAccumulator`'s own
/// `_int_field(meta, "<f>_total", "<f>")`/cost-sum rules, applied to
/// every [`RunObserver::record_totals`] call (`exec::prompt::
/// execute_prompt`'s own call, immediately before `effect_complete`,
/// on every pass that writes a `meta` at all -- the reused-node case,
/// where a render failure keeps an earlier pass's `tokens_sent_total`,
/// is exactly why this reads *meta* fresh each call rather than
/// tracking its own running delta); still zero/zero/`null` for every
/// run with no prompt effect, since nothing else calls it yet.
struct Totals {
    effects_run: Cell<u64>,
    tokens_sent: Cell<i64>,
    tokens_received: Cell<i64>,
    /// #627: unlike `tokens_sent`/`tokens_received`, absent from
    /// `value()`'s own dict entirely until at least one effect reports
    /// one -- `None` means exactly that, never a placeholder zero.
    tokens_cached_in: Cell<Option<i64>>,
    tokens_cache_write: Cell<Option<i64>>,
    cost_usd: Cell<Option<f64>>,
    /// Of a run that asks somebody.
    paused: Arc<PausedTime>,
}

impl Totals {
    fn new() -> Self {
        Totals {
            effects_run: Cell::new(0),
            tokens_sent: Cell::new(0),
            tokens_received: Cell::new(0),
            tokens_cached_in: Cell::new(None),
            tokens_cache_write: Cell::new(None),
            cost_usd: Cell::new(None),
            paused: Arc::default(),
        }
    }

    fn observe_complete(&self) {
        self.effects_run.set(self.effects_run.get() + 1);
    }

    /// `_TotalsAccumulator.observe`'s own tokens/cost half -- *meta* is
    /// a completing effect's own `meta` snapshot. Sums this same
    /// effect's own [`effect_totals_fields`] (#855): the key list and the
    /// `<field>_total`-before-plain precedence are written once there, so a
    /// container's `meta` (never setting any of these fields) naturally
    /// adds nothing here.
    fn observe_meta(&self, meta: &Value) {
        let Some(meta) = meta.as_dict() else {
            return;
        };
        for (key, value) in effect_totals_fields(meta) {
            match (key, value) {
                ("tokens_sent", Value::Int(electricity_value::IntValue::Small(n))) => {
                    self.tokens_sent.set(self.tokens_sent.get() + n);
                }
                ("tokens_received", Value::Int(electricity_value::IntValue::Small(n))) => {
                    self.tokens_received.set(self.tokens_received.get() + n);
                }
                ("tokens_cached_in", Value::Int(electricity_value::IntValue::Small(n))) => {
                    self.tokens_cached_in
                        .set(Some(self.tokens_cached_in.get().unwrap_or(0) + n));
                }
                ("tokens_cache_write", Value::Int(electricity_value::IntValue::Small(n))) => {
                    self.tokens_cache_write
                        .set(Some(self.tokens_cache_write.get().unwrap_or(0) + n));
                }
                ("cost_usd", Value::Float(cost)) => {
                    self.cost_usd
                        .set(Some(self.cost_usd.get().unwrap_or(0.0) + cost));
                }
                _ => unreachable!("effect_totals_fields's own keys/value shapes"),
            }
        }
    }

    /// What the limits of a run go by.
    fn spent(&self) -> run_limits::Spent {
        run_limits::Spent {
            steps: self.effects_run.get(),
            tokens: self.tokens_sent.get() + self.tokens_received.get(),
            cost_usd: self.cost_usd.get().unwrap_or(0.0),
        }
    }

    fn value(&self, wall_time_s: f64) -> Value {
        let mut dict = Dict::new();
        dict.insert(
            Value::Str("wall_time_s".to_string()),
            Value::from(wall_time_s),
        );
        dict.insert(
            Value::Str("effects_run".to_string()),
            Value::from(self.effects_run.get() as i64),
        );
        dict.insert(
            Value::Str("tokens_sent".to_string()),
            Value::from(self.tokens_sent.get()),
        );
        dict.insert(
            Value::Str("tokens_received".to_string()),
            Value::from(self.tokens_received.get()),
        );
        if let Some(cached_in) = self.tokens_cached_in.get() {
            dict.insert(
                Value::Str("tokens_cached_in".to_string()),
                Value::from(cached_in),
            );
        }
        if let Some(cache_write) = self.tokens_cache_write.get() {
            dict.insert(
                Value::Str("tokens_cache_write".to_string()),
                Value::from(cache_write),
            );
        }
        dict.insert(
            Value::Str("cost_usd".to_string()),
            self.cost_usd.get().map(Value::from).unwrap_or(Value::None),
        );
        let paused_ms = (self.paused.so_far().as_secs_f64() * 1000.0).round();
        if paused_ms > 0.0 {
            dict.insert(Value::from("paused_s"), Value::from(paused_ms / 1000.0));
        }
        Value::Dict(dict)
    }
}

/// Fans every [`RunObserver`] hook out to `--events`/`--live-state`
/// (issue #431's run-wiring step 16) and [`Totals`] -- the one place
/// `execute_root`'s three observer hooks (`effect_start`/
/// `effect_complete`/`dispatch`) and its `write` hook (DESIGN.md's own
/// "coalesced by the caller" rule) are composed, since `RunObserver`
/// itself has no `&mut self` of its own to fan out with (every method
/// takes `&self`; this struct's own interior state -- [`Totals`],
/// `EventLog`, `LiveStateMirror` -- is each already `Cell`/`RefCell`-
/// based for exactly that reason).
struct Observer<'a> {
    totals: &'a Totals,
    /// The limits of this run, and the token that waits for them.
    limits: Option<(&'a run_limits::LimitWatch, &'a CancellationToken)>,
    /// Whether the run is told of each step without a known cost, which is
    /// done once.
    looks_for_unknown_cost: Cell<bool>,
    events: Option<&'a events::EventLog>,
    live_state: Option<&'a live_state::LiveStateMirror>,
    /// The state beside the open questions of this run.
    kept_state: Option<&'a KeptState>,
    /// Of whoever saves the state in the middle of the run.
    grafts: Option<&'a live_state::Grafts>,
    /// Issue #449, item 7's own per-instance `--events`
    /// pairing seam -- the fallback id source when `--events` itself
    /// is off, so `effect_start` always has *some* value to hand back
    /// regardless. When `--events` is on, [`events::EventLog::on_start`]'s
    /// own id is used instead (PR #454: a *second*,
    /// independent counter here could never line up with `EventLog`'s
    /// own per-path stack, which is keyed by the ids `EventLog::on_start`
    /// itself hands out).
    next_instance: std::cell::Cell<electricity_vm::observer::InstanceId>,
    /// Issue #855: the `meta` [`RunObserver::record_totals`] last saw,
    /// stashed here for the matching [`RunObserver::effect_complete`]
    /// call to hand to `EventLog::on_complete`'s own `end` line --
    /// `record_totals` always fires immediately before `effect_complete`
    /// for the same effect, with no `.await` in between at any call
    /// site in `electricity-vm`, so a single slot (taken, never just
    /// read, by `effect_complete`) can never carry a stale value from
    /// an unrelated effect into this one's own line.
    pending_totals_meta: std::cell::RefCell<Option<Value>>,
    /// What the run has to say at its end, for [`run::RunResult::warnings`].
    warnings: std::cell::RefCell<Vec<String>>,
    /// If a question can come, so that the time is counted in which nothing else
    /// runs.
    may_ask: bool,
}

impl RunObserver for Observer<'_> {
    fn effect_start(
        &self,
        path: &EffectPath,
        label: Option<&str>,
    ) -> electricity_vm::observer::InstanceId {
        if self.may_ask {
            self.totals.paused.on_start(&path.to_string());
        }
        if let Some(log) = self.events {
            return log.on_start(&path.to_string(), label);
        }
        let instance = self.next_instance.get() + 1;
        self.next_instance.set(instance);
        instance
    }

    fn pass_started(&self, path: &EffectPath, iteration: usize, label: &str) {
        if let Some(log) = self.events {
            log.on_pass(&path.to_string(), iteration, label);
        }
    }

    fn effect_complete(
        &self,
        path: &EffectPath,
        instance: electricity_vm::observer::InstanceId,
        error: Option<&str>,
        completed_at_is_truthy: bool,
    ) {
        if completed_at_is_truthy {
            self.totals.observe_complete();
        }
        if self.may_ask {
            self.totals.paused.on_complete(&path.to_string());
        }
        let meta = self.pending_totals_meta.borrow_mut().take();
        if let Some((watch, token)) = self.limits {
            if watch.after_step(self.totals.spent()) {
                token.wake();
            }
        }
        let is_unknown = |meta: &Value| completed_at_is_truthy && model_cost_unknown(meta);
        if self.looks_for_unknown_cost.get() && meta.as_ref().is_some_and(is_unknown) {
            self.looks_for_unknown_cost.set(false);
            self.warning(&format!(
                "The limit on the cost can't see {path}: it used a model whose cost isn't \
                 known. Nor can it see any other step like that."
            ));
        }
        if let Some(log) = self.events {
            log.on_complete(&path.to_string(), instance, error, meta.as_ref());
        }
    }

    fn dispatch(&self, path: &EffectPath, branches: usize, concurrency: usize) {
        if let Some(log) = self.events {
            log.on_dispatch(&path.to_string(), branches, concurrency);
        }
    }

    fn ask(
        &self,
        path: &EffectPath,
        instance: electricity_vm::observer::InstanceId,
        countdown_ms: Option<u64>,
    ) {
        if let Some(log) = self.events {
            log.on_ask(&path.to_string(), instance, countdown_ms);
        }
    }

    fn write(&self) {
        // Never take a store snapshot from inside
        // this hook, which fires synchronously from inside whatever
        // just wrote to the store and may still hold a borrow a frame
        // or two up its own call stack -- only ever record that a
        // change happened. `run_orchestration`'s own select loop is
        // the one place that ever turns this into a real snapshot and
        // a write (`LiveStateMirror::flush_if_due`'s own doc comment).
        self.write_passing();
        if let Some(kept) = self.kept_state {
            kept.state_changed();
        }
    }

    fn write_passing(&self) {
        if let Some(mirror) = self.live_state {
            mirror.mark_pending();
        }
    }

    fn step_begins(&self) {
        if let Some(kept) = self.kept_state {
            kept.write_what_is_new();
        }
    }

    fn warning(&self, message: &str) {
        self.warnings.borrow_mut().push(message.to_string());
    }

    fn register_child_graft(&self, node_path: &EffectPath, child_root: &electricity_vm::NodeRef) {
        if let Some(grafts) = self.grafts {
            grafts.register_child_graft(node_path, child_root);
        }
    }

    fn clear_graft(&self, node_path: &EffectPath, child_root: &electricity_vm::NodeRef) {
        if let Some(grafts) = self.grafts {
            grafts.clear_graft(node_path, child_root);
        }
    }

    fn register_tree_branches(&self, node_path: &EffectPath, branches: &[electricity_vm::NodeRef]) {
        if let Some(grafts) = self.grafts {
            grafts.register_tree_branches(node_path, branches);
        }
    }

    fn clear_tree_branches(&self, node_path: &EffectPath, branches: &[electricity_vm::NodeRef]) {
        if let Some(grafts) = self.grafts {
            grafts.clear_tree_branches(node_path, branches);
        }
    }

    // A report never fires effect_start/effect_complete, so it never
    // reaches `self.totals` at all (#605) -- only `--events` (through
    // this hook) and the console line below. `electricity`'s own CLI
    // has no `--quiet`/`--json` flag to suppress the line under
    // (unlike `cof run`'s), so it prints whenever stdout is a TTY --
    // the same auto-quiet rule `cof run` applies, since a non-TTY
    // stdout is this crate's own state/failure-payload JSON contract
    // (DESIGN.md §6.5) that a report line must not interleave with.
    // `println!` panics on a write error (EPIPE/EIO -- a closed pipe,
    // or a hung-up terminal, e.g. a report in `finally` after SIGHUP);
    // `writeln!` to a locked stdout, its result discarded, cannot --
    // the one place this crate writes to stdout directly rather than
    // handing rendered text back to `electricity-cli`'s own writer,
    // since `RunRequest` has no callback seam for a mid-run console
    // line (`out`/`events`/`live_state` are all file paths, opened and
    // owned entirely inside `run_orchestration`).
    fn report(
        &self,
        path: &EffectPath,
        level: electricity_bytecode::ReportLevel,
        message: &str,
        data: Option<&Value>,
    ) {
        let level_str = match level {
            electricity_bytecode::ReportLevel::Info => "info",
            electricity_bytecode::ReportLevel::Warning => "warning",
        };
        if let Some(log) = self.events {
            log.on_report(&path.to_string(), level_str, message, data);
        }
        if std::io::stdout().is_terminal() {
            use std::io::Write as _;
            let colors_enabled = report_line_colors_enabled(
                std::env::var_os("NO_COLOR").as_deref(),
                std::env::var_os("TERM").as_deref(),
            );
            let line = format_report_line(level, message, colors_enabled);
            others_write();
            let _ = writeln!(std::io::stdout().lock(), "{line}");
        }
    }

    fn record_totals(&self, meta: &Value) {
        self.totals.observe_meta(meta);
        *self.pending_totals_meta.borrow_mut() = Some(meta.clone());
    }

    fn progress(
        &self,
        path: &EffectPath,
        instance: electricity_vm::observer::InstanceId,
        attempt: u32,
        data: &electricity_vm::observer::ProgressData,
    ) {
        if let Some(log) = self.events {
            log.on_progress(&path.to_string(), instance, attempt, data);
        }
    }

    fn decision(&self, path: &EffectPath, payload: &Value) {
        if let Some(log) = self.events {
            log.on_decision(&path.to_string(), payload);
        }
    }

    fn wants_decisions(&self) -> bool {
        self.events.is_some()
    }
}

/// Whether the report console line may use ANSI color, mirroring Rich's
/// own rule (`cof run`'s `[yellow]...[/yellow]` goes through Rich, which
/// cof never overrides): no color when `NO_COLOR` is set to a non-empty
/// value, or when `TERM` is exactly `dumb`.
fn report_line_colors_enabled(
    no_color: Option<&std::ffi::OsStr>,
    term: Option<&std::ffi::OsStr>,
) -> bool {
    if no_color.is_some_and(|v| !v.is_empty()) {
        return false;
    }
    if term == Some(std::ffi::OsStr::new("dumb")) {
        return false;
    }
    true
}

/// The report console line's text -- `▸ {message}`, wrapped in
/// `\x1b[33m...\x1b[0m` (cof's own yellow) at `level: warning` when
/// *colors_enabled*, matching `cof run`'s own `[yellow]...[/yellow]` styling.
fn format_report_line(
    level: electricity_bytecode::ReportLevel,
    message: &str,
    colors_enabled: bool,
) -> String {
    let warning = matches!(level, electricity_bytecode::ReportLevel::Warning);
    let message = without_controls(message);
    if warning && colors_enabled {
        format!("\x1b[33m▸ {message}\x1b[0m")
    } else {
        format!("▸ {message}")
    }
}

/// The folder that the document's own relative paths are read in.
fn document_folder(program: &electricity_bytecode::Program) -> &Path {
    match &program.document {
        Some(document) => &document.resolved_directory,
        None => Path::new("."),
    }
}

/// `state.setdefault("runtime", {}).setdefault("last_run", {})`, then
/// `["completed_at"] = ...; ["totals"] = ...` -- issue #431's run-wiring
/// steps 17/18, applied uniformly whether `runtime.last_run` already
/// carries the full shape step 12 wrote (a failure after that point:
/// only `completed_at`/`totals` are overwritten, every other key kept)
/// or doesn't exist at all yet (a failure before it: a sparse `{
/// completed_at, totals }` is all this ever produces, matching Python's
/// own `setdefault`-only behaviour exactly -- `run_id`/`orchestration_
/// path`/... are never backfilled for a failure that happened before
/// they were ever assigned).
fn finalize_last_run(store: &Store, totals: &Totals, wall_time_s: f64) {
    let runtime = store
        .ensure_dict(&store.root, Value::Str("runtime".to_string()))
        .expect("Store::ensure_dict never fails");
    let last_run = store
        .ensure_dict(&runtime, Value::Str("last_run".to_string()))
        .expect("Store::ensure_dict never fails");
    store.set_leaf(
        &last_run,
        Value::Str("completed_at".to_string()),
        Value::Str(now_iso()),
    );
    store.set_leaf(
        &last_run,
        Value::Str("totals".to_string()),
        totals.value(wall_time_s),
    );
}

/// `state.setdefault("runtime", {}).setdefault("plugins", {})`, then
/// default `configured`/`loaded`/`events` to `[]` unless each is
/// already a list -- issue #431's run-wiring step 18's own plugins-meta
/// setdefault, applied the same way regardless of how early the failure
/// happened (see [`finalize_last_run`]'s own doc comment).
fn finalize_plugins_meta(store: &Store) {
    let runtime = store
        .ensure_dict(&store.root, Value::Str("runtime".to_string()))
        .expect("Store::ensure_dict never fails");
    let plugins = store
        .ensure_dict(&runtime, Value::Str("plugins".to_string()))
        .expect("Store::ensure_dict never fails");
    for key in ["configured", "loaded", "events"] {
        let already_list = matches!(
            plugins.borrow().get(&Value::Str(key.to_string())),
            Some(electricity_vm::store::Slot::Value(Value::List(_)))
        );
        if !already_list {
            store.set_leaf(
                &plugins,
                Value::Str(key.to_string()),
                Value::List(Vec::new()),
            );
        }
    }
}

/// The signal `token` was first cancelled with, if any -- POSIX's own
/// stable `SIGHUP`/`SIGINT`/`SIGTERM` numbers (1/2/15, identical on
/// Linux and macOS), matching the raw signum `electricity-cli`'s own
/// signal-handling task calls [`CancellationToken::request`] with.
fn signal_from_token(token: &CancellationToken) -> Option<Signal> {
    match token.signum() {
        Some(2) => Some(Signal::Sigint),
        Some(15) => Some(Signal::Sigterm),
        Some(1) => Some(Signal::Sighup),
        _ => None,
    }
}

/// The current process environment, as [`electricity_config::resolve_config`]'s
/// own `CIRCUITRY_*`-overlay parameter -- the one place this crate
/// reads the process environment for that, so [`config_error`] and
/// [`run_orchestration`] always resolve the exact same config for the
/// exact same *config_path*, never drifting apart on what counts as
/// "the environment" between the two.
///
/// Reads `std::env::vars_os()`, not `std::env::vars()` (issue #468's
/// startup-crash comment): `vars()` panics on any variable whose name
/// or value isn't valid Unicode, so a single stray non-UTF-8 variable
/// anywhere in the environment -- unrelated to this run, and not even
/// one `resolve_config` would ever look at -- would exit every
/// `electricity` run with code 101 before it did anything at all. `cof`
/// reads the same environment without trouble, because Python decodes
/// `os.environ` with `surrogateescape`, never raising. Only `CIRCUITRY_*`
/// names matter to `resolve_config`, so a non-UTF-8 name or value is
/// simply dropped here rather than surrogate-escaped to match Python
/// byte for byte -- a `CIRCUITRY_*` override is always meant to be read
/// back as text, so a non-UTF-8 one could never have been a real config
/// override to begin with.
fn current_env_vars() -> std::collections::HashMap<String, String> {
    std::env::vars_os()
        .filter_map(|(key, value)| {
            let key = electricity_platform::environment::variable_name(key.into_string().ok()?);
            let value = value.into_string().ok()?;
            Some((key, value))
        })
        .collect()
}

/// *config_path*'s own resolved config, or its config error text on
/// failure. `electricity-cli`'s own "a config error exits 1 with
/// Circuitry's own text and writes no `--out`" special case (issue
/// #431's run-wiring step 1): Circuitry's `CircuitryGroup.invoke`
/// catches a `ConfigError` *around* the whole CLI command, before
/// `run()`'s own JSON-output logic (`json_out`/`console.print_json`)
/// is ever reached, so a config error prints nothing on stdout at
/// all -- unlike every other failure [`run_orchestration`] itself
/// reports, which always goes through that logic. A caller that wants
/// this distinction checks this function *before* building a
/// [`RunRequest`] -- resolving config here, first, is also `cof run`'s
/// own resolution order (`cli/app.py` resolves config at ~:1127,
/// before `_resolve_orchestration`/`_parse_env_vars`), so this is
/// where `electricity_config::resolve_config`'s own `log::warn!`
/// ("Unknown environment ...", issue #442) belongs for
/// `electricity-cli`'s own caller. On success, pass the `Ok` value to
/// [`run_orchestration_with_config`] rather than building a
/// [`RunRequest`] and calling [`run_orchestration`] (which resolves
/// config again, independently -- fine for a direct caller like this
/// crate's own tests, but it would log that same warning a second
/// time for a caller that already has it from here).
pub fn config_error(config_path: &Path) -> Result<CircuitryConfig, String> {
    electricity_config::resolve_config(config_path, &current_env_vars()).map_err(|err| err.0)
}

/// [`config_error`]'s own counterpart for `electricity run` (issue
/// #728), where `--config` is optional: *explicit_path* is `--config`'s
/// own value, `None` when it was omitted -- ported from `cli/config.py::
/// resolve_config`'s *other* branch (`electricity_config::
/// resolve_config_for_run`'s own doc comment), so this additionally
/// returns the run's own config-resolution warnings (a discovered but
/// untrusted/changed project config's one line) for the caller to merge
/// into `RunResult.warnings` the same way `cli/runtime_shim.py::run`
/// does (`warnings.extend(cfg.resolution_warnings())`) -- there is no
/// `RunRequest`/`RunResult` seam of its own for a *pre*-run warning, so
/// `electricity-cli`'s own caller folds this `Vec` into the one it
/// already prints via [`crate::run::RunResult::warnings`] once the run
/// itself returns.
pub fn config_error_for_run(
    explicit_path: Option<&Path>,
    cwd: &Path,
) -> Result<(CircuitryConfig, Vec<String>), String> {
    let home = std::env::home_dir();
    electricity_config::resolve_config_for_run(
        explicit_path,
        cwd,
        home.as_deref(),
        &current_env_vars(),
    )
    .map(|resolved| (resolved.config, resolved.warnings))
    .map_err(|err| err.0)
}

/// Runs *req* the way `electricity <config.json> <doc> ...` does (issue
/// #431's run-wiring table, steps 1-19) -- resolving the config,
/// seeding and checking the document, refusing unsupported content,
/// then executing it ([`electricity_vm::execute_root`]) with
/// `--events`/`--live-state` observing it, every error path producing
/// the same [`RunResult`] shape a success does. *token* is armed for
/// the duration of this call only -- `electricity-cli`'s own job (issue
/// #431's Signals section), not this function's.
///
/// `RunResult::state` is `None` for exactly two outcomes, both before
/// any effect could possibly have run: a config error (step 1, this
/// function's very first fallible step) and a refusal of unsupported
/// content (wired in right after every check error and before any file
/// is written, issue #408) -- the refusal is the one place
/// after state-seeding that deliberately *discards* whatever this
/// function already wrote to *store* rather than reporting it, so a
/// refused run leaves no `--out`/`--events`/`--live-state` trace at all.
pub async fn run_orchestration(req: &RunRequest, token: &CancellationToken) -> RunResult {
    run_orchestration_with(req, &Host::new(), token).await
}

/// [`run_orchestration`] for an app with models and tools of its own: a document
/// names those of *host* like any other.
pub async fn run_orchestration_with(
    req: &RunRequest,
    host: &Host,
    token: &CancellationToken,
) -> RunResult {
    // Step 1: config -- a config error exits 1 with Circuitry's own
    // text and writes no --out (no state exists yet to write). Resolved
    // here, and only here, for a caller that hasn't already resolved it
    // itself (`electricity-cli`'s own entry point has -- see
    // [`run_orchestration_with_config`]'s own doc comment) -- this is
    // every direct caller in this crate's own tests, so this is where
    // `electricity_config::resolve_config`'s own `log::warn!` ("Unknown
    // environment ...", issue #442) fires for them.
    let env_vars = current_env_vars();
    let Some(config_path) = req.config_path.as_ref() else {
        return RunResult {
            ok: false,
            out_path: None,
            state: None,
            error: Some(
                "no config path given to run_orchestration; use run_orchestration_with_config \
                 for config discovery (electricity::config_error_for_run)"
                    .to_string(),
            ),
            warnings: Vec::new(),
            signal: None,
            limit: None,
            resume_refused: false,
            began: false,
        };
    };
    match electricity_config::resolve_config(config_path, &env_vars) {
        Ok(cfg) => run_with(cfg, req, host, token, &|_| {}).await,
        Err(err) => RunResult {
            ok: false,
            out_path: None,
            state: None,
            error: Some(err.0),
            warnings: Vec::new(),
            signal: None,
            limit: None,
            resume_refused: false,
            began: false,
        },
    }
}

/// [`run_orchestration`]'s own step 1 already done by *cfg* -- the one
/// `electricity-cli` itself calls, with the `CircuitryConfig`
/// [`config_error`]'s own resolve (run first, before even the
/// orchestration-path-exists check below, to match `cof run`'s own
/// resolution order -- `cli/app.py` resolves config at ~:1127, before
/// `_resolve_orchestration` at ~:1150 and `_parse_env_vars` at ~:1270)
/// already produced. A second call to `electricity_config::resolve_config`
/// for the same invocation would log "Unknown environment ..." (issue
/// #442) a second time, where a single `cof run` only ever logs it once
/// -- so this function trusts *cfg* instead of resolving it again, and
/// is the only way to reach the rest of this run without doing so.
/// *say_at_once* gets what is to be said before the first step (#1267), in that
/// moment; [`RunResult::warnings`] has it as well.
pub async fn run_orchestration_with_config(
    cfg: CircuitryConfig,
    req: &RunRequest,
    token: &CancellationToken,
    say_at_once: &dyn Fn(&str),
) -> RunResult {
    run_with(cfg, req, &Host::new(), token, say_at_once).await
}

async fn run_with(
    cfg: CircuitryConfig,
    req: &RunRequest,
    host: &Host,
    token: &CancellationToken,
    say_at_once: &dyn Fn(&str),
) -> RunResult {
    let run_t0 = Instant::now();
    let mut warnings: Vec<String> = req.config_warnings.clone();

    // Step 4: seed state -- every failure from here on reports *some*
    // state, even if sparse, and carries the same `input` a `cof run`
    // of the same `-e` values would (PR #441). `--state <path>` (issue
    // #727) seeds the *whole* saved tree instead of just `input`,
    // relinking a `last` alias the same way `cli/runtime_shim.py::
    // _load_state`'s own `link_last_refs` does -- a missing or
    // unparseable file is this run's own failure, reported with no
    // state at all (`state: None`), the same shape a config error
    // reports (this function's own doc comment): nothing has been
    // seeded yet for either to show.
    let store = match &req.state_path {
        Some(state_path) => {
            let text = match std::fs::read_to_string(state_path) {
                Ok(text) => text,
                Err(_) => {
                    let not_found = format!("state file not found: {}", state_path.display());
                    let error = match &req.goes_on_with {
                        // It was there when this run was found.
                        Some(_) => electricity_ask::folder::goes_on_already().to_string(),
                        None => not_found,
                    };
                    return RunResult {
                        ok: false,
                        out_path: None,
                        state: None,
                        error: Some(error),
                        warnings,
                        signal: None,
                        limit: None,
                        resume_refused: false,
                        began: false,
                    };
                }
            };
            let mut loaded_state = match electricity_json::loads(&text) {
                Ok(value @ Value::Dict(_)) => value,
                Ok(_) => {
                    return RunResult {
                        ok: false,
                        out_path: None,
                        state: None,
                        error: Some(
                            "The saved state to resume from is not a JSON object.".to_string(),
                        ),
                        warnings,
                        signal: None,
                        limit: None,
                        resume_refused: false,
                        began: false,
                    };
                }
                Err(err) => {
                    return RunResult {
                        ok: false,
                        out_path: None,
                        state: None,
                        error: Some(format!("{}: {err}", state_path.display())),
                        warnings,
                        signal: None,
                        limit: None,
                        resume_refused: false,
                        began: false,
                    };
                }
            };
            if let Some(paused) = &req.goes_on_with {
                paused_run::forget_what_ended_before(paused, &mut loaded_state);
            }
            Store::with_resumed_state(loaded_state)
        }
        None => Store::new(),
    };
    if req.state_path.is_none() {
        state::seed_state(&store, &req.inputs);
    }

    // A pre-execution check failure (every `fail!` call site below)
    // reports the interrupt text/signal instead of the check's own real
    // error whenever *token* was already cancelled by the time the
    // check failed -- `cli/interrupts.py`'s own handler raises
    // `KeyboardInterrupt` (or a subclass) in the main thread the moment
    // a signal arrives, at whatever bytecode boundary Python happens to
    // be at; `runtime_shim.run`'s own broad `except (Exception,
    // KeyboardInterrupt)` never distinguishes where that boundary fell,
    // so a SIGINT arriving mid-check in cof reports `Interrupted
    // (Ctrl-C/SIGINT)`/exit 130 there too, not the check's own text
    // (PR #441 -- this file's own earlier comment here
    // claimed the opposite, which was never actually true of cof).
    // Here only the wait for an adapter ends in the middle
    // (`preflight.rs`); every other check runs to completion once
    // started, unlike Python's per-bytecode-instruction signal delivery.
    // So this is the next best thing: ask *once*, right when a check has
    // already failed, whether a signal got there first.
    macro_rules! fail {
        ($message:expr) => {{
            let totals = Totals::new();
            finalize_last_run(&store, &totals, run_t0.elapsed().as_secs_f64());
            finalize_plugins_meta(&store);
            let signal = signal_from_token(token);
            let error = match signal {
                Some(signal) => signal.interrupt_text().to_string(),
                None => $message,
            };
            return RunResult {
                ok: false,
                out_path: None,
                state: Some(store.saved(&store.root)),
                error: Some(error),
                warnings,
                signal,
                limit: None,
                resume_refused: false,
                began: false,
            };
        }};
    }

    // `--resume`'s own document-hash refusal (`cli/app.py::
    // _resolve_resume_state`) happens entirely *before* `cof run`'s own
    // `run()` is ever called, so a refused resume writes nothing at
    // all -- not even back to the file it would have resumed from. The
    // ordinary `fail!` above reports the whole (seeded, but never run)
    // state, which `--resume`'s own `--out` default (DESIGN.md §6.8)
    // would otherwise write straight back onto `--state`'s own file.
    macro_rules! fail_no_resume_state {
        ($message:expr) => {{
            let signal = signal_from_token(token);
            let error = match signal {
                Some(signal) => signal.interrupt_text().to_string(),
                None => $message,
            };
            return RunResult {
                ok: false,
                out_path: None,
                state: None,
                error: Some(error),
                warnings,
                signal,
                limit: None,
                resume_refused: true,
                began: false,
            };
        }};
    }

    // Step 5: load the document.
    //
    // One on-disk read per file from here through `post_state_checks`
    // below (#405, dropped explicitly right after it, well before any
    // further `.await` this function reaches): the document load here,
    // `document_hash` (step 12) and `post_state_checks`'s own compile step
    // and digest all share it -- see `electricity_compiler::file_cache::
    // enter`'s own doc comment. Safe only because nothing between here and
    // that explicit drop suspends this `async fn`.
    let _file_cache = electricity_compiler::file_cache::enter();
    let mut check_options = electricity_compiler::CheckOptions {
        skip_preflight: true,
        trust_document: true,
        config_runtime: cfg.runtime.clone(),
        inputs: req.inputs.clone(),
        profile_inputs: indexmap::IndexMap::new(),
        own_names: host.names().clone(),
    };
    let loaded = match &req.text {
        None => electricity_compiler::prepare_document(&req.orchestration_path, &check_options),
        Some(text) => electricity_compiler::prepare_text(&req.orchestration_path, text.clone()),
    };
    let loaded = match loaded {
        Ok(loaded) => loaded,
        Err(err) => fail!(err.to_string()),
    };
    // A document inside the library cache directory is one somebody else
    // wrote, whatever names it (#337, #343): it is limited, and it needs
    // consent for what it can do. Any other is the user's own, and so is a text
    // that stands for a document there.
    let runtime = cfg.runtime.as_ref();
    if let Err(err) = electricity_compiler::library_sources::Registry::from_runtime(runtime) {
        fail!(err);
    }
    let in_library_cache = req.text.is_none()
        && electricity_compiler::library::is_cached(&req.orchestration_path, runtime);
    let loaded = if in_library_cache {
        let came_in = electricity_compiler::library::library_root(&req.orchestration_path, runtime);
        loaded.from_the_library_cache(cfg.trust_orchestration_runtime, came_in)
    } else {
        loaded
    };

    // PR #441: re-seed `state["input"]` now that the
    // real document is loaded, restoring a declared `type: string`
    // input's own raw `-e` text the same way `cli/app.py::
    // _restore_raw_text_for_string_inputs` does before `run()` is ever
    // called -- every failure from here on (allowlist, effective
    // settings, complexity, concurrency, persistence) must report that
    // restoration too, not only a failure that happens to reach
    // `build_input_namespace` (step 10) itself. Never `apply_declared_
    // inputs`'d yet (that's step 10's own job, below) -- this is still
    // just the sniffed-and-string-restored seed.
    // `--state <path>` (issue #727): never a wholesale replace --
    // `cli/app.py`'s own `apply_inline_overrides` merges fresh `-e`
    // values onto the *resumed* `input` dict, `-e` winning, rather
    // than rebuilding the namespace from `-e` alone the way the
    // ordinary (no `--state`) path below does; with no `-e` at all,
    // the resumed `input` is left exactly as the saved state had it.
    let is_resumed = req.resume || req.steps.starts_at_a_step();
    if req.state_path.is_some() {
        if !req.inputs.is_empty() {
            let (restored_input, _) =
                electricity_compiler::seeded_input_namespace(&loaded.document, &check_options);
            match store.child(&store.root, &Value::Str("input".to_string())) {
                Ok(Some(input_node)) => {
                    // `cof run --resume` (#584): named before any key is
                    // overwritten, so the warning below can still say
                    // what each one held *before* this run's own `-e`
                    // changed it -- `cli/app.py`'s own `saved_input`
                    // snapshot, taken the same way, right before its own
                    // `apply_inline_overrides` call.
                    let old_values: indexmap::IndexMap<Value, Value> = if is_resumed {
                        restored_input
                            .keys()
                            .map(|k| (k.clone(), peeked_value(&store, &input_node, k)))
                            .collect()
                    } else {
                        indexmap::IndexMap::new()
                    };
                    for (k, v) in &restored_input {
                        store.set_leaf(&input_node, k.clone(), v.clone());
                    }
                    if is_resumed {
                        warn_resumed_input_changes(&loaded.document, &old_values, &restored_input);
                    }
                }
                _ => {
                    // In practice `store.child` above always matches
                    // `Some(..)`: `Store::with_resumed_state`'s own
                    // `migrate_legacy_state` already lifted a genuinely
                    // input-less saved state's bare root keys under
                    // `input` (inserting an empty dict there even with
                    // nothing to lift) before this function ever runs.
                    // Kept as a defensive fallback matching cof's own
                    // `_warn_resumed_input_changes`, which treats a
                    // missing `saved_input` as `{}` rather than silently
                    // warning nothing the way a bare `replace_input_
                    // namespace` would.
                    if is_resumed {
                        warn_resumed_input_changes(
                            &loaded.document,
                            &indexmap::IndexMap::new(),
                            &restored_input,
                        );
                    }
                    state::replace_input_namespace(&store, restored_input);
                }
            }
        }
    } else {
        let (restored_input, _) =
            electricity_compiler::seeded_input_namespace(&loaded.document, &check_options);
        state::replace_input_namespace(&store, restored_input);
    }

    // `cof run --resume` (issue #727): refuse a document that changed
    // since the run being resumed -- a stale node's recorded
    // `params_rendered`/output could no longer match what this
    // document would now produce for it. Only checked with `--resume`
    // itself (a plain `--state` with no `--resume` trusts the file
    // outright, matching `cli/runtime_shim.py`'s own `_load_state`,
    // which never checks a hash at all) and skipped entirely by
    // `--force`.
    if (req.resume || req.steps.starts_at_a_step()) && !req.force {
        // `cli/app.py::_resolve_resume_state`'s own `last_run_record =
        // loaded.get("runtime", {}).get("last_run") if isinstance(...,
        // dict) else None` -- a missing/non-dict `runtime` means
        // `recorded_hash` is `None` outright; it never falls back to a
        // root-level `last_run` the way a plain-state load's own
        // `hydrate_resumed_state` tolerates for other purposes. An empty
        // string is `not recorded_hash` too (`if not recorded_hash:`'s
        // own Python truthiness) -- the same "no document_hash" refusal
        // as a missing one, never "changed".
        let recorded_hash = match store.child(&store.root, &Value::Str("runtime".to_string())) {
            Ok(Some(runtime_node)) => {
                match store.peek(&runtime_node, &Value::Str("last_run".to_string())) {
                    Some(electricity_vm::Slot::Node(last_run)) => {
                        match store.peek(&last_run, &Value::Str("document_hash".to_string())) {
                            Some(electricity_vm::Slot::Value(Value::Str(ref s)))
                                if !s.is_empty() =>
                            {
                                Some(s.clone())
                            }
                            _ => None,
                        }
                    }
                    _ => None,
                }
            }
            _ => None,
        };
        match recorded_hash {
            None => fail_no_resume_state!(
                "The saved state to resume from has no \
                 runtime.last_run.document_hash \u{2014} it wasn't written by `cof run` (or \
                 predates this field), so there is no way to tell whether this document \
                 changed since it ran. Pass --force to resume anyway."
                    .to_string()
            ),
            Some(recorded_hash) => {
                let current_hash = loaded.content_digest();
                let matches = current_hash.as_ref().is_none_or(|current| {
                    if *current == recorded_hash {
                        return true;
                    }
                    // `core/resume.py::_legacy_document_sha256` fallback
                    // (pre-#407 algorithm): a state file an older
                    // release wrote still resumes without --force.
                    loaded
                        .legacy_sha256()
                        .is_some_and(|legacy| legacy == recorded_hash)
                });
                if !matches {
                    fail_no_resume_state!(format!(
                        "{} changed since the run being resumed (content hash differs) \
                         \u{2014} rerun from scratch, or pass --force to resume anyway.",
                        req.orchestration_path.display()
                    ));
                }
            }
        }
    }

    let set_values = match from_step::parse_set(&req.steps.set, &store) {
        Ok(values) => values,
        Err(sentence) => fail_no_resume_state!(sentence),
    };

    // `electricity-config`'s own first caller (vm-lanes.md's own row for
    // this module): between resolve_config and effective_settings, the
    // same position `runtime_shim.run` checks it in (issue #448,
    // item U4(b)): `electricity_compiler::
    // use_children::allowlist_denials` walks every literal `use` child
    // reachable from the document too (path and inline alike),
    // `cli/allowlist.py::check_allowlist`'s own shape -- a document
    // whose own text is clean but whose `use` child names a denied
    // adapter/tool is rejected here, by this allowlist's own denial
    // text, rather than only later by the capability refusal below.
    let allow_errors = electricity_compiler::use_children::allowlist_denials(
        &loaded.document,
        Some(loaded.entry()),
        loaded.came_in.as_deref(),
        cfg.runtime.as_ref(),
        cfg.enabled_adapters.as_deref(),
        cfg.enabled_tools.as_deref(),
    );
    if !allow_errors.is_empty() {
        fail!(format!(
            "Allowlist enforcement failed: {}",
            allow_errors.join("; ")
        ));
    }

    // Capability consent (issue #337, ported for #728): for a document inside
    // the library cache directory, which is what a library-name run would
    // reach, and for any such file that the user's own document names by its
    // path. An entry of a library that its `ref:` names is gated the same. A
    // `cof run-library` asset and a run by a library name have no electricity
    // equivalent: every run here is named by path.
    let allowed: std::collections::BTreeSet<String> =
        req.allow_capabilities.iter().cloned().collect();
    let consent_runtime = match in_library_cache {
        true => cfg.runtime.clone(),
        false => {
            electricity_compiler::library::consent_runtime(&loaded.document, cfg.runtime.as_ref())
        }
    };
    let earlier = req.goes_on_with.as_ref();
    let earlier = earlier.map(|run| paused_run::consent_of(run, consent_runtime.as_ref()));
    let granted = match electricity_compiler::library::enforce_consent(
        loaded.entry(),
        &loaded.document,
        consent_runtime.as_ref(),
        &allowed,
        earlier.as_ref(),
    ) {
        Ok(granted) => granted,
        Err(refusal) => fail!(refusal),
    };
    let refused = electricity_compiler::library::refused_own_tools(
        loaded.entry(),
        &loaded.document,
        consent_runtime.as_ref(),
        host.names(),
    );
    if !refused.is_empty() {
        fail!(refused.join("; "));
    }

    // `--profile <path>` (issue #495): loaded right after the
    // allowlist check and before effective settings (DESIGN §6.11,
    // `electricity_config::profile`'s own vm-lanes.md row) -- an
    // explicit path only, never discovered by name. A load/schema/
    // effect-path-validation failure is the run error, with state
    // (`fail!`): it has a direct Python equivalent, unlike the two
    // refusals above.
    let profile = match &req.profile_path {
        Some(path) => {
            // One in the library cache came from there, whatever names it.
            let runtime = cfg.runtime.as_ref();
            let of_library = electricity_compiler::library::is_cached(path, runtime);
            if of_library
                && !electricity_compiler::library::is_profile_beside(path, &req.orchestration_path)
            {
                fail!(format!(
                    "Profile {} is in the library cache, but it didn't come with this document: \
                     it isn't in the `profiles` folder beside it.",
                    path.display()
                ));
            }
            let profile = electricity_compiler::profile::load_profile(path, &loaded.document);
            match profile.and_then(|profile| match of_library {
                true => profile.from_a_library(),
                false => Ok((profile, Vec::new())),
            }) {
                Ok((profile, ignored)) => {
                    warnings.extend(ignored.iter().map(|key| {
                        format!(
                            "Ignored {key} from profile {}: it came with the document, and where a \
                        run is saved is the host's to say (a profile of your own can).",
                            Value::Str(profile.name.clone()).py_repr()
                        )
                    }));
                    Some(profile)
                }
                Err(err) => fail!(err.to_string()),
            }
        }
        None => None,
    };
    if let Some(profile) = &profile {
        check_options.profile_inputs = profile
            .inputs
            .iter()
            .filter_map(|(k, v)| k.as_str().map(|k| (k.to_string(), v.clone())))
            .collect();
        if req.state_path.is_some() {
            // `cli/runtime_shim.py::run`, ~:542-551: profile inputs are
            // a lower-priority base layer *under* whatever `--state`
            // already resumed (itself possibly already `-e`-overridden,
            // by the earlier merge above) -- `dict(profile.inputs)`
            // updated by the existing namespace, not the other way
            // round, so only a key the resumed namespace doesn't
            // already have is filled in from the profile.
            if let Ok(input_node) = store.ensure_dict(&store.root, Value::Str("input".to_string()))
            {
                for (key, value) in &check_options.profile_inputs {
                    let key = Value::Str(key.clone());
                    if store.peek(&input_node, &key).is_none() {
                        store.set_leaf(&input_node, key, value.clone());
                    }
                }
            }
        } else {
            // Profile `inputs:` become the base layer under `-e` (DESIGN
            // §6.11; `electricity_compiler::CheckOptions::profile_inputs`'s
            // own seam) -- re-seeding `state["input"]` again now, the same
            // way the step-5 reseed above already does, so every failure
            // from here on reports the profile-layered namespace too, not
            // only the one `build_input_namespace` (step 10) itself
            // produces.
            let (restored_input, _) =
                electricity_compiler::seeded_input_namespace(&loaded.document, &check_options);
            state::replace_input_namespace(&store, restored_input);
        }
    }

    // Step 6 (part 1): effective settings -- model/adapter/plugins/
    // runtime merge and `sources`, *document_name* naming the "Applied
    // host settings" notice exactly as `resolve_effective_settings`'s
    // own parameter of the same name does. `effective_settings_with_
    // profile` layers a loaded profile's own `model`/`adapter`/`out`/
    // `persistence` in at Python's own precedence (issue #495).
    let document_name = req.orchestration_path.file_name().and_then(|n| n.to_str());
    let mut effective = match electricity_config::effective_settings_with_profile(
        &cfg,
        &loaded.document,
        document_name,
        profile.as_ref(),
        electricity_config::RunOptions {
            adapter: req.adapter_override.as_deref(),
            model: req.model_override.as_deref(),
            limits: Some(&req.limits),
        },
        !in_library_cache,
    ) {
        Ok(effective) => effective,
        Err(err) => fail!(err.0),
    };
    warnings.extend(effective.warnings.clone());
    // A loaded profile's own `out:` (DESIGN §6.11) -- the plain `--out`
    // still outranks it (set below, at the same point the existing
    // `sources["out"] = "cli"` override already runs); every `fail!`
    // from here on reports whichever of the two actually applies.
    //
    // `--resume` with no `--out` of its own (DESIGN §6.8,
    // `RunRequest::resume_default_out`'s own doc comment): ranks below
    // a profile's own `out:` (just set, if any) and above writing
    // nothing -- applied only when `effective_settings_with_profile`
    // left `out` at its own "default" (`None`) tier, so a profile's
    // `out:` is never displaced by it.
    if effective.out.is_none() {
        if let Some(resume_out) = &req.resume_default_out {
            effective.out = Some(resume_out.clone());
            effective
                .sources
                .insert("out".to_string(), "resume".to_string());
        }
    }
    if req.steps.starts_at_a_step() {
        let source = req.state_path.as_deref();
        let out = effective.out.as_deref().filter(|_| req.out_path.is_none());
        if let Some(problem) = from_step::source_file_error(source, "The profile's 'out:'", out) {
            fail!(problem);
        }
    }
    let resolved_out_path = req.out_path.clone().or_else(|| effective.out.clone());
    if let Some(path) = &resolved_out_path {
        if let Some(why) = electricity_platform::private_files::why_not_written(path) {
            // The run ends with it, and a step that has run by then has sent its mails.
            let source = effective.sources.get("out").map(String::as_str);
            let what = match source.filter(|_| req.out_path.is_none()) {
                Some("profile") => "the profile's 'out:'",
                Some("resume") => "the state back to",
                _ => "--out",
            };
            let path = out::python_path_str(path);
            fail!(format!(
                "Could not write {what} {path}: {why}. No step has run."
            ));
        }
    }

    // Step 6 (part 2)/7/9: complexity validation (before the limiter),
    // the concurrency-config-error check, persistence validation
    // (after the limiter) -- everything `build_input_namespace` (step
    // 10) itself needs to *not* have run yet (PR #441): a failure here
    // means `check_interface_inputs` never got a
    // chance to touch `state["input"]` at all, so it must stay exactly
    // what the step-5 reseed above just left it as -- never the
    // partial, best-effort coercion pass that's only ever correct for
    // a step-10 failure itself.
    if let Err(err) = electricity_compiler::pre_input_checks(&loaded, effective.runtime.as_ref()) {
        fail!(err.to_string());
    }

    // `electricity_adapters::build_registry()` -- moved up from its old
    // position next to `RunContext`'s own construction (previously at
    // the unbuildable-adapter refusals below): the up-front alias
    // check right after this needs it before preflight ever runs.
    let mut adapters = electricity_adapters::build_registry();
    host.add_adapters(&mut adapters);
    let registry = tool_registry(host);

    // Every alias in the merged runtime is validated up front here,
    // whether or not any effect actually selects it (#656), identical
    // text to `cof`'s. A litellm-target alias is skipped: litellm
    // itself stays unbuildable in this engine, refused only when
    // actually used (`is_unbuildable`/`unbuildable_known_adapter`/
    // `profile_provider_unbuildable`, each resolved through its own
    // alias target first), never merely for being defined.
    let alias_check_runtime = effective.runtime.clone().unwrap_or(Value::None);
    let alias_errors = adapters.alias_config_errors(&alias_check_runtime);
    if !alias_errors.is_empty() {
        fail!(format!(
            "Invalid adapter aliases:\n{}",
            alias_errors
                .iter()
                .map(|e| format!("  - {e}"))
                .collect::<Vec<_>>()
                .join("\n")
        ));
    }

    // Every `runtime.adapters.<name>.api_key_env` is validated up front
    // here too, built-in or alias, whether or not any effect selects it
    // (#669), identical text to `cof`'s.
    let api_key_env_errors = adapters.adapter_api_key_env_errors(&alias_check_runtime);
    if !api_key_env_errors.is_empty() {
        fail!(format!(
            "Invalid adapter api_key_env:\n{}",
            api_key_env_errors
                .iter()
                .map(|e| format!("  - {e}"))
                .collect::<Vec<_>>()
                .join("\n")
        ));
    }

    // Profile routing pins and provider denials (issue #495):
    // run only when `profile.effects` is non-empty, after concurrency
    // and persistence validation (`pre_input_checks` bundles complexity,
    // concurrency and persistence into one call -- not a seam worth
    // splitting, so this sits after all three rather than strictly
    // between concurrency and persistence as `cli/runtime_shim.py` has
    // it; a documented divergence, visible only when a
    // document fails both at once).
    if let Some(profile) = &profile {
        if !profile.effects.is_empty() {
            let routing =
                electricity_config::resolve_complexity_settings(effective.runtime.as_ref())
                    .map(|c| c.routing)
                    .unwrap_or_default();
            if let Err(err) = electricity_config::validate_profile_routing_pins(
                &profile.effects,
                &routing,
                &profile.name,
            ) {
                fail!(err.to_string());
            }
            let profile_denials = electricity_config::profile_provider_denials(
                &profile.effects,
                cfg.enabled_adapters.as_deref(),
            );
            if !profile_denials.is_empty() {
                fail!(format!(
                    "Allowlist enforcement failed: {}",
                    profile_denials.join("; ")
                ));
            }
        }
    }

    // After step 9's own validation: a document/config that actually
    // *configures* persistence or recorders is refused with the
    // preview marker, exactly like any other unsupported content --
    // `validate_persistence`/`validate_persistence_block` (already run
    // inside `pre_input_checks`) only ever rejects a malformed block,
    // never a well-formed one, since M0-H has no real backend/loader
    // of its own to refuse through *that* path (issue #431's "Out of
    // scope" section; PR #441). No state at all is
    // written for this refusal, same as [`first_unsupported`]'s own --
    // and, now that this runs *before* step 10, `build_input_namespace`
    // is never even called for a run this refuses.
    if persistence_is_configured(effective.runtime.as_ref()) {
        return RunResult {
            ok: false,
            out_path: None,
            state: None,
            error: Some(format_config_refusal("runtime.persistence")),
            warnings,
            signal: None,
            limit: None,
            resume_refused: false,
            began: false,
        };
    }
    let recorders = electricity_config::recorder_kinds(effective.runtime.as_ref());
    if !effective.plugins.is_empty() || recorders.is_some() {
        let reason = match &recorders {
            Some(kinds) => recorders_reason(kinds),
            None => runtime_plugins_reason(&effective.plugins),
        };
        return RunResult {
            ok: false,
            out_path: None,
            state: None,
            error: Some(format_config_refusal(&reason)),
            warnings,
            signal: None,
            limit: None,
            resume_refused: false,
            began: false,
        };
    }

    // Step 10: check_interface_inputs -- replaces `state["input"]`
    // wholesale with the coerced/defaulted namespace (PR #441: a
    // key the final namespace doesn't carry forward,
    // e.g. an optional input whose seed was `null`, must not survive
    // from the step-5 reseed above). `--state` (issue #727): never a
    // rebuild from `-e` alone -- `core/interface_inputs.py::
    // check_interface_inputs` mutates whatever `input_ns` it's handed
    // in place (default-fill/require/coerce only; an undeclared key
    // stays untouched), so a resumed run's own already-merged `input`
    // (step 5's own merge above) is this step's starting point
    // instead of a fresh `-e`-only namespace that would drop every
    // resumed key `-e` didn't name again.
    let input_namespace_for_label: Value;
    if req.state_path.is_some() {
        let mut namespace: indexmap::IndexMap<Value, Value> = store
            .child(&store.root, &Value::Str("input".to_string()))
            .ok()
            .flatten()
            .map(|node| store.snapshot(&node))
            .and_then(|mut v| v.as_dict_mut().map(std::mem::take))
            .unwrap_or_default();
        let (_, iface_inputs) =
            electricity_compiler::seeded_input_namespace(&loaded.document, &check_options);
        let apply_result = match iface_inputs {
            Some(iface_inputs) => {
                electricity_compiler::apply_declared_inputs(&mut namespace, iface_inputs)
            }
            None => Ok(()),
        };
        match apply_result {
            Ok(()) => {
                input_namespace_for_label = Value::Dict(namespace.clone());
                state::replace_input_namespace(&store, namespace);
            }
            Err(err) => {
                state::replace_input_namespace(&store, namespace);
                fail!(err)
            }
        }
    } else {
        match electricity_compiler::build_input_namespace(&loaded.document, &check_options) {
            Ok(namespace) => {
                input_namespace_for_label = Value::Dict(namespace.clone());
                state::replace_input_namespace(&store, namespace);
            }
            Err(err) => {
                // Step 10 itself failed partway
                // through -- mirror Python's own in-place mutation of
                // `state["input"]` as far as it got before the first
                // violation (`build_input_namespace_best_effort`'s own doc
                // comment), replacing wholesale same as the success arm.
                let partial = electricity_compiler::build_input_namespace_best_effort(
                    &loaded.document,
                    &check_options,
                );
                state::replace_input_namespace(&store, partial);
                fail!(err)
            }
        }
    }

    // Step 5 (limiter build): already-validated counts straight into
    // `Limiter::with_limits` (concurrency_limits' own doc comment).
    let (max_concurrency, groups) = concurrency_limits(effective.runtime.as_ref());
    let limiter = Limiter::with_limits(max_concurrency, groups);

    // Step 8: runtime_config -- the merged runtime block plus the three
    // private keys a tool dispatch and this run's own metadata both
    // read off the identical value.
    let orchestration_dir = orchestration_dir_string(&req.orchestration_path);
    let runtime_config_value = build_runtime_config(
        effective.runtime.as_ref(),
        &cfg,
        &orchestration_dir,
        &Vec::from_iter(granted.allowed.iter().cloned()),
        granted.limits.as_ref(),
        effective.unchosen_model.as_deref(),
    );

    // Step 12 (part 1): `state.setdefault("runtime", {})` -- Python's
    // own order has this *before* `_run_id`/`_timestamp` are assigned
    // (`cli/runtime_shim.py::run`, ~:651-660), so the top-level key
    // order this run's own state ends up in is `input, runtime,
    // _run_id, _timestamp, prime` (confirmed against the golden run
    // corpus's own `json_parse_failure` case).
    let runtime_node = store
        .ensure_dict(&store.root, Value::Str("runtime".to_string()))
        .expect("Store::ensure_dict never fails");

    // Step 11: run_id/timestamp. A run that goes on in an earlier one keeps
    // its `_run_id` and `_timestamp`: the steps it reuses can have named
    // files by them. This run's own id is in `runtime.last_run.run_id`.
    let run_id = uuid::Uuid::new_v4().to_string();
    let timestamp = chrono::Utc::now().format("%Y%m%d_%H%M%S").to_string();
    let started_at = now_iso();
    for (name, new) in [("_run_id", run_id.clone()), ("_timestamp", timestamp)] {
        let name = Value::from(name);
        let is_kept =
            is_resumed && matches!(peeked_value(&store, &store.root, &name), Value::Str(_));
        if !is_kept {
            store.set_leaf(&store.root, name, Value::Str(new));
        }
    }

    // Run label (#752): rendered once, here, now that `input_namespace_
    // for_label` holds its final resolved values (the same namespace
    // step 10 above just wrote into the store). `--label` is literal
    // text and always wins over the document's own; otherwise the
    // document's top-level `name:` template (#908) renders against
    // `{"input": ...}` only -- nothing has run yet. A render failure
    // warns once (`crate::label`) and the run continues with no label;
    // either way the result passes through the same cleaning before it
    // reaches `--events`/`runtime.last_run`.
    let run_label = match req.label_override.as_deref() {
        Some(override_text) => {
            let cleaned = label::clean_label(override_text);
            if cleaned.is_empty() {
                None
            } else {
                Some(cleaned)
            }
        }
        None => {
            let label_template = loaded
                .document
                .as_dict()
                .and_then(|d| d.get(&Value::Str("name".to_string())))
                .and_then(|v| v.as_str());
            let (label_value, label_warning) =
                label::render_document_label(label_template, input_namespace_for_label);
            if let Some(warning) = label_warning {
                warnings.push(warning);
            }
            label_value
        }
    };

    // Step 12 (part 2): runtime.last_run -- `document_hash` is computed
    // independently of compilation, exactly as `cli/runtime_shim.py::run`
    // does (its own `document_content_digest` call, ~:666-683, happens
    // *before* the structural checks at ~:758 -- never gated on them
    // succeeding): a document that fails `post_state_checks` below still
    // gets a real digest here, not `null`. `None` only on an `OSError`-
    // equivalent (the file vanished between the earlier load and now).
    let document_hash = loaded.content_digest();

    let earlier_run = peeked_value(&store, &runtime_node, &Value::from("last_run"));
    // `created_at` says of a node if the run has written it, or had begun with it.
    let first_started_at = ["first_started_at", "started_at"]
        .into_iter()
        .filter_map(|field| earlier_run.as_dict()?.get(&Value::from(field)))
        .find(|at| matches!(at, Value::Str(at) if !at.is_empty()))
        .filter(|_| is_resumed)
        .cloned();
    // `state["runtime"]["last_run"] = {...}` (`cli/runtime_shim.py::run`,
    // ~:754) replaces the whole dict, rather than updating into whatever
    // `--state` resumed -- a stale `label`/`totals` from the saved run
    // must not survive into this run's own `runtime.last_run`.
    store.set_leaf(
        &runtime_node,
        Value::Str("last_run".to_string()),
        Value::Dict(Dict::new()),
    );
    let last_run_node = store
        .ensure_dict(&runtime_node, Value::Str("last_run".to_string()))
        .expect("Store::ensure_dict never fails");
    store.set_leaf(
        &last_run_node,
        Value::Str("run_id".to_string()),
        Value::Str(run_id.clone()),
    );
    store.set_leaf(
        &last_run_node,
        Value::Str("orchestration_path".to_string()),
        Value::Str(out::python_path_str(&req.orchestration_path)),
    );
    if let Some(text) = &req.text {
        store.set_leaf(
            &last_run_node,
            Value::from("text_path"),
            Value::Str(out::python_path_str(&text.read_from)),
        );
    }
    store.set_leaf(
        &last_run_node,
        Value::Str("document_hash".to_string()),
        document_hash.map(Value::Str).unwrap_or(Value::None),
    );
    store.set_leaf(
        &last_run_node,
        Value::Str("dry_run".to_string()),
        Value::Bool(false),
    );
    store.set_leaf(
        &last_run_node,
        Value::Str("validate_only".to_string()),
        Value::Bool(false),
    );
    store.set_leaf(
        &last_run_node,
        Value::Str("verbose".to_string()),
        Value::Bool(false),
    );
    store.set_leaf(
        &last_run_node,
        Value::Str("started_at".to_string()),
        Value::Str(started_at.clone()),
    );
    store.set_leaf(
        &last_run_node,
        Value::Str("completed_at".to_string()),
        Value::None,
    );
    if let Some(first_started_at) = first_started_at {
        store.set_leaf(
            &last_run_node,
            Value::from("first_started_at"),
            first_started_at,
        );
    }
    if let Some(label_text) = &run_label {
        // Absent entirely with no label, so an existing --out/state file
        // with no `name:`/`--label` is byte-for-byte unchanged (#752).
        store.set_leaf(
            &last_run_node,
            Value::Str("label".to_string()),
            Value::Str(label_text.clone()),
        );
    }

    // Step 13: runtime.effective_settings (redacted, limiter dropped --
    // there never was one in this Value to begin with, unlike Python's
    // own dict; `sources["out"]` is "cli" exactly when --out was given,
    // the one override this crate makes to `effective_settings`'s own
    // always-"default" entry), runtime.plugins.
    if req.out_path.is_some() {
        effective
            .sources
            .insert("out".to_string(), "cli".to_string());
    }
    // What the gate keeps for the run itself is no setting. And a document's
    // templates can read `runtime`, where the host's settings hold more than
    // redaction can know: a limited one from a library finds only the keys it
    // may set (`cli/runtime_shim.py`, `_hides_settings`).
    let hides_settings = in_library_cache && !cfg.trust_orchestration_runtime;
    let is_recorded = |key: &Value| match key.as_str() {
        Some(electricity_config::APPROVED_FILES_KEY)
        | Some(electricity_config::default_models::UNCHOSEN_MODEL_KEY)
        | Some(electricity_compiler::library::LIBRARY_ROOT_KEY) => false,
        Some("complexity" | "limits" | "state") => true,
        _ => !hides_settings,
    };
    let recorded_runtime = runtime_config_value.as_dict().map(|runtime| {
        let kept = runtime.iter().filter(|(key, _)| is_recorded(key));
        Value::Dict(
            kept.map(|(key, value)| (key.clone(), value.clone()))
                .collect(),
        )
    });
    let recorded_runtime = recorded_runtime.unwrap_or_else(|| runtime_config_value.clone());
    let redacted_runtime = electricity_redaction::redact(recorded_runtime);
    let mut effective_settings_dict = Dict::new();
    effective_settings_dict.insert(
        Value::Str("model".to_string()),
        effective
            .model
            .clone()
            .map(Value::Str)
            .unwrap_or(Value::None),
    );
    effective_settings_dict.insert(
        Value::Str("adapter".to_string()),
        effective
            .adapter
            .clone()
            .map(Value::Str)
            .unwrap_or(Value::None),
    );
    effective_settings_dict.insert(
        Value::Str("out".to_string()),
        req.out_path
            .clone()
            .or_else(|| effective.out.clone())
            .map(|p| match hides_settings {
                true => Value::from(electricity_redaction::REDACTED),
                false => Value::Str(out::python_path_str(&p)),
            })
            .unwrap_or(Value::None),
    );
    effective_settings_dict.insert(
        Value::Str("plugins".to_string()),
        Value::List(effective.plugins.clone()),
    );
    effective_settings_dict.insert(Value::Str("runtime".to_string()), redacted_runtime);
    effective_settings_dict.insert(
        Value::Str("sources".to_string()),
        Value::Dict(
            effective
                .sources
                .iter()
                .map(|(k, v)| (Value::Str(k.clone()), Value::Str(v.clone())))
                .collect(),
        ),
    );
    // A loaded `--profile`'s own record (DESIGN §6.11), added after
    // `sources` (`cli/runtime_shim.py:714-718`) -- never present at all
    // for a run with no profile, matching Python's own conditional
    // `if profile is not None` key insertion exactly (never a `null`
    // placeholder entry).
    if let Some(profile) = &profile {
        let mut profile_dict = Dict::new();
        profile_dict.insert(
            Value::Str("name".to_string()),
            Value::Str(profile.name.clone()),
        );
        let mut content = electricity_redaction::redact(profile.raw.clone());
        if let (true, Value::Dict(content)) = (hides_settings, &mut content) {
            // Where the user saves runs, with what a database is opened with.
            for key in electricity_config::HOST_KEYS {
                if let Some(value) = content.get_mut(&Value::from(key)) {
                    *value = Value::from(electricity_redaction::REDACTED);
                }
            }
        }
        profile_dict.insert(Value::Str("content".to_string()), content);
        effective_settings_dict
            .insert(Value::Str("profile".to_string()), Value::Dict(profile_dict));
    }
    store.set_leaf(
        &runtime_node,
        Value::Str("effective_settings".to_string()),
        Value::Dict(effective_settings_dict),
    );
    store.set_leaf(
        &runtime_node,
        Value::Str("plugins".to_string()),
        plugins_meta_value(&effective.plugins),
    );

    // Step 14: structural checks, compile, groups, cycles -- `post_
    // state_checks`'s own composition (errors formatted exactly as
    // `check_for_run` already does), run only now that steps 11-13
    // have fully written `_run_id`/`_timestamp`/`runtime.last_run`/
    // `effective_settings`/`plugins` -- a failure here only overwrites
    // `last_run.completed_at`/`totals` (`fail!`'s own job), keeping
    // every field already written intact, matching `run()`'s own
    // `setdefault`-only except-block behaviour for a failure this late.
    let mut program =
        match electricity_compiler::post_state_checks(&loaded, effective.runtime.as_ref()) {
            Ok(program) => program,
            Err(err) => fail!(err.to_string()),
        };
    // `core/compiler.py::_compile_allow_tools`'s own unknown-provider
    // check (#772) -- `electricity-compiler` cannot make it itself (that
    // crate cannot depend on `electricity-tools`, a circular
    // dependency), so it runs once here, on the already-compiled
    // program, in the one crate that depends on both.
    let unknown_allow_tools =
        electricity_vm::generated_doc::unknown_allow_tools_errors(&program.root, host.names());
    if !unknown_allow_tools.is_empty() {
        fail!(unknown_allow_tools.join("; "));
    }

    // The per-effect profile overlay (issue #518): applied directly
    // onto the compiled IR, right after
    // `post_state_checks` and before the refusal walker below -- so
    // that walker, `has_prompt_effects` and `default_adapter_called_
    // directly` (further down) all see the overlaid program, never
    // the raw one. A no-op when the loaded profile has no `effects:`
    // entries at all (including no `--profile` at all).
    if let Some(profile) = &profile {
        if !profile.effects.is_empty() {
            if let Err(err) = electricity_compiler::overrides::apply_effect_overrides(
                &mut program,
                &profile.effects,
                Some(&profile.name),
            ) {
                fail!(err);
            }
        }
    }

    let of_profile = profile.as_ref().map(|profile| &profile.effects);
    let params = electricity_compiler::tool_param_check::tool_params_of_run(
        &loaded.document,
        of_profile,
        loaded.entry(),
        loaded.came_in.as_deref(),
        effective.runtime.as_ref(),
    );
    // This span's own file-read cache has done its job (#405) -- dropped
    // explicitly, here, rather than left to this `async fn`'s own eventual
    // (possibly much later, possibly cross-thread) completion.
    drop(_file_cache);
    if !params.refusals.is_empty() {
        fail!(electricity_compiler::RunCheckError::Structural(params.refusals).to_string());
    }
    // The tool ignores it, so the run goes on with something else than what was
    // meant: worth to be known before it is done (#1267).
    for warning in params.misspelled {
        say_at_once(&warning);
        warnings.push(warning);
    }

    // Resolved before the refusal walker below needs it (whether
    // this run's own effective config enables complexity decomposition
    // isn't a property of
    // *program* itself, so the walker takes it as an argument rather
    // than re-deriving it -- narrowed to decomposition alone by issue
    // #516 §4(b), once K2 wired scoring/routing into `prompt`) -- the
    // same value `run_ctx.complexity` below reuses, resolved only
    // once.
    let complexity = electricity_config::resolve_complexity_settings(effective.runtime.as_ref())
        .unwrap_or_default();

    // This build's own capability set -- resolved once, here, so
    // `run_ctx.supported` below carries the exact same value the
    // refusal walker just checked the top-level document against,
    // rather than a second, possibly-drifting call to `Supported::
    // current` at the `RunContext` construction site.
    let supported = electricity_bytecode::Supported::current(extra_supported_providers());

    // The refusal walker (issue #408), wired in
    // after every check error above and before any file is written --
    // no state is written for a refusal at all (this function's own
    // doc comment).
    if let Some(refusal) = first_unsupported(&program, complexity.decomposition.enabled, &supported)
    {
        return RunResult {
            ok: false,
            out_path: None,
            state: None,
            error: Some(format_refusal(&refusal)),
            warnings,
            signal: None,
            limit: None,
            resume_refused: false,
            began: false,
        };
    }

    // Issue #448, item U4(a): the same walker,
    // now also run against every literal `use` path child statically
    // reachable from the document -- a path-`use` child is itself
    // compiled and checked at run time, so this is a static
    // *prediction* of that check, not a replacement for it; inert
    // under M0 (`use` is refused first, above, before this is ever
    // reached). No state is written for this refusal either, same as
    // the top-level one just above.
    if let Some(refusal) = electricity_compiler::use_children::first_refused_child(
        &loaded.document,
        Some(loaded.entry()),
        loaded.came_in.as_deref(),
        effective.runtime.as_ref(),
        complexity.decomposition.enabled,
        &supported,
    ) {
        return RunResult {
            ok: false,
            out_path: None,
            state: None,
            error: Some(refusal),
            warnings,
            signal: None,
            limit: None,
            resume_refused: false,
            began: false,
        };
    }

    // Step 12: `needs_real_adapter`/`resolved_adapter` -- a *lenient*
    // name only (`effective.adapter or ""`, Python's own `:842-856`):
    // the strict check (`_require_resolved_settings`) is deferred past
    // preflight below, matching Python's own order, so an unknown
    // document-level `adapter:` fails with preflight's text, not an
    // early "no adapter resolved" error it would never actually hit
    // either (the name *is* present, just unbuildable -- issue #235).
    let needs_real_adapter = has_prompt_effects(&program.root);
    let resolved_adapter_name: String = if needs_real_adapter {
        effective.adapter.clone().unwrap_or_default()
    } else {
        "_noop".to_string()
    };

    // Issue #495: refuse the whole run, no state,
    // for any adapter name preflight would check (the document's own
    // top-level `adapter:`/prompt `provider:`) that Circuitry itself
    // supports but this build cannot build at all -- never an ordinary
    // preflight failure. The config's own `default_adapter` is never
    // walked here (preflight never checks it either); that case is
    // [`preflight::PlaceholderAdapter`]'s own job, below.
    if let Some(name) =
        preflight::unbuildable_known_adapter(&loaded.document, &adapters, &runtime_config_value)
    {
        return RunResult {
            ok: false,
            out_path: None,
            state: None,
            error: Some(format_permanent_adapter_refusal(&name)),
            warnings,
            signal: None,
            limit: None,
            resume_refused: false,
            began: false,
        };
    }

    // The same refusal as
    // just above, but for a *tool* plugin Circuitry knows
    // (`electricity_tools::plugin_names::PLUGIN_NAMES`) but this build
    // has no builder for -- read off the raw document, so a profile
    // that disables the tool still refuses it, matching the same
    // document-level `UnsupportedToolProvider` refusal an *enabled*
    // instance of the same tool would already get from the walker
    // below. Without this, a disabled tool naming such a plugin would
    // reach preflight's own "Unknown plugin" failure instead, once the
    // refusal walker started skipping disabled subtrees for issue #518.
    if let Some(name) = preflight::unbuildable_known_tool_plugin(&loaded.document) {
        return RunResult {
            ok: false,
            out_path: None,
            state: None,
            error: Some(format_config_refusal(&format!("tool provider '{name}'"))),
            warnings,
            signal: None,
            limit: None,
            resume_refused: false,
            began: false,
        };
    }

    // Issue #518, Scope §2: the same refusal
    // as just above, but for a profile `provider:` override landing on
    // an *enabled* prompt -- read off the already-overlaid *program*,
    // never the raw document, since the override itself only exists
    // once the overlay above has applied it. Only a prompt is checked
    // here: a tool's own swapped `provider:` is already caught by the
    // refusal walker's `UnsupportedToolProvider` check, which walks
    // the overlaid IR too
    // (`first_unsupported` above). Without this check,
    // `generate_with_fallbacks` would instead refuse the run partway
    // through, after any earlier effect had already run.
    if let Some(name) =
        profile_provider_unbuildable(&program.root, &adapters, &runtime_config_value)
    {
        return RunResult {
            ok: false,
            out_path: None,
            state: None,
            error: Some(format_permanent_adapter_refusal(&name)),
            warnings,
            signal: None,
            limit: None,
            resume_refused: false,
            began: false,
        };
    }

    // `--from`, `--set` and `--until` (#1106): before anything is asked or run.
    let resume = match (req.resume, &req.goes_on_with) {
        (true, Some(paused)) => {
            electricity_vm::Resume::AfterRestart(paused_run::try_since(paused).into())
        }
        (true, None) => electricity_vm::Resume::Saved,
        (false, _) => electricity_vm::Resume::No,
    };
    let begin = from_step::prepare(
        &req.steps,
        &set_values,
        resume,
        &store,
        &program,
        &runtime_config_value,
        document_folder(&program),
        &earlier_run,
        &now_iso(),
    );
    let begin = match begin {
        Ok(begin) => begin,
        Err(sentence) => fail!(sentence),
    };
    warnings.extend(begin.notes.iter().cloned());
    if let Some((from, reused)) = &begin.begun {
        store.set_leaf(&last_run_node, Value::from("from"), from.clone());
        store.set_leaf(&last_run_node, Value::from("reused"), reused.clone());
    }

    // Step 13: preflight -- always runs (electricity's own CLI shape
    // has no `--skip-preflight`/`--dry-run`).
    // `config.runtime`, never the merged `effective.runtime` (a
    // document-level `runtime.adapters.scripted.replies_file` is
    // invisible to preflight but used by the run) -- plus the adapter
    // aliases the run's own merge defines, and its libraries.
    let preflight_runtime =
        preflight::preflight_runtime(cfg.runtime.as_ref(), effective.runtime.as_ref(), &adapters);
    let still_runs = begin.still_runs(&loaded.document);
    // No `use` of a step that this run doesn't take is looked up.
    let overrides = profile.as_ref().map(|profile| &profile.effects);
    let taken = electricity_compiler::overrides::without_disabled(
        still_runs.as_ref().unwrap_or(&loaded.document),
        overrides,
    );
    let (mut preflight_results, absorbed_refs) = match preflight::library_refs(
        &taken,
        loaded.entry(),
        loaded.came_in.as_deref(),
        preflight_runtime.as_ref(),
    ) {
        Ok(results) => results,
        Err(err) => fail!(err),
    };
    preflight_results.extend(
        preflight::run_preflight(
            &loaded.document,
            preflight_runtime.as_ref(),
            &adapters,
            &registry,
            token,
        )
        .await,
    );
    if token.is_set() {
        fail!(electricity_vm::VmError::Cancelled.to_string());
    }
    let known_adapters =
        preflight::known_adapter_names(&preflight_results, preflight_runtime.as_ref(), &adapters);
    let known_adapters: Vec<&str> = known_adapters.iter().map(String::as_str).collect();
    let known_tools =
        preflight::known_tool_names(&preflight_results, preflight_runtime.as_ref(), &registry);
    let known_tools: Vec<&str> = known_tools.iter().map(String::as_str).collect();
    // Of the environment: a run that goes on with this one needs those that are set now.
    let mut needed_variables: std::collections::BTreeSet<String> =
        preflight::variables_of_adapters(
            &loaded.document,
            &preflight_results,
            preflight_runtime.as_ref(),
            &adapters,
            &resolved_adapter_name,
        )
        .into_iter()
        .collect();
    let (hard_results, not_ready) = electricity_config::preflight::classify_preflight_results(
        &loaded.document,
        preflight_results,
        &known_adapters,
        Some(resolved_adapter_name.as_str()),
    );
    let (hard_results, missing_tools) = electricity_config::preflight::classify_missing_tools(
        &loaded.document,
        still_runs.as_ref(),
        hard_results,
        &known_tools,
    );
    let soft_results: Vec<_> = [absorbed_refs, not_ready, missing_tools].concat();
    let preflight_errors = electricity_config::preflight::format_preflight_errors(&hard_results);
    if !preflight_errors.is_empty() {
        let errors = preflight_errors.join("; ");
        // Some of them are whole sentences.
        let errors = errors.strip_suffix('.').unwrap_or(&errors);
        fail!(format!(
            "Preflight failed: {errors}. Re-run with --skip-preflight to bypass."
        ));
    }
    warnings.extend(electricity_config::preflight::format_preflight_warnings(
        &soft_results,
    ));
    warnings.extend(preflight::image_asset_warnings(
        &loaded.document,
        &resolved_adapter_name,
        effective.runtime.as_ref(),
        &adapters,
    ));

    let given = req.answers.clone().unwrap_or_default();
    let lines = (!req.no_ask).then(questions::stdin_lines).flatten();
    let answers = electricity_ask::Answers::new(&given, req.no_ask).or_from(lines);
    let saved = req.resume.then(|| store.snapshot(&store.root));
    if let (Some(saved), Some(run)) = (&saved, &req.goes_on_with) {
        let root = program.root.name.as_deref().unwrap_or("prime");
        answers.go_on_from(saved, root, paused_run::try_since(run));
    }
    let asked = questions::Asked {
        loaded: &loaded,
        root_name: program.root.name.as_deref().unwrap_or("prime"),
        runtime: effective.runtime.as_ref(),
        overrides,
        still_runs: &taken,
        saved: saved.as_ref(),
        try_since: req
            .goes_on_with
            .as_ref()
            .map(|paused| paused_run::try_since(paused).to_string()),
    };
    let (may_ask, keeps_state) = match asked.check(&answers) {
        Ok(checked) => {
            warnings.extend(checked.warning);
            needed_variables.extend(checked.variables);
            let keeps_state = req.goes_on_with.is_some() || checked.may_ask || checked.has_unseen;
            (checked.may_ask, keeps_state)
        }
        Err(problem) => fail!(problem),
    };

    // Step 14: the adapter build. `cli/runtime_shim.py::run`'s own
    // `_require_resolved_settings`, deferred to this same relative
    // position (right before the adapter is actually built) -- Python
    // checks `effective.adapter` first, so a document missing both
    // reports only the adapter error. `fail!` (not a bare `state: None`
    // `RunResult`, unlike every refusal above, which are electricity-
    // only preview concepts with no Python equivalent): this failure
    // has a direct one, and `cof run` writes `--out` with whatever
    // state existed when it raised.
    let (default_adapter, adapter_timeout): (
        Rc<dyn electricity_vm::adapter::Adapter>,
        Option<electricity_config::SetTimeout>,
    ) = if needs_real_adapter {
        let Some(adapter_name) = effective.adapter.as_deref().filter(|s| !s.is_empty()) else {
            fail!(format!(
                "No adapter resolved for orchestration {}. Set 'adapter' in the orchestration \
                     or 'default_adapter' in config.json. (adapter source: {})",
                out::python_path_str(&req.orchestration_path),
                effective
                    .sources
                    .get("adapter")
                    .map(String::as_str)
                    .unwrap_or("None")
            ));
        };
        if effective
            .model
            .as_deref()
            .filter(|s| !s.is_empty())
            .is_none()
            && effective.unchosen_model.is_none()
        {
            fail!(format!(
                "No model resolved for orchestration {}. Set 'model' in the orchestration or \
                     'default_model' in config.json. (model source: {})",
                out::python_path_str(&req.orchestration_path),
                effective
                    .sources
                    .get("model")
                    .map(String::as_str)
                    .unwrap_or("None")
            ));
        }
        if let Err(denial) =
            electricity_config::require_adapter(adapter_name, cfg.enabled_adapters.as_deref())
        {
            fail!(denial);
        }
        let adapter: Rc<dyn electricity_vm::adapter::Adapter> = match adapters
            .build(adapter_name, &runtime_config_value)
        {
            Ok(built) => Rc::from(built),
            Err(err) => {
                let normalized = electricity_value::pycompat::py_strip(adapter_name).to_lowercase();
                // Resolved through its alias target first (#656): a
                // used alias of `litellm` as the run's default
                // adapter gets this refusal naming `litellm`, not the
                // alias.
                let normalized =
                    electricity_vm::adapter::alias_target(&normalized, &runtime_config_value)
                        .unwrap_or(normalized);
                let known_but_unbuildable = electricity_vm::adapter_names::ADAPTER_NAMES
                    .contains(&normalized.as_str())
                    && !adapters.supported_names().contains(&normalized);
                if known_but_unbuildable && default_adapter_called_directly(&program.root) {
                    // Issue #498: the root document itself, outside
                    // any `use` child, has an effect that would
                    // call this adapter directly (a `prompt`, a
                    // model-mode `if`/`while`, or a model-mode
                    // `expect:`) -- refuse the whole run up
                    // front, statelessly, the same preview text
                    // as the document-referenced-name refusal
                    // above, rather than install a placeholder
                    // that would just defer the identical failure
                    // to the first `generate` call.
                    return RunResult {
                        ok: false,
                        out_path: None,
                        state: None,
                        error: Some(format_permanent_adapter_refusal(&normalized)),
                        warnings,
                        signal: None,
                        limit: None,
                        resume_refused: false,
                        began: false,
                    };
                } else if known_but_unbuildable {
                    // Reachable only when a `use` effect alone
                    // makes `needs_real_adapter` true -- `generate`
                    // is never actually called on this placeholder
                    // in that case (checked just above).
                    Rc::new(preflight::PlaceholderAdapter::new(normalized))
                } else {
                    fail!(err.message);
                }
            }
        };
        let timeout = electricity_config::configured_timeout_seconds(
            adapter_name,
            effective.runtime.as_ref(),
        );
        (adapter, timeout)
    } else {
        (Rc::new(electricity_vm::adapter::NoopAdapter), None)
    };
    let model_locked = effective.model_locked;

    // Step 16: the live-state mirror (first write synchronous and
    // fatal), then EventLog + run_start.
    let grafts = Rc::new(live_state::Grafts::default());
    let live_mirror = match &req.live_state_path {
        Some(path) => {
            let mut mirror = live_state::LiveStateMirror::new(path.clone());
            mirror.grafts = Rc::clone(&grafts);
            if let Err(err) = mirror.write_initial(&store.saved(&store.root)) {
                fail!(format!(
                    "Could not write --live-state {}: {err}",
                    path.display()
                ));
            }
            Some(mirror)
        }
        None => None,
    };
    let kept_warnings: Rc<std::cell::RefCell<Vec<String>>> = Rc::default();
    let kept_state = (!req.no_ask && keeps_state && questions::within().is_none()).then(|| {
        let (root, grafts) = (Rc::clone(&store.root), Rc::clone(&grafts));
        let (reader, warnings) = (Store::new(), Rc::clone(&kept_warnings));
        let state = move || grafts.apply(&reader, reader.saved(&root));
        let as_text = |state: &Value| out::render_state(state, false).ok();
        Rc::new(KeptState::new(state, as_text, move |why| {
            warnings.borrow_mut().push(why);
        }))
    });
    let questions_folder = (!req.no_ask).then(|| {
        let label = run_label.as_deref();
        let hash = peeked_value(&store, &last_run_node, &Value::from("document_hash"));
        let about = questions::about_the_run(
            req,
            &program,
            label,
            &started_at,
            hash,
            &needed_variables,
            &granted,
        );
        QuestionsOfRun::new(run_id.as_str(), about).with_state(kept_state.clone())
    });
    let questions_folder = match (questions_folder, &req.goes_on_with) {
        (Some(mut folder), Some(paused)) => {
            // As late as this: what fails before leaves the paused run as it was.
            if let Err(err) = folder.take_over(paused) {
                fail!(err.to_string());
            }
            let earlier = paused.data.get(&Value::from("run_id"));
            store.set_leaf(
                &last_run_node,
                Value::from("continues"),
                earlier.cloned().unwrap_or(Value::None),
            );
            Some(folder)
        }
        (folder, _) => folder,
    };
    let event_log = req.events_path.as_ref().map(|path| {
        let log = events::EventLog::open(path);
        log.run_start(
            &run_id,
            req.orchestration_path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or(""),
            req.config_path
                .as_ref()
                .and_then(|path| path.file_name())
                .and_then(|n| n.to_str()),
            run_label.as_deref(),
        );
        if let Some((from, reused)) = &begin.begun {
            log.reused(from, reused);
        }
        log
    });

    let totals = Totals::new();
    let limit_watch = (!effective.limits.is_empty()).then(|| {
        Arc::new(run_limits::LimitWatch::new(
            effective.limits.clone(),
            run_t0,
            Arc::clone(&totals.paused),
        ))
    });
    let limited_token = limit_watch
        .as_ref()
        .map(|watch| token.with_limit(watch.clone()));
    let token = limited_token.as_ref().unwrap_or(token);
    let limits_cost = effective.limits.get(LimitKind::CostUsd).is_some();
    let observer = Observer {
        totals: &totals,
        limits: limit_watch.as_deref().map(|watch| (watch, token)),
        looks_for_unknown_cost: Cell::new(limits_cost),
        events: event_log.as_ref(),
        live_state: live_mirror.as_ref(),
        kept_state: kept_state.as_deref(),
        grafts: (live_mirror.is_some() || kept_state.is_some()).then_some(&grafts),
        next_instance: std::cell::Cell::new(0),
        pending_totals_meta: std::cell::RefCell::new(None),
        warnings: std::cell::RefCell::new(Vec::new()),
        may_ask: !req.no_ask,
    };
    let people = questions_folder.map(|folder| {
        let document = req.orchestration_path.file_name().unwrap_or_default();
        let document = document.to_string_lossy().into_owned();
        People::new(
            folder,
            document,
            Arc::clone(&totals.paused),
            RunTerminal::of_run(),
            token.clone(),
        )
        .warning_in(Rc::clone(&kept_warnings))
    });
    let answers = answers.or_of(people);

    let model = effective.model.clone().unwrap_or_default();
    let orchestration_dir = document_folder(&program);
    let run_ctx = RunContext {
        registry: &registry,
        limiter: &limiter,
        model: &model,
        // Step 15: `resolved_adapter_name` -- `_noop` unless
        // `has_prompt_effects` found a real need for one, matching
        // `cof run`'s own `prime.meta.adapter` for a `use`/`prompt`/
        // model-condition document even though M0-H still refuses
        // every one of those before building a real adapter *object*
        // (`default_adapter` below stays the no-op one regardless).
        adapter: &resolved_adapter_name,
        runtime_config: &runtime_config_value,
        dry_run: false,
        armed: req.armed,
        adapters: &adapters,
        default_adapter,
        model_locked,
        adapter_timeout,
        complexity: &complexity,
        decomposition_depth: 0,
        orchestration_dir,
        declared_prompts: &program.prompts,
        effect_names: &program.effect_names,
        supported,
    };

    // Step 17/18: execute the root, then the success or failure tail.
    // With `--live-state`, `tokio::select!`s this future against a
    // plain poll tick rather than just `.await`ing it directly, so its
    // own pending-change flush (see `live_state.rs`'s own
    // doc comment) gets a chance to run between `execute_root`'s own
    // polls -- never while it's still holding control, so never while
    // any node's own store borrow from that exact poll could still be
    // live. The tick itself is far shorter than `LIVE_STATE_INTERVAL`
    // (`flush_if_due` is the one place that actually enforces that
    // interval; this is only how often this loop gets to ask). Without
    // `--live-state` there is nothing for that tick to ever do, so this
    // just `.await`s *exec_fut* directly instead (PR #441) --
    // `tokio::time::sleep` needs a timer driver
    // (`Builder::enable_time`/`enable_all`), which a caller embedding
    // this crate's own public `run_orchestration` on a runtime built
    // without one (this crate's own tests included, when they build a
    // bare `rt` runtime rather than `electricity-cli`'s `enable_all`
    // one) would otherwise panic on, for a feature it never asked for.
    let ctx_snapshot = store.snapshot(&store.root);
    let running = electricity_vm::execute_root_until(
        &program,
        &store,
        &ctx_snapshot,
        &run_ctx,
        &observer,
        token,
        begin.resume,
        begin.stop_after.clone(),
        Some(Rc::new(answers)),
    );
    let mut running = std::pin::pin!(electricity_tools::programs_of_run::of_a_run(
        run_id.as_str(),
        may_ask,
        running
    ));
    // While all of it waits, nothing is writing to the state.
    let mut exec_fut = std::pin::pin!(std::future::poll_fn(|cx| {
        let polled = running.as_mut().poll(cx);
        if let (true, Some(kept)) = (polled.is_pending(), &kept_state) {
            kept.write_what_is_new();
        }
        polled
    }));
    let exec_result = match &live_mirror {
        Some(mirror) => {
            const LIVE_STATE_POLL_TICK: std::time::Duration = std::time::Duration::from_millis(50);
            loop {
                tokio::select! {
                    result = &mut exec_fut => break result,
                    () = tokio::time::sleep(LIVE_STATE_POLL_TICK) => {
                        mirror.flush_if_due(&store, || store.saved(&store.root));
                    }
                }
            }
        }
        None => exec_fut.await,
    };

    warnings.extend(observer.warnings.take());
    warnings.extend(kept_warnings.take());

    let wall_time_s = run_t0.elapsed().as_secs_f64();
    let exec_result = match exec_result {
        // The run's last look for a signal: one that got it is no success.
        Ok(()) | Err(electricity_vm::VmError::Stopped) if token.is_signalled() => {
            Err(electricity_vm::VmError::Cancelled)
        }
        Err(electricity_vm::VmError::Stopped) => Ok(()),
        result => result,
    };
    if let (Ok(()), Some(stop)) = (&exec_result, &begin.stop_after) {
        if stop.reached() {
            store.set_leaf(
                &last_run_node,
                Value::from("stopped_after"),
                Value::from(stop.path()),
            );
        } else {
            warnings.push(format!(
                "--until {}: the run never got to this step, so it ran to its end.",
                stop.path()
            ));
        }
    }
    let mut limit = None;
    let (ok, error, signal) = match exec_result {
        Ok(()) => {
            let last_run_node = store
                .ensure_dict(&runtime_node, Value::Str("last_run".to_string()))
                .expect("Store::ensure_dict never fails");
            store.set_leaf(
                &last_run_node,
                Value::Str("completed_at".to_string()),
                Value::Str(now_iso()),
            );
            store.set_leaf(
                &last_run_node,
                Value::Str("totals".to_string()),
                totals.value(wall_time_s),
            );
            (true, None, None)
        }
        // Only `VmError::Cancelled` -- the VM's own cancellation signal,
        // not merely "the token happens to be set" -- ever becomes the
        // interrupt text or a non-`None` `RunResult.signal` (PR #441):
        // that variant's own doc comment names
        // this exact caller as the one place its token/signum gets
        // turned into `RunResult`'s own wording. Any other `VmError`
        // keeps its own real message, exit 1, even if a signal arrived
        // during this run (DESIGN §6.5's cancellation never masks an
        // unrelated failure).
        Err(err @ electricity_vm::VmError::Cancelled) => {
            finalize_last_run(&store, &totals, wall_time_s);
            finalize_plugins_meta(&store);
            let signal = signal_from_token(token);
            let message = signal
                .map(|s| s.interrupt_text().to_string())
                .or_else(|| token.limit_error())
                .unwrap_or_else(|| err.to_string());
            if signal.is_none() {
                limit = limit_watch.as_ref().and_then(|watch| watch.reached());
            }
            (false, Some(message), signal)
        }
        Err(err) => {
            finalize_last_run(&store, &totals, wall_time_s);
            finalize_plugins_meta(&store);
            (false, Some(err.to_string()), None)
        }
    };

    // Step 19: live-state final write, then run_end (with signal),
    // then close -- a failed write to either folds into one warning,
    // never changing the run's own result.
    let final_state = store.saved(&store.root);
    if is_resumed && signal.is_none() {
        let name = program.root.name.as_deref().unwrap_or("prime");
        let root = final_state
            .as_dict()
            .and_then(|state| state.get(&Value::from(name))?.as_dict());
        if let Some(root) = root {
            if ok && req.resume {
                let runs_always = electricity_vm::rewind::names_only_in_finally(&program.root);
                warnings.extend(kept_steps::nothing_to_do(root, &started_at, &runs_always));
            }
            let runtime = effective.runtime.as_ref();
            warnings.extend(kept_steps::changed_documents(
                root,
                name,
                &started_at,
                runtime,
                loaded.came_in.as_deref(),
            ));
        }
    }
    if let Some(mirror) = &live_mirror {
        if mirror.close(&final_state) {
            warnings.push(format!(
                "Could not keep --live-state {} in sync with the run; see the log for details.",
                req.live_state_path.as_ref().unwrap().display()
            ));
        }
    }
    if let Some(log) = &event_log {
        log.run_end(
            ok,
            error.as_deref(),
            signal.map(Signal::events_name),
            limit.map(LimitKind::key),
        );
        if log.close() {
            warnings.push(format!(
                "Could not keep --events {} in sync with the run; see the log for details.",
                req.events_path.as_ref().unwrap().display()
            ));
        }
    }

    RunResult {
        ok,
        out_path: resolved_out_path,
        state: Some(final_state),
        error,
        warnings,
        signal,
        limit,
        resume_refused: false,
        began: true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use electricity_bytecode::effects::{
        PromptContent, PromptOp, PromptType, RetryPolicy, ToolOp, UseOp, UseSource,
    };
    use electricity_bytecode::region::{Condition, ExpectCondition, LoopFlow, LoopSpec, Region};
    use electricity_bytecode::template::{Escape, TemplateText};
    use electricity_bytecode::{EffectPath, LeafKind, NodeKind, OnError};

    #[test]
    fn report_line_is_plain_for_info() {
        let line = format_report_line(electricity_bytecode::ReportLevel::Info, "hi", true);
        assert_eq!(line, "▸ hi");
    }

    #[test]
    fn report_line_is_yellow_for_warning_when_colors_enabled() {
        let line = format_report_line(electricity_bytecode::ReportLevel::Warning, "hi", true);
        assert_eq!(line, "\x1b[33m▸ hi\x1b[0m");
    }

    #[test]
    fn observe_meta_counts_what_an_unfinished_effect_spent() {
        // An `if` that `--until` ended the run at has asked its question
        // and has no `completed_at` (#1106).
        let totals = Totals::new();
        let mut meta = electricity_value::Dict::new();
        meta.insert(Value::Str("tokens_sent".to_string()), Value::from(4i64));
        meta.insert(Value::Str("tokens_received".to_string()), Value::from(6i64));
        meta.insert(Value::Str("cost_usd".to_string()), Value::from(0.01));
        totals.observe_meta(&Value::Dict(meta));
        assert_eq!(totals.tokens_sent.get(), 4);
        assert_eq!(totals.tokens_received.get(), 6);
        assert_eq!(totals.cost_usd.get(), Some(0.01));
    }

    #[test]
    fn report_line_is_plain_for_warning_when_colors_disabled() {
        let line = format_report_line(electricity_bytecode::ReportLevel::Warning, "hi", false);
        assert_eq!(line, "▸ hi");
    }

    #[test]
    fn a_report_line_only_shows() {
        let message =
            "R\u{1b}]52;c;aGk=\u{1b}\\\u{7}\u{1b}[2J\r\u{9b}31m\tx\u{202a}\u{202e}\u{2066}\u{2069}";
        let line = format_report_line(electricity_bytecode::ReportLevel::Info, message, true);
        assert_eq!(line, "▸ R]52;c;aGk=\\[2J31m\tx");
    }

    #[test]
    fn report_line_colors_enabled_by_default() {
        assert!(report_line_colors_enabled(None, None));
        assert!(report_line_colors_enabled(
            None,
            Some(std::ffi::OsStr::new("xterm-256color"))
        ));
    }

    #[test]
    fn report_line_colors_disabled_by_non_empty_no_color() {
        assert!(!report_line_colors_enabled(
            Some(std::ffi::OsStr::new("1")),
            None
        ));
    }

    #[test]
    fn report_line_colors_not_disabled_by_an_empty_no_color() {
        // Matches Rich: an empty `NO_COLOR=` (set but empty) does not
        // disable color -- only a non-empty value does.
        assert!(report_line_colors_enabled(
            Some(std::ffi::OsStr::new("")),
            None
        ));
    }

    #[test]
    fn report_line_colors_disabled_by_term_dumb() {
        assert!(!report_line_colors_enabled(
            None,
            Some(std::ffi::OsStr::new("dumb"))
        ));
    }

    fn leaf(kind: LeafKind) -> electricity_bytecode::Op {
        electricity_bytecode::Op {
            path: EffectPath::root().push_name("n"),
            name: Some("n".to_string()),
            kind: NodeKind::Leaf(Box::new(kind)),
            on_error: OnError::Fail,
            labels: None,
            enabled: true,
            resume_mode: electricity_bytecode::ResumeMode::Continue,
            label: None,
        }
    }

    fn block(ops: Vec<electricity_bytecode::Op>) -> electricity_bytecode::Op {
        electricity_bytecode::Op {
            path: EffectPath::root(),
            name: Some("prime".to_string()),
            kind: NodeKind::Control(Region::Block {
                ops,
                overlay: false,
            }),
            on_error: OnError::Fail,
            labels: None,
            enabled: true,
            resume_mode: electricity_bytecode::ResumeMode::Continue,
            label: None,
        }
    }

    fn tool_op() -> ToolOp {
        ToolOp {
            provider: "json".to_string(),
            params: electricity_bytecode::ParamNode::Map(indexmap::IndexMap::new()),
            params_json: None,
            prompt: None,
            model: None,
            timeout_ms: None,
            retries: RetryPolicy::default(),
            expect: None,
            description: None,
            group: None,
            secret_headers: indexmap::IndexMap::new(),
            prompt_file: None,
            limited: false,
            confine_to: None,
        }
    }

    fn prompt_op() -> PromptOp {
        PromptOp {
            content: PromptContent::Template(TemplateText::new(
                "hi".to_string(),
                false,
                Escape::None,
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

    fn use_op() -> UseOp {
        UseOp {
            resume_mode: electricity_bytecode::ResumeMode::Continue,
            parent_trusted: false,
            source: UseSource::Path("child.yml".to_string()),
            inputs: None,
            outputs: None,
            validate: true,
            retries: RetryPolicy::default(),
            expect: None,
            description: None,
            allow_tools: std::collections::BTreeSet::new(),
            force_generated: false,
            generating_effect_path_override: None,
            model: None,
            provider: None,
        }
    }

    #[test]
    fn a_prompt_effect_calls_the_default_adapter_directly() {
        let op = block(vec![leaf(LeafKind::Prompt(prompt_op()))]);
        assert!(default_adapter_called_directly(&op));
    }

    #[test]
    fn a_plain_use_effect_never_calls_the_default_adapter_on_its_own() {
        let op = block(vec![leaf(LeafKind::Use(use_op()))]);
        assert!(!default_adapter_called_directly(&op));
    }

    #[test]
    fn a_use_effects_own_model_mode_expect_calls_the_default_adapter() {
        let op = block(vec![leaf(LeafKind::Use(UseOp {
            resume_mode: electricity_bytecode::ResumeMode::Continue,
            parent_trusted: false,
            expect: Some(ExpectCondition::Model {
                template: TemplateText::new("ok?".to_string(), false, Escape::None),
            }),
            ..use_op()
        }))]);
        assert!(default_adapter_called_directly(&op));
    }

    #[test]
    fn a_tools_own_model_mode_expect_calls_the_default_adapter() {
        let op = block(vec![leaf(LeafKind::Tool(ToolOp {
            expect: Some(ExpectCondition::Model {
                template: TemplateText::new("ok?".to_string(), false, Escape::None),
            }),
            ..tool_op()
        }))]);
        assert!(default_adapter_called_directly(&op));
    }

    #[test]
    fn a_tools_own_cel_expect_never_calls_the_default_adapter() {
        let op = block(vec![leaf(LeafKind::Tool(ToolOp {
            expect: Some(ExpectCondition::Cel {
                expr: "true".to_string(),
            }),
            ..tool_op()
        }))]);
        assert!(!default_adapter_called_directly(&op));
    }

    #[test]
    fn a_model_mode_if_calls_the_default_adapter() {
        let op = electricity_bytecode::Op {
            path: EffectPath::root(),
            name: Some("prime".to_string()),
            kind: NodeKind::Control(Region::If {
                cond: Condition::Model {
                    template: TemplateText::new("ok?".to_string(), false, Escape::None),
                },
                then_: Box::new(Region::Block {
                    ops: vec![],
                    overlay: false,
                }),
                else_: None,
                threshold: 0.5,
            }),
            on_error: OnError::Fail,
            labels: None,
            enabled: true,
            resume_mode: electricity_bytecode::ResumeMode::Continue,
            label: None,
        };
        assert!(default_adapter_called_directly(&op));
    }

    #[test]
    fn a_cel_mode_if_never_calls_the_default_adapter() {
        let op = electricity_bytecode::Op {
            path: EffectPath::root(),
            name: Some("prime".to_string()),
            kind: NodeKind::Control(Region::If {
                cond: Condition::Cel {
                    expr: "true".to_string(),
                    strict: false,
                },
                then_: Box::new(Region::Block {
                    ops: vec![leaf(LeafKind::Use(use_op()))],
                    overlay: false,
                }),
                else_: None,
                threshold: 0.5,
            }),
            on_error: OnError::Fail,
            labels: None,
            enabled: true,
            resume_mode: electricity_bytecode::ResumeMode::Continue,
            label: None,
        };
        assert!(!default_adapter_called_directly(&op));
    }

    #[test]
    fn a_decision_condition_needs_no_chat_adapter() {
        let decision = || {
            Condition::Decision(Box::new(electricity_bytecode::DecisionDef {
                model: "jev-latest".to_string(),
                question: TemplateText::new("ok?".to_string(), false, Escape::None),
                state: electricity_bytecode::ParamNode::Literal(Value::Bool(true)),
                criteria: None,
                threshold: 0.5,
            }))
        };
        let empty = || {
            Box::new(Region::Block {
                ops: vec![],
                overlay: false,
            })
        };
        for region in [
            Region::If {
                cond: decision(),
                then_: empty(),
                else_: None,
                threshold: 0.5,
            },
            Region::Loop {
                name: None,
                spec: LoopSpec::While(decision()),
                body: empty(),
                flow: LoopFlow::Chain,
                max_concurrency: None,
                max_iterations: None,
                min_iterations: 0,
                collect: None,
            },
        ] {
            let mut op = block(vec![]);
            op.kind = NodeKind::Control(region);
            assert!(!default_adapter_called_directly(&op));
            assert!(!has_prompt_effects(&op));
        }
    }

    #[test]
    fn a_model_mode_while_loop_calls_the_default_adapter() {
        let op = electricity_bytecode::Op {
            path: EffectPath::root(),
            name: Some("prime".to_string()),
            kind: NodeKind::Control(Region::Loop {
                name: None,
                spec: LoopSpec::While(Condition::Model {
                    template: TemplateText::new("ok?".to_string(), false, Escape::None),
                }),
                body: Box::new(Region::Block {
                    ops: vec![],
                    overlay: false,
                }),
                flow: LoopFlow::Chain,
                max_concurrency: None,
                max_iterations: None,
                min_iterations: 0,
                collect: None,
            }),
            on_error: OnError::Fail,
            labels: None,
            enabled: true,
            resume_mode: electricity_bytecode::ResumeMode::Continue,
            label: None,
        };
        assert!(default_adapter_called_directly(&op));
    }

    #[test]
    fn a_disabled_prompt_effect_never_calls_the_default_adapter() {
        let mut prompt_leaf = leaf(LeafKind::Prompt(prompt_op()));
        prompt_leaf.enabled = false;
        assert!(!default_adapter_called_directly(&prompt_leaf));
    }

    #[test]
    fn version_string_has_preview_notice() {
        let s = version_string();
        assert!(s.starts_with("electricity "));
        assert!(s.ends_with("(preview)"));
        assert!(s.contains(VERSION));
    }

    #[test]
    fn check_options_merges_config_runtime_and_inputs() {
        let dir = std::env::temp_dir().join(format!(
            "electricity-check-options-test-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let config = dir.join("config.json");
        std::fs::write(&config, r#"{"runtime": {"max_concurrency": 3}}"#).unwrap();

        let mut inputs = indexmap::IndexMap::new();
        inputs.insert("name".to_string(), "World".to_string());
        let options = check_options(&config, &inputs);

        assert!(options.skip_preflight);
        assert!(options.trust_document);
        assert_eq!(
            options.inputs.get("name").map(String::as_str),
            Some("World")
        );
        // PR #441: `config_runtime` is the fully
        // resolved runtime (`SANE_DEFAULTS` deep-merged with the file),
        // not just the file's own raw `runtime:` key -- `max_concurrency`
        // (this file's own) and `adapters` (only ever a `SANE_DEFAULTS`
        // key) are both present together.
        let runtime = options.config_runtime.as_ref().unwrap().as_dict().unwrap();
        assert_eq!(
            runtime.get(&electricity_value::Value::Str(
                "max_concurrency".to_string()
            )),
            Some(&electricity_value::Value::from(3i64))
        );
        assert!(
            runtime.contains_key(&electricity_value::Value::Str("adapters".to_string())),
            "expected SANE_DEFAULTS' own adapters key to still be merged in: {runtime:?}"
        );

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn check_options_tolerates_a_missing_config_file() {
        let options = check_options(
            Path::new("/does/not/exist/config.json"),
            &indexmap::IndexMap::new(),
        );
        assert_eq!(options.config_runtime, None);
    }

    #[test]
    fn parse_inputs_rejects_an_entry_with_no_equals_sign() {
        assert_eq!(
            parse_inputs(&["badtext".to_string()]),
            Err("Invalid -e format: 'badtext' (expected KEY=VALUE)".to_string())
        );
    }

    #[test]
    fn parse_inputs_keeps_a_repeated_key_at_its_first_position_with_the_last_value() {
        let inputs = parse_inputs(&[
            "name=Alice".to_string(),
            "age=30".to_string(),
            "name=Bob".to_string(),
        ])
        .unwrap();
        assert_eq!(inputs.keys().collect::<Vec<_>>(), vec!["name", "age"]);
        assert_eq!(inputs["name"], "Bob");
    }
}
