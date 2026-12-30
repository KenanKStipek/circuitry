//! The Flow's track (`design/tui-design.md` §2.3, issue #941): the
//! phases of the level shown, and the running phase opened into one
//! row per lane and one per call.

use crate::asking_runs::OpenQuestion;
use crate::hangers::Hanger;
use crate::level::is_under;
use crate::model::{
    AgentLive, AgentLiveCurrentTool, NodeMeta, StatusKind, agent_quiet_text, prompt_live_figures,
    subtree_span,
};
use crate::phase::PhaseUsual;
use crate::questions::is_in;
use crate::rail::{Ctx, EdgeStyle, Station, edge_style};
use crate::render::{Row, RowKind};
use crate::silence::ModelWait;
use crate::transcript::{StepTranscript, ToolCall, TranscriptView, on_one_line};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::rc::Rc;

/// One step of the level shown.
#[derive(Debug, Clone, PartialEq)]
pub struct Phase {
    pub path: String,
    pub name: String,
    pub kind: RowKind,
    pub status: StatusKind,
    /// Wall time: start to end, or to now while it runs.
    pub time_s: Option<f64>,
    /// Sent and received by every call under it, once finished.
    pub tokens: Option<u64>,
    /// Its figures over the past runs: only a phase of the run's own
    /// level has them, from the third successful run on.
    pub usual: Option<PhaseUsual>,
    /// A waiting phase's own `description:`.
    pub description: Option<String>,
    /// What failed, warned and was decided in it, once finished: a
    /// running phase shows its calls instead.
    pub hangers: std::sync::Arc<[Hanger]>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Track {
    /// `Start` and `End`, only on the run's own level.
    pub edges: Option<(Station, Station)>,
    /// A phase still waiting then never ran.
    pub run_ended: bool,
    pub phases: Vec<Phase>,
    /// One for each phase running, in plan order.
    pub opened: Vec<Opened>,
    /// The only running call, when it is an agent with a live record.
    pub lone_agent: Option<LoneAgent>,
}

impl Track {
    /// The waiting phases to list below the only running call; none
    /// when more than one runs.
    pub fn ahead(&self) -> Vec<&Phase> {
        let running: usize = self.opened.iter().map(|o| o.running_calls).sum();
        if running != 1 || self.run_ended {
            return Vec::new();
        }
        self.phases
            .iter()
            .filter(|p| p.status == StatusKind::Pending)
            .collect()
    }

    /// Gives a lone agent's row what the agent is at in place of which
    /// agent it is, for a screen without the rows below it.
    pub fn move_lone_agent_into_its_row(&mut self) {
        fn row_at<'a>(rows: &'a mut [OpenRow], path: &str) -> Option<&'a mut OpenRow> {
            rows.iter_mut().find_map(|row| {
                if row.path == path {
                    return Some(row);
                }
                row_at(&mut row.children, path)
            })
        }
        let Some(agent) = self.lone_agent.take() else {
            return;
        };
        let mut opened = self.opened.iter_mut();
        if let Some(row) = opened.find_map(|o| row_at(&mut o.rows, &agent.path)) {
            row.doing = Doing::Call("agent", agent.doing);
        }
    }
}

/// How many of a lone agent's tool calls are listed.
pub(crate) const LONE_AGENT_CALLS: usize = 8;

/// What the rows below an agent that runs alone say.
#[derive(Debug, Clone, PartialEq)]
pub struct LoneAgent {
    pub path: String,
    /// Its turn, its open tool and its context.
    pub doing: Vec<String>,
    /// `4 tool calls: 3 bash, 1 read`.
    pub tool_calls: Option<String>,
    /// Its last words, on one line.
    pub said: Option<String>,
    /// Its last tool calls, latest first.
    pub calls: Vec<AgentCall>,
    pub(crate) transcript: Option<StepTranscript>,
    /// How many tool calls its record counts.
    pub(crate) calls_made: Option<u64>,
    tool_open: bool,
}

impl LoneAgent {
    /// What it is doing, but for its open tool.
    pub(crate) fn doing_without_tool(&self) -> Vec<String> {
        let mut doing = self.doing.clone();
        if let (true, Some(tool)) = (self.tool_open, tool_part(&doing)) {
            doing.remove(tool);
        }
        doing
    }
}

/// One tool call of an agent.
#[derive(Debug, Clone, PartialEq)]
pub struct AgentCall {
    pub status: StatusKind,
    pub start_ts: Option<String>,
    pub time_s: Option<f64>,
    pub tool: String,
    pub target: Option<String>,
    /// What the agent said before it, on one line.
    pub said: Option<String>,
}

impl AgentCall {
    pub(crate) fn new(call: &ToolCall, now: &str) -> Self {
        AgentCall {
            status: match call.ok {
                Some(true) => StatusKind::Done,
                Some(false) => StatusKind::Failed,
                None if call.stopped => StatusKind::Cancelled,
                None => StatusKind::Running,
            },
            start_ts: call.start_t.clone(),
            time_s: if call.is_running() {
                let start_ts = call.start_t.as_deref();
                start_ts.and_then(|ts| crate::observe::duration_seconds(ts, now))
            } else {
                call.ms.map(|ms| ms as f64 / 1000.0)
            },
            tool: call.tool.clone(),
            target: call.target.as_deref().and_then(on_one_line),
            said: call.said.as_deref().and_then(on_one_line),
        }
    }
}

/// A running phase below its rule.
#[derive(Debug, Clone, PartialEq)]
pub struct Opened {
    pub phase: String,
    pub name: String,
    /// The one loop or `dynamic` the phase is, named on the rule:
    /// `⟳ repos · 2 at once`, `sweep · 3 at once`.
    pub section: Option<(RowKind, String)>,
    /// With those that ask.
    pub running_calls: usize,
    /// Those that wait for a person.
    pub asking_calls: usize,
    pub rows: Vec<OpenRow>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LaneStep {
    pub name: String,
    pub kind: RowKind,
    pub status: StatusKind,
    /// `3 of 10`, for a loop that has started.
    pub count: Option<String>,
}

/// What a row says in its last column.
#[derive(Debug, Clone, PartialEq)]
pub enum Doing {
    /// A lane's own steps, in plan order.
    Steps(Vec<LaneStep>),
    /// A section with lanes of its own: `2 at once`, `pass 2 of 3`.
    Section(String),
    /// A call: its kind, then what it is at.
    Call(&'static str, Vec<String>),
}

#[derive(Debug, Clone, PartialEq)]
pub struct OpenRow {
    pub path: String,
    pub name: String,
    pub kind: RowKind,
    pub status: StatusKind,
    pub time_s: Option<f64>,
    pub doing: Doing,
    completed_at: Option<String>,
    /// A pass's call can be folded into the lane's last row; a
    /// lane, or a branch that is a call, keeps its row.
    foldable: bool,
    /// The transcript of a running agent whose text names its open tool.
    transcript: Option<StepTranscript>,
    pub children: Vec<OpenRow>,
}

/// One row to draw below the rule.
#[derive(Debug, Clone, PartialEq)]
pub struct ShownRow<'a> {
    /// `╠═`, `╚═` and `║`, up to the row's glyph.
    pub joint: String,
    pub what: Shown<'a>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Shown<'a> {
    Row(&'a OpenRow),
    /// `+ 1 more running · 3 more done · 2 waiting`.
    More(String),
}

/// What the track and the timeline of the level `host` are built from,
/// with where each path's row is: a loop can have thousands of passes,
/// each looked up on its own.
pub(crate) struct TrackCtx<'a> {
    pub(crate) ctx: Ctx<'a>,
    pub(crate) host: &'a str,
    pub(crate) positions: HashMap<&'a str, usize>,
}

impl<'a> std::ops::Deref for TrackCtx<'a> {
    type Target = Ctx<'a>;

    fn deref(&self) -> &Ctx<'a> {
        &self.ctx
    }
}

impl<'a> TrackCtx<'a> {
    pub(crate) fn new(ctx: Ctx<'a>, host: &'a str) -> Self {
        let mut positions = HashMap::with_capacity(ctx.unfolded_rows.len());
        for (at, row) in ctx.unfolded_rows.iter().enumerate() {
            positions.entry(row.path.as_str()).or_insert(at);
        }
        TrackCtx {
            ctx,
            host,
            positions,
        }
    }
}

pub fn is_live(status: StatusKind) -> bool {
    edge_style(status) == EdgeStyle::Live
}

pub(crate) fn is_ahead(status: StatusKind) -> bool {
    edge_style(status) == EdgeStyle::Ahead
}

/// The steps of `path` in plan order: rows come in the order they
/// started, which parallel branches needn't share with the plan.
pub(crate) fn children<'a>(path: &str, ctx: &TrackCtx<'a>) -> Vec<&'a Row> {
    let Some(&at) = ctx.positions.get(path) else {
        return Vec::new();
    };
    let rows = ctx.unfolded_rows;
    let depth = rows[at].depth;
    let mut steps: Vec<&Row> = rows[at + 1..]
        .iter()
        .take_while(|r| r.depth > depth)
        .filter(|r| r.depth == depth + 1)
        .collect();
    steps.sort_by_cached_key(|r| ctx.plan.position(&r.path).unwrap_or(usize::MAX));
    steps
}

/// The plan's steps after `path` in its container.
pub(crate) fn later_steps<'a>(path: &str, ctx: &TrackCtx<'a>) -> &'a [String] {
    ctx.plan
        .later_siblings(&crate::plan::normalize_pass_segments(path))
}

pub(crate) fn time_of(row: &Row, ctx: &TrackCtx<'_>) -> Option<f64> {
    if is_ahead(row.status.kind) {
        return None;
    }
    let worked = ctx.model.asked_and_worked();
    if row.duration_s.is_some() || !is_live(row.status.kind) {
        let of_its_steps = || {
            let (from, to) = subtree_span(&row.path, ctx.flat)?;
            worked.worked_s(&row.path, from, to)
        };
        return row.duration_s.or_else(of_its_steps);
    }
    // A pass has no node of its own: it started with its first step.
    let under = format!("{}.", row.path);
    let first = ctx
        .flat
        .range(under.clone()..)
        .take_while(|(path, _)| path.starts_with(&under))
        .filter_map(|(_, node)| node.created_at.as_deref())
        .min()?;
    worked.worked_s(&row.path, first, ctx.now)
}

pub(crate) fn is_leaf(row: &Row) -> bool {
    matches!(
        row.kind,
        RowKind::Tool | RowKind::Prompt | RowKind::Reflector
    )
}

/// An `if` whose branches hold nothing but `report`s decides
/// something and does nothing: it is no phase.
fn is_only_a_decision(row: &Row, ctx: &TrackCtx<'_>) -> bool {
    row.kind == RowKind::If
        && !ctx
            .plan
            .all_paths()
            .iter()
            .any(|p| is_under(&row.path, p) && *p != row.path && !ctx.plan.is_report_path(p))
        && children(&row.path, ctx)
            .iter()
            .all(|r| r.kind == RowKind::Report)
}

