//! Which text a run is of (issue #1225, DESIGN.md §6.3j). A document can be
//! written again while its run goes, or before somebody looks at an earlier
//! run, and the plan of the new text isn't the plan of that run. The state has
//! the hash of the text that ran (`runtime.last_run.document_hash`), so
//! [`text_of_run`] can tell. [`crate::plan::compile_for_run`] asks it for every
//! plan of a run that osi draws.

use std::path::{Path, PathBuf};

use electricity_compiler::{
    CheckOptions, DocumentText, Loaded, RunCheckError, file_cache, library, prepare_document,
    prepare_text,
};
use serde_json::Value;

/// Where the document of a run is looked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocumentOfRun {
    pub file: PathBuf,
    /// The user named *file* as the plan of this run (`osi watch --plan`).
    pub is_from_the_user: bool,
    /// The run's folder, which can have a copy of the text ([`copy_in`]).
    pub run_dir: Option<PathBuf>,
}

/// The copy of a run's text in its own folder. Circuitry Studio and
/// `osi <document>` leave one there.
pub fn copy_in(run_dir: &Path, document: &Path) -> PathBuf {
    let extension = document.extension().unwrap_or("yml".as_ref());
    run_dir.join("document").with_extension(extension)
}

/// A text that is taken for the document at `path`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RunText {
    pub(crate) path: PathBuf,
    /// The file with the text, if it isn't the one at `path`.
    read_from: Option<PathBuf>,
}

impl RunText {
    /// `Err` is what the engine says of a document that it can't load. *runtime*
    /// is the config's own block, for where the library cache is.
    pub(crate) fn load(
        &self,
        runtime: Option<&electricity_value::Value>,
    ) -> Result<Loaded, RunCheckError> {
        let path = &self.path;
        let text = self.read_from.as_ref().map(|file| DocumentText {
            bytes: file_cache::read_cached(file).unwrap_or_default(),
            read_from: file.clone(),
        });
        if let Some(text) = text {
            return prepare_text(path, text);
        }
        let loaded = prepare_document(path, &CheckOptions::default())?;
        // The files with its prompts can be anywhere in the folder that it came in.
        Ok(match library::is_cached(path, runtime) {
            true => loaded.from_the_library_cache(true, library::library_root(path, runtime)),
            false => loaded,
        })
    }

