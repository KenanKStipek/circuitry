//! `plugins/tool_params.py`: what each tool takes, from the file that Circuitry
//! writes for programs, `schema/tool-params.json`.

use crate::provider_names::get;
use electricity_value::{Dict, Value};
use std::collections::BTreeMap;
use std::sync::OnceLock;

/// Another parameter that decides: it has one of `values`, or, without values,
/// it is there at all.
#[derive(Debug)]
pub(crate) struct When {
    pub param: String,
    pub values: Vec<Value>,
    /// Otherwise the tool refuses the step; without this, it leaves the
    /// parameter out.
    pub refused: bool,
}

/// The modes a parameter has to be there in.
#[derive(Debug)]
pub(crate) enum Needed {
    /// In every mode that it counts in, or in none.
    InEach(bool),
    In(Vec<String>),
}

#[derive(Debug)]
pub(crate) struct Param {
    pub name: String,
    pub kinds: Vec<String>,
    pub needed: Needed,
    /// The modes it counts in; empty is all of them.
    pub modes: Vec<String>,
    pub default: Option<Value>,
    pub values: Vec<Value>,
    pub any_case: bool,
    /// A number, or true or false, can also be a text.
    pub text_too: bool,
    pub takes_too: Vec<String>,
    /// A value of another kind is left out; without this, the tool refuses it.
    pub leaves_out: bool,
    /// A value of another kind is refused just before the tool is called, too,
    /// whatever way it came.
    pub strict: bool,
    /// How it is written, for the sentence about a value of another kind.
    pub written: Option<String>,
    /// A list or a mapping can be meant as JSON text here.
    pub or_json: bool,
    pub any_entries: bool,
    pub only_with: Option<When>,
    pub needed_with: Option<When>,
}

impl Param {
    pub fn counts_in(&self, mode: Option<&str>) -> bool {
        self.modes.is_empty() || mode.is_some_and(|mode| self.modes.iter().any(|it| it == mode))
    }

    pub fn needed_in(&self, mode: Option<&str>) -> bool {
        match &self.needed {
            Needed::InEach(needed) => *needed && self.counts_in(mode),
            Needed::In(modes) => mode.is_some_and(|mode| modes.iter().any(|it| it == mode)),
        }
    }

    /// An empty list, `false` and 0 are no text either.
    pub fn is_strict_text(&self) -> bool {
        self.strict && self.kinds == ["text"]
    }

    pub fn takes_only_text(&self) -> bool {
        self.is_strict_text() && self.takes_too.is_empty()
    }

    pub fn is_bool(&self) -> bool {
        self.kinds == ["bool"]
    }
}

/// What becomes of more than one of the parameters that belong together.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum More {
    Refused,
    /// Only the first one counts.
    First,
    All,
}

/// Parameters that belong together: a step gives one of them.
#[derive(Debug)]
pub(crate) struct OneOf {
    pub names: Vec<String>,
    pub modes: Vec<String>,
    pub needed: bool,
    pub more: More,
}

impl OneOf {
    pub fn counts_in(&self, mode: Option<&str>) -> bool {
        self.modes.is_empty() || mode.is_some_and(|mode| self.modes.iter().any(|it| it == mode))
    }
}

/// Values that the tool takes, but not in the same step.
#[derive(Debug)]
pub(crate) struct Refusal {
    /// All of these have to be so. The last one is what the step has to change.
    pub when: Vec<When>,
    pub says: String,
}

#[derive(Debug)]
pub(crate) struct ToolParams {
    /// The parameter that chooses the mode, for a tool that has modes.
    pub mode_param: Option<String>,
    pub modes: Vec<String>,
    pub params: Vec<Param>,
    pub one_of: Vec<OneOf>,
    pub refusals: Vec<Refusal>,
}

impl ToolParams {
    pub fn param(&self, name: &str) -> Option<&Param> {
        self.params.iter().find(|param| param.name == name)
    }

