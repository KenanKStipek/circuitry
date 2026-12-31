//! A run as the page shows it: its steps, its decisions, the plans a model wrote, its story and its
//! time. Every text is made here, with osi's own words and figures.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use oscilloscope_core::diff::parse_instant;
use oscilloscope_core::format::{self, ClockZone};
use oscilloscope_core::history;
use oscilloscope_core::model::{self, NodeMeta, ProcessState, SkipReason, StatusKind};
use oscilloscope_core::names;
use oscilloscope_core::render::{self, Header, Row, RowKind};
use oscilloscope_core::silence::ModelWait;
use oscilloscope_core::summary::json_value_summary;
use serde::Serialize;
use serde_json::Value;
use specta::Type;

use crate::changes::{Changes, Keyed};
use crate::earlier::{self, Reused};
use crate::run_document::{Found, pass_index, steps_of_a_plan};
pub use crate::run_question::{AskedStep, Paused};
use crate::run_reader::{DecisionEvent, RunReader, pass_around};

/// How much of a value stands in a line.
const SHORT: usize = 160;

#[derive(Debug, Clone, PartialEq, Serialize, Type)]
pub struct RunView {
    pub run: RunHead,
    pub steps: Vec<StepRow>,
    pub passes: Vec<Passes>,
    pub decisions: Vec<Decision>,
    pub written: Vec<WrittenPlan>,
    pub story: Vec<StoryLine>,
    pub timeline: Vec<Bar>,
}

/// What is different from the last time. What isn't there is as it was.
#[derive(Debug, Clone, PartialEq, Serialize, Type)]
pub struct RunChange {
    pub id: String,
    pub run: Option<RunHead>,
    pub steps: Option<Changes<StepRow>>,
    pub passes: Option<Changes<Passes>>,
    pub decisions: Option<Changes<Decision>>,
    pub written: Option<Changes<WrittenPlan>>,
    pub story: Option<Changes<StoryLine>>,
    pub timeline: Option<Changes<Bar>>,
}

/// The run itself. Every other time is in milliseconds after `started`.
#[derive(Debug, Clone, PartialEq, Serialize, Type)]
pub struct RunHead {
    pub id: String,
    /// Its label, or the name that osi gives it too, `misty-spruce`.
    pub name: String,
    pub label: Option<String>,
    /// The document's file name.
    pub document: String,
    /// Another number when there is more to know of the steps in the document: `run_document` has them.
    pub document_reads: u32,
    pub engine: String,
    /// What its steps have asked so far, `qwen3:8b`, or `3 models`.
    pub model: Option<String>,
    pub status: RunStatus,
    /// As ISO 8601.
    pub started: Option<String>,
    pub ended: Option<String>,
    /// How long it took, once it has ended.
    pub time: Option<String>,
    pub error: Option<String>,
    /// The totals are of this run alone, without what `from` has reused.
    pub totals: Totals,
    /// The earlier run that it goes on in.
    pub from: Option<CameFrom>,
    /// `misty-spruce`: the run that was put aside while it waited, and that this one goes on with.
    pub goes_on_with: Option<String>,
    /// The run that has gone on with this one.
    pub went_on_in: Option<String>,
    /// How many questions to a person are open.
    pub questions: u32,
    pub paused: Option<Paused>,
}

/// Where a run comes from that started from a step of an earlier one.
#[derive(Debug, Clone, PartialEq, Serialize, Type)]
pub struct CameFrom {
    /// The engine's own id of the earlier run.
    pub run_id: String,
    /// The name that every run with this id has, `misty-spruce`, for one that has no label.
    pub name: String,
    /// The row that it started at.
    pub step: String,
    /// `pass 2 › review`
    pub place: String,
    /// The person wrote the step's value.
    pub is_edited: bool,
    pub reused: Reused,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Type)]
#[serde(rename_all = "lowercase")]
pub enum RunStatus {
    /// The engine reads the document. Nothing of it has run.
    Starting,
    Running,
    /// A question to a person is open, and nothing else runs.
    Waits,
    /// It isn't there any more, and goes on with an answer.
    Paused,
    /// Asked to stop: `finally:` runs.
    Stopping,
    Ended,
    Failed,
    Stopped,
    /// The engine is gone, and nobody asked it to stop.
    Lost,
    /// It was paused, and another run has gone on with it.
    #[serde(rename = "went_on")]
    WentOn,
}

impl RunStatus {
    /// It isn't over. An engine makes it, unless it is paused.
    pub fn is_going(self) -> bool {
        matches!(
            self,
            RunStatus::Starting
                | RunStatus::Running
                | RunStatus::Waits
                | RunStatus::Paused
                | RunStatus::Stopping
        )
    }
}

/// What a step of the document did in the latest run of it.
#[derive(Debug, Clone, PartialEq, Serialize, Type)]
pub struct LastStep {
    /// Its place in the document as it was then: its `document_path`.
    pub step: String,
    /// The row of its last pass: what a try of it, or a run that goes on from it, names.
    pub row: String,
    pub name: String,
    pub kind: String,
    /// `3 passes · 21.1s`, and `13.4 kt · $0.05`.
    pub lines: Vec<String>,
    /// What it wrote last, in one line, and cut.
    pub value: Option<String>,
}

/// What a run has spent itself.
pub struct Spent {
    pub sent: u64,
    pub received: u64,
    pub cached: Option<u64>,
    /// The tokens of the calls that go, as far as they are known.
    pub estimate: u64,
    pub usd: Option<f64>,
    pub is_lower_bound: bool,
}

/// osi's Totals line.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Type)]
pub struct Totals {
    /// `↑63.5k`
    pub sent: String,
    /// `↓3.8k`
    pub received: String,
    /// `(9.7 kt cached)`, of what was sent.
    pub cached: Option<String>,
    /// `67.3 kt`, both together.
    pub tokens: String,
    /// Some of it is an estimate for what runs now.
    pub is_estimate: bool,
    /// `≥$0.20` while more can come.
    pub cost: Option<String>,
    /// `90% unpriced`
    pub unpriced: Option<String>,
    /// `19/19`
    pub effects: String,
    pub effects_done: u32,
    pub effects_known: Option<u32>,
    /// Against the usual tokens, `+12%`.
    pub usual: Option<String>,
    /// When it is likely to end, by the clock.
    pub eta: Option<String>,
}

/// One step, in the order of the document. A pass is a row too.
#[derive(Debug, Clone, PartialEq, Serialize, Type)]
pub struct StepRow {
    /// Its place in the state, `prime.triage.fix.iter_1.patch`.
    pub id: String,
    /// The outline's step (its `document_path`) that this is. For a step that a model wrote it is
    /// the reflector's, a slash and the name.
    pub step: Option<String>,
    pub depth: u32,
    /// `patch`, `pass 2`, or the pass's own name.
    pub name: String,
    pub kind: String,
    /// The name of the pass it is in.
    pub pass: Option<String>,
    pub status: StepStatus,
    pub started: Option<u32>,
    pub ended: Option<u32>,
    /// `5.3s`, once it has ended. The page counts while it runs.
    pub time: Option<String>,
    pub tokens: Option<String>,
    pub cost: Option<String>,
    /// `~24s`: what it usually takes, until it has ended.
    pub usual: Option<String>,
    /// While it runs what it does (`thinking`, `writing`, an agent's tool), then `5.3s · 4.0 kt`.
    pub line: Option<String>,
    /// The last sign of the model that it waits for, whose reply comes piece by piece. The page
    /// counts from there, and says so after a while.
    pub silent_since: Option<u32>,
    pub error: Option<String>,
    /// It ran in the earlier run that this one goes on in. Its time is the one that it took there.
    pub is_reused: bool,
    /// The person wrote its value.
    pub is_edited: bool,
    /// It asks a person.
    pub question: Option<AskedStep>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Type)]
#[serde(rename_all = "kebab-case")]
pub enum StepStatus {
    /// Its turn hasn't come yet.
    Waiting,
    Running,
    /// It waits for the answer of a person.
    Asks,
    Done,
    Failed,
    /// Failed, and the run went on: `on_error`.
    Handled,
    Skipped,
    /// In the branch that wasn't chosen.
    NotTaken,
    Cancelled,
}

/// How far a loop or a reflector is.
#[derive(Debug, Clone, PartialEq, Serialize, Type)]
pub struct Passes {
    pub id: String,
    pub step: Option<String>,
    pub now: u32,
    /// How many there can be, if there is a limit.
    pub of: Option<u32>,
    pub word: PassWord,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Type)]
#[serde(rename_all = "lowercase")]
pub enum PassWord {
    Pass,
    Plan,
}

/// A question that decides what runs, with every time it was asked.
#[derive(Debug, Clone, PartialEq, Serialize, Type)]
pub struct Decision {
    pub id: String,
    /// The row it is about: the `if`, the loop, or the reflector.
    pub row: String,
    pub step: Option<String>,
    pub name: String,
    pub kind: DecisionKind,
    /// `cel`, `model` or `decision`.
    pub mode: String,
    /// The question or the expression, as the document has it.
    pub question: Option<String>,
    pub times: Vec<Answer>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Type)]
