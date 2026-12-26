//! `plugins/diff_patch.py`, ported: `diff` makes a unified diff of two texts
//! or files, `patch` applies one to a file with the `patch` command.

use crate::agent_cli::TempDirGuard;
use crate::fs::{
    Codec, as_bool, decode_text, expand_user_path, get, os_error, py_truthy, universal_newlines,
    value_error,
};
use crate::process::resolve_binary;
use crate::subprocess_tool::{output_of, process_exit, run_command, temp_dir_error};
use crate::{CheckResult, ErrorCause, ToolCall, ToolError, ToolPlugin, ToolResult};
use async_trait::async_trait;
use electricity_value::pycompat::{py_int, py_splitlines_keepends};
use electricity_value::{Dict, Value};

pub struct DiffPatchPlugin;

#[async_trait(?Send)]
impl ToolPlugin for DiffPatchPlugin {
    fn name(&self) -> &str {
        "diff_patch"
    }

    async fn execute(&self, params: Value, call: &ToolCall<'_>) -> Result<ToolResult, ToolError> {
        let mode = text_or(&params, "mode", "diff").to_lowercase();
        match mode.as_str() {
            "diff" => diff(&params),
            "patch" => patch(&params, call).await,
            _ => Err(value_error(format!(
                "diff_patch: unknown mode {}",
                Value::Str(mode).py_repr()
            ))),
        }
    }

    fn check(&self) -> CheckResult {
        CheckResult {
            ok: true,
            missing: Vec::new(),
            message: Some(
                "diff mode uses stdlib difflib; patch mode requires the 'patch' binary on PATH."
                    .to_string(),
            ),
        }
    }
}

/// `str(params.get(key) or default)`.
fn text_or(params: &Value, key: &str, default: &str) -> String {
    match get(params, key) {
        Some(value) if py_truthy(value) => value.py_str(),
        _ => default.to_string(),
    }
}

/// `_read_or_str`, split into its lines.
fn lines_of(params: &Value, field: &str) -> Result<Vec<String>, ToolError> {
    let Some(Value::Str(text)) = get(params, field) else {
        return Err(value_error(format!(
            "diff_patch: params['{field}'] must be a string."
        )));
    };
    if !as_bool(get(params, &format!("{field}_path")), false) {
        return Ok(py_splitlines_keepends(text));
    }
    let path = expand_user_path(text);
    let bytes = std::fs::read(&path.buf).map_err(|err| os_error(&err, &path.display))?;
    let text = universal_newlines(&decode_text(Codec::Utf8, &bytes)?);
    Ok(py_splitlines_keepends(&text))
}

fn diff(params: &Value) -> Result<ToolResult, ToolError> {
    let old = lines_of(params, "from")?;
    let new = lines_of(params, "to")?;
    let context = match get(params, "context") {
        Some(value) => py_int(value).map_err(|err| ToolError {
            py_class: err.py_class,
            message: err.message,
            cause: ErrorCause::None,
        })?,
        None => 3,
    };
    let from_label = text_or(params, "from_label", "a");
    let to_label = text_or(params, "to_label", "b");
    let text = crate::difflib::unified_diff(&old, &new, &from_label, &to_label, context);
    let raw = Dict::from_iter([
        (Value::from("mode"), Value::from("diff")),
        (Value::from("context"), Value::from(context)),
    ]);
    Ok(ToolResult::new(Value::Str(text), Value::Dict(raw)))
}

async fn patch(params: &Value, call: &ToolCall<'_>) -> Result<ToolResult, ToolError> {
    let required = |key: &str| match get(params, key) {
        Some(Value::Str(text)) if !text.is_empty() => Ok(text.clone()),
        _ => Err(value_error(format!(
            "diff_patch: params['{key}'] required."
        ))),
    };
    let text = required("patch")?;
    let target = required("target")?;
    let binary = resolve_binary(&["patch"])
        .ok_or_else(|| ToolError::message("diff_patch: 'patch' binary not on PATH."))?;

    let dir = TempDirGuard::new("tmp").map_err(|err| temp_dir_error(&err))?;
    let file = dir.path().join("diff.patch");
    let file_name = file.to_string_lossy().into_owned();
    std::fs::write(&file, text).map_err(|err| os_error(&err, &file_name))?;
    let cmd = [
        binary,
        "-p0".to_string(),
        "-i".to_string(),
        file_name,
        target.clone(),
    ];
    let done = run_command(&cmd, None, None, call).await?;
    if done.exit_code != 0 {
        let message = format!(
            "diff_patch: patch failed (exit {}): {}",
            done.exit_code,
            output_of(&done)
        );
        return Err(process_exit(message, done.exit_code));
    }
    let raw = Dict::from_iter([(Value::from("mode"), Value::from("patch"))]);
    Ok(ToolResult::of_process(
        Value::Str(target),
        Value::Dict(raw),
        done,
    ))
}
