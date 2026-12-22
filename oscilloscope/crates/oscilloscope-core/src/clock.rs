//! Runs' clock (`design/tui-design.md` §2.5, "The runs on one clock
//! (`t`)"): every run's phases and input against one axis of clock time.
//! Times are seconds since the epoch, so that runs can be compared.

use std::cell::Cell;

use crate::diff::parse_instant;
use crate::model::StatusKind;
use crate::phase::PhaseUsual;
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
    ) -> Self {
        let now_s = ended_s.unwrap_or(start_s + timeline.length_s);
        let usual_of = |name: &str| {
            let usual = usual.iter().find(|usual| usual.name == name)?;
            Some((usual.usual_s?, usual.usually_works()))
        };
        let mut phases = Vec::new();
        let mut ahead_from_s = now_s;
        for phase in &timeline.phases {
            let Some(span) = phase.span else { continue };
            if matches!(phase.status, StatusKind::Skipped) {
                continue;
            }
            let start_s = start_s + span.start_s;
            let ran_until_s = now_s.min(start_s - span.start_s + span.end_s);
            let mut end_s = ran_until_s;
            if is_live(phase.status) && ended_s.is_none() {
                if let Some((usual_s, _)) = usual_of(&phase.name) {
                    end_s = end_s.max(start_s + usual_s);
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

    /// Each tick's cell and time, on whole steps of the clock that is
    /// `ahead_of_utc_s` ahead of UTC.
    pub fn ticks(&self, ahead_of_utc_s: f64) -> Vec<(usize, f64)> {
        let step_s = tick_step_s(self.cell_s) as f64;
        let first = ((self.from_s + ahead_of_utc_s) / step_s - 1e-6).ceil();
        (0..)
            .map(|n| (first + f64::from(n)) * step_s - ahead_of_utc_s)
            .map(|at_s| (self.cell(at_s), at_s))
            .take_while(|(cell, _)| *cell < self.width as i64)
            .map(|(cell, at_s)| (cell.max(0) as usize, at_s))
            .collect()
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
/// chart of all runs included. The chart gives way first, then the blank
/// rows between the runs and the rest of the chart, then a running run's
/// input into one row, the finished runs to their head rows, and last
/// whole runs, from the end but for the selected one.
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
