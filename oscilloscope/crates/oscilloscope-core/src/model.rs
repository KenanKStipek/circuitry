//! `RunModel`: the rows `osi` renders, their status (DESIGN.md §2),
//! loop progress, run totals, and `$ref`/`last` alias handling. O-1
//! work.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};

use serde_json::Value;

use crate::observe::{Event, duration_seconds};
use crate::plan::{Flow, PlanTree};
use crate::questions::{self, Asked, AskedAndWorked, StepNow, StepQuestion, epoch_ms};
use crate::screens::SignalLastFinished;
use crate::sightings::Sightings;

/// A tool name's own `{calls, ms}` entry under `meta.live.tools`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AgentLiveToolUsage {
    pub calls: u64,
    pub ms: u64,
}

impl AgentLiveToolUsage {
    /// Parses a `{tool_name: {calls, ms}}` map, the shape both
    /// `meta.live.tools` and a finished agent's own `meta.raw.
    /// tool_counts` share (`docs/plugins/agent.md`) -- a missing or
    /// wrong-typed field in one entry just leaves it `0`, same
    /// permissive rule [`AgentLive::from_value`] follows throughout.
    pub fn map_from_value(v: &Value) -> BTreeMap<String, AgentLiveToolUsage> {
        let mut tools = BTreeMap::new();
        if let Some(map) = v.as_object() {
            for (name, entry) in map {
                let calls = entry.get("calls").and_then(Value::as_u64).unwrap_or(0);
                let ms = entry.get("ms").and_then(Value::as_u64).unwrap_or(0);
                tools.insert(name.clone(), AgentLiveToolUsage { calls, ms });
            }
        }
        tools
    }
}

/// `meta.live.current_tool` while a tool runs, else `None`.
#[derive(Debug, Clone, PartialEq)]
pub struct AgentLiveCurrentTool {
    pub name: String,
    pub started_at: String,
}

/// `meta.live.earlier_attempts`, present from the second attempt on.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct AgentLiveEarlierAttempts {
    pub tokens_sent: Option<u64>,
    pub tokens_received: Option<u64>,
}

/// `meta.live` itself (`docs/plugins/agent.md`'s live-progress table)
/// -- a summary the agent tool writes through `Store.set` while its
/// session runs, parsed once here. A figure the CLI doesn't report
/// live stays `None`, never `0`: a front end reads that as a dash,
/// not a real zero.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct AgentLive {
    pub engine: Option<String>,
    pub model: Option<String>,
    pub session_id: Option<String>,
    pub transcript: Option<String>,
    pub attempt: Option<u64>,
    pub phase: Option<String>,
    pub started_at: Option<String>,
    pub updated_at: Option<String>,
    pub turns: Option<u64>,
    pub tool_calls: Option<u64>,
    pub tools: BTreeMap<String, AgentLiveToolUsage>,
    pub current_tool: Option<AgentLiveCurrentTool>,
    pub tokens_sent: Option<u64>,
    pub tokens_received: Option<u64>,
    pub cost_usd: Option<f64>,
    pub tokens_cached_in: Option<u64>,
    pub tokens_cache_write: Option<u64>,
    pub context_tokens: Option<u64>,
    pub context_window: Option<u64>,
    pub turn_tokens: Vec<u64>,
    pub files_changed: Option<u64>,
    pub lines_added: Option<u64>,
    pub lines_removed: Option<u64>,
    pub earlier_attempts: Option<AgentLiveEarlierAttempts>,
}

impl AgentLive {
    /// `None` for anything that isn't a `meta.live` object at all --
    /// every field inside it is read permissively (a wrong-typed or
    /// missing field just leaves that one field `None`/empty), since
    /// this is read every 100ms from a live, still-being-written
    /// process and must never turn a transient oddity into a panic or
    /// a stuck display.
    pub fn from_value(v: &Value) -> Option<Self> {
        let obj = v.as_object()?;
        // A streamed prompt effect's own `meta.live` (issue #674) has
        // its own `adapter` key (the adapter name) where the agent
        // tool's own live summary has `engine` (the CLI name) instead --
        // `AgentLive` has no `adapter` field at all, so a plain
        // field-by-field read would otherwise just leave it unread
        // rather than refusing a shape that was never an agent's. Both
        // shapes do carry a `v` key, `model`, `attempt`, `started_at`,
        // `updated_at`, `tokens_sent` and `tokens_received`, so none of
        // those distinguish them; this checks the *live record's own*
        // `adapter` key specifically, never the surrounding node's
        // `meta.adapter`/`meta.provider` (a node can carry either in any
        // combination with the other, e.g. a fixture setting `adapter`
        // on every node for the Cost screen's own token-bearing rule).
        //
        // A running subprocess tool's own `meta.live` (issue #741) has
        // its own `stdout_tail` key, which this shape never carries
        // either -- excluded the same way, so a `shell`/`awk`/`ffmpeg`
        // step's own live record never parses as a near-empty
        // `AgentLive` (which would otherwise make `StepTokensSoFar`
        // and friends think an ordinary subprocess tool's running step
        // is a live agent session with no tokens yet, rather than not
        // one at all).
        if obj.contains_key("adapter") || obj.contains_key("stdout_tail") {
            return None;
        }
        let str_field = |k: &str| obj.get(k).and_then(Value::as_str).map(str::to_string);
        let u64_field = |k: &str| obj.get(k).and_then(Value::as_u64);
        let f64_field = |k: &str| obj.get(k).and_then(Value::as_f64);
        let tools = obj
            .get("tools")
            .map(AgentLiveToolUsage::map_from_value)
            .unwrap_or_default();
        let current_tool = obj
            .get("current_tool")
            .filter(|v| !v.is_null())
            .and_then(|v| {
                let name = v.get("name").and_then(Value::as_str)?.to_string();
                let started_at = v.get("started_at").and_then(Value::as_str)?.to_string();
                Some(AgentLiveCurrentTool { name, started_at })
            });
        let turn_tokens = obj
            .get("turn_tokens")
            .and_then(Value::as_array)
            .map(|arr| arr.iter().filter_map(Value::as_u64).collect())
            .unwrap_or_default();
        let earlier_attempts = obj
            .get("earlier_attempts")
            .and_then(Value::as_object)
            .map(|e| AgentLiveEarlierAttempts {
                tokens_sent: e.get("tokens_sent").and_then(Value::as_u64),
                tokens_received: e.get("tokens_received").and_then(Value::as_u64),
            });
        Some(AgentLive {
            engine: str_field("engine"),
            model: str_field("model"),
            session_id: str_field("session_id"),
            transcript: str_field("transcript"),
            attempt: u64_field("attempt"),
            phase: str_field("phase"),
            started_at: str_field("started_at"),
            updated_at: str_field("updated_at"),
            turns: u64_field("turns"),
            tool_calls: u64_field("tool_calls"),
            tools,
            current_tool,
            tokens_sent: u64_field("tokens_sent"),
            tokens_received: u64_field("tokens_received"),
            cost_usd: f64_field("cost_usd"),
            tokens_cached_in: u64_field("tokens_cached_in"),
            tokens_cache_write: u64_field("tokens_cache_write"),
            context_tokens: u64_field("context_tokens"),
            context_window: u64_field("context_window"),
            turn_tokens,
            files_changed: u64_field("files_changed"),
            lines_added: u64_field("lines_added"),
            lines_removed: u64_field("lines_removed"),
            earlier_attempts,
        })
    }

    /// Issue #637's heartbeat rule: a session whose `updated_at` is
    /// within 5 seconds of `now` is running right now, even with no
    /// `--events` to confirm it. Once the process that would keep
    /// writing it is gone (an interrupted run's leftover `meta.live`),
    /// `updated_at` stops moving and this reads `false` within a few
    /// seconds. It reads `false` during a long model turn too: the
    /// agent tool writes only when something happens in the session,
    /// so this alone never means the agent stopped
    /// ([`StatusKind::may_be_running`] decides that).
    pub fn is_recent(&self, now: &str) -> bool {
        let Some(updated_at) = self.updated_at.as_deref() else {
            return false;
        };
        crate::observe::duration_seconds(updated_at, now).is_some_and(|secs| secs.abs() <= 5.0)
    }

    /// How long ago this record was last written, once that is more
    /// than the few seconds [`Self::is_recent`] allows (issue #952) --
    /// `None` while it is recent, or with no readable `updated_at`.
    pub fn quiet_s(&self, now: &str) -> Option<f64> {
        let updated_at = self.updated_at.as_deref()?;
        crate::observe::duration_seconds(updated_at, now).filter(|&secs| secs > 5.0)
    }
}

/// `quiet 41s`, for a running agent's row, pane and Flow card alike.
pub fn agent_quiet_text(quiet_s: f64) -> String {
    if quiet_s < 60.0 {
        return format!("quiet {}s", quiet_s.max(0.0).floor());
    }
    format!("quiet {}", crate::format::format_duration(quiet_s))
}

/// A streamed prompt effect's own `meta.live` (issue #674's own
/// shape, `docs/orchestration-reference.md`'s "Streaming adapters
/// and a prompt's live progress" table) -- told apart from
/// [`AgentLive`] by the one key only this shape ever carries,
/// `adapter` (the opposite of [`AgentLive::from_value`]'s own check).
/// Every field is read permissively, same reason as `AgentLive`'s:
/// this is read every redraw from a live, still-being-written
/// process, and a wrong-typed or missing field must never panic or
/// freeze the display, only leave that one field `None`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PromptLive {
    pub attempt: u64,
    pub adapter: String,
    pub model: Option<String>,
    pub started_at: Option<String>,
    pub updated_at: Option<String>,
    pub streaming: bool,
    /// What ends the call when it takes too long, from an engine and an
    /// adapter that say so.
    pub limit: Option<CallLimit>,
    pub first_token_at: Option<String>,
    pub tokens_sent: Option<u64>,
    pub tokens_sent_estimate: Option<u64>,
    pub tokens_received: Option<u64>,
    pub tokens_received_estimate: Option<u64>,
    pub chars_received: Option<u64>,
    pub tokens_per_second: Option<f64>,
    /// `"thinking"` or `"writing"`, the kind of the latest delta
    /// (issue #856) -- absent until the first delta of either kind,
    /// and absent for good from any adapter but `pi`/`claude_code`
    /// (the other streaming adapters publish `text_tail` only).
    pub phase: Option<String>,
    /// When the current unbroken run of `phase` began (issue #884)
    /// -- present exactly when `phase` is, equal to `first_token_at`
    /// in the first phase. Absent from an engine that publishes
    /// `phase` but not this key.
    pub phase_started_at: Option<String>,
    /// Characters of thinking text received so far -- absent until
    /// the first thinking delta, `pi`/`claude_code` only.
    pub thinking_chars: Option<u64>,
    /// Milliseconds spent in thinking phases that have *ended*
    /// (issue #884) -- present exactly when `thinking_chars` is, `0`
    /// until the first thinking phase has ended.
    pub thinking_ms: Option<u64>,
    /// The last 400 characters of the reply text received so far --
    /// absent before the first text delta, present for every
    /// streaming adapter from then on.
    pub text_tail: Option<String>,
    /// The same, for thinking text -- `pi`/`claude_code` only.
    pub thinking_tail: Option<String>,
}

/// [`PromptLive::limit`].
#[derive(Debug, Clone, PartialEq)]
pub enum CallLimit {
    /// So long after its start the call ends, whatever comes, and the setting that says so.
    Whole {
        seconds: f64,
        set_by: Option<String>,
    },
    /// So long without anything from the server or the adapter's program, before the first byte and after it.
    Silence { first_byte: f64, between: f64 },
}

impl CallLimit {
    fn from_value(v: &Value) -> Option<Self> {
        let seconds = |key: &str| v.get(key).and_then(Value::as_f64).filter(|s| *s > 0.0);
        if let Some(whole) = seconds("whole_s") {
            let set_by = v.get("set_by").and_then(Value::as_str);
            return Some(CallLimit::Whole {
                seconds: whole,
                set_by: set_by.map(str::to_string),
            });
        }
        Some(CallLimit::Silence {
            first_byte: seconds("first_byte_s")?,
            between: seconds("silence_s")?,
        })
    }
}

impl PromptLive {
    /// `None` for anything that isn't a prompt's own live record --
    /// in particular, for the agent tool's own `meta.live` (no
    /// `adapter` key at all) and for anything that isn't an object.
    pub fn from_value(v: &Value) -> Option<Self> {
        let obj = v.as_object()?;
        let adapter = obj.get("adapter").and_then(Value::as_str)?.to_string();
        let str_field = |k: &str| obj.get(k).and_then(Value::as_str).map(str::to_string);
        let u64_field = |k: &str| obj.get(k).and_then(Value::as_u64);
        Some(PromptLive {
            attempt: u64_field("attempt").unwrap_or(0),
            adapter,
            model: str_field("model"),
            started_at: str_field("started_at"),
            updated_at: str_field("updated_at"),
            streaming: obj
                .get("streaming")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            limit: obj.get("limit").and_then(CallLimit::from_value),
            first_token_at: str_field("first_token_at"),
            tokens_sent: u64_field("tokens_sent"),
            tokens_sent_estimate: u64_field("tokens_sent_estimate"),
            tokens_received: u64_field("tokens_received"),
            tokens_received_estimate: u64_field("tokens_received_estimate"),
            chars_received: u64_field("chars_received"),
            tokens_per_second: obj.get("tokens_per_second").and_then(Value::as_f64),
            phase: str_field("phase"),
            phase_started_at: str_field("phase_started_at"),
            thinking_chars: u64_field("thinking_chars"),
            thinking_ms: u64_field("thinking_ms"),
            text_tail: str_field("text_tail"),
            thinking_tail: str_field("thinking_tail"),
        })
    }
}

/// A running subprocess tool's own `meta.live` (issue #741,
/// `docs/orchestration-reference.md`'s "A running subprocess tool's
/// live output" section) -- `shell` and every tool built on
/// `plugins/_subprocess.py` (not the agent tool, [`AgentLive`], nor
/// `http`, which has no process). Told apart from both other live
/// shapes by its own `stdout_tail` key, which neither carries.
/// Every field is read permissively, the same reason as
/// [`AgentLive::from_value`]'s: this is read every redraw from a
/// live, still-being-written process, and a wrong-typed or missing
/// field must never panic or freeze the display, only leave that one
/// field empty.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ToolLive {
    pub started_at: Option<String>,
    pub updated_at: Option<String>,
    pub stdout_tail: String,
    pub stderr_tail: String,
    pub stdout_bytes: Option<u64>,
    pub stderr_bytes: Option<u64>,
}

impl ToolLive {
    /// `None` for anything that isn't this shape at all -- in
    /// particular, for the agent tool's own `meta.live` (no
    /// `stdout_tail` key) and a streamed prompt's (no `stdout_tail`
    /// either).
    pub fn from_value(v: &Value) -> Option<Self> {
        let obj = v.as_object()?;
        if !obj.contains_key("stdout_tail") {
            return None;
        }
        let str_field = |k: &str| obj.get(k).and_then(Value::as_str).map(str::to_string);
        Some(ToolLive {
            started_at: str_field("started_at"),
            updated_at: str_field("updated_at"),
            stdout_tail: str_field("stdout_tail").unwrap_or_default(),
            stderr_tail: str_field("stderr_tail").unwrap_or_default(),
            stdout_bytes: obj.get("stdout_bytes").and_then(Value::as_u64),
            stderr_bytes: obj.get("stderr_bytes").and_then(Value::as_u64),
        })
    }

    /// Issue #741's own heartbeat rule, the same 5-second window as
    /// [`AgentLive::is_recent`]: a tail whose own `updated_at` is
    /// within 5 seconds of `now` is still growing right now; once a
    /// process that would keep writing it is gone, this reads
    /// `false` within a few seconds of its last write.
    pub fn is_recent(&self, now: &str) -> bool {
        let Some(updated_at) = self.updated_at.as_deref() else {
            return false;
        };
        crate::observe::duration_seconds(updated_at, now).is_some_and(|secs| secs.abs() <= 5.0)
    }
}

/// A running prompt's live figures (issue #675), read either from
/// state's own `meta.live` ([`PromptLive`]) or, when no live state is
/// available at all (`osi watch` on `--events` alone), from the
/// latest `progress` line [`RunModel`] has seen for `path`
/// ([`RunModel::progress_at`]) -- a front end asks for this once per
/// running prompt row and reads the same shape regardless of which
/// source actually backed it. `None` when neither source has
/// anything for `path` at all.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PromptLiveFigures {
    /// `false` only for a state-backed, non-streaming adapter --
    /// always `true` from a `progress` line alone, since that line is
    /// only ever emitted for a streaming adapter's own delta.
    pub streaming: bool,
    /// This attempt's index, `0` for the first -- `None` from a
    /// `progress` line alone, which carries no attempt of its own.
    pub attempt: Option<u64>,
    /// Time since the attempt started, `now`'s own reading of it --
    /// the row and detail pane's own elapsed figure.
    pub elapsed_s: Option<f64>,
    /// Time from the attempt's start to its first delta, once there
    /// has been one.
    pub first_token_elapsed_s: Option<f64>,
    pub waiting_for_first_token: bool,
    pub tokens_sent: Option<u64>,
    pub tokens_sent_estimate: Option<u64>,
    pub tokens_received: Option<u64>,
    pub tokens_received_estimate: Option<u64>,
    pub tokens_per_second: Option<f64>,
    /// Issue #864: `"thinking"` or `"writing"`, straight off
    /// [`PromptLive::phase`] -- `None` from a `progress` line alone,
    /// which carries no phase of its own, and for any adapter that
    /// never publishes one.
    pub phase: Option<String>,
    /// Time since the current phase began
    /// ([`PromptLive::phase_started_at`]) -- `None` without a phase
    /// at all, and from an engine that publishes `phase` but not
    /// `phase_started_at`. Never negative: a `phase_started_at` the
    /// local clock reads as still in the future (clock skew) reads
    /// as `0.0` rather than going backwards.
    pub phase_elapsed_s: Option<f64>,
    /// Milliseconds spent in thinking phases that have *ended*,
    /// straight off [`PromptLive::thinking_ms`] -- `0` or absent
    /// when there was no thinking phase to measure at all.
    pub thinking_ms: Option<u64>,
    /// The last 400 characters of the reply text received so far,
    /// straight off [`PromptLive::text_tail`] -- `None` from a
    /// `progress` line alone, and before the first text delta.
    pub text_tail: Option<String>,
}

impl PromptLiveFigures {
    /// Received so far: the provider's own exact count once it has
    /// reported one, else the running estimate, marked live by the
    /// caller whenever it came from here rather than from `tokens`
    /// -- `None` before the first delta.
    pub fn tokens_received_or_estimate(&self) -> Option<(u64, bool)> {
        match (self.tokens_received, self.tokens_received_estimate) {
            (Some(exact), _) => Some((exact, false)),
            (None, Some(estimate)) => Some((estimate, true)),
            (None, None) => None,
        }
    }

    /// Sent so far, the same exact-or-estimate rule as
    /// [`Self::tokens_received_or_estimate`] -- always `Some` once
    /// there is a live record at all, since the estimate
    /// (`ceil(prompt_chars / 4)`) is known from the very first
    /// publish.
    pub fn tokens_sent_or_estimate(&self) -> Option<(u64, bool)> {
        match (self.tokens_sent, self.tokens_sent_estimate) {
            (Some(exact), _) => Some((exact, false)),
            (None, Some(estimate)) => Some((estimate, true)),
            (None, None) => None,
        }
    }
}

/// [`PromptLiveFigures`] for `path`, from `node`'s own `meta.live`
/// when it has one, else from the latest `progress` line `model` has
/// seen for `path` -- `None` when neither source has anything, which
/// a caller reads the same way it already reads a node whose `meta.
/// live` never existed or failed to parse (shown as today, §4 of
/// issue #675).
pub fn prompt_live_figures(
    node: Option<&NodeMeta>,
    path: &str,
    model: &RunModel,
    now: &str,
) -> Option<PromptLiveFigures> {
    if let Some(live) = node.and_then(|n| n.prompt_live.as_ref()) {
        let started = live
            .started_at
            .as_deref()
            .or_else(|| node.and_then(|n| n.created_at.as_deref()));
        let elapsed_s = started.and_then(|s| duration_seconds(s, now));
        let first_token_elapsed_s = match (started, live.first_token_at.as_deref()) {
            (Some(s), Some(ft)) => duration_seconds(s, ft),
            _ => None,
        };
        let phase_elapsed_s = live
            .phase_started_at
            .as_deref()
            .and_then(|s| duration_seconds(s, now))
            .map(|secs| secs.max(0.0));
        return Some(PromptLiveFigures {
            streaming: live.streaming,
            attempt: Some(live.attempt),
            elapsed_s,
            first_token_elapsed_s,
            waiting_for_first_token: live.first_token_at.is_none(),
            tokens_sent: live.tokens_sent,
            tokens_sent_estimate: live.tokens_sent_estimate,
            tokens_received: live.tokens_received,
            tokens_received_estimate: live.tokens_received_estimate,
            tokens_per_second: live.tokens_per_second,
            phase: live.phase.clone(),
            phase_elapsed_s,
            thinking_ms: live.thinking_ms,
            text_tail: live.text_tail.clone(),
        });
    }
    let progress = model.progress_at(path)?;
    let elapsed_s = progress.ms.map(|ms| ms as f64 / 1000.0);
    let first_token_elapsed_s = progress.first_token_ms.map(|ms| ms as f64 / 1000.0);
    // The events-only line carries no `tokens_per_second` of its own
    // (`docs/orchestration-reference.md`'s `--events` table) --
    // derived here the same way `meta.live`'s own figure is (received
    // over time since the first delta), gated the same 500ms a real
    // second delta needs to have arrived by for the figure to mean
    // anything rather than dividing by noise.
    let tokens_per_second = match (
        progress.tokens_received_estimate,
        progress.ms,
        progress.first_token_ms,
    ) {
        (Some(tokens), Some(ms), Some(first)) if ms > first && (ms - first) >= 500 => {
            Some(tokens as f64 / ((ms - first) as f64 / 1000.0))
        }
        _ => None,
    };
    Some(PromptLiveFigures {
        streaming: true,
        attempt: None,
        elapsed_s,
        first_token_elapsed_s,
        waiting_for_first_token: progress.first_token_ms.is_none(),
        tokens_sent: progress.tokens_sent,
        tokens_sent_estimate: progress.tokens_sent_estimate,
        tokens_received: None,
        tokens_received_estimate: progress.tokens_received_estimate,
        tokens_per_second,
        phase: None,
        phase_elapsed_s: None,
        thinking_ms: None,
        text_tail: None,
    })
}

/// A step's tokens so far (issue #702): exact, once it has finished
/// ([`node_tokens`]'s own `_total`-first pair); while it runs, a
/// prompt's own live figures ([`prompt_live_figures`], estimates
/// read exact-or-estimate the same way the Tape row's own text
/// already does) or an agent's `meta.live.tokens_sent`/
/// `tokens_received` ([`AgentLive`], read exact even mid-turn, never
/// an estimate). A leftover `meta.live` whose own session has gone
/// quiet ([`AgentLive::is_recent`] false, issue #637) still gives its
/// last known figures, just no longer flagged `live`. `tokens_sent`/
/// `tokens_received` stay `None`, never `0`, for a figure neither
/// source has ever reported (Claude Code's own `tokens_received:
/// null` mid-turn); every caller that sums or shares this across
/// steps reads a missing figure as `0` (`.unwrap_or(0)`), the same
/// way a `None` already behaves everywhere else in this module.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct StepTokensSoFar {
    pub tokens_sent: Option<u64>,
    pub tokens_received: Option<u64>,
    /// Whether these are still a running figure, as opposed to a
    /// finished step's exact total or a stale leftover's last known
    /// one -- a front end draws only this case faint/`≈`.
    pub live: bool,
    /// Issue #627/#780's cached input: a finished node's own
    /// `meta.tokens_cached_in`, or a running agent session's own
    /// `meta.live.tokens_cached_in` -- `None` with nothing reported
    /// yet (a running prompt's own live estimate never carries one
    /// at all).
    pub tokens_cached_in: Option<u64>,
}

impl StepTokensSoFar {
    /// `None` with nothing known yet at all (a step ahead, or a
    /// running step neither live source has anything for), else the
    /// sum of whichever figures are known, a missing one treated as
    /// `0` -- the same total a finished step's own `sent + received`
    /// already is.
    pub fn total(&self) -> Option<u64> {
        match (self.tokens_sent, self.tokens_received) {
            (None, None) => None,
            (sent, received) => Some(sent.unwrap_or(0) + received.unwrap_or(0)),
        }
    }
}

/// [`StepTokensSoFar`] for `path` -- `node`'s own finished totals, or
/// else whichever live source (an agent's `meta.live`, a prompt's own
/// live record, or an events-only `progress` line) actually has
/// something for it. `node` and `path` must name the same step; `path`
/// alone carries the events-only fallback [`prompt_live_figures`]
/// needs, since a step known only from `--events` (DESIGN.md §1.4) has
/// no `node` at all yet.
pub fn step_tokens_so_far(
    node: Option<&NodeMeta>,
    path: &str,
    model: &RunModel,
    now: &str,
) -> StepTokensSoFar {
    if let Some(node) = node {
        if node.completed_at.is_some() {
            // Issue #872: a tool's or container's own tokens are
            // always absent by design (DESIGN.md §1.2), so `0` there
            // is a real reading, not a missing one -- only a prompt
            // or reflector can have an adapter that simply never
            // wrote its counts at all.
            let (tokens_sent, tokens_received) = if is_prompt_node(node.meta) {
                node_tokens_if_reported(node.meta)
            } else {
                let (sent, received) = node_tokens(node.meta);
                (Some(sent), Some(received))
            };
            return StepTokensSoFar {
                tokens_sent,
                tokens_received,
                live: false,
                tokens_cached_in: node_cached_tokens(node.meta).0,
            };
        }
        if let Some(agent_live) = &node.live {
            return StepTokensSoFar {
                tokens_sent: agent_live.tokens_sent,
                tokens_received: agent_live.tokens_received,
                live: agent_live.is_recent(now),
                tokens_cached_in: agent_live.tokens_cached_in,
            };
        }
    }
    if let Some(live) = prompt_live_figures(node, path, model, now) {
        let sent = live.tokens_sent_or_estimate();
        let received = live.tokens_received_or_estimate();
        return StepTokensSoFar {
            tokens_sent: sent.map(|(n, _)| n),
            tokens_received: received.map(|(n, _)| n),
            live: sent.is_some() || received.is_some(),
            tokens_cached_in: None,
        };
    }
    StepTokensSoFar::default()
}

/// One effect node's `{value, meta}` shape, flattened to its dotted
/// state path (DESIGN.md §1.2-§1.3). `value` and `meta` borrow from
/// the state it was flattened from rather than copying it: a tool's
/// `stdout` or a prompt can be megabytes (issue #865).
#[derive(Debug, Clone)]
pub struct NodeMeta<'a> {
    pub created_at: Option<String>,
    pub completed_at: Option<String>,
    pub error: Option<String>,
    /// A named `if`'s `meta.branch` (`"then"`/`"else"`).
    pub branch: Option<String>,
    pub progress_done: Option<u64>,
    pub progress_total: Option<u64>,
    pub progress_eta_s: Option<f64>,
    /// `meta.live` (`docs/plugins/agent.md`'s "Live progress while the
    /// session runs"), parsed once here so every reader (the overview's
    /// now pane, Flow's selected pane)
    /// shares one parse instead of re-reading the raw `Value` each
    /// time. `None`
    /// for every node that isn't a currently- or recently-live agent
    /// session, including one that finished normally (`meta.live` is
    /// removed once the attempt ends, success or failure, except when
    /// the run itself was interrupted).
    pub live: Option<AgentLive>,
    /// `meta.live` again, read as a streamed prompt's own live record
    /// instead (issue #675) -- mutually exclusive with `live` above:
    /// a given `meta.live` object parses as at most one of the two,
    /// told apart by its own `adapter` key.
    pub prompt_live: Option<PromptLive>,
    /// `meta.live` once more, read as a running subprocess tool's own
    /// live output instead (issue #741) -- mutually exclusive with
    /// both `live` and `prompt_live` above, told apart by its own
    /// `stdout_tail` key.
    pub tool_live: Option<ToolLive>,
    pub value: &'a Value,
    pub meta: &'a Value,
}

impl<'a> NodeMeta<'a> {
    fn from_object(value: &'a Value, meta: &'a Value) -> Self {
        NodeMeta {
            created_at: meta
                .get("created_at")
                .and_then(Value::as_str)
                .map(str::to_string),
            completed_at: meta
                .get("completed_at")
                .and_then(Value::as_str)
                .map(str::to_string),
            error: meta
                .get("error")
                .and_then(Value::as_str)
                .map(str::to_string),
            branch: meta
                .get("branch")
                .and_then(Value::as_str)
                .map(str::to_string),
            progress_done: meta.pointer("/progress/done").and_then(Value::as_u64),
            progress_total: meta.pointer("/progress/total").and_then(Value::as_u64),
            progress_eta_s: meta.pointer("/progress/eta_s").and_then(Value::as_f64),
            live: meta.get("live").and_then(AgentLive::from_value),
            prompt_live: meta.get("live").and_then(PromptLive::from_value),
            tool_live: meta.get("live").and_then(ToolLive::from_value),
            value,
            meta,
        }
    }

    pub fn is_running(&self) -> bool {
        self.completed_at.is_none()
    }

    pub fn is_ok(&self) -> bool {
        self.completed_at.is_some() && self.error.is_none()
    }

    /// This node's own `meta.mode == "each"` -- the fallback
    /// `loop_is_each` call sites need for a loop the plan has no
    /// entry for at all: `PlanTree::empty()` (`osi watch`/attach with
    /// no `--plan`), or an `each` loop inside a `use: inline` child,
    /// which the plan never grafts either way. Both engines write
    /// `meta.mode` on every loop node regardless of plan coverage.
    pub fn is_each_loop(&self) -> bool {
        self.meta.get("mode").and_then(Value::as_str) == Some("each")
    }
}

/// Walks a live-state (or final `--out`) snapshot's `prime` subtree,
/// returning every `{value, meta}` node keyed by its dotted state path
/// (DESIGN.md §1.3). `last` (a `$ref` alias to `iter_N`, §2.3) is
/// skipped — osi always resolves the real `iter_N` node instead.
pub fn flatten_state(state: &Value) -> BTreeMap<String, NodeMeta<'_>> {
    let mut out = BTreeMap::new();
    if let Some(prime) = state.get("prime") {
        walk(prime, "prime", &mut out);
    }
    out
}

fn walk<'a>(node: &'a Value, path: &str, out: &mut BTreeMap<String, NodeMeta<'a>>) {
    let Some(obj) = node.as_object() else {
        return;
    };
    if let (Some(value), Some(meta)) = (obj.get("value"), obj.get("meta")) {
        out.insert(path.to_string(), NodeMeta::from_object(value, meta));
    }
    for (key, child) in obj {
        if key == "value" || key == "meta" {
            continue;
        }
        // `last: {"$ref": "iter_N"}` is an alias (DESIGN.md §2.3):
        // skip it so osi always resolves the real `iter_N` node
        // instead — but only this exact shape. A real effect
        // genuinely named `last` (nothing stops an author writing
        // one) is an ordinary object with its own `value`/`meta`, not
        // `{"$ref": ...}`, and must still be walked.
        if key == "last" && is_ref_alias(child) {
            continue;
        }
        let child_path = format!("{path}.{key}");
        walk(child, &child_path, out);
    }
}

fn is_ref_alias(value: &Value) -> bool {
    value
        .as_object()
        .is_some_and(|obj| obj.len() == 1 && obj.contains_key("$ref"))
}

/// The id of the run that wrote *state*. Its top-level `_run_id` is another
/// one in a run that goes on in an earlier one: that run's.
pub fn run_id(state: &Value) -> Option<&str> {
    state.pointer("/runtime/last_run/run_id")?.as_str()
}

/// `runtime.last_run.completed_at` is set — the run has ended, whether
/// cleanly or not (DESIGN.md §2.1 rule 7).
pub fn run_ended(state: &Value) -> bool {
    state
        .pointer("/runtime/last_run/completed_at")
        .is_some_and(|v| !v.is_null())
}

/// `prime.meta.error == null` (DESIGN.md §2.1 rule 7).
///
/// Requires the key to be explicitly present and `null`, not merely
/// absent: a run that failed *before* ever creating a `prime`
/// node at all (a document invalid enough that nothing ran) still
/// gets `runtime.last_run.completed_at` set in its final write, with
/// no `prime` key whatsoever — `/prime/meta/error` then fails to
/// resolve, and treating a missing pointer the same as an explicit
/// `null` printed `■ run ok` right before the engine's own nonzero
/// exit code. A nonzero exit is never "ok".
pub fn run_ok(state: &Value) -> bool {
    state
        .pointer("/prime/meta/error")
        .is_some_and(Value::is_null)
}

pub fn run_error(state: &Value) -> Option<String> {
    state
        .pointer("/prime/meta/error")
        .and_then(Value::as_str)
        .map(str::to_string)
}

/// Rule 7's first bullet, shared by `run_status` (the TUI header) and
/// `Differ::finish` (the plain `--log` summary and `osi watch`'s own):
/// how an **ended** run's `prime.meta.error` reads, so the two
/// surfaces can never label the very same ended run differently.
/// `state` must already satisfy `run_ended`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EndedOutcome {
    Ok,
    Cancelled,
    Failed,
}

pub fn ended_outcome(state: &Value) -> EndedOutcome {
    if run_ok(state) {
        return EndedOutcome::Ok;
    }
    match run_error(state) {
        Some(error) if error.starts_with("Interrupted") => EndedOutcome::Cancelled,
        _ => EndedOutcome::Failed,
    }
}

pub fn run_totals(state: &Value) -> Option<Value> {
    state.pointer("/runtime/last_run/totals").cloned()
}

/// `osi watch`'s own document name (issue #626): the watched run's
/// own `runtime.last_run.orchestration_path`, once a live-state
/// write has it -- `osi watch` otherwise has no document of its own
/// to name the header with at all, only the directory or file it was
/// pointed at.
pub fn orchestration_path(state: &Value) -> Option<&str> {
    state
        .pointer("/runtime/last_run/orchestration_path")
        .and_then(Value::as_str)
}

/// The token rule (DESIGN.md §6.3, issue #527): one node's own
/// `tokens_sent`/`tokens_received`, read from the `_total` field when
/// it is present and falling back to the plain one otherwise. Both
/// `cof` (`cli/runtime_shim.py`'s `_run_totals`/`_RunTotals.record`)
/// and electricity (`electricity/src/lib.rs`'s `RunTotals::record`)
/// build `runtime.last_run.totals` from exactly this pair, confirmed
/// by running each with the scripted adapter and a retried prompt
/// (electricity/docs/spec, `_total` present and equal to the plain
/// field there since a failed scripted attempt never carries tokens
/// of its own) — so every surface that reports tokens (the header,
/// the token bar, the state pane, the treemap) must read them the
/// same way, or a retried prompt would make them disagree. A
/// container's own `tokens_sent`/`tokens_received` are always `null`
/// (DESIGN.md §1.2), so this is zero for every non-leaf node without
/// any special-casing.
pub fn node_tokens(meta: &Value) -> (u64, u64) {
    let sent = meta
        .get("tokens_sent_total")
        .and_then(Value::as_u64)
        .or_else(|| meta.get("tokens_sent").and_then(Value::as_u64))
        .unwrap_or(0);
    let received = meta
        .get("tokens_received_total")
        .and_then(Value::as_u64)
        .or_else(|| meta.get("tokens_received").and_then(Value::as_u64))
        .unwrap_or(0);
    (sent, received)
}

/// A prompt's or reflector's own `tokens_sent`/`tokens_received`
/// (issue #872), `None` for whichever side the adapter never
/// actually wrote at all -- unlike [`node_tokens`], which defaults
/// either to `0` (right for a tool or container, which has no
/// tokens to report in the first place, DESIGN.md §1.2), a finished
/// prompt's own missing figure means the adapter simply never wrote
/// it, not that it sent or received nothing: a front end must tell
/// the two apart the same way it already does for
/// [`node_cached_tokens`].
pub fn node_tokens_if_reported(meta: &Value) -> (Option<u64>, Option<u64>) {
    let sent = meta
        .get("tokens_sent_total")
        .and_then(Value::as_u64)
        .or_else(|| meta.get("tokens_sent").and_then(Value::as_u64));
    let received = meta
        .get("tokens_received_total")
        .and_then(Value::as_u64)
        .or_else(|| meta.get("tokens_received").and_then(Value::as_u64));
    (sent, received)
}

/// One node's own cached input (issue #627): `meta.tokens_cached_in`
/// (input read from the provider's cache) and `meta.tokens_cache_
/// write` (input written to it), each `None` exactly when the
/// provider never reported it -- never a false `Some(0)` the way
/// [`node_tokens`] reads an absent `tokens_sent`/`tokens_received`,
/// since "the provider didn't say" and "the provider said zero" are
/// different facts a front end must tell apart before it can show a
/// cached parenthetical only where one was actually reported. Both
/// are already part of `tokens_sent` (the adapters fold cache reads
/// and writes into it), so a caller must never add either on top of
/// `node_tokens`'s own sent figure.
pub fn node_cached_tokens(meta: &Value) -> (Option<u64>, Option<u64>) {
    (
        meta.get("tokens_cached_in").and_then(Value::as_u64),
        meta.get("tokens_cache_write").and_then(Value::as_u64),
    )
}

/// Every entry at `path` itself or under it, `path.*`— the same set
/// a naive `flat.iter().filter(|(p, _)| p == path || p.starts_with(
/// &prefix))` scan would find, but in `O(log n + matches)` instead of
/// `O(n)`: this codebase's own path alphabet (effect names are ASCII
/// letters/digits/underscore, loop passes are `iter_N`) never puts a
/// character before `.` (0x2E) right after a complete segment, so in
/// a `BTreeMap`'s sorted order every match is contiguous, starting
/// exactly at `path` itself — nothing under a *different* child can
/// ever sort between two of `path`'s own descendants, and nothing
/// outside `path`'s subtree can sort between `path` and its first
/// child. Issue #527's own redraw-cost acceptance ("measure a
/// 2,000-node state") is what this exists for: called once per row,
/// the naive scan above is quadratic in the state's own size.
pub fn subtree_entries<'a, V>(
    path: &str,
    map: &'a BTreeMap<String, V>,
) -> impl Iterator<Item = (&'a String, &'a V)> {
    let prefix = format!("{path}.");
    map.range(path.to_string()..)
        .take_while(move |(p, _)| p.as_str() == path || p.starts_with(prefix.as_str()))
}

