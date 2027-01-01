//! Issue #428: `lint_warnings`, porting `core/lint.py::lint_orchestration` in
//! full -- deprecated effect-type/flow aliases, an effect named after its
//! own type, a tool's `params.args` entries YAML turned into a non-string
//! scalar, `min_iterations` on an `each` loop, `threshold:` on a built-in
//! `if`, and paths of state that read nothing (`path_lint.rs`). Advisory
//! only: nothing here ever turns a valid document invalid, and every message
//! is Circuitry's own, word for word.

use crate::DocumentOrigin;
use crate::finding::{Code, Correction, Finding, messages};
use crate::path_lint::{CHILD_KEYS, StatePaths};
use crate::prompt_files::{file_shaped, resolve_text_or_file};
use crate::provider_names::TOOLS_OF_A_KIND;
use crate::questions::is_ask;
use electricity_value::pycompat::py_strip;
use electricity_value::{Dict, Value};
use regex::Regex;
use std::sync::LazyLock;

/// `core/lint.py::CANONICAL_EFFECT_TYPES`.
const CANONICAL_EFFECT_TYPES: [&str; 9] = [
    "prompt",
    "dynamic",
    "if",
    "loop",
    "reflector",
    "tool",
    "use",
    "yield",
    "report",
];

/// `core/lint.py::DEPRECATED_EFFECT_TYPE_ALIASES`.
const DEPRECATED_EFFECT_TYPE_ALIASES: [(&str, &str); 1] = [("conditional", "if")];

/// `core/lint.py::DEPRECATED_FLOW_ALIASES`.
const DEPRECATED_FLOW_ALIASES: [(&str, &str); 4] = [
    ("chain_of_thought", "chain"),
    ("cot", "chain"),
    ("tree_of_thought", "tree"),
    ("tot", "tree"),
];

/// `core/lint.py::TYPE_KEYWORDS`: `CANONICAL_EFFECT_TYPES` plus every
/// deprecated effect-type alias.
fn is_type_keyword(name: &str) -> bool {
    CANONICAL_EFFECT_TYPES.contains(&name)
        || DEPRECATED_EFFECT_TYPE_ALIASES
            .iter()
            .any(|(alias, _)| *alias == name)
}

fn dict_get<'a>(dict: &'a Dict, key: &str) -> Option<&'a Value> {
    dict.get(&Value::Str(key.to_string()))
}

/// `core/lint.py::lint_orchestration`.
pub fn lint_warnings(document: &Value) -> Vec<String> {
    messages(lint_findings(document))
}

/// [`lint_warnings`], each with the effect it is about.
pub(crate) fn lint_findings(document: &Value) -> Vec<Finding> {
    let mut found = Vec::new();
    let Some(dict) = document.as_dict() else {
        return found;
    };

    check_flow(dict_get(dict, "flow"), "top level", &mut found);

    let effects = lint_effects_or_steps(dict);
    let paths = StatePaths::new(document, effects);
    walk(effects, "effects", &mut found, &paths);
    walk(dict_get(dict, "finally"), "finally", &mut found, &paths);
    loops_that_ask_again(effects, "effects", &mut found);
    let prompts = dict_get(dict, "prompts").and_then(Value::as_dict);
    for (name, text) in prompts.into_iter().flatten() {
        if let Value::Str(text) = text {
            found.extend(paths.prompt_warnings(text, &format!("prompts.{}", name.py_str())));
        }
    }

    found
}

/// `orch.get("effects")`, falling back to `orch.get("steps")` only when
/// `effects` isn't itself a list -- `core/lint.py`'s own `if not
/// isinstance(effects, Sequence) or isinstance(effects, (str, bytes)):
/// effects = orch.get("steps")`. Unlike `structural.rs`'s
/// `effects_or_steps` (which falls back only on `None`/absent), this
/// also falls back when `effects:` is present but not a list at all
/// (a mapping, a string, a number) -- a real, deliberate divergence
/// between the two modules that this port preserves exactly.
fn lint_effects_or_steps(dict: &Dict) -> Option<&Value> {
    match dict_get(dict, "effects") {
        Some(value @ Value::List(_)) => Some(value),
        _ => dict_get(dict, "steps"),
    }
}

