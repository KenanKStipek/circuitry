//! A run's phases: the steps of its own level. What a history record
//! keeps of each, its usual time and how often it did work over the
//! document's past runs, and the run's ETA from those
//! (`design/tui-design.md` §2.3 and §3.5). A phase's time is its wall
//! time, start to end, never the time its calls were busy. Only the time
//! in which it did nothing but wait for a person isn't in it.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use chrono::SubsecRound;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::diff::parse_instant;
use crate::history::{
    HistoryRecord, NEWEST_RUNS_FOR_STATS, P50_MIN_RUNS, newest_whole_ok, starts_ahead_of_run,
};
use crate::model::{NodeMeta, RunModel, flatten_state};
use crate::observe::duration_seconds;
use crate::plan::{PlanEntryKind, PlanTree};
use crate::questions::OwnTime;
use crate::render::{RowKind, row_kind_for};

/// One phase of one recorded run, in seconds from the run's start.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PhaseRecord {
    pub start_s: f64,
    pub end_s: f64,
    /// Whether any step under it ran. A container, an `if` and a
    /// report don't count: they also run when there is nothing to do.
    pub did_work: bool,
    /// Sent and received, summed over its calls, each pass once, with
    /// the decisions that hang from it ([`phase_owners`]). `None` in a
    /// record written before records kept it: its steps are capped, so
    /// their sum could fall short.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens: Option<u64>,
    /// `None` also when none of its calls reported a cost.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_usd: Option<f64>,
}

/// A phase's figures over the document's past runs.
#[derive(Debug, Clone, PartialEq)]
pub struct PhaseUsual {
    pub name: String,
    /// The median wall time over the runs in which it did work.
    pub usual_s: Option<f64>,
    /// The shortest and the longest of those times.
    pub range_s: Option<(f64, f64)>,
    /// The median tokens and cost over the runs in which it did work,
    /// the lower of the two middle ones for an even count.
    pub usual_tokens: Option<u64>,
    pub usual_cost_usd: Option<f64>,
    /// `runs N of M`: the runs in which it did work, of those read.
    pub worked_runs: usize,
    pub runs: usize,
}

impl PhaseUsual {
    /// Whether it did work in at least half of the runs: only such a
    /// phase counts in what is left of a run.
    pub fn usually_works(&self) -> bool {
        self.worked_runs * 2 >= self.runs
    }

    pub fn runs_text(&self) -> String {
        format!("runs {} of {}", self.worked_runs, self.runs)
    }
}

/// A waiting phase that did work in fewer than half of the runs.
#[derive(Debug, Clone, PartialEq)]
pub struct RarerPhase {
    pub name: String,
    pub usual_s: f64,
    pub worked_runs: usize,
    pub runs: usize,
}

/// What is left of a running run, as of what osi last observed of it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RunEta {
    /// When each running phase started, and its usual time with the
    /// time it has waited for a person.
    running: Vec<(String, f64)>,
    /// The usual time of the phases still ahead. `None` when no phase
    /// has a usual time, or the run has ended.
    waiting_s: Option<f64>,
    /// In plan order; never part of the ETA.
    pub rarer: Vec<RarerPhase>,
}

impl RunEta {
    /// The largest remainder of the running phases, plus the phases
    /// still ahead.
    pub fn remaining_s(&self, now: &str) -> Option<f64> {
        let running_left_s = self.running.iter().map(|(start_ts, usual_s)| {
            usual_s - duration_seconds(start_ts, now).unwrap_or(0.0).max(0.0)
        });
        Some(running_left_s.fold(0.0, f64::max) + self.waiting_s?)
    }

    /// The ETA as a clock time, to the nearest second: a clock time is
    /// drawn without its fraction, which would show it up to a second
    /// early.
    pub fn eta_ts(&self, now: &str) -> Option<String> {
        let left = chrono::Duration::milliseconds((self.remaining_s(now)? * 1000.0).round() as i64);
        Some((parse_instant(now)? + left).round_subsecs(0).to_rfc3339())
    }
}

/// The phase a path relative to `prime` belongs to.
fn phase_of(relative: &str) -> &str {
    relative.split('.').next().unwrap_or(relative)
}

