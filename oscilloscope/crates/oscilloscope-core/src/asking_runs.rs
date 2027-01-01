//! The runs that wait for an answer on this computer, whoever started them, as the folder that all
//! runs share has them. Every text here can come from anywhere, a model included.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use electricity_ask::folder::{self, WaitingQuestion, WaitingRun};
use electricity_ask::one_line;
use electricity_value::{Dict, Value};

use crate::cannot_go_on::CannotGoOn;
use crate::discovery::DiscoveredRun;
use crate::engine::is_installed;
use crate::model::RunStatus;
use crate::names;
use crate::questions::epoch_ms;
use crate::registry::{self, RealLiveness};
use crate::render::Header;
use crate::user_env::run_place_here;

/// A run with a question open, or one that is paused.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AskingRun {
    pub run_id: String,
    /// Clean, as `--label` gave it.
    pub label: Option<String>,
    pub document: Option<PathBuf>,
    pub config: Option<PathBuf>,
    /// The run that it goes on with.
    pub continues: Option<String>,
    /// Where the run works: a path in an answer starts there.
    pub works_in: PathBuf,
    pub engine: Option<String>,
    pub pid: Option<i64>,
    pub started_at: Option<String>,
    /// What it writes, if it was told to.
    pub live_state: Option<PathBuf>,
    pub events: Option<PathBuf>,
    /// The oldest first. Empty only for a paused run that has all its answers.
    pub questions: Vec<OpenQuestion>,
    /// It isn't there any more, and goes on with an answer.
    pub is_paused: bool,
    /// Why a paused one can't.
    pub cannot_go_on: Option<CannotGoOn>,
    /// The documents that a paused one begins again, because they have changed since.
    pub begins_again: Vec<PathBuf>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct OpenQuestion {
    /// `<run id>/1`
    pub id: String,
    /// The path of the step that asks.
    pub step: String,
    /// The file name of the document that asks.
    pub document: String,
    /// The title of the form, which is its question if it has only one.
    pub title: String,
    /// The first field's.
    pub question: String,
    /// The labels of the first field's.
    pub options: Vec<String>,
    /// How many the form has.
    pub fields: usize,
    pub asked_at: Option<String>,
    /// A model wrote it.
    pub by_model: bool,
    /// Only a newer version of Circuitry can show and answer it.
    pub is_of_a_newer_version: bool,
}

pub fn text(dict: &Dict, key: &str) -> Option<String> {
    let text = dict.get(&Value::from(key))?.as_str()?;
    Some(text.to_string())
}

fn line(dict: &Dict, key: &str) -> Option<String> {
    text(dict, key).map(|text| one_line(&text))
}

impl AskingRun {
    pub fn of(run: &WaitingRun) -> Self {
        let data = &run.data;
        let named = run.folder.file_name().unwrap_or_default();
        let named = || named.to_string_lossy().into_owned();
        let works_in = text(data, "cwd").map(PathBuf::from).unwrap_or_default();
        let arguments = data.get(&Value::from("arguments"));
        let arguments = arguments.and_then(Value::as_dict);
        let written = |name: &str| Some(works_in.join(text(arguments?, name)?));
        let pid = data.get(&Value::from("pid")).and_then(Value::as_int);
        // That of a run that is there looks at its answer just now.
        let questions = run.questions.iter();
        let questions = questions.filter(|it| !(run.is_paused && it.is_answered()));
        AskingRun {
            run_id: text(data, "run_id").unwrap_or_else(named),
            label: text(data, "label").and_then(|label| names::clean_label(&label)),
            document: text(data, "document").map(|document| works_in.join(document)),
            config: written("config"),
            continues: text(data, "continues"),
            engine: line(data, "engine"),
            // Another process can have that of a run that isn't there.
            pid: pid
                .and_then(|pid| pid.to_string().parse().ok())
                .filter(|_| !run.is_paused),
            started_at: text(data, "started_at"),
            live_state: written("live_state"),
            events: written("events"),
            questions: questions
                .map(|question| OpenQuestion::of(run, question))
                .collect(),
            is_paused: run.is_paused,
            cannot_go_on: None,
            begins_again: Vec::new(),
            works_in,
        }
    }

    /// Whether it is the run that these say. Its process and its file tell only while the run id
    /// isn't known: an earlier run can have written to the same file.
    pub fn is(&self, run_id: Option<&str>, pid: Option<u32>, live_state: Option<&Path>) -> bool {
        let is_its_process = pid.is_some() && pid.map(i64::from) == self.pid;
        let is_its_file = live_state.is_some() && live_state == self.live_state.as_deref();
        run_id.map_or(is_its_process || is_its_file, |id| id == self.run_id)
    }