/// [`node_tokens`], summed over `path` and every one of its
/// descendants (DESIGN.md §6.3's state pane and treemap: "a container
/// ... shows the sum over its subtree"). For a leaf with no
/// descendants this is just its own `node_tokens`; a container's own
/// entry contributes nothing (its tokens are always `null`), so the
/// sum is exactly its children's.
pub fn subtree_tokens(path: &str, flat: &BTreeMap<String, NodeMeta>) -> (u64, u64) {
    subtree_entries(path, flat).fold((0u64, 0u64), |(sent, received), (_, node)| {
        let (s, r) = node_tokens(node.meta);
        (sent + s, received + r)
    })
}

/// [`node_cached_tokens`]'s own cached-in figure, summed over `path`
/// and every one of its descendants (issue #627/#780) -- `None`
/// exactly when nothing in the subtree ever reported one, the same
/// "absent, not a false zero" rule `node_cached_tokens` itself
/// follows.
pub fn subtree_cached_tokens(path: &str, flat: &BTreeMap<String, NodeMeta>) -> Option<u64> {
    let mut any = false;
    let mut total = 0u64;
    for (_, node) in subtree_entries(path, flat) {
        if let Some(n) = node_cached_tokens(node.meta).0 {
            any = true;
            total += n;
        }
    }
    any.then_some(total)
}

/// When the first step of `path`'s own subtree started, and when the
/// last of them ended (issue #944) -- for a loop pass, whose own node carries no
/// times. `None` when none of them has finished.
pub fn subtree_span<'a>(
    path: &str,
    flat: &'a BTreeMap<String, NodeMeta>,
) -> Option<(&'a str, &'a str)> {
    let at = |ts: &'a Option<String>| {
        let ts = ts.as_deref()?;
        Some((chrono::DateTime::parse_from_rfc3339(ts).ok()?, ts))
    };
    let first_start = subtree_entries(path, flat)
        .filter_map(|(_, node)| at(&node.created_at))
        .min()?;
    let last_end = subtree_entries(path, flat)
        .filter_map(|(_, node)| at(&node.completed_at))
        .max()?;
    // A step skipped ahead of the first one to start has an end and no
    // start; alone it measures nothing.
    (last_end.0 >= first_start.0).then_some((first_start.1, last_end.1))
}

/// The token bar's "what's in flight" line (DESIGN.md §6.3, issues
/// #527 and #587): a prompt node counts as running from the fields
/// every `runtime.state.prompt_sent` mode keeps, not from `meta.
/// prompt_sent` itself, which is `null` under `sha256` — its own
/// `created_at`/`completed_at`, `meta.adapter` and `meta.model` (set
/// together, before the call), `meta.prompt_chars` (recorded in every
/// mode since #577) or a non-empty `meta.prompt_sent` (state a build
/// before #577 wrote), and that it isn't still queued behind a
/// concurrency slot. A node that merely exists with `completed_at:
/// null` can be a tool, or a prompt that hasn't reached the adapter
/// call yet; a model-mode `if`/loop condition sets `adapter`/`model`
/// too but never either of those, so it is never counted here.
pub fn is_running_prompt(node: &NodeMeta) -> bool {
    node.created_at.is_some()
        && node.completed_at.is_none()
        && node.meta.get("adapter").and_then(Value::as_str).is_some()
        && node.meta.get("model").and_then(Value::as_str).is_some()
        && has_prompt_chars_or_sent_text(node.meta)
        && node.meta.get("waiting_for").is_none_or(|v| v.is_null())
}

/// Whether `meta` carries `prompt_chars` (recorded under every mode
/// since #577) or, for state a cof build before #577 wrote, a
/// non-empty `prompt_sent` text (`null` under `sha256`, but the
/// actual prompt under `full`/`head`) -- the one other place #577's
/// own count could be missing from a real prompt node.
fn has_prompt_chars_or_sent_text(meta: &Value) -> bool {
    meta.get("prompt_chars").is_some_and(|v| !v.is_null())
        || meta
            .get("prompt_sent")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.is_empty())
}

/// The estimated input for one running prompt (DESIGN.md §6.3, #587):
/// `ceil(chars / 4)`, over `meta.prompt_chars` when the run recorded
/// it (every mode), else over the text actually kept in `meta.
/// prompt_sent` (older state with no `prompt_chars` at all).
pub fn estimated_prompt_tokens(chars: u64) -> u64 {
    chars.div_ceil(4)
}

/// The character count to estimate a running prompt's input from
/// (#587): `meta.prompt_chars` when present, else the length of
/// whatever `meta.prompt_sent` text is actually recorded. `None` when
/// neither is available (nothing to estimate from at all).
pub fn prompt_chars_for_estimate(meta: &Value) -> Option<u64> {
    meta.get("prompt_chars")
        .and_then(Value::as_u64)
        .or_else(|| {
            meta.get("prompt_sent")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(|s| s.chars().count() as u64)
        })
}

/// The text to show for a prompt node's sent text, or a placeholder
/// when the run's `runtime.state.prompt_sent` setting (#577) didn't
/// keep it (#587): `not recorded (N characters, sha256 <first 12
/// hex>)`. A `head:<N>` text is already recorded, marker included, so
/// it is returned as is, same as `full`. `None` when this node is not
/// a prompt effect at all (no `prompt_chars` recorded).
pub fn prompt_sent_or_placeholder(meta: &Value) -> Option<String> {
    if let Some(text) = meta.get("prompt_sent").and_then(Value::as_str) {
        return Some(text.to_string());
    }
    let chars = meta.get("prompt_chars").and_then(Value::as_u64)?;
    let sha256 = meta
        .get("prompt_sent_sha256")
        .and_then(Value::as_str)
        .unwrap_or("");
    let sha256_prefix = &sha256[..sha256.len().min(12)];
    Some(format!(
        "not recorded ({chars} characters, sha256 {sha256_prefix})"
    ))
}

/// Whether `meta` belongs to a prompt effect at all (#587),
/// regardless of `runtime.state.prompt_sent`'s mode: `meta.
/// prompt_chars` is recorded under every mode since #577, and a
/// non-empty `meta.prompt_sent` (state a build before #577 wrote)
/// otherwise -- only ever set by a prompt effect (a model-mode
/// `if`/loop condition sets `adapter`/`model` but never either of
/// these).
pub fn is_prompt_node(meta: &Value) -> bool {
    has_prompt_chars_or_sent_text(meta)
}

/// Why a plan node was skipped (DESIGN.md §2.2). `Unknown` covers every
/// node osi infers as skipped without a more specific reason (e.g. one
/// matched by several candidate plan ops with conflicting reasons).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkipReason {
    UntakenBranch,
    NotReached,
    CancelledSibling,
    Disabled,
    ZeroPasses,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusKind {
    Pending,
    Running,
    /// No node yet, but the enclosing chain-flow container is active
    /// and every earlier plan sibling is already complete (DESIGN.md
    /// §2.1 rule 1): the node may simply not have been written yet.
    LikelyRunning,
    /// A tree container's unfinished children: running or queued,
    /// indistinguishable from state alone (DESIGN.md §2.1 rule 4).
    RunningOrQueued,
    /// It waits for a person's answer, or is around steps that do and
    /// nothing else in it runs.
    Asks,
    Done,
    Failed,
    FailedHandled,
    Skipped,
    Cancelled,
    Aborted,
}

impl StatusKind {
    /// A step that hasn't ended, in a run that hasn't either.
    pub fn may_be_running(self) -> bool {
        self.may_be_working() || self == StatusKind::Asks
    }

    /// [`Self::may_be_running`], and it doesn't wait for a person.
    pub fn may_be_working(self) -> bool {
        matches!(
            self,
            StatusKind::Running | StatusKind::LikelyRunning | StatusKind::RunningOrQueued
        )
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct RowStatus {
    pub kind: StatusKind,
    pub skip_reason: Option<SkipReason>,
    /// A tool node whose `created_at` moved forward while still running
    /// (DESIGN.md §2.1 rule 6). Prompts carry no such signal from state
    /// alone.
    pub retrying: bool,
}

impl RowStatus {
    fn new(kind: StatusKind) -> Self {
        RowStatus {
            kind,
            skip_reason: None,
            retrying: false,
        }
    }

    fn skipped(reason: SkipReason) -> Self {
        RowStatus {
            kind: StatusKind::Skipped,
            skip_reason: Some(reason),
            retrying: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunStatus {
    Running,
    /// A question to a person is open, and nothing else runs.
    Waits,
    /// It isn't there any more, and goes on with an answer.
    Paused,
    Ok,
    Failed,
    Cancelled,
    Aborted,
}

impl RunStatus {
    pub fn is_going(self) -> bool {
        matches!(
            self,
            RunStatus::Running | RunStatus::Waits | RunStatus::Paused
        )
    }
}

/// Whether the engine process is still alive, and if not, how it ended
/// — inputs `RunModel` needs that don't come from a snapshot (DESIGN.md
/// §2.1 rules 2 and 7).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProcessState {
    Running,
    /// It ended while a question was open, and the run can go on: what it was doing begins
    /// again then.
    Paused,
    /// The process exited.
    Exited {
        /// `prime.meta.error` starting with `"Interrupted"` — colours a
        /// still-open *row* cancelled vs aborted (rule 2). Not used for
        /// the run-wide status (`run_status`, rule 7): an ended run's
        /// own cancelled/failed split there comes from the state alone
        /// (`ended_outcome`), and an unended run has no single node to
        /// read this from at all.
        interrupted: bool,
        /// Rule 7's "no ended state" branch: a positive sign that this
        /// run specifically *failed*, not merely stopped — a real
        /// process exit code of exactly 1 for `osi run`/the TUI (what
        /// `cof` exits with for a pre-execution validation failure,
        /// DESIGN.md §4.1), or, for `osi watch` (which owns no process
        /// to read an exit code from), `--events`' own
        /// `run_end.ok == false`.
        likely_failed: bool,
        /// Whatever `failure_reason_fallback` already finds for this
        /// run: a `run_end` event's own error, or cof's pre-execution
        /// stdout JSON. Required alongside `likely_failed` — a stray
        /// leftover stderr line is not a failure reason on its own.
        has_failure_reason: bool,
        /// The time `osi run` itself saw the engine process exit --
        /// `None` for `osi watch`, which owns no process to observe,
        /// and for a caller with nothing useful to put here. The
        /// header's own elapsed time falls back to this, ahead of
        /// scanning state and events for a latest instant, once a
        /// run has ended with neither a `run_end` timestamp nor
        /// `prime.meta.completed_at` of its own.
        exited_at: Option<String>,
    },
}

impl ProcessState {
    /// `Exited` with no run-wide-failure information at all, for a
    /// caller that only needs the per-row `interrupted` colouring
    /// (rule 2), not `run_status` (rule 7).
    pub fn exited(interrupted: bool) -> Self {
        ProcessState::Exited {
            interrupted,
            likely_failed: false,
            has_failure_reason: false,
            exited_at: None,
        }
    }

    /// [`ProcessState::Exited`]'s own `exited_at`, when this is that
    /// variant and it has one.
    pub fn exited_at(&self) -> Option<&str> {
        match self {
            ProcessState::Exited { exited_at, .. } => exited_at.as_deref(),
            ProcessState::Running | ProcessState::Paused => None,
        }
    }
}

/// A tree container's own `dispatch` event (DESIGN.md §2.1 rule 4):
/// `branches` is the true total, `concurrency` the running ceiling when
/// the stream carries it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DispatchInfo {
    pub branches: u64,
    pub concurrency: Option<u64>,
}

/// What `--events` says about one path, exact rather than inferred
/// (DESIGN.md §2.1's "With events (exact)" table) — `RunModel::observe`
/// overrides its own state-only estimate for a path wherever this
/// has an answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EventOutcome {
    /// A `start` is open, with no matching `end` yet and no `run_end`
    /// interruption to cancel it.
    Open,
    Done,
    Failed(Option<String>),
    /// A `start` was still open when an interrupted `run_end` arrived
    /// (DESIGN.md §2.1 rule "a start is still open when run_end
    /// arrives with an interruption").
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum EventEnd {
    Ok,
    Err(Option<String>),
}

/// By how many rows the list has, and whether there is a plan.
type LastFinishedByRows = HashMap<(usize, bool), Option<SignalLastFinished>>;

/// A number no earlier call in this process returned.
pub(crate) fn next_id() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

/// What the state last observed says of one step of the run's own level.
#[derive(Debug, Default, PartialEq)]
struct PhaseNode {
    created_at: Option<String>,
    ended: bool,
    /// Finished in the run a resumed one started from (issue #936).
    reused: bool,
    /// The earliest `created_at` under it, while it has none itself.
    first_below: Option<String>,
}

/// A resumed run's saved node (issue #936), created ahead of
/// `run_start`, says when no unfinished phase started.
fn phase_nodes(
    flat: &BTreeMap<String, NodeMeta>,
    run_start: Option<chrono::DateTime<chrono::FixedOffset>>,
) -> BTreeMap<String, PhaseNode> {
    let started_in_run = |node: &NodeMeta| {
        let created = node
            .created_at
            .as_deref()
            .and_then(crate::diff::parse_instant);
        created.is_none_or(|created| run_start.is_none_or(|start| created >= start))
    };
    let mut phases: BTreeMap<String, PhaseNode> = BTreeMap::new();
    for (path, node) in flat {
        let Some(relative) = path.strip_prefix("prime.") else {
            continue;
        };
        let Some((name, _)) = relative.split_once('.') else {
            let ended = node.completed_at.is_some();
            let phase = PhaseNode {
                created_at: node
                    .created_at
                    .clone()
                    .filter(|_| ended || started_in_run(node)),
                ended,
                reused: ended && !started_in_run(node),
                first_below: None,
            };
            phases.insert(relative.to_string(), phase);
            continue;
        };
        // A path sorts before every path under it.
        if !phases.contains_key(name) {
            phases.insert(name.to_string(), PhaseNode::default());
        }
        let phase = phases.get_mut(name).expect("inserted above");
        if phase.created_at.is_some() || !started_in_run(node) {
            continue;
        }
        if let Some(ts) = &node.created_at {
            let earlier = phase.first_below.as_deref().is_none_or(|first| {
                crate::diff::parse_instant(ts) < crate::diff::parse_instant(first)
            });
            if earlier {
                phase.first_below = Some(ts.clone());
            }
        }
    }
    phases
}

/// Tracks per-path status across a run's observations, from state alone
/// (DESIGN.md §2.1's "From state alone (best effort)" rules) plus
/// whatever `--events` has arrived (#419): a stream from a `cof`
/// without `--events` simply never calls `observe_event`, so every
/// status still comes from `observe`'s own state-only rules.
pub struct RunModel {
    /// [`Self::id`].
    id: u64,
    /// [`Self::revision`].
    revision: u64,
    phase_nodes: BTreeMap<String, PhaseNode>,
    /// Whether `phase_nodes` is still to be read from the state the
    /// next [`Self::observe`] gets.
    phase_nodes_due: bool,
    last_created_at: BTreeMap<String, String>,
    /// A path's own `created_at` the last time it was seen not running
    /// with an error set -- a later running sighting with the *same*
    /// `created_at` is this pass retrying (#421: created_at no longer
    /// moves between a pass's own attempts, so `last_created_at`
    /// changing while running can no longer catch this).
    last_failed_created_at: BTreeMap<String, String>,
    dispatch: BTreeMap<String, DispatchInfo>,
    /// Open `start`s with an `id` (DESIGN.md §3: unique per effect
    /// *instance*), keyed by that id so an `end` with the same id pairs
    /// up even when several instances share one unnamed path.
    open_by_id: BTreeMap<i64, String>,
    /// Open `start`s with no `id` at all, counted per path rather than
    /// identified individually — still enough to know a path has *some*
    /// open instance.
    open_unid: BTreeMap<String, u32>,
    ended: BTreeMap<String, EventEnd>,
    /// A path's own latest `start` `ts`: a row events alone confirm
    /// `Running`, with no state node yet to read `created_at` from,
    /// still needs a start instant to measure its own elapsed time
    /// from.
    started_at: BTreeMap<String, String>,
    /// A path's own latest `end` `ms`: lets a row events alone
    /// confirm finished -- before state has caught up with a node
    /// for it at all -- carry a real duration, so it can fold into
    /// quick steps by the same under-a-second rule as any other row.
    ended_ms: BTreeMap<String, Option<u64>>,
    /// What each named `if` said it took since its own `start`: its
    /// first `decision` line, for an unnamed `if` inside it writes its
    /// decisions under the same path.
    took: BTreeMap<String, Took>,
    cancelled_by_run_end: BTreeSet<String>,
    run_start: Option<(String, Option<i32>)>,
    /// `run_start`'s own `ts` (DESIGN.md §3's format table) -- the
    /// run's own start, when `--events` carried one (issue #613's "one
    /// clock": header elapsed is measured from this, not from when
    /// osi itself started).
    run_start_ts: Option<String>,
    run_end: Option<(bool, Option<String>, Option<String>)>,
    /// `run_end`'s own `ts` -- the run's own end, when `--events`
    /// carried one.
    run_end_ts: Option<String>,
    /// The latest `ts` seen on any `start` or `end` event -- a run
    /// with no `run_end` and no `prime.meta.completed_at` of its own
    /// (an abort) still has this to end its elapsed time at, as long
    /// as something ever started or finished.
    latest_event_ts: Option<String>,
    /// Every `end` event seen so far, counted once each regardless of
    /// path (issue #857): the exact count the engine's own
    /// `effects_run` counts, a container's own line included, so the
    /// Totals row's effects counter can read it directly rather than
    /// walking state, which a step that starts and ends between two
    /// reads never shows up in at all.
    effects_ended: u64,
    /// [`Self::has_saved_nodes`]'s own answer, set by `observe`.
    has_saved_nodes: bool,
    /// The run's start, when it has saved nodes.
    resumed_at: Option<chrono::DateTime<chrono::FixedOffset>>,
    /// The saved nodes the last state holds that this run has yet to
    /// run again ([`Self::flatten_run_state`]), set by `observe`.
    waiting_saved_nodes: BTreeSet<String>,
    /// The instant elapsed time froze at, the first time a run was
    /// seen as not running with no other known instant to end at
    /// all -- set once, by [`RunModel::freeze_end_ts`], and never
    /// moved again, so elapsed stops right there instead of ticking
    /// on to `now` on every later rebuild.
    frozen_end_ts: Option<String>,
    /// The latest report seen on any path at all (#610's header
    /// status line): once this is set, the header shows it in place
    /// of the run id, for the rest of the run.
    latest_report: Option<ReportSighting>,
    /// The latest report seen for each path (#610's details pane: "a
    /// named report's data comes from the latest report event for
    /// that path"). Keyed by the report's own path, which an unnamed
    /// report shares with its enclosing container -- the latest
    /// sighting at that path is still the right one to show if a
    /// caller ever looks it up by it.
    reports_by_path: BTreeMap<String, ReportSighting>,
    /// Every path a report event has ever named (#610's "no plan"
    /// fallback): `osi watch` and a `use: inline:` child have
    /// no compiled plan to resolve a report's own path from, so
    /// filtering a report's state node out of the tree falls back to
    /// this set instead of `PlanTree::is_report_path`.
    report_event_paths: BTreeSet<String>,
    /// The questions that the events tell of, in their order.
    asked_by_events: Vec<Asked>,
    /// Those that a state had, by their id: what counts without events.
    asked_in_state: BTreeMap<String, Asked>,
    /// [`Self::asked_and_worked`], set by `observe`.
    asked_and_worked: AskedAndWorked,
    /// The path of the latest `start` line.
    last_started: Option<String>,
    /// What `if`s took and what was warned of. An event's path without
    /// a name is its container's, which several share: `reports_by_path`
    /// has only the latest of them.
    sightings: Sightings,
    /// Goes up with every event and every new state, so what is worked
    /// out from them ([`Self::hangers`]) can be kept in between.
    changes: u64,
    /// What hangs from each phase of the level the Flow last showed.
    pub(crate) hangers: std::cell::RefCell<Option<crate::hangers::KeptHangers>>,
    /// `run_start`'s own `engine` field (issue #649's history record),
    /// when `--events` carried one -- both engines always write it,
    /// but a stream from an older build might not.
    run_start_engine: Option<String>,
    /// `run_start`'s own `config` field (issue #697), when the engine
    /// writes one -- neither engine does yet.
    run_start_config: Option<String>,
    /// `run_start`'s own `label` field (issue #752), cleaned here
    /// (the one point a `label` read off `--events` is ever
    /// cleaned, since a stream can be written by anything, not only
    /// an engine that already cleaned it) -- `None` with no label on
    /// the line at all, or one that cleans away to nothing.
    run_start_label: Option<String>,
    /// `osi <doc> --label TEXT`'s own cleaned value (issue #752), set
    /// once by the caller that actually launched this run -- the
    /// header's own fallback below `run_start_label` and the state
    /// file's `runtime.last_run.label`, so a labelled run shows its
    /// label from its very first frame, before `run_start` has even
    /// arrived. `None` for every caller with nothing of its own to
    /// fall back to (`osi watch`, which never launches anything, and
    /// every test fixture that never calls [`RunModel::set_label_hint`]).
    label_hint: Option<String>,
    /// `Event::Start`'s own `ts`, by `id` -- `started_at` alone keeps
    /// only the latest start *per path*, which can't tell two
    /// concurrently open ids at the same (unnamed-loop) path apart.
    /// With it, how many passes had started at its path.
    start_by_id: BTreeMap<i64, (String, u64)>,
    /// How many passes started after the first one, for each path a
    /// step ran at again.
    passes_again: BTreeMap<String, u64>,
    /// Every concrete path that has had at least one id-paired
    /// `start` observed via events -- `observe`'s own state-based
    /// interval capture (`push_state_interval`) never pushes a new
    /// `StepInterval` for a path in this set, since its events-
    /// sourced `end` already covers its timing exactly (or will once
    /// it arrives); it backfills tokens and cost onto that interval
    /// instead (issue #780), the one thing an events-sourced interval
    /// never carries of its own. Marked at `start`, not at `end`, so
    /// a redraw that observes the node already finished in state
    /// before the matching `end` line has been read still treats it
    /// as events-covered, rather than logging the same pass from
    /// both sources.
    paths_with_id_events: BTreeSet<String>,
    /// One entry per effect instance that has run to completion,
    /// however it was observed (issue #649's history record: "a
    /// bounded log of intervals, keyed by event id"). Deduplicated so
    /// a redraw that re-observes the same finished state twice (the
    /// TUI calls `observe` on every tick) never pushes the same pass
    /// in again -- `recorded_state_intervals` for the state-sourced
    /// half, `id` uniqueness for the events-sourced half.
    step_intervals: Vec<StepInterval>,
    /// [`Self::backfilled_intervals`].
    backfilled_intervals: Vec<usize>,
    /// Every token ever folded into [`Self::seen_token_totals`] so
    /// far (issue #872) -- updated wherever an interval's own
    /// tokens become known, in [`Self::push_step_interval`] (a
    /// state-sourced interval, or an events-sourced one whose `end`
    /// line already carried them) and in [`Self::push_state_interval`]'s
    /// own backfill branch (an events-sourced interval filled in
    /// later), counted exactly once per interval either way. Kept
    /// apart from folding `step_intervals` itself at read time
    /// because that log is capped at [`MAX_STEP_INTERVALS`] (issue
    /// #649): without a running sum, a run with more passes than
    /// the cap would see Totals stop growing once the log fills,
    /// even though osi has gone on seeing tokens for every pass
    /// since.
    seen_tokens_sent_total: u64,
    /// [`Self::seen_tokens_sent_total`]'s own counterpart for
    /// received tokens.
    seen_tokens_received_total: u64,
    /// What every finished interval cost, kept the same way.
    seen_cost: SeenCost,
    /// `step_intervals` indices, by path, still waiting for
    /// `push_state_interval`'s own backfill (issue #780): pushed
    /// alongside an events-sourced interval with no tokens of its
    /// own, popped once filled -- so the backfill is an O(1) lookup
    /// rather than a linear scan of the whole log on every finished
    /// node, every redraw (issues #649/#650's own per-frame bound).
    /// Never holds a state-sourced interval's own index, since that
    /// kind is never backfilled (it already carries its tokens from
    /// the moment it's pushed).
    unfilled_token_intervals: BTreeMap<String, Vec<usize>>,
    /// A node's own tokens, cost and cached input, captured the
    /// moment state first shows an id-paired path's own pass
    /// finished while its matching `end` line hasn't been read yet
    /// (issue #872) -- keyed by path alone, an unnamed loop's own
    /// reused path included, and paired first in, first out with
    /// the matching `end` line, the same way `unfilled_token_
    /// intervals` pairs a path's unfilled interval with the next
    /// state observation to finish it. A real run's own `start`
    /// event timestamp and state's own `created_at` for the same
    /// pass are never the same string (different precision), so
    /// neither can key this map. Consulted once that line does
    /// arrive, for an engine that writes none of #860's own
    /// token-count fields on it at all: without this, a `use`
    /// parent with `outputs:` that completes (dropping its child
    /// from state) before the child's own `end` line is read loses
    /// the child's figures for good, since `unfilled_token_
    /// intervals`' usual backfill (above) never gets a chance to
    /// run -- the child is already gone from `flat` by the time
    /// that line finally arrives. Bounded the same way `kept_row_
    /// texts` is ([`KEPT_ROW_TEXT_CAP`]), oldest first.
    pending_state_tokens: BTreeMap<String, VecDeque<StateTokenSnapshot>>,
    /// [`Self::pending_state_tokens`]'s own insertion order, oldest
    /// first -- its own eviction queue, same shape as `kept_row_
    /// text_order`, one entry per queued snapshot (a path with two
    /// queued snapshots appears here twice).
    pending_state_tokens_order: VecDeque<String>,
    /// A path's own `created_at` the last time its finished-in-
    /// state tokens were queued into [`Self::pending_state_tokens`]
    /// (issue #872) -- `observe` re-examines every finished node on
    /// every redraw, so without this an unread `end` line lets the
    /// same pass queue a fresh snapshot each time.
    pending_state_tokens_noted: BTreeMap<String, String>,
    /// `step_intervals`'s own highest index for each path (issue
    /// #857) -- [`Self::last_step_interval`]'s own O(1) lookup,
    /// updated at every push, so it never scans the whole log on
    /// every row, every frame.
    last_interval_index: BTreeMap<String, usize>,
    /// For each of `step_intervals`, its place among the passes at its
    /// path.
    places: Vec<PlaceAtPath>,
    /// `step_intervals`'s own highest index for each path, among
    /// only the intervals that carry token figures of their own
    /// (issue #857) -- [`Self::last_seen_tokens`]'s own O(1) lookup.
    /// Updated at push (a state-sourced interval, which always
    /// carries its own tokens already) and at backfill (an events-
    /// sourced interval, which gets them later, `push_state_
    /// interval`'s own issue #780 path) alike, but only when the
    /// newly-known index is higher than whatever is recorded already
    /// -- backfill can land on an older interval than the newest one
    /// already indexed here for the same (possibly reused, unnamed-
    /// loop) path.
    last_interval_with_tokens_index: BTreeMap<String, usize>,
    /// `(path, created_at)` pairs already turned into a
    /// `step_intervals` entry by `observe`'s own state-based capture
    /// -- the dedup key for that half of the log.
    recorded_state_intervals: BTreeSet<(String, String)>,
    /// The passes that ended once [`MAX_STEP_INTERVALS`] entries had
    /// been logged ([`Self::overflowed_passes`]).
    overflowed: BTreeMap<OverflowKey, SummedPasses>,
    /// When the last of those ended at each path.
    overflowed_ends: BTreeMap<String, String>,
    /// How many passes [`RunModel::step_intervals`] has dropped in
    /// total past the cap -- since their own paths are no longer
    /// kept, a caller building a history record folds this whole
    /// count into `(other)` rather than attributing it to any one
    /// step.
    overflowed_total_passes: u64,
    /// [`RunModel::step_interval_offsets`]'s own cache: the run start
    /// it was computed against, and one `(start_s, end_s)` pair per
    /// `step_intervals` entry parsed so far, in the same order --
    /// `step_intervals` only ever grows, so a later call need only
    /// parse the tail that's new since the last one, not run-relative
    /// seconds from four re-parsed RFC 3339 timestamps per interval
    /// on every redraw. A `RefCell`, not a `&mut self` method, since
    /// every caller already holds `&RunModel` alone -- interior to
    /// this cache alone, no observable state of the model itself ever
    /// changes because of it.
    interval_offset_cache: std::cell::RefCell<IntervalOffsetCache>,
    /// [`RunModel::waiting_pass_name`]'s answers, by loop and pass,
    /// until the next state.
    waiting_pass_names: std::cell::RefCell<HashMap<String, HashMap<u64, Option<String>>>>,
    /// [`RunModel::last_finished`]'s answers for the rows last built.
    last_finished: std::cell::RefCell<LastFinishedByRows>,
    /// Whether a state or an event has come since the last
    /// [`RunModel::observe`].
    has_unobserved_change: bool,
    /// What the rows last built were folded by.
    folding: (bool, BTreeSet<String>),
    /// The latest `progress` line seen for each path (issue #675's
    /// events-only attach) -- cleared at the path's next `start`
    /// (a retry, or an unnamed loop's next pass reusing it), so a
    /// stale reading from an earlier attempt never outlives it.
    progress: BTreeMap<String, ProgressSample>,
    /// Issue #861/#864: a step's own `label:` off its `start` line,
    /// by path -- kept after the node itself leaves the state
    /// (a `use` child with `outputs:`), the same rule the kept
    /// figures (#857) already follow. A fresh `start` at the same
    /// path (a retry, or an unnamed loop's own reused path) always
    /// overwrites it, label absent and all.
    start_labels: BTreeMap<String, String>,
    /// Issue #861/#864: a labelled loop's own passes, by the loop's
    /// own path, each keyed by its own pass's `iteration` -- one
    /// entry per pass seen on a `pass` line so far, `None` for a
    /// pass whose own label rendered empty. Keyed by the untrusted
    /// `iteration` the events file carries rather than held in a
    /// `Vec` indexed by it, so a huge or adversarial value costs one
    /// map entry, never an allocation or index sized to it. Never
    /// shrinks, so a pass this read once labelled keeps answering
    /// for it even once the loop (or the whole run) has moved on.
    pass_labels: BTreeMap<String, BTreeMap<u64, Option<String>>>,
    /// A finished step's own row and pane text,
    /// kept alongside its figures (#857) once its node leaves the
    /// state -- bounded far tighter than `step_intervals`, since a
    /// kept reply or prompt is a few hundred characters each rather
    /// than a handful of numbers: only the [`KEPT_ROW_TEXT_CAP`]
    /// most recently finished steps keep theirs; an older one keeps
    /// its figures (unbounded, above) and loses its text again,
    /// same as every step already does once it falls out of here.
    kept_row_texts: BTreeMap<String, KeptRowText>,
    /// [`Self::kept_row_texts`]'s own insertion order, oldest
    /// first -- a path already present moves to the back on a fresh
    /// insert (a retry, or an unnamed loop's reused path), so the
    /// cap always drops the step that finished longest ago, not
    /// whichever happens to sort first by path.
    kept_row_text_order: VecDeque<String>,
    /// Each path's own `completed_at` the last time
    /// [`RunModel::push_state_interval`] took a kept-text snapshot
    /// for it -- its own dedup key, independent of
    /// `recorded_state_intervals`/`paths_with_id_events` (whether
    /// this pass's own *figures* needed state's backfill at all is a
    /// different question from whether its node's own text was ever
    /// captured). A path finishing again (a retry, or an unnamed
    /// loop's reused path) overwrites its own entry, so this and
    /// `kept_row_texts` never fall out of step. Bounded by the
    /// number of distinct paths the run's state has ever shown
    /// finished, same as `last_created_at` -- never by an eviction
    /// of its own, since a path already recorded costs this map
    /// nothing to skip on every later poll that finds it unchanged.
    kept_row_text_recorded: BTreeMap<String, String>,
}

/// [`RunModel::kept_row_texts`]'s own bound (issue #864).
const KEPT_ROW_TEXT_CAP: usize = 1_000;

/// A text kept whole up to 800 code points, split into its own
/// opening and closing 400 once it's longer than that (what a kept
/// row's pane shows) -- never the whole middle of a long reply
/// or prompt, which [`KeptRowText`] itself never stores at all.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeptHalves {
    pub opening: String,
    /// `None` when the whole text fit in `opening` alone -- shown
    /// whole, with no `⋯` line between the two.
    pub closing: Option<String>,
}

impl KeptHalves {
    /// Splits `text` the rule above describes -- `None` for an
    /// empty text, so a caller never has to tell "never recorded"
    /// apart from "recorded as nothing" itself.
    fn new(text: &str) -> Option<Self> {
        if text.is_empty() {
            return None;
        }
        let chars: Vec<char> = text.chars().collect();
        if chars.len() <= 800 {
            return Some(KeptHalves {
                opening: text.to_string(),
                closing: None,
            });
        }
        Some(KeptHalves {
            opening: chars[..400].iter().collect(),
            closing: Some(chars[chars.len() - 400..].iter().collect()),
        })
    }
}

/// Cuts `text` to at most 400 code points from the left -- the same
/// cap every other kept text already carries (half of `KeptHalves`'s
/// own 800), so a tool's own rendered command or an http call, with
/// no length limit of its own otherwise, never grows `row_tail`
/// past what a kept reply's own opening half already costs.
fn cut_row_tail(text: String) -> String {
    if text.chars().count() <= 400 {
        return text;
    }
    text.chars().take(400).collect()
}

/// [`RunModel::pending_state_tokens`]'s own entry (issue #872): one
/// pass's tokens, cost and cached input, exactly as state reported
/// them when it was first seen complete -- the same figures `push_
/// state_interval`'s own `unfilled_token_intervals` backfill writes
/// onto a `StepInterval` directly, held here instead because there
/// was no such interval to write onto yet.
#[derive(Debug, Clone, Copy, PartialEq)]
struct StateTokenSnapshot {
    tokens_sent: Option<u64>,
    tokens_received: Option<u64>,
    tokens_cached_in: Option<u64>,
    cost_usd: Option<f64>,
}

/// A finished step's own text, kept once its node leaves the state
/// (issue #864) -- recorded at the same "just finished"
/// moment [`RunModel::push_state_interval`] already records its
/// figures, from the one node that will ever carry it in full.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct KeptRowText {
    /// The row's own text after its figures: a prompt or
    /// reflector's reply first words, or a tool's own rendered
    /// command (and, for one that has it, a summary of its own
    /// reply).
    pub row_tail: String,
    /// The line under the row: a prompt or reflector's own last
    /// line sent, already a single collapsed preview line --
    /// `None` for anything but a prompt/reflector row.
    pub preview_line: Option<String>,
    /// The pane's own Reply section -- `None` for anything but a
    /// prompt/reflector row, or one that never replied.
    pub reply: Option<KeptHalves>,
    /// The pane's own Prompt Sent section -- `None` for anything
    /// but a prompt/reflector row, or one the engine never recorded
    /// rendered text for.
    pub prompt_sent: Option<KeptHalves>,
}

/// [`RunModel`]'s own `interval_offset_cache` field: the run start
/// it was last computed against, and one `(start_s, end_s)` pair per
/// [`RunModel::step_intervals`] entry parsed so far.
type IntervalOffsetCache = (Option<String>, Vec<(f64, f64)>);

/// One effect instance's own start/end, as observed either from
/// events (exact) or from state's own `created_at`/`completed_at`
/// (best effort) -- [`RunModel::step_intervals`]'s own entry shape,
/// and issue #649 history record's per-step input.
#[derive(Debug, Clone, PartialEq)]
pub struct StepInterval {
    pub path: String,
    pub start_ts: String,
    pub end_ts: String,
    pub ok: bool,
    /// `None` for an events-sourced interval whose own `end` line
    /// carried neither (an engine that doesn't write #860's own
    /// token-count fields on it yet) -- state-sourced intervals
    /// always have a number here, `0` when the node reported none.
    pub tokens_sent: Option<u64>,
    pub tokens_received: Option<u64>,
    pub cost_usd: Option<f64>,
    /// Issue #627/#780's cached input, the same "absent, not a false
    /// zero" rule [`node_cached_tokens`] itself follows -- `None`
    /// for an events-sourced interval with no `end`-line figure of
    /// its own to carry it either.
    pub tokens_cached_in: Option<u64>,
}

/// A pass among those at its path.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct PlaceAtPath {
    /// How many had started there when it did.
    pub(crate) nth: u64,
    /// The one that was logged before it, and the one after, by their
    /// places in [`RunModel::step_intervals`].
    pub(crate) before: Option<usize>,
    pub(crate) after: Option<usize>,
}

/// The passes of one step that ended in the same minute, as one.
#[derive(Debug, Clone, PartialEq)]
pub struct SummedPasses {
    pub passes: u64,
    /// Their path, with `iter_*` for each pass number.
    pub step: String,
    /// What they used together, from the first start in that minute to
    /// the last end, with the path of one of them.
    pub interval: StepInterval,
}

/// Step, minute since the epoch, and whether the passes had a price and
/// said what they read from cache, so that a sum has either for all of
/// its passes or for none.
type OverflowKey = (String, i64, bool, bool);

/// What the finished calls of a run cost, and how many of their tokens
/// that covers ([`RunModel::seen_cost`]).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct SeenCost {
    pub usd: f64,
    /// The tokens of the calls that reported a cost above zero.
    pub priced_tokens: u64,
    /// The tokens of the calls that reported none, or zero.
    pub unpriced_tokens: u64,
}

impl SeenCost {
    fn figures(interval: &StepInterval) -> (Option<f64>, u64) {
        let tokens = interval.tokens_sent.unwrap_or(0) + interval.tokens_received.unwrap_or(0);
        (interval.cost_usd.filter(|usd| *usd > 0.0), tokens)
    }

    fn add(&mut self, interval: &StepInterval) {
        match Self::figures(interval) {
            (Some(usd), tokens) => {
                self.usd += usd;
                self.priced_tokens += tokens;
            }
            (None, tokens) => self.unpriced_tokens += tokens,
        }
    }

