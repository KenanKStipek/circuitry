//! An earlier run that a new one starts from: what of it would be reused, and what a person has to
//! know before that. The engine's own code says where a run can begin (`electricity_vm::rewind`).

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use electricity_bytecode::Program;
use electricity_compiler::inspect::{Format, Step, UsedBy};
use electricity_compiler::library::{consent_runtime, is_cached, library_root};
use electricity_compiler::pipeline::{
    Loaded, merged_runtime_block, post_state_checks, prepare_text,
};
use electricity_compiler::{CheckOptions, DocumentText, file_cache};
use electricity_config::{CircuitryConfig, config_trust::config_digest, resolve_config_for_run};
use electricity_value::{Dict, Value};
use electricity_vm::exec::use_::child_loader;
use electricity_vm::rewind::{self, Rewound};
use oscilloscope_core::format;
use oscilloscope_core::model;
use oscilloscope_core::observe::now_rfc3339;
use serde::Serialize;
use serde_json::Value as Json;
use sha2::{Digest, Sha256};
use specta::Type;

use crate::before_run::{Tools, tools_of};
use crate::cleaned_up::{Cleanup, Runs, Used, in_used_documents, noting};
use crate::keep_prompt::at_place;
use crate::library_consent::run_place;
use crate::run_document::{RunDocument, pass_index, starts_with_place};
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
    /// The document isn't the one that ran, or a file with a prompt of it isn't.
    Changed,
    /// More runs again than the step.
    Again,
    /// A `finally:` of the earlier run has ended what the step may need.
    Cleaned,
    /// What runs again has the earlier run's time or id in a name.
    WritesOver,
    /// What a step that isn't a prompt does, or can do.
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

/// How a run begins there, as it was worked out before it starts.
pub struct Start {
    pub rewound: Rewound,
    /// What a run of the text has as its document's checksum isn't what the earlier run has. The
    /// engine starts only when it is told that this is known.
    pub is_changed: bool,
    /// The same of the text that ran: a file with a prompt isn't what it was then.
    pub files_changed: bool,
    /// The checksums that the text and the text that ran have now.
    now: [Option<String>; 2],
    /// What a try can run in the step, and in each group that starts again with it.
    again: Vec<Again>,
    /// The steps of each `finally:` around the step in the documents that the document uses.
    cleaned: Vec<Cleanup>,
}

