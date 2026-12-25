//! `mode: decision` (issue #1000): an `if` or `while` put to a decision
//! model -- `core/decision.py`'s own definition, and the two readings of
//! an uncompiled condition every walk over a document shares.
//!
//! It is one `noul` question of the `systemone` tool, so it counts as
//! using that tool wherever using it is allowed or refused.
//! [`condition_tool`] is how a walk over a document's text sees it;
//! [`crate::Condition::tool`] is how one over the compiled tree does.

use crate::param::ParamNode;
use crate::template::TemplateText;
use electricity_value::pycompat::py_strip;
use electricity_value::{Dict, Value};
use indexmap::IndexMap;
use serde::Serialize;

/// The tool plugin that asks.
pub const DECISION_PROVIDER: &str = "systemone";

/// The question's id in the request. The model never sees it; an error
/// about the answer names it.
pub const QUESTION_ID: &str = "condition";

/// `threshold:` when the document gives none.
pub const DEFAULT_THRESHOLD: f64 = 0.5;

/// What to ask, of which model, and where to cut its answer
/// (`core/decision.py::DecisionDef`).
#[derive(Debug, Clone, Serialize)]
pub struct DecisionDef {
    pub model: String,
    /// The yes/no question, or a statement to judge.
    pub question: TemplateText,
    /// What the question is about: any JSON value, with `{from: ...}`
    /// references and templates in it.
    pub state: ParamNode,
    /// What a yes (`true`) and a no (`false`) mean. Keyed by the text the
    /// request carries, in the document's order.
    pub criteria: Option<IndexMap<String, TemplateText>>,
    pub threshold: f64,
}

/// `core/decision.py::ConditionMode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConditionMode {
    Model,
    Cel,
    Decision,
}

impl ConditionMode {
    pub fn as_str(self) -> &'static str {
        match self {
            ConditionMode::Model => "model",
            ConditionMode::Cel => "cel",
            ConditionMode::Decision => "decision",
        }
    }
}

/// An `if`'s or `while`'s own `mode`, `model` when it has none
/// (`core/decision.py::condition_mode`).
pub fn condition_mode(condition: &Dict) -> ConditionMode {
    let mode = condition
        .get(&Value::Str("mode".to_string()))
        .and_then(Value::as_str)
        .map(|mode| py_strip(mode).to_lowercase());
    match mode.as_deref() {
        Some("cel") => ConditionMode::Cel,
        Some("decision") => ConditionMode::Decision,
        _ => ConditionMode::Model,
    }
}

/// The tool an uncompiled `if` or `loop` effect's own condition uses
/// (`core/decision.py::condition_tool`).
pub fn condition_tool(effect: &Dict) -> Option<&'static str> {
    ["if", "while"]
        .iter()
        .filter_map(|field| effect.get(&Value::Str((*field).to_string()))?.as_dict())
        .any(|condition| condition_mode(condition) == ConditionMode::Decision)
        .then_some(DECISION_PROVIDER)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn condition(mode: Value) -> Dict {
        Dict::from([(Value::Str("mode".to_string()), mode)])
    }

    #[test]
    fn a_condition_without_a_known_mode_is_model() {
        for value in [
            Dict::new(),
            condition(Value::None),
            condition(Value::Bool(true)),
            condition(Value::from("model")),
        ] {
            assert_eq!(condition_mode(&value), ConditionMode::Model, "{value:?}");
        }
    }

    #[test]
    fn the_mode_is_read_without_its_case_and_outer_spaces() {
        assert_eq!(
            condition_mode(&condition(Value::from(" Decision "))),
            ConditionMode::Decision
        );
        assert_eq!(
            condition_mode(&condition(Value::from("CEL"))),
            ConditionMode::Cel
        );
    }

    #[test]
    fn only_a_decision_condition_uses_a_tool() {
        for field in ["if", "while"] {
            let effect = |mode: &str| {
                Dict::from([(
                    Value::Str(field.to_string()),
                    Value::Dict(condition(Value::from(mode))),
                )])
            };
            assert_eq!(condition_tool(&effect("decision")), Some("systemone"));
            assert_eq!(condition_tool(&effect("model")), None);
            assert_eq!(condition_tool(&effect("cel")), None);
        }
        assert_eq!(condition_tool(&Dict::new()), None);
    }
}