fn walk(effects: Option<&Value>, path: &str, found: &mut Vec<Finding>, paths: &StatePaths) {
    let Some(Value::List(items)) = effects else {
        return;
    };
    for (index, effect) in items.iter().enumerate() {
        let Some(effect_dict) = effect.as_dict() else {
            continue;
        };
        let here = format!("{path}[{index}]");
        check_effect(effect_dict, &here, found, paths);
        for key in CHILD_KEYS {
            let child_path = format!("{here}.{key}");
            walk(dict_get(effect_dict, key), &child_path, found, paths);
        }
    }
}

/// `core/lint.py::prompt_file_warnings`: the tags in the files of prompts
/// (`{file: <path>}`) that put a whole step into the text. Apart from
/// [`lint_findings`], which reads no file.
pub(crate) fn prompt_file_warnings(document: &Value, origin: &DocumentOrigin) -> Vec<Finding> {
    let mut found = Vec::new();
    let Some(dict) = document.as_dict() else {
        return found;
    };
    let effects = lint_effects_or_steps(dict);
    let paths = StatePaths::new(document, effects);
    let mut look = |effect: Option<&Dict>, where_: &str, at: &str, value: &Value| {
        let file = file_shaped(value).and_then(Value::as_str);
        if let (Some(file), Ok(text)) = (file, resolve_text_or_file(value, "file", origin)) {
            found.extend(paths.file_warnings(effect, where_, at, file, &text));
        }
    };
    let mut of_effect = |effect: &Dict, where_: &str| {
        if let Some(template) = dict_get(effect, "template") {
            look(Some(effect), where_, "template", template);
        }
        if let Some(Value::List(messages)) = dict_get(effect, "messages") {
            for (index, message) in messages.iter().enumerate() {
                let content = message.as_dict().and_then(|it| dict_get(it, "content"));
                if let Some(content) = content {
                    let at = format!("messages[{index}].content");
                    look(Some(effect), where_, &at, content);
                }
            }
        }
    };
    each_effect(effects, "effects", &mut of_effect);
    each_effect(dict_get(dict, "finally"), "finally", &mut of_effect);
    let prompts = dict_get(dict, "prompts").and_then(Value::as_dict);
    for (name, value) in prompts.into_iter().flatten() {
        look(None, &format!("prompts.{}", name.py_str()), "", value);
    }
    found
}

/// `core/lint.py::_each_effect`: every effect in the list at *path*, those in
/// others too, and where it is.
fn each_effect(effects: Option<&Value>, path: &str, look: &mut impl FnMut(&Dict, &str)) {
    let Some(Value::List(items)) = effects else {
        return;
    };
    for (index, effect) in items.iter().enumerate() {
        if let Some(effect) = effect.as_dict() {
            let here = format!("{path}[{index}]");
            look(effect, &here);
            for key in CHILD_KEYS {
                each_effect(dict_get(effect, key), &format!("{here}.{key}"), look);
            }
        }
    }
}

/// `core/lint.py::_loops_that_ask_again`: the loops without a name that have an `ask` in
/// them, however deep, but for those where a name is no way out.
fn loops_that_ask_again(effects: Option<&Value>, path: &str, found: &mut Vec<Finding>) {
    let Some(Value::List(items)) = effects else {
        return;
    };
    for (index, effect) in items.iter().enumerate() {
        let Some(effect) = effect.as_dict() else {
            continue;
        };
        let restarts = dict_get(effect, "resume").and_then(Value::as_str) == Some("restart");
        let effect_type = lowered(effect, "type");
        if restarts || effect_type.as_deref() == Some("reflector") {
            continue;
        }
        let here = format!("{path}[{index}]");
        let is_empty = |name: &Value| name.is_none() || name.as_str() == Some("");
        let has_name = dict_get(effect, "name").is_some_and(|name| !is_empty(name));
        if effect_type.as_deref() == Some("loop") && !has_name {
            let mut asks: Option<String> = None;
            each_effect(dict_get(effect, "body"), "", &mut |step, _| {
                let is_ask = lowered(step, "type").as_deref() == Some("tool")
                    && dict_get(step, "provider")
                        .and_then(Value::as_str)
                        .is_some_and(is_ask);
                if is_ask && asks.is_none() {
                    asks = Some(dict_get(step, "name").map_or("None".to_string(), Value::py_str));
                }
            });
            if let Some(name) = asks {
                let message = format!(
                    "{here}: this loop has no name, so after a restart it begins again, and \
                     '{name}' in it asks again, whatever was answered. Give the loop a name, \
                     and the run goes on in the pass in which it was."
                );
                found.push(Finding::at(&here, Code::AsksAgain, message).with_key("type"));
            }
        }
        for key in CHILD_KEYS.into_iter().filter(|key| *key != "finally") {
            loops_that_ask_again(dict_get(effect, key), &format!("{here}.{key}"), found);
        }
    }
}

