//! Runs' clock (`design/tui-design.md` §2.5, "The runs on one clock
//! (`t`)"): every run's phases and input against one axis of clock time.
//! Times are seconds since the epoch, so that runs can be compared.

use std::cell::Cell;

use crate::diff::parse_instant;
use crate::model::StatusKind;
use crate::phase::PhaseUsual;
use crate::questions::Paused;
use crate::spending::{Columns, InputSpan};
use crate::timeline::{Timeline, tick_step_s};
use crate::track::{Track, is_live};

/// `ts` in seconds since the epoch.
pub fn epoch_s(ts: &str) -> Option<f64> {
    Some(parse_instant(ts)?.timestamp_micros() as f64 / 1e6)
}

#[derive(Debug, Clone, PartialEq)]
pub struct ClockPhase {
    pub name: String,
    pub status: StatusKind,
    pub start_s: f64,
    /// Until when it has run: its end, or now. `None` while it is ahead.
    pub ran_until_s: Option<f64>,
    /// Its end, for a running phase or one ahead the usual one.
    pub end_s: f64,
}

/// One run on the clock.
#[derive(Debug, Clone, PartialEq)]
pub struct RunClock {
    pub start_s: f64,
    /// In the order they ran and will run.
    pub phases: Vec<ClockPhase>,
    /// In seconds from `start_s`.
    pub input: Vec<InputSpan>,
    /// From when to when it only waited for a person: as long as the
    /// last wait goes on, it has no end.
    pub waits: Vec<(f64, Option<f64>)>,
}

impl RunClock {
    /// A phase that did work in fewer than half of the last runs has no
    /// time ahead, as in the ETA, nor has one without a usual time. A
    /// phase a resumed run has from before its own start isn't drawn.
    pub(crate) fn new(
        start_s: f64,
        ended_s: Option<f64>,
        track: &Track,
        timeline: &Timeline,
        usual: &[PhaseUsual],
        input: Vec<InputSpan>,
        paused: &Paused,
    ) -> Self {
        let now_s = ended_s.unwrap_or(start_s + timeline.clock_length_s);
        let seconds = |ms: u64| ms as f64 / 1000.0;
        let waits = paused.spans.iter();
        let waits = waits.map(|(from, to)| (seconds(*from), to.map(seconds)));
        let waits: Vec<_> = waits.collect();
        let waited_from = |from_s: f64| -> f64 {
            let waits = waits.iter();
            let waits = waits.map(|(from, to)| to.unwrap_or(now_s) - from.max(from_s));
            waits.map(|waited_s| waited_s.max(0.0)).sum()
        };
        let usual_of = |name: &str| {
            let usual = usual.iter().find(|usual| usual.name == name)?;
            Some((usual.usual_s?, usual.usually_works()))
        };
        let mut phases = Vec::new();
        let mut ahead_from_s = now_s;
        for phase in &timeline.phases {
            let Some(span) = phase.clock_span else {
                continue;
            };
            if matches!(phase.status, StatusKind::Skipped) {
                continue;
            }
            let start_s = start_s + span.start_s;
            let ran_until_s = now_s.min(start_s - span.start_s + span.end_s);
            let mut end_s = ran_until_s;
            if is_live(phase.status) && ended_s.is_none() {
                if let Some((usual_s, _)) = usual_of(&phase.name) {
                    end_s = end_s.max(start_s + usual_s + waited_from(start_s));
                }
                ahead_from_s = ahead_from_s.max(end_s);
            }
            phases.push(ClockPhase {
                name: phase.name.clone(),
                status: phase.status,
                start_s,
                ran_until_s: Some(ran_until_s),
                end_s,
            });
        }
        let running = track.phases.iter().rposition(|phase| is_live(phase.status));
        let ahead = track.phases.iter().skip(running.map_or(0, |at| at + 1));
        for phase in ahead.filter(|phase| phase.time_s.is_none() && ended_s.is_none()) {
            if let Some((usual_s, true)) = usual_of(&phase.name) {
                let start_s = ahead_from_s;
                ahead_from_s += usual_s;
                phases.push(ClockPhase {
                    name: phase.name.clone(),
                    status: phase.status,
                    start_s,
                    ran_until_s: None,
                    end_s: ahead_from_s,
                });
            }
        }
        if let (Some(ended_s), Some(last)) = (ended_s, phases.last_mut()) {
            last.end_s = last.end_s.max(ended_s);
        }
        if let (true, Some(ended_s)) = (phases.is_empty(), ended_s) {
            // Its files are gone.
            phases.push(ClockPhase {
                name: String::new(),
                status: StatusKind::Done,
                start_s,
                ran_until_s: Some(ended_s),
                end_s: ended_s,
            });
        }
        RunClock {
            start_s,
            phases,
            input,
            waits,
        }
    }

