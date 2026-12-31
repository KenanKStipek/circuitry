//! The commands for the engines and the runs, and the one event that tells of them. The page names a
//! document by its path in the open folder, and a run by its id.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock, PoisonError};

use serde::Serialize;
use specta::Type;
use studio_core::answer_form::{FieldDraft, LookedAt};
use studio_core::document::Outline;
use studio_core::files;
use studio_core::form_preview::{self, FormPreview};
use studio_core::models::{ModelGroup, ModelList, NamedModel};
use studio_core::own_electricity::{self, ElectricityReport, OlderElectricity};
use studio_core::places::Places;
use studio_core::questions::{self, AnswerSent, Became, OpenedQuestion, Questions};
use studio_core::run_detail::{StepDetail, ValueDetail, Values};
use studio_core::run_model::RunModel;
use studio_core::run_reader::Computer;
use studio_core::run_view::LocalZone;
use studio_core::runs::{
    BeforeRun, BeforeStart, ChosenModel, EarlierLine, Engines, GoOnWith, Keep, LastRun, News,
    OpenText, RunInput, RunOptions, Runs, StartOf, TryStep, TryView, TryWith, UnsavedUsed,
};
use studio_core::settings::SettingsFile;
use studio_core::shell;
use tauri::{AppHandle, State, WebviewWindow};
use tauri_specta::Event;

use crate::attention::Attention;
use crate::commands::Studio;

/// What a run or the list of runs has to say, in the order in which it happened.
#[derive(Clone, Serialize, Type, Event)]
pub struct RunNews(News);

/// The runs, once somebody wants them.
pub struct StudioRuns {
    home: PathBuf,
    runs: OnceLock<Runs>,
}

impl StudioRuns {
    pub fn new(home: &Path) -> Self {
        StudioRuns {
            home: home.to_path_buf(),
            runs: OnceLock::new(),
        }
    }

    /// The runs that the Studio started and that go. At its start nothing is known of any, until
    /// somebody asks for them.
    pub fn going(&self) -> Vec<String> {
        self.runs.get().map(Runs::going).unwrap_or_default()
    }

    /// The tries that go, in the same way.
    pub fn going_tries(&self) -> Vec<String> {
        self.runs.get().map(Runs::going_tries).unwrap_or_default()
    }

    /// The first time it asks the person's shell for its environment, which takes a moment: not from
    /// the window's own thread.
    fn get(&self, app: &AppHandle) -> &Runs {
        self.runs.get_or_init(|| {
            let environment = shell::environment(shell::TIME_LIMIT);
            let computer = Computer {
                places: Places::new(&self.home, |name| environment.get(name)),
                environment,
            };
            let settings = SettingsFile::in_home(&self.home);
            let app = app.clone();
            let attention = Mutex::new(Attention::default());
            Runs::new(computer, settings, LocalZone, move |news| {
                if let News::Questions(questions) = &news {
                    let mut attention = attention.lock().unwrap_or_else(PoisonError::into_inner);
                    attention.show(&app, questions);
                }
                // It fails only when the window is going away.
                let _ = RunNews(news).emit(&app);
            })
        })
    }
}

/// The electricity that came with this Studio. One that wasn't installed from a package has none.
pub fn brought() -> Option<PathBuf> {
    own_electricity::beside(&std::env::current_exe().ok()?)
}

/// Looks for electricity, and puts the Studio's own in place where there is none. The page asks for
/// it at its start.
#[tauri::command(async)]
pub fn look_for_electricity(app: AppHandle, runs: State<'_, StudioRuns>) -> ElectricityReport {
    runs.get(&app).look_for_electricity(brought().as_deref())
}

/// Says in a terminal what the page would show.
pub fn print(report: ElectricityReport) -> Result<(), String> {
    println!("{}", report.line);
    if let Some(advice) = report.path_advice {
        println!("a terminal finds it with: {}", advice.line);
    }
    report.problem.map_or(Ok(()), Err)
}

/// What the person says when the report asks: whether the Studio's own electricity replaces the
/// older one that somebody else put there.
#[tauri::command(async)]
pub fn replace_electricity(
    app: AppHandle,
    runs: State<'_, StudioRuns>,
    asked: OlderElectricity,
    replace: bool,
) -> ElectricityReport {
    runs.get(&app)
        .replace_electricity(brought().as_deref(), &asked, replace)
}