/// The row at `path` and every row under it.
pub(crate) fn subtree<'a>(path: &str, ctx: &TrackCtx<'a>) -> &'a [Row] {
    let rows: &'a [Row] = ctx.unfolded_rows;
    let Some(&at) = ctx.positions.get(path) else {
        return &[];
    };
    let under = rows[at + 1..]
        .iter()
        .take_while(|r| r.depth > rows[at].depth)
        .count();
    &rows[at..=at + under]
}

/// When `row` started, from its node, else from what osi saw of it.
pub(crate) fn started_at(row: &Row, ctx: &TrackCtx<'_>) -> Option<String> {
    ctx.flat
        .get(&row.path)
        .and_then(|n| n.created_at.clone())
        .or_else(|| {
            let kept = ctx.model.last_step_interval(&row.path)?;
            Some(kept.start_ts.clone())
        })
        .or_else(|| ctx.model.event_started_at(&row.path).map(str::to_string))
}

/// The pass a step is in, below the level shown.
struct InPass<'a> {
    section: &'a Row,
    index: u64,
    parallel: bool,
    /// Whether the step is all the pass does.
    alone: bool,
}

/// The pass around the step at `path`. In a sequential loop's pass, a
/// container without lanes has no row of its own on the track, so its
/// steps are the pass's. The level shown is named by the breadcrumb: a
/// pass that is that level, or one of its phases, is left out.
fn pass_around<'a>(path: &str, ctx: &TrackCtx<'a>) -> Option<InPass<'a>> {
    let row_at = |path: &str| ctx.positions.get(path).map(|&at| &ctx.unfolded_rows[at]);
    let mut steps = vec![path];
    let (pass, section) = loop {
        let (parent, _) = steps[steps.len() - 1].rsplit_once('.')?;
        let container = row_at(parent)?;
        if parent == ctx.host || crate::level::is_parallel_section(container, ctx.plan) {
            return None;
        }
        if container.kind == RowKind::Pass {
            let (section, _) = parent.rsplit_once('.')?;
            break (container, row_at(section)?);
        }
        steps.push(parent);
    };
    let parallel = crate::level::is_parallel_section(section, ctx.plan);
    if !parallel && section.path == ctx.host {
        return None;
    }
    let only_step = |step: &str| {
        let (container, _) = step.rsplit_once('.').unwrap_or_default();
        later_steps(step, ctx).is_empty() && children(container, ctx).iter().all(|r| r.path == step)
    };
    Some(InPass {
        section,
        index: pass_index(&pass.path)?,
        parallel,
        alone: (!parallel || steps.len() == 1) && steps.into_iter().all(only_step),
    })
}

/// `step`, the name of the step at `path`, with the label of the pass it
/// is in: the label alone when the step is all the pass does, else
/// `label › step`. Without a label it is the step's own name.
pub(crate) fn name_with_pass_label(path: &str, step: &str, ctx: &TrackCtx<'_>) -> String {
    let label = pass_around(path, ctx).and_then(|pass| {
        let label = crate::rail::pass_label(&pass.section.path, pass.index, ctx.flat)?;
        Some((label, pass.alone))
    });
    match label {
        Some((label, true)) => label,
        Some((label, false)) => format!("{label} › {step}"),
        None => step.to_string(),
    }
}

/// The name of the call at `path`, whose step is `step`, on the track
/// and on the timeline. A parallel pass is a lane: its only call has the
/// lane's name, and with more of them each has its own.
pub(crate) fn call_name(path: &str, step: &str, ctx: &TrackCtx<'_>) -> String {
    match pass_around(path, ctx) {
        Some(pass) if pass.parallel && pass.alone => {
            crate::rail::pass_display_name(&pass.section.path, pass.index, ctx)
        }
        Some(pass) if pass.parallel => step.to_string(),
        _ => name_with_pass_label(path, step, ctx),
    }
}

/// The lane a call runs in: the innermost branch or parallel pass of the
/// level shown that it is in and isn't named after.
pub(crate) fn call_lane(path: &str, ctx: &TrackCtx<'_>) -> Option<String> {
    let mut at = match pass_around(path, ctx) {
        Some(pass) if pass.parallel && pass.alone => pass.section.path.as_str(),
        _ => path,
    };
    while at != ctx.host {
        let (parent, _) = at.rsplit_once('.')?;
        let section = &ctx.unfolded_rows[*ctx.positions.get(parent)?];
        if at != path && crate::level::is_parallel_section(section, ctx.plan) {
            return Some(match pass_index(at) {
                Some(index) if section.kind == RowKind::Loop => {
                    crate::rail::pass_display_name(parent, index, ctx)
                }
                _ => ctx.unfolded_rows[*ctx.positions.get(at)?].label.clone(),
            });
        }
        at = parent;
    }
    None
}

/// The steps of the level shown, and those of them that are its phases:
/// a parallel section is its own only one.
pub(crate) fn level_steps<'a>(ctx: &TrackCtx<'a>) -> (Vec<&'a Row>, Vec<&'a Row>) {
    let Some(host_row) = ctx
        .positions
        .get(ctx.host)
        .map(|&at| &ctx.unfolded_rows[at])
    else {
        return Default::default();
    };
    let steps = if crate::level::is_parallel_section(host_row, ctx.plan) {
        vec![host_row]
    } else {
        children(ctx.host, ctx)
    };
    let is_phase = |r: &&Row| r.kind != RowKind::Report && !is_only_a_decision(r, ctx);
    let phases = steps.iter().copied().filter(is_phase).collect();
    (steps, phases)
}

pub(crate) fn build_track(edges: Option<(Station, Station)>, ctx: &TrackCtx<'_>) -> Track {
    if !ctx.positions.contains_key(ctx.host) {
        return Track::default();
    }
    let run_ended = !ctx.header.status.is_going();
    let (all_steps, steps) = level_steps(ctx);
    let usual_of = |path: &str| {
        let name = path.strip_prefix("prime.").filter(|_| edges.is_some())?;
        let mut phases = ctx.header.history_phases.iter();
        phases.find(|usual| usual.name == name).cloned()
    };
    let hangers = crate::hangers::phase_hangers(ctx.host, &all_steps, &steps, ctx);
    let shows_hangers =
        |status: StatusKind| !is_live(status) && (run_ended || status != StatusKind::Pending);
    let phases = steps
        .iter()
        .zip(hangers)
        .map(|(r, hangers)| Phase {
            usual: usual_of(&r.path),
            description: (r.status.kind == StatusKind::Pending)
                .then(|| ctx.plan.description(&r.path))
                .flatten(),
            path: r.path.clone(),
            name: r.label.clone(),
            kind: r.kind,
            status: r.status.kind,
            time_s: time_of(r, ctx),
            tokens: (edge_style(r.status.kind) == EdgeStyle::Past)
                .then(|| crate::rail::finished_subtree_tokens(&r.path, ctx))
                .flatten(),
            hangers: if shows_hangers(r.status.kind) {
                hangers
            } else {
                Default::default()
            },
        })
        .collect();
    let mut opened: Vec<Opened> = steps
        .iter()
        .filter(|r| is_live(r.status.kind))
        .map(|r| open_phase(r, ctx))
        .collect();
    let lone_agent = take_lone_agent(&mut opened, ctx);
    Track {
        edges,
        run_ended,
        phases,
        opened,
        lone_agent,
    }
}

/// The only running call of `opened`, when it is an agent: its row then
/// says which agent it is, and what it is at is told below it.
fn take_lone_agent(opened: &mut [Opened], ctx: &TrackCtx<'_>) -> Option<LoneAgent> {
    fn running_call(rows: &mut [OpenRow]) -> Option<&mut OpenRow> {
        rows.iter_mut().find_map(|row| match row.doing {
            Doing::Call(..) => is_live(row.status).then_some(row),
            _ => running_call(&mut row.children),
        })
    }
    if opened.iter().map(|o| o.running_calls).sum::<usize>() != 1 {
        return None;
    }
    let row = opened
        .iter_mut()
        .find_map(|o| running_call(&mut o.rows))
        .filter(|row| matches!(row.doing, Doing::Call("agent", _)))?;
    let node = ctx.flat.get(&row.path)?;
    let live = node.live.as_ref()?;
    let doing = std::mem::replace(&mut row.doing, Doing::Call("agent", agent_identity(live)));
    row.transcript = None;
    let Doing::Call(_, doing) = doing else {
        return None;
    };
    Some(LoneAgent {
        path: row.path.clone(),
        doing,
        tool_calls: tool_calls_text(live),
        said: None,
        calls: Vec::new(),
        transcript: transcript_of(node),
        calls_made: live.tool_calls,
        tool_open: tool_named(live, ctx.now).is_some(),
    })
}

fn transcript_of(node: &crate::model::NodeMeta) -> Option<StepTranscript> {
    Some(StepTranscript {
        path: node.live.as_ref()?.transcript.clone()?,
        started: node.created_at.clone(),
        finished: node.completed_at.clone(),
    })
}

/// Which agent it is: its engine and its model.
pub fn agent_identity(live: &AgentLive) -> Vec<String> {
    live.engine.iter().chain(&live.model).cloned().collect()
}

/// `4 tool calls: 3 bash, 1 read`, the most used tool first.
fn tool_calls_text(live: &AgentLive) -> Option<String> {
    let counted: u64 = live.tools.values().map(|usage| usage.calls).sum();
    let total = live.tool_calls.unwrap_or(counted);
    if total == 0 {
        return None;
    }
    let mut tools: Vec<(u64, &str)> = live
        .tools
        .iter()
        .filter(|(_, usage)| usage.calls > 0)
        .map(|(name, usage)| (usage.calls, name.as_str()))
        .collect();
    tools.sort_by_key(|&(calls, _)| std::cmp::Reverse(calls));
    let tools: Vec<String> = tools
        .iter()
        .map(|(calls, name)| format!("{calls} {name}"))
        .collect();
    let plural = if total == 1 { "" } else { "s" };
    let mut text = format!("{total} tool call{plural}");
    if !tools.is_empty() {
        text.push_str(&format!(": {}", tools.join(", ")));
    }
    Some(text)
}

fn open_phase(phase: &Row, ctx: &TrackCtx<'_>) -> Opened {
    let mut at = phase;
    loop {
        if at.kind == RowKind::Loop || crate::level::is_parallel_section(at, ctx.plan) {
            break;
        }
        match children(&at.path, ctx).as_slice() {
            [only] if !is_leaf(only) => at = only,
            _ => break,
        }
    }
    let parallel = crate::level::is_parallel_section(at, ctx.plan);
    let (section, rows) = if parallel {
        let rows = lanes(at, ctx);
        let text = at_once(&rows);
        (Some(text), rows)
    } else if at.kind == RowKind::Loop {
        (Some(pass_text(at, ctx)), running_pass_rows(at, ctx))
    } else if is_leaf(at) {
        (None, vec![call(at, at.label.clone(), ctx)])
    } else {
        (None, step_rows(&at.path, true, ctx))
    };
    let section = section.map(|text| {
        let name = if at.path == phase.path {
            text
        } else {
            format!("{} · {text}", at.label)
        };
        (at.kind, name)
    });
    Opened {
        phase: phase.path.clone(),
        name: phase.label.clone(),
        section,
        running_calls: calls_that(&rows, &is_live),
        asking_calls: calls_that(&rows, &|status| status == StatusKind::Asks),
        rows,
    }
}

