//! The models to choose from: those on this computer first, then the ones that the person's
//! settings and the run itself name, and those of the coding agents that are logged in here.

use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::time::Duration;

use electricity_config::{CircuitryConfig, resolve_config_for_run};
use electricity_value::Value;
use serde::{Deserialize, Serialize};
use serde_json::Value as Json;
use specta::Type;

use crate::engine::{self, output_of};
use crate::library_consent::run_place;
use crate::run_model::RunModel;
use crate::run_reader::Computer;
use crate::shell::Environment;

/// A program on this computer that doesn't answer in this time isn't there.
const TIME_LIMIT: Duration = Duration::from_secs(2);
/// A list of models is never as long.
const LONGEST: u64 = 4_000_000;
/// A coding agent asks its own providers first, and starts slowly on a busy computer.
pub const AGENT_TIME_LIMIT: Duration = Duration::from_secs(30);

const OLLAMA: &str = "ollama";
const PI: &str = "pi";
const CLAUDE_CODE: &str = "claude_code";

/// The levels that a model of pi can have behind its name (`agent_cli.py::PI_THINKING_LEVELS`).
const THINKING: [&str; 7] = ["off", "minimal", "low", "medium", "high", "xhigh", "max"];

/// The variables that both engines take away from a coding agent, so that it uses its own login
/// (`agent_cli.py::DEFAULT_UNSET_ENV`). With them it would list models that no run gets.
const UNSET: [&str; 2] = ["ANTHROPIC_API_KEY", "ANTHROPIC_AUTH_TOKEN"];

/// An adapter as a person knows it.
struct Known {
    name: &'static str,
    word: &'static str,
    /// The variable with its key.
    key: Option<&'static str>,
    /// Where it is on this computer, if nothing else is said.
    here: Option<&'static str>,
}

const fn keyed(name: &'static str, word: &'static str, key: &'static str) -> Known {
    let (key, here) = (Some(key), None);
    Known {
        name,
        word,
        key,
        here,
    }
}

const fn here(name: &'static str, word: &'static str, address: &'static str) -> Known {
    let (key, here) = (None, Some(address));
    Known {
        name,
        word,
        key,
        here,
    }
}

const fn other(name: &'static str, word: &'static str) -> Known {
    let (key, here) = (None, None);
    Known {
        name,
        word,
        key,
        here,
    }
}

/// `tests/test_studio_adapter_names.py` compares it with cof's own adapters.
const KNOWN: &[Known] = &[
    here("ollama", "Ollama", "http://localhost:11434"),
    here("lmstudio", "LM Studio", "http://localhost:1234/v1"),
    here("llamacpp", "llama.cpp", "http://localhost:9931/v1"),
    here("vllm", "vLLM", "http://localhost:8000/v1"),
    here("tgi", "TGI", "http://localhost:3000/v1"),
    other("pi", "pi"),
    other("claude_code", "Claude Code"),
    other("host_claude", "Claude Code"),
    other("cyberdiner", "Cyberdiner"),
    other("litellm", "LiteLLM"),
    keyed("ai21", "AI21", "AI21_API_KEY"),
    keyed("anthropic", "Anthropic", "ANTHROPIC_API_KEY"),
    keyed("azure-openai", "Azure OpenAI", "AZURE_OPENAI_API_KEY"),
    keyed("cloudflare-workers-ai", "Cloudflare", "CF_API_TOKEN"),
    keyed("cohere", "Cohere", "COHERE_API_KEY"),
    keyed("databricks", "Databricks", "DATABRICKS_TOKEN"),
    keyed("deepseek", "DeepSeek", "DEEPSEEK_API_KEY"),
    keyed("fireworks", "Fireworks", "FIREWORKS_API_KEY"),
    keyed("gemini", "Google", "GOOGLE_API_KEY"),
    keyed("groq", "Groq", "GROQ_API_KEY"),
    keyed("huggingface-inference", "Hugging Face", "HF_TOKEN"),
    keyed("mistral", "Mistral", "MISTRAL_API_KEY"),
    keyed("nvidia-nim", "NVIDIA", "NIM_API_KEY"),
    keyed("openai", "OpenAI", "OPENAI_API_KEY"),
    keyed("openrouter", "OpenRouter", "OPENROUTER_API_KEY"),
    keyed("perplexity", "Perplexity", "PERPLEXITY_API_KEY"),
    keyed("qwen-dashscope", "Alibaba", "DASHSCOPE_API_KEY"),
    keyed("replicate", "Replicate", "REPLICATE_API_TOKEN"),
    keyed("together", "Together", "TOGETHER_API_KEY"),
    keyed("watsonx", "watsonx", "WATSONX_API_KEY"),
    keyed("xai", "xAI", "XAI_API_KEY"),
];