/// The file that the page means with *name*, in the open folder, and that folder.
fn document(studio: &Studio, name: &str) -> Result<(PathBuf, PathBuf), String> {
    let folder = studio.file.folder().ok_or("No folder is open")?;
    Ok((files::locate(&folder, name)?, folder))
}

/// Which engines there are. It takes a moment: each one is asked for its version.
#[tauri::command(async)]
pub fn engines(app: AppHandle, runs: State<'_, StudioRuns>) -> Engines {
    runs.get(&app).engines()
}

/// Asks for the electricity to use, with the system's own dialog. Answers with nothing when the
/// person changed their mind.
#[tauri::command]
pub async fn choose_electricity(
    window: WebviewWindow,
    app: AppHandle,
    runs: State<'_, StudioRuns>,
) -> Result<Option<Engines>, String> {
    let dialog = rfd::AsyncFileDialog::new()
        .set_title("Choose electricity")
        .set_parent(&window);
    let Some(chosen) = dialog.pick_file().await else {
        return Ok(None);
    };
    runs.get(&app).use_electricity(chosen.path()).map(Some)
}

/// Starts a run of a document of the open folder. Answers with the run's id.
#[tauri::command(async)]
pub fn start_run(
    app: AppHandle,
    studio: State<'_, Studio>,
    runs: State<'_, StudioRuns>,
    document: String,
    inputs: Vec<RunInput>,
    options: RunOptions,
) -> Result<String, String> {
    let (document, folder) = self::document(&studio, &document)?;
    runs.get(&app)
        .start(&document, Some(&folder), &inputs, &options)
}

/// Asks a run that the Studio started to stop. The second time it ends at once.
#[tauri::command(async)]
pub fn stop_run(app: AppHandle, runs: State<'_, StudioRuns>, id: String) -> Result<(), String> {
    runs.get(&app).stop(&id)
}

/// The runs that the Studio started and that go.
#[tauri::command(async)]
pub fn going_runs(runs: State<'_, StudioRuns>) -> Vec<String> {
    runs.going()
}

/// The tries that go.
#[tauri::command(async)]
pub fn going_tries(runs: State<'_, StudioRuns>) -> Vec<String> {
    runs.going_tries()
}

/// While the list of runs is shown, `RunNews` tells it, and then what changes in it.
#[tauri::command(async)]
pub fn show_runs(app: AppHandle, runs: State<'_, StudioRuns>, shown: bool) {
    runs.get(&app).show_list(shown);
}

/// Opens a run of the list, or one that was just started. `RunNews` tells it, and then what changes
/// in it, until another one is opened.
#[tauri::command(async)]
pub fn open_run(app: AppHandle, runs: State<'_, StudioRuns>, id: String) -> Result<(), String> {
    runs.get(&app).open(&id)
}

#[tauri::command(async)]
pub fn close_run(app: AppHandle, runs: State<'_, StudioRuns>) {
    runs.get(&app).close();
}

/// Asks for a file of a run, its state or its events, with the system's own dialog. Answers with the
/// id to open the run by, or with nothing when the person changed their mind.
#[tauri::command]
pub async fn choose_run(
    window: WebviewWindow,
    app: AppHandle,
    runs: State<'_, StudioRuns>,
) -> Result<Option<String>, String> {
    let dialog = rfd::AsyncFileDialog::new()
        .set_title("Open a Run")
        .add_filter("The state or the events of a run", &["json", "jsonl"])
        .set_parent(&window);
    let Some(chosen) = dialog.pick_file().await else {
        return Ok(None);
    };
    runs.get(&app).choose_files(chosen.path()).map(Some)
}

/// All of one step of the open run: its prompt, its reply, what it read.
#[tauri::command(async)]
pub fn run_step(
    app: AppHandle,
    runs: State<'_, StudioRuns>,
    run: String,
    id: String,
) -> Result<Option<StepDetail>, String> {
    runs.get(&app).step(&run, &id)
}

