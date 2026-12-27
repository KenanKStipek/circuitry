//! What the page can ask for. A command takes no path from the page.

use std::path::PathBuf;

use serde::Serialize;
use specta::Type;
use studio_core::document::{self, Inspection};
use studio_core::settings::{Settings, SettingsFile, short_path};
use studio_core::themes::{self, Theme};
use tauri::{AppHandle, Manager, State, WebviewWindow};

use crate::menu::{self, MenuCommand};
use crate::window;

/// The app's own state.
pub struct Studio {
    home: PathBuf,
    pub file: SettingsFile,
    /// Started with `--smoke`: leave as soon as the page is ready.
    smoke: bool,
}

impl Studio {
    pub fn new(smoke: bool) -> Result<Self, String> {
        let home = std::env::home_dir().ok_or("Can't find your home folder")?;
        Ok(Studio {
            file: SettingsFile::in_home(&home),
            home,
            smoke,
        })
    }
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
    /// The folder that is open, with `~` for the home folder.
    folder: Option<String>,
}

#[tauri::command]
pub fn themes() -> Vec<Theme> {
    themes::all()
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
    window::follow_theme(&window, &settings);
    studio.file.save_settings(settings)
}

#[tauri::command]
pub fn app_info(studio: State<'_, Studio>) -> AppInfo {
    AppInfo {
        version: env!("CARGO_PKG_VERSION").to_string(),
        platform: if cfg!(target_os = "macos") {
            Platform::Macos
        } else if cfg!(target_os = "windows") {
            Platform::Windows
        } else {
            Platform::Linux
        },
        folder: studio
            .file
            .folder()
            .map(|folder| short_path(&folder, &studio.home)),
    }
}

/// Asks for a folder with the system's own dialog, and remembers it. Nothing in it is read or
/// run. Answers with its short path, or with nothing when the person changed their mind.
#[tauri::command]
pub async fn choose_folder(
    window: WebviewWindow,
    studio: State<'_, Studio>,
) -> Result<Option<String>, String> {
    let mut dialog = rfd::AsyncFileDialog::new()
        .set_title("Open a Folder")
        .set_parent(&window);
    if let Some(folder) = studio.file.folder() {
        dialog = dialog.set_directory(folder);
    }
    let Some(chosen) = dialog.pick_folder().await else {
        return Ok(None);
    };
    studio.file.save_folder(chosen.path())?;
    Ok(Some(short_path(chosen.path(), &studio.home)))
}

/// What is in a document's text: its steps, inputs and problems. It runs nothing and reads no file.
#[tauri::command(async)]
pub fn inspect(text: String) -> Inspection {
    document::inspect(&text)
}

/// The page's commands become the native menu.
#[tauri::command]
pub fn set_menu(app: AppHandle, commands: Vec<MenuCommand>) -> Result<(), String> {
    menu::set(&app, &commands).map_err(|error| format!("Can't make the menu: {error}"))
}

/// The page is drawn and can be used.
#[tauri::command]
pub fn page_ready(app: AppHandle) {
    if app.state::<Studio>().smoke {
        println!("the page is ready");
        app.exit(0);
    }
}
