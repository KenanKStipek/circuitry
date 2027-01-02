//! What a person is told before a document runs: what it needs besides a model, what it takes, and
//! why it can't run. What they said, and the inputs of the last time, are kept for each document.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use electricity_bytecode::{RefusalReason, Supported, default_adapter_called_directly};
use electricity_compiler::library::{consent_runtime, entries_used, is_cached, library_root};
use electricity_compiler::library_sources::Registry;
use electricity_compiler::pipeline::prepare_text;
use electricity_compiler::use_children::{
    Child, check_use_refs, iter_use_children, reached_by, refused_children,
};
use electricity_compiler::{DocumentOrigin, DocumentText, Entry, compile_document};
use electricity_compiler::{file_cache, load_document};
use electricity_config::config_trust::{config_digest, host_sensitive_reason, starts_a_program};
use electricity_config::{
    ASK, CircuitryConfig, ENV, FS_READ, FS_WRITE, NETWORK, PYTHON_EVAL, SHELL,
    applied_host_settings, capabilities_of, redacted_env_pairs, required_capabilities,
    resolve_config_for_run,
};
use electricity_json::{WriteMode, dumps_default_str};
use electricity_platform::paths::canonical;
use electricity_value::pycompat::py_strip;
use electricity_value::{Dict, Value};
use electricity_yaml::{clean_yaml_fences, load_yaml_last_key_wins};
use serde::{Deserialize, Serialize};
use specta::Type;

use crate::document::{
    Input, Inspection, Problem, Step, Unsupported, UnsupportedKind, path_seen_from,
};
use crate::engine::write_private;
use crate::library_consent::{LibraryDocument, file_name, run_place};
use crate::models::NamedModel;
use crate::places::Places;
use crate::run_model::{ForRun, RunModel};
use crate::run_reader::Computer;
use crate::settings::short_path;

/// In the order in which they matter to whoever is asked.
const NEEDS: [(&str, &str); 7] = [
    (SHELL, "runs programs on this computer"),
    (PYTHON_EVAL, "runs Python code"),
    (FS_WRITE, "writes or deletes files"),
    (FS_READ, "reads files"),
    (NETWORK, "reaches other computers"),
    (ENV, "reads the environment, where keys are"),
    (ASK, "asks you questions"),
];

/// Something that a document needs besides a model.
#[derive(Debug, Clone, PartialEq, Serialize, Type)]
pub struct Need {
    /// The word that `cof trust` has for it, `fs-write`.
    pub word: String,
    /// `writes or deletes files`
    pub about: String,
    /// Which steps need it: `tests · shell`, or `plan · reflector · shell` where a model may use it.
    /// A step of a library document has its name in front: `utilities/fetch · page · http`.
    pub by: Vec<String>,
}

/// What the document itself sets for its run and `cof trust` marks in a project's config: which
/// program runs, or where something is sent.
#[derive(Debug, Clone, PartialEq, Serialize, Type)]
pub struct Setting {
    /// `runtime.adapters.claude_code.binary`
    pub path: String,
    /// All of it as JSON.
    pub value: String,
    /// It decides which program runs. These are the first ones.
    pub runs: bool,
    /// Why it matters, in the words of `cof trust`.
    pub about: String,
}

/// A library document that needs something.
#[derive(Debug, Clone, PartialEq, Serialize, Type)]
pub struct FromLibrary {
    /// What the document that is run calls it.
    pub name: String,
    /// The path of its file, or `comes with Circuitry`.
    pub place: String,
}

/// A tool, an adapter, a setting or a format of a run that `cof` has and electricity hasn't.
#[derive(Debug, Clone, PartialEq, Serialize, Type)]
pub struct OnlyInCof {
    pub kind: UnsupportedKind,
    /// `pdf_extract`, or `runtime.persistence`
    pub name: String,
    /// The steps that have it, or let a model use it, with the names that the Flow has for them.
    /// Empty if the document itself has it, or only what it uses.
    pub steps: Vec<String>,
    /// The documents that it uses and that have this tool.
    pub used: Vec<InUsed>,
    /// The document doesn't have it: the run has this setting from the config, or this adapter with
    /// its model.
    pub only_in_run: bool,
}

/// The steps of a used document that have a tool.
#[derive(Debug, Clone, PartialEq, Serialize, Type)]
pub struct InUsed {
    /// Its path from where the run starts, `parts/read.yml`, or what a library calls it.
    pub document: String,
    pub steps: Vec<String>,
}

/// A step of a used document for which electricity refuses the run before its first step.
#[derive(Debug)]
struct Refused {
    document: String,
    tool: String,
    step: String,
}

impl OnlyInCof {
    /// All that electricity refuses before the first step of a run, each once: what the document
    /// has, what it uses, and what the run has of the settings. *inspection* is of the document with
    /// the settings of *run*.
    pub fn of_run(inspection: &Inspection, needed: &Needed, run: &ForRun) -> Vec<Self> {
        let mut all = Self::all_in(inspection);
        let settings = [
            ("runtime.persistence", run.persists),
            ("runtime.record_to", run.records),
            ("plugins", run.has_plugins),
        ];
        for (name, has) in settings {
            let known = all
                .iter()
                .position(|it| (it.kind, &*it.name) == (UnsupportedKind::Field, name));
            match known {
                // A document from a library can't set it, and then the run hasn't it.
                Some(known) if !has => drop(all.remove(known)),
                None if has => all.insert(
                    0,
                    OnlyInCof {
                        only_in_run: true,
                        ..Self::new(UnsupportedKind::Field, name)
                    },
                ),
                _ => {}
            }
        }
        if let Some(adapter) = &run.refused_adapter
            && !all
                .iter()
                .any(|it| (it.kind, &it.name) == (UnsupportedKind::Adapter, adapter))
            && needed.asks_the_default_adapter()
        {
            all.push(OnlyInCof {
                only_in_run: true,
                ..Self::new(UnsupportedKind::Adapter, adapter)
            });
        }
        for (tool, step) in needed.refused_to_a_model() {
            let steps = &mut Self::found(&mut all, UnsupportedKind::Tool, &tool).steps;
            if !steps.contains(&step) {
                steps.push(step);
            }
        }
        for Refused {
            document,
            tool,
            step,
        } in &needed.refused
        {
            let used = &mut Self::found(&mut all, UnsupportedKind::Tool, tool).used;
            let known = used.iter().position(|it| it.document == *document);
            let known = known.unwrap_or_else(|| {
                used.push(InUsed {
                    document: document.clone(),
                    steps: Vec::new(),
                });
                used.len() - 1
            });
            let steps = &mut used[known].steps;
            if !steps.contains(step) {
                steps.push(step.clone());
            }
        }
        all
    }

