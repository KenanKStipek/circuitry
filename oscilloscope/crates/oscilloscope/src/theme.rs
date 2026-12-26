//! Colour themes (DESIGN.md §6.3, issue #535). One [`Theme`] of named
//! colour roles is the *only* place a [`Color`] literal is allowed to
//! live in this crate — every draw function in `tui.rs` reads a
//! colour through a `&Theme`, never writes `Color::Something` of its
//! own, so a new theme (or `NO_COLOR`, or a narrower terminal) is
//! always a complete, consistent repaint rather than a handful of
//! spots someone forgot.
//!
//! `terminal` is the one theme that isn't a fixed palette at all: it
//! reuses the terminal's own ANSI colours (`Color::Yellow`,
//! `Color::Green`, ...) exactly as this TUI always drew them, and
//! paints no background — choosing no theme must look identical to
//! today. Every other theme is a fixed RGB palette of
//! [`oscilloscope_core::theme`], one of its ten or a file of the
//! user's, downgraded for the terminal's own colour depth by
//! [`resolve`].

use clap::ValueEnum;
use clap::builder::{PossibleValue, StringValueParser, TypedValueParser};
use oscilloscope_core::theme::{Loaded, Origin, Palette, Rgb, builtin};
use ratatui::style::Color;

/// The themes of osi itself, in the order `--theme`/`OSI_THEME`
/// accept and `T` cycles through (issue #535), and after them the
/// user's own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum ThemeName {
    Terminal,
    Dracula,
    Nord,
    SolarizedDark,
    SolarizedLight,
    GruvboxDark,
    GruvboxLight,
    CatppuccinMocha,
    CatppuccinLatte,
    TokyoNight,
    OneDark,
    /// One of the files in the user's themes folder.
    #[value(skip)]
    Own(&'static Palette),
}

impl ThemeName {
    pub const ALL: [ThemeName; 11] = [
        ThemeName::Terminal,
        ThemeName::Dracula,
        ThemeName::Nord,
        ThemeName::SolarizedDark,
        ThemeName::SolarizedLight,
        ThemeName::GruvboxDark,
        ThemeName::GruvboxLight,
        ThemeName::CatppuccinMocha,
        ThemeName::CatppuccinLatte,
        ThemeName::TokyoNight,
        ThemeName::OneDark,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            ThemeName::Terminal => "terminal",
            ThemeName::Dracula => "dracula",
            ThemeName::Nord => "nord",
            ThemeName::SolarizedDark => "solarized-dark",
            ThemeName::SolarizedLight => "solarized-light",
            ThemeName::GruvboxDark => "gruvbox-dark",
            ThemeName::GruvboxLight => "gruvbox-light",
            ThemeName::CatppuccinMocha => "catppuccin-mocha",
            ThemeName::CatppuccinLatte => "catppuccin-latte",
            ThemeName::TokyoNight => "tokyo-night",
            ThemeName::OneDark => "one-dark",
            ThemeName::Own(palette) => &palette.name,
        }
    }

    /// The theme's colours; `terminal` has none of its own.
    fn palette(self) -> Option<&'static Palette> {
        match self {
            ThemeName::Terminal => None,
            ThemeName::Own(palette) => Some(palette),
            name => builtin().iter().find(|p| p.name == name.as_str()),
        }
    }

    /// osi's own themes, then the user's.
    fn all(own: &'static [Palette]) -> impl Iterator<Item = ThemeName> {
        ThemeName::ALL
            .into_iter()
            .chain(own.iter().map(ThemeName::Own))
    }

    /// An unknown `--theme`/`OSI_THEME` name: a usage error listing
    /// every valid one, in cycle order.
    pub fn parse(name: &str, own: &'static [Palette]) -> Result<ThemeName, String> {
        ThemeName::all(own)
            .find(|t| t.as_str() == name)
            .ok_or_else(|| {
                let names = ThemeName::all(own)
                    .map(|t| t.as_str())
                    .collect::<Vec<_>>()
                    .join(", ");
                format!("osi: unknown theme {name:?}; choose one of: {names}")
            })
    }

    /// `T`'s own live cycle (issue #535): wraps from the last theme
    /// back to `terminal`.
    pub fn next(self, own: &'static [Palette]) -> ThemeName {
        ThemeName::all(own)
            .skip_while(|t| *t != self)
            .nth(1)
            .unwrap_or(ThemeName::Terminal)
    }
}

/// Takes any name for `--theme`, since the user's own themes aren't
/// known yet ([`ThemeChoice::new`] checks it), and lists osi's own in
/// `--help`.
#[derive(Clone)]
pub struct ThemeNameParser;

impl TypedValueParser for ThemeNameParser {
    type Value = String;

    fn parse_ref(
        &self,
        cmd: &clap::Command,
        arg: Option<&clap::Arg>,
        value: &std::ffi::OsStr,
    ) -> Result<String, clap::Error> {
        StringValueParser::new().parse_ref(cmd, arg, value)
    }

