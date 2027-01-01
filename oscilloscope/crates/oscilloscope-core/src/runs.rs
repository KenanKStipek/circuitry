//! The Runs screen's own model (`tui-design.md` §2.5): every run osi
//! knows of in three groups, and what each run's rows say. The track,
//! the lanes and the calls are the Flow's ([`crate::track`]).

use std::collections::{BTreeMap, HashSet};

use serde_json::Value;

use crate::asking_runs::AskingRun;
use crate::clock::{RunClock, epoch_s};
use crate::format::{format_about_usual_time, format_duration};
use crate::history::{HistoryRecord, Outcome};
use crate::model::{NodeMeta, RunModel, RunStatus, StatusKind};
use crate::phase::PhaseUsual;
use crate::plan::PlanTree;
use crate::rail::{Ctx, pass_display_name};
use crate::render::{Header, RenderState, Row, RowKind, Unanswered, row_kind_for};
use crate::screens::SignalLastFinished;
use crate::spending::SpendingSource;
use crate::timeline::Timeline;
use crate::track::{Doing, OpenRow, Track, is_live};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunState {
    Running,
    /// A question to a person is open, and nothing else goes on.
    Waits,
    /// It isn't there any more, and goes on with an answer.
    Paused,
    Ended,
    Failed,
}

impl RunState {
    pub fn is_going(self) -> bool {
        matches!(self, RunState::Running | RunState::Waits | RunState::Paused)
    }
}

/// A step that failed.
#[derive(Debug, Clone, PartialEq)]
pub struct FailedStep {
    /// The innermost pass it ran in, else the step: `coverage`.
    pub name: String,
    /// `check › coverage repo-b`.
    pub place: String,
    pub error: Option<String>,
    pub handled: bool,
    pub failed_at: Option<String>,
}

/// A run of the first two groups.
#[derive(Debug, Clone)]
pub struct RunBlock {
    /// The run's id, or its state file's path before the id is known:
    /// what the cursor stays on when the rows move.
    pub key: String,
    /// See [`run_names`].
    pub name: String,
    pub document: String,
    pub state: RunState,
    pub header: Header,
    pub started_at: Option<String>,
    pub ended_at: Option<String>,
    pub track: Track,
    pub failed: Vec<FailedStep>,
    /// What its last `report` said, unless the run failed.
    pub said: Option<String>,
    pub last_finished: Option<SignalLastFinished>,
    /// `None` for a run whose start isn't known.
    pub clock: Option<RunClock>,
    /// It was started without files that say how it goes. That it asks is all that is known.
    pub is_only_asking: bool,
}

impl RunBlock {
    /// Whatever else goes on in it.
    pub fn asks(&self) -> bool {
        self.header.is_for_a_person()
    }
}

/// The block of a run that nothing but the folder of questions knows.
pub fn asking_block(run: &AskingRun, name: String, now: &str) -> RunBlock {
    let engine = run.engine.as_deref().unwrap_or_default();
    let document = run.document.as_ref().map(|path| path.to_string_lossy());
    let document = document.map_or_else(|| "—".to_string(), |path| file_name(&path));
    let mut header = crate::render::build(
        &document,
        engine,
        &PlanTree::empty(),
        &mut RunModel::new(),
        None,
        crate::model::ProcessState::Running,
        0.0,
        now,
        &[],
    )
    .header;
    header.run_id = Some(run.run_id.clone());
    header.status = match run.is_paused {
        true => RunStatus::Paused,
        false => RunStatus::Waits,
    };
    header.waits.cannot_go_on.clone_from(&run.cannot_go_on);
    header.waits.begins_again.clone_from(&run.begins_again);
    let open = run.questions.iter().map(|question| {
        let asked_at = question.asked_at.clone().unwrap_or_default();
        Unanswered {
            path: question.step.clone(),
            waited_s: seconds_between(&asked_at, now).unwrap_or(0.0).max(0.0),
            asked_at,
            form: Some(question.clone()),
        }
    });
    header.waits.open = open.collect();
    let asked = header.waits.open.iter();
    let asked = asked.filter_map(|open| epoch_s(&open.asked_at));
    let asked_s = asked.reduce(f64::min);
    let clock = run.started_at.as_deref().and_then(epoch_s);
    let clock = clock.zip(epoch_s(now));
    let clock = clock.map(|(start_s, now_s)| RunClock::unknown(start_s, now_s, asked_s));
    RunBlock {
        key: run.run_id.clone(),
        name,
        document,
        state: match run.is_paused {
            true => RunState::Paused,
            false => RunState::Waits,
        },
        header,
        started_at: run.started_at.clone(),
        ended_at: None,
        track: Track::default(),
        failed: Vec::new(),
        said: None,
        last_finished: None,
        clock,
        is_only_asking: true,
    }
}

