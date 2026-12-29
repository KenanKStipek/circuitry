//! The Flow's timeline (`design/tui-design.md` §2.3, "Timeline (`t`)",
//! issue #941): the phases of the level shown, and the calls that ran
//! side by side in them, against the run's own time.

use crate::diff::parse_instant;
use crate::hangers::{Hanger, SeenAt, phase_hangers, status_with_containers};
use crate::model::{StatusKind, subtree_span};
use crate::questions::{OwnTime, Wait};
use crate::render::Row;
use crate::track::{
    TrackCtx, call_lane, call_name, is_ahead, is_leaf, is_live, level_steps, started_at, subtree,
    time_of,
};
use std::cell::RefCell;
use std::rc::Rc;

/// From a start to an end, in seconds since the run's start.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Span {
    pub start_s: f64,
    pub end_s: f64,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Timeline {
    /// From the run's start to now, or to its end: its own time, which
    /// stands while it only waits for a person.
    pub length_s: f64,
    /// The same by the clock.
    pub clock_length_s: f64,
    /// Where its own time stood.
    pub waits: Vec<Wait>,
    pub run_ended: bool,
    pub phases: Vec<TimelinePhase>,
    /// The scale last drawn with, and each phase's rows of calls on it.
    packed: RefCell<Option<(Scale, PackedCalls)>>,
}

/// Each phase's calls, in rows.
pub type PackedCalls = Rc<[Vec<CallRow>]>;

impl Timeline {
    pub fn new(length_s: f64, run_ended: bool, phases: Vec<TimelinePhase>) -> Self {
        Timeline {
            length_s,
            clock_length_s: length_s,
            waits: Vec::new(),
            run_ended,
            phases,
            packed: RefCell::default(),
        }
    }