    /// As the runs are that are found in another way.
    pub fn as_found(&self) -> DiscoveredRun {
        let file = self.live_state.as_ref().or(self.events.as_ref());
        DiscoveredRun {
            run_id: Some(self.run_id.clone()),
            orchestration: self
                .document
                .as_ref()
                .map(|path| path.to_string_lossy().into_owned()),
            engine: self.engine.clone(),
            pid: self.pid.and_then(|pid| pid.try_into().ok()),
            run_dir: file.and_then(|file| file.parent()).map(Path::to_path_buf),
            events: self.events.clone(),
            live_state: self.live_state.clone(),
            started_at: self.started_at.clone(),
            label: self.label.clone(),
            ..Default::default()
        }
    }

    /// Whether *found* is this run.
    pub fn is_found(&self, found: &DiscoveredRun) -> bool {
        let (run_id, live_state) = (found.run_id.as_deref(), found.live_state.as_deref());
        self.is(run_id, found.pid, live_state)
    }

    /// What the run is called everywhere.
    pub fn name(&self) -> String {
        names::display_name(self.label.as_deref(), Some(&self.run_id)).unwrap_or_default()
    }
}

/// Whether *found* has *run*. One that is known only by its process gets what the folder says:
/// a process tells no run id, and off Linux not where a relative path of its arguments starts.
pub fn complete_found(found: &mut Vec<DiscoveredRun>, run: &AskingRun) -> bool {
    let Some(first) = found.iter().position(|found| run.is_found(found)) else {
        return false;
    };
    if found[first].run_id.is_none() {
        let config = found[first].config.take();
        let config = config.map(|config| run.works_in.join(config));
        found[first] = DiscoveredRun {
            config: config.map(|config| config.to_string_lossy().into_owned()),
            ..run.as_found()
        };
    }
    // The current directory can have shown the same run by its absolute path.
    let mut at = 0..;
    found.retain(|found| at.next() == Some(first) || !run.is_found(found));
    true
}

/// Adds those of *asking* that *found* doesn't have.
pub fn add_asking<'a>(
    found: &mut Vec<DiscoveredRun>,
    asking: impl IntoIterator<Item = &'a AskingRun>,
) {
    for run in asking {
        if !complete_found(found, run) {
            found.push(run.as_found());
        }
    }
}

/// Whether the user's run *run_id* isn't there, and can go on.
pub fn is_paused_now(run_id: &str) -> bool {
    let runs = folder::questions_dir().and_then(|place| folder::look_at_all_runs_in(&place));
    let mut runs = runs.unwrap_or_default().into_iter();
    runs.any(|run| run.is_paused && AskingRun::of(&run).run_id == run_id)
}

/// The id of the run that was put aside and that the one with this *state* goes on with.
pub fn goes_on_with(state: &serde_json::Value) -> Option<&str> {
    let continues = state.pointer("/runtime/last_run/continues");
    continues?.as_str()
}

/// The id of the run that goes on with *run_id*, or has: as long as it goes it says so in the folder
/// *questions*, and in its state for good, which the *registry* knows the place of.
pub fn who_went_on_with(
    questions: Option<&Path>,
    registry: Option<&Path>,
    run_id: &str,
) -> Option<String> {
    let there = questions.and_then(|questions| folder::went_on_in(questions, run_id));
    if let Some(there) = there {
        return text(&there, "run_id");
    }
    let registry = registry?;
    let mut runs = registry::read_entries(registry, &RealLiveness);
    runs.extend(registry::read_finished_entries(registry));
    let run = runs.into_iter().find(|run| {
        let state = std::fs::read(&run.live_state).ok();
        let state = state.and_then(|state| serde_json::from_slice(&state).ok());
        state.is_some_and(|state| goes_on_with(&state) == Some(run_id))
    })?;
    Some(run.run_id)
}

/// What has come of an engine that was started to go on with a paused run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TakesOver {
    /// It has taken it over, as the run with this id.
    Yes(String),
    /// It has ended before that: somebody else was faster, for example.
    No,
    /// It is still at it.
    NotYet,
}

/// Waits until the engine that writes to *live_state* has taken the paused run *run_id* over. That it
/// writes says nothing yet: it does so before, and ends if somebody else was faster.
pub fn takes_over(
    questions: Option<&Path>,
    run_id: &str,
    live_state: &Path,
    within: Duration,
    mut has_ended: impl FnMut() -> bool,
) -> TakesOver {
    const LOOKS: Duration = Duration::from_millis(50);
    let deadline = Instant::now() + within;
    loop {
        // First, so that all that it has done is there.
        let is_over = has_ended();
        let there = questions.and_then(|questions| folder::went_on_in(questions, run_id));
        let its_file = there.as_ref().and_then(live_state_of);
        if its_file.as_deref() == Some(live_state) {
            let its_id = there.and_then(|there| text(&there, "run_id"));
            return TakesOver::Yes(its_id.unwrap_or_default());
        }
        if is_over {
            // The folder of a run goes with its end.
            return match run_that_goes_on_with(live_state, run_id) {
                Some(its_id) => TakesOver::Yes(its_id),
                None => TakesOver::No,
            };
        }
        if Instant::now() >= deadline {
            return TakesOver::NotYet;
        }
        std::thread::sleep(LOOKS);
    }
}

