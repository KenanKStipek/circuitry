//! `core/tool_param_check.py`: what is wrong with the `params` of a tool step,
//! from the tool's table, before the tool is called (#1179).
//!
//! An error is what the tool refuses. What it only leaves out is a warning, and
//! so is an error where an `on_error` lets the run go on. A value that is filled
//! in when the step runs is *open*: nothing is said about it, nor about what
//! depends on it.

use crate::compile::ask::known_when_it_runs;
use crate::document_text::Entry;
use crate::finding::{Code, Correction, Finding, messages};
use crate::library_sources::Registry;
use crate::provider_names::{PlacedEffect, get, normalized, old_tool_names, placed_effects};
use crate::state_ns::is_truthy;
use crate::structural::near_miss;
use crate::tool_params::{More, Needed, OneOf, Param, ToolParams, When, params_of};
use crate::use_children::{self, follow_use, load_child, start, trimmed_str_field};
use electricity_bytecode::secrets::is_secret_ref;
use electricity_value::difflib::only_close_name;
use electricity_value::pycompat::{is_py_whitespace, py_strip};
use electricity_value::{Dict, Value};
use indexmap::IndexMap;
use std::collections::{BTreeSet, HashSet};
use std::path::{Path, PathBuf};

/// These look at all of their `params` themselves when a document is checked,
/// with sentences of their own.
const CHECK_THEMSELVES: [&str; 2] = ["ask", "cel"];

/// The parameter that every tool has: the step's own limit.
const MAX_OUTPUT_MB: &str = "max_output_mb";

/// `plugins/systemone.py::HOST_SETTING_NAMES`: `systemone` refuses them itself,
/// and says why.
const HOST_SETTING_NAMES: [&str; 3] = ["base_url", "api_key_env", "allow_remote"];

/// The most characters of a value that a sentence shows.
const MAX_SHOWN: usize = 60;

/// One thing that is wrong with a step's `params`.
#[derive(Debug, Clone, PartialEq)]
pub struct ParamProblem {
    /// What is wrong, beginning with the tool or the parameter.
    pub sentence: String,
    code: Code,
    pub is_error: bool,
    /// The parameter it is about, if the step has it.
    pub key: Option<Value>,
    /// Which entry of its list.
    entry: Option<usize>,
    /// What to write instead: the name of the parameter for
    /// [`Code::UnknownKey`], else its value.
    meant: Option<String>,
    /// The step is refused for it whatever way the value came.
    pub is_strict: bool,
}

impl ParamProblem {
    /// The tool has no such parameter.
    pub fn is_unknown_name(&self) -> bool {
        self.code == Code::UnknownKey
    }
}

/// The errors and the warnings of a check.
#[derive(Debug, Default)]
pub(crate) struct ToolParamFindings {
    pub errors: Vec<Finding>,
    pub warnings: Vec<Finding>,
}

/// What a check says of the `params` of each tool step of *document*, but not
/// of those that *is_left_out*.
pub(crate) fn tool_param_findings(
    document: &Value,
    is_left_out: &dyn Fn(&PlacedEffect<'_>) -> bool,
) -> ToolParamFindings {
    let mut found = ToolParamFindings::default();
    placed_effects(document, &mut |step| {
        if is_left_out(step) {
            return;
        }
        for problem in problems_of_step(step.effect) {
            let list = match problem.is_error && !step.is_absorbed {
                true => &mut found.errors,
                false => &mut found.warnings,
            };
            list.push(placed(problem, step));
        }
    });
    found
}

/// What a run says of the `params` in its documents before the first step.
#[derive(Debug, Default)]
pub struct ToolParamsOfRun {
    /// The errors of the document itself, each with its step's place.
    pub refusals: Vec<String>,
    /// The names that no tool has (#1267), those of the documents that it uses
    /// as well.
    pub misspelled: Vec<String>,
}

/// *effects* are those of the run's profile: a step that it turns off, or gives
/// another tool, is left out, as its `params` aren't for the one that the
/// document names. *runtime* and *came_in* as in
/// [`crate::use_children::iter_use_children`].
pub fn tool_params_of_run(
    document: &Value,
    effects: Option<&IndexMap<String, Dict>>,
    entry: Entry<'_>,
    came_in: Option<&Path>,
    runtime: Option<&Value>,
) -> ToolParamsOfRun {
    let is_left_out = |step: &PlacedEffect<'_>| {
        let path = step.named_path.strip_prefix("prime.").unwrap_or_default();
        effects.into_iter().flatten().any(|(place, own)| {
            let rest = path.strip_prefix(place.as_str());
            let is_off = get(own, "enabled") == Some(&Value::Bool(false));
            (rest == Some("") && get(own, "provider").is_some())
                || (is_off && rest.is_some_and(|rest| rest.is_empty() || rest.starts_with('.')))
        })
    };
    let found = tool_param_findings(document, &is_left_out);
    let mut misspelled = misspelled_params(found.warnings);
    misspelled.extend(misspelled_params_of_used_documents(
        document,
        entry,
        came_in,
        runtime,
        &is_left_out,
    ));
    ToolParamsOfRun {
        refusals: messages(found.errors),
        misspelled: messages(misspelled),
    }
}

