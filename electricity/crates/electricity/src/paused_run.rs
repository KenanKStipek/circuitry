//! A run that has died while a question was open, and how another one goes on with it
//! (`cli/paused_run.py`, #1052).
//!
//! Its folder ([`electricity_ask::folder`]) has its state, its questions with the
//! answers that were given since, and what repeats it, as `last-run.json` has it.

pub use electricity_ask::folder::WaitingRun;
use electricity_ask::folder::all_runs;
use electricity_compiler::library::{EarlierRun, Granted};
use electricity_compiler::{CheckOptions, library, prepare_document};
use electricity_config::LastRun;
use electricity_platform::errors::strerror;
use electricity_platform::{environment::variable_name, run_place};
use electricity_tools::programs_of_run::RUN_ID;
use electricity_value::{Dict, Value};
use electricity_vm::rewind::ended_in_try;
use std::collections::BTreeSet;
use std::fmt;
use std::path::{Path, PathBuf};

fn text_of<'a>(run: &'a WaitingRun, key: &str) -> &'a str {
    let text = run.data.get(&Value::from(key)).and_then(Value::as_str);
    text.unwrap_or_default()
}

/// When the try began in which *run* was: that of the first run, if it had gone on itself.
pub(crate) fn try_since(run: &WaitingRun) -> &str {
    text_of(run, "try_since")
}

/// The paused run with this id, or the beginning of it. None if there is none.
///
/// # Errors
///
/// If the run is there, or if several begin like this.
pub fn find_paused(run_id: &str) -> Result<Option<WaitingRun>, String> {
    if run_id.is_empty() {
        return Ok(None);
    }
    let runs = all_runs().map_err(|err| err.to_string())?;
    // A step's own run may have no question open, and isn't in the folder then.
    if std::env::var(RUN_ID).is_ok_and(|own| own.starts_with(run_id)) {
        return Err("This is a step of that run, so it can't go on with it.".to_string());
    }
    let named = |run: &WaitingRun| text_of(run, "run_id").starts_with(run_id);
    let (mut named, there): (Vec<_>, Vec<_>) = runs
        .into_iter()
        .filter(named)
        .partition(|run| run.is_paused);
    if let Some(exact) = named
        .iter()
        .position(|run| text_of(run, "run_id") == run_id)
    {
        return Ok(Some(named.swap_remove(exact)));
    }
    if named.len() > 1 || (named.is_empty() && there.len() > 1) {
        return Err(format!(
            "Several runs begin with '{run_id}': give more of the id."
        ));
    }
    if let (None, Some(run)) = (named.first(), there.first()) {
        let id: String = text_of(run, "run_id").chars().take(8).collect();
        return Err(format!(
            "This run is still there, and waits: answer it with cof answer {id}"
        ));
    }
    Ok(named.pop())
}

/// What repeats *run*. Its state has the inputs and what an earlier run has left, so
/// nothing of these is given again. How it is shown is for the terminal in which it goes
/// on.
///
/// # Errors
///
/// If nobody saved it.
pub fn arguments_of(run: &WaitingRun) -> Result<LastRun, String> {
    let arguments = run.data.get(&Value::from("arguments"));
    let mut args = arguments
        .and_then(Value::as_dict)
        .cloned()
        .unwrap_or_default();
    for key in ["env_vars", "state", "from", "set", "from_run"] {
        args.insert(Value::from(key), Value::None);
    }
    for key in ["json_out", "print_state", "quiet", "tail"] {
        args.shift_remove(&Value::from(key));
    }
    args.insert(Value::from("cwd"), Value::from(text_of(run, "cwd")));
    let path = run.folder.join("run.json");
    let error = String::new();
    let arguments = LastRun { path, args, error };
    match arguments.orchestration().is_empty() {
        true => Err(WhyNot::NotSaved.to_string()),
        false => Ok(arguments),
    }
}

/// If a document is named beside a paused run, it has to be the one of that run.
///
/// # Errors
///
/// If it isn't.
pub fn check_document_of(run: &WaitingRun, named: &str) -> Result<(), String> {
    let document = Path::new(text_of(run, "cwd")).join(text_of(run, "document"));
    let is_it = named.is_empty()
        || document.file_stem().is_some_and(|stem| stem == named)
        || std::path::absolute(named).is_ok_and(|named| named == document);
    match is_it {
        true => Ok(()),
        false => Err(format!(
            "That run is one of {}, not of {named}.",
            document.display()
        )),
    }
}