/// The file that the run with this `run.json` writes its state to.
pub fn live_state_of(about: &Dict) -> Option<PathBuf> {
    let arguments = about.get(&Value::from("arguments"))?.as_dict()?;
    let works_in = text(about, "cwd").unwrap_or_default();
    Some(Path::new(&works_in).join(text(arguments, "live_state")?))
}

/// The id of the run in the file *live_state*, if it has gone on with *run_id*.
fn run_that_goes_on_with(live_state: &Path, run_id: &str) -> Option<String> {
    let state: serde_json::Value = serde_json::from_slice(&std::fs::read(live_state).ok()?).ok()?;
    let its_id = state.pointer("/runtime/last_run/run_id")?.as_str()?;
    (goes_on_with(&state) == Some(run_id)).then(|| its_id.to_string())
}

/// The engine that goes on with a run that *engine* had: that one, or `cof` without electricity.
///
/// # Errors
///
/// If neither *is_there*.
pub fn engine_that_goes_on(
    engine: Option<&str>,
    is_there: impl Fn(&str) -> bool,
) -> Result<&'static str, String> {
    let had = match engine {
        Some("electricity") => "electricity",
        _ => "cof",
    };
    let mut names = [had, "cof"].into_iter();
    let found = names.find(|name| is_there(name));
    found.ok_or_else(|| format!("{had} isn't installed"))
}

/// How often the folder of questions is read again while nothing new is known.
const LOOK_AGAIN: Duration = Duration::from_secs(2);
/// How long it counts what was found out about the document of a paused run.
const LOAD_AGAIN: Duration = Duration::from_secs(10);

pub use electricity::paused_run::begins_again;

/// Why a paused run can't go on, as far as that shows without starting it. Its environment is the one
/// of the place that this thread is in (`electricity_platform::run_place`).
pub fn why_not_of(run: &WaitingRun) -> Option<CannotGoOn> {
    electricity::paused_run::why_not(run).map(CannotGoOn::Run)
}

/// The same for a terminal, which only finds an engine on its `PATH`.
pub fn why_not_here(run: &WaitingRun) -> Option<CannotGoOn> {
    let engine = text(&run.data, "engine");
    let engine = || engine_that_goes_on(engine.as_deref(), is_installed);
    let _place = run_place_here().enter();
    why_not_of(run).or_else(|| engine().err().map(CannotGoOn::Engine))
}

/// `part.yml has changed and begins again`, for the documents that a paused run begins again.
pub fn begins_again_text(files: &[PathBuf]) -> Option<String> {
    let name = files.first()?.file_name()?.to_string_lossy();
    let name = one_line(&name);
    Some(match files.len() - 1 {
        0 => format!("{name} has changed and begins again"),
        more => format!("{name} and {more} more have changed and begin again"),
    })
}

/// The folder of questions, for whoever only shows them: nothing in it is written or
/// removed.
#[derive(Debug, Clone, Default)]
pub struct QuestionsFolder {
    /// `None` if there is none for this user.
    place: Option<PathBuf>,
    looked: Option<Instant>,
    /// The runs that waited when it was last read, the oldest first.
    pub runs: Vec<AskingRun>,
    /// Why it can't be read.
    pub trouble: Option<String>,
    /// What [`Self::complete`] knew then.
    asked: Vec<String>,
    /// osi's registry of runs: it knows who has gone on with a paused one.
    pub registry: Option<PathBuf>,
    /// Why each paused run can't go on, what it begins again, and when that was looked up: its
    /// documents are loaded for it.
    why_not: BTreeMap<String, (Instant, Option<CannotGoOn>, Vec<PathBuf>)>,
    /// Who has gone on with the run that is shown, and when that was looked up: the states of
    /// all runs are read for it.
    went_on: Option<(String, Instant, Option<String>)>,
}

impl QuestionsFolder {
    pub fn of_the_user() -> Self {
        match folder::questions_dir() {
            Ok(place) => Self::at(place),
            Err(err) => QuestionsFolder {
                trouble: Some(one_line(&err.to_string())),
                ..Default::default()
            },
        }
    }

    pub fn at(place: PathBuf) -> Self {
        QuestionsFolder {
            place: Some(place),
            ..Default::default()
        }
    }

    pub fn look(&mut self) {
        self.looked = Some(Instant::now());
        let Some(place) = &self.place else { return };
        let mut why_not = std::mem::take(&mut self.why_not);
        let mut asking = |run: &WaitingRun| {
            let mut asking = AskingRun::of(run);
            if run.is_paused {
                let known = why_not.remove(&asking.run_id);
                let known = known.filter(|(at, ..)| at.elapsed() < LOAD_AGAIN);
                let known = known.unwrap_or_else(|| {
                    let _place = run_place_here().enter();
                    (Instant::now(), why_not_here(run), begins_again(run))
                });
                asking.cannot_go_on.clone_from(&known.1);
                asking.begins_again.clone_from(&known.2);
                self.why_not.insert(asking.run_id.clone(), known);
            }
            asking
        };
        (self.runs, self.trouble) = match folder::look_at_all_runs_in(place) {
            Ok(runs) => (runs.iter().map(&mut asking).collect(), None),
            Err(err) => (Vec::new(), Some(one_line(&err.to_string()))),
        };
    }

