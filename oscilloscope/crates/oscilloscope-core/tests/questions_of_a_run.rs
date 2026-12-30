//! A run that waits for a person: what osi says of it at a moment, from its events and from its
//! state. The clock is the test's own.

use oscilloscope_core::history;
use oscilloscope_core::model::{ProcessState, RunModel, RunStatus, StatusKind};
use oscilloscope_core::observe::parse_event;
use oscilloscope_core::plan::PlanTree;
use oscilloscope_core::questions::Wait;
use oscilloscope_core::render::{self, RenderState};
use oscilloscope_core::spending::SpendingSource;
use oscilloscope_core::timeline::Span;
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

/// A run that works for 30 s, waits for ten minutes and works for 30 s
/// more, as its events and its state are *at* seconds after its start. The
/// answer comes `at` 630 s.
fn files_of_ten_minutes(at: u64) -> (Vec<Value>, Value) {
    let ts = |s: u64| format!("2026-12-29T10:{:02}:{:02}.000000+00:00", s / 60, s % 60);
    let ended = |s: u64| (s <= at).then(|| ts(s));
    let mut state = json!({
        "runtime": {"last_run": {
            "run_id": "r", "document_hash": "h", "started_at": ts(0), "completed_at": ended(660)
        }},
        "prime": {
            "value": null,
            "meta": {"created_at": ts(0), "completed_at": ended(660), "error": null},
            "draft": {"value": "", "meta": {"created_at": ts(0), "completed_at": ended(30),
                "provider": "shell"}}
        }
    });
    let mut events = vec![
        json!({"ts": ts(0), "ev": "run_start", "run_id": "r"}),
        json!({"ts": ts(0), "ev": "start", "id": 1, "path": "prime.draft"}),
    ];
    if at >= 30 {
        let question = match ended(630) {
            Some(end) => json!({"id": "r/1", "asked_at": ts(30), "answered_at": end,
                "from": "osi", "waited_ms": 600_000}),
            None => json!({"id": "r/1", "asked_at": ts(30)}),
        };
        state["prime"]["ship"] = json!({
            "value": null,
            "meta": {"created_at": ts(30), "completed_at": ended(660)},
            "ok": {"value": null, "meta": {"created_at": ts(30), "completed_at": ended(630),
                "provider": "ask", "question": question}}
        });
        events.extend([
            json!({"ts": ts(30), "ev": "end", "id": 1, "path": "prime.draft", "ok": true}),
            json!({"ts": ts(30), "ev": "start", "id": 2, "path": "prime.ship"}),
            json!({"ts": ts(30), "ev": "start", "id": 3, "path": "prime.ship.ok"}),
            json!({"ts": ts(30), "ev": "ask", "id": 3, "path": "prime.ship.ok"}),
        ]);
    }
    if at >= 630 {
        state["prime"]["ship"]["push"] = json!({"value": "", "meta": {"created_at": ts(630),
            "completed_at": ended(660), "provider": "shell"}});
        events.extend([
            json!({"ts": ts(630), "ev": "answer", "id": 3, "path": "prime.ship.ok"}),
            json!({"ts": ts(630), "ev": "end", "id": 3, "path": "prime.ship.ok", "ok": true}),
            json!({"ts": ts(630), "ev": "start", "id": 4, "path": "prime.ship.push"}),
        ]);
    }
    if at >= 660 {
        state["runtime"]["last_run"]["totals"] = json!({"paused_s": 600.0, "effects_run": 3});
        events.extend([
            json!({"ts": ts(660), "ev": "end", "id": 4, "path": "prime.ship.push", "ok": true}),
            json!({"ts": ts(660), "ev": "end", "id": 2, "path": "prime.ship", "ok": true}),
            json!({"ts": ts(660), "ev": "run_end", "ok": true}),
        ]);
    }
    (events, state)
}

fn waited_ten_minutes(at: u64) -> (RunModel, Value) {
    let (events, state) = files_of_ten_minutes(at);
    let mut model = RunModel::new();
    for event in &events {
        model.observe_event(&parse_event(event).unwrap());
    }
    (model, state)
}

fn plan_of_ten_minutes() -> PlanTree {
    let step = |name: &str| {
        let params = "{command: task, allowed_commands: [task]}";
        format!("{{type: tool, name: {name}, provider: shell, params: {params}}}")
    };
    let document = format!(
        "name: ten\neffects:\n  - {}\n  - type: dynamic\n    name: ship\n    effects:\n      \
         - {{type: tool, name: ok, provider: ask, params: {{question: Ship it?}}}}\n      - {}\n",
        step("draft"),
        step("push"),
    );
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("ten.yml");
    std::fs::write(&path, document).unwrap();
    let program = oscilloscope_core::plan::compile(&path, None, &indexmap::IndexMap::new());
    PlanTree::from_program(&program.unwrap())
}

