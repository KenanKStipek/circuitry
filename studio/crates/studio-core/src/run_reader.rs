//! Reads one run's files while it goes, or once when it is over, with osi's own code.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use electricity_compiler::file_cache;
use oscilloscope_core::history::{self, DocumentStats};
use oscilloscope_core::model::{self, RunModel};
use oscilloscope_core::observe::{Event, EventsTailer, LiveStatePoller, parse_event};
use oscilloscope_core::plan::{self, PlanTree, RunInputs, UsedText};
use oscilloscope_core::text_of_run::{DocumentOfRun, KeptText};
use serde_json::Value;

use crate::places::Places;
use crate::run_document::{RunDocument, pass_index};
use crate::settings::with_short_paths;
use crate::shell::Environment;

/// Both engines write the result after `run_end`: how long it is waited for.
const RESULT_TIME_LIMIT: Duration = Duration::from_secs(5);

/// Where a run's files are, and what is known of it before they are read.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RunFiles {
    pub folder: Option<PathBuf>,
    pub live_state: PathBuf,
    /// The result, written at the end.
    pub state: PathBuf,
    pub events: PathBuf,
    pub document: Option<PathBuf>,
    /// The document's text as it was when the Studio started the run.
    pub document_copy: Option<PathBuf>,
    /// The texts of the document and of those that it uses, as they were then.
    pub kept: Vec<KeptText>,
    pub config: Option<PathBuf>,
    /// Where the engine was started: it looks there for the project's own config.
    pub started_in: Option<PathBuf>,
    pub engine: Option<String>,
    pub label: Option<String>,
}

impl RunFiles {
    /// The names that osi gives the files of a run in *folder*.
    pub fn in_folder(folder: &Path) -> Self {
        RunFiles {
            live_state: folder.join("state.live.json"),
            state: folder.join("state.json"),
            events: folder.join("events.jsonl"),
            folder: Some(folder.to_path_buf()),
            ..RunFiles::default()
        }
    }
}

/// What reading a run needs to know of the computer.
#[derive(Clone)]
pub struct Computer {
    pub places: Places,
    pub environment: Environment,
}

/// A decision, as the events tell it. The core keeps only which way an `if` went.
#[derive(Debug, Clone, PartialEq)]
pub struct DecisionEvent {
    pub path: String,
    pub at: String,
    /// When the engine began to ask, as near as the events say it.
    pub asked_at: Option<String>,
    pub raw: Value,
}

/// A step that failed, or something a step said.
#[derive(Debug, Clone, PartialEq)]
pub struct Said {
    pub path: String,
    pub at: String,
    pub text: String,
    pub is_warning: bool,
}

pub struct RunReader {
    pub files: RunFiles,
    computer: Arc<Computer>,
    live: LiveStatePoller,
    tail: EventsTailer,
    pub model: RunModel,
    pub state: Option<Value>,
    pub plan: PlanTree,
    is_planned: bool,
    pub document: RunDocument,
    /// What the `use` steps in it run, as far as the texts are the run's.
    pub used: Vec<UsedText>,
    /// How often the document was read. The page has the drawing of one of these.
    pub document_reads: u32,
    pub usual: Option<DocumentStats>,
    pub decisions: Vec<DecisionEvent>,
    pub failures: Vec<Said>,
    pub reports: Vec<Said>,
    /// How often each reflector asked for a plan.
    pub plans_asked: HashMap<String, u32>,
    ended_at: Option<Instant>,
    is_whole: bool,
}

impl RunReader {
    pub fn new(files: RunFiles, computer: Arc<Computer>) -> Self {
        RunReader {
            live: LiveStatePoller::new(&files.live_state),
            tail: EventsTailer::new(&files.events),
            files,
            computer,
            model: RunModel::new(),
            state: None,
            plan: PlanTree::empty(),
            is_planned: false,
            document: RunDocument::default(),
            used: Vec::new(),
            document_reads: 0,
            usual: None,
            decisions: Vec::new(),
            failures: Vec::new(),
            reports: Vec::new(),
            plans_asked: HashMap::new(),
            ended_at: None,
            is_whole: false,
        }
    }

    /// The run is over and its result is read: nothing about it changes any more.
    pub fn is_whole(&self) -> bool {
        self.is_whole
    }