    fn possible_values(&self) -> Option<Box<dyn Iterator<Item = PossibleValue> + '_>> {
        let names = ThemeName::value_variants().iter();
        Some(Box::new(names.filter_map(ThemeName::to_possible_value)))
    }
}

/// The theme in use, with the user's own ones that `T` goes on into.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThemeChoice {
    pub name: ThemeName,
    own: &'static [Palette],
}

impl ThemeChoice {
    /// The theme called `name`, or `terminal` without one or when its
    /// file is one of the `loaded` problems, which osi has reported.
    /// The themes stay loaded for as long as osi runs.
    pub fn new(name: Option<&str>, loaded: Loaded) -> Result<ThemeChoice, String> {
        let own: &'static [Palette] = loaded.themes.leak();
        let bad_file = |name: &str| {
            loaded
                .problems
                .iter()
                .any(|p| p.path.file_stem().is_some_and(|stem| stem == name))
        };
        let name = match name {
            None => ThemeName::Terminal,
            Some(name) => match ThemeName::parse(name, own) {
                Err(_) if bad_file(name) => ThemeName::Terminal,
                parsed => parsed?,
            },
        };
        Ok(ThemeChoice { name, own })
    }

    pub fn next(self) -> ThemeChoice {
        ThemeChoice {
            name: self.name.next(self.own),
            ..self
        }
    }
}

/// Every colour role a draw function can ask for (issue #535's "what
/// a theme sets"). `background` is `None` for `terminal` alone — the
/// one theme that paints no background at all.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Theme {
    pub name: ThemeName,
    pub background: Option<Color>,
    pub text: Color,
    pub border: Color,
    pub border_focused: Color,
    pub dim: Color,
    pub status_pending: Color,
    pub status_running: Color,
    pub status_done: Color,
    pub status_failed: Color,
    pub status_failed_handled: Color,
    pub status_skipped: Color,
    pub status_cancelled: Color,
    pub status_aborted: Color,
    pub error: Color,
    /// A warning-level report's own colour (#610): shared with
    /// no `StatusKind` -- `status_running` happens to share its own
    /// yellow in most of these palettes, but a report's own level
    /// is not a row status at all, so it gets a role of its own
    /// rather than borrowing one that just happens to look right.
    pub warning: Color,
    pub token_in: Color,
    pub token_out: Color,
    /// The foreground drawn over a status-coloured fill (the
    /// treemap's own cells) — one role, not a literal, since every
    /// theme's status colours are bright/mid-tone enough that a dark
    /// foreground reads on all of them.
    pub on_accent: Color,
    /// The highlight tint's own base colour (DESIGN.md §535's update
    /// highlights): a named theme fades *this* colour down to
    /// `background` in RGB; `terminal`'s own stepped ramp (`
    /// highlight.rs`) does not read this field at all, since it has
    /// no fixed background to fade toward.
    pub highlight: Color,
    pub icon_trace_ok: Color,
    pub icon_trace_failed: Color,
    pub icon_trace_cancelled: Color,

    // osi design v1 (DESIGN.md Sec 6.3, issue #678): the tui-design
    // token set beside the fields above -- a role maps to an
    // existing field above where the design's colour table names
    // one (fg.faint -> dim, fg.default -> text, ...) and gets one of
    // these only where the table says "new". accent_primary is the
    // primary accent (running, the Now band, token bars, keys, the
    // cursor), replacing yellow as status_running's own colour,
    // below; accent_secondary is decisions, loops, the screen chip.
    // status_pending/status_skipped above both become dim's own
    // value for every theme (the table: "pending, queued and
    // skipped share fg.faint"), not a field of their own.
    pub bg_inset: Color,
    pub bg_surface: Color,
    pub fg_muted: Color,
    pub accent_primary: Color,
    pub accent_secondary: Color,
    pub selection_bg: Color,
    pub selection_fg: Color,
    pub status_info: Color,
    pub statusbar_bg: Color,
    pub statusbar_fg: Color,
    pub keyhint_key: Color,
    pub keyhint_desc: Color,
}

impl Theme {
    pub fn for_name(name: ThemeName) -> Theme {
        match name.palette() {
            Some(palette) => Theme::from_palette(name, palette),
            None => Theme::terminal(),
        }
    }