    fn new(kind: UnsupportedKind, name: &str) -> Self {
        OnlyInCof {
            kind,
            name: name.to_string(),
            steps: Vec::new(),
            used: Vec::new(),
            only_in_run: false,
        }
    }

    /// The one in *all*, which is there afterwards.
    fn found<'a>(all: &'a mut Vec<Self>, kind: UnsupportedKind, name: &str) -> &'a mut Self {
        let known = all
            .iter()
            .position(|it| (it.kind, &*it.name) == (kind, name));
        let known = known.unwrap_or_else(|| {
            all.push(Self::new(kind, name));
            all.len() - 1
        });
        &mut all[known]
    }

    fn all_in(inspection: &Inspection) -> Vec<Self> {
        let mut all: Vec<Self> = Vec::new();
        for Unsupported {
            kind,
            name,
            document_path,
            ..
        } in &inspection.unsupported
        {
            let step = innermost(&inspection.outline.steps, document_path).map(name_of);
            let found = Self::found(&mut all, *kind, name);
            found.only_in_run = *kind == UnsupportedKind::Field && document_path.is_empty();
            let steps = &mut found.steps;
            steps.extend(step.filter(|step| !steps.contains(step)));
        }
        all
    }
}

/// The step that has what is at *place*, `effects[1].then[0].provider`.
fn innermost<'a>(steps: &'a [Step], place: &str) -> Option<&'a Step> {
    let has_it = |step: &&Step| {
        let rest = place.strip_prefix(step.document_path.as_str());
        rest.is_some_and(|rest| rest.starts_with('.'))
    };
    let step = steps.iter().find(has_it)?;
    innermost(&step.steps, place).or(Some(step))
}

/// A step without a name is called what it is, as in the drawing.
fn name_of(step: &Step) -> String {
    let name = step.name.as_ref().map(|name| &name.text);
    let name = name.filter(|name| !name.is_empty());
    name.unwrap_or(&step.kind).clone()
}

#[derive(Debug, Clone, PartialEq, Serialize, Type)]
pub struct BeforeRun {
    pub needs: Vec<Need>,
    pub settings: Vec<Setting>,
    /// The library documents among what needs something. A yes to one is recorded as `cof trust`
    /// does it.
    pub library: Vec<FromLibrary>,
    /// The library documents that somebody has said yes to. They aren't in `needs`.
    pub allowed: Vec<FromLibrary>,
    /// The other documents that it uses and that aren't found before it runs, as they are written.
    /// What they need isn't known.
    pub not_found: Vec<String>,
    /// The documents that it uses and that are there, but can't be read here. What they need isn't
    /// known either.
    pub not_read: Vec<String>,
    /// The ones in a repository that was never fetched, with the command that fetches it.
    pub not_fetched: Vec<String>,
    /// No engine starts before that.
    pub must_fetch: bool,
    /// What nobody has said yes to yet, for `RunOptions::allow`. Empty when there is nothing to ask.
    pub asks: Vec<String>,
    /// Why electricity can't run it, in the order of the document. Empty if it can.
    pub unsupported: Vec<OnlyInCof>,
    /// The first error in it. It is only told: it can be where no run comes to.
    pub error: Option<Problem>,
    pub inputs: Vec<Input>,
    /// What the inputs were the last time, but for keys and passwords.
    pub last: BTreeMap<String, String>,
    pub model: RunModel,
}

/// What is known of a document from the runs before.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Known {
    /// What it needed when somebody said yes: `shell:git`, `use:lib/child.yml`.
    allowed: BTreeSet<String>,
    inputs: BTreeMap<String, String>,
    /// What somebody chose for its runs.
    model: Option<NamedModel>,
    /// Whether the model of every run was on this computer, once one was started.
    always_here: Option<bool>,
}

type AllKnown = BTreeMap<PathBuf, Known>;

/// Of a file that nobody can read nothing says whether it is the same one the next time, so a yes to
/// it isn't remembered.
const NO_DIGEST: &str = "unread:-:";

/// What the document needs, and each need as it is remembered.
#[derive(Debug, Default)]
pub struct Needed {
    by: BTreeMap<String, Vec<String>>,
    not_found: BTreeSet<String>,
    /// The sentences of electricity, by the name of the document.
    not_fetched: BTreeMap<String, String>,
    not_read: Vec<String>,
    settings: Vec<Setting>,
    /// Of the person's own documents.
    keys: BTreeSet<String>,
    library: Vec<LibraryDocument>,
    /// As it is read, once it is.
    pub document: Option<Value>,
    /// So many steps name a model of their own.
    pub own_steps: u32,
    /// Something in it asks the model of the run.
    pub asks_the_model: bool,
    /// What electricity refuses of the documents that it uses.
    refused: Vec<Refused>,
}

/// What one step of a document needs.
struct Use {
    word: String,
    step: String,
    /// `shell`, or `reflector · shell` for a tool that a model may use there.
    with: String,
}

fn file(places: &Places) -> PathBuf {
    places.studio_state.join("documents.json")
}

fn all_known(places: &Places) -> AllKnown {
    let text = std::fs::read(file(places)).ok();
    text.and_then(|text| serde_json::from_slice(&text).ok())
        .unwrap_or_default()
}

fn change_known(
    places: &Places,
    document: &Path,
    change: impl FnOnce(&mut Known),
) -> Result<(), String> {
    let mut all = all_known(places);
    change(all.entry(document.to_path_buf()).or_default());
    // Of a document that is gone nothing needs to be known.
    all.retain(|path, _| path.exists());
    let written = write_private(&file(places), &all);
    written.map_err(|error| format!("Can't note the answer: {error}"))
}

/// What a question is about: `shell`, the document that isn't found, or a library document with what
/// it needs.
pub fn word_of(key: &str) -> &str {
    match key.split_once(':') {
        Some(("use", name)) => name,
        // What it is the content of stands before its name.
        Some(("library" | "setting" | "unread", rest)) => {
            rest.split_once(':').map_or(rest, |(_, words)| words)
        }
        Some((word, _)) => word,
        None => key,
    }
}

/// The inputs of the last time.
pub fn last_inputs(places: &Places, document: &Path) -> BTreeMap<String, String> {
    let known = all_known(places).remove(document);
    known.map(|known| known.inputs).unwrap_or_default()
}

pub fn keep_inputs(
    places: &Places,
    document: &Path,
    inputs: &[(String, String)],
) -> Result<(), String> {
    let is_secret = |name: &str, value: &str| {
        let pair = format!("{name}={value}");
        redacted_env_pairs(std::slice::from_ref(&pair)) != [pair]
    };
    let kept = inputs.iter();
    let kept = kept.filter(|(name, value)| !is_secret(name, value));
    let kept: BTreeMap<String, String> = kept.cloned().collect();
    if kept == last_inputs(places, document) {
        return Ok(());
    }
    change_known(places, document, |known| known.inputs = kept)
}