#[serde(rename_all = "lowercase")]
pub enum DecisionKind {
    If,
    While,
    /// Whether a reflector's model said that it is done.
    Done,
}

impl QuestionAfter {
    pub fn forget_the_answer(&mut self) {
        self.answer = None;
        self.is_yes = None;
        self.leads = None;
        self.probability = None;
    }
}

/// The question that comes right after a step.
#[derive(Debug, Clone, PartialEq, Serialize, Type)]
pub struct QuestionAfter {
    /// The question or the expression, as the document has it.
    pub text: Option<String>,
    /// Of the `if` or the loop that asks.
    pub name: String,
    pub row: String,
    /// What a yes leads to: `again`, or the steps in `then`.
    pub yes: String,
    /// `go on`, or the steps in `else`.
    pub no: String,
    /// `yes`, `no`, `true`, `false`, once it was asked.
    pub answer: Option<String>,
    pub is_yes: Option<bool>,
    /// The one of `yes` and `no` that the answer leads to.
    pub leads: Option<String>,
    /// `0.83`, from a decision model.
    pub probability: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Type)]
pub struct Answer {
    /// The pass it was asked in or after.
    pub pass: Option<String>,
    pub at: Option<u32>,
    pub read: Vec<ReadValue>,
    /// `yes`, `no`, `true`, `false`, `done`, `not done`.
    pub answer: String,
    /// Whether it leads into the loop again, or into `then`.
    pub is_yes: bool,
    /// `0.83`, from a decision model.
    pub probability: Option<String>,
    pub followed: String,
    /// What would have followed another answer.
    pub otherwise: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Type)]
pub struct ReadValue {
    /// `prime.review.value`, as the document has it.
    pub reference: String,
    /// The row that wrote it.
    pub row: Option<String>,
    /// In one line, and cut.
    pub short: String,
    /// `1.2 kB`
    pub size: String,
}

/// Steps that a model wrote while the run went.
#[derive(Debug, Clone, PartialEq, Serialize, Type)]
pub struct WrittenPlan {
    pub id: String,
    /// The reflector's row.
    pub row: String,
    pub step: Option<String>,
    /// `follow_up`
    pub name: String,
    /// `plan 1`
    pub pass: String,
    pub at: Option<u32>,
    /// The plan as the model wrote it.
    pub text: String,
    pub steps: Vec<PlannedStep>,
    /// The model said that nothing is missing any more.
    pub is_done: bool,
    /// Why it wasn't run.
    pub refused: Option<String>,
    /// The step that asked for it.
    pub by: Option<String>,
    pub model: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Type)]
pub struct PlannedStep {
    pub name: Option<String>,
    pub kind: String,
}

/// Something worth telling of the run.
#[derive(Debug, Clone, PartialEq, Serialize, Type)]
pub struct StoryLine {
    pub id: String,
    pub sign: StorySign,
    /// `13:10:05`
    pub clock: String,
    pub at: u32,
    pub text: String,
    pub row: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Type)]
#[serde(rename_all = "lowercase")]
pub enum StorySign {
    Start,
    End,
    Decision,
    Loop,
    Plan,
    Failed,
    Handled,
    Report,
    Warning,
    /// To a person, and the answer.
    Question,
}

/// A call, or the asking of a question.
#[derive(Debug, Clone, PartialEq, Serialize, Type)]
pub struct Bar {
    pub id: String,
    pub row: String,
    pub name: String,
    pub kind: BarKind,
    pub start: u32,
    /// Not there while it runs.
    pub end: Option<u32>,
    pub status: StepStatus,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Type)]
#[serde(rename_all = "lowercase")]
pub enum BarKind {
    Call,
    Decision,
    Plan,
    /// It waited for a person.
    Question,
}

macro_rules! keyed {
    ($($type:ty),*) => {$(
        impl Keyed for $type {
            fn key(&self) -> &str {
                &self.id
            }
        }
    )*};
}
keyed!(StepRow, Passes, Decision, WrittenPlan, StoryLine, Bar);

impl RunView {
    /// What to do to *self* to have *new*. Nothing when they are the same.
    pub fn change_to(&self, new: &RunView) -> Option<RunChange> {
        fn list<T: Keyed + Clone + PartialEq>(old: &[T], new: &[T]) -> Option<Changes<T>> {
            Some(Changes::between(old, new)).filter(|changes| !changes.is_empty())
        }
        let change = RunChange {
            id: new.run.id.clone(),
            run: (self.run != new.run).then(|| new.run.clone()),
            steps: list(&self.steps, &new.steps),
            passes: list(&self.passes, &new.passes),
            decisions: list(&self.decisions, &new.decisions),
            written: list(&self.written, &new.written),
            story: list(&self.story, &new.story),
            timeline: list(&self.timeline, &new.timeline),
        };
        (self != new).then_some(change)
    }

    pub fn apply(&mut self, change: &RunChange) {
        fn list<T: Keyed + Clone + PartialEq>(list: &mut Vec<T>, changes: &Option<Changes<T>>) {
            if let Some(changes) = changes {
                changes.apply(list);
            }
        }
        if let Some(run) = &change.run {
            self.run = run.clone();
        }
        list(&mut self.steps, &change.steps);
        list(&mut self.passes, &change.passes);
        list(&mut self.decisions, &change.decisions);
        list(&mut self.written, &change.written);
        list(&mut self.story, &change.story);
        list(&mut self.timeline, &change.timeline);
    }
}

/// What of a run its files don't say.
#[derive(Debug, Clone, PartialEq)]
pub struct Known {
    pub id: String,
    pub name: String,
    pub status: RunStatus,
    /// Why it never began, from what the engine printed.
    pub error: Option<String>,
    /// For a run without a start of its own.
    pub started: Option<String>,
    /// For a run without an end of its own.
    pub ended: Option<String>,
    /// The engine's id of the run that has gone on with this one.
    pub went_on_in: Option<String>,
}

/// This computer's own clock.
pub struct LocalZone;

impl ClockZone for LocalZone {
    fn local(&self, utc: chrono::DateTime<chrono::Utc>) -> chrono::DateTime<chrono::FixedOffset> {
        utc.with_timezone(&chrono::Local).fixed_offset()
    }
}

/// One moment of a run, with what every part of its view needs.
pub struct Moment<'a> {
    pub(crate) reader: &'a RunReader,
    pub(crate) flat: BTreeMap<String, NodeMeta<'a>>,
    pub(crate) rows: Vec<Row>,
    /// The same with `inner` and `generated`, the containers of a reflector.
    pub(crate) all_rows: Vec<Row>,
    pub(crate) header: Header,
    names: HashMap<String, String>,
    known: &'a Known,
    zone: &'a dyn ClockZone,
}

static NOTHING: Value = Value::Null;

impl<'a> Moment<'a> {
    pub fn new(
        reader: &'a mut RunReader,
        known: &'a Known,
        zone: &'a dyn ClockZone,
        now: &str,
    ) -> Self {
        let document = reader.files.document.as_deref();
        let document = document.or(reader.files.document_copy.as_deref());
        let document = document.and_then(|path| path.file_name());
        let document = document.map(|name| name.to_string_lossy().into_owned());
        let engine = reader.model.run_start_engine();
        let engine = engine.or(reader.files.engine.as_deref()).unwrap_or("");
        // `cof 0.1.0` in the events is the name with the version.
        let engine = engine.split_whitespace().next().unwrap_or("").to_string();
        let process = match known.status {
            RunStatus::Paused => ProcessState::Paused,
            status if status.is_going() && !reader.has_ended() => ProcessState::Running,
            _ => ProcessState::Exited {
                interrupted: matches!(known.status, RunStatus::Stopped | RunStatus::Stopping),
                likely_failed: known.status == RunStatus::Failed,
                has_failure_reason: true,
                exited_at: known.ended.clone(),
            },
        };
        let rendered = render::build(
            &document.unwrap_or_default(),
            &engine,
            &reader.plan,
            &mut reader.model,
            reader.state.as_ref(),
            process,
            0.0,
            now,
            &[],
        );
        let reader = &*reader;
        let state = reader.state.as_ref();
        let mut header = rendered.header;
        if let Some(usual) = &reader.usual {
            let plan = &reader.plan;
            history::apply_history_to_header(&mut header, usual, state, &reader.model, plan, now);
        }
        let mut flat = reader.model.flatten_run_state(state.unwrap_or(&NOTHING));
        // osi takes the branch away from an `if` that was entered in the middle, until an event tells
        // it again. The engine asks nothing there, and tells nothing.
        let from = state.and_then(|state| state.pointer("/runtime/last_run/from/step"));
        let from = from.and_then(Value::as_str).unwrap_or_default();
        for path in from.match_indices('.').map(|(at, _)| &from[..at]) {
            let is_told = reader.decisions.iter().any(|told| told.path == path);
            if let Some(node) = flat.get_mut(path).filter(|_| !is_told) {
                let branch = node.meta.get("branch").and_then(Value::as_str);
                node.branch = branch.map(str::to_string);
            }
        }
        let all_rows = rendered.unfolded_rows;
        let (rows, names) = rows_to_show(&all_rows, &flat);
        let rows = in_the_documents_order(rows, |path| {
            let step = reader.document.step(path, state.unwrap_or(&NOTHING))?;
            reader.document.place_of(&step.document_path)
        });
        Moment {
            reader,
            flat,
            rows,
            all_rows,
            header,
            names,
            known,
            zone,
        }
    }