/// The errors alone, of a document that another one uses.
pub fn tool_param_refusals(document: &Value) -> Vec<String> {
    messages(tool_param_findings(document, &|_| false).errors)
}

/// `core/tool_param_check.py::misspelled_params`: those of the warnings that a
/// run says too, before its first step (#1267): of the names that no tool has.
fn misspelled_params(mut findings: Vec<Finding>) -> Vec<Finding> {
    findings.retain(|finding| finding.code == Code::UnknownKey);
    findings
}

/// The same of every document that *document* uses, itself or through another, and
/// the tools there that have another name now, each once and with its path. The place is that of the step of *document*
/// that leads there. What a template names isn't known yet.
pub(crate) fn misspelled_params_of_used_documents(
    document: &Value,
    entry: Entry<'_>,
    came_in: Option<&Path>,
    runtime: Option<&Value>,
    is_left_out: &dyn Fn(&PlacedEffect<'_>) -> bool,
) -> Vec<Finding> {
    // A mistake in the sources is said elsewhere.
    let registry = Registry::from_runtime(runtime).ok();
    let (folder, came_in) = start(Some(entry), came_in, runtime);
    let mut used = UsedDocuments {
        registry,
        runtime,
        root_folder: folder.clone().unwrap_or_default(),
        seen: HashSet::new(),
        found: Vec::new(),
    };
    let (folder, came_in) = (folder.as_deref(), came_in.as_deref());
    used.look_into(document, folder, came_in, None, is_left_out);
    used.found
}

struct UsedDocuments<'a> {
    registry: Option<Registry<'a>>,
    runtime: Option<&'a Value>,
    root_folder: PathBuf,
    /// Each with the folder it came in, as its paths can lead elsewhere from
    /// another one.
    seen: HashSet<(PathBuf, Option<PathBuf>)>,
    found: Vec<Finding>,
}

impl UsedDocuments<'_> {
    /// *step* is the place of the first document's step that leads to
    /// *document*, `None` for that document itself.
    fn look_into(
        &mut self,
        document: &Value,
        folder: Option<&Path>,
        came_in: Option<&Path>,
        step: Option<&str>,
        is_left_out: &dyn Fn(&PlacedEffect<'_>) -> bool,
    ) {
        let mut uses = Vec::new();
        placed_effects(document, &mut |placed| {
            let is_use = normalized(get(placed.effect, "type")).as_deref() == Some("use");
            if !is_use || is_left_out(placed) {
                return;
            }
            let mut named = ["ref", "path", "orchestration"]
                .into_iter()
                .filter_map(|field| {
                    let value = trimmed_str_field(placed.effect, field)?;
                    Some((use_children::Kind::of(field), value.to_string()))
                });
            if let Some(named) = named.next() {
                let own = step.or(placed.inline_in).unwrap_or(placed.place);
                uses.push((named, own.to_string()));
            }
        });
        for (named, step) in uses {
            let registry = self.registry.as_ref();
            let Some(there) = follow_use(&named, folder, came_in, registry, self.runtime) else {
                continue;
            };
            let path = there.file.path;
            if !self.seen.insert((path.clone(), there.came_in.clone())) {
                continue;
            }
            let child = load_child(&there.file.named);
            let shown = path.strip_prefix(&self.root_folder).unwrap_or(&path);
            let said = misspelled_params(tool_param_findings(&child, &|_| false).warnings);
            for said in messages(said).into_iter().chain(old_tool_names(&child)) {
                let sentence = format!("{}: {said}", shown.display());
                if !self.found.iter().any(|known| known.message == sentence) {
                    let finding = Finding::at(step.as_str(), Code::ChildDocument, sentence);
                    self.found.push(finding);
                }
            }
            let came_in = there.came_in.as_deref();
            self.look_into(&child, path.parent(), came_in, Some(&step), &|_| false);
        }
    }
}