    pub fn of_run(&self, run_id: &str) -> Option<&AskingRun> {
        self.runs.iter().find(|run| run.run_id == run_id)
    }

    /// What the step *path* of a run asks, the latest if there are several.
    pub fn of_step(&self, run_id: Option<&str>, path: &str) -> Option<&OpenQuestion> {
        let asked = &self.of_run(run_id?)?.questions;
        asked.iter().rfind(|asked| asked.step == path)
    }

    /// Removes a paused run with its questions.
    ///
    /// # Errors
    ///
    /// Why it stays.
    pub fn forget(&mut self, run_id: &str) -> Result<(), String> {
        let place = self
            .place
            .as_deref()
            .ok_or("you have no folder for questions")?;
        let runs = folder::look_at_all_runs_in(place).map_err(|err| err.to_string())?;
        let mut paused = runs.iter().filter(|run| run.is_paused);
        let run = paused.find(|run| AskingRun::of(run).run_id == run_id);
        let run = run.ok_or_else(|| folder::goes_on_already().to_string())?;
        folder::forget(run).map_err(|err| err.to_string())?;
        self.look();
        Ok(())
    }

    /// The id of the run that goes on with *run_id*, or has.
    pub fn who_went_on_with(&self, run_id: &str) -> Option<String> {
        who_went_on_with(self.place.as_deref(), self.registry.as_deref(), run_id)
    }

    /// Whether the run is paused, for one whose process has gone. If it was the last time, that
    /// counts for a while.
    pub fn is_paused(&mut self, run_id: Option<&str>) -> bool {
        let Some(run_id) = run_id else { return false };
        let is_new = self.looked.is_some_and(|at| at.elapsed() < LOOK_AGAIN);
        let is_paused = |it: &Self| it.of_run(run_id).is_some_and(|run| run.is_paused);
        if !(is_new && is_paused(self)) {
            self.look();
        }
        is_paused(self)
    }

    /// Adds what the folder says of the open questions of a run to *header*: it isn't
    /// read for a run without one, and again only after a while or for a new one.
    pub fn complete(&mut self, header: &mut Header) {
        let is_aborted = header.status == RunStatus::Aborted;
        if let Some(run_id) = header.run_id.as_ref().filter(|_| is_aborted) {
            let known = self.went_on.take().filter(|(known, at, other)| {
                known == run_id && (other.is_some() || at.elapsed() < LOOK_AGAIN)
            });
            let known = known.unwrap_or_else(|| {
                let other = self.who_went_on_with(run_id);
                (run_id.clone(), Instant::now(), other)
            });
            header.went_on_in = known.2.as_deref().map(names::run_name);
            self.went_on = Some(known);
        }
        if !header.is_for_a_person() {
            return;
        }
        let asked = header.waits.open.iter().map(|open| open.path.clone());
        let asked: Vec<String> = asked.collect();
        let is_old = self.looked.is_none_or(|at| at.elapsed() >= LOOK_AGAIN);
        if is_old || asked != self.asked {
            self.look();
            self.asked = asked;
        }
        let run_id = header.run_id.as_deref();
        if let Some(run) = run_id.and_then(|run_id| self.of_run(run_id)) {
            header.waits.read_from(run);
        }
    }
}

/// Which questions have called already: the bell of the terminal rings once for each that
/// appears while somebody looks, and not for those that were there.
#[derive(Debug)]
pub struct Called {
    since: u64,
    known: BTreeSet<(String, String)>,
}

impl Called {
    /// *since* is when somebody began to look.
    pub fn new(since: &str) -> Self {
        Called {
            since: epoch_ms(since).unwrap_or(0),
            known: BTreeSet::new(),
        }
    }

    /// Whether there is a new one among those that are open now: each with its run's id,
    /// its step, and when it was asked.
    pub fn has_new<'a>(
        &mut self,
        open: impl IntoIterator<Item = (&'a str, &'a str, Option<&'a str>)>,
    ) -> bool {
        let known = std::mem::take(&mut self.known);
        let mut has_new = false;
        for (run_id, step, asked_at) in open {
            let question = (run_id.to_string(), step.to_string());
            let is_late = asked_at.and_then(epoch_ms) >= Some(self.since);
            has_new |= is_late && !known.contains(&question);
            self.known.insert(question);
        }
        has_new
    }

