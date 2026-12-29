//! `check_report`/`check_for_run`, matching
//! `cli/runtime_shim.py`'s `validate(...)` and
//! `run(RunRequest(..., validate_only=True))` -- the ordering of
//! structural checks, concurrency-configuration errors, compilation,
//! and the compile-time half of #406, and the two surfaces' different
//! error shapes.
//!
//! The two surfaces check the concurrency configuration at different
//! points, matching Circuitry's own asymmetry exactly (confirmed
//! directly against `cli/runtime_shim.py`): `validate()` only parses
//! `runtime.max_concurrency`/`concurrency_groups` *after* a document
//! compiles, and reports a bare, unwrapped error list
//! ([`concurrency_config_errors`]'s own messages, unprefixed) --
//! `run()` instead builds a `RunConcurrencyLimiter` from the merged
//! runtime config *before* the document even loads its structural
//! checks, and on failure raises a single message of its own,
//! `"Invalid runtime concurrency configuration:\n  - ..."`, wrapped as
//! a [`CompileError`]-shaped passthrough (`RunCheckError::Compile`)
//! since that's exactly the shape `str(e)` from Circuitry's own broad
//! `except Exception` would produce for it -- not
//! [`RunCheckError::Structural`], which is reserved for the
//! `"Orchestration validation failed:"`-prefixed shape structural and
//! concurrency-*group* errors share.

use crate::finding::{Code, Finding, messages};
use crate::{
    CheckOptions, CheckReport, CompileError, DocumentOrigin, DocumentText, Entry, RunCheckError,
    child_check, compile_document, compose, cycles, digest, groups, library, lint, load,
    load_document, provider_names, structural, structural_errors,
};
use electricity_bytecode::{DocumentInfo, Program};
use electricity_value::{Dict, Value};
use indexmap::IndexMap;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// `runtime:` keys a document may set without the "Applied host
/// settings" notice naming them -- `cli/effective_settings.py`'s
/// `ORCHESTRATION_RUNTIME_KEYS`.
const DOCUMENT_RUNTIME_KEYS: [&str; 2] = ["complexity", "state"];

/// `cli/effective_settings.py`'s `_NOTICE_KEY_DEPTH`.
const NOTICE_KEY_DEPTH: usize = 2;

/// `cli/effective_settings.py`'s `_NOTICE_KEY_DEPTHS`: a secret is named
/// by its name alone, `runtime.secrets.<name>` (issue #601).
const SECRETS_NOTICE_KEY_DEPTH: usize = 1;

fn runtime_block(document: &Value) -> Option<&Value> {
    document.as_dict()?.get(&Value::Str("runtime".to_string()))
}

/// The document's `runtime:` block merged over *options*' config-file
/// runtime block, through [`electricity_config::merge_runtime`] (issue
/// #431: `cli/effective_settings.py::_merge_runtime`'s real
/// deep merge -- `plugins`/`adapters` one level deeper than the rest,
/// the shell `allowed_commands` ceiling re-intersected afterward --
/// replacing this function's own pre-#431 shallow, top-level-only
/// merge). For [`check_for_run`], which runs nothing, every document is
/// the user's own; a real run splits off what a document from the library
/// cache may not set (`electricity_config::effective_settings`). Corpus cases never carry a `config_runtime` (Circuitry's own
/// ground truth always calls `validate`/`run` with `config=None`), so
/// this reduces to the document's own `runtime:` block verbatim for
/// every golden case -- the config-file merge is exercised by the CLI
/// alone.
pub fn merged_runtime_block(options: &CheckOptions, document: &Value) -> Option<Value> {
    let document_runtime = runtime_block(document);
    electricity_config::merge_runtime(options.config_runtime.as_ref(), document_runtime)
}

/// `core/concurrency.py::parse_max_concurrency`'s own error, if any.
fn max_concurrency_error(value: Option<&Value>) -> Option<String> {
    match value {
        None | Some(Value::None) => None,
        Some(Value::Int(i)) if !i.is_negative() && !i.is_zero() => None,
        Some(other) => Some(format!(
            "runtime.max_concurrency must be a positive integer, got {}.",
            other.py_repr()
        )),
    }
}

/// `core/concurrency.py::parse_concurrency_groups`: the valid group
/// names (`frozenset(groups)`, used as `groups::unknown_group_errors`'s
/// `known_groups`) and the configuration errors.
fn parse_concurrency_groups(value: Option<&Value>) -> (BTreeSet<String>, Vec<String>) {
    let mut names = BTreeSet::new();
    let mut errors = Vec::new();
    let dict = match value {
        None | Some(Value::None) => return (names, errors),
        Some(Value::Dict(d)) => d,
        Some(other) => {
            errors.push(format!(
                "runtime.concurrency_groups must be a mapping of group name to a positive \
                 integer limit, got {}.",
                crate::structural::py_class_name(other)
            ));
            return (names, errors);
        }
    };
    for (name, limit) in dict {
        let name_str = match name {
            Value::Str(s) if !s.trim().is_empty() => s,
            _ => {
                errors.push(format!(
                    "runtime.concurrency_groups has a non-string or empty group name: {}.",
                    name.py_repr()
                ));
                continue;
            }
        };
        match limit {
            Value::Int(i) if !i.is_negative() && !i.is_zero() => {
                names.insert(name_str.clone());
            }
            other => errors.push(format!(
                "runtime.concurrency_groups.{name_str} must be a positive integer, got {}.",
                other.py_repr()
            )),
        }
    }
    (names, errors)
}

/// `runtime.max_concurrency`/`runtime.concurrency_groups` configuration
/// errors (`core/concurrency.py`'s `parse_max_concurrency`/
/// `parse_concurrency_groups`), checked against the merged config
/// before a document even compiles -- not an effect's `group:`
/// reference into it (that's `groups::unknown_group_errors`).
pub(crate) fn concurrency_config_errors(runtime_block: Option<&Value>) -> Vec<String> {
    let dict = runtime_block.and_then(Value::as_dict);
    let max_concurrency = dict.and_then(|d| d.get(&Value::Str("max_concurrency".to_string())));
    let concurrency_groups =
        dict.and_then(|d| d.get(&Value::Str("concurrency_groups".to_string())));
    let mut errors: Vec<String> = max_concurrency_error(max_concurrency).into_iter().collect();
    errors.extend(parse_concurrency_groups(concurrency_groups).1);
    errors
}

fn concurrency_group_names(runtime_block: Option<&Value>) -> BTreeSet<String> {
    let dict = runtime_block.and_then(Value::as_dict);
    let concurrency_groups =
        dict.and_then(|d| d.get(&Value::Str("concurrency_groups".to_string())));
    parse_concurrency_groups(concurrency_groups).0
}

/// `cli/effective_settings.py::_key_label`: `str(key)`, since every
/// key this notice ever names (a `runtime:`/nested-dict key, a
/// `plugins:` entry) is ordinary document data, never one of the
/// control-character edge cases `_key_label`'s own `isprintable()`
/// guard exists for.
fn key_label(key: &Value) -> String {
    match key {
        Value::Str(s) => s.clone(),
        other => other.py_str(),
    }
}

/// `cli/effective_settings.py::_key_paths`.
fn key_paths(prefix: &str, value: &Value, depth: usize) -> Vec<String> {
    if depth == 0 {
        return vec![prefix.to_string()];
    }
    match value.as_dict() {
        Some(dict) if !dict.is_empty() => dict
            .iter()
            .flat_map(|(key, sub)| {
                key_paths(&format!("{prefix}.{}", key_label(key)), sub, depth - 1)
            })
            .collect(),
        _ => vec![prefix.to_string()],
    }
}

/// `_strip_document_api_key_env` (#669): drops a document's
/// `adapters.<name>.api_key_env` so it is never applied and never
/// named in [`host_setting_warnings`]'s own "Applied host settings"
/// notice below -- only this function's own "ignored" warning names
/// it. Returns the runtime with every such key removed (so the
/// notice-building loop below never sees it) and the warnings, in
/// document order (the adapter dict's own iteration order, not
/// sorted by name).
fn strip_document_api_key_env_for_notice(
    orch_runtime: Option<&Dict>,
    document_name: &str,
) -> (Option<Dict>, Vec<String>) {
    let Some(runtime) = orch_runtime else {
        return (None, Vec::new());
    };
    let Some(adapters) = runtime
        .get(&Value::Str("adapters".to_string()))
        .and_then(Value::as_dict)
    else {
        return (Some(runtime.clone()), Vec::new());
    };
    let mut warnings = Vec::new();
    let mut filtered_adapters = Dict::new();
    for (name, entry) in adapters {
        let name_str = name.as_str().unwrap_or_default();
        if let Some(entry_dict) = entry.as_dict() {
            if entry_dict.contains_key(&Value::Str("api_key_env".to_string())) {
                warnings.push(format!(
                    "runtime.adapters.{name_str}.api_key_env from {document_name} ignored: \
                     only config chooses which environment variable an adapter's key comes \
                     from"
                ));
                let mut remainder = entry_dict.clone();
                remainder.shift_remove(&Value::Str("api_key_env".to_string()));
                if !remainder.is_empty() {
                    filtered_adapters.insert(name.clone(), Value::Dict(remainder));
                }
                continue;
            }
        }
        filtered_adapters.insert(name.clone(), entry.clone());
    }
    if warnings.is_empty() {
        return (Some(runtime.clone()), Vec::new());
    }
    let mut result = runtime.clone();
    if filtered_adapters.is_empty() {
        result.shift_remove(&Value::Str("adapters".to_string()));
    } else {
        result.insert(
            Value::Str("adapters".to_string()),
            Value::Dict(filtered_adapters),
        );
    }
    (Some(result), warnings)
}

/// `cli/effective_settings.py::orchestration_host_setting_warnings`'s
/// trusted branch (`_applied_host_settings_notice`) -- the only branch
/// electricity ever reaches, since both [`check_report`] and
/// [`check_for_run`] always trust the document (they run nothing) and
/// never carry a host `plugins`/`enabled_plugins` allowlist of their
/// own (`cfg or CircuitryConfig()` with `config=None`, Circuitry's own
/// ground truth for every golden case): the untrusted split
/// (`_split_orchestration_runtime`/`_split_orchestration_plugins`) and
/// the ceiling-intersection notice suffix (`_ceiling_intersected_
/// paths`, always empty here since there is no host `runtime.plugins.
/// shell.allowed_commands`-style pin to intersect against) are both
/// unreachable from either surface and are not ported.
fn host_setting_warnings(document: &Value, document_name: &str) -> Vec<String> {
    let dict = document.as_dict();
    let orch_plugins = dict
        .and_then(|d| d.get(&Value::Str("plugins".to_string())))
        .and_then(Value::as_list)
        .unwrap_or(&[]);
    let orch_runtime = dict
        .and_then(|d| d.get(&Value::Str("runtime".to_string())))
        .and_then(Value::as_dict);
    let (orch_runtime, api_key_env_warnings) =
        strip_document_api_key_env_for_notice(orch_runtime, document_name);

    let mut runtime_paths = Vec::new();
    if let Some(runtime) = orch_runtime.as_ref() {
        for (key, value) in runtime {
            let key_str = match key {
                Value::Str(s) => s.clone(),
                other => other.py_str(),
            };
            if DOCUMENT_RUNTIME_KEYS.contains(&key_str.as_str()) {
                continue;
            }
            let depth = if key_str == "secrets" {
                SECRETS_NOTICE_KEY_DEPTH
            } else {
                NOTICE_KEY_DEPTH
            };
            runtime_paths.extend(key_paths(
                &format!("runtime.{}", key_label(key)),
                value,
                depth,
            ));
        }
    }
    let plugin_ids: Vec<String> = orch_plugins
        .iter()
        .filter_map(|p| p.as_str().map(|s| s.to_string()))
        .collect();

    let mut parts = runtime_paths;
    if !plugin_ids.is_empty() {
        parts.push(format!("plugins: {}", plugin_ids.join(", ")));
    }
    let mut result = Vec::new();
    if !parts.is_empty() {
        result.push(format!(
            "Applied host settings from {document_name}: {}",
            parts.join(", ")
        ));
    }
    result.extend(api_key_env_warnings);
    result
}

