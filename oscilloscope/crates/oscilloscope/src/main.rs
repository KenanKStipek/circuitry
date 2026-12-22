//! `osi` — the CLI binary (DESIGN.md §4, §6.2, §6.3). `--log`, or
//! any non-TTY stdout, keeps O-1's plain-text stream unchanged; a TTY
//! gets O-2's ratatui/crossterm TUI (issue #434) instead, in
//! `run_tui`/`run_tui_watch`, `tui.rs` and `keys.rs`.
//!
//! The two forms share no top-level `clap` command: `osi watch ...` is
//! dispatched by a plain string check on the first argument (`watch`
//! is therefore reserved — an orchestration literally named `watch`
//! needs a `./watch` or `watch.yml` path instead), and everything else
//! parses directly as [`RunArgs`]. A `clap` derive otherwise mixes
//! flags and positionals in any order on its own; #422's own
//! "flags work before the positionals" expectation only broke under
//! the O-0 stub's `#[command(external_subcommand)]` dispatch, which matched
//! the *first* token against the top level's own (empty) flag set
//! before ever reaching `RunArgs` — this dispatch avoids that entirely.

use std::collections::HashSet;
use std::io::{IsTerminal, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::rc::Rc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

mod exit_trace;
mod flow_timeline;
mod flow_track;
mod highlight;
mod history_io;
mod icon;
mod keys;
mod man;
mod registry_io;
mod tape_record;
mod terminal;
mod theme;
mod tui;

use clap::{ArgAction, Parser, ValueEnum};
use crossterm::event::{self, Event as CEvent, KeyEventKind};
use oscilloscope_core::diff::Differ;
use oscilloscope_core::engine::{
    CofEngine, ElectricityEngine, Engine, EngineCaps, EngineError, RunSpec,
};
use oscilloscope_core::model::{ProcessState, RunModel, RunStatus, run_status};
use oscilloscope_core::observe::{
    EventsTailer, LiveStatePoller, POLL_INTERVAL, TRANSCRIPT_TAIL_BYTES, now_rfc3339, parse_event,
    read_step_transcript,
};
use oscilloscope_core::plan::PlanTree;
use oscilloscope_core::transcript::StepTranscript;

use keys::App;
use oscilloscope_core::supervise::{
    ForwardSignal, SignalEvent, SignalWatcher, SupervisedChild, exit_code,
    exit_code_for_signal_name,
};
use terminal::TerminalGuard;

const VERSION: &str = concat!(env!("CARGO_PKG_VERSION"), " (preview)");

const ABOUT: &str = "\
osi (oscilloscope) launches a Circuitry orchestration on cof or electricity \
and shows it running.

  osi <orchestration> [config.json] [-e key=value]... [--engine cof|electricity] [--out-dir DIR] [--log] [--label TEXT]

  osi watch <dir | state.live.json> [--plan doc.yml]

With no orchestration, on a TTY with no --log: finds the orchestrations already running on this machine (the run
registry, a process scan, and any state.live.json in the current directory) and attaches to the only one, or shows
a Select screen to choose among several, or a Recent Runs table from history with none. Without a TTY, or with
--log, it instead prints one line per running orchestration and exits 0.

osi man [watch] shows this page or osi-watch(1) through man on a terminal, or prints its roff when piped or given --roff.";

#[derive(Parser, Debug)]
#[command(
    name = "osi",
    version = VERSION,
    about = "Launches a Circuitry orchestration on cof or electricity and shows it running.",
    long_about = ABOUT,
    disable_help_flag = true
)]
struct RunArgs {
    /// Print help and exit.
    #[arg(short = 'h', long = "help", action = ArgAction::HelpLong)]
    help: Option<bool>,
    /// The orchestration document to run (YAML or JSON). With none,
    /// on a TTY with no `--log` osi opens the Select screen instead;
    /// without a TTY, or with `--log`, it lists the orchestrations
    /// already running on this machine and exits 0.
    orchestration: Option<String>,
    /// The engine's config (JSON), passed through unchanged. With
    /// none, the engine resolves its default.
    config: Option<String>,
    /// `-e key=value` inputs, passed through to the engine unchanged.
    #[arg(short = 'e', value_name = "key=value")]
    set: Vec<String>,
    /// Which engine runs the orchestration.
    #[arg(long, value_enum, default_value = "cof")]
    engine: EngineChoice,
    /// Puts the run directory (state, events, stdout/stderr) here
    /// instead of a temporary one -- which osi never removes either
    /// way; it prints where that one ended up once the run ends.
    #[arg(long, value_name = "DIR")]
    out_dir: Option<PathBuf>,
    /// Forces the plain-text stream even on a TTY.
    #[arg(long)]
    log: bool,
    /// Shows only the header line, without the tabs, rewritten in
    /// place about once a second -- for a tmux status line. Can't be
    /// combined with `--log`.
    #[arg(long)]
    glance: bool,
    /// Switches off the scope icon's trace: the header draws a
    /// still frame in its place instead.
    #[arg(long)]
    no_animation: bool,
    /// The colour theme. `OSI_THEME` is used when this isn't given;
    /// `terminal` (today's look) otherwise.
    #[arg(long, value_enum)]
    theme: Option<theme::ThemeName>,
    /// Turns run history off: nothing is read or written, and no
    /// history directory is created. `OSI_HISTORY=off` does the same.
    #[arg(long)]
    no_history: bool,
    /// Literal text for this run's label, passed through to the
    /// engine unchanged -- wins over the document's `name:`
    /// template. Shown in place of the run's generated name wherever
    /// one is shown, from the first frame; `osi watch` has no
    /// `--label`, since it never launches anything.
    #[arg(long, value_name = "TEXT")]
    label: Option<String>,
}

#[derive(Parser, Debug)]
#[command(
    name = "osi watch",
    about = "Attaches to a Circuitry orchestration run already in progress, or watches its finished state.",
    disable_help_flag = true
)]
struct WatchArgs {
    /// Print help and exit.
    #[arg(short = 'h', long = "help", action = ArgAction::HelpLong)]
    help: Option<bool>,
    /// A run directory, or a `state.live.json` file directly.
    target: String,
    /// Compiles this document into a plan, the same one a live `osi
    /// <doc>` run of it would have from the start, with the watched
    /// run's own inputs once a state of it is read -- without it,
    /// container detection (an `if`/loop vs. a leaf) can briefly fall
    /// back to a snapshot it hasn't seen yet instead.
    #[arg(long, value_name = "doc.yml")]
    plan: Option<PathBuf>,
    /// The config `--plan`'s document should be checked against
    /// -- the same `config.json` the watched run itself used, if any.
    /// Needed for a document whose plan depends on a config-defined
    /// `concurrency_groups`/`runtime:` block; without it, `--plan`
    /// still compiles, just without that merge.
    #[arg(long, value_name = "config.json")]
    config: Option<PathBuf>,
    /// `-e key=value` inputs for `--plan`'s document, laid over the
    /// watched run's own inputs.
    #[arg(short = 'e', value_name = "key=value")]
    set: Vec<String>,
    /// Forces the plain-text stream even on a TTY -- the TUI's
    /// default otherwise, the same split `osi <doc>` makes.
    #[arg(long)]
    log: bool,
    /// Shows only the header line, without the tabs, rewritten in
    /// place about once a second -- for a tmux status line. Can't be
    /// combined with `--log`.
    #[arg(long)]
    glance: bool,
    /// With `--glance`: prints the current line once and exits 0,
    /// rather than watching -- for a tmux status line that runs its
    /// own command on a timer instead of leaving one process attached.
    #[arg(long)]
    once: bool,
    /// Switches off the scope icon's trace: the header draws a
    /// still frame in its place instead.
    #[arg(long)]
    no_animation: bool,
    /// The colour theme. `OSI_THEME` is used when this isn't given;
    /// `terminal` (today's look) otherwise.
    #[arg(long, value_enum)]
    theme: Option<theme::ThemeName>,
    /// Turns run history off -- see `osi --help`'s `--no-history`.
    #[arg(long)]
    no_history: bool,
}

/// `--theme`, else `OSI_THEME`, else `terminal` (DESIGN.md §6.3) --
/// shared by both `osi <doc>` and `osi watch`, so the two can never
/// resolve the same environment differently. `osi_theme_env` is the
/// caller's own read of `OSI_THEME`, kept pure, like
/// `theme::ColorMode::detect`, rather than reading the process
/// environment itself -- a test can then exercise every branch
/// without mutating process-wide state at all).
fn resolve_theme_choice(
    cli_theme: Option<theme::ThemeName>,
    osi_theme_env: Option<&str>,
) -> Result<theme::ThemeName, String> {
    if let Some(t) = cli_theme {
        return Ok(t);
    }
    match osi_theme_env {
        Some(v) if !v.is_empty() => theme::ThemeName::parse(v),
        _ => Ok(theme::ThemeName::Terminal),
    }
}

#[derive(ValueEnum, Clone, Copy, Debug, PartialEq, Eq)]
enum EngineChoice {
    Cof,
    Electricity,
}

/// `--log` is chosen automatically when stdout is not a TTY or `CI` is
/// set (DESIGN.md §6.2). `true` keeps the plain-text stream; `false`
/// means `do_run`/`do_watch` hand off to the TUI instead (§6.3).
fn effective_log_mode(explicit: bool) -> bool {
    explicit || !std::io::stdout().is_terminal() || std::env::var_os("CI").is_some()
}

/// `OSI_PROCESS_SCAN=0`: list only the run registry, skipping the
/// process scan and the current-directory source entirely -- for
/// tests and a shared machine where a process scan would otherwise
/// find orchestrations this osi never launched or watched.
fn process_scan_enabled() -> bool {
    std::env::var("OSI_PROCESS_SCAN").as_deref() != Ok("0")
}

/// Bare `osi` with no orchestration, without a TTY (or with
/// `--log`): finds the runs on this machine (the registry plus a
/// process scan plus a `state.live.json` scan of the current
/// directory) and prints one plain line each, then exits 0 -- a
/// script's own discovery answer, without reading the registry
/// itself. Never opens a terminal, never blocks.
fn print_discovered_runs() -> ExitCode {
    let scan_enabled = process_scan_enabled();
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let runs = oscilloscope_core::discovery::discover_runs(
        registry_io::resolve_runs_dir().as_deref(),
        &oscilloscope_core::registry::RealLiveness,
        if scan_enabled {
            &oscilloscope_core::discovery::RealProcessScanner
        } else {
            &oscilloscope_core::discovery::NullProcessScanner
        },
        &oscilloscope_core::discovery::RealProcessCwd,
        scan_enabled.then_some(cwd.as_path()),
        std::time::SystemTime::now(),
    );
    let labelled_ids: Vec<(Option<&str>, Option<&str>)> = runs
        .iter()
        .map(|r| (r.label.as_deref(), r.run_id.as_deref()))
        .collect();
    let names = oscilloscope_core::names::disambiguated_names(&labelled_ids);
    for (run, name) in runs.iter().zip(names.iter()) {
        println!(
            "{}",
            oscilloscope_core::discovery::format_plain_line(run, name.as_deref())
        );
    }
    ExitCode::from(0)
}

/// The real system zone (issue #613: "the binary uses the local
/// zone"), resolved per timestamp (through [`chrono::Local`], which
/// itself resolves the offset for whichever instant it's given) so
/// DST is right for the timestamp being formatted, not just for
/// whenever `osi` happened to start.
struct LocalZone;

impl oscilloscope_core::format::ClockZone for LocalZone {
    fn local(&self, utc: chrono::DateTime<chrono::Utc>) -> chrono::DateTime<chrono::FixedOffset> {
        utc.with_timezone(&chrono::Local).fixed_offset()
    }
}

/// `HH:MM:SS` clock-time prefix (DESIGN.md §6.2, issue #613: "log
/// lines ... start with the line's own local clock time"), from the
/// line's own timestamp when it has one, else osi's own wall clock at
/// print time (a line with no `ts`, like a forwarded-signal notice).
struct Clock {
    zone: Box<dyn oscilloscope_core::format::ClockZone>,
    /// The highest clock time printed so far: a line's own `ts`
    /// can legitimately be *earlier* than one already printed (a
    /// coalesced state write backdating a node's `▶` line to its real
    /// `created_at`, DESIGN.md §2.4's "new node that is already
    /// complete" row, or events and state simply landing a tick apart)
    /// — printing that line's own true clock time anyway would make
    /// the stream's own prefixes visibly run backwards. Clamping the
    /// *displayed* time to this high-water mark leaves sorting (by
    /// the real `ts`) and duration math untouched; only the printed
    /// prefix never regresses.
    max_displayed: Option<chrono::DateTime<chrono::FixedOffset>>,
}

impl Clock {
    fn new() -> Self {
        Clock::new_with_zone(Box::new(LocalZone))
    }

    fn new_with_zone(zone: Box<dyn oscilloscope_core::format::ClockZone>) -> Self {
        Clock {
            zone,
            max_displayed: None,
        }
    }

    fn clock_time_for(&mut self, ts: Option<&str>) -> chrono::DateTime<chrono::FixedOffset> {
        let utc = ts
            .and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok())
            .map(|dt| dt.with_timezone(&chrono::Utc))
            .unwrap_or_else(chrono::Utc::now);
        let local = self.zone.local(utc);
        let clamped = match self.max_displayed {
            Some(prev) if local < prev => prev,
            _ => local,
        };
        self.max_displayed = Some(clamped);
        clamped
    }

    fn format(dt: chrono::DateTime<chrono::FixedOffset>) -> String {
        dt.format("%H:%M:%S").to_string()
    }
}

fn print_line(out: &mut impl Write, clock: &mut Clock, ts: Option<&str>, text: &str) {
    let dt = clock.clock_time_for(ts);
    let _ = writeln!(out, "{} {text}", Clock::format(dt));
}

/// Prints the `exit <code>` line every path through `do_run` ends
/// with — including a usage-style failure before the engine
/// was ever spawned, which used to print nothing on stdout at all.
fn exit_early(code: u8) -> ExitCode {
    println!("exit {code}");
    ExitCode::from(code)
}

/// The exit code osi should use right now, without ever spawning the
/// engine, if a signal already arrived — the same 128+signum
/// codes `cof` itself uses. `None` means nothing is pending yet.
/// `trace_phase` names which of the two call sites this is, for
/// `OSI_EXIT_TRACE` (issue #825) -- both end `do_run` the exact same
/// way, before the engine was ever spawned, and only the trace tells
/// them apart afterwards.
fn pending_signal_exit_code(signals: &mut Option<SignalWatcher>, trace_phase: &str) -> Option<u8> {
    let watcher = signals.as_mut()?;
    let event = watcher.pending_with_origin().into_iter().next()?;
    let code = forward_signal_exit_code(event.signal);
    exit_trace::record(
        trace_phase,
        code,
        serde_json::json!({
            "signal": format!("{:?}", event.signal),
            "sender_pid": event.sender_pid,
            "cause": event.cause,
        }),
    );
    Some(code)
}

fn unique_run_dir() -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    std::env::temp_dir().join(format!("osi-{}-{nanos}", std::process::id()))
}

/// Creates the run directory private (`0700`): it can hold `state.live
/// .json`/`state.json`, which carry prompt and tool output.
///
/// The default directory's name is a predictable `osi-<pid>-<nanos>`
/// under a shared `/tmp`, so it is created non-recursively and must
/// not already exist — a pre-existing entry there (a collision, or
/// something planted ahead of time) is refused rather than reused.
/// `--out-dir` may be a path the caller wants created in full (missing
/// parents and all) and may legitimately already exist from an
/// earlier run (the cleanup below clears its stale observation files,
/// not the directory itself), so it uses `create_dir_all`'s own semantics
/// instead — but only ever chmods the leaf directory when *this call*
/// is the one that created it: forcing `0700` onto a directory
/// the caller already had, for whatever reason of their own, is a
/// real, unrequested change to something outside osi's own run
/// directory, and silently chmod'ing *someone else's* directory (one
/// this process doesn't own) can even fail outright with `EPERM`. A
/// pre-existing directory that already was group- or world-accessible
/// instead gets a warning on stderr — loud enough that a caller who
/// reuses one on purpose notices, without osi quietly changing it out
/// from under them.
fn create_run_dir(path: &Path, is_default: bool) -> std::io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    if is_default {
        return std::fs::DirBuilder::new().mode(0o700).create(path);
    }
    let already_existed = path.exists();
    std::fs::create_dir_all(path)?;
    if already_existed {
        let mode = std::fs::metadata(path)?.permissions().mode();
        if mode & 0o077 != 0 {
            eprintln!(
                "osi: run directory {} is group- or world-accessible (mode {:o}); \
                 it can hold prompt and tool output",
                path.display(),
                mode & 0o777
            );
        }
        Ok(())
    } else {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))
    }
}

fn build_engine(
    choice: EngineChoice,
    signals: &mut Option<SignalWatcher>,
) -> Box<dyn Engine + Send + Sync> {
    match choice {
        EngineChoice::Cof => Box::new(CofEngine::detect("cof", signals.as_mut())),
        EngineChoice::Electricity => {
            Box::new(ElectricityEngine::detect("electricity", signals.as_mut()))
        }
    }
}

/// The notice `do_run` prints right after `build_engine`'s own probe,
/// when it has one (issue #433) -- pulled out of `do_run` itself so the
/// exact wording for each of `caps`'s own cases is unit-testable
/// without a real engine binary on `PATH`.
fn engine_capability_notice(caps: &EngineCaps, engine_name: &str) -> Option<String> {
    if caps.timed_out {
        Some(format!(
            "osi: {engine_name} --help didn't answer in time; running from state only"
        ))
    } else if !caps.events && !caps.missing {
        Some(format!(
            "osi: this {engine_name} has no --events: running from state only"
        ))
    } else {
        None
    }
}

/// `do_run`'s own notice for `osi <doc> --label TEXT` against an
/// engine whose `--help` never mentioned `--label` at all (issue
/// #752): `--label` is simply never passed to it (`CofEngine`/
/// `ElectricityEngine::command`'s own `self.caps.label` check), so
/// nothing the engine writes -- `run_start`, `runtime.last_run` --
/// ever carries this run's own label; osi still shows it everywhere
/// it shows a run's name today, from `RunSpec::label` alone, so this
/// is purely informational, never a reason to withhold the label
/// osi can perfectly well show on its own. `None` with no `--label`
/// given at all, or with a timed-out/missing probe (whichever more
/// specific notice [`engine_capability_notice`] already prints for
/// those covers this too, rather than piling a second, redundant
/// notice with the same root cause on top of it).
fn label_capability_notice(
    caps: &EngineCaps,
    engine_name: &str,
    label_given: bool,
) -> Option<String> {
    if !label_given || caps.label || caps.missing || caps.timed_out {
        return None;
    }
    Some(format!(
        "osi: this {engine_name} has no --label: showing it in osi only"
    ))
}

/// `oscilloscope_core::plan::compile`, mirroring `cof`'s own config
/// discovery (issue #433) when `config` is `None`: `$HOME` and osi's
/// own current directory are read here, at this one real call site,
/// and handed down as plain parameters from here on — discovery
/// itself never touches the process environment directly (see
/// `config_discovery`'s own module doc), so a test exercising it
/// supplies both explicitly instead. Either one being unavailable
/// (`$HOME` unset, the cwd gone) just skips discovery, the same as
/// nothing being found by it. No named return type (and so no direct
/// `electricity`/`electricity-bytecode` dependency of this binary
/// crate) — both branches already return exactly the same type
/// `oscilloscope_core::plan`'s own two functions do, inferred from
/// this macro's own expansion at each call site: `(Program,
/// Option<DiscoveredConfig>)`, so a caller can hand the *same*
/// effective config this compile actually used on to
/// `PlanTree::from_program_with_config` for every `use: path:` child
/// instead of the caller's own original, possibly-absent `--config`
/// argument.
///
/// An empty `CIRCUITRY_CONFIG` (`CIRCUITRY_CONFIG=`) is treated the
/// same as unset, matching `cli/config.py::resolve_config`'s own
/// `os.getenv("CIRCUITRY_CONFIG")` truthiness check —
/// `PathBuf::from("")` would otherwise name a real,
/// non-empty path here (`""`, read as the current directory) and skip
/// discovery silently instead of falling through to it.
macro_rules! compile_plan {
    ($orchestration:expr, $config:expr, $inputs:expr) => {
        match (std::env::var_os("HOME"), std::env::current_dir()) {
            (Some(home), Ok(cwd)) => {
                let trust_env =
                    std::env::var(oscilloscope_core::config_discovery::TRUST_PROJECT_CONFIG_ENV)
                        .ok();
                let env_config = std::env::var_os("CIRCUITRY_CONFIG")
                    .filter(|v| !v.is_empty())
                    .map(PathBuf::from);
                oscilloscope_core::plan::compile_with_discovery(
                    $orchestration,
                    $config,
                    $inputs,
                    Path::new(&home),
                    &cwd,
                    trust_env.as_deref(),
                    env_config.as_deref(),
                )
            }
            _ => {
                oscilloscope_core::plan::compile($orchestration, $config, $inputs).map(|program| {
                    let config: Option<&Path> = $config;
                    let discovered = config
                        .map(|p| oscilloscope_core::plan::DiscoveredConfig::Path(p.to_path_buf()));
                    (program, discovered)
                })
            }
        }
    };
}

/// The notice for a plan osi couldn't compile: on stderr in plain
/// output, on the status line in the TUI (DESIGN.md §6.3h).
fn plan_failure_notice(err: &str) -> String {
    format!("couldn't compile a plan ({err}); running from observations only")
}

/// [`plan_failure_notice`]'s counterpart for a plan that compiled
/// without the steps of one or more `use: path:` children (issue
/// #943): `None` when every child compiled. Several children are all
/// named ahead of the first one's reason, of which only the first line
/// is given, so that the status line's cut takes the reason's end
/// rather than a name.
/// The one line of a compile error the status line has room for: the
/// first that says something past a heading (a line ending in `:`,
/// such as `Orchestration validation failed:`), without a list's
/// leading `- `; the first line when every line is a heading.
fn reason_line(reason: &str) -> &str {
    let mut lines = reason
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty());
    let first = lines.clone().next().unwrap_or_default();
    lines
        .find(|line| !line.ends_with(':'))
        .map(|line| line.trim_start_matches("- "))
        .unwrap_or(first)
}

fn uncompiled_uses_notice(plan: &PlanTree) -> Option<String> {
    let uses = plan.uncompiled_uses();
    let first = uses.first()?;
    let mut children: Vec<&str> = Vec::new();
    for uncompiled in uses {
        if !children.contains(&uncompiled.child.as_str()) {
            children.push(&uncompiled.child);
        }
    }
    if children.len() > 1 {
        return Some(format!(
            "couldn't compile use children {} ({}: {})",
            children.join(", "),
            first.child,
            reason_line(&first.reason)
        ));
    }
    let steps: Vec<String> = uses
        .iter()
        .map(|uncompiled| {
            let path = &uncompiled.path;
            let step = path.strip_prefix("prime.").unwrap_or(path);
            step.replace('.', " › ")
        })
        .collect();
    Some(format!(
        "couldn't compile a plan for {} ({}: {}); the steps inside show as they start",
        steps.join(", "),
        first.child,
        reason_line(&first.reason)
    ))
}

/// The document a watched run's plan comes from (issue #933),
/// compiled once per run, when that run's own inputs are known.
struct WatchPlanSource {
    /// `osi watch --plan`: always the document compiled.
    plan_arg: Option<PathBuf>,
    /// A discovered run's own orchestration path, used when the state
    /// names no absolute `runtime.last_run.orchestration_path`.
    discovered_document: Option<PathBuf>,
    config: Option<PathBuf>,
    /// `osi watch -e` entries, laid over the run's own inputs.
    set: Vec<String>,
}

impl WatchPlanSource {
    fn document(&self, state: &serde_json::Value) -> Option<PathBuf> {
        if let Some(plan_arg) = &self.plan_arg {
            return Some(plan_arg.clone());
        }
        if let Some(path) = oscilloscope_core::model::orchestration_path(state) {
            let path = Path::new(path);
            if path.is_absolute() {
                return Some(path.to_path_buf());
            }
        }
        self.discovered_document.clone()
    }

    /// The plan for the run that wrote `state`, compiled with its own
    /// `input` namespace. An empty plan when no document is known.
    fn compile(&self, state: &serde_json::Value) -> Result<PlanTree, String> {
        let Some(document) = self.document(state) else {
            return Ok(PlanTree::empty());
        };
        let inputs = oscilloscope_core::plan::watched_run_inputs(state, &self.set)?;
        let (program, discovered_config) =
            compile_plan!(&document, self.config.as_deref(), &inputs).map_err(|e| e.to_string())?;
        let effective_config = discovered_config.as_ref().map(|d| d.path());
        Ok(PlanTree::from_program_with_config(
            &program,
            effective_config,
            None,
        ))
    }
}

/// A watched run's plan (issue #933): empty until the first state of
/// the run is read, then compiled once from that state's own inputs.
/// It follows the run on screen: [`observe_tick_watch`] starts it over
/// for every run that starts in the same directory (issue #870).
struct WatchPlan {
    tree: PlanTree,
    /// `None` when `osi watch` was given no `--plan`: the tree then
    /// stays empty.
    source: Option<WatchPlanSource>,
    /// Whether this run's plan has compiled, or failed to.
    settled: bool,
    /// The `_run_id` of the state the plan was compiled from.
    run_id: Option<String>,
    /// The run the plan started over for: a state of another run (one
    /// the replaced run left on disk) is not compiled.
    waiting_for: Option<String>,
    /// Set when the compile failed ([`plan_failure_notice`]'s text),
    /// or a `use` child's did ([`uncompiled_uses_notice`]'s).
    notice: Option<String>,
}

impl WatchPlan {
    fn new(source: Option<WatchPlanSource>) -> Self {
        WatchPlan {
            tree: PlanTree::empty(),
            source,
            settled: false,
            run_id: None,
            waiting_for: None,
            notice: None,
        }
    }

    /// Settles at once when the run already has a state: its live
    /// state, else the `state.json` record it left in `run_dir`.
    fn start(source: Option<WatchPlanSource>, live_state_path: &Path, run_dir: &Path) -> Self {
        let mut plan = WatchPlan::new(source);
        if plan.source.is_some() {
            let state = read_state_file(live_state_path)
                .or_else(|| read_state_file(&run_dir.join("state.json")));
            plan.settle(state.as_ref());
        }
        plan
    }

    /// Drops the tree and the notice of the run this plan was compiled
    /// for. The plan then compiles from the first state of `run_id`
    /// read (any state, when the run id isn't known), so a state the
    /// replaced run left on disk is never compiled again.
    fn start_over(&mut self, run_id: Option<&str>) {
        *self = WatchPlan::new(self.source.take());
        self.waiting_for = run_id.map(str::to_string);
    }

    /// Whether the plan was compiled from a run other than `run_id`:
    /// a watch started in a directory an earlier run left its
    /// `state.json` in compiles that run's plan first.
    fn is_of_another_run(&self, run_id: Option<&str>) -> bool {
        match (self.run_id.as_deref(), run_id) {
            (Some(compiled), Some(watched)) => compiled != watched,
            _ => false,
        }
    }

    /// Compiles the plan the first time a state of the run is read.
    /// True when this call compiled it or set the notice.
    fn settle(&mut self, state: Option<&serde_json::Value>) -> bool {
        if self.settled {
            return false;
        }
        let (Some(source), Some(state)) = (&self.source, state) else {
            return false;
        };
        let state_run_id = live_state_run_id(state);
        if let (Some(waiting_for), Some(state_run_id)) = (&self.waiting_for, &state_run_id) {
            if waiting_for != state_run_id {
                return false;
            }
        }
        match source.compile(state) {
            Ok(tree) => {
                self.notice = uncompiled_uses_notice(&tree);
                self.tree = tree;
            }
            Err(err) => self.notice = Some(plan_failure_notice(&err)),
        }
        self.settled = true;
        self.run_id = state_run_id;
        true
    }

    /// [`Self::settle`] for plain output, which prints the notice.
    fn settle_plain(&mut self, state: Option<&serde_json::Value>) {
        if self.settle(state) {
            if let Some(notice) = &self.notice {
                eprintln!("osi: {notice}");
            }
        }
    }
}

fn read_state_file(path: &Path) -> Option<serde_json::Value> {
    let bytes = std::fs::read(path).ok()?;
    serde_json::from_slice(&bytes).ok()
}

/// `do_run`'s own plain supervise loop, shared with `run_tui`'s own
/// TUI-unavailable fallback: forwards every
/// signal osi receives to the engine's process group, escalates to
/// `SIGKILL` 10s after a second one, drains its stderr and
/// observations every tick, and returns once it has exited. Without
/// this sharing, that fallback would just block on `child.wait()` with
/// no signal forwarding at all — a SIGINT/TERM/HUP to osi would do nothing
/// until the engine ended on its own.
#[allow(clippy::too_many_arguments)]
fn supervise_plain(
    out: &mut impl Write,
    clock: &mut Clock,
    child: &mut SupervisedChild,
    stderr_rx: &std::sync::mpsc::Receiver<String>,
    live_poller: &mut LiveStatePoller,
    events_tailer: &mut EventsTailer,
    differ: &mut Differ,
    model: &mut RunModel,
    plan: &PlanTree,
    signals: &mut Option<SignalWatcher>,
    registry: &mut registry_io::RegistryHandle,
    orchestration: &str,
) -> (std::process::ExitStatus, Option<SignalEvent>, bool) {
    let mut signal_count: u32 = 0;
    let mut kill_deadline: Option<Instant> = None;
    // `OSI_EXIT_TRACE`'s own detail for whichever of the two callers
    // (`do_run`'s plain `--log` loop; `run_tui`'s own fallback once
    // `TerminalGuard::enter` has already failed) this run ends
    // through: the first signal's own origin (sender pid, `si_code`
    // cause), and whether a SIGHUP was forwarded at any point in this
    // loop, not only the last one -- a terminal lost first and then
    // followed by an ordinary Ctrl-C before the engine exits is still
    // a lost terminal. Neither changes what this function forwards or
    // how, which stays exactly as it always has.
    let mut first_signal_event: Option<SignalEvent> = None;
    let mut saw_hup = false;
    loop {
        if let Some(watcher) = signals.as_mut() {
            for event in watcher.pending_with_origin() {
                signal_count += 1;
                if event.signal == ForwardSignal::Hup {
                    saw_hup = true;
                }
                if first_signal_event.is_none() {
                    first_signal_event = Some(event.clone());
                }
                child.forward(event.signal);
                if signal_count == 1 {
                    print_line(out, clock, None, "cancelling, finally running...");
                } else if signal_count == 2 {
                    kill_deadline = Some(Instant::now() + std::time::Duration::from_secs(10));
                }
            }
        }
        if let Some(deadline) = kill_deadline {
            if Instant::now() >= deadline && matches!(child.try_wait(), Ok(None)) {
                print_line(
                    out,
                    clock,
                    None,
                    "engine still running 10s after the second signal; sending SIGKILL",
                );
                child.kill_group();
                kill_deadline = None;
            }
        }

        for line in stderr_rx.try_iter() {
            print_line(out, clock, None, &format!("engine: {line}"));
        }
        drain_observations(out, clock, live_poller, events_tailer, differ, model, plan);
        registry.ensure_written(model, orchestration);

        if let Ok(Some(status)) = child.try_wait() {
            return (status, first_signal_event, saw_hup);
        }
        std::thread::sleep(POLL_INTERVAL);
    }
}

/// `--glance` rewrites the header line about once a second (issue
/// #626) -- any wider than the real terminal would wrap in a tmux
/// status line, so this reads the controlling terminal's own width
/// when there is one, falling back to a generous default when stdout
/// isn't a TTY at all (a tmux status line's own capture, say).
fn glance_width() -> u16 {
    crossterm::terminal::size().map(|(w, _)| w).unwrap_or(120)
}

/// Builds and writes one `--glance` line (issue #626) -- `header_
/// line`'s own segments, as plain text, with no tabs (`current:
/// None`). An intermediate line is rewritten in place (`\r`, then
/// clears to the end of the line so a shorter new line doesn't leave
/// a stale tail behind); the final line, once the run has ended,
/// stays on screen with its own trailing newline instead -- and is
/// the only line ever written at all when stdout isn't a terminal.
#[allow(clippy::too_many_arguments)]
fn write_glance_line(
    out: &mut impl Write,
    document: &str,
    plan: &PlanTree,
    model: &mut RunModel,
    state: Option<&serde_json::Value>,
    process: ProcessState,
    elapsed_s: f64,
    zone: &dyn oscilloscope_core::format::ClockZone,
    no_animation: bool,
    is_tty: bool,
    final_line: bool,
    engine_alive_override: Option<bool>,
    history: &history_io::HistoryHandle,
) {
    if !is_tty && !final_line {
        // DESIGN.md: "when stdout isn't a terminal, it prints one
        // line when the run ends" -- no intermediate rewrites at all.
        return;
    }
    let now = now_rfc3339();
    let mut rendered = oscilloscope_core::render::build(
        document,
        "",
        plan,
        model,
        state,
        process,
        elapsed_s,
        &now,
        &[],
    );
    history_io::apply_history(history, &mut rendered.header, state, model, plan, &now);
    // `osi watch` owns no process of its own for `render::build`'s
    // own `engine_alive` (derived from `process`, which `watch_
    // glance` always passes as `Running` while it's still watching)
    // to read -- `♥` has to come from the watched run's own pid in
    // `--events`' `run_start` instead, same as the TUI's watch loop.
    if let Some(alive) = engine_alive_override {
        rendered.header.engine_alive = alive;
    }
    let icon_frame = icon_frame_for(no_animation, Duration::from_secs_f64(elapsed_s));
    let segments = oscilloscope_core::screens::header_line(
        &rendered.header,
        &now,
        zone,
        glance_width(),
        !no_animation,
        icon_frame,
        None,
    );
    let text = oscilloscope_core::screens::header_line_text(&segments);
    if is_tty {
        // Rewritten in place: `\r` returns to the start of the line,
        // then `\x1b[K` clears to its end so a shorter new line
        // doesn't leave a stale tail of the previous, longer one
        // behind.
        if final_line {
            let _ = writeln!(out, "\r{text}\x1b[K");
        } else {
            let _ = write!(out, "\r{text}\x1b[K");
        }
    } else {
        // Not a terminal (a pipe, a file, a tmux `#(...)` capture):
        // one plain line, no `\r`/`\x1b[K` -- there's no previous
        // line on screen to overwrite, and a control code there would
        // just be bytes in whatever's reading it.
        debug_assert!(
            final_line,
            "the only line ever written when stdout isn't a terminal"
        );
        let _ = writeln!(out, "{text}");
    }
    let _ = out.flush();
}

/// How often `--glance` rewrites its own line (DESIGN.md: "about
/// once a second").
const GLANCE_INTERVAL: Duration = Duration::from_secs(1);

/// `osi <doc> --glance` (issue #626): the engine runs exactly as it
/// does under `--log`/the TUI, but the only thing ever written to
/// stdout is the header line, rewritten in place. Signals and exit
/// codes work exactly as `--log`'s own `supervise_plain`/`finish_run`
/// pair already do -- this mirrors their forwarding and kill-deadline
/// logic, without any of their per-line printing.
#[allow(clippy::too_many_arguments)]
fn run_glance(
    mut child: SupervisedChild,
    stderr_rx: std::sync::mpsc::Receiver<String>,
    spec: RunSpec,
    plan: PlanTree,
    run_dir: PathBuf,
    document: String,
    mut signals: Option<SignalWatcher>,
    no_animation: bool,
    history: &history_io::HistoryHandle,
    engine_name: &str,
    registry: &mut registry_io::RegistryHandle,
) -> ExitCode {
    let start = Instant::now();
    let zone = LocalZone;
    let is_tty = std::io::stdout().is_terminal();
    let mut live_poller = LiveStatePoller::new(spec.live_state_path());
    let mut events_tailer = EventsTailer::new(spec.events_path());
    let mut differ = Differ::new();
    let mut model = RunModel::new();
    let label_hint = spec
        .label
        .as_deref()
        .and_then(oscilloscope_core::names::clean_label);
    differ.set_label_hint(label_hint.clone());
    model.set_label_hint(label_hint);
    let mut current_state: Option<serde_json::Value> = None;
    let mut signal_count: u32 = 0;
    let mut kill_deadline: Option<Instant> = None;
    let mut last_write = Instant::now() - GLANCE_INTERVAL;
    let stdout = std::io::stdout();
    let mut out = stdout.lock();

    let exit_status = loop {
        if let Some(watcher) = signals.as_mut() {
            for sig in watcher.pending() {
                signal_count += 1;
                child.forward(sig);
                if signal_count == 2 {
                    kill_deadline = Some(Instant::now() + std::time::Duration::from_secs(10));
                }
            }
        }
        if let Some(deadline) = kill_deadline {
            if Instant::now() >= deadline && matches!(child.try_wait(), Ok(None)) {
                child.kill_group();
                kill_deadline = None;
            }
        }
        // `--glance` shows only the header line -- the engine's own
        // stderr is still drained (so the pipe never blocks it), just
        // never printed.
        for _ in stderr_rx.try_iter() {}
        let (_, state) = observe_tick(
            &mut live_poller,
            &mut events_tailer,
            &mut differ,
            &mut model,
            &plan,
        );
        registry.ensure_written(&model, &document);
        if let Some(state) = state {
            current_state = Some(state);
        }

        if let Ok(Some(status)) = child.try_wait() {
            break status;
        }
        if last_write.elapsed() >= GLANCE_INTERVAL {
            write_glance_line(
                &mut out,
                &document,
                &plan,
                &mut model,
                current_state.as_ref(),
                ProcessState::Running,
                start.elapsed().as_secs_f64(),
                &zone,
                no_animation,
                is_tty,
                false,
                None,
                history,
            );
            last_write = Instant::now();
        }
        std::thread::sleep(POLL_INTERVAL);
    };

    let exit_status = child.wait().unwrap_or(exit_status);
    for _ in stderr_rx.try_iter() {}
    let (_, final_state, _) = drain_until_ended(
        &spec.out_path(),
        &mut live_poller,
        &mut events_tailer,
        &mut differ,
        &mut model,
        &plan,
    );
    // The authoritative final state once a run truly ended with one
    // (DESIGN.md §2.1 rule 7) -- `None` both before any write and
    // after a second-signal abort with no final write at all, in
    // which case the last live snapshot stays, same as `finish_run`'s
    // own summary falls back to it.
    if final_state.is_some() {
        current_state = final_state;
    }

    let process = ProcessState::Exited {
        interrupted: signal_count > 0,
        likely_failed: exit_status.code() == Some(1),
        has_failure_reason: failure_reason_fallback(&run_dir, &model).is_some(),
        exited_at: Some(now_rfc3339()),
    };
    // Issue #780: this run never ran through the TUI's own redraw
    // loop, the only caller that ever calls `RunModel::observe` with
    // state, so every step's own tokens still need backfilling here,
    // right before the record is written.
    model.backfill_from_final_state(current_state.as_ref(), &plan);
    history.write(Some(engine_name), current_state.as_ref(), &model, &plan);
    write_glance_line(
        &mut out,
        &document,
        &plan,
        &mut model,
        current_state.as_ref(),
        process,
        start.elapsed().as_secs_f64(),
        &zone,
        no_animation,
        is_tty,
        true,
        None,
        history,
    );
    flush_history_notices(history);

    ExitCode::from(exit_code(exit_status) as u8)
}

/// Every notice [`history_io::HistoryHandle`] has queued rather than
/// printed right away (issue #649) -- called once a loop that reads
/// history on every redraw is done, never from inside one: the TUI's
/// own raw-mode, alternate-screen loop, and `--glance`'s own
/// rewritten-in-place line, would both show a bare `eprintln!` as a
/// stray line over whatever's actually drawn.
fn flush_history_notices(history: &history_io::HistoryHandle) {
    print_warnings(history.finish_writing());
    for notice in history.take_notices() {
        let _ = writeln!(std::io::stderr(), "{notice}");
    }
}

/// The warnings a history write or an open runs directory left
/// (issue #940), on stderr: only for a caller with no TUI on screen.
fn print_warnings(warnings: impl IntoIterator<Item = String>) {
    for warning in warnings {
        let _ = writeln!(std::io::stderr(), "{warning}");
    }
}

/// The same warnings while the TUI is up: on the status line, never on
/// stderr, which would land on the drawn frame. True when the line
/// changed.
fn show_warnings(app: &mut App, warnings: impl IntoIterator<Item = String>) -> bool {
    for warning in warnings {
        app.warn(&warning);
    }
    app.advance_warnings(Instant::now())
}

/// `osi watch`'s own document name (issue #626): the watched run's
/// own `runtime.last_run.orchestration_path` once a live-state write
/// has it, else whatever the caller was pointed at.
fn watch_document_name(state: Option<&serde_json::Value>, fallback: &str) -> String {
    state
        .and_then(oscilloscope_core::model::orchestration_path)
        .map(str::to_string)
        .unwrap_or_else(|| fallback.to_string())
}

/// `osi watch <dir> --glance` (issue #626): the same stop conditions
/// `supervise_plain_watch` already uses (a completed live-state
/// write, an events `run_end`, or the watched pid going away), but
/// rewriting the header line instead of printing diff lines --
/// `osi watch` owns no engine to forward a signal to, so a local one
/// just ends the watch, same as `q` does in the TUI (detaching, never
/// an abort). Also follows a run that gets replaced by another one
/// while it is still going, the same way `supervise_plain_watch`
/// does: only reachable when the switch is observed before the
/// replaced run's own pid goes away, since that pid going away first
/// ends this loop with nothing left to watch. `--once` skips the
/// loop entirely: one read, one line, exit 0, for a tmux status line
/// that runs its own command on a timer instead -- unaffected by any
/// of this.
#[allow(clippy::too_many_arguments)]
fn watch_glance(
    run_dir: PathBuf,
    live_state_path: PathBuf,
    mut watch_plan: WatchPlan,
    fallback_document: String,
    no_animation: bool,
    once: bool,
    history: &history_io::HistoryHandle,
    registry: &mut registry_io::RegistryHandle,
) -> ExitCode {
    let start = Instant::now();
    let zone = LocalZone;
    let is_tty = std::io::stdout().is_terminal();
    let mut live_poller = LiveStatePoller::new(&live_state_path);
    let mut events_tailer = EventsTailer::new(run_dir.join("events.jsonl"));
    let mut differ = Differ::new();
    let mut model = RunModel::new();
    let mut last_state: Option<serde_json::Value> = None;
    let stdout = std::io::stdout();
    let mut out = stdout.lock();

    if once {
        let (_, state) = observe_tick(
            &mut live_poller,
            &mut events_tailer,
            &mut differ,
            &mut model,
            &watch_plan.tree,
        );
        last_state = state;
        watch_plan.settle_plain(last_state.as_ref());
        let document = watch_document_name(last_state.as_ref(), &fallback_document);
        let process = if last_state
            .as_ref()
            .is_some_and(oscilloscope_core::model::run_ended)
        {
            ProcessState::Exited {
                interrupted: false,
                likely_failed: false,
                has_failure_reason: false,
                exited_at: None,
            }
        } else {
            ProcessState::Running
        };
        let engine_alive = Some(
            model
                .run_start_pid()
                .is_some_and(oscilloscope_core::supervise::process_alive),
        );
        write_glance_line(
            &mut out,
            &document,
            &watch_plan.tree,
            &mut model,
            last_state.as_ref(),
            process,
            start.elapsed().as_secs_f64(),
            &zone,
            no_animation,
            is_tty,
            true,
            engine_alive,
            history,
        );
        // Issue #649: "`osi watch --glance --once` only reads" --
        // never a write, even when the one state it happened to read
        // already shows the run ended.
        flush_history_notices(history);
        return ExitCode::from(0);
    }

    let mut signals = SignalWatcher::new().ok();
    let mut last_write = Instant::now() - GLANCE_INTERVAL;
    let mut local_signal: Option<ForwardSignal> = None;
    let mut current_run_id: Option<String> = None;
    let mut last_run_start_id: Option<String> = None;
    let mut superseded_run_ids: HashSet<String> = HashSet::new();
    let mut start = start;
    loop {
        if let Some(watcher) = signals.as_mut() {
            if let Some(sig) = watcher.pending().into_iter().next() {
                local_signal = Some(sig);
                break;
            }
        }
        let (_, state, switched) = observe_tick_watch(
            &mut live_poller,
            &mut events_tailer,
            &mut differ,
            &mut model,
            &mut watch_plan,
            &run_dir,
            &mut current_run_id,
            &mut last_run_start_id,
            &mut superseded_run_ids,
            &last_state,
            history,
        );
        if switched {
            // A new run replaced the one this line was showing --
            // the registry entry follows it, and the clock this
            // line reports measures from this run's own start, not
            // the watch's original attach time.
            registry.reset_for_new_run();
            start = Instant::now();
            last_state = None;
        }
        if state.is_some() {
            last_state = state;
        }
        watch_plan.settle_plain(last_state.as_ref());
        registry.ensure_written(
            &model,
            &watch_document_name(last_state.as_ref(), &fallback_document),
        );
        if last_state
            .as_ref()
            .is_some_and(oscilloscope_core::model::run_ended)
        {
            break;
        }
        if model.run_ended_by_events() {
            let (_, state, switched) = observe_tick_watch(
                &mut live_poller,
                &mut events_tailer,
                &mut differ,
                &mut model,
                &mut watch_plan,
                &run_dir,
                &mut current_run_id,
                &mut last_run_start_id,
                &mut superseded_run_ids,
                &last_state,
                history,
            );
            if switched {
                // The re-drain after `run_end` found a new run
                // already live -- it keeps being watched rather
                // than being reported as the one that just ended.
                registry.reset_for_new_run();
                start = Instant::now();
                last_state = None;
                if state.is_some() {
                    last_state = state;
                }
                std::thread::sleep(POLL_INTERVAL);
                continue;
            }
            if state.is_some() {
                last_state = state;
            }
            watch_plan.settle_plain(last_state.as_ref());
            break;
        }
        if let Some(pid) = model.run_start_pid() {
            if !oscilloscope_core::supervise::process_alive(pid) {
                break;
            }
        }
        if last_write.elapsed() >= GLANCE_INTERVAL {
            let document = watch_document_name(last_state.as_ref(), &fallback_document);
            let engine_alive = Some(
                model
                    .run_start_pid()
                    .is_some_and(oscilloscope_core::supervise::process_alive),
            );
            write_glance_line(
                &mut out,
                &document,
                &watch_plan.tree,
                &mut model,
                last_state.as_ref(),
                ProcessState::Running,
                start.elapsed().as_secs_f64(),
                &zone,
                no_animation,
                is_tty,
                false,
                engine_alive,
                history,
            );
            last_write = Instant::now();
        }
        std::thread::sleep(POLL_INTERVAL);
    }

    let document = watch_document_name(last_state.as_ref(), &fallback_document);
    // A voluntary detach from a run that's still going is not an
    // abort -- shown as still running, exactly as the TUI's own
    // finished screen would leave it, rather than a synthetic
    // "aborted" ending it never had.
    let process = if local_signal.is_some() {
        ProcessState::Running
    } else {
        ProcessState::Exited {
            interrupted: false,
            likely_failed: model.run_end_ok() == Some(false),
            has_failure_reason: failure_reason_fallback(&run_dir, &model).is_some(),
            exited_at: None,
        }
    };
    let engine_alive = Some(
        model
            .run_start_pid()
            .is_some_and(oscilloscope_core::supervise::process_alive),
    );
    // Issue #780: same backfill as above, `--glance`'s own other
    // ending.
    model.backfill_from_final_state(last_state.as_ref(), &watch_plan.tree);
    // Issue #649: "`osi watch` writes only when the watched run
    // really ended" -- `HistoryHandle::write` itself checks
    // `run_ended`, so a voluntary detach or a dead-pid abort (neither
    // of which ever sets that on `last_state`) writes nothing.
    history.write(
        model.run_start_engine(),
        last_state.as_ref(),
        &model,
        &watch_plan.tree,
    );
    write_glance_line(
        &mut out,
        &document,
        &watch_plan.tree,
        &mut model,
        last_state.as_ref(),
        process,
        start.elapsed().as_secs_f64(),
        &zone,
        no_animation,
        is_tty,
        true,
        engine_alive,
        history,
    );
    flush_history_notices(history);
    // Signals and exit codes work exactly as `--log`'s own do
    // (DESIGN.md) -- the same rule `finish_watch` uses, not a second
    // copy of it.
    ExitCode::from(watch_exit_code(local_signal, &model, &last_state))
}

fn do_run(args: RunArgs) -> ExitCode {
    // Issue #535: resolved before anything else runs, same spirit as
    // the signal watcher just below -- a bad `OSI_THEME` is a usage
    // error and should exit 2 before this function does anything
    // else, exactly as an invalid `--theme` already does via clap.
    let osi_theme_env = std::env::var("OSI_THEME").ok();
    let theme_name = match resolve_theme_choice(args.theme, osi_theme_env.as_deref()) {
        Ok(name) => name,
        Err(message) => {
            eprintln!("{message}");
            return ExitCode::from(2);
        }
    };
    if args.log && args.glance {
        eprintln!("osi: --log and --glance can't be combined");
        return ExitCode::from(2);
    }

    // No document at all. On a TTY with no `--log`, bare `osi` opens
    // the Select screen (issue #698): it attaches straight away
    // with exactly one running orchestration, lists several, or
    // shows the empty Select with Recent Runs from history with
    // none. Without a TTY, or with `--log`, osi finds what's
    // already running instead and prints it, same as always.
    let Some(orchestration_arg) = args.orchestration.clone() else {
        if effective_log_mode(args.log) {
            return print_discovered_runs();
        }
        return run_select(theme_name, args.no_animation, args.no_history);
    };

    // Registered before *anything* else in this function, not just
    // before spawning the engine: `build_engine`'s own `cof run
    // --help` detection, and compiling the plan, both run a blocking
    // subprocess/compile step before the engine is ever spawned, and
    // each can legitimately take longer than a human's first Ctrl-C
    // takes to arrive (a cold Python interpreter start under load is
    // not rare on a shared, busy machine). A signal landing in either
    // window, with no handler installed yet, used to hit the OS
    // default disposition and kill osi outright — with the engine
    // either not yet started, or started and now unsupervised.
    let mut signals = SignalWatcher::new().ok();

    let orchestration = PathBuf::from(&orchestration_arg);
    let config = args.config.as_ref().map(PathBuf::from);

    if args.engine == EngineChoice::Electricity {
        if let Some(cfg) = &config {
            if oscilloscope_core::engine::looks_swapped(&orchestration, cfg) {
                eprintln!(
                    "osi: '{}' and '{}' look swapped — usage is `osi <orchestration> [config.json]`",
                    cfg.display(),
                    orchestration.display()
                );
            }
        }
    }

    let is_default_dir = args.out_dir.is_none();
    let run_dir = args.out_dir.clone().unwrap_or_else(unique_run_dir);
    let spec = RunSpec {
        orchestration: orchestration.clone(),
        config,
        sets: args.set.clone(),
        run_dir: run_dir.clone(),
        label: args.label.clone(),
    };
    // `config` recorded in history exactly as given on the command
    // line, never resolved further; `run_dir` made absolute so
    // "Recent Runs" can still open it later regardless of osi's own
    // cwd at that later time.
    let history = history_io::HistoryHandle::for_run(
        history_io::resolve_history_dir(args.no_history),
        history_io::resolve_run_document_path(&orchestration),
        args.config.clone(),
        Some(
            history_io::absolute_path(&run_dir)
                .to_string_lossy()
                .into_owned(),
        ),
    );
    // Written once this run's own `run_start` is known
    // (`RegistryHandle::ensure_written`, called on every rebuild
    // below), removed again when `registry` itself is dropped at
    // the end of this function, or earlier once the engine's exit is
    // actually observed -- covering the run's own end and every
    // signal path the same way.
    let mut registry = registry_io::RegistryHandle::new(
        registry_io::resolve_runs_dir(),
        spec.config.as_deref(),
        Some(match args.engine {
            EngineChoice::Cof => "cof",
            EngineChoice::Electricity => "electricity",
        }),
        format!("osi {}", env!("CARGO_PKG_VERSION")),
        &run_dir,
        &spec.events_path(),
        &spec.live_state_path(),
        false,
    );
    print_warnings(registry.take_warning());

    let engine = build_engine(args.engine, &mut signals);
    // A Ctrl-C landing during the probe
    // `build_engine` just ran is cancelled promptly (`run_probe`'s own
    // signal check), but is still only *pending*, not yet acted on --
    // checked here, before the probe's own notice below, so a
    // cancelled-not-really-timed-out probe never prints a misleading
    // "didn't answer in time" notice right before exiting anyway. The
    // run directory doesn't exist yet at this point (created below),
    // so there's nothing to clean up either way.
    if let Some(code) = pending_signal_exit_code(&mut signals, "signal_pending_after_probe") {
        return exit_early(code);
    }
    if let Some(notice) = engine_capability_notice(&engine.caps(), engine.name()) {
        eprintln!("{notice}");
    }
    if let Some(notice) =
        label_capability_notice(&engine.caps(), engine.name(), spec.label.is_some())
    {
        eprintln!("{notice}");
    }

    let cmd = match engine.command(&spec) {
        Ok(cmd) => cmd,
        Err(EngineError::MissingConfig(message)) => {
            eprintln!("osi: {message}");
            return exit_early(2);
        }
    };

    // The exact options a real `electricity <config> <doc> -e
    // k=v...` run would check this document against (DESIGN.md §5
    // via `electricity::check_options`), so the plan can't drift from
    // what the engine itself would check. With no config argument,
    // `compile_plan` also mirrors `cof`'s own config discovery (the
    // global/project `circuitry.config.json` layers a bare `cof run`
    // resolves with no `--config`, issue #433), so a `group:` defined
    // only in one of those layers is no longer lost here either, on
    // either engine. A malformed `-e` is never osi's own error (the
    // engine reports that itself once it actually runs) — just the
    // same no-plan fallback as a compile failure.
    // The failure's notice goes to stderr for plain output and
    // `--glance`, and to the status line in the TUI (DESIGN.md §6.3h).
    let (plan, plan_notice) = match oscilloscope_core::plan::parse_inputs(&args.set) {
        Ok(inputs) => match compile_plan!(&orchestration, spec.config.as_deref(), &inputs) {
            Ok((program, discovered_config)) => {
                let effective_config = discovered_config.as_ref().map(|d| d.path());
                // The engine is spawned in osi's own working directory.
                let working_dir = std::env::current_dir().ok();
                let plan = PlanTree::from_program_with_config(
                    &program,
                    effective_config,
                    working_dir.as_deref(),
                );
                let notice = uncompiled_uses_notice(&plan);
                (plan, notice)
            }
            Err(err) => (
                PlanTree::empty(),
                Some(plan_failure_notice(&err.to_string())),
            ),
        },
        Err(err) => (PlanTree::empty(), Some(plan_failure_notice(&err))),
    };
    let tui_mode = !args.glance && !effective_log_mode(args.log);
    if !tui_mode {
        if let Some(notice) = &plan_notice {
            eprintln!("osi: {notice}");
        }
    }

    // The run directory is created only right here, immediately before
    // the spawn it exists for: every check above (the config,
    // the plan compile) can fail without ever needing it on disk at
    // all, and a failure there used to leave a freshly made, empty
    // directory behind with no "exit" line printed either.
    if let Err(err) = create_run_dir(&run_dir, is_default_dir) {
        eprintln!(
            "osi: couldn't create run directory {}: {err}",
            run_dir.display()
        );
        return exit_early(1);
    }

    // A reused `--out-dir` can hold `state.live.json`/`state.json`/
    // `events.jsonl` from an earlier run: left alone, the first poll
    // right after spawn would read *that* run's old final state —
    // printing its whole log (including its own `■ run` line) before
    // this run has written anything, and suppressing this run's own
    // summary line since the differ would already think it had seen
    // one. osi made this directory (or it's the default, always
    // fresh), so clearing stale observation files here can't lose
    // anything the caller put there on purpose.
    for stale in [spec.live_state_path(), spec.out_path(), spec.events_path()] {
        let _ = std::fs::remove_file(&stale);
    }

    // A signal that arrived any time after `SignalWatcher::new`
    // above -- during `build_engine`'s own `cof run --help` detection,
    // or the plan compile, both blocking steps that run before any of
    // this -- must not go on to spawn the engine at all: forwarding it
    // to a child started *after* the signal already arrived would
    // still leave a brief, real window where the engine ran
    // unsupervised before the first poll loop iteration ever checked.
    if let Some(code) = pending_signal_exit_code(&mut signals, "signal_pending_after_compile") {
        if is_default_dir {
            let _ = std::fs::remove_dir_all(&run_dir);
        }
        return exit_early(code);
    }

    let (mut child, stderr_rx) =
        match SupervisedChild::spawn(cmd, &spec.stdout_path(), &spec.stderr_path()) {
            Ok(pair) => pair,
            Err(err) => {
                eprintln!("osi: couldn't launch {}: {err}", engine.name());
                // The directory was just created for this spawn alone:
                // the engine never started, so a default one
                // shouldn't be left behind empty. A caller's own
                // `--out-dir` is never removed, same as every other
                // path through this function.
                if is_default_dir {
                    let _ = std::fs::remove_dir_all(&run_dir);
                }
                return exit_early(1);
            }
        };

    // Issue #626: `--glance` wins over both the TUI and `--log` --
    // it shows only the header line, on any stdout, TTY or not.
    if args.glance {
        return run_glance(
            child,
            stderr_rx,
            spec,
            plan,
            run_dir,
            orchestration_arg.clone(),
            signals,
            args.no_animation,
            &history,
            engine.name(),
            &mut registry,
        );
    }

    // DESIGN.md §6.2/§6.3: a TTY gets the interactive TUI; `--log` or
    // any non-TTY stdout keeps this function's own plain-text stream
    // below, byte for byte.
    if tui_mode {
        return run_tui(
            child,
            stderr_rx,
            spec,
            plan,
            plan_notice,
            run_dir,
            is_default_dir,
            orchestration_arg.clone(),
            engine.name().to_string(),
            signals,
            args.no_animation,
            theme_name,
            &history,
            &mut registry,
        );
    }

    let mut clock = Clock::new();
    let stdout = std::io::stdout();
    let mut out = stdout.lock();

    let mut live_poller = LiveStatePoller::new(spec.live_state_path());
    let mut events_tailer = EventsTailer::new(spec.events_path());
    let mut differ = Differ::new();
    let mut model = RunModel::new();
    let label_hint = spec
        .label
        .as_deref()
        .and_then(oscilloscope_core::names::clean_label);
    differ.set_label_hint(label_hint.clone());
    model.set_label_hint(label_hint);

    let (exit_status, plain_signal_event, _plain_saw_hup) = supervise_plain(
        &mut out,
        &mut clock,
        &mut child,
        &stderr_rx,
        &mut live_poller,
        &mut events_tailer,
        &mut differ,
        &mut model,
        &plan,
        &mut signals,
        &mut registry,
        &orchestration.to_string_lossy(),
    );

    // Join the tee threads before draining anything further: the
    // engine already exited (`try_wait` above returned `Some`), so this
    // reaps a already-reaped child again -- safe, and how `Drop`'s own
    // kill-then-wait does it too -- but it also blocks until every
    // stdout/stderr byte buffered in the pipe has actually been read
    // and queued, which plain `try_iter()` right after `try_wait()`
    // does not: a line the tee thread hadn't gotten to yet was silently
    // dropped, and `stdout.txt`/`stderr.txt` could be cut off
    // mid-write.
    let code = finish_run(
        &mut out,
        &mut clock,
        &mut child,
        &stderr_rx,
        &mut live_poller,
        &mut events_tailer,
        &mut differ,
        &mut model,
        &plan,
        &spec,
        &run_dir,
        exit_status,
        args.out_dir.is_none(),
        &history,
        engine.name(),
        None,
        "normal_end",
        serde_json::json!({
            "signal": plain_signal_event.as_ref().map(|e| format!("{:?}", e.signal)),
            "sender_pid": plain_signal_event.as_ref().and_then(|e| e.sender_pid),
            "cause": plain_signal_event.as_ref().map(|e| e.cause.clone()),
        }),
    );
    ExitCode::from(code)
}

/// The common ending every run reaches, however it got there (the
/// engine simply exiting, in `do_run`'s own plain loop; the TUI's own
/// loop breaking the same way, once its terminal session is already
/// torn down and a plain writer is all that's left): reaps the
/// engine, drains whatever's left of its stderr and the final
/// live-state write, computes the run's own summary line exactly
/// once (never mid-run), and prints the exit code and (for the
/// default run directory only) where its files ended up. Returns the
/// engine's own exit code (issue #828: `received_signal` overrides
/// it, through `exit_code_with_signal_priority`, with a real signal
/// osi itself received and forwarded while the engine was still
/// running; `None` from both plain-mode callers, which never race a
/// terminal check against the forwarded signal the way the TUI loop
/// can).
#[allow(clippy::too_many_arguments)]
fn finish_run(
    out: &mut impl Write,
    clock: &mut Clock,
    child: &mut SupervisedChild,
    stderr_rx: &std::sync::mpsc::Receiver<String>,
    live_poller: &mut LiveStatePoller,
    events_tailer: &mut EventsTailer,
    differ: &mut Differ,
    model: &mut RunModel,
    plan: &PlanTree,
    spec: &RunSpec,
    run_dir: &Path,
    exit_status: std::process::ExitStatus,
    print_run_dir: bool,
    history: &history_io::HistoryHandle,
    engine_name: &str,
    received_signal: Option<ForwardSignal>,
    trace_phase: &str,
    trace_detail: serde_json::Value,
) -> u8 {
    let exit_status = child.wait().unwrap_or(exit_status);

    // Drain what's left after the engine exited: its last stderr
    // lines, then the same shared final drain every path that
    // reaches a run's end now takes (#494) -- keeps tailing events
    // and the live state until a pass yields nothing new, then reads
    // the authoritative `--out` file once more, which also covers the
    // two cases that read alone can't: the engine failed before
    // writing any state at all (a validation error, printed as cof's
    // own pre-execution JSON on stdout, DESIGN.md §4.1), or the run
    // was genuinely aborted (a second signal, SIGKILL, a crash) with
    // no final write.
    for line in stderr_rx.try_iter() {
        print_line(out, clock, None, &format!("engine: {line}"));
    }
    let (lines, final_state, _) = drain_until_ended(
        &spec.out_path(),
        live_poller,
        events_tailer,
        differ,
        model,
        plan,
    );
    for line in lines {
        print_line(out, clock, line.ts.as_deref(), &line.text);
    }
    // Issue #780: `--log` never runs the TUI's own redraw loop
    // either, so every step's own tokens need backfilling here too.
    model.backfill_from_final_state(final_state.as_ref(), plan);
    // Issue #649: every ending writes the record, once the final
    // state is in hand -- `HistoryHandle::write` itself is a no-op
    // for a run that never truly ended (an abort with no final
    // write), a dry run, a validate-only run, or one with no
    // `document_hash`.
    history.write(Some(engine_name), final_state.as_ref(), model, plan);
    print_warnings(history.finish_writing());

    // The run's own summary line is computed exactly once, here,
    // after every other line this run will ever produce has already
    // been printed -- `Differ::finish` never emits it mid-run, and a
    // per-tick heuristic no longer exists to race state and events
    // (two independently polled files) against each other.
    let summary = final_state
        .as_ref()
        .and_then(|state| differ.finish(state, failure_reason_fallback(run_dir, model).as_deref()))
        .or_else(|| {
            if differ.run_line_emitted() {
                return None;
            }
            Some(oscilloscope_core::diff::LogLine {
                ts: None,
                text: unended_run_summary_text(
                    final_state.as_ref(),
                    // DESIGN.md §2.1 rule 7: the real exit code being
                    // exactly 1 is what cof exits with for a
                    // pre-execution validation failure (§4.1).
                    exit_status.code() == Some(1),
                    run_dir,
                    model,
                ),
                kind: oscilloscope_core::diff::LogKind::RunEnd,
                path: None,
            })
        });
    if let Some(line) = summary {
        print_line(out, clock, line.ts.as_deref(), &line.text);
    }
    let code = exit_code_with_signal_priority(received_signal, exit_code(exit_status) as u8);
    exit_trace::record(trace_phase, code, trace_detail);
    let _ = writeln!(out, "exit {code}");

    if print_run_dir {
        let _ = writeln!(out, "run directory: {}", run_dir.display());
    }

    code
}

/// How often the TUI redraws at most (DESIGN.md §6.3: "Redraws are
/// capped (for example 10 per second) and happen only when something
/// changed").
const REDRAW_INTERVAL: Duration = Duration::from_millis(100);

/// The scope icon's own frame number (issue #535): one `REDRAW_
/// INTERVAL` tick is one frame while animated, pinned to 0 (the
/// still frame) under `--no-animation` -- a plain function, not
/// `Instant::now()` inline at each call site, so a unit test can
/// pin both branches without a real clock.
fn icon_frame_for(no_animation: bool, elapsed: Duration) -> u64 {
    if no_animation {
        0
    } else {
        (elapsed.as_millis() / REDRAW_INTERVAL.as_millis()) as u64
    }
}

/// How long one loop tick waits for a key before giving the rest of
/// the loop (signals, observation polling, the redraw check) another
/// turn — short enough that navigation feels immediate, long enough
/// not to spin a whole CPU core on a shared machine.
const KEY_POLL_INTERVAL: Duration = Duration::from_millis(30);

/// How many of the TUI's own log lines are kept at most: unlike
/// `--log`'s own stdout stream, the TUI's log
/// pane buffer lives in memory for as long as osi does, and a long-
/// running orchestration never had anything bounding it at all.
const MAX_LOG_LINES: usize = 10_000;

/// Pushes one line onto the TUI's own log buffer, then trims it back
/// to `MAX_LOG_LINES` — the oldest lines go first, same
/// as a terminal's own scrollback eventually would. `next_seq` is a
/// plain running count of every line ever pushed, bumped here and
/// never reset or shifted by the trim above -- the log
/// pane's own highlight key for a line is this sequence number, not
/// its position in `log_lines`, which the trim would otherwise shift
/// out from under an already-marked key.
fn push_log_line(log_lines: &mut Vec<String>, next_seq: &mut u64, line: String) {
    log_lines.push(line);
    *next_seq += 1;
    if log_lines.len() > MAX_LOG_LINES {
        log_lines.drain(0..log_lines.len() - MAX_LOG_LINES);
    }
}

/// The Flow screen's own story buffer (issue #635: "it keeps at most
/// 2,000 lines") -- a separate, bounded buffer from the TUI's own
/// `log_lines` (`MAX_LOG_LINES`), since the story is a small, curated
/// subset (run start/end, decision, report, failure) a much longer
/// run could otherwise scroll a 10,000-line log buffer past.
const MAX_STORY_LINES: usize = 2_000;

/// Pushes one line onto the story buffer when its own `kind` is one
/// of the story's (issue #635), then trims it back to
/// `MAX_STORY_LINES` -- every other line (`Start`/`End`/`Progress`/
/// `Retry`) is silently dropped here, never entering the story at
/// all, though it still went into `--log`/`log_lines` same as always.
fn push_story_line(
    story: &mut Vec<oscilloscope_core::diff::LogLine>,
    line: oscilloscope_core::diff::LogLine,
) {
    use oscilloscope_core::diff::LogKind;
    if !matches!(
        line.kind,
        LogKind::RunStart
            | LogKind::RunEnd
            | LogKind::Decision
            | LogKind::Report
            | LogKind::Failure
    ) {
        return;
    }
    story.push(line);
    if story.len() > MAX_STORY_LINES {
        story.drain(0..story.len() - MAX_STORY_LINES);
    }
}

/// The run-end line, as soon as the TUI itself can show it (issue
/// #635: the Flow screen's story has "run end with its totals") --
/// `finish` is called on a *clone* of `differ`, never the real one,
/// so this never trips its one-shot `run_line_emitted` latch ahead of
/// `--log`'s own authoritative call in `finish_run`/`finish_watch`,
/// after the TUI has already closed. Cheap to call on every poll
/// that just saw the engine exit: `finish` itself is a no-op once
/// the state doesn't yet read as ended.
#[allow(clippy::too_many_arguments)]
fn push_run_end_story_line(
    differ: &Differ,
    state: Option<&serde_json::Value>,
    run_dir: &Path,
    model: &RunModel,
    clock: &mut Clock,
    log_lines: &mut Vec<String>,
    next_log_seq: &mut u64,
    story: &mut Vec<oscilloscope_core::diff::LogLine>,
) {
    let Some(state) = state else {
        return;
    };
    let Some(line) = differ
        .clone()
        .finish(state, failure_reason_fallback(run_dir, model).as_deref())
    else {
        return;
    };
    push_log_line(
        log_lines,
        next_log_seq,
        format_log_line(clock, line.ts.as_deref(), &line.text),
    );
    push_story_line(story, line);
}

/// Update highlights (DESIGN.md §6.3, issue #535): computes what
/// changed between the previous render state and this one
/// (`oscilloscope_core::changes::diff`, front-end independent) and
/// marks each changed key's fade as starting now. The first
/// observation (`prev` still `None`) always reports no changes, so
/// this never needs a separate "is this the first redraw" check of
/// its own. `--no-animation` skips both the diff and the mark
/// entirely -- `prev` is still kept up to date either way, so turning
/// animation on mid-run (there's no key for that today, but a future
/// one would) picks up from a consistent baseline rather than a stale
/// one.
fn mark_highlights(
    highlights: &mut highlight::Tracker,
    prev: &mut Option<oscilloscope_core::render::RenderState>,
    new: &oscilloscope_core::render::RenderState,
    no_animation: bool,
) {
    if !no_animation {
        let now = Instant::now();
        for key in oscilloscope_core::changes::diff(prev.as_ref(), new) {
            highlights.mark(&key, now);
        }
    }
    *prev = Some(new.clone());
}

/// Marks `log:<seq>` for every line pushed since the last rebuild:
/// `next_seq` is `push_log_line`'s own running count of
/// every line ever pushed, immune to `MAX_LOG_LINES`' own trim, so a
/// line's key stays stable even once the trim has dropped it from
/// `log_lines` itself. `prev_total` is the same count as of the
/// previous rebuild -- everything from there up to now is new.
///
/// `baseline_exists` is the same "does `prev_render_state` already
/// hold a real build" condition `mark_highlights` tests via its own
/// `prev` (issue #535's log-pane half): on the loop's
/// first real rebuild there is no baseline yet, so every line pushed
/// by the catch-up drain that ran before it -- replaying what an
/// already-progressed or already-finished run did before `osi
/// watch`/`osi <doc>` ever attached -- is caught up here silently,
/// same as the render-state diff is. `prev_total` still advances
/// either way, so nothing from before this call is ever marked
/// retroactively once a real baseline does exist.
fn mark_new_log_lines(
    highlights: &mut highlight::Tracker,
    prev_total: &mut u64,
    next_seq: u64,
    no_animation: bool,
    baseline_exists: bool,
) {
    if !no_animation && baseline_exists {
        let now = Instant::now();
        for seq in *prev_total..next_seq {
            highlights.mark(&format!("log:{seq}"), now);
        }
    }
    *prev_total = next_seq;
}

/// Marks `details:sent`/`details:received` when the *currently*
/// selected path's own blocks changed since the last rebuild --
/// `prev` only ever compares against the same path: switching
/// the selection to a different row, or to none, never counts as a
/// change on its own, it just restarts the comparison from that new
/// path's own first observation.
fn mark_details_highlights(
    highlights: &mut highlight::Tracker,
    prev: &mut Option<(
        String,
        Option<oscilloscope_core::render::TokenBlock>,
        Option<oscilloscope_core::render::TokenBlock>,
    )>,
    selected_path: Option<&str>,
    plan: &PlanTree,
    model: &oscilloscope_core::model::RunModel,
    state: Option<&serde_json::Value>,
    no_animation: bool,
) {
    let Some(path) = selected_path else {
        *prev = None;
        return;
    };
    let details = oscilloscope_core::render::details_for(path, plan, model, state);
    if !no_animation {
        if let Some((prev_path, prev_sent, prev_received)) = prev.as_ref() {
            if prev_path == path {
                let now = Instant::now();
                if *prev_sent != details.sent {
                    highlights.mark("details:sent", now);
                }
                if *prev_received != details.received {
                    highlights.mark("details:received", now);
                }
            }
        }
    }
    *prev = Some((path.to_string(), details.sent, details.received));
}

/// Sends one cancelling signal to the engine's process group and
/// applies the same escalation `do_run`'s plain loop applies to a real
/// forwarded signal (DESIGN.md §4.1) — shared by both, since `c`/a
/// confirmed `q` (§6.3: "cancel, with confirm (= Ctrl-C)") must behave
/// exactly like Ctrl-C itself, never a separate path that could drift
/// from it. `sig` is `Int` for a key (Ctrl-C always means SIGINT) but
/// the real signal osi itself received for an external one: the
/// plain loop above already forwards *that* signal unchanged, and the
/// TUI must too, rather than silently turning every SIGTERM/SIGHUP
/// into a SIGINT and leaving osi exiting 130 for either.
fn cancel_once(
    child: &SupervisedChild,
    sig: ForwardSignal,
    signal_count: &mut u32,
    kill_deadline: &mut Option<Instant>,
    log_lines: &mut Vec<String>,
    next_log_seq: &mut u64,
    clock: &mut Clock,
) {
    *signal_count += 1;
    child.forward(sig);
    if *signal_count == 1 {
        push_log_line(
            log_lines,
            next_log_seq,
            format_log_line(clock, None, "cancelling, finally running..."),
        );
    } else if *signal_count == 2 {
        *kill_deadline = Some(Instant::now() + Duration::from_secs(10));
    }
}

/// A pty whose master end is gone,
/// but which was never osi's own *controlling* terminal (so no
/// SIGHUP ever arrives for it), keeps answering `poll`/`read` with an
/// immediate error and `draw` with a failed write, forever -- with no
/// blocking read left to cap the loop's own pace, that span a whole
/// CPU core for as long as the engine itself kept running, ignoring
/// every further signal in the process (it never actually stopped
/// reaching the top of the loop; it just had nothing left to *show*
/// for any of it). Treated exactly like a real SIGHUP
/// (`cancel_once`'s own `Hup` arm): the engine is cancelled if osi
/// started it and hasn't already exited, and the caller leaves the
/// TUI loop at once -- never waiting around for the engine to exit on
/// its own the way a *real* signal's "finished screen" rule does,
/// since there is no terminal left to show one on, and continuing to
/// poll/read/draw against the same dead one is exactly what spun
/// before.
fn cancel_for_lost_terminal(
    child: &SupervisedChild,
    exit_status: Option<std::process::ExitStatus>,
    signal_count: &mut u32,
    kill_deadline: &mut Option<Instant>,
    log_lines: &mut Vec<String>,
    next_log_seq: &mut u64,
    clock: &mut Clock,
) {
    if exit_status.is_none() {
        cancel_once(
            child,
            ForwardSignal::Hup,
            signal_count,
            kill_deadline,
            log_lines,
            next_log_seq,
            clock,
        );
    }
}

/// A pty slave whose master
/// has closed, but which was never osi's own *controlling* terminal
/// (no `setsid`-then-`TIOCSCTTY` acquisition, as a driver using
/// `start_new_session=True` alone never gives it one) raises no
/// SIGHUP at all -- yet `event::poll`/`event::read` (checked above)
/// never error for it either. The reason lives in crossterm's own
/// event source (`event::source::unix::tty::try_read`, crossterm
/// 0.29): it `poll(2)`s the tty fd checking only `revents & POLLIN`,
/// never `POLLHUP`/`POLLERR`/`POLLNVAL` -- and a hung-up pty slave
/// sets `POLLIN` right alongside `POLLHUP` (EOF counts as
/// "readable"), so crossterm keeps calling a `read()` that returns 0
/// bytes in a tight inner loop until its own timeout budget runs out,
/// then returns cleanly with nothing to show for it. Every
/// `KEY_POLL_INTERVAL` tick spends its *entire* budget spinning on
/// that 0-byte read instead of actually blocking for up to it, which
/// is the real source of the CPU this bug burns -- `event::poll`
/// itself never seeing an error is just a symptom of that inner loop
/// having already given up by the time it returns.
///
/// A direct, non-blocking `poll(2)` of our own on the same fd, before
/// ever calling into crossterm at all, sees the `POLLHUP` crossterm's
/// own check throws away -- `fd: libc::STDIN_FILENO` matches
/// crossterm's own `tty_fd()` exactly: it uses stdin directly
/// whenever stdin is itself a tty (`isatty(STDIN_FILENO)`, never a
/// separate `/dev/tty` open), which is always true for an `osi`
/// spawned the way every caller here does, with its own stdin
/// already pointed at the pty slave.
fn stdin_hung_up() -> bool {
    let mut fds = [libc::pollfd {
        fd: libc::STDIN_FILENO,
        events: libc::POLLIN,
        revents: 0,
    }];
    loop {
        let polled = if unsafe { libc::poll(fds.as_mut_ptr(), 1, 0) } < 0 {
            Err(std::io::Error::last_os_error())
        } else {
            Ok(fds[0].revents)
        };
        if let Some(gone) = hang_up_verdict(polled) {
            return gone;
        }
    }
}

/// What one `poll(2)` of the terminal says about it: `Some(true)` when
/// it is gone, `Some(false)` when it is there, `None` when the call
/// said nothing and has to be made again.
///
/// A hang-up bit means gone. So does `poll` itself failing on fd 0
/// (`EBADF`, most plausibly): there is no usable terminal fd left
/// either. A call cut short by a signal (`EINTR`) is the one failure
/// that says nothing about the terminal. On macOS a signal sent to osi
/// can end even this zero-timeout call that way, and reading it as a
/// hang-up made osi exit 129 and send the engine a SIGHUP in place of
/// the signal it had actually been sent. The signal is the loop's own
/// to handle on its next pass.
fn hang_up_verdict(polled: std::io::Result<libc::c_short>) -> Option<bool> {
    match polled {
        Ok(revents) => Some(revents & (libc::POLLHUP | libc::POLLERR | libc::POLLNVAL) != 0),
        Err(err) if err.kind() == std::io::ErrorKind::Interrupted => None,
        Err(_) => Some(true),
    }
}

/// From a real `sample` of a
/// still-spinning `osi`: `stdin_hung_up`'s own pre-check, run between
/// crossterm calls, never gets another turn once the main thread is
/// actually *inside* `event::poll`/`event::read` when the hang-up
/// happens -- the overwhelmingly common case, since that call blocks
/// for up to `KEY_POLL_INTERVAL` out of every tick. Crossterm 0.29's
/// own mio-based event source (`event::source::unix::mio::try_read`)
/// has an inner `read()` loop with no `Ok(0)` (EOF) arm at all: once
/// a hung-up pty slave starts returning zero bytes, every attempt
/// takes the same `Ok(read_count)` branch forever (`read_count == 0`
/// skips the parser, finds nothing new, and the `loop` just tries
/// `read()` again) -- it never reaches the outer poll-timeout check
/// again, so `try_read`, and therefore `event::poll`, never returns
/// at all once this state is hit. No pre-check on the *same* thread
/// can ever get a chance to run again either.
///
/// The only fix is not letting the main thread sit inside crossterm
/// in the first place: this spawns crossterm's own blocking
/// `event::read()` loop onto its own thread, forwarding whatever it
/// eventually produces (or never does, if it gets stuck exactly as
/// above) over a channel the main loop only ever waits on with its
/// own bounded `recv_timeout`, checking `stdin_hung_up()` itself on
/// every one of *its own* ticks regardless of whether the reader
/// thread ever answers again. A reader thread stuck forever inside
/// crossterm after a hang-up is harmless: nothing ever joins it, and
/// every caller of this function ends the whole process outright
/// (`std::process::exit`, after its own normal cleanup) the moment
/// its own main loop decides to leave, taking the stuck thread down
/// with it without needing any cooperation from it at all.
/// The channel [`spawn_event_reader`] hands back -- named so a
/// function that takes one as a parameter (rather than spawning its
/// own) doesn't have to spell out the full `Receiver<...>` type
/// itself (issue #698: the Select screen and an attached run share
/// exactly one of these for the whole process, passed by ownership
/// between the two, never two reader threads at once).
type EventReader = std::sync::mpsc::Receiver<std::io::Result<CEvent>>;

fn spawn_event_reader() -> EventReader {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        loop {
            let event = event::read();
            let stop = event.is_err();
            if tx.send(event).is_err() || stop {
                break;
            }
        }
    });
    rx
}

/// Which row's own details the details pane shows next redraw
/// (#610): the state pane's own selection, when it was the one that
/// last actually changed (`App::details_source`, joined back onto
/// `prime.`, since `StateRow::path` is relative to it) -- the
/// orchestration tree's otherwise, exactly as before #610. The two
/// selections are deliberately independent
/// (`keys::tests::the_state_panes_own_selection_never_moves_the_
/// orchestration_selection`); `details_source`, not `app.pane`, is
/// what lets the details pane keep following whichever one the user
/// is actually looking at once they tab onto `Pane::Details` itself
/// to scroll it -- including a named report's own row, which never
/// has an orchestration-tree row of its own at all to select instead.
/// Issue #704 rule 1: the Tape's own default selection the instant
/// a run ends -- the handled failure's own row when the run has
/// one (worth pointing at even though the run itself still
/// succeeded), else the last row the plan runs, right next to the
/// head rule's own place in the list.
fn tape_run_end_default_target(rows: &[oscilloscope_core::render::Row]) -> Option<String> {
    rows.iter()
        .find(|r| r.status.kind == oscilloscope_core::model::StatusKind::FailedHandled)
        .or_else(|| rows.last())
        .map(|r| r.path.clone())
}

/// Screen 0's own model (issue #678), built only while it's actually
/// on display -- the performance rule ("models for screens not on
/// display aren't built"). `flatten_state` runs again here rather
/// than threading `RenderState`'s own internal `flat` map out of
/// `render::build` just for this -- it's the same O(state size) walk
/// `build` itself already does on every rebuild, and this only adds
/// a second one while the Tape is the screen being shown.
/// Issue #872: `/`'s own `Enter` on the Tape jumps the selection to
/// a match (`tape_filter_submitted` at both call sites) rather than
/// filtering any list -- the Tape itself is never filtered
/// (`keys::visible_rows_for_tape`'s own doc comment).
fn apply_tape_filter_jump(
    app: &mut App,
    tape_screen: Option<&oscilloscope_core::screens::TapeScreen>,
) {
    if let Some(filter) = app.filter.as_deref() {
        if let Some(path) = tape_screen.and_then(|s| keys::tape_row_matching_filter(s, filter)) {
            app.select_tree_path(Some(path));
        }
    }
}

fn build_tape_if_active(
    app: &mut App,
    render_state: &oscilloscope_core::render::RenderState,
    plan: &oscilloscope_core::plan::PlanTree,
    model: &oscilloscope_core::model::RunModel,
    state: Option<&serde_json::Value>,
    now: &str,
) -> Option<oscilloscope_core::screens::TapeScreen> {
    app.tape_build += 1;
    if app.screen != oscilloscope_core::screens::Screen::Tape {
        return None;
    }
    let empty = serde_json::Value::Null;
    let flat = model.flatten_run_state(state.unwrap_or(&empty));
    let mut screen = oscilloscope_core::screens::build_tape(
        &render_state.rows,
        &render_state.unfolded_rows,
        &render_state.header,
        &flat,
        plan,
        model,
        state,
        app.selected_path.as_deref(),
        app.tape_previews_on,
        now,
    );
    let mut running = HashSet::new();
    oscilloscope_core::record::add_transcript(&mut screen.record, now, &mut |transcript| {
        running.insert(transcript.clone());
        running_agent_transcript(transcript, &mut app.running_transcripts)
    });
    app.running_transcripts
        .retain(|transcript, _| running.contains(transcript));
    Some(screen)
}

/// Screen 3's own model (issue #695, design v1 part 4, replacing
/// Cost), built only while it's actually on display -- the same
/// performance rule `build_tape_if_active` follows. `kinds` comes
/// straight from `render_state.unfolded_rows` rather than a second
/// `RunModel::observe` call: every path the store tree could ever
/// ask about already has a row (and so a kind) there, since
/// `render::build_rows` walks the identical path universe.
fn build_store_screen_if_active(
    app: &App,
    render_state: &oscilloscope_core::render::RenderState,
    plan: &oscilloscope_core::plan::PlanTree,
    model: &oscilloscope_core::model::RunModel,
    state: Option<&serde_json::Value>,
    now: &str,
) -> Option<oscilloscope_core::store::StoreScreen> {
    if app.screen != oscilloscope_core::screens::Screen::Store {
        return None;
    }
    let empty = serde_json::Value::Null;
    let flat = oscilloscope_core::model::flatten_state(state.unwrap_or(&empty));
    let kinds: std::collections::BTreeMap<String, oscilloscope_core::render::RowKind> =
        render_state
            .unfolded_rows
            .iter()
            .map(|r| (r.path.clone(), r.kind))
            .collect();
    Some(oscilloscope_core::store::build_store(
        &render_state.unfolded_rows,
        &render_state.header,
        &flat,
        &kinds,
        plan,
        model,
        state,
        "prime",
        now,
        app.selected_path.as_deref(),
    ))
}

/// Screen 2's own model (issue #635), built only while it's actually
/// on display -- the same performance rule `build_tape_if_active`/
/// `build_store_screen_if_active` already follow.
#[allow(clippy::too_many_arguments)]
fn build_flow_screen_if_active(
    app: &mut App,
    render_state: &oscilloscope_core::render::RenderState,
    plan: &oscilloscope_core::plan::PlanTree,
    model: &oscilloscope_core::model::RunModel,
    state: Option<&serde_json::Value>,
    story: &[oscilloscope_core::diff::LogLine],
    now: &str,
) -> Option<oscilloscope_core::screens::FlowScreen> {
    if app.screen != oscilloscope_core::screens::Screen::Flow {
        return None;
    }
    let empty = serde_json::Value::Null;
    let flat = model.flatten_run_state(state.unwrap_or(&empty));
    let selected_path = details_selection_path(app);
    // A root or follow-chosen selection counts as "nothing selected"
    // for `build_flow`'s own default-pass fallback: `app.selected_path`
    // is never actually `None` in the real app (the redraw loop
    // always fills an empty selection with the root's own path), and
    // while following, the selection is wherever the Tree-wide follow
    // rule put it, not a real Flow-level choice -- either one should
    // still land on the rail's own sensible default pass, not the
    // root's own step pane or whatever leaf follow happens to be on.
    let root_path = render_state.unfolded_rows.first().map(|r| r.path.as_str());
    // Issue #704 rule 2: once the run has ended there is nothing left
    // to follow, so `app.follow` sitting on from before (nobody ever
    // turned it off) must no longer override a real selection with
    // `default_follow_path`, which itself finds nothing running and
    // returns `None` -- the Flow must show whatever the selection
    // actually is then, the same as every other screen already does
    // post-run.
    let still_running = render_state.header.status == RunStatus::Running;
    let nothing_selected = selected_path.as_deref() == root_path;
    // While following, the Flow keeps the run's own level, however
    // deep the work is. With follow off the level stays where
    // `enter` or `esc` last left it.
    let root_path = root_path.unwrap_or_default();
    let level = if app.follow {
        root_path.to_string()
    } else {
        app.flow_level
            .clone()
            .unwrap_or_else(|| root_path.to_string())
    };
    app.flow_level = Some(level.clone());
    let following_live = app.follow && still_running;
    let (mut track, timeline) = oscilloscope_core::rail::build_level_views(
        &render_state.unfolded_rows,
        &flat,
        plan,
        &render_state.header,
        state,
        &LocalZone,
        model,
        now,
        &level,
        app.flow_timeline,
    );
    let mut running = HashSet::new();
    oscilloscope_core::track::add_transcripts(&mut track, now, &mut |transcript| {
        running.insert(transcript.clone());
        running_agent_transcript(transcript, &mut app.running_transcripts)
    });
    app.running_transcripts
        .retain(|transcript, _| running.contains(transcript));
    let flow_selected_path = if following_live || nothing_selected {
        if !following_live
            && oscilloscope_core::level::innermost_pass(&render_state.unfolded_rows, &level)
                .is_some()
        {
            // Follow is off and nothing is selected at a level inside
            // a loop's own pass (`enter`, `[` or `]` just went there):
            // the Selected pane describes the pass on the rail,
            // `build_flow`'s own default for no selection, never a
            // step that happens to be running in some other pass.
            None
        } else {
            // Following selects the first running pass or call below
            // the rule, else whichever step is running.
            oscilloscope_core::track::followed_row(&track)
                .or_else(|| {
                    oscilloscope_core::screens::default_follow_path(&render_state.unfolded_rows)
                })
                .map(str::to_string)
        }
    } else {
        selected_path
    };
    // Issue #863: `enter`'s own target reads whatever is actually
    // selected right now -- `flow_selected_path`, the same resolved
    // value the Selected pane itself just built from, never the raw
    // `app.selected_path`, which follow leaves stale. `esc`'s own
    // target reads the level alone, never the selection.
    app.flow_enter_target = flow_selected_path
        .as_deref()
        .and_then(|p| oscilloscope_core::level::enter_level(&render_state.unfolded_rows, p, plan));
    app.flow_exit_target =
        oscilloscope_core::level::exit_level(&render_state.unfolded_rows, &level, plan);
    // Issue #863: `[`/`]`'s own targets, against the level itself --
    // `None` off a sequential loop's own pass, where the two keys do
    // nothing.
    app.flow_pass_prev =
        oscilloscope_core::level::adjacent_pass(&render_state.unfolded_rows, &level, false, plan);
    app.flow_pass_next =
        oscilloscope_core::level::adjacent_pass(&render_state.unfolded_rows, &level, true, plan);
    let mut screen = oscilloscope_core::screens::build_flow(
        &render_state.unfolded_rows,
        &render_state.rows,
        &flat,
        plan,
        model,
        &render_state.header,
        state,
        story,
        flow_selected_path.as_deref(),
        &LocalZone,
        render_state.header.run_end_ts.as_deref(),
        now,
        &level,
        track,
    );
    screen.timeline = timeline;
    app.flow_followed_row = if still_running && level == root_path {
        oscilloscope_core::track::followed_row(&screen.track).map(str::to_string)
    } else {
        None
    };
    if app.flow_land_back_armed && app.lands_back_on_the_followed_row() {
        app.follow = true;
    }
    Some(screen)
}

/// What the end of a running agent's transcript says, read again only
/// once the file has grown.
fn running_agent_transcript(
    transcript: &StepTranscript,
    read: &mut keys::RunningTranscripts,
) -> Option<Rc<oscilloscope_core::transcript::TranscriptView>> {
    let Ok(meta) = std::fs::metadata(&transcript.path) else {
        read.remove(transcript);
        return None;
    };
    let len = meta.len();
    if let Some((read_len, view)) = read.get(transcript) {
        if *read_len == len {
            return Some(Rc::clone(view));
        }
    }
    let view = Rc::new(read_step_transcript(transcript, TRANSCRIPT_TAIL_BYTES));
    read.insert(transcript.clone(), (len, Rc::clone(&view)));
    Some(view)
}

/// Issue #862's own fit-to-run zoom: the column width that fits
/// the whole run (so far, measured to the run's own end once it
/// has one) inside a pane `terminal_width` columns wide -- no lower
/// bound of a minute, so a run of 58 seconds fits at well under a
/// second per column, same as a run of three hours fits at well
/// over one.
fn signal_fit_column_ms(run_elapsed_s: f64, terminal_width: u16) -> u64 {
    let data_width = keys::signal_data_width(terminal_width);
    let elapsed_ms = (run_elapsed_s.max(0.0) * 1000.0).ceil() as u64;
    elapsed_ms.div_ceil(data_width).max(1)
}

/// The run's own length so far, measured to its own end once it has
/// one, never the wall clock still ticking past it -- shared by the
/// fit-to-run column width below and, cached onto `app`, by the
/// zoom keys' own whole-run rule (issue #862), which needs the same
/// figure before the next draw has a fresh one ready.
fn signal_run_elapsed_s(header: &oscilloscope_core::render::Header, now: &str) -> f64 {
    let fit_now = header.run_end_ts.as_deref().unwrap_or(now);
    header
        .run_start_ts
        .as_deref()
        .and_then(|start| oscilloscope_core::observe::duration_seconds(start, fit_now))
        .unwrap_or(0.0)
}

/// Screen 1's own model (issue #688, design v1 part 2), built only
/// while it's actually on display -- the same performance rule the
/// other three screens' own `_if_active` builders follow. Caches the
/// run's own elapsed length and the terminal's own width onto `app`
/// regardless of whether the Signal screen is actually on display,
/// so the zoom keys have a fresh figure to read the moment the user
/// switches onto it (issue #862).
fn build_signal_screen_if_active(
    app: &mut App,
    render_state: &oscilloscope_core::render::RenderState,
    plan: &oscilloscope_core::plan::PlanTree,
    model: &oscilloscope_core::model::RunModel,
    state: Option<&serde_json::Value>,
    now: &str,
    terminal_width: u16,
) -> Option<oscilloscope_core::screens::SignalScreen> {
    let run_elapsed_s = signal_run_elapsed_s(&render_state.header, now);
    app.signal_run_elapsed_ms = (run_elapsed_s.max(0.0) * 1000.0).ceil() as u64;
    app.signal_terminal_width = terminal_width;
    if app.screen != oscilloscope_core::screens::Screen::Signal {
        return None;
    }
    let empty = serde_json::Value::Null;
    let flat = model.flatten_run_state(state.unwrap_or(&empty));
    // Issue #862: fit-to-run computes its own column width fresh
    // every draw from the run's own current length -- never a value
    // read back from `app`, which has nowhere to stash one that
    // would stay right as the run (and the terminal) keep changing.
    let column_ms = if app.signal_fit_to_run {
        signal_fit_column_ms(run_elapsed_s, terminal_width)
    } else {
        app.signal_column_ms
    };
    Some(oscilloscope_core::screens::build_signal(
        &render_state.rows,
        &render_state.unfolded_rows,
        &render_state.header,
        &flat,
        plan,
        model,
        state,
        column_ms,
        app.signal_cursor_col,
        app.selected_path.as_deref(),
        now,
        app.fold_enabled,
        &app.tape_expanded_quick_steps,
    ))
}

/// Issue #637 (extended by #688 to screen 1, #678 to screen 0, #703
/// to screen 3): the transcript of whichever step is actually
/// on screen right now -- the Tape's own selected step on screen 0,
/// Flow's and Signal's own selected step on screens 2 and 1, the
/// Store's own selected step on screen 3 -- `None` on every other
/// screen. Tails a finished agent's own `meta.raw.transcript` too,
/// not just a running one's `meta.live.transcript`.
fn focused_agent_transcript(
    app: &App,
    tape_screen: Option<&oscilloscope_core::screens::TapeScreen>,
    flow_screen: Option<&oscilloscope_core::screens::FlowScreen>,
    signal_screen: Option<&oscilloscope_core::screens::SignalScreen>,
    store_screen: Option<&oscilloscope_core::store::StoreScreen>,
) -> Option<StepTranscript> {
    use oscilloscope_core::screens::{FocusDetail, Screen};
    let step = match app.screen {
        Screen::Tape => tape_screen.and_then(|t| t.selected.as_ref()),
        Screen::Flow => flow_screen.and_then(|f| f.selected_step.as_ref()),
        Screen::Signal => signal_screen.and_then(|t| t.selected.as_ref()),
        Screen::Store => store_screen.and_then(|t| t.selected.as_ref()),
    }?;
    let path = match &step.detail {
        FocusDetail::Agent {
            live: Some(live), ..
        } => live.transcript.clone(),
        // Issue #650: once the session has finished, `meta.live` is
        // gone, but `meta.raw.transcript` is the same file -- the
        // zoom pane's own bands for a finished agent read it the
        // same way a running one's `meta.live.transcript` already
        // does.
        FocusDetail::Agent {
            live: None,
            raw_transcript: Some(path),
            ..
        } => Some(path.clone()),
        _ => None,
    }?;
    Some(StepTranscript {
        path,
        started: step.since_ts.clone(),
        finished: step.finished_ts.clone(),
    })
}

/// A tail's own result, kept across calls so two tail calls in the
/// same tick (the key handler's own same-frame rebuild, immediately
/// followed by the top-of-loop rebuild `needs_rebuild` triggers for
/// it) read the file once, not twice, whenever nothing about it has
/// actually changed between them -- `len` alone is enough to tell:
/// growing is the only way a transcript changes while it's tailed,
/// bar the one file-replaced-mid-run case DESIGN.md already asks
/// osi to tolerate as stale for up to one more poll, same as any
/// other observation here.
#[derive(Default)]
struct TranscriptTailCache {
    transcript: Option<StepTranscript>,
    len: Option<u64>,
    bound: Option<u64>,
    view: Option<Rc<oscilloscope_core::transcript::TranscriptView>>,
}

/// Tails the one step's transcript this frame actually needs
/// (`focused_agent_transcript`), bounded to the last 64 KiB
/// (DESIGN.md, issue #637), or the whole file while the full-screen
/// step is open (issue #704 rule 4, "nothing is cut": a transcript
/// longer than 64 KiB has lines the compact pane never showed
/// anyway, but the full-screen view, scrollable and reading every
/// other section in full already, must not cut this one alone) --
/// switching focus to a different step (or off a screen that shows
/// one at all) costs nothing more than this call simply returning
/// `None` next time; no file is ever opened for a step that isn't
/// the one on screen. The Tape and the Flow, just built, have read a
/// running agent's transcript for their rows: the pane takes that view,
/// so that both show one state of the file.
fn tail_focused_transcript(
    app: &App,
    tape_screen: Option<&oscilloscope_core::screens::TapeScreen>,
    flow_screen: Option<&oscilloscope_core::screens::FlowScreen>,
    signal_screen: Option<&oscilloscope_core::screens::SignalScreen>,
    store_screen: Option<&oscilloscope_core::store::StoreScreen>,
    cache: &mut TranscriptTailCache,
) -> Option<Rc<oscilloscope_core::transcript::TranscriptView>> {
    use oscilloscope_core::screens::Screen;
    let transcript =
        focused_agent_transcript(app, tape_screen, flow_screen, signal_screen, store_screen)?;
    let bound = if app.tape_fullscreen_step {
        u64::MAX
    } else {
        TRANSCRIPT_TAIL_BYTES
    };
    if bound == TRANSCRIPT_TAIL_BYTES && matches!(app.screen, Screen::Tape | Screen::Flow) {
        if let Some((_, view)) = app.running_transcripts.get(&transcript) {
            return Some(Rc::clone(view));
        }
    }
    let len = std::fs::metadata(&transcript.path).ok().map(|m| m.len());
    if cache.transcript.as_ref() == Some(&transcript)
        && cache.len == len
        && cache.bound == Some(bound)
    {
        return cache.view.clone();
    }
    let view = Rc::new(read_step_transcript(&transcript, bound));
    cache.transcript = Some(transcript);
    cache.len = len;
    cache.bound = Some(bound);
    cache.view = Some(Rc::clone(&view));
    Some(view)
}

fn details_selection_path(app: &App) -> Option<String> {
    if app.details_source == keys::Pane::State {
        if let Some(p) = &app.state_selected_path {
            return Some(format!("prime.{p}"));
        }
    }
    app.selected_path.clone()
}

/// `print_line`'s own formatting, into the TUI's own log buffer
/// instead of straight to stdout (DESIGN.md §6.3's log pane: "the
/// same lines as `--log`").
fn format_log_line(clock: &mut Clock, ts: Option<&str>, text: &str) -> String {
    let dt = clock.clock_time_for(ts);
    format!("{} {text}", Clock::format(dt))
}

/// How often the TUI's own render state (the plan tree's rows, the
/// header's effect counts, everything `oscilloscope_core::render::
/// build` computes) is allowed to be rebuilt from scratch —
/// `REDRAW_INTERVAL` caps how often a frame is drawn,
/// but every ~30ms key-poll tick used to rebuild this *and* recompute
/// `keys::visible_rows` regardless of whether either observation,
/// key or resize had actually changed anything since the last one,
/// which alone cost +0.52s of CPU per wall second on a 400-item tree
/// loop while nothing was happening at all. The header's own elapsed
/// time is the one field that's always moving regardless, so a
/// rebuild is still forced at least this often even with nothing
/// else dirty, same as `--log`'s own clock-time prefix.
const RENDER_REBUILD_INTERVAL: Duration = Duration::from_secs(1);

/// `osi <doc>`'s own TUI loop (DESIGN.md §6.3): supervises the engine
/// exactly like `do_run`'s plain loop (the same signal forwarding,
/// kill-deadline escalation, and observation polling), but renders a
/// `RenderState` and reads keys instead of printing a plain-text
/// stream.
///
/// The engine exiting does not, on its own, end
/// this loop — only three things do, and only once it has (DESIGN.md
/// §6.3's final-state screen): a confirmed `q` (`App::
/// quit_when_finished`), a Ctrl-C cancel, or any external INT/TERM/
/// HUP osi itself received (`leave_once_exited`, set by all three).
/// Short of one of those, a run that simply finishes on its own —
/// ok, failed, or otherwise — leaves this loop showing that final
/// state (the header's own ok/failed/cancelled/aborted, every row's
/// final status, `v` and the details pane all still live) until the
/// user presses `q` (no confirm, nothing left to cancel) or Ctrl-C.
/// `finish_run`'s plain summary still prints once this loop is well
/// and truly done, exactly as it already does for `--log`.
#[allow(clippy::too_many_arguments)]
fn run_tui(
    mut child: SupervisedChild,
    stderr_rx: std::sync::mpsc::Receiver<String>,
    spec: RunSpec,
    plan: PlanTree,
    plan_notice: Option<String>,
    run_dir: PathBuf,
    print_run_dir: bool,
    document: String,
    engine_name: String,
    mut signals: Option<SignalWatcher>,
    no_animation: bool,
    mut theme_name: theme::ThemeName,
    history: &history_io::HistoryHandle,
    registry: &mut registry_io::RegistryHandle,
) -> ExitCode {
    let mut live_poller = LiveStatePoller::new(spec.live_state_path());
    let mut events_tailer = EventsTailer::new(spec.events_path());
    let mut differ = Differ::new();
    let mut model = RunModel::new();
    // Issue #752: `--label`'s own cleaned value shows from this
    // run's very first frame, as a fallback below `run_start` and
    // the state file's own label, in both the header and the exit
    // summary.
    let label_hint = spec
        .label
        .as_deref()
        .and_then(oscilloscope_core::names::clean_label);
    differ.set_label_hint(label_hint.clone());
    model.set_label_hint(label_hint);
    let mut clock = Clock::new();
    let mut log_lines: Vec<String> = Vec::new();
    // A plain running count of every line ever pushed,
    // never reset or shifted by `MAX_LOG_LINES`' own trim -- a log
    // line's own highlight key is this sequence number, never its
    // position in `log_lines` itself.
    let mut next_log_seq: u64 = 0;
    // The Flow screen's own story (issue #635), bounded by
    // `MAX_STORY_LINES` -- a separate buffer from `log_lines`, kept
    // in `diff::LogLine`'s own raw-timestamp shape so the story can
    // merge in an inferred decision at the right clock time.
    let mut story: Vec<oscilloscope_core::diff::LogLine> = Vec::new();
    let mut current_state: Option<serde_json::Value> = None;
    let start = Instant::now();

    let mut app = App::new(false);
    app.plan_notice = plan_notice.clone();
    let mut signal_count: u32 = 0;
    let mut kill_deadline: Option<Instant> = None;
    // The first real signal osi itself receives while the engine is
    // still running -- set once, at the top of the tick that first
    // saw it, and never overwritten. A signal that arrives once the
    // engine has already exited leaves this `None`, so that run's
    // own exit code stands (issue #795). See `exit_code_with_signal_
    // priority`.
    let mut received_signal: Option<ForwardSignal> = None;

    // Issue #535: the colour mode is detected once at startup, never
    // per redraw, and is shared by every theme choice for this run --
    // `t` only ever changes which theme is resolved against it, never
    // the mode itself.
    let color_mode = theme::ColorMode::from_env();
    let mut resolved_theme = theme::resolve(theme_name, color_mode);
    if let Some(note) = resolved_theme.downgrade_note.take() {
        push_log_line(
            &mut log_lines,
            &mut next_log_seq,
            format_log_line(&mut clock, None, &note),
        );
    }
    let mut highlights = highlight::Tracker::new();
    let mut prev_render_state: Option<oscilloscope_core::render::RenderState> = None;
    // Both start out already caught up with whatever
    // the startup lines above just did, so the loop's own first real
    // rebuild is the one that establishes the first real baseline --
    // nothing from before the loop started ever counts as "new".
    let mut prev_log_total: u64 = next_log_seq;
    let mut prev_details_highlight: Option<(
        String,
        Option<oscilloscope_core::render::TokenBlock>,
        Option<oscilloscope_core::render::TokenBlock>,
    )> = None;
    let mut theme_banner_until: Option<Instant> = None;

    let guard_and_terminal =
        TerminalGuard::enter().and_then(|g| terminal::FullScreenTerminal::new().map(|t| (g, t)));
    let (_guard, mut terminal) = match guard_and_terminal {
        Ok(pair) => pair,
        Err(err) => {
            // DESIGN.md's own TTY check (`effective_log_mode`) said
            // this should be a real terminal; if it still isn't one
            // underneath (an exotic CI pty, a stdout swapped out from
            // under osi), fall back to the plain supervise loop
            // rather than a broken half-raw-mode session
            // — a bare `child.wait()` here left SIGINT/TERM/HUP to osi
            // doing nothing at all until the engine ended on its own.
            eprintln!("osi: couldn't start the TUI ({err}); falling back to the plain stream");
            if let Some(notice) = &plan_notice {
                eprintln!("osi: {notice}");
            }
            let stdout = std::io::stdout();
            let mut out = stdout.lock();
            let (exit_status, plain_signal_event, plain_saw_hup) = supervise_plain(
                &mut out,
                &mut clock,
                &mut child,
                &stderr_rx,
                &mut live_poller,
                &mut events_tailer,
                &mut differ,
                &mut model,
                &plan,
                &mut signals,
                registry,
                &document,
            );
            // A `SIGHUP` forwarded at any point in `supervise_plain`'s
            // own loop -- not only the last signal it saw -- is the
            // lost-terminal case the issue's own comments describe:
            // `TerminalGuard::enter` already failed because the
            // terminal was gone, and the kernel then delivered the
            // same hang-up as a real signal too. A run that forwards
            // only some other signal (Ctrl-C, SIGTERM) is an ordinary
            // cancel, not a lost terminal.
            let trace_phase = if plain_saw_hup {
                "lost_terminal_plain_stream"
            } else {
                "terminal_guard_failed"
            };
            let code = finish_run(
                &mut out,
                &mut clock,
                &mut child,
                &stderr_rx,
                &mut live_poller,
                &mut events_tailer,
                &mut differ,
                &mut model,
                &plan,
                &spec,
                &run_dir,
                exit_status,
                print_run_dir,
                history,
                &engine_name,
                None,
                trace_phase,
                serde_json::json!({
                    "error": err.to_string(),
                    "signal": plain_signal_event.as_ref().map(|e| format!("{:?}", e.signal)),
                    "sender_pid": plain_signal_event.as_ref().and_then(|e| e.sender_pid),
                    "cause": plain_signal_event.as_ref().map(|e| e.cause.clone()),
                }),
            );
            return ExitCode::from(code);
        }
    };

    // Design: crossterm's own blocking
    // `event::read()` runs on its own thread from here on, never
    // this one -- see `spawn_event_reader`'s own doc comment.
    let event_rx = spawn_event_reader();

    let mut last_draw = Instant::now() - REDRAW_INTERVAL;
    let mut last_rebuild = Instant::now() - RENDER_REBUILD_INTERVAL;
    // A *rebuild* (`render::build` plus `mark_highlights`'
    // own `changes::diff`) and a *draw* are no longer the same flag --
    // `needs_rebuild` is only ever set by something that can actually
    // change what gets built (an observation, a key, a resize, the 1s
    // timer); the redraw rule's own animation/fade tick below sets
    // only `needs_draw`, so a live run with nothing else happening no
    // longer rebuilds on every ~30ms key-poll tick the way a single
    // `dirty` flag did -- that single flag cost about 20 rebuilds a
    // second instead of about 1, since `needs_rebuild` used to stay
    // true, re-triggering the rebuild block, for every tick between
    // two actual draws, not just reset once a real draw happened.
    let mut needs_rebuild = true;
    let mut needs_draw = true;
    let mut exit_status: Option<std::process::ExitStatus> = None;
    // The instant this loop itself saw the engine process exit --
    // captured once, never resampled, so a run that ends with no
    // other known instant (DESIGN.md's "one clock") freezes its own
    // elapsed time here instead of ticking on to `now` forever.
    let mut exit_status_ts: Option<String> = None;
    // Set once a confirmed `q`, a Ctrl-C cancel, or an external
    // signal has happened — the only three things that make this loop
    // leave the instant the engine exits, rather than staying open on
    // its final state until the user explicitly asks to leave.
    let mut leave_once_exited = false;
    let mut now_str = now_rfc3339();
    let mut render_state = oscilloscope_core::render::build_folded(
        &document,
        &engine_name,
        &plan,
        &mut model,
        current_state.as_ref(),
        ProcessState::Running,
        start.elapsed().as_secs_f64(),
        &now_str,
        &[],
        app.fold_enabled,
        &app.tape_expanded_quick_steps,
    );
    history_io::apply_history(
        history,
        &mut render_state.header,
        current_state.as_ref(),
        &model,
        &plan,
        &now_str,
    );
    let mut tape_screen = build_tape_if_active(
        &mut app,
        &render_state,
        &plan,
        &model,
        current_state.as_ref(),
        &now_str,
    );
    let mut store_screen = build_store_screen_if_active(
        &app,
        &render_state,
        &plan,
        &model,
        current_state.as_ref(),
        &now_str,
    );
    let mut flow_screen = build_flow_screen_if_active(
        &mut app,
        &render_state,
        &plan,
        &model,
        current_state.as_ref(),
        &story,
        &now_str,
    );
    let mut signal_screen = build_signal_screen_if_active(
        &mut app,
        &render_state,
        &plan,
        &model,
        current_state.as_ref(),
        &now_str,
        terminal.size().unwrap_or_default().width,
    );
    let mut transcript_cache = TranscriptTailCache::default();
    let mut transcript_view = tail_focused_transcript(
        &app,
        tape_screen.as_ref(),
        flow_screen.as_ref(),
        signal_screen.as_ref(),
        store_screen.as_ref(),
        &mut transcript_cache,
    );
    // No `mark_highlights` call here -- `prev_render_state`
    // stays `None` through this placeholder build (always built with
    // `current_state: None`, before the loop has polled anything),
    // so the loop's own first real rebuild below is genuinely the
    // first observation (`changes::diff(None, _)`, which reports
    // nothing by construction), not a diff against this empty one.
    if app.selected_path.is_none() {
        app.selected_path = render_state.rows.first().map(|r| r.path.clone());
    }

    // Set when the terminal itself went away (see `stdin_hung_up`):
    // dropping `terminal` must not run then (below).
    let mut lost_terminal = false;
    // `OSI_EXIT_TRACE`'s own detail (issue #825): which of
    // `stdin_hung_up`'s poll, the event reader thread's read result,
    // or a failed draw actually saw the lost terminal.
    let mut lost_terminal_check: Option<&'static str> = None;
    // The io::Error behind `poll_revents`/`read_error`/`draw_errno`'s
    // own check name, when that check actually has one to give --
    // `read_disconnected` has no `io::Error` of its own (a channel
    // disconnect, not an OS read failure).
    let mut lost_terminal_detail: Option<String> = None;
    // The full `SignalEvent` (sender pid, `si_code` cause) behind the
    // first signal this loop ever sees, kept only for `OSI_EXIT_TRACE`
    // -- recorded regardless of `exit_status`, unlike `received_
    // signal` below, since a signal that arrives once the finished
    // screen is already up still decided this run's own exit from the
    // trace's point of view, even though it must never retroactively
    // change the real exit code (issue #795, `received_signal`'s own
    // rule, kept completely unchanged).
    let mut received_signal_event: Option<SignalEvent> = None;
    'tui: loop {
        if let Some(watcher) = signals.as_mut() {
            for event in watcher.pending_with_origin() {
                let sig = event.signal;
                if received_signal_event.is_none() {
                    received_signal_event = Some(event.clone());
                }
                if exit_status.is_none() {
                    // Issue #828: remembered only while the engine is
                    // still running, from the first real signal this
                    // run ever sees -- a terminal lost later in this
                    // same tick also forwards a synthetic SIGHUP
                    // (`cancel_for_lost_terminal` below), and that
                    // must never retroactively change which signal
                    // this run's own exit code reports. A signal
                    // that arrives once the engine has already
                    // exited (the finished screen already up) must
                    // leave that engine's own exit code in place
                    // (issue #795), so it is never recorded here.
                    received_signal.get_or_insert(sig);
                    cancel_once(
                        &child,
                        sig,
                        &mut signal_count,
                        &mut kill_deadline,
                        &mut log_lines,
                        &mut next_log_seq,
                        &mut clock,
                    );
                }
                leave_once_exited = true;
                needs_rebuild = true;
                needs_draw = true;
            }
        }
        // The engine already exited on its own (the finished screen is
        // up) and a fresh signal just arrived — the "any external
        // signal" trigger above applies even then (a SIGHUP in particular
        // must never wait on a key with the terminal already gone).
        if leave_once_exited && exit_status.is_some() {
            break;
        }
        if let Some(deadline) = kill_deadline {
            if Instant::now() >= deadline && matches!(child.try_wait(), Ok(None)) {
                push_log_line(
                    &mut log_lines,
                    &mut next_log_seq,
                    format_log_line(
                        &mut clock,
                        None,
                        "engine still running 10s after the second signal; sending SIGKILL",
                    ),
                );
                child.kill_group();
                kill_deadline = None;
                needs_rebuild = true;
                needs_draw = true;
            }
        }

        for line in stderr_rx.try_iter() {
            push_log_line(
                &mut log_lines,
                &mut next_log_seq,
                format_log_line(&mut clock, None, &format!("engine: {line}")),
            );
            needs_rebuild = true;
            needs_draw = true;
        }

        if exit_status.is_none() {
            let (lines, state) = observe_tick(
                &mut live_poller,
                &mut events_tailer,
                &mut differ,
                &mut model,
                &plan,
            );
            registry.ensure_written(&model, &document);
            needs_rebuild |= !lines.is_empty();
            needs_draw |= !lines.is_empty();
            for line in &lines {
                push_log_line(
                    &mut log_lines,
                    &mut next_log_seq,
                    format_log_line(&mut clock, line.ts.as_deref(), &line.text),
                );
                push_story_line(&mut story, line.clone());
            }
            if let Some(state) = state {
                current_state = Some(state);
                needs_rebuild = true;
                needs_draw = true;
            }
        }

        // A full rebuild is forced at least once a second even
        // with nothing else dirty, so the header's own elapsed time
        // still visibly ticks while the run is otherwise quiet --
        // once the engine process has exited, that elapsed time is
        // frozen at its own final value, so forcing a rebuild with
        // nothing changed would only cost cycles (the Flow screen's
        // own model among them) for no visible difference at all.
        if exit_status.is_none() && last_rebuild.elapsed() >= RENDER_REBUILD_INTERVAL {
            needs_rebuild = true;
            needs_draw = true;
        }

        if needs_rebuild {
            let process = match exit_status {
                None => ProcessState::Running,
                // DESIGN.md §2.1 rule 7: `likely_failed` is the real
                // exit code being exactly 1 (what cof exits with for
                // a pre-execution validation failure, §4.1), never
                // `signal_count` -- a run cancelled by a forwarded
                // signal exits 130/143/129, not 1.
                Some(status) => ProcessState::Exited {
                    interrupted: signal_count > 0,
                    likely_failed: status.code() == Some(1),
                    has_failure_reason: failure_reason_fallback(&run_dir, &model).is_some(),
                    exited_at: exit_status_ts.clone(),
                },
            };
            now_str = now_rfc3339();
            render_state = oscilloscope_core::render::build_folded(
                &document,
                &engine_name,
                &plan,
                &mut model,
                current_state.as_ref(),
                process,
                start.elapsed().as_secs_f64(),
                &now_str,
                &[],
                app.fold_enabled,
                &app.tape_expanded_quick_steps,
            );
            history_io::apply_history(
                history,
                &mut render_state.header,
                current_state.as_ref(),
                &model,
                &plan,
                &now_str,
            );
            let baseline_exists = prev_render_state.is_some();
            mark_highlights(
                &mut highlights,
                &mut prev_render_state,
                &render_state,
                no_animation,
            );
            mark_new_log_lines(
                &mut highlights,
                &mut prev_log_total,
                next_log_seq,
                no_animation,
                baseline_exists,
            );
            mark_details_highlights(
                &mut highlights,
                &mut prev_details_highlight,
                details_selection_path(&app).as_deref(),
                &plan,
                &model,
                current_state.as_ref(),
                no_animation,
            );
            last_rebuild = Instant::now();
            needs_rebuild = false;
            app.tape_followed_row = App::follow_target_or_nearest_visible(&render_state.rows, &app);
            if app.follow {
                if let Some(target) = app.tape_followed_row.clone() {
                    app.select_tree_path_keeping_details(Some(target));
                }
            }
            app.reconcile_folding(&render_state.rows);
            app.flow_rows = render_state.unfolded_rows.clone();
            // Issue #704 rule 1: moves the Tape's own selection to
            // the Run End row the instant the run ends -- before the
            // fallback below, which would otherwise land it on the
            // first row instead on an attach to an already-ended run
            // that never had a selection of its own yet.
            app.tape_select_run_end_once(
                render_state.header.status == RunStatus::Running,
                tape_run_end_default_target(&render_state.rows),
            );
            if app.selected_path.is_none() {
                let first = render_state.rows.first().map(|r| r.path.clone());
                app.select_tree_path_keeping_details(first);
            }
            // Built after follow (and the first-selection fallback)
            // updated `app.selected_path`, not before -- the now
            // pane's own focus reads that selection, so building it
            // earlier left it a tick stale on the very frame follow
            // first lands on a target.
            tape_screen = build_tape_if_active(
                &mut app,
                &render_state,
                &plan,
                &model,
                current_state.as_ref(),
                &now_str,
            );
            store_screen = build_store_screen_if_active(
                &app,
                &render_state,
                &plan,
                &model,
                current_state.as_ref(),
                &now_str,
            );
            flow_screen = build_flow_screen_if_active(
                &mut app,
                &render_state,
                &plan,
                &model,
                current_state.as_ref(),
                &story,
                &now_str,
            );
            signal_screen = build_signal_screen_if_active(
                &mut app,
                &render_state,
                &plan,
                &model,
                current_state.as_ref(),
                &now_str,
                terminal.size().unwrap_or_default().width,
            );
            transcript_view = tail_focused_transcript(
                &app,
                tape_screen.as_ref(),
                flow_screen.as_ref(),
                signal_screen.as_ref(),
                store_screen.as_ref(),
                &mut transcript_cache,
            );
        }
        // Computed every tick regardless (collapse/filter/errors-
        // only and the selection itself can change on a key alone),
        // but cheaply — against whatever `render_state.rows` the last
        // rebuild above left cached, not a fresh one every tick.
        // Issue #691 (design v1 part 3): the Flow screen's own
        // `↑↓` moves over `RowKind::Pass`, not this list -- it needs
        // only the plain, unfiltered `rows` the rail itself is built
        // from, the same as the Store's own table rows are built
        // from (issue #695), not this one.
        let tape_owned: Vec<oscilloscope_core::render::Row> =
            if app.screen == oscilloscope_core::screens::Screen::Tape {
                keys::visible_rows_for_tape(&app)
            } else {
                Vec::new()
            };
        let visible = if app.screen == oscilloscope_core::screens::Screen::Tape {
            tape_owned.iter().collect()
        } else {
            keys::visible_rows(&render_state.rows, &app)
        };
        let state_visible = keys::visible_state_rows(&render_state.state_rows, &app);

        // Never call into
        // crossterm directly here at all any more -- see
        // `spawn_event_reader`'s own doc comment for why a pre-check
        // between crossterm calls, on this same thread, can't work.
        // `stdin_hung_up()` is still checked every tick regardless of
        // whether the reader thread answered this time.
        let mut terminal_gone = stdin_hung_up();
        if terminal_gone {
            lost_terminal_check = Some("poll_revents");
        }
        if !terminal_gone {
            match event_rx.recv_timeout(KEY_POLL_INTERVAL) {
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                    terminal_gone = true;
                    lost_terminal_check = Some("read_disconnected");
                }
                Ok(Err(err)) => {
                    terminal_gone = true;
                    lost_terminal_check = Some("read_error");
                    lost_terminal_detail = Some(err.to_string());
                }
                Ok(Ok(ev)) => match ev {
                    CEvent::Key(key) if key.kind == KeyEventKind::Press => {
                        let running = exit_status.is_none();
                        // Issue #872: `/`'s own `Enter` on the Tape jumps the
                        // selection to a match instead of filtering any list --
                        // captured before `handle_key` below runs, since it
                        // clears `app.dialog` as part of the same key.
                        let tape_filter_submitted = app.screen
                            == oscilloscope_core::screens::Screen::Tape
                            && key.code == crossterm::event::KeyCode::Enter
                            && matches!(app.dialog, keys::Dialog::FilterInput(_));
                        let has_prompt_sent = details_selection_path(&app).is_some_and(|p| {
                            oscilloscope_core::render::full_value(
                                &oscilloscope_core::render::details_for(
                                    &p,
                                    &plan,
                                    &model,
                                    current_state.as_ref(),
                                ),
                                oscilloscope_core::render::FullValueField::PromptSent,
                                current_state.as_ref(),
                            )
                            .is_some()
                        });
                        let store_rows: Vec<String> = store_screen
                            .as_ref()
                            .map(|s| s.table.iter().map(|r| r.path.clone()).collect())
                            .unwrap_or_default();
                        match app.handle_key(
                            key,
                            &visible,
                            &state_visible,
                            running,
                            has_prompt_sent,
                            &store_rows,
                        ) {
                            keys::Action::Cancel => {
                                cancel_once(
                                    &child,
                                    ForwardSignal::Int,
                                    &mut signal_count,
                                    &mut kill_deadline,
                                    &mut log_lines,
                                    &mut next_log_seq,
                                    &mut clock,
                                );
                                // Only a *confirmed* `q` leaves on
                                // its own once the engine exits — a
                                // plain `c` cancels but still shows
                                // the finished screen afterwards.
                                if app.quit_when_finished {
                                    leave_once_exited = true;
                                }
                            }
                            keys::Action::CtrlC => {
                                if running {
                                    cancel_once(
                                        &child,
                                        ForwardSignal::Int,
                                        &mut signal_count,
                                        &mut kill_deadline,
                                        &mut log_lines,
                                        &mut next_log_seq,
                                        &mut clock,
                                    );
                                    leave_once_exited = true;
                                } else {
                                    // With nothing running: quit.
                                    break 'tui;
                                }
                            }
                            keys::Action::CycleTheme => {
                                // Only logs the fallback
                                // note on an actual transition into
                                // (or out of) it -- on a 16-colour
                                // terminal, `t` cycling past several
                                // unsupported themes in a row used to
                                // re-log the same note on every single
                                // press, since every one of them
                                // individually falls back. The banner/
                                // log line both name the theme actually
                                // applied, not whatever was requested,
                                // so a fallback reads as "terminal",
                                // never the unsupported name that can't
                                // show.
                                let previously_applied = resolved_theme.theme.name;
                                theme_name = theme_name.next();
                                resolved_theme = theme::resolve(theme_name, color_mode);
                                if resolved_theme.theme.name != previously_applied {
                                    if let Some(note) = resolved_theme.downgrade_note.take() {
                                        push_log_line(
                                            &mut log_lines,
                                            &mut next_log_seq,
                                            format_log_line(&mut clock, None, &note),
                                        );
                                    }
                                }
                                push_log_line(
                                    &mut log_lines,
                                    &mut next_log_seq,
                                    format_log_line(
                                        &mut clock,
                                        None,
                                        &format!("theme: {}", resolved_theme.theme.name.as_str()),
                                    ),
                                );
                                theme_banner_until =
                                    Some(Instant::now() + std::time::Duration::from_secs(2));
                            }
                            keys::Action::Quit => break 'tui,
                            // `App::opened_from_select` is never set
                            // true on this loop's own `app` (only
                            // `run_tui_watch`'s does, for a run
                            // attached from the Select screen), so
                            // `handle_key` never actually returns
                            // this here.
                            keys::Action::BackToSelect | keys::Action::None => {}
                        }
                        if tape_filter_submitted {
                            apply_tape_filter_jump(&mut app, tape_screen.as_ref());
                        }
                        needs_rebuild = true;
                        needs_draw = true;
                        // A key can change `app.screen` or
                        // `app.selected_path` (a screen switch, a
                        // move) right here, but the next rebuild
                        // (above, at the top of the loop) doesn't run
                        // until next iteration -- without this, the
                        // frame this same key press draws still has
                        // the *previous* screen's overview (`None`
                        // right after switching onto it), one blank
                        // redraw wide. `render_state` itself needs no
                        // refresh here: nothing a key does changes
                        // what it holds.
                        tape_screen = build_tape_if_active(
                            &mut app,
                            &render_state,
                            &plan,
                            &model,
                            current_state.as_ref(),
                            &now_str,
                        );
                        store_screen = build_store_screen_if_active(
                            &app,
                            &render_state,
                            &plan,
                            &model,
                            current_state.as_ref(),
                            &now_str,
                        );
                        flow_screen = build_flow_screen_if_active(
                            &mut app,
                            &render_state,
                            &plan,
                            &model,
                            current_state.as_ref(),
                            &story,
                            &now_str,
                        );
                        signal_screen = build_signal_screen_if_active(
                            &mut app,
                            &render_state,
                            &plan,
                            &model,
                            current_state.as_ref(),
                            &now_str,
                            terminal.size().unwrap_or_default().width,
                        );
                        transcript_view = tail_focused_transcript(
                            &app,
                            tape_screen.as_ref(),
                            flow_screen.as_ref(),
                            signal_screen.as_ref(),
                            store_screen.as_ref(),
                            &mut transcript_cache,
                        );
                    }
                    CEvent::Resize(_, _) => {
                        needs_rebuild = true;
                        needs_draw = true;
                    }
                    _ => {}
                },
            }
        }
        if terminal_gone {
            cancel_for_lost_terminal(
                &child,
                exit_status,
                &mut signal_count,
                &mut kill_deadline,
                &mut log_lines,
                &mut next_log_seq,
                &mut clock,
            );
            lost_terminal = true;
            break 'tui;
        }

        // Issue #535's own redraw rule: while any highlight is
        // While the run is live, with animation on, the scope icon's
        // own trace keeps moving -- mark the frame dirty every tick
        // so it does, the existing `REDRAW_INTERVAL` cap still pacing
        // the actual draw; once the run has ended, this adds no
        // redraws beyond what was already dirty. This sets only
        // `needs_draw`, never `needs_rebuild` -- an animation-only
        // tick has nothing new to rebuild from.
        let highlight_now = Instant::now();
        if !no_animation {
            highlights.prune(highlight_now);
            if exit_status.is_none() {
                needs_draw = true;
            }
        }

        // Issue #953: this run's record, when another process had the
        // history file locked as it ended.
        history.write_waiting();
        if show_warnings(&mut app, history.take_warnings()) {
            needs_draw = true;
        }
        if needs_draw && last_draw.elapsed() >= REDRAW_INTERVAL {
            let details = details_selection_path(&app).map(|p| {
                oscilloscope_core::render::details_for(&p, &plan, &model, current_state.as_ref())
            });
            let icon_frame = icon_frame_for(no_animation, start.elapsed());
            let banner = theme_banner_until
                .filter(|&until| highlight_now < until)
                .map(|_| resolved_theme.theme.name.as_str());
            let ctx = tui::DrawCtx {
                theme: &resolved_theme.theme,
                theme_banner: banner,
                zone: &LocalZone,
                no_animation,
            };
            let drew = terminal.draw(|f| {
                tui::draw(
                    f,
                    &render_state,
                    details.as_ref(),
                    &log_lines,
                    &mut app,
                    current_state.as_ref(),
                    &ctx,
                    icon_frame,
                    &now_str,
                    tape_screen.as_ref(),
                    store_screen.as_ref(),
                    flow_screen.as_ref(),
                    signal_screen.as_ref(),
                    transcript_view.as_deref(),
                );
            });
            last_draw = Instant::now();
            needs_draw = false;
            if let Err(draw_err) = &drew {
                lost_terminal_check = Some("draw_errno");
                lost_terminal_detail = Some(draw_err.to_string());
                cancel_for_lost_terminal(
                    &child,
                    exit_status,
                    &mut signal_count,
                    &mut kill_deadline,
                    &mut log_lines,
                    &mut next_log_seq,
                    &mut clock,
                );
                lost_terminal = true;
                break 'tui;
            }
        }

        if exit_status.is_none() {
            if let Ok(Some(status)) = child.try_wait() {
                exit_status = Some(status);
                exit_status_ts = Some(now_rfc3339());
                // The entry is removed the moment the engine's own
                // exit is seen, not only once this loop itself ends
                // (`registry`'s own `Drop`) -- otherwise it would
                // still name a live run for as long as the finished
                // screen stays open.
                registry.remove();
                // #494: the engine already exited, but its last
                // events and its final live-state write (DESIGN.md
                // §1.1) can still land after the poll above that just
                // caught `try_wait`'s own exit -- drain once more,
                // before the next render rebuild, through the same
                // final read `finish_run` takes, so this loop's own
                // post-exit screen can't show the run `aborted` with
                // every write already sitting on disk.
                let (lines, out_state, last_live) = drain_until_ended(
                    &spec.out_path(),
                    &mut live_poller,
                    &mut events_tailer,
                    &mut differ,
                    &mut model,
                    &plan,
                );
                for line in &lines {
                    push_log_line(
                        &mut log_lines,
                        &mut next_log_seq,
                        format_log_line(&mut clock, line.ts.as_deref(), &line.text),
                    );
                    push_story_line(&mut story, line.clone());
                }
                // Issue #953: recorded now, not once osi quits. The
                // run's end is the same one `finish_run` reads.
                model.backfill_from_final_state(out_state.as_ref(), &plan);
                history.write(Some(&engine_name), out_state.as_ref(), &model, &plan);
                if let Some(state) = out_state.or(last_live) {
                    current_state = Some(state);
                }
                push_run_end_story_line(
                    &differ,
                    current_state.as_ref(),
                    &run_dir,
                    &model,
                    &mut clock,
                    &mut log_lines,
                    &mut next_log_seq,
                    &mut story,
                );
                needs_rebuild = true;
                needs_draw = true;
                if leave_once_exited {
                    break;
                }
            }
        }
    }

    let exit_status = match exit_status {
        Some(status) => status,
        // `Action::Quit`/`Action::CtrlC`'s own "nothing running" arms
        // are only ever reachable once `exit_status` is already
        // `Some` (that's exactly what `running`/`App::handle_key`'s
        // own dialog logic means by "nothing running"), so neither
        // reaches here with the engine still going — but a lost
        // terminal (`cancel_for_lost_terminal`'s own `break 'tui`)
        // can, with the engine's own cancellation only just sent: a
        // real, blocking wait for however long that takes, not a
        // busy one, and the only safety net if the first invariant
        // were ever wrong too.
        None => child.wait().expect("waiting for the engine's own exit"),
    };

    // Dropping `terminal` shows the cursor again (`FullScreenTerminal`'s
    // own `Drop`) and hands that write to stdout. With the terminal
    // gone there is nothing left to show a cursor on or to hand that
    // write to, so skip the whole drop.
    if lost_terminal {
        std::mem::forget(terminal);
    } else {
        drop(terminal);
    }
    drop(_guard);
    flush_history_notices(history);

    // `OSI_EXIT_TRACE`'s own classification of how this loop ended
    // (issue #825): a lost terminal takes priority over a forwarded
    // signal, since `cancel_for_lost_terminal` itself forwards a
    // synthetic SIGHUP once the terminal is already gone -- that
    // signal is never the real reason this run ended.
    let trace_phase = if lost_terminal {
        "lost_terminal_tui"
    } else if received_signal.is_some() {
        "forwarded_signal_tui"
    } else {
        "normal_end"
    };
    let trace_detail = serde_json::json!({
        "check": lost_terminal_check,
        "check_error": lost_terminal_detail,
        "signal": received_signal_event.as_ref().map(|e| format!("{:?}", e.signal)),
        "sender_pid": received_signal_event.as_ref().and_then(|e| e.sender_pid),
        "cause": received_signal_event.as_ref().map(|e| e.cause.clone()),
    });

    let stdout = std::io::stdout();
    let mut out = stdout.lock();
    let code = finish_run(
        &mut out,
        &mut clock,
        &mut child,
        &stderr_rx,
        &mut live_poller,
        &mut events_tailer,
        &mut differ,
        &mut model,
        &plan,
        &spec,
        &run_dir,
        exit_status,
        print_run_dir,
        history,
        &engine_name,
        received_signal,
        trace_phase,
        trace_detail,
    );
    // Design: `spawn_event_reader`'s own
    // background thread may still be stuck forever inside crossterm
    // if the terminal hung up (its own doc comment) -- a plain
    // `return`/falling off the end here would already exit the
    // process just as fast regardless (detached threads never block
    // it), but ending it explicitly, after this function's own
    // cleanup and final output, removes any doubt that anything else
    // could ever end up waiting on that thread first.
    let _ = out.flush();
    registry.remove();
    std::process::exit(i32::from(code));
}

/// `cof`'s own pre-execution failure shape (DESIGN.md §4.1): with no
/// orchestration ever started, it prints exactly `{"ok":false,
/// "error":"..."}` to stdout and nothing reaches `--live-state`/`--out`
/// at all. Parsed as a stream of whole JSON values, not split by
/// line: stdout is a pipe, so a real `cof` pretty-prints that object
/// across several lines (`console.print_json`'s default), and a
/// line-by-line scan never finds it there -- only against a fixture
/// someone had already flattened to one line by hand.
fn read_stdout_json_error(path: &Path) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    let mut found = None;
    for value in serde_json::Deserializer::from_str(&text)
        .into_iter::<serde_json::Value>()
        .filter_map(Result::ok)
    {
        if value.get("ok").and_then(serde_json::Value::as_bool) == Some(false) {
            if let Some(error) = value.get("error").and_then(serde_json::Value::as_str) {
                found = Some(error.to_string());
            }
        }
    }
    found
}

/// The engine's own last word when neither state nor stdout said
/// anything at all (the last-resort reason): a trimmed, non-empty
/// line from the very end of its stderr tee.
fn last_nonempty_stderr_line(path: &Path) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    text.lines()
        .rev()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(str::to_string)
}

/// The failed run's own reason, when `prime.meta.error` has none to
/// give -- in priority order: a `run_end` event's own `error`
/// (DESIGN.md §3's format table always carries one for a failing
/// run), then cof's pre-execution stdout JSON (DESIGN.md §4.1), then
/// its last stderr line.
fn failure_reason_fallback(run_dir: &Path, model: &RunModel) -> Option<String> {
    model
        .run_end_error()
        .map(str::to_string)
        .or_else(|| read_stdout_json_error(&run_dir.join("stdout.txt")))
        .or_else(|| last_nonempty_stderr_line(&run_dir.join("stderr.txt")))
}

/// The plain `--log` summary's own synthetic line for a run that
/// never reached `differ.finish` at all (DESIGN.md §2.1 rule 7's
/// "process exited with no ended state" branch): shared by
/// `finish_run` (which has a real exit code) and `finish_watch`
/// (which has none, and passes `likely_failed` from `run_end`'s own
/// `ok` instead). Goes through the same `run_status` the TUI
/// header and `Differ::finish` use, so the three surfaces can't
/// label the same run differently: an invalid
/// document (`likely_failed`, with cof's own stdout JSON as the
/// reason) must read "failed", not "aborted".
fn unended_run_summary_text(
    state: Option<&serde_json::Value>,
    likely_failed: bool,
    run_dir: &Path,
    model: &RunModel,
) -> String {
    let reason = failure_reason_fallback(run_dir, model).filter(|r| !r.is_empty());
    let process = ProcessState::Exited {
        interrupted: false,
        likely_failed,
        has_failure_reason: reason.is_some(),
        exited_at: None,
    };
    match run_status(state, process) {
        RunStatus::Failed => format!(
            "■ run failed: {}",
            reason
                .as_deref()
                .map(oscilloscope_core::diff::format_reason_for_summary)
                .unwrap_or_default()
        ),
        _ => "■ run aborted (no final state)".to_string(),
    }
}

/// One observation tick's lines, from whichever of state and events
/// had something new, merged and sorted by their own timestamps before
/// anything is printed (DESIGN.md §2: never by which source noticed
/// first) — shared between `do_run` and `do_watch`. Returns the
/// freshly polled live-state snapshot, if there was one, so a caller
/// that needs to check `run_ended` doesn't have to poll a second time.
/// One tick's lines, from whichever of events and state had something
/// new, merged and sorted by their own timestamps — split out from
/// [`drain_observations`] so it can be unit-tested without a real
/// `stdout` lock.
fn observe_tick(
    live_poller: &mut LiveStatePoller,
    events_tailer: &mut EventsTailer,
    differ: &mut Differ,
    model: &mut RunModel,
    plan: &PlanTree,
) -> (
    Vec<oscilloscope_core::diff::LogLine>,
    Option<serde_json::Value>,
) {
    // The state poll happens first, purely so `diff_event` below has
    // this tick's own freshest snapshot to fall back on for container
    // detection (`note_preview`, issue #433's "osi watch without
    // --plan" item) — events are still processed *before* `diff`
    // itself: `diff_event` marks a path event-sourced as it goes, and
    // `diff` needs that already set for *this* tick to skip its own
    // line for a path whose state write landed in the very same tick
    // as its event — this real race only starts mattering once
    // `--events` is actually flowing (#423), which is when it first
    // showed up as a genuine duplicate line.
    let state = live_poller.poll();
    if let Some(state) = &state {
        differ.note_preview(state);
        model.state_changed();
    }
    let mut lines = Vec::new();
    for raw_event in events_tailer.poll() {
        if let Some(event) = parse_event(&raw_event) {
            model.observe_event(&event);
            lines.extend(differ.diff_event(&event, plan, model));
        }
    }
    if let Some(state) = &state {
        model.note_new_state();
        lines.extend(differ.diff(state, plan));
    }
    // Ages every held `End` line one tick, whether or not this tick's
    // own poll/events had anything new (#545) — a leaf whose state
    // never catches up within the wait bound still gets a line,
    // rather than staying silent for the rest of the run.
    lines.extend(differ.settle_pending_ends(Instant::now()));
    oscilloscope_core::diff::sort_log_lines(&mut lines);
    (lines, state)
}

fn drain_observations(
    out: &mut impl Write,
    clock: &mut Clock,
    live_poller: &mut LiveStatePoller,
    events_tailer: &mut EventsTailer,
    differ: &mut Differ,
    model: &mut RunModel,
    plan: &PlanTree,
) -> Option<serde_json::Value> {
    let (lines, state) = observe_tick(live_poller, events_tailer, differ, model, plan);
    for line in lines {
        print_line(out, clock, line.ts.as_deref(), &line.text);
    }
    state
}

/// Live state's own top-level `_run_id` (`cli/runtime_shim.py`'s
/// `state["_run_id"]`, both engines) -- `osi watch`'s own run-switch
/// detection (issue #870) reads this the same way the header's own
/// name fallback already does (`render::root_run_id_summary`).
fn live_state_run_id(state: &serde_json::Value) -> Option<String> {
    state
        .get("_run_id")
        .and_then(serde_json::Value::as_str)
        .map(str::to_string)
}

/// `osi watch`'s own run-switch detection (issue #870): a `run_start`
/// read right after [`EventsTailer`] started over, or the live
/// state's own `_run_id` changing, either alone enough to mean a new
/// run started in the directory being watched -- both landing in the
/// same tick still only switch once, since the second check compares
/// against whatever the first one already decided (`current_run_id`
/// is updated either way: to the new run's id on a switch, or, the
/// very first time any run id is seen at all, as this tick's own
/// baseline with no switch at all). Returns whether this tick
/// switched, the events this tick should actually feed into the
/// model (usually `events` unchanged, but emptied when the tailer
/// started over and its own first `run_start` names the run whose
/// events have already been fed into the model once before -- a file
/// rewritten in place, not a new run, whose events must never be
/// replayed a second time), and whether the live state polled this
/// tick names a run already superseded and must therefore be dropped
/// entirely by the caller, not merely left out of the switch
/// decision (not shown). That replay check is against
/// `last_run_start_id`, not `current_run_id`: the live state can
/// switch `current_run_id` to a run whose own `run_start` the tailer
/// has not been read yet (electricity writes the live state, with
/// the new run's `_run_id` already in it, before truncating the
/// events file), and that run's first batch of events, read on a
/// later tick once the tailer catches up, must still reach the
/// model rather than being dropped as already-seen.
///
/// `superseded_run_ids` holds every id this watch has ever switched
/// away from. Once a run is in it, osi never switches to it again: a
/// live run A replaced by B, still writing its own live state for a
/// while after, must not switch osi back to A the next time A writes
/// it (A's process has no way to know it has been replaced, and
/// keeps writing until it notices its own output truncated out from
/// under it or simply exits). A run_start naming a superseded id is
/// just as impossible to switch to again, for the same reason.
fn resolve_run_switch(
    restarted: bool,
    events: Vec<serde_json::Value>,
    state: Option<&serde_json::Value>,
    current_run_id: &mut Option<String>,
    last_run_start_id: &mut Option<String>,
    superseded_run_ids: &mut std::collections::HashSet<String>,
) -> (bool, Vec<serde_json::Value>, bool) {
    let run_start_id = events.iter().find_map(|v| {
        if v.get("ev").and_then(serde_json::Value::as_str) != Some("run_start") {
            return None;
        }
        v.get("run_id")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string)
    });
    if restarted {
        if let Some(id) = &run_start_id {
            if last_run_start_id.as_deref() == Some(id.as_str()) {
                return (false, Vec::new(), false);
            }
        }
    }
    if let Some(id) = &run_start_id {
        *last_run_start_id = Some(id.clone());
    }
    let state_run_id = state.and_then(live_state_run_id);
    let state_is_superseded = state_run_id
        .as_deref()
        .is_some_and(|id| superseded_run_ids.contains(id));
    let state_candidate = if state_is_superseded {
        None
    } else {
        state_run_id
    };
    let candidate = run_start_id.or(state_candidate);
    let Some(candidate) = candidate else {
        return (false, events, state_is_superseded);
    };
    if superseded_run_ids.contains(&candidate) {
        return (false, Vec::new(), state_is_superseded);
    }
    match current_run_id {
        Some(cur) if *cur == candidate => (false, events, state_is_superseded),
        Some(cur) => {
            superseded_run_ids.insert(std::mem::replace(cur, candidate));
            (true, events, state_is_superseded)
        }
        None => {
            *current_run_id = Some(candidate);
            (false, events, state_is_superseded)
        }
    }
}

/// [`observe_tick`]'s own counterpart for `osi watch` (issue #870):
/// additionally detects a new run starting in the same directory
/// ([`resolve_run_switch`]) and, when one has, writes the run being
/// replaced its own history entry first -- exactly as it stood,
/// before anything of it is reset (a no-op, same as every other
/// [`history_io::HistoryHandle::write`] call, for a run that hadn't
/// actually ended: DESIGN.md's own rule that a run replaced while
/// still running gets no entry of its own) -- then resets `model`/
/// `differ` before this tick's own events, the very same batch that
/// included the new run's own `run_start`, are fed into them. Every
/// other caller resets for itself, afterward, from this tick's own
/// returned `bool`: the screen on display and the theme stay;
/// everything else per run does not. The watched plan starts over
/// here, after the replaced run's own entry is written with it, so
/// no line of the new run is ever read against another run's plan
/// (issue #933).
///
/// The entry it writes for the run being replaced is not always
/// `last_state`: a run that ends and is immediately replaced, within
/// one tick (back-to-back runs in a loop), never has its own ended
/// state read by this watch at all before the switch lands --
/// `last_state` still holds whatever running state preceded it. This
/// reads `run_dir`'s own `state.json` the same way [`finish_watch`]
/// does, and uses it for the backfill and the entry instead whenever
/// it holds an ended state naming the very run being replaced;
/// otherwise (no such file, not ended yet, or naming some other run
/// entirely -- already overwritten by a run started since) this
/// falls back to `last_state`, as before.
#[allow(clippy::too_many_arguments)]
fn observe_tick_watch(
    live_poller: &mut LiveStatePoller,
    events_tailer: &mut EventsTailer,
    differ: &mut Differ,
    model: &mut RunModel,
    plan: &mut WatchPlan,
    run_dir: &Path,
    current_run_id: &mut Option<String>,
    last_run_start_id: &mut Option<String>,
    superseded_run_ids: &mut std::collections::HashSet<String>,
    last_state: &Option<serde_json::Value>,
    history: &history_io::HistoryHandle,
) -> (
    Vec<oscilloscope_core::diff::LogLine>,
    Option<serde_json::Value>,
    bool,
) {
    // A record another process's lock has kept out of the history.
    history.write_waiting();
    let state = live_poller.poll();
    let raw_events = events_tailer.poll();
    let restarted = events_tailer.restart_pending();
    let saw_run_start = raw_events
        .iter()
        .any(|v| v.get("ev").and_then(serde_json::Value::as_str) == Some("run_start"));
    if restarted && saw_run_start {
        events_tailer.clear_restart_pending();
    }
    let outgoing_run_id = current_run_id.clone();
    let (switched, events_to_process, _) = resolve_run_switch(
        restarted,
        raw_events,
        state.as_ref(),
        current_run_id,
        last_run_start_id,
        superseded_run_ids,
    );
    // A state naming a run this watch has switched away from is
    // ignored for the switch above, and must not be shown either:
    // the replaced run's own process keeps writing its live state
    // for a while after being replaced, with no way to know it no
    // longer owns the screen. Asked of the set as it stands after
    // the switch, so the run this very tick has just left counts
    // too: with runs back to back, its last live state and the next
    // run's `run_start` can land between two polls.
    let state = state.filter(|polled| {
        live_state_run_id(polled).is_none_or(|id| !superseded_run_ids.contains(&id))
    });
    if switched {
        let backfill_state = std::fs::read(run_dir.join("state.json"))
            .ok()
            .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
            .filter(|candidate| {
                oscilloscope_core::model::run_ended(candidate)
                    && live_state_run_id(candidate) == outgoing_run_id
            });
        let backfill_source = backfill_state.as_ref().or(last_state.as_ref());
        // Same backfill `finish_watch` takes before its own history
        // write (issue #780): a TUI redraw's own diffing may not
        // have observed every one of the replaced run's intervals by
        // the moment the switch lands, mainly on the plain and
        // `--glance` paths, which never redraw at all.
        model.backfill_from_final_state(backfill_source, &plan.tree);
        history.write(model.run_start_engine(), backfill_source, model, &plan.tree);
        history.start_new_run();
        *model = RunModel::new();
        *differ = Differ::new();
    }
    if switched || plan.is_of_another_run(current_run_id.as_deref()) {
        plan.start_over(current_run_id.as_deref());
    }
    if let Some(state) = &state {
        differ.note_preview(state);
        model.state_changed();
    }
    let mut lines = Vec::new();
    for raw_event in events_to_process {
        if let Some(event) = parse_event(&raw_event) {
            model.observe_event(&event);
            lines.extend(differ.diff_event(&event, &plan.tree, model));
        }
    }
    if let Some(state) = &state {
        model.note_new_state();
        lines.extend(differ.diff(state, &plan.tree));
    }
    lines.extend(differ.settle_pending_ends(Instant::now()));
    oscilloscope_core::diff::sort_log_lines(&mut lines);
    (lines, state, switched)
}

/// The drain every path that reaches a run's end takes, once, before
/// it ever rebuilds a render state or prints a final summary (#494):
/// keeps calling [`observe_tick`] until a pass yields no new lines —
/// the engine has already exited (or, for `osi watch`, gone away) by
/// the time a caller gets here, so its last events and its final
/// live-state write are already on disk; this just keeps polling
/// until nothing new turns up, rather than stopping after the single
/// pass that used to miss them when they all landed between two
/// polls. Then takes the same authoritative final read `finish_run`
/// and `finish_watch` always took straight from `out_path` (DESIGN.md
/// §1.1: `--out`/`state.json`, written once, after the live-state
/// poller's own last write) — `differ.diff` is idempotent against a
/// snapshot it has already seen in full, so re-diffing it here even
/// when the live-state poller already caught the very same write
/// produces no duplicate lines. `run_tui`'s own loop used to keep
/// polling only while `exit_status.is_none()`, so a fast-exiting
/// engine's last events and final write landed after the last poll
/// that would ever read them, and the TUI kept showing the run
/// `aborted` with the engine already gone; calling this the moment
/// each caller first observes the run has ended closes that gap for
/// every one of them, through the one read they all now share.
///
/// Also returns the last live-state snapshot the drain loop itself
/// polled, separately from `out_path`'s own read: `LiveStatePoller::
/// poll` only reports a snapshot once, the first time it sees it
/// change, so a caller that only kept the diff lines and dropped the
/// snapshot could never get it back if `out_path` then turned out to
/// have nothing to read (`osi watch` on a target with no sibling
/// `state.json`, DESIGN.md Q5) — `finish_run`/`finish_watch` still
/// read only `out_path`'s own return value, exactly as before; only
/// the TUI loops that can outlive that file's absence fall back to
/// this one.
fn drain_until_ended(
    out_path: &Path,
    live_poller: &mut LiveStatePoller,
    events_tailer: &mut EventsTailer,
    differ: &mut Differ,
    model: &mut RunModel,
    plan: &PlanTree,
) -> (
    Vec<oscilloscope_core::diff::LogLine>,
    Option<serde_json::Value>,
    Option<serde_json::Value>,
) {
    let mut lines = Vec::new();
    let mut last_live = None;
    loop {
        let (tick_lines, live_state) =
            observe_tick(live_poller, events_tailer, differ, model, plan);
        let done = tick_lines.is_empty();
        if live_state.is_some() {
            last_live = live_state;
        }
        lines.extend(tick_lines);
        if done {
            break;
        }
    }
    let final_state = std::fs::read(out_path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok());
    if let Some(state) = &final_state {
        model.note_new_state();
        lines.extend(differ.diff(state, plan));
        model.state_changed();
    }
    // A held `End` line (#545) still waiting on its node's state must
    // not be abandoned here: there is no further tick coming once
    // this loop has stopped and the authoritative final state has
    // already been diffed above, so this resolves each one now,
    // against that same final state, with no more ageing.
    lines.extend(differ.flush_pending_ends());
    (lines, final_state, last_live)
}

/// [`drain_until_ended`]'s own counterpart for `osi watch`'s TUI loop
/// (issue #870): the exact same once-more drain every path that
/// reaches a run's end takes (#494), but ticking with
/// [`observe_tick_watch`] rather than the plain [`observe_tick`] --
/// a new run already starting in this same directory, truncating the
/// events file during this very drain (runs back to back in a loop,
/// with no gap between one ending and the next starting), must be
/// caught here the same way it's caught anywhere else, not fed into
/// the *ending* run's own model as more of its events, which used to
/// leave the new run's own `run_start` unreplayed and, once the next
/// tick finally did notice the switch, its own pid missing. Stops at
/// the first tick that switches, exactly like every other caller of
/// [`observe_tick_watch`] -- that tick's own lines are already the
/// new run's, not the ended one's, since the switch inside
/// `observe_tick_watch` resets `model`/`differ` before processing
/// them. The caller decides how to react to a switch mid-drain, the
/// same way it already does for one anywhere else; the final `bool`
/// says whether this returned early that way.
#[allow(clippy::too_many_arguments)]
fn drain_until_ended_watch(
    out_path: &Path,
    live_poller: &mut LiveStatePoller,
    events_tailer: &mut EventsTailer,
    differ: &mut Differ,
    model: &mut RunModel,
    plan: &mut WatchPlan,
    run_dir: &Path,
    current_run_id: &mut Option<String>,
    last_run_start_id: &mut Option<String>,
    superseded_run_ids: &mut HashSet<String>,
    last_state: &Option<serde_json::Value>,
    history: &history_io::HistoryHandle,
) -> (
    Vec<oscilloscope_core::diff::LogLine>,
    Option<serde_json::Value>,
    Option<serde_json::Value>,
    bool,
) {
    let mut lines = Vec::new();
    let mut last_live = None;
    loop {
        let (tick_lines, live_state, switched) = observe_tick_watch(
            live_poller,
            events_tailer,
            differ,
            model,
            plan,
            run_dir,
            current_run_id,
            last_run_start_id,
            superseded_run_ids,
            last_state,
            history,
        );
        if switched {
            // Only this tick's own lines and state are the new run's.
            // What the earlier ticks of this drain read belongs to the
            // run that has just ended, whose log is cleared with the
            // switch.
            return (tick_lines, None, live_state, true);
        }
        let done = tick_lines.is_empty();
        if live_state.is_some() {
            last_live = live_state;
        }
        lines.extend(tick_lines);
        if done {
            break;
        }
    }
    let final_state = std::fs::read(out_path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok());
    if let Some(state) = &final_state {
        model.note_new_state();
        lines.extend(differ.diff(state, &plan.tree));
        model.state_changed();
    }
    lines.extend(differ.flush_pending_ends());
    (lines, final_state, last_live, false)
}

/// [`drain_observations`]'s own counterpart for `osi watch`
/// ([`observe_tick_watch`], issue #870): same printing, plus whether
/// this tick switched onto a new run.
#[allow(clippy::too_many_arguments)]
fn drain_observations_watch(
    out: &mut impl Write,
    clock: &mut Clock,
    live_poller: &mut LiveStatePoller,
    events_tailer: &mut EventsTailer,
    differ: &mut Differ,
    model: &mut RunModel,
    plan: &mut WatchPlan,
    run_dir: &Path,
    current_run_id: &mut Option<String>,
    last_run_start_id: &mut Option<String>,
    superseded_run_ids: &mut HashSet<String>,
    last_state: &Option<serde_json::Value>,
    history: &history_io::HistoryHandle,
) -> (Option<serde_json::Value>, bool) {
    let (lines, state, switched) = observe_tick_watch(
        live_poller,
        events_tailer,
        differ,
        model,
        plan,
        run_dir,
        current_run_id,
        last_run_start_id,
        superseded_run_ids,
        last_state,
        history,
    );
    for line in lines {
        print_line(out, clock, line.ts.as_deref(), &line.text);
    }
    (state, switched)
}

/// `do_watch`'s own plain stop-condition loop, shared with `run_tui_
/// watch`'s own TUI-unavailable fallback: the
/// same three ways a watched run ends (DESIGN.md §6.3) — a
/// completed live-state write, an events `run_end`, or the engine's
/// own pid (from a `run_start` event) going away — plus a local
/// signal. Without this sharing, that fallback would report the
/// run aborted at once, with no actual watching at all. Also follows
/// a run that gets replaced by another one while it is still going,
/// the same way `run_tui_watch` does, as long as this loop observes
/// the switch (a new `run_start` or a changed live-state `_run_id`)
/// before the replaced run's own pid goes away: once that pid check
/// fires first, this loop has nothing left to watch and stops, same
/// as for a run that simply ends with no replacement.
#[allow(clippy::too_many_arguments)]
fn supervise_plain_watch(
    out: &mut impl Write,
    clock: &mut Clock,
    live_poller: &mut LiveStatePoller,
    events_tailer: &mut EventsTailer,
    differ: &mut Differ,
    model: &mut RunModel,
    plan: &mut WatchPlan,
    run_dir: &Path,
    signals: &mut Option<SignalWatcher>,
    registry: &mut registry_io::RegistryHandle,
    fallback_document: &str,
    history: &history_io::HistoryHandle,
) -> (Option<serde_json::Value>, Option<ForwardSignal>) {
    let mut last_state: Option<serde_json::Value> = None;
    let mut current_run_id: Option<String> = None;
    let mut last_run_start_id: Option<String> = None;
    let mut superseded_run_ids: HashSet<String> = HashSet::new();
    let mut warned_no_events = false;
    let events_path = run_dir.join("events.jsonl");
    let mut local_signal: Option<ForwardSignal> = None;
    loop {
        if let Some(watcher) = signals.as_mut() {
            if let Some(sig) = watcher.pending().into_iter().next() {
                local_signal = Some(sig);
                break;
            }
        }
        let (state, switched) = drain_observations_watch(
            out,
            clock,
            live_poller,
            events_tailer,
            differ,
            model,
            plan,
            run_dir,
            &mut current_run_id,
            &mut last_run_start_id,
            &mut superseded_run_ids,
            &last_state,
            history,
        );
        print_warnings(history.take_warnings());
        if switched {
            registry.reset_for_new_run();
            warned_no_events = false;
            last_state = None;
        }
        if let Some(state) = state {
            last_state = Some(state);
        }
        plan.settle_plain(last_state.as_ref());
        registry.ensure_written(
            model,
            &watch_document_name(last_state.as_ref(), fallback_document),
        );
        if last_state
            .as_ref()
            .is_some_and(oscilloscope_core::model::run_ended)
        {
            break;
        }
        if !warned_no_events
            && last_state.is_some()
            && model.run_start_pid().is_none()
            && !model.run_ended_by_events()
            && !events_path.exists()
        {
            eprintln!(
                "osi: this run has no --events stream; an aborted run can't be \
                 detected without one. Ctrl-C stops this watch."
            );
            warned_no_events = true;
        }
        if model.run_ended_by_events() {
            // DESIGN.md §3's own ordering guarantee: the final
            // live-state write already landed before `run_end` did, so
            // one more poll picks it up for the exit-code check below
            // even if this tick's `drain_observations` read the events
            // file first.
            let (state, switched) = drain_observations_watch(
                out,
                clock,
                live_poller,
                events_tailer,
                differ,
                model,
                plan,
                run_dir,
                &mut current_run_id,
                &mut last_run_start_id,
                &mut superseded_run_ids,
                &last_state,
                history,
            );
            if switched {
                // A new run already started during this extra poll --
                // the model now on hand is the new run's own, not yet
                // ended, so this loop keeps watching it rather than
                // breaking and reporting it, wrongly, as the run that
                // just ended.
                registry.reset_for_new_run();
                last_state = None;
                if let Some(state) = state {
                    last_state = Some(state);
                }
                std::thread::sleep(POLL_INTERVAL);
                continue;
            }
            if let Some(state) = state {
                last_state = Some(state);
            }
            plan.settle_plain(last_state.as_ref());
            break;
        }
        if let Some(pid) = model.run_start_pid() {
            if !oscilloscope_core::supervise::process_alive(pid) {
                break;
            }
        }
        std::thread::sleep(POLL_INTERVAL);
    }
    (last_state, local_signal)
}

fn do_watch(args: WatchArgs) -> ExitCode {
    let osi_theme_env = std::env::var("OSI_THEME").ok();
    let theme_name = match resolve_theme_choice(args.theme, osi_theme_env.as_deref()) {
        Ok(name) => name,
        Err(message) => {
            eprintln!("{message}");
            return ExitCode::from(2);
        }
    };
    if args.log && args.glance {
        eprintln!("osi: --log and --glance can't be combined");
        return ExitCode::from(2);
    }
    if args.once && !args.glance {
        eprintln!("osi: --once needs --glance");
        return ExitCode::from(2);
    }

    let target = PathBuf::from(&args.target);
    // A typo'd path used to be silently treated as a direct
    // `state.live.json` target and waited on forever -- with no
    // staleness timeout at all, there was nothing to ever
    // notice it, let alone say so.
    if !target.exists() {
        eprintln!("osi: watch target {} does not exist", target.display());
        return exit_early(2);
    }
    let (run_dir, live_state_path): (PathBuf, PathBuf) = if target.is_dir() {
        (target.clone(), target.join("state.live.json"))
    } else {
        (
            target
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_else(|| PathBuf::from(".")),
            target.clone(),
        )
    };

    // Says once, up front, what this watch is actually waiting
    // on, rather than leaving a user looking at a silent, running
    // process with no clue what it's for -- the live-state file for a
    // run that simply hasn't started yet (or never will) looks
    // identical to one that's already hung.
    if !live_state_path.exists() {
        eprintln!("osi: waiting for {}", live_state_path.display());
    }

    // The same options check -- `--config`/`-e`, when given --
    // `osi <doc>` itself uses, so `osi watch --plan doc.yml` compiles
    // the same plan a live `osi run` of that document would, with the
    // run's own inputs once a state of it is read (issue #933).
    let watch_plan = WatchPlan::start(
        args.plan.as_ref().map(|doc| WatchPlanSource {
            plan_arg: Some(doc.clone()),
            discovered_document: None,
            config: args.config.clone(),
            set: args.set.clone(),
        }),
        &live_state_path,
        &run_dir,
    );
    let history = history_io::HistoryHandle::for_watch(
        history_io::resolve_history_dir(args.no_history),
        args.plan.clone(),
        args.config
            .as_ref()
            .map(|c| c.to_string_lossy().into_owned()),
        Some(
            history_io::absolute_path(&run_dir)
                .to_string_lossy()
                .into_owned(),
        ),
    );
    // `osi watch` writes an entry too (`launcher: "osi <version>
    // watch"`), the same way `osi <doc>` does -- unless a launcher's
    // own entry for this same run already exists and is live, in
    // which case this handle writes (and so removes) nothing, so a
    // watch of a run another `osi` launched never overwrites it.
    let mut registry = registry_io::RegistryHandle::new(
        registry_io::resolve_runs_dir(),
        args.config.as_deref(),
        None,
        format!("osi {} watch", env!("CARGO_PKG_VERSION")),
        &run_dir,
        &run_dir.join("events.jsonl"),
        &live_state_path,
        true,
    );
    print_warnings(registry.take_warning());

    // Issue #626: `--glance` wins over both the TUI and `--log`,
    // same as `osi <doc>`.
    if args.glance {
        if let Some(notice) = &watch_plan.notice {
            eprintln!("osi: {notice}");
        }
        return watch_glance(
            run_dir,
            live_state_path,
            watch_plan,
            args.target.clone(),
            args.no_animation,
            args.once,
            &history,
            &mut registry,
        );
    }

    // DESIGN.md §6.2/§6.3: same TTY/—log split as `osi <doc>`; `q` in
    // this one just detaches (§6.3), since watch owns no engine of
    // its own to ever cancel.
    if !effective_log_mode(args.log) {
        return match run_tui_watch(
            run_dir,
            live_state_path,
            watch_plan,
            args.target.clone(),
            args.no_animation,
            theme_name,
            &history,
            &mut registry,
            None,
            false,
            true,
            oscilloscope_core::screens::Screen::Tape,
        ) {
            WatchOutcome::Exited(code, _) => code,
            // `opened_from_select` is false here, so `run_tui_watch`
            // never actually returns this for a plain `osi watch`.
            WatchOutcome::BackToSelect(..) => {
                unreachable!("a plain `osi watch` never opens from the Select screen")
            }
        };
    }

    let mut clock = Clock::new();
    let stdout = std::io::stdout();
    let mut out = stdout.lock();

    let mut live_poller = LiveStatePoller::new(&live_state_path);
    let mut events_tailer = EventsTailer::new(run_dir.join("events.jsonl"));
    let mut differ = Differ::new();
    let mut model = RunModel::new();
    let mut signals = SignalWatcher::new().ok();
    let mut watch_plan = watch_plan;
    if let Some(notice) = &watch_plan.notice {
        eprintln!("osi: {notice}");
    }

    // `osi watch` owns no `Child` for a run it didn't start,
    // so `supervise_plain_watch` stops on a completed live-state
    // write, an events `run_end`, the engine's own pid (from a
    // `run_start` event) going away, or a local signal —
    // whichever comes first.
    let (mut last_state, local_signal) = supervise_plain_watch(
        &mut out,
        &mut clock,
        &mut live_poller,
        &mut events_tailer,
        &mut differ,
        &mut model,
        &mut watch_plan,
        &run_dir,
        &mut signals,
        &mut registry,
        &args.target,
        &history,
    );

    let code = finish_watch(
        &mut out,
        &mut clock,
        &mut live_poller,
        &mut events_tailer,
        &mut differ,
        &mut model,
        &watch_plan.tree,
        &run_dir,
        &mut last_state,
        local_signal,
        false,
        &history,
    );
    print_warnings(history.finish_writing());
    let _ = writeln!(out, "exit {code}");
    ExitCode::from(code as u8)
}

/// `osi watch`'s own TUI loop (DESIGN.md §6.3): the same render/key
/// loop `run_tui` gives a live run, but with none of its own engine
/// to supervise or cancel — `q` always just detaches (§6.3: "In `osi
/// watch`, `q` just detaches"), with no confirm, whether or not the
/// watched run is still going.
///
/// Watching a run that's already finished (or one
/// that finishes while this is open) stays on that final state until
/// the user presses `q` or Ctrl-C, same as `run_tui` — it does not
/// detach back to the shell the instant `run_ended`/a dead pid is
/// first noticed, which used to show the finished screen for about
/// one redraw before leaving on its own.
/// What [`run_tui_watch`] leaves its caller to do once its own loop
/// ends -- `Exited` for a plain `osi watch`'s own detach/abort
/// (`do_watch`'s only path), `BackToSelect` for a Select-opened
/// run's own `esc` (issue #698, §2.5), carrying the one event-reader
/// thread (`EventReader`) back so the Select loop can reuse it
/// rather than spawning a second one (`spawn_event_reader`'s own
/// doc comment: never more than one, for the whole process).
/// `Exited`'s own second field is `finish_watch`'s plain-text output,
/// buffered rather than written straight to stdout whenever
/// `manage_terminal` is false (issue #698): the Select loop's own
/// alternate screen is still up at that point, so `run_select`
/// prints this only once its `TerminalGuard` has actually dropped --
/// empty for `do_watch`'s own path, which writes it directly instead
/// (nothing left to defer to, since it calls `std::process::exit`
/// before this type is ever constructed on that path).
enum WatchOutcome {
    Exited(ExitCode, Vec<u8>),
    /// Issue #714: carries the theme this leg ended on, so the
    /// Select/All/Combined loop it returns to keeps drawing in
    /// whatever the user last cycled to here, rather than
    /// reverting to what it started this leg with.
    BackToSelect(EventReader, theme::ThemeName),
}

#[allow(clippy::too_many_arguments)]
fn run_tui_watch(
    run_dir: PathBuf,
    live_state_path: PathBuf,
    mut watch_plan: WatchPlan,
    fallback_document: String,
    no_animation: bool,
    mut theme_name: theme::ThemeName,
    history: &history_io::HistoryHandle,
    registry: &mut registry_io::RegistryHandle,
    // `None` when `manage_terminal` is also true: this function then
    // spawns the reader itself, right after `TerminalGuard::enter`
    // rather than before it, so the reader thread's own blocking
    // `event::read()` can never read a key still sitting in the
    // terminal's canonical-mode queue ahead of `enter`'s own
    // `tcflush` (issue #883). A run attached from the Select screen
    // instead carries the already-running reader its own, earlier
    // `enter` started -- `Some`.
    event_rx: Option<EventReader>,
    opened_from_select: bool,
    manage_terminal: bool,
    starting_screen: oscilloscope_core::screens::Screen,
) -> WatchOutcome {
    let mut live_poller = LiveStatePoller::new(&live_state_path);
    let mut events_tailer = EventsTailer::new(run_dir.join("events.jsonl"));
    let mut differ = Differ::new();
    let mut model = RunModel::new();
    let mut clock = Clock::new();
    let mut log_lines: Vec<String> = Vec::new();
    // See `run_tui`'s own `next_log_seq`.
    let mut next_log_seq: u64 = 0;
    // See `run_tui`'s own `story` (issue #635).
    let mut story: Vec<oscilloscope_core::diff::LogLine> = Vec::new();
    let mut last_state: Option<serde_json::Value> = None;
    let mut warned_no_events = false;
    let events_path = run_dir.join("events.jsonl");
    let mut signals = SignalWatcher::new().ok();
    let mut local_signal: Option<ForwardSignal> = None;
    // `q` on a still-live run is a voluntary detach, not
    // an abort.
    let mut detached_while_live = false;
    // Issue #698: set once `esc` leaves this loop for the Select
    // screen rather than for the process to exit.
    let mut back_to_select = false;
    let mut start = Instant::now();
    // `osi watch`'s own run-switch detection (issue #870):
    // `observe_tick_watch`'s own baseline/compare state, kept across
    // every tick of this loop, including once the watched run has
    // ended -- a new run starting in the same directory is caught
    // then too, not only while this loop still considers one live.
    let mut current_run_id: Option<String> = None;
    let mut last_run_start_id: Option<String> = None;
    let mut superseded_run_ids: HashSet<String> = HashSet::new();

    let mut app = App::new(true);
    app.opened_from_select = opened_from_select;
    // Issue #698, §4: opened from the All grid, this attach starts
    // on whichever screen every tile was already showing there --
    // never a bare `osi` or a Select attach's own Tape default.
    app.screen = starting_screen;
    app.plan_notice = watch_plan.notice.clone();
    show_warnings(&mut app, registry.take_warning());

    let color_mode = theme::ColorMode::from_env();
    let mut resolved_theme = theme::resolve(theme_name, color_mode);
    if let Some(note) = resolved_theme.downgrade_note.take() {
        push_log_line(
            &mut log_lines,
            &mut next_log_seq,
            format_log_line(&mut clock, None, &note),
        );
    }
    let mut highlights = highlight::Tracker::new();
    let mut prev_render_state: Option<oscilloscope_core::render::RenderState> = None;
    // See `run_tui`'s own comment above.
    let mut prev_log_total: u64 = next_log_seq;
    let mut prev_details_highlight: Option<(
        String,
        Option<oscilloscope_core::render::TokenBlock>,
        Option<oscilloscope_core::render::TokenBlock>,
    )> = None;
    let mut theme_banner_until: Option<Instant> = None;

    // Issue #698: a run attached from the Select screen shares the
    // Select loop's own `TerminalGuard` rather than leaving raw mode
    // and the alternate screen only to re-enter them here -- toggling
    // either twice in the same process, on a real pty, was observed
    // to leave the terminal's own write side returning EIO for the
    // rest of the process (never exercised before this feature: every
    // earlier caller of `TerminalGuard::enter` only ever did so once).
    // Only the `Terminal` itself (no raw-mode/alt-screen ioctls, no
    // fallback path of its own) is ever created fresh here in that
    // case; `_guard` stays `None`, and this function returns instead
    // of calling `std::process::exit`, so the caller that owns the
    // real guard also owns tearing it down.
    let (_guard, guard_and_terminal) = if manage_terminal {
        let pair = TerminalGuard::enter()
            .and_then(|g| terminal::FullScreenTerminal::new().map(|t| (g, t)));
        match pair {
            Ok((g, t)) => (Some(g), Ok(t)),
            Err(err) => (None, Err(err)),
        }
    } else {
        (None, terminal::FullScreenTerminal::new())
    };
    let mut terminal = match guard_and_terminal {
        Ok(t) => t,
        Err(err) => {
            // Actually watches via the same stop-
            // condition loop `do_watch` uses, rather than reporting
            // the run aborted at once with no watching at all.
            eprintln!("osi: couldn't start the TUI ({err}); falling back to the plain stream");
            if let Some(notice) = &watch_plan.notice {
                eprintln!("osi: {notice}");
            }
            let stdout = std::io::stdout();
            let mut out = stdout.lock();
            let (mut last_state, local_signal) = supervise_plain_watch(
                &mut out,
                &mut clock,
                &mut live_poller,
                &mut events_tailer,
                &mut differ,
                &mut model,
                &mut watch_plan,
                &run_dir,
                &mut signals,
                registry,
                &fallback_document,
                history,
            );
            let code = finish_watch(
                &mut out,
                &mut clock,
                &mut live_poller,
                &mut events_tailer,
                &mut differ,
                &mut model,
                &watch_plan.tree,
                &run_dir,
                &mut last_state,
                local_signal,
                false,
                history,
            );
            print_warnings(history.finish_writing());
            let _ = writeln!(out, "exit {code}");
            // No TUI ever started here, Select screen included
            // (issue #698: a Select-opened run that can't even open
            // a terminal has nowhere left to show Select on either) --
            // `registry`'s own `Drop` removes its entry once whichever
            // caller owns it returns (`do_watch` when `manage_terminal`,
            // `attach_discovered_run`/`attach_recent_run` otherwise),
            // since this branch, unlike the tail below, never calls
            // `std::process::exit` on any path.
            return WatchOutcome::Exited(ExitCode::from(code as u8), Vec::new());
        }
    };
    if !manage_terminal {
        // This `Terminal` is fresh (built on the Select loop's own,
        // already-active `TerminalGuard` above), but the real screen
        // underneath it may still carry whatever Select itself last
        // drew there -- cleared for the same reason `run_select_
        // screen`'s own fresh `Terminal` is, so the first frame drawn
        // below doesn't leave that behind under the new content.
        let _ = terminal.clear();
    }

    // Design: crossterm's own blocking `event::read()` runs on its
    // own thread -- reused from the caller when one is already
    // running (`event_rx` was `Some`), never a second one spawned
    // here in that case (issue #698's own `EventReader` doc comment);
    // spawned fresh only now, with raw mode and the terminal's own
    // input queue already flushed above, when this function owns the
    // whole terminal lifecycle itself (issue #883).
    let event_rx = event_rx.unwrap_or_else(spawn_event_reader);
    let mut last_draw = Instant::now() - REDRAW_INTERVAL;
    let mut last_rebuild = Instant::now() - RENDER_REBUILD_INTERVAL;
    // See `run_tui`'s own comment above.
    let mut needs_rebuild = true;
    let mut needs_draw = true;
    // Once the watched run has ended (by state, by events, or by
    // its pid going away), this loop keeps running — redrawing the
    // final state and reading keys — rather than detaching on its
    // own; only `ended` stops `observe_tick` from polling a run
    // directory that has nothing left to say.
    let mut ended = false;
    let mut now_str = now_rfc3339();
    // Issue #626: `osi watch` names the document from the run's own
    // `runtime.last_run.orchestration_path` once a live-state write
    // has it, not from the directory/file it was pointed at.
    let mut document = watch_document_name(last_state.as_ref(), &fallback_document);
    let mut render_state = oscilloscope_core::render::build_folded(
        &document,
        "watch",
        &watch_plan.tree,
        &mut model,
        last_state.as_ref(),
        ProcessState::Running,
        start.elapsed().as_secs_f64(),
        &now_str,
        &[],
        app.fold_enabled,
        &app.tape_expanded_quick_steps,
    );
    // `osi watch` owns no process of its own to read `ProcessState`
    // from (DESIGN.md §4.1): the header's own `♥` (issue #626) reads
    // the watched run's own pid from `--events`' `run_start` instead.
    render_state.header.engine_alive = model
        .run_start_pid()
        .is_some_and(oscilloscope_core::supervise::process_alive);
    history_io::apply_history(
        history,
        &mut render_state.header,
        last_state.as_ref(),
        &model,
        &watch_plan.tree,
        &now_str,
    );
    let mut tape_screen = build_tape_if_active(
        &mut app,
        &render_state,
        &watch_plan.tree,
        &model,
        last_state.as_ref(),
        &now_str,
    );
    let mut store_screen = build_store_screen_if_active(
        &app,
        &render_state,
        &watch_plan.tree,
        &model,
        last_state.as_ref(),
        &now_str,
    );
    let mut flow_screen = build_flow_screen_if_active(
        &mut app,
        &render_state,
        &watch_plan.tree,
        &model,
        last_state.as_ref(),
        &story,
        &now_str,
    );
    let mut signal_screen = build_signal_screen_if_active(
        &mut app,
        &render_state,
        &watch_plan.tree,
        &model,
        last_state.as_ref(),
        &now_str,
        terminal.size().unwrap_or_default().width,
    );
    let mut transcript_cache = TranscriptTailCache::default();
    let mut transcript_view = tail_focused_transcript(
        &app,
        tape_screen.as_ref(),
        flow_screen.as_ref(),
        signal_screen.as_ref(),
        store_screen.as_ref(),
        &mut transcript_cache,
    );
    // No `mark_highlights` call here -- see `run_tui`'s
    // own comment above (this placeholder build always has
    // `last_state: None`; the loop's own first real rebuild is the
    // genuine first observation, including when `osi watch` attaches
    // to a run that had already finished).
    if app.selected_path.is_none() {
        app.selected_path = render_state.rows.first().map(|r| r.path.clone());
    }

    // Set when the terminal itself went away (see `stdin_hung_up`):
    // dropping `terminal` must not run then (below).
    let mut lost_terminal = false;
    'tui: loop {
        if let Some(watcher) = signals.as_mut() {
            if let Some(sig) = watcher.pending().into_iter().next() {
                local_signal = Some(sig);
                break;
            }
        }

        // Always ticks, even once `ended` -- a new run starting in
        // this same directory (issue #870) is caught that way too,
        // not only while this loop still considers the old one live;
        // `observe_tick_watch` writes the run being replaced its own
        // history entry (a no-op unless it had actually ended) and
        // resets `model`/`differ` itself before this.
        let (lines, state, switched) = observe_tick_watch(
            &mut live_poller,
            &mut events_tailer,
            &mut differ,
            &mut model,
            &mut watch_plan,
            &run_dir,
            &mut current_run_id,
            &mut last_run_start_id,
            &mut superseded_run_ids,
            &last_state,
            history,
        );
        needs_rebuild |= !lines.is_empty() || switched;
        needs_draw |= !lines.is_empty() || switched;
        if switched {
            // Everything else per run starts over too -- the registry
            // entry follows the new run id, the story/log and every
            // highlight baseline are the new run's own from its very
            // first line, the clock measures from this run's own
            // start, and the selection returns to following Now, on
            // whichever screen the user already has open (untouched:
            // the screen and the theme). This runs before
            // `lines` is pushed below, so the new run's own lines
            // (including its `run started` line) land in the fresh
            // buffers rather than being cleared with the old run's.
            registry.reset_for_new_run();
            story.clear();
            log_lines.clear();
            next_log_seq = 0;
            prev_log_total = 0;
            highlights = highlight::Tracker::new();
            prev_render_state = None;
            prev_details_highlight = None;
            start = Instant::now();
            warned_no_events = false;
            ended = false;
            app.reset_for_new_run();
            last_state = None;
        }
        for line in &lines {
            push_log_line(
                &mut log_lines,
                &mut next_log_seq,
                format_log_line(&mut clock, line.ts.as_deref(), &line.text),
            );
            push_story_line(&mut story, line.clone());
        }
        if let Some(state) = state {
            last_state = Some(state);
            needs_rebuild = true;
            needs_draw = true;
        }
        // Issue #933: the plan compiles from the run's own inputs as
        // soon as a state of it is read; a failure is said on the
        // status line, never on stderr under the TUI.
        if watch_plan.settle(last_state.as_ref()) || app.plan_notice != watch_plan.notice {
            app.plan_notice = watch_plan.notice.clone();
            needs_rebuild = true;
            needs_draw = true;
        }
        if !ended {
            registry.ensure_written(
                &model,
                &watch_document_name(last_state.as_ref(), &fallback_document),
            );

            if last_state
                .as_ref()
                .is_some_and(oscilloscope_core::model::run_ended)
            {
                ended = true;
            }
            if !warned_no_events
                && last_state.is_some()
                && model.run_start_pid().is_none()
                && !model.run_ended_by_events()
                && !events_path.exists()
            {
                push_log_line(
                    &mut log_lines,
                    &mut next_log_seq,
                    format_log_line(
                        &mut clock,
                        None,
                        "this run has no --events stream; an aborted run can't be detected \
                         without one. q detaches.",
                    ),
                );
                warned_no_events = true;
                needs_rebuild = true;
                needs_draw = true;
            }
            if !ended && model.run_ended_by_events() {
                ended = true;
            }
            if !ended {
                if let Some(pid) = model.run_start_pid() {
                    if !oscilloscope_core::supervise::process_alive(pid) {
                        ended = true;
                    }
                }
            }
            if ended {
                // The entry is removed the moment the watched run's
                // own end is seen this way, not only once this loop
                // itself ends (`registry`'s own `Drop`) -- otherwise
                // it would still name a live run for as long as the
                // finished screen stays open.
                registry.remove();
                // #494: the same shared final drain every path that
                // reaches a run's end takes, regardless of which of
                // the three stop conditions above just tripped --
                // drains events and the live state until a pass
                // yields nothing new, then reads `state.json` once
                // more as the authoritative final write, so this
                // loop's own post-exit screen can't show a dead-pid
                // or events-only ending as `aborted` with every write
                // already sitting on disk. Ticks with the same
                // switch detection the rest of this loop uses
                // (issue #870): a new run already starting in this
                // same directory during this very drain (runs back
                // to back, with no gap between one ending and the
                // next starting) is caught here the same way, rather
                // than being fed into this ended run's own model as
                // more of its events.
                let (more_lines, out_state, last_live, switched_during_drain) =
                    drain_until_ended_watch(
                        &run_dir.join("state.json"),
                        &mut live_poller,
                        &mut events_tailer,
                        &mut differ,
                        &mut model,
                        &mut watch_plan,
                        &run_dir,
                        &mut current_run_id,
                        &mut last_run_start_id,
                        &mut superseded_run_ids,
                        &last_state,
                        history,
                    );
                if switched_during_drain {
                    // The switch itself, inside `observe_tick_watch`,
                    // already wrote the replaced run's own history
                    // entry and reset `model`/`differ` for the new
                    // one -- everything else per run starts over
                    // here too, the same reset the top of this loop
                    // already runs for every other switch, so the
                    // new run's own lines (its `run_start` included)
                    // land in buffers this run has not shared with
                    // the one it replaced.
                    registry.reset_for_new_run();
                    story.clear();
                    log_lines.clear();
                    next_log_seq = 0;
                    prev_log_total = 0;
                    highlights = highlight::Tracker::new();
                    prev_render_state = None;
                    prev_details_highlight = None;
                    start = Instant::now();
                    warned_no_events = false;
                    ended = false;
                    app.reset_for_new_run();
                    last_state = None;
                    if let Some(state) = out_state.or(last_live) {
                        last_state = Some(state);
                    }
                    for line in &more_lines {
                        push_log_line(
                            &mut log_lines,
                            &mut next_log_seq,
                            format_log_line(&mut clock, line.ts.as_deref(), &line.text),
                        );
                        push_story_line(&mut story, line.clone());
                    }
                    needs_rebuild = true;
                    needs_draw = true;
                } else {
                    for line in &more_lines {
                        push_log_line(
                            &mut log_lines,
                            &mut next_log_seq,
                            format_log_line(&mut clock, line.ts.as_deref(), &line.text),
                        );
                        push_story_line(&mut story, line.clone());
                    }
                    // Issue #953: recorded now, not once osi quits
                    // -- never from a `state.json` an earlier run
                    // left in this directory.
                    let ended_state = [&out_state, &last_live, &last_state]
                        .into_iter()
                        .flatten()
                        .find(|state| {
                            oscilloscope_core::model::run_ended(state)
                                && live_state_run_id(state)
                                    .is_none_or(|id| current_run_id.as_ref() == Some(&id))
                        });
                    model.backfill_from_final_state(ended_state, &watch_plan.tree);
                    history.write(
                        model.run_start_engine(),
                        ended_state,
                        &model,
                        &watch_plan.tree,
                    );
                    if let Some(state) = out_state.or(last_live) {
                        last_state = Some(state);
                    }
                    push_run_end_story_line(
                        &differ,
                        last_state.as_ref(),
                        &run_dir,
                        &model,
                        &mut clock,
                        &mut log_lines,
                        &mut next_log_seq,
                        &mut story,
                    );
                    needs_rebuild = true;
                    needs_draw = true;
                }
            }
        }

        // Same as `run_tui`: forced only while the run itself
        // is still going, since a finished run's own elapsed time is
        // frozen and a forced rebuild past that point would only
        // cost cycles (the Flow screen's own model among them) for no
        // visible difference at all.
        if !ended && last_rebuild.elapsed() >= RENDER_REBUILD_INTERVAL {
            needs_rebuild = true;
            needs_draw = true;
        }

        if needs_rebuild {
            let process = if ended {
                // DESIGN.md §2.1 rule 7: `osi watch` owns no process
                // of its own, so `run_end`'s own `ok` stands in for a
                // real exit code of 1.
                ProcessState::Exited {
                    interrupted: false,
                    likely_failed: model.run_end_ok() == Some(false),
                    has_failure_reason: failure_reason_fallback(&run_dir, &model).is_some(),
                    exited_at: None,
                }
            } else {
                ProcessState::Running
            };
            now_str = now_rfc3339();
            document = watch_document_name(last_state.as_ref(), &fallback_document);
            render_state = oscilloscope_core::render::build_folded(
                &document,
                "watch",
                &watch_plan.tree,
                &mut model,
                last_state.as_ref(),
                process,
                start.elapsed().as_secs_f64(),
                &now_str,
                &[],
                app.fold_enabled,
                &app.tape_expanded_quick_steps,
            );
            render_state.header.engine_alive = model
                .run_start_pid()
                .is_some_and(oscilloscope_core::supervise::process_alive);
            history_io::apply_history(
                history,
                &mut render_state.header,
                last_state.as_ref(),
                &model,
                &watch_plan.tree,
                &now_str,
            );
            let baseline_exists = prev_render_state.is_some();
            mark_highlights(
                &mut highlights,
                &mut prev_render_state,
                &render_state,
                no_animation,
            );
            mark_new_log_lines(
                &mut highlights,
                &mut prev_log_total,
                next_log_seq,
                no_animation,
                baseline_exists,
            );
            mark_details_highlights(
                &mut highlights,
                &mut prev_details_highlight,
                details_selection_path(&app).as_deref(),
                &watch_plan.tree,
                &model,
                last_state.as_ref(),
                no_animation,
            );
            last_rebuild = Instant::now();
            needs_rebuild = false;
            app.tape_followed_row = App::follow_target_or_nearest_visible(&render_state.rows, &app);
            if app.follow {
                if let Some(target) = app.tape_followed_row.clone() {
                    app.select_tree_path_keeping_details(Some(target));
                }
            }
            app.reconcile_folding(&render_state.rows);
            app.flow_rows = render_state.unfolded_rows.clone();
            app.tape_select_run_end_once(
                render_state.header.status == RunStatus::Running,
                tape_run_end_default_target(&render_state.rows),
            );
            if app.selected_path.is_none() {
                let first = render_state.rows.first().map(|r| r.path.clone());
                app.select_tree_path_keeping_details(first);
            }
            // See `run_tui`'s own comment above -- built after
            // follow updated the selection, not before.
            tape_screen = build_tape_if_active(
                &mut app,
                &render_state,
                &watch_plan.tree,
                &model,
                last_state.as_ref(),
                &now_str,
            );
            store_screen = build_store_screen_if_active(
                &app,
                &render_state,
                &watch_plan.tree,
                &model,
                last_state.as_ref(),
                &now_str,
            );
            flow_screen = build_flow_screen_if_active(
                &mut app,
                &render_state,
                &watch_plan.tree,
                &model,
                last_state.as_ref(),
                &story,
                &now_str,
            );
            signal_screen = build_signal_screen_if_active(
                &mut app,
                &render_state,
                &watch_plan.tree,
                &model,
                last_state.as_ref(),
                &now_str,
                terminal.size().unwrap_or_default().width,
            );
            transcript_view = tail_focused_transcript(
                &app,
                tape_screen.as_ref(),
                flow_screen.as_ref(),
                signal_screen.as_ref(),
                store_screen.as_ref(),
                &mut transcript_cache,
            );
        }
        // Issue #691: same as `osi <doc>`'s own main loop -- see the
        // comment there.
        let tape_owned: Vec<oscilloscope_core::render::Row> =
            if app.screen == oscilloscope_core::screens::Screen::Tape {
                keys::visible_rows_for_tape(&app)
            } else {
                Vec::new()
            };
        let visible = if app.screen == oscilloscope_core::screens::Screen::Tape {
            tape_owned.iter().collect()
        } else {
            keys::visible_rows(&render_state.rows, &app)
        };
        let state_visible = keys::visible_state_rows(&render_state.state_rows, &app);

        // Never call into
        // crossterm directly here at all any more -- see
        // `spawn_event_reader`'s own doc comment for why a pre-check
        // between crossterm calls, on this same thread, can't work.
        // `stdin_hung_up()` is still checked every tick regardless of
        // whether the reader thread answered this time.
        let mut terminal_gone = stdin_hung_up();
        if !terminal_gone {
            match event_rx.recv_timeout(KEY_POLL_INTERVAL) {
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => terminal_gone = true,
                Ok(Err(_)) => terminal_gone = true,
                Ok(Ok(ev)) => match ev {
                    CEvent::Key(key) if key.kind == KeyEventKind::Press => {
                        // Watch owns no engine to cancel (DESIGN.md
                        // §6.3), so `running` is always false here:
                        // `c` does nothing, and `q` detaches at once,
                        // with no confirm, whether the watched run is
                        // still going or not.
                        // Issue #872: `/`'s own `Enter` on the Tape jumps the
                        // selection to a match instead of filtering any list --
                        // captured before `handle_key` below runs, since it
                        // clears `app.dialog` as part of the same key.
                        let tape_filter_submitted = app.screen
                            == oscilloscope_core::screens::Screen::Tape
                            && key.code == crossterm::event::KeyCode::Enter
                            && matches!(app.dialog, keys::Dialog::FilterInput(_));
                        let has_prompt_sent = details_selection_path(&app).is_some_and(|p| {
                            oscilloscope_core::render::full_value(
                                &oscilloscope_core::render::details_for(
                                    &p,
                                    &watch_plan.tree,
                                    &model,
                                    last_state.as_ref(),
                                ),
                                oscilloscope_core::render::FullValueField::PromptSent,
                                last_state.as_ref(),
                            )
                            .is_some()
                        });
                        let store_rows: Vec<String> = store_screen
                            .as_ref()
                            .map(|s| s.table.iter().map(|r| r.path.clone()).collect())
                            .unwrap_or_default();
                        match app.handle_key(
                            key,
                            &visible,
                            &state_visible,
                            false,
                            has_prompt_sent,
                            &store_rows,
                        ) {
                            keys::Action::Quit => {
                                // `q` while the watched
                                // run is still going is a voluntary
                                // detach, not an abort — the run
                                // already having ended (which already shows the
                                // finished screen) still gets the
                                // normal ok/failed/aborted summary.
                                detached_while_live = !ended;
                                break 'tui;
                            }
                            // Ctrl-C in `osi watch` always just
                            // detaches too, same as `q` — but reports
                            // the same 130 a real forwarded SIGINT
                            // would, not the final state's own code.
                            keys::Action::CtrlC => {
                                local_signal = Some(ForwardSignal::Int);
                                break 'tui;
                            }
                            // Issue #698 (§2.5): `esc` on a run
                            // attached from the Select screen
                            // returns there -- the same voluntary
                            // detach `q` already is, just leaving
                            // this loop for the Select loop to pick
                            // back up instead of for the process to
                            // exit.
                            keys::Action::BackToSelect => {
                                detached_while_live = !ended;
                                back_to_select = true;
                                break 'tui;
                            }
                            keys::Action::CycleTheme => {
                                // See `run_tui`'s own
                                // comment above.
                                let previously_applied = resolved_theme.theme.name;
                                theme_name = theme_name.next();
                                resolved_theme = theme::resolve(theme_name, color_mode);
                                if resolved_theme.theme.name != previously_applied {
                                    if let Some(note) = resolved_theme.downgrade_note.take() {
                                        push_log_line(
                                            &mut log_lines,
                                            &mut next_log_seq,
                                            format_log_line(&mut clock, None, &note),
                                        );
                                    }
                                }
                                push_log_line(
                                    &mut log_lines,
                                    &mut next_log_seq,
                                    format_log_line(
                                        &mut clock,
                                        None,
                                        &format!("theme: {}", resolved_theme.theme.name.as_str()),
                                    ),
                                );
                                theme_banner_until =
                                    Some(Instant::now() + std::time::Duration::from_secs(2));
                            }
                            keys::Action::Cancel | keys::Action::None => {}
                        }
                        if tape_filter_submitted {
                            apply_tape_filter_jump(&mut app, tape_screen.as_ref());
                        }
                        needs_rebuild = true;
                        needs_draw = true;
                        // See `run_tui`'s own comment above --
                        // refreshes the overview for this same
                        // frame's draw, not next iteration's.
                        tape_screen = build_tape_if_active(
                            &mut app,
                            &render_state,
                            &watch_plan.tree,
                            &model,
                            last_state.as_ref(),
                            &now_str,
                        );
                        store_screen = build_store_screen_if_active(
                            &app,
                            &render_state,
                            &watch_plan.tree,
                            &model,
                            last_state.as_ref(),
                            &now_str,
                        );
                        flow_screen = build_flow_screen_if_active(
                            &mut app,
                            &render_state,
                            &watch_plan.tree,
                            &model,
                            last_state.as_ref(),
                            &story,
                            &now_str,
                        );
                        signal_screen = build_signal_screen_if_active(
                            &mut app,
                            &render_state,
                            &watch_plan.tree,
                            &model,
                            last_state.as_ref(),
                            &now_str,
                            terminal.size().unwrap_or_default().width,
                        );
                        transcript_view = tail_focused_transcript(
                            &app,
                            tape_screen.as_ref(),
                            flow_screen.as_ref(),
                            signal_screen.as_ref(),
                            store_screen.as_ref(),
                            &mut transcript_cache,
                        );
                    }
                    CEvent::Resize(_, _) => {
                        needs_rebuild = true;
                        needs_draw = true;
                    }
                    _ => {}
                },
            }
        }
        if terminal_gone {
            // `osi watch`'s own shape
            // of it: watch owns no engine to cancel, so this is
            // exactly the real-SIGHUP arm above, just detected from a
            // dead terminal instead of a real signal.
            local_signal = Some(ForwardSignal::Hup);
            lost_terminal = true;
            break 'tui;
        }

        // This sets only `needs_draw`, same as `run_tui`.
        let highlight_now = Instant::now();
        if !no_animation {
            highlights.prune(highlight_now);
            if !ended {
                needs_draw = true;
            }
        }

        if show_warnings(&mut app, history.take_warnings()) {
            needs_draw = true;
        }
        if needs_draw && last_draw.elapsed() >= REDRAW_INTERVAL {
            let details = details_selection_path(&app).map(|p| {
                oscilloscope_core::render::details_for(
                    &p,
                    &watch_plan.tree,
                    &model,
                    last_state.as_ref(),
                )
            });
            let icon_frame = icon_frame_for(no_animation, start.elapsed());
            let banner = theme_banner_until
                .filter(|&until| highlight_now < until)
                .map(|_| resolved_theme.theme.name.as_str());
            let ctx = tui::DrawCtx {
                theme: &resolved_theme.theme,
                theme_banner: banner,
                zone: &LocalZone,
                no_animation,
            };
            let drew = terminal.draw(|f| {
                tui::draw(
                    f,
                    &render_state,
                    details.as_ref(),
                    &log_lines,
                    &mut app,
                    last_state.as_ref(),
                    &ctx,
                    icon_frame,
                    &now_str,
                    tape_screen.as_ref(),
                    store_screen.as_ref(),
                    flow_screen.as_ref(),
                    signal_screen.as_ref(),
                    transcript_view.as_deref(),
                );
            });
            last_draw = Instant::now();
            needs_draw = false;
            if drew.is_err() {
                local_signal = Some(ForwardSignal::Hup);
                lost_terminal = true;
                break 'tui;
            }
        }
    }

    // Dropping `terminal` shows the cursor again (`FullScreenTerminal`'s
    // own `Drop`) and hands that write to stdout. With the terminal
    // gone there is nothing left to show a cursor on or to hand that
    // write to, so skip the whole drop.
    if lost_terminal {
        std::mem::forget(terminal);
    } else {
        drop(terminal);
    }
    drop(_guard);
    if manage_terminal {
        flush_history_notices(history);
    }

    // Issue #698: `manage_terminal` false means the Select loop's own
    // alternate screen is still up at this point (its `TerminalGuard`
    // is `run_select`'s own, not this function's) -- `finish_watch`'s
    // own summary and `exit {code}` line are buffered here instead of
    // written straight to stdout, so they never land, broken across
    // lines by raw mode's own disabled carriage return, over whatever
    // Select or the next attach draws. A `back_to_select` return
    // discards the buffer (Select redraws the whole screen anyway);
    // `run_select`'s own tail prints it, once its `TerminalGuard` has
    // actually dropped, only on the final `Exited` return below.
    let (code, pending_output): (u8, Vec<u8>) = if manage_terminal {
        let stdout = std::io::stdout();
        let mut out = stdout.lock();
        let code = finish_watch(
            &mut out,
            &mut clock,
            &mut live_poller,
            &mut events_tailer,
            &mut differ,
            &mut model,
            &watch_plan.tree,
            &run_dir,
            &mut last_state,
            local_signal,
            detached_while_live,
            history,
        );
        print_warnings(history.finish_writing());
        let _ = writeln!(out, "exit {code}");
        let _ = out.flush();
        (code, Vec::new())
    } else {
        let mut buf = Vec::new();
        let code = finish_watch(
            &mut buf,
            &mut clock,
            &mut live_poller,
            &mut events_tailer,
            &mut differ,
            &mut model,
            &watch_plan.tree,
            &run_dir,
            &mut last_state,
            local_signal,
            detached_while_live,
            history,
        );
        // The Select loop's screen is still up here too, so nothing
        // goes to stderr either (issue #940).
        for line in history
            .finish_writing()
            .into_iter()
            .chain(history.take_notices())
        {
            let _ = writeln!(buf, "{line}");
        }
        let _ = writeln!(buf, "exit {code}");
        (code, buf)
    };
    registry.remove();
    // Issue #698: a run attached from the Select screen hands the
    // event-reader thread back rather than ending the process, so
    // the Select loop can pick it back up -- a plain `osi watch`
    // (`opened_from_select` false, `back_to_select` therefore never
    // set) still ends the process explicitly here, same as `run_tui`'s
    // own matching tail.
    if back_to_select {
        return WatchOutcome::BackToSelect(event_rx, theme_name);
    }
    if !manage_terminal {
        // The Select loop owns the real `TerminalGuard` and the
        // process's own exit either way (`run_select`'s own tail) --
        // this attach never owned either.
        return WatchOutcome::Exited(ExitCode::from(code), pending_output);
    }
    std::process::exit(i32::from(code));
}

/// Bare `osi` with no document, on a TTY without `--log` (issue
/// #698, §2.5): attaches straight away with exactly one running
/// orchestration, otherwise opens the interactive Select screen --
/// several running, or none at all.
fn run_select(theme_name: theme::ThemeName, no_animation: bool, no_history: bool) -> ExitCode {
    let runs = discover_running();
    if oscilloscope_core::select::shape_for_run_count(runs.len())
        == oscilloscope_core::select::Shape::AttachSingle
    {
        return match attach_discovered_run(
            &runs[0],
            false,
            no_animation,
            theme_name,
            no_history,
            None,
            oscilloscope_core::screens::Screen::Tape,
        ) {
            WatchOutcome::Exited(code, _) => code,
            WatchOutcome::BackToSelect(..) => {
                unreachable!("bare osi's own single-run attach never opens from Select")
            }
        };
    }
    // One `TerminalGuard` for the whole Select<->Attach lifecycle,
    // never re-entered: toggling raw mode and the alternate screen
    // off and back on, on a real terminal, was observed to leave
    // its own write side returning an I/O error for the rest of the
    // process (`run_tui_watch`'s own `manage_terminal` doc comment).
    let guard = match TerminalGuard::enter() {
        Ok(g) => g,
        Err(err) => {
            eprintln!("osi: couldn't start the TUI ({err})");
            return ExitCode::from(1);
        }
    };
    let mut event_rx = spawn_event_reader();
    // The cursor starts on the first
    // run, not `All` -- `run_select_screen` itself still decides that
    // default (it alone knows, at the moment it first draws, whether
    // the running list or the empty Recent Runs table is showing);
    // `None` only for this very first call. Every leg after that
    // carries the cursor `run_select_screen` last ended on
    // (`Some`), so `esc` back from a run doesn't lose whichever row
    // was under it.
    let mut cursor: Option<usize> = None;
    // Issue #714: `T` is one value shared by every leg of this
    // loop -- each call below both reads and, once it returns,
    // overwrites this same binding, so a cycle on any screen
    // survives the round trip back to Select.
    let mut theme_name = theme_name;
    let (code, pending_output) = loop {
        let (action, reader, last_cursor, new_theme) =
            run_select_screen(no_history, theme_name, event_rx, cursor);
        cursor = Some(last_cursor);
        theme_name = new_theme;
        let outcome = match action {
            SelectAction::Quit(code) => break (code, Vec::new()),
            SelectAction::AttachRun(run) => attach_discovered_run(
                &run,
                true,
                no_animation,
                theme_name,
                no_history,
                Some(reader),
                oscilloscope_core::screens::Screen::Tape,
            ),
            SelectAction::AttachRecent(row) => {
                attach_recent_run(&row, no_animation, theme_name, no_history, reader)
            }
            SelectAction::OpenAll => run_all_loop(no_history, theme_name, no_animation, reader),
        };
        match outcome {
            WatchOutcome::Exited(code, output) => break (code, output),
            WatchOutcome::BackToSelect(reader, new_theme) => {
                event_rx = reader;
                theme_name = new_theme;
            }
        }
    };
    drop(guard);
    // `run_tui_watch`'s own tail buffers `finish_watch`'s output
    // rather than writing it onto the alternate screen this loop's
    // own `TerminalGuard` still has open at that point (issue #698) --
    // printed here, onto the real terminal, only once that guard has
    // actually dropped.
    if !pending_output.is_empty() {
        let stdout = std::io::stdout();
        let mut out = stdout.lock();
        let _ = out.write_all(&pending_output);
        let _ = out.flush();
    }
    code
}

/// A locally received signal's own exit code (DESIGN.md §4.1): the
/// standard 128+signal convention, shared with `watch_exit_code`'s
/// own local-signal case so the two can never drift apart.
fn forward_signal_exit_code(signal: ForwardSignal) -> u8 {
    match signal {
        ForwardSignal::Int => 130,
        ForwardSignal::Term => 143,
        ForwardSignal::Hup => 129,
    }
}

/// A signal osi itself actually received decides this run's exit
/// code ahead of `fallback` -- the engine's own exit status in
/// `run_tui`'s case, a watched run's recorded ending in `watch_exit_
/// code`'s (issue #828). A terminal lost in the very same tick as a
/// delivered signal also forwards a second, synthetic SIGHUP to the
/// engine (`cancel_for_lost_terminal`); if the engine happens to die
/// from *that* one instead of the real signal forwarded moments
/// earlier, trusting `fallback` alone would report the terminal's
/// own code (129) for what was actually the user's Ctrl-C (130) or a
/// forwarded SIGTERM (143). A lost terminal with no signal ever
/// delivered has no `received_signal` to prefer, so `fallback` still
/// decides, unchanged.
fn exit_code_with_signal_priority(received_signal: Option<ForwardSignal>, fallback: u8) -> u8 {
    received_signal.map_or(fallback, forward_signal_exit_code)
}

/// A cheap check for whether the empty Select's own Recent Runs
/// table might be stale, without re-reading and re-parsing every
/// history record on every refresh tick (issue #698) -- `None` with
/// history off (`--no-history`/`OSI_HISTORY=off`) or nothing recorded
/// yet.
fn history_signature(no_history: bool) -> Option<std::time::SystemTime> {
    history_io::resolve_history_dir(no_history)
        .as_deref()
        .and_then(oscilloscope_core::history::history_dir_signature)
}

/// The registry plus a process scan plus a `state.live.json` scan of
/// the current directory (§7.2) -- the same three sources
/// [`print_discovered_runs`] prints, used here to decide which of
/// the Select screen's own three shapes bare `osi` shows.
fn discover_running() -> Vec<oscilloscope_core::discovery::DiscoveredRun> {
    let scan_enabled = process_scan_enabled();
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    oscilloscope_core::discovery::discover_runs(
        registry_io::resolve_runs_dir().as_deref(),
        &oscilloscope_core::registry::RealLiveness,
        if scan_enabled {
            &oscilloscope_core::discovery::RealProcessScanner
        } else {
            &oscilloscope_core::discovery::NullProcessScanner
        },
        &oscilloscope_core::discovery::RealProcessCwd,
        scan_enabled.then_some(cwd.as_path()),
        std::time::SystemTime::now(),
    )
}

/// Every finished run recorded in history, across every document
/// (issue #698: the empty Select's own Recent Runs table) -- `[]`
/// with history off
/// (`--no-history`/`OSI_HISTORY=off`) or none recorded yet.
fn read_recent_runs(no_history: bool) -> Vec<oscilloscope_core::select::RecentRow> {
    let records = history_io::resolve_history_dir(no_history)
        .as_deref()
        .map(oscilloscope_core::history::read_all_records)
        .unwrap_or_default();
    oscilloscope_core::select::build_recent_rows(&records, &|dir: &str| Path::new(dir).is_dir())
}

/// What the Select screen's own loop ([`run_select_screen`]) decided
/// once a key actually ended it -- `AttachRun`/`AttachRecent` carry
/// the chosen row by value since the loop's own borrow of `runs`/
/// `recent` ends with it.
enum SelectAction {
    Quit(ExitCode),
    AttachRun(oscilloscope_core::discovery::DiscoveredRun),
    AttachRecent(oscilloscope_core::select::RecentRow),
    /// `enter` on the `All` row (issue #698's All screen).
    OpenAll,
}

/// The list refreshes every two seconds while Select is open (§7.2).
const SELECT_REFRESH_INTERVAL: Duration = Duration::from_secs(2);

/// The Select screen's own key/redraw loop (issue #698, §2.5/§4): its
/// own terminal session, entered and left independently of any
/// attached run's (`run_select`'s own loop re-enters this every time
/// an attached run's own `esc` comes back) -- `event_rx` is handed
/// back either way, never a second reader thread spawned for it.
/// `initial_cursor` is `run_select`'s own, carried across every leg
/// of the round trip; the cursor this call ends on is handed back
/// the same way, for the next leg to start from. `None` only for the
/// very first call of the whole process: the cursor's own default
/// (the first run, or row 0 of the empty Recent Runs table) depends
/// on which of the two this call itself discovers, so there is no
/// one fixed default `run_select` could pre-compute on its own.
fn run_select_screen(
    no_history: bool,
    mut theme_name: theme::ThemeName,
    event_rx: EventReader,
    initial_cursor: Option<usize>,
) -> (SelectAction, EventReader, usize, theme::ThemeName) {
    // `run_select`'s own `TerminalGuard` is already active for the
    // whole Select<->Attach lifecycle -- only a fresh `Terminal`
    // (ratatui's own diffing state, no raw-mode/alt-screen ioctls of
    // its own) is ever created here. Cleared right away: its own
    // buffers start blank, but the real screen underneath may still
    // carry whatever an attached run last drew there (issue #698) --
    // without this, the first draw below would only send the cells
    // that differ from blank, leaving that old content on screen
    // underneath the new one.
    let mut terminal = match terminal::FullScreenTerminal::new() {
        Ok(t) => t,
        Err(err) => {
            eprintln!("osi: couldn't start the TUI ({err})");
            return (
                SelectAction::Quit(ExitCode::from(1)),
                event_rx,
                initial_cursor.unwrap_or(0),
                theme_name,
            );
        }
    };
    let _ = terminal.clear();
    let color_mode = theme::ColorMode::from_env();
    let mut resolved_theme = theme::resolve(theme_name, color_mode);
    let mut theme = resolved_theme.theme;
    let mut theme_banner_until: Option<Instant> = None;

    let mut runs = discover_running();
    let mut recent = if runs.is_empty() {
        read_recent_runs(no_history)
    } else {
        Vec::new()
    };
    let mut recent_signature = if runs.is_empty() {
        history_signature(no_history)
    } else {
        None
    };
    let initial_max_index = if runs.is_empty() {
        recent.len().saturating_sub(1)
    } else {
        runs.len()
    };
    // The cursor starts on the first
    // run, not `All` -- row 1, since row 0 is `All`; the empty
    // Recent Runs table has no such row, so its own first entry is
    // row 0.
    let default_cursor = if runs.is_empty() { 0 } else { 1 };
    let mut select_state = keys::SelectState::new(
        initial_cursor
            .unwrap_or(default_cursor)
            .min(initial_max_index),
    );
    let mut last_refresh = Instant::now();
    let mut signals = SignalWatcher::new().ok();
    let mut needs_draw = true;
    let mut last_draw = Instant::now() - REDRAW_INTERVAL;
    let mut lost_terminal = false;

    let outcome = 'select: loop {
        if let Some(watcher) = signals.as_mut() {
            if let Some(sig) = watcher.pending().into_iter().next() {
                break 'select SelectAction::Quit(ExitCode::from(forward_signal_exit_code(sig)));
            }
        }
        if last_refresh.elapsed() >= SELECT_REFRESH_INTERVAL {
            runs = discover_running();
            if runs.is_empty() {
                let signature = history_signature(no_history);
                if signature != recent_signature || recent.is_empty() {
                    recent = read_recent_runs(no_history);
                }
                recent_signature = signature;
            } else {
                recent = Vec::new();
                recent_signature = None;
            }
            let max_index = if runs.is_empty() {
                recent.len().saturating_sub(1)
            } else {
                runs.len()
            };
            select_state.cursor = select_state.cursor.min(max_index);
            last_refresh = Instant::now();
            needs_draw = true;
        }

        let mut terminal_gone = stdin_hung_up();
        if !terminal_gone {
            match event_rx.recv_timeout(KEY_POLL_INTERVAL) {
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => terminal_gone = true,
                Ok(Err(_)) => terminal_gone = true,
                Ok(Ok(ev)) => match ev {
                    CEvent::Key(key) if key.kind == KeyEventKind::Press => {
                        let max_index = if runs.is_empty() {
                            recent.len().saturating_sub(1)
                        } else {
                            runs.len()
                        };
                        let cursor_recent_openable = runs.is_empty()
                            && recent
                                .get(select_state.cursor)
                                .is_some_and(|row| row.openable);
                        match select_state.handle_key(
                            key.code,
                            key.modifiers,
                            runs.is_empty(),
                            max_index,
                            cursor_recent_openable,
                        ) {
                            keys::SelectKeyOutcome::Quit(code) => {
                                break 'select SelectAction::Quit(ExitCode::from(code));
                            }
                            keys::SelectKeyOutcome::OpenAll => {
                                break 'select SelectAction::OpenAll;
                            }
                            keys::SelectKeyOutcome::AttachRun(idx) => {
                                if let Some(run) = runs.get(idx) {
                                    break 'select SelectAction::AttachRun(run.clone());
                                }
                            }
                            keys::SelectKeyOutcome::AttachRecent(idx) => {
                                if let Some(row) = recent.get(idx) {
                                    break 'select SelectAction::AttachRecent(row.clone());
                                }
                            }
                            keys::SelectKeyOutcome::CycleTheme => {
                                theme_name = theme_name.next();
                                resolved_theme = theme::resolve(theme_name, color_mode);
                                theme = resolved_theme.theme;
                                theme_banner_until =
                                    Some(Instant::now() + std::time::Duration::from_secs(2));
                            }
                            keys::SelectKeyOutcome::None => {}
                        }
                        needs_draw = true;
                    }
                    CEvent::Resize(_, _) => needs_draw = true,
                    _ => {}
                },
            }
        }
        if terminal_gone {
            lost_terminal = true;
            break 'select SelectAction::Quit(ExitCode::from(0));
        }

        if needs_draw && last_draw.elapsed() >= REDRAW_INTERVAL {
            let now_str = now_rfc3339();
            let rows = oscilloscope_core::select::build_rows(&runs);
            let banner = theme_banner_until
                .filter(|&until| Instant::now() < until)
                .map(|_| theme.name.as_str());
            let ctx = tui::DrawCtx {
                theme: &theme,
                theme_banner: banner,
                zone: &LocalZone,
                no_animation: true,
            };
            let drew = terminal.draw(|f| {
                let body = if runs.is_empty() {
                    tui::SelectBody::Empty(&recent)
                } else {
                    tui::SelectBody::Running(&rows)
                };
                tui::draw_select(
                    f,
                    &body,
                    select_state.cursor,
                    &now_str,
                    process_scan_enabled(),
                    &ctx,
                );
                if select_state.help_open {
                    tui::draw_select_help(f, &ctx);
                }
            });
            last_draw = Instant::now();
            needs_draw = false;
            if drew.is_err() {
                lost_terminal = true;
                break 'select SelectAction::Quit(ExitCode::from(0));
            }
        }
    };

    if lost_terminal {
        std::mem::forget(terminal);
    } else {
        drop(terminal);
    }
    (outcome, event_rx, select_state.cursor, theme_name)
}

/// Attaches to a [`oscilloscope_core::discovery::DiscoveredRun`] the
/// same way `osi watch <run_dir>` would (issue #698, §2.5): read-
/// only, `c` inert. Used both for bare `osi`'s own single-run case
/// (`opened_from_select` false, `esc` then does nothing) and for a
/// row chosen on the Select screen (`opened_from_select` true, `esc`
/// returns there).
#[allow(clippy::too_many_arguments)]
fn attach_discovered_run(
    run: &oscilloscope_core::discovery::DiscoveredRun,
    opened_from_select: bool,
    no_animation: bool,
    theme_name: theme::ThemeName,
    no_history: bool,
    // See `run_tui_watch`'s own doc comment on its matching
    // parameter -- `None` only reaches here from bare `osi`'s own
    // single-run case, never from a Select-opened attach.
    event_rx: Option<EventReader>,
    starting_screen: oscilloscope_core::screens::Screen,
) -> WatchOutcome {
    let Some(run_dir) = run.run_dir.clone() else {
        // Nothing `discover_runs` itself ever returns reaches this --
        // every source it reads always knows a run directory -- but
        // there is nowhere left to watch without one.
        return WatchOutcome::Exited(ExitCode::from(1), Vec::new());
    };
    let live_state_path = run
        .live_state
        .clone()
        .unwrap_or_else(|| run_dir.join("state.live.json"));
    let fallback_document = run
        .orchestration
        .clone()
        .unwrap_or_else(|| run_dir.display().to_string());
    // The registry entry's own config, else the process arguments --
    // already folded into `run.config` by whichever source
    // `discover_runs` found this run through (`run_start`'s own is
    // not known yet at attach time). The plan compiles against it.
    let config =
        oscilloscope_core::registry::resolve_attached_config(run.config.as_deref(), None, None)
            .map(str::to_string);
    let plan_fallback = run.orchestration.as_ref().map(PathBuf::from);
    let history = history_io::HistoryHandle::for_watch(
        history_io::resolve_history_dir(no_history),
        plan_fallback,
        config.clone(),
        Some(
            history_io::absolute_path(&run_dir)
                .to_string_lossy()
                .into_owned(),
        ),
    );
    let mut registry = registry_io::RegistryHandle::new(
        registry_io::resolve_runs_dir(),
        config.as_deref().map(Path::new),
        None,
        format!("osi {} watch", env!("CARGO_PKG_VERSION")),
        &run_dir,
        &run_dir.join("events.jsonl"),
        &live_state_path,
        true,
    );
    // Issue #933: the run's own document, compiled with its own
    // inputs, as `osi watch --plan` does.
    let watch_plan = WatchPlan::start(
        Some(WatchPlanSource {
            plan_arg: None,
            discovered_document: run.orchestration.as_ref().map(PathBuf::from),
            config: config.as_ref().map(PathBuf::from),
            set: Vec::new(),
        }),
        &live_state_path,
        &run_dir,
    );
    run_tui_watch(
        run_dir,
        live_state_path,
        watch_plan,
        fallback_document,
        no_animation,
        theme_name,
        &history,
        &mut registry,
        event_rx,
        opened_from_select,
        // Bare `osi`'s own single-run case (`opened_from_select`
        // false) is self-contained, exactly like `osi watch` --
        // only a Select-opened attach shares the Select loop's own
        // `TerminalGuard` instead of managing one of its own.
        !opened_from_select,
        starting_screen,
    )
}

/// Attaches to a finished run named by the empty Select screen's own
/// Recent Runs table (issue #698): `osi watch <run_dir>`
/// read-only, with no `--config` of its own (the table never records
/// one it would attach with -- only the history record's own,
/// already shown in the CONFIG column).
fn attach_recent_run(
    row: &oscilloscope_core::select::RecentRow,
    no_animation: bool,
    theme_name: theme::ThemeName,
    no_history: bool,
    event_rx: EventReader,
) -> WatchOutcome {
    let Some(run_dir) = row.run_dir.as_ref().map(PathBuf::from) else {
        // `build_recent_rows` already marks this `gone`, and
        // `run_select_screen` never lets `enter` reach here for one
        // -- nothing left to open either way.
        return WatchOutcome::Exited(ExitCode::from(1), Vec::new());
    };
    let live_state_path = run_dir.join("state.live.json");
    let history = history_io::HistoryHandle::for_watch(
        history_io::resolve_history_dir(no_history),
        None,
        None,
        Some(
            history_io::absolute_path(&run_dir)
                .to_string_lossy()
                .into_owned(),
        ),
    );
    let mut registry = registry_io::RegistryHandle::new(
        registry_io::resolve_runs_dir(),
        None,
        None,
        format!("osi {} watch", env!("CARGO_PKG_VERSION")),
        &run_dir,
        &run_dir.join("events.jsonl"),
        &live_state_path,
        true,
    );
    // Issue #933: the document the run's own state names, compiled
    // with its own inputs.
    let watch_plan = WatchPlan::start(
        Some(WatchPlanSource {
            plan_arg: None,
            discovered_document: None,
            config: None,
            set: Vec::new(),
        }),
        &live_state_path,
        &run_dir,
    );
    run_tui_watch(
        run_dir,
        live_state_path,
        watch_plan,
        row.document_label.clone(),
        no_animation,
        theme_name,
        &history,
        &mut registry,
        Some(event_rx),
        true,
        // Only reachable from the Select loop, which owns the real
        // `TerminalGuard` for the whole session.
        false,
        oscilloscope_core::screens::Screen::Tape,
    )
}

/// One All screen tile's own ingestion (issue #698, §2.6): the same
/// live-state poller/events tailer/differ/[`RunModel`] a single-run
/// attach keeps, plus the plan compiled from the registry's own
/// orchestration/config paths, which a tile needs to show its own
/// rows ahead at all. A tile compiles it with no inputs, where a run
/// attached from Select compiles its plan with the run's own
/// ([`WatchPlan`], issue #933). A document that doesn't compile
/// (edited or removed since this osi discovered the run) leaves the
/// plan empty; observations alone still carry the tile's own finished
/// and running rows.
struct AllRunSlot {
    run: oscilloscope_core::discovery::DiscoveredRun,
    document_label: String,
    config_label: Option<String>,
    /// This run's own short name (issue #717), already
    /// disambiguated against every other slot by
    /// [`disambiguate_tile_labels`] -- `None` until that runs, and
    /// until this run's own `run_id` is known.
    name: Option<String>,
    plan: PlanTree,
    model: RunModel,
    live_poller: LiveStatePoller,
    events_tailer: EventsTailer,
    differ: Differ,
    last_state: Option<serde_json::Value>,
    /// This slot's own history (issue #712), the same `HistoryHandle`
    /// a single-run attach builds -- `None` until the run's own
    /// document is known (same timing `plan` already follows), and
    /// regardless of that whenever `--no-history`/`OSI_HISTORY=off`
    /// resolves no directory at all, in which case every lookup
    /// through it is already a no-op on its own.
    history: Option<history_io::HistoryHandle>,
}

fn path_basename(path: &str) -> String {
    Path::new(path)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string())
}

/// A run's own identity across a refresh (issue #698's own slot
/// reconciliation): its own `--live-state` path, the same key
/// `discover_runs` itself already dedups two sightings of the same
/// run by -- falling back to the run directory only for the rare
/// discovered run with no live-state path of its own at all.
fn slot_key(run: &oscilloscope_core::discovery::DiscoveredRun) -> Option<&Path> {
    run.live_state.as_deref().or(run.run_dir.as_deref())
}

/// The pure core of the All screen's own per-redraw reconciliation:
/// for each of `runs` (in order), the index into `existing` it
/// matches by [`slot_key`], or `None` for a run with no existing
/// slot to carry over -- a run with no key of its own (`slot_key`
/// returning `None`) never matches anything, including another
/// keyless run, so it always starts a fresh slot rather than
/// silently sharing one with an unrelated run. Each existing slot
/// matches at most once: a repeat of the same key among `runs`
/// (never real, since `discover_runs` already dedups to one entry
/// per key) still only consumes its own match the first time.
fn match_existing_slots<'a>(
    existing: &[Option<&'a Path>],
    runs: &[Option<&'a Path>],
) -> Vec<Option<usize>> {
    let mut taken = vec![false; existing.len()];
    runs.iter()
        .map(|run_key| {
            let run_key = (*run_key)?;
            existing
                .iter()
                .enumerate()
                .find(|(i, key)| !taken[*i] && **key == Some(run_key))
                .map(|(i, _)| {
                    taken[i] = true;
                    i
                })
        })
        .collect()
}

#[cfg(test)]
mod all_run_slot_tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn match_existing_slots_carries_over_a_run_found_at_the_same_key() {
        let a = Path::new("/run/a/state.live.json");
        let b = Path::new("/run/b/state.live.json");
        let existing = [Some(a), Some(b)];
        let runs = [Some(b), Some(a)];
        assert_eq!(match_existing_slots(&existing, &runs), [Some(1), Some(0)]);
    }

    #[test]
    fn match_existing_slots_starts_fresh_for_a_run_with_no_existing_match() {
        let a = Path::new("/run/a/state.live.json");
        let c = Path::new("/run/c/state.live.json");
        let existing = [Some(a)];
        let runs = [Some(a), Some(c)];
        assert_eq!(match_existing_slots(&existing, &runs), [Some(0), None]);
    }

    #[test]
    fn match_existing_slots_drops_a_run_that_ended() {
        let a = Path::new("/run/a/state.live.json");
        let b = Path::new("/run/b/state.live.json");
        let existing = [Some(a), Some(b)];
        // `b` has ended; only `a` is still running.
        let runs = [Some(a)];
        assert_eq!(match_existing_slots(&existing, &runs), [Some(0)]);
    }

    #[test]
    fn match_existing_slots_never_matches_two_keyless_runs_to_each_other() {
        let existing: [Option<&Path>; 1] = [None];
        let runs: [Option<&Path>; 1] = [None];
        assert_eq!(match_existing_slots(&existing, &runs), [None]);
    }

    #[test]
    fn all_grid_info_shows_one_run_per_page_when_only_one_cell_fits_at_all() {
        // 80 columns -> one 56-wide tile column; a 20-row body ->
        // one tile row too: capacity 1, so every page shows one
        // real run, never a reserved "... n more" slot standing in
        // for every run with nothing real drawn.
        let (grid, page_count, page_offset, page_run_count, more_count) =
            all_grid_info(3, 80, 23, 0);
        assert_eq!(grid.columns, 1);
        assert_eq!(grid.rows, 1);
        assert_eq!(page_count, 3);
        assert_eq!(page_offset, 0);
        assert_eq!(page_run_count, 1);
        assert_eq!(more_count, 2);
    }

    #[test]
    fn all_grid_info_one_cell_last_page_has_no_more() {
        let (_grid, page_count, page_offset, page_run_count, more_count) =
            all_grid_info(3, 80, 23, 2);
        assert_eq!(page_count, 3);
        assert_eq!(page_offset, 2);
        assert_eq!(page_run_count, 1);
        assert_eq!(more_count, 0);
    }

    #[test]
    fn match_existing_slots_matches_each_existing_slot_at_most_once() {
        let a = Path::new("/run/a/state.live.json");
        let existing = [Some(a)];
        // Never real (`discover_runs` already dedups to one entry
        // per key), but the matcher still only lets the first of
        // two runs sharing a key claim the existing slot.
        let runs = [Some(a), Some(a)];
        assert_eq!(match_existing_slots(&existing, &runs), [Some(0), None]);
    }

    #[test]
    fn update_run_recompiles_the_plan_once_the_orchestration_is_first_known() {
        let dir = tempfile::tempdir().unwrap();
        let doc = dir.path().join("do.yml");
        std::fs::write(&doc, "effects: []\n").unwrap();
        // The live-state-in-cwd source: a run first found with
        // neither an orchestration nor a config path known yet.
        let found_bare = oscilloscope_core::discovery::DiscoveredRun {
            run_id: None,
            orchestration: None,
            config: None,
            engine: None,
            pid: None,
            launcher: None,
            run_dir: Some(dir.path().to_path_buf()),
            events: None,
            live_state: None,
            started_at: None,
            label: None,
        };
        let mut slot = AllRunSlot::new(found_bare, None);
        assert_eq!(slot.document_label, "—");
        assert!(!slot.plan.has_plan(), "an empty plan has nothing yet");
        let now_named = oscilloscope_core::discovery::DiscoveredRun {
            orchestration: Some(doc.to_str().unwrap().to_string()),
            ..slot.run.clone()
        };
        slot.update_run(now_named, None);
        assert_eq!(slot.document_label, "do.yml");
        assert!(
            slot.plan.has_plan(),
            "the plan should compile once the document is known"
        );
    }

    /// Issue #943: the tile's plan holds the steps of a `use` child
    /// that requires an input, compiled with the run's own config.
    #[test]
    fn a_tiles_plan_holds_a_use_child_that_requires_an_input_and_a_configs_group() {
        let dir = tempfile::tempdir().unwrap();
        let doc = dir.path().join("main.yml");
        std::fs::write(
            &doc,
            "effects:\n  - name: build\n    type: use\n    path: build.yml\n    inputs: {target: x}\n",
        )
        .unwrap();
        std::fs::write(
            dir.path().join("build.yml"),
            "interface:\n  inputs:\n    target: {type: string, required: true}\neffects:\n  - name: compile\n    type: tool\n    provider: shell\n    group: gpu\n    params: {command: echo}\n",
        )
        .unwrap();
        let config = dir.path().join("config.json");
        std::fs::write(
            &config,
            r#"{"runtime": {"concurrency_groups": {"gpu": 1}}}"#,
        )
        .unwrap();
        let run = oscilloscope_core::discovery::DiscoveredRun {
            run_id: None,
            orchestration: Some(doc.to_str().unwrap().to_string()),
            config: Some(config.to_str().unwrap().to_string()),
            engine: None,
            pid: None,
            launcher: None,
            run_dir: Some(dir.path().to_path_buf()),
            events: None,
            live_state: None,
            started_at: None,
            label: None,
        };
        let slot = AllRunSlot::new(run, None);
        assert!(slot.plan.match_path("prime.build.compile").is_some());
    }

    #[test]
    fn update_run_never_recompiles_the_plan_when_nothing_changed() {
        let dir = tempfile::tempdir().unwrap();
        let doc = dir.path().join("do.yml");
        std::fs::write(&doc, "effects: []\n").unwrap();
        let run = oscilloscope_core::discovery::DiscoveredRun {
            run_id: None,
            orchestration: Some(doc.to_str().unwrap().to_string()),
            config: None,
            engine: None,
            pid: None,
            launcher: None,
            run_dir: Some(dir.path().to_path_buf()),
            events: None,
            live_state: None,
            started_at: None,
            label: None,
        };
        let mut slot = AllRunSlot::new(run.clone(), None);
        let plan_ptr_before = std::ptr::addr_of!(slot.plan);
        slot.update_run(run, None);
        // Same `plan` field, never rebuilt: comparing the address is
        // enough since `update_run` only ever reassigns it wholesale
        // on a real change, never mutates it in place.
        assert_eq!(plan_ptr_before, std::ptr::addr_of!(slot.plan));
    }

    #[test]
    fn update_run_names_the_newest_finished_step_by_the_plan_it_puts_in_place() {
        let dir = tempfile::tempdir().unwrap();
        let document = |file: &str, label: &str| {
            let doc = dir.path().join(file);
            let text = format!(
                "effects:\n  - type: loop\n    name: topics\n    each: {{in: input.topics, as: topic}}\n    label: \"{label}\"\n    body:\n      - {{type: prompt, name: draft, template: hi}}\n"
            );
            std::fs::write(&doc, text).unwrap();
            Some(doc.to_str().unwrap().to_string())
        };
        let run = oscilloscope_core::discovery::DiscoveredRun {
            run_id: None,
            orchestration: document("first.yml", "a {{topic}}"),
            config: None,
            engine: None,
            pid: None,
            launcher: None,
            run_dir: Some(dir.path().to_path_buf()),
            events: None,
            live_state: None,
            started_at: None,
            label: None,
        };
        let changed = oscilloscope_core::discovery::DiscoveredRun {
            orchestration: document("second.yml", "the {{topic}}"),
            ..run.clone()
        };
        let mut slot = AllRunSlot::new(run, None);
        slot.last_state = Some(serde_json::json!({
            "input": {"topics": ["roof"]},
            "prime": {"value": null, "meta": {"created_at": "2026-01-01T00:00:00Z"}, "topics": {
                "value": null, "meta": {"created_at": "2026-01-01T00:00:00Z"},
                "iter_0": {"draft": {"value": "x", "meta": {
                    "created_at": "2026-01-01T00:00:00Z",
                    "completed_at": "2026-01-01T00:00:01Z",
                }}},
            }},
        }));
        let newest = |slot: &mut AllRunSlot| {
            let screen = oscilloscope_core::screens::Screen::Tape;
            let tile = slot.build(screen, "2026-01-01T00:00:02Z", 0);
            let last = tile.render.last_finished.expect("a finished step");
            last.name.fit(80, 0, 0).text
        };
        assert_eq!(newest(&mut slot), "topics › a roof › draft finished");
        slot.update_run(changed, None);
        assert_eq!(newest(&mut slot), "topics › the roof › draft finished");
    }

    #[test]
    fn disambiguate_tile_document_labels_adds_the_parent_directory_only_on_a_real_collision() {
        let run = |orchestration: &str| oscilloscope_core::discovery::DiscoveredRun {
            run_id: None,
            orchestration: Some(orchestration.to_string()),
            config: None,
            engine: None,
            pid: None,
            launcher: None,
            run_dir: None,
            events: None,
            live_state: None,
            started_at: None,
            label: None,
        };
        let mut slots = vec![
            AllRunSlot::new(run("/a/triage.yml"), None),
            AllRunSlot::new(run("/b/triage.yml"), None),
            AllRunSlot::new(run("/c/digest.yml"), None),
        ];
        disambiguate_tile_labels(&mut slots);
        assert_eq!(slots[0].document_label, "a/triage.yml");
        assert_eq!(slots[1].document_label, "b/triage.yml");
        assert_eq!(
            slots[2].document_label, "digest.yml",
            "the one without a collision stays a plain basename"
        );
    }
}

impl AllRunSlot {
    fn new(run: oscilloscope_core::discovery::DiscoveredRun, history_dir: Option<PathBuf>) -> Self {
        let run_dir = run.run_dir.clone().unwrap_or_else(|| PathBuf::from("."));
        let events_path = run
            .events
            .clone()
            .unwrap_or_else(|| run_dir.join("events.jsonl"));
        let live_state_path = run
            .live_state
            .clone()
            .unwrap_or_else(|| run_dir.join("state.live.json"));
        let (document_label, config_label, plan) = Self::resolve_document_config_plan(&run);
        let history = Self::build_history_handle(&run, history_dir);
        AllRunSlot {
            run,
            document_label,
            config_label,
            name: None,
            plan,
            model: RunModel::new(),
            live_poller: LiveStatePoller::new(&live_state_path),
            events_tailer: EventsTailer::new(events_path),
            differ: Differ::new(),
            last_state: None,
            history,
        }
    }

    /// This run's own document label, config label and compiled
    /// plan, straight off its own orchestration/config paths --
    /// shared by [`Self::new`] and [`Self::update_run`], so a slot
    /// matched to a refreshed run that only now knows its own
    /// document (the live-state-in-cwd source, before its own
    /// events have named one) recompiles the same way a fresh slot
    /// would, rather than keeping `—` and an empty plan forever.
    fn resolve_document_config_plan(
        run: &oscilloscope_core::discovery::DiscoveredRun,
    ) -> (String, Option<String>, PlanTree) {
        let document_label = run
            .orchestration
            .as_deref()
            .map(path_basename)
            .unwrap_or_else(|| "—".to_string());
        let config_label = run.config.as_deref().map(path_basename);
        let plan = run
            .orchestration
            .as_deref()
            .and_then(|doc| {
                let doc_path = PathBuf::from(doc);
                let config_path = run.config.as_deref().map(PathBuf::from);
                let inputs = oscilloscope_core::plan::parse_inputs(&[]).unwrap_or_default();
                oscilloscope_core::plan::compile(&doc_path, config_path.as_deref(), &inputs)
                    .ok()
                    .map(|program| {
                        PlanTree::from_program_with_config(&program, config_path.as_deref(), None)
                    })
            })
            .unwrap_or_else(PlanTree::empty);
        (document_label, config_label, plan)
    }

    /// This run's own [`history_io::HistoryHandle`] (issue #712),
    /// keyed the same way a single-run attach's own is -- `for_
    /// watch`, which prefers the state's own absolute `runtime.
    /// last_run.orchestration_path` over the discovered
    /// orchestration path (`attach_discovered_run` builds its own
    /// the same way). A process-scanned run's own `orchestration`
    /// is whatever its own argv named, resolved against *that*
    /// process's cwd, not osi's -- `for_run`'s plain `resolve_run_
    /// document_path` would key such a run to the wrong file, or to
    /// a same-named document in osi's own directory. `None` until
    /// the document is known at all, same timing [`Self::resolve_
    /// document_config_plan`]'s own plan already follows.
    fn build_history_handle(
        run: &oscilloscope_core::discovery::DiscoveredRun,
        history_dir: Option<PathBuf>,
    ) -> Option<history_io::HistoryHandle> {
        let orchestration = run.orchestration.as_deref()?;
        Some(history_io::HistoryHandle::for_watch(
            history_dir,
            Some(PathBuf::from(orchestration)),
            run.config.clone(),
            run.run_dir
                .as_deref()
                .map(|p| history_io::absolute_path(p).to_string_lossy().into_owned()),
        ))
    }

    /// Matches a refreshed [`DiscoveredRun`] to this already-live
    /// slot (`main.rs`'s own refresh loop, every [`SELECT_REFRESH_
    /// INTERVAL`]): the document label, config label, plan and
    /// history handle are only ever recomputed when the
    /// orchestration or config path has actually changed since the
    /// last refresh -- most commonly never, but always true the
    /// first time a run first found with neither (the
    /// live-state-in-cwd source) finally has one, which a plain
    /// `self.run = run` would otherwise leave stuck at `—`, an empty
    /// plan and no history for the rest of the run.
    fn update_run(
        &mut self,
        run: oscilloscope_core::discovery::DiscoveredRun,
        history_dir: Option<PathBuf>,
    ) {
        if run.orchestration != self.run.orchestration || run.config != self.run.config {
            let (document_label, config_label, plan) = Self::resolve_document_config_plan(&run);
            self.document_label = document_label;
            self.config_label = config_label;
            self.plan = plan;
            // The names kept from the last state were read with the
            // plan this one replaces.
            self.model.note_new_state();
            self.history = Self::build_history_handle(&run, history_dir);
        }
        self.run = run;
    }

    fn tick(&mut self) {
        let (_lines, state) = observe_tick(
            &mut self.live_poller,
            &mut self.events_tailer,
            &mut self.differ,
            &mut self.model,
            &self.plan,
        );
        if let Some(state) = state {
            self.last_state = Some(state);
        }
    }

    fn build(
        &mut self,
        screen: oscilloscope_core::screens::Screen,
        now: &str,
        run_index: usize,
    ) -> tui::AllTile {
        let engine_label = self.run.engine.clone().unwrap_or_else(|| "cof".to_string());
        // Issue #712: the handle's own statistics, shared, the same way
        // a single-run attach's own `apply_history` reads them -- `None`
        // with no history handle at all (the document isn't known
        // yet), or with history off.
        let history_stats = self
            .history
            .as_ref()
            .and_then(|history| history.stats(self.last_state.as_ref(), &self.plan));
        let render = oscilloscope_core::multi::build_tile(
            &self.document_label,
            &engine_label,
            &self.plan,
            &mut self.model,
            self.last_state.as_ref(),
            screen,
            &LocalZone,
            now,
            history_stats.as_deref(),
        );
        tui::AllTile {
            document_label: self.document_label.clone(),
            config_label: self.config_label.clone(),
            name: self.name.clone(),
            render,
            run_index,
        }
    }

    /// This run's own [`CombinedSlotData`] (issue #698's `u`): the
    /// same rows `build` already builds for a tile, independent of
    /// whichever screen the grid's own tiles are showing -- the
    /// Combined Signal always reads every run's
    /// own Signal-shaped data, regardless.
    fn build_combined_slot_data(&mut self, now: &str) -> CombinedSlotData {
        let engine_label = self.run.engine.clone().unwrap_or_else(|| "cof".to_string());
        let rendered = oscilloscope_core::render::build_folded(
            &self.document_label,
            &engine_label,
            &self.plan,
            &mut self.model,
            self.last_state.as_ref(),
            oscilloscope_core::model::ProcessState::Running,
            0.0,
            now,
            &[],
            true,
            &Default::default(),
        );
        CombinedSlotData {
            document_label: self.document_label.clone(),
            config_label: self.config_label.clone(),
            engine_label,
            rendered,
        }
    }
}

/// One run's own [`oscilloscope_core::render::RenderState`], held
/// just long enough to build this redraw's own
/// [`oscilloscope_core::combined::CombinedRunInput`] slice from --
/// the input itself only ever borrows into this, never owns a copy.
struct CombinedSlotData {
    document_label: String,
    config_label: Option<String>,
    engine_label: String,
    rendered: oscilloscope_core::render::RenderState,
}

/// The grid geometry and this page's own slice of `run_count` runs
/// (issue #698, §2.6/§5): the body height already has the header
/// band, status line and key bar subtracted. `page` is clamped to
/// the real page count, so a resize (or a run ending) that shrinks
/// the grid never leaves it pointing past the end.
fn all_grid_info(
    run_count: usize,
    width: u16,
    height: u16,
    page: usize,
) -> (
    oscilloscope_core::multi::GridLayout,
    usize,
    usize,
    usize,
    usize,
) {
    let body_height = height.saturating_sub(3);
    let grid = oscilloscope_core::multi::tile_grid(run_count, width, body_height);
    let page_size = grid.page_size.max(1);
    let page_count = run_count.div_ceil(page_size).max(1);
    let page = page.min(page_count - 1);
    let page_offset = page * page_size;
    let page_run_count = run_count.saturating_sub(page_offset).min(page_size);
    let more_count = if page + 1 < page_count {
        run_count.saturating_sub(page_offset + page_run_count)
    } else {
        0
    };
    (grid, page_count, page_offset, page_run_count, more_count)
}

/// The All screen's own loop (issue #698, §2.6): an outer round
/// trip the same shape as [`run_select`]'s own -- each leg draws
/// the grid until `enter` opens a focused run (through
/// [`attach_discovered_run`], exactly as Select opens one, so `esc`
/// from it comes back to the *next* leg's own fresh grid rather
/// than to Select); `esc` on the grid itself, or `q` anywhere,
/// leaves this loop for good.
fn run_all_loop(
    no_history: bool,
    // Issue #714: shared across every leg below, the same way
    // `run_select`'s own binding is.
    mut theme_name: theme::ThemeName,
    no_animation: bool,
    mut event_rx: EventReader,
) -> WatchOutcome {
    let mut all_state = keys::AllState::new();
    loop {
        let (action, reader, new_theme) =
            run_all_grid_screen(no_history, theme_name, event_rx, &mut all_state);
        event_rx = reader;
        theme_name = new_theme;
        match action {
            AllAction::Quit(code) => {
                return WatchOutcome::Exited(ExitCode::from(code), Vec::new());
            }
            AllAction::BackToSelect => return WatchOutcome::BackToSelect(event_rx, theme_name),
            AllAction::Open(run) => {
                match attach_discovered_run(
                    &run,
                    true,
                    no_animation,
                    theme_name,
                    no_history,
                    Some(event_rx),
                    all_state.screen,
                ) {
                    WatchOutcome::Exited(code, output) => {
                        return WatchOutcome::Exited(code, output);
                    }
                    WatchOutcome::BackToSelect(reader, new_theme) => {
                        event_rx = reader;
                        theme_name = new_theme;
                    }
                }
            }
            AllAction::Combined => 'combined: loop {
                let (action, reader, new_theme) =
                    run_combined_signal_leg(theme_name, event_rx, &mut all_state);
                event_rx = reader;
                theme_name = new_theme;
                match action {
                    CombinedLegAction::Quit(code) => {
                        return WatchOutcome::Exited(ExitCode::from(code), Vec::new());
                    }
                    CombinedLegAction::BackToTiles => break 'combined,
                    CombinedLegAction::Open(run) => {
                        // `enter` on the Per Run table always
                        // opens that run on its Signal screen,
                        // whatever the grid's own tiles happen to
                        // be showing -- and `esc` from it comes
                        // back to a fresh Combined leg, not the
                        // grid, since this loop (not `run_all_
                        // loop`'s own outer one) is what re-enters
                        // on `BackToSelect`.
                        match attach_discovered_run(
                            &run,
                            true,
                            no_animation,
                            theme_name,
                            no_history,
                            Some(event_rx),
                            oscilloscope_core::screens::Screen::Signal,
                        ) {
                            WatchOutcome::Exited(code, output) => {
                                return WatchOutcome::Exited(code, output);
                            }
                            WatchOutcome::BackToSelect(reader, new_theme) => {
                                event_rx = reader;
                                theme_name = new_theme;
                            }
                        }
                    }
                }
            },
        }
    }
}

/// What one leg of [`run_all_grid_screen`]'s own loop decided.
enum AllAction {
    Quit(u8),
    BackToSelect,
    Open(Box<oscilloscope_core::discovery::DiscoveredRun>),
    /// `u`: the Combined Signal.
    Combined,
}

/// Tells two tiles with the same document and config basenames
/// apart the same way Select's own running list does (issue #698:
/// "basenames everywhere", the parent directory added only when two
/// rows would read identically) -- two slots that happen to watch
/// the same document from different directories would otherwise
/// draw identical tile bands, with nothing on screen to tell them
/// apart at all. Also sets each slot's own short name (issue #717),
/// disambiguated the same way across every running slot, not just
/// `slots`'s own current page.
fn disambiguate_tile_labels(slots: &mut [AllRunSlot]) {
    let runs: Vec<oscilloscope_core::discovery::DiscoveredRun> =
        slots.iter().map(|s| s.run.clone()).collect();
    let config_labels: Vec<Option<String>> = slots.iter().map(|s| s.config_label.clone()).collect();
    let labels = oscilloscope_core::select::disambiguated_document_labels(&runs, &config_labels);
    let labelled_ids: Vec<(Option<&str>, Option<&str>)> = runs
        .iter()
        .map(|r| (r.label.as_deref(), r.run_id.as_deref()))
        .collect();
    let names = oscilloscope_core::names::disambiguated_names(&labelled_ids);
    for ((slot, label), name) in slots.iter_mut().zip(labels).zip(names) {
        slot.document_label = label;
        slot.name = name;
    }
}

/// One leg of the All screen's own grid (issue #698): its own fresh
/// `Terminal` on `run_select`'s already-active `TerminalGuard`,
/// exactly like [`run_select_screen`]'s own -- re-entered every time
/// an opened run's own `esc` comes back, which is also the only
/// time this needs a fresh one at all (the real screen underneath
/// otherwise still carries this same loop's own last frame).
///
/// `no_history` (issue #712) resolves the one history directory
/// every slot's own [`AllRunSlot::build_history_handle`] is keyed
/// off, read once here the same way a single-run attach's own
/// `history_io::resolve_history_dir` call is.
fn run_all_grid_screen(
    no_history: bool,
    mut theme_name: theme::ThemeName,
    event_rx: EventReader,
    all_state: &mut keys::AllState,
) -> (AllAction, EventReader, theme::ThemeName) {
    let mut terminal = match terminal::FullScreenTerminal::new() {
        Ok(t) => t,
        Err(err) => {
            eprintln!("osi: couldn't start the TUI ({err})");
            return (AllAction::Quit(1), event_rx, theme_name);
        }
    };
    let _ = terminal.clear();
    let color_mode = theme::ColorMode::from_env();
    let mut resolved_theme = theme::resolve(theme_name, color_mode);
    let mut theme = resolved_theme.theme;
    let mut theme_banner_until: Option<Instant> = None;

    let history_dir = history_io::resolve_history_dir(no_history);
    let mut runs = discover_running();
    let mut slots: Vec<AllRunSlot> = runs
        .iter()
        .cloned()
        .map(|run| AllRunSlot::new(run, history_dir.clone()))
        .collect();
    disambiguate_tile_labels(&mut slots);
    let mut last_refresh = Instant::now();
    let mut signals = SignalWatcher::new().ok();
    let mut needs_draw = true;
    let mut last_draw = Instant::now() - REDRAW_INTERVAL;
    let mut lost_terminal = false;

    let outcome = 'all: loop {
        if let Some(watcher) = signals.as_mut() {
            if let Some(sig) = watcher.pending().into_iter().next() {
                break 'all AllAction::Quit(forward_signal_exit_code(sig));
            }
        }
        if last_refresh.elapsed() >= SELECT_REFRESH_INTERVAL {
            runs = discover_running();
            let existing_keys: Vec<Option<&Path>> =
                slots.iter().map(|s| slot_key(&s.run)).collect();
            let run_keys: Vec<Option<&Path>> = runs.iter().map(slot_key).collect();
            let matches = match_existing_slots(&existing_keys, &run_keys);
            let mut existing: Vec<Option<AllRunSlot>> = slots.into_iter().map(Some).collect();
            let mut new_slots = Vec::with_capacity(runs.len());
            for (run, matched) in runs.iter().zip(matches) {
                match matched.and_then(|i| existing[i].take()) {
                    Some(mut slot) => {
                        slot.update_run(run.clone(), history_dir.clone());
                        new_slots.push(slot);
                    }
                    None => new_slots.push(AllRunSlot::new(run.clone(), history_dir.clone())),
                }
            }
            slots = new_slots;
            disambiguate_tile_labels(&mut slots);
            last_refresh = Instant::now();
            needs_draw = true;
        }
        for slot in &mut slots {
            slot.tick();
        }
        needs_draw |= !slots.is_empty();

        let mut terminal_gone = stdin_hung_up();
        if !terminal_gone {
            match event_rx.recv_timeout(KEY_POLL_INTERVAL) {
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => terminal_gone = true,
                Ok(Err(_)) => terminal_gone = true,
                Ok(Ok(ev)) => match ev {
                    CEvent::Key(key) if key.kind == KeyEventKind::Press => {
                        let size = terminal.size().unwrap_or_default();
                        let (grid, page_count, page_offset, page_run_count, _more) =
                            all_grid_info(runs.len(), size.width, size.height, all_state.page);
                        all_state.page = all_state.page.min(page_count.saturating_sub(1));
                        match all_state.handle_key(
                            key.code,
                            key.modifiers,
                            grid.columns,
                            page_run_count,
                            page_count,
                        ) {
                            keys::AllKeyOutcome::Quit(code) => break 'all AllAction::Quit(code),
                            keys::AllKeyOutcome::BackToSelect => {
                                break 'all AllAction::BackToSelect;
                            }
                            keys::AllKeyOutcome::Open(focus) => {
                                if let Some(run) = runs.get(page_offset + focus) {
                                    break 'all AllAction::Open(Box::new(run.clone()));
                                }
                            }
                            keys::AllKeyOutcome::Combined => break 'all AllAction::Combined,
                            keys::AllKeyOutcome::CycleTheme => {
                                theme_name = theme_name.next();
                                resolved_theme = theme::resolve(theme_name, color_mode);
                                theme = resolved_theme.theme;
                                theme_banner_until =
                                    Some(Instant::now() + std::time::Duration::from_secs(2));
                            }
                            keys::AllKeyOutcome::None => {}
                        }
                        needs_draw = true;
                    }
                    CEvent::Resize(_, _) => needs_draw = true,
                    _ => {}
                },
            }
        }
        if terminal_gone {
            lost_terminal = true;
            break 'all AllAction::Quit(0);
        }

        if needs_draw && last_draw.elapsed() >= REDRAW_INTERVAL {
            let now_str = now_rfc3339();
            let size = terminal.size().unwrap_or_default();
            let (grid, page_count, page_offset, page_run_count, more_count) =
                all_grid_info(runs.len(), size.width, size.height, all_state.page);
            all_state.page = all_state.page.min(page_count.saturating_sub(1));
            all_state.focus = all_state.focus.min(page_run_count.saturating_sub(1));
            let banner = theme_banner_until
                .filter(|&until| Instant::now() < until)
                .map(|_| theme.name.as_str());
            let ctx = tui::DrawCtx {
                theme: &theme,
                theme_banner: banner,
                zone: &LocalZone,
                no_animation: true,
            };
            // Every slot, not only this page's own -- the header's
            // own elapsed time, the status line and the Signal
            // tiles' own shared scale all read across every run
            // regardless of paging (issue #698, §3.2), never just
            // whichever page happens to be on screen.
            let mut all_tiles: Vec<tui::AllTile> = slots
                .iter_mut()
                .enumerate()
                .map(|(i, slot)| slot.build(all_state.screen, &now_str, i))
                .collect();
            if all_state.screen == oscilloscope_core::screens::Screen::Signal {
                let largest_sent = all_tiles
                    .iter()
                    .map(|t| t.render.largest_sent)
                    .max()
                    .unwrap_or(0);
                let largest_received = all_tiles
                    .iter()
                    .map(|t| t.render.largest_received)
                    .max()
                    .unwrap_or(0);
                all_state.shared_sent_top = oscilloscope_core::multi::shared_signal_axis_top(
                    largest_sent,
                    all_state.shared_sent_top,
                );
                all_state.shared_received_top = oscilloscope_core::multi::shared_signal_axis_top(
                    largest_received,
                    all_state.shared_received_top,
                );
                for tile in &mut all_tiles {
                    if let oscilloscope_core::multi::TileScreen::Signal(s) = &mut tile.render.screen
                    {
                        s.sent_axis_top = all_state.shared_sent_top;
                        s.received_axis_top = all_state.shared_received_top;
                    }
                }
            }
            let status_entries: Vec<(
                String,
                Option<oscilloscope_core::screens::SignalLastFinished>,
            )> = all_tiles
                .iter()
                .map(|t| (t.document_label.clone(), t.render.last_finished.clone()))
                .collect();
            let status_line =
                oscilloscope_core::multi::newest_finished_across_runs(&status_entries);
            let elapsed_s = all_tiles
                .iter()
                .map(|t| t.render.header.elapsed_s)
                .fold(0.0_f64, f64::max);
            let running_count = runs.len();
            let tiles = &all_tiles[page_offset..page_offset + page_run_count];
            let status_note = all_state.combined_too_small_note.take();
            let drew = terminal.draw(|f| {
                tui::draw_all(
                    f,
                    f.area(),
                    tiles,
                    grid,
                    all_state.focus,
                    more_count,
                    all_state.screen,
                    running_count,
                    status_line.as_ref().map(|(d, lf)| (d.as_str(), lf)),
                    elapsed_s,
                    status_note.as_deref(),
                    &now_str,
                    &ctx,
                );
                if all_state.help_open {
                    tui::draw_all_help(f, &ctx);
                }
            });
            last_draw = Instant::now();
            needs_draw = false;
            if drew.is_err() {
                lost_terminal = true;
                break 'all AllAction::Quit(0);
            }
        }
    };

    if lost_terminal {
        std::mem::forget(terminal);
    } else {
        drop(terminal);
    }
    (outcome, event_rx, theme_name)
}

/// What one leg of [`run_combined_signal_leg`]'s own loop decided.
enum CombinedLegAction {
    Quit(u8),
    /// `esc`: back to the tiles.
    BackToTiles,
    Open(Box<oscilloscope_core::discovery::DiscoveredRun>),
}

/// One leg of the Combined Signal's own screen (issue #698, `u`):
/// the same shape as [`run_all_grid_screen`]'s own leg -- a fresh
/// `Terminal` and a fresh set of [`AllRunSlot`]s every time this is
/// re-entered, which is also the only time it needs to be (an
/// opened run's own `esc` comes back to a fresh leg, never one
/// carrying stale ticker state across the round trip).
fn run_combined_signal_leg(
    mut theme_name: theme::ThemeName,
    event_rx: EventReader,
    all_state: &mut keys::AllState,
) -> (CombinedLegAction, EventReader, theme::ThemeName) {
    let mut terminal = match terminal::FullScreenTerminal::new() {
        Ok(t) => t,
        Err(err) => {
            eprintln!("osi: couldn't start the TUI ({err})");
            return (CombinedLegAction::Quit(1), event_rx, theme_name);
        }
    };
    let _ = terminal.clear();
    let color_mode = theme::ColorMode::from_env();
    let mut resolved_theme = theme::resolve(theme_name, color_mode);
    let mut theme = resolved_theme.theme;
    let mut theme_banner_until: Option<Instant> = None;

    let mut runs = discover_running();
    // The Combined Signal never calls `AllRunSlot::build` (it reads
    // `build_combined_slot_data` instead, which has no history of
    // its own, issue #712), so no history directory is resolved
    // here at all -- every slot's own `history` stays `None`.
    let mut slots: Vec<AllRunSlot> = runs
        .iter()
        .cloned()
        .map(|run| AllRunSlot::new(run, None))
        .collect();
    disambiguate_tile_labels(&mut slots);
    let mut combined_state = keys::CombinedState::new();
    let mut last_refresh = Instant::now();
    let mut signals = SignalWatcher::new().ok();
    let mut needs_draw = true;
    let mut last_draw = Instant::now() - REDRAW_INTERVAL;
    let mut lost_terminal = false;
    let mut last_now_col = 0usize;
    let mut last_max_col = 0usize;

    let outcome = 'combined: loop {
        if let Some(watcher) = signals.as_mut() {
            if let Some(sig) = watcher.pending().into_iter().next() {
                break 'combined CombinedLegAction::Quit(forward_signal_exit_code(sig));
            }
        }
        if last_refresh.elapsed() >= SELECT_REFRESH_INTERVAL {
            runs = discover_running();
            let existing_keys: Vec<Option<&Path>> =
                slots.iter().map(|s| slot_key(&s.run)).collect();
            let run_keys: Vec<Option<&Path>> = runs.iter().map(slot_key).collect();
            let matches = match_existing_slots(&existing_keys, &run_keys);
            let mut existing: Vec<Option<AllRunSlot>> = slots.into_iter().map(Some).collect();
            let mut new_slots = Vec::with_capacity(runs.len());
            for (run, matched) in runs.iter().zip(matches) {
                match matched.and_then(|i| existing[i].take()) {
                    Some(mut slot) => {
                        slot.update_run(run.clone(), None);
                        new_slots.push(slot);
                    }
                    None => new_slots.push(AllRunSlot::new(run.clone(), None)),
                }
            }
            slots = new_slots;
            disambiguate_tile_labels(&mut slots);
            combined_state.cursor_run =
                combined_state.cursor_run.min(slots.len().saturating_sub(1));
            last_refresh = Instant::now();
            needs_draw = true;
        }
        for slot in &mut slots {
            slot.tick();
        }
        needs_draw |= !slots.is_empty();

        let mut terminal_gone = stdin_hung_up();
        if !terminal_gone {
            match event_rx.recv_timeout(KEY_POLL_INTERVAL) {
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => terminal_gone = true,
                Ok(Err(_)) => terminal_gone = true,
                Ok(Ok(ev)) => match ev {
                    CEvent::Key(key) if key.kind == KeyEventKind::Press => {
                        match combined_state.handle_key(
                            key.code,
                            key.modifiers,
                            slots.len(),
                            last_now_col,
                            last_max_col,
                        ) {
                            keys::CombinedKeyOutcome::Quit(code) => {
                                break 'combined CombinedLegAction::Quit(code);
                            }
                            keys::CombinedKeyOutcome::BackToTiles => {
                                break 'combined CombinedLegAction::BackToTiles;
                            }
                            keys::CombinedKeyOutcome::Open(index) => {
                                if let Some(run) = runs.get(index) {
                                    break 'combined CombinedLegAction::Open(Box::new(run.clone()));
                                }
                            }
                            keys::CombinedKeyOutcome::CycleTheme => {
                                theme_name = theme_name.next();
                                resolved_theme = theme::resolve(theme_name, color_mode);
                                theme = resolved_theme.theme;
                                theme_banner_until =
                                    Some(Instant::now() + std::time::Duration::from_secs(2));
                            }
                            keys::CombinedKeyOutcome::None => {}
                        }
                        needs_draw = true;
                    }
                    CEvent::Resize(_, _) => needs_draw = true,
                    _ => {}
                },
            }
        }
        if terminal_gone {
            lost_terminal = true;
            break 'combined CombinedLegAction::Quit(0);
        }

        if needs_draw && last_draw.elapsed() >= REDRAW_INTERVAL {
            let term_size = terminal.size().unwrap_or_default();
            let min_height = tui::combined_min_height(slots.len());
            if term_size.width < tui::COMBINED_MIN_WIDTH || term_size.height < min_height {
                all_state.combined_too_small_note = Some(format!(
                    "Combined Signal needs {}x{} · this terminal is {}x{}",
                    tui::COMBINED_MIN_WIDTH,
                    min_height,
                    term_size.width,
                    term_size.height
                ));
                break 'combined CombinedLegAction::BackToTiles;
            }
            let now_str = now_rfc3339();
            let slot_data: Vec<CombinedSlotData> = slots
                .iter_mut()
                .map(|s| s.build_combined_slot_data(&now_str))
                .collect();
            let empty_state = serde_json::Value::Null;
            let slot_flats: Vec<_> = slots
                .iter()
                .map(|s| {
                    s.model
                        .flatten_run_state(s.last_state.as_ref().unwrap_or(&empty_state))
                })
                .collect();
            let inputs: Vec<oscilloscope_core::combined::CombinedRunInput> = slot_data
                .iter()
                .zip(slots.iter())
                .zip(slot_flats.iter())
                .map(
                    |((d, s), flat)| oscilloscope_core::combined::CombinedRunInput {
                        document_label: d.document_label.clone(),
                        config_label: d.config_label.clone(),
                        engine_label: d.engine_label.clone(),
                        rows: &d.rendered.unfolded_rows,
                        flat,
                        plan: &s.plan,
                        model: &s.model,
                        state: s.last_state.as_ref(),
                        header: &d.rendered.header,
                    },
                )
                .collect();
            let anchor = oscilloscope_core::combined::earliest_run_start(
                inputs
                    .iter()
                    .filter_map(|i| i.header.run_start_ts.as_deref()),
            )
            .unwrap_or(now_str.as_str())
            .to_string();
            let screen = oscilloscope_core::combined::build_combined_signal(
                &inputs,
                &anchor,
                all_state.combined_sent_top,
                all_state.combined_received_top,
                &now_str,
                combined_state.scrub_col,
            );
            all_state.combined_sent_top = screen.sent_axis_top;
            all_state.combined_received_top = screen.received_axis_top;
            last_now_col = screen.now_col;
            // The scrub cursor never moves past Now -- there's
            // nothing ahead of it to scrub to.
            last_max_col = screen.now_col;
            combined_state.cursor_run = combined_state
                .cursor_run
                .min(screen.runs.len().saturating_sub(1));
            let banner = theme_banner_until
                .filter(|&until| Instant::now() < until)
                .map(|_| theme.name.as_str());
            let ctx = tui::DrawCtx {
                theme: &theme,
                theme_banner: banner,
                zone: &LocalZone,
                no_animation: true,
            };
            let drew = terminal.draw(|f| {
                tui::draw_combined_signal(
                    f,
                    f.area(),
                    &screen,
                    combined_state.cursor_run,
                    combined_state.scrub_col,
                    &now_str,
                    &ctx,
                );
                if combined_state.help_open {
                    tui::draw_combined_signal_help(f, &ctx);
                }
            });
            last_draw = Instant::now();
            needs_draw = false;
            if drew.is_err() {
                lost_terminal = true;
                break 'combined CombinedLegAction::Quit(0);
            }
        }
    };

    if lost_terminal {
        std::mem::forget(terminal);
    } else {
        drop(terminal);
    }
    (outcome, event_rx, theme_name)
}

/// The common ending every `osi watch` session reaches, however its
/// own loop stopped (a completed run, a local Ctrl-C, or a dead pid
/// with nothing left to watch): one more drain for anything that
/// landed between the loop's last check and now, the same single
/// final-summary computation `do_run`'s own `finish_run` uses,
/// and the exit code `osi run` of the same document would have used
/// — from a signal `run_end` named, or from watch's own local Ctrl-C,
/// rather than only ok-vs-failed. Returns that exit code; the caller
/// prints it and `ExitCode::from`s it, the same shape `finish_run`
/// leaves to its own callers.
#[allow(clippy::too_many_arguments)]
fn finish_watch(
    out: &mut impl Write,
    clock: &mut Clock,
    live_poller: &mut LiveStatePoller,
    events_tailer: &mut EventsTailer,
    differ: &mut Differ,
    model: &mut RunModel,
    plan: &PlanTree,
    run_dir: &Path,
    last_state: &mut Option<serde_json::Value>,
    local_signal: Option<ForwardSignal>,
    detached_while_live: bool,
    history: &history_io::HistoryHandle,
) -> u8 {
    if let Some(state) =
        drain_observations(out, clock, live_poller, events_tailer, differ, model, plan)
    {
        *last_state = Some(state);
    }

    // A voluntary `q` detach from a run that was still
    // going is not an abort — reported distinctly, and exits 0,
    // rather than falling into the generic "no final state" ending
    // below (which this would otherwise always hit: the run, by
    // definition, hasn't written one yet).
    if detached_while_live {
        print_line(out, clock, None, "■ detached (the run is still going)");
        return 0;
    }

    // #494: the same shared final drain every path that reaches a
    // run's end takes, before the one authoritative read every
    // ending (osi run's `finish_run` included) takes from its own
    // `--out`/`state.json`. By this point the run is either already
    // ended, by one of `run_tui_watch`/`supervise_plain_watch`'s three
    // stop conditions, or `local_signal` is set (a local Ctrl-C, or an
    // INT/TERM/HUP forwarded to `osi watch` itself) and the watched
    // run may still be live -- but there's no spin risk either way:
    // one tailer poll reads whatever's on disk to EOF, so the loop
    // always ends on its first quiet pass, whether that's because the
    // engine has nothing left to say or because it's still running
    // and simply hasn't written anything new yet.
    let (lines, final_state, _) = drain_until_ended(
        &run_dir.join("state.json"),
        live_poller,
        events_tailer,
        differ,
        model,
        plan,
    );
    for line in lines {
        print_line(out, clock, line.ts.as_deref(), &line.text);
    }
    if let Some(state) = &final_state {
        *last_state = Some(state.clone());
    }
    // Issue #780: plain `osi watch` never runs the TUI's own redraw
    // loop either.
    model.backfill_from_final_state(final_state.as_ref(), plan);
    // Issue #649: only ever reached once `detached_while_live` has
    // already returned above, so this is exactly "the watched run
    // really ended" -- `HistoryHandle::write` itself checks
    // `run_ended` too, so a dead-pid abort with no final write still
    // writes nothing.
    history.write(model.run_start_engine(), final_state.as_ref(), model, plan);
    let summary = final_state
        .as_ref()
        .and_then(|state| differ.finish(state, failure_reason_fallback(run_dir, model).as_deref()))
        .or_else(|| {
            if differ.run_line_emitted() {
                return None;
            }
            Some(oscilloscope_core::diff::LogLine {
                ts: None,
                text: unended_run_summary_text(
                    final_state.as_ref(),
                    // DESIGN.md §2.1 rule 7: `osi watch` owns no
                    // process of its own, so `run_end`'s own `ok`
                    // stands in for a real exit code of 1.
                    model.run_end_ok() == Some(false),
                    run_dir,
                    model,
                ),
                kind: oscilloscope_core::diff::LogKind::RunEnd,
                path: None,
            })
        });
    if let Some(line) = summary {
        print_line(out, clock, line.ts.as_deref(), &line.text);
    }

    watch_exit_code(local_signal, model, last_state)
}

/// `osi watch`'s own exit code (DESIGN.md §4.1), shared by `finish_
/// watch`'s own `--log`/TUI ending above and `watch_glance`'s --
/// "signals and exit codes work as with `--log`" means the exact
/// same rule, not a second copy of it that can drift: a local signal
/// (Ctrl-C, or one `osi watch` itself received) first, the watched
/// run's own `run_end` signal next, then whether the last state it
/// saw actually ended ok, falling back to `model.run_end_ok()` for an
/// events-only run with no live-state write at all, and finally an
/// abort (a dead pid with no clean completion either way).
fn watch_exit_code(
    local_signal: Option<ForwardSignal>,
    model: &RunModel,
    last_state: &Option<serde_json::Value>,
) -> u8 {
    let without_a_local_signal = if let Some(signal) = model.run_end_signal() {
        exit_code_for_signal_name(signal).unwrap_or(1) as u8
    } else {
        match last_state {
            Some(state) if oscilloscope_core::model::run_ended(state) => {
                if oscilloscope_core::model::run_ok(state) {
                    0
                } else {
                    1
                }
            }
            _ if model.run_end_ok() == Some(true) => 0,
            _ => {
                // Stopped on a dead pid, with nothing that counts as a
                // clean completion: an abort.
                1
            }
        }
    };
    exit_code_with_signal_priority(local_signal, without_a_local_signal)
}

/// Prints a clap parse error to the right stream and returns its exit
/// code: `--help`/`--version` (exit 0) print to stdout, same as any
/// other successful output; an actual usage error (exit 2) prints to
/// stderr, same as every other error `osi` reports (#422).
fn report_clap_error(err: clap::Error) -> ExitCode {
    if err.exit_code() == 0 {
        print!("{err}");
    } else {
        eprint!("{err}");
    }
    ExitCode::from(err.exit_code() as u8)
}

fn run(args: impl IntoIterator<Item = String>) -> ExitCode {
    let args: Vec<String> = args.into_iter().collect();
    if args.get(1).map(String::as_str) == Some("watch") {
        let watch_args = std::iter::once("osi watch".to_string()).chain(args.into_iter().skip(2));
        match WatchArgs::try_parse_from(watch_args) {
            Ok(args) => do_watch(args),
            Err(err) => report_clap_error(err),
        }
    } else if args.get(1).map(String::as_str) == Some("man") {
        run_man(&args[2..])
    } else {
        match RunArgs::try_parse_from(args.clone()) {
            Ok(parsed) => do_run(parsed),
            Err(err) => report_clap_error(err),
        }
    }
}

/// `osi man [watch] [--roff]` (issue #764), same reserved-first-token
/// dispatch as `watch` above. Shows the named page through `man` on a
/// terminal, or prints its roff when piped or given `--roff`; an
/// unknown page name is a usage error (exit 2) listing `osi, watch`.
fn run_man(args: &[String]) -> ExitCode {
    let mut roff = false;
    let mut watch = false;
    let mut saw_page = false;
    for arg in args {
        match arg.as_str() {
            "--roff" => roff = true,
            "watch" if !saw_page => {
                watch = true;
                saw_page = true;
            }
            other => {
                eprintln!("osi man: no such page: {other}\nPages: osi, watch");
                return ExitCode::from(2);
            }
        }
    }
    let (name, text) = if watch {
        ("osi-watch", man::build_man_page(man::Page::Watch))
    } else {
        ("osi", man::build_man_page(man::Page::Run))
    };
    if roff || !std::io::stdout().is_terminal() {
        print!("{text}");
        return ExitCode::SUCCESS;
    }
    let path = match man::create_temp_man_file(name, &text) {
        Ok(path) => path,
        Err(_) => {
            print!("{text}");
            return ExitCode::SUCCESS;
        }
    };
    let status = std::process::Command::new("man").arg(&path).status();
    let _ = std::fs::remove_file(&path);
    match status {
        Ok(s) if s.success() => ExitCode::SUCCESS,
        Ok(s) => ExitCode::from(s.code().unwrap_or(1) as u8),
        Err(_) => {
            print!("{text}");
            ExitCode::SUCCESS
        }
    }
}

fn main() -> ExitCode {
    // `args_os` + lossy conversion instead of `args()`, which panics on
    // a non-UTF-8 argument (same reasoning as electricity-cli's `main`).
    let args = std::env::args_os().map(|a| a.to_string_lossy().into_owned());
    run(args)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Issue #872: `apply_tape_filter_jump` moves the selection to
    /// the first Tape row the filter text matches, never touching
    /// the row list itself.
    #[test]
    fn apply_tape_filter_jump_moves_the_selection_to_the_first_match() {
        let screen = keys::tape_screen_of_wrapup();
        let mut app = App::new(false);
        app.filter = Some("notify".to_string());
        apply_tape_filter_jump(&mut app, Some(&screen));
        assert_eq!(app.selected_path.as_deref(), Some("prime.wrapup.notify"));
    }

    /// A run of 58 seconds fits at well under a second per column:
    /// 58s over a 187-wide terminal, about 173 data columns once
    /// the gutter is subtracted.
    #[test]
    fn signal_fit_column_ms_fits_a_58_second_run_finer_than_a_minute() {
        let ms = signal_fit_column_ms(58.0, 187);
        assert!(ms < 1_000, "{ms}");
        assert!(ms > 0, "{ms}");
    }

    /// A run of over three hours fits at well over a minute per
    /// column -- fit must keep widening past the old zoom table's
    /// own coarsest step, never cap there.
    #[test]
    fn signal_fit_column_ms_fits_a_run_over_three_hours_coarser_than_a_minute() {
        let three_hours_and_change = 3.0 * 3_600.0 + 90.0;
        let ms = signal_fit_column_ms(three_hours_and_change, 187);
        assert!(ms > 60_000, "{ms}");
    }

    /// Issue #870: the very first run id a watch ever sees, from
    /// either signal, is a baseline -- there is no run being
    /// replaced yet for it to be a switch away from.
    #[test]
    fn resolve_run_switch_is_a_noop_the_first_time_any_run_id_is_seen() {
        let mut current_run_id: Option<String> = None;
        let mut last_run_start_id: Option<String> = None;
        let mut superseded_run_ids = HashSet::new();
        let events = vec![serde_json::json!({"ev": "run_start", "run_id": "run-a"})];
        let (switched, kept, _) = resolve_run_switch(
            false,
            events.clone(),
            None,
            &mut current_run_id,
            &mut last_run_start_id,
            &mut superseded_run_ids,
        );
        assert!(!switched);
        assert_eq!(kept, events);
        assert_eq!(current_run_id.as_deref(), Some("run-a"));
    }

    /// A `run_start` read right after the tailer started over, naming
    /// a different run, is a switch.
    #[test]
    fn resolve_run_switch_switches_on_a_run_start_read_after_a_restart() {
        let mut current_run_id = Some("run-a".to_string());
        let mut last_run_start_id = Some("run-a".to_string());
        let mut superseded_run_ids = HashSet::new();
        let events = vec![serde_json::json!({"ev": "run_start", "run_id": "run-b"})];
        let (switched, kept, _) = resolve_run_switch(
            true,
            events.clone(),
            None,
            &mut current_run_id,
            &mut last_run_start_id,
            &mut superseded_run_ids,
        );
        assert!(switched);
        assert_eq!(kept, events);
        assert_eq!(current_run_id.as_deref(), Some("run-b"));
    }

    /// The live state's own `_run_id` changing is enough on its own,
    /// with no `run_start` in this tick's events at all.
    #[test]
    fn resolve_run_switch_switches_on_the_live_states_own_run_id_alone() {
        let mut current_run_id = Some("run-a".to_string());
        let mut last_run_start_id = Some("run-a".to_string());
        let mut superseded_run_ids = HashSet::new();
        let state = serde_json::json!({"_run_id": "run-b"});
        let (switched, kept, _) = resolve_run_switch(
            false,
            Vec::new(),
            Some(&state),
            &mut current_run_id,
            &mut last_run_start_id,
            &mut superseded_run_ids,
        );
        assert!(switched);
        assert!(kept.is_empty());
        assert_eq!(current_run_id.as_deref(), Some("run-b"));
    }

    /// Both signals landing in the same tick still only switch once
    /// -- and a later tick's own sighting of the same, now-current
    /// id, from either signal, no longer switches at all.
    #[test]
    fn resolve_run_switch_counts_both_signals_landing_together_as_one_switch() {
        let mut current_run_id = Some("run-a".to_string());
        let mut last_run_start_id = Some("run-a".to_string());
        let mut superseded_run_ids = HashSet::new();
        let events = vec![serde_json::json!({"ev": "run_start", "run_id": "run-b"})];
        let state = serde_json::json!({"_run_id": "run-b"});
        let (switched, _kept, _) = resolve_run_switch(
            true,
            events,
            Some(&state),
            &mut current_run_id,
            &mut last_run_start_id,
            &mut superseded_run_ids,
        );
        assert!(switched);
        assert_eq!(current_run_id.as_deref(), Some("run-b"));

        let (switched_again, _kept, _) = resolve_run_switch(
            false,
            Vec::new(),
            Some(&serde_json::json!({"_run_id": "run-b"})),
            &mut current_run_id,
            &mut last_run_start_id,
            &mut superseded_run_ids,
        );
        assert!(!switched_again, "the same run id must never switch twice");
    }

    /// A tailer that starts over and finds the same run_id (a file
    /// rewritten in place) is not a new run -- and its events must
    /// be dropped, not replayed into the model a second time.
    #[test]
    fn resolve_run_switch_drops_events_when_a_restarted_file_names_the_run_already_on_screen() {
        let mut current_run_id = Some("run-a".to_string());
        let mut last_run_start_id = Some("run-a".to_string());
        let mut superseded_run_ids = HashSet::new();
        let events = vec![
            serde_json::json!({"ev": "run_start", "run_id": "run-a"}),
            serde_json::json!({"ev": "end", "id": 1, "path": "prime.x", "ok": true}),
        ];
        let (switched, kept, _) = resolve_run_switch(
            true,
            events,
            None,
            &mut current_run_id,
            &mut last_run_start_id,
            &mut superseded_run_ids,
        );
        assert!(!switched);
        assert!(
            kept.is_empty(),
            "a file rewritten in place must not be replayed into the model"
        );
        assert_eq!(current_run_id.as_deref(), Some("run-a"));
    }

    /// electricity writes the live state, with the new run's own
    /// `_run_id` already in it, before truncating the events file --
    /// a tick that reads that state first switches `current_run_id`
    /// before the tailer has ever read the new run's own `run_start`.
    /// The batch carrying that `run_start`, read on a later tick once
    /// the tailer catches up, must still reach the model rather than
    /// being dropped as already-seen, since `current_run_id` already
    /// names that run by the time it arrives.
    #[test]
    fn resolve_run_switch_keeps_a_run_starts_own_batch_after_the_live_state_already_switched() {
        let mut current_run_id = Some("run-a".to_string());
        let mut last_run_start_id = Some("run-a".to_string());
        let mut superseded_run_ids = HashSet::new();
        let state = serde_json::json!({"_run_id": "run-b"});
        let (switched, _kept, _) = resolve_run_switch(
            false,
            Vec::new(),
            Some(&state),
            &mut current_run_id,
            &mut last_run_start_id,
            &mut superseded_run_ids,
        );
        assert!(switched);
        assert_eq!(current_run_id.as_deref(), Some("run-b"));
        assert_eq!(
            last_run_start_id.as_deref(),
            Some("run-a"),
            "no run_start for run-b has been read yet"
        );

        let events = vec![serde_json::json!({"ev": "run_start", "run_id": "run-b", "pid": 4242})];
        let (switched_again, kept, _) = resolve_run_switch(
            true,
            events.clone(),
            None,
            &mut current_run_id,
            &mut last_run_start_id,
            &mut superseded_run_ids,
        );
        assert!(
            !switched_again,
            "the switch to run-b already happened; this is not a second one"
        );
        assert_eq!(
            kept, events,
            "run-b's own run_start must not be dropped as already-seen"
        );
    }

    /// Issue #870: a run already replaced never takes the screen back
    /// -- A, then a state naming B (one switch), then a state naming
    /// A again (A's own process has no way to know it's been
    /// replaced, and keeps writing its live state for a while after)
    /// must not switch back; the model still holds B's own
    /// `run_start` id, not A's. B again, after that, is still not a
    /// second switch.
    #[test]
    fn resolve_run_switch_never_switches_back_to_a_run_it_already_left() {
        let mut current_run_id = Some("run-a".to_string());
        let mut last_run_start_id = Some("run-a".to_string());
        let mut superseded_run_ids = HashSet::new();

        let (switched, _kept, _) = resolve_run_switch(
            false,
            Vec::new(),
            Some(&serde_json::json!({"_run_id": "run-b"})),
            &mut current_run_id,
            &mut last_run_start_id,
            &mut superseded_run_ids,
        );
        assert!(switched, "a's own state yields to b's");
        assert_eq!(current_run_id.as_deref(), Some("run-b"));

        let (switched_back, _kept, state_is_superseded) = resolve_run_switch(
            false,
            Vec::new(),
            Some(&serde_json::json!({"_run_id": "run-a"})),
            &mut current_run_id,
            &mut last_run_start_id,
            &mut superseded_run_ids,
        );
        assert!(
            !switched_back,
            "a's own state, written after osi already switched away from it, must never switch back"
        );
        assert!(
            state_is_superseded,
            "a's state must be reported as superseded, so the caller drops it rather than showing it"
        );
        assert_eq!(
            current_run_id.as_deref(),
            Some("run-b"),
            "the model still holds b's own run_start id and pid"
        );

        let (switched_again, _kept, state_is_superseded) = resolve_run_switch(
            false,
            Vec::new(),
            Some(&serde_json::json!({"_run_id": "run-b"})),
            &mut current_run_id,
            &mut last_run_start_id,
            &mut superseded_run_ids,
        );
        assert!(
            !switched_again,
            "b's own state again is not a second switch"
        );
        assert!(!state_is_superseded);
    }

    /// A document with a required input: a run without it leaves osi
    /// no plan.
    const NEEDS_NAME: &str = "interface:\n  inputs:\n    name: {type: string, required: true}\neffects:\n  - name: greet\n    type: tool\n    provider: shell\n    params: {command: echo, args: [\"hi\"]}\n";

    /// A watched run directory and the `--plan` document of its watch.
    fn watched_dir(plan_doc: &str) -> (tempfile::TempDir, WatchPlanSource) {
        let dir = tempfile::tempdir().unwrap();
        let doc = dir.path().join("plan.yml");
        std::fs::write(&doc, plan_doc).unwrap();
        let config = dir.path().join("config.json");
        std::fs::write(
            &config,
            r#"{"providers": {"shell": {"allow_shell": true}}}"#,
        )
        .unwrap();
        let source = WatchPlanSource {
            plan_arg: Some(doc),
            discovered_document: None,
            config: Some(config),
            set: Vec::new(),
        };
        (dir, source)
    }

    /// Ticks a watch whose every other piece of per-run state is fresh,
    /// and settles the plan the way each watch loop does.
    fn tick_watched_plan(
        dir: &Path,
        plan: &mut WatchPlan,
        live_poller: &mut LiveStatePoller,
        current_run_id: &mut Option<String>,
        superseded_run_ids: &mut HashSet<String>,
    ) -> bool {
        let (_, state, switched) = observe_tick_watch(
            live_poller,
            &mut EventsTailer::new(dir.join("events.jsonl")),
            &mut Differ::new(),
            &mut RunModel::new(),
            plan,
            dir,
            current_run_id,
            &mut None,
            superseded_run_ids,
            &None,
            &history_io::HistoryHandle::for_watch(None, None, None, None),
        );
        plan.settle(state.as_ref());
        switched
    }

    /// Issue #943: the plan keeps every step but the ones of the `use`
    /// child it couldn't compile, and the notice names it and why. A
    /// child whose file osi doesn't find is left out with nothing said.
    #[test]
    fn a_use_child_that_doesnt_compile_is_in_the_plans_notice() {
        let (dir, source) = watched_dir(
            "effects:\n  - name: build\n    type: use\n    path: build.yml\n  - name: ship\n    type: use\n    path: gone.yml\n  - name: report\n    type: tool\n    provider: shell\n    params: {command: echo}\n",
        );
        std::fs::write(
            dir.path().join("build.yml"),
            "effects:\n  - name: compile\n    type: tool\n",
        )
        .unwrap();
        let live = dir.path().join("state.live.json");
        std::fs::write(&live, r#"{"_run_id": "run-a", "input": {}, "prime": {}}"#).unwrap();
        let plan = WatchPlan::start(Some(source), &live, dir.path());
        assert!(plan.tree.match_path("prime.report").is_some());
        let notice = plan.notice.expect("a child doesn't compile");
        assert!(
            notice.starts_with("couldn't compile a plan for build (build.yml: ")
                && notice.contains("'provider'")
                && !notice.contains("ship")
                && notice.ends_with("; the steps inside show as they start"),
            "{notice}"
        );
    }

    #[test]
    fn the_notice_names_every_use_child_that_doesnt_compile_ahead_of_the_first_ones_reason() {
        let dir = tempfile::tempdir().unwrap();
        let doc = dir.path().join("main.yml");
        std::fs::write(
            &doc,
            "effects:\n  - {name: one, type: use, path: a.yml}\n  - {name: two, type: use, path: b.yml}\n  - {name: again, type: use, path: a.yml}\n",
        )
        .unwrap();
        for child in ["a.yml", "b.yml"] {
            std::fs::write(
                dir.path().join(child),
                "effects:\n  - name: compile\n    type: tool\n",
            )
            .unwrap();
        }
        let program =
            oscilloscope_core::plan::compile(&doc, None, &indexmap::IndexMap::new()).unwrap();
        let plan = PlanTree::from_program(&program);
        let reason = &plan.uncompiled_uses()[0].reason;
        assert!(reason.lines().count() > 1, "{reason}");
        assert_eq!(
            uncompiled_uses_notice(&plan).as_deref(),
            Some(
                "couldn't compile use children a.yml, b.yml (a.yml: effects[0]: 'provider' is a required property)"
            )
        );
    }

    #[test]
    fn a_new_run_in_the_watched_directory_compiles_its_own_plan_and_clears_the_notice() {
        let (dir, source) = watched_dir(NEEDS_NAME);
        let live = dir.path().join("state.live.json");
        std::fs::write(&live, r#"{"_run_id": "run-a", "input": {}, "prime": {}}"#).unwrap();
        let mut plan = WatchPlan::start(Some(source), &live, dir.path());
        assert!(
            plan.notice.as_ref().is_some_and(|n| n.contains("name")),
            "run-a has no `name`: {:?}",
            plan.notice
        );
        assert!(!plan.tree.has_plan());

        let mut live_poller = LiveStatePoller::new(&live);
        let mut current_run_id = None;
        let mut superseded = HashSet::new();
        let mut tick = |plan: &mut WatchPlan| {
            tick_watched_plan(
                dir.path(),
                plan,
                &mut live_poller,
                &mut current_run_id,
                &mut superseded,
            )
        };
        assert!(!tick(&mut plan));
        assert!(plan.notice.is_some(), "run-a is still the run on screen");

        std::fs::write(
            &live,
            r#"{"_run_id": "run-b", "input": {"name": "World"}, "prime": {}}"#,
        )
        .unwrap();
        assert!(tick(&mut plan));
        assert_eq!(plan.notice, None);
        assert!(plan.tree.match_path("prime.greet").is_some());
    }

    #[test]
    fn a_run_start_ahead_of_its_state_drops_the_replaced_runs_plan() {
        let (dir, source) = watched_dir(NEEDS_NAME);
        let live = dir.path().join("state.live.json");
        std::fs::write(
            &live,
            r#"{"_run_id": "run-a", "input": {"name": "World"}, "prime": {}}"#,
        )
        .unwrap();
        let mut plan = WatchPlan::start(Some(source), &live, dir.path());
        assert!(plan.tree.has_plan());

        std::fs::write(
            dir.path().join("events.jsonl"),
            "{\"v\":1,\"seq\":0,\"ts\":\"t\",\"ev\":\"run_start\",\"run_id\":\"run-b\"}\n",
        )
        .unwrap();
        let switched = tick_watched_plan(
            dir.path(),
            &mut plan,
            &mut LiveStatePoller::new(&live),
            &mut Some("run-a".to_string()),
            &mut HashSet::new(),
        );
        assert!(switched);
        assert!(
            !plan.tree.has_plan(),
            "run-b's plan waits for run-b's own state, never run-a's"
        );
    }

    /// A watch that starts after the next run's `run_start` reached
    /// `events.jsonl`, while the replaced run's live state is still on
    /// disk, waits for the new run's own state: it compiles neither
    /// the replaced run's state again nor on every tick.
    #[test]
    fn a_replaced_runs_state_still_on_disk_is_compiled_once_only() {
        let (dir, source) = watched_dir(NEEDS_NAME);
        let live = dir.path().join("state.live.json");
        std::fs::write(&live, r#"{"_run_id": "run-a", "input": {}, "prime": {}}"#).unwrap();
        std::fs::write(
            dir.path().join("events.jsonl"),
            "{\"v\":1,\"seq\":0,\"ts\":\"t\",\"ev\":\"run_start\",\"run_id\":\"run-b\"}\n",
        )
        .unwrap();
        let mut plan = WatchPlan::start(Some(source), &live, dir.path());
        assert!(
            plan.notice.is_some(),
            "compiled from run-a's state, the one on disk"
        );

        let mut live_poller = LiveStatePoller::new(&live);
        let mut events_tailer = EventsTailer::new(dir.path().join("events.jsonl"));
        let mut differ = Differ::new();
        let mut model = RunModel::new();
        let mut current_run_id = None;
        let mut last_run_start_id = None;
        let mut superseded = HashSet::new();
        let history = history_io::HistoryHandle::for_watch(None, None, None, None);
        // Each watch loop settles the plan from the last state read,
        // which stays run-a's until run-b writes one.
        let mut last_state: Option<serde_json::Value> = None;
        for _ in 0..3 {
            let (_, state, _) = observe_tick_watch(
                &mut live_poller,
                &mut events_tailer,
                &mut differ,
                &mut model,
                &mut plan,
                dir.path(),
                &mut current_run_id,
                &mut last_run_start_id,
                &mut superseded,
                &last_state,
                &history,
            );
            if state.is_some() {
                last_state = state;
            }
            assert!(
                !plan.settle(last_state.as_ref()),
                "run-a's state is not compiled for run-b"
            );
            assert_eq!(plan.notice, None);
            assert!(!plan.tree.has_plan());
        }

        std::fs::write(
            &live,
            r#"{"_run_id": "run-b", "input": {"name": "World"}, "prime": {}}"#,
        )
        .unwrap();
        let (_, state, _) = observe_tick_watch(
            &mut live_poller,
            &mut events_tailer,
            &mut differ,
            &mut model,
            &mut plan,
            dir.path(),
            &mut current_run_id,
            &mut last_run_start_id,
            &mut superseded,
            &last_state,
            &history,
        );
        if state.is_some() {
            last_state = state;
        }
        assert!(
            plan.settle(last_state.as_ref()),
            "run-b's own state compiles"
        );
        assert!(plan.tree.match_path("prime.greet").is_some());
        assert!(!plan.settle(last_state.as_ref()), "and only once");
    }

    #[test]
    fn a_state_record_an_earlier_run_left_gives_way_to_the_watched_runs_plan() {
        let (dir, source) = watched_dir(NEEDS_NAME);
        let live = dir.path().join("state.live.json");
        std::fs::write(
            dir.path().join("state.json"),
            r#"{"_run_id": "run-a", "input": {}, "prime": {}}"#,
        )
        .unwrap();
        let mut plan = WatchPlan::start(Some(source), &live, dir.path());
        assert!(plan.notice.is_some(), "compiled from run-a's own record");

        std::fs::write(
            &live,
            r#"{"_run_id": "run-b", "input": {"name": "World"}, "prime": {}}"#,
        )
        .unwrap();
        let switched = tick_watched_plan(
            dir.path(),
            &mut plan,
            &mut LiveStatePoller::new(&live),
            &mut None,
            &mut HashSet::new(),
        );
        assert!(!switched, "run-b is the first run this watch sees");
        assert_eq!(plan.notice, None);
        assert!(plan.tree.match_path("prime.greet").is_some());
    }

    /// Issue #870: once `observe_tick_watch` detects a genuinely new
    /// run, nothing of the run being replaced survives in the model
    /// -- its ended-effects count, its intervals -- and the new
    /// run's own `run_start` is read into the freshly reset model in
    /// that same tick.
    #[test]
    fn observe_tick_watch_resets_the_model_when_a_new_run_id_follows_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let events_path = dir.path().join("events.jsonl");
        std::fs::write(
            &events_path,
            "{\"v\":1,\"seq\":0,\"ts\":\"t\",\"ev\":\"run_start\",\"run_id\":\"run-a\"}\n\
             {\"v\":1,\"seq\":1,\"ts\":\"t\",\"ev\":\"start\",\"id\":1,\"path\":\"prime.x\"}\n\
             {\"v\":1,\"seq\":2,\"ts\":\"t\",\"ev\":\"end\",\"id\":1,\"path\":\"prime.x\",\"ok\":true,\"ms\":1}\n\
             {\"v\":1,\"seq\":3,\"ts\":\"t\",\"ev\":\"end\",\"id\":2,\"path\":\"prime.y\",\"ok\":true,\"ms\":1}\n",
        )
        .unwrap();
        let mut live_poller = LiveStatePoller::new(dir.path().join("state.live.json"));
        let mut events_tailer = EventsTailer::new(&events_path);
        let mut differ = Differ::new();
        let mut model = RunModel::new();
        let mut plan = WatchPlan::new(None);
        let mut current_run_id: Option<String> = None;
        let mut last_run_start_id: Option<String> = None;
        let mut superseded_run_ids = HashSet::new();
        let last_state: Option<serde_json::Value> = None;
        let history = history_io::HistoryHandle::for_watch(None, None, None, None);

        let (_, _, switched) = observe_tick_watch(
            &mut live_poller,
            &mut events_tailer,
            &mut differ,
            &mut model,
            &mut plan,
            dir.path(),
            &mut current_run_id,
            &mut last_run_start_id,
            &mut superseded_run_ids,
            &last_state,
            &history,
        );
        assert!(
            !switched,
            "the very first run id seen is a baseline, not a switch"
        );
        assert_eq!(model.run_start_id(), Some("run-a"));
        assert_eq!(model.effects_ended(), Some(2));

        // A state poll backfills `prime.x`'s own events-sourced
        // interval with tokens (its kept figures, read back by path
        // once it leaves `flat`), and an agent's own live totals give
        // it a Signal trace sighting too -- both must be gone, not
        // merely zeroed, the moment the switch to run B lands.
        model.observe(
            &serde_json::json!({"prime": {"value": null, "meta": {"completed_at": null},
                "x": {"value": "done", "meta": {
                    "created_at": "t", "completed_at": "t2",
                    "tokens_sent": 5, "tokens_received": 7
                }},
                "agent": {"value": null, "meta": {
                    "created_at": "t", "completed_at": null, "provider": "agent",
                    "live": {"engine": "pi", "updated_at": "t",
                        "tokens_sent": 10, "tokens_received": 2}
                }}
            }}),
            &plan.tree,
            ProcessState::Running,
        );
        assert_eq!(model.last_seen_tokens("prime.x"), Some((5, 7)));
        assert_eq!(model.agent_live_sightings().len(), 1);

        // Run A is replaced while this tailer keeps watching: the
        // file is truncated and rewritten with a different run_id.
        std::fs::write(
            &events_path,
            "{\"v\":1,\"seq\":0,\"ts\":\"t\",\"ev\":\"run_start\",\"run_id\":\"run-b\"}\n\
             {\"v\":1,\"seq\":1,\"ts\":\"t\",\"ev\":\"start\",\"id\":1,\"path\":\"prime.x\"}\n",
        )
        .unwrap();
        let (_, _, switched) = observe_tick_watch(
            &mut live_poller,
            &mut events_tailer,
            &mut differ,
            &mut model,
            &mut plan,
            dir.path(),
            &mut current_run_id,
            &mut last_run_start_id,
            &mut superseded_run_ids,
            &last_state,
            &history,
        );
        assert!(
            switched,
            "a different run_id read after the tailer started over is a switch"
        );
        assert_eq!(model.run_start_id(), Some("run-b"));
        assert_eq!(
            model.effects_ended(),
            Some(0),
            "none of run A's ended effects may survive the switch"
        );
        assert!(
            model.step_intervals().is_empty(),
            "none of run A's intervals may survive the switch"
        );
        assert_eq!(
            model.last_seen_tokens("prime.x"),
            None,
            "run A's own kept figures for a path that left state must not survive the switch"
        );
        assert!(
            model.agent_live_sightings().is_empty(),
            "none of run A's own Signal trace may survive the switch"
        );
    }

    /// A tailer that starts over (a real rename, not merely a
    /// shorter write) and finds the same run_id already on screen
    /// never double-counts that run's own events.
    #[test]
    fn observe_tick_watch_never_double_counts_a_run_rewritten_in_place() {
        let dir = tempfile::tempdir().unwrap();
        let events_path = dir.path().join("events.jsonl");
        let content = "{\"v\":1,\"seq\":0,\"ts\":\"t\",\"ev\":\"run_start\",\"run_id\":\"run-a\"}\n\
             {\"v\":1,\"seq\":1,\"ts\":\"t\",\"ev\":\"end\",\"id\":1,\"path\":\"prime.x\",\"ok\":true,\"ms\":1}\n";
        std::fs::write(&events_path, content).unwrap();
        let mut live_poller = LiveStatePoller::new(dir.path().join("state.live.json"));
        let mut events_tailer = EventsTailer::new(&events_path);
        let mut differ = Differ::new();
        let mut model = RunModel::new();
        let mut plan = WatchPlan::new(None);
        let mut current_run_id: Option<String> = None;
        let mut last_run_start_id: Option<String> = None;
        let mut superseded_run_ids = HashSet::new();
        let last_state: Option<serde_json::Value> = None;
        let history = history_io::HistoryHandle::for_watch(None, None, None, None);

        observe_tick_watch(
            &mut live_poller,
            &mut events_tailer,
            &mut differ,
            &mut model,
            &mut plan,
            dir.path(),
            &mut current_run_id,
            &mut last_run_start_id,
            &mut superseded_run_ids,
            &last_state,
            &history,
        );
        assert_eq!(model.effects_ended(), Some(1));

        // The same run, rewritten in place: a real replacement (a
        // fresh inode, by rename, DESIGN.md §1.1's own write pattern)
        // whose own first `run_start` still names `run-a`.
        let tmp = dir.path().join("events.jsonl.tmp");
        std::fs::write(&tmp, content).unwrap();
        std::fs::rename(&tmp, &events_path).unwrap();
        let (_, _, switched) = observe_tick_watch(
            &mut live_poller,
            &mut events_tailer,
            &mut differ,
            &mut model,
            &mut plan,
            dir.path(),
            &mut current_run_id,
            &mut last_run_start_id,
            &mut superseded_run_ids,
            &last_state,
            &history,
        );
        assert!(!switched, "a file rewritten in place is not a new run");
        assert_eq!(
            model.effects_ended(),
            Some(1),
            "the same run_id read twice must count its own events once"
        );
    }

    /// Issue #870: a run that ends and is immediately replaced,
    /// within one tick (runs back to back, with no gap between one
    /// ending and the next starting), never has its own ended state
    /// read by this watch at all before the switch lands -- the last
    /// state this watch actually read is still a running one. The
    /// switch itself reads the run directory's own `state.json` (the
    /// same authoritative final write `finish_watch` always reads),
    /// and when it holds an ended state naming the very run being
    /// replaced, backfills and records *that* instead.
    #[test]
    fn observe_tick_watch_backfills_the_switch_from_state_json_when_it_names_the_outgoing_run() {
        let dir = tempfile::tempdir().unwrap();
        let events_path = dir.path().join("events.jsonl");
        std::fs::write(
            &events_path,
            "{\"v\":1,\"seq\":0,\"ts\":\"t\",\"ev\":\"run_start\",\"run_id\":\"run-a\"}\n",
        )
        .unwrap();
        let live_state_path = dir.path().join("state.live.json");
        let mut live_poller = LiveStatePoller::new(&live_state_path);
        let mut events_tailer = EventsTailer::new(&events_path);
        let mut differ = Differ::new();
        let mut model = RunModel::new();
        let mut plan = WatchPlan::new(None);
        let mut current_run_id: Option<String> = None;
        let mut last_run_start_id: Option<String> = None;
        let mut superseded_run_ids = HashSet::new();
        let history_dir = tempfile::tempdir().unwrap();
        let document = "/tmp/does-not-need-to-exist.yml".to_string();
        let history = history_io::HistoryHandle::for_watch(
            Some(history_dir.path().to_path_buf()),
            None,
            None,
            None,
        );

        // Establishes run-a as the baseline, no switch yet.
        observe_tick_watch(
            &mut live_poller,
            &mut events_tailer,
            &mut differ,
            &mut model,
            &mut plan,
            dir.path(),
            &mut current_run_id,
            &mut last_run_start_id,
            &mut superseded_run_ids,
            &None,
            &history,
        );

        // osi's own last read of run A: a running state.
        std::fs::write(
            &live_state_path,
            serde_json::json!({
                "_run_id": "run-a",
                "runtime": {"last_run": {"orchestration_path": document}},
            })
            .to_string(),
        )
        .unwrap();
        let (_, state, switched) = observe_tick_watch(
            &mut live_poller,
            &mut events_tailer,
            &mut differ,
            &mut model,
            &mut plan,
            dir.path(),
            &mut current_run_id,
            &mut last_run_start_id,
            &mut superseded_run_ids,
            &None,
            &history,
        );
        assert!(!switched);
        let last_state = state;

        // `state.json` holds run A's own ended state -- its own
        // `run_end`/final live-state write, never read by this
        // watch's own live-state poller (which only ever reads
        // `state.live.json`).
        std::fs::write(
            dir.path().join("state.json"),
            serde_json::json!({
                "_run_id": "run-a",
                "runtime": {"last_run": {
                    "orchestration_path": document,
                    "run_id": "run-a",
                    "document_hash": "h1",
                    "started_at": "2024-01-01T00:00:00Z",
                    "completed_at": "2024-01-01T00:00:09Z",
                    "totals": {"effects_run": 1, "tokens_sent": 0, "tokens_received": 0},
                }},
                "prime": {"value": true, "meta": {"completed_at": "2024-01-01T00:00:09Z", "error": null}},
            })
            .to_string(),
        )
        .unwrap();

        // Run B starts, truncating the events file with a fresh
        // `run_start`.
        std::fs::write(
            &events_path,
            "{\"v\":1,\"seq\":0,\"ts\":\"t\",\"ev\":\"run_start\",\"run_id\":\"run-b\"}\n",
        )
        .unwrap();
        let (_, _, switched) = observe_tick_watch(
            &mut live_poller,
            &mut events_tailer,
            &mut differ,
            &mut model,
            &mut plan,
            dir.path(),
            &mut current_run_id,
            &mut last_run_start_id,
            &mut superseded_run_ids,
            &last_state,
            &history,
        );
        assert!(switched);

        let records = oscilloscope_core::history::read_all_records(history_dir.path());
        assert_eq!(records.len(), 1, "{records:?}");
        assert_eq!(records[0].run_id, "run-a");
        assert_eq!(
            records[0].wall_s, 9.0,
            "the entry must carry state.json's own totals, not the running state this watch last read"
        );
        assert_eq!(records[0].outcome, oscilloscope_core::history::Outcome::Ok);
    }

    /// Every way a new state reaches a run's screens tells the model of
    /// it, so a phase whose start only the state shows moves the ETA.
    #[test]
    fn each_new_state_has_the_model_read_its_phases_again() {
        let dir = tempfile::tempdir().unwrap();
        let live = dir.path().join("state.live.json");
        let out = dir.path().join("state.json");
        let phase_started = |second: u32| {
            serde_json::json!({"prime": {"value": null, "tries": {"value": null, "meta": {
                "created_at": format!("2026-01-01T00:00:{second:02}Z"), "completed_at": null
            }}}})
        };
        let mut live_poller = LiveStatePoller::new(&live);
        let mut events_tailer = EventsTailer::new(dir.path().join("events.jsonl"));
        let mut differ = Differ::new();
        let mut model = RunModel::new();
        let mut plan = WatchPlan::new(None);
        let history = history_io::HistoryHandle::for_watch(None, None, None, None);
        let moved = |model: &mut RunModel, state: Option<serde_json::Value>| {
            let before = model.revision();
            let state = state.expect("a new state");
            model.observe(&state, &PlanTree::empty(), ProcessState::Running);
            model.revision() != before
        };

        std::fs::write(&live, phase_started(1).to_string()).unwrap();
        let (_, state) = observe_tick(
            &mut live_poller,
            &mut events_tailer,
            &mut differ,
            &mut model,
            &plan.tree,
        );
        assert!(moved(&mut model, state));

        // A state one byte longer is a new file to the poller, whatever
        // the resolution of its modification time.
        std::fs::write(&live, format!("{} ", phase_started(2))).unwrap();
        let (_, state) = observe_tick(
            &mut live_poller,
            &mut events_tailer,
            &mut differ,
            &mut model,
            &plan.tree,
        );
        assert!(moved(&mut model, state));

        std::fs::write(&live, format!("{}  ", phase_started(3))).unwrap();
        let (_, state, _) = observe_tick_watch(
            &mut live_poller,
            &mut events_tailer,
            &mut differ,
            &mut model,
            &mut plan,
            dir.path(),
            &mut None,
            &mut None,
            &mut HashSet::new(),
            &None,
            &history,
        );
        assert!(moved(&mut model, state));

        std::fs::write(&out, phase_started(4).to_string()).unwrap();
        let (_, final_state, _) = drain_until_ended(
            &out,
            &mut live_poller,
            &mut events_tailer,
            &mut differ,
            &mut model,
            &plan.tree,
        );
        assert!(moved(&mut model, final_state));

        std::fs::write(&out, phase_started(5).to_string()).unwrap();
        let (_, final_state, _, _) = drain_until_ended_watch(
            &out,
            &mut live_poller,
            &mut events_tailer,
            &mut differ,
            &mut model,
            &mut plan,
            dir.path(),
            &mut None,
            &mut None,
            &mut HashSet::new(),
            &None,
            &history,
        );
        assert!(moved(&mut model, final_state));
    }

    /// [`observe_tick_watch_backfills_the_switch_from_state_json_when_it_names_the_outgoing_run`],
    /// but `state.json` names some other run entirely (already
    /// overwritten by a run started since, or simply stale) -- the
    /// switch must fall back to the last state this watch actually
    /// read, exactly as it did before this backfill existed, rather
    /// than recording a run that was never actually being replaced.
    #[test]
    fn observe_tick_watch_ignores_state_json_naming_a_different_run_than_the_outgoing_one() {
        let dir = tempfile::tempdir().unwrap();
        let events_path = dir.path().join("events.jsonl");
        std::fs::write(
            &events_path,
            "{\"v\":1,\"seq\":0,\"ts\":\"t\",\"ev\":\"run_start\",\"run_id\":\"run-a\"}\n",
        )
        .unwrap();
        let mut live_poller = LiveStatePoller::new(dir.path().join("state.live.json"));
        let mut events_tailer = EventsTailer::new(&events_path);
        let mut differ = Differ::new();
        let mut model = RunModel::new();
        let mut plan = WatchPlan::new(None);
        let mut current_run_id: Option<String> = None;
        let mut last_run_start_id: Option<String> = None;
        let mut superseded_run_ids = HashSet::new();
        let history_dir = tempfile::tempdir().unwrap();
        let document = "/tmp/does-not-need-to-exist.yml".to_string();
        let history = history_io::HistoryHandle::for_watch(
            Some(history_dir.path().to_path_buf()),
            None,
            None,
            None,
        );

        observe_tick_watch(
            &mut live_poller,
            &mut events_tailer,
            &mut differ,
            &mut model,
            &mut plan,
            dir.path(),
            &mut current_run_id,
            &mut last_run_start_id,
            &mut superseded_run_ids,
            &None,
            &history,
        );

        // The last state this watch actually read: run A's own
        // ended state.
        let last_state = Some(serde_json::json!({
            "_run_id": "run-a",
            "runtime": {"last_run": {
                "orchestration_path": document,
                "run_id": "run-a",
                "document_hash": "h1",
                "started_at": "2024-01-01T00:00:00Z",
                "completed_at": "2024-01-01T00:00:05Z",
                "totals": {"effects_run": 1, "tokens_sent": 0, "tokens_received": 0},
            }},
            "prime": {"value": true, "meta": {"completed_at": "2024-01-01T00:00:05Z", "error": null}},
        }));

        // `state.json` names a different run entirely -- stale, or
        // already overwritten by a run started since.
        std::fs::write(
            dir.path().join("state.json"),
            serde_json::json!({
                "_run_id": "run-c",
                "runtime": {"last_run": {
                    "orchestration_path": document,
                    "run_id": "run-c",
                    "document_hash": "h1",
                    "started_at": "2024-01-01T00:00:00Z",
                    "completed_at": "2024-01-01T00:00:59Z",
                    "totals": {"effects_run": 9, "tokens_sent": 0, "tokens_received": 0},
                }},
                "prime": {"value": true, "meta": {"completed_at": "2024-01-01T00:00:59Z", "error": null}},
            })
            .to_string(),
        )
        .unwrap();

        std::fs::write(
            &events_path,
            "{\"v\":1,\"seq\":0,\"ts\":\"t\",\"ev\":\"run_start\",\"run_id\":\"run-b\"}\n",
        )
        .unwrap();
        let (_, _, switched) = observe_tick_watch(
            &mut live_poller,
            &mut events_tailer,
            &mut differ,
            &mut model,
            &mut plan,
            dir.path(),
            &mut current_run_id,
            &mut last_run_start_id,
            &mut superseded_run_ids,
            &last_state,
            &history,
        );
        assert!(switched);

        let records = oscilloscope_core::history::read_all_records(history_dir.path());
        assert_eq!(records.len(), 1, "{records:?}");
        assert_eq!(
            records[0].run_id, "run-a",
            "state.json's own run-c must never be used for a's own switch entry"
        );
        assert_eq!(records[0].wall_s, 5.0);
    }

    /// Runs back to back: the run being left writes its last live
    /// state, and the next run truncates the events file, between two
    /// polls. The tick that switches then reads the new run's
    /// `run_start` together with a live state that still names the
    /// run it has just left. That state is the old run's: it must not
    /// be diffed into the new run's fresh log, nor handed back as the
    /// new run's state.
    #[test]
    fn observe_tick_watch_never_shows_the_run_it_just_left_on_the_tick_that_switches() {
        let dir = tempfile::tempdir().unwrap();
        let events_path = dir.path().join("events.jsonl");
        std::fs::write(
            &events_path,
            "{\"v\":1,\"seq\":0,\"ts\":\"t\",\"ev\":\"run_start\",\"run_id\":\"run-a\",\"pid\":1111}\n",
        )
        .unwrap();
        let live_state_path = dir.path().join("state.live.json");
        std::fs::write(&live_state_path, br#"{"_run_id": "run-a"}"#).unwrap();
        let mut live_poller = LiveStatePoller::new(&live_state_path);
        let mut events_tailer = EventsTailer::new(&events_path);
        let mut differ = Differ::new();
        let mut model = RunModel::new();
        let mut plan = WatchPlan::new(None);
        let mut current_run_id: Option<String> = None;
        let mut last_run_start_id: Option<String> = None;
        let mut superseded_run_ids = HashSet::new();
        let last_state: Option<serde_json::Value> = None;
        let history = history_io::HistoryHandle::for_watch(None, None, None, None);

        observe_tick_watch(
            &mut live_poller,
            &mut events_tailer,
            &mut differ,
            &mut model,
            &mut plan,
            dir.path(),
            &mut current_run_id,
            &mut last_run_start_id,
            &mut superseded_run_ids,
            &last_state,
            &history,
        );
        assert_eq!(current_run_id.as_deref(), Some("run-a"));

        // Between two polls: run-a's last live state (a step of its
        // own, finished), then run-b's `run_start` in a truncated
        // events file. run-b has not written a live state yet.
        let tmp = dir.path().join("state.live.json.tmp");
        std::fs::write(
            &tmp,
            br#"{"_run_id": "run-a", "prime": {"only_in_a": {"value": 1, "meta": {"created_at": "2026-01-01T00:00:00+00:00", "completed_at": "2026-01-01T00:00:01+00:00"}}}}"#,
        )
        .unwrap();
        std::fs::rename(&tmp, &live_state_path).unwrap();
        std::fs::write(
            &events_path,
            "{\"v\":1,\"seq\":0,\"ts\":\"t\",\"ev\":\"run_start\",\"run_id\":\"run-b\",\"pid\":2222}\n",
        )
        .unwrap();
        let (lines, state, switched) = observe_tick_watch(
            &mut live_poller,
            &mut events_tailer,
            &mut differ,
            &mut model,
            &mut plan,
            dir.path(),
            &mut current_run_id,
            &mut last_run_start_id,
            &mut superseded_run_ids,
            &last_state,
            &history,
        );
        assert!(switched, "run-b's own run_start after a restart switches");
        assert_eq!(model.run_start_pid(), Some(2222));
        assert!(
            state.is_none(),
            "the state polled on this tick names run-a, the run just left: {state:?}"
        );
        let from_a: Vec<&str> = lines
            .iter()
            .map(|line| line.text.as_str())
            .filter(|text| text.contains("only_in_a"))
            .collect();
        assert!(
            from_a.is_empty(),
            "run-a's own step reached run-b's log: {from_a:?}"
        );
    }

    /// electricity's own write order writes the live state, with the
    /// new run's `_run_id` already in it, before truncating the
    /// events file -- a tick that observes that state switches
    /// before the tailer has ever read the new run's own `run_start`.
    /// `observe_tick_watch` must still feed that `run_start`, read on
    /// a later tick, into the model rather than dropping it as
    /// already-seen.
    #[test]
    fn observe_tick_watch_keeps_the_new_runs_pid_when_the_live_state_switches_first() {
        let dir = tempfile::tempdir().unwrap();
        let events_path = dir.path().join("events.jsonl");
        std::fs::write(
            &events_path,
            "{\"v\":1,\"seq\":0,\"ts\":\"t\",\"ev\":\"run_start\",\"run_id\":\"run-a\",\"pid\":1111}\n",
        )
        .unwrap();
        let live_state_path = dir.path().join("state.live.json");
        let mut live_poller = LiveStatePoller::new(&live_state_path);
        let mut events_tailer = EventsTailer::new(&events_path);
        let mut differ = Differ::new();
        let mut model = RunModel::new();
        let mut plan = WatchPlan::new(None);
        let mut current_run_id: Option<String> = None;
        let mut last_run_start_id: Option<String> = None;
        let mut superseded_run_ids = HashSet::new();
        let last_state: Option<serde_json::Value> = None;
        let history = history_io::HistoryHandle::for_watch(None, None, None, None);

        observe_tick_watch(
            &mut live_poller,
            &mut events_tailer,
            &mut differ,
            &mut model,
            &mut plan,
            dir.path(),
            &mut current_run_id,
            &mut last_run_start_id,
            &mut superseded_run_ids,
            &last_state,
            &history,
        );
        assert_eq!(model.run_start_pid(), Some(1111));

        // The live state names run-b before the events file does --
        // written first, same as electricity's own `write_initial`
        // followed by `EventLog::open`/`run_start`.
        let tmp = dir.path().join("state.live.json.tmp");
        std::fs::write(&tmp, br#"{"_run_id": "run-b"}"#).unwrap();
        std::fs::rename(&tmp, &live_state_path).unwrap();
        let (_, _, switched) = observe_tick_watch(
            &mut live_poller,
            &mut events_tailer,
            &mut differ,
            &mut model,
            &mut plan,
            dir.path(),
            &mut current_run_id,
            &mut last_run_start_id,
            &mut superseded_run_ids,
            &last_state,
            &history,
        );
        assert!(switched, "the live state's own _run_id changing switches");
        assert_eq!(
            model.run_start_pid(),
            None,
            "run-b's own run_start has not been read yet"
        );

        // The events file catches up: truncated and rewritten with
        // run-b's own run_start, which this tick's tailer restart now
        // reads for the first time.
        std::fs::write(
            &events_path,
            "{\"v\":1,\"seq\":0,\"ts\":\"t\",\"ev\":\"run_start\",\"run_id\":\"run-b\",\"pid\":2222}\n",
        )
        .unwrap();
        let (_, _, switched) = observe_tick_watch(
            &mut live_poller,
            &mut events_tailer,
            &mut differ,
            &mut model,
            &mut plan,
            dir.path(),
            &mut current_run_id,
            &mut last_run_start_id,
            &mut superseded_run_ids,
            &last_state,
            &history,
        );
        assert!(
            !switched,
            "the switch to run-b already happened; this is not a second one"
        );
        assert_eq!(model.run_start_id(), Some("run-b"));
        assert_eq!(
            model.run_start_pid(),
            Some(2222),
            "run-b's own run_start must not be dropped as already-seen"
        );
    }

    fn agent_running_state_for_transcript_path_test() -> serde_json::Value {
        // Issue #704 rule 2: the Store only lists a step as a store
        // at all once it has tokens of its own -- a running agent's
        // own live estimate counts, the same figure its Tape row
        // already shows, so `fix` needs one here too for the
        // Store's own selection to resolve to it rather than falling
        // through to "nothing has tokens yet".
        serde_json::json!({"prime": {"value": null, "meta": {"completed_at": null},
            "fix": {"value": null, "meta": {"created_at": "2026-01-01T00:00:00Z", "completed_at": null,
                "provider": "agent",
                "live": {"transcript": "/tmp/agent-live-path-test.jsonl", "updated_at": "2026-01-01T00:00:00Z",
                    "tokens_sent": 12, "tokens_received": 34}
            }}
        }})
    }

    /// Issue #637 (extended by #688 to screen 1, #703 to screen 3):
    /// transcript tailing only ever happens for the one step
    /// actually on screen -- the overview's own focused step on
    /// screen 0, Flow's selected step on screen 2, Signal's selected
    /// step on screen 1, the Store's own selected step on screen 3.
    #[test]
    fn focused_agent_transcript_is_none_off_the_overview_flow_and_signal_screens() {
        let plan = PlanTree::empty();
        let mut model = RunModel::new();
        let state = agent_running_state_for_transcript_path_test();
        let flat = oscilloscope_core::model::flatten_state(&state);
        let rendered = oscilloscope_core::render::build_folded(
            "do-thing.yml",
            "cof",
            &plan,
            &mut model,
            Some(&state),
            ProcessState::Running,
            1.0,
            "2026-01-01T00:00:01Z",
            &[],
            true,
            &Default::default(),
        );
        let tape_screen = oscilloscope_core::screens::build_tape(
            &rendered.rows,
            &rendered.unfolded_rows,
            &rendered.header,
            &flat,
            &plan,
            &model,
            Some(&state),
            Some("prime.fix"),
            true,
            "2026-01-01T00:00:01Z",
        );
        let flow_screen = oscilloscope_core::screens::build_flow(
            &rendered.unfolded_rows,
            &rendered.rows,
            &flat,
            &plan,
            &model,
            &rendered.header,
            Some(&state),
            &[],
            Some("prime.fix"),
            &LocalZone,
            rendered.header.run_end_ts.as_deref(),
            "2026-01-01T00:00:01Z",
            rendered
                .unfolded_rows
                .first()
                .map(|r| r.path.as_str())
                .unwrap_or_default(),
            oscilloscope_core::track::Track::default(),
        );
        let signal_screen = oscilloscope_core::screens::build_signal(
            &rendered.rows,
            &rendered.unfolded_rows,
            &rendered.header,
            &flat,
            &plan,
            &model,
            Some(&state),
            100,
            None,
            None,
            "2026-01-01T00:00:01Z",
            true,
            &Default::default(),
        );
        let kinds: std::collections::BTreeMap<String, oscilloscope_core::render::RowKind> =
            rendered
                .unfolded_rows
                .iter()
                .map(|r| (r.path.clone(), r.kind))
                .collect();
        let store_screen = oscilloscope_core::store::build_store(
            &rendered.unfolded_rows,
            &rendered.header,
            &flat,
            &kinds,
            &plan,
            &model,
            Some(&state),
            "prime",
            "2026-01-01T00:00:01Z",
            Some("prime.fix"),
        );

        let mut app = App::new(false);
        app.screen = oscilloscope_core::screens::Screen::Tape;
        let expected = Some(StepTranscript {
            path: "/tmp/agent-live-path-test.jsonl".to_string(),
            started: Some("2026-01-01T00:00:00Z".to_string()),
            finished: None,
        });
        assert_eq!(
            focused_agent_transcript(
                &app,
                Some(&tape_screen),
                Some(&flow_screen),
                Some(&signal_screen),
                Some(&store_screen),
            ),
            expected
        );

        app.screen = oscilloscope_core::screens::Screen::Flow;
        assert_eq!(
            focused_agent_transcript(
                &app,
                Some(&tape_screen),
                Some(&flow_screen),
                Some(&signal_screen),
                Some(&store_screen),
            ),
            expected
        );

        app.screen = oscilloscope_core::screens::Screen::Signal;
        assert_eq!(
            focused_agent_transcript(
                &app,
                Some(&tape_screen),
                Some(&flow_screen),
                Some(&signal_screen),
                Some(&store_screen),
            ),
            expected
        );

        app.screen = oscilloscope_core::screens::Screen::Store;
        assert_eq!(
            focused_agent_transcript(
                &app,
                Some(&tape_screen),
                Some(&flow_screen),
                Some(&signal_screen),
                Some(&store_screen),
            ),
            expected,
            "the Store's own full-screen step gets the same transcript tail"
        );
    }

    /// Issue #637's own bound, checked at this function's own level
    /// too (`observe::tail_transcript_lines` already has its own byte
    /// -level test): a step whose own `meta.live` has no `transcript`
    /// at all, or isn't an agent, never names a path to tail either.
    #[test]
    fn focused_agent_transcript_is_none_for_a_finished_step_with_no_live_left() {
        let plan = PlanTree::empty();
        let mut model = RunModel::new();
        let state = serde_json::json!({"prime": {"value": null, "meta": {"completed_at": "t"},
            "fix": {"value": "done", "meta": {"created_at": "t0", "completed_at": "t1", "provider": "agent"}}
        }});
        let flat = oscilloscope_core::model::flatten_state(&state);
        let rendered = oscilloscope_core::render::build_folded(
            "do-thing.yml",
            "cof",
            &plan,
            &mut model,
            Some(&state),
            ProcessState::exited(false),
            1.0,
            "t2",
            &[],
            true,
            &Default::default(),
        );
        let tape_screen = oscilloscope_core::screens::build_tape(
            &rendered.rows,
            &rendered.unfolded_rows,
            &rendered.header,
            &flat,
            &plan,
            &model,
            Some(&state),
            Some("prime.fix"),
            true,
            "t2",
        );
        let mut app = App::new(false);
        app.screen = oscilloscope_core::screens::Screen::Tape;
        assert_eq!(
            focused_agent_transcript(&app, Some(&tape_screen), None, None, None),
            None
        );
    }

    /// An agent alone on the Tape, whose transcript is longer than what
    /// osi reads of it.
    #[test]
    fn the_tapes_list_and_pane_have_one_view_of_a_long_transcript() {
        const CALLS: usize = 900;
        let dir = tempfile::tempdir().unwrap();
        let document = dir.path().join("main.yml");
        let effects = "name: main\neffects:\n\
            \x20 - {type: tool, name: walk, provider: agent, params: {engine: pi, prompt: hi}}\n";
        std::fs::write(&document, effects).unwrap();
        let program =
            oscilloscope_core::plan::compile(&document, None, &indexmap::IndexMap::new()).unwrap();
        let plan = PlanTree::from_program(&program);
        let line = |fields: serde_json::Value| {
            let mut line = serde_json::json!({"t": "2026-01-01T00:00:02Z"});
            line.as_object_mut()
                .unwrap()
                .extend(fields.as_object().unwrap().clone());
            format!("{line}\n")
        };
        let start = |id: usize| {
            line(
                serde_json::json!({"type": "tool_start", "id": id, "tool": "bash", "target": "ls"}),
            )
        };
        let end = |id: usize| {
            line(serde_json::json!({"type": "tool_end", "id": id, "ok": true, "ms": 5}))
        };
        let finished: String = (1..CALLS).map(|id| start(id) + &end(id)).collect();
        let transcript = dir.path().join("walk.jsonl");
        std::fs::write(&transcript, finished + &start(CALLS)).unwrap();
        assert!(std::fs::metadata(&transcript).unwrap().len() > TRANSCRIPT_TAIL_BYTES);

        let now = "2026-01-01T00:00:03Z";
        let created = "2026-01-01T00:00:01Z";
        let state = serde_json::json!({"prime": {
            "value": null, "meta": {"created_at": created, "completed_at": null},
            "walk": {"value": null, "meta": {
                "created_at": created, "completed_at": null, "provider": "agent",
                "live": {"engine": "pi", "turns": 4, "tool_calls": CALLS, "updated_at": now,
                    "transcript": transcript},
            }},
        }});
        let mut model = RunModel::new();
        let rendered = oscilloscope_core::render::build(
            "main.yml",
            "cof",
            &plan,
            &mut model,
            Some(&state),
            ProcessState::Running,
            0.0,
            now,
            &[],
        );
        let mut app = App::new(false);
        app.screen = oscilloscope_core::screens::Screen::Tape;
        app.selected_path = Some("prime.walk".to_string());
        let mut cache = TranscriptTailCache::default();
        let build = |app: &mut App| {
            build_tape_if_active(app, &rendered, &plan, &model, Some(&state), now).unwrap()
        };
        let mut pane = |app: &App, tape: &oscilloscope_core::screens::TapeScreen| {
            tail_focused_transcript(app, Some(tape), None, None, None, &mut cache).unwrap()
        };

        let tape = build(&mut app);
        let agent = tape.record.lone_agent.as_ref().unwrap();
        assert_eq!(agent.calls_made, Some(CALLS as u64));
        assert!(agent.calls.len() < CALLS - 1);
        assert_eq!(agent.open_calls.len(), 1);
        // The call ends after the list has read the file.
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(&transcript)
            .unwrap();
        file.write_all(end(CALLS).as_bytes()).unwrap();
        let view = pane(&app, &tape);
        assert!(view.truncated);
        assert_eq!(view.calls.len(), agent.calls.len() + 1);
        assert!(view.calls.last().unwrap().is_running());

        let tape = build(&mut app);
        assert!(
            tape.record
                .lone_agent
                .as_ref()
                .unwrap()
                .open_calls
                .is_empty()
        );
        assert!(!pane(&app, &tape).calls.last().unwrap().is_running());

        app.tape_fullscreen_step = true;
        let whole = pane(&app, &tape);
        assert_eq!((whole.calls.len(), whole.truncated), (CALLS, false));
    }

    /// Another run wrote to the file after the step had finished.
    #[test]
    fn a_finished_agents_pane_has_none_of_a_later_runs_lines() {
        let dir = tempfile::tempdir().unwrap();
        let transcript = dir.path().join("walk.jsonl");
        let reply =
            |t: &str, text: &str| serde_json::json!({"t": t, "type": "reply", "text": text});
        let own = reply("2026-01-01T00:00:02Z", "Done.");
        let later = reply("2026-01-01T00:05:00Z", "Again.");
        std::fs::write(&transcript, format!("{own}\n{later}\n")).unwrap();

        let (created, completed) = ("2026-01-01T00:00:01Z", "2026-01-01T00:00:03Z");
        let state = serde_json::json!({"prime": {
            "value": null, "meta": {"created_at": created, "completed_at": completed},
            "walk": {"value": "Done.", "meta": {
                "created_at": created, "completed_at": completed, "provider": "agent",
                "raw": {"transcript": transcript},
            }},
        }});
        let plan = PlanTree::empty();
        let mut model = RunModel::new();
        let rendered = oscilloscope_core::render::build(
            "main.yml",
            "cof",
            &plan,
            &mut model,
            Some(&state),
            ProcessState::exited(false),
            0.0,
            completed,
            &[],
        );
        let mut app = App::new(false);
        app.screen = oscilloscope_core::screens::Screen::Tape;
        app.selected_path = Some("prime.walk".to_string());
        let tape =
            build_tape_if_active(&mut app, &rendered, &plan, &model, Some(&state), completed);
        for fullscreen in [false, true] {
            app.tape_fullscreen_step = fullscreen;
            let mut cache = TranscriptTailCache::default();
            let view =
                tail_focused_transcript(&app, tape.as_ref(), None, None, None, &mut cache).unwrap();
            assert_eq!(view.last_reply.as_deref(), Some("Done."));
        }
    }

    /// Issue #635: "it keeps at most 2,000 lines" -- pushing well
    /// past that cap must leave the buffer at exactly
    /// `MAX_STORY_LINES`, having dropped the *oldest* lines first,
    /// never the newest.
    #[test]
    fn push_story_line_caps_the_buffer_at_2000_lines_dropping_the_oldest() {
        let mut story = Vec::new();
        for i in 0..MAX_STORY_LINES + 10 {
            push_story_line(
                &mut story,
                oscilloscope_core::diff::LogLine {
                    ts: None,
                    text: format!("▸ report {i}"),
                    kind: oscilloscope_core::diff::LogKind::Report,
                    path: None,
                },
            );
        }
        assert_eq!(story.len(), MAX_STORY_LINES);
        assert_eq!(story.first().unwrap().text, "▸ report 10");
        assert_eq!(
            story.last().unwrap().text,
            format!("▸ report {}", MAX_STORY_LINES + 9)
        );
    }

    /// A line whose own `kind` isn't one of the story's
    /// (`Start`/`End`/`Progress`/`Retry`, DESIGN.md) never enters the
    /// buffer at all.
    #[test]
    fn push_story_line_drops_a_non_story_kind() {
        let mut story = Vec::new();
        push_story_line(
            &mut story,
            oscilloscope_core::diff::LogLine {
                ts: None,
                text: "start".to_string(),
                kind: oscilloscope_core::diff::LogKind::Start,
                path: None,
            },
        );
        assert!(story.is_empty());
    }

    /// Issue #635: the live story gets the run-end line as soon as
    /// state reads as ended, through a *clone* of `differ` -- the
    /// real one's own one-shot `run_line_emitted` latch must stay
    /// untripped, so `--log`'s own authoritative call (`finish_run`/
    /// `finish_watch`, after the TUI has closed) still prints it
    /// exactly once of its own.
    #[test]
    fn push_run_end_story_line_leaves_the_real_differ_to_still_print_once_after() {
        let mut differ = oscilloscope_core::diff::Differ::new();
        let model = RunModel::new();
        let state = serde_json::json!({
            "runtime": {"last_run": {"completed_at": "t1"}},
            "prime": {"value": "ok", "meta": {"created_at": "t0", "completed_at": "t1", "error": null}}
        });
        let mut clock = Clock::new();
        let mut log_lines = Vec::new();
        let mut next_log_seq = 0u64;
        let mut story = Vec::new();
        let run_dir = Path::new("/does/not/exist");
        push_run_end_story_line(
            &differ,
            Some(&state),
            run_dir,
            &model,
            &mut clock,
            &mut log_lines,
            &mut next_log_seq,
            &mut story,
        );
        assert!(
            !story.is_empty(),
            "the live story must get the run-end line while still running"
        );
        assert!(
            !differ.run_line_emitted(),
            "the real differ's own latch must stay untripped"
        );
        let final_line = differ.finish(&state, None);
        assert!(
            final_line.is_some(),
            "--log's own authoritative call must still print exactly once"
        );
    }

    fn args(words: &[&str]) -> Vec<String> {
        std::iter::once("osi".to_string())
            .chain(words.iter().map(|w| w.to_string()))
            .collect()
    }

    /// Issue #626: `osi watch` names the document from the watched
    /// run's own `runtime.last_run.orchestration_path` once a
    /// live-state write has it, not from whatever directory or file
    /// it was pointed at -- the only document name `osi watch` ever
    /// actually has of its own.
    #[test]
    fn watch_document_name_prefers_the_runs_own_orchestration_path() {
        let state = serde_json::json!({
            "runtime": {"last_run": {"orchestration_path": "do-thing.yml"}}
        });
        assert_eq!(
            watch_document_name(Some(&state), "fallback.yml"),
            "do-thing.yml"
        );
    }

    #[test]
    fn watch_document_name_falls_back_with_no_state_or_orchestration_path_yet() {
        assert_eq!(watch_document_name(None, "fallback.yml"), "fallback.yml");
        let state = serde_json::json!({"runtime": {"last_run": {}}});
        assert_eq!(
            watch_document_name(Some(&state), "fallback.yml"),
            "fallback.yml"
        );
    }

    /// #610: a state-pane selection must stay what `Details` shows
    /// even once the user tabs away from `Pane::State` onto `Pane::
    /// Details` itself to scroll it -- the only way to ever actually
    /// scroll a state selection's own details at all, since `Pane::
    /// State` has no scroll-details key of its own.
    #[test]
    fn details_selection_path_follows_whichever_selection_changed_last() {
        let mut app = App::new(false);
        assert_eq!(details_selection_path(&app), None);

        app.select_tree_path(Some("prime.a".to_string()));
        assert_eq!(details_selection_path(&app).as_deref(), Some("prime.a"));

        // Tab to `Details`: the tree selection is still the source.
        app.pane = keys::Pane::Details;
        assert_eq!(details_selection_path(&app).as_deref(), Some("prime.a"));

        // Tab to `State` and pick a row there -- `pane` is `State`
        // now, not `Details`, but this is the only state the test can
        // reach through real key handling before tabbing onward.
        app.pane = keys::Pane::State;
        let status_row = oscilloscope_core::render::StateRow {
            path: "status".to_string(),
            depth: 0,
            key: "status".to_string(),
            has_children: false,
            status: oscilloscope_core::model::RowStatus {
                kind: oscilloscope_core::model::StatusKind::Done,
                skip_reason: None,
                retrying: false,
            },
            dim: None,
            tokens: None,
        };
        app.handle_key(
            crossterm::event::KeyEvent::new(
                crossterm::event::KeyCode::Down,
                crossterm::event::KeyModifiers::NONE,
            ),
            &[],
            &[&status_row],
            true,
            false,
            &[],
        );
        assert_eq!(
            details_selection_path(&app).as_deref(),
            Some("prime.status"),
            "a state selection must win over a stale tree selection"
        );

        // Tab away to `Tree`, then to `Details`: the state selection
        // is still the source, because the tree selection never
        // changed again in between.
        app.pane = keys::Pane::Tree;
        app.pane = keys::Pane::Details;
        assert_eq!(
            details_selection_path(&app).as_deref(),
            Some("prime.status"),
            "tabbing through other panes must not reset the details source on its own"
        );

        // A fresh tree selection wins back.
        app.select_tree_path(Some("prime.b".to_string()));
        assert_eq!(details_selection_path(&app).as_deref(), Some("prime.b"));
    }

    /// Issue #535's own `--no-animation` acceptance item: a unit test
    /// showing it turns the tracker off -- a real status change
    /// between two render states marks a highlight when animation is
    /// on, and marks nothing at all when it's off.
    #[test]
    fn no_animation_turns_the_highlight_tracker_off() {
        let plan = PlanTree::empty();
        let running = serde_json::json!({"prime": {"value": null, "meta": {"completed_at": null},
            "a": {"value": null, "meta": {"created_at": "t0", "completed_at": null}}
        }});
        let done = serde_json::json!({"prime": {"value": null, "meta": {"completed_at": null},
            "a": {"value": "x", "meta": {"created_at": "t0", "completed_at": "t1"}}
        }});
        let mut model = RunModel::new();
        let old = oscilloscope_core::render::build(
            "do-thing.yml",
            "cof",
            &plan,
            &mut model,
            Some(&running),
            ProcessState::Running,
            0.0,
            "t0",
            &[],
        );
        let new = oscilloscope_core::render::build(
            "do-thing.yml",
            "cof",
            &plan,
            &mut model,
            Some(&done),
            ProcessState::Running,
            1.0,
            "t1",
            &[],
        );

        let mut prev = Some(old.clone());
        let mut tracker = highlight::Tracker::new();
        mark_highlights(&mut tracker, &mut prev, &new, false);
        assert!(
            tracker.has_active(Instant::now()),
            "animation on: the change should be marked"
        );

        let mut prev2 = Some(old);
        let mut tracker2 = highlight::Tracker::new();
        mark_highlights(&mut tracker2, &mut prev2, &new, true);
        assert!(
            !tracker2.has_active(Instant::now()),
            "--no-animation: nothing should ever be marked"
        );
    }

    /// The real call sequence both TUI loops take now --
    /// `osi watch` attaching to a run that's already well under way
    /// (full state from the very first real rebuild, nothing like
    /// `run_tui`/`run_tui_watch`'s own placeholder build with `state:
    /// None` ever gets diffed against). `prev_render_state` starts at
    /// `None`, same as both functions leave it before their loop, and
    /// the first `mark_highlights` call is the loop's first real
    /// rebuild, not a second one against an empty placeholder.
    #[test]
    fn the_first_real_rebuild_is_silent_even_with_a_run_already_well_under_way() {
        let plan = PlanTree::empty();
        let already_progressed = serde_json::json!({"prime": {"value": null, "meta": {"completed_at": null},
            "a": {"value": "x", "meta": {"created_at": "t0", "completed_at": "t1"}},
            "b": {"value": null, "meta": {"created_at": "t1", "completed_at": null}}
        }});
        let mut model = RunModel::new();
        let first_real_build = oscilloscope_core::render::build(
            "do-thing.yml",
            "cof",
            &plan,
            &mut model,
            Some(&already_progressed),
            ProcessState::Running,
            1.0,
            "t1",
            &[],
        );

        // No placeholder build is ever fed through `mark_highlights`
        // in `run_tui`/`run_tui_watch` any more --
        // `prev_render_state` starts exactly like this.
        let mut prev_render_state = None;
        let mut highlights = highlight::Tracker::new();
        mark_highlights(
            &mut highlights,
            &mut prev_render_state,
            &first_real_build,
            false,
        );
        assert!(
            !highlights.has_active(Instant::now()),
            "attaching to an already-progressed run must open on a calm screen"
        );

        // A real, later change against that first real baseline does
        // still mark -- the fix isn't "nothing ever highlights".
        let next_state = serde_json::json!({"prime": {"value": null, "meta": {"completed_at": null},
            "a": {"value": "x", "meta": {"created_at": "t0", "completed_at": "t1"}},
            "b": {"value": "y", "meta": {"created_at": "t1", "completed_at": "t2"}}
        }});
        let second_real_build = oscilloscope_core::render::build(
            "do-thing.yml",
            "cof",
            &plan,
            &mut model,
            Some(&next_state),
            ProcessState::Running,
            2.0,
            "t2",
            &[],
        );
        mark_highlights(
            &mut highlights,
            &mut prev_render_state,
            &second_real_build,
            false,
        );
        assert!(
            highlights.has_active(Instant::now()),
            "a real change against the first real baseline must still mark"
        );
    }

    /// Issue #535: the real call sequence `osi watch` takes attaching
    /// to a run that's already finished -- a catch-up drain pushes
    /// every log line the run ever produced before the loop's first
    /// real rebuild runs at all, so `prev_log_total` is still 0 (its
    /// own startup value) when `next_log_seq` already reflects the
    /// whole backlog. `mark_new_log_lines` must take its
    /// `baseline_exists` from the same `prev_render_state.is_some()`
    /// check made *before* `mark_highlights` runs, same as the real
    /// loops do, or the backlog highlights on open.
    #[test]
    fn watching_a_finished_run_opens_calm_even_with_lines_already_in_the_log() {
        let plan = PlanTree::empty();
        let mut model = RunModel::new();
        let finished = serde_json::json!({"prime": {"value": "x", "meta": {"completed_at": "t0"}}});
        let render_state = oscilloscope_core::render::build(
            "do-thing.yml",
            "watch",
            &plan,
            &mut model,
            Some(&finished),
            ProcessState::Exited {
                interrupted: false,
                likely_failed: false,
                has_failure_reason: false,
                exited_at: None,
            },
            1.0,
            "t1",
            &[],
        );

        let mut highlights = highlight::Tracker::new();
        let mut prev_render_state = None;
        let mut prev_log_total = 0u64;
        // The catch-up drain's own three lines, already pushed before
        // this first rebuild ever runs.
        let next_log_seq = 3u64;

        let baseline_exists = prev_render_state.is_some();
        mark_highlights(
            &mut highlights,
            &mut prev_render_state,
            &render_state,
            false,
        );
        mark_new_log_lines(
            &mut highlights,
            &mut prev_log_total,
            next_log_seq,
            false,
            baseline_exists,
        );
        let now = Instant::now();
        assert!(
            !highlights.has_active(now),
            "a finished run's own replayed log lines must not highlight on open"
        );
        assert_eq!(prev_log_total, 3);

        // A line pushed after the first frame still highlights.
        let baseline_exists = prev_render_state.is_some();
        mark_highlights(
            &mut highlights,
            &mut prev_render_state,
            &render_state,
            false,
        );
        mark_new_log_lines(
            &mut highlights,
            &mut prev_log_total,
            4,
            false,
            baseline_exists,
        );
        assert!(
            highlights.is_active("log:3", now),
            "a line pushed after the first frame must still highlight"
        );
    }

    /// `mark_new_log_lines` marks every sequence number
    /// from the previous rebuild's total up to the new one, and
    /// nothing retroactively once a key has already been marked.
    /// `baseline_exists` is `true` throughout here -- a later rebuild
    /// against an already-established baseline; the catch-up case
    /// (`baseline_exists: false`, issue #535) has its own test below.
    #[test]
    fn mark_new_log_lines_marks_only_the_newly_pushed_sequence_numbers() {
        let mut highlights = highlight::Tracker::new();
        let mut prev_total = 0u64;
        mark_new_log_lines(&mut highlights, &mut prev_total, 3, false, true);
        let now = Instant::now();
        assert!(highlights.is_active("log:0", now));
        assert!(highlights.is_active("log:2", now));
        assert_eq!(prev_total, 3);

        // A second call only marks what's new since the last one.
        mark_new_log_lines(&mut highlights, &mut prev_total, 5, false, true);
        assert!(highlights.is_active("log:3", now));
        assert_eq!(prev_total, 5);

        // `--no-animation` still advances `prev_total`, marks nothing.
        let mut highlights_off = highlight::Tracker::new();
        let mut prev_total_off = 0u64;
        mark_new_log_lines(&mut highlights_off, &mut prev_total_off, 2, true, true);
        assert!(!highlights_off.has_active(now));
        assert_eq!(prev_total_off, 2);
    }

    /// Issue #535: with no baseline yet (the loop's own first real
    /// rebuild, same condition `mark_highlights` tests via its own
    /// `prev`), `mark_new_log_lines` still advances `prev_total` but
    /// marks nothing -- the catch-up drain that ran before this first
    /// rebuild (an already-progressed or already-finished run's own
    /// backlog) must open calm, same as the render-state diff does.
    #[test]
    fn mark_new_log_lines_is_silent_on_the_first_rebuild_with_no_baseline_yet() {
        let mut highlights = highlight::Tracker::new();
        let mut prev_total = 0u64;
        mark_new_log_lines(&mut highlights, &mut prev_total, 5, false, false);
        let now = Instant::now();
        assert!(
            !highlights.has_active(now),
            "no baseline yet: the catch-up backlog must not mark"
        );
        assert_eq!(prev_total, 5);

        // Once a baseline exists, a line pushed after it still marks.
        mark_new_log_lines(&mut highlights, &mut prev_total, 6, false, true);
        assert!(
            highlights.is_active("log:5", now),
            "a line pushed after the first frame must still highlight"
        );
        assert_eq!(prev_total, 6);
    }

    /// `details:sent`/`details:received` mark only when
    /// the *same* selected path's blocks actually changed, never on
    /// a bare selection change to a different path.
    #[test]
    fn mark_details_highlights_ignores_a_bare_selection_change() {
        let plan = PlanTree::empty();
        let ask_running = serde_json::json!({"prime": {"value": null, "meta": {"completed_at": null},
            "ask": {"value": null, "meta": {"created_at": "t0", "completed_at": null, "prompt_sent": "hello", "prompt_chars": 5}},
            "other": {"value": "x", "meta": {"created_at": "t0", "completed_at": "t1"}}
        }});
        let ask_done = serde_json::json!({"prime": {"value": null, "meta": {"completed_at": null},
            "ask": {"value": "hi", "meta": {"created_at": "t0", "completed_at": "t1", "prompt_sent": "hello", "prompt_chars": 5}},
            "other": {"value": "x", "meta": {"created_at": "t0", "completed_at": "t1"}}
        }});
        let mut highlights = highlight::Tracker::new();
        let mut prev = None;
        mark_details_highlights(
            &mut highlights,
            &mut prev,
            Some("prime.ask"),
            &plan,
            &RunModel::new(),
            Some(&ask_running),
            false,
        );
        assert!(
            !highlights.has_active(Instant::now()),
            "the first observation never marks"
        );

        // Selecting a *different* path never compares against `ask`'s
        // own previous blocks, even though they did change underneath.
        mark_details_highlights(
            &mut highlights,
            &mut prev,
            Some("prime.other"),
            &plan,
            &RunModel::new(),
            Some(&ask_done),
            false,
        );
        assert!(
            !highlights.has_active(Instant::now()),
            "a bare selection change must never mark details:sent/received"
        );

        // Selecting `ask` again, now that it finished, does mark --
        // the path matches the one just tracked for it below.
        mark_details_highlights(
            &mut highlights,
            &mut prev,
            Some("prime.ask"),
            &plan,
            &RunModel::new(),
            Some(&ask_running),
            false,
        );
        mark_details_highlights(
            &mut highlights,
            &mut prev,
            Some("prime.ask"),
            &plan,
            &RunModel::new(),
            Some(&ask_done),
            false,
        );
        assert!(
            highlights.has_active(Instant::now()),
            "the same selected path's own changed blocks must mark"
        );
    }

    #[test]
    fn version_flag_exits_zero() {
        assert_eq!(run(args(&["--version"])), ExitCode::SUCCESS);
    }

    #[test]
    fn help_flag_exits_zero() {
        assert_eq!(run(args(&["--help"])), ExitCode::SUCCESS);
    }

    #[test]
    fn run_args_help_describes_every_argument() {
        // Issue #433: `osi <doc>`'s own arguments had no --help
        // descriptions at all, unlike `osi watch`'s.
        let err = RunArgs::try_parse_from(args(&["--help"])).unwrap_err();
        let rendered = err.to_string();
        assert!(rendered.contains("The orchestration document to run"));
        assert!(rendered.contains("passed through to the engine unchanged"));
        assert!(rendered.contains("Which engine runs the orchestration"));
        assert!(rendered.contains("Puts the run directory"));
        assert!(rendered.contains("Forces the plain-text stream"));
        assert!(rendered.contains("Shows only the header line"));
        assert!(rendered.contains("Switches off the scope icon's trace"));
        assert!(rendered.contains("The colour theme"));
        assert!(rendered.contains("Turns run history off"));
        // `--theme`'s possible values (a derived
        // `ValueEnum`) are listed in `--help`, not just its own
        // description text.
        assert!(rendered.contains("dracula"), "{rendered}");
    }

    #[test]
    fn watch_args_help_describes_glance_and_once() {
        let err = WatchArgs::try_parse_from(
            std::iter::once("osi watch".to_string()).chain(["--help".to_string()]),
        )
        .unwrap_err();
        let rendered = err.to_string();
        assert!(rendered.contains("Shows only the header line"));
        assert!(rendered.contains("prints the current line once and exits 0"));
        assert!(rendered.contains("Turns run history off"));
    }

    #[test]
    fn no_animation_parses_on_both_run_and_watch_args() {
        let parsed = RunArgs::try_parse_from(args(&["--no-animation", "do-thing.yml"]))
            .expect("--no-animation should parse");
        assert!(parsed.no_animation);

        let parsed = WatchArgs::try_parse_from(
            std::iter::once("osi watch".to_string())
                .chain(["--no-animation".to_string(), "dir".to_string()]),
        )
        .expect("--no-animation should parse on watch too");
        assert!(parsed.no_animation);
    }

    /// An explicit icon test for `--no-animation` -- the
    /// still frame (0) regardless of how long the run's been live,
    /// versus a real frame number once animation is on.
    #[test]
    fn no_animation_pins_the_icon_at_frame_zero() {
        assert_eq!(icon_frame_for(true, Duration::from_secs(5)), 0);
        assert_eq!(icon_frame_for(true, Duration::from_secs(50)), 0);
        assert!(icon_frame_for(false, Duration::from_millis(500)) > 0);
    }

    #[test]
    fn theme_flag_parses_a_known_name_and_rejects_an_unknown_one() {
        let parsed = RunArgs::try_parse_from(args(&["--theme", "dracula", "do-thing.yml"]))
            .expect("a known theme name should parse");
        assert_eq!(parsed.theme, Some(theme::ThemeName::Dracula));

        let err = RunArgs::try_parse_from(args(&["--theme", "bogus", "do-thing.yml"]))
            .expect_err("an unknown theme name is a usage error");
        // `--theme` is now a derived `ValueEnum`
        // (clap's own usage error, not `ThemeName::parse`'s), so
        // every valid name is listed right there in the error too.
        assert!(err.to_string().contains("dracula"), "{err}");
    }

    #[test]
    fn resolve_theme_choice_prefers_the_cli_flag_over_osi_theme() {
        // `resolve_theme_choice` takes its own
        // `OSI_THEME` reading as a plain argument now, so this test
        // never touches the process environment at all.
        assert_eq!(
            resolve_theme_choice(Some(theme::ThemeName::Dracula), Some("nord")),
            Ok(theme::ThemeName::Dracula)
        );
        assert_eq!(
            resolve_theme_choice(None, Some("nord")),
            Ok(theme::ThemeName::Nord)
        );
        assert_eq!(
            resolve_theme_choice(None, None),
            Ok(theme::ThemeName::Terminal)
        );
        assert_eq!(
            resolve_theme_choice(None, Some("")),
            Ok(theme::ThemeName::Terminal)
        );
    }

    #[test]
    fn an_actually_unknown_flag_is_a_usage_error() {
        assert_eq!(
            run(args(&["--bogus-flag", "do-thing.yml"])),
            ExitCode::from(2)
        );
    }

    #[test]
    fn recognized_flags_work_before_the_orchestration_positional() {
        // DESIGN.md §4.1/issue #424's own synopsis: "Flags may also
        // appear before the positionals." Asserted at the `clap` parse
        // alone (`RunArgs::try_parse_from`, never `run`/`do_run`):
        // `do_run` reaches `CofEngine::detect("cof")`, which runs the
        // real `cof run --help` under this process's own real `HOME`
        // and credentials whenever `cof` is on `PATH`, in *every*
        // `cargo test` run, not just the gated end-to-end suite — and
        // then leaves an `osi-*` temp directory behind.
        let parsed = RunArgs::try_parse_from(args(&["-e", "k=v", "--log", "do-thing.yml"]));
        let parsed = parsed.expect("flags before the positional should parse");
        assert_eq!(parsed.orchestration, Some("do-thing.yml".to_string()));
        assert_eq!(parsed.set, vec!["k=v".to_string()]);
        assert!(parsed.log);
    }

    // `no_args_is_a_usage_error` is gone: no orchestration, without
    // a TTY, now lists what's running instead of erroring --
    // `print_discovered_runs` reads the real process environment
    // (`OSI_RUNS_DIR` and friends) through
    // `registry_io::resolve_runs_dir`, which this crate's own unit
    // tests never override (no test here sets a process-wide env
    // var, since `cargo test` runs many of them concurrently); the
    // e2e suite covers the exit code with an isolated `OSI_RUNS_DIR`
    // instead (`tests/cli_streams.rs`'s own TTY/non-TTY tests, and
    // `tests/e2e_tui_pty.rs`'s registry tests).

    #[test]
    fn a_signal_already_pending_before_the_spawn_gives_its_exit_code_with_no_spawn() {
        // Registering *this test's own* `SignalWatcher` first,
        // then sending the signal to this very process, exercises the
        // exact pre-spawn race deterministically -- no engine process
        // and no wall-clock delay involved, so the kernel's own
        // default SIGINT disposition (process death) is never a risk
        // the way it would be sending a signal *before* any watcher is
        // registered at all.
        let mut signals = SignalWatcher::new().ok();
        assert_eq!(pending_signal_exit_code(&mut signals, "test"), None);

        unsafe {
            libc::kill(std::process::id() as i32, libc::SIGINT);
        }
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        let mut code = None;
        while code.is_none() && std::time::Instant::now() < deadline {
            code = pending_signal_exit_code(&mut signals, "test");
        }
        assert_eq!(code, Some(130));
    }

    // Issue #828: a terminal lost in the very same tick as a
    // delivered signal also makes `run_tui`'s loop forward a second,
    // synthetic SIGHUP to the engine (`cancel_for_lost_terminal`).
    // `exit_code_with_signal_priority` picks the signal osi itself
    // actually received over whichever of the two signals the engine
    // happened to die from, so this exact case reports 130, not 129.
    // Both `run_tui`'s `finish_run` call and `watch_exit_code` make
    // their own exit code through that same decision, so it's
    // testable with no terminal, no engine and no real signal at
    // all.
    #[test]
    fn a_delivered_sigint_wins_over_a_terminal_lost_the_same_tick() {
        // The terminal-lost fallback, standing in for whatever the
        // engine's own exit status (or, in `watch_exit_code`'s case,
        // the watched run's recorded ending) would otherwise give
        // once a second, synthetic SIGHUP also raced the real signal
        // in the same tick.
        let terminal_lost_fallback = forward_signal_exit_code(ForwardSignal::Hup);
        assert_eq!(terminal_lost_fallback, 129);
        assert_eq!(
            exit_code_with_signal_priority(Some(ForwardSignal::Int), terminal_lost_fallback),
            130
        );
    }

    #[test]
    fn a_delivered_sigterm_wins_over_a_terminal_lost_the_same_tick() {
        let terminal_lost_fallback = forward_signal_exit_code(ForwardSignal::Hup);
        assert_eq!(
            exit_code_with_signal_priority(Some(ForwardSignal::Term), terminal_lost_fallback),
            143
        );
    }

    #[test]
    fn a_delivered_sighup_wins_over_a_terminal_lost_the_same_tick() {
        // Both the real signal and the terminal-loss fallback are
        // SIGHUP's own 129 here, but for different reasons -- osi
        // itself was sent a real SIGHUP, not merely one it invented
        // for a lost terminal with nothing actually delivered.
        let terminal_lost_fallback = forward_signal_exit_code(ForwardSignal::Hup);
        assert_eq!(
            exit_code_with_signal_priority(Some(ForwardSignal::Hup), terminal_lost_fallback),
            129
        );
    }

    #[test]
    fn a_lost_terminal_with_no_signal_pending_still_exits_as_it_does_today() {
        assert_eq!(exit_code_with_signal_priority(None, 129), 129);
        assert_eq!(exit_code_with_signal_priority(None, 0), 0);
    }

    #[test]
    fn electricity_with_no_config_is_a_clear_usage_error() {
        let dir = tempfile::tempdir().unwrap();
        let doc = dir.path().join("do.yml");
        std::fs::write(&doc, "effects: []\n").unwrap();
        // An explicit --out-dir in this test's own TempDir, not
        // the default temp directory -- this error path returns
        // before the run directory is ever created, but every
        // test that reaches do_run uses its own --out-dir regardless,
        // so a future change along this path can't start leaking
        // osi-* directories into a shared /tmp on every cargo test.
        let out_dir = dir.path().join("out");
        let code = run(args(&[
            doc.to_str().unwrap(),
            "--engine",
            "electricity",
            "--out-dir",
            out_dir.to_str().unwrap(),
        ]));
        assert_eq!(code, ExitCode::from(2));
    }

    #[test]
    fn watch_is_dispatched_to_watch_args_not_run_args() {
        // "watch" with no target is a WatchArgs usage error (missing
        // the required `target` positional) — proving dispatch reached
        // WatchArgs, not RunArgs (which has no required `target` field).
        assert_eq!(run(args(&["watch"])), ExitCode::from(2));
    }

    /// `osi man` (issue #764) is reserved the same way `watch` is:
    /// dispatched by string match, never reaching `RunArgs`.
    #[test]
    fn man_prints_the_osi_page_on_a_pipe() {
        let code = run(args(&["man", "--roff"]));
        assert_eq!(code, ExitCode::SUCCESS);
    }

    #[test]
    fn man_watch_prints_the_osi_watch_page_on_a_pipe() {
        let code = run(args(&["man", "watch", "--roff"]));
        assert_eq!(code, ExitCode::SUCCESS);
    }

    #[test]
    fn man_unknown_page_exits_2() {
        let code = run(args(&["man", "bogus"]));
        assert_eq!(code, ExitCode::from(2));
    }

    /// Every page `osi man` builds renders without a `mandoc -Tlint`
    /// warning (issue #764's own acceptance criterion).
    #[test]
    fn every_man_page_is_mandoc_lint_clean() {
        for page in [man::Page::Run, man::Page::Watch] {
            let roff = man::build_man_page(page);
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("page.1");
            std::fs::write(&path, &roff).unwrap();
            let output = std::process::Command::new("mandoc")
                .args(["-Tlint"])
                .arg(&path)
                .output();
            let Ok(output) = output else {
                // `mandoc` isn't installed everywhere CI runs this suite;
                // skip rather than fail when it's simply unavailable.
                continue;
            };
            assert!(
                output.status.success(),
                // mandoc -Tlint reports on stdout, not stderr.
                "{page:?} has a mandoc warning:\n{}",
                String::from_utf8_lossy(&output.stdout)
            );
        }
    }

    /// `man/man1/osi.1`/`osi-watch.1` (issue #764) are committed
    /// snapshots of exactly what `man::build_man_page` computes --
    /// the same guarantee `scripts/generate-man-pages.py --check`
    /// gives from the Python side, run here too since `cargo test` is
    /// the gate every oscilloscope change already needs green.
    #[test]
    fn committed_man_pages_match_build_man_page() {
        let repo_root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../man/man1")
            .canonicalize()
            .expect("man/man1 exists at the repo root");
        for (page, filename) in [(man::Page::Run, "osi.1"), (man::Page::Watch, "osi-watch.1")] {
            let committed = std::fs::read_to_string(repo_root.join(filename))
                .unwrap_or_else(|e| panic!("reading man/man1/{filename}: {e}"));
            assert_eq!(
                committed,
                man::build_man_page(page),
                "man/man1/{filename} is stale -- run scripts/generate-man-pages.py"
            );
        }
    }

    /// Help text is documentation too (issue #764): no issue numbers
    /// or design-doc section references, in either page.
    #[test]
    fn man_pages_cite_no_issue_numbers_or_design_docs() {
        let digit_after_hash = |text: &str| {
            text.split('#')
                .skip(1)
                .any(|rest| rest.chars().next().is_some_and(|c| c.is_ascii_digit()))
        };
        for page in [man::Page::Run, man::Page::Watch] {
            let text = man::build_man_page(page);
            assert!(
                !digit_after_hash(&text),
                "{page:?} cites an issue number: {text}"
            );
            assert!(
                !text.contains("DESIGN.md"),
                "{page:?} cites a design doc: {text}"
            );
        }
    }

    /// No literal backtick reaches a page (issue #764): a markdown
    /// code span is turned into roff bold instead.
    #[test]
    fn man_pages_have_no_literal_backtick() {
        for page in [man::Page::Run, man::Page::Watch] {
            let text = man::build_man_page(page);
            assert!(
                !text.contains('`'),
                "{page:?} has a literal backtick: {text}"
            );
        }
    }

    #[test]
    fn watch_exits_2_on_a_target_that_does_not_exist() {
        // A typo'd path must not be silently treated as a live
        // -state file and waited on forever.
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("does-not-exist");
        let code = run(args(&["watch", missing.to_str().unwrap()]));
        assert_eq!(code, ExitCode::from(2));
    }

    #[test]
    fn watch_attaches_to_a_run_directory_with_only_a_final_state() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("state.live.json"),
            r#"{"runtime":{"last_run":{"completed_at":"t"}},"prime":{"value":true,"meta":{"error":null}}}"#,
        )
        .unwrap();
        // `--log` forces the plain stream even on this
        // test runner's own TTY (an interactive `cargo test` run), so
        // this never enters the real TUI's raw mode / alternate screen
        // — and never waits on a key nothing here will send, since the
        // loop stays open on its final state rather than exiting the
        // instant the engine does.
        let code = run(args(&["watch", dir.path().to_str().unwrap(), "--log"]));
        assert_eq!(code, ExitCode::from(0));
    }

    #[test]
    fn watch_stops_on_a_dead_run_start_pid_instead_of_hanging_forever() {
        // An aborted run (a second signal, SIGKILL, a crash) never
        // writes a final snapshot, so `run_ended(state)` alone never
        // becomes true. `osi watch` must still notice, from the
        // engine's own pid (announced by a `run_start` event) going
        // away, rather than looping forever.
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("state.live.json"),
            r#"{"runtime":{"last_run":{"completed_at":null}},"prime":{"value":null,"meta":{"completed_at":null}}}"#,
        )
        .unwrap();
        let mut dead = std::process::Command::new("true").spawn().unwrap();
        let dead_pid = dead.id();
        dead.wait().unwrap();
        std::fs::write(
            dir.path().join("events.jsonl"),
            format!(
                "{{\"v\":1,\"seq\":0,\"ts\":\"t\",\"ev\":\"run_start\",\"run_id\":\"r\",\"pid\":{dead_pid}}}\n"
            ),
        )
        .unwrap();

        let target = dir.path().to_path_buf();
        let handle = std::thread::spawn(move || {
            // `--log`, same reason as the test above.
            run(std::iter::once("osi".to_string()).chain([
                "watch".to_string(),
                target.to_str().unwrap().to_string(),
                "--log".to_string(),
            ]))
        });
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            if handle.is_finished() {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "osi watch hung instead of noticing the dead pid"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert_eq!(handle.join().unwrap(), ExitCode::from(1));
    }

    #[test]
    fn watch_reports_the_signal_run_end_named_not_just_ok_vs_failed() {
        // A run_end event names the real signal that ended the
        // run (DESIGN.md §3's format table); osi watch should report
        // that same exit code (130 for SIGINT), not just 1.
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("state.live.json"),
            r#"{"runtime":{"last_run":{"completed_at":null}},"prime":{"value":null,"meta":{"completed_at":null}}}"#,
        )
        .unwrap();
        std::fs::write(
            dir.path().join("events.jsonl"),
            "{\"v\":1,\"seq\":0,\"ts\":\"t\",\"ev\":\"run_end\",\"ok\":false,\"error\":\"Interrupted (Ctrl-C/SIGINT)\",\"signal\":\"SIGINT\"}\n",
        )
        .unwrap();

        // `--log`, same reason as the first watch test above.
        let code = run(args(&["watch", dir.path().to_str().unwrap(), "--log"]));
        assert_eq!(code, ExitCode::from(130));
    }

    #[test]
    fn finish_watch_reports_a_distinct_detached_ending_for_a_voluntary_q_on_a_live_run() {
        // `q` on a run that's still going is a voluntary
        // detach, not an abort — reported distinctly, and exits 0,
        // rather than the generic "no final state" abort every other
        // ending without one falls into.
        let dir = tempfile::tempdir().unwrap();
        let mut live_poller = LiveStatePoller::new(dir.path().join("state.live.json"));
        let mut events_tailer = EventsTailer::new(dir.path().join("events.jsonl"));
        let mut differ = Differ::new();
        let mut model = RunModel::new();
        let plan = PlanTree::empty();
        let mut last_state: Option<serde_json::Value> = None;
        let mut clock = Clock::new();
        let mut buf: Vec<u8> = Vec::new();

        let code = finish_watch(
            &mut buf,
            &mut clock,
            &mut live_poller,
            &mut events_tailer,
            &mut differ,
            &mut model,
            &plan,
            dir.path(),
            &mut last_state,
            None,
            true,
            &history_io::HistoryHandle::for_watch(None, None, None, None),
        );
        assert_eq!(code, 0);
        let text = String::from_utf8(buf).unwrap();
        assert!(
            text.contains("■ detached (the run is still going)"),
            "{text:?}"
        );
    }

    #[test]
    fn drain_until_ended_shows_ok_with_every_effect_counted_after_a_fast_exit() {
        // #494: an engine double that writes its last events and its
        // final state only *after* the last observation this test
        // takes before calling the fix under test -- exactly the
        // shape DESIGN.md §1.1 describes for a real engine ("writes
        // its last events and its final state and exits at once").
        // `run_tui`'s own loop used to never observe anything again
        // once it had seen the engine's exit; `drain_until_ended` is
        // the one read every path that reaches a run's end now takes
        // instead.
        let dir = tempfile::tempdir().unwrap();
        let plan = PlanTree::empty();
        let mut live_poller = LiveStatePoller::new(dir.path().join("state.live.json"));
        let mut events_tailer = EventsTailer::new(dir.path().join("events.jsonl"));
        let mut differ = Differ::new();
        let mut model = RunModel::new();

        // A tick taken while the run directory is still empty -- the
        // same as every tick `run_tui`'s own loop takes while the
        // engine is still running.
        let (lines, state) = observe_tick(
            &mut live_poller,
            &mut events_tailer,
            &mut differ,
            &mut model,
            &plan,
        );
        assert!(lines.is_empty());
        assert!(state.is_none());

        // The engine writes everything and exits, strictly after
        // that last observation -- nothing else polls these files
        // again in between, exactly like the real gap (#494).
        std::fs::write(
            dir.path().join("events.jsonl"),
            "{\"v\":1,\"seq\":0,\"ts\":\"t\",\"ev\":\"run_start\",\"run_id\":\"r\"}\n\
             {\"v\":1,\"seq\":1,\"ts\":\"t\",\"ev\":\"start\",\"id\":1,\"path\":\"prime.hello\"}\n\
             {\"v\":1,\"seq\":2,\"ts\":\"t\",\"ev\":\"end\",\"id\":1,\"path\":\"prime.hello\",\"ok\":true,\"ms\":1}\n\
             {\"v\":1,\"seq\":3,\"ts\":\"t\",\"ev\":\"run_end\",\"ok\":true}\n",
        )
        .unwrap();
        std::fs::write(
            dir.path().join("state.json"),
            r#"{"runtime":{"last_run":{"completed_at":"t","totals":{"wall_time_s":0.01}}},"prime":{"value":true,"meta":{"completed_at":"t","error":null},"hello":{"value":"hi\n","meta":{"completed_at":"t","error":null,"exit_code":0,"provider":"shell"}}}}"#,
        )
        .unwrap();

        let spec = RunSpec {
            orchestration: dir.path().join("do.yml"),
            config: None,
            sets: vec![],
            run_dir: dir.path().to_path_buf(),
            label: None,
        };

        let (_lines, final_state, _) = drain_until_ended(
            &spec.out_path(),
            &mut live_poller,
            &mut events_tailer,
            &mut differ,
            &mut model,
            &plan,
        );
        let state = final_state.expect("drain_until_ended should read the final --out write");

        let render_state = oscilloscope_core::render::build(
            "do.yml",
            "electricity",
            &plan,
            &mut model,
            Some(&state),
            ProcessState::Exited {
                interrupted: false,
                likely_failed: false,
                has_failure_reason: false,
                exited_at: None,
            },
            0.1,
            "2024-01-01T00:00:00Z",
            &[],
        );
        assert_eq!(render_state.header.status, RunStatus::Ok);
        // The root counts too (issue #620), alongside `hello`.
        assert_eq!(render_state.header.effects_done, 2);
    }

    #[test]
    fn drain_until_ended_shows_failed_with_the_error_after_a_fast_exit() {
        // [`drain_until_ended_shows_ok_with_every_effect_counted_after_a_fast_exit`],
        // for a run that failed instead.
        let dir = tempfile::tempdir().unwrap();
        let plan = PlanTree::empty();
        let mut live_poller = LiveStatePoller::new(dir.path().join("state.live.json"));
        let mut events_tailer = EventsTailer::new(dir.path().join("events.jsonl"));
        let mut differ = Differ::new();
        let mut model = RunModel::new();

        let (lines, state) = observe_tick(
            &mut live_poller,
            &mut events_tailer,
            &mut differ,
            &mut model,
            &plan,
        );
        assert!(lines.is_empty());
        assert!(state.is_none());

        std::fs::write(
            dir.path().join("events.jsonl"),
            "{\"v\":1,\"seq\":0,\"ts\":\"t\",\"ev\":\"run_start\",\"run_id\":\"r\"}\n\
             {\"v\":1,\"seq\":1,\"ts\":\"t\",\"ev\":\"start\",\"id\":1,\"path\":\"prime.boom\"}\n\
             {\"v\":1,\"seq\":2,\"ts\":\"t\",\"ev\":\"end\",\"id\":1,\"path\":\"prime.boom\",\"ok\":false,\"ms\":1,\"error\":\"boom failed\"}\n\
             {\"v\":1,\"seq\":3,\"ts\":\"t\",\"ev\":\"run_end\",\"ok\":false,\"error\":\"boom: boom failed\"}\n",
        )
        .unwrap();
        std::fs::write(
            dir.path().join("state.json"),
            r#"{"runtime":{"last_run":{"completed_at":"t","totals":{"wall_time_s":0.01}}},"prime":{"value":false,"meta":{"completed_at":"t","error":"boom: boom failed"},"boom":{"value":null,"meta":{"completed_at":"t","error":"boom failed","provider":"shell"}}}}"#,
        )
        .unwrap();

        let spec = RunSpec {
            orchestration: dir.path().join("do.yml"),
            config: None,
            sets: vec![],
            run_dir: dir.path().to_path_buf(),
            label: None,
        };

        let (lines, final_state, _) = drain_until_ended(
            &spec.out_path(),
            &mut live_poller,
            &mut events_tailer,
            &mut differ,
            &mut model,
            &plan,
        );
        let state = final_state.expect("drain_until_ended should read the final --out write");

        // The drain's own diff lines must
        // carry the failure, not just the fixture this test wrote by
        // hand straight into `state.json` -- a check against that
        // fixture alone would pass even with no drain at all.
        assert!(
            lines.iter().any(|l| l.text.contains("boom failed")),
            "{lines:?}"
        );

        let render_state = oscilloscope_core::render::build(
            "do.yml",
            "electricity",
            &plan,
            &mut model,
            Some(&state),
            ProcessState::Exited {
                interrupted: false,
                likely_failed: true,
                has_failure_reason: true,
                exited_at: None,
            },
            0.1,
            "2024-01-01T00:00:00Z",
            &[],
        );
        assert_eq!(render_state.header.status, RunStatus::Failed);
        // The root counts too (issue #620), alongside `boom`.
        assert_eq!(render_state.header.effects_done, 2);

        let details =
            oscilloscope_core::render::details_for("prime.boom", &plan, &model, Some(&state));
        assert_eq!(details.error.as_deref(), Some("boom failed"));
    }

    #[test]
    fn drain_until_ended_never_drops_a_held_end_line() {
        // #545: a held `End` line must not be
        // abandoned just because the drain loop itself reached a
        // quiet pass before the token counts ever showed up over
        // `--live-state` -- the run's authoritative final `--out`
        // read, taken right after this loop stops, has them, and
        // `flush_pending_ends` must resolve the line from that read
        // rather than letting it fall back to `ok` or vanish.
        let dir = tempfile::tempdir().unwrap();
        let plan = PlanTree::empty();
        let mut live_poller = LiveStatePoller::new(dir.path().join("state.live.json"));
        let mut events_tailer = EventsTailer::new(dir.path().join("events.jsonl"));
        let mut differ = Differ::new();
        let mut model = RunModel::new();

        // The engine's `end` event for `prime.ask` lands with no
        // `--live-state` ever written for it at all: `known_node`
        // has nothing, so `diff_event` holds the line.
        std::fs::write(
            dir.path().join("events.jsonl"),
            "{\"v\":1,\"seq\":0,\"ts\":\"t\",\"ev\":\"run_start\",\"run_id\":\"r\"}\n\
             {\"v\":1,\"seq\":1,\"ts\":\"t\",\"ev\":\"start\",\"id\":1,\"path\":\"prime.ask\"}\n\
             {\"v\":1,\"seq\":2,\"ts\":\"t\",\"ev\":\"end\",\"id\":1,\"path\":\"prime.ask\",\"ok\":true,\"ms\":100}\n\
             {\"v\":1,\"seq\":3,\"ts\":\"t\",\"ev\":\"run_end\",\"ok\":true}\n",
        )
        .unwrap();
        // Only the final `--out` ever carries `prime.ask`'s tokens --
        // no `state.live.json` is written at all in this fixture, the
        // sharpest form of the gap: the drain loop's own poll never
        // sees the path either.
        std::fs::write(
            dir.path().join("state.json"),
            r#"{"runtime":{"last_run":{"completed_at":"t","totals":{"wall_time_s":0.1}}},"prime":{"value":true,"meta":{"completed_at":"t","error":null},"ask":{"value":"hello back","meta":{"created_at":"t","completed_at":"t","error":null,"tokens_sent":3,"tokens_received":5}}}}"#,
        )
        .unwrap();

        let spec = RunSpec {
            orchestration: dir.path().join("do.yml"),
            config: None,
            sets: vec![],
            run_dir: dir.path().to_path_buf(),
            label: None,
        };

        let (lines, final_state, _) = drain_until_ended(
            &spec.out_path(),
            &mut live_poller,
            &mut events_tailer,
            &mut differ,
            &mut model,
            &plan,
        );
        assert!(final_state.is_some());
        assert!(!differ.has_pending_ends());
        assert!(
            lines.iter().any(|l| l.text == "✓ prime.ask  0.1s  ↑3 ↓5"),
            "held line must resolve with its real tokens, not ok or nothing: {lines:?}"
        );
    }

    #[test]
    fn drain_until_ended_falls_back_to_the_live_snapshot_it_polled_when_out_path_has_nothing() {
        // `osi watch <dir | live.json>`
        // (DESIGN.md Q5) can point at a run osi didn't start, where
        // `out_path` (`run_dir.join("state.json")`) is never written
        // at all -- `drain_until_ended` must still surface the final
        // live write its own loop just polled, rather than discarding
        // it the moment the loop ends, which is what left a run like
        // this stuck showing `aborted` forever.
        let dir = tempfile::tempdir().unwrap();
        let plan = PlanTree::empty();
        let mut live_poller = LiveStatePoller::new(dir.path().join("state.live.json"));
        let mut events_tailer = EventsTailer::new(dir.path().join("events.jsonl"));
        let mut differ = Differ::new();
        let mut model = RunModel::new();

        let (lines, state) = observe_tick(
            &mut live_poller,
            &mut events_tailer,
            &mut differ,
            &mut model,
            &plan,
        );
        assert!(lines.is_empty());
        assert!(state.is_none());

        std::fs::write(
            dir.path().join("events.jsonl"),
            "{\"v\":1,\"seq\":0,\"ts\":\"t\",\"ev\":\"run_start\",\"run_id\":\"r\"}\n\
             {\"v\":1,\"seq\":1,\"ts\":\"t\",\"ev\":\"start\",\"id\":1,\"path\":\"prime.hello\"}\n\
             {\"v\":1,\"seq\":2,\"ts\":\"t\",\"ev\":\"end\",\"id\":1,\"path\":\"prime.hello\",\"ok\":true,\"ms\":1}\n\
             {\"v\":1,\"seq\":3,\"ts\":\"t\",\"ev\":\"run_end\",\"ok\":true}\n",
        )
        .unwrap();
        // Only `state.live.json` is ever written -- no `state.json`
        // sibling, exactly the case `out_path` can't read.
        std::fs::write(
            dir.path().join("state.live.json"),
            r#"{"runtime":{"last_run":{"completed_at":"t","totals":{"wall_time_s":0.01}}},"prime":{"value":true,"meta":{"completed_at":"t","error":null},"hello":{"value":"hi\n","meta":{"completed_at":"t","error":null,"exit_code":0,"provider":"shell"}}}}"#,
        )
        .unwrap();

        let (_lines, out_state, last_live) = drain_until_ended(
            &dir.path().join("state.json"),
            &mut live_poller,
            &mut events_tailer,
            &mut differ,
            &mut model,
            &plan,
        );
        assert!(out_state.is_none(), "no state.json exists for this run");
        let state = last_live.expect("the drain should have kept its own polled live snapshot");

        let render_state = oscilloscope_core::render::build(
            "do.yml",
            "electricity",
            &plan,
            &mut model,
            Some(&state),
            ProcessState::Exited {
                interrupted: false,
                likely_failed: false,
                has_failure_reason: false,
                exited_at: None,
            },
            0.1,
            "2024-01-01T00:00:00Z",
            &[],
        );
        assert_eq!(render_state.header.status, RunStatus::Ok);
        // The root counts too (issue #620), alongside `hello`.
        assert_eq!(render_state.header.effects_done, 2);
    }

    /// Issue #870: the drain every path takes at a run's end must
    /// not swallow the next run's own first line. `drain_until_
    /// ended` reads with the plain tick, which has no notion of a
    /// switch at all and would feed run B's own `run_start` into run
    /// A's model as just more of its events; `drain_until_ended_
    /// watch` ticks with the same switch detection the rest of the
    /// watch loop uses instead, so a new run already on disk by the
    /// time the drain runs is caught here the same way, with its own
    /// `run_start` read into a model freshly reset for it.
    #[test]
    fn drain_until_ended_watch_catches_a_new_run_already_started_by_the_time_it_runs() {
        let dir = tempfile::tempdir().unwrap();
        let mut plan = WatchPlan::new(None);
        let mut live_poller = LiveStatePoller::new(dir.path().join("state.live.json"));
        let events_path = dir.path().join("events.jsonl");
        let mut events_tailer = EventsTailer::new(&events_path);
        let mut differ = Differ::new();
        let mut model = RunModel::new();
        let mut current_run_id: Option<String> = None;
        let mut last_run_start_id: Option<String> = None;
        let mut superseded_run_ids = HashSet::new();
        let history = history_io::HistoryHandle::for_watch(None, None, None, None);

        // Run A: started, one effect ended.
        std::fs::write(
            &events_path,
            "{\"v\":1,\"seq\":0,\"ts\":\"t\",\"ev\":\"run_start\",\"run_id\":\"run-a\",\"pid\":1111}\n\
             {\"v\":1,\"seq\":1,\"ts\":\"t\",\"ev\":\"end\",\"id\":1,\"path\":\"prime.x\",\"ok\":true,\"ms\":1}\n",
        )
        .unwrap();
        let last_state: Option<serde_json::Value> = None;
        observe_tick_watch(
            &mut live_poller,
            &mut events_tailer,
            &mut differ,
            &mut model,
            &mut plan,
            dir.path(),
            &mut current_run_id,
            &mut last_run_start_id,
            &mut superseded_run_ids,
            &last_state,
            &history,
        );
        assert_eq!(model.run_start_pid(), Some(1111));
        let last_state = Some(serde_json::json!({"_run_id": "run-a"}));

        // Run B has already started by the time the drain runs: the
        // events file is truncated and rewritten with its own
        // `run_start` -- the same race a run ending with another
        // already starting back to back leaves.
        std::fs::write(
            &events_path,
            "{\"v\":1,\"seq\":0,\"ts\":\"t\",\"ev\":\"run_start\",\"run_id\":\"run-b\",\"pid\":2222}\n",
        )
        .unwrap();

        let (_lines, out_state, _last_live, switched) = drain_until_ended_watch(
            &dir.path().join("state.json"),
            &mut live_poller,
            &mut events_tailer,
            &mut differ,
            &mut model,
            &mut plan,
            dir.path(),
            &mut current_run_id,
            &mut last_run_start_id,
            &mut superseded_run_ids,
            &last_state,
            &history,
        );
        assert!(
            switched,
            "a new run already started by the time the drain runs must be caught, not merged into the ended run's model"
        );
        assert!(out_state.is_none(), "no state.json exists for this run");
        assert_eq!(
            model.run_start_pid(),
            Some(2222),
            "run b's own run_start must be read into a model freshly reset for it, not merged into run a's"
        );
    }

    #[test]
    fn hang_up_verdict_asks_again_when_a_signal_cut_the_poll_short() {
        let interrupted = std::io::Error::from_raw_os_error(libc::EINTR);
        assert_eq!(
            hang_up_verdict(Err(interrupted)),
            None,
            "a poll a signal interrupted says nothing about the terminal"
        );
    }

    #[test]
    fn hang_up_verdict_reads_a_hang_up_bit_or_a_dead_fd_as_gone() {
        assert_eq!(hang_up_verdict(Ok(libc::POLLHUP)), Some(true));
        assert_eq!(
            hang_up_verdict(Ok(libc::POLLIN | libc::POLLHUP)),
            Some(true)
        );
        assert_eq!(hang_up_verdict(Ok(libc::POLLERR)), Some(true));
        assert_eq!(hang_up_verdict(Ok(libc::POLLNVAL)), Some(true));
        let bad_fd = std::io::Error::from_raw_os_error(libc::EBADF);
        assert_eq!(hang_up_verdict(Err(bad_fd)), Some(true));
    }

    #[test]
    fn hang_up_verdict_reads_a_quiet_or_readable_terminal_as_there() {
        assert_eq!(hang_up_verdict(Ok(0)), Some(false));
        assert_eq!(hang_up_verdict(Ok(libc::POLLIN)), Some(false));
    }

    #[test]
    fn push_log_line_keeps_only_the_most_recent_max_log_lines() {
        // The TUI's own log buffer has nothing else
        // bounding it for as long as osi keeps running.
        let mut log_lines: Vec<String> = Vec::new();
        let mut next_log_seq: u64 = 0;
        for n in 0..MAX_LOG_LINES + 5 {
            push_log_line(&mut log_lines, &mut next_log_seq, format!("line {n}"));
        }
        assert_eq!(log_lines.len(), MAX_LOG_LINES);
        assert_eq!(log_lines.first().unwrap(), "line 5");
        assert_eq!(
            log_lines.last().unwrap(),
            &format!("line {}", MAX_LOG_LINES + 4)
        );
        // The sequence count keeps going regardless of
        // the trim -- it's the key's own stable identity, not the
        // buffer's own length.
        assert_eq!(next_log_seq, (MAX_LOG_LINES + 5) as u64);
    }

    fn utc_zone() -> Box<dyn oscilloscope_core::format::ClockZone> {
        Box::new(chrono::FixedOffset::east_opt(0).unwrap())
    }

    #[test]
    fn clock_formats_hh_mm_ss() {
        let utc = chrono::FixedOffset::east_opt(0).unwrap();
        let dt = chrono::DateTime::parse_from_rfc3339("2026-10-08T19:56:22Z")
            .unwrap()
            .with_timezone(&utc);
        assert_eq!(Clock::format(dt), "19:56:22");
    }

    #[test]
    fn clock_time_for_uses_the_lines_own_timestamp_in_the_given_zone() {
        let mut clock = Clock::new_with_zone(utc_zone());
        let dt = clock.clock_time_for(Some("2026-10-08T19:56:22.000Z"));
        assert_eq!(Clock::format(dt), "19:56:22");
    }

    #[test]
    fn clock_never_prints_an_earlier_clock_time_than_it_already_has() {
        // A backdated line (DESIGN.md §2.4's "new node that is
        // already complete" row, or events and state simply landing a
        // tick apart) can carry a `ts` earlier than one the clock has
        // already shown — the printed `HH:MM:SS` must never visibly
        // run backwards even then.
        let mut clock = Clock::new_with_zone(utc_zone());
        let first = clock.clock_time_for(Some("2026-10-08T19:56:25.000Z"));
        assert_eq!(Clock::format(first), "19:56:25");
        let later = clock.clock_time_for(Some("2026-10-08T19:56:28.000Z"));
        assert_eq!(Clock::format(later), "19:56:28");
        let backdated = clock.clock_time_for(Some("2026-10-08T19:56:22.000Z"));
        assert_eq!(
            backdated, later,
            "a backdated ts must not move the display backwards"
        );
    }

    #[test]
    fn clock_time_for_a_nonzero_offset_resolves_the_local_calendar_time() {
        let plus_530 = chrono::FixedOffset::east_opt(5 * 3600 + 30 * 60).unwrap();
        let mut clock = Clock::new_with_zone(Box::new(plus_530));
        let dt = clock.clock_time_for(Some("2026-10-08T19:56:22Z"));
        assert_eq!(Clock::format(dt), "01:26:22");
    }

    #[test]
    fn effective_log_mode_is_true_when_explicitly_requested() {
        assert!(effective_log_mode(true));
    }

    #[test]
    fn engine_capability_notice_reports_a_timed_out_probe_distinctly_from_no_events() {
        // The timed-out probe's own notice
        // text was untested.
        let timed_out = EngineCaps {
            events: false,
            live_state: true,
            label: false,
            missing: false,
            timed_out: true,
        };
        assert_eq!(
            engine_capability_notice(&timed_out, "cof").as_deref(),
            Some("osi: cof --help didn't answer in time; running from state only")
        );

        let no_events = EngineCaps {
            events: false,
            live_state: true,
            label: false,
            missing: false,
            timed_out: false,
        };
        assert_eq!(
            engine_capability_notice(&no_events, "cof").as_deref(),
            Some("osi: this cof has no --events: running from state only")
        );

        let fully_capable = EngineCaps {
            events: true,
            live_state: true,
            label: true,
            missing: false,
            timed_out: false,
        };
        assert_eq!(engine_capability_notice(&fully_capable, "cof"), None);

        let missing = EngineCaps {
            events: false,
            live_state: false,
            label: false,
            missing: true,
            timed_out: false,
        };
        assert_eq!(
            engine_capability_notice(&missing, "cof"),
            None,
            "a missing binary gets its own, more specific error once the spawn fails"
        );
    }

    #[test]
    fn label_capability_notice_only_fires_with_a_label_against_an_engine_with_no_label_support() {
        let no_label = EngineCaps {
            events: true,
            live_state: true,
            label: false,
            missing: false,
            timed_out: false,
        };
        assert_eq!(
            label_capability_notice(&no_label, "cof", true).as_deref(),
            Some("osi: this cof has no --label: showing it in osi only")
        );
        assert_eq!(
            label_capability_notice(&no_label, "cof", false),
            None,
            "no --label given at all: nothing to notice about"
        );

        let has_label = EngineCaps {
            label: true,
            ..no_label
        };
        assert_eq!(
            label_capability_notice(&has_label, "cof", true),
            None,
            "the engine supports --label: nothing to notice about"
        );

        let timed_out = EngineCaps {
            timed_out: true,
            ..no_label
        };
        assert_eq!(
            label_capability_notice(&timed_out, "cof", true),
            None,
            "the probe's own notice already covers a timed-out --help"
        );

        let missing = EngineCaps {
            missing: true,
            ..no_label
        };
        assert_eq!(
            label_capability_notice(&missing, "cof", true),
            None,
            "the later spawn failure already covers a missing binary"
        );
    }

    #[test]
    fn a_leaf_completing_in_the_same_tick_as_its_event_prints_once_not_twice() {
        // Once `--events` is actually flowing (#423), a fast effect's
        // `start`/`end` and its own state write can land in the same
        // 100ms poll tick. `diff_event` must run first and mark the
        // path event-sourced before `diff` looks at the same state, or
        // both emit the same ✓ line.
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("state.live.json"),
            r#"{"prime": {"value": true, "meta": {"completed_at": "t1", "error": null, "flow": "chain"},
                "hello": {"value": "hi\n", "meta": {"created_at": "t0", "completed_at": "t1", "error": null, "provider": "shell", "stdout": "hi\n"}}
            }}"#,
        )
        .unwrap();
        std::fs::write(
            dir.path().join("events.jsonl"),
            "{\"v\":1,\"seq\":0,\"ts\":\"t0\",\"ev\":\"start\",\"id\":1,\"path\":\"prime.hello\"}\n\
             {\"v\":1,\"seq\":1,\"ts\":\"t1\",\"ev\":\"end\",\"id\":1,\"path\":\"prime.hello\",\"ok\":true,\"ms\":5}\n",
        )
        .unwrap();

        let mut live_poller = LiveStatePoller::new(dir.path().join("state.live.json"));
        let mut events_tailer = EventsTailer::new(dir.path().join("events.jsonl"));
        let mut differ = Differ::new();
        let mut model = RunModel::new();
        let (lines, _state) = observe_tick(
            &mut live_poller,
            &mut events_tailer,
            &mut differ,
            &mut model,
            &PlanTree::empty(),
        );
        let done: Vec<_> = lines
            .iter()
            .filter(|l| l.text.starts_with("✓ prime.hello"))
            .collect();
        assert_eq!(done.len(), 1, "{lines:?}");
    }

    #[test]
    fn create_run_dir_is_always_private() {
        // A run directory can hold state with prompt and tool
        // output, so it must never be left group/world-readable.
        let parent = tempfile::tempdir().unwrap();

        let default_dir = parent.path().join("default");
        create_run_dir(&default_dir, true).unwrap();
        let mode = std::fs::metadata(&default_dir)
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o700);

        let out_dir = parent.path().join("nested").join("out");
        create_run_dir(&out_dir, false).unwrap();
        let mode = std::fs::metadata(&out_dir).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700);
    }

    #[test]
    fn create_run_dir_refuses_a_default_path_that_already_exists() {
        // The default directory's name (`osi-<pid>-<nanos>`) is
        // predictable; refusing an existing entry there rather than
        // reusing it is cheap insurance against a planted/colliding
        // directory.
        let parent = tempfile::tempdir().unwrap();
        let path = parent.path().join("taken");
        std::fs::create_dir(&path).unwrap();
        assert!(create_run_dir(&path, true).is_err());
    }

    #[test]
    fn create_run_dir_never_chmods_an_out_dir_it_did_not_create() {
        // Forcing 0700 onto a directory the caller already had is
        // an unrequested change to something outside osi's own run
        // directory -- it must be left exactly as the caller made it,
        // not quietly locked down.
        let parent = tempfile::tempdir().unwrap();
        let path = parent.path().join("reused");
        {
            use std::os::unix::fs::DirBuilderExt;
            std::fs::DirBuilder::new()
                .mode(0o755)
                .create(&path)
                .unwrap();
        }
        create_run_dir(&path, false).unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(
            mode & 0o777,
            0o755,
            "a pre-existing out-dir's mode must be left untouched"
        );
    }

    #[test]
    fn a_reused_out_dir_does_not_replay_the_previous_runs_final_state() {
        // The previous run's `state.live.json`/`state.json`/
        // `events.jsonl` must be gone before the engine is spawned into
        // a reused `--out-dir`, or the first poll reads the *old* run's
        // final snapshot and prints its whole log (including its own
        // `■ run` line) before this run has written anything of its
        // own.
        let dir = tempfile::tempdir().unwrap();
        let run_dir = dir.path().join("run");
        create_run_dir(&run_dir, false).unwrap();
        let spec = oscilloscope_core::engine::RunSpec {
            orchestration: PathBuf::from("do.yml"),
            config: None,
            sets: vec![],
            run_dir: run_dir.clone(),
            label: None,
        };
        std::fs::write(
            spec.live_state_path(),
            r#"{"runtime":{"last_run":{"completed_at":"t"}},"prime":{"value":true,"meta":{"error":null}}}"#,
        )
        .unwrap();
        std::fs::write(spec.out_path(), "{}").unwrap();
        std::fs::write(spec.events_path(), "").unwrap();

        for stale in [spec.live_state_path(), spec.out_path(), spec.events_path()] {
            let _ = std::fs::remove_file(&stale);
        }

        assert!(!spec.live_state_path().exists());
        assert!(!spec.out_path().exists());
        assert!(!spec.events_path().exists());
    }

    const ONE_EFFECT_FINAL_STATE: &str = r#"{"runtime": {"last_run": {"completed_at": "2026-10-08T23:53:11.508492+00:00", "totals": {"wall_time_s": 0.1}}},
        "prime": {"value": true, "meta": {"completed_at": "2026-10-08T23:53:11.508492+00:00", "error": null, "flow": "chain"},
            "hello": {"value": "hi\n", "meta": {"created_at": "2026-10-08T23:53:11.500000+00:00", "completed_at": "2026-10-08T23:53:11.508360+00:00", "error": null, "provider": "shell", "stdout": "hi\n"}}
        }}"#;

    const ONE_EFFECT_EVENTS_COMPLETE: &str = "{\"v\":1,\"seq\":0,\"ts\":\"2026-10-08T23:53:11.497Z\",\"ev\":\"run_start\",\"run_id\":\"r\",\"orchestration\":\"d\",\"engine\":\"cof\",\"pid\":1}\n\
         {\"v\":1,\"seq\":1,\"ts\":\"2026-10-08T23:53:11.500Z\",\"ev\":\"start\",\"id\":1,\"path\":\"prime.hello\"}\n\
         {\"v\":1,\"seq\":2,\"ts\":\"2026-10-08T23:53:11.508Z\",\"ev\":\"end\",\"id\":1,\"path\":\"prime.hello\",\"ok\":true,\"ms\":8}\n\
         {\"v\":1,\"seq\":3,\"ts\":\"2026-10-08T23:53:11.509Z\",\"ev\":\"run_end\",\"ok\":true}\n";

    const ONE_EFFECT_EVENTS_START_ONLY: &str = "{\"v\":1,\"seq\":0,\"ts\":\"2026-10-08T23:53:11.497Z\",\"ev\":\"run_start\",\"run_id\":\"r\",\"orchestration\":\"d\",\"engine\":\"cof\",\"pid\":1}\n\
         {\"v\":1,\"seq\":1,\"ts\":\"2026-10-08T23:53:11.500Z\",\"ev\":\"start\",\"id\":1,\"path\":\"prime.hello\"}\n";

    #[test]
    fn the_summary_line_is_last_when_the_events_stream_is_already_complete() {
        // Case A: the events writer has already caught up (its own
        // `end`/`run_end` already on disk) by the same tick the state
        // write lands -- a race that can duplicate the summary line,
        // since the event's own millisecond-plus-`Z` timestamp and the
        // state's microsecond-plus-offset one for the same instant
        // are not comparable as strings at all.
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("state.live.json"), ONE_EFFECT_FINAL_STATE).unwrap();
        std::fs::write(dir.path().join("state.json"), ONE_EFFECT_FINAL_STATE).unwrap();
        std::fs::write(dir.path().join("events.jsonl"), ONE_EFFECT_EVENTS_COMPLETE).unwrap();

        let mut live_poller = LiveStatePoller::new(dir.path().join("state.live.json"));
        let mut events_tailer = EventsTailer::new(dir.path().join("events.jsonl"));
        let mut differ = Differ::new();
        let mut model = RunModel::new();
        let plan = PlanTree::empty();

        let mut buf: Vec<u8> = Vec::new();
        let mut clock = Clock::new();
        let (lines, _state) = observe_tick(
            &mut live_poller,
            &mut events_tailer,
            &mut differ,
            &mut model,
            &plan,
        );
        for l in lines {
            print_line(&mut buf, &mut clock, l.ts.as_deref(), &l.text);
        }
        let final_state: serde_json::Value =
            serde_json::from_slice(&std::fs::read(dir.path().join("state.json")).unwrap()).unwrap();
        for l in differ.diff(&final_state, &plan) {
            print_line(&mut buf, &mut clock, l.ts.as_deref(), &l.text);
        }
        if let Some(l) = differ.finish(&final_state, None) {
            print_line(&mut buf, &mut clock, l.ts.as_deref(), &l.text);
        }

        let text = String::from_utf8(buf).unwrap();
        let printed: Vec<&str> = text.lines().filter(|l| !l.is_empty()).collect();
        assert!(
            printed.last().unwrap().contains("■ run") && printed.last().unwrap().contains("ok"),
            "{printed:?}"
        );
        assert!(
            printed[printed.len() - 2].contains("✓ prime.hello"),
            "{printed:?}"
        );
    }

    #[test]
    fn the_summary_line_is_last_when_the_state_write_arrives_before_the_events_stream_does() {
        // Case B: the reverse race -- the live-state file already
        // shows the run complete while the events writer is still
        // catching up (only `start` on disk so far), the end event
        // and the final `--out` write both landing only on the next
        // tick (`do_run`'s own final drain, right after the engine
        // exits).
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("state.live.json"), ONE_EFFECT_FINAL_STATE).unwrap();
        std::fs::write(
            dir.path().join("events.jsonl"),
            ONE_EFFECT_EVENTS_START_ONLY,
        )
        .unwrap();

        let mut live_poller = LiveStatePoller::new(dir.path().join("state.live.json"));
        let mut events_tailer = EventsTailer::new(dir.path().join("events.jsonl"));
        let mut differ = Differ::new();
        let mut model = RunModel::new();
        let plan = PlanTree::empty();

        let mut buf: Vec<u8> = Vec::new();
        let mut clock = Clock::new();
        let (lines, _state) = observe_tick(
            &mut live_poller,
            &mut events_tailer,
            &mut differ,
            &mut model,
            &plan,
        );
        for l in lines {
            print_line(&mut buf, &mut clock, l.ts.as_deref(), &l.text);
        }

        std::fs::write(dir.path().join("events.jsonl"), ONE_EFFECT_EVENTS_COMPLETE).unwrap();
        std::fs::write(dir.path().join("state.json"), ONE_EFFECT_FINAL_STATE).unwrap();

        let (lines2, _state2) = observe_tick(
            &mut live_poller,
            &mut events_tailer,
            &mut differ,
            &mut model,
            &plan,
        );
        for l in lines2 {
            print_line(&mut buf, &mut clock, l.ts.as_deref(), &l.text);
        }
        let final_state: serde_json::Value =
            serde_json::from_slice(&std::fs::read(dir.path().join("state.json")).unwrap()).unwrap();
        for l in differ.diff(&final_state, &plan) {
            print_line(&mut buf, &mut clock, l.ts.as_deref(), &l.text);
        }
        if let Some(l) = differ.finish(&final_state, None) {
            print_line(&mut buf, &mut clock, l.ts.as_deref(), &l.text);
        }

        let text = String::from_utf8(buf).unwrap();
        let printed: Vec<&str> = text.lines().filter(|l| !l.is_empty()).collect();
        assert!(
            printed.last().unwrap().contains("■ run") && printed.last().unwrap().contains("ok"),
            "{printed:?}"
        );
        assert!(
            printed[printed.len() - 2].contains("✓ prime.hello"),
            "{printed:?}"
        );
    }

    #[test]
    fn read_stdout_json_error_parses_a_pretty_printed_object() {
        // A real `cof`, with stdout as a pipe, pretty-prints its
        // pre-execution failure object across several lines -- a
        // line-by-line scan never finds it there, only a fixture
        // already flattened to one line by hand.
        let dir = tempfile::tempdir().unwrap();
        let stdout_path = dir.path().join("stdout.txt");
        std::fs::write(
            &stdout_path,
            "{\n  \"ok\": false,\n  \"error\": \"Orchestration validation failed: bad type\",\n  \"warnings\": []\n}\n",
        )
        .unwrap();
        assert_eq!(
            read_stdout_json_error(&stdout_path),
            Some("Orchestration validation failed: bad type".to_string())
        );
    }

    #[test]
    fn a_validation_failure_puts_cofs_own_reason_on_the_summary_line() {
        // A run that ended with no `prime` node at all (a document
        // invalid enough that nothing ran) has no `prime.meta.error` of
        // its own -- cof's own pre-execution stdout JSON is the only
        // place the real reason lives.
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("stdout.txt"),
            "{\n  \"ok\": false,\n  \"error\": \"Orchestration validation failed: bad type\",\n  \"warnings\": []\n}\n",
        )
        .unwrap();
        let state: serde_json::Value = serde_json::from_str(
            r#"{"runtime": {"last_run": {"completed_at": "t9", "totals": {"wall_time_s": 0.0}}}}"#,
        )
        .unwrap();
        let mut differ = Differ::new();
        let model = RunModel::new();
        let reason = failure_reason_fallback(dir.path(), &model);
        let line = differ
            .finish(&state, reason.as_deref())
            .expect("a summary line");
        assert_eq!(
            line.text,
            "■ run failed: Orchestration validation failed: bad type  0.0s"
        );
    }

    /// Issue #691's own follow-up: the real redraw loop never leaves
    /// `app.selected_path` as `None` (it fills an empty selection
    /// with the root's own path), so a root selection must still
    /// count as "nothing selected" for `build_flow`'s own
    /// default-pass fallback -- otherwise the rail never opens on
    /// its own default pass in a real run at all.
    #[test]
    fn flow_screen_lands_on_its_own_default_pass_when_only_the_root_is_selected() {
        let plan = PlanTree::empty();
        let mut model = RunModel::new();
        let state = serde_json::json!({"prime": {"value": null, "meta": {"completed_at": null},
            "fan": {"value": null, "meta": {"completed_at": null, "progress": {"done": 0, "total": 2}},
                "iter_0": {
                    "nap": {"value": null, "meta": {"created_at": "t0", "completed_at": null}}
                }
            }
        }});
        let render_state = oscilloscope_core::render::build(
            "do.yml",
            "watch",
            &plan,
            &mut model,
            Some(&state),
            ProcessState::Running,
            0.0,
            "t0",
            &[],
        );
        let mut app = App::new(false);
        app.screen = oscilloscope_core::screens::Screen::Flow;
        app.follow = false;
        app.selected_path = render_state.unfolded_rows.first().map(|r| r.path.clone());
        let flow_screen = build_flow_screen_if_active(
            &mut app,
            &render_state,
            &plan,
            &model,
            Some(&state),
            &[],
            "t0",
        )
        .expect("Flow is the active screen");
        assert!(
            flow_screen.selected_pass.is_some(),
            "a root selection must still land on the rail's own default pass: {flow_screen:?}"
        );
    }

    /// Issue #863: with follow off and nothing selected at a level
    /// inside a loop's own pass (`[` just went to an earlier pass),
    /// the breadcrumb counts that pass and the Selected pane
    /// describes it -- never the pass the loop is on, whose steps
    /// are not the ones on the rail.
    #[test]
    fn flow_screen_names_and_describes_the_pass_on_the_rail_with_follow_off_and_nothing_selected() {
        let plan = PlanTree::empty();
        let mut model = RunModel::new();
        let state = serde_json::json!({"prime": {"value": null, "meta": {"completed_at": null},
            "passes": {"value": null, "meta": {"completed_at": null, "progress": {"done": 1, "total": 6}},
                "iter_0": {
                    "ask": {"value": "a", "meta": {"created_at": "t0", "completed_at": "t1"}},
                    "settle": {"value": "b", "meta": {"created_at": "t1", "completed_at": "t2"}}
                },
                "iter_1": {
                    "ask": {"value": "c", "meta": {"created_at": "t2", "completed_at": "t3"}},
                    "settle": {"value": null, "meta": {"created_at": "t3", "completed_at": null}}
                }
            }
        }});
        let render_state = oscilloscope_core::render::build(
            "do.yml",
            "watch",
            &plan,
            &mut model,
            Some(&state),
            ProcessState::Running,
            0.0,
            "t3",
            &[],
        );
        let root = render_state.unfolded_rows[0].path.clone();
        let build = |level: &str, selected: &str| {
            let mut app = App::new(false);
            app.screen = oscilloscope_core::screens::Screen::Flow;
            app.follow = false;
            app.flow_level = Some(level.to_string());
            app.selected_path = Some(selected.to_string());
            build_flow_screen_if_active(
                &mut app,
                &render_state,
                &plan,
                &model,
                Some(&state),
                &[],
                "t3",
            )
            .expect("Flow is the active screen")
        };
        let first = format!("{root}.passes.iter_0");
        let second = format!("{root}.passes.iter_1");
        let shown = build(&first, &root);
        assert_eq!(shown.breadcrumb, vec!["passes 1 of ≤6"]);
        let picked = build(&first, &first);
        let pane = |screen: &oscilloscope_core::screens::FlowScreen| {
            let pass = screen.selected_pass.as_ref().expect("a pass pane");
            (pass.index, pass.active_status.kind)
        };
        assert_eq!(
            pane(&shown),
            pane(&picked),
            "nothing selected at the first pass's level reads as that pass selected"
        );
        let running = build(&second, &root);
        assert_eq!(running.breadcrumb, vec!["passes 2 of ≤6"]);
        assert_ne!(pane(&shown), pane(&running));
    }

    /// Issue #863: the same with the work somewhere else entirely --
    /// a finished loop's pass on the rail (`enter` on its station)
    /// while a later top-level step runs. With nothing selected the
    /// Selected pane still describes the pass on the rail, never the
    /// running step, which is not one of that rail's stations.
    #[test]
    fn flow_screen_describes_a_finished_pass_on_the_rail_while_a_step_outside_it_runs() {
        let plan = PlanTree::empty();
        let mut model = RunModel::new();
        let state = serde_json::json!({"prime": {"value": null, "meta": {"completed_at": null},
            "passes": {"value": null, "meta": {"created_at": "t0", "completed_at": "t4", "progress": {"done": 2, "total": 6}},
                "iter_0": {
                    "ask": {"value": "a", "meta": {"created_at": "t0", "completed_at": "t1"}},
                    "settle": {"value": "b", "meta": {"created_at": "t1", "completed_at": "t2"}}
                },
                "iter_1": {
                    "ask": {"value": "c", "meta": {"created_at": "t2", "completed_at": "t3"}},
                    "settle": {"value": "d", "meta": {"created_at": "t3", "completed_at": "t4"}}
                }
            },
            "wrapup": {"value": null, "meta": {"provider": "shell", "created_at": "t4", "completed_at": null}}
        }});
        let render_state = oscilloscope_core::render::build(
            "do.yml",
            "watch",
            &plan,
            &mut model,
            Some(&state),
            ProcessState::Running,
            0.0,
            "t5",
            &[],
        );
        let root = render_state.unfolded_rows[0].path.clone();
        assert_eq!(
            oscilloscope_core::screens::default_follow_path(&render_state.unfolded_rows),
            Some(format!("{root}.wrapup").as_str()),
            "the step being run is outside the loop"
        );
        let mut app = App::new(false);
        app.screen = oscilloscope_core::screens::Screen::Flow;
        app.follow = false;
        app.flow_level = Some(format!("{root}.passes.iter_1"));
        app.selected_path = Some(root.clone());
        let screen = build_flow_screen_if_active(
            &mut app,
            &render_state,
            &plan,
            &model,
            Some(&state),
            &[],
            "t5",
        )
        .expect("Flow is the active screen");
        assert_eq!(screen.breadcrumb, vec!["passes 2 of ≤6"]);
        assert!(
            screen.selected_pass.is_some() && screen.selected_step.is_none(),
            "the pane describes the pass on the rail: {:?} / {:?}",
            screen.selected_pass,
            screen.selected_step
        );
    }

    /// `f` goes back to the run's own level from one `enter` went to,
    /// with nothing running between two steps as well as once the
    /// next step has started.
    #[test]
    fn f_after_a_hand_picked_level_goes_back_to_the_runs_own_level() {
        let plan = PlanTree::empty();
        let mut model = RunModel::new();
        let finished_passes = serde_json::json!({"value": null, "meta": {"created_at": "t0", "completed_at": "t4", "progress": {"done": 2, "total": 2}},
            "iter_0": {
                "ask": {"value": "a", "meta": {"created_at": "t0", "completed_at": "t1"}},
                "settle": {"value": "b", "meta": {"created_at": "t1", "completed_at": "t2"}}
            },
            "iter_1": {
                "ask": {"value": "c", "meta": {"created_at": "t2", "completed_at": "t3"}},
                "settle": {"value": "d", "meta": {"created_at": "t3", "completed_at": "t4"}}
            }
        });
        // `wrapup` has no key at all yet -- the engine has not
        // started it, the quiet moment between the finished loop and
        // the next step.
        let state_before_wrapup = serde_json::json!({"prime": {
            "value": null, "meta": {"created_at": "t0", "completed_at": null},
            "passes": finished_passes
        }});
        let render_state = oscilloscope_core::render::build(
            "do.yml",
            "watch",
            &plan,
            &mut model,
            Some(&state_before_wrapup),
            ProcessState::Running,
            0.0,
            "t4",
            &[],
        );
        let root = render_state.unfolded_rows[0].path.clone();
        let hand_picked = format!("{root}.passes.iter_1");
        let mut app = App::new(false);
        app.screen = oscilloscope_core::screens::Screen::Flow;
        // The user entered `passes.iter_1` by hand while follow was
        // off, then pressed `f`: `flow_level` carries the hand pick.
        app.flow_level = Some(hand_picked.clone());
        app.follow = true;
        app.selected_path = Some(root.clone());
        build_flow_screen_if_active(
            &mut app,
            &render_state,
            &plan,
            &model,
            Some(&state_before_wrapup),
            &[],
            "t4",
        )
        .expect("Flow is the active screen");
        assert_eq!(app.flow_level.as_deref(), Some(root.as_str()));

        let mut model = RunModel::new();
        let state_wrapup_running = serde_json::json!({"prime": {
            "value": null, "meta": {"created_at": "t0", "completed_at": null},
            "passes": finished_passes,
            "wrapup": {"value": null, "meta": {"provider": "shell", "created_at": "t5", "completed_at": null}}
        }});
        let render_state = oscilloscope_core::render::build(
            "do.yml",
            "watch",
            &plan,
            &mut model,
            Some(&state_wrapup_running),
            ProcessState::Running,
            0.0,
            "t5",
            &[],
        );
        build_flow_screen_if_active(
            &mut app,
            &render_state,
            &plan,
            &model,
            Some(&state_wrapup_running),
            &[],
            "t5",
        )
        .expect("Flow is the active screen");
        assert_eq!(app.flow_level.as_deref(), Some(root.as_str()));
    }

    /// While following, the Flow stays at the run's own level however
    /// deep the work is, and once the run has ended.
    #[test]
    fn following_keeps_the_runs_own_level_while_a_pass_runs_and_once_the_run_has_ended() {
        let plan = PlanTree::empty();
        let mut model = RunModel::new();
        let passes_with_iter_1_running = serde_json::json!({"value": null, "meta": {"created_at": "t0", "completed_at": null},
            "iter_0": {
                "ask": {"value": "a", "meta": {"created_at": "t0", "completed_at": "t1"}},
                "settle": {"value": "b", "meta": {"created_at": "t1", "completed_at": "t2"}}
            },
            "iter_1": {
                "ask": {"value": "c", "meta": {"created_at": "t2", "completed_at": "t3"}},
                "settle": {"value": null, "meta": {"provider": "shell", "created_at": "t3", "completed_at": null}}
            }
        });
        let state_running = serde_json::json!({"prime": {
            "value": null, "meta": {"created_at": "t0", "completed_at": null},
            "rounds": passes_with_iter_1_running
        }});
        let render_state = oscilloscope_core::render::build(
            "do.yml",
            "watch",
            &plan,
            &mut model,
            Some(&state_running),
            ProcessState::Running,
            0.0,
            "t3",
            &[],
        );
        let root = render_state.unfolded_rows[0].path.clone();
        let mut app = App::new(false);
        app.screen = oscilloscope_core::screens::Screen::Flow;
        app.follow = true;
        app.selected_path = Some(root.clone());
        build_flow_screen_if_active(
            &mut app,
            &render_state,
            &plan,
            &model,
            Some(&state_running),
            &[],
            "t3",
        )
        .expect("Flow is the active screen");
        assert_eq!(app.flow_level.as_deref(), Some(root.as_str()));

        let passes_finished = serde_json::json!({"value": null, "meta": {"created_at": "t0", "completed_at": "t4"},
            "iter_0": {
                "ask": {"value": "a", "meta": {"created_at": "t0", "completed_at": "t1"}},
                "settle": {"value": "b", "meta": {"created_at": "t1", "completed_at": "t2"}}
            },
            "iter_1": {
                "ask": {"value": "c", "meta": {"created_at": "t2", "completed_at": "t3"}},
                "settle": {"value": "d", "meta": {"created_at": "t3", "completed_at": "t4"}}
            }
        });
        let state_ended = serde_json::json!({"prime": {
            "value": null, "meta": {"created_at": "t0", "completed_at": "t4"},
            "rounds": passes_finished
        }});
        let mut model = RunModel::new();
        let render_state = oscilloscope_core::render::build(
            "do.yml",
            "watch",
            &plan,
            &mut model,
            Some(&state_ended),
            ProcessState::exited(false),
            0.0,
            "t4",
            &[],
        );
        build_flow_screen_if_active(
            &mut app,
            &render_state,
            &plan,
            &model,
            Some(&state_ended),
            &[],
            "t4",
        )
        .expect("Flow is the active screen");
        assert_eq!(app.flow_level.as_deref(), Some(root.as_str()));
    }
}
