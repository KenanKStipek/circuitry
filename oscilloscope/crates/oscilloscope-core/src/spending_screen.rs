//! The Signal screen (`design/tui-design.md` §2.2): the run's
//! [`Spending`], and which rows of its ledger show.

use std::collections::BTreeMap;

use crate::render::Row;
use crate::screens::{
    FocusedStep, SignalLastFinished, TapeHead, build_focused_step, build_run_head,
    last_finished_row,
};
use crate::spending::{LedgerPhase, LedgerRow, PhaseState, Spending, SpendingSource};
use crate::track::OpenRow;

#[derive(Debug, Clone, PartialEq)]
pub struct SpendingScreen {
    pub spending: Spending,
    /// The time the chart's right end stands for.
    pub now_ts: String,
    /// The path of the ledger's selected row, which may be folded away.
    pub selected_row: Option<String>,
    /// The step `enter` opens: the selected row's only call.
    pub selected: Option<FocusedStep>,
    pub last_finished: Option<SignalLastFinished>,
    pub head: TapeHead,
}

impl SpendingScreen {
    /// `selected_path` is the selection every screen shares, or `None`
    /// to select what the Signal selects by itself: the running phase,
    /// and once the run has ended the one that used the most.
    pub fn build(
        source: &SpendingSource<'_>,
        folded_rows: &[Row],
        selected_path: Option<&str>,
    ) -> Self {
        let header = source.header;
        let spending = source.build();
        let row = selected_path
            .and_then(|path| spending.row_holding(path))
            .or_else(|| spending.default_row());
        let selected = row.and_then(|row| {
            let call = row.only_call.as_deref()?;
            let row = source.rows.iter().find(|row| row.path == call)?;
            Some(build_focused_step(
                row,
                source.flat,
                source.plan,
                source.model,
                source.state,
                source.now,
                header.run_end_ts.as_deref(),
                header,
            ))
        });
        let run_start_ts = header.run_start_ts.as_deref();
        SpendingScreen {
            now_ts: header
                .run_end_ts
                .clone()
                .unwrap_or_else(|| source.now.to_string()),
            selected_row: row.map(|row| row.path.clone()),
            selected,
            last_finished: last_finished_row(folded_rows, source.flat, source.plan, run_start_ts),
            head: build_run_head(run_start_ts, header, folded_rows, source.flat),
            spending,
        }
    }
}

/// `path` or a step above it.
fn holds(row_path: &str, path: &str) -> bool {
    path.strip_prefix(row_path)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
}

/// A row of the ledger as drawn.
#[derive(Debug, Clone, PartialEq)]
pub enum LedgerLine<'a> {
    Phase(&'a LedgerPhase),
    /// A lane or a step, after its `╠═ ` or `╚═ `.
    Under(String, &'a LedgerRow),
    /// What a phase's only call is doing.
    Doing(&'a OpenRow),
    /// This many phases as one row.
    Folded(Fold, usize),
}

/// The phases that share a row when they don't all fit, in the order
/// they give up their own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fold {
    WithoutTokens,
    Ahead,
    Smallest,
}

/// The ledger at one height.
pub struct Ledger<'a> {
    pub lines: Vec<LedgerLine<'a>>,
    /// The rows `↑↓` move over: those drawn, and the folded phases,
    /// which show again when selected.
    pub selectable: Vec<&'a str>,
}

impl LedgerLine<'_> {
    /// `None` for a row that can't be selected.
    pub fn path(&self) -> Option<&str> {
        match self {
            LedgerLine::Phase(phase) => Some(&phase.row.path),
            LedgerLine::Under(_, row) => Some(&row.path),
            LedgerLine::Doing(_) | LedgerLine::Folded(..) => None,
        }
    }
}

/// Which rows of the ledger to show.
pub struct LedgerView<'a> {
    pub height: usize,
    pub steps_in_lanes: bool,
    /// The phases `enter` opened or folded, by path.
    pub opened: &'a BTreeMap<String, bool>,
    pub selected: Option<&'a str>,
}

/// The rows of an opened phase: its lanes, and with `steps` theirs.
fn rows_below<'a>(row: &'a LedgerRow, lead: &str, steps: bool, out: &mut Vec<LedgerLine<'a>>) {
    for (i, child) in row.children.iter().enumerate() {
        let is_last = i + 1 == row.children.len();
        let joint = if is_last { "╚═ " } else { "╠═ " };
        out.push(LedgerLine::Under(format!("{lead}{joint}"), child));
        if steps {
            let lead = format!("{lead}{}", if is_last { "   " } else { "║  " });
            rows_below(child, &lead, steps, out);
        }
    }
}

impl LedgerPhase {
    fn is_without_tokens(&self) -> bool {
        self.row.spend.tokens == 0
            && self.state != PhaseState::Running
            && self.usual_tokens() == 0
            && (self.usual.is_some() || self.state != PhaseState::Waiting)
    }
}

impl Spending {
    /// The ledger's innermost row that `path` is or is under.
    fn row_holding(&self, path: &str) -> Option<&LedgerRow> {
        let mut rows = self.phases.iter().map(|phase| &phase.row);
        let mut row = rows.find(|row| holds(&row.path, path))?;
        while let Some(child) = row.children.iter().find(|c| holds(&c.path, path)) {
            row = child;
        }
        Some(row)
    }