    fn from_palette(name: ThemeName, p: &Palette) -> Theme {
        let c = |Rgb(r, g, b): Rgb| Color::Rgb(r, g, b);
        // A built-in theme's black text is the terminal's own black.
        // A file's colours are drawn as the file has them.
        let on_accent = match p.on_accent {
            Rgb(0, 0, 0) if p.origin == Origin::BuiltIn => Color::Black,
            color => c(color),
        };
        Theme {
            name,
            background: Some(c(p.background)),
            text: c(p.text),
            border: c(p.border),
            border_focused: c(p.border_focused),
            dim: c(p.dim),
            status_pending: c(p.status_pending),
            status_running: c(p.status_running),
            status_done: c(p.status_done),
            status_failed: c(p.status_failed),
            status_failed_handled: c(p.status_failed_handled),
            status_skipped: c(p.status_skipped),
            status_cancelled: c(p.status_cancelled),
            status_aborted: c(p.status_aborted),
            error: c(p.error),
            warning: c(p.warning),
            token_in: c(p.token_in),
            token_out: c(p.token_out),
            on_accent,
            highlight: c(p.highlight),
            icon_trace_ok: c(p.icon_trace_ok),
            icon_trace_failed: c(p.icon_trace_failed),
            icon_trace_cancelled: c(p.icon_trace_cancelled),
            bg_inset: c(p.bg_inset),
            bg_surface: c(p.bg_surface),
            fg_muted: c(p.fg_muted),
            accent_primary: c(p.accent_primary),
            accent_secondary: c(p.accent_secondary),
            selection_bg: c(p.selection_bg),
            selection_fg: c(p.selection_fg),
            status_info: c(p.status_info),
            statusbar_bg: c(p.statusbar_bg),
            statusbar_fg: c(p.statusbar_fg),
            keyhint_key: c(p.keyhint_key),
            keyhint_desc: c(p.keyhint_desc),
        }
    }

    /// Today's look (issue #434/#527), unchanged except for
    /// `bg_surface` (issue #714): the terminal's own ANSI colours,
    /// no background painted. The one theme with no fixed RGB
    /// palette at all.
    ///
    /// `bg_surface` is bright black (`Color::DarkGray`), the one
    /// member of the 16-colour set that reads as a plausible
    /// "filled area" fill under either common terminal convention,
    /// rather than `Color::Reset` (unchanged, invisible against the
    /// pane): every overlay's own backdrop paints it under its text
    /// (`bg.surface`, `design/tui-design.md` §6). Under
    /// xterm's own default 16-colour values (`rgb(0x7f, 0x7f,
    /// 0x7f)`), this reads a plain white-on-black default
    /// foreground at 4.0:1 and a plain black-on-white one at
    /// 5.2:1 -- short of this crate's own
    /// 4.5:1 floor on the dark assumption alone, since no ANSI
    /// colour clears 4.5 against both a white and a black default
    /// foreground at once (`theme::tests::terminal_surface_fill_
    /// reads_under_both_palette_assumptions` checks the actual
    /// numbers), but still clear of the 3.0 floor this crate
    /// already accepts for a background role like `dim`/`pending`/
    /// `skipped`. `bg_inset` stays `Color::Reset`: no second ANSI colour
    /// is this same safe middle ground.
    fn terminal() -> Theme {
        Theme {
            name: ThemeName::Terminal,
            background: None,
            text: Color::Reset,
            border: Color::Reset,
            border_focused: Color::Cyan,
            dim: Color::DarkGray,
            status_pending: Color::DarkGray,
            status_running: Color::Cyan,
            warning: Color::Yellow,
            status_done: Color::Green,
            status_failed: Color::Red,
            status_failed_handled: Color::Yellow,
            status_skipped: Color::DarkGray,
            status_cancelled: Color::Red,
            status_aborted: Color::Red,
            error: Color::Red,
            token_in: Color::Cyan,
            token_out: Color::Green,
            on_accent: Color::Black,
            highlight: Color::Yellow,
            icon_trace_ok: Color::Green,
            icon_trace_failed: Color::Red,
            icon_trace_cancelled: Color::Yellow,
            bg_inset: Color::Reset,
            bg_surface: Color::DarkGray,
            fg_muted: Color::Gray,
            accent_primary: Color::Cyan,
            accent_secondary: Color::Magenta,
            selection_bg: Color::DarkGray,
            selection_fg: Color::Reset,
            status_info: Color::Cyan,
            statusbar_bg: Color::Reset,
            statusbar_fg: Color::Reset,
            keyhint_key: Color::Cyan,
            keyhint_desc: Color::Reset,
        }
    }
}

/// The colour mode a terminal actually supports (DESIGN.md §535's
/// highlights section, reused here for theme depth): detected once
/// at startup from the same three environment signals, in the same
/// priority order, for both the highlight ramp and theme downgrading
/// — so the two never disagree about what this terminal can show.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColorMode {
    TrueColor,
    Indexed256,
    Basic16,
    NoColor,
}

impl ColorMode {
    pub fn detect(
        no_color: Option<&str>,
        colorterm: Option<&str>,
        term: Option<&str>,
    ) -> ColorMode {
        if no_color.is_some_and(|v| !v.is_empty()) {
            return ColorMode::NoColor;
        }
        if let Some(ct) = colorterm {
            let ct = ct.to_ascii_lowercase();
            if ct.contains("truecolor") || ct.contains("24bit") {
                return ColorMode::TrueColor;
            }
        }
        if let Some(t) = term {
            if t.to_ascii_lowercase().contains("256color") {
                return ColorMode::Indexed256;
            }
        }
        ColorMode::Basic16
    }

