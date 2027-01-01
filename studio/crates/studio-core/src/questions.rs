//! The questions to a person that wait on this computer, whoever started their runs: found in the
//! folder that all runs share, and answered there.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use electricity_ask::folder::{self, Clock, FolderError, WaitingQuestion, WaitingRun};
use electricity_ask::{PlaceKind, default_answer};
use electricity_value::Value;
use oscilloscope_core::asking_runs::{
    self, AskingRun, OpenQuestion, begins_again, engine_that_goes_on, text, why_not_of,
};
use oscilloscope_core::cannot_go_on::CannotGoOn;
use oscilloscope_core::diff::parse_instant;
use serde::{Deserialize, Serialize};
use specta::Type;

use crate::answer_form::{self, FieldDraft, Form, LookedAt};
use crate::engine::{self, EngineName, write_private};
use crate::library_consent::run_place;
use crate::places::Places;
use crate::run_folder::{RunFolder, own_name};
use crate::run_reader::{Computer, RunFiles};
use crate::run_view::RunStatus;
use crate::run_watch::Source;

/// How often the folder is looked at.
const EACH: Duration = Duration::from_secs(1);
/// Whose answers the Studio's are, and who holds the countdown.
pub const FROM: &str = "studio";

/// Every question that is open, the oldest first.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Type)]
pub struct Questions {
    pub questions: Vec<QuestionLine>,
    /// The runs that aren't there any more and have all their answers.
    pub answered: Vec<AnsweredRun>,
    /// Why the folder of the questions can't be read.
    pub trouble: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Type)]
pub struct QuestionLine {
    /// `<run id>/1`
    pub id: String,
    /// What its run is opened by. None if nothing but its question is known of it.
    pub run: Option<String>,
    pub run_name: String,
    /// The file name of the document that asks.
    pub document: String,
    /// The step that asks: its row in the run's view.
    pub step: String,
    pub title: String,
    /// As ISO 8601.
    pub asked_at: String,
    /// A model wrote it.
    pub by_model: bool,
    pub countdown: Option<CountdownLine>,
    /// Its run isn't there any more: the answer starts it again.
    pub paused: Option<PausedRun>,
}

/// A run that was put aside while it waited for a person, by a restart of the computer for example.
#[derive(Debug, Clone, PartialEq, Serialize, Type)]
pub struct PausedRun {
    /// The engine's id of it.
    pub run_id: String,
    /// Why it can't go on, whoever answers.
    pub cannot_go_on: Option<String>,
    /// The names of the documents that it begins again, with their questions, because they have
    /// changed since.
    pub begins_again: Vec<String>,
}

/// A paused run that only has to be started: it was answered, and then it didn't start.
#[derive(Debug, Clone, PartialEq, Serialize, Type)]
pub struct AnsweredRun {
    /// What it is opened by. None if nothing but its questions was known of it.
    pub run: Option<String>,
    pub run_name: String,
    /// The file name of its document.
    pub document: String,
    pub paused: PausedRun,
}

/// The time after which the defaults count, or the step fails.
#[derive(Debug, Clone, PartialEq, Serialize, Type)]
pub struct CountdownLine {
    /// As ISO 8601. None while it stands.
    pub ends_at: Option<String>,
    /// The seconds that were left when it was last noted.
    pub left: u32,
    /// The defaults are no answer: the step fails when the time is over.
    pub fails: bool,
}

/// A question with all that is needed to answer it.
#[derive(Debug, Clone, PartialEq, Serialize, Type)]
pub struct OpenedQuestion {
    pub id: String,
    pub form: Form,
    /// For each field, what somebody has begun to write, or else its default.
    pub draft: Vec<FieldDraft>,
    /// The draft isn't only the defaults.
    pub is_begun: bool,
    pub looked: LookedAt,
}

/// What became of an answer that was sent.
#[derive(Debug, Clone, PartialEq, Serialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum AnswerSent {
    /// The run goes on with it.
    Taken,
    /// The run was paused, and goes on as this one, which the Studio has started.
    GoesOn(String),
    /// The run was paused and doesn't start, for this reason. The answer is kept.
    NotStarted(String),
    /// It isn't an answer yet: the run hasn't seen it, or has refused it.
    Wrong(LookedAt),
    /// It is there, and the run hasn't looked at it yet.
    Waits,
    /// It isn't sent: an earlier one is there, and the run hasn't looked at that yet.
    AnotherWaits,
    /// The question was closed before.
    TooLate(Became),
}