/// The run's phases in plan order, `finally:` included. An `if` whose
/// branches hold nothing but reports is a decision, not a phase.
pub fn planned_phases(plan: &PlanTree) -> Vec<String> {
    let mut order: Vec<&str> = Vec::new();
    let mut seen: HashSet<&str> = HashSet::new();
    // Every name with something other than an `if` at or under it.
    let mut holds_a_step: HashSet<&str> = HashSet::new();
    for path in plan.all_paths() {
        let relative = path.strip_prefix("prime.").unwrap_or(path);
        if relative == "prime" {
            continue;
        }
        let name = phase_of(relative);
        if seen.insert(name) {
            order.push(name);
        }
        let only_ifs = plan
            .match_path(&path.replace("iter_*", "iter_0"))
            .is_some_and(|m| {
                m.entries
                    .iter()
                    .all(|e| matches!(e.kind, PlanEntryKind::If { .. }))
            });
        if !only_ifs {
            holds_a_step.insert(name);
        }
    }
    order
        .into_iter()
        .filter(|name| holds_a_step.contains(name))
        .map(str::to_string)
        .collect()
}

/// The phase each step of the run's own level counts under: itself, or
/// for a decision the phase before it, the first phase when none comes
/// before.
pub fn phase_owners(plan: &PlanTree) -> BTreeMap<String, String> {
    let phases = planned_phases(plan);
    let is_phase: HashSet<&str> = phases.iter().map(String::as_str).collect();
    let mut owners = BTreeMap::new();
    let Some(mut owner) = phases.first() else {
        return owners;
    };
    for path in plan.all_paths() {
        let relative = path.strip_prefix("prime.").unwrap_or(path);
        let name = phase_of(relative);
        if relative == "prime" || owners.contains_key(name) {
            continue;
        }
        if is_phase.contains(name) {
            owner = phases.iter().find(|phase| *phase == name).unwrap_or(owner);
        }
        owners.insert(name.to_string(), owner.clone());
    }
    owners
}

/// What each phase's finished calls used in this run, a decision's under
/// the phase it hangs from. `None` once the model has dropped intervals
/// ([`crate::model::MAX_STEP_INTERVALS`]): the sums would fall short.
fn phase_sums(
    model: &RunModel,
    plan: &PlanTree,
    run_start_ts: &str,
) -> Option<BTreeMap<String, (u64, Option<f64>)>> {
    if model.overflowed_total_passes() > 0 {
        return None;
    }
    let owners = phase_owners(plan);
    let mut sums: BTreeMap<String, (u64, Option<f64>)> = BTreeMap::new();
    for interval in model.step_intervals() {
        let Some(relative) = interval.path.strip_prefix("prime.") else {
            continue;
        };
        if starts_ahead_of_run(run_start_ts, &interval.start_ts) {
            continue;
        }
        let name = phase_of(relative);
        let owner = owners.get(name).map_or(name, String::as_str);
        let sum = sums.entry(owner.to_string()).or_default();
        sum.0 += interval.tokens_sent.unwrap_or(0) + interval.tokens_received.unwrap_or(0);
        if let Some(usd) = interval.cost_usd.filter(|usd| *usd > 0.0) {
            sum.1 = Some(sum.1.unwrap_or(0.0) + usd);
        }
    }
    Some(sums)
}

/// Whether a step that is work ran among `ran`, the concrete
/// `prime.`-prefixed paths of one phase that ran.
fn did_work(ran: &BTreeSet<String>, plan: &PlanTree, flat: &BTreeMap<String, NodeMeta>) -> bool {
    ran.iter().any(|path| match row_kind_for(path, plan, flat) {
        RowKind::Tool | RowKind::Prompt | RowKind::Yield | RowKind::Reflector => true,
        // A path neither the plan nor the state can place (a
        // generated child that left the state) is a step unless
        // something else ran under it.
        RowKind::Unknown => {
            let under = format!("{path}.");
            !plan.is_report_path(path)
                && !ran
                    .range(under.clone()..)
                    .next()
                    .is_some_and(|next| next.starts_with(&under))
        }
        _ => false,
    })
}

