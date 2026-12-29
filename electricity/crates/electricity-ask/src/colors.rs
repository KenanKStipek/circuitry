//! The names of the styles of a drawn form as a terminal has them (`ask/screen.py`).

use crate::drawn::{Line, Style};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Palette {
    BoldOnly,
    /// The terminal's own colours, which fit its background.
    Sixteen,
    OnDark,
    OnLight,
}

/// How a form is written on a terminal.
#[derive(Debug, Clone)]
pub struct Colors {
    palette: Palette,
    /// Whether more could be drawn if the background were known.
    pub asks_for_background: bool,
}

struct All {
    accent: &'static str,
    key: &'static str,
    dim: &'static str,
    done: &'static str,
    error: &'static str,
    on_accent: &'static str,
    field: &'static str,
    caret: &'static str,
}

const ON_DARK: All = All {
    accent: "203;166;247",
    key: "137;180;250",
    dim: "140;145;168",
    done: "166;227;161",
    error: "243;139;168",
    on_accent: "30;30;46",
    field: "49;50;68",
    caret: "245;224;220",
};
const ON_LIGHT: All = All {
    accent: "136;57;239",
    key: "30;102;245",
    dim: "99;103;125",
    done: "47;122;31",
    error: "210;15;57",
    on_accent: "255;255;255",
    field: "220;224;232",
    caret: "76;79;105",
};

impl Colors {
    /// *environ* gives the variables of the environment.
    pub fn new(environ: impl Fn(&str) -> Option<String>) -> Self {
        let has_none = environ("NO_COLOR").is_some_and(|it| !it.is_empty());
        let depth = environ("COLORTERM").unwrap_or_default().to_lowercase();
        Colors {
            palette: match has_none {
                true => Palette::BoldOnly,
                false => Palette::Sixteen,
            },
            asks_for_background: !has_none && matches!(depth.as_str(), "truecolor" | "24bit"),
        }
    }

    /// *background* is `rgb:1e1e/1e1e/2e2e`.
    pub fn on(&mut self, background: &str) {
        let parts = background.strip_prefix("rgb:").unwrap_or(background);
        let parts: Option<Vec<f64>> = parts.split('/').map(part_of).collect();
        let Some([red, green, blue]) = parts.as_deref() else {
            return;
        };
        if self.asks_for_background {
            let is_light = 0.2126 * red + 0.7152 * green + 0.0722 * blue > 0.5;
            self.palette = match is_light {
                true => Palette::OnLight,
                false => Palette::OnDark,
            };
        }
    }

    pub fn of(&self, line: &Line) -> String {
        let shown = line.iter().map(|(text, style)| match self.code(*style) {
            Some(code) => format!("\x1b[{code}m{text}\x1b[0m"),
            None => text.clone(),
        });
        shown.collect()
    }

    fn code(&self, style: Style) -> Option<String> {
        let code = match self.palette {
            Palette::OnDark => return of_all(&ON_DARK, style),
            Palette::OnLight => return of_all(&ON_LIGHT, style),
            Palette::BoldOnly => match style {
                Style::Accent | Style::Key | Style::Bold | Style::Error => "1",
                Style::Dim => "2",
                Style::Chosen => "1;7",
                Style::Field => "4",
                Style::Caret => "7",
                Style::Plain | Style::Rule | Style::Done => return None,
            },
            Palette::Sixteen => match style {
                Style::Accent => "1;35",
                Style::Rule => "35",
                Style::Key => "1;34",
                Style::Dim => "2",
                Style::Bold => "1",
                Style::Done => "32",
                Style::Error => "31",
                Style::Chosen => "1;7;35",
                Style::Field => "4",
                Style::Caret => "7",
                Style::Plain => return None,
            },
        };
        Some(code.to_string())
    }
}

fn of_all(all: &All, style: Style) -> Option<String> {
    Some(match style {
        Style::Plain => return None,
        Style::Accent => format!("1;38;2;{}", all.accent),
        Style::Rule => format!("38;2;{}", all.accent),
        Style::Key => format!("1;38;2;{}", all.key),
        Style::Dim => format!("38;2;{}", all.dim),
        Style::Bold => "1".to_string(),
        Style::Done => format!("38;2;{}", all.done),
        Style::Error => format!("38;2;{}", all.error),
        Style::Chosen => format!("1;38;2;{};48;2;{}", all.on_accent, all.accent),
        Style::Field => format!("48;2;{}", all.field),
        Style::Caret => format!("38;2;{};48;2;{}", all.on_accent, all.caret),
    })
}

/// From 0 to 1, whichever number of digits it has.
fn part_of(hex: &str) -> Option<f64> {
    let digits = i32::try_from(hex.len())
        .ok()
        .filter(|it| (1..=8).contains(it))?;
    let part = u32::from_str_radix(hex, 16).ok()?;
    Some(f64::from(part) / (16f64.powi(digits) - 1.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line() -> Line {
        vec![
            ("Title".to_string(), Style::Accent),
            (" and ".to_string(), Style::Plain),
            ("a field".to_string(), Style::Field),
        ]
    }

    fn colors(environ: &'static [(&str, &str)]) -> Colors {
        let find = move |name: &str| environ.iter().find(|it| it.0 == name);
        Colors::new(move |name| find(name).map(|it| it.1.to_string()))
    }

    #[test]
    fn colors_are_those_that_the_terminal_has() {
        let of = |environ| colors(environ).of(&line());
        assert_eq!(of(&[]), "\x1b[1;35mTitle\x1b[0m and \x1b[4ma field\x1b[0m");
        let without = colors(&[("NO_COLOR", "1"), ("COLORTERM", "truecolor")]);
        assert_eq!(
            without.of(&line()),
            "\x1b[1mTitle\x1b[0m and \x1b[4ma field\x1b[0m"
        );
        assert!(!without.asks_for_background);
    }

    #[test]
    fn all_colors_come_once_the_background_is_known() {
        for (background, color) in [
            ("rgb:1e1e/1e1e/2e2e", "38;2;203;166;247"),
            ("rgb:ff/ff/ff", "38;2;136;57;239"),
            // Said wrongly: the terminal's own colours fit any background.
            ("rgb:ff/ff", "35"),
            ("rgb:/x/", "35"),
            ("#ffffff", "35"),
        ] {
            let mut colors = colors(&[("COLORTERM", "truecolor")]);
            assert!(colors.asks_for_background);
            colors.on(background);
            let shown = colors.of(&line());
            assert!(
                shown.starts_with(&format!("\x1b[1;{color}mTitle")),
                "{background}"
            );
        }
    }
}