    /// The run said that it ended.
    pub fn has_ended(&self) -> bool {
        self.model.run_ended_by_events() || self.state.as_ref().is_some_and(model::run_ended)
    }

    pub fn run_id(&self) -> Option<&str> {
        let in_state = || self.state.as_ref().and_then(model::run_id);
        self.model.run_start_id().or_else(in_state)
    }

    /// Reads what is new, and says whether there was anything. *is_going* is whether the engine's
    /// process was there before the call.
    pub fn read(&mut self, is_going: bool) -> bool {
        if self.is_whole {
            return false;
        }
        let state = self.live.poll();
        let events = self.tail.poll();
        if self.tail.restart_pending() {
            // A later run writes to the same files: there is nothing more to learn of this one.
            self.is_whole = true;
            return true;
        }
        let mut is_new = state.is_some() || !events.is_empty();
        if state.is_some() {
            self.model.state_changed();
        }
        for raw in events {
            self.take_event(raw);
        }
        if let Some(state) = state {
            self.take_state(state);
        }
        if !is_going || self.has_ended() {
            is_new |= self.finish(is_going);
        }
        is_new
    }

    fn take_event(&mut self, raw: Value) {
        if let Some(event) = parse_event(&raw) {
            self.model.observe_event(&event);
            if let Event::Start { path, .. } = &event {
                // In a loop without a name it starts again at the same place.
                self.plans_asked.remove(path);
                if let Some(reflector) = path.strip_suffix(".inner") {
                    *self.plans_asked.entry(reflector.to_string()).or_default() += 1;
                }
            }
        }
        let text = |name: &str| raw.get(name).and_then(Value::as_str).map(str::to_string);
        let (Some(kind), Some(at)) = (text("ev"), text("ts")) else {
            return;
        };
        let Some(path) = text("path") else { return };
        match kind.as_str() {
            "decision" => {
                let asked_at = self.asked_at(&path, &raw);
                self.decisions.push(DecisionEvent {
                    path,
                    at,
                    asked_at,
                    raw,
                });
            }
            "report" => self.reports.push(Said {
                path,
                at,
                text: text("message").unwrap_or_default(),
                is_warning: text("level").as_deref() == Some("warning"),
            }),
            // A failure passes through every step around it, which end later.
            "end" if raw.get("ok") == Some(&Value::Bool(false)) => {
                let inside = format!("{path}.");
                let error = text("error").unwrap_or_default();
                // Each one around it says where in it that was, and then the same.
                let passed_on = self.failures.iter().rev().any(|failure| {
                    failure.path.starts_with(&inside) && error.ends_with(&failure.text)
                });
                if !passed_on {
                    self.failures.push(Said {
                        path,
                        at,
                        text: error,
                        is_warning: false,
                    });
                }
            }
            _ => {}
        }
    }

    /// An `if` asks when it starts, and a `while` when the last step of the pass has ended.
    fn asked_at(&self, path: &str, raw: &Value) -> Option<String> {
        if raw.get("mode").and_then(Value::as_str) == Some("cel") {
            return None;
        }
        let started = self.model.event_started_at(path);
        if raw.get("kind").and_then(Value::as_str) == Some("if") {
            return started.map(str::to_string);
        }
        let inside = format!("{path}.");
        let ended = self.model.step_intervals().iter().rev();
        let last = ended
            .take(1000)
            .find(|step| step.path.starts_with(&inside))
            .map(|step| step.end_ts.as_str());
        last.or(started).map(str::to_string)
    }

    fn take_state(&mut self, state: Value) {
        self.model.note_new_state();
        self.plan.note_what_ran(&state);
        // A document that a step uses can have been written since the run began.
        if !self.is_planned || !self.plan.is_of(&state) {
            self.is_planned = true;
            self.make_plan(&state);
        }
        self.state = Some(state);
    }