/// `orchestration_path.resolve().parent` -- an absolute, symlink-
/// resolved directory. Falls back to the lexical (non-canonicalized)
/// parent when the path can't be resolved on disk (Python's own
/// `Path.resolve()` is non-strict by default and still returns a best-
/// effort absolute path for a component that doesn't exist; neither
/// surface reaches this point for a path that failed to load moments
/// earlier, so the fallback is only ever exercised by a race, never by
/// an ordinary document).
fn resolve_document_dir(path: &Path) -> PathBuf {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir().unwrap_or_default().join(path)
    };
    let resolved = crate::prompt_files::document_path(&absolute);
    resolved.parent().unwrap_or(&resolved).to_path_buf()
}

pub(crate) fn document_origin(path: &Path) -> (DocumentOrigin, PathBuf, PathBuf) {
    let document_dir = resolve_document_dir(path);
    let confinement_root = crate::project_root::default_project_root(&document_dir);
    (
        DocumentOrigin::File {
            document_dir: document_dir.clone(),
            confinement_root: confinement_root.clone(),
        },
        document_dir,
        confinement_root,
    )
}

/// The 6 ASCII characters Python's `str.strip()` treats as whitespace
/// with no argument -- used only for [`check_report`]'s own
/// "Orchestration file is empty." check (`cli/runtime_shim.py::
/// validate`'s `text.strip()`), which runs on the raw file text before
/// any format-specific parsing. **Known divergence, not a full port**:
/// Python's `str.strip()` actually strips every Unicode codepoint
/// `str.isspace()` considers whitespace (Unicode category `Zs`/`Zl`/`Zp`
/// plus the bidirectional `WS`/`B`/`S` properties -- a strictly larger,
/// and not identical, set than Rust's own `char::is_whitespace()`), so a
/// document whose raw text is non-ASCII whitespace only reports non-empty
/// here where Python would report "Orchestration file is empty." -- an
/// edge case this function approximates with just the ASCII subset.
fn is_python_strip_whitespace(ch: char) -> bool {
    matches!(ch, ' ' | '\t' | '\n' | '\r' | '\x0b' | '\x0c')
}

/// Python truthiness, for `orch.get("plugins") or []`/`orch.get(
/// "runtime") or {}` below -- a missing key (`None` here), `None`,
/// `False`, a numeric zero, and any empty `str`/`bytes`/`list`/`dict`
/// are falsy; everything else is truthy.
fn is_truthy(value: Option<&Value>) -> bool {
    match value {
        None => false,
        Some(Value::None) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Int(i)) => !i.is_zero(),
        Some(Value::Float(f)) => *f != 0.0,
        Some(Value::Str(s)) => !s.is_empty(),
        Some(Value::Bytes(b)) => !b.is_empty(),
        Some(Value::List(items)) => !items.is_empty(),
        Some(Value::Dict(d)) => !d.is_empty(),
        Some(Value::Date(_)) | Some(Value::DateTime(..)) => true,
    }
}

/// `cli/effective_settings.py::resolve_effective_settings`'s own shape
/// checks on the document's raw `plugins:`/`runtime:` blocks -- only
/// [`check_for_run`] reaches these (`validate()`/[`check_report`] never
/// calls `resolve_effective_settings` at all): `orch.get("plugins") or
/// []` must be a list if truthy; `orch.get("runtime") or {}` must be an
/// object if truthy; then, since a bare path/library run never carries
/// a CLI `--plugins` override of its own (`cli_plugins` is always
/// `None` for every surface this crate exposes) and the host config is
/// always `CircuitryConfig()`'s own empty default list (`config=None`
/// in every golden case's own ground truth), every document `plugins:`
/// entry (already passed through unchanged by `_split_orchestration_
/// plugins`'s trusted branch -- `trust_document` is always `true` here)
/// must be a string.
fn effective_settings_shape_error(document: &Value) -> Option<String> {
    let dict = document.as_dict();
    let plugins_raw = dict.and_then(|d| d.get(&Value::Str("plugins".to_string())));
    let orch_plugins = is_truthy(plugins_raw).then(|| plugins_raw.unwrap());
    if let Some(value) = orch_plugins {
        if !matches!(value, Value::List(_)) {
            return Some("Orchestration 'plugins' must be a list if provided.".to_string());
        }
    }
    let runtime_raw = dict.and_then(|d| d.get(&Value::Str("runtime".to_string())));
    let orch_runtime = is_truthy(runtime_raw).then(|| runtime_raw.unwrap());
    if let Some(value) = orch_runtime {
        if !matches!(value, Value::Dict(_)) {
            return Some("Orchestration 'runtime' must be an object if provided.".to_string());
        }
    }
    if let Some(Value::List(items)) = orch_plugins {
        if items.iter().any(|item| !matches!(item, Value::Str(_))) {
            return Some("Plugins must be strings.".to_string());
        }
    }
    None
}

/// Python `repr(s)` of a plain Rust `&str` -- shared by
/// [`check_interface_inputs_error`]'s own coercion-failure messages,
/// which quote a raw CLI-shaped string value the same way Python's
/// `{value!r}`/`{raw!r}` f-string interpolation does.
fn python_repr_str(s: &str) -> String {
    Value::Str(s.to_string()).py_repr()
}

/// `core/interface_inputs.py::_TRUE_WORDS`/`_FALSE_WORDS`.
const TRUE_WORDS: [&str; 6] = ["true", "t", "yes", "y", "on", "1"];
const FALSE_WORDS: [&str; 6] = ["false", "f", "no", "n", "off", "0"];

/// `core/interface_inputs.py::_coerce`: converts a CLI-`-e`/Mustache-
/// rendered-shaped string to *declared_type*, Python's own exact
/// `int()`/`float()`/custom-boolean error text on failure (its own
/// `json.loads` text for `array`/`object` is third-party, not matched
/// word for word). `array`/`object` use plain `json.loads` -- a
/// duplicate object key silently keeps the last value, not
/// `core/json_load.py`'s stricter path-naming `DuplicateKeyError`
/// orchestration documents themselves get (`_coerce` imports the stdlib
/// `json` module directly, same as [`electricity_json::loads`]'s own
/// doc comment lists `cli/app.py`'s `-e` values among its callers).
///
/// `int()`'s own C-level error formatting caps the quoted literal at
/// 200 characters with no ellipsis (CPython's `PyErr_Format(...,
/// "invalid literal for %s() with base %d: %.200R", ...)` -- the
/// `.200` precision on a `%R` conversion is a hard character cap, not a
/// minimum width), via [`truncate_int_repr`]. `float()`'s own
/// `PyFloat_FromString` error is *not* capped the same way -- confirmed
/// directly (`python3 -c 'float("x"*300)'`'s message quotes the full
/// 300-character literal, where the equivalent `int()` call quotes
/// only 200) -- so `coerce_interface_value`'s `"number"`/`"integer"`
/// arms intentionally differ: only `"integer"`'s message is truncated.
fn coerce_interface_value(raw: &str, declared_type: &str) -> Result<Value, String> {
    match declared_type {
        "number" => parse_python_int(raw)
            .map(Value::Int)
            .or_else(|| parse_python_float(raw).map(Value::Float))
            .ok_or_else(|| {
                format!(
                    "could not convert string to float: {}",
                    python_repr_str(raw)
                )
            }),
        "integer" => parse_python_int(raw).map(Value::Int).ok_or_else(|| {
            format!(
                "invalid literal for int() with base 10: {}",
                truncate_int_repr(raw)
            )
        }),
        "boolean" => {
            let lowered = raw.trim_matches(is_python_strip_whitespace).to_lowercase();
            if TRUE_WORDS.contains(&lowered.as_str()) {
                Ok(Value::Bool(true))
            } else if FALSE_WORDS.contains(&lowered.as_str()) {
                Ok(Value::Bool(false))
            } else {
                Err(format!("{} is not a boolean", python_repr_str(raw)))
            }
        }
        "array" | "object" => electricity_json::loads(raw).map_err(|e| e.to_string()),
        _ => Ok(Value::Str(raw.to_string())),
    }
}

/// `python_repr_str(raw)`, truncated to 200 `char`s -- CPython's own
/// `%.200R` cap on `int()`'s error text (see [`coerce_interface_value`]'s
/// own doc comment), applied to the already-quoted repr (a cap on the
/// *formatted* text, not the input's own length, so a short value's
/// repr -- quotes, escapes and all -- is always returned unchanged).
fn truncate_int_repr(raw: &str) -> String {
    python_repr_str(raw).chars().take(200).collect()
}

/// Python's own underscore-digit-separator rule (PEP 515), applied to
/// any numeric-literal text before [`parse_python_int`]/
/// [`parse_python_float`] see it: an `_` is valid only directly between
/// two ASCII digits -- never leading, trailing, doubled, or next to a
/// sign/`.`/`e`/`E`. Returns `None` (an invalid literal, same as
/// CPython's `int()`/`float()` would raise on it) on any other
/// placement; otherwise every `_` is stripped and the remaining text
/// returned. A CLI `-e` value with no `_` at all (the overwhelming
/// majority) is returned unchanged.
fn strip_python_underscores(s: &str) -> Option<String> {
    if !s.contains('_') {
        return Some(s.to_string());
    }
    let chars: Vec<char> = s.chars().collect();
    for (i, c) in chars.iter().enumerate() {
        if *c != '_' {
            continue;
        }
        let prev_digit = i > 0 && chars[i - 1].is_ascii_digit();
        let next_digit = i + 1 < chars.len() && chars[i + 1].is_ascii_digit();
        if !prev_digit || !next_digit {
            return None;
        }
    }
    Some(chars.into_iter().filter(|c| *c != '_').collect())
}

/// Python `int(s)`: optional surrounding whitespace, an optional
/// leading `+`/`-`, then one or more ASCII digits (PEP 515 underscores
/// allowed between digits, via [`strip_python_underscores`]) --
/// arbitrary precision, via [`electricity_value::IntValue::parse_decimal`].
fn parse_python_int(raw: &str) -> Option<electricity_value::IntValue> {
    let trimmed = raw.trim_matches(is_python_strip_whitespace);
    let destressed = strip_python_underscores(trimmed)?;
    let (negative, digits) = match destressed.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (
            false,
            destressed.strip_prefix('+').unwrap_or(destressed.as_str()),
        ),
    };
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let signed = if negative {
        format!("-{digits}")
    } else {
        digits.to_string()
    };
    electricity_value::IntValue::parse_decimal(&signed)
}

