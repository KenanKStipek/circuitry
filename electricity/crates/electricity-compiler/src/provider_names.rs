//! `core/provider_names.py`: the tools and adapters that a document names,
//! each with its place, and those names that nothing has (#1086, #1110).

use crate::finding::{Code, Correction, Finding};
use crate::use_children::absorbs;
use electricity_bytecode::OwnNames;
use electricity_value::difflib::only_close_name;
use electricity_value::pycompat::py_strip;
use electricity_value::{Dict, Value};
use std::collections::BTreeSet;

/// `core/provider_names.py::TOOLS_OF_A_KIND`: tools that are another one now, with
/// a `kind`. The old name goes on working.
pub(crate) const TOOLS_OF_A_KIND: [OldTool; 1] = [("postgres", "sql", "postgres")];

/// The old name, the tool, and its `kind`.
type OldTool = (&'static str, &'static str, &'static str);

/// A step, with its places.
pub struct PlacedEffect<'a> {
    pub(crate) effect: &'a Dict,
    /// As the sentences spell it: `effects[0].then[1]`.
    pub(crate) place: &'a str,
    /// The names on the way to it: `prime.checks.lint`.
    pub named_path: &'a str,
    /// The place of the `use` step whose `inline:` text it is in, where
    /// `place` begins anew.
    pub(crate) inline_in: Option<&'a str>,
    /// An `on_error`, its own or one around it, lets the run go on without it.
    pub(crate) is_absorbed: bool,
}

pub(crate) fn get<'a>(dict: &'a Dict, key: &str) -> Option<&'a Value> {
    dict.get(&Value::Str(key.to_string()))
}

/// `core/provider_names.py::absorbs_its_failure`.
fn absorbs_its_failure(effect: &Dict) -> bool {
    let kind = normalized(get(effect, "type")).unwrap_or_default();
    let on_error = normalized(get(effect, "on_error")).unwrap_or_default();
    match kind.as_str() {
        "tool" => matches!(on_error.as_str(), "skip" | "continue"),
        kind => absorbs(kind, &on_error),
    }
}

pub(crate) fn normalized(value: Option<&Value>) -> Option<String> {
    let text = py_strip(value?.as_str()?).to_lowercase();
    (!text.is_empty()).then_some(text)
}

