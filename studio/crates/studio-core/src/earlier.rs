//! An earlier run that a new one starts from: what of it would be reused, and what a person has to
//! know before that. The engine's own code says where a run can begin (`electricity_vm::rewind`).

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use electricity_bytecode::Program;
use electricity_compiler::inspect::{Format, UsedBy};
use electricity_compiler::pipeline::{merged_runtime_block, post_state_checks, prepare_text};
use electricity_compiler::{CheckOptions, DocumentText, file_cache};
use electricity_config::{config_trust::config_digest, resolve_config_for_run};
use electricity_value::{Dict, Value};
use electricity_vm::exec::use_::child_loader;
use electricity_vm::rewind::{self, Rewound, Start};
use oscilloscope_core::format;
use oscilloscope_core::model;
use oscilloscope_core::observe::now_rfc3339;
use serde::Serialize;
use serde_json::Value as Json;
use specta::Type;

use crate::library_consent::run_place;
use crate::run_document::{RunDocument, pass_index};
use crate::run_reader::{Computer, RunFiles};
use crate::run_view::time_text;

/// What a new run doesn't do again, and doesn't pay again.
#[derive(Debug, Clone, PartialEq, Serialize, Type)]
pub struct Reused {
    pub steps: u32,
    /// `32.0s`
    pub time: String,
    /// `21.4 kt`
    pub tokens: String,
    /// `≥$0.06` when not every call said its price.
    pub cost: Option<String>,
    /// `9 steps · 32.0s · 21.4 kt · ≥$0.06`
    pub line: String,
}

/// Something to know before a run starts from a step of an earlier one. The start is refused until
/// somebody said yes to each: its `key` is in `asks`.
#[derive(Debug, Clone, PartialEq, Serialize, Type)]
pub struct StartNote {
    pub key: String,
    pub kind: StartNoteKind,
    pub text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Type)]
#[serde(rename_all = "kebab-case")]
pub enum StartNoteKind {
    /// The document isn't the one that ran.
    Changed,
    /// More runs again than the step.
    Again,
    /// A `finally:` of the earlier run has ended what the step may need.
    Cleaned,
    /// What runs again has the earlier run's time or id in a name.
    WritesOver,
    /// What a step that isn't a prompt does.
    Does,
}

/// Why no run can start there.
#[derive(Debug, Clone, PartialEq, Serialize, Type)]
pub struct CannotStart {
    pub text: String,
    /// The row that the sentence names instead.
    pub start_at: Option<String>,
}

impl From<String> for CannotStart {
    fn from(text: String) -> Self {
        CannotStart {
            text,
            start_at: None,
        }
    }
}

/// Where the new run begins.
#[derive(Debug, Clone, Copy)]
pub struct Beginning<'a> {
    /// The step's place in the state.
    pub step: &'a str,
    /// The step counts as finished with this value.
    pub value: Option<&'a str>,
    /// The run ends after the step, and the question after it: it is a try.
    pub is_try: bool,
}

pub struct Earlier {
    pub document: PathBuf,
    /// The document's text as it ran.
    pub text: String,
    /// As the engine saved it. It is copied for the new run, so that what was told is what starts.
    pub saved: Vec<u8>,
    pub state: Json,
    values: Value,
}

impl Earlier {
    pub fn of(files: &RunFiles) -> Result<Self, String> {
        let saved = std::fs::read(&files.state).or_else(|_| std::fs::read(&files.live_state));
        let saved = saved.map_err(|_| "The run has saved no state to start from")?;
        let state: Json = serde_json::from_slice(&saved).map_err(|error| error.to_string())?;
        let text = String::from_utf8_lossy(&saved);
        let values = electricity_json::loads(&text).map_err(|error| error.to_string())?;
        let named = model::orchestration_path(&state).map(PathBuf::from);
        let named = named.filter(|path| path.is_absolute());
        let document = files.document.clone().or(named);
        let document = document.ok_or("The run doesn't say which document it is of")?;
        let copy = files.document_copy.as_ref();
        let text = match copy.and_then(|copy| std::fs::read_to_string(copy).ok()) {
            Some(text) => text,
            None => {
                let name = document.file_name().unwrap_or_default().to_string_lossy();
                let text = std::fs::read_to_string(&document);
                let text = text.map_err(|error| format!("Can't read {name}: {error}"))?;
                let ran = state.pointer("/runtime/last_run/document_hash");
                if digest_of(&document, &text).as_deref() != ran.and_then(Json::as_str) {
                    return Err(format!(
                        "{name} has changed since this run, and nobody kept the text that ran. \
                         Run it once more"
                    ));
                }
                text
            }
        };
        Ok(Earlier {
            document,
            text,
            saved,
            state,
            values,
        })
    }

