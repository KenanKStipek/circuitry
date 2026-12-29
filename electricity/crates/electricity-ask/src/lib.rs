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
pub mod folder;
mod form;
mod lines;
mod plain;
mod sources;
mod step;
pub mod terminal;
mod texts;
mod waiting;

pub use answers::{Looked, check_answer, default_answer, look_at_answer};
pub use form::{Form, ReadOptions, Reading, read_form};
pub use lines::{Lines, MAX_LINE_BYTES};
pub use plain::{PlainForm, Reply, has_its_answer, introduction};
pub use sources::{ANY_PASS, Answer, Answers, NOBODY_ANSWERS, parts_after, value_of};
pub use step::{REFUSED_STEP_KEYS, refused_step_keys};
pub use texts::did_you_mean;
pub use texts::{one_line, several_lines};
pub use waiting::{Countdown, FOLDER_REMOVED, PausedTime, People, Question, Waited, say};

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
}