/// Which run a block is for.
#[derive(Debug, Clone, PartialEq)]
pub struct RunIdentity {
    pub key: String,
    pub name: String,
    pub document: String,
    /// Its registry entry's own ending, for a run whose files are gone.
    pub recorded_end: Option<crate::registry::RunEnd>,
}

/// One run's block, from what the Flow draws it from.
#[allow(clippy::too_many_arguments)]
pub fn build_block(
    identity: RunIdentity,
    rendered: RenderState,
    mut track: Track,
    timeline: &Timeline,
    plan: &PlanTree,
    model: &RunModel,
    state: Option<&Value>,
    now: &str,
) -> RunBlock {
    let RenderState {
        mut header,
        rows,
        unfolded_rows,
        ..
    } = rendered;
    track.move_lone_agent_into_its_row();
    let empty = Value::Null;
    let flat = model.flatten_run_state(state.unwrap_or(&empty));
    let end = identity.recorded_end;
    let state_of_run = match (header.status, &end) {
        (RunStatus::Ok, _) => RunState::Ended,
        (RunStatus::Running, None) => RunState::Running,
        (RunStatus::Waits, None) => RunState::Waits,
        // Its process has gone, and an entry can say so.
        (RunStatus::Paused, _) => RunState::Paused,
        (RunStatus::Running | RunStatus::Waits, Some(end)) if end.ok => RunState::Ended,
        _ => RunState::Failed,
    };
    if !state_of_run.is_going() {
        header.waits.open.clear();
    }
    // A failed run's row says what failed instead.
    let said = (state_of_run != RunState::Failed)
        .then(|| match model.latest_report() {
            Some(report) => Some(report.message.as_str()),
            None => report_in_state(&flat, plan),
        })
        .flatten()
        .map(|message| message.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|text| !text.is_empty());
    let ended_at = header.run_end_ts.clone().or(end.map(|end| end.ended_at));
    let input = SpendingSource {
        rows: &unfolded_rows,
        flat: &flat,
        plan,
        header: &header,
        state,
        model,
        now,
    }
    .input();
    let ended_s = match state_of_run {
        state if state.is_going() => None,
        _ => ended_at.as_deref().and_then(epoch_s),
    };
    let start_s = header.run_start_ts.as_deref().and_then(epoch_s);
    let clock = start_s.map(|start_s| {
        let usual = &header.history_phases;
        let paused = &header.waits.paused;
        RunClock::new(start_s, ended_s, &track, timeline, usual, input, paused)
    });
    RunBlock {
        key: identity.key,
        name: identity.name,
        document: identity.document,
        state: state_of_run,
        started_at: header.run_start_ts.clone(),
        ended_at,
        clock,
        failed: failed_steps(&unfolded_rows, &flat, plan, &header, state, model, now),
        said,
        last_finished: crate::screens::last_finished_row(
            &rows,
            &flat,
            plan,
            model,
            state,
            header.run_start_ts.as_deref(),
        ),
        track,
        header,
        is_only_asking: false,
    }
}