    pub fn node(&self, path: &str) -> Option<&Json> {
        node_in(&self.state, path)
    }

    /// What a run of *text*, in the place of the document, reuses when it begins there.
    pub fn rewind(
        &self,
        text: &str,
        begins: Beginning<'_>,
        started_in: &Path,
        computer: &Computer,
    ) -> Result<Rewound, CannotStart> {
        let place = run_place(computer, started_in);
        let (home, variables) = (place.home.clone(), place.variables.clone());
        let _place = place.enter();
        let _files = file_cache::enter();
        let config = resolve_config_for_run(None, started_in, home.as_deref(), &variables);
        let config = config.map_err(|error| error.0)?.config;
        let options = CheckOptions {
            trust_document: true,
            skip_preflight: true,
            config_runtime: config.runtime,
            ..CheckOptions::default()
        };
        let (program, runtime) = compile(&self.document, text, &options)?;
        let folder = self.document.parent().unwrap_or(&self.document);
        let state = Rc::new(self.values.clone());
        let load = child_loader(&runtime, folder, &program, state);
        let prime = program.root.name.as_deref().unwrap_or("prime");
        let at = |value: &Value, name: &str| value.as_dict()?.get(&Value::from(name)).cloned();
        let saved = at(&self.values, prime).unwrap_or(Value::None);
        let set: Vec<(String, Value)> = begins
            .value
            .map(|value| {
                let was = self.node(begins.step).and_then(|node| node.get("value"));
                let value = match was {
                    Some(Json::String(_)) => Value::from(value),
                    _ => electricity_json::loads(value).unwrap_or(Value::from(value)),
                };
                (begins.step.to_string(), value)
            })
            .into_iter()
            .collect();
        let from = set.is_empty().then_some(begins.step);
        let now = now_rfc3339();
        let rewound = rewind::rewind(&program.root, &saved, from, &set, load.as_ref(), &now)
            .map_err(|sentence| self.cannot(begins.step, &sentence))?;
        let start = Start::At {
            from_path: begins.step,
            prime: &rewound.prime,
            cursor: &rewound.cursor,
        };
        let ends = begins
            .is_try
            .then(|| rewind::until_error(&program.root, begins.step, &start, load.as_ref()));
        match ends.flatten() {
            Some(sentence) => Err(self.cannot(begins.step, &sentence)),
            None => Ok(rewound),
        }
    }

    /// The engine's sentence, for somebody who typed no option.
    fn cannot(&self, step: &str, sentence: &str) -> CannotStart {
        let told = sentence
            .strip_prefix("--from ")
            .or(sentence.strip_prefix("--until "))
            .or(sentence.strip_prefix("--set "));
        let told = told
            .and_then(|told| told.split_once(": "))
            .map(|(_, told)| told);
        let mut text = told.unwrap_or(sentence).to_string();
        let words = text.split(|c: char| !c.is_alphanumeric() && !matches!(c, '.' | '_' | '-'));
        let paths = words.map(|word| word.trim_end_matches('.'));
        let mut paths = paths.filter(|path| path.starts_with("prime.") && *path != step);
        let start_at = paths
            .rfind(|path| self.node(path).is_some())
            .map(str::to_string);
        if text.contains("from an older version") {
            text = "This run is from an older version of the engine, which didn't note what its \
                    steps wrote over. Run the document once more, or start before this group"
                .to_string();
        }
        let text = in_words(text.strip_suffix('.').unwrap_or(&text));
        CannotStart { text, start_at }
    }