/// Python `float(s)`: PEP 515 underscores (via
/// [`strip_python_underscores`]), then Rust's own `f64::from_str` --
/// which already accepts the same decimal/exponent grammar plus
/// `inf`/`infinity`/`nan` case-insensitively with an optional sign, so
/// nothing further is needed. Only reached from [`coerce_interface_value`]'s
/// `"number"` arm, where any successfully parsed `f64` already satisfies
/// `matches_type(_, "number")` regardless of its actual value -- so unlike
/// [`parse_python_int`], precision edge cases here can never change
/// [`check_interface_inputs_error`]'s verdict, only whether parsing
/// succeeds at all.
fn parse_python_float(raw: &str) -> Option<f64> {
    let trimmed = raw.trim_matches(is_python_strip_whitespace);
    let destressed = strip_python_underscores(trimmed)?;
    destressed.parse::<f64>().ok()
}

/// The CLI's own `-e` entries, JSON-sniffed per key
/// (`cli/app.py::_parse_env_vars`: `-e start=5` becomes the int `5`,
/// `-e x=1.50` becomes the float `1.5`, a value that isn't valid JSON
/// -- `-e name=World`, `-e n=1_000` -- stays the literal text), then
/// with the original `-e` text substituted back in, unconditionally,
/// for any key *iface_inputs* declares `type: string`
/// (`_restore_raw_text_for_string_inputs` -- so a declared-string input
/// never loses text to JSON's own numeric/boolean coercion, *and* a
/// JSON null given to a string input stays the literal text `"null"`
/// rather than becoming absent).
fn cli_inline_entries(options: &CheckOptions, iface_inputs: &Dict) -> IndexMap<String, Value> {
    let mut inline: IndexMap<String, Value> = IndexMap::new();
    // A loaded `--profile`'s own `inputs:` (issue #495) is the
    // base layer: inserted first, so its keys establish position --
    // an `-e` value for the same key below overwrites the value in
    // place, and an `-e`-only key appends after every profile key,
    // exactly `IndexMap::insert`'s own semantics on a repeated vs. a
    // new key (`cli/runtime_shim.py::run`'s own `dict(profile.inputs);
    // merged.update(input_ns)`).
    for (key, value) in &options.profile_inputs {
        inline.insert(key.clone(), value.clone());
    }
    for (key, raw) in &options.inputs {
        let sniffed = electricity_json::loads(raw).unwrap_or_else(|_| Value::Str(raw.clone()));
        inline.insert(key.clone(), sniffed);
    }
    for (key, spec) in iface_inputs {
        let (Value::Str(key_str), Some(spec_dict)) = (key, spec.as_dict()) else {
            continue;
        };
        let declared_type_is_string = matches!(
            spec_dict.get(&Value::Str("type".to_string())),
            Some(Value::Str(s)) if s == "string"
        );
        if declared_type_is_string {
            if let Some(raw) = options.inputs.get(key_str) {
                inline.insert(key_str.clone(), Value::Str(raw.clone()));
            }
        }
    }
    inline
}

/// `core/interface_inputs.py::check_interface_inputs(interface, inputs,
/// label="")`, against the CLI's own `-e` input namespace, built from
/// *options.inputs* exactly as `cli/runtime_shim.py::run`'s own choke
/// point does ([`cli_inline_entries`], then `core/state_ns.py::
/// migrate_legacy_state`'s own `input`-namespace rule --
/// [`crate::state_ns::migrate_legacy_input_namespace`]). Mutates and
/// returns that namespace, Python's own way (run wiring needs the
/// result, not just a pass/fail verdict -- #431's "Seams" section):
/// a document with no `interface`/`interface.inputs` at all returns the
/// namespace unchanged, Python's own `isinstance` early return. Per
/// declared input, in document order:
///
/// - absent (missing, or present as `null`): filled from `default:`
///   (falling through to the type check below rather than skipping it,
///   so a malformed default is still caught) -- appended at the
///   namespace's end if the key was missing, or left in its own
///   position if it only held `null` (`IndexMap::insert`'s own
///   semantics on an existing vs. a new key, matching a Python `dict`
///   assignment exactly); with no default, an error if `required:
///   true`, else the key is dropped from the namespace entirely
///   ([`indexmap::IndexMap::shift_remove`] -- `dict.pop`);
/// - present and already the declared `type`: untouched;
/// - present, declared `type: string`, but an `int`/`float`/`bool`:
///   replaced with its own `json.dumps` spelling ([`electricity_json::
///   dumps`]) -- Python's own "a `-e`/Mustache value parsed numeric/
///   boolean, convert it back to text" branch, a real mutation, not a
///   pure validation pass-through;
///   a `string` value otherwise coerced to its declared `type` with
///   [`coerce_interface_value`] (`core/interface_inputs.py::_coerce`)
///   replaces the namespace entry with the coerced value.
///
/// Keys the namespace carries but `iface_inputs` doesn't declare are
/// never looked at: extra `-e` input stays allowed. `Err` is the first
/// violation (unprefixed -- Circuitry's own call site always passes
/// `label=""`), matching Python's own eager `raise`.
///
/// The namespace is keyed by [`Value`], not `String`: a declared
/// `interface.inputs` key need not be a string (`1:`/`yes:` parse as
/// `Value::Int`/`Value::Bool`, same as any other YAML mapping key), and
/// Python's own `inputs[key] = ...` writes a missing key's `default:`
/// under that exact literal key -- a `String`-keyed namespace would
/// have nowhere to put it, silently dropping the write Python makes.
pub fn build_input_namespace(
    document: &Value,
    options: &CheckOptions,
) -> Result<IndexMap<Value, Value>, String> {
    let (mut namespace, iface_inputs) = seeded_input_namespace(document, options);
    let Some(iface_inputs) = iface_inputs else {
        return Ok(namespace);
    };
    apply_declared_inputs(&mut namespace, iface_inputs)?;
    Ok(namespace)
}

/// *options*'s own `-e`-seeded namespace ([`crate::state_ns::
/// migrate_legacy_input_namespace`], re-keyed by [`Value`]), plus
/// *document*'s own declared `interface.inputs` (`None` when it
/// declares none) -- [`build_input_namespace`]'s own preamble, shared
/// with [`build_input_namespace_best_effort`] so the two functions'
/// starting point can never drift apart.
/// Public (PR #441): `electricity`'s own run wiring
/// re-seeds `state["input"]` with this exact namespace -- never
/// `apply_declared_inputs`'d, so still just the sniffed-and-string-
/// restored `-e` values -- as soon as the real document is loaded, so
/// every failure from that point on (allowlist, effective settings,
/// ...) reports the same raw-text restoration a `check_interface_
/// inputs` call later in the same run would've started from, not only
/// the failures that happen to reach [`build_input_namespace`] itself.
pub fn seeded_input_namespace<'a>(
    document: &'a Value,
    options: &CheckOptions,
) -> (IndexMap<Value, Value>, Option<&'a Dict>) {
    let no_declared_inputs = Dict::new();
    let iface_inputs = document
        .as_dict()
        .and_then(|d| d.get(&Value::Str("interface".to_string())))
        .and_then(|i| i.as_dict())
        .and_then(|i| i.get(&Value::Str("inputs".to_string())))
        .and_then(|i| i.as_dict());

    // Every key `migrate_legacy_input_namespace` ever produces is a
    // `String` (it reads `-e`/inline JSON, and JSON object keys are
    // always strings); re-keyed by `Value` here so a declared
    // `interface.inputs` key that isn't a string (`1:`, `yes:`) can
    // land its own `default:` in the *same* namespace Python's own
    // `inputs[key] = ...` would, under that exact literal key, not a
    // stringified stand-in for it -- matching Python's own mixed-key
    // dict exactly, and letting one loop handle every key the same
    // way, string or not.
    let string_namespace = crate::state_ns::migrate_legacy_input_namespace(&cli_inline_entries(
        options,
        iface_inputs.unwrap_or(&no_declared_inputs),
    ));
    let namespace: IndexMap<Value, Value> = string_namespace
        .into_iter()
        .map(|(key, value)| (Value::Str(key), value))
        .collect();
    (namespace, iface_inputs)
}

/// *namespace*'s own per-declared-input pass (fill `default:`/require/
/// drop, then coerce), mutating in place exactly as `core/
/// interface_inputs.py::check_interface_inputs` does, stopping at the
/// first violation -- [`build_input_namespace`]'s own loop, factored
/// out so [`build_input_namespace_best_effort`] can run the same
/// mutations and simply stop where this would have raised, instead of
/// losing every key it already touched.
///
/// Public (issue #469): a `use` effect's own `interface.
/// inputs` check (`core/use.py::_check_interface`'s own
/// `check_interface_inputs(interface, rendered_inputs, label=...)`
/// call) is this exact same mutation -- default-fill/require/coerce
/// against a *rendered* inputs namespace that is not the CLI `-e`
/// text-only namespace [`build_input_namespace`]'s own preamble
/// ([`seeded_input_namespace`]) builds, so the `use` effect calls this
/// function directly on a `use` child's already-rendered inputs rather than
/// duplicating its default/require/coerce logic a second time.
pub fn apply_declared_inputs(
    namespace: &mut IndexMap<Value, Value>,
    iface_inputs: &Dict,
) -> Result<(), String> {
    for (key, spec) in iface_inputs {
        let Some(spec_dict) = spec.as_dict() else {
            continue;
        };
        let key_str = key.py_str();
        let current = namespace.get(key).cloned();
        let absent = matches!(current, None | Some(Value::None));
        if absent {
            if let Some(default) = spec_dict.get(&Value::Str("default".to_string())) {
                namespace.insert(key.clone(), default.clone());
            } else if is_truthy(spec_dict.get(&Value::Str("required".to_string()))) {
                return Err(format!(
                    "missing required input '{key_str}' declared in orchestration interface."
                ));
            } else {
                namespace.shift_remove(key);
                continue;
            }
        }
        let declared_type = match spec_dict.get(&Value::Str("type".to_string())) {
            Some(Value::Str(s))
                if crate::structural::INTERFACE_TYPE_NAMES.contains(&s.as_str()) =>
            {
                s.clone()
            }
            _ => continue,
        };
        let value = namespace
            .get(key)
            .cloned()
            .expect("present: either matched above or just inserted");
        if let Some(coerced) = declared_type_outcome(&value, &key_str, &declared_type)? {
            namespace.insert(key.clone(), coerced);
        }
    }
    Ok(())
}