    /// Takes back what [`Self::add`] counted for an interval whose
    /// figures are about to be replaced.
    fn remove(&mut self, interval: &StepInterval) {
        match Self::figures(interval) {
            (Some(usd), tokens) => {
                self.usd -= usd;
                self.priced_tokens -= tokens;
            }
            (None, tokens) => self.unpriced_tokens -= tokens,
        }
    }
}

/// [`RunModel::step_intervals`]'s own bound (issue #649).
pub(crate) const MAX_STEP_INTERVALS: usize = 50_000;

/// [`RunModel::push_state_interval`]'s own kept-text snapshot (issue
/// #864): `node` is the one moment this will ever see the
/// node in full, the same instant its figures are recorded, so a
/// prompt/reflector's own reply and prompt sent, and a tool's own
/// rendered command, are read straight off it, never off `flat`
/// (which may already have lost it by the next redraw).
fn build_kept_row_text(
    path: &str,
    node: &NodeMeta,
    plan: &PlanTree,
    flat: &BTreeMap<String, NodeMeta>,
) -> KeptRowText {
    use crate::render::RowKind;
    match crate::render::row_kind_for(path, plan, flat) {
        RowKind::Prompt | RowKind::Reflector => {
            let reply_words = (!node.value.is_null())
                .then(|| crate::summary::json_value_summary(node.value, 24))
                .filter(|v| !v.is_empty());
            let prompt_sent_str = node.meta.get("prompt_sent").and_then(Value::as_str);
            let preview_line = prompt_sent_str.map(|s| {
                let last_line = s.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or(s);
                crate::screens::tape_preview_line(last_line)
            });
            let reply_full = (!node.value.is_null())
                .then(|| crate::render::display_value(node.value))
                .filter(|v| !v.is_empty());
            KeptRowText {
                row_tail: cut_row_tail(reply_words.unwrap_or_default()),
                preview_line,
                reply: reply_full.as_deref().and_then(KeptHalves::new),
                prompt_sent: prompt_sent_str.and_then(KeptHalves::new),
            }
        }
        RowKind::Tool => {
            // Issue #864: an `http` tool's own kept text is
            // its call, not the shell-shaped `tool_rendered_command`
            // (which an `http` tool's own params have nothing for --
            // no `command` key at all).
            let is_http = node.meta.get("provider").and_then(Value::as_str) == Some("http");
            let row_tail = if is_http {
                crate::screens::tool_http_call(path, Some(node), plan).unwrap_or_default()
            } else {
                crate::screens::tool_rendered_command(path, Some(node), plan).unwrap_or_default()
            };
            KeptRowText {
                row_tail: cut_row_tail(row_tail),
                ..KeptRowText::default()
            }
        }
        _ => KeptRowText::default(),
    }
}

/// One `report` event, as last seen (#610). `ts`/`level`/`message`
/// are the header status line and the details pane's own fields;
/// `data`/`data_truncated` are the details pane's only (a header
/// status line never shows a report's data).
#[derive(Debug, Clone, PartialEq)]
pub struct ReportSighting {
    pub ts: String,
    pub level: crate::observe::ReportLevel,
    pub message: String,
    pub data: Option<Value>,
    pub data_truncated: bool,
}

/// The latest `progress` line seen for a path (issue #675's events-
/// only attach), as last observed -- `RunModel::progress` keeps only
/// one per path, since a front end only ever wants the current
/// attempt's own latest reading, never a history of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ProgressSample {
    pub id: Option<i64>,
    pub ms: Option<u64>,
    pub tokens_received_estimate: Option<u64>,
    pub chars_received: Option<u64>,
    pub tokens_sent: Option<u64>,
    pub tokens_sent_estimate: Option<u64>,
    pub first_token_ms: Option<u64>,
}

impl RunModel {
    pub fn new() -> Self {
        RunModel {
            id: next_id(),
            revision: next_id(),
            phase_nodes: BTreeMap::new(),
            phase_nodes_due: true,
            last_created_at: BTreeMap::new(),
            last_failed_created_at: BTreeMap::new(),
            dispatch: BTreeMap::new(),
            open_by_id: BTreeMap::new(),
            open_unid: BTreeMap::new(),
            ended: BTreeMap::new(),
            started_at: BTreeMap::new(),
            ended_ms: BTreeMap::new(),
            took: BTreeMap::new(),
            cancelled_by_run_end: BTreeSet::new(),
            run_start: None,
            run_start_ts: None,
            run_end: None,
            run_end_ts: None,
            latest_event_ts: None,
            effects_ended: 0,
            has_saved_nodes: false,
            resumed_at: None,
            waiting_saved_nodes: BTreeSet::new(),
            frozen_end_ts: None,
            latest_report: None,
            reports_by_path: BTreeMap::new(),
            report_event_paths: BTreeSet::new(),
            asked_by_events: Vec::new(),
            asked_in_state: BTreeMap::new(),
            asked_and_worked: AskedAndWorked::default(),
            last_started: None,
            sightings: Sightings::default(),
            changes: 0,
            hangers: Default::default(),
            run_start_engine: None,
            run_start_config: None,
            run_start_label: None,
            label_hint: None,
            start_by_id: BTreeMap::new(),
            passes_again: BTreeMap::new(),
            paths_with_id_events: BTreeSet::new(),
            step_intervals: Vec::new(),
            backfilled_intervals: Vec::new(),
            seen_tokens_sent_total: 0,
            seen_tokens_received_total: 0,
            seen_cost: SeenCost::default(),
            unfilled_token_intervals: BTreeMap::new(),
            pending_state_tokens: BTreeMap::new(),
            pending_state_tokens_order: VecDeque::new(),
            pending_state_tokens_noted: BTreeMap::new(),
            last_interval_index: BTreeMap::new(),
            places: Vec::new(),
            last_interval_with_tokens_index: BTreeMap::new(),
            recorded_state_intervals: BTreeSet::new(),
            overflowed: BTreeMap::new(),
            overflowed_ends: BTreeMap::new(),
            overflowed_total_passes: 0,
            interval_offset_cache: std::cell::RefCell::new((None, Vec::new())),
            waiting_pass_names: Default::default(),
            last_finished: Default::default(),
            has_unobserved_change: false,
            folding: Default::default(),
            progress: BTreeMap::new(),
            start_labels: BTreeMap::new(),
            pass_labels: BTreeMap::new(),
            kept_row_texts: BTreeMap::new(),
            kept_row_text_order: VecDeque::new(),
            kept_row_text_recorded: BTreeMap::new(),
        }
    }

    /// No two models share one.
    pub(crate) fn id(&self) -> u64 {
        self.id
    }

    /// Changes when one of the run's phases may have started or ended, or
    /// has waited for a person, or the run has ended: what the ETA is
    /// worked out from.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// When the phase `name` started: its own node's time, else its
    /// `start` event's, else the earliest under it.
    pub(crate) fn phase_started_at(&self, name: &str) -> Option<&str> {
        let node = self.phase_nodes.get(name);
        node.and_then(|node| node.created_at.as_deref())
            .or_else(|| self.event_started_at(&format!("prime.{name}")))
            .or_else(|| node.and_then(|node| node.first_below.as_deref()))
    }

    pub(crate) fn phase_ended(&self, name: &str) -> bool {
        self.phase_nodes.get(name).is_some_and(|node| node.ended)
            || self.path_ended_by_events(&format!("prime.{name}"))
    }

    /// Whether a resumed run took the phase `name` from its saved state,
    /// finished: that says nothing of how far this run has come.
    pub(crate) fn phase_reused(&self, name: &str) -> bool {
        self.phase_nodes.get(name).is_some_and(|node| node.reused)
    }

    /// Says that the state given to [`Self::observe`] from now on is a
    /// new one. The phases are read from the first state a model gets,
    /// then once after each call, or when an event changes which of a
    /// resumed run's saved nodes wait; not on every redraw.
    pub fn state_changed(&mut self) {
        self.phase_nodes_due = true;
    }

    /// Feeds one parsed `--events` line in (DESIGN.md §2.1's "With
    /// events (exact)" table, §3's ordering/abort rules).
    pub fn observe_event(&mut self, event: &Event) {
        self.changes += 1;
        self.has_unobserved_change = true;
        let moves_a_phase = match event {
            Event::Start { path, .. } | Event::End { path, .. } => path
                .strip_prefix("prime.")
                .is_some_and(|name| !name.contains('.')),
            Event::RunEnd { .. } => true,
            _ => false,
        };
        if moves_a_phase {
            self.revision = next_id();
        }
        match event {
            Event::Dispatch {
                path,
                branches,
                concurrency,
                ..
            } => {
                self.dispatch.insert(
                    path.clone(),
                    DispatchInfo {
                        branches: *branches,
                        concurrency: *concurrency,
                    },
                );
            }
            Event::RunStart {
                ts,
                run_id,
                pid,
                engine,
                config,
                label,
            } => {
                self.sightings.note_run_start();
                self.took.clear();
                self.run_start = Some((run_id.clone(), *pid));
                self.run_start_ts = Some(ts.clone());
                self.run_start_engine = engine.clone();
                self.run_start_config = config.clone();
                self.run_start_label = label.as_deref().and_then(crate::names::clean_label);
            }
            Event::Start {
                ts,
                id,
                path,
                label,
            } => {
                let again = self.started_at.insert(path.clone(), ts.clone()).is_some();
                self.last_started = Some(path.clone());
                self.note_event_ts(ts);
                self.ended_ms.remove(path);
                if again && self.is_open(path) {
                    self.took.insert(path.clone(), Took::Several);
                } else {
                    self.took.remove(path);
                }
                match label.as_deref().and_then(crate::names::clean_label) {
                    Some(cleaned) => {
                        self.start_labels.insert(path.clone(), cleaned);
                    }
                    None => {
                        self.start_labels.remove(path);
                    }
                }
                // A fresh `start` at a path this instance already saw
                // `end` for is a retry (or the next tree-flow instance
                // reusing an unnamed path, DESIGN.md §2.3): either way
                // it is open again now, so a stale `ended` entry must
                // not keep answering for it.
                self.ended.remove(path);
                self.progress.remove(path);
                match id {
                    Some(id) => {
                        self.open_by_id.insert(*id, path.clone());
                        let nth = self.count_pass(path, again);
                        self.start_by_id.insert(*id, (ts.clone(), nth));
                        self.paths_with_id_events.insert(path.clone());
                    }
                    None => {
                        *self.open_unid.entry(path.clone()).or_insert(0) += 1;
                    }
                }
            }
            Event::End {
                ts,
                id,
                path,
                ok,
                ms,
                error,
                tokens_sent,
                tokens_received,
                tokens_cached_in,
                tokens_cache_write: _,
                cost_usd,
            } => {
                self.effects_ended += 1;
                self.close_questions(path, *id, ts);
                self.ended_ms.insert(path.clone(), *ms);
                self.note_event_ts(ts);
                match id {
                    Some(id) => {
                        self.open_by_id.remove(id);
                        if let Some((start_ts, nth)) = self.start_by_id.remove(id) {
                            // Issue #855/#857: an `end` line's own
                            // token counts, once an engine writes them, are
                            // preferred over anything a later state snapshot
                            // observes for the same effect -- they survive a
                            // `use` child's own node leaving the state, where
                            // state's own figures do not. `tokens_received`
                            // only counts when `tokens_sent` is also present
                            // (the same "both or neither" shape the run
                            // totals themselves follow), so a line carrying
                            // only one of the two never backfills a lopsided
                            // figure.
                            //
                            // Issue #872: an engine that writes neither at
                            // all falls back to whatever state already saw
                            // for this exact pass, if state got there first
                            // (`pending_state_tokens`, the mirror image of the
                            // usual case `unfilled_token_intervals` covers,
                            // where this line arrives first instead).
                            let pending = if tokens_sent.is_none() {
                                self.take_pending_state_tokens(path)
                            } else {
                                None
                            };
                            let (final_sent, final_received, final_cost, final_cached_in) =
                                match pending {
                                    Some(p) => (
                                        p.tokens_sent,
                                        p.tokens_received,
                                        cost_usd.or(p.cost_usd),
                                        tokens_cached_in.or(p.tokens_cached_in),
                                    ),
                                    None => (
                                        *tokens_sent,
                                        tokens_sent.is_some().then(|| tokens_received.unwrap_or(0)),
                                        *cost_usd,
                                        *tokens_cached_in,
                                    ),
                                };
                            let interval = StepInterval {
                                path: path.clone(),
                                start_ts,
                                end_ts: ts.clone(),
                                ok: *ok,
                                tokens_sent: final_sent,
                                tokens_received: final_received,
                                cost_usd: final_cost,
                                tokens_cached_in: final_cached_in,
                            };
                            self.push_step_interval(interval, nth);
                        }
                    }
                    None => {
                        // An `end` with `id: null` can still name a
                        // path whose own `start` carried an id (issue
                        // #433): close the oldest open id'd start at
                        // that path, since `open_by_id` is a
                        // `BTreeMap` and ids are strictly increasing
                        // in file order, so the first match found by
                        // iterating it is the oldest. Otherwise it
                        // would stay open forever, and the row it
                        // belongs to would end the run looking
                        // cancelled/aborted instead of however it
                        // really ended.
                        let oldest = self
                            .open_by_id
                            .iter()
                            .find(|(_, p)| p.as_str() == path)
                            .map(|(id, _)| *id);
                        if let Some(oldest_id) = oldest {
                            self.open_by_id.remove(&oldest_id);
                        } else if let Some(count) = self.open_unid.get_mut(path) {
                            *count = count.saturating_sub(1);
                        }
                    }
                }
                self.ended.insert(
                    path.clone(),
                    if *ok {
                        EventEnd::Ok
                    } else {
                        EventEnd::Err(error.clone())
                    },
                );
            }
            Event::RunEnd {
                ts,
                ok,
                error,
                signal,
            } => {
                self.run_end = Some((*ok, error.clone(), signal.clone()));
                self.run_end_ts = Some(ts.clone());
                for asked in &mut self.asked_by_events {
                    asked.over_at.get_or_insert_with(|| ts.clone());
                }
                let interrupted = error
                    .as_deref()
                    .is_some_and(|e| e.starts_with("Interrupted"));
                if interrupted {
                    for path in self.open_by_id.values() {
                        self.cancelled_by_run_end.insert(path.clone());
                    }
                    for (path, count) in &self.open_unid {
                        if *count > 0 {
                            self.cancelled_by_run_end.insert(path.clone());
                        }
                    }
                }
                self.open_by_id.clear();
                self.open_unid.clear();
            }
            Event::Report {
                ts,
                path,
                level,
                message,
                data,
                data_truncated,
            } => {
                let sighting = ReportSighting {
                    ts: ts.clone(),
                    level: *level,
                    message: message.clone(),
                    data: data.clone(),
                    data_truncated: *data_truncated,
                };
                self.sightings.forget_state(path);
                if *level == crate::observe::ReportLevel::Warning {
                    let after = self.last_started.as_deref();
                    self.sightings.hear_warning(path, message, ts, after);
                }
                self.latest_report = Some(sighting.clone());
                self.reports_by_path.insert(path.clone(), sighting);
                self.report_event_paths.insert(path.clone());
            }
            Event::Decision {
                ts,
                path,
                took_else,
            } => {
                let after = self.last_started.as_deref();
                self.sightings.hear_decision(path, *took_else, ts, after);
                let side = if *took_else { Took::Else } else { Took::Then };
                self.took.entry(path.clone()).or_insert(side);
            }
            Event::Ask { ts, id, path } => self.asked_by_events.push(Asked {
                path: path.clone(),
                start: *id,
                asked_at: ts.clone(),
                over_at: None,
            }),
            Event::Answer { ts, id, path, .. } => self.close_questions(path, *id, ts),
            Event::Pass {
                path,
                iteration,
                label,
                ..
            } => {
                let labels = self.pass_labels.entry(path.clone()).or_default();
                labels.insert(*iteration, crate::names::clean_label(label));
            }
            Event::Progress {
                id,
                path,
                ms,
                tokens_received_estimate,
                chars_received,
                tokens_sent,
                tokens_sent_estimate,
                first_token_ms,
                ..
            } => {
                self.progress.insert(
                    path.clone(),
                    ProgressSample {
                        id: *id,
                        ms: *ms,
                        tokens_received_estimate: *tokens_received_estimate,
                        chars_received: *chars_received,
                        tokens_sent: *tokens_sent,
                        tokens_sent_estimate: *tokens_sent_estimate,
                        first_token_ms: *first_token_ms,
                    },
                );
            }
        }
    }

    /// The latest `progress` line seen for `path` (issue #675's
    /// events-only attach) -- `None` until one has arrived, or once
    /// the path has since restarted.
    pub fn progress_at(&self, path: &str) -> Option<&ProgressSample> {
        self.progress.get(path)
    }

    /// The latest report seen on any path (#610's header status
    /// line) -- `None` until the first one arrives, and never cleared
    /// again afterwards.
    pub fn latest_report(&self) -> Option<&ReportSighting> {
        self.latest_report.as_ref()
    }

    pub(crate) fn sightings(&self) -> &Sightings {
        &self.sightings
    }

    pub(crate) fn changes(&self) -> u64 {
        self.changes
    }

    /// The latest report seen for `path` specifically (#610's details
    /// pane), when `--events` has carried one.
    pub fn report_at(&self, path: &str) -> Option<&ReportSighting> {
        self.reports_by_path.get(path)
    }

    /// Every path a report has been seen at.
    pub fn report_paths(&self) -> impl Iterator<Item = &str> {
        self.reports_by_path.keys().map(String::as_str)
    }

    /// Issue #864's own caption rule: the latest report seen at
    /// `prefix` itself or at any path nested under it (an unnamed
    /// report further inside `prefix`'s own container, a named one
    /// too), by `ts` -- `None` when nothing under `prefix` has
    /// reported at all. A report count this small (narration is
    /// deliberate, never per-row) makes the plain scan here cheaper
    /// than it would be worth indexing.
    pub fn latest_report_under(&self, prefix: &str) -> Option<&ReportSighting> {
        let under = format!("{prefix}.");
        self.reports_by_path
            .iter()
            .filter(|(p, _)| p.as_str() == prefix || p.starts_with(&under))
            .max_by_key(|(_, s)| s.ts.clone())
            .map(|(_, s)| s)
    }

    /// Whether `path` is report-only by the "no plan" fallback:
    /// `osi watch` and a `use: inline:` child have no compiled
    /// plan to resolve a report's own path from, so the paths seen on
    /// `--events` stand in for `PlanTree::is_report_path` there. Only
    /// when the plan genuinely has nothing to say about `path` at
    /// all (`plan.match_path` finds no entries) and the node's own
    /// value has the report shape -- a path with a plan entry (a
    /// named `if`, `dynamic` or `use` child whose first thing is an
    /// unnamed report) is a real row this must never hide, even
    /// though the unnamed report's own event also named that path.
    pub fn is_report_event_path(&self, path: &str, plan: &PlanTree, value: &Value) -> bool {
        self.report_event_paths.contains(path)
            && plan.match_path(path).is_none_or(|m| m.entries.is_empty())
            && crate::render::is_report_value(value)
    }

    /// Whether a `run_end` line has arrived yet (DESIGN.md §3: when it
    /// has, the final live-state write is already on disk) — `osi
    /// watch`'s own stop condition alongside a completed state.
    pub fn run_ended_by_events(&self) -> bool {
        self.run_end.is_some()
    }

    /// `run_end`'s own `ok`, when one has arrived — lets a caller settle
    /// a completed run's exit status from the event itself rather than
    /// re-deriving it from state.
    pub fn run_end_ok(&self) -> Option<bool> {
        self.run_end.as_ref().map(|(ok, _, _)| *ok)
    }

    /// `run_end`'s own `signal` field (DESIGN.md §3's format table),
    /// when one has arrived and the run ended by a forwarded signal
    /// rather than cleanly — lets `osi watch` report the same exit
    /// code `cof` itself used (130/143/129), not just ok-vs-failed.
    pub fn run_end_signal(&self) -> Option<&str> {
        self.run_end
            .as_ref()
            .and_then(|(_, _, signal)| signal.as_deref())
    }

    /// `run_end`'s own `error`: the engine's own reason for a run
    /// that failed before it ever wrote a usable `prime.meta.error` of
    /// its own -- the one source DESIGN.md §3's format table always
    /// gives a failing run_end a value for, ahead of reparsing cof's
    /// own pre-execution stdout JSON.
    pub fn run_end_error(&self) -> Option<&str> {
        self.run_end
            .as_ref()
            .and_then(|(_, error, _)| error.as_deref())
    }

    /// The engine's own pid, from `run_start` (DESIGN.md §3's format
    /// table), when an events stream carried one — lets `osi watch`
    /// tell a genuine abort (no `run_end`, dead process) from a run
    /// simply still going, with no child handle of its own.
    pub fn run_start_pid(&self) -> Option<i32> {
        self.run_start.as_ref().and_then(|(_, pid)| *pid)
    }

    /// The run id a `run_start` event announced, when one arrived.
    pub fn run_start_id(&self) -> Option<&str> {
        self.run_start.as_ref().map(|(run_id, _)| run_id.as_str())
    }

    /// The run's own start timestamp, from `run_start`'s own `ts`
    /// (issue #613's "one clock"), when `--events` carried one.
    pub fn run_start_ts(&self) -> Option<&str> {
        self.run_start_ts.as_deref()
    }

    /// The run's own end timestamp, from `run_end`'s own `ts`, once
    /// one has arrived.
    pub fn run_end_ts(&self) -> Option<&str> {
        self.run_end_ts.as_deref()
    }

    /// The latest `ts` of any `start` or `end` event seen so far --
    /// compared as real instants, never as raw strings, since an
    /// event's own millisecond-plus-`Z` timestamp isn't
    /// lexicographically comparable against another one truncated at
    /// a different precision.
    pub fn latest_event_ts(&self) -> Option<&str> {
        self.latest_event_ts.as_deref()
    }

    /// Freezes the header's own elapsed time at `now`, the first
    /// time a run is seen as not running with no run-end, completion,
    /// process-exit or event instant to use instead -- every later
    /// call, with any `now`, returns that same frozen instant.
    pub fn freeze_end_ts(&mut self, now: &str) -> &str {
        self.frozen_end_ts.get_or_insert_with(|| now.to_string())
    }

    fn note_event_ts(&mut self, ts: &str) {
        let newer = match (&self.latest_event_ts, crate::diff::parse_instant(ts)) {
            (Some(prev), Some(parsed)) => {
                crate::diff::parse_instant(prev).is_none_or(|p| parsed > p)
            }
            (None, _) => true,
            _ => false,
        };
        if newer {
            self.latest_event_ts = Some(ts.to_string());
        }
    }

    /// Every path `--events` has said anything about at all — the set
    /// `observe` overlays its exact statuses onto, including a tree
    /// branch or `use` child never visible in state at all while it
    /// runs (DESIGN.md §1.4).
    fn event_paths(&self) -> BTreeSet<String> {
        self.open_by_id
            .values()
            .cloned()
            .chain(self.open_unid.keys().cloned())
            .chain(self.ended.keys().cloned())
            .chain(self.cancelled_by_run_end.iter().cloned())
            .collect()
    }

    /// `path`'s exact status from events alone (DESIGN.md §2.1's "With
    /// events" table), or `None` when `--events` has never mentioned
    /// it — `observe`'s state-only estimate stands uncontested then.
    fn event_status(&self, path: &str) -> Option<EventOutcome> {
        if self.cancelled_by_run_end.contains(path) {
            return Some(EventOutcome::Cancelled);
        }
        if self.is_open(path) {
            return Some(EventOutcome::Open);
        }
        match self.ended.get(path) {
            Some(EventEnd::Ok) => Some(EventOutcome::Done),
            Some(EventEnd::Err(error)) => Some(EventOutcome::Failed(error.clone())),
            None => None,
        }
    }

    /// Whether events have told of a `start` at `path` and not its end.
    fn is_open(&self, path: &str) -> bool {
        self.open_paths().any(|p| p == path)
    }

    fn open_paths(&self) -> impl Iterator<Item = &String> {
        let without_id = self.open_unid.iter().filter(|(_, count)| **count > 0);
        self.open_by_id
            .values()
            .chain(without_id.map(|(path, _)| path))
    }

    /// The most recent `dispatch` event recorded for `path`, if any.
    pub fn dispatch_info(&self, path: &str) -> Option<DispatchInfo> {
        self.dispatch.get(path).copied()
    }

    /// The exact running-or-queued bound for a tree container
    /// (DESIGN.md §2.1 rule 4): its `dispatch` event's `concurrency`
    /// when the stream has it, else its `branches` (every unfinished
    /// child could in principle be running at once). `None` without a
    /// `dispatch` event at all — the state-only estimate (`max_concurrency`
    /// from the plan, or "≤ cpu-dependent" with none) is a renderer's
    /// own fallback, not this method's job.
    pub fn running_or_queued_bound(&self, path: &str) -> Option<u64> {
        let info = self.dispatch_info(path)?;
        Some(info.concurrency.unwrap_or(info.branches))
    }

    /// A named loop's own real concurrency (issue #857): `1`
    /// for a chain loop, regardless of anything a `dispatch` event or
    /// the plan's own `max_concurrency` might otherwise suggest --
    /// a chain loop runs one pass at a time by construction. For a
    /// tree loop, the exact `dispatch`-sourced bound when one has
    /// arrived, else the plan's own `max_concurrency`, else `total`
    /// (every pass could in principle run at once).
    ///
    /// `path` not matching a loop entry at all (`osi watch`/attach
    /// with no `--plan`, or a loop inside a `use: inline:` child) has
    /// no plan-sourced flow to read at all -- `is_each` (the node's
    /// own `meta.mode`, the one thing that still says how the loop
    /// runs without a plan) stands in for it: a loop that isn't an
    /// `each` one is never tree flow (DESIGN.md's runtime-semantics:
    /// there is never a `while` loop in tree flow), so it is `1`
    /// wide, the same as a chain loop with a plan entry, never
    /// `total` guessed as if every one of its passes might run at
    /// once. An `each` loop with no plan entry has only the
    /// `dispatch`-sourced bound left to say anything real about it;
    /// `None` (never a guessed `total`) with none recorded.
    pub fn loop_wide(&self, plan: &PlanTree, path: &str, total: u64, is_each: bool) -> Option<u64> {
        match plan.loop_flow_and_concurrency(path) {
            Some((Flow::Chain, _)) => Some(1),
            Some((Flow::Tree, max_concurrency)) => Some(
                self.running_or_queued_bound(path)
                    .or_else(|| max_concurrency.map(u64::from))
                    .unwrap_or(total),
            ),
            None if !is_each => Some(1),
            None => self.running_or_queued_bound(path),
        }
    }

    /// `path`'s own latest `start` event `ts` -- a renderer's own
    /// fallback for a row events alone confirm running, before any
    /// state node exists for it to read `created_at` from at all.
    pub fn event_started_at(&self, path: &str) -> Option<&str> {
        self.started_at.get(path).map(String::as_str)
    }

    /// How many of `path`'s own loop passes (`path.iter_0`,
    /// `path.iter_1`, ...) `--events` has seen a `start` for so far,
    /// as the highest index started plus one -- a renderer's own
    /// fallback for a pass count that may be ahead of the live
    /// state's own `progress.done` (`cof`'s state poll and its
    /// events file are read independently, so one can lag the other
    /// by up to a second). Zero with no pass ever started.
    pub fn loop_passes_started(&self, path: &str) -> u64 {
        let prefix = format!("{path}.iter_");
        self.started_at
            .keys()
            .filter_map(|p| p.strip_prefix(prefix.as_str()))
            .filter_map(|rest| rest.split('.').next().unwrap_or(rest).parse::<u64>().ok())
            .max()
            .map_or(0, |max_idx| max_idx.saturating_add(1))
    }

    /// Every `end` line `--events` has carried so far, counted once
    /// each regardless of path -- `None` without a single event
    /// ever observed at all (no `--events` stream), so a caller can
    /// tell "zero ends so far" apart from "nothing to read this
    /// from" and fall back to counting from state instead (issue
    /// #857).
    pub fn effects_ended(&self) -> Option<u64> {
        self.latest_event_ts.is_some().then_some(self.effects_ended)
    }

    /// Whether `path`'s own `end` line has already been read (issue
    /// #857, with token counts now on it, #860): true for as long as
    /// `--events` says it ended, even on a frame whose own state
    /// snapshot simply hasn't caught up and still shows the node
    /// running -- a sum over `flat`'s own "still running" nodes must
    /// skip it, or its tokens land in both that sum and the durable
    /// record its `end` line already pushed into `step_intervals`.
    /// Cleared the instant a new `start` for the same (possibly
    /// reused, unnamed-loop) path reopens it, same as `--events`'
    /// own status for it does.
    pub fn path_ended_by_events(&self, path: &str) -> bool {
        self.ended.contains_key(path)
    }

    /// Counts a pass that starts at `path`, `again` when it isn't the
    /// first there, and returns how many had started.
    fn count_pass(&mut self, path: &str, again: bool) -> u64 {
        if !again {
            return 0;
        }
        let passes = self.passes_again.entry(path.to_string()).or_default();
        *passes += 1;
        *passes
    }

    /// Whether a pass of this run that has ended at `path` is known from
    /// the state alone. A resumed run's saved passes are of another.
    fn has_state_interval(&self, path: &str) -> bool {
        let from = (path.to_string(), String::new());
        let recorded = self.recorded_state_intervals.range(from..);
        let mut at_path = recorded.take_while(|(at, _)| at == path);
        at_path.any(|(_, created_at)| {
            let times = crate::diff::parse_instant(created_at).zip(self.resumed_at);
            times.is_none_or(|(created, run_start)| created >= run_start)
        })
    }

    /// Whether a second pass has started at `path`.
    pub(crate) fn ran_again(&self, path: &str) -> bool {
        self.passes_again.contains_key(path)
    }

    /// How many passes had started at `path` when the first of those
    /// that are running did.
    pub(crate) fn passes_ahead_of_running(&self, path: &str) -> u64 {
        let open = self.open_by_id.iter().filter(|(_, at)| *at == path);
        let first = open.filter_map(|(id, _)| Some(self.start_by_id.get(id)?.1));
        first.min().unwrap_or_else(|| {
            // Only the state says it runs, so it comes after all of them.
            let ended = u64::from(self.has_state_interval(path));
            ended + self.passes_again.get(path).copied().unwrap_or(0)
        })
    }

    /// `path`'s own latest `end` event duration, in seconds: `None`
    /// either with no matching `end` event yet, or with one that
    /// carried no `ms` of its own. A renderer's own fallback for a
    /// row events alone confirm finished, before state has caught up
    /// with a node for it at all.
    pub fn event_duration_s(&self, path: &str) -> Option<f64> {
        self.ended_ms
            .get(path)
            .copied()
            .flatten()
            .map(|ms| ms as f64 / 1000.0)
    }

    /// Pushes an events-sourced interval (an id-paired `start`/`end`),
    /// or a state-sourced one that already carries its own tokens.
    /// An events-sourced interval has no tokens yet (`tokens_sent`
    /// `None`) -- its own index is recorded in `unfilled_token_
    /// intervals` so `push_state_interval`'s own backfill (issue
    /// #780) can find it in one lookup, never a scan of the whole
    /// log.
    fn push_step_interval(&mut self, interval: StepInterval, nth: u64) {
        let has_tokens = interval.tokens_sent.is_some() && interval.tokens_received.is_some();
        // Issue #872: counted here, before the cap check below, so a
        // pass dropped once the log is full still grows Totals --
        // `step_intervals` itself stops growing, but osi has still
        // actually seen this pass's own tokens.
        if has_tokens {
            self.seen_tokens_sent_total += interval.tokens_sent.unwrap_or(0);
            self.seen_tokens_received_total += interval.tokens_received.unwrap_or(0);
        }
        self.seen_cost.add(&interval);
        if self.step_intervals.len() >= MAX_STEP_INTERVALS {
            self.overflowed_total_passes += 1;
            let (path, end_ts) = (interval.path.clone(), interval.end_ts.clone());
            self.overflowed_ends.insert(path, end_ts);
            self.sum_overflowed(interval);
            return;
        }
        let unfilled = interval.tokens_sent.is_none();
        let path = interval.path.clone();
        let index = self.step_intervals.len();
        self.step_intervals.push(interval);
        // Always the new highest index for `path` -- `index` only
        // ever grows, one push at a time.
        let before = self.last_interval_index.insert(path.clone(), index);
        if let Some(before) = before {
            self.places[before].after = Some(index);
        }
        self.places.push(PlaceAtPath {
            nth,
            before,
            after: None,
        });
        if has_tokens {
            self.note_interval_with_tokens(&path, index);
        }
        if unfilled {
            self.unfilled_token_intervals
                .entry(path)
                .or_default()
                .push(index);
        }
    }

    /// Records `index` as `path`'s own newest token-bearing interval
    /// (issue #857's indexed [`Self::last_seen_tokens`]) -- only if
    /// it is actually newer than whatever is recorded there already,
    /// since [`Self::push_state_interval`]'s own backfill can fill in
    /// an older interval than the newest one already indexed for the
    /// same (possibly reused, unnamed-loop) path.
    fn note_interval_with_tokens(&mut self, path: &str, index: usize) {
        let is_newer = self
            .last_interval_with_tokens_index
            .get(path)
            .is_none_or(|&existing| index > existing);
        if is_newer {
            self.last_interval_with_tokens_index
                .insert(path.to_string(), index);
        }
    }

    /// Queues `snapshot` for `path`
    /// ([`Self::pending_state_tokens`], issue #872), evicting the
    /// oldest queued snapshot (any path) once [`KEPT_ROW_TEXT_CAP`]
    /// is exceeded. A no-op if this exact pass (`created_at`) was
    /// already queued on an earlier redraw -- without that check, a
    /// long-running pass whose `end` line still hasn't been read
    /// would queue a fresh, redundant snapshot on every redraw
    /// until it was evicted.
    fn note_pending_state_tokens(
        &mut self,
        path: &str,
        created_at: &str,
        snapshot: StateTokenSnapshot,
    ) {
        if self
            .pending_state_tokens_noted
            .get(path)
            .map(String::as_str)
            == Some(created_at)
        {
            return;
        }
        self.pending_state_tokens_noted
            .insert(path.to_string(), created_at.to_string());
        self.pending_state_tokens
            .entry(path.to_string())
            .or_default()
            .push_back(snapshot);
        self.pending_state_tokens_order.push_back(path.to_string());
        while self.pending_state_tokens_order.len() > KEPT_ROW_TEXT_CAP {
            if let Some(oldest) = self.pending_state_tokens_order.pop_front() {
                if let Some(queue) = self.pending_state_tokens.get_mut(&oldest) {
                    queue.pop_front();
                    if queue.is_empty() {
                        self.pending_state_tokens.remove(&oldest);
                    }
                }
            }
        }
    }

    /// [`Self::pending_state_tokens`]'s own oldest queued snapshot
    /// for `path`, removed (issue #872) -- consulted once, the
    /// moment the matching `end` line finally arrives. Keyed by
    /// path alone, since a real run's own `start` event timestamp
    /// and state's own `created_at` for the same pass are never
    /// the same string.
    fn take_pending_state_tokens(&mut self, path: &str) -> Option<StateTokenSnapshot> {
        let queue = self.pending_state_tokens.get_mut(path)?;
        let snapshot = queue.pop_front()?;
        if queue.is_empty() {
            self.pending_state_tokens.remove(path);
        }
        if let Some(pos) = self
            .pending_state_tokens_order
            .iter()
            .position(|p| p == path)
        {
            self.pending_state_tokens_order.remove(pos);
        }
        Some(snapshot)
    }

    fn sum_overflowed(&mut self, mut pass: StepInterval) {
        let instant = |ts: &str| crate::diff::parse_instant(ts);
        let Some(end) = instant(&pass.end_ts) else {
            return;
        };
        let minute = end.timestamp().div_euclid(60);
        let minute_start = chrono::DateTime::from_timestamp(minute * 60, 0).unwrap_or_default();
        if instant(&pass.start_ts).is_none_or(|start| start < minute_start) {
            pass.start_ts = minute_start.to_rfc3339();
        }
        let step = crate::plan::normalize_pass_segments(&pass.path);
        let has_price = pass.cost_usd.is_some_and(|usd| usd > 0.0);
        let key = (
            step.clone(),
            minute,
            has_price,
            pass.tokens_cached_in.is_some(),
        );
        let Some(sum) = self.overflowed.get_mut(&key) else {
            let first = SummedPasses {
                passes: 1,
                step,
                interval: pass,
            };
            self.overflowed.insert(key, first);
            return;
        };
        fn add<T: std::ops::Add<Output = T>>(sum: &mut Option<T>, more: Option<T>) {
            *sum = match (sum.take(), more) {
                (Some(sum), Some(more)) => Some(sum + more),
                (sum, more) => sum.or(more),
            };
        }
        sum.passes += 1;
        let all = &mut sum.interval;
        if instant(&pass.start_ts) < instant(&all.start_ts) {
            all.start_ts = pass.start_ts;
        }
        if instant(&all.end_ts) < Some(end) {
            all.end_ts = pass.end_ts;
        }
        all.ok &= pass.ok;
        add(&mut all.tokens_sent, pass.tokens_sent);
        add(&mut all.tokens_received, pass.tokens_received);
        add(&mut all.tokens_cached_in, pass.tokens_cached_in);
        add(&mut all.cost_usd, pass.cost_usd);
    }

