//! Colour themes: osi's ten built-in ones, and your own as files.
//!
//! A [`Palette`] is a theme's colours as plain RGB, one for each
//! [`Role`]; a front end draws with roles, never with a colour of its
//! own. Your own themes are [`ThemeFile`]s, one TOML file for each in
//! [`themes_dir`]:
//!
//! ```toml
//! base = "nord"
//!
//! [colors]
//! accent_primary = "#ffb454"
//! ```
//!
//! A file names only what it changes. A role it doesn't name keeps
//! the base's colour, unless the role it follows ([`FOLLOWS`],
//! [`BASE_FOLLOWS`]) has changed: then it follows that one.

mod palettes;

use std::collections::BTreeMap;
use std::fmt;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use serde::{Serialize, Serializer};
use toml::Spanned;
use toml::de::{DeTable, DeValue};

/// The name osi gives to drawing with the terminal's own colours. It
/// has no palette, but a theme file can't take its name.
const TERMINAL: &str = "terminal";

/// One colour, written `#rrggbb`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rgb(pub u8, pub u8, pub u8);

impl Rgb {
    /// Reads `#rrggbb`, in either case; nothing else is a colour.
    pub fn parse(text: &str) -> Option<Rgb> {
        let digits = text.strip_prefix('#')?;
        if digits.len() != 6 || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let [_, r, g, b] = u32::from_str_radix(digits, 16).ok()?.to_be_bytes();
        Some(Rgb(r, g, b))
    }

    /// Every channel times `factor`: darker below 1, lighter above.
    fn shade(self, factor: f64) -> Rgb {
        let scale = |c: u8| (f64::from(c) * factor).round().clamp(0.0, 255.0) as u8;
        Rgb(scale(self.0), scale(self.1), scale(self.2))
    }

    /// Whether this is a dark background, by its perceived lightness
    /// (Rec. 601 luma).
    fn is_dark(self) -> bool {
        let luma = 299 * u32::from(self.0) + 587 * u32::from(self.1) + 114 * u32::from(self.2);
        luma < 128_000
    }
}

impl fmt::Display for Rgb {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "#{:02x}{:02x}{:02x}", self.0, self.1, self.2)
    }
}