    /// Those of *run* have called somewhere else.
    pub fn know(&mut self, run: Option<&AskingRun>) {
        if let Some(run) = run {
            let asked = run.questions.iter();
            let asked = asked.map(|asked| (run.run_id.clone(), asked.step.clone()));
            self.known.extend(asked);
        }
    }

    pub fn has_new_of(&mut self, header: &Header) -> bool {
        let run_id = header.run_id.as_deref().unwrap_or_default();
        let open = header.waits.open.iter();
        self.has_new(open.map(|open| (run_id, open.path.as_str(), Some(open.asked_at.as_str()))))
    }

    pub fn has_new_in(&mut self, runs: &[AskingRun]) -> bool {
        let asked = runs.iter().flat_map(|run| {
            let questions = run.questions.iter();
            questions.map(|asked| {
                let at = asked.asked_at.as_deref();
                (run.run_id.as_str(), asked.step.as_str(), at)
            })
        });
        self.has_new(asked)
    }
}

impl OpenQuestion {
    /// As the step's own `meta` has it. That a model wrote it isn't in there.
    pub fn in_state(path: &str, meta: &serde_json::Value) -> Option<Self> {
        let params = meta.get("params_rendered")?;
        let line = |value: &serde_json::Value, name: &str| {
            let text = value.get(name)?.as_str()?;
            Some(one_line(text)).filter(|text| !text.is_empty())
        };
        let fields = params.get("fields").and_then(serde_json::Value::as_object);
        let first = match fields {
            Some(fields) => fields.iter().next(),
            None => None,
        };
        let options = first.map_or(params, |(_, field)| field).get("options");
        let options = options.and_then(serde_json::Value::as_array);
        let label = |option: &serde_json::Value| {
            let value = option.get("value").unwrap_or(option);
            let text = value.as_str().map(one_line);
            line(option, "label").unwrap_or_else(|| text.unwrap_or_else(|| value.to_string()))
        };
        let question = match first {
            Some((name, field)) => line(field, "question").unwrap_or_else(|| one_line(name)),
            None => line(params, "question")?,
        };
        Some(OpenQuestion {
            step: path.to_string(),
            title: line(params, "title").unwrap_or_else(|| question.clone()),
            question,
            options: options.into_iter().flatten().map(label).collect(),
            fields: fields.map_or(1, |fields| fields.len()),
            ..Default::default()
        })
    }

    /// What it asks, in one line: a form with several questions has a title.
    pub fn says(&self) -> String {
        if self.is_of_a_newer_version {
            return "asked by a newer version of Circuitry, which can answer it".to_string();
        }
        let said = match self.fields {
            2.. => &self.title,
            _ => &self.question,
        };
        said.clone()
    }

    /// `1 Open It   2 Stop Here`, or how many questions there are.
    pub fn choices(&self) -> Option<String> {
        if self.fields > 1 {
            return Some(format!("{} questions", self.fields));
        }
        let options = self.options.iter().enumerate();
        let options = options.map(|(at, label)| format!("{} {label}", at + 1));
        let options = options.collect::<Vec<_>>().join("   ");
        Some(options).filter(|options| !options.is_empty())
    }

    /// Said wherever the question of a model is shown: it isn't the document's.
    pub fn author(&self) -> Option<String> {
        let document = &self.document;
        self.by_model
            .then(|| format!("a model wrote this question, in {document}"))
    }

