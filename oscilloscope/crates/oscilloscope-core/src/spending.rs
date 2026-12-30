//! The Signal's figures (`design/tui-design.md` §2.2): when the run's
//! input was used, which phase used it, and what is still to come.

use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;

use serde_json::Value;

use crate::biggest_calls::{BiggestCall, biggest_calls};
use crate::diff::parse_instant;
use crate::history::EVENT_TS_PRECISION_S;
use crate::model::{NodeMeta, RunModel, StatusKind, StepInterval};
use crate::observe::duration_seconds;
use crate::phase::{PhaseStage, PhaseUsual, phase_owners, phase_stages, planned_phases};
use crate::plan::{ConditionInfo, ConditionMode, LeafEffectKind, PlanEntryKind, PlanTree};
use crate::questions::{OwnTime, Wait, is_in};
use crate::render::{Header, Row, RowKind, row_kind_for};
use crate::spending_chart::Window;
use crate::track::{OpenRow, is_live};
use crate::transcript::{StepTranscript, TranscriptView};

/// Input used evenly over a stretch of the run, in seconds from its
/// start.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct InputSpan {
    pub start_s: f64,
    pub end_s: f64,
    pub new: f64,
    /// Read again from cache.
    pub cached: f64,
}

/// The input of each column of the chart, as a rate per minute.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Columns {
    /// Where the first one starts, from the run's start.
    pub start_s: f64,
    pub column_s: f64,
    pub new: Vec<f64>,
    pub cached: Vec<f64>,
}

impl Columns {
    pub fn new(column_s: f64, width: usize) -> Self {
        Columns {
            start_s: 0.0,
            column_s,
            new: vec![0.0; width],
            cached: vec![0.0; width],
        }
    }

    /// Adds the input of `span`, used from `start_s` to `end_s` after the
    /// first column's start. What is left or right of the columns isn't
    /// in any.
    pub fn add(&mut self, start_s: f64, end_s: f64, span: &InputSpan) {
        let whole_s = (end_s - start_s).max(1e-6);
        let length_s = self.column_s * self.new.len() as f64;
        if length_s <= 0.0 || start_s >= length_s || start_s + whole_s <= 0.0 {
            return;
        }
        let last = self.new.len() - 1;
        let first = ((start_s / self.column_s) as usize).min(last);
        for column in first..=((end_s / self.column_s) as usize).clamp(first, last) {
            let from = start_s.max(column as f64 * self.column_s);
            let to = (start_s + whole_s).min((column + 1) as f64 * self.column_s);
            let part = (to - from).max(0.0) / whole_s * 60.0 / self.column_s;
            self.new[column] += span.new * part;
            self.cached[column] += span.cached * part;
        }
    }

    pub fn total(&self, column: usize) -> f64 {
        self.new[column] + self.cached[column]
    }

    /// The largest column's rate and the time of its middle, the first
    /// of equal ones.
    pub fn peak(&self) -> Option<(f64, f64)> {
        let mut peak: Option<(f64, f64)> = None;
        for column in 0..self.new.len() {
            let rate = self.total(column);
            // Columns of one span are equal but for rounding.
            if rate > peak.map_or(0.0, |(largest, _)| largest * (1.0 + 1e-9)) {
                let middle_s = self.start_s + (column as f64 + 0.5) * self.column_s;
                peak = Some((rate, middle_s));
            }
        }
        peak
    }
}

/// The smallest of 1, 2, 4 and 8 times a power of ten that holds `rate`.
pub fn round_top(rate: f64) -> f64 {
    let mut decade = 1.0;
    loop {
        for step in [1.0, 2.0, 4.0, 8.0] {
            if step * decade >= rate {
                return step * decade;
            }
        }
        decade *= 10.0;
    }
}

/// What a group of calls used, and how many there were.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Spend {
    pub tokens: u64,
    /// The finished calls' tokens without a price.
    pub unpriced_tokens: u64,
    pub cost_usd: Option<f64>,
    pub prompts: u64,
    pub agents: u64,
    pub decisions: u64,
    pub tools: u64,
    pub turns: u64,
    /// Of all of those, the calls still running.
    /// With those that ask.
    pub running: u64,
    /// Those that wait for a person.
    pub asking: u64,
    pub running_prompts: u64,
    pub running_agents: u64,
    pub running_tools: u64,
}

fn counted(n: u64, noun: &str) -> String {
    format!("{n} {noun}{}", if n == 1 { "" } else { "s" })
}

impl Spend {
    fn add(&mut self, call: &Call) {
        self.tokens += call.tokens();
        if let Some(usd) = call.cost_usd.filter(|usd| *usd > 0.0) {
            self.cost_usd = Some(self.cost_usd.unwrap_or(0.0) + usd);
        } else if !call.running {
            self.unpriced_tokens += call.tokens();
        }
        let running = u64::from(call.running);
        self.running += running;
        self.asking += u64::from(call.asks);
        match call.kind {
            CallKind::Prompt => {
                self.prompts += call.count();
                self.running_prompts += running;
            }
            CallKind::Agent => {
                self.agents += call.count();
                self.running_agents += running;
            }
            CallKind::Decision => self.decisions += call.count(),
            CallKind::Tool => {
                self.tools += call.count();
                self.running_tools += running;
            }
        }
        self.turns += call.turns;
    }

    pub(crate) fn of<'a>(calls: impl IntoIterator<Item = &'a Call>) -> Self {
        let mut spend = Spend::default();
        calls.into_iter().for_each(|call| spend.add(call));
        spend
    }

    pub fn sum<'a>(all: impl IntoIterator<Item = &'a Spend>) -> Self {
        let mut sum = Spend::default();
        for spend in all {
            sum.tokens += spend.tokens;
            sum.unpriced_tokens += spend.unpriced_tokens;
            if let Some(usd) = spend.cost_usd {
                sum.cost_usd = Some(sum.cost_usd.unwrap_or(0.0) + usd);
            }
            sum.prompts += spend.prompts;
            sum.agents += spend.agents;
            sum.decisions += spend.decisions;
            sum.tools += spend.tools;
            sum.turns += spend.turns;
            sum.running += spend.running;
            sum.asking += spend.asking;
            sum.running_prompts += spend.running_prompts;
            sum.running_agents += spend.running_agents;
            sum.running_tools += spend.running_tools;
        }
        sum
    }

    /// Whether the cost can still grow, or leaves out a part.
    pub fn cost_is_lower_bound(&self) -> bool {
        self.running > 0 || self.unpriced_share() >= crate::format::MIN_UNPRICED_SHARE
    }

    pub fn unpriced_share(&self) -> f64 {
        self.unpriced_tokens as f64 / self.tokens.max(1) as f64
    }

    /// `CALLS`: `7 prompts done · 8 running · 3 waiting`. Tools are
    /// named only when nothing else ran.
    pub fn calls_text(&self, waiting: u64) -> String {
        let is_one_running_agent = self.running == 1 && self.running_agents == 1;
        if is_one_running_agent && self.agents == 1 && self.prompts + self.decisions == 0 {
            return "1 agent running".to_string();
        }
        let running_decisions =
            self.running - self.running_prompts - self.running_agents - self.running_tools;
        let done = [
            (self.prompts - self.running_prompts, "prompt"),
            (self.agents - self.running_agents, "agent"),
            (self.decisions - running_decisions, "decision"),
            (self.tools - self.running_tools, "tool"),
        ];
        let has_calls = self.prompts + self.agents + self.decisions > 0;
        let mut parts: Vec<String> = done
            .iter()
            .filter(|(n, noun)| *n > 0 && !(has_calls && *noun == "tool"))
            .map(|(n, noun)| counted(*n, noun))
            .collect();
        if self.running > 0 {
            if let Some(last) = parts.last_mut() {
                last.push_str(" done");
            }
            parts.push(crate::track::going_text(
                self.running as usize,
                self.asking as usize,
            ));
        } else if self.turns > 0 {
            parts.push(counted(self.turns, "turn"));
        }
        if waiting > 0 {
            parts.push(format!("{waiting} waiting"));
        }
        let unpriced = crate::format::format_unpriced_share(self.unpriced_share());
        parts.extend(unpriced.filter(|_| self.cost_usd.is_some()));
        parts.join(" · ")
    }
}

