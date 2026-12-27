//! Builds [`ParamNode`] trees for a tool effect's `params`
//! (`_check_param_leaves`/`_check_security_sensitive_param_leaf`,
//! `core/compiler.py`) and a `use` effect's `inputs`
//! (`_compile_use`'s own, shallower template/reference checks).
//!
//! `allowed_commands` (and any other
//! [`SECURITY_SENSITIVE_PARAM_KEYS`] key) must be a literal value
//! everywhere it appears inside a tool's `params` -- a by-reference
//! `{from: ...}` leaf anywhere inside it is rejected at compile time
//! (`core/tool.py::_reject_templated_security_params`'s compile-time
//! mirror).
//!
//! `use.inputs` is deliberately *not* walked the same way `params` is:
//! `core/compiler.py::_compile_use` only template-checks/reference-
//! checks a **top-level** string/`{from: ...}` value in `inputs`; a
//! nested dict/list value is neither template-checked nor recursed
//! into. Recursing into it here (reusing [`build_tool_params`]'s own
//! deeper walk) would reject a nested malformed template Circuitry's
//! own compiler accepts -- a stricter check than Python's own, which
//! the repository's own rule requires calling out rather than silently
//! introducing. [`build_use_inputs`] mirrors that shallowness exactly:
//! a nested dict/list value becomes a single [`ParamNode::Literal`]
//! carrying the raw value wholesale, unexamined.

use crate::CompileError;
use crate::compile::templates::check_templates;
use crate::finding::Code;
use crate::state_ns::{validate_cel_expr, validate_cel_syntax, validate_reference_path};
use electricity_bytecode::{Escape, ParamNode, TemplateText};
use electricity_value::pycompat::py_strip;
use electricity_value::{Dict, Value};
use indexmap::IndexMap;
use std::collections::BTreeSet;

/// `core/tool.py::_SECURITY_SENSITIVE_PARAM_KEYS`.
pub(crate) const SECURITY_SENSITIVE_PARAM_KEYS: [&str; 1] = ["allowed_commands"];

/// A `{from: <path>}` leaf's path, `default:` and `as:` as written -- ports
/// `core/tool.py::ParamReference`.
pub(crate) struct ParamReference {
    pub(crate) path: String,
    #[allow(dead_code)]
    pub(crate) default: Option<Value>,
    #[allow(dead_code)]
    pub(crate) as_value: Option<Value>,
}

/// Ports `core/tool.py::param_reference`: `Some` only for a mapping whose
/// keys are `from` (a string) plus any of `default` and `as`.
pub(crate) fn param_reference(value: &Value) -> Option<ParamReference> {
    let Value::Dict(dict) = value else {
        return None;
    };
    let from_key = Value::Str("from".to_string());
    let default_key = Value::Str("default".to_string());
    let as_key = Value::Str("as".to_string());
    let path = dict.get(&from_key)?.as_str()?.trim().to_string();
    if dict
        .keys()
        .any(|key| *key != from_key && *key != default_key && *key != as_key)
    {
        return None;
    }
    Some(ParamReference {
        path,
        default: dict.get(&default_key).cloned(),
        as_value: dict
            .get(&as_key)
            .filter(|v| !matches!(v, Value::None))
            .cloned(),
    })
}

/// A `{from: <path>}` leaf (no `default:` support) for a `use` effect's
/// `inputs` -- ports `core/use.py::reference_path` and `reference_as`:
/// only a mapping with the key `from` (a string value), optionally plus
/// `as`, is a reference. Returns the path and the `as:` value.
pub(crate) fn reference_path_only(value: &Value) -> Option<(String, Option<Value>)> {
    let Value::Dict(dict) = value else {
        return None;
    };
    let from_key = Value::Str("from".to_string());
    let as_key = Value::Str("as".to_string());
    let path = dict.get(&from_key)?.as_str()?.trim().to_string();
    if dict.keys().any(|key| *key != from_key && *key != as_key) {
        return None;
    }
    Some((
        path,
        dict.get(&as_key)
            .filter(|v| !matches!(v, Value::None))
            .cloned(),
    ))
}

/// A `use` input mistakenly written as a reference with `default:` (#891):
/// a mapping with a string `from`, a `default` key, and no key outside
/// `from`, `default` and `as` -- not a reference ([`reference_path_only`]
/// requires an exact `{from}`/`{from, as}` key set), so it would otherwise
/// reach the child as a literal mapping, silently. Ports
/// `core/use.py::reference_with_default_mistake`.
fn reference_with_default_mistake(value: &Value) -> bool {
    let Value::Dict(dict) = value else {
        return false;
    };
    let from_key = Value::Str("from".to_string());
    let default_key = Value::Str("default".to_string());
    let as_key = Value::Str("as".to_string());
    if !matches!(dict.get(&from_key), Some(Value::Str(_))) {
        return false;
    }
    if !dict.contains_key(&default_key) {
        return false;
    }
    dict.keys()
        .all(|key| *key == from_key || *key == default_key || *key == as_key)
}

