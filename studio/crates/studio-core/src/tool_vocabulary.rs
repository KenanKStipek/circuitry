//! What a step can give each tool, from the table that a check goes by. The editor completes with it.

use std::collections::BTreeMap;

use serde::Serialize;
use serde_json::Value;
use specta::Type;

use crate::vocabulary::{Key, KeyValue, texts_in};

const TOOLS: &str =
    include_str!("../../../../electricity/crates/electricity-schema/schema/tool-params.json");

/// These refuse the limit that every other tool has.
const WITHOUT_LIMIT: [&str; 2] = ["ask", "cel"];

/// What there is to say of a tool's parameter besides what any key has.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Type)]
pub struct ToolParam {
    /// What its value can be, in words: `text or list of texts`.
    pub kind: String,
    /// What the tool takes without it.
    pub default: Option<String>,
    /// The same in words, where it isn't one value.
    pub default_about: Option<String>,
    /// It chooses what the tool does.
    pub is_mode: bool,
    /// The modes that it counts in; empty is all of them.
    pub modes: Vec<String>,
    /// The modes that it is needed in, for one that isn't `required` in all that it counts in.
    pub needed_in: Vec<String>,
    pub only_with: Option<ParamCondition>,
    pub needed_with: Option<ParamCondition>,
    pub one_of: Vec<ParamGroup>,
    /// Its value has entries with names of the document's own, and these have the `keys`.
    pub has_own_names: bool,
}

/// Another parameter that has one of `values`, or, without values, is there at all.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Type)]
pub struct ParamCondition {
    pub param: String,
    pub values: Vec<String>,
}

/// Parameters that a step gives one of.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Type)]
pub struct ParamGroup {
    /// The other ones.
    pub others: Vec<String>,
    /// The modes that it is so in; empty is all of them.
    pub modes: Vec<String>,
    pub needed: bool,
    /// Each of them counts when there are more.
    pub all_count: bool,
}

/// The tools and their parameters, by the words that the vocabulary has for them.
pub(crate) struct ToolVocabulary {
    /// Each tool, as a value of `provider`.
    pub tools: Vec<KeyValue>,
    /// The parameters of each tool (`tool.params.fs`), and what is in them
    /// (`tool.params.ask.fields`).
    pub sets: BTreeMap<String, Vec<Key>>,
}

pub(crate) fn tool_vocabulary() -> ToolVocabulary {
    let file: Value = serde_json::from_str(TOOLS).unwrap_or_else(|error| {
        // A test reads it, so it can't be wrong in an app that was built.
        unreachable!("the tools' table: {error}")
    });
    let mut reader = Reader {
        kinds: &file["kinds"],
        sets: BTreeMap::new(),
    };
    let mut tools = Vec::new();
    for (name, tool) in file["tools"].as_object().into_iter().flatten() {
        let set = format!("tool.params.{name}");
        reader.read(&set, tool, &tool["params"]);
        if !WITHOUT_LIMIT.contains(&name.as_str()) {
            reader.sets.entry(set).or_default().push(limit());
        }
        // An old name goes on working, and isn't one to choose.
        if tool["old_name_of"].is_string() {
            continue;
        }
        tools.push(KeyValue {
            text: name.clone(),
            about: text(tool, "about"),
            only_in_cof: tool["electricity"] == false,
        });
    }
    ToolVocabulary {
        tools,
        sets: reader.sets,
    }
}

/// Every tool has it, so it isn't in the table.
fn limit() -> Key {
    Key {
        name: "max_output_mb".to_string(),
        about: Some("The most that the step may bring back, in MB.".to_string()),
        required: false,
        values: Vec::new(),
        keys: None,
        list: false,
        param: Some(ToolParam {
            kind: "number".to_string(),
            default_about: Some("what your config says, else 10".to_string()),
            ..ToolParam::default()
        }),
    }
}

struct Reader<'t> {
    /// Each kind of value, and how to say it.
    kinds: &'t Value,
    sets: BTreeMap<String, Vec<Key>>,
}

