//! `structural_errors`/`unknown_key_warnings`, porting
//! `core/document_check.py`'s structural pass: near-miss unknown keys
//! ([`crate::difflib`]), JSON Schema through [`crate::schema_instance`],
//! `group:` placement, and `interface.inputs` checks.
//!
//! [`schema_errors`]' own text and order are Circuitry's own (issue
//! #528) through `electricity_schema::orchestration_errors`'s own
//! engine path, whenever that path can stand as sole authority and
//! agrees with the `jsonschema`-crate fallback on accept/reject -- see
//! that function's own doc comment.

use crate::difflib;
use crate::finding::{Code, Correction, Finding, messages};
use crate::schema_instance::to_schema_instance;
use electricity_schema::{SchemaError, SchemaRule};
use electricity_value::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

/// `core/document_check.py::_LEAF_EFFECT_TYPES`.
const LEAF_EFFECT_TYPES: [&str; 2] = ["tool", "prompt"];

/// `core/document_check.py::_EFFECT_DEFS`: effect type -> the schema
/// definition listing its keys.
const EFFECT_DEFS: [(&str, &str); 10] = [
    ("prompt", "PromptEffect"),
    ("dynamic", "DynamicEffect"),
    ("if", "ConditionalEffect"),
    ("conditional", "ConditionalEffect"),
    ("loop", "LoopEffect"),
    ("reflector", "ReflectorEffect"),
    ("tool", "ToolEffect"),
    ("use", "UseEffect"),
    ("yield", "YieldEffect"),
    ("report", "ReportEffect"),
];

/// `core/document_check.py::_LEGACY_CONTAINER_KEYS`.
const LEGACY_CONTAINER_KEYS: [&str; 2] = ["steps", "strategy"];

/// `core/document_check.py::_EXTRA_TOP_LEVEL_KEYS`.
const EXTRA_TOP_LEVEL_KEYS: [&str; 4] = ["runtime", "plugins", "steps", "strategy"];

/// `core/document_check.py::_TOP_LEVEL_LABEL_ERROR`: a top-level
/// `label:` is refused, since the orchestration's own `name:` is the
/// run's label (#908). An effect's own `label:` (#861) is unrelated.
const TOP_LEVEL_LABEL_ERROR: &str = "top level: key 'label' is now 'name' — use name: instead.";

/// How a sentence names the document itself.
const TOP_LEVEL: &str = "top level";

/// `core/document_check.py::_MISTAKEN_FOR`.
const MISTAKEN_FOR: [(&str, &str); 1] = [("adapter", "provider")];

/// `core/document_check.py::_CHILD_KEYS`.
const CHILD_KEYS: [&str; 6] = ["effects", "steps", "then", "else", "body", "finally"];

/// `core/interface_inputs.py::_TYPE_NAMES`.
pub(crate) const INTERFACE_TYPE_NAMES: [&str; 6] =
    ["string", "number", "integer", "boolean", "array", "object"];

fn known_effect_keys(effect_type: &str) -> BTreeSet<String> {
    let def_name = EFFECT_DEFS
        .iter()
        .find(|(name, _)| *name == effect_type)
        .map(|(_, def)| *def)
        .expect("caller already checked effect_type is in EFFECT_DEFS");
    let mut keys = electricity_schema::orchestration_def_properties(def_name)
        .unwrap_or_else(|| panic!("bundled schema has no $defs.{def_name}"));
    if effect_type == "dynamic" || effect_type == "reflector" {
        keys.extend(LEGACY_CONTAINER_KEYS.iter().map(|s| s.to_string()));
    }
    keys
}

static TOP_LEVEL_KNOWN_KEYS: LazyLock<BTreeSet<String>> = LazyLock::new(|| {
    let mut keys = electricity_schema::orchestration_top_level_properties();
    keys.extend(EXTRA_TOP_LEVEL_KEYS.iter().map(|s| s.to_string()));
    keys
});

/// `core/document_check.py::near_miss`: the known key *key* was
/// probably meant to be, or `None`.
pub(crate) fn near_miss(key: &str, known: &BTreeSet<String>) -> Option<String> {
    let normalized = key.trim().to_lowercase().replace('-', "_");
    if known.contains(&normalized) {
        return Some(normalized);
    }
    if let Some((_, mistaken_for)) = MISTAKEN_FOR.iter().find(|(k, _)| *k == normalized) {
        if known.contains(*mistaken_for) {
            return Some(mistaken_for.to_string());
        }
    }
    let sorted: Vec<String> = known.iter().cloned().collect(); // BTreeSet already sorts ascending.
    difflib::get_close_match(&normalized, &sorted, 0.8).map(|s| s.to_string())
}

/// `core/document_check.py::close_names`: those of *known* that *name* may be
/// a misspelling of, the closest first and three at most.
pub(crate) fn close_names(name: &str, known: &BTreeSet<String>) -> Vec<String> {
    let normalized = name.trim().to_lowercase().replace('-', "_");
    if known.contains(&normalized) {
        return vec![normalized];
    }
    let sorted: Vec<String> = known.iter().cloned().collect();
    let close = difflib::get_close_matches(&normalized, &sorted, 3, 0.8);
    close.into_iter().map(str::to_string).collect()
}

/// `core/document_check.py::only_close_name`: the one of *known* that *name*
/// is a misspelling of, if no other is close as well.
pub(crate) fn only_close_name(name: &str, known: &BTreeSet<String>) -> Option<String> {
    let mut close = close_names(name, known);
    if close.len() == 1 { close.pop() } else { None }
}

/// `type(x).__name__` -- the *unqualified* class name Python's own
/// `__name__` attribute gives, unlike [`Value::type_name`] (shared
/// across crates for other purposes, e.g. a comparison-type error),
/// which spells a date/datetime's own name as `"datetime.date"`/
/// `"datetime.datetime"` -- the module-qualified form `__name__` never
/// produces. `pub` (issue #448's decision 6; issue #521): `electricity-
/// tools::validate_yaml`'s own type-name error texts (`core/document_
/// check.py`'s own `type(parsed).__name__`) share this exact mapping
/// rather than keeping a second copy.
pub fn py_class_name(value: &Value) -> &'static str {
    match value {
        Value::Date(_) => "date",
        Value::DateTime(..) => "datetime",
        other => other.type_name(),
    }
}