/// A step or a group that a try runs.
struct Again {
    /// Its place in the state, or that of the group around a loop without a name.
    path: String,
    /// The loop without a name, in the engine's words.
    unnamed: Option<String>,
    /// The `document_path`s of the document's steps that run with it.
    places: BTreeSet<String>,
    /// The document's step that holds it, if it isn't one of the document's own.
    holder: Option<String>,
    is_group: bool,
    tools: Tools,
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
                if !has_digest(prepare(&document, &text).ok().as_ref(), digest_in(&state)) {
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

    /// *look*s with the config of a run in *started_in*, and at each file only once.
    fn as_in_a_run<T>(
        started_in: &Path,
        computer: &Computer,
        look: impl FnOnce(CircuitryConfig) -> T,
    ) -> Result<T, String> {
        let place = run_place(computer, started_in);
        let (home, variables) = (place.home.clone(), place.variables.clone());
        let _place = place.enter();
        let _files = file_cache::enter();
        let config = resolve_config_for_run(None, started_in, home.as_deref(), &variables);
        Ok(look(config.map_err(|error| error.0)?.config))
    }

    /// *text* as the engine has it for a run. *stands_for* the document: it is the text of a try.
    fn loaded(&self, text: &str, stands_for: bool, runtime: Option<&Value>) -> Option<Loaded> {
        let loaded = prepare(&self.document, text).ok()?;
        if stands_for || !is_cached(&self.document, runtime) {
            return Some(loaded);
        }
        let came_in = library_root(&self.document, runtime);
        Some(loaded.from_the_library_cache(true, came_in))
    }

    fn files_changed(&self, runtime: Option<&Value>) -> bool {
        // Somebody can have started the run with a text for the document, too.
        let mut ways = [false, true].into_iter();
        !ways.any(|stands_for| {
            let loaded = self.loaded(&self.text, stands_for, runtime);
            has_digest(loaded.as_ref(), digest_in(&self.state))
        })
    }

    /// Whether a file with a prompt isn't what it was when the run began.
    pub fn has_changed_files(&self, started_in: &Path, computer: &Computer) -> bool {
        let look = |config: CircuitryConfig| self.files_changed(config.runtime.as_ref());
        Self::as_in_a_run(started_in, computer, look).unwrap_or(true)
    }

    /// How a run of *text*, in the place of the document, begins there.
    pub fn start(
        &self,
        text: &str,
        begins: Beginning<'_>,
        started_in: &Path,
        computer: &Computer,
    ) -> Result<Start, CannotStart> {
        Self::as_in_a_run(started_in, computer, |config| {
            let (rewound, cleaned) = self.rewind(text, begins, &config)?;
            let runtime = config.runtime.as_ref();
            let now = [text, &self.text].map(|text| self.loaded(text, begins.is_try, runtime));
            Ok(Start {
                is_changed: !has_digest(now[0].as_ref(), digest_in(&self.state)),
                files_changed: self.files_changed(runtime),
                now: now.map(|loaded| loaded?.content_digest()),
                again: self.again(text, &rewound, begins, runtime),
                cleaned,
                rewound,
            })
        })?
    }

    fn rewind(
        &self,
        text: &str,
        begins: Beginning<'_>,
        config: &CircuitryConfig,
    ) -> Result<(Rewound, Vec<Cleanup>), CannotStart> {
        let options = CheckOptions {
            trust_document: true,
            skip_preflight: true,
            config_runtime: config.runtime.clone(),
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
        let used = Used::new(RefCell::default());
        let noted = noting(load.clone(), used.clone());
        let rewound = rewind::rewind(&program.root, &saved, from, &set, noted.as_ref(), &now)
            .map_err(|sentence| self.cannot(begins.step, &sentence))?;
        let used = used.borrow();
        let cleaned = in_used_documents(&program.root, &used, &rewound.cursor, &self.state);
        let start = rewind::Start::At {
            from_path: begins.step,
            prime: &rewound.prime,
            cursor: &rewound.cursor,
        };
        let ends = begins
            .is_try
            .then(|| rewind::until_error(&program.root, begins.step, &start, load.as_ref()));
        match ends.flatten() {
            Some(sentence) => Err(self.cannot(begins.step, &sentence)),
            None => Ok((rewound, cleaned)),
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

    /// What a try runs as a whole: the groups that the engine starts again, and the step itself.
    fn again(
        &self,
        text: &str,
        rewound: &Rewound,
        begins: Beginning<'_>,
        runtime: Option<&Value>,
    ) -> Vec<Again> {
        let step = begins.step;
        if !begins.is_try {
            return Vec::new();
        }
        let Ok(loaded) = prepare(&self.document, text) else {
            return Vec::new();
        };
        let runtime = consent_runtime(&loaded.document, runtime);
        let document = RunDocument::read(text, &self.document);
        let until = document.step(step, &self.state);
        let until = until.map(|it| it.document_path.as_str());
        let mut groups: Vec<Group> = rewound.notes.iter().filter_map(|it| group_in(it)).collect();
        if !groups.iter().any(|group| is_in(step, group.path)) {
            groups.push(Group {
                path: step,
                unnamed: None,
            });
        }
        let again = groups.into_iter().map(|Group { path, unnamed }| {
            let in_group = |_| document.unnamed_loop_in(path, step, &self.state);
            let unnamed_loop = unnamed.and_then(in_group);
            let own = unnamed_loop.or_else(|| document.step(path, &self.state));
            // A step in a used document, or one that a model wrote.
            let holder = match own {
                Some(_) => None,
                None => document.nearest(path, &self.state),
            };
            let place = own.or(holder.map(|(_, step)| step));
            let until = until.filter(|_| path != step && holder.is_none());
            let steps = place.map_or(Vec::new(), |it| document.inside(&it.document_path, until));
            let mut tools = Tools::default();
            for it in &steps {
                let value = at_place(&loaded.document, &it.document_path);
                let value = value.and_then(Value::as_dict);
                let of_it = value.map(|value| {
                    tools_of(value, &loaded.document, &self.document, runtime.as_ref())
                });
                let of_it = of_it.unwrap_or_default();
                for name in of_it.named {
                    if !tools.named.contains(&name) {
                        tools.named.push(name);
                    }
                }
                tools.unknown.extend(of_it.unknown);
            }
            Again {
                path: path.to_string(),
                unnamed: unnamed_loop.and(unnamed).map(str::to_string),
                places: steps.iter().map(|it| it.document_path.clone()).collect(),
                holder: holder.map(|(path, _)| path.to_string()),
                is_group: self.is_group(path, own),
                tools,
            }
        });
        again.collect()
    }

    /// Whether more than itself runs with the step at *path*: with *own*, the document's step there,
    /// or by what the state has of one that isn't the document's own.
    fn is_group(&self, path: &str, own: Option<&Step>) -> bool {
        if let Some(own) = own {
            return !matches!(&*own.kind, "prompt" | "tool" | "yield" | "report");
        }
        let node = self.node(path);
        node.is_some_and(|node| {
            let mut of_groups = GROUPS_SAY.iter();
            children(node).next().is_some() || of_groups.any(|it| node["meta"].get(it).is_some())
        })
    }

    /// The paths of the tools that began, and that a run after *rewound* starts once more.
    fn tools_again(&self, rewound: &Rewound, only: &dyn Fn(&str) -> bool) -> Vec<(String, &Json)> {
        let kept: BTreeSet<&str> = rewound.steps.iter().map(String::as_str).collect();
        let mut tools = Vec::new();
        tools_in(&self.state["prime"], "prime", &mut tools);
        tools.retain(|(path, _)| !kept.contains(path.as_str()) && only(path));
        tools
    }

    /// What there is to say when *text* isn't what ran, or a file with a prompt of it.
    fn changes(&self, text: &str, start: &Start, is_try: bool) -> Vec<StartNote> {
        let name = self.document.file_name().unwrap_or_default();
        let name = name.to_string_lossy();
        let [now, ran_now] = &start.now;
        let note = |digest: &Option<String>, said: String| {
            let mut note = StartNote::new(StartNoteKind::Changed, said);
            // A yes is to this change, not to the next one.
            let digest = digest.as_deref().unwrap_or_default();
            note.key = format!("{}:{digest}", note.key);
            note
        };
        let mut notes = Vec::new();
        // A try says itself what is different in it.
        if text != self.text && !is_try {
            notes.push(note(
                now,
                format!(
                    "{name} has changed since this run. The new run is of the text that is there \
                     now"
                ),
            ));
        }
        // With a prompt of its own, a try can do without the files.
        // (Those count for the checksum.)
        let reads_files = |text: &str, digest: &Option<String>| {
            let alone = format!("{:x}", Sha256::digest(text));
            digest.as_ref().is_some_and(|digest| *digest != alone)
        };
        let is_without = is_try && reads_files(&self.text, ran_now) && !reads_files(text, now);
        if start.files_changed && !is_without {
            let new = if is_try { "try" } else { "new run" };
            let said = match digest_in(&self.state) {
                Some(_) => format!("A file with a prompt of {name} has changed since this run"),
                None => format!(
                    "This run didn't note what it ran, so {name} and the files with its prompts \
                     can have changed since"
                ),
            };
            let said = format!("{said}. The {new} takes what is there now");
            notes.push(note(ran_now, said));
        }
        notes
    }

    /// What a person has to know before a run of *text* starts there.
    pub fn notes(&self, text: &str, start: &Start, begins: Beginning<'_>) -> Vec<StartNote> {
        let until = begins.is_try;
        let rewound = &start.rewound;
        let mut notes = self.changes(text, start, until);
        let step = begins.step;
        let document = RunDocument::read(&self.text, &self.document);
        for sentence in &rewound.notes {
            // `prime.fix starts again from its first step, because ...`
            let text = sentence.strip_suffix('.').unwrap_or(sentence);
            let group = group_in(text);
            let last = until.then_some(step);
            let cost = group.and_then(|group| {
                let Some(_) = group.unnamed else {
                    return self.spent_under(group.path, last, &rewound.steps, |_| true);
                };
                // Its passes have no place of their own, and beside them is what comes after it.
                let its = document.unnamed_loop_in(group.path, step, &self.state)?;
                let is_in_it = |path: &str| {
                    let nearest = document.nearest(path, &self.state);
                    nearest.is_some_and(|(_, it)| {
                        starts_with_place(&it.document_path, &its.document_path)
                    })
                };
                self.spent_under(group.path, last, &rewound.steps, is_in_it)
            });
            let text = match cost {
                Some(cost) => format!("{text}. The last time that took {cost}"),
                None => text.to_string(),
            };
            notes.push(StartNote::new(StartNoteKind::Again, in_words(&text)));
        }
        let own = document.cleaned_up_around(step, &self.state).into_iter();
        let own = own.map(|path| Cleanup {
            path,
            group: None,
            runs: Runs::Nothing,
        });
        let own = Vec::from_iter(own);
        let cleaned = Vec::from_iter(start.cleaned.iter().chain(&own));
        let is_listed = |path: &str| cleaned.iter().any(|it| it.path == path);
        for Cleanup { path, group, runs } in &cleaned {
            let (name, end) = match group {
                Some(group) => (in_words(path), in_words(group)),
                None => {
                    let name = path.rsplit('.').next().unwrap_or(path);
                    (name.to_string(), "the earlier run".to_string())
                }
            };
            let node = self.node(path).filter(|node| has_begun(node));
            let since = match node.is_some_and(has_run) {
                true => "has run since",
                false => "has begun since",
            };
            let did = node.and_then(|node| {
                // What the tools in it did, but for those that have a note of their own.
                let below = || {
                    let mut tools = Vec::new();
                    tools_in(node, path, &mut tools);
                    tools.retain(|(path, _)| !is_listed(path));
                    let mut did: Vec<String> =
                        tools.iter().filter_map(|(_, it)| does(it)).collect();
                    did.dedup();
                    (!did.is_empty()).then(|| did.join(", "))
                };
                does(node).or_else(below)
            });
            let did = did.map_or(String::new(), |does| format!(": {does}"));
            // The engine runs it whenever a run ends, also after one step.
            let (kind, text) = match (node.is_some(), until) {
                (true, false) => (
                    StartNoteKind::Cleaned,
                    format!("{name} {since}, at the end of {end}{did}"),
                ),
                (true, true) => (
                    StartNoteKind::Cleaned,
                    format!(
                        "{name} {since}, at the end of {end}, and it runs at the end of a try \
                         too{did}"
                    ),
                ),
                (false, true) => {
                    let what = match runs {
                        Runs::Tool(provider) => format!(": {provider}"),
                        Runs::Unknown => ", and nobody knows yet what that does".to_string(),
                        Runs::Nothing => String::new(),
                    };
                    let text = format!("{name} runs at the end of a try, as at the end of any run");
                    (StartNoteKind::Does, text + &what)
                }
                (false, false) => continue,
            };
            let note = StartNote::new(kind, text);
            // Both branches of an `if` can have a step of this name, and one yes is for both.
            if notes.iter().all(|other| other.key != note.key) {
                notes.push(note);
            }
        }
        for again in &start.again {
            let Again { path, tools, .. } = again;
            // A group that was asked for as a whole: the engine has nothing to say of it.
            if again.is_group && path == step {
                let node = self.node(path);
                let has_steps = node.is_some_and(|node| children(node).next().is_some());
                let cost = has_steps
                    .then(|| self.spent_under(path, None, &[], |_| true))
                    .flatten();
                let cost = cost.map(|cost| format!(". The last time that took {cost}"));
                let cost = cost.unwrap_or_default();
                let text = format!("{path} runs again as a whole{cost}");
                notes.push(StartNote::new(StartNoteKind::Again, in_words(&text)));
            }
            // What a tool did is said below, with its values. In a group another one can run now
            // than the last time.
            let is_said = || self.node(path).and_then(does).is_some();
            if !again.is_group && (again.holder.is_some() || is_said()) {
                continue;
            }
            let who = match (&again.unnamed, &again.holder) {
                (Some(unnamed), _) => unnamed.clone(),
                (None, None) => path.clone(),
                (None, Some(holder)) => format!("{path} is in {holder}, which"),
            };
            let who = in_words(&who);
            if !tools.named.is_empty() {
                let named = tools.named.join(", ");
                let text = format!("{who} can run these tools: {named}");
                notes.push(StartNote::new(StartNoteKind::Does, text));
            }
            if !tools.unknown.is_empty() {
                let unknown = Vec::from_iter(tools.unknown.iter().map(String::as_str)).join(", ");
                let text = format!("{who} can run {unknown}, and nobody knows yet what that does");
                notes.push(StartNote::new(StartNoteKind::Does, text));
            }
        }
        let runs = |path: &str| {
            let nearest = document.nearest(path, &self.state);
            let nearest = nearest.map(|(_, step)| &step.document_path);
            // A try ends before what comes after the step.
            let in_a_group = start.again.iter().any(|again| {
                let runs = nearest.is_some_and(|it| again.places.contains(it));
                is_in(path, &again.path) && (runs || again.holder.is_some())
            });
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

    /// What the steps in *group* have cost that *is_in_it* knows by their paths, up to the *last* one,
    /// without those that are *reused*: `3 steps · 12.0s · 4.0 kt`.
    fn spent_under(
        &self,
        group: &str,
        last: Option<&str>,
        reused: &[String],
        is_in_it: impl Fn(&str) -> bool,
    ) -> Option<String> {
        let ended = |path: &str| self.node(path)?.pointer("/meta/completed_at")?.as_str();
        let until = last.and_then(ended);
        let mut leaves = Vec::new();
        leaves_in(group, self.node(group)?, &mut leaves);
        let reused = reused.iter().filter_map(|path| self.node(path));
        let reused = Vec::from_iter(reused);
        leaves.retain(|(path, node)| {
            if !is_in_it(path) || reused.iter().any(|reused| std::ptr::eq(*reused, *node)) {
                return false;
            }
            let ended = node.pointer("/meta/completed_at").and_then(Json::as_str);
            ended.is_some_and(|ended| until.is_none_or(|until| ended <= until))
        });
        let leaves = Vec::from_iter(leaves.into_iter().map(|(_, node)| node));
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
    let loaded = prepare(path, text)?;
    let runtime = merged_runtime_block(options, &loaded.document);
    let program =
        post_state_checks(&loaded, runtime.as_ref()).map_err(|error| error.to_string())?;
    Ok((program, runtime.unwrap_or(Value::Dict(Dict::new()))))
}

fn prepare(path: &Path, text: &str) -> Result<Loaded, String> {
    let text = DocumentText {
        bytes: text.as_bytes().to_vec(),
        read_from: path.to_path_buf(),
    };
    prepare_text(path, text).map_err(|error| error.to_string())
}

/// The checksum of the document and of the files with its prompts, as a run has noted it.
fn digest_in(state: &Json) -> Option<&str> {
    let digest = state.pointer("/runtime/last_run/document_hash")?.as_str();
    digest.filter(|digest| !digest.is_empty())
}

/// Whether *loaded* is what a run with the checksum *ran* ran, as the engine compares it.
fn has_digest(loaded: Option<&Loaded>, ran: Option<&str>) -> bool {
    let is_it = |digest: Option<String>| digest.is_some() && digest.as_deref() == ran;
    // An older engine counted in another way.
    loaded.is_some_and(|it| is_it(it.content_digest()) || is_it(it.legacy_sha256()))
}

/// What the engine starts again from its first step.
struct Group<'a> {
    /// A group, or what a loop without a name is in, which can be the document itself: `prime`.
    path: &'a str,
    /// `the loop without a name in prime`
    unnamed: Option<&'a str>,
}

/// The group that a note of the engine starts again.
fn group_in(sentence: &str) -> Option<Group<'_>> {
    let (what, _) = sentence.split_once(" starts again from its first step")?;
    let path = what.rsplit(' ').next()?;
    let is_path = path == "prime" || path.starts_with("prime.");
    is_path.then_some(Group {
        path,
        unnamed: (what != path).then_some(what),
    })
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

/// Also one that was interrupted, or that still runs.
fn has_begun(node: &Json) -> bool {
    has_run(node)
        || node
            .pointer("/meta/created_at")
            .is_some_and(Json::is_string)
}

/// What the state has of a loop, an `if`, a `use`, a `dynamic` or a reflector, and of no other step.
const GROUPS_SAY: [&str; 7] = [
    "mode",
    "flow",
    "branch",
    "condition_result",
    "min_iterations",
    "orchestration",
    "iterations",
];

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
        if node["meta"]["provider"].is_string() && has_begun(node) {
            tools.push((path.clone(), node));
        }
        tools_in(node, &path, tools);
    }
}

fn leaves_in<'a>(path: &str, node: &'a Json, leaves: &mut Vec<(String, &'a Json)>) {
    let mut inside = children(node).peekable();
    if inside.peek().is_none() && node["meta"].is_object() {
        leaves.push((path.to_string(), node));
    }
    inside.for_each(|(name, node)| leaves_in(&format!("{path}.{name}"), node, leaves));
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