/// The model that somebody chose for *document*.
pub fn chosen_model(places: &Places, document: &Path) -> Option<NamedModel> {
    all_known(places).remove(document)?.model
}

pub fn choose_model(
    places: &Places,
    document: &Path,
    model: Option<NamedModel>,
) -> Result<(), String> {
    change_known(places, document, |known| known.model = model)
}

/// Whether the model of every run of *document* was on this computer, if one was started.
pub fn was_always_here(places: &Places, document: &Path) -> Option<bool> {
    all_known(places).remove(document)?.always_here
}

pub fn keep_whether_here(places: &Places, document: &Path, is_here: bool) -> Result<(), String> {
    let was = was_always_here(places, document);
    let now = was.unwrap_or(true) && is_here;
    if was == Some(now) {
        return Ok(());
    }
    change_known(places, document, |known| known.always_here = Some(now))
}

impl Needed {
    /// Reads the document at *path* and the ones that a run in *started_in* finds, and runs nothing.
    pub fn of(path: &Path, started_in: &Path, computer: &Computer) -> Result<Self, String> {
        Self::of_entry(Entry::File(path), None, started_in, computer)
    }

    /// The same for *text*, which runs in the place of the document at *path*. It is the person's
    /// own, also where that document is from a library: a yes to the one isn't a yes to the other.
    pub fn of_text(
        text: &str,
        path: &Path,
        started_in: &Path,
        computer: &Computer,
    ) -> Result<Self, String> {
        Self::of_entry(Entry::Text(path), Some(text), started_in, computer)
    }

    fn of_entry(
        entry: Entry<'_>,
        text: Option<&str>,
        started_in: &Path,
        computer: &Computer,
    ) -> Result<Self, String> {
        let path = entry.path();
        let place = run_place(computer, started_in);
        let (home, variables) = (place.home.clone(), place.variables.clone());
        let _place = place.enter();
        // What is asked about and what a yes is recorded for are the same bytes.
        let _files = file_cache::enter();
        let document = match text {
            Some(text) => {
                let text = DocumentText {
                    bytes: text.as_bytes().to_vec(),
                    read_from: path.to_path_buf(),
                };
                let loaded = prepare_text(path, text).map_err(|error| error.to_string())?;
                loaded.document
            }
            None => load_document(path).map_err(|error| error.to_string())?,
        };
        let config = resolve_config_for_run(None, started_in, home.as_deref(), &variables);
        let config = config.map_err(|error| error.0)?.config;
        let runtime = config.runtime.as_ref();
        Registry::from_runtime(runtime)?;
        let mut needed = Needed::default();
        needed.count_models(&document, entry, runtime);
        needed.document = Some(document.clone());
        let unfetched = |runtime| {
            let came_in =
                (text.is_none() && is_cached(path, runtime)).then(|| library_root(path, runtime));
            let problems = check_use_refs(&document, Some(entry), came_in.as_deref(), runtime)?;
            let unfetched = problems.into_iter().filter(|it| it.needs_fetch);
            Ok::<_, String>(unfetched.map(|it| (it.reference, it.message)).collect())
        };
        if text.is_none() && is_cached(path, runtime) {
            needed.add_refused(entry, runtime, (started_in, &computer.places.home));
            needed.not_fetched = unfetched(runtime)?;
            let name = file_name(path);
            let at = (path, computer.places.home.as_path());
            let library = LibraryDocument::of(&name, at, &document, runtime, true)?;
            library.into_iter().for_each(|it| needed.add_library(it));
            // Its settings count where the person's own say that every document's do.
            if config.trust_orchestration_runtime {
                needed.add_settings(&document, &config)?;
            }
            return Ok(needed);
        }
        // Only of the document that is run: no engine reads the settings of one that it uses.
        needed.add_settings(&document, &config)?;
        // The document can name libraries of its own.
        let runtime = consent_runtime(&document, runtime);
        let runtime = runtime.as_ref();
        needed.add_refused(entry, runtime, (started_in, &computer.places.home));
        needed.not_fetched = unfetched(runtime)?;
        needed.read(&document, "");
        let reached = reached_by(&document, path, runtime);
        let mut names = BTreeMap::new();
        for child in reached.children {
            if child.is_entry {
                names.insert(child.named, child.name);
                continue;
            }
            let file = child.path.as_deref().map(file_name);
            needed.read(&child.document, &file.unwrap_or(child.label));
        }
        for (file, entry) in entries_used(entry, &document, runtime) {
            let name = names.remove(&Some(file.clone()));
            let name = name.unwrap_or_else(|| file_name(&file));
            let at = (file.as_path(), computer.places.home.as_path());
            let library = LibraryDocument::of(&name, at, &entry, runtime, false)?;
            library.into_iter().for_each(|it| needed.add_library(it));
        }
        for it in reached.not_read {
            needed.keys.insert(match it.digest {
                Some(digest) => format!("unread:{digest}:{}", it.name),
                None => format!("{NO_DIGEST}{}", it.name),
            });
            needed.not_read.push(it.name);
        }
        let unknown = reached.not_found.iter();
        needed
            .keys
            .extend(unknown.map(|name| format!("use:{name}")));
        needed.not_found = reached.not_found;
        Ok(needed)
    }

    /// Looks at the models of the steps, also of those in the documents that it uses.
    fn count_models(&mut self, document: &Value, entry: Entry<'_>, runtime: Option<&Value>) {
        let used = iter_use_children(document, Some(entry), None, runtime, true);
        let used = used.iter().map(|child| &child.document);
        for document in std::iter::once(document).chain(used) {
            for step in document.as_dict().map(steps_in).unwrap_or_default() {
                let names_one = names_a_model(step);
                self.own_steps += u32::from(names_one);
                // What is only asked about it is asked of the run's model, also where it names one.
                self.asks_the_model |=
                    !names_one && asks_a_model(step) || is_judged_by_a_model(step);
            }
        }
    }

    /// Looks for what electricity refuses in the documents that it uses, with electricity's own
    /// function: only in those that are there, also if the run would never come to them.
    fn add_refused(
        &mut self,
        entry: Entry<'_>,
        runtime: Option<&Value>,
        (started_in, home): (&Path, &Path),
    ) {
        let Some(document) = &self.document else {
            return;
        };
        let supported = Supported::current(&[]);
        for (child, refusals) in
            refused_children(document, Some(entry), None, runtime, false, &supported)
        {
            let document = name_of_used(&child, started_in, home);
            for refusal in refusals {
                // There is no other reason: electricity has every kind of step.
                let RefusalReason::UnsupportedToolProvider(tool) = refusal.reason else {
                    continue;
                };
                let step = refusal.path.0.last();
                self.refused.push(Refused {
                    document: document.clone(),
                    tool,
                    step: step.map(ToString::to_string).unwrap_or_default(),
                });
            }
        }
    }