/// The last report's message as the state has it, for a run without an
/// events file.
fn report_in_state<'a>(flat: &BTreeMap<String, NodeMeta<'a>>, plan: &PlanTree) -> Option<&'a str> {
    let ended = flat.iter().filter_map(|(path, node)| {
        let at = crate::diff::parse_instant(node.completed_at.as_deref()?)?;
        (row_kind_for(path, plan, flat) == RowKind::Report).then_some((at, node.value))
    });
    let (_, last) = ended.max_by_key(|(at, _)| *at)?;
    last.get("message")?.as_str()
}

/// A run of the history that isn't among the finished ones.
#[derive(Debug, Clone, PartialEq)]
pub struct EarlierRun {
    pub key: String,
    pub name: String,
    pub document: String,
    pub outcome: Outcome,
    pub ended_at: String,
    pub wall_s: f64,
    pub tokens: u64,
    pub cost_usd: Option<f64>,
    pub effects: u64,
    pub run_dir: Option<String>,
    /// Its run directory is still there, so `enter` can open it.
    pub openable: bool,
}

#[derive(Debug, Clone, Default)]
pub struct RunsScreen {
    pub running: Vec<RunBlock>,
    pub finished: Vec<RunBlock>,
    pub earlier: Vec<EarlierRun>,
    /// Why the folder of questions can't be read.
    pub trouble: Option<String>,
}

impl RunsScreen {
    /// The three groups in their order: running runs first started
    /// first, behind those that ask, the others latest end first.
    pub fn new(blocks: Vec<RunBlock>, earlier: Vec<EarlierRun>) -> Self {
        let instant = |ts: &Option<String>| ts.as_deref().and_then(crate::diff::parse_instant);
        let (mut running, mut finished): (Vec<_>, Vec<_>) =
            blocks.into_iter().partition(|block| block.state.is_going());
        running.sort_by_key(|run| {
            let started = instant(&run.started_at);
            (!run.asks(), started.is_none(), started)
        });
        finished.sort_by_key(|run| std::cmp::Reverse(instant(&run.ended_at)));
        RunsScreen {
            running,
            finished,
            earlier,
            trouble: None,
        }
    }

    /// The runs that ask, whatever else goes on in them: those on top.
    pub fn asking(&self) -> impl Iterator<Item = &RunBlock> {
        self.running.iter().filter(|run| run.asks())
    }

    pub fn count(&self, state: RunState) -> usize {
        let blocks = self.running.iter().chain(&self.finished);
        blocks.filter(|run| run.state == state).count()
    }

    /// Every run's key, from the top.
    pub fn keys(&self) -> Vec<&str> {
        let blocks = self.running.iter().chain(&self.finished);
        blocks
            .map(|run| run.key.as_str())
            .chain(self.earlier.iter().map(|run| run.key.as_str()))
            .collect()
    }

    /// The newest finished step across the runs, with its run's name.
    pub fn newest_finished(&self) -> Option<(String, SignalLastFinished)> {
        let blocks = self.running.iter().chain(&self.finished);
        let entries: Vec<_> = blocks
            .map(|run| (run.name.clone(), run.last_finished.clone()))
            .collect();
        crate::multi::newest_finished_across_runs(&entries)
    }
}

/// The history's runs, latest end first, without those `shown` in the
/// groups above.
pub fn earlier_runs(
    records: &[HistoryRecord],
    shown: &HashSet<String>,
    run_dir_exists: &dyn Fn(&str) -> bool,
) -> Vec<EarlierRun> {
    let named = records.iter().map(|record| NamedRun {
        label: record.label.as_deref(),
        document: Some(&record.document),
        run_id: Some(&record.run_id),
    });
    let names = run_names(&named.collect::<Vec<_>>());
    let mut runs: Vec<EarlierRun> = records
        .iter()
        .zip(names)
        .filter(|(record, _)| !shown.contains(&record.run_id))
        .map(|(record, name)| {
            let document = file_name(&record.document);
            EarlierRun {
                key: record.run_id.clone(),
                name,
                document,
                outcome: record.outcome,
                ended_at: record.ended_at.clone(),
                wall_s: record.wall_s,
                tokens: record.tokens_sent + record.tokens_received,
                cost_usd: record.cost_usd,
                effects: record.effects_run,
                run_dir: record.run_dir.clone(),
                openable: record.run_dir.as_deref().is_some_and(run_dir_exists),
            }
        })
        .collect();
    runs.sort_by_key(|run| std::cmp::Reverse(crate::diff::parse_instant(&run.ended_at)));
    runs
}

