//! osi's run history (issue #649): a short, per-document record of
//! each finished run -- how long each step took, its tokens and
//! cost, and how the run ended -- kept at one JSONL file per
//! document under `$XDG_STATE_HOME/circuitry/osi/history/`, named by
//! the SHA-256 of the document's own absolute path.  From the
//! records this module works out what is usual for each step (p50/
//! p90) and, once there are enough runs of the same version of a
//! document, an ETA for the whole run.
//!
//! Only a plan-known path's own name, its pass count, timing, tokens
//! and cost are ever recorded.  No values, prompts, rendered params
//! or commands, tool targets, error text, stdout/stderr, report
//! messages or data, model replies, transcript content, or the
//! environment -- [`build_record`] reads nothing but `runtime.
//! last_run`/`runtime.last_run.totals` and each node's own
//! `created_at`/`completed_at`/`tokens_sent`/`tokens_received`/
//! `cost_usd`, and [`RunModel::step_intervals`] carries the same
//! handful of fields. [`HistoryRecord::config`] and
//! [`HistoryRecord::run_dir`] are the one exception, and even there
//! only the *path* is ever recorded --
//! never a config's own contents, and never anything read from
//! inside the run directory beyond this module's own existing
//! fields.
//!
//! Callers never touch the file format directly: [`append_record`]
//! and [`read_records`] are the only entry points that open a file,
//! and both take the already-resolved history directory and the
//! document's own path -- `env` is read exactly once, by the CLI
//! binary, the same convention `config_discovery` and
//! `create_run_dir` already follow.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::diff::parse_instant;
use crate::model::{RunModel, StepInterval, ended_outcome, run_totals};
use crate::observe::duration_seconds;
use crate::phase::{PhaseRecord, PhaseUsual, RunEta, phase_usuals, record_phases, run_eta};
use crate::plan::PlanTree;
use crate::questions::{AskedAndWorked, OwnTime};
use crate::system::{private, try_lock, unlock};

/// The history record's own `v` (format version) -- a line with any
/// other value is skipped on read, not just treated as this one.
pub const FORMAT_VERSION: u32 = 1;

/// Every path a run's plan doesn't know by name (a generated
/// `dynamic` child, a `use: inline:` child's own made-up names) folds
/// into this one entry, never recorded under its real, data-dependent
/// name.
pub const OTHER_STEP: &str = "(other)";

const MAX_RUNS_PER_DOCUMENT: usize = 50;
const COMPACT_AT_LINES: usize = 100;
const MAX_STEPS_PER_RECORD: usize = 500;
/// The most distinct loop passes a single step keeps its own
/// literal key for, within one run (issue #678's exact-pass
/// `drafts.iter_2.draft` lookups): a loop longer than this already
/// falls back to the stripped key's own per-pass figure by design
/// (`tape_row_usual_tokens`'s fallback), so the rest of its passes
/// are never given their own entry -- otherwise a long enough loop's
/// literal keys alone could push one record past [`MAX_LINE_BYTES`]
/// and lose the whole run's history on read.
const MAX_LITERAL_KEYS_PER_STEP: usize = 8;
const MAX_LINE_BYTES: usize = 64 * 1024;
const MAX_DOCUMENTS: usize = 500;
const MAX_TOTAL_BYTES: u64 = 64 * 1024 * 1024;
/// "osi uses the newest 20" (issue #649) -- every statistic (whole-run
/// and per-step alike) is worked out from at most this many of a
/// document's own most recent runs.
pub(crate) const NEWEST_RUNS_FOR_STATS: usize = 20;
/// A whole-run ETA's own threshold — also the overview's own
/// `history: N of 3 runs`.
pub const P50_MIN_RUNS: usize = 3;
const P10_P90_MIN_RUNS: usize = 5;