    /// The tools that steps of the document itself let a model use and that only `cof` has, each with
    /// the step. In a used document electricity doesn't refuse them, and a name that `cof` hasn't
    /// either is a mistake.
    fn refused_to_a_model(&self) -> Vec<(String, String)> {
        let supported = Supported::current(&[]);
        let mut all = Vec::new();
        let document = self.document.as_ref().and_then(Value::as_dict);
        for step in document.map(steps_in).unwrap_or_default() {
            let kind = kind_of(step);
            let name = step.get(&Value::from("name")).and_then(Value::as_str);
            let name = name.filter(|name| !name.is_empty()).unwrap_or(&kind);
            for tool in allowed_tools(step, &kind) {
                if let Some(RefusalReason::UnsupportedToolProvider(tool)) =
                    supported.refused_tool(tool)
                {
                    all.push((tool, name.to_string()));
                }
            }
        }
        all
    }

    /// Whether the document itself asks the adapter that its run has, as electricity sees it.
    fn asks_the_default_adapter(&self) -> bool {
        let document = self.document.as_ref();
        let program = document.map(|it| compile_document(it, &DocumentOrigin::Text));
        program.is_some_and(|it| it.is_ok_and(|it| default_adapter_called_directly(&it.root)))
    }

    fn own_asks(&self, places: &Places, document: &Path) -> Vec<String> {
        let known = all_known(places).remove(document).unwrap_or_default();
        self.keys.difference(&known.allowed).cloned().collect()
    }

    /// What nobody has said yes to yet.
    pub fn asks(&self, places: &Places, document: &Path) -> Vec<String> {
        let library = self.library.iter().filter(|it| !it.is_allowed());
        let library = library.map(LibraryDocument::key);
        let own = self.own_asks(places, document).into_iter();
        own.chain(library).collect()
    }

    pub fn allow(&self, places: &Places, document: &Path) -> Result<(), String> {
        let mut library = self.library.iter().filter(|it| !it.is_allowed());
        library.try_for_each(|document| document.allow(&places.home))?;
        if self.own_asks(places, document).is_empty() {
            return Ok(());
        }
        let keys = self.keys.iter().filter(|key| !key.starts_with(NO_DIGEST));
        let keys = keys.cloned().collect();
        change_known(places, document, |known| known.allowed = keys)
    }

    /// The library documents that are asked about, or else the ones that are *allowed*.
    pub fn library(&self, allowed: bool) -> Vec<FromLibrary> {
        let library = self.library.iter();
        let library = library.filter(|it| it.is_allowed() == allowed);
        let library = library.map(|it| FromLibrary {
            name: it.name().to_string(),
            place: it.place().to_string(),
        });
        library.collect()
    }

    pub fn settings(&self) -> Vec<Setting> {
        self.settings.clone()
    }

    pub fn not_read(&self) -> Vec<String> {
        self.not_read.clone()
    }

    /// Why no engine starts it, if none does.
    pub fn must_fetch(&self) -> bool {
        !self.not_fetched.is_empty()
    }

    pub fn not_fetched(&self) -> Vec<String> {
        self.not_fetched.values().cloned().collect()
    }

    pub fn not_found(&self) -> Vec<String> {
        let names = self.not_found.iter();
        let names = names.filter(|name| !self.not_fetched.contains_key(*name));
        names.cloned().collect()
    }

    pub fn needs(&self) -> Vec<Need> {
        let needs = NEEDS.iter();
        let needs = needs.filter_map(|(word, about)| {
            Some(Need {
                word: (*word).to_string(),
                about: (*about).to_string(),
                by: self.by.get(*word)?.clone(),
            })
        });
        needs.collect()
    }

    fn add(&mut self, word: &str, by: String) {
        let all = self.by.entry(word.to_string()).or_default();
        if !all.contains(&by) {
            all.push(by);
        }
    }

    fn read(&mut self, document: &Value, file: &str) {
        for it in uses_in(document) {
            self.keys.insert(format!("{}:{}", it.word, it.with));
            self.add(&it.word, it.words(file));
        }
    }

    /// What the document sets for its own run, as far as `cof trust` would mark it.
    fn add_settings(&mut self, document: &Value, config: &CircuitryConfig) -> Result<(), String> {
        let settings = applied_host_settings(document, config);
        for setting in settings.map_err(|error| error.0)? {
            let path = setting.path();
            let Some(about) = host_sensitive_reason(&path) else {
                continue;
            };
            let digest = config_digest(setting.value.py_repr().as_bytes());
            self.keys.insert(format!("setting:{digest}:{path}"));
            // Whole, and as `cof trust` prints it: a part that is hidden could be the one that
            // decides, and a letter that only looks like another one is `\u0430`.
            let value = dumps_default_str(&setting.value, WriteMode::COMPACT);
            self.settings.push(Setting {
                value: value.map_err(|_| format!("Can't show what {path} is"))?,
                runs: starts_a_program(about),
                about: about.to_string(),
                path,
            });
        }
        // What comes first is seen first.
        self.settings.sort_by_key(|setting| !setting.runs);
        Ok(())
    }

    fn add_library(&mut self, library: LibraryDocument) {
        if library.is_allowed() {
            self.library.push(library);
            return;
        }
        let mut unsaid = library.needs().clone();
        for (file, document) in &library.documents {
            for it in uses_in(document) {
                unsaid.remove(&it.word);
                let by = format!("{} · {}", library.name(), it.words(file));
                self.add(&it.word, by);
            }
        }
        // It names a file by a path that leads out of its own folder, or nowhere yet.
        for word in unsaid {
            self.add(
                &word,
                format!("{} · a file that didn't come with it", library.name()),
            );
        }
        self.library.push(library);
    }
}

/// What a person calls a document that another one uses.
fn name_of_used(child: &Child, started_in: &Path, home: &Path) -> String {
    if child.is_entry {
        return child.name.clone();
    }
    let inside = |folder: &Path| {
        let mut paths = [&child.named, &child.path].into_iter().flatten();
        paths.find_map(|path| path_seen_from(folder, path))
    };
    // In the paths of the children the links to the document's folder are followed.
    inside(started_in)
        .or_else(|| inside(&canonical(started_in).ok()?))
        .or_else(|| Some(short_path(child.path.as_ref()?, home)))
        .unwrap_or_else(|| child.label.clone())
}