/// `str(key)` as `document_check.py`'s `report()` renders it: `repr(key)`
/// for a string key, or `f"{key!r} (YAML read the unquoted key as a
/// {type(key).__name__})"` for anything else.
fn key_label(key: &Value) -> String {
    match key {
        Value::Str(_) => key.py_repr(),
        other => format!(
            "{} (YAML read the unquoted key as a {})",
            other.py_repr(),
            py_class_name(other)
        ),
    }
}

/// One entry of `_unknown_keys`'s `report()`: appends to *errors* when
/// *key* is a near miss of a known key, to *warnings* otherwise.
fn report_unknown_key(
    key: &Value,
    known: &BTreeSet<String>,
    where_: &str,
    owner: &str,
    errors: &mut Vec<Finding>,
    warnings: &mut Vec<Finding>,
) {
    let path = if where_ == TOP_LEVEL { "" } else { where_ };
    let place = Finding {
        code: Code::UnknownKey,
        path: path.to_string(),
        key: key.as_str().map(str::to_string),
        ..Finding::default()
    };
    let label = key_label(key);
    let near = match key.as_str() {
        Some(s) => near_miss(s, known),
        None => None,
    };
    match near {
        Some(matched) => errors.push(Finding {
            message: format!(
                "{where_}: unknown key {label} on {owner} — did you mean '{matched}'? \
                 As written it is ignored."
            ),
            fix: Some(Correction::Rename(matched)),
            ..place
        }),
        None => {
            let known_sorted: Vec<&String> = known.iter().collect();
            let known_list = known_sorted
                .iter()
                .map(|s| s.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            warnings.push(Finding {
                message: format!(
                    "{where_}: unknown key {label} on {owner} is ignored. Known keys: {known_list}."
                ),
                ..place
            });
        }
    }
}

/// `effect.get("type")`, normalized the way `_unknown_keys`'s/`group_
/// field_errors`'s walk both normalize it: a `str`, stripped and
/// lowercased, or `""` for anything else (including a missing `type`).
fn effect_type_of(effect: &Value) -> String {
    effect
        .as_dict()
        .and_then(|d| d.get(&Value::Str("type".to_string())))
        .and_then(Value::as_str)
        .map(|s| s.trim().to_lowercase())
        .unwrap_or_default()
}

fn is_known_effect_type(effect_type: &str) -> bool {
    EFFECT_DEFS.iter().any(|(name, _)| *name == effect_type)
}

/// `orch.get("effects")`, falling back to `orch.get("steps")` only when
/// `effects` is *absent or `None`* (`document_check.py`'s `effects if
/// effects is not None else orch.get("steps")`) -- an explicit
/// `effects:` (YAML's bare key with nothing after it, or a JSON `null`)
/// is `None`, not merely absent, and must fall back the same way;
/// `effects: []` must not, since `[]` is not `None`.
fn effects_or_steps(dict: &electricity_value::Dict) -> Option<&Value> {
    match dict.get(&Value::Str("effects".to_string())) {
        None | Some(Value::None) => dict.get(&Value::Str("steps".to_string())),
        some => some,
    }
}

fn walk_unknown_keys(
    effects: Option<&Value>,
    path: &str,
    errors: &mut Vec<Finding>,
    warnings: &mut Vec<Finding>,
) {
    let Some(Value::List(items)) = effects else {
        return;
    };
    for (index, effect) in items.iter().enumerate() {
        let Some(dict) = effect.as_dict() else {
            continue;
        };
        let here = format!("{path}[{index}]");
        let effect_type = effect_type_of(effect);
        if is_known_effect_type(&effect_type) {
            let known = known_effect_keys(&effect_type);
            for key in dict.keys() {
                let key_str = key.as_str();
                let is_known = key_str.is_some_and(|s| known.contains(s));
                if !is_known {
                    report_unknown_key(
                        key,
                        &known,
                        &here,
                        &format!("a '{effect_type}' effect"),
                        errors,
                        warnings,
                    );
                }
            }
        }
        if dict.get(&Value::Str("type".to_string())).is_none() {
            // Without its type nothing else is known about the step.
            let only_type = BTreeSet::from(["type".to_string()]);
            for key in dict.keys() {
                if key
                    .as_str()
                    .is_some_and(|key| near_miss(key, &only_type).is_some())
                {
                    report_unknown_key(key, &only_type, &here, "an effect", errors, warnings);
                }
            }
        }
        for child_key in CHILD_KEYS {
            walk_unknown_keys(
                dict.get(&Value::Str(child_key.to_string())),
                &format!("{here}.{child_key}"),
                errors,
                warnings,
            );
        }
    }
}

/// The errors and the warnings about keys nothing reads, in one walk.
pub(crate) fn unknown_keys(document: &Value) -> (Vec<Finding>, Vec<Finding>) {
    let mut errors = Vec::new();
    let mut warnings = Vec::new();
    let Some(dict) = document.as_dict() else {
        return (errors, warnings);
    };

    for key in dict.keys() {
        let key_str = key.as_str();
        // Compared the way a near miss is, so `Label:` or `LABEL:` is refused too.
        if key_str.is_some_and(|s| s.trim().to_lowercase().replace('-', "_") == "label") {
            let key = key_str.unwrap_or_default();
            errors.push(
                Finding::at("", Code::RenamedKey, TOP_LEVEL_LABEL_ERROR.to_string())
                    .with_key(key)
                    .with_fix(Correction::Rename("name".to_string())),
            );
            continue;
        }
        let is_known = key_str.is_some_and(|s| TOP_LEVEL_KNOWN_KEYS.contains(s));
        if !is_known {
            report_unknown_key(
                key,
                &TOP_LEVEL_KNOWN_KEYS,
                TOP_LEVEL,
                "the document",
                &mut errors,
                &mut warnings,
            );
        }
    }

    let effects = effects_or_steps(dict);
    walk_unknown_keys(effects, "effects", &mut errors, &mut warnings);
    walk_unknown_keys(
        dict.get(&Value::Str("finally".to_string())),
        "finally",
        &mut errors,
        &mut warnings,
    );

    (errors, warnings)
}

/// `core/document_check.py::unknown_key_errors`.
pub fn unknown_key_errors(document: &Value) -> Vec<String> {
    messages(unknown_keys(document).0)
}

/// `core/document_check.py::unknown_key_warnings`.
pub fn unknown_key_warnings(document: &Value) -> Vec<String> {
    messages(unknown_keys(document).1)
}

/// `core/document_check.py::schema_errors`, text and order included --
/// see `electricity_schema::orchestration_errors`'s own doc comment for
/// how.
pub fn schema_errors(document: &Value) -> Vec<String> {
    messages(schema_findings(document, &[]))
}

/// *misspelled* are the keys that [`unknown_keys`] named. What only follows
/// from one of them, or from one found here, is left out.
fn schema_findings(document: &Value, misspelled: &[Finding]) -> Vec<Finding> {
    let instance = to_schema_instance(document);
    let mut found: Vec<(SchemaRule, Finding)> = Vec::new();
    for err in electricity_schema::orchestration_errors(document, &instance) {
        // The slips that keep a value from being one of the alternatives it may
        // be say more than that it is none of them.
        let mut slips: Vec<(SchemaRule, Finding)> = Vec::new();
        for slip in &err.alternatives {
            let finding = schema_finding(slip);
            let is_new = slips
                .iter()
                .all(|(_, other)| other.message != finding.message);
            if finding.fix.is_some() && is_new {
                slips.push((slip.rule.clone(), finding));
            }
        }
        if slips.is_empty() {
            let finding = schema_finding(&err);
            slips.push((err.rule, finding));
        }
        found.append(&mut slips);
    }
    let named = renamed_keys(misspelled.iter());
    let renamed = renamed_keys(
        misspelled
            .iter()
            .chain(found.iter().map(|(_, finding)| finding)),
    );
    let follows: Vec<bool> = found
        .iter()
        .map(|(rule, finding)| follows_from_a_slip(rule, &finding.path, &named, &renamed))
        .collect();
    let kept = found
        .into_iter()
        .zip(follows)
        .filter(|(_, follows)| !follows);
    kept.map(|((_, finding), _)| finding).collect()
}

/// `core/document_check.py::_describe_schema_error`.
fn schema_finding(err: &SchemaError) -> Finding {
    let path = if err.location == TOP_LEVEL {
        ""
    } else {
        &err.location
    };
    let code = match &err.rule {
        SchemaRule::AdditionalProperties { .. } => Code::UnknownKey,
        SchemaRule::Required(_) => Code::MissingKey,
        SchemaRule::Type => Code::WrongType,
        SchemaRule::ExclusiveKeys { .. } => Code::ConflictingKeys,
        SchemaRule::Enum { .. } if path.ends_with("].type") => Code::UnknownType,
        SchemaRule::Enum { .. } | SchemaRule::Other => Code::InvalidValue,
    };
    // `_meant`: the allowed value, or the known key, that is a slip away.
    let (key, fix) = match &err.rule {
        SchemaRule::AdditionalProperties { unexpected, known } => {
            let key = unexpected.first().cloned().flatten();
            let known: BTreeSet<String> = known.iter().cloned().collect();
            let meant = match &key {
                Some(key) if unexpected.len() == 1 => near_miss(key, &known),
                _ => None,
            };
            (key, meant.map(Correction::Rename))
        }
        SchemaRule::Enum {
            value: Some(value),
            allowed,
        } => {
            let allowed: BTreeSet<String> = allowed.iter().cloned().collect();
            (
                None,
                only_close_name(value, &allowed).map(Correction::Replace),
            )
        }
        _ => (None, None),
    };
    let mut message = err.describe();
    if let Some(Correction::Rename(meant) | Correction::Replace(meant)) = &fix {
        message.push_str(&format!(" — did you mean '{meant}'?"));
    }
    Finding {
        key,
        fix,
        ..Finding::at(path, code, message)
    }
}

/// The misspelled keys that findings name, by the path of their mapping, each
/// with the key that was meant.
type RenamedKeys<'a> = BTreeMap<&'a str, BTreeMap<&'a str, &'a str>>;

fn renamed_keys<'a>(findings: impl Iterator<Item = &'a Finding>) -> RenamedKeys<'a> {
    let mut renamed = RenamedKeys::new();
    for finding in findings {
        if let (Some(key), Some(Correction::Rename(meant))) = (&finding.key, &finding.fix) {
            let slips = renamed.entry(&finding.path).or_default();
            slips.insert(key, meant);
        }
    }
    renamed
}

