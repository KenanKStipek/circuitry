//! The themes that the page can show: osi's own ones, and those that the person made, which are
//! files that osi reads too ([`oscilloscope_core::theme`]). Every colour in the Studio is one of a
//! theme's roles, or a mix of two of them.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use oscilloscope_core::theme::{self, Origin, Palette, Rgb, Role, ThemeFile};
use serde::{Deserialize, Serialize};
use specta::Type;

use crate::files::{self, Version};
use crate::settings::{Settings, short_path};
use crate::trash;

/// Every theme there is.
#[derive(Debug, Clone, PartialEq, Serialize, Type)]
pub struct Themes {
    /// In the order in which osi has them: its own ones, and then the person's.
    pub themes: Vec<Theme>,
    /// The files in the person's folder that aren't a theme, because of a mistake in them.
    pub problems: Vec<ThemeProblem>,
    /// The folder of the person's own themes, with `~` for the home folder.
    pub folder: String,
}

/// One theme, as the page gets it: its colours are `#rrggbb`, under osi's names for the roles.
#[derive(Debug, Clone, PartialEq, Serialize, Type)]
pub struct Theme {
    /// What settings and osi's `--theme` call it, like `catppuccin-mocha`.
    pub name: String,
    /// The same for people: `Catppuccin Mocha`. One of the person's own is called as they called it.
    pub title: String,
    /// Whether it belongs to the system's dark appearance.
    pub dark: bool,
    pub colors: Colors,
    /// What is in its file, if it's one of the person's own.
    pub own: Option<OwnTheme>,
}

/// The roles that the page uses. A role is what a colour is for, never which colour it is.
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

#[derive(Debug, Clone, PartialEq, Serialize, Type)]
pub struct OwnTheme {
    /// The theme it starts from.
    pub base: String,
    /// Every role there is, also those that only osi uses.
    pub roles: Vec<RoleColor>,
    /// Whether there are comments in the file. They are lost when it is saved here.
    pub has_comments: bool,
    /// Which content the file had.
    pub version: Version,
}

#[derive(Debug, Clone, PartialEq, Serialize, Type)]
pub struct RoleColor {
    pub role: &'static str,
    pub color: String,
    /// Whether the theme's own file gives it this colour.
    pub own: bool,
    /// The role that it takes its colour from while it has none of its own. Without one it's as in
    /// the base.
    pub follows: Option<&'static str>,
}

/// A file that isn't a theme, in osi's words.
#[derive(Debug, Clone, PartialEq, Serialize, Type)]
pub struct ThemeProblem {
    /// The name that the theme would have.
    pub name: Option<String>,
    /// The file and the line: `~/.config/circuitry/themes/ink.toml:5`.
    pub place: String,
    pub sentence: String,
    /// Whether there are comments in the file, as in [`OwnTheme`].
    pub has_comments: bool,
    pub version: Option<Version>,
}

/// A theme of the person's own while it's being changed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct DraftTheme {
    pub name: String,
    pub base: String,
    /// The colours that it gives itself, by role.
    pub colors: BTreeMap<String, String>,
}

/// How a draft looks.
#[derive(Debug, Clone, PartialEq, Serialize, Type)]
pub struct DrawnTheme {
    pub dark: bool,
    pub colors: Colors,
    pub roles: Vec<RoleColor>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Type)]
pub struct SavedTheme {
    /// Nothing was written if the file isn't the one that the page has seen.
    pub saved: bool,
    pub themes: Themes,
}

/// The theme that osi's screens were designed in. It stands in for one that isn't there.
pub const DEFAULT_DARK: &str = "catppuccin-mocha";
pub const DEFAULT_LIGHT: &str = "catppuccin-latte";

/// osi's own themes.
pub fn builtin() -> impl Iterator<Item = Theme> {
    theme::builtin().iter().map(|palette| Theme {
        name: palette.name.clone(),
        title: title(&palette.name),
        dark: palette.dark,
        colors: Colors::from(palette),
        own: None,
    })
}

/// The theme that the page shows with these settings (`shownTheme` in the page's `studio.ts`).
pub fn shown(themes: &[Theme], settings: &Settings, system_dark: bool) -> Theme {
    let name = match (settings.follow_system, system_dark) {
        (false, _) => &settings.theme,
        (true, true) => &settings.dark_theme,
        (true, false) => &settings.light_theme,
    };
    let named = |name: &str| themes.iter().find(|theme| theme.name == name).cloned();
    named(name)
        .or_else(|| builtin().find(|theme| theme.name == DEFAULT_DARK))
        .expect("the default theme is one of osi's own")
}

