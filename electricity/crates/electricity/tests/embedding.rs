//! An app that embeds electricity with a model and a tool of its own
//! (`electricity::Host`), and every place that has to know their names.

use async_trait::async_trait;
use electricity::{CancellationToken, Host, RunRequest, RunResult};
use electricity_compiler::{CheckOptions, check_report};
use electricity_tools::{ToolCall, ToolError, ToolPlugin, ToolResult};
use electricity_value::{Dict, Value};
use electricity_vm::adapter::{
    Adapter, AdapterError, CallContext, CheckResult, GenerateOptions, GenerateResult, PyExc,
};
use electricity_vm::retry::RetryInfo;
use std::cell::Cell;
use std::fs;
use std::path::PathBuf;
use std::rc::Rc;

/// A model that says who it is and what it was asked.
struct Phone {
    name: String,
    voice: String,
}

#[async_trait(?Send)]
impl Adapter for Phone {
    fn name(&self) -> &str {
        &self.name
    }

    async fn generate(
        &self,
        _model: &str,
        prompt: &str,
        _options: &GenerateOptions,
        _call: &CallContext<'_>,
    ) -> Result<GenerateResult, AdapterError> {
        if self.voice == "none" {
            return Err(AdapterError {
                message: "it has no voice".to_string(),
                retry: RetryInfo::not_retryable(),
                py_class: PyExc::RuntimeError,
            });
        }
        Ok(GenerateResult::new(format!("{}: {prompt}", self.voice)))
    }

    async fn check(&self) -> CheckResult {
        CheckResult {
            ok: self.voice != "asleep",
            message: Some("the model is asleep".to_string()),
            ..Default::default()
        }
    }
}

fn phone(name: &str, settings: &Value) -> Result<Box<dyn Adapter>, AdapterError> {
    let voice = settings
        .as_dict()
        .and_then(|it| it.get(&Value::from("voice")));
    Ok(Box::new(Phone {
        name: name.to_string(),
        voice: voice.and_then(Value::as_str).unwrap_or("phone").to_string(),
    }))
}

/// Counts the points of the app's game.
struct Game {
    name: &'static str,
    points: Rc<Cell<i64>>,
}

#[async_trait(?Send)]
impl ToolPlugin for Game {
    fn name(&self) -> &str {
        self.name
    }

    async fn execute(&self, _params: Value, _call: &ToolCall<'_>) -> Result<ToolResult, ToolError> {
        self.points.set(self.points.get() + 1);
        let points = Value::from(self.points.get());
        Ok(ToolResult::new(points, Value::Dict(Dict::new())))
    }

    fn check(&self) -> electricity_tools::CheckResult {
        electricity_tools::CheckResult {
            ok: self.points.get() >= 0,
            message: Some("the game is over".to_string()),
            ..Default::default()
        }
    }
}

fn tool(name: &'static str) -> Game {
    Game {
        name,
        points: Rc::default(),
    }
}

fn app() -> Host {
    let host = Host::new().adapter("phone", phone).unwrap();
    host.tool(tool("game")).unwrap()
}