#[test]
fn a_run_that_waited_ten_minutes_and_worked_for_one_usually_takes_one_minute() {
    let (mut model, state) = waited_ten_minutes(660);
    let rendered = shown(&mut model, Some(&state), "2026-12-29T10:20:00Z");
    assert_eq!(rendered.header.elapsed_s, 60.0);
    let plan = plan_of_ten_minutes();
    let record = history::build_record("doc.yml", None, None, None, &state, &model, &plan);
    let record = record.unwrap();
    assert_eq!(record.wall_s, 60.0);
    let times = |key: &str| {
        let step = &record.steps[key];
        (step.start_s, step.end_s, step.busy_s)
    };
    assert_eq!(times("ship.ok"), (30.0, 30.0, 0.0));
    assert_eq!(times("ship.push"), (30.0, 60.0, 30.0));
    assert_eq!(times("ship"), (30.0, 60.0, 30.0));
    let phase = &record.phases["ship"];
    assert_eq!((phase.start_s, phase.end_s), (30.0, 60.0));

    // `--log` draws nothing, and has read the last state only when the run is over.
    let (mut unseen, _) = waited_ten_minutes(660);
    unseen.backfill_from_final_state(Some(&state), &plan);
    let logged = history::build_record("doc.yml", None, None, None, &state, &unseen, &plan);
    assert_eq!(logged.as_ref(), Some(&record));

    // An osi from before this reads the line, and this one reads its lines.
    let line = serde_json::to_value(&record).unwrap();
    assert_eq!(line["v"], 1);
    let runs = vec![record; 3];
    let stats = history::compute_stats(&runs, Some("h"), &plan);
    assert_eq!(stats.whole_run.unwrap().p50_s, 60.0);
    assert_eq!(stats.per_step["ship.push"].start_p50_s, Some(30.0));

    // While it asks, nobody knows when it ends. Then it is known again.
    let eta = |at: u64, now: &str| {
        let (mut model, state) = waited_ten_minutes(at);
        let mut header = shown(&mut model, Some(&state), now).header;
        history::apply_history_to_header(&mut header, &stats, Some(&state), &model, &plan, now);
        header.history_eta_ts
    };
    assert_eq!(eta(30, "2026-12-29T10:05:00Z"), None);
    let after = eta(630, "2026-12-29T10:10:40Z");
    assert_eq!(after.as_deref(), Some("2026-12-29T10:11:00+00:00"));
}

/// The same model and the same history from before the question to after its answer, as on a
/// screen: in both `ship` is still at work, and nothing says that a phase has started or ended.
#[test]
fn a_screen_that_was_open_while_the_run_waited_has_the_right_eta_after_the_answer() {
    let plan = plan_of_ten_minutes();
    let (mut model, state) = waited_ten_minutes(660);
    model.backfill_from_final_state(Some(&state), &plan);
    let record = history::build_record("doc.yml", None, None, None, &state, &model, &plan);
    let stats = history::compute_stats(&vec![record.unwrap(); 3], Some("h"), &plan);
    for (has_events, has_state) in [(true, true), (true, false), (false, true)] {
        let mut model = RunModel::new();
        let mut heard = 0;
        let mut eta = |at: u64, now: &str| {
            let (events, state) = files_of_ten_minutes(at);
            for event in events.iter().skip(heard).filter(|_| has_events) {
                model.observe_event(&parse_event(event).unwrap());
            }
            heard = events.len();
            model.state_changed();
            let state = has_state.then_some(&state);
            let mut header = shown(&mut model, state, now).header;
            history::apply_history_to_header(&mut header, &stats, state, &model, &plan, now);
            header.history_eta_ts
        };
        let files = format!("events: {has_events}, state: {has_state}");
        let before = eta(0, "2026-12-29T10:00:10Z");
        let expected = Some("2026-12-29T10:01:00+00:00");
        assert_eq!(before.as_deref(), expected, "{files}");
        assert_eq!(eta(30, "2026-12-29T10:05:00Z"), None, "{files}");
        let after = eta(630, "2026-12-29T10:10:40Z");
        let expected = Some("2026-12-29T10:11:00+00:00");
        assert_eq!(after.as_deref(), expected, "{files}");
    }
}

#[test]
fn the_timeline_and_the_chart_have_no_room_for_the_wait() {
    let (mut model, state) = waited_ten_minutes(660);
    let now = "2026-12-29T10:20:00Z";
    let rendered = shown(&mut model, Some(&state), now);
    let flat = model.flatten_run_state(&state);
    let plan = PlanTree::empty();
    let (_, timeline) = oscilloscope_core::rail::build_level_views(
        &rendered.unfolded_rows,
        &flat,
        &plan,
        &rendered.header,
        Some(&state),
        &chrono::FixedOffset::east_opt(0).unwrap(),
        &model,
        now,
        "prime",
        true,
    );
    let timeline = timeline.unwrap();
    let wait = Wait {
        at_s: 30.0,
        waited_s: 600.0,
    };
    assert_eq!((timeline.length_s, timeline.clock_length_s), (60.0, 660.0));
    assert_eq!(timeline.waits, [wait]);
    let ship = timeline.phases.iter().find(|p| p.name == "ship").unwrap();
    let times = |span: Option<Span>| span.map(|span| (span.start_s, span.end_s));
    assert_eq!(times(ship.span), Some((30.0, 60.0)));
    assert_eq!(times(ship.clock_span), Some((30.0, 660.0)));
    assert_eq!(ship.time_s, Some(30.0));

    let source = SpendingSource {
        rows: &rendered.unfolded_rows,
        flat: &flat,
        plan: &plan,
        header: &rendered.header,
        state: Some(&state),
        model: &model,
        now,
    };
    let spending = source.build();
    assert_eq!((spending.length_s, spending.waits), (60.0, vec![wait]));
    let ship = spending.phases.iter().find(|p| p.row.name == "ship");
    assert_eq!(ship.unwrap().span_s, Some((30.0, 60.0)));
}