/// Every step of the run's own level that ran, for the run's history
/// record. Reads the final state beside the model's own intervals, so
/// a phase past [`crate::model::MAX_STEP_INTERVALS`] is still there.
/// Of a resumed run (issue #936), only the phases it ran whole: none
/// that started ahead of the run, and none with a node in `saved_paths`,
/// the ones the state still holds from the run before it.
pub(crate) fn record_phases(
    model: &RunModel,
    plan: &PlanTree,
    state: &Value,
    run_start_ts: &str,
    saved_paths: &[String],
) -> BTreeMap<String, PhaseRecord> {
    let reused: HashSet<&str> = saved_paths
        .iter()
        .filter_map(|path| path.strip_prefix("prime."))
        .map(phase_of)
        .collect();
    let flat = flatten_state(state);
    let mut spans: BTreeMap<String, (f64, f64)> = BTreeMap::new();
    let mut ran: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let from_model = model
        .step_intervals()
        .iter()
        .map(|iv| (iv.path.as_str(), iv.start_ts.as_str(), iv.end_ts.as_str()));
    let from_state = flat.iter().filter_map(|(path, node)| {
        Some((
            path.as_str(),
            node.created_at.as_deref()?,
            node.completed_at.as_deref()?,
        ))
    });
    for (path, start_ts, end_ts) in from_model.chain(from_state) {
        let Some(relative) = path.strip_prefix("prime.") else {
            continue;
        };
        let name = phase_of(relative);
        if reused.contains(name) || starts_ahead_of_run(run_start_ts, start_ts) {
            continue;
        }
        let offsets = (
            duration_seconds(run_start_ts, start_ts),
            duration_seconds(run_start_ts, end_ts),
        );
        let (Some(start_s), Some(end_s)) = offsets else {
            continue;
        };
        let span = spans.entry(name.to_string()).or_insert((start_s, end_s));
        *span = (span.0.min(start_s), span.1.max(end_s));
        ran.entry(name.to_string())
            .or_default()
            .insert(path.to_string());
    }
    let sums = phase_sums(model, plan, run_start_ts);
    let asked = model.asked_and_worked();
    let runs_own = OwnTime::new(&asked.paused(), run_start_ts);
    spans
        .into_iter()
        .map(|(name, (start_s, end_s))| {
            // Another phase can have worked while this one waited.
            let own = OwnTime::new(&asked.paused_in(&format!("prime.{name}")), run_start_ts);
            let took_s = own.at(end_s) - own.at(start_s);
            let start_s = runs_own.at(start_s);
            let end_s = start_s + took_s;
            let did_work = did_work(&ran[&name], plan, &flat);
            let sum = sums
                .as_ref()
                .map(|sums| sums.get(&name).copied().unwrap_or_default());
            (
                name,
                PhaseRecord {
                    start_s,
                    end_s,
                    did_work,
                    tokens: sum.map(|(tokens, _)| tokens),
                    cost_usd: sum.and_then(|(_, cost)| cost),
                },
            )
        })
        .collect()
}

/// The phases of a record written before records kept them, from the
/// steps it holds.
fn phases_from_steps(record: &HistoryRecord, plan: &PlanTree) -> BTreeMap<String, PhaseRecord> {
    let mut spans: BTreeMap<&str, (f64, f64)> = BTreeMap::new();
    let mut ran: BTreeMap<&str, BTreeSet<String>> = BTreeMap::new();
    for (key, step) in &record.steps {
        if key == crate::history::OTHER_STEP {
            continue;
        }
        let name = phase_of(key);
        let span = spans.entry(name).or_insert((step.start_s, step.end_s));
        *span = (span.0.min(step.start_s), span.1.max(step.end_s));
        ran.entry(name)
            .or_default()
            .insert(format!("prime.{}", key.replace("iter_*", "iter_0")));
    }
    let no_state = BTreeMap::new();
    spans
        .into_iter()
        .map(|(name, (start_s, end_s))| {
            let phase = PhaseRecord {
                start_s,
                end_s,
                did_work: did_work(&ran[name], plan, &no_state),
                tokens: None,
                cost_usd: None,
            };
            (name.to_string(), phase)
        })
        .collect()
}

/// Each phase's figures over the newest 20 successful runs in
/// `records` that ran the whole document, whatever version of it, in
/// plan order; with no plan, in the order the newest run started them.
/// Empty with fewer than three such runs.
pub fn phase_usuals(records: &[HistoryRecord], plan: &PlanTree) -> Vec<PhaseUsual> {
    let pool: Vec<BTreeMap<String, PhaseRecord>> = newest_whole_ok(records, NEWEST_RUNS_FOR_STATS)
        .into_iter()
        .map(|record| {
            if record.phases.is_empty() {
                phases_from_steps(record, plan)
            } else {
                record.phases.clone()
            }
        })
        .collect();
    if pool.len() < P50_MIN_RUNS {
        return Vec::new();
    }
    // Fewer runs with sums than that say nothing about the usual ones.
    let runs_with_sums = pool
        .iter()
        .filter(|phases| phases.values().any(|phase| phase.tokens.is_some()))
        .count();
    let has_sums = runs_with_sums >= P50_MIN_RUNS;
    let names = if plan.has_plan() {
        planned_phases(plan)
    } else {
        let mut newest: Vec<(&String, &PhaseRecord)> = pool[0].iter().collect();
        newest.sort_by(|a, b| a.1.start_s.total_cmp(&b.1.start_s));
        newest.into_iter().map(|(name, _)| name.clone()).collect()
    };
    names
        .into_iter()
        .map(|name| {
            let worked: Vec<&PhaseRecord> = pool
                .iter()
                .filter_map(|phases| phases.get(&name))
                .filter(|phase| phase.did_work)
                .collect();
            let mut times: Vec<f64> = worked.iter().map(|p| p.end_s - p.start_s).collect();
            times.sort_by(f64::total_cmp);
            let with_sums = || worked.iter().filter(|_| has_sums);
            let mut tokens: Vec<u64> = with_sums().filter_map(|p| p.tokens).collect();
            tokens.sort_unstable();
            let mut costs: Vec<f64> = with_sums().filter_map(|p| p.cost_usd).collect();
            costs.sort_by(f64::total_cmp);
            PhaseUsual {
                usual_s: median(&times),
                range_s: times.first().copied().zip(times.last().copied()),
                usual_tokens: lower_median(&tokens),
                usual_cost_usd: lower_median(&costs),
                worked_runs: times.len(),
                runs: pool.len(),
                name,
            }
        })
        .collect()
}