/// *document*'s own `-e`-seeded input namespace, coerced as far as
/// [`build_input_namespace`] gets before its first violation, then left
/// exactly as that violation leaves it -- never itself an error (issue
/// #431 PR #441's own "mirror `check_interface_inputs`'
/// in-place edit of `input` on failure"): a key [`apply_declared_inputs`]
/// processed before the first one that fails keeps its own default or
/// coercion; every key at or after it (including the one that failed)
/// keeps its pre-coercion seeded value, exactly as `check_interface_
/// inputs`'s own eager, mutate-as-you-go Python loop leaves `state[
/// "input"]` when it raises partway through. `electricity`'s own run wiring
/// calls this only once [`pre_state_checks`] itself has already failed
/// (whether at this same step or an earlier one) -- `pre_state_checks`'s
/// `Err` discards the partial namespace outright, since every other
/// caller (`check_for_run`, `--dump-ir`) only ever wants the verdict,
/// so recovering it for `--out` is this function's one job.
pub fn build_input_namespace_best_effort(
    document: &Value,
    options: &CheckOptions,
) -> IndexMap<Value, Value> {
    let (mut namespace, iface_inputs) = seeded_input_namespace(document, options);
    if let Some(iface_inputs) = iface_inputs {
        let _ = apply_declared_inputs(&mut namespace, iface_inputs);
    }
    namespace
}

/// Checks *value* (an existing namespace entry, or a just-applied
/// `default:` that Python falls through to this same check rather than
/// trusting outright) against *declared_type*, matching `core/
/// interface_inputs.py::check_interface_inputs`'s own type-check/coerce
/// tail exactly. `Ok(None)` if *value* already matches; `Ok(Some(_))`
/// the replacement value a caller with somewhere to store it should
/// write back (a `string`-typed input that arrived as a number/bool, or
/// a string value [`coerce_interface_value`] converts); `Err` the first
/// mismatch, unconvertible value, exactly as Python's own `raise` would
/// word it.
fn declared_type_outcome(
    value: &Value,
    key_str: &str,
    declared_type: &str,
) -> Result<Option<Value>, String> {
    if crate::structural::matches_type(value, declared_type) {
        return Ok(None);
    }
    if declared_type == "string"
        && matches!(value, Value::Int(_) | Value::Float(_) | Value::Bool(_))
    {
        let json_text = electricity_json::dumps(value, electricity_json::WriteMode::COMPACT)
            .unwrap_or_else(|_| value.py_str());
        return Ok(Some(Value::Str(json_text)));
    }
    if let Value::Str(raw) = value {
        return match coerce_interface_value(raw, declared_type) {
            Ok(coerced) => {
                if crate::structural::matches_type(&coerced, declared_type) {
                    Ok(Some(coerced))
                } else {
                    Err(format!(
                        "input '{key_str}' declared type '{declared_type}' but got {}.",
                        crate::structural::py_class_name(&coerced)
                    ))
                }
            }
            Err(message) => Err(format!(
                "input '{key_str}' declared type '{declared_type}' but {} could not be \
                 converted: {message}",
                python_repr_str(raw)
            )),
        };
    }
    Err(format!(
        "input '{key_str}' declared type '{declared_type}' but got {}.",
        crate::structural::py_class_name(value)
    ))
}

/// Matches `runtime_shim.validate(path, config=None, skip_preflight=...,
/// trust_document=...)`.
///
/// Order: read the raw file text and fail with "Orchestration file is
/// empty." if it is blank (before any parsing, matching `validate()`'s
/// own `text.strip()` check, which runs *outside* the broad
/// `except Exception` the rest of the function is wrapped in);
/// [`load_document`]; [`lint::lint_warnings`], [`unknown_key_warnings`]
/// and the "Applied host settings" notice, in that order (all three
/// folded into `warnings` immediately, so they survive every early
/// return below, exactly as `validate()`'s own `lint_warnings` variable
/// does -- `core.lint.lint_orchestration(orch)` runs before
/// `unknown_key_warnings(orch)` there too); [`structural_errors`]; compilation
/// ([`compile_document`]); [`concurrency_config_errors`] against
/// the merged runtime config (checked *after* compilation here --
/// `validate()`'s own order, `cli/runtime_shim.py`'s own parse calls
/// following `compile_orchestration`); [`groups::unknown_group_errors`]
/// against the same merged config's group names; then
/// [`cycles::detect_cycles`]; and last what the documents say that it uses
/// ([`child_check::child_findings`]). Each error shape is `validate()`'s
/// own: a flat `errors` list, with no `"Orchestration validation
/// failed:"` prefix anywhere.
pub fn check_report(path: &Path, options: &CheckOptions) -> CheckReport {
    let failed = |message: String| CheckReport {
        ok: false,
        errors: vec![message],
        warnings: Vec::new(),
    };
    let text = match load::read_universal_newlines(path) {
        Ok(text) => text,
        Err(err) => return failed(err.0),
    };
    if let Some(message) = empty_text_error(&text) {
        return failed(message);
    }
    let document = match load_document(path) {
        Ok(document) => document,
        Err(err) => return failed(err.0),
    };
    let origin = origin_for_check(path, options.config_runtime.as_ref());
    let checked = check_document(&document, Some(path), &origin, options, |document| {
        compile_document(document, &origin)
    });
    CheckReport {
        ok: checked.errors.is_empty(),
        errors: messages(checked.errors),
        warnings: messages(checked.warnings),
    }
}

/// What a check says of a file with nothing in it, before it is parsed.
pub(crate) fn empty_text_error(text: &str) -> Option<String> {
    text.trim_matches(is_python_strip_whitespace)
        .is_empty()
        .then(|| "Orchestration file is empty.".to_string())
}

/// What [`check_document`] found, and what the document compiled to.
#[derive(Default)]
pub(crate) struct Checked {
    pub errors: Vec<Finding>,
    pub warnings: Vec<Finding>,
    pub program: Option<Program>,
}

/// [`check_report`]'s own order for a document that is loaded. *path* names
/// it; a document of [`DocumentOrigin::Text`] is checked without a look at
/// the disk.
pub(crate) fn check_document(
    document: &Value,
    path: Option<&Path>,
    origin: &DocumentOrigin,
    options: &CheckOptions,
    compile: impl FnOnce(&Value) -> Result<Program, CompileError>,
) -> Checked {
    let at_top = |code| move |message| Finding::at("", code, message);
    let mut checked = Checked::default();
    let (unknown_errors, unknown_warnings) = structural::unknown_keys(document);
    checked.warnings = lint::lint_findings(document);
    checked.warnings.extend(unknown_warnings);
    if let Some(name) = path.and_then(Path::file_name) {
        let settings = host_setting_warnings(document, &name.to_string_lossy());
        checked
            .warnings
            .extend(settings.into_iter().map(at_top(Code::HostSetting)));
    }

    checked.errors = structural::structural_findings(document, unknown_errors);
    if !checked.errors.is_empty() {
        return checked;
    }

    // A check says this of the document. A run doesn't: an `on_error` may let
    // it go on.
    checked.errors = provider_names::unknown_tool_findings(document);
    if !checked.errors.is_empty() {
        return checked;
    }

    let program = match compile(document) {
        Ok(program) => &*checked.program.insert(program),
        Err(err) => {
            checked.errors = vec![err.into_finding()];
            return checked;
        }
    };
    let siblings = compose::tree_sibling_warnings(document, origin, &program.prompts);
    checked.warnings.extend(siblings);

    // The first of these that finds something is what is reported.
    let merged_runtime = merged_runtime_block(options, document);
    let runtime = merged_runtime.as_ref();
    let adapters = provider_names::misspelled_adapters(document, runtime);
    checked.warnings.extend(adapters);
    if let Err(err) = electricity_config::validate_complexity(document, runtime) {
        checked.errors = vec![complexity_finding(document, path, &err.0)];
        return checked;
    }
    checked.errors = concurrency_and_state_errors(runtime)
        .into_iter()
        .map(at_top(Code::InvalidConfig))
        .collect();
    if checked.errors.is_empty() {
        let known = concurrency_group_names(runtime);
        checked.errors = groups::unknown_group_findings(document, program, &known);
    }
    if checked.errors.is_empty() && !matches!(origin, DocumentOrigin::Text) {
        let entry = path.map(Entry::File);
        let cycle = cycles::detect_cycles(document, entry, None, options.config_runtime.as_ref());
        checked
            .errors
            .extend(cycle.err().map(CompileError::into_finding));
        if let (true, Some(path)) = (checked.errors.is_empty(), path) {
            let known = concurrency_group_names(runtime);
            let trusted = origin.trusted();
            let (errors, warnings) =
                child_check::child_findings(document, path, trusted, runtime, &known);
            checked.errors = errors;
            checked.warnings.extend(warnings);
        }
    }
    checked
}

/// What is wrong with how many steps may run at once, or else with what a run
/// keeps in its state.
fn concurrency_and_state_errors(runtime: Option<&Value>) -> Vec<String> {
    let mut errors = concurrency_config_errors(runtime);
    if errors.is_empty() {
        errors = electricity_config::prompt_sent_errors(runtime);
        errors.extend(electricity_config::parsed_stdout_errors(runtime));
    }
    errors
}

/// What is wrong with the settings in *runtime*, those that *document* would run
/// with.
pub(crate) fn setting_errors(document: &Value, runtime: Option<&Value>) -> Vec<String> {
    match electricity_config::validate_complexity(document, runtime) {
        Err(err) => vec![err.0],
        Ok(()) => concurrency_and_state_errors(runtime),
    }
}

/// Each `group:` of *document* that *runtime* has no `concurrency_groups` for.
pub(crate) fn unknown_groups_of(
    document: &Value,
    program: &Program,
    runtime: Option<&Value>,
) -> Vec<String> {
    let known = concurrency_group_names(runtime);
    messages(groups::unknown_group_findings(document, program, &known))
}

/// [`document_origin`] for a check: a document in the library cache is limited
/// and stays in the folder that it came in, as in a run
/// ([`Loaded::from_the_library_cache`]). *runtime* is the config's own.
pub(crate) fn origin_for_check(path: &Path, runtime: Option<&Value>) -> DocumentOrigin {
    let (origin, document_dir, _confinement_root) = document_origin(path);
    if !library::is_cached(path, runtime) {
        return origin;
    }
    DocumentOrigin::LimitedFile {
        document_dir,
        confinement_root: library::library_root(path, runtime),
    }
}

/// What is wrong with `runtime.complexity`, and the file it is in: the
/// document's own block goes instead of the config's.
fn complexity_finding(document: &Value, path: Option<&Path>, message: &str) -> Finding {
    let complexity = Value::Str("complexity".to_string());
    let block = runtime_block(document).and_then(Value::as_dict);
    if !block.is_some_and(|runtime| runtime.contains_key(&complexity)) {
        return Finding::at("", Code::InvalidConfig, format!("the config: {message}"));
    }
    let file = match path.and_then(Path::file_name) {
        Some(name) => format!("{}: ", name.to_string_lossy()),
        None => String::new(),
    };
    // The sentence begins with the setting that it is about.
    let place = message.split([':', ' ']).next().unwrap_or_default();
    Finding::at(place, Code::InvalidConfig, format!("{file}{message}"))
}

/// A loaded, not-yet-checked document -- [`prepare_document`]'s own
/// result, and [`pre_state_checks`]/[`post_state_checks`]'s shared input.
/// Bundles [`document_origin`]'s result (infallible, and depending only
/// on *path* -- never on the document's own content or [`CheckOptions`])
/// with the document itself, so neither later phase re-reads the file or
/// re-resolves the document's directory.
#[derive(Debug, Clone)]
pub struct Loaded {
    pub path: PathBuf,
    /// The text that stands for the file at *path* ([`prepare_text`]).
    pub text: Option<DocumentText>,
    pub document: Value,
    pub origin: DocumentOrigin,
    pub document_dir: PathBuf,
    pub confinement_root: PathBuf,
    /// The folder it came in, for a document from the library cache
    /// ([`Loaded::from_the_library_cache`]); `None` for the user's own.
    pub came_in: Option<PathBuf>,
}

