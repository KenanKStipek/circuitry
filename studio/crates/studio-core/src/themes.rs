//! The themes that the page can show. Every colour in the Studio is one of these roles, or a mix
//! of two of them.

use serde::Serialize;
use specta::Type;

use crate::palettes::{BUILTIN, Palette};
use crate::settings::Settings;

/// One theme, as the page gets it: its colours are `#rrggbb`, under osi's names for the roles.
#[derive(Debug, Clone, PartialEq, Serialize, Type)]
pub struct Theme {
    /// What settings and osi's `--theme` call it, like `catppuccin-mocha`.
    pub name: String,
    /// The same for people: `Catppuccin Mocha`.
    pub title: String,
    /// Whether it belongs to the system's dark appearance: its background is darker than its text.
    pub dark: bool,
    pub colors: Colors,
}

/// A role is what a colour is for, never which colour it is.
#[derive(Debug, Clone, PartialEq, Serialize, Type)]
pub struct Colors {
    pub background: String,
    pub bg_inset: String,
    pub bg_surface: String,
    pub selection_bg: String,
    pub selection_fg: String,
    pub text: String,
    pub fg_muted: String,
    pub dim: String,
    pub border: String,
    pub border_focused: String,
    pub accent_primary: String,
    pub accent_secondary: String,
    pub status_done: String,
    pub status_info: String,
    pub warning: String,
    pub error: String,
}

/// The theme that osi's screens were designed in. It stands in for one that isn't there.
pub const DEFAULT_DARK: &str = "catppuccin-mocha";
pub const DEFAULT_LIGHT: &str = "catppuccin-latte";

/// Every theme there is, in the order in which they are listed.
pub fn all() -> Vec<Theme> {
    BUILTIN.iter().map(Theme::from).collect()
}

/// The theme that the page shows with these settings (`shownTheme` in the page's `studio.ts`).
pub fn shown(settings: &Settings, system_dark: bool) -> Theme {
    let name = match (settings.follow_system, system_dark) {
        (false, _) => &settings.theme,
        (true, true) => &settings.dark_theme,
        (true, false) => &settings.light_theme,
    };
    let named = |name: &str| BUILTIN.iter().find(|palette| palette.name == name);
    named(name)
        .or_else(|| named(DEFAULT_DARK))
        .map(Theme::from)
        .expect("the default theme is one of the built-in ones")
}

impl From<&Palette> for Theme {
    fn from(palette: &Palette) -> Self {
        Theme {
            name: palette.name.to_string(),
            title: title(palette.name),
            dark: lightness(palette.background) < lightness(palette.text),
            colors: Colors {
                background: palette.background.to_string(),
                bg_inset: palette.bg_inset.to_string(),
                bg_surface: palette.bg_surface.to_string(),
                selection_bg: palette.selection_bg.to_string(),
                selection_fg: palette.selection_fg.to_string(),
                text: palette.text.to_string(),
                fg_muted: palette.fg_muted.to_string(),
                dim: palette.dim.to_string(),
                border: palette.border.to_string(),
                border_focused: palette.border_focused.to_string(),
                accent_primary: palette.accent_primary.to_string(),
                accent_secondary: palette.accent_secondary.to_string(),
                status_done: palette.status_done.to_string(),
                status_info: palette.status_info.to_string(),
                warning: palette.warning.to_string(),
                error: palette.error.to_string(),
            },
        }
    }
}

/// `catppuccin-mocha` as a title: `Catppuccin Mocha`.
fn title(name: &str) -> String {
    let word = |word: &str| {
        let mut letters = word.chars();
        match letters.next() {
            Some(first) => first.to_uppercase().chain(letters).collect::<String>(),
            None => String::new(),
        }
    };
    name.split('-').map(word).collect::<Vec<_>>().join(" ")
}

/// `#rrggbb` as its three parts.
pub fn rgb(hex: &str) -> (u8, u8, u8) {
    let part = |from: usize| {
        hex.get(from..from + 2)
            .and_then(|two| u8::from_str_radix(two, 16).ok())
            .unwrap_or(0)
    };
    (part(1), part(3), part(5))
}

/// How light a colour looks, from 0 to 1 (the weights of Rec. 709).
fn lightness(hex: &str) -> f64 {
    let (r, g, b) = rgb(hex);
    (0.2126 * f64::from(r) + 0.7152 * f64::from(g) + 0.0722 * f64::from(b)) / 255.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn there_are_ten_and_three_are_light() {
        let light: Vec<_> = all()
            .into_iter()
            .filter(|theme| !theme.dark)
            .map(|theme| theme.name)
            .collect();
        assert_eq!(all().len(), 10);
        assert_eq!(
            light,
            ["solarized-light", "gruvbox-light", "catppuccin-latte"]
        );
    }

    #[test]
    fn a_title_is_in_title_case() {
        assert_eq!(title("one-dark"), "One Dark");
        assert_eq!(title("dracula"), "Dracula");
    }

    #[test]
    fn the_defaults_exist_and_fit_their_appearance() {
        let find = |name: &str| all().into_iter().find(|theme| theme.name == name).unwrap();
        assert!(find(DEFAULT_DARK).dark);
        assert!(!find(DEFAULT_LIGHT).dark);
    }

    #[test]
    fn the_theme_shown_is_the_chosen_one_or_the_one_for_the_system() {
        let mut settings = Settings {
            theme: "nord".into(),
            ..Settings::default()
        };
        assert_eq!(shown(&settings, false).name, "nord");
        settings.follow_system = true;
        assert_eq!(shown(&settings, false).name, DEFAULT_LIGHT);
        assert_eq!(shown(&settings, true).name, DEFAULT_DARK);
    }

    #[test]
    fn a_theme_that_is_not_there_is_shown_as_the_default_one() {
        let mut settings = Settings {
            theme: "gone".into(),
            light_theme: "gone".into(),
            ..Settings::default()
        };
        assert_eq!(shown(&settings, true).name, "catppuccin-mocha");
        settings.follow_system = true;
        assert_eq!(shown(&settings, false).name, "catppuccin-mocha");
    }

    #[test]
    fn every_colour_is_six_hex_digits() {
        for theme in all() {
            let colors = serde_json::to_value(&theme.colors).unwrap();
            for (role, value) in colors.as_object().unwrap() {
                let hex = value.as_str().unwrap();
                let digits = hex.strip_prefix('#').unwrap_or_default();
                assert!(
                    digits.len() == 6 && digits.chars().all(|c| c.is_ascii_hexdigit()),
                    "{} {role}: {hex}",
                    theme.name
                );
            }
        }
    }

    /// The page's tests and `pnpm dev` run without this crate, on a copy of what it answers.
    /// `UPDATE_RECORDED=1 cargo test -p studio-core` writes it again.
    #[test]
    fn the_pages_recorded_themes_are_these() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../app/src/core/recorded-themes.json"
        );
        let now = serde_json::to_string_pretty(&all()).unwrap() + "\n";
        if std::env::var_os("UPDATE_RECORDED").is_some() {
            std::fs::write(path, &now).unwrap();
        }
        let recorded = std::fs::read_to_string(path).unwrap_or_default();
        assert_eq!(recorded.replace("\r\n", "\n"), now);
    }
}