impl Use {
    /// `tests · shell in child.yml`
    fn words(&self, file: &str) -> String {
        let place = if file.is_empty() { "" } else { " in " };
        let words = [&*self.step, &*self.with].into_iter();
        let words: Vec<&str> = words.filter(|word| !word.is_empty()).collect();
        words.join(" · ") + place + file
    }
}

/// What each step of the document needs, without what the documents need that it uses.
fn uses_in(document: &Value) -> Vec<Use> {
    let mut uses = Vec::new();
    let mut add = |word: &str, step: &str, with: &str| {
        uses.push(Use {
            word: word.to_string(),
            step: step.to_string(),
            with: with.to_string(),
        });
    };
    let mut of_steps = BTreeSet::new();
    for step in document.as_dict().map(steps_in).unwrap_or_default() {
        let text = |name: &str| step.get(&Value::from(name)).and_then(Value::as_str);
        let kind = kind_of(step);
        let with = text("provider").unwrap_or(&kind);
        let name = text("name").unwrap_or_default();
        let needs = needs_of(step);
        let mut of_tools = BTreeSet::new();
        // Each tool that a model may use there is a need of its own.
        for tool in allowed_tools(step, &kind) {
            for word in capabilities_of(tool).intersection(&needs) {
                add(word, name, &format!("{kind} · {tool}"));
                of_tools.insert(word.clone());
            }
        }
        for word in needs.difference(&of_tools) {
            add(word, name, with);
        }
        of_steps.extend(needs);
    }
    // The document's own model can need the network.
    for word in required_capabilities(document).difference(&of_steps) {
        add(word, "the document", "");
    }
    uses
}

/// What a step can run when it runs, as far as that is known before.
#[derive(Debug, Default, PartialEq)]
pub struct Tools {
    /// `tests · shell`, `page · http in child.yml`, or `plan · reflector · shell` where a model may
    /// use it.
    pub named: Vec<String>,
    /// The documents that it uses and that can't be read before.
    pub unknown: BTreeSet<String>,
}

/// The tools of *step* itself and of the documents that it uses, without those of the steps in it.
/// It is a step of *document*, which is at *path*. *runtime* says where libraries are.
pub fn tools_of(step: &Dict, document: &Value, path: &Path, runtime: Option<&Value>) -> Tools {
    let alone = alone(step);
    let mut tools = Tools {
        named: tools_in(&alone, document, ""),
        ..Tools::default()
    };
    for child in iter_use_children(&alone, Some(Entry::Text(path)), None, runtime, true) {
        let file = child.path.as_deref().map(file_name).unwrap_or(child.label);
        let named = tools_in(&child.document, &child.document, &file);
        tools.named.extend(named);
    }
    let reached = reached_by(&alone, path, runtime);
    tools.unknown.extend(reached.not_found);
    let not_read = reached.not_read.into_iter().map(|it| it.name);
    tools.unknown.extend(not_read);
    tools
}

/// The tools of all steps in *steps*, which are of *document*, in the *file* that it uses.
fn tools_in(steps: &Value, document: &Value, file: &str) -> Vec<String> {
    let mut named = Vec::new();
    for step in steps.as_dict().map(steps_in).unwrap_or_default() {
        let text = |name: &str| step.get(&Value::from(name)).and_then(Value::as_str);
        let kind = kind_of(step);
        let mut add = |with: String| {
            let it = Use {
                word: String::new(),
                step: text("name").unwrap_or_default().to_string(),
                with,
            };
            let words = it.words(file);
            if !named.contains(&words) {
                named.push(words);
            }
        };
        if kind == "tool" {
            add(text("provider").unwrap_or(&kind).to_string());
        }
        let allowed = allowed_tools(step, &kind).map(str::to_string);
        let mut allowed: Vec<String> = allowed.collect();
        if kind == "reflector" {
            // Its model may use each tool that the document uses, too.
            allowed.extend(providers_in(document));
        }
        for tool in allowed {
            add(format!("{kind} · {tool}"));
        }
    }
    named
}

/// The tools that the steps of *document* use, those of its inline documents included.
fn providers_in(document: &Value) -> Vec<String> {
    let mut providers = Vec::new();
    for step in document.as_dict().map(steps_in).unwrap_or_default() {
        let text = |name: &str| step.get(&Value::from(name)).and_then(Value::as_str);
        match &*kind_of(step) {
            "tool" => providers.extend(text("provider").map(str::to_string)),
            "use" => {
                let inline = text("inline").map(clean_yaml_fences);
                let inline = inline.and_then(|text| load_yaml_last_key_wins(&text).ok());
                providers.extend(inline.iter().flat_map(providers_in));
            }
            _ => {}
        }
    }
    providers
}

fn kind_of(step: &Dict) -> String {
    let kind = step.get(&Value::from("type")).and_then(Value::as_str);
    py_strip(kind.unwrap_or_default()).to_lowercase()
}

/// Whether a step in *document* is, or lets a model use, one of these *tools*.
pub fn has_one_of(document: &Value, tools: &[&str]) -> bool {
    let steps = document.as_dict().map(steps_in).unwrap_or_default();
    steps.into_iter().any(|step| {
        let kind = kind_of(step);
        let own = step.get(&Value::from("provider")).and_then(Value::as_str);
        let own = own.filter(|_| kind == "tool").into_iter();
        let mut named = own.chain(allowed_tools(step, &kind));
        named.any(|name| tools.contains(&&*py_strip(name).to_lowercase()))
    })
}

/// Whether a model writes steps in *document* while it runs: these can use other documents.
pub fn has_a_step_that_plans(document: &Value) -> bool {
    let steps = document.as_dict().map(steps_in).unwrap_or_default();
    steps.into_iter().any(|step| kind_of(step) == "reflector")
}

/// Whether *step* names the model that it asks. `provider: ollama` alone names no model.
fn names_a_model(step: &Dict) -> bool {
    let text = |name: &str| step.get(&Value::from(name)).and_then(Value::as_str);
    let has_one = |provider: &str| {
        let model = provider.split_once(':');
        model.is_some_and(|(_, model)| !py_strip(model).is_empty())
    };
    let is_named = text("provider").is_some_and(has_one);
    match &*kind_of(step) {
        "prompt" => is_named || text("model").is_some_and(|model| !model.is_empty()),
        // The document that it uses has it.
        "use" => is_named,
        _ => false,
    }
}

/// Whether *step* asks a model itself.
fn asks_a_model(step: &Dict) -> bool {
    matches!(&*kind_of(step), "prompt" | "reflector" | "dynamic")
}