    /// The step's own place in the document that ran, `effects[1].then[0].body[1]`.
    pub fn place_in_the_document(&self, step: &str) -> Option<String> {
        self.place_in(&self.text, step)
    }

    /// The same in *text*, which is what the document is now.
    pub fn place_in(&self, text: &str, step: &str) -> Option<String> {
        let document = RunDocument::read(text, &self.document);
        Some(document.step(step, &self.state)?.document_path.clone())
    }

    /// Why it has no place there.
    pub fn why_not_in_the_document(&self, step: &str) -> String {
        let document = RunDocument::read(&self.text, &self.document);
        let around = step.match_indices('.').map(|(at, _)| &step[..at]);
        let mut around = around.filter_map(|path| document.step(path, &self.state));
        let used = around.find_map(|it| it.uses.as_ref());
        let is_file = |name: &str| Format::of(Path::new(name)).is_some();
        match used.map(|used| (used.by, &used.document.text)) {
            Some((UsedBy::Path | UsedBy::Orchestration, file)) if is_file(file) => {
                format!("This step is in {file}, which the document uses. Change it there")
            }
            Some((UsedBy::Ref | UsedBy::Orchestration, name)) => format!(
                "This step is in {name}, which the document uses, so it can't be changed here. \
                 `cof eject {name}` makes a copy of your own"
            ),
            _ => "The document doesn't have this step itself: a model wrote it".to_string(),
        }
    }

    /// What of it is reused, by the engine's own sum and by the steps it names.
    pub fn reused(&self, rewound: &Rewound, begins: Beginning<'_>) -> Reused {
        let json = |value: &Value| serde_json::from_str::<Json>(&json_text(value));
        let edited = begins.value.and_then(|_| {
            // The state that the new run begins with, from the step's group on.
            let prime = json(&rewound.prime).ok()?;
            let (_, path) = begins.step.split_once('.')?;
            node_in(&prime, path).cloned()
        });
        let sums = json(&rewound.reused).unwrap_or_default();
        let steps = rewound.steps.iter().filter(|path| *path != begins.step);
        let steps = steps.filter_map(|path| self.node(path));
        let least = steps.any_unpriced();
        Reused::of(&without(&sums, edited.as_ref().as_slice()), least)
    }

    /// The paths of the tools that ran, and that a run after *rewound* starts once more.
    fn tools_again(&self, rewound: &Rewound, only: &dyn Fn(&str) -> bool) -> Vec<(String, &Json)> {
        let kept: BTreeSet<&str> = rewound.steps.iter().map(String::as_str).collect();
        let mut tools = Vec::new();
        tools_in(&self.state["prime"], "prime", &mut tools);
        tools.retain(|(path, _)| !kept.contains(path.as_str()) && only(path));
        tools
    }