/// The steps name their files from there.
///
/// # Errors
///
/// If the folder has gone.
pub fn work_in_its_folder(run: &WaitingRun) -> Result<(), String> {
    let folder = PathBuf::from(text_of(run, "cwd"));
    std::env::set_current_dir(&folder).map_err(|err| {
        format!(
            "The folder that this run worked in can't be used: {}: {}",
            folder.display(),
            strerror(&err)
        )
    })
}

/// Why a paused run can't go on, in its parts. As a text it has the words of
/// `cli/paused_run.py::why_not`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WhyNot {
    /// Nobody saved how to repeat it.
    NotSaved,
    /// The folder that it worked in.
    FolderHasGone(String),
    DocumentHasGone(PathBuf),
    DocumentHasChanged {
        document: PathBuf,
        /// What goes on all the same.
        command: String,
    },
    /// Environment variables that its secrets and models need, and that it had.
    VariablesNotSet(Vec<String>),
}

impl fmt::Display for WhyNot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WhyNot::NotSaved => {
                f.write_str("The program that started this run didn't save how to repeat it.")
            }
            WhyNot::FolderHasGone(folder) => {
                write!(f, "The folder that this run worked in has gone: {folder}")
            }
            WhyNot::DocumentHasGone(document) => {
                write!(f, "Its document has gone: {}", document.display())
            }
            WhyNot::DocumentHasChanged { document, command } => write!(
                f,
                "{} has changed since. To go on all the same: {command}",
                document.display()
            ),
            WhyNot::VariablesNotSet(names) => match names.as_slice() {
                [name] => write!(
                    f,
                    "It needs the environment variable {name}, which isn't set here."
                ),
                names => write!(
                    f,
                    "It needs these environment variables, which aren't set here: {}",
                    names.join(", ")
                ),
            },
        }
    }
}

/// What `run.json` has of the environment variables that a run has *needed*: the names of
/// those that are set, and no value. One that never was set stops nobody later.
pub(crate) fn variables_in_run_json(needed: &BTreeSet<String>) -> Option<(&'static str, Value)> {
    let lacking = not_set(needed.iter());
    let names = needed.iter().filter(|name| !lacking.contains(name));
    let names: Vec<Value> = names.map(|name| Value::from(name.as_str())).collect();
    (!names.is_empty()).then_some(("variables", Value::List(names)))
}

/// Those of *names* that aren't set where the run is ([`run_place`]).
fn not_set<'a>(names: impl Iterator<Item = &'a String>) -> Vec<String> {
    let variables = run_place::variables();
    let is_set = |name: &&String| {
        let value = variables.get(&variable_name(name.to_string()));
        value.is_some_and(|value| !value.is_empty())
    };
    names.filter(|name| !is_set(name)).cloned().collect()
}

/// What is missing here of [`variables_in_run_json`].
fn lacks_variables(run: &WaitingRun) -> Option<WhyNot> {
    let names = run.data.get(&Value::from("variables"));
    let names = names.and_then(Value::as_list).unwrap_or_default();
    let names: Vec<String> = names
        .iter()
        .filter_map(|name| Some(name.as_str()?.to_string()))
        .collect();
    let missing = not_set(names.iter());
    (!missing.is_empty()).then_some(WhyNot::VariablesNotSet(missing))
}

/// Before anything of the run begins.
///
/// # Errors
///
/// If one that it needs isn't set.
pub fn check_variables_of(run: &WaitingRun) -> Result<(), String> {
    match lacks_variables(run) {
        Some(why) => Err(format!("This run can't go on: {why}")),
        None => Ok(()),
    }
}

/// Why *run* can't go on, as far as that shows without starting it. The environment is the
/// one of [`run_place`].
pub fn why_not(run: &WaitingRun) -> Option<WhyNot> {
    let Ok(arguments) = arguments_of(run) else {
        return Some(WhyNot::NotSaved);
    };
    let folder = text_of(run, "cwd");
    if !Path::new(folder).is_dir() {
        return Some(WhyNot::FolderHasGone(folder.to_string()));
    }
    let document = Path::new(folder).join(arguments.orchestration());
    if !document.is_file() {
        return Some(WhyNot::DocumentHasGone(document));
    }
    // What stands for another document is only compared when the run goes on.
    if stands_for_another(&arguments) || !has_changed(&document, text_of(run, "document_hash")) {
        return lacks_variables(run);
    }
    let id: String = text_of(run, "run_id").chars().take(8).collect();
    Some(WhyNot::DocumentHasChanged {
        document,
        command: format!("cof run --resume {id} --force"),
    })
}