/// Everything that the open run has written, or only what has the text `search` in it.
#[tauri::command(async)]
pub fn run_values(
    app: AppHandle,
    runs: State<'_, StudioRuns>,
    run: String,
    search: Option<String>,
) -> Result<Values, String> {
    runs.get(&app).values(&run, search.as_deref())
}

/// One of the values of the open run, whole.
#[tauri::command(async)]
pub fn run_value(
    app: AppHandle,
    runs: State<'_, StudioRuns>,
    run: String,
    id: String,
) -> Result<Option<ValueDetail>, String> {
    runs.get(&app).value(&run, &id)
}

/// A picture in the run's folder that one of its values names, as a `data:` address. The page says
/// which by its place among the value's `images`.
#[tauri::command(async)]
pub fn run_image(
    app: AppHandle,
    runs: State<'_, StudioRuns>,
    run: String,
    id: String,
    which: u32,
) -> Result<Option<String>, String> {
    runs.get(&app).image(&run, &id, which)
}

/// What there is to say and to ask before a document of the open folder runs.
#[tauri::command(async)]
pub fn before_run(
    app: AppHandle,
    studio: State<'_, Studio>,
    runs: State<'_, StudioRuns>,
    document: String,
) -> Result<BeforeRun, String> {
    let (document, folder) = self::document(&studio, &document)?;
    runs.get(&app).before_run(&document, Some(&folder))
}

/// Takes a finished run out of the list. It is among the earlier ones from then on.
#[tauri::command(async)]
pub fn dismiss_run(app: AppHandle, runs: State<'_, StudioRuns>, id: String) -> Result<(), String> {
    runs.get(&app).dismiss(&id)
}

/// The document that a run is of, as it was when the run began.
#[derive(Serialize, Type)]
pub struct RunDocument {
    outline: Outline,
    /// Its path in the open folder, if it is there: what runs it again.
    file: Option<String>,
    /// The documents that it uses, as its steps write them, whose steps aren't in the outline: their
    /// files have changed since the run or are gone, and what ran isn't known.
    left_out: Vec<String>,
}

#[tauri::command(async)]
pub fn run_document(
    app: AppHandle,
    studio: State<'_, Studio>,
    runs: State<'_, StudioRuns>,
    run: String,
) -> Result<Option<RunDocument>, String> {
    let document = runs.get(&app).document(&run)?;
    Ok(document.map(|document| {
        let folder = studio.file.folder();
        let file = folder.zip(document.path);
        RunDocument {
            outline: document.outline,
            left_out: document.left_out,
            file: file.and_then(|(folder, path)| files::name_in(&folder, &path)),
        }
    }))
}

/// What each step of a document of the open folder did in the latest run of it.
#[tauri::command(async)]
pub fn last_run(
    app: AppHandle,
    studio: State<'_, Studio>,
    runs: State<'_, StudioRuns>,
    document: String,
) -> Result<Option<LastRun>, String> {
    let (document, _) = self::document(&studio, &document)?;
    Ok(runs.get(&app).last_run(&document))
}

/// Which of the open folder's files `names` is read by what is about to start. They have changes in the
/// page that aren't saved.
#[tauri::command(async)]
pub fn unsaved_used(
    app: AppHandle,
    studio: State<'_, Studio>,
    runs: State<'_, StudioRuns>,
    of: StartOf,
    names: Vec<String>,
) -> Result<UnsavedUsed, String> {
    let folder = studio.file.folder().ok_or("No folder is open")?;
    runs.get(&app).unsaved_used(&of, &folder, &names)
}

/// What there is to say and to ask before a new run goes on from `step`, a row of `run`.
#[tauri::command(async)]
pub fn before_go_on(
    app: AppHandle,
    runs: State<'_, StudioRuns>,
    run: String,
    step: String,
    value: GoOnWith,
) -> Result<BeforeStart, String> {
    runs.get(&app).before_go_on(&run, &step, &value)
}

/// Starts a new run from `step`, a row of `run`, which stays as it is. Answers with the new run's id.
#[tauri::command(async)]
pub fn go_on(
    app: AppHandle,
    runs: State<'_, StudioRuns>,
    run: String,
    step: String,
    value: GoOnWith,
    options: RunOptions,
) -> Result<String, String> {
    runs.get(&app).go_on(&run, &step, &value, &options)
}

