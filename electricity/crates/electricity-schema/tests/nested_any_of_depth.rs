//! `anyOf` validated through a recursive `$ref` (a tree/list-shaped
//! schema's own natural encoding of "either a leaf or a nested
//! container") used to double this engine's own work at every level a
//! branch *failed* -- `schema_accepts` (a bare validity check) was
//! always immediately followed by a second, separate call re-evaluating
//! the identical branch/instance pair just to collect its violations --
//! recursively exponential in nesting depth once a document fails deep
//! enough (PR #502; confirmed at
//! 12/16 levels). This pins how the work grows with the depth, and a much
//! deeper, still-failing instance (30 levels).

use electricity_platform::test_support::{assert_grows_at_most, computing_time};
use electricity_schema::{PromptSchemaCheck, validate_prompt_schema, value_from_json};
use serde_json::json;

#[test]
fn deeply_nested_any_of_through_a_recursive_ref_stays_linear() {
    let schema = json!({
        "$defs": {
            "n": {
                "anyOf": [
                    {"type": "string"},
                    {"type": "array", "items": {"$ref": "#/$defs/n"}},
                ],
            },
        },
        "$ref": "#/$defs/n",
    });
    let schema = value_from_json(&schema);

    let at_depth = |depth: usize| {
        let mut instance = json!(1);
        for _ in 0..depth {
            instance = json!([instance]);
        }
        let instance = value_from_json(&instance);
        let schema = &schema;
        move || {
            let (result, took) = computing_time(|| validate_prompt_schema(schema, &instance));
            assert!(
                matches!(result, PromptSchemaCheck::Invalid(_)),
                "a bare int at the bottom of {depth} nested arrays matches neither anyOf branch: {result:?}"
            );
            took
        }
    };
    // 1,024 times as long if every level doubles the work.
    assert_grows_at_most(10.0, at_depth(8), at_depth(18));
    at_depth(30)();
}