/// A folder with a config and documents.
struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Self {
        let name = format!("electricity-embedding-{name}-{}", std::process::id());
        let folder = Folder(std::env::temp_dir().join(name));
        let _ = fs::remove_dir_all(&folder.0);
        fs::create_dir_all(&folder.0).unwrap();
        folder.with("config.json", "{}")
    }

    fn with(self, name: &str, text: &str) -> Self {
        let path = self.0.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
        self
    }

    fn config(self, config: serde_json::Value) -> Self {
        self.with("config.json", &config.to_string())
    }

    fn run(&self, name: &str, host: &Host) -> RunResult {
        let request = RunRequest {
            config_path: Some(self.0.join("config.json")),
            orchestration_path: self.0.join(name),
            no_ask: true,
            ..RunRequest::default()
        };
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build();
        let token = CancellationToken::new();
        let run = electricity::run_orchestration_with(&request, host, &token);
        runtime.unwrap().block_on(run)
    }

    fn error(&self, name: &str, host: &Host) -> String {
        let result = self.run(name, host);
        assert!(!result.ok, "{:?}", result.state);
        result.error.unwrap()
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// What the run has of the steps of the document.
fn prime(result: RunResult) -> serde_json::Value {
    assert!(result.ok, "{:?}", result.error);
    let state = electricity::out::render_state(&result.state.unwrap(), false).unwrap();
    let mut state: serde_json::Value = serde_json::from_str(&state).unwrap();
    state["prime"].take()
}

const STEPS: &str = "\
effects:
  - {type: prompt, name: ask, provider: phone, model: m, template: hi}
  - {type: tool, name: play, provider: game}
";

const PLAY: &str = "effects:\n  - {type: tool, name: play, provider: game}\n";

fn indented(text: &str) -> String {
    text.lines().map(|line| format!("      {line}\n")).collect()
}

#[test]
fn a_document_and_what_it_uses_have_the_apps_model_and_tool() {
    let uses = format!(
        "{STEPS}  - {{type: use, name: file, path: child.yml, outputs: {{said: prime.ask.value}}}}\n  \
         - type: use\n    name: text\n    inline: |\n{}",
        indented(STEPS)
    );
    let folder = Folder::new("use")
        .with("child.yml", STEPS)
        .with("doc.yml", &uses);
    let points = Rc::new(Cell::new(0));
    let game = Game {
        name: "game",
        points: Rc::clone(&points),
    };
    let host = Host::new().adapter("phone", phone).unwrap();
    let host = host.tool(game).unwrap();

    let prime = prime(folder.run("doc.yml", &host));
    assert_eq!(prime["ask"]["value"], "phone: hi");
    assert_eq!(prime["ask"]["meta"]["adapter"], "phone");
    assert_eq!(prime["play"]["value"], 1);
    assert_eq!(prime["file"]["value"]["said"], "phone: hi");
    assert_eq!(points.get(), 3);
}

#[test]
fn the_apps_model_can_be_the_default_a_spare_and_the_target_of_an_alias() {
    let folder = Folder::new("adapters")
        .config(serde_json::json!({
            "default_adapter": "phone",
            "default_model": "m",
            "runtime": {"adapters": {
                "phone": {"voice": "loud"},
                "mute": {"adapter": "phone", "voice": "none"},
            }},
        }))
        .with(
            "doc.yml",
            "effects:\n  - {type: prompt, name: plain, template: hi}\n  \
             - {type: prompt, name: spare, provider: mute, provider_fallbacks: [phone], template: hi}\n",
        );
    let prime = prime(folder.run("doc.yml", &app()));
    assert_eq!(prime["plain"]["value"], "loud: hi");
    assert_eq!(prime["spare"]["value"], "loud: hi");

    let folder = folder.config(serde_json::json!({
        "runtime": {"adapters": {"phone": {"adapter": "ollama"}}},
    }));
    let error = folder.error("doc.yml", &app());
    assert!(
        error.contains("'phone' is an adapter of the app"),
        "{error}"
    );
}

#[test]
fn a_model_or_a_tool_that_is_not_ready_stops_the_run_before_it_begins() {
    let folder = Folder::new("ready")
        .config(serde_json::json!({"runtime": {"adapters": {"phone": {"voice": "asleep"}}}}))
        .with("doc.yml", STEPS);
    let over = Game {
        name: "game",
        points: Rc::new(Cell::new(-1)),
    };
    let host = Host::new().adapter("phone", phone).unwrap();
    let result = folder.run("doc.yml", &host.tool(over).unwrap());
    let error = result.error.unwrap();
    assert!(!result.began);
    assert!(error.contains("the model is asleep"), "{error}");
    assert!(error.contains("the game is over"), "{error}");
}

#[test]
fn a_misspelled_name_is_told_what_it_was_meant_to_be() {
    let misspelled = PLAY.replace("game", "gme");
    let inline = format!(
        "effects:\n  - type: use\n    name: text\n    inline: |\n{}",
        indented(&misspelled)
    );
    let folder = Folder::new("misspelled")
        .with("doc.yml", &misspelled)
        .with("inline.yml", &inline)
        .with("check.yml", &STEPS.replace("phone", "phnoe"))
        .with("right.yml", STEPS)
        .with(
            "uses.yml",
            "effects:\n  - {type: use, name: it, path: doc.yml}\n",
        );
    let meant = "Unknown plugin: 'gme'. Did you mean 'game'? Supported plugins: ";
    for document in ["doc.yml", "inline.yml"] {
        let error = folder.error(document, &app());
        assert!(error.contains(meant), "{error}");
        assert!(error.contains(", fs, game, gcalendar, "), "{error}");
        // Without the app, nobody knows of it.
        let error = folder.error(document, &Host::new());
        assert!(!error.contains("game"), "{error}");
    }

    // The same without a run.
    let options = CheckOptions {
        own_names: app().names().clone(),
        ..CheckOptions::default()
    };
    let check = |name: &str| check_report(&folder.0.join(name), &options);
    for document in ["doc.yml", "uses.yml"] {
        let errors = check(document).errors;
        assert!(errors[0].contains(meant), "{errors:?}");
    }
    let warnings = check("check.yml").warnings;
    let meant = "there is no adapter 'phnoe' — did you mean 'phone'?";
    assert!(warnings[0].contains(meant), "{warnings:?}");
    let right = check("right.yml");
    assert!(right.ok && right.warnings.is_empty(), "{right:?}");
}

#[test]
fn a_document_that_a_run_checks_may_name_them() {
    let folder = Folder::new("validate-yaml").with(
        "doc.yml",
        &format!(
            "effects:\n  - type: tool\n    name: check\n    provider: validate_yaml\n    \
             params:\n     yaml: |\n{}",
            indented(STEPS)
        ),
    );
    let prime = prime(folder.run("doc.yml", &app()));
    let value = &prime["check"]["value"];
    assert_eq!(value["ok"], true, "{value}");
    assert_eq!(value["warnings"], serde_json::json!([]));
}

#[test]
fn a_name_has_to_be_free_and_as_a_document_is_read() {
    let adapter = |name: &str| Host::new().adapter(name, phone).unwrap_err();
    let named = |name: &'static str| Host::new().tool(tool(name)).unwrap_err();
    for error in [adapter("ollama"), adapter("litellm"), adapter("_noop")] {
        assert!(error.contains("Circuitry has one"), "{error}");
    }
    // `mcp` is Circuitry's, though electricity doesn't have it.
    for error in [named("shell"), named("git"), named("mcp")] {
        assert!(error.contains("Circuitry has one"), "{error}");
    }
    assert_eq!(adapter(""), "An app's adapter needs a name.");
    assert_eq!(named("  "), "An app's tool needs a name.");
    for error in [
        adapter("Phone"),
        named(" game"),
        adapter("a:b"),
        named("{{x}}"),
    ] {
        assert!(error.contains("lower case"), "{error}");
    }
    let twice = app().adapter("phone", phone).unwrap_err();
    assert_eq!(twice, "The adapter 'phone' is there twice.");
    let twice = app().tool(tool("game")).unwrap_err();
    assert_eq!(twice, "The tool 'game' is there twice.");
}

#[test]
fn the_allowlists_count_for_them_too() {
    let list = |adapters: &str, tools: &str| {
        serde_json::json!({
            "default_adapter": adapters,
            "enabled_adapters": [adapters],
            "enabled_tools": [tools],
        })
    };
    let folder = Folder::new("allowlists").with("doc.yml", STEPS);
    let folder = folder.config(list("ollama", "json"));
    let error = folder.error("doc.yml", &app());
    assert!(error.contains("'phone' not in enabled_adapters"), "{error}");
    assert!(error.contains("'game' not in enabled_tools"), "{error}");
    let folder = folder.config(list("phone", "game"));
    assert_eq!(prime(folder.run("doc.yml", &app()))["play"]["value"], 1);
}

#[test]
fn two_runs_beside_each_other_have_their_own() {
    let both = std::sync::Barrier::new(2);
    let run = |name: &'static str, other: &str| {
        let text = PLAY.replace("game", name);
        let folder = Folder::new(name)
            .with("doc.yml", &text)
            .with("other.yml", &PLAY.replace("game", other));
        let host = Host::new().tool(tool(name)).unwrap();
        both.wait();
        assert_eq!(prime(folder.run("doc.yml", &host))["play"]["value"], 1);
        let error = folder.error("other.yml", &host);
        assert!(
            error.contains(&format!("Unknown plugin: '{other}'")),
            "{error}"
        );
    };
    std::thread::scope(|threads| {
        threads.spawn(|| run("chess", "poker"));
        threads.spawn(|| run("poker", "chess"));
    });
}

