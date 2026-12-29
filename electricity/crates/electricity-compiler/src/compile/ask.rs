//! The check of an `ask` step (`ask/step.py::step_mistake`): which keys it
//! takes, and its form as far as it is known before the step runs.

use crate::CompileError;
use crate::compile::params::param_reference;
use crate::finding::{Code, Correction};
use electricity_ask::{ReadOptions, joined, read_form, refused_step_keys};
use electricity_value::{Dict, Value};

/// If *value* is a `{from: ...}` or a text with a tag in it.
pub(crate) fn known_when_it_runs(value: &Value) -> bool {
    match value {
        Value::Str(text) => text.contains("{{"),
        other => param_reference(other).is_some(),
    }
}

/// The error's sentence has all of the mistakes, and each is also a part of
/// it with its own place.
pub(crate) fn check_ask_step(
    effect: &Dict,
    params: &Dict,
    has_params_json: bool,
    name: &str,
    effect_path: &str,
) -> Result<(), CompileError> {
    let owner = format!("Tool effect '{name}' (ask) at '{effect_path}': ");
    let has = |key: &str| {
        let value = effect.get(&Value::from(key));
        value.is_some_and(|value| !value.is_none())
    };
    let about_step = refused_step_keys(has).into_iter().map(|problem| {
        let key = problem.key.unwrap_or_default();
        let sentence = problem.message;
        let error = CompileError::new(Code::MisplacedKey, "", format!("{owner}{sentence}"));
        (sentence, error.with_key(key))
    });
    let options = ReadOptions {
        step: name,
        is_open: &known_when_it_runs,
        more_to_come: has_params_json,
        places: None,
    };
    let reading = read_form(params, &options);
    let about_params = reading.problems.into_iter().map(|problem| {
        let sentence = problem.sentence("params");
        let is_typo = problem.message.starts_with("unknown key");
        let code = if is_typo {
            Code::UnknownKey
        } else {
            Code::InvalidParams
        };
        let at = match problem.at.as_str() {
            "" => "params".to_string(),
            at => format!("params.{at}"),
        };
        let mut error = CompileError::new(code, at, format!("{owner}{sentence}"));
        if let Some(key) = problem.key {
            error = error.with_key(key);
        }
        if let Some(meant) = problem.meant {
            error = error.with_fix(Correction::Rename(meant));
        }
        (sentence, error)
    });
    let (sentences, parts): (Vec<String>, Vec<CompileError>) =
        about_step.chain(about_params).unzip();
    if parts.is_empty() {
        return Ok(());
    }
    let message = format!("{owner}{}", joined(sentences));
    Err(CompileError::new(Code::InvalidParams, "params", message).with_parts(parts))
}