fn lower_median<T: Copy>(sorted: &[T]) -> Option<T> {
    sorted.get(sorted.len().checked_sub(1)? / 2).copied()
}

fn median(sorted: &[f64]) -> Option<f64> {
    let upper = *sorted.get(sorted.len() / 2)?;
    if sorted.len() % 2 == 1 {
        return Some(upper);
    }
    Some((sorted[sorted.len() / 2 - 1] + upper) / 2.0)
}

/// Where the run is with one of its phases.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum PhaseStage<'a> {
    Waiting,
    /// The run went past it without running it, or took the other
    /// branch.
    Passed,
    /// Since when.
    Running(&'a str),
    Ended,
}

/// The stage of each of `names`, the run's phases in plan order.
pub(crate) fn phase_stages<'a>(
    names: &[&str],
    model: &'a RunModel,
    plan: &PlanTree,
) -> Vec<PhaseStage<'a>> {
    let paths: Vec<String> = names.iter().map(|p| format!("prime.{p}")).collect();
    let started: Vec<Option<&str>> = names
        .iter()
        .map(|name| model.phase_started_at(name))
        .collect();
    let started_paths: HashSet<&str> = paths
        .iter()
        .zip(&started)
        .filter(|(_, ts)| ts.is_some())
        .map(|(path, _)| path.as_str())
        .collect();
    // The run's own order: a phase a resumed run reuses can come after
    // one it has yet to run.
    let ran_here: Vec<bool> = names
        .iter()
        .zip(&started)
        .map(|(name, ts)| ts.is_some() && !model.phase_reused(name))
        .collect();
    let ran_here_paths: HashSet<&str> = paths
        .iter()
        .zip(&ran_here)
        .filter(|(_, ran)| **ran)
        .map(|(path, _)| path.as_str())
        .collect();
    let last_started = ran_here.iter().rposition(|ran| *ran);
    let stage = |(index, name): (usize, &&str)| {
        if let Some(start_ts) = started[index] {
            return if model.phase_ended(name) {
                PhaseStage::Ended
            } else {
                PhaseStage::Running(start_ts)
            };
        }
        let path = paths[index].as_str();
        let passed = if plan.has_plan() {
            let ran_after = |other: &String| ran_here_paths.contains(other.as_str());
            let started_beside = |other: &String| started_paths.contains(other.as_str());
            plan.later_siblings(path).iter().any(ran_after)
                || plan.branch_alternates(path).iter().any(started_beside)
        } else {
            last_started.is_some_and(|last| index < last)
        };
        if passed {
            PhaseStage::Passed
        } else {
            PhaseStage::Waiting
        }
    };
    names.iter().enumerate().map(stage).collect()
}