/// The errors alone, each with the names on the way to its step: what a plan is
/// refused with.
pub fn tool_param_errors(document: &Value) -> Vec<String> {
    let mut errors = Vec::new();
    placed_effects(document, &mut |step| {
        if step.is_absorbed {
            return;
        }
        let problems = problems_of_step(step.effect);
        let refused = problems.into_iter().filter(|problem| problem.is_error);
        errors.extend(refused.map(|it| format!("{}: {}", step.named_path, it.sentence)));
    });
    errors
}

fn problems_of_step(effect: &Dict) -> Vec<ParamProblem> {
    if normalized(get(effect, "type")).as_deref() != Some("tool") {
        return Vec::new();
    }
    let is_given = |key: &&str| get(effect, key).is_some_and(|it| *it != Value::None);
    let given = Given {
        beside: ["prompt", "model"].into_iter().filter(is_given).collect(),
        has_params_json: is_given(&"params_json"),
        is_rendered: false,
    };
    let none = Dict::new();
    let params = get(effect, "params").and_then(Value::as_dict);
    let provider = get(effect, "provider").and_then(Value::as_str);
    param_problems(
        provider.unwrap_or_default(),
        params.unwrap_or(&none),
        &given,
    )
}

fn placed(problem: ParamProblem, step: &PlacedEffect<'_>) -> Finding {
    let sentence = format!("{}: {}", step.place, problem.sentence);
    if let Some(place) = step.inline_in {
        let sentence = format!("{place}.inline: {sentence}");
        return Finding::at(place, problem.code, sentence).with_key("inline");
    }
    let params = format!("{}.params", step.place);
    let Some(key) = problem.key.as_ref().and_then(Value::as_str) else {
        return Finding::at(params, problem.code, sentence);
    };
    if matches!(
        problem.code,
        Code::UnknownKey | Code::NoEffect | Code::ConflictingKeys
    ) {
        return Finding {
            fix: problem.meant.map(Correction::Rename),
            ..Finding::at(params, problem.code, sentence).with_key(key)
        };
    }
    let entry = problem.entry.map(|index| format!("[{index}]"));
    let place = format!("{params}.{key}{}", entry.unwrap_or_default());
    Finding {
        fix: problem.meant.map(Correction::Replace),
        ..Finding::at(place, problem.code, sentence)
    }
}

/// What else is known of a step besides its `params`.
#[derive(Debug, Default)]
pub struct Given<'a> {
    /// The parameters that it gives beside its `params`.
    pub beside: Vec<&'a str>,
    /// More can come when the step runs.
    pub has_params_json: bool,
    /// Everything is filled in: the step is about to run.
    pub is_rendered: bool,
}

/// What is wrong with *params* for the tool *provider*; nothing for one that
/// isn't Circuitry's own.
pub fn param_problems(provider: &str, params: &Dict, given: &Given<'_>) -> Vec<ParamProblem> {
    let tool = py_strip(provider).to_lowercase();
    if CHECK_THEMSELVES.contains(&tool.as_str()) {
        return Vec::new();
    }
    let Some(table) = params_of(&tool) else {
        return Vec::new();
    };
    let is_open_name = |key: &Value| key.as_str().is_some_and(|key| key.contains("{{"));
    let step = Step {
        name: Value::Str(tool.clone()).py_repr(),
        tool: &tool,
        table,
        params,
        given,
        has_open_name: params.keys().any(is_open_name),
        found: Vec::new(),
    };
    step.problems()
}

/// What is known of the mode of a step.
#[derive(Clone, Copy, Default)]
struct Mode<'a> {
    /// `None` for a tool without modes, and where it isn't known.
    name: Option<&'a str>,
    is_known: bool,
}

struct Step<'a> {
    tool: &'a str,
    /// The tool as a sentence has it.
    name: String,
    table: &'static ToolParams,
    params: &'a Dict,
    given: &'a Given<'a>,
    /// The name of a parameter is a template: it can be any of them.
    has_open_name: bool,
    found: Vec<ParamProblem>,
}

