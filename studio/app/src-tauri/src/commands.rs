//! What the page can ask for. It names a file by its path in the open folder, and a folder only if it
//! was opened before.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

use serde::Serialize;
use specta::Type;
use studio_core::document::{self, Inspection};
use studio_core::examples::{self, Example};
use studio_core::files::{self, FileText, Version, Written};
use studio_core::project::{Folder, Look, OpenFile, Project, Runtime, config_runtime};
use studio_core::settings::{Settings, SettingsFile, short_path};
use studio_core::themes::{DraftTheme, DrawnTheme, SavedTheme, Theme, Themes, ThemesFolder};
use studio_core::vocabulary::{self, Key};
use tauri::{AppHandle, Manager, State, WebviewWindow};

use crate::menu::{self, MenuCommand};
use crate::runs::{self, StudioRuns};
use crate::window;

/// The app's own state.
pub struct Studio {
    home: PathBuf,
    pub file: SettingsFile,
    themes: ThemesFolder,
    /// The themes that the page has.
    sent_themes: Mutex<Option<Themes>>,
    /// The folder that is open.
    project: Mutex<Option<Project>>,
    /// The page has changes that aren't saved, and is asked before the app ends.
    unsaved: AtomicBool,
    /// Started with `--smoke`: leave as soon as the page is ready.
    smoke: bool,
}

impl Studio {
    pub fn new(smoke: bool) -> Result<Self, String> {
        let home = std::env::home_dir().ok_or("Can't find your home folder")?;
        Ok(Studio {
            file: SettingsFile::in_home(&home),
            themes: ThemesFolder::in_home(&home),
            sent_themes: Mutex::new(None),
            home,
            project: Mutex::new(None),
            unsaved: AtomicBool::new(false),
            smoke,
        })
    }

    pub fn home(&self) -> &Path {
        &self.home
    }

    pub fn has_unsaved(&self) -> bool {
        self.unsaved.load(Ordering::Relaxed)
    }

    /// Every theme, as it is on the disk now.
    pub fn all_themes(&self) -> Vec<Theme> {
        self.themes.load().themes
    }

    /// The themes for the page, and whether it has others.
    fn send_themes(&self) -> (Themes, bool) {
        // The disk is read while this is held, so that what was read before never comes after.
        let mut sent = self
            .sent_themes
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let now = self.themes.load();
        let is_new = sent.as_ref() != Some(&now);
        *sent = Some(now.clone());
        (now, is_new)
    }

    fn project(&self) -> MutexGuard<'_, Option<Project>> {
        // A panic while a folder was looked at leaves nothing half done in it.
        self.project.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Does something with the open folder.
    fn in_project<T>(
        &self,
        act: impl FnOnce(&mut Project) -> Result<T, String>,
    ) -> Result<T, String> {
        act(self.project().as_mut().ok_or("No folder is open")?)
    }

    /// The open folder, for a document in it, and the `runtime:` of the config that it would run with.
    fn around(&self, document: &str) -> Result<(PathBuf, Option<Runtime>), String> {
        // The folder isn't held longer than that: a check can take longer than a look.
        let root = self.in_project(|project| Ok(project.root().to_path_buf()))?;
        files::locate(&root, document)?;
        let runtime = config_runtime(&root, &self.home);
        Ok((root, runtime))
    }

    fn open(&self, path: &Path) -> Result<OpenedFolder, String> {
        let project = Project::open(path)?;
        let opened = OpenedFolder {
            path: short_path(path, &self.home),
            folder: project.folder().clone(),
        };
        self.file.save_folder(path)?;
        *self.project() = Some(project);
        Ok(opened)
    }
}

#[derive(Serialize, Type)]
pub struct OpenedFolder {
    /// With `~` for the home folder.
    path: String,
    folder: Folder,
}

/// Which system it is, for its keys and its window buttons.
#[derive(Serialize, Type)]
#[serde(rename_all = "lowercase")]
pub enum Platform {
    Macos,
    Windows,
    Linux,
}

#[derive(Serialize, Type)]
pub struct AppInfo {
    version: String,
    platform: Platform,
}

#[tauri::command(async)]
pub fn themes(studio: State<'_, Studio>) -> Themes {
    studio.send_themes().0
}

#[tauri::command]
pub fn settings(studio: State<'_, Studio>) -> Settings {
    studio.file.settings()
}

#[tauri::command]
pub fn save_settings(
    window: WebviewWindow,
    studio: State<'_, Studio>,
    settings: Settings,
) -> Result<(), String> {
    window::follow_theme(&window, &settings, &studio.all_themes());
    studio.file.save_settings(settings)
}