fn at_once(rows: &[OpenRow]) -> String {
    let live = rows.iter().filter(|r| is_live(r.status)).count();
    format!("{live} at once")
}

fn pass_text(row: &Row, ctx: &TrackCtx<'_>) -> String {
    format!(
        "pass {}",
        crate::level::loop_started_count_text(
            row,
            ctx.flat,
            ctx.plan,
            ctx.model.loop_passes_started(&row.path),
        )
    )
}

/// How many calls anywhere in `rows` have a status that *counts*.
fn calls_that(rows: &[OpenRow], counts: &impl Fn(StatusKind) -> bool) -> usize {
    rows.iter()
        .map(|r| match r.doing {
            Doing::Call(..) => usize::from(counts(r.status)),
            _ => calls_that(&r.children, counts),
        })
        .sum()
}

/// `3 running · 1 asks`: *going* calls, *asking* of which wait for a person.
pub fn going_text(going: usize, asking: usize) -> String {
    let asks = format!("{asking} {}", if asking == 1 { "asks" } else { "ask" });
    match going.saturating_sub(asking) {
        0 if asking > 0 => asks,
        running if asking > 0 => format!("{running} running · {asks}"),
        running => format!("{running} running"),
    }
}

/// The steps of `path`, one after the other: a row per call, and one
/// per loop or parallel section that runs. A plain container has no row
/// of its own, only its calls.
fn step_rows(path: &str, running: bool, ctx: &TrackCtx<'_>) -> Vec<OpenRow> {
    let steps = children(path, ctx);
    let later = steps
        .last()
        .map(|last| later_steps(&last.path, ctx))
        .unwrap_or_default();
    let mut rows: Vec<OpenRow> = Vec::new();
    for r in &steps {
        let live = is_live(r.status.kind);
        let ahead = is_ahead(r.status.kind);
        if ahead && (!running || r.status.kind == StatusKind::Skipped) {
            continue;
        }
        if is_leaf(r) {
            rows.push(call(r, call_name(&r.path, &r.label, ctx), ctx));
        } else if crate::level::is_parallel_section(r, ctx.plan) {
            if live {
                let inner = lanes(r, ctx);
                let doing = Doing::Section(at_once(&inner));
                rows.push(lane_row(r, r.label.clone(), doing, inner, ctx));
            }
        } else if r.kind == RowKind::Loop {
            if live {
                let doing = Doing::Section(pass_text(r, ctx));
                let inner = running_pass_rows(r, ctx);
                rows.push(lane_row(r, r.label.clone(), doing, inner, ctx));
            }
        } else if !ahead {
            rows.extend(step_rows(&r.path, live, ctx));
        }
    }
    if running {
        for template in later {
            let step = template.rsplit('.').next().unwrap_or(template);
            let at = format!("{path}.{step}");
            if steps.iter().any(|r| r.path == at) {
                continue;
            }
            if let Some(kind) = planned_call(&at, ctx) {
                let name = call_name(&at, step, ctx);
                rows.push(waiting_row(at, name, kind, ctx));
            }
        }
    }
    let calls = rows.iter().all(|r| matches!(r.doing, Doing::Call(..)));
    for row in &mut rows {
        row.foldable = calls;
    }
    if calls { in_call_order(rows) } else { rows }
}

/// The kind of the call the plan has at `path`; `None` when it has
/// something else there, or a step that is switched off.
fn planned_call(path: &str, ctx: &TrackCtx<'_>) -> Option<RowKind> {
    use crate::plan::{LeafEffectKind, PlanEntryKind};
    let found = ctx.plan.match_path(path)?;
    found.entries.iter().find_map(|e| match e.kind {
        _ if !e.enabled => None,
        PlanEntryKind::Leaf(LeafEffectKind::Tool) => Some(RowKind::Tool),
        PlanEntryKind::Leaf(LeafEffectKind::Prompt) => Some(RowKind::Prompt),
        PlanEntryKind::Leaf(LeafEffectKind::Reflector) => Some(RowKind::Reflector),
        _ => None,
    })
}

fn waiting_row(path: String, name: String, kind: RowKind, ctx: &TrackCtx<'_>) -> OpenRow {
    OpenRow {
        name,
        kind,
        status: StatusKind::Pending,
        time_s: None,
        doing: waiting_call(&path, kind, ctx),
        path,
        completed_at: None,
        foldable: false,
        transcript: None,
        children: Vec::new(),
    }
}

fn running_pass_rows(row: &Row, ctx: &TrackCtx<'_>) -> Vec<OpenRow> {
    children(&row.path, ctx)
        .into_iter()
        .filter(|pass| is_live(pass.status.kind))
        .flat_map(|pass| step_rows(&pass.path, true, ctx))
        .collect()
}

pub(crate) fn pass_index(path: &str) -> Option<u64> {
    path.rsplit('.').next()?.strip_prefix("iter_")?.parse().ok()
}

fn lane_row(
    row: &Row,
    name: String,
    doing: Doing,
    children: Vec<OpenRow>,
    ctx: &TrackCtx<'_>,
) -> OpenRow {
    OpenRow {
        path: row.path.clone(),
        name,
        kind: row.kind,
        status: row.status.kind,
        time_s: time_of(row, ctx),
        doing,
        completed_at: None,
        foldable: false,
        transcript: None,
        children,
    }
}

/// More rows than any terminal has. Of the passes that haven't
/// started, the earliest are drawn first ([`in_call_order`],
/// [`lanes_to_fold`]), so one after this many never gets a row and its
/// name isn't rendered.
const MOST_PANE_ROWS: usize = 500;

/// A parallel section's lanes, or its passes' calls.
fn lanes(section: &Row, ctx: &TrackCtx<'_>) -> Vec<OpenRow> {
    let present = children(&section.path, ctx);
    if section.kind != RowKind::Loop {
        return present
            .into_iter()
            .map(|r| lane(r, r.label.clone(), ctx))
            .collect();
    }
    let mut out: Vec<OpenRow> = present
        .iter()
        .map(|pass| {
            let steps = children(&pass.path, ctx);
            match steps.as_slice() {
                [only] if is_leaf(only) && later_steps(&only.path, ctx).is_empty() => {
                    let name = call_name(&only.path, &only.label, ctx);
                    let mut row = call(only, name, ctx);
                    row.foldable = true;
                    row
                }
                _ => {
                    let index = pass_index(&pass.path).unwrap_or(0);
                    let name = crate::rail::pass_display_name(&section.path, index, ctx);
                    lane(pass, name, ctx)
                }
            }
        })
        .collect();
    let total = crate::rail::loop_lane_count(
        &section.path,
        section.loop_progress,
        present.len() as u64,
        ctx,
    );
    // Every pass runs the same body, so a pass that hasn't started has
    // the shape of one that has.
    let waiting = out.first().filter(|s| s.foldable).and_then(|sample| {
        let rest = sample.path.strip_prefix(&section.path)?.strip_prefix('.')?;
        let step = rest.split_once('.')?.1.to_string();
        let doing = waiting_call(&sample.path, sample.kind, ctx);
        Some((step, sample.kind, doing))
    });
    let seen: std::collections::HashSet<u64> =
        present.iter().filter_map(|r| pass_index(&r.path)).collect();
    let not_started = (0..total).filter(|i| !seen.contains(i));
    for (nth, index) in not_started.enumerate() {
        let pass = format!("{}.iter_{index}", section.path);
        let (path, kind, doing) = match &waiting {
            Some((step, kind, doing)) => (format!("{pass}.{step}"), *kind, doing.clone()),
            None => (pass, RowKind::Pass, Doing::Steps(Vec::new())),
        };
        let name = if nth < MOST_PANE_ROWS {
            crate::rail::pass_display_name(&section.path, index, ctx)
        } else {
            crate::rail::pass_number(index)
        };
        out.push(OpenRow {
            path,
            name,
            kind,
            status: StatusKind::Pending,
            time_s: None,
            doing,
            completed_at: None,
            foldable: kind != RowKind::Pass,
            transcript: None,
            children: Vec::new(),
        });
    }
    if out.iter().all(|r| r.foldable) {
        out = in_call_order(out);
    }
    out
}

/// Running in plan order, then finished and failed, latest first,
/// then waiting in plan order.
fn in_call_order(rows: Vec<OpenRow>) -> Vec<OpenRow> {
    let (live, rest): (Vec<_>, Vec<_>) = rows.into_iter().partition(|r| is_live(r.status));
    let (waiting, mut done): (Vec<_>, Vec<_>) = rest.into_iter().partition(|r| is_ahead(r.status));
    done.sort_by(|a, b| b.completed_at.cmp(&a.completed_at));
    live.into_iter().chain(done).chain(waiting).collect()
}

fn lane(row: &Row, name: String, ctx: &TrackCtx<'_>) -> OpenRow {
    if is_leaf(row) {
        return call(row, name, ctx);
    }
    if crate::level::is_parallel_section(row, ctx.plan) {
        let inner = lanes(row, ctx);
        let doing = if is_live(row.status.kind) {
            Doing::Section(at_once(&inner))
        } else {
            Doing::Steps(Vec::new())
        };
        let inner = if is_live(row.status.kind) {
            inner
        } else {
            Vec::new()
        };
        return lane_row(row, name, doing, inner, ctx);
    }
    if row.kind == RowKind::Loop {
        let inner = running_pass_rows(row, ctx);
        return lane_row(row, name, Doing::Section(pass_text(row, ctx)), inner, ctx);
    }
    let present = children(&row.path, ctx);
    let mut steps: Vec<LaneStep> = present
        .iter()
        .filter(|r| r.status.kind != StatusKind::Skipped)
        .filter_map(|r| lane_step(r, ctx))
        .collect();
    if let Some(last) = present.last() {
        for template in later_steps(&last.path, ctx) {
            let step = template.rsplit('.').next().unwrap_or(template);
            let path = format!("{}.{step}", row.path);
            let is_if = ctx.plan.match_path(&path).is_some_and(|m| {
                m.entries
                    .iter()
                    .any(|e| matches!(e.kind, crate::plan::PlanEntryKind::If { .. }))
            });
            if present.iter().any(|r| r.path == path) || is_if || ctx.plan.is_report_path(&path) {
                continue;
            }
            steps.push(LaneStep {
                name: step.to_string(),
                kind: RowKind::Unknown,
                status: StatusKind::Pending,
                count: None,
            });
        }
    }
    // The lane's steps are named in its own row, so what the running
    // one holds follows directly.
    let mut inner: Vec<OpenRow> = present
        .iter()
        .filter(|r| is_live(r.status.kind))
        .flat_map(|r| {
            if is_leaf(r) {
                vec![call(r, r.label.clone(), ctx)]
            } else if crate::level::is_parallel_section(r, ctx.plan) {
                lanes(r, ctx)
            } else if r.kind == RowKind::Loop {
                running_pass_rows(r, ctx)
            } else {
                step_rows(&r.path, true, ctx)
            }
        })
        .collect();
    // Calls fold only among calls.
    if !inner.iter().all(|r| r.foldable) {
        for row in &mut inner {
            row.foldable = false;
        }
    }
    lane_row(row, name, Doing::Steps(steps), inner, ctx)
}