pub fn file_name(path: &str) -> String {
    let name = std::path::Path::new(path).file_name();
    name.map_or_else(|| path.to_string(), |n| n.to_string_lossy().into_owned())
}

/// Each run's DOCUMENT: the file's name, with its directory's in front
/// where another of the runs has a different file of that name. `—` for
/// a run whose document isn't known yet.
pub fn document_labels(documents: &[Option<&str>]) -> Vec<String> {
    let label = |document: &&str| {
        let name = file_name(document);
        let mut others = documents.iter().flatten();
        if !others.any(|other| other != document && file_name(other) == name) {
            return name;
        }
        let directory = std::path::Path::new(document).parent();
        match directory.and_then(|dir| dir.file_name()) {
            Some(directory) => format!("{}/{name}", directory.to_string_lossy()),
            None => name,
        }
    };
    let labels = documents
        .iter()
        .map(|document| document.as_ref().map(label));
    labels
        .map(|label| label.unwrap_or_else(|| "—".to_string()))
        .collect()
}

/// What a run's name is made of.
#[derive(Debug, Clone, Copy)]
pub struct NamedRun<'a> {
    pub label: Option<&'a str>,
    pub document: Option<&'a str>,
    pub run_id: Option<&'a str>,
}

/// The RUN column. A run has its label, with the generated name behind
/// it where another of `runs` has the same one (`change · misty-spruce`:
/// the engines label a run started without `--label` with the document's
/// `name:`). A run without a label has its document's file name and the
/// generated name.
pub fn run_names(runs: &[NamedRun]) -> Vec<String> {
    let ids: Vec<_> = runs.iter().map(|run| (run.label, run.run_id)).collect();
    let distinct = crate::names::disambiguated_names(&ids);
    runs.iter()
        .zip(distinct)
        .map(|(run, distinct)| {
            if let (Some(_), Some(name)) = (run.label, &distinct) {
                return name.clone();
            }
            let name = run.document.map_or_else(|| "—".to_string(), file_name);
            let stem = name.strip_suffix(".yml").or(name.strip_suffix(".yaml"));
            let stem = stem.unwrap_or(&name);
            match distinct {
                Some(generated) => format!("{stem} · {generated}"),
                None => stem.to_string(),
            }
        })
        .collect()
}

/// The steps that failed, in plan order: the calls themselves, not the
/// loops and phases a failure passed through.
#[allow(clippy::too_many_arguments)]
pub fn failed_steps(
    rows: &[Row],
    flat: &BTreeMap<String, NodeMeta>,
    plan: &PlanTree,
    header: &Header,
    state: Option<&Value>,
    model: &RunModel,
    now: &str,
) -> Vec<FailedStep> {
    let ctx = Ctx {
        flat,
        plan,
        unfolded_rows: rows,
        header,
        state,
        model,
        now,
    };
    let failed: Vec<&Row> = rows
        .iter()
        .filter(|r| {
            matches!(
                r.status.kind,
                StatusKind::Failed | StatusKind::FailedHandled
            )
        })
        .collect();
    let has_failed_child = |path: &str| {
        failed.iter().any(|r| {
            r.path
                .strip_prefix(path)
                .is_some_and(|rest| rest.starts_with('.'))
        })
    };
    failed
        .iter()
        .filter(|row| !has_failed_child(&row.path))
        .filter_map(|row| {
            let relative = row.path.strip_prefix("prime.")?;
            let (phase, below) = relative.split_once('.').unwrap_or((relative, ""));
            let mut path = format!("prime.{phase}");
            let mut passes = Vec::new();
            for part in below.split('.').filter(|part| !part.is_empty()) {
                let index = part.strip_prefix("iter_").and_then(|n| n.parse().ok());
                if let Some(index) = index {
                    passes.insert(0, pass_display_name(&path, index, &ctx));
                }
                path = format!("{path}.{part}");
            }
            let step = relative.rsplit('.').next().unwrap_or(relative);
            let name = passes.first().cloned().unwrap_or_else(|| step.to_string());
            let place = match (passes.is_empty(), below.is_empty()) {
                (false, _) => format!("{phase} › {}", passes.join(" ")),
                (true, false) => format!("{phase} › {step}"),
                (true, true) => phase.to_string(),
            };
            Some(FailedStep {
                name,
                place,
                error: flat.get(&row.path).and_then(|node| node.error.clone()),
                handled: row.status.kind == StatusKind::FailedHandled,
                failed_at: flat
                    .get(&row.path)
                    .and_then(|node| node.completed_at.clone())
                    .or_else(|| Some(model.last_step_interval(&row.path)?.end_ts.clone())),
            })
        })
        .collect()
}