/// `core/document_check.py::_follows_from_a_slip`: whether a problem goes away
/// once the misspelled keys of its mapping are put right. *named* are those
/// that have a sentence of their own already.
fn follows_from_a_slip(
    rule: &SchemaRule,
    path: &str,
    named: &RenamedKeys<'_>,
    renamed: &RenamedKeys<'_>,
) -> bool {
    let is_named = |key: &Option<String>| {
        let slips = named.get(path);
        key.as_deref()
            .is_some_and(|key| slips.is_some_and(|slips| slips.contains_key(key)))
    };
    let Some(slips) = renamed.get(path) else {
        return false;
    };
    let meant = |key: &str| slips.values().any(|meant| *meant == key);
    match rule {
        SchemaRule::AdditionalProperties { unexpected, .. } => unexpected.iter().all(is_named),
        SchemaRule::Required(key) => meant(key),
        SchemaRule::ExclusiveKeys { present, ways } => {
            let is_there = |key: &String| present.contains(key) || meant(key);
            ways.iter().filter(|way| way.iter().all(is_there)).count() == 1
        }
        _ => false,
    }
}

/// `core/document_check.py::group_field_errors`.
pub fn group_field_errors(document: &Value) -> Vec<String> {
    messages(group_field_findings(document))
}

fn group_field_findings(document: &Value) -> Vec<Finding> {
    let mut errors = Vec::new();
    let Some(dict) = document.as_dict() else {
        return errors;
    };
    let effects = effects_or_steps(dict);
    walk_group_fields(effects, "effects", &mut errors);
    walk_group_fields(
        dict.get(&Value::Str("finally".to_string())),
        "finally",
        &mut errors,
    );
    errors
}