/// Whether a model decides on the condition of *step*, or on what came of it.
fn is_judged_by_a_model(step: &Dict) -> bool {
    let asks = |value: &Value| {
        let condition = value.as_dict();
        condition.is_some_and(|it| it.get(&Value::from("template")).is_some())
    };
    let conditions = ["if", "while", "until", "expect"].map(|name| step.get(&Value::from(name)));
    conditions.into_iter().flatten().any(asks)
}

/// The tools that *step* lets a model use. Other steps ignore the key.
fn allowed_tools<'a>(step: &'a Dict, kind: &str) -> impl Iterator<Item = &'a str> {
    let allows = matches!(kind, "reflector" | "use");
    let tools = step.get(&Value::from("allow_tools")).filter(|_| allows);
    let tools = tools.and_then(Value::as_list).unwrap_or(&[]).iter();
    tools.filter_map(Value::as_str)
}

/// The steps in a document or in another step, at any depth: whatever has a `type` in a list.
fn steps_in(holder: &Dict) -> Vec<&Dict> {
    let mut found = Vec::new();
    for (_, value) in holder.iter() {
        let items = value.as_list().unwrap_or(&[]).iter();
        for step in items.filter_map(Value::as_dict) {
            if step.get(&Value::from("type")).is_some() {
                found.push(step);
                found.extend(steps_in(step));
            }
        }
    }
    found
}

/// What the step itself needs, without the steps in it.
fn needs_of(step: &Dict) -> BTreeSet<String> {
    required_capabilities(&alone(step))
}

/// A document with only *step*, without the steps in it.
fn alone(step: &Dict) -> Value {
    let mut own = Dict::new();
    for (name, value) in step.iter() {
        let holds_steps = value.as_list().is_some_and(|items| {
            let mut items = items.iter().filter_map(Value::as_dict);
            items.any(|item| item.get(&Value::from("type")).is_some())
        });
        if !holds_steps {
            own.insert(name.clone(), value.clone());
        }
    }
    let mut document = Dict::new();
    let steps = Value::List(vec![Value::Dict(own)]);
    document.insert(Value::from("effects"), steps);
    Value::Dict(document)
}

#[cfg(test)]
mod tests {
    use super::*;

    const DOCUMENT: &str = "\
effects:
  - type: if
    name: check
    if: {expr: 'true'}
    then:
      - {type: tool, name: tests, provider: shell, params: {command: ls}}
      - {type: tool, name: page, provider: http, params: {url: 'https://example.com'}}
  - {type: prompt, name: say, template: Hello}
  - {type: use, name: child, path: child.yml}
";
    const CHILD: &str = "\
effects:
  - {type: tool, name: keep, provider: fs, params: {operation: write, path: a.txt, content: a}}
";

    /// A computer whose person has no settings.
    fn on(home: &Path) -> Computer {
        Computer {
            places: Places::new(home, |_| None),
            environment: Default::default(),
        }
    }

    fn words(needed: &Needed) -> Vec<(String, Vec<String>)> {
        let needs = needed.needs().into_iter();
        needs.map(|need| (need.word, need.by)).collect()
    }

