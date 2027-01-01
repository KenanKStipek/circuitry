//! Why a paused run can't go on, in as many words as a line has room for. `cof answer` has room for
//! all of them; a status line has it for the reason, and for the command that helps, if it fits.

use std::fmt;
use std::path::{MAIN_SEPARATOR, Path};

pub use electricity::paused_run::WhyNot;
use electricity_ask::one_line;

use crate::names::{display_width, truncate_display_width, truncate_display_width_middle};

const CANNOT: &str = "can't go on: ";
/// The least that is left of the run's name. With less room, it isn't named.
const LEAST_NAME: usize = 12;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CannotGoOn {
    /// What has become of the run's own files.
    Run(WhyNot),
    /// That there is no engine for it.
    Engine(String),
}

/// All of it, as `cof answer` says it.
impl fmt::Display for CannotGoOn {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CannotGoOn::Run(why) => f.write_str(&one_line(&why.to_string())),
            CannotGoOn::Engine(why) => f.write_str(why),
        }
    }
}

impl CannotGoOn {
    /// The whole reason, without the command.
    pub fn reason(&self) -> String {
        self.reason_in(usize::MAX, home().as_deref())
    }

    /// What goes on with the run all the same.
    pub fn command(&self) -> Option<String> {
        match self {
            CannotGoOn::Run(WhyNot::DocumentHasChanged { command, .. }) => Some(one_line(command)),
            _ => None,
        }
    }

    /// `Release notes can't go on: release.yml has changed. All the same: cof run --resume …` in at most
    /// *width* cells. The command is whole or not there. The name of the *run* is cut, or left out, if
    /// the two need the room. It is empty where only one run is shown.
    pub fn line(&self, run: &str, width: usize) -> String {
        self.line_at(run, width, home().as_deref())
    }

    fn line_at(&self, run: &str, width: usize, home: Option<&Path>) -> String {
        let command = self.command().map(|it| format!(". All the same: {it}"));
        let with_command = command.and_then(|command| {
            let width = width.checked_sub(display_width(&command))?;
            let fits = width >= self.least_width();
            fits.then(|| self.without_command_at(run, width, home) + &command)
        });
        with_command.unwrap_or_else(|| self.without_command_at(run, width, home))
    }

    /// The same for a place that has the command in a row of its own.
    pub fn line_without_command(&self, run: &str, width: usize) -> String {
        self.without_command_at(run, width, home().as_deref())
    }

    fn without_command_at(&self, run: &str, width: usize, home: Option<&Path>) -> String {
        let room = width.saturating_sub(self.least_width() + 1);
        let is_named = !run.is_empty() && (display_width(run) <= room || room >= LEAST_NAME);
        let name = match is_named {
            true => format!("{} ", truncate_display_width(run, room)),
            false => String::new(),
        };
        let room = width.saturating_sub(display_width(&name) + display_width(CANNOT));
        let line = format!("{name}{CANNOT}{}", self.reason_in(room, home));
        truncate_display_width(&line, width)
    }

    fn least_width(&self) -> usize {
        display_width(CANNOT) + display_width(&self.least_reason())
    }

    /// The shortest reason that has the names a person needs.
    fn least_reason(&self) -> String {
        let last_of = |path: &Path| match path.file_name() {
            Some(name) => format!("⋯{MAIN_SEPARATOR}{}", one_line(&name.to_string_lossy())),
            None => String::new(),
        };
        match self {
            CannotGoOn::Run(WhyNot::DocumentHasGone(document)) => {
                let folder = document.parent().map(last_of).unwrap_or_default();
                gone_from(&name_of(document), &folder)
            }
            CannotGoOn::Run(WhyNot::FolderHasGone(folder)) => {
                folder_has_gone(&last_of(Path::new(folder)))
            }
            CannotGoOn::Run(WhyNot::NotSaved) => self.reason_in(0, None),
            CannotGoOn::Run(WhyNot::VariablesNotSet(names)) if names.len() > 1 => {
                format!(
                    "{} and {} more aren't set",
                    one_line(&names[0]),
                    names.len() - 1
                )
            }
            _ => self.reason_in(usize::MAX, None),
        }
    }