    /// Pushes a state-sourced interval (`observe`'s own "just finished"
    /// hook) -- or, when `path` already has id-paired event coverage
    /// (issue #780), backfills tokens and cost onto that events-
    /// sourced interval instead, when its own `end` event carried
    /// neither (an engine that doesn't write #860's own token-count
    /// fields on it yet): the state node is the one source that
    /// always has them, whichever source gave the interval its own
    /// timing. A no-op once this exact `(path, created_at)` pass was
    /// already recorded on an earlier redraw.
    fn push_state_interval(
        &mut self,
        path: &str,
        created_at: &str,
        completed_at: &str,
        node: &NodeMeta,
        plan: &PlanTree,
        flat: &BTreeMap<String, NodeMeta>,
    ) {
        // Issue #872: a tool's or container's own tokens are always
        // absent by design (DESIGN.md §1.2), so `0` there is a real
        // reading, not a missing one -- only a prompt or reflector can
        // have an adapter that simply never wrote its counts at all,
        // which must read as unknown (`None`) here too, the same way
        // `step_tokens_so_far` already tells the two apart.
        let (tokens_sent, tokens_received) = if is_prompt_node(node.meta) {
            node_tokens_if_reported(node.meta)
        } else {
            let (sent, received) = node_tokens(node.meta);
            (Some(sent), Some(received))
        };
        let cost_usd = node.meta.get("cost_usd").and_then(Value::as_f64);
        let tokens_cached_in = node_cached_tokens(node.meta).0;
        // The kept-text snapshot is taken here,
        // once per `(path, completed_at)`, regardless of which
        // branch below actually handles this path's own figures --
        // an engine that already writes #860's own token-count
        // fields on its `end` event (so `unfilled_token_intervals`
        // never even gets an entry for this path to pop) still needs
        // its node's own text captured the one time state shows it
        // finished, which the branching below has nothing to do
        // with.
        if self.kept_row_text_recorded.get(path).map(String::as_str) != Some(completed_at) {
            self.kept_row_text_recorded
                .insert(path.to_string(), completed_at.to_string());
            self.note_kept_row_text(path, build_kept_row_text(path, node, plan, flat));
        }
        if self.paths_with_id_events.contains(path) {
            // The matching `end` event already pushed this pass's own
            // `StepInterval` with its timing and no tokens (`None`);
            // `unfilled_token_intervals` names it directly, rather
            // than a scan, popped from the end since an unnamed path
            // reused by concurrent instances can have more than one
            // entry still waiting for its own figures, and the most
            // recently started one is the most likely match for the
            // instance that just finished in state.
            if let Some(index) = self
                .unfilled_token_intervals
                .get_mut(path)
                .and_then(Vec::pop)
            {
                let interval = &mut self.step_intervals[index];
                let tokens_before = (interval.tokens_sent, interval.tokens_received);
                self.seen_cost.remove(interval);
                interval.tokens_sent = tokens_sent;
                interval.tokens_received = tokens_received;
                interval.cost_usd = cost_usd;
                interval.tokens_cached_in = tokens_cached_in;
                self.seen_cost.add(interval);
                if tokens_before != (tokens_sent, tokens_received) {
                    self.backfilled_intervals.push(index);
                }
                if tokens_sent.is_some() {
                    self.note_interval_with_tokens(path, index);
                }
                // Issue #872: this interval was pushed unfilled, so
                // `push_step_interval` never counted it into Totals
                // -- now that its tokens are finally known, counted
                // here instead, exactly once. A prompt that reported
                // nothing adds nothing, same as `push_step_interval`
                // itself would for the same figures.
                self.seen_tokens_sent_total += tokens_sent.unwrap_or(0);
                self.seen_tokens_received_total += tokens_received.unwrap_or(0);
                // Issue #872: noted here too, so a later redraw of
                // this exact, already-backfilled pass (its node still
                // sitting in state, unchanged) finds `open_by_id`
                // empty for this path below and never queues its
                // already-settled figures a second time.
                self.pending_state_tokens_noted
                    .insert(path.to_string(), created_at.to_string());
            } else if self.open_by_id.values().any(|p| p == path) {
                // Issue #872: this pass's own `end` line hasn't been
                // read yet at all -- there is no unfilled interval to
                // backfill above, and its own `start` is still open,
                // so that line really is still coming. Remembered
                // here instead, so a `use` parent with `outputs:`
                // that completes (and drops this child from state)
                // before that line finally arrives doesn't cost it
                // its own figures. Guarded on `open_by_id` rather
                // than reached unconditionally: once this pass's own
                // `end` line has already been read and backfilled
                // above, `open_by_id` no longer has an entry for this
                // path, so a further redraw of the same finished node
                // skips this branch entirely -- without the guard,
                // the next pass reusing this path (a retry, or an
                // unnamed loop) would wrongly take its predecessor's
                // already-settled figures as its own.
                self.note_pending_state_tokens(
                    path,
                    created_at,
                    StateTokenSnapshot {
                        tokens_sent,
                        tokens_received,
                        tokens_cached_in,
                        cost_usd,
                    },
                );
            }
            return;
        }
        let key = (path.to_string(), created_at.to_string());
        if self.recorded_state_intervals.contains(&key) {
            return;
        }
        let again = self.has_state_interval(path);
        let nth = self.count_pass(path, again);
        self.recorded_state_intervals.insert(key);
        let interval = StepInterval {
            path: path.to_string(),
            start_ts: created_at.to_string(),
            end_ts: completed_at.to_string(),
            ok: node.is_ok(),
            tokens_sent,
            tokens_received,
            cost_usd,
            tokens_cached_in,
        };
        self.push_step_interval(interval, nth);
    }

    /// Records `text` for `path` (issue #864), evicting the
    /// least recently finished entry once [`KEPT_ROW_TEXT_CAP`] is
    /// exceeded -- a path already present moves to the back of the
    /// order queue rather than leaving a stale entry there (a retry,
    /// or an unnamed loop's own reused path).
    fn note_kept_row_text(&mut self, path: &str, text: KeptRowText) {
        if let Some(pos) = self.kept_row_text_order.iter().position(|p| p == path) {
            self.kept_row_text_order.remove(pos);
        }
        self.kept_row_text_order.push_back(path.to_string());
        self.kept_row_texts.insert(path.to_string(), text);
        while self.kept_row_text_order.len() > KEPT_ROW_TEXT_CAP {
            if let Some(oldest) = self.kept_row_text_order.pop_front() {
                self.kept_row_texts.remove(&oldest);
            }
        }
    }

    /// [`Self::kept_row_texts`]'s own reading for `path` -- `None`
    /// either because nothing was ever recorded
    /// for it, or because it fell out of the cap since.
    pub fn kept_row_text(&self, path: &str) -> Option<&KeptRowText> {
        self.kept_row_texts.get(path)
    }

    /// Every interval logged so far (issue #649's history record) --
    /// at most [`MAX_STEP_INTERVALS`]; [`RunModel::overflowed_passes`]
    /// has the rest.
    pub fn step_intervals(&self) -> &[StepInterval] {
        &self.step_intervals
    }

    /// The indices in [`Self::step_intervals`] of the intervals whose
    /// tokens changed after they were pushed, in the order they did,
    /// each once: a tool's `end` line has none, so in most runs that is
    /// nearly every step. Only ever grows.
    pub(crate) fn backfilled_intervals(&self) -> &[usize] {
        &self.backfilled_intervals
    }

    /// Every token osi has ever actually seen, summed over every
    /// finished interval it has recorded (issue #857) --
    /// monotonically increasing across a run, never reduced merely
    /// because a `use` child's own node later left the state. A
    /// still-running node has no interval here yet (its own live
    /// estimate, counted separately, covers it instead), so this
    /// never double-counts one still in flight. Reads
    /// [`Self::seen_tokens_sent_total`]/[`Self::seen_tokens_received_total`]
    /// (issue #872) rather than folding `step_intervals` itself,
    /// which stops growing past [`MAX_STEP_INTERVALS`] while a run
    /// this long keeps going.
    pub fn seen_token_totals(&self) -> (u64, u64) {
        (self.seen_tokens_sent_total, self.seen_tokens_received_total)
    }

    /// What every call osi has seen finish cost (issue #950), under the
    /// same rule as [`Self::seen_token_totals`]: a call whose node left
    /// the state still counts.
    pub fn seen_cost(&self) -> SeenCost {
        self.seen_cost
    }

    /// Every cached-input token osi has ever seen for a path that
    /// has since left `flat` entirely (issue #627/#780/#857, a `use`
    /// child with declared `outputs:` chief among them), summed over
    /// every interval recorded for it -- a caller sums `flat`'s own
    /// present nodes separately, so this only ever adds a kept row's
    /// contribution, never a still-present one's a second time. The
    /// same "absent, not a false zero" rule [`node_cached_tokens`]
    /// itself follows: `None` only when nothing kept has ever
    /// reported one.
    pub fn kept_cached_in_total(&self, flat: &BTreeMap<String, NodeMeta>) -> Option<u64> {
        let mut any = false;
        let mut total = 0u64;
        for iv in &self.step_intervals {
            if flat.contains_key(&iv.path) {
                continue;
            }
            if let Some(n) = iv.tokens_cached_in {
                any = true;
                total += n;
            }
        }
        any.then_some(total)
    }

    /// The tokens, sent and received together, of every step recorded
    /// under the container at `path` whose own node has since left
    /// `flat` (issue #934): a `use` with declared `outputs:` keeps no
    /// step of its own in the state once it ends. A step still in
    /// `flat` is never counted here, so a caller can add this to
    /// [`subtree_tokens`] without counting one twice.
    pub fn kept_tokens_under(&self, path: &str, flat: &BTreeMap<String, NodeMeta>) -> u64 {
        self.step_intervals
            .iter()
            .filter(|iv| {
                iv.path
                    .strip_prefix(path)
                    .is_some_and(|rest| rest.starts_with('.'))
                    && !flat.contains_key(&iv.path)
            })
            .map(|iv| iv.tokens_sent.unwrap_or(0) + iv.tokens_received.unwrap_or(0))
            .sum()
    }

    /// The last token figures osi ever actually saw for this exact
    /// path (issue #857) -- a row whose own node has since
    /// left the state (a `use` child that declared `outputs:`)
    /// still reads its last known counts from here, rather than as
    /// if it had never run at all. `None` either because nothing
    /// was ever recorded for this path, or because what was
    /// recorded (an events-sourced interval never backfilled with
    /// state) never actually carried any token figures -- told
    /// apart from a provider genuinely reporting zero, which is
    /// `Some((0, 0))` here, the same "absent, not a false zero"
    /// rule [`node_tokens`] itself follows. The most recent
    /// matching interval wins, for an unnamed loop's own reused
    /// path; a named loop's own `iter_N` paths are each unique
    /// already, so this is unambiguous for them.
    pub fn last_seen_tokens(&self, path: &str) -> Option<(u64, u64)> {
        let &index = self.last_interval_with_tokens_index.get(path)?;
        let iv = &self.step_intervals[index];
        Some((iv.tokens_sent?, iv.tokens_received?))
    }

    /// The last finished interval recorded for this exact path, if
    /// any (issue #857) -- a row's own clock time, same as
    /// [`Self::last_seen_tokens`] for its counts.
    pub fn last_step_interval(&self, path: &str) -> Option<&StepInterval> {
        let &index = self.last_interval_index.get(path)?;
        Some(&self.step_intervals[index])
    }

    /// `step_intervals()[i]`'s own `(start_s, end_s)`, run-relative to
    /// `run_start_ts`, for every `i` -- parsed once per interval and
    /// cached rather than four RFC 3339 timestamps re-parsed (`run_
    /// start_ts` itself included, twice over) on every call, which a
    /// per-frame redraw otherwise did for the whole log each time
    /// (issue #650's events/min strip). A `NaN` entry marks an
    /// interval whose own timestamp fails to parse, which never
    /// happens for a real log -- a caller skips it the same way it
    /// already skips a `duration_seconds` that returned `None`.
    /// Invalidated whole whenever `run_start_ts` itself changes
    /// (never, in practice, once a run has one); otherwise only the
    /// tail past what was already cached is parsed, since `step_
    /// intervals` only ever grows -- returned as a borrow, not a
    /// clone, so a caller iterating the whole log costs nothing
    /// beyond that parse, every frame after the first.
    pub fn step_interval_offsets(&self, run_start_ts: &str) -> std::cell::Ref<'_, [(f64, f64)]> {
        {
            let mut cache = self.interval_offset_cache.borrow_mut();
            if cache.0.as_deref() != Some(run_start_ts) {
                cache.0 = Some(run_start_ts.to_string());
                cache.1.clear();
            }
            if let Ok(start_dt) = chrono::DateTime::parse_from_rfc3339(run_start_ts) {
                for interval in &self.step_intervals[cache.1.len()..] {
                    let offsets = (|| {
                        let s = chrono::DateTime::parse_from_rfc3339(&interval.start_ts).ok()?;
                        let e = chrono::DateTime::parse_from_rfc3339(&interval.end_ts).ok()?;
                        Some((
                            (s - start_dt).num_microseconds()? as f64 / 1_000_000.0,
                            (e - start_dt).num_microseconds()? as f64 / 1_000_000.0,
                        ))
                    })();
                    cache.1.push(offsets.unwrap_or((f64::NAN, f64::NAN)));
                }
            } else {
                cache
                    .1
                    .resize(self.step_intervals.len(), (f64::NAN, f64::NAN));
            }
        }
        std::cell::Ref::map(self.interval_offset_cache.borrow(), |c| c.1.as_slice())
    }

    /// How many passes [`RunModel::step_intervals`] has dropped past
    /// its own cap, in total -- a caller building a history record
    /// folds this whole count into `(other)`.
    pub fn overflowed_total_passes(&self) -> u64 {
        self.overflowed_total_passes
    }

    /// The place at its path of each of [`RunModel::step_intervals`].
    pub(crate) fn places_at_path(&self) -> &[PlaceAtPath] {
        &self.places
    }

    /// The end of the last pass that ended at `path`.
    pub(crate) fn last_end_ts(&self, path: &str) -> Option<&str> {
        let summed = self.overflowed_ends.get(path);
        let end_ts = summed.or_else(|| Some(&self.last_step_interval(path)?.end_ts));
        end_ts.map(String::as_str)
    }

    /// The passes [`RunModel::step_intervals`] has no room for, summed
    /// by step and by the minute they ended in, so there are only as
    /// many of these as the run has steps and minutes.
    pub fn overflowed_passes(&self) -> impl Iterator<Item = &SummedPasses> {
        self.overflowed.values()
    }

    /// `run_start`'s own `config` field (issue #697), when the engine
    /// writes one -- part of the config fallback for an attached run
    /// (the registry entry's own `config`, else this, else the
    /// process arguments, else `None`; see `registry::resolve_attached_config`).
    pub fn run_start_config(&self) -> Option<&str> {
        self.run_start_config.as_deref()
    }

    /// `run_start`'s own `engine` field (issue #649), when `--events`
    /// carried one.
    pub fn run_start_engine(&self) -> Option<&str> {
        self.run_start_engine.as_deref()
    }

    /// `run_start`'s own `label` field (issue #752), already cleaned
    /// -- `None` with no `run_start` seen yet, no `label` on the
    /// line at all, or one that cleaned away to nothing.
    pub fn run_start_label(&self) -> Option<&str> {
        self.run_start_label.as_deref()
    }

    /// Sets [`RunModel::label_hint`] (issue #752) -- called once, by
    /// whichever caller actually launched this run, right after
    /// [`RunModel::new`], from `osi <doc> --label TEXT`'s own
    /// already-[`crate::names::clean_label`]'d value. A no-op with
    /// `None` (no `--label` given).
    pub fn set_label_hint(&mut self, hint: Option<String>) {
        self.label_hint = hint;
    }

    /// `osi <doc> --label TEXT`'s own cleaned value (issue #752), set
    /// by [`RunModel::set_label_hint`] -- the header's own fallback
    /// below [`RunModel::run_start_label`] and the state file's
    /// `runtime.last_run.label`, so a labelled run shows its label
    /// from its very first frame.
    pub fn label_hint(&self) -> Option<&str> {
        self.label_hint.as_deref()
    }

    /// Whether `--events` has actually been flowing at all (any
    /// `start`/`end` line seen) -- the Time screen's events/min
    /// strip reads this to decide between counting logged intervals
    /// and falling back to state's own `created_at`/`completed_at`
    /// (DESIGN.md: "without `--events`, osi counts state's ...
    /// instead and labels the strip `(state)`").
    pub fn has_events(&self) -> bool {
        self.latest_event_ts.is_some()
    }

    /// Backfills every finished node's own tokens and cost (issue
    /// #780) straight from `state`, without `observe`'s own row-
    /// building work -- for every caller that writes history
    /// without ever running the TUI's own redraw loop (`--log`,
    /// `--glance` off a terminal, plain `osi watch`), none of which
    /// ever calls `observe` with state at all, and so would
    /// otherwise write every step with no tokens of its own. Called
    /// right before `HistoryHandle::write`; a no-op with no final
    /// state at all (an abort with nothing to write).
    /// [`Self::start_labels`]'s own reading for `path` -- `None`
    /// before any `start` line this path has seen carried one.
    pub fn start_label(&self, path: &str) -> Option<&str> {
        self.start_labels.get(path).map(String::as_str)
    }

    /// [`Self::pass_labels`]'s own reading for `loop_path`'s pass
    /// `iteration` -- `None` before a `pass` line for that exact
    /// pass has arrived at all (never seen yet, or seen with an
    /// empty label).
    pub fn pass_label(&self, loop_path: &str, iteration: u64) -> Option<&str> {
        self.pass_labels
            .get(loop_path)
            .and_then(|labels| labels.get(&iteration))
            .and_then(|label| label.as_deref())
    }

    pub fn backfill_from_final_state(&mut self, state: Option<&Value>, plan: &PlanTree) {
        let Some(state) = state else {
            return;
        };
        let mut flat = flatten_state(state);
        self.note_saved_nodes(state, &flat, plan);
        flat.retain(|path, _| !self.waiting_saved_nodes.contains(path));
        for (path, node) in &flat {
            if plan.is_report_path(path)
                || (path != "prime" && self.is_report_event_path(path, plan, node.value))
            {
                continue;
            }
            if node.is_running() {
                continue;
            }
            if let (Some(created_at), Some(completed_at)) = (&node.created_at, &node.completed_at) {
                self.push_state_interval(path, created_at, completed_at, node, plan, &flat);
            }
        }
        // `--log` never calls `observe`, and what a run waited is no work there either.
        self.note_questions(state, &flat);
        let ended = |path: &String| (path.clone(), RowStatus::new(StatusKind::Done));
        let mut rows = flat.keys().map(ended).collect();
        self.asked_and_worked = self.work_out_questions(&flat, &mut rows, false);
    }

    /// The run's own start as the instant a node's `created_at` is
    /// compared with. `runtime.last_run.started_at` is taken ahead of
    /// every node; the `run_start` line's `ts` is rounded to the
    /// millisecond, so it only stands in where the state's
    /// `last_run` is missing or belongs to another run.
    fn run_start_instant(&self, state: &Value) -> Option<chrono::DateTime<chrono::FixedOffset>> {
        let last_run = state.pointer("/runtime/last_run");
        let state_run_id = last_run
            .and_then(|r| r.get("run_id"))
            .and_then(Value::as_str);
        let same_run = match self.run_start_id() {
            Some(id) => state_run_id == Some(id),
            None => true,
        };
        last_run
            .filter(|_| same_run)
            .and_then(|r| r.get("started_at"))
            .and_then(Value::as_str)
            .or_else(|| self.run_start_ts())
            .and_then(crate::diff::parse_instant)
    }

    /// Whether the last state [`Self::observe`] read holds nodes an
    /// earlier run created: this run started from a saved state.
    /// Their `created_at` says nothing about this run's own order,
    /// so rows then follow the plan's.
    pub fn has_saved_nodes(&self) -> bool {
        self.has_saved_nodes
    }

    /// Works out, from one state, what [`Self::has_saved_nodes`] and
    /// [`Self::flatten_run_state`] answer until the next one is
    /// observed.
    ///
    /// A resumed run reuses the finished steps ahead of the first one
    /// it starts and runs everything after that one again. So a node
    /// created ahead of the run's own start waits once an earlier
    /// step of the same chain, a `finally:` step's `try` body
    /// included, has started in this run -- its own earlier step, or
    /// one of a container it is inside. A tree container's branches
    /// have no earlier step: the run reuses each finished one on its
    /// own. A tree loop says which of its passes it keeps or goes on in.
    /// Without that (an older engine, or no name) they all run again once it starts.
    /// A saved node whose step events say this run has started is
    /// left out too, plan or no plan: the state read here is older
    /// than that start. With no plan there is no order to go by, and
    /// every other node stays.
    fn note_saved_nodes(
        &mut self,
        state: &Value,
        flat: &BTreeMap<String, NodeMeta>,
        plan: &PlanTree,
    ) {
        let waiting = self.find_saved_nodes(state, flat, plan);
        if self.waiting_saved_nodes != waiting {
            self.changes += 1;
            self.waiting_pass_names.get_mut().clear();
        }
        self.waiting_saved_nodes = waiting;
    }

    /// Notes whether there are saved nodes; the ones still to run again.
    fn find_saved_nodes(
        &mut self,
        state: &Value,
        flat: &BTreeMap<String, NodeMeta>,
        plan: &PlanTree,
    ) -> BTreeSet<String> {
        self.has_saved_nodes = false;
        let Some(run_start) = self.run_start_instant(state) else {
            return BTreeSet::new();
        };
        let created_ahead = |node: &NodeMeta| {
            node.created_at
                .as_deref()
                .and_then(crate::diff::parse_instant)
                .map(|created| created < run_start)
        };
        let saved: Vec<&String> = flat
            .iter()
            .filter(|(path, node)| path.as_str() != "prime" && created_ahead(node) == Some(true))
            .map(|(path, _)| path)
            .collect();
        self.has_saved_nodes = !saved.is_empty();
        self.resumed_at = self
            .resumed_at
            .or(self.has_saved_nodes.then_some(run_start));
        if saved.is_empty() {
            return BTreeSet::new();
        }
        let mut started: BTreeSet<&str> = self.started_at.keys().map(String::as_str).collect();
        started.extend(
            flat.iter()
                .filter(|(_, node)| created_ahead(node) == Some(false))
                .map(|(path, _)| path.as_str()),
        );
        let first_started_pass = first_started_passes(&started);
        let has_begun = |tree_loop: &str, index: u64| {
            let digests = flat
                .get(tree_loop)
                .and_then(|node| node.meta.get("item_digests"));
            digests.is_some_and(|digests| digests[index as usize].is_string())
        };
        let runs_again = |path: &str| {
            let mut step = path;
            while let Some((parent, segment)) = step.rsplit_once('.') {
                let after_a_started_step = match crate::render::pass_index(segment) {
                    Some(index) => {
                        let is_tree = plan
                            .loop_flow_and_concurrency(parent)
                            .is_some_and(|(flow, _)| flow == Flow::Tree);
                        if is_tree {
                            started.contains(parent) && !has_begun(parent, index)
                        } else {
                            first_started_pass
                                .get(parent)
                                .is_some_and(|first| *first < index)
                        }
                    }
                    None => plan
                        .earlier_siblings(&crate::plan::normalize_pass_segments(step))
                        .iter()
                        .filter_map(|sibling| sibling.rsplit('.').next())
                        .any(|name| started.contains(format!("{parent}.{name}").as_str())),
                };
                if after_a_started_step {
                    return true;
                }
                step = parent;
            }
            false
        };
        saved
            .into_iter()
            .filter(|path| started.contains(path.as_str()) || (plan.has_plan() && runs_again(path)))
            .cloned()
            .collect()
    }

    /// Keeps what the nodes say of the `if`s and warnings no event has
    /// told of. A node can leave the state later, with its `use`.
    fn note_what_nodes_say(&mut self, flat: &BTreeMap<String, NodeMeta>, plan: &PlanTree) {
        let mut news = false;
        for path in &self.waiting_saved_nodes {
            news |= self.sightings.forget_state(path);
        }
        for (path, node) in flat {
            let ts = node.created_at.as_deref();
            if let Some(branch) = &node.branch {
                news |= self.sightings.read_branch(path, branch, ts);
            }
            let warning = Some(node.value)
                .filter(|v| v.get("level").and_then(Value::as_str) == Some("warning"))
                .and_then(|v| v.get("message")?.as_str());
            if let Some(message) = warning {
                let is_report = plan.is_report_path(path)
                    || (plan.match_path(path).is_none_or(|m| m.entries.is_empty())
                        && crate::render::is_report_value(node.value));
                if is_report && self.report_at(path).is_none() {
                    news |= self.sightings.read_warning(path, message, ts);
                }
            }
        }
        if news {
            self.changes += 1;
        }
    }

    /// A state other than the last one is about to be shown: the names
    /// read from the last one no longer hold.
    pub fn note_new_state(&mut self) {
        self.changes += 1;
        self.waiting_pass_names.get_mut().clear();
        self.has_unobserved_change = true;
    }

    /// The rows about to be built are folded by these.
    pub(crate) fn note_folding(&mut self, enabled: bool, expanded_quick_steps: &BTreeSet<String>) {
        if self.folding.0 != enabled || self.folding.1 != *expanded_quick_steps {
            self.folding = (enabled, expanded_quick_steps.clone());
            self.last_finished.get_mut().clear();
        }
    }

    /// The newest finished step of a list of `row_count` rows, which
    /// `find` works out once for each new state or event however often
    /// it is drawn. Folding only ever shortens the list, so its length
    /// tells the folded rows from the unfolded ones.
    pub(crate) fn last_finished(
        &self,
        row_count: usize,
        plan: &PlanTree,
        find: impl FnOnce() -> Option<SignalLastFinished>,
    ) -> Option<SignalLastFinished> {
        // A watched run's plan can arrive after its state.
        let rows = (row_count, plan.has_plan());
        if let Some(known) = self.last_finished.borrow().get(&rows) {
            return known.clone();
        }
        let found = find();
        self.last_finished.borrow_mut().insert(rows, found.clone());
        found
    }

    /// Whether `path` holds what an earlier run left there and this
    /// run has yet to run again.
    pub(crate) fn is_waiting_saved_node(&self, path: &str) -> bool {
        self.waiting_saved_nodes.contains(path)
    }

    /// [`crate::pass_name::waiting_pass_name`], rendered once for each
    /// state ([`Self::note_new_state`]) however often it is drawn.
    pub(crate) fn waiting_pass_name(
        &self,
        loop_path: &str,
        index: u64,
        plan: &PlanTree,
        state: &Value,
    ) -> Option<String> {
        // A watched run's plan can arrive after its state.
        if !plan.has_plan() {
            return None;
        }
        let known = |names: &HashMap<u64, Option<String>>| names.get(&index).cloned();
        if let Some(name) = self
            .waiting_pass_names
            .borrow()
            .get(loop_path)
            .and_then(known)
        {
            return name;
        }
        let name = crate::pass_name::waiting_pass_name(loop_path, index, plan, state, self);
        self.waiting_pass_names
            .borrow_mut()
            .entry(loop_path.to_string())
            .or_default()
            .insert(index, name.clone());
        name
    }

    /// [`flatten_state`], without the nodes a resumed run took over
    /// from its saved state and has yet to run again, as of the last
    /// state [`Self::observe`] read. The Flow, the Tape and the
    /// header's counts all read this one map, so such a step reads as
    /// waiting on each of them.
    ///
    /// A named `if` that runs has the branch it said it took this time,
    /// or none before it has (issue #993): in an unnamed loop its node
    /// keeps the last time's until then.
    pub fn flatten_run_state<'a>(&self, state: &'a Value) -> BTreeMap<String, NodeMeta<'a>> {
        let mut flat = flatten_state(state);
        if !self.waiting_saved_nodes.is_empty() {
            flat.retain(|path, _| !self.waiting_saved_nodes.contains(path));
        }
        self.set_branches_of_this_time(&mut flat);
        flat
    }

    /// The branch in a running `if`'s node, as its events tell it. Before
    /// it has decided, a branch there is of an earlier pass, or of the
    /// run this one resumes.
    fn set_branches_of_this_time(&self, flat: &mut BTreeMap<String, NodeMeta>) {
        for path in self.open_paths() {
            let Some(node) = flat.get_mut(path).filter(|n| n.branch.is_some()) else {
                continue;
            };
            let decided_before = self.sightings.decided_at(path) > 0 || self.resumed_at.is_some();
            match self.took.get(path) {
                Some(Took::Then) => node.branch = Some("then".to_string()),
                Some(Took::Else) => node.branch = Some("else".to_string()),
                None if decided_before => node.branch = None,
                Some(Took::Several) | None => {}
            }
        }
    }

    /// Recomputes every row's status from one snapshot, the plan, and
    /// the process's current state. Rows for plan paths with no node in
    /// `state` are still produced; `use: inline`/reflector-generated
    /// paths that have no plan entry are added as rows too, since they
    /// come from `state` alone.
    pub fn observe(
        &mut self,
        state: &Value,
        plan: &PlanTree,
        process: ProcessState,
    ) -> BTreeMap<String, RowStatus> {
        if std::mem::take(&mut self.has_unobserved_change) {
            self.last_finished.get_mut().clear();
        }
        let mut flat = flatten_state(state);
        let waited = std::mem::take(&mut self.waiting_saved_nodes);
        self.note_saved_nodes(state, &flat, plan);
        flat.retain(|path, _| !self.waiting_saved_nodes.contains(path));
        self.set_branches_of_this_time(&mut flat);
        self.note_what_nodes_say(&flat, plan);
        // An event can change which saved nodes wait with no new state.
        if self.phase_nodes_due || waited != self.waiting_saved_nodes {
            self.phase_nodes_due = false;
            let phase_nodes = phase_nodes(&flat, self.run_start_instant(state));
            if phase_nodes != self.phase_nodes {
                self.phase_nodes = phase_nodes;
                self.revision = next_id();
            }
        }
        let mut rows = BTreeMap::new();

        for (path, node) in &flat {
            // #610: a named report writes a state node (#605), but a
            // report never fires start/end and so never becomes a
            // plan row or counts toward effects_planned/effects_done
            // (`plan::record_op_entry`) -- its state node must not
            // become a tree row either, or it reads like a step and
            // changes folding. With a plan, `PlanTree::is_report_path`
            // resolves this exactly, `iter_*`/grafted `use` children
            // included; with none (`osi watch`, a `use: inline:`
            // child), `--events`' own report paths are the
            // only source of truth there is -- `is_report_event_path`
            // only trusts them where the plan has no real entry at
            // that path and the node's own value has the report
            // shape, so a named `if`/`dynamic`/`use` whose first
            // thing is an unnamed report keeps its own row.
            // `prime` itself is excluded here so an unnamed top-level
            // report never hides the root's own real row; the same
            // ambiguity for an unnamed report directly inside some
            // other *named* container with no plan at all is a
            // narrower, accepted gap (#610).
            if plan.is_report_path(path)
                || (path != "prime" && self.is_report_event_path(path, plan, node.value))
            {
                continue;
            }
            let retrying = if node.is_running() {
                let moved = match (self.last_created_at.get(path), &node.created_at) {
                    (Some(prev), Some(now)) => prev != now,
                    _ => false,
                };
                let same_pass_retry =
                    match (self.last_failed_created_at.get(path), &node.created_at) {
                        (Some(failed_ca), Some(now)) => failed_ca == now,
                        _ => false,
                    };
                moved || same_pass_retry
            } else {
                false
            };
            if let Some(created_at) = &node.created_at {
                self.last_created_at
                    .insert(path.clone(), created_at.clone());
            }
            if !node.is_running() {
                if node.error.is_some() {
                    if let Some(created_at) = &node.created_at {
                        self.last_failed_created_at
                            .insert(path.clone(), created_at.clone());
                    }
                } else {
                    self.last_failed_created_at.remove(path);
                }
                // Issue #649's history record: a path whose own pass
                // has no id-paired event (no `--events` at all, or an
                // unnamed `start`/`end`) gets its interval from state
                // alone, captured right here, exactly once per
                // `created_at` -- the only moment a reused (unnamed-
                // loop) path's finished pass is still visible before
                // the next one overwrites it. A path that *does* have
                // id-paired events instead backfills tokens and cost
                // onto the matching events-sourced interval here
                // (issue #780): an `end` event alone never carries
                // either.
                if let (Some(created_at), Some(completed_at)) =
                    (&node.created_at, &node.completed_at)
                {
                    self.push_state_interval(path, created_at, completed_at, node, plan, &flat);
                }
            }

            let kind = if node.is_running() {
                match &process {
                    ProcessState::Running | ProcessState::Paused => StatusKind::Running,
                    ProcessState::Exited {
                        interrupted: true, ..
                    } => StatusKind::Cancelled,
                    ProcessState::Exited {
                        interrupted: false, ..
                    } => StatusKind::Aborted,
                }
            } else if node.is_ok() {
                StatusKind::Done
            } else {
                classify_failure(path, plan)
            };

            rows.insert(
                path.clone(),
                RowStatus {
                    kind,
                    skip_reason: None,
                    retrying,
                },
            );
        }

        if plan.has_plan() {
            for path in plan.all_paths() {
                if rows.contains_key(path.as_str()) {
                    continue;
                }
                // A named loop's body is listed once per compiled
                // pass *template* (`display_path` renders every `Pass`
                // segment as the literal string `iter_*`, DESIGN.md
                // §5's path-display ask) — `match_path` can never match
                // that literal text back against a real `iter_N`
                // segment, so seeding a row for the template itself
                // here would only ever leave a stale `Pending` row
                // beside the real per-pass rows observation produces,
                // so it's skipped below once any real pass already
                // exists. Before the loop's first dispatch, though
                // (issue #678's Starting/Failed states), its own
                // eventual passes still read ahead like any other
                // un-dispatched leaf, which needs a row of its own
                // per pass, not the compiled template's -- inserted
                // once the loop's own total resolves (a state node's
                // own `progress.total`, or a plain `each.in` against
                // the run's own input), each exactly the loop
                // container's own status (Pending, or Skipped with
                // its own reason, never re-derived through `infer_
                // absent` on a synthetic path whose `earlier_siblings`/
                // `branch_alternates` lookup is keyed by this same
                // template string, not a concrete pass's own).
                if let Some((loop_path, suffix)) = path.split_once(".iter_*.") {
                    let prefix = format!("{loop_path}.");
                    let has_real_pass = flat.keys().any(|p| {
                        p.strip_prefix(prefix.as_str())
                            .and_then(|rest| rest.split('.').next())
                            .is_some_and(|seg| {
                                seg.strip_prefix("iter_").is_some_and(|n| {
                                    !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())
                                })
                            })
                    });
                    // A `while` loop's own `progress.total` is its
                    // `max_iterations` bound, not a real pass count
                    // (issue #857) -- only an `each` loop's total
                    // is known up front, so only an `each` loop gets rows
                    // padded ahead of its own dispatched passes.
                    if !has_real_pass && plan.loop_is_each(loop_path) {
                        let total = flat
                            .get(loop_path)
                            .and_then(|n| n.progress_total)
                            .or_else(|| plan.resolve_each_len(loop_path, state));
                        if let Some(total) = total {
                            let loop_status = self.infer_absent(loop_path, &flat, plan);
                            for i in 0..total {
                                rows.entry(format!("{loop_path}.iter_{i}.{suffix}"))
                                    .or_insert_with(|| loop_status.clone());
                            }
                        }
                    }
                    continue;
                }
                rows.insert(path.clone(), self.infer_absent(path, &flat, plan));
            }
        }

        // DESIGN.md §2.1's "With events (exact)" table overrides the
        // state-only rules above wherever `--events` has an answer for
        // a path — including a tree branch or `use` child never visible
        // in state at all while it runs (§1.4), which the loops above
        // never produce a row for in the first place.
        for path in self.event_paths() {
            let kind = match self.event_status(&path) {
                Some(EventOutcome::Open) => match &process {
                    ProcessState::Running | ProcessState::Paused => StatusKind::Running,
                    // No `run_end` ever cancelled this open start
                    // (`event_status` would have said `Cancelled`
                    // instead), yet the process has already exited:
                    // DESIGN.md §2.1's "no run_end and the process
                    // exited" rule.
                    ProcessState::Exited { .. } => StatusKind::Aborted,
                },
                Some(EventOutcome::Cancelled) => StatusKind::Cancelled,
                Some(EventOutcome::Done) => StatusKind::Done,
                Some(EventOutcome::Failed(_)) => classify_failure(&path, plan),
                None => continue,
            };
            rows.insert(
                path,
                RowStatus {
                    kind,
                    skip_reason: None,
                    retrying: false,
                },
            );
        }

        self.note_questions(state, &flat);
        if process == ProcessState::Paused {
            self.nothing_works(&mut rows);
        }
        let is_going = matches!(process, ProcessState::Running | ProcessState::Paused);
        let asked_and_worked = self.work_out_questions(&flat, &mut rows, is_going);
        if asked_and_worked != self.asked_and_worked {
            if asked_and_worked.phases_waited_ms() != self.asked_and_worked.phases_waited_ms() {
                self.revision = next_id();
            }
            self.asked_and_worked = asked_and_worked;
        }
        rows
    }

    /// When a question was open, and when something worked, in milliseconds
    /// since 1970. Empty for a run that never waited for a person.
    pub fn asked_and_worked(&self) -> &AskedAndWorked {
        &self.asked_and_worked
    }

    /// Every question that somebody had to wait for, the open ones included.
    pub fn questions(&self) -> impl Iterator<Item = &Asked> {
        // A state can be behind the events, which have them all.
        let in_state = self.asked_in_state.values();
        let in_state = in_state.filter(|_| self.asked_by_events.is_empty());
        self.asked_by_events.iter().chain(in_state)
    }

    fn close_questions(&mut self, path: &str, start: Option<i64>, ts: &str) {
        for asked in &mut self.asked_by_events {
            let is_it = asked.start == start && asked.path == path;
            if is_it && asked.over_at.is_none() {
                asked.over_at = Some(ts.to_string());
            }
        }
    }

    fn note_questions(&mut self, state: &Value, flat: &BTreeMap<String, NodeMeta>) {
        let of_state = flat.iter().filter_map(|(path, node)| {
            let question = StepQuestion::of(node.meta)?;
            let over_at = question.answered_at().or(node.completed_at.as_deref());
            Some((path, question.id()?, question.asked_at()?, over_at))
        });
        let of_state: Vec<_> = of_state.collect();
        let start = match of_state.is_empty() {
            true => return,
            false => self.run_start_instant(state),
        };
        for (path, id, asked_at, over_at) in of_state {
            // An earlier run asked it, and this one has gone on from there.
            let is_older = crate::diff::parse_instant(asked_at) < start;
            if start.is_some() && is_older {
                continue;
            }
            let asked = Asked {
                path: path.clone(),
                start: None,
                asked_at: asked_at.to_string(),
                over_at: over_at.map(str::to_string),
            };
            self.asked_in_state.insert(id.to_string(), asked);
        }
    }

    /// What was cut off begins again when the run goes on. What is around an open question stays.
    fn nothing_works(&self, rows: &mut BTreeMap<String, RowStatus>) {
        let open = self.questions().filter(|asked| asked.over_at.is_none());
        let open: Vec<&str> = open.map(|asked| asked.path.as_str()).collect();
        for (path, row) in rows.iter_mut() {
            let mut open = open.iter();
            if row.kind.may_be_running() && !open.any(|asks| questions::is_in(asks, path)) {
                *row = RowStatus::new(StatusKind::Pending);
            }
        }
    }

    /// Also gives the steps that wait for a person their status, and what is
    /// around them and nothing that works.
    fn work_out_questions(
        &self,
        flat: &BTreeMap<String, NodeMeta>,
        rows: &mut BTreeMap<String, RowStatus>,
        is_going: bool,
    ) -> AskedAndWorked {
        let (mut asked_spans, mut worked) = (Vec::new(), Vec::new());
        let mut asks: BTreeSet<&str> = BTreeSet::new();
        for asked in self.questions() {
            asks.insert(&asked.path);
            let over = asked.over_at.as_deref().map(epoch_ms);
            if let (Some(from), Some(to)) = (
                epoch_ms(&asked.asked_at),
                over.map_or(Some(None), |to| to.map(Some)),
            ) {
                asked_spans.push((asked.path.clone(), (from, to)));
            }
        }
        if asks.is_empty() {
            return AskedAndWorked::default();
        }
        // The end of the run closes what the last state still has open.
        let open: BTreeSet<&str> = match is_going {
            true => {
                let open = self.questions().filter(|asked| asked.over_at.is_none());
                open.map(|asked| asked.path.as_str()).collect()
            }
            false => BTreeSet::new(),
        };
        let knows_starts = self.has_events();
        let is_now = |kind: StatusKind| match knows_starts {
            true => kind == StatusKind::Running,
            false => kind.may_be_running(),
        };
        let going: Vec<StepNow> = rows
            .iter()
            .filter(|(_, row)| is_now(row.kind))
            .map(|(path, _)| StepNow {
                path,
                asks: open.contains(path.as_str()),
            })
            .collect();
        let working: BTreeSet<String> = questions::working(&going)
            .into_iter()
            .map(str::to_string)
            .collect();
        for path in &working {
            let node = flat.get(path).and_then(|node| node.created_at.as_deref());
            let started = self.event_started_at(path).or(node);
            if let Some(from) = started.and_then(epoch_ms) {
                worked.push((path.clone(), (from, None)));
            }
        }
        let around: BTreeSet<&str> = self
            .step_intervals
            .iter()
            .map(|it| it.path.as_str())
            .collect();
        let is_around = |path: &str| {
            let inside = format!("{path}.");
            let is_inside = |other: Option<&str>| other.is_some_and(|it| it.starts_with(&inside));
            is_inside(around.range(inside.as_str()..).next().copied())
                || is_inside(
                    rows.range(inside.clone()..)
                        .next()
                        .map(|(path, _)| path.as_str()),
                )
        };
        for step in &self.step_intervals {
            if asks.contains(step.path.as_str()) || is_around(&step.path) {
                continue;
            }
            if let Some((from, to)) = epoch_ms(&step.start_ts).zip(epoch_ms(&step.end_ts)) {
                worked.push((step.path.clone(), (from, Some(to))));
            }
        }
        for (path, row) in rows.iter_mut() {
            let mut open = open.iter();
            if row.kind.may_be_running() && open.any(|asks| questions::is_in(asks, path)) {
                let inside = working.range(path.clone()..).next();
                if !inside.is_some_and(|other| questions::is_in(other, path)) {
                    row.kind = StatusKind::Asks;
                }
            }
        }
        AskedAndWorked::new(asked_spans, worked)
    }

    /// DESIGN.md §2.1 rule 1 / §2.2: a plan path with no node at all.
    fn infer_absent(
        &self,
        path: &str,
        flat: &BTreeMap<String, NodeMeta>,
        plan: &PlanTree,
    ) -> RowStatus {
        let Some(m) = plan.match_path(path) else {
            return RowStatus::new(StatusKind::Pending);
        };
        let Some(entry) = m.entries.first() else {
            return RowStatus::new(StatusKind::Pending);
        };

        if !entry.enabled {
            return RowStatus::skipped(SkipReason::Disabled);
        }

        // An unnamed `if`'s own branches have no node to
        // report `meta.branch` from the way a *named* if's own does —
        // but once any path on the *other* side has a real node, this
        // one, still absent, is definitely the branch that didn't run,
        // not merely one the chain-flow heuristic below hasn't caught
        // up to yet.
        if plan
            .branch_alternates(path)
            .iter()
            .any(|alt| flat.contains_key(alt))
        {
            return RowStatus::skipped(SkipReason::UntakenBranch);
        }
        match self.named_if_side(path, flat, plan) {
            Some(IfSide::NotTaken) => return RowStatus::skipped(SkipReason::UntakenBranch),
            Some(IfSide::Waits) => return RowStatus::new(StatusKind::Pending),
            Some(IfSide::Taken) | None => {}
        }

        // An ancestor is complete and this path never appeared: skipped,
        // with a reason taken from the nearest complete ancestor
        // (DESIGN.md §2.2). A parent with no node yet either defers to
        // its own inferred status, recursively.
        if let Some(parent) = parent_path(path) {
            if let Some(parent_node) = flat.get(&parent) {
                // An `if` whose condition failed under `on_error:
                // continue` runs its `else` with a node that reads as
                // ended, and so does one pass of several at one path.
                if !parent_node.is_running() && !self.is_open(&parent) {
                    return self.skip_reason_for(parent_node);
                }
            } else if plan.match_path(&parent).is_some() {
                return self.infer_absent(&parent, flat, plan);
            }
        }

        // Chain-flow heuristic (DESIGN.md §2.1 rule 1): the enclosing
        // container is still running (or is the root itself), *and*
        // every earlier sibling in that same chain is already done one
        // way or another — otherwise this node hasn't been reached yet
        // regardless of what the container is doing, and is simply
        // Pending -- the bound below must not skip the sibling check
        // and call every such node LikelyRunning regardless.
        if entry.parent_flow == Some(Flow::Chain)
            && plan
                .earlier_siblings(path)
                .iter()
                .all(|sibling| self.sibling_is_complete(sibling, flat, plan))
        {
            if let Some(parent) = parent_path(path) {
                if flat.get(&parent).is_none_or(|n| n.is_running()) {
                    return RowStatus::new(StatusKind::LikelyRunning);
                }
            } else {
                return RowStatus::new(StatusKind::LikelyRunning);
            }
        }

        // Tree-flow rule (DESIGN.md §2.1 rule 4): an unfinished child of
        // a *running* tree container is running or queued, and the two
        // can't be told apart from state alone. Unlike the chain-flow
        // heuristic above, a container that hasn't even started yet
        // (absent from state) leaves its children merely pending — tree
        // dynamics/`each` loops do write their own node promptly (§1.3),
        // so its total absence is a real signal, not a write-lag gap.
        if entry.parent_flow == Some(Flow::Tree) {
            if let Some(parent) = parent_path(path) {
                if flat.get(&parent).is_some_and(NodeMeta::is_running) {
                    return RowStatus::new(StatusKind::RunningOrQueued);
                }
            }
        }

        RowStatus::new(StatusKind::Pending)
    }

    /// Where `path` stands in the named `if` it is a step of, while that
    /// `if` runs (issue #993). `None` when it is a step of none, when the
    /// `if` has ended, and when nothing tells: passes of an unnamed tree
    /// loop run at one path at once, each with a decision of its own.
    fn named_if_side(
        &self,
        path: &str,
        flat: &BTreeMap<String, NodeMeta>,
        plan: &PlanTree,
    ) -> Option<IfSide> {
        let (parent, step) = path.rsplit_once('.')?;
        let step = plan.named_if_step(parent, step)?;
        let took_else = if self.is_open(parent) {
            match self.took.get(parent) {
                None => return Some(IfSide::Waits),
                Some(Took::Several) => return None,
                Some(took) => *took == Took::Else,
            }
        } else {
            let node = flat.get(parent).filter(|node| node.is_running())?;
            node.branch.as_deref()? == "else"
        };
        // A name in both branches is one path, whichever runs.
        let taken = if took_else {
            step.in_else
        } else {
            step.in_then
        };
        Some(match taken {
            false => IfSide::NotTaken,
            true if step.shared => IfSide::Waits,
            true => IfSide::Taken,
        })
    }

    /// Whether `sibling` has finished one way or another — done,
    /// failed, or skipped — so a later chain sibling could plausibly
    /// have started (DESIGN.md §2.1 rule 1). Recurses through
    /// `infer_absent` for a sibling that hasn't appeared in state at
    /// all yet, rather than treating "absent" as automatically
    /// incomplete: a *disabled* or branch-skipped sibling never gets a
    /// node either, and still lets the chain move on.
    fn sibling_is_complete(
        &self,
        sibling: &str,
        flat: &BTreeMap<String, NodeMeta>,
        plan: &PlanTree,
    ) -> bool {
        if let Some(node) = flat.get(sibling) {
            // `on_error: continue`, as in `infer_absent`.
            let still_runs = node.error.is_some() && self.is_open(sibling);
            return !node.is_running() && !still_runs;
        }
        matches!(
            self.infer_absent(sibling, flat, plan).kind,
            StatusKind::Skipped | StatusKind::Done | StatusKind::Failed | StatusKind::FailedHandled
        )
    }

    /// DESIGN.md §2.2, from a complete ancestor's own node: an untaken
    /// `if` branch (`meta.branch` names the other side), a chain
    /// sibling's failure (`meta.error` set), or no more specific reason
    /// available from state alone.
    fn skip_reason_for(&self, parent_node: &NodeMeta) -> RowStatus {
        if parent_node.branch.is_some() {
            return RowStatus::skipped(SkipReason::UntakenBranch);
        }
        if parent_node.error.is_some() {
            return RowStatus::skipped(SkipReason::NotReached);
        }
        RowStatus::skipped(SkipReason::Unknown)
    }
}