impl Step<'_> {
    fn is_open(&self, value: &Value) -> bool {
        self.is_filled_in(value) || is_secret_ref(value)
    }

    fn is_open_for(&self, param: &Param, value: &Value) -> bool {
        // A secret isn't filled in where only a text will do.
        match param.strict {
            true => self.is_filled_in(value),
            false => self.is_open(value),
        }
    }

    fn is_filled_in(&self, value: &Value) -> bool {
        !self.given.is_rendered && known_when_it_runs(value)
    }

    fn param(&self, name: &str) -> Option<&Value> {
        get(self.params, name).filter(|value| **value != Value::None)
    }

    fn is_given(&self, name: &str) -> bool {
        self.given.beside.contains(&name) || self.param(name).is_some()
    }

    fn problems(mut self) -> Vec<ParamProblem> {
        let table = self.table;
        let mode = self.mode();
        let mut meant = BTreeSet::new();
        for (key, value) in self.params {
            let Some(param) = key.as_str().and_then(|key| table.param(key)) else {
                self.unknown(key, mode, &mut meant);
                continue;
            };
            if *value == Value::None || self.is_open_for(param, value) || self.given.has_params_json
            {
                continue;
            }
            if Some(&param.name) == table.mode_param.as_ref() {
                if !is_nothing(value) {
                    self.value(param, value);
                }
            } else if !param.modes.is_empty() && mode.name.is_none() {
                continue;
            } else if !param.counts_in(mode.name) {
                self.not_in_this_mode(param, mode);
            } else if counts_as_nothing(param, value) {
                continue;
            } else if self.is_beside_what_it_needs(param, value) {
                self.value(param, value);
            }
        }
        if self.given.has_params_json {
            return self.found;
        }
        if !self.has_open_name {
            self.missing(mode, &meant);
        }
        for group in &table.one_of {
            if group.counts_in(mode.name) {
                self.more_than_one(group);
            }
        }
        self.not_together(mode);
        self.found
    }

    // The mode

    fn mode(&self) -> Mode<'static> {
        let Some(mode_param) = &self.table.mode_param else {
            return Mode {
                name: None,
                is_known: true,
            };
        };
        let written = self.param(mode_param);
        if self.given.has_params_json
            || self.has_open_name
            || written.is_some_and(|it| self.is_open(it))
        {
            return Mode::default();
        }
        let name = match written {
            None => self.table.default_mode(),
            Some(Value::Str(written)) if written.is_empty() => self.table.default_mode(),
            Some(written) => {
                let written = written.as_str().map(str::to_lowercase);
                let mut modes = self.table.modes.iter().map(String::as_str);
                modes.find(|name| written.as_deref() == Some(name))
            }
        };
        Mode {
            name,
            is_known: name.is_some(),
        }
    }

    /// `mode 'read'`.
    fn mode_named(&self, mode: Mode<'_>) -> Option<String> {
        let param = self.table.mode_param.as_deref()?;
        Some(format!("{param} {}", shown_text(mode.name?)))
    }

    fn in_mode(&self, mode: Mode<'_>) -> String {
        let named = self.mode_named(mode);
        named.map(|mode| format!(" in {mode}")).unwrap_or_default()
    }

    // Names

    fn unknown(&mut self, key: &Value, mode: Mode<'_>, meant: &mut BTreeSet<String>) {
        let text = key.as_str();
        if text.is_some_and(|key| key.contains("{{") || key == MAX_OUTPUT_MB) {
            return;
        }
        if self.tool == "systemone" && text.is_some_and(|key| HOST_SETTING_NAMES.contains(&key)) {
            return;
        }
        let params = self.table.params.iter();
        let takes: Vec<&str> = params
            .filter(|param| param.counts_in(mode.name) || !mode.is_known)
            .map(|param| param.name.as_str())
            .collect();
        let free: BTreeSet<String> = takes
            .iter()
            .chain([&MAX_OUTPUT_MB])
            .filter(|name| !self.is_given(name))
            .map(|name| name.to_string())
            .collect();
        let mut sentence = format!("the tool {} has no parameter {}", self.name, key.py_repr());
        let Some(close) = text.and_then(|key| near_miss(key, &free)) else {
            let whole = match self.mode_named(mode) {
                Some(mode) => format!("In {mode} it"),
                None => "It".to_string(),
            };
            let takes = listed(takes.into_iter().map(shown_text), "and");
            sentence += &format!(": it is ignored. {whole} takes {takes}.");
            self.add(sentence, Code::UnknownKey, false, Some(key));
            return;
        };
        let is_needed = !self.given.has_params_json && self.needs(&close, mode);
        sentence += &format!(" — did you mean {}", shown_text(&close));
        sentence += match is_needed {
            true => ", which it needs?",
            false => "? As written it is ignored.",
        };
        meant.insert(close.clone());
        self.add(sentence, Code::UnknownKey, is_needed, Some(key))
            .meant = Some(close);
    }

    /// Whether the step can't work without *name*, which it doesn't have.
    fn needs(&self, name: &str, mode: Mode<'_>) -> bool {
        self.table.param(name).is_some_and(|param| {
            self.is_needed(param, mode)
                || self
                    .groups_without_one(mode)
                    .any(|group| group.names.iter().any(|it| it == name))
        })
    }

    fn is_needed(&self, param: &Param, mode: Mode<'_>) -> bool {
        if self.goes_with_what_is_there(param).is_some() {
            return true;
        }
        match mode.is_known {
            true => param.needed_in(mode.name),
            false => matches!(param.needed, Needed::InEach(true)) && param.modes.is_empty(),
        }
    }

    /// Why *param* has to be there, if another parameter says so.
    fn goes_with_what_is_there<'p>(&self, param: &'p Param) -> Option<&'p When> {
        let when = param.needed_with.as_ref();
        when.filter(|when| self.holds(when) == Some(true))
    }

    fn groups_without_one(&self, mode: Mode<'_>) -> impl Iterator<Item = &'static OneOf> {
        self.table.one_of.iter().filter(move |group| {
            let counts = match mode.is_known {
                true => group.counts_in(mode.name),
                false => group.modes.is_empty(),
            };
            group.needed && counts && !group.names.iter().any(|name| self.is_given(name))
        })
    }

    fn missing(&mut self, mode: Mode<'_>, meant: &BTreeSet<String>) {
        let mut sentences = Vec::new();
        for param in &self.table.params {
            if self.is_given(&param.name)
                || meant.contains(&param.name)
                || !self.is_needed(param, mode)
            {
                continue;
            }
            let depends_on_mode = !param.modes.is_empty() || matches!(param.needed, Needed::In(_));
            let place = match self.goes_with_what_is_there(param) {
                Some(when) if !param.needed_in(mode.name) => with(when),
                _ if depends_on_mode => self.in_mode(mode),
                _ => String::new(),
            };
            let comma = if place.is_empty() { "" } else { "," };
            sentences.push(format!(
                "the tool {} needs {}, {}{comma}{place}.",
                self.name,
                shown_text(&param.name),
                a_kind(param)
            ));
        }
        for group in self.groups_without_one(mode) {
            if group.names.iter().any(|name| meant.contains(name)) {
                continue;
            }
            let place = match group.modes.is_empty() {
                true => String::new(),
                false => self.in_mode(mode),
            };
            let names = listed(group.names.iter().map(|name| shown_text(name)), "or");
            sentences.push(format!("the tool {} needs {names}{place}.", self.name));
        }
        for sentence in sentences {
            self.add(sentence, Code::MissingKey, true, None);
        }
    }

    // What doesn't count here

    fn not_in_this_mode(&mut self, param: &Param, mode: Mode<'_>) {
        let sentence = format!(
            "the tool {} doesn't use {}{}, only in {}: it is ignored.",
            self.name,
            shown_text(&param.name),
            self.in_mode(mode),
            listed(param.modes.iter().map(|mode| shown_text(mode)), "and")
        );
        self.about(param, sentence, Code::NoEffect, false);
    }

    fn is_beside_what_it_needs(&mut self, param: &Param, value: &Value) -> bool {
        let when = param.only_with.as_ref();
        let Some(when) = when.filter(|when| self.holds(when) == Some(false)) else {
            return true;
        };
        if is_nothing(value) {
            return false;
        }
        let ignored = if when.refused { "" } else { ": it is ignored" };
        let sentence = format!(
            "the tool {} takes {} only{}{ignored}.",
            self.name,
            shown_text(&param.name),
            with(when)
        );
        self.about(param, sentence, Code::NoEffect, when.refused);
        false
    }

    /// Whether *when* is so; `None` where only the run, a setting, or the tool
    /// says it.
    fn holds(&self, when: &When) -> Option<bool> {
        if self.has_open_name {
            return None;
        }
        let other = self.table.param(&when.param)?;
        let written = self.param(&when.param);
        if written.is_some_and(is_nothing) && !other.is_bool() {
            return None;
        }
        if when.values.is_empty() {
            // What the run fills in can turn out to be nothing.
            let is_open = written.is_some_and(|value| self.is_open(value));
            return (!is_open).then(|| self.is_given(&when.param));
        }
        let value = written.or(other.default.as_ref())?;
        if self.is_open(value) {
            return None;
        }
        Some(when.values.contains(&as_written(value, other)?))
    }

    fn more_than_one(&mut self, group: &OneOf) {
        // One that is true or false only counts when it is true, and one that
        // the run fills in can turn out to be nothing.
        let counts = |name: &&String| {
            let is_bool = self.table.param(name).is_some_and(Param::is_bool);
            self.param(name).is_some_and(|value| match is_bool {
                true => *value == Value::Bool(true),
                false => !is_nothing(value) && !self.is_open(value),
            })
        };
        let names: Vec<&String> = group.names.iter().filter(counts).collect();
        let [first, others @ ..] = names.as_slice() else {
            return;
        };
        if others.is_empty() {
            return;
        }
        match group.more {
            More::All => {}
            More::Refused => {
                let not_all = match others.len() {
                    1 => "both",
                    _ => "more than one of them",
                };
                let listed = listed(names.iter().map(|name| shown_text(name)), "or");
                let sentence = format!("the tool {} takes {listed}, not {not_all}.", self.name);
                let key = Value::Str(others[0].clone());
                self.add(sentence, Code::ConflictingKeys, true, Some(&key));
            }
            More::First => {
                for name in others {
                    let sentence = format!(
                        "the tool {} takes {} and then doesn't use {}: it is ignored.",
                        self.name,
                        shown_text(first),
                        shown_text(name)
                    );
                    let key = Value::Str(name.to_string());
                    self.add(sentence, Code::NoEffect, false, Some(&key));
                }
            }
        }
    }

    fn not_together(&mut self, mode: Mode<'_>) {
        for refusal in &self.table.refusals {
            let is_so = |when: &When| match Some(&when.param) == self.table.mode_param.as_ref() {
                true => mode
                    .name
                    .is_some_and(|name| when.values.contains(&Value::from(name))),
                false => self.holds(when) == Some(true),
            };
            if !refusal.when.iter().all(is_so) {
                continue;
            }
            let last = refusal
                .when
                .last()
                .map(|when| Value::Str(when.param.clone()));
            let sentence = format!("the tool {}: {}", self.name, refusal.says);
            self.add(sentence, Code::ConflictingKeys, true, last.as_ref());
        }
    }

    // Values

    fn value(&mut self, param: &Param, value: &Value) {
        let name = format!("{} of the tool {}", shown_text(&param.name), self.name);
        let kind = Kind::of(value);
        let fits = |wanted: &String| is_a(wanted, value, param.text_too);
        if !param.kinds.iter().any(fits) {
            let takes = |also: &String| also == "any" || also == kind.name();
            if param.takes_too.iter().any(takes) {
                return;
            }
            let ignored = if param.leaves_out {
                ": it is ignored"
            } else {
                ""
            };
            let sentence = format!(
                "{name} has to be {}, not {}{ignored}.{}",
                a_kind(param),
                kind.shown(),
                how_to_write_it(param, kind)
            );
            self.about(param, sentence, Code::WrongType, !param.leaves_out)
                .is_strict = param.strict;
            return;
        }
        let Value::List(entries) = value else {
            if !param.values.is_empty() {
                self.is_possible(param, value, None);
            }
            return;
        };
        let mut lists = param
            .kinds
            .iter()
            .filter_map(|kind| kind.strip_prefix("list["));
        let wanted = lists
            .next()
            .map_or("any", |kind| kind.trim_end_matches(']'));
        for (index, entry) in entries.iter().enumerate() {
            if self.is_open(entry) {
                continue;
            }
            if !param.any_entries && !is_a(wanted, entry, true) {
                let sentence = format!(
                    "{name} has to be {}, and entry {} is {}.",
                    a_kind(param),
                    index + 1,
                    Kind::of(entry).shown()
                );
                self.about(param, sentence, Code::WrongType, true).entry = Some(index);
                return;
            }
            if !param.values.is_empty() && !self.is_possible(param, entry, Some(index)) {
                return;
            }
        }
    }

    fn is_possible(&mut self, param: &Param, value: &Value, entry: Option<usize>) -> bool {
        let is_there = match &as_written(value, param) {
            None => true,
            Some(Value::Str(text)) => {
                let is_it = |value: &Value| match value.as_str() {
                    Some(value) if param.any_case => value.to_lowercase() == *text,
                    value => value == Some(text),
                };
                text.is_empty() || param.values.iter().any(is_it)
            }
            Some(value) => param.values.contains(value),
        };
        if is_there {
            return true;
        }
        let texts = param.values.iter().filter_map(Value::as_str);
        let texts: BTreeSet<String> = texts.map(str::to_string).collect();
        let close = value
            .as_str()
            .and_then(|text| only_close_name(text, &texts));
        let hint = match &close {
            Some(close) => format!(" — did you mean {}?", shown_text(close)),
            None => ".".to_string(),
        };
        let sentence = format!(
            "{} of the tool {} can't be {}{hint} It can be {}.",
            shown_text(&param.name),
            self.name,
            shown(value),
            listed(param.values.iter().map(shown), "or")
        );
        let problem = self.about(param, sentence, Code::InvalidValue, true);
        problem.entry = entry;
        problem.meant = close;
        false
    }

    fn about(
        &mut self,
        param: &Param,
        sentence: String,
        code: Code,
        is_error: bool,
    ) -> &mut ParamProblem {
        let key = Value::Str(param.name.clone());
        self.add(sentence, code, is_error, Some(&key))
    }

    fn add(
        &mut self,
        sentence: String,
        code: Code,
        is_error: bool,
        key: Option<&Value>,
    ) -> &mut ParamProblem {
        self.found.push(ParamProblem {
            sentence,
            code,
            is_error,
            key: key.cloned(),
            entry: None,
            meant: None,
            is_strict: false,
        });
        self.found.last_mut().expect("it was pushed just now")
    }
}