fn walk_group_fields(effects: Option<&Value>, path: &str, errors: &mut Vec<Finding>) {
    let Some(Value::List(items)) = effects else {
        return;
    };
    for (index, effect) in items.iter().enumerate() {
        let Some(dict) = effect.as_dict() else {
            continue;
        };
        let here = format!("{path}[{index}]");
        let effect_type = effect_type_of(effect);
        if dict.contains_key(&Value::Str("group".to_string()))
            && is_known_effect_type(&effect_type)
            && !LEAF_EFFECT_TYPES.contains(&effect_type.as_str())
        {
            let message = format!(
                "{here}: 'group' is only allowed on tool/prompt effects (it names a \
                 concurrency-group slot a leaf effect holds at dispatch) — found on a \
                 '{effect_type}' effect."
            );
            errors.push(Finding::at(&here, Code::MisplacedKey, message).with_key("group"));
        }
        for child_key in CHILD_KEYS {
            walk_group_fields(
                dict.get(&Value::Str(child_key.to_string())),
                &format!("{here}.{child_key}"),
                errors,
            );
        }
    }
}

/// `core/interface_inputs.py::_matches_type`.
pub(crate) fn matches_type(value: &Value, declared_type: &str) -> bool {
    match declared_type {
        "string" => matches!(value, Value::Str(_)),
        "number" => matches!(value, Value::Int(_) | Value::Float(_)),
        "integer" => matches!(value, Value::Int(_)),
        "boolean" => matches!(value, Value::Bool(_)),
        "array" => matches!(value, Value::List(_)),
        "object" => matches!(value, Value::Dict(_)),
        _ => true,
    }
}

fn iface_inputs(document: &Value) -> Option<&electricity_value::Dict> {
    document
        .as_dict()?
        .get(&Value::Str("interface".to_string()))?
        .as_dict()?
        .get(&Value::Str("inputs".to_string()))?
        .as_dict()
}

/// `core/document_check.py::interface_unknown_type_errors`.
pub fn interface_unknown_type_errors(document: &Value) -> Vec<String> {
    messages(interface_unknown_type_findings(document))
}

fn interface_unknown_type_findings(document: &Value) -> Vec<Finding> {
    let mut errors = Vec::new();
    let Some(inputs) = iface_inputs(document) else {
        return errors;
    };
    let allowed = INTERFACE_TYPE_NAMES.join(", ");
    for (key, spec) in inputs {
        let Some(spec_dict) = spec.as_dict() else {
            continue;
        };
        let Some(declared_type) = spec_dict.get(&Value::Str("type".to_string())) else {
            continue;
        };
        if let Value::Str(type_name) = declared_type {
            if INTERFACE_TYPE_NAMES.contains(&type_name.as_str()) {
                continue;
            }
        }
        let known = INTERFACE_TYPE_NAMES.map(str::to_string).into();
        let meant = declared_type
            .as_str()
            .and_then(|name| only_close_name(name, &known));
        let hint = match &meant {
            Some(meant) => format!(" Did you mean '{meant}'?"),
            None => String::new(),
        };
        let message = format!(
            "interface.inputs.{}.type: {} is not a recognized type — expected one of {allowed}.{hint}",
            key.py_str(),
            declared_type.py_repr(),
        );
        let path = format!("interface.inputs.{}", key.py_str());
        errors.push(Finding {
            fix: meant.map(Correction::Replace),
            ..Finding::at(path, Code::InvalidValue, message).with_key("type")
        });
    }
    errors
}

/// `core/document_check.py::_unquote_hint`.
fn unquote_hint(value: &str, declared_type: &str) -> String {
    let coerced = match electricity_yaml::load_yaml(value) {
        Ok(v) => v,
        Err(_) => return String::new(),
    };
    if !matches_type(&coerced, declared_type) {
        return String::new();
    }
    format!(" — quoting it makes it a string; remove the quotes to declare it as {declared_type}")
}

/// `core/document_check.py::interface_default_type_errors`.
pub fn interface_default_type_errors(document: &Value) -> Vec<String> {
    messages(interface_default_type_findings(document))
}

fn interface_default_type_findings(document: &Value) -> Vec<Finding> {
    let mut errors = Vec::new();
    let Some(inputs) = iface_inputs(document) else {
        return errors;
    };
    for (key, spec) in inputs {
        let Some(spec_dict) = spec.as_dict() else {
            continue;
        };
        let Some(default_value) = spec_dict.get(&Value::Str("default".to_string())) else {
            continue;
        };
        let declared_type = match spec_dict.get(&Value::Str("type".to_string())) {
            Some(Value::Str(s)) if INTERFACE_TYPE_NAMES.contains(&s.as_str()) => s.as_str(),
            _ => continue,
        };
        if matches_type(default_value, declared_type) {
            continue;
        }
        let hint = match default_value {
            Value::Str(s) => unquote_hint(s, declared_type),
            _ => String::new(),
        };
        let message = format!(
            "interface.inputs.{}.default: declared type '{}' but {} is {}{hint}.",
            key.py_str(),
            declared_type,
            default_value.py_repr(),
            py_class_name(default_value),
        );
        let path = format!("interface.inputs.{}", key.py_str());
        errors.push(Finding::at(path, Code::WrongType, message).with_key("default"));
    }
    errors
}

/// `core/document_check.py::structural_errors`: near-miss unknown keys
/// first (the likelier cause), then schema errors, then `group:`
/// placement, then an `interface.inputs` unrecognized type, then a
/// default that doesn't match its (recognized) type.
pub fn structural_errors(document: &Value) -> Vec<String> {
    let (errors, _) = unknown_keys(document);
    messages(structural_findings(document, errors))
}