impl Serialize for Rgb {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

/// Where a theme is from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Origin {
    BuiltIn,
    File(#[serde(serialize_with = "path_text")] PathBuf),
}

/// serde refuses a path that isn't UTF-8; a listing shows it anyway.
fn path_text<S: Serializer>(path: &Path, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.collect_str(&path.display())
}

/// The roles, once: [`Role`] and the fields of [`Palette`] are the
/// same list.
macro_rules! roles {
    ($($(#[$doc:meta])* $role:ident $field:ident,)*) => {
        /// What a colour is for. A theme file names a role as
        /// [`Role::as_str`] does.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
        pub enum Role {
            $($(#[$doc])* $role,)*
        }

        impl Role {
            pub const ALL: &'static [Role] = &[$(Role::$role,)*];

            pub fn as_str(self) -> &'static str {
                match self {
                    $(Role::$role => stringify!($field),)*
                }
            }
        }

        /// A theme: one colour for each [`Role`].
        #[derive(Debug, Clone, PartialEq, Eq, Serialize)]
        pub struct Palette {
            pub name: String,
            pub origin: Origin,
            /// Whether `background` is dark.
            pub dark: bool,
            $($(#[$doc])* pub $field: Rgb,)*
        }

        impl Palette {
            pub fn color(&self, role: Role) -> Rgb {
                match role {
                    $(Role::$role => self.$field,)*
                }
            }

            fn from_colors(name: &str, origin: Origin, color: impl Fn(Role) -> Rgb) -> Palette {
                Palette {
                    name: name.to_string(),
                    origin,
                    dark: color(Role::Background).is_dark(),
                    $($field: color(Role::$role),)*
                }
            }
        }
    };
}

roles! {
    Background background,
    Text text,
    Border border,
    BorderFocused border_focused,
    Dim dim,
    StatusPending status_pending,
    StatusRunning status_running,
    StatusDone status_done,
    StatusFailed status_failed,
    StatusFailedHandled status_failed_handled,
    StatusSkipped status_skipped,
    StatusCancelled status_cancelled,
    StatusAborted status_aborted,
    Error error,
    /// A warning-level report, which is no step's status.
    Warning warning,
    TokenIn token_in,
    TokenOut token_out,
    /// Text over a fill in one of the status colours.
    OnAccent on_accent,
    /// The tint behind something that just changed.
    Highlight highlight,
    IconTraceOk icon_trace_ok,
    IconTraceFailed icon_trace_failed,
    IconTraceCancelled icon_trace_cancelled,
    BgInset bg_inset,
    BgSurface bg_surface,
    FgMuted fg_muted,
    /// Running, the Now band, token bars, keys, the cursor.
    AccentPrimary accent_primary,
    /// Decisions, loops, the screen's name.
    AccentSecondary accent_secondary,
    SelectionBg selection_bg,
    SelectionFg selection_fg,
    StatusInfo status_info,
    StatusbarBg statusbar_bg,
    StatusbarFg statusbar_fg,
    KeyhintKey keyhint_key,
    KeyhintDesc keyhint_desc,
}

/// The role another one takes its colour from, and how much darker or
/// lighter it is there, on a dark and on a light background.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Follow {
    pub role: Role,
    pub dark: f64,
    pub light: f64,
}

const fn same(role: Role) -> Follow {
    shade(role, 1.0, 1.0)
}

const fn shade(role: Role, dark: f64, light: f64) -> Follow {
    Follow { role, dark, light }
}

/// Which role follows which. The roles that aren't here are the main
/// ones, which a theme file sets: `background`, `text`, `dim`,
/// `status_done`, `error`, `warning`, `on_accent`, `bg_surface`,
/// `accent_primary`, `accent_secondary` and `status_info`.
///
/// The shades are Catppuccin Mocha's own ratios, the theme osi's
/// screens were designed in, and their counterparts on a light
/// background.
const FOLLOWS: &[(Role, Follow)] = &[
    (Role::BgInset, shade(Role::Background, 0.8, 0.96)),
    (Role::StatusbarBg, shade(Role::Background, 0.8, 0.96)),
    (Role::FgMuted, shade(Role::Text, 0.81, 1.19)),
    (Role::StatusbarFg, shade(Role::Text, 0.91, 1.09)),
    (Role::SelectionFg, same(Role::Text)),
    (Role::KeyhintDesc, same(Role::Text)),
    (Role::StatusPending, same(Role::Dim)),
    (Role::StatusSkipped, same(Role::Dim)),
    (Role::Border, same(Role::BgSurface)),
    (Role::Highlight, same(Role::BgSurface)),
    (Role::SelectionBg, shade(Role::BgSurface, 1.15, 0.9)),
    (Role::BorderFocused, same(Role::StatusInfo)),
    (Role::StatusRunning, same(Role::AccentPrimary)),
    (Role::TokenIn, same(Role::AccentPrimary)),
    (Role::KeyhintKey, same(Role::AccentPrimary)),
    (Role::TokenOut, same(Role::StatusDone)),
    (Role::IconTraceOk, same(Role::StatusDone)),
    (Role::StatusFailed, same(Role::Error)),
    (Role::StatusCancelled, same(Role::Error)),
    (Role::StatusAborted, same(Role::Error)),
    (Role::IconTraceFailed, same(Role::Error)),
    (Role::StatusFailedHandled, same(Role::Warning)),
    (Role::IconTraceCancelled, same(Role::Warning)),
];

/// Where a built-in theme differs from [`FOLLOWS`]; `None` is a main
/// role there. It holds for every theme that starts from it.
const BASE_FOLLOWS: &[(&str, Role, Option<Follow>)] = &[
    ("dracula", Role::Border, Some(same(Role::Dim))),
    ("dracula", Role::StatusInfo, Some(same(Role::AccentPrimary))),
    (
        "dracula",
        Role::BorderFocused,
        Some(shade(Role::AccentPrimary, 1.1, 1.1)),
    ),
    ("catppuccin-mocha", Role::Border, None),
    ("catppuccin-mocha", Role::BorderFocused, None),
    (
        "catppuccin-mocha",
        Role::OnAccent,
        Some(same(Role::Background)),
    ),
    (
        "catppuccin-latte",
        Role::BorderFocused,
        Some(same(Role::AccentSecondary)),
    ),
];

/// What `role` follows in a theme that starts from the built-in
/// `base`; `None` for a main role.
pub fn follow(base: &str, role: Role) -> Option<Follow> {
    match BASE_FOLLOWS.iter().find(|f| f.0 == base && f.1 == role) {
        Some(own) => own.2,
        None => FOLLOWS.iter().find(|f| f.0 == role).map(|f| f.1),
    }
}

/// The ten built-in themes, in the order osi lists them.
pub fn builtin() -> &'static [Palette] {
    static BUILTIN: LazyLock<Vec<Palette>> = LazyLock::new(palettes::all);
    &BUILTIN
}

/// What is wrong with a theme file, in one sentence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Problem {
    #[serde(serialize_with = "path_text")]
    pub path: PathBuf,
    /// Counted from 1; `None` when it isn't about one line.
    pub line: Option<usize>,
    pub message: String,
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:", self.path.display())?;
        if let Some(line) = self.line {
            write!(f, "{line}:")?;
        }
        write!(f, " {}", self.message)
    }
}

/// A theme of your own: what its file says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThemeFile {
    /// The file's name without `.toml`.
    pub name: String,
    /// The theme it starts from, a built-in one or another file.
    pub base: String,
    pub colors: BTreeMap<Role, Rgb>,
}

impl ThemeFile {
    /// Reads the text of the theme file at `path`, which names it.
    pub fn parse(text: &str, path: &Path) -> Result<ThemeFile, Problem> {
        parse_with_base_line(text, path).map(|(file, _)| file)
    }