impl Loaded {
    /// Where a walk of what it uses starts.
    pub fn entry(&self) -> Entry<'_> {
        match self.text {
            Some(_) => Entry::Text(&self.path),
            None => Entry::File(&self.path),
        }
    }

    /// [`digest::document_content_digest`]. `None` when the file can't be read
    /// any more.
    pub fn content_digest(&self) -> Option<String> {
        let (path, document, root) = (&self.path, &self.document, &self.confinement_root);
        match &self.text {
            Some(text) => Some(digest::content_digest_of(&text.bytes, path, document, root)),
            None => digest::document_content_digest(path, document, root).ok(),
        }
    }

    /// [`digest::legacy_document_sha256`], `None` as in [`Loaded::content_digest`].
    pub fn legacy_sha256(&self) -> Option<String> {
        let (path, document, root) = (&self.path, &self.document, &self.confinement_root);
        match &self.text {
            Some(text) => Some(digest::legacy_sha256_of(&text.bytes, path, document, root)),
            None => digest::legacy_document_sha256(path, document, root).ok(),
        }
    }

    /// The same document as one from the library cache directory
    /// (`cli/runtime_shim.py::effective_document_trust`): somebody else
    /// wrote it, so it is limited unless the config says otherwise
    /// (*trusted*), and a `{file: ...}` in it stays inside the folder it came
    /// in (*came_in*, [`crate::library::library_root`]), as
    /// `library_sources.py::confinement_root_for_document` has it, never the
    /// project of a config file somewhere above the cache.
    pub fn from_the_library_cache(self, trusted: bool, came_in: PathBuf) -> Loaded {
        let document_dir = self.document_dir.clone();
        let confinement_root = came_in.clone();
        let origin = if trusted {
            DocumentOrigin::File {
                document_dir,
                confinement_root,
            }
        } else {
            DocumentOrigin::LimitedFile {
                document_dir,
                confinement_root,
            }
        };
        Loaded {
            origin,
            confinement_root: came_in.clone(),
            came_in: Some(came_in),
            ..self
        }
    }
}

/// Phase 1 of [`check_for_run`]'s own order (issue #431,
/// "Seams" section): *path*'s load error, exactly as `check_for_run`
/// already reported it (`cli/runtime_shim.py::run`'s own `_load_
/// document` step, which a bad path/parse fails before anything else
/// does -- step 5 of issue #431's run-wiring table).
///
/// *options* is accepted, not yet read, for run wiring: a later caller that
/// wants `skip_preflight`/`trust_document` to change how a document
/// loads (neither flag is consulted anywhere in this crate today) has
/// somewhere to add that without breaking this function's signature.
pub fn prepare_document(path: &Path, options: &CheckOptions) -> Result<Loaded, RunCheckError> {
    let _ = options;
    let document = load_document(path).map_err(|err| RunCheckError::Compile(err.0))?;
    Ok(loaded_at(path, None, document))
}

/// [`prepare_document`] for a *text* that stands for the document at *path*,
/// whose file isn't read.
pub fn prepare_text(path: &Path, text: DocumentText) -> Result<Loaded, RunCheckError> {
    let document = load::load_text(&text, path).map_err(|err| RunCheckError::Compile(err.0))?;
    Ok(loaded_at(path, Some(text), document))
}

fn loaded_at(path: &Path, text: Option<DocumentText>, document: Value) -> Loaded {
    let (origin, document_dir, confinement_root) = document_origin(path);
    Loaded {
        path: path.to_path_buf(),
        text,
        document,
        origin,
        document_dir,
        confinement_root,
        came_in: None,
    }
}

/// Phase 2 of [`check_for_run`]'s own order: the shape/concurrency/
/// complexity/persistence/interface-input checks `run()` makes *before*
/// `check_for_run`'s own structural checks (steps 6, 7, 9 and 10 of
/// issue #431's run-wiring table) -- and, unlike the pre-#431
/// `check_interface_inputs_error` this replaces as `check_for_run`'s own
/// step, *returns* [`build_input_namespace`]'s coerced/defaulted
/// namespace rather than only a pass/fail verdict, since run
/// wiring needs that namespace to seed `state["input"]` with (`cli/
/// runtime_shim.py::run`, ~:640-648) -- not just know it would have
/// succeeded.
///
/// *effective_runtime* is the already-merged config+document `runtime:`
/// block the concurrency/group checks run against -- [`check_for_run`]
/// passes [`merged_runtime_block`]'s own result, now
/// [`electricity_config::merge_runtime`]'s real deep merge (issue
/// #431); a caller with a real [`electricity_config::
/// EffectiveSettings`] (run wiring) passes its own `runtime`
/// field instead, which that same function also produces.
///
/// Order, exactly `check_for_run`'s own: [`effective_settings_shape_error`];
/// [`electricity_config::validate_complexity`], matching `resolve_
/// complexity_settings`'s own position *inside* `resolve_effective_
/// settings`, which `cli/runtime_shim.py::run` calls before building the
/// concurrency limiter; [`concurrency_config_errors`]; [`electricity_
/// config::validate_persistence`], matching `build_persistence_
/// backend`'s own position *after* the limiter; [`build_input_
/// namespace`].
pub fn pre_state_checks(
    loaded: &Loaded,
    options: &CheckOptions,
    effective_runtime: Option<&Value>,
) -> Result<IndexMap<Value, Value>, RunCheckError> {
    pre_input_checks(loaded, effective_runtime)?;
    build_input_namespace(&loaded.document, options).map_err(RunCheckError::Compile)
}

/// [`pre_state_checks`]'s own steps 6 (part 2)/7/9 -- everything it
/// runs *before* [`build_input_namespace`] (step 10) -- split out on
/// its own so a caller can tell the two kinds of failure apart (PR
/// #441): a failure here means `build_input_
/// namespace`/[`build_input_namespace_best_effort`] never ran at all,
/// so `state["input"]` must stay exactly whatever it already was
/// (run wiring), not get the partial, best-effort coercion
/// pass that's only ever correct for a step-10 failure. [`pre_state_
/// checks`] itself is still the right call for any caller that only
/// wants the combined verdict (`check_for_run`, this crate's own
/// tests) -- this function exists for the one caller that needs to
/// know which half failed.
pub fn pre_input_checks(
    loaded: &Loaded,
    effective_runtime: Option<&Value>,
) -> Result<(), RunCheckError> {
    if let Some(message) = effective_settings_shape_error(&loaded.document) {
        return Err(RunCheckError::Compile(message));
    }

    electricity_config::validate_complexity(&loaded.document, effective_runtime)
        .map_err(|err| RunCheckError::Compile(err.0))?;

    // `resolve_effective_settings`'s own `runtime.state.prompt_sent` (#577)
    // and `runtime.state.parsed_stdout` (#592) checks, right after the
    // complexity block and before the limiter.
    // issue #725: a malformed `runtime.plugins.<name>.env` secret, host-
    // or document-set, is never a run-start gate -- cof only ever checks
    // the document's own runtime block this way, at compile time
    // (`compile_document`'s own call, ahead of this function), and
    // checks the merged/host-config one only at dispatch, for the one
    // effect that actually reads it (`electricity_vm::exec::tool::
    // resolve_env_secrets`).
    if let Some(message) = electricity_config::prompt_sent_errors(effective_runtime)
        .into_iter()
        .chain(electricity_config::parsed_stdout_errors(effective_runtime))
        .next()
    {
        return Err(RunCheckError::Compile(message));
    }

    let config_errors = concurrency_config_errors(effective_runtime);
    if !config_errors.is_empty() {
        let lines: Vec<String> = config_errors.iter().map(|e| format!("  - {e}")).collect();
        return Err(RunCheckError::Compile(format!(
            "Invalid runtime concurrency configuration:\n{}",
            lines.join("\n")
        )));
    }

    electricity_config::validate_persistence(&loaded.document, effective_runtime)
        .map_err(|err| RunCheckError::Compile(err.0))?;

    Ok(())
}

/// Phase 3 of [`check_for_run`]'s own order: structural checks, compile,
/// groups, cycles and the digest (steps 14 of issue #431's run-wiring
/// table, plus the digest [`check_for_run`] itself has always attached
/// to `Program.document` -- never part of `run()`'s own structural-check
/// step, but nowhere else in this crate's two-phase-to-three split would
/// fit it either).
///
/// *effective_runtime* is the same already-merged `runtime:` block
/// [`pre_state_checks`] took -- used here only for [`groups::
/// unknown_group_errors`]'s own known-group-name set, matching
/// `check_for_run`'s pre-#431 order (groups are checked *after*
/// compilation, against the compiled [`electricity_bytecode::Program`]).
pub fn post_state_checks(
    loaded: &Loaded,
    effective_runtime: Option<&Value>,
) -> Result<Program, RunCheckError> {
    let structural = structural_errors(&loaded.document);
    if !structural.is_empty() {
        return Err(RunCheckError::Structural(structural));
    }

    let mut program = compile_document(&loaded.document, &loaded.origin)
        .map_err(|err| RunCheckError::Compile(err.0))?;

    let known_groups = concurrency_group_names(effective_runtime);
    let group_errors = groups::unknown_group_errors(&program, &known_groups);
    if !group_errors.is_empty() {
        return Err(RunCheckError::Structural(group_errors));
    }

    cycles::detect_cycles(
        &loaded.document,
        Some(loaded.entry()),
        loaded.came_in.as_deref(),
        effective_runtime,
    )
    .map_err(|err| RunCheckError::Cycle(err.0))?;

    // `None` on any digest failure, matching Circuitry's own `except
    // OSError: document_hash = None` exactly (`cli/runtime_shim.py::run`,
    // ~:678-683) -- a digest only matters for a future `--resume`, so a
    // failure computing it must never fail the run itself.
    program.document = Some(DocumentInfo {
        path_as_given: loaded.path.display().to_string(),
        resolved_directory: loaded.document_dir.clone(),
        confinement_root: loaded.confinement_root.clone(),
        digest: loaded.content_digest(),
    });

    Ok(program)
}

