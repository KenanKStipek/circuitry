//! What the page's tests and `pnpm dev` run on for a try, and for a run that goes on in another one:
//! the recordings of `tests/from-a-step`, as the page would hear of them.
//! `UPDATE_RECORDED=1 cargo test -p studio-core` writes it again.

// Another program has to stand for the engine that goes. Elsewhere the page has the same file.
#![cfg(unix)]

mod playback;

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::Path;

use playback::{Recording, UTC, is_committed, line, recorded};
use serde_json::{Value, json};
use studio_core::models::NamedModel;
use studio_core::places::Places;
use studio_core::run_reader::Computer;
use studio_core::runs::{GoOnWith, Runs, TryStatus, TryView, TryWith};
use studio_core::settings::SettingsFile;
use studio_core::shell::Environment;

/// A home folder in which the Studio has started the recorded run `issue`, and what came of it.
struct Home {
    folder: tempfile::TempDir,
    places: Places,
}

const REVIEW: &str = "prime.triage.fix.iter_1.review";

impl Home {
    fn new() -> Self {
        let folder = tempfile::tempdir().unwrap();
        let home = folder.path().canonicalize().unwrap();
        let places = Places::new(&home, |_| None);
        std::fs::create_dir(home.join("project")).unwrap();
        let issue = Recording::open("issue");
        let document = home.join("project/issue.yml");
        std::fs::copy(issue.document(), document).unwrap();
        let home = Home { folder, places };
        home.has(&issue, "runs/issue", None);
        home
    }

    /// The folder *name* of a run or a try that the Studio started, as it is at its end.
    fn has(&self, recording: &Recording, name: &str, tried: Option<Value>) {
        let folder = self.places.studio_state.join(name);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::copy(recording.document(), folder.join("document.yml")).unwrap();
        let project = self.folder.path().canonicalize().unwrap().join("project");
        let end = *recording.moments().last().unwrap();
        let note = json!({
            "document": project.join("issue.yml"), "engine": "electricity", "pid": 2_000_000_000,
            "started_in": project, "started_at": recording.clock(0), "label": null,
            "ended_at": recording.clock(end), "tried": tried,
        });
        std::fs::write(folder.join("run.json"), note.to_string()).unwrap();
        recording.write(end, &folder);
    }

    fn runs(&self) -> Runs {
        let mut environment = Environment::default();
        let home = self.places.home.as_os_str();
        for (name, value) in [("HOME", home), ("OSI_PROCESS_SCAN", "0".as_ref())] {
            environment.0.insert(name.into(), value.into());
        }
        let settings = SettingsFile::in_home(&self.places.home);
        let computer = Computer {
            places: self.places.clone(),
            environment,
        };
        Runs::new(computer, settings, *UTC, |_| {})
    }

    /// The try *name* as the page would hear of it, with the milliseconds after its start.
    fn plays(&self, runs: &Runs, name: &str, model: &str) -> Vec<(i64, TryView)> {
        let recording = Recording::open(name);
        let start = std::fs::read(recording.folder.join("start.json")).unwrap();
        let start: Value = serde_json::from_slice(&start).unwrap();
        let written = runs.try_step_of("issue", REVIEW).unwrap().prompt.unwrap();
        let [old, new] = [0, 1].map(|nth| start["changes"][0][nth].as_str().unwrap());
        let tried = json!({
            "run": "issue", "state": self.places.studio_state.join("runs/issue/state.json"),
            "step": REVIEW, "prompt": written.text.replace(old, new),
            "provider": "ollama", "model": model, "is_here": true,
        });
        let folder = format!("runs/issue/tries/{name}");
        self.has(&recording, &folder, Some(tried));
        let folder = self.places.studio_state.join(folder);
        let note = std::fs::read_to_string(folder.join("run.json")).unwrap();
        let mut going: Value = serde_json::from_str(&note).unwrap();
        going["ended_at"] = Value::Null;
        let mut engine = engine();
        going["pid"] = json!(engine.id());
        std::fs::write(folder.join("run.json"), going.to_string()).unwrap();
        std::fs::remove_file(folder.join("state.json")).unwrap();
        let mut told: Vec<(i64, TryView)> = Vec::new();
        let end = *recording.moments().last().unwrap();
        for at in (0..end + 250).step_by(250) {
            recording.write(at, &folder);
            let view = runs.tries("issue");
            let view = view.into_iter().find(|it| it.id == name).unwrap();
            assert_ne!(view.status, TryStatus::Failed, "{name} after {at} ms");
            if told.last().is_none_or(|(_, last)| *last != view) {
                told.push((at, view));
            }
        }
        drop(engine.stdin.take());
        engine.wait().unwrap();
        std::fs::write(folder.join("run.json"), note).unwrap();
        told
    }
}

