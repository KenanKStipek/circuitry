//! Screens (issue #626): `Screen` names the five screens `osi`
//! switches between with `0`-`3`; [`header_line`] builds the one
//! line every screen shares (replacing the old three-row header);
//! [`TapeScreen`] is screen 0's own model (issue #678, replacing the
//! old Overview), built from exactly the same inputs `render::build`
//! already has (the live state, `--events`, the plan and
//! `runtime.last_run.totals` -- no engine change). Neither function
//! draws anything -- no terminal code lives here (DESIGN.md §6.1),
//! so `oscilloscope`'s `tui.rs` is the only thing that turns a
//! segment's role or a row's field into colour and position.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;

use crate::format::{ClockZone, format_clock_time};
use crate::model::{NodeMeta, RowStatus, RunModel, RunStatus, StatusKind};
use crate::observe::duration_seconds;
use crate::plan::{Flow, LeafEffectKind, PlanEntryKind, PlanTree};
use crate::render::{Header, Row, RowKind, TokenBlock, details_for};

/// Which of the four screens is on display (issue #650: all four
/// now have a screen to show).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Screen {
    /// The home screen (issue #678's design v1, replacing the old
    /// overview): one time axis, the Now band, a fixed-scale token
    /// column.
    #[default]
    Tape,
    Signal,
    Flow,
    /// The area diagram of filled tiles, the Largest Stores table
    /// and Readings (issue #695, design v1 part 4, replacing Cost).
    Store,
}

impl Screen {
    pub fn number(self) -> u8 {
        match self {
            Screen::Tape => 0,
            Screen::Signal => 1,
            Screen::Flow => 2,
            Screen::Store => 3,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Screen::Tape => "tape",
            Screen::Signal => "signal",
            Screen::Flow => "flow",
            Screen::Store => "store",
        }
    }

    pub fn is_available(self) -> bool {
        matches!(
            self,
            Screen::Tape | Screen::Signal | Screen::Flow | Screen::Store
        )
    }

    /// The screen a `0`-`3` key names, or `None` for any other key,
    /// or for a digit whose screen isn't built yet (`1`) --
    /// callers never need a second check of [`Screen::is_available`].
    pub fn from_key(c: char) -> Option<Screen> {
        let screen = match c {
            '0' => Screen::Tape,
            '1' => Screen::Signal,
            '2' => Screen::Flow,
            '3' => Screen::Store,
            _ => return None,
        };
        screen.is_available().then_some(screen)
    }

    /// Every screen with a tab, in tab order (issue #626's header).
    pub fn available() -> &'static [Screen] {
        &[Screen::Tape, Screen::Signal, Screen::Flow, Screen::Store]
    }
}

// ---------------------------------------------------------------------
// The header line
// ---------------------------------------------------------------------

/// What a [`HeaderSegment`]'s text means, for a front end to colour
/// (never computed here -- DESIGN.md §6.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeaderRole {
    /// The scope icon's own trace (`oscilloscope_core::icon::
    /// header_trace_text`) -- coloured by run status, same as the
    /// old three-row icon was.
    Icon,
    Document,
    /// The `♥` shown while the engine process is alive.
    Alive,
    Status,
    Elapsed,
    Clock,
    Eta,
    Report,
    Warning,
    TabActive,
    TabInactive,
    /// Plain separators (` · `, the gap before the tabs) and
    /// anything else with no colour of its own.
    Plain,
}

#[derive(Debug, Clone, PartialEq)]
pub struct HeaderSegment {
    pub role: HeaderRole,
    pub text: String,
}

fn seg(role: HeaderRole, text: impl Into<String>) -> HeaderSegment {
    HeaderSegment {
        role,
        text: text.into(),
    }
}

/// The plain concatenation of every segment's own text -- what
/// `--glance` prints, and what every truncation test here compares
/// against.
pub fn header_line_text(segments: &[HeaderSegment]) -> String {
    segments.iter().map(|s| s.text.as_str()).collect()
}

fn segments_width(segments: &[HeaderSegment]) -> usize {
    segments.iter().map(|s| s.text.chars().count()).sum()
}

/// Builds the one-line header every screen shares (issue #626),
/// replacing the old three-row header -- the only source for both
/// the TUI header and `--glance`'s own line, so the two can never
/// disagree about what it says. `now`/`zone` format the clock time
/// and the ETA; `icon_frame`/`animate` drive the scope icon's own
/// trace, exactly as the old icon widget did.
///
/// Truncation order, when `width` is too narrow for the full line
/// (issue #626): the tabs shorten to their own numbers first; then
/// the report truncates, down to a bare `▸`; then the document
/// truncates, keeping its own tail (the run's own name, shown in its
/// place when the run has one, keeps its start instead); then the
/// ETA is dropped entirely. Status, elapsed and the clock never
/// truncate.
#[allow(clippy::too_many_arguments)]
pub fn header_line(
    header: &crate::render::Header,
    now: &str,
    zone: &dyn ClockZone,
    width: u16,
    animate: bool,
    icon_frame: u64,
    current: Option<Screen>,
) -> Vec<HeaderSegment> {
    let running = matches!(header.status, RunStatus::Running);
    let icon_text = crate::icon::header_trace_text(icon_frame, running, animate);

    let (status_text, status_role) = match header.status {
        RunStatus::Running => ("running", HeaderRole::Status),
        RunStatus::Ok => ("ok", HeaderRole::Status),
        RunStatus::Failed => ("failed", HeaderRole::Status),
        RunStatus::Cancelled => ("cancelled", HeaderRole::Status),
        RunStatus::Aborted => ("aborted", HeaderRole::Status),
    };
    let elapsed_text = crate::format::format_duration(header.elapsed_s);
    let clock_text = format_clock_time(now, zone).unwrap_or_default();
    // Issue #649: the whole-run ETA from history, once there are
    // enough runs, in place of the innermost loop's own -- `ETA ?`
    // once the run is past its own usual end, rather than a time
    // that keeps sliding.
    let eta_text = if header.history_eta_past_usual {
        Some("ETA ?".to_string())
    } else if let Some(hhmmss) = header
        .history_eta_ts
        .as_deref()
        .and_then(|ts| format_clock_time(ts, zone))
    {
        Some(format!("ETA ~{}", &hhmmss[..5.min(hhmmss.len())]))
    } else {
        header
            .innermost_loop_eta_ts
            .as_deref()
            .and_then(|ts| format_clock_time(ts, zone))
            .map(|hhmmss| format!("loop ETA ~{}", &hhmmss[..5.min(hhmmss.len())]))
    };
    let report_full = header.latest_report.as_ref().map(|report| {
        let prefix = match report.level {
            crate::observe::ReportLevel::Warning => "warning: ",
            crate::observe::ReportLevel::Info => "",
        };
        let message = report.message.split('\n').next().unwrap_or("");
        (
            format!("▸ {prefix}{message}"),
            matches!(report.level, crate::observe::ReportLevel::Warning),
        )
    });

    // Full labels first; `shrink_tabs` below replaces this with the
    // bare-number form when the line is still too wide.
    let mut tabs: Vec<(Screen, String)> = Screen::available()
        .iter()
        .map(|&screen| (screen, format!("{} {}", screen.number(), screen.label())))
        .collect();

    let build =
        |document: &str, report: Option<&str>, eta: Option<&str>, tabs: &[(Screen, String)]| {
            let mut out = vec![seg(HeaderRole::Icon, icon_text.clone())];
            out.push(seg(HeaderRole::Plain, " "));
            out.push(seg(HeaderRole::Document, document.to_string()));
            out.push(seg(HeaderRole::Plain, " \u{b7} "));
            if header.engine_alive {
                out.push(seg(HeaderRole::Alive, "\u{2665}"));
                out.push(seg(HeaderRole::Plain, " "));
            }
            out.push(seg(status_role, status_text));
            out.push(seg(HeaderRole::Plain, " "));
            out.push(seg(HeaderRole::Elapsed, elapsed_text.clone()));
            out.push(seg(HeaderRole::Plain, " \u{b7} "));
            out.push(seg(HeaderRole::Clock, clock_text.clone()));
            if let Some(eta) = eta {
                out.push(seg(HeaderRole::Plain, " \u{b7} "));
                out.push(seg(HeaderRole::Eta, eta.to_string()));
            }
            if let Some(report_text) = report {
                let (_, warning) = report_full
                    .as_ref()
                    .expect("report text implies report_full");
                out.push(seg(HeaderRole::Plain, " \u{b7} "));
                out.push(seg(
                    if *warning {
                        HeaderRole::Warning
                    } else {
                        HeaderRole::Report
                    },
                    report_text.to_string(),
                ));
            }
            // `--glance` (issue #626) shows the header line with no tabs
            // at all -- `current: None`.
            if let Some(current) = current {
                out.push(seg(HeaderRole::Plain, "   "));
                for (i, (screen, label)) in tabs.iter().enumerate() {
                    if i > 0 {
                        out.push(seg(HeaderRole::Plain, "  "));
                    }
                    let active = *screen == current;
                    let text = if active {
                        format!("[{label}]")
                    } else {
                        label.clone()
                    };
                    out.push(seg(
                        if active {
                            HeaderRole::TabActive
                        } else {
                            HeaderRole::TabInactive
                        },
                        text,
                    ));
                }
            }
            out
        };

    let report_text = report_full.as_ref().map(|(text, _)| text.clone());
    // Issue #908: the run's own name (its label) in place of the
    // document's file name when it has one; cut at its end, where a
    // file name keeps its tail.
    let original_document = header
        .label
        .clone()
        .unwrap_or_else(|| header.document.clone());
    let shrink_where = |available: usize| {
        if header.label.is_some() {
            truncate_tail(&original_document, available)
        } else {
            shrink_document(&original_document, available)
        }
    };
    let mut document = original_document.clone();
    let mut report = report_text.clone();
    let mut eta = eta_text.clone();
    let target = width as usize;

    let fits =
        |document: &str, report: Option<&str>, eta: Option<&str>, tabs: &[(Screen, String)]| {
            segments_width(&build(document, report, eta, tabs)) <= target
        };

    if fits(&document, report.as_deref(), eta.as_deref(), &tabs) {
        return build(&document, report.as_deref(), eta.as_deref(), &tabs);
    }

    // 1. Tabs shrink to their own numbers.
    tabs = Screen::available()
        .iter()
        .map(|&screen| (screen, screen.number().to_string()))
        .collect();
    if fits(&document, report.as_deref(), eta.as_deref(), &tabs) {
        return build(&document, report.as_deref(), eta.as_deref(), &tabs);
    }

    // 2. The report truncates, down to a bare `▸` -- solved
    // arithmetically (the exact budget left for it once everything
    // else is at its current width), not by rebuilding the whole
    // line once per character shaved off: that rebuilt every
    // segment's text on every step, costing O(report length squared)
    // on a single long report line.
    if let Some(full) = &report_text {
        let full_len = full.chars().count();
        let width_without_report = segments_width(&build(&document, None, eta.as_deref(), &tabs));
        // The 3-column ` · ` separator only actually appears once
        // there's a report at all.
        let available = target.saturating_sub(width_without_report + 3);
        report = Some(if available <= 1 {
            "▸".to_string()
        } else {
            truncate_tail(full, available.min(full_len))
        });
        if fits(&document, report.as_deref(), eta.as_deref(), &tabs) {
            return build(&document, report.as_deref(), eta.as_deref(), &tabs);
        }
    }

    // 3. The document truncates, keeping its own tail -- the same
    // arithmetic approach as the report's own, above.
    {
        let empty = String::new();
        let width_without_document =
            segments_width(&build(&empty, report.as_deref(), eta.as_deref(), &tabs));
        let available = target.saturating_sub(width_without_document);
        document = shrink_where(available);
        if fits(&document, report.as_deref(), eta.as_deref(), &tabs) {
            return build(&document, report.as_deref(), eta.as_deref(), &tabs);
        }
    }

    // 4. The ETA is dropped entirely -- freeing up room the document
    // just gave up for nothing, so step 3's own truncation (against
    // the ETA still being there) is redone from the original document
    // now that it's gone, rather than left however small step 3 left
    // it. Status, elapsed and the clock never truncate -- if the line
    // is still too wide after this, it simply overflows (the
    // renderer clips it, same as any other line that doesn't fit).
    eta = None;
    let empty = String::new();
    let width_without_document = segments_width(&build(&empty, report.as_deref(), None, &tabs));
    let available = target.saturating_sub(width_without_document);
    document = shrink_where(available);
    build(&document, report.as_deref(), eta.as_deref(), &tabs)
}

/// [`truncate_head_keep_tail`]'s own `available`-is-the-whole-budget
/// wrapper, shared by the document-truncation steps above: the full
/// document when it already fits in `available` chars, truncated to
/// exactly `available` otherwise (0 drops it entirely).
fn shrink_document(original: &str, available: usize) -> String {
    let len = original.chars().count();
    if available >= len {
        return original.to_string();
    }
    if available == 0 {
        return String::new();
    }
    truncate_head_keep_tail(original, available)
}

/// [`truncate_head_keep_tail`]'s own counterpart: cuts the *end* and
/// marks it with a trailing `…` -- the report's own text has its
/// meaning at the front, unlike a path.
fn truncate_tail(label: &str, max: usize) -> String {
    let count = label.chars().count();
    if count <= max {
        return label.to_string();
    }
    if max == 0 {
        return String::new();
    }
    format!(
        "{}…",
        label
            .chars()
            .take(max.saturating_sub(1))
            .collect::<String>()
    )
}

/// Keeps the document's own tail (where the file name is) and marks
/// the cut with a leading `…`.
fn truncate_head_keep_tail(label: &str, max: usize) -> String {
    let count = label.chars().count();
    if count <= max {
        return label.to_string();
    }
    if max == 0 {
        return String::new();
    }
    let skip = count - max.saturating_sub(1);
    format!("…{}", label.chars().skip(skip).collect::<String>())
}

// ---------------------------------------------------------------------
// The overview (screen 0)
// ---------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub enum FocusDetail {
    Prompt {
        /// `sent`'s own token count (actual once the prompt has gone
        /// out, `estimated` while it's still in flight) -- `None`
        /// only while even the estimate has nothing to count from.
        tokens: Option<u64>,
        estimated: bool,
        snippet: Option<String>,
    },
    Tool {
        command: Option<String>,
        /// Issue #704's own Tool section: the process exit code,
        /// full stdout and stderr -- each `None` for anything the
        /// run didn't record (a non-shell tool, or an attempt that
        /// never reached the point of running one at all).
        exit_code: Option<i64>,
        stdout: Option<String>,
        stderr: Option<String>,
        /// `meta.live` while a subprocess tool is still running
        /// (issue #741) -- `None` once the attempt has finished
        /// (`meta.live` is removed then, the same way the agent
        /// tool's own `meta.live` is) or for a tool that never had
        /// one (a non-subprocess provider, or one that hasn't
        /// published a first tail yet).
        live: Option<Box<crate::model::ToolLive>>,
        /// Issue #864: an `http` tool leaf's own call
        /// (`screens::tool_http_call`) -- `None` for every other
        /// provider, or one whose own call isn't known at all yet
        /// (pending, with a templated `url`).
        http_request: Option<String>,
        /// The reply's own status and content type, once the call
        /// has finished (`meta.status_code`, `meta.raw.headers`) --
        /// `None` while running, or for every other provider.
        http_response: Option<String>,
    },
    /// Issue #704's own Decision section, for an `if` row's own
    /// `FocusedStep` -- the same data `FlowScreen::selected_decision`
    /// already builds for a named decision, now reachable from every
    /// screen a decision can be selected from, not only the Flow's
    /// own Selected pane.
    Decision(Box<SelectedDecision>),
    /// Issue #704's own Loop section, for a loop row's own
    /// `FocusedStep`: one summary per pass, in plan order.
    Loop(Vec<LoopPassSummary>),
    /// A `tool` step whose own `provider` is `"agent"` (DESIGN.md's
    /// token-bar rule). `live` carries `meta.live` (issue #637) for as
    /// long as the agent tool is tracking the session -- running, or
    /// an interrupted run's own leftover (`stopped` tells the two
    /// apart); it is `None` once the step has finished
    /// normally, at which point the generic [`FocusedStep::tokens`],
    /// [`FocusedStep::cost_usd`] and [`FocusedStep::value`] already
    /// carry its totals the same way any other tool step's do, and
    /// `note` is the one thing left to say (only ever shown while the
    /// step is still running, in the brief window before the very
    /// first `meta.live` write).
    Agent {
        /// The first line of `params_rendered.prompt`, or the file's
        /// own path for a prompt read from one (`docs/plugins/
        /// agent.md`'s "A prompt from a file") -- never `params_
        /// rendered.command`, which an agent effect's own params
        /// never set at all.
        asked: Option<String>,
        live: Option<Box<crate::model::AgentLive>>,
        /// `live.is_some()` on a step that can't be running any more
        /// (`StatusKind::may_be_running`) -- an interrupted run's own
        /// leftover `meta.live`, never removed because nothing was
        /// left running to remove it (`docs/plugins/agent.md`: "a
        /// watcher shows it as stopped").
        stopped: bool,
        /// How long a still-running session has published nothing
        /// (`AgentLive::quiet_s`, issue #952), from the same `now`
        /// this step was built with -- `None` once it is `stopped`.
        quiet_s: Option<f64>,
        /// How long `live.current_tool` has been running, from its
        /// own `started_at` to `now` (issue #647) -- `None` while
        /// `stopped` (nothing is actually running any more to time) or
        /// with no `current_tool`/unparsable `started_at` at all.
        current_tool_elapsed_s: Option<f64>,
        note: &'static str,
        /// `meta.raw.transcript`, set once the session has finished
        /// (`meta.raw` only exists then) -- `None` while running, same
        /// as [`Self::Agent::live`]'s own transcript path reads it
        /// from `meta.live` instead for as long as that lasts.
        raw_transcript: Option<String>,
        /// `meta.raw.files_changed`.
        raw_files_changed: Option<u64>,
        /// `meta.raw.turns`.
        raw_turns: Option<u64>,
        /// `meta.raw.tool_calls` -- the Flow screen's selected pane
        /// (issue #650) needs this once the session has finished,
        /// the same way it reads `meta.live.tool_calls` while running.
        raw_tool_calls: Option<u64>,
        /// `meta.raw.tool_counts`, the same `{calls, ms}`-per-name
        /// shape as `meta.live.tools` -- empty once finished with no
        /// tool calls at all, same as a running session with none.
        raw_tool_counts: BTreeMap<String, crate::model::AgentLiveToolUsage>,
        /// `meta.raw.lines_added`.
        raw_lines_added: Option<u64>,
        /// `meta.raw.lines_removed`.
        raw_lines_removed: Option<u64>,
        /// `meta.raw.context_tokens` (issue #703's Agent block Context
        /// field, read from here once the session has finished --
        /// while running, the same figure comes from `live` instead).
        raw_context_tokens: Option<u64>,
        /// `meta.raw.context_window`.
        raw_context_window: Option<u64>,
    },
    Plain,
}

/// [`FocusDetail::Agent::asked`]: the first line of `params_rendered.
/// prompt` (a plain string), or the file's own path when the prompt
/// was read from one (the `{file, within}` form `docs/plugins/
/// agent.md`'s "A prompt from a file" records, resolved paths
/// included) -- `None` for neither shape, or no `prompt` at all.
fn agent_asked_text(meta: &Value) -> Option<String> {
    let prompt = meta.pointer("/params_rendered/prompt")?;
    if let Some(text) = prompt.as_str() {
        return Some(text.lines().next().unwrap_or(text).to_string());
    }
    prompt
        .get("file")
        .and_then(Value::as_str)
        .map(str::to_string)
}

/// [`FocusDetail::Agent`]'s own `raw_transcript`/`raw_files_changed`/
/// `raw_turns`, all read from `meta.raw` -- present only once the
/// session has actually finished and reported one.
#[derive(Default)]
struct AgentRawSummary {
    transcript: Option<String>,
    files_changed: Option<u64>,
    lines_added: Option<u64>,
    lines_removed: Option<u64>,
    turns: Option<u64>,
    tool_calls: Option<u64>,
    tool_counts: BTreeMap<String, crate::model::AgentLiveToolUsage>,
    context_tokens: Option<u64>,
    context_window: Option<u64>,
}

fn agent_raw_summary(meta: &Value) -> AgentRawSummary {
    AgentRawSummary {
        transcript: meta
            .pointer("/raw/transcript")
            .and_then(Value::as_str)
            .map(str::to_string),
        files_changed: meta.pointer("/raw/files_changed").and_then(Value::as_u64),
        lines_added: meta.pointer("/raw/lines_added").and_then(Value::as_u64),
        lines_removed: meta.pointer("/raw/lines_removed").and_then(Value::as_u64),
        turns: meta.pointer("/raw/turns").and_then(Value::as_u64),
        tool_calls: meta.pointer("/raw/tool_calls").and_then(Value::as_u64),
        tool_counts: meta
            .pointer("/raw/tool_counts")
            .map(crate::model::AgentLiveToolUsage::map_from_value)
            .unwrap_or_default(),
        context_tokens: meta.pointer("/raw/context_tokens").and_then(Value::as_u64),
        context_window: meta.pointer("/raw/context_window").and_then(Value::as_u64),
    }
}

/// [`FocusDetail::Agent`]'s own fallback note: shown only when the
/// step has neither live data nor a finished result yet -- the brief
/// window between the tool starting and the agent tool's first
/// `meta.live` write.
pub const AGENT_LIVE_DATA_NOTE: &str = "live session data isn't available yet";

#[derive(Debug, Clone, PartialEq)]
pub struct FocusedStep {
    pub path: String,
    pub breadcrumb: String,
    pub kind_label: &'static str,
    pub provider_or_model: Option<String>,
    pub since_ts: Option<String>,
    pub elapsed_s: Option<f64>,
    /// Issue #704 rule 4's own Status section, "start → end": the
    /// node's own `completed_at` -- `None` while still running, or
    /// for a step the run never recorded one for at all.
    pub finished_ts: Option<String>,
    pub detail: FocusDetail,
    /// The step's own status (issue #635's selected pane: "produced"
    /// only shows once the step has actually finished, and a
    /// running one reads "(when done)" instead) -- the overview's
    /// own `NowFocus::Running`/`LastFinished` wrapper already carries
    /// this distinction for its one caller, but the Flow screen's
    /// selected pane shows whatever row is selected, running or not.
    pub status: RowStatus,
    /// Set once the step has failed (`render::Details::error`,
    /// never read from `meta` directly, so #587's fix for an
    /// unrecorded prompt flows through here unchanged).
    pub error: Option<String>,
    /// A tool step's own output value, truncated the same way
    /// `Details::value` already is.
    pub value: Option<String>,
    /// A prompt's own reply block (`Details::received`) -- `None`
    /// for a non-prompt step, or a prompt that hasn't replied yet.
    pub received: Option<TokenBlock>,
    /// Issue #704's own Produced section: the node's own value in
    /// full, never cut to `DETAILS_PREVIEW_CHARS` the way [`Self::
    /// value`] is -- `None` for anything but a finished leaf with a
    /// real value of its own.
    pub value_full: Option<String>,
    /// Issue #704's own Asked section for a prompt or reflector:
    /// `meta.prompt_sent` in full -- `None` for every other kind, or
    /// a prompt the engine never recorded the rendered text for.
    pub prompt_sent_full: Option<String>,
    /// Issue #704's own Asked section, "rendered params": `meta.
    /// params_rendered` in full, for any step kind that has one --
    /// a tool's own command line (`FocusDetail::Tool::command`) is
    /// built from this same object's `command`/`args`, but this
    /// shows the whole thing, not only those two keys (a tool with
    /// other rendered params, say). `None` for a step the engine
    /// never rendered any params for at all.
    pub params_rendered_full: Option<String>,
    /// Issue #704's own Tokens section: history's own median for
    /// this exact step and the run count behind it (§3.5's "usually"
    /// -- the Tape's own `selected_usual`, now shared) -- `None`
    /// below the 3-run threshold.
    pub usual_tokens: Option<(u64, usize)>,
    /// This step's own share of the run's tokens so far, a whole
    /// percent (the Tape's own `selected_share_pct`, now shared).
    pub share_pct: Option<u64>,
    /// `node_tokens`'s own sent-plus-received total, the same rule
    /// [`crate::flow::FlowRow::tokens`] uses.
    pub tokens: Option<u64>,
    pub cost_usd: Option<f64>,
    /// Issue #627/#780's cached input, already part of `Self::
    /// tokens` -- `crate::model::node_cached_tokens`'s own `None`,
    /// never a false `0`, for whichever a finished node didn't
    /// report.
    pub tokens_cached_in: Option<u64>,
    /// A step's own usual busy time from history (issue #649's
    /// now-pane bar, issue #716's tool detail: `1m54s · usual
    /// 30.2s`) -- `None` below the 3-run threshold.
    pub usual_busy_p50_s: Option<f64>,
    /// [`Self::usual_busy_p50_s`]'s own p90 -- `None` below the
    /// 5-run threshold even with a p50 in hand.
    pub usual_busy_p90_s: Option<f64>,
    /// Issue #704's own Attempts section: `meta.fallback_attempts`,
    /// oldest first -- a prompt's own earlier, replaced attempts,
    /// each with whatever the run recorded of its provider/model,
    /// status, tokens and error. Empty for a step the run never
    /// retried at all.
    pub attempts: Vec<AttemptDetail>,
    /// `meta.retries_used`: set only once an actual retry happened
    /// (absent, never `0`, when the first attempt was also the
    /// last) -- the one further signal left once a retry pass's own
    /// earlier attempt is overwritten out of `attempts` itself.
    pub retries_used: Option<u64>,
    /// Issue #704's own Meta section: every other key the run
    /// recorded for this step beyond every other section above --
    /// folded by default, `m` unfolds. Already formatted the same
    /// way [`crate::render::Details::meta_summary`] is.
    pub meta_extra: Vec<(String, String)>,
    /// The step's own `description:` (issue #716) -- `None` for a
    /// container or a step with none set.
    pub description: Option<String>,
}

/// One line of [`FocusDetail::Loop`] (issue #704's own Loop section):
/// one loop pass, its own status and tokens so far -- `enter` on one
/// opens it, the same full-screen step every other row does.
#[derive(Debug, Clone, PartialEq)]
pub struct LoopPassSummary {
    pub path: String,
    pub label: String,
    pub status: RowStatus,
    pub tokens: Option<u64>,
}

/// One line of [`FocusedStep::attempts`] (issue #704's own Attempts
/// section): one earlier, replaced attempt from `meta.fallback_
/// attempts`, each field `None` for whatever that one attempt's own
/// entry didn't record.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct AttemptDetail {
    pub adapter: Option<String>,
    pub model: Option<String>,
    pub status: Option<String>,
    pub tokens_sent: Option<u64>,
    pub tokens_received: Option<u64>,
    pub error: Option<String>,
}

fn node_for<'a, 'b>(
    row: &Row,
    flat: &'a BTreeMap<String, NodeMeta<'b>>,
) -> Option<&'a NodeMeta<'b>> {
    flat.get(&row.path)
}

/// Issue #635: carries `render::build_token_bar`'s own plan-
/// `provider` fallback over to the selected pane -- a tree-loop
/// pass's or `use` child's `agent` tool step has no state node (and
/// so no `meta.provider`) for as long as it runs, so without the
/// fallback it would never read as an agent here even though the
/// token bar already counts it as one.
pub(crate) fn is_agent_row(row: &Row, flat: &BTreeMap<String, NodeMeta>, plan: &PlanTree) -> bool {
    if row.kind != RowKind::Tool {
        return false;
    }
    let provider = node_for(row, flat)
        .and_then(|n| n.meta.get("provider"))
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| {
            plan.match_path(&row.path)
                .and_then(|m| m.entries.first())
                .and_then(|e| e.provider.clone())
        });
    provider.is_some_and(|p| p.trim().eq_ignore_ascii_case("agent"))
}

/// Issue #637: once the whole run has ended, the first agent row
/// still holding `meta.live` with no `completed_at` of its own --
/// an interrupted session, never removed because nothing was left
/// running to remove it (`docs/plugins/agent.md`: "a watcher shows
/// it as stopped"). `None` once every agent either finished normally
/// or never started at all.
#[allow(clippy::too_many_arguments)]
pub(crate) fn build_focused_step(
    row: &Row,
    flat: &BTreeMap<String, NodeMeta>,
    plan: &PlanTree,
    model: &RunModel,
    state: Option<&Value>,
    now: &str,
    run_ended_at: Option<&str>,
    header: &Header,
) -> FocusedStep {
    let node = node_for(row, flat);
    // Issue #631: a step known only from `--events` (a tree-loop
    // pass's prompt, confirmed running before it ever gets a state
    // node of its own, DESIGN.md §1.4) has no `created_at` here to
    // read `since` from at all -- `RunModel::event_started_at` is the
    // same start time the token bar's own running-prompt count
    // already trusts for exactly this case.
    // A kept row (its own node already gone from state -- a `use`
    // child with declared `outputs:` chief among them, issue #857)
    // has no node here at all to read its own start/end from --
    // `RunModel::last_step_interval` is the same durable per-step
    // record the Tape row and the rail already fall back to for it.
    let kept_interval = node
        .is_none()
        .then(|| model.last_step_interval(&row.path))
        .flatten();
    let since_ts = node
        .and_then(|n| n.created_at.clone())
        .or_else(|| kept_interval.map(|iv| iv.start_ts.clone()))
        .or_else(|| model.event_started_at(&row.path).map(str::to_string));
    let finished_ts = node
        .and_then(|n| n.completed_at.clone())
        .or_else(|| kept_interval.map(|iv| iv.end_ts.clone()));
    // A step that has already finished reads its own real duration
    // (`completed_at` - `created_at`), never `now - created_at`: once
    // the whole run has ended, `now` is wall-clock time at render,
    // long past the run's own end, which would otherwise inflate a
    // finished step's duration by however long it's been since. A
    // step that never got its own `completed_at` at all (an
    // interrupted session's leftover, issue #647) falls back to
    // `run_ended_at` instead of `now` when the caller has it (the
    // run's own end, not osi's wall clock) -- the session ended with
    // the run, so its own elapsed stops right there too. A kept
    // row's own end, same as its start, comes from `kept_interval`
    // instead when there's no node to read it from -- never
    // `run_ended_at`/`now`, which would otherwise grow a finished
    // step's own duration to the whole run's.
    let elapsed_s = since_ts.as_deref().and_then(|start| {
        let end = node
            .and_then(|n| n.completed_at.as_deref())
            .or_else(|| kept_interval.map(|iv| iv.end_ts.as_str()));
        match end {
            Some(end) => duration_seconds(start, end),
            None => duration_seconds(start, run_ended_at.unwrap_or(now)),
        }
    });
    let details = details_for(&row.path, plan, model, state);
    let agent = is_agent_row(row, flat, plan);
    let detail = if agent {
        let live = node.and_then(|n| n.live.clone()).map(Box::new);
        let running = row.status.kind.may_be_running();
        let stopped = live.is_some() && !running;
        let quiet_s = live
            .as_deref()
            .filter(|_| running)
            .and_then(|l| l.quiet_s(now));
        // Issue #647: only while the session is actually running is
        // its current tool call actually running too -- once stopped,
        // `current_tool` is whatever was last in flight when the
        // session was interrupted, not something still ticking.
        let current_tool_elapsed_s = (!stopped)
            .then(|| live.as_deref().and_then(|l| l.current_tool.as_ref()))
            .flatten()
            .and_then(|t| duration_seconds(&t.started_at, now));
        let raw = node.map(|n| agent_raw_summary(n.meta)).unwrap_or_default();
        FocusDetail::Agent {
            asked: node.and_then(|n| agent_asked_text(n.meta)),
            live,
            stopped,
            quiet_s,
            current_tool_elapsed_s,
            note: AGENT_LIVE_DATA_NOTE,
            raw_transcript: raw.transcript,
            raw_files_changed: raw.files_changed,
            raw_turns: raw.turns,
            raw_tool_calls: raw.tool_calls,
            raw_tool_counts: raw.tool_counts,
            raw_lines_added: raw.lines_added,
            raw_lines_removed: raw.lines_removed,
            raw_context_tokens: raw.context_tokens,
            raw_context_window: raw.context_window,
        }
    } else if row.kind == RowKind::Tool {
        let is_http = is_http_tool_row(row, node, plan);
        FocusDetail::Tool {
            command: tool_rendered_command(&row.path, node, plan),
            exit_code: node
                .and_then(|n| n.meta.get("exit_code"))
                .and_then(Value::as_i64),
            stdout: node
                .and_then(|n| n.meta.get("stdout"))
                .and_then(Value::as_str)
                .map(str::to_string)
                .filter(|s| !s.is_empty()),
            stderr: node
                .and_then(|n| n.meta.get("stderr"))
                .and_then(Value::as_str)
                .map(str::to_string)
                .filter(|s| !s.is_empty()),
            live: node.and_then(|n| n.tool_live.clone()).map(Box::new),
            http_request: is_http
                .then(|| tool_http_call(&row.path, node, plan))
                .flatten(),
            http_response: is_http.then(|| tape_http_response_text(node)).flatten(),
        }
    } else if row.kind == RowKind::Prompt || row.kind == RowKind::Reflector {
        FocusDetail::Prompt {
            tokens: details.sent.as_ref().and_then(|b| b.tokens),
            estimated: details.sent.as_ref().is_some_and(|b| b.estimated),
            snippet: details.sent.as_ref().and_then(|b| b.snippet.clone()),
        }
    } else if row.kind == RowKind::If {
        FocusDetail::Decision(Box::new(decision_detail_for(row, flat, plan)))
    } else if row.kind == RowKind::Loop {
        FocusDetail::Loop(loop_passes_for(row, flat))
    } else {
        FocusDetail::Plain
    };
    // Issue #631: same reasoning as `since_ts` above -- `row.dim` is
    // only ever populated from a state node's own `meta`, so a step
    // known only from events has nothing there yet either; the
    // compiled plan's own prompt op (`PlanTree::
    // prompt_model_or_provider`) is the one other source that can
    // name its model/adapter before state ever does.
    let provider_or_model = row
        .dim
        .clone()
        .or_else(|| plan.prompt_model_or_provider(&row.path));
    let tokens = match node {
        Some(n) => {
            let (sent, received) = crate::model::node_tokens(n.meta);
            let total = sent + received;
            (total > 0).then_some(total)
        }
        // A kept row's own tokens come from the same durable record
        // its start/end already fell back to above (issue #857).
        None => model
            .last_seen_tokens(&row.path)
            .map(|(sent, received)| sent + received)
            .filter(|&total| total > 0),
    };
    let cost_usd = node
        .and_then(|n| n.meta.get("cost_usd"))
        .and_then(Value::as_f64)
        .or_else(|| kept_interval.and_then(|iv| iv.cost_usd));
    let tokens_cached_in = node.and_then(|n| crate::model::node_cached_tokens(n.meta).0);
    let attempts = node.map(|n| attempts_for(n.meta)).unwrap_or_default();
    let retries_used = node
        .and_then(|n| n.meta.get("retries_used"))
        .and_then(Value::as_u64);
    let meta_extra = node.map(|n| meta_extra_for(n.meta)).unwrap_or_default();
    let value_full = node
        .map(|n| crate::render::display_value(n.value))
        .filter(|v| !v.is_empty());
    let prompt_sent_full = (row.kind == RowKind::Prompt || row.kind == RowKind::Reflector)
        .then(|| {
            node.and_then(|n| n.meta.get("prompt_sent"))
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .flatten();
    let params_rendered_full = node
        .and_then(|n| n.meta.get("params_rendered"))
        .filter(|v| !v.is_null())
        .map(crate::render::display_value);
    let history_key = crate::history::display_key(&row.path, plan);
    let history_usual = history_key
        .as_ref()
        .and_then(|key| header.history_step_usual.get(key));
    // A step with no token field at all (a tool, a decision, a bare
    // loop container) still gets a `StepStats` entry whose own `tokens_
    // p50` is a literal `0`, never a real usual to show (`tape_row_
    // usual_tokens`'s own rule, shared here).
    let usual_tokens = history_usual
        .and_then(|s| s.tokens_p50.map(|t| (t, s.count)))
        .filter(|(t, _)| *t > 0);
    // Issue #716: a running tool's own elapsed time against its
    // usual busy time (`1m54s · usual 30.2s`) -- the same history
    // `usual_tokens` above already reads, now for a step's own
    // duration rather than its tokens.
    let usual_busy_p50_s = history_usual.and_then(|s| s.busy_p50_s);
    let usual_busy_p90_s = history_usual.and_then(|s| s.busy_p90_s);
    let share_pct = {
        let total = if matches!(row.kind, RowKind::Prompt | RowKind::Reflector) {
            let (sent, received) = node
                .map(|n| crate::model::node_tokens(n.meta))
                .unwrap_or((0, 0));
            let total = sent + received;
            (total > 0).then_some(total)
        } else {
            crate::model::step_tokens_so_far(node, &row.path, model, now).total()
        };
        let run_total = header.tokens_sent
            + header.tokens_received
            + header.tokens_sent_live_estimate
            + header.tokens_received_live_estimate;
        total
            .filter(|_| run_total > 0)
            .map(|total| (((total as f64 * 100.0) / run_total as f64).round() as u64).min(100))
    };
    FocusedStep {
        path: row.path.clone(),
        breadcrumb: row.label.clone(),
        kind_label: if agent { "agent" } else { row.kind.label() },
        provider_or_model,
        since_ts,
        elapsed_s,
        finished_ts,
        detail,
        status: row.status.clone(),
        error: details.error.clone(),
        value: details.value.clone(),
        received: details.received.clone(),
        value_full,
        prompt_sent_full,
        params_rendered_full,
        usual_tokens,
        share_pct,
        tokens,
        cost_usd,
        tokens_cached_in,
        attempts,
        retries_used,
        meta_extra,
        usual_busy_p50_s,
        usual_busy_p90_s,
        description: plan.description(&row.path),
    }
}

/// Issue #704's own Decision section for a named `if` row: the same
/// data `build_flow`'s own inline construction already builds for
/// `FlowScreen::selected_decision`, now shared so every screen's own
/// full-screen step shows it for a decision, not only the Flow's.
fn decision_detail_for(
    row: &Row,
    flat: &BTreeMap<String, NodeMeta>,
    plan: &PlanTree,
) -> SelectedDecision {
    let node = flat.get(&row.path);
    let branch = node.and_then(|n| n.branch.clone());
    let answer = node.and_then(|n| n.meta.get("answer")).map(|v| match v {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    });
    let condition = plan.match_path(&row.path).and_then(|m| {
        m.entries.iter().find_map(|e| match &e.kind {
            PlanEntryKind::If {
                condition: Some(c), ..
            } => Some(c.clone()),
            _ => None,
        })
    });
    SelectedDecision {
        label: row.label.clone(),
        condition,
        branch,
        inferred: false,
        nothing_ran: false,
        answer,
        inferred_evidence: None,
    }
}

/// Issue #704's own Loop section: one summary per pass directly
/// under `row`'s own path, in plan order -- `rows` is whichever list
/// the caller already has (the Tape's own, the Flow's unfolded
/// rows, ...), so a pass folded away entirely (a quick-steps
/// summary) is simply absent here, the same as everywhere else that
/// list already drops it.
fn loop_passes_for(row: &Row, flat: &BTreeMap<String, NodeMeta>) -> Vec<LoopPassSummary> {
    let prefix = format!("{}.iter_", row.path);
    // Reads `flat` directly, never `rows` (whichever list the caller
    // has -- the Tape's own is folded, so a uniform loop's own
    // passes are routinely absorbed into one quick-steps summary row
    // there, with no `Row` of their own left to read): every pass
    // the state actually has a node for, plus any the loop's own
    // `loop_progress.total` still counts as ahead.
    let mut indices: std::collections::BTreeSet<u64> = flat
        .keys()
        .filter_map(|k| k.strip_prefix(&prefix))
        .filter_map(|rest| rest.split('.').next())
        .filter_map(|idx| idx.parse().ok())
        .collect();
    if let Some(total) = row.loop_progress.and_then(|p| p.total) {
        indices.extend(0..total);
    }
    indices
        .into_iter()
        .map(|i| {
            let pass_path = format!("{prefix}{i}");
            let (sent, received) = crate::model::subtree_tokens(&pass_path, flat);
            let total = sent + received;
            LoopPassSummary {
                path: pass_path.clone(),
                label: format!("pass {}", i + 1),
                status: RowStatus {
                    kind: pass_status_kind(&pass_path, flat),
                    skip_reason: None,
                    retrying: false,
                },
                tokens: (total > 0).then_some(total),
            }
        })
        .collect()
}

/// Issue #704's own Loop section: one pass's own real status --
/// failed if any of its own leaves recorded an error, running if any
/// has started but not finished, done once every leaf has, pending
/// with no leaf at all yet (`loop_passes_for`'s own "ahead" pass,
/// counted from the loop's own `loop_progress.total` with no node of
/// its own in `flat` yet). Reads `flat` directly rather than a
/// `Row`'s own status (no `Row` exists for most leaves under a
/// pass, only for the loop and for whichever one the plan names
/// directly), so every pass still reads correctly whichever list the
/// caller's own rows came from.
fn pass_status_kind(pass_path: &str, flat: &BTreeMap<String, NodeMeta>) -> StatusKind {
    let prefix = format!("{pass_path}.");
    let mut any_failed = false;
    let mut any_running = false;
    let mut any_unfinished = false;
    let mut saw_any = false;
    for (path, node) in flat {
        if path != pass_path && !path.starts_with(&prefix) {
            continue;
        }
        saw_any = true;
        if node.error.is_some() {
            any_failed = true;
        } else if node.completed_at.is_none() {
            if node.created_at.is_some() {
                any_running = true;
            } else {
                any_unfinished = true;
            }
        }
    }
    if !saw_any {
        StatusKind::Pending
    } else if any_failed {
        StatusKind::Failed
    } else if any_running {
        StatusKind::Running
    } else if any_unfinished {
        StatusKind::Pending
    } else {
        StatusKind::Done
    }
}

/// Issue #704's own Attempts section: `meta.fallback_attempts`,
/// oldest first, read permissively -- a wrong-typed or missing field
/// in any one entry just leaves that one field `None`, never a panic
/// or a dropped entry.
fn attempts_for(meta: &Value) -> Vec<AttemptDetail> {
    meta.get("fallback_attempts")
        .and_then(Value::as_array)
        .map(|attempts| {
            attempts
                .iter()
                .map(|a| AttemptDetail {
                    adapter: a.get("adapter").and_then(Value::as_str).map(str::to_string),
                    model: a.get("model").and_then(Value::as_str).map(str::to_string),
                    status: a.get("status").and_then(Value::as_str).map(str::to_string),
                    tokens_sent: a.get("tokens_sent").and_then(Value::as_u64),
                    tokens_received: a.get("tokens_received").and_then(Value::as_u64),
                    error: a.get("error").and_then(Value::as_str).map(str::to_string),
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Every key [`FocusDetail`]/[`FocusedStep`]'s own named sections
/// above already read (directly, or through [`details_for`]'s own
/// `meta_summary`) -- issue #704's own Meta section is everything
/// else `meta` still has.
const META_EXTRA_EXCLUDE: &[&str] = &[
    "created_at",
    "completed_at",
    // Already its own Error section (`FocusedStep::error`, read
    // from `render::Details::error`, never from this key directly).
    "error",
    "provider",
    "model",
    "model_reason",
    "adapter",
    "exit_code",
    "stdout",
    "stderr",
    "params_rendered",
    "prompt_sent",
    "prompt_chars",
    "prompt_sent_sha256",
    "prompt_type",
    "dry_run",
    "fallback_attempts",
    "fallback_recovered",
    "attempts",
    "live",
    "raw",
    "branch",
    "answer",
    "tokens_sent",
    "tokens_received",
    "tokens_sent_total",
    "tokens_received_total",
    "cost_usd",
    "retries_used",
    "waiting_for",
];

/// Issue #704's own Meta section: every other key the run recorded
/// for this step, in `meta`'s own (alphabetical) key order --
/// `display_value` the same way [`details_for`]'s own `meta_summary`
/// already renders one.
fn meta_extra_for(meta: &Value) -> Vec<(String, String)> {
    let Some(obj) = meta.as_object() else {
        return Vec::new();
    };
    obj.iter()
        .filter(|(k, v)| !META_EXTRA_EXCLUDE.contains(&k.as_str()) && !v.is_null())
        .map(|(k, v)| (k.clone(), crate::render::display_value(v)))
        .collect()
}

// ---------------------------------------------------------------------
// The Tape (screen 0, issue #678)
// ---------------------------------------------------------------------

/// The Tape's own head rule (`design/tui-design.md` §2.1): which of
/// the four states the list's own top border reads.
#[derive(Debug, Clone, PartialEq, Default)]
pub enum TapeHead {
    /// No events yet -- `header.run_start_ts` is `None`.
    Starting,
    /// A run under way, or an attached run already past its start.
    #[default]
    Normal,
    Ended {
        ok: bool,
        duration_s: f64,
        /// A handled failure's own row label and error, shown in the
        /// detail pane's own Outcome line.
        handled_failure: Option<(String, String)>,
    },
    Failed {
        error: String,
        /// The row that actually failed, so the detail pane can
        /// still show it even once the head rule reads Failed.
        failing_path: Option<String>,
    },
}

/// One row's own token column (§3.5/§3.6): carries the raw figures a
/// front end needs for *either* the fixed-scale bar or, after `t`,
/// the deviation view -- which one is drawn is a front end's own
/// choice, never baked in here, so toggling `t` never rebuilds the
/// screen.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct TapeTokens {
    /// This row's own tokens sent/received, once known (a finished
    /// or running prompt/tool) -- `None` for a row ahead with
    /// nothing of its own yet.
    pub sent: Option<u64>,
    pub received: Option<u64>,
    /// History's own median for this exact row (§3.5's "usually"),
    /// pooled across loop passes the same way `StepStats` already is
    /// -- `None` below the 3-run threshold.
    pub usual: Option<u64>,
    /// Set on the run's single largest finished step -- the one bold
    /// figure in the column (§3.5).
    pub is_largest: bool,
    /// A loop row's own sparkline: one entry per pass that has a
    /// token figure of its own yet, oldest first.
    pub loop_pass_tokens: Vec<u64>,
    /// `sent`/`received` are a running prompt's own live estimate,
    /// not its final figure (issue #675) -- the bar and the count
    /// draw in the faint "live" style, settling once the row's own
    /// `sent`/`received` next read the finished, exact pair instead.
    pub live: bool,
}

impl TapeTokens {
    pub fn total(&self) -> Option<u64> {
        match (self.sent, self.received) {
            (None, None) => None,
            (sent, received) => Some(sent.unwrap_or(0) + received.unwrap_or(0)),
        }
    }
}

/// A row's own "what it did or will do" (§3.4) -- already formatted
/// text, so a front end never has to know a leaf's own kind to draw
/// it; `render::details_for`'s own field order feeds every variant.
#[derive(Debug, Clone, PartialEq)]
pub struct TapeRow {
    pub path: String,
    /// The step name, its loop prefix dropped when a loop row of its
    /// own already carries it (§3.4: `iter_0 › draft`, never
    /// `drafts.iter_0 › draft`).
    pub label: String,
    pub kind: RowKind,
    pub status: RowStatus,
    /// The event clock, shown on every row except one ahead (§3.4's
    /// anatomy: "the event clock… the status glyph…").
    pub ts: Option<String>,
    /// What this row did, is doing, or will do -- `↑212 ↓3 · Bug.`,
    /// `3.0s · sleep 3`, `kind != ""`, `3 passes · 2 wide · 0 done`,
    /// `prompt · queued`, `skipped · not reached · prompt`.
    pub what: String,
    /// Issue #703's rules 1/2: `true` only for a running or finished
    /// agent's own `what`, a list of discrete figures (a turn, a
    /// tool, a token count) each worth dropping whole from the
    /// right rather than trimming into -- never a prompt row's own
    /// reply preview, which a front end should still cut by
    /// character instead.
    pub what_is_agent_text: bool,
    /// The faint preview line under a prompt row, when previews are
    /// on -- the text actually sent once finished, the plan's own
    /// unrendered template while still ahead.
    pub preview: Option<String>,
    /// Issue #864: `true` only while `preview` is the tail of a
    /// running reply so far -- a front end cuts that one from the
    /// left, to keep its own end, the opposite of every other
    /// preview's cut (`truncate_text`'s own right cut, which keeps
    /// the start).
    pub preview_is_reply_tail: bool,
    /// Bold: the running rows below the Now band (§3.4).
    pub bold: bool,
    /// Levels deep in the Now area's own tree (issue #737), two
    /// cells each -- always `0` outside the tree (every finished row
    /// and every row ahead).
    pub indent: usize,
    pub tokens: TapeTokens,
    /// Every real step name a [`RowKind::QuickSteps`] row folds
    /// together (issue #872) -- empty for every other kind. The one
    /// place a folded member's own name survives once the fold
    /// drops its own `Row`, so `/` can still find the summary row
    /// that took its place by typing it.
    pub folded_labels: Vec<String>,
}

/// Whether `row` matches `filter` (issue #872: the Tape's own `/`,
/// substring, case-insensitive, same as the Flow's own filter) --
/// directly, by its own `path` or `label`, or, for a [`RowKind::
/// QuickSteps`] row, by any one of the real steps it folds together
/// ([`TapeRow::folded_labels`]), the one place a folded member's own
/// name still survives once the fold drops its own `Row` in place of
/// it.
pub fn tape_row_matches_filter(row: &TapeRow, filter: &str) -> bool {
    let filter = filter.to_lowercase();
    row.path.to_lowercase().contains(&filter)
        || row.label.to_lowercase().contains(&filter)
        || row
            .folded_labels
            .iter()
            .any(|l| l.to_lowercase().contains(&filter))
}

/// A non-row line in the Tape's own list (§2.1): the bookends, the
/// Now band and the slots rule.
#[derive(Debug, Clone, PartialEq)]
pub enum TapeItem {
    RunStarted {
        ts: Option<String>,
        document: String,
        engine: String,
    },
    /// Issue #864: the latest `report` made under a running
    /// container, shown as a `▸` line above that container's own
    /// running rows in the Now area -- replaced the moment a later
    /// report in the same container arrives, gone once the container
    /// itself is no longer running.
    Caption {
        message: String,
        level: crate::observe::ReportLevel,
        indent: usize,
    },
    Row(TapeRow),
    NowBand {
        ts: Option<String>,
        elapsed_s: f64,
    },
    /// The Starting/Ended/Failed head rule (§2.1), drawn as a full-
    /// width rule in the head's own colour (read straight off
    /// [`TapeScreen::head`], never carried here) -- replaces the Now
    /// band in every state but `Normal`, where it is never pushed.
    HeadRule,
    RunEnd {
        usual_total_tokens: Option<u64>,
        usual_wall_s: Option<f64>,
        eta_ts: Option<String>,
    },
}

/// Screen 0's own model (issue #678, replacing the old Overview): the
/// Tape's list, top to bottom, plus the counts and head rule its own
/// title and top border need, and the selected row's own detail (the
/// same [`FocusedStep`] the Flow screen already builds
/// theirs from).
#[derive(Debug, Clone, PartialEq)]
pub struct TapeScreen {
    /// Tokens per bar cell, derived from history (§3.5) -- `50`
    /// without enough of it.
    pub unit: u64,
    pub items: Vec<TapeItem>,
    pub done: u64,
    pub running: u64,
    pub ahead: u64,
    /// §3.2's status line, as [`SignalScreen::last_finished`].
    pub last_finished: Option<SignalLastFinished>,
    pub head: TapeHead,
    pub selected: Option<FocusedStep>,
    /// The selected row's own tape-style breadcrumb (`gate › reply`,
    /// not [`FocusedStep::breadcrumb`]'s plain `reply`) -- the detail
    /// pane's own title while something's selected (§2.1: "gate ›
    /// reply · Selected").
    pub selected_breadcrumb: Option<String>,
    /// The selected row's own usual tokens and the run count behind
    /// it (§2.1's detail pane: "265 t +47% · median of 3 runs") --
    /// `None` below the 3-run threshold.
    pub selected_usual: Option<(u64, usize)>,
    /// The selected row's own share of the run's tokens so far, as a
    /// whole percent (§2.1's "45% of this run so far").
    pub selected_share_pct: Option<u64>,
    /// The selected row's own content the detail pane's own prompt
    /// state needs beyond [`FocusedStep`] (issue #678's §2.1 detail
    /// pane: Tokens' own sent/received split, and the prompt sent/
    /// reply blocks in full, never [`FocusedStep::detail`]'s own
    /// truncated snippet) -- `None` for a non-prompt row, or with
    /// nothing selected at all.
    pub selected_detail: Option<TapeSelectedDetail>,
    /// The Starting state's own detail pane (§2.1): `None` outside
    /// [`TapeHead::Starting`].
    pub starting_detail: Option<TapeStartingDetail>,
    /// The Ended state's own detail pane (§2.1): `None` outside
    /// [`TapeHead::Ended`].
    pub ended_detail: Option<TapeEndedDetail>,
    /// The Failed state's own detail pane (§2.1): `None` outside
    /// [`TapeHead::Failed`].
    pub failed_detail: Option<TapeFailedDetail>,
    /// The Totals row's own "usual" deviation (§3.3): the sum of
    /// every row that has run or is running so far, its own usual
    /// tokens -- `None` when none of them has one.
    pub usual_so_far_tokens: Option<u64>,
}

/// The selected row's own prompt content (issue #678's §2.1 detail
/// pane), beyond what [`FocusedStep`] already carries for Flow.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct TapeSelectedDetail {
    /// The row's own finish instant, for the Status line's clock
    /// (`FocusedStep::elapsed_s` already has its own duration).
    pub finished_ts: Option<String>,
    pub tokens_sent: Option<u64>,
    pub tokens_received: Option<u64>,
    /// Issue #627/#780's cached input, already part of `tokens_sent`
    /// above -- `None` whenever nothing reported it, drawn as a
    /// muted parenthetical right after the sent figure.
    pub tokens_cached_in: Option<u64>,
    pub prompt_sent: Option<String>,
    /// The closing half of a kept row's own Prompt Sent -- `None`
    /// unless the row is kept *and* its own
    /// prompt sent was long enough to split; a caller draws a `⋯`
    /// line of its own between `prompt_sent` and this.
    pub prompt_sent_closing: Option<String>,
    pub prompt_sent_tokens: Option<u64>,
    pub reply: Option<String>,
    /// [`Self::prompt_sent_closing`]'s own counterpart for the Reply
    /// section.
    pub reply_closing: Option<String>,
    pub reply_tokens: Option<u64>,
    /// `true` once this row's own node has left
    /// the state (a `use` child with `outputs:`) -- a caller says so
    /// once, after the Prompt Sent section.
    pub kept: bool,
    /// A running prompt's own live figures (issue #675) -- `None`
    /// once it has finished (`tokens_sent`/`tokens_received` above
    /// carry its final figures instead by then) or when it never had
    /// any live record at all (shown as today, never a crash).
    /// Boxed, carrying the phase and reply tail as two owned strings
    /// on top of its other fields, so `TileScreen`'s own size stays
    /// within clippy's large-enum-variant budget -- read through
    /// exactly like an unboxed `Option` would be, `Box<T>` derefs
    /// transparently.
    pub live: Option<Box<crate::model::PromptLiveFigures>>,
    /// The step's own `description:` (issue #716) -- `None` for a
    /// container or a step with none set.
    pub description: Option<String>,
}

/// The Starting state's own detail pane content (§2.1: "the detail
/// pane shows Engine, Plan ..., Shape, Usual, ETA if usual, and the
/// first step").
#[derive(Debug, Clone, PartialEq)]
pub struct TapeStartingDetail {
    pub engine: String,
    /// `14 effects · 6 prompts · 5 tools`.
    pub plan_text: String,
    /// `1 decision · 3-pass loop · 2 wide`.
    pub shape_text: String,
    pub usual_total_tokens: Option<u64>,
    pub usual_total_s: Option<f64>,
    pub usual_count: Option<usize>,
    pub eta_ts: Option<String>,
    pub first_step_label: String,
    /// `prompt · scripted-model`.
    pub first_step_type: String,
    pub first_step_usual: Option<u64>,
}

/// The Ended state's own detail pane content (§2.1): Outcome,
/// Tokens, Usual, Effects, Decision, Largest, the handled failure's
/// error and the run's summary value.
#[derive(Debug, Clone, PartialEq)]
pub struct TapeEndedDetail {
    pub ok: bool,
    pub duration_s: f64,
    pub start_ts: Option<String>,
    pub end_ts: Option<String>,
    pub tokens_sent: u64,
    pub tokens_received: u64,
    pub usual_total_tokens: Option<u64>,
    pub usual_dev_pct: Option<f64>,
    pub usual_total_s: Option<f64>,
    pub effects_done: u64,
    pub effects_planned: Option<u64>,
    pub handled_count: usize,
    /// `gate → then`, the first decision taken.
    pub decision_text: Option<String>,
    pub largest_label: Option<String>,
    pub largest_tokens: Option<u64>,
    pub handled_failure: Option<TapeHandledFailureDetail>,
    /// The run's own summary value (§2.1): the last finished leaf's
    /// own display value.
    pub summary: Option<String>,
}

/// A handled failure's own detail-pane block (issue #678's Ended
/// state): `exit 1 · on_error: continue · the run went on`, the
/// error in full.
#[derive(Debug, Clone, PartialEq)]
pub struct TapeHandledFailureDetail {
    pub label: String,
    /// `tool · shell · ls /nonexistent-osi-demo`.
    pub what: String,
    /// `exit 1 · on_error: continue · the run went on`.
    pub exit_on_error: String,
    pub error: String,
}

/// The Failed state's own detail pane content (§2.1): the error in
/// full and the list of what was not reached.
#[derive(Debug, Clone, PartialEq)]
pub struct TapeFailedDetail {
    pub duration_s: f64,
    pub start_ts: Option<String>,
    pub failing_label: String,
    /// `tool · shell`.
    pub failing_type: String,
    pub tokens_sent: u64,
    pub tokens_received: u64,
    pub usual_tokens: Option<u64>,
    pub usual_dev_pct: Option<f64>,
    pub error: String,
    /// `gate → then or else`, `drafts · 3 passes`, `flaky`, ... in
    /// plan order.
    pub not_reached: Vec<String>,
}

/// §3.5's unit rule: the smallest of these that keeps `largest`'s
/// own drawn bar inside eight cells, `50` with no `largest` to go on
/// at all (no history, or nothing finished yet). "Inside eight
/// cells" means by the same rounding the bar itself draws with
/// (`tape_token_bar`'s round-half-up, capped at eight) -- 402 at a
/// 50-token unit rounds to a full 8-cell bar, not 9, so the unit
/// stays 50 for it.
pub(crate) fn tape_unit(largest_usual: Option<u64>) -> u64 {
    const STEPS: [u64; 6] = [10, 20, 50, 100, 200, 500];
    let Some(largest) = largest_usual else {
        return 50;
    };
    STEPS
        .into_iter()
        .find(|&unit| (largest as f64 / unit as f64).round() <= 8.0)
        .unwrap_or(500)
}

/// A running agent row's own "what" text (issue #703's rule 1): the
/// elapsed time, the current turn (`repair` in place of it during
/// the repair turn, an `attempt N` segment added on a retry), the
/// current tool with its own elapsed, and context usage -- in that
/// order, so the row's own cut-from-the-right rule (applied to the
/// whole `what` string once the pane is too narrow for all of it)
/// drops exactly this list's own tail first, never reordering
/// anything itself. Before the very first `meta.live` write (no
/// `live` at all), the elapsed time alone. A session that has
/// published nothing for a while says so right after its turn
/// (`quiet 41s`, issue #952). An agent that can't be running
/// (`may_be_running` false, issue #637: an interrupted run's own
/// leftover) reads `stopped` in place of the tool and context
/// figures, which nothing is still producing.
fn tape_running_agent_what(
    duration_s: Option<f64>,
    live: &crate::model::AgentLive,
    may_be_running: bool,
    now: &str,
) -> String {
    let mut what = duration_s
        .map(crate::format::format_duration)
        .unwrap_or_default();
    // `attempt N` follows the turn word, the same order the shared
    // Agent block's own Turn field reads (`4 · attempt 2`), never
    // ahead of it.
    let mut turn_word = if live.phase.as_deref() == Some("repair") {
        Some("repair".to_string())
    } else {
        live.turns.map(|t| format!("turn {t}"))
    };
    if let Some(attempt) = live.attempt.filter(|&a| a > 1) {
        turn_word = Some(match turn_word {
            Some(turn_word) => format!("{turn_word} · attempt {attempt}"),
            None => format!("attempt {attempt}"),
        });
    }
    if !may_be_running {
        what.push_str(" · stopped");
        if let Some(turn_word) = turn_word {
            what.push_str(&format!(" · {turn_word}"));
        }
        return what;
    }
    if let Some(turn_word) = turn_word {
        what.push_str(&format!(" · {turn_word}"));
    }
    if let Some(quiet_s) = live.quiet_s(now) {
        what.push_str(&format!(" · {}", crate::model::agent_quiet_text(quiet_s)));
    }
    if let Some(current) = &live.current_tool {
        match crate::observe::duration_seconds(&current.started_at, now) {
            Some(elapsed) => what.push_str(&format!(
                " · {} {}",
                current.name,
                crate::format::format_duration(elapsed)
            )),
            None => what.push_str(&format!(" · {}", current.name)),
        }
    }
    if let Some(context_tokens) = live.context_tokens {
        match live.context_window {
            Some(window) => what.push_str(&format!(
                " · ctx {}/{}",
                crate::format::format_tokens_k(context_tokens),
                crate::format::format_tokens_k(window)
            )),
            None => what.push_str(&format!(
                " · ctx {}",
                crate::format::format_tokens_k(context_tokens)
            )),
        }
    }
    what
}

/// A finished agent row's own "what" text (issue #739's rule 1):
/// elapsed time first, as every tool row's own duration already
/// leads, then files changed (with `+N −M` alongside it), turns and
/// tool calls, cut from the right in that order, from `meta.raw` --
/// a failed session never reaches this at all, `tape_row_content`'s
/// own Failed/Failed-handled branches keep today's error text for one
/// of those. Once the agent tool left none of those three (`raw` has
/// no files changed, no turns and no tool calls), the duration alone
/// falls through to the one shared summary function on the node's
/// own value instead.
fn tape_finished_agent_what(
    duration_s: Option<f64>,
    raw: &AgentRawSummary,
    value: &Value,
) -> String {
    let mut what = duration_s
        .map(crate::format::format_duration)
        .unwrap_or_default();
    if let Some(files) = raw.files_changed {
        what.push_str(&format!(
            " · {files} file{}",
            if files == 1 { "" } else { "s" }
        ));
        if raw.lines_added.is_some() || raw.lines_removed.is_some() {
            what.push_str(&format!(
                " +{} −{}",
                raw.lines_added.unwrap_or(0),
                raw.lines_removed.unwrap_or(0)
            ));
        }
    }
    if let Some(turns) = raw.turns {
        what.push_str(&format!(
            " · {turns} turn{}",
            if turns == 1 { "" } else { "s" }
        ));
    }
    if let Some(calls) = raw.tool_calls {
        what.push_str(&format!(
            " · {calls} tool{}",
            if calls == 1 { "" } else { "s" }
        ));
    }
    if raw.files_changed.is_none() && raw.turns.is_none() && raw.tool_calls.is_none() {
        if let Some(words) = (!value.is_null())
            .then(|| crate::summary::json_value_summary(value, 24))
            .filter(|v| !v.is_empty())
        {
            what.push_str(&format!(" · {words}"));
        }
    }
    what
}

/// A tool step's own full command and args, rendered -- `None` for
/// anything but a tool leaf, or one whose own `start` event carries
/// no rendered params yet (a loop pass's own tool child,
/// concurrently started with its siblings, say) *and* has no plan
/// entry of its own either. Falls back to the plan's own static
/// command (`PlanEntry::tool_command`, already known before any run
/// at all for a tool whose `params` need no templating) the same
/// literal lookup a pending row already makes.
pub(crate) fn tool_rendered_command(
    path: &str,
    node: Option<&NodeMeta>,
    plan: &PlanTree,
) -> Option<String> {
    node.and_then(|n| {
        let command = n.meta.pointer("/params_rendered/command")?.as_str()?;
        let args = n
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
        Some(match args {
            Some(args) => format!("{command} {args}"),
            None => command.to_string(),
        })
    })
    .or_else(|| {
        plan.match_path(path)
            .and_then(|m| m.entries.first())
            .and_then(|e| e.tool_command.clone())
    })
}

/// An `http` tool step's own call, `"POST host/path"` (issue #864
/// ): the address comes from `meta.raw.url` once the node has
/// one, else `meta.params_rendered.url`, else the plan's own static
/// `url` (`PlanEntry::http_call`, which already carries its own
/// method too) -- the same cascade [`tool_rendered_command`] already
/// reads a shell tool's command through. The method is read off
/// `meta.params_rendered.method` alone, never `meta.raw` (the
/// engine never echoes it back there).
pub(crate) fn tool_http_call(
    path: &str,
    node: Option<&NodeMeta>,
    plan: &PlanTree,
) -> Option<String> {
    node.and_then(|n| {
        let url = n
            .meta
            .pointer("/raw/url")
            .and_then(Value::as_str)
            .or_else(|| {
                n.meta
                    .pointer("/params_rendered/url")
                    .and_then(Value::as_str)
            })?;
        let method = n
            .meta
            .pointer("/params_rendered/method")
            .and_then(Value::as_str);
        crate::plan::format_http_call(method, url)
    })
    .or_else(|| {
        plan.match_path(path)
            .and_then(|m| m.entries.first())
            .and_then(|e| e.http_call.clone())
    })
}

/// Whether `row` is a tool leaf whose own `provider` is `"http"`
/// (issue #864) -- read off the node's own `meta.provider`
/// once there is one, else the plan's own static `provider`, the
/// same cascade [`is_agent_row`] already reads a tool's provider
/// through.
fn is_http_tool_row(row: &Row, node: Option<&NodeMeta>, plan: &PlanTree) -> bool {
    if row.kind != RowKind::Tool {
        return false;
    }
    let provider = node
        .and_then(|n| n.meta.get("provider"))
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| {
            plan.match_path(&row.path)
                .and_then(|m| m.entries.first())
                .and_then(|e| e.provider.clone())
        });
    provider.as_deref() == Some("http")
}

/// An `http` tool's own Response pane field (issue #864):
/// its status and, when the reply carried one, its content type
/// (`meta.raw.headers["content-type"]`) -- `None` while running,
/// or for a call the engine never recorded a status for at all.
fn tape_http_response_text(node: Option<&NodeMeta>) -> Option<String> {
    let status = node
        .and_then(|n| n.meta.get("status_code"))
        .and_then(Value::as_i64)?;
    let content_type = node
        .and_then(|n| n.meta.pointer("/raw/headers/content-type"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty());
    Some(match content_type {
        Some(ct) => format!("{status} \u{b7} {ct}"),
        None => status.to_string(),
    })
}

/// An `http` tool row's own "what" text once finished or running
/// (issue #864): `<elapsed> · POST host/path` while it runs;
/// `<duration> · POST host/path · 200 · <summary>` once it has
/// finished -- the summary is whatever [`crate::summary::
/// json_value_summary`] would show for the reply (nothing for an
/// empty one). Falls back to a kept row's own text
/// ([`tape_tool_what`]'s own rule) once the node has left the
/// state.
fn tape_http_tool_what(
    row: &Row,
    node: Option<&NodeMeta>,
    plan: &PlanTree,
    kept: Option<&crate::model::KeptRowText>,
) -> String {
    let call = tool_http_call(&row.path, node, plan)
        .or_else(|| kept.map(|k| k.row_tail.clone()).filter(|v| !v.is_empty()));
    let running = matches!(
        row.status.kind,
        StatusKind::Running | StatusKind::LikelyRunning | StatusKind::RunningOrQueued
    );
    match (row.duration_s, call) {
        (Some(d), Some(call)) if running => {
            format!("{} · {call}", crate::format::format_duration(d))
        }
        (Some(d), Some(call)) => {
            let mut what = format!("{} · {call}", crate::format::format_duration(d));
            if let Some(status) = node
                .and_then(|n| n.meta.get("status_code"))
                .and_then(Value::as_i64)
            {
                what.push_str(&format!(" · {status}"));
            }
            if let Some(summary) = node
                .filter(|n| !n.value.is_null())
                .map(|n| crate::summary::json_value_summary(n.value, 24))
                .filter(|v| !v.is_empty())
            {
                what.push_str(&format!(" · {summary}"));
            }
            what
        }
        (Some(d), None) => crate::format::format_duration(d),
        (None, _) if running => "starting".to_string(),
        (None, Some(call)) => call,
        (None, None) => String::new(),
    }
}

/// The call and the status in front of whatever failure text an
/// `http` tool's row already has today (issue #864), `"GET
/// host/path · 404 · "` -- empty for every other provider, or an
/// `http` call this can't read at all.
fn tape_http_call_status_prefix(row: &Row, node: Option<&NodeMeta>, plan: &PlanTree) -> String {
    if !is_http_tool_row(row, node, plan) {
        return String::new();
    }
    let Some(call) = tool_http_call(&row.path, node, plan) else {
        return String::new();
    };
    match node
        .and_then(|n| n.meta.get("status_code"))
        .and_then(Value::as_i64)
    {
        Some(status) => format!("{call} · {status} · "),
        None => format!("{call} · "),
    }
}

/// A tool row's own "what" text once finished or running: `3.0s ·
/// sleep 3` -- duration, then the rendered command and its args,
/// straight from `meta.params_rendered` (the same field `render::
/// details_for`'s own `meta_summary` reads, but read here directly
/// off the already-flattened node so a row's own text costs no more
/// than this one lookup -- `details_for` re-flattens the whole state
/// on every call, which a per-row loop here must never pay for).
fn tape_tool_what(
    row: &Row,
    node: Option<&NodeMeta>,
    plan: &PlanTree,
    kept: Option<&crate::model::KeptRowText>,
) -> String {
    let command = (row.kind == RowKind::Tool)
        .then(|| tool_rendered_command(&row.path, node, plan))
        .flatten()
        // A kept row's own rendered command, for
        // the one case the plan's own static fallback above can't
        // cover -- a templated tool whose params only the node
        // itself, now gone from state, ever rendered.
        .or_else(|| kept.map(|k| k.row_tail.clone()).filter(|v| !v.is_empty()));
    // A running row with no duration at all -- neither the live
    // state nor `--events` has a start for it yet (issue #737: a
    // `LikelyRunning` row the status inference predicts ahead of
    // the engine actually writing its own node) -- never shows a
    // bare provider word with nothing beside it; it reads `starting`
    // until a real start time arrives.
    let running = matches!(
        row.status.kind,
        StatusKind::Running | StatusKind::LikelyRunning | StatusKind::RunningOrQueued
    );
    match (row.duration_s, command) {
        (Some(d), Some(cmd)) => format!("{} · {cmd}", crate::format::format_duration(d)),
        (Some(d), None) => crate::format::format_duration(d),
        (None, _) if running => "starting".to_string(),
        (None, Some(cmd)) => cmd,
        (None, None) => String::new(),
    }
}

/// A tool's own exit code, read out of its error text (`"/bin/ls
/// failed (exit 1): ..."`) rather than `meta.exit_code` -- the shell
/// adapter leaves that field `null` on exactly the failures that
/// carry one in the message instead (issue #678's Ended/Failed
/// states: a handled failure's own row, `exit 1 · handled ·
/// on_error: continue`). `None` when the text has no such substring.
fn tape_exit_code(error: &str) -> Option<&str> {
    let after = error.split_once("(exit ")?.1;
    after.split(')').next()
}

/// A failed step's own `on_error:` word (issue #678's Ended/Failed
/// states), the same plan lookup `diff::on_error_suffix` already
/// makes for the log -- empty for `on_error: fail` (the default,
/// never shown) or a path with no plan entry at all.
fn tape_on_error_word(plan: &PlanTree, path: &str) -> &'static str {
    match plan
        .match_path(path)
        .and_then(|m| m.entries.first().map(|e| e.on_error))
    {
        Some(electricity_bytecode::OnError::Continue) => "continue",
        Some(electricity_bytecode::OnError::Skip) => "skip",
        _ => "",
    }
}

/// A finished prompt's own "what" text: `↑212 ↓3 · Bug.` -- sent,
/// received, then the reply's own first words (§3.4).
fn tape_prompt_what(sent: u64, received: u64, reply_first_words: Option<&str>) -> String {
    let arrows = format!(
        "↑{} ↓{}",
        crate::format::format_tokens_arrow(sent),
        crate::format::format_tokens_arrow(received)
    );
    match reply_first_words {
        Some(words) if !words.is_empty() => format!("{arrows} · {words}"),
        _ => arrows,
    }
}

/// A running prompt's own "what" text (issue #675): the elapsed
/// time and, on a retry, its own attempt number, first -- the
/// row's own `what` column is cut from the right the moment the
/// pane is too narrow for the rest of it (`tape_what_text`), so
/// whatever comes after this point is the first thing to go. After
/// that: for a streaming adapter, `waiting <elapsed>` before its
/// own first delta, else how much has come back so far
/// (exact once the provider has reported it, `≈` while it's still
/// an estimate) and the rate, once there's been enough of a second
/// delta to measure one. A non-streaming adapter has none of that to
/// show, only the elapsed time and attempt (today's own tool-row
/// shape).
/// A running prompt's own preview line (issue #864): the tail of
/// the reply so far, once there is any text at all -- replacing the
/// prompt's own first words the moment the model has written
/// anything, since what distinguishes one call from another in a
/// real document is at the end of a routinely boilerplate prompt,
/// not its start. Before that, the last line of the prompt actually
/// sent, not the first.
fn tape_running_prompt_preview(
    live: &crate::model::PromptLiveFigures,
    node: Option<&NodeMeta>,
) -> Option<String> {
    if let Some(tail) = live.text_tail.as_deref().filter(|t| !t.is_empty()) {
        return Some(tape_running_reply_preview_line(tail));
    }
    let prompt_sent = node
        .and_then(|n| n.meta.get("prompt_sent"))
        .and_then(Value::as_str)?;
    let last_line = prompt_sent
        .lines()
        .rev()
        .find(|l| !l.trim().is_empty())
        .unwrap_or(prompt_sent);
    Some(tape_preview_line(last_line))
}

/// The tail of a running prompt's own reply so far (issue #864),
/// every run of whitespace -- a line break included -- collapsed to
/// one plain space. `text_tail` is already bounded to its own last
/// 400 characters by the engine, so nothing more is cut here: a
/// front end cuts the rest from the left, to the row's real drawn
/// width in display cells, since the end of the reply so far is
/// what a reader actually wants to see while it keeps growing, not
/// its start (the opposite end from [`tape_preview_line`]'s own
/// cut).
fn tape_running_reply_preview_line(tail: &str) -> String {
    tail.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn tape_running_prompt_what(
    duration_s: Option<f64>,
    live: &crate::model::PromptLiveFigures,
) -> String {
    // This attempt's own elapsed (`live.elapsed_s`, since its own
    // `started_at`) wins over the row's own `duration_s` (since the
    // first attempt's `created_at`, never reset by a retry) -- the
    // figure right after it (`waiting Ns` before the first token, or
    // the received count and rate) is always this attempt's own, so
    // the elapsed next to it must read the same attempt's clock, not
    // one that also counts an earlier attempt's own backoff.
    let elapsed_s = live.elapsed_s.or(duration_s);
    let elapsed = elapsed_s
        .map(crate::format::format_duration)
        .unwrap_or_default();
    let attempt_suffix = live
        .attempt
        .filter(|&a| a > 0)
        .map(|attempt| format!(" · attempt {}", attempt + 1))
        .unwrap_or_default();
    if !live.streaming {
        return elapsed + &attempt_suffix;
    }
    // Issue #864: `pi`/`claude_code` publish `phase`, so a running
    // prompt through either reads what the model is actually doing
    // instead of only the elapsed time -- every other streaming
    // adapter has no `phase` at all (#868 tracks giving them one),
    // so this whole branch reads exactly the wording issue #675
    // already shipped for them.
    let mut what = tape_running_prompt_phase_text(live, &elapsed, &attempt_suffix);
    if !live.waiting_for_first_token {
        if let Some((n, is_estimate)) = live.tokens_received_or_estimate() {
            let marker = if is_estimate { "≈" } else { "" };
            let rate = live
                .tokens_per_second
                .map(|r| format!(" · {}/s", crate::format::format_tokens(r.round() as u64)))
                .unwrap_or_default();
            what.push_str(&format!(
                " · ↓{marker}{}{rate}",
                crate::format::format_tokens(n)
            ));
        }
    }
    what
}

/// The phase-aware part of [`tape_running_prompt_what`] (issue
/// #864): `waiting Ns` before the first token -- whenever
/// `first_token_at` is still absent, whether or not the adapter has
/// published a `phase` yet -- `thinking Ns` while `phase` is
/// `"thinking"` (`Ns` the time spent thinking this attempt, straight
/// off the engine's own `phase_started_at`/`thinking_ms`), `writing
/// Ns · thought Ms` once it is `"writing"` (the thought time left
/// out when `thinking_ms` is zero or absent), the bare phase word
/// alone from an engine that publishes `phase` but neither of those
/// two keys, or today's bare elapsed time with no phase at all, the
/// adapter-never-publishes-one case every other streaming adapter
/// still has.
fn tape_running_prompt_phase_text(
    live: &crate::model::PromptLiveFigures,
    elapsed: &str,
    attempt_suffix: &str,
) -> String {
    if live.waiting_for_first_token {
        return format!("waiting {elapsed}{attempt_suffix}");
    }
    if live.phase.is_none() {
        return elapsed.to_string() + attempt_suffix;
    }
    let thinking_s = live.thinking_ms.unwrap_or(0) as f64 / 1000.0;
    match live.phase.as_deref() {
        Some("thinking") => match live.phase_elapsed_s {
            Some(phase_s) => format!(
                "thinking {}{attempt_suffix}",
                crate::format::format_duration(phase_s + thinking_s)
            ),
            None => format!("thinking{attempt_suffix}"),
        },
        Some("writing") => match live.phase_elapsed_s {
            Some(phase_s) => {
                let writing = crate::format::format_duration(phase_s);
                let thought = if thinking_s > 0.0 {
                    format!(" · thought {}", crate::format::format_duration(thinking_s))
                } else {
                    String::new()
                };
                format!("writing {writing}{thought}{attempt_suffix}")
            }
            None => format!("writing{attempt_suffix}"),
        },
        // A phase string from a future engine version this osi build
        // doesn't know yet (never `"thinking"`/`"writing"`, both the
        // only values `docs/orchestration-reference.md` documents)
        // reads like no phase at all, never a crash.
        _ => elapsed.to_string() + attempt_suffix,
    }
}

/// The detail pane's own `Status` field while a prompt runs (issue
/// #864): the same phase-aware wording
/// [`tape_running_prompt_phase_text`] already gives the row's own
/// `what` column, with no attempt suffix (the pane already has an
/// `Attempt` field of its own) and its first letter capitalised,
/// since the pane's `Status` field reads as a short sentence, never
/// a row's own dense column. `None` without a `phase` at all --
/// the pane's `Status` field keeps today's bare elapsed time
/// instead, unchanged.
pub fn tape_prompt_pane_status_phase_text(
    live: &crate::model::PromptLiveFigures,
    duration_s: Option<f64>,
) -> Option<String> {
    live.phase.as_ref()?;
    let elapsed_s = live.elapsed_s.or(duration_s);
    let elapsed = elapsed_s
        .map(crate::format::format_duration)
        .unwrap_or_default();
    let text = tape_running_prompt_phase_text(live, &elapsed, "");
    let mut chars = text.chars();
    let first = chars.next()?;
    Some(first.to_uppercase().collect::<String>() + chars.as_str())
}

/// A running prompt's own token column (issue #675): sent/received
/// read exact-or-estimate the same way the row text does, marked
/// `live` so the bar and the figure draw in the faint style until
/// the row's own tokens next read the finished, exact pair instead.
fn tape_running_prompt_tokens(live: &crate::model::PromptLiveFigures) -> TapeTokens {
    let sent = live.tokens_sent_or_estimate();
    let received = live.tokens_received_or_estimate();
    TapeTokens {
        sent: sent.map(|(n, _)| n),
        received: received.map(|(n, _)| n),
        live: sent.is_some() || received.is_some(),
        ..Default::default()
    }
}

/// A `tool`/`use`/`yield`/`dynamic`/`try`-`finally` row's own token
/// column (issue #702's rule 3): `step_tokens_so_far`'s own figures,
/// or `TapeTokens::default()` (no column at all) for the ordinary
/// case of a step with nothing to show -- `step_tokens_so_far` itself
/// can't tell "never spent any tokens" apart from "spent exactly
/// zero" (both read `Some(0)`/`Some(0)` once finished, `node_tokens`'s
/// own missing-field default), so this is the one place that treats
/// a `0` total the same as having nothing at all, the same rule
/// `store::build_leaf` already follows for a leaf tile.
fn tape_row_tool_tokens(
    node: Option<&NodeMeta>,
    path: &str,
    model: &RunModel,
    now: &str,
) -> TapeTokens {
    let figures = crate::model::step_tokens_so_far(node, path, model, now);
    match figures.total() {
        None | Some(0) => TapeTokens::default(),
        Some(_) => TapeTokens {
            sent: figures.tokens_sent,
            received: figures.tokens_received,
            live: figures.live,
            ..Default::default()
        },
    }
}

/// A row's own "usually" tokens (§3.5), tried first by its exact
/// loop pass (`drafts.iter_2.draft`'s own three recorded figures,
/// never summed with its sibling passes) and, failing that, by the
/// pass-stripped key every other step already uses -- that key's own
/// `tokens_p50` is already a single typical pass's figure, not the
/// whole loop's (`history::compute_stats` divides each run's own sum
/// by that run's own pass count before taking the median across
/// runs), so the fallback never over-counts for a loop pass still
/// missing its own literal history. Every row on the Tape goes
/// through this, not only the ones ahead, so a finished or running
/// row's `+47%` deviation has the same figure behind it as a queued
/// one's `usually 155 t`.
pub(crate) fn tape_row_usual_tokens(
    path: &str,
    plan: &PlanTree,
    header: &crate::render::Header,
) -> Option<u64> {
    let literal = crate::history::display_key_literal(path, plan)
        .and_then(|key| header.history_step_usual.get(&key))
        .and_then(|s| s.tokens_p50);
    let usual = literal.or_else(|| {
        crate::history::display_key(path, plan)
            .and_then(|key| header.history_step_usual.get(&key))
            .and_then(|s| s.tokens_p50)
    });
    // A step with no token field at all (a tool, a decision, a bare
    // loop container) still gets a `StepStats` entry (count, busy
    // time) -- but its own `tokens_p50` is a literal `0`, every
    // recorded pass's own default, never a real usual to show
    // (`usually 0 t`, which no frame shows, next to a tool's own
    // duration).
    usual.filter(|&t| t > 0)
}

/// Whether `path` (an ahead row, or one of its own leaves) is a
/// loop pass waiting for a free concurrency slot (§3.4's " ·
/// queued"): some path segment, the pass's own or any of its
/// steps', is `iter_N`, same shape every pass placeholder resolves
/// to.
fn tape_row_is_under_a_queued_pass(path: &str) -> bool {
    path.split('.').any(|seg| {
        seg.strip_prefix("iter_")
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
    })
}

/// An `if`'s own condition text (§2.1: `gate → then` followed by its
/// condition, dim) -- `None` for anything but a named `if` the plan
/// actually has a condition for.
fn tape_condition_text(plan: &PlanTree, path: &str) -> Option<String> {
    let entry = plan.match_path(path)?.entries.first()?;
    match &entry.kind {
        crate::plan::PlanEntryKind::If { condition, .. } => {
            condition.as_ref().map(|c| shorten_condition_text(&c.text))
        }
        _ => None,
    }
}

/// A CEL condition's own `state.<path>.value` noise, dropped for the
/// Tape's row (§2.1: `gate → then` reads `kind != ""`, never
/// `state.prime.kind.value != ""`) -- the Flow screen still shows the
/// expression verbatim, so this is the Tape's own transform, not a
/// change to `ConditionInfo::text` itself.
fn shorten_condition_text(text: &str) -> String {
    text.replace("state.prime.", "").replace(".value", "")
}

/// A pending loop's own " · each topic · 3 passes" suffix (§2.1's
/// Starting state: `drafts` reads `loop · each topic · 3 pass⋯`
/// before any event at all) -- empty once either half is unknown
/// (an unnamed loop has no `each_as` of its own to read; a `while`
/// loop, or one whose `each.in` doesn't resolve against `state` yet,
/// has no total).
fn tape_loop_each_text(
    plan: &PlanTree,
    path: &str,
    flat: &BTreeMap<String, NodeMeta>,
    state: Option<&Value>,
) -> String {
    let each_as = plan.match_path(path).and_then(|m| {
        m.entries.iter().find_map(|e| match &e.kind {
            crate::plan::PlanEntryKind::Loop {
                each_as: Some(a), ..
            } => Some(a.as_str()),
            _ => None,
        })
    });
    let Some(each_as) = each_as else {
        return String::new();
    };
    let total = flat
        .get(path)
        .and_then(|n| n.progress_total)
        .or_else(|| state.and_then(|root| plan.resolve_each_len(path, root)));
    match total {
        Some(total) => format!(
            " \u{b7} each {each_as} \u{b7} {}",
            crate::format::format_pass_count(total)
        ),
        None => format!(" · each {each_as}"),
    }
}

/// A prompt row's own preview line (§2.1: the faint `› …` line under
/// a prompt), truncated to a plain budget -- a front end still clips
/// it further to the pane's own width, same as any other row text,
/// but this keeps a single preview from being an unreasonably long
/// string regardless.
const TAPE_PREVIEW_CHARS: usize = 120;

pub(crate) fn tape_preview_line(text: &str) -> String {
    // A plain character budget, never `first_words`'s own "stop at
    // the first sentence" rule -- a prompt template routinely has
    // an embedded period well before its own end (a value like
    // "kind: Bug." ends mid-phrase), which would cut a preview
    // there instead of near this budget's own, much wider edge.
    let (body, cut) = crate::render::collapse_whitespace_prefix(text, TAPE_PREVIEW_CHARS);
    let ellipsis = if cut { "⋯" } else { "" };
    format!("› {body}{ellipsis}")
}

/// Whether `row`'s own `preview` is the tail of a running reply so
/// far (issue #864): the one case a front end cuts from the left,
/// to keep the reply's own end, rather than from the right the way
/// every other preview still is. Re-derives the same condition
/// [`tape_running_prompt_preview`] itself uses, rather than thread
/// a flag back out of [`tape_row_content`]'s own tuple, which the
/// tests calling it directly never asked for.
fn tape_row_preview_is_reply_tail(
    row: &Row,
    flat: &BTreeMap<String, NodeMeta>,
    model: &RunModel,
    now: &str,
) -> bool {
    if !matches!(row.kind, RowKind::Prompt | RowKind::Reflector) {
        return false;
    }
    let is_running = matches!(
        row.status.kind,
        StatusKind::Running | StatusKind::LikelyRunning | StatusKind::RunningOrQueued
    );
    if !is_running {
        return false;
    }
    let node = flat.get(&row.path);
    crate::model::prompt_live_figures(node, &row.path, model, now)
        .and_then(|live| live.text_tail)
        .is_some_and(|t| !t.is_empty())
}

/// Whether a row's own `what` ([`tape_row_content`]) is the running
/// or finished agent shape (issue #703's rules 1/2) -- mirrors that
/// function's own dispatch exactly (an ahead/skipped/failed/failed-
/// handled row reads differently, even for an agent), so a front
/// end knows to cut this row's own `what` by dropping whole `·`-
/// separated pieces from the right, never by character the way a
/// prompt row's own reply preview still is.
fn tape_row_what_is_agent_text(
    row: &Row,
    flat: &BTreeMap<String, NodeMeta>,
    plan: &PlanTree,
) -> bool {
    let is_tool_kind = matches!(
        row.kind,
        RowKind::Tool | RowKind::Use | RowKind::Yield | RowKind::Dynamic | RowKind::TryFinally
    );
    if !is_tool_kind {
        return false;
    }
    let pending = row.status.kind == StatusKind::Pending;
    let skipped = matches!(row.status.kind, StatusKind::Skipped);
    if pending
        || skipped
        || row.status.kind == StatusKind::Failed
        || row.status.kind == StatusKind::FailedHandled
    {
        return false;
    }
    is_agent_row(row, flat, plan)
}

/// Builds one row's own `(what, preview, tokens)` (§3.4/§3.5).
/// `queued` is §3.4's " · queued" suffix for a row ahead that is a
/// loop pass waiting on a busy loop's own concurrency.
#[allow(clippy::too_many_arguments)]
fn tape_row_content(
    row: &Row,
    flat: &BTreeMap<String, NodeMeta>,
    plan: &PlanTree,
    model: &RunModel,
    state: Option<&Value>,
    previews_on: bool,
    queued: bool,
    now: &str,
) -> (String, Option<String>, TapeTokens) {
    let node = flat.get(&row.path);
    let pending = row.status.kind == StatusKind::Pending;
    let skipped = matches!(row.status.kind, StatusKind::Skipped);
    let queued_suffix = if queued { " · queued" } else { "" };

    match row.kind {
        RowKind::Prompt | RowKind::Reflector => {
            if pending {
                let preview = previews_on
                    .then(|| plan.prompt_template(&row.path))
                    .flatten()
                    .map(|t| tape_preview_line(&t));
                (
                    format!("prompt{queued_suffix}"),
                    preview,
                    TapeTokens::default(),
                )
            } else if skipped {
                (
                    "skipped · not reached · prompt".to_string(),
                    None,
                    TapeTokens::default(),
                )
            } else {
                let is_running = matches!(
                    row.status.kind,
                    StatusKind::Running | StatusKind::LikelyRunning | StatusKind::RunningOrQueued
                );
                let preview = if previews_on {
                    node.and_then(|n| n.meta.get("prompt_sent"))
                        .and_then(Value::as_str)
                        .map(tape_preview_line)
                } else {
                    None
                }
                // A kept row's own line under it
                // (the prompt's last line sent) is part of what it
                // keeps, not the live-preview feature `previews_on`
                // (off outside `TapeHead::Normal`, and the `p` key)
                // gates for an ordinary row -- the one trace of the
                // prompt sent that survives its node leaving the
                // state must show regardless of either.
                .or_else(|| {
                    node.is_none()
                        .then(|| model.kept_row_text(&row.path))
                        .flatten()
                        .and_then(|k| k.preview_line.clone())
                });
                if is_running {
                    match crate::model::prompt_live_figures(node, &row.path, model, now) {
                        Some(live) => {
                            let what = tape_running_prompt_what(row.duration_s, &live);
                            let tokens = tape_running_prompt_tokens(&live);
                            let preview = if previews_on {
                                tape_running_prompt_preview(&live, node)
                            } else {
                                None
                            };
                            (what, preview, tokens)
                        }
                        // No live figures at all (malformed or
                        // missing `meta.live`, never a crash) -- the
                        // elapsed time alone, the same shape a
                        // non-streaming tool's own running row reads.
                        None => (
                            row.duration_s
                                .map(crate::format::format_duration)
                                .unwrap_or_default(),
                            preview,
                            TapeTokens::default(),
                        ),
                    }
                } else {
                    // Issue #857: a finished prompt whose own node
                    // has since left the state (a `use` child that
                    // declared `outputs:`) still keeps the last counts
                    // osi actually saw, rather than reading as if it had
                    // never run at all; one whose counts were truly never
                    // seen shows —, never a token bar claiming zero.
                    let seen = node
                        .and_then(|n| {
                            let (sent, received) = crate::model::node_tokens_if_reported(n.meta);
                            match (sent, received) {
                                (None, None) => None,
                                (sent, received) => {
                                    Some((sent.unwrap_or(0), received.unwrap_or(0)))
                                }
                            }
                        })
                        .or_else(|| model.last_seen_tokens(&row.path));
                    let Some((sent, received)) = seen else {
                        return ("—".to_string(), preview, TapeTokens::default());
                    };
                    let reply_words = node
                        .filter(|n| !n.value.is_null())
                        .map(|n| crate::summary::json_value_summary(n.value, 24))
                        .filter(|v| !v.is_empty())
                        // A kept row's own reply
                        // first words, read back the same way its
                        // preview line above is.
                        .or_else(|| {
                            node.is_none()
                                .then(|| model.kept_row_text(&row.path))
                                .flatten()
                                .map(|k| k.row_tail.clone())
                                .filter(|v| !v.is_empty())
                        });
                    let what = tape_prompt_what(sent, received, reply_words.as_deref());
                    let tokens = TapeTokens {
                        sent: Some(sent),
                        received: Some(received),
                        ..Default::default()
                    };
                    (what, preview, tokens)
                }
            }
        }
        RowKind::If => {
            let branch = node.and_then(|n| n.branch.clone());
            let condition = tape_condition_text(plan, &row.path);
            let condition_suffix = condition
                .as_deref()
                .map(|c| format!(" · {c}"))
                .unwrap_or_default();
            match branch {
                Some(_) => (condition.unwrap_or_default(), None, TapeTokens::default()),
                None if pending => (format!("if{condition_suffix}"), None, TapeTokens::default()),
                None if skipped => (
                    format!("skipped · not reached · if{condition_suffix}"),
                    None,
                    TapeTokens::default(),
                ),
                None => ("if".to_string(), None, TapeTokens::default()),
            }
        }
        RowKind::Loop => {
            if skipped {
                (
                    "skipped · not reached · loop".to_string(),
                    None,
                    TapeTokens::default(),
                )
            } else if pending {
                let each = tape_loop_each_text(plan, &row.path, flat, state);
                (format!("loop{each}"), None, TapeTokens::default())
            } else if row.loop_progress.and_then(|p| p.total).is_none() {
                // A loop already dispatched (it has a start time,
                // or `pending` above would have caught it) whose own
                // `each` hasn't resolved a pass count yet has no
                // `done`/`total` to show at all -- `? passes · 0
                // wide · 0 done` would read as a real count of zero,
                // not "not known yet" (issue #737).
                // A chain loop's own width is always 1, even before
                // its own total resolves (issue #857).
                let wide = match plan.loop_flow_and_concurrency(&row.path) {
                    Some((Flow::Chain, _)) => Some(1),
                    _ => model.running_or_queued_bound(&row.path),
                };
                let what = match wide {
                    Some(w) => format!("starting · {w} wide"),
                    None => "starting".to_string(),
                };
                (what, None, TapeTokens::default())
            } else {
                let done = row.loop_progress.map(|p| p.done).unwrap_or(0);
                let total = row.loop_progress.and_then(|p| p.total).unwrap_or(0);
                // A `while` loop's own total is its `max_iterations`
                // bound, not a pass count it knows up front (issue
                // #857): it reads as the pass it is on,
                // of up to that bound, never a wide/done count that
                // implies passes beyond the current one are already
                // queued to run. The plan may have no loop entry at
                // all for this path; the node's own `meta.mode` is
                // the fallback.
                let is_each = plan.loop_is_each(&row.path)
                    || flat.get(&row.path).is_some_and(NodeMeta::is_each_loop);
                // A finished `while` loop's own `value.iterations` is
                // the exact pass count it actually ran -- once it has
                // one, the loop reads the same way a finished `each`
                // loop does; "pass N of up to M" is only for a loop
                // still running, whose own next pass is still
                // undecided.
                let finished_while_total = (!is_each)
                    .then(|| node.filter(|n| n.completed_at.is_some()))
                    .flatten()
                    .and_then(|n| n.value.get("iterations"))
                    .and_then(Value::as_u64);
                let what = if is_each || finished_while_total.is_some() {
                    let total = finished_while_total.unwrap_or(total);
                    let passes = crate::format::format_pass_count(total);
                    match model.loop_wide(plan, &row.path, total, is_each) {
                        Some(slots) => format!("{passes} · {slots} wide · {done} done"),
                        None => format!("{passes} · {done} done"),
                    }
                } else {
                    let busy = u64::from(matches!(
                        row.status.kind,
                        StatusKind::Running
                            | StatusKind::LikelyRunning
                            | StatusKind::RunningOrQueued
                    ));
                    let current = (done + busy).clamp(1, total.max(1));
                    format!("pass {current} of up to {total}")
                };
                // The sparkline: one bar per pass index that has a
                // token figure of its own so far, oldest first -- one
                // pass over `flat`, grouped by index, rather than a
                // fresh O(flat.len()) scan per index (issue #678: a
                // 2,000-pass loop must still redraw well under the
                // redraw interval).
                let prefix = format!("{}.iter_", row.path);
                let mut per_pass: std::collections::BTreeMap<u64, (u64, u64)> =
                    std::collections::BTreeMap::new();
                for (path, node) in flat {
                    let Some(rest) = path.strip_prefix(&prefix) else {
                        continue;
                    };
                    let Some(Ok(idx)) = rest.split('.').next().map(str::parse) else {
                        continue;
                    };
                    let (sent, received) = crate::model::node_tokens(node.meta);
                    let entry = per_pass.entry(idx).or_insert((0, 0));
                    entry.0 += sent;
                    entry.1 += received;
                }
                let tokens = TapeTokens {
                    loop_pass_tokens: per_pass
                        .values()
                        .filter(|(s, r)| s + r > 0)
                        .map(|(s, r)| s + r)
                        .collect(),
                    ..Default::default()
                };
                (what, None, tokens)
            }
        }
        RowKind::Tool | RowKind::Use | RowKind::Yield | RowKind::Dynamic | RowKind::TryFinally => {
            // Issue #702's rule 3: any step that has used tokens so
            // far gets the same token column a prompt row already
            // does, an agent session included -- almost always
            // `TapeTokens::default()` for an ordinary tool (its own
            // `tokens_sent`/`tokens_received` are never set at all),
            // computed once here rather than in every branch below.
            let tokens = tape_row_tool_tokens(node, &row.path, model, now);
            if pending {
                // §2.1's Starting state: a tool ahead reads its own
                // static command, when every part of it is a plain
                // literal (issue #678), not just its bare kind --
                // issue #864's own `http` shape reads `tool ·
                // http`, the call (plan-literal only) following it.
                let entry = (row.kind == RowKind::Tool)
                    .then(|| plan.match_path(&row.path))
                    .flatten()
                    .and_then(|m| m.entries.first());
                let what = if entry.is_some_and(|e| e.provider.as_deref() == Some("http")) {
                    let call_suffix = entry
                        .and_then(|e| e.http_call.clone())
                        .map(|c| format!(" · {c}"))
                        .unwrap_or_default();
                    format!("{} · http{call_suffix}{queued_suffix}", row.kind.label())
                } else {
                    match entry.and_then(|e| e.tool_command.clone()) {
                        Some(command) => {
                            format!("{} · {command}{queued_suffix}", row.kind.label())
                        }
                        None => format!("{}{queued_suffix}", row.kind.label()),
                    }
                };
                (what, None, TapeTokens::default())
            } else if skipped {
                (
                    format!("skipped · not reached · {}", row.kind.label()),
                    None,
                    TapeTokens::default(),
                )
            } else if row.status.kind == StatusKind::Failed {
                let error = node.and_then(|n| n.error.clone()).unwrap_or_default();
                let call_status = tape_http_call_status_prefix(row, node, plan);
                (format!("{call_status}✗ {error}"), None, tokens)
            } else if row.status.kind == StatusKind::FailedHandled {
                let error = node.and_then(|n| n.error.clone()).unwrap_or_default();
                let call_status = tape_http_call_status_prefix(row, node, plan);
                let exit = tape_exit_code(&error)
                    .map(|c| format!("exit {c} · "))
                    .unwrap_or_default();
                let mode = tape_on_error_word(plan, &row.path);
                let mode_text = if mode.is_empty() {
                    String::new()
                } else {
                    format!(" · on_error: {mode}")
                };
                (
                    format!("{call_status}{exit}handled{mode_text}"),
                    None,
                    tokens,
                )
            } else if is_agent_row(row, flat, plan) {
                let is_running = matches!(
                    row.status.kind,
                    StatusKind::Running | StatusKind::LikelyRunning | StatusKind::RunningOrQueued
                );
                // Issue #637's own leftover (`stopped · turn
                // 4`) must also show for an interrupted run: once
                // Ctrl-C/SIGTERM lands, the status moves straight to
                // `Cancelled`/`Aborted` with no `completed_at` ever
                // written, but `meta.live` is still the node's last
                // word.
                let has_leftover_live =
                    matches!(row.status.kind, StatusKind::Cancelled | StatusKind::Aborted)
                        && node.is_some_and(|n| n.live.is_some());
                if is_running || has_leftover_live {
                    match node.and_then(|n| n.live.clone()) {
                        Some(live) => (
                            tape_running_agent_what(row.duration_s, &live, is_running, now),
                            None,
                            tokens,
                        ),
                        // Issue #703: before the agent tool's very
                        // first `meta.live` write, the elapsed time
                        // alone -- the same shape a non-streaming
                        // tool's own running row reads.
                        None => (
                            row.duration_s
                                .map(crate::format::format_duration)
                                .unwrap_or_default(),
                            None,
                            tokens,
                        ),
                    }
                } else {
                    let raw = node.map(|n| agent_raw_summary(n.meta)).unwrap_or_default();
                    let value = node.map(|n| n.value).unwrap_or(&Value::Null);
                    (
                        tape_finished_agent_what(row.duration_s, &raw, value),
                        None,
                        tokens,
                    )
                }
            } else {
                let kept = node
                    .is_none()
                    .then(|| model.kept_row_text(&row.path))
                    .flatten();
                let what = if is_http_tool_row(row, node, plan) {
                    tape_http_tool_what(row, node, plan, kept)
                } else {
                    tape_tool_what(row, node, plan, kept)
                };
                (what, None, tokens)
            }
        }
        RowKind::Root
        | RowKind::Pass
        | RowKind::QuickSteps
        | RowKind::Report
        | RowKind::Unknown => (String::new(), None, TapeTokens::default()),
    }
}

/// A step's own full label for the Tape's list (§3.4): an `if`'s own
/// row carries its branch (`gate → then`); everything else keeps
/// `render::Row::label` as-is (already relative to its parent, and
/// a loop pass's own direct child is already named `iter_0 ›
/// draft` by `fold`/`render`, never repeating the loop's own name).
pub(crate) fn tape_row_label(
    row: &Row,
    flat: &BTreeMap<String, NodeMeta>,
    plan: &PlanTree,
) -> String {
    if row.kind == RowKind::If {
        if let Some(branch) = flat.get(&row.path).and_then(|n| n.branch.clone()) {
            return format!("{} → {branch}", row.label);
        }
    }
    // §3.4: "a loop pass's own direct child" (`iter_0 › draft`) and an
    // `if`'s own taken-branch child (`gate › reply`) carry their own
    // parent's name -- generic depth-based folding only joins a
    // container with its *one* child, which a loop pass with more
    // than one body effect (`draft` then `pause`) never is, so this
    // reads the parent straight off the row's own path instead.
    let Some((parent_path, own_name)) = row.path.rsplit_once('.') else {
        return row.label.clone();
    };
    let parent_name = parent_path.rsplit('.').next().unwrap_or(parent_path);
    let is_pass = parent_name.len() > 5
        && parent_name.starts_with("iter_")
        && parent_name[5..].bytes().all(|b| b.is_ascii_digit());
    let parent_is_if = plan
        .match_path(parent_path)
        .and_then(|m| m.entries.first())
        .is_some_and(|entry| matches!(entry.kind, crate::plan::PlanEntryKind::If { .. }));
    // A sequential container (`use`, a chain-flow `dynamic`, a
    // `try`/`finally`) inlines its own children straight onto the
    // rail (`rail::build_level`'s own doc comment) -- its child
    // still carries this same parent breadcrumb everywhere a plain
    // step's own name is shown on its own, the Flow screen's
    // Selected pane and status line included. The document root
    // itself compiles to the very same `Dynamic { flow: Chain }`
    // shape its own top-level block is, so it's excluded here by
    // its own path having no parent of its own -- otherwise every
    // top-level step in every document would read "prime › x".
    let parent_is_sequential_container = parent_path.contains('.')
        && plan
            .match_path(parent_path)
            .and_then(|m| m.entries.first())
            .is_some_and(|entry| {
                matches!(
                    entry.kind,
                    PlanEntryKind::Leaf(LeafEffectKind::Use) | PlanEntryKind::TryFinally
                ) || matches!(&entry.kind, PlanEntryKind::Dynamic { flow: Flow::Chain })
            });
    if is_pass || parent_is_if || parent_is_sequential_container {
        format!("{parent_name} › {own_name}")
    } else {
        row.label.clone()
    }
}

/// Every segment the Tape's own breadcrumb keeps between the
/// document root and `path` (issue #737): a loop pass (`iter_N`), a
/// named loop immediately inside one (`iter_0 › files`, the same
/// join [`tape_row_label`] already makes one level at a time), an
/// `if`'s own taken branch, and a sequential container (`use`, a
/// chain-flow `dynamic`, `try`/`finally`) -- the same set
/// `tape_row_label` already treats as worth naming, generalized to
/// every level rather than only `path`'s own direct parent, so a
/// grandchild of a loop pass (`iter_2 › build › compile`, `compile`
/// two containers under its own pass) still carries it. A tree-flow
/// `dynamic` (the document root included) contributes nothing: it
/// has no identity of its own to tell one run of its children from
/// another's. The final element is always `path`'s own last
/// segment, with the same if-branch arrow `tape_row_label` draws
/// when `path` itself is a taken `if`.
/// A step's own label, `start`'s own line
/// ([`RunModel::start_label`], kept after the node itself leaves
/// the state) winning over `meta.label` on the node still in state
/// -- the two never disagree in practice (the engine writes both
/// from the same rendered text), but the event-sourced reading is
/// the one that survives a `use` child's own node leaving.
fn tape_step_label(model: &RunModel, path: &str, node: Option<&NodeMeta>) -> Option<String> {
    model.start_label(path).map(str::to_string).or_else(|| {
        node.and_then(|n| n.meta.get("label"))
            .and_then(Value::as_str)
            .and_then(crate::names::clean_label)
    })
}

/// A labelled loop's own pass, the loop's `pass`
/// line ([`RunModel::pass_label`], kept after the loop itself
/// leaves the state) winning over the loop node's own `meta.
/// pass_labels` list, the late-attach fallback when osi never saw
/// that pass's own `pass` line at all.
pub(crate) fn tape_pass_label(
    model: &RunModel,
    loop_path: &str,
    iteration: u64,
    loop_node: Option<&NodeMeta>,
) -> Option<String> {
    model
        .pass_label(loop_path, iteration)
        .map(str::to_string)
        .or_else(|| {
            loop_node
                .and_then(|n| n.meta.get("pass_labels"))
                .and_then(Value::as_array)
                .and_then(|labels| labels.get(iteration as usize))
                .and_then(Value::as_str)
                .and_then(crate::names::clean_label)
        })
}

pub(crate) fn tape_breadcrumb_segments(
    path: &str,
    flat: &BTreeMap<String, NodeMeta>,
    plan: &PlanTree,
    model: &RunModel,
) -> Vec<String> {
    let parts: Vec<&str> = path.split('.').collect();
    let mut out = Vec::new();
    let mut cumulative = String::new();
    for (i, seg) in parts.iter().enumerate() {
        if i > 0 {
            cumulative.push('.');
        }
        cumulative.push_str(seg);
        if i == 0 {
            continue;
        }
        let is_last = i == parts.len() - 1;
        if is_last {
            let kind = crate::render::row_kind_for(&cumulative, plan, flat);
            let step_label = tape_step_label(model, &cumulative, flat.get(&cumulative));
            let base_display = if kind == RowKind::If {
                flat.get(&cumulative)
                    .and_then(|n| n.branch.clone())
                    .map(|b| format!("{seg} → {b}"))
                    .unwrap_or_else(|| seg.to_string())
            } else {
                seg.to_string()
            };
            let display = match step_label {
                Some(label) if label != *seg => format!("{base_display} · {label}"),
                _ => base_display,
            };
            out.push(display);
            continue;
        }
        if let Some(iteration) = crate::render::pass_index(seg) {
            let loop_path = parts[..i].join(".");
            let label = tape_pass_label(model, &loop_path, iteration, flat.get(loop_path.as_str()));
            out.push(label.unwrap_or_else(|| seg.to_string()));
            continue;
        }
        let entry_kind = plan
            .match_path(&cumulative)
            .and_then(|m| m.entries.first())
            .map(|e| &e.kind);
        match entry_kind {
            Some(PlanEntryKind::If { .. }) => out.push(seg.to_string()),
            Some(PlanEntryKind::Leaf(LeafEffectKind::Use)) | Some(PlanEntryKind::TryFinally) => {
                out.push(seg.to_string());
            }
            Some(PlanEntryKind::Dynamic { flow: Flow::Chain }) => out.push(seg.to_string()),
            Some(PlanEntryKind::Loop { .. })
                if i > 0 && crate::render::pass_index(parts[i - 1]).is_some() =>
            {
                out.push(seg.to_string());
            }
            _ => {}
        }
    }
    out
}

/// [`tape_breadcrumb_segments`], joined, for a row shown on its own
/// (a finished row, a row ahead, the detail pane's title, the status
/// line).
pub(crate) fn tape_breadcrumb(
    path: &str,
    flat: &BTreeMap<String, NodeMeta>,
    plan: &PlanTree,
    model: &RunModel,
) -> String {
    tape_breadcrumb_segments(path, flat, plan, model).join(" › ")
}

/// [`tape_breadcrumb_segments`] relative to `ancestor` (the tree row
/// `path` hangs under in the Now area) -- every leading segment the
/// two share dropped, so a line nested under `iter_0 › files` reads
/// `iter_2 › build › compile`, never repeating what its own
/// ancestor row already said.
pub(crate) fn tape_breadcrumb_relative(
    path: &str,
    ancestor: Option<&str>,
    flat: &BTreeMap<String, NodeMeta>,
    plan: &PlanTree,
    model: &RunModel,
) -> String {
    let own = tape_breadcrumb_segments(path, flat, plan, model);
    let Some(ancestor) = ancestor else {
        return own.join(" › ");
    };
    let ancestor_segs = tape_breadcrumb_segments(ancestor, flat, plan, model);
    let common = own
        .iter()
        .zip(ancestor_segs.iter())
        .take_while(|(a, b)| a == b)
        .count();
    let start = common.min(own.len().saturating_sub(1));
    own[start..].join(" › ")
}

/// §3.5's unit rule applied to the run's own largest *actual* step
/// so far, for the bold figure, and separately its largest *usual*
/// step, for the bar's own scale.
fn tape_largest_tokens(items: &[TapeItem]) -> Option<u64> {
    items
        .iter()
        .filter_map(|item| match item {
            TapeItem::Row(row) => row.tokens.total(),
            _ => None,
        })
        .max()
}

/// [`TapeSelectedDetail`]: a selected prompt row's own sent/received
/// split and its prompt/reply in full -- `Default` (every field
/// `None`) for any other kind, which still carries the row's own
/// finish instant.
fn build_tape_selected_detail(
    row: &Row,
    flat: &BTreeMap<String, NodeMeta>,
    model: &RunModel,
    now: &str,
    plan: &PlanTree,
) -> TapeSelectedDetail {
    let node = flat.get(&row.path);
    // A kept row (its own node already gone from state, issue #857)
    // has no `completed_at` of its own left to read here -- the same
    // durable per-step record the full-screen step already falls
    // back to for it.
    let finished_ts = node.and_then(|n| n.completed_at.clone()).or_else(|| {
        node.is_none()
            .then(|| model.last_step_interval(&row.path))
            .flatten()
            .map(|iv| iv.end_ts.clone())
    });
    let description = plan.description(&row.path);
    if !matches!(row.kind, RowKind::Prompt | RowKind::Reflector) {
        // Issue #702: a running agent session's own `meta.live`
        // tokens show here the same way a finished step's exact
        // pair already does, fixing the detail pane's own "Share 0%
        // of this run so far" while the step is still running.
        let figures = crate::model::step_tokens_so_far(node, &row.path, model, now);
        let has_tokens = figures.total().is_some_and(|t| t > 0);
        // A figure neither live source has ever reported (Claude
        // Code's own `tokens_received: null` mid-turn) stays `None`
        // here too, drawn as `—` rather than a false `0` -- only the
        // whole line hides when nothing at all is known yet.
        return TapeSelectedDetail {
            finished_ts,
            tokens_sent: has_tokens.then_some(figures.tokens_sent).flatten(),
            tokens_received: has_tokens.then_some(figures.tokens_received).flatten(),
            tokens_cached_in: has_tokens.then_some(figures.tokens_cached_in).flatten(),
            description,
            ..Default::default()
        };
    }
    let is_running = matches!(
        row.status.kind,
        StatusKind::Running | StatusKind::LikelyRunning | StatusKind::RunningOrQueued
    );
    // A running prompt's own `tokens_sent`/`tokens_received` are
    // always `null` (DESIGN.md), so `node_tokens` would otherwise
    // report a bogus `0`/`0` here -- `None` instead, so the Tokens
    // line simply doesn't draw until the row actually finishes; the
    // Live block below is what a running prompt's detail pane shows
    // instead.
    let (sent, received, cached_in) = if is_running {
        (None, None, None)
    } else if let Some(n) = node {
        // Issue #872: a prompt's own adapter can finish without
        // ever writing its token counts at all -- `None` here, same
        // as the kept branch below, rather than a false `0`.
        let (sent, received) = crate::model::node_tokens_if_reported(n.meta);
        let cached_in = crate::model::node_cached_tokens(n.meta).0;
        (sent, received, cached_in)
    } else {
        // A kept row's own tokens come from the same durable record
        // its end time already falls back to above (issue #857) --
        // `None` (never a false `0`) when nothing was ever recorded
        // for it either.
        match model.last_seen_tokens(&row.path) {
            Some((sent, received)) => (Some(sent), Some(received), None),
            None => (None, None, None),
        }
    };
    let live = is_running
        .then(|| crate::model::prompt_live_figures(node, &row.path, model, now))
        .flatten()
        .map(Box::new);
    let prompt_sent = node
        .and_then(|n| n.meta.get("prompt_sent"))
        .and_then(Value::as_str)
        .map(str::to_string);
    let reply = node
        .map(|n| crate::render::display_value(n.value))
        .filter(|v| !v.is_empty());
    // A kept row (its own node already gone from
    // state) has neither a `prompt_sent` nor a `reply` left to read
    // off `node` above -- its pane instead shows the opening and
    // closing halves recorded at the one moment it was kept.
    let kept_text = node
        .is_none()
        .then(|| model.kept_row_text(&row.path))
        .flatten();
    let (prompt_sent, prompt_sent_closing) =
        match (prompt_sent, kept_text.and_then(|k| k.prompt_sent.as_ref())) {
            (Some(sent), _) => (Some(sent), None),
            (None, Some(halves)) => (Some(halves.opening.clone()), halves.closing.clone()),
            (None, None) => (None, None),
        };
    let (reply, reply_closing) = match (reply, kept_text.and_then(|k| k.reply.as_ref())) {
        (Some(reply), _) => (Some(reply), None),
        (None, Some(halves)) => (Some(halves.opening.clone()), halves.closing.clone()),
        (None, None) => (None, None),
    };
    TapeSelectedDetail {
        finished_ts,
        tokens_sent: sent,
        tokens_received: received,
        tokens_cached_in: cached_in,
        prompt_sent,
        prompt_sent_closing,
        prompt_sent_tokens: sent,
        live,
        reply,
        reply_closing,
        reply_tokens: received,
        description,
        // A row with no node yet (events-only,
        // before state ever attaches) must never read as kept --
        // only one a kept-text snapshot actually exists for ever
        // finished and then lost its node.
        kept: node.is_none() && kept_text.is_some(),
    }
}

/// A named loop's own "N-pass loop · M wide" (issue #678's Starting
/// Shape line and Failed Not-Reached list) -- `None` when its own
/// pass count doesn't resolve yet (neither a state node nor a static
/// `each.in` against `state`).
fn tape_loop_shape_text(
    path: &str,
    plan: &PlanTree,
    flat: &BTreeMap<String, NodeMeta>,
    state: Option<&Value>,
) -> Option<String> {
    let total = flat
        .get(path)
        .and_then(|n| n.progress_total)
        .or_else(|| state.and_then(|root| plan.resolve_each_len(path, root)))?;
    // Issue #857: a chain loop's own width is always 1.
    let wide = match plan.loop_flow_and_concurrency(path) {
        Some((Flow::Chain, _)) => 1,
        Some((Flow::Tree, max_concurrency)) => max_concurrency.map(u64::from).unwrap_or(total),
        None => total,
    };
    Some(format!("{total}-pass loop · {wide} wide"))
}

/// [`TapeStartingDetail`] (issue #678's §2.1 Starting state): Plan's
/// own effect/prompt/tool counts come from `plan.countable_paths()`,
/// each path's own pass count resolved the same way `effects_planned`
/// is (`render::leaf_pass_count`) -- the loop whose `each.in` is
/// already known from `state`'s own input, before any event at all.
fn build_tape_starting_detail(
    rows: &[Row],
    flat: &BTreeMap<String, NodeMeta>,
    plan: &PlanTree,
    header: &crate::render::Header,
    state: Option<&Value>,
) -> TapeStartingDetail {
    let mut total = 0u64;
    let mut prompts = 0u64;
    let mut tools = 0u64;
    let mut decisions = 0u64;
    let mut loop_texts = Vec::new();
    // Deduplicated the same way `render::build_header`'s own
    // `effects_planned` is -- `countable_paths()` can repeat an
    // entry (a chain op reached more than one way).
    let countable_paths: std::collections::BTreeSet<&String> =
        plan.countable_paths().iter().collect();
    for path in countable_paths {
        let (passes, _) = crate::render::leaf_pass_count(path, plan, flat, state);
        total = total.saturating_add(passes);
        // `match_path` only ever resolves a concrete `iter_N` segment
        // (DESIGN.md §5's path-display ask renders the *template*
        // path's own placeholder as the literal text `"iter_*"`,
        // which is never a real pass index) -- `"iter_0"` stands in
        // for it here since the entries at any one pass index are the
        // same ones at every other.
        let concrete_path = path.replace("iter_*", "iter_0");
        let Some(entry) = plan
            .match_path(&concrete_path)
            .and_then(|m| m.entries.first())
        else {
            continue;
        };
        match &entry.kind {
            PlanEntryKind::Leaf(LeafEffectKind::Prompt | LeafEffectKind::Reflector) => {
                prompts += passes;
            }
            PlanEntryKind::Leaf(
                LeafEffectKind::Tool | LeafEffectKind::Use | LeafEffectKind::Yield,
            ) => {
                tools += passes;
            }
            PlanEntryKind::If { named: true, .. } => decisions += 1,
            PlanEntryKind::Loop { named: true, .. } => {
                if let Some(text) = tape_loop_shape_text(path, plan, flat, state) {
                    loop_texts.push(text);
                }
            }
            _ => {}
        }
    }
    let plan_text = format!("{total} effects · {prompts} prompts · {tools} tools");
    let mut shape_parts = Vec::new();
    if decisions > 0 {
        let word = if decisions == 1 {
            "decision"
        } else {
            "decisions"
        };
        shape_parts.push(format!("{decisions} {word}"));
    }
    shape_parts.extend(loop_texts);
    let shape_text = shape_parts.join(" · ");

    let first_path = plan.leaf_paths().first();
    let first_entry = first_path
        .and_then(|p| plan.match_path(p))
        .and_then(|m| m.entries.first());
    let first_step_label = first_path
        .and_then(|p| rows.iter().find(|r| &r.path == p))
        .map(|r| tape_row_label(r, flat, plan))
        .or_else(|| first_path.map(|p| p.rsplit('.').next().unwrap_or(p).to_string()))
        .unwrap_or_default();
    // A step's own explicit `model:`/`adapter:` wins; failing that,
    // the run's own effective default (issue #678's Starting state:
    // known from config before any event, the same `runtime.
    // effective_settings` a real engine's own live state already
    // carries for exactly this reason).
    let effective_model = state
        .and_then(|s| s.pointer("/runtime/effective_settings/model"))
        .and_then(Value::as_str);
    let first_step_type = match first_entry {
        Some(entry) => {
            let kind_label = RowKind::from_plan_entry(&entry.kind).label();
            match entry
                .model
                .as_deref()
                .or(entry.provider.as_deref())
                .or(effective_model)
            {
                Some(m) => format!("{kind_label} · {m}"),
                None => kind_label.to_string(),
            }
        }
        None => String::new(),
    };
    let first_step_usual = first_path.and_then(|p| tape_row_usual_tokens(p, plan, header));

    TapeStartingDetail {
        engine: header.engine.clone(),
        plan_text,
        shape_text,
        usual_total_tokens: header.history_usual_total_tokens,
        usual_total_s: header.history_usual_total_s,
        usual_count: header.history_same_hash_count,
        eta_ts: header.history_eta_ts.clone(),
        first_step_label,
        first_step_type,
        first_step_usual,
    }
}

/// [`TapeEndedDetail`] (issue #678's §2.1 Ended state).
fn build_tape_ended_detail(
    ok: bool,
    handled_failure: Option<(String, String)>,
    items: &[TapeItem],
    rows: &[Row],
    flat: &BTreeMap<String, NodeMeta>,
    plan: &PlanTree,
    header: &crate::render::Header,
) -> TapeEndedDetail {
    let usual_total_tokens = header.history_usual_total_tokens;
    let total_tokens = header.tokens_sent + header.tokens_received;
    let usual_dev_pct = usual_total_tokens
        .filter(|&u| u > 0)
        .map(|u| ((total_tokens as f64 - u as f64) / u as f64) * 100.0);
    let decision_text = rows
        .iter()
        .find(|r| r.kind == RowKind::If)
        .filter(|r| flat.get(&r.path).is_some_and(|n| n.branch.is_some()))
        .map(|r| tape_row_label(r, flat, plan));
    let largest = items.iter().find_map(|item| match item {
        TapeItem::Row(row) if row.tokens.is_largest => {
            Some((row.label.clone(), row.tokens.total().unwrap_or(0)))
        }
        _ => None,
    });
    let handled_count = rows
        .iter()
        .filter(|r| r.status.kind == StatusKind::FailedHandled)
        .count();
    let handled_failure_detail = handled_failure.and_then(|(label, error)| {
        let row = rows.iter().find(|r| r.label == label)?;
        let node = flat.get(&row.path);
        let provider = node
            .and_then(|n| n.meta.get("provider"))
            .and_then(Value::as_str)
            .unwrap_or("tool");
        let command = tape_tool_what(row, node, plan, None);
        let what = format!(
            "{} · {provider} · {}",
            row.kind.label(),
            command
                .rsplit_once("· ")
                .map(|(_, c)| c.trim())
                .unwrap_or(&command)
        );
        let exit = tape_exit_code(&error)
            .map(|c| format!("exit {c} · "))
            .unwrap_or_default();
        let mode = tape_on_error_word(plan, &row.path);
        let mode_text = if mode.is_empty() {
            String::new()
        } else {
            format!("on_error: {mode} · ")
        };
        Some(TapeHandledFailureDetail {
            label,
            what,
            exit_on_error: format!("{exit}{mode_text}the run went on"),
            error,
        })
    });
    let summary = rows
        .iter()
        .rev()
        .find(|r| r.status.kind == StatusKind::Done)
        .and_then(|r| flat.get(&r.path))
        .map(|n| crate::render::display_value(n.value))
        .filter(|v| !v.is_empty());

    TapeEndedDetail {
        ok,
        duration_s: header.elapsed_s,
        start_ts: header.run_start_ts.clone(),
        end_ts: header.run_end_ts.clone(),
        tokens_sent: header.tokens_sent,
        tokens_received: header.tokens_received,
        usual_total_tokens,
        usual_dev_pct,
        usual_total_s: header.history_usual_total_s,
        effects_done: header.effects_done,
        effects_planned: header.effects_planned,
        handled_count,
        decision_text,
        largest_label: largest.as_ref().map(|(l, _)| l.clone()),
        largest_tokens: largest.map(|(_, t)| t),
        handled_failure: handled_failure_detail,
        summary,
    }
}

/// [`TapeFailedDetail`] (issue #678's §2.1 Failed state).
fn build_tape_failed_detail(
    error: String,
    failing_path: Option<&str>,
    rows: &[Row],
    flat: &BTreeMap<String, NodeMeta>,
    plan: &PlanTree,
    header: &crate::render::Header,
    state: Option<&Value>,
) -> TapeFailedDetail {
    let failing_row = failing_path.and_then(|p| rows.iter().find(|r| r.path == p));
    let failing_label = failing_row
        .map(|r| tape_row_label(r, flat, plan))
        .unwrap_or_default();
    let provider = failing_row
        .and_then(|r| flat.get(&r.path))
        .and_then(|n| n.meta.get("provider"))
        .and_then(Value::as_str);
    let failing_type = match (failing_row.map(|r| r.kind), provider) {
        (Some(kind), Some(p)) => format!("{} · {p}", kind.label()),
        (Some(kind), None) => kind.label().to_string(),
        _ => String::new(),
    };
    // The last step that actually finished before the failure (issue
    // #678's Failed detail: `kind`'s own tokens and usual, not the
    // whole run's -- comparing a run cut short after one step against
    // the *whole run's* usual total would always read wildly low).
    let last_done = rows.iter().rfind(|r| r.status.kind == StatusKind::Done);
    let (tokens_sent, tokens_received) = last_done
        .and_then(|r| flat.get(&r.path))
        .map(|n| crate::model::node_tokens(n.meta))
        .unwrap_or((0, 0));
    let usual_tokens = last_done.and_then(|r| tape_row_usual_tokens(&r.path, plan, header));
    let usual_dev_pct = usual_tokens.filter(|&u| u > 0).map(|u| {
        let total = (tokens_sent + tokens_received) as f64;
        ((total - u as f64) / u as f64) * 100.0
    });

    let mut not_reached = Vec::new();
    for row in rows.iter().filter(|r| {
        r.depth == 1 && matches!(r.status.kind, StatusKind::Pending | StatusKind::Skipped)
    }) {
        let label = tape_row_label(row, flat, plan);
        let text = match row.kind {
            RowKind::If => {
                let has_else = plan
                    .match_path(&row.path)
                    .and_then(|m| m.entries.first())
                    .is_some_and(|e| matches!(&e.kind, PlanEntryKind::If { else_paths, .. } if !else_paths.is_empty()));
                if has_else {
                    format!("{label} → then or else")
                } else {
                    format!("{label} → then")
                }
            }
            RowKind::Loop => {
                let total = flat
                    .get(&row.path)
                    .and_then(|n| n.progress_total)
                    .or_else(|| state.and_then(|root| plan.resolve_each_len(&row.path, root)));
                match total {
                    Some(total) => {
                        format!("{label} \u{b7} {}", crate::format::format_pass_count(total))
                    }
                    None => label,
                }
            }
            _ => label,
        };
        not_reached.push(text);
    }

    TapeFailedDetail {
        duration_s: header.elapsed_s,
        start_ts: header.run_start_ts.clone(),
        failing_label,
        failing_type,
        tokens_sent,
        tokens_received,
        usual_tokens,
        usual_dev_pct,
        error,
        not_reached,
    }
}

#[allow(clippy::too_many_arguments)]
/// The Starting/Normal/Ended/Failed head rule (`design/tui-design.md`
/// §2.1): shared chrome, read the same way by every screen's own
/// status line (`tui::draw_tape_status_line` and the Flow's/Signal's
/// own counterparts), not only the Tape's own head rule.
pub(crate) fn build_run_head(
    run_start: Option<&str>,
    header: &Header,
    rows: &[Row],
    flat: &BTreeMap<String, NodeMeta>,
) -> TapeHead {
    if run_start.is_none() {
        return TapeHead::Starting;
    }
    match header.status {
        RunStatus::Running => TapeHead::Normal,
        RunStatus::Failed => {
            // The deepest failed leaf, not the root (`prime`
            // itself reads `Failed` too, by the same chain-
            // failure propagation, but is never the row whose own
            // error this head or the detail pane want).
            let failing = rows
                .iter()
                .find(|r| r.kind.is_leaf() && r.status.kind == StatusKind::Failed)
                .or_else(|| rows.iter().find(|r| r.status.kind == StatusKind::Failed));
            let error = failing
                .and_then(|r| flat.get(&r.path))
                .and_then(|n| n.error.clone())
                .unwrap_or_default();
            TapeHead::Failed {
                error,
                failing_path: failing.map(|r| r.path.clone()),
            }
        }
        _ => {
            let handled = rows
                .iter()
                .find(|r| r.status.kind == StatusKind::FailedHandled)
                .map(|r| {
                    let error = flat
                        .get(&r.path)
                        .and_then(|n| n.error.clone())
                        .unwrap_or_default();
                    (r.label.clone(), error)
                });
            TapeHead::Ended {
                ok: matches!(header.status, RunStatus::Ok),
                duration_s: header.elapsed_s,
                handled_failure: handled,
            }
        }
    }
}

/// A loop row the status inference (`infer_absent`'s own chain/tree
/// heuristics) has already called `LikelyRunning`/`RunningOrQueued`
/// -- the next thing a running chain or a running tree container
/// will probably reach -- but that has no node of its own yet, so
/// nothing about it (its pass count, its width, even that it has
/// truly begun) is actually known. The Tape must still read it as a
/// row ahead (issue #737): a real start time, once the loop actually
/// writes its own node, is what moves it into the running rows.
fn tape_loop_not_yet_started(row: &Row, flat: &BTreeMap<String, NodeMeta>) -> bool {
    row.kind == RowKind::Loop
        && matches!(
            row.status.kind,
            StatusKind::LikelyRunning | StatusKind::RunningOrQueued
        )
        && flat
            .get(&row.path)
            .and_then(|n| n.created_at.as_deref())
            .is_none()
}

/// A loop's own real busy/done passes (issue #737): `meta["progress"]`
/// (`core/loop.py`'s tree flow) is mutated the instant a pass
/// finishes but deliberately not published until the next branch's
/// own publish, or the final merge for the last one -- so `osi`'s own
/// `--events`-driven live state can read a stale `done` for one or
/// more publish cycles after a pass actually finished. Counted here
/// instead straight from every row under each of this loop's own
/// passes (grouped by pass index, at any depth -- a nested loop's
/// own passes count once each toward their enclosing loop, never
/// once per leaf under them), leaf or container alike: a pass is
/// busy with any row still running under it (a container with no
/// leaf of its own yet included -- an `if` deciding its branch, a
/// nested loop before its own first pass has dispatched), done once
/// every row under it has finished one way or another and none is
/// still pending -- `(done, busy)`, busy never a count of steps. A
/// pass whose only child is a container that finished without ever
/// starting a leaf of its own (an `if` that took neither branch)
/// still counts as done this way, since the container's own row is
/// counted too, not only leaves.
fn tape_loop_pass_counts(rows: &[Row], loop_path: &str) -> (u64, u64) {
    let prefix = format!("{loop_path}.iter_");
    // (any_running, all_terminal) per pass index.
    let mut per_pass: BTreeMap<u64, (bool, bool)> = BTreeMap::new();
    for r in rows {
        if matches!(
            r.kind,
            RowKind::Pass
                | RowKind::Root
                | RowKind::QuickSteps
                | RowKind::Report
                | RowKind::Unknown
        ) {
            continue;
        }
        let Some(rest) = r.path.strip_prefix(prefix.as_str()) else {
            continue;
        };
        let Some(idx) = rest.split('.').next().and_then(|s| s.parse::<u64>().ok()) else {
            continue;
        };
        let entry = per_pass.entry(idx).or_insert((false, true));
        match r.status.kind {
            StatusKind::Running | StatusKind::LikelyRunning | StatusKind::RunningOrQueued => {
                entry.0 = true;
            }
            StatusKind::Done | StatusKind::FailedHandled | StatusKind::Failed => {}
            _ => entry.1 = false,
        }
    }
    let mut done = 0u64;
    let mut busy = 0u64;
    for (running, terminal) in per_pass.values() {
        if *running {
            busy += 1;
        } else if *terminal {
            done += 1;
        }
    }
    (done, busy)
}

/// Issue #864: the running pass `path` hangs under, directly inside
/// `loop_path` (`prime.rounds.items` + `prime.rounds.items.iter_3.
/// roof.ask` -> `prime.rounds.items.iter_3`) -- the same path an
/// unnamed report made in that pass's own body is seen at
/// (`docs/orchestration-reference.md`'s report path fallback), so
/// [`crate::model::RunModel::latest_report_under`] finds it keyed
/// exactly this way. Falls back to `loop_path` itself when `path`
/// isn't actually nested under it at all (never happens for a real
/// `tree_parent` match, kept only so this never panics on a bad
/// caller).
fn tape_report_container(path: &str, loop_path: &str) -> String {
    let prefix = format!("{loop_path}.");
    match path.strip_prefix(&prefix) {
        Some(rest) => format!("{loop_path}.{}", rest.split('.').next().unwrap_or(rest)),
        None => loop_path.to_string(),
    }
}

/// The Now area's own tree (issue #737): every running leaf and
/// every running loop, grouped under
/// its own nearest running Loop ancestor (`None` for a top-level
/// one), each group in start order, each loop followed immediately
/// by its own children, indented one level deeper. A plain container
/// (`dynamic`, `use`, `try`/`finally`, a loop pass) is never a line
/// of its own here -- it has no counts or sparkline worth a row, so
/// it contributes at most a breadcrumb segment
/// ([`tape_breadcrumb_relative`]) to whichever running leaf or loop
/// actually sits where it would have.
#[allow(clippy::too_many_arguments)]
fn build_tape_now_tree(
    bucket2: &[&Row],
    running_loops: &[&Row],
    running_use_children: &[&Row],
    rows: &[Row],
    flat: &BTreeMap<String, NodeMeta>,
    plan: &PlanTree,
    model: &RunModel,
    state: Option<&Value>,
    previews_on: bool,
    header: &Header,
    now: &str,
    elapsed_offset: &dyn Fn(&str) -> Option<f64>,
) -> (Vec<TapeItem>, u64) {
    let mut nodes: Vec<&Row> = Vec::with_capacity(bucket2.len() + running_loops.len());
    nodes.extend(bucket2.iter().copied());
    nodes.extend(running_loops.iter().copied());

    // The nearest running Loop ancestor of `path` -- the longest
    // loop path that is a strict prefix of it, `None` for a
    // top-level node (no running loop encloses it at all).
    let tree_parent = |path: &str| -> Option<&str> {
        running_loops
            .iter()
            .filter(|l| path.starts_with(&format!("{}.", l.path)))
            .max_by_key(|l| l.path.len())
            .map(|l| l.path.as_str())
    };
    let start_key = |row: &Row| -> (f64, String) {
        let ts = flat
            .get(&row.path)
            .and_then(|n| n.created_at.as_deref())
            .and_then(elapsed_offset)
            .unwrap_or(f64::INFINITY);
        (ts, row.path.clone())
    };

    let mut children: BTreeMap<Option<String>, Vec<&Row>> = BTreeMap::new();
    for row in &nodes {
        children
            .entry(tree_parent(&row.path).map(str::to_string))
            .or_default()
            .push(row);
    }
    for siblings in children.values_mut() {
        siblings.sort_by(|a, b| start_key(a).partial_cmp(&start_key(b)).unwrap());
    }

    fn walk<'a>(
        parent: &Option<String>,
        depth: usize,
        children: &BTreeMap<Option<String>, Vec<&'a Row>>,
        out: &mut Vec<(usize, &'a Row)>,
    ) {
        if let Some(kids) = children.get(parent) {
            for row in kids {
                out.push((depth, row));
                walk(&Some(row.path.clone()), depth + 1, children, out);
            }
        }
    }
    let mut ordered: Vec<(usize, &Row)> = Vec::new();
    walk(&None, 0, &children, &mut ordered);

    // The nearest running `use` child ancestor of `path` with no
    // running loop between it and `path` -- the use-child analogue
    // of `tree_parent`'s own loop-pass container, for a row with no
    // loop ancestor at all to caption it (issue #864: a top-level
    // `use` child's own latest report, the same as a loop pass's).
    let nearest_running_use_child = |path: &str| -> Option<&str> {
        running_use_children
            .iter()
            .filter(|u| path.starts_with(&format!("{}.", u.path)))
            .max_by_key(|u| u.path.len())
            .map(|u| u.path.as_str())
    };

    let mut items = Vec::with_capacity(ordered.len());
    let mut usual_so_far = 0u64;
    let mut last_report_container: Option<String> = None;
    for (depth, row) in ordered {
        let ancestor = tree_parent(&row.path);
        match ancestor {
            Some(loop_path) => {
                let container = tape_report_container(&row.path, loop_path);
                if last_report_container.as_deref() != Some(container.as_str()) {
                    if let Some(report) = model.latest_report_under(&container) {
                        items.push(TapeItem::Caption {
                            message: report.message.clone(),
                            level: report.level,
                            indent: depth,
                        });
                    }
                    last_report_container = Some(container);
                }
            }
            None => {
                if let Some(use_path) = nearest_running_use_child(&row.path) {
                    if last_report_container.as_deref() != Some(use_path) {
                        if let Some(report) = model.latest_report_under(use_path) {
                            items.push(TapeItem::Caption {
                                message: report.message.clone(),
                                level: report.level,
                                indent: depth,
                            });
                        }
                        last_report_container = Some(use_path.to_string());
                    }
                } else {
                    last_report_container = None;
                }
            }
        }
        let label = tape_breadcrumb_relative(&row.path, ancestor, flat, plan, model);
        let ts = flat
            .get(&row.path)
            .and_then(|n| n.created_at.clone())
            .or_else(|| model.event_started_at(&row.path).map(str::to_string));
        let (what, preview, mut tokens) =
            tape_row_content(row, flat, plan, model, state, previews_on, false, now);
        let what = if row.kind == RowKind::Loop
            && !matches!(
                row.status.kind,
                StatusKind::Done | StatusKind::FailedHandled
            ) {
            let total = row.loop_progress.and_then(|p| p.total);
            let (done, busy) = tape_loop_pass_counts(rows, &row.path);
            // A `while` loop's own total is its `max_iterations`
            // bound (issue #857): no "N Passes
            // Queued" for passes it may never even reach. The plan
            // may have no loop entry at all for this path; the
            // node's own `meta.mode` is the fallback.
            if plan.loop_is_each(&row.path)
                || flat.get(&row.path).is_some_and(NodeMeta::is_each_loop)
            {
                let slots = model.running_or_queued_bound(&row.path).unwrap_or(busy);
                let mut text = format!("{busy} of {slots} Slots Busy");
                if let Some(total) = total {
                    let queued = total.saturating_sub(done).saturating_sub(busy);
                    if queued > 0 {
                        let word = if queued == 1 { "Pass" } else { "Passes" };
                        text.push_str(&format!(" · {queued} {word} Queued"));
                    }
                }
                text
            } else {
                let current = (done + busy).clamp(1, total.unwrap_or(1).max(1));
                match total {
                    Some(total) => format!("pass {current} of up to {total}"),
                    None => format!("pass {current}"),
                }
            }
        } else {
            what
        };
        tokens.usual = tape_row_usual_tokens(&row.path, plan, header);
        usual_so_far += tokens.usual.unwrap_or(0);
        items.push(TapeItem::Row(TapeRow {
            path: row.path.clone(),
            label,
            kind: row.kind,
            status: row.status.clone(),
            ts,
            what,
            what_is_agent_text: tape_row_what_is_agent_text(row, flat, plan),
            preview,
            preview_is_reply_tail: tape_row_preview_is_reply_tail(row, flat, model, now),
            bold: true,
            indent: depth,
            tokens,
            folded_labels: Vec::new(),
        }));
    }
    (items, usual_so_far)
}

/// How many real leaf steps a [`RowKind::QuickSteps`] row's own
/// label ("N quick steps") stands for.
fn quick_steps_count(row: &Row) -> usize {
    row.label
        .split_once(' ')
        .and_then(|(n, _)| n.parse().ok())
        .unwrap_or(0)
}

/// The real leaf rows a [`RowKind::QuickSteps`] row folds together,
/// in their own original order -- reconstructed from `unfolded_rows`
/// (the pre-fold list [`crate::fold::merge_quick_steps`] itself
/// grouped them from), since the folded row keeps only its first
/// member's own path and the group's own size.
fn quick_steps_members<'a>(row: &Row, unfolded_rows: &'a [Row]) -> &'a [Row] {
    let count = quick_steps_count(row);
    let Some(start) = unfolded_rows.iter().position(|r| r.path == row.path) else {
        return &[];
    };
    let end = (start + count).min(unfolded_rows.len());
    &unfolded_rows[start..end]
}

/// A [`RowKind::QuickSteps`] row's own breadcrumb: its parent's,
/// then the fold's own label (`wrapup › 2 quick steps`) -- never
/// `row.path`'s own last segment (the first folded member's own
/// name), which would read as though only that one member existed.
fn quick_steps_label(
    row: &Row,
    flat: &BTreeMap<String, NodeMeta>,
    plan: &PlanTree,
    model: &RunModel,
) -> String {
    match row.path.rsplit_once('.') {
        Some((parent, _)) => {
            let parent_crumb = tape_breadcrumb(parent, flat, plan, model);
            if parent_crumb.is_empty() {
                row.label.clone()
            } else {
                format!("{parent_crumb} › {}", row.label)
            }
        }
        None => row.label.clone(),
    }
}

/// A [`RowKind::QuickSteps`] row's own `what` text: the group's
/// total duration, then its members' own names, so a step known
/// only from `--events` still says which steps it actually was --
/// cut with `⋯`, never silently, once the names alone would run
/// past a reasonable budget.
const QUICK_STEPS_NAMES_CHARS: usize = 40;

fn quick_steps_what(row: &Row, members: &[Row]) -> String {
    let duration = crate::format::format_duration(row.duration_s.unwrap_or(0.0));
    let names = members
        .iter()
        .map(|r| r.label.as_str())
        .collect::<Vec<_>>()
        .join(" · ");
    let count = names.chars().count();
    let names = if count <= QUICK_STEPS_NAMES_CHARS {
        names
    } else {
        format!(
            "{}⋯",
            names
                .chars()
                .take(QUICK_STEPS_NAMES_CHARS.saturating_sub(1))
                .collect::<String>()
        )
    };
    format!("{duration} · {names}")
}

#[allow(clippy::too_many_arguments)]
pub fn build_tape(
    rows: &[Row],
    // Issue #704 rule 4: `[`/`]` steps to any effect in plan order,
    // folded or not (`App::fullscreen_step`'s own candidates are
    // `App::flow_rows`, always unfolded) -- a row folding away (a
    // quick-steps summary swallowing it) must not make the Tape's
    // own full-screen view go blank once the selection lands there,
    // so every `selected_*` field below falls back to this list when
    // `rows` itself (folded, what the visible list actually draws)
    // doesn't have the row.
    unfolded_rows: &[Row],
    header: &crate::render::Header,
    flat: &BTreeMap<String, NodeMeta>,
    plan: &PlanTree,
    model: &RunModel,
    state: Option<&Value>,
    selected_path: Option<&str>,
    previews_on: bool,
    now: &str,
) -> TapeScreen {
    // `■ Run Started` is selected under the root's own path (issue
    // #908) and has a pane of its own -- the root never becomes a
    // focused step.
    let selected_path = selected_path.filter(|p| *p != "prime");
    let find_selected_row = |p: &str| {
        rows.iter()
            .find(|r| r.path == p)
            .or_else(|| unfolded_rows.iter().find(|r| r.path == p))
    };
    let run_start = header.run_start_ts.as_deref();
    let elapsed_offset = |ts: &str| run_start.and_then(|s| duration_seconds(s, ts));

    // Each synthetic row lands right after its own loop's last real
    // row in `rows`'s own already-correct DFS order (`walk_rows`'s
    // own, same order bucket1's "ended" sort relies on), not simply
    // appended after every real row regardless of path -- otherwise
    // an un-dispatched pass would read after `flaky`/`summary`
    // instead of where its own loop actually sits.
    let extra_rows = crate::render::missing_loop_pass_rows(rows, flat, plan, state);
    let mut all_rows: Vec<&Row> = rows.iter().collect();
    for (loop_path, extra) in &extra_rows {
        let insert_at = all_rows
            .iter()
            .rposition(|r| r.path.starts_with(&format!("{loop_path}.")))
            .map_or(all_rows.len(), |i| i + 1);
        all_rows.insert(insert_at, extra);
    }

    let mut bucket1: Vec<&Row> = Vec::new();
    let mut bucket2: Vec<&Row> = Vec::new();
    let mut bucket3: Vec<&Row> = Vec::new();
    // A running `use` child superseded by a started descendant
    // (never a row of its own, same as `is_superseded_container`
    // below) -- kept so the Now tree can still caption it the same
    // way it captions a running loop pass, even though it has no
    // row of its own to carry that caption.
    let mut running_use_children: Vec<&Row> = Vec::new();
    // Every loop currently running, in no particular order yet (the
    // Now area's own tree, built below, orders and indents them) --
    // issue #737 moved a running loop out of `bucket1` entirely: it
    // is a line in the tree, never also a row above the band.
    let mut running_loops: Vec<&Row> = Vec::new();
    // Whether some OTHER row under `path` has already begun (running,
    // finished, or failed) -- a plain container (`dynamic`, `use`,
    // `try`/`finally`; a loop is handled separately, always its own
    // tree row) with one of these underneath it is superseded by
    // that descendant and never a row of its own, above the band or
    // in the tree (issue #737: the earlier bug this generalizes,
    // "a running dynamic sorts in among the finished rows").
    let has_started_descendant = |path: &str| -> bool {
        let prefix = format!("{path}.");
        all_rows.iter().any(|r| {
            r.path.starts_with(prefix.as_str())
                && !matches!(r.status.kind, StatusKind::Pending | StatusKind::Skipped)
        })
    };
    for row in &all_rows {
        let row = *row;
        // `RowKind::Pass` is a loop pass's own container row (`fold`'s
        // "pass N of 3"), not a step of its own -- the Tape already
        // shows that pass's children with their own `iter_N › ...`
        // breadcrumb (`tape_row_label`), so keeping the container too
        // would draw the same pass twice. `Report`/`Unknown` carry no
        // row text of their own either (§3.4 has no anatomy for
        // them). A `RowKind::QuickSteps` row does: it gets its own
        // row below, built from the real steps it folds together
        // (issue #857's quick-steps follow-up) -- without
        // that, a run of steps known only from `--events` (never
        // visible in state at all) would otherwise have no trace of
        // its own on the Tape anywhere.
        if matches!(
            row.kind,
            RowKind::Root | RowKind::Pass | RowKind::Report | RowKind::Unknown
        ) {
            continue;
        }
        let running_like = matches!(
            row.status.kind,
            StatusKind::Running | StatusKind::LikelyRunning | StatusKind::RunningOrQueued
        );
        // `RowKind::Use` writes its own state node like a leaf does
        // (`is_leaf()`'s own reason to include it), but it is a
        // container like `dynamic`/`try`/`finally` for this grouping:
        // once its own loaded sub-document starts a child of its
        // own, that child is the running row, never `use` as well.
        let is_container_kind =
            row.kind != RowKind::Loop && (!row.kind.is_leaf() || row.kind == RowKind::Use);
        let is_active_leaf = running_like && row.kind.is_leaf() && row.kind != RowKind::Use;
        let is_active_loop =
            row.kind == RowKind::Loop && running_like && !tape_loop_not_yet_started(row, flat);
        let is_superseded_container =
            running_like && is_container_kind && has_started_descendant(&row.path);
        // A running container with nothing yet started under it
        // (its own node written, but no child of its own observed
        // yet) is itself the deepest running node on its path, so it
        // is the running row -- under the Now band, never among the
        // finished rows above it (issue #737: "a running dynamic
        // sorts in among the finished rows").
        let is_active_container =
            running_like && is_container_kind && !has_started_descendant(&row.path);
        if is_active_leaf {
            bucket2.push(row);
        } else if is_active_loop {
            // A running loop is a line in the Now area's own tree
            // (issue #737), never also a row above the band -- kept
            // apart from `bucket1` (which only ever holds finished-
            // looking rows) for exactly that reason.
            running_loops.push(row);
        } else if is_superseded_container {
            // A running `dynamic`/`use`/`try`/`finally` with running
            // or already-finished work under it is never a row of
            // its own -- it has no counts or sparkline worth
            // showing, and the design's own single-loop frames never
            // draw one either (only ever the design's own `✓`/`✗`
            // once it, too, has finished).
            if row.kind == RowKind::Use {
                running_use_children.push(row);
            }
            continue;
        } else if is_active_container {
            bucket2.push(row);
        } else if matches!(row.status.kind, StatusKind::Pending | StatusKind::Skipped)
            || tape_loop_not_yet_started(row, flat)
        {
            // A failed run's own untaken rows (§2.1: "unreached rows
            // as skipped") draw exactly like a row ahead -- faint,
            // with "skipped · not reached · prompt" -- never in finish
            // order, which is bucket1's own place for anything that
            // actually ran, finished or not. A predicted-running loop
            // with no node of its own yet (`tape_loop_not_yet_started`)
            // belongs here too, not among the finished rows its own
            // sort key would otherwise push it to the very bottom of.
            bucket3.push(row);
        } else {
            bucket1.push(row);
        }
    }
    // Once the run is no longer live (Ended/Failed/Cancelled/
    // Aborted), finished rows read in plan order, not real finish
    // order: `rows` itself is already walked depth-first in exactly
    // that order (`walk_rows`/`child_segments`, a pass grouped with
    // its own every leaf before the next pass's), and a real finish
    // order over this same run scrambles a loop's own passes by
    // whichever of two near-simultaneous steps the engine happened
    // to write first. Only while the run is actually running does
    // "the order they finished" (§2.1) mean anything to show.
    let row_order: BTreeMap<&str, usize> = rows
        .iter()
        .enumerate()
        .map(|(i, r)| (r.path.as_str(), i))
        .collect();
    let finished_order = header.status == RunStatus::Running;
    let sort_key = |row: &&Row| -> f64 {
        if !finished_order {
            return *row_order.get(row.path.as_str()).unwrap_or(&usize::MAX) as f64;
        }
        let node = flat.get(&row.path);
        // An `if`'s own `completed_at` is just the engine's own
        // bookkeeping once its branch is chosen -- not infrequently
        // a touch *after* that branch's own first effect has
        // already finished (both inside the very same millisecond,
        // issue #678's own `gate`/`gate.reply` golden). What a
        // reader actually watched finish first was the decision
        // itself, at `created_at`, always strictly before anything
        // either branch goes on to do.
        let ts = if row.kind == RowKind::If {
            node.and_then(|n| n.created_at.as_deref())
        } else {
            node.and_then(|n| n.completed_at.as_deref())
                .or_else(|| node.and_then(|n| n.created_at.as_deref()))
        };
        // A kept row (its own node already gone from state, a `use`
        // child with declared `outputs:` chief among them) has no
        // `node` to read a timestamp from at all -- its place among
        // the other finished rows comes from the same durable
        // per-step record the row's own clock time and token counts
        // already fall back to (issue #857), never last place.
        ts.and_then(elapsed_offset)
            .or_else(|| {
                model
                    .last_step_interval(row.path.as_str())
                    .and_then(|iv| elapsed_offset(&iv.end_ts))
            })
            .unwrap_or(f64::INFINITY)
    };
    bucket1.sort_by(|a, b| sort_key(a).total_cmp(&sort_key(b)));

    let head = build_run_head(run_start, header, rows, flat);
    // §2.1's own frames: a preview line (and the title's own
    // "Previews On/Off") is a Normal/Usual-state-only thing -- every
    // Starting/Ended/Failed row, finished or not, reads plainly.
    let previews_on = previews_on && matches!(head, TapeHead::Normal);

    let mut items: Vec<TapeItem> = Vec::new();
    if matches!(head, TapeHead::Starting) {
        // §2.1: the Starting state has no Run Started row at all yet
        // -- the head rule itself is the list's own first line.
        items.push(TapeItem::HeadRule);
    } else {
        items.push(TapeItem::RunStarted {
            ts: run_start.map(str::to_string),
            document: header.document.clone(),
            // `--events`' own `run_start.engine` carries the version
            // (`cof 0.1.0`), unlike `header.engine` (the bare adapter
            // name every other screen's chip uses) -- §2.1's own Run
            // Started row wants the version.
            engine: model
                .run_start_engine()
                .map(str::to_string)
                .unwrap_or_else(|| header.engine.clone()),
        });
    }

    // The Totals row's own "usual" deviation (§3.3): not the whole
    // run's eventual usual total (comparing tokens so far against
    // the *full* document's own usual would always read wildly low
    // mid-run, or on a run cut short by a failure), but the sum of
    // every already-run-or-running row's own usual tokens -- `0` only
    // ever shown as "no history", never divided into.
    let mut usual_so_far: u64 = 0;
    for row in &bucket1 {
        if row.kind == RowKind::QuickSteps {
            let members = quick_steps_members(row, unfolded_rows);
            let ts = members.last().and_then(|m| {
                flat.get(&m.path)
                    .and_then(|n| n.completed_at.clone().or_else(|| n.created_at.clone()))
                    .or_else(|| {
                        model
                            .last_step_interval(&m.path)
                            .map(|iv| iv.end_ts.clone())
                    })
            });
            items.push(TapeItem::Row(TapeRow {
                path: row.path.clone(),
                label: quick_steps_label(row, flat, plan, model),
                kind: row.kind,
                status: row.status.clone(),
                ts,
                what: quick_steps_what(row, members),
                what_is_agent_text: false,
                preview: None,
                preview_is_reply_tail: false,
                bold: false,
                indent: 0,
                tokens: TapeTokens::default(),
                folded_labels: members.iter().map(|m| m.label.clone()).collect(),
            }));
            continue;
        }
        // A loop row's own `N done` reads off `row.loop_progress.done`
        // inside `tape_row_content` -- patched here first with the
        // greater of the engine's own `progress.done` and the real
        // pass-status count (`tape_loop_pass_counts`): the engine's
        // figure can lag a pass behind while the loop is still
        // running (issue #737), but the counted figure can itself
        // undercount a pass whose only child finished without ever
        // starting a row of its own kind this function tracks (a
        // nested loop's own last pass merging away its rows) -- once
        // the loop itself is finished, the engine's own total is
        // always the real one whenever counting falls short of it.
        let patched_loop;
        let content_row: &Row = if row.kind == RowKind::Loop {
            if let Some(lp) = row.loop_progress {
                let (done, _busy) = tape_loop_pass_counts(rows, &row.path);
                patched_loop = Row {
                    loop_progress: Some(crate::render::LoopProgress {
                        done: done.max(lp.done),
                        ..lp
                    }),
                    ..(*row).clone()
                };
                &patched_loop
            } else {
                row
            }
        } else {
            row
        };
        let (what, preview, mut tokens) = tape_row_content(
            content_row,
            flat,
            plan,
            model,
            state,
            previews_on,
            false,
            now,
        );
        tokens.usual = tape_row_usual_tokens(&row.path, plan, header);
        usual_so_far += tokens.usual.unwrap_or(0);
        items.push(TapeItem::Row(TapeRow {
            path: row.path.clone(),
            label: tape_breadcrumb(&row.path, flat, plan, model),
            kind: row.kind,
            status: row.status.clone(),
            folded_labels: Vec::new(),
            // Issue #857: a finished row's own clock time
            // survives its node leaving the state, the same as its
            // token counts.
            ts: flat
                .get(&row.path)
                .and_then(|n| n.completed_at.clone().or_else(|| n.created_at.clone()))
                .or_else(|| {
                    model
                        .last_step_interval(&row.path)
                        .map(|iv| iv.end_ts.clone())
                }),
            what,
            what_is_agent_text: tape_row_what_is_agent_text(row, flat, plan),
            preview,
            preview_is_reply_tail: tape_row_preview_is_reply_tail(row, flat, model, now),
            bold: false,
            indent: 0,
            tokens,
        }));
    }

    match head {
        TapeHead::Normal => items.push(TapeItem::NowBand {
            ts: Some(now.to_string()),
            elapsed_s: header.elapsed_s,
        }),
        TapeHead::Failed { .. } | TapeHead::Ended { .. } => items.push(TapeItem::HeadRule),
        TapeHead::Starting => {}
    }

    let (tree_items, tree_usual) = build_tape_now_tree(
        &bucket2,
        &running_loops,
        &running_use_children,
        rows,
        flat,
        plan,
        model,
        state,
        previews_on,
        header,
        now,
        &elapsed_offset,
    );
    items.extend(tree_items);
    usual_so_far += tree_usual;
    let usual_so_far_tokens = (usual_so_far > 0).then_some(usual_so_far);

    for row in &bucket3 {
        let queued = tape_row_is_under_a_queued_pass(&row.path)
            && running_loops
                .iter()
                .any(|l| row.path.starts_with(&format!("{}.", l.path)));
        // A loop predicted `LikelyRunning`/`RunningOrQueued` with no
        // node of its own yet reads here exactly like any other row
        // ahead (`tape_loop_not_yet_started`) -- its own inferred
        // status would otherwise draw a running icon on a row this
        // bucket already treats as not yet begun.
        let patched_pending;
        let content_row: &Row = if tape_loop_not_yet_started(row, flat) {
            patched_pending = Row {
                status: RowStatus {
                    kind: StatusKind::Pending,
                    skip_reason: None,
                    retrying: false,
                },
                ..(*row).clone()
            };
            &patched_pending
        } else {
            row
        };
        let (what, preview, mut tokens) = tape_row_content(
            content_row,
            flat,
            plan,
            model,
            state,
            previews_on,
            queued,
            now,
        );
        // §2.1: a row ahead shows `usually N t` since it's still
        // expected to run; a failed run's own unreached rows, truly
        // skipped rather than merely not-yet-reached, never do.
        if content_row.status.kind != StatusKind::Skipped {
            tokens.usual = tape_row_usual_tokens(&row.path, plan, header);
        }
        items.push(TapeItem::Row(TapeRow {
            path: row.path.clone(),
            label: tape_breadcrumb(&row.path, flat, plan, model),
            kind: row.kind,
            status: content_row.status.clone(),
            folded_labels: Vec::new(),
            ts: None,
            what,
            what_is_agent_text: tape_row_what_is_agent_text(row, flat, plan),
            preview,
            preview_is_reply_tail: tape_row_preview_is_reply_tail(row, flat, model, now),
            bold: false,
            indent: 0,
            tokens,
        }));
    }

    if matches!(head, TapeHead::Starting | TapeHead::Normal) {
        items.push(TapeItem::RunEnd {
            usual_total_tokens: header.history_usual_total_tokens,
            usual_wall_s: header.history_usual_total_s,
            eta_ts: header.history_eta_ts.clone(),
        });
    }

    // No two finished or ahead rows ever read the same (issue #737):
    // never the tree's own rows here, which already read apart from
    // one another -- each one relative to its own ancestor loop row,
    // and two different loops' own same-numbered pass (`groups.
    // iter_0.files`'s own `iter_0` and `groups.iter_1.files`'s own
    // `iter_0`) are never siblings of each other, only of their own
    // loop's own other passes, which a loop's own body never repeats
    // a name within. A colliding finished/ahead row falls back to
    // its own full, absolute breadcrumb, which only ever repeats if
    // that is ALSO ambiguous -- then the row's own dotted path,
    // always unique.
    {
        let mut counts: BTreeMap<String, usize> = BTreeMap::new();
        for item in &items {
            if let TapeItem::Row(row) = item {
                if !row.bold {
                    *counts.entry(row.label.clone()).or_insert(0) += 1;
                }
            }
        }
        for item in &mut items {
            if let TapeItem::Row(row) = item {
                if !row.bold && counts.get(&row.label).copied().unwrap_or(0) > 1 {
                    row.label = tape_breadcrumb(&row.path, flat, plan, model);
                }
            }
        }
        let mut counts: BTreeMap<String, usize> = BTreeMap::new();
        for item in &items {
            if let TapeItem::Row(row) = item {
                if !row.bold {
                    *counts.entry(row.label.clone()).or_insert(0) += 1;
                }
            }
        }
        for item in &mut items {
            if let TapeItem::Row(row) = item {
                if !row.bold && counts.get(&row.label).copied().unwrap_or(0) > 1 {
                    row.label = row
                        .path
                        .strip_prefix("prime.")
                        .unwrap_or(&row.path)
                        .replace('.', " › ");
                }
            }
        }
    }

    let largest = tape_largest_tokens(&items);
    for item in &mut items {
        if let TapeItem::Row(row) = item {
            if let Some(total) = row.tokens.total() {
                if Some(total) == largest && largest.is_some() {
                    row.tokens.is_largest = true;
                }
            }
        }
    }

    // §9's own §2: the unit is derived from the usual
    // largest step across every plan-known step history has a
    // figure for, `50` with none -- the design's own `hist/run-h1..3`
    // give `prime.summary` a usual 402 t, which still draws (and so
    // fits) an 8-cell bar at 50 t, so every frame's own fixed-looking
    // `▰ = 50 t` title already matches this derivation, not a
    // separate fixed default.
    let largest_usual_step = header
        .history_step_usual
        .values()
        .filter_map(|s| s.tokens_p50)
        .max();
    let unit = tape_unit(largest_usual_step);

    // §2.1's Tape title counts a finished decision too (`gate →
    // then`), not leaves alone -- only a loop container's own row is
    // excluded, since its passes are each already counted on their
    // own.
    // A `RowKind::QuickSteps` row counts every real step it folds
    // together, not just the one summary row it draws as (issue
    // #857's quick-steps follow-up).
    let done = bucket1
        .iter()
        .filter(|r| {
            r.kind != RowKind::Loop
                && matches!(r.status.kind, StatusKind::Done | StatusKind::FailedHandled)
        })
        .map(|r| {
            if r.kind == RowKind::QuickSteps {
                quick_steps_count(r) as u64
            } else {
                1
            }
        })
        .sum::<u64>();
    let running = bucket2.len() as u64;
    // Every row ahead counts, container and leaf alike (a failed
    // run's own untaken decision and loop read "skipped" too, same
    // as their own leaves) -- unlike `done`, which excludes a loop's
    // own container row since its passes are already counted on
    // their own.
    let ahead = bucket3.len() as u64;

    let selected = selected_path.and_then(find_selected_row).map(|row| {
        build_focused_step(
            row,
            flat,
            plan,
            model,
            state,
            now,
            header.run_end_ts.as_deref(),
            header,
        )
    });

    // Same rule as `tape_row_usual_tokens`/`usual_tokens` above: a
    // tool/decision/container's own literal `0` is never a real
    // usual to show.
    let selected_usual = selected_path
        .and_then(|p| crate::history::display_key(p, plan))
        .and_then(|key| header.history_step_usual.get(&key))
        .and_then(|s| s.tokens_p50.map(|t| (t, s.count)))
        .filter(|(t, _)| *t > 0);

    // Issue #702's rule 4 ("a share never exceeds 100%"): a running
    // agent's own live tokens (unlike a running prompt's, always
    // `null` until it finishes) are a real, nonzero figure, so this
    // now reads it the same `step_tokens_so_far` way every other
    // screen's shares do -- the denominator counts every running
    // step's own live estimate too, or that nonzero figure could
    // outrun it, the exact `19000%` this issue's own bug report
    // found. A running prompt keeps its own exact prior rule
    // (`node_tokens`, always `0`/`0` while running, so never shows a
    // share until it finishes) -- its own Live block covers it
    // instead, same as before this issue.
    let selected_share_pct = selected_path.and_then(|p| {
        let row = find_selected_row(p)?;
        let node = flat.get(p);
        let total = if matches!(row.kind, RowKind::Prompt | RowKind::Reflector) {
            // A kept row's own tokens come from the same durable
            // record its pane already falls back to for them (issue
            // #857) -- a blank Share line otherwise, for as long as
            // its own node stays gone from state.
            let (sent, received) = match node {
                Some(n) => crate::model::node_tokens(n.meta),
                None => model.last_seen_tokens(p).unwrap_or((0, 0)),
            };
            let total = sent + received;
            (total > 0).then_some(total)?
        } else {
            crate::model::step_tokens_so_far(node, p, model, now).total()?
        };
        let run_total = header.tokens_sent
            + header.tokens_received
            + header.tokens_sent_live_estimate
            + header.tokens_received_live_estimate;
        (run_total > 0)
            .then(|| (((total as f64 * 100.0) / run_total as f64).round() as u64).min(100))
    });
    let selected_row = selected_path.and_then(find_selected_row);
    // Issue #737: the detail pane's own title names the same step
    // the Tape's own row does -- the full breadcrumb, never the
    // plain relative label `tape_row_label` gives every other
    // screen.
    let selected_breadcrumb = selected_row.map(|row| tape_breadcrumb(&row.path, flat, plan, model));
    let selected_detail =
        selected_row.map(|row| build_tape_selected_detail(row, flat, model, now, plan));

    let starting_detail = matches!(head, TapeHead::Starting)
        .then(|| build_tape_starting_detail(rows, flat, plan, header, state));
    let ended_detail = match &head {
        TapeHead::Ended {
            ok,
            handled_failure,
            ..
        } => Some(build_tape_ended_detail(
            *ok,
            handled_failure.clone(),
            &items,
            rows,
            flat,
            plan,
            header,
        )),
        _ => None,
    };
    let failed_detail = match &head {
        TapeHead::Failed {
            error,
            failing_path,
        } => Some(build_tape_failed_detail(
            error.clone(),
            failing_path.as_deref(),
            rows,
            flat,
            plan,
            header,
            state,
        )),
        _ => None,
    };

    TapeScreen {
        unit,
        items,
        done,
        running,
        ahead,
        last_finished: last_finished_row(
            rows,
            flat,
            plan,
            model,
            state,
            header.run_start_ts.as_deref(),
        ),
        head,
        selected,
        selected_breadcrumb,
        selected_usual,
        selected_share_pct,
        selected_detail,
        starting_detail,
        ended_detail,
        failed_detail,
        usual_so_far_tokens,
    }
}

// ---------------------------------------------------------------------
// Screen 1: Signal (issue #688)
// ---------------------------------------------------------------------

/// One column's own totals (§2.2's trace, §3.5's bucketing rule): a
/// column spans [`col * column_s`, `(col+1) * column_s`) seconds
/// since `run_start`, and every finished prompt's own sent/received
/// pair lands in the column that holds its own end time -- `sent`/
/// `received` are this column's whole sum, over every prompt whose
/// end landed here, not one prompt's own figure. `sent_live`/
/// `received_live` mark a running prompt's own estimate, counted
/// only in the Now column, growing it as the estimate grows, the
/// same mutually-exclusive rule the Tape's own live estimate follows
/// -- never both a finished node's exact figure and its own running
/// estimate in the same redraw.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SignalBucket {
    pub sent: u64,
    pub received: u64,
    pub sent_live: bool,
    pub received_live: bool,
    /// How many distinct prompts contributed to this column (the Now
    /// pane's own "3 prompts in one step").
    pub prompt_count: u64,
    /// How many distinct agent sessions contributed to this column --
    /// an agent's tokens arrive as sightings, not as a prompt's end.
    pub agent_count: u64,
    /// The latest timestamp among this column's own contributors --
    /// Peak's own clock and "time since the last burst" both read
    /// this directly, rather than re-deriving a clock from the
    /// column's own index (which the run's own zone and rounding
    /// could disagree with).
    pub last_ts: Option<String>,
    /// Issue #862's own run strip: whether a handled failure landed
    /// in this column -- the strip draws such a column in the error
    /// colour instead of the usual sent/received tint.
    pub failed: bool,
}

/// What a trace column's own axis mark means (§3.7): a decision wins
/// over a finished prompt when both land in the same column -- the
/// design's own `run2` fixture has three prompts and one decision
/// share a column, and the frame marks it `◆`, never `✓`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignalMark {
    Done,
    Decision,
}

/// A step the decision's own branch already released (§2.2: "a
/// decision with its branch and the steps it released"), styled as
/// its own run of spans by a front end -- `label`/`tokens`/`dev_pct`
/// read the same way a Tape row's own would.
#[derive(Debug, Clone, PartialEq)]
pub struct SignalReleasedStep {
    pub label: String,
    pub tokens: Option<u64>,
    pub dev_pct: Option<f64>,
}

/// A step row's own kind-specific content (§2.2's "step rows under
/// the axis"), already composed text wherever a single style covers
/// the whole fragment -- a front end never re-derives a kind's own
/// shape from a path.
#[derive(Debug, Clone, PartialEq)]
pub enum SignalStepKind {
    /// `215 t · +6% · Bug.` (the deviation and the reply's own first
    /// words each absent when there is nothing to show).
    Prompt { rest: String },
    /// `sleep 3 · 3.0s`, drawn as a bar from this row's own `col` to
    /// `end_col`, the label overlaid at its own start and the rest
    /// of the span filled with the row's own bar rule.
    Tool { end_col: usize, text: String },
    /// The branch's own released steps (the row's own `label`,
    /// already `gate → then`, names the branch itself), and a
    /// trailing muted `suffix`: the very next top-level row's own
    /// progress, when it is an already-active loop -- the design
    /// text says nothing about it, only the `run2` frame does.
    Decision {
        released: Vec<SignalReleasedStep>,
        suffix: String,
    },
    /// `2 Running · 1 Queued` (the same counts the Tape's own
    /// running loop rows already compute) while the loop is still
    /// running, `end_col: None` then since a running loop's own row
    /// is always visible regardless of its own span. Once it has
    /// finished, `end_col` is `Some`, the same column a `Tool`'s own
    /// `end_col` would be, read the same way too: visible whenever
    /// its span reaches into the window at all, not only while its
    /// own start column still does (issue #862).
    Loop {
        status_text: String,
        end_col: Option<usize>,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct SignalStepRow {
    pub path: String,
    pub label: String,
    pub col: usize,
    pub row_kind: RowKind,
    pub status: StatusKind,
    pub kind: SignalStepKind,
}

/// §2.2's burst-naming row (issue #862): a burst from a step inside
/// a loop pass or a `use` child, which no [`SignalStepRow`] above
/// already names -- `label` is the leaf's own label (issue #861)
/// when it has one, else its own bare name, with the nearest
/// ancestor pass's own label in front when that pass has one
/// (`roof › ask`, issue #885), never the full breadcrumb; `detail`
/// already reads `23.7 kt` (finished) or `writing 12.0s` (running,
/// when the engine says what the model is doing), and `extra` is
/// how many further unnamed bursts this same column's own largest
/// one stands in for.
#[derive(Debug, Clone, PartialEq)]
pub struct SignalBurstLabel {
    pub col: usize,
    pub row_kind: RowKind,
    pub status: StatusKind,
    pub label: String,
    /// Every ancestor loop pass of this burst's own step, outermost
    /// first, as (loop name, 1-based pass number) -- never drawn on
    /// its own, only what the renderer reaches for when `label`
    /// reads the same as another burst's in the same view, to put
    /// in front whichever passes differ within that group (issue
    /// #885: `items 4 \u{203a} ask`, `items 5 \u{203a} ask`).
    pub ancestor_passes: Vec<(String, u64)>,
    pub detail: String,
    pub tokens: u64,
    pub extra: u64,
}

/// A Now pane row for a running leaf (§2.2: `● drafts › iter_0 ›
/// pause   0.6s · sleep 1 · slot 1`) -- `label` is the full
/// breadcrumb from the run's own root, since the Now pane (unlike
/// the Tape's own list) has no loop heading above it to carry the
/// loop's own name instead.
#[derive(Debug, Clone, PartialEq)]
pub struct SignalRunningRow {
    pub path: String,
    pub label: String,
    pub what: String,
    pub slot: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct SignalNowPane {
    /// `2 of 2 Slots Busy` -- `None` with no loop currently busy
    /// (the pane's own title falls back to a bare `Now`).
    pub slots_text: Option<String>,
    pub running: Vec<SignalRunningRow>,
    /// A pass waiting for a free slot (§2.2: `· drafts › iter_2
    /// waits for a slot`).
    pub waiting: Vec<(String, String)>,
    /// The active loop's own row (§2.2: `⟳ drafts  0 of 3 passes ·
    /// 130 t per pass`) -- label and the status text after it.
    pub loop_summary: Option<(String, String)>,
    pub last_burst: Option<String>,
    pub next_signal: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct SignalReadings {
    pub sent: u64,
    pub received: u64,
    /// Whether `sent`/`received` (respectively) still carry a
    /// running part of their own (`header`'s own live estimate) --
    /// drawn with the `≈` marker and the faint style for exactly as
    /// long as this holds, the same rule the Totals row's own
    /// headline follows.
    pub sent_live: bool,
    pub received_live: bool,
    /// Issue #627/#780's cached input, following `sent` the same way
    /// it follows the Totals row's own figure (`header.tokens_
    /// cached_in`) -- `None` with nothing reported.
    pub tokens_cached_in: Option<u64>,
    /// Sent to received, to one decimal (§2.2: `11.5 : 1`) -- `None`
    /// with nothing received yet.
    pub ratio: Option<f64>,
    /// The largest column's own sent figure and its clock.
    pub peak: Option<(u64, String)>,
    /// The single largest finished prompt's own breadcrumb and total.
    pub largest: Option<(String, u64)>,
    pub quiet_s: Option<f64>,
}

/// Screen 1's own model (issue #688, design v1 part 2, replacing
/// Time): the trace's own columns and axis marks, the step rows
/// under it, the Now pane and Readings -- built from exactly the
/// same inputs [`build_tape`] already has, plus `column_ms` (§3.5/
/// §4's own zoom, 50-1,000 ms per column, 100 the default) -- no
/// engine change, same as the Tape's own model.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SignalScreen {
    /// The run's own model name, for the title's `Tokens to
    /// scripted-model` -- `None` when nothing has run yet.
    pub model_label: Option<String>,
    pub column_ms: u64,
    pub sent_axis_top: u64,
    pub received_axis_top: u64,
    /// The run's own largest 100ms-bucketed sent/received column
    /// (finished tokens plus a running prompt's own live estimate,
    /// the same figure `sent_axis_top`/`received_axis_top` are
    /// already a holding decade of) -- a tile's own contribution to
    /// the All screen's shared Signal scale across every run.
    pub largest_col_sent: u64,
    pub largest_col_received: u64,
    pub buckets: Vec<SignalBucket>,
    /// The same run, bucketed at a fixed 100 ms regardless of
    /// `column_ms` -- the run strip's own basis (issue #862: its
    /// column never follows the detail's zoom), grouped again at
    /// its own, usually coarser, resolution by `tui::draw_signal_
    /// strip` rather than read a column at a time here.
    pub fine_buckets: Vec<SignalBucket>,
    pub marks: Vec<(usize, SignalMark)>,
    /// The Now sweep's own column, `None` before the run has a start
    /// time at all.
    pub now_col: Option<usize>,
    /// `now`'s own raw timestamp, for a front end's own clock
    /// formatting (never pre-formatted here, same reason a
    /// `TapeRow`'s own `ts` isn't) -- `None` exactly when `now_col`
    /// is.
    pub now_ts: Option<String>,
    /// `now`'s own elapsed seconds since `run_start` -- the Now
    /// label's own `3.6s`, kept alongside the raw clock so a front
    /// end never has to re-derive it from the two timestamps.
    pub now_elapsed_s: Option<f64>,
    /// `←→`'s own scrub cursor, a column index -- equal to
    /// `now_col` while following, a smaller column once scrubbed.
    /// `tui::draw_signal_chart` draws this distinctly from the Now
    /// sweep whenever the two differ.
    pub cursor_col: Option<usize>,
    /// The whole run's own usual end, raw (`header.history_eta_ts`),
    /// for the `Ahead` label's own `usually ends <clock>`.
    pub ahead_eta_ts: Option<String>,
    pub step_rows: Vec<SignalStepRow>,
    pub burst_labels: Vec<SignalBurstLabel>,
    /// A tile's own two most recent finished-prompt label groups
    /// (issue #698): empty for a single-run Signal, which draws
    /// `step_rows` under the chart instead.
    pub tile_finished_labels: Vec<crate::multi::SignalFinishedLabelGroup>,
    /// A tile's own Now pane title suffix, running rows then rows
    /// ahead -- the same text the Tape's own list already shows for
    /// each, never this screen's own `now_pane` (whose breadcrumbs
    /// and `waiting`/`loop_summary`/`Last Burst`/`Next Signal`
    /// sections a tile has no room for). Empty for a single-run
    /// Signal, which draws `now_pane` instead.
    pub tile_now_slots_text: Option<String>,
    pub tile_now_running: Vec<crate::multi::TileNowRow>,
    pub tile_now_ahead: Vec<crate::multi::TileNowRow>,
    /// The faint plan-ahead list trailing the *last* step row: the
    /// current loop's own next pass, then every top-level row still
    /// ahead, then `■ End` -- `None` once nothing is ahead any more
    /// (a loop with no queued pass and no sibling left, on a
    /// finished run).
    pub ahead_suffix: Option<String>,
    pub now_pane: SignalNowPane,
    pub readings: SignalReadings,
    /// The Help overlay's own token legend reads this the same way
    /// the Tape's does -- Signal draws no bars of its own at this
    /// unit, but keeps the same field name so `tui::draw`'s shared
    /// dialog plumbing needs no Signal-specific case of its own.
    pub unit: u64,
    /// The step under the scrub cursor (Now when not scrubbed), for
    /// `enter`'s own full-screen step view (§4: "opens the step
    /// under the cursor") -- the same [`FocusedStep`] the Tape's own
    /// detail pane builds theirs from.
    pub selected: Option<FocusedStep>,
    /// The Totals row's own "usual" deviation (§3.3), the same sum
    /// over every already-run-or-running row's own usual tokens the
    /// Tape's own `usual_so_far_tokens` is.
    pub usual_so_far_tokens: Option<u64>,
    /// §3.2's status line: the most recently finished row, any
    /// depth -- a front end reads its own glyph/colour straight off
    /// `kind`/`status`, the same way the Tape's own status line
    /// already does for its own last row. Read only in
    /// [`TapeHead::Normal`]; the Starting/Ended/Failed states read
    /// `head` instead, the same shared chrome the Tape's own status
    /// line builder reads.
    pub last_finished: Option<SignalLastFinished>,
    /// The Starting/Normal/Ended/Failed head rule (`build_run_head`),
    /// shared chrome with the Tape's own status line.
    pub head: TapeHead,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SignalLastFinished {
    pub name: crate::step_name::StepName,
    pub kind: RowKind,
    pub status: StatusKind,
    pub tokens: Option<(u64, u64)>,
    pub ts: Option<String>,
}

/// Issue #862's own logarithmic axis (replacing the doubling series
/// this used to be): the smallest decade of `floor, floor*10,
/// floor*100, ...` (`20, 200, 2,000, 20,000, ...` at the one floor
/// both sent and received now share) that is at least `need`.
pub fn signal_log_decade_min(floor: u64, need: u64) -> u64 {
    let mut v = floor.max(1);
    while v < need {
        v = v.saturating_mul(10);
    }
    v
}

/// §3.5's axis rule: the smallest decade that holds the largest
/// column of the run so far, or of the usual run when history has
/// one, whichever is bigger -- recomputed from the running maxima
/// on every call, so it only ever grows during a run (never shrinks,
/// never drops back a decade) with no state of its own to carry.
fn signal_axis_top(largest_usual: Option<u64>, largest_col: u64, floor: u64) -> u64 {
    let need = largest_usual.unwrap_or(0).max(largest_col);
    if need == 0 {
        floor
    } else {
        signal_log_decade_min(floor, need)
    }
}

/// §3.5's shared floor for both the sent and received logarithmic
/// axes, and the run strip's own combined one (`tui::draw_signal_
/// strip`) -- the lowest decade either axis ever shows.
pub const SIGNAL_LOG_AXIS_FLOOR: u64 = 20;

/// A leaf's own breadcrumb relative to the run's root (§2.2's Now
/// pane: `drafts › iter_0 › pause`, never stripped of its own loop
/// name the way the Tape's list rows are).
fn signal_breadcrumb(path: &str) -> String {
    crate::format::path_breadcrumb_relative_to(path, "prime")
}

/// `path` cut back to its own first `iter_N` segment (`prime.drafts.
/// iter_2.draft` to `prime.drafts.iter_2`) -- `None` for a path with
/// no loop pass segment at all.
fn signal_pass_path(path: &str) -> Option<&str> {
    let mut end = 0;
    for (i, seg) in path.split('.').enumerate() {
        end += seg.len() + if i == 0 { 0 } else { 1 };
        if seg.starts_with("iter_") {
            return Some(&path[..end]);
        }
    }
    None
}

/// The sum of tokens over every pass of `loop_path` that has one so
/// far, and how many such passes there are -- the loop row's own
/// `130 t per pass` and a decision's own trailing `· drafts ×2 ·
/// 261 t` both read this.
fn signal_loop_pass_tokens(loop_path: &str, flat: &BTreeMap<String, NodeMeta>) -> (u64, u64) {
    let prefix = format!("{loop_path}.iter_");
    let mut per_pass: BTreeMap<u64, u64> = BTreeMap::new();
    for (path, node) in flat {
        let Some(rest) = path.strip_prefix(&prefix) else {
            continue;
        };
        let Some(Ok(idx)) = rest.split('.').next().map(str::parse) else {
            continue;
        };
        let (sent, received) = crate::model::node_tokens(node.meta);
        *per_pass.entry(idx).or_insert(0) += sent + received;
    }
    let with_tokens: Vec<u64> = per_pass.values().copied().filter(|&t| t > 0).collect();
    (with_tokens.iter().sum(), with_tokens.len() as u64)
}

/// The newest finished (or handled-failed) row, by its own finish
/// time (DESIGN.md §3.2: "the newest finished step") -- shared by
/// every screen's status line, and worked out once for each new state
/// ([`RunModel::last_finished`]).
pub(crate) fn last_finished_row(
    rows: &[Row],
    flat: &BTreeMap<String, NodeMeta>,
    plan: &PlanTree,
    model: &RunModel,
    state: Option<&Value>,
    run_start: Option<&str>,
) -> Option<SignalLastFinished> {
    model.last_finished(rows.len(), plan, || {
        find_last_finished_row(rows, flat, plan, model, state, run_start)
    })
}

fn find_last_finished_row(
    rows: &[Row],
    flat: &BTreeMap<String, NodeMeta>,
    plan: &PlanTree,
    model: &RunModel,
    state: Option<&Value>,
    run_start: Option<&str>,
) -> Option<SignalLastFinished> {
    let elapsed_offset = |ts: &str| run_start.and_then(|s| duration_seconds(s, ts));
    let finish_ts = |r: &&Row| -> Option<&str> {
        let node = flat.get(&r.path)?;
        if r.kind == RowKind::If {
            node.created_at.as_deref()
        } else {
            node.completed_at.as_deref()
        }
    };
    // Two rows that finish at the exact same instant (a loop's own
    // concurrent passes, say) are broken by plan order: the earlier
    // row in `rows` wins, not the later one -- `Iterator::max_by`
    // keeps the *last* of equally-maximum elements, so this folds
    // by hand instead, replacing the running best only on a strict
    // improvement.
    // The run's own root ends last of all and is no step.
    rows.iter()
        .filter(|r| r.kind != RowKind::Root)
        .filter(|r| matches!(r.status.kind, StatusKind::Done | StatusKind::FailedHandled))
        .filter_map(|r| Some((r, elapsed_offset(finish_ts(&r)?)?)))
        .fold(None, |best: Option<(&Row, f64)>, (row, t)| match best {
            Some((_, bt)) if t <= bt => best,
            _ => Some((row, t)),
        })
        .map(|(row, _)| {
            let node = flat.get(&row.path);
            let tokens = node.map(|n| crate::model::node_tokens(n.meta));
            SignalLastFinished {
                name: crate::step_name::step_name(row, flat, plan, model, state),
                kind: row.kind,
                status: row.status.kind,
                tokens: tokens.filter(|(s, r)| s + r > 0),
                ts: finish_ts(&row).map(str::to_string),
            }
        })
}

type SignalReconstruction = (Vec<Row>, RunModel, Value);

/// Issue #690: the step rows and the Now pane, while actually
/// scrubbed away from Now, reconstruct the run as of `cutoff`
/// instead of showing its current state -- `state` truncated the
/// same way the design's own frame fixtures are (`model::
/// truncate_state_to`), observed into a brand new [`RunModel`] of
/// its own (never the real, live one, which only ever runs forward)
/// so `running_or_queued_bound` and every other model-backed figure
/// read exactly as a real attach at that instant would. `None` with
/// nothing to truncate against yet (no `state` at all). The rebuilt
/// rows are folded with the same `fold_enabled`/`expanded_quick_steps`
/// the live rows already were, so scrubbing never changes a row's
/// own shape, only what it says.
fn signal_reconstruct_at(
    state: Option<&Value>,
    plan: &PlanTree,
    cutoff: &str,
    fold_enabled: bool,
    expanded_quick_steps: &BTreeSet<String>,
) -> Option<SignalReconstruction> {
    let truncated = crate::model::truncate_state_to(state?, cutoff);
    let mut model = RunModel::new();
    let statuses = model.observe(&truncated, plan, crate::model::ProcessState::Running);
    let flat = model.flatten_run_state(&truncated);
    let all_paths = crate::render::all_observed_paths(&flat, &statuses, plan, &model);
    let rows = crate::render::build_rows(plan, &flat, &statuses, &all_paths, cutoff, &model, None);
    let rows = crate::fold::fold_rows(rows, fold_enabled, expanded_quick_steps);
    drop(flat);
    Some((rows, model, truncated))
}

#[allow(clippy::too_many_arguments)]
pub fn build_signal(
    rows: &[Row],
    // Issue #704 rule 4: same reasoning as `build_tape`'s own --
    // `[`/`]` can land the selection on a row a quick-steps summary
    // has folded away, and the Signal's own full-screen step must
    // still find it.
    unfolded_rows: &[Row],
    header: &crate::render::Header,
    flat: &BTreeMap<String, NodeMeta>,
    plan: &PlanTree,
    model: &RunModel,
    state: Option<&Value>,
    column_ms: u64,
    cursor_col: Option<usize>,
    selected_path: Option<&str>,
    now: &str,
    // Issue #690: scrubbing reconstructs a past column's own rows
    // with the same fold the live ones already have, so a scrub
    // never changes a row's own shape, only what it says.
    fold_enabled: bool,
    expanded_quick_steps: &BTreeSet<String>,
) -> SignalScreen {
    let find_selected_row = |p: &str| {
        rows.iter()
            .find(|r| r.path == p)
            .or_else(|| unfolded_rows.iter().find(|r| r.path == p))
    };
    // Once a run has ended, its own Now sweep stays at the run's
    // own end rather than drifting on with the wall clock a caller
    // still passes in (`osi watch` of an old run, say) -- the run
    // has no later activity for a sweep past its end to mean.
    let now = header.run_end_ts.as_deref().unwrap_or(now);
    let run_start = header.run_start_ts.as_deref();
    let elapsed_offset = |ts: &str| run_start.and_then(|s| duration_seconds(s, ts));
    let column_s = (column_ms.max(1) as f64) / 1000.0;
    let col_of = |offset_s: f64| (offset_s / column_s).floor().max(0.0) as usize;
    // The axis's own no-history fallback (§3.5) measures the
    // largest single column against 600/80, never the run's own
    // running total -- at a fixed 100 ms base so zooming the
    // display columns can't change what the axis reads.
    let col_of_100 = |offset_s: f64| (offset_s / 0.1).floor().max(0.0) as usize;
    let now_offset = elapsed_offset(now);
    let now_col = now_offset.map(col_of);
    // Issue #704 rule 2: with no explicit scrub cursor of its own,
    // the cursor sits at the shared selection's own column instead
    // of always defaulting to Now -- its end time once finished, its
    // start while it's still running (the same `since_ts` rule
    // `build_focused_step` already reads its own elapsed from).
    // `←→` (`cursor_col` actually `Some`) still scrubs freely, and
    // `tui::draw_signal` syncs the shared selection back to whatever
    // `selected` below resolves to once it does.
    let selection_col = selected_path.and_then(|p| {
        let row = find_selected_row(p)?;
        let node = flat.get(p);
        let running = matches!(
            row.status.kind,
            StatusKind::Running | StatusKind::LikelyRunning | StatusKind::RunningOrQueued
        );
        if running {
            let since_ts = node
                .and_then(|n| n.created_at.clone())
                .or_else(|| model.event_started_at(p).map(str::to_string));
            since_ts.as_deref().and_then(elapsed_offset).map(col_of)
        } else {
            node.and_then(|n| n.completed_at.as_deref())
                .and_then(elapsed_offset)
                .map(col_of)
        }
    });
    // ←→'s own scrub cursor (§4): a column at or before Now --
    // Readings' own Peak, Largest and Quiet all read up to here, not
    // past it, once scrubbed away from Now.
    let cursor = cursor_col.or(selection_col).or(now_col);
    // Issue #690: only while actually scrubbed away from Now (the
    // explicit `cursor_col`, never the plain selection-column
    // fallback above) does the past get reconstructed at all -- `n`
    // clears `cursor_col` back to `None` and this reverts with it,
    // the same as "n returns to the live state". `scrub_cutoff` is
    // kept on its own (not only inside `scrub_recon`) because Last
    // Burst and Quiet, below, read an instant too, not only the
    // step rows and the Now pane.
    let scrub_cutoff: Option<String> = cursor_col.filter(|&c| Some(c) != now_col).and_then(|c| {
        run_start.and_then(|s| crate::observe::add_seconds(s, (c + 1) as f64 * column_s))
    });
    let scrub_recon = scrub_cutoff.as_deref().and_then(|cutoff| {
        signal_reconstruct_at(state, plan, cutoff, fold_enabled, expanded_quick_steps)
    });
    // Readings' own "now" for everything scoped to the cursor: the
    // cutoff instant while actually scrubbed, the live `now`
    // otherwise -- the same split `scrub_recon` itself reads.
    let cursor_now = scrub_cutoff.as_deref().unwrap_or(now);

    let model_label = rows
        .iter()
        .filter(|r| r.kind == RowKind::Prompt)
        .find_map(|r| {
            flat.get(&r.path)
                .and_then(|n| n.meta.get("model"))
                .and_then(Value::as_str)
        })
        .map(str::to_string);

    let mut buckets: Vec<SignalBucket> = Vec::new();
    let mut marks: BTreeMap<usize, SignalMark> = BTreeMap::new();
    // Issue #862's own run strip: a resolution the detail's own
    // zoom never coarsens -- always 100 ms per bucket, however
    // the display is zoomed, so a later regroup (`tui::draw_
    // signal_strip`, at the strip's own, narrower resolution)
    // never loses a burst the zoomed-out detail buckets already
    // merged away. Also the basis every failed leaf (not only a
    // prompt) marks regardless of its own tokens.
    let mut fine_buckets: Vec<SignalBucket> = Vec::new();
    fn ensure_len(buckets: &mut Vec<SignalBucket>, len: usize) {
        if buckets.len() < len {
            buckets.resize(len, SignalBucket::default());
        }
    }
    for row in rows {
        let node = flat.get(&row.path);
        match row.kind {
            RowKind::Prompt | RowKind::Reflector => {
                let is_running = matches!(
                    row.status.kind,
                    StatusKind::Running | StatusKind::LikelyRunning | StatusKind::RunningOrQueued
                );
                if is_running {
                    let Some(now_col) = now_col else { continue };
                    let Some(live) = crate::model::prompt_live_figures(node, &row.path, model, now)
                    else {
                        continue;
                    };
                    ensure_len(&mut buckets, now_col + 1);
                    let b = &mut buckets[now_col];
                    if let Some((sent, live_sent)) = live.tokens_sent_or_estimate() {
                        b.sent += sent;
                        b.sent_live = b.sent_live || live_sent;
                    }
                    if let Some((received, live_recv)) = live.tokens_received_or_estimate() {
                        b.received += received;
                        b.received_live = b.received_live || live_recv;
                    }
                    b.prompt_count += 1;
                    b.last_ts = Some(now.to_string());
                    if let Some(now_offset) = now_offset {
                        let fcol = col_of_100(now_offset);
                        ensure_len(&mut fine_buckets, fcol + 1);
                        let fb = &mut fine_buckets[fcol];
                        fb.sent += live.tokens_sent_or_estimate().map(|(v, _)| v).unwrap_or(0);
                        fb.received += live
                            .tokens_received_or_estimate()
                            .map(|(v, _)| v)
                            .unwrap_or(0);
                    }
                } else if row.status.kind == StatusKind::Done
                    || row.status.kind == StatusKind::FailedHandled
                {
                    // A finished prompt's own node may already be
                    // gone from state (a `use` child that declared
                    // `outputs:`) -- its last known counts and end
                    // time still live in `RunModel::step_intervals`
                    // (issue #857's Peak/Largest follow-up).
                    let found = match node {
                        Some(node) => node
                            .completed_at
                            .clone()
                            .map(|end_ts| (end_ts, crate::model::node_tokens(node.meta))),
                        None => model.last_step_interval(&row.path).map(|iv| {
                            (
                                iv.end_ts.clone(),
                                (iv.tokens_sent.unwrap_or(0), iv.tokens_received.unwrap_or(0)),
                            )
                        }),
                    };
                    let Some((end_ts, (sent, received))) = found else {
                        continue;
                    };
                    let Some(offset) = elapsed_offset(&end_ts) else {
                        continue;
                    };
                    let col = col_of(offset);
                    ensure_len(&mut buckets, col + 1);
                    let b = &mut buckets[col];
                    b.sent += sent;
                    b.received += received;
                    b.prompt_count += 1;
                    b.last_ts = Some(end_ts);
                    // `|=`, never `=`: a later successful prompt
                    // sharing this column must never clear a
                    // failure an earlier one already left here.
                    b.failed |= row.status.kind == StatusKind::FailedHandled;
                    marks.entry(col).or_insert(SignalMark::Done);
                    let fcol = col_of_100(offset);
                    ensure_len(&mut fine_buckets, fcol + 1);
                    let fb = &mut fine_buckets[fcol];
                    fb.sent += sent;
                    fb.received += received;
                    fb.failed |= row.status.kind == StatusKind::FailedHandled;
                }
            }
            RowKind::If => {
                let Some(node) = node else { continue };
                if node.branch.is_none() {
                    continue;
                }
                let Some(start_ts) = node.created_at.as_deref() else {
                    continue;
                };
                let Some(offset) = elapsed_offset(start_ts) else {
                    continue;
                };
                marks.insert(col_of(offset), SignalMark::Decision);
            }
            _ => {}
        }
        // The run strip's own error colour (issue #862): every
        // leaf kind's own handled failure marks its column, not
        // only a prompt's -- a failed tool with no tokens of its
        // own would otherwise sit in a column the strip draws
        // blank, its failure never shown at all.
        if row.kind.is_leaf()
            && !matches!(row.kind, RowKind::Prompt | RowKind::Reflector)
            && row.status.kind == StatusKind::FailedHandled
        {
            if let Some(ts) =
                node.and_then(|n| n.completed_at.as_deref().or(n.created_at.as_deref()))
            {
                if let Some(offset) = elapsed_offset(ts) {
                    let col = col_of(offset);
                    ensure_len(&mut buckets, col + 1);
                    buckets[col].failed = true;
                    let fcol = col_of_100(offset);
                    ensure_len(&mut fine_buckets, fcol + 1);
                    fine_buckets[fcol].failed = true;
                }
            }
        }
    }

    // Issue #702's rule 4: an agent's own live totals, each increase
    // RunModel::observe already turned into a sighting at its own
    // observation time (DESIGN.md: never both a running total and a
    // sighting of it in the same column, same as a prompt's live
    // estimate and its own finished figure never overlap) -- unlike
    // a prompt's single Now-column estimate, these are historical and
    // exact, so every sighting lands at its own column, never only
    // at `now_col`, and never marked `live` (an agent's own tokens
    // are the provider's exact count, never a character-count guess).
    let mut agents_by_col: BTreeMap<usize, std::collections::BTreeSet<&str>> = BTreeMap::new();
    for sighting in model.agent_live_sightings() {
        let Some(offset) = elapsed_offset(&sighting.ts) else {
            continue;
        };
        let col = col_of(offset);
        ensure_len(&mut buckets, col + 1);
        let b = &mut buckets[col];
        b.sent += sighting.tokens_sent;
        b.received += sighting.tokens_received;
        b.last_ts = Some(sighting.ts.clone());
        let agents = agents_by_col.entry(col).or_default();
        if agents.insert(sighting.path.as_str()) {
            b.agent_count = agents.len() as u64;
        }
        let fcol = col_of_100(offset);
        ensure_len(&mut fine_buckets, fcol + 1);
        let fb = &mut fine_buckets[fcol];
        fb.sent += sighting.tokens_sent;
        fb.received += sighting.tokens_received;
    }

    let largest_col_sent = fine_buckets.iter().map(|b| b.sent).max().unwrap_or(0);
    let largest_col_received = fine_buckets.iter().map(|b| b.received).max().unwrap_or(0);
    // Issue #862's own run strip and the detail's own coarse-
    // zoom columns: `signal_axis_top`, just below, folds in the
    // zoomed detail's own largest column too -- never only the
    // fine-grained basis above -- so a column several finer
    // bursts merged into at a coarse zoom never clips at full
    // height for exceeding a top only the unzoomed figures set.
    let detail_max_sent = buckets.iter().map(|b| b.sent).max().unwrap_or(0);
    let detail_max_received = buckets.iter().map(|b| b.received).max().unwrap_or(0);
    let sent_axis_top_val = signal_axis_top(
        header
            .history_step_usual
            .values()
            .filter_map(|s| s.tokens_sent_p50)
            .max(),
        largest_col_sent.max(detail_max_sent),
        SIGNAL_LOG_AXIS_FLOOR,
    );
    let received_axis_top_val = signal_axis_top(
        header
            .history_step_usual
            .values()
            .filter_map(|s| s.tokens_received_p50)
            .max(),
        largest_col_received.max(detail_max_received),
        SIGNAL_LOG_AXIS_FLOOR,
    );

    let now_ts = now_col.map(|_| now.to_string());
    let ahead_eta_ts = header.history_eta_ts.clone();

    // §2.2's own step rows: one per top-level entry that has started
    // (`rows`'s own depth-1 slice, in plan order -- never real finish
    // order, which this screen has no Now band to anchor against the
    // way the Tape's own list does), each at its own start column.
    // Issue #690: `rows`/`flat`/`model` shadow to the reconstructed
    // past, local to this block alone -- Readings and the selected
    // step below read the live ones, unaffected. `live_model` keeps
    // the always-live model reachable too: a loop's own dispatch
    // info (`running_or_queued_bound`) comes from `--events`, which
    // the reconstructed model, built from state alone, never
    // replays, so the loop's own concurrency reads from `live_model`
    // even while scrubbed -- a loop's concurrency doesn't change
    // mid-run, so the live model's figure is exactly the past
    // instant's own.
    let live_model = model;
    let (step_rows, burst_labels, ahead_suffix, now_pane) = {
        let rows: &[Row] = scrub_recon
            .as_ref()
            .map(|(r, ..)| r.as_slice())
            .unwrap_or(rows);
        let scrub_flat = scrub_recon.as_ref().map(|(_, m, s)| m.flatten_run_state(s));
        let flat: &BTreeMap<String, NodeMeta> = scrub_flat.as_ref().unwrap_or(flat);
        let model: &RunModel = scrub_recon.as_ref().map(|(_, m, _)| m).unwrap_or(model);
        let state: Option<&Value> = scrub_recon.as_ref().map(|(_, _, s)| s).or(state);
        let top_level: Vec<&Row> = rows.iter().filter(|r| r.depth == 1).collect();
        let started: Vec<&&Row> = top_level
            .iter()
            .filter(|r| !matches!(r.status.kind, StatusKind::Pending | StatusKind::Skipped))
            .collect();
        let mut step_rows = Vec::new();
        for row in &started {
            let Some(node) = flat.get(&row.path) else {
                continue;
            };
            let Some(start_ts) = node.created_at.as_deref() else {
                continue;
            };
            let Some(offset) = elapsed_offset(start_ts) else {
                continue;
            };
            let col = col_of(offset);
            let label = tape_row_label(row, flat, plan);
            let kind = match row.kind {
                RowKind::Prompt | RowKind::Reflector => {
                    // A running prompt's own step row reads its
                    // phase (issue #856's `meta.live.phase`,
                    // "thinking" or "writing") the same way the
                    // Tape's own row does (`tape_running_prompt_
                    // phase_text`) -- only while the row is actually
                    // still running, never off a finished prompt's
                    // own meta, which can still carry a phase from
                    // its last running redraw and must never
                    // override its real tokens/deviation text
                    // below. Absent, or once finished, a prompt's
                    // row reads exactly as it always has, from
                    // whatever tokens/value it has so far.
                    let is_running = matches!(
                        row.status.kind,
                        StatusKind::Running
                            | StatusKind::LikelyRunning
                            | StatusKind::RunningOrQueued
                    );
                    let live = is_running
                        .then(|| {
                            crate::model::prompt_live_figures(
                                Some(node),
                                &row.path,
                                model,
                                cursor_now,
                            )
                        })
                        .flatten()
                        .filter(|live| live.phase.is_some());
                    if let Some(live) = live {
                        let elapsed = live
                            .elapsed_s
                            .map(crate::format::format_duration)
                            .unwrap_or_default();
                        SignalStepKind::Prompt {
                            rest: tape_running_prompt_phase_text(&live, &elapsed, ""),
                        }
                    } else {
                        let (sent, received) = crate::model::node_tokens(node.meta);
                        let total = sent + received;
                        let usual = tape_row_usual_tokens(&row.path, plan, header);
                        let dev = usual
                            .filter(|&u| u > 0)
                            .map(|u| ((total as f64 - u as f64) / u as f64) * 100.0);
                        let reply_words = (!node.value.is_null())
                            .then(|| crate::summary::json_value_summary(node.value, 24))
                            .filter(|v| !v.is_empty());
                        let mut parts = vec![crate::format::format_tokens(total)];
                        if let Some(dev) = dev {
                            parts.push(format!("{dev:+.0}%"));
                        }
                        if let Some(words) = reply_words {
                            parts.push(words);
                        }
                        SignalStepKind::Prompt {
                            rest: parts.join(" \u{b7} "),
                        }
                    }
                }
                RowKind::If => {
                    let prefix = format!("{}.", row.path);
                    let released = rows
                        .iter()
                        .filter(|r| {
                            r.depth == row.depth + 1
                                && r.path.starts_with(&prefix)
                                && !matches!(
                                    r.status.kind,
                                    StatusKind::Pending | StatusKind::Skipped
                                )
                        })
                        .map(|r| {
                            let rn = flat.get(&r.path);
                            let (sent, received) = rn
                                .map(|n| crate::model::node_tokens(n.meta))
                                .unwrap_or((0, 0));
                            let total = sent + received;
                            let usual = tape_row_usual_tokens(&r.path, plan, header);
                            let dev = usual
                                .filter(|&u| u > 0)
                                .map(|u| ((total as f64 - u as f64) / u as f64) * 100.0);
                            SignalReleasedStep {
                                label: r.label.clone(),
                                tokens: (total > 0).then_some(total),
                                dev_pct: dev,
                            }
                        })
                        .collect();
                    // The very next top-level row's own progress, when
                    // it is an already-active loop -- the design's text
                    // never names this, only `run2`'s own frame does.
                    let suffix = top_level
                        .iter()
                        .position(|r| r.path == row.path)
                        .and_then(|idx| top_level.get(idx + 1))
                        .filter(|r| {
                            r.kind == RowKind::Loop
                                && !matches!(
                                    r.status.kind,
                                    StatusKind::Pending | StatusKind::Skipped
                                )
                        })
                        .map(|r| {
                            let (tokens, count) = signal_loop_pass_tokens(&r.path, flat);
                            format!(
                                "\u{b7} {} \u{d7}{count} \u{b7} {}",
                                tape_row_label(r, flat, plan),
                                crate::format::format_tokens(tokens)
                            )
                        })
                        .unwrap_or_default();
                    SignalStepKind::Decision { released, suffix }
                }
                RowKind::Loop => {
                    let is_each = plan.loop_is_each(&row.path) || node.is_each_loop();
                    let is_running = matches!(
                        row.status.kind,
                        StatusKind::Running
                            | StatusKind::LikelyRunning
                            | StatusKind::RunningOrQueued
                    );
                    let total = row.loop_progress.and_then(|p| p.total);
                    let done = row.loop_progress.map(|p| p.done).unwrap_or(0);
                    let status_text = if is_running {
                        let busy = rows
                            .iter()
                            .filter(|r| {
                                r.path.starts_with(&format!("{}.", row.path))
                                    && r.kind.is_leaf()
                                    && matches!(
                                        r.status.kind,
                                        StatusKind::Running
                                            | StatusKind::LikelyRunning
                                            | StatusKind::RunningOrQueued
                                    )
                                    // A running `use` child with a real
                                    // child of its own already discovered
                                    // is a container, not a running leaf
                                    // step of its own (issue #857) -- its
                                    // discovered child is already counted
                                    // here on its own, so counting the
                                    // `use` node too would count the same
                                    // running step twice.
                                    && (r.kind != RowKind::Use
                                        || !rows.iter().any(|other| {
                                            other
                                                .path
                                                .starts_with(&format!("{}.", r.path))
                                        }))
                            })
                            .count() as u64;
                        // A `while` loop's own total is its
                        // `max_iterations` bound, not a known pass count:
                        // only an `each` loop's un-dispatched passes are
                        // a real "Queued" figure.
                        let queued = is_each
                            .then(|| total.map(|t| t.saturating_sub(done).saturating_sub(busy)))
                            .flatten();
                        match queued {
                            Some(queued) => format!("{busy} Running \u{b7} {queued} Queued"),
                            None => format!("{busy} Running"),
                        }
                    } else {
                        // A loop that has finished reads its own exact
                        // pass count (issue #857), a `while` loop's own
                        // `value.iterations` the same way a finished
                        // `each` loop's own full dispatched total does --
                        // never "Running", which a loop that has already
                        // finished can never really be.
                        let finished_while_total = if is_each {
                            None
                        } else if node.completed_at.is_some() {
                            node.value.get("iterations").and_then(Value::as_u64)
                        } else {
                            None
                        };
                        let final_count = finished_while_total.or(total).unwrap_or(done);
                        let (tokens, with_tokens) = signal_loop_pass_tokens(&row.path, flat);
                        if with_tokens > 0 {
                            format!(
                                "{} \u{b7} {}",
                                crate::format::format_pass_count(final_count),
                                crate::format::format_tokens(tokens)
                            )
                        } else {
                            crate::format::format_pass_count(final_count)
                        }
                    };
                    // Issue #862: a finished loop's own row is
                    // drawn whenever its span overlaps the window
                    // at all, the same rule a Tool's own bar
                    // already gets -- never only while its own
                    // start column still does, which left a loop
                    // that finished with its start long since
                    // scrolled out of view undrawn even though its
                    // own end was still in the window.
                    let end_col = (!is_running).then(|| {
                        row.duration_s
                            .map(|d| col + ((d / column_s).round() as usize).max(1) - 1)
                            .unwrap_or(col)
                    });
                    SignalStepKind::Loop {
                        status_text,
                        end_col,
                    }
                }
                _ => {
                    let what = tape_tool_what(row, Some(node), plan, None);
                    let (cmd, duration) = match what.split_once(" \u{b7} ") {
                        Some((d, c)) => (c.to_string(), d.to_string()),
                        None => (String::new(), what),
                    };
                    let text = if cmd.is_empty() {
                        format!("{label} \u{b7} {duration}")
                    } else {
                        format!("{label} \u{b7} {cmd} \u{b7} {duration}")
                    };
                    let end_col = row
                        .duration_s
                        .map(|d| col + ((d / column_s).round() as usize).max(1) - 1)
                        .unwrap_or(col);
                    SignalStepKind::Tool { end_col, text }
                }
            };
            step_rows.push(SignalStepRow {
                path: row.path.clone(),
                label,
                col,
                row_kind: row.kind,
                status: row.status.kind,
                kind,
            });
        }

        // Issue #862's own burst-naming row: a burst from a step
        // inside a loop pass or a `use` child -- anything no row
        // above already names, a top-level prompt's own row and
        // the steps a top-level decision's own row already
        // released both excluded -- gets one here, at its own
        // column. `tui::draw_signal_chart` places these left to
        // right under the time axis, moving a later one right when
        // there is room or dropping the smaller of the two when
        // there is not.
        let mut named_paths: std::collections::HashSet<&str> = std::collections::HashSet::new();
        for row in &started {
            match row.kind {
                RowKind::Prompt | RowKind::Reflector => {
                    named_paths.insert(row.path.as_str());
                }
                RowKind::If => {
                    let prefix = format!("{}.", row.path);
                    for r in rows.iter().filter(|r| {
                        r.depth == row.depth + 1
                            && r.path.starts_with(&prefix)
                            && matches!(r.status.kind, StatusKind::Done | StatusKind::FailedHandled)
                    }) {
                        named_paths.insert(r.path.as_str());
                    }
                    // A decision row that carries the next loop's
                    // own summary as its trailing suffix already
                    // names that loop's own passes' tokens for the
                    // one column the decision itself starts in (a
                    // scripted/instant adapter can land a decision,
                    // its released reply and a loop's first passes
                    // all in the same column) -- a pass that finishes
                    // in a later column is not named by it, and gets
                    // its own burst label.
                    if let Some(if_col) = flat
                        .get(&row.path)
                        .and_then(|n| n.created_at.as_deref())
                        .and_then(elapsed_offset)
                        .map(col_of)
                    {
                        let next_loop = top_level
                            .iter()
                            .position(|r| r.path == row.path)
                            .and_then(|idx| top_level.get(idx + 1))
                            .filter(|r| {
                                r.kind == RowKind::Loop
                                    && !matches!(
                                        r.status.kind,
                                        StatusKind::Pending | StatusKind::Skipped
                                    )
                            });
                        if let Some(loop_row) = next_loop {
                            let loop_prefix = format!("{}.", loop_row.path);
                            for r in rows.iter().filter(|r| {
                                r.path.starts_with(&loop_prefix)
                                    && matches!(r.kind, RowKind::Prompt | RowKind::Reflector)
                            }) {
                                let Some(node) = flat.get(&r.path) else {
                                    continue;
                                };
                                let Some(end_ts) = node.completed_at.as_deref() else {
                                    continue;
                                };
                                let Some(offset) = elapsed_offset(end_ts) else {
                                    continue;
                                };
                                if col_of(offset) == if_col {
                                    named_paths.insert(r.path.as_str());
                                }
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        // Several unnamed bursts sharing one column (rare, but a
        // loop's own passes can finish close enough together to
        // round to the same one): the largest wins the label, the
        // rest become its own trailing ` +N`.
        struct BurstCandidate {
            row_kind: RowKind,
            status: StatusKind,
            label: String,
            ancestor_passes: Vec<(String, u64)>,
            detail: String,
            tokens: u64,
        }
        // Issue #885: a burst's own display name, and the nearest
        // ancestor pass's own loop name and 1-based pass number for
        // the renderer to fall back on once two labels in the same
        // view would otherwise read the same -- the loop nearest
        // the leaf wins, outer loops never consulted once a nearer
        // one has already decided the prefix.
        let burst_label_and_disambiguator =
            |path: &str, bare_name: &str| -> (String, Vec<(String, u64)>) {
                let identity = tape_step_label(model, path, flat.get(path))
                    .unwrap_or_else(|| bare_name.to_string());
                let parts: Vec<&str> = path.split('.').collect();
                // Every ancestor pass, outermost first, for the
                // renderer's own disambiguation within a colliding
                // group of labels (issue #885) -- `i == 0` is
                // skipped, the same as `tape_breadcrumb_segments`,
                // so a run whose own root segment happens to read
                // `iter_N` is never read as a pass.
                let mut passes: Vec<(String, u64)> = Vec::new();
                for (i, seg) in parts.iter().enumerate() {
                    if i == 0 {
                        continue;
                    }
                    if let Some(iteration) = crate::render::pass_index(seg) {
                        passes.push((parts[i - 1].to_string(), iteration + 1));
                    }
                }
                // The nearest ancestor pass that itself carries a
                // label (issue #885: an unlabelled inner pass never
                // hides an outer one's, `roof \u{203a} ask` through
                // an unlabelled inner pass).
                let nearest_pass_label = parts.iter().enumerate().rev().find_map(|(i, seg)| {
                    if i == 0 {
                        return None;
                    }
                    let iteration = crate::render::pass_index(seg)?;
                    let loop_path = parts[..i].join(".");
                    tape_pass_label(model, &loop_path, iteration, flat.get(loop_path.as_str()))
                });
                let label = match nearest_pass_label {
                    Some(pass_label) => format!("{pass_label} \u{203a} {identity}"),
                    None => identity,
                };
                (label, passes)
            };
        let mut by_col: BTreeMap<usize, Vec<BurstCandidate>> = BTreeMap::new();
        for row in rows {
            if !matches!(row.kind, RowKind::Prompt | RowKind::Reflector) {
                continue;
            }
            if named_paths.contains(row.path.as_str()) {
                continue;
            }
            let node = flat.get(&row.path);
            let is_running = matches!(
                row.status.kind,
                StatusKind::Running | StatusKind::LikelyRunning | StatusKind::RunningOrQueued
            );
            let (burst_col, tokens, detail) = if is_running {
                let Some(node) = node else { continue };
                let Some(now_col) = now_col else { continue };
                let Some(live) =
                    crate::model::prompt_live_figures(Some(node), &row.path, model, now)
                else {
                    continue;
                };
                let sent = live.tokens_sent_or_estimate().map(|(v, _)| v).unwrap_or(0);
                let received = live
                    .tokens_received_or_estimate()
                    .map(|(v, _)| v)
                    .unwrap_or(0);
                let live_phase = node
                    .meta
                    .get("live")
                    .and_then(|l| l.get("phase"))
                    .and_then(Value::as_str);
                let detail = match live_phase {
                    Some(phase) => {
                        let elapsed_s = node
                            .created_at
                            .as_deref()
                            .and_then(|s| crate::observe::duration_seconds(s, cursor_now));
                        let elapsed_text = elapsed_s
                            .map(crate::format::format_duration)
                            .unwrap_or_default();
                        format!("{phase} {elapsed_text}")
                    }
                    None => crate::format::format_tokens(sent + received),
                };
                (now_col, sent + received, detail)
            } else if matches!(
                row.status.kind,
                StatusKind::Done | StatusKind::FailedHandled
            ) {
                // A finished burst's own node may already be gone
                // from state (a `use` child with `outputs:`) --
                // its last known counts and end time still live in
                // `RunModel::step_intervals`, the same fallback the
                // strip's own buckets above already read.
                let found = match node {
                    Some(node) => node
                        .completed_at
                        .as_deref()
                        .map(|end_ts| (end_ts.to_string(), crate::model::node_tokens(node.meta))),
                    None => model.last_step_interval(&row.path).map(|iv| {
                        (
                            iv.end_ts.clone(),
                            (iv.tokens_sent.unwrap_or(0), iv.tokens_received.unwrap_or(0)),
                        )
                    }),
                };
                let Some((end_ts, (sent, received))) = found else {
                    continue;
                };
                let Some(offset) = elapsed_offset(&end_ts) else {
                    continue;
                };
                let total = sent + received;
                (col_of(offset), total, crate::format::format_tokens(total))
            } else {
                continue;
            };
            let (label, ancestor_passes) = burst_label_and_disambiguator(&row.path, &row.label);
            by_col.entry(burst_col).or_default().push(BurstCandidate {
                row_kind: row.kind,
                status: row.status.kind,
                label,
                ancestor_passes,
                detail,
                tokens,
            });
        }
        let mut burst_labels: Vec<SignalBurstLabel> = by_col
            .into_iter()
            .map(|(col, mut items)| {
                items.sort_by_key(|c| std::cmp::Reverse(c.tokens));
                let winner = items.remove(0);
                SignalBurstLabel {
                    col,
                    row_kind: winner.row_kind,
                    status: winner.status,
                    label: winner.label,
                    ancestor_passes: winner.ancestor_passes,
                    detail: winner.detail,
                    tokens: winner.tokens,
                    extra: items.len() as u64,
                }
            })
            .collect();
        burst_labels.sort_by_key(|b| b.col);

        // The faint plan-ahead list trailing the last step row: the
        // last started top-level row's own loop, if any, names its own
        // next undispatched pass first; then every top-level row still
        // ahead, in plan order; then `■ End` while the run is live.
        let last_started = started.last().copied();
        let mut ahead_items: Vec<String> = Vec::new();
        if let Some(row) = last_started {
            if row.kind == RowKind::Loop {
                let busy = rows
                    .iter()
                    .filter(|r| {
                        r.path.starts_with(&format!("{}.", row.path))
                            // Issue #857: a slot (or a busy pass, here) is
                            // a leaf step that is running -- a container, a `use`
                            // with real children included, is never one, whatever
                            // its own `RowKind` is.
                            && r.kind.is_leaf()
                            && !r.has_children
                            && matches!(
                                r.status.kind,
                                StatusKind::Running
                                    | StatusKind::LikelyRunning
                                    | StatusKind::RunningOrQueued
                            )
                    })
                    .count() as u64;
                let done = row.loop_progress.map(|p| p.done).unwrap_or(0);
                let total = row.loop_progress.and_then(|p| p.total);
                // Only an `each` loop's own total is a real pass
                // count (issue #857): a `while` loop's
                // own total is its `max_iterations` bound, and
                // whether it runs a next pass at all is still
                // undecided, so it gets no "next pass" hint here.
                if (plan.loop_is_each(&row.path)
                    || flat.get(&row.path).is_some_and(NodeMeta::is_each_loop))
                    && total.is_none_or(|t| done + busy < t)
                {
                    ahead_items.push(format!("iter_{}", done + busy));
                }
            }
        }
        for row in top_level
            .iter()
            .filter(|r| matches!(r.status.kind, StatusKind::Pending | StatusKind::Skipped))
        {
            ahead_items.push(tape_row_label(row, flat, plan));
        }
        // Issue #690: scrubbed back to before the run's own real end,
        // it hadn't ended yet as of the cutoff either -- `■ End` reads
        // whether the run had ended *by the cutoff*, not whether it
        // has since, on the live clock.
        let ended_by_now = header
            .run_end_ts
            .as_deref()
            .is_some_and(|end| scrub_cutoff.as_deref().is_none_or(|cutoff| end <= cutoff));
        let ahead_suffix = if ahead_items.is_empty() {
            (!ended_by_now).then(|| "\u{25a0} End".to_string())
        } else {
            let mut text = ahead_items
                .iter()
                .map(|i| format!("\u{b7} {i}"))
                .collect::<Vec<_>>()
                .join("   ");
            if !ended_by_now {
                text.push_str("   \u{25a0} End");
            }
            Some(text)
        };

        // The Now pane. Issue #690: a loop still `Pending` (not yet
        // dispatched at all) is `!= Done` too -- without this, the
        // title read `0 of 0 Slots Busy` before any loop had even
        // started, rather than naming what the run actually runs.
        let running_loops: Vec<&Row> = top_level
            .iter()
            .filter(|r| {
                r.kind == RowKind::Loop
                    && matches!(
                        r.status.kind,
                        StatusKind::Running
                            | StatusKind::LikelyRunning
                            | StatusKind::RunningOrQueued
                    )
            })
            .copied()
            .collect();
        let slots_text = running_loops.first().map(|loop_row| {
            let prefix = format!("{}.", loop_row.path);
            let busy = rows
                .iter()
                .filter(|r| {
                    r.path.starts_with(&prefix)
                        // Issue #857: a slot is a leaf step that is
                        // running -- a container (a `use` with real children
                        // included) is never one.
                        && r.kind.is_leaf()
                        && !r.has_children
                        && matches!(
                            r.status.kind,
                            StatusKind::Running
                                | StatusKind::LikelyRunning
                                | StatusKind::RunningOrQueued
                        )
                })
                .count() as u64;
            let slots = model
                .running_or_queued_bound(&loop_row.path)
                .or_else(|| live_model.running_or_queued_bound(&loop_row.path))
                .unwrap_or(busy);
            format!("{busy} of {slots} Slots Busy")
        });
        let mut running = Vec::new();
        let mut per_loop_slot: BTreeMap<String, u64> = BTreeMap::new();
        for row in rows.iter().filter(|r| {
            // Issue #857: a container is never listed as
            // a slot of its own, whatever its `RowKind` is.
            r.kind.is_leaf()
                && !r.has_children
                && matches!(
                    r.status.kind,
                    StatusKind::Running | StatusKind::LikelyRunning | StatusKind::RunningOrQueued
                )
        }) {
            let (what, _, _) = tape_row_content(row, flat, plan, model, state, false, false, now);
            let loop_path = running_loops
                .iter()
                .find(|l| row.path.starts_with(&format!("{}.", l.path)))
                .map(|l| l.path.clone());
            let slot = loop_path.map(|lp| {
                let n = per_loop_slot.entry(lp).or_insert(0);
                *n += 1;
                *n
            });
            running.push(SignalRunningRow {
                path: row.path.clone(),
                label: signal_breadcrumb(&row.path),
                what,
                slot,
            });
        }
        // A pass not yet dispatched (`iter_2`, say) has no row of its
        // own in `rows` at all, only once it starts -- the same gap
        // `build_tape`'s own `missing_loop_pass_rows` fills in for the
        // Tape's list, needed here for "waits for a slot" and "Next
        // Signal" to see an undispatched pass's own leaves too.
        let extra_rows = crate::render::missing_loop_pass_rows(rows, flat, plan, state);
        let augmented: Vec<&Row> = rows
            .iter()
            .chain(extra_rows.iter().map(|(_, r)| r))
            .collect();

        let mut waiting = Vec::new();
        for loop_row in &running_loops {
            let prefix = format!("{}.", loop_row.path);
            // The pass itself never gets a row of its own (only its own
            // leaves do) -- the first pending leaf under a queued pass
            // names it, its own breadcrumb cut back to the pass
            // (`drafts › iter_2`, never drilling into the leaf).
            if let Some(next) = augmented.iter().find(|r| {
                r.path.starts_with(&prefix)
                    && tape_row_is_under_a_queued_pass(&r.path)
                    && r.status.kind == StatusKind::Pending
            }) {
                if let Some(pass_path) = signal_pass_path(&next.path) {
                    waiting.push((signal_breadcrumb(pass_path), "waits for a slot".to_string()));
                }
            }
        }
        let loop_summary = running_loops.first().map(|loop_row| {
            let done = loop_row.loop_progress.map(|p| p.done).unwrap_or(0);
            let total = loop_row.loop_progress.and_then(|p| p.total);
            let (tokens, count) = signal_loop_pass_tokens(&loop_row.path, flat);
            let per_pass = match tokens.checked_div(count) {
                Some(avg) => format!(" \u{b7} {} per pass", crate::format::format_tokens(avg)),
                None => String::new(),
            };
            // A `while` loop's own total is its `max_iterations`
            // bound, not a known pass count (issue #857): it reads as
            // the pass it is on, of up to that bound,
            // never a done/total count that implies passes beyond the
            // current one are already queued to run.
            let text = if plan.loop_is_each(&loop_row.path)
                || flat.get(&loop_row.path).is_some_and(NodeMeta::is_each_loop)
            {
                let passes =
                    total.map_or_else(|| "? passes".to_string(), crate::format::format_pass_count);
                format!("{done} of {passes}{per_pass}")
            } else {
                let prefix = format!("{}.", loop_row.path);
                let busy = rows
                    .iter()
                    .filter(|r| {
                        r.path.starts_with(&prefix)
                            && r.kind.is_leaf()
                            && !r.has_children
                            && matches!(
                                r.status.kind,
                                StatusKind::Running
                                    | StatusKind::LikelyRunning
                                    | StatusKind::RunningOrQueued
                            )
                    })
                    .count() as u64;
                let current = (done + busy).clamp(1, total.unwrap_or(1).max(1));
                match total {
                    Some(total) => format!("pass {current} of up to {total}{per_pass}"),
                    None => format!("pass {current}{per_pass}"),
                }
            };
            (tape_row_label(loop_row, flat, plan), text)
        });

        // Issue #690: while scrubbed, Last Burst only looks at the
        // columns up to the cursor, and its own age is the cutoff's
        // own distance, never the live clock's -- the same "as of
        // that instant" rule Readings' own Peak/Largest/Quiet follow.
        let last_burst_idx = buckets
            .iter()
            .take(cursor.map(|c| (c + 1).min(buckets.len())).unwrap_or(0))
            .enumerate()
            .rev()
            .find(|(_, b)| b.sent + b.received > 0)
            .map(|(i, _)| i);
        let last_burst = last_burst_idx.and_then(|i| {
            let b = &buckets[i];
            let ts = b.last_ts.as_deref()?;
            let age = duration_seconds(ts, cursor_now)?;
            let plural =
                |n: u64, word: &str| format!("{n} {word}{}", if n == 1 { "" } else { "s" });
            // An agent's tokens arrive as sightings rather than a prompt's
            // end, so a burst names what it was made of.
            let what = match (b.prompt_count, b.agent_count) {
                (_, 0) => plural(b.prompt_count, "prompt"),
                (0, agents) => plural(agents, "agent"),
                (prompts, agents) => format!(
                    "{} and {}",
                    plural(prompts, "prompt"),
                    plural(agents, "agent")
                ),
            };
            Some(format!(
                "{} ago \u{b7} \u{2191}{} \u{2193}{} \u{b7} {what} in one step",
                crate::format::format_duration(age),
                crate::format::format_tokens_arrow(b.sent),
                crate::format::format_tokens_arrow(b.received),
            ))
        });
        // An undispatched pass's own leaf (an `extra_rows` entry)
        // always precedes a later top-level sibling in real plan order
        // (its own loop is already running), so it's checked first --
        // `rows` alone would read a top-level row like `summary` as
        // "next" instead, skipping over the loop's own queued pass
        // entirely (`augmented`'s own chained order is append-only, not
        // plan order).
        let is_pending_prompt = |r: &&Row| {
            matches!(r.kind, RowKind::Prompt | RowKind::Reflector)
                && r.status.kind == StatusKind::Pending
        };
        let next_signal_row = extra_rows
            .iter()
            .map(|(_, r)| r)
            .find(|r| is_pending_prompt(r))
            .or_else(|| rows.iter().find(is_pending_prompt));
        let next_signal = next_signal_row.map(|r| {
            let queued = tape_row_is_under_a_queued_pass(&r.path)
                && running_loops
                    .iter()
                    .any(|l| r.path.starts_with(&format!("{}.", l.path)));
            let qualifier = if queued { "next slot" } else { "queued" };
            let usual = tape_row_usual_tokens(&r.path, plan, header);
            let usual_text = usual
                .map(|u| format!(" \u{b7} usually {}", crate::format::format_tokens(u)))
                .unwrap_or_default();
            format!(
                "{} \u{b7} {qualifier}{usual_text}",
                tape_row_label(r, flat, plan)
            )
        });
        (
            step_rows,
            burst_labels,
            ahead_suffix,
            SignalNowPane {
                slots_text,
                running,
                waiting,
                loop_summary,
                last_burst,
                next_signal,
            },
        )
    };

    // Readings: Peak, Largest and Quiet read only up to the cursor's
    // own column (Now's, when not scrubbed), the same moment the
    // trace itself stops drawing at. Sent and Received instead always
    // read the Totals row's own figure (`header.tokens_sent`/`_
    // received` plus their own live estimate), never cut at the
    // scrub cursor and never only the trace's own columns summed, so
    // they never under-count a step whose tokens never earned a
    // column of their own -- a model-mode `if`'s own tokens, an
    // unnamed loop's earlier passes, a `use` child's effects, or a
    // finished agent session osi never saw running. `sent_live`/
    // `received_live` mark whether either side still has a live part
    // in it, the same way the Totals row's own headline does, so a
    // front end can draw the `≈` marker and the faint style for
    // exactly as long as that holds.
    let cursor_buckets = &buckets[..cursor.map(|c| (c + 1).min(buckets.len())).unwrap_or(0)];
    let sent_sum = header.tokens_sent + header.tokens_sent_live_estimate;
    let received_sum = header.tokens_received + header.tokens_received_live_estimate;
    let sent_live = header.tokens_sent_live_estimate > 0;
    let received_live = header.tokens_received_live_estimate > 0;
    let ratio =
        (received_sum > 0).then(|| (sent_sum as f64 / received_sum as f64 * 10.0).round() / 10.0);
    let peak = cursor_buckets
        .iter()
        .filter(|b| b.sent > 0)
        .max_by_key(|b| b.sent)
        .and_then(|b| Some((b.sent, b.last_ts.clone()?)));
    // Issue #702: a finished agent session (`RowKind::Tool`) counts
    // toward Largest the same way a finished prompt already does --
    // an ordinary tool row never has any tokens of its own, so this
    // wider filter costs nothing for a run with no agent at all (the
    // `total == 0` guard below skips it just the same).
    let mut largest: Option<(String, u64)> = None;
    let largest_kinds = [RowKind::Prompt, RowKind::Reflector, RowKind::Tool];
    for row in rows.iter().filter(|r| largest_kinds.contains(&r.kind)) {
        // A finished step's own node may already be gone from state
        // (a `use` child that declared `outputs:`) -- its last known
        // end time and counts still live in `RunModel::step_intervals`
        // (issue #857's Largest follow-up).
        let found = match flat.get(&row.path) {
            Some(node) => node
                .completed_at
                .clone()
                .map(|end_ts| (end_ts, crate::model::node_tokens(node.meta))),
            None => model.last_step_interval(&row.path).map(|iv| {
                (
                    iv.end_ts.clone(),
                    (iv.tokens_sent.unwrap_or(0), iv.tokens_received.unwrap_or(0)),
                )
            }),
        };
        let Some((end_ts, (sent, received))) = found else {
            continue;
        };
        let in_view = elapsed_offset(&end_ts)
            .map(col_of)
            .is_some_and(|c| cursor.is_none_or(|cur| c <= cur));
        if !in_view {
            continue;
        }
        let total = sent + received;
        if total == 0 {
            continue;
        }
        if largest.as_ref().is_none_or(|(_, t)| total > *t) {
            largest = Some((tape_row_label(row, flat, plan), total));
        }
    }
    let cursor_burst_idx = cursor_buckets
        .iter()
        .enumerate()
        .rev()
        .find(|(_, b)| b.sent + b.received > 0)
        .map(|(i, _)| i);
    let quiet_s = cursor_burst_idx
        .and_then(|i| cursor_buckets[i].last_ts.as_deref())
        .and_then(|ts| duration_seconds(ts, cursor_now));

    let largest_usual_step = header
        .history_step_usual
        .values()
        .filter_map(|s| s.tokens_p50)
        .max();
    let unit = tape_unit(largest_usual_step);

    // §4's own "opens the step under the cursor": while actually
    // scrubbing (`cursor_col` itself `Some`), the step row with the
    // greatest start column at or before the cursor is whichever
    // step the cursor is sitting over -- issue #704 rule 2's own
    // "the selection follows the effect under the cursor". Not
    // scrubbing, the shared selection already names the step
    // directly (`selection_col` above is exactly its own column), so
    // this reads it the same direct way every other screen's own
    // `selected` does, with the nearest-column lookup only as a
    // fallback for a `selected_path` this screen doesn't resolve
    // (Starting, say, before anything names one).
    let step_under_cursor = || {
        cursor
            .and_then(|c| {
                step_rows
                    .iter()
                    .filter(|r| r.col <= c)
                    .max_by_key(|r| r.col)
            })
            .and_then(|r| rows.iter().find(|row| row.path == r.path))
    };
    let selected_row = if cursor_col.is_none() {
        selected_path
            .and_then(find_selected_row)
            .or_else(step_under_cursor)
    } else {
        step_under_cursor()
    };
    let selected = selected_row.map(|row| {
        build_focused_step(
            row,
            flat,
            plan,
            model,
            state,
            now,
            header.run_end_ts.as_deref(),
            header,
        )
    });

    SignalScreen {
        model_label,
        column_ms,
        sent_axis_top: sent_axis_top_val,
        received_axis_top: received_axis_top_val,
        largest_col_sent,
        largest_col_received,
        buckets,
        fine_buckets,
        marks: marks.into_iter().collect(),
        now_col,
        now_ts,
        now_elapsed_s: now_offset,
        cursor_col: cursor,
        ahead_eta_ts,
        step_rows,
        burst_labels,
        tile_finished_labels: Vec::new(),
        tile_now_slots_text: None,
        tile_now_running: Vec::new(),
        tile_now_ahead: Vec::new(),
        ahead_suffix,
        now_pane,
        readings: SignalReadings {
            sent: sent_sum,
            received: received_sum,
            sent_live,
            received_live,
            tokens_cached_in: header.tokens_cached_in,
            ratio,
            peak,
            largest,
            quiet_s,
        },
        unit,
        selected,
        usual_so_far_tokens: {
            let sum: u64 = rows
                .iter()
                .filter(|r| !matches!(r.status.kind, StatusKind::Pending | StatusKind::Skipped))
                .filter_map(|r| tape_row_usual_tokens(&r.path, plan, header))
                .sum();
            (sum > 0).then_some(sum)
        },
        last_finished: last_finished_row(rows, flat, plan, model, state, run_start),
        head: build_run_head(run_start, header, rows, flat),
    }
}

/// A decision row's own detail, for the selected pane when the
/// flow pane's own selection is a `◆`/untaken-branch row rather than
/// an ordinary step (issue #635: "a decision row shows its condition,
/// its mode, the branch it took, and the model's answer for a
/// model-mode condition").
/// A selected decision station's own detail (DESIGN.md §2.3): its
/// condition, the branch it took, and the model's own answer for a
/// model-mode condition.
#[derive(Debug, Clone, PartialEq)]
pub struct SelectedDecision {
    pub label: String,
    pub condition: Option<crate::plan::ConditionInfo>,
    pub branch: Option<String>,
    pub inferred: bool,
    pub nothing_ran: bool,
    pub answer: Option<String>,
    /// Why an *inferred* decision read the branch it did (`None` for
    /// a named one, whose `meta.branch` is exact and needs no
    /// explaining) -- an unnamed `if` has no event of its own to
    /// point at, only which side's own steps actually started.
    pub inferred_evidence: Option<String>,
}

/// One named step inside the selected pass (DESIGN.md §2.3's
/// `Pass 1 · cats · Selected` pane): `Draft` -- a capitalised step
/// name, its own status, tokens and deviation, and (once done) what
/// it produced.
#[derive(Debug, Clone, PartialEq)]
pub struct SelectedPassStep {
    pub label: String,
    pub kind: RowKind,
    pub status: RowStatus,
    pub sent: u64,
    pub received: u64,
    /// Issue #627/#780's cached input, summed over this step's own
    /// subtree the same way `sent`/`received` are -- `None` with
    /// nothing reported.
    pub cached_in: Option<u64>,
    pub usual: Option<u64>,
    pub produced: Option<String>,
    /// A loop step's own pass count (DESIGN.md §6.3g: `⟳ pass 1 of
    /// 3`), [`crate::level::loop_progress_count_text`]'s own text --
    /// `None` for a prompt step, whose own tokens stand in its place.
    pub loop_count_text: Option<String>,
}

/// The selected loop pass (DESIGN.md §2.3, §5's "the selected pass
/// or station pane"): `index`/`label` name it (`Pass 1 · cats`),
/// `active_*`/`slot` describe whichever of its own steps is
/// currently live (or, once the pass has finished, its own last
/// step) for the Status line, and `steps` is every prompt the pass
/// ran, for its own named row and the Produced text.
#[derive(Debug, Clone, PartialEq)]
pub struct SelectedPass {
    pub index: usize,
    /// The pass's own label, or the `each` item it ran for; `None`
    /// with neither, and the title reads the pass number alone.
    pub label: Option<String>,
    /// A selected lane's own title (DESIGN.md §6.3g) -- the
    /// branch's own name, standing in for `Pass N · label` whole,
    /// never combined with it. `None` for an actual loop pass, whose
    /// title keeps reading `Pass N · label` as it always has.
    pub lane_title: Option<String>,
    pub active_label: String,
    pub active_status: RowStatus,
    pub active_elapsed_s: Option<f64>,
    pub slot: Option<usize>,
    pub steps: Vec<SelectedPassStep>,
}

/// Screen 2's own model (issue #691, part 3 of #677) -- built only
/// while the Flow screen is actually on display, the same
/// performance rule the Store screen's own model follows for screen
/// 3 (`store::build_store`). `rail` is [`crate::rail::build_rail`]'s own output; `story` is
/// `crate::flow::build_story`'s; `selected_pass`/`selected_step` pick
/// whichever of the two the current selection actually is -- never
/// both, a loop pass and a plain station are never the same
/// selection at once.
#[derive(Debug, Clone, PartialEq)]
pub struct FlowScreen {
    /// The All screen's own tile keeps reading this -- the whole
    /// plan flattened onto one rail, built by [`crate::rail::
    /// build_rail`] exactly as it always has (issue #863's own level
    /// never applies there).
    pub rail: crate::rail::Rail,
    /// The level the track draws: the run's own while following,
    /// else the one `enter` or `esc` left it at.
    pub level: String,
    /// The level's phases, and the running one opened below them.
    pub track: crate::track::Track,
    /// The breadcrumb above the rail (`oscilloscope_core::level::
    /// breadcrumb`): every loop strictly between the run's own root
    /// and `level`.
    pub breadcrumb: Vec<String>,
    /// The indicator row's own ends at `level` (DESIGN.md §6.3g): at
    /// the run's own root, `(None, None)` -- the indicator falls
    /// back to `Start`/`End` on its own; at a level inside a
    /// sequential loop, the neighbouring passes' own labels, `None`
    /// on a side that has none.
    pub level_neighbours: (Option<String>, Option<String>),
    pub unit: u64,
    pub story: Vec<crate::flow::StoryEntry>,
    pub selected_pass: Option<SelectedPass>,
    pub selected_decision: Option<SelectedDecision>,
    pub selected_step: Option<FocusedStep>,
    /// §3.2's status line: the newest finished step, shared with
    /// the Signal's own -- read only in [`TapeHead::Normal`]; the
    /// Starting/Ended/Failed states read `head` instead, the same
    /// shared chrome the Tape's own status line builder reads.
    pub last_finished: Option<SignalLastFinished>,
    /// The Starting/Normal/Ended/Failed head rule (`build_run_head`),
    /// shared chrome with the Tape's own status line.
    pub head: TapeHead,
    /// The Totals row's own deviation (§3.3): the sum of every
    /// row's usual tokens that has actually run so far, same as the
    /// Tape's own -- comparing against the whole run's eventual
    /// usual instead would read wildly off on any partial run.
    pub usual_so_far_tokens: Option<u64>,
}

/// The first pass of the first loop that is either running or, with
/// nothing running, simply first in plan order -- the rail's own
/// default selection (DESIGN.md's own frames: `Pass 1 · cats` is
/// selected with no explicit selection at all).
/// A loop's own story entry (DESIGN.md §2.3: `⟳ drafts · 3 passes
/// · 2 wide`) -- `--log` has no such line (a loop writes no event
/// of its own for *starting*), so this synthesises one, the same
/// way an unnamed `if`'s own inferred decision already is.
fn loop_story_lines(
    rows: &[Row],
    flat: &BTreeMap<String, NodeMeta>,
    plan: &PlanTree,
    model: &RunModel,
) -> Vec<crate::diff::LogLine> {
    rows.iter()
        .filter(|r| r.kind == RowKind::Loop)
        .filter_map(|r| {
            let total = r.loop_progress.and_then(|p| p.total)?;
            let node = flat.get(&r.path);
            let ts = node.and_then(|n| n.created_at.clone());
            // DESIGN.md §6.3g: a loop or a decision inside a pass or
            // a branch is named with its own parents down to (never
            // including) the nearest enclosing parallel section's own
            // host -- a loop pass or a parallel section's own lane,
            // both told by `is_parallel_section`, same as a plain
            // loop was before this named a tree dynamic's branches
            // too. A top-level loop's own name is unchanged, with no
            // enclosing section to strip.
            let name = rows
                .iter()
                .filter(|a| {
                    a.path != r.path
                        && crate::level::is_under(&a.path, &r.path)
                        && (a.kind == RowKind::Loop || crate::level::is_parallel_section(a, plan))
                })
                .max_by_key(|a| a.path.len())
                .map(|anc| crate::format::path_breadcrumb_relative_to(&r.path, &anc.path))
                .unwrap_or_else(|| r.label.clone());
            // Issue #857: a `while` loop's own total
            // is its `max_iterations` bound, not a known pass count,
            // and its own width is always 1 (it is always chain flow).
            // The plan may have no loop entry at all for this path;
            // the node's own `meta.mode` is the fallback.
            let is_each =
                plan.loop_is_each(&r.path) || flat.get(&r.path).is_some_and(NodeMeta::is_each_loop);
            // A finished `while` loop's own `value.iterations` is the
            // exact pass count it actually ran -- it then reads the
            // same way a finished `each` loop does.
            let finished_while_total = (!is_each)
                .then(|| node.filter(|n| n.completed_at.is_some()))
                .flatten()
                .and_then(|n| n.value.get("iterations"))
                .and_then(Value::as_u64);
            // DESIGN.md §6.3g: "a sequential loop's line says
            // nothing about width" -- only a tree-flowed loop's own
            // line ever reads a width at all; `loop_wide` itself
            // still reads `Some(1)` for a chain loop (callers that
            // draw a lane per slot need that), which the Story line
            // never repeats back as if it meant something.
            let is_tree = matches!(
                plan.loop_flow_and_concurrency(&r.path),
                Some((Flow::Tree, _))
            );
            let text = if is_each || finished_while_total.is_some() {
                let total = finished_while_total.unwrap_or(total);
                let passes = crate::format::format_pass_count(total);
                match is_tree
                    .then(|| model.loop_wide(plan, &r.path, total, is_each))
                    .flatten()
                {
                    Some(wide) => format!("⟳ {name} · {passes} · {wide} wide"),
                    None => format!("⟳ {name} · {passes}"),
                }
            } else {
                let (done, busy) = tape_loop_pass_counts(rows, &r.path);
                let current = (done + busy).clamp(1, total.max(1));
                format!("⟳ {name} · pass {current} of up to {total}")
            };
            Some(crate::diff::LogLine {
                ts,
                text,
                kind: crate::diff::LogKind::Progress,
                path: Some(r.path.clone()),
            })
        })
        .collect()
}

/// The pass the Flow's Selected pane falls back to: the pass that is
/// running (itself, or any step inside it), else the first pass. A
/// pass is told by its path (`crate::rail::is_pass_row_path`), never
/// by `RowKind::Pass`: a pass whose body is a single unnamed `if`
/// carries that op's kind and a `Pending` status on its own row while
/// its steps run underneath.
pub(crate) fn default_pass_path(rows: &[Row]) -> Option<&str> {
    let live = |r: &Row| {
        matches!(
            r.status.kind,
            StatusKind::Running | StatusKind::LikelyRunning | StatusKind::RunningOrQueued
        )
    };
    let passes = || {
        rows.iter()
            .filter(|r| crate::rail::is_pass_row_path(&r.path))
    };
    let running = passes().find(|p| {
        live(p)
            || rows
                .iter()
                .any(|c| c.path.starts_with(&format!("{}.", p.path)) && live(c))
    });
    running.or_else(|| passes().next()).map(|r| r.path.as_str())
}

/// Issue #703's own rule 5: while following, the Selected pane lands
/// on whichever prompt or tool station is actually running --
/// `None` when that running step is itself inside a loop pass
/// (`default_pass_path`'s own rule already lands on the pass that
/// contains it, which the caller falls back to), or when nothing is
/// running at all (the same fallback then lands on the first pass,
/// or on nothing).
pub fn default_follow_path(rows: &[Row]) -> Option<&str> {
    let live = |r: &Row| {
        matches!(
            r.status.kind,
            StatusKind::Running | StatusKind::LikelyRunning | StatusKind::RunningOrQueued
        )
    };
    let running = rows.iter().find(|r| {
        live(r) && matches!(r.kind, RowKind::Prompt | RowKind::Reflector | RowKind::Tool)
    })?;
    if tape_row_is_under_a_queued_pass(&running.path) {
        return None;
    }
    Some(running.path.as_str())
}

fn capitalize(label: &str) -> String {
    let mut chars = label.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

#[allow(clippy::too_many_arguments)]
fn build_selected_pass(
    pass_path: &str,
    rows: &[Row],
    flat: &BTreeMap<String, NodeMeta>,
    plan: &PlanTree,
    model: &RunModel,
    header: &Header,
    state: Option<&Value>,
) -> Option<SelectedPass> {
    let pass_row = rows.iter().find(|r| r.path == pass_path)?;
    let loop_path = pass_path.rsplit_once('.').map(|(p, _)| p)?;
    let index_str = pass_path.rsplit('.').next()?.strip_prefix("iter_")?;
    let pass_index: u64 = index_str.parse().ok()?;
    let label = tape_pass_label(model, loop_path, pass_index, flat.get(loop_path))
        .or_else(|| crate::rail::pass_each_value(loop_path, pass_index, plan, state))
        .filter(|label| !label.eq_ignore_ascii_case(&format!("pass {}", pass_index + 1)));
    let children: Vec<&Row> = rows
        .iter()
        .filter(|r| r.depth == pass_row.depth + 1 && r.path.starts_with(&format!("{pass_path}.")))
        .collect();
    let active = children
        .iter()
        .find(|r| {
            matches!(
                r.status.kind,
                StatusKind::Running | StatusKind::LikelyRunning | StatusKind::RunningOrQueued
            )
        })
        .or_else(|| children.last())
        .copied();
    let slot = active.and_then(|active| {
        if active.status.kind != StatusKind::Running {
            return None;
        }
        let siblings: Vec<&Row> = rows
            .iter()
            .filter(|r| {
                crate::rail::is_pass_row_path(&r.path)
                    && r.path.starts_with(&format!("{loop_path}."))
                    && r.status.kind == StatusKind::Running
            })
            .collect();
        let mut ordered: Vec<(&str, Option<String>)> = siblings
            .iter()
            .map(|r| {
                (
                    r.path.as_str(),
                    flat.get(&r.path).and_then(|n| n.created_at.clone()),
                )
            })
            .collect();
        ordered.sort_by(|a, b| a.1.cmp(&b.1));
        ordered
            .iter()
            .position(|(p, _)| *p == pass_path)
            .map(|i| i + 1)
    });
    let steps = selected_pass_steps(&children, flat, plan, header);
    Some(SelectedPass {
        index: (pass_index + 1) as usize,
        label,
        lane_title: None,
        active_label: active.map(|r| r.label.clone()).unwrap_or_default(),
        active_status: active.map(|r| r.status.clone()).unwrap_or(RowStatus {
            kind: StatusKind::Pending,
            skip_reason: None,
            retrying: false,
        }),
        active_elapsed_s: active.and_then(|r| r.duration_s),
        slot,
        steps,
    })
}

/// [`build_selected_pass`]'s and [`build_selected_lane`]'s
/// shared per-step list: a prompt reads its own tokens and produced
/// text, as it always has; a loop reads its own pass count instead
/// (DESIGN.md §6.3g: `⟳ pass 1 of 3`) -- neither has the other's.
fn selected_pass_steps(
    children: &[&Row],
    flat: &BTreeMap<String, NodeMeta>,
    plan: &PlanTree,
    header: &Header,
) -> Vec<SelectedPassStep> {
    children
        .iter()
        .filter(|r| matches!(r.kind, RowKind::Prompt | RowKind::Loop))
        .map(|r| {
            if r.kind == RowKind::Loop {
                return SelectedPassStep {
                    label: capitalize(&r.label),
                    kind: RowKind::Loop,
                    status: r.status.clone(),
                    sent: 0,
                    received: 0,
                    cached_in: None,
                    usual: None,
                    produced: None,
                    loop_count_text: Some(crate::level::loop_progress_count_text(r, flat, plan)),
                };
            }
            let (sent, received) = crate::model::subtree_tokens(&r.path, flat);
            let cached_in = crate::model::subtree_cached_tokens(&r.path, flat);
            let usual = tape_row_usual_tokens(&r.path, plan, header);
            let produced = flat.get(&r.path).and_then(|n| {
                if crate::summary::is_json_shaped(n.value) {
                    let summary = crate::summary::json_value_summary(n.value, 24);
                    (!summary.is_empty()).then_some(summary)
                } else {
                    n.value.as_str().map(str::to_string)
                }
            });
            SelectedPassStep {
                label: capitalize(&r.label),
                kind: RowKind::Prompt,
                status: r.status.clone(),
                sent,
                received,
                cached_in,
                usual,
                produced,
                loop_count_text: None,
            }
        })
        .collect()
}

/// A selected lane's own pane (DESIGN.md §6.3g) -- `lane_path` is the branch's or pass's own row, directly (never an
/// `iter_N` path parsed back into a loop and an index, the way
/// [`build_selected_pass`] reads an actual loop pass); `lane_name` is
/// whatever the lane's own row already reads (the branch's plan
/// name, or a tree loop's own `pass N`), standing in for the title's
/// whole `Pass N · label` rather than extending it.
fn build_selected_lane(
    lane_path: &str,
    lane_name: &str,
    rows: &[Row],
    flat: &BTreeMap<String, NodeMeta>,
    plan: &PlanTree,
    header: &Header,
) -> Option<SelectedPass> {
    let lane_row = rows.iter().find(|r| r.path == lane_path)?;
    let children: Vec<&Row> = rows
        .iter()
        .filter(|r| r.depth == lane_row.depth + 1 && r.path.starts_with(&format!("{lane_path}.")))
        .collect();
    // A tree dynamic's own branch can be a plain step rather than a
    // `use` child (DESIGN.md §6.3g) -- it has nothing of its own
    // underneath, so the caller's plain `selected_step` pane is the
    // one that actually has something to show for it.
    if children.is_empty() {
        return None;
    }
    let active = children
        .iter()
        .find(|r| {
            matches!(
                r.status.kind,
                StatusKind::Running | StatusKind::LikelyRunning | StatusKind::RunningOrQueued
            )
        })
        .or_else(|| children.last())
        .copied();
    let steps = selected_pass_steps(&children, flat, plan, header);
    Some(SelectedPass {
        index: 0,
        label: None,
        lane_title: Some(lane_name.to_string()),
        active_label: active.map(|r| r.label.clone()).unwrap_or_default(),
        active_status: active.map(|r| r.status.clone()).unwrap_or(RowStatus {
            kind: StatusKind::Pending,
            skip_reason: None,
            retrying: false,
        }),
        active_elapsed_s: active.and_then(|r| r.duration_s),
        slot: None,
        steps,
    })
}

/// The indicator row's own ends at `level` (DESIGN.md §6.3g): at
/// the run's own root, `(None, None)` -- the caller falls back to
/// `Start`/`End` on its own; at a level inside a loop's own pass,
/// [`crate::level::pass_neighbours`]' own labels.
fn level_neighbours(
    rows: &[Row],
    flat: &BTreeMap<String, NodeMeta>,
    plan: &PlanTree,
    state: Option<&Value>,
    level: &str,
    root_path: &str,
) -> (Option<String>, Option<String>) {
    if level == root_path {
        return (None, None);
    }
    crate::level::pass_neighbours(rows, flat, plan, state, level)
}

/// `rows` is always `render::RenderState::unfolded_rows`, never
/// `RenderState::rows` -- the tree screen's own folding plays no
/// part in the rail (`rail::build_rail`'s own doc comment).
/// `folded_rows` is `RenderState::rows`, the same input the Tape's
/// and the Signal's own builders take: the status line's "newest
/// finished step", the Totals row's deviation and the shared head
/// rule all read it instead, so the three screens never disagree
/// over something folding changed (a breadcrumb's own quick steps,
/// say) just because the Flow alone read the unfolded list.
/// `track` is [`crate::rail::build_level_track`]'s for `level`; a tile,
/// which draws only the rail, passes an empty one.
#[allow(clippy::too_many_arguments)]
pub fn build_flow(
    rows: &[Row],
    folded_rows: &[Row],
    flat: &BTreeMap<String, NodeMeta>,
    plan: &PlanTree,
    model: &RunModel,
    header: &Header,
    state: Option<&Value>,
    story_lines: &[crate::diff::LogLine],
    selected_path: Option<&str>,
    zone: &dyn ClockZone,
    run_ended_at: Option<&str>,
    now: &str,
    level: &str,
    track: crate::track::Track,
) -> FlowScreen {
    let mut rail = crate::rail::build_rail(rows, flat, plan, header, state, zone, model, now);
    crate::rail::cap_running_lanes(&mut rail.items, &|path| model.running_or_queued_bound(path));
    let breadcrumb = crate::level::breadcrumb(rows, flat, plan, level);
    let root_path = rows.first().map(|r| r.path.as_str()).unwrap_or_default();
    let level_neighbours = level_neighbours(rows, flat, plan, state, level, root_path);
    let largest_usual_step = header
        .history_step_usual
        .values()
        .filter_map(|s| s.tokens_p50)
        .max();
    let unit = tape_unit(largest_usual_step);
    let mut story_lines_with_loops = story_lines.to_vec();
    story_lines_with_loops.extend(loop_story_lines(rows, flat, plan, model));
    let inferred_decisions = crate::rail::inferred_decisions(&rail.items, flat);
    let story = crate::flow::build_story(&story_lines_with_loops, &inferred_decisions, zone);
    // The default pass only stands in for the selection when there
    // is none at all, or when the selection already names one of a
    // loop's own passes -- never for a selection that lands on some
    // other station or decision entirely, which must show its own
    // pane instead (issue #691's own follow-up: a loop existing on
    // the rail must not make every other station's own pane
    // unreachable).
    let pass_path = match selected_path {
        // Nothing selected: the pass whose own steps the rail shows,
        // when the level is inside one -- after `enter`, `[` or `]`
        // that is not always the pass being run -- and the default
        // pass at every other level.
        None => crate::level::innermost_pass(rows, level)
            .or_else(|| default_pass_path(rows).map(str::to_string)),
        Some(p)
            if rows
                .iter()
                .any(|r| r.path == p && crate::rail::is_pass_row_path(&r.path)) =>
        {
            Some(p.to_string())
        }
        Some(_) => None,
    };
    // A selected lane (DESIGN.md §6.3g) takes the same
    // slot `selected_pass` already has -- checked before the plain
    // `selected_step`/`selected_decision` fallback below, the same
    // way an actual loop pass already does.
    let selected_lane = selected_path
        .and_then(|p| crate::track::find_lane(&track, p))
        .map(|lane| lane.name.clone());
    let selected_pass = pass_path
        .and_then(|p| build_selected_pass(&p, rows, flat, plan, model, header, state))
        .or_else(|| {
            let (p, name) = selected_path.zip(selected_lane)?;
            build_selected_lane(p, &name, rows, flat, plan, header)
        });
    let mut selected_decision = None;
    let mut selected_step = None;
    if selected_pass.is_none() {
        // The root itself (`Start`'s own path) is never a selected
        // step.
        if let Some(row) = selected_path
            .filter(|path| *path != "prime")
            .and_then(|path| rows.iter().find(|r| r.path == path))
        {
            if row.kind == RowKind::If {
                let node = flat.get(&row.path);
                let branch = node.and_then(|n| n.branch.clone());
                let answer = node.and_then(|n| n.meta.get("answer")).map(|v| match v {
                    Value::String(s) => s.clone(),
                    other => other.to_string(),
                });
                let condition = plan.match_path(&row.path).and_then(|m| {
                    m.entries.iter().find_map(|e| match &e.kind {
                        PlanEntryKind::If {
                            condition: Some(c), ..
                        } => Some(c.clone()),
                        _ => None,
                    })
                });
                selected_decision = Some(SelectedDecision {
                    label: row.label.clone(),
                    condition,
                    branch,
                    inferred: false,
                    nothing_ran: false,
                    answer,
                    inferred_evidence: None,
                });
            } else {
                let mut step =
                    build_focused_step(row, flat, plan, model, state, now, run_ended_at, header);
                // A sequential container's own child keeps its own
                // ten-cell station name on the rail, but the Selected
                // pane's own title still says which container it's
                // inside (`gate › reply`), the same breadcrumb the
                // status line already reads through `tape_row_label`.
                step.breadcrumb = tape_row_label(row, flat, plan);
                selected_step = Some(step);
            }
        } else if let Some(path) = selected_path {
            // An unnamed `if`'s own inferred decision has no row at
            // all in `rows` (DESIGN.md §1.3: it writes no node and
            // fires no event) -- its own synthetic `.__if` station
            // lives only on the rail itself.
            if let Some(station) = crate::rail::find_station(&rail.items, path) {
                if station.row_kind == RowKind::If {
                    let branch = match &station.headline {
                        crate::rail::Headline::Branch(b) => b.clone(),
                        _ => None,
                    };
                    let nothing_ran = branch.as_deref() == Some("none");
                    let condition = match &station.detail {
                        crate::rail::Detail::Condition(c) if !c.is_empty() => {
                            Some(crate::plan::ConditionInfo {
                                mode: crate::plan::ConditionMode::Cel,
                                text: c.clone(),
                            })
                        }
                        _ => None,
                    };
                    let inferred_evidence = if nothing_ran {
                        Some("neither branch's own steps ever started".to_string())
                    } else {
                        branch
                            .as_deref()
                            .map(|b| format!("{b}'s own steps started running"))
                    };
                    selected_decision = Some(SelectedDecision {
                        label: station.name.clone(),
                        condition,
                        branch: if nothing_ran { None } else { branch },
                        inferred: true,
                        nothing_ran,
                        answer: None,
                        inferred_evidence,
                    });
                }
            }
        }
    }
    let last_finished = last_finished_row(
        folded_rows,
        flat,
        plan,
        model,
        state,
        header.run_start_ts.as_deref(),
    );
    let usual_so_far: u64 = folded_rows
        .iter()
        .filter(|row| {
            !matches!(
                row.kind,
                RowKind::Root
                    | RowKind::Pass
                    | RowKind::QuickSteps
                    | RowKind::Report
                    | RowKind::Unknown
            ) && !matches!(row.status.kind, StatusKind::Pending | StatusKind::Skipped)
        })
        .filter_map(|row| tape_row_usual_tokens(&row.path, plan, header))
        .sum();
    let usual_so_far_tokens = (usual_so_far > 0).then_some(usual_so_far);
    let head = build_run_head(header.run_start_ts.as_deref(), header, folded_rows, flat);
    FlowScreen {
        rail,
        level: level.to_string(),
        track,
        breadcrumb,
        level_neighbours,
        unit,
        story,
        selected_pass,
        selected_decision,
        selected_step,
        last_finished,
        head,
        usual_so_far_tokens,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Issue #865: a prompt row's preview line keeps 120 characters
    /// of the prompt with its whitespace collapsed, and marks the cut
    /// only when there was more.
    #[test]
    fn tape_preview_line_keeps_its_budget_and_marks_only_a_real_cut() {
        assert_eq!(tape_preview_line("  a\n\n b\tc  "), "› a b c");
        assert_eq!(tape_preview_line(""), "› ");
        let exact = "x".repeat(TAPE_PREVIEW_CHARS);
        assert_eq!(tape_preview_line(&exact), format!("› {exact}"));
        assert_eq!(
            tape_preview_line(&format!("{exact}y")),
            format!("› {exact}⋯")
        );
        // The space between two words counts toward the budget too.
        let words = format!("{} {}", "x".repeat(TAPE_PREVIEW_CHARS), "y");
        assert_eq!(tape_preview_line(&words), format!("› {exact}⋯"));
        let long = "ä ".repeat(100_000);
        let line = tape_preview_line(&long);
        assert_eq!(line.chars().count(), 2 + TAPE_PREVIEW_CHARS + 1);
        assert!(line.ends_with("ä ⋯"));
    }

    /// Issue #872: `/` must still find a quick-steps summary row by
    /// typing one of its own folded members' names, not only the
    /// summary's own first-member path or "N quick steps" label,
    /// which is all a plain substring match against the row itself
    /// would ever see.
    #[test]
    fn tape_row_matches_filter_finds_a_folded_members_own_name() {
        let row = TapeRow {
            path: "prime.wrapup.cleanup".to_string(),
            label: "2 quick steps".to_string(),
            kind: RowKind::QuickSteps,
            status: RowStatus {
                kind: StatusKind::Done,
                skip_reason: None,
                retrying: false,
            },
            ts: None,
            what: "2.0s".to_string(),
            what_is_agent_text: false,
            preview: None,
            preview_is_reply_tail: false,
            bold: false,
            indent: 0,
            tokens: TapeTokens::default(),
            folded_labels: vec!["cleanup".to_string(), "notify".to_string()],
        };
        assert!(tape_row_matches_filter(&row, "notify"));
        assert!(!tape_row_matches_filter(&row, "nonexistent"));
    }

    /// A tool with no `params_rendered` yet (a loop pass's own tool
    /// child, concurrently started with its siblings, before its own
    /// `start` event has landed) still shows the plan's own static
    /// command meanwhile, straight off `PlanTree::match_path`.
    #[test]
    fn tape_tool_what_falls_back_to_the_plans_own_static_command() {
        static CALLS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let call = CALLS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let tmp = std::env::temp_dir().join(format!(
            "osi-screens-test-tool-what-{}-{call}",
            std::process::id()
        ));
        std::fs::create_dir_all(&tmp).unwrap();
        let path = tmp.join("doc.yml");
        std::fs::write(
            &path,
            "effects:\n  - name: flaky\n    type: tool\n    provider: shell\n    params:\n      command: ls\n      args: [\"/nonexistent-osi-demo\"]\n",
        )
        .unwrap();
        let program = crate::plan::compile(&path, None, &indexmap::IndexMap::new())
            .expect("document compiles");
        std::fs::remove_dir_all(&tmp).ok();
        let plan = PlanTree::from_program(&program);
        let row = Row {
            path: "prime.flaky".to_string(),
            depth: 1,
            label: "flaky".to_string(),
            kind: RowKind::Tool,
            status: RowStatus {
                kind: StatusKind::Pending,
                skip_reason: None,
                retrying: false,
            },
            duration_s: None,
            loop_progress: None,
            dim: None,
            has_children: false,
        };
        assert_eq!(
            tape_tool_what(&row, None, &plan, None),
            "ls /nonexistent-osi-demo"
        );
    }

    /// Issue #864: a tool whose own command needs templating
    /// (`PlanEntry::tool_command` is `None` for it) has no static
    /// fallback once its node has left the state -- the row reads
    /// the kept text instead, the same bounded store a kept prompt's
    /// own text already comes from.
    #[test]
    fn tape_tool_what_reads_the_kept_text_for_a_templated_command_once_the_node_is_gone() {
        static CALLS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let call = CALLS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let tmp = std::env::temp_dir().join(format!(
            "osi-screens-test-tool-what-kept-{}-{call}",
            std::process::id()
        ));
        std::fs::create_dir_all(&tmp).unwrap();
        let path = tmp.join("doc.yml");
        std::fs::write(
            &path,
            "effects:\n  - name: flaky\n    type: tool\n    provider: shell\n    params:\n      command: \"{{ steps.pick.value }}\"\n      args: []\n",
        )
        .unwrap();
        let program = crate::plan::compile(&path, None, &indexmap::IndexMap::new())
            .expect("document compiles");
        std::fs::remove_dir_all(&tmp).ok();
        let plan = PlanTree::from_program(&program);
        let row = Row {
            path: "prime.flaky".to_string(),
            depth: 1,
            label: "flaky".to_string(),
            kind: RowKind::Tool,
            status: RowStatus {
                kind: StatusKind::Done,
                skip_reason: None,
                retrying: false,
            },
            duration_s: Some(3.0),
            loop_progress: None,
            dim: None,
            has_children: false,
        };
        let kept = crate::model::KeptRowText {
            row_tail: "/usr/bin/ls".to_string(),
            ..crate::model::KeptRowText::default()
        };
        assert_eq!(
            tape_tool_what(&row, None, &plan, Some(&kept)),
            "3.0s · /usr/bin/ls"
        );
    }

    /// Issue #737: a `LikelyRunning` row with no duration at all --
    /// no node of its own yet, and no `--events` start either --
    /// reads `starting`, never a bare provider word with nothing
    /// beside it.
    #[test]
    fn tape_tool_what_reads_starting_with_no_duration_at_all() {
        let plan = PlanTree::empty();
        let row = Row {
            path: "prime.check".to_string(),
            depth: 1,
            label: "check".to_string(),
            kind: RowKind::Tool,
            status: RowStatus {
                kind: StatusKind::LikelyRunning,
                skip_reason: None,
                retrying: false,
            },
            duration_s: None,
            loop_progress: None,
            dim: None,
            has_children: false,
        };
        assert_eq!(tape_tool_what(&row, None, &plan, None), "starting");
    }

    /// Issue #864: the Waiting row for an `http` tool whose
    /// own `url` is templated (no plan-literal call to show yet)
    /// reads the bare `tool \u{b7} http`, never a call it doesn't
    /// know yet.
    #[test]
    fn tape_row_content_shows_http_waiting_with_no_call_for_a_templated_url() {
        static CALLS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let call = CALLS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let tmp = std::env::temp_dir().join(format!(
            "osi-screens-test-http-pending-{}-{call}",
            std::process::id()
        ));
        std::fs::create_dir_all(&tmp).unwrap();
        let path = tmp.join("doc.yml");
        std::fs::write(
            &path,
            "effects:\n  - name: decide\n    type: tool\n    provider: http\n    params:\n      url: \"{{ steps.pick.value }}\"\n",
        )
        .unwrap();
        let program = crate::plan::compile(&path, None, &indexmap::IndexMap::new())
            .expect("document compiles");
        std::fs::remove_dir_all(&tmp).ok();
        let plan = PlanTree::from_program(&program);
        let flat: BTreeMap<String, NodeMeta> = BTreeMap::new();
        let model = RunModel::new();
        let row = tape_row(
            "prime.decide",
            1,
            "decide",
            RowKind::Tool,
            StatusKind::Pending,
        );
        let (what, _preview, _tokens) = tape_row_content(
            &row,
            &flat,
            &plan,
            &model,
            None,
            false,
            false,
            "2026-10-08T11:46:44Z",
        );
        assert_eq!(what, "tool \u{b7} http");
    }

    /// Issue #864: while an `http` call runs, the row reads
    /// the elapsed time and the call alone -- no status or summary
    /// yet, the call still going.
    #[test]
    fn tape_http_tool_what_shows_elapsed_and_call_while_running() {
        let plan = PlanTree::empty();
        let mut node = tape_node("2026-01-01T00:00:00Z", None);
        node.meta = crate::model::test_value(json!({
            "provider": "http",
            "params_rendered": {"url": "http://host/v1/decide", "method": "POST"},
        }));
        let mut row = tape_row(
            "prime.decide",
            1,
            "decide",
            RowKind::Tool,
            StatusKind::Running,
        );
        row.duration_s = Some(2.5);
        assert_eq!(
            tape_http_tool_what(&row, Some(&node), &plan, None),
            "2.5s \u{b7} POST host/v1/decide"
        );
    }

    /// Issue #864: once an `http` call has finished, its row
    /// adds the status and the reply's own summary -- a JSON reply
    /// summarised the way `json_value_summary` already reads any
    /// other object (its own keys, alphabetically).
    #[test]
    fn tape_http_tool_what_shows_duration_call_status_and_json_summary_once_finished() {
        let plan = PlanTree::empty();
        let mut node = tape_node("2026-01-01T00:00:00Z", Some("2026-01-01T00:00:03Z"));
        node.meta = crate::model::test_value(json!({
            "provider": "http",
            "params_rendered": {"url": "http://host/v1/decide", "method": "POST"},
            "raw": {"url": "http://host/v1/decide"},
            "status_code": 200,
        }));
        node.value = crate::model::test_value(json!({"choice": "roof", "confidence": 0.93}));
        let mut row = tape_row("prime.decide", 1, "decide", RowKind::Tool, StatusKind::Done);
        row.duration_s = Some(3.0);
        assert_eq!(
            tape_http_tool_what(&row, Some(&node), &plan, None),
            "3.0s \u{b7} POST host/v1/decide \u{b7} 200 \u{b7} choice roof \u{b7} confidence 0.93"
        );
    }

    /// A text reply's own summary is its first words, same as a
    /// prompt's reply.
    #[test]
    fn tape_http_tool_what_shows_the_first_words_of_a_text_reply() {
        let plan = PlanTree::empty();
        let mut node = tape_node("2026-01-01T00:00:00Z", Some("2026-01-01T00:00:01Z"));
        node.meta = crate::model::test_value(json!({
            "provider": "http",
            "params_rendered": {"url": "http://host/items/42", "method": "GET"},
            "raw": {"url": "http://host/items/42"},
            "status_code": 200,
        }));
        node.value =
            crate::model::test_value(Value::String("forty-two items in stock".to_string()));
        let mut row = tape_row("prime.fetch", 1, "fetch", RowKind::Tool, StatusKind::Done);
        row.duration_s = Some(0.2);
        assert_eq!(
            tape_http_tool_what(&row, Some(&node), &plan, None),
            "0.2s \u{b7} GET host/items/42 \u{b7} 200 \u{b7} forty-two items in stock"
        );
    }

    /// An empty reply adds no summary at all -- just the duration,
    /// the call and the status.
    #[test]
    fn tape_http_tool_what_shows_no_summary_for_an_empty_reply() {
        let plan = PlanTree::empty();
        let mut node = tape_node("2026-01-01T00:00:00Z", Some("2026-01-01T00:00:01Z"));
        node.meta = crate::model::test_value(json!({
            "provider": "http",
            "params_rendered": {"url": "http://host/ping", "method": "GET"},
            "raw": {"url": "http://host/ping"},
            "status_code": 204,
        }));
        node.value = crate::model::test_value(Value::String(String::new()));
        let mut row = tape_row("prime.ping", 1, "ping", RowKind::Tool, StatusKind::Done);
        row.duration_s = Some(0.1);
        assert_eq!(
            tape_http_tool_what(&row, Some(&node), &plan, None),
            "0.1s \u{b7} GET host/ping \u{b7} 204"
        );
    }

    /// Issue #864: a failed `http` call's row-text prefix
    /// carries the call and a 5xx status, in front of whatever
    /// failure text the row already has today.
    #[test]
    fn tape_http_call_status_prefix_reads_the_call_and_a_5xx_status() {
        let plan = PlanTree::empty();
        let mut node = tape_node("2026-01-01T00:00:00Z", Some("2026-01-01T00:00:01Z"));
        node.meta = crate::model::test_value(json!({
            "provider": "http",
            "params_rendered": {"url": "http://host/boom", "method": "GET"},
            "raw": {"url": "http://host/boom"},
            "status_code": 500,
        }));
        let row = tape_row("prime.boom", 1, "boom", RowKind::Tool, StatusKind::Failed);
        assert_eq!(
            tape_http_call_status_prefix(&row, Some(&node), &plan),
            "GET host/boom \u{b7} 500 \u{b7} "
        );
    }

    /// Issue #704 rule 4's own Meta section: `meta.error` is already
    /// its own Error section, never repeated here under its own raw
    /// key.
    #[test]
    fn meta_extra_excludes_error_already_shown_as_its_own_section() {
        let meta = json!({"error": "boom", "other_key": "kept"});
        let extra = meta_extra_for(&meta);
        assert!(!extra.iter().any(|(k, _)| k == "error"), "{extra:?}");
        assert!(extra.iter().any(|(k, _)| k == "other_key"), "{extra:?}");
    }

    /// Issue #704 rule 4's own Loop section: a pass's own status is
    /// read from its own leaves, never assumed "done" just because
    /// it has a node at all -- a failed leaf fails the pass even
    /// with an earlier one already finished, a running leaf with no
    /// failure yet still reads running, and a pass with no node at
    /// all (the loop's own `loop_progress.total` still counting it
    /// as ahead) reads pending.
    #[test]
    fn loop_passes_read_each_passs_own_real_status() {
        let loop_row = tape_row(
            "prime.drafts",
            1,
            "drafts",
            RowKind::Loop,
            StatusKind::Running,
        );
        let mut flat = BTreeMap::new();
        flat.insert(
            "prime.drafts.iter_0.a".to_string(),
            tape_node("2026-01-01T00:00:00Z", Some("2026-01-01T00:00:01Z")),
        );
        flat.insert(
            "prime.drafts.iter_1.a".to_string(),
            tape_node("2026-01-01T00:00:01Z", Some("2026-01-01T00:00:02Z")),
        );
        flat.insert(
            "prime.drafts.iter_1.b".to_string(),
            NodeMeta {
                error: Some("boom".to_string()),
                ..tape_node("2026-01-01T00:00:02Z", Some("2026-01-01T00:00:03Z"))
            },
        );
        flat.insert(
            "prime.drafts.iter_2.a".to_string(),
            tape_node("2026-01-01T00:00:03Z", None),
        );
        let passes = loop_passes_for(&loop_row, &flat);
        let status = |path: &str| {
            passes
                .iter()
                .find(|p| p.path == path)
                .map(|p| p.status.kind)
        };
        assert_eq!(status("prime.drafts.iter_0"), Some(StatusKind::Done));
        assert_eq!(status("prime.drafts.iter_1"), Some(StatusKind::Failed));
        assert_eq!(status("prime.drafts.iter_2"), Some(StatusKind::Running));
    }

    /// A pass whose body is a single unnamed `if` carries the `if`'s
    /// kind and a `Pending` status on its own row; the default pass
    /// is still that pass when a step under it runs, and never the
    /// loop's `iter_*` template row.
    #[test]
    fn default_pass_is_told_by_path_shape_and_a_running_step_underneath() {
        fn row(path: &str, kind: RowKind, status: StatusKind, depth: usize) -> Row {
            Row {
                path: path.to_string(),
                depth,
                label: path.rsplit('.').next().unwrap_or(path).to_string(),
                kind,
                status: RowStatus {
                    kind: status,
                    skip_reason: None,
                    retrying: false,
                },
                duration_s: None,
                loop_progress: None,
                dim: None,
                has_children: false,
            }
        }
        let rows = vec![
            row("prime", RowKind::Root, StatusKind::Running, 0),
            row("prime.loop_a", RowKind::Loop, StatusKind::Running, 1),
            row("prime.loop_a.iter_0", RowKind::If, StatusKind::Pending, 2),
            row(
                "prime.loop_a.iter_0.step_a",
                RowKind::Tool,
                StatusKind::Done,
                3,
            ),
            row("prime.loop_a.iter_*", RowKind::Pass, StatusKind::Pending, 2),
            row("prime.loop_a.iter_1", RowKind::If, StatusKind::Pending, 2),
            row(
                "prime.loop_a.iter_1.step_a",
                RowKind::Tool,
                StatusKind::Running,
                3,
            ),
        ];
        assert_eq!(default_pass_path(&rows), Some("prime.loop_a.iter_1"));
        let none_running: Vec<Row> = rows
            .iter()
            .cloned()
            .map(|mut r| {
                if r.status.kind == StatusKind::Running {
                    r.status.kind = StatusKind::Done;
                }
                r
            })
            .collect();
        assert_eq!(
            default_pass_path(&none_running),
            Some("prime.loop_a.iter_0")
        );
    }

    /// Issue #703's rule 5: while following, a running step outside
    /// any loop pass is the follow target itself, not the default
    /// pass.
    #[test]
    fn default_follow_path_is_the_running_step_outside_a_loop() {
        let rows = vec![
            tape_row("prime", 0, "prime", RowKind::Root, StatusKind::Running),
            tape_row(
                "prime.fixer",
                1,
                "fixer",
                RowKind::Tool,
                StatusKind::Running,
            ),
            tape_row(
                "prime.loop_a",
                1,
                "loop_a",
                RowKind::Loop,
                StatusKind::Pending,
            ),
        ];
        assert_eq!(default_follow_path(&rows), Some("prime.fixer"));
    }

    /// A running step inside a loop pass defers to the default-pass
    /// fallback (`None`), which lands on that same pass.
    #[test]
    fn default_follow_path_defers_to_the_pass_when_the_running_step_is_inside_one() {
        let rows = vec![
            tape_row("prime", 0, "prime", RowKind::Root, StatusKind::Running),
            tape_row(
                "prime.loop_a",
                1,
                "loop_a",
                RowKind::Loop,
                StatusKind::Running,
            ),
            tape_row(
                "prime.loop_a.iter_0.draft",
                3,
                "draft",
                RowKind::Prompt,
                StatusKind::Running,
            ),
        ];
        assert_eq!(default_follow_path(&rows), None);
    }

    /// Nothing running and nothing selected: no follow target either,
    /// which leaves `default_pass_path`'s own fallback (the first
    /// pass, or nothing) in charge.
    #[test]
    fn default_follow_path_is_none_with_nothing_running() {
        let rows = vec![
            tape_row("prime", 0, "prime", RowKind::Root, StatusKind::Done),
            tape_row("prime.fixer", 1, "fixer", RowKind::Tool, StatusKind::Done),
        ];
        assert_eq!(default_follow_path(&rows), None);
    }

    use crate::model::ProcessState;
    use crate::plan::PlanTree;
    use chrono::FixedOffset;
    use serde_json::json;

    fn utc() -> FixedOffset {
        FixedOffset::east_opt(0).unwrap()
    }

    fn base_header() -> crate::render::Header {
        crate::render::Header {
            document: "feature-0417.yml".to_string(),
            description: None,
            engine: "cof".to_string(),
            run_id: None,
            label: None,
            status: RunStatus::Running,
            elapsed_s: 2877.0,
            run_start_ts: Some("2026-10-08T11:04:58Z".to_string()),
            run_end_ts: None,
            effects_done: 5,
            effects_planned: Some(12),
            effects_planned_is_lower_bound: false,
            effects_planned_full: None,
            tokens_sent: 1000,
            tokens_received: 500,
            tokens_sent_live_estimate: 0,
            tokens_received_live_estimate: 0,
            tokens_cached_in: None,
            innermost_loop_eta_s: Some(360.0),
            innermost_loop_eta_ts: Some("2026-10-08T11:58:00Z".to_string()),
            history_eta_ts: None,
            history_eta_past_usual: false,
            history_eta_remaining_s: None,
            history_eta_low_ts: None,
            history_eta_high_ts: None,
            history_vs_usual_s: None,
            history_usual_total_s: None,
            history_usual_total_tokens: None,
            history_same_hash_count: None,
            history_step_usual: Default::default(),
            latest_report: None,
            engine_alive: true,
        }
    }

    #[test]
    fn screen_from_key_only_accepts_available_screens() {
        assert_eq!(Screen::from_key('0'), Some(Screen::Tape));
        assert_eq!(Screen::from_key('1'), Some(Screen::Signal));
        assert_eq!(Screen::from_key('2'), Some(Screen::Flow));
        assert_eq!(Screen::from_key('3'), Some(Screen::Store));
        assert_eq!(Screen::from_key('x'), None);
    }

    // -------------------------------------------------------------
    // The Tape (issue #678)
    // -------------------------------------------------------------

    #[test]
    fn tape_unit_picks_the_smallest_scale_that_fits_eight_cells() {
        assert_eq!(tape_unit(None), 50);
        assert_eq!(tape_unit(Some(0)), 10);
        assert_eq!(tape_unit(Some(80)), 10);
        // The design's own fixture history: `prime.summary`'s usual
        // 402 t rounds to an 8-cell bar at 50 t/cell (`round(402.0 /
        // 50.0) == 8.0`), same as the bar itself draws, so the unit
        // stays 50 for it -- every `tape--*` frame with history
        // keeps its own fixed-looking `▰ = 50 t` title because of
        // this, not in spite of it.
        assert_eq!(tape_unit(Some(402)), 50);
        assert_eq!(tape_unit(Some(1600)), 200);
        assert_eq!(tape_unit(Some(4000)), 500);
        assert_eq!(tape_unit(Some(100_000)), 500);
    }

    /// Past the point a 50-token unit's own bar would round up to a
    /// *ninth* cell (`round(425.0 / 50.0) == 9.0`, half rounding away
    /// from zero same as every other `.round()` here), the next
    /// scale takes over.
    #[test]
    fn tape_unit_moves_to_the_next_scale_once_50_would_overflow_the_bar() {
        assert_eq!(tape_unit(Some(424)), 50);
        assert_eq!(tape_unit(Some(425)), 100);
    }

    fn tape_row(path: &str, depth: usize, label: &str, kind: RowKind, status: StatusKind) -> Row {
        Row {
            path: path.to_string(),
            depth,
            label: label.to_string(),
            kind,
            status: RowStatus {
                kind: status,
                skip_reason: None,
                retrying: false,
            },
            duration_s: None,
            loop_progress: None,
            dim: None,
            has_children: kind != RowKind::Tool && kind != RowKind::Prompt,
        }
    }

    fn tape_node(created_at: &str, completed_at: Option<&str>) -> NodeMeta<'static> {
        NodeMeta {
            created_at: Some(created_at.to_string()),
            completed_at: completed_at.map(str::to_string),
            error: None,
            branch: None,
            progress_done: None,
            progress_total: None,
            progress_eta_s: None,
            live: None,
            prompt_live: None,
            tool_live: None,
            value: &Value::Null,
            meta: crate::model::test_value(json!({})),
        }
    }

    /// A demo.yml-shaped moment (§2.1): two finished leaves, a
    /// two-slot tree loop with one finished pass and one still
    /// running, and one pass ahead -- the same shape the
    /// `tape--normal--120x30` frame freezes. Checks the ordering
    /// rule (finished rows above the Now band, in finish order;
    /// running leaves below it; a dispatched loop stays above even
    /// though it hasn't finished) and the slots rule's own figures.
    #[test]
    fn build_tape_orders_rows_around_the_now_band_and_computes_the_slots_rule() {
        let mut rows = vec![
            tape_row("prime.kind", 1, "kind", RowKind::Prompt, StatusKind::Done),
            tape_row(
                "prime.drafts",
                1,
                "drafts",
                RowKind::Loop,
                StatusKind::Running,
            ),
            tape_row(
                "prime.drafts.iter_0.draft",
                3,
                "iter_0 › draft",
                RowKind::Prompt,
                StatusKind::Done,
            ),
            tape_row(
                "prime.drafts.iter_0.pause",
                3,
                "iter_0 › pause",
                RowKind::Tool,
                StatusKind::Running,
            ),
            tape_row(
                "prime.drafts.iter_1.draft",
                3,
                "iter_1 › draft",
                RowKind::Prompt,
                StatusKind::Pending,
            ),
        ];
        rows[1].loop_progress = Some(crate::render::LoopProgress {
            done: 0,
            total: Some(2),
            eta_s: None,
        });
        let mut flat = BTreeMap::new();
        flat.insert(
            "prime.kind".to_string(),
            tape_node("2026-01-01T00:00:00Z", Some("2026-01-01T00:00:01Z")),
        );
        flat.insert(
            "prime.drafts".to_string(),
            tape_node("2026-01-01T00:00:02Z", None),
        );
        flat.insert(
            "prime.drafts.iter_0.draft".to_string(),
            tape_node("2026-01-01T00:00:02Z", Some("2026-01-01T00:00:02Z")),
        );
        flat.insert(
            "prime.drafts.iter_0.pause".to_string(),
            tape_node("2026-01-01T00:00:02Z", None),
        );

        let mut header = base_header();
        header.run_start_ts = Some("2026-01-01T00:00:00Z".to_string());
        header.status = RunStatus::Running;

        let plan = PlanTree::empty();
        let model = RunModel::new();
        let tape = build_tape(
            &rows,
            &rows,
            &header,
            &flat,
            &plan,
            &model,
            None,
            None,
            true,
            "2026-01-01T00:00:02Z",
        );

        // Finished rows (kind, the loop's own finished pass) sit
        // above the Now band, in finish order; the running loop and
        // its running pause are the Now area's own tree, the loop
        // first and its pause indented under it; the pending sibling
        // pass is ahead.
        let order: Vec<String> = tape
            .items
            .iter()
            .map(|item| match item {
                TapeItem::RunStarted { .. } => "start".to_string(),
                TapeItem::Row(r) => r.path.clone(),
                TapeItem::Caption { .. } => "caption".to_string(),
                TapeItem::NowBand { .. } => "now".to_string(),
                TapeItem::RunEnd { .. } => "end".to_string(),
                TapeItem::HeadRule => "head_rule".to_string(),
            })
            .collect();
        assert_eq!(
            order,
            vec![
                "start",
                "prime.kind",
                "prime.drafts.iter_0.draft",
                "now",
                "prime.drafts",
                "prime.drafts.iter_0.pause",
                "prime.drafts.iter_1.draft",
                "end",
            ]
        );
        match &tape.items[4] {
            TapeItem::Row(r) => {
                assert_eq!(r.label, "drafts");
                assert_eq!(r.indent, 0);
                // No separate slots rule any more (issue #737's
                // layout decision): a running loop's own counts sit
                // in its own `what` column instead. With no plan at
                // all (`PlanTree::empty()`), osi can't tell this loop
                // is an `each` one, so it reads like a `while` loop
                // (issue #857): the pass it is on, never a
                // wide/queued count it can't actually back up.
                assert_eq!(r.what, "pass 1 of up to 2");
            }
            other => panic!("expected the drafts loop's own tree row, got {other:?}"),
        }
        match &tape.items[5] {
            TapeItem::Row(r) => {
                assert_eq!(r.label, "iter_0 › pause");
                assert_eq!(r.indent, 1);
            }
            other => panic!("expected the pause row nested under drafts, got {other:?}"),
        }
        assert_eq!(tape.done, 2); // `kind` and the loop's own finished pass, `iter_0 › draft`
        assert_eq!(tape.running, 1);
        assert_eq!(tape.ahead, 1);
    }

    /// The latest report made under a running
    /// loop's own pass shows as a `▸` caption right above that
    /// pass's own running rows in the Now area.
    #[test]
    fn build_tape_shows_a_reports_own_caption_above_its_running_pass() {
        let mut rows = vec![
            tape_row(
                "prime.drafts",
                1,
                "drafts",
                RowKind::Loop,
                StatusKind::Running,
            ),
            tape_row(
                "prime.drafts.iter_0.draft",
                2,
                "iter_0 › draft",
                RowKind::Prompt,
                StatusKind::Running,
            ),
        ];
        rows[0].loop_progress = Some(crate::render::LoopProgress {
            done: 0,
            total: Some(2),
            eta_s: None,
        });
        let mut flat = BTreeMap::new();
        flat.insert(
            "prime.drafts".to_string(),
            tape_node("2026-01-01T00:00:00Z", None),
        );
        flat.insert(
            "prime.drafts.iter_0.draft".to_string(),
            tape_node("2026-01-01T00:00:00Z", None),
        );
        let mut header = base_header();
        header.run_start_ts = Some("2026-01-01T00:00:00Z".to_string());
        header.status = RunStatus::Running;
        let plan = PlanTree::empty();
        let mut model = RunModel::new();
        model.observe_event(&crate::observe::Event::Report {
            ts: "2026-01-01T00:00:00Z".to_string(),
            path: "prime.drafts.iter_0".to_string(),
            level: crate::observe::ReportLevel::Info,
            message: "drawing the roof".to_string(),
            data: None,
            data_truncated: false,
        });
        let tape = build_tape(
            &rows,
            &rows,
            &header,
            &flat,
            &plan,
            &model,
            None,
            None,
            true,
            "2026-01-01T00:00:00Z",
        );
        let order: Vec<String> = tape
            .items
            .iter()
            .map(|item| match item {
                TapeItem::RunStarted { .. } => "start".to_string(),
                TapeItem::Row(r) => r.path.clone(),
                TapeItem::Caption { message, .. } => format!("caption:{message}"),
                TapeItem::NowBand { .. } => "now".to_string(),
                TapeItem::RunEnd { .. } => "end".to_string(),
                TapeItem::HeadRule => "head_rule".to_string(),
            })
            .collect();
        assert_eq!(
            order,
            vec![
                "start",
                "now",
                "prime.drafts",
                "caption:drawing the roof",
                "prime.drafts.iter_0.draft",
                "end",
            ]
        );
    }

    /// A caption shows only the latest report under its own
    /// container -- an earlier one is replaced the instant a later
    /// one arrives, never shown alongside it.
    #[test]
    fn build_tape_caption_is_replaced_by_a_later_report_under_the_same_pass() {
        let mut rows = vec![
            tape_row(
                "prime.drafts",
                1,
                "drafts",
                RowKind::Loop,
                StatusKind::Running,
            ),
            tape_row(
                "prime.drafts.iter_0.draft",
                2,
                "iter_0 › draft",
                RowKind::Prompt,
                StatusKind::Running,
            ),
        ];
        rows[0].loop_progress = Some(crate::render::LoopProgress {
            done: 0,
            total: Some(2),
            eta_s: None,
        });
        let mut flat = BTreeMap::new();
        flat.insert(
            "prime.drafts".to_string(),
            tape_node("2026-01-01T00:00:00Z", None),
        );
        flat.insert(
            "prime.drafts.iter_0.draft".to_string(),
            tape_node("2026-01-01T00:00:00Z", None),
        );
        let mut header = base_header();
        header.run_start_ts = Some("2026-01-01T00:00:00Z".to_string());
        header.status = RunStatus::Running;
        let plan = PlanTree::empty();
        let mut model = RunModel::new();
        model.observe_event(&crate::observe::Event::Report {
            ts: "2026-01-01T00:00:00Z".to_string(),
            path: "prime.drafts.iter_0".to_string(),
            level: crate::observe::ReportLevel::Info,
            message: "drawing the roof".to_string(),
            data: None,
            data_truncated: false,
        });
        model.observe_event(&crate::observe::Event::Report {
            ts: "2026-01-01T00:00:01Z".to_string(),
            path: "prime.drafts.iter_0".to_string(),
            level: crate::observe::ReportLevel::Info,
            message: "framing the roof".to_string(),
            data: None,
            data_truncated: false,
        });
        let tape = build_tape(
            &rows,
            &rows,
            &header,
            &flat,
            &plan,
            &model,
            None,
            None,
            true,
            "2026-01-01T00:00:01Z",
        );
        let order: Vec<String> = tape
            .items
            .iter()
            .map(|item| match item {
                TapeItem::RunStarted { .. } => "start".to_string(),
                TapeItem::Row(r) => r.path.clone(),
                TapeItem::Caption { message, .. } => format!("caption:{message}"),
                TapeItem::NowBand { .. } => "now".to_string(),
                TapeItem::RunEnd { .. } => "end".to_string(),
                TapeItem::HeadRule => "head_rule".to_string(),
            })
            .collect();
        assert!(
            order.contains(&"caption:framing the roof".to_string()),
            "{order:?}"
        );
        assert!(
            !order.contains(&"caption:drawing the roof".to_string()),
            "{order:?}"
        );
    }

    /// A running `use` child with no loop ancestor of its own gets
    /// a caption the same way a running loop pass does -- its own
    /// path is the report's container, since (unlike a loop) it has
    /// no passes of its own to tell apart.
    #[test]
    fn build_tape_shows_a_reports_own_caption_above_a_running_use_child() {
        let rows = vec![
            tape_row("prime.setup", 1, "setup", RowKind::Use, StatusKind::Running),
            tape_row(
                "prime.setup.draft",
                2,
                "draft",
                RowKind::Prompt,
                StatusKind::Running,
            ),
        ];
        let mut flat = BTreeMap::new();
        flat.insert(
            "prime.setup".to_string(),
            tape_node("2026-01-01T00:00:00Z", None),
        );
        flat.insert(
            "prime.setup.draft".to_string(),
            tape_node("2026-01-01T00:00:00Z", None),
        );
        let mut header = base_header();
        header.run_start_ts = Some("2026-01-01T00:00:00Z".to_string());
        header.status = RunStatus::Running;
        let plan = PlanTree::empty();
        let mut model = RunModel::new();
        model.observe_event(&crate::observe::Event::Report {
            ts: "2026-01-01T00:00:00Z".to_string(),
            path: "prime.setup".to_string(),
            level: crate::observe::ReportLevel::Info,
            message: "priming the draft".to_string(),
            data: None,
            data_truncated: false,
        });
        let tape = build_tape(
            &rows,
            &rows,
            &header,
            &flat,
            &plan,
            &model,
            None,
            None,
            true,
            "2026-01-01T00:00:00Z",
        );
        let order: Vec<String> = tape
            .items
            .iter()
            .map(|item| match item {
                TapeItem::RunStarted { .. } => "start".to_string(),
                TapeItem::Row(r) => r.path.clone(),
                TapeItem::Caption { message, .. } => format!("caption:{message}"),
                TapeItem::NowBand { .. } => "now".to_string(),
                TapeItem::RunEnd { .. } => "end".to_string(),
                TapeItem::HeadRule => "head_rule".to_string(),
            })
            .collect();
        assert_eq!(
            order,
            vec![
                "start",
                "now",
                "caption:priming the draft",
                "prime.setup.draft",
                "end",
            ]
        );
    }

    /// Issue #857: a kept row (its own node already gone from state --
    /// a `use` child with declared `outputs:`) still takes its real
    /// place among the other finished rows while the run is going,
    /// ordered by when it actually finished (the durable per-step
    /// record `RunModel` kept for it), never pushed to the very end
    /// just because `flat` has nothing left to read a timestamp off.
    #[test]
    fn build_tape_orders_a_kept_row_by_when_it_actually_finished() {
        let rows = vec![
            tape_row("prime.a", 1, "a", RowKind::Prompt, StatusKind::Done),
            tape_row("prime.b", 1, "b", RowKind::Prompt, StatusKind::Done),
            tape_row("prime.c", 1, "c", RowKind::Prompt, StatusKind::Done),
        ];
        let mut flat = BTreeMap::new();
        flat.insert(
            "prime.a".to_string(),
            tape_node("2026-01-01T00:00:00Z", Some("2026-01-01T00:00:01Z")),
        );
        flat.insert(
            "prime.c".to_string(),
            tape_node("2026-01-01T00:00:00Z", Some("2026-01-01T00:00:04Z")),
        );
        // `prime.b` has already left `flat` by the time this frame
        // builds -- only `model`'s own durable record (built here the
        // same way a real run populates it, by observing it finish
        // before it's dropped) still knows when it ended.
        let mut model = RunModel::new();
        let plan = PlanTree::empty();
        model.observe(
            &json!({"prime": {"value": null, "meta": {"completed_at": null},
                "b": {"value": null, "meta": {"created_at": "2026-01-01T00:00:00Z", "completed_at": null, "error": null}}
            }}),
            &plan,
            ProcessState::Running,
        );
        model.observe(
            &json!({"prime": {"value": null, "meta": {"completed_at": null},
                "b": {"value": "ok", "meta": {"created_at": "2026-01-01T00:00:00Z", "completed_at": "2026-01-01T00:00:02Z", "error": null}}
            }}),
            &plan,
            ProcessState::Running,
        );
        assert_eq!(
            model
                .last_step_interval("prime.b")
                .map(|iv| iv.end_ts.as_str()),
            Some("2026-01-01T00:00:02Z")
        );

        let mut header = base_header();
        header.run_start_ts = Some("2026-01-01T00:00:00Z".to_string());
        header.status = RunStatus::Running;
        let tape = build_tape(
            &rows,
            &rows,
            &header,
            &flat,
            &plan,
            &model,
            None,
            None,
            true,
            "2026-01-01T00:00:05Z",
        );
        let order: Vec<String> = tape
            .items
            .iter()
            .filter_map(|item| match item {
                TapeItem::Row(r) => Some(r.path.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(order, vec!["prime.a", "prime.b", "prime.c"]);
    }

    /// Issue #737: `tape_loop_pass_counts` reads a pass's own busy/
    /// done straight off its own rows' already-derived status,
    /// never off the engine's own `meta.progress.done` (which a
    /// pass's own node here doesn't even carry a figure for at all --
    /// only `loop_progress` does, and this function never reads
    /// that field).
    #[test]
    fn tape_loop_pass_counts_reads_each_passs_own_leaves_never_a_step_count() {
        let rows = vec![
            tape_row(
                "prime.drafts.iter_0.draft",
                2,
                "iter_0 › draft",
                RowKind::Prompt,
                StatusKind::Done,
            ),
            tape_row(
                "prime.drafts.iter_0.pause",
                2,
                "iter_0 › pause",
                RowKind::Tool,
                StatusKind::Done,
            ),
            tape_row(
                "prime.drafts.iter_1.draft",
                2,
                "iter_1 › draft",
                RowKind::Prompt,
                StatusKind::Done,
            ),
            tape_row(
                "prime.drafts.iter_1.pause",
                2,
                "iter_1 › pause",
                RowKind::Tool,
                StatusKind::Running,
            ),
            tape_row(
                "prime.drafts.iter_2.draft",
                2,
                "iter_2 › draft",
                RowKind::Prompt,
                StatusKind::Pending,
            ),
        ];
        // Pass 0: both its own leaves done -- counts as done, even
        // with two steps under it (never "2 done" for one pass).
        // Pass 1: one leaf still running -- busy, never counted done
        // just because its first leaf already finished. Pass 2: not
        // started at all -- neither.
        assert_eq!(tape_loop_pass_counts(&rows, "prime.drafts"), (1, 1));
    }

    /// Issue #737: a pass whose only child is a container that
    /// finished without ever starting a leaf of its own (an `if`
    /// that took neither branch) still counts as done, since the
    /// container's own row -- not only a leaf's -- counts toward the
    /// pass's status.
    #[test]
    fn tape_loop_pass_counts_counts_a_pass_whose_only_child_is_a_finished_container() {
        let rows = vec![
            tape_row(
                "prime.drafts.iter_0.gate",
                2,
                "iter_0 › gate",
                RowKind::If,
                StatusKind::Done,
            ),
            tape_row(
                "prime.drafts.iter_1.gate",
                2,
                "iter_1 › gate",
                RowKind::If,
                StatusKind::Running,
            ),
        ];
        assert_eq!(tape_loop_pass_counts(&rows, "prime.drafts"), (1, 1));
    }

    /// Issue #737: a loop the status inference already calls
    /// `LikelyRunning` (the next thing a running chain will reach)
    /// but that has no node of its own yet reads as a row ahead, not
    /// a finished-looking row sorted to the very bottom, and its own
    /// text is `starting` rather than a `? passes` that looks like a
    /// real, if odd, count.
    #[test]
    fn an_unstarted_predicted_loop_reads_as_a_row_ahead_and_starting() {
        let rows = vec![
            tape_row("prime.first", 1, "first", RowKind::Tool, StatusKind::Done),
            tape_row(
                "prime.drafts",
                1,
                "drafts",
                RowKind::Loop,
                StatusKind::LikelyRunning,
            ),
        ];
        let flat = BTreeMap::new(); // no node at all for `prime.drafts`
        let mut header = base_header();
        header.run_start_ts = Some("2026-01-01T00:00:00Z".to_string());
        header.status = RunStatus::Running;
        let plan = PlanTree::empty();
        let model = RunModel::new();
        let tape = build_tape(
            &rows,
            &rows,
            &header,
            &flat,
            &plan,
            &model,
            None,
            None,
            true,
            "2026-01-01T00:00:01Z",
        );
        let drafts = tape
            .items
            .iter()
            .find_map(|item| match item {
                TapeItem::Row(r) if r.path == "prime.drafts" => Some(r),
                _ => None,
            })
            .expect("drafts has a row");
        assert_eq!(drafts.status.kind, StatusKind::Pending);
        assert_eq!(drafts.what, "loop"); // §2.1's plain row-ahead text, the same as any other not-yet-started loop
        assert!(!drafts.bold);
    }

    /// Issue #737: two rows whose own tree-relative label would read
    /// the same (two different loops' own same-numbered pass, each
    /// under its own files loop) fall back to their own full
    /// breadcrumb, which differs because the outer loop's own pass
    /// differs too.
    #[test]
    fn colliding_tree_labels_fall_back_to_their_own_full_breadcrumb() {
        let tmp = std::env::temp_dir().join(format!(
            "osi-screens-test-colliding-labels-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&tmp).unwrap();
        let path = tmp.join("doc.yml");
        std::fs::write(
            &path,
            "interface:\n  inputs:\n    groups: {type: array, default: [\"a\", \"b\"]}\n    files: {type: array, default: [1, 2]}\neffects:\n  - name: groups\n    type: loop\n    flow: tree\n    max_concurrency: 2\n    each: {in: input.groups, as: g}\n    body:\n      - name: files\n        type: loop\n        flow: tree\n        max_concurrency: 2\n        each: {in: input.files, as: f}\n        body:\n          - name: compile\n            type: tool\n            provider: shell\n            params: {command: sleep, args: [\"1\"], allowed_commands: [\"sleep\"]}\n",
        )
        .unwrap();
        let program = crate::plan::compile(&path, None, &indexmap::IndexMap::new())
            .expect("document compiles");
        std::fs::remove_dir_all(&tmp).ok();
        let plan = PlanTree::from_program(&program);
        let a = tape_row(
            "prime.groups.iter_0.files.iter_0.compile",
            4,
            "compile",
            RowKind::Tool,
            StatusKind::Running,
        );
        let b = tape_row(
            "prime.groups.iter_1.files.iter_0.compile",
            4,
            "compile",
            RowKind::Tool,
            StatusKind::Running,
        );
        let flat = BTreeMap::new();
        let model = RunModel::new();
        assert_eq!(
            tape_breadcrumb_relative(
                &a.path,
                Some("prime.groups.iter_0.files"),
                &flat,
                &plan,
                &model
            ),
            tape_breadcrumb_relative(
                &b.path,
                Some("prime.groups.iter_1.files"),
                &flat,
                &plan,
                &model
            ),
            "both read 'iter_0 › compile' relative to their own files loop"
        );
        assert_ne!(
            tape_breadcrumb(&a.path, &flat, &plan, &model),
            tape_breadcrumb(&b.path, &flat, &plan, &model),
            "their own full breadcrumbs differ by the outer loop's own pass"
        );

        // The same, through `build_tape`'s own pipeline: both finished
        // (never in the tree, which this fallback doesn't concern),
        // their own `TapeRow::label` still reads apart.
        let rows = vec![
            tape_row(
                "prime.groups.iter_0.files.iter_0.compile",
                4,
                "compile",
                RowKind::Tool,
                StatusKind::Done,
            ),
            tape_row(
                "prime.groups.iter_1.files.iter_0.compile",
                4,
                "compile",
                RowKind::Tool,
                StatusKind::Done,
            ),
        ];
        let mut flat = BTreeMap::new();
        flat.insert(
            "prime.groups.iter_0.files.iter_0.compile".to_string(),
            tape_node("2026-01-01T00:00:00Z", Some("2026-01-01T00:00:01Z")),
        );
        flat.insert(
            "prime.groups.iter_1.files.iter_0.compile".to_string(),
            tape_node("2026-01-01T00:00:00Z", Some("2026-01-01T00:00:01Z")),
        );
        let mut header = base_header();
        header.run_start_ts = Some("2026-01-01T00:00:00Z".to_string());
        header.status = RunStatus::Ok;
        let model = RunModel::new();
        let tape = build_tape(
            &rows,
            &rows,
            &header,
            &flat,
            &plan,
            &model,
            None,
            None,
            true,
            "2026-01-01T00:00:01Z",
        );
        let labels: Vec<&str> = tape
            .items
            .iter()
            .filter_map(|it| match it {
                TapeItem::Row(r) => Some(r.label.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(labels.len(), 2, "{labels:?}");
        assert_ne!(
            labels[0], labels[1],
            "build_tape's own two finished rows must still read apart: {labels:?}"
        );
    }

    /// Issue #737: a running row with no `created_at` of its
    /// own yet (the live state hasn't caught up) still shows a real
    /// start time, read from `--events`' own `start` line for that
    /// path.
    #[test]
    fn a_running_tree_rows_start_time_falls_back_to_the_events_start_line() {
        let rows = vec![tape_row(
            "prime.watcher",
            1,
            "watcher",
            RowKind::Tool,
            StatusKind::Running,
        )];
        let flat = BTreeMap::new(); // no node at all yet for `prime.watcher`
        let mut model = RunModel::new();
        model.observe_event(&crate::observe::Event::Start {
            ts: "2026-01-01T00:00:00.5Z".to_string(),
            id: Some(1),
            path: "prime.watcher".to_string(),
            label: None,
        });
        let mut header = base_header();
        header.run_start_ts = Some("2026-01-01T00:00:00Z".to_string());
        header.status = RunStatus::Running;
        let plan = PlanTree::empty();
        let tape = build_tape(
            &rows,
            &rows,
            &header,
            &flat,
            &plan,
            &model,
            None,
            None,
            true,
            "2026-01-01T00:00:01Z",
        );
        let watcher = tape
            .items
            .iter()
            .find_map(|item| match item {
                TapeItem::Row(r) if r.path == "prime.watcher" => Some(r),
                _ => None,
            })
            .expect("watcher has a row");
        assert_eq!(watcher.ts.as_deref(), Some("2026-01-01T00:00:00.5Z"));
    }

    /// Issue #704 rule 4: `[`/`]` names any effect in plan order,
    /// folded away or not (`App::fullscreen_step`'s own candidates
    /// are always unfolded) -- a leaf a quick-steps summary has
    /// absorbed (no row of its own left in the folded list at all)
    /// must still resolve its own full-screen step, from the
    /// unfolded rows `build_tape` falls back to.
    #[test]
    fn a_folded_away_leafs_own_selection_still_resolves_against_the_unfolded_rows() {
        let unfolded_rows = vec![
            tape_row("prime.a", 1, "a", RowKind::Tool, StatusKind::Done),
            tape_row("prime.b", 1, "b", RowKind::Tool, StatusKind::Done),
        ];
        // The folded list a quick-steps summary leaves behind: both
        // rows absorbed into one, under `prime.a`'s own path (the
        // first of the run, `fold::merge_quick_steps`'s own `rep_
        // path`) -- `prime.b` has no row of its own here at all.
        let folded_rows = vec![Row {
            path: "prime.a".to_string(),
            label: "2 quick steps".to_string(),
            kind: RowKind::QuickSteps,
            ..tape_row("prime.a", 1, "a", RowKind::Tool, StatusKind::Done)
        }];
        let mut flat = BTreeMap::new();
        flat.insert(
            "prime.b".to_string(),
            tape_node("2026-01-01T00:00:00Z", Some("2026-01-01T00:00:00Z")),
        );
        let header = base_header();
        let plan = PlanTree::empty();
        let model = RunModel::new();
        let tape = build_tape(
            &folded_rows,
            &unfolded_rows,
            &header,
            &flat,
            &plan,
            &model,
            None,
            Some("prime.b"),
            true,
            "2026-01-01T00:00:01Z",
        );
        assert_eq!(
            tape.selected.as_ref().map(|s| s.path.as_str()),
            Some("prime.b"),
            "a folded-away leaf must still resolve its own full-screen step"
        );
        assert_eq!(tape.selected_breadcrumb.as_deref(), Some("b"));
    }

    /// A step's own `meta.label` fallback (no `start` line for its
    /// own path yet, the late-attach case) goes through the same
    /// cleaning an event-sourced label already gets -- a control
    /// character inside it is dropped, not shown raw.
    #[test]
    fn tape_step_label_cleans_control_characters_in_the_meta_fallback() {
        let model = RunModel::new();
        let mut node = tape_node("2026-01-01T00:00:00Z", None);
        node.meta = crate::model::test_value(json!({"label": "ro\u{0007}of"}));
        assert_eq!(
            tape_step_label(&model, "prime.draw", Some(&node)),
            Some("roof".to_string())
        );
    }

    /// The same fallback strips an ANSI escape sequence rather than
    /// showing its raw bytes.
    #[test]
    fn tape_step_label_strips_an_escape_sequence_in_the_meta_fallback() {
        let model = RunModel::new();
        let mut node = tape_node("2026-01-01T00:00:00Z", None);
        node.meta = crate::model::test_value(json!({"label": "\u{1b}[31mroof\u{1b}[0m"}));
        assert_eq!(
            tape_step_label(&model, "prime.draw", Some(&node)),
            Some("roof".to_string())
        );
    }

    /// A step label that cleans to nothing at all is no label, not
    /// an empty string shown in its place.
    #[test]
    fn tape_step_label_is_none_when_the_meta_fallback_cleans_to_nothing() {
        let model = RunModel::new();
        let mut node = tape_node("2026-01-01T00:00:00Z", None);
        node.meta = crate::model::test_value(json!({"label": "\u{0007}\u{0008}"}));
        assert_eq!(tape_step_label(&model, "prime.draw", Some(&node)), None);
    }

    /// A pass's own `meta.pass_labels` fallback (osi attached
    /// mid-run, so it never saw this pass's own `pass` line) is cut
    /// to 64 characters, the same as an event-sourced label.
    #[test]
    fn tape_pass_label_cuts_the_meta_fallback_to_64_characters() {
        let model = RunModel::new();
        let mut node = tape_node("2026-01-01T00:00:00Z", None);
        let long = "a".repeat(200);
        node.meta = crate::model::test_value(json!({"pass_labels": [long]}));
        let label = tape_pass_label(&model, "prime.drafts", 0, Some(&node)).unwrap();
        assert_eq!(label.chars().count(), 64);
        assert_eq!(label, "a".repeat(64));
    }

    /// The same fallback keeps a wide character intact rather than
    /// splitting one in half.
    #[test]
    fn tape_pass_label_keeps_wide_characters_in_the_meta_fallback() {
        let model = RunModel::new();
        let mut node = tape_node("2026-01-01T00:00:00Z", None);
        node.meta = crate::model::test_value(json!({"pass_labels": ["\u{5c4b}\u{6839} roof"]}));
        assert_eq!(
            tape_pass_label(&model, "prime.drafts", 0, Some(&node)),
            Some("\u{5c4b}\u{6839} roof".to_string())
        );
    }

    /// Issue #861/#864: a labelled step reads its own name
    /// followed by ` · <label>` when its label differs from it.
    #[test]
    fn tape_breadcrumb_appends_a_steps_own_label_when_it_differs_from_its_name() {
        let flat = BTreeMap::new();
        let plan = PlanTree::empty();
        let mut model = RunModel::new();
        model.observe_event(&crate::observe::Event::Start {
            ts: "2026-01-01T00:00:00Z".to_string(),
            id: None,
            path: "prime.draw".to_string(),
            label: Some("draw the roof".to_string()),
        });
        assert_eq!(
            tape_breadcrumb("prime.draw", &flat, &plan, &model),
            "draw · draw the roof"
        );
    }

    /// A step labelled exactly its own name reads as though
    /// unlabelled -- no redundant ` · draw` suffix.
    #[test]
    fn tape_breadcrumb_has_no_suffix_when_the_label_matches_the_steps_own_name() {
        let flat = BTreeMap::new();
        let plan = PlanTree::empty();
        let mut model = RunModel::new();
        model.observe_event(&crate::observe::Event::Start {
            ts: "2026-01-01T00:00:00Z".to_string(),
            id: None,
            path: "prime.draw".to_string(),
            label: Some("draw".to_string()),
        });
        assert_eq!(tape_breadcrumb("prime.draw", &flat, &plan, &model), "draw");
    }

    #[test]
    fn tape_row_is_under_a_queued_pass_matches_a_pass_or_its_own_leaf() {
        assert!(tape_row_is_under_a_queued_pass("prime.drafts.iter_2"));
        assert!(tape_row_is_under_a_queued_pass("prime.drafts.iter_2.draft"));
        assert!(!tape_row_is_under_a_queued_pass("prime.drafts"));
        assert!(!tape_row_is_under_a_queued_pass("prime.summary"));
    }

    /// Issue #938: a finished loop of one pass reads `1 pass` on its
    /// Tape row, whether or not its width is known.
    #[test]
    fn a_loop_that_ran_once_reads_1_pass_on_its_tape_row() {
        let mut row = tape_row("prime.fan", 1, "fan", RowKind::Loop, StatusKind::Done);
        row.loop_progress = Some(crate::render::LoopProgress {
            done: 1,
            total: Some(1),
            eta_s: None,
        });
        let mut node = tape_node("2026-01-01T00:00:00Z", Some("2026-01-01T00:00:01Z"));
        node.meta = crate::model::test_value(json!({"mode": "each"}));
        let flat = BTreeMap::from([("prime.fan".to_string(), node)]);
        let what = |plan: &PlanTree| {
            tape_row_content(
                &row,
                &flat,
                plan,
                &RunModel::new(),
                None,
                false,
                false,
                "2026-01-01T00:00:01Z",
            )
            .0
        };
        assert_eq!(
            what(&tree_loop_with_prompt_plan()),
            "1 pass · 2 wide · 1 done"
        );
        assert_eq!(what(&PlanTree::empty()), "1 pass · 1 done");
    }

    /// Issue #938: the Story's line for a loop of one pass, with and
    /// without a width.
    #[test]
    fn a_loop_of_one_pass_reads_1_pass_in_the_story() {
        let mut row = tape_row("prime.fan", 1, "fan", RowKind::Loop, StatusKind::Done);
        row.loop_progress = Some(crate::render::LoopProgress {
            done: 1,
            total: Some(1),
            eta_s: None,
        });
        let mut node = tape_node("2026-01-01T00:00:00Z", Some("2026-01-01T00:00:01Z"));
        node.meta = crate::model::test_value(json!({"mode": "each"}));
        let flat = BTreeMap::from([("prime.fan".to_string(), node)]);
        let text = |plan: &PlanTree| {
            let lines = loop_story_lines(std::slice::from_ref(&row), &flat, plan, &RunModel::new());
            lines[0].text.clone()
        };
        assert_eq!(
            text(&tree_loop_with_prompt_plan()),
            "⟳ fan · 1 pass · 2 wide"
        );
        assert_eq!(text(&PlanTree::empty()), "⟳ fan · 1 pass");
    }

    /// Issue #938: the Signal's Now pane reads a running loop of one
    /// pass as `of 1 pass`.
    #[test]
    fn a_running_loop_of_one_pass_reads_0_of_1_pass_in_the_now_pane() {
        let mut row = tape_row("prime.fan", 1, "fan", RowKind::Loop, StatusKind::Running);
        row.loop_progress = Some(crate::render::LoopProgress {
            done: 0,
            total: Some(1),
            eta_s: None,
        });
        let rows = vec![row];
        let mut node = tape_node("2026-01-01T00:00:00Z", None);
        node.meta = crate::model::test_value(json!({"mode": "each"}));
        let flat = BTreeMap::from([("prime.fan".to_string(), node)]);
        let signal = build_signal(
            &rows,
            &rows,
            &base_header(),
            &flat,
            &PlanTree::empty(),
            &RunModel::new(),
            None,
            100,
            None,
            None,
            "2026-01-01T00:00:01Z",
            true,
            &Default::default(),
        );
        assert_eq!(
            signal.now_pane.loop_summary,
            Some(("fan".to_string(), "0 of 1 pass".to_string()))
        );
    }

    /// A queued ahead prompt's own preview line (§2.1) reads the
    /// plan's unrendered template -- it has no `meta.prompt_sent` of
    /// its own yet, since it hasn't run.
    #[test]
    fn build_tape_previews_a_queued_prompts_own_template() {
        let plan = tree_loop_with_prompt_plan();
        let row = tape_row(
            "prime.fan.iter_0.ask",
            2,
            "iter_0 › ask",
            RowKind::Prompt,
            StatusKind::Pending,
        );
        let flat = BTreeMap::new();
        let model = RunModel::new();
        let (what, preview, _tokens) = tape_row_content(
            &row,
            &flat,
            &plan,
            &model,
            None,
            true,
            false,
            "2026-10-08T11:52:55Z",
        );
        assert_eq!(what, "prompt");
        assert_eq!(preview.as_deref(), Some("› hi"));
    }

    fn running_prompt_row() -> Row {
        let mut row = tape_row("prime.ask", 1, "ask", RowKind::Prompt, StatusKind::Running);
        row.duration_s = Some(1.0);
        row
    }

    /// Issue #872: a finished prompt whose adapter never reported
    /// any token counts at all -- never even a zero -- shows `—`,
    /// not a bar claiming it sent and received nothing.
    #[test]
    fn tape_row_content_shows_an_em_dash_for_a_finished_prompt_with_no_reported_counts() {
        let state = json!({"prime": {"value": null, "meta": {"completed_at": null},
            "ask": {"value": "ok", "meta": {"created_at": "2026-10-08T11:46:43Z",
                "completed_at": "2026-10-08T11:46:49Z",
                "adapter": "ollama", "model": "m", "prompt_chars": 40}}
        }});
        let plan = PlanTree::empty();
        let mut model = RunModel::new();
        model.observe(&state, &plan, ProcessState::Running);

        // The `ask` node then leaves state entirely (its `use` parent
        // completing with `outputs:`), the same shape issue #857
        // covers -- `tape_row_content` then has only `model`'s own
        // kept figures to fall back on.
        let flat = flat_from(json!({"prime": {"value": "ok", "meta": {
            "completed_at": "2026-10-08T11:46:49Z"
        }}}));
        let mut row = tape_row("prime.ask", 1, "ask", RowKind::Prompt, StatusKind::Done);
        row.duration_s = Some(6.0);
        let (what, _preview, tokens) = tape_row_content(
            &row,
            &flat,
            &plan,
            &model,
            None,
            false,
            false,
            "2026-10-08T11:46:51Z",
        );
        assert_eq!(what, "—");
        assert_eq!(tokens, TapeTokens::default());
    }

    /// §2.1's running-prompt anatomy: before the first delta, the
    /// row reads `waiting <elapsed>`, not a bogus `↑0 ↓0`.
    #[test]
    fn tape_row_content_shows_waiting_for_the_first_token() {
        let flat = flat_from(
            json!({"prime": {"value": null, "meta": {"completed_at": null},
                "ask": {"value": null, "meta": {"created_at": "2026-10-08T11:46:43Z", "completed_at": null,
                    "adapter": "ollama", "model": "m", "prompt_chars": 40,
                    "live": {"v": 1, "attempt": 0, "adapter": "ollama", "model": "m",
                        "started_at": "2026-10-08T11:46:43Z", "updated_at": "2026-10-08T11:46:44Z",
                        "streaming": true, "first_token_at": null,
                        "tokens_sent": null, "tokens_sent_estimate": 10, "tokens_received": null,
                        "tokens_received_estimate": null, "chars_received": 0,
                        "tokens_per_second": null}}}
            }}),
        );
        let plan = PlanTree::empty();
        let model = RunModel::new();
        let (what, _preview, tokens) = tape_row_content(
            &running_prompt_row(),
            &flat,
            &plan,
            &model,
            None,
            false,
            false,
            "2026-10-08T11:46:44.2Z",
        );
        assert_eq!(what, "waiting 1.2s");
        assert!(tokens.live);
    }

    /// Mid-stream with estimates only (the Ollama shape): the row
    /// reads the received estimate marked `≈` and the rate.
    #[test]
    fn tape_row_content_shows_a_mid_stream_estimate_and_rate() {
        let flat = flat_from(
            json!({"prime": {"value": null, "meta": {"completed_at": null},
                "ask": {"value": null, "meta": {"created_at": "2026-10-08T11:46:43Z", "completed_at": null,
                    "adapter": "ollama", "model": "m", "prompt_chars": 40,
                    "live": {"v": 1, "attempt": 0, "adapter": "ollama", "model": "m",
                        "started_at": "2026-10-08T11:46:43Z", "updated_at": "2026-10-08T11:46:44Z",
                        "streaming": true, "first_token_at": "2026-10-08T11:46:43.6Z",
                        "tokens_sent": null, "tokens_sent_estimate": 10, "tokens_received": null,
                        "tokens_received_estimate": 41, "chars_received": 160,
                        "tokens_per_second": 68.0}}}
            }}),
        );
        let plan = PlanTree::empty();
        let model = RunModel::new();
        let (what, _preview, tokens) = tape_row_content(
            &running_prompt_row(),
            &flat,
            &plan,
            &model,
            None,
            false,
            false,
            "2026-10-08T11:46:44Z",
        );
        assert_eq!(what, "1.0s · ↓≈41 t · 68 t/s");
        assert_eq!(tokens.received, Some(41));
        assert!(tokens.live);
    }

    /// Mid-stream with exact input tokens (the Anthropic shape:
    /// `tokens_sent` set at `message_start`) -- the token column's
    /// own sent figure is exact, never `≈`, while received stays an
    /// estimate.
    #[test]
    fn tape_row_content_shows_an_exact_sent_count_mid_stream() {
        let flat = flat_from(
            json!({"prime": {"value": null, "meta": {"completed_at": null},
                "ask": {"value": null, "meta": {"created_at": "2026-10-08T11:46:43Z", "completed_at": null,
                    "adapter": "anthropic", "model": "m", "prompt_chars": 1400,
                    "live": {"v": 1, "attempt": 0, "adapter": "anthropic", "model": "m",
                        "started_at": "2026-10-08T11:46:43Z", "updated_at": "2026-10-08T11:46:44Z",
                        "streaming": true, "first_token_at": "2026-10-08T11:46:43.7Z",
                        "tokens_sent": 348, "tokens_sent_estimate": 350, "tokens_received": null,
                        "tokens_received_estimate": 5, "chars_received": 20,
                        "tokens_per_second": null}}}
            }}),
        );
        let plan = PlanTree::empty();
        let model = RunModel::new();
        let (_what, _preview, tokens) = tape_row_content(
            &running_prompt_row(),
            &flat,
            &plan,
            &model,
            None,
            false,
            false,
            "2026-10-08T11:46:44Z",
        );
        assert_eq!(tokens.sent, Some(348));
        assert_eq!(tokens.received, Some(5));
    }

    /// A non-streaming adapter's own running row keeps today's bare
    /// elapsed-time shape -- `streaming: false` means only the sent
    /// estimate and the clock are live, so there is nothing else to
    /// show.
    #[test]
    fn tape_row_content_shows_only_elapsed_for_a_non_streaming_adapter() {
        let flat = flat_from(
            json!({"prime": {"value": null, "meta": {"completed_at": null},
                "ask": {"value": null, "meta": {"created_at": "2026-10-08T11:46:43Z", "completed_at": null,
                    "adapter": "litellm", "model": "m", "prompt_chars": 40,
                    "live": {"v": 1, "attempt": 0, "adapter": "litellm", "model": "m",
                        "started_at": "2026-10-08T11:46:43Z", "updated_at": "2026-10-08T11:46:44Z",
                        "streaming": false, "first_token_at": null,
                        "tokens_sent": null, "tokens_sent_estimate": 10, "tokens_received": null,
                        "tokens_received_estimate": null, "chars_received": null,
                        "tokens_per_second": null}}}
            }}),
        );
        let plan = PlanTree::empty();
        let model = RunModel::new();
        let (what, _preview, _tokens) = tape_row_content(
            &running_prompt_row(),
            &flat,
            &plan,
            &model,
            None,
            false,
            false,
            "2026-10-08T11:46:44Z",
        );
        assert_eq!(what, "1.0s");
    }

    /// A second attempt after a retry appends its own number.
    #[test]
    fn tape_row_content_appends_the_attempt_number_on_a_retry() {
        let flat = flat_from(
            json!({"prime": {"value": null, "meta": {"completed_at": null},
                "ask": {"value": null, "meta": {"created_at": "2026-10-08T11:46:43Z", "completed_at": null,
                    "adapter": "ollama", "model": "m", "prompt_chars": 40,
                    "live": {"v": 1, "attempt": 1, "adapter": "ollama", "model": "m",
                        "started_at": "2026-10-08T11:46:50Z", "updated_at": "2026-10-08T11:46:51Z",
                        "streaming": true, "first_token_at": null,
                        "tokens_sent": null, "tokens_sent_estimate": 10, "tokens_received": null,
                        "tokens_received_estimate": null, "chars_received": 0,
                        "tokens_per_second": null}}}
            }}),
        );
        let plan = PlanTree::empty();
        let model = RunModel::new();
        let (what, _preview, _tokens) = tape_row_content(
            &running_prompt_row(),
            &flat,
            &plan,
            &model,
            None,
            false,
            false,
            "2026-10-08T11:46:51Z",
        );
        assert_eq!(what, "waiting 1.0s · attempt 2");
    }

    /// A node whose `meta.live` is malformed (or missing entirely)
    /// shows as today, never a crash -- the elapsed time alone, since
    /// there is nothing live to read.
    #[test]
    fn tape_row_content_falls_back_to_elapsed_with_no_live_data_at_all() {
        let flat = flat_from(
            json!({"prime": {"value": null, "meta": {"completed_at": null},
                "ask": {"value": null, "meta": {"created_at": "2026-10-08T11:46:43Z", "completed_at": null,
                    "adapter": "ollama", "model": "m", "prompt_chars": 40,
                    "live": "not an object"}}
            }}),
        );
        let plan = PlanTree::empty();
        let model = RunModel::new();
        let (what, _preview, tokens) = tape_row_content(
            &running_prompt_row(),
            &flat,
            &plan,
            &model,
            None,
            false,
            false,
            "2026-10-08T11:46:44Z",
        );
        assert_eq!(what, "1.0s");
        assert_eq!(tokens, TapeTokens::default());
    }

    fn pi_live_value(extra: Value) -> Value {
        let mut live = json!({
            "v": 1, "attempt": 0, "adapter": "pi", "model": "staged",
            "started_at": "2026-10-08T11:46:43Z", "updated_at": "2026-10-08T11:46:43Z",
            "streaming": true, "first_token_at": null,
            "tokens_sent": null, "tokens_sent_estimate": 100,
            "tokens_received": null, "tokens_received_estimate": null,
            "chars_received": 0, "tokens_per_second": null
        });
        for (k, v) in extra.as_object().unwrap() {
            live.as_object_mut().unwrap().insert(k.clone(), v.clone());
        }
        live
    }

    /// Issue #884/#864: `pi`'s own `phase: "thinking"` reads
    /// `thinking Ns` on the row, the engine's own `phase_started_at`
    /// plus any `thinking_ms` already spent in an earlier thinking
    /// stretch -- not the bare elapsed time issue #675 shipped
    /// before `phase` existed.
    #[test]
    fn tape_row_content_shows_the_thinking_phase() {
        let flat = flat_from(
            json!({"prime": {"value": null, "meta": {"completed_at": null},
                "ask": {"value": null, "meta": {"created_at": "2026-10-08T11:46:43Z", "completed_at": null,
                    "adapter": "pi", "model": "staged", "prompt_chars": 40,
                    "live": pi_live_value(json!({
                        "first_token_at": "2026-10-08T11:46:44Z", "phase": "thinking", "phase_started_at": "2026-10-08T11:46:44Z", "thinking_chars": 12, "thinking_ms": 0
                    }))
                }}
            }}),
        );
        let plan = PlanTree::empty();
        let model = RunModel::new();
        let (what, _preview, _tokens) = tape_row_content(
            &running_prompt_row(),
            &flat,
            &plan,
            &model,
            None,
            false,
            false,
            "2026-10-08T11:46:49Z",
        );
        assert_eq!(what, "thinking 5.0s");
    }

    /// Once `phase` reads `"writing"` with no thinking time at all
    /// (`thinking_ms` zero), the row reads `writing Ns` alone --
    /// never a bogus `· thought 0.0s`.
    #[test]
    fn tape_row_content_shows_the_writing_phase_with_thinking_ms_zero() {
        let flat = flat_from(
            json!({"prime": {"value": null, "meta": {"completed_at": null},
                "ask": {"value": null, "meta": {"created_at": "2026-10-08T11:46:43Z", "completed_at": null,
                    "adapter": "pi", "model": "staged", "prompt_chars": 40,
                    "live": pi_live_value(json!({
                        "first_token_at": "2026-10-08T11:46:44Z", "phase": "writing",
                        "phase_started_at": "2026-10-08T11:46:44Z", "thinking_ms": 0, "text_tail": "The roof is red."
                    }))
                }}
            }}),
        );
        let plan = PlanTree::empty();
        let model = RunModel::new();
        let (what, _preview, _tokens) = tape_row_content(
            &running_prompt_row(),
            &flat,
            &plan,
            &model,
            None,
            false,
            false,
            "2026-10-08T11:46:49Z",
        );
        assert_eq!(what, "writing 5.0s");
    }

    /// The same, with `thinking_ms` absent entirely rather than
    /// present and zero.
    #[test]
    fn tape_row_content_shows_the_writing_phase_with_thinking_ms_absent() {
        let flat = flat_from(
            json!({"prime": {"value": null, "meta": {"completed_at": null},
                "ask": {"value": null, "meta": {"created_at": "2026-10-08T11:46:43Z", "completed_at": null,
                    "adapter": "pi", "model": "staged", "prompt_chars": 40,
                    "live": pi_live_value(json!({
                        "first_token_at": "2026-10-08T11:46:44Z", "phase": "writing",
                        "phase_started_at": "2026-10-08T11:46:44Z", "text_tail": "The roof is red."
                    }))
                }}
            }}),
        );
        let plan = PlanTree::empty();
        let model = RunModel::new();
        let (what, _preview, _tokens) = tape_row_content(
            &running_prompt_row(),
            &flat,
            &plan,
            &model,
            None,
            false,
            false,
            "2026-10-08T11:46:49Z",
        );
        assert_eq!(what, "writing 5.0s");
    }

    /// An engine that publishes `phase` without either
    /// `phase_started_at` or `thinking_ms` gives the row only the
    /// bare phase word, no times at all -- never a crash reading a
    /// key that isn't there.
    #[test]
    fn tape_row_content_shows_the_bare_phase_word_with_neither_timing_key() {
        let flat = flat_from(
            json!({"prime": {"value": null, "meta": {"completed_at": null},
                "ask": {"value": null, "meta": {"created_at": "2026-10-08T11:46:43Z", "completed_at": null,
                    "adapter": "pi", "model": "staged", "prompt_chars": 40,
                    "live": pi_live_value(json!({
                        "first_token_at": "2026-10-08T11:46:44Z", "phase": "writing"
                    }))
                }}
            }}),
        );
        let plan = PlanTree::empty();
        let model = RunModel::new();
        let (what, _preview, _tokens) = tape_row_content(
            &running_prompt_row(),
            &flat,
            &plan,
            &model,
            None,
            false,
            false,
            "2026-10-08T11:46:49Z",
        );
        assert_eq!(what, "writing");
    }

    /// Once `phase` reads `"writing"`, the row reads `writing Ns ·
    /// thought Ms` -- `Ns` the time since the engine's own
    /// `phase_started_at`, `Ms` `thinking_ms`, the time already
    /// spent thinking before this writing stretch began.
    #[test]
    fn tape_row_content_shows_the_writing_phase_with_a_thought_time() {
        let plan = PlanTree::empty();
        let mut model = RunModel::new();
        let writing = json!({"prime": {"value": null, "meta": {"completed_at": null},
            "ask": {"value": null, "meta": {"created_at": "2026-10-08T11:46:43Z", "completed_at": null,
                "adapter": "pi", "model": "staged", "prompt_chars": 40,
                "live": pi_live_value(json!({
                    "first_token_at": "2026-10-08T11:46:44Z", "updated_at": "2026-10-08T11:46:49Z",
                    "phase": "writing", "phase_started_at": "2026-10-08T11:46:49Z", "thinking_ms": 5000, "text_tail": "The roof is red."
                }))
            }}
        }});
        model.observe(&writing, &plan, ProcessState::Running);
        let flat = flat_from(writing);
        let (what, preview, _tokens) = tape_row_content(
            &running_prompt_row(),
            &flat,
            &plan,
            &model,
            None,
            true,
            false,
            "2026-10-08T11:46:51Z",
        );
        assert_eq!(what, "writing 2.0s · thought 5.0s");
        // The left cut to the row's real drawn width, and the ⋯ that
        // marks it, are a front end's own job -- this only collapses
        // whitespace.
        assert_eq!(preview.as_deref(), Some("The roof is red."));
    }

    /// The detail pane's own `Status` field
    /// reads the same capitalised phase text while the prompt is
    /// writing, with no attempt suffix -- the pane already has its
    /// own `Attempt` field for that.
    #[test]
    fn tape_prompt_pane_status_phase_text_capitalises_the_writing_phase() {
        let plan = PlanTree::empty();
        let mut model = RunModel::new();
        let thinking = json!({"prime": {"value": null, "meta": {"completed_at": null},
            "ask": {"value": null, "meta": {"created_at": "2026-10-08T11:46:43Z", "completed_at": null,
                "adapter": "pi", "model": "staged", "prompt_chars": 40,
                "live": pi_live_value(json!({
                    "first_token_at": "2026-10-08T11:46:44Z", "phase": "thinking"
                }))
            }}
        }});
        model.observe(&thinking, &plan, ProcessState::Running);
        let writing = json!({"prime": {"value": null, "meta": {"completed_at": null},
            "ask": {"value": null, "meta": {"created_at": "2026-10-08T11:46:43Z", "completed_at": null,
                "adapter": "pi", "model": "staged", "prompt_chars": 40,
                "live": pi_live_value(json!({
                    "first_token_at": "2026-10-08T11:46:44Z", "updated_at": "2026-10-08T11:46:49Z",
                    "phase": "writing", "phase_started_at": "2026-10-08T11:46:49Z", "thinking_ms": 5000, "text_tail": "The roof is red."
                }))
            }}
        }});
        model.observe(&writing, &plan, ProcessState::Running);
        let flat = flat_from(writing);
        let now = "2026-10-08T11:46:51Z";
        let live =
            crate::model::prompt_live_figures(flat.get("prime.ask"), "prime.ask", &model, now)
                .unwrap();
        let text = tape_prompt_pane_status_phase_text(&live, Some(8.0));
        assert_eq!(text.as_deref(), Some("Writing 2.0s · thought 5.0s"));
    }

    /// The same field while the model is still thinking -- `Thinking
    /// Ns`, not `Waiting`/`Writing`.
    #[test]
    fn tape_prompt_pane_status_phase_text_capitalises_the_thinking_phase() {
        let flat = flat_from(
            json!({"prime": {"value": null, "meta": {"completed_at": null},
                "ask": {"value": null, "meta": {"created_at": "2026-10-08T11:46:43Z", "completed_at": null,
                    "adapter": "pi", "model": "staged", "prompt_chars": 40,
                    "live": pi_live_value(json!({
                        "first_token_at": "2026-10-08T11:46:44Z", "phase": "thinking", "phase_started_at": "2026-10-08T11:46:44Z", "thinking_chars": 12, "thinking_ms": 0
                    }))
                }}
            }}),
        );
        let model = RunModel::new();
        let now = "2026-10-08T11:46:49Z";
        let live =
            crate::model::prompt_live_figures(flat.get("prime.ask"), "prime.ask", &model, now)
                .unwrap();
        let text = tape_prompt_pane_status_phase_text(&live, Some(6.0));
        assert_eq!(text.as_deref(), Some("Thinking 5.0s"));
    }

    /// Without a `phase` from the adapter at all, the pane's own
    /// `Status` field has nothing of this kind to read -- today's
    /// bare elapsed time keeps showing instead (issue #864 bullet
    /// 3: "without a phase from the adapter, today's wording").
    #[test]
    fn tape_prompt_pane_status_phase_text_is_none_without_a_phase_at_all() {
        let flat = flat_from(
            json!({"prime": {"value": null, "meta": {"completed_at": null},
                "ask": {"value": null, "meta": {"created_at": "2026-10-08T11:46:43Z", "completed_at": null,
                    "adapter": "ollama", "model": "m", "prompt_chars": 40,
                    "live": {"v": 1, "attempt": 0, "adapter": "ollama", "model": "m",
                        "started_at": "2026-10-08T11:46:43Z", "updated_at": "2026-10-08T11:46:44Z",
                        "streaming": true, "first_token_at": null,
                        "tokens_sent": null, "tokens_sent_estimate": 100,
                        "tokens_received": null, "tokens_received_estimate": null,
                        "chars_received": 0, "tokens_per_second": null}
                }}
            }}),
        );
        let model = RunModel::new();
        let now = "2026-10-08T11:46:49Z";
        let live =
            crate::model::prompt_live_figures(flat.get("prime.ask"), "prime.ask", &model, now)
                .unwrap();
        assert_eq!(tape_prompt_pane_status_phase_text(&live, Some(6.0)), None);
    }

    /// A running prompt's own preview is the
    /// one kind a front end cuts from the left -- true only once
    /// there is reply text to show, never while still waiting for
    /// the first token, and never for a row that isn't a running
    /// prompt at all.
    #[test]
    fn tape_row_preview_is_reply_tail_is_true_once_the_reply_has_started() {
        let plan = PlanTree::empty();
        let mut model = RunModel::new();
        let writing = json!({"prime": {"value": null, "meta": {"completed_at": null},
            "ask": {"value": null, "meta": {"created_at": "2026-10-08T11:46:43Z", "completed_at": null,
                "adapter": "pi", "model": "staged", "prompt_chars": 40,
                "live": pi_live_value(json!({
                    "first_token_at": "2026-10-08T11:46:44Z", "phase": "writing",
                    "text_tail": "The roof is red."
                }))
            }}
        }});
        model.observe(&writing, &plan, ProcessState::Running);
        let flat = flat_from(writing);
        let now = "2026-10-08T11:46:51Z";
        assert!(tape_row_preview_is_reply_tail(
            &running_prompt_row(),
            &flat,
            &model,
            now
        ));
    }

    #[test]
    fn tape_row_preview_is_reply_tail_is_false_while_still_waiting_for_the_first_token() {
        let flat = flat_from(
            json!({"prime": {"value": null, "meta": {"completed_at": null},
                "ask": {"value": null, "meta": {"created_at": "2026-10-08T11:46:43Z", "completed_at": null,
                    "adapter": "pi", "model": "staged", "prompt_chars": 40,
                    "live": pi_live_value(json!({}))
                }}
            }}),
        );
        let model = RunModel::new();
        let now = "2026-10-08T11:46:44Z";
        assert!(!tape_row_preview_is_reply_tail(
            &running_prompt_row(),
            &flat,
            &model,
            now
        ));
    }

    #[test]
    fn tape_row_preview_is_reply_tail_is_false_for_a_row_that_is_not_running() {
        let flat = flat_from(
            json!({"prime": {"value": null, "meta": {"completed_at": "2026-10-08T11:46:49Z"},
                "ask": {"value": "ok", "meta": {"created_at": "2026-10-08T11:46:43Z",
                    "completed_at": "2026-10-08T11:46:49Z",
                    "adapter": "pi", "model": "staged", "prompt_chars": 40}}
            }}),
        );
        let model = RunModel::new();
        let now = "2026-10-08T11:46:51Z";
        let mut row = running_prompt_row();
        row.status = RowStatus {
            kind: StatusKind::Done,
            skip_reason: None,
            retrying: false,
        };
        assert!(!tape_row_preview_is_reply_tail(&row, &flat, &model, now));
    }

    /// Before any reply text at all, the preview
    /// line is the prompt's own last line, not its first.
    #[test]
    fn tape_row_content_previews_the_prompts_own_last_line_before_any_reply() {
        let flat = flat_from(
            json!({"prime": {"value": null, "meta": {"completed_at": null},
                "ask": {"value": null, "meta": {"created_at": "2026-10-08T11:46:43Z", "completed_at": null,
                    "adapter": "pi", "model": "staged", "prompt_chars": 40,
                    "prompt_sent": "Draw the roof.\n\nBe brief.",
                    "live": pi_live_value(json!({}))
                }}
            }}),
        );
        let plan = PlanTree::empty();
        let model = RunModel::new();
        let (_what, preview, _tokens) = tape_row_content(
            &running_prompt_row(),
            &flat,
            &plan,
            &model,
            None,
            true,
            false,
            "2026-10-08T11:46:44Z",
        );
        assert_eq!(preview.as_deref(), Some("› Be brief."));
    }

    fn running_agent_row() -> Row {
        let mut row = tape_row(
            "prime.fixer",
            1,
            "fixer",
            RowKind::Tool,
            StatusKind::Running,
        );
        row.duration_s = Some(72.0);
        row
    }

    /// Issue #703's rule 1: an agent row's own running text, elapsed
    /// then turn then current tool (with its own elapsed) then
    /// context, in that order.
    #[test]
    fn tape_row_content_shows_the_running_agent_summary() {
        let flat = flat_from(
            json!({"prime": {"value": null, "meta": {"completed_at": null},
                "fixer": {"value": null, "meta": {
                    "created_at": "2026-01-01T11:51:42Z", "completed_at": null, "provider": "agent",
                    "live": {
                        "engine": "pi", "turns": 4, "updated_at": "2026-01-01T11:52:54Z",
                        "current_tool": {"name": "bash", "started_at": "2026-01-01T11:52:42Z"},
                        "context_tokens": 41000, "context_window": 200000
                    }
                }}
            }}),
        );
        let plan = PlanTree::empty();
        let model = RunModel::new();
        let (what, _preview, _tokens) = tape_row_content(
            &running_agent_row(),
            &flat,
            &plan,
            &model,
            None,
            false,
            false,
            "2026-01-01T11:52:54Z",
        );
        assert_eq!(what, "1m12s · turn 4 · bash 12.0s · ctx 41k/200k");
    }

    /// Before the agent tool's very first `meta.live` write, the
    /// elapsed time alone -- the same shape a non-streaming tool's
    /// own running row reads.
    #[test]
    fn tape_row_content_shows_only_elapsed_for_an_agent_with_no_live_data_yet() {
        let flat = flat_from(
            json!({"prime": {"value": null, "meta": {"completed_at": null},
                "fixer": {"value": null, "meta": {
                    "created_at": "2026-01-01T11:51:42Z", "completed_at": null, "provider": "agent"
                }}
            }}),
        );
        let plan = PlanTree::empty();
        let model = RunModel::new();
        let (what, _preview, _tokens) = tape_row_content(
            &running_agent_row(),
            &flat,
            &plan,
            &model,
            None,
            false,
            false,
            "2026-01-01T11:52:54Z",
        );
        assert_eq!(what, "1m12s");
    }

    /// `repair` replaces `turn N` while `phase` is `repair`.
    #[test]
    fn tape_row_content_shows_repair_in_place_of_the_turn_number() {
        let flat = flat_from(
            json!({"prime": {"value": null, "meta": {"completed_at": null},
                "fixer": {"value": null, "meta": {
                    "created_at": "2026-01-01T11:51:42Z", "completed_at": null, "provider": "agent",
                    "live": {
                        "engine": "pi", "turns": 4, "phase": "repair",
                        "updated_at": "2026-01-01T11:52:54Z"
                    }
                }}
            }}),
        );
        let plan = PlanTree::empty();
        let model = RunModel::new();
        let (what, _preview, _tokens) = tape_row_content(
            &running_agent_row(),
            &flat,
            &plan,
            &model,
            None,
            false,
            false,
            "2026-01-01T11:52:54Z",
        );
        assert_eq!(what, "1m12s · repair");
    }

    /// `attempt N` follows on a retry.
    #[test]
    fn tape_row_content_shows_the_attempt_number_on_a_retried_agent() {
        let flat = flat_from(
            json!({"prime": {"value": null, "meta": {"completed_at": null},
                "fixer": {"value": null, "meta": {
                    "created_at": "2026-01-01T11:51:42Z", "completed_at": null, "provider": "agent",
                    "live": {
                        "engine": "pi", "turns": 1, "attempt": 2,
                        "updated_at": "2026-01-01T11:52:54Z"
                    }
                }}
            }}),
        );
        let plan = PlanTree::empty();
        let model = RunModel::new();
        let (what, _preview, _tokens) = tape_row_content(
            &running_agent_row(),
            &flat,
            &plan,
            &model,
            None,
            false,
            false,
            "2026-01-01T11:52:54Z",
        );
        assert_eq!(what, "1m12s · turn 1 · attempt 2");
    }

    /// Issue #952: a running agent whose record is 41 seconds old is
    /// in a long model turn, not stopped.
    #[test]
    fn tape_row_content_shows_how_long_a_running_agent_has_been_quiet() {
        let flat = flat_from(
            json!({"prime": {"value": null, "meta": {"completed_at": null},
                "fixer": {"value": null, "meta": {
                    "created_at": "2026-01-01T11:51:42Z", "completed_at": null, "provider": "agent",
                    "live": {
                        "engine": "pi", "turns": 4, "updated_at": "2026-01-01T11:52:13Z",
                        "current_tool": {"name": "bash", "started_at": "2026-01-01T11:52:12Z"},
                        "context_tokens": 41000
                    }
                }}
            }}),
        );
        let plan = PlanTree::empty();
        let model = RunModel::new();
        let (what, _preview, _tokens) = tape_row_content(
            &running_agent_row(),
            &flat,
            &plan,
            &model,
            None,
            false,
            false,
            "2026-01-01T11:52:54Z",
        );
        assert_eq!(what, "1m12s · turn 4 · quiet 41s · bash 42.0s · ctx 41k");
    }

    /// The leftover of an interrupted run reads `stopped`: once
    /// Ctrl-C/SIGTERM lands, the status moves straight to `Cancelled`
    /// with no `completed_at` ever written, but the node keeps the
    /// same `meta.live` a still-running session would have had.
    #[test]
    fn tape_row_content_shows_stopped_for_a_cancelled_agent_leftover() {
        let flat = flat_from(
            json!({"prime": {"value": null, "meta": {"completed_at": null},
                "fixer": {"value": null, "meta": {
                    "created_at": "2026-01-01T11:51:42Z", "completed_at": null, "provider": "agent",
                    "live": {
                        "engine": "pi", "turns": 4, "updated_at": "2026-01-01T11:40:00Z",
                        "current_tool": {"name": "bash", "started_at": "2026-01-01T11:39:00Z"},
                        "context_tokens": 41000
                    }
                }}
            }}),
        );
        let plan = PlanTree::empty();
        let model = RunModel::new();
        let mut row = running_agent_row();
        row.status.kind = StatusKind::Cancelled;
        // Stopped from the moment the run ends, however recent the
        // record still is.
        for now in ["2026-01-01T11:40:01Z", "2026-01-01T11:52:54Z"] {
            let (what, _preview, _tokens) =
                tape_row_content(&row, &flat, &plan, &model, None, false, false, now);
            assert_eq!(what, "1m12s · stopped · turn 4");
        }
    }

    /// `tape_running_agent_what`'s own " · "-separated pieces are in
    /// cut-from-the-right order -- context, then the tool, then the
    /// turn, never reordered -- since each shorter string is simply
    /// the longest prefix of the one before it. The actual width-cut
    /// (`oscilloscope`'s own `tape_agent_what_text`, which drops
    /// whole pieces rather than trimming into one) has its own test
    /// against a real rendered row.
    #[test]
    fn tape_row_content_running_agent_cuts_from_the_right_at_narrow_widths() {
        let live = crate::model::AgentLive::from_value(&json!({
            "engine": "pi", "turns": 4, "updated_at": "2026-01-01T11:52:54Z",
            "current_tool": {"name": "bash", "started_at": "2026-01-01T11:52:42Z"},
            "context_tokens": 41000, "context_window": 200000
        }))
        .unwrap();
        let full = tape_running_agent_what(Some(72.0), &live, true, "2026-01-01T11:52:54Z");
        assert_eq!(full, "1m12s · turn 4 · bash 12.0s · ctx 41k/200k");
        let no_context = tape_running_agent_what(
            Some(72.0),
            &crate::model::AgentLive::from_value(&json!({
                "engine": "pi", "turns": 4, "updated_at": "2026-01-01T11:52:54Z",
                "current_tool": {"name": "bash", "started_at": "2026-01-01T11:52:42Z"}
            }))
            .unwrap(),
            true,
            "2026-01-01T11:52:54Z",
        );
        assert!(full.starts_with(&no_context), "{full:?} vs {no_context:?}");
        let no_tool = tape_running_agent_what(
            Some(72.0),
            &crate::model::AgentLive::from_value(&json!({
                "engine": "pi", "turns": 4, "updated_at": "2026-01-01T11:52:54Z"
            }))
            .unwrap(),
            true,
            "2026-01-01T11:52:54Z",
        );
        assert!(
            no_context.starts_with(&no_tool),
            "{no_context:?} vs {no_tool:?}"
        );
        let elapsed_only = tape_running_agent_what(
            Some(72.0),
            &crate::model::AgentLive::from_value(&json!({
                "updated_at": "2026-01-01T11:52:54Z"
            }))
            .unwrap(),
            true,
            "2026-01-01T11:52:54Z",
        );
        assert!(
            no_tool.starts_with(&elapsed_only),
            "{no_tool:?} vs {elapsed_only:?}"
        );
        assert_eq!(elapsed_only, "1m12s");
    }

    /// Issue #703's rule 2: a finished agent row's own text, from
    /// `meta.raw`, cut from the right.
    #[test]
    fn tape_row_content_shows_the_finished_agent_summary() {
        let flat = flat_from(
            json!({"prime": {"value": null, "meta": {"completed_at": null},
                "fixer": {"value": "ok", "meta": {
                    "created_at": "2026-01-01T11:51:42Z", "completed_at": "2026-01-01T11:51:56.1Z",
                    "provider": "agent",
                    "raw": {"turns": 3, "tool_calls": 12, "files_changed": 2, "lines_added": 3, "lines_removed": 1}
                }}
            }}),
        );
        let plan = PlanTree::empty();
        let model = RunModel::new();
        let mut row = tape_row("prime.fixer", 1, "fixer", RowKind::Tool, StatusKind::Done);
        row.duration_s = Some(14.1);
        let (what, _preview, _tokens) = tape_row_content(
            &row,
            &flat,
            &plan,
            &model,
            None,
            false,
            false,
            "2026-01-01T11:52:00Z",
        );
        assert_eq!(what, "14.1s · 2 files +3 −1 · 3 turns · 12 tools");
    }

    /// A failed agent keeps today's error text, never the finished
    /// summary.
    #[test]
    fn tape_row_content_a_failed_agent_keeps_the_error_text() {
        let flat = flat_from(
            json!({"prime": {"value": null, "meta": {"completed_at": null},
                "fixer": {"value": null, "meta": {
                    "created_at": "2026-01-01T11:51:42Z", "completed_at": "2026-01-01T11:51:56Z",
                    "provider": "agent", "error": "the session failed"
                }}
            }}),
        );
        let plan = PlanTree::empty();
        let model = RunModel::new();
        let mut row = tape_row("prime.fixer", 1, "fixer", RowKind::Tool, StatusKind::Failed);
        row.duration_s = Some(14.1);
        let (what, _preview, _tokens) = tape_row_content(
            &row,
            &flat,
            &plan,
            &model,
            None,
            false,
            false,
            "2026-01-01T11:52:00Z",
        );
        assert_eq!(what, "✗ the session failed");
    }

    /// Issue #739: a finished prompt whose reply is JSON reads a
    /// short summary, never the raw JSON.
    #[test]
    fn tape_row_content_summarises_a_json_reply_instead_of_showing_raw_json() {
        let flat = flat_from(
            json!({"prime": {"value": null, "meta": {"completed_at": null},
                "edit": {"value": {"edits": [{"replace": "  const x = 1;"}]}, "meta": {
                    "created_at": "2026-01-01T11:51:42Z", "completed_at": "2026-01-01T11:51:56Z",
                    "tokens_sent": 31100, "tokens_received": 2300
                }}
            }}),
        );
        let plan = PlanTree::empty();
        let model = RunModel::new();
        let row = tape_row("prime.edit", 1, "edit", RowKind::Prompt, StatusKind::Done);
        let (what, _preview, _tokens) = tape_row_content(
            &row,
            &flat,
            &plan,
            &model,
            None,
            false,
            false,
            "2026-01-01T11:52:00Z",
        );
        assert_eq!(what, "↑31.1k ↓2.3k · edits 1 item");
    }

    /// Issue #739's rule 1 fallthrough: an agent step whose `meta.raw`
    /// has none of turns, tool calls or files changed falls through
    /// to the shared summary on its own value, rather than reading
    /// only the bare duration.
    #[test]
    fn tape_row_content_agent_with_nothing_recorded_falls_through_to_the_value_summary() {
        let flat = flat_from(
            json!({"prime": {"value": null, "meta": {"completed_at": null},
                "fixer": {"value": {"summary": "Fixed the bug. More detail."}, "meta": {
                    "created_at": "2026-01-01T11:51:42Z", "completed_at": "2026-01-01T11:51:56.1Z",
                    "provider": "agent"
                }}
            }}),
        );
        let plan = PlanTree::empty();
        let model = RunModel::new();
        let mut row = tape_row("prime.fixer", 1, "fixer", RowKind::Tool, StatusKind::Done);
        row.duration_s = Some(14.1);
        let (what, _preview, _tokens) = tape_row_content(
            &row,
            &flat,
            &plan,
            &model,
            None,
            false,
            false,
            "2026-01-01T11:52:00Z",
        );
        assert_eq!(what, "14.1s · Fixed the bug.");
    }

    #[test]
    fn header_line_has_no_truncation_at_120_columns() {
        let header = base_header();
        let segments = header_line(
            &header,
            "2026-10-08T11:52:55Z",
            &utc(),
            120,
            true,
            0,
            Some(Screen::Tape),
        );
        let text = header_line_text(&segments);
        assert!(text.contains("feature-0417.yml"));
        assert!(text.contains("running"));
        assert!(text.contains("47m57s"));
        assert!(text.contains("11:52:55"));
        assert!(text.contains("loop ETA ~11:58"));
        assert!(text.contains("[0 tape]"));
        assert!(text.contains("2 flow"));
        assert_eq!(text.chars().count(), segments_width(&segments));
    }

    /// Issue #908: `--glance`'s own line shows the run's own name in
    /// place of the file name when the run has one -- and no
    /// generated name, which this line never shows.
    #[test]
    fn header_line_shows_the_runs_name_in_place_of_the_file_name() {
        let mut header = base_header();
        header.label = Some("ticket 42".to_string());
        header.run_id = Some("936ff268-5f52-479a-887f-fda1a47dae63".to_string());
        let text = header_line_text(&header_line(
            &header,
            "2026-10-08T11:52:55Z",
            &utc(),
            120,
            false,
            0,
            None,
        ));
        assert!(text.starts_with("◉ ticket 42 · ♥ running"), "{text:?}");
        assert!(!text.contains("feature-0417.yml"), "{text:?}");
        assert!(!text.contains("square-jay"), "{text:?}");

        header.label = None;
        let text = header_line_text(&header_line(
            &header,
            "2026-10-08T11:52:55Z",
            &utc(),
            120,
            false,
            0,
            None,
        ));
        assert!(
            text.starts_with("◉ feature-0417.yml · ♥ running"),
            "{text:?}"
        );
    }

    /// A run's own name too long for the line keeps its start, cut
    /// with `…`, where a file name keeps its tail.
    #[test]
    fn header_line_cuts_a_long_runs_name_at_its_end() {
        let mut header = base_header();
        header.label = Some(format!("ticket 42 {}", "x".repeat(80)));
        let text = header_line_text(&header_line(
            &header,
            "2026-10-08T11:52:55Z",
            &utc(),
            60,
            false,
            0,
            None,
        ));
        assert!(text.starts_with("◉ ticket 42… · ♥ running"), "{text:?}");
        assert!(text.chars().count() <= 60, "{text:?}");
    }

    #[test]
    fn header_line_shows_the_history_eta_in_place_of_the_loop_eta() {
        let mut header = base_header();
        header.history_eta_ts = Some("2026-10-08T12:05:00Z".to_string());
        let segments = header_line(
            &header,
            "2026-10-08T11:52:55Z",
            &utc(),
            120,
            true,
            0,
            Some(Screen::Tape),
        );
        let text = header_line_text(&segments);
        assert!(text.contains("ETA ~12:05"), "{text}");
        assert!(!text.contains("loop ETA"), "{text}");
    }

    #[test]
    fn header_line_shows_eta_question_mark_once_past_the_usual_end() {
        let mut header = base_header();
        header.history_eta_past_usual = true;
        let segments = header_line(
            &header,
            "2026-10-08T11:52:55Z",
            &utc(),
            120,
            true,
            0,
            Some(Screen::Tape),
        );
        let text = header_line_text(&segments);
        assert!(text.contains("ETA ?"), "{text}");
        assert!(!text.contains("loop ETA"), "{text}");
    }

    #[test]
    fn header_line_shows_a_report_in_place_of_a_run_id() {
        let mut header = base_header();
        header.latest_report = Some(crate::render::HeaderReport {
            level: crate::observe::ReportLevel::Info,
            message: "fixing 1 blocker".to_string(),
            ts: "2026-10-08T11:52:00Z".to_string(),
        });
        let segments = header_line(
            &header,
            "2026-10-08T11:52:55Z",
            &utc(),
            120,
            true,
            0,
            Some(Screen::Tape),
        );
        let text = header_line_text(&segments);
        assert!(text.contains("\u{25b8} fixing 1 blocker"));
        assert!(!text.contains("run_id"));
    }

    #[test]
    fn header_line_shrinks_tabs_to_numbers_first() {
        let header = base_header();
        let wide = header_line(
            &header,
            "2026-10-08T11:52:55Z",
            &utc(),
            120,
            true,
            0,
            Some(Screen::Tape),
        );
        let wide_text = header_line_text(&wide);
        let narrow = header_line(
            &header,
            "2026-10-08T11:52:55Z",
            &utc(),
            100,
            true,
            0,
            Some(Screen::Tape),
        );
        let narrow_text = header_line_text(&narrow);
        assert!(narrow_text.chars().count() <= wide_text.chars().count());
        // Status/elapsed/clock survive even once the line had to
        // shrink the tabs or anything else.
        assert!(narrow_text.contains("running"));
        assert!(narrow_text.contains("11:52:55"));
    }

    fn long_header() -> crate::render::Header {
        let mut header = base_header();
        header.document = "a-fairly-long-orchestration-document-name.yml".to_string();
        header.latest_report = Some(crate::render::HeaderReport {
            level: crate::observe::ReportLevel::Info,
            message: "a somewhat long report message that will not fit".to_string(),
            ts: "2026-10-08T11:52:00Z".to_string(),
        });
        header
    }

    #[test]
    fn header_line_truncates_report_before_document_at_80_columns() {
        let header = long_header();
        let segments = header_line(
            &header,
            "2026-10-08T11:52:55Z",
            &utc(),
            80,
            true,
            0,
            Some(Screen::Tape),
        );
        let text = header_line_text(&segments);
        // The report is already down to a bare `▸` (step 2) before the
        // document starts giving up its own head (step 3) -- and the
        // ETA (step 4) survives both, since this width doesn't need
        // it dropped too.
        assert_eq!(
            text,
            "⠔⠒⠒⠤⠤⠔⠒⠒ …yml · ♥ running 47m57s · 11:52:55 · loop ETA ~11:58 · ▸   [0]  1  2  3"
        );
    }

    #[test]
    fn header_line_drops_eta_before_status_at_50_columns() {
        let header = long_header();
        let segments = header_line(
            &header,
            "2026-10-08T11:52:55Z",
            &utc(),
            50,
            true,
            0,
            Some(Screen::Tape),
        );
        let text = header_line_text(&segments);
        // Squeezed enough to drop the document to nothing and the
        // report to a bare `▸` and the ETA entirely -- but status,
        // elapsed and the clock are all still there, untruncated.
        assert_eq!(
            text,
            "⠔⠒⠒⠤⠤⠔⠒⠒  · ♥ running 47m57s · 11:52:55 · ▸   [0]  1  2  3"
        );
    }

    #[test]
    fn header_line_truncation_order_holds_at_every_required_width_without_a_report() {
        let header = base_header();
        let expected = [
            (
                50u16,
                "⠔⠒⠒⠤⠤⠔⠒⠒  · ♥ running 47m57s · 11:52:55   [0]  1  2  3",
            ),
            (
                80,
                "⠔⠒⠒⠤⠤⠔⠒⠒ …417.yml · ♥ running 47m57s · 11:52:55 · loop ETA ~11:58   [0]  1  2  3",
            ),
            (
                100,
                "⠔⠒⠒⠤⠤⠔⠒⠒ feature-0417.yml · ♥ running 47m57s · 11:52:55 · loop ETA ~11:58   [0]  1  2  3",
            ),
            (
                120,
                "⠔⠒⠒⠤⠤⠔⠒⠒ feature-0417.yml · ♥ running 47m57s · 11:52:55 · loop ETA ~11:58   [0 tape]  1 signal  2 flow  3 store",
            ),
        ];
        for (width, want) in expected {
            let segments = header_line(
                &header,
                "2026-10-08T11:52:55Z",
                &utc(),
                width,
                true,
                0,
                Some(Screen::Tape),
            );
            assert_eq!(header_line_text(&segments), want, "at {width} columns");
        }
    }

    #[test]
    fn header_line_truncation_order_holds_at_every_required_width_with_a_report() {
        let mut header = base_header();
        header.latest_report = Some(crate::render::HeaderReport {
            level: crate::observe::ReportLevel::Info,
            message: "fixing 1 blocker".to_string(),
            ts: "2026-10-08T11:52:00Z".to_string(),
        });
        let expected = [
            (
                50u16,
                "⠔⠒⠒⠤⠤⠔⠒⠒  · ♥ running 47m57s · 11:52:55 · ▸   [0]  1  2  3",
            ),
            (
                80,
                "⠔⠒⠒⠤⠤⠔⠒⠒ …yml · ♥ running 47m57s · 11:52:55 · loop ETA ~11:58 · ▸   [0]  1  2  3",
            ),
            (
                100,
                "⠔⠒⠒⠤⠤⠔⠒⠒ feature-0417.yml · ♥ running 47m57s · 11:52:55 · loop ETA ~11:58 · ▸ fixing…   [0]  1  2  3",
            ),
            (
                120,
                "⠔⠒⠒⠤⠤⠔⠒⠒ feature-0417.yml · ♥ running 47m57s · 11:52:55 · loop ETA ~11:58 · ▸ fixing 1 blocker   [0]  1  2  3",
            ),
        ];
        for (width, want) in expected {
            let segments = header_line(
                &header,
                "2026-10-08T11:52:55Z",
                &utc(),
                width,
                true,
                0,
                Some(Screen::Tape),
            );
            assert_eq!(header_line_text(&segments), want, "at {width} columns");
        }
    }

    #[test]
    fn header_line_with_no_screen_omits_the_tabs() {
        let header = base_header();
        let segments = header_line(&header, "2026-10-08T11:52:55Z", &utc(), 120, true, 0, None);
        let text = header_line_text(&segments);
        assert!(!text.contains("overview"));
        assert!(!text.contains("flow"));
        assert!(
            segments
                .iter()
                .all(|s| !matches!(s.role, HeaderRole::TabActive | HeaderRole::TabInactive))
        );
    }

    #[test]
    fn header_line_no_animation_uses_a_static_dot() {
        let header = base_header();
        let segments = header_line(
            &header,
            "2026-10-08T11:52:55Z",
            &utc(),
            120,
            false,
            7,
            Some(Screen::Tape),
        );
        assert_eq!(segments[0].role, HeaderRole::Icon);
        assert_eq!(segments[0].text, "\u{25c9}");
    }

    fn program_with_ifs() -> electricity_bytecode::Program {
        // A directory per call, not per process: tests run on parallel
        // threads, and each call removes its own directory when it's done.
        static CALLS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let call = CALLS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let tmp =
            std::env::temp_dir().join(format!("osi-screens-test-{}-{call}", std::process::id()));
        std::fs::create_dir_all(&tmp).unwrap();
        let path = tmp.join("doc.yml");
        std::fs::write(
            &path,
            r#"effects:
  - name: plan
    type: prompt
    provider: scripted
    template: "plan"
  - name: check
    type: if
    if:
      mode: cel
      expr: "true"
    then:
      - name: taken
        type: tool
        provider: shell
        params:
          command: echo
          args: ["ok"]
    else:
      - name: untaken
        type: tool
        provider: shell
        params:
          command: echo
          args: ["no"]
"#,
        )
        .unwrap();
        let program = crate::plan::compile(&path, None, &indexmap::IndexMap::new())
            .expect("document compiles");
        std::fs::remove_dir_all(&tmp).ok();
        program
    }

    fn flat_from(json: Value) -> BTreeMap<String, NodeMeta<'static>> {
        crate::model::flatten_state(crate::model::test_value(json))
    }

    /// A named tree loop (`fan`, `max_concurrency: 2`) with one
    /// prompt body (`ask`) -- issue #631's own now-pane fix needs a
    /// step that is confirmed running by `--events` alone, before it
    /// ever gets a state node of its own (DESIGN.md §1.4), which only
    /// a tree-loop pass's prompt can be.
    fn tree_loop_with_prompt_plan() -> PlanTree {
        use electricity_bytecode::{
            EffectPath, Escape, LeafKind, LoopFlow, LoopId, LoopSpec, NodeKind, OnError, Op,
            Program, PromptContent, PromptOp, PromptType, Region, TemplateText,
        };
        let root_path = EffectPath::root();
        let loop_path = root_path.clone().push_name("fan");
        let pass_path = loop_path.clone().push_pass(LoopId(0));
        let ask_path = pass_path.push_name("ask");
        let ask = Op {
            path: ask_path,
            name: Some("ask".to_string()),
            kind: NodeKind::Leaf(Box::new(LeafKind::Prompt(PromptOp {
                content: PromptContent::Template(TemplateText::new("hi", false, Escape::None)),
                prompt_type: PromptType::Text,
                schema: None,
                model: Some("scripted-model".to_string()),
                provider: Some("scripted".to_string()),
                provider_fallbacks: Vec::new(),
                routing_override: None,
                model_params: None,
                timeout_ms: None,
                deterministic: false,
                inputs: None,
                assets: Vec::new(),
                retries: None,
                description: None,
                group: None,
                split_budget_tokens: None,
                split_enabled: None,
                split_max_parts: None,
                split_separator: None,
                split_merge_template: None,
            }))),
            on_error: OnError::Fail,
            labels: None,
            enabled: true,
            resume_mode: electricity_bytecode::ResumeMode::Continue,
            label: None,
        };
        let root = Op {
            path: root_path,
            name: Some("prime".to_string()),
            kind: NodeKind::Control(Region::Block {
                ops: vec![Op {
                    path: loop_path,
                    name: Some("fan".to_string()),
                    kind: NodeKind::Control(Region::Loop {
                        name: Some("fan".to_string()),
                        spec: LoopSpec::Each {
                            in_path: "prime.items".to_string(),
                            as_name: "item".to_string(),
                            truncate: false,
                        },
                        body: Box::new(Region::Block {
                            ops: vec![ask],
                            overlay: true,
                        }),
                        flow: LoopFlow::Tree,
                        max_concurrency: Some(2),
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
        PlanTree::from_program(&program)
    }

    /// Issue #631: a step known only from `--events` (a tree-loop
    /// pass's prompt, confirmed running before it ever gets a state
    /// node of its own) shows `since`/elapsed from its own `start`
    /// Issue #647: Flow's own selected pane must freeze a stopped
    /// agent's elapsed at the run's end -- `build_flow_screen` has
    /// its own `build_focused_step` call, which must get
    /// `run_ended_at` too.
    #[test]
    fn flow_screens_stopped_agents_elapsed_freezes_at_the_runs_end_not_osis_wall_clock() {
        let plan = PlanTree::empty();
        let mut model = RunModel::new();
        let state = json!({"prime": {"value": null, "meta": {
                "created_at": "2026-01-01T11:46:43Z", "completed_at": "2026-01-01T11:46:54Z",
                "error": "Interrupted (Ctrl-C/SIGINT)"
            },
            "fix": {"value": null, "meta": {
                "created_at": "2026-01-01T11:46:43Z", "completed_at": null, "provider": "agent",
                "live": {
                    "engine": "pi", "updated_at": "2026-01-01T11:46:50Z",
                    "current_tool": {"name": "bash", "started_at": "2026-01-01T11:46:50Z"}
                }
            }}
        }});
        let flat = flat_from(state.clone());
        let statuses = model.observe(&state, &plan, ProcessState::exited(true));
        let all_paths: BTreeMap<String, ()> = statuses
            .keys()
            .chain(flat.keys())
            .map(|k| (k.clone(), ()))
            .collect();
        let rows = crate::render::build_rows(
            &plan,
            &flat,
            &statuses,
            &all_paths,
            "2026-01-01T11:52:55Z",
            &model,
            None,
        );

        let elapsed_at = |now: &str| {
            let screen = build_flow(
                &rows,
                &rows,
                &flat,
                &plan,
                &model,
                &base_header(),
                Some(&state),
                &[],
                Some("prime.fix"),
                &utc(),
                Some("2026-01-01T11:46:54Z"),
                now,
                "prime",
                crate::track::Track::default(),
            );
            screen
                .selected_step
                .expect("prime.fix is selectable")
                .elapsed_s
                .expect("since_ts is known")
        };
        let soon = elapsed_at("2026-01-01T11:46:55Z");
        let long_after = elapsed_at("2026-02-01T00:00:00Z");
        assert!((soon - 11.0).abs() < 1e-9); // 11:46:43 -> 11:46:54
        assert_eq!(
            soon, long_after,
            "a stopped agent's own elapsed must not tick with osi's wall clock"
        );
    }

    /// Issue #647: `running: <tool>` must not survive past the
    /// session itself stopping -- `current_tool_elapsed_s` is `None`
    /// once stopped, which is what tells `agent_live_lines` to show
    /// `last: <tool>` instead.
    #[test]
    fn a_stopped_agents_current_tool_gets_no_elapsed() {
        let plan = PlanTree::empty();
        let flat = flat_from(
            json!({"prime": {"value": null, "meta": {"completed_at": null},
                "fix": {"value": null, "meta": {
                    "created_at": "2026-01-01T11:46:43Z", "completed_at": null, "provider": "agent",
                    "live": {
                        "engine": "pi", "updated_at": "2026-01-01T11:46:50Z",
                        "current_tool": {"name": "bash", "started_at": "2026-01-01T11:46:50Z"}
                    }
                }}
            }}),
        );
        let row = Row {
            path: "prime.fix".to_string(),
            depth: 0,
            label: "fix".to_string(),
            kind: RowKind::Tool,
            status: RowStatus {
                kind: StatusKind::Cancelled,
                skip_reason: None,
                retrying: false,
            },
            duration_s: None,
            loop_progress: None,
            dim: None,
            has_children: false,
        };
        let model = RunModel::new();
        // The run was interrupted with the tool call in flight.
        let step = build_focused_step(
            &row,
            &flat,
            &plan,
            &model,
            None,
            "2026-01-01T12:00:00Z",
            None,
            &base_header(),
        );
        match step.detail {
            FocusDetail::Agent {
                stopped,
                current_tool_elapsed_s,
                ..
            } => {
                assert!(stopped);
                assert_eq!(current_tool_elapsed_s, None);
            }
            other => panic!("expected Agent, got {other:?}"),
        }
    }

    /// Issue #647: a running tool call's own elapsed time, read from
    /// `meta.live.current_tool.started_at` -- separate from the
    /// session's own total (`FocusedStep::elapsed_s`), which is
    /// `since_ts` to `now` regardless of which tool is running.
    #[test]
    fn a_live_current_tools_own_elapsed_is_computed_from_its_started_at() {
        let plan = PlanTree::empty();
        let flat = flat_from(
            json!({"prime": {"value": null, "meta": {"completed_at": null},
                "fix": {"value": null, "meta": {
                    "created_at": "2026-01-01T11:46:43Z", "completed_at": null, "provider": "agent",
                    "live": {
                        "engine": "pi", "updated_at": "2026-01-01T11:52:54Z",
                        "current_tool": {"name": "bash", "started_at": "2026-01-01T11:52:30Z"}
                    }
                }}
            }}),
        );
        let row = Row {
            path: "prime.fix".to_string(),
            depth: 0,
            label: "fix".to_string(),
            kind: RowKind::Tool,
            status: RowStatus {
                kind: StatusKind::Running,
                skip_reason: None,
                retrying: false,
            },
            duration_s: None,
            loop_progress: None,
            dim: None,
            has_children: false,
        };
        let model = RunModel::new();
        let step = build_focused_step(
            &row,
            &flat,
            &plan,
            &model,
            None,
            "2026-01-01T11:52:54Z",
            None,
            &base_header(),
        );
        match step.detail {
            FocusDetail::Agent {
                stopped,
                current_tool_elapsed_s,
                ..
            } => {
                assert!(!stopped);
                assert!((current_tool_elapsed_s.unwrap() - 24.0).abs() < 1e-9);
            }
            other => panic!("expected Agent, got {other:?}"),
        }
    }

    /// Issue #635: selecting a decision row on the Flow screen gives
    /// the selected pane the condition/branch detail instead of an
    /// ordinary `FocusedStep` -- `check` is a named `if` here, so it
    /// still has a real row of its own to select by path.
    #[test]
    fn build_flow_screen_selected_decision_reads_the_condition_and_branch() {
        let plan = PlanTree::from_program(&program_with_ifs());
        let state = json!({
            "prime": {
                "value": null, "meta": {"created_at": "2026-10-08T11:00:00Z", "completed_at": null},
                "plan": {"value": "x", "meta": {"created_at": "2026-10-08T11:00:00Z", "completed_at": "2026-10-08T11:00:05Z"}},
                "check": {
                    "value": {"branch": "then"}, "meta": {"created_at": "2026-10-08T11:00:05Z", "completed_at": "2026-10-08T11:00:06Z", "branch": "then"},
                    "taken": {"value": "ok\n", "meta": {"created_at": "2026-10-08T11:00:06Z", "completed_at": "2026-10-08T11:00:06Z"}}
                }
            }
        });
        let flat = flat_from(state.clone());
        let mut model = RunModel::new();
        let statuses = model.observe(&state, &plan, ProcessState::Running);
        let all_paths: BTreeMap<String, ()> = statuses
            .keys()
            .chain(flat.keys())
            .map(|k| (k.clone(), ()))
            .collect();
        let rows = crate::render::build_rows(
            &plan,
            &flat,
            &statuses,
            &all_paths,
            "2026-10-08T11:00:10Z",
            &model,
            None,
        );
        let screen = build_flow(
            &rows,
            &rows,
            &flat,
            &plan,
            &model,
            &base_header(),
            Some(&state),
            &[],
            Some("prime.check"),
            &utc(),
            None,
            "2026-10-08T11:00:10Z",
            "prime",
            crate::track::Track::default(),
        );
        assert!(screen.selected_step.is_none());
        let decision = screen.selected_decision.expect("a decision selection");
        assert_eq!(decision.branch.as_deref(), Some("then"));
        assert!(!decision.inferred);
        assert_eq!(
            decision.condition,
            Some(crate::plan::ConditionInfo {
                mode: crate::plan::ConditionMode::Cel,
                text: "true".to_string()
            })
        );
    }

    /// Issue #739: the Flow's selected pass pane shows a prompt's
    /// own JSON reply as a summary, rather than dropping the
    /// `Produced` line entirely the way a plain `.as_str()` read
    /// used to for anything that wasn't a bare string.
    #[test]
    fn build_flow_screens_selected_pass_summarises_a_json_reply() {
        let plan = tree_loop_with_prompt_plan();
        let state = json!({
            "prime": {"value": null, "meta": {"created_at": "2026-10-08T11:00:00Z", "completed_at": "2026-10-08T11:00:10Z"},
                "fan": {"value": null, "meta": {"created_at": "2026-10-08T11:00:00Z", "completed_at": "2026-10-08T11:00:10Z"},
                    "iter_0": {"value": null, "meta": {"created_at": "2026-10-08T11:00:00Z", "completed_at": "2026-10-08T11:00:10Z"},
                        "ask": {"value": {"edits": [1, 2], "files": [1, 2, 3]}, "meta": {
                            "created_at": "2026-10-08T11:00:00Z", "completed_at": "2026-10-08T11:00:05Z"
                        }}
                    }
                }
            }
        });
        let flat = flat_from(state.clone());
        let mut model = RunModel::new();
        let statuses = model.observe(&state, &plan, ProcessState::exited(true));
        let all_paths: BTreeMap<String, ()> = statuses
            .keys()
            .chain(flat.keys())
            .map(|k| (k.clone(), ()))
            .collect();
        let rows = crate::render::build_rows(
            &plan,
            &flat,
            &statuses,
            &all_paths,
            "2026-10-08T11:00:10Z",
            &model,
            None,
        );
        let screen = build_flow(
            &rows,
            &rows,
            &flat,
            &plan,
            &model,
            &base_header(),
            Some(&state),
            &[],
            Some("prime.fan.iter_0"),
            &utc(),
            None,
            "2026-10-08T11:00:10Z",
            "prime",
            crate::track::Track::default(),
        );
        let pass = screen.selected_pass.expect("the pass is selectable");
        let step = pass.steps.last().expect("the ask step");
        assert_eq!(
            step.produced.as_deref(),
            Some("edits 2 items \u{b7} files 3 items")
        );
    }

    fn program_with_an_unnamed_if() -> electricity_bytecode::Program {
        static CALLS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let call = CALLS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let tmp = std::env::temp_dir().join(format!(
            "osi-screens-unnamed-if-test-{}-{call}",
            std::process::id()
        ));
        std::fs::create_dir_all(&tmp).unwrap();
        let path = tmp.join("doc.yml");
        std::fs::write(
            &path,
            r#"effects:
  - type: if
    if:
      mode: cel
      expr: "true"
    then:
      - name: taken
        type: tool
        provider: shell
        params:
          command: echo
          args: ["ok"]
    else:
      - name: untaken
        type: tool
        provider: shell
        params:
          command: echo
          args: ["no"]
"#,
        )
        .unwrap();
        let program = crate::plan::compile(&path, None, &indexmap::IndexMap::new())
            .expect("document compiles");
        std::fs::remove_dir_all(&tmp).ok();
        program
    }

    /// Issue #691's own follow-up (ported from the removed tree
    /// screen's own `build_flow_screen_selected_inferred_decision_
    /// reads_the_condition_and_branch`): selecting an unnamed `if`'s
    /// own inferred decision station -- no row of its own, since it
    /// writes no node at all -- gives the Selected pane the same
    /// condition/branch detail a named one's does, resolved against
    /// the rail rather than `rows`.
    #[test]
    fn build_flow_screen_selected_inferred_decision_reads_the_condition_and_branch() {
        let plan = PlanTree::from_program(&program_with_an_unnamed_if());
        let state = json!({
            "prime": {
                "value": null, "meta": {"created_at": "2026-10-08T11:00:00Z", "completed_at": null},
                "taken": {"value": "ok\n", "meta": {"created_at": "2026-10-08T11:00:05Z", "completed_at": "2026-10-08T11:00:05Z"}}
            }
        });
        let flat = flat_from(state.clone());
        let mut model = RunModel::new();
        let statuses = model.observe(&state, &plan, ProcessState::Running);
        let all_paths: BTreeMap<String, ()> = statuses
            .keys()
            .chain(flat.keys())
            .map(|k| (k.clone(), ()))
            .collect();
        let rows = crate::render::build_rows(
            &plan,
            &flat,
            &statuses,
            &all_paths,
            "2026-10-08T11:00:10Z",
            &model,
            None,
        );
        let rail = crate::rail::build_rail(
            &rows,
            &flat,
            &plan,
            &base_header(),
            Some(&state),
            &utc(),
            &model,
            "2026-10-08T11:00:10Z",
        );
        let inferred_path = rail
            .items
            .iter()
            .find_map(|it| match it {
                crate::rail::RailItem::Station(s) if s.path.contains(".__if") => {
                    Some(s.path.clone())
                }
                _ => None,
            })
            .expect("an inferred decision station");
        let screen = build_flow(
            &rows,
            &rows,
            &flat,
            &plan,
            &model,
            &base_header(),
            Some(&state),
            &[],
            Some(inferred_path.as_str()),
            &utc(),
            None,
            "2026-10-08T11:00:10Z",
            "prime",
            crate::track::Track::default(),
        );
        assert!(screen.selected_step.is_none());
        let decision = screen.selected_decision.expect("a decision selection");
        assert_eq!(decision.branch.as_deref(), Some("then"));
        assert!(decision.inferred);
        assert_eq!(
            decision.condition,
            Some(crate::plan::ConditionInfo {
                mode: crate::plan::ConditionMode::Cel,
                text: "true".to_string()
            })
        );
    }

    fn agent_row(path: &str) -> Row {
        Row {
            path: path.to_string(),
            depth: 0,
            label: path.rsplit('.').next().unwrap_or(path).to_string(),
            kind: RowKind::Tool,
            status: RowStatus {
                kind: StatusKind::Running,
                skip_reason: None,
                retrying: false,
            },
            duration_s: None,
            loop_progress: None,
            dim: None,
            has_children: false,
        }
    }

    /// Issue #637: a running agent's own `meta.live` fills
    /// `FocusDetail::Agent::live`, replacing the old always-on
    /// fallback note.
    #[test]
    fn a_running_agents_live_summary_fills_focus_detail() {
        let plan = PlanTree::empty();
        let model = RunModel::new();
        let flat = flat_from(
            json!({"prime": {"value": null, "meta": {"completed_at": null},
                "agent1": {"value": null, "meta": {
                    "created_at": "2026-10-08T11:46:43Z",
                    "completed_at": null,
                    "provider": "agent",
                    "live": {
                        "engine": "pi", "model": "sonnet", "turns": 14, "tool_calls": 31,
                        "tokens_sent": 2100000, "tokens_received": 18000, "cost_usd": 1.10,
                        "updated_at": "2026-10-08T11:52:54Z"
                    }
                }}
            }}),
        );
        let row = agent_row("prime.agent1");
        let step = build_focused_step(
            &row,
            &flat,
            &plan,
            &model,
            None,
            "2026-10-08T11:52:55Z",
            None,
            &base_header(),
        );
        match step.detail {
            FocusDetail::Agent {
                live: Some(live),
                stopped,
                ..
            } => {
                assert_eq!(live.engine, Some("pi".to_string()));
                assert_eq!(live.turns, Some(14));
                assert!(live.is_recent("2026-10-08T11:52:55Z"));
                assert!(!stopped);
            }
            other => panic!("expected a populated Agent detail, got {other:?}"),
        }
    }

    /// An interrupted run's own leftover `meta.live` (no
    /// `completed_at`, no further heartbeat) still fills `live` --
    /// the step's own status is what says it stopped.
    #[test]
    fn an_interrupted_agents_leftover_live_summary_reads_as_stopped() {
        let plan = PlanTree::empty();
        let model = RunModel::new();
        let flat = flat_from(
            json!({"prime": {"value": null, "meta": {"completed_at": null},
                "agent1": {"value": null, "meta": {
                    "created_at": "2026-10-08T11:46:43Z",
                    "completed_at": null,
                    "provider": "agent",
                    "live": {"engine": "pi", "updated_at": "2026-10-08T11:46:50Z"}
                }}
            }}),
        );
        let mut row = agent_row("prime.agent1");
        row.status.kind = StatusKind::Cancelled;
        let step = build_focused_step(
            &row,
            &flat,
            &plan,
            &model,
            None,
            "2026-10-08T11:52:55Z",
            None,
            &base_header(),
        );
        match step.detail {
            FocusDetail::Agent {
                live: Some(live),
                stopped,
                quiet_s,
                ..
            } => {
                assert!(!live.is_recent("2026-10-08T11:52:55Z"));
                assert!(stopped);
                assert_eq!(quiet_s, None);
            }
            other => panic!("expected a populated Agent detail, got {other:?}"),
        }

        // The same record on a step that is still running is quiet.
        row.status.kind = StatusKind::Running;
        let step = build_focused_step(
            &row,
            &flat,
            &plan,
            &model,
            None,
            "2026-10-08T11:47:31Z",
            None,
            &base_header(),
        );
        assert!(matches!(
            step.detail,
            FocusDetail::Agent {
                stopped: false,
                quiet_s: Some(41.0),
                ..
            }
        ));
    }

    /// A finished agent step has no `meta.live` left at all (removed
    /// once the attempt ended) -- `live` is `None`, and the generic
    /// `tokens`/`cost_usd`/`value` fields (shared with every other
    /// tool step), plus `meta.raw`'s own transcript/files_changed/
    /// turns, are what a front end reads instead.
    #[test]
    fn a_finished_agent_step_has_no_live_field_and_carries_raw_fields() {
        let plan = PlanTree::empty();
        let model = RunModel::new();
        let flat = flat_from(
            json!({"prime": {"value": null, "meta": {"completed_at": "t"},
                "agent1": {"value": "done", "meta": {
                    "created_at": "2026-10-08T11:46:43Z",
                    "completed_at": "2026-10-08T11:52:55Z",
                    "provider": "agent",
                    "tokens_sent": 2100000, "tokens_received": 18000, "cost_usd": 1.10,
                    "raw": {
                        "transcript": "/tmp/t.jsonl", "files_changed": 3, "turns": 14,
                        "tool_calls": 5,
                        "tool_counts": {"bash": {"calls": 3, "ms": 2500}, "edit": {"calls": 2, "ms": 900}}
                    }
                }}
            }}),
        );
        let mut row = agent_row("prime.agent1");
        row.status = RowStatus {
            kind: StatusKind::Done,
            skip_reason: None,
            retrying: false,
        };
        let step = build_focused_step(
            &row,
            &flat,
            &plan,
            &model,
            None,
            "2026-10-08T11:52:56Z",
            None,
            &base_header(),
        );
        match step.detail {
            FocusDetail::Agent {
                live: None,
                note,
                raw_transcript,
                raw_files_changed,
                raw_turns,
                raw_tool_calls,
                raw_tool_counts,
                ..
            } => {
                assert_eq!(note, AGENT_LIVE_DATA_NOTE);
                assert_eq!(raw_tool_calls, Some(5));
                assert_eq!(
                    raw_tool_counts.get("bash"),
                    Some(&crate::model::AgentLiveToolUsage { calls: 3, ms: 2500 })
                );
                assert_eq!(raw_transcript, Some("/tmp/t.jsonl".to_string()));
                assert_eq!(raw_files_changed, Some(3));
                assert_eq!(raw_turns, Some(14));
            }
            other => panic!("expected no live summary, got {other:?}"),
        }
        assert_eq!(step.tokens, Some(2_100_000 + 18_000));
        assert_eq!(step.cost_usd, Some(1.10));
    }

    #[test]
    fn agent_asked_reads_the_first_line_of_a_plain_prompt() {
        let meta =
            json!({"params_rendered": {"prompt": "Fix the bug.\nSee the issue for details."}});
        assert_eq!(agent_asked_text(&meta), Some("Fix the bug.".to_string()));
    }

    #[test]
    fn agent_asked_reads_the_file_path_for_a_prompt_read_from_one() {
        let meta =
            json!({"params_rendered": {"prompt": {"file": "/repo/prompt.md", "within": "/repo"}}});
        assert_eq!(agent_asked_text(&meta), Some("/repo/prompt.md".to_string()));
    }

    /// A retried attempt's own `meta.live.earlier_attempts` survives
    /// into `FocusDetail::Agent::live` unchanged.
    #[test]
    fn a_retried_attempts_earlier_attempts_is_carried_through() {
        let plan = PlanTree::empty();
        let model = RunModel::new();
        let flat = flat_from(
            json!({"prime": {"value": null, "meta": {"completed_at": null},
                "agent1": {"value": null, "meta": {
                    "created_at": "2026-10-08T11:50:00Z",
                    "completed_at": null,
                    "provider": "agent",
                    "live": {
                        "attempt": 2,
                        "updated_at": "2026-10-08T11:52:54Z",
                        "earlier_attempts": {"tokens_sent": 500, "tokens_received": 40}
                    }
                }}
            }}),
        );
        let row = agent_row("prime.agent1");
        let step = build_focused_step(
            &row,
            &flat,
            &plan,
            &model,
            None,
            "2026-10-08T11:52:55Z",
            None,
            &base_header(),
        );
        match step.detail {
            FocusDetail::Agent {
                live: Some(live), ..
            } => {
                assert_eq!(live.attempt, Some(2));
                assert_eq!(
                    live.earlier_attempts,
                    Some(crate::model::AgentLiveEarlierAttempts {
                        tokens_sent: Some(500),
                        tokens_received: Some(40)
                    })
                );
            }
            other => panic!("expected a populated Agent detail, got {other:?}"),
        }
    }

    // -------------------------------------------------------------
    // Signal (issue #688)
    // -------------------------------------------------------------

    fn signal_node(
        created_at: &str,
        completed_at: Option<&str>,
        sent: u64,
        received: u64,
    ) -> NodeMeta<'static> {
        let mut n = tape_node(created_at, completed_at);
        n.meta = crate::model::test_value(
            json!({"tokens_sent": sent, "tokens_received": received, "adapter": "scripted", "model": "scripted-model"}),
        );
        n
    }

    #[test]
    fn signal_axis_top_holds_the_usual_largest_step() {
        // The usual largest step is 390, the smallest decade at or
        // above it (floor 20) is 2,000.
        assert_eq!(signal_axis_top(Some(390), 0, 20), 2_000);
        assert_eq!(signal_axis_top(Some(15), 0, 20), 20);
        assert_eq!(signal_axis_top(Some(0), 0, 20), 20);
    }

    #[test]
    fn signal_axis_top_without_history_grows_by_whole_decades() {
        assert_eq!(signal_axis_top(None, 0, 20), 20);
        assert_eq!(signal_axis_top(None, 20, 20), 20);
        assert_eq!(signal_axis_top(None, 21, 20), 200);
        assert_eq!(signal_axis_top(None, 201, 20), 2_000);
        assert_eq!(signal_axis_top(None, 24_000, 20), 200_000);
    }

    #[test]
    fn signal_axis_top_uses_whichever_of_history_and_the_run_so_far_is_bigger() {
        // The run's own largest column (24,000) outgrew its usual
        // (390) -- the axis follows the bigger one, never the
        // smaller, so a column past the usual is never clipped.
        assert_eq!(signal_axis_top(Some(390), 24_000, 20), 200_000);
        // The reverse: history alone already needs a bigger decade
        // than anything the run has shown yet.
        assert_eq!(signal_axis_top(Some(24_000), 5, 20), 200_000);
    }

    /// Three prompts summing well past the floor over the whole
    /// run, no single one past it, never a wider decade than that
    /// one column needs -- the no-history rule measures the
    /// largest single column, not the run's own running total.
    #[test]
    fn build_signal_axis_without_history_measures_the_largest_column_not_the_run_total() {
        let rows = vec![
            tape_row("prime.a", 1, "a", RowKind::Prompt, StatusKind::Done),
            tape_row("prime.b", 1, "b", RowKind::Prompt, StatusKind::Done),
            tape_row("prime.c", 1, "c", RowKind::Prompt, StatusKind::Done),
        ];
        let mut flat = BTreeMap::new();
        for (name, end) in [
            ("a", "2026-01-01T00:00:01.000Z"),
            ("b", "2026-01-01T00:00:02.000Z"),
            ("c", "2026-01-01T00:00:03.000Z"),
        ] {
            flat.insert(
                format!("prime.{name}"),
                signal_node("2026-01-01T00:00:00.000Z", Some(end), 300, 20),
            );
        }
        let mut header = base_header();
        header.run_start_ts = Some("2026-01-01T00:00:00Z".to_string());
        header.tokens_sent = 900;
        header.tokens_received = 60;
        let plan = PlanTree::empty();
        let model = RunModel::new();
        let signal = build_signal(
            &rows,
            &rows,
            &header,
            &flat,
            &plan,
            &model,
            None,
            100,
            None,
            None,
            "2026-01-01T00:00:03.100Z",
            true,
            &Default::default(),
        );
        assert_eq!(
            signal.sent_axis_top, 2_000,
            "each column is 300, held by the 2,000 decade -- the run's own total, 900, needs none wider"
        );
    }

    /// Two top-level prompts ending in the same 100 ms column sum
    /// into that one column rather than each getting their own.
    #[test]
    fn build_signal_sums_two_prompts_ending_in_the_same_column() {
        let rows = vec![
            tape_row("prime.a", 1, "a", RowKind::Prompt, StatusKind::Done),
            tape_row("prime.b", 1, "b", RowKind::Prompt, StatusKind::Done),
        ];
        let mut flat = BTreeMap::new();
        flat.insert(
            "prime.a".to_string(),
            signal_node(
                "2026-01-01T00:00:00.000Z",
                Some("2026-01-01T00:00:03.050Z"),
                100,
                10,
            ),
        );
        flat.insert(
            "prime.b".to_string(),
            signal_node(
                "2026-01-01T00:00:00.000Z",
                Some("2026-01-01T00:00:03.070Z"),
                50,
                5,
            ),
        );
        let mut header = base_header();
        header.run_start_ts = Some("2026-01-01T00:00:00Z".to_string());
        header.tokens_sent = 150;
        header.tokens_received = 15;
        let plan = PlanTree::empty();
        let model = RunModel::new();
        let signal = build_signal(
            &rows,
            &rows,
            &header,
            &flat,
            &plan,
            &model,
            None,
            100,
            None,
            None,
            "2026-01-01T00:00:03.100Z",
            true,
            &Default::default(),
        );
        // Bucket 30 spans [3.0s, 3.1s) -- both ends land there.
        let bucket = &signal.buckets[30];
        assert_eq!(bucket.sent, 150);
        assert_eq!(bucket.received, 15);
        assert_eq!(bucket.prompt_count, 2);
        assert!(
            !signal.buckets[0..30]
                .iter()
                .any(|b| b.sent > 0 || b.received > 0)
        );
    }

    /// Issue #862's own run strip: a failed tool with no tokens of
    /// its own still marks its column in the error colour, and a
    /// later success sharing that column never clears it.
    #[test]
    fn build_signal_a_failed_tool_with_no_tokens_still_marks_its_column() {
        let rows = vec![
            tape_row(
                "prime.check",
                1,
                "check",
                RowKind::Tool,
                StatusKind::FailedHandled,
            ),
            tape_row("prime.ask", 1, "ask", RowKind::Prompt, StatusKind::Done),
        ];
        let mut flat = BTreeMap::new();
        flat.insert(
            "prime.check".to_string(),
            tape_node("2026-01-01T00:00:00.000Z", Some("2026-01-01T00:00:03.050Z")),
        );
        flat.insert(
            "prime.ask".to_string(),
            signal_node(
                "2026-01-01T00:00:00.000Z",
                Some("2026-01-01T00:00:03.070Z"),
                100,
                10,
            ),
        );
        let mut header = base_header();
        header.run_start_ts = Some("2026-01-01T00:00:00Z".to_string());
        let plan = PlanTree::empty();
        let model = RunModel::new();
        let signal = build_signal(
            &rows,
            &rows,
            &header,
            &flat,
            &plan,
            &model,
            None,
            100,
            None,
            None,
            "2026-01-01T00:00:03.100Z",
            true,
            &Default::default(),
        );
        // Bucket 30 spans [3.0s, 3.1s) -- both the failed tool and
        // the later successful prompt land there.
        assert!(signal.buckets[30].failed, "{:?}", signal.buckets[30]);
        assert!(
            signal.fine_buckets[30].failed,
            "{:?}",
            signal.fine_buckets[30]
        );
    }

    /// Issue #739: a finished prompt's own step row reads a JSON
    /// reply's short summary, never the raw JSON.
    #[test]
    fn build_signal_step_row_summarises_a_json_reply_instead_of_showing_raw_json() {
        let rows = vec![tape_row(
            "prime.a",
            1,
            "a",
            RowKind::Prompt,
            StatusKind::Done,
        )];
        let mut flat = BTreeMap::new();
        let mut node = signal_node(
            "2026-01-01T00:00:00.000Z",
            Some("2026-01-01T00:00:03.050Z"),
            100,
            10,
        );
        node.value = crate::model::test_value(json!({"edits": [1, 2], "files": [1, 2, 3]}));
        flat.insert("prime.a".to_string(), node);
        let mut header = base_header();
        header.run_start_ts = Some("2026-01-01T00:00:00Z".to_string());
        let plan = PlanTree::empty();
        let model = RunModel::new();
        let signal = build_signal(
            &rows,
            &rows,
            &header,
            &flat,
            &plan,
            &model,
            None,
            100,
            None,
            None,
            "2026-01-01T00:00:03.100Z",
            true,
            &Default::default(),
        );
        match &signal.step_rows[0].kind {
            SignalStepKind::Prompt { rest } => {
                assert_eq!(rest, "110 t · edits 2 items · files 3 items");
            }
            other => panic!("expected a Prompt step kind, got {other:?}"),
        }
    }

    /// A decision's own mark wins over a finished prompt's `✓` when
    /// both land in the same column, matching `run2`'s own frame:
    /// `◆` at the column three prompts and a decision share.
    #[test]
    fn build_signal_a_decision_mark_wins_over_a_prompt_mark_in_the_same_column() {
        let mut gate = tape_row("prime.gate", 1, "gate", RowKind::If, StatusKind::Done);
        let mut reply = tape_row(
            "prime.gate.reply",
            2,
            "reply",
            RowKind::Prompt,
            StatusKind::Done,
        );
        gate.depth = 1;
        reply.depth = 2;
        let rows = vec![gate, reply];
        let mut flat = BTreeMap::new();
        let mut gate_node = signal_node(
            "2026-01-01T00:00:03.000Z",
            Some("2026-01-01T00:00:03.010Z"),
            0,
            0,
        );
        gate_node.branch = Some("then".to_string());
        flat.insert("prime.gate".to_string(), gate_node);
        flat.insert(
            "prime.gate.reply".to_string(),
            signal_node(
                "2026-01-01T00:00:03.000Z",
                Some("2026-01-01T00:00:03.050Z"),
                10,
                2,
            ),
        );
        let mut header = base_header();
        header.run_start_ts = Some("2026-01-01T00:00:00Z".to_string());
        let plan = PlanTree::empty();
        let model = RunModel::new();
        let signal = build_signal(
            &rows,
            &rows,
            &header,
            &flat,
            &plan,
            &model,
            None,
            100,
            None,
            None,
            "2026-01-01T00:00:03.100Z",
            true,
            &Default::default(),
        );
        let mark = signal
            .marks
            .iter()
            .find(|(col, _)| *col == 30)
            .map(|(_, m)| *m);
        assert_eq!(mark, Some(SignalMark::Decision));
    }

    /// A running prompt's own live estimate grows the Now column,
    /// never the column its own start time would otherwise place it
    /// at.
    #[test]
    fn build_signal_a_running_prompts_live_estimate_lands_in_the_now_column() {
        let rows = vec![tape_row(
            "prime.a",
            1,
            "a",
            RowKind::Prompt,
            StatusKind::Running,
        )];
        let mut flat = BTreeMap::new();
        let mut node = tape_node("2026-01-01T00:00:00.000Z", None);
        node.meta = crate::model::test_value(json!({
            "adapter": "scripted", "model": "scripted-model",
            "live": {
                "adapter": "scripted", "attempt": 0, "streaming": true,
                "started_at": "2026-01-01T00:00:00.000Z",
                "tokens_sent": 40, "tokens_received_estimate": 7,
            }
        }));
        node.prompt_live = crate::model::PromptLive::from_value(&node.meta["live"]);
        flat.insert("prime.a".to_string(), node);
        let mut header = base_header();
        header.run_start_ts = Some("2026-01-01T00:00:00Z".to_string());
        let plan = PlanTree::empty();
        let model = RunModel::new();
        let now = "2026-01-01T00:00:00.650Z";
        let signal = build_signal(
            &rows,
            &rows,
            &header,
            &flat,
            &plan,
            &model,
            None,
            100,
            None,
            None,
            now,
            true,
            &Default::default(),
        );
        assert_eq!(signal.now_col, Some(6));
        let bucket = &signal.buckets[6];
        assert_eq!(bucket.sent, 40);
        assert_eq!(bucket.received, 7);
        assert!(bucket.received_live);
    }

    /// A running prompt's own step row reads `meta.live.phase`
    /// (issue #856) when the engine has it, overriding the tokens/
    /// deviation text a prompt still running has nothing real to
    /// show for -- the same elapsed-since-`phase_started_at` figure
    /// the Tape's own row reads.
    #[test]
    fn build_signal_a_running_prompts_step_row_reads_its_live_phase() {
        let rows = vec![tape_row(
            "prime.ask",
            1,
            "ask",
            RowKind::Prompt,
            StatusKind::Running,
        )];
        let mut flat = BTreeMap::new();
        let mut node = tape_node("2026-01-01T00:00:00.000Z", None);
        node.meta = crate::model::test_value(json!({
            "adapter": "scripted", "model": "scripted-model",
            "live": {
                "adapter": "scripted", "model": "scripted-model",
                "started_at": "2026-01-01T00:00:00Z", "first_token_at": "2026-01-01T00:00:00Z",
                "phase": "writing", "phase_started_at": "2026-01-01T00:00:00Z"
            },
        }));
        node.prompt_live = crate::model::PromptLive::from_value(&node.meta["live"]);
        flat.insert("prime.ask".to_string(), node);
        let mut header = base_header();
        header.run_start_ts = Some("2026-01-01T00:00:00Z".to_string());
        let plan = PlanTree::empty();
        let model = RunModel::new();
        let now = "2026-01-01T00:00:12.000Z";
        let signal = build_signal(
            &rows,
            &rows,
            &header,
            &flat,
            &plan,
            &model,
            None,
            100,
            None,
            None,
            now,
            true,
            &Default::default(),
        );
        assert_eq!(signal.step_rows.len(), 1);
        match &signal.step_rows[0].kind {
            SignalStepKind::Prompt { rest } => {
                assert_eq!(rest, "writing 12.0s", "{rest:?}");
            }
            other => panic!("expected a Prompt step row, got {other:?}"),
        }
    }

    /// The same running prompt, with no `meta.live.phase` at all,
    /// keeps today's wording -- whatever tokens/value it has so far,
    /// never a blank or a panic over a key that isn't there yet.
    #[test]
    fn build_signal_a_running_prompts_step_row_keeps_todays_wording_without_a_phase() {
        let rows = vec![tape_row(
            "prime.ask",
            1,
            "ask",
            RowKind::Prompt,
            StatusKind::Running,
        )];
        let mut flat = BTreeMap::new();
        let node = tape_node("2026-01-01T00:00:00.000Z", None);
        flat.insert("prime.ask".to_string(), node);
        let mut header = base_header();
        header.run_start_ts = Some("2026-01-01T00:00:00Z".to_string());
        let plan = PlanTree::empty();
        let model = RunModel::new();
        let now = "2026-01-01T00:00:12.000Z";
        let signal = build_signal(
            &rows,
            &rows,
            &header,
            &flat,
            &plan,
            &model,
            None,
            100,
            None,
            None,
            now,
            true,
            &Default::default(),
        );
        assert_eq!(signal.step_rows.len(), 1);
        match &signal.step_rows[0].kind {
            SignalStepKind::Prompt { rest } => {
                assert_eq!(rest, "0 t", "{rest:?}");
            }
            other => panic!("expected a Prompt step row, got {other:?}"),
        }
    }

    /// A finished prompt whose meta still carries a `live.phase`
    /// from its last running redraw reads its real tokens, never
    /// the stale phase -- the check is the row's own current
    /// status, not merely whether the key is still there.
    #[test]
    fn build_signal_a_finished_prompts_step_row_ignores_a_stale_live_phase() {
        let rows = vec![tape_row(
            "prime.ask",
            1,
            "ask",
            RowKind::Prompt,
            StatusKind::Done,
        )];
        let mut flat = BTreeMap::new();
        let mut node = tape_node("2026-01-01T00:00:00.000Z", Some("2026-01-01T00:00:12.000Z"));
        node.meta = crate::model::test_value(json!({
            "tokens_sent": 10,
            "tokens_received": 5,
            "live": { "phase": "writing" }
        }));
        flat.insert("prime.ask".to_string(), node);
        let mut header = base_header();
        header.run_start_ts = Some("2026-01-01T00:00:00Z".to_string());
        let plan = PlanTree::empty();
        let model = RunModel::new();
        let now = "2026-01-01T00:00:12.000Z";
        let signal = build_signal(
            &rows,
            &rows,
            &header,
            &flat,
            &plan,
            &model,
            None,
            100,
            None,
            None,
            now,
            true,
            &Default::default(),
        );
        assert_eq!(signal.step_rows.len(), 1);
        match &signal.step_rows[0].kind {
            SignalStepKind::Prompt { rest } => {
                assert_eq!(rest, "15 t", "{rest:?}");
            }
            other => panic!("expected a Prompt step row, got {other:?}"),
        }
    }

    /// Issue #702's rule 4: an agent session's own live totals plot
    /// one column per sighting (never only at the Now column, unlike
    /// a prompt's running estimate), and the sum of its own columns
    /// equals its final tokens exactly once it finishes.
    #[test]
    fn build_signal_an_agents_live_totals_plot_one_column_per_sighting() {
        let plan = PlanTree::empty();
        let mut model = RunModel::new();
        let running_at = |sent: u64, received: u64, updated_at: &str| {
            json!({"prime": {"value": null, "meta": {"completed_at": null},
                "fixer": {"value": null, "meta": {
                    "created_at": "2026-01-01T00:00:00.000Z", "completed_at": null,
                    "provider": "agent",
                    "live": {"engine": "pi", "updated_at": updated_at,
                        "tokens_sent": sent, "tokens_received": received}
                }}
            }})
        };
        model.observe(
            &running_at(2100, 40, "2026-01-01T00:00:00.350Z"),
            &plan,
            ProcessState::Running,
        );
        model.observe(
            &running_at(4450, 90, "2026-01-01T00:00:01.350Z"),
            &plan,
            ProcessState::Running,
        );
        let finished = json!({"prime": {"value": null, "meta": {"completed_at": null},
            "fixer": {"value": "done", "meta": {
                "created_at": "2026-01-01T00:00:00.000Z",
                "completed_at": "2026-01-01T00:00:02.050Z", "provider": "agent",
                "tokens_sent_total": 11550, "tokens_received_total": 130
            }}
        }});
        model.observe(&finished, &plan, ProcessState::Running);
        let flat = crate::model::flatten_state(&finished);
        let mut header = base_header();
        header.run_start_ts = Some("2026-01-01T00:00:00Z".to_string());
        let now = "2026-01-01T00:00:02.100Z";
        let signal = build_signal(
            &[],
            &[],
            &header,
            &flat,
            &plan,
            &model,
            None,
            100,
            None,
            None,
            now,
            true,
            &Default::default(),
        );
        // The two live sightings land at their own observation
        // columns (350ms and 1350ms since the run started, at 100ms
        // per column); the remainder lands at the agent's own end
        // (2050ms).
        assert_eq!(signal.buckets[3].sent, 2100);
        assert_eq!(signal.buckets[3].received, 40);
        assert!(
            !signal.buckets[3].sent_live,
            "an agent's own tokens are exact, never live"
        );
        assert_eq!(signal.buckets[13].sent, 2350);
        assert_eq!(signal.buckets[13].received, 50);
        assert_eq!(signal.buckets[20].sent, 11550 - 4450);
        assert_eq!(signal.buckets[20].received, 130 - 90);
        let (total_sent, total_received) = signal
            .buckets
            .iter()
            .fold((0u64, 0u64), |(s, r), b| (s + b.sent, r + b.received));
        assert_eq!(total_sent, 11550);
        assert_eq!(total_received, 130);
        assert_eq!(signal.buckets[20].agent_count, 1);
        assert_eq!(signal.buckets[20].prompt_count, 0);
        // The burst names what it was made of: an agent, not "0 prompts".
        let burst = signal.now_pane.last_burst.as_deref().unwrap_or("");
        assert!(
            burst.ends_with("1 agent in one step"),
            "the last burst came from the agent alone: {burst:?}"
        );
    }

    /// The agent's own sightings and a real prompt row's own
    /// finished-column contribution must both land in the trace with
    /// no overlap: `rows` carries a real `Prompt` row this time (the
    /// earlier sighting test above passes none at all, so it alone
    /// could never catch a prompt row's own column being counted
    /// twice, or an agent's own sighting being dropped because a row
    /// now exists for a different path).
    #[test]
    fn build_signal_an_agents_sightings_and_a_prompt_rows_own_column_both_count_with_no_overlap() {
        let plan = PlanTree::empty();
        let mut model = RunModel::new();
        let running_at = |sent: u64, received: u64, updated_at: &str| {
            json!({"prime": {"value": null, "meta": {"completed_at": null},
                "ask": {"value": "ok", "meta": {
                    "created_at": "2026-01-01T00:00:00.000Z",
                    "completed_at": "2026-01-01T00:00:00.500Z",
                    "adapter": "scripted", "model": "scripted-model",
                    "tokens_sent": 100, "tokens_received": 10
                }},
                "fixer": {"value": null, "meta": {
                    "created_at": "2026-01-01T00:00:00.000Z", "completed_at": null,
                    "provider": "agent",
                    "live": {"engine": "pi", "updated_at": updated_at,
                        "tokens_sent": sent, "tokens_received": received}
                }}
            }})
        };
        model.observe(
            &running_at(2100, 40, "2026-01-01T00:00:00.350Z"),
            &plan,
            ProcessState::Running,
        );
        let finished = json!({"prime": {"value": null, "meta": {"completed_at": null},
            "ask": {"value": "ok", "meta": {
                "created_at": "2026-01-01T00:00:00.000Z",
                "completed_at": "2026-01-01T00:00:00.500Z",
                "adapter": "scripted", "model": "scripted-model",
                "tokens_sent": 100, "tokens_received": 10
            }},
            "fixer": {"value": "done", "meta": {
                "created_at": "2026-01-01T00:00:00.000Z",
                "completed_at": "2026-01-01T00:00:01.000Z", "provider": "agent",
                "tokens_sent_total": 2100, "tokens_received_total": 40
            }}
        }});
        model.observe(&finished, &plan, ProcessState::Running);
        let flat = crate::model::flatten_state(&finished);
        let rows = vec![
            tape_row("prime.ask", 1, "ask", RowKind::Prompt, StatusKind::Done),
            tape_row("prime.fixer", 1, "fixer", RowKind::Tool, StatusKind::Done),
        ];
        let mut header = base_header();
        header.run_start_ts = Some("2026-01-01T00:00:00Z".to_string());
        let now = "2026-01-01T00:00:01.100Z";
        let signal = build_signal(
            &rows,
            &rows,
            &header,
            &flat,
            &plan,
            &model,
            None,
            100,
            None,
            None,
            now,
            true,
            &Default::default(),
        );
        let (total_sent, total_received) = signal
            .buckets
            .iter()
            .fold((0u64, 0u64), |(s, r), b| (s + b.sent, r + b.received));
        // The prompt's own 100/10 (its own finished column) plus the
        // agent's own 2100/40 (its sightings): 2200/50 total, neither
        // counted twice nor dropped now that a row exists for both.
        assert_eq!(total_sent, 2200);
        assert_eq!(total_received, 50);
        assert_eq!(signal.buckets[5].sent, 100, "the prompt's own column");
        assert_eq!(signal.buckets[5].received, 10);
    }

    /// Readings' own ratio (to one decimal) and peak (the largest
    /// column's own sent figure and clock) -- §2.2's `11.5 : 1` and
    /// `584 t at 12:50:50`.
    #[test]
    fn build_signal_readings_ratio_and_peak() {
        let rows = vec![
            tape_row("prime.a", 1, "a", RowKind::Prompt, StatusKind::Done),
            tape_row("prime.b", 1, "b", RowKind::Prompt, StatusKind::Done),
        ];
        let mut flat = BTreeMap::new();
        flat.insert(
            "prime.a".to_string(),
            signal_node(
                "2026-01-01T00:00:00.000Z",
                Some("2026-01-01T00:00:01.000Z"),
                100,
                10,
            ),
        );
        flat.insert(
            "prime.b".to_string(),
            signal_node(
                "2026-01-01T00:00:00.000Z",
                Some("2026-01-01T00:00:03.000Z"),
                584,
                66,
            ),
        );
        let mut header = base_header();
        header.run_start_ts = Some("2026-01-01T00:00:00Z".to_string());
        header.tokens_sent = 684;
        header.tokens_received = 76;
        let plan = PlanTree::empty();
        let model = RunModel::new();
        let signal = build_signal(
            &rows,
            &rows,
            &header,
            &flat,
            &plan,
            &model,
            None,
            100,
            None,
            None,
            "2026-01-01T00:00:03.100Z",
            true,
            &Default::default(),
        );
        assert_eq!(signal.readings.ratio, Some(9.0));
        let (peak_tokens, peak_ts) = signal.readings.peak.expect("a peak column");
        assert_eq!(peak_tokens, 584);
        assert_eq!(peak_ts, "2026-01-01T00:00:03.000Z");
    }

    /// Readings' own Sent/Received, following Now, read the Totals
    /// row's own figure, never the trace's own columns summed -- a
    /// model-mode `if` writes its own tokens straight onto its own
    /// node (`core`'s own conditional handling), with no column of
    /// its own in the trace (only a decision mark), so summing
    /// columns alone would under-count it.
    #[test]
    fn build_signal_readings_sent_and_received_match_the_totals_row_not_the_trace() {
        let rows = vec![
            tape_row("prime.gate", 1, "gate", RowKind::If, StatusKind::Done),
            tape_row(
                "prime.gate.reply",
                2,
                "reply",
                RowKind::Prompt,
                StatusKind::Done,
            ),
        ];
        let flat = flat_from(
            json!({"prime": {"value": null, "meta": {"completed_at": "2026-01-01T00:00:01Z"},
                "gate": {"value": null, "meta": {
                    "created_at": "2026-01-01T00:00:00Z", "completed_at": "2026-01-01T00:00:01Z",
                    "branch": "then", "tokens_sent_total": 20, "tokens_received_total": 4
                },
                    "reply": {"value": "y", "meta": {
                        "created_at": "2026-01-01T00:00:00Z", "completed_at": "2026-01-01T00:00:01Z",
                        "tokens_sent": 100, "tokens_received": 30
                    }}
                }
            }}),
        );
        let mut header = base_header();
        header.run_start_ts = Some("2026-01-01T00:00:00Z".to_string());
        header.tokens_sent = 120;
        header.tokens_received = 34;
        let plan = PlanTree::empty();
        let model = RunModel::new();
        let signal = build_signal(
            &rows,
            &rows,
            &header,
            &flat,
            &plan,
            &model,
            None,
            100,
            None,
            None,
            "2026-01-01T00:00:01.100Z",
            true,
            &Default::default(),
        );
        let (bucket_sent, bucket_received) = signal
            .buckets
            .iter()
            .fold((0u64, 0u64), |(s, r), b| (s + b.sent, r + b.received));
        assert_eq!(
            (bucket_sent, bucket_received),
            (100, 30),
            "the trace's own columns never carry the if's own tokens"
        );
        assert_eq!(signal.readings.sent, 120);
        assert_eq!(signal.readings.received, 34);
    }

    /// Issue #690: scrubbed to a past column, the step rows and the
    /// Now pane reconstruct the run as of that instant -- a pass
    /// that hadn't started yet by the cutoff isn't a row at all (the
    /// real engine would have no entry for it either), the loop's
    /// own done count reads only the one pass actually finished by
    /// then, and the busy leaf the live state shows running is gone
    /// from the reconstructed Now pane entirely. n (cursor_col:
    /// None) returns to the live state unchanged.
    #[test]
    fn build_signal_scrubbing_reconstructs_the_past_column() {
        let mut drafts = tape_row("prime.drafts", 1, "drafts", RowKind::Loop, StatusKind::Done);
        drafts.loop_progress = Some(crate::render::LoopProgress {
            done: 2,
            total: Some(2),
            eta_s: None,
        });
        let rows = vec![
            drafts,
            tape_row(
                "prime.drafts.iter_0.draft",
                3,
                "iter_0 draft",
                RowKind::Prompt,
                StatusKind::Done,
            ),
            tape_row(
                "prime.drafts.iter_1.draft",
                3,
                "iter_1 draft",
                RowKind::Prompt,
                StatusKind::Done,
            ),
            tape_row("prime.slow", 1, "slow", RowKind::Tool, StatusKind::Running),
        ];
        let mut flat = BTreeMap::new();
        flat.insert("prime.drafts".to_string(), {
            let mut n = tape_node("2026-01-01T00:00:00.000Z", Some("2026-01-01T00:00:02.500Z"));
            n.meta = crate::model::test_value(json!({"mode": "each"}));
            n
        });
        flat.insert(
            "prime.drafts.iter_0.draft".to_string(),
            signal_node(
                "2026-01-01T00:00:00.000Z",
                Some("2026-01-01T00:00:00.800Z"),
                40,
                10,
            ),
        );
        flat.insert(
            "prime.drafts.iter_1.draft".to_string(),
            signal_node(
                "2026-01-01T00:00:01.500Z",
                Some("2026-01-01T00:00:02.500Z"),
                42,
                11,
            ),
        );
        flat.insert(
            "prime.slow".to_string(),
            tape_node("2026-01-01T00:00:02.500Z", None),
        );
        let state = json!({"prime": {"value": null, "meta": {
            "created_at": "2026-01-01T00:00:00.000Z", "completed_at": null},
            "drafts": {"value": null, "meta": {
                "created_at": "2026-01-01T00:00:00.000Z",
                "completed_at": "2026-01-01T00:00:02.500Z",
                "mode": "each",
                "progress": {"done": 2, "total": 2}},
                "iter_0": {"draft": {"value": "ok", "meta": {
                    "created_at": "2026-01-01T00:00:00.000Z",
                    "completed_at": "2026-01-01T00:00:00.800Z",
                    "tokens_sent_total": 40, "tokens_received_total": 10}}},
                "iter_1": {"draft": {"value": "ok", "meta": {
                    "created_at": "2026-01-01T00:00:01.500Z",
                    "completed_at": "2026-01-01T00:00:02.500Z",
                    "tokens_sent_total": 42, "tokens_received_total": 11}}}
            },
            "slow": {"value": null, "meta": {
                "created_at": "2026-01-01T00:00:02.500Z", "completed_at": null,
                "provider": "shell"}}
        }});
        let mut header = base_header();
        header.run_start_ts = Some("2026-01-01T00:00:00Z".to_string());
        let plan = PlanTree::empty();
        let model = RunModel::new();
        let now = "2026-01-01T00:00:03.000Z";

        let scrubbed = build_signal(
            &rows,
            &rows,
            &header,
            &flat,
            &plan,
            &model,
            Some(&state),
            1000,
            Some(0),
            None,
            now,
            true,
            &Default::default(),
        );
        assert_eq!(
            scrubbed.step_rows.len(),
            1,
            "only the loop itself had started by the cutoff, slow not yet: {:?}",
            scrubbed.step_rows
        );
        assert_eq!(scrubbed.step_rows[0].path, "prime.drafts");
        assert!(
            matches!(
                scrubbed.step_rows[0].kind,
                SignalStepKind::Loop { ref status_text, .. } if status_text == "0 Running · 1 Queued"
            ),
            "no pass was actually busy right at the cutoff: {:?}",
            scrubbed.step_rows[0].kind
        );
        assert!(
            scrubbed.now_pane.running.is_empty(),
            "nothing was actually running at the cutoff, iter_1 not started yet: {:?}",
            scrubbed.now_pane.running
        );
        let (loop_label, loop_status) = scrubbed
            .now_pane
            .loop_summary
            .as_ref()
            .expect("the loop was still running as of the cutoff");
        assert_eq!(loop_label, "drafts");
        assert_eq!(
            *loop_status,
            "1 of 2 passes . 50 t per pass".replace('.', "\u{b7}"),
            "only iter_0's own pass had finished by the cutoff"
        );

        let live = build_signal(
            &rows,
            &rows,
            &header,
            &flat,
            &plan,
            &model,
            Some(&state),
            1000,
            None,
            None,
            now,
            true,
            &Default::default(),
        );
        assert_eq!(live.step_rows.len(), 2);
        assert_eq!(live.step_rows[0].path, "prime.drafts");
        assert_eq!(live.step_rows[1].path, "prime.slow");
        assert_eq!(live.now_pane.running.len(), 1);
        assert_eq!(live.now_pane.running[0].path, "prime.slow");
    }

    /// Issue #857: a running `use` child with a real child of its own
    /// already discovered is a container, not a running leaf step of
    /// its own -- the loop's own trace row under the axis counts the
    /// one leaf actually running (`ask`), never the `use` node too.
    #[test]
    fn build_signal_loop_row_counts_running_leaves_not_a_use_container() {
        let rows = vec![
            tape_row(
                "prime.passes",
                1,
                "passes",
                RowKind::Loop,
                StatusKind::Running,
            ),
            tape_row(
                "prime.passes.iter_0.pass",
                3,
                "iter_0 › pass",
                RowKind::Use,
                StatusKind::Running,
            ),
            tape_row(
                "prime.passes.iter_0.pass.ask",
                4,
                "iter_0 › pass › ask",
                RowKind::Prompt,
                StatusKind::Running,
            ),
        ];
        let mut flat = BTreeMap::new();
        flat.insert(
            "prime.passes".to_string(),
            tape_node("2026-01-01T00:00:00Z", None),
        );
        flat.insert(
            "prime.passes.iter_0.pass".to_string(),
            tape_node("2026-01-01T00:00:00Z", None),
        );
        flat.insert(
            "prime.passes.iter_0.pass.ask".to_string(),
            tape_node("2026-01-01T00:00:00Z", None),
        );
        let mut header = base_header();
        header.run_start_ts = Some("2026-01-01T00:00:00Z".to_string());
        header.status = RunStatus::Running;
        let plan = PlanTree::empty();
        let model = RunModel::new();
        let signal = build_signal(
            &rows,
            &rows,
            &header,
            &flat,
            &plan,
            &model,
            None,
            1000,
            None,
            None,
            "2026-01-01T00:00:01Z",
            true,
            &Default::default(),
        );
        let loop_row = signal
            .step_rows
            .iter()
            .find(|r| r.path == "prime.passes")
            .expect("the passes loop has a trace row");
        match &loop_row.kind {
            SignalStepKind::Loop { status_text, .. } => assert_eq!(status_text, "1 Running"),
            other => panic!("expected a loop row, got {other:?}"),
        }
    }

    /// Issue #857: a loop that has finished reads its own exact pass
    /// count under the axis too, never `0 Running` -- a `while` loop
    /// finished rule here matches the same form an `each` loop uses
    /// once it, too, has finished.
    #[test]
    fn build_signal_loop_row_reads_passes_once_finished_not_running() {
        let rows = vec![tape_row(
            "prime.passes",
            1,
            "passes",
            RowKind::Loop,
            StatusKind::Done,
        )];
        let mut flat = BTreeMap::new();
        flat.insert("prime.passes".to_string(), {
            let mut n = tape_node("2026-01-01T00:00:00Z", Some("2026-01-01T00:00:02Z"));
            n.value = crate::model::test_value(json!({"iterations": 2}));
            n
        });
        let mut header = base_header();
        header.run_start_ts = Some("2026-01-01T00:00:00Z".to_string());
        header.status = RunStatus::Ok;
        let plan = PlanTree::empty();
        let model = RunModel::new();
        let signal = build_signal(
            &rows,
            &rows,
            &header,
            &flat,
            &plan,
            &model,
            None,
            1000,
            None,
            None,
            "2026-01-01T00:00:02Z",
            true,
            &Default::default(),
        );
        let loop_row = signal
            .step_rows
            .iter()
            .find(|r| r.path == "prime.passes")
            .expect("the passes loop has a trace row");
        match &loop_row.kind {
            SignalStepKind::Loop { status_text, .. } => {
                assert_eq!(status_text, "2 passes");
            }
            other => panic!("expected a loop row, got {other:?}"),
        }
    }

    /// Issue #690: scrubbed to before a *finished* run's own real
    /// end, the ahead suffix's own "■ End" marker reads whether the
    /// run had ended by the cutoff, not whether it has since on the
    /// live clock -- a finished run scrubbed back to a column that
    /// was still live must still read that way.
    /// Issue #885: a finished loop that ran exactly one pass
    /// reads "1 pass" under the axis, never "1 passes".
    #[test]
    fn build_signal_loop_row_reads_1_pass_not_1_passes() {
        let rows = vec![tape_row(
            "prime.passes",
            1,
            "passes",
            RowKind::Loop,
            StatusKind::Done,
        )];
        let mut flat = BTreeMap::new();
        flat.insert("prime.passes".to_string(), {
            let mut n = tape_node("2026-01-01T00:00:00Z", Some("2026-01-01T00:00:01Z"));
            n.value = crate::model::test_value(json!({"iterations": 1}));
            n
        });
        let mut header = base_header();
        header.run_end_ts = Some("2026-01-01T00:00:01Z".to_string());
        let plan = PlanTree::empty();
        let model = RunModel::new();
        let signal = build_signal(
            &rows,
            &rows,
            &header,
            &flat,
            &plan,
            &model,
            None,
            1000,
            None,
            None,
            "2026-01-01T00:00:01Z",
            true,
            &Default::default(),
        );
        let loop_row = signal
            .step_rows
            .iter()
            .find(|r| r.path == "prime.passes")
            .expect("the passes loop has a trace row");
        match &loop_row.kind {
            SignalStepKind::Loop { status_text, .. } => {
                assert_eq!(status_text, "1 pass");
            }
            other => panic!("expected a loop row, got {other:?}"),
        }
    }

    #[test]
    fn build_signal_ahead_suffix_shows_end_scrubbed_before_a_finished_runs_own_end() {
        let rows = vec![tape_row(
            "prime.slow",
            1,
            "slow",
            RowKind::Tool,
            StatusKind::Done,
        )];
        let mut flat = BTreeMap::new();
        flat.insert(
            "prime.slow".to_string(),
            tape_node("2026-01-01T00:00:00.000Z", Some("2026-01-01T00:00:02.000Z")),
        );
        let state = json!({"prime": {"value": null, "meta": {
            "created_at": "2026-01-01T00:00:00.000Z", "completed_at": "2026-01-01T00:00:02.000Z"},
            "slow": {"value": null, "meta": {
                "created_at": "2026-01-01T00:00:00.000Z",
                "completed_at": "2026-01-01T00:00:02.000Z",
                "provider": "shell"}}
        }});
        let mut header = base_header();
        header.run_start_ts = Some("2026-01-01T00:00:00Z".to_string());
        header.run_end_ts = Some("2026-01-01T00:00:02.000Z".to_string());
        let plan = PlanTree::empty();
        let model = RunModel::new();
        let now = "2026-01-01T00:00:02.000Z";

        let scrubbed = build_signal(
            &rows,
            &rows,
            &header,
            &flat,
            &plan,
            &model,
            Some(&state),
            1000,
            Some(0),
            None,
            now,
            true,
            &Default::default(),
        );
        assert_eq!(
            scrubbed.ahead_suffix.as_deref(),
            Some("\u{25a0} End"),
            "the run hadn't ended yet as of the cutoff, 1s into a run that ended at 2s: {:?}",
            scrubbed.ahead_suffix
        );

        let live = build_signal(
            &rows,
            &rows,
            &header,
            &flat,
            &plan,
            &model,
            Some(&state),
            1000,
            None,
            None,
            now,
            true,
            &Default::default(),
        );
        assert_eq!(
            live.ahead_suffix, None,
            "the run has actually ended by now, no further End marker needed: {:?}",
            live.ahead_suffix
        );
    }

    /// Issue #690: a loop's own slots figure, while scrubbed, reads
    /// the loop's real concurrency, not however many passes
    /// happened to be busy right at the cutoff -- the reconstructed
    /// model is observed from `state` alone, which never carries a
    /// `dispatch` event's own `concurrency`, so it falls back to the
    /// always-live model's own bound for the same path, the one
    /// `--events` actually told it.
    #[test]
    fn build_signal_scrubbed_slots_text_reads_the_loops_real_concurrency() {
        let rows = vec![
            tape_row(
                "prime.drafts",
                1,
                "drafts",
                RowKind::Loop,
                StatusKind::Running,
            ),
            tape_row(
                "prime.drafts.iter_0.draft",
                2,
                "draft",
                RowKind::Prompt,
                StatusKind::Running,
            ),
        ];
        let mut flat = BTreeMap::new();
        flat.insert(
            "prime.drafts".to_string(),
            tape_node("2026-01-01T00:00:00.000Z", None),
        );
        flat.insert(
            "prime.drafts.iter_0.draft".to_string(),
            signal_node("2026-01-01T00:00:00.500Z", None, 0, 0),
        );
        let state = json!({"prime": {"value": null, "meta": {
            "created_at": "2026-01-01T00:00:00.000Z", "completed_at": null},
            "drafts": {"value": null, "meta": {
                "created_at": "2026-01-01T00:00:00.000Z",
                "completed_at": null,
                "progress": {"done": 0, "total": 2}},
                "iter_0": {"draft": {"value": null, "meta": {
                    "created_at": "2026-01-01T00:00:00.500Z",
                    "completed_at": null, "adapter": "scripted"}}}
            }
        }});
        let mut header = base_header();
        header.run_start_ts = Some("2026-01-01T00:00:00Z".to_string());
        let plan = PlanTree::empty();
        // The loop's own real concurrency (2): only the always-live
        // model, fed `--events`, ever carries this -- the
        // reconstructed one, observed from `state` alone, never
        // does.
        let mut model = RunModel::new();
        model.observe_event(&crate::observe::Event::Dispatch {
            ts: "2026-01-01T00:00:00.000Z".to_string(),
            path: "prime.drafts".to_string(),
            branches: 2,
            concurrency: Some(2),
        });
        let now = "2026-01-01T00:00:02.000Z";

        let scrubbed = build_signal(
            &rows,
            &rows,
            &header,
            &flat,
            &plan,
            &model,
            Some(&state),
            1000,
            Some(0),
            None,
            now,
            true,
            &Default::default(),
        );
        assert_eq!(
            scrubbed.now_pane.slots_text.as_deref(),
            Some("1 of 2 Slots Busy"),
            "only one pass was busy at the cutoff, but the loop's own \
             concurrency is 2: {:?}",
            scrubbed.now_pane.slots_text
        );
    }

    /// The Now pane's own lines: a running leaf with its slot, the
    /// active loop's own summary, Last Burst and Next Signal, all
    /// read off the same `rows`/`flat`/buckets the trace itself is.
    #[test]
    fn build_signal_now_panes_lines() {
        let mut drafts = tape_row(
            "prime.drafts",
            1,
            "drafts",
            RowKind::Loop,
            StatusKind::Running,
        );
        drafts.loop_progress = Some(crate::render::LoopProgress {
            done: 1,
            total: Some(3),
            eta_s: None,
        });
        let rows = vec![
            drafts,
            tape_row(
                "prime.drafts.iter_0.draft",
                3,
                "iter_0 › draft",
                RowKind::Prompt,
                StatusKind::Done,
            ),
            tape_row(
                "prime.drafts.iter_1.draft",
                3,
                "iter_1 › draft",
                RowKind::Prompt,
                StatusKind::Running,
            ),
            tape_row(
                "prime.next",
                1,
                "next",
                RowKind::Prompt,
                StatusKind::Pending,
            ),
        ];
        let mut flat = BTreeMap::new();
        flat.insert("prime.drafts".to_string(), {
            let mut n = tape_node("2026-01-01T00:00:00.000Z", None);
            n.meta = crate::model::test_value(json!({"mode": "each"}));
            n
        });
        flat.insert(
            "prime.drafts.iter_0.draft".to_string(),
            signal_node(
                "2026-01-01T00:00:00.000Z",
                Some("2026-01-01T00:00:01.000Z"),
                80,
                50,
            ),
        );
        let mut running_node = tape_node("2026-01-01T00:00:01.500Z", None);
        running_node.meta = crate::model::test_value(json!({
            "adapter": "scripted", "model": "scripted-model",
            "live": {
                "adapter": "scripted", "attempt": 0, "streaming": true,
                "started_at": "2026-01-01T00:00:01.500Z",
                "tokens_sent": 40, "tokens_received_estimate": 7,
            }
        }));
        running_node.prompt_live = crate::model::PromptLive::from_value(&running_node.meta["live"]);
        flat.insert("prime.drafts.iter_1.draft".to_string(), running_node);
        let mut header = base_header();
        header.run_start_ts = Some("2026-01-01T00:00:00Z".to_string());
        let plan = PlanTree::empty();
        let model = RunModel::new();
        let now = "2026-01-01T00:00:02.100Z";
        let signal = build_signal(
            &rows,
            &rows,
            &header,
            &flat,
            &plan,
            &model,
            None,
            100,
            None,
            None,
            now,
            true,
            &Default::default(),
        );

        assert_eq!(signal.now_pane.running.len(), 1);
        assert_eq!(signal.now_pane.running[0].path, "prime.drafts.iter_1.draft");
        let (loop_label, loop_status) = signal
            .now_pane
            .loop_summary
            .as_ref()
            .expect("an active loop");
        assert_eq!(loop_label, "drafts");
        assert_eq!(loop_status, "1 of 3 passes · 130 t per pass");
        let last_burst = signal.now_pane.last_burst.as_deref().expect("a last burst");
        // The most recent column with any activity at all -- the
        // running pass's own live estimate at Now, not the earlier
        // finished pass, since it is in fact the newer of the two.
        assert!(
            last_burst.contains("↑40") && last_burst.contains("↓7"),
            "{last_burst:?}"
        );
        let next_signal = signal
            .now_pane
            .next_signal
            .as_deref()
            .expect("a next signal");
        assert!(next_signal.starts_with("next"), "{next_signal:?}");
        assert!(next_signal.contains("queued"), "{next_signal:?}");
    }

    /// Issue #690: a loop still `Pending` -- not yet dispatched at
    /// all -- is `!= Done` too, so `slots_text` must stay `None`
    /// rather than read `0 of 0 Slots Busy` before the loop has even
    /// started.
    #[test]
    fn build_signal_slots_text_is_none_before_a_loop_starts() {
        let rows = vec![
            tape_row("prime.ask", 1, "ask", RowKind::Prompt, StatusKind::Running),
            tape_row(
                "prime.drafts",
                1,
                "drafts",
                RowKind::Loop,
                StatusKind::Pending,
            ),
        ];
        let mut flat = BTreeMap::new();
        flat.insert(
            "prime.ask".to_string(),
            tape_node("2026-01-01T00:00:00.000Z", None),
        );
        let mut header = base_header();
        header.run_start_ts = Some("2026-01-01T00:00:00Z".to_string());
        let plan = PlanTree::empty();
        let model = RunModel::new();
        let now = "2026-01-01T00:00:01.000Z";
        let signal = build_signal(
            &rows,
            &rows,
            &header,
            &flat,
            &plan,
            &model,
            None,
            100,
            None,
            None,
            now,
            true,
            &Default::default(),
        );

        assert_eq!(signal.now_pane.slots_text, None);
        assert_eq!(signal.now_pane.running.len(), 1);
        assert_eq!(signal.now_pane.running[0].path, "prime.ask");
    }

    #[test]
    fn build_signal_loop_summary_scales_its_own_per_pass_figure() {
        let mut drafts = tape_row(
            "prime.drafts",
            1,
            "drafts",
            RowKind::Loop,
            StatusKind::Running,
        );
        drafts.loop_progress = Some(crate::render::LoopProgress {
            done: 1,
            total: Some(3),
            eta_s: None,
        });
        let rows = vec![
            drafts,
            tape_row(
                "prime.drafts.iter_0.draft",
                3,
                "iter_0 \u{203a} draft",
                RowKind::Prompt,
                StatusKind::Done,
            ),
        ];
        let mut flat = BTreeMap::new();
        flat.insert("prime.drafts".to_string(), {
            let mut n = tape_node("2026-01-01T00:00:00.000Z", None);
            n.meta = crate::model::test_value(json!({"mode": "each"}));
            n
        });
        flat.insert(
            "prime.drafts.iter_0.draft".to_string(),
            signal_node(
                "2026-01-01T00:00:00.000Z",
                Some("2026-01-01T00:00:01.000Z"),
                1_200_000,
                300_000,
            ),
        );
        let mut header = base_header();
        header.run_start_ts = Some("2026-01-01T00:00:00Z".to_string());
        let plan = PlanTree::empty();
        let model = RunModel::new();
        let now = "2026-01-01T00:00:02.100Z";
        let signal = build_signal(
            &rows,
            &rows,
            &header,
            &flat,
            &plan,
            &model,
            None,
            100,
            None,
            None,
            now,
            true,
            &Default::default(),
        );

        let (loop_label, loop_status) = signal
            .now_pane
            .loop_summary
            .as_ref()
            .expect("an active loop");
        assert_eq!(loop_label, "drafts");
        assert_eq!(loop_status, "1 of 3 passes \u{b7} 1.5 Mt per pass");
    }

    /// A finished prompt inside a loop pass has no top-level step
    /// row of its own (only the loop's own heading does) -- issue
    /// #862's burst-naming row names it instead, by its own leaf
    /// name, never its breadcrumb.
    #[test]
    fn build_signal_a_prompt_inside_a_loop_pass_gets_a_burst_label() {
        let mut drafts = tape_row(
            "prime.drafts",
            1,
            "drafts",
            RowKind::Loop,
            StatusKind::Running,
        );
        drafts.loop_progress = Some(crate::render::LoopProgress {
            done: 1,
            total: Some(3),
            eta_s: None,
        });
        let rows = vec![
            drafts,
            tape_row(
                "prime.drafts.iter_0.draft",
                3,
                "draft",
                RowKind::Prompt,
                StatusKind::Done,
            ),
        ];
        let mut flat = BTreeMap::new();
        flat.insert(
            "prime.drafts.iter_0.draft".to_string(),
            signal_node(
                "2026-01-01T00:00:00.000Z",
                Some("2026-01-01T00:00:01.000Z"),
                150,
                50,
            ),
        );
        let mut header = base_header();
        header.run_start_ts = Some("2026-01-01T00:00:00Z".to_string());
        let plan = PlanTree::empty();
        let model = RunModel::new();
        let now = "2026-01-01T00:00:02.100Z";
        let signal = build_signal(
            &rows,
            &rows,
            &header,
            &flat,
            &plan,
            &model,
            None,
            100,
            None,
            None,
            now,
            true,
            &Default::default(),
        );

        assert_eq!(signal.burst_labels.len(), 1, "{:?}", signal.burst_labels);
        let label = &signal.burst_labels[0];
        assert_eq!(label.label, "draft");
        assert_eq!(label.tokens, 200);
        assert_eq!(label.extra, 0);
        assert_eq!(label.detail, "200 t");
    }

    /// Issue #885: a burst label names its step by the step's own
    /// `label:` (issue #861) when it has one, never its bare name.
    #[test]
    fn build_signal_burst_label_prefers_the_steps_own_label() {
        let mut drafts = tape_row(
            "prime.drafts",
            1,
            "drafts",
            RowKind::Loop,
            StatusKind::Running,
        );
        drafts.loop_progress = Some(crate::render::LoopProgress {
            done: 1,
            total: Some(3),
            eta_s: None,
        });
        let rows = vec![
            drafts,
            tape_row(
                "prime.drafts.iter_0.draft",
                3,
                "draft",
                RowKind::Prompt,
                StatusKind::Done,
            ),
        ];
        let mut flat = BTreeMap::new();
        let mut leaf = signal_node(
            "2026-01-01T00:00:00.000Z",
            Some("2026-01-01T00:00:01.000Z"),
            150,
            50,
        );
        let mut leaf_meta = leaf.meta.clone();
        leaf_meta["label"] = json!("paint");
        leaf.meta = crate::model::test_value(leaf_meta);
        flat.insert("prime.drafts.iter_0.draft".to_string(), leaf);
        let header = base_header();
        let plan = PlanTree::empty();
        let model = RunModel::new();
        let now = "2026-01-01T00:00:02.100Z";
        let signal = build_signal(
            &rows,
            &rows,
            &header,
            &flat,
            &plan,
            &model,
            None,
            100,
            None,
            None,
            now,
            true,
            &Default::default(),
        );

        assert_eq!(signal.burst_labels.len(), 1, "{:?}", signal.burst_labels);
        assert_eq!(signal.burst_labels[0].label, "paint");
    }

    /// Issue #885: when the step runs inside a pass that has a
    /// label, the nearest such label goes in front of the burst's
    /// own name.
    #[test]
    fn build_signal_burst_label_carries_the_nearest_pass_label_in_front() {
        let mut drafts = tape_row(
            "prime.drafts",
            1,
            "drafts",
            RowKind::Loop,
            StatusKind::Running,
        );
        drafts.loop_progress = Some(crate::render::LoopProgress {
            done: 1,
            total: Some(3),
            eta_s: None,
        });
        let rows = vec![
            drafts,
            tape_row(
                "prime.drafts.iter_0.draft",
                3,
                "draft",
                RowKind::Prompt,
                StatusKind::Done,
            ),
        ];
        let mut flat = BTreeMap::new();
        flat.insert(
            "prime.drafts.iter_0.draft".to_string(),
            signal_node(
                "2026-01-01T00:00:00.000Z",
                Some("2026-01-01T00:00:01.000Z"),
                150,
                50,
            ),
        );
        let mut loop_node = tape_node("2026-01-01T00:00:00.000Z", None);
        loop_node.meta = crate::model::test_value(json!({"pass_labels": ["roof"]}));
        flat.insert("prime.drafts".to_string(), loop_node);
        let header = base_header();
        let plan = PlanTree::empty();
        let model = RunModel::new();
        let now = "2026-01-01T00:00:02.100Z";
        let signal = build_signal(
            &rows,
            &rows,
            &header,
            &flat,
            &plan,
            &model,
            None,
            100,
            None,
            None,
            now,
            true,
            &Default::default(),
        );

        assert_eq!(signal.burst_labels.len(), 1, "{:?}", signal.burst_labels);
        assert_eq!(signal.burst_labels[0].label, "roof \u{203a} draft");
        assert_eq!(
            signal.burst_labels[0].ancestor_passes,
            vec![("drafts".to_string(), 1)],
            "the renderer's own fallback text (`drafts 1 \u{203a} draft`) is built from this"
        );
    }

    /// Issue #885: an unlabelled inner pass never hides an outer
    /// pass's own label -- the search for the nearest labelled pass
    /// keeps going outward past it, rather than stopping at the
    /// closest pass whether it has a label or not.
    #[test]
    fn build_signal_burst_label_carries_the_nearest_labelled_pass_through_an_unlabelled_inner_one()
    {
        let mut roof = tape_row("prime.roof", 1, "roof", RowKind::Loop, StatusKind::Running);
        roof.loop_progress = Some(crate::render::LoopProgress {
            done: 1,
            total: Some(3),
            eta_s: None,
        });
        let rows = vec![
            roof,
            tape_row(
                "prime.roof.iter_0.attempts.iter_0.ask",
                4,
                "ask",
                RowKind::Prompt,
                StatusKind::Done,
            ),
        ];
        let mut flat = BTreeMap::new();
        flat.insert(
            "prime.roof.iter_0.attempts.iter_0.ask".to_string(),
            signal_node(
                "2026-01-01T00:00:00.000Z",
                Some("2026-01-01T00:00:01.000Z"),
                150,
                50,
            ),
        );
        let mut loop_node = tape_node("2026-01-01T00:00:00.000Z", None);
        loop_node.meta = crate::model::test_value(json!({"pass_labels": ["roof"]}));
        flat.insert("prime.roof".to_string(), loop_node);
        let header = base_header();
        let plan = PlanTree::empty();
        let model = RunModel::new();
        let now = "2026-01-01T00:00:02.100Z";
        let signal = build_signal(
            &rows,
            &rows,
            &header,
            &flat,
            &plan,
            &model,
            None,
            100,
            None,
            None,
            now,
            true,
            &Default::default(),
        );

        assert_eq!(signal.burst_labels.len(), 1, "{:?}", signal.burst_labels);
        assert_eq!(signal.burst_labels[0].label, "roof \u{203a} ask");
        assert_eq!(
            signal.burst_labels[0].ancestor_passes,
            vec![("roof".to_string(), 1), ("attempts".to_string(), 1)]
        );
    }

    /// Issue #885: a run whose own root segment happens to read
    /// `iter_N` (an orchestration literally named `iter_1`) must
    /// never be read as a loop pass -- the root carries no identity
    /// of its own to disambiguate against, the same reason
    /// `tape_breadcrumb_segments` skips it.
    #[test]
    fn build_signal_burst_label_does_not_panic_on_a_root_segment_that_reads_iter_n() {
        // Depth 2, not 1: a depth-1 row is always already named by
        // its own step row (`build_signal_a_top_level_prompts_burst_is_not_also_labelled`)
        // and never reaches the burst path this test means to
        // exercise -- the path's own root segment, `iter_1`, is the
        // only thing under test here.
        let rows = vec![tape_row(
            "iter_1.ask",
            2,
            "ask",
            RowKind::Prompt,
            StatusKind::Done,
        )];
        let mut flat = BTreeMap::new();
        flat.insert(
            "iter_1.ask".to_string(),
            signal_node(
                "2026-01-01T00:00:00.000Z",
                Some("2026-01-01T00:00:01.000Z"),
                150,
                50,
            ),
        );
        let header = base_header();
        let plan = PlanTree::empty();
        let model = RunModel::new();
        let now = "2026-01-01T00:00:02.100Z";
        let signal = build_signal(
            &rows,
            &rows,
            &header,
            &flat,
            &plan,
            &model,
            None,
            100,
            None,
            None,
            now,
            true,
            &Default::default(),
        );

        assert_eq!(signal.burst_labels.len(), 1, "{:?}", signal.burst_labels);
        assert_eq!(signal.burst_labels[0].label, "ask");
        assert_eq!(signal.burst_labels[0].ancestor_passes, Vec::new());
    }

    /// Issue #862: a `use` child's own prompt (an `outputs:` child's
    /// node leaves state once it has finished) still gets its own
    /// burst label -- the buckets already read its tokens from
    /// `RunModel::step_intervals` once its node is gone; the label
    /// must read the very same kept figures, never bail out because
    /// `flat` has nothing left for it.
    #[test]
    fn build_signal_names_a_burst_whose_nodes_use_child_has_left_state() {
        let mut drafts = tape_row(
            "prime.drafts",
            1,
            "drafts",
            RowKind::Loop,
            StatusKind::Running,
        );
        drafts.loop_progress = Some(crate::render::LoopProgress {
            done: 1,
            total: Some(3),
            eta_s: None,
        });
        let rows = vec![
            drafts,
            tape_row(
                "prime.drafts.iter_0.draft",
                3,
                "draft",
                RowKind::Prompt,
                StatusKind::Done,
            ),
        ];
        // `prime.drafts.iter_0.draft`'s own node has already left
        // state by the time this frame builds -- only `model`'s own
        // durable record still knows its tokens and when it
        // finished.
        let flat = BTreeMap::new();
        let plan = PlanTree::empty();
        let mut model = RunModel::new();
        model.observe(
            &json!({"prime": {"value": null, "meta": {"completed_at": null},
                "drafts": {"iter_0": {"draft": {"value": null, "meta": {"created_at": "2026-01-01T00:00:00.000Z", "completed_at": null, "error": null}}}}
            }}),
            &plan,
            ProcessState::Running,
        );
        model.observe(
            &json!({"prime": {"value": null, "meta": {"completed_at": null},
                "drafts": {"iter_0": {"draft": {"value": "ok", "meta": {"created_at": "2026-01-01T00:00:00.000Z", "completed_at": "2026-01-01T00:00:01.000Z", "error": null, "tokens_sent": 150, "tokens_received": 50}}}}
            }}),
            &plan,
            ProcessState::Running,
        );
        let mut header = base_header();
        header.run_start_ts = Some("2026-01-01T00:00:00Z".to_string());
        let now = "2026-01-01T00:00:02.100Z";
        let signal = build_signal(
            &rows,
            &rows,
            &header,
            &flat,
            &plan,
            &model,
            None,
            100,
            None,
            None,
            now,
            true,
            &Default::default(),
        );

        assert_eq!(signal.burst_labels.len(), 1, "{:?}", signal.burst_labels);
        let label = &signal.burst_labels[0];
        assert_eq!(label.label, "draft");
        assert_eq!(label.tokens, 200);
        assert_eq!(label.detail, "200 t");
    }

    /// A top-level prompt never gets a burst label of its own -- its
    /// own step row already names it.
    #[test]
    fn build_signal_a_top_level_prompts_burst_is_not_also_labelled() {
        let rows = vec![tape_row(
            "prime.ask",
            1,
            "ask",
            RowKind::Prompt,
            StatusKind::Done,
        )];
        let mut flat = BTreeMap::new();
        flat.insert(
            "prime.ask".to_string(),
            signal_node(
                "2026-01-01T00:00:00.000Z",
                Some("2026-01-01T00:00:01.000Z"),
                150,
                50,
            ),
        );
        let mut header = base_header();
        header.run_start_ts = Some("2026-01-01T00:00:00Z".to_string());
        let plan = PlanTree::empty();
        let model = RunModel::new();
        let now = "2026-01-01T00:00:02.100Z";
        let signal = build_signal(
            &rows,
            &rows,
            &header,
            &flat,
            &plan,
            &model,
            None,
            100,
            None,
            None,
            now,
            true,
            &Default::default(),
        );

        assert!(signal.burst_labels.is_empty(), "{:?}", signal.burst_labels);
    }

    /// A decision row that carries the next loop's own summary as
    /// its trailing suffix already names that loop's passes whose
    /// tokens land in the decision's own column (a scripted/instant
    /// adapter can land all of them together) -- but a pass that
    /// finishes in a later column is not named by it, and still
    /// gets its own burst label.
    #[test]
    fn build_signal_a_loop_pass_finishing_later_than_the_decisions_own_column_still_gets_a_label() {
        let mut gate = tape_row("prime.gate", 1, "gate", RowKind::If, StatusKind::Done);
        gate.depth = 1;
        let mut reply = tape_row(
            "prime.gate.reply",
            2,
            "reply",
            RowKind::Prompt,
            StatusKind::Done,
        );
        reply.depth = 2;
        let mut drafts = tape_row(
            "prime.drafts",
            1,
            "drafts",
            RowKind::Loop,
            StatusKind::Running,
        );
        drafts.loop_progress = Some(crate::render::LoopProgress {
            done: 0,
            total: Some(2),
            eta_s: None,
        });
        let mut draft0 = tape_row(
            "prime.drafts.iter_0.draft",
            3,
            "draft",
            RowKind::Prompt,
            StatusKind::Done,
        );
        draft0.depth = 3;
        let mut draft1 = tape_row(
            "prime.drafts.iter_1.draft",
            3,
            "draft",
            RowKind::Prompt,
            StatusKind::Done,
        );
        draft1.depth = 3;
        let rows = vec![gate, reply, drafts, draft0, draft1];
        let mut flat = BTreeMap::new();
        let mut gate_node = signal_node(
            "2026-01-01T00:00:03.000Z",
            Some("2026-01-01T00:00:03.010Z"),
            0,
            0,
        );
        gate_node.branch = Some("then".to_string());
        flat.insert("prime.gate".to_string(), gate_node);
        flat.insert(
            "prime.gate.reply".to_string(),
            signal_node(
                "2026-01-01T00:00:03.000Z",
                Some("2026-01-01T00:00:03.010Z"),
                100,
                10,
            ),
        );
        // iter_0's own draft finishes in the gate's own column
        // (3.0s, column 30) -- already named by the gate's suffix.
        flat.insert(
            "prime.drafts.iter_0.draft".to_string(),
            signal_node(
                "2026-01-01T00:00:03.000Z",
                Some("2026-01-01T00:00:03.010Z"),
                50,
                5,
            ),
        );
        // iter_1's own draft finishes a full second later (column
        // 40) -- the gate's suffix never covers it.
        flat.insert(
            "prime.drafts.iter_1.draft".to_string(),
            signal_node(
                "2026-01-01T00:00:04.000Z",
                Some("2026-01-01T00:00:04.000Z"),
                60,
                6,
            ),
        );
        let mut header = base_header();
        header.run_start_ts = Some("2026-01-01T00:00:00Z".to_string());
        let plan = PlanTree::empty();
        let model = RunModel::new();
        let signal = build_signal(
            &rows,
            &rows,
            &header,
            &flat,
            &plan,
            &model,
            None,
            100,
            None,
            None,
            "2026-01-01T00:00:04.100Z",
            true,
            &Default::default(),
        );

        assert_eq!(signal.burst_labels.len(), 1, "{:?}", signal.burst_labels);
        assert_eq!(signal.burst_labels[0].label, "draft");
        assert_eq!(signal.burst_labels[0].tokens, 66);
    }

    /// A finished loop's own step row says what it did -- its passes
    /// and their tokens together -- never how many of its steps are
    /// still running, which it has none left of.
    #[test]
    fn build_signal_a_finished_loops_step_row_reads_its_passes_and_tokens() {
        let mut drafts = tape_row("prime.drafts", 1, "drafts", RowKind::Loop, StatusKind::Done);
        drafts.loop_progress = Some(crate::render::LoopProgress {
            done: 2,
            total: Some(2),
            eta_s: None,
        });
        let rows = vec![
            drafts,
            tape_row(
                "prime.drafts.iter_0.draft",
                3,
                "draft",
                RowKind::Prompt,
                StatusKind::Done,
            ),
            tape_row(
                "prime.drafts.iter_1.draft",
                3,
                "draft",
                RowKind::Prompt,
                StatusKind::Done,
            ),
        ];
        let mut flat = BTreeMap::new();
        flat.insert(
            "prime.drafts".to_string(),
            tape_node("2026-01-01T00:00:00.000Z", Some("2026-01-01T00:00:03.000Z")),
        );
        flat.insert(
            "prime.drafts.iter_0.draft".to_string(),
            signal_node(
                "2026-01-01T00:00:00.000Z",
                Some("2026-01-01T00:00:01.000Z"),
                150,
                50,
            ),
        );
        flat.insert(
            "prime.drafts.iter_1.draft".to_string(),
            signal_node(
                "2026-01-01T00:00:02.000Z",
                Some("2026-01-01T00:00:03.000Z"),
                250,
                50,
            ),
        );
        let mut header = base_header();
        header.run_start_ts = Some("2026-01-01T00:00:00Z".to_string());
        let plan = PlanTree::empty();
        let model = RunModel::new();
        let now = "2026-01-01T00:00:04.000Z";
        let signal = build_signal(
            &rows,
            &rows,
            &header,
            &flat,
            &plan,
            &model,
            None,
            100,
            None,
            None,
            now,
            true,
            &Default::default(),
        );

        let loop_row = signal
            .step_rows
            .iter()
            .find(|r| r.path == "prime.drafts")
            .expect("the loop's own step row");
        match &loop_row.kind {
            SignalStepKind::Loop { status_text, .. } => {
                assert_eq!(status_text, "2 passes \u{b7} 500 t");
            }
            other => panic!("expected a Loop step row, got {other:?}"),
        }
    }

    /// Issue #704 rule 2: with no explicit scrub, the cursor sits at
    /// the shared selection's own column -- a finished step's own
    /// end time, a running one's own start -- never always at Now.
    #[test]
    fn build_signal_cursor_follows_the_selected_effect_not_always_now() {
        let rows = vec![
            tape_row("prime.ask", 1, "ask", RowKind::Prompt, StatusKind::Done),
            tape_row("prime.fix", 1, "fix", RowKind::Prompt, StatusKind::Running),
        ];
        let mut flat = BTreeMap::new();
        flat.insert(
            "prime.ask".to_string(),
            signal_node(
                "2026-01-01T00:00:00.000Z",
                Some("2026-01-01T00:00:01.000Z"),
                80,
                50,
            ),
        );
        flat.insert(
            "prime.fix".to_string(),
            tape_node("2026-01-01T00:00:01.500Z", None),
        );
        let mut header = base_header();
        header.run_start_ts = Some("2026-01-01T00:00:00Z".to_string());
        let plan = PlanTree::empty();
        let model = RunModel::new();
        let now = "2026-01-01T00:00:02.100Z";

        // `prime.ask` finished at 1.0s (column 10 at 100ms/column) --
        // not Now's own column 21, and not scrubbed either.
        let signal = build_signal(
            &rows,
            &rows,
            &header,
            &flat,
            &plan,
            &model,
            None,
            100,
            None,
            Some("prime.ask"),
            now,
            true,
            &Default::default(),
        );
        assert_eq!(signal.cursor_col, Some(10));
        assert_eq!(
            signal.selected.as_ref().map(|s| s.path.as_str()),
            Some("prime.ask")
        );

        // `prime.fix` is still running, started at 1.5s (column 15) --
        // its own start, not Now, and not `prime.ask`'s own end either.
        let signal = build_signal(
            &rows,
            &rows,
            &header,
            &flat,
            &plan,
            &model,
            None,
            100,
            None,
            Some("prime.fix"),
            now,
            true,
            &Default::default(),
        );
        assert_eq!(signal.cursor_col, Some(15));
        assert_eq!(
            signal.selected.as_ref().map(|s| s.path.as_str()),
            Some("prime.fix")
        );

        // An explicit scrub (`←→`) still wins outright, and finds
        // whichever step the cursor itself lands on, ignoring the
        // shared selection entirely -- issue #704 rule 2's own "free
        // scrubbing still possible".
        let signal = build_signal(
            &rows,
            &rows,
            &header,
            &flat,
            &plan,
            &model,
            None,
            100,
            Some(10),
            Some("prime.fix"),
            now,
            true,
            &Default::default(),
        );
        assert_eq!(signal.cursor_col, Some(10));
        assert_eq!(
            signal.selected.as_ref().map(|s| s.path.as_str()),
            Some("prime.ask")
        );
    }

    /// A running prompt's own live estimate marks its column
    /// `received_live`; once the node finishes, the same column
    /// carries the exact figure and `received_live` clears -- the
    /// two are mutually exclusive, never both counted at once.
    #[test]
    fn build_signal_the_live_estimate_settles_to_the_exact_count_once() {
        let rows_running = vec![tape_row(
            "prime.a",
            1,
            "a",
            RowKind::Prompt,
            StatusKind::Running,
        )];
        let mut flat_running = BTreeMap::new();
        let mut node = tape_node("2026-01-01T00:00:00.000Z", None);
        node.meta = crate::model::test_value(json!({
            "adapter": "scripted", "model": "scripted-model",
            "live": {
                "adapter": "scripted", "attempt": 0, "streaming": true,
                "started_at": "2026-01-01T00:00:00.000Z",
                "tokens_sent": 40, "tokens_received_estimate": 7,
            }
        }));
        node.prompt_live = crate::model::PromptLive::from_value(&node.meta["live"]);
        flat_running.insert("prime.a".to_string(), node);
        let mut header = base_header();
        header.run_start_ts = Some("2026-01-01T00:00:00Z".to_string());
        let plan = PlanTree::empty();
        let model = RunModel::new();
        let now = "2026-01-01T00:00:00.650Z";
        let running = build_signal(
            &rows_running,
            &rows_running,
            &header,
            &flat_running,
            &plan,
            &model,
            None,
            100,
            None,
            None,
            now,
            true,
            &Default::default(),
        );
        assert!(running.buckets[6].received_live);
        assert_eq!(running.buckets[6].received, 7);

        let rows_done = vec![tape_row(
            "prime.a",
            1,
            "a",
            RowKind::Prompt,
            StatusKind::Done,
        )];
        let mut flat_done = BTreeMap::new();
        flat_done.insert(
            "prime.a".to_string(),
            signal_node(
                "2026-01-01T00:00:00.000Z",
                Some("2026-01-01T00:00:00.650Z"),
                40,
                9,
            ),
        );
        let done = build_signal(
            &rows_done,
            &rows_done,
            &header,
            &flat_done,
            &plan,
            &model,
            None,
            100,
            None,
            None,
            now,
            true,
            &Default::default(),
        );
        assert!(!done.buckets[6].received_live);
        assert_eq!(done.buckets[6].received, 9);
    }

    /// Zooming changes which 100 ms span a bucket's own column
    /// covers -- the same event lands in a different column at 200
    /// ms per column than it does at the 100 ms default.
    #[test]
    fn build_signal_zoom_changes_which_column_an_event_lands_in() {
        let rows = vec![tape_row(
            "prime.a",
            1,
            "a",
            RowKind::Prompt,
            StatusKind::Done,
        )];
        let mut flat = BTreeMap::new();
        flat.insert(
            "prime.a".to_string(),
            signal_node(
                "2026-01-01T00:00:00.000Z",
                Some("2026-01-01T00:00:00.350Z"),
                10,
                2,
            ),
        );
        let mut header = base_header();
        header.run_start_ts = Some("2026-01-01T00:00:00Z".to_string());
        let plan = PlanTree::empty();
        let model = RunModel::new();
        let now = "2026-01-01T00:00:00.400Z";
        let at_100ms = build_signal(
            &rows,
            &rows,
            &header,
            &flat,
            &plan,
            &model,
            None,
            100,
            None,
            None,
            now,
            true,
            &Default::default(),
        );
        let at_200ms = build_signal(
            &rows,
            &rows,
            &header,
            &flat,
            &plan,
            &model,
            None,
            200,
            None,
            None,
            now,
            true,
            &Default::default(),
        );
        assert_eq!(at_100ms.buckets[3].sent, 10, "0.35s is column 3 at 100ms");
        assert_eq!(at_200ms.buckets[1].sent, 10, "0.35s is column 1 at 200ms");
    }

    /// Issue #691's own follow-up: the Flow's status line and
    /// Totals deviation read `folded_rows` (the same `RenderState::
    /// rows` the Tape's and the Signal's own builders take), never
    /// the rail's own unfolded list -- a row folding absorbed into a
    /// breadcrumb and dropped from `folded_rows` must not still read
    /// as the newest finished step just because the unfolded list
    /// still carries it.
    #[test]
    fn flow_status_line_reads_folded_rows_not_the_rails_own_unfolded_list() {
        let plan = PlanTree::empty();
        let model = RunModel::new();
        let mut header = base_header();
        header.run_end_ts = None;
        let unfolded_rows = vec![
            tape_row("prime.a", 1, "a", RowKind::Tool, StatusKind::Done),
            tape_row("prime.z", 1, "z", RowKind::Tool, StatusKind::Done),
        ];
        // `folded_rows` never carries `z` at all (folded away into a
        // breadcrumb, say) -- only `a` is left to read as the newest
        // finished step.
        let folded_rows = vec![tape_row("prime.a", 1, "a", RowKind::Tool, StatusKind::Done)];
        let mut flat = BTreeMap::new();
        flat.insert(
            "prime.a".to_string(),
            tape_node("2026-10-08T11:05:00Z", Some("2026-10-08T11:05:01Z")),
        );
        flat.insert(
            "prime.z".to_string(),
            tape_node("2026-10-08T11:06:00Z", Some("2026-10-08T11:06:01Z")),
        );
        let screen = build_flow(
            &unfolded_rows,
            &folded_rows,
            &flat,
            &plan,
            &model,
            &header,
            None,
            &[],
            None,
            &utc(),
            None,
            "2026-10-08T11:06:02Z",
            "prime",
            crate::track::Track::default(),
        );
        let last_finished = screen.last_finished.expect("a newest finished step");
        assert_eq!(
            last_finished.name.fit(80, 0, 0).text,
            "a finished",
            "must read folded_rows' own newest step, not the unfolded list's later 'z': {last_finished:?}"
        );
    }

    #[test]
    fn last_finished_row_is_never_the_runs_own_root() {
        let rows = vec![
            tape_row("prime", 0, "prime", RowKind::Root, StatusKind::Done),
            tape_row("prime.store", 1, "store", RowKind::Tool, StatusKind::Done),
        ];
        let started = "2026-10-08T11:05:00Z";
        let flat = BTreeMap::from([
            (
                "prime".to_string(),
                tape_node(started, Some("2026-10-08T11:05:02Z")),
            ),
            (
                "prime.store".to_string(),
                tape_node(started, Some("2026-10-08T11:05:01Z")),
            ),
        ]);
        let last_finished = last_finished_row(
            &rows,
            &flat,
            &PlanTree::empty(),
            &RunModel::new(),
            None,
            Some(started),
        )
        .expect("a newest step");
        assert_eq!(last_finished.name.fit(80, 0, 0).text, "store finished");
    }

    #[test]
    fn last_finished_row_is_worked_out_once_for_each_state_event_and_folding() {
        let plan = PlanTree::empty();
        let started = "2026-10-08T11:05:00Z";
        let flat = BTreeMap::from([(
            "prime.store".to_string(),
            tape_node(started, Some("2026-10-08T11:05:01Z")),
        )]);
        let row = |status| tape_row("prime.store", 1, "store", RowKind::Tool, status);
        let is_found = |model: &RunModel, status| {
            last_finished_row(&[row(status)], &flat, &plan, model, None, Some(started)).is_some()
        };
        let observe = |model: &mut RunModel| {
            model.observe(&json!({}), &plan, crate::model::ProcessState::Running);
        };
        let mut model = RunModel::new();
        assert!(!is_found(&model, StatusKind::Running));
        // A redraw, with or without the rows built again.
        assert!(!is_found(&model, StatusKind::Done));
        observe(&mut model);
        assert!(!is_found(&model, StatusKind::Done));

        // The rows on the screen are the last state's until they are
        // built again.
        model.note_new_state();
        assert!(!is_found(&model, StatusKind::Done));
        observe(&mut model);
        assert!(is_found(&model, StatusKind::Done));

        model.observe_event(&crate::observe::Event::Start {
            ts: started.to_string(),
            id: None,
            path: "prime.store".to_string(),
            label: None,
        });
        observe(&mut model);
        assert!(!is_found(&model, StatusKind::Running));

        model.note_folding(true, &BTreeSet::new());
        assert!(is_found(&model, StatusKind::Done));
        model.note_folding(true, &BTreeSet::new());
        assert!(is_found(&model, StatusKind::Running));
    }

    /// Issue #698's own status line across runs breaks a tied finish
    /// time by plan order, earliest wins -- two rows ending at the
    /// exact same instant (a loop's own concurrent passes, say) must
    /// not read as whichever happens to come later in `rows`.
    #[test]
    fn last_finished_row_breaks_an_exact_tie_by_earliest_plan_order() {
        let plan = PlanTree::empty();
        let rows = vec![
            tape_row("prime.store", 1, "store", RowKind::Tool, StatusKind::Done),
            tape_row("prime.label", 1, "label", RowKind::Tool, StatusKind::Done),
        ];
        let mut flat = BTreeMap::new();
        flat.insert(
            "prime.store".to_string(),
            tape_node("2026-10-08T11:05:00Z", Some("2026-10-08T11:05:01Z")),
        );
        flat.insert(
            "prime.label".to_string(),
            tape_node("2026-10-08T11:05:00Z", Some("2026-10-08T11:05:01Z")),
        );
        let last_finished = last_finished_row(
            &rows,
            &flat,
            &plan,
            &RunModel::new(),
            None,
            Some("2026-10-08T11:04:00Z"),
        )
        .expect("a newest step");
        assert_eq!(
            last_finished.name.fit(80, 0, 0).text,
            "store finished",
            "the earlier row in plan order wins an exact tie"
        );
    }
}