/// The exact error text a `cof run` of *path* reports, matching
/// `runtime_shim.run(RunRequest(..., validate_only=True,
/// skip_preflight=..., trust_document=...))` -- [`prepare_document`]
/// (step 5 of issue #431's run-wiring table), then [`pre_state_checks`]
/// (steps 6, 7, 9, 10, in that exact order: [`effective_settings_shape_
/// error`]; [`electricity_config::validate_complexity`] (step 6, inside
/// `resolve_effective_settings`, *before* the concurrency limiter);
/// [`concurrency_config_errors`] (step 7, `RunConcurrencyLimiter::
/// from_runtime_config`, raising `"Invalid runtime concurrency
/// configuration:\n  - ..."`, wrapped as a [`CompileError`]-shaped
/// passthrough since that's exactly the shape `str(e)` from Circuitry's
/// own broad `except Exception` would produce for it); [`electricity_
/// config::validate_persistence`] (step 9, `build_persistence_backend`,
/// *after* the limiter); [`build_input_namespace`] (step 10,
/// `check_interface_inputs` -- its own *effective_runtime* is
/// [`merged_runtime_block`]'s result, now the real [`electricity_
/// config::merge_runtime`] deep merge (see that function's own doc
/// comment), then [`post_state_checks`] (step 14's structural checks,
/// compile, groups, cycles, plus the digest [`check_for_run`] has
/// always attached to `Program.document`, never part of `run()`'s own
/// structural-check step itself). `check_for_run` stays exactly this
/// composition so every existing golden, `--dump-ir`, and osi's own use
/// of this crate keep seeing the same result -- the three phases above
/// exist so run wiring can call each on its own, not to change
/// what this function itself does.
pub fn check_for_run(path: &Path, options: &CheckOptions) -> Result<Program, RunCheckError> {
    // One on-disk read per file for this whole call (#405): the document
    // load inside `prepare_document`, `post_state_checks`'s own compile
    // step and the digest it attaches to `Program.document` afterward all
    // share it -- see `crate::file_cache::enter`'s own doc comment.
    let _file_cache = crate::file_cache::enter();
    let loaded = prepare_document(path, options)?;
    let effective_runtime = merged_runtime_block(options, &loaded.document);
    pre_state_checks(&loaded, options, effective_runtime.as_ref())?;
    post_state_checks(&loaded, effective_runtime.as_ref())
}

#[cfg(test)]
mod tests {
    use super::*;
    use electricity_value::Dict;

    /// [`build_input_namespace`]'s error, if any -- every pre-#431 test
    /// below only needs the pass/fail verdict, not the namespace itself.
    fn check_interface_inputs_error(document: &Value, options: &CheckOptions) -> Option<String> {
        build_input_namespace(document, options).err()
    }

    /// A string namespace key wrapped as the [`Value`] [`build_input_
    /// namespace`]'s own `IndexMap<Value, Value>` actually keys by.
    fn vkey(s: &str) -> Value {
        Value::Str(s.to_string())
    }

    fn runtime_doc(pairs: Vec<(&str, Value)>) -> Value {
        let mut runtime = Dict::new();
        for (k, v) in pairs {
            runtime.insert(Value::Str(k.to_string()), v);
        }
        let mut doc = Dict::new();
        doc.insert(Value::Str("runtime".to_string()), Value::Dict(runtime));
        Value::Dict(doc)
    }

    #[test]
    fn negative_max_concurrency_is_a_config_error() {
        let doc = runtime_doc(vec![("max_concurrency", Value::from(-1i64))]);
        let errors = concurrency_config_errors(runtime_block(&doc));
        assert_eq!(
            errors,
            vec!["runtime.max_concurrency must be a positive integer, got -1.".to_string()]
        );
    }

    #[test]
    fn bool_max_concurrency_is_rejected_like_python_isinstance_bool_check() {
        let doc = runtime_doc(vec![("max_concurrency", Value::Bool(true))]);
        let errors = concurrency_config_errors(runtime_block(&doc));
        assert_eq!(errors.len(), 1);
        assert!(errors[0].contains("must be a positive integer"));
    }

    #[test]
    fn valid_max_concurrency_has_no_error() {
        let doc = runtime_doc(vec![("max_concurrency", Value::from(4i64))]);
        assert_eq!(
            concurrency_config_errors(runtime_block(&doc)),
            Vec::<String>::new()
        );
    }

    #[test]
    fn non_mapping_concurrency_groups_is_a_config_error() {
        let doc = runtime_doc(vec![("concurrency_groups", Value::from("nope"))]);
        let errors = concurrency_config_errors(runtime_block(&doc));
        assert_eq!(errors.len(), 1);
        assert!(errors[0].contains("must be a mapping of group name"));
    }

    #[test]
    fn concurrency_group_names_collects_only_valid_entries() {
        let mut groups = Dict::new();
        groups.insert(Value::Str("io".to_string()), Value::from(2i64));
        groups.insert(Value::Str("bad".to_string()), Value::from(-1i64));
        let doc = runtime_doc(vec![("concurrency_groups", Value::Dict(groups))]);
        let names = concurrency_group_names(runtime_block(&doc));
        assert!(names.contains("io"));
        assert!(!names.contains("bad"));
    }

    #[test]
    fn applied_host_settings_notice_names_dotted_runtime_paths() {
        let doc = runtime_doc(vec![("max_concurrency", Value::from(-1i64))]);
        let warnings = host_setting_warnings(&doc, "doc.yml");
        assert_eq!(
            warnings,
            vec!["Applied host settings from doc.yml: runtime.max_concurrency".to_string()]
        );
    }

    #[test]
    fn applied_host_settings_notice_drops_api_key_env_but_keeps_other_keys() {
        let mut entry = Dict::new();
        entry.insert(
            Value::Str("api_key_env".to_string()),
            Value::from("GATEWAY_TOKEN"),
        );
        entry.insert(
            Value::Str("base_url".to_string()),
            Value::from("https://gateway.example/v1"),
        );
        let mut adapters = Dict::new();
        adapters.insert(Value::Str("gateway".to_string()), Value::Dict(entry));
        let doc = runtime_doc(vec![("adapters", Value::Dict(adapters))]);
        assert_eq!(
            host_setting_warnings(&doc, "doc.yml"),
            vec![
                "Applied host settings from doc.yml: runtime.adapters.gateway.base_url".to_string(),
                "runtime.adapters.gateway.api_key_env from doc.yml ignored: only config \
                 chooses which environment variable an adapter's key comes from"
                    .to_string(),
            ]
        );
    }

    #[test]
    fn applied_host_settings_notice_names_a_secret_by_its_name_alone() {
        let mut secrets = Dict::new();
        let mut definition = Dict::new();
        definition.insert(Value::Str("env".to_string()), Value::from("TOKEN"));
        secrets.insert(Value::Str("doc_tok".to_string()), Value::Dict(definition));
        let doc = runtime_doc(vec![("secrets", Value::Dict(secrets))]);
        assert_eq!(
            host_setting_warnings(&doc, "doc.yml"),
            vec!["Applied host settings from doc.yml: runtime.secrets.doc_tok".to_string()]
        );
    }

    #[test]
    fn complexity_and_state_runtime_keys_are_author_level_and_silent() {
        let doc = runtime_doc(vec![("complexity", Value::from("low"))]);
        assert_eq!(host_setting_warnings(&doc, "doc.yml"), Vec::<String>::new());
    }

    fn doc_with_top_level(pairs: Vec<(&str, Value)>) -> Value {
        let mut dict = Dict::new();
        for (k, v) in pairs {
            dict.insert(Value::Str(k.to_string()), v);
        }
        Value::Dict(dict)
    }

    #[test]
    fn non_list_plugins_is_a_shape_error() {
        let doc = doc_with_top_level(vec![("plugins", Value::Str("foo".to_string()))]);
        assert_eq!(
            effective_settings_shape_error(&doc),
            Some("Orchestration 'plugins' must be a list if provided.".to_string())
        );
    }

    #[test]
    fn non_object_runtime_is_a_shape_error() {
        let doc = doc_with_top_level(vec![("runtime", Value::from(5i64))]);
        assert_eq!(
            effective_settings_shape_error(&doc),
            Some("Orchestration 'runtime' must be an object if provided.".to_string())
        );
    }

    #[test]
    fn non_string_plugin_entry_is_a_shape_error() {
        let doc = doc_with_top_level(vec![("plugins", Value::List(vec![Value::from(1i64)]))]);
        assert_eq!(
            effective_settings_shape_error(&doc),
            Some("Plugins must be strings.".to_string())
        );
    }

    #[test]
    fn empty_or_absent_plugins_and_runtime_have_no_shape_error() {
        assert_eq!(
            effective_settings_shape_error(&doc_with_top_level(vec![])),
            None
        );
        let doc = doc_with_top_level(vec![
            ("plugins", Value::List(vec![])),
            ("runtime", Value::Dict(Dict::new())),
        ]);
        assert_eq!(effective_settings_shape_error(&doc), None);
    }

    fn interface_doc(spec_pairs: Vec<(&str, Value)>) -> Value {
        interface_doc_named("x", spec_pairs)
    }

    fn interface_doc_named(key: &str, spec_pairs: Vec<(&str, Value)>) -> Value {
        interface_doc_with_key(Value::Str(key.to_string()), spec_pairs)
    }

    /// Like [`interface_doc_named`], but *key* is the declared
    /// `interface.inputs` key's own [`Value`] directly -- a YAML/JSON
    /// mapping key need not be a string (`1:`/`yes:` parse as
    /// `Value::Int`/`Value::Bool`), and [`build_input_namespace`] keys
    /// its returned namespace by `Value` for exactly that reason.
    fn interface_doc_with_key(key: Value, spec_pairs: Vec<(&str, Value)>) -> Value {
        let mut spec = Dict::new();
        for (k, v) in spec_pairs {
            spec.insert(Value::Str(k.to_string()), v);
        }
        let mut inputs = Dict::new();
        inputs.insert(key, Value::Dict(spec));
        let mut interface = Dict::new();
        interface.insert(Value::Str("inputs".to_string()), Value::Dict(inputs));
        let mut dict = Dict::new();
        dict.insert(Value::Str("interface".to_string()), Value::Dict(interface));
        Value::Dict(dict)
    }

    fn no_inputs() -> CheckOptions {
        CheckOptions::default()
    }

    fn with_inputs(pairs: Vec<(&str, &str)>) -> CheckOptions {
        let mut options = CheckOptions::default();
        for (k, v) in pairs {
            options.inputs.insert(k.to_string(), v.to_string());
        }
        options
    }

    #[test]
    fn missing_required_input_with_no_default_is_an_error() {
        let doc = interface_doc(vec![
            ("type", Value::Str("string".to_string())),
            ("required", Value::Bool(true)),
        ]);
        assert_eq!(
            check_interface_inputs_error(&doc, &no_inputs()),
            Some("missing required input 'x' declared in orchestration interface.".to_string())
        );
    }

    #[test]
    fn unconvertible_default_reports_pythons_own_int_error_text() {
        let doc = interface_doc(vec![
            ("type", Value::Str("integer".to_string())),
            ("default", Value::Str("abc".to_string())),
        ]);
        assert_eq!(
            check_interface_inputs_error(&doc, &no_inputs()),
            Some(
                "input 'x' declared type 'integer' but 'abc' could not be converted: invalid \
                 literal for int() with base 10: 'abc'"
                    .to_string()
            )
        );
    }

    #[test]
    fn non_coercible_default_type_reports_got_the_actual_type() {
        let doc = interface_doc(vec![
            ("type", Value::Str("integer".to_string())),
            ("default", Value::List(vec![Value::from(1i64)])),
        ]);
        assert_eq!(
            check_interface_inputs_error(&doc, &no_inputs()),
            Some("input 'x' declared type 'integer' but got list.".to_string())
        );
    }

    #[test]
    fn optional_undefaulted_input_is_not_an_error() {
        let doc = interface_doc(vec![("type", Value::Str("string".to_string()))]);
        assert_eq!(check_interface_inputs_error(&doc, &no_inputs()), None);
    }

