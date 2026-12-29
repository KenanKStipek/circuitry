//! Regression tests for PR #502, each pinned against the
//! exact schema/instance shape confirmed
//! against real `cof run`.

use electricity_schema::{PromptSchemaCheck, validate_prompt_schema, value_from_json};
use electricity_value::{Dict, Value};
use serde_json::json;

fn check(schema: &serde_json::Value, instance: &serde_json::Value) -> PromptSchemaCheck {
    validate_prompt_schema(&value_from_json(schema), &value_from_json(instance))
}

// --- lazy `is_valid` leaking into `anyOf`/`oneOf` branch evaluation,
// giving a wrong verdict under `not`/`if`/`contains` -------------------

/// Once the first `anyOf` branch fails, lazy mode must
/// never make the *second* branch stop after its own first keyword and
/// count as valid regardless of what that keyword decided -- both
/// branches genuinely fail `5`, so `not` of that `anyOf` is `Valid`.
#[test]
fn not_wrapping_a_failing_any_of_is_valid_lazy_mode_never_leaks_into_the_second_branch() {
    let schema = json!({
        "not": {
            "anyOf": [
                {"type": "string"},
                {"type": "integer", "minimum": 10}
            ]
        }
    });
    assert_eq!(check(&schema, &json!(5)), PromptSchemaCheck::Valid);
}

/// `if`'s own condition is the same `anyOf`, so taking
/// the wrong branch here would also flip which of `then`/`else` runs.
#[test]
fn if_wrapping_a_failing_any_of_takes_the_else_branch() {
    let schema = json!({
        "if": {
            "anyOf": [
                {"type": "string"},
                {"type": "integer", "minimum": 10}
            ]
        },
        "then": {"const": "T"},
        "else": {"const": 5}
    });
    assert_eq!(check(&schema, &json!(5)), PromptSchemaCheck::Valid);
}

/// `contains`'s own `oneOf` must reject `5` the same
/// way -- the array element genuinely matches neither branch, so
/// `contains` finds nothing and the whole array is invalid.
#[test]
fn contains_wrapping_a_failing_one_of_rejects_the_array() {
    let schema = json!({
        "contains": {
            "oneOf": [
                {"type": "string"},
                {"type": "integer", "minimum": 10}
            ]
        }
    });
    assert!(matches!(
        check(&schema, &json!([5])),
        PromptSchemaCheck::Invalid(_)
    ));
}

// --- a NaN (or zero) `multipleOf` divisor panicking -------------------

// `serde_json::Value` can't hold a `NaN`/`Infinity` float at all (`json!`
// silently turns one into `null`), so every schema/instance here that
// needs one is built directly as an `electricity_value::Value`, the same
// way YAML's own `.nan`/`.inf` reaches this engine for real.
fn dict(pairs: Vec<(&str, Value)>) -> Value {
    let mut d = Dict::new();
    for (k, v) in pairs {
        d.insert(Value::Str(k.to_string()), v);
    }
    Value::Dict(d)
}

/// A `$ref` into an unknown key
/// (`x-sub`) skips the metaschema check that would otherwise reject a
/// non-positive `multipleOf`, so a `NaN`/zero divisor must reach
/// `multiple_of_failed` at all -- it used to `.expect()` a `None`
/// `float_exact_ratio` and panic (exit 101, no state) rather than
/// recording a generic failure.
fn multiple_of_schema(divisor: Value) -> Value {
    dict(vec![
        ("$ref", Value::Str("#/x-sub".to_string())),
        ("x-sub", dict(vec![("multipleOf", divisor)])),
    ])
}

#[test]
fn a_nan_divisor_is_a_generic_failure_never_a_panic() {
    let schema = multiple_of_schema(Value::Float(f64::NAN));
    assert_eq!(
        validate_prompt_schema(&schema, &Value::Float(1.5)),
        PromptSchemaCheck::SchemaError("cannot convert float NaN to integer".to_string())
    );
}

#[test]
fn a_nan_divisor_against_an_integer_instance_is_a_generic_failure_never_a_panic() {
    let schema = multiple_of_schema(Value::Float(f64::NAN));
    assert_eq!(
        validate_prompt_schema(&schema, &value_from_json(&json!(2))),
        PromptSchemaCheck::SchemaError("cannot convert float NaN to integer".to_string())
    );
}

#[test]
fn an_integer_zero_divisor_against_an_integer_instance_is_a_generic_failure() {
    let schema = multiple_of_schema(value_from_json(&json!(0)));
    assert_eq!(
        validate_prompt_schema(&schema, &value_from_json(&json!(2))),
        PromptSchemaCheck::SchemaError("integer modulo by zero".to_string())
    );
}

#[test]
fn an_integer_zero_divisor_against_a_float_instance_is_a_generic_failure() {
    let schema = multiple_of_schema(value_from_json(&json!(0)));
    assert_eq!(
        validate_prompt_schema(&schema, &Value::Float(1.5)),
        PromptSchemaCheck::SchemaError("float modulo".to_string())
    );
}

#[test]
fn a_float_zero_divisor_against_an_integer_instance_is_a_generic_failure() {
    let schema = multiple_of_schema(Value::Float(0.0));
    assert_eq!(
        validate_prompt_schema(&schema, &value_from_json(&json!(2))),
        PromptSchemaCheck::SchemaError("float division by zero".to_string())
    );
}

#[test]
fn a_float_zero_divisor_against_a_float_instance_is_a_generic_failure() {
    let schema = multiple_of_schema(Value::Float(0.0));
    assert_eq!(
        validate_prompt_schema(&schema, &Value::Float(1.5)),
        PromptSchemaCheck::SchemaError("float division by zero".to_string())
    );
}

/// An infinite instance against an infinite divisor is `NaN`'s own
/// text, not the finite-instance "cannot convert Infinity to integer
/// ratio" case -- `inf / inf` is itself `NaN` before `int()` ever runs
/// (confirmed directly against CPython).
#[test]
fn an_infinite_instance_against_an_infinite_divisor_is_the_nan_text() {
    let schema = multiple_of_schema(Value::Float(f64::INFINITY));
    assert_eq!(
        validate_prompt_schema(&schema, &Value::Float(f64::INFINITY)),
        PromptSchemaCheck::SchemaError("cannot convert float NaN to integer".to_string())
    );
}