    /// Where this theme comes from: itself and the files it starts
    /// from, the nearest one first, and the built-in theme they lead
    /// to. `others` are the files a base may be one of. The error is a
    /// sentence about its base.
    pub fn lineage<'a>(
        &'a self,
        others: &'a [ThemeFile],
    ) -> Result<(Vec<&'a ThemeFile>, &'static Palette), String> {
        let mut files = vec![self];
        let mut wanted = &self.base;
        loop {
            if let Some(root) = builtin().iter().find(|p| p.name == *wanted) {
                return Ok((files, root));
            }
            if files.iter().any(|f| f.name == *wanted) {
                return Err(format!(
                    "its base leads back to {wanted:?}, never to a built-in theme"
                ));
            }
            let Some(file) = others.iter().find(|f| f.name == *wanted) else {
                let names: Vec<&str> = builtin().iter().map(|p| p.name.as_str()).collect();
                return Err(format!(
                    "there is no theme {wanted:?} to start from; the built-in ones are {}",
                    names.join(", ")
                ));
            };
            files.push(file);
            wanted = &file.base;
        }
    }

    /// The colours of this theme. `path` is where it is; `others` and
    /// the error are those of [`ThemeFile::lineage`].
    pub fn resolve(&self, others: &[ThemeFile], path: &Path) -> Result<Palette, String> {
        let (files, root) = self.lineage(others)?;
        let mut colors: BTreeMap<Role, Rgb> = BTreeMap::new();
        for file in files.iter().rev() {
            colors.extend(&file.colors);
        }
        let dark = colors
            .get(&Role::Background)
            .map_or(root.dark, |c| c.is_dark());
        Ok(Palette::from_colors(
            &self.name,
            Origin::File(path.to_path_buf()),
            |role| resolve_role(root, &colors, dark, role),
        ))
    }