    #[test]
    fn matching_default_is_not_an_error() {
        let doc = interface_doc(vec![
            ("type", Value::Str("integer".to_string())),
            ("default", Value::from(3i64)),
        ]);
        assert_eq!(check_interface_inputs_error(&doc, &no_inputs()), None);
    }

    #[test]
    fn required_input_supplied_via_e_satisfies_it() {
        let doc = interface_doc(vec![
            ("type", Value::Str("string".to_string())),
            ("required", Value::Bool(true)),
        ]);
        assert_eq!(
            check_interface_inputs_error(&doc, &with_inputs(vec![("x", "hello")])),
            None
        );
    }

    #[test]
    fn provided_e_value_overrides_the_default() {
        let doc = interface_doc(vec![
            ("type", Value::Str("integer".to_string())),
            ("default", Value::from(3i64)),
        ]);
        // An invalid override proves the default was actually replaced,
        // not merely satisfied alongside it.
        assert_eq!(
            check_interface_inputs_error(&doc, &with_inputs(vec![("x", "abc")])),
            Some(
                "input 'x' declared type 'integer' but 'abc' could not be converted: invalid \
                 literal for int() with base 10: 'abc'"
                    .to_string()
            )
        );
    }

    #[test]
    fn integer_e_value_with_underscores_coerces_like_pythons_int() {
        let doc = interface_doc(vec![
            ("type", Value::Str("integer".to_string())),
            ("required", Value::Bool(true)),
        ]);
        assert_eq!(
            check_interface_inputs_error(&doc, &with_inputs(vec![("x", "1_000")])),
            None
        );
    }

    #[test]
    fn e_value_that_json_sniffs_to_the_wrong_type_reports_the_sniffed_type() {
        // `-e x=5.0` JSON-sniffs to a float before `check_interface_inputs`
        // ever sees it (`cli/app.py::_parse_env_vars`), so a declared
        // `integer` input rejects it as a float, not as unparsable text.
        let doc = interface_doc(vec![
            ("type", Value::Str("integer".to_string())),
            ("required", Value::Bool(true)),
        ]);
        assert_eq!(
            check_interface_inputs_error(&doc, &with_inputs(vec![("x", "5.0")])),
            Some("input 'x' declared type 'integer' but got float.".to_string())
        );
    }

    #[test]
    fn boolean_word_e_value_coerces() {
        let doc = interface_doc(vec![
            ("type", Value::Str("boolean".to_string())),
            ("required", Value::Bool(true)),
        ]);
        assert_eq!(
            check_interface_inputs_error(&doc, &with_inputs(vec![("x", "yes")])),
            None
        );
        assert_eq!(
            check_interface_inputs_error(&doc, &with_inputs(vec![("x", "nope")])),
            Some(
                "input 'x' declared type 'boolean' but 'nope' could not be converted: 'nope' is \
                 not a boolean"
                    .to_string()
            )
        );
    }

    #[test]
    fn boolean_word_that_json_sniffs_to_an_int_reports_the_sniffed_type() {
        // `-e x=1` JSON-sniffs to the int `1` before `check_interface_
        // inputs` ever sees it -- `1` is also one of `_TRUE_WORDS`, but
        // that word list is only consulted for text `_coerce` actually
        // receives, and an int never reaches `_coerce` at all.
        let doc = interface_doc(vec![
            ("type", Value::Str("boolean".to_string())),
            ("required", Value::Bool(true)),
        ]);
        assert_eq!(
            check_interface_inputs_error(&doc, &with_inputs(vec![("x", "1")])),
            Some("input 'x' declared type 'boolean' but got int.".to_string())
        );
    }

    #[test]
    fn number_word_that_json_sniffs_to_a_bool_reports_the_sniffed_type() {
        let doc = interface_doc(vec![
            ("type", Value::Str("number".to_string())),
            ("required", Value::Bool(true)),
        ]);
        assert_eq!(
            check_interface_inputs_error(&doc, &with_inputs(vec![("x", "true")])),
            Some("input 'x' declared type 'number' but got bool.".to_string())
        );
    }

    #[test]
    fn array_value_that_json_sniffs_to_an_object_reports_the_sniffed_type() {
        let doc = interface_doc(vec![
            ("type", Value::Str("array".to_string())),
            ("required", Value::Bool(true)),
        ]);
        assert_eq!(
            check_interface_inputs_error(&doc, &with_inputs(vec![("x", "{\"a\": 1}")])),
            Some("input 'x' declared type 'array' but got dict.".to_string())
        );
    }

    #[test]
    fn required_non_string_input_given_json_null_is_still_missing() {
        let doc = interface_doc(vec![
            ("type", Value::Str("integer".to_string())),
            ("required", Value::Bool(true)),
        ]);
        assert_eq!(
            check_interface_inputs_error(&doc, &with_inputs(vec![("x", "null")])),
            Some("missing required input 'x' declared in orchestration interface.".to_string())
        );
    }

    #[test]
    fn string_typed_e_value_keeps_its_exact_text_even_when_it_looks_like_json() {
        let doc = interface_doc(vec![("type", Value::Str("string".to_string()))]);
        // `1.50` JSON-sniffs to the float `1.5`, losing its trailing
        // zero -- the CLI restores the raw text for a declared `string`
        // input instead of accepting the JSON-sniffed value's `repr()`.
        assert_eq!(
            check_interface_inputs_error(&doc, &with_inputs(vec![("x", "1.50")])),
            None
        );
    }

    #[test]
    fn required_string_input_given_json_null_text_stays_present_only_because_of_the_restore() {
        // Without the restore, `-e x=null` JSON-sniffs to `None` before
        // `check_interface_inputs` ever sees it, which counts as absent
        // -- same as not passing `-e x` at all -- and a required,
        // undefaulted input would report missing. The restore puts the
        // literal text `"null"` back for a declared `string` input, so
        // it stays present instead.
        let doc = interface_doc(vec![
            ("type", Value::Str("string".to_string())),
            ("required", Value::Bool(true)),
        ]);
        assert_eq!(
            check_interface_inputs_error(&doc, &with_inputs(vec![("x", "null")])),
            None
        );
    }

    #[test]
    fn string_input_given_array_shaped_text_passes_only_because_of_the_restore() {
        // Without the restore, `-e x=[1]` JSON-sniffs to the list `[1]`
        // before `check_interface_inputs` ever sees it; a declared
        // `string` input rejects a list outright (`check_interface_
        // inputs.py`'s own final `raise`, past the int/float/bool-to-
        // string branch, which a list never matches). The restore puts
        // the literal text `"[1]"` back, which satisfies `type: string`
        // directly.
        let doc = interface_doc(vec![
            ("type", Value::Str("string".to_string())),
            ("required", Value::Bool(true)),
        ]);
        assert_eq!(
            check_interface_inputs_error(&doc, &with_inputs(vec![("x", "[1]")])),
            None
        );
    }

    #[test]
    fn undeclared_extra_e_input_is_allowed() {
        let doc = interface_doc(vec![("type", Value::Str("string".to_string()))]);
        assert_eq!(
            check_interface_inputs_error(&doc, &with_inputs(vec![("unrelated", "1")])),
            None
        );
    }

    #[test]
    fn underscore_prefixed_e_key_never_satisfies_a_declared_input_of_the_same_name() {
        // `core/state_ns.py::migrate_legacy_state` never lifts a
        // `_`-prefixed root key under `input` -- a document that
        // declares `_token` as a required input can't be satisfied by
        // `-e _token=...` at all.
        let doc = interface_doc_named(
            "_token",
            vec![
                ("type", Value::Str("string".to_string())),
                ("required", Value::Bool(true)),
            ],
        );
        let mut options = CheckOptions::default();
        options.inputs.insert("_token".to_string(), "x".to_string());
        assert_eq!(
            check_interface_inputs_error(&doc, &options),
            Some(
                "missing required input '_token' declared in orchestration interface.".to_string()
            )
        );
    }

    #[test]
    fn e_input_satisfies_a_required_input_via_the_input_namespace_key() {
        // `-e input={"name": "W"}` JSON-sniffs to a dict under the
        // literal key `input` -- `migrate_legacy_state` treats that key
        // as already namespaced and uses its value directly, rather
        // than lifting `input` itself as a declared input's own value.
        let doc = interface_doc(vec![
            ("type", Value::Str("string".to_string())),
            ("required", Value::Bool(true)),
        ]);
        let mut options = CheckOptions::default();
        options
            .inputs
            .insert("input".to_string(), "{\"x\": \"W\"}".to_string());
        assert_eq!(check_interface_inputs_error(&doc, &options), None);
    }

    #[test]
    fn e_input_non_dict_input_key_value_becomes_an_empty_namespace() {
        let doc = interface_doc(vec![
            ("type", Value::Str("string".to_string())),
            ("required", Value::Bool(true)),
        ]);
        let mut options = CheckOptions::default();
        options.inputs.insert("input".to_string(), "5".to_string());
        assert_eq!(
            check_interface_inputs_error(&doc, &options),
            Some("missing required input 'x' declared in orchestration interface.".to_string())
        );
    }

    #[test]
    fn e_input_key_present_means_no_other_e_key_is_lifted() {
        let doc = interface_doc(vec![
            ("type", Value::Str("string".to_string())),
            ("required", Value::Bool(true)),
        ]);
        let mut options = CheckOptions::default();
        options.inputs.insert("input".to_string(), "{}".to_string());
        options.inputs.insert("x".to_string(), "W".to_string());
        assert_eq!(
            check_interface_inputs_error(&doc, &options),
            Some("missing required input 'x' declared in orchestration interface.".to_string())
        );
    }

    #[test]
    fn declared_input_named_prime_can_never_be_satisfied_via_e() {
        // `prime` is a namespace name, so `migrate_legacy_state` never
        // lifts it under `input` either -- same as an underscore-prefixed
        // key.
        let doc = interface_doc_named(
            "prime",
            vec![
                ("type", Value::Str("integer".to_string())),
                ("required", Value::Bool(true)),
            ],
        );
        let mut options = CheckOptions::default();
        options.inputs.insert("prime".to_string(), "5".to_string());
        assert_eq!(
            check_interface_inputs_error(&doc, &options),
            Some("missing required input 'prime' declared in orchestration interface.".to_string())
        );
    }

    #[test]
    fn build_input_namespace_appends_a_missing_defaulted_key_at_the_end() {
        let doc = interface_doc(vec![
            ("type", Value::Str("integer".to_string())),
            ("default", Value::from(3i64)),
        ]);
        let mut options = CheckOptions::default();
        options.inputs.insert("other".to_string(), "hi".to_string());
        let namespace = build_input_namespace(&doc, &options).unwrap();
        // `other` was already in the namespace before the declared `x`
        // input's default is filled in -- a brand-new key is appended at
        // the end, matching a Python `dict`'s own insertion-order rule.
        assert_eq!(
            namespace.keys().cloned().collect::<Vec<_>>(),
            vec![vkey("other"), vkey("x")]
        );
        assert_eq!(namespace.get(&vkey("x")), Some(&Value::Int(3.into())));
    }

