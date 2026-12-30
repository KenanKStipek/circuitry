//! A run that has died while a question was open, and how another one goes on with it
//! (`cli/paused_run.py`, #1052).
//!
//! Its folder ([`electricity_ask::folder`]) has its state, its questions with the
//! answers that were given since, and what repeats it, as `last-run.json` has it.

pub use electricity_ask::folder::WaitingRun;
use electricity_ask::folder::all_runs;
use electricity_config::LastRun;
use electricity_platform::errors::strerror;
use electricity_tools::programs_of_run::RUN_ID;
use electricity_value::Value;
use std::path::{Path, PathBuf};

fn text_of<'a>(run: &'a WaitingRun, key: &str) -> &'a str {
    let text = run.data.get(&Value::from(key)).and_then(Value::as_str);
    text.unwrap_or_default()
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
    if named.len() > 1 {
        return Err(format!(
            "Several runs begin with '{run_id}': give more of the id."
        ));
    }
    if named.is_empty() && !there.is_empty() {
        return Err(format!(
            "This run is still there, and waits: answer it with cof answer {run_id}"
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
        true => Err("The program that started this run didn't save how to repeat it.".to_string()),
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

/// The file that it goes on from.
pub fn state_file_of(run: &WaitingRun) -> PathBuf {
    run.folder.join("state.json")
}