/// `core/lint.py::splitting_merge_warnings`: each prompt that splitting can take
/// apart, by *runtime* or by its own `split.budget_tokens`, and whose output
/// can't be put together without a `split.merge.template`.
pub(crate) fn splitting_merge_findings(document: &Value, runtime: Option<&Value>) -> Vec<Finding> {
    let mut found = Vec::new();
    let settings = electricity_config::resolve_complexity_settings(runtime);
    let (Ok(settings), Some(dict)) = (settings, document.as_dict()) else {
        return found;
    };
    let is_enabled = settings.splitting.enabled;
    let effects = lint_effects_or_steps(dict);
    walk_prompts(effects, "effects", is_enabled, &mut found);
    walk_prompts(dict_get(dict, "finally"), "finally", is_enabled, &mut found);
    found
}

fn walk_prompts(effects: Option<&Value>, path: &str, is_enabled: bool, found: &mut Vec<Finding>) {
    let Some(Value::List(items)) = effects else {
        return;
    };
    for (index, effect) in items.iter().enumerate() {
        let Some(effect) = effect.as_dict() else {
            continue;
        };
        let here = format!("{path}[{index}]");
        if lowered(effect, "type").as_deref() == Some("prompt") {
            found.extend(missing_merge_template(effect, &here, is_enabled));
        }
        for key in CHILD_KEYS {
            let child_path = format!("{here}.{key}");
            walk_prompts(dict_get(effect, key), &child_path, is_enabled, found);
        }
    }
}

/// `core/lint.py::_check_prompt_needs_merge_template`.
fn missing_merge_template(effect: &Dict, place: &str, is_enabled: bool) -> Option<Finding> {
    let split = dict_get(effect, "split").and_then(Value::as_dict);
    let of_split = |key| split.and_then(|split| dict_get(split, key));
    if matches!(of_split("enabled"), Some(Value::Bool(false))) {
        return None;
    }
    let has_budget = of_split("budget_tokens").is_some_and(|budget| !budget.is_none());
    if !is_enabled && !has_budget {
        return None;
    }
    let prompt_type = lowered(effect, "prompt_type").unwrap_or_else(|| "text".to_string());
    let schema = dict_get(effect, "schema").and_then(Value::as_dict);
    let is_array = schema
        .and_then(|schema| dict_get(schema, "type"))
        .and_then(Value::as_str)
        == Some("array");
    if ["text", "array"].contains(&prompt_type.as_str()) || (prompt_type == "json" && is_array) {
        return None;
    }
    let template = of_split("merge")
        .and_then(Value::as_dict)
        .and_then(|merge| dict_get(merge, "template"))
        .and_then(Value::as_str);
    if template.is_some_and(|template| !py_strip(template).is_empty()) {
        return None;
    }
    let label = match dict_get(effect, "name").and_then(Value::as_str) {
        Some(name) if !name.is_empty() => format!("{place} ('{name}')"),
        _ => place.to_string(),
    };
    let reason = if is_enabled {
        "runtime.complexity.splitting is enabled"
    } else {
        "this prompt's own split.budget_tokens splits it"
    };
    let message = format!(
        "{label}: {reason} and prompt_type '{prompt_type}' has no split.merge.template — a split \
         over budget will record no_merge and run as-is (or fail under on_failure: fail)."
    );
    Some(Finding::at(place, Code::MissingMergeTemplate, message))
}

/// The text at *key*, without the spaces around it and in small letters. `None`
/// for one that is empty.
fn lowered(effect: &Dict, key: &str) -> Option<String> {
    let text = py_strip(dict_get(effect, key)?.as_str()?).to_lowercase();
    Some(text).filter(|text| !text.is_empty())
}