    fn compared_with(&self, ran: &str, runtime: Option<&electricity_value::Value>) -> Compared {
        if file_cache::read_cached(self.read_from.as_ref().unwrap_or(&self.path)).is_err() {
            return Compared::Missing;
        }
        // The run did load its text.
        let Ok(loaded) = self.load(runtime) else {
            return Compared::Another;
        };
        let is_it = |digest: Option<String>| digest.as_deref() == Some(ran);
        // An engine before #407 counted in another way.
        match is_it(loaded.content_digest()) || is_it(loaded.legacy_sha256()) {
            true => Compared::Same,
            false => Compared::Another,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Compared {
    Same,
    Another,
    Missing,
}

/// Why a file isn't the text of the run. The name is the file's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum NotTheText {
    /// It was, and has been written since.
    Changed(String),
    /// Nothing says that it ever was.
    Another(String),
}

pub(crate) struct TextOfRun {
    /// `None` when no text at hand is the run's.
    pub(crate) text: Option<RunText>,
    /// What there is to say of the file that the plan would be from. The text
    /// can be at hand all the same.
    pub(crate) not_the_text: Option<NotTheText>,
}

/// The hash of the text that ran. `None` in a state of an old engine.
pub(crate) fn hash_in(state: &Value) -> Option<&str> {
    let hash = state.pointer("/runtime/last_run/document_hash")?.as_str();
    hash.filter(|hash| !hash.is_empty())
}

fn name_of(file: &Path) -> String {
    let name = file.file_name().unwrap_or(file.as_os_str());
    name.to_string_lossy().into_owned()
}

/// The text of the run that wrote *state*. Without a hash in it that is the
/// file, whatever has become of it.
pub(crate) fn text_of_run(
    document: &DocumentOfRun,
    state: Option<&Value>,
    runtime: Option<&electricity_value::Value>,
) -> TextOfRun {
    let file = |path: &Path| RunText {
        path: path.to_path_buf(),
        read_from: None,
    };
    let Some((state, ran)) = state.and_then(|state| Some((state, hash_in(state)?))) else {
        return TextOfRun {
            text: Some(file(&document.file)),
            not_the_text: None,
        };
    };
    let _files = file_cache::enter();
    let named = crate::model::orchestration_path(state).map(Path::new);
    let own = named.filter(|path| path.is_absolute());
    let own = own.unwrap_or(&document.file);
    // What the document names leads from its own path, wherever the text is.
    let text_in = |file: &Path| RunText {
        path: own.to_path_buf(),
        read_from: Some(file.to_path_buf()),
    };
    // `--as` runs the text of another file than the document's.
    let run_as = state.pointer("/runtime/last_run/text_path");
    let run_as = run_as.and_then(Value::as_str).map(Path::new);

    // First what the run is said to be of, then where else its text can be.
    let (said, name) = if document.is_from_the_user {
        let texts = vec![file(&document.file), text_in(&document.file)];
        (texts, name_of(&document.file))
    } else if let Some(run_as) = run_as {
        (vec![text_in(run_as)], name_of(run_as))
    } else {
        (vec![file(own)], name_of(own))
    };
    let compare = |text: &RunText| text.compared_with(ran, runtime);
    let compared: Vec<Compared> = said.iter().map(compare).collect();
    if let Some(at) = compared.iter().position(|it| *it == Compared::Same) {
        return TextOfRun {
            text: said.into_iter().nth(at),
            not_the_text: None,
        };
    }
    let is_missing = compared.iter().all(|it| *it == Compared::Missing);
    let was_the_runs = !document.is_from_the_user
        || run_as.is_none() && named.is_some_and(|named| name_of(named) == name);
    let not_the_text = match was_the_runs {
        _ if is_missing => None,
        true => Some(NotTheText::Changed(name)),
        false => Some(NotTheText::Another(name)),
    };
    let run_as = run_as.filter(|_| document.is_from_the_user).map(text_in);
    let copy = document.run_dir.as_deref().map(|dir| copy_in(dir, own));
    let elsewhere = run_as.into_iter().chain([file(own)]);
    let mut elsewhere = elsewhere.chain(copy.as_deref().map(text_in));
    if let Some(text) = elsewhere.find(|text| compare(text) == Compared::Same) {
        return TextOfRun {
            text: Some(text),
            not_the_text,
        };
    }
    if not_the_text.is_some() {
        return TextOfRun {
            text: None,
            not_the_text,
        };
    }
    // Nothing is where the text was. With no file to read, the plan's compiler
    // says so; a file that wasn't the run's to begin with isn't its plan.
    let main = file(&document.file);
    match compare(&main) {
        Compared::Missing => TextOfRun {
            text: Some(main),
            not_the_text: None,
        },
        _ => TextOfRun {
            text: None,
            not_the_text: Some(NotTheText::Another(name_of(&document.file))),
        },
    }
}

/// What osi says of the texts that aren't the run's any more: the document's
/// own, and those of the documents that it uses, *used*.
pub(crate) fn sentence(document: Option<&NotTheText>, used: &[String]) -> Option<String> {
    let mut changed: Vec<&str> = Vec::new();
    let mut sentences: Vec<String> = Vec::new();
    match document {
        Some(NotTheText::Changed(name)) => changed.push(name),
        Some(NotTheText::Another(name)) => {
            sentences.push(format!("{name} isn't the text that this run began with"));
        }
        None => {}
    }
    for name in used {
        if !changed.contains(&name.as_str()) {
            changed.push(name);
        }
    }
    let verb = if changed.len() == 1 { "has" } else { "have" };
    if let Some((last, others)) = changed.split_last() {
        let names = match others {
            [] => last.to_string(),
            others => format!("{} and {last}", others.join(", ")),
        };
        sentences.push(format!("{names} {verb} changed since this run began"));
    }
    (!sentences.is_empty()).then(|| sentences.join("; "))
}

/// Whether *state* has the `use` step at *path*, a plan's own path (`iter_*`
/// for every pass), with a document of another hash than *digest*.
pub(crate) fn used_another(state: &Value, path: &str, digest: Option<&str>) -> bool {
    recorded_hashes(state, path)
        .iter()
        .any(|ran| Some(*ran) != digest)
}

/// The hashes of the documents that the `use` step at *path* ran, one for each
/// pass that it ran in.
pub(crate) fn recorded_hashes<'a>(state: &'a Value, path: &str) -> Vec<&'a str> {
    let mut nodes = vec![state];
    for segment in path.split('.') {
        nodes = match segment {
            "iter_*" => {
                let passes = nodes.iter().filter_map(|node| node.as_object());
                let passes = passes.flatten();
                let passes = passes.filter(|(key, _)| crate::render::pass_index(key).is_some());
                passes.map(|(_, pass)| pass).collect()
            }
            name => nodes.iter().filter_map(|node| node.get(name)).collect(),
        };
    }
    let hashes = nodes.into_iter().filter_map(|node| {
        let hash = node.pointer("/meta/orchestration_sha256")?;
        hash.as_str()
    });
    hashes.collect()
}