    /// Of a run of which nothing is known but that it asks.
    pub(crate) fn unknown(start_s: f64, now_s: f64, asked_s: Option<f64>) -> Self {
        let whole = ClockPhase {
            name: String::new(),
            status: StatusKind::Asks,
            start_s,
            ran_until_s: Some(now_s),
            end_s: now_s,
        };
        RunClock {
            start_s,
            phases: vec![whole],
            input: Vec::new(),
            waits: asked_s.map(|from_s| (from_s, None)).into_iter().collect(),
        }
    }

    pub fn end_s(&self) -> f64 {
        let ends = self.phases.iter().map(|phase| phase.end_s);
        ends.fold(self.start_s, f64::max)
    }

    /// The cells of each phase that has one to itself. A phase leaves
    /// the cell the next one starts in to it, and the last keeps the one
    /// it ends in. A running phase reaches the Now line, which can be
    /// past what its run was last read at, and what is ahead starts
    /// after it.
    pub fn pieces(&self, grid: &Grid, now: Option<i64>) -> Vec<Piece> {
        let mut pieces: Vec<Piece> = Vec::new();
        for (nth, phase) in self.phases.iter().enumerate() {
            let mut from = grid.cell(phase.start_s);
            let mut to = grid.cell(phase.end_s);
            if nth + 1 < self.phases.len() {
                to -= 1;
            }
            match now {
                Some(now) if phase.ran_until_s.is_none() => from = from.max(now + 1),
                Some(now) if is_live(phase.status) => to = to.max(now),
                _ => {}
            }
            to = to.max(from);
            while pieces.last().is_some_and(|last| last.from >= from) {
                pieces.pop();
            }
            if let Some(last) = pieces.last_mut() {
                last.to = last.to.min(from - 1);
            }
            let phase = nth;
            pieces.push(Piece { phase, from, to });
        }
        pieces
    }
}

/// A phase's first and last cell on a [`Grid`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Piece {
    /// Its place in [`RunClock::phases`].
    pub phase: usize,
    pub from: i64,
    pub to: i64,
}

/// The part of the axis on the screen.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Grid {
    pub from_s: f64,
    pub cell_s: f64,
    pub width: usize,
}

impl Grid {
    /// The cell of a time, which may be left or right of the grid.
    pub fn cell(&self, at_s: f64) -> i64 {
        // A time on a cell's own start is in it, rounding aside.
        ((at_s - self.from_s) / self.cell_s + 1e-5).floor() as i64
    }

    pub fn time_s(&self, cell: usize) -> f64 {
        self.from_s + cell as f64 * self.cell_s
    }

    /// Each tick's cell and time, on whole steps of the local clock,
    /// which is `ahead_of_utc_s` of a time ahead of UTC then.
    pub fn ticks(&self, ahead_of_utc_s: impl Fn(f64) -> f64) -> Vec<(usize, f64)> {
        let step_s = tick_step_s(self.cell_s) as f64;
        let mut ahead_s = ahead_of_utc_s(self.from_s);
        let first = ((self.from_s + ahead_s) / step_s - 1e-6).ceil();
        let mut ticks: Vec<(usize, f64)> = Vec::new();
        for local_s in (0..).map(|n| (first + f64::from(n)) * step_s) {
            // The clock can go forward or back between two ticks.
            ahead_s = ahead_of_utc_s(local_s - ahead_s);
            let at_s = local_s - ahead_s;
            let cell = self.cell(at_s);
            if cell >= self.width as i64 {
                break;
            }
            if ticks.last().is_none_or(|(_, last_s)| at_s > *last_s) {
                ticks.push((cell.max(0) as usize, at_s));
            }
        }
        ticks
    }

    /// The input of `runs` together in each cell, as a rate per minute.
    pub fn input<'a>(&self, runs: impl Iterator<Item = &'a RunClock>) -> Columns {
        let mut columns = Columns::new(self.cell_s, self.width);
        for run in runs {
            for span in &run.input {
                let from_s = run.start_s - self.from_s + span.start_s;
                columns.add(from_s, from_s + span.end_s - span.start_s, span);
            }
        }
        columns
    }
}

/// How far a run reaches: its end, and the length of what stands after
/// it (`17:50:22`, `ok`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Reach {
    pub end_s: f64,
    pub label: usize,
}

/// The cell what stands after a run's last cell starts in: past the Now
/// line when it would lie under it.
pub fn label_cell(last: i64, len: usize, now: Option<i64>) -> i64 {
    let from = last + 2;
    match now {
        Some(now) if now >= last && now < from + len as i64 => now + 2,
        _ => from,
    }
}

const CELL_STEPS_S: [f64; 23] = [
    0.1, 0.2, 0.5, 1.0, 2.0, 3.0, 4.0, 5.0, 10.0, 15.0, 20.0, 30.0, 60.0, 120.0, 180.0, 240.0,
    300.0, 600.0, 900.0, 1200.0, 1800.0, 3600.0, 7200.0,
];

/// The times a column can stand for, the smallest first.
fn cell_steps() -> impl Iterator<Item = f64> {
    let doubled = (1..30).map(|n| 7200.0 * f64::from(1 << n));
    CELL_STEPS_S.into_iter().chain(doubled)
}