    /// What a person has to know before a run starts there.
    pub fn notes(&self, rewound: &Rewound, begins: Beginning<'_>) -> Vec<StartNote> {
        let until = begins.is_try;
        let mut notes: Vec<StartNote> = Vec::new();
        let step = begins.step;
        let mut groups = Vec::new();
        for sentence in &rewound.notes {
            // `prime.fix starts again from its first step, because ...`
            let text = sentence.strip_suffix('.').unwrap_or(sentence);
            let group = text.split(' ').find(|word| word.starts_with("prime."));
            let cost = group.and_then(|group| self.spent_under(group, until.then_some(step)));
            groups.extend(group.map(str::to_string));
            let text = match cost {
                Some(cost) => format!("{text}. The last time that took {cost}"),
                None => text.to_string(),
            };
            notes.push(StartNote::new(StartNoteKind::Again, in_words(&text)));
        }
        let document = RunDocument::read(&self.text, &self.document);
        for (path, name) in document.cleaned_up_around(step, &self.state) {
            let node = self.node(&path).filter(|node| has_run(node));
            let did = node.and_then(does);
            let did = did.map_or(String::new(), |does| format!(": {does}"));
            // The engine runs it whenever a run ends, also after one step.
            let (kind, text) = match (node.is_some(), until) {
                (true, false) => (
                    StartNoteKind::Cleaned,
                    format!("{name} has run since, at the end of the earlier run{did}"),
                ),
                (true, true) => (
                    StartNoteKind::Cleaned,
                    format!(
                        "{name} has run since, at the end of the earlier run, and it runs at the \
                         end of a try too{did}"
                    ),
                ),
                (false, true) => (
                    StartNoteKind::Does,
                    format!("{name} runs at the end of a try, as at the end of any run"),
                ),
                (false, false) => continue,
            };
            notes.push(StartNote::new(kind, text));
        }
        // A group that was asked for as a whole: the engine has nothing to say of it.
        let is_group = |node: &&Json| children(node).next().is_some();
        if until
            && !groups.iter().any(|group| is_in(step, group))
            && self.node(step).filter(is_group).is_some()
            && let Some(cost) = self.spent_under(step, None)
        {
            let text = format!("{step} runs again as a whole. The last time that took {cost}");
            notes.push(StartNote::new(StartNoteKind::Again, in_words(&text)));
        }
        let runs = |path: &str| {
            let in_a_group = groups.iter().any(|group| is_in(path, group));
            // A step whose value is given doesn't run.
            let is_it = is_in(path, step) && begins.value.is_none();
            is_it || in_a_group || !until && path != step
        };
        let stamps = ["_timestamp", "_run_id"].map(|name| self.state[name].as_str());
        for (path, node) in self.tools_again(rewound, &runs) {
            if until && let Some(does) = does(node) {
                let text = format!("{path} does this again: {does}");
                let (name, rest) = text.split_at(path.len());
                let text = in_words(name) + rest;
                notes.push(StartNote::new(StartNoteKind::Does, text));
            }
            let mut names = BTreeSet::new();
            for stamp in stamps
                .into_iter()
                .flatten()
                .filter(|stamp| !stamp.is_empty())
            {
                words_with(&node["meta"]["params_rendered"], stamp, &mut names);
            }
            if !names.is_empty() {
                let names = Vec::from_iter(names).join(", ");
                let name = path.rsplit('.').next().unwrap_or(&path);
                notes.push(StartNote::new(
                    StartNoteKind::WritesOver,
                    format!(
                        "{name} runs again and uses the same name as the earlier run: {names}. \
                         What is there can be written over"
                    ),
                ));
            }
        }
        notes
    }

    /// What the steps in *group* have cost, up to the *last* one: `3 steps · 12.0s · 4.0 kt`.
    fn spent_under(&self, group: &str, last: Option<&str>) -> Option<String> {
        let ended = |path: &str| self.node(path)?.pointer("/meta/completed_at")?.as_str();
        let until = last.and_then(ended);
        let mut leaves = Vec::new();
        leaves_in(self.node(group)?, &mut leaves);
        leaves.retain(|node| {
            let ended = node.pointer("/meta/completed_at").and_then(Json::as_str);
            ended.is_some_and(|ended| until.is_none_or(|until| ended <= until))
        });
        let nothing = leaves.is_empty();
        let sums = sum_of(&leaves);
        (!nothing).then(|| Reused::of(&sums, leaves.into_iter().any_unpriced()).line)
    }
}

impl StartNote {
    pub fn new(kind: StartNoteKind, text: String) -> Self {
        StartNote {
            // Only a yes to these very words counts.
            key: format!("start:{}", config_digest(text.as_bytes())),
            kind,
            text,
        }
    }
}

impl Reused {
    /// From `runtime.last_run.reused`, or a sum with the same keys.
    pub fn of(sums: &Json, is_least: bool) -> Self {
        let number = |name: &str| sums[name].as_u64().unwrap_or(0);
        let steps = u32::try_from(number("effects")).unwrap_or(u32::MAX);
        let tokens = number("tokens_sent") + number("tokens_received");
        let cost = sums["cost_usd"].as_f64().filter(|cost| *cost > 0.0);
        let time = time_text(u32::try_from(number("ms")).unwrap_or(u32::MAX));
        let cost = cost.map(|cost| format::format_cost(cost, is_least));
        let count = if steps == 1 { "step" } else { "steps" };
        let line = [
            Some(format!("{steps} {count}")),
            Some(time.clone()),
            (tokens > 0).then(|| format::format_tokens(tokens)),
            cost.clone(),
        ];
        Reused {
            steps,
            time,
            tokens: format::format_tokens(tokens),
            cost,
            line: line.into_iter().flatten().collect::<Vec<_>>().join(" · "),
        }
    }
}