fn known(name: &str) -> Option<&'static Known> {
    KNOWN.iter().find(|known| known.name == name)
}

/// A model that somebody chose, with the adapter that it belongs to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct NamedModel {
    pub provider: String,
    pub model: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Type)]
pub struct ModelChoice {
    pub provider: String,
    pub model: String,
    /// `ollama / qwen4, on this Mac`
    pub line: String,
    /// The adapter in words, `Ollama`.
    pub through: String,
    /// It runs on this computer, and costs nothing.
    pub is_here: bool,
    /// It takes a level of thinking behind its name.
    pub thinks: bool,
}

/// Models that belong together, in the order in which they are shown.
#[derive(Debug, Clone, PartialEq, Serialize, Type)]
pub struct ModelGroup {
    /// `On This Mac`
    pub name: String,
    pub models: Vec<ModelChoice>,
    /// Why there are none, or not all: `Ollama isn’t running`.
    pub problem: Option<String>,
}

/// An adapter that a model can be typed for.
#[derive(Debug, Clone, PartialEq, Serialize, Type)]
pub struct AdapterName {
    pub provider: String,
    /// `Ollama`
    pub word: String,
}

/// What there is to choose from, without what the coding agents have: that takes longer.
#[derive(Debug, Clone, PartialEq, Serialize, Type)]
pub struct ModelList {
    pub groups: Vec<ModelGroup>,
    /// Those that a model can be typed for, whether or not its name is known here.
    pub adapters: Vec<AdapterName>,
    /// What counts if nothing is chosen. A try has nothing like it.
    pub otherwise: Option<RunModel>,
}

/// *model* of pi without the level of thinking behind its name, and that level.
pub fn without_thinking(model: &str) -> (&str, Option<&str>) {
    match model.rsplit_once(':') {
        Some((name, level)) if !name.is_empty() && THINKING.contains(&level) => (name, Some(level)),
        _ => (model, None),
    }
}

/// Where each adapter's models are, by the settings that a run in one folder has.
pub struct Adapters {
    settings: Option<Value>,
    default: Option<(String, String)>,
    /// Only these can be used, if the settings say so.
    enabled: Option<Vec<String>>,
}

impl Adapters {
    /// With the settings of *config*, and the *runtime* that a run has with it.
    pub fn new(config: &CircuitryConfig, runtime: Option<&Value>) -> Self {
        let runtime = runtime.and_then(Value::as_dict);
        let settings = runtime.and_then(|runtime| runtime.get(&Value::from("adapters")));
        let (adapter, model) = (&config.default_adapter, &config.default_model);
        let default = adapter.clone().zip(model.clone());
        Adapters {
            settings: settings.cloned(),
            // Of one that nobody chose nothing says that it is there.
            default: default.filter(|_| !config.default_model_is_built_in),
            enabled: config.enabled_adapters.clone(),
        }
    }

    pub fn of(started_in: &Path, computer: &Computer) -> Result<Self, String> {
        let place = run_place(computer, started_in);
        let (home, variables) = (place.home.clone(), place.variables.clone());
        let _place = place.enter();
        let config = resolve_config_for_run(None, started_in, home.as_deref(), &variables);
        let config = config.map_err(|error| error.0)?.config;
        Ok(Self::new(&config, config.runtime.as_ref()))
    }