/// The whole axis: from the first start to the last end.
#[derive(Debug, Clone, PartialEq)]
pub struct Axis {
    pub first_s: f64,
    pub reaches: Vec<Reach>,
    pub now_s: Option<f64>,
}

impl Axis {
    fn whole(&self, cell_s: f64, width: usize) -> Grid {
        Grid {
            from_s: (self.first_s / cell_s + 1e-6).floor() * cell_s,
            cell_s,
            width,
        }
    }

    /// How many cells it takes, what stands after the runs included.
    fn cells(&self, grid: &Grid) -> usize {
        let now = self.now_s.map(|now_s| grid.cell(now_s));
        let end = |reach: &Reach| {
            label_cell(grid.cell(reach.end_s), reach.label, now) + reach.label as i64
        };
        let ends = self.reaches.iter().map(end);
        ends.chain(now.map(|now| now + 1)).max().unwrap_or(1).max(1) as usize
    }

    /// The smallest time per column at which it fits.
    fn fitting(&self, width: usize) -> f64 {
        let fits = |cell_s: &f64| self.cells(&self.whole(*cell_s, width)) <= width;
        cell_steps()
            .find(fits)
            .unwrap_or(f64::from(1 << 29) * 7200.0)
    }
}

/// The top of an input chart: the smallest of 1, 2, 4, 6 and 8 times a
/// power of ten that holds `rate`.
pub fn round_top(rate: f64) -> f64 {
    let decades = std::iter::successors(Some(1.0), |decade| Some(decade * 10.0));
    let mut tops = decades.flat_map(|decade| [1.0, 2.0, 4.0, 6.0, 8.0].map(|step| step * decade));
    tops.find(|top| *top >= rate).unwrap_or(rate)
}

/// Which part of the axis is shown, as `+/-` and `←→` leave it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Window {
    /// `None` shows the whole axis.
    cell_s: Option<f64>,
    /// Where it was scrolled to. `None` keeps now in view.
    from_s: Option<f64>,
    drawn: Cell<Option<Drawn>>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Drawn {
    grid: Grid,
    fitting_s: f64,
    /// The first and the last place it can be scrolled to.
    first_s: f64,
    last_s: f64,
}

impl Window {
    /// The part of `axis` to draw over `width` cells.
    pub fn grid(&self, axis: &Axis, width: usize) -> Grid {
        let width = width.max(1);
        let fitting_s = axis.fitting(width);
        let cell_s = self.cell_s.filter(|cell_s| *cell_s < fitting_s);
        let mut grid = axis.whole(cell_s.unwrap_or(fitting_s), width);
        let first_s = grid.from_s;
        let past = axis.cells(&grid).saturating_sub(width);
        let last_s = first_s + past as f64 * grid.cell_s;
        let ahead = (width * 2 / 3) as f64 * grid.cell_s;
        let from_s = match (self.from_s, axis.now_s) {
            (Some(from_s), _) => from_s,
            (None, Some(now_s)) => now_s - ahead,
            (None, None) => last_s,
        };
        let cells = ((from_s.clamp(first_s, last_s) - first_s) / grid.cell_s + 1e-6).floor();
        grid.from_s = first_s + cells * grid.cell_s;
        self.drawn.set(Some(Drawn {
            grid,
            fitting_s,
            first_s,
            last_s,
        }));
        grid
    }

    /// An eighth of the screen to the right, or to the left.
    pub fn scroll(&mut self, right: bool) {
        let Some(drawn) = self.drawn.get() else {
            return;
        };
        if drawn.first_s >= drawn.last_s {
            return;
        }
        let by_s = (drawn.grid.width / 8).max(1) as f64 * drawn.grid.cell_s;
        let to_s = drawn.grid.from_s + if right { by_s } else { -by_s };
        self.move_to(to_s, drawn.grid.cell_s, drawn);
    }

    fn move_to(&mut self, from_s: f64, cell_s: f64, drawn: Drawn) {
        let from_s = from_s.clamp(drawn.first_s, drawn.last_s.max(drawn.first_s));
        self.from_s = Some(from_s);
        // A second key can come before the next draw.
        let grid = Grid {
            from_s,
            cell_s,
            ..drawn.grid
        };
        self.drawn.set(Some(Drawn { grid, ..drawn }));
    }

    /// One step closer, or back towards the whole axis. The middle of
    /// the screen stays, once it was scrolled.
    pub fn zoom(&mut self, closer: bool) {
        let Some(drawn) = self.drawn.get() else {
            return;
        };
        let cell_s = drawn.grid.cell_s;
        let next = if closer {
            cell_steps().take_while(|step| *step < cell_s).last()
        } else {
            cell_steps().find(|step| *step > cell_s)
        };
        let Some(next) = next else { return };
        if next >= drawn.fitting_s {
            self.cell_s = None;
            self.from_s = None;
            let grid = Grid {
                from_s: drawn.first_s,
                cell_s: drawn.fitting_s,
                ..drawn.grid
            };
            self.drawn.set(Some(Drawn { grid, ..drawn }));
            return;
        }
        self.cell_s = Some(next);
        let half = drawn.grid.width as f64 / 2.0;
        let from_s = drawn.grid.from_s + half * (cell_s - next);
        // Closer in, the last place to scroll to is further on.
        let end_s = drawn.last_s + drawn.grid.width as f64 * cell_s;
        let drawn = Drawn {
            last_s: end_s - drawn.grid.width as f64 * next,
            ..drawn
        };
        if self.from_s.is_some() {
            self.move_to(from_s, next, drawn);
        } else {
            let grid = Grid {
                cell_s: next,
                from_s,
                ..drawn.grid
            };
            self.drawn.set(Some(Drawn { grid, ..drawn }));
        }
    }
}

