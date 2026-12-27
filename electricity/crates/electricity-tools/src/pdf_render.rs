//! `plugins/pdf_render.py`, ported: HTML to PDF with `weasyprint` or
//! `wkhtmltopdf`, whichever `PATH` has first.

use crate::agent_cli::TempDirGuard;
use crate::fs::{as_bool, expand_user_path, get, mkdir_parents, os_error, value_error};
use crate::process::resolve_binary;
use crate::subprocess_tool::{output_of, process_exit, run_command, temp_dir_error};
use crate::{CheckResult, ToolCall, ToolError, ToolPlugin, ToolResult};
use async_trait::async_trait;
use electricity_value::{Dict, Value};
use std::path::Path;

const CANDIDATES: [&str; 2] = ["weasyprint", "wkhtmltopdf"];

pub struct PdfRenderPlugin;

/// Which of the commands *binary* is: on Windows its file is `weasyprint.exe`.
fn program_name(binary: &str) -> String {
    let name = match cfg!(windows) {
        true => Path::new(binary).file_stem(),
        false => Path::new(binary).file_name(),
    };
    name.unwrap_or_default().to_string_lossy().into_owned()
}

#[async_trait(?Send)]
impl ToolPlugin for PdfRenderPlugin {
    fn name(&self) -> &str {
        "pdf_render"
    }

    async fn execute(&self, params: Value, call: &ToolCall<'_>) -> Result<ToolResult, ToolError> {
        let output = match get(&params, "output") {
            Some(Value::Str(path)) if !path.is_empty() => expand_user_path(path),
            _ => return Err(value_error("pdf_render: params['output'] required.")),
        };
        let binary = resolve_binary(&CANDIDATES).ok_or_else(|| {
            ToolError::message("pdf_render: none of ['weasyprint', 'wkhtmltopdf'] on PATH.")
        })?;
        let Some(Value::Str(input)) = get(&params, "input") else {
            return Err(value_error("pdf_render: params['input'] must be a string."));
        };
        match output.buf.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => mkdir_parents(parent)?,
            _ => {}
        }

        let dir = TempDirGuard::new("tmp").map_err(|err| temp_dir_error(&err))?;
        let page = if as_bool(get(&params, "from_path"), false) {
            input.clone()
        } else {
            let file = dir.path().join("input.html");
            let name = file.to_string_lossy().into_owned();
            std::fs::write(&file, input).map_err(|err| os_error(&err, &name))?;
            name
        };
        let program = program_name(&binary);
        let mut cmd = vec![binary.clone()];
        if let (true, Some(Value::Str(url))) = (program == "weasyprint", get(&params, "base_url")) {
            cmd.extend(["--base-url".to_string(), url.clone()]);
        }
        cmd.extend([page, output.display.clone()]);

        let done = run_command(&cmd, None, None, call).await?;
        if done.exit_code != 0 {
            let message = format!(
                "pdf_render: {program} failed (exit {}): {}",
                done.exit_code,
                output_of(&done)
            );
            return Err(process_exit(message, done.exit_code));
        }
        let args = cmd.drain(1..).map(Value::Str).collect();
        let raw = Dict::from_iter([
            (Value::from("binary"), Value::Str(binary)),
            (Value::from("args"), Value::List(args)),
        ]);
        let value = Value::Str(output.display);
        Ok(ToolResult::of_process(value, Value::Dict(raw), done))
    }

    fn check(&self) -> CheckResult {
        if resolve_binary(&CANDIDATES).is_some() {
            return CheckResult {
                ok: true,
                ..CheckResult::default()
            };
        }
        CheckResult {
            ok: false,
            missing: vec!["binary:weasyprint".to_string()],
            message: Some("install weasyprint (preferred) or wkhtmltopdf.".to_string()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Only `weasyprint` gets `--base-url`, and errors name the command.
    #[test]
    fn the_command_has_one_name_on_every_system() {
        let binary = match cfg!(windows) {
            true => r"C:\bin\weasyprint.EXE",
            false => "/bin/weasyprint",
        };
        assert_eq!(program_name(binary), "weasyprint");
    }
}
