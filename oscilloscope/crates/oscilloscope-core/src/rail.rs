//! The Flow screen's rail model (issue #691, part 3 of #677):
//! stations in plan order, forking into lanes at a decision or loop
//! and rejoining, built only while screen `2` is actually on display
//! (the same performance rule `screens::build_cost_screen` already
//! follows for screen `3`). Replaces the indented tree
//! [`crate::flow`] used to build.
//!
//! `rows` (`render::build`'s own depth-first list) nests a named
//! `if`'s own children by depth -- but carries *both* branches, the
//! untaken one as faint ahead rows sorted after the taken one's real
//! ones (`render::child_segments`'s own tie-break), so this module
//! bounds its own walk of a named `if`'s children to the taken
//! branch's plan paths before reading that shape off `rows`
//! (`build_decision_fork`). An *unnamed* `if` writes no state node
//! of its own, so it has no row at all to read a shape off of: its
//! own decision is spliced in here instead, from
//! `PlanTree::unnamed_if_decisions`, the same way the tree screen
//! this replaces used to (`unnamed_branch_state`). A loop pass that
//! has not started yet has no row either -- synthesised here, from
//! the plan and, for a pass, from the run's own `each.in` input.

use std::collections::BTreeMap;

use serde_json::Value;

use crate::model::{NodeMeta, StatusKind, subtree_span_s, subtree_tokens};
use crate::plan::{ConditionInfo, ConditionMode, Flow, PlanEntryKind, PlanTree, UnnamedIfDecision};
use crate::render::{Header, LoopProgress, Row, RowKind};

/// A connector's or glyph's own place on the run's own timeline
/// (DESIGN.md §2.3: "Connectors are `──` for the past, the accent
/// colour for the live edge, faint ahead").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EdgeStyle {
    Past,
    Live,
    Ahead,
}

pub fn edge_style(status: StatusKind) -> EdgeStyle {
    match status {
        StatusKind::Pending | StatusKind::Skipped => EdgeStyle::Ahead,
        StatusKind::Running | StatusKind::LikelyRunning | StatusKind::RunningOrQueued => {
            EdgeStyle::Live
        }
        StatusKind::Done
        | StatusKind::Failed
        | StatusKind::FailedHandled
        | StatusKind::Cancelled
        | StatusKind::Aborted => EdgeStyle::Past,
    }
}

/// A station's own second line (DESIGN.md §2.3's headline figure):
/// `215 t +6%`, `3.0s`, `→ then`, `0/3 passes`.
#[derive(Debug, Clone, PartialEq)]
pub enum Headline {
    /// The run's own start clock, `Start`'s own headline.
    Clock(String),
    /// A finished prompt's own tokens, with the deviation this
    /// module leaves for the caller to colour (`total` vs `usual`).
    Tokens {
        total: u64,
        usual: Option<u64>,
    },
    /// A loop pass's own finished prompt: the pass's own label
    /// (`cats`) takes the deviation's own place, so no room is left
    /// for it (DESIGN.md's own rail frame).
    PassTokens {
        label: String,
        total: u64,
    },
    Duration(f64),
    /// A decision's own branch, `→ then`/`→ else`, or just `→ …`
    /// before it resolves.
    Branch(Option<String>),
    LoopProgress {
        done: u64,
        total: Option<u64>,
    },
    /// An ahead pass's own label, standing in for a token figure it
    /// doesn't have yet.
    PassLabel(String),
    /// An ahead, top-level tool: `tool · ls`.
    ToolAhead(String),
    /// An ahead pass's own queued tool, just its own command --
    /// the pass's label already marks it as a preview, so unlike
    /// `ToolAhead` there's no room left for a `tool ·` prefix too.
    QueuedCommand(String),
    /// A container whose own children aren't known yet (a `use`
    /// before its child document loads, a `dynamic` before it runs):
    /// its own type (`use`, `dynamic`), standing in for a child it
    /// has none of yet.
    ContainerAhead(String),
    /// An ahead, top-level prompt: `usual 402`/`usual —`.
    UsualTokens(Option<u64>),
    /// The untaken branch's own ghost station, second line.
    NotTaken,
    /// A running prompt's own received figure so far (issue #703's
    /// rule 4), exact once the provider has reported one, `≈` while
    /// it's still an estimate -- `↓≈212 t`.
    Received {
        tokens: u64,
        estimated: bool,
    },
    /// A running agent's own headline: its current turn (`repair` in
    /// its own place during the repair turn) and current tool,
    /// whichever of the two it actually has -- `turn 4 · bash`,
    /// `turn 4`, or `bash` alone.
    AgentTurn(String),
    /// A precomputed line of text this type's own variants don't
    /// otherwise fit (issue #863): a collapsed sequential loop's own
    /// pass count (`2 of ≤6`, `3 passes` once it has ended) and a
    /// running prompt's own phase (`writing 37s`).
    Text(String),
    Blank,
}