impl Default for RunModel {
    fn default() -> Self {
        Self::new()
    }
}

/// The lowest pass index of each loop with a step in `started`.
fn first_started_passes(started: &BTreeSet<&str>) -> BTreeMap<String, u64> {
    let mut first: BTreeMap<String, u64> = BTreeMap::new();
    for path in started {
        let mut step = *path;
        while let Some((parent, segment)) = step.rsplit_once('.') {
            if let Some(index) = crate::render::pass_index(segment) {
                first
                    .entry(parent.to_string())
                    .and_modify(|lowest| *lowest = (*lowest).min(index))
                    .or_insert(index);
            }
            step = parent;
        }
    }
    first
}

/// What a named `if` said it took.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Took {
    Then,
    Else,
    /// Started again at one path before it had ended.
    Several,
}

/// Where a step stands in the named `if` around it.
enum IfSide {
    Taken,
    NotTaken,
    /// Nothing says that it runs before its own `start` does: the `if`
    /// has not decided, or two of one name share the path.
    Waits,
}

fn parent_path(path: &str) -> Option<String> {
    path.rsplit_once('.').map(|(parent, _)| parent.to_string())
}

/// `failed` or `failed (handled)`, from the plan's own `on_error`
/// (DESIGN.md §2.1 rule 3 and the events table's matching row) —
/// shared between the state-only path and the events overlay so the
/// two rules can't drift apart.
fn classify_failure(path: &str, plan: &PlanTree) -> StatusKind {
    match plan.match_path(path).and_then(|m| m.entries.first()) {
        Some(entry)
            if matches!(
                entry.on_error,
                electricity_bytecode::OnError::Skip | electricity_bytecode::OnError::Continue
            ) =>
        {
            StatusKind::FailedHandled
        }
        _ => StatusKind::Failed,
    }
}

/// Status of the run as a whole (DESIGN.md §2.1 rule 7), shared by
/// the TUI header, the plain `--log` summary and `osi watch`: all
/// three derive the same answer from the same inputs, rather than
/// each guessing from `prime.meta.error` on its own.
///
/// - Running while the process is alive.
/// - An **ended** run (`runtime.last_run.completed_at` set): `ok` if
///   `prime.meta.error` is `null`, **cancelled** if it starts with
///   `"Interrupted"`, otherwise **failed** (`ended_outcome`).
/// - A process exited with no ended state: **failed** only when the
///   caller's `likely_failed` and `has_failure_reason` both hold
///   (a real pre-execution validation failure); otherwise **aborted**
///   (a second signal, SIGKILL, a crash: no final write).
pub fn run_status(state: Option<&Value>, process: ProcessState) -> RunStatus {
    match process {
        ProcessState::Running => RunStatus::Running,
        ProcessState::Paused => RunStatus::Paused,
        ProcessState::Exited {
            likely_failed,
            has_failure_reason,
            ..
        } => {
            if let Some(state) = state {
                if run_ended(state) {
                    return match ended_outcome(state) {
                        EndedOutcome::Ok => RunStatus::Ok,
                        EndedOutcome::Cancelled => RunStatus::Cancelled,
                        EndedOutcome::Failed => RunStatus::Failed,
                    };
                }
            }
            if likely_failed && has_failure_reason {
                RunStatus::Failed
            } else {
                RunStatus::Aborted
            }
        }
    }
}