impl Reader<'_> {
    /// The `params` under the name `set`. What belongs together, and the modes, are of the `tool`.
    fn read(&mut self, set: &str, tool: &Value, params: &Value) {
        let mut keys = Vec::new();
        for param in params.as_array().into_iter().flatten() {
            let name = text(param, "name").unwrap_or_default();
            let kinds = texts_in(&param["kinds"]);
            let inner = param["each"].is_array().then(|| format!("{set}.{name}"));
            if let Some(inner) = &inner {
                self.read(inner, &Value::Null, &param["each"]);
            }
            let in_words = kinds.iter().filter_map(|kind| self.kinds[kind].as_str());
            keys.push(Key {
                about: text(param, "about"),
                required: param["needed"] == true,
                values: values(tool, param, &kinds),
                list: kinds.iter().all(|kind| kind.starts_with("list")),
                param: Some(ToolParam {
                    kind: in_words.collect::<Vec<_>>().join(" or "),
                    default: param.get("default").and_then(shown),
                    default_about: text(param, "default_about"),
                    is_mode: tool["mode_param"] == name.as_str(),
                    modes: texts_in(&param["modes"]),
                    needed_in: texts_in(&param["needed"]),
                    only_with: condition(&param["only_with"]),
                    needed_with: condition(&param["needed_with"]),
                    one_of: groups_with(tool, &name),
                    has_own_names: inner.is_some() && kinds == ["mapping"],
                }),
                keys: inner,
                name,
            });
        }
        self.sets.insert(set.to_string(), keys);
    }
}

fn values(tool: &Value, param: &Value, kinds: &[String]) -> Vec<KeyValue> {
    if kinds == ["bool"] {
        return ["true", "false"].map(KeyValue::from).into();
    }
    let modes = tool["modes"].as_array().into_iter().flatten();
    let modes: Vec<&Value> = modes
        .filter(|_| tool["mode_param"] == param["name"])
        .collect();
    let values = param["values"].as_array().into_iter().flatten();
    values
        .map(|value| KeyValue {
            only_in_cof: false,
            text: written(value),
            about: modes
                .iter()
                .find(|mode| mode["name"] == *value)
                .and_then(|mode| text(mode, "about")),
        })
        .collect()
}

fn plain(value: &Value) -> String {
    let text = value.as_str().map(str::to_string);
    text.unwrap_or_else(|| value.to_string())
}

/// As one writes it in YAML, where a text that would be read as something else has quotes.
fn written(value: &Value) -> String {
    let Some(text) = value.as_str() else {
        return value.to_string();
    };
    let is_itself = electricity_yaml::load_yaml_last_key_wins(text)
        .is_ok_and(|read| read.as_str().is_some_and(|read| read == text));
    match is_itself {
        true => text.to_string(),
        false => value.to_string(),
    }
}

/// A default as a person reads it; nothing for `null`.
fn shown(value: &Value) -> Option<String> {
    match value {
        Value::Null => None,
        Value::Array(items) => {
            let items: Vec<String> = items.iter().filter_map(shown).collect();
            Some(items.join(", "))
        }
        value => Some(written(value)),
    }
}

fn condition(when: &Value) -> Option<ParamCondition> {
    let values = when["values"].as_array().into_iter().flatten();
    Some(ParamCondition {
        param: text(when, "param")?,
        values: values.map(plain).collect(),
    })
}

/// What `name` belongs together with.
fn groups_with(tool: &Value, name: &str) -> Vec<ParamGroup> {
    let groups = tool["one_of"].as_array().into_iter().flatten();
    groups
        .filter_map(|group| {
            let mut others = texts_in(&group["names"]);
            let at = others.iter().position(|other| other == name)?;
            others.remove(at);
            Some(ParamGroup {
                others,
                modes: texts_in(&group["modes"]),
                needed: group["needed"] == true,
                all_count: group["more"] == "all",
            })
        })
        .collect()
}

