//! A text that stands for the document at a path
//! (`electricity run changed.yml --as issue.yml`, #1130):
//! `core/document_text.py`, and `cli/run_as.py`, which reads one.

use crate::load::suffix_lowercase;
use crate::prompt_files::document_path;
use electricity_platform::errors::strerror;
use electricity_platform::paths::written_by_python;
use electricity_value::Value;
use std::path::{Path, PathBuf};

/// A text that is read once and taken for the document at another path. What it
/// names leads from there, and so do its name and its settings. The file at that
/// path isn't read for it, and needn't be there: a document that uses that path
/// gets the file. The text is the user's own, also where the path leads into a
/// library.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocumentText {
    pub bytes: Vec<u8>,
    /// The file that it was read from. Its suffix says what format it is in.
    pub read_from: PathBuf,
}

impl DocumentText {
    /// `cli/run_as.py::read_text_as`: the text in *file*, to be taken for the
    /// document at *path*, whose folder has to be there. *runtime* is a config's
    /// own `runtime:` block. `Err` is the sentence that says what is wrong.
    pub fn read(file: &Path, path: &Path, runtime: Option<&Value>) -> Result<Self, String> {
        let as_written = |path: &Path| written_by_python(&path.to_string_lossy());
        if !file.is_file() {
            return Err(format!(
                "--as runs the text of a file, and there is none at {}.",
                as_written(file)
            ));
        }
        if !crate::load::SUPPORTED_SUFFIXES.contains(&suffix_lowercase(path).as_str())
            || path.is_dir()
        {
            return Err(format!(
                "--as wants the path of a document, such as ./issue.yml, and {} isn't one.",
                Value::Str(as_written(path)).py_repr()
            ));
        }
        let place = document_path(path);
        let folder = place.parent().unwrap_or(&place);
        if !folder.is_dir() {
            return Err(format!(
                "--as {}: there is no folder {}.",
                as_written(path),
                folder.display()
            ));
        }
        if crate::library::is_cached(file, runtime) {
            // A text is the user's own, so this would be a way around the limits
            // of a document that was fetched.
            return Err(format!(
                "--as runs a text of your own, and {} came from a library. Run it by its path, \
                 or copy it first.",
                as_written(file)
            ));
        }
        let bytes = std::fs::read(file)
            .map_err(|err| format!("Could not read {}: {}", as_written(file), strerror(&err)))?;
        Ok(DocumentText {
            bytes,
            read_from: file.to_path_buf(),
        })
    }
}

/// The document that a walk of the `use` graph starts from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Entry<'a> {
    /// The file at this path.
    File(&'a Path),
    /// A [`DocumentText`] that stands for the one at this path.
    Text(&'a Path),
}

impl<'a> Entry<'a> {
    /// The path that it is at, or stands for: where its own paths lead from.
    pub fn path(self) -> &'a Path {
        match self {
            Entry::File(path) | Entry::Text(path) => path,
        }
    }

    /// What a `use` that leads back to it finds there: nothing of a text.
    pub fn file(self) -> Option<&'a Path> {
        match self {
            Entry::File(path) => Some(path),
            Entry::Text(_) => None,
        }
    }
}