    /// The mode of a step that names none.
    pub fn default_mode(&self) -> Option<&str> {
        self.param(self.mode_param.as_deref()?)?
            .default
            .as_ref()?
            .as_str()
    }
}

/// The table of *tool*, if it is one of Circuitry's own.
pub(crate) fn params_of(tool: &str) -> Option<&'static ToolParams> {
    static TABLES: OnceLock<BTreeMap<String, ToolParams>> = OnceLock::new();
    TABLES.get_or_init(read).get(tool)
}

fn read() -> BTreeMap<String, ToolParams> {
    let file = electricity_json::loads(electricity_schema::TOOL_PARAMS)
        .expect("the bundled table of the tools is JSON");
    let tools = file.as_dict().and_then(|file| get(file, "tools"));
    let tools = tools.and_then(Value::as_dict).into_iter().flatten();
    tools
        .filter_map(|(name, table)| {
            Some((name.as_str()?.to_string(), tool_params(table.as_dict()?)))
        })
        .collect()
}

fn tool_params(table: &Dict) -> ToolParams {
    let mode_param = get(table, "mode_param").and_then(Value::as_str);
    let modes = dicts(table, "modes").filter_map(|mode| text(mode, "name"));
    ToolParams {
        mode_param: mode_param.map(str::to_string),
        modes: modes.collect(),
        params: dicts(table, "params").map(param).collect(),
        one_of: dicts(table, "one_of").map(one_of).collect(),
        refusals: dicts(table, "refusals")
            .map(|refusal| Refusal {
                when: dicts(refusal, "when").filter_map(a_when).collect(),
                says: text(refusal, "says").unwrap_or_default(),
            })
            .collect(),
    }
}

fn param(param: &Dict) -> Param {
    let is_set = |key| get(param, key).and_then(Value::as_bool) == Some(true);
    Param {
        name: text(param, "name").unwrap_or_default(),
        kinds: texts(param, "kinds"),
        needed: match get(param, "needed") {
            Some(Value::List(_)) => Needed::In(texts(param, "needed")),
            needed => Needed::InEach(needed.and_then(Value::as_bool) == Some(true)),
        },
        modes: texts(param, "modes"),
        default: get(param, "default").cloned(),
        values: list(param, "values").to_vec(),
        any_case: is_set("any_case"),
        text_too: get(param, "text_too").is_none(),
        takes_too: texts(param, "takes_too"),
        leaves_out: is_set("leaves_out"),
        strict: is_set("strict"),
        written: text(param, "written"),
        or_json: is_set("or_json"),
        any_entries: is_set("any_entries"),
        only_with: when(param, "only_with"),
        needed_with: when(param, "needed_with"),
    }
}

fn when(param: &Dict, key: &str) -> Option<When> {
    a_when(get(param, key)?.as_dict()?)
}

fn a_when(when: &Dict) -> Option<When> {
    Some(When {
        param: text(when, "param")?,
        values: list(when, "values").to_vec(),
        refused: get(when, "refused").is_some(),
    })
}

fn one_of(group: &Dict) -> OneOf {
    OneOf {
        names: texts(group, "names"),
        modes: texts(group, "modes"),
        needed: get(group, "needed").and_then(Value::as_bool) == Some(true),
        more: match get(group, "more").and_then(Value::as_str) {
            Some("first") => More::First,
            Some("all") => More::All,
            _ => More::Refused,
        },
    }
}

fn list<'a>(from: &'a Dict, key: &str) -> &'a [Value] {
    match get(from, key) {
        Some(Value::List(values)) => values,
        _ => &[],
    }
}

fn dicts<'a>(from: &'a Dict, key: &str) -> impl Iterator<Item = &'a Dict> {
    list(from, key).iter().filter_map(Value::as_dict)
}

fn text(from: &Dict, key: &str) -> Option<String> {
    Some(get(from, key)?.as_str()?.to_string())
}

fn texts(from: &Dict, key: &str) -> Vec<String> {
    let values = list(from, key).iter();
    values
        .filter_map(|it| Some(it.as_str()?.to_string()))
        .collect()
}