    /// The reason in *room* cells, or in a few more if there are too few for any.
    fn reason_in(&self, room: usize, home: Option<&Path>) -> String {
        match self {
            CannotGoOn::Engine(why) => truncate_display_width(why, room),
            CannotGoOn::Run(WhyNot::NotSaved) => {
                let whole = "the program that started it didn't save how to repeat it";
                match display_width(whole) <= room {
                    true => whole.to_string(),
                    false => "nobody saved how to repeat it".to_string(),
                }
            }
            CannotGoOn::Run(WhyNot::FolderHasGone(folder)) => {
                let room = room.saturating_sub(display_width(&folder_has_gone(" ")) - 1);
                let folder = shortened(Path::new(folder), room, home);
                folder_has_gone(&folder.unwrap_or_default())
            }
            CannotGoOn::Run(WhyNot::DocumentHasGone(document)) => {
                let name = name_of(document);
                let folder_room = room.saturating_sub(display_width(&gone_from(&name, " ")) - 1);
                let folder = document.parent();
                let folder = folder.and_then(|folder| shortened(folder, folder_room, home));
                match folder.filter(|folder| !folder.is_empty()) {
                    Some(folder) => gone_from(&name, &folder),
                    None => name_and(&name, " has gone", room),
                }
            }
            CannotGoOn::Run(WhyNot::DocumentHasChanged { document, .. }) => {
                name_and(&name_of(document), " has changed", room)
            }
            CannotGoOn::Run(WhyNot::VariablesNotSet(names)) => {
                let is_or_are = match names.len() {
                    1 => " isn't set",
                    _ => " aren't set",
                };
                let whole = names.join(", ");
                let more = format!("{} and {} more", names[0], names.len() - 1);
                let fits = display_width(&whole) + display_width(is_or_are) <= room;
                let names = if fits || names.len() == 1 {
                    whole
                } else {
                    more
                };
                name_and(&one_line(&names), is_or_are, room)
            }
        }
    }
}

fn home() -> Option<std::path::PathBuf> {
    std::env::home_dir().filter(|home| !home.as_os_str().is_empty())
}

fn name_of(document: &Path) -> String {
    let name = document.file_name().unwrap_or(document.as_os_str());
    one_line(&name.to_string_lossy())
}

/// What has become of it stays, whatever is cut of its name.
fn name_and(name: &str, what: &str, room: usize) -> String {
    let name = truncate_display_width_middle(name, room.saturating_sub(display_width(what)));
    format!("{name}{what}")
}

fn gone_from(name: &str, folder: &str) -> String {
    match folder {
        "" => format!("{name} has gone"),
        folder => format!("{name} has gone from {folder}"),
    }
}

fn folder_has_gone(folder: &str) -> String {
    match folder {
        "" => "its folder has gone".to_string(),
        folder => format!("its folder {folder} has gone"),
    }
}