/// Whether a call among them used tokens and said no price.
pub trait Unpriced {
    fn any_unpriced(self) -> bool;
}

impl<'a, T: Iterator<Item = &'a Json>> Unpriced for T {
    fn any_unpriced(mut self) -> bool {
        self.any(|node| {
            let (sent, received) = model::node_tokens(&node["meta"]);
            let cost = node["meta"]["cost_usd"].as_f64().unwrap_or(0.0);
            sent + received > 0 && cost <= 0.0
        })
    }
}

fn compile(path: &Path, text: &str, options: &CheckOptions) -> Result<(Program, Value), String> {
    let text = DocumentText {
        bytes: text.as_bytes().to_vec(),
        read_from: path.to_path_buf(),
    };
    let loaded = prepare_text(path, text).map_err(|error| error.to_string())?;
    let runtime = merged_runtime_block(options, &loaded.document);
    let program =
        post_state_checks(&loaded, runtime.as_ref()).map_err(|error| error.to_string())?;
    Ok((program, runtime.unwrap_or(Value::Dict(Dict::new()))))
}

/// The checksum that a run of *text* has as its document's.
pub fn digest_of(path: &Path, text: &str) -> Option<String> {
    let text = DocumentText {
        bytes: text.as_bytes().to_vec(),
        read_from: path.to_path_buf(),
    };
    prepare_text(path, text).ok()?.content_digest()
}

fn json_text(value: &Value) -> String {
    electricity_json::dumps_default_str(value, electricity_json::WriteMode::COMPACT)
        .unwrap_or_default()
}

/// *sentence* with each path in it as the page shows it, `fix › pass 2 › review`.
pub fn in_words(sentence: &str) -> String {
    let words = sentence.split(' ').map(|word| {
        let path = word.trim_end_matches(['.', ',', ':', ';']);
        let Some(steps) = path.strip_prefix("prime.") else {
            return word.to_string();
        };
        let steps = steps
            .split('.')
            .filter(|step| !matches!(*step, "inner" | "generated"));
        let steps = steps.map(|step| match pass_index(step) {
            Some(pass) => format!("pass {}", pass + 1),
            None => step.to_string(),
        });
        steps.collect::<Vec<_>>().join(" › ") + &word[path.len()..]
    });
    words.collect::<Vec<_>>().join(" ")
}

fn node_in<'a>(state: &'a Json, path: &str) -> Option<&'a Json> {
    path.split('.').try_fold(state, |at, part| at.get(part))
}

/// The value of the step at *path*, as a text that gives it to another run.
pub fn value_in(state: &Json, path: &str) -> Option<String> {
    match node_in(state, path)?.get("value")? {
        Json::Null => None,
        Json::String(text) => Some(text.clone()),
        other => Some(other.to_string()),
    }
}

fn is_in(path: &str, group: &str) -> bool {
    let rest = path.strip_prefix(group);
    rest.is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
}

fn has_run(node: &Json) -> bool {
    node.pointer("/meta/completed_at")
        .is_some_and(Json::is_string)
}

fn children(node: &Json) -> impl Iterator<Item = (&String, &Json)> {
    let children = node.as_object().into_iter().flatten();
    // The last pass is there twice.
    children.filter(|(name, node)| {
        !matches!(name.as_str(), "meta" | "value" | "last" | "prev") && node.is_object()
    })
}

fn tools_in<'a>(node: &'a Json, path: &str, tools: &mut Vec<(String, &'a Json)>) {
    for (name, node) in children(node) {
        let path = format!("{path}.{name}");
        if node["meta"]["provider"].is_string() && has_run(node) {
            tools.push((path.clone(), node));
        }
        tools_in(node, &path, tools);
    }
}