/// Ports `core/use.py::validate_reference_as`: `as:` must be absent or name
/// a supported format (`json`). Returns whether `as: json` was asked for.
fn validate_reference_as(
    as_value: &Option<Value>,
    label: &str,
    effect_path: &str,
) -> Result<bool, CompileError> {
    match as_value {
        None => Ok(false),
        Some(Value::Str(format)) if format == "json" => Ok(true),
        Some(other) => Err(CompileError::new(
            Code::InvalidValue,
            "",
            format!(
                "{label} at '{effect_path}': unknown 'as: {}' on a '{{from: ...}}' \
             reference (supported: json).",
                other.py_str()
            ),
        )),
    }
}

/// Ports `core/compiler.py::_check_security_sensitive_param_leaf`:
/// rejects a by-reference `{from: ...}` leaf anywhere inside a
/// security-sensitive param, recursively.
fn check_no_reference(value: &Value, name: &str, field: &str) -> Result<(), CompileError> {
    if param_reference(value).is_some() {
        return Err(CompileError::new(
            Code::InvalidParams,
            field,
            format!(
                "Tool effect '{name}' param '{field}': a by-reference '{{from: ...}}' \
             value is not honoured for this security-sensitive setting; it must \
             be a literal list of strings."
            ),
        ));
    }
    match value {
        Value::Dict(dict) => {
            for (key, item) in dict {
                let key_str = match key {
                    Value::Str(s) => s.clone(),
                    other => other.py_str(),
                };
                check_no_reference(item, name, &format!("{field}.{key_str}"))?;
            }
        }
        Value::List(items) => {
            for (index, item) in items.iter().enumerate() {
                check_no_reference(item, name, &format!("{field}[{index}]"))?;
            }
        }
        _ => {}
    }
    Ok(())
}

/// Whose leaves [`build_param_node`] walks: a tool effect's `params`, or
/// a `mode: decision` condition's `state` (issue #1000).
struct ParamLeaves<'a> {
    /// Begins an error about a leaf.
    owner: &'a str,
    effect_path: &'a str,
    loop_names: &'a BTreeSet<String>,
    /// Whether a string may name `{{> name}}` partials.
    composable: bool,
    escape: Escape,
}

/// Ports `core/compiler.py::_check_param_leaves` plus the IR-building
/// half the Python reference has no counterpart for (it just keeps the
/// raw dict): a `{from: <path>}` leaf (at any depth) becomes
/// [`ParamNode::From`], checked against [`validate_reference_path`];
/// every other string leaf is checked as a template (*leaves* says of
/// which kind) and becomes [`ParamNode::Template`]; a nested dict/list
/// becomes [`ParamNode::Map`]/[`ParamNode::List`] of the same walk;
/// anything else is a [`ParamNode::Literal`].
fn build_param_node(
    value: &Value,
    field: &str,
    leaves: &ParamLeaves<'_>,
) -> Result<ParamNode, CompileError> {
    if let Some(reference) = param_reference(value) {
        let label = format!("{} '{field}'", leaves.owner);
        validate_reference_path(
            &reference.path,
            &label,
            leaves.effect_path,
            leaves.loop_names,
        )
        .map_err(|err| err.in_field(&format!("{field}.from")))?;
        let as_json = validate_reference_as(&reference.as_value, &label, leaves.effect_path)
            .map_err(|err| err.in_field(&format!("{field}.as")))?;
        return Ok(ParamNode::From {
            path: reference.path,
            default: reference.default,
            as_json,
        });
    }
    match value {
        Value::Str(s) => {
            check_templates(value, leaves.effect_path, field, leaves.composable)?;
            Ok(ParamNode::Template(TemplateText::new(
                s.clone(),
                leaves.composable,
                leaves.escape,
            )))
        }
        Value::Dict(dict) => {
            let mut map = IndexMap::new();
            for (key, item) in dict {
                let key_label = match key {
                    Value::Str(s) => s.clone(),
                    other => other.py_str(),
                };
                let child = build_param_node(item, &format!("{field}.{key_label}"), leaves)?;
                map.insert(key.clone(), child);
            }
            Ok(ParamNode::Map(map))
        }
        Value::List(items) => {
            let mut list = Vec::with_capacity(items.len());
            for (index, item) in items.iter().enumerate() {
                list.push(build_param_node(
                    item,
                    &format!("{field}[{index}]"),
                    leaves,
                )?);
            }
            Ok(ParamNode::List(list))
        }
        other => Ok(ParamNode::Literal(other.clone())),
    }
}

/// Builds the [`ParamNode::Map`] for a tool effect's `params:`,
/// including the security-sensitive-key literal check.
pub(crate) fn build_tool_params(
    params: &Dict,
    name: &str,
    effect_path: &str,
    loop_names: &BTreeSet<String>,
) -> Result<ParamNode, CompileError> {
    // Python's `_compile_tool` runs `_check_param_leaves` (the template/
    // reference walk below) over the whole `params` dict first, then
    // `_check_security_sensitive_param_leaf` once per sensitive key --
    // so a malformed template anywhere in `params` is reported before a
    // by-reference `allowed_commands` leaf is.
    let node = build_param_node(
        &Value::Dict(params.clone()),
        "params",
        &ParamLeaves {
            owner: &format!("Tool effect '{name}' param"),
            effect_path,
            loop_names,
            composable: true,
            escape: Escape::Html,
        },
    )?;
    for sensitive_key in SECURITY_SENSITIVE_PARAM_KEYS {
        if let Some(value) = params.get(&Value::Str(sensitive_key.to_string())) {
            check_no_reference(value, name, &format!("params.{sensitive_key}"))?;
        }
    }
    Ok(node)
}