    pub fn from_env() -> ColorMode {
        ColorMode::detect(
            std::env::var("NO_COLOR").ok().as_deref(),
            std::env::var("COLORTERM").ok().as_deref(),
            std::env::var("TERM").ok().as_deref(),
        )
    }
}

/// `resolve`'s own result: the theme actually in effect (possibly
/// downgraded), plus a note to log when it silently wasn't the one
/// asked for (issue #535: "falls back to `terminal`... and writes one
/// log line saying so").
pub struct Resolved {
    pub theme: Theme,
    pub downgrade_note: Option<String>,
}

/// Applies `mode` to `requested` (issue #535's "colour depth" rules):
/// truecolour keeps a named theme's RGB as-is; 256 colours maps every
/// role to the nearest xterm-256 index; 16 colours falls back to
/// `terminal` (with a log line, unless `terminal` was already
/// requested); `NO_COLOR` always wins, over any theme, with every
/// role reset to the terminal's own default (no colour at all).
pub fn resolve(requested: ThemeName, mode: ColorMode) -> Resolved {
    match mode {
        ColorMode::NoColor => Resolved {
            theme: no_color_theme(requested),
            downgrade_note: None,
        },
        ColorMode::Basic16 if requested != ThemeName::Terminal => Resolved {
            theme: Theme::for_name(ThemeName::Terminal),
            downgrade_note: Some(format!(
                "{} needs at least a 256-colour terminal; falling back to terminal",
                requested.as_str()
            )),
        },
        ColorMode::Indexed256 if requested != ThemeName::Terminal => Resolved {
            theme: downgrade_to_256(Theme::for_name(requested)),
            downgrade_note: None,
        },
        _ => Resolved {
            theme: Theme::for_name(requested),
            downgrade_note: None,
        },
    }
}

/// `NO_COLOR` (issue #535: "no colours whatever the theme"): every
/// role that would otherwise be a colour becomes `Color::Reset` (the
/// terminal's own default foreground, i.e. no override at all) and
/// the background is painted nowhere — structure still reads from
/// the glyphs and modifiers (bold/reversed/dim) this crate already
/// uses regardless of theme, never from colour alone.
fn no_color_theme(requested: ThemeName) -> Theme {
    Theme {
        name: requested,
        background: None,
        text: Color::Reset,
        border: Color::Reset,
        border_focused: Color::Reset,
        dim: Color::Reset,
        status_pending: Color::Reset,
        status_running: Color::Reset,
        status_done: Color::Reset,
        status_failed: Color::Reset,
        status_failed_handled: Color::Reset,
        status_skipped: Color::Reset,
        status_cancelled: Color::Reset,
        status_aborted: Color::Reset,
        error: Color::Reset,
        warning: Color::Reset,
        token_in: Color::Reset,
        token_out: Color::Reset,
        on_accent: Color::Reset,
        highlight: Color::Reset,
        icon_trace_ok: Color::Reset,
        icon_trace_failed: Color::Reset,
        icon_trace_cancelled: Color::Reset,
        bg_inset: Color::Reset,
        bg_surface: Color::Reset,
        fg_muted: Color::Reset,
        accent_primary: Color::Reset,
        accent_secondary: Color::Reset,
        selection_bg: Color::Reset,
        selection_fg: Color::Reset,
        status_info: Color::Reset,
        statusbar_bg: Color::Reset,
        statusbar_fg: Color::Reset,
        keyhint_key: Color::Reset,
        keyhint_desc: Color::Reset,
    }
}

fn downgrade_to_256(theme: Theme) -> Theme {
    let d = nearest_xterm256_color;
    Theme {
        background: theme.background.map(d),
        text: d(theme.text),
        border: d(theme.border),
        border_focused: d(theme.border_focused),
        dim: d(theme.dim),
        status_pending: d(theme.status_pending),
        status_running: d(theme.status_running),
        status_done: d(theme.status_done),
        status_failed: d(theme.status_failed),
        status_failed_handled: d(theme.status_failed_handled),
        status_skipped: d(theme.status_skipped),
        status_cancelled: d(theme.status_cancelled),
        status_aborted: d(theme.status_aborted),
        error: d(theme.error),
        warning: d(theme.warning),
        token_in: d(theme.token_in),
        token_out: d(theme.token_out),
        on_accent: d(theme.on_accent),
        highlight: d(theme.highlight),
        icon_trace_ok: d(theme.icon_trace_ok),
        icon_trace_failed: d(theme.icon_trace_failed),
        icon_trace_cancelled: d(theme.icon_trace_cancelled),
        bg_inset: d(theme.bg_inset),
        bg_surface: d(theme.bg_surface),
        fg_muted: d(theme.fg_muted),
        accent_primary: d(theme.accent_primary),
        accent_secondary: d(theme.accent_secondary),
        selection_bg: d(theme.selection_bg),
        selection_fg: d(theme.selection_fg),
        status_info: d(theme.status_info),
        statusbar_bg: d(theme.statusbar_bg),
        statusbar_fg: d(theme.statusbar_fg),
        keyhint_key: d(theme.keyhint_key),
        keyhint_desc: d(theme.keyhint_desc),
        ..theme
    }
}

