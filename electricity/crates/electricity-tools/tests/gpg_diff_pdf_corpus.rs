//! Every call in `golden/gpg_diff_pdf_corpus.json`, recorded from Circuitry's
//! own `gpg`, `diff_patch` and `pdf_render` by
//! `electricity/scripts/generate_gpg_diff_pdf_corpus.py`, gets the same answer
//! here. One test, since it sets `PATH`, `HOME` and `TMPDIR` for the process.

// The recorded command is a shell script, and Windows starts none of those.
#![cfg(unix)]

use electricity_tools::agent_cli::TempDirGuard;
use electricity_tools::{ErrorCause, ToolCall, ToolError, ToolResult, build_plugin};
use electricity_value::{CancellationToken, Dict, Value};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

const CORPUS: &str = include_str!("golden/gpg_diff_pdf_corpus.json");

fn field<'a>(value: &'a Value, name: &str) -> &'a Value {
    value.as_dict().unwrap().get(&Value::from(name)).unwrap()
}

fn text<'a>(value: &'a Value, name: &str) -> &'a str {
    field(value, name).as_str().unwrap()
}

fn entries(value: &Value) -> impl Iterator<Item = (&str, &Value)> {
    let dict = value.as_dict().unwrap();
    dict.iter()
        .map(|(name, item)| (name.as_str().unwrap(), item))
}

fn replace(value: &Value, change: &dyn Fn(&str) -> String) -> Value {
    match value {
        Value::Str(text) => Value::Str(change(text)),
        Value::List(items) => Value::List(items.iter().map(|v| replace(v, change)).collect()),
        Value::Dict(dict) => Value::Dict(
            dict.iter()
                .map(|(key, item)| (key.clone(), replace(item, change)))
                .collect(),
        ),
        other => other.clone(),
    }
}

/// *text* with each `<root>/temp/tmpXXXXXX` as `<temp>`, and `diff_patch`'s
/// own file in one the same, since Python makes that file without a folder.
fn shown(text: &str, root: &str) -> String {
    let text = text.replace(root, "<root>");
    let mut pieces = text.split("<root>/temp/tmp");
    let mut out = pieces.next().unwrap_or_default().to_string();
    for piece in pieces {
        let rest = piece.trim_start_matches(|c: char| c.is_ascii_alphanumeric() || c == '_');
        out.push_str("<temp>");
        out.push_str(rest.strip_prefix("/diff.patch").unwrap_or(rest));
    }
    out
}

fn make_commands(root: &Path, corpus: &Value) {
    for (folder, names) in entries(field(corpus, "folders")) {
        std::fs::create_dir(root.join(folder)).unwrap();
        let Value::List(names) = names else { panic!() };
        for name in names {
            let command = root.join(folder).join(name.as_str().unwrap());
            std::fs::write(&command, text(corpus, "fake")).unwrap();
            std::fs::set_permissions(&command, PermissionsExt::from_mode(0o755)).unwrap();
        }
    }
    for (name, hex) in entries(field(corpus, "files")) {
        let hex = hex.as_str().unwrap();
        let byte = |at| u8::from_str_radix(&hex[at..at + 2], 16).unwrap();
        let bytes: Vec<u8> = (0..hex.len()).step_by(2).map(byte).collect();
        std::fs::write(root.join(name), bytes).unwrap();
    }
    std::fs::create_dir(root.join("temp")).unwrap();
}

fn answer(result: Result<ToolResult, ToolError>) -> Value {
    let text = |text: Option<String>| text.map_or(Value::None, Value::Str);
    let code = |code: Option<i32>| code.map_or(Value::None, |code| Value::from(i64::from(code)));
    let fields = match result {
        Ok(done) => vec![
            ("value", done.value),
            ("raw", done.raw),
            ("stdout", text(done.stdout)),
            ("stderr", text(done.stderr)),
            ("exit_code", code(done.exit_code)),
        ],
        Err(err) => {
            let (class, exit_code) = match err.cause {
                ErrorCause::ProcessExit { exit_code } => ("ProcessExitError", Some(exit_code)),
                _ => (err.py_class.name(), None),
            };
            vec![
                ("error", Value::from(class)),
                ("message", Value::Str(err.message)),
                ("exit_code", code(exit_code)),
            ]
        }
    };
    let pairs = fields
        .into_iter()
        .map(|(key, item)| (Value::from(key), item));
    Value::Dict(Dict::from_iter(pairs))
}

#[tokio::test]
async fn every_recorded_call_answers_as_circuitry_does() {
    let corpus = electricity_json::loads(CORPUS).unwrap();
    let dir = TempDirGuard::new("gpg-diff-pdf-").unwrap();
    let root = dir.path().to_str().unwrap();
    make_commands(dir.path(), &corpus);
    // SAFETY: the only test of this binary, before it starts anything.
    unsafe {
        std::env::set_var("HOME", format!("{root}/home"));
        std::env::set_var("TMPDIR", format!("{root}/temp"));
    }
    let Value::List(cases) = field(&corpus, "cases") else {
        panic!()
    };
    let token = CancellationToken::new();
    for case in cases {
        // SAFETY: no other thread reads the environment between two calls.
        unsafe { std::env::set_var("PATH", format!("{root}/{}", text(case, "folder"))) };
        let params = replace(field(case, "params"), &|text| text.replace("<root>", root));
        let call = ToolCall {
            timeout_seconds: field(case, "timeout").py_str().parse().unwrap(),
            config: &Value::None,
            token: &token,
            armed: true,
            secret_headers: &[],
            scrub: None,
            on_live: None,
            on_agent_live: None,
            agent_attempt: 1,
            agent_earlier_attempts: None,
            limited: false,
            confine_to: None,
            output_limit: None,
        };
        let plugin = build_plugin(text(case, "provider"), &Value::None).unwrap();
        let got = answer(plugin.execute(params, &call).await);
        let got = replace(&got, &|text| shown(text, root));
        assert_eq!(&got, field(case, "answer"), "{case:?}");
    }
    let left = std::fs::read_dir(dir.path().join("temp")).unwrap().count();
    assert_eq!(left, 0, "a temporary folder was left behind");
}