/// What became of a question that isn't open any more.
#[derive(Debug, Clone, PartialEq, Serialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum Became {
    /// `in the terminal`
    Answered(String),
    /// Nobody answered within the countdown, and the defaults count.
    TimeOver,
    /// Its run has ended, was stopped, or isn't there any more.
    Over(RunStatus),
    /// Nothing more is known.
    Closed,
}

/// What somebody has begun to write, in the Studio's own folder until the question is gone.
#[derive(Serialize, Deserialize)]
struct KeptDraft {
    question: String,
    fields: Vec<FieldDraft>,
}

pub(crate) fn id_of(question: &WaitingQuestion) -> String {
    text(&question.data, "id").unwrap_or_default()
}

fn form_of(question: &WaitingQuestion) -> Value {
    let form = question.data.get(&Value::from("form"));
    form.cloned().unwrap_or(Value::None)
}

/// How long it counts what was found out about the document of a paused run.
const LOAD_AGAIN: Duration = Duration::from_secs(10);

/// The user's run *run_id*, if it isn't there and can go on.
pub(crate) fn paused_run(places: &Places, run_id: &str) -> Option<WaitingRun> {
    let runs = folder::look_at_all_runs_in(&places.questions).ok()?;
    let mut paused = runs.into_iter().filter(|run| run.is_paused);
    paused.find(|run| text(&run.data, "run_id").as_deref() == Some(run_id))
}

/// The engine's id of the run that has gone on with *run_id*, which was paused.
pub(crate) fn who_went_on_with(places: &Places, run_id: &str) -> Option<String> {
    asking_runs::who_went_on_with(Some(&places.questions), Some(&places.registry), run_id)
}

/// The engine that goes on with *run*: the one that it had, or `cof` without electricity. It is only
/// looked whether it is there. *chosen* is the electricity of the settings.
pub(crate) fn engine_for(
    run: &WaitingRun,
    computer: &Computer,
    chosen: Option<&Path>,
) -> Result<EngineName, String> {
    let is_there = |name: EngineName| {
        let chosen = chosen.filter(|_| name == EngineName::Electricity);
        let home = &computer.places.home;
        chosen.is_some_and(engine::is_program)
            || engine::program(name.as_str(), &computer.environment, home).is_some()
    };
    let engine = text(&run.data, "engine");
    let name_of = |name: &str| match name {
        "electricity" => EngineName::Electricity,
        _ => EngineName::Cof,
    };
    let found = engine_that_goes_on(engine.as_deref(), |name| is_there(name_of(name)))?;
    Ok(name_of(found))
}

/// Why a paused *run* can't go on, as far as that shows without starting it.
pub(crate) fn why_not(
    run: &WaitingRun,
    computer: &Computer,
    chosen: Option<&Path>,
) -> Option<CannotGoOn> {
    let engine = || engine_for(run, computer, chosen);
    let about = AskingRun::of(run);
    let mut place = run_place(computer, &about.works_in);
    let live_state = about.live_state.unwrap_or_default();
    let own = own_name(&computer.places, &live_state);
    let own = own.and_then(|name| RunFolder::named(&computer.places, &name));
    // It goes on with what the Studio gave it besides.
    place
        .variables
        .extend(own.into_iter().flat_map(|own| own.note.variables));
    let _place = place.enter();
    why_not_of(run).or_else(|| engine().err().map(CannotGoOn::Engine))
}

/// Where the run works: a path in an answer starts there.
pub(crate) fn works_in(run: &WaitingRun) -> PathBuf {
    text(&run.data, "cwd")
        .map(PathBuf::from)
        .unwrap_or_default()
}

/// What the page is told of a question's run, from the run's own files if they are known.
fn source_of(run: &AskingRun, places: &Places) -> Source {
    let live_state = run.live_state.clone().unwrap_or_default();
    let own = own_name(places, &live_state);
    if let Some(own) = own.and_then(|name| RunFolder::named(places, &name)) {
        return Source::of_folder(&own);
    }
    Source {
        run_id: Some(run.run_id.clone()),
        id: run.run_id.clone(),
        files: RunFiles {
            live_state,
            events: run.events.clone().unwrap_or_default(),
            document: run.document.clone(),
            started_in: Some(run.works_in.clone()),
            engine: run.engine.clone(),
            label: run.label.clone(),
            ..RunFiles::default()
        },
        pid: run.pid.and_then(|pid| pid.try_into().ok()),
        started_at: run.started_at.clone(),
        asks: run.questions.len() as u32,
        is_paused: run.is_paused,
        ..Source::default()
    }
}