    /// Takes the result, once it is there. Whether it changed anything.
    fn finish(&mut self, is_going: bool) -> bool {
        let ended_at = *self.ended_at.get_or_insert_with(Instant::now);
        let result = std::fs::read(&self.files.state).ok();
        let result = result.and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok());
        let own_id = self.run_id();
        let result = result.filter(|state| {
            let id = model::run_id(state);
            model::run_ended(state) && (own_id.is_none() || id.is_none() || id == own_id)
        });
        // Without a process nothing more is written.
        if result.is_none() && is_going && ended_at.elapsed() < RESULT_TIME_LIMIT {
            return false;
        }
        if let Some(state) = result {
            self.model.state_changed();
            self.take_state(state);
        }
        let state = self.state.as_ref();
        self.model.backfill_from_final_state(state, &self.plan);
        self.is_whole = true;
        true
    }

    /// Reads the document, for what the run hasn't come to yet. Without it the run is shown from
    /// what it did.
    fn make_plan(&mut self, state: &Value) {
        let named = model::orchestration_path(state).map(Path::new);
        let named = named.filter(|path| path.is_absolute());
        if let Some(named) = named {
            self.files.document = Some(named.to_path_buf());
        }
        let Some(path) = self.files.document.clone() else {
            return;
        };
        // The texts of the plan are read once more for the steps in them.
        let _files = file_cache::enter();
        self.plan = self.compile(&path, state).unwrap_or_else(PlanTree::empty);
        self.used = self.plan.used_texts();
        self.document_reads += 1;
        if let Some(text) = self.document_text() {
            self.document = RunDocument::read_with(&text, &path, &self.used);
        }
        let history = &self.computer.places.history;
        let records = history::read_records(history, &path.to_string_lossy());
        let hash = state.pointer("/runtime/last_run/document_hash");
        let hash = hash.and_then(Value::as_str);
        self.usual = Some(history::compute_stats(&records, hash, &self.plan));
    }

    fn compile(&self, path: &Path, state: &Value) -> Option<PlanTree> {
        let inputs = plan::watched_run_inputs(state, &[]).ok()?;
        let ran = (state, &self.plan);
        plan_of(&self.computer, &self.files, path, &inputs, Some(ran))
    }

    /// What the engine said, for whoever looks at this run.
    pub fn with_short_paths(&self, text: &str) -> String {
        let document = self.files.document.as_deref();
        let root = self.files.started_in.as_deref();
        let root = root.or(document.and_then(Path::parent));
        with_short_paths(text, root, &self.computer.places.home)
    }

    /// The text of the document that ran.
    pub fn document_text(&self) -> Option<String> {
        let copy = self.files.document_copy.iter();
        let mut files = copy.chain(&self.files.document);
        files.find_map(|path| std::fs::read_to_string(path).ok())
    }
}

/// The plan of a run of *document* with these *files*, from the texts that *ran*, by a state of it and
/// the plan that it had until now, or, before it runs, from those that are there.
pub fn plan_of(
    computer: &Computer,
    files: &RunFiles,
    document: &Path,
    inputs: &RunInputs,
    ran: Option<(&Value, &PlanTree)>,
) -> Option<PlanTree> {
    let Computer {
        places,
        environment,
    } = computer;
    let trust = oscilloscope_core::config_discovery::TRUST_PROJECT_CONFIG_ENV;
    let trust = environment.get(trust).and_then(|it| it.into_string().ok());
    let config = environment.get("CIRCUITRY_CONFIG");
    let config = config.filter(|it| !it.is_empty()).map(PathBuf::from);
    let started_in = files.started_in.as_deref();
    let config = plan::discover_config(
        files.config.as_deref(),
        &places.home,
        started_in.or(document.parent()).unwrap_or(Path::new(".")),
        trust.as_deref(),
        config.as_deref(),
    );
    let of_run = DocumentOfRun {
        file: document.to_path_buf(),
        is_from_the_user: false,
        run_dir: files.folder.clone(),
        kept: files.kept.clone(),
    };
    let (state, replaced) = ran.unzip();
    let config = config.as_ref().map(|config| config.path());
    plan::compile_for_run(&of_run, state, config, inputs, started_in, replaced).ok()
}

/// The path around *path*, and which pass it is in there: `prime.fix.iter_2.patch` is in the third
/// pass of `prime.fix`.
pub fn pass_around(path: &str) -> Option<(&str, u32)> {
    let mut at = path;
    while let Some((around, segment)) = at.rsplit_once('.') {
        if let Some(pass) = pass_index(segment) {
            return Some((around, pass));
        }
        at = around;
    }
    None
}