/// What a person has to know about a *run* that goes on: which documents that it uses, and
/// had begun, have changed since. Each begins again then, with its questions.
pub fn begins_again(run: &WaitingRun) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = Vec::new();
    for (file, _) in begun_and_changed(run, None) {
        if !files.contains(&file) {
            files.push(file);
        }
    }
    files
}

fn begun_and_changed(run: &WaitingRun, runtime: Option<&Value>) -> Vec<(PathBuf, Option<PathBuf>)> {
    let mut found = Vec::new();
    let state = std::fs::read_to_string(state_file_of(run)).ok();
    let Some(mut state) = state.and_then(|text| electricity_json::loads(&text).ok()) else {
        return found;
    };
    forget_what_ended_before(run, &mut state);
    let name = Some(text_of(run, "name")).filter(|name| !name.is_empty());
    let name = Value::from(name.unwrap_or("prime"));
    if let Some(root) = state
        .as_dict()
        .and_then(|state| state.get(&name)?.as_dict())
    {
        let folder = Path::new(text_of(run, "cwd"));
        crate::kept_steps::begun_and_changed(root, folder, runtime, None, None, &mut found);
    }
    found
}

/// What `run.json` has of `--allow-capabilities`, and of the *documents* that were asked
/// about then, each with its digest.
pub(crate) fn allowed_in_run_json(granted: &Granted) -> Option<(&'static str, Value)> {
    let text = |text: &String| Value::from(text.as_str());
    let documents = granted.documents.iter();
    let documents = documents.map(|(name, digest)| (text(name), text(digest)));
    let allowed = Dict::from_iter([
        (
            Value::from("capabilities"),
            Value::List(granted.allowed.iter().map(text).collect()),
        ),
        (Value::from("documents"), Value::Dict(documents.collect())),
    ]);
    (!granted.allowed.is_empty()).then_some(("allowed", Value::Dict(allowed)))
}

/// What *run* was given ([`allowed_in_run_json`]), for the one that goes on with it.
pub(crate) fn consent_of(run: &WaitingRun, runtime: Option<&Value>) -> EarlierRun {
    let allowed = run
        .data
        .get(&Value::from("allowed"))
        .and_then(Value::as_dict);
    let get = |key: &str| allowed.and_then(|allowed| allowed.get(&Value::from(key)));
    let capabilities = get("capabilities").and_then(Value::as_list);
    let capabilities = capabilities.unwrap_or_default().iter();
    let capabilities: BTreeSet<String> = capabilities
        .filter_map(|name| Some(name.as_str()?.to_string()))
        .collect();
    let documents = get("documents").and_then(Value::as_dict);
    let documents = documents.into_iter().flat_map(|documents| documents.iter());
    let documents = documents
        .filter_map(|(name, digest)| Some((name.as_str()?.to_string(), digest.as_str()?.into())));
    let mut changed: Vec<PathBuf> = Vec::new();
    if !capabilities.is_empty() {
        let begun = begun_and_changed(run, runtime).into_iter();
        for entry in begun.filter_map(|(_, entry)| entry) {
            if !changed.contains(&entry) {
                changed.push(entry);
            }
        }
    }
    let id: String = text_of(run, "run_id").chars().take(8).collect();
    let is_another = arguments_of(run).is_ok_and(|arguments| {
        let document = Path::new(text_of(run, "cwd")).join(arguments.orchestration());
        !stands_for_another(&arguments) && has_changed(&document, text_of(run, "document_hash"))
    });
    let force = if is_another { " --force" } else { "" };
    EarlierRun {
        capabilities,
        documents: documents.collect(),
        changed,
        command: format!("electricity run --resume {id}{force}"),
    }
}

/// If another text stood for the document (`--as`).
fn stands_for_another(arguments: &LastRun) -> bool {
    let other = arguments.args.get(&Value::from("as"));
    other.is_some_and(|path| path.as_str().is_some_and(|it| !it.is_empty()))
}

/// False if that can't be told: the run says why itself.
fn has_changed(document: &Path, digest: &str) -> bool {
    let Ok(loaded) = prepare_document(document, &CheckOptions::default()) else {
        return false;
    };
    let loaded = match library::is_cached(document, None) {
        true => loaded.from_the_library_cache(true, library::library_root(document, None)),
        false => loaded,
    };
    let now = loaded.content_digest();
    !digest.is_empty() && now.is_some_and(|now| now != digest)
}