/// The timeline of the run that the open one goes on in, if that is still there.
#[tauri::command(async)]
pub fn earlier_line(
    app: AppHandle,
    runs: State<'_, StudioRuns>,
    run: String,
) -> Result<Option<EarlierLine>, String> {
    runs.get(&app).earlier_line(&run)
}

/// What there is to try at `step`, a row of `run`.
#[tauri::command(async)]
pub fn try_step_of(
    app: AppHandle,
    runs: State<'_, StudioRuns>,
    run: String,
    step: String,
) -> Result<TryStep, String> {
    runs.get(&app).try_step_of(&run, &step)
}

/// The models to choose from for a try in `run`, for the runs of `document`, or, without both, for
/// the Studio's own default. It takes a moment: Ollama is asked.
#[tauri::command(async)]
pub fn models(
    app: AppHandle,
    studio: State<'_, Studio>,
    runs: State<'_, StudioRuns>,
    run: Option<String>,
    document: Option<String>,
) -> Result<ModelList, String> {
    let runs = runs.get(&app);
    match (run, document) {
        (Some(run), _) => runs.models_of_run(&run),
        (None, Some(document)) => {
            let (document, folder) = self::document(&studio, &document)?;
            runs.models(Some(&document), Some(&folder))
        }
        (None, None) => runs.models(None, studio.file.folder().as_deref()),
    }
}

/// What the coding agents on this computer have. They are asked once, which takes some seconds, or
/// `again`.
#[tauri::command(async)]
pub fn agent_models(
    app: AppHandle,
    runs: State<'_, StudioRuns>,
    again: bool,
) -> Result<Vec<ModelGroup>, String> {
    runs.get(&app).agent_models(again)
}

/// The model that a run of a document of the open folder would have now.
#[tauri::command(async)]
pub fn run_model(
    app: AppHandle,
    studio: State<'_, Studio>,
    runs: State<'_, StudioRuns>,
    document: String,
) -> Result<RunModel, String> {
    let (document, folder) = self::document(&studio, &document)?;
    runs.get(&app).run_model(&document, Some(&folder))
}

/// From now on the runs of a document have this model, and without one what the settings say.
/// Answers with what the next run has.
#[tauri::command(async)]
pub fn choose_model(
    app: AppHandle,
    studio: State<'_, Studio>,
    runs: State<'_, StudioRuns>,
    document: String,
    model: Option<NamedModel>,
) -> Result<ChosenModel, String> {
    let (document, folder) = self::document(&studio, &document)?;
    runs.get(&app).choose_model(&document, Some(&folder), model)
}

/// What there is to say and to ask before `step`, a row of `run`, is tried.
#[tauri::command(async)]
pub fn before_try(
    app: AppHandle,
    runs: State<'_, StudioRuns>,
    run: String,
    step: String,
    changed: TryWith,
) -> Result<BeforeStart, String> {
    runs.get(&app).before_try(&run, &step, &changed)
}

/// Tries `step`, a row of `run`. Answers with the try's id, and `RunNews` tells how it goes.
#[tauri::command(async)]
pub fn try_step(
    app: AppHandle,
    runs: State<'_, StudioRuns>,
    run: String,
    step: String,
    changed: TryWith,
    options: RunOptions,
) -> Result<String, String> {
    runs.get(&app).try_step(&run, &step, &changed, &options)
}

/// The tries of `run` that nobody has closed, the first one first.
#[tauri::command(async)]
pub fn tries(app: AppHandle, runs: State<'_, StudioRuns>, run: String) -> Vec<TryView> {
    runs.get(&app).tries(&run)
}

/// Asks a try to stop. The second time it ends at once.
#[tauri::command(async)]
pub fn stop_try(app: AppHandle, runs: State<'_, StudioRuns>, id: String) -> Result<(), String> {
    runs.get(&app).stop_try(&id)
}

/// Deletes a try. One that goes is stopped first.
#[tauri::command(async)]
pub fn close_try(app: AppHandle, runs: State<'_, StudioRuns>, id: String) -> Result<(), String> {
    runs.get(&app).close_try(&id)
}

