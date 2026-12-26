//! The one window.

use std::time::Duration;

use studio_core::settings::Settings;
use studio_core::themes;
use tauri::window::Color;
use tauri::{App, AppHandle, Manager, Url, WebviewWindow, WebviewWindowBuilder};

use crate::commands::Studio;

/// Opens the window that `tauri.conf.json` describes. macOS draws its buttons over the page's top
/// bar, which leaves room for them. Windows and Linux keep the system's own title bar: people
/// know its buttons, its menus and its snapping, and an imitation gets some of it wrong.
pub fn open(app: &App) -> Result<(), Box<dyn std::error::Error>> {
    let settings = app.state::<Studio>().file.settings();
    let config = app.config().app.windows.first().ok_or("no window")?;
    let mut builder =
        WebviewWindowBuilder::from_config(app.handle(), config)?.on_navigation(is_the_page);
    // Until the page is drawn, the window has its colour.
    if let Some(theme) = themes::all().iter().find(|t| t.name == settings.theme) {
        let (r, g, b) = themes::rgb(&theme.colors.background);
        builder = builder.background_color(Color(r, g, b, 255));
    }
    #[cfg(target_os = "macos")]
    {
        // In the middle of the top bar, which is 46 pixels high (styles.css).
        builder = builder
            .title_bar_style(tauri::TitleBarStyle::Overlay)
            .hidden_title(true)
            .traffic_light_position(tauri::LogicalPosition::new(16.0, 25.0));
    }
    let window = builder.build()?;
    follow_theme(&window, &settings);
    Ok(())
}

/// The window's own parts (its title bar, its menus) are light or dark like the theme. When the
/// system's appearance is followed, the window has it by itself, and the page hears of a change.
pub fn follow_theme(window: &WebviewWindow, settings: &Settings) {
    let appearance = themes::all()
        .iter()
        .find(|theme| theme.name == settings.theme && !settings.follow_system)
        .map(|theme| match theme.dark {
            true => tauri::Theme::Dark,
            false => tauri::Theme::Light,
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
