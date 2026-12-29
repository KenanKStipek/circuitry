//! The models that a try can take: those on this computer first, then the ones that the person's
//! settings and the run itself name.

use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::path::Path;
use std::time::Duration;

use electricity_config::resolve_config_for_run;
use electricity_value::Value;
use serde::Serialize;
use serde_json::Value as Json;
use specta::Type;

use crate::library_consent::run_place;
use crate::run_reader::Computer;

/// A program on this computer that doesn't answer in this time isn't there.
const TIME_LIMIT: Duration = Duration::from_secs(2);
/// A list of models is never as long.
const LONGEST: u64 = 4_000_000;

const OLLAMA: &str = "ollama";

#[derive(Debug, Clone, PartialEq, Serialize, Type)]
pub struct ModelChoice {
    pub provider: String,
    pub model: String,
    /// `ollama / qwen4, on this Mac`
    pub line: String,
    /// It runs on this computer, and costs nothing.
    pub is_here: bool,
}

/// Where each adapter's models are, by the settings that a run in one folder has.
pub struct Adapters {
    settings: Option<Value>,
    default: Option<(String, String)>,
}

impl Adapters {
    pub fn of(started_in: &Path, computer: &Computer) -> Result<Self, String> {
        let place = run_place(computer, started_in);
        let (home, variables) = (place.home.clone(), place.variables.clone());
        let _place = place.enter();
        let config = resolve_config_for_run(None, started_in, home.as_deref(), &variables);
        let config = config.map_err(|error| error.0)?.config;
        let runtime = config.runtime.as_ref().and_then(Value::as_dict);
        let settings = runtime.and_then(|runtime| runtime.get(&Value::from("adapters")));
        Ok(Adapters {
            settings: settings.cloned(),
            default: config.default_adapter.zip(config.default_model),
        })
    }

    /// What the settings of *provider* have as *name*.
    fn setting(&self, provider: &str, name: &str) -> Option<&str> {
        let all = self.settings.as_ref()?.as_dict()?;
        let of_it = all.get(&Value::from(provider))?.as_dict()?;
        of_it.get(&Value::from(name))?.as_str()
    }

    /// The host and the port of *provider*, if that is on this computer.
    fn here(&self, provider: &str) -> Option<(String, u16)> {
        let usual = (provider == OLLAMA).then_some("http://localhost:11434");
        let address = self.setting(provider, "base_url").or(usual)?;
        let address = address.strip_prefix("http://")?;
        let host = address.split(['/', '?', '#']).next()?;
        let (host, port) = match host.rsplit_once(':') {
            Some((host, port)) if !port.contains(']') => (host, port.parse().ok()?),
            _ => (host, 80),
        };
        let host = host.trim_start_matches('[').trim_end_matches(']');
        let is_here = matches!(host, "localhost" | "127.0.0.1" | "::1");
        is_here.then(|| (host.to_string(), port))
    }

    pub fn is_here(&self, provider: &str) -> bool {
        self.here(provider).is_some()
    }

    fn choice(&self, provider: &str, model: &str) -> ModelChoice {
        let is_here = self.is_here(provider);
        ModelChoice {
            line: line_of(Some(provider), Some(model), is_here).unwrap_or_default(),
            provider: provider.to_string(),
            model: model.to_string(),
            is_here,
        }
    }

    /// Asks what is on this computer, which takes a moment, and adds what the settings and the
    /// *state* of a run name.
    pub fn choices(&self, state: &Json) -> Vec<ModelChoice> {
        let mut choices: Vec<ModelChoice> = Vec::new();
        let mut add = |choice: ModelChoice| {
            if !choices.contains(&choice) {
                choices.push(choice);
            }
        };
        let asked = self.here(OLLAMA).and_then(|(host, port)| ask(&host, port));
        let mut names: Vec<String> = asked.as_ref().map(models_in).unwrap_or_default();
        names.sort();
        names.iter().for_each(|it| add(self.choice(OLLAMA, it)));
        let mut others = Vec::new();
        if let Some((provider, model)) = &self.default {
            others.push((provider.clone(), model.clone()));
        }
        let all = self.settings.as_ref().and_then(Value::as_dict);
        for (provider, _) in all.into_iter().flat_map(|all| all.iter()) {
            let Some(provider) = provider.as_str() else {
                continue;
            };
            for name in ["model", "default_model"] {
                let model = self.setting(provider, name);
                others.extend(model.map(|it| (provider.to_string(), it.to_string())));
            }
        }
        used_in(state, &mut others);
        // Where Ollama has answered, a model that it didn't name isn't there any more.
        let is_gone = |provider: &str| provider == OLLAMA && asked.is_some();
        let others = others.iter().filter(|(provider, _)| !is_gone(provider));
        let others = others.map(|(provider, model)| self.choice(provider, model));
        let (here, elsewhere): (Vec<_>, Vec<_>) = others.partition(|it| it.is_here);
        here.into_iter().chain(elsewhere).for_each(add);
        choices
    }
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
fn used_in(node: &Json, found: &mut Vec<(String, String)>) {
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
        let choices = adapters.choices(&state);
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
        let names = adapters.choices(&state);
        let names: Vec<_> = names.iter().map(|it| it.model.as_str()).collect();
        assert_eq!(names, ["qwen4", "sonnet"]);
    }
}