/// The folder of the person's own themes, which is osi's too.
pub struct ThemesFolder {
    path: PathBuf,
    home: PathBuf,
}

/// One of the person's own themes, as it is on the disk.
struct Read {
    palette: Palette,
    file: ThemeFile,
    text: String,
}

impl ThemesFolder {
    /// `themes`, beside the `config.json` of the person with this home folder.
    pub fn in_home(home: &Path) -> Self {
        ThemesFolder {
            path: electricity_config::global_config_path(home).with_file_name("themes"),
            home: home.to_path_buf(),
        }
    }

    /// Reads every theme. A file with a mistake never stops the others.
    pub fn load(&self) -> Themes {
        let (read, problems) = self.read();
        let files: Vec<ThemeFile> = read.iter().map(|theme| theme.file.clone()).collect();
        let own = read.iter().filter_map(|theme| {
            let Read {
                palette,
                file,
                text,
            } = theme;
            Some(Theme {
                name: palette.name.clone(),
                title: palette.name.clone(),
                dark: palette.dark,
                colors: Colors::from(palette),
                own: Some(OwnTheme {
                    base: file.base.clone(),
                    roles: roles(file, &files, palette).ok()?,
                    has_comments: has_comments(text),
                    version: files::version(text.as_bytes()),
                }),
            })
        });
        let problems = problems.iter().map(|problem| {
            let place = short_path(&problem.path, &self.home);
            let bytes = files::bytes(&problem.path, "").ok().flatten();
            ThemeProblem {
                name: (problem.path != self.path)
                    .then(|| Some(problem.path.file_stem()?.to_str()?.to_string()))
                    .flatten(),
                place: match problem.line {
                    Some(line) => format!("{place}:{line}"),
                    None => place,
                },
                sentence: problem.message.clone(),
                has_comments: bytes
                    .as_deref()
                    .is_some_and(|bytes| has_comments(&String::from_utf8_lossy(bytes))),
                version: bytes.map(|bytes| files::version(&bytes)),
            }
        });
        Themes {
            themes: builtin().chain(own).collect(),
            problems: problems.collect(),
            folder: short_path(&self.path, &self.home),
        }
    }

    fn read(&self) -> (Vec<Read>, Vec<theme::Problem>) {
        let loaded = theme::load_dir(&self.path);
        let read = loaded.themes.into_iter().filter_map(|palette| {
            let Origin::File(path) = &palette.origin else {
                return None;
            };
            // Changed since a moment ago, it's read again with the next look.
            let text = String::from_utf8(files::bytes(path, "").ok()??).ok()?;
            Some(Read {
                file: ThemeFile::parse(&text, path).ok()?,
                palette,
                text,
            })
        });
        (read.collect(), loaded.problems)
    }

    fn files(&self) -> Vec<ThemeFile> {
        self.read().0.into_iter().map(|theme| theme.file).collect()
    }

    /// What a draft looks like. It writes nothing.
    pub fn draw(&self, draft: &DraftTheme) -> Result<DrawnTheme, String> {
        drawn(&file_of(draft)?, &self.files(), &self.path)
    }

    /// Makes a new theme. The error is a sentence about its name, or about the disk.
    pub fn create(&self, draft: &DraftTheme) -> Result<(), String> {
        let file = file_of(draft)?;
        file.lineage(&self.files())?;
        theme::create(&self.path, &file).map_err(|problem| problem.message)?;
        Ok(())
    }

    /// Writes a theme if its file still is what `seen` says; without `seen`, if there is none.
    /// Answers whether it did.
    pub fn save(&self, draft: &DraftTheme, seen: Option<&Version>) -> Result<bool, String> {
        let file = file_of(draft)?;
        theme::check_name(&file.name)?;
        file.lineage(&self.files())?;
        let now = files::bytes(&self.file(&file.name), &file.name)?;
        if now.as_deref().map(files::version).as_ref() != seen {
            return Ok(false);
        }
        theme::save(&self.path, &file).map_err(|problem| problem.message)?;
        Ok(true)
    }