    pub(crate) fn is_paused(&self) -> bool {
        self.known.status == RunStatus::Paused
    }

    pub fn state(&self) -> &'a Value {
        self.reader.state.as_ref().unwrap_or(&NOTHING)
    }

    /// When the engine says that the run began, or else when it was started.
    fn start(&self) -> Option<chrono::DateTime<chrono::FixedOffset>> {
        let said = self.header.run_start_ts.as_ref();
        parse_instant(said.or(self.known.started.as_ref())?)
    }

    /// Milliseconds since the run started.
    pub fn after_start(&self, at: &str) -> Option<u32> {
        let start = self.start()?;
        let since = parse_instant(at)?.signed_duration_since(start);
        u32::try_from(since.num_milliseconds().max(0)).ok()
    }

    fn times(&self, path: &str) -> (Option<u32>, Option<u32>) {
        let node = self.flat.get(path);
        let model = &self.reader.model;
        let last = model.last_step_interval(path);
        let started = node.and_then(|node| node.created_at.as_deref());
        let started = model.event_started_at(path).or(started);
        let started = started.or(last.map(|last| last.start_ts.as_str()));
        let ended = node.and_then(|node| node.completed_at.as_deref());
        let ended = ended.or(last.map(|last| last.end_ts.as_str()));
        let started = started.and_then(|at| self.after_start(at));
        let ended = ended.and_then(|at| self.after_start(at));
        // What it says of its end can be from the time before at the same place.
        (
            started,
            ended.filter(|ended| started.is_none_or(|started| *ended >= started)),
        )
    }

    /// What the page calls the row at *path*: a pass by its name.
    pub fn name(&self, path: &str) -> String {
        let known = self.names.get(path).cloned();
        known.unwrap_or_else(|| match path.rsplit('.').next().unwrap_or(path) {
            "prime" => self.header.document.clone(),
            segment => match pass_index(segment) {
                Some(pass) => format!("pass {}", pass + 1),
                None => segment.to_string(),
            },
        })
    }

    /// Every name on the way to *path*: `triage`, `fix`, `pass 2`, `patch`.
    pub fn names_to(&self, path: &str) -> Vec<String> {
        let ends = path.match_indices('.').map(|(at, _)| at).skip(1);
        let paths = ends.map(|end| &path[..end]).chain([path]);
        let shown = paths.filter(|path| {
            let is_container = |name| path.ends_with(name) && !self.names.contains_key(*path);
            !is_container(".inner") && !is_container(".generated")
        });
        shown.map(|path| self.name(path)).collect()
    }

    /// `patch`, with the pass it is in, `pass 2 › patch`.
    fn short_name(&self, path: &str) -> String {
        match pass_around(path) {
            Some((around, pass)) if path != format!("{around}.iter_{pass}") => {
                let pass = self.name(&format!("{around}.iter_{pass}"));
                format!("{pass} › {}", self.name(path))
            }
            _ => self.name(path),
        }
    }

    fn pass_name(&self, path: &str) -> Option<String> {
        let (around, pass) = pass_around(path)?;
        let pass = format!("{around}.iter_{pass}");
        (pass != path).then(|| self.name(&pass))
    }

    /// The outline's step that wrote *path*.
    pub fn document_step(&self, path: &str) -> Option<String> {
        if let Some((reflector, name)) = written_in(path) {
            let reflector = self.reader.document.step(reflector, self.state())?;
            return Some(format!("{}/{name}", reflector.document_path));
        }
        let step = self.reader.document.step(path, self.state())?;
        Some(step.document_path.clone())
    }

    pub fn read_value(&self, found: Found<'_>) -> ReadValue {
        ReadValue {
            reference: found.reference.to_string(),
            row: found.step,
            short: one_line(found.value),
            size: size_of(found.value),
        }
    }

    pub fn view(&self) -> RunView {
        let steps = self.steps();
        let decisions = self.decisions();
        let written = self.written();
        RunView {
            run: self.head(),
            passes: self.passes(),
            story: self.story(&steps, &decisions, &written),
            timeline: self.timeline(&steps),
            decisions,
            written,
            steps,
        }
    }

    pub fn head(&self) -> RunHead {
        let Header {
            run_start_ts,
            run_end_ts,
            ..
        } = &self.header;
        let (status, questions) = self.status_with_questions(self.known.status);
        let is_going = status.is_going();
        let ended = run_end_ts.clone().or_else(|| self.known.ended.clone());
        let ended = ended.filter(|_| !is_going);
        let time = ended.as_deref().and_then(|ended| self.after_start(ended));
        let model = &self.reader.model;
        let error = model::run_error(self.state()).or(model.run_end_error().map(str::to_string));
        RunHead {
            id: self.known.id.clone(),
            name: self.known.name.clone(),
            label: self.header.label.clone(),
            document: self.header.document.clone(),
            document_reads: self.reader.document_reads,
            engine: self.header.engine.clone(),
            model: self.model_asked(),
            status,
            questions,
            paused: self.paused(),
            started: run_start_ts.clone().or_else(|| self.known.started.clone()),
            ended,
            time: time.map(time_text),
            error: error
                .map(|error| self.reader.with_short_paths(&error))
                .or_else(|| self.known.error.clone()),
            totals: self.totals(),
            from: self.came_from(),
            goes_on_with: self.goes_on_with().map(names::run_name),
            went_on_in: self.known.went_on_in.as_deref().map(names::run_name),
        }
    }

    /// The model that every step of this run asked, or how many there were. A step that only has
    /// others in it notes the run's model, too, and so do those that an earlier run has asked.
    fn model_asked(&self) -> Option<String> {
        let nodes = self.flat.iter().filter(|(path, _)| !self.is_reused(path));
        let asked = nodes.filter_map(|(_, node)| {
            let text = |name: &str| node.meta.get(name).and_then(Value::as_str);
            if let Some(live) = &node.prompt_live {
                return Some((&*live.adapter, live.model.as_deref().unwrap_or_default()));
            }
            let has = |name: &str| node.meta.get(name).is_some_and(|value| !value.is_null());
            let has_asked = has("model_reason") || has("tokens_sent");
            let model = text("model").unwrap_or_default();
            text("adapter").filter(|_| has_asked).zip(Some(model))
        });
        let asked: BTreeSet<(&str, &str)> = asked.collect();
        match asked.len() {
            0 => None,
            1 => {
                let (adapter, model) = asked.first()?;
                let name = if model.is_empty() { adapter } else { model };
                Some((*name).to_string())
            }
            many => Some(format!("{many} models")),
        }
    }

    /// The engine's id of the run that was put aside and that this one goes on with.
    pub fn goes_on_with(&self) -> Option<&'a str> {
        let continues = self.state().pointer("/runtime/last_run/continues");
        continues?.as_str()
    }

    fn came_from(&self) -> Option<CameFrom> {
        let last_run = self.state().pointer("/runtime/last_run")?;
        let from = last_run.get("from")?;
        let run_id = from["run_id"].as_str().unwrap_or_default();
        let step = from["step"].as_str()?;
        let edited = from["edited"].as_array().into_iter().flatten();
        let edited: Vec<&str> = edited.filter_map(Value::as_str).collect();
        let reused = self.flat.keys().filter(|path| self.is_reused(path));
        let reused = reused.filter(|path| !edited.contains(&path.as_str()));
        let mut reused = reused.map(|path| self.flat[path].meta);
        let is_least = reused.any(|meta| {
            let (sent, received) = model::node_tokens(meta);
            let cost = meta.get("cost_usd").and_then(Value::as_f64);
            sent + received > 0 && cost.unwrap_or(0.0) <= 0.0
        });
        let nodes = edited.iter().map(|path| path.split('.'));
        let nodes =
            nodes.filter_map(|mut path| path.try_fold(self.state(), |at, part| at.get(part)));
        let nodes: Vec<&Value> = nodes.collect();
        Some(CameFrom {
            name: names::display_name(None, Some(run_id)).unwrap_or_default(),
            run_id: run_id.to_string(),
            place: self.short_name(step),
            is_edited: !edited.is_empty(),
            reused: Reused::of(&earlier::without(&last_run["reused"], &nodes), is_least),
            step: step.to_string(),
        })
    }

    /// Whether it started from a step of an earlier run.
    fn goes_on(&self) -> bool {
        self.state().pointer("/runtime/last_run/from").is_some()
    }

    /// Some of its steps can have ended before it began.
    fn has_an_earlier_part(&self) -> bool {
        self.goes_on() || self.goes_on_with().is_some()
    }

    /// Whether the step at *path* ran before this run began, or every step in it, for a pass.
    fn is_reused(&self, path: &str) -> bool {
        if !self.has_an_earlier_part() {
            return false;
        }
        match self.flat.get(path) {
            Some(node) => self.is_from_before(node.completed_at.as_deref()),
            None => {
                let mut inside = model::subtree_entries(path, &self.flat).peekable();
                inside.peek().is_some() && inside.all(|(path, _)| self.is_reused(path))
            }
        }
    }

    fn is_from_before(&self, at: Option<&str>) -> bool {
        let at = at.and_then(parse_instant);
        at.zip(self.start()).is_some_and(|(at, start)| at < start)
    }

    /// How long what is reused at *path* took when it ran: on the clock of this run it took no time.
    fn took_before(&self, path: &str) -> Option<u32> {
        let nodes = || model::subtree_entries(path, &self.flat).map(|(_, node)| node);
        let at = |at: &Option<String>| parse_instant(at.as_deref()?);
        let started = nodes().filter_map(|node| at(&node.created_at)).min()?;
        let ended = nodes().filter_map(|node| at(&node.completed_at)).max()?;
        let took = ended.signed_duration_since(started).num_milliseconds();
        u32::try_from(took).ok()
    }

    /// osi's figures, without what an earlier run did: while a run goes they are of the whole state.
    pub fn spent(&self) -> Spent {
        let header = &self.header;
        let mut spent = Spent {
            sent: header.tokens_sent,
            received: header.tokens_received,
            cached: header.tokens_cached_in,
            estimate: header.tokens_sent_live_estimate + header.tokens_received_live_estimate,
            usd: header.cost.map(|cost| cost.usd),
            is_lower_bound: header.cost.is_some_and(|cost| cost.is_lower_bound),
        };
        if !self.goes_on() {
            return spent;
        }
        let totals = model::run_totals(self.state()).filter(|totals| !totals.is_null());
        if let Some(totals) = totals {
            // They are of this run alone, but osi adds up the cached ones itself.
            let cached = totals["tokens_cached_in"].as_u64();
            spent.cached = cached.filter(|it| *it > 0);
            return spent;
        }
        for path in self.flat.keys().filter(|path| self.is_reused(path)) {
            let meta = self.flat[path].meta;
            let (sent, received) = model::node_tokens(meta);
            let (cached, _) = model::node_cached_tokens(meta);
            spent.sent = spent.sent.saturating_sub(sent);
            spent.received = spent.received.saturating_sub(received);
            let left = |all: u64| all.saturating_sub(cached.unwrap_or(0));
            spent.cached = spent.cached.map(left).filter(|it| *it > 0);
            let usd = meta.get("cost_usd").and_then(Value::as_f64);
            // Two sums of the same prices can differ in their last digits.
            let left = |all: f64| all - usd.unwrap_or(0.0);
            spent.usd = spent.usd.map(left).filter(|usd| *usd > 1e-9);
        }
        spent
    }

    pub fn totals(&self) -> Totals {
        let header = &self.header;
        let spent = self.spent();
        let sent = spent.sent + header.tokens_sent_live_estimate;
        let received = spent.received + header.tokens_received_live_estimate;
        let known = header.effects_planned;
        let more = header.effects_planned_is_lower_bound && self.known.status.is_going();
        let effects = known.map_or_else(
            || header.effects_done.to_string(),
            |known| {
                let more = if more { "+" } else { "" };
                format!("{}/{known}{more}", header.effects_done)
            },
        );
        let eta = header.history_eta_ts.as_ref();
        let eta = eta.or(header.innermost_loop_eta_ts.as_ref());
        let eta = eta.filter(|_| self.known.status == RunStatus::Running);
        // Its share is one of everything in the state.
        let unpriced = header.cost.filter(|_| !self.goes_on());
        Totals {
            sent: format!("↑{}", format::format_tokens_arrow(sent)),
            received: format!("↓{}", format::format_tokens_arrow(received)),
            cached: format::format_cached_suffix(spent.cached),
            tokens: format::format_tokens(sent + received),
            is_estimate: spent.estimate > 0,
            cost: spent
                .usd
                .map(|usd| format::format_cost(usd, spent.is_lower_bound)),
            unpriced: unpriced.and_then(|cost| format::format_unpriced_share(cost.unpriced_share)),
            effects,
            effects_done: header.effects_done.try_into().unwrap_or(u32::MAX),
            effects_known: known.and_then(|known| known.try_into().ok()),
            usual: header.usual_dev_pct.map(format::format_usual_deviation),
            eta: eta.and_then(|eta| format::format_clock_time(eta, self.zone)),
        }
    }

    pub(crate) fn steps(&self) -> Vec<StepRow> {
        let rows = self.rows.iter().filter(|row| row.path != "prime");
        let mut steps: Vec<StepRow> = rows.map(|row| self.step(row)).collect();
        // A pass has no times of its own: it goes from its first step to its last.
        for at in (0..steps.len()).rev() {
            if steps[at].started.is_some() {
                continue;
            }
            let depth = steps[at].depth;
            let inside = steps[at + 1..].iter().take_while(|step| step.depth > depth);
            let started = inside.clone().filter_map(|step| step.started).min();
            let ended = inside.filter_map(|step| step.ended).max();
            let took = steps[at].is_reused.then(|| self.took_before(&steps[at].id));
            let step = &mut steps[at];
            step.started = started;
            step.ended = ended.filter(|_| has_ended(step.status));
            let took = took.unwrap_or(started.zip(step.ended).map(|(from, to)| to - from));
            step.time = took.map(time_text);
            step.line = line_of(step);
        }
        steps
    }

    pub fn step(&self, row: &Row) -> StepRow {
        let path = row.path.as_str();
        let node = self.flat.get(path);
        let status = self.status_of(row);
        let (started, ended) = match status {
            StepStatus::Waiting | StepStatus::NotTaken | StepStatus::Skipped => (None, None),
            _ => self.times(path),
        };
        let is_now = matches!(status, StepStatus::Running | StepStatus::Asks);
        let ended = ended.filter(|_| !is_now);
        let time = started.zip(ended).map(|(from, to)| time_text(to - from));
        let is_reused = self.is_reused(path);
        let is_edited = node.is_some_and(|node| node.meta["edited"] == Value::Bool(true));
        let time = match is_reused {
            true => self.took_before(path).map(time_text),
            false => time,
        };
        let tokens = self.tokens(path).filter(|tokens| *tokens > 0);
        let usual = match status {
            StepStatus::Waiting | StepStatus::Running => self.usual_time(path),
            _ => None,
        };
        let doing = node.filter(|_| status == StepStatus::Running);
        let failure = node.and_then(|node| node.error.clone());
        let failure = failure.or_else(|| {
            let failures = self.reader.failures.iter().rev();
            let mut at_path = failures.filter(|failure| failure.path == path);
            at_path.next().map(|failure| failure.text.clone())
        });
        let mut step = StepRow {
            id: path.to_string(),
            step: self.document_step(path),
            depth: (row.depth as u32).saturating_sub(1),
            name: self.name(path),
            kind: self.kind_name(row),
            pass: self.pass_name(path),
            status,
            started,
            ended,
            time,
            tokens: tokens.map(format::format_tokens),
            cost: self.cost(path),
            usual,
            line: doing.and_then(|node| doing_now(node).or_else(|| self.asking(row, node))),
            silent_since: doing
                .and_then(ModelWait::of)
                .filter(|wait| wait.is_streamed)
                .and_then(|wait| self.after_start(&wait.since.to_rfc3339())),
            error: failure.filter(|_| matches!(status, StepStatus::Failed | StepStatus::Handled)),
            is_reused,
            is_edited,
            question: self.asked_step(path),
        };
        if status == StepStatus::Asks {
            step.line = Some("waits for you".to_string());
        }
        if is_edited {
            step.line = Some("edited by you".to_string());
        }
        if step.line.is_none() {
            step.line = line_of(&step);
        }
        step
    }

    /// A question that a model answers takes its time: for an `if` before its branch, for a loop
    /// after each pass.
    fn asking(&self, row: &Row, node: &NodeMeta) -> Option<String> {
        let path = row.path.as_str();
        let (field, is_asked) = match row.kind {
            RowKind::If => ("if", node.branch.is_none()),
            RowKind::Loop => {
                let inside = format!("{path}.");
                let mut inside = self.rows.iter().filter(|row| row.path.starts_with(&inside));
                let ended = |row: &Row| has_ended(self.status_of(row));
                let has_passes = self.passes_in_state(path) > 0;
                ("while", has_passes && inside.all(ended))
            }
            _ => return None,
        };
        let step = self.reader.document.deciding(path, field)?;
        let by_model = step.condition.as_ref()?.mode != "cel";
        (is_asked && by_model).then(|| "deciding".to_string())
    }

    fn kind_name(&self, row: &Row) -> String {
        if is_reflector(row, &self.flat) {
            return "reflector".to_string();
        }
        let document = &self.reader.document;
        if document.is_shared(&row.path)
            && let Some(step) = document.step(&row.path, self.state())
        {
            return step.kind.clone();
        }
        if row.kind != RowKind::Unknown && !(row.kind == RowKind::Use && is_a_plan(&row.path)) {
            return row.kind.label().to_string();
        }
        match is_a_plan(&row.path) {
            true => "plan".to_string(),
            false => row.kind.label().to_string(),
        }
    }

    fn status_of(&self, row: &Row) -> StepStatus {
        let knows_starts = self.reader.model.has_events();
        match row.status.kind {
            StatusKind::Pending => StepStatus::Waiting,
            // A guess, where the engine says when a step starts.
            StatusKind::LikelyRunning | StatusKind::RunningOrQueued if knows_starts => {
                StepStatus::Waiting
            }
            StatusKind::Running
            | StatusKind::LikelyRunning
            | StatusKind::RunningOrQueued
            | StatusKind::Asks => match self.asks(&row.path) {
                true => StepStatus::Asks,
                false => StepStatus::Running,
            },
            StatusKind::Done => StepStatus::Done,
            StatusKind::Failed => StepStatus::Failed,
            StatusKind::FailedHandled => StepStatus::Handled,
            StatusKind::Skipped => match row.status.skip_reason {
                Some(SkipReason::UntakenBranch) => StepStatus::NotTaken,
                _ => StepStatus::Skipped,
            },
            StatusKind::Cancelled | StatusKind::Aborted => StepStatus::Cancelled,
        }
    }

    /// Sent and received, of a step and what is in it. What an earlier run did in a group that this
    /// one has gone on in isn't this one's.
    fn tokens(&self, path: &str) -> Option<u64> {
        let model = &self.reader.model;
        if !self.flat.contains_key(path)
            && let Some((sent, received)) = model.last_seen_tokens(path)
        {
            return Some(sent + received);
        }
        let (sent, received) = model::subtree_tokens(path, &self.flat);
        let all = sent + received + model.kept_tokens_under(path, &self.flat);
        let before = self.reused_in(path).map(|meta| {
            let (sent, received) = model::node_tokens(meta);
            sent + received
        });
        Some(all.saturating_sub(before.sum()))
    }

    /// The steps in the group at *path* that ran before this run began, unless all of it did.
    fn reused_in(&self, path: &str) -> impl Iterator<Item = &'a Value> {
        let is_part = self.goes_on() && !self.is_reused(path);
        let nodes = is_part.then(|| model::subtree_entries(path, &self.flat));
        let nodes = nodes.into_iter().flatten();
        nodes.filter_map(|(path, node)| self.is_reused(path).then_some(node.meta))
    }

    fn cost(&self, path: &str) -> Option<String> {
        let (usd, unpriced) = self.price(path);
        (usd > 0.0).then(|| format::format_cost(usd, unpriced))
    }

    /// In dollars, and whether a call in it has used tokens and said no price.
    fn price(&self, path: &str) -> (f64, bool) {
        let is_all = self.is_reused(path);
        let nodes = model::subtree_entries(path, &self.flat);
        let (mut usd, mut unpriced) = (0.0, false);
        for (_, node) in nodes.filter(|(path, _)| is_all || !self.is_reused(path)) {
            let (sent, received) = model::node_tokens(node.meta);
            match node.meta.get("cost_usd").and_then(Value::as_f64) {
                Some(cost) if cost > 0.0 => usd += cost,
                _ => unpriced |= sent + received > 0,
            }
        }
        (usd, unpriced)
    }

    /// What each step of the document did in the whole run, all its passes together.
    pub fn last_steps(&self, now: &str) -> Vec<LastStep> {
        #[derive(Default)]
        struct Sum {
            passes: u32,
            time: u32,
            tokens: u64,
            usd: f64,
            unpriced: bool,
        }
        let values = self.values(None, now).rows;
        let mut steps: Vec<(LastStep, Sum)> = Vec::new();
        for row in self.rows.iter().map(|row| self.step(row)) {
            let (Some(step), Some(started)) = (&row.step, row.started) else {
                continue;
            };
            let at = steps.iter().position(|(last, _)| last.step == *step);
            let at = at.unwrap_or_else(|| {
                let last = LastStep {
                    step: step.clone(),
                    row: String::new(),
                    name: row.name.clone(),
                    kind: row.kind.clone(),
                    lines: Vec::new(),
                    value: None,
                };
                steps.push((last, Sum::default()));
                steps.len() - 1
            });
            let (last, sum) = &mut steps[at];
            let (usd, unpriced) = self.price(&row.id);
            last.row = row.id.clone();
            sum.passes += 1;
            sum.time += match row.is_reused {
                true => self.took_before(&row.id).unwrap_or(0),
                false => row.ended.map_or(0, |ended| ended - started),
            };
            sum.tokens += self.tokens(&row.id).unwrap_or(0);
            sum.usd += usd;
            sum.unpriced |= unpriced;
            let value = values.iter().find(|value| {
                value.id.as_ref() == Some(&row.id) && !value.is_group && !value.short.is_empty()
            });
            // The last pass that has one.
            last.value = value.map(|value| value.short.clone()).or(last.value.take());
        }
        let steps = steps.into_iter().map(|(last, sum)| {
            let passes = (sum.passes > 1).then(|| format!("{} passes", sum.passes));
            let tokens = (sum.tokens > 0).then(|| format::format_tokens(sum.tokens));
            let cost = (sum.usd > 0.0).then(|| format::format_cost(sum.usd, sum.unpriced));
            let line = |parts: [Option<String>; 2]| parts.into_iter().flatten().collect::<Vec<_>>();
            let lines = [
                line([passes, Some(time_text(sum.time))]),
                line([tokens, cost]),
            ];
            let lines = lines.into_iter().filter(|line| !line.is_empty());
            LastStep {
                lines: lines.map(|line| line.join(" · ")).collect(),
                ..last
            }
        });
        steps.collect()
    }

    fn usual_time(&self, path: &str) -> Option<String> {
        let key = history::display_key(path, &self.reader.plan)?;
        let usual = self.header.history_step_usual.get(&key)?.busy_p50_s?;
        Some(format::format_about_usual_time(usual))
    }

    fn passes(&self) -> Vec<Passes> {
        let rows = self.rows.iter().filter_map(|row| {
            let path = row.path.as_str();
            let node = self.flat.get(path);
            let is_plan = is_reflector(row, &self.flat);
            if !is_plan && row.kind != RowKind::Loop {
                return None;
            }
            let limit = |name: &str| {
                let step = self.reader.document.step(path, self.state())?;
                let limit = step.limits.iter().find(|limit| limit.name == name)?;
                u32::try_from(limit.value).ok()
            };
            let of = node.and_then(|node| node.progress_total);
            let of = of.and_then(|of| of.try_into().ok());
            let now = match is_plan {
                true => {
                    let asked = self.reader.plans_asked.get(path).copied();
                    let told = iterations(node);
                    // Asking again for a refused plan isn't another pass.
                    let last = told.iter().rposition(|plan| plan["i"] == 0);
                    let again: usize = told[last.unwrap_or(0)..]
                        .iter()
                        .map(|plan| refused_before(plan).len())
                        .sum();
                    asked.map_or(told.len() as u32, |asked| {
                        asked.saturating_sub(again as u32).max(1)
                    })
                }
                false => {
                    let started = self.reader.model.loop_passes_started(path) as u32;
                    let kept = self.passes_in_state(path);
                    started.max(kept)
                }
            };
            Some(Passes {
                id: path.to_string(),
                step: self.document_step(path),
                now,
                of: of.or_else(|| limit("max_iterations")),
                word: if is_plan {
                    PassWord::Plan
                } else {
                    PassWord::Pass
                },
            })
        });
        rows.collect()
    }

    fn passes_in_state(&self, path: &str) -> u32 {
        let node = path
            .split('.')
            .try_fold(self.state(), |at, part| at.get(part));
        let keys = node.and_then(Value::as_object).map(|node| node.keys());
        let passes = keys.into_iter().flatten().filter_map(|key| pass_index(key));
        passes.max().map_or(0, |last| last + 1)
    }

    fn decisions(&self) -> Vec<Decision> {
        let mut decisions: Vec<Decision> = Vec::new();
        for event in &self.reader.decisions {
            let field = event.raw.get("kind").and_then(Value::as_str);
            let kind = match field {
                Some("if") => DecisionKind::If,
                Some("while") => DecisionKind::While,
                _ => continue,
            };
            let step = self
                .reader
                .document
                .deciding(&event.path, field.unwrap_or("if"));
            let id = format!("{}#{}", event.path, field.unwrap_or("if"));
            let answer = self.answer(event, kind);
            if let Some(known) = decisions.iter_mut().find(|known| known.id == id) {
                known.times.push(answer);
                continue;
            }
            let mode = event.raw.get("mode").and_then(Value::as_str);
            let asked = step.and_then(|step| step.condition.as_ref()?.text.as_ref());
            decisions.push(Decision {
                id,
                row: event.path.clone(),
                step: step.map(|step| step.document_path.clone()),
                name: self.decides(&event.path, kind),
                kind,
                mode: mode.unwrap_or("cel").to_string(),
                question: asked.map(|text| text.text.trim().to_string()),
                times: vec![answer],
            });
        }
        // An earlier run's events aren't there: what it decided is only in the state.
        let has_events = self.reader.model.has_events();
        let mut before = self.ifs_in_state();
        before.retain(|it| {
            let is_told = decisions.iter().any(|told| told.id == it.id);
            !has_events || !is_told && self.goes_on_in(&it.row)
        });
        decisions.splice(0..0, before);
        for row in &self.rows {
            let plans = self.plans_of(row);
            if plans.is_empty() {
                continue;
            }
            decisions.push(Decision {
                id: format!("{}#done", row.path),
                row: row.path.clone(),
                step: self.document_step(&row.path),
                name: self.name(&row.path),
                kind: DecisionKind::Done,
                mode: "model".to_string(),
                question: None,
                times: plans.iter().map(answer_of_a_plan).collect(),
            });
        }
        decisions
    }

    /// The name of the step that decided at *path*. One without a name stands at what is around it.
    fn decides(&self, path: &str, kind: DecisionKind) -> String {
        let (field, word) = match kind {
            DecisionKind::If => ("if", "if"),
            _ => ("while", "loop"),
        };
        let step = self.reader.document.step(path, self.state());
        let is_another = step.is_some_and(|step| {
            let condition = step.condition.as_ref();
            condition.is_none_or(|condition| condition.field != field)
        });
        match path == "prime" || is_a_pass(path) || is_another {
            true => word.to_string(),
            false => self.name(path),
        }
    }

    /// Whether this run began in the `if` at *path*, or after it.
    fn goes_on_in(&self, path: &str) -> bool {
        let from = self.state().pointer("/runtime/last_run/from/step");
        let from = from.and_then(Value::as_str).unwrap_or_default();
        from.starts_with(&format!("{path}.")) || self.is_reused(path)
    }

    /// The branch that each `if` says it took, where no event tells it.
    fn ifs_in_state(&self) -> Vec<Decision> {
        let ifs = self.flat.iter().filter_map(|(path, node)| {
            let branch = node.branch.clone()?;
            let raw = serde_json::json!({
                "kind": "if", "branch": branch, "mode": node.meta.get("mode"),
                "answer": node.meta.get("answer"), "probability": node.meta.get("probability"),
            });
            let event = DecisionEvent {
                path: path.clone(),
                at: String::new(),
                asked_at: None,
                raw,
            };
            let step = self.reader.document.deciding(path, "if");
            let asked = step.and_then(|step| step.condition.as_ref()?.text.as_ref());
            let mode = node.meta.get("mode").and_then(Value::as_str);
            Some(Decision {
                id: format!("{path}#if"),
                row: path.clone(),
                step: self.document_step(path),
                name: self.decides(path, DecisionKind::If),
                kind: DecisionKind::If,
                mode: mode.unwrap_or("cel").to_string(),
                question: asked.map(|text| text.text.trim().to_string()),
                times: vec![self.answer(&event, DecisionKind::If)],
            })
        });
        ifs.collect()
    }

    fn answer(&self, event: &DecisionEvent, kind: DecisionKind) -> Answer {
        let raw = &event.raw;
        let is_yes = match kind {
            DecisionKind::While => raw.get("continue") == Some(&Value::Bool(true)),
            _ => raw.get("branch").and_then(Value::as_str) == Some("then"),
        };
        let is_cel = matches!(raw.get("mode").and_then(Value::as_str), Some("cel") | None);
        let said = raw.get("answer").and_then(Value::as_str);
        let answer = match (said, is_cel, is_yes) {
            (Some(said), ..) => said.to_string(),
            (None, true, _) => is_yes.to_string(),
            (None, false, true) => "yes".to_string(),
            (None, false, false) => "no".to_string(),
        };
        let asked_after = raw.get("iteration").and_then(Value::as_u64);
        let asked_after = asked_after.filter(|_| kind == DecisionKind::While);
        let last = asked_after.and_then(|passes| passes.checked_sub(1));
        let pass = last.map(|nth| format!("{}.iter_{nth}", event.path));
        let own = is_a_pass(&event.path).then(|| event.path.clone());
        let pass = pass.or(own);
        let (followed, otherwise) = self.ways(event, kind, asked_after.unwrap_or(0));
        let (followed, otherwise) = match is_yes {
            true => (followed, otherwise),
            false => (otherwise, followed),
        };
        let probability = raw.get("probability").and_then(Value::as_f64);
        Answer {
            pass: match &pass {
                Some(pass) => Some(self.name(pass)),
                None => self.pass_name(&event.path),
            },
            at: self.after_start(&event.at),
            read: self.read_by(event, kind, pass.as_deref().unwrap_or(&event.path)),
            answer,
            is_yes,
            probability: probability.map(format::format_probability),
            followed,
            otherwise,
        }
    }

    /// The question right after the step at *path*, with what was answered the last time.
    pub fn question_after(&self, path: &str) -> Option<QuestionAfter> {
        let document = &self.reader.document;
        let (row, field, passes) = document.question_after(path, self.state())?;
        let step = document.deciding(&row, field);
        let kind = match field {
            "while" => DecisionKind::While,
            _ => DecisionKind::If,
        };
        let mut events = self.reader.decisions.iter().rev();
        let event = events.find(|event| {
            let raw = &event.raw;
            let asked_after = raw.get("iteration").and_then(Value::as_u64);
            event.path == row
                && raw.get("kind").and_then(Value::as_str) == Some(field)
                && passes.is_none_or(|passes| asked_after == Some(u64::from(passes)))
        });
        let answer = event.map(|event| self.answer(event, kind));
        let (yes, no) = match kind {
            DecisionKind::While => ("again".to_string(), "go on".to_string()),
            _ => {
                let names = |word| step.map(|step| document.names_in(step, word).join(", "));
                let names = |word| names(word).filter(|names| !names.is_empty());
                let or = |names: Option<String>| names.unwrap_or_else(|| "go on".to_string());
                (or(names("then")), or(names("else")))
            }
        };
        let asked = step.and_then(|step| step.condition.as_ref()?.text.as_ref());
        Some(QuestionAfter {
            text: asked.map(|text| text.text.trim().to_string()),
            name: self.decides(&row, kind),
            row,
            is_yes: answer.as_ref().map(|answer| answer.is_yes),
            leads: answer.as_ref().map(|answer| match answer.is_yes {
                true => yes.clone(),
                false => no.clone(),
            }),
            probability: answer.as_ref().and_then(|it| it.probability.clone()),
            answer: answer.map(|answer| answer.answer),
            yes,
            no,
        })
    }

    /// What follows a yes, and what a no.
    fn ways(&self, event: &DecisionEvent, kind: DecisionKind, passes: u64) -> (String, String) {
        if kind == DecisionKind::While {
            let ends = format!("ends after {}", format::format_pass_count(passes));
            return (format!("pass {}", passes + 1), ends);
        }
        let step = self.reader.document.deciding(&event.path, "if");
        let branch = |word: &str| {
            let steps = step.map(|step| self.reader.document.names_in(step, word));
            let names = steps.unwrap_or_default().join(", ");
            match names.is_empty() {
                true => "goes on".to_string(),
                false => format!("{word} · {names}"),
            }
        };
        match step {
            Some(_) => (branch("then"), branch("else")),
            None => ("then".to_string(), "else".to_string()),
        }
    }

    fn read_by(&self, event: &DecisionEvent, kind: DecisionKind, path: &str) -> Vec<ReadValue> {
        let field = match kind {
            DecisionKind::While => "while",
            _ => "if",
        };
        let document = &self.reader.document;
        let step = document.deciding(&event.path, field);
        let reads = step.map(|step| document.reads(step, Some(field), path, self.state()));
        let reads = reads.unwrap_or_default();
        // An expression's own values are as they were when it was asked.
        if let Some(values) = event.raw.get("values").and_then(Value::as_object) {
            let values = values.iter().map(|(reference, value)| {
                let reference = reference.trim_start_matches("state.");
                let known = reads.iter().find(|read| read.reference == reference);
                ReadValue {
                    reference: reference.to_string(),
                    row: known.and_then(|read| read.step.clone()),
                    short: one_line(value),
                    size: size_of(value),
                }
            });
            return values.collect();
        }
        let reads = reads.into_iter();
        reads.map(|read| self.read_value(read)).collect()
    }

    fn written(&self) -> Vec<WrittenPlan> {
        self.rows
            .iter()
            .flat_map(|row| self.plans_of(row))
            .collect()
    }

    fn plans_of(&self, row: &Row) -> Vec<WrittenPlan> {
        if !is_reflector(row, &self.flat) {
            return Vec::new();
        }
        let path = row.path.as_str();
        let node = self.flat.get(path);
        let told = iterations(node);
        let plan = |nth: usize, by: Option<String>| {
            let asked_by = by.as_ref().map(|by| format!("{path}.inner.{by}"));
            let model = asked_by.as_ref().and_then(|asked_by| {
                let node = self.flat.get(asked_by)?;
                Some(node.meta.get("model")?.as_str()?.to_string())
            });
            let at = asked_by.and_then(|asked_by| {
                let times = self.reader.model.step_intervals().iter();
                let mut times = times.filter(|step| step.path == asked_by);
                self.after_start(&times.nth(nth)?.end_ts)
            });
            WrittenPlan {
                id: format!("{path}#{nth}"),
                row: path.to_string(),
                step: self.document_step(path),
                name: self.name(path),
                pass: format!("plan {}", nth + 1),
                at,
                text: String::new(),
                steps: Vec::new(),
                is_done: false,
                refused: None,
                by,
                model,
            }
        };
        let text = |value: &Value, name: &str| {
            let text = value.get(name).and_then(Value::as_str);
            text.map(str::to_string)
        };
        let mut plans: Vec<WrittenPlan> = Vec::new();
        for told in told {
            let by = || text(told, "plan_from_step");
            for refused in refused_before(told) {
                let written = text(refused, "plan_text").unwrap_or_default();
                let steps = steps_of_a_plan(&written).into_iter();
                plans.push(WrittenPlan {
                    steps: steps
                        .map(|(name, kind)| PlannedStep { name, kind })
                        .collect(),
                    text: written,
                    refused: text(refused, "error"),
                    ..plan(plans.len(), by())
                });
            }
            if is_asked_again(told) {
                continue;
            }
            let effects = told.pointer("/parsed/effects").and_then(Value::as_array);
            let steps = effects.into_iter().flatten().map(|effect| PlannedStep {
                name: text(effect, "name"),
                kind: text(effect, "type").unwrap_or_default(),
            });
            plans.push(WrittenPlan {
                text: text(told, "plan_text").unwrap_or_default(),
                steps: steps.collect(),
                is_done: told.get("done") == Some(&Value::Bool(true)),
                refused: text(told, "error"),
                ..plan(plans.len(), by())
            });
        }
        plans.extend(self.plan_at_work(path, told, plans.len(), &plan));
        plans
    }

    /// The engine tells of a plan when its steps have run. Until then it is the reply of the step
    /// that was asked for it, once its steps are there.
    fn plan_at_work(
        &self,
        path: &str,
        told: &[Value],
        nth: usize,
        plan: &dyn Fn(usize, Option<String>) -> WrittenPlan,
    ) -> Option<WrittenPlan> {
        let last = told.last();
        let is_refused = last.is_some_and(|last| last["error"].is_string());
        let ran = last.and_then(|last| last["i"].as_u64());
        // The one after a refused plan runs in its place.
        let runs_in = ran.map_or(0, |ran| ran + u64::from(!is_refused));
        let inside = format!("{path}.");
        let runs = format!(".iter_{runs_in}");
        let is_there = |node: &String| {
            let container = node
                .strip_prefix(&inside)
                .and_then(|node| node.strip_suffix(&runs));
            container.is_some_and(|name| !name.contains('.') && name != "inner")
        };
        self.flat.keys().find(|node| is_there(node))?;
        let inner = format!("{path}.inner.");
        let asked = self.flat.iter().filter(|(node, _)| {
            let name = node.strip_prefix(&inner);
            name.is_some_and(|name| !name.contains('.'))
        });
        let asked = asked.filter(|(_, node)| node.is_ok());
        let (by, node) = asked.max_by_key(|(_, node)| node.completed_at.as_deref())?;
        let text = node.value.as_str()?;
        let is_told = last.and_then(|last| last["plan_text"].as_str()) == Some(text.trim());
        if is_told {
            return None;
        }
        let steps = steps_of_a_plan(text).into_iter();
        let steps = steps.map(|(name, kind)| PlannedStep { name, kind });
        Some(WrittenPlan {
            text: text.to_string(),
            steps: steps.collect(),
            ..plan(nth, by.strip_prefix(&inner).map(str::to_string))
        })
    }

    fn story(
        &self,
        steps: &[StepRow],
        decisions: &[Decision],
        written: &[WrittenPlan],
    ) -> Vec<StoryLine> {
        let mut lines: Vec<StoryLine> = Vec::new();
        let mut tell = |id: String, sign, at: Option<u32>, row: Option<&str>, text: String| {
            lines.push(StoryLine {
                id,
                sign,
                clock: String::new(),
                at: at.unwrap_or(0),
                text,
                row: row.map(str::to_string),
            });
        };
        let header = &self.header;
        if header.run_start_ts.is_some() {
            let text = format!("run started · {}", header.document);
            tell("start".into(), StorySign::Start, Some(0), None, text);
        }
        for decision in decisions {
            let name = match decision.name == self.name(&decision.row) {
                true => self.short_name(&decision.row),
                false if is_a_pass(&decision.row) => {
                    format!("{} › {}", self.name(&decision.row), decision.name)
                }
                false => decision.name.clone(),
            };
            for (nth, time) in decision.times.iter().enumerate() {
                let id = format!("{}#{nth}", decision.id);
                let (sign, way) = match (decision.kind, time.is_yes) {
                    // The plans tell it.
                    (DecisionKind::Done, _) => continue,
                    (DecisionKind::If, true) => (StorySign::Decision, "→ then"),
                    (DecisionKind::If, false) => (StorySign::Decision, "→ else"),
                    (DecisionKind::While, true) => (StorySign::Loop, "· again"),
                    (DecisionKind::While, false) => (StorySign::Loop, "· ends"),
                };
                let text = match decision.mode.as_str() {
                    "cel" => format!("{name} {way}"),
                    _ => format!("{name} {way} · “{}”", time.answer),
                };
                tell(id, sign, time.at, Some(&decision.row), text);
            }
        }
        for plan in written {
            let steps = match plan.steps.len() {
                1 => "1 new step".to_string(),
                many => format!("{many} new steps"),
            };
            let text = match (&plan.refused, plan.is_done) {
                (Some(why), _) => format!("{} · refused: {}", plan.pass, first_line(why)),
                (None, true) if plan.steps.is_empty() => "done".to_string(),
                (None, _) => format!("{steps}, checked"),
            };
            let sign = match plan.refused {
                Some(_) => StorySign::Handled,
                None => StorySign::Plan,
            };
            let text = format!("{} · {text}", self.short_name(&plan.row));
            tell(
                format!("{}#plan", plan.id),
                sign,
                plan.at,
                Some(&plan.row),
                text,
            );
        }
        for (nth, failure) in self.reader.failures.iter().enumerate() {
            // Its plan tells it.
            let is_refused = written.iter().any(|plan| {
                let is_in = failure.path.starts_with(&plan.row);
                is_in
                    && plan
                        .refused
                        .as_ref()
                        .is_some_and(|why| why.ends_with(&failure.text))
            });
            // And this one the run's end.
            if is_refused || failure.path == "prime" {
                continue;
            }
            let row = self.rows.iter().find(|row| row.path == failure.path);
            let is_handled = row.is_some_and(|row| self.status_of(row) == StepStatus::Handled);
            let sign = match is_handled {
                true => StorySign::Handled,
                false => StorySign::Failed,
            };
            let name = self.names_to(&failure.path).join(" › ");
            let text = format!("{name} · {}", first_line(&failure.text));
            let at = self.after_start(&failure.at);
            tell(
                format!("failure#{nth}"),
                sign,
                at,
                Some(&failure.path),
                text,
            );
        }
        for (nth, report) in self.reader.reports.iter().enumerate() {
            let sign = match report.is_warning {
                true => StorySign::Warning,
                false => StorySign::Report,
            };
            let at = self.after_start(&report.at);
            let row = Some(report.path.as_str());
            tell(format!("report#{nth}"), sign, at, row, report.text.clone());
        }
        for step in steps {
            let Some(question) = step.question.as_ref().filter(|it| it.id.is_some()) else {
                continue;
            };
            let name = self.names_to(&step.id).join(" › ");
            let title = self.title_of_question(&step.id).unwrap_or_default();
            let (id, row) = (&step.id, Some(step.id.as_str()));
            let sign = StorySign::Question;
            let text = format!("{name} asks: {title}");
            tell(format!("question#{id}"), sign, step.started, row, text);
            if let Some(answered) = &question.answered {
                let waited = question.waited.iter();
                let waited: String = waited.map(|time| format!(" after {time}")).collect();
                let text = format!("{name} · answered {answered}{waited}");
                tell(format!("answer#{id}"), sign, step.ended, row, text);
            }
        }
        let head = self.head();
        let end = head.ended.as_deref().and_then(|end| self.after_start(end));
        if !head.status.is_going() {
            let text = match head.status {
                RunStatus::Failed => "run failed".to_string(),
                RunStatus::Stopped => "run stopped".to_string(),
                RunStatus::Lost => "the engine is gone".to_string(),
                RunStatus::WentOn => {
                    let other = head.went_on_in.unwrap_or_default();
                    format!("went on in {other}")
                }
                _ => format!("run ended · {} effects", head.totals.effects),
            };
            tell("end".into(), StorySign::End, end, None, text);
        }
        // What has the same time stays in the order it was told in.
        lines.sort_by_key(|line| (line.id == "end", line.at));
        for line in &mut lines {
            line.clock = self.clock(line.at).unwrap_or_default();
        }
        lines
    }

    /// The clock at so many milliseconds after the start.
    pub fn clock(&self, after_start: u32) -> Option<String> {
        let start = self.start()?;
        let at = start + chrono::Duration::milliseconds(after_start.into());
        format::format_clock_time(&at.to_rfc3339(), self.zone)
    }

    fn timeline(&self, steps: &[StepRow]) -> Vec<Bar> {
        let calls = self.rows.iter().filter(|row| {
            let kind = self.kind_name(row);
            matches!(kind.as_str(), "prompt" | "tool")
        });
        let calls: HashSet<&str> = calls.map(|row| row.path.as_str()).collect();
        let is_call = |path: &str| calls.contains(path);
        let asks = |step: &&StepRow| step.question.as_ref().is_some_and(|it| it.id.is_some());
        let asked: HashSet<&str> = steps.iter().filter(asks).map(|it| it.id.as_str()).collect();
        let mut nth: HashMap<&str, usize> = HashMap::new();
        let bar = |path: &str, nth: usize, start: u32, end: Option<u32>, status| Bar {
            id: format!("{path}@{nth}"),
            row: path.to_string(),
            name: self.name(path),
            kind: match path.contains(".inner.") {
                _ if asked.contains(path) => BarKind::Question,
                true => BarKind::Plan,
                false => BarKind::Call,
            },
            start,
            end,
            status,
        };
        let goes_on = self.has_an_earlier_part();
        let mut bars = Vec::new();
        for call in self.reader.model.step_intervals() {
            let path = call.path.as_str();
            let times = self
                .after_start(&call.start_ts)
                .zip(self.after_start(&call.end_ts));
            let (Some((start, end)), true) = (times, is_call(path)) else {
                continue;
            };
            if goes_on && self.is_from_before(Some(&call.end_ts)) {
                continue;
            }
            let nth = nth.entry(path).or_default();
            let status = match call.ok {
                true => StepStatus::Done,
                false => StepStatus::Failed,
            };
            bars.push(bar(path, *nth, start, Some(end), status));
            *nth += 1;
        }
        for step in steps {
            let path = step.id.as_str();
            let nth = nth.get(path).copied().unwrap_or(0);
            let is_open = match step.status {
                StepStatus::Running | StepStatus::Asks => true,
                StepStatus::Cancelled => nth == 0,
                _ => false,
            };
            if let (Some(start), true, true) = (step.started, is_open, is_call(path)) {
                bars.push(bar(path, nth, start, step.ended, step.status));
            }
        }
        for (nth, decision) in self.reader.decisions.iter().enumerate() {
            let asked = decision
                .asked_at
                .as_deref()
                .and_then(|at| self.after_start(at));
            let Some((start, end)) = asked.zip(self.after_start(&decision.at)) else {
                continue;
            };
            bars.push(Bar {
                kind: BarKind::Decision,
                ..bar(&decision.path, nth, start, Some(end), StepStatus::Done)
            });
        }
        let mut bars: Vec<Bar> = bars.into_iter().map(with_kind_in_id).collect();
        bars.sort_by_key(|bar| bar.start);
        bars
    }
}