    fn default_row(&self) -> Option<&LedgerRow> {
        let running = self.phases.iter().find(|p| p.state == PhaseState::Running);
        let phase = running.or_else(|| {
            // The first of equal ones.
            self.phases.iter().rev().max_by_key(|p| p.row.spend.tokens)
        });
        phase.map(|phase| &phase.row)
    }

    /// The path of the phase whose row, or a row below it, is `path`.
    pub fn phase_of(&self, path: &str) -> Option<&LedgerPhase> {
        self.phases.iter().find(|p| holds(&p.row.path, path))
    }

    /// The running phases open, then the finished ones in rows to
    /// spare, the largest first, each whole or not at all. What still
    /// doesn't fit then folds, in [`Fold`]'s order.
    pub fn ledger(&self, view: &LedgerView<'_>) -> Ledger<'_> {
        let below = |phase| {
            let phase: &LedgerPhase = phase;
            let mut out = Vec::new();
            rows_below(&phase.row, "", view.steps_in_lanes, &mut out);
            out.extend(phase.doing.as_ref().map(LedgerLine::Doing));
            out
        };
        let mut opened: Vec<bool> = self
            .phases
            .iter()
            .map(|phase| {
                let chosen = view.opened.get(&phase.row.path).copied();
                chosen.unwrap_or(phase.state == PhaseState::Running)
            })
            .collect();
        let rows_of = |at: usize, open: bool| 1 + usize::from(open) * below(&self.phases[at]).len();
        let mut used: usize = (0..opened.len()).map(|at| rows_of(at, opened[at])).sum();

        let mut largest: Vec<usize> = (0..self.phases.len()).collect();
        largest.sort_by_key(|&at| std::cmp::Reverse(self.phases[at].row.spend.tokens));
        for at in largest {
            let phase = &self.phases[at];
            let can_open = phase.state == PhaseState::Ended
                && phase.row.spend.tokens > 0
                && !view.opened.contains_key(&phase.row.path);
            let more = rows_of(at, true) - 1;
            if can_open && used + more <= view.height {
                opened[at] = true;
                used += more;
            }
        }

        let folds = self.folds(view, |at| rows_of(at, opened[at]));
        let mut lines = Vec::new();
        let mut selectable = Vec::new();
        for (at, phase) in self.phases.iter().enumerate() {
            selectable.push(phase.row.path.as_str());
            if folds[at].is_some() {
                continue;
            }
            lines.push(LedgerLine::Phase(phase));
            if opened[at] {
                let below = below(phase);
                for line in &below {
                    if let LedgerLine::Under(_, row) = line {
                        selectable.push(&row.path);
                    }
                }
                lines.extend(below);
            }
        }
        for fold in [Fold::Smallest, Fold::Ahead, Fold::WithoutTokens] {
            let count = folds.iter().filter(|f| **f == Some(fold)).count();
            if count > 0 {
                lines.push(LedgerLine::Folded(fold, count));
            }
        }
        Ledger { lines, selectable }
    }

    /// Which phases share a row, given how many rows each has now. The
    /// selected phase and the running one keep theirs, and one phase
    /// alone never folds.
    fn folds(&self, view: &LedgerView<'_>, rows_of: impl Fn(usize) -> usize) -> Vec<Option<Fold>> {
        let mut folds = vec![None; self.phases.len()];
        let fits = |folds: &[Option<Fold>]| {
            let own = (0..folds.len()).filter(|&at| folds[at].is_none());
            let shared = [Fold::WithoutTokens, Fold::Ahead, Fold::Smallest]
                .into_iter()
                .filter(|fold| folds.contains(&Some(*fold)));
            own.map(&rows_of).sum::<usize>() + shared.count() <= view.height
        };
        let mut candidates: Vec<usize> = (0..self.phases.len())
            .filter(|&at| {
                let path = &self.phases[at].row.path;
                self.phases[at].state != PhaseState::Running
                    && !view.selected.is_some_and(|selected| holds(path, selected))
            })
            .collect();
        for fold in [Fold::WithoutTokens, Fold::Ahead] {
            let (these, others): (Vec<usize>, Vec<usize>) =
                candidates.iter().partition(|&&at| match fold {
                    Fold::WithoutTokens => self.phases[at].is_without_tokens(),
                    _ => self.phases[at].state != PhaseState::Ended,
                });
            if !fits(&folds) && these.len() > 1 {
                for at in these {
                    folds[at] = Some(fold);
                }
            }
            candidates = others;
        }
        candidates.sort_by_key(|&at| self.phases[at].row.spend.tokens);
        for (i, &at) in candidates.iter().enumerate() {
            if candidates.len() < 2 || (i != 1 && fits(&folds)) {
                break;
            }
            folds[at] = Some(Fold::Smallest);
        }
        folds
    }
}

/// The time between two ticks of an axis `width` cells long: the
/// smallest that puts them at least twelve cells apart.
pub fn axis_tick_step_s(length_s: f64, width: usize) -> f64 {
    const STEPS_S: [f64; 14] = [
        1.0, 2.0, 5.0, 10.0, 15.0, 30.0, 60.0, 120.0, 300.0, 600.0, 900.0, 1800.0, 3600.0, 7200.0,
    ];
    let cells = |step: f64| step / length_s.max(1e-6) * width as f64;
    let step = STEPS_S.into_iter().find(|&step| cells(step) >= 12.0);
    step.unwrap_or_else(|| {
        let mut step = 7200.0;
        while cells(step) < 12.0 {
            step *= 2.0;
        }
        step
    })
}