    /// The text of the file, which [`ThemeFile::parse`] reads back.
    pub fn to_toml(&self) -> String {
        // A JSON string is a TOML one too.
        let mut text = format!(
            "base = {}\n\n[colors]\n",
            serde_json::Value::from(self.base.as_str())
        );
        for (role, color) in &self.colors {
            text.push_str(&format!("{} = \"{color}\"\n", role.as_str()));
        }
        text
    }
}

/// A role's colour in a theme that starts from `root`: the one the
/// file names, else the one it follows if that has changed, else
/// `root`'s.
fn resolve_role(root: &Palette, colors: &BTreeMap<Role, Rgb>, dark: bool, role: Role) -> Rgb {
    if let Some(color) = colors.get(&role) {
        return *color;
    }
    let Some(follow) = follow(&root.name, role) else {
        return root.color(role);
    };
    let followed = resolve_role(root, colors, dark, follow.role);
    if followed == root.color(follow.role) {
        return root.color(role);
    }
    followed.shade(if dark { follow.dark } else { follow.light })
}

/// [`ThemeFile::parse`], with the line `base` is on, for a base that
/// turns out not to be a theme.
fn parse_with_base_line(text: &str, path: &Path) -> Result<(ThemeFile, usize), Problem> {
    let problem = |line: Option<usize>, message: String| Problem {
        path: path.to_path_buf(),
        line,
        message,
    };
    let line_at = |offset: usize| {
        let before = &text.as_bytes()[..offset.min(text.len())];
        before.iter().filter(|b| **b == b'\n').count() + 1
    };
    let name = path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .ok_or_else(|| problem(None, "the file's name isn't UTF-8 text".to_string()))?;
    check_name(name).map_err(|message| problem(None, message))?;

    let table = DeTable::parse(text).map_err(|err| {
        let message = err.message().replace('\n', " ");
        problem(
            err.span().map(|span| line_at(span.start)),
            format!("this isn't valid TOML: {message}"),
        )
    })?;
    let mut base = None;
    let mut colors = BTreeMap::new();
    for (key, value) in in_file_order(table.get_ref()) {
        let line = line_at(key.span().start);
        match key.get_ref().as_ref() {
            "base" => {
                let name = value.get_ref().as_str().ok_or_else(|| {
                    problem(Some(line), "base is the name of a theme, in quotes".into())
                })?;
                base = Some((name.to_string(), line));
            }
            "colors" => {
                let table = value.get_ref().as_table().ok_or_else(|| {
                    problem(Some(line), "colors is a table, written [colors]".into())
                })?;
                for (key, value) in in_file_order(table) {
                    let line = Some(line_at(key.span().start));
                    let name = key.get_ref().as_ref();
                    let role = Role::ALL.iter().find(|r| r.as_str() == name);
                    let role =
                        role.ok_or_else(|| problem(line, format!("there is no role {name:?}")))?;
                    let color = value.get_ref().as_str().and_then(Rgb::parse);
                    let color = color.ok_or_else(|| {
                        problem(line, format!("{name} needs a colour like \"#1e1e2e\""))
                    })?;
                    colors.insert(*role, color);
                }
            }
            other => {
                return Err(problem(
                    Some(line),
                    format!("a theme file has base and [colors], not {other:?}"),
                ));
            }
        }
    }
    let Some((base, line)) = base else {
        return Err(problem(
            None,
            "base is missing, the name of the theme to start from".into(),
        ));
    };
    let name = name.to_string();
    Ok((ThemeFile { name, base, colors }, line))
}

/// A table's keys as they are in the file, so that the first mistake is
/// the one reported.
fn in_file_order<'a, 'i>(
    table: &'a DeTable<'i>,
) -> Vec<(
    &'a Spanned<toml::de::DeString<'i>>,
    &'a Spanned<DeValue<'i>>,
)> {
    let mut entries: Vec<_> = table.iter().collect();
    entries.sort_by_key(|(key, _)| key.span().start);
    entries
}

