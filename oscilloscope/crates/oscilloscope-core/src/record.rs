//! The Tape's record of the whole run (`design/tui-design.md` §2.1,
//! issue #956): a row per phase that has started, the steps in it, the
//! calls running now and the phases still ahead.

use crate::level::is_under;
use crate::model::{NodeMeta, RowStatus, StatusKind, step_tokens_so_far};
use crate::names::{display_width, truncate_display_width};
use crate::observe::ReportLevel;
use crate::rail::Ctx;
use crate::render::{Row, RowKind};
use crate::track::{AgentCall, Doing, LONE_AGENT_CALLS, OpenRow, TrackCtx};
use crate::transcript::{StepTranscript, ToolKind, TranscriptView};
use chrono::{DateTime, FixedOffset};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Record {
    /// The phases that have started, first started first.
    pub phases: Vec<RecordPhase>,
    /// How many phases the run has, started or not.
    pub phase_count: usize,
    /// The place of the running phase in the plan, from 1.
    pub running_phase: Option<usize>,
    /// The calls running, first started first.
    pub now: Vec<RecordStep>,
    /// The only running call, when it is an agent with a live record.
    pub lone_agent: Option<RecordAgent>,
    pub ahead: Vec<AheadPhase>,
    pub handled_failures: usize,
    /// The phases' steps in the order they are handed rows.
    pub ranked: Vec<(usize, usize)>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RecordPhase {
    pub path: String,
    pub name: String,
    pub status: StatusKind,
    pub started: Option<String>,
    pub time_s: Option<f64>,
    /// Its figures over the past runs.
    pub usual: Option<crate::phase::PhaseUsual>,
    /// Its own `description:`.
    pub description: Option<String>,
    pub tokens: Option<u64>,
    pub cost: StepCost,
    /// `22 prompts · 9 tools`.
    pub made_of: String,
    pub failed: usize,
    /// The phase is one call, which has no row under it: what it did.
    pub own_call: Option<RecordStep>,
    /// Finished, first started first.
    pub steps: Vec<RecordStep>,
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct StepCost {
    /// `None` when nothing reported a price.
    pub usd: Option<f64>,
    pub is_lower_bound: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepKind {
    Prompt,
    Agent,
    Tool,
    /// `took_else`: the branch the decision took.
    Decision {
        took_else: bool,
    },
    Report {
        warning: bool,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct RecordStep {
    pub path: String,
    pub kind: StepKind,
    pub status: StatusKind,
    /// `repo-a`: the passes and branches the step is in.
    pub lanes: Vec<String>,
    pub name: String,
    pub started: Option<String>,
    pub time_s: Option<f64>,
    pub tokens: Option<u64>,
    pub usual_tokens: Option<u64>,
    pub cost: StepCost,
    /// `exit 1`, on a failed step whose code is known.
    pub exit: Option<String>,
    /// What came of it; of a running call, what it is doing.
    pub result: String,
    /// A prompt's line under its row, with previews on.
    pub preview: Option<Preview>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Preview {
    pub text: String,
    /// The end of the reply so far, not the start of the text sent.
    pub is_reply_tail: bool,
}

/// An agent running alone: its row in the record, and its tool calls,
/// which [`add_transcript`] reads.
#[derive(Debug, Clone, PartialEq)]
pub struct RecordAgent {
    /// Its result is its turn and its context.
    pub step: RecordStep,
    /// Its phase's place in [`Record::phases`].
    pub phase: usize,
    /// How many of the phase's steps started before it; `None` when it
    /// is the phase, whose row is then its own.
    pub after_steps: Option<usize>,
    /// Its finished calls, latest last.
    pub calls: Vec<CallRow>,
    /// Its open calls, latest last.
    pub open_calls: Vec<AgentCall>,
    /// All the calls of its session; `None` when nothing counts them.
    pub calls_made: Option<u64>,
    /// How many its live record counts.
    counted: Option<u64>,
    transcript: Option<StepTranscript>,
}

/// A row under an agent running alone.
#[derive(Debug, Clone, PartialEq)]
pub enum CallRow {
    Call(AgentCall),
    /// Reads and searches that followed each other.
    Reads {
        count: usize,
        started: Option<String>,
        /// What they took together.
        time_s: Option<f64>,
    },
}

impl RecordAgent {
    /// The rows for its latest calls in `room` rows, and the text of the
    /// one above them that counts the calls without a row. `open_shown`
    /// open calls have theirs on Now.
    pub fn latest_calls(&self, room: usize, open_shown: usize) -> (Option<String>, &[CallRow]) {
        let from = |rows: usize| self.calls.len() - rows;
        let mut rows = self.calls.len().min(LONE_AGENT_CALLS).min(room);
        if rows == room && self.earlier_text(from(rows), open_shown).is_some() {
            rows = rows.saturating_sub(1);
        }
        let earlier = self
            .earlier_text(from(rows), open_shown)
            .filter(|_| room > 0);
        (earlier, &self.calls[from(rows)..])
    }

    /// What counts the calls before the row `from` and the open ones not
    /// shown, if there are any.
    fn earlier_text(&self, from: usize, open_shown: usize) -> Option<String> {
        let in_row = |row: &CallRow| match row {
            CallRow::Call(_) => 1,
            CallRow::Reads { count, .. } => *count,
        };
        let shown = self.calls[from..].iter().map(in_row).sum::<usize>() + open_shown;
        let earlier = (self.calls_made).map(|made| made.saturating_sub(shown as u64));
        (earlier != Some(0)).then(|| crate::transcript::earlier_calls_text(earlier))
    }
}

/// Adds the tool calls of an agent that runs alone. `view_of` reads a
/// transcript.
pub fn add_transcript(
    record: &mut Record,
    now: &str,
    view_of: &mut dyn FnMut(&StepTranscript) -> Option<Rc<TranscriptView>>,
) {
    let Some(agent) = &mut record.lone_agent else {
        return;
    };
    let Some(view) = agent.transcript.as_ref().and_then(view_of) else {
        return;
    };
    let read = view.calls.len();
    agent.calls_made = crate::transcript::session_call_count(read, view.truncated, agent.counted);
    let (open, finished): (Vec<_>, Vec<_>) = (view.calls.iter())
        .map(|call| AgentCall::new(call, now))
        .partition(|c| c.status == StatusKind::Running);
    agent.open_calls = open;
    agent.calls = fold_reads(finished);
}

/// One row for the reads and searches that follow each other. A call
/// that failed or was stopped keeps its own.
fn fold_reads(calls: Vec<AgentCall>) -> Vec<CallRow> {
    let is_read = |call: &AgentCall| {
        call.status == StatusKind::Done && ToolKind::classify(&call.tool) == ToolKind::Read
    };
    let mut rows: Vec<CallRow> = Vec::new();
    for call in calls {
        let read = match rows.last_mut() {
            Some(CallRow::Call(first)) if is_read(first) && is_read(&call) => CallRow::Reads {
                count: 2,
                started: first.start_ts.take(),
                time_s: sum_of(first.time_s, call.time_s),
            },
            Some(CallRow::Reads { count, time_s, .. }) if is_read(&call) => {
                *count += 1;
                *time_s = sum_of(*time_s, call.time_s);
                continue;
            }
            _ => {
                rows.push(CallRow::Call(call));
                continue;
            }
        };
        rows.pop();
        rows.push(read);
    }
    rows
}

fn sum_of(a: Option<f64>, b: Option<f64>) -> Option<f64> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a + b),
        (a, b) => a.or(b),
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct AheadPhase {
    pub name: String,
    pub usual_s: Option<f64>,
    /// `in 4 of 10`, when it did work in fewer than all of the runs.
    pub in_runs: Option<(usize, usize)>,
}

impl AheadPhase {
    pub fn new(name: &str, usual: Option<&crate::phase::PhaseUsual>) -> Self {
        AheadPhase {
            name: name.to_string(),
            usual_s: usual.and_then(|u| u.usual_s),
            in_runs: usual
                .filter(|u| u.usual_s.is_some() && u.worked_runs < u.runs)
                .map(|u| (u.worked_runs, u.runs)),
        }
    }
}

impl Record {
    /// How many of `now` wait for a person.
    pub fn asking(&self) -> usize {
        let asks = |step: &&RecordStep| step.status == StatusKind::Asks;
        self.now.iter().filter(asks).count()
    }

    /// The names of the phases that are running, or likely are.
    pub fn live_phases(&self) -> Vec<&str> {
        let live = self.phases.iter();
        let live = live.filter(|phase| crate::track::is_live(phase.status));
        live.map(|phase| phase.name.as_str()).collect()
    }
}

impl RecordStep {
    pub fn is_failure(&self) -> bool {
        matches!(
            self.status,
            StatusKind::Failed | StatusKind::FailedHandled | StatusKind::Aborted
        )
    }

    /// The rows it takes: its own and its preview's.
    pub fn rows(&self) -> usize {
        1 + usize::from(self.preview.is_some())
    }

    fn is_call(&self) -> bool {
        matches!(
            self.kind,
            StepKind::Prompt | StepKind::Agent | StepKind::Tool
        )
    }

    /// A failure or a warning, which has its row before an agent's calls.
    fn is_urgent(&self) -> bool {
        self.turn() <= 1
    }

    /// The order rows are handed out in: lower first.
    fn turn(&self) -> u8 {
        match self.kind {
            _ if self.status == StatusKind::Failed => 0,
            _ if self.is_failure() => 1,
            StepKind::Report { warning: true } => 1,
            StepKind::Prompt | StepKind::Agent | StepKind::Tool => 2,
            StepKind::Decision { took_else: true } => 3,
            _ => 4,
        }
    }
}

impl RecordPhase {
    pub fn usual_s(&self) -> Option<f64> {
        self.usual.as_ref()?.usual_s
    }

    /// `+ 17 more · longest 5.2s`, for the steps not in `shown`.
    pub fn fold_text(&self, shown: &HashSet<usize>) -> Option<String> {
        let folded = || {
            (self.steps.iter().enumerate())
                .filter(|(at, _)| !shown.contains(at))
                .map(|(_, step)| step)
        };
        let count = folded().count();
        let what = match (count, shown.is_empty()) {
            (0, _) => return None,
            (1, true) => "step",
            (_, true) => "steps",
            (_, false) => "more",
        };
        let longest = folded()
            .filter_map(|step| step.time_s)
            .fold(None, |most: Option<f64>, s| {
                Some(most.map_or(s, |m| m.max(s)))
            });
        let longest = longest.map(|s| format!(" · longest {}", crate::format::format_duration(s)));
        Some(format!("+ {count} {what}{}", longest.unwrap_or_default()))
    }
}

/// Every step, as a phase's place in `phases` and its own place there,
/// in the order they are handed rows: failures and warnings, the
/// longest calls, then the decisions and reports.
fn rank_steps(phases: &[RecordPhase]) -> Vec<(usize, usize)> {
    let step = |&(phase, at): &(usize, usize)| &phases[phase].steps[at];
    let mut ranked: Vec<(usize, usize)> = (phases.iter().enumerate())
        .flat_map(|(p, phase)| (0..phase.steps.len()).map(move |at| (p, at)))
        .collect();
    // A stable sort: of two steps that took as long, the earlier one.
    ranked.sort_by(|a, b| {
        let (a, b) = (step(a), step(b));
        let time = |step: &RecordStep| step.time_s.unwrap_or(0.0);
        (a.turn().cmp(&b.turn())).then_with(|| time(b).total_cmp(&time(a)))
    });
    ranked
}

/// How many of `room` rows the calls of an agent running alone may take.
/// The steps [`hand_out_rows`] always shows and the failures and warnings
/// have theirs first, but for two rows: the latest call's and the count's.
pub fn call_room(
    record: &Record,
    opened: &HashSet<String>,
    selected: Option<&str>,
    room: usize,
) -> usize {
    let before_calls: usize = (record.phases.iter())
        .flat_map(|phase| phase.steps.iter().map(move |step| (phase, step)))
        .filter(|(phase, step)| {
            opened.contains(&phase.path) || Some(step.path.as_str()) == selected || step.is_urgent()
        })
        .map(|(_, step)| step.rows())
        .sum();
    room.saturating_sub(before_calls).max(room.min(2))
}

/// Hands `room` rows out over the whole run: which of each phase's steps
/// have theirs, a preview's row included. The steps of a phase in
/// `opened` all have theirs, whatever the room, and so does the
/// `selected` step.
pub fn hand_out_rows(
    record: &Record,
    opened: &HashSet<String>,
    selected: Option<&str>,
    room: usize,
) -> Vec<HashSet<usize>> {
    let mut shown: Vec<HashSet<usize>> = vec![HashSet::new(); record.phases.len()];
    let mut room = room;
    for (phase, shown) in record.phases.iter().zip(&mut shown) {
        if opened.contains(&phase.path) {
            shown.extend(0..phase.steps.len());
            room = room.saturating_sub(phase.steps.iter().map(RecordStep::rows).sum());
        }
    }
    let rest = || {
        (record.ranked.iter())
            .map(|&(p, at)| (p, at, &record.phases[p].steps[at]))
            .filter(|(p, ..)| !opened.contains(&record.phases[*p].path))
    };
    let is_selected = |step: &RecordStep| Some(step.path.as_str()) == selected;
    for (p, at, step) in rest().filter(|(.., step)| is_selected(step)) {
        shown[p].insert(at);
        room = room.saturating_sub(step.rows());
    }
    for (p, at, step) in rest().filter(|(.., step)| !is_selected(step)) {
        let Some(left) = room.checked_sub(step.rows()) else {
            break;
        };
        shown[p].insert(at);
        room = left;
    }
    shown
}

/// Which of the running calls keep a row when they may take `most`
/// rows: all, or the first ones and the selected one, with one row left
/// for the count of the others.
pub fn now_rows(now: &[RecordStep], selected: Option<&str>, most: usize) -> Vec<usize> {
    if now.len() <= most {
        return (0..now.len()).collect();
    }
    let keep = most.saturating_sub(1).max(1);
    let mut rows: Vec<usize> = (0..keep).collect();
    let selected = now.iter().position(|s| Some(s.path.as_str()) == selected);
    if let Some(at) = selected.filter(|&at| at >= keep) {
        rows[keep - 1] = at;
    }
    rows
}

/// A start to sort by. The state's times and the events' are not written
/// alike, so their text doesn't sort by time.
fn instant(started: &Option<String>) -> Option<DateTime<FixedOffset>> {
    crate::diff::parse_instant(started.as_deref()?)
}

/// Rows go in the order of their starts; one whose start osi hasn't
/// seen yet (a step it takes to be running from what it has read so far)
/// started last of all.
fn start_order(started: &Option<String>) -> (bool, Option<DateTime<FixedOffset>>) {
    let at = instant(started);
    (at.is_none(), at)
}

fn joined(parts: impl IntoIterator<Item = String>) -> String {
    parts.into_iter().collect::<Vec<_>>().join(" · ")
}

fn counted(n: usize, what: &str) -> Option<String> {
    (n > 0).then(|| format!("{n} {what}{}", if n == 1 { "" } else { "s" }))
}

pub(crate) fn build_record(ctx: Ctx<'_>, previews_on: bool) -> Record {
    let ctx = &TrackCtx::new(ctx, "prime");
    let track = crate::track::build_track(None, ctx);
    let kept_costs = kept_costs(ctx);
    let run_ended = track.run_ended;
    let mut now = Vec::new();
    let mut phases = Vec::new();
    // Where the plan has a step of the run's own level.
    let place = |path: &str| ctx.plan.position(path).unwrap_or(usize::MAX);
    let paths: Vec<&str> = track.phases.iter().map(|p| p.path.as_str()).collect();
    let phase_of = |row: &Row| -> Option<usize> {
        let own = paths
            .iter()
            .position(|p| *p == row.path || is_under(p, &row.path));
        own.or_else(|| {
            // A decision or a report between phases stands under the
            // phase before it, or under the first.
            let top = row
                .path
                .splitn(3, '.')
                .take(2)
                .collect::<Vec<_>>()
                .join(".");
            let before = paths.iter().rposition(|p| place(p) <= place(&top));
            before.or((!paths.is_empty()).then_some(0))
        })
    };
    let mut steps_of: Vec<Vec<RecordStep>> = vec![Vec::new(); paths.len()];
    let mut own_call: Vec<Option<RecordStep>> = vec![None; paths.len()];
    let named_reports = named_report_rows(ctx);
    for row in ctx.unfolded_rows.iter().chain(&named_reports) {
        let Some(at) = phase_of(row) else { continue };
        for step in row_steps(row, paths[at], &kept_costs, previews_on, ctx) {
            let running = crate::track::is_live(step.status) && !run_ended;
            if running && step.is_call() {
                now.push(step.clone());
            }
            if row.path == paths[at] && step.is_call() {
                own_call[at] = Some(step);
            } else {
                steps_of[at].push(step);
            }
        }
    }
    for (at, phase) in track.phases.iter().enumerate() {
        if crate::track::is_ahead(phase.status) {
            continue;
        }
        let mut steps = std::mem::take(&mut steps_of[at]);
        steps.sort_by_cached_key(|step| start_order(&step.started));
        let calls = || steps.iter().chain(own_call[at].as_ref());
        let of_kind = |kind| calls().filter(|s| s.kind == kind).count();
        let made_of = joined(
            [
                counted(of_kind(StepKind::Prompt), "prompt"),
                counted(of_kind(StepKind::Agent), "agent"),
                counted(of_kind(StepKind::Tool), "tool"),
            ]
            .into_iter()
            .flatten(),
        );
        let failed = calls().filter(|s| s.is_failure()).count();
        let sum = |of: &dyn Fn(&RecordStep) -> Option<u64>| {
            calls()
                .filter_map(of)
                .fold(None, |sum: Option<u64>, n| Some(sum.unwrap_or(0) + n))
        };
        let tokens = sum(&|s| s.tokens);
        let unpriced = sum(&|s| s.tokens.filter(|_| s.cost.usd.is_none())).unwrap_or(0);
        let usd: f64 = calls().filter_map(|s| s.cost.usd).sum();
        let unpriced_share = unpriced as f64 / tokens.unwrap_or(0).max(1) as f64;
        let cost = StepCost {
            usd: (usd > 0.0).then_some(usd),
            is_lower_bound: (crate::track::is_live(phase.status) && !run_ended)
                || unpriced_share >= crate::format::MIN_UNPRICED_SHARE,
        };
        let node = ctx.flat.get(&phase.path);
        let started = (ctx.model.event_started_at(&phase.path).map(str::to_string))
            .or_else(|| node.and_then(|n| n.created_at.clone()))
            .or_else(|| calls().find_map(|s| s.started.clone()));
        steps.retain(|s| run_ended || !crate::track::is_live(s.status));
        phases.push(RecordPhase {
            path: phase.path.clone(),
            name: phase.name.clone(),
            status: phase.status,
            started,
            time_s: phase.time_s,
            usual: usual_of(&phase.name, ctx).cloned(),
            description: ctx.plan.description(&phase.path),
            tokens,
            cost,
            made_of,
            failed,
            own_call: own_call[at].take(),
            steps,
        });
    }
    phases.sort_by_cached_key(|phase| start_order(&phase.started));
    now.sort_by_cached_key(|call| start_order(&call.started));
    let lone_agent = (track.lone_agent.as_ref()).and_then(|agent| match now.as_slice() {
        [step] if step.path == agent.path => {
            let phase = phases
                .iter()
                .position(|p| p.path == agent.path || is_under(&p.path, &agent.path))?;
            let is_phase = phases[phase].path == agent.path;
            let steps = phases[phase].steps.iter();
            let started = start_order(&step.started);
            let before = steps.filter(|s| start_order(&s.started) <= started).count();
            Some(RecordAgent {
                step: RecordStep {
                    result: joined(agent.doing_without_tool()),
                    ..step.clone()
                },
                phase,
                after_steps: (!is_phase).then_some(before),
                calls: Vec::new(),
                open_calls: Vec::new(),
                calls_made: Some(0),
                counted: agent.calls_made,
                transcript: agent.transcript.clone(),
            })
        }
        _ => None,
    });
    let handled = |s: &RecordStep| s.status == StatusKind::FailedHandled;
    Record {
        phase_count: paths.len().max(ctx.header.history_phases.len()),
        running_phase: (track.phases.iter())
            .position(|p| crate::track::is_live(p.status))
            .map(|at| at + 1),
        handled_failures: (phases.iter())
            .flat_map(|p| p.steps.iter().chain(p.own_call.as_ref()))
            .filter(|s| handled(s))
            .count(),
        ahead: if run_ended {
            Vec::new()
        } else {
            (track.phases.iter())
                .filter(|p| crate::track::is_ahead(p.status) && p.status != StatusKind::Skipped)
                .map(|p| AheadPhase::new(&p.name, usual_of(&p.name, ctx)))
                .collect()
        },
        ranked: rank_steps(&phases),
        phases,
        now,
        lone_agent,
    }
}

fn usual_of<'a>(name: &str, ctx: &TrackCtx<'a>) -> Option<&'a crate::phase::PhaseUsual> {
    ctx.header.history_phases.iter().find(|u| u.name == name)
}

/// A named report has a path of its own but no row in the tree.
fn named_report_rows(ctx: &TrackCtx<'_>) -> Vec<Row> {
    let in_state = ctx.flat.keys().map(String::as_str);
    let in_state = in_state.filter(|path| ctx.plan.is_report_path(path));
    let mut paths: Vec<&str> = ctx.model.report_paths().chain(in_state).collect();
    paths.sort_unstable();
    paths.dedup();
    paths.retain(|path| !ctx.positions.contains_key(path));
    let row = |path| row_without_state(path, RowKind::Report);
    paths.into_iter().map(row).collect()
}

/// A row for a step the tree has none for.
fn row_without_state(path: &str, kind: RowKind) -> Row {
    Row {
        path: path.to_string(),
        depth: path.matches('.').count(),
        label: path.rsplit('.').next().unwrap_or(path).to_string(),
        kind,
        status: RowStatus {
            kind: StatusKind::Done,
            skip_reason: None,
            retrying: false,
        },
        duration_s: None,
        loop_progress: None,
        dim: None,
        has_children: false,
    }
}

/// What the calls that have left the state cost.
fn kept_costs(ctx: &TrackCtx<'_>) -> HashMap<String, f64> {
    let mut costs = HashMap::new();
    for iv in ctx.model.step_intervals() {
        if let (false, Some(usd)) = (ctx.flat.contains_key(&iv.path), iv.cost_usd) {
            *costs.entry(iv.path.clone()).or_insert(0.0) += usd;
        }
    }
    costs
}

/// The steps a row stands for: none for a container or a step that has
/// not run, and two for a decision that also made a report.
fn row_steps(
    row: &Row,
    phase: &str,
    kept_costs: &HashMap<String, f64>,
    previews_on: bool,
    ctx: &TrackCtx<'_>,
) -> Vec<RecordStep> {
    let mut out = Vec::new();
    if crate::track::is_ahead(row.status.kind) {
        return out;
    }
    let node = ctx.flat.get(&row.path);
    let node_started = node.and_then(|n| n.created_at.clone());
    let step = |kind, name: String| {
        let (lanes, name) = step_names(row, phase, name, ctx);
        RecordStep {
            path: row.path.clone(),
            kind,
            status: row.status.kind,
            lanes,
            name,
            started: node_started
                .clone()
                .or_else(|| ctx.model.event_started_at(&row.path).map(str::to_string)),
            time_s: None,
            tokens: None,
            usual_tokens: None,
            cost: StepCost::default(),
            exit: None,
            result: String::new(),
            preview: None,
        }
    };
    let tokens = || {
        step_tokens_so_far(node, &row.path, ctx.model, ctx.now)
            .total()
            .or_else(|| crate::rail::row_tokens(&row.path, ctx.flat, ctx.model))
            .filter(|&n| n > 0)
    };
    if crate::track::is_leaf(row) {
        let OpenRow { time_s, doing, .. } = crate::track::call(row, String::new(), ctx);
        let Doing::Call(kind, doing) = doing else {
            return out;
        };
        let kind = match kind {
            "agent" => StepKind::Agent,
            "tool" | "asks" => StepKind::Tool,
            _ => StepKind::Prompt,
        };
        let live = crate::track::is_live(row.status.kind);
        let mut call = step(kind, row.label.clone());
        call.time_s = time_s;
        call.tokens = tokens();
        call.usual_tokens = crate::screens::tape_row_usual_tokens(&row.path, ctx.plan, ctx.header);
        call.cost = StepCost {
            usd: node
                .and_then(|n| {
                    let ended = n.meta.get("cost_usd").and_then(serde_json::Value::as_f64);
                    ended.or_else(|| n.live.as_ref()?.cost_usd)
                })
                .or_else(|| kept_costs.get(&row.path).copied())
                .filter(|&usd| usd > 0.0),
            is_lower_bound: live,
        };
        let is_http = crate::screens::is_http_tool_row(row, node, ctx.plan);
        // An interrupted run leaves its agent's session record behind.
        let was_stopped = kind == StepKind::Agent
            && matches!(call.status, StatusKind::Cancelled | StatusKind::Aborted)
            && node.is_some_and(|n| n.live.is_some());
        if was_stopped {
            call.result = joined(doing);
        } else if call.is_failure() {
            let (exit, said) = failure(node);
            let said = match is_http {
                true => http_result(row, node, Some(said), ctx),
                false => said,
            };
            (call.exit, call.result) = (exit, said);
        } else if is_http {
            let reply = node.filter(|n| !live && !n.value.is_null());
            let reply = reply.map(|n| crate::summary::json_value_summary(n.value, 200));
            call.result = http_result(row, node, reply, ctx);
        } else if live {
            call.result = joined(doing);
        } else {
            call.result = result_of(kind, row, node, doing, ctx);
        }
        if previews_on && kind == StepKind::Prompt {
            call.preview = crate::screens::tape_step_preview(row, ctx);
        }
        out.push(call);
    } else if row.kind == RowKind::If {
        if let Some(branch) = node.and_then(|n| n.branch.as_deref()) {
            let took_else = branch == "else";
            let name = format!("{} → {branch}", row.label);
            let mut decision = step(StepKind::Decision { took_else }, name);
            decision.tokens = node
                .map(|n| crate::model::node_tokens_if_reported(n.meta))
                .map(|(sent, received)| sent.unwrap_or(0) + received.unwrap_or(0))
                .filter(|&n| n > 0);
            out.push(decision);
        }
    }
    let said = ctx.model.report_at(&row.path);
    if said.is_some() || row.kind == RowKind::Report {
        let warning = said.is_some_and(|r| r.level == ReportLevel::Warning);
        let words = said
            .map(|r| r.message.as_str())
            .or_else(|| node?.value.get("message")?.as_str())
            .unwrap_or(&row.label);
        let words = words.split_whitespace().collect::<Vec<_>>().join(" ");
        let mut report = step(StepKind::Report { warning }, words);
        report.status = StatusKind::Done;
        report.started = said.map(|r| r.ts.clone()).or(report.started);
        out.push(report);
    }
    out
}

/// A step's lanes below its phase, and its own name: a pass with one
/// step gives it the pass's.
fn step_names(row: &Row, phase: &str, own: String, ctx: &TrackCtx<'_>) -> (Vec<String>, String) {
    let mut lanes = Vec::new();
    let mut only_step_of_pass = false;
    let Some(rest) = row
        .path
        .strip_prefix(phase)
        .and_then(|r| r.strip_prefix('.'))
    else {
        return (lanes, own);
    };
    let is_call = crate::track::is_leaf(row);
    let mut parent = phase.to_string();
    for part in rest.split('.') {
        let at = format!("{parent}.{part}");
        let container = at != row.path;
        let host = ctx
            .positions
            .get(parent.as_str())
            .map(|&i| &ctx.unfolded_rows[i]);
        let is_loop = host.is_some_and(|h| h.kind == RowKind::Loop);
        if let (true, Some(index)) = (is_loop, crate::track::pass_index(&at)) {
            lanes.push(crate::rail::pass_display_name(&parent, index, ctx));
            let steps = crate::track::children(&at, ctx);
            only_step_of_pass = is_call
                && matches!(steps.as_slice(), [only] if only.path == row.path
                    && crate::track::later_steps(&only.path, ctx).is_empty());
        } else if container && host.is_some_and(|h| crate::level::is_parallel_section(h, ctx.plan))
        {
            // A loop that is a branch is named by its passes.
            let own_row = ctx
                .positions
                .get(at.as_str())
                .map(|&i| &ctx.unfolded_rows[i]);
            lanes.extend(
                own_row
                    .filter(|r| r.kind != RowKind::Loop)
                    .map(|r| r.label.clone()),
            );
        }
        parent = at;
    }
    match (only_step_of_pass, lanes.pop()) {
        (true, Some(pass)) => (lanes, pass),
        (_, pass) => {
            lanes.extend(pass);
            (lanes, own)
        }
    }
}

/// The name of the failed step at `path`, as its row on the Tape has it.
pub(crate) fn failed_step(path: &str, ctx: &TrackCtx<'_>) -> crate::flow::FailedStep {
    let phase = path
        .match_indices('.')
        .nth(1)
        .map_or(path, |(at, _)| &path[..at]);
    let own = path.rsplit('.').next().unwrap_or(path);
    let row = ctx.positions.get(path).map(|&at| &ctx.unfolded_rows[at]);
    let (mut lanes, name) = match row {
        Some(row) => step_names(row, phase, row.label.clone(), ctx),
        None => step_names(
            &row_without_state(path, RowKind::Tool),
            phase,
            own.to_string(),
            ctx,
        ),
    };
    // A pass that failed itself is the last of its own lanes.
    let is_pass = crate::track::pass_index(path).is_some();
    let name = is_pass.then(|| lanes.pop()).flatten().unwrap_or(name);
    crate::flow::FailedStep { lanes, name }
}

fn first_line(text: &str) -> String {
    let line = text.lines().map(str::trim).find(|l| !l.is_empty());
    line.unwrap_or_default().to_string()
}

/// A failed call's exit code and what it said.
pub(crate) fn failure(node: Option<&NodeMeta>) -> (Option<String>, String) {
    let Some(node) = node else {
        return (None, String::new());
    };
    let error = node.meta.get("error").and_then(serde_json::Value::as_str);
    let error = error.unwrap_or_default();
    let in_text = crate::screens::tape_exit_code(error);
    let code = (node.meta.get("exit_code"))
        .and_then(serde_json::Value::as_i64)
        .map(|n| n.to_string())
        .or_else(|| in_text.map(str::to_string));
    let said = in_text
        .and_then(|code| error.split_once(&format!("(exit {code}):")))
        .map_or(error, |(_, said)| said);
    (code.map(|code| format!("exit {code}")), first_line(said))
}

/// `404 · GET host/path · Not Found`: the status first, since the end
/// is what the column cuts.
fn http_result(
    row: &Row,
    node: Option<&NodeMeta>,
    said: Option<String>,
    ctx: &TrackCtx<'_>,
) -> String {
    let status = node.and_then(|n| n.meta.get("status_code")?.as_i64());
    let kept = || Some(ctx.model.kept_row_text(&row.path)?.row_tail.clone());
    let call = crate::screens::tool_http_call(&row.path, node, ctx.plan).or_else(kept);
    let parts = [status.map(|s| s.to_string()), call, said];
    joined(parts.into_iter().flatten().filter(|part| !part.is_empty()))
}

fn result_of(
    kind: StepKind,
    row: &Row,
    node: Option<&NodeMeta>,
    doing: Vec<String>,
    ctx: &TrackCtx<'_>,
) -> String {
    match kind {
        StepKind::Agent => {
            let Some(node) = node else {
                return joined(doing);
            };
            let raw = crate::screens::agent_raw_summary(node.meta);
            let count = |n: Option<u64>, what| counted(n.unwrap_or(0) as usize, what);
            let files = count(raw.files_changed, "file").map(|files| {
                match (raw.lines_added, raw.lines_removed) {
                    (None, None) => files,
                    (added, removed) => {
                        format!("{files} +{} −{}", added.unwrap_or(0), removed.unwrap_or(0))
                    }
                }
            });
            let parts = [
                count(raw.turns, "turn"),
                count(raw.tool_calls, "tool"),
                files,
            ];
            joined(parts.into_iter().flatten())
        }
        StepKind::Tool => joined(doing),
        _ => node
            .filter(|n| !n.value.is_null())
            .map(|n| crate::summary::json_value_summary(n.value, 200))
            .or_else(|| {
                ctx.model
                    .kept_row_text(&row.path)
                    .map(|k| k.row_tail.clone())
            })
            .unwrap_or_default(),
    }
}

/// `text` in `width` cells, its end cut with `⋯`.
pub fn cut_to(text: &str, width: usize) -> String {
    let cut = truncate_display_width(text, width);
    match cut.strip_suffix('⋯') {
        Some(kept) if cut != text => format!("{}⋯", kept.trim_end()),
        _ => cut,
    }
}

/// `text` in `width` cells, its start cut with `⋯`.
fn cut_start(text: &str, width: usize) -> String {
    if display_width(text) <= width {
        return text.to_string();
    }
    let mut room = width.saturating_sub(1);
    let kept = text.char_indices().rev().take_while(|(_, ch)| {
        let left = room.checked_sub(display_width(ch.encode_utf8(&mut [0; 4])));
        room = left.unwrap_or(0);
        left.is_some()
    });
    let from = kept.last().map_or(text.len(), |(at, _)| at);
    format!("⋯{}", &text[from..])
}

/// The lanes, each with ` › ` after it, and `name`, in `width` cells
/// together. A path's folders go first, then the lanes between the first
/// and the last, then the start of a file's name or the end of another
/// name. Lanes lose their end, never all, when they leave a file's name
/// fewer than 2 cells, or another name fewer than 8 and than it needs.
pub fn fit_name(lanes: &[String], name: &str, width: usize) -> (String, String) {
    let lead: String = lanes.iter().map(|lane| format!("{lane} › ")).collect();
    let len = display_width;
    if len(&lead) + len(name) <= width {
        return (lead, name.to_string());
    }
    let file = (name.rsplit_once('/'))
        .filter(|(_, file)| !file.is_empty() && !name.contains(' '))
        .map(|(_, file)| file);
    let short = file.map_or(name.to_string(), |file| format!("⋯/{file}"));
    let cut = |room: usize| match file {
        _ if len(&short) <= room => short.clone(),
        Some(file) => cut_start(file, room),
        None => cut_to(name, room),
    };
    let lead = match lanes {
        [first, _, .., last] if len(&lead) + len(&short) > width => {
            format!("{first} › ⋯ › {last} › ")
        }
        _ => lead,
    };
    let room = width.saturating_sub(len(&lead));
    let least = file.map_or(len(name).min(8), |_| 2);
    if room >= least {
        return (lead, cut(room));
    }
    let name = cut((width / 2).min(8));
    let lanes = cut_to(&lead, width.saturating_sub(len(&name) + 3));
    (format!("{lanes} › "), name)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn step(name: &str, kind: StepKind, status: StatusKind, time_s: Option<f64>) -> RecordStep {
        RecordStep {
            path: format!("prime.{name}"),
            kind,
            status,
            lanes: Vec::new(),
            name: name.to_string(),
            started: None,
            time_s,
            tokens: None,
            usual_tokens: None,
            cost: StepCost::default(),
            exit: None,
            result: String::new(),
            preview: None,
        }
    }

    fn phase(name: &str, steps: Vec<RecordStep>) -> RecordPhase {
        RecordPhase {
            path: format!("prime.{name}"),
            name: name.to_string(),
            status: StatusKind::Done,
            started: None,
            time_s: None,
            usual: None,
            description: None,
            tokens: None,
            cost: StepCost::default(),
            made_of: String::new(),
            failed: 0,
            own_call: None,
            steps,
        }
    }

    fn two_phases() -> Vec<RecordPhase> {
        use StepKind::{Decision, Report, Tool};
        let done = StatusKind::Done;
        let failed = StatusKind::FailedHandled;
        vec![
            phase(
                "one",
                vec![
                    step("then", Decision { took_else: false }, done, None),
                    step("quick", Tool, done, Some(0.4)),
                    step("else", Decision { took_else: true }, done, None),
                    step("slow", Tool, done, Some(9.0)),
                ],
            ),
            phase(
                "two",
                vec![
                    step("medium", Tool, done, Some(3.0)),
                    step("failed", Tool, failed, Some(0.1)),
                    step("warning", Report { warning: true }, done, None),
                ],
            ),
        ]
    }

    /// The names with a row, phase by phase, `-` for a folded one.
    fn handed(opened: &[&str], selected: Option<&str>, room: usize) -> String {
        let phases = two_phases();
        let record = Record {
            ranked: rank_steps(&phases),
            phases,
            ..Record::default()
        };
        let phases = &record.phases;
        let opened = opened.iter().map(|p| p.to_string()).collect();
        let shown = hand_out_rows(&record, &opened, selected, room);
        let names = phases.iter().zip(&shown).map(|(phase, shown)| {
            let steps = phase.steps.iter().enumerate();
            let names = steps.map(|(at, s)| if shown.contains(&at) { &*s.name } else { "-" });
            names.collect::<Vec<_>>().join(" ")
        });
        names.collect::<Vec<_>>().join(" | ")
    }

    #[test]
    fn rows_go_to_failures_and_warnings_then_the_longest_calls_then_decisions() {
        assert_eq!(handed(&[], None, 0), "- - - - | - - -");
        assert_eq!(handed(&[], None, 2), "- - - - | - failed warning");
        assert_eq!(handed(&[], None, 4), "- - - slow | medium failed warning");
        assert_eq!(
            handed(&[], None, 5),
            "- quick - slow | medium failed warning"
        );
        assert_eq!(
            handed(&[], None, 6),
            "- quick else slow | medium failed warning"
        );
        assert_eq!(
            handed(&[], None, 7),
            "then quick else slow | medium failed warning"
        );
    }

    #[test]
    fn an_opened_phase_and_the_selected_step_have_their_rows_whatever_the_room() {
        assert_eq!(
            handed(&["prime.one"], None, 0),
            "then quick else slow | - - -"
        );
        assert_eq!(
            handed(&["prime.one"], None, 5),
            "then quick else slow | - failed -"
        );
        assert_eq!(handed(&[], Some("prime.then"), 0), "then - - - | - - -");
        assert_eq!(handed(&[], Some("prime.then"), 1), "then - - - | - - -");
    }

    #[test]
    fn a_step_with_a_preview_takes_two_rows() {
        let mut phases = two_phases();
        phases[0].steps[3].preview = Some(Preview {
            text: "Edit the list.".to_string(),
            is_reply_tail: false,
        });
        let record = Record {
            ranked: rank_steps(&phases),
            phases,
            ..Record::default()
        };
        let shown = |room| hand_out_rows(&record, &HashSet::new(), None, room);
        assert_eq!(shown(3)[0], HashSet::new());
        assert_eq!(shown(4)[0], HashSet::from([3]));
        assert_eq!(shown(4)[1], HashSet::from([1, 2]));
        assert_eq!(shown(5)[1], HashSet::from([0, 1, 2]));
    }

    /// osi attached to a run after a phase started: it is likely running.
    #[test]
    fn a_phase_that_is_likely_running_is_live() {
        let mut phases = two_phases();
        phases.push(phase("three", Vec::new()));
        phases[1].status = StatusKind::LikelyRunning;
        phases[2].status = StatusKind::Running;
        let record = Record {
            phases,
            ..Record::default()
        };
        assert_eq!(record.live_phases(), ["two", "three"]);
    }

    #[test]
    fn a_fold_counts_what_has_no_row_and_names_the_longest() {
        let phases = two_phases();
        let text = |phase: usize, shown: &[usize]| {
            phases[phase].fold_text(&shown.iter().copied().collect())
        };
        assert_eq!(text(0, &[]).as_deref(), Some("+ 4 steps · longest 9.0s"));
        assert_eq!(text(0, &[3]).as_deref(), Some("+ 3 more · longest 0.4s"));
        assert_eq!(text(0, &[1, 3]).as_deref(), Some("+ 2 more"));
        assert_eq!(text(0, &[0, 1, 2, 3]), None);
        let single = phase(
            "three",
            vec![step("a", StepKind::Tool, StatusKind::Done, None)],
        );
        assert_eq!(
            single.fold_text(&HashSet::new()).as_deref(),
            Some("+ 1 step")
        );
    }

    #[test]
    fn the_now_band_keeps_a_row_for_the_count_and_one_for_the_selected_call() {
        let now = ["a", "b", "c", "d"];
        let now = now.map(|n| step(n, StepKind::Prompt, StatusKind::Running, None));
        assert_eq!(now_rows(&now, None, 4), [0, 1, 2, 3]);
        assert_eq!(now_rows(&now, None, 3), [0, 1]);
        assert_eq!(now_rows(&now, Some("prime.d"), 3), [0, 3]);
        assert_eq!(now_rows(&now, None, 1), [0]);
    }

    fn fit(lanes: &[&str], name: &str, width: usize) -> String {
        let lanes: Vec<String> = lanes.iter().map(|lane| lane.to_string()).collect();
        let (lead, name) = fit_name(&lanes, name, width);
        lead + &name
    }

    #[test]
    fn a_name_loses_its_folders_first_then_the_start_of_its_file() {
        let fit = |width| fit(&["repo-b"], "tests/cart/window_picker.ts", width);
        assert_eq!(fit(40), "repo-b › tests/cart/window_picker.ts");
        assert_eq!(fit(30), "repo-b › ⋯/window_picker.ts");
        assert_eq!(fit(20), "repo-b › ⋯_picker.ts");
        assert_eq!(fit(12), "repo-b › ⋯ts");
    }

    #[test]
    fn a_name_keeps_its_first_and_last_lane() {
        let two = |width| fit(&["repo-b", "pass 2"], "src/cart/list.ts", width);
        assert_eq!(two(39), "repo-b › pass 2 › src/cart/list.ts");
        assert_eq!(two(29), "repo-b › pass 2 › ⋯/list.ts");
        assert_eq!(two(23), "repo-b › pass 2 › ⋯t.ts");
        let three = |width| fit(&["repo-b", "pass 2", "cart"], "src/list.ts", width);
        assert_eq!(three(35), "repo-b › pass 2 › cart › ⋯/list.ts");
        assert_eq!(three(33), "repo-b › ⋯ › cart › ⋯/list.ts");
        assert_eq!(three(26), "repo-b › ⋯ › cart › ⋯st.ts");
    }

    #[test]
    fn a_name_that_is_not_a_file_loses_its_end() {
        let of = |width| fit(&["repo-b"], "needs_plan → then", width);
        assert_eq!(of(20), "repo-b › needs_plan⋯");
    }

    #[test]
    fn a_name_is_cut_by_the_cells_it_takes() {
        let of = |width| fit(&["注文"], "src/注文/配送時間帯.ts", width);
        assert_eq!(of(29), "注文 › src/注文/配送時間帯.ts");
        assert_eq!(of(28), "注文 › ⋯/配送時間帯.ts");
        assert_eq!(of(17), "注文 › ⋯時間帯.ts");
        assert_eq!(of(16), "注文 › ⋯間帯.ts");
        assert_eq!(cut_to("配送時間帯", 6), "配送⋯");
        assert_eq!(cut_to("配送時間帯", 10), "配送時間帯");
    }

    #[test]
    fn a_lane_wider_than_the_row_loses_its_end() {
        let of = |width| fit(&["Every page of the shop"], "edit", width);
        assert_eq!(of(24), "Every page of th⋯ › edit");
    }

    /// 37 cells is a name's room on a row of 80 columns.
    #[test]
    fn a_long_lane_leaves_a_name_its_first_eight_cells() {
        let of = |lane: &str, name: &str| fit(&[lane], name, 37);
        let lane = "Every page of the shop, in order";
        assert_eq!(of(lane, "compile"), "Every page of the shop, in⋯ › compile");
        assert_eq!(of(lane, "test"), "Every page of the shop, in or⋯ › test");
        assert_eq!(
            of(lane, "write_tests"),
            "Every page of the shop, i⋯ › write_t⋯"
        );
        let lane = "Every page of the shop, in";
        assert_eq!(
            of(lane, "write_tests"),
            "Every page of the shop, in › write_t⋯"
        );
    }

    /// What `read` makes of a run of the first of `documents` in `state`.
    fn of_run<T>(
        documents: &[(&str, &str)],
        state: &serde_json::Value,
        read: impl FnOnce(Ctx<'_>) -> T,
    ) -> T {
        let dir = tempfile::tempdir().unwrap();
        for (name, text) in documents {
            std::fs::write(dir.path().join(name), text).unwrap();
        }
        let main = documents[0].0;
        let inputs = indexmap::IndexMap::new();
        let program = crate::plan::compile(&dir.path().join(main), None, &inputs).unwrap();
        let plan = crate::plan::PlanTree::from_program(&program);
        let now = "2026-01-01T00:01:00Z";
        let mut model = crate::model::RunModel::new();
        let rendered = crate::render::build_folded(
            main,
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
        read(Ctx {
            flat: &crate::model::flatten_state(state),
            plan: &plan,
            unfolded_rows: &rendered.unfolded_rows,
            header: &rendered.header,
            state: Some(state),
            model: &model,
            now,
        })
    }

    #[test]
    fn rows_are_in_the_order_of_their_starts_however_the_times_are_written() {
        let tool = |name: &str| {
            format!(
                "  - type: tool\n    name: {name}\n    provider: shell\n    params: {{command: ls}}\n"
            )
        };
        let effects = ["third", "first", "second"].map(tool).concat();
        let document = format!("name: main\neffects:\n{effects}");
        let node =
            |started: &str| serde_json::json!({"value": "", "meta": {"created_at": started}});
        let state = serde_json::json!({"prime": {
            "meta": {"created_at": "2026-01-01T00:00:00Z"},
            "first": node("2026-01-01T00:00:01Z"),
            "second": node("2026-01-01T00:00:01.250000+00:00"),
            "third": node("2026-01-01T00:00:01.5Z"),
        }});
        let record = of_run(&[("main.yml", &document)], &state, |ctx| {
            build_record(ctx, false)
        });
        let phases: Vec<&str> = record.phases.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(phases, ["first", "second", "third"]);
        let calls: Vec<&str> = record.now.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(calls, ["first", "second", "third"]);
    }

    #[test]
    fn a_failed_step_has_the_names_of_its_row_on_the_tape() {
        const MAIN: &str = "\
name: main
effects:
  - type: use
    name: child
    path: child.yml
  - type: dynamic
    name: both
    flow: tree
    effects:
      - type: use
        name: left
        path: child.yml
      - {type: tool, name: right, provider: shell, params: {command: ls}}
  - type: dynamic
    name: wrap
    effects:
      - type: if
        if: {mode: cel, expr: 'true'}
        then:
          - {type: tool, name: again, provider: shell, params: {command: ls}}
      - type: loop
        each: {in: prime.both, as: n}
        body:
          - {type: tool, name: deep, provider: shell, params: {command: ls}}
      - {type: tool, name: note, provider: shell, params: {command: ls}}
";
        const CHILD: &str = "\
name: child
effects:
  - {type: tool, name: compile, provider: shell, params: {command: ls}}
  - {type: tool, name: test, provider: shell, params: {command: ls}}
";
        // Each step's path, the lanes over it, and its name.
        const FAILED: [(&str, &[&str], &str); 6] = [
            ("prime.child.compile", &[], "compile"),
            ("prime.both.left.test", &["left"], "test"),
            ("prime.both.right", &[], "right"),
            // In an `if` and in a loop that have no name.
            ("prime.wrap.again", &[], "again"),
            ("prime.wrap.deep", &[], "deep"),
            ("prime.wrap.note", &[], "note"),
        ];
        let at = "2026-01-01T00:00:01Z";
        let mut state = serde_json::json!({});
        for (path, ..) in FAILED {
            let mut node = &mut state;
            for part in path.split('.') {
                node = &mut node[part];
                node["value"] = serde_json::Value::Null;
                node["meta"]["created_at"] = at.into();
            }
            node["meta"]["completed_at"] = at.into();
            node["meta"]["error"] = "exit 1".into();
        }
        let documents = [("main.yml", MAIN), ("child.yml", CHILD)];
        of_run(&documents, &state, |ctx| {
            let record = build_record(ctx, false);
            let steps: Vec<&RecordStep> = record.phases.iter().flat_map(|p| &p.steps).collect();
            let ctx = TrackCtx::new(ctx, "prime");
            for (path, lanes, name) in FAILED {
                let failed = failed_step(path, &ctx);
                assert_eq!(failed.lanes, lanes, "{path}");
                assert_eq!(failed.name, name, "{path}");
                let row = steps.iter().find(|s| s.path == path).unwrap();
                assert_eq!((&failed.lanes, &failed.name), (&row.lanes, &row.name));
            }
            // A step that has no row has the last part of its path.
            let gone = failed_step("prime.wrap.gone", &ctx);
            assert_eq!((gone.lanes.len(), &*gone.name), (0, "gone"));
        });
    }

    #[test]
    fn a_row_with_no_start_yet_comes_after_every_row_that_has_one() {
        let at = |t: &str| Some(t.to_string());
        let mut starts = vec![
            None,
            at("2026-01-01T00:00:02Z"),
            at("2026-01-01T00:00:01.5+00:00"),
        ];
        starts.sort_by_cached_key(start_order);
        assert_eq!(
            starts,
            [
                at("2026-01-01T00:00:01.5+00:00"),
                at("2026-01-01T00:00:02Z"),
                None
            ]
        );
    }

    /// osi read the transcript only from its third call on.
    #[test]
    fn the_calls_before_a_cut_transcripts_first_are_counted_from_the_live_record() {
        let mut lines = Vec::new();
        for id in 3..=12 {
            let line = |kind: &str| {
                serde_json::json!({"t": "2026-01-01T00:00:02Z", "type": kind, "id": id,
                    "tool": "bash", "ok": true, "ms": 5})
            };
            lines.push(line("tool_start"));
            if id < 12 {
                lines.push(line("tool_end"));
            }
        }
        let earlier = |truncated, counted| {
            let mut record = Record {
                lone_agent: Some(RecordAgent {
                    counted,
                    transcript: Some(StepTranscript {
                        path: "walk.jsonl".to_string(),
                        started: None,
                        finished: None,
                    }),
                    ..agent_with(&[], None)
                }),
                ..Record::default()
            };
            let view = crate::transcript::build_transcript_view(&lines, truncated);
            let view = Rc::new(view);
            add_transcript(&mut record, "2026-01-01T00:00:03Z", &mut |_| {
                Some(view.clone())
            });
            let agent = record.lone_agent.unwrap();
            assert_eq!((agent.calls.len(), agent.open_calls.len()), (9, 1));
            agent.latest_calls(20, 1).0.unwrap()
        };
        assert_eq!(earlier(true, Some(12)), "… 3 earlier calls");
        assert_eq!(earlier(true, None), "…");
        assert_eq!(earlier(false, Some(12)), "… 1 earlier call");
    }

    fn agent_with(calls: &[(&str, StatusKind)], calls_made: Option<u64>) -> RecordAgent {
        let call = |(at, &(tool, status)): (usize, &(&str, StatusKind))| AgentCall {
            status,
            start_ts: Some(format!("t{at}")),
            time_s: Some(1.5),
            tool: tool.to_string(),
            target: None,
            said: None,
        };
        RecordAgent {
            step: step("walk", StepKind::Agent, StatusKind::Running, None),
            phase: 0,
            after_steps: None,
            calls: fold_reads(calls.iter().enumerate().map(call).collect()),
            open_calls: Vec::new(),
            calls_made,
            counted: None,
            transcript: None,
        }
    }

    /// `bash`, or `3 from t1` for a fold.
    fn row_names(rows: &[CallRow]) -> Vec<String> {
        let name = |row: &CallRow| match row {
            CallRow::Call(call) => call.tool.clone(),
            CallRow::Reads { count, started, .. } => {
                format!("{count} from {}", started.as_deref().unwrap())
            }
        };
        rows.iter().map(name).collect()
    }

    #[test]
    fn reads_and_searches_that_follow_each_other_are_one_row() {
        use StatusKind::{Cancelled, Done, Failed};
        let calls = [
            ("bash", Done),
            ("Read", Done),
            ("grep", Done),
            ("find", Done),
            ("edit", Done),
            ("read", Done),
            ("read", Failed),
            ("grep", Done),
            ("read", Cancelled),
        ];
        let agent = agent_with(&calls, Some(9));
        assert_eq!(
            row_names(&agent.calls),
            ["bash", "3 from t1", "edit", "read", "read", "grep", "read"]
        );
        let CallRow::Reads { time_s, .. } = &agent.calls[1] else {
            panic!("{:?}", agent.calls);
        };
        assert_eq!(*time_s, Some(4.5));
    }

    #[test]
    fn the_last_eight_rows_show_under_a_count_of_the_earlier_calls() {
        let done = StatusKind::Done;
        let mut calls = vec![("read", done); 3];
        calls.extend([("bash", done); 8]);
        let shown = |calls: &[(&str, StatusKind)], made, room| {
            let agent = agent_with(calls, made);
            let (earlier, rows) = agent.latest_calls(room, 0);
            (earlier, rows.len())
        };
        let text = |text: &str| Some(text.to_string());
        assert_eq!(shown(&calls[3..], Some(8), 20), (None, 8));
        assert_eq!(
            shown(&calls[2..], Some(9), 20),
            (text("… 1 earlier call"), 8)
        );
        // A fold counts for each of its calls.
        assert_eq!(shown(&calls, Some(11), 20), (text("… 3 earlier calls"), 8));
        // Its transcript was read only from the middle on.
        assert_eq!(shown(&calls, Some(77), 20), (text("… 69 earlier calls"), 8));
        assert_eq!(shown(&calls, None, 20), (text("…"), 8));
        // With less room the first ones go into the count.
        assert_eq!(shown(&calls[3..], Some(8), 8), (None, 8));
        assert_eq!(shown(&calls, Some(11), 8), (text("… 4 earlier calls"), 7));
        assert_eq!(shown(&calls, Some(11), 1), (text("… 11 earlier calls"), 0));
        assert_eq!(shown(&calls, Some(11), 0), (None, 0));
        assert_eq!(shown(&[], Some(0), 20), (None, 0));
    }
}