/// A lane of a phase, or a step.
#[derive(Debug, Clone, PartialEq)]
pub struct LedgerRow {
    pub path: String,
    pub name: String,
    pub status: StatusKind,
    pub spend: Spend,
    /// `3 of 10`: a running loop's finished passes and its length.
    pub passes: Option<(u64, u64)>,
    pub waiting: u64,
    /// Its path, when a single call is all it ran.
    pub only_call: Option<String>,
    pub children: Vec<LedgerRow>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PhaseState {
    Waiting,
    /// The run went past it without running it.
    Passed,
    Running,
    Ended,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LedgerPhase {
    pub state: PhaseState,
    /// Its wall time in seconds from the run's start, up to now while
    /// it runs.
    pub span_s: Option<(f64, f64)>,
    pub usual: Option<PhaseUsual>,
    pub row: LedgerRow,
    /// What its only call is doing, while that runs, or the question that is open in it.
    pub doing: Option<OpenRow>,
}

impl LedgerPhase {
    pub fn usual_tokens(&self) -> u64 {
        self.usual
            .as_ref()
            .and_then(|u| u.usual_tokens)
            .unwrap_or(0)
    }

    fn usual_cost(&self) -> f64 {
        self.usual
            .as_ref()
            .and_then(|u| u.usual_cost_usd)
            .unwrap_or(0.0)
    }

    /// Where its bar ends, in tokens: used, and then the usual still to
    /// come.
    pub fn bar_tokens(&self) -> u64 {
        let usual = match (&self.usual, self.state) {
            (_, PhaseState::Running) => self.usual_tokens(),
            (Some(usual), PhaseState::Waiting) if usual.usually_works() => self.usual_tokens(),
            _ => 0,
        };
        self.row.spend.tokens.max(usual)
    }
}

/// What is usually left of the run.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Ahead {
    pub tokens: u64,
    pub cost_usd: f64,
    /// The waiting phases that seldom do any work, in plan order: name,
    /// tokens and cost.
    pub rarer: Vec<(String, u64, f64)>,
}

/// The Signal's figures as of what osi last saw of the run.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Spending {
    /// In the run's own time, as everything here: it stands while the
    /// run only waits for a person.
    pub length_s: f64,
    pub waits: Vec<Wait>,
    pub ended: bool,
    pub spans: Vec<InputSpan>,
    /// The running prompts: their input isn't known before the reply.
    pub undrawn_prompts: u64,
    pub phases: Vec<LedgerPhase>,
    pub agents: Spend,
    /// The prompts, and the decisions a model made.
    pub prompts: Spend,
    /// `None` once the run has ended, and without enough history.
    pub ahead: Option<Ahead>,
    /// The largest first.
    pub calls: Vec<BiggestCall>,
}

impl Spending {
    /// Puts the target of each running agent's open tool after the
    /// tool's name, as [`crate::track::add_transcripts`] does.
    pub fn add_open_targets(
        &mut self,
        view_of: &mut dyn FnMut(&StepTranscript) -> Option<Rc<TranscriptView>>,
    ) {
        for row in self.phases.iter_mut().filter_map(|p| p.doing.as_mut()) {
            crate::track::add_open_targets(row, view_of);
        }
    }

    pub fn columns(&self, window: &Window) -> Columns {
        let (column_s, width) = (window.column_s, window.width);
        let mut columns = Columns {
            start_s: window.start_s(),
            column_s,
            new: vec![0.0; width],
            cached: vec![0.0; width],
        };
        if column_s <= 0.0 || width == 0 {
            return columns;
        }
        let last = width - 1;
        for span in &self.spans {
            let end_s = span.end_s.min(self.length_s);
            // One at the very end still has a moment in the last column.
            let start_s = span.start_s.max(0.0).min(self.length_s - 1e-6);
            let whole_s = (end_s - start_s).max(1e-6);
            if start_s + whole_s <= window.start_s() || start_s >= window.end_s() {
                continue;
            }
            let first = (window.x(start_s).max(0.0) as usize).min(last);
            for column in first..=(window.x(end_s).max(0.0) as usize).clamp(first, last) {
                let column_start = (window.first + column) as f64 * column_s;
                let from = start_s.max(column_start);
                let to = (start_s + whole_s).min((window.first + column + 1) as f64 * column_s);
                let part = (to - from).max(0.0) / whole_s * 60.0 / column_s;
                columns.new[column] += span.new * part;
                columns.cached[column] += span.cached * part;
            }
        }
        columns
    }

    /// Input per minute over the last `seconds` of the run, or over all
    /// of it when it is shorter.
    pub fn rate_over(&self, seconds: f64) -> f64 {
        let over_s = seconds.min(self.length_s).max(1e-6);
        let from_s = self.length_s - over_s;
        let used = |span: &InputSpan| {
            let whole_s = (span.end_s - span.start_s).max(1e-6);
            let inside = span.start_s + whole_s - span.start_s.max(from_s);
            (span.new + span.cached) * (inside / whole_s).clamp(0.0, 1.0)
        };
        self.spans.iter().map(used).sum::<f64>() / over_s * 60.0
    }

    pub fn tokens(&self) -> u64 {
        self.agents.tokens + self.prompts.tokens
    }

    /// The length of a full bar.
    pub fn largest_bar(&self) -> u64 {
        self.phases
            .iter()
            .map(LedgerPhase::bar_tokens)
            .max()
            .unwrap_or(0)
    }
}

/// A pass of a loop in the path of calls that are summed.
pub(crate) const ANY_PASS: &str = "iter_*";

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum CallKind {
    Prompt,
    Agent,
    /// An `if` a model decided.
    Decision,
    Tool,
}

/// One prompt, agent, model decision or tool, running or finished, or
/// several past the model's log ([`RunModel::overflowed_passes`]).
pub(crate) struct Call {
    pub(crate) path: String,
    /// How many it stands for, when it is a sum.
    pub(crate) summed: Option<u64>,
    pub(crate) kind: CallKind,
    pub(crate) running: bool,
    /// It waits for a person.
    pub(crate) asks: bool,
    /// How many passes had started at its path when it did.
    pub(crate) nth: u64,
    pub(crate) start_s: f64,
    pub(crate) end_s: f64,
    pub(crate) sent: u64,
    pub(crate) received: u64,
    pub(crate) cached: Option<u64>,
    pub(crate) cost_usd: Option<f64>,
    pub(crate) turns: u64,
    pub(crate) turn_lists: TurnLists,
    /// Its model, as its node names it.
    pub(crate) model: Option<String>,
}

/// `turn_tokens` and the two lists beside it, entry for entry. A list
/// the engine didn't write is empty.
#[derive(Default)]
pub(crate) struct TurnLists {
    pub(crate) sent: Vec<u64>,
    started_s: Vec<f64>,
    cached: Vec<u64>,
}

impl TurnLists {
    fn read(summary: &Value, run_start_ts: &str) -> Self {
        let list = |key: &str| summary.get(key).and_then(Value::as_array);
        let counts = |key: &str| -> Vec<u64> {
            let list = list(key).into_iter().flatten();
            list.filter_map(Value::as_u64).collect()
        };
        let started = list("turn_started_at").into_iter().flatten();
        let mut lists = TurnLists {
            sent: counts("turn_tokens"),
            started_s: started
                .filter_map(|ts| duration_seconds(run_start_ts, ts.as_str()?))
                .collect(),
            cached: counts("turn_cached_tokens"),
        };
        if lists.started_s.len() != lists.sent.len() {
            lists.started_s.clear();
        }
        if lists.cached.len() != lists.sent.len() {
            lists.cached.clear();
        }
        lists
    }
}

impl Call {
    /// The number of calls it stands for.
    pub(crate) fn count(&self) -> u64 {
        self.summed.unwrap_or(1)
    }

    pub(crate) fn tokens(&self) -> u64 {
        self.sent + self.received
    }

    /// Its input over its time: turn by turn when the engine wrote when
    /// each turn started, else evenly.
    fn input_spans(&self) -> Vec<InputSpan> {
        let span = |start_s: f64, end_s: f64, sent: u64, cached: f64| InputSpan {
            start_s,
            end_s: end_s.max(start_s),
            new: (sent as f64 - cached).max(0.0),
            cached: cached.min(sent as f64),
        };
        let cached = self.cached.unwrap_or(0);
        let share = cached as f64 / self.sent.max(1) as f64;
        let turns = &self.turn_lists;
        let Some(&first_s) = turns.started_s.first() else {
            return vec![span(self.start_s, self.end_s, self.sent, cached as f64)];
        };
        let mut spans = Vec::new();
        // The turns the lists no longer hold.
        let earlier = self.sent.saturating_sub(turns.sent.iter().sum());
        if earlier > 0 {
            let known: u64 = turns.cached.iter().sum();
            let earlier_cached = if turns.cached.is_empty() {
                earlier as f64 * share
            } else {
                cached.saturating_sub(known) as f64
            };
            spans.push(span(self.start_s, first_s, earlier, earlier_cached));
        }
        for (turn, &sent) in turns.sent.iter().enumerate() {
            let end_s = turns.started_s.get(turn + 1).copied().unwrap_or(self.end_s);
            let cached = turns
                .cached
                .get(turn)
                .map_or(sent as f64 * share, |&c| c as f64);
            spans.push(span(turns.started_s[turn], end_s, sent, cached));
        }
        spans
    }
}