fn with_kind_in_id(bar: Bar) -> Bar {
    match bar.kind {
        BarKind::Decision => Bar {
            id: format!("{}?", bar.id),
            ..bar
        },
        _ => bar,
    }
}

fn answer_of_a_plan(plan: &WrittenPlan) -> Answer {
    let ends = "ends".to_string();
    let goes_on = match (plan.refused.is_some(), plan.steps.len()) {
        (true, _) => "asks again".to_string(),
        (false, 0) => "another plan".to_string(),
        (false, 1) => "1 new step".to_string(),
        (false, many) => format!("{many} new steps"),
    };
    let (followed, otherwise) = match plan.is_done {
        true => (ends, "another plan".to_string()),
        false => (goes_on, ends),
    };
    Answer {
        pass: Some(plan.pass.clone()),
        at: plan.at,
        read: Vec::new(),
        answer: if plan.is_done { "done" } else { "not done" }.to_string(),
        is_yes: plan.is_done,
        probability: None,
        followed,
        otherwise,
    }
}

/// A reflector's `inner` and `generated` say how the engine keeps it, not what the document does:
/// their steps stand under the reflector itself. A pass has its own name, and a plan its number.
fn rows_to_show(
    rows: &[Row],
    flat: &BTreeMap<String, NodeMeta>,
) -> (Vec<Row>, HashMap<String, String>) {
    let mut shown = Vec::new();
    let mut names = HashMap::new();
    let reflectors = rows.iter().filter(|row| is_reflector(row, flat));
    let mut reflectors: Vec<&str> = reflectors.map(|row| row.path.as_str()).collect();
    reflectors.sort_unstable();
    let is_container = |path: &str| {
        let Some((around, name)) = path.rsplit_once('.') else {
            return false;
        };
        reflectors.binary_search(&around).is_ok() && matches!(name, "inner" | "generated")
    };
    for row in rows {
        let path = row.path.as_str();
        if is_container(path) {
            continue;
        }
        let ends = path.match_indices('.').map(|(end, _)| end);
        let above = ends.filter(|end| is_container(&path[..*end])).count();
        let (around, segment) = path.rsplit_once('.').unwrap_or(("", path));
        let name = match pass_index(segment) {
            Some(pass) if is_container(around) => format!("plan {}", pass + 1),
            Some(pass) => {
                let labels = flat
                    .get(around)
                    .and_then(|node| node.meta.get("pass_labels"));
                let label = labels.and_then(|labels| labels.get(pass as usize)?.as_str());
                label.map_or_else(|| format!("pass {}", pass + 1), str::to_string)
            }
            None => row.label.clone(),
        };
        names.insert(path.to_string(), name);
        shown.push(Row {
            depth: row.depth - above,
            ..row.clone()
        });
    }
    (shown, names)
}