/// `core/lint.py::_check_tool_args`.
fn check_tool_args(params: Option<&Value>, where_: &str, warnings: &mut Vec<Finding>) {
    let Some(params_dict) = params.and_then(Value::as_dict) else {
        return;
    };
    let Some(Value::List(args)) = dict_get(params_dict, "args") else {
        return;
    };
    for (index, arg) in args.iter().enumerate() {
        if !matches!(
            arg,
            Value::None | Value::Bool(_) | Value::Int(_) | Value::Float(_)
        ) {
            continue;
        }
        let kind = if arg.is_none() {
            "null"
        } else {
            arg.type_name()
        };
        warnings.push(Finding::at(
            format!("{where_}.params.args[{index}]"),
            Code::NotAString,
            format!(
                "{where_}: params.args[{index}] is not a string — YAML read it as the {kind} \
             {}, so the tool receives the text '{}'. Quote it to pass exactly what you \
             wrote (unquoted, YAML turns 0x1 into 1, off into false and -0 into 0).",
                arg.py_repr(),
                arg.py_str()
            ),
        ));
    }
}

/// `core/lint.py::_check_tool_name`.
fn check_tool_name(effect: &Dict, where_: &str, warnings: &mut Vec<Finding>) {
    // What the two tools read in another way: the old one leaves it to psycopg.
    static IN_ANOTHER_WAY: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"%%|%\([^()]*\)[bt]").expect("static regex"));
    let Some(provider) = dict_get(effect, "provider").and_then(Value::as_str) else {
        return;
    };
    let written = py_strip(provider).to_lowercase();
    let Some((name, tool, kind)) = TOOLS_OF_A_KIND.iter().find(|(name, ..)| *name == written)
    else {
        return;
    };
    let params = dict_get(effect, "params").and_then(Value::as_dict);
    let statements = params.and_then(|params| dict_get(params, "statements")?.as_list());
    let entries = statements.unwrap_or(&[]).iter().filter_map(Value::as_dict);
    let is_the_same = !params.into_iter().chain(entries).any(|entry| {
        let sql = dict_get(entry, "sql").and_then(Value::as_str);
        sql.is_some_and(|sql| IN_ANOTHER_WAY.is_match(sql))
    });
    let found = Finding::at(
        where_,
        Code::Deprecated,
        format!(
            "{where_}: the tool '{name}' is an old name. Write 'provider: {tool}', and \
             'kind: {kind}' in its params. The old name goes on working."
        ),
    );
    let fix = is_the_same.then_some(Correction::ToolOfAKind { tool, kind });
    warnings.push(Finding {
        fix,
        ..found.with_key("provider")
    });
}

/// `core/lint.py::_check_flow`.
fn check_flow(flow: Option<&Value>, where_: &str, warnings: &mut Vec<Finding>) {
    let Some(Value::Str(flow)) = flow else {
        return;
    };
    let normalized = py_strip(flow).to_lowercase();
    if let Some((_, canonical)) = DEPRECATED_FLOW_ALIASES
        .iter()
        .find(|(alias, _)| *alias == normalized)
    {
        warnings.push(
            Finding::at(
                if where_ == "top level" { "" } else { where_ },
                Code::Deprecated,
                format!(
                    "{where_}: flow '{flow}' is a deprecated alias — write 'flow: {canonical}'. \
             Both parse; only '{canonical}' is documented."
                ),
            )
            .with_key("flow")
            .with_fix(Correction::Replace(canonical.to_string())),
        );
    }
}