fn countdown(clock: Clock, fails: bool) -> CountdownLine {
    let left = clock.remaining_ms.max(0);
    let ends_at = clock.at + chrono::TimeDelta::milliseconds(left);
    CountdownLine {
        ends_at: (!clock.stands).then(|| folder::timestamp(ends_at)),
        left: u32::try_from(left / 1000).unwrap_or(u32::MAX),
        fails,
    }
}

fn line_of(
    run: &AskingRun,
    asked: &OpenQuestion,
    question: &WaitingQuestion,
    opened_by: Option<String>,
    home: &Path,
) -> QuestionLine {
    // As the run itself finds it out when the time is over.
    let fails = || {
        let places = AnswerPlaces::new(run.works_in.clone(), home);
        default_answer(&form_of(question), Some(&places)).is_err()
    };
    QuestionLine {
        id: asked.id.clone(),
        run: opened_by,
        run_name: run.name(),
        document: asked.document.clone(),
        step: asked.step.clone(),
        title: asked.title.clone(),
        asked_at: asked.asked_at.clone().unwrap_or_default(),
        by_model: asked.by_model,
        countdown: question.clock().map(|clock| {
            // Nobody counts while the run isn't there.
            let stands = clock.stands || run.is_paused;
            countdown(Clock { stands, ..clock }, fails())
        }),
        paused: run.is_paused.then(|| PausedRun::of(run)),
    }
}

impl PausedRun {
    fn of(run: &AskingRun) -> Self {
        let names = run.begins_again.iter().filter_map(|file| file.file_name());
        PausedRun {
            run_id: run.run_id.clone(),
            cannot_go_on: run.cannot_go_on.as_ref().map(CannotGoOn::to_string),
            begins_again: names
                .map(|name| name.to_string_lossy().into_owned())
                .collect(),
        }
    }
}

/// What a path in an answer leads to.
pub(crate) struct AnswerPlaces {
    works_in: PathBuf,
    home: PathBuf,
}

impl AnswerPlaces {
    pub fn new(works_in: PathBuf, home: &Path) -> Self {
        AnswerPlaces {
            works_in,
            home: home.to_path_buf(),
        }
    }
}

impl electricity_ask::Places for AnswerPlaces {
    fn kind(&self, path: &str) -> Option<PlaceKind> {
        let found = std::fs::metadata(self.works_in.join(path)).ok()?;
        match found.is_dir() {
            true => Some(PlaceKind::Folder),
            false => found.is_file().then_some(PlaceKind::File),
        }
    }

    fn home(&self) -> Option<String> {
        Some(self.home.to_string_lossy().into_owned())
    }
}

/// A question, and the run that it is of.
#[derive(Clone)]
pub(crate) struct Found {
    pub run: WaitingRun,
    pub question: WaitingQuestion,
    form: Value,
    draft_file: PathBuf,
    home: PathBuf,
}

impl Found {
    pub fn look_at(&self, draft: &[FieldDraft]) -> (LookedAt, Value) {
        let places = AnswerPlaces::new(works_in(&self.run), &self.home);
        answer_form::look_at(&self.form, draft, Some(&places))
    }

    pub fn is_open(&self) -> bool {
        self.question.folder.join("question.json").exists()
    }

    fn kept_draft(&self) -> Option<Vec<FieldDraft>> {
        let kept = std::fs::read(&self.draft_file).ok()?;
        let kept: KeptDraft = serde_json::from_slice(&kept).ok()?;
        (kept.question == id_of(&self.question)).then_some(kept.fields)
    }

    pub fn opened(&self) -> Result<OpenedQuestion, String> {
        if self.question.is_of_a_newer_version() {
            return Err("This question is of a newer version of Circuitry: \
                 the Studio needs an update to answer it"
                .to_string());
        }
        let form = Form::of(&self.form);
        let first = answer_form::first_draft(&self.form);
        let kept = self.kept_draft();
        let kept = kept.filter(|kept| kept.len() == first.len());
        let is_begun = kept.as_ref().is_some_and(|kept| *kept != first);
        let draft = kept.unwrap_or(first);
        Ok(OpenedQuestion {
            id: id_of(&self.question),
            looked: self.look_at(&draft).0,
            form,
            draft,
            is_begun,
        })
    }

