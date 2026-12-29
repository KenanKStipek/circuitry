//! What the page's tests and `pnpm dev` run on: each recorded run as the page would hear of it.
//! `UPDATE_RECORDED=1 cargo test -p studio-core` writes it again.

mod playback;

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::Path;

use oscilloscope_core::format;
use playback::{Player, Recording, UTC};
use serde_json::{Value, json};
use studio_core::document;
use studio_core::places::Places;
use studio_core::run_list::{RunLine, RunList, RunListTotals};
use studio_core::run_reader::Computer;
use studio_core::run_view::time_text;
use studio_core::runs::{GoOnWith, Runs, TryModel, TryView, TryWith};
use studio_core::settings::SettingsFile;
use studio_core::shell::Environment;

/// When a page is told: at most ten times a second, and never faster than something happens.
fn told(moments: &[i64]) -> Vec<i64> {
    let mut told: Vec<i64> = Vec::new();
    for at in moments {
        // What comes in between is in the next one.
        let next = (at + 99) / 100 * 100;
        if told.last() != Some(&next) {
            told.push(next);
        }
    }
    told
}

fn recorded(name: &str) -> Value {
    let mut player = Player::new(name);
    let mut moments = told(&player.recording.moments()).into_iter();
    let first = player.at(moments.next().unwrap()).view();
    let mut shown = first.clone();
    let mut changes = Vec::new();
    for at in moments {
        let view = player.at(at).view();
        if let Some(change) = shown.change_to(&view) {
            changes.push(json!([at, change]));
        }
        shown = view;
    }
    let end = player.end();
    let now = "2026-12-28T00:00:00Z";
    let steps = shown.steps.iter();
    let steps = steps.filter_map(|step| Some((step.id.clone(), json!(end.detail(&step.id)?))));
    let steps = steps.collect::<serde_json::Map<_, _>>();
    let did = end.last_steps(now);
    let values = end.values(None, now);
    let ids = values.rows.iter().filter_map(|row| row.id.as_ref());
    let each = ids.filter_map(|id| Some((id.clone(), json!(end.value(id, now)?))));
    let each = each.collect::<serde_json::Map<_, _>>();
    let document = player.recording.document();
    let text = std::fs::read_to_string(&document).unwrap();
    let file = document.file_name().unwrap().to_string_lossy();
    let folder = document.parent().unwrap();
    let outline = document::check(folder, &file, &text, None).outline;
    json!({
        "outline": outline, "did": did,
        "first": first, "changes": changes, "last": shown,
        "steps": steps, "values": values, "value": each,
    })
}

/// The run in the list, at a moment of it or at its end.
fn line(name: &str, at: Option<i64>) -> RunLine {
    let mut player = Player::new(name);
    let moment = match at {
        Some(at) => player.at(at),
        None => player.end(),
    };
    let head = moment.head();
    RunLine {
        name: head.name,
        document: head.document,
        can_stop: head.status.is_going(),
        // Only the clock of when it ended.
        ended: head.ended.map(|at| at[11..19].to_string()),
        ..moment.line()
    }
}

fn totals() -> RunListTotals {
    let runs = playback::all().into_iter();
    let runs =
        runs.map(|name| Recording::open(&name).state["runtime"]["last_run"]["totals"].take());
    let runs: Vec<Value> = runs.collect();
    let sum = |name: &str| {
        runs.iter()
            .filter_map(|run| run[name].as_f64())
            .sum::<f64>()
    };
    RunListTotals {
        runs: runs.len() as u32,
        tokens: format::format_tokens((sum("tokens_sent") + sum("tokens_received")) as u64),
        cost: Some(format::format_cost(sum("cost_usd"), true)),
    }
}

#[test]
fn the_pages_recorded_runs_are_these() {
    let runs = playback::all().into_iter().map(|name| {
        let run = recorded(&name);
        (name, run)
    });
    let runs = runs.collect::<serde_json::Map<_, _>>();
    let lines = playback::all().into_iter().map(|name| line(&name, None));
    let mut lines: Vec<RunLine> = lines.collect();
    lines.sort_by(|a, b| b.started.cmp(&a.started));
    let list = RunList {
        totals: totals(),
        lines,
    };
    let running = line("issue", Some(36_000));
    // For the page's clocks, around every place where the rule for a time changes.
    let times = [
        0,
        49,
        50,
        1_250,
        5_449,
        5_450,
        9_950,
        59_949,
        59_950,
        60_000,
        60_500,
        82_005,
        119_499,
        119_500,
        754_000,
        3_599_499,
        3_599_500,
        3_629_999,
        3_630_000,
        86_369_999,
        86_370_000,
        88_200_000,
        200_000_000,
    ];
    let times = times.map(|time| (time, time_text(time)));
    let now = json!({"runs": runs, "list": list, "running": running, "times": times});
    is_committed("recorded-runs.json", &now);
}

/// Compares with the file that the page has, or writes it.
fn is_committed(name: &str, now: &Value) {
    // The words for this computer depend on what it is.
    let now = now
        .to_string()
        .replace(", on this computer", ", on this Mac")
        + "\n";
    let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/../../app/src/core/");
    let path = Path::new(folder).join(name);
    if std::env::var_os("UPDATE_RECORDED").is_some() {
        std::fs::write(&path, &now).unwrap();
    }
    let recorded = std::fs::read_to_string(path).unwrap_or_default();
    // Not the two texts themselves: they are long.
    assert!(recorded.replace("\r\n", "\n") == now, "{name} is old");
}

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
        // This test stands for the engine, which goes.
        going["pid"] = json!(std::process::id());
        std::fs::write(folder.join("run.json"), going.to_string()).unwrap();
        std::fs::remove_file(folder.join("state.json")).unwrap();
        let mut told: Vec<(i64, TryView)> = Vec::new();
        let end = *recording.moments().last().unwrap();
        for at in (0..end + 250).step_by(250) {
            recording.write(at, &folder);
            let view = runs.tries("issue");
            let view = view.into_iter().find(|it| it.id == name).unwrap();
            if told.last().is_none_or(|(_, last)| *last != view) {
                told.push((at, view));
            }
        }
        std::fs::write(folder.join("run.json"), note).unwrap();
        told
    }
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
    let models = runs.models("issue").unwrap();
    asked.join().unwrap();
    let other = |model: &str| TryWith {
        prompt: None,
        model: Some(TryModel {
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
