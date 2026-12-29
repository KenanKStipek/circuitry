//! `plugins/gpg.py`, ported: encrypt, decrypt, sign and verify with `gpg`.
//!
//! `gpg` reads the passphrase from a file that only the user can read, as in
//! Python: other users can see the arguments of a process. Neither it nor the
//! name of that file is in an error, a recorded argument or a recorded stderr.

use crate::agent_cli::TempDirGuard;
use crate::fs::{as_bool, expand_user_path, get, os_error, py_truthy, value_error};
use crate::process::{Completed, resolve_binary};
use crate::run_processes::temporary_folder;
use crate::subprocess_tool::{check_binary, process_exit, run_command, temp_dir_error};
use crate::{CheckResult, ErrorCause, ToolCall, ToolError, ToolPlugin, ToolResult};
use async_trait::async_trait;
use electricity_compiler::structural::py_class_name;
use electricity_platform::errors::strerror;
use electricity_platform::private_files::private;
use electricity_value::pycompat::py_strip;
use electricity_value::{Dict, Value};
use std::io::Write;
use std::path::Path;

const CANDIDATES: [&str; 2] = ["gpg", "gpg2"];
const MASK: &str = "***";
const FILE_NAME: &str = "passphrase";
const FILE_OPTION: &str = "--passphrase-file";

pub struct GpgPlugin;

/// The `gpg` command as `meta.raw` records it: [`MASK`] is in the place of the
/// name of the file with the passphrase.
struct Command {
    argv: Vec<String>,
    passphrase: Option<String>,
}

impl Command {
    fn new(binary: String, passphrase: Option<String>) -> Self {
        let mut command = Command {
            argv: vec![binary],
            passphrase,
        };
        command.add(&["--batch", "--yes", "--quiet"]);
        if command.passphrase.is_some() {
            command.add(&["--pinentry-mode", "loopback", FILE_OPTION, MASK]);
        }
        command
    }

    fn add(&mut self, args: &[&str]) {
        self.argv.extend(args.iter().map(ToString::to_string));
    }

    fn masked(&self, text: &str) -> String {
        match &self.passphrase {
            // What a process prints has a line break for each carriage return.
            Some(passphrase) => text.replace(&passphrase.replace('\r', "\n"), MASK),
            None => text.to_string(),
        }
    }

    fn recorded_args(&self) -> Value {
        Value::List(self.argv[1..].iter().cloned().map(Value::Str).collect())
    }

    /// `_run_gpg`: the output shows [`MASK`] for the name of the file, and
    /// stderr for the passphrase too.
    async fn run(&self, input: Option<&str>, call: &ToolCall<'_>) -> Result<Completed, ToolError> {
        let timed_out = Some(format!("gpg exceeded timeout of {}s", call.timeout_seconds));
        let Some(passphrase) = &self.passphrase else {
            return run_command(&self.argv, input, timed_out, call).await;
        };
        let folder = temporary_folder(|folder| write_private(&folder.join(FILE_NAME), passphrase))?;
        let file_name = folder.path().join(FILE_NAME).to_string_lossy().into_owned();
        let mut argv = self.argv.clone();
        if let Some(at) = argv.iter().position(|arg| arg == FILE_OPTION) {
            argv[at + 1] = file_name.clone();
        }
        let hide = |stdout: &mut String, stderr: &mut String| {
            *stdout = stdout.replace(&file_name, MASK);
            *stderr = self.masked(&stderr.replace(&file_name, MASK));
        };
        let mut done = run_command(&argv, input, timed_out, call).await;
        match &mut done {
            Ok(done) => hide(&mut done.stdout, &mut done.stderr),
            Err(ToolError {
                cause: ErrorCause::OutputLimit(Some(printed)),
                ..
            }) => hide(&mut printed.stdout, &mut printed.stderr),
            Err(_) => {}
        }
        done
    }
}

/// The new file *path* with *passphrase* in it, for the user alone from the
/// moment it is there.
fn write_private(path: &Path, passphrase: &str) -> Result<(), ToolError> {
    let mut options = std::fs::OpenOptions::new();
    private(options.write(true).create_new(true))
        .open(path)
        .and_then(|mut file| file.write_all(passphrase.as_bytes()))
        .map_err(|err| {
            ToolError::message(format!(
                "gpg: could not write the passphrase to a temporary file: {}",
                strerror(&err)
            ))
        })
}