/// `cli/paused_run.py::state_of`: takes from *state*, the one that *run* has saved, what
/// ended before that run began. It only began with that (`--state`).
pub(crate) fn forget_what_ended_before(run: &WaitingRun, state: &mut Value) {
    let since = text_of(run, "done_since");
    let name = Some(text_of(run, "name")).filter(|name| !name.is_empty());
    let Value::Dict(state) = state else { return };
    let root = state.get_mut(&Value::from(name.unwrap_or("prime")));
    if let Some(root) = root {
        forget_in(root, since);
    }
}

/// Of a step that an earlier run has done, *node* keeps only what it produced: the run
/// still has to do the step. Whether a step in *node* has begun since.
fn forget_in(node: &mut Value, since: &str) -> bool {
    let Value::Dict(node) = node else {
        return false;
    };
    let empty = Dict::new();
    let meta = node.get(&Value::from("meta")).and_then(Value::as_dict);
    let meta = meta.unwrap_or(&empty);
    let time = |key: &str| {
        let time = meta.get(&Value::from(key)).and_then(Value::as_str);
        time.filter(|time| !time.is_empty())
    };
    // Both engines write these in UTC, so that their order is the one of the texts.
    let is_older = time("completed_at")
        .or(time("created_at"))
        .is_some_and(|time| time < since);
    let is_of_this_run = !meta.is_empty() && !is_older;
    let passes: Vec<String> = ["completed_passes", "failed_passes", "finished_passes"]
        .iter()
        .filter_map(|field| match meta.get(&Value::from(*field)) {
            Some(Value::List(numbers)) => Some(numbers),
            _ => None,
        })
        .flatten()
        .filter_map(Value::as_int)
        .map(|number| format!("iter_{number}"))
        .collect();
    if is_older {
        node.shift_remove(&Value::from("meta"));
    }
    let mut has_begun = is_of_this_run;
    let mut not_begun = Vec::new();
    for (key, below) in node.iter_mut() {
        let name = key.as_str().unwrap_or_default();
        if matches!(name, "value" | "meta") {
            continue;
        }
        if forget_in(below, since) {
            has_begun = true;
        } else if below.as_dict().is_some_and(|below| !below.is_empty())
            && is_pass(name)
            && !passes.iter().any(|pass| pass == name)
        {
            not_begun.push(Value::from(name));
        }
    }
    if is_of_this_run {
        // The loop hasn't got to these passes, and asks its `while` before each.
        for name in not_begun {
            node.shift_remove(&name);
            let last = node.get(&Value::from("last")).and_then(Value::as_dict);
            if last.and_then(|last| last.get(&Value::from("$ref"))) == Some(&name) {
                node.shift_remove(&Value::from("last"));
            }
        }
    }
    has_begun
}

/// `cli/paused_run.py::as_finished`: a copy of *node* for `until_error`, which asks what a
/// resumed run reuses. What had failed in the try since *since* looks finished, because it
/// isn't run again either.
pub(crate) fn as_finished(node: &Value, since: &str) -> Value {
    let Some(node) = node.as_dict() else {
        return node.clone();
    };
    let mut copy = Dict::new();
    for (name, below) in node {
        match name.as_str() {
            Some("value") => drop(copy.insert(name.clone(), below.clone())),
            Some("meta") => drop(copy.insert(name.clone(), meta_as_finished(below, since))),
            _ => drop(copy.insert(name.clone(), as_finished(below, since))),
        }
    }
    Value::Dict(copy)
}

/// The same for a `meta`, or the record of an `if` or a loop without a name.
fn meta_as_finished(meta: &Value, since: &str) -> Value {
    let Some(meta) = meta.as_dict() else {
        return meta.clone();
    };
    let get = |field: &str| meta.get(&Value::from(field));
    let mut copy = meta.clone();
    if ended_in_try(Some(meta), since) {
        copy.insert(Value::from("error"), Value::None);
    }
    let passes = ["completed_passes", "failed_passes"].map(|field| get(field)?.as_list());
    let passes: Vec<Value> = passes.into_iter().flatten().flatten().cloned().collect();
    if !passes.is_empty() {
        copy.insert(Value::from("completed_passes"), Value::List(passes));
    }
    if let Some(records) = get("unnamed").and_then(Value::as_dict) {
        let records = records.iter();
        let records = records.map(|(place, it)| (place.clone(), meta_as_finished(it, since)));
        copy.insert(Value::from("unnamed"), Value::Dict(records.collect()));
    }
    Value::Dict(copy)
}

fn is_pass(name: &str) -> bool {
    let number = name.strip_prefix("iter_").unwrap_or_default();
    !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit())
}

/// The file that it goes on from.
pub fn state_file_of(run: &WaitingRun) -> PathBuf {
    run.folder.join("state.json")
}