    /// Keeps what somebody writes, and lets the countdown stand.
    pub fn write(&self, draft: &[FieldDraft]) -> Result<LookedAt, String> {
        if self.question.clock().is_some() && !self.run.is_paused {
            folder::hold(&self.question.folder, FROM);
        }
        let kept = KeptDraft {
            question: id_of(&self.question),
            fields: draft.to_vec(),
        };
        let failed = |error| format!("Can't keep what you write: {error}");
        write_private(&self.draft_file, &kept).map_err(failed)?;
        Ok(self.look_at(draft).0)
    }

    pub fn let_go(&self) {
        if !self.run.is_paused {
            folder::let_go(&self.question.folder);
        }
    }

    /// The errors of the run, each at its field.
    pub fn refused(&self, draft: &[FieldDraft], errors: Vec<String>) -> LookedAt {
        LookedAt {
            problems: answer_form::refused(&self.form, errors),
            ..self.look_at(draft).0
        }
    }

    pub fn forget_the_draft(&self) {
        let _ = std::fs::remove_file(&self.draft_file);
    }
}

fn drafts(places: &Places) -> PathBuf {
    places.studio_state.join("answers")
}

fn draft_file(places: &Places, question: &WaitingQuestion) -> PathBuf {
    let name = |path: Option<&Path>| {
        let name = path.and_then(Path::file_name).unwrap_or_default();
        name.to_string_lossy().into_owned()
    };
    let run = name(question.folder.parent());
    let number = name(Some(&question.folder));
    drafts(places).join(format!("{run}-{number}.json"))
}

/// Another thread writes a draft beside its place first, under a name without `.json`. One that is
/// older was left behind.
fn is_being_written(entry: &std::fs::DirEntry) -> bool {
    let changed = entry.metadata().and_then(|about| about.modified()).ok();
    let age = changed.and_then(|changed| changed.elapsed().ok());
    entry.path().extension().is_none() && age.is_none_or(|age| age < Duration::from_secs(60))
}

/// What is known of the folder with the questions.
#[derive(Default)]
pub(crate) struct Asking {
    looked: Option<Instant>,
    runs: Vec<WaitingRun>,
    /// Of every run that has asked something, by the engine's id of it.
    sources: HashMap<String, Source>,
    /// Why each paused run can't go on, what it begins again, and when that was looked up: its
    /// documents are loaded for it.
    why_not: HashMap<String, (Instant, Option<CannotGoOn>, Vec<PathBuf>)>,
    /// What the page has.
    pub sent: Questions,
}

/// The runs that wait, each with the questions that are open.
fn runs_that_wait(places: &Places) -> Result<Vec<WaitingRun>, FolderError> {
    let mut runs = folder::all_runs_in(&places.questions)?;
    for run in runs.iter_mut().filter(|run| run.is_paused) {
        run.questions.retain(|question| !question.is_answered());
    }
    Ok(runs)
}

impl Asking {
    pub fn rests(&self) -> Duration {
        self.looked.map_or(Duration::ZERO, |looked| {
            EACH.saturating_sub(looked.elapsed())
        })
    }

    /// Something happened that has to be seen at once.
    pub fn look_now(&mut self) {
        self.looked = None;
    }

    /// What is new since the last time, when it is time to look. *chosen* is the electricity of the
    /// settings.
    pub fn tick(&mut self, computer: &Computer, chosen: Option<&Path>) -> Option<Questions> {
        if !self.rests().is_zero() {
            return None;
        }
        let places = &computer.places;
        let is_first = self.looked.is_none() && self.sources.is_empty();
        self.looked = Some(Instant::now());
        let trouble = match runs_that_wait(places) {
            Ok(runs) => {
                self.runs = runs;
                None
            }
            Err(error) => {
                self.runs.clear();
                Some(error.to_string())
            }
        };
        let mut why_not = std::mem::take(&mut self.why_not);
        let mut questions = Vec::new();
        let mut answered = Vec::new();
        for waiting in &self.runs {
            let mut run = AskingRun::of(waiting);
            if run.is_paused {
                let known = why_not.remove(&run.run_id);
                let known = known.filter(|(at, ..)| at.elapsed() < LOAD_AGAIN);
                let look = || {
                    let why_not = self::why_not(waiting, computer, chosen);
                    let _place = run_place(computer, &run.works_in).enter();
                    (Instant::now(), why_not, begins_again(waiting))
                };
                let known = known.unwrap_or_else(look);
                run.cannot_go_on.clone_from(&known.1);
                run.begins_again.clone_from(&known.2);
                self.why_not.insert(run.run_id.clone(), known);
            }
            let source = source_of(&run, places);
            let is_known = source.note.is_some() || crate::run_list::has_files(&source.files);
            let opened_by = is_known.then(|| source.id.clone());
            let both = run.questions.iter().zip(&waiting.questions);
            questions.extend(both.map(|(asked, question)| {
                line_of(&run, asked, question, opened_by.clone(), &places.home)
            }));
            if run.is_paused && run.questions.is_empty() {
                let document = run.document.as_deref().and_then(Path::file_name);
                let document = document.unwrap_or_default().to_string_lossy();
                answered.push(AnsweredRun {
                    run: opened_by,
                    run_name: run.name(),
                    document: document.into_owned(),
                    paused: PausedRun::of(&run),
                });
            }
            self.sources.insert(run.run_id, source);
        }
        // The same moment is written in one way by both engines, but anybody can write it.
        questions.sort_by_key(|line| parse_instant(&line.asked_at));
        let now = Questions {
            questions,
            answered,
            trouble,
        };
        let is_new = now != self.sent;
        if (is_new || is_first) && now.trouble.is_none() {
            self.delete_drafts_of_nothing(places);
        }
        is_new.then(|| {
            self.sent = now.clone();
            now
        })
    }

