//! Issue #857's own fixture: a `while` loop whose body is a `use`
//! child with declared `outputs:`, recorded from both engines
//! (`gap_shapes_cof`/`gap_shapes_electricity`, under `../../tests/
//! fixtures/`). Replays every recorded snapshot through `RunModel`/
//! `render::build` in order, the same way `osi watch` itself would,
//! and checks the rules a `use`-with-outputs child and a `while`
//! loop's own total broke before this issue: Totals never go down,
//! a finished prompt whose own node later left the state keeps its
//! last known counts, the Store still lists it, and the effects
//! counter ends exactly at the engine's own `effects_run`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use oscilloscope_core::model::{ProcessState, RunModel, StatusKind};
use oscilloscope_core::plan::PlanTree;
use oscilloscope_core::render::RowKind;
use serde_json::Value;

fn fixtures_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures")
}

struct Fixture {
    snapshots: Vec<(f64, Value)>,
    plan: PlanTree,
}

fn load_fixture(name: &str) -> Fixture {
    let dir = fixtures_dir().join(name);
    let doc_path = dir.join("do.yml");
    let program = oscilloscope_core::plan::compile(&doc_path, None, &indexmap::IndexMap::new())
        .unwrap_or_else(|e| panic!("{name}: couldn't compile {}: {e:?}", doc_path.display()));
    let plan = PlanTree::from_program(&program);

    let text = std::fs::read_to_string(dir.join("snapshots.jsonl"))
        .unwrap_or_else(|e| panic!("{name}: couldn't read snapshots.jsonl: {e}"));
    let snapshots = text
        .lines()
        .filter(|l| !l.is_empty())
        .map(|line| {
            let wrapper: Value = serde_json::from_str(line).expect("valid JSON line");
            let t = wrapper["t"].as_f64().expect("t is a number");
            (t, wrapper["state"].clone())
        })
        .collect();
    Fixture { snapshots, plan }
}

/// Replays every one of *fixture*'s own recorded snapshots through a
/// single, growing [`RunModel`], returning each redraw's own
/// [`oscilloscope_core::render::RenderState`] in order -- exactly
/// the accumulation `osi watch` itself builds up over a live run,
/// which the durable per-step record (issue #857 rule 1/2) depends
/// on having seen along the way, not just the final snapshot alone.
fn replay(fixture: &Fixture) -> (RunModel, Vec<oscilloscope_core::render::RenderState>) {
    let mut model = RunModel::new();
    let mut out = Vec::new();
    let last = fixture.snapshots.len().saturating_sub(1);
    for (i, (t, state)) in fixture.snapshots.iter().enumerate() {
        let process = if i == last {
            ProcessState::exited(false)
        } else {
            ProcessState::Running
        };
        // A real RFC-3339 clock, monotonically increasing with the
        // fixture's own recorded elapsed time -- `render::build`
        // only ever uses `now` to measure a still-running row's own
        // elapsed time, never to decide whether something is done.
        let now = format!(
            "2026-01-01T00:00:{:06.3}Z",
            (t * 1000.0).round() / 1000.0 + 0.0
        );
        let rendered = oscilloscope_core::render::build(
            "gap_shapes.yml",
            "test",
            &fixture.plan,
            &mut model,
            Some(state),
            process,
            *t,
            &now,
            &[],
        );
        out.push(rendered);
    }
    (model, out)
}

fn row<'a>(
    rows: &'a [oscilloscope_core::render::Row],
    path: &str,
) -> Option<&'a oscilloscope_core::render::Row> {
    rows.iter().find(|r| r.path == path)
}