fn nearest_xterm256_color(color: Color) -> Color {
    match color {
        Color::Rgb(r, g, b) => Color::Indexed(nearest_xterm256(r, g, b)),
        other => other,
    }
}

/// The nearest xterm-256 palette index to an RGB colour: the
/// standard 6×6×6 colour cube (indices 16-231, steps `[0, 95, 135,
/// 175, 215, 255]` per channel) and the 24-step greyscale ramp
/// (232-255, `8 + 10*i`), picking whichever of the two is closer —
/// a near-grey RGB value reads better snapped to the smooth
/// greyscale ramp than to the coarser cube.
pub fn nearest_xterm256(r: u8, g: u8, b: u8) -> u8 {
    const LEVELS: [u8; 6] = [0, 95, 135, 175, 215, 255];
    let nearest_level = |c: u8| -> usize {
        LEVELS
            .iter()
            .enumerate()
            .min_by_key(|&(_, &l)| (l as i32 - c as i32).abs())
            .map(|(i, _)| i)
            .unwrap()
    };
    let ri = nearest_level(r);
    let gi = nearest_level(g);
    let bi = nearest_level(b);
    let cube_index = 16 + 36 * ri + 6 * gi + bi;
    let cube_distance = (r as i32 - LEVELS[ri] as i32).abs()
        + (g as i32 - LEVELS[gi] as i32).abs()
        + (b as i32 - LEVELS[bi] as i32).abs();

    let near_gray = r.abs_diff(g) < 10 && g.abs_diff(b) < 10 && r.abs_diff(b) < 10;
    if near_gray {
        let avg = (r as i32 + g as i32 + b as i32) / 3;
        let gray_step = (((avg - 8) as f64 / 10.0).round().clamp(0.0, 23.0)) as i32;
        let gray_value = 8 + 10 * gray_step;
        let gray_distance = (avg - gray_value).abs();
        if gray_distance * 3 < cube_distance {
            return (232 + gray_step) as u8;
        }
    }
    cube_index as u8
}

#[cfg(test)]
mod tests {
    use super::*;
    use oscilloscope_core::model::StatusKind;
    use oscilloscope_core::theme::{Problem, Role, ThemeFile};

    const NAMED_THEMES: [ThemeName; 10] = [
        ThemeName::Dracula,
        ThemeName::Nord,
        ThemeName::SolarizedDark,
        ThemeName::SolarizedLight,
        ThemeName::GruvboxDark,
        ThemeName::GruvboxLight,
        ThemeName::CatppuccinMocha,
        ThemeName::CatppuccinLatte,
        ThemeName::TokyoNight,
        ThemeName::OneDark,
    ];

    fn rgb(r: u8, g: u8, b: u8) -> Color {
        Color::Rgb(r, g, b)
    }

    #[test]
    fn terminal_paints_no_background() {
        assert_eq!(Theme::terminal().background, None);
    }

    #[test]
    fn every_named_theme_paints_a_background() {
        for name in NAMED_THEMES {
            assert!(
                Theme::for_name(name).background.is_some(),
                "{} should paint a background",
                name.as_str()
            );
        }
    }

    #[test]
    fn parse_round_trips_every_theme_name() {
        for name in ThemeName::ALL {
            assert_eq!(ThemeName::parse(name.as_str(), &[]), Ok(name));
        }
    }

    #[test]
    fn parse_an_unknown_name_lists_every_valid_one() {
        let err = ThemeName::parse("bogus", &[]).unwrap_err();
        assert_eq!(
            err,
            "osi: unknown theme \"bogus\"; choose one of: terminal, dracula, nord, \
             solarized-dark, solarized-light, gruvbox-dark, gruvbox-light, \
             catppuccin-mocha, catppuccin-latte, tokyo-night, one-dark"
        );
    }

    #[test]
    fn next_cycles_in_order_and_wraps() {
        assert_eq!(ThemeName::Terminal.next(&[]), ThemeName::Dracula);
        assert_eq!(ThemeName::Dracula.next(&[]), ThemeName::Nord);
        assert_eq!(ThemeName::OneDark.next(&[]), ThemeName::Terminal);
    }

    fn own(name: &str, colors: &[(Role, Rgb)]) -> Palette {
        let file = ThemeFile {
            name: name.to_string(),
            base: "dracula".to_string(),
            colors: colors.iter().copied().collect(),
        };
        let path = std::path::PathBuf::from(format!("{name}.toml"));
        file.resolve(&[], &path).unwrap()
    }