/// The rows a run takes: whether it goes on, and has a row for its
/// handled failures.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LaneRows {
    pub running: bool,
    pub handled: bool,
}

/// What of the clock is drawn at a height.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fold {
    /// The height of the chart of all runs; 0 leaves its heading alone.
    pub chart: usize,
    /// A blank row after each run.
    pub spaced: bool,
    /// The rows of each run shown.
    pub rows: Vec<usize>,
    /// The first run shown.
    pub from: usize,
    /// The runs not shown.
    pub more: usize,
}

/// A run's rows whole: its lane and two rows of input, and its handled
/// failures.
const WHOLE_ROWS: usize = 3;
/// The rows below the chart of all runs: its axis and the times.
const AXIS_ROWS: usize = 2;
const CHART_ROWS_MIN: usize = 4;

/// What fits in `height` rows below the axis' heads, the heading of the
/// chart of all runs included. The chart gives way first, down to
/// `CHART_ROWS_MIN`, which it keeps while the blank rows between the runs
/// go, then the rest of the chart, then a running run's input into one
/// row, the finished runs to their head rows, and last whole runs, from
/// the end but for the selected one.
pub fn fold(runs: &[LaneRows], selected: usize, height: usize) -> Fold {
    let room = height.saturating_sub(1);
    let whole: Vec<usize> = runs
        .iter()
        .map(|run| WHOLE_ROWS + usize::from(run.handled))
        .collect();
    let taken: usize = whole.iter().sum();
    let fits = |rows: Vec<usize>, spaced: bool, chart: usize| Fold {
        chart,
        spaced,
        rows,
        from: 0,
        more: 0,
    };
    for spaced in [true, false] {
        let lanes = taken + if spaced { runs.len() } else { 0 };
        let chart = room.saturating_sub(lanes + AXIS_ROWS) / 4 * 4;
        if chart >= CHART_ROWS_MIN {
            let chart = if spaced { chart } else { CHART_ROWS_MIN };
            return fits(whole, spaced, chart);
        }
    }
    if taken <= room {
        return fits(whole, false, 0);
    }
    let folded = |finished_too: bool| -> Vec<usize> {
        let rows = runs.iter().zip(&whole);
        rows.map(|(run, whole)| match run.running {
            true => 2,
            false if finished_too => 1,
            false => *whole,
        })
        .collect()
    };
    for finished_too in [false, true] {
        let rows = folded(finished_too);
        if rows.iter().sum::<usize>() <= room {
            return fits(rows, false, 0);
        }
    }
    let rows = folded(true);
    let room = room.saturating_sub(1);
    let selected = selected.min(rows.len().saturating_sub(1));
    let mut from = 0;
    while from < selected && rows[from..=selected].iter().sum::<usize>() > room {
        from += 1;
    }
    let mut used = 0;
    let shown: Vec<usize> = rows[from..]
        .iter()
        .copied()
        .take_while(|rows| {
            used += rows;
            used <= room
        })
        .collect();
    Fold {
        more: rows.len() - shown.len(),
        from,
        rows: shown,
        chart: 0,
        spaced: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::RowKind;
    use crate::timeline::{Span, TimelinePhase};
    use crate::track::Phase;

    /// A phase of a run: its status, how long it has run, and from when to
    /// when on the run's own time.
    struct Ran(&'static str, StatusKind, Option<f64>, Option<(f64, f64)>);

    fn usual(name: &str, usual_s: f64, worked_runs: usize) -> PhaseUsual {
        PhaseUsual {
            name: name.to_string(),
            usual_s: Some(usual_s),
            range_s: None,
            usual_tokens: None,
            usual_cost_usd: None,
            worked_runs,
            runs: 10,
        }
    }

    /// The clock of a run that started at 1000 s and is, or was, `length_s`
    /// long.
    fn run_clock(length_s: f64, ended: bool, phases: &[Ran], usual: &[PhaseUsual]) -> RunClock {
        let track = Track {
            phases: phases
                .iter()
                .map(|Ran(name, status, time_s, _)| Phase {
                    path: format!("prime.{name}"),
                    name: name.to_string(),
                    kind: RowKind::Tool,
                    status: *status,
                    time_s: *time_s,
                    tokens: None,
                    usual: None,
                    description: None,
                    hangers: Vec::new().into(),
                })
                .collect(),
            ..Track::default()
        };
        let on_timeline = phases.iter().map(|Ran(name, status, time_s, span)| {
            let span = span.map(|(start_s, end_s)| Span { start_s, end_s });
            TimelinePhase {
                path: format!("prime.{name}"),
                name: name.to_string(),
                status: *status,
                time_s: *time_s,
                span,
                clock_span: span,
                hangers: Vec::new().into(),
                marks: Vec::new(),
                at_once: 1,
                calls: Vec::new(),
            }
        });
        let timeline = Timeline::new(length_s, ended, on_timeline.collect());
        let ended_s = ended.then_some(1000.0 + length_s);
        let input = Vec::new();
        let paused = Paused::default();
        RunClock::new(1000.0, ended_s, &track, &timeline, usual, input, &paused)
    }

    /// `build` has run for 10 s and `check` for 5 s, 15 s into the run.
    fn checking() -> RunClock {
        run_clock(
            15.0,
            false,
            &[
                Ran("build", StatusKind::Done, Some(10.0), Some((0.0, 10.0))),
                Ran("check", StatusKind::Running, Some(5.0), Some((10.0, 15.0))),
                Ran("fix", StatusKind::Pending, None, None),
                Ran("verify", StatusKind::Pending, None, None),
                Ran("ship", StatusKind::Pending, None, None),
            ],
            &[
                usual("build", 12.0, 10),
                usual("check", 24.0, 10),
                usual("fix", 17.0, 4),
                usual("verify", 30.0, 5),
            ],
        )
    }

    /// Each phase's name, start, how far it has run, and end.
    fn times(clock: &RunClock) -> Vec<(&str, f64, Option<f64>, f64)> {
        let phases = clock.phases.iter();
        phases
            .map(|phase| {
                let name = phase.name.as_str();
                (name, phase.start_s, phase.ran_until_s, phase.end_s)
            })
            .collect()
    }

    /// Two seconds a column from the start of [`run_clock`]'s run.
    const GRID: Grid = Grid {
        from_s: 1000.0,
        cell_s: 2.0,
        width: 60,
    };

    /// Each piece's phase, first and last cell.
    fn cells(clock: &RunClock, now_s: Option<f64>) -> Vec<(&str, i64, i64)> {
        let pieces = clock.pieces(&GRID, now_s.map(|now_s| GRID.cell(now_s)));
        let cells = pieces.into_iter().map(|piece| {
            let name = clock.phases[piece.phase].name.as_str();
            (name, piece.from, piece.to)
        });
        cells.collect()
    }

    #[test]
    fn the_running_phase_ends_and_the_next_ones_follow_at_their_usual_times() {
        let clock = checking();
        assert_eq!(
            times(&clock)[..2],
            [
                ("build", 1000.0, Some(1010.0), 1010.0),
                ("check", 1010.0, Some(1015.0), 1034.0),
            ]
        );
        assert_eq!(times(&clock)[2], ("verify", 1034.0, None, 1064.0));
        assert_eq!(clock.end_s(), 1064.0);
    }

    #[test]
    fn a_phase_that_worked_in_fewer_than_half_of_the_runs_or_has_no_usual_time_is_left_out() {
        let clock = checking();
        let names: Vec<&str> = times(&clock).iter().map(|phase| phase.0).collect();
        // `verify` worked in just half of them; `ship` has no usual time.
        assert_eq!(names, ["build", "check", "verify"]);
    }

    #[test]
    fn a_phase_past_its_usual_time_ends_at_now_and_so_the_next_starts_there() {
        let phases = [
            Ran("check", StatusKind::Running, Some(40.0), Some((0.0, 40.0))),
            Ran("verify", StatusKind::Pending, None, None),
        ];
        let usual = [usual("check", 24.0, 10), usual("verify", 30.0, 10)];
        assert_eq!(
            times(&run_clock(40.0, false, &phases, &usual)),
            [
                ("check", 1000.0, Some(1040.0), 1040.0),
                ("verify", 1040.0, None, 1070.0),
            ]
        );
    }

    #[test]
    fn an_ended_run_has_nothing_ahead_and_no_skipped_phase_and_reaches_its_end() {
        let phases = [
            Ran("build", StatusKind::Done, Some(10.0), Some((0.0, 10.0))),
            Ran("fix", StatusKind::Skipped, Some(0.0), Some((10.0, 10.0))),
            Ran("check", StatusKind::Failed, Some(8.0), Some((10.0, 18.0))),
            Ran("verify", StatusKind::Pending, None, None),
        ];
        let usual = [usual("check", 24.0, 10), usual("verify", 30.0, 10)];
        assert_eq!(
            times(&run_clock(20.0, true, &phases, &usual)),
            [
                ("build", 1000.0, Some(1010.0), 1010.0),
                ("check", 1010.0, Some(1018.0), 1020.0),
            ]
        );
    }

    #[test]
    fn a_run_whose_files_are_gone_is_one_phase_without_a_name() {
        let clock = run_clock(20.0, true, &[], &[]);
        assert_eq!(times(&clock), [("", 1000.0, Some(1020.0), 1020.0)]);
    }

    #[test]
    fn a_resumed_run_has_no_phase_from_before_its_own_start() {
        // `build` ran in the run this one resumes.
        let resumed = |check: Ran| {
            let build = Ran("build", StatusKind::Done, Some(10.0), None);
            let verify = Ran("verify", StatusKind::Pending, None, None);
            let usual = [
                usual("build", 12.0, 10),
                usual("check", 24.0, 10),
                usual("verify", 30.0, 10),
            ];
            run_clock(5.0, false, &[build, check, verify], &usual)
        };
        let clock = resumed(Ran(
            "check",
            StatusKind::Running,
            Some(5.0),
            Some((0.0, 5.0)),
        ));
        assert_eq!(
            times(&clock),
            [
                ("check", 1000.0, Some(1005.0), 1024.0),
                ("verify", 1024.0, None, 1054.0),
            ]
        );
        // Nor is it ahead while none runs yet.
        let clock = resumed(Ran("check", StatusKind::Pending, None, None));
        assert_eq!(
            times(&clock),
            [
                ("check", 1005.0, None, 1029.0),
                ("verify", 1029.0, None, 1059.0),
            ]
        );
    }

    #[test]
    fn a_phase_leaves_the_cell_the_next_one_starts_in_to_it() {
        let clock = checking();
        assert_eq!(
            cells(&clock, Some(1015.0)),
            [("build", 0, 4), ("check", 5, 16), ("verify", 17, 32)]
        );
    }

    #[test]
    fn a_running_phase_reaches_the_now_line_past_what_its_run_was_read_at() {
        let clock = checking();
        // Read at 1015 s, drawn at 1050 s: what is ahead starts after it.
        assert_eq!(
            cells(&clock, Some(1050.0)),
            [("build", 0, 4), ("check", 5, 25), ("verify", 26, 32)]
        );
        // The last phase has the cell the usual time ends in as well.
        let phases = [Ran(
            "check",
            StatusKind::Running,
            Some(5.0),
            Some((0.0, 5.0)),
        )];
        let alone = run_clock(5.0, false, &phases, &[]);
        assert_eq!(cells(&alone, Some(1005.0)), [("check", 0, 2)]);
        assert_eq!(cells(&alone, Some(1009.0)), [("check", 0, 4)]);
    }

    #[test]
    fn an_ended_run_stays_as_long_as_it_was_while_others_run() {
        let phases = [Ran("check", StatusKind::Done, Some(8.0), Some((0.0, 8.0)))];
        let clock = run_clock(8.0, true, &phases, &[]);
        assert_eq!(cells(&clock, Some(1050.0)), [("check", 0, 4)]);
        assert_eq!(cells(&clock, None), [("check", 0, 4)]);
    }

    #[test]
    fn of_phases_that_start_in_one_cell_the_last_is_drawn() {
        let phases = [
            Ran("plan", StatusKind::Done, Some(0.4), Some((0.0, 0.4))),
            Ran("prepare", StatusKind::Done, Some(0.4), Some((0.4, 0.8))),
            Ran("build", StatusKind::Done, Some(9.2), Some((0.8, 10.0))),
        ];
        let clock = run_clock(10.0, true, &phases, &[]);
        assert_eq!(cells(&clock, None), [("build", 0, 5)]);
    }

    #[test]
    fn the_ticks_are_on_whole_steps_at_least_twelve_columns_apart() {
        // 12 columns of 2 s are 24 s, so every 30 s.
        let ticks = [(10, 1020.0), (25, 1050.0), (40, 1080.0), (55, 1110.0)];
        assert_eq!(GRID.ticks(|_| 0.0), ticks);
    }

    #[test]
    fn the_ticks_are_whole_hours_of_the_local_clock() {
        let grid = Grid {
            from_s: 0.0,
            cell_s: 300.0,
            width: 30,
        };
        let utc = [(0, 0.0), (12, 3600.0), (24, 7200.0)];
        assert_eq!(grid.ticks(|_| 0.0), utc);
        // 05:30 ahead of UTC.
        assert_eq!(grid.ticks(|_| 19800.0), [(6, 1800.0), (18, 5400.0)]);
    }

    #[test]
    fn a_day_still_starts_on_a_tick_after_the_clock_went_forward_or_back() {
        const HOUR_S: f64 = 3600.0;
        let grid = Grid {
            from_s: 0.0,
            cell_s: HOUR_S,
            width: 80,
        };
        let days = |ahead_of_utc_s: &dyn Fn(f64) -> f64| {
            let ticks = grid.ticks(ahead_of_utc_s);
            let of_day = |(_, at_s): (usize, f64)| at_s / HOUR_S;
            ticks.into_iter().map(of_day).collect::<Vec<f64>>()
        };
        assert_eq!(days(&|_| 0.0), [0.0, 12.0, 24.0, 36.0, 48.0, 60.0, 72.0]);
        // From an hour ahead of UTC to none, at 02:00 on the second day.
        let back = |at_s: f64| if at_s < 25.0 * HOUR_S { HOUR_S } else { 0.0 };
        assert_eq!(days(&back), [11.0, 23.0, 36.0, 48.0, 60.0, 72.0]);
        let forward = |at_s: f64| if at_s < 25.0 * HOUR_S { 0.0 } else { HOUR_S };
        assert_eq!(days(&forward), [0.0, 12.0, 24.0, 35.0, 47.0, 59.0, 71.0]);
    }

    #[test]
    fn the_input_of_all_runs_adds_up_in_the_columns_they_share() {
        let run = |start_s: f64, length_s: f64, new: f64, cached: f64| RunClock {
            start_s,
            phases: Vec::new(),
            waits: Vec::new(),
            input: vec![InputSpan {
                start_s: 0.0,
                end_s: length_s,
                new,
                cached,
            }],
        };
        let runs = [run(1000.0, 4.0, 100.0, 0.0), run(1002.0, 2.0, 50.0, 10.0)];
        let columns = Grid { width: 3, ..GRID }.input(runs.iter());
        let rounded = |rates: &[f64]| rates.iter().map(|r| r.round()).collect::<Vec<_>>();
        assert_eq!(rounded(&columns.new), [1500.0, 3000.0, 0.0]);
        assert_eq!(rounded(&columns.cached), [0.0, 300.0, 0.0]);
    }

    #[test]
    fn the_top_of_a_chart_is_the_next_round_rate() {
        let tops = [0.5, 100.0, 101.0, 401.0, 601.0, 801.0, 4.1e6].map(round_top);
        assert_eq!(tops, [1.0, 100.0, 200.0, 600.0, 800.0, 1000.0, 6e6]);
    }

    #[test]
    fn what_stands_after_a_lane_moves_right_of_the_now_line() {
        assert_eq!(label_cell(65, 8, None), 67);
        assert_eq!(label_cell(65, 8, Some(60)), 67);
        assert_eq!(label_cell(65, 8, Some(65)), 67);
        assert_eq!(label_cell(65, 8, Some(70)), 72);
        assert_eq!(label_cell(65, 8, Some(74)), 76);
        assert_eq!(label_cell(65, 8, Some(75)), 67);
    }

    /// From 1000.3 s to `now_s` and 30 s on, with an ETA after it.
    fn axis(now_s: f64) -> Axis {
        Axis {
            first_s: 1000.3,
            reaches: vec![Reach {
                end_s: now_s + 30.0,
                label: 8,
            }],
            now_s: Some(now_s),
        }
    }

    const WIDTH: usize = 100;

    /// The first time shown and the time per column.
    fn shown(window: &Window, axis: &Axis) -> (f64, f64) {
        let grid = window.grid(axis, WIDTH);
        (grid.from_s, grid.cell_s)
    }

    #[test]
    fn the_axis_is_whole_from_the_first_start_to_what_stands_after_the_last_end() {
        let window = Window::default();
        assert_eq!(shown(&window, &axis(1100.0)), (1000.0, 2.0));
        // 100 columns hold 90 s, the space after them and the ETA, and no
        // second more.
        assert_eq!(shown(&window, &axis(1060.0)), (1000.0, 1.0));
        assert_eq!(shown(&window, &axis(1061.0)), (1000.0, 2.0));
    }

    #[test]
    fn a_whole_axis_does_not_scroll_and_a_key_before_the_first_draw_does_nothing() {
        let mut window = Window::default();
        window.scroll(true);
        window.zoom(true);
        assert_eq!(window, Window::default());
        let axis = axis(1100.0);
        let whole = shown(&window, &axis);
        window.scroll(true);
        window.scroll(false);
        window.zoom(false);
        assert_eq!(shown(&window, &axis), whole);
    }

    #[test]
    fn closer_in_now_stays_two_thirds_across_until_it_is_scrolled() {
        let mut window = Window::default();
        shown(&window, &axis(1100.0));
        window.zoom(true);
        assert_eq!(shown(&window, &axis(1100.0)), (1034.0, 1.0));
        assert_eq!(shown(&window, &axis(1110.0)), (1044.0, 1.0));
        window.scroll(false);
        assert_eq!(shown(&window, &axis(1110.0)), (1032.0, 1.0));
        assert_eq!(shown(&window, &axis(1120.0)), (1032.0, 1.0));
    }

    #[test]
    fn scrolling_goes_an_eighth_of_the_screen_and_stops_at_both_ends() {
        let axis = axis(1100.0);
        let mut window = Window::default();
        shown(&window, &axis);
        window.zoom(true);
        shown(&window, &axis);
        window.scroll(true);
        // The ETA's last column is the screen's.
        assert_eq!(shown(&window, &axis), (1040.0, 1.0));
        window.scroll(false);
        assert_eq!(shown(&window, &axis), (1028.0, 1.0));
        // Several keys between two draws.
        (0..5).for_each(|_| window.scroll(false));
        assert_eq!(shown(&window, &axis), (1000.0, 1.0));
    }

    #[test]
    fn zooming_a_scrolled_clock_keeps_its_middle_and_ends_at_the_whole_axis() {
        let axis = axis(1100.0);
        let mut window = Window::default();
        shown(&window, &axis);
        window.zoom(true);
        shown(&window, &axis);
        window.scroll(true);
        window.scroll(false);
        assert_eq!(shown(&window, &axis), (1028.0, 1.0));
        window.zoom(true);
        assert_eq!(shown(&window, &axis), (1053.0, 0.5));
        window.zoom(false);
        assert_eq!(shown(&window, &axis), (1028.0, 1.0));
        window.zoom(false);
        assert_eq!(shown(&window, &axis), (1000.0, 2.0));
        // And it follows now again.
        window.zoom(true);
        assert_eq!(shown(&window, &axis), (1034.0, 1.0));
    }

    const RUNNING: LaneRows = LaneRows {
        running: true,
        handled: false,
    };
    const FINISHED: LaneRows = LaneRows {
        running: false,
        handled: false,
    };
    const HANDLED: LaneRows = LaneRows {
        running: false,
        handled: true,
    };

    /// Two runs going and two finished, one with a handled failure: 13 rows
    /// whole.
    const FOUR: [LaneRows; 4] = [RUNNING, RUNNING, FINISHED, HANDLED];

    #[test]
    fn the_chart_of_all_runs_gives_way_first_then_the_blank_rows() {
        let whole = |spaced: bool, chart: usize| Fold {
            chart,
            spaced,
            rows: vec![3, 3, 3, 4],
            from: 0,
            more: 0,
        };
        assert_eq!(fold(&FOUR, 0, 40), whole(true, 20));
        assert_eq!(fold(&FOUR, 0, 39), whole(true, 16));
        assert_eq!(fold(&FOUR, 0, 24), whole(true, 4));
        assert_eq!(fold(&FOUR, 0, 23), whole(false, 4));
        assert_eq!(fold(&FOUR, 0, 20), whole(false, 4));
        assert_eq!(fold(&FOUR, 0, 19), whole(false, 0));
        assert_eq!(fold(&FOUR, 0, 14), whole(false, 0));
    }

    #[test]
    fn the_chart_does_not_grow_with_the_rows_the_blank_ones_leave() {
        let ten = [RUNNING; 10];
        let drawn = |height| {
            let fold = fold(&ten, 0, height);
            (fold.spaced, fold.chart)
        };
        assert_eq!(drawn(51), (true, 8));
        assert_eq!(drawn(47), (true, 4));
        assert_eq!(drawn(46), (false, 4));
        assert_eq!(drawn(37), (false, 4));
        assert_eq!(drawn(36), (false, 0));
        let charts: Vec<usize> = (0..100).map(|height| drawn(height).1).collect();
        assert!(charts.is_sorted(), "{charts:?}");
    }

    #[test]
    fn running_runs_fold_to_one_row_of_input_then_finished_ones_to_their_head_row() {
        let folded = |rows: [usize; 4]| Fold {
            chart: 0,
            spaced: false,
            rows: rows.to_vec(),
            from: 0,
            more: 0,
        };
        assert_eq!(fold(&FOUR, 0, 13), folded([2, 2, 3, 4]));
        assert_eq!(fold(&FOUR, 0, 12), folded([2, 2, 3, 4]));
        assert_eq!(fold(&FOUR, 0, 11), folded([2, 2, 1, 1]));
        assert_eq!(fold(&FOUR, 0, 7), folded([2, 2, 1, 1]));
    }

    #[test]
    fn whole_runs_go_last_from_the_end_but_for_the_selected_one() {
        let folded = |from: usize, rows: &[usize], more: usize| Fold {
            chart: 0,
            spaced: false,
            rows: rows.to_vec(),
            from,
            more,
        };
        assert_eq!(fold(&FOUR, 0, 6), folded(0, &[2, 2], 2));
        assert_eq!(fold(&FOUR, 1, 6), folded(0, &[2, 2], 2));
        assert_eq!(fold(&FOUR, 3, 6), folded(1, &[2, 1, 1], 1));
    }

    #[test]
    fn of_twenty_runs_the_selected_one_is_always_in_view_and_none_is_past_the_pane() {
        let runs: Vec<LaneRows> = (0..20)
            .map(|nth| [RUNNING, FINISHED, HANDLED][nth * 3 / 20])
            .collect();
        for height in 4..90 {
            for selected in 0..runs.len() {
                let folded = fold(&runs, selected, height);
                let last = folded.from + folded.rows.len();
                assert!(
                    (folded.from..last).contains(&selected),
                    "{selected} at {height} rows: {folded:?}"
                );
                assert_eq!(folded.more, runs.len() - folded.rows.len());
                let blank = if folded.spaced { runs.len() } else { 0 };
                let chart = match folded.chart {
                    0 => 0,
                    rows => rows + AXIS_ROWS,
                };
                let more = usize::from(folded.more > 0);
                let heading = 1;
                let taken = folded.rows.iter().sum::<usize>() + blank + more + heading + chart;
                assert!(taken <= height, "{taken} of {height} rows: {folded:?}");
            }
        }
    }
}
