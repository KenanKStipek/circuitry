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
use oscilloscope_core::observe::{Event, parse_event};
use oscilloscope_core::plan::PlanTree;
use oscilloscope_core::render::RowKind;
use serde_json::Value;

fn fixtures_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures")
}

struct Fixture {
    snapshots: Vec<(f64, Value)>,
    /// Every recorded event, each tagged with its own elapsed time
    /// since `run_start` (the same clock `snapshots`' own `t` is on),
    /// so [`replay`] can feed both streams in the one interleaved
    /// order `osi watch` itself sees them in, never events alone or
    /// state alone.
    events: Vec<(f64, Event)>,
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
    let snapshots: Vec<(f64, Value)> = text
        .lines()
        .filter(|l| !l.is_empty())
        .map(|line| {
            let wrapper: Value = serde_json::from_str(line).expect("valid JSON line");
            let t = wrapper["t"].as_f64().expect("t is a number");
            (t, wrapper["state"].clone())
        })
        .collect();

    let events_text = std::fs::read_to_string(dir.join("events.jsonl"))
        .unwrap_or_else(|e| panic!("{name}: couldn't read events.jsonl: {e}"));
    let mut run_start_ts: Option<chrono::DateTime<chrono::FixedOffset>> = None;
    let events = events_text
        .lines()
        .filter(|l| !l.is_empty())
        .filter_map(|line| {
            let value: Value = serde_json::from_str(line).expect("valid JSON line");
            parse_event(&value)
        })
        .map(|event| {
            let ts = match &event {
                Event::RunStart { ts, .. }
                | Event::Start { ts, .. }
                | Event::End { ts, .. }
                | Event::Dispatch { ts, .. }
                | Event::Progress { ts, .. }
                | Event::Report { ts, .. }
                | Event::Pass { ts, .. }
                | Event::Decision { ts, .. }
                | Event::RunEnd { ts, .. } => ts,
            };
            let parsed = chrono::DateTime::parse_from_rfc3339(ts).expect("a real RFC-3339 ts");
            let start = *run_start_ts.get_or_insert(parsed);
            let elapsed = (parsed - start).num_milliseconds() as f64 / 1000.0;
            (elapsed, event)
        })
        .collect();
    Fixture {
        snapshots,
        events,
        plan,
    }
}