/// Every step of *holder*, and of the text of an `inline:` as far as that can
/// be read before its tags are filled in.
fn each_effect(
    holder: &Dict,
    place: &str,
    named_path: &str,
    inline_in: Option<&str>,
    is_absorbed: bool,
    look_at: &mut dyn FnMut(&PlacedEffect<'_>),
) {
    // An empty list, too, leaves the word to `steps`.
    let effects = get(holder, "effects").filter(|effects| match effects {
        Value::None => false,
        Value::List(effects) => !effects.is_empty(),
        _ => true,
    });
    let lists = [
        ("effects", effects.or_else(|| get(holder, "steps"))),
        ("body", get(holder, "body")),
        ("then", get(holder, "then")),
        ("else", get(holder, "else")),
        ("finally", get(holder, "finally")),
    ];
    for (key, effects) in lists {
        let Some(Value::List(effects)) = effects else {
            continue;
        };
        for (index, effect) in effects.iter().enumerate() {
            let Some(effect) = effect.as_dict() else {
                continue;
            };
            let dot = if place.is_empty() { "" } else { "." };
            let at = format!("{place}{dot}{key}[{index}]");
            let own = match get(effect, "name").and_then(Value::as_str) {
                Some(name) if !name.is_empty() => format!("{named_path}.{name}"),
                _ => named_path.to_string(),
            };
            let absorbs = is_absorbed || absorbs_its_failure(effect);
            look_at(&PlacedEffect {
                effect,
                place: &at,
                named_path: &own,
                inline_in,
                is_absorbed: absorbs,
            });
            let is_use = normalized(get(effect, "type")).as_deref() == Some("use");
            match get(effect, "inline").and_then(Value::as_str) {
                Some(inline) if is_use => {
                    let child = electricity_yaml::load_yaml(inline).ok();
                    if let Some(child) = child.as_ref().and_then(Value::as_dict) {
                        let inline_in = inline_in.or(Some(&at));
                        each_effect(child, "", &own, inline_in, absorbs, look_at);
                    }
                }
                _ => each_effect(effect, &at, &own, inline_in, absorbs, look_at),
            }
        }
    }
}

/// `core/provider_names.py::placed_effects`: every step of *document*, and of
/// the text of an `inline:` as far as that can be read before its tags are
/// filled in.
pub(crate) fn placed_effects(document: &Value, look_at: &mut dyn FnMut(&PlacedEffect<'_>)) {
    if let Some(document) = document.as_dict() {
        each_effect(document, "", "prime", None, false, look_at);
    }
}

fn each_unknown_tool(
    document: &Value,
    is_known: &dyn Fn(&str) -> bool,
    look_at: &mut dyn FnMut(&PlacedEffect<'_>, &str),
) {
    let Some(document) = document.as_dict() else {
        return;
    };
    each_effect(document, "", "prime", None, false, &mut |placed| {
        if normalized(get(placed.effect, "type")).as_deref() != Some("tool") {
            return;
        }
        // One that is written as a template is known only when its step runs.
        match normalized(get(placed.effect, "provider")) {
            Some(provider) if !is_known(&provider) && !provider.contains("{{") => {
                look_at(placed, &provider);
            }
            _ => {}
        }
    });
}

/// `plugins/factory.py::unknown_plugin_message`. *own*: what the app that runs
/// the document has besides.
pub fn unknown_plugin_message(name: &str, own: &OwnNames) -> String {
    let known = own.all_tools();
    let hint = match only_close_name(name, &known) {
        Some(meant) => format!(" Did you mean '{meant}'?"),
        None => String::new(),
    };
    format!(
        "Unknown plugin: {}.{hint} Supported plugins: {}. Check the 'provider' field on your tool effect.",
        Value::Str(name.to_string()).py_repr(),
        Vec::from_iter(known).join(", ")
    )
}

/// `core/provider_names.py::unknown_tool_errors`: one sentence for each step
/// that names a tool which doesn't exist (#1096), what the step would fail
/// with. *is_known* besides Circuitry's and the app's *own*: what only the
/// tests build.
pub fn unknown_tool_errors(
    document: &Value,
    own: &OwnNames,
    is_known: &dyn Fn(&str) -> bool,
) -> Vec<String> {
    let mut errors = Vec::new();
    let known = own.all_tools();
    let is_known = |name: &str| known.contains(name) || is_known(name);
    each_unknown_tool(document, &is_known, &mut |placed, provider| {
        let reason = unknown_plugin_message(provider, own);
        errors.push(format!("{}: {reason}", placed.named_path));
    });
    errors
}

/// The same with the step's place, for a check (#1110).
pub(crate) fn unknown_tool_findings(document: &Value, own: &OwnNames) -> Vec<Finding> {
    let mut found = Vec::new();
    let known = own.all_tools();
    let is_known = |name: &str| known.contains(name);
    each_unknown_tool(document, &is_known, &mut |placed, provider| {
        let reason = unknown_plugin_message(provider, own);
        let sentence = format!("{}: {reason}", placed.place);
        found.push(match placed.inline_in {
            Some(place) => {
                let sentence = format!("{place}.inline: {sentence}");
                Finding::at(place, Code::UnknownTool, sentence).with_key("inline")
            }
            None => Finding {
                fix: only_close_name(provider, &known).map(Correction::Replace),
                ..Finding::at(
                    format!("{}.provider", placed.place),
                    Code::UnknownTool,
                    sentence,
                )
            },
        });
    });
    found
}

/// `core/provider_names.py::old_tool_names`: what a run says of each tool in
/// *document* that has another name now, one sentence however many steps use it.
pub(crate) fn old_tool_names(document: &Value) -> Vec<String> {
    let mut used: Vec<(&OldTool, Vec<String>)> = Vec::new();
    placed_effects(document, &mut |placed| {
        if normalized(get(placed.effect, "type")).as_deref() != Some("tool") {
            return;
        }
        let name = normalized(get(placed.effect, "provider")).unwrap_or_default();
        let Some(old) = TOOLS_OF_A_KIND.iter().find(|(old, ..)| *old == name) else {
            return;
        };
        let step = placed.named_path.strip_prefix("prime.");
        let step = step.unwrap_or(placed.named_path).to_string();
        match used.iter_mut().find(|(known, _)| *known == old) {
            Some((_, steps)) => steps.push(step),
            None => used.push((old, vec![step])),
        }
    });
    let sentence = |((name, tool, kind), steps): (&OldTool, Vec<String>)| {
        format!(
            "the tool '{name}' is an old name (steps: {}). Write 'provider: {tool}', and \
             'kind: {kind}' in its params. The old name goes on working.",
            steps.join(", ")
        )
    };
    used.into_iter().map(sentence).collect()
}

/// `core/provider_names.py::misspelled_adapters`: each place where *document*
/// names an adapter that doesn't exist and is a slip away from one that does,
/// or from an alias of *runtime*. A name that is close to none may be an alias
/// of another configuration (#1086).
pub(crate) fn misspelled_adapters(
    document: &Value,
    runtime: Option<&Value>,
    own: &OwnNames,
) -> Vec<Finding> {
    let Some(document) = document.as_dict() else {
        return Vec::new();
    };
    let mut known = own.all_adapters();
    let adapters = runtime
        .and_then(Value::as_dict)
        .and_then(|runtime| get(runtime, "adapters"))
        .and_then(Value::as_dict);
    for (name, settings) in adapters.into_iter().flatten() {
        let is_alias = settings
            .as_dict()
            .is_some_and(|it| get(it, "adapter").is_some());
        known.extend(name.as_str().filter(|_| is_alias).map(str::to_string));
    }
    let mut found = Vec::new();
    let top = get(document, "adapter").and_then(Value::as_str);
    if let Some(name) = top {
        found.extend(misspelled_adapter(name, name, "adapter", &known));
    }
    each_effect(document, "", "prime", None, false, &mut |placed| {
        let is_prompt = normalized(get(placed.effect, "type")).as_deref() == Some("prompt");
        if placed.inline_in.is_some() || !is_prompt {
            return;
        }
        let mut look_at = |token: &Value, place: &str| {
            let Some(token) = token.as_str() else {
                return;
            };
            let name = token.split(':').next().unwrap_or_default();
            let place = format!("{}.{place}", placed.place);
            found.extend(misspelled_adapter(token, name, &place, &known));
        };
        if let Some(provider) = get(placed.effect, "provider") {
            look_at(provider, "provider");
        }
        if let Some(Value::List(fallbacks)) = get(placed.effect, "provider_fallbacks") {
            for (index, token) in fallbacks.iter().enumerate() {
                look_at(token, &format!("provider_fallbacks[{index}]"));
            }
        }
    });
    found
}

/// *written* is the part of *token* that names the adapter.
fn misspelled_adapter(
    token: &str,
    written: &str,
    place: &str,
    known: &BTreeSet<String>,
) -> Option<Finding> {
    let name = py_strip(written);
    let lowered = name.to_lowercase();
    if token.contains("{{") || name.is_empty() || known.contains(&lowered) {
        return None;
    }
    let meant = only_close_name(name, known)?;
    let start = written.find(name)?;
    let shown = Value::Str(lowered).py_repr();
    let sentence = format!("{place}: there is no adapter {shown} — did you mean '{meant}'?");
    let fix = Correction::Rewrite(start..start + name.len(), meant);
    Some(Finding::at(place, Code::InvalidValue, sentence).with_fix(fix))
}