/// `~/Projects/⋯/site`: *folder* in at most *room* cells, without folders of its middle. None if not
/// even its last one fits.
fn shortened(folder: &Path, room: usize, home: Option<&Path>) -> Option<String> {
    let below_home = home.and_then(|home| folder.strip_prefix(home).ok());
    let folder = match below_home {
        Some(below) => Path::new("~").join(below),
        None => folder.to_path_buf(),
    };
    // Without a `/` at its end.
    let folder: std::path::PathBuf = folder.components().collect();
    let whole = one_line(&folder.to_string_lossy());
    let fits = |text: &String| display_width(text) <= room;
    if fits(&whole) {
        return Some(whole);
    }
    let separator = MAIN_SEPARATOR.to_string();
    let parts: Vec<&str> = whole.split(MAIN_SEPARATOR).collect();
    let kept = |count: usize| {
        let (first, last) = (count.div_ceil(2), count / 2);
        let (first, last) = (&parts[..first], &parts[parts.len() - last..]);
        [first, &["⋯"], last].concat().join(&separator)
    };
    let last = || format!("⋯{separator}{}", parts.last().unwrap_or(&""));
    let mut shorter = (2..parts.len()).rev().map(kept);
    shorter.find(fits).or_else(|| Some(last()).filter(fits))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    const HOME: &str = "/home/ada";
    const COMMAND: &str = "cof run --resume c58217d4 --force";

    fn changed(document: &str) -> CannotGoOn {
        CannotGoOn::Run(WhyNot::DocumentHasChanged {
            document: PathBuf::from(document),
            command: COMMAND.to_string(),
        })
    }

    fn gone(document: &str) -> CannotGoOn {
        CannotGoOn::Run(WhyNot::DocumentHasGone(PathBuf::from(document)))
    }

    fn folder_gone(folder: &str) -> CannotGoOn {
        CannotGoOn::Run(WhyNot::FolderHasGone(folder.to_string()))
    }

    fn line(why: &CannotGoOn, run: &str, width: usize) -> String {
        why.line_at(run, width, Some(Path::new(HOME)))
    }

    #[test]
    fn the_command_is_whole_or_not_there_and_the_name_of_the_file_always() {
        let why = changed("/home/ada/Projects/site/release.yml");
        let whole = format!("can't go on: release.yml has changed. All the same: {COMMAND}");
        let short = "can't go on: release.yml has changed";
        assert_eq!(line(&why, "", whole.len()), whole);
        assert_eq!(line(&why, "", whole.len() - 1), short);
        assert_eq!(line(&why, "", short.len()), short);
        assert_eq!(line(&why, "", 31), "can't go on: rel⋯ml has changed");
    }

    /// The list has the whole name of the run.
    #[test]
    fn the_name_of_the_run_gives_way_to_the_reason_and_to_the_command() {
        let why = changed("release.yml");
        let run = "Release notes of the web site";
        let whole = line(&why, run, 200);
        let line_with_command = line(&why, "", 200);
        assert_eq!(whole, format!("{run} {line_with_command}"));
        for width in 20..whole.len() {
            let line = line(&why, run, width);
            assert!(display_width(&line) <= width, "{width}: {line}");
            let reason = "can't go on: release.yml has changed";
            assert!(line.contains(reason) || width < reason.len(), "{line}");
            assert_eq!(line.contains(". All"), line.ends_with(COMMAND), "{line}");
            let has_room = width >= line_with_command.len();
            assert_eq!(line.ends_with(COMMAND), has_room, "{width}: {line}");
        }
        // The list has the run's name as well, and the command is nowhere else.
        assert_eq!(line(&why, run, line_with_command.len()), line_with_command);
        let cut = "Release not⋯ can't go on: release.yml has changed";
        assert_eq!(line(&why, run, display_width(cut)), cut);
        assert_eq!(line(&why, run, display_width(cut) - 1), &cut[15..]);
    }

    #[test]
    fn a_folder_is_cut_in_its_middle() {
        let why = folder_gone("/home/ada/Projects/clients/north/web/site/");
        let says = |width| line(&why, "", width);
        let whole = "can't go on: its folder ~/Projects/clients/north/web/site has gone";
        assert_eq!(says(80), whole);
        let cuts = [
            "can't go on: its folder ~/Projects/clients/⋯/web/site has gone",
            "can't go on: its folder ~/Projects/⋯/web/site has gone",
            "can't go on: its folder ~/Projects/⋯/site has gone",
            "can't go on: its folder ~/⋯/site has gone",
            "can't go on: its folder ⋯/site has gone",
            "can't go on: its folder has gone",
        ];
        let mut before = whole;
        for cut in cuts {
            assert_eq!(says(display_width(before) - 1), cut);
            assert_eq!(says(display_width(cut)), cut);
            before = cut;
        }
        let elsewhere = line(&folder_gone("/srv/work/clients/site"), "", 45);
        assert_eq!(elsewhere, "can't go on: its folder /srv/⋯/site has gone");
        assert_eq!(
            line(&folder_gone(""), "", 80),
            "can't go on: its folder has gone"
        );
        assert_eq!(
            line(&folder_gone(HOME), "", 80),
            "can't go on: its folder ~ has gone"
        );
    }

    #[test]
    fn a_document_that_has_gone_is_named_first_and_then_its_folder() {
        let why = gone("/home/ada/Projects/clients/site/release.yml");
        let says = |width| line(&why, "Notes", width);
        let whole = "Notes can't go on: release.yml has gone from ~/Projects/clients/site";
        assert_eq!(says(80), whole);
        let cut = "Notes can't go on: release.yml has gone from ~/Projects/⋯/site";
        assert_eq!(says(whole.len() - 1), cut);
        assert_eq!(says(39), "can't go on: release.yml has gone");
        assert_eq!(
            line(&gone("release.yml"), "", 80),
            "can't go on: release.yml has gone"
        );
    }

    #[test]
    fn the_other_reasons_are_said_at_every_width() {
        let engine = CannotGoOn::Engine("cof isn't installed".to_string());
        let run = "this run";
        assert_eq!(
            line(&engine, run, 80),
            "this run can't go on: cof isn't installed"
        );
        assert_eq!(line(&engine, run, 35), "can't go on: cof isn't installed");
        let not_saved = CannotGoOn::Run(WhyNot::NotSaved);
        let whole = "can't go on: the program that started it didn't save how to repeat it";
        assert_eq!(line(&not_saved, "", 80), whole);
        let short = "Notes can't go on: nobody saved how to repeat it";
        assert_eq!(line(&not_saved, "Notes", whole.len()), short);
    }

    #[test]
    fn a_variable_that_is_not_set_is_named() {
        let not_set = |names: &[&str]| {
            let names = names.iter().map(|name| name.to_string());
            CannotGoOn::Run(WhyNot::VariablesNotSet(names.collect()))
        };
        let one = not_set(&["PAY_TOKEN"]);
        assert_eq!(
            line(&one, "Notes", 80),
            "Notes can't go on: PAY_TOKEN isn't set"
        );
        let whole = "It needs the environment variable PAY_TOKEN, which isn't set here.";
        assert_eq!(one.to_string(), whole);
        let three = not_set(&["PAY_TOKEN", "SHOP_KEY", "WEB_KEY"]);
        let whole = "can't go on: PAY_TOKEN, SHOP_KEY, WEB_KEY aren't set";
        assert_eq!(line(&three, "", whole.len()), whole);
        let short = "can't go on: PAY_TOKEN and 2 more aren't set";
        assert_eq!(line(&three, "", whole.len() - 1), short);
        assert_eq!(line(&three, "Notes", short.len()), short);
    }

    /// The names of files can come from anywhere.
    #[test]
    fn no_control_character_gets_into_the_line() {
        let folder = "/work/a\u{1b}[2Jb\nc";
        for why in [
            changed(&format!("{folder}/d\u{1b}[31m.yml")),
            gone(folder),
            folder_gone(folder),
        ] {
            for text in [
                line(&why, "", 200),
                line(&why, "", 30),
                why.to_string(),
                why.reason(),
            ] {
                assert!(!text.contains(char::is_control), "{text:?}");
            }
        }
    }

    #[test]
    fn as_a_text_it_is_what_cof_answer_says() {
        let document = "/home/ada/Projects/site/release.yml";
        let says = format!("{document} has changed since. To go on all the same: {COMMAND}");
        assert_eq!(changed(document).to_string(), says);
        assert_eq!(
            gone(document).to_string(),
            format!("Its document has gone: {document}")
        );
    }
}
