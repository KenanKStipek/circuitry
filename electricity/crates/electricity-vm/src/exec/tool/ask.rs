//! An `ask` step while it runs (`plugins/ask.py`): its form, the answer that the
//! run has for it, and what goes on record.

use super::now_iso;
use crate::Frame;
use electricity_ask::{
    Answer, PlaceKind, Places, Question, ReadOptions, entries_of, joined, read_form,
    refused_step_keys, value_of,
};
use electricity_bytecode::ToolOp;
use electricity_tools::output_limit::MAX_OUTPUT_MB;
use electricity_tools::{ErrorCause, PyExc, ToolError, ToolResult};
use electricity_value::{Dict, Value};
use std::path::Path;

pub(super) fn is_ask(provider: &str) -> bool {
    electricity_value::pycompat::py_strip(provider).to_lowercase()
        == crate::generated_doc::ASK_PROVIDER
}

fn value_error(message: String) -> ToolError {
    ToolError {
        py_class: PyExc::ValueError,
        message,
        cause: ErrorCause::None,
    }
}

/// Why *tool* can't ask, or None: a profile may have switched the step to `ask`.
pub(super) fn refused_of(tool: &ToolOp) -> Option<ToolError> {
    let refused = refused_step_keys(|key| match key {
        "timeout_ms" => tool.timeout_ms.is_some(),
        "retries" => tool.retries.max_attempts > 1,
        "group" => tool.group.is_some(),
        "prompt" => tool.prompt.is_some(),
        "model" => tool.model.is_some(),
        _ => unreachable!("every refused key is a field of the step"),
    });
    let sentences: Vec<String> = refused.into_iter().map(|it| it.message).collect();
    (!sentences.is_empty()).then(|| value_error(joined(sentences)))
}

/// The files of this computer, from the folder that the run works in.
struct RunPlaces;

impl Places for RunPlaces {
    fn kind(&self, path: &str) -> Option<PlaceKind> {
        let found = std::fs::metadata(Path::new(path)).ok()?;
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
        entries_of(&Path::new(".").join(folder))
    }
}

/// The value of the step *name* at *path*, and its `meta.question`. It may wait
/// for the answer: *on_open* gets the record as it is then, and the milliseconds
/// of the countdown.
pub(super) async fn answer(
    params: Value,
    name: &str,
    path: &str,
    frame: &Frame,
    on_open: &dyn Fn(&Dict, Option<u64>),
) -> Result<(ToolResult, Value), ToolError> {
    let mut params = params.as_dict().cloned().unwrap_or_default();
    params.shift_remove(&Value::from(MAX_OUTPUT_MB));
    let reading = read_form(
        &params,
        &ReadOptions {
            step: name,
            is_open: &|_| false,
            more_to_come: false,
            places: Some(&RunPlaces),
        },
    );
    let Some(form) = reading.form else {
        let sentences = reading.problems.iter().map(|it| it.sentence("params"));
        return Err(value_error(joined(sentences.collect())));
    };
    let answer = match frame.answers() {
        None => None,
        Some(answers) => {
            let question = Question {
                form: &form,
                places: Some(&RunPlaces),
                by_model: frame.document_is_generated(),
                on_open,
            };
            let taken = answers.take(path, &question, frame.stopped_by()).await;
            taken.map_err(value_error)?
        }
    };
    let value = value_of(&form, answer.as_ref(), Some(&RunPlaces)).map_err(value_error)?;
    let from = answer.as_ref().map_or("", Answer::source);
    let (mut record, waited_ms) = match &answer {
        Some(Answer::Waited(waited)) => (waited.record.clone(), waited.waited_ms),
        _ => (Dict::new(), 0),
    };
    let answered_at = match &answer {
        Some(Answer::Waited(waited)) => waited.answered_at.as_deref().map(Value::from),
        _ => None,
    };
    record.insert(
        Value::from("answered_at"),
        answered_at.unwrap_or_else(now_iso),
    );
    record.insert(Value::from("from"), Value::from(from));
    record.insert(Value::from("waited_ms"), Value::from(waited_ms));
    let result = ToolResult::new(value, Value::Dict(Dict::new()));
    Ok((result, Value::Dict(record)))
}
