//! Which files of the page's editors a run reads, so that what is typed there is saved before it: an
//! engine reads the disk.

use electricity_compiler::library::{consent_runtime, is_cached};
use electricity_compiler::pipeline::prepare_text;
use electricity_compiler::prompt_files::{document_path, is_dispatch_file};
use electricity_compiler::use_children::{Child, iter_use_children, reached_by};
use electricity_compiler::{DocumentText, Entry, file_cache, load_document};
use electricity_config::{
    FS_READ, FS_WRITE, PYTHON_EVAL, SHELL, required_capabilities, resolve_config_for_run,
};
use electricity_platform::paths::file_id;
use electricity_value::Value;

use super::*;
use crate::before_run::has_a_step_that_plans;
use crate::library_consent::run_place;

/// What is about to start.
#[derive(Debug, Clone, PartialEq, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum StartOf {
    /// A run of this document of the open folder.
    Document(String),
    /// A new run from a step of this earlier one.
    GoOn(String),
    /// A step of an earlier run once more.
    Try {
        run: String,
        step: String,
        changed: TryWith,
    },
}

/// What a run reads of the files that aren't saved.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Type)]
pub struct UnsavedUsed {
    /// Those that it reads for sure. Where one of them is a document it is the only one: what else is
    /// read is known once that is saved, for the text on the disk can name other files.
    pub used: Vec<String>,
    /// Whether it can read others that only the run itself knows: by a path with a tag in it, or
    /// with a tool.
    pub reads_more: bool,
}

/// The files of the open folder that aren't saved.
struct Unsaved<'a> {
    folder: &'a Path,
    names: &'a [String],
}

impl Unsaved<'_> {
    /// What the page calls the file at *path*, if it is one of them.
    fn name_of(&self, path: &Path) -> Option<&String> {
        let (id, path) = (file_id(path), document_path(path));
        self.names.iter().find(|name| {
            let own = self.folder.join(name);
            // One that is gone from the disk has only its path.
            id.is_some() && id == file_id(&own) || document_path(&own) == path
        })
    }
}

impl Runs {
    /// Which files of the open *folder* what starts reads, of those with these *names*, which have
    /// changes that aren't saved.
    pub fn unsaved_used(
        &self,
        of: &StartOf,
        folder: &Path,
        names: &[String],
    ) -> Result<UnsavedUsed, String> {
        let unsaved = Unsaved { folder, names };
        let (document, text, started_in) = match of {
            StartOf::Document(name) => {
                let document = crate::files::locate(folder, name)?;
                let started_in = starts_in(&document_path(&document), Some(folder));
                (document, None, started_in)
            }
            StartOf::GoOn(run) => {
                let (earlier, started_in) = self.earlier(run)?;
                let started_in = starts_in(&earlier.document, Some(&started_in));
                (earlier.document, None, started_in)
            }
            StartOf::Try { run, step, changed } => {
                let (earlier, started_in) = self.earlier(run)?;
                let text = earlier.text_to_try(step, changed)?;
                let started_in = starts_in(&earlier.document, Some(&started_in));
                (earlier.document, Some(text), started_in)
            }
        };
        // The text of a try stands for the document.
        if text.is_none()
            && let Some(name) = unsaved.name_of(&document)
        {
            return Ok(UnsavedUsed {
                used: vec![name.clone()],
                reads_more: false,
            });
        }
        let place = run_place(&self.computer, &started_in);
        let (home, variables) = (place.home.clone(), place.variables.clone());
        let _place = place.enter();
        let _files = file_cache::enter();
        let config = resolve_config_for_run(None, &started_in, home.as_deref(), &variables);
        let runtime = config.map_err(|error| error.0)?.config.runtime;
        let (root, entry) = match text {
            Some(text) => {
                let text = DocumentText {
                    bytes: text.into_bytes(),
                    read_from: document.clone(),
                };
                let loaded = prepare_text(&document, text).ok();
                (loaded.map(|it| it.document), Entry::Text(&document))
            }
            None => (load_document(&document).ok(), Entry::File(&document)),
        };
        let Some(root) = root else {
            // It doesn't start, and what is asked before it says why.
            return Ok(UnsavedUsed::default());
        };
        let runtime = match entry.file() {
            Some(file) if is_cached(file, runtime.as_ref()) => runtime,
            _ => consent_runtime(&root, runtime.as_ref()),
        };
        let runtime = runtime.as_ref();
        let children = iter_use_children(&root, Some(entry), None, runtime, true);
        // The first one is in no other one that isn't saved either.
        let mut paths = children.iter().filter_map(|child| child.path.as_deref());
        if let Some(name) = paths.find_map(|path| unsaved.name_of(path)) {
            return Ok(UnsavedUsed {
                used: vec![name.clone()],
                reads_more: false,
            });
        }
        let mut found = UnsavedUsed::default();
        let reached = reached_by(&root, &document, runtime);
        found.reads_more = !reached.not_found.is_empty() || !reached.not_read.is_empty();
        let inside = |child: &Child| (child.document.clone(), child.path.clone());
        let inside = children.iter().map(inside);
        let path = document_path(&document);
        for (document, path) in std::iter::once((root, Some(path))).chain(inside) {
            let needs = required_capabilities(&document);
            // `fs` needs the same to read a file as to write one.
            let reads = [FS_READ, FS_WRITE, SHELL, PYTHON_EVAL];
            found.reads_more |= reads.iter().any(|word| needs.contains(*word))
                || has_a_step_that_plans(&document)
                || !is_every_file_named(&document, &mut |file| {
                    // An inline document has no prompts in files.
                    let file = path.as_ref().map(|path| path.with_file_name(file));
                    let name = file.and_then(|file| unsaved.name_of(&file));
                    if let Some(name) = name.filter(|name| !found.used.contains(name)) {
                        found.used.push(name.clone());
                    }
                });
        }
        Ok(found)
    }
}

/// Tells of the path in each `{file: <path>}` in *value*. Answers whether none is known only in the
/// run, `{file: {from: ...}}`.
fn is_every_file_named(value: &Value, tell: &mut impl FnMut(&str)) -> bool {
    if is_dispatch_file(value) {
        return false;
    }
    match value {
        Value::List(items) => {
            let mut known = true;
            for item in items {
                known &= is_every_file_named(item, tell);
            }
            known
        }
        Value::Dict(dict) => {
            let file = dict.get(&Value::from("file")).and_then(Value::as_str);
            if let Some(file) = file.filter(|_| dict.len() == 1) {
                tell(file);
            }
            let mut known = true;
            for (_, value) in dict.iter() {
                known &= is_every_file_named(value, tell);
            }
            known
        }
        _ => true,
    }
}
