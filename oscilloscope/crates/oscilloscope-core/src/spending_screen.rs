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
    /// The step shown full-screen in place of the chart and the ledger.
    pub open_step: Option<FocusedStep>,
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
        let run_start_ts = header.run_start_ts.as_deref();
        SpendingScreen {
            now_ts: header
                .run_end_ts
                .clone()
                .unwrap_or_else(|| source.now.to_string()),
            selected_row: row.map(|row| row.path.clone()),
            open_step: None,
            last_finished: last_finished_row(folded_rows, source.flat, source.plan, run_start_ts),
            head: build_run_head(run_start_ts, header, folded_rows, source.flat),
            spending,
        }
    }

    /// Shows the step at `path` full-screen. The path is the shared
    /// selection and not a row's only call: that row can get a second
    /// call while the step is open, and `[` and `]` move to steps the
    /// ledger has no row for.
    pub fn show_step(&mut self, source: &SpendingSource<'_>, path: &str) {
        let row = source.rows.iter().find(|row| row.path == path);
        self.open_step = row.map(|row| {
            build_focused_step(
                row,
                source.flat,
                source.plan,
                source.model,
                source.state,
                source.now,
                source.header.run_end_ts.as_deref(),
                source.header,
            )
        });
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::StatusKind;
    use crate::phase::PhaseUsual;
    use crate::spending::Spend;

    fn row(path: &str, tokens: u64, children: Vec<LedgerRow>) -> LedgerRow {
        LedgerRow {
            path: path.to_string(),
            name: path.rsplit('.').next().unwrap().to_string(),
            status: StatusKind::Done,
            spend: Spend {
                tokens,
                ..Default::default()
            },
            passes: None,
            waiting: 0,
            only_call: None,
            children,
        }
    }

    /// `prime.<name>` with the lanes `iter_0` and up.
    fn phase(name: &str, state: PhaseState, tokens: u64, lanes: usize) -> LedgerPhase {
        let path = format!("prime.{name}");
        let lanes = (0..lanes).map(|i| row(&format!("{path}.iter_{i}"), 1, Vec::new()));
        LedgerPhase {
            state,
            span_s: None,
            usual: None,
            row: row(&path, tokens, lanes.collect()),
            doing: None,
        }
    }

    fn waiting(name: &str, usual_tokens: Option<u64>) -> LedgerPhase {
        LedgerPhase {
            usual: Some(PhaseUsual {
                name: name.to_string(),
                usual_s: None,
                usual_tokens,
                usual_cost_usd: None,
                worked_runs: 3,
                runs: 3,
            }),
            ..phase(name, PhaseState::Waiting, 0, 0)
        }
    }

    fn spending(phases: Vec<LedgerPhase>) -> Spending {
        Spending {
            phases,
            ..Default::default()
        }
    }

    /// The ledger's rows in short: a phase's name, `- ` before a row
    /// under one, and a fold with its count.
    fn lines(
        spending: &Spending,
        height: usize,
        opened: &[(&str, bool)],
        selected: Option<&str>,
    ) -> Vec<String> {
        let opened = opened
            .iter()
            .map(|(name, open)| (format!("prime.{name}"), *open))
            .collect();
        let view = LedgerView {
            height,
            steps_in_lanes: true,
            opened: &opened,
            selected,
        };
        let text = |line: &LedgerLine<'_>| match line {
            LedgerLine::Phase(phase) => phase.row.name.clone(),
            LedgerLine::Under(_, row) => format!("- {}", row.name),
            LedgerLine::Doing(_) => "doing".to_string(),
            LedgerLine::Folded(fold, count) => format!("{fold:?} {count}"),
        };
        spending.ledger(&view).lines.iter().map(text).collect()
    }

    #[test]
    fn finished_phases_open_in_the_rows_to_spare_the_largest_first() {
        use PhaseState::{Ended, Running};
        let run = spending(vec![
            phase("small", Ended, 10, 1),
            phase("large", Ended, 90, 2),
            phase("now", Running, 5, 1),
        ]);
        let running_open = ["small", "large", "now", "- iter_0"];
        assert_eq!(lines(&run, 4, &[], None), running_open);
        // `large` is opened whole or not at all, and `small` then
        // takes the one row left.
        assert_eq!(
            lines(&run, 5, &[], None),
            ["small", "- iter_0", "large", "now", "- iter_0"]
        );
        assert_eq!(
            lines(&run, 6, &[], None),
            ["small", "large", "- iter_0", "- iter_1", "now", "- iter_0"]
        );
    }

    #[test]
    fn what_enter_opened_or_folded_stays_so() {
        use PhaseState::{Ended, Running};
        let run = spending(vec![
            phase("small", Ended, 10, 1),
            phase("large", Ended, 90, 2),
            phase("now", Running, 5, 1),
        ]);
        assert_eq!(
            lines(&run, 4, &[("now", false), ("small", true)], None),
            ["small", "- iter_0", "large", "now"]
        );
        assert_eq!(
            lines(&run, 20, &[("large", false)], None),
            ["small", "- iter_0", "large", "now", "- iter_0"]
        );
    }

    #[test]
    fn phases_without_tokens_fold_first_then_those_ahead() {
        use PhaseState::{Ended, Running};
        let run = spending(vec![
            phase("intake", Ended, 0, 0),
            phase("plan", Ended, 200, 0),
            phase("build", Running, 100, 2),
            waiting("check", Some(500)),
            waiting("fix", Some(100)),
            waiting("release", None),
        ]);
        assert_eq!(lines(&run, 8, &[], None).len(), 8);
        let build = ["plan", "build", "- iter_0", "- iter_1"];
        assert_eq!(
            lines(&run, 7, &[], None),
            [&build[..], &["check", "fix", "WithoutTokens 2"]].concat()
        );
        assert_eq!(
            lines(&run, 6, &[], None),
            [&build[..], &["Ahead 2", "WithoutTokens 2"]].concat()
        );
        // One phase alone keeps its row, and so does the selected one.
        assert_eq!(
            lines(&run, 6, &[], Some("prime.fix")),
            [&build[..], &["check", "fix", "WithoutTokens 2"]].concat()
        );
    }

    #[test]
    fn the_smallest_finished_phases_fold_last_as_many_as_it_takes() {
        use PhaseState::{Ended, Running};
        let run = spending(vec![
            phase("a", Ended, 10, 0),
            phase("b", Ended, 300, 0),
            phase("c", Ended, 20, 0),
            phase("d", Ended, 5, 0),
            phase("now", Running, 1, 0),
        ]);
        assert_eq!(lines(&run, 5, &[], None), ["a", "b", "c", "d", "now"]);
        assert_eq!(lines(&run, 4, &[], None), ["b", "c", "now", "Smallest 2"]);
        assert_eq!(lines(&run, 3, &[], None), ["b", "now", "Smallest 3"]);
        assert_eq!(
            lines(&run, 4, &[], Some("prime.d")),
            ["b", "d", "now", "Smallest 2"]
        );
    }

    /// A folded phase can be selected, which gives it its row back.
    #[test]
    fn the_selection_moves_over_folded_phases_too() {
        use PhaseState::Ended;
        let run = spending(vec![
            phase("a", Ended, 10, 0),
            phase("b", Ended, 300, 0),
            phase("c", Ended, 20, 1),
        ]);
        let opened = BTreeMap::from([("prime.b".to_string(), true)]);
        let view = LedgerView {
            height: 2,
            steps_in_lanes: true,
            opened: &opened,
            selected: None,
        };
        assert_eq!(
            run.ledger(&view).selectable,
            ["prime.a", "prime.b", "prime.c"]
        );
    }

    #[test]
    fn the_selection_starts_on_the_running_phase_and_then_on_the_largest() {
        use PhaseState::{Ended, Running};
        let default = |phases| {
            let run = spending(phases);
            run.default_row().map(|row| row.name.clone())
        };
        let a = || phase("a", Ended, 70, 0);
        let b = || phase("b", Ended, 90, 0);
        let c = || phase("c", Ended, 90, 0);
        let now = phase("now", Running, 1, 0);
        assert_eq!(default(vec![a(), b(), now]).as_deref(), Some("now"));
        assert_eq!(default(vec![a(), b(), c()]).as_deref(), Some("b"));
        assert_eq!(default(Vec::new()), None);
    }

    #[test]
    fn a_step_selected_elsewhere_selects_the_innermost_row_over_it() {
        let run = spending(vec![
            phase("build", PhaseState::Ended, 9, 0),
            phase("build_more", PhaseState::Ended, 9, 2),
        ]);
        let held = |path| run.row_holding(path).map(|row| row.path.as_str());
        assert_eq!(
            held("prime.build_more.iter_1.edit"),
            Some("prime.build_more.iter_1")
        );
        assert_eq!(held("prime.build_more.iter_7"), Some("prime.build_more"));
        assert_eq!(held("prime.other"), None);
    }

    #[test]
    fn the_axis_ticks_are_the_closest_round_times_that_fit() {
        assert_eq!(axis_tick_step_s(36.1, 74), 10.0);
        assert_eq!(axis_tick_step_s(5.0, 133), 1.0);
        assert_eq!(axis_tick_step_s(3600.0, 133), 600.0);
        assert_eq!(axis_tick_step_s(172_800.0, 74), 28_800.0);
    }
}