#[tauri::command]
pub fn app_info() -> AppInfo {
    AppInfo {
        version: env!("CARGO_PKG_VERSION").to_string(),
        platform: if cfg!(target_os = "macos") {
            Platform::Macos
        } else if cfg!(target_os = "windows") {
            Platform::Windows
        } else {
            Platform::Linux
        },
    }
}

/// Asks for a folder with the system's own dialog, opens it and remembers it. Nothing in it is run.
/// Answers with nothing when the person changed their mind.
#[tauri::command]
pub async fn choose_folder(
    window: WebviewWindow,
    studio: State<'_, Studio>,
) -> Result<Option<OpenedFolder>, String> {
    let mut dialog = rfd::AsyncFileDialog::new()
        .set_title("Open a Folder")
        .set_parent(&window);
    if let Some(folder) = studio.file.folder() {
        dialog = dialog.set_directory(folder);
    }
    let Some(chosen) = dialog.pick_folder().await else {
        return Ok(None);
    };
    studio.open(chosen.path()).map(Some)
}

/// Opens the folder again that was open at the last end, if it is still there.
#[tauri::command(async)]
pub fn open_last_folder(studio: State<'_, Studio>) -> Result<Option<OpenedFolder>, String> {
    studio
        .file
        .folder()
        .map(|folder| studio.open(&folder))
        .transpose()
}

/// The folders opened lately, the last one first.
#[tauri::command]
pub fn recent_folders(studio: State<'_, Studio>) -> Vec<String> {
    let folders = studio.file.folders();
    folders
        .iter()
        .map(|folder| short_path(folder, &studio.home))
        .collect()
}

/// Opens one of `recent_folders`, by the path that it has there.
#[tauri::command(async)]
pub fn open_recent_folder(studio: State<'_, Studio>, path: String) -> Result<OpenedFolder, String> {
    let mut folders = studio.file.folders().into_iter();
    let folder = folders.find(|folder| short_path(folder, &studio.home) == path);
    studio.open(&folder.ok_or_else(|| format!("The folder {path} is gone"))?)
}

/// A document that was opened lately.
#[derive(Serialize, Type)]
pub struct RecentDocument {
    /// Its path in its folder.
    path: String,
    /// One of `recent_folders`.
    folder: String,
    folder_name: String,
}

/// The documents opened lately, the last one first.
#[tauri::command(async)]
pub fn recent_documents(studio: State<'_, Studio>) -> Vec<RecentDocument> {
    let documents = studio.file.documents().into_iter();
    let documents = documents.map(|document| RecentDocument {
        folder: short_path(&document.folder, &studio.home),
        folder_name: match document.folder.file_name() {
            Some(name) => name.to_string_lossy().into_owned(),
            None => document.folder.to_string_lossy().into_owned(),
        },
        path: document.path,
    });
    documents.collect()
}

/// Somebody opened a document of the open folder, so it is one of `recent_documents`.
#[tauri::command(async)]
pub fn remember_document(studio: State<'_, Studio>, path: String) -> Result<(), String> {
    let folder = studio.file.folder().ok_or("No folder is open")?;
    studio.file.save_document(&folder, &path)
}

/// What changed on the disk: in the folder, and in the files that are open.
#[tauri::command(async)]
pub fn look(studio: State<'_, Studio>, open: Vec<OpenFile>) -> Result<Look, String> {
    studio.in_project(|project| Ok(project.look(&open)))
}

#[tauri::command(async)]
pub fn read_file(studio: State<'_, Studio>, path: String) -> Result<FileText, String> {
    studio.in_project(|project| project.read(&path))
}

/// Writes a file if it still is what the page has seen; without `seen`, if there is none.
#[tauri::command(async)]
pub fn write_file(
    studio: State<'_, Studio>,
    path: String,
    text: String,
    seen: Option<Version>,
) -> Result<Written, String> {
    studio.in_project(|project| project.write(&path, &text, seen.as_ref()))
}

/// Makes a new document, empty or from an example. Answers with its path in the folder.
#[tauri::command(async)]
pub fn create_document(
    studio: State<'_, Studio>,
    path: String,
    example: Option<String>,
) -> Result<String, String> {
    studio.in_project(|project| project.create(&path, example.as_deref()))
}

/// What a new document can start from.
#[tauri::command]
pub fn document_examples() -> Vec<Example> {
    examples::all()
}

/// The keys that a document can have.
#[tauri::command]
pub fn vocabulary() -> BTreeMap<String, Vec<Key>> {
    vocabulary::vocabulary()
}