fn lane_step(row: &Row, ctx: &TrackCtx<'_>) -> Option<LaneStep> {
    let mut name = row.label.clone();
    if row.kind == RowKind::Report {
        return None;
    }
    if row.kind == RowKind::If {
        let branch = ctx.flat.get(&row.path).and_then(|n| n.branch.as_deref());
        if branch != Some("else") {
            return None;
        }
        name = format!("{name} → else");
    }
    let count = (row.kind == RowKind::Loop && !is_ahead(row.status.kind))
        .then_some(row.loop_progress)
        .flatten()
        .and_then(|p| p.total.map(|total| format!("{} of {total}", p.done)));
    Some(LaneStep {
        name,
        kind: row.kind,
        status: row.status.kind,
        count,
    })
}

/// What the running call at `path` is doing, for a row of its own.
pub(crate) fn running_call_row(path: &str, ctx: Ctx<'_>) -> Option<OpenRow> {
    let ctx = TrackCtx::new(ctx, "prime");
    let row = &ctx.ctx.unfolded_rows[*ctx.positions.get(path)?];
    let name = path.rsplit('.').next().unwrap_or(path).to_string();
    is_live(row.status.kind).then(|| call(row, name, &ctx))
}

pub(crate) fn call(row: &Row, name: String, ctx: &TrackCtx<'_>) -> OpenRow {
    let node = ctx.flat.get(&row.path);
    let doing = if is_ahead(row.status.kind) {
        waiting_call(&row.path, row.kind, ctx)
    } else if row.kind == RowKind::Tool && crate::screens::is_agent_row(row, ctx.flat, ctx.plan) {
        Doing::Call("agent", agent_doing(row, node, ctx))
    } else if row.status.kind == StatusKind::Asks {
        let asked = ctx.header.waits.of(&row.path);
        let question = asked.and_then(|asked| asked.form.as_ref());
        Doing::Call(
            "asks",
            question.map(OpenQuestion::says).into_iter().collect(),
        )
    } else if row.kind == RowKind::Tool {
        Doing::Call("tool", tool_doing(row, node).into_iter().collect())
    } else {
        Doing::Call("prompt", prompt_doing(row, node, ctx))
    };
    let mut out = lane_row(row, name, doing, Vec::new(), ctx);
    out.completed_at = node.and_then(|n| n.completed_at.clone());
    if let (true, Doing::Call("agent", _)) = (is_live(row.status.kind), &out.doing) {
        out.transcript = node
            .filter(|n| (n.live.as_ref()).is_some_and(|live| tool_named(live, ctx.now).is_some()))
            .and_then(transcript_of);
    }
    out
}

/// Adds what only the transcripts of the running agents say: the target
/// of each one's open tool, after the tool's name, and the last words
/// and tool calls of one that runs alone. `view_of` reads a
/// transcript.
pub fn add_transcripts(
    track: &mut Track,
    now: &str,
    view_of: &mut dyn FnMut(&StepTranscript) -> Option<Rc<TranscriptView>>,
) {
    for row in track.opened.iter_mut().flat_map(|opened| &mut opened.rows) {
        add_open_targets(row, view_of);
    }
    let Some(agent) = &mut track.lone_agent else {
        return;
    };
    let Some(view) = agent.transcript.as_ref().and_then(view_of) else {
        return;
    };
    if agent.tool_open {
        add_open_target(&mut agent.doing, &view);
    }
    agent.said = view.last_reply.as_deref().and_then(on_one_line);
    agent.calls = view
        .calls
        .iter()
        .rev()
        .take(LONE_AGENT_CALLS)
        .map(|call| AgentCall::new(call, now))
        .collect();
}

/// Adds the target of the open tool of the agent on `row`, and of each
/// one below it.
pub(crate) fn add_open_targets(
    row: &mut OpenRow,
    view_of: &mut dyn FnMut(&StepTranscript) -> Option<Rc<TranscriptView>>,
) {
    for child in &mut row.children {
        add_open_targets(child, view_of);
    }
    let view = row.transcript.as_ref().and_then(&mut *view_of);
    if let (Some(view), Doing::Call(_, parts)) = (view, &mut row.doing) {
        add_open_target(parts, &view);
    }
}

/// The tool is the part before the context, if there is one.
fn add_open_target(parts: &mut [String], view: &TranscriptView) {
    if let (Some(tool), Some(target)) = (tool_part(parts), view.open_target()) {
        parts[tool] = format!("{} {target}", parts[tool]);
    }
}

/// Where the open tool stands in the text of an agent that has one.
fn tool_part(parts: &[String]) -> Option<usize> {
    parts.iter().rposition(|p| !p.starts_with("ctx "))
}

fn waiting_call(path: &str, kind: RowKind, ctx: &TrackCtx<'_>) -> Doing {
    if kind != RowKind::Tool {
        return Doing::Call("prompt", Vec::new());
    }
    let row = Row {
        path: path.to_string(),
        depth: 0,
        label: String::new(),
        kind,
        status: crate::model::RowStatus {
            kind: StatusKind::Pending,
            skip_reason: None,
            retrying: false,
        },
        duration_s: None,
        loop_progress: None,
        dim: None,
        has_children: false,
    };
    if crate::screens::is_agent_row(&row, ctx.flat, ctx.plan) {
        return Doing::Call("agent", Vec::new());
    }
    let command = ctx
        .plan
        .match_path(path)
        .and_then(|m| m.entries.iter().find_map(|e| e.tool_command.clone()));
    Doing::Call("tool", command.into_iter().collect())
}

fn finished_tokens(path: &str, ctx: &TrackCtx<'_>) -> Option<String> {
    crate::rail::row_tokens(path, ctx.flat, ctx.model).map(crate::format::format_tokens)
}

fn prompt_doing(row: &Row, node: Option<&NodeMeta>, ctx: &TrackCtx<'_>) -> Vec<String> {
    if !is_live(row.status.kind) {
        return finished_tokens(&row.path, ctx).into_iter().collect();
    }
    let wait = node.and_then(ModelWait::of);
    if let Some(silent) = wait.and_then(|wait| wait.row_text(ctx.now)) {
        return vec![silent];
    }
    let Some(live) = prompt_live_figures(node, &row.path, ctx.model, ctx.now) else {
        return Vec::new();
    };
    match live.phase.as_deref() {
        Some("thinking") => {
            let time = live
                .phase_elapsed_s
                .map(|s| format!(" {}", crate::format::format_duration(s)));
            vec![format!("thinking{}", time.unwrap_or_default())]
        }
        Some("writing") => {
            let tokens = live
                .tokens_received_or_estimate()
                .map(|(n, _)| crate::format::format_tokens(n));
            std::iter::once("writing".to_string())
                .chain(tokens)
                .collect()
        }
        _ => Vec::new(),
    }
}

pub(crate) fn last_line(text: &str) -> Option<String> {
    text.lines()
        .rev()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .map(str::to_string)
}

fn tool_doing(row: &Row, node: Option<&NodeMeta>) -> Option<String> {
    let node = node?;
    let meta_text = |key: &str| node.meta.get(key).and_then(serde_json::Value::as_str);
    if is_live(row.status.kind) {
        return node
            .tool_live
            .as_ref()
            .and_then(|l| last_line(&l.stdout_tail).or_else(|| last_line(&l.stderr_tail)))
            .or_else(|| crate::command_line::command_line(node.meta));
    }
    let exit = node
        .meta
        .get("exit_code")
        .and_then(serde_json::Value::as_i64);
    let failed = matches!(
        row.status.kind,
        StatusKind::Failed | StatusKind::FailedHandled
    );
    if failed {
        return exit.map(|code| format!("exit {code}"));
    }
    meta_text("stdout")
        .and_then(last_line)
        .or_else(|| exit.map(|code| format!("exit {code}")))
}

/// An agent's open tool, unless its session has been quiet: how long it
/// has been is said in the tool's place.
fn tool_named<'a>(live: &'a AgentLive, now: &str) -> Option<&'a AgentLiveCurrentTool> {
    let tool = live.current_tool.as_ref();
    tool.filter(|_| live.quiet_s(now).is_none())
}

/// What an agent is at, or what it came to. One that an interrupted run
/// left behind has a live record and never ended.
fn agent_doing(row: &Row, node: Option<&NodeMeta>, ctx: &TrackCtx<'_>) -> Vec<String> {
    let live = node.and_then(|n| n.live.as_ref());
    let turn = live.and_then(|l| l.turns).map(|n| format!("turn {n}"));
    let interrupted = matches!(row.status.kind, StatusKind::Cancelled | StatusKind::Aborted);
    if interrupted && live.is_some() {
        return std::iter::once("stopped".to_string()).chain(turn).collect();
    }
    let mut out = Vec::new();
    if !row.status.kind.may_be_running() {
        let turns = node
            .and_then(|n| n.meta.pointer("/raw/turns"))
            .and_then(serde_json::Value::as_u64);
        out.extend(turns.map(|n| format!("{n} turn{}", if n == 1 { "" } else { "s" })));
        out.extend(finished_tokens(&row.path, ctx));
        return out;
    }
    out.extend(turn);
    if let Some(live) = live {
        out.extend(live.quiet_s(ctx.now).map(agent_quiet_text));
        out.extend(tool_named(live, ctx.now).map(|t| t.name.clone()));
        out.extend(
            live.context_tokens
                .map(|n| format!("ctx {}k", (n + 500) / 1000)),
        );
    }
    out
}

/// The row following is on: the one that is or holds the step *asks*,
/// which waits for a person, else the first running pass or call below the
/// rule, however deep it lies, else the first running row.
pub fn followed_row<'a>(track: &'a Track, asks: Option<&str>) -> Option<&'a str> {
    fn holding<'a>(rows: &'a [OpenRow], path: &str) -> Option<&'a OpenRow> {
        let row = rows.iter().find(|r| is_in(path, &r.path))?;
        holding(&row.children, path).or(Some(row))
    }
    fn work(rows: &[OpenRow]) -> Option<&OpenRow> {
        rows.iter().filter(|r| is_live(r.status)).find_map(|r| {
            if r.kind == RowKind::Pass || matches!(r.doing, Doing::Call(..)) {
                Some(r)
            } else {
                work(&r.children)
            }
        })
    }
    let rows = || track.opened.iter().map(|o| o.rows.as_slice());
    asks.and_then(|asks| rows().find_map(|rows| holding(rows, asks)))
        .or_else(|| rows().find_map(work))
        .or_else(|| rows().flatten().find(|r| is_live(r.status)))
        .map(|r| r.path.as_str())
}