/// A process that is called as an engine is, and goes until its input ends.
fn engine() -> std::process::Child {
    use std::os::unix::process::CommandExt;
    let mut command = std::process::Command::new("cat");
    command.arg0("electricity").arg("-");
    command.stdin(std::process::Stdio::piped()).spawn().unwrap()
}

/// Says to one that asks for Ollama's models which there are.
fn ollama(home: &Path) -> std::thread::JoinHandle<()> {
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}", server.local_addr().unwrap());
    let config = json!({"runtime": {"adapters": {"ollama": {"base_url": address}}}});
    let folder = home.join(".config/circuitry");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("config.json"), config.to_string()).unwrap();
    std::thread::spawn(move || {
        let (mut stream, _) = server.accept().unwrap();
        let mut asked = BufReader::new(stream.try_clone().unwrap()).lines();
        while !asked.next().unwrap().unwrap().is_empty() {}
        let said = json!({"models": [{"name": "molmo3:8b"}, {"name": "qwen4:latest"}]});
        write!(stream, "HTTP/1.0 200 OK\r\n\r\n{said}").unwrap();
    })
}

/// The moments of `design/try.png` and `design/go-on.png`.
#[test]
fn the_pages_recorded_tries_are_these() {
    let home = Home::new();
    let asked = ollama(&home.places.home);
    let runs = home.runs();
    let models = runs.models_of_run("issue").unwrap();
    asked.join().unwrap();
    let other = |model: &str| TryWith {
        prompt: None,
        model: Some(NamedModel {
            provider: "ollama".to_string(),
            model: model.to_string(),
        }),
    };
    let before_try = runs.before_try("issue", REVIEW, &other("qwen4")).unwrap();
    let tries = [("molmo3:8b", "try-molmo3"), ("qwen4", "try-qwen4")];
    let tries = tries.map(|(model, name)| {
        let plays = home.plays(&runs, name, model);
        (model.to_string(), json!(plays))
    });
    let shown = |nth: usize| {
        let came = &tries[nth].1.as_array().unwrap().last().unwrap()[1]["came"];
        let question = &came["question"];
        let texts = [
            &came["time"],
            &came["tokens"],
            &came["cost"],
            &question["answer"],
            &question["leads"],
        ];
        texts.map(|text| text.as_str().unwrap().to_string())
    };
    assert_eq!(shown(0), ["3.7s", "308 t", "$0", "no", "go on"]);
    assert_eq!(shown(1), ["1m54s", "3.6 kt", "$0", "no", "go on"]);
    let quiet = Recording::open("quiet-otter");
    let start = std::fs::read(quiet.folder.join("start.json")).unwrap();
    let start: Value = serde_json::from_slice(&start).unwrap();
    let value = GoOnWith::Value(start["value"].as_str().unwrap().to_string());
    let before_go_on = runs.before_go_on("issue", REVIEW, &value).unwrap();
    home.has(&quiet, "runs/quiet-otter", None);
    runs.open("quiet-otter").unwrap();
    let now = json!({
        "step": runs.try_step_of("issue", REVIEW).unwrap(),
        "models": models,
        "before_try": before_try,
        "tries": tries.into_iter().collect::<serde_json::Map<_, _>>(),
        "before_go_on": before_go_on,
        "go_on": recorded("quiet-otter"),
        "line": line("quiet-otter", Some(17_100)),
        "earlier_line": runs.earlier_line("quiet-otter").unwrap().unwrap(),
    });
    is_committed("recorded-tries.json", &now);
}