/// ` with 'save_to'`, ` when 'version' is 5`.
fn with(when: &When) -> String {
    let param = shown_text(&when.param);
    match when.values.as_slice() {
        [] => format!(" with {param}"),
        values => format!(
            " when {param} is {}",
            listed(values.iter().map(shown), "or")
        ),
    }
}

fn listed(names: impl Iterator<Item = String>, last: &str) -> String {
    let names: Vec<String> = names.collect();
    match names.as_slice() {
        [first @ .., end] if !first.is_empty() => format!("{} {last} {end}", first.join(", ")),
        names => names.concat(),
    }
}

fn shown(value: &Value) -> String {
    match value {
        Value::Bool(value) => value.to_string(),
        Value::Str(text) => shown_text(text),
        value => value.py_repr(),
    }
}

fn shown_text(text: &str) -> String {
    let text = match text.char_indices().nth(MAX_SHOWN) {
        Some((end, _)) => format!("{}...", &text[..end]),
        None => text.to_string(),
    };
    Value::Str(text).py_repr()
}

/// How a sentence says what *param* can be.
fn a_kind(param: &Param) -> String {
    let said = param.kinds.iter().map(|kind| match kind.as_str() {
        "text" => "a text",
        "int" => "a whole number",
        "number" => "a number",
        "bool" => "true or false",
        "ms" => "a number of milliseconds",
        "mapping" => "a mapping",
        "list" => "a list",
        "list[text]" => "a list of texts",
        "list[int]" => "a list of whole numbers",
        "list[number]" => "a list of numbers",
        "list[mapping]" => "a list of mappings",
        _ => "a value",
    });
    said.collect::<Vec<_>>().join(" or ")
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Null,
    Text,
    Number,
    Bool,
    List,
    Mapping,
    Date,
}