/// The lane drawn at `path`, never a call.
pub fn find_lane<'a>(track: &'a Track, path: &str) -> Option<&'a OpenRow> {
    fn walk<'a>(rows: &'a [OpenRow], path: &str) -> Option<&'a OpenRow> {
        rows.iter().find_map(|r| {
            if r.path == path && !matches!(r.doing, Doing::Call(..)) {
                Some(r)
            } else {
                walk(&r.children, path)
            }
        })
    }
    track.opened.iter().find_map(|o| walk(&o.rows, path))
}

/// How many of a lane's calls have a row.
struct Room {
    path: Vec<usize>,
    running: usize,
    total: usize,
    shown: usize,
}

impl Room {
    fn rows(&self) -> usize {
        self.shown + usize::from(self.shown < self.total)
    }
}

fn collect_rooms(rows: &[OpenRow], at: &mut Vec<usize>, fixed: &mut usize, out: &mut Vec<Room>) {
    if rows.iter().any(|r| r.foldable) {
        let running = rows.iter().filter(|r| is_live(r.status)).count();
        out.push(Room {
            path: at.clone(),
            running,
            total: rows.len(),
            shown: running,
        });
        return;
    }
    for (i, row) in rows.iter().enumerate() {
        *fixed += 1;
        at.push(i);
        collect_rooms(&row.children, at, fixed, out);
        at.pop();
    }
}

fn rooms_for(rows: &[OpenRow]) -> (usize, Vec<Room>) {
    let (mut fixed, mut rooms) = (0, Vec::new());
    collect_rooms(rows, &mut Vec::new(), &mut fixed, &mut rooms);
    (fixed, rooms)
}

/// Whether every running lane and call has a row of its own when
/// `rows` are drawn in `height` rows.
pub fn running_rows_fit(rows: &[OpenRow], height: usize) -> bool {
    fn running(rows: &[OpenRow]) -> usize {
        rows.iter()
            .map(|r| usize::from(is_live(r.status)) + running(&r.children))
            .sum()
    }
    let shown = fit_rows(rows, height);
    let with_a_row = shown.iter().filter(|row| match row.what {
        Shown::Row(row) => is_live(row.status),
        Shown::More(_) => false,
    });
    with_a_row.count() == running(rows)
}

/// The rows that give every lane and every running call its own.
pub fn rows_wanted(rows: &[OpenRow]) -> usize {
    let (fixed, rooms) = rooms_for(rows);
    fixed + rooms.iter().map(Room::rows).sum::<usize>()
}

/// The lanes without a row, by the place of the lane they are in.
type Folded = BTreeMap<Vec<usize>, BTreeSet<usize>>;

/// Where each lane is that doesn't run, in the order they fold:
/// finished ones as drawn, then waiting ones from the last back.
fn lanes_to_fold(rows: &[OpenRow]) -> Vec<(Vec<usize>, usize)> {
    fn walk(
        rows: &[OpenRow],
        at: &mut Vec<usize>,
        done: &mut Vec<(Vec<usize>, usize)>,
        waiting: &mut Vec<(Vec<usize>, usize)>,
    ) {
        if rows.iter().any(|r| r.foldable) {
            return;
        }
        for (i, row) in rows.iter().enumerate() {
            match edge_style(row.status) {
                EdgeStyle::Past => done.push((at.clone(), i)),
                EdgeStyle::Ahead => waiting.push((at.clone(), i)),
                EdgeStyle::Live => {
                    at.push(i);
                    walk(&row.children, at, done, waiting);
                    at.pop();
                }
            }
        }
    }
    let (mut done, mut waiting) = (Vec::new(), Vec::new());
    walk(rows, &mut Vec::new(), &mut done, &mut waiting);
    done.into_iter().chain(waiting.into_iter().rev()).collect()
}

/// `rows` in `height` rows: every lane, then the running calls, then
/// what is left over shared out among the innermost lanes. When not
/// even the lanes fit, those that don't run fold first.
pub fn fit_rows(rows: &[OpenRow], height: usize) -> Vec<ShownRow<'_>> {
    if height == 0 {
        return Vec::new();
    }
    let (mut fixed, mut rooms) = rooms_for(rows);
    let mut folded = Folded::new();
    let calls = |rooms: &[Room]| rooms.iter().map(Room::rows).sum::<usize>();
    let fewest = rooms.iter().filter(|r| r.total > 0).count();
    if fixed + fewest > height {
        for (group, lane) in lanes_to_fold(rows) {
            if fixed + calls(&rooms) <= height {
                break;
            }
            let lanes = folded.entry(group).or_default();
            // The row that counts them stands in for the first.
            fixed -= usize::from(!lanes.is_empty());
            lanes.insert(lane);
        }
        folded.retain(|_, lanes| lanes.len() > 1);
    }
    let used = |rooms: &[Room]| fixed + calls(rooms);
    while used(&rooms) > height {
        let Some(most) = rooms.iter().map(|r| r.shown).max().filter(|&n| n > 0) else {
            break;
        };
        if let Some(room) = rooms.iter_mut().find(|r| r.shown == most) {
            room.shown -= 1;
        }
    }
    let mut order: Vec<usize> = (0..rooms.len()).collect();
    order.sort_by_key(|&i| std::cmp::Reverse(rooms[i].running));
    loop {
        let mut gave = false;
        for &i in &order {
            if rooms[i].shown == rooms[i].total {
                continue;
            }
            // The last call left over takes the row that counted it.
            let step = if rooms[i].shown + 2 == rooms[i].total {
                2
            } else {
                1
            };
            rooms[i].shown += step;
            if used(&rooms) > height {
                rooms[i].shown -= step;
            } else {
                gave = true;
            }
        }
        if !gave {
            break;
        }
    }
    let mut out = Vec::new();
    push_shown(rows, "", &mut Vec::new(), &rooms, &folded, &mut out);
    if out.len() > height {
        // Not even the running lanes fit: the last row counts the
        // others, at the depth of the outermost of them.
        let hidden = out.split_off(height - 1);
        let mut left_out = LeftOut::default();
        for (_, counts) in &hidden {
            left_out.add(counts);
        }
        out.push(more_row(&outermost_lead(&hidden), left_out));
    }
    out.into_iter().map(|(row, _)| row).collect()
}

