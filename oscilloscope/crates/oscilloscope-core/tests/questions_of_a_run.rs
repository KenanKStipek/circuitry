//! A run that waits for a person: what osi says of it at a moment, from its events and from its
//! state. The clock is the test's own.

use oscilloscope_core::model::{ProcessState, RunModel, RunStatus, StatusKind};
use oscilloscope_core::observe::parse_event;
use oscilloscope_core::plan::PlanTree;
use oscilloscope_core::render::{self, RenderState};
use serde_json::{Value, json};

const RELEASE: &str = "../../../studio/crates/studio-core/tests/runs/release";

fn recorded(name: &str) -> String {
    std::fs::read_to_string(format!("{RELEASE}/{name}")).unwrap()
}

fn shown(model: &mut RunModel, state: Option<&Value>, now: &str) -> RenderState {
    let process = match model.run_ended_by_events() {
        true => ProcessState::exited(false),
        false => ProcessState::Running,
    };
    let plan = PlanTree::empty();
    render::build(
        "release.yml",
        "",
        &plan,
        model,
        state,
        process,
        0.0,
        now,
        &[],
    )
}

/// The recorded run with nothing but its events up to *now*.
fn at(now: &str) -> RenderState {
    let mut model = RunModel::new();
    for line in recorded("events.jsonl").lines() {
        let event: Value = serde_json::from_str(line).unwrap();
        if event["ts"].as_str().unwrap() <= now {
            if let Some(event) = parse_event(&event) {
                model.observe_event(&event);
            }
        }
    }
    shown(&mut model, None, now)
}

fn status(shown: &RenderState, path: &str) -> StatusKind {
    let row = shown.rows.iter().find(|row| row.path == path);
    row.unwrap_or_else(|| panic!("{path} isn't there"))
        .status
        .kind
}

fn seconds(shown: &RenderState, path: &str) -> f64 {
    let row = shown.rows.iter().find(|row| row.path == path).unwrap();
    row.duration_s.unwrap()
}

#[test]
fn a_run_in_which_only_a_question_is_open_waits() {
    let early = at("2026-12-29T10:12:05.351Z");
    let late = at("2026-12-29T10:12:06.351Z");
    let approve = "prime.notes.iter_0.approve";
    for shown in [&early, &late] {
        assert_eq!(shown.header.status, RunStatus::Waits);
        for path in ["prime", "prime.notes", approve] {
            assert_eq!(status(shown, path), StatusKind::Asks, "{path}");
        }
        // The clock of the run stands: only the time before the question was work.
        assert!(shown.header.elapsed_s < 0.01, "{}", shown.header.elapsed_s);
        assert!(seconds(shown, "prime.notes") < 0.01);
        let asked = &shown.header.waits.open;
        assert_eq!(asked.len(), 1);
        assert_eq!(asked[0].path, approve);
    }
    assert_eq!(early.header.waits.paused_now_s, Some(1.0));
    assert_eq!(late.header.waits.paused_now_s, Some(2.0));
    assert_eq!(seconds(&late, approve), 2.0);
}

#[test]
fn a_question_beside_a_step_that_works_does_not_stop_the_run() {
    let events = recorded("events.jsonl");
    let events: Vec<Value> = events
        .lines()
        .map(|it| serde_json::from_str(it).unwrap())
        .collect();
    let ts = |kind: &str, path: &str| {
        let found = events
            .iter()
            .find(|it| it["ev"] == kind && it["path"] == path);
        found.unwrap()["ts"].as_str().unwrap().to_string()
    };
    let asked = at(&ts("ask", "prime.publish.announce"));
    assert_eq!(status(&asked, "prime.publish.upload"), StatusKind::Running);
    assert_eq!(asked.header.status, RunStatus::Running);
    assert_eq!(status(&asked, "prime.publish"), StatusKind::Running);
    assert_eq!(status(&asked, "prime.publish.announce"), StatusKind::Asks);
    assert_eq!(asked.header.waits.open.len(), 1);
    assert_eq!(asked.header.waits.paused_now_s, None);

    let alone = at(&ts("end", "prime.publish.upload"));
    assert_eq!(alone.header.status, RunStatus::Waits);
    assert_eq!(status(&alone, "prime.publish"), StatusKind::Asks);
}