/// osi has what ran before what didn't. Steps beside each other that the document knows come in its
/// order, and the others after them as they were.
fn in_the_documents_order(rows: Vec<Row>, place: impl Fn(&str) -> Option<usize>) -> Vec<Row> {
    let Some(depth) = rows.iter().map(|row| row.depth).min() else {
        return rows;
    };
    let mut steps: Vec<Vec<Row>> = Vec::new();
    for row in rows {
        match steps.last_mut() {
            Some(step) if row.depth > depth => step.push(row),
            _ => steps.push(vec![row]),
        }
    }
    steps.sort_by_key(|step| place(&step[0].path).unwrap_or(usize::MAX));
    let steps = steps.into_iter().flat_map(|mut step| {
        let inside = step.split_off(1);
        step.extend(in_the_documents_order(inside, &place as &dyn Fn(&str) -> _));
        step
    });
    steps.collect()
}

fn is_reflector(row: &Row, flat: &BTreeMap<String, NodeMeta>) -> bool {
    let has_plans = |node: &NodeMeta| node.meta.get("iterations").is_some_and(Value::is_array);
    row.kind == RowKind::Reflector || flat.get(&row.path).is_some_and(has_plans)
}

/// `prime.fix.iter_0`
fn is_a_pass(path: &str) -> bool {
    pass_index(path.rsplit('.').next().unwrap_or(path)).is_some()
}