/// The joints up to the outermost of `rows`, without its own.
fn outermost_lead(rows: &[(ShownRow<'_>, LeftOut)]) -> String {
    let joint: Vec<char> = rows
        .iter()
        .map(|(row, _)| row.joint.chars().collect::<Vec<_>>())
        .min_by_key(Vec::len)
        .unwrap_or_default();
    joint[..joint.len().saturating_sub(3)].iter().collect()
}

fn push_shown<'a>(
    rows: &'a [OpenRow],
    lead: &str,
    at: &mut Vec<usize>,
    rooms: &[Room],
    folded: &Folded,
    out: &mut Vec<(ShownRow<'a>, LeftOut)>,
) {
    let shown = rooms
        .iter()
        .find(|r| r.path == *at)
        .map_or(rows.len(), |r| r.shown);
    let folded_here = folded.get(at);
    let has_row = |i: usize| i < shown && !folded_here.is_some_and(|lanes| lanes.contains(&i));
    let mut left_out = LeftOut::default();
    for (_, row) in rows.iter().enumerate().filter(|(i, _)| !has_row(*i)) {
        left_out.count(row);
    }
    let counts_more = left_out != LeftOut::default();
    let last_shown = (0..rows.len()).rfind(|&i| has_row(i));
    for (i, row) in rows.iter().enumerate().filter(|(i, _)| has_row(*i)) {
        let last = !counts_more && Some(i) == last_shown;
        let joint = if last { "╚═ " } else { "╠═ " };
        let mut counts = LeftOut::default();
        counts.count(row);
        out.push((
            ShownRow {
                joint: format!("{lead}{joint}"),
                what: Shown::Row(row),
            },
            counts,
        ));
        at.push(i);
        let below = if last { "   " } else { "║  " };
        let lead = format!("{lead}{below}");
        push_shown(&row.children, &lead, at, rooms, folded, out);
        at.pop();
    }
    if counts_more {
        out.push(more_row(lead, left_out));
    }
}

fn more_row(lead: &str, left_out: LeftOut) -> (ShownRow<'static>, LeftOut) {
    let row = ShownRow {
        joint: format!("{lead}╚═ "),
        what: Shown::More(left_out.text()),
    };
    (row, left_out)
}

/// How many lanes and calls have no row: running, finished, waiting.
#[derive(Default, PartialEq)]
struct LeftOut {
    lanes: [usize; 3],
    calls: [usize; 3],
}

impl LeftOut {
    fn count(&mut self, row: &OpenRow) {
        let counts = match row.doing {
            Doing::Call(..) => &mut self.calls,
            _ => &mut self.lanes,
        };
        counts[match edge_style(row.status) {
            EdgeStyle::Live => 0,
            EdgeStyle::Past => 1,
            EdgeStyle::Ahead => 2,
        }] += 1;
    }

    fn add(&mut self, other: &LeftOut) {
        for i in 0..3 {
            self.lanes[i] += other.lanes[i];
            self.calls[i] += other.calls[i];
        }
    }

    /// `+ 1 more running · 3 more done · 2 waiting`: calls, unless
    /// there are lanes among them, then each count says which.
    fn text(&self) -> String {
        let only_calls = self.lanes == [0; 3];
        let mut parts = Vec::new();
        for (i, (more, state)) in [("more ", "running"), ("more ", "done"), ("", "waiting")]
            .into_iter()
            .enumerate()
        {
            for (count, one, many) in [
                (self.lanes[i], "lane ", "lanes "),
                (self.calls[i], "call ", "calls "),
            ] {
                let kind = match count {
                    0 => continue,
                    _ if only_calls => "",
                    1 => one,
                    _ => many,
                };
                parts.push(format!("{count} {more}{kind}{state}"));
            }
        }
        format!("+ {}", parts.join(" · "))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use electricity_platform::test_support::{assert_grows_at_most, computing_time};
    use serde_json::{Value, json};

    const NOW: &str = "2026-01-01T00:01:00Z";
    const FIRST: &str = "2026-01-01T00:00:00Z";

    pub(crate) fn plan_of(document: &str) -> crate::plan::PlanTree {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("main.yml");
        std::fs::write(&file, document).unwrap();
        let program = crate::plan::compile(&file, None, &indexmap::IndexMap::new()).unwrap();
        crate::plan::PlanTree::from_program(&program)
    }

    /// The track of `document` at the run's own level, as `state` has it.
    fn track_of(document: &str, state: &Value) -> Track {
        track_with(document, state, &mut crate::model::RunModel::new())
    }

    pub(crate) fn track_with(
        document: &str,
        state: &Value,
        model: &mut crate::model::RunModel,
    ) -> Track {
        track_of_plan(&plan_of(document), state, model)
    }

    pub(crate) fn track_of_plan(
        plan: &crate::plan::PlanTree,
        state: &Value,
        model: &mut crate::model::RunModel,
    ) -> Track {
        track_at("prime", plan, state, model)
    }

    pub(crate) fn track_at(
        host: &str,
        plan: &crate::plan::PlanTree,
        state: &Value,
        model: &mut crate::model::RunModel,
    ) -> Track {
        let rendered = crate::render::build_folded(
            "main.yml",
            "watch",
            plan,
            model,
            Some(state),
            crate::model::ProcessState::Running,
            0.0,
            NOW,
            &[],
            true,
            &Default::default(),
        );
        crate::rail::build_level_track(
            &rendered.unfolded_rows,
            &crate::model::flatten_state(state),
            plan,
            &rendered.header,
            Some(state),
            &chrono::FixedOffset::east_opt(0).unwrap(),
            model,
            NOW,
            host,
        )
    }

    const AGENT: &str = "name: main\neffects:\n  - type: tool\n    name: walk\n    provider: agent\n    params: {engine: pi, prompt: hi}\n";

    fn agent_state(live: Value) -> Value {
        json!({"prime": {"meta": {"created_at": FIRST}, "walk": {"value": null, "meta": {
            "created_at": FIRST, "completed_at": null, "provider": "agent", "live": live,
        }}}})
    }

    /// The same agent beside a running tool.
    const AGENT_AND_TOOL: &str = "name: main\neffects:\n  - type: dynamic\n    name: both\n    flow: tree\n    effects:\n      - {name: walk, type: tool, provider: agent, params: {engine: pi, prompt: hi}}\n      - {name: build, type: tool, provider: shell, params: {command: make}}\n";

    fn agent_and_tool_state(live: Value) -> Value {
        let mut state = agent_state(live);
        let walk = state["prime"]["walk"].take();
        state["prime"].as_object_mut().unwrap().remove("walk");
        state["prime"]["both"] = json!({
            "value": null, "meta": {"created_at": FIRST, "completed_at": null},
            "walk": walk,
            "build": {"value": null, "meta": {
                "created_at": FIRST, "completed_at": null, "provider": "shell",
            }},
        });
        state
    }

    fn view_of(transcript: &[Value]) -> Option<Rc<TranscriptView>> {
        let view = crate::transcript::build_transcript_view(transcript, false);
        Some(Rc::new(view))
    }

    fn tool_start(id: u64, target: &str) -> Value {
        json!({"t": FIRST, "type": "tool_start", "id": id, "tool": "bash", "target": target})
    }

    /// Alone, an agent's row names its engine and its model; a second
    /// running call, or a screen without the rows below it, puts what it
    /// is at into the row. The target is
    /// the open call's in the transcript, and the tool's name stands
    /// alone when that can't be read.
    #[test]
    fn a_call_that_asks_does_not_count_as_running() {
        assert_eq!(going_text(0, 0), "0 running");
        assert_eq!(going_text(3, 0), "3 running");
        assert_eq!(going_text(3, 1), "2 running · 1 asks");
        assert_eq!(going_text(2, 2), "2 ask");
    }

    #[test]
    fn a_running_agents_text_names_its_tool_and_the_tools_target() {
        let live = json!({
            "engine": "pi", "model": "large",
            "turns": 4, "context_tokens": 29_600, "transcript": "walk.jsonl", "updated_at": NOW,
            "current_tool": {"name": "bash", "started_at": NOW},
        });
        let texts =
            |texts: &[&str]| -> Vec<String> { texts.iter().map(|t| t.to_string()).collect() };
        let without_target = texts(&["turn 4", "bash", "ctx 30k"]);
        let with_target = texts(&["turn 4", "bash task order", "ctx 30k"]);
        let mut read = |transcript: &StepTranscript| {
            assert_eq!(transcript.path, "walk.jsonl");
            assert_eq!(transcript.started.as_deref(), Some(FIRST));
            view_of(&[tool_start(1, "task\n  order")])
        };

        let mut alone = track_of(AGENT, &agent_state(live.clone()));
        assert_eq!(
            alone.opened[0].rows[0].doing,
            Doing::Call("agent", texts(&["pi", "large"]))
        );
        assert_eq!(alone.lone_agent.as_ref().unwrap().doing, without_target);
        add_transcripts(&mut alone, NOW, &mut |_| None);
        assert_eq!(alone.lone_agent.as_ref().unwrap().doing, without_target);
        add_transcripts(&mut alone, NOW, &mut read);
        assert_eq!(alone.lone_agent.as_ref().unwrap().doing, with_target);
        alone.move_lone_agent_into_its_row();
        assert_eq!(
            (&alone.opened[0].rows[0].doing, &alone.lone_agent),
            (&Doing::Call("agent", with_target.clone()), &None)
        );

        let mut beside = track_of(AGENT_AND_TOOL, &agent_and_tool_state(live));
        assert_eq!(
            (beside.opened[0].running_calls, &beside.lone_agent),
            (2, &None)
        );
        add_transcripts(&mut beside, NOW, &mut read);
        let walk = beside.opened[0].rows.iter().find(|r| r.name == "walk");
        assert_eq!(walk.unwrap().doing, Doing::Call("agent", with_target));
        assert!(beside.ahead().is_empty());
    }

    #[test]
    fn a_lone_agent_tells_its_last_words_and_its_last_eight_calls() {
        let live = json!({
            "engine": "pi", "turns": 9, "transcript": "walk.jsonl", "updated_at": NOW,
            "tool_calls": 11, "tools": {
                "bash": {"calls": 3, "ms": 1}, "edit": {"calls": 0, "ms": 0}, "read": {"calls": 8, "ms": 1},
            },
        });
        let mut transcript = Vec::new();
        for id in 1..=10 {
            transcript.push(tool_start(id, &format!("step {id}")));
            if id < 10 {
                let end =
                    json!({"t": FIRST, "type": "tool_end", "id": id, "ok": id != 9, "ms": 1500});
                transcript.push(end);
            }
        }
        transcript.push(json!({"t": FIRST, "type": "reply", "text": "One.\n\nTwo."}));
        let mut track = track_of(AGENT, &agent_state(live));
        add_transcripts(&mut track, NOW, &mut |_| view_of(&transcript));
        let agent = track.lone_agent.unwrap();
        assert_eq!(
            agent.tool_calls.as_deref(),
            Some("11 tool calls: 8 read, 3 bash")
        );
        assert_eq!(agent.said.as_deref(), Some("One. Two."));
        let calls: Vec<_> = agent
            .calls
            .iter()
            .map(|call| (call.target.as_deref().unwrap(), call.status, call.time_s))
            .collect();
        assert_eq!(calls.len(), 8);
        assert_eq!(calls[0], ("step 10", StatusKind::Running, Some(60.0)));
        assert_eq!(calls[1], ("step 9", StatusKind::Failed, Some(1.5)));
        assert_eq!(calls[7], ("step 3", StatusKind::Done, Some(1.5)));
    }

    /// Only the run's own phases have figures in the history, and only
    /// a phase that waits says what it is for. One with neither is
    /// still ahead.
    #[test]
    fn a_waiting_phase_has_its_figures_and_its_description() {
        let document = "name: main\neffects:\n  - {name: one, type: tool, provider: shell, description: First., params: {command: ls}}\n  - {name: two, type: tool, provider: shell, description: Second., params: {command: ls}}\n  - {name: three, type: tool, provider: shell, params: {command: ls}}\n";
        let plan = plan_of(document);
        let state = json!({"prime": {"meta": {"created_at": FIRST}, "one": {
            "value": null, "meta": {"created_at": FIRST, "completed_at": null, "provider": "shell"},
        }}});
        let mut model = crate::model::RunModel::new();
        let mut rendered = crate::render::build_folded(
            "main.yml",
            "watch",
            &plan,
            &mut model,
            Some(&state),
            crate::model::ProcessState::Running,
            0.0,
            NOW,
            &[],
            true,
            &Default::default(),
        );
        let usual = |name: &str| PhaseUsual {
            name: name.to_string(),
            usual_s: Some(17.0),
            range_s: Some((14.0, 20.0)),
            usual_tokens: None,
            usual_cost_usd: None,
            worked_runs: 4,
            runs: 10,
        };
        rendered.header.history_phases = std::sync::Arc::new(vec![usual("one"), usual("two")]);
        let track = crate::rail::build_level_track(
            &rendered.unfolded_rows,
            &crate::model::flatten_state(&state),
            &plan,
            &rendered.header,
            Some(&state),
            &chrono::FixedOffset::east_opt(0).unwrap(),
            &model,
            NOW,
            "prime",
        );
        let phases: Vec<_> = track
            .phases
            .iter()
            .map(|p| (p.usual.clone(), p.description.as_deref()))
            .collect();
        assert_eq!(
            phases,
            [
                (Some(usual("one")), None),
                (Some(usual("two")), Some("Second.")),
                (None, None),
            ]
        );
        let ahead: Vec<&str> = track.ahead().iter().map(|p| p.name.as_str()).collect();
        assert_eq!(ahead, ["two", "three"], "the only running call is a tool");
    }

    /// A branch that started before the one written above it doesn't
    /// come before it, on the track or below the rule.
    #[test]
    fn phases_and_lanes_are_in_plan_order_whichever_started_first() {
        let tool = |name: &str| {
            format!(
                "{{type: tool, name: {name}, provider: shell, params: {{command: \"true\", allowed_commands: [\"true\"]}}}}"
            )
        };
        let document = format!(
            "name: main\neffects:\n  - {}\n  - type: dynamic\n    name: fan\n    flow: tree\n    effects:\n      - {}\n      - {}\n",
            tool("zero"),
            tool("two"),
            tool("one"),
        );
        let running = |at: &str| json!({"value": null, "meta": {"created_at": at, "completed_at": null, "provider": "shell"}});
        let state = json!({"prime": {
            "meta": {"created_at": FIRST},
            "zero": {"value": "", "meta": {"created_at": FIRST, "completed_at": FIRST, "provider": "shell"}},
            "fan": {"value": null, "meta": {"created_at": FIRST, "completed_at": null},
                "one": running("2026-01-01T00:00:01Z"),
                "two": running("2026-01-01T00:00:02Z"),
            },
        }});
        let track = track_of(&document, &state);
        let phases: Vec<&str> = track.phases.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(phases, ["zero", "fan"]);
        let lanes: Vec<&str> = track.opened[0]
            .rows
            .iter()
            .map(|r| r.name.as_str())
            .collect();
        assert_eq!(lanes, ["two", "one"]);
    }

    /// A named `if` that is a branch of a parallel section has a lane:
    /// its steps are those of the branch it took (issue #993).
    #[test]
    fn a_lane_leaves_out_the_branch_not_taken() {
        let document = r#"
name: main
effects:
  - type: dynamic
    name: fan
    flow: tree
    effects:
      - type: if
        name: gate
        if: {mode: cel, expr: "true"}
        then: [{type: prompt, name: fix, template: x}, {type: prompt, name: check, template: x}]
        else: [{type: prompt, name: reply, template: x}]
      - {type: prompt, name: other, template: x}
"#;
        let running = json!({"created_at": FIRST, "completed_at": null});
        let mut gate = running.clone();
        gate["branch"] = json!("then");
        let state = json!({"prime": {"meta": running, "fan": {"value": null, "meta": running,
            "gate": {"value": null, "meta": gate, "fix": {"value": null, "meta": running}},
            "other": {"value": null, "meta": running},
        }}});
        let track = track_of(document, &state);
        let lane = &track.opened[0].rows[0];
        assert_eq!(lane.name, "gate");
        let Doing::Steps(steps) = &lane.doing else {
            panic!("{:?}", lane.doing);
        };
        let steps: Vec<&str> = steps.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(steps, ["fix", "check"]);
    }

    fn row(name: &str, status: StatusKind, doing: Doing, children: Vec<OpenRow>) -> OpenRow {
        OpenRow {
            path: name.to_string(),
            name: name.to_string(),
            kind: RowKind::Prompt,
            status,
            time_s: None,
            foldable: matches!(doing, Doing::Call(..)),
            doing,
            completed_at: None,
            transcript: None,
            children,
        }
    }

    /// A lane with `running`, `done` and `waiting` calls, in that order.
    fn lane_of(name: &str, running: usize, done: usize, waiting: usize) -> OpenRow {
        let calls = [
            ("r", running, StatusKind::Running),
            ("d", done, StatusKind::Done),
            ("w", waiting, StatusKind::Pending),
        ]
        .into_iter()
        .flat_map(|(letter, count, status)| {
            (1..=count).map(move |n| {
                row(
                    &format!("{letter}{n}"),
                    status,
                    Doing::Call("prompt", Vec::new()),
                    Vec::new(),
                )
            })
        })
        .collect();
        row(name, StatusKind::Running, Doing::Steps(Vec::new()), calls)
    }

    fn fitted(rows: &[OpenRow], height: usize) -> Vec<String> {
        fit_rows(rows, height)
            .into_iter()
            .map(|r| match r.what {
                Shown::Row(row) => format!("{}{}", r.joint, row.name),
                Shown::More(text) => format!("{}{text}", r.joint),
            })
            .collect()
    }

    /// How long it takes to build a tree loop with `passes` passes, the
    /// first `started` of them running: right after a new state, or
    /// `again` with that state unchanged.
    fn building_a_tree_loop(
        passes: u64,
        started: u64,
        again: bool,
    ) -> impl FnMut() -> std::time::Duration {
        let plan = plan_of(
            "name: main\ninterface:\n  inputs:\n    topics: {type: array}\neffects:\n  - type: loop\n    name: drafts\n    flow: tree\n    max_concurrency: 4\n    each: {in: input.topics, as: topic}\n    label: \"{{topic.name}}\"\n    body:\n      - {type: tool, name: write, provider: shell, params: {command: \"true\", allowed_commands: [\"true\"]}}\n",
        );
        let row = |path: String, depth: usize, kind: RowKind| Row {
            label: path.rsplit('.').next().unwrap().to_string(),
            path,
            depth,
            kind,
            status: crate::model::RowStatus {
                kind: StatusKind::Running,
                skip_reason: None,
                retrying: false,
            },
            duration_s: None,
            loop_progress: (kind == RowKind::Loop).then_some(crate::render::LoopProgress {
                done: 0,
                total: Some(passes),
                eta_s: None,
            }),
            dim: None,
            has_children: kind != RowKind::Tool,
        };
        let names: Vec<String> = (0..passes).map(|i| format!("t{i}")).collect();
        let topics: Vec<Value> = names.iter().map(|name| json!({"name": name})).collect();
        let state = json!({
            "input": {"topics": topics},
            "prime": {"drafts": {"value": null, "meta": {
                "created_at": FIRST,
                "pass_labels": names[..started as usize],
            }}},
        });
        let mut model = crate::model::RunModel::new();
        let process = crate::model::ProcessState::Running;
        let header = crate::render::build(
            "main.yml",
            "watch",
            &plan,
            &mut model,
            None,
            process,
            0.0,
            NOW,
            &[],
        )
        .header;
        let mut rows = vec![
            row("prime".to_string(), 0, RowKind::Root),
            row("prime.drafts".to_string(), 1, RowKind::Loop),
        ];
        for index in 0..started {
            let pass = format!("prime.drafts.iter_{index}");
            rows.push(row(pass.clone(), 2, RowKind::Pass));
            rows.push(row(format!("{pass}.write"), 3, RowKind::Tool));
        }
        let build = move |model: &crate::model::RunModel| {
            let flat = crate::model::flatten_state(&state);
            let ctx = Ctx {
                flat: &flat,
                plan: &plan,
                unfolded_rows: &rows,
                header: &header,
                state: Some(&state),
                model,
                now: NOW,
            };
            let (track, took) = computing_time(|| build_track(None, &TrackCtx::new(ctx, "prime")));
            let calls = &track.opened[0].rows;
            assert_eq!(calls.len() as u64, passes);
            for at in [0, passes.min(MOST_PANE_ROWS as u64) - 1] {
                assert_eq!(calls[at as usize].name, format!("t{at}"));
            }
            took
        };
        build(&model);
        move || {
            if !again {
                model.note_new_state();
            }
            build(&model)
        }
    }

    /// Ten times the passes take about ten times as long to build,
    /// whether they have started or not; looking each one up by
    /// scanning every row takes far longer. A new state's first build
    /// grows less: it renders a name only for the waiting passes that
    /// can get a row.
    #[test]
    fn a_tree_loop_of_5000_passes_is_built_in_near_linear_time() {
        let grows_at_most = |most: f64, started: fn(u64) -> u64, again: bool| {
            assert_grows_at_most(most, [500, 5000], |passes| {
                building_a_tree_loop(passes as u64, started(passes as u64), again)
            });
        };
        let waiting = |_| 1;
        grows_at_most(5.0, waiting, false);
        grows_at_most(25.0, waiting, true);
        let all_started = |passes| passes;
        grows_at_most(25.0, all_started, false);
        grows_at_most(25.0, all_started, true);
    }

    /// The pass or call that runs is followed, not the branch it is in.
    #[test]
    fn following_selects_the_first_running_pass_or_call_at_any_depth() {
        let follow = |rows: Vec<OpenRow>| {
            let track = Track {
                opened: vec![Opened {
                    phase: "check".to_string(),
                    name: "check".to_string(),
                    section: None,
                    running_calls: 0,
                    asking_calls: 0,
                    rows,
                }],
                ..Track::default()
            };
            followed_row(&track, None).map(str::to_string)
        };
        let lane = |name: &str, kind: RowKind, status: StatusKind, children: Vec<OpenRow>| {
            let mut lane = row(name, status, Doing::Steps(Vec::new()), children);
            lane.kind = kind;
            lane
        };
        let (done, running) = (StatusKind::Done, StatusKind::Running);
        let passes = || {
            vec![
                lane("first", RowKind::Pass, done, Vec::new()),
                lane(
                    "second",
                    RowKind::Pass,
                    running,
                    vec![lane_of("x", 1, 0, 0)],
                ),
            ]
        };
        let branch = lane("inspect", RowKind::Use, running, passes());
        assert_eq!(follow(vec![branch]).as_deref(), Some("second"));
        let branch = lane(
            "lint",
            RowKind::Use,
            running,
            lane_of("x", 2, 1, 0).children,
        );
        assert_eq!(follow(vec![branch]).as_deref(), Some("r1"));
        // A question goes first, in the row that holds it, and the oldest is given.
        let track = Track {
            opened: vec![Opened {
                phase: "p".to_string(),
                name: "p".to_string(),
                section: None,
                running_calls: 0,
                asking_calls: 0,
                rows: vec![lane(
                    "p.x",
                    RowKind::Loop,
                    running,
                    vec![
                        lane("p.x.iter_0", RowKind::Pass, running, Vec::new()),
                        lane("p.x.iter_1", RowKind::Pass, running, Vec::new()),
                    ],
                )],
            }],
            ..Track::default()
        };
        assert_eq!(followed_row(&track, None), Some("p.x.iter_0"));
        let asks = Some("p.x.iter_1.go");
        assert_eq!(followed_row(&track, asks), Some("p.x.iter_1"));
        assert_eq!(followed_row(&track, Some("p.y")), Some("p.x.iter_0"));
        let empty = lane("setup", RowKind::Use, running, Vec::new());
        assert_eq!(follow(vec![empty]).as_deref(), Some("setup"));
    }

    /// Every lane has its row, and the lane with the most calls gives
    /// up rows first; each lane's last row counts what it left out.
    #[test]
    fn running_calls_give_up_rows_before_a_lane_does() {
        let rows = [lane_of("a", 4, 3, 3), lane_of("b", 2, 1, 0)];
        assert_eq!(rows_wanted(&rows), 10);
        assert_eq!(
            fitted(&rows, 10),
            [
                "╠═ a",
                "║  ╠═ r1",
                "║  ╠═ r2",
                "║  ╠═ r3",
                "║  ╠═ r4",
                "║  ╚═ + 3 more done · 3 waiting",
                "╚═ b",
                "   ╠═ r1",
                "   ╠═ r2",
                "   ╚═ d1",
            ]
        );
        assert_eq!(
            fitted(&rows, 7),
            [
                "╠═ a",
                "║  ╠═ r1",
                "║  ╚═ + 3 more running · 3 more done · 3 waiting",
                "╚═ b",
                "   ╠═ r1",
                "   ╠═ r2",
                "   ╚═ d1",
            ]
        );
        for height in 1..=20 {
            assert!(fit_rows(&rows, height).len() <= height, "{height}");
        }
    }

    /// What is left over goes to finished and waiting calls, and a
    /// row is never spent on counting a single call.
    #[test]
    fn rows_left_over_go_to_the_calls_that_dont_run() {
        let rows = [lane_of("a", 1, 1, 1)];
        assert_eq!(
            fitted(&rows, 3),
            ["╚═ a", "   ╠═ r1", "   ╚═ + 1 more done · 1 waiting"]
        );
        assert_eq!(
            fitted(&rows, 4),
            ["╚═ a", "   ╠═ r1", "   ╠═ d1", "   ╚═ w1"]
        );
        assert_eq!(fitted(&rows, 40).len(), 4);
    }

    #[test]
    fn with_too_few_rows_for_the_lanes_the_last_row_counts_them() {
        let rows: Vec<OpenRow> = ["a", "b", "c", "d"]
            .iter()
            .map(|name| lane_of(name, 0, 0, 0))
            .collect();
        assert_eq!(fitted(&rows, 4), ["╠═ a", "╠═ b", "╠═ c", "╚═ d"]);
        assert_eq!(
            fitted(&rows, 3),
            ["╠═ a", "╠═ b", "╚═ + 2 more lanes running"]
        );
        assert_eq!(fitted(&rows, 1), ["╚═ + 4 more lanes running"]);
        assert!(fitted(&rows, 0).is_empty());
    }

    /// Late in a long loop the lanes that run are far down: finished
    /// lanes give up their rows, then waiting ones, and only then do
    /// running ones.
    #[test]
    fn finished_and_then_waiting_lanes_fold_before_a_running_one_does() {
        let lane = |name: &str, status: StatusKind, calls: usize| {
            let mut lane = lane_of(name, calls, 0, 0);
            lane.status = status;
            lane
        };
        let (done, running, waiting) = (StatusKind::Done, StatusKind::Running, StatusKind::Pending);
        let rows = [
            lane("a", done, 0),
            lane("b", done, 0),
            lane("c", running, 1),
            lane("d", done, 0),
            lane("e", running, 1),
            lane("f", waiting, 0),
            lane("g", waiting, 0),
        ];
        assert_eq!(fitted(&rows, 9).len(), 9);
        assert_eq!(
            fitted(&rows, 8),
            [
                "╠═ c",
                "║  ╚═ r1",
                "╠═ d",
                "╠═ e",
                "║  ╚═ r1",
                "╠═ f",
                "╠═ g",
                "╚═ + 2 more lanes done",
            ]
        );
        assert_eq!(
            fitted(&rows, 6),
            [
                "╠═ c",
                "║  ╚═ r1",
                "╠═ e",
                "║  ╚═ r1",
                "╠═ f",
                "╚═ + 3 more lanes done · 1 lane waiting",
            ]
        );
        assert_eq!(
            fitted(&rows, 3),
            [
                "╠═ c",
                "║  ╚═ + 1 more running",
                "╚═ + 1 more lane running · 1 more call running · 3 more lanes done · 2 lanes waiting",
            ]
        );
        // What is left out of one lane alone is counted inside it.
        let branch = row("x", running, Doing::Steps(Vec::new()), rows[2..5].to_vec());
        assert_eq!(
            fitted(&[branch], 3),
            [
                "╚═ x",
                "   ╠═ c",
                "   ╚═ + 1 more lane running · 2 more calls running · 1 more lane done",
            ]
        );
    }

    /// A sequential loop opens the pass that runs, with no row for the
    /// pass itself: its call carries the pass's label.
    #[test]
    fn a_sequential_loop_opens_the_running_passs_call() {
        let tool = |name: &str| {
            format!(
                "{{type: tool, name: {name}, provider: shell, params: {{command: \"true\", allowed_commands: [\"true\"]}}}}"
            )
        };
        let document = |body: &str| {
            format!(
                "name: main\ninterface:\n  inputs:\n    files: {{type: array, default: [a, b, c]}}\neffects:\n  - type: loop\n    name: files\n    each: {{in: input.files, as: file}}\n    label: \"{{{{file}}}}\"\n    body:\n{body}"
            )
        };
        let one = document(&format!("      - {}\n", tool("save")));
        let two = document(&format!(
            "      - {}\n      - {}\n",
            tool("save"),
            tool("check")
        ));
        let done = json!({"value": "", "meta": {"created_at": FIRST, "completed_at": FIRST, "provider": "shell"}});
        let running = json!({"value": null, "meta": {"created_at": FIRST, "completed_at": null, "provider": "shell"}});
        let state = json!({"prime": {"meta": {"created_at": FIRST}, "files": {
            "value": null,
            "meta": {"created_at": FIRST, "completed_at": null, "pass_labels": ["a", "b"],
                "progress": {"done": 1, "total": 3}},
            "iter_0": {"save": done},
            "iter_1": {"save": running},
        }}});
        for (document, calls) in [(&one, &["b"][..]), (&two, &["b › save", "b › check"])] {
            let track = track_of(document, &state);
            assert_eq!(track.phases.len(), 1);
            let opened = &track.opened[0];
            assert_eq!(
                opened.section,
                Some((RowKind::Loop, "pass 2 of 3".to_string()))
            );
            assert_eq!(opened.running_calls, 1);
            let names: Vec<&str> = opened.rows.iter().map(|r| r.name.as_str()).collect();
            assert_eq!(names, calls);
            assert_eq!(followed_row(&track, None), Some("prime.files.iter_1.save"));
        }
    }

    /// A phase whose steps run one after the other has a row for each
    /// of its calls: the running one, the finished ones, latest first,
    /// then those to come. A container that has ended adds only the
    /// calls it made.
    #[test]
    fn a_sequential_phase_has_a_row_for_every_call() {
        let tool = |name: &str| {
            format!(
                "{{type: tool, name: {name}, provider: shell, params: {{command: \"true\", allowed_commands: [\"true\"]}}}}"
            )
        };
        let document = format!(
            "name: main\neffects:\n  - type: dynamic\n    name: build\n    flow: chain\n    effects:\n      - {}\n      - type: if\n        name: fast\n        if: {{mode: cel, expr: \"true\"}}\n        then:\n          - {}\n          - {}\n      - {}\n      - {}\n",
            tool("fetch"),
            tool("copy"),
            tool("link"),
            tool("compile"),
            tool("test"),
        );
        let done = |at: &str| json!({"value": "", "meta": {"created_at": FIRST, "completed_at": at, "provider": "shell"}});
        let state = json!({"prime": {"meta": {"created_at": FIRST}, "build": {
            "value": null,
            "meta": {"created_at": FIRST, "completed_at": null, "flow": "chain"},
            "fetch": done("2026-01-01T00:00:01Z"),
            "fast": {
                "value": null,
                "meta": {"created_at": FIRST, "completed_at": "2026-01-01T00:00:02Z", "branch": "then"},
                "copy": done("2026-01-01T00:00:02Z"),
            },
            "compile": {"value": null, "meta": {"created_at": FIRST, "completed_at": null, "provider": "shell"}},
        }}});
        let track = track_of(&document, &state);
        let opened = &track.opened[0];
        let names: Vec<&str> = opened.rows.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(names, ["compile", "copy", "fetch", "test"]);
        assert_eq!(opened.running_calls, 1);
        assert_eq!(
            fitted(&opened.rows, 2),
            ["╠═ compile", "╚═ + 2 more done · 1 waiting"]
        );
        assert_eq!(
            opened.rows[3].doing,
            Doing::Call("tool", vec!["true".to_string()])
        );
    }

    /// The state can be a second behind the events: the rule counts the
    /// pass the events say has started.
    #[test]
    fn a_sequential_loops_pass_count_follows_events_ahead_of_the_state() {
        let document = "name: main\neffects:\n  - type: loop\n    name: rounds\n    while: {mode: cel, expr: \"true\"}\n    max_iterations: 3\n    body:\n      - {type: tool, name: step, provider: shell, params: {command: \"true\", allowed_commands: [\"true\"]}}\n";
        let running = json!({"value": null, "meta": {"created_at": FIRST, "completed_at": null, "provider": "shell"}});
        let state = json!({"prime": {"meta": {"created_at": FIRST}, "rounds": {
            "value": null,
            "meta": {"created_at": FIRST, "completed_at": null, "progress": {"done": 0, "total": 3}},
            "iter_0": {"step": running},
        }}});
        let mut model = crate::model::RunModel::new();
        let pass = |track: Track| track.opened[0].section.clone().map(|(_, text)| text);
        let track = track_with(document, &state, &mut model);
        assert_eq!(pass(track).as_deref(), Some("pass 1 of ≤3"));
        model.observe_event(&crate::observe::Event::Start {
            ts: NOW.to_string(),
            id: None,
            path: "prime.rounds.iter_1.step".to_string(),
            label: None,
        });
        let track = track_with(document, &state, &mut model);
        assert_eq!(pass(track).as_deref(), Some("pass 2 of ≤3"));
    }

    /// Past a few seconds without a word from its session, a running
    /// agent's text says how long, whether it runs alone or not, and the
    /// transcript's open target has no tool to follow.
    #[test]
    fn a_quiet_agents_text_says_for_how_long_in_place_of_its_tool() {
        let live = |updated_at: &str| {
            json!({
                "engine": "pi", "turns": 12, "context_tokens": 29_600, "transcript": "walk.jsonl",
                "updated_at": updated_at, "current_tool": {"name": "bash", "started_at": FIRST},
            })
        };
        let mut read = |_: &StepTranscript| view_of(&[tool_start(1, "task order")]);
        for (updated_at, second) in [
            ("2026-01-01T00:00:55Z", "bash task order"),
            ("2026-01-01T00:00:19Z", "quiet 41s"),
        ] {
            let wanted = ["turn 12", second, "ctx 30k"].map(str::to_string);
            let mut alone = track_of(AGENT, &agent_state(live(updated_at)));
            add_transcripts(&mut alone, NOW, &mut read);
            assert_eq!(alone.lone_agent.unwrap().doing, wanted);
            let mut beside = track_of(AGENT_AND_TOOL, &agent_and_tool_state(live(updated_at)));
            add_transcripts(&mut beside, NOW, &mut read);
            let walk = beside.opened[0].rows.iter().find(|r| r.name == "walk");
            assert_eq!(walk.unwrap().doing, Doing::Call("agent", wanted.to_vec()));
        }
    }

    /// The run has ended, so however fresh its record, the agent can't
    /// be running.
    #[test]
    fn an_agent_an_interrupted_run_left_behind_reads_stopped() {
        let state = agent_state(json!({
            "turns": 4, "context_tokens": 29_600, "updated_at": NOW,
            "current_tool": {"name": "bash", "started_at": FIRST},
        }));
        let plan = plan_of(AGENT);
        let flat = crate::model::flatten_state(&state);
        let mut model = crate::model::RunModel::new();
        for interrupted in [true, false] {
            let rendered = crate::render::build_folded(
                "main.yml",
                "watch",
                &plan,
                &mut model,
                Some(&state),
                crate::model::ProcessState::exited(interrupted),
                0.0,
                NOW,
                &[],
                true,
                &Default::default(),
            );
            let ctx = Ctx {
                flat: &flat,
                plan: &plan,
                unfolded_rows: &rendered.unfolded_rows,
                header: &rendered.header,
                state: Some(&state),
                model: &model,
                now: NOW,
            };
            let record = crate::record::build_record(ctx, false);
            let on_the_tape = record.phases[0].own_call.as_ref().unwrap();
            assert_eq!(on_the_tape.result, "stopped · turn 4");
            let ctx = TrackCtx::new(ctx, "prime");
            let walk = ctx.unfolded_rows.iter().find(|r| r.path == "prime.walk");
            let walk = call(walk.unwrap(), "walk".to_string(), &ctx);
            let wanted = ["stopped", "turn 4"].map(str::to_string);
            assert_eq!(walk.doing, Doing::Call("agent", wanted.to_vec()));
        }
    }

    /// Between two tool calls the text has no tool, and the transcript
    /// of an agent beside another call isn't read.
    #[test]
    fn an_agent_between_two_tools_names_none() {
        let live = json!({"turns": 4, "transcript": "walk.jsonl", "updated_at": NOW});
        let mut alone = track_of(AGENT, &agent_state(live.clone()));
        add_transcripts(&mut alone, NOW, &mut |_| view_of(&[tool_start(1, "old")]));
        assert_eq!(alone.lone_agent.unwrap().doing, ["turn 4"]);
        let mut beside = track_of(AGENT_AND_TOOL, &agent_and_tool_state(live));
        add_transcripts(&mut beside, NOW, &mut |path| panic!("{path:?} is read"));
        let walk = beside.opened[0].rows.iter().find(|r| r.name == "walk");
        let turn = vec!["turn 4".to_string()];
        assert_eq!(walk.unwrap().doing, Doing::Call("agent", turn));
    }
}