/// The full check of a document's text, with what needs the disk: the files it names. It runs nothing.
#[tauri::command(async)]
pub fn check_document(
    studio: State<'_, Studio>,
    path: String,
    text: String,
) -> Result<Inspection, String> {
    let (root, runtime) = studio.around(&path)?;
    Ok(document::check(&root, &path, &text, runtime))
}

/// What is in a document's text: its steps, inputs and problems. It runs nothing, and reads no file but
/// the config.
#[tauri::command(async)]
pub fn inspect(
    studio: State<'_, Studio>,
    path: String,
    text: String,
) -> Result<Inspection, String> {
    let (root, runtime) = studio.around(&path)?;
    Ok(document::inspect(&root, &path, &text, runtime))
}

/// The page's commands become the native menu.
#[tauri::command]
pub fn set_menu(app: AppHandle, commands: Vec<MenuCommand>) -> Result<(), String> {
    menu::set(&app, &commands).map_err(|error| format!("Can't make the menu: {error}"))
}

/// Whether something isn't saved. While that is so, the page is asked before the window closes.
#[tauri::command]
pub fn set_unsaved(studio: State<'_, Studio>, unsaved: bool) {
    studio.unsaved.store(unsaved, Ordering::Relaxed);
}

/// Ends the app. The page calls it once it has been asked, and the person has answered.
#[tauri::command]
pub fn leave(app: AppHandle, studio: State<'_, Studio>) {
    studio.unsaved.store(false, Ordering::Relaxed);
    app.exit(0);
}

/// Opens a link of a text that a model wrote, by a click on it, in the system's browser.
#[tauri::command]
pub async fn open_link(url: String) -> Result<(), String> {
    if !is_web_address(&url) {
        return Err(format!("Only a web address can be opened, not {url}"));
    }
    open::that_detached(&url).map_err(|error| format!("The browser can't be opened: {error}"))
}

/// Anything else, such as `file:` or the address of another app, could start a program.
pub fn is_web_address(url: &str) -> bool {
    let rest = ["https://", "http://"].iter().find_map(|scheme| {
        let start = url.get(..scheme.len())?;
        start
            .eq_ignore_ascii_case(scheme)
            .then(|| &url[scheme.len()..])
    });
    let is_plain = !url
        .contains(|sign: char| sign.is_control() || sign.is_whitespace() || "\"<>`".contains(sign));
    is_plain && rest.is_some_and(|rest| !rest.is_empty() && !rest.starts_with('/'))
}

/// The page is drawn and can be used.
#[tauri::command(async)]
pub fn page_ready(app: AppHandle, runs: State<'_, StudioRuns>) {
    if app.state::<Studio>().smoke {
        println!("the page is ready");
        let told = runs::print(runs::look_for_electricity(app.clone(), runs));
        if let Err(problem) = &told {
            eprintln!("{problem}");
        }
        app.exit(i32::from(told.is_err()));
    }
}

/// The themes, if one of the person's own files changed since the page got them.
#[tauri::command(async)]
pub fn look_at_themes(window: WebviewWindow, studio: State<'_, Studio>) -> Option<Themes> {
    let (themes, is_new) = studio.send_themes();
    if is_new {
        window::follow_theme(&window, &studio.file.settings(), &themes.themes);
    }
    is_new.then_some(themes)
}

/// How a theme of the person's own looks while they change it. Nothing is written.
#[tauri::command(async)]
pub fn draw_theme(studio: State<'_, Studio>, draft: DraftTheme) -> Result<DrawnTheme, String> {
    studio.themes.draw(&draft)
}

#[tauri::command(async)]
pub fn create_theme(studio: State<'_, Studio>, draft: DraftTheme) -> Result<Themes, String> {
    studio.themes.create(&draft)?;
    Ok(studio.send_themes().0)
}

/// Writes a theme if its file still is what the page has seen; without `seen`, if there is none.
#[tauri::command(async)]
pub fn save_theme(
    window: WebviewWindow,
    studio: State<'_, Studio>,
    draft: DraftTheme,
    seen: Option<Version>,
) -> Result<SavedTheme, String> {
    let saved = studio.themes.save(&draft, seen.as_ref())?;
    let (themes, _) = studio.send_themes();
    window::follow_theme(&window, &studio.file.settings(), &themes.themes);
    Ok(SavedTheme { saved, themes })
}

#[tauri::command(async)]
pub fn rename_theme(studio: State<'_, Studio>, name: String, to: String) -> Result<Themes, String> {
    studio.themes.rename(&name, &to)?;
    Ok(studio.send_themes().0)
}

/// Moves a theme's file to the system's trash.
#[tauri::command(async)]
pub fn delete_theme(studio: State<'_, Studio>, name: String) -> Result<Themes, String> {
    studio.themes.delete(&name)?;
    Ok(studio.send_themes().0)
}