    fn of(run: &WaitingRun, question: &WaitingQuestion) -> Self {
        let data = &question.data;
        let document = text(data, "document").or_else(|| text(&run.data, "document"));
        let document = document.unwrap_or_default();
        let form = data.get(&Value::from("form")).and_then(Value::as_dict);
        let fields = form.and_then(|form| form.get(&Value::from("fields")));
        let fields = fields.and_then(Value::as_list).unwrap_or_default();
        let first = fields.first().and_then(Value::as_dict);
        let options = first.and_then(|first| first.get(&Value::from("options")));
        let options = options.and_then(Value::as_list).unwrap_or_default().iter();
        let labels = options.filter_map(|option| line(option.as_dict()?, "label"));
        OpenQuestion {
            id: text(data, "id").unwrap_or_default(),
            step: text(data, "path").unwrap_or_default(),
            document: Path::new(&document)
                .file_name()
                .map_or(document.clone(), |name| one_line(&name.to_string_lossy())),
            title: form
                .and_then(|form| line(form, "title"))
                .unwrap_or_default(),
            question: first
                .and_then(|first| line(first, "question"))
                .unwrap_or_default(),
            options: labels.collect(),
            fields: fields.len(),
            asked_at: line(data, "asked_at"),
            by_model: data.get(&Value::from("by_model")).and_then(Value::as_bool) == Some(true),
            is_of_a_newer_version: question.is_of_a_newer_version(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use electricity_ask::folder::{QuestionsOfRun, look_at_runs_in};

    fn dict(json: &str) -> Dict {
        let value = electricity_json::loads(json).unwrap();
        value.as_dict().unwrap().clone()
    }

    #[test]
    fn a_run_that_asks_is_told_from_its_folder() {
        let folder = tempfile::tempdir().unwrap();
        let place = folder.path().join("questions");
        let about = r#"{"document": "flows/ship.yml", "label": "Delivery  windows", "cwd": "work",
            "engine": "cof", "started_at": "2026-12-28T10:00:00+00:00",
            "arguments": {"events": "out/events.jsonl", "live_state": null}}"#;
        let mut run = QuestionsOfRun::new("run-1", dict(about)).within(place.clone());
        let question = r#"{"path": "prime.ship.open_pr", "by_model": true, "document": "a/part.yml",
            "asked_at": "2026-12-28T10:01:00+00:00", "form": {"title": "Ship\u001b[2J\nit?",
            "fields": [{"question": "How?", "options": [{"label": "Open It"}, {"label": "Stop"}]},
                       {"question": "Who?"}]}}"#;
        let _open = run.ask(dict(question)).unwrap();
        let found = look_at_runs_in(&place).unwrap();
        let asking = AskingRun::of(&found[0]);
        assert_eq!(asking.name(), "Delivery windows");
        let work = Path::new("work");
        assert_eq!(asking.document, Some(work.join("flows/ship.yml")));
        assert_eq!(asking.events, Some(work.join("out/events.jsonl")));
        assert_eq!(asking.live_state, None);
        let asked = OpenQuestion {
            id: "run-1/1".to_string(),
            step: "prime.ship.open_pr".to_string(),
            document: "part.yml".to_string(),
            title: "Ship[2J it?".to_string(),
            question: "How?".to_string(),
            options: vec!["Open It".to_string(), "Stop".to_string()],
            fields: 2,
            asked_at: Some("2026-12-28T10:01:00+00:00".to_string()),
            by_model: true,
            is_of_a_newer_version: false,
        };
        assert_eq!(asking.questions, [asked]);
    }

    #[test]
    fn a_run_that_is_not_there_any_more_is_paused_until_it_goes_on() {
        let around = tempfile::tempdir().unwrap();
        let place = around.path().join("questions");
        let about = r#"{"document": "gone.yml", "cwd": "no-such-folder",
            "arguments": {"orchestration": "gone.yml"}}"#;
        let mut run = QuestionsOfRun::new("run-1", dict(about)).within(place.clone());
        let first = run.ask(dict(r#"{"path": "prime.a"}"#)).unwrap();
        let _second = run.ask(dict(r#"{"path": "prime.b"}"#)).unwrap();
        let mut folder = QuestionsFolder::at(place.clone());
        folder.look();
        assert!(!folder.is_paused(Some("run-1")) && folder.runs[0].pid.is_some());
        // Nobody holds the lock of one that was killed.
        let its_files = place.join("run-1");
        std::fs::write(its_files.join("state.json"), "{}").unwrap();
        std::fs::remove_file(its_files.join("lock")).unwrap();
        first.send("yes".into(), "osi").unwrap();
        folder.look();
        assert!(folder.is_paused(Some("run-1")) && !folder.is_paused(Some("run-2")));
        let paused = &folder.runs[0];
        // Its process id can be that of another program by now.
        assert_eq!(paused.pid, None);
        let steps: Vec<&str> = paused.questions.iter().map(|it| it.step.as_str()).collect();
        assert_eq!(steps, ["prime.b"]);
        let why = paused.cannot_go_on.as_ref().unwrap().to_string();
        assert!(why.contains("has gone"), "{why}");
        folder.forget("run-1").unwrap();
        assert!(folder.runs.is_empty() && !its_files.exists());
        assert!(folder.forget("run-1").is_err());
    }

    /// osi itself works in another folder than the run did.
    #[test]
    fn a_document_that_begins_again_is_found_from_the_folder_of_its_run() {
        let around = tempfile::tempdir().unwrap();
        let (place, works_in) = (around.path().join("questions"), around.path().join("work"));
        std::fs::create_dir(&works_in).unwrap();
        std::fs::write(works_in.join("part.yml"), "effects: []\n").unwrap();
        paused_in(&place);
        let about = serde_json::json!({"v": 1, "run_id": "run-1", "cwd": works_in});
        std::fs::write(place.join("run-1/run.json"), about.to_string()).unwrap();
        let state = r#"{"prime": {"part": {"meta": {"created_at": "2099-01-01T00:00:00+00:00",
            "resolved_path": "part.yml", "orchestration_sha256": "of another text"}}}}"#;
        std::fs::write(place.join("run-1/state.json"), state).unwrap();
        let mut folder = QuestionsFolder::at(place);
        folder.look();
        assert_eq!(folder.runs[0].begins_again, [works_in.join("part.yml")]);
    }