fn check_rules(engine_fixture_name: &str) {
    let fixture = load_fixture(engine_fixture_name);
    let (model, frames) = replay(&fixture);

    // Rule 1: Totals never go down, frame to frame.
    let totals: Vec<(u64, u64)> = frames
        .iter()
        .map(|f| (f.header.tokens_sent, f.header.tokens_received))
        .collect();
    for w in totals.windows(2) {
        assert!(
            w[1].0 >= w[0].0 && w[1].1 >= w[0].1,
            "{engine_fixture_name}: Totals went down, {:?} -> {:?} (all frames: {totals:?})",
            w[0],
            w[1]
        );
    }
    let last = frames.last().expect("at least one frame");
    assert_eq!(
        (last.header.tokens_sent, last.header.tokens_received),
        (6200, 900),
        "{engine_fixture_name}: the run's own real totals (both prompts finished)"
    );

    // Rule 4: the effects counter never claims a total below its own
    // count, and ends exactly at the engine's own `effects_run` (13
    // for this document, on both engines).
    assert!(
        last.header
            .effects_planned
            .is_some_and(|p| p >= last.header.effects_done),
        "{engine_fixture_name}: effects_planned ({:?}) must never be below effects_done ({})",
        last.header.effects_planned,
        last.header.effects_done
    );
    assert_eq!(
        (last.header.effects_done, last.header.effects_planned),
        (13, Some(13)),
        "{engine_fixture_name}: the effects counter must end at 13/13"
    );

    // Rule 2: both finished prompts keep their own last known counts
    // forever, read straight from the model's own durable record,
    // even though their own state node left `flat` once their `use`
    // parent collapsed to just its declared `outputs:`.
    assert_eq!(
        model.last_seen_tokens("prime.passes.iter_0.pass.ask"),
        Some((3000, 500)),
        "{engine_fixture_name}: pass 1's prompt"
    );
    assert_eq!(
        model.last_seen_tokens("prime.passes.iter_1.pass.ask"),
        Some((3200, 400)),
        "{engine_fixture_name}: pass 2's prompt"
    );
    assert_eq!(
        model.last_seen_tokens("prime.passes.iter_2.pass.ask"),
        None,
        "{engine_fixture_name}: a pass that never ran was never seen"
    );

    // Rule 5: a while loop lists no step of a pass that never
    // started, at any frame, and nothing is left Ahead for one once
    // the run has ended.
    for f in &frames {
        for r in &f.unfolded_rows {
            assert!(
                !r.path.starts_with("prime.passes.iter_2.")
                    && !r.path.starts_with("prime.passes.iter_3."),
                "{engine_fixture_name}: a row exists for a pass of the while loop that never ran: {}",
                r.path
            );
        }
    }

    // Rule 4 (`finally:`): `wrapup`'s own tool is never Running (or
    // predicted to be) before the main body -- `passes` and `items`
    // -- has actually finished.
    for f in &frames {
        let passes_done = row(&f.unfolded_rows, "prime.passes")
            .is_some_and(|r| matches!(r.status.kind, StatusKind::Done | StatusKind::FailedHandled));
        let items_done = row(&f.unfolded_rows, "prime.items")
            .is_some_and(|r| matches!(r.status.kind, StatusKind::Done | StatusKind::FailedHandled));
        if let Some(tidy) = row(&f.unfolded_rows, "prime.wrapup.tidy") {
            if !(passes_done && items_done) {
                assert!(
                    !matches!(
                        tidy.status.kind,
                        StatusKind::Running
                            | StatusKind::LikelyRunning
                            | StatusKind::RunningOrQueued
                    ),
                    "{engine_fixture_name}: `wrapup.tidy` reads running before the main body finished"
                );
            }
        }
    }

    // The Store screen's own table (issue #857 rule 3): both
    // finished prompts are listed with their own real tokens, even
    // though neither is in `flat` by the time the run has ended.
    let final_state = &fixture.snapshots.last().unwrap().1;
    let kinds: BTreeMap<String, RowKind> = last
        .unfolded_rows
        .iter()
        .map(|r| (r.path.clone(), r.kind))
        .collect();
    let flat = oscilloscope_core::model::flatten_state(final_state);
    let store = oscilloscope_core::store::build_store(
        &last.unfolded_rows,
        &last.header,
        &flat,
        &kinds,
        &fixture.plan,
        &model,
        Some(final_state),
        "prime",
        "2026-01-01T00:01:00.000Z",
        None,
    );
    let ask_rows: Vec<_> = store
        .table
        .iter()
        .filter(|r| r.path.ends_with(".ask"))
        .collect();
    assert_eq!(
        ask_rows.len(),
        2,
        "{engine_fixture_name}: the Store must list both finished prompts; table: {:?}",
        store.table.iter().map(|r| &r.path).collect::<Vec<_>>()
    );
    assert!(
        ask_rows.iter().any(|r| r.tokens() == 3500),
        "{engine_fixture_name}: pass 1's own 3.5 kt in the Store"
    );
    assert!(
        ask_rows.iter().any(|r| r.tokens() == 3600),
        "{engine_fixture_name}: pass 2's own 3.6 kt in the Store"
    );
}

#[test]
fn gap_shapes_cof_follows_every_rule() {
    check_rules("gap_shapes_cof");
}

#[test]
fn gap_shapes_electricity_follows_every_rule() {
    check_rules("gap_shapes_electricity");
}
