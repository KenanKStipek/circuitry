//! What is typed into a form, in a file that somebody's own editor opens.

use electricity_platform::errors::strerror;
use electricity_platform::private_files::temp_dir;
use electricity_value::pycompat::shlex_split;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};

/// The file, in a new folder that goes with it. What fails is said for
/// [`crate::DrawnForm::not_edited`].
#[derive(Debug)]
pub struct EditedText {
    pub folder: PathBuf,
}

impl EditedText {
    /// # Errors
    ///
    /// Why there can't be such a file.
    pub fn new(text: &str) -> Result<Self, String> {
        let made = temp_dir(&std::env::temp_dir().join("circuitry-answer-"));
        let made = made.map(|folder| EditedText { folder });
        let written = made.and_then(|it| std::fs::write(it.file(), text).map(|()| it));
        written.map_err(|err| {
            let why = strerror(&err);
            format!("There can't be a file for the editor: {why}.")
        })
    }

    fn file(&self) -> PathBuf {
        self.folder.join("answer.txt")
    }

    /// Opens it in the editor that `VISUAL` or `EDITOR` names, which draws on *terminal*.
    ///
    /// # Errors
    ///
    /// Why that can't be started.
    pub fn open(&self, terminal: Stdio) -> Result<Child, String> {
        let named = |name| std::env::var(name).ok().filter(|it| !it.is_empty());
        let command = named("VISUAL").or_else(|| named("EDITOR"));
        let command = command.unwrap_or_else(|| "vi".to_string());
        let started = shlex_split(&command).and_then(|words| {
            let mut words = words.into_iter();
            let mut program = Command::new(words.next().unwrap_or_default());
            program.args(words).arg(self.file()).stdout(terminal);
            program.spawn().map_err(|err| strerror(&err))
        });
        started.map_err(|why| {
            format!("The editor '{command}' can't be opened: {why}. Set VISUAL or EDITOR to another one.")
        })
    }

    /// What the editor has left there.
    ///
    /// # Errors
    ///
    /// If that is no text.
    pub fn text(&self) -> Result<String, String> {
        let text = std::fs::read_to_string(self.file());
        text.map_err(|_| "The editor has left no text that can be read.".to_string())
    }
}

impl Drop for EditedText {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.folder);
    }
}