fn leaves_in<'a>(node: &'a Json, leaves: &mut Vec<&'a Json>) {
    let mut inside = children(node).peekable();
    if inside.peek().is_none() && node["meta"].is_object() {
        leaves.push(node);
    }
    inside.for_each(|(_, node)| leaves_in(node, leaves));
}

/// *sums* without the *edited* steps. The engine counts those too, but nobody uses what they said.
pub fn without(sums: &Json, edited: &[&Json]) -> Json {
    let theirs = sum_of(edited);
    let number = |sums: &Json, name: &str| sums[name].as_u64().unwrap_or(0);
    let left = |name: &str| number(sums, name).saturating_sub(number(&theirs, name));
    let usd = |sums: &Json| sums["cost_usd"].as_f64().unwrap_or(0.0);
    let cost = usd(sums) - usd(&theirs);
    let tokens = number(sums, "tokens_sent") + number(sums, "tokens_received");
    serde_json::json!({
        "effects": left("effects"), "ms": left("ms"),
        "tokens_sent": tokens.saturating_sub(number(&theirs, "tokens_sent")),
        // Two sums of the same prices can differ in their last digits.
        "cost_usd": if cost < 1e-9 { 0.0 } else { cost },
    })
}

fn sum_of(leaves: &[&Json]) -> Json {
    let (mut ms, mut tokens, mut cost) = (0, 0, 0.0);
    for node in leaves {
        let meta = &node["meta"];
        let at = |name: &str| oscilloscope_core::diff::parse_instant(meta[name].as_str()?);
        let took = at("created_at").zip(at("completed_at"));
        ms += took.map_or(0, |(from, to)| (to - from).num_milliseconds().max(0));
        let (sent, received) = model::node_tokens(meta);
        tokens += sent + received;
        cost += meta["cost_usd"].as_f64().unwrap_or(0.0);
    }
    serde_json::json!({"effects": leaves.len(), "ms": ms, "tokens_sent": tokens, "cost_usd": cost})
}

/// The names in *value* that have *stamp* in them, as far as one can tell a name in a command.
fn words_with(value: &Json, stamp: &str, names: &mut BTreeSet<String>) {
    match value {
        Json::String(text) => {
            let words = text.split(|c: char| c.is_whitespace() || "'\"`;|&<>()=".contains(c));
            let words = words.filter(|word| word.contains(stamp));
            names.extend(words.map(str::to_string));
        }
        Json::Array(items) => items.iter().for_each(|item| words_with(item, stamp, names)),
        Json::Object(items) => items
            .values()
            .for_each(|item| words_with(item, stamp, names)),
        _ => {}
    }
}

/// What a tool did, with the values that it was given: its command, or the address.
pub fn does(node: &Json) -> Option<String> {
    let provider = node["meta"]["provider"].as_str()?;
    let params = &node["meta"]["params_rendered"];
    let text = |name: &str| match &params[name] {
        Json::Null => None,
        Json::String(text) => Some(text.clone()),
        other => Some(other.to_string()),
    };
    let said = match provider {
        "shell" => text("command").map(|command| {
            let args = params["args"].as_array().into_iter().flatten();
            let args = args.map(|arg| match arg.as_str() {
                Some(arg) if !arg.is_empty() && !arg.contains(char::is_whitespace) => arg.into(),
                Some(arg) => format!("'{arg}'"),
                None => arg.to_string(),
            });
            let words: Vec<String> = std::iter::once(command).chain(args).collect();
            words.join(" ")
        }),
        "http" => text("url").map(|url| {
            let method = text("method").unwrap_or_else(|| "GET".to_string());
            format!("{} {url}", method.to_uppercase())
        }),
        "fs" => text("path").map(|path| {
            let operation = text("operation").unwrap_or_default();
            format!("{operation} {path}").trim().to_string()
        }),
        _ => None,
    };
    let all = || (!params.is_null()).then(|| format!("{provider} {params}"));
    said.or_else(all).or_else(|| Some(provider.to_string()))
}