/// `prime.follow_up.generated.iter_0`: the steps of one plan.
fn is_a_plan(path: &str) -> bool {
    let (around, segment) = path.rsplit_once('.').unwrap_or(("", path));
    around.ends_with(".generated") && pass_index(segment).is_some()
}

/// The reflector and the name of a step that a model wrote into it.
fn written_in(path: &str) -> Option<(&str, &str)> {
    let (plan, name) = path.rsplit_once('.')?;
    let (container, _) = plan.rsplit_once('.').filter(|_| is_a_plan(plan))?;
    Some((container.strip_suffix(".generated")?, name))
}

fn iterations<'a>(node: Option<&NodeMeta<'a>>) -> &'a [Value] {
    let told = node.and_then(|node| node.meta.get("iterations")?.as_array());
    told.map_or(&[], Vec::as_slice)
}

/// The plans that were refused before the one that a record is about, the oldest first.
fn refused_before(plan: &Value) -> &[Value] {
    let refused = plan.get("repairs").and_then(Value::as_array);
    refused.map_or(&[], Vec::as_slice)
}

/// The step that wrote a refused plan is writing the next one.
fn is_asked_again(plan: &Value) -> bool {
    let is_empty = plan["plan_text"].as_str().unwrap_or_default().is_empty();
    let is_over = plan["error"].is_string() || plan["stop"] == true;
    !refused_before(plan).is_empty() && is_empty && !is_over
}