    /// Gives a theme another name. The error is a sentence about that name, or about the disk.
    pub fn rename(&self, name: &str, to: &str) -> Result<(), String> {
        if let Some(other) = self.started_from(name) {
            return Err(format!(
                "“{other}” starts from this theme, so its name has to stay. Make a copy with the \
                 other name instead."
            ));
        }
        theme::rename(&self.path, name, to).map_err(|problem| problem.message)?;
        Ok(())
    }

    /// Moves a theme's file to the system's trash.
    pub fn delete(&self, name: &str) -> Result<(), String> {
        self.delete_with(name, trash::put)
    }

    fn delete_with(
        &self,
        name: &str,
        put_away: impl Fn(&Path) -> Result<(), String>,
    ) -> Result<(), String> {
        theme::check_name(name)?;
        if let Some(other) = self.started_from(name) {
            return Err(format!(
                "“{other}” starts from this theme. Delete that one first."
            ));
        }
        put_away(&self.file(name))
    }

    fn file(&self, name: &str) -> PathBuf {
        self.path.join(format!("{name}.toml"))
    }

    /// A theme that has this one as its base.
    fn started_from(&self, name: &str) -> Option<String> {
        let mut files = self.files().into_iter();
        files.find(|file| file.base == name).map(|file| file.name)
    }
}

fn file_of(draft: &DraftTheme) -> Result<ThemeFile, String> {
    let color = |(role, color): (&String, &String)| {
        let found = Role::ALL.iter().find(|known| known.as_str() == role);
        let found = found.ok_or_else(|| format!("there is no role {role:?}"))?;
        let color = Rgb::parse(color).ok_or_else(|| format!("{color:?} isn’t a color"))?;
        Ok((*found, color))
    };
    Ok(ThemeFile {
        name: draft.name.clone(),
        base: draft.base.clone(),
        colors: draft
            .colors
            .iter()
            .map(color)
            .collect::<Result<_, String>>()?,
    })
}

fn drawn(file: &ThemeFile, others: &[ThemeFile], path: &Path) -> Result<DrawnTheme, String> {
    let palette = file.resolve(others, path)?;
    Ok(DrawnTheme {
        dark: palette.dark,
        colors: Colors::from(&palette),
        roles: roles(file, others, &palette)?,
    })
}

fn roles(
    file: &ThemeFile,
    others: &[ThemeFile],
    palette: &Palette,
) -> Result<Vec<RoleColor>, String> {
    let (files, root) = file.lineage(others)?;
    // A colour that a file on the way to the built-in theme gives stays, whatever the role follows.
    let is_given = |role: &Role| files[1..].iter().any(|file| file.colors.contains_key(role));
    let of = |role: &Role| RoleColor {
        role: role.as_str(),
        color: palette.color(*role).to_string(),
        own: file.colors.contains_key(role),
        follows: theme::follow(&root.name, *role)
            .filter(|_| !is_given(role))
            .map(|follow| follow.role.as_str()),
    };
    Ok(Role::ALL.iter().map(of).collect())
}

/// Whether a theme file has a comment: a `#` outside the quotes of a name or a colour. A file with a
/// mistake can lack a quote, so each line is read by itself.
fn has_comments(text: &str) -> bool {
    text.lines().any(has_comment)
}

fn has_comment(line: &str) -> bool {
    let mut quote = None;
    let mut letters = line.chars();
    while let Some(letter) = letters.next() {
        match (quote, letter) {
            (None, '#') => return true,
            (None, '"' | '\'') => quote = Some((letter, letters.as_str())),
            (Some(('"', _)), '\\') => _ = letters.next(),
            (Some((open, _)), _) if open == letter => quote = None,
            _ => {}
        }
    }
    // After a quote that nothing closes, only the first `#` can be a colour's.
    quote.is_some_and(|(_, rest)| rest.chars().skip(1).any(|letter| letter == '#'))
}