    /// What the settings of *provider* have as *name*.
    pub fn setting(&self, provider: &str, name: &str) -> Option<&str> {
        let all = self.settings.as_ref()?.as_dict()?;
        let of_it = all.get(&Value::from(provider))?.as_dict()?;
        let value = of_it.get(&Value::from(name))?.as_str()?;
        Some(value).filter(|value| !value.is_empty())
    }

    /// The adapter that *provider* is another name of, or itself.
    pub fn target<'a>(&'a self, provider: &'a str) -> &'a str {
        self.setting(provider, "adapter").unwrap_or(provider)
    }

    /// `Ollama`
    pub fn word(&self, provider: &str) -> String {
        match known(provider) {
            Some(known) => known.word.to_string(),
            None => provider.to_string(),
        }
    }

    /// Where the settings say that *provider* is, or where it usually is on this computer.
    fn address(&self, provider: &str) -> Option<&str> {
        let usual = || known(self.target(provider))?.here;
        self.setting(provider, "base_url").or_else(usual)
    }

    /// The host and the port of *provider*, if that is on this computer.
    fn here(&self, provider: &str) -> Option<(String, u16)> {
        let address = self.address(provider)?;
        let (rest, usual) = match address.strip_prefix("http://") {
            Some(rest) => (rest, 80),
            None => (address.strip_prefix("https://")?, 443),
        };
        let host = rest.split(['/', '?', '#']).next()?;
        let (host, port) = match host.rsplit_once(':') {
            Some((host, port)) if !port.contains(']') => (host, port.parse().ok()?),
            _ => (host, usual),
        };
        let host = host.trim_start_matches('[').trim_end_matches(']');
        let is_here = matches!(host, "localhost" | "127.0.0.1" | "::1");
        is_here.then(|| (host.to_string(), port))
    }

    /// Whether *model* runs on this computer. Ollama also has some that it only passes on.
    pub fn is_here(&self, provider: &str, model: &str) -> bool {
        let is_passed_on = self.target(provider) == OLLAMA && is_in_the_cloud(model);
        self.here(provider).is_some() && !is_passed_on
    }

    /// `Its prompts go to Anthropic, through pi`, for one that isn't here.
    pub fn goes_to(&self, provider: &str, model: &str) -> String {
        let word = self.word(provider);
        let host = || {
            let address = self.setting(provider, "base_url")?;
            let host = address.split("://").last()?.split(['/', '?', '#']).next()?;
            // Before an `@` is a name or a password.
            host.rsplit('@').next().map(str::to_string)
        };
        let whose = match self.target(provider) {
            PI => match model.split_once('/') {
                Some((theirs, _)) => known(theirs).map_or(theirs, |it| it.word).to_string(),
                None => return "Its prompts go where pi’s own settings say".to_string(),
            },
            CLAUDE_CODE | "host_claude" => "Anthropic".to_string(),
            OLLAMA if is_in_the_cloud(model) => "Ollama’s own servers".to_string(),
            _ => match host() {
                Some(host) => host,
                None => return format!("Its prompts go to {word}"),
            },
        };
        format!("Its prompts go to {whose}, through {word}")
    }

    fn is_enabled(&self, provider: &str) -> bool {
        let enabled = self.enabled.as_ref();
        enabled.is_none_or(|enabled| enabled.iter().any(|name| name == provider))
    }

    fn choice(&self, provider: &str, model: &str) -> ModelChoice {
        let is_here = self.is_here(provider, model);
        ModelChoice {
            line: line_of(Some(provider), Some(model), is_here).unwrap_or_default(),
            through: self.word(provider),
            provider: provider.to_string(),
            model: model.to_string(),
            is_here,
            thinks: false,
        }
    }

    /// The names in the settings, without what only says how all of them are.
    fn names(&self) -> Vec<&str> {
        let all = self.settings.as_ref().and_then(Value::as_dict);
        let names = all.into_iter().flat_map(|all| all.iter());
        names.filter_map(|(name, _)| name.as_str()).collect()
    }