/// A station's own third line (DESIGN.md §2.3: "the bar or detail").
#[derive(Debug, Clone, PartialEq)]
pub enum Detail {
    Engine(String),
    Bar {
        total: u64,
        unit: u64,
    },
    Command(String),
    /// A named decision's own condition, already shortened
    /// (`kind!=""`, §2.3's cramped station width, never the Tape's
    /// own spaced-out `kind != ""`).
    Condition(String),
    /// A loop's own tokens so far.
    Tokens(u64),
    UsualTokens(Option<u64>),
    Queued,
    /// A running, streaming prompt's own rate so far, once there's
    /// been enough of a second delta to measure one (issue #703's
    /// rule 4): `41 t/s`.
    Rate(f64),
    /// A running, streaming prompt before its own first delta.
    Waiting,
    /// A running prompt's own retry, the attempt number (1-indexed).
    Attempt(u64),
    /// A running agent's own context usage or files/lines changed,
    /// whichever it actually has (issue #703's rule 4): `ctx 41k`,
    /// `+12 −12`.
    AgentActivity(String),
    /// A precomputed line of text (issue #863): a parallel section's
    /// own activity line (`2 running`, `4 done`).
    Text(String),
    Blank,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Station {
    pub path: String,
    pub selectable: bool,
    /// `Root` for the Start/End markers -- drawn with the fixed `■`
    /// glyph regardless of status, never through
    /// [`crate::render::RowKind`]'s own glyph table.
    pub is_edge: bool,
    pub row_kind: RowKind,
    pub status: StatusKind,
    pub name: String,
    pub headline: Headline,
    pub detail: Detail,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ForkKind {
    Decision,
    Loop,
    /// A parallel `dynamic` (`Flow::Tree`): one lane per named child,
    /// every lane real (never a loop's own synthetic ahead lane, and
    /// never a decision's own untaken ghost) -- the plan fixes the
    /// lane count, but a front end still folds it into its own band
    /// at four lanes or more, the same as a loop (DESIGN.md §2.3/§9).
    Parallel,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Lane {
    pub items: Vec<RailItem>,
    /// `Some(name)` only for a decision's own untaken lane -- a
    /// single ghost station with no real content, never drawn
    /// through the ordinary station rules.
    pub ghost: Option<String>,
    pub running: bool,
    pub waiting: bool,
    /// This lane's own path on the rail -- a loop pass's real or
    /// ahead `iter_N` path, a parallel `dynamic`'s named child path,
    /// or `None` for a decision's two lanes (never windowed, so
    /// nothing ever needs to anchor on one of them). The current
    /// selection is usually a *child* of this path, never this path
    /// itself, so a caller anchoring a window on it (`tui::
    /// flow_lane_window`) must match a prefix, not equality.
    pub path: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Fork {
    pub path: String,
    pub kind: ForkKind,
    pub source_status: StatusKind,
    pub lanes: Vec<Lane>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum RailItem {
    Station(Station),
    Fork(Fork),
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Rail {
    pub items: Vec<RailItem>,
}

struct Ctx<'a> {
    flat: &'a BTreeMap<String, NodeMeta<'a>>,
    plan: &'a PlanTree,
    // An unnamed `if`'s own branch evidence is read from here --
    // always the same, unfolded rows the rest of this module walks
    // too (`build_rail`'s own doc: quick-step folding or a
    // breadcrumb would otherwise make a loop pass, or a branch's own
    // first step, vanish from the rail well before either stops
    // being real).
    unfolded_rows: &'a [Row],
    header: &'a Header,
    state: Option<&'a Value>,
    /// A running prompt's or agent's own live figures (issue #703's
    /// rule 4) need the same `RunModel::progress_at` fallback the
    /// Tape's own running-prompt row already reads through
    /// `model::prompt_live_figures` -- an events-only attach has no
    /// state node to read `meta.live` off at all.
    model: &'a crate::model::RunModel,
    now: &'a str,
}

fn row_tokens(
    path: &str,
    flat: &BTreeMap<String, NodeMeta>,
    model: &crate::model::RunModel,
) -> Option<u64> {
    let (sent, received) = subtree_tokens(path, flat);
    let total = sent + received;
    if total > 0 {
        return Some(total);
    }
    if flat.contains_key(path) {
        return None;
    }
    // A kept row's own node has already left state (a `use` child
    // with declared `outputs:` chief among them, issue #857) -- the
    // Tape row already falls back to the durable per-step record
    // for the same reason (`RunModel::last_seen_tokens`); a station
    // on the rail must read the same figures, never an empty bar.
    model
        .last_seen_tokens(path)
        .map(|(sent, received)| sent + received)
        .filter(|&total| total > 0)
}

fn usual_tokens(path: &str, ctx: &Ctx<'_>) -> Option<u64> {
    crate::screens::tape_row_usual_tokens(path, ctx.plan, ctx.header)
}

fn command_text(path: &str, ctx: &Ctx<'_>) -> String {
    let Some(node) = ctx.flat.get(path) else {
        return String::new();
    };
    let Some(command) = node
        .meta
        .pointer("/params_rendered/command")
        .and_then(Value::as_str)
    else {
        return String::new();
    };
    let args = node
        .meta
        .pointer("/params_rendered/args")
        .and_then(Value::as_array)
        .map(|args| {
            args.iter()
                .map(crate::render::display_value)
                .collect::<Vec<_>>()
                .join(" ")
        })
        .filter(|a| !a.is_empty());
    match args {
        Some(args) => format!("{command} {args}"),
        None => command.to_string(),
    }
}

fn condition_text(path: &str, ctx: &Ctx<'_>) -> Option<String> {
    let entry = ctx.plan.match_path(path)?.entries.first()?;
    let PlanEntryKind::If {
        condition: Some(condition),
        ..
    } = &entry.kind
    else {
        return None;
    };
    Some(condense_condition(condition))
}

/// The rail's own cramped condition text (DESIGN.md §2.3's ten-cell
/// station): the same `state.prime.`/`.value` noise the Tape already
/// strips, with a CEL expression's whitespace squeezed out too, since
/// a spaced-out `kind != ""` never fits the station's own width. A
/// model-mode condition is prose and keeps its spaces (issue #945).
fn condense_condition(condition: &ConditionInfo) -> String {
    let text = condition
        .text
        .replace("state.prime.", "")
        .replace(".value", "");
    match condition.mode {
        ConditionMode::Cel => text.chars().filter(|c| !c.is_whitespace()).collect(),
        ConditionMode::Model => text,
    }
}

fn plain_station(row: &Row, ctx: &Ctx<'_>) -> Station {
    let (mut headline, detail) = match row.kind {
        RowKind::Prompt => prompt_headline_detail(row, ctx),
        RowKind::Tool => tool_headline_detail(row, ctx),
        RowKind::Use | RowKind::Dynamic | RowKind::TryFinally
            if edge_style(row.status.kind) == EdgeStyle::Past =>
        {
            finished_container_headline_detail(row, ctx)
        }
        _ => (Headline::Blank, Detail::Blank),
    };
    // Issue #863: a running prompt's own station reads its phase
    // off `meta.live.phase` when the adapter publishes one (`writing
    // 37s`), over the received-tokens/duration headline
    // `prompt_headline_detail` otherwise picks -- unchanged wording
    // without it.
    if row.kind == RowKind::Prompt && edge_style(row.status.kind) == EdgeStyle::Live {
        if let Some(phase) = ctx
            .flat
            .get(&row.path)
            .and_then(|n| n.prompt_live.as_ref())
            .and_then(|live| live.phase.clone())
        {
            let elapsed = crate::model::prompt_live_figures(
                ctx.flat.get(&row.path),
                &row.path,
                ctx.model,
                ctx.now,
            )
            .and_then(|f| f.elapsed_s)
            .unwrap_or(0.0);
            headline = Headline::Text(format!("{phase} {}s", elapsed.round() as i64));
        }
    }
    Station {
        path: row.path.clone(),
        selectable: true,
        is_edge: false,
        row_kind: row.kind,
        status: row.status.kind,
        name: row.label.clone(),
        headline,
        detail,
    }
}

/// A finished `use` or other container's own station (issue #934):
/// how long it took, and its tokens when it has any, under its name,
/// the way a finished tool or prompt station reads. When no step under
/// it in the state has a token, the figure is the one osi kept for the
/// steps that have left it.
fn finished_container_headline_detail(row: &Row, ctx: &Ctx<'_>) -> (Headline, Detail) {
    let headline = row
        .duration_s
        .map(Headline::Duration)
        .unwrap_or(Headline::Blank);
    let detail = row_tokens(&row.path, ctx.flat, ctx.model)
        .or_else(|| {
            Some(ctx.model.kept_tokens_under(&row.path, ctx.flat)).filter(|&total| total > 0)
        })
        .map(Detail::Tokens)
        .unwrap_or(Detail::Blank);
    (headline, detail)
}

/// A container's own station once it has no child to show at all
/// yet -- its own type stands in for a headline (`use`, `dynamic`),
/// and whatever the run already knows about which child it will be
/// (a `use`'s own resolved orchestration, a `dynamic`'s own `flow`)
/// stands in for a detail, empty when even that isn't known yet.
fn container_ahead_station(row: &Row, ctx: &Ctx<'_>) -> Station {
    let detail = ctx
        .flat
        .get(&row.path)
        .and_then(|n| {
            n.meta
                .get("resolved_path")
                .and_then(Value::as_str)
                .or_else(|| n.meta.get("orchestration").and_then(Value::as_str))
                .map(str::to_string)
                .or_else(|| {
                    n.meta
                        .get("flow")
                        .and_then(Value::as_str)
                        .map(|f| format!("flow: {f}"))
                })
        })
        .unwrap_or_default();
    Station {
        path: row.path.clone(),
        selectable: true,
        is_edge: false,
        row_kind: row.kind,
        status: row.status.kind,
        name: row.label.clone(),
        headline: Headline::ContainerAhead(row.kind.label().to_string()),
        detail: Detail::Command(detail),
    }
}

fn prompt_headline_detail(row: &Row, ctx: &Ctx<'_>) -> (Headline, Detail) {
    match row.status.kind {
        StatusKind::Done => {
            let total = row_tokens(&row.path, ctx.flat, ctx.model).unwrap_or(0);
            let usual = usual_tokens(&row.path, ctx);
            (
                Headline::Tokens { total, usual },
                Detail::Bar {
                    total,
                    unit: rail_unit(ctx),
                },
            )
        }
        StatusKind::Running | StatusKind::LikelyRunning | StatusKind::RunningOrQueued => {
            // Issue #703's rule 4: a running prompt's own station
            // reads its live received figure and rate the same way
            // the Tape's own row already does (`tape_running_prompt_
            // what`), never only the elapsed time -- a non-streaming
            // adapter, or one with no live record at all yet, has
            // none of that to show.
            let node = ctx.flat.get(&row.path);
            match crate::model::prompt_live_figures(node, &row.path, ctx.model, ctx.now) {
                Some(live) if !live.streaming => {
                    // A state-backed, non-streaming adapter never
                    // gets a first token at all (`waiting_for_first_
                    // token` would read `true` forever): read like
                    // the Tape's own row, elapsed and attempt only.
                    let detail = if live.attempt.is_some_and(|a| a > 0) {
                        Detail::Attempt(live.attempt.unwrap() + 1)
                    } else {
                        Detail::Blank
                    };
                    (Headline::Duration(row.duration_s.unwrap_or(0.0)), detail)
                }
                Some(live) => {
                    let headline = match live.tokens_received_or_estimate() {
                        Some((tokens, estimated)) => Headline::Received { tokens, estimated },
                        None => Headline::Duration(row.duration_s.unwrap_or(0.0)),
                    };
                    let detail = if live.attempt.is_some_and(|a| a > 0) {
                        Detail::Attempt(live.attempt.unwrap() + 1)
                    } else if live.waiting_for_first_token {
                        Detail::Waiting
                    } else if let Some(rate) = live.tokens_per_second {
                        Detail::Rate(rate)
                    } else {
                        Detail::Blank
                    };
                    (headline, detail)
                }
                None => (
                    Headline::Duration(row.duration_s.unwrap_or(0.0)),
                    Detail::Blank,
                ),
            }
        }
        _ => (
            Headline::UsualTokens(usual_tokens(&row.path, ctx)),
            Detail::Blank,
        ),
    }
}

/// A running or finished agent tool's own station (issue #703's rule
/// 4) -- a finished one reads exactly like a finished prompt's own
/// (`prompt_headline_detail`'s `Done` branch), tokens and the bar,
/// since both are just a tool step's own totals by then; a running
/// one reads its current turn and tool, and whichever of context
/// usage or files/lines changed it actually has.
fn agent_headline_detail(row: &Row, ctx: &Ctx<'_>) -> (Headline, Detail) {
    match row.status.kind {
        StatusKind::Done => {
            let total = row_tokens(&row.path, ctx.flat, ctx.model).unwrap_or(0);
            let usual = usual_tokens(&row.path, ctx);
            (
                Headline::Tokens { total, usual },
                Detail::Bar {
                    total,
                    unit: rail_unit(ctx),
                },
            )
        }
        StatusKind::Running | StatusKind::LikelyRunning | StatusKind::RunningOrQueued => {
            let live = ctx.flat.get(&row.path).and_then(|n| n.live.as_ref());
            let Some(live) = live else {
                return (
                    Headline::Duration(row.duration_s.unwrap_or(0.0)),
                    Detail::Blank,
                );
            };
            let turn = if live.phase.as_deref() == Some("repair") {
                Some("repair".to_string())
            } else {
                live.turns.map(|t| format!("turn {t}"))
            };
            let quiet = live.quiet_s(ctx.now).map(crate::model::agent_quiet_text);
            let tool = live.current_tool.as_ref().map(|t| t.name.clone());
            let headline_text = [turn, quiet, tool]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(" · ");
            let headline = if headline_text.is_empty() {
                Headline::Duration(row.duration_s.unwrap_or(0.0))
            } else {
                Headline::AgentTurn(headline_text)
            };
            let detail = if live.files_changed.is_some()
                || live.lines_added.is_some()
                || live.lines_removed.is_some()
            {
                Detail::AgentActivity(format!(
                    "+{} −{}",
                    live.lines_added.unwrap_or(0),
                    live.lines_removed.unwrap_or(0)
                ))
            } else if let Some(context_tokens) = live.context_tokens {
                Detail::AgentActivity(format!(
                    "ctx {}",
                    crate::format::format_tokens_k(context_tokens)
                ))
            } else {
                Detail::Blank
            };
            (headline, detail)
        }
        _ => (
            Headline::ToolAhead(command_text(&row.path, ctx)),
            Detail::UsualTokens(usual_tokens(&row.path, ctx)),
        ),
    }
}

fn tool_headline_detail(row: &Row, ctx: &Ctx<'_>) -> (Headline, Detail) {
    if crate::screens::is_agent_row(row, ctx.flat, ctx.plan) {
        return agent_headline_detail(row, ctx);
    }
    let command = command_text(&row.path, ctx);
    match row.status.kind {
        StatusKind::Done => (
            Headline::Duration(row.duration_s.unwrap_or(0.0)),
            Detail::Command(command),
        ),
        StatusKind::Running | StatusKind::LikelyRunning | StatusKind::RunningOrQueued => (
            Headline::Duration(row.duration_s.unwrap_or(0.0)),
            Detail::Command(command),
        ),
        _ => {
            // §2.1's Starting state: a tool ahead reads its own static
            // command, when every part of it is a plain literal
            // (issue #678), not just the runtime's own (empty, since
            // it hasn't run yet) `params_rendered` -- same source as
            // the Tape's own `tape_row_content`.
            let command = ctx
                .plan
                .match_path(&row.path)
                .and_then(|m| m.entries.first())
                .and_then(|e| e.tool_command.clone())
                .unwrap_or(command);
            (
                Headline::ToolAhead(command),
                Detail::UsualTokens(usual_tokens(&row.path, ctx)),
            )
        }
    }
}

/// §3.5's unit, reused verbatim from the Tape (DESIGN.md §2.3:
/// "reuse the Tape's row forms and token unit") -- the same
/// derivation `screens::build_tape` itself makes, from the usual
/// largest step across every plan-known step history has a figure
/// for.
fn rail_unit(ctx: &Ctx<'_>) -> u64 {
    let largest_usual_step = ctx
        .header
        .history_step_usual
        .values()
        .filter_map(|s| s.tokens_p50)
        .max();
    crate::screens::tape_unit(largest_usual_step)
}

fn decision_station(row: &Row, ctx: &Ctx<'_>) -> Station {
    let branch = ctx.flat.get(&row.path).and_then(|n| n.branch.clone());
    let condition = condition_text(&row.path, ctx).unwrap_or_default();
    Station {
        path: row.path.clone(),
        selectable: true,
        is_edge: false,
        row_kind: RowKind::If,
        status: row.status.kind,
        name: row.label.clone(),
        headline: Headline::Branch(branch),
        detail: Detail::Condition(condition),
    }
}

fn loop_station(row: &Row, ctx: &Ctx<'_>) -> Station {
    let progress = row.loop_progress.unwrap_or(LoopProgress {
        done: 0,
        total: None,
        eta_s: None,
    });
    let node = ctx.flat.get(&row.path);
    let is_each = ctx.plan.loop_is_each(&row.path) || node.is_some_and(NodeMeta::is_each_loop);
    // A `while` loop's own `progress.total` is its `max_iterations`
    // bound, not a known pass count (issue #857): it counts
    // its own started passes while running, and its exact
    // `value.iterations` once finished, never the limit.
    let total = if is_each {
        progress.total
    } else {
        node.filter(|n| n.completed_at.is_some())
            .and_then(|n| n.value.get("iterations"))
            .and_then(Value::as_u64)
    };
    let tokens = row_tokens(&row.path, ctx.flat, ctx.model);
    Station {
        path: row.path.clone(),
        selectable: true,
        is_edge: false,
        row_kind: RowKind::Loop,
        status: row.status.kind,
        name: row.label.clone(),
        headline: Headline::LoopProgress {
            done: progress.done,
            total,
        },
        detail: tokens.map(Detail::Tokens).unwrap_or(Detail::Blank),
    }
}

/// Walks `rows[start..]` for every direct child at `depth` (a
/// station, or a decision/loop's own station plus its fork),
/// stopping at the first row shallower than `depth` -- the index
/// returned is exactly that stopping point, so a caller consuming
/// one subtree (a branch, a pass) gets back precisely where its own
/// next sibling starts.
fn build_level(
    rows: &[Row],
    start: usize,
    depth: usize,
    host: &str,
    ctx: &Ctx<'_>,
) -> (Vec<RailItem>, usize) {
    let mut items = Vec::new();
    // A decision inside a *named* loop's pass has its own host, and
    // every path either of its own branches contributes, recorded
    // with the `iter_*` placeholder (`PlanTree::unnamed_if_decisions`'s
    // own doc comment), never a concrete pass's own `iter_N` -- both
    // are concretised against this level's own real `host` before
    // anything below compares them against `rows`' own real paths,
    // or such a decision never matches a row, a host, or its own
    // untaken branch at all.
    let normalized_host = crate::plan::normalize_pass_segments(host);
    let unnamed: Vec<UnnamedIfDecision> = ctx
        .plan
        .unnamed_if_decisions()
        .iter()
        .filter(|d| d.host_path == normalized_host)
        .map(|d| concretize_decision(d, &normalized_host, host))
        .collect();
    let mut unnamed_emitted = vec![false; unnamed.len()];
    let mut hidden: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    let mut i = start;
    while i < rows.len() && rows[i].depth >= depth {
        if rows[i].depth > depth {
            // A deeper row than expected at this position means an
            // earlier sibling's own fork builder didn't consume its
            // whole subtree -- never happens via the recursive calls
            // below, but skipped rather than panicking on a plan
            // shape this module doesn't yet know about.
            i += 1;
            continue;
        }
        let row = &rows[i];
        if hidden.contains(&row.path) {
            i += 1;
            while i < rows.len() && rows[i].depth > depth {
                i += 1;
            }
            continue;
        }
        // Issue #779: a decision with no evidence of its own
        // (an empty branch, or simply not started yet) still has a
        // real plan position -- the first later sibling's own row
        // to appear proves this decision comes before it, so it is
        // spliced in right here, ahead of that row, rather than
        // left for the trailing fallback below to append after
        // everything on this level once the scan ends. Several
        // decisions can share the same trigger row; emitting them
        // in `unnamed`'s own plan order (ascending `k`) keeps them
        // in plan order relative to each other too.
        //
        // Issue #797 shape 2: a decision whose own branch already
        // started is excluded here, even when a later sibling's row
        // also names it -- splicing it in at the sibling's own row
        // would anchor `build_unnamed_decision`'s search for the
        // taken branch's content there instead of at the branch's
        // own row, finding nothing (`branch_subtree_end` needs to
        // start exactly at a taken-branch row) and leaving the real
        // row to draw again later as a plain station. Left for the
        // `pos` match below once the walk reaches that row instead.
        while let Some(k) = (0..unnamed.len()).find(|&k| {
            !unnamed_emitted[k]
                && unnamed[k].later_siblings.iter().any(|p| p == &row.path)
                && !any_branch_started(ctx.unfolded_rows, &unnamed[k].then_paths)
                && !any_branch_started(ctx.unfolded_rows, &unnamed[k].else_paths)
        }) {
            unnamed_emitted[k] = true;
            let (station, fork, _, hide) =
                build_unnamed_decision(&unnamed[k], rows, i, depth, k, ctx);
            items.push(RailItem::Station(station));
            items.push(RailItem::Fork(fork));
            hidden.extend(hide);
            // Issue #797 shape 1: this decision is now placed ahead
            // of its own branch rows (if either has one yet) --
            // `build_unnamed_decision`'s own still-pending case
            // deliberately returns no `hide` of its own, since the
            // `pos` match below relies on drawing inline right where
            // it's first reached; here, placed early instead, either
            // row would otherwise still be ahead in this level's own
            // walk and draw a second time as a plain station.
            hidden.extend(unnamed[k].then_paths.iter().cloned());
            hidden.extend(unnamed[k].else_paths.iter().cloned());
            // A nested unnamed `if` inside one of these same hidden
            // branches (`collect_branch_paths` already folded its
            // own leaf paths up into `unnamed[k]`'s) has nothing of
            // its own left to be reached by either this level's walk
            // or a later sibling's row -- marked emitted here too, so
            // it never falls through to the trailing pending fallback
            // and draws after a sibling of `unnamed[k]`'s own that
            // has nothing to do with it.
            let branch_paths: Vec<&String> = unnamed[k]
                .then_paths
                .iter()
                .chain(unnamed[k].else_paths.iter())
                .collect();
            for j in 0..unnamed.len() {
                if unnamed_emitted[j] {
                    continue;
                }
                let own_paths: Vec<&String> = unnamed[j]
                    .then_paths
                    .iter()
                    .chain(unnamed[j].else_paths.iter())
                    .collect();
                if !own_paths.is_empty() && own_paths.iter().all(|p| branch_paths.contains(p)) {
                    unnamed_emitted[j] = true;
                }
            }
        }
        if let Some(pos) = (0..unnamed.len()).find(|&k| {
            !unnamed_emitted[k]
                && unnamed[k]
                    .then_paths
                    .iter()
                    .chain(unnamed[k].else_paths.iter())
                    .any(|p| p == &row.path)
        }) {
            unnamed_emitted[pos] = true;
            // Issue #693 item 4: the suffix (`__if`, `__if_1`, ...)
            // is this decision's own position in `unnamed` -- plan
            // order, since `PlanTree::unnamed_if_decisions` records
            // them walking the plan depth-first -- never a counter
            // advanced in whichever order each one happens to get
            // evidence first, or two unnamed `if`s on the same host
            // can swap suffixes depending on which one's branch ran
            // (or got skipped as a vacuous `else`) first.
            let (station, fork, consumed, hide) =
                build_unnamed_decision(&unnamed[pos], rows, i, depth, pos, ctx);
            items.push(RailItem::Station(station));
            items.push(RailItem::Fork(fork));
            hidden.extend(hide);
            i += consumed;
            continue;
        }
        match row.kind {
            RowKind::If => {
                items.push(RailItem::Station(decision_station(row, ctx)));
                let (fork, next) = build_decision_fork(rows, i, ctx);
                items.push(RailItem::Fork(fork));
                i = next;
            }
            RowKind::Loop => {
                let (fork, next) = build_loop_fork(rows, i, ctx);
                // A loop with no real pass observed and no known
                // total at all (no `progress.total`, no resolvable
                // `each.in` either) has no lane to show -- never a
                // dangling `─┬─` tee with no join at all, the typed
                // container station alone stands in for it, same as
                // a sequential container with no child yet.
                if fork.lanes.is_empty() {
                    items.push(RailItem::Station(container_ahead_station(row, ctx)));
                } else {
                    items.push(RailItem::Station(loop_station(row, ctx)));
                    items.push(RailItem::Fork(fork));
                }
                i = next;
            }
            RowKind::Dynamic if dynamic_is_parallel(&row.path, ctx) => {
                let (fork, next) = build_parallel_fork(rows, i, ctx);
                if fork.lanes.is_empty() {
                    items.push(RailItem::Station(container_ahead_station(row, ctx)));
                } else {
                    items.push(RailItem::Station(plain_station(row, ctx)));
                    items.push(RailItem::Fork(fork));
                }
                i = next;
            }
            // A sequential container (`use`, a chain-flow `dynamic`,
            // a `try`/`finally`) runs its own children one after
            // another in the same lane its own station sits in --
            // never a fork of their own, so its children are just
            // inlined straight after it, the same as any other
            // plain station's own sibling. With no child at all yet
            // (its own child document hasn't loaded, or it hasn't
            // run), the station stands in for the child it has none
            // of, rather than drawing a blank one.
            RowKind::Use | RowKind::TryFinally | RowKind::Dynamic => {
                let (children, next) = build_level(rows, i + 1, depth + 1, &row.path, ctx);
                let station = if children.is_empty() {
                    container_ahead_station(row, ctx)
                } else {
                    plain_station(row, ctx)
                };
                items.push(RailItem::Station(station));
                items.extend(children);
                i = next;
            }
            _ => {
                items.push(RailItem::Station(plain_station(row, ctx)));
                i += 1;
                while i < rows.len() && rows[i].depth > depth {
                    i += 1;
                }
            }
        }
    }
    // A decision no row ever triggered -- neither its own branches
    // nor any later sibling of its own ever started -- has nothing
    // left at this level to prove it comes before, so it draws
    // last, still pending.
    for (k, decision) in unnamed.iter().enumerate() {
        if unnamed_emitted[k] {
            continue;
        }
        let (station, fork, _, _) =
            build_unnamed_decision(decision, rows, rows.len(), depth, k, ctx);
        items.push(RailItem::Station(station));
        items.push(RailItem::Fork(fork));
    }
    (items, i)
}

/// `host`'s own unnamed `if` decisions, each already concretized to
/// `host`'s own concrete pass -- the same lookup [`build_level_children`]'s
/// own decision splicing already did, factored out here so
/// [`flow_level_quick_group`] can read the same protected paths
/// without a second copy of the plan filter.
fn unnamed_if_decisions_at(host: &str, plan: &PlanTree) -> Vec<UnnamedIfDecision> {
    let normalized_host = crate::plan::normalize_pass_segments(host);
    plan.unnamed_if_decisions()
        .iter()
        .filter(|d| d.host_path == normalized_host)
        .map(|d| concretize_decision(d, &normalized_host, host))
        .collect()
}

/// `decision`, with its own host and every path either branch
/// contributes rewritten from `normalized_host`'s own `iter_*`
/// placeholder to `host`'s own concrete pass (a no-op when `decision`
/// isn't inside a loop pass at all, since `normalized_host == host`
/// then and every rewrite leaves its own path unchanged).
fn concretize_decision(
    decision: &UnnamedIfDecision,
    normalized_host: &str,
    host: &str,
) -> UnnamedIfDecision {
    let translate = |p: &str| -> String {
        match p.strip_prefix(normalized_host) {
            Some(rest) => format!("{host}{rest}"),
            None => p.to_string(),
        }
    };
    UnnamedIfDecision {
        host_path: host.to_string(),
        condition: decision.condition.clone(),
        then_paths: decision.then_paths.iter().map(|p| translate(p)).collect(),
        else_paths: decision.else_paths.iter().map(|p| translate(p)).collect(),
        later_siblings: decision
            .later_siblings
            .iter()
            .map(|p| translate(p))
            .collect(),
    }
}

/// An unnamed `if`'s own decision (DESIGN.md: "a decision forks into
/// its taken and untaken lanes" -- no exception for an unnamed one),
/// spliced in here since it writes no state node, and so no row, of
/// its own: `anchor_from` is where its own evidence search starts
/// (the row that triggered this call, when there is one), `depth`
/// the level it belongs at. Returns the synthetic station, its fork,
/// and how many rows at `rows[anchor_from..]` the taken branch's own
/// content consumed (`0` with no evidence yet, or the vacuous-else
/// "nothing ran" case).
fn build_unnamed_decision(
    decision: &UnnamedIfDecision,
    rows: &[Row],
    anchor_from: usize,
    depth: usize,
    index_among_siblings: usize,
    ctx: &Ctx<'_>,
) -> (Station, Fork, usize, Vec<String>) {
    let (branch, nothing_ran) = unnamed_branch_state(decision, ctx.unfolded_rows);
    let same_names = !decision.then_paths.is_empty()
        && decision.then_paths == decision.else_paths
        && branch.is_none();
    let suffix = if index_among_siblings == 0 {
        String::new()
    } else {
        format!("_{index_among_siblings}")
    };
    let path = format!("{}.__if{suffix}", decision.host_path);
    let (taken_paths, consumed) = match branch.as_deref() {
        Some("then") if !nothing_ran => (&decision.then_paths, decision.then_paths.len()),
        Some("else") if !nothing_ran => (&decision.else_paths, decision.else_paths.len()),
        _ => (&decision.then_paths, 0),
    };
    let (taken_items, taken_running, consumed_rows) = if consumed > 0 {
        let end = branch_subtree_end(rows, anchor_from, depth, taken_paths);
        let (items, _) = build_level(&rows[..end], anchor_from, depth, &path, ctx);
        let running = items.iter().any(
            |it| matches!(it, RailItem::Station(s) if edge_style(s.status) == EdgeStyle::Live),
        );
        (items, running, end - anchor_from)
    } else {
        (Vec::new(), false, 0)
    };
    let mut hide = Vec::new();
    let lanes = if consumed > 0 {
        // The decision resolved and its taken branch actually ran:
        // the taken side draws its own real stations, the untaken
        // side (an unnamed `if` has no `meta.branch` to suppress it
        // with ahead of time, unlike a named one) a single ghost
        // lane standing in for every one of its own steps, hidden
        // from the rest of this level's own walk rather than drawn a
        // second time as a redundant plain sibling. Never a path the
        // taken side also claims (the parity case: `then`/`else`
        // reusing one step name), or the branch that actually ran
        // would vanish too.
        let mut lanes = vec![Lane {
            items: taken_items,
            ghost: None,
            running: taken_running,
            waiting: false,
            path: None,
        }];
        let untaken_paths = match branch.as_deref() {
            Some("then") => Some(&decision.else_paths),
            Some("else") => Some(&decision.then_paths),
            _ => None,
        };
        if let Some(untaken) = untaken_paths {
            if let Some(first) = untaken.first() {
                lanes.push(Lane {
                    items: Vec::new(),
                    ghost: Some(step_label(first)),
                    running: false,
                    waiting: false,
                    path: None,
                });
            }
            hide.extend(untaken.iter().filter(|p| !taken_paths.contains(p)).cloned());
        }
        lanes
    } else if nothing_ran {
        // Settled, but neither branch ever actually ran (no `else`
        // at all, and the `then` branch's own scope is over) --
        // every real path either branch has is hidden the same way
        // an untaken branch's own is, and both sides draw as ghosts
        // reading "not taken", the same ghost form a named `if`'s
        // own untaken branch already uses.
        let mut lanes = Vec::new();
        for side in [&decision.then_paths, &decision.else_paths] {
            if let Some(first) = side.first() {
                lanes.push(Lane {
                    items: Vec::new(),
                    ghost: Some(step_label(first)),
                    running: false,
                    waiting: false,
                    path: None,
                });
                hide.extend(side.iter().cloned());
            }
        }
        lanes
    } else {
        // Still pending: both branches draw as ahead ghosts, never
        // hidden here -- the `pos` match above can call this right
        // at the branch's own row (consumed == 0, so the caller's
        // `i` doesn't move), and that row must still draw right
        // after the decision, inline, the same as before issue #797.
        // The early-splice call site (issue #797 shape 1, placing a
        // decision ahead of a later sibling while it's still fully
        // pending) hides these same paths itself once this returns,
        // since in that case the branch's own row is still ahead in
        // this level's own walk and would otherwise draw a second
        // time as a plain station.
        [&decision.then_paths, &decision.else_paths]
            .into_iter()
            .filter_map(|side| side.first())
            .map(|first| Lane {
                items: Vec::new(),
                ghost: Some(step_label(first)),
                running: false,
                waiting: false,
                path: None,
            })
            .collect()
    };
    let status = if branch.is_some() {
        StatusKind::Done
    } else {
        StatusKind::Pending
    };
    let headline_branch = if nothing_ran {
        Some("none".to_string())
    } else {
        branch.clone()
    };
    let name = if same_names {
        "if \u{2192} ?".to_string()
    } else {
        match &decision.condition {
            Some(c) => format!("if {}", condense_condition(c)),
            None => "if".to_string(),
        }
    };
    let condition = decision
        .condition
        .as_ref()
        .map(condense_condition)
        .unwrap_or_default();
    let station = Station {
        path,
        selectable: true,
        is_edge: false,
        row_kind: RowKind::If,
        status,
        name,
        headline: Headline::Branch(headline_branch),
        detail: Detail::Condition(condition),
    };
    let fork = Fork {
        // Issue #704 rule 3: the decision's own unique path (shared
        // with its own `station` right above, so `flatten_lane_
        // stations`'s own adjacent-pair dedup collapses the two into
        // one station, the same as a named decision's Station/Fork
        // pair already does) -- never `decision.host_path`, the
        // *container* every unnamed `if` on it shares, which would
        // otherwise show up as its own bogus, unrelated station with
        // the host's own path and no station of its own before it to
        // collapse with.
        path: station.path.clone(),
        kind: ForkKind::Decision,
        source_status: status,
        lanes,
    };
    (station, fork, consumed_rows, hide)
}

/// Where an unnamed decision's own taken branch ends, starting its
/// search at `start` (its own anchor row, already known to match):
/// every row at `depth` whose own path is one of `taken_paths`, each
/// together with its own descendants (deeper rows immediately
/// following it), consumed in turn until a `depth` row's path is
/// not one of them -- the first row outside the branch's own direct
/// contribution, same stopping rule `build_level`'s own plain-row
/// case already uses for one row's whole subtree.
fn branch_subtree_end(rows: &[Row], start: usize, depth: usize, taken_paths: &[String]) -> usize {
    let mut i = start;
    while i < rows.len() && rows[i].depth == depth && taken_paths.iter().any(|p| *p == rows[i].path)
    {
        i += 1;
        while i < rows.len() && rows[i].depth > depth {
            i += 1;
        }
    }
    i
}

/// Whether any row in `rows` has one of `paths` -- an unnamed `if`'s
/// own branch, read the same way a named one's is, just without a
/// `meta.branch` to ask directly (DESIGN.md: "a decision forks into
/// its taken and untaken lanes", no exception for an unnamed one).
fn any_branch_started(rows: &[Row], paths: &[String]) -> bool {
    paths.iter().any(|p| {
        rows.iter().any(|r| {
            &r.path == p && !matches!(r.status.kind, StatusKind::Pending | StatusKind::Skipped)
        })
    })
}

/// An unnamed `if`'s own branch, inferred from which side's own
/// paths actually started (issue #635; ported from the removed tree
/// screen's own `unnamed_branch_state` verbatim) -- `then`/`else`
/// once one side has real evidence and the other does not, else
/// (vacuously, with `nothing_ran` set) once an `if` with no `else`
/// is settled that its own `then` never will be: its own host
/// stopped running, or a later step in the same chain already
/// started, proving this one's own branch is over either way.
fn unnamed_branch_state(decision: &UnnamedIfDecision, rows: &[Row]) -> (Option<String>, bool) {
    let then_started = any_branch_started(rows, &decision.then_paths);
    let else_started = any_branch_started(rows, &decision.else_paths);
    let host_done = rows
        .iter()
        .find(|r| r.path == decision.host_path)
        .is_some_and(|r| {
            matches!(
                r.status.kind,
                StatusKind::Done
                    | StatusKind::Failed
                    | StatusKind::FailedHandled
                    | StatusKind::Cancelled
            )
        });
    let later_sibling_started = any_branch_started(rows, &decision.later_siblings);
    if then_started && !else_started {
        (Some("then".to_string()), false)
    } else if else_started && !then_started {
        (Some("else".to_string()), false)
    } else if decision.else_paths.is_empty() && (host_done || later_sibling_started) {
        (Some("else".to_string()), true)
    } else {
        (None, false)
    }
}

fn named_if_branch_paths(path: &str, ctx: &Ctx<'_>) -> Option<(Vec<String>, Vec<String>)> {
    let m = ctx.plan.match_path(path)?;
    for e in m.entries {
        if let PlanEntryKind::If {
            named: true,
            then_paths,
            else_paths,
            ..
        } = &e.kind
        {
            return Some((then_paths.clone(), else_paths.clone()));
        }
    }
    None
}

fn untaken_branch_paths(path: &str, taken: Option<&str>, ctx: &Ctx<'_>) -> Option<Vec<String>> {
    let (then_paths, else_paths) = named_if_branch_paths(path, ctx)?;
    match taken {
        Some("then") => Some(else_paths),
        Some("else") => Some(then_paths),
        _ => None,
    }
}

/// The branch that actually ran's own top-level child paths --
/// `None` while still pending (neither side has a `meta.branch`
/// yet to pick one), the same `None` meaning `build_decision_fork`
/// falls back to its old unfiltered walk for.
fn taken_branch_paths(path: &str, taken: Option<&str>, ctx: &Ctx<'_>) -> Option<Vec<String>> {
    let (then_paths, else_paths) = named_if_branch_paths(path, ctx)?;
    match taken {
        Some("then") => Some(then_paths),
        Some("else") => Some(else_paths),
        _ => None,
    }
}

fn step_label(path: &str) -> String {
    path.rsplit('.').next().unwrap_or(path).to_string()
}

/// A named `if`'s taken lane must hold only the branch that ran:
/// `rows` carries the untaken branch's own steps too, as faint ahead
/// stations sorted after the taken ones (`render::child_segments`'s
/// own tie-break: a row with a real `created_at` always sorts before
/// one with none), so an unbounded walk of every row at this if's
/// own child depth draws them as if they belonged to the taken lane
/// as well. Bounded by the taken branch's own plan paths
/// (`branch_subtree_end`, the same bound an unnamed `if`'s own
/// decision already uses) once the branch has resolved; still
/// pending, nothing has a row yet, so the old unbounded walk is a
/// no-op.
fn build_decision_fork(rows: &[Row], i: usize, ctx: &Ctx<'_>) -> (Fork, usize) {
    let row = &rows[i];
    let depth = row.depth;
    let branch = ctx.flat.get(&row.path).and_then(|n| n.branch.clone());
    let taken_paths = taken_branch_paths(&row.path, branch.as_deref(), ctx);
    let (taken_items, taken_end) = match &taken_paths {
        Some(paths) => {
            let end = branch_subtree_end(rows, i + 1, depth + 1, paths);
            let (items, _) = build_level(&rows[..end], i + 1, depth + 1, &row.path, ctx);
            (items, end)
        }
        None => build_level(rows, i + 1, depth + 1, &row.path, ctx),
    };
    let mut lanes = vec![Lane {
        items: taken_items,
        ghost: None,
        running: edge_style(row.status.kind) == EdgeStyle::Live,
        waiting: false,
        path: None,
    }];
    // The untaken branch's own rows are siblings of the taken
    // branch's at the same depth, never drawn of their own accord
    // (the ghost lane stands in for all of them) -- `next` must
    // still skip past them, or the level above reprocesses them as
    // orphan plain stations.
    let mut next = taken_end;
    if let Some(untaken) = untaken_branch_paths(&row.path, branch.as_deref(), ctx) {
        if let Some(first) = untaken.first() {
            lanes.push(Lane {
                items: Vec::new(),
                ghost: Some(step_label(first)),
                running: false,
                waiting: false,
                path: None,
            });
        }
        while next < rows.len() && rows[next].depth > depth {
            next += 1;
        }
    }
    (
        Fork {
            path: row.path.clone(),
            kind: ForkKind::Decision,
            source_status: row.status.kind,
            lanes,
        },
        next,
    )
}

/// Whether `path` is a parallel `dynamic` (`Flow::Tree`, a
/// `Region::Parallel` -- DESIGN.md is silent on a bare container,
/// but its children genuinely run concurrently, the same reason a
/// loop's own passes get one lane each): `false` for a chain-flow
/// one, which runs its own children in the one lane its own station
/// already sits in, same as any other plain sequence.
fn dynamic_is_parallel(path: &str, ctx: &Ctx<'_>) -> bool {
    ctx.plan.match_path(path).is_some_and(|m| {
        m.entries
            .iter()
            .any(|e| matches!(&e.kind, PlanEntryKind::Dynamic { flow: Flow::Tree }))
    })
}

/// A parallel `dynamic`'s own fork: one lane per named child, each
/// holding that child's own whole subtree -- never padded with an
/// ahead lane, since the plan already names every child there will
/// ever be. Whether it draws folded into its own band at four or
/// more lanes (DESIGN.md §2.3/§9, the same rule a loop's own lanes
/// already follow) is a display-time decision, never made here.
fn build_parallel_fork(rows: &[Row], i: usize, ctx: &Ctx<'_>) -> (Fork, usize) {
    let row = &rows[i];
    let depth = row.depth;
    let mut lanes = Vec::new();
    let mut j = i + 1;
    while j < rows.len() && rows[j].depth > depth {
        if rows[j].depth == depth + 1 {
            let mut end = j + 1;
            while end < rows.len() && rows[end].depth > depth + 1 {
                end += 1;
            }
            let (items, _) = build_level(&rows[..end], j, depth + 1, &row.path, ctx);
            let running = items.iter().any(
                |it| matches!(it, RailItem::Station(s) if edge_style(s.status) == EdgeStyle::Live),
            );
            let waiting = items.iter().all(|it| {
                matches!(it, RailItem::Station(s) if matches!(s.status, StatusKind::Pending | StatusKind::Skipped))
            });
            lanes.push(Lane {
                items,
                ghost: None,
                running,
                waiting,
                path: Some(rows[j].path.clone()),
            });
            j = end;
        } else {
            j += 1;
        }
    }
    (
        Fork {
            path: row.path.clone(),
            kind: ForkKind::Parallel,
            source_status: row.status.kind,
            lanes,
        },
        j,
    )
}

/// A loop's own lane count -- one lane per *pass*, never per
/// concurrency slot (DESIGN.md §2.3 reads "one lane per slot
/// (`max_concurrency` or the pass count when unbounded)", but the
/// frames draw a lane per pass throughout, and the folded band's own
/// `● n run · m wait` reading only makes sense that way: a lane that
/// *waits* is a pass that hasn't started, never an idle concurrency
/// slot). The loop's own known total pass count wins once it has one
/// -- from `progress.total` once there's been an event at all, or
/// (DESIGN.md's own "Starting" state, before any event) from a named
/// `each` loop's own input, the same resolution `pass_each_value`
/// itself reads. Failing both (an unbounded loop still running, with
/// nothing resolved yet either), however many passes are actually
/// observed so far -- there is no later pass to preview ahead of
/// time either way.
fn loop_lane_count(
    path: &str,
    progress: Option<LoopProgress>,
    observed: u64,
    ctx: &Ctx<'_>,
) -> u64 {
    // A `while` loop's own `progress.total` is its `max_iterations`
    // bound, not a known pass count (issue #857): only an
    // `each` loop's own total previews lanes ahead of what has
    // actually been observed.
    let is_each =
        ctx.plan.loop_is_each(path) || ctx.flat.get(path).is_some_and(NodeMeta::is_each_loop);
    if !is_each {
        return observed;
    }
    if let Some(total) = progress.and_then(|p| p.total) {
        return total.max(observed);
    }
    if let Some(total) = ctx
        .state
        .and_then(|state| ctx.plan.resolve_each_len(path, state))
    {
        return total.max(observed);
    }
    observed
}

/// A pass's own `each.in` value (DESIGN.md §2.3's `cats`/`dogs`/
/// `birds`): resolved straight from the run's own input, so it is
/// known for a pass that has not even started yet, not only one
/// observed in `--events`.
pub(crate) fn pass_each_value(
    loop_path: &str,
    index: u64,
    plan: &PlanTree,
    state: Option<&Value>,
) -> Option<String> {
    let each_in_path = plan.match_path(loop_path).and_then(|m| {
        m.entries.iter().find_map(|e| match &e.kind {
            PlanEntryKind::Loop { each_in_path, .. } => each_in_path.clone(),
            _ => None,
        })
    })?;
    let pointer = format!("/{}", each_in_path.replace('.', "/"));
    state?
        .pointer(&pointer)?
        .as_array()?
        .get(index as usize)?
        .as_str()
        .map(str::to_string)
}

/// A loop's own body, read straight from the plan (never from any
/// observed pass): every leaf under `loop_path`'s own `iter_*`
/// placeholder, in declaration order, each standing in for
/// [`ahead_pass_lane`]'s own per-station mapping below (which reads
/// only a template station's `row_kind` and `path`, never its
/// headline or detail) -- used only once a loop hasn't produced a
/// single real pass yet, so [`build_loop_fork`] has no observed
/// lane of its own to shape the rest off instead.
fn loop_body_template(loop_path: &str, ctx: &Ctx<'_>) -> Vec<RailItem> {
    // `leaf_paths` keys every loop pass by the `iter_*` placeholder,
    // never a concrete index -- `loop_path` is concrete (a nested
    // loop inside another loop's own pass carries that outer pass's
    // own real `iter_N`), so the prefix built from it must normalize
    // every pass segment back to `iter_*` first, or it never matches
    // anything here and previews an empty lane.
    let normalized = crate::plan::normalize_pass_segments(loop_path);
    let prefix = format!("{normalized}.iter_*.");
    ctx.plan
        .leaf_paths()
        .iter()
        .filter_map(|p| p.strip_prefix(&prefix).map(|rest| (p, rest)))
        .map(|(p, rest)| {
            let path = format!("{loop_path}.iter_0.{rest}");
            // `match_path` resolves a real `iter_N` pass segment
            // through its own trie logic, never the literal `iter_*`
            // placeholder text `leaf_paths` itself uses -- resolved
            // against the concrete path just built above, not `p`.
            let row_kind = ctx
                .plan
                .match_path(&path)
                .and_then(|m| m.entries.first())
                .map(|e| RowKind::from_plan_entry(&e.kind))
                .unwrap_or(RowKind::Unknown);
            RailItem::Station(Station {
                path,
                selectable: false,
                is_edge: false,
                row_kind,
                status: StatusKind::Pending,
                name: step_label(p),
                headline: Headline::Blank,
                detail: Detail::Blank,
            })
        })
        .collect()
}

/// An ahead pass's own lane (DESIGN.md §2.3's folded loop example,
/// `birds` / `usual 155` / `sleep 1` / `queued`): shaped off
/// `template`, the first real pass's own stations, with every
/// prompt reading the pass's own label (standing in for tokens it
/// doesn't have yet) and every tool reading its own usual command,
/// both still queued.
fn ahead_pass_lane(template: &[RailItem], loop_path: &str, index: u64, ctx: &Ctx<'_>) -> Lane {
    let items = template
        .iter()
        .map(|item| ahead_template_item(item, loop_path, index, ctx))
        .collect();
    Lane {
        items,
        ghost: None,
        running: false,
        waiting: true,
        // The real path this pass will have once it starts (never
        // the synthetic `iter_ahead_{index}` its own stations use),
        // so a future selection of it -- or `flow_lane_window`'s own
        // prefix match -- resolves the same way a real pass's lane
        // already does.
        path: Some(format!("{loop_path}.iter_{index}")),
    }
}

/// A template item's own ahead counterpart: a station reads pending
/// with no tokens yet, its prompt/tool headline standing in for one
/// it doesn't have (the same shape `ahead_pass_lane` always drew for
/// a plain station); a nested fork (an unnamed `if` inside the
/// loop's own body, a nested loop, a parallel `dynamic` inside a
/// pass) keeps its own shape -- kind and lane count -- but maps
/// every one of its own lanes through this same function, rather
/// than keeping pass 0's real, already-finished fork verbatim: an
/// ahead pass that has not run yet must never show a real ✓ Done
/// status or real tokens copied from the pass this lane is only
/// templated on.
fn ahead_template_item(item: &RailItem, loop_path: &str, index: u64, ctx: &Ctx<'_>) -> RailItem {
    match item {
        RailItem::Station(s) => {
            // A loop usually has more passes than slots, so the
            // template's own path is always the first real pass's
            // own (`iter_0`) -- but the history this own slot
            // actually keeps is per *position*, not per pass, so an
            // ahead lane further along reads its own slot's own
            // history, not `iter_0`'s.
            let slot_path = with_iter_index(&s.path, index);
            let (headline, detail) = match s.row_kind {
                RowKind::Prompt => (
                    Headline::PassLabel(
                        pass_each_value(loop_path, index, ctx.plan, ctx.state)
                            .unwrap_or_else(|| format!("pass {}", index + 1)),
                    ),
                    Detail::UsualTokens(usual_tokens(&slot_path, ctx)),
                ),
                RowKind::Tool => (
                    Headline::QueuedCommand(command_text(&s.path, ctx)),
                    Detail::Queued,
                ),
                _ => (Headline::Blank, Detail::Blank),
            };
            // An unnamed `if`'s own synthetic station (`row_kind`
            // `If`, `s.path` ending in `__if`/`__if_1`) has no plan
            // step of its own to name it by: `step_label` would read
            // the synthetic path's own last segment (`__if`), never
            // the condition `build_unnamed_decision` already wrote
            // to `s.name` (the same text the live station shows) --
            // carried over here verbatim instead, so an ahead pass's
            // pending decision reads `if <condition…>` too.
            let name = if s.row_kind == RowKind::If {
                s.name.clone()
            } else {
                step_label(&s.path)
            };
            RailItem::Station(Station {
                path: format!("{loop_path}.iter_ahead_{index}.{}", step_label(&s.path)),
                selectable: false,
                is_edge: false,
                row_kind: s.row_kind,
                status: StatusKind::Pending,
                name,
                headline,
                detail,
            })
        }
        RailItem::Fork(f) => {
            let lanes = f
                .lanes
                .iter()
                .map(|lane| Lane {
                    items: lane
                        .items
                        .iter()
                        .map(|it| ahead_template_item(it, loop_path, index, ctx))
                        .collect(),
                    ghost: lane.ghost.clone(),
                    running: false,
                    waiting: true,
                    path: lane.path.as_deref().map(|p| ahead_fork_path(p, index)),
                })
                .collect();
            RailItem::Fork(Fork {
                path: ahead_fork_path(&f.path, index),
                kind: f.kind,
                source_status: StatusKind::Pending,
                lanes,
            })
        }
    }
}

/// Rewrites a template fork's own path the same way a template
/// station's is (`ahead_template_item`'s own `iter_ahead_{index}`),
/// so two ahead passes' own forks never collide on the same
/// `app.flow_lanes_open` fold state or `find_station` lookup --
/// falls back to a trailing suffix on the rare path with no
/// `iter_<N>` segment of its own to replace at all.
fn ahead_fork_path(fork_path: &str, index: u64) -> String {
    let mut replaced = false;
    let rewritten: String = fork_path
        .split('.')
        .map(|part| {
            if !replaced
                && part
                    .strip_prefix("iter_")
                    .is_some_and(|n| n.parse::<u64>().is_ok())
            {
                replaced = true;
                format!("iter_ahead_{index}")
            } else {
                part.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join(".");
    if replaced {
        rewritten
    } else {
        format!("{rewritten}.iter_ahead_{index}")
    }
}

/// Swaps a template station's own `iter_0` segment for whichever
/// ahead slot it's standing in for (DESIGN.md §2.3's own `birds`
/// example: `usual 155`, iter_2's own history, not iter_0's).
fn with_iter_index(path: &str, index: u64) -> String {
    // The *innermost* (last) `iter_N` segment is this loop's own --
    // a nested loop's own ahead lane previously rewrote the first
    // one instead, which for a loop inside another loop's own pass
    // is the *outer* pass's index, reading the wrong history slot
    // entirely (and leaving the inner index, the one this call is
    // actually about, untouched).
    let mut parts: Vec<String> = path.split('.').map(str::to_string).collect();
    if let Some(pos) = parts.iter().rposition(|part| {
        part.strip_prefix("iter_")
            .is_some_and(|n| n.parse::<u64>().is_ok())
    }) {
        parts[pos] = format!("iter_{index}");
    }
    parts.join(".")
}

/// A pass's own finished prompt reads the pass's own label standing
/// in for the deviation DESIGN.md §2.3's own frame has no room left
/// for (`cats 130 t`, never `130 t +6%`) -- the first prompt only,
/// since a pass with more than one never shows the label twice.
fn label_first_prompt(items: &mut [RailItem], label: &str) {
    for item in items.iter_mut() {
        if let RailItem::Station(s) = item {
            if let Headline::Tokens { total, .. } = s.headline {
                s.headline = Headline::PassTokens {
                    label: label.to_string(),
                    total,
                };
                return;
            }
        }
    }
}

/// Whether `candidate` is one of `loop_path`'s own passes -- by its
/// own path shape (`loop_path.iter_<digits>`), never by its own
/// `RowKind`: a loop whose body is a single container op (an `if`,
/// another loop, a `dynamic`) places that op's own entry directly at
/// the pass's own path, with no separate `Pass`-kind row of its own
/// at all to tell the pass boundary apart from its own body by kind
/// alone. The loop's own un-pass-resolved template row
/// (`loop_path.iter_*`, DESIGN.md's own placeholder) never matches:
/// `*` isn't a digit.
pub fn is_pass_path(candidate: &str, loop_path: &str) -> bool {
    candidate
        .strip_prefix(loop_path)
        .and_then(|rest| rest.strip_prefix(".iter_"))
        .is_some_and(|digits| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
}

/// Whether `path` is a loop pass's own path: its last segment is
/// `iter_<digits>`. A pass row's *kind* is not reliable for this --
/// when a pass's body is a single unnamed `if` (or any op without a
/// path of its own), the renderer parks that op's own entry at the
/// pass's path, so the pass row carries the op's kind and status.
/// The template row `loop.iter_*` never matches (`*` is no digit).
pub fn is_pass_row_path(path: &str) -> bool {
    path.rsplit_once('.')
        .and_then(|(_, last)| last.strip_prefix("iter_"))
        .is_some_and(|digits| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
}

fn lane_has_status(items: &[RailItem], pred: &dyn Fn(StatusKind) -> bool) -> bool {
    items.iter().any(|it| match it {
        RailItem::Station(s) => pred(s.status),
        RailItem::Fork(f) => f.lanes.iter().any(|l| lane_has_status(&l.items, pred)),
    })
}

/// Caps each fork's running lanes at the loop's own dispatch bound
/// (`max_concurrency`, else the branch count), the same way the
/// Tape's slots rule reads `2 of 2 Slots Busy · 4 Pass Queued`: an
/// engine lists every dispatched pass as running-or-queued before a
/// slot is free for it, so without the cap a six-pass loop two wide
/// would read `● 6 run · 0 wait` the instant it starts. Lanes whose
/// stations are definitely running keep their place first; the
/// remaining live lanes fill the bound in order; every live lane past
/// it waits. Forks without a known bound are left as built.
pub fn cap_running_lanes(items: &mut [RailItem], bound_for: &dyn Fn(&str) -> Option<u64>) {
    for it in items.iter_mut() {
        if let RailItem::Fork(fork) = it {
            if let Some(bound) = bound_for(&fork.path) {
                let definite = |items: &[RailItem]| {
                    lane_has_status(items, &|k| {
                        matches!(k, StatusKind::Running | StatusKind::LikelyRunning)
                    })
                };
                let mut running = fork
                    .lanes
                    .iter()
                    .filter(|l| l.running && definite(&l.items))
                    .count() as u64;
                for lane in fork.lanes.iter_mut() {
                    if !lane.running || definite(&lane.items) {
                        continue;
                    }
                    if running < bound {
                        running += 1;
                    } else {
                        lane.running = false;
                        lane.waiting = true;
                    }
                }
            }
            for lane in fork.lanes.iter_mut() {
                cap_running_lanes(&mut lane.items, bound_for);
            }
        }
    }
}

fn build_loop_fork(rows: &[Row], i: usize, ctx: &Ctx<'_>) -> (Fork, usize) {
    let row = &rows[i];
    let depth = row.depth;
    let mut lanes = Vec::new();
    let mut j = i + 1;
    let mut observed = 0u64;
    while j < rows.len() && rows[j].depth > depth {
        if rows[j].depth == depth + 1 && is_pass_path(&rows[j].path, &row.path) {
            let (mut items, next) = build_level(rows, j + 1, depth + 2, &rows[j].path, ctx);
            let running = items.iter().any(
                |it| matches!(it, RailItem::Station(s) if edge_style(s.status) == EdgeStyle::Live),
            );
            if let Some(label) = pass_each_value(&row.path, observed, ctx.plan, ctx.state) {
                label_first_prompt(&mut items, &label);
            }
            lanes.push(Lane {
                items,
                ghost: None,
                running,
                waiting: false,
                path: Some(rows[j].path.clone()),
            });
            observed += 1;
            j = next;
        } else {
            j += 1;
        }
    }
    let lane_count = loop_lane_count(&row.path, row.loop_progress, observed, ctx);
    let template: Vec<RailItem> = match lanes.first() {
        Some(first) => first.items.clone(),
        None => loop_body_template(&row.path, ctx),
    };
    let mut index = observed;
    while index < lane_count {
        lanes.push(ahead_pass_lane(&template, &row.path, index, ctx));
        index += 1;
    }
    (
        Fork {
            path: row.path.clone(),
            kind: ForkKind::Loop,
            source_status: row.status.kind,
            lanes,
        },
        j,
    )
}

/// `Start` stands for the run itself, under the root's own path
/// `prime` (issue #908): `←` from the first station of the run's own
/// level reaches it, and the Selected pane shows the run's own pane.
/// `End` keeps the empty path, which no `←→` list ever holds.
fn start_station(header: &Header, zone: &dyn crate::format::ClockZone) -> Station {
    let clock = header
        .run_start_ts
        .as_deref()
        .and_then(|ts| crate::format::format_clock_time(ts, zone));
    Station {
        path: "prime".to_string(),
        selectable: true,
        is_edge: true,
        row_kind: RowKind::Root,
        status: StatusKind::Done,
        name: "Start".to_string(),
        headline: clock.map(Headline::Clock).unwrap_or(Headline::Blank),
        detail: Detail::Engine(header.engine.clone()),
    }
}

fn end_station(header: &Header) -> Station {
    let status = match header.status {
        crate::model::RunStatus::Ok => StatusKind::Done,
        crate::model::RunStatus::Failed | crate::model::RunStatus::Aborted => StatusKind::Failed,
        crate::model::RunStatus::Cancelled => StatusKind::Cancelled,
        crate::model::RunStatus::Running => StatusKind::Pending,
    };
    Station {
        path: String::new(),
        selectable: true,
        is_edge: true,
        row_kind: RowKind::Root,
        status,
        name: "End".to_string(),
        headline: Headline::Blank,
        detail: Detail::Blank,
    }
}

/// Builds the Flow screen's own rail (issue #691): `rows[0]` is
/// always the document root (`render::build`'s own convention); its
/// children, in plan order, become the rail's own items. `rows` is
/// always the unfolded tree -- the tree screen's own breadcrumb and
/// quick-steps folding ([`crate::fold`]) never applies here (a
/// single-step loop pass losing its own `Pass` row to a breadcrumb
/// would make [`build_loop_fork`] below find no passes at all);
/// callers pass [`crate::render::RenderState::unfolded_rows`], never
/// `rows`.
#[allow(clippy::too_many_arguments)]
pub fn build_rail(
    rows: &[Row],
    flat: &BTreeMap<String, NodeMeta>,
    plan: &PlanTree,
    header: &Header,
    state: Option<&Value>,
    zone: &dyn crate::format::ClockZone,
    model: &crate::model::RunModel,
    now: &str,
) -> Rail {
    let ctx = Ctx {
        flat,
        plan,
        unfolded_rows: rows,
        header,
        state,
        model,
        now,
    };
    let mut items = vec![RailItem::Station(start_station(header, zone))];
    if let Some(root) = rows.first() {
        let (children, _) = build_level(rows, 1, root.depth + 1, &root.path, &ctx);
        items.extend(children);
    }
    items.push(RailItem::Station(end_station(header)));
    Rail { items }
}

pub const STATION_WIDTH: usize = 10;
pub const NORMAL_CONNECTOR: usize = 3;
pub const FOLD_BAND_WIDTH: usize = 16;
/// The fork's own left lead-in, `"─┬─ "` (DESIGN.md §2.3's rail).
pub const FORK_LEAD: usize = 4;
/// The fork's own right lead-out on the top lane, `"─┴── "`.
pub const FORK_TAIL: usize = 5;

/// The total character width a rail item draws when every fork on
/// it is open, used to pad sibling lanes to the same width before
/// their own join (DESIGN.md §2.3) -- whether a given fork is
/// actually drawn open or folded into its own band is a display-time
/// decision (screen width, lane count, the `+`/`-` override), made by
/// the caller, never here.
/// Finds the station at `path`, anywhere on the rail (recursing
/// into every fork's own lanes) -- the only way to resolve an
/// unnamed decision's own synthetic `.__if` path, which has no row
/// of its own for anything else to look it up by.
pub fn find_station<'a>(items: &'a [RailItem], path: &str) -> Option<&'a Station> {
    for item in items {
        match item {
            RailItem::Station(s) if s.path == path => return Some(s),
            RailItem::Fork(fork) => {
                for lane in &fork.lanes {
                    if let Some(found) = find_station(&lane.items, path) {
                        return Some(found);
                    }
                }
            }
            _ => {}
        }
    }
    None
}

/// A `RailItem`'s own selectable path (issue #704 rule 3): a plain
/// station's own, or a fork's own host path (the decision, loop or
/// `dynamic` itself) -- never one of the fork's own lanes, which
/// `↑↓` alone (`App::flow_select_lane`) still reaches.
fn rail_item_path(item: &RailItem) -> Option<&str> {
    match item {
        RailItem::Station(s) if s.selectable => Some(s.path.as_str()),
        RailItem::Station(_) => None,
        RailItem::Fork(f) => Some(f.path.as_str()),
    }
}

/// `items`' own stations in plan order (issue #704 rule 3's "stations
/// in plan order along the selected lane"), a decision fork's own
/// taken lane inlined right after its own station -- a decision
/// never really forks the sequence the way a loop's passes or a
/// parallel `dynamic`'s children do (only one of its two lanes is
/// ever real), so `←→` flows straight through it; a loop's or a
/// `dynamic`'s own lanes stay their own separate zones, reached only
/// by `↑↓` first.
fn flatten_lane_stations(items: &[RailItem]) -> Vec<String> {
    let mut out = Vec::new();
    for item in items {
        // The End sentinel's own empty path (`end_station`) names
        // nothing for `enter`/the Selected pane to show, so it is
        // never a station `←→` can land on; Start's is the root's
        // own `prime` (`start_station`).
        if let Some(path) = rail_item_path(item).filter(|p| !p.is_empty()) {
            out.push(path.to_string());
        }
        if let RailItem::Fork(fork) = item {
            if fork.kind == ForkKind::Decision {
                if let Some(taken) = fork.lanes.iter().find(|l| l.ghost.is_none()) {
                    out.extend(flatten_lane_stations(&taken.items));
                }
            }
        }
    }
    // A folded loop/`dynamic` fork's own band sits right next to a
    // plain station sharing its own path (the fork's own host, the
    // band that actually draws its lanes) -- `←→` must step over
    // the pair as the one station it visually is, or landing on
    // either one's own index, found afresh by path every time
    // (`position`'s own "first match" rule), can never progress past
    // the other.
    out.dedup();
    out
}

/// The zone (the rail's own top level, or one specific loop/`dynamic`
/// lane) that owns `selected`, recursing through a decision fork's
/// own taken lane transparently (same reasoning as `flatten_lane_
/// stations`'s own inlining): a decision never terminates a zone
/// search on its own, only a loop's or a `dynamic`'s own lane does,
/// and only the one that actually holds `selected` -- `None` when
/// `selected` isn't inside any loop/`dynamic` lane in `items` at any
/// depth (the rail's own top level is `lane_stations`' own fallback
/// then, never something this returns itself).
fn deepest_fork_zone<'a>(
    items: &'a [RailItem],
    selected: &str,
) -> Option<(&'a str, &'a [RailItem])> {
    for item in items {
        let RailItem::Fork(fork) = item else { continue };
        if fork.kind == ForkKind::Decision {
            if let Some(taken) = fork.lanes.iter().find(|l| l.ghost.is_none()) {
                if let Some(found) = deepest_fork_zone(&taken.items, selected) {
                    return Some(found);
                }
            }
        } else {
            for lane in &fork.lanes {
                if !lane_owns(lane, selected) {
                    continue;
                }
                return Some(
                    deepest_fork_zone(&lane.items, selected)
                        .unwrap_or((fork.path.as_str(), &lane.items)),
                );
            }
        }
    }
    None
}

/// Whether `selected` is, or is nested under, one of `items`' own
/// flattened stations (a decision's taken lane already inlined) --
/// `flatten_lane_stations`' own membership test.
fn lane_contains(items: &[RailItem], selected: &str) -> bool {
    flatten_lane_stations(items)
        .iter()
        .any(|p| p == selected || selected.starts_with(&format!("{p}.")))
}

/// Whether `selected` is the lane's own path itself (a loop pass or
/// a parallel `dynamic`'s named child, selected directly by `↑↓`
/// before any station inside it is, `Lane::path`'s own doc), or is
/// owned by it per [`lane_contains`] -- `deepest_fork_zone`'s own
/// membership test, so landing on a pass path right after `↑↓`
/// still finds the lane `←→` must then walk.
fn lane_owns(lane: &Lane, selected: &str) -> bool {
    let on_lane_path = lane
        .path
        .as_deref()
        .is_some_and(|p| p == selected || selected.starts_with(&format!("{p}.")));
    on_lane_path || lane_contains(&lane.items, selected)
}

/// Issue #704 rule 3: the stations (plain, decision or fork-host) of
/// the lane that owns `selected_path`, in plan order -- the rail's
/// own top level with nothing selected, or with a selection the rail
/// doesn't (yet) contain at all (a path from another screen's own
/// selection history, say).
pub fn lane_stations(rail: &Rail, selected_path: Option<&str>) -> Vec<String> {
    let items = selected_path
        .and_then(|p| deepest_fork_zone(&rail.items, p))
        .map(|(_, items)| items)
        .unwrap_or(&rail.items);
    flatten_lane_stations(items)
}

/// Issue #704 rule 3: `←→` at a lane's own ends steps out of it --
/// `forward` (`→` past the lane's own last station) lands on the
/// fork host's own next station in the zone one level up (never
/// back inside the lane it just left); `!forward` (`←` before the
/// lane's own first) lands on the one before it there. Resolved
/// fresh from `selected` every call, so stepping out through nested
/// loops/`dynamic`s one level at a time, not recursively past more
/// than one, matches a single arrow press moving by exactly one
/// station. `None` with no enclosing fork at all (already at the
/// rail's own top level) or already at that outer zone's own end
/// too, so `App::flow_select_station` can tell "nothing left to step
/// out to" from "something to land on" and clamp only in the first
/// case.
pub fn step_out_of_lane(rail: &Rail, selected: &str, forward: bool) -> Option<String> {
    let (fork_path, _) = deepest_fork_zone(&rail.items, selected)?;
    let parent_items = deepest_fork_zone(&rail.items, fork_path)
        .map(|(_, items)| items)
        .unwrap_or(&rail.items);
    let parent_stations = flatten_lane_stations(parent_items);
    let idx = parent_stations.iter().position(|p| p == fork_path)?;
    let next = if forward {
        idx.checked_add(1)?
    } else {
        idx.checked_sub(1)?
    };
    parent_stations.get(next).cloned()
}

/// Every unnamed `if`'s own inferred decision anywhere on the rail
/// (recursing into every fork's own lanes), ready for the Story pane
/// (`crate::flow::build_story`'s own `inferred` parameter): the
/// taken branch's own first station gives the clock the decision
/// itself has none of its own (an unnamed `if` writes no node, and
/// so no `created_at`, of its own at all).
pub fn inferred_decisions(
    items: &[RailItem],
    flat: &BTreeMap<String, NodeMeta>,
) -> Vec<crate::flow::InferredDecision> {
    let mut out = Vec::new();
    for (i, item) in items.iter().enumerate() {
        if let RailItem::Station(s) = item {
            if s.row_kind == RowKind::If
                && s.path
                    .rsplit('.')
                    .next()
                    .is_some_and(|seg| seg.starts_with("__if"))
            {
                if let Headline::Branch(branch) = &s.headline {
                    let start_ts = match items.get(i + 1) {
                        Some(RailItem::Fork(fork)) => fork.lanes.first().and_then(|lane| {
                            lane.items.iter().find_map(|it| match it {
                                RailItem::Station(station) => {
                                    flat.get(&station.path).and_then(|n| n.created_at.clone())
                                }
                                _ => None,
                            })
                        }),
                        _ => None,
                    };
                    out.push(crate::flow::InferredDecision {
                        label: s.name.clone(),
                        branch: branch.clone(),
                        start_ts,
                    });
                }
            }
        }
        if let RailItem::Fork(fork) = item {
            for lane in &fork.lanes {
                out.extend(inferred_decisions(&lane.items, flat));
            }
        }
    }
    out
}

pub fn item_width(item: &RailItem) -> usize {
    match item {
        RailItem::Station(_) => STATION_WIDTH,
        RailItem::Fork(fork) => fork_width(fork),
    }
}

pub fn lane_width(items: &[RailItem]) -> usize {
    if items.is_empty() {
        return STATION_WIDTH;
    }
    items.iter().map(item_width).sum::<usize>() + NORMAL_CONNECTOR * (items.len() - 1)
}

/// `fork`'s own width fully open -- never folded, regardless of its
/// own lane count; see [`item_width`]'s own doc comment.
pub fn fork_width(fork: &Fork) -> usize {
    let max_lane = fork
        .lanes
        .iter()
        .map(|l| lane_width(&l.items))
        .max()
        .unwrap_or(STATION_WIDTH);
    FORK_LEAD + max_lane + FORK_TAIL
}

// --- The Flow rail's own level (issue #863) -----------------------
//
// Everything below draws one container's own steps at a time, at
// whatever level `oscilloscope_core::level::choose_level` chose --
// never the whole plan [`build_rail`] above still does, which stays
// exactly as it is for the All screen's own tiles. A container that
// isn't the chosen level is one station and nothing follows it,
// except a parallel section (a tree `dynamic`'s or tree loop's own
// branches or passes), which draws as a [`Band`] right after its own
// station, with whatever follows it on the plan's own main row
// continuing straight after the band closes -- the same place a
// decision's fork or a sequential loop's join already sits in the
// plain station sequence.

/// One item of the level's own rail: a plain station, a decision's
/// fork (built exactly as [`build_rail`]'s own `RowKind::If` case
/// already does, lanes and all), or a parallel section's own band.
#[derive(Debug, Clone, PartialEq)]
pub enum LevelItem {
    Station(Station),
    Fork(Fork),
    Band(Band),
}

/// A parallel section's own band (DESIGN.md §6.3g): one [`BandLane`]
/// per branch or pass, in the order a caller draws them (running
/// lanes first, then finished, then waiting -- [`build_level_rail`]
/// doesn't itself sort; a caller with limited rows still needs the
/// plan order within each group to decide which lanes scroll out of
/// view first, so sorting happens at display time, the same way
/// folding a fork into its own band already does).
#[derive(Debug, Clone, PartialEq)]
pub struct Band {
    pub path: String,
    pub source_status: StatusKind,
    pub lanes: Vec<BandLane>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct BandLane {
    pub path: String,
    pub name: String,
    pub status: StatusKind,
    pub progress: BandProgress,
}

/// A lane's own progress, in brief (DESIGN.md §6.3g: `⏳ tests
/// ⟳ suite 1 of 3`, `● lint ● scan 1.2s`): [`BandProgress::Active`]
/// is the lane's own deepest currently-live station, read the same
/// way a collapsed container's headline would be -- a loop reads as
/// its own breadcrumb segment (`suite 1 of 3`), anything else as its
/// own name and elapsed time (`scan 1.2s`).
#[derive(Debug, Clone, PartialEq)]
pub enum BandProgress {
    Active {
        kind: RowKind,
        status: StatusKind,
        /// The distinct inner station running inside the branch
        /// (`scan` inside `lint`). `None` when the branch's own row is
        /// the one running: a single-step branch has no inner station
        /// to name, and showing one would repeat the lane's own name,
        /// already drawn to its left.
        inner_station: Option<String>,
        /// The running station's own count (`1 of 3`) or elapsed time
        /// (`1.2s`), kept apart from `inner_station` so a narrow lane
        /// cuts the name and never the figure (issue #937).
        figure: String,
    },
    Finished {
        /// `None` when nothing under the lane has finished: it then
        /// shows no time at all (issue #944).
        duration_s: Option<f64>,
        tokens: Option<u64>,
    },
    Waiting,
}

/// The one function this module's own level support comes down to
/// (DESIGN.md §6.3g): `host`'s own direct children, as one station
/// per plain step, a decision's own full station and fork, or a
/// parallel section's own station and band -- the run's own root
/// additionally gets the `Start`/`End` markers ([`build_rail`]'s own
/// two), which an inner level never does.
#[allow(clippy::too_many_arguments)]
pub fn build_level_rail(
    rows: &[Row],
    flat: &BTreeMap<String, NodeMeta>,
    plan: &PlanTree,
    header: &Header,
    state: Option<&Value>,
    zone: &dyn crate::format::ClockZone,
    model: &crate::model::RunModel,
    now: &str,
    host: &str,
    expanded_quick_steps: &std::collections::BTreeSet<String>,
) -> Vec<LevelItem> {
    let ctx = Ctx {
        flat,
        plan,
        unfolded_rows: rows,
        header,
        state,
        model,
        now,
    };
    let Some(host_idx) = rows.iter().position(|r| r.path == host) else {
        return Vec::new();
    };
    let is_root = host_idx == 0;
    let mut items = Vec::new();
    if is_root {
        // DESIGN.md §6.3g's own frames: the run's own level keeps
        // `Start`'s own start clock and engine, exactly like
        // `build_rail`'s own Start/End for the All tiles' rail.
        items.push(LevelItem::Station(start_station(header, zone)));
    }
    // DESIGN.md: a parallel section that is a level of its own (a
    // container's own chain of single-child wrappers bottoms out at
    // one, [`crate::level::choose_level`]/[`crate::level::enter_
    // level`]'s own rule) has no children of its own to draw
    // as this level's own rail -- its rail is its own station and
    // its own band, exactly as it would draw sitting inside some
    // other level's rail instead ([`build_level_band`]).
    if crate::level::is_parallel_section(&rows[host_idx], plan) {
        let (band, _) = build_level_band(
            rows,
            host_idx,
            rows[host_idx].depth,
            &ctx,
            expanded_quick_steps,
        );
        items.extend(band);
    } else {
        items.extend(build_level_children(
            rows,
            host_idx + 1,
            rows[host_idx].depth + 1,
            host,
            &ctx,
            expanded_quick_steps,
        ));
    }
    if is_root {
        let mut end = end_station(header);
        end.headline = Headline::Blank;
        end.detail = Detail::Blank;
        items.push(LevelItem::Station(end));
    }
    items
}

/// `←→` on the Flow screen with follow off or the run ended: `items`'
/// own stations in plan order -- a decision fork's own taken lane
/// inlined right after its own station ([`flatten_lane_stations`],
/// unchanged from the whole-run rail's own rule), a parallel
/// section's own band skipped outright (`enter` on one of its lanes
/// reaches a level of its own instead; `↑↓` alone moves between the
/// band's own lanes, [`flow_level_band_lane_paths`]). Built fresh
/// from the level actually drawn ([`build_level_rail`]'s own
/// output), never the whole-run rail [`lane_stations`] still reads,
/// so `←→` can only ever land on a station the rail shows.
pub fn flow_level_stations(items: &[LevelItem]) -> Vec<String> {
    let mut out = Vec::new();
    for item in items {
        match item {
            LevelItem::Station(s) if s.selectable && !s.path.is_empty() => {
                out.push(s.path.clone());
            }
            LevelItem::Station(_) | LevelItem::Band(_) => {}
            LevelItem::Fork(fork) => {
                if let Some(taken) = fork.lanes.iter().find(|l| l.ghost.is_none()) {
                    out.extend(flatten_lane_stations(&taken.items));
                }
            }
        }
    }
    out.dedup();
    out
}

/// `↑↓`'s own counterpart: every band lane's own path at this same
/// level, in the order a caller draws them -- running lanes first,
/// then finished, then waiting, plan order within each group, the
/// same rank a host's own display-time sort of `band.lanes` uses,
/// so `↑↓` lands on the row actually above or below the one it
/// started on. The level can hold at most one parallel section's
/// own band today, but this reads every one `items` has, in case a
/// host ever draws more than one band of its own children side by
/// side.
pub fn flow_level_band_lane_paths(items: &[LevelItem]) -> Vec<String> {
    fn rank(lane: &BandLane) -> u8 {
        match lane.progress {
            BandProgress::Active { .. } => 0,
            BandProgress::Finished { .. } => 1,
            BandProgress::Waiting => 2,
        }
    }
    items
        .iter()
        .filter_map(|item| match item {
            LevelItem::Band(band) => Some(band),
            _ => None,
        })
        .flat_map(|band| {
            let mut lanes: Vec<&BandLane> = band.lanes.iter().collect();
            lanes.sort_by_key(|l| rank(l));
            lanes.into_iter().map(|l| l.path.clone())
        })
        .collect()
}

/// `rows[start..]`'s own run at `depth`, stopping at the first row
/// shallower than it, the same rule [`build_level`]'s own doc
/// comment gives for its own single-level walk -- unnamed if-
/// decisions get spliced in here from
/// [`PlanTree::unnamed_if_decisions`] exactly the way `build_level`
/// already does for the flat rail, before quick, finished tool steps
/// merge ([`merge_quick_level_steps`], which never merges one of
/// these decisions' own branch rows into a run with an unrelated
/// sibling, keeping every path this splicing matches on intact);
/// everything else dispatches one child at a time
/// ([`build_one_level_child`]).
fn build_level_children(
    rows: &[Row],
    start: usize,
    depth: usize,
    host: &str,
    ctx: &Ctx<'_>,
    expanded_quick_steps: &std::collections::BTreeSet<String>,
) -> Vec<LevelItem> {
    let mut end = start;
    while end < rows.len() && rows[end].depth >= depth {
        end += 1;
    }
    let unnamed: Vec<UnnamedIfDecision> = unnamed_if_decisions_at(host, ctx.plan);
    let mut protected: std::collections::BTreeSet<&str> = std::collections::BTreeSet::new();
    for d in &unnamed {
        protected.extend(d.then_paths.iter().map(String::as_str));
        protected.extend(d.else_paths.iter().map(String::as_str));
    }
    let merged =
        merge_quick_level_steps(&rows[start..end], depth, &protected, expanded_quick_steps);

    let mut unnamed_emitted = vec![false; unnamed.len()];
    let mut hidden: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    let mut items = Vec::new();
    let mut i = 0;
    while i < merged.len() {
        if merged[i].depth > depth {
            i += 1;
            continue;
        }
        let row = &merged[i];
        if hidden.contains(&row.path) {
            i += 1;
            while i < merged.len() && merged[i].depth > depth {
                i += 1;
            }
            continue;
        }

        // A decision with no evidence of its own still has a real
        // plan position, proven by the first later sibling's own row
        // to appear -- spliced in right here, ahead of that row.
        while let Some(k) = (0..unnamed.len()).find(|&k| {
            !unnamed_emitted[k]
                && unnamed[k].later_siblings.iter().any(|p| p == &row.path)
                && !any_branch_started(ctx.unfolded_rows, &unnamed[k].then_paths)
                && !any_branch_started(ctx.unfolded_rows, &unnamed[k].else_paths)
        }) {
            unnamed_emitted[k] = true;
            let (station, fork, _, hide) =
                build_unnamed_decision(&unnamed[k], &merged, i, depth, k, ctx);
            items.push(LevelItem::Station(station));
            items.push(LevelItem::Fork(fork));
            hidden.extend(hide);
            hidden.extend(unnamed[k].then_paths.iter().cloned());
            hidden.extend(unnamed[k].else_paths.iter().cloned());
            let branch_paths: Vec<&String> = unnamed[k]
                .then_paths
                .iter()
                .chain(unnamed[k].else_paths.iter())
                .collect();
            for j in 0..unnamed.len() {
                if unnamed_emitted[j] {
                    continue;
                }
                let own_paths: Vec<&String> = unnamed[j]
                    .then_paths
                    .iter()
                    .chain(unnamed[j].else_paths.iter())
                    .collect();
                if !own_paths.is_empty() && own_paths.iter().all(|p| branch_paths.contains(p)) {
                    unnamed_emitted[j] = true;
                }
            }
        }

        if let Some(pos) = (0..unnamed.len()).find(|&k| {
            !unnamed_emitted[k]
                && unnamed[k]
                    .then_paths
                    .iter()
                    .chain(unnamed[k].else_paths.iter())
                    .any(|p| p == &row.path)
        }) {
            unnamed_emitted[pos] = true;
            let (station, fork, consumed, hide) =
                build_unnamed_decision(&unnamed[pos], &merged, i, depth, pos, ctx);
            items.push(LevelItem::Station(station));
            items.push(LevelItem::Fork(fork));
            hidden.extend(hide);
            i += consumed;
            continue;
        }

        let (built, next) = build_one_level_child(&merged, i, depth, ctx, expanded_quick_steps);
        items.extend(built);
        i = next;
    }

    // A decision no row ever triggered -- neither its own branches
    // nor any later sibling of its own ever started -- has nothing
    // left at this level to prove it comes before, so it draws last,
    // still pending (`build_level`'s own trailing fallback).
    for (k, decision) in unnamed.iter().enumerate() {
        if unnamed_emitted[k] {
            continue;
        }
        let (station, fork, _, _) =
            build_unnamed_decision(decision, &merged, merged.len(), depth, k, ctx);
        items.push(LevelItem::Station(station));
        items.push(LevelItem::Fork(fork));
    }

    items.extend(build_level_ahead_children(&rows[start..end], depth, ctx));
    items
}

/// A step of the level that has no row of its own yet (DESIGN.md
/// §6.3g) -- this level's own children end once `rows` does, but the
/// plan may still name later ones [`PlanTree::later_siblings`] never
/// dispatched yet, each drawn the same ahead station an already-
/// observed `Pending` row already draws (`plain_station`).
fn build_level_ahead_children(rows: &[Row], depth: usize, ctx: &Ctx<'_>) -> Vec<LevelItem> {
    let own: Vec<&Row> = rows.iter().filter(|r| r.depth == depth).collect();
    let Some(last) = own.last() else {
        return Vec::new();
    };
    let Some((host, _)) = last.path.rsplit_once('.') else {
        return Vec::new();
    };
    let template = crate::plan::normalize_pass_segments(last.path.as_str());
    let names: Vec<String> = ctx
        .plan
        .later_siblings(&template)
        .iter()
        .map(|templated| {
            templated
                .rsplit('.')
                .next()
                .unwrap_or(templated)
                .to_string()
        })
        .collect();
    if !names.is_empty() {
        return names
            .into_iter()
            .map(|name| {
                let path = format!("{host}.{name}");
                let kind = crate::render::row_kind_for(&path, ctx.plan, ctx.flat);
                LevelItem::Station(plain_station(&ahead_row(path, depth, name, kind), ctx))
            })
            .collect();
    }
    // The plan has no knowledge of this host's own children at all (a
    // `use: inline:` child's own loop body, DESIGN.md's own
    // "discovered from observations alone" gap) -- when the host is
    // itself a loop pass, a *sibling* pass of the same loop that has
    // already observed more of its own body stands in for the plan
    // instead, the same way `missing_loop_pass_rows` already borrows a
    // sibling pass's own shape elsewhere. `plain_station` reads the
    // sibling's own real path (the only one with a state node at all,
    // so the only one `command_text` can read a real command off of)
    // for everything but its own identity, which is `host`'s.
    sibling_pass_ahead_rows(host, depth, own.len(), ctx)
        .into_iter()
        .map(|(real_path, row)| {
            let mut station = plain_station(&row, ctx);
            station.path = real_path;
            LevelItem::Station(station)
        })
        .collect()
}

fn ahead_row(path: String, depth: usize, label: String, kind: RowKind) -> Row {
    Row {
        path,
        depth,
        label,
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
    }
}

/// [`build_level_ahead_children`]'s own fallback for a host the plan
/// has no static shape for at all: `host`'s own later siblings,
/// borrowed from whichever sibling pass of the same loop
/// (`host`'s own parent, minus its trailing `iter_N`) has observed
/// the most children of its own at `depth` -- the run's own earlier
/// pass stands in for the declared body no `PlanTree` entry exists
/// for. `already` is how many of that shape `host` has already
/// contributed itself; nothing when no sibling knows more than that,
/// including when `host` isn't a loop pass at all.
fn sibling_pass_ahead_rows(
    host: &str,
    depth: usize,
    already: usize,
    ctx: &Ctx<'_>,
) -> Vec<(String, Row)> {
    let Some((loop_path, pass_seg)) = host.rsplit_once('.') else {
        return Vec::new();
    };
    if crate::render::pass_index(pass_seg).is_none() {
        return Vec::new();
    }
    let prefix = format!("{loop_path}.");
    let mut best: Vec<&Row> = Vec::new();
    let mut i = 0;
    while i < ctx.unfolded_rows.len() {
        let row = &ctx.unfolded_rows[i];
        if row.depth == depth
            && row.path != host
            && row.path.starts_with(&prefix)
            && row.path[prefix.len()..]
                .split_once('.')
                .is_some_and(|(pass, _)| crate::render::pass_index(pass).is_some())
        {
            let pass_prefix = format!(
                "{loop_path}.{}",
                row.path[prefix.len()..].split_once('.').unwrap().0
            );
            let mut siblings = vec![row];
            let mut j = i + 1;
            while j < ctx.unfolded_rows.len()
                && ctx.unfolded_rows[j].depth == depth
                && ctx.unfolded_rows[j]
                    .path
                    .starts_with(&format!("{pass_prefix}."))
            {
                siblings.push(&ctx.unfolded_rows[j]);
                j += 1;
            }
            if siblings.len() > best.len() {
                best = siblings;
            }
            i = j;
        } else {
            i += 1;
        }
    }
    if best.len() <= already {
        return Vec::new();
    }
    best[already..]
        .iter()
        .map(|row| {
            let name = row.path.rsplit('.').next().unwrap_or(&row.path);
            let real_path = format!("{host}.{name}");
            (
                real_path,
                ahead_row(row.path.clone(), depth, name.to_string(), row.kind),
            )
        })
        .collect()
}

/// Two or more consecutive, finished, quick siblings (issue #613's
/// own [`crate::fold::is_quick_step`]) merge into one station with a
/// count (`✓ setup ·3`), the first one's own glyph and a summed
/// duration standing in for the whole run -- never a step with
/// children (a quick step never has any) or any other container, so
/// this is always safe to run before the main per-child walk below
/// without disturbing a later container's own subtree. `protected`
/// (an unnamed `if`'s own branch paths at this same host, issue
/// #863) never merges, even when quick: `build_level_children`'s
/// own decision splicing matches these rows by their exact path
/// afterwards, which a merge would have already erased. A run whose
/// first step's own path is in `expanded_quick_steps` (`enter`'s own
/// "open in place", the Tape's own [`crate::fold::merge_quick_steps`]
/// rule) is left exactly as it was, drawn as its own stations
/// instead.
fn merge_quick_level_steps(
    rows: &[Row],
    depth: usize,
    protected: &std::collections::BTreeSet<&str>,
    expanded_quick_steps: &std::collections::BTreeSet<String>,
) -> Vec<Row> {
    let mut out = Vec::with_capacity(rows.len());
    let mut i = 0;
    while i < rows.len() {
        if rows[i].depth == depth
            && crate::fold::is_quick_step(&rows[i])
            && !protected.contains(rows[i].path.as_str())
        {
            let mut j = i + 1;
            while j < rows.len()
                && rows[j].depth == depth
                && crate::fold::is_quick_step(&rows[j])
                && !protected.contains(rows[j].path.as_str())
            {
                j += 1;
            }
            if j - i >= 2 {
                if expanded_quick_steps.contains(&rows[i].path) {
                    out.extend(rows[i..j].iter().cloned());
                } else {
                    let run = &rows[i..j];
                    let total: f64 = run.iter().filter_map(|r| r.duration_s).sum();
                    let mut merged = run[0].clone();
                    merged.label = format!("{} ·{}", run[0].label, run.len());
                    merged.duration_s = Some(total);
                    out.push(merged);
                }
                i = j;
                continue;
            }
        }
        out.push(rows[i].clone());
        i += 1;
    }
    out
}

/// Whether `path` names the first of a run [`merge_quick_level_steps`]
/// would merge at `level`'s own rail, were it not already in
/// `expanded_quick_steps` -- `enter`'s own question, asked straight
/// off `rows` ahead of drawing, the same run of depth-level siblings
/// `build_level_children` walks, with the same unnamed-`if` paths
/// left out of it.
pub fn flow_level_quick_group(rows: &[Row], plan: &PlanTree, level: &str, path: &str) -> bool {
    let Some(host_idx) = rows.iter().position(|r| r.path == level) else {
        return false;
    };
    // `build_level_band` draws a parallel section's own lanes as
    // `BandLane`s, one per lane, never through `merge_quick_level_
    // steps`'s run-of-siblings merge -- a finished lane never merges
    // into one quick-steps row, however quick it finished, so this
    // must agree rather than arm `App::flow_quick_open_target` for a
    // group the band never actually draws merged.
    if crate::level::is_parallel_section(&rows[host_idx], plan) {
        return false;
    }
    let depth = rows[host_idx].depth + 1;
    let unnamed = unnamed_if_decisions_at(level, plan);
    let mut protected: std::collections::BTreeSet<&str> = std::collections::BTreeSet::new();
    for d in &unnamed {
        protected.extend(d.then_paths.iter().map(String::as_str));
        protected.extend(d.else_paths.iter().map(String::as_str));
    }
    let siblings: Vec<&Row> = rows[host_idx + 1..]
        .iter()
        .take_while(|r| r.depth >= depth)
        .filter(|r| r.depth == depth)
        .collect();
    let mut i = 0;
    while i < siblings.len() {
        if crate::fold::is_quick_step(siblings[i]) && !protected.contains(siblings[i].path.as_str())
        {
            let mut j = i + 1;
            while j < siblings.len()
                && crate::fold::is_quick_step(siblings[j])
                && !protected.contains(siblings[j].path.as_str())
            {
                j += 1;
            }
            if j - i >= 2 && siblings[i].path == path {
                return true;
            }
            i = j;
        } else {
            i += 1;
        }
    }
    false
}

fn skip_level_subtree(rows: &[Row], i: usize, depth: usize) -> usize {
    let mut j = i + 1;
    while j < rows.len() && rows[j].depth > depth {
        j += 1;
    }
    j
}

/// `rows[i]`'s own single-child chain, followed all the way down
/// (`crate::level::enter_level`'s own walk, read as a plain
/// recursion here): `Some` of whatever it bottoms out at once that
/// is a parallel section, `None` once it reaches a plain leaf or
/// siblings of its own instead -- `rows[i]` itself is never checked
/// for being a parallel section (the caller already knows it isn't
/// one, or it would have drawn its own band directly), but a
/// sequential loop never floors through, at the top of the chain or
/// partway down it: a loop stays one station on its parent's rail
/// even when its single pass bottoms out at a parallel section.
///
/// Walks only `rows[i + 1..]` while still inside `rows[i]`'s own
/// subtree, never the whole rail, and allocates nothing: a second
/// row at the child depth ends the scan on the spot, so a wide
/// level costs no more than its own rows.
fn single_child_parallel_floor<'a>(rows: &'a [Row], i: usize, ctx: &Ctx<'_>) -> Option<&'a Row> {
    let row = &rows[i];
    if row.kind == RowKind::Loop || !row.has_children {
        return None;
    }
    let depth = row.depth;
    let mut only: Option<usize> = None;
    let mut j = i + 1;
    while j < rows.len() && rows[j].depth > depth {
        if rows[j].depth == depth + 1 {
            if only.is_some() {
                return None;
            }
            only = Some(j);
        }
        j += 1;
    }
    let only = only?;
    if crate::level::is_parallel_section(&rows[only], ctx.plan) {
        return Some(&rows[only]);
    }
    rows[only]
        .has_children
        .then(|| single_child_parallel_floor(rows, only, ctx))
        .flatten()
}

/// One of `host`'s own direct children, at `depth` -- a decision's
/// station and fork (unchanged from [`build_rail`]'s own walk), a
/// parallel section's own station and band ([`build_level_band`]),
/// or, for anything else, one collapsed station standing in for its
/// own whole subtree, which this never looks inside of.
fn build_one_level_child(
    rows: &[Row],
    i: usize,
    depth: usize,
    ctx: &Ctx<'_>,
    expanded_quick_steps: &std::collections::BTreeSet<String>,
) -> (Vec<LevelItem>, usize) {
    let row = &rows[i];
    // DESIGN.md: chasing through `row`'s own chain of single-child
    // wrappers (never a level of its own, `crate::level::enter_
    // level`'s own doc) can bottom out at a parallel section
    // instead of a plain leaf -- drawn here, in `row`'s own place,
    // exactly as it would if it sat directly at this depth itself.
    // Never for a decision (its own fork is never a chain of single
    // children to begin with) or for `row` itself already being the
    // parallel section (the guarded arm below draws that directly).
    if row.kind != RowKind::If && !crate::level::is_parallel_section(row, ctx.plan) {
        if let Some(floor) = single_child_parallel_floor(rows, i, ctx) {
            let next = skip_level_subtree(rows, i, depth);
            let floor_idx = rows.iter().position(|r| r.path == floor.path).unwrap();
            let (band, _) =
                build_level_band(rows, floor_idx, floor.depth, ctx, expanded_quick_steps);
            return (band, next);
        }
    }
    match row.kind {
        RowKind::If => {
            let (fork, next) = build_decision_fork(rows, i, ctx);
            (
                vec![
                    LevelItem::Station(decision_station(row, ctx)),
                    LevelItem::Fork(fork),
                ],
                next,
            )
        }
        RowKind::Loop | RowKind::Dynamic | RowKind::TryFinally
            if crate::level::is_parallel_section(row, ctx.plan) =>
        {
            build_level_band(rows, i, depth, ctx, expanded_quick_steps)
        }
        RowKind::Loop => {
            let next = skip_level_subtree(rows, i, depth);
            (
                vec![LevelItem::Station(collapsed_loop_station(row, ctx))],
                next,
            )
        }
        RowKind::Use | RowKind::TryFinally | RowKind::Dynamic => {
            let next = skip_level_subtree(rows, i, depth);
            let station = if row.has_children || edge_style(row.status.kind) == EdgeStyle::Past {
                plain_station(row, ctx)
            } else {
                container_ahead_station(row, ctx)
            };
            (vec![LevelItem::Station(station)], next)
        }
        _ => {
            let next = skip_level_subtree(rows, i, depth);
            (vec![LevelItem::Station(plain_station(row, ctx))], next)
        }
    }
}

/// A sequential loop's own collapsed station (DESIGN.md §6.3g): its
/// own name, which pass it's on while it runs (`2 of 3`, `2 of ≤6`,
/// [`loop_level_progress_text`]) or how many it ran once it has
/// ended (`3 passes`), and its tokens on a third row when it has
/// any. A loop with no progress at all yet and still pending reads
/// exactly like any other not-yet-started container
/// ([`container_ahead_station`]).
fn collapsed_loop_station(row: &Row, ctx: &Ctx<'_>) -> Station {
    if row.loop_progress.is_none() && row.status.kind == StatusKind::Pending {
        return container_ahead_station(row, ctx);
    }
    let tokens = row_tokens(&row.path, ctx.flat, ctx.model);
    // DESIGN.md §6.3g: the loop glyph is the running `⟳` the
    // breadcrumb above already echoes -- once the loop itself has
    // ended, its own station reads done/failed like any other
    // (`✓`/`✗`), the pass count carrying the "this was a loop" news
    // instead, on the row below.
    let row_kind = if edge_style(row.status.kind) == EdgeStyle::Live {
        RowKind::Loop
    } else {
        RowKind::Unknown
    };
    Station {
        path: row.path.clone(),
        selectable: true,
        is_edge: false,
        row_kind,
        status: row.status.kind,
        name: row.label.clone(),
        headline: Headline::Text(loop_level_progress_text(row, ctx)),
        detail: tokens.map(Detail::Tokens).unwrap_or(Detail::Blank),
    }
}

/// [`collapsed_loop_station`]'s own count text, and
/// [`band_lane_progress`]'s for a lane whose own live station is a
/// loop (there read by [`crate::level::loop_progress_count_text`],
/// apart from the loop's own label) -- while running, the
/// same `current of total`/`current of ≤bound` form the breadcrumb
/// above the rail already reads; once ended, how many passes it ran
/// in total, never the breadcrumb's own `current of total` (which
/// would double-count the last one).
fn loop_level_progress_text(row: &Row, ctx: &Ctx<'_>) -> String {
    let progress = row.loop_progress.unwrap_or(LoopProgress {
        done: 0,
        total: None,
        eta_s: None,
    });
    let node = ctx.flat.get(&row.path);
    let is_each = ctx.plan.loop_is_each(&row.path) || node.is_some_and(NodeMeta::is_each_loop);
    if edge_style(row.status.kind) != EdgeStyle::Live {
        let total = if is_each {
            progress.total.unwrap_or(progress.done)
        } else {
            node.filter(|n| n.completed_at.is_some())
                .and_then(|n| n.value.get("iterations"))
                .and_then(Value::as_u64)
                .unwrap_or(progress.done)
        };
        return crate::format::format_pass_count(total);
    }
    // A loop's own pass count reads whichever of state or events
    // is ahead: `cof`'s live state can lag `--events` by up to a
    // second (the two are read independently), so a pass whose own
    // step has already started by events, but whose state snapshot
    // hasn't caught up yet, still counts as started.
    let started_by_events = ctx.model.loop_passes_started(&row.path);
    let current = progress.done.max(started_by_events.saturating_sub(1)) + 1;
    match (is_each, progress.total) {
        (true, Some(total)) => format!("{current} of {total}"),
        (true, None) => format!("{current}"),
        (false, Some(bound)) => format!("{current} of ≤{bound}"),
        (false, None) => format!("{current}"),
    }
}

/// A parallel section's own station and band (DESIGN.md §6.3g):
/// `row`'s own direct children split into lanes (a tree loop's own
/// passes, or a tree `dynamic`'s own named children whose
/// `parent_flow` is [`Flow::Tree`]) and, for a `dynamic` with its own
/// `finally:` sharing `row`'s path, whatever comes after the lanes
/// (not `Tree`-flowed) -- drawn right after the band closes, as this
/// same level's own next stations, never folded into the band nor
/// collapsed away.
fn build_level_band(
    rows: &[Row],
    i: usize,
    depth: usize,
    ctx: &Ctx<'_>,
    expanded_quick_steps: &std::collections::BTreeSet<String>,
) -> (Vec<LevelItem>, usize) {
    let row = &rows[i];
    let mut lane_rows: Vec<&Row> = Vec::new();
    let mut trailing_start: Option<usize> = None;
    let mut j = i + 1;
    while j < rows.len() && rows[j].depth > depth {
        if rows[j].depth == depth + 1 {
            let is_lane = trailing_start.is_none()
                && (row.kind == RowKind::Loop
                    || ctx.plan.match_path(&rows[j].path).is_some_and(|m| {
                        m.entries.iter().any(|e| e.parent_flow == Some(Flow::Tree))
                    }));
            if is_lane {
                lane_rows.push(&rows[j]);
            } else {
                trailing_start.get_or_insert(j);
            }
            let mut end = j + 1;
            while end < rows.len() && rows[end].depth > depth + 1 {
                end += 1;
            }
            j = end;
        } else {
            j += 1;
        }
    }
    // A loop with no real pass observed and no known total at all
    // has no lane to show yet -- never a dangling band with nothing
    // in it, the typed container station alone stands in for it.
    if lane_rows.is_empty() && trailing_start.is_none() {
        return (
            vec![LevelItem::Station(container_ahead_station(row, ctx))],
            j,
        );
    }
    let mut lanes: Vec<BandLane> = lane_rows
        .into_iter()
        .map(|r| build_band_lane(r, ctx))
        .collect();
    // DESIGN.md §6.3g: "waiting ones are lanes too" -- a tree loop's
    // own total (known once `loop_progress.total` is) names every
    // pass it will ever dispatch, not merely the ones a concurrency
    // bound has let run so far; a pass with no row of its own yet
    // gets the same waiting lane a sibling that already ran would
    // read as `pass N` without one.
    if row.kind == RowKind::Loop {
        if let Some(total) = row.loop_progress.and_then(|p| p.total) {
            // The indices already present, not a fresh scan of `lanes`
            // per candidate pass: a tree each-loop with thousands of
            // passes made this loop quadratic in its own total.
            let present: std::collections::HashSet<String> =
                lanes.iter().map(|l| l.path.clone()).collect();
            for index in 0..total {
                let path = format!("{}.iter_{index}", row.path);
                if !present.contains(&path) {
                    lanes.push(waiting_pass_lane(&row.path, index, ctx));
                }
            }
        }
    } else {
        // DESIGN.md §6.3g: "the branches of a tree dynamic come from
        // the plan" -- a branch the plan already names but nothing
        // has dispatched yet gets a waiting lane too, the same way a
        // loop's own undispatched pass now does.
        let present: std::collections::HashSet<String> =
            lanes.iter().map(|l| l.path.clone()).collect();
        for path in ctx.plan.all_paths() {
            let is_branch =
                path.rsplit_once('.').map(|(parent, _)| parent) == Some(row.path.as_str())
                    && ctx.plan.match_path(path).is_some_and(|m| {
                        m.entries.iter().any(|e| e.parent_flow == Some(Flow::Tree))
                    });
            if is_branch && !present.contains(path) {
                let name = path.rsplit('.').next().unwrap_or(path).to_string();
                lanes.push(BandLane {
                    path: path.clone(),
                    name,
                    status: StatusKind::Pending,
                    progress: BandProgress::Waiting,
                });
            }
        }
    }
    let total = lanes.len();
    let running = lanes
        .iter()
        .filter(|l| matches!(l.progress, BandProgress::Active { .. }))
        .count();
    let done = lanes
        .iter()
        .filter(|l| matches!(l.progress, BandProgress::Finished { .. }))
        .count();
    let detail = if running > 0 {
        Detail::Text(format!("{running} running"))
    } else if done > 0 {
        Detail::Text(format!("{done} done"))
    } else {
        Detail::Blank
    };
    let station = Station {
        path: row.path.clone(),
        selectable: true,
        is_edge: false,
        row_kind: row.kind,
        status: row.status.kind,
        name: row.label.clone(),
        headline: Headline::Text(format!("{total} wide")),
        detail,
    };
    let mut items = vec![
        LevelItem::Station(station),
        LevelItem::Band(Band {
            path: row.path.clone(),
            source_status: row.status.kind,
            lanes,
        }),
    ];
    if let Some(start) = trailing_start {
        items.extend(build_level_children(
            rows,
            start,
            depth + 1,
            &row.path,
            ctx,
            expanded_quick_steps,
        ));
    }
    (items, j)
}

/// A lane's own name (DESIGN.md §6.3g): the branch's plan name, or
/// for a tree loop's own pass, the loop's own label for this pass
/// when it rendered one (#861, [`pass_label`]), else the `each`
/// value it is for ([`pass_each_value`]), else `pass N` -- never
/// `pass N` prefixed onto either of the first two, which both
/// already say which pass they are without it.
fn band_lane_name(row: &Row, ctx: &Ctx<'_>) -> String {
    if !is_pass_row_path(&row.path) {
        return row.label.clone();
    }
    let loop_path = row.path.rsplit_once('.').map(|(p, _)| p).unwrap_or("");
    let index: u64 = row
        .path
        .rsplit('.')
        .next()
        .and_then(|s| s.strip_prefix("iter_"))
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    pass_display_name(loop_path, index, ctx)
}

/// [`band_lane_name`]'s own resolution, shared with [`waiting_pass_lane`]
/// for a pass that has no row of its own yet.
fn pass_display_name(loop_path: &str, index: u64, ctx: &Ctx<'_>) -> String {
    if let Some(label) = pass_label(loop_path, index, ctx.flat) {
        return label;
    }
    match pass_each_value(loop_path, index, ctx.plan, ctx.state) {
        Some(item) => item,
        None => format!("pass {}", index + 1),
    }
}

/// A labelled loop's own pass label (`meta.pass_labels`, issue #861):
/// the loop's own label rendered for this pass, read off the loop's
/// own node -- `meta.set_pass_label`'s own `index`, never a separate
/// path per pass. `None` for an unlabelled loop, or a pass the loop
/// hasn't reached yet.
pub(crate) fn pass_label(
    loop_path: &str,
    index: u64,
    flat: &BTreeMap<String, NodeMeta>,
) -> Option<String> {
    flat.get(loop_path)?
        .meta
        .get("pass_labels")?
        .as_array()?
        .get(index as usize)?
        .as_str()
        .map(str::to_string)
}

fn build_band_lane(row: &Row, ctx: &Ctx<'_>) -> BandLane {
    BandLane {
        path: row.path.clone(),
        name: band_lane_name(row, ctx),
        status: row.status.kind,
        progress: band_lane_progress(row, ctx),
    }
}

/// A tree loop's own pass with no row of its own yet (DESIGN.md
/// §6.3g) -- [`pass_display_name`]'s own naming, for a pass
/// that has never been dispatched rather than one a real [`Row`]
/// already describes.
fn waiting_pass_lane(loop_path: &str, index: u64, ctx: &Ctx<'_>) -> BandLane {
    let name = pass_display_name(loop_path, index, ctx);
    BandLane {
        path: format!("{loop_path}.iter_{index}"),
        name,
        status: StatusKind::Pending,
        progress: BandProgress::Waiting,
    }
}

/// A lane's own progress (DESIGN.md §6.3g): a finished lane reads its
/// duration (a loop pass's from its steps, [`subtree_span_s`]) and tokens, a not-yet-started one has none to show yet,
/// and a running one reads its own deepest currently-live station
/// ([`band_lane_current`]) the same way a collapsed container's
/// headline would.
fn band_lane_progress(row: &Row, ctx: &Ctx<'_>) -> BandProgress {
    match edge_style(row.status.kind) {
        EdgeStyle::Past => BandProgress::Finished {
            duration_s: row
                .duration_s
                .or_else(|| subtree_span_s(&row.path, ctx.flat)),
            tokens: row_tokens(&row.path, ctx.flat, ctx.model),
        },
        EdgeStyle::Ahead => BandProgress::Waiting,
        EdgeStyle::Live => {
            let current = band_lane_current(row, ctx);
            // A branch that is itself a single step, with no inner
            // station of its own to descend into, reads its own
            // name already, to the left -- naming it again here
            // would read it twice (DESIGN.md §6.3g).
            let inner_station = (current.path != row.path).then(|| current.label.clone());
            let figure = if current.kind == RowKind::Loop {
                crate::level::loop_progress_count_text(&current, ctx.flat, ctx.plan)
            } else {
                crate::format::format_duration(current.duration_s.unwrap_or(0.0))
            };
            BandProgress::Active {
                kind: current.kind,
                status: current.status.kind,
                inner_station,
                figure,
            }
        }
    }
}

/// A lane's own deepest currently-relevant station: descends through
/// a sequential wrapper's own live (or, with none live, last) child
/// until it reaches a loop (stopped at, never entered -- a lane
/// reads a nested loop's own breadcrumb segment, never one of its
/// passes) or a leaf with no children of its own left to descend
/// into.
fn band_lane_current(root: &Row, ctx: &Ctx<'_>) -> Row {
    let mut current = root.clone();
    loop {
        if current.kind == RowKind::Loop {
            break;
        }
        let children: Vec<&Row> = ctx
            .unfolded_rows
            .iter()
            .filter(|r| {
                r.depth == current.depth + 1 && crate::level::is_under(&current.path, &r.path)
            })
            .collect();
        let next = children
            .iter()
            .find(|r| edge_style(r.status.kind) == EdgeStyle::Live)
            .or_else(|| children.last());
        match next {
            Some(n) => current = (*n).clone(),
            None => break,
        }
    }
    current
}

#[cfg(test)]
mod tests {

    #[test]
    fn a_pass_row_is_told_by_its_path_not_its_kind() {
        assert!(super::is_pass_row_path("prime.loop_a.iter_0"));
        assert!(super::is_pass_row_path("prime.outer.iter_3.inner.iter_12"));
        assert!(!super::is_pass_row_path("prime.loop_a.iter_*"));
        assert!(!super::is_pass_row_path("prime.loop_a.iter_"));
        assert!(!super::is_pass_row_path("prime.loop_a"));
        assert!(!super::is_pass_row_path("prime.loop_a.iter_0.step"));
    }

    fn live_lane(path: &str, kind: StatusKind) -> super::Lane {
        super::Lane {
            items: vec![super::RailItem::Station(super::Station {
                path: format!("{path}.work"),
                selectable: true,
                is_edge: false,
                row_kind: crate::render::RowKind::Tool,
                status: kind,
                name: "work".to_string(),
                headline: super::Headline::Blank,
                detail: super::Detail::Blank,
            })],
            ghost: None,
            running: super::edge_style(kind) == super::EdgeStyle::Live,
            waiting: false,
            path: Some(path.to_string()),
        }
    }

    fn nav_station(path: &str) -> super::RailItem {
        super::RailItem::Station(super::Station {
            path: path.to_string(),
            selectable: true,
            is_edge: false,
            row_kind: crate::render::RowKind::Tool,
            status: StatusKind::Done,
            name: path.rsplit('.').next().unwrap_or(path).to_string(),
            headline: super::Headline::Blank,
            detail: super::Detail::Blank,
        })
    }

    fn lane(path: &str, items: Vec<super::RailItem>, ghost: Option<&str>) -> super::Lane {
        super::Lane {
            items,
            ghost: ghost.map(str::to_string),
            running: false,
            waiting: false,
            path: (ghost.is_none()).then(|| path.to_string()),
        }
    }

    /// Issue #704 rule 3: a decision fork never really forks the
    /// navigable sequence (only one of its two lanes is ever real),
    /// so ←→ flows straight through its own taken lane -- the fork's
    /// own station, then the taken lane's own stations, whichever of
    /// the three is actually selected.
    #[test]
    fn lane_stations_flattens_a_decisions_own_taken_lane() {
        let rail = super::Rail {
            items: vec![
                nav_station("prime.a"),
                super::RailItem::Fork(super::Fork {
                    path: "prime.gate".to_string(),
                    kind: super::ForkKind::Decision,
                    source_status: StatusKind::Done,
                    lanes: vec![
                        lane(
                            "prime.gate.then",
                            vec![nav_station("prime.gate.reply")],
                            None,
                        ),
                        lane("", vec![], Some("else")),
                    ],
                }),
                nav_station("prime.summary"),
            ],
        };
        let expected = vec![
            "prime.a".to_string(),
            "prime.gate".to_string(),
            "prime.gate.reply".to_string(),
            "prime.summary".to_string(),
        ];
        assert_eq!(super::lane_stations(&rail, Some("prime.a")), expected);
        assert_eq!(super::lane_stations(&rail, Some("prime.gate")), expected);
        assert_eq!(
            super::lane_stations(&rail, Some("prime.gate.reply")),
            expected
        );
        assert_eq!(super::lane_stations(&rail, Some("prime.summary")), expected);
    }

    /// Issue #704 rule 3: a loop's own lanes (folded into one band or
    /// not) are each their own zone, reached only once the selection
    /// is actually inside one -- the top level sees the loop as a
    /// single station, never its own passes inlined the way a
    /// decision's taken lane is.
    #[test]
    fn lane_stations_keeps_a_folded_loops_own_lanes_separate_zones() {
        let rail = super::Rail {
            items: vec![
                nav_station("prime.a"),
                super::RailItem::Fork(super::Fork {
                    path: "prime.drafts".to_string(),
                    kind: super::ForkKind::Loop,
                    source_status: StatusKind::Done,
                    lanes: vec![
                        lane(
                            "prime.drafts.iter_0",
                            vec![nav_station("prime.drafts.iter_0.draft")],
                            None,
                        ),
                        lane(
                            "prime.drafts.iter_1",
                            vec![nav_station("prime.drafts.iter_1.draft")],
                            None,
                        ),
                    ],
                }),
                nav_station("prime.b"),
            ],
        };
        // Outside the loop: the loop itself is one station, its own
        // passes never inlined into the top-level sequence.
        assert_eq!(
            super::lane_stations(&rail, Some("prime.a")),
            vec![
                "prime.a".to_string(),
                "prime.drafts".to_string(),
                "prime.b".to_string()
            ]
        );
        // Inside one specific pass: only that pass's own stations,
        // never the other pass's or the top level's.
        assert_eq!(
            super::lane_stations(&rail, Some("prime.drafts.iter_0.draft")),
            vec!["prime.drafts.iter_0.draft".to_string()]
        );
        assert_eq!(
            super::lane_stations(&rail, Some("prime.drafts.iter_1.draft")),
            vec!["prime.drafts.iter_1.draft".to_string()]
        );
    }

    /// Issue #704 rule 3: `↑↓` selects a pass by its own path
    /// (`prime.drafts.iter_1`, never one of its stations), so
    /// `lane_stations` must resolve that path to the same zone as
    /// any station already inside it, not fall back to the top
    /// level.
    #[test]
    fn lane_stations_resolves_a_bare_pass_path_to_its_own_zone() {
        let rail = super::Rail {
            items: vec![
                nav_station("prime.a"),
                super::RailItem::Fork(super::Fork {
                    path: "prime.drafts".to_string(),
                    kind: super::ForkKind::Loop,
                    source_status: StatusKind::Done,
                    lanes: vec![
                        lane(
                            "prime.drafts.iter_0",
                            vec![nav_station("prime.drafts.iter_0.draft")],
                            None,
                        ),
                        lane(
                            "prime.drafts.iter_1",
                            vec![nav_station("prime.drafts.iter_1.draft")],
                            None,
                        ),
                    ],
                }),
            ],
        };
        assert_eq!(
            super::lane_stations(&rail, Some("prime.drafts.iter_1")),
            vec!["prime.drafts.iter_1.draft".to_string()]
        );
    }

    /// Issue #704 rule 3: a folded loop's own band sits right next
    /// to a plain station sharing its own path (the fork's own
    /// host) -- the pair must collapse to one station, or landing
    /// on either one's own index by path, found afresh every time,
    /// can never progress past the other.
    #[test]
    fn lane_stations_collapses_a_forks_own_adjacent_station_and_band() {
        let rail = super::Rail {
            items: vec![
                nav_station("prime.a"),
                nav_station("prime.drafts"),
                super::RailItem::Fork(super::Fork {
                    path: "prime.drafts".to_string(),
                    kind: super::ForkKind::Loop,
                    source_status: StatusKind::Done,
                    lanes: vec![lane(
                        "prime.drafts.iter_0",
                        vec![nav_station("prime.drafts.iter_0.draft")],
                        None,
                    )],
                }),
                nav_station("prime.b"),
            ],
        };
        assert_eq!(
            super::lane_stations(&rail, Some("prime.a")),
            vec![
                "prime.a".to_string(),
                "prime.drafts".to_string(),
                "prime.b".to_string(),
            ]
        );
    }

    /// Issue #908: `Start` (`start_station`) stands for the run under
    /// the root's own path `prime`, so `←` from the first station
    /// reaches it; `End` (`end_station`) keeps the empty path and is
    /// never a station `←→` can land on.
    #[test]
    fn lane_stations_reaches_start_but_never_end() {
        let header = minimal_header();
        let zone = chrono::FixedOffset::east_opt(0).unwrap();
        let rail = super::Rail {
            items: vec![
                super::RailItem::Station(super::start_station(&header, &zone)),
                nav_station("prime.a"),
                super::RailItem::Station(super::end_station(&header)),
            ],
        };
        assert_eq!(
            super::lane_stations(&rail, Some("prime.a")),
            vec!["prime".to_string(), "prime.a".to_string()]
        );
    }

    /// Issue #704 rule 3: `←→` at a lane's own ends steps out of it
    /// -- `→` past the last station of a selected pass lands on the
    /// fork host's own next top-level station, `←` before the
    /// first lands on the one before it, so `←→` can always leave
    /// a lane.
    #[test]
    fn step_out_of_lane_leaves_through_the_fork_hosts_own_neighbours() {
        let rail = super::Rail {
            items: vec![
                nav_station("prime.a"),
                super::RailItem::Fork(super::Fork {
                    path: "prime.drafts".to_string(),
                    kind: super::ForkKind::Loop,
                    source_status: StatusKind::Done,
                    lanes: vec![lane(
                        "prime.drafts.iter_0",
                        vec![nav_station("prime.drafts.iter_0.draft")],
                        None,
                    )],
                }),
                nav_station("prime.b"),
            ],
        };
        assert_eq!(
            super::step_out_of_lane(&rail, "prime.drafts.iter_0.draft", false),
            Some("prime.a".to_string())
        );
        assert_eq!(
            super::step_out_of_lane(&rail, "prime.drafts.iter_0.draft", true),
            Some("prime.b".to_string())
        );
        assert_eq!(super::step_out_of_lane(&rail, "prime.a", false), None);
    }

    /// Issue #704 rule 3: a parallel `dynamic`'s own children are
    /// separate zones the same way a loop's own passes are -- never
    /// inlined into the top level or into each other.
    #[test]
    fn lane_stations_keeps_a_parallel_dynamics_own_children_separate_zones() {
        let rail = super::Rail {
            items: vec![super::RailItem::Fork(super::Fork {
                path: "prime.par".to_string(),
                kind: super::ForkKind::Parallel,
                source_status: StatusKind::Done,
                lanes: vec![
                    lane(
                        "prime.par.child_a",
                        vec![nav_station("prime.par.child_a.step")],
                        None,
                    ),
                    lane(
                        "prime.par.child_b",
                        vec![nav_station("prime.par.child_b.step")],
                        None,
                    ),
                ],
            })],
        };
        assert_eq!(
            super::lane_stations(&rail, None),
            vec!["prime.par".to_string()]
        );
        assert_eq!(
            super::lane_stations(&rail, Some("prime.par.child_a.step")),
            vec!["prime.par.child_a.step".to_string()]
        );
        assert_eq!(
            super::lane_stations(&rail, Some("prime.par.child_b.step")),
            vec!["prime.par.child_b.step".to_string()]
        );
    }

    /// Six dispatched passes two wide: the two definitely running
    /// keep their place, the other four live-or-queued lanes wait
    /// (`● 2 run · 4 wait`), never `● 6 run`.
    #[test]
    fn running_lanes_are_capped_at_the_loops_dispatch_bound() {
        let lanes = vec![
            live_lane("prime.fan.iter_0", StatusKind::RunningOrQueued),
            live_lane("prime.fan.iter_1", StatusKind::Running),
            live_lane("prime.fan.iter_2", StatusKind::RunningOrQueued),
            live_lane("prime.fan.iter_3", StatusKind::Running),
            live_lane("prime.fan.iter_4", StatusKind::RunningOrQueued),
            live_lane("prime.fan.iter_5", StatusKind::RunningOrQueued),
        ];
        let mut items = vec![super::RailItem::Fork(super::Fork {
            path: "prime.fan".to_string(),
            kind: super::ForkKind::Loop,
            source_status: StatusKind::Running,
            lanes,
        })];
        super::cap_running_lanes(&mut items, &|path| (path == "prime.fan").then_some(2));
        let super::RailItem::Fork(fork) = &items[0] else {
            panic!("a fork")
        };
        let running: Vec<usize> = fork
            .lanes
            .iter()
            .enumerate()
            .filter(|(_, l)| l.running)
            .map(|(i, _)| i)
            .collect();
        assert_eq!(
            running,
            vec![1, 3],
            "the definitely running lanes keep their place"
        );
        assert_eq!(fork.lanes.iter().filter(|l| l.waiting).count(), 4);
        // no bound known: left as built
        let mut again = items.clone();
        super::cap_running_lanes(&mut again, &|_| None);
        assert_eq!(again, items);
    }
    use super::*;

    #[test]
    fn edge_style_matches_the_rail_s_past_live_ahead_rule() {
        assert_eq!(edge_style(StatusKind::Done), EdgeStyle::Past);
        assert_eq!(edge_style(StatusKind::Running), EdgeStyle::Live);
        assert_eq!(edge_style(StatusKind::Pending), EdgeStyle::Ahead);
        assert_eq!(edge_style(StatusKind::Skipped), EdgeStyle::Ahead);
    }

    fn plain_station(path: &str) -> Station {
        Station {
            path: path.to_string(),
            selectable: true,
            is_edge: false,
            row_kind: RowKind::Tool,
            status: StatusKind::Done,
            name: path.to_string(),
            headline: Headline::Blank,
            detail: Detail::Blank,
        }
    }

    #[test]
    fn lane_width_sums_its_own_items_plus_the_normal_connector_between_them() {
        let items = vec![
            RailItem::Station(plain_station("a")),
            RailItem::Station(plain_station("b")),
        ];
        assert_eq!(lane_width(&items), STATION_WIDTH * 2 + NORMAL_CONNECTOR);
        assert_eq!(lane_width(&[]), STATION_WIDTH);
    }

    #[test]
    fn fork_width_is_its_own_lead_and_tail_plus_the_widest_lane() {
        let fork = Fork {
            path: "p".to_string(),
            kind: ForkKind::Decision,
            source_status: StatusKind::Done,
            lanes: vec![
                Lane {
                    items: vec![RailItem::Station(plain_station("taken"))],
                    ghost: None,
                    running: false,
                    waiting: false,
                    path: None,
                },
                Lane {
                    items: Vec::new(),
                    ghost: Some("untaken".to_string()),
                    running: false,
                    waiting: false,
                    path: None,
                },
            ],
        };
        assert_eq!(fork_width(&fork), FORK_LEAD + STATION_WIDTH + FORK_TAIL);
    }

    #[test]
    fn fork_width_reads_the_widest_lane_when_lanes_differ() {
        let fork = Fork {
            path: "p".to_string(),
            kind: ForkKind::Loop,
            source_status: StatusKind::Running,
            lanes: vec![
                Lane {
                    items: vec![RailItem::Station(plain_station("a"))],
                    ghost: None,
                    running: false,
                    waiting: false,
                    path: None,
                },
                Lane {
                    items: vec![
                        RailItem::Station(plain_station("b")),
                        RailItem::Station(plain_station("c")),
                    ],
                    ghost: None,
                    running: false,
                    waiting: false,
                    path: None,
                },
            ],
        };
        let widest_lane = STATION_WIDTH * 2 + NORMAL_CONNECTOR;
        assert_eq!(fork_width(&fork), FORK_LEAD + widest_lane + FORK_TAIL);
    }

    #[test]
    fn condense_condition_drops_the_state_prefix_and_every_space() {
        assert_eq!(
            condense_condition(&ConditionInfo {
                mode: ConditionMode::Cel,
                text: r#"state.prime.kind.value != """#.to_string(),
            }),
            r#"kind!=""#.to_string() + "\""
        );
    }

    /// Issue #945: a model-mode condition is prose, so its words stay
    /// apart.
    #[test]
    fn condense_condition_keeps_a_model_mode_conditions_spaces() {
        assert_eq!(
            condense_condition(&ConditionInfo {
                mode: ConditionMode::Model,
                text: "Is {{state.prime.kind.value}} a bug?".to_string(),
            }),
            "Is {{kind}} a bug?"
        );
    }

    fn flat_from(json: serde_json::Value) -> BTreeMap<String, NodeMeta<'static>> {
        crate::model::flatten_state(crate::model::test_value(json))
    }

    fn minimal_header() -> crate::render::Header {
        let plan = PlanTree::empty();
        let mut model = crate::model::RunModel::new();
        crate::render::build(
            "do.yml",
            "test",
            &plan,
            &mut model,
            None,
            crate::model::ProcessState::Running,
            0.0,
            "2026-01-01T00:00:00Z",
            &[],
        )
        .header
    }

    fn running_row(path: &str) -> Row {
        Row {
            path: path.to_string(),
            depth: 1,
            label: path.rsplit('.').next().unwrap_or(path).to_string(),
            kind: RowKind::Prompt,
            status: crate::model::RowStatus {
                kind: StatusKind::Running,
                skip_reason: None,
                retrying: false,
            },
            duration_s: Some(3.0),
            loop_progress: None,
            dim: None,
            has_children: false,
        }
    }

    fn finished_row(path: &str, kind: RowKind, has_children: bool) -> Row {
        Row {
            kind,
            status: crate::model::RowStatus {
                kind: StatusKind::Done,
                skip_reason: None,
                retrying: false,
            },
            duration_s: Some(95.0),
            has_children,
            ..running_row(path)
        }
    }

    /// Issue #934: a finished `use` or other container's station reads
    /// its own duration under its name, and its subtree's tokens when
    /// it has any, like a finished tool or prompt station.
    #[test]
    fn a_finished_container_station_reads_its_duration_and_tokens() {
        let flat = flat_from(
            serde_json::json!({"prime": {"value": null, "meta": {"completed_at": null},
                "phase": {"value": null, "meta": {"created_at": "2026-01-01T00:00:00Z",
                    "completed_at": "2026-01-01T00:01:35Z", "orchestration": "phase.yml"},
                    "ask": {"value": "ok", "meta": {"created_at": "2026-01-01T00:00:00Z",
                        "completed_at": "2026-01-01T00:00:01Z", "tokens_sent": 300, "tokens_received": 50}}},
                "quiet": {"value": null, "meta": {"created_at": "2026-01-01T00:00:00Z",
                    "completed_at": "2026-01-01T00:00:02Z", "flow": "chain"}}
            }}),
        );
        let plan = PlanTree::empty();
        let header = minimal_header();
        let model = crate::model::RunModel::new();
        let ctx = Ctx {
            flat: &flat,
            plan: &plan,
            unfolded_rows: &[],
            header: &header,
            state: None,
            model: &model,
            now: "2026-01-01T00:02:00Z",
        };
        for kind in [RowKind::Use, RowKind::Dynamic, RowKind::TryFinally] {
            let station = super::plain_station(&finished_row("prime.phase", kind, true), &ctx);
            assert_eq!(station.headline, Headline::Duration(95.0), "{kind:?}");
            assert_eq!(station.detail, Detail::Tokens(350), "{kind:?}");
        }
        let quiet =
            super::plain_station(&finished_row("prime.quiet", RowKind::Dynamic, true), &ctx);
        assert_eq!(quiet.headline, Headline::Duration(95.0));
        assert_eq!(quiet.detail, Detail::Blank);

        // A finished `use` whose own steps have left the state (one
        // with declared `outputs:`) reads the same, from what osi kept
        // of them: two prompts under it, and one beside it whose path
        // only starts with the same text.
        let ended = |sent: u64, received: u64| {
            serde_json::json!({"value": "ok", "meta": {
                "created_at": "2026-01-01T00:00:00Z", "completed_at": "2026-01-01T00:00:01Z",
                "error": null, "tokens_sent": sent, "tokens_received": received}})
        };
        let mut model = crate::model::RunModel::new();
        model.observe(
            &serde_json::json!({"prime": {"value": null, "meta": {"completed_at": null},
                "phase": {"value": null, "meta": {"created_at": "2026-01-01T00:00:00Z", "completed_at": null},
                    "ask": ended(300, 50),
                    "check": ended(20, 5)},
                "phase_two": {"value": null, "meta": {"created_at": "2026-01-01T00:00:00Z", "completed_at": null},
                    "ask": ended(7, 7)}
            }}),
            &plan,
            crate::model::ProcessState::Running,
        );
        let flat = flat_from(
            serde_json::json!({"prime": {"value": null, "meta": {"completed_at": null},
                "phase": {"value": "ok", "meta": {"created_at": "2026-01-01T00:00:00Z",
                    "completed_at": "2026-01-01T00:01:35Z", "error": null}}
            }}),
        );
        let ctx = Ctx {
            flat: &flat,
            model: &model,
            ..ctx
        };
        let rows = vec![
            Row {
                depth: 0,
                kind: RowKind::Root,
                ..finished_row("prime", RowKind::Root, true)
            },
            finished_row("prime.phase", RowKind::Use, false),
        ];
        let (items, _) =
            build_one_level_child(&rows, 1, 1, &ctx, &std::collections::BTreeSet::new());
        let [LevelItem::Station(station)] = items.as_slice() else {
            panic!("one station: {items:?}");
        };
        assert_eq!(station.headline, Headline::Duration(95.0));
        assert_eq!(station.detail, Detail::Tokens(375));
    }

    /// Issue #703's rule 4: a running, streaming prompt before its
    /// own first delta reads `waiting`, not a bogus elapsed-only
    /// headline.
    #[test]
    fn prompt_headline_detail_before_the_first_token_reads_waiting() {
        let flat = flat_from(
            serde_json::json!({"prime": {"value": null, "meta": {"completed_at": null},
                "ask": {"value": null, "meta": {"created_at": "2026-01-01T00:00:00Z", "completed_at": null,
                    "adapter": "ollama", "model": "m", "prompt_chars": 40,
                    "live": {"v": 1, "attempt": 0, "adapter": "ollama", "model": "m",
                        "started_at": "2026-01-01T00:00:00Z", "updated_at": "2026-01-01T00:00:01Z",
                        "streaming": true, "first_token_at": null,
                        "tokens_sent": null, "tokens_sent_estimate": 10, "tokens_received": null,
                        "tokens_received_estimate": null, "chars_received": 0,
                        "tokens_per_second": null}}}
            }}),
        );
        let plan = PlanTree::empty();
        let header = minimal_header();
        let model = crate::model::RunModel::new();
        let ctx = Ctx {
            flat: &flat,
            plan: &plan,
            unfolded_rows: &[],
            header: &header,
            state: None,
            model: &model,
            now: "2026-01-01T00:00:01Z",
        };
        let (headline, detail) = prompt_headline_detail(&running_row("prime.ask"), &ctx);
        assert!(matches!(headline, Headline::Duration(_)), "{headline:?}");
        assert!(matches!(detail, Detail::Waiting), "{detail:?}");
    }

    /// Issue #857: a finished prompt's own station keeps its real
    /// figures once its own node has already left state (a `use`
    /// child with declared `outputs:`) -- the durable per-step record
    /// `RunModel` kept for it, same as the Tape row already falls
    /// back to, never an empty bar reading `0 t`.
    #[test]
    fn prompt_headline_detail_keeps_a_kept_rows_tokens() {
        let flat: BTreeMap<String, NodeMeta> = BTreeMap::new();
        let plan = PlanTree::empty();
        let header = minimal_header();
        let mut model = crate::model::RunModel::new();
        model.observe(
            &serde_json::json!({"prime": {"value": null, "meta": {"completed_at": null},
                "ask": {"value": null, "meta": {"created_at": "2026-01-01T00:00:00Z", "completed_at": null, "error": null}}
            }}),
            &plan,
            crate::model::ProcessState::Running,
        );
        model.observe(
            &serde_json::json!({"prime": {"value": null, "meta": {"completed_at": null},
                "ask": {"value": "ok", "meta": {"created_at": "2026-01-01T00:00:00Z", "completed_at": "2026-01-01T00:00:01Z",
                    "error": null, "tokens_sent": 30, "tokens_received": 5}}
            }}),
            &plan,
            crate::model::ProcessState::Running,
        );
        let ctx = Ctx {
            flat: &flat,
            plan: &plan,
            unfolded_rows: &[],
            header: &header,
            state: None,
            model: &model,
            now: "2026-01-01T00:00:02Z",
        };
        let mut row = running_row("prime.ask");
        row.status.kind = StatusKind::Done;
        let (headline, detail) = prompt_headline_detail(&row, &ctx);
        assert!(
            matches!(headline, Headline::Tokens { total: 35, .. }),
            "{headline:?}"
        );
        assert!(
            matches!(detail, Detail::Bar { total: 35, .. }),
            "{detail:?}"
        );
    }

    /// A state-backed, non-streaming adapter's own station reads
    /// elapsed time only, never stuck on `waiting` for its whole
    /// call -- it never gets a first token at all.
    #[test]
    fn prompt_headline_detail_non_streaming_reads_duration_not_waiting() {
        let flat = flat_from(
            serde_json::json!({"prime": {"value": null, "meta": {"completed_at": null},
                "ask": {"value": null, "meta": {"created_at": "2026-01-01T00:00:00Z", "completed_at": null,
                    "adapter": "openai", "model": "m", "prompt_chars": 40,
                    "live": {"v": 1, "attempt": 0, "adapter": "openai", "model": "m",
                        "started_at": "2026-01-01T00:00:00Z", "updated_at": "2026-01-01T00:00:01Z",
                        "streaming": false, "first_token_at": null,
                        "tokens_sent": null, "tokens_sent_estimate": 10, "tokens_received": null,
                        "tokens_received_estimate": null, "chars_received": 0,
                        "tokens_per_second": null}}}
            }}),
        );
        let plan = PlanTree::empty();
        let header = minimal_header();
        let model = crate::model::RunModel::new();
        let ctx = Ctx {
            flat: &flat,
            plan: &plan,
            unfolded_rows: &[],
            header: &header,
            state: None,
            model: &model,
            now: "2026-01-01T00:00:01Z",
        };
        let (headline, detail) = prompt_headline_detail(&running_row("prime.ask"), &ctx);
        assert!(matches!(headline, Headline::Duration(_)), "{headline:?}");
        assert_eq!(detail, Detail::Blank);
    }

    /// A running, streaming prompt's own headline is its received
    /// figure, with the rate in the detail slot once there's been
    /// enough of a second delta to measure one.
    #[test]
    fn prompt_headline_detail_mid_stream_reads_received_and_rate() {
        let flat = flat_from(
            serde_json::json!({"prime": {"value": null, "meta": {"completed_at": null},
                "ask": {"value": null, "meta": {"created_at": "2026-01-01T00:00:00Z", "completed_at": null,
                    "adapter": "ollama", "model": "m", "prompt_chars": 40,
                    "live": {"v": 1, "attempt": 0, "adapter": "ollama", "model": "m",
                        "started_at": "2026-01-01T00:00:00Z", "updated_at": "2026-01-01T00:00:01Z",
                        "streaming": true, "first_token_at": "2026-01-01T00:00:00.5Z",
                        "tokens_sent": null, "tokens_sent_estimate": 10, "tokens_received": null,
                        "tokens_received_estimate": 212, "chars_received": 800,
                        "tokens_per_second": 41.0}}}
            }}),
        );
        let plan = PlanTree::empty();
        let header = minimal_header();
        let model = crate::model::RunModel::new();
        let ctx = Ctx {
            flat: &flat,
            plan: &plan,
            unfolded_rows: &[],
            header: &header,
            state: None,
            model: &model,
            now: "2026-01-01T00:00:01Z",
        };
        let (headline, detail) = prompt_headline_detail(&running_row("prime.ask"), &ctx);
        assert_eq!(
            headline,
            Headline::Received {
                tokens: 212,
                estimated: true
            }
        );
        assert_eq!(detail, Detail::Rate(41.0));
    }

    /// A retry's own attempt number takes the detail slot.
    #[test]
    fn prompt_headline_detail_on_a_retry_reads_the_attempt_number() {
        let flat = flat_from(
            serde_json::json!({"prime": {"value": null, "meta": {"completed_at": null},
                "ask": {"value": null, "meta": {"created_at": "2026-01-01T00:00:00Z", "completed_at": null,
                    "adapter": "ollama", "model": "m", "prompt_chars": 40,
                    "live": {"v": 1, "attempt": 1, "adapter": "ollama", "model": "m",
                        "started_at": "2026-01-01T00:00:00Z", "updated_at": "2026-01-01T00:00:01Z",
                        "streaming": true, "first_token_at": null,
                        "tokens_sent": null, "tokens_sent_estimate": 10, "tokens_received": null,
                        "tokens_received_estimate": null, "chars_received": 0,
                        "tokens_per_second": null}}}
            }}),
        );
        let plan = PlanTree::empty();
        let header = minimal_header();
        let model = crate::model::RunModel::new();
        let ctx = Ctx {
            flat: &flat,
            plan: &plan,
            unfolded_rows: &[],
            header: &header,
            state: None,
            model: &model,
            now: "2026-01-01T00:00:01Z",
        };
        let (_headline, detail) = prompt_headline_detail(&running_row("prime.ask"), &ctx);
        assert_eq!(detail, Detail::Attempt(2));
    }

    fn agent_row(path: &str) -> Row {
        Row {
            path: path.to_string(),
            depth: 1,
            label: path.rsplit('.').next().unwrap_or(path).to_string(),
            kind: RowKind::Tool,
            status: crate::model::RowStatus {
                kind: StatusKind::Running,
                skip_reason: None,
                retrying: false,
            },
            duration_s: Some(72.0),
            loop_progress: None,
            dim: None,
            has_children: false,
        }
    }

    /// A running agent's own headline is its turn and current tool;
    /// its detail is its context usage, once it has one.
    #[test]
    fn agent_headline_detail_running_with_a_current_tool_and_context() {
        let flat = flat_from(
            serde_json::json!({"prime": {"value": null, "meta": {"completed_at": null},
                "fixer": {"value": null, "meta": {"created_at": "2026-01-01T00:00:00Z", "completed_at": null,
                    "provider": "agent",
                    "live": {"engine": "pi", "turns": 4, "updated_at": "2026-01-01T00:00:01Z",
                        "current_tool": {"name": "bash", "started_at": "2026-01-01T00:00:00Z"},
                        "context_tokens": 41000}}}
            }}),
        );
        let plan = PlanTree::empty();
        let header = minimal_header();
        let model = crate::model::RunModel::new();
        let ctx = Ctx {
            flat: &flat,
            plan: &plan,
            unfolded_rows: &[],
            header: &header,
            state: None,
            model: &model,
            now: "2026-01-01T00:00:01Z",
        };
        let (headline, detail) = tool_headline_detail(&agent_row("prime.fixer"), &ctx);
        assert_eq!(headline, Headline::AgentTurn("turn 4 · bash".to_string()));
        assert_eq!(detail, Detail::AgentActivity("ctx 41k".to_string()));
    }

    /// Issue #952: a running agent in a long model turn says how long
    /// it has been quiet, on its card too.
    #[test]
    fn agent_headline_says_how_long_a_running_agent_has_been_quiet() {
        let flat = flat_from(
            serde_json::json!({"prime": {"value": null, "meta": {"completed_at": null},
                "fixer": {"value": null, "meta": {"created_at": "2026-01-01T00:00:00Z", "completed_at": null,
                    "provider": "agent",
                    "live": {"engine": "pi", "turns": 4, "updated_at": "2026-01-01T00:00:01Z",
                        "current_tool": {"name": "bash", "started_at": "2026-01-01T00:00:00Z"},
                        "context_tokens": 41000}}}
            }}),
        );
        let plan = PlanTree::empty();
        let header = minimal_header();
        let model = crate::model::RunModel::new();
        let ctx = Ctx {
            flat: &flat,
            plan: &plan,
            unfolded_rows: &[],
            header: &header,
            state: None,
            model: &model,
            now: "2026-01-01T00:00:42Z",
        };
        let (headline, _detail) = tool_headline_detail(&agent_row("prime.fixer"), &ctx);
        assert_eq!(
            headline,
            Headline::AgentTurn("turn 4 · quiet 41s · bash".to_string())
        );
    }

    /// Once files have changed, that takes the detail slot over
    /// context usage.
    #[test]
    fn agent_headline_detail_running_reads_files_changed_over_context() {
        let flat = flat_from(
            serde_json::json!({"prime": {"value": null, "meta": {"completed_at": null},
                "fixer": {"value": null, "meta": {"created_at": "2026-01-01T00:00:00Z", "completed_at": null,
                    "provider": "agent",
                    "live": {"engine": "pi", "turns": 4, "updated_at": "2026-01-01T00:00:01Z",
                        "context_tokens": 41000, "lines_added": 12, "lines_removed": 3}}}
            }}),
        );
        let plan = PlanTree::empty();
        let header = minimal_header();
        let model = crate::model::RunModel::new();
        let ctx = Ctx {
            flat: &flat,
            plan: &plan,
            unfolded_rows: &[],
            header: &header,
            state: None,
            model: &model,
            now: "2026-01-01T00:00:01Z",
        };
        let (headline, detail) = tool_headline_detail(&agent_row("prime.fixer"), &ctx);
        assert_eq!(headline, Headline::AgentTurn("turn 4".to_string()));
        assert_eq!(detail, Detail::AgentActivity("+12 −3".to_string()));
    }

    /// A finished agent's own station reads exactly like a finished
    /// prompt's: tokens for the headline, the bar for the detail.
    #[test]
    fn agent_headline_detail_finished_reads_tokens_and_the_bar() {
        let flat = flat_from(
            serde_json::json!({"prime": {"value": null, "meta": {"completed_at": null},
                "fixer": {"value": "ok", "meta": {"created_at": "2026-01-01T00:00:00Z",
                    "completed_at": "2026-01-01T00:01:00Z", "provider": "agent",
                    "tokens_sent": 300, "tokens_received": 100}}}
            }),
        );
        let plan = PlanTree::empty();
        let header = minimal_header();
        let model = crate::model::RunModel::new();
        let ctx = Ctx {
            flat: &flat,
            plan: &plan,
            unfolded_rows: &[],
            header: &header,
            state: None,
            model: &model,
            now: "2026-01-01T00:01:00Z",
        };
        let mut row = agent_row("prime.fixer");
        row.status.kind = StatusKind::Done;
        let (headline, detail) = tool_headline_detail(&row, &ctx);
        assert_eq!(
            headline,
            Headline::Tokens {
                total: 400,
                usual: None
            }
        );
        assert!(
            matches!(detail, Detail::Bar { total: 400, .. }),
            "{detail:?}"
        );
    }

    fn compile_doc(yaml: &str) -> PlanTree {
        let dir = tempfile::tempdir().unwrap();
        let doc = dir.path().join("do.yml");
        std::fs::write(&doc, yaml).unwrap();
        let program = crate::plan::compile(&doc, None, &indexmap::IndexMap::new())
            .unwrap_or_else(|e| panic!("doesn't compile: {e}"));
        PlanTree::from_program(&program)
    }

    /// [`compile_doc`], for a `use: path:` wrapper whose real child
    /// document lives in a file of its own -- a genuine single-step
    /// `use` grafting a real plan onto one path.
    fn compile_doc_with_child(root_yaml: &str, child_yaml: &str) -> PlanTree {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("child.yml"), child_yaml).unwrap();
        let doc = dir.path().join("do.yml");
        std::fs::write(&doc, root_yaml).unwrap();
        let program = crate::plan::compile(&doc, None, &indexmap::IndexMap::new())
            .unwrap_or_else(|e| panic!("doesn't compile: {e}"));
        PlanTree::from_program(&program)
    }

    fn build_rail_for(plan: &PlanTree, state: &Value) -> Rail {
        let mut model = crate::model::RunModel::new();
        let rendered = crate::render::build(
            "do.yml",
            "test",
            plan,
            &mut model,
            Some(state),
            crate::model::ProcessState::Running,
            0.0,
            "2026-01-01T00:00:00Z",
            &[],
        );
        let flat = crate::model::flatten_state(state);
        let zone = chrono::FixedOffset::east_opt(0).unwrap();
        build_rail(
            &rendered.unfolded_rows,
            &flat,
            plan,
            &rendered.header,
            Some(state),
            &zone,
            &model,
            "2026-01-01T00:00:00Z",
        )
    }

    fn build_level_rail_for(plan: &PlanTree, state: &Value, host: &str) -> Vec<LevelItem> {
        let mut model = crate::model::RunModel::new();
        let rendered = crate::render::build(
            "do.yml",
            "test",
            plan,
            &mut model,
            Some(state),
            crate::model::ProcessState::Running,
            0.0,
            "2026-01-01T00:00:00Z",
            &[],
        );
        let flat = crate::model::flatten_state(state);
        let zone = chrono::FixedOffset::east_opt(0).unwrap();
        build_level_rail(
            &rendered.unfolded_rows,
            &flat,
            plan,
            &rendered.header,
            Some(state),
            &zone,
            &model,
            "2026-01-01T00:00:00Z",
            host,
            &Default::default(),
        )
    }

    fn build_level_rail_for_expanded(
        plan: &PlanTree,
        state: &Value,
        host: &str,
        expanded_quick_steps: &std::collections::BTreeSet<String>,
    ) -> Vec<LevelItem> {
        let mut model = crate::model::RunModel::new();
        let rendered = crate::render::build(
            "do.yml",
            "test",
            plan,
            &mut model,
            Some(state),
            crate::model::ProcessState::Running,
            0.0,
            "2026-01-01T00:00:00Z",
            &[],
        );
        let flat = crate::model::flatten_state(state);
        let zone = chrono::FixedOffset::east_opt(0).unwrap();
        build_level_rail(
            &rendered.unfolded_rows,
            &flat,
            plan,
            &rendered.header,
            Some(state),
            &zone,
            &model,
            "2026-01-01T00:00:00Z",
            host,
            expanded_quick_steps,
        )
    }

    fn level_test_row(
        path: &str,
        depth: usize,
        kind: RowKind,
        status: StatusKind,
        has_children: bool,
    ) -> Row {
        Row {
            path: path.to_string(),
            depth,
            label: path.rsplit('.').next().unwrap().to_string(),
            kind,
            status: crate::model::RowStatus {
                kind: status,
                skip_reason: None,
                retrying: false,
            },
            duration_s: None,
            loop_progress: None,
            dim: None,
            has_children,
        }
    }

    fn each_tree_loop_doc() -> PlanTree {
        compile_doc(
            "interface:\n  inputs:\n    topics: {type: array, default: [\"cats\", \"dogs\"]}\neffects:\n  - name: drafts\n    type: loop\n    flow: tree\n    each: {in: input.topics, as: topic}\n    body:\n      - name: draft\n        type: tool\n        provider: shell\n        params: {command: echo}\n",
        )
    }

    #[test]
    fn band_lane_name_is_a_labelled_passs_own_label_with_no_pass_n_prefix() {
        let plan = each_tree_loop_doc();
        let state = serde_json::json!({
            "input": {"topics": ["cats", "dogs"]},
            "prime": {"value": null, "meta": {},
                "drafts": {"value": null, "meta": {"pass_labels": ["roof", null]}}}
        });
        let flat = flat_from(state.clone());
        let header = minimal_header();
        let model = crate::model::RunModel::new();
        let ctx = Ctx {
            flat: &flat,
            plan: &plan,
            unfolded_rows: &[],
            header: &header,
            state: Some(&state),
            model: &model,
            now: "2026-01-01T00:00:00Z",
        };
        let row = running_row("prime.drafts.iter_0");
        assert_eq!(band_lane_name(&row, &ctx), "roof");
    }

    #[test]
    fn band_lane_name_is_the_each_item_with_no_pass_n_prefix_once_unlabelled() {
        let plan = each_tree_loop_doc();
        let state = serde_json::json!({
            "input": {"topics": ["cats", "dogs"]},
            "prime": {"value": null, "meta": {},
                "drafts": {"value": null, "meta": {}}}
        });
        let flat = flat_from(state.clone());
        let header = minimal_header();
        let model = crate::model::RunModel::new();
        let ctx = Ctx {
            flat: &flat,
            plan: &plan,
            unfolded_rows: &[],
            header: &header,
            state: Some(&state),
            model: &model,
            now: "2026-01-01T00:00:00Z",
        };
        let row = running_row("prime.drafts.iter_0");
        assert_eq!(band_lane_name(&row, &ctx), "cats");
        let row = running_row("prime.drafts.iter_1");
        assert_eq!(band_lane_name(&row, &ctx), "dogs");
    }

    #[test]
    fn band_lane_name_falls_back_to_pass_n_once_the_each_item_isnt_plain_text() {
        let plan = compile_doc(
            "interface:\n  inputs:\n    topics: {type: array, default: [1, 2]}\neffects:\n  - name: drafts\n    type: loop\n    flow: tree\n    each: {in: input.topics, as: topic}\n    body:\n      - name: draft\n        type: tool\n        provider: shell\n        params: {command: echo}\n",
        );
        let state = serde_json::json!({
            "input": {"topics": [1, 2]},
            "prime": {"value": null, "meta": {},
                "drafts": {"value": null, "meta": {}}}
        });
        let flat = flat_from(state.clone());
        let header = minimal_header();
        let model = crate::model::RunModel::new();
        let ctx = Ctx {
            flat: &flat,
            plan: &plan,
            unfolded_rows: &[],
            header: &header,
            state: Some(&state),
            model: &model,
            now: "2026-01-01T00:00:00Z",
        };
        let row = running_row("prime.drafts.iter_0");
        assert_eq!(band_lane_name(&row, &ctx), "pass 1");
    }

    #[test]
    fn a_collapsed_sequential_loop_shows_its_pass_count_while_running() {
        let mut rounds =
            level_test_row("prime.rounds", 1, RowKind::Loop, StatusKind::Running, true);
        rounds.loop_progress = Some(crate::render::LoopProgress {
            done: 2,
            total: Some(6),
            eta_s: None,
        });
        let rows = vec![
            level_test_row("prime", 0, RowKind::Root, StatusKind::Running, true),
            rounds,
            level_test_row("prime.tail", 1, RowKind::Tool, StatusKind::Pending, false),
        ];
        let flat = BTreeMap::new();
        let plan = PlanTree::empty();
        let plan_for_header = PlanTree::empty();
        let mut header_model = crate::model::RunModel::new();
        let header = crate::render::build(
            "do.yml",
            "test",
            &plan_for_header,
            &mut header_model,
            None,
            crate::model::ProcessState::Running,
            0.0,
            "2026-01-01T00:00:00Z",
            &[],
        )
        .header;
        let model = crate::model::RunModel::new();
        let zone = chrono::FixedOffset::east_opt(0).unwrap();
        let items = build_level_rail(
            &rows,
            &flat,
            &plan,
            &header,
            None,
            &zone,
            &model,
            "2026-01-01T00:00:00Z",
            "prime",
            &Default::default(),
        );
        let loop_station = items
            .iter()
            .find_map(|it| match it {
                LevelItem::Station(s) if s.path == "prime.rounds" => Some(s),
                _ => None,
            })
            .expect("the loop's own collapsed station");
        assert_eq!(
            loop_station.headline,
            Headline::Text("3 of \u{2264}6".to_string())
        );
        // A loop that is not the chosen level never forks: no
        // `RailItem::Fork`/`Band` of its own anywhere in `items`.
        assert!(
            !items
                .iter()
                .any(|it| matches!(it, LevelItem::Fork(_) | LevelItem::Band(_)))
        );
    }

    /// DESIGN.md: a container whose only step is a parallel section
    /// draws that section's own station and band in its own place,
    /// chasing through every single-child wrapper on the way down --
    /// here `wrap`'s own one step, `prep`, is a tree `dynamic`.
    #[test]
    fn build_level_rail_draws_a_parallel_sections_band_behind_a_single_step_wrapper() {
        let plan = compile_doc_with_child(
            "effects:\n  - name: wrap\n    type: use\n    path: child.yml\n",
            r#"
effects:
  - name: prep
    type: dynamic
    flow: tree
    effects:
      - name: a
        type: tool
        provider: shell
        params: {command: sleep, args: ["1"], allowed_commands: ["sleep"]}
      - name: b
        type: tool
        provider: shell
        params: {command: sleep, args: ["1"], allowed_commands: ["sleep"]}
"#,
        );
        let rows = vec![
            level_test_row("prime", 0, RowKind::Root, StatusKind::Running, true),
            level_test_row("prime.wrap", 1, RowKind::Use, StatusKind::Running, true),
            level_test_row(
                "prime.wrap.prep",
                2,
                RowKind::Dynamic,
                StatusKind::Running,
                true,
            ),
            level_test_row(
                "prime.wrap.prep.a",
                3,
                RowKind::Tool,
                StatusKind::Done,
                false,
            ),
            level_test_row(
                "prime.wrap.prep.b",
                3,
                RowKind::Tool,
                StatusKind::Running,
                false,
            ),
        ];
        let flat = BTreeMap::new();
        let header = minimal_header();
        let model = crate::model::RunModel::new();
        let zone = chrono::FixedOffset::east_opt(0).unwrap();
        let items = build_level_rail(
            &rows,
            &flat,
            &plan,
            &header,
            None,
            &zone,
            &model,
            "2026-01-01T00:00:00Z",
            "prime",
            &Default::default(),
        );
        let band = items
            .iter()
            .find_map(|it| match it {
                LevelItem::Band(b) if b.path == "prime.wrap.prep" => Some(b),
                _ => None,
            })
            .expect("prep's own band, drawn in wrap's own place");
        assert_eq!(band.lanes.len(), 2);
        assert!(
            !items
                .iter()
                .any(|it| matches!(it, LevelItem::Station(s) if s.path == "prime.wrap")),
            "wrap's own plain station must not also appear once its band draws instead"
        );
    }

    /// DESIGN.md: a parallel section that is a level of its own (a
    /// sequential loop's own pass here, whose single-op body merges
    /// the pass's own row into the tree `dynamic` directly) draws
    /// only its own station and band as this level's whole rail --
    /// never its own lanes' content as if they were this level's
    /// own further stations.
    #[test]
    fn build_level_rail_at_a_parallel_sections_own_path_draws_only_its_station_and_band() {
        let plan = compile_doc(
            r#"
effects:
  - name: rounds
    type: loop
    while: {mode: cel, expr: "state.iter.count < 2"}
    max_iterations: 3
    body:
      - name: prep
        type: dynamic
        flow: tree
        effects:
          - name: a
            type: tool
            provider: shell
            params: {command: sleep, args: ["1"], allowed_commands: ["sleep"]}
          - name: b
            type: tool
            provider: shell
            params: {command: sleep, args: ["1"], allowed_commands: ["sleep"]}
"#,
        );
        let rows = vec![
            level_test_row("prime", 0, RowKind::Root, StatusKind::Running, true),
            level_test_row("prime.rounds", 1, RowKind::Loop, StatusKind::Running, true),
            level_test_row(
                "prime.rounds.iter_0",
                2,
                RowKind::Unknown,
                StatusKind::Running,
                true,
            ),
            level_test_row(
                "prime.rounds.iter_0.prep",
                3,
                RowKind::Dynamic,
                StatusKind::Running,
                true,
            ),
            level_test_row(
                "prime.rounds.iter_0.prep.a",
                4,
                RowKind::Tool,
                StatusKind::Done,
                false,
            ),
            level_test_row(
                "prime.rounds.iter_0.prep.b",
                4,
                RowKind::Tool,
                StatusKind::Running,
                false,
            ),
        ];
        let flat = BTreeMap::new();
        let header = minimal_header();
        let model = crate::model::RunModel::new();
        let zone = chrono::FixedOffset::east_opt(0).unwrap();
        let items = build_level_rail(
            &rows,
            &flat,
            &plan,
            &header,
            None,
            &zone,
            &model,
            "2026-01-01T00:00:00Z",
            "prime.rounds.iter_0.prep",
            &Default::default(),
        );
        assert!(
            matches!(&items[0], LevelItem::Station(s) if s.path == "prime.rounds.iter_0.prep"),
            "{items:?}"
        );
        assert!(
            matches!(&items[1], LevelItem::Band(b) if b.path == "prime.rounds.iter_0.prep" && b.lanes.len() == 2),
            "{items:?}"
        );
        assert_eq!(
            items.len(),
            2,
            "nothing else -- never the lanes' own content drawn again as further stations"
        );
    }

    /// `build_level_band` never merges a parallel section's own
    /// lanes into one row the way `merge_quick_level_steps` merges
    /// plain siblings (the test just above: two finished lanes stay
    /// two `BandLane`s) -- `flow_level_quick_group` must agree, or
    /// `enter` on a finished lane wrongly arms `App::flow_quick_
    /// open_target` for a group the band never actually draws
    /// merged, doing nothing visible on the first press.
    #[test]
    fn flow_level_quick_group_never_merges_a_parallel_sections_own_lanes() {
        let plan = compile_doc(
            r#"
effects:
  - name: fan
    type: dynamic
    flow: tree
    effects:
      - name: a
        type: tool
        provider: shell
        params: {command: echo}
      - name: b
        type: tool
        provider: shell
        params: {command: echo}
"#,
        );
        let quick_row = |path: &str, depth: usize, has_children: bool| Row {
            path: path.to_string(),
            depth,
            label: path.rsplit('.').next().unwrap().to_string(),
            kind: if has_children {
                RowKind::Dynamic
            } else {
                RowKind::Tool
            },
            status: crate::model::RowStatus {
                kind: StatusKind::Done,
                skip_reason: None,
                retrying: false,
            },
            duration_s: Some(0.3),
            loop_progress: None,
            dim: None,
            has_children,
        };
        let rows = vec![
            level_test_row("prime", 0, RowKind::Root, StatusKind::Done, true),
            quick_row("prime.fan", 1, true),
            quick_row("prime.fan.a", 2, false),
            quick_row("prime.fan.b", 2, false),
        ];
        assert!(
            !flow_level_quick_group(&rows, &plan, "prime.fan", "prime.fan.a"),
            "a parallel section's own lanes never merge into one quick-steps row, \
             even once both finish inside a second"
        );
    }

    /// A sequential loop whose one pass bottoms out at a parallel
    /// section is still one station on its own parent's rail: the
    /// chain never floors through the loop itself to draw the
    /// section's band in the loop's own place.
    #[test]
    fn build_level_rail_keeps_a_sequential_loops_own_station_with_one_pass_ending_at_a_parallel_section()
     {
        let plan = compile_doc(
            r#"
effects:
  - name: rounds
    type: loop
    while: {mode: cel, expr: "state.iter.count < 2"}
    max_iterations: 3
    body:
      - name: prep
        type: dynamic
        flow: tree
        effects:
          - name: a
            type: tool
            provider: shell
            params: {command: sleep, args: ["1"], allowed_commands: ["sleep"]}
          - name: b
            type: tool
            provider: shell
            params: {command: sleep, args: ["1"], allowed_commands: ["sleep"]}
"#,
        );
        let rows = vec![
            level_test_row("prime", 0, RowKind::Root, StatusKind::Running, true),
            level_test_row("prime.rounds", 1, RowKind::Loop, StatusKind::Running, true),
            level_test_row(
                "prime.rounds.iter_0",
                2,
                RowKind::Unknown,
                StatusKind::Running,
                true,
            ),
            level_test_row(
                "prime.rounds.iter_0.prep",
                3,
                RowKind::Dynamic,
                StatusKind::Running,
                true,
            ),
            level_test_row(
                "prime.rounds.iter_0.prep.a",
                4,
                RowKind::Tool,
                StatusKind::Done,
                false,
            ),
            level_test_row(
                "prime.rounds.iter_0.prep.b",
                4,
                RowKind::Tool,
                StatusKind::Running,
                false,
            ),
        ];
        let flat = BTreeMap::new();
        let header = minimal_header();
        let model = crate::model::RunModel::new();
        let zone = chrono::FixedOffset::east_opt(0).unwrap();
        let items = build_level_rail(
            &rows,
            &flat,
            &plan,
            &header,
            None,
            &zone,
            &model,
            "2026-01-01T00:00:00Z",
            "prime",
            &Default::default(),
        );
        assert!(
            items
                .iter()
                .any(|it| matches!(it, LevelItem::Station(s) if s.path == "prime.rounds")),
            "the loop's own station must still draw: {items:?}"
        );
        assert!(
            !items
                .iter()
                .any(|it| matches!(it, LevelItem::Band(b) if b.path == "prime.rounds.iter_0.prep")),
            "the pass's own parallel section must not float up into the loop's place: {items:?}"
        );
    }

    /// DESIGN.md §6.3g: a tree each-loop's own waiting passes, one
    /// lane per undispatched index, built from the set of paths
    /// already present rather than a fresh scan of `lanes` per
    /// candidate pass, so the 5000-pass band below stays fast: a
    /// scan-per-candidate walk measures at about 80ms for the same
    /// band, well past the bound this asserts.
    #[test]
    fn a_tree_each_loops_waiting_band_of_5000_passes_stays_near_linear() {
        fn band_of(total: u64) -> (Vec<LevelItem>, std::time::Duration) {
            let mut drafts =
                level_test_row("prime.drafts", 0, RowKind::Loop, StatusKind::Running, true);
            drafts.loop_progress = Some(crate::render::LoopProgress {
                done: 0,
                total: Some(total),
                eta_s: None,
            });
            let rows = vec![
                drafts,
                level_test_row(
                    "prime.drafts.iter_0",
                    1,
                    RowKind::Tool,
                    StatusKind::Done,
                    false,
                ),
            ];
            let plan = PlanTree::empty();
            let flat = BTreeMap::new();
            let header = minimal_header();
            let model = crate::model::RunModel::new();
            let ctx = Ctx {
                flat: &flat,
                plan: &plan,
                unfolded_rows: &rows,
                header: &header,
                state: None,
                model: &model,
                now: "2026-01-01T00:00:00Z",
            };
            let t0 = std::time::Instant::now();
            let (items, _) = build_level_band(&rows, 0, 0, &ctx, &Default::default());
            (items, t0.elapsed())
        }
        fn lane_count(items: &[LevelItem]) -> usize {
            match &items[1] {
                LevelItem::Band(b) => b.lanes.len(),
                other => panic!("expected a band, got {other:?}"),
            }
        }

        fn fastest_of_five(total: u64) -> (Vec<LevelItem>, std::time::Duration) {
            let mut fastest = band_of(total);
            for _ in 0..4 {
                let run = band_of(total);
                if run.1 < fastest.1 {
                    fastest = run;
                }
            }
            fastest
        }

        let (small_items, small) = fastest_of_five(500);
        assert_eq!(lane_count(&small_items), 500);
        let (large_items, large) = fastest_of_five(5000);
        assert_eq!(lane_count(&large_items), 5000);

        eprintln!("tree each-loop waiting band: 500 passes = {small:?}, 5000 passes = {large:?}");
        assert!(
            large.as_millis() < 30,
            "the fastest of five 5000-pass band builds took {large:?}; a scan-per-candidate \
             walk over the lanes already pushed costs about 80ms on the same band, so this \
             bound catches that regardless of how fast the machine running it is"
        );
    }

    /// `cof`'s live state can lag `--events` by up to a
    /// second -- the loop's own collapsed station reads the pass
    /// `--events` has already started, even while the state snapshot
    /// still reads the previous one's own `done` count.
    #[test]
    fn a_collapsed_sequential_loops_pass_count_follows_events_ahead_of_state() {
        let mut rounds =
            level_test_row("prime.rounds", 1, RowKind::Loop, StatusKind::Running, true);
        rounds.loop_progress = Some(crate::render::LoopProgress {
            done: 0,
            total: Some(3),
            eta_s: None,
        });
        let rows = vec![
            level_test_row("prime", 0, RowKind::Root, StatusKind::Running, true),
            rounds,
        ];
        let flat = BTreeMap::new();
        let plan = PlanTree::empty();
        let plan_for_header = PlanTree::empty();
        let mut header_model = crate::model::RunModel::new();
        let header = crate::render::build(
            "do.yml",
            "test",
            &plan_for_header,
            &mut header_model,
            None,
            crate::model::ProcessState::Running,
            0.0,
            "2026-01-01T00:00:00Z",
            &[],
        )
        .header;
        let mut model = crate::model::RunModel::new();
        model.observe_event(&crate::observe::Event::Start {
            ts: "2026-01-01T00:00:01Z".to_string(),
            id: None,
            path: "prime.rounds.iter_1.step".to_string(),
            label: None,
        });
        let zone = chrono::FixedOffset::east_opt(0).unwrap();
        let items = build_level_rail(
            &rows,
            &flat,
            &plan,
            &header,
            None,
            &zone,
            &model,
            "2026-01-01T00:00:01Z",
            "prime",
            &Default::default(),
        );
        let loop_station = items
            .iter()
            .find_map(|it| match it {
                LevelItem::Station(s) if s.path == "prime.rounds" => Some(s),
                _ => None,
            })
            .expect("the loop's own collapsed station");
        assert_eq!(
            loop_station.headline,
            Headline::Text("2 of \u{2264}3".to_string())
        );
    }

    #[test]
    fn a_collapsed_sequential_loop_shows_how_many_passes_it_ran_once_ended() {
        let mut rounds = level_test_row("prime.rounds", 1, RowKind::Loop, StatusKind::Done, true);
        rounds.loop_progress = Some(crate::render::LoopProgress {
            done: 2,
            total: Some(3),
            eta_s: None,
        });
        let rows = vec![
            level_test_row("prime", 0, RowKind::Root, StatusKind::Running, true),
            rounds,
            level_test_row("prime.tail", 1, RowKind::Tool, StatusKind::Running, false),
        ];
        let mut flat = BTreeMap::new();
        flat.insert(
            "prime.rounds".to_string(),
            NodeMeta {
                created_at: None,
                completed_at: Some("2026-01-01T00:00:02Z".to_string()),
                error: None,
                branch: None,
                progress_done: None,
                progress_total: None,
                progress_eta_s: None,
                live: None,
                prompt_live: None,
                tool_live: None,
                value: crate::model::test_value(serde_json::json!({"iterations": 2})),
                meta: crate::model::test_value(serde_json::json!({})),
            },
        );
        let plan = PlanTree::empty();
        let plan_for_header = PlanTree::empty();
        let mut header_model = crate::model::RunModel::new();
        let header = crate::render::build(
            "do.yml",
            "test",
            &plan_for_header,
            &mut header_model,
            None,
            crate::model::ProcessState::Running,
            0.0,
            "2026-01-01T00:00:00Z",
            &[],
        )
        .header;
        let model = crate::model::RunModel::new();
        let zone = chrono::FixedOffset::east_opt(0).unwrap();
        let items = build_level_rail(
            &rows,
            &flat,
            &plan,
            &header,
            None,
            &zone,
            &model,
            "2026-01-01T00:00:00Z",
            "prime",
            &Default::default(),
        );
        let loop_station = items
            .iter()
            .find_map(|it| match it {
                LevelItem::Station(s) if s.path == "prime.rounds" => Some(s),
                _ => None,
            })
            .expect("the loop's own collapsed station");
        assert_eq!(
            loop_station.headline,
            Headline::Text("2 passes".to_string())
        );
    }

    #[test]
    fn two_or_more_consecutive_quick_steps_merge_into_one_station_with_a_count() {
        let plan = compile_doc(
            r#"
effects:
  - name: a
    type: tool
    provider: shell
    params: {command: echo, args: ["a"], allowed_commands: ["echo"]}
  - name: b
    type: tool
    provider: shell
    params: {command: echo, args: ["b"], allowed_commands: ["echo"]}
  - name: c
    type: tool
    provider: shell
    params: {command: echo, args: ["c"], allowed_commands: ["echo"]}
"#,
        );
        let quick = |start: &str, end: &str| serde_json::json!({"meta": {"created_at": start, "completed_at": end}, "value": "ok"});
        let state = serde_json::json!({
            "prime": {
                "meta": {"created_at": "2026-01-01T00:00:00Z"},
                "a": quick("2026-01-01T00:00:00.0Z", "2026-01-01T00:00:00.3Z"),
                "b": quick("2026-01-01T00:00:00.3Z", "2026-01-01T00:00:00.8Z"),
                "c": quick("2026-01-01T00:00:00.8Z", "2026-01-01T00:00:01.0Z"),
            }
        });
        let items = build_level_rail_for(&plan, &state, "prime");
        let stations: Vec<&Station> = items
            .iter()
            .filter_map(|it| match it {
                LevelItem::Station(s) if !s.is_edge => Some(s),
                _ => None,
            })
            .collect();
        assert_eq!(stations.len(), 1, "{stations:?}");
        assert_eq!(stations[0].name, "a \u{b7}3");
        assert_eq!(stations[0].path, "prime.a");
        assert_eq!(
            stations[0].headline,
            Headline::Duration(1.0),
            "{:?}",
            stations[0].headline
        );
    }

    /// Issue #863: once `enter` has opened a merged quick-steps
    /// station in place (`prime.a` in `expanded_quick_steps`), the
    /// level's own rail draws its three steps as their own stations
    /// again instead of the one merged count: `merge_quick_level_
    /// steps` leaves a run whose first step's own path is in that
    /// set exactly as it is, drawn as its own stations instead.
    #[test]
    fn an_opened_quick_steps_group_draws_as_its_own_stations_again() {
        let plan = compile_doc(
            r#"
effects:
  - name: a
    type: tool
    provider: shell
    params: {command: echo, args: ["a"], allowed_commands: ["echo"]}
  - name: b
    type: tool
    provider: shell
    params: {command: echo, args: ["b"], allowed_commands: ["echo"]}
  - name: c
    type: tool
    provider: shell
    params: {command: echo, args: ["c"], allowed_commands: ["echo"]}
"#,
        );
        let quick = |start: &str, end: &str| serde_json::json!({"meta": {"created_at": start, "completed_at": end}, "value": "ok"});
        let state = serde_json::json!({
            "prime": {
                "meta": {"created_at": "2026-01-01T00:00:00Z"},
                "a": quick("2026-01-01T00:00:00.0Z", "2026-01-01T00:00:00.3Z"),
                "b": quick("2026-01-01T00:00:00.3Z", "2026-01-01T00:00:00.8Z"),
                "c": quick("2026-01-01T00:00:00.8Z", "2026-01-01T00:00:01.0Z"),
            }
        });
        let mut expanded = std::collections::BTreeSet::new();
        expanded.insert("prime.a".to_string());
        let items = build_level_rail_for_expanded(&plan, &state, "prime", &expanded);
        let stations: Vec<&Station> = items
            .iter()
            .filter_map(|it| match it {
                LevelItem::Station(s) if !s.is_edge => Some(s),
                _ => None,
            })
            .collect();
        assert_eq!(
            stations.iter().map(|s| s.path.as_str()).collect::<Vec<_>>(),
            vec!["prime.a", "prime.b", "prime.c"],
            "{stations:?}"
        );
    }

    #[test]
    fn a_tree_dynamics_own_trailing_finally_step_continues_on_the_main_row() {
        let plan = compile_doc(
            r#"
effects:
  - name: prep
    type: dynamic
    flow: tree
    effects:
      - name: a
        type: tool
        provider: shell
        params: {command: sleep, args: ["1"], allowed_commands: ["sleep"]}
      - name: b
        type: tool
        provider: shell
        params: {command: sleep, args: ["1"], allowed_commands: ["sleep"]}
    finally:
      - name: ready
        type: tool
        provider: shell
        params: {command: sleep, args: ["1"], allowed_commands: ["sleep"]}
"#,
        );
        let state = serde_json::json!({
            "prime": {
                "meta": {"created_at": "2026-01-01T00:00:00Z"},
                "prep": {
                    "meta": {"created_at": "2026-01-01T00:00:00Z"},
                    "a": {"meta": {"created_at": "2026-01-01T00:00:00Z", "completed_at": "2026-01-01T00:00:01Z"}, "value": "ok"},
                    "b": {"meta": {"created_at": "2026-01-01T00:00:00Z"}, "value": "ok"},
                    "ready": {"meta": {"created_at": null}}
                }
            }
        });
        let items = build_level_rail_for(&plan, &state, "prime");
        let kinds: Vec<&str> = items
            .iter()
            .map(|it| match it {
                LevelItem::Station(s) if s.is_edge && s.name == "Start" => "start",
                LevelItem::Station(s) if s.is_edge && s.name == "End" => "end",
                LevelItem::Station(s) => {
                    if s.path == "prime.prep" {
                        "prep station"
                    } else if s.path == "prime.prep.ready" {
                        "ready station"
                    } else {
                        "other station"
                    }
                }
                LevelItem::Band(b) if b.path == "prime.prep" => "prep band",
                LevelItem::Band(_) => "other band",
                LevelItem::Fork(_) => "fork",
            })
            .collect();
        assert_eq!(
            kinds,
            vec!["start", "prep station", "prep band", "ready station", "end"],
            "{items:?}"
        );
        let band = items
            .iter()
            .find_map(|it| match it {
                LevelItem::Band(b) => Some(b),
                _ => None,
            })
            .expect("the dynamic's own band");
        assert_eq!(band.lanes.len(), 2);
        assert_eq!(band.lanes[0].path, "prime.prep.a");
        assert_eq!(band.lanes[1].path, "prime.prep.b");
        assert!(matches!(
            band.lanes[0].progress,
            BandProgress::Finished { .. }
        ));
        assert!(matches!(
            band.lanes[1].progress,
            BandProgress::Active { .. }
        ));
        // Issue #863: `b` is a single-step branch with no inner
        // station of its own -- its own progress text reads its
        // elapsed time alone, never its own name a second time.
        match &band.lanes[1].progress {
            BandProgress::Active {
                inner_station,
                figure,
                ..
            } => {
                assert_eq!(inner_station, &None);
                assert_eq!(figure, "0.0s");
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn flow_level_band_lane_paths_orders_a_running_lane_before_a_finished_one() {
        let plan = compile_doc(
            r#"
effects:
  - name: prep
    type: dynamic
    flow: tree
    effects:
      - name: a
        type: tool
        provider: shell
        params: {command: sleep, args: ["1"], allowed_commands: ["sleep"]}
      - name: b
        type: tool
        provider: shell
        params: {command: sleep, args: ["1"], allowed_commands: ["sleep"]}
"#,
        );
        let state = serde_json::json!({
            "prime": {
                "meta": {"created_at": "2026-01-01T00:00:00Z"},
                "prep": {
                    "meta": {"created_at": "2026-01-01T00:00:00Z"},
                    "a": {"meta": {"created_at": "2026-01-01T00:00:00Z", "completed_at": "2026-01-01T00:00:01Z"}, "value": "ok"},
                    "b": {"meta": {"created_at": "2026-01-01T00:00:00Z"}, "value": "ok"}
                }
            }
        });
        let items = build_level_rail_for(&plan, &state, "prime");
        // `a` is finished and drawn first in `band.lanes` (plan
        // order); `b` is still running. The band draws running
        // lanes first, so `↑↓`'s own path list must put `b` ahead
        // of `a` too.
        assert_eq!(
            flow_level_band_lane_paths(&items),
            vec!["prime.prep.b", "prime.prep.a"]
        );
    }

    #[test]
    fn a_parallel_sections_branch_that_is_a_container_names_its_own_running_step() {
        let plan = compile_doc(
            r#"
effects:
  - name: prep
    type: dynamic
    flow: tree
    effects:
      - name: lint
        type: dynamic
        effects:
          - name: scan
            type: tool
            provider: shell
            params: {command: sleep, args: ["1"], allowed_commands: ["sleep"]}
      - name: fetch
        type: tool
        provider: shell
        params: {command: sleep, args: ["1"], allowed_commands: ["sleep"]}
"#,
        );
        let state = serde_json::json!({
            "prime": {
                "meta": {"created_at": "2026-01-01T00:00:00Z"},
                "prep": {
                    "meta": {"created_at": "2026-01-01T00:00:00Z"},
                    "lint": {
                        "value": null,
                        "meta": {"created_at": "2026-01-01T00:00:00Z"},
                        "scan": {"meta": {"created_at": "2026-01-01T00:00:00Z"}, "value": null}
                    },
                    "fetch": {"meta": {"created_at": "2026-01-01T00:00:00Z"}, "value": null}
                }
            }
        });
        let items = build_level_rail_for(&plan, &state, "prime");
        let band = items
            .iter()
            .find_map(|it| match it {
                LevelItem::Band(b) => Some(b),
                _ => None,
            })
            .expect("the dynamic's own band");
        let lint = band
            .lanes
            .iter()
            .find(|l| l.name == "lint")
            .expect("the lint branch's own lane");
        // Issue #863: `lint` is a container with its own running step
        // (`scan`) inside it -- unlike a single-step branch, this
        // lane's own progress text names that inner step.
        match &lint.progress {
            BandProgress::Active {
                inner_station,
                figure,
                ..
            } => {
                assert_eq!(inner_station.as_deref(), Some("scan"));
                assert!(figure.ends_with('s'), "{figure:?}");
            }
            other => panic!("{other:?}"),
        }
    }
    #[test]
    fn a_decision_keeps_its_own_station_and_fork_at_the_chosen_level() {
        let plan = compile_doc(
            r#"
effects:
  - name: gate
    type: if
    if: {mode: cel, expr: "state.input.x"}
    then:
      - name: reply
        type: tool
        provider: shell
        params: {command: sleep, args: ["1"], allowed_commands: ["sleep"]}
  - name: tail
    type: tool
    provider: shell
    params: {command: sleep, args: ["1"], allowed_commands: ["sleep"]}
"#,
        );
        let state = serde_json::json!({
            "prime": {
                "meta": {"created_at": "2026-01-01T00:00:00Z"},
                "gate": {
                    "meta": {"created_at": "2026-01-01T00:00:00Z", "completed_at": "2026-01-01T00:00:00Z", "branch": "then"},
                    "reply": {"meta": {"created_at": "2026-01-01T00:00:00Z"}, "value": "ok"}
                }
            }
        });
        let items = build_level_rail_for(&plan, &state, "prime");
        assert!(items.iter().any(|it| matches!(it, LevelItem::Station(s) if s.path == "prime.gate" && s.row_kind == RowKind::If)));
        assert!(
            items
                .iter()
                .any(|it| matches!(it, LevelItem::Fork(f) if f.path == "prime.gate"))
        );
    }

    /// Issue #863: an unnamed `if` writes no row of its own
    /// ([`build_level`]'s own doc comment) -- the level's own rail
    /// must splice its decision in the same way the flat rail
    /// already does, never let its taken branch's step float up as
    /// a bare top-level station with no decision in front of it.
    #[test]
    fn an_unnamed_decision_keeps_its_own_station_and_fork_at_the_chosen_level() {
        let plan = compile_doc(
            r#"
effects:
  - type: if
    if: {mode: cel, expr: "false"}
    then:
      - name: a_then
        type: tool
        provider: shell
        params: {command: sleep, args: ["0.1"], allowed_commands: ["sleep"]}
  - type: if
    if: {mode: cel, expr: "true"}
    then:
      - name: b_then
        type: tool
        provider: shell
        params: {command: sleep, args: ["0.1"], allowed_commands: ["sleep"]}
"#,
        );
        let state = serde_json::json!({
            "prime": {
                "meta": {"created_at": "2026-01-01T00:00:00Z", "completed_at": "2026-01-01T00:00:00Z"},
                "b_then": {
                    "meta": {"created_at": "2026-01-01T00:00:00Z", "completed_at": "2026-01-01T00:00:00Z"},
                    "value": "ok"
                }
            }
        });
        let items = build_level_rail_for(&plan, &state, "prime");
        let decision_paths: Vec<&str> = items
            .iter()
            .filter_map(|it| match it {
                LevelItem::Station(s) if s.row_kind == RowKind::If => Some(s.path.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(
            decision_paths.len(),
            2,
            "expected both unnamed ifs to keep their own decision station: {items:?}"
        );
        assert!(
            !items.iter().any(
                |it| matches!(it, LevelItem::Station(s) if s.path == "prime.a_then" || s.path == "prime.b_then")
            ),
            "a taken branch's own step must only ever draw inside its decision's fork, never as a bare top-level station: {items:?}"
        );
        assert!(
            items
                .iter()
                .any(|it| matches!(it, LevelItem::Fork(f) if f.lanes.iter().any(|l| lane_owns(l, "prime.b_then")))),
            "expected b's own taken lane to hold its real step: {items:?}"
        );
    }

    /// Issue #635's own vacuous-else shape (ported for #779's unit
    /// test below): `a`'s taken branch is an `else` with no steps at
    /// all, so neither of its own branches ever gets a real node --
    /// only a later sibling resolving first can prove `a` is settled.
    fn vacuous_else_unnamed_if_yaml(a: &str, b: &str) -> String {
        // Issue #797: `a`'s `else: []` is explicit here (`b`'s stays
        // absent) -- `a` is the decision that actually settles
        // through the vacuous-else case below, so an explicit empty
        // `else` list must settle the same way no `else` key at all
        // does on the one decision this document's own assertions
        // actually cover.
        format!(
            "effects:\n  - type: if\n    if: {{mode: cel, expr: \"false\"}}\n    then:\n      - name: {a}_then\n        type: tool\n        provider: json\n        params: {{mode: parse, input: \"\\\"x\\\"\"}}\n    else: []\n  - type: if\n    if: {{mode: cel, expr: \"true\"}}\n    then:\n      - name: {b}_then\n        type: tool\n        provider: json\n        params: {{mode: parse, input: \"\\\"x\\\"\"}}\n"
        )
    }

    /// Issue #779: two unnamed `if`s, `a` then `b`, on one host --
    /// `a` takes an `else` with no steps in it, so neither of its own
    /// branches ever gets a real row of its own, while `b` takes a
    /// branch with a real step. `rows` is built by hand here, never
    /// through `render::build`/`RunModel`'s own status inference
    /// (whose own chain-flow heuristic would otherwise guess `a_then`
    /// `LikelyRunning` the moment nothing else in the document is,
    /// manufacturing evidence this test must not have) -- `a_then`'s
    /// row stays `Pending` throughout, the same as a real run leaves
    /// an untaken, empty-sided branch with no node at all.
    ///
    /// The rail must draw `a`'s decision before `b`'s, in plan order,
    /// both before and after `b_then` resolves -- never after, the
    /// reverse plan order issue #779 reports.
    #[test]
    fn an_unnamed_if_with_no_evidence_keeps_its_plan_position() {
        let plan = compile_doc(&vacuous_else_unnamed_if_yaml("a", "b"));
        let header = minimal_header();
        let model = crate::model::RunModel::new();
        let zone = chrono::FixedOffset::east_opt(0).unwrap();
        let root_row = Row {
            path: "prime".to_string(),
            depth: 0,
            label: "prime".to_string(),
            kind: RowKind::Root,
            status: crate::model::RowStatus {
                kind: StatusKind::Running,
                skip_reason: None,
                retrying: false,
            },
            duration_s: None,
            loop_progress: None,
            dim: None,
            has_children: true,
        };
        let a_then_row = Row {
            path: "prime.a_then".to_string(),
            depth: 1,
            label: "a_then".to_string(),
            kind: RowKind::Tool,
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
        let mut b_then_row = a_then_row.clone();
        b_then_row.path = "prime.b_then".to_string();
        b_then_row.label = "b_then".to_string();

        // Before `b` resolves: neither decision has any evidence at
        // all -- both must still draw in plan order, `a` then `b`.
        let before_state = serde_json::json!({
            "prime": {"value": null, "meta": {"created_at": "t0", "completed_at": null}}
        });
        let before_flat = flat_from(before_state.clone());
        let before_rows = vec![root_row.clone(), a_then_row.clone(), b_then_row.clone()];
        let before_rail = build_rail(
            &before_rows,
            &before_flat,
            &plan,
            &header,
            Some(&before_state),
            &zone,
            &model,
            "2026-01-01T00:00:00Z",
        );
        assert_eq!(
            lane_stations(&before_rail, None),
            vec![
                "prime".to_string(),
                "prime.__if".to_string(),
                "prime.a_then".to_string(),
                "prime.__if_1".to_string(),
                "prime.b_then".to_string(),
            ]
        );

        // After `b` resolves (its own `then` step ran) while `a`
        // still has no evidence of its own: `a`'s decision must keep
        // drawing *before* `b`'s, never after. `b_then`'s own row
        // comes *before* `a_then`'s here, matching `render::build`'s
        // real row order once one has a real timestamp and the other
        // doesn't (`child_segments`'s own earliest-evidence sort) --
        // exactly the ordering issue #779 reports, `a`'s decision
        // without any evidence of its own sitting behind a later
        // sibling's real row.
        let mut b_then_done = b_then_row.clone();
        b_then_done.status.kind = StatusKind::Done;
        b_then_done.duration_s = Some(0.0);
        let after_state = serde_json::json!({
            "prime": {"value": null, "meta": {"created_at": "t0", "completed_at": null},
                "b_then": {"value": "x", "meta": {"created_at": "t0", "completed_at": "t1"}}}
        });
        let after_flat = flat_from(after_state.clone());
        let after_rows = vec![root_row, b_then_done, a_then_row];
        let after_rail = build_rail(
            &after_rows,
            &after_flat,
            &plan,
            &header,
            Some(&after_state),
            &zone,
            &model,
            "2026-01-01T00:00:00Z",
        );
        assert_eq!(
            lane_stations(&after_rail, None),
            vec![
                "prime".to_string(),
                "prime.__if".to_string(),
                "prime.__if_1".to_string(),
                "prime.b_then".to_string(),
            ],
            "a's decision (`.__if`) must still draw before b's (`.__if_1`), never after it"
        );
    }

    /// Both #797 shapes share this document -- an `if` with a real
    /// step on each branch, followed by a plain `b_step` sibling --
    /// and differ only in which rows the hand-built test around each
    /// one actually gives `a_then`/`a_else`: still `Pending` for
    /// shape 1 (no node of either branch has ever run), or `Done`
    /// with no timestamp of its own for shape 2 (the branch actually
    /// ran, but sorts after `b_step` anyway).
    fn if_with_both_branches_and_a_later_sibling_yaml() -> String {
        "effects:\n  - type: if\n    if: {mode: cel, expr: \"true\"}\n    then:\n      - name: a_then\n        type: tool\n        provider: json\n        params: {mode: parse, input: \"\\\"x\\\"\"}\n    else:\n      - name: a_else\n        type: tool\n        provider: json\n        params: {mode: parse, input: \"\\\"y\\\"\"}\n  - name: b_step\n    type: tool\n    provider: json\n    params: {mode: parse, input: \"\\\"z\\\"\"}\n"
            .to_string()
    }

    /// Issue #797 shape 1: while `a`'s decision is still pending,
    /// its own `then`/`else` rows must not draw a second time, as
    /// plain stations, after `b_step` -- the later sibling that
    /// proves `a`'s plan position and triggers the splice ahead of
    /// it (`build_level`'s own early-splice loop).
    #[test]
    fn a_pending_decision_hides_its_own_branch_rows_once_spliced() {
        let plan = compile_doc(&if_with_both_branches_and_a_later_sibling_yaml());
        let header = minimal_header();
        let model = crate::model::RunModel::new();
        let zone = chrono::FixedOffset::east_opt(0).unwrap();
        let root_row = Row {
            path: "prime".to_string(),
            depth: 0,
            label: "prime".to_string(),
            kind: RowKind::Root,
            status: crate::model::RowStatus {
                kind: StatusKind::Running,
                skip_reason: None,
                retrying: false,
            },
            duration_s: None,
            loop_progress: None,
            dim: None,
            has_children: true,
        };
        let mut b_step_row = root_row.clone();
        b_step_row.path = "prime.b_step".to_string();
        b_step_row.depth = 1;
        b_step_row.label = "b_step".to_string();
        b_step_row.kind = RowKind::Tool;
        b_step_row.status.kind = StatusKind::Done;
        b_step_row.duration_s = Some(0.0);
        b_step_row.has_children = false;
        let mut a_then_row = b_step_row.clone();
        a_then_row.path = "prime.a_then".to_string();
        a_then_row.label = "a_then".to_string();
        a_then_row.status.kind = StatusKind::Pending;
        a_then_row.duration_s = None;
        let mut a_else_row = a_then_row.clone();
        a_else_row.path = "prime.a_else".to_string();
        a_else_row.label = "a_else".to_string();

        // Row order matches `render::child_segments`'s own tie-break:
        // `b_step` has a real `created_at`, `a_then`/`a_else` have
        // none, so `b_step` sorts ahead of both.
        let rows = vec![root_row, b_step_row, a_then_row, a_else_row];
        let state = serde_json::json!({
            "prime": {"value": null, "meta": {"created_at": "t0", "completed_at": null},
                "b_step": {"value": "z", "meta": {"created_at": "t0", "completed_at": "t1"}}}
        });
        let flat = flat_from(state.clone());
        let rail = build_rail(
            &rows,
            &flat,
            &plan,
            &header,
            Some(&state),
            &zone,
            &model,
            "2026-01-01T00:00:00Z",
        );
        assert_eq!(
            lane_stations(&rail, None),
            vec![
                "prime".to_string(),
                "prime.__if".to_string(),
                "prime.b_step".to_string()
            ],
            "a's own then/else rows must not draw again as plain stations after b_step"
        );
    }

    /// Issue #797 shape 2: `a`'s own branch (`a_then`) already ran,
    /// but its row carries no evidence of its own, so it sorts after
    /// `b_step`'s real row -- the splice must skip `a` at `b_step`'s
    /// row (its own branch already started) and place it once the
    /// walk reaches `a_then`'s own row instead, with a real taken
    /// lane rather than an empty one.
    #[test]
    fn a_spliced_decisions_started_branch_still_draws_its_own_row() {
        let plan = compile_doc(&if_with_both_branches_and_a_later_sibling_yaml());
        let header = minimal_header();
        let model = crate::model::RunModel::new();
        let zone = chrono::FixedOffset::east_opt(0).unwrap();
        let root_row = Row {
            path: "prime".to_string(),
            depth: 0,
            label: "prime".to_string(),
            kind: RowKind::Root,
            status: crate::model::RowStatus {
                kind: StatusKind::Running,
                skip_reason: None,
                retrying: false,
            },
            duration_s: None,
            loop_progress: None,
            dim: None,
            has_children: true,
        };
        let mut b_step_row = root_row.clone();
        b_step_row.path = "prime.b_step".to_string();
        b_step_row.depth = 1;
        b_step_row.label = "b_step".to_string();
        b_step_row.kind = RowKind::Tool;
        b_step_row.status.kind = StatusKind::Done;
        b_step_row.duration_s = Some(0.0);
        b_step_row.has_children = false;
        let mut a_then_row = b_step_row.clone();
        a_then_row.path = "prime.a_then".to_string();
        a_then_row.label = "a_then".to_string();
        // Started, but with no `created_at` of its own -- it sorts
        // after `b_step` in `rows`, same as a real run can leave a
        // just-started step before its first evidence lands.
        a_then_row.duration_s = None;

        let rows = vec![root_row, b_step_row, a_then_row];
        let state = serde_json::json!({
            "prime": {"value": null, "meta": {"created_at": "t0", "completed_at": null},
                "b_step": {"value": "z", "meta": {"created_at": "t0", "completed_at": "t1"}},
                "a_then": {"value": "x", "meta": {"created_at": null, "completed_at": "t2"}}}
        });
        let flat = flat_from(state.clone());
        let rail = build_rail(
            &rows,
            &flat,
            &plan,
            &header,
            Some(&state),
            &zone,
            &model,
            "2026-01-01T00:00:00Z",
        );
        assert_eq!(
            lane_stations(&rail, None),
            vec![
                "prime".to_string(),
                "prime.b_step".to_string(),
                "prime.__if".to_string(),
                "prime.a_then".to_string(),
            ],
            "a's decision must place when the walk reaches a_then's own row, with a_then in its taken lane"
        );
    }

    /// Issue #797 shape 1, the way a sequential run actually reaches
    /// it: `a`'s own `then` branch is nothing but another unnamed
    /// `if` (`b`), whose own `then` is a real step (`x`); `a`'s
    /// `else` is a real step too (`z`). Neither of `a`'s own folded
    /// branch paths (`collect_branch_paths` flattens `b`'s own `x`
    /// straight into `a`'s `then_paths`) has started, so `a` splices
    /// ahead of `w`, the first later sibling to run -- `b`, nested
    /// entirely inside `a`'s own hidden branch, must never surface
    /// on its own, including after `u`, a later sibling of `a`'s
    /// that hasn't run either.
    fn nested_unnamed_if_yaml() -> String {
        "effects:\n  - type: if\n    if: {mode: cel, expr: \"true\"}\n    then:\n      - type: if\n        if: {mode: cel, expr: \"false\"}\n        then:\n          - name: x\n            type: tool\n            provider: json\n            params: {mode: parse, input: \"\\\"x\\\"\"}\n    else:\n      - name: z\n        type: tool\n        provider: json\n        params: {mode: parse, input: \"\\\"z\\\"\"}\n  - name: w\n    type: tool\n    provider: json\n    params: {mode: parse, input: \"\\\"w\\\"\"}\n  - name: u\n    type: tool\n    provider: json\n    params: {mode: parse, input: \"\\\"u\\\"\"}\n"
            .to_string()
    }

    /// Issue #797 shape 1's own nested case: once `a`'s splice hides
    /// its own branch paths (`x`, `z`), `b` -- the unnamed `if`
    /// nested entirely inside `a`'s own `then` -- must be treated
    /// the same way, never falling through to the trailing pending
    /// fallback and drawing after `u`, a later sibling that has
    /// nothing to do with either decision.
    #[test]
    fn a_pending_decisions_nested_if_never_draws_after_a_later_sibling() {
        let plan = compile_doc(&nested_unnamed_if_yaml());
        let header = minimal_header();
        let model = crate::model::RunModel::new();
        let zone = chrono::FixedOffset::east_opt(0).unwrap();
        let root_row = Row {
            path: "prime".to_string(),
            depth: 0,
            label: "prime".to_string(),
            kind: RowKind::Root,
            status: crate::model::RowStatus {
                kind: StatusKind::Running,
                skip_reason: None,
                retrying: false,
            },
            duration_s: None,
            loop_progress: None,
            dim: None,
            has_children: true,
        };
        let mut w_row = root_row.clone();
        w_row.path = "prime.w".to_string();
        w_row.depth = 1;
        w_row.label = "w".to_string();
        w_row.kind = RowKind::Tool;
        w_row.status.kind = StatusKind::Done;
        w_row.duration_s = Some(0.0);
        w_row.has_children = false;
        let mut x_row = w_row.clone();
        x_row.path = "prime.x".to_string();
        x_row.label = "x".to_string();
        x_row.status.kind = StatusKind::Pending;
        x_row.duration_s = None;
        let mut z_row = x_row.clone();
        z_row.path = "prime.z".to_string();
        z_row.label = "z".to_string();
        let mut u_row = x_row.clone();
        u_row.path = "prime.u".to_string();
        u_row.label = "u".to_string();

        // Row order matches `render::child_segments`'s own
        // tie-break: `w` has a real `created_at`, `x`/`z`/`u` have
        // none, so `w` sorts ahead of all three, which then fall
        // back to plan order among themselves.
        let rows = vec![root_row, w_row, x_row, z_row, u_row];
        let state = serde_json::json!({
            "prime": {"value": null, "meta": {"created_at": "t0", "completed_at": null},
                "w": {"value": "w", "meta": {"created_at": "t0", "completed_at": "t1"}}}
        });
        let flat = flat_from(state.clone());
        let rail = build_rail(
            &rows,
            &flat,
            &plan,
            &header,
            Some(&state),
            &zone,
            &model,
            "2026-01-01T00:00:00Z",
        );
        assert_eq!(
            lane_stations(&rail, None),
            vec![
                "prime".to_string(),
                "prime.__if".to_string(),
                "prime.w".to_string(),
                "prime.u".to_string(),
            ],
            "nothing of a's own branch -- including b, nested inside it -- may draw after u"
        );
    }

    fn unnamed_if_yaml(a: &str, b: &str) -> String {
        format!(
            "effects:\n  - type: if\n    if: {{mode: cel, expr: \"true\"}}\n    then:\n      - name: {a}_then\n        type: tool\n        provider: json\n        params: {{mode: parse, input: \"\\\"x\\\"\"}}\n    else:\n      - name: {a}_else\n        type: tool\n        provider: json\n        params: {{mode: parse, input: \"\\\"y\\\"\"}}\n  - type: if\n    if: {{mode: cel, expr: \"true\"}}\n    then:\n      - name: {b}_then\n        type: tool\n        provider: json\n        params: {{mode: parse, input: \"\\\"x\\\"\"}}\n    else:\n      - name: {b}_else\n        type: tool\n        provider: json\n        params: {{mode: parse, input: \"\\\"y\\\"\"}}\n"
        )
    }

    /// Issue #643's third follow-up (ported from the removed tree
    /// screen): two unnamed `if`s directly under the same host,
    /// neither one anchored yet (no real run at all) -- both fall
    /// back to the host-after case, and must still get their own
    /// distinct synthetic station paths, never colliding on the
    /// same `.__if`.
    #[test]
    fn two_unnamed_ifs_sharing_a_host_get_their_own_distinct_paths() {
        let plan = compile_doc(&unnamed_if_yaml("a", "b"));
        let state = serde_json::json!({
            "prime": {"value": null, "meta": {"created_at": "t0", "completed_at": null}}
        });
        let rail = build_rail_for(&plan, &state);
        let decision_paths: Vec<&str> = rail
            .items
            .iter()
            .filter_map(|it| match it {
                RailItem::Station(s) if s.path.contains(".__if") => Some(s.path.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(decision_paths.len(), 2, "{decision_paths:?}");
        assert_ne!(
            decision_paths[0], decision_paths[1],
            "two unnamed ifs sharing a host must not collide on the same path"
        );
    }

    /// Issue #704 rule 3: an unnamed `if`'s own Fork carries the
    /// same path as its own Station right before it (the decision's
    /// own unique `.__if` path, never the shared host container's)
    /// -- `flatten_lane_stations`' own adjacent-pair dedup then
    /// collapses the two into the one station the rail actually
    /// draws, the same as a named decision's Station/Fork pair
    /// already does; the host's own path must never show up as a
    /// bogus station of its own (`Start`, the run's own first
    /// station, alone carries the root's path, issue #908).
    #[test]
    fn an_unnamed_ifs_own_fork_shares_its_stations_own_path() {
        let plan = compile_doc(&unnamed_if_yaml("a", "b"));
        let state = serde_json::json!({
            "prime": {"value": null, "meta": {"created_at": "t0", "completed_at": null}}
        });
        let rail = build_rail_for(&plan, &state);
        for (i, item) in rail.items.iter().enumerate() {
            if let RailItem::Station(s) = item {
                if s.path.contains(".__if") {
                    let RailItem::Fork(fork) = &rail.items[i + 1] else {
                        panic!("expected the decision's own fork right after its station");
                    };
                    assert_eq!(fork.path, s.path);
                }
            }
        }
        let lanes = lane_stations(&rail, None);
        assert_eq!(
            lanes.iter().position(|p| p == "prime"),
            Some(0),
            "only Start carries the root's path: {lanes:?}"
        );
        assert_eq!(
            lanes.iter().filter(|p| *p == "prime").count(),
            1,
            "the host's own bare path must not be a station of its own: {lanes:?}"
        );
    }

    /// The same two-unnamed-ifs-one-host shape, but the first one's
    /// own `then` has actually started -- its own decision resolves
    /// (and its taken branch's own station shows), while the second,
    /// still pending, keeps its own distinct path too.
    #[test]
    fn the_first_of_two_unnamed_ifs_resolving_does_not_collide_with_the_second() {
        let plan = compile_doc(&unnamed_if_yaml("a", "b"));
        let state = serde_json::json!({
            "prime": {
                "value": null,
                "meta": {"created_at": "t0", "completed_at": null},
                "a_then": {"value": "x", "meta": {"created_at": "t0", "completed_at": "t1"}}
            }
        });
        let rail = build_rail_for(&plan, &state);
        let stations: Vec<&Station> = rail
            .items
            .iter()
            .filter_map(|it| match it {
                RailItem::Station(s) if s.path.contains(".__if") => Some(s),
                _ => None,
            })
            .collect();
        assert_eq!(stations.len(), 2, "{stations:?}");
        assert_ne!(stations[0].path, stations[1].path);
        assert_eq!(
            stations[0].headline,
            Headline::Branch(Some("then".to_string()))
        );
        assert_eq!(stations[1].headline, Headline::Branch(None));
        let a_then_shown = rail.items.iter().any(|it| {
            matches!(it, RailItem::Fork(f) if f.lanes.iter().any(|l| {
                l.items.iter().any(|it| matches!(it, RailItem::Station(s) if s.name == "a_then"))
            }))
        });
        assert!(
            a_then_shown,
            "the first decision's own taken branch must show its real station"
        );
    }

    /// Issue #693 item 4: when the *second* of two unnamed `if`s
    /// on one host gets evidence before the first (here, the first
    /// is a vacuous `else` with nothing run at all), the suffixes
    /// must still follow plan order -- the first one keeps `.__if`,
    /// the second `.__if_1` -- never the order either one actually
    /// resolved in, or a selected `.__if` ends up showing the other
    /// decision's own branch.
    #[test]
    fn two_unnamed_ifs_keep_plan_order_suffixes_even_when_the_second_resolves_first() {
        let plan = compile_doc(&unnamed_if_yaml("a", "b"));
        let state = serde_json::json!({
            "prime": {
                "value": null,
                "meta": {"created_at": "t0", "completed_at": null},
                "b_then": {"value": "x", "meta": {"created_at": "t0", "completed_at": "t1"}}
            }
        });
        let rail = build_rail_for(&plan, &state);
        let stations: Vec<&Station> = rail
            .items
            .iter()
            .filter_map(|it| match it {
                RailItem::Station(s) if s.path.contains(".__if") => Some(s),
                _ => None,
            })
            .collect();
        assert_eq!(stations.len(), 2, "{stations:?}");
        let first = stations
            .iter()
            .find(|s| s.path == "prime.__if")
            .unwrap_or_else(|| {
                panic!("the first if in plan order must keep the bare suffix: {stations:?}")
            });
        let second = stations
            .iter()
            .find(|s| s.path == "prime.__if_1")
            .unwrap_or_else(|| {
                panic!("the second if in plan order must get the _1 suffix: {stations:?}")
            });
        // `a` (first in plan order, under `.__if`) never resolved;
        // `b` (second, under `.__if_1`) did -- a selected `.__if_1`
        // must read `b`'s own branch, never `a`'s, and vice versa.
        assert_eq!(first.headline, Headline::Branch(None), "{stations:?}");
        assert_eq!(
            second.headline,
            Headline::Branch(Some("then".to_string())),
            "{stations:?}"
        );
    }

    /// Issue #693 item 4: a selection held across two redraws, by
    /// its own path alone (`crate::screens::build_flow`'s own
    /// `selected_path`, the same way `App::selected_path` persists
    /// in the real TUI without the user touching a key again), must
    /// keep reading the same decision once the *other* unnamed `if`
    /// on the same host gets real evidence in between -- the actual
    /// failure mode the plan-order suffix fixes: the old counter,
    /// recomputed fresh on every call from whichever decision had
    /// evidence first, could repoint an already-selected `.__if` at
    /// the other decision the moment the second one resolved.
    #[test]
    fn a_selection_of_prime_if_keeps_as_own_decision_once_the_other_resolves() {
        let plan = compile_doc(&unnamed_if_yaml("a", "b"));
        let before = serde_json::json!({
            "prime": {"value": null, "meta": {"created_at": "t0", "completed_at": null}}
        });
        let after = serde_json::json!({
            "prime": {
                "value": null,
                "meta": {"created_at": "t0", "completed_at": null},
                "b_then": {"value": "x", "meta": {"created_at": "t0", "completed_at": "t1"}}
            }
        });
        for (label, state) in [("before", &before), ("after", &after)] {
            let mut model = crate::model::RunModel::new();
            let rendered = crate::render::build(
                "do.yml",
                "test",
                &plan,
                &mut model,
                Some(state),
                crate::model::ProcessState::Running,
                0.0,
                "2026-01-01T00:00:00Z",
                &[],
            );
            let flat = crate::model::flatten_state(state);
            let zone = chrono::FixedOffset::east_opt(0).unwrap();
            let screen = crate::screens::build_flow(
                &rendered.rows,
                &rendered.rows,
                &flat,
                &plan,
                &model,
                &rendered.header,
                Some(state),
                &[],
                Some("prime.__if"),
                &zone,
                None,
                "2026-01-01T00:00:00Z",
                "prime",
                &Default::default(),
            );
            let decision = screen
                .selected_decision
                .unwrap_or_else(|| panic!("{label}: expected a selected decision"));
            assert_eq!(
                decision.branch, None,
                "{label}: prime.__if is a's own decision, never resolved in this scenario -- \
                 reading b's own `then` here means the suffix swapped"
            );
        }
    }

    fn each_loop_yaml(body_tool: &str) -> String {
        format!(
            "effects:\n  - type: loop\n    name: fan\n    each:\n      in: input.items\n      as: item\n    body:\n      - name: {body_tool}\n        type: tool\n        provider: json\n        params: {{mode: parse, input: \"\\\"x\\\"\"}}\n"
        )
    }

    fn find_fork_after<'a>(items: &'a [RailItem], name: &str) -> Option<&'a Fork> {
        items.iter().enumerate().find_map(|(i, it)| match it {
            RailItem::Station(s) if s.name == name => match items.get(i + 1) {
                Some(RailItem::Fork(f)) => Some(f),
                _ => None,
            },
            _ => None,
        })
    }

    /// A loop pass with only one step never breadcrumb-folds away on
    /// the rail (the tree screen's own fold -- [`crate::fold`] --
    /// never applies to it at all, since the rail always reads
    /// unfolded rows): `build_loop_fork` must still find it as a
    /// real pass, not an empty lane.
    #[test]
    fn a_loop_pass_with_a_single_step_still_shows_its_own_station() {
        let plan = compile_doc(&each_loop_yaml("nap"));
        let state = serde_json::json!({"prime": {"value": null, "meta": {"completed_at": null},
            "fan": {"value": null, "meta": {"completed_at": null, "progress": {"done": 1, "total": 2}},
                "iter_0": {
                    "nap": {"value": "x", "meta": {"created_at": "t0", "completed_at": "t1", "provider": "json"}}
                }
            }
        }});
        let rail = build_rail_for(&plan, &state);
        let fork = find_fork_after(&rail.items, "fan").expect("a fork after fan");
        assert_eq!(fork.lanes.len(), 2, "{fork:?}");
        let nap_shown = fork.lanes[0].items.iter().any(
            |it| matches!(it, RailItem::Station(s) if s.name == "nap" && s.row_kind == RowKind::Tool),
        );
        assert!(
            nap_shown,
            "a single-step pass must still show its own step: {fork:?}"
        );
    }

    /// An unnamed `if` inside a *named* loop's own pass (host
    /// `fan.iter_*`, DESIGN.md's own placeholder) resolves against
    /// each pass's own concrete rows independently -- pass 0's own
    /// decision here is settled (`then` ran), and its synthetic
    /// path is pass 0's own concrete `iter_0`, never the placeholder
    /// itself (which every pass would otherwise collide on).
    #[test]
    fn an_unnamed_if_inside_a_loop_pass_resolves_against_that_passs_own_rows() {
        let yaml = "effects:\n  - type: loop\n    name: fan\n    each:\n      in: input.items\n      as: item\n    body:\n      - type: if\n        if: {mode: cel, expr: \"true\"}\n        then:\n          - name: nap\n            type: tool\n            provider: json\n            params: {mode: parse, input: \"\\\"x\\\"\"}\n        else:\n          - name: snooze\n            type: tool\n            provider: json\n            params: {mode: parse, input: \"\\\"y\\\"\"}\n";
        let plan = compile_doc(yaml);
        let state = serde_json::json!({"prime": {"value": null, "meta": {"completed_at": null},
            "fan": {"value": null, "meta": {"completed_at": null, "progress": {"done": 1, "total": 1}},
                "iter_0": {
                    "nap": {"value": "x", "meta": {"created_at": "t0", "completed_at": "t1", "provider": "json"}}
                }
            }
        }});
        let rail = build_rail_for(&plan, &state);
        let decision = find_station(&rail.items, "prime.fan.iter_0.__if").unwrap_or_else(|| {
            panic!(
                "no decision at the pass's own concrete path: {:?}",
                rail.items
            )
        });
        assert_eq!(
            decision.headline,
            Headline::Branch(Some("then".to_string()))
        );
    }

    /// A loop that hasn't produced a single real pass yet -- not
    /// even a scaffolded Pending one, which `render::build_rows`
    /// itself seeds whenever a bounded each loop's own count already
    /// resolves -- still previews its own body on every ahead lane,
    /// read straight from the plan rather than from an observed pass
    /// (there is none): built with the same clean rows `render::
    /// build` gives a loop no event has ever mentioned, but a state
    /// that *does* resolve `each.in` passed to `build_rail` directly,
    /// the one piece `build_rows` itself would otherwise have
    /// scaffolded real rows from first.
    #[test]
    fn an_unstarted_loop_previews_its_own_plan_body_on_every_ahead_lane() {
        let plan = compile_doc(&each_loop_yaml("nap"));
        let rows_state =
            serde_json::json!({"prime": {"value": null, "meta": {"completed_at": null}}});
        let mut model = crate::model::RunModel::new();
        let rendered = crate::render::build(
            "do.yml",
            "test",
            &plan,
            &mut model,
            Some(&rows_state),
            crate::model::ProcessState::Running,
            0.0,
            "2026-01-01T00:00:00Z",
            &[],
        );
        assert!(
            !rendered
                .unfolded_rows
                .iter()
                .any(|r| r.kind == RowKind::Pass),
            "the fixture itself must start with zero observed passes: {:?}",
            rendered.unfolded_rows
        );
        let lookup_state = serde_json::json!({"input": {"items": ["cats", "dogs"]}});
        let flat = crate::model::flatten_state(&rows_state);
        let zone = chrono::FixedOffset::east_opt(0).unwrap();
        let rail = build_rail(
            &rendered.unfolded_rows,
            &flat,
            &plan,
            &rendered.header,
            Some(&lookup_state),
            &zone,
            &model,
            "2026-01-01T00:00:00Z",
        );
        let fork = find_fork_after(&rail.items, "fan").expect("a fork after fan");
        assert_eq!(fork.lanes.len(), 2, "{fork:?}");
        for lane in &fork.lanes {
            assert!(lane.waiting, "{fork:?}");
            let nap_previewed = lane
                .items
                .iter()
                .any(|it| matches!(it, RailItem::Station(s) if s.row_kind == RowKind::Tool));
            assert!(
                nap_previewed,
                "an ahead lane must preview the plan body: {fork:?}"
            );
        }
    }

    fn named_if_yaml(then_name: &str, else_name: &str) -> String {
        format!(
            "effects:\n  - name: pick\n    type: if\n    if: {{mode: cel, expr: \"true\"}}\n    then:\n      - name: {then_name}\n        type: tool\n        provider: json\n        params: {{mode: parse, input: \"\\\"x\\\"\"}}\n    else:\n      - name: {else_name}\n        type: tool\n        provider: json\n        params: {{mode: parse, input: \"\\\"y\\\"\"}}\n"
        )
    }

    /// A named `if` whose `else` branch ran must draw only the
    /// `else` step on the taken lane -- the `then` step (an ahead
    /// row, sorted after the taken one since it has no `created_at`
    /// of its own) must appear nowhere but the untaken ghost lane.
    #[test]
    fn a_named_ifs_taken_lane_holds_only_the_else_branch_that_ran() {
        let plan = compile_doc(&named_if_yaml("many", "few"));
        let state = serde_json::json!({"prime": {"value": null, "meta": {"completed_at": null},
            "pick": {
                "value": {"branch": "else", "result": false},
                "meta": {"branch": "else", "created_at": "t0", "completed_at": "t1"},
                "few": {"value": "y", "meta": {"created_at": "t0", "completed_at": "t1", "provider": "json"}}
            }
        }});
        let rail = build_rail_for(&plan, &state);
        let fork = find_fork_after(&rail.items, "pick").expect("a fork after pick");
        assert_eq!(fork.lanes.len(), 2, "{fork:?}");
        let taken_names: Vec<&str> = fork.lanes[0]
            .items
            .iter()
            .filter_map(|it| match it {
                RailItem::Station(s) => Some(s.name.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(taken_names, vec!["few"], "{fork:?}");
        assert_eq!(fork.lanes[1].ghost.as_deref(), Some("many"));
        assert!(fork.lanes[1].items.is_empty(), "{fork:?}");
    }

    /// The symmetric case: `then` taken, `else`'s own step must not
    /// leak onto the taken lane either.
    #[test]
    fn a_named_ifs_taken_lane_holds_only_the_then_branch_that_ran() {
        let plan = compile_doc(&named_if_yaml("many", "few"));
        let state = serde_json::json!({"prime": {"value": null, "meta": {"completed_at": null},
            "pick": {
                "value": {"branch": "then", "result": true},
                "meta": {"branch": "then", "created_at": "t0", "completed_at": "t1"},
                "many": {"value": "x", "meta": {"created_at": "t0", "completed_at": "t1", "provider": "json"}}
            }
        }});
        let rail = build_rail_for(&plan, &state);
        let fork = find_fork_after(&rail.items, "pick").expect("a fork after pick");
        assert_eq!(fork.lanes.len(), 2, "{fork:?}");
        let taken_names: Vec<&str> = fork.lanes[0]
            .items
            .iter()
            .filter_map(|it| match it {
                RailItem::Station(s) => Some(s.name.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(taken_names, vec!["many"], "{fork:?}");
        assert_eq!(fork.lanes[1].ghost.as_deref(), Some("few"));
        assert!(fork.lanes[1].items.is_empty(), "{fork:?}");
    }

    /// A nested named `if` inside the taken branch of an outer named
    /// `if` still resolves once the outer fork's own walk is bounded
    /// to its own taken branch -- the inner decision is simply one
    /// more item inside that bound.
    #[test]
    fn a_nested_named_if_inside_a_taken_branch_still_resolves() {
        let yaml = "effects:\n  - name: outer\n    type: if\n    if: {mode: cel, expr: \"true\"}\n    then:\n      - name: inner\n        type: if\n        if: {mode: cel, expr: \"true\"}\n        then:\n          - name: deep\n            type: tool\n            provider: json\n            params: {mode: parse, input: \"\\\"x\\\"\"}\n        else:\n          - name: shallow\n            type: tool\n            provider: json\n            params: {mode: parse, input: \"\\\"y\\\"\"}\n    else:\n      - name: bail\n        type: tool\n        provider: json\n        params: {mode: parse, input: \"\\\"z\\\"\"}\n";
        let plan = compile_doc(yaml);
        let state = serde_json::json!({"prime": {"value": null, "meta": {"completed_at": null},
            "outer": {
                "value": {"branch": "then", "result": true},
                "meta": {"branch": "then", "created_at": "t0", "completed_at": "t1"},
                "inner": {
                    "value": {"branch": "then", "result": true},
                    "meta": {"branch": "then", "created_at": "t0", "completed_at": "t1"},
                    "deep": {"value": "x", "meta": {"created_at": "t0", "completed_at": "t1", "provider": "json"}}
                }
            }
        }});
        let rail = build_rail_for(&plan, &state);
        let outer_fork = find_fork_after(&rail.items, "outer").expect("a fork after outer");
        assert_eq!(outer_fork.lanes.len(), 2, "{outer_fork:?}");
        let inner_fork = find_fork_after(&outer_fork.lanes[0].items, "inner")
            .expect("a fork after inner, inside outer's own taken lane");
        assert_eq!(inner_fork.lanes.len(), 2, "{inner_fork:?}");
        let deep_shown = inner_fork.lanes[0]
            .items
            .iter()
            .any(|it| matches!(it, RailItem::Station(s) if s.name == "deep"));
        assert!(deep_shown, "{inner_fork:?}");
        assert_eq!(inner_fork.lanes[1].ghost.as_deref(), Some("shallow"));
        assert_eq!(outer_fork.lanes[1].ghost.as_deref(), Some("bail"));
    }

    fn every_station(items: &[RailItem]) -> Vec<&Station> {
        let mut out = Vec::new();
        for item in items {
            match item {
                RailItem::Station(s) => out.push(s),
                RailItem::Fork(f) => {
                    for lane in &f.lanes {
                        out.extend(every_station(&lane.items));
                    }
                }
            }
        }
        out
    }

    /// A 3-pass loop whose body holds an unnamed `if`: pass 0 is
    /// done (its own `then` branch really ran), passes 1 and 2
    /// haven't started -- their own ahead lanes must preview pass
    /// 0's shape (an inner decision fork, not a flattened station),
    /// but never pass 0's real ✓ Done status, since neither of them
    /// has run at all yet.
    #[test]
    fn an_ahead_passes_own_nested_if_never_shows_pass_0s_real_done_status() {
        let yaml = "effects:\n  - type: loop\n    name: fan\n    each:\n      in: input.items\n      as: item\n    body:\n      - type: if\n        if: {mode: cel, expr: \"true\"}\n        then:\n          - name: nap\n            type: tool\n            provider: json\n            params: {mode: parse, input: \"\\\"x\\\"\"}\n        else:\n          - name: snooze\n            type: tool\n            provider: json\n            params: {mode: parse, input: \"\\\"y\\\"\"}\n";
        let plan = compile_doc(yaml);
        let state = serde_json::json!({
            "input": {"items": ["cats", "dogs", "birds"]},
            "prime": {"value": null, "meta": {"completed_at": null},
                "fan": {"value": null, "meta": {"completed_at": null, "progress": {"done": 1, "total": 3}},
                    "iter_0": {
                        "nap": {"value": "x", "meta": {"created_at": "t0", "completed_at": "t1", "provider": "json"}}
                    }
                }
            }
        });
        let rail = build_rail_for(&plan, &state);
        let fork = find_fork_after(&rail.items, "fan").expect("a fork after fan");
        assert_eq!(fork.lanes.len(), 3, "{fork:?}");
        // Pass 0's own lane keeps its real inner decision, resolved
        // to `then` -- a real station, really done.
        let pass0_inner = fork.lanes[0]
            .items
            .iter()
            .find_map(|it| match it {
                RailItem::Fork(f) => Some(f),
                _ => None,
            })
            .expect("pass 0's own lane keeps its real inner decision fork");
        let pass0_done = every_station(&pass0_inner.lanes[0].items)
            .iter()
            .any(|s| s.status == StatusKind::Done);
        assert!(pass0_done, "pass 0 really ran: {pass0_inner:?}");
        // Passes 1 and 2's own ahead lanes must hold the same inner
        // decision *shape* -- a fork, not a flattened station list
        // -- but no station inside either one may read Done.
        for ahead in &fork.lanes[1..] {
            let inner = ahead.items.iter().find_map(|it| match it {
                RailItem::Fork(f) => Some(f),
                _ => None,
            });
            let inner = inner.unwrap_or_else(|| {
                panic!("an ahead pass must preview the inner fork too: {ahead:?}")
            });
            assert_eq!(inner.kind, ForkKind::Decision, "{inner:?}");
            for station in every_station(&ahead.items) {
                assert_ne!(
                    station.status,
                    StatusKind::Done,
                    "an ahead pass must never show a real ✓: {ahead:?}"
                );
            }
        }
    }

    /// Issue #693 item 1: an ahead pass's own preview of an unnamed
    /// `if` that hasn't run yet still reads its own condition (`if
    /// true`, same as the live decision), never its internal
    /// `__if` path -- `ahead_template_item` must carry the
    /// template's own already-computed name over, not recompute one
    /// from the synthetic path's own last segment.
    #[test]
    fn an_ahead_passes_own_unnamed_if_is_labelled_by_its_condition_not_its_internal_path() {
        let yaml = "effects:\n  - type: loop\n    name: fan\n    each:\n      in: input.items\n      as: item\n    body:\n      - type: if\n        if: {mode: cel, expr: \"true\"}\n        then:\n          - name: nap\n            type: tool\n            provider: json\n            params: {mode: parse, input: \"\\\"x\\\"\"}\n        else:\n          - name: snooze\n            type: tool\n            provider: json\n            params: {mode: parse, input: \"\\\"y\\\"\"}\n";
        let plan = compile_doc(yaml);
        let state = serde_json::json!({
            "input": {"items": ["cats", "dogs", "birds"]},
            "prime": {"value": null, "meta": {"completed_at": null},
                "fan": {"value": null, "meta": {"completed_at": null, "progress": {"done": 1, "total": 3}},
                    "iter_0": {
                        "nap": {"value": "x", "meta": {"created_at": "t0", "completed_at": "t1", "provider": "json"}}
                    }
                }
            }
        });
        let rail = build_rail_for(&plan, &state);
        let fork = find_fork_after(&rail.items, "fan").expect("a fork after fan");
        let live_decision = fork.lanes[0]
            .items
            .iter()
            .find_map(|it| match it {
                RailItem::Station(s) if s.row_kind == RowKind::If => Some(s),
                _ => None,
            })
            .expect("pass 0's own decision station");
        for ahead in &fork.lanes[1..] {
            let ahead_decision = ahead
                .items
                .iter()
                .find_map(|it| match it {
                    RailItem::Station(s) if s.row_kind == RowKind::If => Some(s),
                    _ => None,
                })
                .expect("an ahead pass must preview the decision's own station too");
            assert_eq!(
                ahead_decision.name, live_decision.name,
                "an ahead decision must read the same condition the live one does: {ahead:?}"
            );
            assert!(
                !ahead_decision.name.contains("__if"),
                "an ahead decision must never be labelled by its own internal path: {ahead_decision:?}"
            );
        }
    }

    /// A loop with no real pass observed and no total resolvable
    /// at all (no `progress.total`, and `each.in` doesn't resolve
    /// against the state passed here) pushes no fork at all -- the
    /// typed container station alone stands for it, never a
    /// dangling `─┬─` tee with no join.
    #[test]
    fn a_loop_with_no_resolvable_total_pushes_no_fork_at_all() {
        let plan = compile_doc(&each_loop_yaml("nap"));
        let state = serde_json::json!({"prime": {"value": null, "meta": {"completed_at": null}}});
        let rail = build_rail_for(&plan, &state);
        let fan_index = rail
            .items
            .iter()
            .position(|it| matches!(it, RailItem::Station(s) if s.name == "fan"))
            .expect("a station for the loop");
        assert!(
            !matches!(rail.items.get(fan_index + 1), Some(RailItem::Fork(_))),
            "no fork at all, with nothing to show in one: {:?}",
            rail.items
        );
    }

    /// `with_iter_index` must rewrite the *innermost* `iter_N`
    /// segment -- a nested loop's own ahead lane, not whichever
    /// outer pass happens to come before it in the path.
    #[test]
    fn with_iter_index_rewrites_the_innermost_segment_not_an_outer_one() {
        assert_eq!(
            with_iter_index("prime.outer.iter_0.inner.iter_0.nap", 2),
            "prime.outer.iter_0.inner.iter_2.nap"
        );
        // The ordinary, single-level case is unaffected.
        assert_eq!(
            with_iter_index("prime.fan.iter_0.nap", 3),
            "prime.fan.iter_3.nap"
        );
    }

    /// A loop nested inside another loop's own pass still previews
    /// its own plan body once it starts the preview: `loop_path` is
    /// concrete (the outer pass's own real `iter_0`), which must be
    /// normalized back to `iter_*` before matching `leaf_paths`' own
    /// placeholder form, or the prefix never matches anything and
    /// the preview is empty.
    #[test]
    fn loop_body_template_previews_a_nested_loops_own_body_inside_a_concrete_outer_pass() {
        let yaml = "effects:\n  - type: loop\n    name: outer\n    each:\n      in: input.items\n      as: item\n    body:\n      - type: loop\n        name: inner\n        each:\n          in: input.sub\n          as: s\n        body:\n          - name: nap\n            type: tool\n            provider: json\n            params: {mode: parse, input: \"\\\"x\\\"\"}\n";
        let plan = compile_doc(yaml);
        let state = serde_json::json!({"prime": {"value": null, "meta": {"completed_at": null}}});
        let mut model = crate::model::RunModel::new();
        let rendered = crate::render::build(
            "do.yml",
            "test",
            &plan,
            &mut model,
            Some(&state),
            crate::model::ProcessState::Running,
            0.0,
            "2026-01-01T00:00:00Z",
            &[],
        );
        let flat = crate::model::flatten_state(&state);
        let ctx = Ctx {
            flat: &flat,
            plan: &plan,
            unfolded_rows: &rendered.unfolded_rows,
            header: &rendered.header,
            state: Some(&state),
            model: &model,
            now: "2026-01-01T00:00:00Z",
        };
        let items = loop_body_template("prime.outer.iter_0.inner", &ctx);
        assert!(
            items
                .iter()
                .any(|it| matches!(it, RailItem::Station(s) if s.name == "nap")),
            "the inner loop's own body must preview, not read empty: {items:?}"
        );
    }
}