/// `core/lint.py::_check_effect`.
fn check_effect(effect: &Dict, where_: &str, warnings: &mut Vec<Finding>, paths: &StatePaths) {
    let effect_type = match dict_get(effect, "type") {
        Some(Value::Str(s)) => py_strip(s).to_lowercase(),
        _ => String::new(),
    };

    if let Some((_, canonical)) = DEPRECATED_EFFECT_TYPE_ALIASES
        .iter()
        .find(|(alias, _)| *alias == effect_type)
    {
        warnings.push(
            Finding::at(
                where_,
                Code::Deprecated,
                format!(
                    "{where_}: type '{effect_type}' is a deprecated alias — write 'type: \
             {canonical}'. Both parse; only '{canonical}' is documented."
                ),
            )
            .with_key("type")
            .with_fix(Correction::Replace(canonical.to_string())),
        );
    }

    check_flow(dict_get(effect, "flow"), where_, warnings);

    if let Some(Value::Str(name)) = dict_get(effect, "name") {
        if is_type_keyword(&py_strip(name).to_lowercase()) {
            warnings.push(
                Finding::at(
                    where_,
                    Code::GenericName,
                    format!(
                        "{where_}: effect is named '{name}', which is an effect-type keyword. \
                 Name effects after the job they do (e.g. 'summarize_article'), not \
                 after their type — generic names collide when two of them end up \
                 siblings in the same scope."
                    ),
                )
                .with_key("name"),
            );
        }
    }

    warnings.extend(paths.warnings(effect, where_));

    if effect_type == "tool" {
        check_tool_name(effect, where_, warnings);
        check_tool_args(dict_get(effect, "params"), where_, warnings);
    }

    if effect_type == "loop"
        && effect.contains_key(&Value::Str("min_iterations".to_string()))
        && matches!(dict_get(effect, "each"), Some(Value::Dict(_)))
    {
        warnings.push(
            Finding::at(
                where_,
                Code::NoEffect,
                format!(
                    "{where_}: 'min_iterations' has no effect on an 'each' loop; it only \
             forces extra passes before a 'while' loop's condition is checked. An \
             'each' loop always runs once per collection element."
                ),
            )
            .with_key("min_iterations"),
        );
    }

    if (effect_type == "if" || effect_type == "conditional")
        && effect.contains_key(&Value::Str("threshold".to_string()))
    {
        warnings.push(
            Finding::at(
                where_,
                Code::NoEffect,
                format!(
                    "{where_}: 'threshold' has no effect — the built-in evaluator reads a \
             categorical yes/no with no calibrated confidence to cut, so it is \
             recorded on meta.threshold and never consulted. Deprecated: kept \
             schema-valid only so existing documents that set it keep passing; new \
             documents should not set it. A decision model's answer can be cut: \
             'mode: decision' takes a 'threshold' inside the condition."
                ),
            )
            .with_key("threshold"),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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

    fn str_(s: &str) -> Value {
        Value::Str(s.to_string())
    }

    fn int(n: i64) -> Value {
        Value::from(n)
    }

    #[test]
    fn deprecated_effect_type_alias_is_warned() {
        let doc = doc_with_effects(vec![effect(vec![
            ("type", str_("conditional")),
            ("name", str_("c")),
        ])]);
        let warnings = lint_warnings(&doc);
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("type 'conditional' is a deprecated alias"));
        assert!(warnings[0].contains("write 'type: if'"));
    }

    #[test]
    fn deprecated_flow_alias_at_top_level_is_warned() {
        let mut dict = Dict::new();
        dict.insert(Value::Str("flow".to_string()), str_("cot"));
        dict.insert(Value::Str("effects".to_string()), Value::List(vec![]));
        let warnings = lint_warnings(&Value::Dict(dict));
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].starts_with("top level: flow 'cot' is a deprecated alias"));
        assert!(warnings[0].contains("write 'flow: chain'"));
    }

    #[test]
    fn deprecated_flow_alias_on_an_effect_is_warned() {
        let doc = doc_with_effects(vec![effect(vec![
            ("type", str_("loop")),
            ("name", str_("poll")),
            ("flow", str_("tot")),
        ])]);
        let warnings = lint_warnings(&doc);
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].starts_with("effects[0]: flow 'tot' is a deprecated alias"));
        assert!(warnings[0].contains("write 'flow: tree'"));
    }

    #[test]
    fn effect_named_after_its_own_type_is_warned() {
        let doc = doc_with_effects(vec![effect(vec![
            ("type", str_("tool")),
            ("name", str_("tool")),
        ])]);
        let warnings = lint_warnings(&doc);
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("effect is named 'tool', which is an effect-type keyword"));
    }

    #[test]
    fn tool_args_yaml_scalar_gotchas_are_warned_with_what_the_tool_receives() {
        let mut params = Dict::new();
        params.insert(
            Value::Str("args".to_string()),
            Value::List(vec![int(1), Value::Bool(false), Value::None]),
        );
        let doc = doc_with_effects(vec![effect(vec![
            ("type", str_("tool")),
            ("name", str_("t")),
            ("params", Value::Dict(params)),
        ])]);
        let warnings = lint_warnings(&doc);
        assert_eq!(warnings.len(), 3);
        assert!(warnings[0].starts_with(
            "effects[0]: params.args[0] is not a string — YAML read it as the int 1, \
             so the tool receives the text '1'."
        ));
        assert!(warnings[1].contains("as the bool False, so the tool receives the text 'False'"));
        assert!(warnings[2].contains("as the null None, so the tool receives the text 'None'"));
    }

    #[test]
    fn string_tool_args_are_not_warned() {
        let mut params = Dict::new();
        params.insert(
            Value::Str("args".to_string()),
            Value::List(vec![str_("-p"), str_("0x1")]),
        );
        let doc = doc_with_effects(vec![effect(vec![
            ("type", str_("tool")),
            ("name", str_("t")),
            ("params", Value::Dict(params)),
        ])]);
        assert_eq!(lint_warnings(&doc), Vec::<String>::new());
    }

    #[test]
    fn min_iterations_on_each_loop_is_warned() {
        let mut each = Dict::new();
        each.insert(Value::Str("in".to_string()), str_("input.items"));
        let doc = doc_with_effects(vec![effect(vec![
            ("type", str_("loop")),
            ("name", str_("l")),
            ("each", Value::Dict(each)),
            ("min_iterations", int(5)),
        ])]);
        let warnings = lint_warnings(&doc);
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("'min_iterations' has no effect on an 'each' loop"));
    }

    #[test]
    fn min_iterations_on_while_loop_is_not_warned() {
        let mut while_ = Dict::new();
        while_.insert(Value::Str("mode".to_string()), str_("cel"));
        while_.insert(Value::Str("expr".to_string()), str_("true"));
        let doc = doc_with_effects(vec![effect(vec![
            ("type", str_("loop")),
            ("name", str_("l")),
            ("while", Value::Dict(while_)),
            ("min_iterations", int(1)),
        ])]);
        assert_eq!(lint_warnings(&doc), Vec::<String>::new());
    }

    #[test]
    fn if_threshold_is_always_warned() {
        let mut if_ = Dict::new();
        if_.insert(Value::Str("mode".to_string()), str_("cel"));
        if_.insert(Value::Str("expr".to_string()), str_("true"));
        let doc = doc_with_effects(vec![effect(vec![
            ("type", str_("if")),
            ("name", str_("c")),
            ("if", Value::Dict(if_)),
            ("threshold", Value::Float(0.7)),
        ])]);
        let warnings = lint_warnings(&doc);
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("'threshold' has no effect"));
    }

    #[test]
    fn if_without_threshold_is_not_warned() {
        let mut if_ = Dict::new();
        if_.insert(Value::Str("mode".to_string()), str_("cel"));
        if_.insert(Value::Str("expr".to_string()), str_("true"));
        let doc = doc_with_effects(vec![effect(vec![
            ("type", str_("if")),
            ("name", str_("c")),
            ("if", Value::Dict(if_)),
        ])]);
        assert_eq!(lint_warnings(&doc), Vec::<String>::new());
    }

    fn body_effect(name: &str, template: &str) -> Value {
        effect(vec![
            ("type", str_("prompt")),
            ("name", str_(name)),
            ("template", str_(template)),
        ])
    }

    #[test]
    fn fixed_iteration_inside_the_loop_it_names_is_warned() {
        let mut each = Dict::new();
        each.insert(Value::Str("in".to_string()), str_("input.items"));
        each.insert(Value::Str("as".to_string()), str_("item"));
        let doc = doc_with_effects(vec![effect(vec![
            ("type", str_("loop")),
            ("name", str_("outer")),
            ("each", Value::Dict(each)),
            (
                "body",
                Value::List(vec![
                    body_effect("first", "FIRST {{item}}"),
                    body_effect("second", "iter0=[{{prime.outer.iter_0.first.value}}]"),
                ]),
            ),
        ])]);
        let warnings = lint_warnings(&doc);
        let stale: Vec<&String> = warnings
            .iter()
            .filter(|w| w.contains("fixed pass"))
            .collect();
        assert_eq!(stale.len(), 1);
        assert!(stale[0].contains("prime.outer.iter_0"));
        assert!(stale[0].contains("{{prime.<step>.value}}"));
    }

    #[test]
    fn loop_qualified_sibling_path_never_resolves() {
        let mut each = Dict::new();
        each.insert(Value::Str("in".to_string()), str_("input.items"));
        each.insert(Value::Str("as".to_string()), str_("item"));
        let doc = doc_with_effects(vec![effect(vec![
            ("type", str_("loop")),
            ("name", str_("outer")),
            ("each", Value::Dict(each)),
            (
                "body",
                Value::List(vec![
                    body_effect("first", "FIRST {{item}}"),
                    body_effect("second", "loopname=[{{prime.outer.first.value}}]"),
                ]),
            ),
        ])]);
        let warnings = lint_warnings(&doc);
        let dead: Vec<&String> = warnings
            .iter()
            .filter(|w| w.contains("never resolves"))
            .collect();
        assert_eq!(dead.len(), 1);
        assert!(dead[0].contains("prime.outer.first"));
        assert!(dead[0].contains("{{prime.first.value}}"));
    }

    #[test]
    fn last_in_the_loop_body_is_warned() {
        let mut each = Dict::new();
        each.insert(Value::Str("in".to_string()), str_("input.items"));
        each.insert(Value::Str("as".to_string()), str_("item"));
        let doc = doc_with_effects(vec![effect(vec![
            ("type", str_("loop")),
            ("name", str_("review")),
            ("each", Value::Dict(each)),
            (
                "body",
                Value::List(vec![body_effect(
                    "refine",
                    "Base it on {{prime.review.last.refine.value}}",
                )]),
            ),
        ])]);
        let warnings = lint_warnings(&doc);
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("'prime.review.last'"));
        assert!(warnings[0].contains("previous pass at best"));
    }

    #[test]
    fn canonical_within_iteration_form_is_quiet() {
        let mut each = Dict::new();
        each.insert(Value::Str("in".to_string()), str_("input.items"));
        each.insert(Value::Str("as".to_string()), str_("item"));
        let doc = doc_with_effects(vec![effect(vec![
            ("type", str_("loop")),
            ("name", str_("outer")),
            ("each", Value::Dict(each)),
            (
                "body",
                Value::List(vec![
                    body_effect("first", "FIRST {{item}}"),
                    body_effect("second", "{{prime.first.value}}"),
                ]),
            ),
        ])]);
        assert_eq!(lint_warnings(&doc), Vec::<String>::new());
    }

    #[test]
    fn another_loops_finished_fixed_iteration_is_not_warned() {
        let mut each = Dict::new();
        each.insert(Value::Str("in".to_string()), str_("input.items"));
        each.insert(Value::Str("as".to_string()), str_("item"));
        let doc = doc_with_effects(vec![
            effect(vec![
                ("type", str_("loop")),
                ("name", str_("earlier")),
                ("each", Value::Dict(each.clone())),
                ("body", Value::List(vec![body_effect("seed", "S")])),
            ]),
            effect(vec![
                ("type", str_("loop")),
                ("name", str_("later")),
                ("each", Value::Dict(each)),
                (
                    "body",
                    Value::List(vec![body_effect(
                        "use_seed",
                        "{{prime.earlier.iter_0.seed.value}}",
                    )]),
                ),
            ]),
        ]);
        assert_eq!(lint_warnings(&doc), Vec::<String>::new());
    }

    #[test]
    fn non_mapping_document_lints_quietly() {
        assert_eq!(lint_warnings(&Value::None), Vec::<String>::new());
    }

    #[test]
    fn non_list_effects_with_no_list_steps_lints_quietly() {
        let mut dict = Dict::new();
        dict.insert(Value::Str("effects".to_string()), str_("not a list"));
        assert_eq!(lint_warnings(&Value::Dict(dict)), Vec::<String>::new());
    }

    #[test]
    fn non_mapping_entries_in_effects_are_skipped() {
        let doc = doc_with_effects(vec![Value::None, str_("nope"), int(3)]);
        assert_eq!(lint_warnings(&doc), Vec::<String>::new());
    }

    #[test]
    fn pathologically_long_loop_name_does_not_panic() {
        let long_name = "a".repeat(400_000);
        let mut each = Dict::new();
        each.insert(Value::Str("in".to_string()), str_("input.items"));
        each.insert(Value::Str("as".to_string()), str_("item"));
        let doc = doc_with_effects(vec![effect(vec![
            ("type", str_("loop")),
            ("name", str_(&long_name)),
            ("each", Value::Dict(each)),
            (
                "body",
                Value::List(vec![body_effect(
                    "step",
                    &format!("{{{{prime.{long_name}.last.step.value}}}}"),
                )]),
            ),
        ])]);
        let warnings = lint_warnings(&doc);
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("previous pass at best"));
    }
}
