//! The command line a tool step runs. `shell` has its program in
//! `params.command`; a command tool (`git`, `ripgrep`, ...) has only
//! `args`, and its program is the tool's own.

use electricity_bytecode::command_tools::command_tool_candidates;
use serde_json::Value;

/// The program of a command tool, by the first name it is looked up
/// under; `None` for any other tool.
pub(crate) fn command_tool_program(provider: &str) -> Option<&'static str> {
    let provider = electricity_value::pycompat::py_strip(provider).to_lowercase();
    command_tool_candidates(&provider)?.first().copied()
}

/// The program a tool step runs, once its params are rendered. A
/// command tool that has run names the one it found (`meta.binary`).
pub(crate) fn program(meta: &Value) -> Option<String> {
    let params = meta.get("params_rendered")?.as_object()?;
    let provider = meta.get("provider").and_then(Value::as_str);
    let Some(tool) = provider.and_then(command_tool_program) else {
        return Some(params.get("command")?.as_str()?.to_string());
    };
    let found = meta
        .get("binary")
        .and_then(Value::as_str)
        .and_then(|path| std::path::Path::new(path).file_name()?.to_str());
    Some(found.unwrap_or(tool).to_string())
}

/// [`program`] and its arguments.
pub(crate) fn command_line(meta: &Value) -> Option<String> {
    let program = program(meta)?;
    let args = meta
        .pointer("/params_rendered/args")
        .and_then(Value::as_array);
    let args = args.into_iter().flatten().map(crate::render::display_value);
    Some(join(program, args))
}

/// *program* and *args* on one line; no trailing space without any.
pub(crate) fn join(program: String, args: impl Iterator<Item = String>) -> String {
    let args = args.collect::<Vec<_>>().join(" ");
    if args.is_empty() {
        return program;
    }
    format!("{program} {args}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn of(meta: Value) -> Option<String> {
        command_line(&meta)
    }

    #[test]
    fn a_command_tool_shows_the_program_it_ran_before_its_args() {
        let params = json!({"args": ["status", "-s", 1]});
        assert_eq!(
            of(json!({"provider": "git", "params_rendered": params})).as_deref(),
            Some("git status -s 1")
        );
        assert_eq!(
            of(json!({"provider": " ImageMagick ", "params_rendered": params})).as_deref(),
            Some("magick status -s 1")
        );
        assert_eq!(
            of(
                json!({"provider": "imagemagick", "binary": "/usr/bin/convert", "params_rendered": params})
            )
            .as_deref(),
            Some("convert status -s 1")
        );
    }

    #[test]
    fn shell_shows_its_command_and_a_tool_without_one_shows_nothing() {
        let shell = json!({"command": "ls", "args": ["-la"]});
        assert_eq!(
            of(json!({"provider": "shell", "params_rendered": shell})).as_deref(),
            Some("ls -la")
        );
        assert_eq!(
            of(json!({"provider": "gpg", "params_rendered": {"mode": "sign"}})),
            None
        );
        assert_eq!(of(json!({"provider": "git"})), None);
    }
}