/// `_checked_passphrase`.
fn checked_passphrase(value: Option<&Value>) -> Result<Option<String>, ToolError> {
    let passphrase = value.map(Value::py_str);
    match passphrase {
        Some(text) if text.contains(['\n', '\0']) => Err(value_error(
            "gpg: params['passphrase'] must be a single line: gpg reads it only up to the \
             first line break or null byte. If it comes from a file, remove the line break \
             at its end.",
        )),
        passphrase => Ok(passphrase),
    }
}

/// `_file_beside`: the new file that `gpg` writes when it isn't told which.
fn file_beside(source: &str, armor: bool, detached: bool) -> Result<String, ToolError> {
    let ending = match (armor, detached) {
        (true, _) => ".asc",
        (false, true) => ".sig",
        (false, false) => ".gpg",
    };
    let path = format!("{source}{ending}");
    if std::fs::symlink_metadata(&path).is_ok() {
        return Err(value_error(format!(
            "gpg: the result would replace {}, which is already there. \
             Say in params['output'] where to write it.",
            Value::from(path.as_str()).py_repr()
        )));
    }
    Ok(path)
}

/// `_checked_input`: `None` only where `verify` can do without it, for a file
/// that has what was signed inside.
fn checked_input(params: &Value, mode: &str, from_path: bool) -> Result<Option<String>, ToolError> {
    let given = get(params, "input");
    match (given, from_path, mode) {
        (Some(Value::Str(path)), true, "verify") => Ok(Some(expand_user_path(path).display)),
        (_, true, "verify") => Ok(None),
        (Some(Value::Str(path)), true, _) if !path.is_empty() => {
            Ok(Some(expand_user_path(path).display))
        }
        (_, true, _) => Err(value_error(
            "gpg: from_path=True requires params['input'] path.",
        )),
        (None | Some(Value::None), false, _) => Err(value_error(format!(
            "gpg {mode}: params['input'] required. An empty text has to be written: input: \"\"."
        ))),
        (Some(value), false, "verify") => Ok(Some(value.py_str())),
        (Some(Value::Str(text)), false, _) => Ok(Some(text.clone())),
        (Some(_), false, _) => Err(value_error(
            "gpg in-memory mode: params['input'] must be str.",
        )),
    }
}

/// `plugins/base.py::_of_kind` for a text: `None` where there is nothing.
fn text_param<'a>(
    params: &'a Value,
    key: &str,
    what: &str,
) -> Result<Option<&'a String>, ToolError> {
    match get(params, key) {
        None | Some(Value::None) => Ok(None),
        Some(Value::Str(text)) => Ok(Some(text).filter(|text| !text.is_empty())),
        Some(other) => {
            let hint = match other {
                Value::List(_) | Value::Dict(_) => String::new(),
                _ => format!(" Put {what} in quotes."),
            };
            Err(value_error(format!(
                "gpg: params['{key}'] must be a text, got {}.{hint}",
                py_class_name(other)
            )))
        }
    }
}

fn required(params: &Value, mode: &str, key: &str) -> Result<String, ToolError> {
    match get(params, key) {
        Some(Value::Str(text)) if !text.is_empty() => Ok(text.clone()),
        _ => Err(value_error(format!(
            "gpg {mode}: params['{key}'] required."
        ))),
    }
}

#[async_trait(?Send)]
impl ToolPlugin for GpgPlugin {
    fn name(&self) -> &str {
        "gpg"
    }

