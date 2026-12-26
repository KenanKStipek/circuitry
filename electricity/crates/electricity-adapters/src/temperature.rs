//! `adapters/_temperature.py`, ported: which models refuse a temperature, and
//! leaving out the one `deterministic: true` adds. The rules name the older
//! models that accept one, so a new model is treated like the current ones.

use electricity_value::{Dict, Value};
use electricity_vm::adapter::GenerateOptions;
use std::borrow::Cow;

/// `_LAST_CLAUDE_WITH_TEMPERATURE`.
const LAST_CLAUDE_WITH_TEMPERATURE: (u32, u32) = (4, 6);

/// `_GPT_WITH_TEMPERATURE`: OpenAI models that accept a temperature at any
/// reasoning effort.
const GPT_WITH_TEMPERATURE: [&str; 3] = ["gpt-3", "gpt-4", "gpt-oss"];

/// `_GPT_NOT_REASONING_BY_DEFAULT`: OpenAI models whose reasoning effort is
/// `none` unless the request sets one.
const GPT_NOT_REASONING_BY_DEFAULT: [&str; 3] = ["gpt-5.1", "gpt-5.2", "gpt-5.4"];

/// `_claude_version`: `(4, 6)` for `claude-opus-4-6`, `claude-opus-4.6` and
/// `claude-opus-4-6-20260101`; `None` for a name without a version.
fn claude_version(name: &str) -> Option<(u32, u32)> {
    let mut numbers = name
        .split(['-', '.'])
        .filter(|part| part.len() <= 2 && part.bytes().all(|b| b.is_ascii_digit()))
        .filter_map(|part| part.parse().ok());
    Some((numbers.next()?, numbers.next().unwrap_or(0)))
}

/// `params.get(key)`, a `null` counting as absent.
fn param<'a>(params: Option<&'a Dict>, key: &str) -> Option<&'a Value> {
    params?
        .get(&Value::Str(key.to_string()))
        .filter(|value| !matches!(value, Value::None))
}

/// `temperature_refusal`: why *model* refuses a temperature in a request with
/// *params*, as the end of a sentence; `None` when it accepts one.
fn temperature_refusal(model: &str, params: Option<&Dict>) -> Option<&'static str> {
    // `openai/gpt-6-luna`, `~openai/gpt-luna-latest`, `anthropic/claude-opus-4.8:beta`
    let model = electricity_value::pycompat::py_strip(model).to_lowercase();
    let name = model.rsplit('/').next().unwrap_or("");
    let name = name.strip_prefix("ft:").unwrap_or(name);
    let name = name.split(':').next().unwrap_or("");
    let starts_with_one_of = |prefixes: &[&str]| prefixes.iter().any(|p| name.starts_with(p));

    if name.starts_with("claude-") {
        if claude_version(name).is_none_or(|version| version > LAST_CLAUDE_WITH_TEMPERATURE) {
            return Some("takes none");
        }
        let thinking = param(params, "thinking").and_then(Value::as_dict);
        if thinking.is_some_and(|thinking| {
            param(Some(thinking), "type").and_then(Value::as_str) != Some("disabled")
        }) {
            return Some("takes none while it thinks");
        }
        return param(params, "top_p").map(|_| "takes none beside top_p");
    }
    // OpenAI's rolling name for ChatGPT's current model.
    if name == "chat-latest" {
        return Some("takes none");
    }
    let rest = name.strip_prefix("gpt-")?;
    // `gpt-luna-latest` is a current model; `gpt-neox-20b` isn't OpenAI's.
    if starts_with_one_of(&GPT_WITH_TEMPERATURE)
        || !(rest.starts_with(|c: char| c.is_ascii_digit()) || name.ends_with("-latest"))
    {
        return None;
    }
    let effort = param(params, "reasoning_effort").or_else(|| {
        param(
            param(params, "reasoning").and_then(Value::as_dict),
            "effort",
        )
    });
    let reasons = match effort {
        Some(effort) => effort.as_str() != Some("none"),
        None => !starts_with_one_of(&GPT_NOT_REASONING_BY_DEFAULT),
    };
    reasons.then_some("takes none while it reasons")
}

/// `without_refused_temperature`: *options* without the temperature
/// `deterministic` added, when *model* refuses one, and the warning that says
/// so; else *options* as they are.
pub fn without_refused_temperature<'a>(
    adapter_name: &str,
    model: &str,
    options: &'a GenerateOptions,
) -> (Cow<'a, GenerateOptions>, Vec<String>) {
    if options.temperature.is_none() || !options.temperature_is_from_deterministic {
        return (Cow::Borrowed(options), Vec::new());
    }
    let Some(refusal) = temperature_refusal(model, options.params.as_dict()) else {
        return (Cow::Borrowed(options), Vec::new());
    };
    let warning = format!(
        "adapter '{adapter_name}' left out the temperature 0 that deterministic adds: model {} \
         {refusal}, so its replies can differ",
        Value::Str(model.to_string()).py_repr()
    );
    let options = GenerateOptions {
        temperature: None,
        ..options.clone()
    };
    (Cow::Owned(options), vec![warning])
}