impl Kind {
    fn of(value: &Value) -> Kind {
        match value {
            Value::None => Kind::Null,
            Value::Str(_) => Kind::Text,
            Value::Int(_) | Value::Float(_) => Kind::Number,
            Value::Bool(_) => Kind::Bool,
            Value::List(_) => Kind::List,
            Value::Dict(_) => Kind::Mapping,
            Value::Bytes(_) | Value::Date(_) | Value::DateTime(..) => Kind::Date,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Kind::Null => "null",
            Kind::Text => "text",
            Kind::Number => "number",
            Kind::Bool => "bool",
            Kind::List => "list",
            Kind::Mapping => "mapping",
            Kind::Date => "date",
        }
    }

    fn shown(self) -> &'static str {
        match self {
            Kind::Null => "empty",
            Kind::Text => "a text",
            Kind::Number => "a number",
            Kind::Bool => "true or false",
            Kind::List => "a list",
            Kind::Mapping => "a mapping",
            Kind::Date => "a date",
        }
    }
}

/// Whether *value* is empty, false or 0. Many tools take that as if it weren't
/// there, and a template can render to it; one that refuses it says so itself.
fn is_nothing(value: &Value) -> bool {
    match value {
        Value::Str(text) => py_strip(text).is_empty(),
        value => !is_truthy(value),
    }
}