/// Builds a `mode: decision` condition's `state` (issue #1000): walked
/// like a tool's `params`, but its strings are text a model reads --
/// nothing is HTML-escaped (#925) -- and, like the condition's other
/// templates, they name no `{{> partials}}`.
pub(crate) fn build_decision_state(
    state: &Value,
    owner: &str,
    effect_path: &str,
    field: &str,
    loop_names: &BTreeSet<String>,
) -> Result<ParamNode, CompileError> {
    build_param_node(
        state,
        field,
        &ParamLeaves {
            owner,
            effect_path,
            loop_names,
            composable: false,
            escape: Escape::None,
        },
    )
}

/// A `cel` tool effect's own params (`expr`, `strict`, `schema`, all
/// literal) -- `plugins/cel.py::static_param_errors` plus `core/
/// compiler.py::_check_cel_params` (issue #723). Every other tool
/// provider's `params` go through [`build_tool_params`]'s `{from: ...}`/
/// template walk instead; `cel`'s never do -- `expr` is parsed and
/// scope-checked as written, never rendered, never read with
/// `{from: ...}` and never set by `params_json`.
const CEL_PARAM_KEYS: [&str; 3] = ["expr", "strict", "schema"];

pub(crate) fn build_cel_params(
    params: &Dict,
    params_json: Option<&str>,
    name: &str,
    effect_path: &str,
    loop_names: &BTreeSet<String>,
) -> Result<ParamNode, CompileError> {
    let mut problems: Vec<String> = Vec::new();
    if params_json.is_some() {
        problems.push("params_json is not accepted; write every param literally".to_string());
    }
    let mut unknown: Vec<String> = params
        .keys()
        .filter_map(|key| {
            let key_str = match key {
                Value::Str(s) => s.clone(),
                other => other.py_str(),
            };
            (!CEL_PARAM_KEYS.contains(&key_str.as_str())).then_some(key_str)
        })
        .collect();
    unknown.sort();
    if !unknown.is_empty() {
        let quoted = unknown
            .iter()
            .map(|key| Value::Str(key.clone()).py_repr())
            .collect::<Vec<_>>()
            .join(", ");
        problems.push(format!(
            "unknown param(s) {quoted}; the params are 'expr', 'strict' and 'schema'"
        ));
    }
    let expr_key = Value::Str("expr".to_string());
    let expr_value = params.get(&expr_key);
    let expr_text = match expr_value {
        Some(Value::Str(s)) if !py_strip(s).is_empty() => Some(s.clone()),
        _ => None,
    };
    if expr_text.is_none() {
        problems.push("params.expr must be a non-empty CEL expression string".to_string());
    }
    if let Some(strict_value) = params.get(&Value::Str("strict".to_string())) {
        if !matches!(strict_value, Value::None | Value::Bool(_)) {
            problems.push("params.strict must be true or false".to_string());
        }
    }
    if let Some(schema_value) = params.get(&Value::Str("schema".to_string())) {
        if !matches!(schema_value, Value::None | Value::Dict(_)) {
            problems.push("params.schema must be a JSON Schema object".to_string());
        } else if let Value::Dict(_) = schema_value {
            // `plugins/cel.py::static_param_errors` also runs
            // `jsonschema.validators.validator_for(schema).check_schema
            // (schema)` on a dict schema, at compile time -- the same
            // well-formedness check `electricity_schema::cel_schema_
            // errors` never repeats at run time, because by then this
            // check has already refused a malformed one.
            if let Some(message) = electricity_schema::schema_well_formedness_error(schema_value) {
                problems.push(format!(
                    "params.schema is not a valid JSON Schema: {message}"
                ));
            }
        }
    }
    if !problems.is_empty() {
        return Err(CompileError::new(
            Code::InvalidParams,
            "params",
            format!(
                "Tool effect '{name}' (cel) at '{effect_path}': {}",
                problems.join("; ")
            ),
        ));
    }
    let expr = expr_text.expect("checked above: a problem was recorded otherwise");
    validate_cel_expr(
        &expr,
        effect_path,
        loop_names,
        &BTreeSet::from(["state".to_string()]),
    )
    .and_then(|()| validate_cel_syntax(&expr, effect_path, Some(name), "CEL expression"))
    .map_err(|err| err.in_field("params.expr"))?;
    Ok(ParamNode::Literal(Value::Dict(params.clone())))
}

