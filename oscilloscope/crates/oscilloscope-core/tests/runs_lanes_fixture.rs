//! What Runs says of each moment of the `design/fixtures/lanes/` run.

use oscilloscope_core::model::{ProcessState, RunModel};
use oscilloscope_core::phase::PhaseUsual;
use oscilloscope_core::plan::PlanTree;
use oscilloscope_core::render::{RenderState, build_folded};
use oscilloscope_core::runs::{FailedStep, ahead, failed_steps, lane_rows, longest, place};
use oscilloscope_core::track::Track;

fn moment(which: &str) -> (RenderState, Track, Vec<FailedStep>) {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../design/fixtures/lanes");
    let program = oscilloscope_core::plan::compile(
        &dir.join("change.yml"),
        Some(&dir.join("config.json")),
        &indexmap::IndexMap::new(),
    )
    .unwrap();
    let plan = PlanTree::from_program(&program);
    let dir = dir.join("cof").join(which);
    let state_file = if which == "ended" {
        "state.json"
    } else {
        "state.live.json"
    };
    let state: serde_json::Value =
        serde_json::from_slice(&std::fs::read(dir.join(state_file)).unwrap()).unwrap();
    let taken = std::fs::read_to_string(dir.join("taken-at")).unwrap();
    let taken: f64 = taken.trim().parse().unwrap();
    let now = chrono::DateTime::from_timestamp_millis((taken * 1000.0).round() as i64)
        .unwrap()
        .to_rfc3339();
    let mut model = RunModel::new();
    for line in std::fs::read_to_string(dir.join("events.jsonl"))
        .unwrap()
        .lines()
    {
        if let Some(event) =
            oscilloscope_core::observe::parse_event(&serde_json::from_str(line).unwrap())
        {
            model.observe_event(&event);
        }
    }
    model.observe(&state, &plan, ProcessState::Running);
    let rendered = build_folded(
        "change.yml",
        "cof",
        &plan,
        &mut model,
        Some(&state),
        ProcessState::Running,
        0.0,
        &now,
        &[],
        true,
        &Default::default(),
    );
    let flat = model.flatten_run_state(&state);
    let track = oscilloscope_core::rail::build_level_track(
        &rendered.unfolded_rows,
        &flat,
        &plan,
        &rendered.header,
        Some(&state),
        &chrono::FixedOffset::east_opt(0).unwrap(),
        &model,
        &now,
        "prime",
    );
    let failed = failed_steps(
        &rendered.unfolded_rows,
        &flat,
        &plan,
        &rendered.header,
        Some(&state),
        &model,
        &now,
    );
    drop(flat);
    (rendered, track, failed)
}

fn usual() -> Vec<PhaseUsual> {
    let phase = |name: &str, usual_s, worked_runs| PhaseUsual {
        name: name.to_string(),
        usual_s: Some(usual_s),
        range_s: None,
        usual_tokens: None,
        usual_cost_usd: None,
        worked_runs,
        runs: 10,
    };
    vec![
        phase("check", 24.0, 10),
        phase("fix", 17.0, 4),
        phase("verify", 30.0, 10),
        phase("ship", 0.4, 10),
    ]
}

#[test]
fn the_folded_track_names_the_running_phase_and_what_is_ahead() {
    let (_, track, _) = moment("check");
    let at = place(&track, &usual());
    assert_eq!((at.at, at.of), (5, 10));
    let (name, time, _) = at.phase.unwrap();
    assert_eq!((name.as_str(), time.as_str()), ("check", "3.7s of ~24s"));
    let ahead = ahead(&track, &usual());
    let texts: Vec<String> = ahead
        .iter()
        .map(|(name, time)| format!("{name} {time}"))
        .collect();
    assert_eq!(
        texts,
        [
            "fix ~17s in 4 of 10",
            "verify ~30s",
            "ship <1s",
            "release ",
            "report "
        ]
    );
}

#[test]
fn each_innermost_lane_has_a_row_with_its_passes_and_its_longest_call() {
    let (_, track, _) = moment("check");
    let lanes = lane_rows(&track);
    let texts: Vec<String> = lanes
        .iter()
        .map(|lane| {
            let (steps, count) = lane.passes.unwrap_or_default();
            let longest = lane.longest().unwrap();
            let running = lane.running.len();
            format!(
                "{} | {steps} {count} | {running} | {}",
                lane.name, longest.name
            )
        })
        .collect();
    assert_eq!(
        texts,
        [
            "inspect › repo-a | files 0 of 10 | 3 | src/orders/repository.cs",
            "inspect › repo-b | files 0 of 12 | 3 | ui/cart/controller.ts",
            "checks › repo-a | each_check 1 of 4 | 2 | lint",
            "checks › repo-b | each_check 1 of 4 | 2 | lint",
            "typed |   | 1 | typed",
        ]
    );
    let all: Vec<_> = lanes.iter().flat_map(|lane| lane.running.clone()).collect();
    assert_eq!(all.len(), 11);
    assert_eq!(longest(&all).unwrap().name, "src/orders/repository.cs");
}

#[test]
fn a_finished_run_counts_its_phases_and_names_the_failure_it_handled() {
    let (rendered, track, failed) = moment("ended");
    let at = place(&track, &usual());
    assert_eq!((at.at, at.of, at.phase), (10, 10, None));
    assert_eq!(failed.len(), 1);
    assert_eq!(failed[0].place, "check › coverage repo-b");
    assert_eq!(failed[0].name, "coverage");
    assert!(failed[0].handled);
    assert!(rendered.header.latest_report.is_some());
}
