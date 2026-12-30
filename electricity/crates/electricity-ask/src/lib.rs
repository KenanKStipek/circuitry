//! The `ask` tool: its form, the check of it, and what an answer comes to.
//! The run, osi and Circuitry Studio use the same crate, so a form is the same
//! wherever it is shown.
//!
//! A port of `src/circuitry/ask/form.py`, message for message.
//! `tests/ask/forms.json`, recorded from it, holds both to the same forms,
//! values and words.
//!
//! A question that waits for a person is in a [`folder`], in which whoever shows
//! it finds it, and is shown in the [`terminal`] of its run. Nothing else here opens
//! a file or a stream: a file that an answer names is looked for through [`Places`],
//! and [`Lines`] get their bytes from whoever starts the run.

mod answers;
mod cell_table;
pub mod cells;
mod colors;
mod draft;
mod drawn;
pub mod drawn_terminal;
mod edited_text;
pub mod folder;
mod form;
pub mod kept_state;
mod keys;
mod lines;
mod plain;
mod sources;
mod step;
pub mod terminal;
mod texts;
mod waiting;

pub use answers::{Looked, check_answer, default_answer, look_at_answer};
pub use colors::Colors;
pub use draft::{Draft, as_typed, drafts_with, first_drafts, look_at_drafts};
pub use drawn::{Clock, Did, DrawnForm, Key, Line, Style, answered, name_of, put_off};
pub use edited_text::EditedText;
pub use form::{Form, ReadOptions, Reading, read_form};
pub use keys::{Keys, Sent};
pub use lines::{Lines, MAX_LINE_BYTES};
pub use plain::{PlainForm, Reply, has_its_answer, introduction};
pub use sources::{ANY_PASS, Answer, Answers, NOBODY_ANSWERS, parts_after, value_of};
pub use step::{REFUSED_STEP_KEYS, refused_step_keys};
pub use texts::did_you_mean;
pub use texts::{one_line, several_lines};
pub use waiting::{Countdown, FOLDER_REMOVED, PausedTime, People, Question, Waited, say};

use std::path::{Path, PathBuf};

/// A mistake in a form, or in an answer to one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    /// Its place in the params (`fields.what.options[1].value`), or the name
    /// of a field for an answer; empty for the whole of it.
    pub at: String,
    pub message: String,
    /// Set if the mistake is the key itself.
    pub key: Option<String>,
    /// What a misspelled key was meant to be.
    pub meant: Option<String>,
}

impl Problem {
    pub(crate) fn new(at: impl Into<String>, message: impl Into<String>) -> Self {
        Problem {
            at: at.into(),
            message: message.into(),
            key: None,
            meant: None,
        }
    }

    /// *root* is what the place is in: `params` for a form.
    pub fn sentence(&self, root: &str) -> String {
        match (root.is_empty(), self.at.is_empty()) {
            (true, true) => self.message.clone(),
            (true, false) => format!("{}: {}", self.at, self.message),
            (false, true) => format!("{root}: {}", self.message),
            (false, false) => format!("{root}.{}: {}", self.at, self.message),
        }
    }
}

/// Several sentences as one.
pub fn joined(mut sentences: Vec<String>) -> String {
    let before = sentences.len().saturating_sub(1);
    for sentence in &mut sentences[..before] {
        if sentence.ends_with('.') {
            sentence.pop();
        }
    }
    sentences.join("; ")
}

/// What a path leads to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlaceKind {
    File,
    Folder,
}

impl PlaceKind {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            PlaceKind::File => "file",
            PlaceKind::Folder => "folder",
        }
    }
}

/// Where the paths of a `format: file` or `folder` lead to.
pub trait Places {
    /// What is at *path*, from the folder that the run works in.
    fn kind(&self, path: &str) -> Option<PlaceKind>;
    fn home(&self) -> Option<String>;
    /// What is in *folder*. Without it, no path is completed.
    fn inside(&self, _folder: &str) -> Vec<(String, PlaceKind)> {
        Vec::new()
    }
}

/// The files of this computer, from the folder that the run works in: as it is by
/// default, that is this program's own.
#[derive(Debug, Clone, Default)]
pub struct PlacesOfRun {
    pub works_in: PathBuf,
}

impl Places for PlacesOfRun {
    fn kind(&self, path: &str) -> Option<PlaceKind> {
        let found = std::fs::metadata(self.works_in.join(path)).ok()?;
        Some(match found.is_dir() {
            true => PlaceKind::Folder,
            false => PlaceKind::File,
        })
    }

    fn home(&self) -> Option<String> {
        let home = std::env::home_dir()?;
        Some(home.to_string_lossy().into_owned())
    }

    fn inside(&self, folder: &str) -> Vec<(String, PlaceKind)> {
        entries_of(&Path::new(".").join(&self.works_in).join(folder))
    }
}

impl<T: Places + ?Sized> Places for &T {
    fn kind(&self, path: &str) -> Option<PlaceKind> {
        (**self).kind(path)
    }

    fn home(&self) -> Option<String> {
        (**self).home()
    }

    fn inside(&self, folder: &str) -> Vec<(String, PlaceKind)> {
        (**self).inside(folder)
    }
}

/// What a folder of this computer has in it, for [`Places::inside`].
pub fn entries_of(folder: &Path) -> Vec<(String, PlaceKind)> {
    let entries = std::fs::read_dir(folder).into_iter().flatten().flatten();
    let entry = |entry: std::fs::DirEntry| {
        let kind = match entry.path().is_dir() {
            true => PlaceKind::Folder,
            false => PlaceKind::File,
        };
        Some((entry.file_name().into_string().ok()?, kind))
    };
    entries.filter_map(entry).collect()
}