/// Builds the [`ParamNode::Map`] for a `use` effect's `inputs:` -- see
/// this module's own docs for why this is deliberately shallower than
/// [`build_tool_params`].
pub(crate) fn build_use_inputs(
    inputs: &Dict,
    name: &str,
    effect_path: &str,
    loop_names: &BTreeSet<String>,
) -> Result<ParamNode, CompileError> {
    fn key_str(key: &Value) -> String {
        match key {
            Value::Str(s) => s.clone(),
            other => other.py_str(),
        }
    }

    // Python's `_compile_use` checks every input in two separate
    // passes over the whole `inputs` dict: every string value as a
    // template first, then every `{from: ...}` value's reference path
    // -- not interleaved key by key.
    for (key, value) in inputs {
        if let Value::Str(_) = value {
            check_templates(
                value,
                effect_path,
                &format!("inputs.{}", key_str(key)),
                true,
            )?;
        }
    }
    for (key, value) in inputs {
        let label = format!("Use effect '{name}' input '{}'", key_str(key));
        if reference_with_default_mistake(value) {
            return Err(CompileError::new(
                Code::MisplacedKey,
                format!("inputs.{}", key_str(key)),
                format!(
                    "{label} at '{effect_path}': a use input's reference is \
                 {{from: <path>}}, optionally with 'as'; it takes no 'default' -- \
                 a path that resolves to nothing passes null, and fails the use \
                 when the child's interface marks the input 'required'."
                ),
            )
            .with_key("default"));
        }
        if let Some((path, as_value)) = reference_path_only(value) {
            validate_reference_path(&path, &label, effect_path, loop_names)
                .map_err(|err| err.in_field(&format!("inputs.{}.from", key_str(key))))?;
            validate_reference_as(&as_value, &label, effect_path)
                .map_err(|err| err.in_field(&format!("inputs.{}.as", key_str(key))))?;
        }
    }

    let mut map = IndexMap::new();
    for (key, value) in inputs {
        if let Some((path, as_value)) = reference_path_only(value) {
            map.insert(
                key.clone(),
                ParamNode::From {
                    path,
                    default: None,
                    as_json: as_value.is_some(),
                },
            );
            continue;
        }
        if let Value::Str(s) = value {
            map.insert(
                key.clone(),
                ParamNode::Template(TemplateText::new(s.clone(), true, Escape::Html)),
            );
            continue;
        }
        map.insert(key.clone(), ParamNode::Literal(value.clone()));
    }
    Ok(ParamNode::Map(map))
}

/// A report effect's `data` leaf's by-reference form (#605): exactly
/// `{from: <path>}` -- no `default:`/`as:`, since a report never fails
/// the run on an unresolved path, so there is nothing either would be
/// for. Ports `core/report.py::report_data_reference`.
fn report_data_reference(value: &Value) -> Option<String> {
    let Value::Dict(dict) = value else {
        return None;
    };
    if dict.len() != 1 {
        return None;
    }
    let from_key = Value::Str("from".to_string());
    let path = dict.get(&from_key)?.as_str()?;
    Some(path.trim().to_string())
}