/// Whether a theme file can have this name, on every system: the file
/// may be copied to another one. The error is a sentence.
pub fn check_name(name: &str) -> Result<(), String> {
    let taken = |other: &str| other.eq_ignore_ascii_case(name);
    if taken(TERMINAL) || builtin().iter().any(|p| taken(&p.name)) {
        return Err(format!("{name:?} is the name of a built-in theme"));
    }
    let bad = |c: char| c.is_control() || r#"<>:"/\|?*"#.contains(c);
    if name.is_empty() || name.starts_with('.') || name.ends_with(['.', ' ']) || name.contains(bad)
    {
        return Err(format!(
            "{name:?} can't be the name of a theme: it needs one that is a file's name on every \
             system, without any of < > : \" / \\ | ? * or a dot at either end"
        ));
    }
    if is_windows_device(name) {
        return Err(format!(
            "{name:?} can't be the name of a theme: Windows keeps it for a device"
        ));
    }
    Ok(())
}

/// `CON`, `NUL`, `COM1`, ... with or without an extension.
fn is_windows_device(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name).trim_end();
    let stem = stem.to_ascii_uppercase();
    if ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"].contains(&stem.as_str()) {
        return true;
    }
    let port = stem
        .strip_prefix("COM")
        .or_else(|| stem.strip_prefix("LPT"));
    let mut digits = port.unwrap_or_default().chars();
    digits.next().is_some_and(|c| "123456789¹²³".contains(c)) && digits.next().is_none()
}

/// The folder of your own themes: `themes` beside Circuitry's user
/// config. `None` without a home directory.
pub fn themes_dir() -> Option<PathBuf> {
    let config = electricity_config::global_config_path(&std::env::home_dir()?);
    Some(config.with_file_name("themes"))
}

/// What [`load_dir`] found: the themes, by name, and what is wrong with
/// the files that aren't one.
#[derive(Debug, Default)]
pub struct Loaded {
    pub themes: Vec<Palette>,
    pub problems: Vec<Problem>,
}

/// Reads every `*.toml` of `dir`, which needn't exist. A bad file is a
/// problem and never stops the others.
pub fn load_dir(dir: &Path) -> Loaded {
    let mut loaded = Loaded::default();
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(err) => {
            if err.kind() != std::io::ErrorKind::NotFound {
                loaded.problems.push(unreadable(dir, &err));
            }
            return loaded;
        }
    };
    let mut paths: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
    paths.retain(|path| {
        // Not the hidden files that editors and file systems leave.
        let hidden = path
            .file_name()
            .is_some_and(|name| name.as_encoded_bytes().starts_with(b"."));
        !hidden && path.extension().is_some_and(|ext| ext == "toml")
    });
    paths.sort();

    let mut files = Vec::new();
    let mut origins = Vec::new();
    for path in paths {
        let read = read_text(&path).and_then(|text| parse_with_base_line(&text, &path));
        match read {
            Ok((file, base_line)) => {
                files.push(file);
                origins.push((path, base_line));
            }
            Err(problem) => loaded.problems.push(problem),
        }
    }
    for (file, (path, base_line)) in files.iter().zip(&origins) {
        match file.resolve(&files, path) {
            Ok(palette) => loaded.themes.push(palette),
            Err(message) => loaded.problems.push(Problem {
                path: path.clone(),
                line: Some(*base_line),
                message,
            }),
        }
    }
    loaded.problems.sort_by(|a, b| a.path.cmp(&b.path));
    loaded
}

fn unreadable(path: &Path, err: &std::io::Error) -> Problem {
    Problem {
        path: path.to_path_buf(),
        line: None,
        message: format!("it can't be read: {err}"),
    }
}

