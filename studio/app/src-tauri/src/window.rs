//! The one window.

use std::time::Duration;

use serde::{Deserialize, Serialize};
use specta::Type;
use studio_core::settings::Settings;
use studio_core::themes;
use tauri::window::Color;
use tauri::{App, AppHandle, Manager, Theme, Url, WebviewWindow, WebviewWindowBuilder};
use tauri_plugin_window_state::{StateFlags, WindowExt};
use tauri_specta::Event;

use crate::commands::Studio;
use crate::runs::StudioRuns;

/// Opens the window that `tauri.conf.json` describes. macOS draws its buttons over the page's top
/// bar, which leaves room for them. Windows and Linux keep the system's own title bar: people
/// know its buttons, its menus and its snapping, and an imitation gets some of it wrong.
pub fn open(app: &App, smoke: bool) -> Result<(), Box<dyn std::error::Error>> {
    let studio = app.state::<Studio>();
    let (settings, all) = (studio.file.settings(), studio.all_themes());
    let config = app.config().app.windows.first().ok_or("no window")?;
    let builder = WebviewWindowBuilder::from_config(app.handle(), config)?
        .on_navigation(is_the_page)
        .visible(false);
    // In the middle of the top bar, which is 46 pixels high (styles.css).
    #[cfg(target_os = "macos")]
    let builder = builder
        .title_bar_style(tauri::TitleBarStyle::Overlay)
        .hidden_title(true)
        .traffic_light_position(tauri::LogicalPosition::new(16.0, 25.0));
    let window = builder.build()?;
    follow_theme(&window, &settings, &all);
    // Until the page is drawn, the window has its colour. Only a window knows whether the system
    // is dark, so it's shown after that.
    let system_dark = settings.follow_system && window.theme()? == Theme::Dark;
    let (r, g, b) = themes::rgb(
        &themes::shown(&all, &settings, system_dark)
            .colors
            .background,
    );
    window.set_background_color(Some(Color(r, g, b, 255)))?;
    window.show()?;
    if !smoke {
        // A size and a place that can't be restored aren't worth failing for.
        let _ = window.restore_state(StateFlags::all());
    }
    Ok(())
}

/// The window's own parts (its title bar, its menus) are light or dark like the theme. When the
/// system's appearance is followed, the window has it by itself, and the page hears of a change.
pub fn follow_theme(window: &WebviewWindow, settings: &Settings, all: &[themes::Theme]) {
    let appearance =
        (!settings.follow_system).then(|| match themes::shown(all, settings, false).dark {
            true => Theme::Dark,
            false => Theme::Light,
        });
    // Not every Linux desktop can do it, and nothing depends on it.
    let _ = window.set_theme(appearance);
}

/// The window shows the page and nothing else: a link in it can't lead anywhere.
fn is_the_page(url: &Url) -> bool {
    url.scheme() == "tauri"
        || url.host_str() == Some("tauri.localhost")
        || (cfg!(debug_assertions) && url.host_str() == Some("localhost"))
}

/// The window should close, or the app quit, while the page has changes that aren't saved or a run
/// or a try goes. The page asks the person, and calls `leave`.
#[derive(Debug, Clone, Serialize, Deserialize, Type, Event)]
pub struct LeaveAsked {
    /// The runs that the Studio started and that go, when the app quits. A window that is closed
    /// leaves them going, and doesn't say so.
    runs: Vec<String>,
    /// The same of the tries.
    tries: Vec<String>,
}

/// Asks the page before its unsaved changes are lost. Without any, nothing is asked.
pub fn asks_the_page(app: &AppHandle) -> bool {
    let asked = LeaveAsked {
        runs: Vec::new(),
        tries: Vec::new(),
    };
    app.state::<Studio>().has_unsaved() && asked.emit(app).is_ok()
}

/// Quitting asks for the runs and the tries that go, too.
pub fn quit(app: &AppHandle) {
    let studio_runs = app.state::<StudioRuns>();
    let (runs, tries) = (studio_runs.going(), studio_runs.going_tries());
    let asks = app.state::<Studio>().has_unsaved() || !runs.is_empty() || !tries.is_empty();
    if !asks || (LeaveAsked { runs, tries }).emit(app).is_err() {
        app.exit(0);
    }
}

pub fn bring_to_front(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        // Each fails only when the window is going away.
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
}

/// `--smoke` ends when the page says that it is ready, or here.
pub fn give_up_when_the_page_never_comes() {
    std::thread::spawn(|| {
        std::thread::sleep(Duration::from_secs(60));
        eprintln!("the page wasn't ready within 60 seconds");
        std::process::exit(1);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_page_can_be_shown() {
        let shown = |url: &str| is_the_page(&Url::parse(url).unwrap());
        assert!(shown("tauri://localhost/"));
        assert!(shown("http://tauri.localhost/"));
        assert!(!shown("https://example.com/"));
        assert!(!shown("https://tauri.localhost.example.com/"));
        assert!(!shown("file:///etc/passwd"));
    }
}