/// Where a run is, for the track drawn as one row: `7/10`, and the
/// phase it is in with its time so far and its usual one.
#[derive(Debug, Clone, PartialEq)]
pub struct Place {
    pub at: usize,
    pub of: usize,
    /// Its name, time and status. None once every phase is over.
    pub phase: Option<(String, String, StatusKind)>,
}

pub fn place(track: &Track, usual: &[PhaseUsual]) -> Place {
    let of = track.phases.len();
    let failed = || {
        track
            .phases
            .iter()
            .position(|p| p.status == StatusKind::Failed)
    };
    let running = track.phases.iter().position(|p| is_live(p.status));
    let Some(index) = running.or_else(failed) else {
        let over = |status| matches!(status, StatusKind::Done | StatusKind::FailedHandled);
        let at = track.phases.iter().filter(|p| over(p.status)).count();
        return Place {
            at,
            of,
            phase: None,
        };
    };
    let phase = &track.phases[index];
    let mut time = phase.time_s.map(format_duration).unwrap_or_default();
    if phase.status == StatusKind::Asks {
        time = "waits".to_string();
    } else if running.is_some() {
        if let Some(usual_s) = usual_of(&phase.name, usual).and_then(|u| u.usual_s) {
            time.push_str(&format!(" of {}", format_about_usual_time(usual_s)));
        }
    }
    Place {
        at: index + 1,
        of,
        phase: Some((phase.name.clone(), time, phase.status)),
    }
}

fn usual_of<'a>(name: &str, usual: &'a [PhaseUsual]) -> Option<&'a PhaseUsual> {
    usual.iter().find(|u| u.name == name)
}

/// The phases still ahead, each with its usual time: `("fix", "~17s in
/// 4 of 10")`. A phase that did work in most runs has the time alone.
pub fn ahead(track: &Track, usual: &[PhaseUsual]) -> Vec<(String, String)> {
    let current = track.phases.iter().rposition(|p| is_live(p.status));
    let ahead = track.phases.iter().skip(current.map_or(0, |i| i + 1));
    ahead
        .filter(|phase| phase.time_s.is_none())
        .map(|phase| {
            let figure = usual_of(&phase.name, usual).and_then(|u| Some((u, u.usual_s?)));
            let text = figure.map_or_else(String::new, |(u, usual_s)| {
                let time = format_about_usual_time(usual_s);
                if u.worked_runs * 2 >= u.runs {
                    time
                } else {
                    format!("{time} in {} of {}", u.worked_runs, u.runs)
                }
            });
            (phase.name.clone(), text)
        })
        .collect()
}

/// A row for each innermost lane of the running phases.
#[derive(Debug, Clone, PartialEq)]
pub struct LaneRow<'a> {
    /// `inspect › repo-a`.
    pub name: String,
    pub row: &'a OpenRow,
    /// The loop its passes are done in and `3 of 10`.
    pub passes: Option<(&'a str, &'a str)>,
    pub running: Vec<&'a OpenRow>,
}