/// Whether the tool takes *value* as if *param* weren't there. For a strict
/// text, only an empty text can be that.
fn counts_as_nothing(param: &Param, value: &Value) -> bool {
    is_nothing(value) && (value.as_str().is_some() || !param.is_strict_text())
}

/// What makes a text of a value of *kind*, for a *param* that takes nothing else; or
/// how *param* is written, where its table says it.
fn how_to_write_it(param: &Param, kind: Kind) -> String {
    if let Some(written) = &param.written {
        return format!(" Write it as {written}.");
    }
    let said = match kind {
        Kind::List | Kind::Mapping if param.or_json => {
            " {from: <path>, as: json} passes it as JSON text."
        }
        Kind::List | Kind::Mapping => "",
        _ if param.takes_only_text() => {
            " Put it in quotes, or write \"{{prime.<step>.value}}\" for the value of a step."
        }
        _ => "",
    };
    said.to_string()
}

/// Whether a tool can take *value* where it wants the kind *wanted*. For a
/// number, true or false is 1 or 0, and a whole number loses its fraction.
fn is_a(wanted: &str, value: &Value, text_too: bool) -> bool {
    let kind = Kind::of(value);
    match (wanted, value) {
        ("any", _) => true,
        ("int" | "number" | "ms", Value::Str(text)) => {
            text_too && (!text.is_ascii() || is_number_text(text))
        }
        ("int" | "number" | "ms", _) => matches!(kind, Kind::Number | Kind::Bool),
        ("bool", Value::Str(text)) => text_too && bool_text(text).is_some(),
        _ if wanted.starts_with("list") => kind == Kind::List,
        _ => kind.name() == wanted,
    }
}