    async fn execute(&self, params: Value, call: &ToolCall<'_>) -> Result<ToolResult, ToolError> {
        let text = |key: &str| get(&params, key).filter(|value| py_truthy(value));
        let mode = match text("mode") {
            Some(mode) => mode.py_str().to_lowercase(),
            None => "encrypt".to_string(),
        };
        if !["encrypt", "decrypt", "sign", "verify"].contains(&mode.as_str()) {
            return Err(value_error(format!(
                "gpg: mode must be one of ('encrypt', 'decrypt', 'sign', 'verify'), got {}",
                Value::Str(mode).py_repr()
            )));
        }
        let binary = resolve_binary(&CANDIDATES)
            .ok_or_else(|| ToolError::message("gpg: binary not found on PATH."))?;

        let from_path = as_bool(get(&params, "from_path"), false);
        let mut cmd = Command::new(binary, checked_passphrase(text("passphrase"))?);
        let armor = as_bool(get(&params, "armor"), true);
        if armor && matches!(mode.as_str(), "encrypt" | "sign") {
            cmd.add(&["--armor"]);
        }
        let detached = mode == "sign" && as_bool(get(&params, "detached"), false);
        match mode.as_str() {
            "encrypt" => {
                let recipient = required(&params, "encrypt", "recipient")?;
                cmd.add(&["--recipient", &recipient, "--encrypt"]);
            }
            "decrypt" => cmd.add(&["--decrypt"]),
            "sign" => {
                if let Some(signer) = text_param(&params, "signer", "the key's id")? {
                    cmd.add(&["--local-user", signer]);
                }
                cmd.add(&[if detached { "--detach-sign" } else { "--sign" }]);
            }
            _ => {
                required(&params, "verify", "signature")?;
            }
        }
        let input = checked_input(&params, &mode, from_path)?;
        let output = match get(&params, "output") {
            // It has no result to write.
            Some(other) if mode == "verify" && !matches!(other, Value::Str(_)) => None,
            _ => text_param(&params, "output", "it")?,
        };
        let output = match (output, &input) {
            (Some(path), _) => Some(path.clone()),
            (_, Some(source)) if from_path && matches!(mode.as_str(), "encrypt" | "sign") => {
                Some(file_beside(source, armor, detached)?)
            }
            _ => None,
        };
        if let Some(path) = &output {
            cmd.add(&["--output", path]);
        }
        if mode == "verify" {
            return verify(cmd, &params, input, from_path, call).await;
        }

        let done = if from_path {
            cmd.add(&[input.as_deref().unwrap_or_default()]);
            cmd.run(None, call).await?
        } else {
            cmd.run(input.as_deref(), call).await?
        };
        if done.exit_code != 0 {
            let shown = match done.stderr.as_str() {
                "" => cmd.masked(&done.stdout),
                stderr => stderr.to_string(),
            };
            let message = format!("gpg failed (exit {}): {}", done.exit_code, py_strip(&shown));
            return Err(process_exit(message, done.exit_code));
        }
        let raw = Dict::from_iter([
            (Value::from("mode"), Value::Str(mode)),
            (Value::from("args"), cmd.recorded_args()),
        ]);
        let value = Value::Str(output.unwrap_or_else(|| done.stdout.clone()));
        Ok(ToolResult::of_process(value, Value::Dict(raw), done))
    }

    fn check(&self) -> CheckResult {
        check_binary(&CANDIDATES, Some("gpg"), None, None)
    }
}

/// `_run_verify`: a bad signature is the answer `false`, not a failure.
async fn verify(
    mut cmd: Command,
    params: &Value,
    input: Option<String>,
    from_path: bool,
    call: &ToolCall<'_>,
) -> Result<ToolResult, ToolError> {
    let signature = required(params, "verify", "signature")?;
    cmd.add(&["--verify"]);
    let dir = TempDirGuard::new("tmp").map_err(|err| temp_dir_error(&err))?;
    if from_path {
        cmd.add(&[&expand_user_path(&signature).display]);
        if let Some(path) = &input {
            cmd.add(&[path]);
        }
    } else {
        let data = input.unwrap_or_default();
        for (name, content) in [("sig.asc", signature), ("data.txt", data)] {
            let file = dir.path().join(name);
            let path = file.to_string_lossy().into_owned();
            std::fs::write(&file, content).map_err(|err| os_error(&err, &path))?;
            cmd.add(&[&path]);
        }
    }
    let done = cmd.run(None, call).await?;
    let raw = Dict::from_iter([
        (Value::from("args"), cmd.recorded_args()),
        (Value::from("binary"), Value::from(cmd.argv[0].as_str())),
    ]);
    let value = Value::Bool(done.exit_code == 0);
    Ok(ToolResult::of_process(value, Value::Dict(raw), done))
}