impl LaneRow<'_> {
    pub fn longest(&self) -> Option<&OpenRow> {
        longest(&self.running)
    }
}

/// The call of `calls` running longest, the first of those whose times
/// read the same to a tenth of a second.
pub fn longest<'a>(calls: &[&'a OpenRow]) -> Option<&'a OpenRow> {
    let time = |call: &OpenRow| (call.time_s.unwrap_or(0.0) * 10.0).round();
    calls.iter().copied().reduce(
        |best, call| {
            if time(call) > time(best) { call } else { best }
        },
    )
}

pub fn lane_rows(track: &Track) -> Vec<LaneRow<'_>> {
    let mut out = Vec::new();
    for opened in &track.opened {
        push_lanes(&opened.rows, "", &mut out);
    }
    out
}

fn push_lanes<'a>(rows: &'a [OpenRow], above: &str, out: &mut Vec<LaneRow<'a>>) {
    // What asks has a row of its own.
    let works = |row: &&OpenRow| is_live(row.status) && row.status != StatusKind::Asks;
    for row in rows.iter().filter(works) {
        let name = if above.is_empty() {
            row.name.clone()
        } else {
            format!("{above} › {}", row.name)
        };
        let is_call = |row: &OpenRow| matches!(row.doing, Doing::Call(..));
        if !is_call(row) && row.children.iter().any(|child| !is_call(child)) {
            push_lanes(&row.children, &name, out);
            continue;
        }
        let passes = match &row.doing {
            Doing::Steps(steps) => steps
                .iter()
                .find(|step| is_live(step.status))
                .and_then(|step| Some((step.name.as_str(), step.count.as_deref()?))),
            _ => None,
        };
        let calls = if is_call(row) {
            std::slice::from_ref(row)
        } else {
            &row.children
        };
        out.push(LaneRow {
            name,
            row,
            passes,
            running: calls.iter().filter(|call| is_live(call.status)).collect(),
        });
    }
}

