//! The keys that a document can have, with what each one means, from the schema and the tools' table
//! that a check goes by. The editor completes with them.

use std::collections::BTreeMap;

use serde::Serialize;
use serde_json::Value;
use specta::Type;

use crate::tool_vocabulary::{ToolParam, tool_vocabulary};

const SCHEMA: &str = include_str!(
    "../../../../electricity/crates/electricity-schema/schema/orchestration.schema.json"
);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Type)]
pub struct Key {
    pub name: String,
    /// What it is for. Not every key says it.
    pub about: Option<String>,
    /// A step or a document isn't complete without it.
    pub required: bool,
    /// The texts that can be its value, if it can only be one of a few.
    pub values: Vec<KeyValue>,
    /// The keys that its value has, or each item of its list: their name in the vocabulary.
    pub keys: Option<String>,
    /// Whether its value is a list.
    pub list: bool,
    /// What else there is to say of a tool's parameter.
    pub param: Option<ToolParam>,
}

/// One of the few that a key's value can be.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Type)]
pub struct KeyValue {
    /// As one writes it in the document.
    pub text: String,
    /// What it is for. Most of them don't say it.
    pub about: Option<String>,
    /// electricity doesn't have this tool.
    pub only_in_cof: bool,
}

impl<T: Into<String>> From<T> for KeyValue {
    fn from(text: T) -> KeyValue {
        KeyValue {
            text: text.into(),
            about: None,
            only_in_cof: false,
        }
    }
}

/// The keys of the document (`document`), of any step (`step`), of each type of step (`loop`), and of
/// what is in them (`loop.while`), and the parameters of each tool (`tool.params.fs`).
pub fn vocabulary() -> BTreeMap<String, Vec<Key>> {
    let schema: Value = serde_json::from_str(SCHEMA).unwrap_or_else(|error| {
        // A test reads it, so it can't be wrong in an app that was built.
        unreachable!("the document's schema: {error}")
    });
    let mut found = Reader {
        schema: &schema,
        sets: BTreeMap::new(),
    };
    found.read("document", &schema);
    let mut kinds = Vec::new();
    // The types are a ladder: `if` the type is this, `then` that, `else` the next one.
    let mut rung = found.definition("EffectDef");
    while let Some(then) = rung.get("then") {
        let names = &rung["if"]["properties"]["type"];
        for name in texts(names) {
            found.read(&name, then);
            kinds.push(name);
        }
        rung = &rung["else"];
    }
    let of_any = Key {
        name: "type".to_string(),
        about: Some("What kind of step it is.".to_string()),
        required: true,
        values: kinds.iter().map(KeyValue::from).collect(),
        keys: None,
        list: false,
        param: None,
    };
    for kind in &kinds {
        for key in found.sets.get_mut(kind).into_iter().flatten() {
            if key.name == "type" {
                *key = of_any.clone();
            }
        }
    }
    found.sets.insert("step".to_string(), vec![of_any]);
    let of_tools = tool_vocabulary();
    for key in found.sets.get_mut("tool").into_iter().flatten() {
        if key.name == "provider" {
            key.values = of_tools.tools.clone();
        }
    }
    found.sets.extend(of_tools.sets);
    found.sets
}

struct Reader<'s> {
    schema: &'s Value,
    sets: BTreeMap<String, Vec<Key>>,
}

impl<'s> Reader<'s> {
    fn definition(&self, name: &str) -> &'s Value {
        &self.schema["$defs"][name]
    }

    /// What a `$ref` stands for.
    fn followed(&self, schema: &'s Value) -> &'s Value {
        let name = schema["$ref"].as_str().and_then(|at| at.rsplit('/').next());
        name.map_or(schema, |name| self.definition(name))
    }

    /// The keys of `schema`, under the name `set`.
    fn read(&mut self, set: &str, schema: &'s Value) {
        let schema = self.followed(schema);
        let Some(properties) = schema["properties"].as_object() else {
            return;
        };
        let required = texts_in(&schema["required"]);
        let keys = properties
            .iter()
            .map(|(name, written)| {
                let meant = self.followed(written);
                let about = written["description"]
                    .as_str()
                    .or(meant["description"].as_str());
                let list = is_a(meant, "array");
                let (keys, values) = self.inside(&format!("{set}.{name}"), meant);
                Key {
                    name: name.clone(),
                    about: about.map(str::to_string),
                    required: required.contains(name),
                    values,
                    keys,
                    list,
                    param: None,
                }
            })
            .collect();
        self.sets.insert(set.to_string(), keys);
    }

    /// The keys and the texts that a value can have, whichever of its forms has some.
    fn inside(&mut self, set: &str, schema: &'s Value) -> (Option<String>, Vec<KeyValue>) {
        let steps = self.definition("EffectDef");
        let forms = ["oneOf", "anyOf"]
            .iter()
            .filter_map(|key| schema[key].as_array());
        let forms = forms.flatten().chain([schema]);
        let mut keys = None;
        let mut values = Vec::new();
        for form in forms {
            let form = self.followed(form);
            let form = match form.get("items") {
                Some(items) => self.followed(items),
                None => form,
            };
            if std::ptr::eq(form, steps) {
                keys = Some("step".to_string());
            } else if form["properties"].is_object() && keys.is_none() {
                self.read(set, form);
                keys = Some(set.to_string());
            }
            values.extend(texts(form).into_iter().map(KeyValue::from));
        }
        if is_a(schema, "boolean") {
            values.extend(["true", "false"].map(KeyValue::from));
        }
        (keys, values)
    }
}

fn is_a(schema: &Value, kind: &str) -> bool {
    schema["type"] == kind
}

/// The texts that a schema allows with `const` or `enum`.
fn texts(schema: &Value) -> Vec<String> {
    let one = schema["const"].as_str().map(str::to_string);
    one.into_iter().chain(texts_in(&schema["enum"])).collect()
}

pub(crate) fn texts_in(list: &Value) -> Vec<String> {
    let items = list.as_array().into_iter().flatten();
    items
        .filter_map(|item| item.as_str().map(str::to_string))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_has_the_keys_of_everything_that_can_be_written() {
        let all = vocabulary();
        let key = |set: &str, name: &str| {
            let found = all[set].iter().find(|key| key.name == name);
            found
                .unwrap_or_else(|| panic!("{set} has no {name}"))
                .clone()
        };
        assert!(key("document", "effects").required);
        assert_eq!(key("document", "effects").keys.as_deref(), Some("step"));
        assert!(key("document", "effects").list);
        let kinds = key("step", "type").values;
        for kind in [
            "prompt",
            "tool",
            "if",
            "loop",
            "reflector",
            "dynamic",
            "use",
            "yield",
            "report",
        ] {
            assert!(kinds.contains(&kind.into()), "{kind}");
            assert_eq!(key(kind, "type").values, kinds);
        }
        assert_eq!(key("loop", "while").keys.as_deref(), Some("loop.while"));
        assert_eq!(
            key("loop.while", "mode").values,
            ["model", "cel", "decision"].map(KeyValue::from)
        );
        assert_eq!(key("loop", "body").keys.as_deref(), Some("step"));
        assert!(key("loop", "max_iterations").about.is_some());
        assert_eq!(
            key("prompt", "template").keys.as_deref(),
            Some("prompt.template")
        );
        assert_eq!(key("prompt.template", "file").name, "file");
        assert!(key("loop.each", "in").required);
        // Every name of a set is one that is there.
        for keys in all.values() {
            for key in keys {
                assert!(key.keys.as_ref().is_none_or(|name| all.contains_key(name)));
            }
        }
    }
}