    /// Asks what is on this computer, which takes a moment, and adds what the settings and the
    /// *state* of a run name.
    pub fn choices(&self, state: Option<&Json>) -> Vec<ModelGroup> {
        let ollama = self.here(OLLAMA).filter(|_| self.is_enabled(OLLAMA));
        let asked = ollama.map(|(host, port)| ask(&host, port));
        let has_answered = matches!(asked, Some(Some(_)));
        let mut names = asked
            .iter()
            .flatten()
            .flat_map(models_in)
            .collect::<Vec<_>>();
        names.sort();
        let mut here: Vec<_> = names.iter().map(|it| self.choice(OLLAMA, it)).collect();
        let mut of_settings: Vec<(String, String)> = self.default.iter().cloned().collect();
        for provider in self.names() {
            for name in ["model", "default_model"] {
                let model = self.setting(provider, name);
                of_settings.extend(model.map(|it| (provider.to_string(), it.to_string())));
            }
        }
        let mut of_run = Vec::new();
        used_in(state.unwrap_or(&Json::Null), &mut of_run);
        // Where Ollama has answered, a model that it didn't name isn't there any more.
        let is_there = |(provider, _): &(String, String)| {
            self.is_enabled(provider) && !(provider == OLLAMA && has_answered)
        };
        let mut groups =
            [("From Your Settings", of_settings), ("In This Run", of_run)].map(|(name, models)| {
                let mut group = ModelGroup::new(name);
                for (provider, model) in models.iter().filter(|it| is_there(it)) {
                    let choice = self.choice(provider, model);
                    let all = if choice.is_here {
                        &mut here
                    } else {
                        &mut group.models
                    };
                    if !all.contains(&choice) {
                        all.push(choice);
                    }
                }
                group
            });
        let [settings, run] = &mut groups;
        run.models.retain(|it| !settings.models.contains(it));
        let on_this = match cfg!(target_os = "macos") {
            true => "On This Mac",
            false => "On This Computer",
        };
        let is_silent = matches!(asked, Some(None));
        let own = ModelGroup {
            models: here,
            problem: is_silent.then(|| "Ollama isn’t running".to_string()),
            ..ModelGroup::new(on_this)
        };
        let groups = std::iter::once(own).chain(groups);
        let is_empty = |it: &ModelGroup| it.models.is_empty() && it.problem.is_none();
        groups.filter(|group| !is_empty(group)).collect()
    }

    /// The adapters that a model can be typed for: those that are named in the settings, whose key
    /// is in the *environment*, or whose program is there.
    pub fn to_type_for(&self, computer: &Computer, started_in: &Path) -> Vec<AdapterName> {
        let variables = run_place(computer, started_in).variables;
        let has = |name: &str| variables.get(name).is_some_and(|value| !value.is_empty());
        let mut names = vec![OLLAMA];
        names.extend(self.names());
        names.extend(self.default.iter().map(|(provider, _)| &**provider));
        let keyed = KNOWN.iter().filter(|known| {
            let key = self.setting(known.name, "api_key_env").or(known.key);
            key.is_some_and(has) || self.agent(known.name, computer).is_some()
        });
        names.extend(keyed.map(|known| known.name));
        let mut found: Vec<AdapterName> = Vec::new();
        for name in names {
            let is_new = found.iter().all(|other| other.provider != name);
            // It only passes on what its own caller gives it.
            if is_new && name != "host_claude" && self.is_enabled(name) {
                found.push(AdapterName {
                    provider: name.to_string(),
                    word: self.word(name),
                });
            }
        }
        found
    }

    /// The program of a coding agent, if it is there.
    fn agent(&self, provider: &str, computer: &Computer) -> Option<PathBuf> {
        let usual = match provider {
            PI => "pi",
            CLAUDE_CODE => "claude",
            _ => return None,
        };
        let program = self.setting(provider, "binary").unwrap_or(usual);
        let home = &computer.places.home;
        engine::program(program, &computer.environment, home)
    }