/// How long ago `ts` was, or how far ahead it is: whole seconds.
pub fn seconds_between(from: &str, to: &str) -> Option<f64> {
    let (from, to) = (
        crate::diff::parse_instant(from)?,
        crate::diff::parse_instant(to)?,
    );
    Some((to - from).num_milliseconds() as f64 / 1000.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block(key: &str, state: RunState, started: &str, ended: Option<&str>) -> RunBlock {
        let rendered = crate::render::build(
            "doc.yml",
            "cof",
            &PlanTree::empty(),
            &mut RunModel::new(),
            None,
            crate::model::ProcessState::Running,
            0.0,
            started,
            &[],
        );
        RunBlock {
            key: key.to_string(),
            name: key.to_string(),
            document: "doc.yml".to_string(),
            state,
            header: rendered.header,
            started_at: Some(started.to_string()),
            ended_at: ended.map(str::to_string),
            track: Track::default(),
            failed: Vec::new(),
            said: None,
            last_finished: None,
            clock: None,
            is_only_asking: false,
        }
    }

    #[test]
    fn running_runs_come_first_started_first_and_finished_ones_latest_end_first() {
        let screen = RunsScreen::new(
            vec![
                block("late", RunState::Running, "2026-01-01T00:02:00Z", None),
                block(
                    "old end",
                    RunState::Ended,
                    "2026-01-01T00:00:00Z",
                    Some("2026-01-01T00:03:00Z"),
                ),
                block("early", RunState::Running, "2026-01-01T00:01:00Z", None),
                block(
                    "new end",
                    RunState::Failed,
                    "2026-01-01T00:00:00Z",
                    // 00:04 in UTC: compared as an instant, not as text.
                    Some("2026-01-01T02:04:00+02:00"),
                ),
            ],
            Vec::new(),
        );
        assert_eq!(screen.keys(), ["early", "late", "new end", "old end"]);
        assert_eq!(screen.count(RunState::Running), 2);
        assert_eq!(screen.count(RunState::Ended), 1);
        assert_eq!(screen.count(RunState::Failed), 1);
    }

    #[test]
    fn runs_that_ask_come_first_whatever_else_goes_on_in_them() {
        let now = "2026-01-01T00:10:00Z";
        let asking = AskingRun {
            run_id: "asks".to_string(),
            started_at: Some("2026-01-01T00:05:00Z".to_string()),
            document: Some("flows/ship.yml".into()),
            questions: vec![crate::asking_runs::OpenQuestion {
                step: "prime.ship.go".to_string(),
                question: "Ship it?".to_string(),
                asked_at: Some("2026-01-01T00:06:48Z".to_string()),
                ..Default::default()
            }],
            ..Default::default()
        };
        let asks = asking_block(&asking, "Delivery".to_string(), now);
        assert_eq!(
            (asks.state, asks.document.as_str()),
            (RunState::Waits, "ship.yml")
        );
        assert_eq!(asks.header.waits.open[0].waited_s, 192.0);
        // One in which another branch works.
        let mut works = block("works", RunState::Running, "2026-01-01T00:07:00Z", None);
        works.header.waits = asks.header.waits.clone();
        let early = block("early", RunState::Running, "2026-01-01T00:00:00Z", None);
        let screen = RunsScreen::new(vec![early, works, asks], Vec::new());
        assert_eq!(screen.keys(), ["asks", "works", "early"]);
        assert_eq!(screen.asking().count(), 2);
        assert_eq!(screen.count(RunState::Running), 2);
        assert_eq!(screen.count(RunState::Waits), 1);
    }

    #[test]
    fn a_run_that_ends_moves_once_to_the_top_of_the_finished_ones() {
        let at = |m: u32| format!("2026-01-01T00:0{m}:00Z");
        let others = || {
            vec![
                block("b", RunState::Running, &at(2), None),
                block("c", RunState::Failed, &at(0), Some(&at(3))),
            ]
        };
        let with = |a: RunBlock| {
            let mut blocks = others();
            blocks.push(a);
            RunsScreen::new(blocks, Vec::new())
        };
        let before = with(block("a", RunState::Running, &at(1), None));
        assert_eq!(before.keys(), ["a", "b", "c"]);
        let after = with(block("a", RunState::Ended, &at(1), Some(&at(4))));
        assert_eq!(after.keys(), ["b", "a", "c"]);
    }

    #[test]
    fn a_run_without_a_label_has_its_document_and_generated_name() {
        let run = |label, document, run_id| NamedRun {
            label,
            document,
            run_id,
        };
        let generated = |id| crate::names::display_name(None, Some(id)).unwrap();
        let change = Some("/a/change.yml");
        let names = run_names(&[
            run(Some("Cart totals"), change, Some("a")),
            run(None, change, Some("b")),
            // `name: change` in the document, and no `--label`.
            run(Some("change"), change, Some("c")),
            run(Some("change"), change, Some("f")),
            run(Some("nightly"), change, Some("d")),
            run(Some("nightly"), change, Some("e")),
            run(None, change, None),
            run(None, None, None),
        ]);
        let wanted = [
            "Cart totals".to_string(),
            format!("change · {}", generated("b")),
            format!("change · {}", generated("c")),
            format!("change · {}", generated("f")),
            format!("nightly · {}", generated("d")),
            format!("nightly · {}", generated("e")),
            "change".to_string(),
            "—".to_string(),
        ];
        assert_eq!(names, wanted);
    }

    #[test]
    fn a_document_has_its_directory_only_where_another_file_has_its_name() {
        let documents = [
            Some("/a/triage.yml"),
            Some("/b/triage.yml"),
            Some("/b/triage.yml"),
            Some("/c/digest.yml"),
            None,
        ];
        let labels = document_labels(&documents);
        let wanted = [
            "a/triage.yml",
            "b/triage.yml",
            "b/triage.yml",
            "digest.yml",
            "—",
        ];
        assert_eq!(labels, wanted);
    }
}
