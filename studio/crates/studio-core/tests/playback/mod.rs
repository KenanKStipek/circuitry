//! Plays a recorded run: writes its files as they were at any moment of it, from the result and the
//! events. What the engine kept only while a step ran is made up: a reply grows evenly.

// Each test file that plays uses a part of it.
#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::sync::Arc;

use chrono::{DateTime, FixedOffset, Offset, SubsecRound, Utc};
use oscilloscope_core::names;
use serde_json::{Map, Value, json};
use studio_core::document;
use studio_core::places::Places;
use studio_core::run_list::RunLine;
use studio_core::run_reader::{Computer, RunFiles, RunReader};
use studio_core::run_view::{Known, Moment, RunStatus};
use studio_core::shell::Environment;

type Instant = DateTime<FixedOffset>;

pub struct Recording {
    pub folder: PathBuf,
    pub state: Value,
    events: Vec<(Instant, Value)>,
    start: Instant,
}

pub fn recordings() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/runs")
}

/// The ones that started from a step of `issue`, as new runs or as tries.
pub fn from_a_step() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/from-a-step")
}

/// The ones that the page's own list of runs doesn't have.
pub fn more_runs() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/more-runs")
}

/// As the events have it: in whole milliseconds.
fn instant(value: &Value) -> Option<Instant> {
    let at = DateTime::parse_from_rfc3339(value.as_str()?).ok()?;
    Some(at.trunc_subsecs(3))
}

fn meta_at(node: &Value, name: &str) -> Option<Instant> {
    instant(node.get("meta")?.get(name)?)
}