    /// What the coding agents on this computer have. It takes some seconds, and never longer than
    /// *time_limit*.
    pub fn of_agents(&self, computer: &Computer, time_limit: Duration) -> Vec<ModelGroup> {
        let Environment(mut variables) = computer.environment.clone();
        UNSET.iter().for_each(|name| {
            variables.remove(std::ffi::OsStr::new(name));
        });
        let environment = Environment(variables);
        let ask = |provider: &str, arguments: &[&str]| {
            let program = self.agent(provider, computer)?;
            let home = &computer.places.home;
            Some(output_of(
                &program,
                arguments,
                &environment,
                Some(home),
                time_limit,
            ))
        };
        std::thread::scope(|scope| {
            let of_pi = scope.spawn(|| {
                let said = ask(PI, &["--list-models"]).filter(|_| self.is_enabled(PI))?;
                let mut group = ModelGroup::new("Through pi");
                let models = said.as_deref().map(models_of_pi);
                match &models {
                    Some(models) if !models.is_empty() => {}
                    Some(_) => group.problem = Some("pi names no model. Is it logged in?".into()),
                    None => group.problem = Some("pi didn’t say which models it has".into()),
                }
                let models = models.unwrap_or_default().into_iter();
                group.models = models
                    .map(|(model, thinks)| ModelChoice {
                        thinks,
                        ..self.choice(PI, &model)
                    })
                    .collect();
                Some(group)
            });
            let said = ask(CLAUDE_CODE, &["--help"]).filter(|_| self.is_enabled(CLAUDE_CODE));
            let of_claude = said.map(|said| {
                let mut group = ModelGroup::new("Through Claude Code");
                let models = said.as_deref().map(models_of_claude).unwrap_or_default();
                if models.is_empty() {
                    group.problem = Some("Claude Code didn’t say which models it has".into());
                }
                let models = models.iter().map(|model| self.choice(CLAUDE_CODE, model));
                group.models = models.collect();
                group
            });
            let of_pi = of_pi.join().unwrap_or_default();
            of_pi.into_iter().chain(of_claude).collect()
        })
    }
}

impl ModelGroup {
    fn new(name: &str) -> Self {
        ModelGroup {
            name: name.to_string(),
            models: Vec::new(),
            problem: None,
        }
    }
}

/// `kimi-k3:cloud`, `gpt-oss:120b-cloud`
fn is_in_the_cloud(model: &str) -> bool {
    model.ends_with(":cloud") || model.ends_with("-cloud")
}

/// The models in the table that `pi --list-models` prints, each with whether it can think.
fn models_of_pi(said: &str) -> Vec<(String, bool)> {
    let rows = said
        .lines()
        .map(|line| line.split_whitespace().collect::<Vec<_>>());
    let mut rows = rows.skip_while(|row| !row.starts_with(&["provider", "model"]));
    let Some(head) = rows.next() else {
        return Vec::new();
    };
    let thinking = head.iter().position(|name| *name == "thinking");
    let models = rows.filter(|row| row.len() == head.len());
    let models = models.map(|row| {
        let thinks = thinking.is_some_and(|at| row[at] == "yes");
        (format!("{}/{}", row[0], row[1]), thinks)
    });
    models.collect()
}

/// The names that `claude --help` has for the newest model of each kind: it says them in quotes, in
/// what it tells of `--model`, over several lines.
fn models_of_claude(said: &str) -> Vec<String> {
    let mut lines = said.lines().skip_while(|line| {
        let mut words = line.split_whitespace();
        words.next() != Some("--model")
    });
    let first = lines.next().unwrap_or_default();
    let more = lines.take_while(|line| !line.trim_start().starts_with('-'));
    let text = std::iter::once(first).chain(more).collect::<Vec<_>>();
    let text = text.join(" ");
    let quoted = text.split('\'').skip(1).step_by(2);
    // A whole name, `claude-opus-5-5`, is only an example.
    let is_kind = |name: &&str| {
        let mut signs = name.chars();
        !name.is_empty() && signs.all(|sign| sign.is_ascii_lowercase())
    };
    quoted.filter(is_kind).map(str::to_string).collect()
}