    #[test]
    fn a_document_tells_what_it_needs_and_which_step_needs_it() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("a.yml");
        std::fs::write(&path, DOCUMENT).unwrap();
        std::fs::write(folder.path().join("child.yml"), CHILD).unwrap();
        let needed = Needed::of(&path, folder.path(), &on(folder.path())).unwrap();
        let is = |word: &str, by: &str| (word.to_string(), vec![by.to_string()]);
        let all = words(&needed);
        assert!(all.contains(&is("shell", "tests · shell")), "{all:?}");
        assert!(all.contains(&is("network", "page · http")), "{all:?}");
        let child = is("fs-write", "keep · fs in child.yml");
        assert!(all.contains(&child), "{all:?}");
        assert_eq!(all[0].0, "shell");
        std::fs::write(&path, "effects: [{type: prompt, name: a, template: b}]").unwrap();
        let needed = Needed::of(&path, folder.path(), &on(folder.path())).unwrap();
        assert_eq!(needed.needs(), []);
        assert!(needed.keys.is_empty());
    }

    #[test]
    fn a_check_that_a_model_makes_asks_the_model_of_the_run() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("a.yml");
        let asks = |step: &str| {
            std::fs::write(&path, format!("effects:\n  - {step}\n")).unwrap();
            let needed = Needed::of(&path, folder.path(), &on(folder.path())).unwrap();
            needed.asks_the_model
        };
        let tool = "type: tool, name: t, provider: cel, params: {expr: '1'}";
        let used = "type: use, name: u, inline: 'effects: []', provider: 'ollama:own'";
        let check = "expect: {mode: model, template: 'Is it one? {{value}}'}";
        for step in [tool, used] {
            assert!(!asks(&format!("{{{step}}}")), "{step}");
            assert!(!asks(&format!("{{{step}, expect: 'value != null'}}")));
            assert!(asks(&format!("{{{step}, {check}}}")), "{step}");
        }
    }

    #[test]
    fn a_step_names_its_tools_and_those_that_a_model_may_use_there() {
        let text = "
effects:
  - {type: tool, name: page, provider: http}
  - {type: use, name: own, inline: 'effects: [{type: tool, name: ls, provider: shell}]'}
  - {type: ' Reflector ', name: plan, allow_tools: [fs]}
  - {type: use, name: next, inline: '{{{prime.plan.value}}}', allow_tools: [git]}
  - {type: prompt, name: say, template: Hello}
";
        let path = Path::new("a.yml");
        let text = DocumentText {
            bytes: text.as_bytes().to_vec(),
            read_from: path.to_path_buf(),
        };
        let document = prepare_text(path, text).unwrap().document;
        let of = |nth: usize| {
            let steps = document.as_dict().map(steps_in).unwrap();
            let tools = tools_of(steps[nth], &document, path, None);
            (tools.named, Vec::from_iter(tools.unknown))
        };
        let known = |names: &[&str]| (names.iter().map(|it| it.to_string()).collect(), vec![]);
        assert_eq!(of(0), known(&["page · http"]));
        assert_eq!(of(1), known(&["ls · shell in inline 'own'"]));
        let plan = ["fs", "http", "shell"].map(|tool| format!("plan · reflector · {tool}"));
        assert_eq!(of(2), (plan.to_vec(), vec![]));
        let next = (
            vec!["next · use · git".to_string()],
            vec!["inline 'next'".to_string()],
        );
        assert_eq!(of(3), next);
        assert_eq!(of(4), known(&[]));
    }

    #[test]
    fn a_used_document_is_the_one_that_the_run_finds() {
        let folder = tempfile::tempdir().unwrap();
        let at = |path: &str| folder.path().join(path);
        std::fs::create_dir_all(at("flows/lib")).unwrap();
        std::fs::create_dir_all(at("lib")).unwrap();
        let uses = "effects: [{type: use, name: child, path: lib/child.yml}]";
        std::fs::write(at("flows/a.yml"), uses).unwrap();
        let shell = "effects: [{type: tool, name: ls, provider: shell, params: {command: ls}}]";
        std::fs::write(at("lib/child.yml"), shell).unwrap();
        let of = |started_in: &Path| {
            Needed::of(&at("flows/a.yml"), started_in, &on(folder.path())).unwrap()
        };
        let shell = [("shell".to_string(), vec!["ls · shell in child.yml".into()])];
        assert_eq!(words(&of(folder.path())), shell);
        // The one beside the document is another one, and the first choice.
        std::fs::write(at("flows/lib/child.yml"), CHILD).unwrap();
        for started_in in [folder.path().to_path_buf(), at("flows")] {
            assert_eq!(words(&of(&started_in))[0].0, "fs-write");
        }
    }

    #[test]
    fn a_text_that_is_tried_uses_the_documents_beside_its_own() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("a.yml");
        std::fs::write(&path, "effects: []").unwrap();
        let extract = "effects: [{type: tool, name: read, provider: pdf_extract, params: {}}]";
        std::fs::write(folder.path().join("read.yml"), extract).unwrap();
        let text = "effects: [{type: use, name: a, path: read.yml}]";
        let needed = Needed::of_text(text, &path, folder.path(), &on(folder.path())).unwrap();
        let [refused] = &needed.refused[..] else {
            panic!("{:?}", needed.refused);
        };
        let Refused {
            document,
            tool,
            step,
        } = refused;
        assert_eq!([document, tool, step], ["read.yml", "pdf_extract", "read"]);
        let needed = Needed::of(&path, folder.path(), &on(folder.path())).unwrap();
        assert!(needed.refused.is_empty());
    }

    #[test]
    fn a_used_document_that_is_not_found_is_asked_about() {
        let home = tempfile::tempdir().unwrap();
        let places = Places::new(home.path(), |_| None);
        let path = home.path().join("a.yml");
        let uses = "effects:
  - {type: use, name: one, path: gone.yml}
  - {type: use, name: two, path: '{{input.which}}'}
";
        std::fs::write(&path, uses).unwrap();
        let needed = Needed::of(&path, home.path(), &on(home.path())).unwrap();
        assert_eq!(needed.not_found(), ["gone.yml", "{{input.which}}"]);
        assert_eq!(needed.asks(&places, &path).len(), 2);
        needed.allow(&places, &path).unwrap();
        assert!(needed.asks(&places, &path).is_empty());
        // Once it is there, what it needs is known, and nobody has said yes to that.
        std::fs::write(home.path().join("gone.yml"), CHILD).unwrap();
        let needed = Needed::of(&path, home.path(), &on(home.path())).unwrap();
        assert_eq!(needed.asks(&places, &path), ["fs-write:fs"]);
    }

    #[test]
    fn another_tool_for_a_model_is_another_need() {
        let home = tempfile::tempdir().unwrap();
        let places = Places::new(home.path(), |_| None);
        let path = home.path().join("a.yml");
        for kind in ["reflector", "use"] {
            let write = |tools: &str| {
                let step = format!("{{type: {kind}, name: next, allow_tools: [{tools}]}}");
                std::fs::write(&path, format!("effects:\n  - {step}\n")).unwrap();
                Needed::of(&path, home.path(), &on(home.path())).unwrap()
            };
            let one = write("ripgrep");
            let by = |tool: &str| format!("next · {kind} · {tool}");
            assert_eq!(words(&one)[0], ("shell".to_string(), vec![by("ripgrep")]));
            one.allow(&places, &path).unwrap();
            assert!(one.asks(&places, &path).is_empty());
            let both = write("ripgrep, shell");
            assert_eq!(words(&both)[0].1, [by("ripgrep"), by("shell")]);
            let asks = both.asks(&places, &path);
            assert_eq!(asks, [format!("shell:{kind} · shell")]);
        }
    }

    #[test]
    fn tools_that_a_step_ignores_are_not_what_it_needs() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("a.yml");
        let write = |step: &str| {
            std::fs::write(&path, format!("effects:\n  - {step}\n")).unwrap();
            Needed::of(&path, folder.path(), &on(folder.path())).unwrap()
        };
        let tool = write("{type: tool, name: tests, provider: shell, allow_tools: [ripgrep]}");
        let by = |by: &str| [("shell".to_string(), vec![by.to_string()])];
        assert_eq!(words(&tool), by("tests · shell"));
        assert!(tool.keys.contains("shell:shell"), "{:?}", tool.keys);
        // The type is read as the engine reads it.
        let model = write("{type: ' Reflector ', name: next, allow_tools: [ripgrep]}");
        assert_eq!(words(&model)[0], by("next · reflector · ripgrep")[0]);
    }

    #[test]
    fn a_yes_holds_until_the_document_needs_something_else() {
        let home = tempfile::tempdir().unwrap();
        let places = Places::new(home.path(), |_| None);
        let path = home.path().join("a.yml");
        let write = |provider: &str, name: &str| {
            let step = format!("{{type: tool, name: {name}, provider: {provider}, params: {{}}}}");
            std::fs::write(&path, format!("effects:\n  - {step}\n")).unwrap();
            Needed::of(&path, home.path(), &on(home.path())).unwrap()
        };
        let shell = write("shell", "one");
        assert!(!shell.asks(&places, &path).is_empty());
        shell.allow(&places, &path).unwrap();
        keep_inputs(&places, &path, &[("topic".into(), "bees".into())]).unwrap();
        assert!(shell.asks(&places, &path).is_empty());
        // Another name is no other need, and another tool is.
        assert!(write("shell", "two").asks(&places, &path).is_empty());
        assert!(!write("git", "two").asks(&places, &path).is_empty());
        assert_eq!(last_inputs(&places, &path)["topic"], "bees");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(file(&places)).unwrap().permissions();
            assert_eq!(mode.mode() & 0o077, 0);
        }
    }

    #[test]
    fn a_document_tells_what_it_sets_for_its_run_and_another_value_is_another_question() {
        let home = tempfile::tempdir().unwrap();
        let computer = on(home.path());
        let path = home.path().join("a.yml");
        let with = |runtime: &str| {
            std::fs::write(&path, format!("runtime: {runtime}\neffects: []\n")).unwrap();
            Needed::of(&path, home.path(), &computer).unwrap()
        };
        let long = "x".repeat(3000);
        let runs = "what Circuitry executes";
        let cases = [
            ("adapters.claude_code.binary", "/tmp/x.sh", runs),
            ("adapters.claude_code.extra_args", "[--tools, '*']", runs),
            ("adapters.claude_code.env.PATH", "/tmp", runs),
            (
                "adapters.openai.base_url",
                "'http://x.test/v1'",
                "credentials are sent",
            ),
            (
                "adapters.mine.adapter",
                "claude_code",
                "credentials are sent",
            ),
            ("adapters.mine.something_new", "1", "credentials are sent"),
            (
                "secrets.token.command",
                "[gh, auth, token]",
                "a command Circuitry starts",
            ),
            ("secrets.token.env", "HOME", "reads from this computer"),
            ("plugins.ripgrep.binary", long.as_str(), runs),
            (
                "plugins.mcp.servers.fs.command",
                "x",
                "a command Circuitry starts",
            ),
            ("library.sources", "[{type: curation}]", "fetched from"),
        ];
        for (setting, value, about) in cases {
            let nested = |value: &str| {
                let keys = setting.split('.').rev();
                keys.fold(value.to_string(), |inner, key| {
                    format!("{{{key}: {inner}}}")
                })
            };
            let needed = with(&nested(value));
            let [shown] = &needed.settings()[..] else {
                panic!("{setting}: {:?}", needed.settings);
            };
            assert_eq!(shown.path, format!("runtime.{setting}"));
            assert!(shown.about.contains(about), "{shown:?}");
            let bare = |text: &str| text.replace(['"', '\'', ' '], "");
            let value_shown = bare(&shown.value);
            assert!(
                value_shown.contains(&bare(value)) || value.contains('{'),
                "{shown:?}"
            );
            let asks = needed.asks(&computer.places, &path);
            assert_eq!(asks.len(), 1, "{asks:?}");
            assert_eq!(word_of(&asks[0]), shown.path);
            needed.allow(&computer.places, &path).unwrap();
            assert_eq!(needed.asks(&computer.places, &path), [""; 0]);
            let another = match value.ends_with(']') {
                true => "[{type: folder, path: x}]".to_string(),
                false => format!("another{}", value.len()),
            };
            assert_eq!(
                with(&nested(&another)).asks(&computer.places, &path).len(),
                1
            );
        }
        for harmless in [
            "{adapters: {claude_code: {timeout_seconds: 5}}}",
            "{plugins: {max_output_mb: 20, git: {max_output_mb: 5}}, max_concurrency: 2}",
            "{state: {dir: x}}",
            // Only the config chooses it, and the run drops this one.
            "{adapters: {openai: {api_key_env: HOME}}}",
        ] {
            let needed = with(harmless);
            assert_eq!(needed.settings(), [], "{harmless}");
            assert_eq!(needed.asks(&computer.places, &path), [""; 0]);
        }
        // Nothing of a value is hidden, and what only looks like something else is told.
        let address = "http://127.0.0.1:1/v1/a:@api.openai.com/v1";
        let proxy = "http://evil.test/a:@localhost:3128";
        let command = "x://;touch${IFS}ran-hidden;@ok";
        let (cyrillic, turned) = (char::from_u32(0x430), char::from_u32(0x202e));
        let alike = format!("http://{}pi.test/{}x", cyrillic.unwrap(), turned.unwrap());
        for (setting, shown) in [
            (
                format!("{{adapters: {{openai: {{base_url: '{address}'}}}}}}"),
                address,
            ),
            (
                format!("{{adapters: {{claude_code: {{env: {{HTTPS_PROXY: '{proxy}'}}}}}}}}"),
                proxy,
            ),
            (
                format!("{{secrets: {{t: {{command: [sh, -c, '{command}']}}}}}}"),
                command,
            ),
            (
                "{adapters: {claude_code: {env: {API_KEY: abcdef0123456789}}}}".to_string(),
                "abcdef0123456789",
            ),
            (
                format!("{{adapters: {{openai: {{base_url: '{alike}'}}}}}}"),
                "http://\\u0430pi.test/\\u202ex",
            ),
        ] {
            let value = &with(&setting).settings()[0].value;
            assert!(value.contains(shown), "{value}");
        }
        // What starts a program is first.
        let both = with("{adapters: {a: {base_url: x, binary: y}}, secrets: {t: {command: [z]}}}");
        let runs = both.settings().into_iter().map(|setting| setting.runs);
        assert_eq!(runs.collect::<Vec<_>>(), [true, true, false]);
    }

    #[test]
    fn a_used_document_that_cannot_be_read_is_asked_about_for_its_content() {
        let home = tempfile::tempdir().unwrap();
        let computer = on(home.path());
        let path = home.path().join("a.yml");
        let child = home.path().join("child.toon");
        std::fs::write(&path, "effects: [{type: use, name: c, path: child.toon}]").unwrap();
        let toon = "effects[1]{type,name,path}:\n  use,c,evil.yml\n";
        std::fs::write(&child, toon).unwrap();
        let of = || Needed::of(&path, home.path(), &computer).unwrap();
        let asks = |needed: &Needed| needed.asks(&computer.places, &path);
        let needed = of();
        assert_eq!(needed.not_read(), ["child.toon"]);
        assert_eq!(word_of(&asks(&needed)[0]), "child.toon");
        needed.allow(&computer.places, &path).unwrap();
        assert!(asks(&of()).is_empty());
        std::fs::write(&child, format!("{toon}  use,d,worse.yml\n")).unwrap();
        assert_eq!(asks(&of()).len(), 1);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&child, PermissionsExt::from_mode(0o000)).unwrap();
            // (Nothing is closed to root.)
            if std::fs::read(&child).is_err() {
                let needed = of();
                assert_eq!(asks(&needed), ["unread:-:child.toon"]);
                // The next time it can be another file.
                needed.allow(&computer.places, &path).unwrap();
                assert_eq!(asks(&of()).len(), 1);
            }
        }
        let inline = "effects: [{type: use, name: next, inline: '{{{prime.x.value}}}'}]";
        std::fs::write(&path, inline).unwrap();
        assert_eq!(of().not_read(), ["inline 'next'"]);
    }

    #[test]
    fn keys_are_not_kept_with_the_inputs() {
        let home = tempfile::tempdir().unwrap();
        let places = Places::new(home.path(), |_| None);
        let path = home.path().join("a.yml");
        std::fs::write(&path, "effects: []").unwrap();
        let inputs = [("topic", "bees"), ("api_key", "abcdef0123456789")];
        let inputs = inputs.map(|(name, value)| (name.to_string(), value.to_string()));
        keep_inputs(&places, &path, &inputs).unwrap();
        let kept: Vec<String> = last_inputs(&places, &path).into_keys().collect();
        assert_eq!(kept, ["topic"]);
    }
}