/// Reads a regular file's text: opening a pipe would wait for a writer.
fn read_text(path: &Path) -> Result<String, Problem> {
    let read = || {
        if !std::fs::metadata(path)?.is_file() {
            return Err(std::io::Error::other("it isn't a file"));
        }
        std::fs::read(path)
    };
    let bytes = read().map_err(|err| unreadable(path, &err))?;
    String::from_utf8(bytes).map_err(|err| {
        let before = &err.as_bytes()[..err.utf8_error().valid_up_to()];
        Problem {
            path: path.to_path_buf(),
            line: Some(before.iter().filter(|&&byte| byte == b'\n').count() + 1),
            message: "it isn't UTF-8 text".to_string(),
        }
    })
}

/// The theme in `dir` whose name is `name` in other letters (`Ink` for
/// `ink`): most disks of macOS and Windows take both for one file.
fn same_but_for_case(dir: &Path, name: &str) -> Option<String> {
    let entries = std::fs::read_dir(dir).ok()?;
    let mut names = entries.flatten().filter_map(|entry| {
        let file = entry.file_name().into_string().ok()?;
        Some(file.strip_suffix(".toml")?.to_string())
    });
    names.find(|other| other != name && other.to_lowercase() == name.to_lowercase())
}

/// Writes a theme file into `dir`, over the one with its name if there
/// is one, and returns its path. A reader sees the old file or the new
/// one, never a part of it. A name that another theme has in capitals or
/// small letters is refused.
pub fn save(dir: &Path, file: &ThemeFile) -> Result<PathBuf, Problem> {
    let path = path_for(dir, &file.name, None)?;
    let write = || -> std::io::Result<()> {
        std::fs::create_dir_all(dir)?;
        // A theme that is a link into another folder stays one.
        let target = std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
        let mut tmp = tempfile::NamedTempFile::new_in(target.parent().unwrap_or(dir))?;
        tmp.write_all(file.to_toml().as_bytes())?;
        tmp.as_file().sync_all()?;
        tmp.persist(&target).map_err(|err| err.error)?;
        Ok(())
    };
    write().map_err(|err| about(&path, format!("it can't be written: {err}")))?;
    Ok(path)
}

/// [`save`] for a new theme: a name that is taken is refused.
pub fn create(dir: &Path, file: &ThemeFile) -> Result<PathBuf, Problem> {
    not_taken(&path_for(dir, &file.name, None)?, &file.name)?;
    save(dir, file)
}

/// Gives the theme `from` in `dir` another name, and returns its new
/// path. What is in its file stays as it is. A name that is taken is
/// refused.
pub fn rename(dir: &Path, from: &str, to: &str) -> Result<PathBuf, Problem> {
    let old = path_for(dir, from, None)?;
    let new = path_for(dir, to, Some(from))?;
    // `ink` can become `Ink`, which is the same file on many disks.
    if from.to_lowercase() != to.to_lowercase() {
        not_taken(&new, to)?;
    }
    std::fs::rename(&old, &new)
        .map_err(|err| about(&old, format!("it can't be renamed: {err}")))?;
    Ok(new)
}

/// The file of a theme called `name` in `dir`, unless it can't have that
/// name. `itself` is the theme that is about to get it.
fn path_for(dir: &Path, name: &str, itself: Option<&str>) -> Result<PathBuf, Problem> {
    check_name(name).map_err(|message| about(dir, message))?;
    let path = dir.join(format!("{name}.toml"));
    match same_but_for_case(dir, name).filter(|other| itself != Some(other)) {
        Some(other) => Err(about(
            &path,
            format!("there is a theme {other:?}, and not every system tells the two names apart"),
        )),
        None => Ok(path),
    }
}

fn not_taken(path: &Path, name: &str) -> Result<(), Problem> {
    match std::fs::symlink_metadata(path) {
        Ok(_) => Err(about(path, format!("there is a theme {name:?} already"))),
        Err(_) => Ok(()),
    }
}

/// A problem that isn't about one line.
fn about(path: &Path, message: String) -> Problem {
    Problem {
        path: path.to_path_buf(),
        line: None,
        message,
    }
}

#[cfg(test)]
mod tests;