/// `ollama / qwen4, on this Mac`
pub fn line_of(provider: Option<&str>, model: Option<&str>, is_here: bool) -> Option<String> {
    let names: Vec<&str> = [provider, model].into_iter().flatten().collect();
    let here = match cfg!(target_os = "macos") {
        true => ", on this Mac",
        false => ", on this computer",
    };
    let here = if is_here { here } else { "" };
    (!names.is_empty()).then(|| names.join(" / ") + here)
}

/// The adapter and the model of every prompt that ran.
pub fn used_in(node: &Json, found: &mut Vec<(String, String)>) {
    let Some(node) = node.as_object() else { return };
    for (name, inside) in node {
        if name == "meta" {
            let text = |name: &str| inside[name].as_str().map(str::to_string);
            found.extend(text("adapter").zip(text("model")));
        } else {
            used_in(inside, found);
        }
    }
}

fn models_in(said: &Json) -> Vec<String> {
    let models = said["models"].as_array().into_iter().flatten();
    let names = models.filter_map(|model| model["name"].as_str());
    // The engine and the person leave the usual tag away.
    let names = names.map(|name| name.strip_suffix(":latest").unwrap_or(name));
    names.map(str::to_string).collect()
}

/// What Ollama says of its models.
fn ask(host: &str, port: u16) -> Option<Json> {
    let addresses = (host, port).to_socket_addrs().ok()?;
    let mut stream = addresses
        .into_iter()
        .find_map(|address| TcpStream::connect_timeout(&address, TIME_LIMIT).ok())?;
    stream.set_read_timeout(Some(TIME_LIMIT)).ok()?;
    stream.set_write_timeout(Some(TIME_LIMIT)).ok()?;
    // After an answer to 1.0 the connection ends, and it comes in one piece.
    let asked = format!("GET /api/tags HTTP/1.0\r\nHost: {host}:{port}\r\n\r\n");
    stream.write_all(asked.as_bytes()).ok()?;
    let mut answer = Vec::new();
    stream.take(LONGEST).read_to_end(&mut answer).ok()?;
    let answer = String::from_utf8(answer).ok()?;
    let (head, body) = answer.split_once("\r\n\r\n")?;
    let is_ok = head.split_whitespace().nth(1) == Some("200");
    is_ok.then(|| serde_json::from_str(body).ok())?
}

#[cfg(test)]
mod tests {
    use std::io::BufRead;
    use std::net::TcpListener;

    use serde_json::json;

    use super::*;

    fn adapters(settings: Json) -> Adapters {
        Adapters {
            settings: Some(electricity_json::loads(&settings.to_string()).unwrap()),
            default: Some(("claude_code".to_string(), "sonnet".to_string())),
            enabled: None,
        }
    }

    #[test]
    fn what_is_on_this_computer_comes_first() {
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = server.local_addr().unwrap().port();
        let answers = std::thread::spawn(move || {
            let (mut stream, _) = server.accept().unwrap();
            let mut asked = std::io::BufReader::new(stream.try_clone().unwrap()).lines();
            assert_eq!(asked.next().unwrap().unwrap(), "GET /api/tags HTTP/1.0");
            while !asked.next().unwrap().unwrap().is_empty() {}
            let said = json!({"models": [{"name": "qwen4:latest"}, {"name": "molmo3:8b"}]});
            write!(stream, "HTTP/1.0 200 OK\r\n\r\n{said}").unwrap();
        });
        let adapters = adapters(json!({
            "ollama": {"base_url": format!("http://127.0.0.1:{port}")},
            "studio_lm": {"base_url": "http://localhost:1234/v1", "model": "mine"},
            "far": {"base_url": "http://localhost.example.com", "model": "theirs"},
        }));
        let node =
            |adapter: &str, model: &str| json!({"meta": {"adapter": adapter, "model": model}});
        let state = json!({"prime": {
            "a": node("claude_code", "sonnet"), "b": node("claude_code", "opus"),
            "gone": node("ollama", "deleted"),
        }});
        let groups = adapters.choices(Some(&state));
        let names: Vec<_> = groups.iter().map(|it| &*it.name).collect();
        assert!(names[0].starts_with("On This "), "{names:?}");
        assert_eq!(names[1..], ["From Your Settings", "In This Run"]);
        assert!(groups.iter().all(|group| group.problem.is_none()));
        let choices: Vec<_> = groups.into_iter().flat_map(|it| it.models).collect();
        answers.join().unwrap();
        let names: Vec<_> = choices.iter().map(|it| (&*it.model, it.is_here)).collect();
        let expected = [
            ("molmo3:8b", true),
            ("qwen4", true),
            ("mine", true),
            ("sonnet", false),
            ("theirs", false),
            ("opus", false),
        ];
        assert_eq!(names, expected);
        assert!(choices[1].line.starts_with("ollama / qwen4, on this "));
        assert_eq!(choices[3].line, "claude_code / sonnet");
        assert_eq!(
            (&*choices[1].through, &*choices[3].through),
            ("Ollama", "Claude Code")
        );
    }