    /// As long as it goes, its folder says so, and then the state that the registry knows of.
    #[test]
    fn who_has_gone_on_with_a_run_is_known_while_that_goes_and_after_it() {
        let around = tempfile::tempdir().unwrap();
        let (place, registry) = (
            around.path().join("questions"),
            around.path().join("registry"),
        );
        let who = || who_went_on_with(Some(&place), Some(&registry), "run-1");
        let mut run = QuestionsOfRun::new("run-1", Dict::default()).within(place.clone());
        let _open = run.ask(dict(r#"{"path": "prime.a"}"#)).unwrap();
        let its_files = place.join("run-1");
        std::fs::write(its_files.join("state.json"), "{}").unwrap();
        std::fs::remove_file(its_files.join("lock")).unwrap();
        let paused = folder::look_at_all_runs_in(&place).unwrap().remove(0);
        assert_eq!(who(), None);
        let mut next = QuestionsOfRun::new("run-2", Dict::default()).within(place.clone());
        next.take_over(&paused).unwrap();
        assert_eq!(who().as_deref(), Some("run-2"));
        drop(next);
        std::fs::remove_dir_all(&place).unwrap();
        assert_eq!(who(), None);

        let live_state = around.path().join("state.live.json");
        let state = r#"{"runtime": {"last_run": {"run_id": "run-2", "continues": "run-1"}}}"#;
        std::fs::write(&live_state, state).unwrap();
        let entry = registry::RegistryEntry {
            run_id: "run-2".to_string(),
            orchestration: "ship.yml".to_string(),
            config: None,
            engine: "cof".to_string(),
            pid: 1,
            launcher: "osi".to_string(),
            run_dir: around.path().to_string_lossy().into_owned(),
            events: String::new(),
            live_state: live_state.to_string_lossy().into_owned(),
            started_at: "2026-12-30T10:00:00Z".to_string(),
            end: Some(registry::RunEnd {
                ended_at: "2026-12-30T10:01:00Z".to_string(),
                ok: true,
            }),
        };
        registry::write_entry(&registry, &entry).unwrap();
        assert_eq!(who().as_deref(), Some("run-2"));
    }

    /// `run-1`, which is paused.
    fn paused_in(place: &Path) -> WaitingRun {
        let mut run = QuestionsOfRun::new("run-1", Dict::default()).within(place.to_path_buf());
        // Neither tidies up.
        std::mem::forget(run.ask(dict(r#"{"path": "prime.a"}"#)).unwrap());
        std::mem::forget(run);
        let its_files = place.join("run-1");
        std::fs::write(its_files.join("state.json"), "{}").unwrap();
        std::fs::remove_file(its_files.join("lock")).unwrap();
        folder::look_at_all_runs_in(place).unwrap().remove(0)
    }

    /// An engine writes its state before it takes the paused run over, and only one can.
    #[test]
    fn an_engine_that_writes_has_not_taken_the_run_over_if_another_one_was_faster() {
        let around = tempfile::tempdir().unwrap();
        let place = around.path().join("questions");
        let paused = paused_in(&place);
        let writes = |id: &str, continues: Option<&str>| {
            let state = serde_json::json!({"runtime": {"last_run": {
                "run_id": id, "continues": continues}}});
            let file = around.path().join(format!("{id}.json"));
            std::fs::write(&file, state.to_string()).unwrap();
            file
        };
        let (slow, fast) = (writes("run-2", None), writes("run-3", None));
        let wait_for = |within: Duration, file: &Path, has_ended: &mut dyn FnMut() -> bool| {
            takes_over(Some(&place), "run-1", file, within, has_ended)
        };
        let not_long = Duration::from_millis(120);
        assert_eq!(wait_for(not_long, &slow, &mut || false), TakesOver::NotYet);
        // All the others end by themselves, however slow the computer is.
        let wait = |file: &Path, has_ended: &mut dyn FnMut() -> bool| {
            wait_for(Duration::from_secs(60), file, has_ended)
        };
        let about = serde_json::json!({"cwd": around.path(),
            "arguments": {"live_state": "run-3.json"}});
        let mut next = QuestionsOfRun::new("run-3", dict(&about.to_string())).within(place.clone());
        let mut taken = false;
        // While both are waited for.
        let mut another_takes_it = || {
            if !std::mem::replace(&mut taken, true) {
                next.take_over(&paused).unwrap();
                return false;
            }
            true
        };
        assert_eq!(wait(&slow, &mut another_takes_it), TakesOver::No);
        assert_eq!(
            wait(&fast, &mut || false),
            TakesOver::Yes("run-3".to_string())
        );

        // It has ended before anybody looked, and its folder has gone.
        drop(next);
        std::fs::remove_dir_all(&place).unwrap();
        assert_eq!(wait(&fast, &mut || true), TakesOver::No);
        writes("run-3", Some("run-1"));
        assert_eq!(
            wait(&fast, &mut || true),
            TakesOver::Yes("run-3".to_string())
        );
        assert_eq!(wait(&slow, &mut || true), TakesOver::No);
    }

    #[test]
    fn cof_goes_on_with_a_run_of_electricity_if_that_is_not_installed() {
        let on = |engine, there: &'static [&str]| {
            engine_that_goes_on(engine, |name| there.contains(&name))
        };
        assert_eq!(
            on(Some("electricity"), &["cof", "electricity"]),
            Ok("electricity")
        );
        assert_eq!(on(Some("electricity"), &["cof"]), Ok("cof"));
        assert_eq!(on(None, &["cof"]), Ok("cof"));
        let missing = |name: &str| Err(format!("{name} isn't installed"));
        assert_eq!(on(Some("cof"), &["electricity"]), missing("cof"));
        assert_eq!(on(Some("electricity"), &[]), missing("electricity"));
    }

    /// The states of all runs are read to find it out, and the header is drawn with each key.
    #[test]
    fn who_went_on_with_a_run_is_looked_up_only_now_and_then() {
        let around = tempfile::tempdir().unwrap();
        let place = around.path().join("questions");
        let paused = paused_in(&place);
        let mut folder = QuestionsFolder::at(place.clone());
        let known = |folder: &QuestionsFolder| folder.went_on.clone().unwrap();
        let mut header = Header {
            status: RunStatus::Aborted,
            run_id: Some("run-1".to_string()),
            ..crate::screens::tests::base_header()
        };
        folder.complete(&mut header);
        let looked = known(&folder).1;
        folder.complete(&mut header);
        assert_eq!((known(&folder).1, &header.went_on_in), (looked, &None));

        let mut next = QuestionsOfRun::new("run-2", Dict::default()).within(place.clone());
        next.take_over(&paused).unwrap();
        folder.went_on.as_mut().unwrap().1 -= LOOK_AGAIN;
        folder.complete(&mut header);
        assert_eq!(header.went_on_in, Some(names::run_name("run-2")));
        // That stays so.
        folder.went_on.as_mut().unwrap().1 -= LOOK_AGAIN;
        let looked = known(&folder).1;
        folder.complete(&mut header);
        assert_eq!(known(&folder).1, looked);
        // Another run is another question.
        header.run_id = Some("run-9".to_string());
        folder.complete(&mut header);
        assert_eq!(header.went_on_in, None);
    }

    #[test]
    fn a_question_calls_once_and_only_if_it_is_new() {
        let mut called = Called::new("2026-12-29T10:00:00Z");
        let (before, after) = (Some("2026-12-29T09:59:00Z"), Some("2026-12-29T10:01:00Z"));
        assert!(!called.has_new([("r", "prime.a", before)]));
        assert!(called.has_new([("r", "prime.a", before), ("r", "prime.b", after)]));
        assert!(!called.has_new([("r", "prime.a", before), ("r", "prime.b", after)]));
        assert!(called.has_new([("other", "prime.b", after)]));
        // Answered, and asked again at the same place.
        assert!(!called.has_new([]));
        assert!(called.has_new([("r", "prime.b", after)]));
    }

    #[test]
    fn a_file_or_a_process_tells_a_run_only_while_its_id_is_not_known() {
        let live_state = Path::new("out/state.live.json");
        let run = AskingRun {
            run_id: "later".to_string(),
            pid: Some(7),
            live_state: Some(live_state.to_path_buf()),
            ..Default::default()
        };
        let file = Some(live_state);
        assert!(run.is(None, None, file) && run.is(None, Some(7), None));
        assert!(run.is(Some("later"), Some(8), None));
        assert!(!run.is(Some("earlier"), Some(7), file));
        assert!(!run.is(None, None, None));
    }

    #[test]
    fn the_state_says_what_a_step_asks() {
        let form = |params: &str| {
            let meta = serde_json::from_str(&format!(r#"{{"params_rendered": {params}}}"#));
            OpenQuestion::in_state("prime.go", &meta.unwrap()).unwrap()
        };
        let single = form(
            r#"{"title": "Release", "question": "Ship\u001b[2J it?",
                "options": [{"value": "a", "label": "Open It"}, {"value": "b"}, "c", 7]}"#,
        );
        assert_eq!(single.says(), "Ship[2J it?");
        assert_eq!(single.options, ["Open It", "b", "c", "7"]);
        let several = form(r#"{"title": "Release", "fields": {"what": {}, "why": {}}}"#);
        assert_eq!((several.says().as_str(), several.fields), ("Release", 2));
        assert_eq!(several.question, "what");
    }

    #[test]
    fn a_folder_that_is_not_there_or_open_to_others_is_no_trouble_for_the_rest() {
        let around = tempfile::tempdir().unwrap();
        let mut none = QuestionsFolder::at(around.path().join("none"));
        none.look();
        assert_eq!((none.runs.len(), none.trouble), (0, None));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let open = around.path().join("open");
            std::fs::create_dir(&open).unwrap();
            std::fs::set_permissions(&open, PermissionsExt::from_mode(0o755)).unwrap();
            let mut open = QuestionsFolder::at(open);
            open.look();
            assert!(open.trouble.unwrap().contains("chmod 700"));
        }
    }
}