fn bool_text(text: &str) -> Option<bool> {
    py_strip(text).to_lowercase().parse().ok()
}

/// A text that a tool can read as a number: `5`, `-1_000`, `.5`, `1.5e3`.
fn is_number_text(text: &str) -> bool {
    let text = text.trim_matches(is_py_whitespace);
    let text = text.strip_prefix(['+', '-']).unwrap_or(text);
    let (number, exponent) = match text.split_once(['e', 'E']) {
        Some((number, exponent)) => (number, Some(exponent)),
        None => (text, None),
    };
    let digits = |text: &str| text.chars().all(|it| it.is_ascii_digit() || it == '_');
    let (whole, fraction) = number.split_once('.').unwrap_or((number, ""));
    let first = if whole.is_empty() { fraction } else { whole };
    let exponent_fits = exponent.is_none_or(|exponent| {
        let exponent = exponent.strip_prefix(['+', '-']).unwrap_or(exponent);
        !exponent.is_empty() && exponent.chars().all(|it| it.is_ascii_digit())
    });
    first.starts_with(|it: char| it.is_ascii_digit())
        && digits(whole)
        && digits(fraction)
        && exponent_fits
}

/// *value* as the table writes one of *param*'s; `None` where only the tool can
/// say what it is.
fn as_written(value: &Value, param: &Param) -> Option<Value> {
    if param.is_bool() {
        return match value {
            Value::Str(text) => bool_text(text).map(Value::Bool),
            Value::Bool(_) => Some(value.clone()),
            _ => None,
        };
    }
    if matches!(param.kinds.as_slice(), [kind] if matches!(kind.as_str(), "int" | "number" | "ms"))
    {
        return match value {
            Value::Str(text) if !text.is_empty() && text.bytes().all(|it| it.is_ascii_digit()) => {
                let digits = text.trim_start_matches('0');
                electricity_json::loads(if digits.is_empty() { "0" } else { digits }).ok()
            }
            Value::Int(_) => Some(value.clone()),
            _ => None,
        };
    }
    // The tool may take away the spaces around it.
    let text = py_strip(value.as_str()?);
    Some(Value::Str(match param.any_case {
        true => text.to_lowercase(),
        false => text.to_string(),
    }))
}