    #[test]
    fn a_model_that_ollama_only_passes_on_is_not_on_this_computer() {
        let adapters = adapters(json!({
            "pi": {}, "mine": {"adapter": "ollama"},
            "far": {"adapter": "openai", "base_url": "https://me:key@models.example.com/v1"},
        }));
        assert!(adapters.is_here("ollama", "qwen4:8b"));
        assert!(adapters.is_here("mine", "qwen4"));
        assert!(adapters.is_here("lmstudio", "any"));
        for cloud in ["kimi-k3:cloud", "gpt-oss:120b-cloud"] {
            assert!(!adapters.is_here("ollama", cloud));
        }
        let goes_to = |provider: &str, model: &str| adapters.goes_to(provider, model);
        for (provider, model, said) in [
            (
                "ollama",
                "kimi-k3:cloud",
                "to Ollama’s own servers, through Ollama",
            ),
            (
                "pi",
                "anthropic/claude-opus-5-5",
                "to Anthropic, through pi",
            ),
            ("pi", "some-bridge/x", "to some-bridge, through pi"),
            ("pi", "", "where pi’s own settings say"),
            ("claude_code", "opus", "to Anthropic, through Claude Code"),
            ("openai", "gpt-6", "to OpenAI"),
            ("far", "x", "to models.example.com, through far"),
        ] {
            assert_eq!(goes_to(provider, model), format!("Its prompts go {said}"));
        }
    }

    #[test]
    fn only_adapters_that_the_settings_allow_are_there() {
        let mut adapters = adapters(json!({"openai": {"model": "gpt-6"}}));
        adapters.enabled = Some(vec!["openai".to_string()]);
        let all = adapters.choices(Some(&json!({"meta": {"adapter": "pi", "model": "a/b"}})));
        let models = all.iter().flat_map(|group| &group.models);
        assert_eq!(models.map(|it| &*it.model).collect::<Vec<_>>(), ["gpt-6"]);
        // Ollama isn't named as missing where nobody may use it.
        assert!(all.iter().all(|group| group.problem.is_none()));
    }

    #[test]
    fn a_level_of_thinking_is_told_apart_from_the_name() {
        assert_eq!(without_thinking("a/b:low"), ("a/b", Some("low")));
        assert_eq!(without_thinking("a/b:cloud"), ("a/b:cloud", None));
        assert_eq!(without_thinking(":low"), (":low", None));
    }

    #[cfg(unix)]
    const PI_SAYS: &str = "\
provider    model             context  max-out  thinking  images
anthropic   claude-opus-5-5   1M       128K     yes       yes
openai      gpt-6-mini        400K     128K     no        yes
";
    const CLAUDE_SAYS: &str = "\
Options:
  --mcp-debug                 'not' this
  --model <model>             Model for the current session. Use an
                              alias for the latest model (e.g.
                              'fable', 'opus', or 'sonnet') or a
                              model's full name (e.g.
                              'claude-opus-5-5').
  -n, --name <name>           Set a 'display' name