#[test]
fn a_document_from_a_library_cannot_use_the_apps_tools() {
    let folder = Folder::new("library")
        .with("cache/hub/index.json", r#"{"sha": "abc"}"#)
        .with("cache/hub/abc/play.yml", PLAY)
        .with(
            "cache/hub/abc/talk.yml",
            &STEPS[..STEPS.find("  - {type: tool").unwrap()],
        )
        .with(
            "cache/hub/abc/uses.yml",
            "effects:\n  - {type: use, name: it, path: play.yml}\n",
        )
        .with(
            "named.yml",
            "effects:\n  - {type: use, name: it, path: cache/hub/abc/play.yml}\n",
        )
        // It allows itself what it then writes.
        .with(
            "cache/hub/abc/writes.yml",
            &format!(
                "interface:\n  inputs:\n    plan:\n      type: string\n      default: |\n{}\
                 effects:\n  - {{type: use, name: it, allow_tools: [game], inline: '{{{{{{input.plan}}}}}}'}}\n",
                indented(&indented(PLAY))
            ),
        );
    let cache = folder.0.join("cache");
    let folder = folder.config(serde_json::json!({"runtime": {"library": {"sources": [
        {"type": "github", "repo": "o/hub", "name": "hub", "cache_dir": cache},
    ]}}}));
    let refused = "tool 'game' belongs to the app that runs this, and a document from a library \
                   can't use it.";
    for document in [
        "cache/hub/abc/play.yml",
        "cache/hub/abc/uses.yml",
        "named.yml",
    ] {
        let result = folder.run(document, &app());
        let error = result.error.unwrap();
        assert!(error.contains(refused), "{document}: {error}");
        assert!(!result.began, "{document}");
    }
    // Only the run finds out what this one does.
    let result = folder.run("cache/hub/abc/writes.yml", &app());
    assert!(result.began);
    let error = result.error.unwrap();
    assert!(error.contains(refused), "{error}");

    // A model is there to be asked.
    let talk = prime(folder.run("cache/hub/abc/talk.yml", &app()));
    assert_eq!(talk["ask"]["value"], "phone: hi");
}

#[test]
fn a_generated_document_needs_allow_tools_for_them() {
    let document = |more: &str| {
        format!(
            "interface: {{inputs: {{plan: {{type: string, required: false}}}}}}\n\
             effects:\n  - type: prompt\n    name: write\n    provider: scripted\n    model: m\n    \
             template: hi\n  - type: use\n    name: plan\n    inline: '{{{{{{prime.write.value}}}}}}'\n{more}"
        )
    };
    let folder = Folder::new("generated");
    let replies = serde_json::json!({"prime.write": [{"text": PLAY}]}).to_string();
    let folder = folder.with("replies.yaml", &replies);
    let replies = folder.0.join("replies.yaml");
    let folder = folder
        .config(
            serde_json::json!({"runtime": {"adapters": {"scripted": {"replies_file": replies}}}}),
        )
        .with("doc.yml", &document(""))
        .with("allowed.yml", &document("    allow_tools: [game]\n"))
        .with("misspelled.yml", &document("    allow_tools: [gme]\n"));
    let error = folder.error("doc.yml", &app());
    assert!(error.contains("add 'game' to allow_tools"), "{error}");
    prime(folder.run("allowed.yml", &app()));
    let error = folder.error("misspelled.yml", &app());
    assert!(
        error.contains("names unknown tool provider 'gme'"),
        "{error}"
    );
    assert!(error.contains(", fs, game, gh, "), "{error}");
}