    /// Looks for a question that wasn't there at the last look.
    pub fn find_anew(&mut self, id: &str, places: &Places) -> Option<Found> {
        self.runs = runs_that_wait(places).ok()?;
        self.looked = None;
        self.find(id, places)
    }

    fn found_questions(&self) -> impl Iterator<Item = (&WaitingRun, &WaitingQuestion)> {
        let runs = self.runs.iter();
        runs.flat_map(|run| run.questions.iter().map(move |question| (run, question)))
    }

    fn delete_drafts_of_nothing(&self, places: &Places) {
        let open = self.found_questions();
        let open: Vec<PathBuf> = open.map(|(_, it)| draft_file(places, it)).collect();
        let kept = std::fs::read_dir(drafts(places)).into_iter().flatten();
        for kept in kept.flatten() {
            if !open.contains(&kept.path()) && !is_being_written(&kept) {
                let _ = std::fs::remove_file(kept.path());
            }
        }
    }

    pub fn find(&self, id: &str, places: &Places) -> Option<Found> {
        let mut found = self.found_questions();
        let (run, question) = found.find(|(_, question)| id_of(question) == id)?;
        Some(Found {
            form: form_of(question),
            draft_file: draft_file(places, question),
            home: places.home.clone(),
            run: run.clone(),
            question: question.clone(),
        })
    }

    /// The runs that ask, for the list.
    pub fn sources(&self) -> Vec<Source> {
        let runs = self.runs.iter();
        let sources = runs.filter_map(|run| self.sources.get(&AskingRun::of(run).run_id));
        sources.cloned().collect()
    }

    /// The run that the page opens by *id*, or that has *id* as the engine's.
    pub fn source(&self, id: &str) -> Option<&Source> {
        let by_page = || self.sources.values().find(|source| source.id == id);
        self.sources.get(id).or_else(by_page)
    }
}

/// How somebody would write *path* who works in the folder *works_in*.
pub fn shown_from(works_in: &Path, path: &Path) -> String {
    let whole = |path: &Path| path.canonicalize().ok();
    let inside = path.strip_prefix(works_in).map(Path::to_path_buf).ok();
    let inside = inside.or_else(|| {
        let path = whole(path)?;
        let inside = path.strip_prefix(whole(works_in)?).ok()?;
        Some(inside.to_path_buf())
    });
    let shown = inside.unwrap_or_else(|| path.to_path_buf());
    match shown.as_os_str().is_empty() {
        true => ".".to_string(),
        false => shown.to_string_lossy().into_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_chosen_path_is_given_from_the_folder_that_the_run_works_in() {
        let folder = tempfile::tempdir().unwrap();
        let works_in = folder.path().join("project");
        std::fs::create_dir_all(works_in.join("notes")).unwrap();
        let of = |path: PathBuf| shown_from(&works_in, &path);
        let inside = Path::new("notes").join("a.md");
        assert_eq!(of(works_in.join(&inside)), inside.to_string_lossy());
        assert_eq!(of(works_in.clone()), ".");
        let outside = folder.path().join("b.md");
        assert_eq!(of(outside.clone()), outside.to_string_lossy());
        // The system's dialog says a path without links.
        let whole = works_in.canonicalize().unwrap().join("notes");
        assert_eq!(of(whole), "notes");
    }
}