    #[test]
    fn build_input_namespace_drops_an_optional_null_key_entirely() {
        // A non-`string`-typed input gets no raw-text restore, so `-e
        // x=null` JSON-sniffs to the real `null` -- present but treated
        // the same as absent, and (with no `default:`, not `required`)
        // dropped outright.
        let doc = interface_doc(vec![("type", Value::Str("integer".to_string()))]);
        let namespace = build_input_namespace(&doc, &with_inputs(vec![("x", "null")])).unwrap();
        assert!(!namespace.contains_key(&vkey("x")));
    }

    #[test]
    fn build_input_namespace_keeps_a_present_null_keys_position_when_defaulted() {
        let doc = interface_doc(vec![
            ("type", Value::Str("integer".to_string())),
            ("default", Value::from(3i64)),
        ]);
        let mut options = CheckOptions::default();
        options.inputs.insert("x".to_string(), "null".to_string());
        options.inputs.insert("other".to_string(), "hi".to_string());
        let namespace = build_input_namespace(&doc, &options).unwrap();
        // `x` already held a (JSON-sniffed) `null` -- its *position* (first,
        // `-e` order) is kept even though the default overwrites its value,
        // unlike a key that didn't exist at all.
        assert_eq!(
            namespace.keys().cloned().collect::<Vec<_>>(),
            vec![vkey("x"), vkey("other")]
        );
        assert_eq!(namespace.get(&vkey("x")), Some(&Value::Int(3.into())));
    }

    #[test]
    fn build_input_namespace_stringifies_a_numeric_value_for_a_string_typed_input() {
        let doc = interface_doc(vec![("type", Value::Str("string".to_string()))]);
        let mut options = CheckOptions::default();
        options.inputs.insert("x".to_string(), "10".to_string());
        let namespace = build_input_namespace(&doc, &options).unwrap();
        // `-e x=10` JSON-sniffs to the int `10`; a `string`-typed `x`
        // converts it back to text with `json.dumps`, not `py_str` (no
        // capital-vs-lowercase surprise for a bool, even though this case
        // is an int).
        assert_eq!(
            namespace.get(&vkey("x")),
            Some(&Value::Str("10".to_string()))
        );
    }

    #[test]
    fn build_input_namespace_coerces_a_string_e_value_to_its_declared_type() {
        let doc = interface_doc(vec![("type", Value::Str("integer".to_string()))]);
        let namespace = build_input_namespace(&doc, &with_inputs(vec![("x", "5")])).unwrap();
        assert_eq!(namespace.get(&vkey("x")), Some(&Value::Int(5.into())));
    }

    #[test]
    fn build_input_namespace_defaults_a_non_string_declared_key_under_its_own_literal_value() {
        // `1:` parses as `Value::Int(1)`, not the string `"1"` -- its
        // own `default:` must land under that exact literal key, the
        // same key Python's own `inputs[key] = default` would write to
        // (issue #432).
        let doc = interface_doc_with_key(
            Value::Int(1.into()),
            vec![
                ("type", Value::Str("integer".to_string())),
                ("default", Value::from(3i64)),
            ],
        );
        let namespace = build_input_namespace(&doc, &no_inputs()).unwrap();
        assert_eq!(
            namespace.get(&Value::Int(1.into())),
            Some(&Value::Int(3.into()))
        );
        assert!(!namespace.contains_key(&vkey("1")));
    }

    #[test]
    fn build_input_namespace_passes_through_unchanged_with_no_declared_interface() {
        let doc = doc_with_top_level(vec![]);
        let mut options = CheckOptions::default();
        options.inputs.insert("x".to_string(), "hi".to_string());
        let namespace = build_input_namespace(&doc, &options).unwrap();
        assert_eq!(
            namespace.get(&vkey("x")),
            Some(&Value::Str("hi".to_string()))
        );
    }

    /// Issue #495: a loaded `--profile`'s own `inputs:` is a
    /// base layer under `-e` -- the profile key establishes its own
    /// position, an `-e` value for the same key wins but keeps that
    /// position, and an `-e`-only key follows every profile key.
    #[test]
    fn profile_inputs_are_a_base_layer_under_e_values() {
        let doc = doc_with_top_level(vec![]);
        let mut options = CheckOptions::default();
        options
            .profile_inputs
            .insert("a".to_string(), Value::from("profile-a"));
        options
            .profile_inputs
            .insert("b".to_string(), Value::from("profile-b"));
        options.inputs.insert("b".to_string(), "cli-b".to_string());
        options.inputs.insert("c".to_string(), "cli-c".to_string());
        let namespace = build_input_namespace(&doc, &options).unwrap();
        assert_eq!(
            namespace.keys().map(Value::py_str).collect::<Vec<_>>(),
            vec!["a", "b", "c"]
        );
        assert_eq!(namespace.get(&vkey("a")), Some(&Value::from("profile-a")));
        assert_eq!(namespace.get(&vkey("b")), Some(&Value::from("cli-b")));
        assert_eq!(namespace.get(&vkey("c")), Some(&Value::from("cli-c")));
    }

    /// Two declared inputs, processed in order (issue #431, PR #441):
    /// the first one ever defaulted/coerced keeps
    /// that mutation even though the second one -- absent, `required`,
    /// no `default:` -- fails, exactly as `check_interface_inputs`'s
    /// own eager, mutate-as-you-go Python loop leaves `state["input"]`
    /// when it raises partway through. The strict function still
    /// reports the same error it always has.
    #[test]
    fn build_input_namespace_best_effort_keeps_a_mutation_made_before_the_failing_key() {
        let mut a_spec = Dict::new();
        a_spec.insert(Value::Str("type".to_string()), Value::from("integer"));
        a_spec.insert(Value::Str("default".to_string()), Value::from(3i64));
        let mut b_spec = Dict::new();
        b_spec.insert(Value::Str("type".to_string()), Value::from("string"));
        b_spec.insert(Value::Str("required".to_string()), Value::Bool(true));
        let mut inputs = Dict::new();
        inputs.insert(Value::Str("a".to_string()), Value::Dict(a_spec));
        inputs.insert(Value::Str("b".to_string()), Value::Dict(b_spec));
        let mut interface = Dict::new();
        interface.insert(Value::Str("inputs".to_string()), Value::Dict(inputs));
        let mut dict = Dict::new();
        dict.insert(Value::Str("interface".to_string()), Value::Dict(interface));
        let doc = Value::Dict(dict);
        let options = no_inputs();

        let err = build_input_namespace(&doc, &options).unwrap_err();
        assert_eq!(
            err,
            "missing required input 'b' declared in orchestration interface."
        );

        let partial = build_input_namespace_best_effort(&doc, &options);
        assert_eq!(partial.get(&vkey("a")), Some(&Value::Int(3.into())));
        assert!(!partial.contains_key(&vkey("b")));
    }

    #[test]
    fn build_input_namespace_best_effort_matches_the_strict_result_on_success() {
        let doc = interface_doc(vec![("type", Value::Str("integer".to_string()))]);
        let options = with_inputs(vec![("x", "5")]);
        assert_eq!(
            build_input_namespace_best_effort(&doc, &options),
            build_input_namespace(&doc, &options).unwrap()
        );
    }

    #[test]
    fn prepare_document_reports_the_same_error_check_for_run_does() {
        let dir = std::env::temp_dir().join(format!(
            "electricity-pipeline-phases-test-missing-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let doc_path = dir.join("missing.yml");

        let prepared = prepare_document(&doc_path, &CheckOptions::default());
        let whole = check_for_run(&doc_path, &CheckOptions::default());
        assert_eq!(prepared.err(), whole.err());

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_three_phases_compose_to_the_same_result_as_check_for_run() {
        let dir = std::env::temp_dir().join(format!(
            "electricity-pipeline-phases-test-ok-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let doc_path = dir.join("doc.yml");
        std::fs::write(
            &doc_path,
            "interface:\n  inputs:\n    name:\n      type: string\n      default: World\n\
             effects:\n  - type: tool\n    name: fetch\n    provider: json\n    params:\n      mode: parse\n",
        )
        .unwrap();
        let options = CheckOptions::default();

        let loaded = prepare_document(&doc_path, &options).unwrap();
        let effective_runtime = merged_runtime_block(&options, &loaded.document);
        let namespace = pre_state_checks(&loaded, &options, effective_runtime.as_ref()).unwrap();
        assert_eq!(
            namespace.get(&vkey("name")),
            Some(&Value::Str("World".to_string()))
        );
        let program = post_state_checks(&loaded, effective_runtime.as_ref()).unwrap();

        let whole = check_for_run(&doc_path, &options).unwrap();
        assert_eq!(
            program.document.unwrap().digest,
            whole.document.unwrap().digest
        );

        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// `check_for_run`'s own `enter()` (#405): the document load inside
    /// `prepare_document` and the digest `post_state_checks` computes
    /// afterward both read the same path -- a cache shared across the
    /// whole call means it's read from disk exactly once, same as
    /// `crate::file_cache`'s own doc comment names `check_for_run` as
    /// one of its two callers. Catches a regression that removes this
    /// call's own `enter()` directly -- not just a change to the cache
    /// module itself, which every test above already exercises without
    /// going through `check_for_run` at all.
    #[test]
    fn check_for_run_reads_the_document_from_disk_exactly_once() {
        let dir = std::env::temp_dir().join(format!(
            "electricity-pipeline-check-for-run-reads-once-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let doc_path = electricity_platform::paths::canonical(&dir)
            .unwrap()
            .join("doc.yml");
        std::fs::write(
            &doc_path,
            "effects:\n  - type: tool\n    name: s\n    provider: uuid\n",
        )
        .unwrap();

        crate::file_cache::reset_read_counts();
        let result = check_for_run(&doc_path, &CheckOptions::default());
        assert!(result.is_ok(), "{:?}", result.err());
        assert_eq!(crate::file_cache::read_count(&doc_path), 1);

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn pre_state_checks_reports_a_concurrency_config_error_before_post_state_checks_runs() {
        let dir = std::env::temp_dir().join(format!(
            "electricity-pipeline-phases-test-concurrency-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let doc_path = dir.join("doc.yml");
        std::fs::write(&doc_path, "runtime:\n  max_concurrency: -1\neffects: []\n").unwrap();
        let options = CheckOptions::default();

        let loaded = prepare_document(&doc_path, &options).unwrap();
        let effective_runtime = merged_runtime_block(&options, &loaded.document);
        let err = pre_state_checks(&loaded, &options, effective_runtime.as_ref()).unwrap_err();
        assert!(
            err.to_string()
                .contains("Invalid runtime concurrency configuration")
        );

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn check_for_run_fills_document_digest_as_some_not_an_empty_string() {
        let dir = std::env::temp_dir().join(format!(
            "electricity-pipeline-digest-test-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let doc_path = dir.join("doc.yml");
        std::fs::write(&doc_path, "effects: []\n").unwrap();

        let program = check_for_run(&doc_path, &CheckOptions::default()).unwrap();
        let digest = program.document.unwrap().digest;
        // Not `unwrap_or_default()`'s old `Some("")` -- a real digest, and
        // never an empty string standing in for "unknown".
        assert!(matches!(digest, Some(ref d) if !d.is_empty()));

        std::fs::remove_dir_all(&dir).unwrap();
    }
}