";

    #[test]
    fn claude_names_a_model_of_each_kind_in_its_help() {
        // `model's` opens a quote too, so what comes after it isn't read.
        assert_eq!(models_of_claude(CLAUDE_SAYS), ["fable", "opus", "sonnet"]);
        assert_eq!(models_of_claude("nothing"), [""; 0]);
    }

    /// A program is a shell script here, which Windows can't start.
    #[cfg(unix)]
    #[test]
    fn the_coding_agents_say_what_they_have_or_the_list_says_why_not() {
        use std::os::unix::fs::PermissionsExt;
        let folder = tempfile::tempdir().unwrap();
        let bin = folder.path().join("bin");
        std::fs::create_dir(&bin).unwrap();
        let put = |name: &str, script: &str| {
            let path = bin.join(name);
            std::fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
            std::fs::set_permissions(&path, PermissionsExt::from_mode(0o755)).unwrap();
        };
        let path = std::env::join_paths([&*bin, "/bin".as_ref(), "/usr/bin".as_ref()]).unwrap();
        let variables = [("PATH", path), ("ANTHROPIC_API_KEY", "key".into())];
        let computer = Computer {
            places: crate::places::Places::new(folder.path(), |_| None),
            environment: Environment(variables.map(|(name, value)| (name.into(), value)).into()),
        };
        let adapters = adapters(json!({}));
        let ask = |limit| adapters.of_agents(&computer, Duration::from_millis(limit));
        assert_eq!(ask(20_000), []);

        // A key that no run gives pi would name models that no run has.
        let table = format!("[ -z \"$ANTHROPIC_API_KEY\" ] && cat <<'E'\n{PI_SAYS}E");
        put("pi", &table);
        put("claude", &format!("cat <<'E'\n{CLAUDE_SAYS}E"));
        let [pi, claude] = &ask(20_000)[..] else {
            panic!("not two");
        };
        let models = |group: &ModelGroup| {
            let models = group.models.iter();
            models
                .map(|it| (it.model.clone(), it.thinks))
                .collect::<Vec<_>>()
        };
        let expected = [
            ("anthropic/claude-opus-5-5", true),
            ("openai/gpt-6-mini", false),
        ];
        assert_eq!(
            models(pi),
            expected.map(|(name, thinks)| (name.to_string(), thinks))
        );
        assert_eq!((&*pi.name, &pi.problem), ("Through pi", &None));
        assert_eq!(claude.models.len(), 3);

        for (script, problem) in [
            (
                "echo 'No models available. Use /login'",
                "pi names no model",
            ),
            ("echo broken >&2; exit 3", "pi didn’t say"),
            ("sleep 300", "pi didn’t say"),
        ] {
            put("pi", script);
            let started = std::time::Instant::now();
            let limit = if script == "sleep 300" { 500 } else { 30_000 };
            let pi = &ask(limit)[0];
            assert!(started.elapsed() < Duration::from_secs(60));
            assert!(pi.models.is_empty());
            let said = pi.problem.as_deref().unwrap();
            assert!(said.starts_with(problem), "{script}: {said}");
        }
    }

    #[test]
    fn without_an_answer_there_is_what_the_run_used() {
        // Nobody listens there any more.
        let port = {
            let server = TcpListener::bind("127.0.0.1:0").unwrap();
            server.local_addr().unwrap().port()
        };
        let address = format!("http://127.0.0.1:{port}");
        let adapters = adapters(json!({"ollama": {"base_url": address}}));
        let state = json!({"prime": {"a": {"meta": {"adapter": "ollama", "model": "qwen4"}}}});
        let groups = adapters.choices(Some(&state));
        assert_eq!(groups[0].problem.as_deref(), Some("Ollama isn’t running"));
        let names = groups.iter().flat_map(|group| &group.models);
        let names: Vec<_> = names.map(|it| it.model.as_str()).collect();
        assert_eq!(names, ["qwen4", "sonnet"]);
    }
}