fn has_ended(status: StepStatus) -> bool {
    !matches!(
        status,
        StepStatus::Waiting | StepStatus::Running | StepStatus::Asks
    )
}

fn line_of(step: &StepRow) -> Option<String> {
    let parts = [step.time.clone(), step.tokens.clone()];
    let parts: Vec<String> = parts.into_iter().flatten().collect();
    (has_ended(step.status) && !parts.is_empty()).then(|| parts.join(" · "))
}

/// What a step that runs is doing, if it says so.
fn doing_now(node: &NodeMeta) -> Option<String> {
    if let Some(prompt) = &node.prompt_live {
        return prompt.phase.clone();
    }
    let agent = node.live.as_ref()?;
    let tool = agent.current_tool.as_ref().map(|tool| tool.name.clone());
    tool.or_else(|| agent.phase.clone())
}

/// `5.3s`, `1m22s`. For a clock that runs the page has the same rule.
pub fn time_text(milliseconds: u32) -> String {
    format::format_duration(f64::from(milliseconds) / 1000.0)
}

pub(crate) fn first_line(text: &str) -> &str {
    let mut lines = text.lines().map(str::trim);
    lines.find(|line| !line.is_empty()).unwrap_or_default()
}

pub(crate) fn one_line(value: &Value) -> String {
    let line = json_value_summary(value, SHORT);
    line.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub(crate) fn size_of(value: &Value) -> String {
    format::format_bytes(oscilloscope_core::data_store::value_size(value))
}