/// The files of the open folder with what was tried at `step`, a row of `run`, in them. `open` is
/// what the page has in its editors. Nothing is written.
#[tauri::command(async)]
pub fn keep(
    app: AppHandle,
    studio: State<'_, Studio>,
    runs: State<'_, StudioRuns>,
    run: String,
    step: String,
    changed: TryWith,
    open: Vec<OpenText>,
) -> Result<Keep, String> {
    let folder = studio.file.folder().ok_or("No folder is open")?;
    runs.get(&app).keep(&run, &step, &changed, &folder, &open)
}

/// Every question to a person that is open on this computer. What changes in it is told.
#[tauri::command(async)]
pub fn questions(app: AppHandle, runs: State<'_, StudioRuns>) -> Questions {
    runs.get(&app).questions()
}

/// A question with its form, and what somebody has begun to write into it.
#[tauri::command(async)]
pub fn question(
    app: AppHandle,
    runs: State<'_, StudioRuns>,
    id: String,
) -> Result<OpenedQuestion, String> {
    runs.get(&app).question(&id)
}

/// Keeps what somebody writes, lets the countdown stand meanwhile, and says what is wrong with it.
#[tauri::command(async)]
pub fn write_answer(
    app: AppHandle,
    runs: State<'_, StudioRuns>,
    id: String,
    draft: Vec<FieldDraft>,
) -> Result<LookedAt, String> {
    runs.get(&app).write_answer(&id, &draft)
}

/// The countdown of a question goes on.
#[tauri::command(async)]
pub fn put_off(app: AppHandle, runs: State<'_, StudioRuns>, id: String) {
    runs.get(&app).put_off(&id);
}

/// Answers a question. It waits until the run has looked at the answer.
#[tauri::command(async)]
pub fn answer(
    app: AppHandle,
    runs: State<'_, StudioRuns>,
    id: String,
    draft: Vec<FieldDraft>,
) -> Result<AnswerSent, String> {
    runs.get(&app).answer(&id, &draft)
}

/// Why a question isn't open any more.
#[tauri::command(async)]
pub fn what_became_of(app: AppHandle, runs: State<'_, StudioRuns>, id: String) -> Became {
    runs.get(&app).what_became_of(&id)
}

/// Starts the paused run that the engine calls `run_id` again, which has its answers. Answers with the
/// new run's id once that has begun.
#[tauri::command(async)]
pub fn go_on_with(
    app: AppHandle,
    runs: State<'_, StudioRuns>,
    run_id: String,
) -> Result<String, String> {
    runs.get(&app).go_on_with(&run_id)
}

/// Removes a paused run with its questions. Nobody goes on with it any more.
#[tauri::command(async)]
pub fn forget_run(
    app: AppHandle,
    runs: State<'_, StudioRuns>,
    run_id: String,
) -> Result<(), String> {
    runs.get(&app).forget(&run_id)
}

/// Asks for a file or a folder as an answer to a question, with the system's own dialog. Answers with
/// its path from the folder that the run works in, and with nothing when the person changed their
/// mind.
#[tauri::command]
pub async fn choose_path(
    window: WebviewWindow,
    app: AppHandle,
    runs: State<'_, StudioRuns>,
    question: String,
    folder: bool,
) -> Result<Option<String>, String> {
    let works_in = runs.get(&app).works_in(&question)?;
    let dialog = rfd::AsyncFileDialog::new()
        .set_directory(&works_in)
        .set_parent(&window);
    let chosen = match folder {
        true => dialog.set_title("Choose a Folder").pick_folder().await,
        false => dialog.set_title("Choose a File").pick_file().await,
    };
    Ok(chosen.map(|chosen| questions::shown_from(&works_in, chosen.path())))
}

/// The form of a step of the open folder's document `path` that asks a person, as a run would show
/// it, with what is tried in it. Nothing is sent.
#[tauri::command(async)]
pub fn preview_form(
    studio: State<'_, Studio>,
    runs: State<'_, StudioRuns>,
    path: String,
    text: String,
    step: String,
    draft: Option<Vec<FieldDraft>>,
) -> Result<Option<FormPreview>, String> {
    let (document, _) = document(&studio, &path)?;
    let home = &runs.home;
    Ok(form_preview::preview(&document, &text, &step, draft, home))
}