/// [`structural_errors`], each with its place. *errors* are
/// [`unknown_keys`]'s own, which a check has already.
pub(crate) fn structural_findings(document: &Value, mut errors: Vec<Finding>) -> Vec<Finding> {
    let schema = schema_findings(document, &errors);
    errors.extend(schema);
    errors.extend(group_field_findings(document));
    errors.extend(interface_unknown_type_findings(document));
    errors.extend(interface_default_type_findings(document));
    errors
}

#[cfg(test)]
mod tests {
    use super::*;
    use electricity_value::Dict;

    fn doc_with_effects(effects: Vec<Value>) -> Value {
        let mut dict = Dict::new();
        dict.insert(Value::Str("effects".to_string()), Value::List(effects));
        Value::Dict(dict)
    }

    fn effect(pairs: Vec<(&str, Value)>) -> Value {
        let mut dict = Dict::new();
        for (k, v) in pairs {
            dict.insert(Value::Str(k.to_string()), v);
        }
        Value::Dict(dict)
    }

    #[test]
    fn misspelled_while_is_an_error_naming_the_key() {
        let doc = doc_with_effects(vec![effect(vec![
            ("type", Value::Str("loop".to_string())),
            ("name", Value::Str("poll".to_string())),
            ("whlie", Value::Dict(Dict::new())),
            ("body", Value::List(vec![])),
        ])]);
        let errors = unknown_key_errors(&doc);
        assert_eq!(errors.len(), 1);
        assert!(
            errors[0].contains(
                "effects[0]: unknown key 'whlie' on a 'loop' effect — did you mean 'while'?"
            ),
            "{errors:?}"
        );
    }

    #[test]
    fn unrelated_unknown_key_is_a_warning_not_an_error() {
        let doc = doc_with_effects(vec![effect(vec![
            ("type", Value::Str("tool".to_string())),
            ("name", Value::Str("t".to_string())),
            ("provider", Value::Str("json".to_string())),
            ("params", Value::Dict(Dict::new())),
            ("owner", Value::Str("ops".to_string())),
        ])]);
        assert_eq!(unknown_key_errors(&doc), Vec::<String>::new());
        let warnings = unknown_key_warnings(&doc);
        assert_eq!(warnings.len(), 1);
        assert!(
            warnings[0].contains("effects[0]: unknown key 'owner' on a 'tool' effect is ignored")
        );
    }

    #[test]
    fn unquoted_yaml_boolean_key_is_reported_as_such() {
        let mut inner = Dict::new();
        inner.insert(
            Value::Str("type".to_string()),
            Value::Str("tool".to_string()),
        );
        inner.insert(Value::Str("name".to_string()), Value::Str("t".to_string()));
        inner.insert(
            Value::Str("provider".to_string()),
            Value::Str("json".to_string()),
        );
        inner.insert(Value::Str("params".to_string()), Value::Dict(Dict::new()));
        inner.insert(Value::Bool(true), Value::Str("x".to_string()));
        let doc = doc_with_effects(vec![Value::Dict(inner)]);
        let warnings = unknown_key_warnings(&doc);
        assert_eq!(warnings.len(), 1);
        assert!(
            warnings[0].contains("unknown key True (YAML read the unquoted key as a bool)"),
            "{warnings:?}"
        );
    }

    #[test]
    fn near_miss_key_inside_a_dynamics_finally_is_an_error() {
        let tool = effect(vec![
            ("type", Value::Str("tool".to_string())),
            ("name", Value::Str("cleanup".to_string())),
            ("provider", Value::Str("json".to_string())),
            ("params", Value::Dict(Dict::new())),
            ("on_eror", Value::Str("continue".to_string())),
        ]);
        let mut dynamic = Dict::new();
        dynamic.insert(
            Value::Str("type".to_string()),
            Value::Str("dynamic".to_string()),
        );
        dynamic.insert(Value::Str("name".to_string()), Value::Str("d".to_string()));
        dynamic.insert(Value::Str("effects".to_string()), Value::List(vec![]));
        dynamic.insert(Value::Str("finally".to_string()), Value::List(vec![tool]));
        let doc = doc_with_effects(vec![Value::Dict(dynamic)]);
        let errors = unknown_key_errors(&doc);
        assert_eq!(errors.len(), 1);
        assert!(errors[0].contains("finally"));
        assert!(errors[0].contains("unknown key 'on_eror'"));
        assert!(errors[0].contains("did you mean 'on_error'?"));
    }