fn text(of: &Value, key: &str) -> Option<String> {
    of[key].as_str().map(str::to_string)
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::document::inspect;
    use crate::vocabulary::vocabulary;

    fn key(set: &str, name: &str) -> (Key, ToolParam) {
        let all = vocabulary();
        let found = all[set].iter().find(|key| key.name == name);
        let key = found.unwrap_or_else(|| panic!("{set} has no {name}"));
        (key.clone(), key.param.clone().unwrap_or_default())
    }

    #[test]
    fn a_step_can_name_each_tool_and_give_it_what_the_table_says() {
        let all = vocabulary();
        let provider = all["tool"].iter().find(|key| key.name == "provider");
        let tools = &provider.unwrap().values;
        assert!(tools.len() > 70);
        for tool in tools {
            assert!(tool.about.is_some(), "{}", tool.text);
            assert!(all.contains_key(&format!("tool.params.{}", tool.text)));
        }

        let only_in_cof = |name: &str| {
            let tool = tools.iter().find(|tool| tool.text == name);
            tool.unwrap().only_in_cof
        };
        assert!(only_in_cof("notion") && !only_in_cof("fs"));

        let (mode, more) = key("tool.params.notion", "mode");
        assert!(more.is_mode);
        assert_eq!(more.default.as_deref(), Some("query_database"));
        assert_eq!(mode.values[2].text, "create_page");
        let about = mode.values[2].about.as_deref();
        assert_eq!(about, Some("Adds a row to a database."));

        let (properties, more) = key("tool.params.notion", "properties");
        assert!(properties.required && properties.about.is_some());
        assert_eq!(more.kind, "mapping");
        assert_eq!(more.modes, ["create_page"]);

        let (_, more) = key("tool.params.notion", "data_source_id");
        assert_eq!(more.one_of[1].others, ["parent_id"]);
        assert_eq!(more.one_of[1].modes, ["create_page"]);
        assert!(more.one_of[1].needed && !more.one_of[1].all_count);

        let (input, more) = key("tool.params.json", "input");
        assert!(!input.required);
        assert_eq!(more.needed_in, ["parse"]);

        let (_, more) = key("tool.params.uuid", "namespace");
        let version_5 = ParamCondition {
            param: "version".to_string(),
            values: vec!["5".to_string()],
        };
        assert_eq!(more.needed_with, Some(version_5));
    }

    #[test]
    fn what_is_in_a_parameter_has_a_set_of_its_own() {
        let (fields, more) = key("tool.params.ask", "fields");
        assert_eq!(fields.keys.as_deref(), Some("tool.params.ask.fields"));
        assert!(more.has_own_names && !fields.list);
        let (options, more) = key("tool.params.ask.fields", "options");
        let set = options.keys.unwrap();
        assert!(options.list && !more.has_own_names);
        assert!(key(&set, "value").0.required);
        // `params` of `http` is a parameter with that name, which takes anything.
        assert_eq!(key("tool.params.http", "params").0.keys, None);
    }

    #[test]
    fn a_value_is_written_so_that_it_is_read_as_what_it_is() {
        let texts = |set: &str, name: &str| {
            let values = key(set, name).0.values.into_iter();
            values.map(|value| value.text).collect::<Vec<_>>()
        };
        assert!(texts("tool.params.tar", "compression").contains(&"\"\"".to_string()));
        assert_eq!(texts("tool.params.uuid", "version"), ["1", "4", "5"]);
        assert_eq!(
            texts("tool.params.email_smtp", "content_type"),
            ["text/plain", "text/html"]
        );
        assert_eq!(texts("tool.params.ask", "other"), ["true", "false"]);
        assert_eq!(written(&"no".into()), "\"no\"");
        assert_eq!(written(&"5".into()), "\"5\"");
    }

    /// The limit isn't in the table, and the check knows it.
    #[test]
    fn the_limit_is_offered_for_the_tools_that_take_it() {
        for tool in tool_vocabulary().tools {
            let tool = tool.text;
            let text = format!(
                "effects:\n  - {{type: tool, name: x, provider: {tool}, params: {{max_output_mb: 5}}}}\n"
            );
            let problems = inspect(Path::new(""), "document.yml", &text, None).problems;
            let refused = problems
                .iter()
                .any(|problem| problem.message.contains("max_output_mb"));
            let keys = &vocabulary()[&format!("tool.params.{tool}")];
            let is_offered = keys.iter().any(|key| key.name == "max_output_mb");
            assert_eq!(is_offered, !refused, "{tool}: {problems:?}");
        }
    }
}