/// The input of the calls that have reported some.
fn drawn_input(calls: &[Call]) -> Vec<InputSpan> {
    let drawn = |call: &&Call| call.sent > 0 && (!call.running || call.kind == CallKind::Agent);
    let calls = calls.iter().filter(drawn);
    calls.flat_map(Call::input_spans).collect()
}

fn model_of(node: &NodeMeta<'_>) -> Option<String> {
    let of_agent = ["/raw/model", "/live/model"].iter();
    let model = of_agent.chain(["/model"].iter());
    let mut found = model.filter_map(|at| node.meta.pointer(at)?.as_str());
    found.find(|name| !name.is_empty()).map(str::to_string)
}

fn kind_of(path: &str, sent: u64, agent: bool, kind: RowKind) -> Option<CallKind> {
    match kind {
        _ if agent => Some(CallKind::Agent),
        RowKind::Prompt | RowKind::Reflector => Some(CallKind::Prompt),
        RowKind::If if sent > 0 => Some(CallKind::Decision),
        RowKind::Tool => Some(CallKind::Tool),
        RowKind::Unknown if sent > 0 && !path.is_empty() => Some(CallKind::Prompt),
        _ => None,
    }
}

type LocalTime = chrono::DateTime<chrono::FixedOffset>;

/// A node with its start and end in the run.
struct EndedNode<'a> {
    node: &'a NodeMeta<'a>,
    start_s: f64,
    end_s: f64,
}

/// Everything the figures are made from, the same as the Flow's.
pub struct SpendingSource<'a> {
    pub rows: &'a [Row],
    pub flat: &'a BTreeMap<String, NodeMeta<'a>>,
    pub plan: &'a PlanTree,
    pub header: &'a Header,
    pub state: Option<&'a Value>,
    pub model: &'a RunModel,
    pub now: &'a str,
}