/// Every recording there is.
pub fn all() -> Vec<String> {
    let folders = std::fs::read_dir(recordings()).unwrap().flatten();
    let mut names: Vec<String> = folders
        .map(|folder| folder.file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

impl Recording {
    pub fn open(name: &str) -> Self {
        let folders = [recordings(), more_runs(), from_a_step()].map(|folder| folder.join(name));
        let folder = folders.into_iter().find(|folder| folder.is_dir()).unwrap();
        let state = std::fs::read(folder.join("state.json")).unwrap();
        let events = std::fs::read_to_string(folder.join("events.jsonl")).unwrap();
        let events = events.lines().map(|line| {
            let event: Value = serde_json::from_str(line).unwrap();
            (instant(&event["ts"]).unwrap(), event)
        });
        let events: Vec<_> = events.collect();
        Recording {
            state: serde_json::from_slice(&state).unwrap(),
            start: events[0].0,
            events,
            folder,
        }
    }

    pub fn document(&self) -> PathBuf {
        let files = std::fs::read_dir(&self.folder).unwrap().flatten();
        let mut files = files.map(|file| file.path());
        files
            .find(|file| file.extension().is_some_and(|it| it == "yml"))
            .unwrap()
    }

    /// The moments when something happened, in milliseconds after the start.
    pub fn moments(&self) -> Vec<i64> {
        let moments = self.events.iter();
        let mut moments: Vec<i64> = moments
            .map(|(at, _)| (*at - self.start).num_milliseconds())
            .collect();
        moments.dedup();
        moments
    }

    /// When the event that *is_it* came, in milliseconds after the start.
    pub fn when(&self, is_it: impl Fn(&Value) -> bool) -> i64 {
        let (at, _) = self.events.iter().find(|(_, event)| is_it(event)).unwrap();
        (*at - self.start).num_milliseconds()
    }

    pub fn clock(&self, after: i64) -> String {
        (self.start + chrono::Duration::milliseconds(after)).to_rfc3339()
    }

    /// Writes the files into *folder* as they were *after* so many milliseconds.
    pub fn write(&self, after: i64, folder: &Path) {
        let now = self.start + chrono::Duration::milliseconds(after);
        let past = self.events.iter().filter(|(at, _)| *at <= now);
        let lines = past.map(|(_, event)| format!("{event}\n"));
        let lines: String = lines.collect();
        let has_ended = lines.contains(r#""ev":"run_end""#);
        std::fs::write(folder.join("events.jsonl"), lines).unwrap();
        let state = match has_ended {
            true => self.state.clone(),
            false => self.state_at(now),
        };
        let new = folder.join("state.new");
        std::fs::write(&new, state.to_string()).unwrap();
        std::fs::rename(new, folder.join("state.live.json")).unwrap();
        if has_ended {
            std::fs::write(folder.join("state.json"), self.state.to_string()).unwrap();
        }
    }

    pub fn state_at(&self, now: Instant) -> Value {
        let mut state = self.state.clone();
        state["runtime"]["last_run"]["completed_at"] = Value::Null;
        if let Some(totals) = state["runtime"]["last_run"]["totals"].as_object_mut() {
            totals.remove("paused_s");
        }
        state["runtime"]["last_run"]
            .as_object_mut()
            .unwrap()
            .remove("totals");
        let prime = self.node_at(&self.state["prime"], "prime", now);
        state["prime"] = prime.unwrap_or(json!({}));
        state
    }

    fn node_at(&self, node: &Value, path: &str, now: Instant) -> Option<Value> {
        let whole = node.as_object()?;
        let mut node = node.clone();
        self.take_time_before(&mut node, path, now);
        let node = node.as_object().unwrap_or(whole);
        let node_value = Value::Object(node.clone());
        let created = meta_at(&node_value, "created_at");
        if created.is_some_and(|created| created > now) {
            return None;
        }
        let ended = meta_at(&node_value, "completed_at").is_some_and(|ended| ended <= now);
        let mut then = Map::new();
        for (key, value) in node {
            match key.as_str() {
                "value" if !ended => {
                    then.insert(key.clone(), Value::Null);
                }
                "value" | "meta" => {
                    then.insert(key.clone(), value.clone());
                }
                "last" if !ended => {}
                _ => {
                    if let Some(inside) = self.node_at(value, &format!("{path}.{key}"), now) {
                        then.insert(key.clone(), inside);
                    }
                }
            }
        }
        // A pass, or a reflector's container, is there once something in it is.
        if created.is_none() && !then.keys().any(|key| key != "meta" && key != "value") {
            return None;
        }
        if !ended && let Some(meta) = then.get_mut("meta") {
            self.meta_at_work(meta, &node_value, path, now);
        }
        if !ended && let Some(plans) = then.get_mut("meta").and_then(|it| it.get_mut("iterations"))
        {
            let plans = plans.as_array_mut().unwrap();
            if plans.iter().any(|plan| plan.get("repairs").is_some()) {
                self.repairs_so_far(plans, path, now);
                return Some(Value::Object(then));
            }
            // The engine tells of a plan when its steps have run.
            let runs = format!("{path}.generated.iter_");
            let ends = self.events.iter().filter(|(at, event)| {
                let of_a_plan = event["path"].as_str().and_then(|it| it.strip_prefix(&runs));
                *at <= now && event["ev"] == "end" && of_a_plan.is_some_and(|it| !it.contains('.'))
            });
            plans.truncate(ends.count());
        }
        Some(Value::Object(then))
    }

    /// A refused plan is told of when the planner is asked again, and the next one when it is there.
    fn repairs_so_far(&self, plans: &mut Vec<Value>, reflector: &str, now: Instant) {
        let inner = format!("{reflector}.inner");
        let count = |kind: &str| {
            let events = self.events.iter().filter(|(at, event)| {
                *at <= now && event["path"] == inner.as_str() && event["ev"] == kind
            });
            events.count()
        };
        let (mut asked, mut answered) = (count("start"), count("end"));
        plans.retain_mut(|plan| {
            let repairs = plan["repairs"].as_array().map_or(0, Vec::len);
            let (began, is_there) = (asked, answered > repairs);
            asked = asked.saturating_sub(repairs + 1);
            answered = answered.saturating_sub(repairs + 1);
            if is_there {
                return true;
            }
            if began < 2 {
                return false;
            }
            plan["repairs"].as_array_mut().unwrap().truncate(began - 1);
            plan["parsed"] = Value::Null;
            plan["plan_text"] = json!("");
            true
        });
    }

    /// The state keeps the last time of a step that ran more than once at one place.
    fn take_time_before(&self, node: &mut Value, path: &str, now: Instant) {
        let Some((reflector, _)) = path.split_once(".inner") else {
            return;
        };
        let at_path = self
            .events
            .iter()
            .filter(|(_, event)| event["path"] == path);
        let times: Vec<_> = at_path.collect();
        let of_kind = |kind: &str| {
            let times = times.iter().filter(|(_, event)| event["ev"] == kind);
            times.map(|(at, _)| *at).collect::<Vec<_>>()
        };
        let (started, ended) = (of_kind("start"), of_kind("end"));
        let Some(nth) = started.iter().rposition(|at| *at <= now) else {
            return;
        };
        if nth + 1 == started.len() {
            return;
        }
        node["meta"]["created_at"] = json!(started[nth].to_rfc3339());
        node["meta"]["completed_at"] = json!(ended[nth].to_rfc3339());
        let plans = format!("/{}/meta/iterations", reflector.replace('.', "/"));
        let plans = self.state.pointer(&plans).and_then(Value::as_array);
        let mut plans = plans.into_iter().flatten().flat_map(|plan| {
            let refused = plan["repairs"].as_array();
            refused.into_iter().flatten().chain([plan])
        });
        if let Some(plan) = plans.nth(nth) {
            node["value"] = plan["plan_text"].clone();
        }
    }

    /// A question to a person as it was then.
    fn question_at(&self, meta: &mut Map<String, Value>, now: Instant) {
        let Some(question) = meta.get_mut("question").and_then(Value::as_object_mut) else {
            return;
        };
        let is_over = |name: &str| instant(&question[name]).is_some_and(|at| at <= now);
        let (is_asked, is_answered) = (is_over("asked_at"), is_over("answered_at"));
        if !is_answered {
            question.retain(|name, _| matches!(name.as_str(), "id" | "asked_at"));
        }
        if !is_asked {
            meta.remove("question");
        }
    }

    fn meta_at_work(&self, meta: &mut Value, node: &Value, path: &str, now: Instant) {
        let meta = meta.as_object_mut().unwrap();
        let mut asked = self
            .events
            .iter()
            .filter(|(_, event)| event["path"] == path && event["ev"] == "decision")
            .peekable();
        // The run that it goes on in had decided it.
        let decided = asked.peek().is_none() || asked.any(|(at, _)| *at <= now);
        meta.insert("completed_at".into(), Value::Null);
        self.question_at(meta, now);
        let known_later = [
            "error",
            "value",
            "cost_usd",
            "finish_reason",
            "completed_passes",
            "exit_code",
        ];
        meta.retain(|key, _| {
            let of_the_end = known_later.contains(&key.as_str()) || key.starts_with("tokens_");
            let of_a_decision = ["answer", "branch", "condition_result", "probability"];
            !of_the_end && (decided || !of_a_decision.contains(&key.as_str()))
        });
        if let Some(progress) = meta.get_mut("progress") {
            let passes = node.as_object().unwrap().iter();
            let passes = passes.filter(|(key, _)| key.starts_with("iter_"));
            let done = passes.filter(|(_, pass)| {
                let steps = pass.as_object().unwrap().values();
                let mut ends = steps.map(|step| meta_at(step, "completed_at"));
                ends.all(|end| end.is_some_and(|end| end <= now))
            });
            progress["done"] = json!(done.count());
        }
        self.reply_so_far(meta, node, path, now);
    }

    fn reply_so_far(&self, meta: &mut Map<String, Value>, node: &Value, path: &str, now: Instant) {
        let Some(adapter) = meta
            .get("adapter")
            .filter(|_| meta.contains_key("prompt_sent"))
        else {
            return;
        };
        let started = meta_at(node, "created_at").unwrap();
        let first = self.events.iter().find(|(at, event)| {
            *at >= started && event["path"] == path && event["ev"] == "progress"
        });
        let mut live = json!({
            "v": 1, "attempt": 0, "adapter": adapter, "streaming": true,
            "started_at": started.to_rfc3339(), "updated_at": now.to_rfc3339(),
            "tokens_sent_estimate": node["meta"]["prompt_chars"].as_u64().unwrap_or(0) / 4,
            "phase": "thinking",
        });
        if let Some((first, _)) = first.filter(|(first, _)| *first <= now) {
            let ended = meta_at(node, "completed_at").unwrap_or(now);
            let whole = (ended - *first).num_milliseconds().max(1) as f64;
            let part = (now - *first).num_milliseconds() as f64 / whole;
            let reply: Vec<char> = node["value"].as_str().unwrap_or("").chars().collect();
            let there = (reply.len() as f64 * part) as usize;
            let tail = &reply[there.saturating_sub(400)..there];
            live["phase"] = json!("writing");
            live["first_token_at"] = json!(first.to_rfc3339());
            live["text_tail"] = json!(tail.iter().collect::<String>());
            live["chars_received"] = json!(there);
            live["tokens_received_estimate"] = json!(there / 4);
        }
        meta.insert("live".into(), live);
    }
}

/// A recording that is being played.
pub struct Player {
    pub recording: Recording,
    pub folder: tempfile::TempDir,
    pub reader: RunReader,
    pub known: Known,
}

impl Player {
    pub fn new(name: &str) -> Self {
        let recording = Recording::open(name);
        let folder = tempfile::tempdir().unwrap();
        let home = folder.path().join("home");
        let computer = Computer {
            places: Places::new(&home, |_| None),
            environment: Environment::default(),
        };
        let files = RunFiles {
            document: Some(recording.document()),
            ..RunFiles::in_folder(folder.path())
        };
        let about = |place: &str| recording.state.pointer(place).and_then(Value::as_str);
        let label = about("/runtime/last_run/label");
        let shown = names::display_name(label, about("/runtime/last_run/run_id"));
        Player {
            recording,
            reader: RunReader::new(files, Arc::new(computer)),
            folder,
            known: Known {
                id: name.to_string(),
                name: shown.unwrap(),
                status: RunStatus::Running,
                error: None,
                started: None,
                ended: None,
                went_on_in: None,
            },
        }
    }

    pub fn at(&mut self, after: i64) -> Moment<'_> {
        self.recording.write(after, self.folder.path());
        self.reader.read(true);
        if self.reader.has_ended() {
            let ok = self.reader.model.run_end_ok();
            self.known.status = match (ok, self.reader.model.run_end_signal()) {
                (Some(true), _) => RunStatus::Ended,
                (_, Some(_)) => RunStatus::Stopped,
                _ => RunStatus::Failed,
            };
        }
        let now = self.recording.clock(after);
        Moment::new(&mut self.reader, &self.known, &*UTC, &now)
    }

    pub fn end(&mut self) -> Moment<'_> {
        let end = *self.recording.moments().last().unwrap();
        self.at(end)
    }
}

pub static UTC: std::sync::LazyLock<FixedOffset> = std::sync::LazyLock::new(|| Utc.fix());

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

pub fn recorded(name: &str) -> Value {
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
pub fn line(name: &str, at: Option<i64>) -> RunLine {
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

/// Compares with the file that the page has, or writes it.
pub fn is_committed(name: &str, now: &Value) {
    // The words for this computer depend on what it is.
    let now = now
        .to_string()
        .replace(", on this computer", ", on this Mac")
        .replace("\"On This Computer\"", "\"On This Mac\"")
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