    /// Each phase's calls in rows ([`pack_calls`]), packed again only
    /// for another scale.
    pub fn call_rows(&self, scale: Scale) -> PackedCalls {
        let mut packed = self.packed.borrow_mut();
        match &*packed {
            Some((packed_for, rows)) if *packed_for == scale => rows.clone(),
            _ => {
                let phases = self.phases.iter();
                let rows: PackedCalls = phases.map(|p| pack_calls(&p.calls, scale)).collect();
                *packed = Some((scale, rows.clone()));
                rows
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct TimelinePhase {
    pub path: String,
    pub name: String,
    pub status: StatusKind,
    pub time_s: Option<f64>,
    /// `None` for a phase that hasn't started, and for one a resumed run
    /// has from before its own start.
    pub span: Option<Span>,
    /// The same by the clock.
    pub clock_span: Option<Span>,
    /// What failed, warned and was decided in it, so far when it runs.
    pub hangers: std::sync::Arc<[Hanger]>,
    /// When, each with its place in `hangers`.
    pub marks: Vec<(f64, usize)>,
    /// The most calls that ran at one time.
    pub at_once: usize,
    /// In order of their start; empty when no two of them overlapped.
    pub calls: Vec<TimelineCall>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TimelineCall {
    pub path: String,
    pub name: String,
    pub lane: Option<String>,
    pub status: StatusKind,
    pub span: Span,
}

impl TimelineCall {
    fn time_s(&self) -> f64 {
        self.span.end_s - self.span.start_s
    }
}

pub(crate) fn build_timeline(ctx: &TrackCtx<'_>) -> Timeline {
    let run_ended = !ctx.header.status.is_going();
    let run_start = ctx.header.run_start_ts.as_deref().unwrap_or(ctx.now);
    let run_start = parse_instant(run_start);
    let run_end = ctx
        .header
        .run_end_ts
        .as_deref()
        .filter(|_| run_ended)
        .unwrap_or(ctx.now);
    let since_start = |ts: &str| {
        let since = parse_instant(ts)?.signed_duration_since(run_start?);
        Some(since.num_microseconds()? as f64 / 1e6)
    };
    let clock_length_s = since_start(run_end).unwrap_or(0.0).max(0.0);
    let start_ts = ctx.header.run_start_ts.as_deref().unwrap_or(ctx.now);
    let own = OwnTime::new(&ctx.model.asked_and_worked().paused(), start_ts);
    let span_of = |row: &Row| span_of(row, clock_length_s, &since_start, ctx);
    let owns = |span: Span| Span {
        start_s: own.at(span.start_s),
        end_s: own.at(span.end_s),
    };
    let (steps, phases) = level_steps(ctx);
    let hangers = phase_hangers(ctx.host, &steps, &phases, ctx);
    let phases = phases
        .into_iter()
        .zip(hangers)
        .map(|(row, hangers)| {
            let mut ran: Vec<(&Row, Span)> = subtree(&row.path, ctx)
                .iter()
                .filter(|r| is_leaf(r))
                .filter_map(|call| Some((call, owns(span_of(call)?))))
                .collect();
            ran.sort_by(|(_, a), (_, b)| a.start_s.total_cmp(&b.start_s));
            let at_once = most_at_once(ran.iter().map(|&(_, span)| span));
            // A loop can have thousands of passes: only a call that is
            // drawn is named.
            if at_once < 2 {
                ran.clear();
            }
            let calls = ran.into_iter().map(|(call, span)| TimelineCall {
                path: call.path.clone(),
                name: call_name(&call.path, &call.label, ctx),
                lane: call_lane(&call.path, ctx),
                status: status_with_containers(call, ctx),
                span,
            });
            let calls = calls.collect();
            TimelinePhase {
                path: row.path.clone(),
                name: row.label.clone(),
                status: row.status.kind,
                time_s: time_of(row, ctx),
                span: span_of(row).map(owns),
                clock_span: span_of(row),
                marks: marks_of(&hangers, &|ts| Some(own.at(since_start(ts)?))),
                hangers,
                at_once,
                calls,
            }
        })
        .collect();
    Timeline {
        clock_length_s,
        waits: own.waits(clock_length_s),
        ..Timeline::new(own.at(clock_length_s), run_ended, phases)
    }
}

fn marks_of(hangers: &[Hanger], since_start: &dyn Fn(&str) -> Option<f64>) -> Vec<(f64, usize)> {
    let at_s = |ts: &SeenAt| since_start(ts.as_deref()?);
    hangers
        .iter()
        .enumerate()
        .flat_map(|(nth, hanger)| hanger.times().iter().map(move |ts| (nth, ts)))
        .filter_map(|(nth, ts)| Some((at_s(ts)?, nth)))
        // A resumed run's own time begins with its start.
        .filter(|&(at_s, _)| at_s >= 0.0)
        .collect()
}

/// When a step ran, `None` when it hasn't started, or had finished before
/// this run, a resumed one, did. One without times of its own ran from
/// the first of its steps to the last.
fn span_of(
    row: &Row,
    length_s: f64,
    since_start: &dyn Fn(&str) -> Option<f64>,
    ctx: &TrackCtx<'_>,
) -> Option<Span> {
    if is_ahead(row.status.kind) {
        return None;
    }
    let start_s = started_at(row, ctx)
        .or_else(|| {
            subtree(&row.path, ctx)
                .iter()
                .filter_map(|r| started_at(r, ctx))
                .min_by_key(|ts| parse_instant(ts))
        })
        .and_then(|ts| since_start(&ts))?;
    let end_s = if is_live(row.status.kind) {
        length_s
    } else {
        ctx.flat
            .get(&row.path)
            .and_then(|n| n.completed_at.as_deref())
            .or_else(|| Some(ctx.model.last_step_interval(&row.path)?.end_ts.as_str()))
            .and_then(since_start)
            .or_else(|| since_start(subtree_span(&row.path, ctx.flat)?.1))
            // Cut off with the run.
            .unwrap_or(length_s)
    };
    if end_s < 0.0 {
        return None;
    }
    let start_s = start_s.clamp(0.0, length_s);
    Some(Span {
        start_s,
        end_s: end_s.clamp(start_s, length_s),
    })
}

/// The most of `spans`, in order of their start, at one time. One that
/// starts as another ends doesn't overlap it.
fn most_at_once(spans: impl Iterator<Item = Span> + Clone) -> usize {
    let mut ends: Vec<f64> = spans.clone().map(|s| s.end_s).collect();
    ends.sort_by(f64::total_cmp);
    let mut ended = 0;
    let mut most = 0;
    for (started, span) in spans.enumerate() {
        while ended < started && ends[ended] <= span.start_s {
            ended += 1;
        }
        most = most.max(started + 1 - ended);
    }
    most
}

/// The run's length over `width` cells.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Scale {
    pub per_cell_s: f64,
    pub width: usize,
}

/// Each of them divides a day, so that a day starts on a tick.
const TICK_STEPS_S: [u64; 18] = [
    1, 2, 5, 10, 15, 30, 60, 120, 300, 600, 900, 1800, 3600, 7200, 14_400, 28_800, 43_200, 86_400,
];
const TICK_CELLS: f64 = 12.0;

/// The time from one tick to the next: the smallest step that is at
/// least [`TICK_CELLS`] wide. The largest doubles until it is.
pub(crate) fn tick_step_s(per_cell_s: f64) -> u64 {
    let apart = |step: &u64| *step as f64 / per_cell_s >= TICK_CELLS;
    let longer = std::iter::successors(TICK_STEPS_S.last().copied(), |step| step.checked_mul(2));
    let mut steps = TICK_STEPS_S.into_iter().chain(longer);
    steps.find(apart).unwrap_or(u64::MAX)
}

impl Scale {
    pub fn new(length_s: f64, width: usize) -> Self {
        let width = width.max(1);
        Scale {
            // A run that has only just started has no length yet.
            per_cell_s: length_s.max(0.001) / width as f64,
            width,
        }
    }

    pub fn cell(&self, at_s: f64) -> usize {
        ((at_s / self.per_cell_s) as usize).min(self.width - 1)
    }

    /// Each tick's cell and its time in seconds.
    pub fn ticks(&self) -> Vec<(usize, u64)> {
        let step = tick_step_s(self.per_cell_s);
        let length_s = self.per_cell_s * self.width as f64;
        (0..)
            .map(|n| n * step)
            .take_while(|&at| (at as f64) < length_s)
            .map(|at| (self.cell(at as f64), at))
            .collect()
    }
}

/// A call's cells, the last one included.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Bar {
    /// Its place in [`TimelinePhase::calls`].
    pub call: usize,
    pub from: usize,
    pub to: usize,
}

/// A row of calls that ran one after the other.
#[derive(Debug, Clone, PartialEq)]
pub struct CallRow {
    pub bars: Vec<Bar>,
    /// Its longest call, which it is named after.
    pub longest: usize,
    /// How long its calls took together.
    pub time_s: f64,
}

/// `calls` in the fewest rows their cells allow, in order of their
/// start: each in the first row where it starts at least one blank cell
/// after the last bar's end. A bar leaves the cell before the one its
/// call ends in blank, and is at least one cell long; a running call's
/// reaches now.
pub fn pack_calls(calls: &[TimelineCall], scale: Scale) -> Vec<CallRow> {
    let mut rows: Vec<CallRow> = Vec::new();
    for (at, call) in calls.iter().enumerate() {
        let from = scale.cell(call.span.start_s);
        let end = scale.cell(call.span.end_s);
        let to = if is_live(call.status) {
            end
        } else {
            end.saturating_sub(2).max(from)
        };
        let bar = Bar { call: at, from, to };
        let fits = |row: &&mut CallRow| row.bars.last().is_some_and(|last| from >= last.to + 2);
        match rows.iter_mut().find(fits) {
            Some(row) => {
                row.bars.push(bar);
                row.time_s += call.time_s();
                if call.time_s() > calls[row.longest].time_s() {
                    row.longest = at;
                }
            }
            None => rows.push(CallRow {
                bars: vec![bar],
                longest: at,
                time_s: call.time_s(),
            }),
        }
    }
    rows
}

/// The rows of each phase that are drawn when there is `room` for so
/// many: over all the phases, the one whose calls took the least time
/// goes first, the lower of two alike.
pub fn fold_call_rows(phases: &[Vec<CallRow>], room: usize) -> Vec<Vec<&CallRow>> {
    let mut order: Vec<(usize, usize)> = phases
        .iter()
        .enumerate()
        .flat_map(|(phase, rows)| (0..rows.len()).map(move |row| (phase, row)))
        .collect();
    order.sort_by(|&(p, r), &(q, s)| {
        phases[q][s]
            .time_s
            .total_cmp(&phases[p][r].time_s)
            .then((p, r).cmp(&(q, s)))
    });
    order.truncate(room);
    order.sort_unstable();
    let mut shown: Vec<Vec<&CallRow>> = vec![Vec::new(); phases.len()];
    for (phase, row) in order {
        shown[phase].push(&phases[phase][row]);
    }
    shown
}

/// Where the words beside a span go, `span` being its first and last
/// cell: from which cell, and how many cells there are for them. On the
/// right after a blank cell, on the left when the right has no room, and
/// when neither has, on the side with more of it.
pub fn words_place(span: (usize, usize), words: usize, width: usize) -> (usize, usize) {
    let left = span.0.saturating_sub(1);
    let right = width.saturating_sub(span.1 + 2);
    if words <= right || (words > left && right >= left) {
        (span.1 + 2, right)
    } else {
        (left - words.min(left), left)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn call(start_s: f64, end_s: f64) -> TimelineCall {
        TimelineCall {
            path: String::new(),
            name: String::new(),
            lane: None,
            status: StatusKind::Done,
            span: Span { start_s, end_s },
        }
    }

    /// Each row's bars as `from-to`, one second per cell.
    fn packed(calls: &[TimelineCall]) -> Vec<String> {
        pack_calls(calls, Scale::new(100.0, 100))
            .iter()
            .map(|row| {
                let bars = row.bars.iter().map(|b| format!("{}-{}", b.from, b.to));
                bars.collect::<Vec<_>>().join(" ")
            })
            .collect()
    }

    #[test]
    fn a_scale_puts_the_runs_start_and_end_in_its_first_and_last_cell() {
        let scale = Scale::new(140.608, 133);
        assert_eq!(format!("{:.1}", scale.per_cell_s), "1.1");
        assert_eq!(scale.cell(0.0), 0);
        assert_eq!(scale.cell(140.608), 132);
        assert_eq!(scale.cell(15.0), 14);
    }

    #[test]
    fn ticks_take_the_smallest_step_that_keeps_them_twelve_cells_apart() {
        let step = |length_s: f64| Scale::new(length_s, 120).ticks()[1].1;
        assert_eq!(step(10.0), 1);
        assert_eq!(step(10.1), 2);
        assert_eq!(step(140.0), 15);
        assert_eq!(step(151.0), 30);
        assert_eq!(step(20.0 * 3600.0), 7200);
        assert_eq!(step(21.0 * 3600.0), 14400);
        // Then whole days.
        assert_eq!(step(121.0 * 3600.0), 86_400);
        assert_eq!(step(241.0 * 3600.0), 2 * 86_400);
        let ticks = Scale::new(140.608, 133).ticks();
        let cells: Vec<usize> = ticks.iter().map(|t| t.0).collect();
        assert_eq!(cells, [0, 14, 28, 42, 56, 70, 85, 99, 113, 127]);
    }

    #[test]
    fn a_run_that_has_just_started_still_has_a_scale() {
        let scale = Scale::new(0.0, 80);
        assert_eq!(scale.cell(0.0), 0);
        assert_eq!(scale.ticks(), [(0, 0)]);
    }

    #[test]
    fn calls_that_run_back_to_back_share_a_row() {
        assert_eq!(
            packed(&[call(0.0, 10.2), call(10.3, 20.0), call(20.0, 25.0)]),
            ["0-8 10-18 20-23"]
        );
    }

    /// Its one cell is the one before the next call's.
    #[test]
    fn a_call_too_short_to_leave_a_blank_cell_keeps_the_next_off_its_row() {
        assert_eq!(packed(&[call(5.0, 6.1), call(6.1, 9.0)]), ["5-5", "6-7"]);
        assert_eq!(packed(&[call(5.0, 7.0), call(7.0, 9.0)]), ["5-5 7-7"]);
    }

    /// Two at once at the most, on three rows.
    #[test]
    fn there_can_be_more_rows_than_calls_at_once() {
        let calls = [call(0.0, 30.0), call(5.0, 6.1), call(6.1, 9.0)];
        assert_eq!(most_at_once(calls.iter().map(|c| c.span)), 2);
        assert_eq!(packed(&calls), ["0-28", "5-5", "6-7"]);
    }

    #[test]
    fn a_running_calls_bar_reaches_now() {
        let mut running = call(50.0, 100.0);
        running.status = StatusKind::Running;
        assert_eq!(packed(&[running]), ["50-99"]);
    }

    #[test]
    fn a_row_is_named_after_its_longest_call() {
        let calls = [call(0.0, 5.0), call(5.0, 15.0), call(15.0, 21.0)];
        let rows = pack_calls(&calls, Scale::new(100.0, 100));
        assert_eq!((rows.len(), rows[0].longest), (1, 1));
        assert_eq!(rows[0].time_s, 21.0);
    }

    #[test]
    fn the_rows_with_the_least_time_fold_first_over_all_phases() {
        let row = |time_s: f64| CallRow {
            bars: Vec::new(),
            longest: 0,
            time_s,
        };
        let times = |room: usize| -> Vec<Vec<f64>> {
            let phases = [
                vec![row(9.0), row(2.0), row(5.0)],
                Vec::new(),
                vec![row(8.0), row(1.0), row(2.0)],
            ];
            let of = |rows: &Vec<&CallRow>| rows.iter().map(|r| r.time_s).collect();
            fold_call_rows(&phases, room).iter().map(of).collect()
        };
        assert_eq!(times(6), [vec![9.0, 2.0, 5.0], vec![], vec![8.0, 1.0, 2.0]]);
        assert_eq!(times(4), [vec![9.0, 2.0, 5.0], vec![], vec![8.0]]);
        assert_eq!(times(2), [vec![9.0], vec![], vec![8.0]]);
        assert_eq!(times(0), [vec![], vec![], Vec::<f64>::new()]);
    }

    #[test]
    fn calls_are_packed_again_only_for_another_scale() {
        let phase = TimelinePhase {
            path: "prime.fan".to_string(),
            name: "fan".to_string(),
            status: StatusKind::Done,
            time_s: Some(9.0),
            span: None,
            clock_span: None,
            hangers: [].into(),
            marks: Vec::new(),
            at_once: 2,
            calls: vec![call(0.0, 5.0), call(5.0, 9.0)],
        };
        let timeline = Timeline::new(9.0, false, vec![phase]);
        let wide = timeline.call_rows(Scale::new(9.0, 90));
        assert!(Rc::ptr_eq(&wide, &timeline.call_rows(Scale::new(9.0, 90))));
        let narrow = timeline.call_rows(Scale::new(9.0, 2));
        assert_eq!((wide[0].len(), narrow[0].len()), (1, 2));
    }

    #[test]
    fn words_go_right_of_the_span_and_left_when_the_right_has_no_room() {
        // Ten cells right of the span and its blank: 32-41 of 42.
        assert_eq!(words_place((20, 30), 10, 42), (32, 10));
        assert_eq!(words_place((20, 30), 11, 42), (8, 19));
        // Neither side has room: the wider one takes what fits.
        assert_eq!(words_place((20, 30), 25, 42), (0, 19));
        assert_eq!(words_place((5, 10), 40, 42), (12, 30));
        assert_eq!(words_place((0, 41), 10, 42), (43, 0));
    }

    const DOCUMENT: &str = "name: main
effects:
  - {type: tool, name: fetch, provider: shell, params: {command: \"true\", allowed_commands: [\"true\"]}}
  - {type: report, name: note, level: warning, message: low disk}
  - {type: if, name: gate, if: {mode: cel, expr: \"1 > 2\"}, then: [{type: report, message: going on}]}
  - {type: if, if: {mode: cel, expr: \"2 > 3\"}, then: [{type: report, message: going on}]}
  - type: dynamic
    name: fan
    flow: tree
    on_error: continue
    effects:
      - {type: tool, name: one, provider: shell, params: {command: \"true\", allowed_commands: [\"true\"]}}
      - {type: tool, name: two, provider: shell, params: {command: \"true\", allowed_commands: [\"true\"]}}
  - {type: tool, name: last, provider: shell, params: {command: \"true\", allowed_commands: [\"true\"]}}
";

    fn at(second: u32) -> String {
        format!("2026-01-01T00:00:{second:02}Z")
    }

    /// A node from one second to another, or still running.
    fn ran(from: u32, to: Option<u32>, more: Value) -> Value {
        let mut node =
            json!({"value": null, "meta": {"created_at": at(from), "completed_at": to.map(at)}});
        let meta = node["meta"].as_object_mut().unwrap();
        meta.extend(more.as_object().unwrap().clone());
        node
    }

    fn run_of(steps: Value) -> Value {
        let mut state = json!({"prime": {"meta": {"created_at": at(0), "completed_at": null}}});
        let prime = state["prime"].as_object_mut().unwrap();
        prime.extend(steps.as_object().unwrap().clone());
        state
    }

    fn fan_of(from: u32, to: Option<u32>, more: Value, one: Value, two: Value) -> Value {
        let mut fan = ran(from, to, more);
        (fan["one"], fan["two"]) = (one, two);
        fan
    }

    fn views_of(state: &Value, events: &[Value], now: &str) -> (crate::track::Track, Timeline) {
        views_at("prime", DOCUMENT, state, events, now)
    }

    /// Both views of the level `host`.
    fn views_at(
        host: &str,
        document: &str,
        state: &Value,
        events: &[Value],
        now: &str,
    ) -> (crate::track::Track, Timeline) {
        let plan = crate::track::tests::plan_of(document);
        let mut model = crate::model::RunModel::new();
        for event in events {
            model.observe_event(&crate::observe::parse_event(event).unwrap());
        }
        let rendered = crate::render::build_folded(
            "main.yml",
            "watch",
            &plan,
            &mut model,
            Some(state),
            crate::model::ProcessState::Running,
            0.0,
            now,
            &[],
            true,
            &Default::default(),
        );
        let (track, timeline) = crate::rail::build_level_views(
            &rendered.unfolded_rows,
            &crate::model::flatten_state(state),
            &plan,
            &rendered.header,
            Some(state),
            &chrono::FixedOffset::east_opt(0).unwrap(),
            &model,
            now,
            host,
            true,
        );
        (track, timeline.unwrap())
    }

    fn timeline_of(state: &Value, now: &str) -> Timeline {
        views_of(state, &[], now).1
    }

    /// The marks of the phase `name`: when, and what they stand for.
    fn marks(timeline: &Timeline, name: &str) -> Vec<(f64, String)> {
        let phase = timeline.phases.iter().find(|p| p.name == name).unwrap();
        let text = |nth: usize| match &phase.hangers[nth] {
            Hanger::Failed { name, handled, .. } => format!("{name} failed, handled: {handled}"),
            hanger => hanger.words(),
        };
        phase.marks.iter().map(|&(s, nth)| (s, text(nth))).collect()
    }

    fn mark(at_s: f64, text: &str) -> (f64, String) {
        (at_s, text.to_string())
    }

    /// `fan` fails because `one` does, and the run goes on: one failure,
    /// `one`'s, and a handled one, in its bar too. `last` ends the run.
    #[test]
    fn a_failure_is_marked_at_the_step_and_is_handled_when_its_container_carries_on() {
        let failed = || json!({"error": "exit 1", "provider": "shell"});
        let state = run_of(json!({
            "fetch": ran(0, Some(1), json!({"provider": "shell"})),
            "fan": fan_of(1, Some(6), json!({"error": "exit 1"}),
                ran(1, Some(3), failed()), ran(1, Some(6), json!({"provider": "shell"}))),
            "last": ran(6, Some(8), failed()),
        }));
        let timeline = timeline_of(&state, &at(10));
        assert_eq!(
            marks(&timeline, "fan"),
            [mark(3.0, "one failed, handled: true")]
        );
        assert_eq!(
            marks(&timeline, "last"),
            [mark(8.0, "last failed, handled: false")]
        );
        let fan = timeline.phases.iter().find(|p| p.name == "fan").unwrap();
        let calls: Vec<_> = fan.calls.iter().map(|c| (&*c.name, c.status)).collect();
        assert_eq!(
            calls,
            [
                ("one", StatusKind::FailedHandled),
                ("two", StatusKind::Done)
            ]
        );
    }

    /// `note` and `gate` are no phases: they mark the one before them,
    /// `note` from its node alone. What has no name is marked in the
    /// phase that had started last by then, a running one too.
    #[test]
    fn reports_and_ifs_beside_a_phase_are_marked_in_it() {
        let mut note = ran(3, Some(3), json!({}));
        note["value"] = json!({"message": "low disk", "level": "warning", "data": null});
        let state = run_of(json!({
            "fetch": ran(0, Some(3), json!({"provider": "shell"})),
            "note": note,
            "gate": ran(4, Some(4), json!({"branch": "else"})),
            "fan": fan_of(6, None, json!({}),
                ran(6, None, json!({"provider": "shell"})), ran(6, None, json!({"provider": "shell"}))),
        }));
        let warned = |second: u32, message: &str| json!({"v": 1, "ts": at(second), "ev": "report", "path": "prime", "level": "warning", "message": message});
        let decided = json!({"v": 1, "ts": at(5), "ev": "decision", "path": "prime", "kind": "if", "mode": "cel", "branch": "else", "values": {}});
        let events = [warned(2, "early"), decided, warned(8, "late")];
        let (_, timeline) = views_of(&state, &events, &at(10));
        assert_eq!(
            marks(&timeline, "fetch"),
            [
                mark(2.0, "early"),
                mark(3.0, "low disk"),
                mark(4.0, "gate → else"),
                mark(5.0, "2>3 → else"),
            ]
        );
        assert_eq!(marks(&timeline, "fan"), [mark(8.0, "late")]);
    }

    /// `rounds` runs beside `other`: a loop over two files with `body`,
    /// its second pass running.
    fn rounds_of(loop_keys: &str, body: &str) -> String {
        let shell = |name: &str| {
            format!(
                "{{type: tool, name: {name}, provider: shell, params: {{command: \"true\", allowed_commands: [\"true\"]}}}}"
            )
        };
        let body = body
            .replace("SAVE", &shell("save"))
            .replace("CHECK", &shell("check"));
        format!(
            "name: main
interface: {{inputs: {{files: {{type: array, default: [a, b]}}}}}}
effects:
  - type: dynamic
    name: fan
    flow: tree
    effects:
      - {}
      - {{type: loop, name: rounds, each: {{in: input.files, as: file}}, {loop_keys}, body: [{body}]}}
",
            shell("other")
        )
    }

    /// Every call that has a row on the track, by path.
    fn track_calls(rows: &[crate::track::OpenRow]) -> Vec<(String, String)> {
        let mut out = Vec::new();
        for row in rows {
            if matches!(row.doing, crate::track::Doing::Call(..)) {
                out.push((row.path.clone(), row.name.clone()));
            }
            out.extend(track_calls(&row.children));
        }
        out.sort();
        out
    }

    #[test]
    fn a_call_has_one_name_on_the_track_and_the_timeline() {
        let shell = || json!({"provider": "shell"});
        let label = "label: \"{{file}}\"";
        let tree = "flow: tree";
        let (one, two) = ("SAVE", "SAVE, CHECK");
        let inner = "{type: dynamic, name: inner, flow: chain, effects: [SAVE]}";
        let inner_and_check = format!("{inner}, CHECK");
        let labelled_tree = format!("{tree}, {label}");
        for (keys, body, names) in [
            ("flow: chain", one, &["save"][..]),
            ("flow: chain", two, &["check", "save"]),
            (label, one, &["b"]),
            (label, two, &["b › check", "b › save"]),
            (label, inner, &["b"]),
            (label, &inner_and_check, &["b › check", "b › save"]),
            (tree, one, &["pass 2"]),
            (&labelled_tree, one, &["b"]),
        ] {
            let mut pass = json!({});
            let save = ran(4, body.contains("CHECK").then_some(6), shell());
            if body.contains("inner") {
                pass["inner"] = ran(4, body.contains("CHECK").then_some(6), json!({}));
                pass["inner"]["save"] = save;
            } else {
                pass["save"] = save;
            }
            if body.contains("CHECK") {
                pass["check"] = ran(6, None, shell());
            }
            let mut rounds = ran(0, None, json!({"progress": {"done": 1, "total": 2}}));
            if keys.contains("label") {
                rounds["meta"]["pass_labels"] = json!(["a", "b"]);
            }
            rounds["iter_1"] = pass;
            let mut fan = ran(0, None, json!({}));
            (fan["other"], fan["rounds"]) = (ran(0, None, shell()), rounds);
            let state = run_of(json!({"fan": fan}));
            let document = rounds_of(keys, body);
            let (track, timeline) = views_at("prime", &document, &state, &[], &at(10));

            let in_pass = |calls: Vec<(String, String)>| -> Vec<(String, String)> {
                let second = |path: &str| path.starts_with("prime.fan.rounds.iter_1.");
                calls.into_iter().filter(|(path, _)| second(path)).collect()
            };
            let on_track = in_pass(track_calls(&track.opened[0].rows));
            let calls = timeline.phases[0].calls.iter();
            let mut on_timeline =
                in_pass(calls.map(|c| (c.path.clone(), c.name.clone())).collect());
            on_timeline.sort();
            // A running lane has a row for its running call only.
            let mut shown: Vec<&str> = on_timeline.iter().map(|(_, name)| &**name).collect();
            shown.sort_unstable();
            assert_eq!(shown, names, "{keys}, {body}");
            assert!(!on_track.is_empty(), "{keys}, {body}");
            for call in &on_track {
                assert!(on_timeline.contains(call), "{call:?} in {on_timeline:?}");
            }
        }
    }

    /// The breadcrumb names the pass a level is, or is in: neither its
    /// calls nor its failures have that pass's label too, and it is no
    /// lane.
    #[test]
    fn inside_a_pass_its_label_is_in_front_of_nothing() {
        let shell = || json!({"provider": "shell"});
        let two = "{type: dynamic, name: two, flow: tree, effects: [SAVE, CHECK]}";
        let document = rounds_of("flow: tree, label: \"{{file}}\"", two);
        let mut pass = json!({"two": ran(0, None, json!({}))});
        pass["two"]["save"] = ran(0, None, shell());
        pass["two"]["check"] = ran(0, None, shell());
        let mut rounds = ran(0, None, json!({"pass_labels": ["a", "b"]}));
        rounds["iter_1"] = pass;
        let mut fan = ran(0, None, json!({}));
        fan["rounds"] = rounds;
        let state = run_of(json!({"fan": fan}));
        let lanes = |host: &str| -> Vec<Option<String>> {
            let (_, timeline) = views_at(host, &document, &state, &[], &at(10));
            let calls = timeline.phases[0].calls.iter();
            calls.map(|c| c.lane.clone()).collect()
        };
        let b = || Some("b".to_string());
        assert_eq!(lanes("prime"), [b(), b()]);
        assert_eq!(lanes("prime.fan.rounds.iter_1"), [None, None]);

        let document = rounds_of("label: \"{{file}}\"", "SAVE, CHECK");
        let mut rounds = ran(0, None, json!({"pass_labels": ["a", "b"]}));
        let failed = json!({"error": "exit 1", "error_handled": true, "provider": "shell"});
        rounds["iter_1"] = json!({"save": ran(0, Some(3), failed), "check": ran(3, None, shell())});
        let mut fan = ran(0, None, json!({}));
        fan["rounds"] = rounds;
        let state = run_of(json!({"fan": fan}));
        let texts = |host: &str| {
            let (track, timeline) = views_at(host, &document, &state, &[], &at(10));
            let words = timeline.phases[0].hangers[0].words();
            let rows = track_calls(&track.opened[0].rows);
            (words, rows.first().unwrap().1.clone())
        };
        let texts_at = |failed: &str, call: &str| (failed.to_string(), call.to_string());
        assert_eq!(texts("prime").0, "b › save failed");
        assert_eq!(
            texts("prime.fan.rounds.iter_1"),
            texts_at("save failed", "check")
        );
    }

    /// Worked out once for both.
    #[test]
    fn the_track_and_the_timeline_have_the_same_hangers() {
        let state = run_of(json!({
            "fetch": ran(0, Some(3), json!({"provider": "shell"})),
            "gate": ran(4, Some(4), json!({"branch": "else"})),
            "last": ran(6, None, json!({"provider": "shell"})),
        }));
        let (track, timeline) = views_of(&state, &[], &at(10));
        assert_eq!(track.phases[0].hangers.len(), 1);
        assert!(std::sync::Arc::ptr_eq(
            &track.phases[0].hangers,
            &timeline.phases[0].hangers
        ));
    }

    /// The run resumed at second 20: `fetch` is from before, and so are
    /// `one` and `gate`; `fan` goes on.
    #[test]
    fn what_a_resumed_run_has_from_before_is_not_on_its_scale() {
        let state = run_of(json!({
            "fetch": ran(0, Some(3), json!({"provider": "shell"})),
            "gate": ran(4, Some(4), json!({"branch": "else"})),
            "fan": fan_of(5, Some(26), json!({}),
                ran(5, Some(9), json!({"provider": "shell"})),
                ran(21, Some(26), json!({"provider": "shell"}))),
            "last": ran(26, None, json!({"provider": "shell"})),
        }));
        let resumed = json!({"v": 1, "ts": at(20), "ev": "run_start", "run_id": "r2"});
        let (_, timeline) = views_of(&state, &[resumed], &at(30));
        assert_eq!(timeline.length_s, 10.0);
        let phases: Vec<_> = timeline
            .phases
            .iter()
            .map(|p| (p.name.as_str(), p.time_s, p.span, p.at_once))
            .collect();
        let span = |start_s: f64, end_s: f64| Some(Span { start_s, end_s });
        assert_eq!(
            phases,
            [
                ("fetch", Some(3.0), None, 0),
                ("fan", Some(21.0), span(0.0, 6.0), 1),
                ("last", Some(4.0), span(6.0, 10.0), 1),
            ]
        );
        assert_eq!(marks(&timeline, "fetch"), []);
    }

    #[test]
    fn only_a_phase_whose_calls_overlapped_has_them_and_a_waiting_one_no_span() {
        let tool = |from: u32, to: Option<u32>| json!({"value": null, "meta": {"created_at": at(from), "completed_at": to.map(at), "provider": "shell"}});
        let state = json!({"prime": {
            "meta": {"created_at": at(0), "completed_at": null},
            "fetch": tool(0, Some(4)),
            "fan": {"value": null, "meta": {"created_at": at(4), "completed_at": null},
                "one": tool(5, None), "two": tool(4, Some(8))},
        }});
        let timeline = timeline_of(&state, &at(10));
        assert_eq!((timeline.length_s, timeline.run_ended), (10.0, false));
        let span = |start_s: f64, end_s: f64| Some(Span { start_s, end_s });
        let phases: Vec<_> = timeline
            .phases
            .iter()
            .map(|p| (p.name.as_str(), p.span, p.at_once, p.calls.len()))
            .collect();
        assert_eq!(
            phases,
            [
                ("fetch", span(0.0, 4.0), 1, 0),
                ("fan", span(4.0, 10.0), 2, 2),
                ("last", None, 0, 0),
            ]
        );
        let calls = &timeline.phases[1].calls;
        assert_eq!((calls[0].name.as_str(), calls[0].span.end_s), ("two", 8.0));
        assert_eq!((calls[1].name.as_str(), calls[1].span.end_s), ("one", 10.0));
        assert_eq!(calls[0].lane, None);
    }
}