    fn loaded(names: &[&str], bad: &[&str]) -> Loaded {
        let problem = |name: &&str| Problem {
            path: format!("themes/{name}.toml").into(),
            line: Some(1),
            message: "bad".to_string(),
        };
        Loaded {
            themes: names.iter().map(|name| own(name, &[])).collect(),
            problems: bad.iter().map(problem).collect(),
        }
    }

    #[test]
    fn own_themes_come_after_the_built_in_ones_and_wrap() {
        let choice = ThemeChoice::new(Some("one-dark"), loaded(&["ink", "paper"], &[])).unwrap();
        let ink = choice.next();
        assert_eq!(ink.name.as_str(), "ink");
        assert_eq!(ink.next().name.as_str(), "paper");
        assert_eq!(ink.next().next().name, ThemeName::Terminal);
    }

    #[test]
    fn an_own_theme_is_chosen_by_name_and_listed_with_an_unknown_one() {
        let choice = ThemeChoice::new(Some("ink"), loaded(&["ink"], &[])).unwrap();
        assert_eq!(choice.name.as_str(), "ink");
        let err = ThemeChoice::new(Some("bogus"), loaded(&["ink"], &["bad"])).unwrap_err();
        assert!(err.ends_with("one-dark, ink"), "{err}");
    }

    #[test]
    fn a_theme_whose_file_is_bad_leaves_the_default_one() {
        let choice = ThemeChoice::new(Some("bad"), loaded(&["ink"], &["bad"])).unwrap();
        assert_eq!(choice.name, ThemeName::Terminal);
    }

    #[test]
    fn an_own_themes_colours_are_drawn_as_its_file_has_them() {
        let black = own("ink", &[(Role::OnAccent, Rgb(0, 0, 0))]);
        let name = ThemeName::Own(Box::leak(Box::new(black)));
        let theme = |name, mode| resolve(name, mode).theme;
        assert_eq!(
            theme(name, ColorMode::TrueColor).on_accent,
            Color::Rgb(0, 0, 0)
        );
        assert_eq!(
            theme(name, ColorMode::Indexed256).on_accent,
            Color::Indexed(16)
        );
        assert_eq!(theme(name, ColorMode::Basic16).name, ThemeName::Terminal);
        // The built-in ones have always taken the terminal's black.
        assert_eq!(
            theme(ThemeName::Dracula, ColorMode::TrueColor).on_accent,
            Color::Black
        );
    }

    #[test]
    fn color_mode_detection_follows_the_priority_order() {
        assert_eq!(
            ColorMode::detect(Some("1"), Some("truecolor"), Some("xterm-256color")),
            ColorMode::NoColor
        );
        assert_eq!(
            ColorMode::detect(None, Some("truecolor"), Some("xterm")),
            ColorMode::TrueColor
        );
        assert_eq!(
            ColorMode::detect(None, Some("24bit"), None),
            ColorMode::TrueColor
        );
        assert_eq!(
            ColorMode::detect(None, None, Some("xterm-256color")),
            ColorMode::Indexed256
        );
        assert_eq!(
            ColorMode::detect(None, None, Some("xterm")),
            ColorMode::Basic16
        );
        assert_eq!(ColorMode::detect(None, None, None), ColorMode::Basic16);
        // An empty NO_COLOR (unset in spirit) does not count (the
        // convention is "set to anything", but an explicitly empty
        // value is treated the same as unset here).
        assert_eq!(
            ColorMode::detect(Some(""), None, Some("xterm-256color")),
            ColorMode::Indexed256
        );
    }

    #[test]
    fn no_color_overrides_any_requested_theme() {
        let resolved = resolve(ThemeName::Dracula, ColorMode::NoColor);
        assert_eq!(resolved.theme.background, None);
        assert_eq!(resolved.theme.text, Color::Reset);
        assert_eq!(resolved.theme.status_failed, Color::Reset);
        assert!(resolved.downgrade_note.is_none());
    }

    #[test]
    fn basic_16_color_falls_back_to_terminal_with_a_log_line() {
        let resolved = resolve(ThemeName::Dracula, ColorMode::Basic16);
        assert_eq!(resolved.theme.name, ThemeName::Terminal);
        assert!(resolved.downgrade_note.is_some());

        // terminal itself never needs a fallback note, even on a
        // 16-colour terminal.
        let resolved = resolve(ThemeName::Terminal, ColorMode::Basic16);
        assert_eq!(resolved.theme.name, ThemeName::Terminal);
        assert!(resolved.downgrade_note.is_none());
    }

    #[test]
    fn true_color_keeps_a_named_themes_rgb_as_is() {
        let resolved = resolve(ThemeName::Dracula, ColorMode::TrueColor);
        assert_eq!(
            resolved.theme.background,
            Some(Color::Rgb(0x28, 0x2a, 0x36))
        );
    }

    #[test]
    fn indexed_256_maps_every_role_to_an_indexed_color() {
        let resolved = resolve(ThemeName::Dracula, ColorMode::Indexed256);
        assert!(matches!(resolved.theme.background, Some(Color::Indexed(_))));
        assert!(matches!(resolved.theme.text, Color::Indexed(_)));
        assert!(matches!(resolved.theme.status_failed, Color::Indexed(_)));
        assert!(resolved.downgrade_note.is_none());
    }

