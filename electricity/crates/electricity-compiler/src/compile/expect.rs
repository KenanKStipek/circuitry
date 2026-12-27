//! `_compile_retries`/`_compile_expect` (`core/compiler.py`) --
//! shared by `tool`/`use` effects.

use crate::CompileError;
use crate::compile::coerce::{get_present, get_truthy, py_int};
use crate::compile::templates::template_text;
use crate::finding::Code;
use crate::state_ns::{validate_cel_expr, validate_cel_syntax};
use electricity_bytecode::{Escape, ExpectCondition, RetryPolicy};
use electricity_value::{Dict, Value};
use std::collections::BTreeSet;

/// `retries:` on a `tool`/`use` effect -- same shape/defaults as a
/// prompt's (#273). Ports `core/compiler.py::_compile_retries` and
/// `_retry_backoff_ms`.
pub(crate) fn compile_retries(effect: &Dict) -> Option<RetryPolicy> {
    let Some(Value::Dict(retries_raw)) = effect.get(&Value::Str("retries".to_string())) else {
        return None;
    };
    let max_attempts = get_truthy(retries_raw, "max_attempts")
        .map(py_int)
        .unwrap_or(1)
        .clamp(0, i64::from(u32::MAX)) as u32;
    // `backoff_ms: 0` means no wait between attempts; only a missing (or
    // `null`) value gets the default of 1000 (#926).
    let backoff_ms = get_present(retries_raw, "backoff_ms")
        .map(py_int)
        .unwrap_or(1000)
        .clamp(0, i64::from(u32::MAX)) as u32;
    Some(RetryPolicy {
        max_attempts,
        backoff_ms,
    })
}

/// `expect:`'s own three-root allow-list for
/// [`validate_cel_expr`]'s bare-name check (#658): `value`/`meta` (this
/// effect's own outcome) besides `state`, matching
/// `core/compiler.py::_compile_expect`'s own `roots={"state", "value", "meta"}`.
fn expect_roots() -> BTreeSet<String> {
    BTreeSet::from(["state".to_string(), "value".to_string(), "meta".to_string()])
}

/// The checks of a CEL `expect:`, written *at* this field of the effect.
fn check_expect_expr(
    expr: &str,
    at: &str,
    effect_path: &str,
    loop_names: &BTreeSet<String>,
) -> Result<(), CompileError> {
    validate_cel_expr(expr, effect_path, loop_names, &expect_roots())
        .and_then(|()| validate_cel_syntax(expr, effect_path, None, "expect CEL expression"))
        .map_err(|err| err.in_field(at))
}