/// What is left of the run: the running phases, and every waiting phase
/// that did work in at least half of the runs. It holds until `model`
/// observes something new; only [`RunEta::remaining_s`] needs the time.
pub fn run_eta(phases: &[PhaseUsual], model: &RunModel, plan: &PlanTree) -> RunEta {
    if model.run_ended_by_events() || phases.iter().all(|phase| phase.usual_s.is_none()) {
        return RunEta::default();
    }
    let names: Vec<&str> = phases.iter().map(|phase| phase.name.as_str()).collect();
    let mut running = Vec::new();
    let mut waiting_s = 0.0;
    let mut rarer = Vec::new();
    for (phase, stage) in phases.iter().zip(phase_stages(&names, model, plan)) {
        let Some(usual_s) = phase.usual_s else {
            continue;
        };
        match stage {
            PhaseStage::Ended | PhaseStage::Passed => {}
            PhaseStage::Running(start_ts) => {
                let path = format!("prime.{}", phase.name);
                let paused = model.asked_and_worked().paused_in(&path);
                let waited_s = paused.before_ms() as f64 / 1000.0;
                running.push((start_ts.to_string(), usual_s + waited_s));
            }
            PhaseStage::Waiting if phase.usually_works() => waiting_s += usual_s,
            PhaseStage::Waiting => rarer.push(RarerPhase {
                name: phase.name.clone(),
                usual_s,
                worked_runs: phase.worked_runs,
                runs: phase.runs,
            }),
        }
    }
    RunEta {
        running,
        waiting_s: Some(waiting_s),
        rarer,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history::{FORMAT_VERSION, Outcome, StepRecord};
    use crate::observe::Event;
    use serde_json::json;

    const TOOL: &str = "provider: shell, params: {command: \"true\"}";

    fn compile_doc(yaml: &str) -> PlanTree {
        let dir = tempfile::tempdir().unwrap();
        let doc = dir.path().join("do.yml");
        std::fs::write(&doc, yaml).unwrap();
        let program = crate::plan::compile(&doc, None, &indexmap::IndexMap::new())
            .unwrap_or_else(|e| panic!("doesn't compile: {e}"));
        PlanTree::from_program(&program)
    }

    /// A document whose phases are one tool each.
    fn plan_of(names: &[&str]) -> PlanTree {
        let effects: String = names
            .iter()
            .map(|name| format!("  - {{type: tool, name: {name}, {TOOL}}}\n"))
            .collect();
        compile_doc(&format!("effects:\n{effects}"))
    }

    fn record(index: usize, phases: &[(&str, f64, bool)]) -> HistoryRecord {
        let ts = format!("2026-01-01T{index:02}:00:00Z");
        HistoryRecord {
            v: FORMAT_VERSION,
            run_id: format!("r{index}"),
            document: "/doc.yml".to_string(),
            config: None,
            run_dir: None,
            // Every run a version of its own: the pool is the path's.
            document_hash: Some(format!("h{index}")),
            engine: None,
            label: None,
            started_at: ts.clone(),
            ended_at: ts,
            outcome: Outcome::Ok,
            wall_s: 1.0,
            resumed: false,
            effects_run: 1,
            tokens_sent: 0,
            tokens_received: 0,
            cost_usd: None,
            steps: BTreeMap::new(),
            phases: phases
                .iter()
                .map(|(name, wall_s, did_work)| {
                    let phase = PhaseRecord {
                        start_s: 0.0,
                        end_s: *wall_s,
                        did_work: *did_work,
                        tokens: None,
                        cost_usd: None,
                    };
                    (name.to_string(), phase)
                })
                .collect(),
        }
    }

    fn usual(name: &str, usual_s: f64, worked_runs: usize, runs: usize) -> PhaseUsual {
        PhaseUsual {
            name: name.to_string(),
            usual_s: (worked_runs > 0).then_some(usual_s),
            range_s: (worked_runs > 0).then_some((usual_s, usual_s)),
            worked_runs,
            runs,
            usual_tokens: None,
            usual_cost_usd: None,
        }
    }

    fn started(id: i64, path: &str, ts: &str) -> Event {
        Event::Start {
            ts: ts.to_string(),
            id: Some(id),
            path: path.to_string(),
            label: None,
        }
    }

    const NAMES: [&str; 10] = [
        "intake", "plan", "setup", "build", "check", "fix", "verify", "ship", "release", "report",
    ];

    /// The wall times of `design/fixtures/lanes/hist`'s ten runs, in
    /// seconds, in the order of [`NAMES`]; `fix` did work where it
    /// took more than an instant.
    const LANES_RUNS: [[f64; 10]; 10] = [
        [
            0.336, 18.808, 1.399, 40.515, 21.737, 16.568, 26.631, 0.794, 0.342, 0.212,
        ],
        [
            0.402, 20.260, 1.508, 46.796, 23.488, 0.003, 30.264, 0.859, 0.358, 0.253,
        ],
        [
            0.355, 23.401, 1.548, 51.396, 25.313, 0.004, 32.044, 0.906, 0.401, 0.249,
        ],
        [
            0.345, 18.436, 1.310, 41.195, 21.143, 13.827, 25.067, 0.745, 0.345, 0.233,
        ],
        [
            0.399, 22.347, 1.652, 49.196, 29.212, 0.004, 36.797, 1.053, 0.418, 0.261,
        ],
        [
            0.418, 21.041, 1.296, 40.228, 23.849, 0.003, 28.817, 0.857, 0.349, 0.212,
        ],
        [
            0.463, 23.211, 1.525, 45.181, 26.136, 17.525, 31.063, 1.010, 0.349, 0.223,
        ],
        [
            0.402, 20.558, 1.414, 41.975, 22.763, 0.003, 28.648, 0.864, 0.348, 0.220,
        ],
        [
            0.404, 24.897, 1.653, 53.235, 28.259, 19.794, 35.448, 1.091, 0.396, 0.304,
        ],
        [
            0.404, 20.146, 1.578, 46.113, 22.621, 0.003, 29.941, 0.843, 0.403, 0.249,
        ],
    ];

    /// `design/tui-design.md` §2.3's own example: at 17:48:02, 13.9 s
    /// into `build`, the ETA is 17:49:29, with `fix`, which did work in
    /// 4 runs of 10, named after it.
    #[test]
    fn the_lanes_run_ends_at_17_49_29_and_17s_later_if_fix_runs() {
        let plan = plan_of(&NAMES);
        let records: Vec<HistoryRecord> = LANES_RUNS
            .iter()
            .enumerate()
            .map(|(index, times)| {
                let phases: Vec<(&str, f64, bool)> = NAMES
                    .iter()
                    .zip(times)
                    .map(|(name, wall_s)| (*name, *wall_s, *wall_s > 0.1))
                    .collect();
                record(index, &phases)
            })
            .collect();
        let phases = phase_usuals(&records, &plan);
        let build = &phases[3];
        assert_eq!(
            (build.name.as_str(), build.worked_runs, build.runs),
            ("build", 10, 10)
        );
        assert!((build.usual_s.unwrap() - 45.647).abs() < 0.001);
        assert_eq!(build.range_s, Some((40.228, 53.235)));
        assert_eq!(
            phases[5].range_s,
            Some((13.827, 19.794)),
            "only the runs in which `fix` did work"
        );

        let done = |start: &str, end: &str| {
            json!({"value": "x", "meta": {
                "created_at": format!("2026-10-08T{start}Z"),
                "completed_at": format!("2026-10-08T{end}Z")
            }})
        };
        let state = json!({"prime": {
            "intake": done("17:47:25", "17:47:26"),
            "plan": done("17:47:26", "17:47:46"),
            "setup": done("17:47:46", "17:47:48"),
            "build": {"value": null, "meta": {
                "created_at": "2026-10-08T17:47:48.100Z", "completed_at": null
            }}
        }});
        let now = "2026-10-08T17:48:02Z";
        let mut model = RunModel::new();
        model.observe(&state, &plan, crate::model::ProcessState::Running);
        let eta = run_eta(&phases, &model, &plan);
        let utc = chrono::FixedOffset::east_opt(0).unwrap();
        assert_eq!(
            crate::format::format_clock_time(&eta.eta_ts(now).unwrap(), &utc).as_deref(),
            Some("17:49:29"),
            "{eta:?}"
        );
        let [fix] = &eta.rarer[..] else {
            panic!("{eta:?}");
        };
        assert_eq!(
            (fix.name.as_str(), fix.worked_runs, fix.runs),
            ("fix", 4, 10)
        );
        assert_eq!(crate::format::format_usual_time(fix.usual_s), "17s");
    }

    /// A phase's usual time is the median over the runs in which it did
    /// work, and only those.
    #[test]
    fn a_phase_that_did_nothing_in_a_run_adds_no_time_for_it() {
        let records: Vec<HistoryRecord> = [
            (0, 10.0, true),
            (1, 0.0, false),
            (2, 30.0, true),
            (3, 0.0, false),
        ]
        .iter()
        .map(|(index, wall_s, did_work)| record(*index, &[("fix", *wall_s, *did_work)]))
        .collect();
        let fix = PhaseUsual {
            range_s: Some((10.0, 30.0)),
            ..usual("fix", 20.0, 2, 4)
        };
        assert_eq!(fix.runs_text(), "runs 2 of 4");
        assert_eq!(phase_usuals(&records, &plan_of(&["fix"])), vec![fix]);
    }

    /// Failed runs aren't in the pool, the newest 20 successful ones
    /// are, and fewer than three are no history.
    #[test]
    fn the_pool_is_the_newest_twenty_successful_runs() {
        let plan = plan_of(&["a"]);
        let mut records: Vec<HistoryRecord> = (0..22)
            .map(|index| record(index, &[("a", if index < 2 { 900.0 } else { 5.0 }, true)]))
            .collect();
        records[21].outcome = Outcome::Failed;
        let a = PhaseUsual {
            range_s: Some((5.0, 900.0)),
            ..usual("a", 5.0, 20, 20)
        };
        assert_eq!(phase_usuals(&records, &plan), vec![a]);
        assert_eq!(phase_usuals(&records[2..4], &plan), Vec::new());
    }

    /// A record written before records kept their phases: what `steps`
    /// says of each, without the steps it folded into `(other)`.
    #[test]
    fn a_record_without_phases_reads_them_from_its_steps() {
        let step = |start_s: f64, end_s: f64| StepRecord {
            start_s,
            end_s,
            busy_s: 1.0,
            passes: 1,
            tokens_sent: None,
            tokens_received: None,
            cost_usd: None,
            ok: true,
        };
        let plan = compile_doc(&format!(
            "effects:\n  - {{type: tool, name: a, {TOOL}}}\n  - type: loop\n    name: drafts\n    each: {{in: input.items, as: item}}\n    body:\n        - {{type: tool, name: draft, {TOOL}}}\n"
        ));
        let records: Vec<HistoryRecord> = (0..3)
            .map(|index| {
                let mut old = record(index, &[]);
                old.steps = BTreeMap::from([
                    ("a".to_string(), step(0.0, 2.0)),
                    ("drafts".to_string(), step(2.0, 9.0)),
                    ("drafts.iter_*.draft".to_string(), step(2.0, 8.0)),
                    (crate::history::OTHER_STEP.to_string(), step(0.0, 50.0)),
                ]);
                old
            })
            .collect();
        assert_eq!(
            phase_usuals(&records, &plan),
            vec![usual("a", 2.0, 3, 3), usual("drafts", 7.0, 3, 3)]
        );
        // A loop with no pass did no work.
        let mut empty_loops = records;
        for old in &mut empty_loops {
            old.steps.remove("drafts.iter_*.draft");
        }
        assert_eq!(
            phase_usuals(&empty_loops, &plan)[1],
            usual("drafts", 0.0, 0, 3)
        );
        let read: HistoryRecord =
            serde_json::from_str(&serde_json::to_string(&empty_loops[0]).unwrap()).unwrap();
        assert!(read.phases.is_empty());
    }

    /// A decision whose branches only report isn't a phase; one with a
    /// step in a branch is.
    #[test]
    fn an_if_that_only_reports_is_not_a_phase() {
        let plan = compile_doc(&format!(
            "effects:\n  - type: if\n    name: say\n    if: {{mode: cel, expr: \"1 > 0\"}}\n    then:\n      - {{type: report, message: hello}}\n  - type: if\n    name: act\n    if: {{mode: cel, expr: \"1 > 0\"}}\n    then:\n      - {{type: tool, name: work, {TOOL}}}\n"
        ));
        assert_eq!(planned_phases(&plan), vec!["act".to_string()]);
    }

    /// `finished` ended 10 s ago, `running` started 5 s ago.
    fn model_running_the_second_phase() -> (RunModel, &'static str) {
        let mut model = RunModel::new();
        model.observe_event(&started(1, "prime.finished", "2026-01-01T00:00:00Z"));
        model.observe_event(&Event::End {
            ts: "2026-01-01T00:00:05Z".to_string(),
            id: Some(1),
            path: "prime.finished".to_string(),
            ok: true,
            ms: None,
            error: None,
            tokens_sent: None,
            tokens_received: None,
            tokens_cached_in: None,
            tokens_cache_write: None,
            cost_usd: None,
        });
        model.observe_event(&started(2, "prime.running", "2026-01-01T00:00:10Z"));
        (model, "2026-01-01T00:00:15Z")
    }

    /// The ETA of that run, and what is left of it.
    fn remaining(phases: &[PhaseUsual], names: &[&str]) -> (RunEta, Option<f64>) {
        let (model, now) = model_running_the_second_phase();
        let eta = run_eta(phases, &model, &plan_of(names));
        let left_s = eta.remaining_s(now);
        (eta, left_s)
    }

    #[test]
    fn half_the_runs_is_enough_to_count_in_the_eta() {
        let names = ["finished", "running", "half", "rare", "never", "rarer"];
        let (eta, left_s) = remaining(
            &[
                usual("finished", 100.0, 10, 10),
                usual("running", 12.0, 10, 10),
                usual("half", 3.0, 5, 10),
                usual("rare", 17.0, 4, 10),
                usual("never", 0.0, 0, 10),
                usual("rarer", 2.0, 1, 10),
            ],
            &names,
        );
        assert_eq!(left_s, Some(7.0 + 3.0));
        let named: Vec<&str> = eta.rarer.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(named, ["rare", "rarer"], "in plan order");
    }

    /// A phase past its usual time has nothing left, and takes nothing
    /// off what is still ahead.
    #[test]
    fn a_running_phase_past_its_usual_time_adds_nothing() {
        let names = ["finished", "running", "next"];
        let (_, left_s) = remaining(
            &[
                usual("finished", 5.0, 3, 3),
                usual("running", 2.0, 3, 3),
                usual("next", 4.0, 3, 3),
            ],
            &names,
        );
        assert_eq!(left_s, Some(4.0));
    }

    #[test]
    fn of_several_running_phases_the_largest_remainder_counts() {
        let (mut model, now) = model_running_the_second_phase();
        model.observe_event(&started(3, "prime.beside", "2026-01-01T00:00:10Z"));
        let phases = [
            usual("finished", 5.0, 3, 3),
            usual("running", 12.0, 3, 3),
            usual("beside", 25.0, 3, 3),
        ];
        let plan = plan_of(&["finished", "running", "beside"]);
        let eta = run_eta(&phases, &model, &plan);
        assert_eq!(eta.remaining_s(now), Some(20.0));
    }

    /// A phase the run went past without starting it isn't ahead.
    #[test]
    fn a_phase_the_run_went_past_is_not_waiting() {
        let phases = [
            usual("finished", 5.0, 3, 3),
            usual("skipped", 60.0, 3, 3),
            usual("skipped_rare", 60.0, 1, 3),
            usual("running", 12.0, 3, 3),
        ];
        let (eta, left_s) = remaining(&phases, &["finished", "skipped", "skipped_rare", "running"]);
        assert_eq!(left_s, Some(7.0));
        assert_eq!(eta.rarer, Vec::new());
    }

    #[test]
    fn there_is_no_eta_with_no_usual_time_or_no_run_left() {
        let (mut model, now) = model_running_the_second_phase();
        let plan = plan_of(&["finished", "running"]);
        assert_eq!(run_eta(&[], &model, &plan).eta_ts(now), None);
        let unknown = [usual("running", 0.0, 0, 10)];
        assert_eq!(run_eta(&unknown, &model, &plan), RunEta::default());
        let known = [usual("running", 12.0, 10, 10)];
        assert!(run_eta(&known, &model, &plan).eta_ts(now).is_some());
        model.observe_event(&Event::RunEnd {
            ts: now.to_string(),
            ok: true,
            error: None,
            signal: None,
        });
        assert_eq!(run_eta(&known, &model, &plan), RunEta::default());
    }

    fn record_with_sums(index: usize, sums: &[(&str, Option<u64>, Option<f64>)]) -> HistoryRecord {
        let phases: Vec<(&str, f64, bool)> =
            sums.iter().map(|(name, _, _)| (*name, 1.0, true)).collect();
        let mut record = record(index, &phases);
        for (name, tokens, cost_usd) in sums {
            let phase = record.phases.get_mut(*name).unwrap();
            (phase.tokens, phase.cost_usd) = (*tokens, *cost_usd);
        }
        record
    }

    fn usual_sums(records: &[HistoryRecord], name: &str) -> (Option<u64>, Option<f64>) {
        let phases = phase_usuals(records, &plan_of(&["a", "b"]));
        let phase = phases.iter().find(|phase| phase.name == name).unwrap();
        (phase.usual_tokens, phase.usual_cost_usd)
    }

    #[test]
    fn usual_tokens_are_the_lower_median_of_the_runs_with_sums() {
        let mut records: Vec<HistoryRecord> = [40, 10, 30, 20]
            .iter()
            .enumerate()
            .map(|(i, n)| record_with_sums(i, &[("a", Some(*n), Some(*n as f64))]))
            .collect();
        assert_eq!(usual_sums(&records, "a"), (Some(20), Some(20.0)));
        assert_eq!(usual_sums(&records, "b"), (None, None));

        // A record written before the sums counts for the times alone.
        records.push(record_with_sums(4, &[("a", None, None)]));
        assert_eq!(usual_sums(&records, "a"), (Some(20), Some(20.0)));
        records.drain(..2);
        assert_eq!(usual_sums(&records, "a"), (None, None));
        let phases = phase_usuals(&records, &plan_of(&["a", "b"]));
        assert_eq!(phases[0].usual_s, Some(1.0));
    }

    #[test]
    fn a_decision_counts_under_the_phase_before_it() {
        let plan = compile_doc(&format!(
            "effects:\n  - {{type: if, name: early, if: {{mode: cel, expr: \"true\"}}, then: [{{type: report, message: x}}]}}\n  - {{type: tool, name: a, {TOOL}}}\n  - {{type: tool, name: b, {TOOL}}}\n  - {{type: if, name: late, if: {{mode: cel, expr: \"true\"}}, then: [{{type: report, message: x}}]}}\n"
        ));
        let owners = phase_owners(&plan);
        let owner = |name: &str| owners.get(name).map(String::as_str);
        assert_eq!(
            [owner("early"), owner("a"), owner("b"), owner("late")],
            [Some("a"), Some("a"), Some("b"), Some("b")]
        );
    }

    #[test]
    fn a_record_without_sums_reads_and_writes_as_before() {
        let old = json!({"start_s": 0.0, "end_s": 1.0, "did_work": true});
        let phase: PhaseRecord = serde_json::from_value(old.clone()).unwrap();
        assert_eq!((phase.tokens, phase.cost_usd), (None, None));
        assert_eq!(serde_json::to_value(phase).unwrap(), old);
    }
}