// ---------------------------------------------------------------------
// The record itself
// ---------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Ok,
    Failed,
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StepRecord {
    pub start_s: f64,
    pub end_s: f64,
    pub busy_s: f64,
    pub passes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens_sent: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens_received: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_usd: Option<f64>,
    pub ok: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HistoryRecord {
    pub v: u32,
    pub run_id: String,
    /// The document's own absolute path, resolved by the caller
    /// (`main.rs`'s one real call site) before this is ever built --
    /// never read back out of `runtime.last_run.orchestration_path`
    /// itself, which neither engine guarantees is absolute.
    pub document: String,
    /// The config path as given to this run, never resolved further
    /// -- `None` for a run with no config at all, and for every
    /// record written before this field existed
    /// (`#[serde(default)]`, format `v` 1). Only the path is ever
    /// recorded, never the config's own contents.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config: Option<String>,
    /// This run's own run directory: lets Runs open a finished run read-only
    /// (`osi watch <run_dir>`) without the registry, which is gone
    /// by the time a later `osi` looks for it. `None` the same way
    /// `config` is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_dir: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub document_hash: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub engine: Option<String>,
    /// This run's own label (issue #752), already [`crate::names::
    /// clean_label`]'d -- `None` for a run with none, and for every
    /// record written before this field existed (`#[serde(default)]`,
    /// format `v` 1, same as `config`/`run_dir`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    pub started_at: String,
    pub ended_at: String,
    pub outcome: Outcome,
    /// From its start to its end, without the time in which it only
    /// waited for a person. So are the times of its steps and phases.
    pub wall_s: f64,
    /// This run reused steps an earlier run had finished (`--resume
    /// state`, issue #936), so its own wall time, tokens and step
    /// offsets are those of part of the document: [`compute_stats`]
    /// leaves it out of every whole-run figure. `false` for a record
    /// written before this field existed (format `v` 1, same as
    /// `config`/`run_dir`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub resumed: bool,
    pub effects_run: u64,
    pub tokens_sent: u64,
    pub tokens_received: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cost_usd: Option<f64>,
    pub steps: BTreeMap<String, StepRecord>,
    /// Every step of the run's own level that ran, whatever
    /// [`MAX_STEPS_PER_RECORD`] left out of `steps`. Empty in a record
    /// written before this field existed (`#[serde(default)]`, format
    /// `v` 1): `steps` stands in for it there.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub phases: BTreeMap<String, PhaseRecord>,
}

/// A concrete, `prime.`-prefixed path's own display key (issue #649:
/// "keyed by its plan path with loop passes written `iter_*`") --
/// `None` for `prime` itself, which is the whole run, never a step.
pub fn display_key(path: &str, plan: &PlanTree) -> Option<String> {
    let relative = path.strip_prefix("prime.")?;
    if !plan.has_plan() {
        // "`osi watch` with no `--plan` records top-level steps
        // only" -- with no plan at all there is no way to tell a
        // plan-known path from a data-dependent one, so this is the
        // one case that isn't "named or `(other)`": every deeper
        // path folds into its own top-level segment instead.
        let top = relative.split('.').next().unwrap_or(relative);
        return Some(top.to_string());
    }
    if plan.match_path(path).is_some() {
        Some(normalize_iter_segments(relative))
    } else {
        Some(OTHER_STEP.to_string())
    }
}

fn normalize_iter_segments(path: &str) -> String {
    path.split('.')
        .map(|seg| {
            let is_pass = seg.len() > 5
                && seg.starts_with("iter_")
                && seg[5..].bytes().all(|b| b.is_ascii_digit());
            if is_pass { "iter_*" } else { seg }
        })
        .collect::<Vec<_>>()
        .join(".")
}

/// [`display_key`]'s own path, with a loop pass's real index kept
/// instead of written `iter_*` -- the Tape's own "usually" needs a
/// specific pass's own median (`drafts.iter_2.draft`'s own three
/// recorded figures), never that pass summed in with its siblings'
/// the way the stripped key already is for the Time screen's ghost
/// bars. `None`/`OTHER_STEP` exactly where `display_key` is.
pub(crate) fn display_key_literal(path: &str, plan: &PlanTree) -> Option<String> {
    let relative = path.strip_prefix("prime.")?;
    if !plan.has_plan() {
        let top = relative.split('.').next().unwrap_or(relative);
        return Some(top.to_string());
    }
    if plan.match_path(path).is_some() {
        Some(relative.to_string())
    } else {
        Some(OTHER_STEP.to_string())
    }
}

/// Merges a set of `[start_s, end_s]` ranges into their own union,
/// returning the total covered length -- issue #649's "time actually
/// running, with overlapping tree passes counted once".
fn merged_busy_s(mut ranges: Vec<(f64, f64)>) -> f64 {
    ranges.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut total = 0.0;
    let mut cur: Option<(f64, f64)> = None;
    for (start, end) in ranges {
        match cur {
            None => cur = Some((start, end)),
            Some((cur_start, cur_end)) => {
                if start <= cur_end {
                    cur = Some((cur_start, cur_end.max(end)));
                } else {
                    total += cur_end - cur_start;
                    cur = Some((start, end));
                }
            }
        }
    }
    if let Some((start, end)) = cur {
        total += end - start;
    }
    total
}

/// One concrete path's own interval, already resolved to the run's
/// own display key and to second offsets from the run's start.
struct ResolvedInterval {
    key: String,
    start_s: f64,
    end_s: f64,
    /// When it did something, by the clock.
    worked: Vec<(f64, f64)>,
    ok: bool,
    tokens_sent: Option<u64>,
    tokens_received: Option<u64>,
    cost_usd: Option<f64>,
}

fn resolve_interval_with_key(
    interval: &StepInterval,
    key: String,
    run_start_ts: &str,
    asked: &AskedAndWorked,
    runs_own: &OwnTime,
) -> Option<ResolvedInterval> {
    let start_s = duration_seconds(run_start_ts, &interval.start_ts)?;
    let end_s = duration_seconds(run_start_ts, &interval.end_ts)?;
    let own = OwnTime::new(&asked.paused_in(&interval.path), run_start_ts);
    Some(ResolvedInterval {
        key,
        start_s: runs_own.at(start_s),
        end_s: runs_own.at(end_s),
        worked: own.going(start_s, end_s),
        ok: interval.ok,
        tokens_sent: interval.tokens_sent,
        tokens_received: interval.tokens_received,
        cost_usd: interval.cost_usd,
    })
}

/// An event's `ts` is cut to the millisecond, so a step started in
/// the run's first millisecond can read as started up to one ahead of
/// it. A saved node (issue #936) is older than that: the run that made
/// it had ended before this one was launched.
pub(crate) const EVENT_TS_PRECISION_S: f64 = 0.001;

/// Whether an interval that started at `start_ts` came with a resumed
/// run's saved state, rather than from the run itself.
pub(crate) fn starts_ahead_of_run(run_start_ts: &str, start_ts: &str) -> bool {
    duration_seconds(run_start_ts, start_ts).is_some_and(is_ahead_of_run)
}

/// The same for a start `start_s` seconds after the run's.
pub(crate) fn is_ahead_of_run(start_s: f64) -> bool {
    start_s <= -EVENT_TS_PRECISION_S
}

/// The paths of the nodes `state` still holds from the run whose
/// saved state this one started from (issue #936). Empty for a run
/// that reused nothing.
fn saved_node_paths(state: &Value, run_start_ts: &str) -> Vec<String> {
    crate::model::flatten_state(state)
        .into_iter()
        .filter(|(path, node)| {
            path.as_str() != "prime"
                && node
                    .created_at
                    .as_deref()
                    .and_then(|created_at| duration_seconds(run_start_ts, created_at))
                    .is_some_and(|start_s| start_s < 0.0)
        })
        .map(|(path, _)| path)
        .collect()
}

/// The keys of the steps a resumed run took from its saved state,
/// whole or in part: a container with a saved node inside it is one,
/// and so is a loop body's step with a saved pass. `(other)` stands
/// for no one step, so it is never among them.
fn reused_step_keys(saved_paths: &[String], plan: &PlanTree) -> BTreeSet<String> {
    let mut keys = BTreeSet::new();
    for saved_path in saved_paths {
        let mut path = saved_path.as_str();
        while path != "prime" {
            keys.extend(display_key(path, plan));
            keys.extend(display_key_literal(path, plan));
            path = path.rsplit_once('.').map_or("prime", |(parent, _)| parent);
        }
    }
    keys.remove(OTHER_STEP);
    keys
}

/// Only what this run ran: an interval that starts ahead of the run
/// came with a resumed run's saved state, and is left out. So is every
/// step in [`reused_step_keys`]: the part of it this run ran says
/// nothing about how long the whole step takes.
fn build_steps(
    model: &RunModel,
    plan: &PlanTree,
    run_start_ts: &str,
    saved_paths: &[String],
    max_steps: usize,
) -> BTreeMap<String, StepRecord> {
    let reused = reused_step_keys(saved_paths, plan);
    let asked = model.asked_and_worked();
    let runs_own = OwnTime::new(&asked.paused(), run_start_ts);
    let resolve = |interval: &StepInterval, key: String| {
        resolve_interval_with_key(interval, key, run_start_ts, asked, &runs_own)
    };
    let mut by_key: BTreeMap<String, Vec<ResolvedInterval>> = BTreeMap::new();
    let mut literal_keys_seen: HashMap<String, BTreeSet<String>> = HashMap::new();
    for interval in model.step_intervals() {
        if starts_ahead_of_run(run_start_ts, &interval.start_ts) {
            continue;
        }
        let stripped_key = display_key(&interval.path, plan);
        if let Some(key) = stripped_key.clone() {
            if let Some(resolved) = resolve(interval, key) {
                by_key
                    .entry(resolved.key.clone())
                    .or_default()
                    .push(resolved);
            }
        }
        // A loop pass's own literal key (`drafts.iter_2.draft`),
        // kept alongside the stripped one above whenever the two
        // differ -- the stripped key still sums every pass of the
        // run together for the Time screen's own ghost bars, but
        // the Tape needs this exact pass's own figure, unsummed.
        // Capped per stripped base at `MAX_LITERAL_KEYS_PER_STEP`
        // distinct passes; a loop pass beyond that keeps contributing
        // to the stripped key above, it just never gets its own
        // literal entry.
        if let Some(base) = &stripped_key {
            let literal_key = display_key_literal(&interval.path, plan);
            if let Some(key) = literal_key.filter(|key| Some(key) != stripped_key.as_ref()) {
                let seen = literal_keys_seen.entry(base.clone()).or_default();
                let keep = seen.contains(&key) || seen.len() < MAX_LITERAL_KEYS_PER_STEP;
                if keep {
                    seen.insert(key.clone());
                    if let Some(resolved) = resolve(interval, key) {
                        by_key
                            .entry(resolved.key.clone())
                            .or_default()
                            .push(resolved);
                    }
                }
            }
        }
    }

    let mut steps: BTreeMap<String, StepRecord> = BTreeMap::new();
    for (key, intervals) in by_key {
        if reused.contains(&key) {
            continue;
        }
        let ranges = intervals.iter().flat_map(|i| i.worked.iter().copied());
        let start_s = intervals
            .iter()
            .map(|i| i.start_s)
            .fold(f64::INFINITY, f64::min);
        let end_s = intervals
            .iter()
            .map(|i| i.end_s)
            .fold(f64::NEG_INFINITY, f64::max);
        let busy_s = merged_busy_s(ranges.collect());
        let passes = intervals.len() as u64;
        let ok = intervals.iter().all(|i| i.ok);
        let tokens_sent = sum_optional(intervals.iter().map(|i| i.tokens_sent));
        let tokens_received = sum_optional(intervals.iter().map(|i| i.tokens_received));
        let cost_usd = sum_optional_f64(intervals.iter().map(|i| i.cost_usd));
        steps.insert(
            key,
            StepRecord {
                start_s: if start_s.is_finite() { start_s } else { 0.0 },
                end_s: if end_s.is_finite() { end_s } else { 0.0 },
                busy_s,
                passes,
                tokens_sent,
                tokens_received,
                cost_usd,
                ok,
            },
        );
    }

    // Past the interval log's own cap, a dropped pass's path is no
    // longer kept (issue #649: "then keeps only counts per minute"),
    // so there is no key left to attribute it to -- the whole total
    // folds into `(other)` instead, created here if nothing else
    // already overflowed into it.
    let overflow_total = model.overflowed_total_passes();
    if overflow_total > 0 {
        let other = steps.entry(OTHER_STEP.to_string()).or_insert(StepRecord {
            start_s: 0.0,
            end_s: 0.0,
            busy_s: 0.0,
            passes: 0,
            tokens_sent: None,
            tokens_received: None,
            cost_usd: None,
            ok: true,
        });
        other.passes += overflow_total;
    }

    let literal_keys: BTreeSet<String> = literal_keys_seen.into_values().flatten().collect();
    cap_steps(steps, &literal_keys, max_steps)
}

fn sum_optional<I: Iterator<Item = Option<u64>>>(values: I) -> Option<u64> {
    let mut any = false;
    let mut total = 0u64;
    for v in values.flatten() {
        any = true;
        total += v;
    }
    any.then_some(total)
}

fn sum_optional_f64<I: Iterator<Item = Option<f64>>>(values: I) -> Option<f64> {
    let mut any = false;
    let mut total = 0.0;
    for v in values.flatten() {
        any = true;
        total += v;
    }
    any.then_some(total)
}

/// Issue #649's "at most 500 steps per run. The longest are kept by
/// `busy_s` and the rest are summed into `(other)`." `literal_keys`
/// are the per-pass keys [`build_steps`] keeps alongside a loop
/// step's own stripped key (never on their own): their tokens and
/// cost already count once, under that stripped key's own sum, so
/// folding an evicted literal key's tokens into `(other)` too would
/// count them twice -- only its `busy_s`/`passes` join `(other)`.
fn cap_steps(
    steps: BTreeMap<String, StepRecord>,
    literal_keys: &BTreeSet<String>,
    max_steps: usize,
) -> BTreeMap<String, StepRecord> {
    if steps.len() <= max_steps {
        return steps;
    }
    let mut by_busy: Vec<(String, StepRecord)> = steps.into_iter().collect();
    by_busy.sort_by(|a, b| b.1.busy_s.total_cmp(&a.1.busy_s));
    let keep = max_steps.saturating_sub(1);
    let mut kept: BTreeMap<String, StepRecord> = by_busy.drain(..keep).collect();
    let mut other = kept.remove(OTHER_STEP).unwrap_or(StepRecord {
        start_s: 0.0,
        end_s: 0.0,
        busy_s: 0.0,
        passes: 0,
        tokens_sent: None,
        tokens_received: None,
        cost_usd: None,
        ok: true,
    });
    for (key, rest) in by_busy {
        other.busy_s += rest.busy_s;
        other.passes += rest.passes;
        other.start_s = other.start_s.min(rest.start_s);
        other.end_s = other.end_s.max(rest.end_s);
        other.ok &= rest.ok;
        if !literal_keys.contains(&key) {
            other.tokens_sent = add_optional(other.tokens_sent, rest.tokens_sent);
            other.tokens_received = add_optional(other.tokens_received, rest.tokens_received);
            other.cost_usd = add_optional_f64(other.cost_usd, rest.cost_usd);
        }
    }
    kept.insert(OTHER_STEP.to_string(), other);
    kept
}

fn add_optional(a: Option<u64>, b: Option<u64>) -> Option<u64> {
    match (a, b) {
        (None, None) => None,
        (a, b) => Some(a.unwrap_or(0) + b.unwrap_or(0)),
    }
}

fn add_optional_f64(a: Option<f64>, b: Option<f64>) -> Option<f64> {
    match (a, b) {
        (None, None) => None,
        (a, b) => Some(a.unwrap_or(0.0) + b.unwrap_or(0.0)),
    }
}

/// Builds one run's own history record (issue #649), or `None` when
/// this run shouldn't be recorded at all: no final state write yet
/// (`runtime.last_run.completed_at` unset), a dry run, a validate-
/// only run, or a run with no `document_hash`.  `document_path` is
/// the caller's own, already-resolved document path -- see
/// [`HistoryRecord::document`]'s own doc comment. `config`/`run_dir`
/// are the caller's own, recorded exactly as given -- `config` as
/// given on the command line, never
/// resolved further; `run_dir` is already absolute (every caller
/// builds it from its own, already-resolved run directory).
pub fn build_record(
    document_path: &str,
    config: Option<&str>,
    run_dir: Option<&str>,
    engine: Option<&str>,
    state: &Value,
    model: &RunModel,
    plan: &PlanTree,
) -> Option<HistoryRecord> {
    // Issue #752: `run_start`'s own label first, else `runtime.
    // last_run.label` -- the same fallback order `render::build_
    // header`'s own `label` field already uses.
    let label = model
        .run_start_label()
        .map(str::to_string)
        .or_else(|| {
            state
                .pointer("/runtime/last_run/label")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .and_then(|raw| crate::names::clean_label(&raw));
    let last_run = state.pointer("/runtime/last_run")?;
    let completed_at = last_run.get("completed_at").and_then(Value::as_str)?;
    if last_run
        .get("dry_run")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        return None;
    }
    if last_run
        .get("validate_only")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        return None;
    }
    let document_hash = last_run
        .get("document_hash")
        .and_then(Value::as_str)?
        .to_string();
    let run_id = last_run
        .get("run_id")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let started_at = last_run
        .get("started_at")
        .and_then(Value::as_str)?
        .to_string();
    let outcome = match ended_outcome(state) {
        crate::model::EndedOutcome::Ok => Outcome::Ok,
        crate::model::EndedOutcome::Failed => Outcome::Failed,
        crate::model::EndedOutcome::Cancelled => Outcome::Cancelled,
    };
    let totals = run_totals(state);
    let paused_s = totals
        .as_ref()
        .and_then(|t| t.get("paused_s"))
        .and_then(Value::as_f64);
    let wall_s = duration_seconds(&started_at, completed_at).unwrap_or(0.0);
    let wall_s = (wall_s - paused_s.unwrap_or(0.0)).max(0.0);
    let effects_run = totals
        .as_ref()
        .and_then(|t| t.get("effects_run"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let tokens_sent = totals
        .as_ref()
        .and_then(|t| t.get("tokens_sent"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let tokens_received = totals
        .as_ref()
        .and_then(|t| t.get("tokens_received"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let cost_usd = totals
        .as_ref()
        .and_then(|t| t.get("cost_usd"))
        .and_then(Value::as_f64);

    let saved_paths = saved_node_paths(state, &started_at);
    let steps = build_steps(model, plan, &started_at, &saved_paths, MAX_STEPS_PER_RECORD);
    let phases = record_phases(model, plan, state, &started_at, &saved_paths);
    let resumed = !saved_paths.is_empty();

    let mut record = HistoryRecord {
        v: FORMAT_VERSION,
        run_id,
        document: document_path.to_string(),
        config: config.map(str::to_string),
        run_dir: run_dir.map(str::to_string),
        document_hash: Some(document_hash),
        engine: engine.map(str::to_string),
        label,
        started_at,
        ended_at: completed_at.to_string(),
        outcome,
        wall_s,
        resumed,
        effects_run,
        tokens_sent,
        tokens_received,
        cost_usd,
        steps,
        phases,
    };
    // A reader skips a line past `MAX_LINE_BYTES`, the whole run with
    // it: the shortest steps join `(other)` until the record fits, and
    // when one step alone is too long none is kept.
    let mut max_steps = record.steps.len();
    while max_steps > 0 && serde_json::to_string(&record).ok()?.len() > MAX_LINE_BYTES {
        max_steps = max_steps * 3 / 4;
        record.steps = match max_steps {
            0 => BTreeMap::new(),
            _ => build_steps(model, plan, &record.started_at, &saved_paths, max_steps),
        };
    }
    Some(record)
}

// ---------------------------------------------------------------------
// Directory/file resolution
// ---------------------------------------------------------------------

/// `osi`'s own history directory under `$XDG_STATE_HOME` (issue #649:
/// "History lives under the XDG state path on every platform, macOS
/// included"). `override_dir` is `OSI_HISTORY_DIR`'s own value, read
/// once by the caller; `xdg_state_home`/`home` are `$XDG_STATE_HOME`/
/// `$HOME`, also read once by the caller -- this function never
/// touches the process environment itself (`config_discovery`'s own
/// convention). `None` only when neither an override nor `$HOME` is
/// available at all.
pub fn resolve_history_dir(
    override_dir: Option<&Path>,
    xdg_state_home: Option<&Path>,
    home: Option<&Path>,
) -> Option<PathBuf> {
    if let Some(dir) = override_dir {
        if !dir.as_os_str().is_empty() {
            return Some(dir.to_path_buf());
        }
    }
    let state_home = match xdg_state_home {
        Some(dir) if !dir.as_os_str().is_empty() => dir.to_path_buf(),
        _ => home?.join(".local").join("state"),
    };
    Some(state_home.join("circuitry").join("osi").join("history"))
}

/// Creates `dir` with mode `0700` when it doesn't exist yet; an
/// existing directory is left alone, whatever its mode, and nothing is
/// printed: [`insecure_history_dir_warning`] says when one is group- or
/// world-accessible, and `HistoryHandle::write` (`oscilloscope`'s own
/// `history_io.rs`) queues that for its caller to show.
pub fn ensure_history_dir(dir: &Path) -> std::io::Result<()> {
    if dir.exists() {
        return Ok(());
    }
    crate::system::create_private_dir(dir)
}

/// What to say about a history directory that already exists group- or
/// world-accessible -- `None` when it doesn't exist yet, or is
/// private. The caller decides where it goes: stderr, or the status
/// line while the TUI is up (issue #940).
pub fn insecure_history_dir_warning(dir: &Path) -> Option<String> {
    crate::system::open_to_others(dir).map(|mode| {
        format!(
            "osi: history directory {} is group- or world-accessible (mode {mode:o}); \
             it can hold document paths and step names",
            dir.display(),
        )
    })
}

/// The history file for `document_path` -- the SHA-256 hex digest of
/// the (caller-resolved) absolute path, so the same document always
/// keys to the same file however it was invoked.
pub fn history_file_path(history_dir: &Path, document_path: &str) -> PathBuf {
    let mut hasher = Sha256::new();
    hasher.update(document_path.as_bytes());
    let digest = hasher.finalize();
    history_dir.join(format!("{digest:x}.jsonl"))
}

/// Whether `path` has a name that [`history_file_path`] gives. `OSI_HISTORY_DIR` can be any
/// folder, and somebody else's `.jsonl` in it isn't osi's to read, count or delete (#1199).
fn is_history_file(path: &Path) -> bool {
    let is_digest = |stem: &str| {
        stem.len() == 64
            && stem
                .bytes()
                .all(|it| matches!(it, b'0'..=b'9' | b'a'..=b'f'))
    };
    path.extension().is_some_and(|it| it == "jsonl")
        && path
            .file_stem()
            .and_then(|it| it.to_str())
            .is_some_and(is_digest)
}

struct FileLock {
    file: File,
}

impl FileLock {
    /// Never blocks: `Ok(None)` exactly when another process already
    /// holds the lock. Several `osi` processes can finish runs of the
    /// same document at once (issue #649), so [`append_record`] leaves
    /// the wait to its caller, and [`evict_if_needed`] never removes a
    /// file (or its lock) out from under a writer that's mid-append or
    /// mid-compaction.
    fn try_acquire(path: &Path) -> std::io::Result<Option<Self>> {
        let mut options = OpenOptions::new();
        // Windows locks no file that is open only to append.
        options.read(true).append(true).create(true);
        let file = private(&mut options).open(path)?;
        Ok(try_lock(&file)?.then_some(FileLock { file }))
    }
}

impl Drop for FileLock {
    fn drop(&mut self) {
        unlock(&self.file);
    }
}

/// Serializes `record` as one JSONL line and appends it to
/// `document_path`'s own history file under `history_dir`, taking the
/// advisory lock first and compacting afterwards once the file has
/// grown past [`COMPACT_AT_LINES`] lines.  Creates the directory and
/// the file (mode `0600`) if neither exists yet.
///
/// Never waits for the lock: `Ok(false)`, with nothing written, when
/// another process holds it -- the TUI calls this from inside its own
/// loop (issue #953), which must keep drawing and reading keys.
pub fn append_record(
    history_dir: &Path,
    document_path: &str,
    record: &HistoryRecord,
) -> std::io::Result<bool> {
    ensure_history_dir(history_dir)?;
    let file_path = history_file_path(history_dir, document_path);
    let lock_path = lock_path_for(&file_path);
    let Some(_lock) = FileLock::try_acquire(&lock_path)? else {
        return Ok(false);
    };

    if file_path.exists() && run_id_already_present(&file_path, &record.run_id)? {
        // Issue #649: "a repeated `run_id` counts once, so `osi
        // watch` on old run directories can fill in history safely"
        // -- a second watch of an already-recorded run must add
        // nothing at all, not a duplicate line left for a reader's
        // own dedupe to paper over. Checked under the same lock the
        // append itself takes, so two writers racing the same
        // `run_id` still can't both get past this.
        return Ok(true);
    }

    // `mode(0o600)` only ever takes effect when this call is the one
    // that creates the file -- never a chmod after the fact, so
    // there's no window where a freshly created file is briefly
    // readable at the umask's own mode.
    let mut options = OpenOptions::new();
    options.create(true).append(true);
    let mut file = private(&mut options).open(&file_path)?;
    let mut line = serde_json::to_string(record).map_err(std::io::Error::other)?;
    line.push('\n');
    file.write_all(line.as_bytes())?;
    file.flush()?;
    drop(file);

    if count_lines(&file_path).unwrap_or(0) >= COMPACT_AT_LINES {
        compact(&file_path)?;
    }
    Ok(true)
}

fn run_id_already_present(file_path: &Path, run_id: &str) -> std::io::Result<bool> {
    for line in read_raw_lines(file_path)? {
        if line.len() > MAX_LINE_BYTES {
            continue;
        }
        if let Ok(existing) = serde_json::from_str::<HistoryRecord>(&line) {
            if existing.v == FORMAT_VERSION && existing.run_id == run_id {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

fn lock_path_for(file_path: &Path) -> PathBuf {
    let mut name = file_path.as_os_str().to_os_string();
    name.push(".lock");
    PathBuf::from(name)
}

fn count_lines(path: &Path) -> std::io::Result<usize> {
    let file = File::open(path)?;
    Ok(BufReader::new(file).lines().count())
}

/// Rewrites `file_path` with only its own newest [`MAX_RUNS_PER_DOCUMENT`]
/// lines (issue #649: "once a file reaches 100 lines, osi rewrites it
/// with the newest 50"), through a temporary file in the same
/// directory and a rename -- so a reader (which never locks) always
/// sees either the whole old file or the whole new one, never a
/// half-written one. Caller already holds the lock.
fn compact(file_path: &Path) -> std::io::Result<()> {
    let lines = read_raw_lines(file_path)?;
    let kept: Vec<&String> = if lines.len() > MAX_RUNS_PER_DOCUMENT {
        lines[lines.len() - MAX_RUNS_PER_DOCUMENT..]
            .iter()
            .collect()
    } else {
        lines.iter().collect()
    };
    let dir = file_path.parent().unwrap_or_else(|| Path::new("."));
    // `tempfile` makes a file that is the user's alone (`0600`).
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    for line in &kept {
        tmp.write_all(line.as_bytes())?;
        tmp.write_all(b"\n")?;
    }
    tmp.flush()?;
    tmp.persist(file_path).map_err(|e| e.error)?;
    Ok(())
}

/// Every raw line in `path`, as-is -- used by [`compact`], which
/// rewrites verbatim text rather than re-serializing already-valid
/// records (and so never silently fixes up a line [`read_records`]
/// itself would have skipped).
fn read_raw_lines(path: &Path) -> std::io::Result<Vec<String>> {
    let mut data = String::new();
    File::open(path)?.read_to_string(&mut data)?;
    Ok(data.lines().map(str::to_string).collect())
}

/// Reads every record `document_path`'s own history file holds (no
/// lock -- readers never take one), tolerating a corrupt line, an
/// unknown `v`, a torn last line, and a line over [`MAX_LINE_BYTES`]:
/// each is skipped without losing the lines around it. A repeated
/// `run_id` counts once (the first one read wins). `None`
/// (`history_dir` missing, or no file for this document yet) reads
/// the same as an empty history.
pub fn read_records(history_dir: &Path, document_path: &str) -> Vec<HistoryRecord> {
    let file_path = history_file_path(history_dir, document_path);
    parse_records_file(&file_path)
}

/// [`read_records`]'s own per-line parse, shared with
/// [`read_all_records`]: tolerates a corrupt line, an unknown `v`, a
/// torn last line, and a line over [`MAX_LINE_BYTES`], and a
/// repeated `run_id` within the one file counts once (the first one
/// read wins). `[]` for a file that doesn't exist.
fn parse_records_file(file_path: &Path) -> Vec<HistoryRecord> {
    let Ok(mut file) = File::open(file_path) else {
        return Vec::new();
    };
    let mut data = Vec::new();
    if file.read_to_end(&mut data).is_err() {
        return Vec::new();
    }
    let mut seen_run_ids = std::collections::BTreeSet::new();
    let mut out = Vec::new();
    for raw in data.split(|b| *b == b'\n') {
        if raw.is_empty() || raw.len() > MAX_LINE_BYTES {
            continue;
        }
        let Ok(text) = std::str::from_utf8(raw) else {
            continue;
        };
        let Ok(record) = serde_json::from_str::<HistoryRecord>(text) else {
            continue;
        };
        if record.v != FORMAT_VERSION {
            continue;
        }
        if !seen_run_ids.insert(record.run_id.clone()) {
            continue;
        }
        out.push(record);
    }
    out
}

/// Every record in every document's own history file under
/// `history_dir` (the Runs screen's own earlier runs,
/// issue #698: "newest first across every document") -- `[]`
/// for a missing directory, same as [`read_records`] reads an empty
/// history. Files are named by a document's own hash
/// ([`history_file_path`]), never by anything readable on its own,
/// so this has no way to tell which document a file is for beyond
/// what [`parse_records_file`] itself reads back out of each line.
pub fn read_all_records(history_dir: &Path) -> Vec<HistoryRecord> {
    let Ok(entries) = std::fs::read_dir(history_dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if is_history_file(&path) {
            out.extend(parse_records_file(&path));
        }
    }
    out
}

/// Whether [`read_all_records`]'s own result for `history_dir` might
/// have changed since a caller's last read (the Runs
/// screen, refreshed every two seconds): the latest modification time
/// across the directory's own `.jsonl` files, listed and `stat`ed but
/// never read or parsed -- far cheaper than re-reading and re-parsing
/// every record on every refresh tick just to find out most of them
/// (every one, usually) didn't change. `None` with no directory, or
/// none of its own `.jsonl` files -- a caller that already has a
/// `None` from last time and still gets one now has nothing new
/// either way.
pub fn history_dir_signature(history_dir: &Path) -> Option<std::time::SystemTime> {
    let entries = std::fs::read_dir(history_dir).ok()?;
    let mut latest: Option<std::time::SystemTime> = None;
    for entry in entries.flatten() {
        let path = entry.path();
        if !is_history_file(&path) {
            continue;
        }
        let Ok(modified) = entry.metadata().and_then(|meta| meta.modified()) else {
            continue;
        };
        latest = Some(match latest {
            Some(prev) if prev >= modified => prev,
            _ => modified,
        });
    }
    latest
}

/// Issue #649's total-size eviction: "at most 500 documents and 64
/// MiB in total. Beyond that, the files written least recently are
/// removed first." Meant to run occasionally (once per `osi`
/// invocation that writes history is plenty), not on every append.
pub fn evict_if_needed(history_dir: &Path) -> std::io::Result<()> {
    let Ok(entries) = std::fs::read_dir(history_dir) else {
        return Ok(());
    };
    let mut files: Vec<(PathBuf, std::time::SystemTime, u64)> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !is_history_file(&path) {
            continue;
        }
        let Ok(meta) = entry.metadata() else { continue };
        let modified = meta.modified().unwrap_or(std::time::SystemTime::UNIX_EPOCH);
        files.push((path, modified, meta.len()));
    }
    files.sort_by_key(|(_, modified, _)| *modified);
    let mut total: u64 = files.iter().map(|(_, _, len)| len).sum();
    let mut count = files.len();
    let mut idx = 0;
    while (count > MAX_DOCUMENTS || total > MAX_TOTAL_BYTES) && idx < files.len() {
        let (path, _, len) = &files[idx];
        let lock_path = lock_path_for(path);
        // Holds the file's own lock before removing it (or its lock
        // file): skips a file another process is still mid-append or
        // mid-compaction on, rather than deleting it out from under
        // them, and leaves it for a later eviction pass instead.
        if let Ok(Some(_lock)) = FileLock::try_acquire(&lock_path) {
            if std::fs::remove_file(path).is_ok() {
                total = total.saturating_sub(*len);
                count -= 1;
            }
            let _ = std::fs::remove_file(&lock_path);
        }
        idx += 1;
    }
    Ok(())
}

// ---------------------------------------------------------------------
// Statistics
// ---------------------------------------------------------------------

/// Nearest-rank percentile of an already-sorted slice (issue #649).
fn nearest_rank(sorted: &[f64], p: f64) -> f64 {
    let n = sorted.len();
    let rank = ((p / 100.0) * n as f64).ceil().max(1.0) as usize;
    sorted[rank.min(n) - 1]
}

fn percentile_with_threshold(values: &[f64], p: f64, min_count: usize) -> Option<f64> {
    if values.len() < min_count {
        return None;
    }
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    Some(nearest_rank(&sorted, p))
}

/// The median of `values`, `None` when there are none: with an even
/// number of them, halfway between the middle two, where
/// [`nearest_rank`] takes the lower one.
fn median(values: &[f64]) -> Option<f64> {
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    let upper = *sorted.get(sorted.len() / 2)?;
    if sorted.len() % 2 == 1 {
        return Some(upper);
    }
    Some((sorted[sorted.len() / 2 - 1] + upper) / 2.0)
}

/// The whole-run statistics (issue #649: "once there are enough runs
/// of the same version of a document"): `None` with fewer than 3 ok
/// runs of the *same* `document_hash`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RunStats {
    pub count: usize,
    pub p50_s: f64,
    pub p10_s: Option<f64>,
    pub p90_s: Option<f64>,
    /// The median of the whole run's own tokens (sent + received),
    /// over the same pool `p50_s` comes from (issue #678's "usual"
    /// tokens, Tape's own `+12% Usual` in the Totals row) -- `None`
    /// below [`P50_MIN_RUNS`], same threshold as `p50_s` itself.
    pub tokens_p50: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct StepStats {
    pub count: usize,
    pub busy_p50_s: Option<f64>,
    pub busy_p10_s: Option<f64>,
    pub busy_p90_s: Option<f64>,
    /// p50 of the step's own `start_s`/`end_s` (run-relative
    /// seconds), pooled the same "earlier versions" way `busy_p50_s`
    /// is -- the Time screen's own ghost bars (issue #650), shifted
    /// by how far ahead or behind the current run is at its ETA
    /// anchor. `None` below [`P50_MIN_RUNS`], same threshold as every
    /// other p50 here.
    pub start_p50_s: Option<f64>,
    pub end_p50_s: Option<f64>,
    /// The median of this step's own tokens (sent + received),
    /// pooled the same "earlier versions" way `busy_p50_s` is
    /// (issue #678's "usual" tokens: `usually 155 t` on a row ahead,
    /// `+47%` beside a finished one) -- counts only the runs where
    /// this step actually recorded a token figure (a tool step
    /// never does), and is `None` below [`P50_MIN_RUNS`] of those.
    pub tokens_p50: Option<u64>,
    /// `tokens_p50`'s own two halves (issue #688's Signal axis,
    /// §3.5: the sent axis holds 1.5x "the usual largest step"'s
    /// own *sent* figure, the received axis likewise its own
    /// *received* figure, each separately -- `tokens_p50` alone
    /// (sent plus received together) answers a different question
    /// (the Tape's bar unit). Pooled and divided by passes the
    /// same way `tokens_p50` is, and `None` below the same
    /// threshold.
    pub tokens_sent_p50: Option<u64>,
    pub tokens_received_p50: Option<u64>,
}

#[derive(Debug, Clone, Default)]
pub struct DocumentStats {
    /// How many ok runs share the *current* document hash, a resumed
    /// run ([`HistoryRecord::resumed`]) not counted, whatever
    /// their count -- shown as `history: N of 3 runs` (issue #649)
    /// while below the threshold `whole_run` itself needs.
    pub same_hash_ok_count: usize,
    pub whole_run: Option<RunStats>,
    /// Keyed the same way [`HistoryRecord::steps`] is -- pooled
    /// across *every* ok run of this document path, any hash
    /// (DESIGN.md's "earlier versions" pooling).
    /// Shared with the header of every frame, never copied into it.
    pub per_step: Arc<BTreeMap<String, StepStats>>,
    /// Each phase's usual time and how often it did work, in plan
    /// order, over the newest runs of any version that ran the whole
    /// document.
    pub phases: Arc<Vec<PhaseUsual>>,
    run_figures: RefCell<Option<RunFigures>>,
}

/// What a run's figures against its document's history come from. They
/// change with what osi observes of the run, not with the time, so
/// however often it is drawn the ETA is worked out once per
/// [`RunModel::revision`], and each finished step is added once.
#[derive(Debug, Clone)]
struct RunFigures {
    /// [`RunModel::id`] and [`PlanTree::id`].
    of: (u64, u64),
    /// The [`RunModel::revision`] `eta` was worked out at.
    revision: u64,
    eta: RunEta,
    finished_steps: FinishedSteps,
}

/// Tokens used, against the usual tokens of the same steps.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct StepsUsage {
    used: u64,
    usual: u64,
}

/// The sum over the finished steps that have a usual figure, and how
/// much of the model's logs is in it. Both logs only grow.
#[derive(Debug, Clone, Default)]
struct FinishedSteps {
    usage: StepsUsage,
    /// What each of [`RunModel::step_intervals`] added so far is in
    /// `usage` with: nothing for one without tokens or a usual figure.
    counted: Vec<StepsUsage>,
    /// How many of [`RunModel::backfilled_intervals`].
    backfills_added: usize,
    /// How many intervals were read to get here.
    #[cfg(test)]
    intervals_read: usize,
}

impl FinishedSteps {
    /// Adds what has finished, or got its tokens, since the last call.
    fn add_new(&mut self, header: &crate::render::Header, model: &RunModel, plan: &PlanTree) {
        let intervals = model.step_intervals();
        let backfilled = model.backfilled_intervals();
        // One not counted yet has its tokens when it is added below.
        for &index in &backfilled[self.backfills_added..] {
            if let Some(&before) = self.counted.get(index) {
                let now = self.read(&intervals[index], header, plan);
                self.usage.used = self.usage.used - before.used + now.used;
                self.usage.usual = self.usage.usual - before.usual + now.usual;
                self.counted[index] = now;
            }
        }
        for interval in &intervals[self.counted.len()..] {
            let now = self.read(interval, header, plan);
            self.usage.used += now.used;
            self.usage.usual += now.usual;
            self.counted.push(now);
        }
        self.backfills_added = backfilled.len();
    }

    /// What `interval` counts for as its tokens stand.
    fn read(
        &mut self,
        interval: &crate::model::StepInterval,
        header: &crate::render::Header,
        plan: &PlanTree,
    ) -> StepsUsage {
        #[cfg(test)]
        {
            self.intervals_read += 1;
        }
        if interval.tokens_sent.is_none() && interval.tokens_received.is_none() {
            return StepsUsage::default();
        }
        step_usual_tokens(&interval.path, plan, header).map_or_else(StepsUsage::default, |usual| {
            StepsUsage {
                used: interval.tokens_sent.unwrap_or(0) + interval.tokens_received.unwrap_or(0),
                usual,
            }
        })
    }
}

/// The newest `limit` successful runs of `records`, newest first --
/// ties (an absent or unparseable `started_at`) sort last, never crash
/// the sort.
fn newest_ok(records: &[HistoryRecord], limit: usize) -> Vec<&HistoryRecord> {
    newest(records.iter().filter(|r| r.outcome == Outcome::Ok), limit)
}

/// [`newest_ok`], of the runs that ran the whole document: never a
/// resumed one that reused steps (issue #936).
pub(crate) fn newest_whole_ok(records: &[HistoryRecord], limit: usize) -> Vec<&HistoryRecord> {
    let whole_ok = |r: &&HistoryRecord| r.outcome == Outcome::Ok && !r.resumed;
    newest(records.iter().filter(whole_ok), limit)
}

fn newest<'a>(
    records: impl Iterator<Item = &'a HistoryRecord>,
    limit: usize,
) -> Vec<&'a HistoryRecord> {
    let mut sorted: Vec<&HistoryRecord> = records.collect();
    sorted.sort_by(|a, b| {
        let ta = parse_instant(&a.started_at);
        let tb = parse_instant(&b.started_at);
        tb.cmp(&ta)
    });
    sorted.truncate(limit);
    sorted
}

/// Works out [`DocumentStats`] from a document's own history records
/// (issue #649): `current_hash` is the current run's own
/// `document_hash`, `None` for a watch with no hash at all (no
/// whole-run figures either way). Only `Outcome::Ok` runs ever feed a
/// statistic; `records` need not be pre-filtered or pre-sorted.
/// `plan` names the phases and their order.
pub fn compute_stats(
    records: &[HistoryRecord],
    current_hash: Option<&str>,
    plan: &PlanTree,
) -> DocumentStats {
    // A resumed run (issue #936) says how long and how large each step
    // it ran was, never how long the whole run is or where in it a
    // step comes.
    let whole_ok = newest_whole_ok(records, NEWEST_RUNS_FOR_STATS);
    let newest_ok = newest_ok(records, NEWEST_RUNS_FOR_STATS);

    let same_hash: Vec<&HistoryRecord> = whole_ok
        .iter()
        .copied()
        .filter(|r| current_hash.is_some() && r.document_hash.as_deref() == current_hash)
        .collect();
    let same_hash_ok_count = same_hash.len();
    let whole_run = if same_hash_ok_count >= P50_MIN_RUNS {
        let wall: Vec<f64> = same_hash.iter().map(|r| r.wall_s).collect();
        let tokens: Vec<f64> = same_hash
            .iter()
            .map(|r| (r.tokens_sent + r.tokens_received) as f64)
            .collect();
        Some(RunStats {
            count: same_hash_ok_count,
            p50_s: percentile_with_threshold(&wall, 50.0, P50_MIN_RUNS).unwrap_or(0.0),
            p10_s: percentile_with_threshold(&wall, 10.0, P10_P90_MIN_RUNS),
            p90_s: percentile_with_threshold(&wall, 90.0, P10_P90_MIN_RUNS),
            tokens_p50: median(&tokens).map(|v| v.round() as u64),
        })
    } else {
        None
    };

    let mut keys: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    for r in newest_ok.iter().chain(&whole_ok) {
        keys.extend(r.steps.keys().cloned());
    }
    let mut per_step = BTreeMap::new();
    for key in &keys {
        let busy: Vec<f64> = newest_ok
            .iter()
            .filter_map(|r| r.steps.get(key).map(|s| s.busy_s))
            .collect();
        // Pooled across every ok run of this path, any hash
        // (DESIGN.md's "earlier versions" pooling) -- shown
        // generically for a step.
        let start_s: Vec<f64> = whole_ok
            .iter()
            .filter_map(|r| r.steps.get(key).map(|s| s.start_s))
            .collect();
        let end_s: Vec<f64> = whole_ok
            .iter()
            .filter_map(|r| r.steps.get(key).map(|s| s.end_s))
            .collect();
        // Divided by the run's own `passes` on this key: a loop
        // step's stripped key sums every pass of that one run
        // together (`build_steps`'s own comment), so taking the
        // median of those per-run sums would read as the usual size
        // of the whole loop, not of one pass -- every caller of this
        // key's own `tokens_p50` wants a single typical pass's size
        // (the Tape's own fallback when a pass has no literal key of
        // its own yet). A non-loop step's `passes` is always 1, so
        // this is unchanged for it.
        let tokens: Vec<f64> = newest_ok
            .iter()
            .filter_map(|r| r.steps.get(key))
            .filter_map(|s| match (s.tokens_sent, s.tokens_received) {
                (None, None) => None,
                (sent, received) => {
                    let total = sent.unwrap_or(0) + received.unwrap_or(0);
                    Some(total as f64 / s.passes.max(1) as f64)
                }
            })
            .collect();
        // Same pool and the same per-pass division as `tokens`
        // above, split into its own sent/received half -- a run
        // where this step recorded one side but not the other (a
        // tool never records either) still contributes a `0.0` for
        // the side it has nothing for, same as `tokens` itself
        // folding a missing side to `0` before summing.
        let tokens_sent: Vec<f64> = newest_ok
            .iter()
            .filter_map(|r| r.steps.get(key))
            .filter_map(|s| match (s.tokens_sent, s.tokens_received) {
                (None, None) => None,
                (sent, _) => Some(sent.unwrap_or(0) as f64 / s.passes.max(1) as f64),
            })
            .collect();
        let tokens_received: Vec<f64> = newest_ok
            .iter()
            .filter_map(|r| r.steps.get(key))
            .filter_map(|s| match (s.tokens_sent, s.tokens_received) {
                (None, None) => None,
                (_, received) => Some(received.unwrap_or(0) as f64 / s.passes.max(1) as f64),
            })
            .collect();
        per_step.insert(
            key.clone(),
            StepStats {
                count: busy.len(),
                busy_p50_s: percentile_with_threshold(&busy, 50.0, P50_MIN_RUNS),
                busy_p10_s: percentile_with_threshold(&busy, 10.0, P10_P90_MIN_RUNS),
                busy_p90_s: percentile_with_threshold(&busy, 90.0, P10_P90_MIN_RUNS),
                start_p50_s: percentile_with_threshold(&start_s, 50.0, P50_MIN_RUNS),
                end_p50_s: percentile_with_threshold(&end_s, 50.0, P50_MIN_RUNS),
                tokens_p50: percentile_with_threshold(&tokens, 50.0, P50_MIN_RUNS)
                    .map(|v| v.round() as u64),
                tokens_sent_p50: percentile_with_threshold(&tokens_sent, 50.0, P50_MIN_RUNS)
                    .map(|v| v.round() as u64),
                tokens_received_p50: percentile_with_threshold(
                    &tokens_received,
                    50.0,
                    P50_MIN_RUNS,
                )
                .map(|v| v.round() as u64),
            },
        );
    }

    DocumentStats {
        same_hash_ok_count,
        whole_run,
        per_step: Arc::new(per_step),
        phases: Arc::new(phase_usuals(records, plan)),
        run_figures: RefCell::default(),
    }
}

// ---------------------------------------------------------------------
// History on the header
// ---------------------------------------------------------------------

/// Everything history has to say about the current run, written onto
/// `header`: the one place a screen's ETA, its rarer phases and its
/// deviation from the usual are worked out, so every screen shows the
/// same. Pure: the caller read `stats` in the first place.
pub fn apply_history_to_header(
    header: &mut crate::render::Header,
    stats: &DocumentStats,
    state: Option<&Value>,
    model: &RunModel,
    plan: &PlanTree,
    now: &str,
) {
    header.history_usual_total_s = stats.whole_run.map(|r| r.p50_s);
    header.history_usual_total_tokens = stats.whole_run.and_then(|r| r.tokens_p50);
    header.history_same_hash_count = Some(stats.same_hash_ok_count);
    header.history_step_usual = Arc::clone(&stats.per_step);
    header.history_phases = Arc::clone(&stats.phases);

    let mut run_figures = stats.run_figures.borrow_mut();
    let of = (model.id(), plan.id());
    if run_figures.as_ref().is_some_and(|figures| figures.of != of) {
        *run_figures = None;
    }
    let figures = run_figures.get_or_insert_with(|| RunFigures {
        of,
        revision: model.revision(),
        eta: run_eta(&stats.phases, model, plan),
        finished_steps: FinishedSteps::default(),
    });
    if figures.revision != model.revision() {
        figures.revision = model.revision();
        figures.eta = run_eta(&stats.phases, model, plan);
    }
    figures.finished_steps.add_new(header, model, plan);

    let ended = state.is_some_and(crate::model::run_ended) || model.run_ended_by_events();
    let knows_a_phase = stats.phases.iter().any(|phase| phase.usual_s.is_some());
    if ended {
        // An ended run shows when it ended.
        header.history_eta_ts = header.run_end_ts.clone().filter(|_| knows_a_phase);
        header.history_eta_rarer = Vec::new();
    } else {
        // Nobody knows when the answer comes.
        let asks = !header.waits.open.is_empty();
        header.history_eta_ts = figures.eta.eta_ts(now).filter(|_| !asks);
        header.history_eta_rarer = figures.eta.rarer.clone();
    }
    let succeeded = match state.filter(|state| crate::model::run_ended(state)) {
        Some(state) => matches!(ended_outcome(state), crate::model::EndedOutcome::Ok),
        None => model.run_end_ok() == Some(true),
    };
    header.usual_dev_pct = usual_dev_pct(header, figures.finished_steps.usage, succeeded);
}

/// The run's deviation from its usual tokens, in percent. While it
/// runs: what the finished steps that have a usual figure used,
/// against the sum of those figures, a step without one being on
/// neither side. Once it has succeeded: the whole run against the
/// usual run. A run that failed or was cancelled stopped part of the
/// way through one, so its steps' figure stands, as it does when this
/// version of the document has run too few times to have a usual run.
fn usual_dev_pct(
    header: &crate::render::Header,
    finished_steps: StepsUsage,
    succeeded: bool,
) -> Option<f64> {
    let usual_run = header.history_usual_total_tokens.filter(|_| succeeded);
    let StepsUsage { used, usual } = usual_run.map_or(finished_steps, |usual| StepsUsage {
        used: header.tokens_sent + header.tokens_received,
        usual,
    });
    (usual > 0).then_some((used as f64 - usual as f64) / usual as f64 * 100.0)
}

/// A step's usual tokens, unless all history has for it is what it
/// folded into [`OTHER_STEP`], which is no step's own figure.
fn step_usual_tokens(path: &str, plan: &PlanTree, header: &crate::render::Header) -> Option<u64> {
    if display_key(path, plan).as_deref() == Some(OTHER_STEP) {
        return None;
    }
    crate::screens::tape_row_usual_tokens(path, plan, header)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::os::unix::fs::PermissionsExt;

    fn step(start_s: f64, end_s: f64, busy_s: f64, passes: u64, ok: bool) -> StepRecord {
        StepRecord {
            start_s,
            end_s,
            busy_s,
            passes,
            tokens_sent: None,
            tokens_received: None,
            cost_usd: None,
            ok,
        }
    }

    fn record(
        run_id: &str,
        started_at: &str,
        wall_s: f64,
        outcome: Outcome,
        hash: &str,
    ) -> HistoryRecord {
        HistoryRecord {
            v: FORMAT_VERSION,
            run_id: run_id.to_string(),
            document: "/doc.yml".to_string(),
            config: None,
            run_dir: None,
            document_hash: Some(hash.to_string()),
            engine: Some("cof".to_string()),
            label: None,
            started_at: started_at.to_string(),
            ended_at: started_at.to_string(),
            outcome,
            wall_s,
            resumed: false,
            effects_run: 1,
            tokens_sent: 0,
            tokens_received: 0,
            cost_usd: None,
            steps: BTreeMap::new(),
            phases: BTreeMap::new(),
        }
    }

    #[test]
    fn display_key_of_prime_itself_is_none() {
        let plan = PlanTree::empty();
        assert_eq!(display_key("prime", &plan), None);
    }

    #[test]
    fn normalize_iter_segments_replaces_only_real_pass_segments() {
        assert_eq!(
            normalize_iter_segments("items.iter_3.step"),
            "items.iter_*.step"
        );
        assert_eq!(normalize_iter_segments("iteration.step"), "iteration.step");
    }

    #[test]
    fn merged_busy_s_counts_overlapping_ranges_once() {
        let total = merged_busy_s(vec![(0.0, 10.0), (5.0, 15.0), (20.0, 25.0)]);
        assert_eq!(total, 20.0);
    }

    #[test]
    fn nearest_rank_percentiles_match_known_values() {
        let sorted: Vec<f64> = (1..=20).map(f64::from).collect();
        assert_eq!(nearest_rank(&sorted, 50.0), 10.0);
        assert_eq!(nearest_rank(&sorted, 90.0), 18.0);
        assert_eq!(nearest_rank(&sorted, 10.0), 2.0);
    }

    #[test]
    fn percentile_thresholds_gate_p50_at_3_and_p10_p90_at_5() {
        let three = vec![1.0, 2.0, 3.0];
        assert!(percentile_with_threshold(&three, 50.0, P50_MIN_RUNS).is_some());
        assert!(percentile_with_threshold(&three, 90.0, P10_P90_MIN_RUNS).is_none());
        let two = vec![1.0, 2.0];
        assert!(percentile_with_threshold(&two, 50.0, P50_MIN_RUNS).is_none());
    }

    #[test]
    fn compute_stats_uses_only_ok_runs_of_the_same_hash_for_whole_run_figures() {
        let records = vec![
            record("r1", "2026-01-01T00:00:00Z", 100.0, Outcome::Ok, "h1"),
            record("r2", "2026-01-01T00:01:00Z", 110.0, Outcome::Ok, "h1"),
            record("r3", "2026-01-01T00:02:00Z", 90.0, Outcome::Ok, "h1"),
            record("r4", "2026-01-01T00:03:00Z", 500.0, Outcome::Failed, "h1"),
            record("r5", "2026-01-01T00:04:00Z", 1000.0, Outcome::Ok, "h2"),
        ];
        let stats = compute_stats(&records, Some("h1"), &PlanTree::empty());
        assert_eq!(stats.same_hash_ok_count, 3);
        let whole_run = stats.whole_run.expect("3 ok runs meets the p50 threshold");
        assert_eq!(whole_run.count, 3);
        assert_eq!(whole_run.p50_s, 100.0);
    }

    #[test]
    fn compute_stats_shows_no_whole_run_figures_after_an_edit() {
        let records = vec![
            record("r1", "2026-01-01T00:00:00Z", 100.0, Outcome::Ok, "old-hash"),
            record("r2", "2026-01-01T00:01:00Z", 110.0, Outcome::Ok, "old-hash"),
            record("r3", "2026-01-01T00:02:00Z", 90.0, Outcome::Ok, "old-hash"),
        ];
        let stats = compute_stats(&records, Some("new-hash"), &PlanTree::empty());
        assert_eq!(stats.same_hash_ok_count, 0);
        assert!(stats.whole_run.is_none());
    }

    #[test]
    fn compute_stats_pools_per_step_figures_across_every_hash() {
        let mut r1 = record("r1", "2026-01-01T00:00:00Z", 100.0, Outcome::Ok, "h1");
        r1.steps
            .insert("plan".to_string(), step(0.0, 10.0, 10.0, 1, true));
        let mut r2 = record("r2", "2026-01-01T00:01:00Z", 100.0, Outcome::Ok, "h2");
        r2.steps
            .insert("plan".to_string(), step(0.0, 12.0, 12.0, 1, true));
        let mut r3 = record("r3", "2026-01-01T00:02:00Z", 100.0, Outcome::Ok, "h2");
        r3.steps
            .insert("plan".to_string(), step(0.0, 11.0, 11.0, 1, true));
        let stats = compute_stats(&[r1, r2, r3], Some("h2"), &PlanTree::empty());
        let plan_stats = stats.per_step.get("plan").expect("pooled across hashes");
        assert_eq!(plan_stats.count, 3);
        assert!(plan_stats.busy_p50_s.is_some());
    }

    /// Issue #650's own ghost bars need a step's usual `start_s`/
    /// `end_s`, not just its usual `busy_s` -- pooled the same
    /// "earlier versions" way.
    #[test]
    fn compute_stats_pools_per_step_start_and_end_times() {
        let mut r1 = record("r1", "2026-01-01T00:00:00Z", 100.0, Outcome::Ok, "h1");
        r1.steps
            .insert("plan".to_string(), step(10.0, 20.0, 10.0, 1, true));
        let mut r2 = record("r2", "2026-01-01T00:01:00Z", 100.0, Outcome::Ok, "h1");
        r2.steps
            .insert("plan".to_string(), step(12.0, 22.0, 10.0, 1, true));
        let mut r3 = record("r3", "2026-01-01T00:02:00Z", 100.0, Outcome::Ok, "h1");
        r3.steps
            .insert("plan".to_string(), step(14.0, 24.0, 10.0, 1, true));
        let stats = compute_stats(&[r1, r2, r3], Some("h1"), &PlanTree::empty());
        let plan_stats = stats.per_step.get("plan").unwrap();
        assert_eq!(plan_stats.start_p50_s, Some(12.0));
        assert_eq!(plan_stats.end_p50_s, Some(22.0));
    }

    /// Below [`P50_MIN_RUNS`], there aren't enough runs for a usual
    /// start/end either.
    #[test]
    fn compute_stats_leaves_start_and_end_p50_unset_with_too_few_runs() {
        let mut r1 = record("r1", "2026-01-01T00:00:00Z", 100.0, Outcome::Ok, "h1");
        r1.steps
            .insert("plan".to_string(), step(10.0, 20.0, 10.0, 1, true));
        let stats = compute_stats(&[r1], Some("h1"), &PlanTree::empty());
        let plan_stats = stats.per_step.get("plan").unwrap();
        assert_eq!(plan_stats.start_p50_s, None);
        assert_eq!(plan_stats.end_p50_s, None);
    }

    fn step_with_tokens(sent: u64, received: u64) -> StepRecord {
        StepRecord {
            tokens_sent: Some(sent),
            tokens_received: Some(received),
            ..step(0.0, 1.0, 1.0, 1, true)
        }
    }

    /// Issue #678's own "usual" tokens, per step: the median of
    /// tokens sent+received, pooled across every ok run (any hash)
    /// the same way `busy_p50_s` is.
    #[test]
    fn compute_stats_gives_the_median_tokens_per_step() {
        let mut r1 = record("r1", "2026-01-01T00:00:00Z", 100.0, Outcome::Ok, "h1");
        r1.steps
            .insert("plan".to_string(), step_with_tokens(150, 4));
        let mut r2 = record("r2", "2026-01-01T00:01:00Z", 100.0, Outcome::Ok, "h1");
        r2.steps
            .insert("plan".to_string(), step_with_tokens(158, 6));
        let mut r3 = record("r3", "2026-01-01T00:02:00Z", 100.0, Outcome::Ok, "h1");
        r3.steps
            .insert("plan".to_string(), step_with_tokens(146, 6));
        let stats = compute_stats(&[r1, r2, r3], Some("h1"), &PlanTree::empty());
        let plan_stats = stats.per_step.get("plan").unwrap();
        // sorted totals: 152, 154, 164 -> median 154
        assert_eq!(plan_stats.tokens_p50, Some(154));
    }

    /// Issue #688's own Signal axis: `tokens_sent_p50`/
    /// `tokens_received_p50` are the same pooled median as
    /// `tokens_p50`, split into their own two halves rather than
    /// read back out of the combined total.
    #[test]
    fn compute_stats_splits_the_median_tokens_into_sent_and_received() {
        let mut r1 = record("r1", "2026-01-01T00:00:00Z", 100.0, Outcome::Ok, "h1");
        r1.steps
            .insert("plan".to_string(), step_with_tokens(150, 4));
        let mut r2 = record("r2", "2026-01-01T00:01:00Z", 100.0, Outcome::Ok, "h1");
        r2.steps
            .insert("plan".to_string(), step_with_tokens(158, 6));
        let mut r3 = record("r3", "2026-01-01T00:02:00Z", 100.0, Outcome::Ok, "h1");
        r3.steps
            .insert("plan".to_string(), step_with_tokens(146, 6));
        let stats = compute_stats(&[r1, r2, r3], Some("h1"), &PlanTree::empty());
        let plan_stats = stats.per_step.get("plan").unwrap();
        // sent: 146, 150, 158 -> median 150; received: 4, 6, 6 -> median 6.
        assert_eq!(plan_stats.tokens_sent_p50, Some(150));
        assert_eq!(plan_stats.tokens_received_p50, Some(6));
    }

    /// A loop step's stripped key sums every pass of one run
    /// together (`drafts.iter_*.draft`'s own comment) -- the median
    /// this gives must still read as one typical pass's size, not
    /// the whole loop's, since the Tape falls back to this key when
    /// a specific pass has no literal history of its own yet.
    #[test]
    fn compute_stats_divides_a_loop_steps_tokens_by_its_own_passes() {
        let mut r1 = record("r1", "2026-01-01T00:00:00Z", 100.0, Outcome::Ok, "h1");
        r1.steps.insert(
            "drafts.iter_*.draft".to_string(),
            StepRecord {
                tokens_sent: Some(450),
                tokens_received: Some(0),
                ..step(0.0, 1.0, 1.0, 3, true)
            },
        );
        let mut r2 = record("r2", "2026-01-01T00:01:00Z", 100.0, Outcome::Ok, "h1");
        r2.steps.insert(
            "drafts.iter_*.draft".to_string(),
            StepRecord {
                tokens_sent: Some(456),
                tokens_received: Some(0),
                ..step(0.0, 1.0, 1.0, 3, true)
            },
        );
        let mut r3 = record("r3", "2026-01-01T00:02:00Z", 100.0, Outcome::Ok, "h1");
        r3.steps.insert(
            "drafts.iter_*.draft".to_string(),
            StepRecord {
                tokens_sent: Some(462),
                tokens_received: Some(0),
                ..step(0.0, 1.0, 1.0, 3, true)
            },
        );
        let stats = compute_stats(&[r1, r2, r3], Some("h1"), &PlanTree::empty());
        let loop_stats = stats.per_step.get("drafts.iter_*.draft").unwrap();
        // Per-run averages 150, 152, 154 -> median 152, never the
        // raw per-run sums' own median of 456.
        assert_eq!(loop_stats.tokens_p50, Some(152));
    }

    #[test]
    fn compute_stats_leaves_step_tokens_unset_with_too_few_runs() {
        let mut r1 = record("r1", "2026-01-01T00:00:00Z", 100.0, Outcome::Ok, "h1");
        r1.steps
            .insert("plan".to_string(), step_with_tokens(150, 4));
        let stats = compute_stats(&[r1], Some("h1"), &PlanTree::empty());
        let plan_stats = stats.per_step.get("plan").unwrap();
        assert_eq!(plan_stats.tokens_p50, None);
    }

    /// A step a plan-known run doesn't always run (an untaken `if`
    /// branch, say) never recorded a token figure at all for that
    /// run -- those runs are left out of the median, not counted as
    /// zero tokens.
    #[test]
    fn compute_stats_skips_runs_with_no_token_figure_for_a_step() {
        let mut r1 = record("r1", "2026-01-01T00:00:00Z", 100.0, Outcome::Ok, "h1");
        r1.steps
            .insert("tool".to_string(), step(0.0, 1.0, 1.0, 1, true));
        let mut r2 = record("r2", "2026-01-01T00:01:00Z", 100.0, Outcome::Ok, "h1");
        r2.steps
            .insert("tool".to_string(), step(0.0, 1.0, 1.0, 1, true));
        let mut r3 = record("r3", "2026-01-01T00:02:00Z", 100.0, Outcome::Ok, "h1");
        r3.steps
            .insert("tool".to_string(), step(0.0, 1.0, 1.0, 1, true));
        let stats = compute_stats(&[r1, r2, r3], Some("h1"), &PlanTree::empty());
        let tool_stats = stats.per_step.get("tool").unwrap();
        assert_eq!(tool_stats.tokens_p50, None);
    }

    /// Issue #678's own "usual" tokens, for the whole run: the
    /// median of the run's own `tokens_sent + tokens_received`, over
    /// the same same-hash pool `p50_s` comes from.
    #[test]
    fn compute_stats_gives_the_median_tokens_for_the_whole_run() {
        fn record_with_tokens(
            run_id: &str,
            started_at: &str,
            sent: u64,
            received: u64,
        ) -> HistoryRecord {
            HistoryRecord {
                tokens_sent: sent,
                tokens_received: received,
                ..record(run_id, started_at, 100.0, Outcome::Ok, "h1")
            }
        }
        let records = vec![
            record_with_tokens("r1", "2026-01-01T00:00:00Z", 1296, 0),
            record_with_tokens("r2", "2026-01-01T00:01:00Z", 1386, 0),
            record_with_tokens("r3", "2026-01-01T00:02:00Z", 1324, 0),
        ];
        let stats = compute_stats(&records, Some("h1"), &PlanTree::empty());
        let whole_run = stats.whole_run.unwrap();
        assert_eq!(whole_run.tokens_p50, Some(1324));
    }

    /// With an even number of runs the usual run is halfway between the
    /// middle two, and a run that succeeded is compared with that.
    #[test]
    fn a_successful_run_is_compared_with_the_median_of_an_even_number_of_runs() {
        let totals = [
            1_766_887, 1_768_520, 1_776_433, 1_777_987, 1_781_031, 1_828_424, 1_877_761, 1_923_788,
            1_933_219, 1_975_458,
        ];
        let records: Vec<HistoryRecord> = totals
            .iter()
            .enumerate()
            .map(|(minute, total)| HistoryRecord {
                tokens_sent: total - 11_000,
                tokens_received: 11_000,
                ..record(
                    &format!("r{minute}"),
                    &format!("2026-01-01T00:{minute:02}:00Z"),
                    100.0,
                    Outcome::Ok,
                    "h1",
                )
            })
            .collect();
        let plan = PlanTree::empty();
        let stats = compute_stats(&records, Some("h1"), &plan);
        assert_eq!(stats.whole_run.unwrap().tokens_p50, Some(1_804_728));

        let ended = "2026-01-01T01:00:00Z";
        let state = json!({
            "runtime": {"last_run": {"completed_at": ended, "totals": {
                "tokens_sent": 1_897_858, "tokens_received": 11_800,
            }}},
            "prime": {"value": true, "meta": {"completed_at": ended, "error": null}},
        });
        let header = draw_header(&plan, &mut RunModel::new(), Some(&state), ended, &stats);
        let pct = header.usual_dev_pct.unwrap();
        assert_eq!(crate::format::format_usual_deviation(pct), "+6%");
    }

    #[test]
    fn newest_20_of_more_runs_are_used_for_statistics() {
        let mut records = Vec::new();
        for i in 0..25 {
            let wall = if i < 20 { 100.0 } else { 999.0 };
            records.push(record(
                &format!("r{i}"),
                &format!("2026-01-{:02}T00:00:00Z", i + 1),
                wall,
                Outcome::Ok,
                "h1",
            ));
        }
        let stats = compute_stats(&records, Some("h1"), &PlanTree::empty());
        assert_eq!(stats.same_hash_ok_count, 20);
        let whole_run = stats.whole_run.unwrap();
        assert_eq!(whole_run.p50_s, 100.0);
    }

    /// The state of a resumed run (issue #936), a minute after the
    /// run that saved it: `a` and `d` are the earlier run's, `b` is
    /// this run's own.
    fn resumed_state(b_completed_at: Option<&str>) -> Value {
        serde_json::json!({
            "prime": {"value": null, "meta": {"created_at": "2026-01-01T00:01:00.1Z", "completed_at": null, "error": null},
                "a": {"value": 1, "meta": {"created_at": "2026-01-01T00:00:00Z", "completed_at": "2026-01-01T00:00:10Z"}},
                "b": {"value": null, "meta": {"created_at": "2026-01-01T00:01:01Z", "completed_at": b_completed_at}},
                "d": {"value": 1, "meta": {"created_at": "2026-01-01T00:00:20Z", "completed_at": "2026-01-01T00:00:30Z"}}
            },
            "runtime": {"last_run": {"run_id": "resumed", "started_at": "2026-01-01T00:01:00Z",
                "completed_at": null, "document_hash": "h1"}}
        })
    }

    /// The usual times of the document [`resumed_state`] is a run of.
    fn resumed_document_stats() -> DocumentStats {
        let usual = |name: &str, usual_s: f64| PhaseUsual {
            name: name.to_string(),
            usual_s: Some(usual_s),
            usual_tokens: None,
            usual_cost_usd: None,
            range_s: Some((usual_s, usual_s)),
            worked_runs: 3,
            runs: 3,
        };
        DocumentStats {
            phases: Arc::new(vec![usual("a", 10.0), usual("b", 80.0), usual("d", 10.0)]),
            ..Default::default()
        }
    }

    /// [`resumed_state`] before `b` starts.
    fn resumed_state_before_b() -> Value {
        let mut state = resumed_state(None);
        state["prime"].as_object_mut().unwrap().remove("b");
        state
    }

    /// A resumed run's ETA takes the steps it reuses as done, and
    /// counts the ones it has yet to run again, saved or not. Which
    /// those are can change with an event alone.
    #[test]
    fn a_resumed_runs_eta_counts_the_saved_steps_it_runs_again() {
        let plan = compile_doc(
            "effects:\n  - {type: tool, name: a, provider: shell, params: {command: \"true\"}}\n  - {type: tool, name: b, provider: shell, params: {command: \"true\"}}\n  - {type: tool, name: d, provider: shell, params: {command: \"true\"}}\n",
        );
        let stats = resumed_document_stats();
        let mut model = RunModel::new();
        let mut eta = |event: Option<crate::observe::Event>, state: Option<&Value>, now: &str| {
            if let Some(event) = event {
                model.observe_event(&event);
            }
            if state.is_some() {
                model.state_changed();
            }
            let before_b = resumed_state_before_b();
            let state = state.unwrap_or(&before_b);
            let header = draw_header(&plan, &mut model, Some(state), now, &stats);
            header.history_eta_ts.unwrap()
        };
        // Every saved step reads as it was saved until the run's first
        // step starts.
        assert_eq!(
            eta(None, None, "2026-01-01T00:01:00.5Z"),
            "2026-01-01T00:02:21+00:00"
        );
        let start_b = event_start(1, "prime.b", "2026-01-01T00:01:01Z");
        assert_eq!(
            eta(Some(start_b), None, "2026-01-01T00:01:05Z"),
            "2026-01-01T00:02:31+00:00"
        );
        let b_finished = resumed_state(Some("2026-01-01T00:02:21Z"));
        assert_eq!(
            eta(None, Some(&b_finished), "2026-01-01T00:02:21Z"),
            "2026-01-01T00:02:31+00:00"
        );
    }

    /// Without a plan nothing says which saved steps run again, so each
    /// counts once it has started. One of them never makes the ETA leave
    /// out a step ahead of it that has yet to run.
    #[test]
    fn a_resumed_runs_eta_without_a_plan_counts_a_saved_step_once_it_starts() {
        let stats = resumed_document_stats();
        let mut model = RunModel::new();
        let mut eta = |state: &Value, now: &str| {
            model.state_changed();
            let plan = PlanTree::empty();
            let header = draw_header(&plan, &mut model, Some(state), now, &stats);
            header.history_eta_ts.unwrap()
        };
        assert_eq!(
            eta(&resumed_state_before_b(), "2026-01-01T00:01:01Z"),
            "2026-01-01T00:02:21+00:00"
        );
        assert_eq!(
            eta(&resumed_state(None), "2026-01-01T00:01:05Z"),
            "2026-01-01T00:02:21+00:00"
        );
        let mut d_running = resumed_state(Some("2026-01-01T00:02:21Z"));
        d_running["prime"]["d"]["meta"] =
            json!({"created_at": "2026-01-01T00:02:21Z", "completed_at": null});
        assert_eq!(
            eta(&d_running, "2026-01-01T00:02:22Z"),
            "2026-01-01T00:02:31+00:00"
        );
    }

    fn event_start(id: i64, path: &str, ts: &str) -> crate::observe::Event {
        crate::observe::Event::Start {
            ts: ts.to_string(),
            id: Some(id),
            path: path.to_string(),
            label: None,
        }
    }

    fn event_end(id: i64, path: &str, ts: &str) -> crate::observe::Event {
        crate::observe::Event::End {
            ts: ts.to_string(),
            id: Some(id),
            path: path.to_string(),
            ok: true,
            ms: Some(1000),
            error: None,
            tokens_sent: None,
            tokens_received: None,
            tokens_cached_in: None,
            tokens_cache_write: None,
            cost_usd: None,
        }
    }

    /// The final state of the resumed run [`resumed_state`] shows
    /// running: `b` and `d` ran in it, and `a`, unless `reran_a`, is
    /// still the earlier run's.
    fn resumed_final_state(reran_a: bool) -> Value {
        let mut state = resumed_state(Some("2026-01-01T00:01:05Z"));
        let done = "2026-01-01T00:01:07Z";
        state["prime"]["meta"]["completed_at"] = done.into();
        state["runtime"]["last_run"]["completed_at"] = done.into();
        state["prime"]["d"] = serde_json::json!({"value": 2, "meta": {
            "created_at": "2026-01-01T00:01:05.5Z", "completed_at": done,
            "tokens_sent": 7, "tokens_received": 1, "prompt_sent": "p"}});
        if reran_a {
            state["prime"]["a"]["meta"] = serde_json::json!({
                "created_at": "2026-01-01T00:01:00.2Z", "completed_at": "2026-01-01T00:01:00.9Z"});
        }
        state
    }

    fn resumed_record(model: &RunModel, state: &Value, plan: &PlanTree) -> HistoryRecord {
        build_record("/doc.yml", None, None, Some("cof"), state, model, plan).expect("a record")
    }

    /// Issue #936: the saved `a` and `d` finished in an earlier run,
    /// so neither is a step of this one until it runs again.
    #[test]
    fn a_resumed_runs_record_holds_only_the_steps_it_ran() {
        let plan = PlanTree::empty();
        let mut model = RunModel::new();
        let running = crate::model::ProcessState::Running;
        model.observe(&resumed_state(None), &plan, running.clone());
        model.observe(&resumed_final_state(false), &plan, running);
        let record = resumed_record(&model, &resumed_final_state(false), &plan);
        let steps: Vec<(&str, f64, u64)> = record
            .steps
            .iter()
            .map(|(key, s)| (key.as_str(), s.start_s, s.passes))
            .collect();
        assert_eq!(steps, [("b", 1.0, 1), ("d", 5.5, 1)]);
        let phases: Vec<(&str, f64, f64)> = record
            .phases
            .iter()
            .map(|(name, phase)| (name.as_str(), phase.start_s, phase.end_s))
            .collect();
        assert_eq!(phases, [("b", 1.0, 5.0), ("d", 5.5, 7.0)]);
    }

    /// A step this run ran only the rest of is no measure of the whole
    /// one: a `dynamic`, a `use` and a chain loop with a saved node
    /// inside stay out of the record, and so does the total of a loop
    /// body's step with a saved pass. The steps and passes this run ran
    /// whole stay in.
    #[test]
    fn a_resumed_runs_record_leaves_out_the_steps_it_ran_only_part_of() {
        let yaml = "effects:
  - name: box
    type: dynamic
    effects:
      - {name: x, type: tool, provider: json, params: {mode: parse, input: '1'}}
      - {name: y, type: tool, provider: json, params: {mode: parse, input: '1'}}
  - {name: gen, type: use, inline: 'effects: []'}
  - name: each
    type: loop
    each: {in: input.list, as: n}
    body:
      - {name: p, type: tool, provider: json, params: {mode: parse, input: '1'}}
      - {name: q, type: tool, provider: json, params: {mode: parse, input: '1'}}
  - name: whole
    type: dynamic
    effects:
      - {name: z, type: tool, provider: json, params: {mode: parse, input: '1'}}
";
        let dir = tempfile::tempdir().unwrap();
        let doc = dir.path().join("do.yml");
        std::fs::write(&doc, yaml).unwrap();
        let program = crate::plan::compile(&doc, None, &indexmap::IndexMap::new())
            .unwrap_or_else(|e| panic!("doesn't compile: {e}"));
        let plan = PlanTree::from_program(&program);

        let ran = |from_s: u32, to_s: u32| {
            serde_json::json!({"value": 1, "meta": {
                "created_at": format!("2026-01-01T00:01:{from_s:02}Z"),
                "completed_at": format!("2026-01-01T00:01:{to_s:02}Z")}})
        };
        let saved = || {
            serde_json::json!({"value": 1, "meta": {
                "created_at": "2026-01-01T00:00:01Z", "completed_at": "2026-01-01T00:00:09Z"}})
        };
        let mut prime = ran(1, 20);
        prime["box"] = ran(1, 3);
        prime["box"]["x"] = saved();
        prime["box"]["y"] = ran(1, 3);
        prime["gen"] = ran(3, 5);
        prime["gen"]["v"] = saved();
        prime["gen"]["w"] = ran(3, 5);
        prime["each"] = ran(5, 12);
        prime["each"]["iter_0"] = serde_json::json!({"p": saved(), "q": ran(5, 7)});
        prime["each"]["iter_1"] = serde_json::json!({"p": ran(7, 9), "q": ran(9, 12)});
        prime["whole"] = ran(12, 20);
        prime["whole"]["z"] = ran(12, 20);
        let state = serde_json::json!({"prime": prime, "runtime": {"last_run": {
            "run_id": "resumed", "document_hash": "h1", "started_at": "2026-01-01T00:01:00Z",
            "completed_at": "2026-01-01T00:01:20Z"}}});
        let mut model = RunModel::new();
        model.observe(&state, &plan, crate::model::ProcessState::exited(false));
        let record = resumed_record(&model, &state, &plan);
        assert!(record.resumed);
        let steps: Vec<(&str, f64)> = record
            .steps
            .iter()
            .map(|(key, s)| (key.as_str(), s.busy_s))
            .collect();
        assert_eq!(
            steps,
            [
                (OTHER_STEP, 2.0),
                ("box.y", 2.0),
                ("each.iter_*.q", 5.0),
                ("each.iter_0.q", 2.0),
                ("each.iter_1.p", 2.0),
                ("each.iter_1.q", 3.0),
                ("whole", 8.0),
                ("whole.z", 8.0),
            ]
        );
        assert_eq!(record.phases.keys().collect::<Vec<_>>(), ["whole"]);
    }

    /// The events are ahead of the state read with them: `d` has
    /// started and ended again while the state still holds the
    /// earlier run's `d`, whose tokens aren't this pass's own.
    #[test]
    fn a_step_run_again_never_takes_the_saved_nodes_tokens() {
        let plan = PlanTree::empty();
        let mut model = RunModel::new();
        model.observe_event(&event_start(1, "prime.d", "2026-01-01T00:01:05.500Z"));
        model.observe_event(&event_end(1, "prime.d", "2026-01-01T00:01:07.000Z"));
        let mut lagging = resumed_state(Some("2026-01-01T00:01:05Z"));
        lagging["prime"]["d"]["meta"]["prompt_sent"] = "p".into();
        lagging["prime"]["d"]["meta"]["tokens_sent"] = 500.into();
        lagging["prime"]["d"]["meta"]["tokens_received"] = 50.into();
        let running = crate::model::ProcessState::Running;
        model.observe(&lagging, &plan, running.clone());
        model.observe(&resumed_final_state(false), &plan, running);
        let record = resumed_record(&model, &resumed_final_state(false), &plan);
        let d = &record.steps["d"];
        assert_eq!(
            (d.passes, d.tokens_sent, d.tokens_received),
            (1, Some(7), Some(1))
        );
    }

    /// A resumed run took as long as the part of the document it ran:
    /// its steps' own times count, its wall time and offsets don't. A
    /// resumed run that reused nothing ran the whole document.
    #[test]
    fn a_resumed_runs_wall_time_never_counts_toward_the_whole_runs_usual_time() {
        let plan = PlanTree::empty();
        let records = |reran_a: bool| -> Vec<HistoryRecord> {
            let state = resumed_final_state(reran_a);
            let mut model = RunModel::new();
            model.observe(&state, &plan, crate::model::ProcessState::exited(false));
            let record = resumed_record(&model, &state, &plan);
            vec![record; 3]
        };
        let stats = compute_stats(&records(false), Some("h1"), &plan);
        assert_eq!(stats.same_hash_ok_count, 0);
        assert_eq!(stats.whole_run, None);
        assert!(stats.phases.is_empty());
        let b = stats.per_step["b"];
        assert_eq!((b.count, b.busy_p50_s), (3, Some(4.0)));
        assert_eq!((b.start_p50_s, b.end_p50_s), (None, None));

        let stats = compute_stats(&records(true), Some("h1"), &plan);
        assert_eq!(stats.whole_run.map(|r| r.p50_s), Some(7.0));
        let phases: Vec<(&str, usize)> = stats
            .phases
            .iter()
            .map(|phase| (phase.name.as_str(), phase.runs))
            .collect();
        assert_eq!(phases, [("a", 3), ("b", 3), ("d", 3)]);
    }

    /// An event's `ts` is cut to the millisecond, so a run's first
    /// step can read as started just ahead of the run itself.
    #[test]
    fn a_step_started_in_the_runs_first_millisecond_is_recorded() {
        let plan = PlanTree::empty();
        let mut model = RunModel::new();
        model.observe_event(&event_start(1, "prime.a", "2026-01-01T00:00:00.250Z"));
        model.observe_event(&event_end(1, "prime.a", "2026-01-01T00:00:01.000Z"));
        let state = serde_json::json!({
            "runtime": {"last_run": {"run_id": "r1", "document_hash": "h1",
                "started_at": "2026-01-01T00:00:00.250900Z", "completed_at": "2026-01-01T00:00:01.1Z"}},
            "prime": {"value": 1, "meta": {"completed_at": "2026-01-01T00:00:01.1Z", "error": null},
                "a": {"value": 1, "meta": {"created_at": "2026-01-01T00:00:00.250950Z",
                    "completed_at": "2026-01-01T00:00:01.000100Z"}}}
        });
        let record = resumed_record(&model, &state, &plan);
        assert!(record.steps.contains_key("a"));
        let line = serde_json::to_string(&record).unwrap();
        assert!(!line.contains("resumed"), "{line}");
    }

    #[test]
    fn read_records_round_trips_a_written_record() {
        let dir = tempfile::tempdir().unwrap();
        let rec = record("r1", "2026-01-01T00:00:00Z", 12.0, Outcome::Ok, "h1");
        append_record(dir.path(), "/doc.yml", &rec).unwrap();
        let read_back = read_records(dir.path(), "/doc.yml");
        assert_eq!(read_back, vec![rec]);
    }

    #[test]
    fn read_records_round_trips_config_and_run_dir() {
        let dir = tempfile::tempdir().unwrap();
        let rec = HistoryRecord {
            config: Some("/work/config.json".to_string()),
            run_dir: Some("/work/run-dir".to_string()),
            ..record("r1", "2026-01-01T00:00:00Z", 12.0, Outcome::Ok, "h1")
        };
        append_record(dir.path(), "/doc.yml", &rec).unwrap();
        let read_back = read_records(dir.path(), "/doc.yml");
        assert_eq!(read_back, vec![rec]);
    }

    #[test]
    fn read_records_round_trips_a_label() {
        let dir = tempfile::tempdir().unwrap();
        let rec = HistoryRecord {
            label: Some("ticket 42".to_string()),
            ..record("r1", "2026-01-01T00:00:00Z", 12.0, Outcome::Ok, "h1")
        };
        append_record(dir.path(), "/doc.yml", &rec).unwrap();
        let read_back = read_records(dir.path(), "/doc.yml");
        assert_eq!(read_back, vec![rec]);
    }

    #[test]
    fn read_records_reads_an_old_line_with_no_label_at_all() {
        // A line in the format written before `label` existed: no
        // key for it at all, not even `null` -- the same shape
        // `read_records_reads_an_old_line_with_neither_config_nor_
        // run_dir` already covers for `config`/`run_dir`.
        let dir = tempfile::tempdir().unwrap();
        ensure_history_dir(dir.path()).unwrap();
        let file_path = history_file_path(dir.path(), "/doc.yml");
        let old_line = serde_json::json!({
            "v": FORMAT_VERSION,
            "run_id": "r1",
            "document": "/doc.yml",
            "document_hash": "h1",
            "engine": "cof",
            "started_at": "2026-01-01T00:00:00Z",
            "ended_at": "2026-01-01T00:00:12Z",
            "outcome": "ok",
            "wall_s": 12.0,
            "effects_run": 1,
            "tokens_sent": 0,
            "tokens_received": 0,
            "steps": {},
        });
        std::fs::write(&file_path, format!("{old_line}\n")).unwrap();
        let read_back = read_records(dir.path(), "/doc.yml");
        assert_eq!(read_back.len(), 1);
        assert_eq!(read_back[0].label, None);
    }

    #[test]
    fn build_record_reads_the_label_from_run_start() {
        let plan = PlanTree::empty();
        let mut model = RunModel::new();
        model.observe_event(&crate::observe::Event::RunStart {
            ts: "2026-01-01T00:00:00Z".to_string(),
            run_id: "r1".to_string(),
            pid: None,
            engine: None,
            config: None,
            label: Some("ticket 42".to_string()),
        });
        let state = serde_json::json!({
            "runtime": {"last_run": {
                "completed_at": "2026-01-01T00:00:12Z",
                "started_at": "2026-01-01T00:00:00Z",
                "document_hash": "h1",
                "run_id": "r1",
            }},
            "prime": {"value": true, "meta": {"completed_at": "2026-01-01T00:00:12Z", "error": null}},
        });
        let rec = build_record("/doc.yml", None, None, Some("cof"), &state, &model, &plan)
            .expect("a record");
        assert_eq!(rec.label, Some("ticket 42".to_string()));
    }

    #[test]
    fn build_record_falls_back_to_the_states_own_label_with_no_run_start_event() {
        let plan = PlanTree::empty();
        let model = RunModel::new();
        let state = serde_json::json!({
            "runtime": {"last_run": {
                "completed_at": "2026-01-01T00:00:12Z",
                "started_at": "2026-01-01T00:00:00Z",
                "document_hash": "h1",
                "run_id": "r1",
                "label": "ticket 42",
            }},
            "prime": {"value": true, "meta": {"completed_at": "2026-01-01T00:00:12Z", "error": null}},
        });
        let rec = build_record("/doc.yml", None, None, Some("cof"), &state, &model, &plan)
            .expect("a record");
        assert_eq!(rec.label, Some("ticket 42".to_string()));
    }

    #[test]
    fn read_records_reads_an_old_line_with_neither_config_nor_run_dir() {
        // A line in the format written before `config`/`run_dir`
        // existed: no key for either at all, not even `null`.
        let dir = tempfile::tempdir().unwrap();
        ensure_history_dir(dir.path()).unwrap();
        let file_path = history_file_path(dir.path(), "/doc.yml");
        let old_line = serde_json::json!({
            "v": FORMAT_VERSION,
            "run_id": "r1",
            "document": "/doc.yml",
            "document_hash": "h1",
            "engine": "cof",
            "started_at": "2026-01-01T00:00:00Z",
            "ended_at": "2026-01-01T00:00:12Z",
            "outcome": "ok",
            "wall_s": 12.0,
            "effects_run": 0,
            "tokens_sent": 0,
            "tokens_received": 0,
            "steps": {},
        });
        std::fs::write(&file_path, format!("{old_line}\n")).unwrap();

        let read_back = read_records(dir.path(), "/doc.yml");
        assert_eq!(read_back.len(), 1);
        assert_eq!(read_back[0].config, None);
        assert_eq!(read_back[0].run_dir, None);
        assert_eq!(read_back[0].run_id, "r1");
    }

    #[test]
    fn append_record_creates_a_private_directory_and_file() {
        let dir = tempfile::tempdir().unwrap();
        let history_dir = dir.path().join("history");
        let rec = record("r1", "2026-01-01T00:00:00Z", 12.0, Outcome::Ok, "h1");
        append_record(&history_dir, "/doc.yml", &rec).unwrap();
        let dir_mode = std::fs::metadata(&history_dir)
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(dir_mode & 0o777, 0o700);
        let file_path = history_file_path(&history_dir, "/doc.yml");
        let file_mode = std::fs::metadata(&file_path).unwrap().permissions().mode();
        assert_eq!(file_mode & 0o777, 0o600);
    }

    #[test]
    fn a_repeated_run_id_is_counted_once_on_read() {
        let dir = tempfile::tempdir().unwrap();
        let rec = record("same-id", "2026-01-01T00:00:00Z", 12.0, Outcome::Ok, "h1");
        append_record(dir.path(), "/doc.yml", &rec).unwrap();
        append_record(dir.path(), "/doc.yml", &rec).unwrap();
        assert_eq!(read_records(dir.path(), "/doc.yml").len(), 1);
    }

    #[test]
    fn compaction_at_100_lines_keeps_the_newest_50_and_stays_0600() {
        let dir = tempfile::tempdir().unwrap();
        for i in 0..100 {
            let rec = record(
                &format!("r{i}"),
                &format!("2026-01-{:02}T00:00:00Z", (i % 28) + 1),
                i as f64,
                Outcome::Ok,
                "h1",
            );
            append_record(dir.path(), "/doc.yml", &rec).unwrap();
        }
        let records = read_records(dir.path(), "/doc.yml");
        assert_eq!(records.len(), MAX_RUNS_PER_DOCUMENT);
        let file_path = history_file_path(dir.path(), "/doc.yml");
        let mode = std::fs::metadata(&file_path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        let ids: std::collections::BTreeSet<_> = records.iter().map(|r| r.run_id.clone()).collect();
        assert!(ids.contains("r99"));
        assert!(!ids.contains("r0"));
    }

    #[test]
    fn a_corrupt_torn_or_oversized_line_is_skipped_without_losing_its_neighbours() {
        let dir = tempfile::tempdir().unwrap();
        let history_dir = dir.path().join("history");
        ensure_history_dir(&history_dir).unwrap();
        let file_path = history_file_path(&history_dir, "/doc.yml");
        let good_one =
            serde_json::to_string(&record("r1", "2026-01-01T00:00:00Z", 1.0, Outcome::Ok, "h"))
                .unwrap();
        let unknown_v =
            serde_json::to_string(&serde_json::json!({"v": 99, "run_id": "r-bad-v"})).unwrap();
        let good_two =
            serde_json::to_string(&record("r2", "2026-01-01T00:01:00Z", 2.0, Outcome::Ok, "h"))
                .unwrap();
        let oversized = "x".repeat(MAX_LINE_BYTES + 1);
        let torn = r#"{"v":1,"run_id":"torn", "document": "trunc"#.to_string();
        let contents =
            format!("{good_one}\nnot json at all\n{unknown_v}\n{good_two}\n{oversized}\n{torn}");
        std::fs::write(&file_path, contents).unwrap();
        let records = read_records(&history_dir, "/doc.yml");
        let ids: Vec<_> = records.iter().map(|r| r.run_id.clone()).collect();
        assert_eq!(ids, vec!["r1", "r2"]);
    }

    #[test]
    fn build_record_never_carries_a_values_prompt_or_error_text_marker() {
        const MARKER: &str = "super-secret-marker-xyz";
        let state = serde_json::json!({
            "runtime": {
                "last_run": {
                    "run_id": "r1",
                    "document_hash": "h1",
                    "started_at": "2026-01-01T00:00:00Z",
                    "completed_at": "2026-01-01T00:01:00Z",
                    "totals": {"effects_run": 1, "tokens_sent": 1, "tokens_received": 1},
                },
            },
            "prime": {
                "value": MARKER,
                "meta": {
                    "created_at": "2026-01-01T00:00:00Z",
                    "completed_at": "2026-01-01T00:01:00Z",
                    "error": null,
                },
                "ask": {
                    "value": MARKER,
                    "meta": {
                        "created_at": "2026-01-01T00:00:00Z",
                        "completed_at": "2026-01-01T00:00:30Z",
                        "error": null,
                        "prompt_sent": MARKER,
                        "command": MARKER,
                        "tool_target": MARKER,
                    },
                },
                "flaky": {
                    "value": null,
                    "meta": {
                        "created_at": "2026-01-01T00:00:30Z",
                        "completed_at": "2026-01-01T00:00:45Z",
                        "error": MARKER,
                    },
                },
                "tell": {
                    "value": null,
                    "meta": {
                        "created_at": "2026-01-01T00:00:45Z",
                        "completed_at": "2026-01-01T00:01:00Z",
                        "error": null,
                        "report": {"message": MARKER, "data": {"x": MARKER}},
                    },
                },
            },
        });
        let mut model = RunModel::new();
        model.observe(
            &state,
            &PlanTree::empty(),
            crate::model::ProcessState::exited(false),
        );
        let record = build_record(
            "/doc.yml",
            None,
            None,
            Some("cof"),
            &state,
            &model,
            &PlanTree::empty(),
        )
        .expect("a completed, hashed, non-dry run is recorded");
        let serialized = serde_json::to_string(&record).unwrap();
        assert!(
            !serialized.contains(MARKER),
            "history line leaked a marker: {serialized}"
        );
    }

    /// A loop pass's own literal key is a duplicate view of tokens
    /// already summed under its stripped sibling -- evicting a
    /// literal key past [`MAX_STEPS_PER_RECORD`] must not also add
    /// its tokens into `(other)`, or the same pass's tokens are
    /// counted twice in the one record.
    #[test]
    fn cap_steps_never_double_counts_an_evicted_literal_keys_tokens() {
        let mut steps: BTreeMap<String, StepRecord> = BTreeMap::new();
        steps.insert(
            "drafts.iter_*.draft".to_string(),
            StepRecord {
                tokens_sent: Some(1_000),
                tokens_received: Some(0),
                ..step(0.0, 1.0, 1_000.0, 500, true)
            },
        );
        let mut literal_keys = BTreeSet::new();
        for i in 0..500 {
            let key = format!("drafts.iter_{i}.draft");
            steps.insert(
                key.clone(),
                StepRecord {
                    tokens_sent: Some(2),
                    tokens_received: Some(0),
                    ..step(0.0, 1.0, 0.01, 1, true)
                },
            );
            literal_keys.insert(key);
        }
        let kept = cap_steps(steps, &literal_keys, MAX_STEPS_PER_RECORD);
        assert!(kept.len() <= MAX_STEPS_PER_RECORD);
        let other = kept
            .get(OTHER_STEP)
            .expect("the low-busy_s literal keys are evicted");
        assert_eq!(
            other.tokens_sent, None,
            "an evicted literal key's tokens already counted once, under its stripped sibling, must not be added to (other) too"
        );
        let stripped = kept
            .get("drafts.iter_*.draft")
            .expect("the stripped key's own high busy_s keeps it");
        assert_eq!(stripped.tokens_sent, Some(1_000));
    }

    /// Issue #941: a quick phase of a long run is still in its record,
    /// beside the 500 longest steps, and the record is short enough to
    /// be read back.
    #[test]
    fn a_long_runs_record_keeps_every_phase_and_is_read_back() {
        let tool = |ts: &str, end: &str, path: String, ms: i64| {
            [
                crate::observe::Event::Start {
                    ts: ts.to_string(),
                    id: Some(ms),
                    path: path.clone(),
                    label: None,
                },
                crate::observe::Event::End {
                    ts: end.to_string(),
                    id: Some(ms),
                    path,
                    ok: true,
                    ms: None,
                    error: None,
                    tokens_sent: Some(1_000),
                    tokens_received: Some(100),
                    tokens_cached_in: None,
                    tokens_cache_write: None,
                    cost_usd: None,
                },
            ]
        };
        let steps: String = (0..600)
            .map(|i| format!("          - {{type: tool, name: check_the_answer_against_its_source_{i}, provider: shell, params: {{command: \"true\"}}}}\n"))
            .collect();
        let plan = compile_doc(&format!(
            "effects:\n  - {{type: tool, name: quick, provider: shell, params: {{command: \"true\"}}}}\n  - type: loop\n    name: long\n    each: {{in: input.items, as: item}}\n    body:\n{steps}"
        ));
        let mut model = RunModel::new();
        let (start, soon, late) = (
            "2026-01-01T00:00:00Z",
            "2026-01-01T00:00:01.000Z",
            "2026-01-01T00:01:01.123457Z",
        );
        let mut events = tool(start, soon, "prime.quick".to_string(), 1).to_vec();
        for i in 0..600 {
            events.extend(tool(
                soon,
                late,
                format!("prime.long.iter_0.check_the_answer_against_its_source_{i}"),
                i + 2,
            ));
        }
        for event in &events {
            model.observe_event(event);
        }
        let state = serde_json::json!({
            "prime": {},
            "runtime": {"last_run": {
                "run_id": "r1", "document_hash": "h1", "started_at": start, "completed_at": late
            }}
        });
        let record = build_record("/doc.yml", None, None, None, &state, &model, &plan).unwrap();
        assert!(
            !record.steps.contains_key("quick"),
            "the shortest step folds into (other)"
        );
        assert!(
            record.steps.len() < MAX_STEPS_PER_RECORD,
            "500 steps of this size are longer than a line may be"
        );
        let quick = record.phases["quick"];
        assert_eq!((quick.start_s, quick.end_s), (0.0, 1.0));
        assert!(quick.did_work);
        assert!(record.phases["long"].did_work);

        let dir = tempfile::tempdir().unwrap();
        append_record(dir.path(), "/doc.yml", &record).unwrap();
        assert_eq!(read_records(dir.path(), "/doc.yml"), vec![record]);
    }

    fn compile_doc(yaml: &str) -> PlanTree {
        let dir = tempfile::tempdir().unwrap();
        let doc = dir.path().join("do.yml");
        std::fs::write(&doc, yaml).unwrap();
        let program = crate::plan::compile(&doc, None, &indexmap::IndexMap::new())
            .unwrap_or_else(|e| panic!("doesn't compile: {e}"));
        PlanTree::from_program(&program)
    }

    /// A step whose name alone fills most of a line: the run is still
    /// recorded, with its phases and without its steps.
    #[test]
    fn a_record_too_long_with_one_step_is_written_without_steps() {
        let name = "a".repeat(MAX_LINE_BYTES * 2 / 3);
        let ended = "2026-01-01T00:00:01Z";
        let meta = json!({"created_at": "2026-01-01T00:00:00Z", "completed_at": ended});
        let state = json!({
            "runtime": {"last_run": {
                "run_id": "r1", "document_hash": "h1",
                "started_at": "2026-01-01T00:00:00Z", "completed_at": ended,
            }},
            "prime": {"value": true, "meta": meta, name.as_str(): {"value": "x", "meta": meta}},
        });
        let plan = PlanTree::empty();
        let mut model = RunModel::new();
        model.observe(&state, &plan, crate::model::ProcessState::exited(false));
        let record = build_record("/doc.yml", None, None, None, &state, &model, &plan).unwrap();
        let history_dir = tempfile::tempdir().unwrap();
        append_record(history_dir.path(), "/doc.yml", &record).unwrap();

        let read_back = read_records(history_dir.path(), "/doc.yml");
        assert_eq!(read_back.len(), 1, "the run must not be lost");
        assert!(read_back[0].steps.is_empty());
        assert!(read_back[0].phases.contains_key(&name));
    }

    /// `usual_dev_pct`'s own inputs: a header whose history knows
    /// `a` (usually 100 tokens) and a run that has finished `a` with
    /// 150 and `b`, which history knows nothing of, with 9,000.
    fn header_and_model_with_one_known_step() -> (crate::render::Header, RunModel, PlanTree) {
        let plan = compile_doc(
            "effects:\n  - {type: tool, name: a, provider: shell, params: {command: \"true\"}}\n  - {type: tool, name: b, provider: shell, params: {command: \"true\"}}\n",
        );
        let mut model = RunModel::new();
        for (id, path, tokens) in [(1, "prime.a", 150), (2, "prime.b", 9_000)] {
            model.observe_event(&crate::observe::Event::Start {
                ts: "2026-01-01T00:00:00Z".to_string(),
                id: Some(id),
                path: path.to_string(),
                label: None,
            });
            model.observe_event(&crate::observe::Event::End {
                ts: "2026-01-01T00:00:01.000Z".to_string(),
                id: Some(id),
                path: path.to_string(),
                ok: true,
                ms: None,
                error: None,
                tokens_sent: Some(tokens),
                tokens_received: Some(0),
                tokens_cached_in: None,
                tokens_cache_write: None,
                cost_usd: None,
            });
        }
        let mut header = crate::render::build(
            "do.yml",
            "",
            &plan,
            &mut model,
            None,
            crate::model::ProcessState::Running,
            1.0,
            "2026-01-01T00:00:01.000Z",
            &[],
        )
        .header;
        Arc::make_mut(&mut header.history_step_usual).insert(
            "a".to_string(),
            StepStats {
                tokens_p50: Some(100),
                ..Default::default()
            },
        );
        (header, model, plan)
    }

    /// The sum of a run drawn for the first time.
    fn added_at_once(
        header: &crate::render::Header,
        model: &RunModel,
        plan: &PlanTree,
    ) -> FinishedSteps {
        let mut steps = FinishedSteps::default();
        steps.add_new(header, model, plan);
        steps
    }

    fn steps_dev_pct(
        header: &crate::render::Header,
        model: &RunModel,
        plan: &PlanTree,
    ) -> Option<f64> {
        usual_dev_pct(header, added_at_once(header, model, plan).usage, false)
    }

    /// The header of a run of `plan`, drawn at `now`.
    fn draw_header(
        plan: &PlanTree,
        model: &mut RunModel,
        state: Option<&Value>,
        now: &str,
        stats: &DocumentStats,
    ) -> crate::render::Header {
        let running = crate::model::ProcessState::Running;
        let folds = Default::default();
        let mut rendered = crate::render::build_folded(
            "do.yml",
            "",
            plan,
            model,
            state,
            running,
            0.0,
            now,
            &[],
            true,
            &folds,
        );
        apply_history_to_header(&mut rendered.header, stats, state, model, plan, now);
        rendered.header
    }

    /// A stream of `progress` lines and reports leaves the figures as
    /// they are, and the ETA still moves with the time; a phase that
    /// starts has it worked out again.
    #[test]
    fn progress_and_reports_leave_the_history_figures_alone() {
        let (header, mut model, plan) = header_and_model_with_one_known_step();
        let usual = PhaseUsual {
            name: "b".to_string(),
            usual_s: Some(60.0),
            usual_tokens: None,
            usual_cost_usd: None,
            range_s: Some((60.0, 60.0)),
            worked_runs: 3,
            runs: 3,
        };
        let stats = DocumentStats {
            per_step: Arc::clone(&header.history_step_usual),
            phases: Arc::new(vec![usual]),
            ..Default::default()
        };
        model.observe_event(&event_start(3, "prime.b", "2026-01-01T00:00:02Z"));
        let first = draw_header(&plan, &mut model, None, "2026-01-01T00:00:10Z", &stats);
        assert_eq!(first.usual_dev_pct, Some(50.0));
        assert!(Arc::ptr_eq(&first.history_step_usual, &stats.per_step));
        let later = draw_header(&plan, &mut model, None, "2026-01-01T00:02:00Z", &stats);
        assert_ne!(later.history_eta_ts, first.history_eta_ts);

        // No ETA, which this run has, to tell a kept one from a new one.
        let keep = |stats: &DocumentStats| {
            stats.run_figures.borrow_mut().as_mut().unwrap().eta = RunEta::default();
        };
        keep(&stats);
        for ms in 0..50 {
            model.observe_event(&crate::observe::Event::Progress {
                ts: "2026-01-01T00:00:03Z".to_string(),
                id: Some(3),
                path: "prime.b".to_string(),
                ms: Some(ms),
                tokens_received_estimate: Some(10 * ms),
                chars_received: Some(40 * ms),
                tokens_sent: None,
                tokens_sent_estimate: None,
                first_token_ms: None,
            });
            model.observe_event(&crate::observe::Event::Report {
                ts: "2026-01-01T00:00:03Z".to_string(),
                path: "prime.note".to_string(),
                level: crate::observe::ReportLevel::Info,
                message: "still going".to_string(),
                data: None,
                data_truncated: false,
            });
            let header = draw_header(&plan, &mut model, None, "2026-01-01T00:00:10Z", &stats);
            assert_eq!(header.history_eta_ts, None, "worked out again");
            assert_eq!(header.usual_dev_pct, Some(50.0));
        }
        let read = |stats: &DocumentStats| {
            let figures = stats.run_figures.borrow();
            figures.as_ref().unwrap().finished_steps.intervals_read
        };
        assert_eq!(read(&stats), 2);

        model.observe_event(&event_start(4, "prime.b", "2026-01-01T00:00:04Z"));
        let next = draw_header(&plan, &mut model, None, "2026-01-01T00:00:10Z", &stats);
        assert_eq!(
            next.history_eta_ts.as_deref(),
            Some("2026-01-01T00:01:04+00:00")
        );
    }

    /// A loop or an `if` that starts changes the state alone: nothing has
    /// finished, and without `--events` no line says so. The ETA then
    /// counts from its start, once the model is told of the new state.
    #[test]
    fn the_eta_moves_when_only_a_container_phase_starts() {
        let plan = compile_doc(
            "effects:\n  - {type: tool, name: a, provider: shell, params: {command: \"true\"}}\n  - type: loop\n    name: tries\n    each: {in: input.items, as: item}\n    body:\n      - {type: tool, name: b, provider: shell, params: {command: \"true\"}}\n",
        );
        let usual = PhaseUsual {
            name: "tries".to_string(),
            usual_s: Some(60.0),
            usual_tokens: None,
            usual_cost_usd: None,
            range_s: Some((60.0, 60.0)),
            worked_runs: 3,
            runs: 3,
        };
        let stats = DocumentStats {
            phases: Arc::new(vec![usual]),
            ..Default::default()
        };
        let waiting = json!({"prime": {"value": null, "meta": {
            "created_at": "2026-01-01T00:00:00Z", "completed_at": null
        }}});
        let mut started = waiting.clone();
        started["prime"]["tries"] = json!({"value": null, "meta": {
            "created_at": "2026-01-01T00:00:10Z", "completed_at": null
        }});
        let mut model = RunModel::new();
        let mut eta_at_30s = |state: &Value, is_new: bool| {
            if is_new {
                model.state_changed();
            }
            let now = "2026-01-01T00:00:30Z";
            let header = draw_header(&plan, &mut model, Some(state), now, &stats);
            assert!(model.step_intervals().is_empty());
            header.history_eta_ts.unwrap()
        };
        assert_eq!(eta_at_30s(&waiting, true), "2026-01-01T00:01:30+00:00");
        // A redraw doesn't read the phases again.
        assert_eq!(eta_at_30s(&started, false), "2026-01-01T00:01:30+00:00");
        assert_eq!(eta_at_30s(&started, true), "2026-01-01T00:01:10+00:00");
    }

    /// A container the saved run stopped in the middle of started, for a
    /// resumed run (issue #936), with the first step this run runs in it.
    #[test]
    fn a_container_a_resumed_run_goes_on_with_started_in_this_run() {
        let plan = compile_doc(
            "effects:\n  - type: loop\n    name: tries\n    each: {in: input.items, as: item}\n    body:\n      - {type: tool, name: b, provider: shell, params: {command: \"true\"}}\n",
        );
        let usual = PhaseUsual {
            name: "tries".to_string(),
            usual_s: Some(60.0),
            usual_tokens: None,
            usual_cost_usd: None,
            range_s: Some((60.0, 60.0)),
            worked_runs: 3,
            runs: 3,
        };
        let stats = DocumentStats {
            phases: Arc::new(vec![usual]),
            ..Default::default()
        };
        let node = |created_at: &str, completed_at: Option<&str>| json!({"value": null, "meta": {"created_at": created_at, "completed_at": completed_at}});
        let mut state = json!({
            "prime": node("2026-01-01T00:10:00.1Z", None),
            "runtime": {"last_run": {"run_id": "r1", "started_at": "2026-01-01T00:10:00Z"}},
        });
        let mut tries = node("2026-01-01T00:00:00Z", None);
        tries["iter_0"] = json!({
            "b": node("2026-01-01T00:00:01Z", Some("2026-01-01T00:00:30Z"))
        });
        tries["iter_1"] = json!({"b": node("2026-01-01T00:10:05Z", None)});
        state["prime"]["tries"] = tries;
        let mut model = RunModel::new();
        let now = "2026-01-01T00:10:25Z";
        let header = draw_header(&plan, &mut model, Some(&state), now, &stats);
        assert_eq!(
            header.history_eta_ts.as_deref(),
            Some("2026-01-01T00:11:05+00:00")
        );
    }

    /// A run drawn after each of its steps reads each once when it
    /// finishes and once when the state brings its tokens, however many
    /// have finished before it, and comes to the sum of a run drawn
    /// once at its end.
    #[test]
    fn a_long_run_adds_each_finished_step_once() {
        const STEPS: u64 = 200;
        let (header, _, plan) = header_and_model_with_one_known_step();
        let stats = DocumentStats {
            per_step: Arc::clone(&header.history_step_usual),
            ..Default::default()
        };
        let mut model = RunModel::new();
        let now = "2026-01-01T01:00:00Z";
        for step in 0..STEPS {
            let start_ts = format!("2026-01-01T00:{:02}:{:02}Z", step / 60, step % 60);
            let id = step as i64;
            model.observe_event(&event_start(id, "prime.a", &start_ts));
            // Every fourth step's `end` line has its tokens; the others
            // get them from the state, a draw later.
            let on_the_end_line = (step % 4 == 0).then_some(100 + step);
            model.observe_event(&crate::observe::Event::End {
                ts: start_ts.clone(),
                id: Some(id),
                path: "prime.a".to_string(),
                ok: true,
                ms: None,
                error: None,
                tokens_sent: on_the_end_line,
                tokens_received: on_the_end_line.map(|_| 0),
                tokens_cached_in: None,
                tokens_cache_write: None,
                cost_usd: None,
            });
            draw_header(&plan, &mut model, None, now, &stats);
            let state = json!({"prime": {"a": {"value": "x", "meta": {
                "created_at": start_ts, "completed_at": start_ts,
                "tokens_sent": 100 + step, "tokens_received": 0,
            }}}});
            draw_header(&plan, &mut model, Some(&state), now, &stats);
        }
        let figures = stats.run_figures.borrow();
        let steps = &figures.as_ref().unwrap().finished_steps;
        let used = (0..STEPS).map(|step| 100 + step).sum();
        let usual = 100 * STEPS;
        assert_eq!(steps.usage, StepsUsage { used, usual });
        assert_eq!(steps.usage, added_at_once(&header, &model, &plan).usage);
        assert_eq!(steps.intervals_read as u64, STEPS + STEPS * 3 / 4);
    }

    /// The state can hold one of a step's two counts when its `end` line
    /// arrives, and both later. The step's part of the sum then changes
    /// with them.
    #[test]
    fn a_step_counted_with_one_count_is_counted_again_with_both() {
        let (header, mut model, plan) = header_and_model_with_one_known_step();
        let mut steps = added_at_once(&header, &model, &plan);
        let ts = "2026-01-01T00:00:02Z";
        let see = |model: &mut RunModel, tokens_sent: Option<u64>, tokens_received: u64| {
            let state = json!({"prime": {"a": {"value": "x", "meta": {
                "created_at": ts, "completed_at": ts, "prompt_sent": "p",
                "tokens_sent": tokens_sent, "tokens_received": tokens_received,
            }}}});
            draw_header(&plan, model, Some(&state), ts, &DocumentStats::default());
        };
        model.observe_event(&event_start(3, "prime.a", ts));
        see(&mut model, None, 20);
        model.observe_event(&event_end(3, "prime.a", ts));
        steps.add_new(&header, &model, &plan);
        let usage = |used| StepsUsage { used, usual: 200 };
        assert_eq!(steps.usage, usage(150 + 20));

        see(&mut model, Some(90), 25);
        steps.add_new(&header, &model, &plan);
        assert_eq!(steps.usage, usage(150 + 90 + 25));
        assert_eq!(steps.usage, added_at_once(&header, &model, &plan).usage);
    }

    /// Two runs watched one after the other never share a sum.
    #[test]
    fn another_runs_model_starts_its_own_sum() {
        let (header, mut model, plan) = header_and_model_with_one_known_step();
        let stats = DocumentStats {
            per_step: Arc::clone(&header.history_step_usual),
            ..Default::default()
        };
        let now = "2026-01-01T00:00:10Z";
        let first = draw_header(&plan, &mut model, None, now, &stats);
        assert_eq!(first.usual_dev_pct, Some(50.0));
        let next = draw_header(&plan, &mut RunModel::new(), None, now, &stats);
        assert_eq!(next.usual_dev_pct, None);
    }

    /// Issue #951: a finished step with no usual figure is on neither
    /// side of the comparison.
    #[test]
    fn usual_dev_pct_leaves_out_a_step_history_doesnt_know() {
        let (mut header, model, plan) = header_and_model_with_one_known_step();
        assert_eq!(steps_dev_pct(&header, &model, &plan), Some(50.0));
        // Nor does the whole usual run stand in for the steps so far.
        header.history_usual_total_tokens = Some(18_300);
        assert_eq!(steps_dev_pct(&header, &model, &plan), Some(50.0));
        Arc::make_mut(&mut header.history_step_usual).clear();
        assert_eq!(steps_dev_pct(&header, &model, &plan), None);
        // A step history only knows folded into `(other)`: the total
        // of many steps is no step's own usual figure.
        Arc::make_mut(&mut header.history_step_usual).insert(
            OTHER_STEP.to_string(),
            StepStats {
                tokens_p50: Some(5),
                ..Default::default()
            },
        );
        assert_eq!(steps_dev_pct(&header, &model, &plan), None);
    }

    /// Issue #951: only a run that succeeded compares as a whole with
    /// the usual run; one that failed or was cancelled got only part of
    /// the way, and compares its finished steps.
    #[test]
    fn a_failed_run_compares_its_finished_steps_and_a_successful_one_the_whole_run() {
        let (header, model, plan) = header_and_model_with_one_known_step();
        let stats = DocumentStats {
            whole_run: Some(RunStats {
                count: 3,
                p50_s: 1.0,
                p10_s: None,
                p90_s: None,
                tokens_p50: Some(18_300),
            }),
            per_step: header.history_step_usual.clone(),
            ..Default::default()
        };
        let dev_pct = |value: Value, error: Value| {
            let ended = "2026-01-01T00:00:01.000Z";
            let state = json!({
                "runtime": {"last_run": {"completed_at": ended}},
                "prime": {"value": value, "meta": {"completed_at": ended, "error": error}},
            });
            let mut header = header.clone();
            apply_history_to_header(&mut header, &stats, Some(&state), &model, &plan, ended);
            header.usual_dev_pct
        };
        assert_eq!(dev_pct(json!(true), Value::Null), Some(-50.0));
        assert_eq!(dev_pct(Value::Null, json!("step b failed")), Some(50.0));
        assert_eq!(dev_pct(Value::Null, json!("Interrupted")), Some(50.0));
    }

    #[test]
    fn usual_dev_pct_falls_back_to_the_steps_without_a_usual_run() {
        let (mut header, model, plan) = header_and_model_with_one_known_step();
        header.history_usual_total_tokens = Some(18_300);
        assert_eq!(
            usual_dev_pct(&header, added_at_once(&header, &model, &plan).usage, true),
            Some(-50.0)
        );
        header.history_usual_total_tokens = None;
        assert_eq!(
            usual_dev_pct(&header, added_at_once(&header, &model, &plan).usage, true),
            Some(50.0)
        );
    }

    /// Past the interval log's own cap (issue #649), a dropped
    /// pass's own path is no longer kept at all -- `build_record`
    /// folds the whole total into `(other)` rather than attributing
    /// it to whatever path happened to be running when the cap hit.
    #[test]
    fn build_record_folds_overflowed_passes_into_other() {
        let mut model = RunModel::new();
        for i in 0..(crate::model::MAX_STEP_INTERVALS + 5) {
            let id = i as i64 + 1;
            model.observe_event(&crate::observe::Event::Start {
                ts: "2026-01-01T00:00:00Z".to_string(),
                id: Some(id),
                path: "prime.loop.nap".to_string(),
                label: None,
            });
            model.observe_event(&crate::observe::Event::End {
                ts: "2026-01-01T00:00:01Z".to_string(),
                id: Some(id),
                path: "prime.loop.nap".to_string(),
                ok: true,
                ms: Some(1000),
                error: None,
                tokens_sent: None,
                tokens_received: None,
                tokens_cached_in: None,
                tokens_cache_write: None,
                cost_usd: None,
            });
        }
        let state = serde_json::json!({
            "runtime": {"last_run": {
                "run_id": "r1", "document_hash": "h1",
                "started_at": "2026-01-01T00:00:00Z", "completed_at": "2026-01-01T00:02:00Z",
                "totals": {"effects_run": 1, "tokens_sent": 0, "tokens_received": 0},
            }},
            "prime": {"value": null, "meta": {
                "created_at": "2026-01-01T00:00:00Z", "completed_at": "2026-01-01T00:02:00Z", "error": null,
            }},
        });
        let record = build_record(
            "/doc.yml",
            None,
            None,
            Some("cof"),
            &state,
            &model,
            &PlanTree::empty(),
        )
        .expect("a completed, hashed, non-dry run is recorded");
        let other = record
            .steps
            .get(OTHER_STEP)
            .expect("the overflow folds into (other)");
        assert_eq!(other.passes, 5, "only the 5 pushes past the cap overflowed");
    }

    /// A real (not [`PlanTree::empty`]) plan, so `build_record` takes
    /// its actual plan-known-or-`(other)` branch: a top-level tool
    /// is recorded by its own name, a chain loop's two passes
    /// normalize to one `iter_*` entry, and a path the plan never
    /// heard of (an inline `use`'s own child, same as issue #649's
    /// "names a `dynamic`/`use: inline:` child makes up at run time
    /// ... summed into `(other)`") folds into `(other)` instead of
    /// trivially matching everything the way `PlanTree::empty` does.
    #[test]
    fn build_record_resolves_steps_against_a_real_plan() {
        use electricity_bytecode::{
            EffectPath, LeafKind, LoopId, NodeKind, OnError, Op, Program, Region,
        };

        fn tool_op(path: EffectPath, name: &str) -> Op {
            Op {
                path,
                name: Some(name.to_string()),
                kind: NodeKind::Leaf(Box::new(LeafKind::Tool(electricity_bytecode::ToolOp {
                    provider: "shell".to_string(),
                    params: electricity_bytecode::ParamNode::Literal(
                        electricity_value::Value::None,
                    ),
                    params_json: None,
                    prompt: None,
                    model: None,
                    timeout_ms: None,
                    retries: Default::default(),
                    expect: None,
                    description: None,
                    group: None,
                    prompt_file: None,
                    limited: false,
                    secret_headers: indexmap::IndexMap::new(),
                    confine_to: None,
                }))),
                on_error: OnError::Fail,
                labels: None,
                enabled: true,
                resume_mode: electricity_bytecode::ResumeMode::Continue,
                label: None,
            }
        }

        let root_path = EffectPath::root();
        let step1_path = root_path.push_name("step1");
        let loop_path = root_path.push_name("items");
        let pass0 = loop_path.push_pass(LoopId(0));
        let root = Op {
            path: root_path,
            name: Some("prime".to_string()),
            kind: NodeKind::Control(Region::Block {
                ops: vec![
                    tool_op(step1_path, "step1"),
                    Op {
                        path: loop_path.clone(),
                        name: Some("items".to_string()),
                        kind: NodeKind::Control(Region::Loop {
                            name: Some("items".to_string()),
                            spec: electricity_bytecode::LoopSpec::Each {
                                in_path: "prime.xs".to_string(),
                                as_name: "x".to_string(),
                                truncate: false,
                            },
                            body: Box::new(Region::Block {
                                ops: vec![tool_op(pass0.push_name("nap"), "nap")],
                                overlay: true,
                            }),
                            flow: electricity_bytecode::LoopFlow::Chain,
                            max_concurrency: None,
                            max_iterations: None,
                            min_iterations: 0,
                            collect: None,
                        }),
                        on_error: OnError::Fail,
                        labels: None,
                        enabled: true,
                        resume_mode: electricity_bytecode::ResumeMode::Continue,
                        label: None,
                    },
                ],
                overlay: false,
            }),
            on_error: OnError::Fail,
            labels: None,
            enabled: true,
            resume_mode: electricity_bytecode::ResumeMode::Continue,
            label: None,
        };
        let program = Program {
            root,
            prompts: Default::default(),
            effect_names: Default::default(),
            document: None,
            runtime_block: None,
            interface: None,
            adapter: None,
            model: None,
        };
        let plan = PlanTree::from_program(&program);

        let state = serde_json::json!({
            "runtime": {
                "last_run": {
                    "run_id": "r1",
                    "document_hash": "h1",
                    "started_at": "2026-01-01T00:00:00Z",
                    "completed_at": "2026-01-01T00:01:00Z",
                    "totals": {"effects_run": 5, "tokens_sent": 10, "tokens_received": 20},
                },
            },
            "prime": {
                "value": null,
                "meta": {"created_at": "2026-01-01T00:00:00Z", "completed_at": "2026-01-01T00:01:00Z", "error": null},
                "step1": {"value": "hi", "meta": {"created_at": "2026-01-01T00:00:00Z", "completed_at": "2026-01-01T00:00:10Z"}},
                "items": {
                    "value": null,
                    "meta": {"created_at": "2026-01-01T00:00:10Z", "completed_at": "2026-01-01T00:00:40Z"},
                    "iter_0": {
                        "value": null,
                        "meta": {"created_at": "2026-01-01T00:00:10Z", "completed_at": "2026-01-01T00:00:20Z"},
                        "nap": {"value": "n0", "meta": {"created_at": "2026-01-01T00:00:10Z", "completed_at": "2026-01-01T00:00:20Z"}},
                    },
                    "iter_1": {
                        "value": null,
                        "meta": {"created_at": "2026-01-01T00:00:20Z", "completed_at": "2026-01-01T00:00:40Z"},
                        "nap": {"value": "n1", "meta": {"created_at": "2026-01-01T00:00:20Z", "completed_at": "2026-01-01T00:00:40Z"}},
                    },
                },
                "my_use": {
                    "value": null,
                    "meta": {"created_at": "2026-01-01T00:00:40Z", "completed_at": "2026-01-01T00:01:00Z"},
                    "child1": {"value": "c1", "meta": {"created_at": "2026-01-01T00:00:40Z", "completed_at": "2026-01-01T00:01:00Z"}},
                },
            },
        });
        let mut model = RunModel::new();
        model.observe(&state, &plan, crate::model::ProcessState::exited(false));
        let record = build_record("/doc.yml", None, None, Some("cof"), &state, &model, &plan)
            .expect("a completed, hashed, non-dry run is recorded");

        let step1 = record
            .steps
            .get("step1")
            .expect("a plan-known top-level step is recorded by its own name");
        assert_eq!(step1.passes, 1);

        let nap = record
            .steps
            .get("items.iter_*.nap")
            .expect("the loop's two passes normalize to one iter_* entry");
        assert_eq!(nap.passes, 2);
        // The two passes run back to back (00:10-00:20, then
        // 00:20-00:40), so their merged busy time is the full 30s
        // span.
        assert_eq!(nap.busy_s, 30.0);

        let other = record
            .steps
            .get(OTHER_STEP)
            .expect("my_use and its own undeclared child fold into (other)");
        assert!(other.passes >= 1);
    }

    /// A loop far longer than [`MAX_LITERAL_KEYS_PER_STEP`] must
    /// never grow a record without bound: each pass past the cap
    /// keeps contributing to the stripped `iter_*` key's own sum,
    /// it just never earns a literal key of its own.
    #[test]
    fn build_record_caps_a_long_loops_literal_keys() {
        use electricity_bytecode::{
            EffectPath, LeafKind, LoopId, NodeKind, OnError, Op, Program, Region,
        };

        fn tool_op(path: EffectPath, name: &str) -> Op {
            Op {
                path,
                name: Some(name.to_string()),
                kind: NodeKind::Leaf(Box::new(LeafKind::Tool(electricity_bytecode::ToolOp {
                    provider: "shell".to_string(),
                    params: electricity_bytecode::ParamNode::Literal(
                        electricity_value::Value::None,
                    ),
                    params_json: None,
                    prompt: None,
                    model: None,
                    timeout_ms: None,
                    retries: Default::default(),
                    expect: None,
                    description: None,
                    group: None,
                    prompt_file: None,
                    limited: false,
                    secret_headers: indexmap::IndexMap::new(),
                    confine_to: None,
                }))),
                on_error: OnError::Fail,
                labels: None,
                enabled: true,
                resume_mode: electricity_bytecode::ResumeMode::Continue,
                label: None,
            }
        }

        let root_path = EffectPath::root();
        let loop_path = root_path.push_name("items");
        let pass0 = loop_path.push_pass(LoopId(0));
        let root = Op {
            path: root_path,
            name: Some("prime".to_string()),
            kind: NodeKind::Control(Region::Block {
                ops: vec![Op {
                    path: loop_path.clone(),
                    name: Some("items".to_string()),
                    kind: NodeKind::Control(Region::Loop {
                        name: Some("items".to_string()),
                        spec: electricity_bytecode::LoopSpec::Each {
                            in_path: "prime.xs".to_string(),
                            as_name: "x".to_string(),
                            truncate: false,
                        },
                        body: Box::new(Region::Block {
                            ops: vec![tool_op(pass0.push_name("nap"), "nap")],
                            overlay: true,
                        }),
                        flow: electricity_bytecode::LoopFlow::Chain,
                        max_concurrency: None,
                        max_iterations: None,
                        min_iterations: 0,
                        collect: None,
                    }),
                    on_error: OnError::Fail,
                    labels: None,
                    enabled: true,
                    resume_mode: electricity_bytecode::ResumeMode::Continue,
                    label: None,
                }],
                overlay: false,
            }),
            on_error: OnError::Fail,
            labels: None,
            enabled: true,
            resume_mode: electricity_bytecode::ResumeMode::Continue,
            label: None,
        };
        let program = Program {
            root,
            prompts: Default::default(),
            effect_names: Default::default(),
            document: None,
            runtime_block: None,
            interface: None,
            adapter: None,
            model: None,
        };
        let plan = PlanTree::from_program(&program);

        // 300 passes (issue #678's own worst case: a loop far
        // longer than any real one is likely to run), so the record
        // this builds must still serialise under `MAX_LINE_BYTES`
        // and read back whole.
        const PASSES: usize = 300;
        let ts = |i: usize| format!("2026-01-01T00:{:02}:{:02}Z", i / 60, i % 60);
        let mut iters = serde_json::Map::new();
        for i in 0..PASSES {
            iters.insert(
                format!("iter_{i}"),
                serde_json::json!({
                    "value": null,
                    "meta": {
                        "created_at": ts(i),
                        "completed_at": ts(i + 1),
                    },
                    "nap": {
                        "value": "n",
                        "meta": {
                            "created_at": ts(i),
                            "completed_at": ts(i + 1),
                            "tokens_sent": 2,
                            "tokens_received": 0,
                        },
                    },
                }),
            );
        }
        let mut items = serde_json::json!({
            "value": null,
            "meta": {"created_at": "2026-01-01T00:00:00Z", "completed_at": ts(PASSES)},
        });
        items.as_object_mut().unwrap().extend(iters);
        let state = serde_json::json!({
            "runtime": {"last_run": {
                "run_id": "r1", "document_hash": "h1",
                "started_at": "2026-01-01T00:00:00Z", "completed_at": ts(PASSES),
                "totals": {"effects_run": PASSES, "tokens_sent": 2 * PASSES, "tokens_received": 0},
            }},
            "prime": {
                "value": null,
                "meta": {"created_at": "2026-01-01T00:00:00Z", "completed_at": ts(PASSES), "error": null},
                "items": items,
            },
        });
        let mut model = RunModel::new();
        model.observe(&state, &plan, crate::model::ProcessState::exited(false));
        let record = build_record("/doc.yml", None, None, Some("cof"), &state, &model, &plan)
            .expect("a completed, hashed, non-dry run is recorded");

        let literal_count = record
            .steps
            .keys()
            .filter(|k| {
                k.starts_with("items.iter_") && k.ends_with(".nap") && *k != "items.iter_*.nap"
            })
            .count();
        assert_eq!(literal_count, MAX_LITERAL_KEYS_PER_STEP);

        let stripped = record
            .steps
            .get("items.iter_*.nap")
            .expect("every pass still sums into its own stripped key");
        assert_eq!(stripped.passes, PASSES as u64);
        assert_eq!(stripped.tokens_sent, Some(2 * PASSES as u64));

        let serialized = serde_json::to_string(&record).unwrap();
        assert!(
            serialized.len() < MAX_LINE_BYTES,
            "a 300-pass loop's own record must still fit under the per-line cap: {} bytes",
            serialized.len()
        );
        let history_dir = tempfile::tempdir().unwrap();
        append_record(history_dir.path(), "/doc.yml", &record).unwrap();
        let read_back = read_records(history_dir.path(), "/doc.yml");
        assert_eq!(
            read_back.len(),
            1,
            "the 300-pass record must read back whole, not be skipped as oversized"
        );
        assert_eq!(read_back[0].steps.get("items.iter_*.nap"), Some(stripped));
    }

    /// Issue #650's own seam: a tree loop's two passes can run at
    /// once, so their intervals overlap in time -- the step's own
    /// `busy_s` must count that overlap once, not sum both passes'
    /// own durations.
    #[test]
    fn build_record_counts_a_tree_loops_overlapping_passes_busy_s_once() {
        use electricity_bytecode::{
            EffectPath, LeafKind, LoopId, NodeKind, OnError, Op, Program, Region, ToolOp,
        };

        fn tool_op(path: EffectPath, name: &str) -> Op {
            Op {
                path,
                name: Some(name.to_string()),
                kind: NodeKind::Leaf(Box::new(LeafKind::Tool(ToolOp {
                    provider: "shell".to_string(),
                    params: electricity_bytecode::ParamNode::Literal(
                        electricity_value::Value::None,
                    ),
                    params_json: None,
                    prompt: None,
                    model: None,
                    timeout_ms: None,
                    retries: Default::default(),
                    expect: None,
                    description: None,
                    group: None,
                    prompt_file: None,
                    limited: false,
                    secret_headers: indexmap::IndexMap::new(),
                    confine_to: None,
                }))),
                on_error: OnError::Fail,
                labels: None,
                enabled: true,
                resume_mode: electricity_bytecode::ResumeMode::Continue,
                label: None,
            }
        }

        let root_path = EffectPath::root();
        let loop_path = root_path.push_name("items");
        let pass0 = loop_path.push_pass(LoopId(0));
        let pass1 = loop_path.push_pass(LoopId(1));
        let root = Op {
            path: root_path,
            name: Some("prime".to_string()),
            kind: NodeKind::Control(Region::Block {
                ops: vec![Op {
                    path: loop_path.clone(),
                    name: Some("items".to_string()),
                    kind: NodeKind::Control(Region::Loop {
                        name: Some("items".to_string()),
                        spec: electricity_bytecode::LoopSpec::Each {
                            in_path: "prime.xs".to_string(),
                            as_name: "x".to_string(),
                            truncate: false,
                        },
                        body: Box::new(Region::Block {
                            ops: vec![tool_op(pass0.push_name("nap"), "nap")],
                            overlay: true,
                        }),
                        flow: electricity_bytecode::LoopFlow::Tree,
                        max_concurrency: None,
                        max_iterations: None,
                        min_iterations: 0,
                        collect: None,
                    }),
                    on_error: OnError::Fail,
                    labels: None,
                    enabled: true,
                    resume_mode: electricity_bytecode::ResumeMode::Continue,
                    label: None,
                }],
                overlay: false,
            }),
            on_error: OnError::Fail,
            labels: None,
            enabled: true,
            resume_mode: electricity_bytecode::ResumeMode::Continue,
            label: None,
        };
        let program = Program {
            root,
            prompts: Default::default(),
            effect_names: Default::default(),
            document: None,
            runtime_block: None,
            interface: None,
            adapter: None,
            model: None,
        };
        let plan = PlanTree::from_program(&program);
        let _ = pass1;

        let mut model = RunModel::new();
        // Two tree-flow passes of the same loop body, each with its
        // own event id -- pass 0 runs 00:00:10-00:00:25, pass 1 runs
        // 00:00:15-00:00:30, a 10s overlap in the middle.
        model.observe_event(&crate::observe::Event::Start {
            ts: "2026-01-01T00:00:10Z".to_string(),
            id: Some(1),
            path: "prime.items.iter_0.nap".to_string(),
            label: None,
        });
        model.observe_event(&crate::observe::Event::Start {
            ts: "2026-01-01T00:00:15Z".to_string(),
            id: Some(2),
            path: "prime.items.iter_1.nap".to_string(),
            label: None,
        });
        model.observe_event(&crate::observe::Event::End {
            ts: "2026-01-01T00:00:25Z".to_string(),
            id: Some(1),
            path: "prime.items.iter_0.nap".to_string(),
            ok: true,
            ms: Some(15_000),
            error: None,
            tokens_sent: None,
            tokens_received: None,
            tokens_cached_in: None,
            tokens_cache_write: None,
            cost_usd: None,
        });
        model.observe_event(&crate::observe::Event::End {
            ts: "2026-01-01T00:00:30Z".to_string(),
            id: Some(2),
            path: "prime.items.iter_1.nap".to_string(),
            ok: true,
            ms: Some(15_000),
            error: None,
            tokens_sent: None,
            tokens_received: None,
            tokens_cached_in: None,
            tokens_cache_write: None,
            cost_usd: None,
        });

        let state = serde_json::json!({
            "runtime": {
                "last_run": {
                    "run_id": "r1",
                    "document_hash": "h1",
                    "started_at": "2026-01-01T00:00:00Z",
                    "completed_at": "2026-01-01T00:00:30Z",
                    "totals": {"effects_run": 2, "tokens_sent": 1, "tokens_received": 1},
                },
            },
            "prime": {
                "value": null,
                "meta": {"created_at": "2026-01-01T00:00:00Z", "completed_at": "2026-01-01T00:00:30Z", "error": null},
            },
        });
        let record = build_record("/doc.yml", None, None, Some("cof"), &state, &model, &plan)
            .expect("a completed, hashed, non-dry run is recorded");

        let nap = record
            .steps
            .get("items.iter_*.nap")
            .expect("the tree loop's two passes normalize to one iter_* entry");
        assert_eq!(nap.passes, 2);
        // Each pass alone is 15s, 30s summed, but they overlap for
        // 10s in the middle, so the merged union (00:10-00:30) is
        // only 20s.
        assert_eq!(nap.busy_s, 20.0);
    }

    #[test]
    fn no_history_dir_reads_as_empty_history() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            read_records(&dir.path().join("missing"), "/doc.yml"),
            Vec::new()
        );
    }

    #[test]
    fn two_processes_appending_concurrently_leave_every_record_readable() {
        let dir = tempfile::tempdir().unwrap();
        let history_dir = dir.path().join("history");
        std::thread::scope(|scope| {
            for worker in 0..2 {
                let history_dir = &history_dir;
                scope.spawn(move || {
                    for i in 0..100 {
                        let rec = record(
                            &format!("w{worker}-r{i}"),
                            "2026-01-01T00:00:00Z",
                            1.0,
                            Outcome::Ok,
                            "h1",
                        );
                        while !append_record(history_dir, "/doc.yml", &rec).unwrap() {
                            std::thread::yield_now();
                        }
                    }
                });
            }
        });
        // Every append is serialized by the file's own lock, so the
        // 200 appends land in *some* total order, but one that's
        // always true regardless of which: the 100th append in that
        // order triggers a compaction down to 50, the 150th
        // retriggers it (back up to 100, down to 50 again), and the
        // 200th does too -- so the file holds exactly 50 lines
        // afterwards, never fewer (an append lost to the race) or
        // more (a compaction that ran on a stale read and lost a
        // concurrent append).
        let records = read_records(&history_dir, "/doc.yml");
        assert_eq!(records.len(), MAX_RUNS_PER_DOCUMENT);
        let ids: std::collections::BTreeSet<_> = records.iter().map(|r| &r.run_id).collect();
        assert_eq!(
            ids.len(),
            MAX_RUNS_PER_DOCUMENT,
            "no two records share a run_id"
        );
    }

    #[test]
    fn a_repeated_run_id_is_not_appended_a_second_time_at_the_file_level() {
        let dir = tempfile::tempdir().unwrap();
        let rec = record("same-id", "2026-01-01T00:00:00Z", 12.0, Outcome::Ok, "h1");
        append_record(dir.path(), "/doc.yml", &rec).unwrap();
        append_record(dir.path(), "/doc.yml", &rec).unwrap();
        append_record(dir.path(), "/doc.yml", &rec).unwrap();
        let file_path = history_file_path(dir.path(), "/doc.yml");
        let lines = read_raw_lines(&file_path).unwrap();
        assert_eq!(
            lines.len(),
            1,
            "a repeated run_id must not add a second line to the file itself, \
             not just read back as one"
        );
    }

    #[test]
    fn empty_override_dir_falls_back_to_the_xdg_state_path() {
        let xdg = Path::new("/xdg-state");
        let home = Path::new("/home/alice");
        assert_eq!(
            resolve_history_dir(Some(Path::new("")), Some(xdg), Some(home)),
            resolve_history_dir(None, Some(xdg), Some(home)),
        );
    }

    #[test]
    fn resolve_history_dir_prefers_override_then_xdg_state_home_then_home() {
        let home = Path::new("/home/alice");
        assert_eq!(
            resolve_history_dir(Some(Path::new("/custom")), None, Some(home)),
            Some(PathBuf::from("/custom"))
        );
        assert_eq!(
            resolve_history_dir(None, Some(Path::new("/xdg")), Some(home)),
            Some(PathBuf::from("/xdg/circuitry/osi/history"))
        );
        assert_eq!(
            resolve_history_dir(None, None, Some(home)),
            Some(PathBuf::from(
                "/home/alice/.local/state/circuitry/osi/history"
            ))
        );
        assert_eq!(resolve_history_dir(None, None, None), None);
    }

    #[test]
    fn an_open_group_accessible_directory_is_warned_about_not_chmodded() {
        let dir = tempfile::tempdir().unwrap();
        let history_dir = dir.path().join("history");
        std::fs::create_dir(&history_dir).unwrap();
        std::fs::set_permissions(&history_dir, std::fs::Permissions::from_mode(0o750)).unwrap();
        ensure_history_dir(&history_dir).unwrap();
        let mode = std::fs::metadata(&history_dir)
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(
            mode & 0o777,
            0o750,
            "an existing, already-open directory must be left exactly as it was"
        );
    }

    #[test]
    fn eviction_removes_the_least_recently_written_documents_first() {
        let dir = tempfile::tempdir().unwrap();
        let history_dir = dir.path().join("history");
        ensure_history_dir(&history_dir).unwrap();
        let mut oldest_path = None;
        for i in 0..3 {
            let doc = format!("/doc-{i}.yml");
            let rec = record("r1", "2026-01-01T00:00:00Z", 1.0, Outcome::Ok, "h1");
            append_record(&history_dir, &doc, &rec).unwrap();
            let path = history_file_path(&history_dir, &doc);
            let old_time =
                std::time::SystemTime::now() - std::time::Duration::from_secs(3600 * (3 - i));
            let file = std::fs::File::open(&path).unwrap();
            file.set_modified(old_time).unwrap();
            if i == 0 {
                oldest_path = Some(path);
            }
        }
        // Forces eviction regardless of total size (issue #649's own
        // "at most 500 documents") by lowering the effective count
        // past it: easier to pin than writing 64 MiB of real history
        // just to cross the byte limit instead.
        for i in 3..MAX_DOCUMENTS + 1 {
            let doc = format!("/doc-extra-{i}.yml");
            let rec = record("r1", "2026-01-01T00:00:00Z", 1.0, Outcome::Ok, "h1");
            append_record(&history_dir, &doc, &rec).unwrap();
        }
        evict_if_needed(&history_dir).unwrap();
        assert!(
            !oldest_path.unwrap().exists(),
            "the least recently written document must be evicted first"
        );
    }

    /// Issue #1199: `OSI_HISTORY_DIR` can be a folder that has other `.jsonl` files in it.
    #[test]
    fn a_file_that_osi_has_not_written_is_neither_read_nor_counted_nor_evicted() {
        let dir = tempfile::tempdir().unwrap();
        let rec = record("r1", "2026-01-01T00:00:00Z", 1.0, Outcome::Ok, "h1");
        append_record(dir.path(), "/doc.yml", &rec).unwrap();
        let own = history_file_path(dir.path(), "/doc.yml");
        let same = std::fs::read(&own).unwrap();
        let digest = "a".repeat(64);
        let others = [
            "measurements.jsonl".to_string(),
            format!("{digest}0.jsonl"),
            format!("{}.jsonl", "A".repeat(64)),
            format!("{digest}.json"),
        ];
        for name in &others {
            let path = dir.path().join(name);
            std::fs::write(&path, &same).unwrap();
            let file = std::fs::File::options().write(true).open(&path).unwrap();
            // Too large for a history, and older than osi's own.
            file.set_len(MAX_TOTAL_BYTES + 1).unwrap();
            file.set_modified(std::time::SystemTime::UNIX_EPOCH)
                .unwrap();
        }

        evict_if_needed(dir.path()).unwrap();

        for name in &others {
            assert!(dir.path().join(name).exists(), "{name} is gone");
        }
        assert!(own.exists(), "the others were counted");
        assert_eq!(read_all_records(dir.path()).len(), 1);
        std::fs::remove_file(own).unwrap();
        assert_eq!(history_dir_signature(dir.path()), None);
    }

    /// Issue #678's own "usual" tokens, pinned to the design's own
    /// fixture history (`oscilloscope/design/fixtures/hist`):
    /// `history.json` is the design builders' own summary of the
    /// same three runs' per-step medians, not osi's own format --
    /// this builds osi's own history record for each of `run-h1..3`
    /// with the existing recorder (`build_record`, unmodified) and
    /// checks the resulting medians against that summary directly.
    ///
    /// A tree loop's own pass (`drafts.iter_0.draft`) is also kept
    /// by its literal, un-stripped key (`display_key_literal`),
    /// alongside the stripped `drafts.iter_*.draft` key the Time
    /// screen's ghost bars already rely on (unsummed, since that one
    /// sums every pass of the run together): `history.json` keeps
    /// each pass index's own figure separate
    /// (`prime.drafts.iter_0.draft` vs `.iter_1.` vs `.iter_2.`), and
    /// the literal key now matches it exactly.
    #[test]
    fn design_fixture_history_medians_match_the_builders_own_summary() {
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../design/fixtures");
        let doc = fixtures.join("demo.yml");
        let program = crate::plan::compile(&doc, None, &indexmap::IndexMap::new())
            .expect("demo.yml compiles");
        let plan = PlanTree::from_program(&program);

        let mut records = Vec::new();
        for run in ["hist/run-h1", "hist/run-h2", "hist/run-h3"] {
            // `state.live.json`, not `state.json`: the latter is
            // gitignored everywhere in this repo (a real run's own
            // leftover state is never meant to be committed), so a
            // design fixture recorded with one was never actually
            // pushed -- `state.live.json` is the fixture's own
            // identical copy that is tracked.
            let state_path = fixtures.join(run).join("state.live.json");
            let state: Value =
                serde_json::from_str(&std::fs::read_to_string(&state_path).unwrap()).unwrap();
            let mut model = RunModel::new();
            model.observe(&state, &plan, crate::model::ProcessState::exited(false));
            let record = build_record(run, None, None, Some("cof"), &state, &model, &plan)
                .expect("a finished, non-dry, non-validate-only run with a document hash");
            records.push(record);
        }
        let hash = records[0].document_hash.clone();
        let stats = compute_stats(&records, hash.as_deref(), &PlanTree::empty());

        assert_eq!(
            stats.per_step.get("kind").and_then(|s| s.tokens_p50),
            Some(203)
        );
        assert_eq!(
            stats.per_step.get("gate.reply").and_then(|s| s.tokens_p50),
            Some(265)
        );
        assert_eq!(
            stats.per_step.get("summary").and_then(|s| s.tokens_p50),
            Some(402)
        );
        assert_eq!(
            stats
                .per_step
                .get("drafts.iter_0.draft")
                .and_then(|s| s.tokens_p50),
            Some(154)
        );
        assert_eq!(
            stats
                .per_step
                .get("drafts.iter_1.draft")
                .and_then(|s| s.tokens_p50),
            Some(153)
        );
        assert_eq!(
            stats
                .per_step
                .get("drafts.iter_2.draft")
                .and_then(|s| s.tokens_p50),
            Some(155)
        );
        assert_eq!(stats.whole_run.and_then(|r| r.tokens_p50), Some(1324));
    }

    /// Issue #943: a `use: path:` child that requires an input is in
    /// the plan, so its steps are recorded by name, not as `(other)`.
    #[test]
    fn build_record_names_the_steps_of_a_use_child_that_requires_an_input() {
        let dir = tempfile::tempdir().unwrap();
        let doc = dir.path().join("main.yml");
        std::fs::write(
            &doc,
            "effects:\n  - name: build\n    type: use\n    path: build.yml\n    inputs: {target: x}\n",
        )
        .unwrap();
        std::fs::write(
            dir.path().join("build.yml"),
            "interface:\n  inputs:\n    target: {type: string, required: true}\neffects:\n  - name: compile\n    type: tool\n    provider: shell\n    params: {command: echo}\n  - name: test\n    type: tool\n    provider: shell\n    params: {command: echo}\n",
        )
        .unwrap();
        let program = crate::plan::compile(&doc, None, &indexmap::IndexMap::new()).unwrap();
        let plan = PlanTree::from_program(&program);

        let meta = |start: u32, end: u32| {
            serde_json::json!({
                "created_at": format!("2026-01-01T00:00:{start:02}Z"),
                "completed_at": format!("2026-01-01T00:00:{end:02}Z"),
            })
        };
        let state = serde_json::json!({
            "runtime": {"last_run": {
                "run_id": "r1",
                "document_hash": "h1",
                "started_at": "2026-01-01T00:00:00Z",
                "completed_at": "2026-01-01T00:00:06Z",
                "totals": {"effects_run": 4, "tokens_sent": 0, "tokens_received": 0},
            }},
            "prime": {
                "value": null,
                "meta": meta(0, 6),
                "build": {
                    "value": null,
                    "meta": meta(0, 6),
                    "compile": {"value": "a", "meta": meta(0, 5)},
                    "test": {"value": "b", "meta": meta(5, 6)},
                },
            },
        });
        let mut model = RunModel::new();
        model.observe(&state, &plan, crate::model::ProcessState::exited(false));
        let record = build_record("/main.yml", None, None, Some("cof"), &state, &model, &plan)
            .expect("a completed, hashed run is recorded");
        let steps: Vec<&str> = record.steps.keys().map(String::as_str).collect();
        assert_eq!(steps, ["build", "build.compile", "build.test"]);
    }

    #[test]
    fn history_dir_signature_is_none_with_no_directory_or_no_jsonl_files() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            history_dir_signature(dir.path().join("missing").as_path()),
            None
        );
        std::fs::write(dir.path().join("notes.txt"), b"hi").unwrap();
        assert_eq!(history_dir_signature(dir.path()), None);
    }

    #[test]
    fn history_dir_signature_changes_once_a_jsonl_file_is_written() {
        let dir = tempfile::tempdir().unwrap();
        let file = history_file_path(dir.path(), "/a.yml");
        std::fs::write(&file, b"{}\n").unwrap();
        let first = history_dir_signature(dir.path());
        assert!(first.is_some());
        // A later mtime than the first write, not merely a different
        // one: some filesystems only keep whole-second resolution, so
        // a write right after the first could otherwise read back the
        // same timestamp and look like no change at all.
        let later = first.unwrap() + std::time::Duration::from_secs(5);
        let file2 = history_file_path(dir.path(), "/b.yml");
        std::fs::write(&file2, b"{}\n").unwrap();
        std::fs::File::open(&file2)
            .unwrap()
            .set_modified(later)
            .unwrap();
        let second = history_dir_signature(dir.path());
        assert!(
            second > first,
            "a newer .jsonl file must move the signature forward"
        );
    }
}