impl From<&Palette> for Colors {
    fn from(palette: &Palette) -> Self {
        Colors {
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

#[cfg(test)]
mod tests {
    use super::*;

    const INK: &str = "base = \"nord\"\n\n[colors]\naccent_primary = \"#ffb454\"\n";

    fn folder(files: &[(&str, &str)]) -> (tempfile::TempDir, ThemesFolder) {
        let home = tempfile::tempdir().unwrap();
        let folder = ThemesFolder::in_home(home.path());
        std::fs::create_dir_all(&folder.path).unwrap();
        for (name, text) in files {
            std::fs::write(folder.file(name), text).unwrap();
        }
        (home, folder)
    }

    fn own(folder: &ThemesFolder, name: &str) -> Theme {
        let mut themes = folder.load().themes.into_iter();
        themes.find(|theme| theme.name == name).unwrap()
    }

    fn draft(name: &str, base: &str, colors: &[(&str, &str)]) -> DraftTheme {
        let colors = colors.iter();
        DraftTheme {
            name: name.to_string(),
            base: base.to_string(),
            colors: colors
                .map(|(role, color)| (role.to_string(), color.to_string()))
                .collect(),
        }
    }

    fn role(roles: &[RoleColor], name: &str) -> RoleColor {
        roles.iter().find(|role| role.role == name).unwrap().clone()
    }

    #[test]
    fn there_are_osis_ten_and_three_are_light() {
        let light: Vec<_> = builtin()
            .filter(|theme| !theme.dark)
            .map(|theme| theme.name)
            .collect();
        assert_eq!(builtin().count(), 10);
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
        let find = |name: &str| builtin().find(|theme| theme.name == name).unwrap();
        assert!(find(DEFAULT_DARK).dark);
        assert!(!find(DEFAULT_LIGHT).dark);
    }

    #[test]
    fn the_theme_shown_is_the_chosen_one_or_the_one_for_the_system() {
        let (_home, folder) = folder(&[("ink", INK)]);
        let themes = folder.load().themes;
        let mut settings = Settings {
            theme: "ink".into(),
            ..Settings::default()
        };
        assert_eq!(shown(&themes, &settings, false).name, "ink");
        settings.follow_system = true;
        assert_eq!(shown(&themes, &settings, false).name, DEFAULT_LIGHT);
        assert_eq!(shown(&themes, &settings, true).name, DEFAULT_DARK);
    }

    #[test]
    fn a_theme_that_is_not_there_is_shown_as_the_default_one() {
        let mut settings = Settings {
            theme: "gone".into(),
            light_theme: "gone".into(),
            ..Settings::default()
        };
        assert_eq!(shown(&[], &settings, true).name, "catppuccin-mocha");
        settings.follow_system = true;
        assert_eq!(shown(&[], &settings, false).name, "catppuccin-mocha");
    }

    #[test]
    fn the_persons_own_themes_come_after_osis_with_their_mistakes_beside_them() {
        let (_home, folder) = folder(&[
            ("ink", INK),
            ("bad", "base = \"nord\"\n[colors]\naccnt = \"#ffffff\"\n"),
            ("worse", "# mine\nbase = \"nord\n"),
            ("my paper", "# mine\nbase = \"solarized-light\"\n"),
        ]);
        let all = folder.load();
        let names: Vec<_> = all.themes[10..].iter().map(|theme| &theme.title).collect();
        assert_eq!(names, ["ink", "my paper"]);
        assert_eq!(all.themes[10].colors.accent_primary, "#ffb454");
        assert!(!all.themes[11].dark);
        let has_comments = |at: usize| all.themes[at].own.as_ref().unwrap().has_comments;
        assert!(!has_comments(10));
        assert!(has_comments(11));
        let [problem, worse] = &all.problems[..] else {
            panic!("{:?}", all.problems);
        };
        assert!(!problem.has_comments);
        assert!(worse.has_comments);
        assert_eq!(problem.name.as_deref(), Some("bad"));
        assert_eq!(problem.sentence, "there is no role \"accnt\"");
        let place = Path::new("~/.config/circuitry/themes").join("bad.toml:3");
        assert_eq!(
            problem.place.replace('\\', "/"),
            place.display().to_string().replace('\\', "/")
        );
        assert_eq!(all.folder.replace('\\', "/"), "~/.config/circuitry/themes");
    }

    #[test]
    fn a_first_start_has_no_own_themes_and_makes_no_folder() {
        let home = tempfile::tempdir().unwrap();
        let all = ThemesFolder::in_home(home.path()).load();
        assert_eq!((all.themes.len(), all.problems.len()), (10, 0));
        assert_eq!(std::fs::read_dir(home.path()).unwrap().count(), 0);
    }

    #[test]
    fn a_role_says_whether_its_colour_is_its_own_and_what_it_follows() {
        let (_home, folder) = folder(&[
            ("ink", INK),
            (
                "child",
                "base = \"ink\"\n[colors]\nkeyhint_key = \"#112233\"\n",
            ),
        ]);
        let roles = own(&folder, "ink").own.unwrap().roles;
        assert_eq!(roles.len(), Role::ALL.len());
        let accent = role(&roles, "accent_primary");
        assert_eq!((accent.own, accent.follows), (true, None));
        let key = role(&roles, "keyhint_key");
        assert_eq!((key.own, key.follows), (false, Some("accent_primary")));
        assert_eq!(key.color, "#ffb454");
        // What the file gave that it starts from doesn't follow.
        let grandchild = draft("grandchild", "child", &[("accent_primary", "#abcdef")]);
        let roles = folder.draw(&grandchild).unwrap().roles;
        assert_eq!(role(&roles, "keyhint_key").follows, None);
        assert_eq!(role(&roles, "keyhint_key").color, "#112233");
        assert_eq!(role(&roles, "status_running").color, "#abcdef");
    }

    #[test]
    fn a_draft_shows_what_follows_and_writes_nothing() {
        let (_home, folder) = folder(&[]);
        let light = draft("mine", "nord", &[("background", "#fafafa")]);
        let drawn = folder.draw(&light).unwrap();
        assert!(!drawn.dark);
        assert_eq!(drawn.colors.bg_inset, "#f0f0f0");
        for (wrong, sentence) in [
            (draft("mine", "nowhere", &[]), "there is no theme"),
            (draft("mine", "nord", &[("accnt", "#ffffff")]), "no role"),
            (draft("mine", "nord", &[("text", "white")]), "isn’t a color"),
        ] {
            let error = folder.draw(&wrong).unwrap_err();
            assert!(error.contains(sentence), "{error}");
        }
        assert_eq!(folder.load().themes.len(), 10);
    }

    #[test]
    fn a_theme_that_is_made_here_is_osis_too() {
        let (_home, folder) = folder(&[]);
        let mine = draft("mine", "nord", &[("accent_primary", "#ffb454")]);
        folder.create(&mine).unwrap();
        assert_eq!(std::fs::read_to_string(folder.file("mine")).unwrap(), INK);
        // osi reads the folder with this.
        let osis = theme::load_dir(&folder.path).themes;
        assert_eq!(osis[0].name, "mine");
        assert_eq!(Colors::from(&osis[0]), own(&folder, "mine").colors);
        assert!(!own(&folder, "mine").own.unwrap().has_comments);
        for (name, sentence) in [
            ("mine", "already"),
            ("Mine", "tells the two names apart"),
            ("nord", "built-in"),
            ("a/b", "every system"),
        ] {
            let error = folder.create(&draft(name, "nord", &[])).unwrap_err();
            assert!(error.contains(sentence), "{error}");
        }
    }

    #[test]
    fn a_file_that_somebody_changed_meanwhile_is_kept() {
        let (_home, folder) = folder(&[("ink", INK)]);
        let seen = own(&folder, "ink").own.unwrap().version;
        let mine = draft("ink", "nord", &[("text", "#ffffff")]);
        std::fs::write(folder.file("ink"), "base = \"dracula\"\n").unwrap();
        assert_eq!(folder.save(&mine, Some(&seen)), Ok(false));
        assert_eq!(folder.save(&mine, None), Ok(false));
        assert_eq!(own(&folder, "ink").own.unwrap().base, "dracula");
        // Once that was seen, it can be written over; and also a file with a mistake.
        let seen = own(&folder, "ink").own.unwrap().version;
        assert_eq!(folder.save(&mine, Some(&seen)), Ok(true));
        assert_eq!(own(&folder, "ink").colors.text, "#ffffff");
        std::fs::write(folder.file("ink"), "base = ").unwrap();
        let seen = folder.load().problems[0].version.clone();
        assert_eq!(folder.save(&mine, seen.as_ref()), Ok(true));
        // One that is gone is only made again without a version.
        std::fs::remove_file(folder.file("ink")).unwrap();
        assert_eq!(folder.save(&mine, seen.as_ref()), Ok(false));
        assert_eq!(folder.save(&mine, None), Ok(true));
        assert!(folder.save(&draft("../ink", "nord", &[]), None).is_err());
        assert!(folder.save(&draft("ink", "ink", &[]), None).is_err());
    }

    #[test]
    fn a_theme_that_another_one_starts_from_keeps_its_name_and_stays() {
        let (_home, folder) = folder(&[("ink", INK), ("child", "base = \"ink\"\n")]);
        let put_away = |path: &Path| std::fs::remove_file(path).map_err(|e| e.to_string());
        assert!(
            folder
                .rename("ink", "sepia")
                .unwrap_err()
                .contains("“child”")
        );
        let error = folder.delete_with("ink", put_away).unwrap_err();
        assert_eq!(
            error,
            "“child” starts from this theme. Delete that one first."
        );
        folder.delete_with("child", put_away).unwrap();
        folder.rename("ink", "sepia").unwrap();
        assert_eq!(own(&folder, "sepia").colors.accent_primary, "#ffb454");
        assert!(folder.rename("sepia", "terminal").is_err());
        assert!(folder.delete_with("../../config", put_away).is_err());
        folder.delete_with("sepia", put_away).unwrap();
        assert_eq!(folder.load().themes.len(), 10);
    }

    #[test]
    fn a_comment_is_a_number_sign_outside_quotes() {
        assert!(!has_comments(INK));
        assert!(!has_comments("base = 'a#b'\n"));
        assert!(!has_comments("base = \"a\\\"#b\"\n"));
        assert!(has_comments("base = \"nord\" # cold\n"));
        assert!(has_comments("# mine\nbase = 'nord'\n"));
        // In a file that lacks a quote too.
        assert!(has_comments("base = \"nord\n# mine\n"));
        assert!(has_comments("text = \"#ffffff # white\n"));
        assert!(!has_comments("text = \"#ffffff\ndim = \"#808080\"\n"));
    }

    #[derive(Serialize)]
    struct Recorded {
        /// Of each of osi's own themes, every role with its colour and what it follows.
        bases: BTreeMap<String, BTreeMap<&'static str, RecordedRole>>,
        drafts: Vec<(DraftTheme, DrawnTheme)>,
    }

    #[derive(Serialize)]
    struct RecordedRole {
        color: String,
        /// The role, and how much darker or lighter it is on a dark and on a light background.
        follows: Option<(&'static str, f64, f64)>,
    }

    fn recorded_bases() -> BTreeMap<String, BTreeMap<&'static str, RecordedRole>> {
        let role = |base: &Palette, role: Role| RecordedRole {
            color: base.color(role).to_string(),
            follows: theme::follow(&base.name, role)
                .map(|follow| (follow.role.as_str(), follow.dark, follow.light)),
        };
        let bases = theme::builtin().iter().map(|base| {
            let roles = Role::ALL.iter();
            let roles = roles.map(|name| (name.as_str(), role(base, *name)));
            (base.name.clone(), roles.collect())
        });
        bases.collect()
    }

    fn recorded_drafts() -> Vec<(DraftTheme, DrawnTheme)> {
        let drafts = [
            draft(
                "a",
                "nord",
                &[("background", "#fafafa"), ("text", "#3b4252")],
            ),
            draft(
                "b",
                "catppuccin-mocha",
                &[("text", "#c8c8c8"), ("border", "#808080")],
            ),
            draft(
                "c",
                "dracula",
                &[("accent_primary", "#646464"), ("dim", "#909090")],
            ),
            draft(
                "d",
                "gruvbox-light",
                &[("bg_surface", "#e0d0a0"), ("keyhint_key", "#123456")],
            ),
        ];
        let drawn = |draft: DraftTheme| {
            let file = file_of(&draft).unwrap();
            let drawn = drawn(&file, &[], Path::new("")).unwrap();
            (draft, drawn)
        };
        drafts.map(drawn).into()
    }

    /// The page's tests and `pnpm dev` run without this crate, on a copy of what it answers.
    /// `UPDATE_RECORDED=1 cargo test -p studio-core` writes it again.
    #[test]
    fn the_pages_recorded_themes_are_these() {
        let recorded = Recorded {
            bases: recorded_bases(),
            drafts: recorded_drafts(),
        };
        let builtin: Vec<Theme> = builtin().collect();
        for (name, now) in [
            ("themes", serde_json::to_string_pretty(&builtin)),
            ("theme-roles", serde_json::to_string_pretty(&recorded)),
        ] {
            let now = now.unwrap() + "\n";
            let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/../../app/src/core");
            let path = format!("{folder}/recorded-{name}.json");
            if std::env::var_os("UPDATE_RECORDED").is_some() {
                std::fs::write(&path, &now).unwrap();
            }
            let recorded = std::fs::read_to_string(&path).unwrap_or_default();
            assert_eq!(recorded.replace("\r\n", "\n"), now, "{name}");
        }
    }
}