#[test]
fn what_osi_works_out_of_an_ended_run_is_what_the_engine_says() {
    let state: Value = serde_json::from_str(&recorded("state.json")).unwrap();
    let engines = state.pointer("/runtime/last_run/totals/paused_s");
    let engines = engines.unwrap().as_f64().unwrap();
    let ended = at("2026-12-29T23:00:00.000Z");
    assert_eq!(ended.header.status, RunStatus::Aborted);
    let waits = &ended.header.waits;
    assert!(
        (waits.paused_s - engines).abs() < 0.05,
        "{waits:?} {engines}"
    );
    assert!(waits.open.is_empty() && waits.paused_now_s.is_none());
    let approve = seconds(&ended, "prime.notes.iter_0.approve");
    assert!(approve < 0.05, "{approve}");
}

#[test]
fn a_state_alone_says_that_a_step_asks() {
    let asked = "2026-12-29T10:00:01.000000+00:00";
    let mut state = json!({
        "runtime": {"last_run": {"run_id": "r", "started_at": "2026-12-29T10:00:00.000000+00:00"}},
        "prime": {
            "value": null,
            "meta": {"created_at": "2026-12-29T10:00:00.000000+00:00", "completed_at": null},
            "go": {"value": null, "meta": {
                "created_at": asked, "completed_at": null, "provider": "ask",
                "params_rendered": {"question": "Publish\nthis?"},
                "question": {"id": "r/1", "asked_at": asked}
            }}
        }
    });
    let mut model = RunModel::new();
    let now = "2026-12-29T10:10:01.000000+00:00";
    let waits = shown(&mut model, Some(&state), now);
    assert_eq!(waits.header.status, RunStatus::Waits);
    assert_eq!(waits.header.elapsed_s, 1.0);
    assert_eq!(waits.header.waits.paused_now_s, Some(600.0));
    let form = waits.header.waits.open[0].form.as_ref();
    assert_eq!(form.unwrap().says(), "Publish this?");

    let row = waits.rows.iter().find(|row| row.path == "prime.go");
    assert_eq!(row.unwrap().dim.as_deref(), Some("ask"));

    // Answered: the ten minutes were nobody's work.
    let question = &mut state["prime"]["go"]["meta"]["question"];
    question["answered_at"] = json!(now);
    question["from"] = json!("cof answer");
    question["waited_ms"] = json!(600_000);
    state["prime"]["go"]["meta"]["completed_at"] = json!(now);
    let later = "2026-12-29T10:10:03.000000+00:00";
    let goes_on = shown(&mut model, Some(&state), later);
    assert_eq!(goes_on.header.status, RunStatus::Running);
    assert_eq!(goes_on.header.elapsed_s, 3.0);
    assert_eq!(seconds(&goes_on, "prime.go"), 0.0);
    assert_eq!(seconds(&goes_on, "prime"), 3.0);
}

#[test]
fn a_question_of_an_earlier_run_is_not_this_ones() {
    let state = json!({
        "runtime": {"last_run": {"run_id": "r2", "started_at": "2026-12-29T12:00:00.000000+00:00"}},
        "prime": {
            "value": null,
            "meta": {"created_at": "2026-12-29T12:00:00.000000+00:00", "completed_at": null},
            "go": {"value": "x", "meta": {
                "created_at": "2026-12-29T10:00:00.000000+00:00",
                "completed_at": "2026-12-29T11:00:00.000000+00:00",
                "question": {"id": "r1/1", "asked_at": "2026-12-29T10:00:00.000000+00:00",
                             "answered_at": "2026-12-29T11:00:00.000000+00:00"}
            }}
        }
    });
    let mut model = RunModel::new();
    let shown = shown(&mut model, Some(&state), "2026-12-29T12:00:05.000000+00:00");
    assert_eq!(shown.header.status, RunStatus::Running);
    assert_eq!(shown.header.waits.paused_s, 0.0);
}