/// A test fixture's own `Value`, kept alive for the rest of the test
/// process, for a test to build a [`NodeMeta`] that borrows it.
#[cfg(test)]
pub(crate) fn test_value(value: Value) -> &'static Value {
    Box::leak(Box::new(value))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::observe::Event;
    use serde_json::json;

    /// A `pass` line's own `iteration` is read straight off an
    /// events file -- nothing trusts it to be small. A pass label
    /// keyed by it must cost one map entry, never an allocation or
    /// an index sized to the value itself.
    #[test]
    fn pass_label_survives_a_huge_iteration_without_allocating_or_panicking() {
        let mut model = RunModel::new();
        model.observe_event(&Event::Pass {
            ts: "2026-01-01T00:00:00Z".to_string(),
            path: "prime.drafts".to_string(),
            iteration: u64::MAX,
            label: "roof".to_string(),
        });
        model.observe_event(&Event::Pass {
            ts: "2026-01-01T00:00:01Z".to_string(),
            path: "prime.drafts".to_string(),
            iteration: 1_000_000_000_000,
            label: "wall".to_string(),
        });
        assert_eq!(model.pass_label("prime.drafts", u64::MAX), Some("roof"));
        assert_eq!(
            model.pass_label("prime.drafts", 1_000_000_000_000),
            Some("wall")
        );
        assert_eq!(model.pass_label("prime.drafts", 0), None);
    }

    #[test]
    fn agent_live_parses_every_documented_field() {
        let live = AgentLive::from_value(&json!({
            "v": 1,
            "engine": "pi",
            "model": "sonnet",
            "session_id": "s1",
            "transcript": "/tmp/t.jsonl",
            "attempt": 1,
            "phase": "turn",
            "started_at": "2026-10-08T11:46:43Z",
            "updated_at": "2026-10-08T11:52:55Z",
            "turns": 14,
            "tool_calls": 31,
            "tools": {"bash": {"calls": 3, "ms": 1200}},
            "current_tool": {"name": "bash", "started_at": "2026-10-08T11:52:30Z"},
            "tokens_sent": 2100000,
            "tokens_received": 18000,
            "cost_usd": 1.10,
            "tokens_cached_in": 2000000,
            "tokens_cache_write": 50000,
            "context_tokens": 142000,
            "context_window": 200000,
            "turn_tokens": [100, 200, 300],
            "files_changed": 3,
            "lines_added": 12,
            "lines_removed": 3
        }))
        .unwrap();
        assert_eq!(live.engine, Some("pi".to_string()));
        assert_eq!(live.model, Some("sonnet".to_string()));
        assert_eq!(live.turns, Some(14));
        assert_eq!(live.tool_calls, Some(31));
        assert_eq!(
            live.tools.get("bash"),
            Some(&AgentLiveToolUsage { calls: 3, ms: 1200 })
        );
        assert_eq!(
            live.current_tool,
            Some(AgentLiveCurrentTool {
                name: "bash".to_string(),
                started_at: "2026-10-08T11:52:30Z".to_string()
            })
        );
        assert_eq!(live.tokens_sent, Some(2_100_000));
        assert_eq!(live.tokens_received, Some(18_000));
        assert_eq!(live.cost_usd, Some(1.10));
        assert_eq!(live.tokens_cached_in, Some(2_000_000));
        assert_eq!(live.context_tokens, Some(142_000));
        assert_eq!(live.context_window, Some(200_000));
        assert_eq!(live.turn_tokens, vec![100, 200, 300]);
        assert_eq!(live.files_changed, Some(3));
        assert_eq!(live.lines_added, Some(12));
        assert_eq!(live.lines_removed, Some(3));
        assert_eq!(live.earlier_attempts, None);
    }

    /// `docs/plugins/agent.md`: a figure the CLI doesn't report live
    /// (Claude Code's `tokens_received`/`cost_usd`) is absent from
    /// `meta.live` entirely, not written as `0` -- parsing must leave
    /// it `None`, the one shape a front end reads as a dash rather
    /// than a real zero.
    #[test]
    fn a_figure_not_reported_live_parses_as_none_not_zero() {
        let live = AgentLive::from_value(&json!({
            "engine": "claude_code",
            "tokens_sent": 1600,
            "tokens_received": null,
            "cost_usd": null
        }))
        .unwrap();
        assert_eq!(live.tokens_sent, Some(1600));
        assert_eq!(live.tokens_received, None);
        assert_eq!(live.cost_usd, None);
    }

    /// An unknown context window (DESIGN.md: "with no window known,
    /// osi shows context 142 kt with no bar") parses as a present
    /// `context_tokens` and an absent `context_window`.
    #[test]
    fn an_unknown_context_window_parses_as_none() {
        let live = AgentLive::from_value(&json!({"context_tokens": 142000})).unwrap();
        assert_eq!(live.context_tokens, Some(142_000));
        assert_eq!(live.context_window, None);
    }

    #[test]
    fn earlier_attempts_is_present_from_the_second_attempt_on() {
        let live = AgentLive::from_value(&json!({
            "attempt": 2,
            "earlier_attempts": {"tokens_sent": 500, "tokens_received": 40}
        }))
        .unwrap();
        assert_eq!(live.attempt, Some(2));
        assert_eq!(
            live.earlier_attempts,
            Some(AgentLiveEarlierAttempts {
                tokens_sent: Some(500),
                tokens_received: Some(40)
            })
        );
    }

    #[test]
    fn is_recent_is_true_within_5_seconds_and_false_beyond_it() {
        let live = AgentLive {
            updated_at: Some("2026-10-08T11:52:50Z".to_string()),
            ..Default::default()
        };
        assert!(live.is_recent("2026-10-08T11:52:55Z"));
        assert!(!live.is_recent("2026-10-08T11:53:01Z"));
    }

    /// Issue #637's own interrupted-run rule: a leftover `meta.live`
    /// with no further heartbeat reads as stopped, never as running,
    /// once enough time has passed -- `is_recent` alone is what a
    /// front end checks, with no need to know anything about the
    /// run's own process state.
    #[test]
    fn an_interrupted_runs_stale_live_summary_is_not_recent() {
        let live = AgentLive {
            updated_at: Some("2026-10-08T11:46:43Z".to_string()),
            ..Default::default()
        };
        assert!(!live.is_recent("2026-10-08T11:52:55Z"));
    }

    /// Issue #952: past the recent window a record has a quiet time,
    /// whole seconds under a minute.
    #[test]
    fn quiet_s_starts_after_the_recent_window_and_reads_in_whole_seconds() {
        let live = AgentLive {
            updated_at: Some("2026-10-08T11:52:50Z".to_string()),
            ..AgentLive::default()
        };
        assert_eq!(live.quiet_s("2026-10-08T11:52:55Z"), None);
        assert_eq!(live.quiet_s("2026-10-08T11:53:31Z"), Some(41.0));
        assert_eq!(AgentLive::default().quiet_s("2026-10-08T11:53:31Z"), None);
        assert_eq!(agent_quiet_text(41.7), "quiet 41s");
        assert_eq!(agent_quiet_text(65.0), "quiet 1m05s");
    }

    #[test]
    fn is_recent_is_false_with_no_updated_at_at_all() {
        let live = AgentLive::default();
        assert!(!live.is_recent("2026-10-08T11:52:55Z"));
    }

    fn agent_node(meta_extra: Value) -> NodeMeta<'static> {
        let mut meta = json!({
            "created_at": "2026-10-08T11:46:43Z", "completed_at": null, "provider": "agent"
        });
        for (k, v) in meta_extra.as_object().unwrap() {
            meta.as_object_mut().unwrap().insert(k.clone(), v.clone());
        }
        NodeMeta::from_object(&Value::Null, test_value(meta))
    }

    /// Issue #702's rule 1: a running agent's own `meta.live.
    /// tokens_sent`/`tokens_received` are read exact, never an
    /// estimate, and flagged `live`.
    #[test]
    fn step_tokens_so_far_reads_a_running_agents_live_totals_as_live() {
        let node = agent_node(json!({"live": {
            "engine": "pi", "updated_at": "2026-10-08T11:46:50Z",
            "tokens_sent": 2100, "tokens_received": 40
        }}));
        let model = RunModel::new();
        let figures =
            step_tokens_so_far(Some(&node), "prime.fixer", &model, "2026-10-08T11:46:51Z");
        assert_eq!(figures.tokens_sent, Some(2100));
        assert_eq!(figures.tokens_received, Some(40));
        assert!(figures.live);
        assert_eq!(figures.total(), Some(2140));
    }

    /// Claude Code never reports `tokens_received` live (`docs/
    /// plugins/agent.md`) -- `step_tokens_so_far` must leave it
    /// `None`, never `0`, while still totalling the known half.
    #[test]
    fn step_tokens_so_far_leaves_claude_codes_null_received_as_none() {
        let node = agent_node(json!({"live": {
            "engine": "claude_code", "updated_at": "2026-10-08T11:46:50Z",
            "tokens_sent": 1600, "tokens_received": null
        }}));
        let model = RunModel::new();
        let figures =
            step_tokens_so_far(Some(&node), "prime.fixer", &model, "2026-10-08T11:46:51Z");
        assert_eq!(figures.tokens_sent, Some(1600));
        assert_eq!(figures.tokens_received, None);
        assert_eq!(figures.total(), Some(1600));
    }

    /// Issue #702's rule 1: a stale leftover `meta.live` (an
    /// interrupted session, `updated_at` more than 5 seconds behind
    /// `now`) still gives its own last known figures, just not
    /// flagged `live` any more.
    #[test]
    fn step_tokens_so_far_gives_a_stale_leftovers_last_figures_not_live() {
        let node = agent_node(json!({"live": {
            "engine": "pi", "updated_at": "2026-10-08T11:46:44Z",
            "tokens_sent": 2100, "tokens_received": 40
        }}));
        let model = RunModel::new();
        let figures =
            step_tokens_so_far(Some(&node), "prime.fixer", &model, "2026-10-08T11:52:55Z");
        assert_eq!(figures.tokens_sent, Some(2100));
        assert_eq!(figures.tokens_received, Some(40));
        assert!(!figures.live);
    }

    /// Once the step has finished, its exact `node_tokens` pair wins
    /// over anything `meta.live` once said, and is never flagged
    /// `live` any more.
    #[test]
    fn step_tokens_so_far_reads_a_finished_agents_exact_totals() {
        let meta = json!({
            "created_at": "2026-10-08T11:46:43Z", "completed_at": "2026-10-08T11:46:58Z",
            "provider": "agent", "tokens_sent_total": 11550, "tokens_received_total": 130
        });
        let node = NodeMeta::from_object(&Value::Null, &meta);
        let model = RunModel::new();
        let figures =
            step_tokens_so_far(Some(&node), "prime.fixer", &model, "2026-10-08T11:46:59Z");
        assert_eq!(figures.tokens_sent, Some(11550));
        assert_eq!(figures.tokens_received, Some(130));
        assert!(!figures.live);
    }

    /// Issue #627/#780: a finished node's own `meta.tokens_cached_in`
    /// comes along with its exact totals.
    #[test]
    fn step_tokens_so_far_reads_a_finished_nodes_cached_input() {
        let meta = json!({
            "created_at": "2026-10-08T11:46:43Z", "completed_at": "2026-10-08T11:46:58Z",
            "tokens_sent": 24_900_000, "tokens_received": 125_000,
            "tokens_cached_in": 24_600_000
        });
        let node = NodeMeta::from_object(&Value::Null, &meta);
        let model = RunModel::new();
        let figures = step_tokens_so_far(Some(&node), "prime.gate", &model, "2026-10-08T11:46:59Z");
        assert_eq!(figures.tokens_cached_in, Some(24_600_000));
    }

    /// Issue #872: a finished prompt whose adapter never wrote
    /// `tokens_sent`/`tokens_received` at all reads unknown, never a
    /// false `0`/`0` the way a tool's or container's own absent
    /// tokens (always `0` by design) correctly do.
    #[test]
    fn step_tokens_so_far_leaves_a_finished_prompts_never_reported_tokens_as_none() {
        let meta = json!({
            "created_at": "2026-10-08T11:46:43Z", "completed_at": "2026-10-08T11:46:58Z",
            "adapter": "scripted", "model": "m", "prompt_chars": 5
        });
        let node = NodeMeta::from_object(&Value::Null, &meta);
        let model = RunModel::new();
        let figures = step_tokens_so_far(Some(&node), "prime.ask", &model, "2026-10-08T11:46:59Z");
        assert_eq!(figures.tokens_sent, None);
        assert_eq!(figures.tokens_received, None);
        assert_eq!(figures.total(), None);
    }

    /// Issue #627/#780: a running agent's own live `meta.live.
    /// tokens_cached_in` comes along with its live totals, the same
    /// way `tokens_sent`/`tokens_received` already do.
    #[test]
    fn step_tokens_so_far_reads_a_running_agents_live_cached_input() {
        let node = agent_node(json!({"live": {
            "engine": "pi", "updated_at": "2026-10-08T11:46:50Z",
            "tokens_sent": 2100, "tokens_received": 40, "tokens_cached_in": 1800
        }}));
        let model = RunModel::new();
        let figures =
            step_tokens_so_far(Some(&node), "prime.fixer", &model, "2026-10-08T11:46:51Z");
        assert_eq!(figures.tokens_cached_in, Some(1800));
    }

    #[test]
    fn step_tokens_so_far_is_default_for_a_step_with_nothing_at_all() {
        let model = RunModel::new();
        let figures = step_tokens_so_far(None, "prime.unseen", &model, "2026-10-08T11:46:59Z");
        assert_eq!(figures, StepTokensSoFar::default());
        assert_eq!(figures.total(), None);
    }

    #[test]
    fn a_non_object_meta_live_value_parses_as_none() {
        assert_eq!(AgentLive::from_value(&Value::Null), None);
        assert_eq!(AgentLive::from_value(&json!([1, 2])), None);
    }

    /// Issue #674: a streamed prompt's own `meta.live` carries a `v`
    /// schema-version key the agent tool's own live summary never has,
    /// and several of its other field names (`model`, `attempt`,
    /// `started_at`, `updated_at`, `tokens_sent`, `tokens_received`)
    /// collide with this struct's own -- without the `v` check, this
    /// would silently half-parse into a bogus agent summary rather than
    /// returning `None`.
    #[test]
    fn a_prompt_effects_own_live_record_parses_as_none() {
        let value = json!({
            "v": 1, "attempt": 0, "adapter": "ollama", "model": "m",
            "started_at": "t0", "updated_at": "t1", "streaming": true,
            "first_token_at": "t0", "tokens_sent": null, "tokens_sent_estimate": 3,
            "tokens_received": null, "tokens_received_estimate": 2,
            "chars_received": 11, "tokens_per_second": null
        });
        assert_eq!(AgentLive::from_value(&value), None);
    }

    fn prompt_live_value() -> Value {
        json!({
            "v": 1, "attempt": 0, "adapter": "ollama", "model": "m",
            "started_at": "2026-10-08T11:46:43Z", "updated_at": "2026-10-08T11:46:44Z",
            "streaming": true, "first_token_at": "2026-10-08T11:46:44Z",
            "tokens_sent": null, "tokens_sent_estimate": 3,
            "tokens_received": null, "tokens_received_estimate": 2,
            "chars_received": 11, "tokens_per_second": null
        })
    }

    #[test]
    fn a_prompts_own_live_record_parses_as_prompt_live() {
        let live = PromptLive::from_value(&prompt_live_value()).unwrap();
        assert_eq!(live.adapter, "ollama");
        assert_eq!(live.attempt, 0);
        assert!(live.streaming);
        assert_eq!(live.tokens_sent_estimate, Some(3));
        assert_eq!(live.tokens_received_estimate, Some(2));
        assert_eq!(live.tokens_sent, None);
    }

    /// The agent tool's own live summary (no `adapter` key at all)
    /// parses as neither a prompt's own record.
    #[test]
    fn an_agent_live_record_parses_as_none_for_prompt_live() {
        let value = json!({"turns": 2, "tools": {}, "updated_at": "t"});
        assert_eq!(PromptLive::from_value(&value), None);
    }

    #[test]
    fn a_non_object_meta_live_value_parses_as_no_prompt_live_either() {
        assert_eq!(PromptLive::from_value(&Value::Null), None);
        assert_eq!(PromptLive::from_value(&json!([1, 2])), None);
    }

    /// A node whose `meta.live` is malformed (an object with neither
    /// shape's own telling key, missing fields entirely) parses as
    /// `PromptLive::from_value(..) == None` -- `AgentLive::from_value`
    /// has no telling key of its own to require, so the same value
    /// still parses as an (empty) `AgentLive`; either way, this never
    /// crashes (issue #675's own acceptance).
    #[test]
    fn a_malformed_meta_live_crashes_neither_parse() {
        let value = json!({"something": "else"});
        assert!(AgentLive::from_value(&value).is_some());
        assert_eq!(PromptLive::from_value(&value), None);
    }

    fn prompt_node(meta_extra: Value) -> NodeMeta<'static> {
        let mut meta = json!({
            "created_at": "2026-10-08T11:46:43Z", "completed_at": null,
            "adapter": "ollama", "model": "m", "prompt_chars": 40
        });
        for (k, v) in meta_extra.as_object().unwrap() {
            meta.as_object_mut().unwrap().insert(k.clone(), v.clone());
        }
        NodeMeta::from_object(&Value::Null, test_value(meta))
    }

    #[test]
    fn prompt_live_figures_reads_a_running_prompts_own_state_before_the_first_token() {
        let node = prompt_node(json!({"live": {
            "v": 1, "attempt": 0, "adapter": "ollama", "model": "m",
            "started_at": "2026-10-08T11:46:43Z", "updated_at": "2026-10-08T11:46:43Z",
            "streaming": true, "first_token_at": null,
            "tokens_sent": null, "tokens_sent_estimate": 10,
            "tokens_received": null, "tokens_received_estimate": null,
            "chars_received": 0, "tokens_per_second": null
        }}));
        let model = RunModel::new();
        let live =
            prompt_live_figures(Some(&node), "prime.ask", &model, "2026-10-08T11:46:44Z").unwrap();
        assert!(live.waiting_for_first_token);
        assert!(live.streaming);
        assert_eq!(live.elapsed_s, Some(1.0));
        assert_eq!(live.tokens_sent_or_estimate(), Some((10, true)));
        assert_eq!(live.tokens_received_or_estimate(), None);
    }

    #[test]
    fn prompt_live_figures_reads_estimates_mid_stream_the_ollama_shape() {
        let node = prompt_node(json!({"live": {
            "v": 1, "attempt": 0, "adapter": "ollama", "model": "m",
            "started_at": "2026-10-08T11:46:43Z", "updated_at": "2026-10-08T11:46:44.200Z",
            "streaming": true, "first_token_at": "2026-10-08T11:46:43.600Z",
            "tokens_sent": null, "tokens_sent_estimate": 10,
            "tokens_received": null, "tokens_received_estimate": 41,
            "chars_received": 160, "tokens_per_second": 68.0
        }}));
        let model = RunModel::new();
        let live =
            prompt_live_figures(Some(&node), "prime.ask", &model, "2026-10-08T11:46:44.200Z")
                .unwrap();
        assert!(!live.waiting_for_first_token);
        assert_eq!(live.tokens_received_or_estimate(), Some((41, true)));
        assert_eq!(live.tokens_per_second, Some(68.0));
    }

    /// Anthropic reports its own input tokens at `message_start`, so
    /// `tokens_sent` is already exact mid-stream, never an estimate
    /// -- the one shape where sent reads without `≈` while running.
    #[test]
    fn prompt_live_figures_reads_an_exact_sent_count_mid_stream_the_anthropic_shape() {
        let node = prompt_node(json!({"live": {
            "v": 1, "attempt": 0, "adapter": "anthropic", "model": "m",
            "started_at": "2026-10-08T11:46:43Z", "updated_at": "2026-10-08T11:46:44Z",
            "streaming": true, "first_token_at": "2026-10-08T11:46:43.700Z",
            "tokens_sent": 348, "tokens_sent_estimate": 350,
            "tokens_received": null, "tokens_received_estimate": 5,
            "chars_received": 20, "tokens_per_second": null
        }}));
        let model = RunModel::new();
        let live =
            prompt_live_figures(Some(&node), "prime.ask", &model, "2026-10-08T11:46:44Z").unwrap();
        assert_eq!(live.tokens_sent_or_estimate(), Some((348, false)));
        assert_eq!(live.tokens_received_or_estimate(), Some((5, true)));
    }

    #[test]
    fn prompt_live_figures_reads_a_non_streaming_adapter_as_streaming_false() {
        let node = prompt_node(json!({"live": {
            "v": 1, "attempt": 0, "adapter": "litellm", "model": "m",
            "started_at": "2026-10-08T11:46:43Z", "updated_at": "2026-10-08T11:46:44Z",
            "streaming": false, "first_token_at": null,
            "tokens_sent": null, "tokens_sent_estimate": 10,
            "tokens_received": null, "tokens_received_estimate": null,
            "chars_received": null, "tokens_per_second": null
        }}));
        let model = RunModel::new();
        let live =
            prompt_live_figures(Some(&node), "prime.ask", &model, "2026-10-08T11:46:45Z").unwrap();
        assert!(!live.streaming);
    }

    #[test]
    fn prompt_live_figures_carries_a_retrys_own_attempt_number() {
        let node = prompt_node(json!({"live": {
            "v": 1, "attempt": 1, "adapter": "ollama", "model": "m",
            "started_at": "2026-10-08T11:46:50Z", "updated_at": "2026-10-08T11:46:51Z",
            "streaming": true, "first_token_at": null,
            "tokens_sent": null, "tokens_sent_estimate": 10,
            "tokens_received": null, "tokens_received_estimate": null,
            "chars_received": 0, "tokens_per_second": null
        }}));
        let model = RunModel::new();
        let live =
            prompt_live_figures(Some(&node), "prime.ask", &model, "2026-10-08T11:46:51Z").unwrap();
        assert_eq!(live.attempt, Some(1));
    }

    /// Issue #675's events-only attach: `osi watch` on `--events`
    /// alone has no `meta.live` at all, only the latest `progress`
    /// line `RunModel` has seen for the path -- the same received
    /// estimate, rate and first-token figures, derived without ever
    /// reading state.
    #[test]
    fn prompt_live_figures_falls_back_to_the_latest_progress_line_with_no_state_at_all() {
        let mut model = RunModel::new();
        model.observe_event(&Event::Progress {
            ts: "2026-10-08T11:46:44Z".to_string(),
            id: Some(1),
            path: "prime.ask".to_string(),
            ms: Some(1200),
            tokens_received_estimate: Some(41),
            chars_received: Some(160),
            tokens_sent: None,
            tokens_sent_estimate: Some(10),
            first_token_ms: Some(600),
        });
        let live = prompt_live_figures(None, "prime.ask", &model, "now").unwrap();
        assert!(live.streaming);
        assert_eq!(live.attempt, None);
        assert_eq!(live.elapsed_s, Some(1.2));
        assert_eq!(live.first_token_elapsed_s, Some(0.6));
        assert_eq!(live.tokens_received_or_estimate(), Some((41, true)));
        // `(1200 - 600) / 1000 == 0.6s`, under the 500ms-since-the-
        // first-delta gate `tokens_per_second` needs cleared, so
        // 41 tokens over 0.6s -- a real rate, not a divide-by-noise.
        assert!(live.tokens_per_second.unwrap() > 0.0);
    }

    #[test]
    fn prompt_live_figures_is_none_with_neither_state_nor_a_progress_line() {
        let model = RunModel::new();
        assert_eq!(prompt_live_figures(None, "prime.ask", &model, "now"), None);
    }

    fn pi_state(path_segment: &str, live_extra: Value) -> Value {
        let mut live = json!({
            "v": 1, "attempt": 0, "adapter": "pi", "model": "staged",
            "started_at": "2026-10-08T11:46:43Z", "updated_at": "2026-10-08T11:46:43Z",
            "streaming": true, "first_token_at": null,
            "tokens_sent": null, "tokens_sent_estimate": 100,
            "tokens_received": null, "tokens_received_estimate": null,
            "chars_received": 0, "tokens_per_second": null
        });
        for (k, v) in live_extra.as_object().unwrap() {
            live.as_object_mut().unwrap().insert(k.clone(), v.clone());
        }
        json!({"prime": {"value": null, "meta": {"completed_at": null},
            path_segment: {"value": null, "meta": {
                "created_at": "2026-10-08T11:46:43Z", "completed_at": null,
                "adapter": "pi", "model": "staged", "prompt_chars": 20,
                "live": live
            }}
        }})
    }

    /// Issue #884/#864: while `phase` is `"thinking"`,
    /// [`PromptLiveFigures::phase_elapsed_s`] is the time since the
    /// engine's own `phase_started_at`, straight through with no
    /// tracking of osi's own.
    #[test]
    fn prompt_live_figures_reads_the_thinking_phase_from_the_engines_own_keys() {
        let plan = PlanTree::empty();
        let mut model = RunModel::new();
        let state = pi_state(
            "ask",
            json!({
                "first_token_at": "2026-10-08T11:46:44Z", "phase": "thinking",
                "phase_started_at": "2026-10-08T11:46:44Z", "thinking_chars": 12, "thinking_ms": 0
            }),
        );
        model.observe(&state, &plan, ProcessState::Running);
        let node = flatten_state(&state).get("prime.ask").cloned().unwrap();
        let live =
            prompt_live_figures(Some(&node), "prime.ask", &model, "2026-10-08T11:46:46Z").unwrap();
        assert_eq!(live.phase.as_deref(), Some("thinking"));
        assert_eq!(live.phase_elapsed_s, Some(2.0));
        assert_eq!(live.thinking_ms, Some(0));
    }

    /// Writing after a finished thinking stretch: `phase_elapsed_s`
    /// is the time since writing began, and `thinking_ms` still
    /// carries the stretch that ended before it, straight off the
    /// engine -- no tracking of osi's own either figure needs.
    #[test]
    fn prompt_live_figures_reads_writing_after_thinking() {
        let plan = PlanTree::empty();
        let mut model = RunModel::new();
        model.observe(
            &pi_state(
                "ask",
                json!({"first_token_at": "2026-10-08T11:46:44Z", "phase": "thinking"}),
            ),
            &plan,
            ProcessState::Running,
        );
        let writing_state = pi_state(
            "ask",
            json!({
                "first_token_at": "2026-10-08T11:46:44Z", "updated_at": "2026-10-08T11:46:49Z",
                "phase": "writing", "phase_started_at": "2026-10-08T11:46:49Z",
                "thinking_chars": 40, "thinking_ms": 5000, "text_tail": "The roof"
            }),
        );
        model.observe(&writing_state, &plan, ProcessState::Running);
        let node = flatten_state(&writing_state)
            .get("prime.ask")
            .cloned()
            .unwrap();
        let live =
            prompt_live_figures(Some(&node), "prime.ask", &model, "2026-10-08T11:46:51Z").unwrap();
        assert_eq!(live.phase.as_deref(), Some("writing"));
        assert_eq!(live.text_tail.as_deref(), Some("The roof"));
        // Writing began at 11:46:49, 2s before "now" (11:46:51).
        assert_eq!(live.phase_elapsed_s, Some(2.0));
        // The thinking stretch before it ran 5s, already ended.
        assert_eq!(live.thinking_ms, Some(5000));
    }

    /// Writing with no thinking phase ever measured: `thinking_ms`
    /// is absent (the model never published `thinking_chars` at
    /// all), and the row has nothing to show for a thought time.
    #[test]
    fn prompt_live_figures_reads_writing_with_no_thinking() {
        let plan = PlanTree::empty();
        let mut model = RunModel::new();
        let state = pi_state(
            "ask",
            json!({
                "first_token_at": "2026-10-08T11:46:44Z", "phase": "writing",
                "phase_started_at": "2026-10-08T11:46:44Z"
            }),
        );
        model.observe(&state, &plan, ProcessState::Running);
        let node = flatten_state(&state).get("prime.ask").cloned().unwrap();
        let live =
            prompt_live_figures(Some(&node), "prime.ask", &model, "2026-10-08T11:46:47Z").unwrap();
        assert_eq!(live.phase.as_deref(), Some("writing"));
        assert_eq!(live.phase_elapsed_s, Some(3.0));
        assert_eq!(live.thinking_ms, None);
    }

    /// Thinking again after a stretch of writing: `thinking_ms`
    /// already holds the first stretch, and `phase_elapsed_s` is the
    /// time in this second thinking stretch alone, not the first one
    /// over again.
    #[test]
    fn prompt_live_figures_reads_thinking_again_after_writing() {
        let plan = PlanTree::empty();
        let mut model = RunModel::new();
        let state = pi_state(
            "ask",
            json!({
                "first_token_at": "2026-10-08T11:46:44Z", "phase": "thinking",
                "phase_started_at": "2026-10-08T11:46:52Z", "thinking_chars": 52,
                "thinking_ms": 5000
            }),
        );
        model.observe(&state, &plan, ProcessState::Running);
        let node = flatten_state(&state).get("prime.ask").cloned().unwrap();
        let live =
            prompt_live_figures(Some(&node), "prime.ask", &model, "2026-10-08T11:46:55Z").unwrap();
        assert_eq!(live.phase.as_deref(), Some("thinking"));
        assert_eq!(live.phase_elapsed_s, Some(3.0));
        assert_eq!(live.thinking_ms, Some(5000));
    }

    /// An engine that publishes `phase` but not `phase_started_at`/
    /// `thinking_ms` (older than #884) gives neither timing figure --
    /// a front end reads the phase word alone, never a crash or a
    /// clock of its own.
    #[test]
    fn prompt_live_figures_reads_a_phase_with_no_timing_keys_from_an_older_engine() {
        let plan = PlanTree::empty();
        let mut model = RunModel::new();
        let state = pi_state(
            "ask",
            json!({"first_token_at": "2026-10-08T11:46:44Z", "phase": "thinking"}),
        );
        model.observe(&state, &plan, ProcessState::Running);
        let node = flatten_state(&state).get("prime.ask").cloned().unwrap();
        let live =
            prompt_live_figures(Some(&node), "prime.ask", &model, "2026-10-08T11:46:46Z").unwrap();
        assert_eq!(live.phase.as_deref(), Some("thinking"));
        assert_eq!(live.phase_elapsed_s, None);
        assert_eq!(live.thinking_ms, None);
    }

    /// A `phase_started_at` the local clock reads as still in the
    /// future (a second of clock skew between the engine and osi)
    /// reads as `0.0`, never a negative duration.
    #[test]
    fn prompt_live_figures_clamps_a_phase_started_at_ahead_of_now_to_zero() {
        let plan = PlanTree::empty();
        let mut model = RunModel::new();
        let state = pi_state(
            "ask",
            json!({
                "first_token_at": "2026-10-08T11:46:44Z", "phase": "thinking",
                "phase_started_at": "2026-10-08T11:46:47Z", "thinking_chars": 12, "thinking_ms": 0
            }),
        );
        model.observe(&state, &plan, ProcessState::Running);
        let node = flatten_state(&state).get("prime.ask").cloned().unwrap();
        let live =
            prompt_live_figures(Some(&node), "prime.ask", &model, "2026-10-08T11:46:46Z").unwrap();
        assert_eq!(live.phase_elapsed_s, Some(0.0));
    }

    /// A late attach: the very first state osi ever observes for
    /// this path is already mid-writing, with no earlier
    /// `"thinking"` state it watched happen -- the times read right
    /// at once, straight off the engine's own keys rather than built
    /// up from osi's own observations over time.
    #[test]
    fn prompt_live_figures_reads_a_late_attach_mid_writing_at_once() {
        let plan = PlanTree::empty();
        let mut model = RunModel::new();
        let state = pi_state(
            "ask",
            json!({
                "first_token_at": "2026-10-08T11:46:44Z", "phase": "writing",
                "phase_started_at": "2026-10-08T11:46:49Z", "thinking_chars": 40,
                "thinking_ms": 5000, "text_tail": "The roof"
            }),
        );
        model.observe(&state, &plan, ProcessState::Running);
        let node = flatten_state(&state).get("prime.ask").cloned().unwrap();
        let live =
            prompt_live_figures(Some(&node), "prime.ask", &model, "2026-10-08T11:46:51Z").unwrap();
        assert_eq!(live.phase.as_deref(), Some("writing"));
        assert_eq!(live.phase_elapsed_s, Some(2.0));
        assert_eq!(live.thinking_ms, Some(5000));
    }

    /// An adapter with no `phase` field at all (anything but `pi`/
    /// `claude_code`) reads `phase: None` and neither timing figure.
    #[test]
    fn prompt_live_figures_reads_no_phase_from_an_adapter_that_never_publishes_one() {
        let plan = PlanTree::empty();
        let mut model = RunModel::new();
        let state = json!({"prime": {"value": null, "meta": {"completed_at": null},
            "ask": {"value": null, "meta": {
                "created_at": "2026-10-08T11:46:43Z", "completed_at": null,
                "adapter": "ollama", "model": "m", "prompt_chars": 20,
                "live": {
                    "v": 1, "attempt": 0, "adapter": "ollama", "model": "m",
                    "started_at": "2026-10-08T11:46:43Z", "updated_at": "2026-10-08T11:46:44Z",
                    "streaming": true, "first_token_at": "2026-10-08T11:46:44Z",
                    "tokens_sent": null, "tokens_sent_estimate": 10,
                    "tokens_received": null, "tokens_received_estimate": 2,
                    "chars_received": 11, "tokens_per_second": null
                }
            }}
        }});
        model.observe(&state, &plan, ProcessState::Running);
        let node = flatten_state(&state).get("prime.ask").cloned().unwrap();
        let live =
            prompt_live_figures(Some(&node), "prime.ask", &model, "2026-10-08T11:46:46Z").unwrap();
        assert_eq!(live.phase, None);
        assert_eq!(live.phase_elapsed_s, None);
        assert_eq!(live.thinking_ms, None);
    }

    /// A fresh `start` at a path clears any progress line left over
    /// from an earlier attempt -- a stale reading must never outlive
    /// its own attempt.
    #[test]
    fn a_fresh_start_event_clears_the_paths_own_progress_sample() {
        let mut model = RunModel::new();
        model.observe_event(&Event::Progress {
            ts: "t0".to_string(),
            id: Some(1),
            path: "prime.ask".to_string(),
            ms: Some(500),
            tokens_received_estimate: Some(10),
            chars_received: Some(40),
            tokens_sent: None,
            tokens_sent_estimate: Some(5),
            first_token_ms: Some(200),
        });
        assert!(model.progress_at("prime.ask").is_some());
        model.observe_event(&Event::Start {
            ts: "t1".to_string(),
            id: Some(2),
            path: "prime.ask".to_string(),
            label: None,
        });
        assert!(model.progress_at("prime.ask").is_none());
    }

    /// Issue #675's "no double counting": a prompt that ends between
    /// two polls contributes its exact tokens through `node_tokens`
    /// once it has `completed_at`, never both that and the live
    /// estimate -- `prompt_live_figures` reads `None` for a node that
    /// has already finished, since `is_running_prompt`'s own gate
    /// (`completed_at.is_none()`) is what every caller filters on
    /// before ever asking for the live figures at all.
    #[test]
    fn a_node_that_finishes_between_two_polls_is_never_counted_as_both_running_and_done() {
        let running = prompt_node(json!({"live": {
            "v": 1, "attempt": 0, "adapter": "ollama", "model": "m",
            "started_at": "2026-10-08T11:46:43Z", "updated_at": "2026-10-08T11:46:44Z",
            "streaming": true, "first_token_at": "2026-10-08T11:46:43.600Z",
            "tokens_sent": null, "tokens_sent_estimate": 10,
            "tokens_received": null, "tokens_received_estimate": 8,
            "chars_received": 30, "tokens_per_second": null
        }}));
        assert!(is_running_prompt(&running));
        let model = RunModel::new();
        assert!(
            prompt_live_figures(Some(&running), "prime.ask", &model, "2026-10-08T11:46:44Z")
                .is_some()
        );

        let mut finished_meta = running.meta.clone();
        finished_meta.as_object_mut().unwrap().remove("live");
        finished_meta["completed_at"] = json!("2026-10-08T11:46:45Z");
        finished_meta["tokens_sent"] = json!(10);
        finished_meta["tokens_received"] = json!(12);
        let finished_value = json!("ok");
        let finished = NodeMeta::from_object(&finished_value, &finished_meta);
        assert!(!is_running_prompt(&finished));
        assert_eq!(node_tokens(finished.meta), (10, 12));
        assert_eq!(
            prompt_live_figures(Some(&finished), "prime.ask", &model, "2026-10-08T11:46:46Z"),
            None
        );
    }

    /// Table-driven: every branch of `run_status` (DESIGN.md §2.1
    /// rule 7), the function that labels a
    /// cancelled run `failed` and an invalid document `aborted`.
    #[test]
    fn run_status_follows_design_rule_7() {
        let ended_ok = json!({
            "runtime": {"last_run": {"completed_at": "t"}},
            "prime": {"meta": {"error": null}}
        });
        let ended_cancelled_sigint = json!({
            "runtime": {"last_run": {"completed_at": "t"}},
            "prime": {"meta": {"error": "Interrupted (Ctrl-C/SIGINT)"}}
        });
        let ended_cancelled_sigterm = json!({
            "runtime": {"last_run": {"completed_at": "t"}},
            "prime": {"meta": {"error": "Interrupted (SIGTERM)"}}
        });
        let ended_failed = json!({
            "runtime": {"last_run": {"completed_at": "t"}},
            "prime": {"meta": {"error": "/bin/ls failed (exit 1): ls: no"}}
        });
        let ended_failed_no_prime = json!({"runtime": {"last_run": {"completed_at": "t"}}});
        let not_ended = json!({"prime": {"meta": {"completed_at": null, "error": null}}});

        struct Case<'a> {
            name: &'static str,
            state: Option<&'a Value>,
            running: bool,
            likely_failed: bool,
            has_failure_reason: bool,
            want: RunStatus,
        }
        let cases = [
            Case {
                name: "running, regardless of state",
                state: None,
                running: true,
                likely_failed: false,
                has_failure_reason: false,
                want: RunStatus::Running,
            },
            Case {
                name: "ended ok",
                state: Some(&ended_ok),
                running: false,
                likely_failed: false,
                has_failure_reason: false,
                want: RunStatus::Ok,
            },
            Case {
                name: "ended, error starts with Interrupted (SIGINT)",
                state: Some(&ended_cancelled_sigint),
                running: false,
                likely_failed: false,
                has_failure_reason: false,
                want: RunStatus::Cancelled,
            },
            Case {
                name: "ended, error starts with Interrupted (SIGTERM)",
                state: Some(&ended_cancelled_sigterm),
                running: false,
                likely_failed: false,
                has_failure_reason: false,
                want: RunStatus::Cancelled,
            },
            Case {
                name: "ended, error does not start with Interrupted",
                state: Some(&ended_failed),
                running: false,
                likely_failed: false,
                has_failure_reason: false,
                want: RunStatus::Failed,
            },
            Case {
                name: "ended, no prime node at all (K6)",
                state: Some(&ended_failed_no_prime),
                running: false,
                likely_failed: false,
                has_failure_reason: false,
                want: RunStatus::Failed,
            },
            Case {
                name: "not ended, likely_failed and a failure reason (invalid document, exit 1)",
                state: None,
                running: false,
                likely_failed: true,
                has_failure_reason: true,
                want: RunStatus::Failed,
            },
            Case {
                name: "not ended, likely_failed but no failure reason",
                state: None,
                running: false,
                likely_failed: true,
                has_failure_reason: false,
                want: RunStatus::Aborted,
            },
            Case {
                name: "not ended, a failure reason but not likely_failed (second signal, stray stderr line)",
                state: None,
                running: false,
                likely_failed: false,
                has_failure_reason: true,
                want: RunStatus::Aborted,
            },
            Case {
                name: "not ended, neither likely_failed nor a failure reason",
                state: None,
                running: false,
                likely_failed: false,
                has_failure_reason: false,
                want: RunStatus::Aborted,
            },
            Case {
                name: "state present but not yet ended, no failure signal",
                state: Some(&not_ended),
                running: false,
                likely_failed: false,
                has_failure_reason: false,
                want: RunStatus::Aborted,
            },
        ];

        for case in cases {
            let process = if case.running {
                ProcessState::Running
            } else {
                ProcessState::Exited {
                    interrupted: false,
                    likely_failed: case.likely_failed,
                    has_failure_reason: case.has_failure_reason,
                    exited_at: None,
                }
            };
            assert_eq!(
                run_status(case.state, process),
                case.want,
                "case {:?}",
                case.name
            );
        }
    }

    #[test]
    fn dispatch_event_is_recorded_and_retrievable() {
        let mut model = RunModel::new();
        assert!(model.dispatch_info("prime.each_tree").is_none());
        model.observe_event(&Event::Dispatch {
            ts: "t".to_string(),
            path: "prime.each_tree".to_string(),
            branches: 3,
            concurrency: Some(2),
        });
        assert_eq!(
            model.dispatch_info("prime.each_tree"),
            Some(DispatchInfo {
                branches: 3,
                concurrency: Some(2)
            })
        );
    }

    /// A path's own `start`/`end` events are recorded and
    /// retrievable even though nothing ever reads state for it --
    /// the fallback `render::build` needs for a row with no node of
    /// its own.
    #[test]
    fn event_started_at_and_duration_are_recorded_and_retrievable() {
        let mut model = RunModel::new();
        assert_eq!(model.event_started_at("prime.fan.iter_0.work"), None);
        assert_eq!(model.event_duration_s("prime.fan.iter_0.work"), None);

        model.observe_event(&Event::Start {
            ts: "2026-01-01T11:00:00Z".to_string(),
            id: Some(1),
            path: "prime.fan.iter_0.work".to_string(),
            label: None,
        });
        assert_eq!(
            model.event_started_at("prime.fan.iter_0.work"),
            Some("2026-01-01T11:00:00Z")
        );
        // Still open -- no duration until the matching `end` arrives.
        assert_eq!(model.event_duration_s("prime.fan.iter_0.work"), None);

        model.observe_event(&Event::End {
            ts: "2026-01-01T11:00:00.3Z".to_string(),
            id: Some(1),
            path: "prime.fan.iter_0.work".to_string(),
            ok: true,
            ms: Some(300),
            error: None,
            tokens_sent: None,
            tokens_received: None,
            tokens_cached_in: None,
            tokens_cache_write: None,
            cost_usd: None,
        });
        assert_eq!(model.event_duration_s("prime.fan.iter_0.work"), Some(0.3));

        // A fresh `start` (a retry) clears the stale duration again.
        model.observe_event(&Event::Start {
            ts: "2026-01-01T11:00:01Z".to_string(),
            id: Some(2),
            path: "prime.fan.iter_0.work".to_string(),
            label: None,
        });
        assert_eq!(model.event_duration_s("prime.fan.iter_0.work"), None);
        assert_eq!(
            model.event_started_at("prime.fan.iter_0.work"),
            Some("2026-01-01T11:00:01Z")
        );
    }

    /// A pass index at `u64::MAX` (an `--events` stream replayed from
    /// a run that really reached that iteration) must not panic a
    /// debug build by overflowing the "highest index started plus
    /// one" count: it saturates at `u64::MAX` instead.
    #[test]
    fn loop_passes_started_saturates_at_the_highest_possible_index() {
        let mut model = RunModel::new();
        model.observe_event(&Event::Start {
            ts: "t0".to_string(),
            id: Some(1),
            path: format!("prime.loop.iter_{}.work", u64::MAX),
            label: None,
        });
        assert_eq!(model.loop_passes_started("prime.loop"), u64::MAX);
    }

    /// Issue #857: with no plan entry for a loop at all (`osi watch`/
    /// attach with no `--plan`, or a loop inside a `use: inline:`
    /// child), a loop that isn't an `each` one is never tree flow
    /// (DESIGN.md: there is never a `while` loop in tree flow) -- `1`
    /// wide, never a guessed `total`.
    #[test]
    fn loop_wide_with_no_plan_entry_is_1_wide_for_a_loop_that_is_not_each() {
        let model = RunModel::new();
        let plan = PlanTree::empty();
        assert_eq!(model.loop_wide(&plan, "prime.passes", 6, false), Some(1));
    }

    /// Issue #857: an `each` loop with no plan entry and a `dispatch`
    /// event of its own still reads its real concurrency from that
    /// event -- the one thing that says how it actually ran without
    /// a plan to ask instead.
    #[test]
    fn loop_wide_with_no_plan_entry_reads_an_each_loops_own_dispatch_event() {
        let mut model = RunModel::new();
        let plan = PlanTree::empty();
        model.observe_event(&Event::Dispatch {
            ts: "t".to_string(),
            path: "prime.items".to_string(),
            branches: 3,
            concurrency: Some(2),
        });
        assert_eq!(model.loop_wide(&plan, "prime.items", 3, true), Some(2));
    }

    /// Issue #857: an `each` loop with no plan entry and no
    /// `dispatch` event either has nothing real to say how many of
    /// its passes could run at once -- `None` (never a guessed
    /// `total`, which would otherwise claim every pass might run
    /// concurrently).
    #[test]
    fn loop_wide_with_no_plan_entry_and_no_dispatch_leaves_an_each_loops_width_out() {
        let model = RunModel::new();
        let plan = PlanTree::empty();
        assert_eq!(model.loop_wide(&plan, "prime.items", 3, true), None);
    }

    #[test]
    fn running_or_queued_bound_prefers_concurrency_over_branches() {
        let mut model = RunModel::new();
        assert_eq!(model.running_or_queued_bound("prime.fan"), None);
        model.observe_event(&Event::Dispatch {
            ts: "t".to_string(),
            path: "prime.fan".to_string(),
            branches: 5,
            concurrency: None,
        });
        assert_eq!(model.running_or_queued_bound("prime.fan"), Some(5));
        model.observe_event(&Event::Dispatch {
            ts: "t".to_string(),
            path: "prime.fan".to_string(),
            branches: 5,
            concurrency: Some(2),
        });
        assert_eq!(model.running_or_queued_bound("prime.fan"), Some(2));
    }

    #[test]
    fn an_unfinished_child_of_a_running_tree_container_is_running_or_queued() {
        use electricity_bytecode::{EffectPath, LeafKind, NodeKind, OnError, Op, Region, ToolOp};

        let root_path = EffectPath::root();
        let fan_path = root_path.push_name("fan");
        let branch_a = fan_path.push_name("a");
        let branch_b = fan_path.push_name("b");
        let tool = |path: EffectPath, name: &str| Op {
            path,
            name: Some(name.to_string()),
            kind: NodeKind::Leaf(Box::new(LeafKind::Tool(ToolOp {
                provider: "shell".to_string(),
                params: electricity_bytecode::ParamNode::Literal(electricity_value::Value::None),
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
        };
        let program = electricity_bytecode::Program {
            root: Op {
                path: root_path,
                name: Some("prime".to_string()),
                kind: NodeKind::Control(Region::Block {
                    ops: vec![Op {
                        path: fan_path,
                        name: Some("fan".to_string()),
                        kind: NodeKind::Control(Region::Parallel {
                            branches: vec![tool(branch_a, "a"), tool(branch_b, "b")],
                            max_concurrency: None,
                            stop_on_error: false,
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
            },
            prompts: Default::default(),
            effect_names: Default::default(),
            document: None,
            runtime_block: None,
            interface: None,
            adapter: None,
            model: None,
        };
        let plan = crate::plan::PlanTree::from_program(&program);

        let mut model = RunModel::new();
        // "a" finished; "fan" itself is still running; "b" never
        // appears (tree branches are invisible while running, §1.4).
        let state = json!({"prime": {"value": null, "meta": {"completed_at": null, "flow": "tree"},
            "fan": {"value": null, "meta": {"completed_at": null},
                "a": {"value": "", "meta": {"completed_at": "t1", "error": null}}
            }
        }});
        let rows = model.observe(&state, &plan, ProcessState::Running);
        assert_eq!(rows["prime.fan.b"].kind, StatusKind::RunningOrQueued);
        assert_eq!(rows["prime.fan.a"].kind, StatusKind::Done);

        // Ctrl-C, while "b" runs: the state at the end has both (#1238).
        let stopped = json!({"created_at": "t0", "completed_at": "t2", "error": "Interrupted (Ctrl-C/SIGINT)"});
        let state = json!({"prime": {"value": false, "meta": stopped,
            "fan": {"value": false, "meta": stopped,
                "a": {"value": "", "meta": {"completed_at": "t1", "error": null}},
                "b": {"value": null, "meta": {"created_at": "t0", "completed_at": null, "error": null}}
            }
        }});
        let rows = RunModel::new().observe(&state, &plan, ProcessState::exited(true));
        assert_eq!(rows["prime.fan.a"].kind, StatusKind::Done);
        assert_eq!(rows["prime.fan.b"].kind, StatusKind::Cancelled);
    }

    /// #610: an unnamed report shares its own path with its enclosing
    /// container (here, a named `if`) -- the `--events` fallback for
    /// a report with no plan entry must not also swallow that
    /// container's own real row just because it has seen a report
    /// event at the exact same path.
    #[test]
    fn a_named_ifs_own_row_survives_an_unnamed_report_sharing_its_path() {
        use electricity_bytecode::{
            Condition, EffectPath, LeafKind, NodeKind, OnError, Op, Region, ReportLevel, ReportOp,
            TemplateText,
        };

        let root_path = EffectPath::root();
        let if_path = root_path.clone().push_name("gate");
        let program = electricity_bytecode::Program {
            root: Op {
                path: root_path,
                name: Some("prime".to_string()),
                kind: NodeKind::Control(Region::Block {
                    ops: vec![Op {
                        path: if_path.clone(),
                        name: Some("gate".to_string()),
                        kind: NodeKind::Control(Region::If {
                            cond: Condition::Cel {
                                expr: "true".to_string(),
                                strict: false,
                            },
                            then_: Box::new(Region::Block {
                                ops: vec![],
                                overlay: true,
                            }),
                            else_: Some(Box::new(Region::Block {
                                // An unnamed report writes into its
                                // enclosing scope's own path -- here,
                                // the named `if`'s own "prime.gate".
                                ops: vec![Op {
                                    path: if_path.clone(),
                                    name: None,
                                    kind: NodeKind::Leaf(Box::new(LeafKind::Report(ReportOp {
                                        message: TemplateText::new(
                                            "nothing to do",
                                            true,
                                            electricity_bytecode::Escape::None,
                                        ),
                                        data: None,
                                        level: ReportLevel::Info,
                                        description: None,
                                    }))),
                                    on_error: OnError::Fail,
                                    labels: None,
                                    enabled: true,
                                    resume_mode: electricity_bytecode::ResumeMode::Continue,
                                    label: None,
                                }],
                                overlay: true,
                            })),
                            threshold: 0.5,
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
            },
            prompts: Default::default(),
            effect_names: Default::default(),
            document: None,
            runtime_block: None,
            interface: None,
            adapter: None,
            model: None,
        };
        let plan = PlanTree::from_program(&program);

        let mut model = RunModel::new();
        model.observe_event(&Event::Report {
            ts: "t0".to_string(),
            path: "prime.gate".to_string(),
            level: crate::observe::ReportLevel::Info,
            message: "nothing to do".to_string(),
            data: None,
            data_truncated: false,
        });
        let state = json!({"prime": {"value": null, "meta": {"completed_at": "t0"},
            "gate": {"value": null, "meta": {"completed_at": "t0", "branch": "else"}}
        }});
        let rows = model.observe(&state, &plan, ProcessState::Running);
        assert!(
            rows.contains_key("prime.gate"),
            "the named if's own row must survive an unnamed report sharing its path: {rows:?}"
        );
    }

    #[test]
    fn flattens_nested_nodes_and_skips_last_alias() {
        let state = json!({
            "prime": {"value": null, "meta": {"created_at": "t0", "completed_at": null},
                "each": {"value": null, "meta": {"completed_at": null},
                    "iter_0": {"nap": {"value": "", "meta": {"completed_at": "t1"}}},
                    "last": {"$ref": "iter_0"}
                }
            }
        });
        let flat = flatten_state(&state);
        assert!(flat.contains_key("prime"));
        assert!(flat.contains_key("prime.each"));
        assert!(flat.contains_key("prime.each.iter_0.nap"));
        assert!(!flat.keys().any(|k| k.contains("last")));
    }

    #[test]
    fn a_real_effect_named_last_is_not_mistaken_for_the_ref_alias() {
        // Only the exact `{"$ref": "iter_N"}` shape is the loop
        // alias; an ordinary effect an author happened to name `last`
        // must still be walked.
        let state = json!({
            "prime": {"value": null, "meta": {"completed_at": null},
                "last": {"value": "", "meta": {"completed_at": "t1", "error": null}}
            }
        });
        let flat = flatten_state(&state);
        assert!(flat.contains_key("prime.last"));
    }

    #[test]
    fn run_ended_and_ok_from_runtime_and_prime_meta() {
        let ok = json!({"runtime": {"last_run": {"completed_at": "t"}}, "prime": {"meta": {"error": null}}});
        assert!(run_ended(&ok));
        assert!(run_ok(&ok));

        let failed = json!({"runtime": {"last_run": {"completed_at": "t"}}, "prime": {"meta": {"error": "boom"}}});
        assert!(!run_ok(&failed));

        let mid_run = json!({"runtime": {"last_run": {"completed_at": null}}});
        assert!(!run_ended(&mid_run));
    }

    #[test]
    fn run_ok_is_false_when_the_run_ended_with_no_prime_node_at_all() {
        // A document invalid enough that nothing ever ran still
        // gets runtime.last_run.completed_at set in its final write,
        // with no `prime` key whatsoever -- `run_ok` must not treat a
        // missing `/prime/meta/error` pointer the same as an explicit
        // `null`, or this prints `■ run ok` right before the engine's
        // own nonzero exit code.
        let no_prime_at_all = json!({"runtime": {"last_run": {"completed_at": "t"}}});
        assert!(run_ended(&no_prime_at_all));
        assert!(!run_ok(&no_prime_at_all));
    }

    #[test]
    fn done_and_failed_from_completed_node() {
        let mut model = RunModel::new();
        let state = json!({"prime": {"value": true, "meta": {"completed_at": "t", "error": null},
            "ok_leaf": {"value": "x", "meta": {"completed_at": "t", "error": null}},
            "bad_leaf": {"value": null, "meta": {"completed_at": "t", "error": "boom"}}
        }});
        let rows = model.observe(&state, &PlanTree::empty(), ProcessState::Running);
        assert_eq!(rows["prime.ok_leaf"].kind, StatusKind::Done);
        assert_eq!(rows["prime.bad_leaf"].kind, StatusKind::Failed);
    }

    #[test]
    fn running_node_becomes_cancelled_or_aborted_on_exit() {
        let mut model = RunModel::new();
        let state = json!({"prime": {"value": null, "meta": {"completed_at": null},
            "slow": {"value": null, "meta": {"completed_at": null}}
        }});
        let rows = model.observe(&state, &PlanTree::empty(), ProcessState::exited(true));
        assert_eq!(rows["prime.slow"].kind, StatusKind::Cancelled);

        let mut model2 = RunModel::new();
        let rows2 = model2.observe(&state, &PlanTree::empty(), ProcessState::exited(false));
        assert_eq!(rows2["prime.slow"].kind, StatusKind::Aborted);
    }

    #[test]
    fn retry_detected_from_moving_created_at() {
        let mut model = RunModel::new();
        let first = json!({"prime": {"value": null, "meta": {"completed_at": null},
            "tool": {"value": null, "meta": {"created_at": "a", "completed_at": null}}
        }});
        let rows = model.observe(&first, &PlanTree::empty(), ProcessState::Running);
        assert!(!rows["prime.tool"].retrying);

        let second = json!({"prime": {"value": null, "meta": {"completed_at": null},
            "tool": {"value": null, "meta": {"created_at": "b", "completed_at": null}}
        }});
        let rows2 = model.observe(&second, &PlanTree::empty(), ProcessState::Running);
        assert!(rows2["prime.tool"].retrying);
    }

    #[test]
    fn retry_detected_from_a_same_created_at_restart_after_a_failure() {
        // #421: created_at no longer moves between a pass's own
        // attempts, so the signal is now completed_at going back to
        // running (null) with created_at unchanged, not created_at
        // itself moving (the case above, kept for whichever
        // engine/version still moves it).
        let mut model = RunModel::new();
        let first = json!({"prime": {"value": null, "meta": {"completed_at": null},
            "tool": {"value": null, "meta": {"created_at": "a", "completed_at": null}}
        }});
        model.observe(&first, &PlanTree::empty(), ProcessState::Running);

        let failed = json!({"prime": {"value": null, "meta": {"completed_at": null},
            "tool": {"value": null, "meta": {"created_at": "a", "completed_at": "b", "error": "boom"}}
        }});
        let rows = model.observe(&failed, &PlanTree::empty(), ProcessState::Running);
        assert!(!rows["prime.tool"].retrying);

        let retrying = json!({"prime": {"value": null, "meta": {"completed_at": null},
            "tool": {"value": null, "meta": {"created_at": "a", "completed_at": null}}
        }});
        let rows2 = model.observe(&retrying, &PlanTree::empty(), ProcessState::Running);
        assert!(rows2["prime.tool"].retrying);
    }

    fn three_step_chain_program() -> electricity_bytecode::Program {
        use electricity_bytecode::{EffectPath, LeafKind, NodeKind, OnError, Op, Region, ToolOp};

        let root_path = EffectPath::root();
        let tool = |name: &str| Op {
            path: root_path.clone().push_name(name),
            name: Some(name.to_string()),
            kind: NodeKind::Leaf(Box::new(LeafKind::Tool(ToolOp {
                provider: "shell".to_string(),
                params: electricity_bytecode::ParamNode::Literal(electricity_value::Value::None),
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
        };
        electricity_bytecode::Program {
            root: Op {
                path: root_path.clone(),
                name: Some("prime".to_string()),
                kind: NodeKind::Control(Region::Block {
                    ops: vec![tool("step1"), tool("step2"), tool("step3")],
                    overlay: false,
                }),
                on_error: OnError::Fail,
                labels: None,
                enabled: true,
                resume_mode: electricity_bytecode::ResumeMode::Continue,
                label: None,
            },
            prompts: Default::default(),
            effect_names: Default::default(),
            document: None,
            runtime_block: None,
            interface: None,
            adapter: None,
            model: None,
        }
    }

    #[test]
    fn a_chain_sibling_still_running_leaves_the_next_one_pending_not_likely_running() {
        // Rule 1 is "every *earlier* plan sibling is complete", not
        // just "the container is running" — step1 hasn't finished, so
        // step2 cannot plausibly have started yet either.
        let plan = PlanTree::from_program(&three_step_chain_program());
        let mut model = RunModel::new();
        let state = json!({"prime": {"value": null, "meta": {"completed_at": null},
            "step1": {"value": null, "meta": {"created_at": "t0", "completed_at": null}}
        }});
        let rows = model.observe(&state, &plan, ProcessState::Running);
        assert_eq!(rows["prime.step2"].kind, StatusKind::Pending);
        assert_eq!(rows["prime.step3"].kind, StatusKind::Pending);
    }

    #[test]
    fn a_chain_sibling_already_done_lets_the_next_one_be_likely_running() {
        let plan = PlanTree::from_program(&three_step_chain_program());
        let mut model = RunModel::new();
        let state = json!({"prime": {"value": null, "meta": {"completed_at": null},
            "step1": {"value": "", "meta": {"created_at": "t0", "completed_at": "t1", "error": null}}
        }});
        let rows = model.observe(&state, &plan, ProcessState::Running);
        assert_eq!(rows["prime.step2"].kind, StatusKind::LikelyRunning);
        // step3's own earlier sibling, step2, is still absent/incomplete,
        // so step3 itself stays Pending even though step1 is done.
        assert_eq!(rows["prime.step3"].kind, StatusKind::Pending);
    }

    fn chain_with_an_unnamed_if_else_program() -> electricity_bytecode::Program {
        use electricity_bytecode::{
            Condition, EffectPath, LeafKind, NodeKind, OnError, Op, Region, ToolOp,
        };

        let root_path = EffectPath::root();
        let tool = |path: EffectPath| Op {
            path,
            name: None,
            kind: NodeKind::Leaf(Box::new(LeafKind::Tool(ToolOp {
                provider: "shell".to_string(),
                params: electricity_bytecode::ParamNode::Literal(electricity_value::Value::None),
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
        };
        let named = |path: EffectPath, name: &str| {
            let mut op = tool(path);
            op.name = Some(name.to_string());
            op
        };
        electricity_bytecode::Program {
            root: Op {
                path: root_path.clone(),
                name: Some("prime".to_string()),
                kind: NodeKind::Control(Region::Block {
                    ops: vec![
                        named(root_path.clone().push_name("a"), "a"),
                        Op {
                            path: root_path.clone(),
                            name: None,
                            kind: NodeKind::Control(Region::If {
                                cond: Condition::Cel {
                                    expr: "true".to_string(),
                                    strict: false,
                                },
                                then_: Box::new(Region::Block {
                                    ops: vec![named(
                                        root_path.clone().push_name("then_branch"),
                                        "then_branch",
                                    )],
                                    overlay: true,
                                }),
                                else_: Some(Box::new(Region::Block {
                                    ops: vec![named(
                                        root_path.clone().push_name("else_branch"),
                                        "else_branch",
                                    )],
                                    overlay: true,
                                })),
                                threshold: 0.5,
                            }),
                            on_error: OnError::Fail,
                            labels: None,
                            enabled: true,
                            resume_mode: electricity_bytecode::ResumeMode::Continue,
                            label: None,
                        },
                        named(root_path.push_name("b"), "b"),
                    ],
                    overlay: false,
                }),
                on_error: OnError::Fail,
                labels: None,
                enabled: true,
                resume_mode: electricity_bytecode::ResumeMode::Continue,
                label: None,
            },
            prompts: Default::default(),
            effect_names: Default::default(),
            document: None,
            runtime_block: None,
            interface: None,
            adapter: None,
            model: None,
        }
    }

    #[test]
    fn an_untaken_if_else_branch_never_blocks_the_chain_sibling_that_follows_it() {
        // Once the taken branch (`else_branch` here)
        // is actually observed, the untaken one (`then_branch`) must
        // resolve to something `sibling_is_complete` counts as settled
        // — not get stuck forever at `LikelyRunning`, which would also
        // keep `b`, after the `if`, Pending forever.
        let plan = PlanTree::from_program(&chain_with_an_unnamed_if_else_program());
        let mut model = RunModel::new();
        let state = json!({"prime": {"value": null, "meta": {"completed_at": null},
            "a": {"value": "", "meta": {"created_at": "t0", "completed_at": "t1", "error": null}},
            "else_branch": {"value": "", "meta": {"created_at": "t1", "completed_at": "t2", "error": null}}
        }});
        let rows = model.observe(&state, &plan, ProcessState::Running);
        assert_eq!(rows["prime.then_branch"].kind, StatusKind::Skipped);
        assert_eq!(rows["prime.b"].kind, StatusKind::LikelyRunning);
    }

    #[test]
    fn with_neither_if_else_branch_observed_yet_the_chain_sibling_after_stays_pending() {
        // Before either side has run, both are equally plausible, and
        // DESIGN.md §2.1 rule 1 still requires every earlier sibling —
        // the whole `if`, here — to be complete before `b` can even be
        // a *guess* at running.
        let plan = PlanTree::from_program(&chain_with_an_unnamed_if_else_program());
        let mut model = RunModel::new();
        let state = json!({"prime": {"value": null, "meta": {"completed_at": null},
            "a": {"value": "", "meta": {"created_at": "t0", "completed_at": "t1", "error": null}}
        }});
        let rows = model.observe(&state, &plan, ProcessState::Running);
        assert_eq!(rows["prime.b"].kind, StatusKind::Pending);
    }

    /// `doc` compiled, and a model that has heard `lines` in order.
    fn heard(doc: &str, lines: &[&str]) -> (RunModel, PlanTree) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("do.yml");
        std::fs::write(&path, doc).unwrap();
        let program = crate::plan::compile(&path, None, &indexmap::IndexMap::new())
            .unwrap_or_else(|e| panic!("doesn't compile: {e}"));
        let mut model = RunModel::new();
        for line in lines {
            let value: Value = serde_json::from_str(line).unwrap();
            // A `decision` that chose no branch is no event to osi.
            if let Some(event) = crate::observe::parse_event(&value) {
                model.observe_event(&event);
            }
        }
        (model, PlanTree::from_program(&program))
    }

    fn rows_of(doc: &str, lines: &[&str], state: &Value) -> BTreeMap<String, RowStatus> {
        let (mut model, plan) = heard(doc, lines);
        model.observe(state, &plan, ProcessState::Running)
    }

    fn start(id: i64, path: &str) -> String {
        format!(
            r#"{{"v":1,"seq":1,"ts":"2026-01-01T00:00:01Z","ev":"start","id":{id},"path":"{path}"}}"#
        )
    }

    /// `branch` as JSON, for a condition that failed chooses `null`.
    fn decision(path: &str, branch: &str) -> String {
        format!(
            r#"{{"v":1,"seq":2,"ts":"2026-01-01T00:00:02Z","ev":"decision","path":"{path}","kind":"if","mode":"model","branch":{branch}}}"#
        )
    }

    fn end(id: i64, path: &str) -> String {
        format!(
            r#"{{"v":1,"seq":3,"ts":"2026-01-01T00:00:03Z","ev":"end","id":{id},"path":"{path}","ok":true,"ms":1}}"#
        )
    }

    fn lines_of(lines: &[String]) -> Vec<&str> {
        lines.iter().map(String::as_str).collect()
    }

    #[test]
    fn a_reflectors_planning_step_is_one_row() {
        // Issue #998: while `think` ran at `plan.inner.think`, the plan's
        // `plan.think` was taken for a step that had just started, and still
        // was while the step the reflector wrote ran.
        const REFLECTOR: &str = r#"
effects:
  - type: reflector
    name: plan
    effects:
      - {type: prompt, name: think, template: x}
      - {type: prompt, name: propose_steps, template: x}
"#;
        let running = json!({"created_at": "2026-01-01T00:00:01Z", "completed_at": null});
        let done =
            json!({"created_at": "2026-01-01T00:00:01Z", "completed_at": "2026-01-01T00:00:02Z"});
        let live = |rows: &BTreeMap<String, RowStatus>| -> Vec<String> {
            let is_live =
                |s: &RowStatus| matches!(s.kind, StatusKind::Running | StatusKind::LikelyRunning);
            let live = rows.iter().filter(|(_, s)| is_live(s));
            live.map(|(p, _)| p.clone()).collect()
        };

        let mut lines = vec![
            start(0, "prime"),
            start(1, "prime.plan"),
            start(2, "prime.plan.inner"),
            start(3, "prime.plan.inner.think"),
        ];
        let state = json!({"prime": {"value": null, "meta": running,
            "plan": {"value": null, "meta": {"iterations": []}, "inner": {"value": null, "meta": running}}}});
        let rows = rows_of(REFLECTOR, &lines_of(&lines), &state);
        let inner = ["prime.plan", "prime.plan.inner", "prime.plan.inner.think"];
        assert_eq!(live(&rows), [&["prime"][..], &inner].concat());
        let next = &rows["prime.plan.inner.propose_steps"];
        assert_eq!(next.kind, StatusKind::Pending);

        // Its plan is made: the step it wrote runs.
        lines.extend([
            end(3, "prime.plan.inner.think"),
            start(4, "prime.plan.inner.propose_steps"),
            end(4, "prime.plan.inner.propose_steps"),
            end(2, "prime.plan.inner"),
            start(5, "prime.plan.generated.iter_0"),
            start(6, "prime.plan.generated.iter_0.write_it"),
        ]);
        let state = json!({"prime": {"value": null, "meta": running,
            "plan": {"value": null, "meta": {"iterations": []},
                "inner": {"value": true, "meta": done, "think": {"value": "x", "meta": done}, "propose_steps": {"value": "x", "meta": done}},
                "generated": {"iter_0": {"value": null, "meta": running}}}}});
        let rows = rows_of(REFLECTOR, &lines_of(&lines), &state);
        let written = [
            "prime.plan",
            "prime.plan.generated.iter_0",
            "prime.plan.generated.iter_0.write_it",
        ];
        assert_eq!(live(&rows), [&["prime"][..], &written].concat());
    }

    /// `prime.gate`: two steps in `then`, a step and a group in `else`.
    const GATE: &str = r#"
effects:
  - type: if
    name: gate
    if: {mode: cel, expr: "state.input.bug == 'yes'"}
    then:
      - {type: prompt, name: fix, template: x}
      - {type: prompt, name: check, template: x}
    else:
      - {type: prompt, name: reply, template: x}
      - type: dynamic
        name: more
        effects: [{type: prompt, name: tidy, template: x}]
"#;

    /// The run and its `if` under way, `branch` in the `if`'s own node.
    fn gate_running(branch: Value) -> Value {
        json!({"prime": {"value": null, "meta": {"created_at": "2026-01-01T00:00:00Z", "completed_at": null},
            "gate": {"value": null, "meta": {"created_at": "2026-01-01T00:00:01Z", "completed_at": null, "branch": branch}}}})
    }

    #[track_caller]
    fn assert_rows(
        rows: &BTreeMap<String, RowStatus>,
        untaken: &[&str],
        others: &[(&str, StatusKind)],
    ) {
        for path in untaken {
            let row = &rows[*path];
            assert!(
                row.kind == StatusKind::Skipped
                    && row.skip_reason == Some(SkipReason::UntakenBranch),
                "{path}: {row:?}"
            );
        }
        for (path, kind) in others {
            assert_eq!(rows[*path].kind, *kind, "{path}");
        }
    }

    const THEN: [&str; 2] = ["prime.gate.fix", "prime.gate.check"];
    const ELSE: [&str; 3] = [
        "prime.gate.reply",
        "prime.gate.more",
        "prime.gate.more.tidy",
    ];

    #[test]
    fn a_running_ifs_decision_says_which_branch_does_not_run() {
        let took = |branch| {
            let lines = [start(2, "prime.gate"), decision("prime.gate", branch)];
            rows_of(GATE, &lines_of(&lines), &gate_running(Value::Null))
        };
        assert_rows(
            &took(r#""then""#),
            &ELSE,
            &[
                (THEN[0], StatusKind::LikelyRunning),
                (THEN[1], StatusKind::Pending),
            ],
        );
        assert_rows(
            &took(r#""else""#),
            &THEN,
            &[
                (ELSE[0], StatusKind::LikelyRunning),
                (ELSE[2], StatusKind::Pending),
            ],
        );
    }

    #[test]
    fn without_events_a_running_ifs_node_says_it() {
        let rows = rows_of(GATE, &[], &gate_running(json!("then")));
        assert_rows(&rows, &ELSE, &[(THEN[0], StatusKind::LikelyRunning)]);
        let rows = rows_of(GATE, &[], &gate_running(json!("else")));
        assert_rows(&rows, &THEN, &[(ELSE[0], StatusKind::LikelyRunning)]);
        // Not decided, as far as the state goes: a guess, as for any first step.
        let rows = rows_of(GATE, &[], &gate_running(Value::Null));
        assert_rows(&rows, &[], &[(ELSE[0], StatusKind::LikelyRunning)]);
    }

    #[test]
    fn nothing_in_an_if_runs_before_it_has_decided() {
        let lines = [start(2, "prime.gate")];
        let rows = rows_of(GATE, &lines_of(&lines), &gate_running(Value::Null));
        assert_rows(
            &rows,
            &[],
            &[THEN[0], ELSE[0], ELSE[2]].map(|path| (path, StatusKind::Pending)),
        );
    }

    #[test]
    fn an_if_that_runs_again_decides_again() {
        // In an unnamed loop, at one path: the node has the last time's
        // branch until this time's decision.
        let gate = "prime.gate";
        let first = [
            start(2, gate),
            decision(gate, r#""then""#),
            end(2, gate),
            start(3, gate),
        ];
        let state = gate_running(json!("then"));
        let (mut model, plan) = heard(GATE, &lines_of(&first));
        let rows = model.observe(&state, &plan, ProcessState::Running);
        assert_rows(&rows, &[], &[(ELSE[0], StatusKind::Pending)]);
        assert_eq!(model.flatten_run_state(&state)[gate].branch, None);

        let again = [&first[..], &[decision(gate, r#""else""#)]].concat();
        let (mut model, plan) = heard(GATE, &lines_of(&again));
        let rows = model.observe(&state, &plan, ProcessState::Running);
        assert_rows(&rows, &THEN, &[(ELSE[0], StatusKind::LikelyRunning)]);
        assert_eq!(
            model.flatten_run_state(&state)[gate].branch.as_deref(),
            Some("else")
        );
    }

    #[test]
    fn a_resumed_run_waits_for_its_own_decision() {
        let interrupted = r#"{"v":1,"seq":9,"ts":"2026-01-01T00:00:09Z","ev":"run_end","ok":false,"error":"Interrupted (Ctrl-C/SIGINT)"}"#;
        let resumed =
            r#"{"v":1,"seq":1,"ts":"2026-01-02T00:00:00Z","ev":"run_start","run_id":"r2","pid":2}"#;
        let gate = "prime.gate";
        let lines = [
            start(2, gate),
            decision(gate, r#""then""#),
            interrupted.to_string(),
            resumed.to_string(),
            start(2, gate),
        ];
        let rows = rows_of(GATE, &lines_of(&lines), &gate_running(json!("then")));
        assert_rows(&rows, &[], &[(ELSE[0], StatusKind::Pending)]);
    }

    #[test]
    fn passes_at_one_path_at_once_say_nothing_of_each_others_branch() {
        // An unnamed `flow: tree` loop: two passes of the `if` open, one
        // took `then` and the other `else`, whose `more` is still to run.
        let gate = "prime.gate";
        let lines = [
            start(2, gate),
            start(3, gate),
            decision(gate, r#""then""#),
            decision(gate, r#""else""#),
            start(4, "prime.gate.reply"),
        ];
        let rows = rows_of(GATE, &lines_of(&lines), &gate_running(Value::Null));
        assert_rows(
            &rows,
            &[],
            &[
                (ELSE[2], StatusKind::Pending),
                (THEN[1], StatusKind::Pending),
            ],
        );
        // Once both have ended, the next one speaks for itself again.
        let more = [
            &lines[..],
            &[
                end(2, gate),
                end(3, gate),
                start(5, gate),
                decision(gate, r#""then""#),
            ],
        ]
        .concat();
        let rows = rows_of(GATE, &lines_of(&more), &gate_running(Value::Null));
        assert_rows(&rows, &ELSE[1..], &[]);
    }

    #[test]
    fn an_if_whose_condition_failed_runs_its_else() {
        // `on_error: continue`: the node has the error and reads as ended
        // before `else` runs.
        let state = json!({"prime": {"value": null, "meta": {"created_at": "2026-01-01T00:00:00Z", "completed_at": null},
            "gate": {"value": null, "meta": {"created_at": "2026-01-01T00:00:01Z", "completed_at": "2026-01-01T00:00:02Z", "error": "no such key", "branch": "else"}}}});
        let lines = [
            start(2, "prime.gate"),
            decision("prime.gate", r#""else""#),
            start(3, "prime.gate.reply"),
        ];
        let rows = rows_of(GATE, &lines_of(&lines), &state);
        assert_rows(
            &rows,
            &THEN,
            &[
                (ELSE[0], StatusKind::Running),
                (ELSE[2], StatusKind::Pending),
            ],
        );
    }

    #[test]
    fn what_follows_an_if_waits_while_its_else_still_runs() {
        // The same `on_error: continue`: the node reads as ended.
        let doc = format!(
            "{GATE}    on_error: continue\n  - {{type: prompt, name: after, template: x}}\n"
        );
        let mut state = gate_running(json!("else"));
        let gate = &mut state["prime"]["gate"]["meta"];
        gate["completed_at"] = json!("2026-01-01T00:00:02Z");
        gate["error"] = json!("no such key");
        let lines = [
            start(2, "prime.gate"),
            decision("prime.gate", r#""else""#),
            start(3, "prime.gate.reply"),
        ];
        let rows = rows_of(&doc, &lines_of(&lines), &state);
        assert_rows(&rows, &[], &[("prime.after", StatusKind::Pending)]);

        let more = [
            &lines[..],
            &[end(3, "prime.gate.reply"), end(2, "prime.gate")],
        ]
        .concat();
        let rows = rows_of(&doc, &lines_of(&more), &state);
        assert_rows(&rows, &[], &[("prime.after", StatusKind::LikelyRunning)]);
    }

    #[test]
    fn a_pass_that_ended_does_not_end_the_others_at_its_path() {
        // An unnamed `flow: tree` loop: the pass that took `then` has ended
        // and the state holds its node, while the other one's `else` runs.
        let gate = "prime.gate";
        let lines = [
            start(2, gate),
            start(3, gate),
            decision(gate, r#""then""#),
            decision(gate, r#""else""#),
            end(3, gate),
            start(4, "prime.gate.reply"),
        ];
        let mut state = gate_running(json!("then"));
        state["prime"]["gate"]["meta"]["completed_at"] = json!("2026-01-01T00:00:03Z");
        let rows = rows_of(GATE, &lines_of(&lines), &state);
        assert_rows(
            &rows,
            &[],
            &[
                (ELSE[0], StatusKind::Running),
                (ELSE[2], StatusKind::Pending),
            ],
        );
    }

    #[test]
    fn a_resumed_run_has_no_branch_until_it_has_decided() {
        // A new osi on a run that resumes a saved state: the engine starts
        // `gate` again and leaves the branch of last time in its node.
        let doc = GATE.replace(
            "effects:\n  - type: if\n    name: gate",
            "effects:\n  - {type: prompt, name: before, template: x}\n  - type: if\n    name: gate",
        );
        let state = json!({
            "runtime": {"last_run": {"started_at": "2026-01-02T00:00:00Z"}},
            "prime": {"value": null, "meta": {"created_at": "2026-01-02T00:00:00Z", "completed_at": null},
                "before": {"value": "", "meta": {"created_at": "2026-01-01T00:00:00Z", "completed_at": "2026-01-01T00:00:01Z", "error": null}},
                "gate": {"value": null, "meta": {"created_at": "2026-01-02T00:00:01Z", "completed_at": null, "branch": "then"}}}});
        let run_start =
            r#"{"v":1,"seq":0,"ts":"2026-01-02T00:00:00Z","ev":"run_start","run_id":"r2","pid":2}"#;
        let started = [run_start.to_string(), start(2, "prime.gate")];
        let (mut model, plan) = heard(&doc, &lines_of(&started));
        let rows = model.observe(&state, &plan, ProcessState::Running);
        assert_rows(
            &rows,
            &[],
            &[
                (THEN[0], StatusKind::Pending),
                (ELSE[0], StatusKind::Pending),
            ],
        );
        assert_eq!(model.flatten_run_state(&state)["prime.gate"].branch, None);
        assert!(
            model.sightings().decisions().is_empty(),
            "no decision to tell of yet"
        );
    }

    #[test]
    fn an_if_that_ended_without_a_branch_leaves_its_steps_skipped() {
        // Its condition failed under `on_error: skip`, and the `use` it is
        // in has ended and taken its nodes out of the state.
        let lines = [
            start(2, "prime.gate"),
            decision("prime.gate", "null"),
            end(2, "prime.gate"),
        ];
        let state = json!({"prime": {"value": null, "meta": {"created_at": "2026-01-01T00:00:00Z", "completed_at": "2026-01-01T00:00:09Z", "error": null}}});
        let rows = rows_of(GATE, &lines_of(&lines), &state);
        assert_rows(
            &rows,
            &[],
            &[THEN[0], THEN[1], ELSE[0], ELSE[2]].map(|path| (path, StatusKind::Skipped)),
        );
    }

    #[test]
    fn an_unnamed_if_inside_a_named_one_does_not_speak_for_it() {
        // Both write their decisions at `prime.gate`, the named one first.
        let doc = r#"
effects:
  - type: if
    name: gate
    if: {mode: cel, expr: "true"}
    then:
      - type: if
        if: {mode: cel, expr: "false"}
        then: [{type: prompt, name: a, template: x}]
        else: [{type: prompt, name: b, template: x}]
    else: [{type: prompt, name: c, template: x}]
"#;
        let lines = [
            start(2, "prime.gate"),
            decision("prime.gate", r#""then""#),
            decision("prime.gate", r#""else""#),
        ];
        let rows = rows_of(doc, &lines_of(&lines), &gate_running(Value::Null));
        assert_rows(
            &rows,
            &["prime.gate.c"],
            &[("prime.gate.b", StatusKind::LikelyRunning)],
        );
    }

    #[test]
    fn a_name_in_both_branches_is_whichever_runs() {
        let doc = r#"
effects:
  - type: if
    name: gate
    if: {mode: cel, expr: "true"}
    then: [{type: prompt, name: draft, template: x}, {type: prompt, name: publish, template: x}]
    else: [{type: prompt, name: draft, template: x}, {type: prompt, name: reject, template: x}]
"#;
        let mut state = gate_running(json!("then"));
        state["prime"]["gate"]["draft"] = json!({"value": null, "meta": {"created_at": "2026-01-01T00:00:02Z", "completed_at": null}});
        let rows = rows_of(doc, &[], &state);
        assert_rows(
            &rows,
            &["prime.gate.reject"],
            &[
                ("prime.gate.draft", StatusKind::Running),
                ("prime.gate.publish", StatusKind::Pending),
            ],
        );
        for branch in [r#""then""#, r#""else""#] {
            let lines = [start(2, "prime.gate"), decision("prime.gate", branch)];
            let rows = rows_of(doc, &lines_of(&lines), &gate_running(Value::Null));
            assert_rows(
                &rows,
                &[],
                &[("prime.gate.draft", StatusKind::LikelyRunning)],
            );
        }
    }

    #[test]
    fn an_if_inside_an_if_goes_by_its_own_decision() {
        // One `gate` in each branch of `outer`, at one path, with steps of
        // their own.
        let doc = r#"
effects:
  - type: if
    name: outer
    if: {mode: cel, expr: "false"}
    then:
      - type: if
        name: gate
        if: {mode: cel, expr: "true"}
        then: [{type: prompt, name: a, template: x}]
        else: [{type: prompt, name: b, template: x}]
    else:
      - type: if
        name: gate
        if: {mode: cel, expr: "true"}
        then: [{type: prompt, name: c, template: x}, {type: prompt, name: d, template: x}]
        else: [{type: prompt, name: e, template: x}]
      - {type: prompt, name: after, template: x}
"#;
        let lines = [
            start(2, "prime.outer"),
            decision("prime.outer", r#""else""#),
            start(3, "prime.outer.gate"),
            decision("prime.outer.gate", r#""then""#),
            start(4, "prime.outer.gate.c"),
        ];
        let running = json!({"created_at": "2026-01-01T00:00:01Z", "completed_at": null});
        let state = json!({"prime": {"value": null, "meta": running, "outer": {"value": null, "meta": running, "gate": {"value": null, "meta": running}}}});
        let rows = rows_of(doc, &lines_of(&lines), &state);
        assert_rows(
            &rows,
            &["prime.outer.gate.b", "prime.outer.gate.e"],
            &[
                ("prime.outer.gate.c", StatusKind::Running),
                ("prime.outer.gate.a", StatusKind::Pending),
                ("prime.outer.gate.d", StatusKind::Pending),
                ("prime.outer.after", StatusKind::Pending),
            ],
        );
    }

    #[test]
    fn a_named_loops_pass_template_is_never_seeded_as_a_stale_pending_row() {
        use electricity_bytecode::{
            EffectPath, LeafKind, LoopId, LoopSpec, NodeKind, OnError, Op, Region, ToolOp,
        };

        let root_path = EffectPath::root();
        let loop_path = root_path.push_name("each_chain");
        let pass_path = loop_path.push_pass(LoopId(0));
        let body_path = pass_path.push_name("nap");
        let program = electricity_bytecode::Program {
            root: Op {
                path: root_path,
                name: Some("prime".to_string()),
                kind: NodeKind::Control(Region::Block {
                    ops: vec![Op {
                        path: loop_path,
                        name: Some("each_chain".to_string()),
                        kind: NodeKind::Control(Region::Loop {
                            name: Some("each_chain".to_string()),
                            spec: LoopSpec::Each {
                                in_path: "prime.items".to_string(),
                                as_name: "item".to_string(),
                                truncate: false,
                            },
                            body: Box::new(Region::Block {
                                ops: vec![Op {
                                    path: body_path,
                                    name: Some("nap".to_string()),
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
                                }],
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
            },
            prompts: Default::default(),
            effect_names: Default::default(),
            document: None,
            runtime_block: None,
            interface: None,
            adapter: None,
            model: None,
        };
        let plan = PlanTree::from_program(&program);
        let mut model = RunModel::new();
        let state = json!({"prime": {"value": null, "meta": {"completed_at": null},
            "each_chain": {"value": null, "meta": {"completed_at": null},
                "iter_0": {"nap": {"value": "", "meta": {"completed_at": "t1", "error": null}}}
            }
        }});
        let rows = model.observe(&state, &plan, ProcessState::Running);
        assert_eq!(rows["prime.each_chain.iter_0.nap"].kind, StatusKind::Done);
        assert!(
            !rows.keys().any(|k| k.contains("iter_*")),
            "a pass-template row should never be seeded: {:?}",
            rows.keys().collect::<Vec<_>>()
        );
    }

    #[test]
    fn an_open_start_is_running_even_absent_from_state() {
        // A tree branch is never visible in state while it runs
        // (DESIGN.md §1.4); events are the only way to see it at all.
        let mut model = RunModel::new();
        model.observe_event(&Event::Start {
            ts: "t0".to_string(),
            id: Some(1),
            path: "prime.fan.a".to_string(),
            label: None,
        });
        let state = json!({"prime": {"value": null, "meta": {"completed_at": null}}});
        let rows = model.observe(&state, &PlanTree::empty(), ProcessState::Running);
        assert_eq!(rows["prime.fan.a"].kind, StatusKind::Running);
    }

    #[test]
    fn an_end_with_ok_is_done_and_an_end_with_error_is_failed() {
        let mut model = RunModel::new();
        model.observe_event(&Event::Start {
            ts: "t0".to_string(),
            id: Some(1),
            path: "prime.a".to_string(),
            label: None,
        });
        model.observe_event(&Event::End {
            ts: "t1".to_string(),
            id: Some(1),
            path: "prime.a".to_string(),
            ok: true,
            ms: Some(5),
            error: None,
            tokens_sent: None,
            tokens_received: None,
            tokens_cached_in: None,
            tokens_cache_write: None,
            cost_usd: None,
        });
        model.observe_event(&Event::Start {
            ts: "t0".to_string(),
            id: Some(2),
            path: "prime.b".to_string(),
            label: None,
        });
        model.observe_event(&Event::End {
            ts: "t1".to_string(),
            id: Some(2),
            path: "prime.b".to_string(),
            ok: false,
            ms: Some(5),
            error: Some("boom".to_string()),
            tokens_sent: None,
            tokens_received: None,
            tokens_cached_in: None,
            tokens_cache_write: None,
            cost_usd: None,
        });
        let state = json!({"prime": {"value": null, "meta": {"completed_at": null}}});
        let rows = model.observe(&state, &PlanTree::empty(), ProcessState::Running);
        assert_eq!(rows["prime.a"].kind, StatusKind::Done);
        assert_eq!(rows["prime.b"].kind, StatusKind::Failed);
    }

    #[test]
    fn an_end_with_error_and_on_error_skip_in_the_plan_is_failed_handled() {
        use electricity_bytecode::{EffectPath, LeafKind, NodeKind, OnError, Op, Region, ToolOp};

        let root_path = EffectPath::root();
        let child_path = root_path.push_name("flaky");
        let program = electricity_bytecode::Program {
            root: Op {
                path: root_path,
                name: Some("prime".to_string()),
                kind: NodeKind::Control(Region::Block {
                    ops: vec![Op {
                        path: child_path,
                        name: Some("flaky".to_string()),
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
                        on_error: OnError::Skip,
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
            },
            prompts: Default::default(),
            effect_names: Default::default(),
            document: None,
            runtime_block: None,
            interface: None,
            adapter: None,
            model: None,
        };
        let plan = PlanTree::from_program(&program);

        let mut model = RunModel::new();
        model.observe_event(&Event::Start {
            ts: "t0".to_string(),
            id: Some(1),
            path: "prime.flaky".to_string(),
            label: None,
        });
        model.observe_event(&Event::End {
            ts: "t1".to_string(),
            id: Some(1),
            path: "prime.flaky".to_string(),
            ok: false,
            ms: Some(5),
            error: Some("boom".to_string()),
            tokens_sent: None,
            tokens_received: None,
            tokens_cached_in: None,
            tokens_cache_write: None,
            cost_usd: None,
        });
        let state = json!({"prime": {"value": null, "meta": {"completed_at": null}}});
        let rows = model.observe(&state, &plan, ProcessState::Running);
        assert_eq!(rows["prime.flaky"].kind, StatusKind::FailedHandled);
    }

    #[test]
    fn an_open_start_is_cancelled_when_run_end_arrives_interrupted() {
        let mut model = RunModel::new();
        model.observe_event(&Event::Start {
            ts: "t0".to_string(),
            id: Some(1),
            path: "prime.slow".to_string(),
            label: None,
        });
        model.observe_event(&Event::RunEnd {
            ts: "t1".to_string(),
            ok: false,
            error: Some("Interrupted (Ctrl-C/SIGINT)".to_string()),
            signal: Some("SIGINT".to_string()),
        });
        assert!(model.run_ended_by_events());
        let state = json!({"prime": {"value": null, "meta": {"completed_at": null}}});
        let rows = model.observe(&state, &PlanTree::empty(), ProcessState::exited(true));
        assert_eq!(rows["prime.slow"].kind, StatusKind::Cancelled);
    }

    #[test]
    fn an_open_start_is_aborted_when_the_process_exits_with_no_run_end() {
        let mut model = RunModel::new();
        model.observe_event(&Event::Start {
            ts: "t0".to_string(),
            id: Some(1),
            path: "prime.slow".to_string(),
            label: None,
        });
        assert!(!model.run_ended_by_events());
        let state = json!({"prime": {"value": null, "meta": {"completed_at": null}}});
        let rows = model.observe(&state, &PlanTree::empty(), ProcessState::exited(false));
        assert_eq!(rows["prime.slow"].kind, StatusKind::Aborted);
    }

    /// Beside an open question another branch was working when the engine went.
    #[test]
    fn of_a_paused_run_only_what_is_around_its_question_goes_on() {
        let begun = |more: Value| {
            let mut meta = json!({"created_at": "2026-12-30T10:00:00Z", "completed_at": null});
            let more = more.as_object().unwrap().clone();
            meta.as_object_mut().unwrap().extend(more);
            meta
        };
        let asked = json!({"question": {"id": "run-1/1", "asked_at": "2026-12-30T10:00:00Z"}});
        let state = json!({"prime": {"meta": begun(json!({})), "both": {
            "meta": begun(json!({})),
            "go": {"value": null, "meta": begun(asked)},
            "slow": {"value": null, "meta": begun(json!({}))}
        }}});
        let kinds = |process| {
            let mut model = RunModel::new();
            let rows = model.observe(&state, &PlanTree::empty(), process);
            ["prime.both.go", "prime.both.slow"].map(|path| rows[path].kind)
        };
        let (asks, runs) = (StatusKind::Asks, StatusKind::Running);
        assert_eq!(kinds(ProcessState::Running), [asks, runs]);
        let pending = StatusKind::Pending;
        assert_eq!(kinds(ProcessState::Paused), [asks, pending]);
    }

    #[test]
    fn run_start_pid_and_id_are_recorded() {
        let mut model = RunModel::new();
        assert_eq!(model.run_start_pid(), None);
        model.observe_event(&Event::RunStart {
            ts: "t0".to_string(),
            run_id: "abc".to_string(),
            pid: Some(4242),
            engine: None,
            config: None,
            label: None,
        });
        assert_eq!(model.run_start_pid(), Some(4242));
        assert_eq!(model.run_start_id(), Some("abc"));
    }

    #[test]
    fn a_retry_reopens_a_path_events_already_marked_ended() {
        // A path's `end` must not keep answering for it forever once a
        // fresh `start` reuses the same path (a retry, or the next
        // tree-flow instance reusing an unnamed path, DESIGN.md §2.3).
        let mut model = RunModel::new();
        model.observe_event(&Event::Start {
            ts: "t0".to_string(),
            id: Some(1),
            path: "prime.flaky".to_string(),
            label: None,
        });
        model.observe_event(&Event::End {
            ts: "t1".to_string(),
            id: Some(1),
            path: "prime.flaky".to_string(),
            ok: false,
            ms: Some(5),
            error: Some("boom".to_string()),
            tokens_sent: None,
            tokens_received: None,
            tokens_cached_in: None,
            tokens_cache_write: None,
            cost_usd: None,
        });
        model.observe_event(&Event::Start {
            ts: "t2".to_string(),
            id: Some(2),
            path: "prime.flaky".to_string(),
            label: None,
        });
        let state = json!({"prime": {"value": null, "meta": {"completed_at": null}}});
        let rows = model.observe(&state, &PlanTree::empty(), ProcessState::Running);
        assert_eq!(rows["prime.flaky"].kind, StatusKind::Running);
    }

    #[test]
    fn an_end_with_id_null_closes_the_oldest_open_idd_start_at_its_path() {
        // Issue #433: an `end` naming no `id` of its own can still
        // close a `start` that had one, at the same path -- without
        // this, the id'd `start` stays open forever, and the row ends
        // the run looking cancelled/aborted instead of however it
        // really ended.
        let mut model = RunModel::new();
        model.observe_event(&Event::Start {
            ts: "t0".to_string(),
            id: Some(7),
            path: "prime.flaky".to_string(),
            label: None,
        });
        model.observe_event(&Event::End {
            ts: "t1".to_string(),
            id: None,
            path: "prime.flaky".to_string(),
            ok: true,
            ms: Some(5),
            error: None,
            tokens_sent: None,
            tokens_received: None,
            tokens_cached_in: None,
            tokens_cache_write: None,
            cost_usd: None,
        });
        let state = json!({"prime": {"value": null, "meta": {"completed_at": null}}});
        let rows = model.observe(&state, &PlanTree::empty(), ProcessState::exited(true));
        assert_eq!(rows["prime.flaky"].kind, StatusKind::Done);
    }

    #[test]
    fn an_end_with_id_null_closes_the_oldest_of_several_open_idd_starts_at_its_path() {
        // Several concurrent instances at the same unnamed path
        // (tree-flow passes reusing it, DESIGN.md §2.3), each with its
        // own id: an `end` with no id of its own must close the
        // oldest still-open one, not an arbitrary one or the newest.
        let mut model = RunModel::new();
        model.observe_event(&Event::Start {
            ts: "t0".to_string(),
            id: Some(1),
            path: "prime.u_nap".to_string(),
            label: None,
        });
        model.observe_event(&Event::Start {
            ts: "t1".to_string(),
            id: Some(2),
            path: "prime.u_nap".to_string(),
            label: None,
        });
        model.observe_event(&Event::End {
            ts: "t2".to_string(),
            id: None,
            path: "prime.u_nap".to_string(),
            ok: true,
            ms: Some(5),
            error: None,
            tokens_sent: None,
            tokens_received: None,
            tokens_cached_in: None,
            tokens_cache_write: None,
            cost_usd: None,
        });
        assert!(model.open_by_id.values().any(|p| p == "prime.u_nap"));
        assert_eq!(
            model.open_by_id.get(&2).map(String::as_str),
            Some("prime.u_nap"),
            "the oldest id (1), not the newest (2), should have closed"
        );
    }

    /// Issue #944: a pass's own node has no times, so its span is its
    /// steps': the first start to the last end, whatever order they
    /// ran in and however deep they sit.
    #[test]
    fn a_pass_goes_from_the_first_start_to_the_last_end() {
        let subtree_span_s = |path, flat| {
            let (from, to) = subtree_span(path, flat)?;
            duration_seconds(from, to)
        };
        let step = |start: Option<&str>, end: Option<&str>| json!({"value": null, "meta": {"created_at": start, "completed_at": end}});
        let state = json!({"prime": {"fan": {
            "iter_0": {
                "a": step(Some("2026-01-01T00:00:10Z"), Some("2026-01-01T00:00:12Z")),
                "b": step(Some("2026-01-01T00:00:10.500000Z"), Some("2026-01-01T00:00:55Z")),
                "c": {
                    "value": null,
                    "meta": {"created_at": "2026-01-01T00:00:12Z", "completed_at": "2026-01-01T00:00:20Z"},
                    "inner": step(Some("2026-01-01T00:00:13Z"), Some("2026-01-01T00:00:19Z")),
                },
            },
            "iter_1": {"a": step(Some("2026-01-01T00:00:10Z"), None)},
            "iter_2": {
                "a": step(None, Some("2026-01-01T00:00:09Z")),
                "b": step(Some("2026-01-01T00:00:10Z"), None),
            },
            "iter_10": {"a": step(Some("2025-01-01T00:00:00Z"), Some("2027-01-01T00:00:00Z"))},
        }}});
        let flat = flatten_state(&state);
        assert_eq!(subtree_span_s("prime.fan.iter_0", &flat), Some(45.0));
        assert_eq!(subtree_span_s("prime.fan.iter_1", &flat), None);
        assert_eq!(subtree_span_s("prime.fan.iter_2", &flat), None);
        assert_eq!(subtree_span_s("prime.fan.iter_3", &flat), None);
    }

    /// The token rule (issue #527): a
    /// retried prompt where the two candidate pairs actually
    /// *disagree*, so the test can tell them apart — unlike a
    /// retryable adapter error (which carries no tokens of its own),
    /// a `prompt_type: json` reply that fails to *decode* still
    /// spends real tokens on that attempt (`core/prompt.py`'s
    /// `_generate_with_fallbacks`: a decode failure is retryable, and
    /// every attempt's tokens accumulate into `_total` regardless of
    /// whether it won). This state is `cof run`'s and electricity's
    /// own real final state (not hand-written) for the identical
    /// scenario: a first reply of invalid JSON with `tokens_sent: 5`/
    /// `tokens_received: 7`, then a valid one with `11`/`22` —
    /// confirmed by running both engines with the scripted adapter.
    /// Both wrote the identical `tokens_sent_total: 16`/
    /// `tokens_received_total: 29` and the identical
    /// `runtime.last_run.totals` from it — the plain pair
    /// (`tokens_sent: 11`/`tokens_received: 22`, the winning attempt
    /// only) does not match those totals, so a rule that read the
    /// plain pair instead would fail this test.
    #[test]
    fn subtree_tokens_matches_run_totals_for_a_retried_prompt_on_cof() {
        let state = json!({
            "runtime": {"last_run": {"totals": {"tokens_sent": 16, "tokens_received": 29}}},
            "prime": {"value": true, "meta": {
                "completed_at": "t1", "error": null, "tokens_sent": null, "tokens_received": null
            },
            "ask": {"value": {"ans": "ok"}, "meta": {
                "created_at": "t0", "completed_at": "t1", "error": null,
                "prompt_type": "json",
                "retries_used": 1,
                "tokens_sent": 11, "tokens_received": 22,
                "tokens_sent_total": 16, "tokens_received_total": 29,
                "fallback_attempts": [
                    {"adapter": "scripted", "model": "scripted-model", "status": "succeeded",
                     "error": null, "tokens_sent": 11, "tokens_received": 22}
                ]
            }}}
        });
        assert_token_rule_holds(&state);
    }

    /// [`subtree_tokens_matches_run_totals_for_a_retried_prompt_on_cof`],
    /// electricity's own final state for the identical scenario and
    /// identical replies file — the two engines agree byte-for-byte
    /// on both the `_total` pair and `runtime.last_run.totals`.
    #[test]
    fn subtree_tokens_matches_run_totals_for_a_retried_prompt_on_electricity() {
        let state = json!({
            "runtime": {"last_run": {"totals": {"tokens_sent": 16, "tokens_received": 29}}},
            "prime": {"value": true, "meta": {
                "completed_at": "t1", "error": null, "tokens_sent": null, "tokens_received": null
            },
            "ask": {"value": {"ans": "ok"}, "meta": {
                "created_at": "t0", "completed_at": "t1", "error": null,
                "prompt_type": "json",
                "retries_used": 1,
                "tokens_sent": 11, "tokens_received": 22,
                "tokens_sent_total": 16, "tokens_received_total": 29,
                "fallback_attempts": [
                    {"adapter": "scripted", "model": "scripted-model", "status": "succeeded",
                     "error": null, "tokens_sent": 11, "tokens_received": 22}
                ]
            }}}
        });
        assert_token_rule_holds(&state);
    }

    fn assert_token_rule_holds(state: &Value) {
        let flat = flatten_state(state);
        let totals = run_totals(state).unwrap();
        let (sent, received) = subtree_tokens("prime", &flat);
        assert_eq!(sent, totals["tokens_sent"].as_u64().unwrap());
        assert_eq!(received, totals["tokens_received"].as_u64().unwrap());
        assert_eq!((sent, received), (16, 29));
        // The plain pair (the winning attempt only) must *not* match —
        // otherwise this test could not actually tell the two rules
        // apart.
        assert_ne!((sent, received), (11, 22));
    }

    /// Issue #627: `node_cached_tokens` reads `None` for either key
    /// the provider never reported, never a false `Some(0)`.
    #[test]
    fn node_cached_tokens_reads_none_for_a_node_with_neither_key() {
        let meta = json!({"tokens_sent": 100, "tokens_received": 50});
        assert_eq!(node_cached_tokens(&meta), (None, None));
    }

    /// Issue #627: `node_cached_tokens` reads whichever of the two
    /// keys the provider actually wrote, independently of the other.
    #[test]
    fn node_cached_tokens_reads_each_key_independently() {
        let meta = json!({"tokens_cached_in": 2_000_000});
        assert_eq!(node_cached_tokens(&meta), (Some(2_000_000), None));
        let meta = json!({"tokens_cache_write": 50_000});
        assert_eq!(node_cached_tokens(&meta), (None, Some(50_000)));
    }

    /// Issue #627/#780: `subtree_cached_tokens` sums every descendant
    /// that reported cached input, and reads `None` only when none
    /// of them did at all.
    #[test]
    fn subtree_cached_tokens_sums_the_subtree_and_is_none_with_nothing_reported() {
        let state = json!({"prime": {"value": null, "meta": {"completed_at": "t1"},
            "a": {"value": 1, "meta": {"completed_at": "t1", "tokens_cached_in": 100}},
            "b": {"value": 2, "meta": {"completed_at": "t1", "tokens_cached_in": 200}},
            "c": {"value": 3, "meta": {"completed_at": "t1"}}
        }});
        let flat = flatten_state(&state);
        assert_eq!(subtree_cached_tokens("prime", &flat), Some(300));
        assert_eq!(subtree_cached_tokens("prime.c", &flat), None);
    }

    /// Issue #650's own seam: an unnamed loop's passes reuse the same
    /// path, but `--events` still gives each pass its own id, so
    /// `step_intervals` logs both passes as separate intervals rather
    /// than overwriting one with the other.
    #[test]
    fn step_intervals_pairs_an_unnamed_loops_passes_by_event_id() {
        let mut model = RunModel::new();
        model.observe_event(&Event::Start {
            ts: "2026-01-01T00:00:00Z".to_string(),
            id: Some(1),
            path: "prime.u_nap".to_string(),
            label: None,
        });
        model.observe_event(&Event::End {
            ts: "2026-01-01T00:00:05Z".to_string(),
            id: Some(1),
            path: "prime.u_nap".to_string(),
            ok: true,
            ms: Some(5000),
            error: None,
            tokens_sent: None,
            tokens_received: None,
            tokens_cached_in: None,
            tokens_cache_write: None,
            cost_usd: None,
        });
        model.observe_event(&Event::Start {
            ts: "2026-01-01T00:00:05Z".to_string(),
            id: Some(2),
            path: "prime.u_nap".to_string(),
            label: None,
        });
        model.observe_event(&Event::End {
            ts: "2026-01-01T00:00:12Z".to_string(),
            id: Some(2),
            path: "prime.u_nap".to_string(),
            ok: true,
            ms: Some(7000),
            error: None,
            tokens_sent: None,
            tokens_received: None,
            tokens_cached_in: None,
            tokens_cache_write: None,
            cost_usd: None,
        });
        let intervals = model.step_intervals();
        assert_eq!(intervals.len(), 2);
        assert_eq!(intervals[0].start_ts, "2026-01-01T00:00:00Z");
        assert_eq!(intervals[0].end_ts, "2026-01-01T00:00:05Z");
        assert_eq!(intervals[1].start_ts, "2026-01-01T00:00:05Z");
        assert_eq!(intervals[1].end_ts, "2026-01-01T00:00:12Z");
        assert!(intervals.iter().all(|i| i.path == "prime.u_nap"));
    }

    /// Issue #780: an id-paired `start`/`end` interval whose own
    /// `end` line carries no tokens or cost (an engine that doesn't
    /// write #860's own token-count fields on it yet) has none of
    /// its own at push time, but once the matching state node shows
    /// the pass finished, `observe`'s own "just finished" hook
    /// backfills them onto that same interval rather than logging a
    /// second one or leaving it without figures forever.
    #[test]
    fn step_intervals_with_id_events_backfill_tokens_from_state() {
        let mut model = RunModel::new();
        model.observe_event(&Event::Start {
            ts: "2026-01-01T00:00:00Z".to_string(),
            id: Some(1),
            path: "prime.gate".to_string(),
            label: None,
        });
        model.observe_event(&Event::End {
            ts: "2026-01-01T00:00:05Z".to_string(),
            id: Some(1),
            path: "prime.gate".to_string(),
            ok: true,
            ms: Some(5000),
            error: None,
            tokens_sent: None,
            tokens_received: None,
            tokens_cached_in: None,
            tokens_cache_write: None,
            cost_usd: None,
        });
        let intervals = model.step_intervals();
        assert_eq!(intervals.len(), 1);
        assert_eq!(intervals[0].tokens_sent, None);
        assert_eq!(intervals[0].tokens_received, None);
        assert_eq!(intervals[0].cost_usd, None);

        let state = json!({"prime": {"value": null, "meta": {"completed_at": null},
            "gate": {"value": "ok", "meta": {
                "created_at": "2026-01-01T00:00:00Z",
                "completed_at": "2026-01-01T00:00:05Z",
                "error": null,
                "tokens_sent": 348,
                "tokens_received": 41,
                "cost_usd": 0.012
            }}
        }});
        model.observe(&state, &PlanTree::empty(), ProcessState::Running);
        // Re-observing the same finished snapshot again (the TUI's
        // own redraw tick) must not log a second interval, nor undo
        // the backfill.
        model.observe(&state, &PlanTree::empty(), ProcessState::Running);

        let intervals = model.step_intervals();
        assert_eq!(intervals.len(), 1, "no second interval from state");
        assert_eq!(intervals[0].start_ts, "2026-01-01T00:00:00Z");
        assert_eq!(intervals[0].end_ts, "2026-01-01T00:00:05Z");
        assert_eq!(intervals[0].tokens_sent, Some(348));
        assert_eq!(intervals[0].tokens_received, Some(41));
        assert_eq!(intervals[0].cost_usd, Some(0.012));
    }

    /// The state's figures for a finished call replace what its `end`
    /// line gave: its cost doesn't count twice, and its tokens count.
    #[test]
    fn seen_cost_takes_a_calls_figures_from_state_in_place_of_its_end_lines() {
        let mut model = RunModel::new();
        let calls = [("prime.priced", Some(0.5)), ("prime.unpriced", None)];
        for (id, (path, cost_usd)) in (1..).zip(calls) {
            model.observe_event(&Event::Start {
                ts: "2026-01-01T00:00:00Z".to_string(),
                id: Some(id),
                path: path.to_string(),
                label: None,
            });
            model.observe_event(&Event::End {
                ts: "2026-01-01T00:00:05Z".to_string(),
                id: Some(id),
                path: path.to_string(),
                ok: true,
                ms: Some(5000),
                error: None,
                tokens_sent: None,
                tokens_received: None,
                tokens_cached_in: None,
                tokens_cache_write: None,
                cost_usd,
            });
        }
        let by_events = SeenCost {
            usd: 0.5,
            ..Default::default()
        };
        assert_eq!(model.seen_cost(), by_events);

        let node = |cost_usd: Option<f64>| {
            json!({"value": "ok", "meta": {
                "created_at": "2026-01-01T00:00:00Z",
                "completed_at": "2026-01-01T00:00:05Z",
                "error": null,
                "tokens_sent": 90,
                "tokens_received": 10,
                "cost_usd": cost_usd
            }})
        };
        let state = json!({"prime": {"value": null, "meta": {"completed_at": null},
            "priced": node(Some(0.75)), "unpriced": node(None)
        }});
        model.observe(&state, &PlanTree::empty(), ProcessState::Running);
        model.observe(&state, &PlanTree::empty(), ProcessState::Running);
        let with_state = SeenCost {
            usd: 0.75,
            priced_tokens: 100,
            unpriced_tokens: 100,
        };
        assert_eq!(model.seen_cost(), with_state);
    }

    /// Issue #872: state can show an id-paired pass already finished
    /// before the matching `end` line has been read at all -- there
    /// is no unfilled interval yet for the usual backfill above to
    /// find. Without `pending_state_tokens`, the figures are simply
    /// dropped; the parent's own node is also made to vanish from a
    /// later snapshot (the `use`-with-`outputs:` shape issue #872
    /// describes) before that `end` line finally arrives, so nothing
    /// about the child is left in state to re-read them from either.
    #[test]
    fn push_state_interval_keeps_a_passes_tokens_until_its_end_line_is_read() {
        let mut model = RunModel::new();
        // The `start` event's own `ts` (both engines' millisecond
        // format, issue #872) and state's own `created_at` for the
        // same pass (both engines' microsecond format) are never the
        // same string in a real run -- a lookup keyed on either one
        // of these against the other would never match.
        model.observe_event(&Event::Start {
            ts: "2026-01-01T00:00:00.000Z".to_string(),
            id: Some(1),
            path: "prime.gate".to_string(),
            label: None,
        });
        let state = json!({"prime": {"value": null, "meta": {"completed_at": null},
            "gate": {"value": "ok", "meta": {
                "created_at": "2026-01-01T00:00:00.123456+00:00",
                "completed_at": "2026-01-01T00:00:05.654321+00:00",
                "error": null,
                "tokens_sent": 348,
                "tokens_received": 41,
                "cost_usd": 0.012
            }}
        }});
        model.observe(&state, &PlanTree::empty(), ProcessState::Running);
        // Events cover this path, and its own `end` line hasn't
        // arrived yet -- nothing logged so far.
        assert_eq!(model.step_intervals().len(), 0);
        assert_eq!(model.seen_token_totals(), (0, 0));

        // The child then vanishes from state entirely (its `use`
        // parent completing, dropping it), before the `end` line
        // arrives.
        let parent_done = json!({"prime": {"value": "done", "meta": {
            "completed_at": "2026-01-01T00:00:05.654321+00:00"
        }}});
        model.observe(&parent_done, &PlanTree::empty(), ProcessState::Running);

        model.observe_event(&Event::End {
            ts: "2026-01-01T00:00:05.000Z".to_string(),
            id: Some(1),
            path: "prime.gate".to_string(),
            ok: true,
            ms: Some(5000),
            error: None,
            tokens_sent: None,
            tokens_received: None,
            tokens_cached_in: None,
            tokens_cache_write: None,
            cost_usd: None,
        });

        let intervals = model.step_intervals();
        assert_eq!(intervals.len(), 1);
        assert_eq!(intervals[0].tokens_sent, Some(348));
        assert_eq!(intervals[0].tokens_received, Some(41));
        assert_eq!(intervals[0].cost_usd, Some(0.012));
        // This pending snapshot already carries its own tokens by
        // the time the `end` line pushes its interval, so Totals
        // come from `push_step_interval`'s own counting here, not
        // from `push_state_interval`'s backfill branch (covered by
        // `push_state_interval_does_not_carry_one_passes_tokens_
        // into_the_next` below instead).
        assert_eq!(model.seen_token_totals(), (348, 41));
    }

    /// Issue #872: a redraw of a pass whose own `end` line has
    /// already been read and backfilled must not queue its figures
    /// as pending again -- the next pass reusing the same path (a
    /// retry, or an unnamed loop's own next instance) would then
    /// wrongly take its predecessor's already-settled figures as
    /// its own. Both passes here have their own `end` line read
    /// first, before the matching state snapshot backfills it; an
    /// extra redraw after each backfill, on the same still-finished
    /// state, is exactly the redraw that used to re-queue the first
    /// pass's figures for the second to pick up.
    #[test]
    fn push_state_interval_does_not_carry_one_passes_tokens_into_the_next() {
        let mut model = RunModel::new();

        model.observe_event(&Event::Start {
            ts: "2026-01-01T00:00:00.000Z".to_string(),
            id: Some(1),
            path: "prime.gate".to_string(),
            label: None,
        });
        model.observe_event(&Event::End {
            ts: "2026-01-01T00:00:05.000Z".to_string(),
            id: Some(1),
            path: "prime.gate".to_string(),
            ok: true,
            ms: Some(5000),
            error: None,
            tokens_sent: None,
            tokens_received: None,
            tokens_cached_in: None,
            tokens_cache_write: None,
            cost_usd: None,
        });
        let state_pass1 = json!({"prime": {"value": null, "meta": {"completed_at": null},
            "gate": {"value": "ok", "meta": {
                "created_at": "2026-01-01T00:00:00.123456+00:00",
                "completed_at": "2026-01-01T00:00:05.654321+00:00",
                "error": null,
                "tokens_sent": 100,
                "tokens_received": 10,
                "cost_usd": 0.01
            }}
        }});
        model.observe(&state_pass1, &PlanTree::empty(), ProcessState::Running);
        // An extra redraw on the same, still-finished state.
        model.observe(&state_pass1, &PlanTree::empty(), ProcessState::Running);

        // A second pass reuses the same path; its own `end` line is
        // also read before the matching state snapshot backfills it.
        model.observe_event(&Event::Start {
            ts: "2026-01-01T00:00:10.000Z".to_string(),
            id: Some(2),
            path: "prime.gate".to_string(),
            label: None,
        });
        model.observe_event(&Event::End {
            ts: "2026-01-01T00:00:15.000Z".to_string(),
            id: Some(2),
            path: "prime.gate".to_string(),
            ok: true,
            ms: Some(5000),
            error: None,
            tokens_sent: None,
            tokens_received: None,
            tokens_cached_in: None,
            tokens_cache_write: None,
            cost_usd: None,
        });
        let state_pass2 = json!({"prime": {"value": null, "meta": {"completed_at": null},
            "gate": {"value": "ok", "meta": {
                "created_at": "2026-01-01T00:00:10.123456+00:00",
                "completed_at": "2026-01-01T00:00:15.654321+00:00",
                "error": null,
                "tokens_sent": 200,
                "tokens_received": 20,
                "cost_usd": 0.02
            }}
        }});
        model.observe(&state_pass2, &PlanTree::empty(), ProcessState::Running);
        model.observe(&state_pass2, &PlanTree::empty(), ProcessState::Running);

        let intervals = model.step_intervals();
        assert_eq!(intervals.len(), 2);
        assert_eq!(intervals[0].tokens_sent, Some(100));
        assert_eq!(intervals[0].tokens_received, Some(10));
        assert_eq!(intervals[1].tokens_sent, Some(200));
        assert_eq!(intervals[1].tokens_received, Some(20));
        // Each pass's own figures counted exactly once -- never the
        // first pass's figures counted twice while the second pass's
        // own figures are lost.
        assert_eq!(model.seen_token_totals(), (300, 30));
    }

    /// Issue #780: two concurrently open passes at the same unnamed
    /// path (`unfilled_token_intervals`'s own doc comment: "an
    /// unnamed path reused by concurrent instances") each keep
    /// their own id-paired interval waiting for tokens -- the
    /// backfill matches by path alone, most recently started first
    /// (the same best-effort order a reverse scan used before
    /// `unfilled_token_intervals` replaced it with a direct lookup),
    /// and each state observation fills exactly one of the two.
    #[test]
    fn step_intervals_backfill_matches_the_most_recently_started_open_pass_first() {
        let mut model = RunModel::new();
        model.observe_event(&Event::Start {
            ts: "2026-01-01T00:00:00Z".to_string(),
            id: Some(1),
            path: "prime.u_nap".to_string(),
            label: None,
        });
        model.observe_event(&Event::Start {
            ts: "2026-01-01T00:00:01Z".to_string(),
            id: Some(2),
            path: "prime.u_nap".to_string(),
            label: None,
        });
        model.observe_event(&Event::End {
            ts: "2026-01-01T00:00:05Z".to_string(),
            id: Some(1),
            path: "prime.u_nap".to_string(),
            ok: true,
            ms: Some(5000),
            error: None,
            tokens_sent: None,
            tokens_received: None,
            tokens_cached_in: None,
            tokens_cache_write: None,
            cost_usd: None,
        });
        model.observe_event(&Event::End {
            ts: "2026-01-01T00:00:06Z".to_string(),
            id: Some(2),
            path: "prime.u_nap".to_string(),
            ok: true,
            ms: Some(5000),
            error: None,
            tokens_sent: None,
            tokens_received: None,
            tokens_cached_in: None,
            tokens_cache_write: None,
            cost_usd: None,
        });
        let intervals = model.step_intervals();
        assert_eq!(intervals.len(), 2);
        assert!(intervals.iter().all(|i| i.tokens_sent.is_none()));

        let first_finished = json!({"prime": {"value": null, "meta": {"completed_at": null},
            "u_nap": {"value": "n0", "meta": {
                "created_at": "2026-01-01T00:00:00Z",
                "completed_at": "2026-01-01T00:00:05Z",
                "error": null,
                "tokens_sent": 10,
                "tokens_received": 1
            }}
        }});
        model.observe(&first_finished, &PlanTree::empty(), ProcessState::Running);
        let intervals = model.step_intervals();
        // Matched the most recently started open pass (id 2's own
        // interval, started last), not id 1's own, same as the
        // reverse scan this replaced would have.
        assert_eq!(intervals[0].tokens_sent, None);
        assert_eq!(intervals[1].tokens_sent, Some(10));

        let second_finished = json!({"prime": {"value": null, "meta": {"completed_at": null},
            "u_nap": {"value": "n1", "meta": {
                "created_at": "2026-01-01T00:00:01Z",
                "completed_at": "2026-01-01T00:00:06Z",
                "error": null,
                "tokens_sent": 20,
                "tokens_received": 2
            }}
        }});
        model.observe(&second_finished, &PlanTree::empty(), ProcessState::Running);
        let intervals = model.step_intervals();
        assert_eq!(intervals[0].tokens_sent, Some(20));
        assert_eq!(intervals[1].tokens_sent, Some(10));
    }

    /// Without `--events`, an unnamed loop's finished pass is only
    /// ever visible through state's own `created_at`/`completed_at`,
    /// captured by `observe`'s own "just finished" hook
    /// (`push_state_interval`) exactly once per `created_at`, even
    /// though the loop reuses the same path on every pass.
    #[test]
    fn step_intervals_from_state_alone_captures_each_passes_own_created_at() {
        let mut model = RunModel::new();
        let first = json!({"prime": {"value": null, "meta": {"completed_at": null},
            "u_nap": {"value": "n0", "meta": {"created_at": "2026-01-01T00:00:00Z", "completed_at": "2026-01-01T00:00:05Z", "error": null}}
        }});
        model.observe(&first, &PlanTree::empty(), ProcessState::Running);
        let second = json!({"prime": {"value": null, "meta": {"completed_at": null},
            "u_nap": {"value": "n1", "meta": {"created_at": "2026-01-01T00:00:05Z", "completed_at": "2026-01-01T00:00:12Z", "error": null}}
        }});
        model.observe(&second, &PlanTree::empty(), ProcessState::Running);
        // Re-observing the same second snapshot again (the TUI's own
        // redraw tick) must not log the same pass twice.
        model.observe(&second, &PlanTree::empty(), ProcessState::Running);

        let intervals = model.step_intervals();
        assert_eq!(intervals.len(), 2);
        assert_eq!(intervals[0].start_ts, "2026-01-01T00:00:00Z");
        assert_eq!(intervals[0].end_ts, "2026-01-01T00:00:05Z");
        assert_eq!(intervals[1].start_ts, "2026-01-01T00:00:05Z");
        assert_eq!(intervals[1].end_ts, "2026-01-01T00:00:12Z");
    }

    /// Past [`MAX_STEP_INTERVALS`], passes are summed by step and minute.
    #[test]
    fn passes_past_the_cap_are_summed_by_step_and_minute() {
        let mut model = RunModel::new();
        let mut pass = |id: usize, path: &str, start: &str, end: &str, cost_usd: Option<f64>| {
            let id = Some(id as i64);
            model.observe_event(&Event::Start {
                ts: format!("2026-01-01T{start}Z"),
                id,
                path: path.to_string(),
                label: None,
            });
            model.observe_event(&Event::End {
                ts: format!("2026-01-01T{end}Z"),
                id,
                path: path.to_string(),
                ok: true,
                ms: None,
                error: None,
                tokens_sent: Some(100),
                tokens_received: Some(20),
                tokens_cached_in: Some(40),
                tokens_cache_write: None,
                cost_usd,
            });
        };
        for id in 0..MAX_STEP_INTERVALS {
            pass(id, "prime.ask", "00:00:00", "00:00:01", None);
        }
        let past = [
            ("prime.all.iter_1.ask", "00:01:02", "00:01:05", None),
            // It started in the minute before the one it ended in.
            ("prime.all.iter_2.ask", "00:00:30", "00:01:09", None),
            ("prime.all.iter_3.ask", "00:01:08", "00:01:09", Some(0.5)),
            ("prime.all.iter_4.ask", "00:01:09", "00:02:01", None),
            ("prime.other", "00:02:01", "00:02:02", None),
        ];
        for (n, (path, start, end, cost_usd)) in past.into_iter().enumerate() {
            pass(MAX_STEP_INTERVALS + n, path, start, end, cost_usd);
        }
        assert_eq!(model.step_intervals().len(), MAX_STEP_INTERVALS);
        assert_eq!(model.overflowed_total_passes(), 5);
        let sums = model.overflowed_passes().map(|sum| {
            let of = &sum.interval;
            let (start, end) = (&of.start_ts[11..19], &of.end_ts[11..19]);
            let tokens = (of.tokens_sent, of.tokens_received, of.tokens_cached_in);
            assert_eq!(tokens.0, Some(sum.passes * 100));
            assert_eq!(tokens.1, Some(sum.passes * 20));
            assert_eq!(tokens.2, Some(sum.passes * 40));
            (sum.passes, sum.step.as_str(), start, end, of.cost_usd)
        });
        let expected = [
            (2, "prime.all.iter_*.ask", "00:01:00", "00:01:09", None),
            (1, "prime.all.iter_*.ask", "00:01:08", "00:01:09", Some(0.5)),
            (1, "prime.all.iter_*.ask", "00:02:00", "00:02:01", None),
            (1, "prime.other", "00:02:01", "00:02:02", None),
        ];
        assert_eq!(sums.collect::<Vec<_>>(), expected);
        // The last end is that of the path itself, in the log or past it.
        let last_end = |path: &str| model.last_end_ts(path).map(|ts| &ts[11..19]);
        assert_eq!(last_end("prime.ask"), Some("00:00:01"));
        assert_eq!(last_end("prime.all.iter_3.ask"), Some("00:01:09"));
        assert_eq!(last_end("prime.all.iter_4.ask"), Some("00:02:01"));
        assert_eq!(last_end("prime.all.iter_5.ask"), None);
    }

    /// How many passes ended at `path`, or had started ahead of the one
    /// that runs.
    #[test]
    fn passes_known_from_the_state_alone_are_numbered_too() {
        let state = |created: u32, completed: Option<u32>| {
            let at = |second: u32| format!("2026-01-01T00:00:{second:02}Z");
            json!({
                "runtime": {"last_run": {"started_at": at(10)}},
                "prime": {"value": null, "meta": {"created_at": at(10)},
                    "nap": {"value": null, "meta": {
                        "created_at": at(created), "completed_at": completed.map(at),
                    }}},
            })
        };
        let mut model = RunModel::new();
        let mut ahead = |state: Value| {
            model.observe(&state, &PlanTree::empty(), ProcessState::Running);
            (
                model.passes_ahead_of_running("prime.nap"),
                model.ran_again("prime.nap"),
            )
        };
        // The step had failed in the run this one resumes.
        assert_eq!(ahead(state(1, Some(5))), (0, false));
        assert_eq!(ahead(state(11, None)), (0, false));
        ahead(state(11, Some(12)));
        assert_eq!(ahead(state(12, None)), (1, false));
        ahead(state(12, Some(13)));
        assert_eq!(ahead(state(13, None)), (2, true));

        // A start without an id is that of the pass that runs.
        let mut model = RunModel::new();
        model.observe_event(&Event::Start {
            ts: "2026-01-01T00:00:11Z".to_string(),
            id: None,
            path: "prime.nap".to_string(),
            label: None,
        });
        assert_eq!(model.passes_ahead_of_running("prime.nap"), 0);
    }

    /// Issue #872: once more than [`MAX_STEP_INTERVALS`] passes have
    /// been logged, `step_intervals` itself stops growing (the cap,
    /// issue #649), but osi has still actually seen every pass's own
    /// tokens -- `seen_token_totals` must keep growing with them,
    /// never stall at whatever the capped log's own sum happened to
    /// be the moment it filled.
    #[test]
    fn seen_token_totals_keep_growing_past_the_cap() {
        let mut model = RunModel::new();
        let total_passes = MAX_STEP_INTERVALS + 3;
        for i in 0..total_passes {
            let id = i as i64 + 1;
            model.observe_event(&Event::Start {
                ts: "2026-01-01T00:00:00Z".to_string(),
                id: Some(id),
                path: "prime.loop.nap".to_string(),
                label: None,
            });
            model.observe_event(&Event::End {
                ts: "2026-01-01T00:01:00Z".to_string(),
                id: Some(id),
                path: "prime.loop.nap".to_string(),
                ok: true,
                ms: Some(60_000),
                error: None,
                tokens_sent: Some(1),
                tokens_received: Some(1),
                tokens_cached_in: None,
                tokens_cache_write: None,
                cost_usd: None,
            });
        }
        assert_eq!(model.step_intervals().len(), MAX_STEP_INTERVALS);
        assert_eq!(
            model.seen_token_totals(),
            (total_passes as u64, total_passes as u64)
        );
    }

    /// Issue #587: `runtime.state.prompt_sent: sha256`/`head:<N>` and
    /// `full` all keep `created_at`, `adapter` and `model` -- only
    /// `meta.prompt_sent` itself differs -- so a running prompt is
    /// counted the same way under every mode.
    #[test]
    fn is_running_prompt_holds_under_every_prompt_sent_mode() {
        let state = json!({"prime": {"value": null, "meta": {"completed_at": null},
            "full": {"value": null, "meta": {
                "created_at": "t0", "completed_at": null, "adapter": "scripted", "model": "m",
                "prompt_sent": "hello", "prompt_chars": 5
            }},
            "sha256": {"value": null, "meta": {
                "created_at": "t0", "completed_at": null, "adapter": "scripted", "model": "m",
                "prompt_sent": null, "prompt_sent_sha256": "a".repeat(64), "prompt_chars": 5
            }},
            "head": {"value": null, "meta": {
                "created_at": "t0", "completed_at": null, "adapter": "scripted", "model": "m",
                "prompt_sent": "he\n[… 3 more characters not recorded]", "prompt_chars": 5
            }}
        }});
        let flat = flatten_state(&state);
        for path in ["prime.full", "prime.sha256", "prime.head"] {
            assert!(
                is_running_prompt(flat.get(path).unwrap()),
                "{path} should count as a running prompt"
            );
        }
    }

    /// Issue #587: state written by a cof build before #577 never
    /// recorded `prompt_chars` at all -- a running `full`/`head`
    /// prompt there still has its own non-empty `prompt_sent` text to
    /// recognise it by, and must not drop out of the token bar's
    /// "what's in flight" count just because that field is missing.
    #[test]
    fn is_running_prompt_holds_with_no_prompt_chars_from_before_577() {
        let state = json!({"prime": {"value": null, "meta": {"completed_at": null},
            "full": {"value": null, "meta": {
                "created_at": "t0", "completed_at": null, "adapter": "scripted", "model": "m",
                "prompt_sent": "hello"
            }}
        }});
        let flat = flatten_state(&state);
        assert!(is_running_prompt(flat.get("prime.full").unwrap()));
        assert!(is_prompt_node(flat.get("prime.full").unwrap().meta));
    }

    #[test]
    fn is_running_prompt_excludes_a_model_mode_condition() {
        // Issue #587: a model-mode `if`/loop condition sets `adapter`/
        // `model` too, but never `prompt_chars` -- it must not count.
        let state = json!({"prime": {"value": null, "meta": {"completed_at": null},
            "cond": {"value": null, "meta": {
                "created_at": "t0", "completed_at": null, "adapter": "scripted", "model": "m"
            }}
        }});
        let flat = flatten_state(&state);
        assert!(!is_running_prompt(flat.get("prime.cond").unwrap()));
    }

    #[test]
    fn prompt_sent_or_placeholder_reads_each_mode() {
        let full = json!({"prompt_sent": "hello", "prompt_chars": 5});
        assert_eq!(prompt_sent_or_placeholder(&full).as_deref(), Some("hello"));

        let head =
            json!({"prompt_sent": "he\n[… 3 more characters not recorded]", "prompt_chars": 5});
        assert_eq!(
            prompt_sent_or_placeholder(&head).as_deref(),
            Some("he\n[… 3 more characters not recorded]")
        );

        let sha256 = json!({
            "prompt_sent": null, "prompt_sent_sha256": "a".repeat(64), "prompt_chars": 5
        });
        assert_eq!(
            prompt_sent_or_placeholder(&sha256).as_deref(),
            Some("not recorded (5 characters, sha256 aaaaaaaaaaaa)")
        );

        let not_a_prompt = json!({"provider": "shell"});
        assert_eq!(prompt_sent_or_placeholder(&not_a_prompt), None);
    }

    #[test]
    fn prompt_chars_for_estimate_prefers_prompt_chars_over_text_length() {
        let with_chars = json!({"prompt_sent": "hello", "prompt_chars": 999});
        assert_eq!(prompt_chars_for_estimate(&with_chars), Some(999));

        let without_chars = json!({"prompt_sent": "hello"});
        assert_eq!(prompt_chars_for_estimate(&without_chars), Some(5));

        let neither = json!({});
        assert_eq!(prompt_chars_for_estimate(&neither), None);
    }

    /// Issue #628: a `decision` line (an `if`/`while` condition's own
    /// outcome) is a future `ev` this build doesn't draw yet --
    /// `parse_event` already discards any `ev` it doesn't recognize
    /// (`observe::tests::parse_event_ignores_an_unrecognized_ev`), so a
    /// transcript that interleaves `decision` lines among ordinary
    /// `start`/`end` pairs observes into exactly the same `RunModel` as
    /// the same transcript with every `decision` line removed.
    #[test]
    fn a_transcript_with_decision_lines_observes_the_same_as_without_them() {
        let with_decisions = concat!(
            r#"{"v":1,"seq":0,"ts":"t0","ev":"start","id":1,"path":"prime.gate"}"#,
            "\n",
            r#"{"v":1,"seq":1,"ts":"t1","ev":"decision","path":"prime.gate","kind":"if","mode":"cel","branch":"then","values":{"state.input.n":5}}"#,
            "\n",
            r#"{"v":1,"seq":2,"ts":"t2","ev":"start","id":2,"path":"prime.gate.then_branch"}"#,
            "\n",
            r#"{"v":1,"seq":3,"ts":"t3","ev":"end","id":2,"path":"prime.gate.then_branch","ok":true,"ms":1}"#,
            "\n",
            r#"{"v":1,"seq":4,"ts":"t4","ev":"start","id":3,"path":"prime.counter"}"#,
            "\n",
            r#"{"v":1,"seq":5,"ts":"t5","ev":"decision","path":"prime.counter","kind":"while","mode":"cel","continue":true,"iteration":0,"values":{}}"#,
            "\n",
            r#"{"v":1,"seq":6,"ts":"t6","ev":"decision","path":"prime.counter","kind":"while","mode":"cel","continue":false,"iteration":1,"values":{},"error":"boom"}"#,
            "\n",
            r#"{"v":1,"seq":7,"ts":"t7","ev":"end","id":3,"path":"prime.counter","ok":false,"ms":2,"error":"boom"}"#,
            "\n",
            r#"{"v":1,"seq":8,"ts":"t8","ev":"end","id":1,"path":"prime.gate","ok":true,"ms":5}"#,
            "\n",
        );
        let without_decisions: String = with_decisions
            .lines()
            .filter(|line| !line.contains("\"decision\""))
            .map(|line| format!("{line}\n"))
            .collect();

        fn observe_all(text: &str) -> RunModel {
            let mut model = RunModel::new();
            for line in text.lines().filter(|l| !l.trim().is_empty()) {
                let value: serde_json::Value = serde_json::from_str(line).unwrap();
                if let Some(event) = crate::observe::parse_event(&value) {
                    model.observe_event(&event);
                }
            }
            model
        }

        let with_model = observe_all(with_decisions);
        let without_model = observe_all(&without_decisions);

        for path in ["prime.gate", "prime.gate.then_branch", "prime.counter"] {
            assert_eq!(
                with_model.event_status(path),
                without_model.event_status(path),
                "path {path} diverged"
            );
        }
    }

    /// A prompt's own reply and prompt sent, both
    /// longer than 800 code points, are kept split into their own
    /// opening and closing 400 once the node that carried them
    /// leaves the state -- never the whole middle.
    #[test]
    fn kept_row_text_splits_a_long_reply_and_prompt_sent_once_the_node_leaves_state() {
        let plan = PlanTree::empty();
        let mut model = RunModel::new();
        let reply = "r".repeat(900);
        let prompt_sent = "p".repeat(900);
        let present = json!({"prime": {"value": null, "meta": {}, "pass": {"value": null, "meta": {},
            "ask": {"value": reply, "meta": {
                "created_at": "2026-10-08T11:46:43Z", "completed_at": "2026-10-08T11:46:49Z",
                "adapter": "pi", "model": "staged", "prompt_sent": prompt_sent,
                "tokens_sent": 10, "tokens_received": 20
            }}
        }}});
        model.observe(&present, &plan, ProcessState::Running);
        // The `ask` node leaves the state once its own `use` parent
        // collapses to just its declared `outputs:` (issue #857) --
        // `pass` keeps its own node, `ask` does not.
        let left = json!({"prime": {"value": null, "meta": {},
            "pass": {"value": "first answer", "meta": {"completed_at": "2026-10-08T11:46:49Z"}}
        }});
        model.observe(&left, &plan, ProcessState::Running);
        let kept = model
            .kept_row_text("prime.pass.ask")
            .expect("kept text recorded while the node was still present");
        assert!(kept.row_tail.starts_with("rrrr"), "{:?}", kept.row_tail);
        let reply_halves = kept.reply.as_ref().expect("a long reply splits");
        assert_eq!(reply_halves.opening, "r".repeat(400));
        assert_eq!(
            reply_halves.closing.as_deref(),
            Some("r".repeat(400).as_str())
        );
        let prompt_halves = kept
            .prompt_sent
            .as_ref()
            .expect("a long prompt sent splits");
        assert_eq!(prompt_halves.opening, "p".repeat(400));
        assert_eq!(
            prompt_halves.closing.as_deref(),
            Some("p".repeat(400).as_str())
        );
    }

    /// A kept row's own `row_tail` is cut to 400 code points, the
    /// same cap every other kept text already carries -- a tool's
    /// own rendered command has no length limit of its own
    /// otherwise (a prompt's own reply summary is already short,
    /// `json_value_summary`'s own first-words cap).
    #[test]
    fn kept_row_text_cuts_row_tail_to_400_code_points() {
        let plan = PlanTree::empty();
        let mut model = RunModel::new();
        let arg = "a".repeat(900);
        let present = json!({"prime": {"value": null, "meta": {}, "pass": {"value": null, "meta": {},
            "build": {"value": null, "meta": {
                "created_at": "2026-10-08T11:46:43Z", "completed_at": "2026-10-08T11:46:49Z",
                "provider": "shell",
                "params_rendered": {"command": "echo", "args": [arg]}
            }}
        }}});
        model.observe(&present, &plan, ProcessState::Running);
        let left = json!({"prime": {"value": null, "meta": {},
            "pass": {"value": "first answer", "meta": {"completed_at": "2026-10-08T11:46:49Z"}}
        }});
        model.observe(&left, &plan, ProcessState::Running);
        let kept = model
            .kept_row_text("prime.pass.build")
            .expect("kept text recorded while the node was still present");
        assert_eq!(kept.row_tail.chars().count(), 400);
        assert_eq!(kept.row_tail, format!("echo {}", "a".repeat(395)));
    }

    /// A run with more than [`KEPT_ROW_TEXT_CAP`] finished steps
    /// simultaneously in state, polled three times with nothing
    /// changed, records each step's own text once rather than
    /// churning the dedup map's own size back down to the cap on
    /// every poll -- it is bounded by the number of distinct paths
    /// the run has shown finished, same as `last_created_at`, never
    /// by an eviction of its own. On the old dedup set (capped and
    /// ordered by insertion, same as `kept_row_texts` itself), the
    /// count below stayed at `KEPT_ROW_TEXT_CAP` however many of the
    /// 1,500 steps were ever seen.
    #[test]
    fn kept_row_text_recorded_records_each_step_once_across_repeated_polls() {
        let plan = PlanTree::empty();
        let mut model = RunModel::new();
        let mut prime = serde_json::Map::new();
        prime.insert("value".to_string(), Value::Null);
        prime.insert("meta".to_string(), json!({}));
        let step_count = KEPT_ROW_TEXT_CAP + 500;
        for i in 0..step_count {
            let completed_at = format!("2026-01-01T00:{:02}:{:02}Z", (i / 60) % 60, i % 60);
            prime.insert(
                format!("step_{i:04}"),
                json!({"value": format!("reply {i}"), "meta": {
                    "adapter": "test",
                    "created_at": "2026-01-01T00:00:00Z", "completed_at": completed_at,
                }}),
            );
        }
        let present = Value::Object(
            [("prime".to_string(), Value::Object(prime))]
                .into_iter()
                .collect(),
        );
        for _ in 0..3 {
            model.observe(&present, &plan, ProcessState::Running);
        }
        assert_eq!(
            model.kept_row_text_recorded.len(),
            step_count,
            "a step already recorded must not be dropped and re-recorded by an unrelated step's eviction"
        );
        assert_eq!(
            model
                .kept_row_text(&format!("prime.step_{:04}", step_count - 1))
                .expect("the most recently finished step keeps its text")
                .row_tail,
            format!("reply {}", step_count - 1)
        );
        assert!(
            model.kept_row_text("prime.step_0000").is_none(),
            "the oldest step is still past the real figures cap"
        );
    }

    /// Only the 1,000 most recently finished
    /// steps keep their own text -- an older one keeps its figures
    /// (unbounded) and loses its text again once a 1,001st arrives.
    #[test]
    fn kept_row_text_drops_the_oldest_past_its_own_thousand_step_cap() {
        let mut model = RunModel::new();
        for i in 0..1001 {
            model.note_kept_row_text(
                &format!("prime.step_{i}"),
                KeptRowText {
                    row_tail: format!("reply {i}"),
                    ..KeptRowText::default()
                },
            );
        }
        assert!(model.kept_row_text("prime.step_0").is_none());
        assert_eq!(
            model.kept_row_text("prime.step_1").unwrap().row_tail,
            "reply 1"
        );
        assert_eq!(
            model.kept_row_text("prime.step_1000").unwrap().row_tail,
            "reply 1000"
        );
    }
}