/// `expect:` on a `tool`/`use` effect (#273). Ports
/// `core/compiler.py::_compile_expect`.
pub(crate) fn compile_expect(
    effect: &Dict,
    effect_type: &str,
    effect_path: &str,
    loop_names: &BTreeSet<String>,
) -> Result<Option<ExpectCondition>, CompileError> {
    let Some(raw) = effect.get(&Value::Str("expect".to_string())) else {
        return Ok(None);
    };
    if raw.is_none() {
        return Ok(None);
    }
    match raw {
        Value::Str(s) => {
            let expr = s.trim();
            if expr.is_empty() {
                return Err(CompileError::new(
                    Code::InvalidValue,
                    "expect",
                    format!(
                        "{effect_type} effect at '{effect_path}': 'expect' must not be \
                     an empty string."
                    ),
                ));
            }
            check_expect_expr(expr, "expect", effect_path, loop_names)?;
            Ok(Some(ExpectCondition::Cel {
                expr: expr.to_string(),
            }))
        }
        Value::Dict(raw) => {
            let mode_raw = get_truthy(raw, "mode")
                .map(Value::py_str)
                .unwrap_or_else(|| "cel".to_string());
            let mode = mode_raw.trim().to_lowercase();
            if mode == "model" {
                // Python strips only to test emptiness; the stored
                // `template` is the raw (untrimmed) value, so a block
                // scalar's trailing newline survives.
                let template_raw = raw
                    .get(&Value::Str("template".to_string()))
                    .and_then(Value::as_str);
                let is_non_empty = template_raw.is_some_and(|s| !s.trim().is_empty());
                let Some(template_raw) = template_raw.filter(|_| is_non_empty) else {
                    return Err(CompileError::new(
                        Code::MissingKey,
                        "expect",
                        format!(
                            "{effect_type} effect at '{effect_path}': expect mode 'model' \
                         requires a non-empty 'template' field."
                        ),
                    ));
                };
                // The rendered text is the model's question -- prompt
                // text, so `{{x}}` does not HTML-escape (#925).
                let text = template_text(
                    template_raw,
                    effect_path,
                    "expect.template",
                    false,
                    Escape::None,
                )?;
                return Ok(Some(ExpectCondition::Model { template: text }));
            }
            let expr = raw
                .get(&Value::Str("expr".to_string()))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let Some(expr) = expr else {
                return Err(CompileError::new(
                    Code::MissingKey,
                    "expect",
                    format!(
                        "{effect_type} effect at '{effect_path}': expect mode 'cel' \
                     requires a non-empty 'expr' field."
                    ),
                ));
            };
            check_expect_expr(expr, "expect.expr", effect_path, loop_names)?;
            Ok(Some(ExpectCondition::Cel {
                expr: expr.to_string(),
            }))
        }
        _ => Err(CompileError::new(
            Code::WrongType,
            "expect",
            format!(
                "{effect_type} effect at '{effect_path}': 'expect' must be a CEL string \
             or a mapping with 'mode'."
            ),
        )),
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
    fn no_retries_is_none() {
        assert_eq!(compile_retries(&Dict::new()), None);
    }

    #[test]
    fn retries_applies_defaults() {
        let effect = dict(vec![("retries", Value::Dict(Dict::new()))]);
        assert_eq!(
            compile_retries(&effect),
            Some(RetryPolicy {
                max_attempts: 1,
                backoff_ms: 1000
            })
        );
    }

    #[test]
    fn retries_honors_explicit_values() {
        let retries = dict(vec![
            ("max_attempts", Value::Int(3.into())),
            ("backoff_ms", Value::Int(500.into())),
        ]);
        let effect = dict(vec![("retries", Value::Dict(retries))]);
        assert_eq!(
            compile_retries(&effect),
            Some(RetryPolicy {
                max_attempts: 3,
                backoff_ms: 500
            })
        );
    }

    /// `backoff_ms: 0` is no wait between attempts, never the 1000
    /// default (#926).
    #[test]
    fn retries_backoff_ms_zero_is_no_wait() {
        let retries = dict(vec![
            ("max_attempts", Value::Int(2.into())),
            ("backoff_ms", Value::Int(0.into())),
        ]);
        let effect = dict(vec![("retries", Value::Dict(retries))]);
        assert_eq!(
            compile_retries(&effect),
            Some(RetryPolicy {
                max_attempts: 2,
                backoff_ms: 0
            })
        );
    }

    /// `backoff_ms: null` is the same as leaving it out: the 1000
    /// default.
    #[test]
    fn retries_backoff_ms_null_is_the_default() {
        let retries = dict(vec![("backoff_ms", Value::None)]);
        let effect = dict(vec![("retries", Value::Dict(retries))]);
        assert_eq!(
            compile_retries(&effect),
            Some(RetryPolicy {
                max_attempts: 1,
                backoff_ms: 1000
            })
        );
    }

    /// `backoff_ms: 5000000000` (over `u32::MAX`) saturates
    /// rather than wrapping.
    #[test]
    fn retries_backoff_ms_beyond_u32_saturates_instead_of_wrapping() {
        let retries = dict(vec![("backoff_ms", Value::Int(5_000_000_000i64.into()))]);
        let effect = dict(vec![("retries", Value::Dict(retries))]);
        assert_eq!(
            compile_retries(&effect),
            Some(RetryPolicy {
                max_attempts: 1,
                backoff_ms: u32::MAX,
            })
        );
    }

    #[test]
    fn no_expect_is_none() {
        assert!(
            compile_expect(&Dict::new(), "tool", "p", &BTreeSet::new())
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn bare_string_expect_is_cel() {
        let effect = dict(vec![("expect", Value::Str("value.ok == true".to_string()))]);
        let expect = compile_expect(&effect, "tool", "p", &BTreeSet::new()).unwrap();
        assert!(matches!(expect, Some(ExpectCondition::Cel { .. })));
    }

    #[test]
    fn empty_string_expect_rejected() {
        let effect = dict(vec![("expect", Value::Str("  ".to_string()))]);
        let err = compile_expect(&effect, "tool", "p", &BTreeSet::new()).unwrap_err();
        assert!(err.0.contains("must not be an empty string"));
    }

    #[test]
    fn model_mode_requires_template() {
        let mode_dict = dict(vec![("mode", Value::Str("model".to_string()))]);
        let effect = dict(vec![("expect", Value::Dict(mode_dict))]);
        let err = compile_expect(&effect, "tool", "p", &BTreeSet::new()).unwrap_err();
        assert!(err.0.contains("requires a non-empty 'template' field"));
    }

    #[test]
    fn model_mode_builds_template() {
        let mode_dict = dict(vec![
            ("mode", Value::Str("model".to_string())),
            ("template", Value::Str("ok?".to_string())),
        ]);
        let effect = dict(vec![("expect", Value::Dict(mode_dict))]);
        let expect = compile_expect(&effect, "tool", "p", &BTreeSet::new()).unwrap();
        assert!(matches!(expect, Some(ExpectCondition::Model { .. })));
    }

    #[test]
    fn invalid_shape_rejected() {
        let effect = dict(vec![("expect", Value::Int(1.into()))]);
        let err = compile_expect(&effect, "tool", "p", &BTreeSet::new()).unwrap_err();
        assert!(err.0.contains("must be a CEL string or a mapping"));
    }
}