    #[test]
    fn nearest_xterm256_matches_the_standard_cube_corners() {
        assert_eq!(nearest_xterm256(255, 0, 0), 196);
        assert_eq!(nearest_xterm256(0, 255, 0), 46);
        assert_eq!(nearest_xterm256(0, 0, 255), 21);
        assert_eq!(nearest_xterm256(0, 0, 0), 16);
        assert_eq!(nearest_xterm256(255, 255, 255), 231);
    }

    #[test]
    fn nearest_xterm256_snaps_a_mid_gray_to_the_grayscale_ramp() {
        assert_eq!(nearest_xterm256(128, 128, 128), 244);
    }

    // WCAG 2.1 relative luminance/contrast ratio (the same formula
    // the issue's own acceptance criterion names): used only to
    // check this crate's own fixed palettes in tests, never at
    // runtime.
    fn linear(c: u8) -> f64 {
        let s = c as f64 / 255.0;
        if s <= 0.03928 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    }

    fn luminance(c: Color) -> f64 {
        let Color::Rgb(r, g, b) = c else {
            panic!("expected an RGB colour, got {c:?}")
        };
        0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b)
    }

    fn contrast_ratio(a: Color, b: Color) -> f64 {
        let (la, lb) = (luminance(a), luminance(b));
        let (hi, lo) = if la > lb { (la, lb) } else { (lb, la) };
        (hi + 0.05) / (lo + 0.05)
    }

    #[test]
    fn every_named_theme_clears_its_own_contrast_floor() {
        for name in NAMED_THEMES {
            let theme = Theme::for_name(name);
            let bg = theme.background.expect("named theme paints a background");
            let check = |role: &str, color: Color, min: f64| {
                let ratio = contrast_ratio(color, bg);
                assert!(
                    ratio >= min,
                    "{}: {role} contrast against the background is {ratio:.2}, need {min}",
                    name.as_str()
                );
            };
            check("text", theme.text, 4.5);
            check("error", theme.error, 4.5);
            check("dim", theme.dim, 3.0);
            // Every `StatusKind`'s own role colour is checked, not
            // just running/done/failed -- `pending`/`skipped` reuse
            // `dim`'s own 3:1 floor (they already are `dim` in every
            // theme); every other status kind is a 4.5:1 role like
            // `text`/`error`.
            for (kind, color) in [
                (StatusKind::Pending, theme.status_pending),
                (StatusKind::Running, theme.status_running),
                (StatusKind::Done, theme.status_done),
                (StatusKind::Failed, theme.status_failed),
                (StatusKind::FailedHandled, theme.status_failed_handled),
                (StatusKind::Skipped, theme.status_skipped),
                (StatusKind::Cancelled, theme.status_cancelled),
                (StatusKind::Aborted, theme.status_aborted),
            ] {
                let min = match kind {
                    StatusKind::Pending | StatusKind::Skipped => 3.0,
                    _ => 4.5,
                };
                check(&format!("status_color({kind:?})"), color, min);
            }

            let highlight_ratio = contrast_ratio(theme.text, theme.highlight);
            assert!(
                highlight_ratio >= 4.5,
                "{}: text on the highlight tint at t=0 is {highlight_ratio:.2}, need 4.5",
                name.as_str()
            );
        }
    }

    /// osi design v1 (issue #678): Mocha is the theme the frames in
    /// `oscilloscope/design/frames/` were drawn in, and
    /// `design/theme-catppuccin-mocha.rs` is the generated reference
    /// for every role -- every value here is copied straight out of
    /// that file's `palette` module.
    #[test]
    fn mocha_matches_the_design_reference() {
        let t = Theme::for_name(ThemeName::CatppuccinMocha);
        assert_eq!(t.background, Some(rgb(0x1e, 0x1e, 0x2e))); // BG_BASE
        assert_eq!(t.bg_inset, rgb(0x18, 0x18, 0x25)); // BG_INSET
        assert_eq!(t.bg_surface, rgb(0x31, 0x32, 0x44)); // BG_SURFACE
        assert_eq!(t.text, rgb(0xcd, 0xd6, 0xf4)); // FG_DEFAULT
        assert_eq!(t.fg_muted, rgb(0xa6, 0xad, 0xc8)); // FG_MUTED
        assert_eq!(t.dim, rgb(0x7f, 0x84, 0x9c)); // FG_FAINT
        assert_eq!(t.on_accent, rgb(0x1e, 0x1e, 0x2e)); // FG_ON_ACCENT
        assert_eq!(t.border, rgb(0x6c, 0x70, 0x86)); // BORDER_DEFAULT
        assert_eq!(t.border_focused, rgb(0xb4, 0xbe, 0xfe)); // BORDER_FOCUS
        assert_eq!(t.accent_primary, rgb(0x89, 0xb4, 0xfa)); // ACCENT_PRIMARY
        assert_eq!(t.accent_secondary, rgb(0xcb, 0xa6, 0xf7)); // ACCENT_SECONDARY
        assert_eq!(t.selection_bg, rgb(0x3b, 0x3d, 0x4f)); // SELECTION_BG
        assert_eq!(t.selection_fg, rgb(0xcd, 0xd6, 0xf4)); // SELECTION_FG
        assert_eq!(t.status_failed, rgb(0xf3, 0x8b, 0xa8)); // STATUS_ERROR
        assert_eq!(t.warning, rgb(0xf9, 0xe2, 0xaf)); // STATUS_WARNING
        assert_eq!(t.status_done, rgb(0xa6, 0xe3, 0xa1)); // STATUS_SUCCESS
        assert_eq!(t.status_info, rgb(0x94, 0xe2, 0xd5)); // STATUS_INFO
        assert_eq!(t.keyhint_key, rgb(0x89, 0xb4, 0xfa)); // KEYHINT_KEY
        assert_eq!(t.keyhint_desc, rgb(0xcd, 0xd6, 0xf4)); // KEYHINT_DESC
        assert_eq!(t.statusbar_bg, rgb(0x18, 0x18, 0x25)); // STATUSBAR_BG
        assert_eq!(t.statusbar_fg, rgb(0xba, 0xc2, 0xde)); // STATUSBAR_FG

        // The design's two stated changes from the shipped palette
        // (`design/tui-design.md` §6): running is the primary
        // accent, not yellow, and pending/queued/skipped share
        // `fg.faint`.
        assert_eq!(t.status_running, t.accent_primary);
        assert_eq!(t.status_pending, t.dim);
        assert_eq!(t.status_skipped, t.dim);
    }

    /// Issue #714: `terminal`'s own `bg_surface` (every
    /// overlay's own backdrop) is bright black --
    /// checked here against the two directions a real terminal's
    /// own default foreground usually goes, since `Color::Reset`
    /// has no fixed RGB of its own for [`contrast_ratio`] to read.
    /// A dark terminal's plain white-on-black text clears this
    /// crate's own 3.0 floor for a background role (`dim`/
    /// `pending`/`skipped` already share it) but not its 4.5 floor;
    /// a light terminal's plain black-on-white text clears both.
    /// No other member of the 16-colour set does better on the dark
    /// assumption without doing worse on the light one -- a
    /// genuinely safe fill, at every assumption, does not exist in
    /// this set at all.
    #[test]
    fn terminal_surface_fill_reads_under_both_palette_assumptions() {
        assert_eq!(Theme::terminal().bg_surface, Color::DarkGray);
        let bright_black = rgb(0x7f, 0x7f, 0x7f);
        let white = rgb(0xff, 0xff, 0xff);
        let black = rgb(0x00, 0x00, 0x00);
        let dark_terminal_ratio = contrast_ratio(white, bright_black);
        let light_terminal_ratio = contrast_ratio(black, bright_black);
        assert!(
            (3.0..4.5).contains(&dark_terminal_ratio),
            "a dark terminal's default text on this fill is {dark_terminal_ratio:.2}, \
             expected within [3.0, 4.5)"
        );
        assert!(
            light_terminal_ratio >= 4.5,
            "a light terminal's default text on this fill is {light_terminal_ratio:.2}, need 4.5"
        );
    }

    /// Issue #714: every theme's `bg_surface` and `bg_inset` fills
    /// must read as distinct areas -- from each other, and from the
    /// pane itself wherever a theme paints one. `terminal` paints no
    /// pane background at all (`background: None`) and leaves
    /// `bg_inset` at `Color::Reset`, which carries no RGB of its own
    /// to compare.
    #[test]
    fn every_themes_fills_differ_from_pane_and_each_other() {
        for name in ThemeName::ALL {
            let theme = Theme::for_name(name);
            assert_ne!(
                theme.bg_surface,
                theme.bg_inset,
                "{}: the surface and inset fills must differ",
                name.as_str()
            );
            let Some(bg) = theme.background else {
                continue;
            };
            assert_ne!(
                theme.bg_surface,
                bg,
                "{}: the surface fill must differ from the pane",
                name.as_str()
            );
            assert_ne!(
                theme.bg_inset,
                bg,
                "{}: the inset fill must differ from the pane",
                name.as_str()
            );
            let surface_ratio = contrast_ratio(theme.text, theme.bg_surface);
            assert!(
                surface_ratio >= 4.5,
                "{}: text on the surface fill is {surface_ratio:.2}, need 4.5",
                name.as_str()
            );
            let inset_ratio = contrast_ratio(theme.text, theme.bg_inset);
            assert!(
                inset_ratio >= 4.5,
                "{}: text on the inset fill is {inset_ratio:.2}, need 4.5",
                name.as_str()
            );
        }
    }
}