impl SpendingSource<'_> {
    /// The node at `path`, when it has ended and has tokens.
    fn ended_node(&self, path: &str, run_start: LocalTime) -> Option<EndedNode<'_>> {
        let node = self.flat.get(path)?;
        crate::model::node_tokens_if_reported(node.meta).0?;
        let since_start_s = |ts: &str| {
            let since_start = parse_instant(ts)? - run_start;
            Some(since_start.num_microseconds()? as f64 / 1e6)
        };
        Some(EndedNode {
            node,
            start_s: since_start_s(node.created_at.as_deref()?)?,
            end_s: since_start_s(node.completed_at.as_deref()?)?,
        })
    }

    /// Whether `node` is of the pass at `at` in
    /// [`RunModel::step_intervals`], whose starts and ends are `times`.
    /// The state keeps one node per path, however often its step ran.
    /// An event's `ts` is written just after the node's, so of the
    /// passes within a second it is of the closest one.
    fn is_of_pass(&self, node: &EndedNode<'_>, at: usize, times: &[(f64, f64)]) -> bool {
        let places = self.model.places_at_path();
        let apart_s = |at: usize| {
            let (start_s, end_s) = times[at];
            let apart_s = (start_s - node.start_s).abs();
            apart_s.max((end_s - node.end_s).abs())
        };
        let own_s = apart_s(at);
        // Passes are logged as they end: one whose end is further away
        // than that, and those beyond it, can't be closer.
        let is_near = |at: &usize| (times[*at].1 - node.end_s).abs() <= own_s;
        let mut before =
            std::iter::successors(places[at].before, |&at| places[at].before).take_while(is_near);
        let mut after =
            std::iter::successors(places[at].after, |&at| places[at].after).take_while(is_near);
        own_s <= 1.0
            && !after.any(|at| apart_s(at) <= own_s)
            && !before.any(|at| apart_s(at) < own_s)
    }

    /// `times` are the pass's start and end in the run, and `node` is
    /// the one at its path when that is this pass's.
    fn finished_call(
        &self,
        run_start_ts: &str,
        interval: &StepInterval,
        times: (f64, f64),
        nth: u64,
        node: Option<&EndedNode<'_>>,
    ) -> Option<Call> {
        if times.0.is_nan() || times.1.is_nan() {
            return None;
        }
        let sent = interval.tokens_sent.unwrap_or(0);
        // The node's times are finer than an event's.
        let (start_s, end_s) = node.map_or(times, |node| (node.start_s, node.end_s));
        let node = node.map(|node| node.node);
        let raw = node.and_then(|node| node.meta.get("raw"));
        let turns = raw.and_then(|raw| raw.get("turns")).and_then(Value::as_u64);
        let row_kind = row_kind_for(&interval.path, self.plan, self.flat);
        let is_agent = turns.is_some() || (row_kind == RowKind::Tool && sent > 0);
        Some(Call {
            kind: kind_of(&interval.path, sent, is_agent, row_kind)?,
            path: interval.path.clone(),
            summed: None,
            running: false,
            asks: false,
            nth,
            start_s,
            end_s,
            sent,
            received: interval.tokens_received.unwrap_or(0),
            cached: interval.tokens_cached_in,
            cost_usd: interval.cost_usd,
            turns: turns.unwrap_or(0),
            model: node.and_then(model_of),
            turn_lists: raw
                .map(|raw| TurnLists::read(raw, run_start_ts))
                .unwrap_or_default(),
        })
    }

    /// `node` is the one at its path when that is this pass's.
    fn running_call(
        &self,
        run_start_ts: &str,
        row: &Row,
        node: Option<&NodeMeta<'_>>,
    ) -> Option<Call> {
        let live = node.and_then(|node| node.live.as_ref());
        let figures = crate::model::step_tokens_so_far(node, &row.path, self.model, self.now);
        let start_ts = node
            .and_then(|node| node.created_at.as_deref())
            .or_else(|| self.model.event_started_at(&row.path))?;
        let start_s = duration_seconds(run_start_ts, start_ts)?;
        let sent = figures.tokens_sent.unwrap_or(0);
        // The last turn's input was used by the time it called a tool.
        let used_by = live.and_then(|live| {
            let tool = live.current_tool.as_ref().map(|tool| &tool.started_at);
            tool.or(live.updated_at.as_ref())
        });
        let end_ts = used_by.map_or(self.now, String::as_str);
        Some(Call {
            kind: kind_of(&row.path, sent, live.is_some(), row.kind)?,
            path: row.path.clone(),
            summed: None,
            running: true,
            asks: row.status.kind == StatusKind::Asks,
            // The passes of an unnamed loop that run at once are one row.
            // It stands for the first of them, whichever others start or
            // finish.
            nth: self.model.passes_ahead_of_running(&row.path),
            start_s,
            end_s: duration_seconds(run_start_ts, end_ts)?,
            sent,
            received: figures.tokens_received.unwrap_or(0),
            cached: figures.tokens_cached_in,
            cost_usd: live.and_then(|live| live.cost_usd),
            turns: live.and_then(|live| live.turns).unwrap_or(0),
            model: node.and_then(model_of),
            turn_lists: node
                .and_then(|node| node.meta.get("live"))
                .map(|live| TurnLists::read(live, run_start_ts))
                .unwrap_or_default(),
        })
    }

    fn run_start_ts(&self) -> Option<&str> {
        let of_header = self.header.run_start_ts.as_deref();
        of_header.or(self.model.run_start_ts())
    }

    fn calls(&self, run_start_ts: &str) -> Vec<Call> {
        let Some(run_start) = parse_instant(run_start_ts) else {
            return Vec::new();
        };
        let passes = self.model.step_intervals();
        let places = self.model.places_at_path();
        let times = self.model.step_interval_offsets(run_start_ts);
        let logged = passes.iter().zip(times.iter()).enumerate();
        let is_of_run = |start_s: f64| !crate::history::is_ahead_of_run(start_s);
        let mut calls: Vec<Call> = logged
            .filter(|(_, (_, (start_s, _)))| is_of_run(*start_s))
            .filter_map(|(at, (pass, &own))| {
                let node = self.ended_node(&pass.path, run_start);
                let node = node.filter(|node| self.is_of_pass(node, at, &times));
                self.finished_call(run_start_ts, pass, own, places[at].nth, node.as_ref())
            })
            .collect();
        calls.extend(self.model.overflowed_passes().filter_map(|sum| {
            let pass = &sum.interval;
            let start_s = duration_seconds(run_start_ts, &pass.start_ts)?;
            let end_s = duration_seconds(run_start_ts, &pass.end_ts)?;
            let times = is_of_run(start_s).then_some((start_s, end_s))?;
            let call = self.finished_call(run_start_ts, pass, times, 0, None)?;
            Some(Call {
                path: sum.step.clone(),
                summed: Some(sum.passes),
                model: self.flat.get(&pass.path).and_then(model_of),
                ..call
            })
        }));
        // A pass can have started that the state doesn't have yet. The
        // node at its path is of an ended one when it ended no later than
        // the last of those did.
        let is_of_an_ended_one = |path: &str| {
            let node = self.ended_node(path, run_start);
            let last_end_ts = self.model.last_end_ts(path);
            let last_end_s = last_end_ts.and_then(|ts| duration_seconds(run_start_ts, ts));
            let times = node.zip(last_end_s);
            times.is_some_and(|(node, last_s)| node.end_s < last_s + EVENT_TS_PRECISION_S)
        };
        let running = self.rows.iter().filter(|row| is_live(row.status.kind));
        calls.extend(running.filter_map(|row| {
            let node = self.flat.get(&row.path);
            let node = node.filter(|_| !is_of_an_ended_one(&row.path));
            self.running_call(run_start_ts, row, node)
        }));
        calls
    }

    pub(crate) fn status_of(
        &self,
        path: &str,
        statuses: &HashMap<&str, StatusKind>,
        spend: &Spend,
    ) -> StatusKind {
        statuses.get(path).copied().unwrap_or(if spend.running > 0 {
            StatusKind::Running
        } else {
            StatusKind::Done
        })
    }

    /// The rows under an opened phase: its lanes with their steps, or
    /// its own steps. None when it is one call.
    fn rows_under(
        &self,
        container: &str,
        calls: &[&Call],
        inside_a_lane: bool,
        statuses: &HashMap<&str, StatusKind>,
    ) -> Vec<LedgerRow> {
        let mut at = container.to_string();
        loop {
            // The calls by the step they are under, in the order those
            // started.
            let mut steps: Vec<(&str, Vec<&Call>)> = Vec::new();
            let mut index_of: HashMap<&str, usize> = HashMap::new();
            for &call in calls {
                let Some(under) = call
                    .path
                    .strip_prefix(&at)
                    .and_then(|p| p.strip_prefix('.'))
                else {
                    continue;
                };
                let step = under.split('.').next().unwrap_or(under);
                // Of the passes past the log only their sum is known: they
                // have no rows, and count in the rows over them.
                if step == ANY_PASS {
                    continue;
                }
                let index = *index_of.entry(step).or_insert_with(|| {
                    steps.push((step, Vec::new()));
                    steps.len() - 1
                });
                steps[index].1.push(call);
            }
            let is_pass = |step: &str| step.starts_with("iter_");
            let passes = steps.iter().any(|(step, _)| is_pass(step));
            // A step that used no tokens has no row beside those that did.
            let uses_tokens = |of_step: &[&Call]| of_step.iter().any(|c| c.kind != CallKind::Tool);
            if !passes && steps.iter().any(|(_, of_step)| uses_tokens(of_step)) {
                steps.retain(|(_, of_step)| uses_tokens(of_step));
            }
            if let ([(step, _)], false) = (steps.as_slice(), passes || inside_a_lane) {
                at = format!("{at}.{step}");
                continue;
            }
            // A lane with one step is that step. A loop inside a lane is
            // one row, and so is one whose passes are one call each.
            if steps.is_empty()
                || (inside_a_lane && (passes || steps.len() == 1))
                || (passes && self.passes_are_single_calls(&at))
            {
                return Vec::new();
            }
            if passes {
                steps.sort_by_key(|(step, _)| pass_index(step));
            } else {
                steps.sort_by_key(|(step, _)| {
                    let path = crate::plan::normalize_pass_segments(&format!("{at}.{step}"));
                    self.plan.position(&path).unwrap_or(usize::MAX)
                });
            }
            return steps
                .into_iter()
                .map(|(step, of_step)| {
                    let path = format!("{at}.{step}");
                    let name = match pass_index(step) {
                        Some(index) => self.pass_name(&at, index),
                        None => step.to_string(),
                    };
                    let spend = Spend::of(of_step.iter().copied());
                    let status = self.status_of(&path, statuses, &spend);
                    let children = if passes {
                        self.rows_under(&path, &of_step, true, statuses)
                    } else {
                        Vec::new()
                    };
                    let (passes, waiting) = self.passes_of(&path, status, &spend);
                    LedgerRow {
                        path,
                        name,
                        status,
                        spend,
                        passes,
                        waiting,
                        only_call: only_call(&of_step),
                        children,
                    }
                })
                .collect();
        }
    }

    /// Whether every pass of the loop at `path` is one prompt, agent or
    /// model decision, beside any tools, or a single tool. The plan says
    /// so, because a pass that has just started has one call either way.
    pub(crate) fn passes_are_single_calls(&self, path: &str) -> bool {
        let body = format!("{}.iter_*", crate::plan::normalize_pass_segments(path));
        let is_in = |path: &str, container: &str| {
            let rest = path.strip_prefix(container);
            rest.is_some_and(|rest| rest.starts_with('.'))
        };
        let asks_model = |condition: &Option<ConditionInfo>| {
            condition
                .as_ref()
                .is_some_and(|c| matches!(c.mode, ConditionMode::Model | ConditionMode::Decision))
        };
        let decisions = self.plan.unnamed_if_decisions().iter();
        let mut calls = decisions
            .filter(|d| d.host_path == body || is_in(&d.host_path, &body))
            .filter(|d| asks_model(&d.condition))
            .count();
        let mut tools = 0;
        let paths = self.plan.all_paths();
        for (at, path) in paths.iter().enumerate() {
            // Both branches of an `if` can have a step at the same path.
            if !is_in(path, &body) || self.plan.position(path) != Some(at) {
                continue;
            }
            let entries = self.plan.match_path(&path.replace("iter_*", "iter_0"));
            let entries = entries.map_or(&[][..], |m| m.entries);
            let mut is_call = false;
            let mut is_tool = false;
            for entry in entries {
                match &entry.kind {
                    PlanEntryKind::Loop { .. } | PlanEntryKind::Dynamic { .. } => return false,
                    // The plan doesn't have what this child runs.
                    PlanEntryKind::Leaf(LeafEffectKind::Use)
                        if !paths.iter().any(|other| is_in(other, path)) =>
                    {
                        return false;
                    }
                    PlanEntryKind::Leaf(LeafEffectKind::Prompt | LeafEffectKind::Reflector) => {
                        is_call = true;
                    }
                    PlanEntryKind::Leaf(LeafEffectKind::Tool) => {
                        let provider = entry.provider.as_deref().unwrap_or_default();
                        let is_agent = provider.trim().eq_ignore_ascii_case("agent");
                        is_call |= is_agent;
                        is_tool |= !is_agent;
                    }
                    PlanEntryKind::If {
                        named: true,
                        condition,
                        ..
                    } => is_call |= asks_model(condition),
                    _ => {}
                }
            }
            if (is_call || is_tool) && self.plan.is_unnamed_loop_body_path(path) {
                return false;
            }
            calls += usize::from(is_call);
            tools += usize::from(is_tool);
        }
        calls == 1 || (calls == 0 && tools == 1)
    }

    pub(crate) fn pass_name(&self, loop_path: &str, index: u64) -> String {
        crate::rail::pass_display_name(loop_path, index, &self.rail_ctx())
    }

    fn rail_ctx(&self) -> crate::rail::Ctx<'_> {
        crate::rail::Ctx {
            flat: self.flat,
            plan: self.plan,
            unfolded_rows: self.rows,
            header: self.header,
            state: self.state,
            model: self.model,
            now: self.now,
        }
    }

    /// A running loop's `3 of 10` and its passes still waiting, when
    /// each pass is one call.
    fn passes_of(
        &self,
        path: &str,
        status: StatusKind,
        spend: &Spend,
    ) -> (Option<(u64, u64)>, u64) {
        let node = self.flat.get(path);
        let total = node.and_then(|node| node.progress_total);
        let (Some(total), true) = (total, is_live(status)) else {
            return (None, 0);
        };
        let calls = spend.prompts + spend.agents;
        let done = node.and_then(|node| node.progress_done).unwrap_or(0);
        if calls != done + spend.running {
            return (Some((done, total)), 0);
        }
        (Some((done, total)), total.saturating_sub(calls))
    }

    /// The run's input alone.
    pub fn input(&self) -> Vec<InputSpan> {
        let run_start_ts = self.header.run_start_ts.as_deref();
        let run_start_ts = run_start_ts.or(self.model.run_start_ts());
        run_start_ts.map_or_else(Vec::new, |ts| drawn_input(&self.calls(ts)))
    }

    pub fn build(&self) -> Spending {
        let header = self.header;
        let ended = header.run_end_ts.is_some();
        let Some(run_start_ts) = self.run_start_ts() else {
            return Spending::default();
        };
        // The state file's own time is finer than the event's.
        let completed_at = || {
            let run = self.state?.pointer("/runtime/last_run")?;
            run.get("completed_at")?.as_str()
        };
        let until = match header.run_end_ts.as_deref() {
            Some(end_ts) => completed_at().unwrap_or(end_ts),
            None => self.now,
        };
        let clock_length_s = duration_seconds(run_start_ts, until)
            .unwrap_or(0.0)
            .max(0.0);
        let own = OwnTime::new(&self.model.asked_and_worked().paused(), run_start_ts);
        let calls = self.calls(run_start_ts);
        let is_undrawn =
            |c: &&Call| c.running && matches!(c.kind, CallKind::Prompt | CallKind::Decision);

        let statuses: HashMap<&str, StatusKind> = self
            .rows
            .iter()
            .map(|row| (row.path.as_str(), row.status.kind))
            .collect();
        let names = if self.plan.has_plan() {
            planned_phases(self.plan)
        } else {
            let own_level = self.rows.iter().filter(|row| row.depth == 1);
            own_level
                .filter_map(|row| Some(row.path.strip_prefix("prime.")?.to_string()))
                .collect()
        };
        let owners = phase_owners(self.plan);
        let mut by_phase: HashMap<&str, Vec<&Call>> = HashMap::new();
        for call in &calls {
            let Some(under) = call.path.strip_prefix("prime.") else {
                continue;
            };
            let step = under.split('.').next().unwrap_or(under);
            let owner = owners.get(step).map_or(step, String::as_str);
            by_phase.entry(owner).or_default().push(call);
        }
        let name_refs: Vec<&str> = names.iter().map(String::as_str).collect();
        let phases: Vec<LedgerPhase> = name_refs
            .iter()
            .zip(phase_stages(&name_refs, self.model, self.plan))
            .map(|(name, stage)| {
                let path = format!("prime.{name}");
                let under = by_phase.get(name).map_or(&[][..], Vec::as_slice);
                let spend = Spend::of(under.iter().copied());
                let state = match stage {
                    PhaseStage::Waiting if ended => PhaseState::Passed,
                    PhaseStage::Waiting => PhaseState::Waiting,
                    PhaseStage::Passed => PhaseState::Passed,
                    PhaseStage::Running(_) if ended => PhaseState::Ended,
                    PhaseStage::Running(_) => PhaseState::Running,
                    PhaseStage::Ended => PhaseState::Ended,
                };
                let children = self.rows_under(&path, under, false, &statuses);
                let asks = header.waits.oldest();
                let asks = asks.filter(|asks| is_in(asks, &path));
                let doing = only_call(under)
                    .or(asks.map(str::to_string))
                    .filter(|_| state == PhaseState::Running)
                    .and_then(|call| crate::track::running_call_row(&call, self.rail_ctx()));
                LedgerPhase {
                    doing,
                    state,
                    span_s: self
                        .phase_span(&path, state, run_start_ts, clock_length_s)
                        .map(|(from, to)| (own.at(from), own.at(to))),
                    usual: header
                        .history_phases
                        .iter()
                        .find(|u| u.name == *name)
                        .cloned(),
                    row: LedgerRow {
                        name: name.to_string(),
                        status: self.status_of(&path, &statuses, &spend),
                        path,
                        spend,
                        passes: None,
                        waiting: 0,
                        only_call: only_call(under),
                        children,
                    },
                }
            })
            .collect();
        let is = |agent: bool| {
            calls
                .iter()
                .filter(move |c| c.kind != CallKind::Tool && (c.kind == CallKind::Agent) == agent)
        };
        let own_span = |span: InputSpan| InputSpan {
            start_s: own.at(span.start_s),
            end_s: own.at(span.end_s),
            ..span
        };
        Spending {
            length_s: own.at(clock_length_s),
            waits: own.waits(clock_length_s),
            ended,
            spans: drawn_input(&calls).into_iter().map(own_span).collect(),
            undrawn_prompts: calls.iter().filter(is_undrawn).count() as u64,
            agents: Spend::of(is(true)),
            prompts: Spend::of(is(false)),
            ahead: ahead_of(&phases).filter(|_| !ended),
            phases,
            calls: biggest_calls(self, &calls, &owners, &statuses),
        }
    }

    fn phase_span(
        &self,
        path: &str,
        state: PhaseState,
        run_start_ts: &str,
        length_s: f64,
    ) -> Option<(f64, f64)> {
        if matches!(state, PhaseState::Waiting | PhaseState::Passed) {
            return None;
        }
        let name = path.strip_prefix("prime.")?;
        let start_s = duration_seconds(run_start_ts, self.model.phase_started_at(name)?)?;
        let node_end = self
            .flat
            .get(path)
            .and_then(|node| node.completed_at.as_deref());
        let end_s = node_end
            .or_else(|| {
                self.model
                    .last_step_interval(path)
                    .map(|i| i.end_ts.as_str())
            })
            .and_then(|ts| duration_seconds(run_start_ts, ts));
        Some((start_s, end_s.unwrap_or(length_s)))
    }
}