/// Replays every one of *fixture*'s own recorded snapshots through a
/// single, growing [`RunModel`], returning each redraw's own
/// [`oscilloscope_core::render::RenderState`] in order -- exactly
/// the accumulation `osi watch` itself builds up over a live run,
/// which the durable per-step record (issue #857) depends
/// on having seen along the way, not just the final snapshot alone.
fn replay(
    fixture: &Fixture,
    plan: &PlanTree,
) -> (RunModel, Vec<oscilloscope_core::render::RenderState>) {
    let mut model = RunModel::new();
    let mut out = Vec::new();
    let mut next_event = 0;
    let last = fixture.snapshots.len().saturating_sub(1);
    for (i, (t, state)) in fixture.snapshots.iter().enumerate() {
        // Every event up to this snapshot's own elapsed time lands
        // in the model first -- `osi watch` itself tails `--events`
        // on every tick, never only once at the very end, and a
        // finished prompt's own `end` line (issue #857) must
        // already be in `step_intervals` by the time a snapshot that
        // collapsed its node away is observed, or there is nothing
        // left to backfill its tokens from at all.
        while next_event < fixture.events.len() && fixture.events[next_event].0 <= *t {
            model.observe_event(&fixture.events[next_event].1);
            next_event += 1;
        }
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
            plan,
            &mut model,
            Some(state),
            process,
            *t,
            &now,
            &[],
        );
        out.push(rendered);
    }
    // A handful of lines (the root's own `end`, `run_end`) land after
    // the last snapshot was ever taken -- drained here, then
    // re-rendered once more against the same, final state, the same
    // final read `drain_until_ended` itself takes before `osi watch`
    // ever draws its own last frame.
    if next_event < fixture.events.len() {
        while next_event < fixture.events.len() {
            model.observe_event(&fixture.events[next_event].1);
            next_event += 1;
        }
        let (last_t, last_state) = fixture.snapshots.last().expect("at least one snapshot");
        let now = format!(
            "2026-01-01T00:00:{:06.3}Z",
            (last_t * 1000.0).round() / 1000.0
        );
        let rendered = oscilloscope_core::render::build(
            "gap_shapes.yml",
            "test",
            plan,
            &mut model,
            Some(last_state),
            ProcessState::exited(false),
            *last_t,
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
    let (model, frames) = replay(&fixture, &fixture.plan);

    // Totals never go down, frame to frame.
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

    // The effects counter never claims a total below its own
    // count, and ends exactly at the engine's own `effects_run` (20
    // for this document, on both engines) -- on every frame, not
    // only the last, and against `effects_planned_full` (the Totals
    // row's own figure), not only `effects_planned`.
    for f in &frames {
        assert!(
            f.header
                .effects_planned_full
                .is_some_and(|p| p >= f.header.effects_done),
            "{engine_fixture_name}: effects_planned_full ({:?}) must never be below effects_done ({})",
            f.header.effects_planned_full,
            f.header.effects_done
        );
    }
    assert_eq!(
        (last.header.effects_done, last.header.effects_planned),
        (20, Some(20)),
        "{engine_fixture_name}: the effects counter must end at 20/20"
    );

    // Both finished prompts keep their own last known counts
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

    // The same durable record also keeps what
    // each finished prompt's own row and pane showed -- its reply's
    // first words, its own last line sent, and both in full for the
    // pane (short enough here to be kept whole, no `⋯` split).
    let kept = model
        .kept_row_text("prime.passes.iter_0.pass.ask")
        .unwrap_or_else(|| panic!("{engine_fixture_name}: pass 1's prompt has no kept text"));
    assert_eq!(kept.row_tail, "first answer");
    assert_eq!(
        kept.preview_line.as_deref(),
        Some("› one question for this pass")
    );
    assert_eq!(
        kept.reply
            .as_ref()
            .map(|h| (h.opening.as_str(), h.closing.as_deref())),
        Some(("first answer", None))
    );
    assert_eq!(
        kept.prompt_sent
            .as_ref()
            .map(|h| (h.opening.as_str(), h.closing.as_deref())),
        Some(("one question for this pass", None))
    );

    // A while loop lists no step of a pass that never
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

    // `finally:`: `wrapup`'s own tool is never Running (or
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

    // The Store screen's own table (issue #857): both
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

    // The Tape (issue #857): `wrapup`'s own two quick steps
    // (never seen in state at all, read only from `--events`) still
    // get a row of their own -- naming both, never nothing -- and
    // the Done count counts them both, not the one row they draw as.
    let folded_rows = oscilloscope_core::fold::fold_rows(
        last.rows.clone(),
        true,
        &std::collections::BTreeSet::new(),
    );
    let tape = oscilloscope_core::screens::build_tape(
        &folded_rows,
        &last.unfolded_rows,
        &last.header,
        &flat,
        &fixture.plan,
        &model,
        Some(final_state),
        None,
        false,
        "2026-01-01T00:01:00.000Z",
    );
    let quick_steps_what = tape.items.iter().find_map(|item| match item {
        oscilloscope_core::screens::TapeItem::Row(row) if row.kind == RowKind::QuickSteps => {
            Some(row.what.clone())
        }
        _ => None,
    });
    let quick_steps_what = quick_steps_what
        .unwrap_or_else(|| panic!("{engine_fixture_name}: no quick-steps row on the Tape"));
    assert!(
        quick_steps_what.contains("tidy") && quick_steps_what.contains("note"),
        "{engine_fixture_name}: the quick-steps row must name both steps: {quick_steps_what:?}"
    );
    assert_eq!(
        tape.done, 17,
        "{engine_fixture_name}: the Tape's own Done count must count both folded steps"
    );
}

/// Issue #857: replayed without a plan at all (`osi watch`/attach
/// with no `--plan`), a finished loop's own "wide" figure never
/// guesses -- a loop that isn't an `each` one (`passes`, a `while`
/// loop) is always 1 wide, never its own pass count; an `each` loop
/// with no `dispatch` event of its own either (`items`, chain flow,
/// so it never gets one) leaves "wide" out entirely rather than
/// guess it too.
fn check_loop_wide_without_a_plan(engine_fixture_name: &str) {
    let fixture = load_fixture(engine_fixture_name);
    let plan = PlanTree::empty();
    let (model, frames) = replay(&fixture, &plan);
    let last = frames.last().expect("at least one frame");
    let final_state = &fixture.snapshots.last().expect("at least one snapshot").1;
    let flat = oscilloscope_core::model::flatten_state(final_state);
    let folded_rows = oscilloscope_core::fold::fold_rows(
        last.rows.clone(),
        true,
        &std::collections::BTreeSet::new(),
    );
    let tape = oscilloscope_core::screens::build_tape(
        &folded_rows,
        &last.unfolded_rows,
        &last.header,
        &flat,
        &plan,
        &model,
        Some(final_state),
        None,
        false,
        "2026-01-01T00:01:00.000Z",
    );
    let what = |path: &str| {
        tape.items.iter().find_map(|item| match item {
            oscilloscope_core::screens::TapeItem::Row(row) if row.path == path => {
                Some(row.what.clone())
            }
            _ => None,
        })
    };
    let passes_what = what("prime.passes")
        .unwrap_or_else(|| panic!("{engine_fixture_name}: no row for prime.passes"));
    assert!(
        passes_what.contains("1 wide") && !passes_what.contains("2 wide"),
        "{engine_fixture_name}: a while loop with no plan entry must read 1 wide, not its own pass count: {passes_what:?}"
    );
    let items_what = what("prime.items")
        .unwrap_or_else(|| panic!("{engine_fixture_name}: no row for prime.items"));
    assert!(
        !items_what.contains("wide"),
        "{engine_fixture_name}: an each loop with no plan entry and no dispatch event must leave wide out, not guess it: {items_what:?}"
    );
}

#[test]
fn gap_shapes_cof_loop_wide_without_a_plan() {
    check_loop_wide_without_a_plan("gap_shapes_cof");
}

#[test]
fn gap_shapes_electricity_loop_wide_without_a_plan() {
    check_loop_wide_without_a_plan("gap_shapes_electricity");
}

#[test]
fn gap_shapes_cof_follows_every_rule() {
    check_rules("gap_shapes_cof");
}

#[test]
fn gap_shapes_electricity_follows_every_rule() {
    check_rules("gap_shapes_electricity");
}

/// Issue #857: `last_seen_tokens`/`last_step_interval` are now an
/// indexed O(1) lookup, never a backwards scan of the whole interval
/// log -- replayed on these same recorded fixtures, both still
/// return exactly what a brute-force scan over
/// `RunModel::step_intervals` finds for every path either engine's
/// own fixture ever recorded one for.
fn check_indexed_lookups_match_a_brute_force_scan(engine_fixture_name: &str) {
    let fixture = load_fixture(engine_fixture_name);
    let (model, _frames) = replay(&fixture, &fixture.plan);
    let mut paths: std::collections::BTreeSet<&str> = std::collections::BTreeSet::new();
    for iv in model.step_intervals() {
        paths.insert(iv.path.as_str());
    }
    assert!(
        !paths.is_empty(),
        "{engine_fixture_name}: the fixture must have logged at least one interval"
    );
    for path in paths {
        let want_tokens = model
            .step_intervals()
            .iter()
            .rev()
            .find(|iv| iv.path == path)
            .and_then(|iv| Some((iv.tokens_sent?, iv.tokens_received?)));
        assert_eq!(
            model.last_seen_tokens(path),
            want_tokens,
            "{engine_fixture_name}: last_seen_tokens({path:?})"
        );
        let want_interval = model
            .step_intervals()
            .iter()
            .rev()
            .find(|iv| iv.path == path)
            .map(|iv| (iv.start_ts.clone(), iv.end_ts.clone()));
        let got_interval = model
            .last_step_interval(path)
            .map(|iv| (iv.start_ts.clone(), iv.end_ts.clone()));
        assert_eq!(
            got_interval, want_interval,
            "{engine_fixture_name}: last_step_interval({path:?})"
        );
    }
}

#[test]
fn gap_shapes_cof_indexed_lookups_match_a_brute_force_scan() {
    check_indexed_lookups_match_a_brute_force_scan("gap_shapes_cof");
}

#[test]
fn gap_shapes_electricity_indexed_lookups_match_a_brute_force_scan() {
    check_indexed_lookups_match_a_brute_force_scan("gap_shapes_electricity");
}
