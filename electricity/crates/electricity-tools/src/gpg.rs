//! `plugins/gpg.py`, ported: encrypt, decrypt, sign and verify with `gpg`.
//!
//! The passphrase goes to `gpg` in a file that only the user can read, as in
//! Python. It is in no argument, no error and no recorded stderr.

use crate::agent_cli::TempDirGuard;
use crate::fs::{as_bool, expand_user_path, get, os_error, py_truthy, value_error};
use crate::process::resolve_binary;
use crate::subprocess_tool::{check_binary, output_of, process_exit, run_command, temp_dir_error};
use crate::{CheckResult, ToolCall, ToolError, ToolPlugin, ToolResult};
use async_trait::async_trait;
use electricity_value::{Dict, Value};
use std::io::Write;

const CANDIDATES: [&str; 2] = ["gpg", "gpg2"];
const MASK: &str = "***";

pub struct GpgPlugin;

/// The `gpg` command, and the passphrase that no record may show.
struct Command {
    argv: Vec<String>,
    passphrase: Option<String>,
    /// Holds the file with the passphrase: only its user can open it, and it
    /// is gone with this command, on every way out.
    _folder: Option<TempDirGuard>,
}

/// A file in *folder* with the passphrase, for `gpg` to read.
fn passphrase_file(folder: &TempDirGuard, passphrase: &str) -> Result<String, ToolError> {
    let file = folder.path().join("passphrase");
    let path = file.to_string_lossy().into_owned();
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options
        .open(&file)
        .and_then(|mut file| file.write_all(passphrase.as_bytes()))
        .map_err(|err| os_error(&err, &path))?;
    Ok(path)
}

impl Command {
    fn new(binary: String, passphrase: Option<String>) -> Result<Self, ToolError> {
        let mut command = Command {
            argv: vec![binary],
            passphrase: None,
            _folder: None,
        };
        command.add(&["--batch", "--yes", "--quiet"]);
        if let Some(passphrase) = passphrase {
            let folder = TempDirGuard::new("tmp").map_err(|err| temp_dir_error(&err))?;
            let file = passphrase_file(&folder, &passphrase)?;
            command.add(&["--pinentry-mode", "loopback", "--passphrase-file", &file]);
            command.passphrase = Some(passphrase);
            command._folder = Some(folder);
        }
        Ok(command)
    }

    fn add(&mut self, args: &[&str]) {
        self.argv.extend(args.iter().map(ToString::to_string));
    }

    fn masked(&self, text: &str) -> String {
        match &self.passphrase {
            Some(passphrase) => text.replace(passphrase, MASK),
            None => text.to_string(),
        }
    }

    /// The arguments as `meta.raw` records them: the file with the passphrase
    /// is another one in every run, and gone after it.
    fn recorded_args(&self) -> Value {
        let mut args = self.argv[1..].to_vec();
        if self.passphrase.is_some() {
            if let Some(at) = args.iter().position(|arg| arg == "--passphrase-file") {
                args[at + 1] = MASK.to_string();
            }
        }
        Value::List(args.into_iter().map(Value::Str).collect())
    }

    async fn run(
        &self,
        input: Option<&str>,
        call: &ToolCall<'_>,
    ) -> Result<crate::process::Completed, ToolError> {
        let timed_out = format!("gpg exceeded timeout of {}s", call.timeout_seconds);
        run_command(&self.argv, input, Some(timed_out), call).await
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
        let mut cmd = Command::new(binary, text("passphrase").map(Value::py_str))?;
        if as_bool(get(&params, "armor"), true) && matches!(mode.as_str(), "encrypt" | "sign") {
            cmd.add(&["--armor"]);
        }
        match mode.as_str() {
            "encrypt" => {
                let recipient = required(&params, "encrypt", "recipient")?;
                cmd.add(&["--recipient", &recipient, "--encrypt"]);
            }
            "decrypt" => cmd.add(&["--decrypt"]),
            "sign" => {
                if let Some(Value::Str(signer)) = text("signer") {
                    cmd.add(&["--local-user", signer]);
                }
                let detached = as_bool(get(&params, "detached"), false);
                cmd.add(&[if detached { "--detach-sign" } else { "--sign" }]);
            }
            _ => {
                required(&params, "verify", "signature")?;
            }
        }
        let output = match text("output") {
            Some(Value::Str(path)) => Some(path.clone()),
            _ => None,
        };
        if let Some(path) = &output {
            cmd.add(&["--output", path]);
        }
        if mode == "verify" {
            return verify(cmd, &params, from_path, call).await;
        }

        let done = if from_path {
            let Some(Value::Str(source)) = text("input") else {
                return Err(value_error(
                    "gpg: from_path=True requires params['input'] path.",
                ));
            };
            cmd.add(&[&expand_user_path(source).display]);
            cmd.run(None, call).await?
        } else {
            let payload = match get(&params, "input") {
                None | Some(Value::None) => "",
                Some(Value::Str(text)) => text,
                Some(_) => {
                    return Err(value_error(
                        "gpg in-memory mode: params['input'] must be str.",
                    ));
                }
            };
            cmd.run(Some(payload), call).await?
        };
        if done.exit_code != 0 {
            let message = format!(
                "gpg failed (exit {}): {}",
                done.exit_code,
                cmd.masked(output_of(&done))
            );
            return Err(process_exit(message, done.exit_code));
        }
        let raw = Dict::from_iter([
            (Value::from("mode"), Value::Str(mode)),
            (Value::from("args"), cmd.recorded_args()),
        ]);
        let value = Value::Str(output.unwrap_or_else(|| done.stdout.clone()));
        let stderr = cmd.masked(&done.stderr);
        let mut result = ToolResult::of_process(value, Value::Dict(raw), done);
        result.stderr = Some(stderr);
        Ok(result)
    }

    fn check(&self) -> CheckResult {
        check_binary(&CANDIDATES, Some("gpg"), None, None)
    }
}

/// `_run_verify`: a bad signature is the answer `false`, not a failure.
async fn verify(
    mut cmd: Command,
    params: &Value,
    from_path: bool,
    call: &ToolCall<'_>,
) -> Result<ToolResult, ToolError> {
    let signature = required(params, "verify", "signature")?;
    let payload = get(params, "input");
    cmd.add(&["--verify"]);
    let dir = TempDirGuard::new("tmp").map_err(|err| temp_dir_error(&err))?;
    if from_path {
        cmd.add(&[&expand_user_path(&signature).display]);
        if let Some(Value::Str(path)) = payload {
            cmd.add(&[&expand_user_path(path).display]);
        }
    } else {
        let data = match payload {
            None | Some(Value::None) => String::new(),
            Some(value) => value.py_str(),
        };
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
    let stderr = cmd.masked(&done.stderr);
    let mut result = ToolResult::of_process(value, Value::Dict(raw), done);
    result.stderr = Some(stderr);
    Ok(result)
}
