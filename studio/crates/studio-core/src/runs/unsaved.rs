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
use crate::before_run::{has_a_step_that_plans, has_one_of};
use crate::keep_prompt::at_place;
use crate::library_consent::run_place;

/// Tools that can read a file and need only the network by what they are marked with: a server of
/// `mcp` can be a program here, and `systemone` has its `state_file`.
const READ_FILES_TOO: [&str; 2] = ["mcp", "systemone"];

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
    /// The others, if it can read files that only the run itself knows: by a path with a tag in it, or
    /// with a tool.
    pub may_read: Vec<String>,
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
        // Only this step of the document runs.
        let mut tried = None;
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
                tried = earlier.place_in_the_document(step);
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
                may_read: Vec::new(),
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
                may_read: Vec::new(),
            });
        }
        let step = tried.and_then(|place| Some(only(at_place(&root, &place)?)));
        let reads_more = reads_what_only_it_knows(step.as_ref().unwrap_or(&root), entry, runtime);
        let mut found = UnsavedUsed::default();
        let inside = |child: &Child| (child.document.clone(), child.path.clone());
        let inside = children.iter().map(inside);
        let path = document_path(&document);
        for (document, path) in std::iter::once((root, Some(path.clone()))).chain(inside) {
            // An inline document has no prompts in files.
            let Some(path) = path else { continue };
            tell_files(&document, &mut |file| {
                let name = unsaved.name_of(&path.with_file_name(file));
                if let Some(name) = name.filter(|name| !found.used.contains(name)) {
                    found.used.push(name.clone());
                }
            });
        }
        if reads_more {
            // The document itself is one of them only for a try, which doesn't read it.
            let own = unsaved.name_of(&path);
            let others = names.iter();
            let others = others.filter(|name| !found.used.contains(name) && Some(*name) != own);
            found.may_read = others.cloned().collect();
        }
        Ok(found)
    }
}

/// A document with only this *step*, and the steps in it.
fn only(step: &Value) -> Value {
    let steps = Value::List(vec![step.clone()]);
    Value::Dict([(Value::from("effects"), steps)].into())
}

/// Whether *document*, or one that it uses, can read files that only the run itself knows.
fn reads_what_only_it_knows(document: &Value, entry: Entry<'_>, runtime: Option<&Value>) -> bool {
    let reached = reached_by(document, entry.path(), runtime);
    let used = iter_use_children(document, Some(entry), None, runtime, true);
    let mut all = std::iter::once(document).chain(used.iter().map(|child| &child.document));
    // `fs` needs the same to read a file as to write one.
    let reads = [FS_READ, FS_WRITE, SHELL, PYTHON_EVAL];
    !reached.not_found.is_empty()
        || !reached.not_read.is_empty()
        || all.any(|document| {
            let needs = required_capabilities(document);
            reads.iter().any(|word| needs.contains(*word))
                || has_one_of(document, &READ_FILES_TOO)
                || has_a_step_that_plans(document)
                || has_a_file_of_the_run(document)
        })
}

/// Whether a prompt is in a file that the run finds itself, `{file: {from: ...}}`.
fn has_a_file_of_the_run(value: &Value) -> bool {
    is_dispatch_file(value)
        || match value {
            Value::List(items) => items.iter().any(has_a_file_of_the_run),
            Value::Dict(dict) => dict.iter().any(|(_, value)| has_a_file_of_the_run(value)),
            _ => false,
        }
}

/// Tells of the path in each `{file: <path>}` in *value*.
fn tell_files(value: &Value, tell: &mut impl FnMut(&str)) {
    match value {
        Value::List(items) => items.iter().for_each(|item| tell_files(item, tell)),
        Value::Dict(dict) => {
            let file = dict.get(&Value::from("file")).and_then(Value::as_str);
            if let Some(file) = file.filter(|_| dict.len() == 1) {
                tell(file);
            }
            dict.iter().for_each(|(_, value)| tell_files(value, tell));
        }
        _ => {}
    }
}
