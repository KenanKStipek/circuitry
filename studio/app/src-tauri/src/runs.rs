//! The commands for the engines and the runs, and the one event that tells of them. The page names a
//! document by its path in the open folder, and a run by its id.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use serde::Serialize;
use specta::Type;
use studio_core::own_electricity::{self, ElectricityReport, OlderElectricity};
use studio_core::places::Places;
use studio_core::run_detail::{StepDetail, ValueDetail, Values};
use studio_core::run_reader::Computer;
use studio_core::run_view::LocalZone;
use studio_core::runs::{Engines, News, RunInput, RunOptions, Runs};
use studio_core::settings::SettingsFile;
use studio_core::shell;
use tauri::{AppHandle, State, WebviewWindow};
use tauri_specta::Event;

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
            Runs::new(computer, settings, LocalZone, move |news| {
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

/// The file that the page means with *name*, in the open *folder*.
fn document(folder: &Path, name: &str) -> Result<PathBuf, String> {
    let refused = || format!("“{name}” isn’t a document in this folder");
    let folder = folder.canonicalize().map_err(|_| refused())?;
    let path = folder.join(name);
    // A link may lead out of the folder: where it leads has to be inside.
    let is_inside = path
        .canonicalize()
        .is_ok_and(|path| path.starts_with(&folder) && path.is_file());
    if is_inside { Ok(path) } else { Err(refused()) }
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
    let folder = studio.file.folder().ok_or("No folder is open")?;
    let document = self::document(&folder, &document)?;
    runs.get(&app)
        .start(&document, Some(&folder), &inputs, &options)
}

/// Asks a run that the Studio started to stop. The second time it ends at once.
#[tauri::command(async)]
pub fn stop_run(app: AppHandle, runs: State<'_, StudioRuns>, id: String) -> Result<(), String> {
    runs.get(&app).stop(&id)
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

/// Everything that the open run has written.
#[tauri::command(async)]
pub fn run_values(
    app: AppHandle,
    runs: State<'_, StudioRuns>,
    run: String,
) -> Result<Values, String> {
    runs.get(&app).values(&run)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_document_is_a_file_in_the_open_folder() {
        let outside = tempfile::tempdir().unwrap();
        let folder = outside.path().join("project");
        std::fs::create_dir_all(folder.join("flows")).unwrap();
        for file in ["secret.yml", "project/a.yml", "project/flows/b.yml"] {
            std::fs::write(outside.path().join(file), "effects: []").unwrap();
        }
        let whole = folder.canonicalize().unwrap();
        assert_eq!(document(&folder, "a.yml"), Ok(whole.join("a.yml")));
        assert!(document(&folder, "flows/b.yml").is_ok());
        let secret = outside.path().join("secret.yml");
        for name in [
            "../secret.yml",
            "flows",
            "c.yml",
            "",
            secret.to_str().unwrap(),
        ] {
            assert!(document(&folder, name).is_err(), "{name}");
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&secret, folder.join("link.yml")).unwrap();
            assert!(document(&folder, "link.yml").is_err());
        }
    }
}