    #[test]
    fn top_level_near_miss_is_an_error_and_other_keys_warn() {
        let mut dict = Dict::new();
        dict.insert(
            Value::Str("modle".to_string()),
            Value::Str("llama3".to_string()),
        );
        dict.insert(
            Value::Str("owner".to_string()),
            Value::Str("mine".to_string()),
        );
        dict.insert(Value::Str("effects".to_string()), Value::List(vec![]));
        let doc = Value::Dict(dict);
        let errors = unknown_key_errors(&doc);
        assert_eq!(errors.len(), 1);
        assert!(
            errors[0]
                .contains("top level: unknown key 'modle' on the document — did you mean 'model'?")
        );
        let warnings = unknown_key_warnings(&doc);
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("unknown key 'owner' on the document is ignored"));
    }

    #[test]
    fn top_level_label_is_an_error_saying_to_use_name() {
        let mut dict = Dict::new();
        dict.insert(
            Value::Str("label".to_string()),
            Value::Str("ticket {{input.ticket}}".to_string()),
        );
        dict.insert(Value::Str("effects".to_string()), Value::List(vec![]));
        let doc = Value::Dict(dict);
        assert_eq!(
            unknown_key_errors(&doc),
            vec!["top level: key 'label' is now 'name' — use name: instead.".to_string()]
        );
        assert!(unknown_key_warnings(&doc).is_empty());
    }

    #[test]
    fn top_level_label_in_any_case_is_the_same_error() {
        for key in ["Label", "LABEL", " label "] {
            let mut dict = Dict::new();
            dict.insert(
                Value::Str(key.to_string()),
                Value::Str("ticket {{input.ticket}}".to_string()),
            );
            dict.insert(Value::Str("effects".to_string()), Value::List(vec![]));
            let doc = Value::Dict(dict);
            assert_eq!(
                unknown_key_errors(&doc),
                vec!["top level: key 'label' is now 'name' — use name: instead.".to_string()],
                "key {key:?}"
            );
            assert!(unknown_key_warnings(&doc).is_empty(), "key {key:?}");
        }
    }

    #[test]
    fn top_level_name_and_description_are_known_keys() {
        let mut dict = Dict::new();
        dict.insert(
            Value::Str("name".to_string()),
            Value::Str("ticket {{input.ticket}}".to_string()),
        );
        dict.insert(
            Value::Str("description".to_string()),
            Value::Str("Says what it does.".to_string()),
        );
        dict.insert(Value::Str("effects".to_string()), Value::List(vec![]));
        let doc = Value::Dict(dict);
        assert!(structural_errors(&doc).is_empty());
        assert!(unknown_key_warnings(&doc).is_empty());
    }

    #[test]
    fn a_non_string_name_or_description_is_a_schema_error_naming_the_key() {
        for key in ["name", "description"] {
            let mut dict = Dict::new();
            dict.insert(
                Value::Str(key.to_string()),
                Value::Int(electricity_value::IntValue::Small(3)),
            );
            dict.insert(Value::Str("effects".to_string()), Value::List(vec![]));
            let doc = Value::Dict(dict);
            assert_eq!(
                schema_errors(&doc),
                vec![format!("{key}: 3 is not of type 'string'")]
            );
        }
    }

    #[test]
    fn schema_errors_name_the_offending_node() {
        let mut each = Dict::new();
        each.insert(Value::Str("in".to_string()), Value::Str("x".to_string()));
        let loop_effect = effect(vec![
            ("type", Value::Str("loop".to_string())),
            ("each", Value::Dict(each)),
            ("body", Value::List(vec![])),
        ]);
        let doc = doc_with_effects(vec![loop_effect]);
        // Circuitry's own (Python `jsonschema`) message is "effects[0].body:
        // value should be non-empty" -- the location (Circuitry's own
        // format) matches exactly; the message past the ": " is the Rust
        // `jsonschema` crate's own third-party text, not required to match
        // word for word (DESIGN.md §1/§12, `electricity-schema`'s own crate
        // docs).
        let errors = schema_errors(&doc);
        assert_eq!(errors.len(), 1);
        assert!(errors[0].starts_with("effects[0].body: "), "{errors:?}");
    }

    #[test]
    fn a_yaml_bool_like_key_under_additional_properties_false_is_reported() {
        // Issue #528: `on:`/`yes:`/`off:`/`no:`/`y:`/
        // `n:` parse to a Python `bool`, not a string, under PyYAML's
        // implicit resolver -- `additionalProperties: false`'s own
        // property-name scan (`_utils.find_additional_properties`) never
        // filters by key type, so Python reports it with a bare
        // (unquoted) `repr()`, same as any other unexpected key.
        let mut yield_effect = Dict::new();
        yield_effect.insert(
            Value::Str("type".to_string()),
            Value::Str("yield".to_string()),
        );
        yield_effect.insert(Value::Str("name".to_string()), Value::Str("y".to_string()));
        yield_effect.insert(
            Value::Str("template".to_string()),
            Value::Str("hi".to_string()),
        );
        yield_effect.insert(Value::Bool(true), Value::Int(1i64.into()));
        let doc = doc_with_effects(vec![Value::Dict(yield_effect)]);

        let errors = schema_errors(&doc);

        assert_eq!(
            errors,
            vec!["effects[0]: Additional properties are not allowed (True was unexpected)"],
            "{errors:?}"
        );
    }

    #[test]
    fn a_yaml_int_like_key_under_a_condition_def_is_reported() {
        let mut condition = Dict::new();
        condition.insert(
            Value::Str("mode".to_string()),
            Value::Str("cel".to_string()),
        );
        condition.insert(
            Value::Str("expr".to_string()),
            Value::Str("true".to_string()),
        );
        condition.insert(Value::Int(1i64.into()), Value::Int(1i64.into()));
        let if_effect = effect(vec![
            ("type", Value::Str("if".to_string())),
            ("if", Value::Dict(condition)),
            ("then", Value::List(vec![])),
        ]);
        let doc = doc_with_effects(vec![if_effect]);

        let errors = schema_errors(&doc);

        assert_eq!(
            errors,
            vec!["effects[0].if: Additional properties are not allowed (1 was unexpected)"],
            "{errors:?}"
        );
    }

    #[test]
    fn a_yaml_bool_like_key_next_to_another_schema_error_reports_both() {
        let mut yield_effect = Dict::new();
        yield_effect.insert(
            Value::Str("type".to_string()),
            Value::Str("yield".to_string()),
        );
        yield_effect.insert(Value::Bool(false), Value::Int(1i64.into()));
        // Missing both `name` and `template`, on top of the stray key.
        let doc = doc_with_effects(vec![Value::Dict(yield_effect)]);

        let errors = schema_errors(&doc);

        assert_eq!(errors.len(), 3, "{errors:?}");
        assert!(
            errors.iter().any(|e| {
                e == "effects[0]: Additional properties are not allowed (False was unexpected)"
            }),
            "{errors:?}"
        );
    }

    #[test]
    fn a_yaml_int_like_key_under_interface_inputs_descends_into_its_value() {
        // Issue #528: `interface.inputs`'s own
        // `additionalProperties` is a subschema, not `false`, so a
        // non-string key (`1:`, read as a Python `int`) doesn't just need
        // *reporting* -- Python still validates its value against that
        // subschema and descends, exactly as it would under a string key.
        let mut input_spec = Dict::new();
        input_spec.insert(Value::Str("type".to_string()), Value::Int(123i64.into()));
        let mut inputs = Dict::new();
        inputs.insert(Value::Int(1i64.into()), Value::Dict(input_spec));
        let mut interface = Dict::new();
        interface.insert(Value::Str("inputs".to_string()), Value::Dict(inputs));
        let mut doc = Dict::new();
        doc.insert(Value::Str("interface".to_string()), Value::Dict(interface));
        doc.insert(Value::Str("effects".to_string()), Value::List(vec![]));
        let doc = Value::Dict(doc);

        let errors = schema_errors(&doc);

        assert_eq!(
            errors,
            vec!["interface.inputs[1].type: 123 is not of type 'string'"],
            "{errors:?}"
        );
    }

    #[test]
    fn a_date_at_an_object_typed_position_is_exactly_one_error() {
        // `retries` is `{"type": "object",
        // "additionalProperties": false}` -- a marker object there used to
        // also trip "additionalProperties" (leaking the internal marker
        // key name) on top of the "type" error. Python's own `jsonschema`
        // never runs an object-shape keyword against a non-dict instance,
        // so there is exactly one error here.
        let date = Value::Date(chrono::NaiveDate::from_ymd_opt(2024, 1, 1).unwrap());
        let doc = doc_with_effects(vec![effect(vec![
            ("type", Value::Str("prompt".to_string())),
            ("name", Value::Str("x".to_string())),
            ("template", Value::Str("hi".to_string())),
            ("retries", date),
        ])]);
        let errors = schema_errors(&doc);
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert!(errors[0].starts_with("effects[0].retries: "), "{errors:?}");
        assert!(
            !errors[0].contains("circuitry_non_json_scalar"),
            "leaked the internal marker key name: {errors:?}"
        );
    }

    #[test]
    fn an_integer_beyond_f64_range_is_a_maximum_error_not_a_panic() {
        // `threshold` is `number`, `minimum:
        // 0`, `maximum: 1` -- a bare YAML integer this large used to panic
        // inside the `jsonschema` crate (`arbitrary_precision`'s `as_f64`
        // returns `None` for a value that overflows to infinity, and
        // `maximum`'s own validator calls `.expect("Always valid")` on
        // it). Python: a `maximum` error at `effects[0].threshold`.
        let huge =
            electricity_value::IntValue::parse_decimal(&format!("1{}", "0".repeat(400))).unwrap();
        let doc = doc_with_effects(vec![effect(vec![
            ("type", Value::Str("if".to_string())),
            ("if", {
                let mut cond = Dict::new();
                cond.insert(
                    Value::Str("mode".to_string()),
                    Value::Str("cel".to_string()),
                );
                cond.insert(
                    Value::Str("expr".to_string()),
                    Value::Str("true".to_string()),
                );
                Value::Dict(cond)
            }),
            ("then", Value::List(vec![])),
            ("threshold", Value::Int(huge)),
        ])]);
        let errors = schema_errors(&doc);
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert!(
            errors[0].starts_with("effects[0].threshold: "),
            "{errors:?}"
        );
    }

    #[test]
    fn a_negative_integer_beyond_f64_range_is_a_minimum_error_not_a_panic() {
        // Same guard, the negative/`minimum` side: a loop's `max_concurrency`
        // is `integer`, `minimum: 1`. Python: a `minimum` error at
        // `effects[0].max_concurrency`.
        let huge_negative =
            electricity_value::IntValue::parse_decimal(&format!("-1{}", "0".repeat(400))).unwrap();
        let mut each = Dict::new();
        each.insert(Value::Str("in".to_string()), Value::Str("x".to_string()));
        let doc = doc_with_effects(vec![effect(vec![
            ("type", Value::Str("loop".to_string())),
            ("each", Value::Dict(each)),
            (
                "body",
                Value::List(vec![effect(vec![
                    ("type", Value::Str("tool".to_string())),
                    ("name", Value::Str("t".to_string())),
                    ("provider", Value::Str("json".to_string())),
                ])]),
            ),
            ("max_concurrency", Value::Int(huge_negative)),
        ])]);
        let errors = schema_errors(&doc);
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert!(
            errors[0].starts_with("effects[0].max_concurrency: "),
            "{errors:?}"
        );
    }

    #[test]
    fn an_integer_beyond_f64_range_within_an_unbounded_above_minimum_is_valid() {
        // `timeout_ms` is `integer`, `minimum: 0`, no `maximum` -- Python:
        // valid regardless of magnitude (`isinstance(x, int)` has no size
        // limit).
        let huge =
            electricity_value::IntValue::parse_decimal(&format!("1{}", "0".repeat(400))).unwrap();
        let doc = doc_with_effects(vec![effect(vec![
            ("type", Value::Str("tool".to_string())),
            ("name", Value::Str("t".to_string())),
            ("provider", Value::Str("json".to_string())),
            ("timeout_ms", Value::Int(huge)),
        ])]);
        assert_eq!(schema_errors(&doc), Vec::<String>::new());
    }

    #[test]
    fn group_on_a_container_effect_is_an_error() {
        let dynamic = effect(vec![
            ("type", Value::Str("dynamic".to_string())),
            ("name", Value::Str("d".to_string())),
            ("effects", Value::List(vec![])),
            ("group", Value::Str("g".to_string())),
        ]);
        let doc = doc_with_effects(vec![dynamic]);
        let errors = group_field_errors(&doc);
        assert_eq!(errors.len(), 1);
        assert!(errors[0].contains("'group' is only allowed on tool/prompt effects"));
    }

    #[test]
    fn interface_unknown_type_is_reported() {
        let mut spec = Dict::new();
        spec.insert(
            Value::Str("type".to_string()),
            Value::Str("stringg".to_string()),
        );
        let mut inputs = Dict::new();
        inputs.insert(Value::Str("x".to_string()), Value::Dict(spec));
        let mut interface = Dict::new();
        interface.insert(Value::Str("inputs".to_string()), Value::Dict(inputs));
        let mut dict = Dict::new();
        dict.insert(Value::Str("interface".to_string()), Value::Dict(interface));
        dict.insert(Value::Str("effects".to_string()), Value::List(vec![]));
        let errors = interface_unknown_type_errors(&Value::Dict(dict));
        assert_eq!(errors.len(), 1);
        assert!(errors[0].contains("interface.inputs.x.type"));
    }

    #[test]
    fn interface_default_type_mismatch_with_unquote_hint() {
        let mut spec = Dict::new();
        spec.insert(
            Value::Str("type".to_string()),
            Value::Str("integer".to_string()),
        );
        spec.insert(
            Value::Str("default".to_string()),
            Value::Str("3".to_string()),
        );
        let mut inputs = Dict::new();
        inputs.insert(Value::Str("x".to_string()), Value::Dict(spec));
        let mut interface = Dict::new();
        interface.insert(Value::Str("inputs".to_string()), Value::Dict(inputs));
        let mut dict = Dict::new();
        dict.insert(Value::Str("interface".to_string()), Value::Dict(interface));
        dict.insert(Value::Str("effects".to_string()), Value::List(vec![]));
        let errors = interface_default_type_errors(&Value::Dict(dict));
        // Recorded directly from `core.document_check.interface_default_type_errors`.
        assert_eq!(
            errors,
            vec![
                "interface.inputs.x.default: declared type 'integer' but '3' is str — \
                 quoting it makes it a string; remove the quotes to declare it as integer."
                    .to_string()
            ]
        );
    }

    #[test]
    fn interface_unknown_type_error_matches_circuitry_exactly() {
        let mut spec = Dict::new();
        spec.insert(
            Value::Str("type".to_string()),
            Value::Str("stringg".to_string()),
        );
        let mut inputs = Dict::new();
        inputs.insert(Value::Str("x".to_string()), Value::Dict(spec));
        let mut interface = Dict::new();
        interface.insert(Value::Str("inputs".to_string()), Value::Dict(inputs));
        let mut dict = Dict::new();
        dict.insert(Value::Str("interface".to_string()), Value::Dict(interface));
        dict.insert(Value::Str("effects".to_string()), Value::List(vec![]));
        let errors = interface_unknown_type_errors(&Value::Dict(dict));
        // Recorded directly from `core.document_check.interface_unknown_type_errors`.
        assert_eq!(
            errors,
            vec![
                "interface.inputs.x.type: 'stringg' is not a recognized type — expected \
                 one of string, number, integer, boolean, array, object. Did you mean 'string'?"
                    .to_string()
            ]
        );
    }

    #[test]
    fn a_date_dict_key_reports_its_unqualified_class_name() {
        let date = Value::Date(chrono::NaiveDate::from_ymd_opt(2024, 1, 1).unwrap());
        let mut dict = Dict::new();
        dict.insert(date, Value::Str("x".to_string()));
        dict.insert(Value::Str("effects".to_string()), Value::List(vec![]));
        let warnings = unknown_key_warnings(&Value::Dict(dict));
        assert_eq!(warnings.len(), 1);
        // Python's `type(key).__name__` for a `datetime.date` is `"date"`,
        // not the module-qualified `"datetime.date"`.
        assert!(
            warnings[0].contains("(YAML read the unquoted key as a date)"),
            "{warnings:?}"
        );
        assert!(!warnings[0].contains("datetime.date)"), "{warnings:?}");
    }

    #[test]
    fn interface_errors_render_a_non_string_key_with_str_not_blank() {
        let mut spec = Dict::new();
        spec.insert(
            Value::Str("type".to_string()),
            Value::Str("stringg".to_string()),
        );
        let mut inputs = Dict::new();
        inputs.insert(Value::from(1i64), Value::Dict(spec));
        let mut interface = Dict::new();
        interface.insert(Value::Str("inputs".to_string()), Value::Dict(inputs));
        let mut dict = Dict::new();
        dict.insert(Value::Str("interface".to_string()), Value::Dict(interface));
        dict.insert(Value::Str("effects".to_string()), Value::List(vec![]));
        let errors = interface_unknown_type_errors(&Value::Dict(dict));
        assert_eq!(errors.len(), 1);
        // `f"interface.inputs.{key}..."` renders an int key as `str(key)`
        // ("1"), not the blank text `key.as_str().unwrap_or_default()`.
        assert!(
            errors[0].starts_with("interface.inputs.1.type:"),
            "{errors:?}"
        );
    }

    #[test]
    fn a_null_effects_key_falls_back_to_steps_like_an_absent_one() {
        let mut dict = Dict::new();
        dict.insert(Value::Str("effects".to_string()), Value::None);
        dict.insert(
            Value::Str("steps".to_string()),
            Value::List(vec![effect(vec![
                ("type", Value::Str("tool".to_string())),
                ("name", Value::Str("t".to_string())),
                ("provider", Value::Str("json".to_string())),
                ("prams", Value::Dict(Dict::new())),
            ])]),
        );
        let errors = unknown_key_errors(&Value::Dict(dict));
        assert_eq!(errors.len(), 1);
        assert!(errors[0].contains("did you mean 'params'?"), "{errors:?}");
    }

    #[test]
    fn an_empty_list_effects_key_does_not_fall_back_to_steps() {
        let mut dict = Dict::new();
        dict.insert(Value::Str("effects".to_string()), Value::List(vec![]));
        dict.insert(
            Value::Str("steps".to_string()),
            Value::List(vec![effect(vec![
                ("type", Value::Str("tool".to_string())),
                ("name", Value::Str("t".to_string())),
                ("provider", Value::Str("json".to_string())),
                ("prams", Value::Dict(Dict::new())),
            ])]),
        );
        assert_eq!(unknown_key_errors(&Value::Dict(dict)), Vec::<String>::new());
    }

    /// Replays `electricity/scripts/generate_compiler_difflib_corpus.py`'s
    /// golden cases -- `core.document_check.near_miss` (the `_MISTAKEN_FOR`
    /// table plus `difflib.get_close_matches`, cutoff 0.8) against
    /// Circuitry's own real known-key sets, not a hand-typed value.
    #[derive(serde::Deserialize)]
    struct DifflibCase {
        word: String,
        known_set: String,
        expected: Option<String>,
    }

    #[test]
    fn difflib_matches_cpython_recorded_values() {
        let text = include_str!("../tests/golden/difflib.json");
        let cases: Vec<DifflibCase> =
            serde_json::from_str(text).expect("golden/difflib.json is valid JSON");
        assert!(!cases.is_empty());
        for case in cases {
            let known = known_effect_keys(&case.known_set);
            let actual = near_miss(&case.word, &known);
            assert_eq!(
                actual, case.expected,
                "word {:?} against the {:?} known-key set",
                case.word, case.known_set
            );
        }
    }
}
