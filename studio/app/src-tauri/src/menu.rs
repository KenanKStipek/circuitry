//! The native menu. The page's table of commands says what is in it; the system's own entries
//! (copy and paste, hide, quit) are added here.

use serde::{Deserialize, Serialize};
use specta::Type;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem, Submenu, SubmenuBuilder};
use tauri::{AppHandle, Wry};
use tauri_specta::Event;

use crate::window;

/// Where a command is in the menu.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize, Type)]
#[serde(rename_all = "lowercase")]
pub enum MenuPlace {
    /// The app's own menu on macOS, and File elsewhere.
    App,
    File,
    View,
    Help,
}

#[derive(Debug, Clone, Deserialize, Type)]
pub struct MenuCommand {
    id: String,
    name: String,
    place: MenuPlace,
    /// Like `CmdOrCtrl+K`. Only keys with a modifier are given: a plain `t` in the menu would be
    /// taken away from every text field.
    accelerator: Option<String>,
}

/// The person chose a command in the native menu.
#[derive(Debug, Clone, Serialize, Deserialize, Type, Event)]
pub struct MenuChosen {
    pub id: String,
}

/// The system's own entry ends the app at once on macOS. This one asks about unsaved changes first.
const QUIT: &str = "quit";

pub fn chosen(app: &AppHandle, id: &str) {
    if id == QUIT {
        return window::quit(app);
    }
    // Fails only when no window is left to hear it.
    let _ = MenuChosen { id: id.to_string() }.emit(app);
}

pub fn set(app: &AppHandle, commands: &[MenuCommand]) -> tauri::Result<()> {
    let at = |place: MenuPlace| -> tauri::Result<Vec<MenuItem<Wry>>> {
        commands
            .iter()
            .filter(|command| command.place == place)
            .map(|command| {
                MenuItem::with_id(
                    app,
                    &command.id,
                    &command.name,
                    true,
                    command.accelerator.as_deref(),
                )
            })
            .collect()
    };
    let menu = Menu::new(app)?;
    let quit = match cfg!(target_os = "macos") {
        true => "Quit Circuitry Studio",
        false => "Quit",
    };
    let quit = MenuItem::with_id(app, QUIT, quit, true, Some("CmdOrCtrl+Q"))?;
    if cfg!(target_os = "macos") {
        let mut own = SubmenuBuilder::new(app, "Circuitry Studio")
            .about(None)
            .separator();
        for item in &at(MenuPlace::App)? {
            own = own.item(item);
        }
        let own = own
            .separator()
            .services()
            .separator()
            .hide()
            .hide_others()
            .show_all()
            .separator()
            .item(&quit)
            .build()?;
        menu.append(&own)?;
        menu.append(&with_items(app, "File", &at(MenuPlace::File)?)?)?;
    } else {
        let file = with_items(app, "File", &at(MenuPlace::File)?)?;
        file.append(&PredefinedMenuItem::separator(app)?)?;
        for item in &at(MenuPlace::App)? {
            file.append(item)?;
        }
        file.append(&PredefinedMenuItem::separator(app)?)?;
        file.append(&quit)?;
        menu.append(&file)?;
    }
    let edit = SubmenuBuilder::new(app, "Edit");
    // Undo and redo are only native on macOS; elsewhere the text fields' own keys do it.
    let edit = if cfg!(target_os = "macos") {
        edit.undo().redo().separator()
    } else {
        edit
    };
    menu.append(&edit.cut().copy().paste().select_all().build()?)?;
    menu.append(&with_items(app, "View", &at(MenuPlace::View)?)?)?;
    if cfg!(target_os = "macos") {
        let window = SubmenuBuilder::new(app, "Window")
            .minimize()
            .maximize()
            .separator()
            .close_window()
            .build()?;
        menu.append(&window)?;
    }
    menu.append(&with_items(app, "Help", &at(MenuPlace::Help)?)?)?;
    app.set_menu(menu)?;
    Ok(())
}

fn with_items(
    app: &AppHandle,
    title: &str,
    items: &[MenuItem<Wry>],
) -> tauri::Result<Submenu<Wry>> {
    let menu = Submenu::new(app, title, true)?;
    for item in items {
        menu.append(item)?;
    }
    Ok(menu)
}