/// Builds the [`ParamNode`] for a report effect's `data:` (#605) --
/// ports `core/compiler.py::_check_report_data_leaves` plus the
/// IR-building half, the same pattern [`build_param_node`] follows for
/// a tool's `params`, but with the narrower reference grammar above and
/// `Escape::None` for a string leaf (rendered like a prompt template,
/// unescaped, same as the report's own `message`).
pub(crate) fn build_report_data(
    value: &Value,
    name: Option<&str>,
    effect_path: &str,
    field: &str,
    loop_names: &BTreeSet<String>,
) -> Result<ParamNode, CompileError> {
    let label = match name {
        Some(n) => format!("Report effect '{n}'"),
        None => "Report effect".to_string(),
    };
    if let Some(path) = report_data_reference(value) {
        validate_reference_path(
            &path,
            &format!("{label} data '{field}'"),
            effect_path,
            loop_names,
        )
        .map_err(|err| err.in_field(&format!("{field}.from")))?;
        return Ok(ParamNode::From {
            path,
            default: None,
            as_json: false,
        });
    }
    // A tool param's richer `{from:, default:, as:}` form, not a report's
    // narrower one (#605): `report_data_reference`'s exact `{from}` match
    // above lets a key like `default`/`as` fall straight through to the
    // `Value::Dict` branch below, which would otherwise silently publish
    // `{"from": ..., "default": ...}` as a literal object with no warning.
    // Ports `core/compiler.py::_check_report_data_leaves`'s own check.
    if let Value::Dict(dict) = value {
        let from_key = Value::Str("from".to_string());
        if let Some(from_value) = dict.get(&from_key) {
            if !matches!(from_value, Value::Str(_)) {
                return Err(CompileError::new(
                    Code::WrongType,
                    format!("{field}.from"),
                    format!(
                        "{effect_path}.{field}: a report's 'data' leaf's 'from' key \
                     must be a string path."
                    ),
                ));
            }
            if dict.len() != 1 {
                let mut extra: Vec<String> = dict
                    .keys()
                    .filter(|k| *k != &from_key)
                    .map(|k| match k {
                        Value::Str(s) => s.clone(),
                        other => other.py_str(),
                    })
                    .collect();
                extra.sort();
                return Err(CompileError::new(
                    Code::MisplacedKey,
                    field,
                    format!(
                        "{effect_path}.{field}: a report's 'data' leaf with a 'from' key \
                     takes no other key ({}) -- {{from: <path>}} is the whole form; a \
                     report never fails on an unresolved path, so there is nothing for \
                     'default'/'as' to do.",
                        extra.join(", ")
                    ),
                ));
            }
        }
    }
    match value {
        Value::Str(s) => {
            check_templates(value, effect_path, field, true)?;
            Ok(ParamNode::Template(TemplateText::new(
                s.clone(),
                true,
                Escape::None,
            )))
        }
        Value::Dict(dict) => {
            let mut map = IndexMap::new();
            for (key, item) in dict {
                let key_label = match key {
                    Value::Str(s) => s.clone(),
                    other => other.py_str(),
                };
                let child = build_report_data(
                    item,
                    name,
                    effect_path,
                    &format!("{field}.{key_label}"),
                    loop_names,
                )?;
                map.insert(key.clone(), child);
            }
            Ok(ParamNode::Map(map))
        }
        Value::List(items) => {
            let mut list = Vec::with_capacity(items.len());
            for (index, item) in items.iter().enumerate() {
                list.push(build_report_data(
                    item,
                    name,
                    effect_path,
                    &format!("{field}[{index}]"),
                    loop_names,
                )?);
            }
            Ok(ParamNode::List(list))
        }
        other => Ok(ParamNode::Literal(other.clone())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dict(pairs: Vec<(&str, Value)>) -> Dict {
        let mut d = Dict::new();
        for (k, v) in pairs {
            d.insert(Value::Str(k.to_string()), v);
        }
        d
    }

    #[test]
    fn plain_literal_stays_literal() {
        let params = dict(vec![("n", Value::Int(5.into()))]);
        let node = build_tool_params(&params, "t", "p", &BTreeSet::new()).unwrap();
        match node {
            ParamNode::Map(m) => assert!(matches!(
                m.get(&Value::Str("n".to_string())),
                Some(ParamNode::Literal(Value::Int(_)))
            )),
            _ => panic!("expected a map"),
        }
    }

    #[test]
    fn non_string_keys_are_kept_as_value_not_stringified() {
        let mut params = Dict::new();
        params.insert(Value::Bool(true), Value::Int(1.into()));
        params.insert(Value::Int(5.into()), Value::Int(2.into()));
        params.insert(Value::Str("5".to_string()), Value::Int(3.into()));
        let node = build_tool_params(&params, "t", "p", &BTreeSet::new()).unwrap();
        match node {
            ParamNode::Map(m) => {
                assert!(matches!(
                    m.get(&Value::Bool(true)),
                    Some(ParamNode::Literal(Value::Int(_)))
                ));
                // `5` (int) and `"5"` (str) must stay distinct entries --
                // a `py_str`-stringifying compiler would collapse them
                // into one `"5"` key (Python's own numeric tower only
                // unifies a bool/int/float that compare equal, e.g.
                // `True`/`1`, never a number and its string spelling).
                assert_eq!(m.len(), 3);
                assert!(matches!(
                    m.get(&Value::Int(5.into())),
                    Some(ParamNode::Literal(Value::Int(_)))
                ));
                assert!(matches!(
                    m.get(&Value::Str("5".to_string())),
                    Some(ParamNode::Literal(Value::Int(_)))
                ));
            }
            _ => panic!("expected a map"),
        }
    }

    #[test]
    fn string_becomes_template() {
        let params = dict(vec![("s", Value::Str("hi {{x}}".to_string()))]);
        let node = build_tool_params(&params, "t", "p", &BTreeSet::new()).unwrap();
        match node {
            ParamNode::Map(m) => match m.get(&Value::Str("s".to_string())) {
                Some(ParamNode::Template(t)) => assert_eq!(t.source, "hi {{x}}"),
                _ => panic!("expected a template"),
            },
            _ => panic!("expected a map"),
        }
    }

    #[test]
    fn malformed_template_rejected() {
        let params = dict(vec![("s", Value::Str("{{#a}}".to_string()))]);
        assert!(build_tool_params(&params, "t", "p", &BTreeSet::new()).is_err());
    }

    #[test]
    fn from_reference_checked_against_namespaces() {
        let mut from_dict = Dict::new();
        from_dict.insert(
            Value::Str("from".to_string()),
            Value::Str("bogus".to_string()),
        );
        let params = dict(vec![("x", Value::Dict(from_dict))]);
        let err = build_tool_params(&params, "t", "p", &BTreeSet::new()).unwrap_err();
        assert!(err.0.contains("not rooted at a state namespace"));
    }

    #[test]
    fn from_reference_with_default_builds_from_node() {
        let mut from_dict = Dict::new();
        from_dict.insert(
            Value::Str("from".to_string()),
            Value::Str("input.x".to_string()),
        );
        from_dict.insert(Value::Str("default".to_string()), Value::Int(1.into()));
        let params = dict(vec![("x", Value::Dict(from_dict))]);
        let node = build_tool_params(&params, "t", "p", &BTreeSet::new()).unwrap();
        match node {
            ParamNode::Map(m) => match m.get(&Value::Str("x".to_string())) {
                Some(ParamNode::From {
                    path,
                    default,
                    as_json,
                }) => {
                    assert!(!as_json);
                    assert_eq!(path, "input.x");
                    assert_eq!(default, &Some(Value::Int(1.into())));
                }
                _ => panic!("expected a from-reference"),
            },
            _ => panic!("expected a map"),
        }
    }

    fn reference_dict(pairs: Vec<(&str, Value)>) -> Value {
        Value::Dict(dict(pairs))
    }

    #[test]
    fn from_reference_with_as_json_sets_as_json_at_any_depth() {
        let leaf = reference_dict(vec![
            ("from", Value::Str("input.x".to_string())),
            ("as", Value::Str("json".to_string())),
        ]);
        let params = dict(vec![(
            "args",
            Value::List(vec![Value::Str("record".to_string()), leaf]),
        )]);
        let node = build_tool_params(&params, "t", "p", &BTreeSet::new()).unwrap();
        let ParamNode::Map(m) = node else {
            panic!("expected a map");
        };
        let Some(ParamNode::List(items)) = m.get(&Value::Str("args".to_string())) else {
            panic!("expected a list");
        };
        assert!(matches!(
            &items[1],
            ParamNode::From { path, default: None, as_json: true } if path == "input.x"
        ));
    }

    #[test]
    fn an_unknown_as_value_is_rejected_naming_the_param() {
        for (bad, shown) in [
            (Value::Str("yaml".to_string()), "yaml"),
            (Value::Str("JSON".to_string()), "JSON"),
            (Value::Int(5.into()), "5"),
            (Value::Bool(true), "True"),
        ] {
            let leaf = reference_dict(vec![
                ("from", Value::Str("input.x".to_string())),
                ("as", bad),
            ]);
            let params = dict(vec![("v", leaf)]);
            let err = build_tool_params(&params, "t", "p", &BTreeSet::new()).unwrap_err();
            assert_eq!(
                err.0,
                format!(
                    "Tool effect 't' param 'params.v' at 'p': unknown 'as: {shown}' on a \
                     '{{from: ...}}' reference (supported: json)."
                )
            );
        }
    }

    #[test]
    fn a_null_as_is_the_same_as_none() {
        let leaf = reference_dict(vec![
            ("from", Value::Str("input.x".to_string())),
            ("as", Value::None),
        ]);
        let params = dict(vec![("v", leaf)]);
        let node = build_tool_params(&params, "t", "p", &BTreeSet::new()).unwrap();
        let ParamNode::Map(m) = node else {
            panic!("expected a map");
        };
        assert!(matches!(
            m.get(&Value::Str("v".to_string())),
            Some(ParamNode::From { as_json: false, .. })
        ));
    }

    #[test]
    fn a_reference_with_as_json_is_still_refused_in_allowed_commands() {
        let leaf = reference_dict(vec![
            ("from", Value::Str("input.x".to_string())),
            ("as", Value::Str("json".to_string())),
        ]);
        let params = dict(vec![(
            "allowed_commands",
            Value::List(vec![Value::Str("ls".to_string()), leaf]),
        )]);
        let err = build_tool_params(&params, "t", "p", &BTreeSet::new()).unwrap_err();
        assert!(err.0.contains("security-sensitive setting"), "{}", err.0);
    }

    #[test]
    fn use_input_reference_accepts_as_json_and_rejects_an_unknown_as() {
        let good = reference_dict(vec![
            ("from", Value::Str("input.x".to_string())),
            ("as", Value::Str("json".to_string())),
        ]);
        let inputs = dict(vec![("got", good)]);
        let node = build_use_inputs(&inputs, "sub", "p", &BTreeSet::new()).unwrap();
        let ParamNode::Map(m) = node else {
            panic!("expected a map");
        };
        assert!(matches!(
            m.get(&Value::Str("got".to_string())),
            Some(ParamNode::From { as_json: true, .. })
        ));

        let bad = reference_dict(vec![
            ("from", Value::Str("input.x".to_string())),
            ("as", Value::Str("yaml".to_string())),
        ]);
        let inputs = dict(vec![("got", bad)]);
        let err = build_use_inputs(&inputs, "sub", "p", &BTreeSet::new()).unwrap_err();
        assert_eq!(
            err.0,
            "Use effect 'sub' input 'got' at 'p': unknown 'as: yaml' on a \
             '{from: ...}' reference (supported: json)."
        );
    }

    #[test]
    fn use_input_with_default_is_refused() {
        for bad in [
            reference_dict(vec![
                ("from", Value::Str("input.x".to_string())),
                ("default", Value::List(vec![])),
            ]),
            reference_dict(vec![
                ("from", Value::Str("input.x".to_string())),
                ("as", Value::Str("json".to_string())),
                ("default", Value::List(vec![])),
            ]),
            reference_dict(vec![
                ("from", Value::Str("input.x".to_string())),
                ("default", Value::None),
            ]),
        ] {
            let inputs = dict(vec![("got", bad)]);
            let err = build_use_inputs(&inputs, "sub", "p", &BTreeSet::new()).unwrap_err();
            assert_eq!(
                err.0,
                "Use effect 'sub' input 'got' at 'p': a use input's reference is \
                 {from: <path>}, optionally with 'as'; it takes no 'default' -- \
                 a path that resolves to nothing passes null, and fails the use \
                 when the child's interface marks the input 'required'."
            );
        }
    }

    #[test]
    fn use_input_references_without_default_still_build() {
        let plain = reference_dict(vec![("from", Value::Str("input.x".to_string()))]);
        let inputs = dict(vec![("got", plain)]);
        let node = build_use_inputs(&inputs, "sub", "p", &BTreeSet::new()).unwrap();
        let ParamNode::Map(m) = node else {
            panic!("expected a map");
        };
        assert!(matches!(
            m.get(&Value::Str("got".to_string())),
            Some(ParamNode::From { as_json: false, .. })
        ));

        let with_as = reference_dict(vec![
            ("from", Value::Str("input.x".to_string())),
            ("as", Value::Str("json".to_string())),
        ]);
        let inputs = dict(vec![("got", with_as)]);
        let node = build_use_inputs(&inputs, "sub", "p", &BTreeSet::new()).unwrap();
        let ParamNode::Map(m) = node else {
            panic!("expected a map");
        };
        assert!(matches!(
            m.get(&Value::Str("got".to_string())),
            Some(ParamNode::From { as_json: true, .. })
        ));
    }

    #[test]
    fn use_input_literal_with_unrelated_key_stays_a_literal() {
        let literal = reference_dict(vec![
            ("from", Value::Str("2024-01-01".to_string())),
            ("to", Value::Str("2024-12-31".to_string())),
        ]);
        let inputs = dict(vec![("got", literal.clone())]);
        let node = build_use_inputs(&inputs, "sub", "p", &BTreeSet::new()).unwrap();
        let ParamNode::Map(m) = node else {
            panic!("expected a map");
        };
        assert!(matches!(
            m.get(&Value::Str("got".to_string())),
            Some(ParamNode::Literal(v)) if *v == literal
        ));
    }

    #[test]
    fn use_input_non_string_from_with_default_stays_a_literal() {
        let literal = reference_dict(vec![
            ("from", Value::Int(5.into())),
            ("default", Value::List(vec![])),
        ]);
        let inputs = dict(vec![("got", literal.clone())]);
        let node = build_use_inputs(&inputs, "sub", "p", &BTreeSet::new()).unwrap();
        let ParamNode::Map(m) = node else {
            panic!("expected a map");
        };
        assert!(matches!(
            m.get(&Value::Str("got".to_string())),
            Some(ParamNode::Literal(v)) if *v == literal
        ));
    }

    #[test]
    fn security_sensitive_rejects_a_reference_anywhere_inside() {
        let mut from_dict = Dict::new();
        from_dict.insert(
            Value::Str("from".to_string()),
            Value::Str("input.cmds".to_string()),
        );
        let params = dict(vec![(
            "allowed_commands",
            Value::List(vec![Value::Dict(from_dict)]),
        )]);
        let err = build_tool_params(&params, "t", "p", &BTreeSet::new()).unwrap_err();
        assert!(err.0.contains("security-sensitive setting"));
    }

    #[test]
    fn security_sensitive_literal_list_is_fine() {
        let params = dict(vec![(
            "allowed_commands",
            Value::List(vec![Value::Str("ls".to_string())]),
        )]);
        assert!(build_tool_params(&params, "t", "p", &BTreeSet::new()).is_ok());
    }

    #[test]
    fn use_inputs_does_not_recurse_into_nested_malformed_templates() {
        let mut nested = Dict::new();
        nested.insert(
            Value::Str("inner".to_string()),
            Value::Str("{{#bad}}".to_string()),
        );
        let inputs = dict(vec![("outer", Value::Dict(nested))]);
        // Deliberately not rejected: core/compiler.py's own _compile_use
        // never checks a nested value inside `inputs`.
        assert!(build_use_inputs(&inputs, "u", "p", &BTreeSet::new()).is_ok());
    }

    #[test]
    fn use_inputs_checks_a_top_level_string_template() {
        let inputs = dict(vec![("greeting", Value::Str("{{#bad}}".to_string()))]);
        assert!(build_use_inputs(&inputs, "u", "p", &BTreeSet::new()).is_err());
    }

    #[test]
    fn use_inputs_reference_has_no_default_support() {
        // A `from` plus `default` is refused, not a silent literal
        // passthrough (#891) -- see `use_input_with_default_is_refused`.
        let mut from_dict = Dict::new();
        from_dict.insert(
            Value::Str("from".to_string()),
            Value::Str("input.x".to_string()),
        );
        from_dict.insert(Value::Str("default".to_string()), Value::Int(1.into()));
        let inputs = dict(vec![("x", Value::Dict(from_dict))]);
        let err = build_use_inputs(&inputs, "u", "p", &BTreeSet::new()).unwrap_err();
        assert!(err.0.contains("takes no 'default'"), "{}", err.0);
    }

    #[test]
    fn report_data_rejects_from_plus_default_instead_of_a_silent_literal() {
        // Unlike `use`'s own `inputs:` above, a report's narrower
        // `{from:}` grammar has no literal-passthrough fallback for a
        // tool param's richer `{from:, default:, as:}` shape (#605) --
        // it's a compile error instead.
        let mut from_dict = Dict::new();
        from_dict.insert(
            Value::Str("from".to_string()),
            Value::Str("input.x".to_string()),
        );
        from_dict.insert(Value::Str("default".to_string()), Value::Int(1.into()));
        let err = build_report_data(
            &Value::Dict(from_dict),
            Some("status"),
            "prime.status",
            "data.bad",
            &BTreeSet::new(),
        )
        .unwrap_err();
        assert!(err.0.contains("takes no other key (default)"), "{}", err.0);
    }

    #[test]
    fn report_data_rejects_a_non_string_from_path() {
        for bad_from in [
            Value::Int(5.into()),
            Value::None,
            Value::List(vec![
                Value::Str("a".to_string()),
                Value::Str("b".to_string()),
            ]),
        ] {
            let mut from_dict = Dict::new();
            from_dict.insert(Value::Str("from".to_string()), bad_from);
            let err = build_report_data(
                &Value::Dict(from_dict),
                None,
                "prime",
                "data.bad",
                &BTreeSet::new(),
            )
            .unwrap_err();
            assert!(err.0.contains("must be a string path"), "{}", err.0);
        }
    }

    #[test]
    fn report_data_rejects_a_from_plus_default_with_a_non_string_extra_key() {
        let mut from_dict = Dict::new();
        from_dict.insert(
            Value::Str("from".to_string()),
            Value::Str("input.x".to_string()),
        );
        from_dict.insert(Value::Int(1.into()), Value::Str("y".to_string()));
        let err = build_report_data(
            &Value::Dict(from_dict),
            None,
            "prime",
            "data.bad",
            &BTreeSet::new(),
        )
        .unwrap_err();
        assert!(err.0.contains("takes no other key (1)"), "{}", err.0);
    }

    #[test]
    fn cel_params_become_one_literal_not_a_template_walk() {
        let params = dict(vec![(
            "expr",
            Value::Str("state.input.ok == true".to_string()),
        )]);
        let node = build_cel_params(&params, None, "g", "p", &BTreeSet::new()).unwrap();
        assert!(matches!(node, ParamNode::Literal(Value::Dict(_))));
    }

    #[test]
    fn cel_params_json_is_rejected() {
        let params = dict(vec![("expr", Value::Str("true".to_string()))]);
        let err = build_cel_params(&params, Some("{}"), "g", "p", &BTreeSet::new()).unwrap_err();
        assert!(
            err.0
                .contains("params_json is not accepted; write every param literally"),
            "{}",
            err.0
        );
    }

    #[test]
    fn cel_unknown_param_is_rejected() {
        let params = dict(vec![
            ("expr", Value::Str("true".to_string())),
            ("oops", Value::Bool(true)),
        ]);
        let err = build_cel_params(&params, None, "g", "p", &BTreeSet::new()).unwrap_err();
        assert!(
            err.0
                .contains("unknown param(s) 'oops'; the params are 'expr', 'strict' and 'schema'"),
            "{}",
            err.0
        );
    }

    #[test]
    fn cel_expr_must_be_a_non_empty_string() {
        let params = dict(vec![("expr", Value::Int(1.into()))]);
        let err = build_cel_params(&params, None, "g", "p", &BTreeSet::new()).unwrap_err();
        assert!(
            err.0
                .contains("params.expr must be a non-empty CEL expression string"),
            "{}",
            err.0
        );
    }

    #[test]
    fn cel_strict_must_be_a_bool() {
        let params = dict(vec![
            ("expr", Value::Str("true".to_string())),
            ("strict", Value::Str("yes".to_string())),
        ]);
        let err = build_cel_params(&params, None, "g", "p", &BTreeSet::new()).unwrap_err();
        assert!(
            err.0.contains("params.strict must be true or false"),
            "{}",
            err.0
        );
    }

    #[test]
    fn cel_schema_must_be_an_object() {
        let params = dict(vec![
            ("expr", Value::Str("true".to_string())),
            ("schema", Value::Str("not an object".to_string())),
        ]);
        let err = build_cel_params(&params, None, "g", "p", &BTreeSet::new()).unwrap_err();
        assert!(
            err.0.contains("params.schema must be a JSON Schema object"),
            "{}",
            err.0
        );
    }

    #[test]
    fn cel_schema_must_be_well_formed() {
        let schema = dict(vec![
            ("type", Value::Str("object".to_string())),
            ("required", Value::Str("a".to_string())),
        ]);
        let params = dict(vec![
            ("expr", Value::Str("true".to_string())),
            ("schema", Value::Dict(schema)),
        ]);
        let err = build_cel_params(&params, None, "g", "p", &BTreeSet::new()).unwrap_err();
        assert!(
            err.0.contains("params.schema is not a valid JSON Schema"),
            "{}",
            err.0
        );
    }

    #[test]
    fn cel_expr_scope_checked_against_state_namespaces() {
        let params = dict(vec![("expr", Value::Str("state.bogus.x".to_string()))]);
        let err = build_cel_params(&params, None, "g", "p", &BTreeSet::new()).unwrap_err();
        assert!(
            err.0.contains("does not name a state namespace"),
            "{}",
            err.0
        );
    }

    #[test]
    fn cel_expr_sees_an_enclosing_loops_bindings() {
        let params = dict(vec![("expr", Value::Str("state.each".to_string()))]);
        let loop_names = BTreeSet::from(["each".to_string()]);
        assert!(build_cel_params(&params, None, "g", "p", &loop_names).is_ok());
    }

    #[test]
    fn cel_expr_must_parse() {
        let params = dict(vec![("expr", Value::Str("state.input ==".to_string()))]);
        assert!(build_cel_params(&params, None, "g", "p", &BTreeSet::new()).is_err());
    }
}