fn only_call(calls: &[&Call]) -> Option<String> {
    match calls {
        [call] if call.summed.is_none() => Some(call.path.clone()),
        _ => None,
    }
}

pub(crate) fn pass_index(step: &str) -> Option<u64> {
    step.strip_prefix("iter_")?.parse().ok()
}

/// By the ETA's rule ([`crate::phase::run_eta`]): what is left of the
/// running phases' usual, and the usual of every waiting phase that did
/// work in at least half of the runs.
fn ahead_of(phases: &[LedgerPhase]) -> Option<Ahead> {
    phases.iter().find(|phase| phase.usual_tokens() > 0)?;
    let mut ahead = Ahead::default();
    for phase in phases {
        let (tokens, usd) = (phase.usual_tokens(), phase.usual_cost());
        match (phase.state, &phase.usual) {
            (PhaseState::Running, _) => {
                let spend = &phase.row.spend;
                ahead.tokens += tokens.saturating_sub(spend.tokens);
                ahead.cost_usd += (usd - spend.cost_usd.unwrap_or(0.0)).max(0.0);
            }
            (PhaseState::Waiting, Some(usual)) if usual.usually_works() => {
                ahead.tokens += tokens;
                ahead.cost_usd += usd;
            }
            (PhaseState::Waiting, _) if tokens > 0 => {
                ahead.rarer.push((phase.row.name.clone(), tokens, usd));
            }
            _ => {}
        }
    }
    Some(ahead)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::ProcessState;
    use electricity_platform::test_support::{assert_takes_at_most, computing_time};
    use serde_json::json;

    fn span(start_s: f64, end_s: f64, new: f64, cached: f64) -> InputSpan {
        InputSpan {
            start_s,
            end_s,
            new,
            cached,
        }
    }

    fn call(kind: CallKind, running: bool, sent: u64, cost_usd: Option<f64>) -> Call {
        Call {
            path: "prime.a".to_string(),
            summed: None,
            kind,
            running,
            asks: false,
            nth: 0,
            start_s: 0.0,
            end_s: 10.0,
            sent,
            received: 0,
            cached: None,
            cost_usd,
            turns: 0,
            model: None,
            turn_lists: TurnLists::default(),
        }
    }

    #[test]
    fn a_span_is_spread_over_the_columns_it_covers() {
        let spending = Spending {
            length_s: 40.0,
            spans: vec![span(5.0, 15.0, 100.0, 300.0)],
            ..Default::default()
        };
        let columns = spending.columns(&Window::whole(spending.length_s, 4));
        assert_eq!(columns.column_s, 10.0);
        // 50 tokens in ten seconds are 300 a minute.
        assert_eq!(columns.new, [300.0, 300.0, 0.0, 0.0]);
        assert_eq!(columns.cached, [900.0, 900.0, 0.0, 0.0]);
        assert_eq!(columns.peak(), Some((1200.0, 5.0)));
    }

    #[test]
    fn an_instant_span_keeps_its_tokens_even_at_the_runs_end() {
        let spending = Spending {
            length_s: 60.0,
            spans: vec![span(60.0, 60.0, 50.0, 0.0), span(30.0, 30.0, 20.0, 0.0)],
            ..Default::default()
        };
        let columns = spending.columns(&Window::whole(spending.length_s, 6));
        let total: f64 = columns.new.iter().sum::<f64>() * columns.column_s / 60.0;
        assert!((total - 70.0).abs() < 0.01, "{total}");
    }

    #[test]
    fn a_run_with_no_length_or_a_chart_with_no_width_has_no_peak() {
        assert_eq!(
            Spending::default().columns(&Window::whole(0.0, 5)).peak(),
            None
        );
        let spending = Spending {
            length_s: 10.0,
            spans: vec![span(0.0, 10.0, 5.0, 0.0)],
            ..Default::default()
        };
        assert_eq!(
            spending
                .columns(&Window::whole(spending.length_s, 0))
                .peak(),
            None
        );
    }

    #[test]
    fn the_scale_ends_on_a_round_number() {
        for (rate, top) in [
            (0.0, 1.0),
            (3.0, 4.0),
            (8.0, 8.0),
            (8.5, 10.0),
            (991e3, 1e6),
            (1.9e6, 2e6),
        ] {
            assert_eq!(round_top(rate), top, "{rate}");
        }
    }

    #[test]
    fn the_rate_is_over_the_last_seconds_or_the_whole_shorter_run() {
        let mut spending = Spending {
            length_s: 120.0,
            spans: vec![span(0.0, 60.0, 600.0, 0.0), span(90.0, 120.0, 60.0, 40.0)],
            ..Default::default()
        };
        assert!((spending.rate_over(60.0) - 100.0).abs() < 1e-6);
        spending.length_s = 30.0;
        spending.spans = vec![span(0.0, 30.0, 100.0, 0.0)];
        assert!((spending.rate_over(60.0) - 200.0).abs() < 1e-6);
    }

    #[test]
    fn an_agents_input_is_drawn_turn_by_turn() {
        let mut agent = call(CallKind::Agent, false, 1000, None);
        agent.cached = Some(600);
        let run_start = "2026-01-01T00:00:00Z";
        let turns = json!({
            "turn_tokens": [300, 500],
            "turn_started_at": ["2026-01-01T00:00:02Z", "2026-01-01T00:00:06Z"],
            "turn_cached_tokens": [100, 400],
        });
        agent.turn_lists = TurnLists::read(&turns, run_start);
        // 200 tokens are from turns the lists no longer hold.
        assert_eq!(
            agent.input_spans(),
            [
                span(0.0, 2.0, 100.0, 100.0),
                span(2.0, 6.0, 200.0, 100.0),
                span(6.0, 10.0, 100.0, 400.0),
            ]
        );
    }

    #[test]
    fn without_the_turns_starts_the_input_is_even_and_without_their_cache_it_is_shared() {
        let mut agent = call(CallKind::Agent, false, 800, None);
        agent.cached = Some(400);
        let run_start = "2026-01-01T00:00:00Z";
        agent.turn_lists = TurnLists::read(&json!({"turn_tokens": [300, 500]}), run_start);
        assert_eq!(agent.input_spans(), [span(0.0, 10.0, 400.0, 400.0)]);
        let turns = json!({
            "turn_tokens": [300, 500],
            "turn_started_at": ["2026-01-01T00:00:00Z", "2026-01-01T00:00:04Z"],
        });
        agent.turn_lists = TurnLists::read(&turns, run_start);
        assert_eq!(
            agent.input_spans(),
            [span(0.0, 4.0, 150.0, 150.0), span(4.0, 10.0, 250.0, 250.0)]
        );
    }

    #[test]
    fn calls_say_what_is_done_running_and_unpriced() {
        let text = |calls: &[Call], waiting| Spend::of(calls).calls_text(waiting);
        let prompt = |running, usd| call(CallKind::Prompt, running, 100, usd);
        assert_eq!(text(&[prompt(false, Some(0.1))], 0), "1 prompt");
        assert_eq!(
            text(&[prompt(false, Some(0.1)), prompt(true, None)], 3),
            "1 prompt done · 1 running · 3 waiting"
        );
        assert_eq!(
            text(&[prompt(false, Some(0.1)), prompt(false, None)], 0),
            "2 prompts · 50% unpriced"
        );
        // Never all of it, beside a cost.
        let unpriced = call(CallKind::Prompt, false, 1_000_000, None);
        assert_eq!(
            text(&[prompt(false, Some(0.1)), unpriced], 0),
            "2 prompts · 99% unpriced"
        );
        assert_eq!(
            text(&[call(CallKind::Agent, true, 9, None)], 0),
            "1 agent running"
        );
        let tool = || call(CallKind::Tool, false, 0, None);
        assert_eq!(text(&[tool(), tool()], 0), "2 tools");
        assert_eq!(text(&[tool(), prompt(false, None)], 0), "1 prompt");
        let running_tool = call(CallKind::Tool, true, 0, None);
        assert_eq!(
            text(&[prompt(false, None), prompt(false, None), running_tool], 0),
            "2 prompts done · 1 running"
        );
    }

    /// A tree loop as a run's only phase, `passes` of its passes
    /// running, each with the prompts in `running` so far.
    fn with_loop<T>(
        body: &str,
        passes: u64,
        running: &[&str],
        read: impl FnOnce(&SpendingSource) -> T,
    ) -> T {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("main.yml");
        let document = format!(
            "name: main\ninterface:\n  inputs:\n    files: {{type: array}}\neffects:\n  - type: loop\n    name: edit\n    flow: tree\n    each: {{in: input.files, as: file}}\n    body:\n{body}"
        );
        std::fs::write(&file, document).unwrap();
        let program = crate::plan::compile(&file, None, &indexmap::IndexMap::new()).unwrap();
        let plan = PlanTree::from_program(&program);
        let started = json!({"created_at": "2026-01-01T00:00:01Z", "adapter": "openai"});
        let mut edit = serde_json::Map::new();
        edit.insert("value".to_string(), Value::Null);
        edit.insert("meta".to_string(), started.clone());
        for index in 0..passes {
            let mut pass = serde_json::Map::new();
            pass.insert("value".to_string(), Value::Null);
            pass.insert("meta".to_string(), started.clone());
            for name in running {
                pass.insert(name.to_string(), json!({"value": null, "meta": started}));
            }
            edit.insert(format!("iter_{index}"), Value::Object(pass));
        }
        let state = json!({
            "input": {"files": (0..passes).collect::<Vec<_>>()},
            "prime": {"value": null, "meta": started, "edit": edit},
        });
        let now = "2026-01-01T00:00:09Z";
        let mut model = RunModel::new();
        let rendered = crate::render::build_folded(
            "main.yml",
            "watch",
            &plan,
            &mut model,
            Some(&state),
            ProcessState::Running,
            0.0,
            now,
            &[],
            true,
            &Default::default(),
        );
        read(&SpendingSource {
            rows: &rendered.unfolded_rows,
            flat: &crate::model::flatten_state(&state),
            plan: &plan,
            header: &rendered.header,
            state: Some(&state),
            model: &model,
            now,
        })
    }

    /// The ledger's rows below that phase.
    fn rows_of(source: &SpendingSource, passes: u64, running: &[&str]) -> Vec<LedgerRow> {
        let mut spending = source.build();
        assert_eq!(spending.phases.len(), 1);
        let phase = spending.phases.remove(0);
        assert_eq!(phase.row.spend.running, passes * running.len() as u64);
        phase.row.children
    }

    const ASK: &str = "      - {type: prompt, name: ask, template: hi}\n";
    const CHECK: &str = "      - {type: prompt, name: check, template: hi}\n";
    const WRITE: &str = "      - {type: tool, name: write, provider: shell, params: {command: \"true\", allowed_commands: [\"true\"]}}\n";

    #[test]
    fn a_phase_that_loops_over_single_calls_has_no_rows_below_it() {
        let rows = |body: &str| with_loop(body, 40, &["ask"], |s| rows_of(s, 40, &["ask"]).len());
        assert_eq!(rows(ASK), 0);
        // A tool has no row beside a call that used tokens.
        assert_eq!(rows(&format!("{ASK}{WRITE}")), 0);
        // A pass that is still at the first of its two prompts.
        assert_eq!(rows(&format!("{ASK}{CHECK}")), 40);
        let inner = "      - type: loop\n        name: again\n        each: {in: input.files, as: other}\n        body:\n          - {type: prompt, name: ask, template: hi}\n";
        assert_eq!(rows(&format!("{ASK}{inner}")), 40);
        for (named, condition, below) in [
            ("", "{mode: model, template: \"Is it done?\"}", 40),
            (
                "",
                "{mode: decision, model: m, question: \"Is it done?\", state: x}",
                40,
            ),
            (
                "        name: done\n",
                "{mode: decision, model: m, question: \"Is it done?\", state: x}",
                40,
            ),
            ("", "{mode: cel, expr: \"true\"}", 0),
        ] {
            let decision = format!(
                "      - type: if\n{named}        if: {condition}\n        then:\n          - {{type: tool, name: write, provider: shell, params: {{command: \"true\", allowed_commands: [\"true\"]}}}}\n"
            );
            assert_eq!(
                rows(&format!("{ASK}{decision}")),
                below,
                "{named}{condition}"
            );
        }
    }

    /// The slow way to group a loop's calls is to look each one's pass up
    /// among all the earlier ones. The whole ledger takes about half the
    /// time of that search alone, and half as long again with it. (More
    /// passes against fewer says less: the memory for ten times as many is
    /// slower to read, so the clock alone has said 9 to 30 times.)
    #[test]
    fn a_loop_of_10000_passes_is_grouped_without_a_search() {
        const PASSES: u64 = 10_000;
        const RUNNING: [&str; 2] = ["ask", "check"];
        let steps: Vec<String> = (0..PASSES * 2)
            .map(|call| format!("iter_{}", call / 2))
            .collect();
        let search = || {
            let mut passes: Vec<&String> = Vec::new();
            for step in &steps {
                if !passes.contains(&step) {
                    passes.push(step);
                }
            }
            assert_eq!(passes.len() as u64, PASSES);
        };
        with_loop(&format!("{ASK}{CHECK}"), PASSES, &RUNNING, |source| {
            let build = || assert_eq!(rows_of(source, PASSES, &RUNNING).len() as u64, PASSES);
            assert_takes_at_most(1.0, || computing_time(search).1, || computing_time(build).1);
        });
    }

    /// The figures of `design/fixtures/lanes` at the moment `which`,
    /// after the ten earlier runs in its history.
    /// The model keeps the times of so many passes, and past that sums.
    #[test]
    fn a_run_past_the_models_log_counts_all_its_calls() {
        const DOCUMENT: &str = "\
name: main
interface: {inputs: {files: {type: array}}}
effects:
  - type: loop
    name: edit
    each: {in: input.files, as: file}
    body:
      - {type: prompt, name: ask, template: hi}
      - {type: tool, name: walk, provider: agent, params: {prompt: hi}}
      - {type: tool, name: test, provider: shell, params: {command: ls}}
  - type: loop
    flow: tree
    each: {in: input.files, as: file}
    body: [{type: prompt, name: check, template: hi}]
";
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("main.yml");
        std::fs::write(&file, DOCUMENT).unwrap();
        let program = crate::plan::compile(&file, None, &indexmap::IndexMap::new()).unwrap();
        let plan = PlanTree::from_program(&program);
        let at = |second: u64| format!("2026-01-01T00:{:02}:{:02}Z", second / 60, second % 60);
        let mut model = RunModel::new();
        model.observe_event(&crate::observe::Event::RunStart {
            ts: at(0),
            run_id: "run-1".to_string(),
            pid: None,
            engine: None,
            config: None,
            label: None,
        });
        let start = |model: &mut RunModel, id: u64, path: &str, second: u64| {
            model.observe_event(&crate::observe::Event::Start {
                ts: at(second),
                id: Some(id as i64),
                path: path.to_string(),
                label: None,
            });
        };
        let end = |model: &mut RunModel, id: u64, path: &str, second: u64| {
            let is_tool = path.ends_with(".test");
            model.observe_event(&crate::observe::Event::End {
                ts: at(second),
                id: Some(id as i64),
                path: path.to_string(),
                ok: true,
                ms: None,
                error: None,
                tokens_sent: (!is_tool).then_some(10),
                tokens_received: (!is_tool).then_some(2),
                tokens_cached_in: None,
                tokens_cache_write: None,
                cost_usd: None,
            });
        };
        // 20 passes of the first loop and all of the second are past it.
        let passes = crate::model::MAX_STEP_INTERVALS as u64 / 3 + 20;
        let mut id = 0;
        for pass in 0..passes {
            let second = if pass < passes - 20 { 1 } else { 70 };
            for step in ["ask", "walk", "test"] {
                let path = format!("prime.edit.iter_{pass}.{step}");
                start(&mut model, id, &path, second);
                end(&mut model, id, &path, second + 1);
                id += 1;
            }
        }
        let logged = model.step_intervals().len() as u64;
        assert_eq!(logged, crate::model::MAX_STEP_INTERVALS as u64);
        for n in 0..5 {
            start(&mut model, id + n, "prime.check", 80 + 2 * n);
            end(&mut model, id + n, "prime.check", 81 + 2 * n);
        }
        // The node there is of the last pass, with its end or without.
        let spending = |model: &mut RunModel, check: Value| {
            let state = json!({"input": {"files": []}, "prime": {
                "value": null, "meta": {"created_at": at(0)},
                "check": {"value": null, "meta": check},
            }});
            let now = at(91);
            let screen = crate::render::build_folded(
                "main.yml",
                "watch",
                &plan,
                model,
                Some(&state),
                ProcessState::Running,
                0.0,
                &now,
                &[],
                true,
                &Default::default(),
            );
            let source = SpendingSource {
                rows: &screen.unfolded_rows,
                flat: &crate::model::flatten_state(&state),
                plan: &plan,
                header: &screen.header,
                state: Some(&state),
                model,
                now: &now,
            };
            source.build()
        };
        let ended = json!({
            "created_at": at(88), "completed_at": at(89), "tokens_sent": 10, "model": "m",
        });
        let checks = |spending: &Spending| {
            let row = spending
                .calls
                .iter()
                .find(|row| row.phase == "check")
                .unwrap();
            let single = row
                .calls
                .first()
                .map(|call| (call.id.clone(), call.passes.clone()));
            (row.name(), row.unlisted, row.model.clone(), single)
        };
        let named = |name: &str| name.to_string();
        let model_name = Some(named("m"));
        let after_five = spending(&mut model, ended.clone());
        let five = (named("check ×5"), 5, model_name.clone(), None);
        assert_eq!(checks(&after_five), five);
        // A sixth has started, which the state doesn't have yet.
        start(&mut model, id + 5, "prime.check", 90);
        let sixth = Some((named("prime.check#5"), named("pass 6")));
        let lagging = spending(&mut model, ended);
        let six = (named("check ×6"), 5, model_name, sixth.clone());
        assert_eq!(checks(&lagging), six);
        assert_eq!(lagging.tokens(), after_five.tokens());
        // A seventh that starts after it and ends first leaves its number.
        start(&mut model, id + 6, "prime.check", 91);
        end(&mut model, id + 6, "prime.check", 92);
        let running = json!({"created_at": at(90), "adapter": "openai"});
        let spending = spending(&mut model, running);
        assert_eq!(checks(&spending), (named("check ×7"), 6, None, sixth));

        let used = |phase: &LedgerPhase| {
            let spend = &phase.row.spend;
            let calls = (spend.prompts, spend.agents, spend.tools);
            (phase.row.name.clone(), calls, spend.tokens)
        };
        let phases: Vec<_> = spending.phases.iter().map(used).collect();
        let edit = (named("edit"), (passes, passes, passes), passes * 24);
        assert_eq!(phases, [edit, (named("check"), (7, 0, 0), 72)]);
        assert_eq!(spending.tokens(), passes * 24 + 72);
        // Each pass in the log has a row, and the sum has none.
        let rows = &spending.phases[0].row.children;
        assert_eq!(rows.len() as u64, passes - 19);
        assert!(
            rows.iter()
                .all(|pass| pass_index(&pass.path[11..]).is_some())
        );
        // The input past the log is in the minute it was used in.
        let drawn: f64 = spending.spans.iter().map(|span| span.new).sum();
        assert_eq!(drawn, (passes * 20 + 60) as f64);
        let late = spending.spans.iter().filter(|span| span.start_s >= 70.0);
        assert_eq!(late.map(|span| span.new).sum::<f64>(), 460.0);
        // Its agents share a row of their own, and its tools have none.
        let shared = |row: &&BiggestCall| row.phase == "edit" && row.is_shared();
        let shared = spending.calls.iter().filter(shared);
        let shared: Vec<_> = shared
            .map(|row| (row.kind_text(), row.count(), row.each))
            .collect();
        let prompts = (named("prompts"), passes, Some(12));
        assert_eq!(shared, [prompts, (named("agents"), 19, Some(12))]);
    }

    fn lanes_spending(which: &str) -> Spending {
        let dir =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../design/fixtures/lanes");
        let load = |path: std::path::PathBuf| -> Value {
            serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
        };
        let program = crate::plan::compile(
            &dir.join("change.yml"),
            Some(&dir.join("config.json")),
            &indexmap::IndexMap::new(),
        )
        .unwrap_or_else(|e| panic!("lanes/change.yml doesn't compile: {e}"));
        let plan = PlanTree::from_program(&program);
        let records: Vec<_> = (1..=10)
            .map(|n| {
                let state = load(dir.join(format!("hist/run-h{n}/state.live.json")));
                let mut model = RunModel::new();
                model.observe(&state, &plan, ProcessState::exited(false));
                let doc = "change.yml";
                crate::history::build_record(doc, None, None, Some("cof"), &state, &model, &plan)
                    .unwrap_or_else(|| panic!("run-h{n}: not a finished run"))
            })
            .collect();
        let moment = dir.join("cof").join(which);
        let state = load(moment.join(if which == "ended" {
            "state.json"
        } else {
            "state.live.json"
        }));
        let taken_at = std::fs::read_to_string(moment.join("taken-at")).unwrap();
        let taken_ms = (taken_at.trim().parse::<f64>().unwrap() * 1000.0).round() as i64;
        let now = chrono::DateTime::from_timestamp_millis(taken_ms)
            .unwrap()
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let mut model = RunModel::new();
        for line in std::fs::read_to_string(moment.join("events.jsonl"))
            .unwrap()
            .lines()
        {
            let raw = serde_json::from_str(line).unwrap();
            if let Some(event) = crate::observe::parse_event(&raw) {
                model.observe_event(&event);
            }
        }
        let mut rendered = crate::render::build_folded(
            "change.yml",
            "watch",
            &plan,
            &mut model,
            Some(&state),
            if which == "ended" {
                ProcessState::exited(false)
            } else {
                ProcessState::Running
            },
            0.0,
            &now,
            &[],
            true,
            &Default::default(),
        );
        rendered.header.history_phases = crate::phase::phase_usuals(&records, &plan).into();
        SpendingSource {
            rows: &rendered.unfolded_rows,
            flat: &crate::model::flatten_state(&state),
            plan: &plan,
            header: &rendered.header,
            state: Some(&state),
            model: &model,
            now: &now,
        }
        .build()
    }

    fn ledger_text(rows: &[LedgerRow], depth: usize, out: &mut Vec<String>) {
        for row in rows {
            let passes = row.passes.map(|(done, of)| format!(" {done} of {of}"));
            out.push(format!(
                "{}{}{} | {} | {}",
                "  ".repeat(depth),
                row.name,
                passes.unwrap_or_default(),
                row.spend.tokens / 1000,
                row.spend.calls_text(row.waiting),
            ));
            ledger_text(&row.children, depth + 1, out);
        }
    }

    /// The rows of `design/frames/signal--build--187x61.mock`.
    #[test]
    fn the_lanes_fixtures_build_has_the_frames_ledger() {
        let spending = lanes_spending("build");
        let phase = |name: &str| spending.phases.iter().find(|p| p.row.name == name).unwrap();
        let mut rows = Vec::new();
        for name in ["intake", "plan", "setup", "build"] {
            let row = &phase(name).row;
            let children = if name == "build" {
                row.children.clone()
            } else {
                Vec::new()
            };
            ledger_text(
                &[LedgerRow {
                    children,
                    ..row.clone()
                }],
                0,
                &mut rows,
            );
        }
        assert_eq!(
            rows,
            [
                "intake | 0 | 1 decision",
                "plan | 218 | 1 agent · 7 turns",
                "setup | 0 | 3 tools",
                "build | 193 | 7 prompts done · 8 running",
                "  repo-a | 103 | 4 prompts done · 4 running",
                "    plan_files | 30 | 1 prompt",
                "    edit_files 3 of 10 | 72 | 3 prompts done · 4 running · 3 waiting",
                "  repo-b | 90 | 3 prompts done · 4 running",
                "    plan_files | 32 | 1 prompt",
                "    edit_files 2 of 12 | 57 | 2 prompts done · 4 running · 6 waiting",
            ]
        );
        assert_eq!(phase("build").state, PhaseState::Running);
        assert_eq!(phase("check").state, PhaseState::Waiting);
        assert_eq!(spending.undrawn_prompts, 8);
        assert_eq!((spending.agents.agents, spending.prompts.prompts), (1, 15));
        assert_eq!(spending.prompts.decisions, 1);
    }

    /// The frame's `USUAL` and its usual costs, from the history's own
    /// runs.
    #[test]
    fn the_lanes_fixtures_history_gives_the_frames_usual_figures() {
        let spending = lanes_spending("build");
        let usual: Vec<_> = spending
            .phases
            .iter()
            .map(|phase| {
                let usual = phase.usual.as_ref().unwrap();
                let cost = usual.usual_cost_usd.map(|usd| format!("{usd:.2}"));
                (
                    phase.row.name.as_str(),
                    usual.usual_tokens.unwrap_or(0),
                    cost.unwrap_or_default(),
                )
            })
            .collect();
        let expected = [
            ("intake", 98, ""),
            ("plan", 223_996, "0.20"),
            ("setup", 0, ""),
            ("build", 658_069, "0.70"),
            ("check", 615_497, "0.62"),
            ("fix", 147_343, "0.16"),
            ("verify", 267_565, "0.23"),
            ("ship", 133, ""),
            ("release", 0, ""),
            ("report", 0, ""),
        ];
        assert_eq!(
            usual,
            expected.map(|(name, n, usd)| (name, n, usd.to_string()))
        );
    }

    /// `Ahead  ~1.3 Mt, ~$1.35 · +147 kt, +$0.16 if fix runs`.
    #[test]
    fn what_is_ahead_leaves_out_the_phase_that_seldom_runs() {
        let ahead = lanes_spending("build").ahead.unwrap();
        assert_eq!(ahead.tokens / 10_000, 134, "{ahead:?}");
        assert!((ahead.cost_usd - 1.35).abs() < 0.005, "{ahead:?}");
        let [(name, tokens, usd)] = ahead.rarer.as_slice() else {
            panic!("{ahead:?}");
        };
        assert_eq!((name.as_str(), *tokens), ("fix", 147_343));
        assert!((usd - 0.1609).abs() < 0.0005);
    }

    #[test]
    fn the_lanes_fixtures_calls_are_in_order_of_their_tokens() {
        let calls = lanes_spending("verify").calls;
        let names: Vec<String> = calls.iter().map(|call| call.name()).collect();
        assert_eq!(
            names,
            [
                "build › edit_files ×22",
                "check › files ×22",
                "plan › write_plan",
                "fix › fix_findings",
                "verify › walk_through",
                "build › plan_files ×2",
                "intake › needs_plan",
            ]
        );
        let tokens: Vec<u64> = calls.iter().map(|call| call.spend.tokens).collect();
        assert!(tokens.is_sorted_by(|a, b| a >= b), "{tokens:?}");
    }

    /// Its figures are those its `meta.live` has so far.
    #[test]
    fn a_running_agent_has_its_row_from_what_it_reports_so_far() {
        let calls = lanes_spending("verify").calls;
        let agent = calls.iter().find(|call| call.spend.running > 0).unwrap();
        assert_eq!(agent.name(), "verify › walk_through");
        assert_eq!(agent.kind_text(), "agent · running · staged/verifier");
        assert_eq!(agent.status, StatusKind::Running);
        assert_eq!(agent.spend.tokens, 101_392 + 470);
        assert_eq!(agent.spend.turns, 4);
        assert_eq!(agent.spend.cost_usd, Some(0.119375));
        assert_eq!(agent.context, Some((Some(18_400), 30_336)));
        assert_eq!(agent.cached, Some(71_056.0 / 101_392.0));
    }

    #[test]
    fn nothing_is_ahead_of_a_run_that_has_ended() {
        let spending = lanes_spending("ended");
        assert!(spending.ended);
        assert_eq!(spending.ahead, None);
        assert_eq!(spending.undrawn_prompts, 0);
    }
}
