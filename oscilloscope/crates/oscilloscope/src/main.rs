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

mod answering;
mod biggest_calls_view;
mod events;
mod exit_trace;
mod flow_timeline;
mod flow_track;
mod going_on;
mod highlight;
mod history_io;
mod icon;
mod keys;
mod man;
mod registry_io;
mod runs_clock;
mod runs_loop;
mod runs_screen;
mod spending_view;
mod store_view;
mod tape_record;
mod terminal;
mod theme;
mod transcript_files;
mod tui;

use clap::{ArgAction, Parser, ValueEnum};
use crossterm::event::{Event as CEvent, KeyEventKind};
use oscilloscope_core::asking_runs::{Called, add_asking, is_paused_now, who_went_on_with};
use oscilloscope_core::diff::Differ;
use oscilloscope_core::engine::{CofEngine, ElectricityEngine, Engine, EngineCaps, RunSpec};
use oscilloscope_core::format::without_controls;
use oscilloscope_core::model::{ProcessState, RunModel, RunStatus, run_status};
use oscilloscope_core::names::display_width;
use oscilloscope_core::observe::{
    EventsTailer, LiveStatePoller, POLL_INTERVAL, TRANSCRIPT_TAIL_BYTES, now_rfc3339, parse_event,
    read_step_transcript,
};
use oscilloscope_core::plan::{LookedAgain, PlanTree, RunInputs};
use oscilloscope_core::text_of_run::{DocumentOfRun, copy_in};
use oscilloscope_core::theme::{Loaded, Origin};
use oscilloscope_core::transcript::StepTranscript;

use answering::{Answering, CtrlC};
use events::EventReader;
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

  osi <orchestration> [config.json] [-e key=value]... [--profile NAME] [--state FILE] [--engine cof|electricity] [--out-dir DIR] [--log] [--label TEXT]

  osi watch <dir | state.live.json> [--plan doc.yml]

With no orchestration, on a TTY with no --log: finds the orchestrations already running on this machine (the run
registry, a process scan, and any state.live.json in the current directory) and shows them on one screen, Runs, with
the runs that finished until they are dismissed and earlier ones from the history. Without a TTY, or with --log, it instead prints one line per running orchestration and exits 0.

A run opens on its Flow, its phases and what runs in them, or on its Tape in a terminal narrower than 80 columns. 0 \
shows the Tape, 1 the Signal, 2 the Flow and 3 the Store; ? lists every key.

osi themes [--json] lists the colour themes, the built-in ones and your own.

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
    /// on a TTY with no `--log` osi opens Runs, every run, instead;
    /// without a TTY, or with `--log`, it lists the orchestrations
    /// already running on this machine and exits 0.
    orchestration: Option<String>,
    /// The engine's config (JSON), passed through unchanged. With
    /// none, the engine resolves its default.
    config: Option<String>,
    /// The same config, by the option that both engines have for it.
    #[arg(
        long = "config",
        short = 'c',
        value_name = "config.json",
        conflicts_with = "config"
    )]
    config_option: Option<String>,
    /// A profile of the document by its name, passed through to the
    /// engine: `large` is `profiles/large.yml` beside the document or
    /// in this folder. With electricity, the path of a file works, too.
    #[arg(long, value_name = "NAME")]
    profile: Option<String>,
    /// A JSON file with the inputs, or the saved state that the run
    /// starts from, passed through to the engine. `-e` wins over it.
    #[arg(long, short = 's', value_name = "FILE")]
    state: Option<PathBuf>,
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
    /// The colour theme, a built-in one or one of your own; `osi
    /// themes` lists them. `OSI_THEME` is used when this isn't given;
    /// `terminal` (today's look) otherwise.
    #[arg(long, value_parser = theme::ThemeNameParser)]
    theme: Option<String>,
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
    /// The colour theme, a built-in one or one of your own; `osi
    /// themes` lists them. `OSI_THEME` is used when this isn't given;
    /// `terminal` (today's look) otherwise.
    #[arg(long, value_parser = theme::ThemeNameParser)]
    theme: Option<String>,
    /// Turns run history off -- see `osi --help`'s `--no-history`.
    #[arg(long)]
    no_history: bool,
}

#[derive(Parser, Debug)]
#[command(
    name = "osi themes",
    about = "Lists the colour themes: the built-in ones, and your own from their folder.",
    disable_help_flag = true
)]
struct ThemesArgs {
    /// Print help and exit.
    #[arg(short = 'h', long = "help", action = ArgAction::HelpLong)]
    help: Option<bool>,
    /// Prints the list as JSON.
    #[arg(long)]
    json: bool,
}

/// `--theme`, else `OSI_THEME`, else `terminal` (DESIGN.md §6.3) --
/// shared by both `osi <doc>` and `osi watch`, so the two can never
/// resolve the same environment differently. `osi_theme_env` is the
/// caller's own read of `OSI_THEME`, kept pure, like
/// `theme::ColorMode::detect`, rather than reading the process
/// environment itself -- a test can then exercise every branch
/// without mutating process-wide state at all).
fn resolve_theme_choice(
    cli_theme: Option<&str>,
    osi_theme_env: Option<&str>,
    loaded: Loaded,
) -> Result<theme::ThemeChoice, String> {
    let name = cli_theme.or(osi_theme_env.filter(|v| !v.is_empty()));
    theme::ThemeChoice::new(name, loaded)
}

/// The user's own themes. A bad file is one line on stderr, before
/// anything is drawn.
fn load_own_themes() -> Loaded {
    let loaded = oscilloscope_core::theme::themes_dir()
        .map(|dir| oscilloscope_core::theme::load_dir(&dir))
        .unwrap_or_default();
    for problem in &loaded.problems {
        eprintln!("osi: {}", without_controls(&problem.to_string()));
    }
    loaded
}

/// [`resolve_theme_choice`] for this process; an unknown name is a
/// usage error.
fn theme_choice(cli_theme: Option<&str>) -> Result<theme::ThemeChoice, ExitCode> {
    let osi_theme_env = std::env::var("OSI_THEME").ok();
    resolve_theme_choice(cli_theme, osi_theme_env.as_deref(), load_own_themes()).map_err(
        |message| {
            eprintln!("{message}");
            ExitCode::from(2)
        },
    )
}

/// One theme in `osi themes --json`.
#[derive(serde::Serialize)]
struct ListedTheme<'a> {
    name: &'a str,
    /// `None` for `terminal`, whose background is the terminal's own.
    dark: Option<bool>,
    origin: &'a Origin,
}

#[derive(serde::Serialize)]
struct ThemeListing<'a> {
    themes: Vec<ListedTheme<'a>>,
    problems: &'a [oscilloscope_core::theme::Problem],
}

/// `osi themes [--json]`: every theme `--theme` takes, in `T`'s order.
fn list_themes(args: &ThemesArgs) -> ExitCode {
    let loaded = load_own_themes();
    let mut themes = vec![ListedTheme {
        name: theme::ThemeName::Terminal.as_str(),
        dark: None,
        origin: &Origin::BuiltIn,
    }];
    let palettes = oscilloscope_core::theme::builtin().iter();
    themes.extend(palettes.chain(&loaded.themes).map(|p| ListedTheme {
        name: &p.name,
        dark: Some(p.dark),
        origin: &p.origin,
    }));
    if args.json {
        let listing = ThemeListing {
            themes,
            problems: &loaded.problems,
        };
        let text = serde_json::to_string_pretty(&listing).expect("a listing is plain JSON");
        println!("{text}");
        return ExitCode::SUCCESS;
    }
    let width = |theme: &ListedTheme| display_width(theme.name);
    let widest = themes.iter().map(width).max().unwrap_or(0);
    for theme in &themes {
        let shade = match theme.dark {
            Some(true) => "dark",
            Some(false) => "light",
            None => "-",
        };
        let origin = match theme.origin {
            Origin::BuiltIn => "built in".to_string(),
            Origin::File(path) => without_controls(&path.display().to_string()),
        };
        let pad = " ".repeat(widest - width(theme));
        println!("{}{pad}  {shade:<5}  {origin}", theme.name);
    }
    ExitCode::SUCCESS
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
    let mut runs = oscilloscope_core::discovery::discover_runs(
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
    let mut asking = registry_io::questions_of_the_user();
    asking.look();
    if let Some(trouble) = &asking.trouble {
        eprintln!("osi: the open questions can't be read: {trouble}");
    }
    add_asking(&mut runs, &asking.runs);
    let labelled_ids: Vec<(Option<&str>, Option<&str>)> = runs
        .iter()
        .map(|r| (r.label.as_deref(), r.run_id.as_deref()))
        .collect();
    let names = oscilloscope_core::names::disambiguated_names(&labelled_ids);
    for (run, name) in runs.iter().zip(names.iter()) {
        let mut line = oscilloscope_core::discovery::format_plain_line(run, name.as_deref());
        if let Some(asks) = asking.runs.iter().find(|asks| asks.is_found(run)) {
            line += match asks.is_paused {
                true => "  paused  ",
                false => "  waits  ",
            };
            line += &oscilloscope_core::questions::answer_command(&asks.run_id);
        }
        println!("{}", without_controls(&line));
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

/// One line of the plain stream. A document or a model may have written
/// what is in it, so of that only what shows.
fn print_line(out: &mut impl Write, clock: &mut Clock, ts: Option<&str>, text: &str) {
    let dt = clock.clock_time_for(ts);
    let _ = writeln!(out, "{} {}", Clock::format(dt), without_controls(text));
}

/// A line that the engine wrote on its own stderr, without its colours.
fn print_engine_line(out: &mut impl Write, clock: &mut Clock, line: &str) {
    let line = oscilloscope_core::engine::strip_ansi_escapes(line);
    print_line(out, clock, None, &format!("engine: {line}"));
}

/// [`print_line`] for a notice on stderr, which can quote a document.
fn print_notice(notice: &str) {
    eprintln!("osi: {}", without_controls(notice));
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

/// Leaves a copy of the document in the run's folder, so that osi has the
/// text of this run after the document has changed (issue #1225). A file that
/// is there already can be the user's own and stays; the hash in the state
/// says whether it is this run's text, too. Without a copy osi says that the
/// document has changed, so a failure isn't worth a word.
fn keep_document(orchestration: &Path, run_dir: &Path) {
    use std::os::unix::fs::OpenOptionsExt;
    let Ok(text) = std::fs::read(orchestration) else {
        return;
    };
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true).mode(0o600);
    if let Ok(mut copy) = options.open(copy_in(run_dir, orchestration)) {
        let _ = copy.write_all(&text);
    }
}

/// Leaves a state for a start that the engine refused before the first step. The engine writes
/// none then, so that the one of an earlier run stays (#1275). This folder has no earlier one,
/// and whoever looks into Runs the next morning wants to see that it failed, too.
fn leave_state_if_refused(child: &mut SupervisedChild, spec: &RunSpec) {
    use std::os::unix::fs::OpenOptionsExt;
    if spec.live_state_path().exists() || spec.out_path().exists() {
        return;
    }
    // Also for what it has printed.
    let _ = child.wait();
    if read_stdout_json_error(&spec.stdout_path()).is_none() {
        return;
    }
    let state = oscilloscope_core::refused::state_of(spec, child.started());
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true).mode(0o600);
    if let Ok(mut file) = options.open(spec.out_path()) {
        let _ = file.write_all(state.to_string().as_bytes());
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

/// The config a plan is compiled with, mirroring `cof`'s own config
/// discovery (issue #433) when `config` is `None`: `$HOME`, the
/// variables and osi's own current directory are read here, and handed
/// down as plain parameters (see `config_discovery`'s own module doc).
/// Either one being unavailable (`$HOME` unset, the cwd gone) just skips
/// discovery, the same as nothing being found by it.
///
/// An empty `CIRCUITRY_CONFIG` (`CIRCUITRY_CONFIG=`) is treated the
/// same as unset, matching `cli/config.py::resolve_config`'s own
/// `os.getenv("CIRCUITRY_CONFIG")` truthiness check —
/// `PathBuf::from("")` would otherwise name a real,
/// non-empty path here (`""`, read as the current directory) and skip
/// discovery silently instead of falling through to it.
fn config_of_a_plan(config: Option<&Path>) -> Option<oscilloscope_core::plan::DiscoveredConfig> {
    use oscilloscope_core::{config_discovery::TRUST_PROJECT_CONFIG_ENV, plan};
    let (Some(home), Ok(cwd)) = (std::env::var_os("HOME"), std::env::current_dir()) else {
        return config.map(|path| plan::DiscoveredConfig::Path(path.to_path_buf()));
    };
    let trust_env = std::env::var(TRUST_PROJECT_CONFIG_ENV).ok();
    let env_config = std::env::var_os("CIRCUITRY_CONFIG")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);
    plan::discover_config(
        config,
        Path::new(&home),
        &cwd,
        trust_env.as_deref(),
        env_config.as_deref(),
    )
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

/// The document a run's plan comes from (issue #933).
struct WatchPlanSource {
    /// `osi watch --plan`: the document that the user names.
    plan_arg: Option<PathBuf>,
    /// A discovered run's own orchestration path, used when the state
    /// names no absolute `runtime.last_run.orchestration_path`; the
    /// document of a run osi starts.
    discovered_document: Option<PathBuf>,
    config: Option<PathBuf>,
    /// `osi watch -e` entries, laid over the run's own inputs.
    set: Vec<String>,
    /// Where the run's files are, a copy of its text among them (issue
    /// #1225).
    run_dir: PathBuf,
    /// The run's own, of a run osi starts.
    working_dir: Option<PathBuf>,
}

impl WatchPlanSource {
    fn document(&self, state: Option<&serde_json::Value>) -> Option<DocumentOfRun> {
        let named = state.and_then(oscilloscope_core::model::orchestration_path);
        let named = named.map(Path::new).filter(|path| path.is_absolute());
        let file = self
            .plan_arg
            .as_deref()
            .or(named)
            .or(self.discovered_document.as_deref())?;
        Some(DocumentOfRun {
            file: file.to_path_buf(),
            is_from_the_user: self.plan_arg.is_some(),
            run_dir: Some(self.run_dir.clone()),
            kept: Vec::new(),
        })
    }

    /// The plan for the run that wrote `state`, compiled with its own
    /// `input` namespace, in place of `replaced`. An empty plan when no
    /// document is known.
    fn compile(&self, state: &serde_json::Value, replaced: &PlanTree) -> Result<PlanTree, String> {
        let inputs = oscilloscope_core::plan::watched_run_inputs(state, &self.set)?;
        self.compile_with(Some(state), &inputs, Some(replaced))
    }

    fn compile_with(
        &self,
        state: Option<&serde_json::Value>,
        inputs: &RunInputs,
        replaced: Option<&PlanTree>,
    ) -> Result<PlanTree, String> {
        let Some(document) = self.document(state) else {
            return Ok(PlanTree::empty());
        };
        let config = config_of_a_plan(self.config.as_deref());
        oscilloscope_core::plan::compile_for_run(
            &document,
            state,
            config.as_ref().map(|config| config.path()),
            inputs,
            self.working_dir.as_deref(),
            replaced,
        )
        .map_err(|e| e.to_string())
    }
}

/// How often osi looks whether a run's document has changed.
const DOCUMENT_INTERVAL: Duration = Duration::from_secs(2);

/// The plan of the run on screen. Of a watched run (issue #933) it is
/// empty until the first state of the run is read, then compiled from
/// that state's own inputs, and the run's own text (issue #1225).
/// It follows the run on screen: [`observe_tick_watch`] starts it over
/// for every run that starts in the same directory (issue #870).
struct WatchPlan {
    tree: PlanTree,
    /// `None` when `osi watch` was given no `--plan`: the tree then
    /// stays empty.
    source: Option<WatchPlanSource>,
    /// Whether this run's plan has compiled, or failed to.
    settled: bool,
    /// The run id of the state the plan was compiled from.
    run_id: Option<String>,
    /// The run the plan started over for: a state of another run (one
    /// the replaced run left on disk) is not compiled.
    waiting_for: Option<String>,
    /// Why steps are missing in the tree: a text that isn't at hand
    /// ([`PlanTree::change_notice`]), else the compile that failed
    /// ([`plan_failure_notice`]'s text), or a `use` child's that did
    /// ([`uncompiled_uses_notice`]'s).
    notice: Option<String>,
    /// That a document has changed whose steps are all in the tree, until
    /// it is said once.
    news: Option<String>,
    /// The notice that plain output has printed.
    printed: Option<String>,
    looked_at: Instant,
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
            news: None,
            printed: None,
            looked_at: Instant::now(),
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

    /// The plan of a run that osi is about to start, from the document as
    /// it is now and the run's own `inputs`. The run's first state says
    /// whether the engine read the same text.
    fn of_a_new_run(source: WatchPlanSource, inputs: Result<RunInputs, String>) -> Self {
        let compiled = inputs.and_then(|inputs| source.compile_with(None, &inputs, None));
        let mut plan = WatchPlan::new(Some(source));
        plan.take(compiled);
        plan
    }

    fn take(&mut self, compiled: Result<PlanTree, String>) {
        let (tree, failure) = match compiled {
            Ok(tree) => (tree, None),
            Err(err) => (PlanTree::empty(), Some(plan_failure_notice(&err))),
        };
        self.tree = tree;
        self.notice = failure.or_else(|| uncompiled_uses_notice(&self.tree));
        self.settled = true;
        self.looked_at = Instant::now();
        self.note_changes();
    }

    /// What the tree says of changed documents: why steps are missing in
    /// it, or news.
    fn note_changes(&mut self) {
        let changes = self.tree.change_notice();
        match self.tree.lacks_a_text() {
            true => self.notice = changes,
            false => self.news = changes,
        }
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

    /// Compiles the plan the first time a state of the run is read, and
    /// again when a state names a text other than the plan's; every
    /// [`DOCUMENT_INTERVAL`] looks whether the documents have changed.
    /// True when the tree, the notice or the news did.
    fn settle(&mut self, state: Option<&serde_json::Value>) -> bool {
        let Some(state) = state.filter(|_| self.source.is_some()) else {
            return false;
        };
        let state_run_id = live_state_run_id(state);
        if let (Some(waiting_for), Some(state_run_id)) = (&self.waiting_for, &state_run_id) {
            if waiting_for != state_run_id {
                return false;
            }
        }
        if self.settled {
            if self.is_of_another_run(state_run_id.as_deref()) {
                return false;
            }
            if self.run_id.is_none() {
                self.run_id.clone_from(&state_run_id);
            }
            self.tree.note_what_ran(state);
            if self.tree.is_of(state) {
                match self.look_again(state) {
                    LookedAgain::Same => return false,
                    LookedAgain::NoticeChanged => {
                        self.note_changes();
                        return true;
                    }
                    LookedAgain::TextIsBack => {}
                }
            }
        }
        let Some(source) = &self.source else {
            return false;
        };
        let compiled = source.compile(state, &self.tree);
        self.take(compiled);
        self.run_id = state_run_id;
        true
    }

    fn look_again(&mut self, state: &serde_json::Value) -> LookedAgain {
        let document = self.source.as_ref();
        let document = document.and_then(|source| source.document(Some(state)));
        let is_time = self.looked_at.elapsed() >= DOCUMENT_INTERVAL;
        let Some(document) = document.filter(|_| is_time) else {
            return LookedAgain::Same;
        };
        self.looked_at = Instant::now();
        self.tree.look_again(&document, state)
    }

    /// Prints the notice, once, and the news.
    fn print_notices(&mut self) {
        if self.printed != self.notice {
            self.printed.clone_from(&self.notice);
            self.notice.iter().for_each(|text| print_notice(text));
        }
        self.news.take().iter().for_each(|text| print_notice(text));
    }

    /// Has the status line say the notice, and the news.
    fn tell(&mut self, app: &mut App) {
        app.plan_notice.clone_from(&self.notice);
        if let Some(news) = self.news.take() {
            app.say_news_of_the_document(news);
        }
    }

    /// [`Self::settle`] for plain output, which prints the notice.
    fn settle_plain(&mut self, state: Option<&serde_json::Value>) {
        if self.settle(state) {
            self.print_notices();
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
    plan: &mut WatchPlan,
    signals: &mut Option<SignalWatcher>,
    registry: &mut registry_io::RegistryHandle,
    orchestration: &str,
) -> (std::process::ExitStatus, Option<SignalEvent>, bool) {
    let mut last_state: Option<serde_json::Value> = None;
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
            print_engine_line(out, clock, &line);
        }
        let state = drain_observations(
            out,
            clock,
            live_poller,
            events_tailer,
            differ,
            model,
            &plan.tree,
        );
        last_state = state.or(last_state);
        plan.settle_plain(last_state.as_ref());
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
    let text = without_controls(&oscilloscope_core::screens::header_line_text(&segments));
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
    mut plan: WatchPlan,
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
            &plan.tree,
        );
        registry.ensure_written(&model, &document);
        if let Some(state) = state {
            current_state = Some(state);
        }
        plan.settle_plain(current_state.as_ref());

        if let Ok(Some(status)) = child.try_wait() {
            break status;
        }
        if last_write.elapsed() >= GLANCE_INTERVAL {
            write_glance_line(
                &mut out,
                &document,
                &plan.tree,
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
    leave_state_if_refused(&mut child, &spec);
    for _ in stderr_rx.try_iter() {}
    let (_, final_state, _) = drain_until_ended(
        &spec.out_path(),
        &mut live_poller,
        &mut events_tailer,
        &mut differ,
        &mut model,
        &plan.tree,
    );
    // The authoritative final state once a run truly ended with one
    // (DESIGN.md §2.1 rule 7) -- `None` both before any write and
    // after a second-signal abort with no final write at all, in
    // which case the last live snapshot stays, same as `finish_run`'s
    // own summary falls back to it.
    if final_state.is_some() {
        current_state = final_state;
    }

    let paused = unended_run_id(current_state.as_ref(), &model);
    let process = match paused.is_some_and(|run_id| is_paused_now(&run_id)) {
        true => ProcessState::Paused,
        false => ProcessState::Exited {
            interrupted: signal_count > 0,
            likely_failed: exit_status.code() == Some(1),
            has_failure_reason: failure_reason_fallback(&run_dir, &model).is_some(),
            exited_at: Some(now_rfc3339()),
        },
    };
    // Issue #780: this run never ran through the TUI's own redraw
    // loop, the only caller that ever calls `RunModel::observe` with
    // state, so every step's own tokens still need backfilling here,
    // right before the record is written.
    model.backfill_from_final_state(current_state.as_ref(), &plan.tree);
    history.write(
        Some(engine_name),
        current_state.as_ref(),
        &model,
        &plan.tree,
    );
    write_glance_line(
        &mut out,
        &document,
        &plan.tree,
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
        let _ = writeln!(std::io::stderr(), "{}", without_controls(&notice));
    }
}

/// The warnings a history write or an open runs directory left
/// (issue #940), on stderr: only for a caller with no TUI on screen.
fn print_warnings(warnings: impl IntoIterator<Item = String>) {
    for warning in warnings {
        let _ = writeln!(std::io::stderr(), "{}", without_controls(&warning));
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
        } else if unended_run_id(last_state.as_ref(), &model).is_some_and(|id| is_paused_now(&id)) {
            ProcessState::Paused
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
    let paused = unended_run_id(last_state.as_ref(), &model);
    let process = if local_signal.is_some() {
        ProcessState::Running
    } else if paused.is_some_and(|run_id| is_paused_now(&run_id)) {
        ProcessState::Paused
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
    // else, exactly as an unknown `--theme` does.
    let theme_name = match theme_choice(args.theme.as_deref()) {
        Ok(choice) => choice,
        Err(code) => return code,
    };
    if args.log && args.glance {
        eprintln!("osi: --log and --glance can't be combined");
        return ExitCode::from(2);
    }

    // No document at all. On a TTY with no `--log`, bare `osi` opens
    // Runs, every run osi knows of. Without a TTY, or with `--log`, osi finds what's
    // already running instead and prints it, same as always.
    let Some(orchestration_arg) = args.orchestration.clone() else {
        if effective_log_mode(args.log) {
            return print_discovered_runs();
        }
        return runs_loop::run_runs(theme_name, args.no_animation, args.no_history);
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
    let config_arg = args.config.clone().or(args.config_option.clone());
    let config = config_arg.as_ref().map(PathBuf::from);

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
        profile: args.profile.clone(),
        state: args.state.clone(),
    };
    // `config` recorded in history exactly as given on the command
    // line, never resolved further; `run_dir` made absolute so
    // Runs can still open it later regardless of osi's own
    // cwd at that later time.
    let history = history_io::HistoryHandle::for_run(
        history_io::resolve_history_dir(args.no_history),
        history_io::resolve_run_document_path(&orchestration),
        config_arg,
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
        Err(err) => {
            eprintln!("osi: {err}");
            return exit_early(2);
        }
    };

    // The exact options a real `electricity <config> <doc> -e
    // k=v...` run would check this document against (DESIGN.md §5
    // via `electricity::check_options`), so the plan can't drift from
    // what the engine itself would check. With no config argument,
    // `config_of_a_plan` also mirrors `cof`'s own config discovery (the
    // global/project `circuitry.config.json` layers a bare `cof run`
    // resolves with no `--config`, issue #433), so a `group:` defined
    // only in one of those layers is no longer lost here either, on
    // either engine. A malformed `-e` is never osi's own error (the
    // engine reports that itself once it actually runs) — just the
    // same no-plan fallback as a compile failure.
    // The failure's notice goes to stderr for plain output and
    // `--glance`, and to the status line in the TUI (DESIGN.md §6.3h).
    let profile_file = args.profile.as_ref().and_then(|profile| {
        let cwd = std::env::current_dir().ok()?;
        oscilloscope_core::engine::find_profile(profile, &orchestration, &cwd).ok()
    });
    let plan_inputs = oscilloscope_core::plan::started_run_inputs(
        &orchestration,
        profile_file.as_deref(),
        args.state.as_deref(),
        &args.set,
    );
    let mut plan = WatchPlan::of_a_new_run(
        WatchPlanSource {
            plan_arg: None,
            discovered_document: Some(orchestration.clone()),
            config: spec.config.clone(),
            set: args.set.clone(),
            run_dir: run_dir.clone(),
            // The engine is spawned in osi's own working directory.
            working_dir: std::env::current_dir().ok(),
        },
        plan_inputs,
    );
    let tui_mode = !args.glance && !effective_log_mode(args.log);
    if !tui_mode {
        plan.print_notices();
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

    keep_document(&orchestration, &run_dir);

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
            run_dir,
            is_default_dir,
            orchestration_arg.clone(),
            engine.name().to_string(),
            signals,
            args.no_animation,
            theme_name,
            &history,
            &mut registry,
            None,
            args.no_history,
        );
    }

    let mut clock = Clock::new();
    let stdout = std::io::stdout();
    let mut out = stdout.lock();

    let mut live_poller = LiveStatePoller::new(spec.live_state_path());
    let mut events_tailer = EventsTailer::new(spec.events_path());
    let mut differ = new_differ();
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
        &mut plan,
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
        &plan.tree,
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
    leave_state_if_refused(child, spec);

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
        print_engine_line(out, clock, &line);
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

fn new_differ() -> Differ {
    let mut differ = Differ::new();
    differ.set_questions(registry_io::questions_of_the_user());
    differ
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
            | LogKind::Question
            | LogKind::Answer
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

/// Screen 3's own model (issue #956), built only while it's actually
/// on display -- the same performance rule `build_tape_if_active`
/// follows.
fn build_store_screen_if_active(
    app: &mut App,
    render_state: &oscilloscope_core::render::RenderState,
    plan: &oscilloscope_core::plan::PlanTree,
    model: &oscilloscope_core::model::RunModel,
    state: Option<&serde_json::Value>,
    now: &str,
) -> Option<oscilloscope_core::data_store::DataStoreScreen> {
    if app.screen != oscilloscope_core::screens::Screen::Store {
        return None;
    }
    let empty = serde_json::Value::Null;
    let flat = model.flatten_run_state(state.unwrap_or(&empty));
    let file_calls = oscilloscope_core::data_store::agent_transcripts(&flat)
        .into_iter()
        .map(|(step, transcript)| (step, app.store_transcripts.file_calls(&transcript)))
        .collect();
    Some(oscilloscope_core::data_store::build_data_store(
        &render_state.unfolded_rows,
        &render_state.header,
        &flat,
        plan,
        model,
        state,
        now,
        &file_calls,
        app.store_view(),
    ))
}

/// The id of a run that hasn't ended, though its process has: it may be paused.
fn unended_run_id(state: Option<&serde_json::Value>, model: &RunModel) -> Option<String> {
    let in_state = state.and_then(live_state_run_id);
    let run_id = in_state.or_else(|| model.run_start_id().map(str::to_string));
    run_id.filter(|_| !has_ended(state, model))
}

/// Whether the run itself says that it is over.
fn has_ended(state: Option<&serde_json::Value>, model: &RunModel) -> bool {
    model.run_ended_by_events() || state.is_some_and(oscilloscope_core::model::run_ended)
}

/// Notes what following selects now, and selects it while osi follows.
fn follow_the_run(app: &mut App, render_state: &oscilloscope_core::render::RenderState) {
    app.run_asks = render_state.header.is_for_a_person();
    let waits = &render_state.header.waits;
    app.tape_followed_row = App::follow_target_or_nearest_visible(&render_state.rows, waits, app);
    if app.follow && app.tape_followed_row.is_some() {
        app.select_tree_path_keeping_details(app.tape_followed_row.clone());
    }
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
    let still_running = render_state.header.status.is_going();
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
    add_running_transcripts(&mut track, now, &mut app.running_transcripts);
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
            // Following selects the step that waits for a person, else
            // the first running pass or call below the rule, else
            // whichever step is running.
            let asks = render_state.header.waits.oldest();
            asks.filter(|_| following_live)
                .or_else(|| oscilloscope_core::track::followed_row(&track, None))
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
        let asks = render_state.header.waits.oldest();
        oscilloscope_core::track::followed_row(&screen.track, asks).map(str::to_string)
    } else {
        None
    };
    if app.flow_land_back_armed && app.lands_back_on_the_followed_row() {
        app.follow = true;
    }
    Some(screen)
}

/// Adds to `track` what the transcripts of its running agents say, and
/// forgets those of the agents that have ended.
fn add_running_transcripts(
    track: &mut oscilloscope_core::track::Track,
    now: &str,
    read: &mut keys::RunningTranscripts,
) {
    let mut running = HashSet::new();
    oscilloscope_core::track::add_transcripts(track, now, &mut |transcript| {
        running.insert(transcript.clone());
        running_agent_transcript(transcript, read)
    });
    read.retain(|transcript, _| running.contains(transcript));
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
    let view = Rc::new(read_step_transcript(
        transcript,
        TRANSCRIPT_TAIL_BYTES,
        &mut None,
    ));
    read.insert(transcript.clone(), (len, Rc::clone(&view)));
    Some(view)
}

/// The Signal's model, built only while it is on display. While
/// following it selects by itself, as it does on the run's own row. An
/// open step is the shared selection; without one to show, the step
/// closes, so that the keys act on the ledger that is drawn instead.
fn build_signal_screen_if_active(
    app: &mut App,
    render_state: &oscilloscope_core::render::RenderState,
    plan: &oscilloscope_core::plan::PlanTree,
    model: &oscilloscope_core::model::RunModel,
    state: Option<&serde_json::Value>,
    now: &str,
) -> Option<oscilloscope_core::spending_screen::SpendingScreen> {
    if app.screen != oscilloscope_core::screens::Screen::Signal {
        return None;
    }
    let empty = serde_json::Value::Null;
    let flat = model.flatten_run_state(state.unwrap_or(&empty));
    let source = oscilloscope_core::spending::SpendingSource {
        rows: &render_state.unfolded_rows,
        flat: &flat,
        plan,
        header: &render_state.header,
        state,
        model,
        now,
    };
    let selected = details_selection_path(app);
    let mut screen = oscilloscope_core::spending_screen::SpendingScreen::build(
        &source,
        &render_state.rows,
        selected.as_deref().filter(|_| !app.follow),
    );
    if app.tape_fullscreen_step {
        if let Some(path) = &selected {
            screen.show_step(&source, path);
        }
        app.tape_fullscreen_step = screen.open_step.is_some();
    }
    let mut running = HashSet::new();
    screen.spending.add_open_targets(&mut |transcript| {
        running.insert(transcript.clone());
        running_agent_transcript(transcript, &mut app.running_transcripts)
    });
    app.running_transcripts
        .retain(|transcript, _| running.contains(transcript));
    Some(screen)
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
    signal_screen: Option<&oscilloscope_core::spending_screen::SpendingScreen>,
    store_screen: Option<&oscilloscope_core::data_store::DataStoreScreen>,
) -> Option<StepTranscript> {
    use oscilloscope_core::screens::{FocusDetail, Screen};
    let step = match app.screen {
        Screen::Tape => tape_screen.and_then(|t| t.selected.as_ref()),
        Screen::Flow => flow_screen.and_then(|f| f.selected_step.as_ref()),
        Screen::Signal => signal_screen.and_then(|t| t.open_step.as_ref()),
        Screen::Store => store_screen.and_then(|t| t.step.as_ref()),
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
    /// Where a finished step's lines end in the file, once found.
    found_end: Option<u64>,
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
    signal_screen: Option<&oscilloscope_core::spending_screen::SpendingScreen>,
    store_screen: Option<&oscilloscope_core::data_store::DataStoreScreen>,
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
    if cache.transcript.as_ref() != Some(&transcript) {
        cache.found_end = None;
    }
    let view = Rc::new(read_step_transcript(
        &transcript,
        bound,
        &mut cache.found_end,
    ));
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
    mut plan: WatchPlan,
    run_dir: PathBuf,
    print_run_dir: bool,
    document: String,
    engine_name: String,
    mut signals: Option<SignalWatcher>,
    no_animation: bool,
    mut theme_name: theme::ThemeChoice,
    history: &history_io::HistoryHandle,
    registry: &mut registry_io::RegistryHandle,
    // One that rests, if there is one already.
    event_rx: Option<EventReader>,
    no_history: bool,
) -> ExitCode {
    let mut live_poller = LiveStatePoller::new(spec.live_state_path());
    let mut events_tailer = EventsTailer::new(spec.events_path());
    let mut differ = new_differ();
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

    let mut asking = registry_io::questions_of_the_user();
    let mut called = Called::new(&now_rfc3339());
    let mut app = App::new(false);
    plan.tell(&mut app);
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
    let mut resolved_theme = theme::resolve(theme_name.name, color_mode);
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
            plan.print_notices();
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
                &mut plan,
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
                &plan.tree,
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
    // this one -- see `EventReader::spawn`'s own doc comment.
    let mut event_rx = match event_rx {
        Some(mut event_rx) => {
            event_rx.go_on();
            event_rx
        }
        None => EventReader::spawn(),
    };
    let mut answering = Answering::of_the_user();
    let mut goes_on: Option<going_on::GoesOn> = None;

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
        &plan.tree,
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
        &plan.tree,
        &now_str,
    );
    asking.complete(&mut render_state.header);
    let mut tape_screen = build_tape_if_active(
        &mut app,
        &render_state,
        &plan.tree,
        &model,
        current_state.as_ref(),
        &now_str,
    );
    let mut store_screen = build_store_screen_if_active(
        &mut app,
        &render_state,
        &plan.tree,
        &model,
        current_state.as_ref(),
        &now_str,
    );
    let mut flow_screen = build_flow_screen_if_active(
        &mut app,
        &render_state,
        &plan.tree,
        &model,
        current_state.as_ref(),
        &story,
        &now_str,
    );
    let mut signal_screen = build_signal_screen_if_active(
        &mut app,
        &render_state,
        &plan.tree,
        &model,
        current_state.as_ref(),
        &now_str,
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
                &plan.tree,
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

        if plan.settle(current_state.as_ref()) {
            plan.tell(&mut app);
            model.note_new_state();
            needs_rebuild = true;
            needs_draw = true;
        }

        // A full rebuild is forced at least once a second even
        // with nothing else dirty, so the header's own elapsed time
        // still visibly ticks while the run is otherwise quiet --
        // once the engine process has exited, that elapsed time is
        // frozen at its own final value, so forcing a rebuild with
        // nothing changed would only cost cycles (the Flow screen's
        // own model among them) for no visible difference at all.
        let is_going = exit_status.is_none() || render_state.header.status.is_going();
        if is_going && last_rebuild.elapsed() >= RENDER_REBUILD_INTERVAL {
            needs_rebuild = true;
            needs_draw = true;
        }

        if needs_rebuild {
            // The width decides which screen there is a model to build
            // for.
            if let Ok(size) = terminal.size() {
                app.fit_screen_to(size.width);
            }
            let run_id = unended_run_id(current_state.as_ref(), &model);
            let process = match exit_status {
                None => ProcessState::Running,
                Some(_) if asking.is_paused(run_id.as_deref()) => ProcessState::Paused,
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
                &plan.tree,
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
                &plan.tree,
                &now_str,
            );
            asking.complete(&mut render_state.header);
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
                &plan.tree,
                &model,
                current_state.as_ref(),
                no_animation,
            );
            last_rebuild = Instant::now();
            needs_rebuild = false;
            follow_the_run(&mut app, &render_state);
            app.reconcile_folding(&render_state.rows);
            app.flow_rows = render_state.unfolded_rows.clone();
            // Issue #704 rule 1: moves the Tape's own selection to
            // the Run End row the instant the run ends -- before the
            // fallback below, which would otherwise land it on the
            // first row instead on an attach to an already-ended run
            // that never had a selection of its own yet.
            app.tape_select_run_end_once(
                render_state.header.status.is_going(),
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
                &plan.tree,
                &model,
                current_state.as_ref(),
                &now_str,
            );
            store_screen = build_store_screen_if_active(
                &mut app,
                &render_state,
                &plan.tree,
                &model,
                current_state.as_ref(),
                &now_str,
            );
            flow_screen = build_flow_screen_if_active(
                &mut app,
                &render_state,
                &plan.tree,
                &model,
                current_state.as_ref(),
                &story,
                &now_str,
            );
            signal_screen = build_signal_screen_if_active(
                &mut app,
                &render_state,
                &plan.tree,
                &model,
                current_state.as_ref(),
                &now_str,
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
        // from, the same as the Store's own list is (issue #956), not
        // this one.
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
        // `EventReader::spawn`'s own doc comment for why a pre-check
        // between crossterm calls, on this same thread, can't work.
        // `stdin_hung_up()` is still checked every tick regardless of
        // whether the reader thread answered this time.
        let mut terminal_gone = stdin_hung_up();
        if terminal_gone {
            lost_terminal_check = Some("poll_revents");
        }
        if !terminal_gone {
            match event_rx.next(KEY_POLL_INTERVAL, answering.is_open()) {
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
                Ok(Ok(ev)) if answering.takes(&ev) => {
                    answering.take(ev, &mut terminal, &mut event_rx, &mut signals);
                    needs_draw = true;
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
                                    &plan.tree,
                                    &model,
                                    current_state.as_ref(),
                                ),
                                oscilloscope_core::render::FullValueField::PromptSent,
                                current_state.as_ref(),
                            )
                            .is_some()
                        });
                        match app.handle_key(
                            key,
                            &visible,
                            &state_visible,
                            running,
                            has_prompt_sent,
                            store_screen.as_ref(),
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
                            keys::Action::Copy(reference) => {
                                if terminal.copy(&reference).is_ok() {
                                    app.say_copied(reference);
                                }
                            }
                            keys::Action::Answer => {
                                let run_id = render_state.header.run_id.as_deref();
                                answering.open(run_id, CtrlC::StopsTheRun);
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
                                resolved_theme = theme::resolve(theme_name.name, color_mode);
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
                            // `App::opened_from_runs` is never set
                            // true on this loop's own `app` (only
                            // `run_tui_watch`'s does, for a run
                            // attached from the Runs screen), so
                            // `handle_key` never actually returns
                            // this here.
                            keys::Action::BackToRuns | keys::Action::None => {}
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
                            &plan.tree,
                            &model,
                            current_state.as_ref(),
                            &now_str,
                        );
                        store_screen = build_store_screen_if_active(
                            &mut app,
                            &render_state,
                            &plan.tree,
                            &model,
                            current_state.as_ref(),
                            &now_str,
                        );
                        flow_screen = build_flow_screen_if_active(
                            &mut app,
                            &render_state,
                            &plan.tree,
                            &model,
                            current_state.as_ref(),
                            &story,
                            &now_str,
                        );
                        signal_screen = build_signal_screen_if_active(
                            &mut app,
                            &render_state,
                            &plan.tree,
                            &model,
                            current_state.as_ref(),
                            &now_str,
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
        let looked = answering.look(&mut event_rx, |_| current_state.as_ref());
        needs_draw |= looked.needs_draw;
        if let Some(said) = looked.said {
            app.say(said);
        }
        if let Some(run) = answering.goes_on() {
            match going_on::start(&run) {
                Ok(run) => {
                    goes_on = Some(run);
                    break 'tui;
                }
                Err(why) => app.say(format!("the run didn't start: {why}")),
            }
            needs_draw = true;
        }
        if show_warnings(&mut app, history.take_warnings()) {
            needs_draw = true;
        }
        let draw_is_due = needs_draw && last_draw.elapsed() >= REDRAW_INTERVAL;
        if draw_is_due
            && terminal
                .size()
                .is_ok_and(|size| app.fit_screen_to(size.width))
        {
            // The terminal crossed 80 columns, which swapped the
            // screen. `needs_draw` stays set, so the next frame is
            // drawn once the rebuild above has built that screen's
            // model, on a finished run too.
            needs_rebuild = true;
        } else if draw_is_due {
            let details = details_selection_path(&app).map(|p| {
                oscilloscope_core::render::details_for(
                    &p,
                    &plan.tree,
                    &model,
                    current_state.as_ref(),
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
            if called.has_new_of(&render_state.header) {
                let _ = terminal.ring();
            }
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
                let is_paused = render_state.header.waits.paused_now_s.is_some();
                answering.draw(f, Some(is_paused), ctx.theme);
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
                leave_state_if_refused(&mut child, &spec);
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
                    &plan.tree,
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
                model.backfill_from_final_state(out_state.as_ref(), &plan.tree);
                history.write(Some(&engine_name), out_state.as_ref(), &model, &plan.tree);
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
    answering.leave();
    if goes_on.is_some() {
        event_rx.rest();
    }
    if lost_terminal {
        std::mem::forget(terminal);
    } else {
        drop(terminal);
    }
    drop(_guard);
    flush_history_notices(history);
    if let Some(run) = goes_on {
        return going_on::show(run, event_rx, no_animation, theme_name, no_history);
    }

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
        &plan.tree,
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
    // Design: `EventReader::spawn`'s own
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
    let paused = unended_run_id(state, model).filter(|run_id| is_paused_now(run_id));
    if let Some(run_id) = paused {
        let command = oscilloscope_core::questions::answer_command(&run_id);
        return format!("■ run paused, not running  ·  {command}");
    }
    if let Some(run_id) = unended_run_id(state, model) {
        let questions = electricity_ask::folder::questions_dir().ok();
        let registry = registry_io::resolve_runs_dir();
        let other = who_went_on_with(questions.as_deref(), registry.as_deref(), &run_id);
        if let Some(other) = other {
            let other = oscilloscope_core::names::run_name(&other);
            return format!("■ run went on in {other}");
        }
    }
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

/// The id of the run that wrote the live state -- `osi watch`'s own
/// run-switch detection (issue #870) reads this the same way the
/// header's own name fallback already does.
fn live_state_run_id(state: &serde_json::Value) -> Option<String> {
    oscilloscope_core::model::run_id(state).map(str::to_string)
}

/// Whether *state* is the ended state of the run *run_id* names. Both
/// engines write `--out` after the final live state and `run_end`, so
/// the `state.json` a watch reads at a run's end can still be missing,
/// half written, or the one an earlier run left in the directory: the
/// final live state, equal to it, stands in (issue #970). A state that
/// names no run passes; one that names a run doesn't when the watch has
/// read no run id, since nothing says it is the watched run's.
fn is_ended_state_of_run(state: &serde_json::Value, run_id: Option<&str>) -> bool {
    oscilloscope_core::model::run_ended(state)
        && live_state_run_id(state).is_none_or(|id| run_id == Some(id.as_str()))
}

/// The longest a watch waits for the `--out` of a run that has ended.
const FINAL_STATE_WAIT: Duration = Duration::from_secs(2);

/// Waits for `--out` to hold the ended state of the run *run_id*
/// names, while the engine that writes it, *engine_pid*, is alive: a
/// run with no live state has no other final state (issue #970).
fn wait_for_final_state(out_path: &Path, run_id: Option<&str>, engine_pid: i32) {
    let deadline = Instant::now() + FINAL_STATE_WAIT;
    while Instant::now() < deadline
        && oscilloscope_core::supervise::process_alive(engine_pid)
        && !read_state_file(out_path).is_some_and(|state| is_ended_state_of_run(&state, run_id))
    {
        std::thread::sleep(POLL_INTERVAL);
    }
}

/// `osi watch`'s own run-switch detection (issue #870): a `run_start`
/// read right after [`EventsTailer`] started over, or the live
/// state's own run id changing, either alone enough to mean a new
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
/// the new run's id already in it, before truncating the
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
        *differ = new_differ();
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
/// `state.json`, DESIGN.md Q5). `finish_run` alone reads only
/// `out_path`'s own return value: it has reaped the engine that writes
/// that file. `finish_watch` and the TUI loops fall back to this one.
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
/// the switch (a new `run_start` or a changed live-state run id)
/// before the replaced run's own pid goes away: once that pid check
/// fires first, this loop has nothing left to watch and stops, same
/// as for a run that simply ends with no replacement. Returns the id
/// of the run it stopped on last, for [`finish_watch`].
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
) -> (
    Option<serde_json::Value>,
    Option<ForwardSignal>,
    Option<String>,
) {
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
    (last_state, local_signal, current_run_id)
}

fn do_watch(args: WatchArgs) -> ExitCode {
    let theme_name = match theme_choice(args.theme.as_deref()) {
        Ok(choice) => choice,
        Err(code) => return code,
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
    let mut watch_plan = WatchPlan::start(
        args.plan.as_ref().map(|doc| WatchPlanSource {
            plan_arg: Some(doc.clone()),
            discovered_document: None,
            config: args.config.clone(),
            set: args.set.clone(),
            run_dir: run_dir.clone(),
            working_dir: None,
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
        watch_plan.print_notices();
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
            oscilloscope_core::screens::Screen::default(),
            &mut Answering::of_the_user(),
        ) {
            WatchOutcome::Exited(code, _) => code,
            WatchOutcome::GoesOn(run, event_rx, theme_name) => going_on::show(
                *run,
                event_rx,
                args.no_animation,
                theme_name,
                args.no_history,
            ),
            // `opened_from_runs` is false here, so `run_tui_watch`
            // never actually returns this for a plain `osi watch`.
            WatchOutcome::BackToRuns(..) => {
                unreachable!("a plain `osi watch` never opens from the Runs screen")
            }
        };
    }

    let mut clock = Clock::new();
    let stdout = std::io::stdout();
    let mut out = stdout.lock();

    let mut live_poller = LiveStatePoller::new(&live_state_path);
    let mut events_tailer = EventsTailer::new(run_dir.join("events.jsonl"));
    let mut differ = new_differ();
    let mut model = RunModel::new();
    let mut signals = SignalWatcher::new().ok();
    watch_plan.print_notices();

    // `osi watch` owns no `Child` for a run it didn't start,
    // so `supervise_plain_watch` stops on a completed live-state
    // write, an events `run_end`, the engine's own pid (from a
    // `run_start` event) going away, or a local signal —
    // whichever comes first.
    let (mut last_state, local_signal, run_id) = supervise_plain_watch(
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
        run_id.as_deref(),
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
/// (`do_watch`'s only path), `BackToRuns` for a Runs-opened
/// run's own `esc` (issue #698, §2.5), carrying the one event-reader
/// thread (`EventReader`) back so the Runs loop can reuse it
/// rather than spawning a second one (`EventReader::spawn`'s own
/// doc comment: never more than one, for the whole process).
/// `Exited`'s own second field is `finish_watch`'s plain-text output,
/// buffered rather than written straight to stdout whenever
/// `manage_terminal` is false (issue #698): Runs' own
/// alternate screen is still up at that point, so `run_runs`
/// prints this only once its `TerminalGuard` has actually dropped --
/// empty for `do_watch`'s own path, which writes it directly instead
/// (nothing left to defer to, since it calls `std::process::exit`
/// before this type is ever constructed on that path).
enum WatchOutcome {
    Exited(ExitCode, Vec<u8>),
    /// Issue #714: carries the theme this leg ended on, so the
    /// Runs loop it returns to keeps drawing in
    /// whatever the user last cycled to here, rather than
    /// reverting to what it started this leg with.
    BackToRuns(EventReader, theme::ThemeChoice),
    /// The run was paused, and osi has started it again. The reader rests.
    GoesOn(Box<going_on::GoesOn>, EventReader, theme::ThemeChoice),
}

#[allow(clippy::too_many_arguments)]
fn run_tui_watch(
    run_dir: PathBuf,
    live_state_path: PathBuf,
    mut watch_plan: WatchPlan,
    fallback_document: String,
    no_animation: bool,
    mut theme_name: theme::ThemeChoice,
    history: &history_io::HistoryHandle,
    registry: &mut registry_io::RegistryHandle,
    // `None` when `manage_terminal` is also true: this function then
    // spawns the reader itself, right after `TerminalGuard::enter`
    // rather than before it, so the reader thread's own blocking
    // `event::read()` can never read a key still sitting in the
    // terminal's canonical-mode queue ahead of `enter`'s own
    // `tcflush` (issue #883). A run attached from the Runs screen
    // instead carries the already-running reader its own, earlier
    // `enter` started -- `Some`.
    event_rx: Option<EventReader>,
    opened_from_runs: bool,
    manage_terminal: bool,
    starting_screen: oscilloscope_core::screens::Screen,
    answering: &mut Answering,
) -> WatchOutcome {
    let mut live_poller = LiveStatePoller::new(&live_state_path);
    let mut events_tailer = EventsTailer::new(run_dir.join("events.jsonl"));
    let mut differ = new_differ();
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
    // Issue #698: set once `esc` leaves this loop for the Runs
    // screen rather than for the process to exit.
    let mut back_to_runs = false;
    let mut start = Instant::now();
    // `osi watch`'s own run-switch detection (issue #870):
    // `observe_tick_watch`'s own baseline/compare state, kept across
    // every tick of this loop, including once the watched run has
    // ended -- a new run starting in the same directory is caught
    // then too, not only while this loop still considers one live.
    let mut current_run_id: Option<String> = None;
    let mut last_run_start_id: Option<String> = None;
    let mut superseded_run_ids: HashSet<String> = HashSet::new();

    let mut asking = registry_io::questions_of_the_user();
    let mut called = Called::new(&now_rfc3339());
    let mut goes_on: Option<going_on::GoesOn> = None;
    let mut app = App::new(true);
    app.opened_from_runs = opened_from_runs;
    app.screen = starting_screen;
    watch_plan.tell(&mut app);
    show_warnings(&mut app, registry.take_warning());

    let color_mode = theme::ColorMode::from_env();
    let mut resolved_theme = theme::resolve(theme_name.name, color_mode);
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

    // Issue #698: a run attached from the Runs screen shares the
    // Runs loop's own `TerminalGuard` rather than leaving raw mode
    // and the alternate screen only to re-enter them here, with the
    // reader thread at work.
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
            watch_plan.print_notices();
            let stdout = std::io::stdout();
            let mut out = stdout.lock();
            let (mut last_state, local_signal, run_id) = supervise_plain_watch(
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
                run_id.as_deref(),
                local_signal,
                false,
                history,
            );
            print_warnings(history.finish_writing());
            let _ = writeln!(out, "exit {code}");
            // No TUI ever started here, Runs included
            // (issue #698: a run opened from it that can't even open
            // a terminal has nowhere left to show Runs on either) --
            // `registry`'s own `Drop` removes its entry once whichever
            // caller owns it returns (`do_watch` when `manage_terminal`,
            // `attach_discovered_run`/`attach_earlier_run` otherwise),
            // since this branch, unlike the tail below, never calls
            // `std::process::exit` on any path.
            return WatchOutcome::Exited(ExitCode::from(code as u8), Vec::new());
        }
    };
    if !manage_terminal {
        // This `Terminal` is fresh (built on Runs' own,
        // already-active `TerminalGuard` above), but the real screen
        // underneath it may still carry whatever Runs itself last
        // drew there -- cleared for the same reason `run_runs_leg`'s
        // own fresh `Terminal` is, so the first frame drawn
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
    let mut event_rx = event_rx.unwrap_or_else(EventReader::spawn);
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
    asking.complete(&mut render_state.header);
    let mut tape_screen = build_tape_if_active(
        &mut app,
        &render_state,
        &watch_plan.tree,
        &model,
        last_state.as_ref(),
        &now_str,
    );
    let mut store_screen = build_store_screen_if_active(
        &mut app,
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
            watch_plan.tell(&mut app);
            model.note_new_state();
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
                        .find(|state| is_ended_state_of_run(state, current_run_id.as_deref()));
                    model.backfill_from_final_state(ended_state, &watch_plan.tree);
                    history.write(
                        model.run_start_engine(),
                        ended_state,
                        &model,
                        &watch_plan.tree,
                    );
                    // The finished screen and the run-end line are
                    // this run's too, for the same reason.
                    if let Some(state) = out_state
                        .filter(|state| is_ended_state_of_run(state, current_run_id.as_deref()))
                        .or(last_live)
                    {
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
        let is_going = !ended || render_state.header.status.is_going();
        if is_going && last_rebuild.elapsed() >= RENDER_REBUILD_INTERVAL {
            needs_rebuild = true;
            needs_draw = true;
        }

        if needs_rebuild {
            // The width decides which screen there is a model to build
            // for.
            if let Ok(size) = terminal.size() {
                app.fit_screen_to(size.width);
            }
            let run_id = unended_run_id(last_state.as_ref(), &model);
            let process = if !ended {
                ProcessState::Running
            } else if asking.is_paused(run_id.as_deref()) {
                ProcessState::Paused
            } else {
                // DESIGN.md §2.1 rule 7: `osi watch` owns no process
                // of its own, so `run_end`'s own `ok` stands in for a
                // real exit code of 1.
                ProcessState::Exited {
                    interrupted: false,
                    likely_failed: model.run_end_ok() == Some(false),
                    has_failure_reason: failure_reason_fallback(&run_dir, &model).is_some(),
                    exited_at: None,
                }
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
            asking.complete(&mut render_state.header);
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
            follow_the_run(&mut app, &render_state);
            app.reconcile_folding(&render_state.rows);
            app.flow_rows = render_state.unfolded_rows.clone();
            app.tape_select_run_end_once(
                render_state.header.status.is_going(),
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
                &mut app,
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
        // `EventReader::spawn`'s own doc comment for why a pre-check
        // between crossterm calls, on this same thread, can't work.
        // `stdin_hung_up()` is still checked every tick regardless of
        // whether the reader thread answered this time.
        let mut terminal_gone = stdin_hung_up();
        if !terminal_gone {
            match event_rx.next(KEY_POLL_INTERVAL, answering.is_open()) {
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => terminal_gone = true,
                Ok(Err(_)) => terminal_gone = true,
                Ok(Ok(ev)) if answering.takes(&ev) => {
                    answering.take(ev, &mut terminal, &mut event_rx, &mut signals);
                    needs_draw = true;
                }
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
                        match app.handle_key(
                            key,
                            &visible,
                            &state_visible,
                            false,
                            has_prompt_sent,
                            store_screen.as_ref(),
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
                            // attached from the Runs screen
                            // returns there -- the same voluntary
                            // detach `q` already is, just leaving
                            // this loop for the Runs loop to pick
                            // back up instead of for the process to
                            // exit.
                            keys::Action::BackToRuns => {
                                detached_while_live = !ended;
                                back_to_runs = true;
                                break 'tui;
                            }
                            keys::Action::Copy(reference) => {
                                if terminal.copy(&reference).is_ok() {
                                    app.say_copied(reference);
                                }
                            }
                            keys::Action::Answer => {
                                let run_id = render_state.header.run_id.as_deref();
                                answering.open(run_id, CtrlC::LeavesOsi);
                            }
                            keys::Action::CycleTheme => {
                                // See `run_tui`'s own
                                // comment above.
                                let previously_applied = resolved_theme.theme.name;
                                theme_name = theme_name.next();
                                resolved_theme = theme::resolve(theme_name.name, color_mode);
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
                            &mut app,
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

        let looked = answering.look(&mut event_rx, |_| last_state.as_ref());
        needs_draw |= looked.needs_draw;
        if let Some(said) = looked.said {
            app.say(said);
        }
        if let Some(run) = answering.goes_on() {
            match going_on::start(&run) {
                Ok(run) => {
                    goes_on = Some(run);
                    break 'tui;
                }
                Err(why) => app.say(format!("the run didn't start: {why}")),
            }
            needs_draw = true;
        }
        if show_warnings(&mut app, history.take_warnings()) {
            needs_draw = true;
        }
        let draw_is_due = needs_draw && last_draw.elapsed() >= REDRAW_INTERVAL;
        if draw_is_due
            && terminal
                .size()
                .is_ok_and(|size| app.fit_screen_to(size.width))
        {
            // The terminal crossed 80 columns, which swapped the
            // screen. `needs_draw` stays set, so the next frame is
            // drawn once the rebuild above has built that screen's
            // model, on a finished run too.
            needs_rebuild = true;
        } else if draw_is_due {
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
            if called.has_new_of(&render_state.header) {
                let _ = terminal.ring();
            }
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
                let is_paused = render_state.header.waits.paused_now_s.is_some();
                answering.draw(f, Some(is_paused), ctx.theme);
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
    answering.leave();
    if goes_on.is_some() {
        event_rx.rest();
    }
    if lost_terminal {
        std::mem::forget(terminal);
    } else {
        drop(terminal);
    }
    drop(_guard);
    if manage_terminal {
        flush_history_notices(history);
    }
    if let Some(run) = goes_on {
        registry.remove();
        return WatchOutcome::GoesOn(Box::new(run), event_rx, theme_name);
    }

    // Issue #698: `manage_terminal` false means Runs' own
    // alternate screen is still up at this point (its `TerminalGuard`
    // is `run_runs`'s own, not this function's) -- `finish_watch`'s
    // own summary and `exit {code}` line are buffered here instead of
    // written straight to stdout, so they never land, broken across
    // lines by raw mode's own disabled carriage return, over whatever
    // Runs or the next attach draws. A `back_to_runs` return
    // discards the buffer (Runs redraws the whole screen anyway);
    // `run_runs`'s own tail prints it, once its `TerminalGuard` has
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
            current_run_id.as_deref(),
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
            current_run_id.as_deref(),
            local_signal,
            detached_while_live,
            history,
        );
        // The screen Runs shares is still up here too, so nothing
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
    // Issue #698: a run attached from the Runs screen hands the
    // event-reader thread back rather than ending the process, so
    // the Runs loop can pick it back up -- a plain `osi watch`
    // (`opened_from_runs` false, `back_to_runs` therefore never
    // set) still ends the process explicitly here, same as `run_tui`'s
    // own matching tail.
    if back_to_runs {
        return WatchOutcome::BackToRuns(event_rx, theme_name);
    }
    if !manage_terminal {
        // `run_runs` owns the real `TerminalGuard` and the
        // process's own exit either way (its own tail) --
        // this attach never owned either.
        return WatchOutcome::Exited(ExitCode::from(code), pending_output);
    }
    std::process::exit(i32::from(code));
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

/// Attaches to a run chosen on Runs the way
/// `osi watch <run_dir>` would: read-only, `c` inert, `esc` comes back.
fn attach_discovered_run(
    run: &oscilloscope_core::discovery::DiscoveredRun,
    no_animation: bool,
    theme_name: theme::ThemeChoice,
    no_history: bool,
    event_rx: EventReader,
    starting_screen: oscilloscope_core::screens::Screen,
    answering: &mut Answering,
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
            run_dir: run_dir.clone(),
            working_dir: None,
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
        Some(event_rx),
        true,
        // Runs owns the `TerminalGuard` for the whole session.
        false,
        starting_screen,
        answering,
    )
}

/// Opens a run of the history: its record names no live state or config
/// to attach with, only the run directory.
fn attach_earlier_run(
    run: &oscilloscope_core::runs::EarlierRun,
    no_animation: bool,
    theme_name: theme::ThemeChoice,
    no_history: bool,
    event_rx: EventReader,
    answering: &mut Answering,
) -> WatchOutcome {
    let Some(run_dir) = run.run_dir.as_ref().map(PathBuf::from) else {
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
            run_dir: run_dir.clone(),
            working_dir: None,
        }),
        &live_state_path,
        &run_dir,
    );
    run_tui_watch(
        run_dir,
        live_state_path,
        watch_plan,
        run.document.clone(),
        no_animation,
        theme_name,
        &history,
        &mut registry,
        Some(event_rx),
        true,
        false,
        oscilloscope_core::screens::Screen::Flow,
        answering,
    )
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
    run_id: Option<&str>,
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
    let out_path = run_dir.join("state.json");
    let is_ended = |state: &serde_json::Value| is_ended_state_of_run(state, run_id);
    if local_signal.is_none()
        && model.run_ended_by_events()
        && !last_state.as_ref().is_some_and(is_ended)
    {
        if let Some(pid) = model.run_start_pid() {
            wait_for_final_state(&out_path, run_id, pid);
        }
    }
    let (lines, out_state, last_live) =
        drain_until_ended(&out_path, live_poller, events_tailer, differ, model, plan);
    for line in lines {
        print_line(out, clock, line.ts.as_deref(), &line.text);
    }
    let final_state = out_state
        .filter(is_ended)
        .or_else(|| last_live.filter(is_ended))
        .or_else(|| last_state.clone().filter(is_ended));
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
    } else if args.get(1).map(String::as_str) == Some("themes") {
        let themes_args = std::iter::once("osi themes".to_string()).chain(args.into_iter().skip(2));
        match ThemesArgs::try_parse_from(themes_args) {
            Ok(args) => list_themes(&args),
            Err(err) => report_clap_error(err),
        }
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
        app.screen = oscilloscope_core::screens::Screen::Tape;
        app.filter = Some("notify".to_string());
        apply_tape_filter_jump(&mut app, Some(&screen));
        assert_eq!(app.selected_path.as_deref(), Some("prime.wrapup.notify"));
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

    /// The live state's own run id changing is enough on its own,
    /// with no `run_start` in this tick's events at all.
    #[test]
    fn resolve_run_switch_switches_on_the_live_states_own_run_id_alone() {
        let mut current_run_id = Some("run-a".to_string());
        let mut last_run_start_id = Some("run-a".to_string());
        let mut superseded_run_ids = HashSet::new();
        let state = serde_json::json!({"runtime": {"last_run": {"run_id": "run-b"}}});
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
        let state = serde_json::json!({"runtime": {"last_run": {"run_id": "run-b"}}});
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
            Some(&serde_json::json!({"runtime": {"last_run": {"run_id": "run-b"}}})),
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
    /// id already in it, before truncating the events file --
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
        let state = serde_json::json!({"runtime": {"last_run": {"run_id": "run-b"}}});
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
            Some(&serde_json::json!({"runtime": {"last_run": {"run_id": "run-b"}}})),
            &mut current_run_id,
            &mut last_run_start_id,
            &mut superseded_run_ids,
        );
        assert!(switched, "a's own state yields to b's");
        assert_eq!(current_run_id.as_deref(), Some("run-b"));

        let (switched_back, _kept, state_is_superseded) = resolve_run_switch(
            false,
            Vec::new(),
            Some(&serde_json::json!({"runtime": {"last_run": {"run_id": "run-a"}}})),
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
            Some(&serde_json::json!({"runtime": {"last_run": {"run_id": "run-b"}}})),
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

    /// The state of a run that goes on in an earlier one has the
    /// `_run_id` of that one. In the same directory it is a new run all
    /// the same, also after the watch has left the earlier one.
    #[test]
    fn resolve_run_switch_takes_a_run_that_goes_on_in_an_earlier_one_for_a_new_one() {
        let mut current_run_id = Some("run-b".to_string());
        let mut last_run_start_id = Some("run-b".to_string());
        let mut superseded_run_ids = HashSet::from(["run-a".to_string()]);
        let state = serde_json::json!({
            "_run_id": "run-a",
            "runtime": {"last_run": {"run_id": "run-c"}},
        });
        let (switched, _, state_is_superseded) = resolve_run_switch(
            false,
            Vec::new(),
            Some(&state),
            &mut current_run_id,
            &mut last_run_start_id,
            &mut superseded_run_ids,
        );
        assert!(switched);
        assert!(!state_is_superseded);
        assert_eq!(current_run_id.as_deref(), Some("run-c"));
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
            run_dir: dir.path().to_path_buf(),
            working_dir: None,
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

    const NEW_STEPS: &str = "effects:\n  - {name: source, type: tool, provider: shell, params: {command: echo}}\n  - {name: whole, type: tool, provider: shell, params: {command: echo}}\n";
    const OLD_STEPS: &str =
        "effects:\n  - {name: extracted, type: tool, provider: shell, params: {command: echo}}\n";
    const CHANGED: &str = "plan.yml has changed since this run began";

    /// A state of a run of `plan.yml` with this text.
    fn state_of_a_run_of(text: &str) -> serde_json::Value {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("plan.yml");
        std::fs::write(&file, text).unwrap();
        let program = oscilloscope_core::plan::compile(&file, None, &Default::default()).unwrap();
        let hash = program.document.and_then(|document| document.digest);
        serde_json::json!({
            "runtime": {"last_run": {
                "run_id": "run-a", "document_hash": hash, "orchestration_path": "plan.yml",
            }},
            "input": {},
            "prime": {},
        })
    }

    /// Issue #1225: each two seconds, not at every tick.
    #[test]
    fn a_document_that_changes_while_osi_watches_is_news_once_and_the_plan_stays() {
        let (dir, source) = watched_dir(OLD_STEPS);
        let file = dir.path().join("plan.yml");
        let state = state_of_a_run_of(OLD_STEPS);
        let live = dir.path().join("state.live.json");
        std::fs::write(&live, state.to_string()).unwrap();
        let mut plan = WatchPlan::start(Some(source), &live, dir.path());
        assert!(plan.tree.match_path("prime.extracted").is_some());
        assert_eq!((&plan.notice, &plan.news), (&None, &None));

        std::fs::write(&file, NEW_STEPS).unwrap();
        let later = |plan: &mut WatchPlan| plan.looked_at -= DOCUMENT_INTERVAL;
        plan.looked_at = Instant::now();
        assert!(!plan.settle(Some(&state)), "it isn't time to look yet");
        later(&mut plan);
        assert!(plan.settle(Some(&state)));
        assert!(plan.tree.match_path("prime.extracted").is_some());
        assert_eq!(plan.tree.change_notice().as_deref(), Some(CHANGED));
        let mut app = App::new(true);
        plan.tell(&mut app);
        let said = Some(keys::Notice::Warning(CHANGED));
        assert_eq!(app.status_notice(false), said);
        assert_eq!(app.status_notice(true), None, "a question comes first");
        let minute = Duration::from_secs(60);
        app.run_asks = true;
        app.advance_warnings(Instant::now() + minute);
        app.run_asks = false;
        assert_eq!(app.status_notice(false), said, "it waits for the answer");
        app.advance_warnings(Instant::now() + 3 * minute);
        assert_eq!(app.status_notice(false), None);
        later(&mut plan);
        assert!(!plan.settle(Some(&state)), "said once");

        // The next run in the same folder is of the new text.
        plan.tell(&mut app);
        app.say_news_of_the_document(CHANGED.to_string());
        app.reset_for_new_run();
        assert_eq!(app.status_notice(false), None);
    }

    #[test]
    fn a_run_of_a_changed_document_has_no_plan_and_says_so_until_the_text_is_back() {
        let (dir, source) = watched_dir(NEW_STEPS);
        let state = state_of_a_run_of(OLD_STEPS);
        // The record of a run that has ended.
        std::fs::write(dir.path().join("state.json"), state.to_string()).unwrap();
        let live = dir.path().join("state.live.json");
        let mut plan = WatchPlan::start(Some(source), &live, dir.path());
        assert!(!plan.tree.has_plan());
        assert_eq!(plan.notice.as_deref(), Some(CHANGED));
        let mut app = App::new(true);
        plan.tell(&mut app);
        app.advance_warnings(Instant::now() + Duration::from_secs(60));
        let said = app.status_notice(false);
        assert_eq!(said, Some(keys::Notice::Warning(CHANGED)), "it stays");

        std::fs::write(dir.path().join("plan.yml"), OLD_STEPS).unwrap();
        plan.looked_at -= DOCUMENT_INTERVAL;
        assert!(plan.settle(Some(&state)));
        assert!(plan.tree.match_path("prime.extracted").is_some());
        assert_eq!((&plan.notice, &plan.news), (&None, &None));
    }

    /// `plan.yml` uses `part.yml`, which uses `inner.yml`, and then `later.yml`.
    /// The state is of the time when the first two have begun.
    fn a_use_in_a_use() -> (tempfile::TempDir, WatchPlanSource, serde_json::Value) {
        let uses = |name: &str| format!("  - {{name: {name}, type: use, path: {name}.yml}}\n");
        let release = format!("effects:\n{}{}", uses("part"), uses("later"));
        let (dir, source) = watched_dir(&release);
        std::fs::write(
            dir.path().join("part.yml"),
            format!("effects:\n{}", uses("inner")),
        )
        .unwrap();
        for name in ["inner.yml", "later.yml"] {
            std::fs::write(dir.path().join(name), OLD_STEPS).unwrap();
        }
        let mut part = used(dir.path(), "part.yml");
        part["inner"] = used(dir.path(), "inner.yml");
        let hash = hash_of(&dir.path().join("plan.yml"));
        let state = serde_json::json!({
            "runtime": {"last_run": {"run_id": "run-a", "document_hash": hash}},
            "input": {},
            "prime": {"part": part},
        });
        (dir, source, state)
    }

    fn hash_of(file: &Path) -> Option<String> {
        let program = oscilloscope_core::plan::compile(file, None, &Default::default()).unwrap();
        program.document.and_then(|document| document.digest)
    }

    /// The node of a `use` step of *name*, as it is now.
    fn used(dir: &Path, name: &str) -> serde_json::Value {
        let hash = hash_of(&dir.join(name));
        serde_json::json!({"meta": {"orchestration": name, "orchestration_sha256": hash}})
    }

    const INNER_CHANGED: &str = "inner.yml has changed since this run began";

    #[test]
    fn a_plan_that_compiles_again_keeps_out_what_changed_in_a_use_that_has_ended() {
        let (dir, source, mut state) = a_use_in_a_use();
        std::fs::write(dir.path().join("inner.yml"), NEW_STEPS).unwrap();
        let live = dir.path().join("state.live.json");
        std::fs::write(&live, state.to_string()).unwrap();
        let mut plan = WatchPlan::start(Some(source), &live, dir.path());
        assert_eq!(plan.notice.as_deref(), Some(INNER_CHANGED));

        // `part` ends, and `later` begins with another text than the plan's.
        std::fs::write(dir.path().join("later.yml"), NEW_STEPS).unwrap();
        state["prime"]["part"] = used(dir.path(), "part.yml");
        state["prime"]["later"] = used(dir.path(), "later.yml");
        assert!(plan.settle(Some(&state)));
        assert!(plan.tree.match_path("prime.later.whole").is_some());
        assert!(plan.tree.match_path("prime.part.inner.whole").is_none());
        assert_eq!(plan.notice.as_deref(), Some(INNER_CHANGED));
    }

    /// The step in it began and ended between two looks at the documents.
    #[test]
    fn every_state_counts_for_what_a_use_in_a_use_ran() {
        let (dir, source, mut state) = a_use_in_a_use();
        let part = state["prime"]["part"].take();
        let live = dir.path().join("state.live.json");
        std::fs::write(&live, state.to_string()).unwrap();
        let mut plan = WatchPlan::start(Some(source), &live, dir.path());
        plan.looked_at = Instant::now();
        state["prime"]["part"] = part;
        assert!(!plan.settle(Some(&state)));
        state["prime"]["part"] = used(dir.path(), "part.yml");
        std::fs::write(dir.path().join("inner.yml"), NEW_STEPS).unwrap();
        plan.looked_at -= DOCUMENT_INTERVAL;
        assert!(plan.settle(Some(&state)));
        assert_eq!(plan.news.as_deref(), Some(INNER_CHANGED));
        assert!(plan.tree.match_path("prime.part.inner.extracted").is_some());
    }

    /// The document is written after osi has read it, and before the engine does.
    #[test]
    fn a_started_runs_plan_follows_the_text_that_the_engine_read() {
        let (dir, mut source) = watched_dir(OLD_STEPS);
        source.discovered_document = source.plan_arg.take();
        let mut plan = WatchPlan::of_a_new_run(source, Ok(Default::default()));
        assert!(plan.tree.match_path("prime.extracted").is_some());
        assert!(!plan.settle(None));
        assert!(!plan.settle(Some(&state_of_a_run_of(OLD_STEPS))));

        std::fs::write(dir.path().join("plan.yml"), NEW_STEPS).unwrap();
        assert!(plan.settle(Some(&state_of_a_run_of(NEW_STEPS))));
        assert!(plan.tree.match_path("prime.whole").is_some());
        assert!(plan.tree.match_path("prime.extracted").is_none());
        assert_eq!((&plan.notice, &plan.news), (&None, &None));
    }

    #[test]
    fn a_runs_folder_keeps_its_document_and_never_loses_a_file_to_it() {
        let dir = tempfile::tempdir().unwrap();
        let release = dir.path().join("release.yml");
        std::fs::write(&release, OLD_STEPS).unwrap();
        let run_dir = dir.path().join("run");
        std::fs::create_dir(&run_dir).unwrap();
        keep_document(&release, &run_dir);
        let copy = run_dir.join("document.yml");
        assert_eq!(std::fs::read_to_string(&copy).unwrap(), OLD_STEPS);
        let mode = std::fs::metadata(&copy).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);

        std::fs::write(&copy, "the user's own").unwrap();
        keep_document(&release, &run_dir);
        assert_eq!(std::fs::read_to_string(&copy).unwrap(), "the user's own");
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
        std::fs::write(
            &live,
            r#"{"runtime": {"last_run": {"run_id": "run-a"}}, "input": {}, "prime": {}}"#,
        )
        .unwrap();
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
        std::fs::write(
            &live,
            r#"{"runtime": {"last_run": {"run_id": "run-a"}}, "input": {}, "prime": {}}"#,
        )
        .unwrap();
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
            r#"{"runtime": {"last_run": {"run_id": "run-b"}}, "input": {"name": "World"}, "prime": {}}"#,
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
            r#"{"runtime": {"last_run": {"run_id": "run-a"}}, "input": {"name": "World"}, "prime": {}}"#,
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
        std::fs::write(
            &live,
            r#"{"runtime": {"last_run": {"run_id": "run-a"}}, "input": {}, "prime": {}}"#,
        )
        .unwrap();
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
            r#"{"runtime": {"last_run": {"run_id": "run-b"}}, "input": {"name": "World"}, "prime": {}}"#,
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
            r#"{"runtime": {"last_run": {"run_id": "run-a"}}, "input": {}, "prime": {}}"#,
        )
        .unwrap();
        let mut plan = WatchPlan::start(Some(source), &live, dir.path());
        assert!(plan.notice.is_some(), "compiled from run-a's own record");

        std::fs::write(
            &live,
            r#"{"runtime": {"last_run": {"run_id": "run-b"}}, "input": {"name": "World"}, "prime": {}}"#,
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
        // once it leaves `flat`) -- they must be gone, not merely
        // zeroed, the moment the switch to run B lands.
        model.observe(
            &serde_json::json!({"prime": {"value": null, "meta": {"completed_at": null},
                "x": {"value": "done", "meta": {
                    "created_at": "t", "completed_at": "t2",
                    "tokens_sent": 5, "tokens_received": 7
                }}
            }}),
            &plan.tree,
            ProcessState::Running,
        );
        assert_eq!(model.last_seen_tokens("prime.x"), Some((5, 7)));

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
                "runtime": {"last_run": {"run_id": "run-a", "orchestration_path": document}},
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
        std::fs::write(
            &live_state_path,
            br#"{"runtime": {"last_run": {"run_id": "run-a"}}}"#,
        )
        .unwrap();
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
            br#"{"runtime": {"last_run": {"run_id": "run-a"}}, "prime": {"only_in_a": {"value": 1, "meta": {"created_at": "2026-01-01T00:00:00+00:00", "completed_at": "2026-01-01T00:00:01+00:00"}}}}"#,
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
    /// new run's id already in it, before truncating the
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
        std::fs::write(&tmp, br#"{"runtime": {"last_run": {"run_id": "run-b"}}}"#).unwrap();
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
        assert!(switched, "the live state's own run id changing switches");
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

    /// A run on the Signal: each state osi reads, each key and what is
    /// then drawn, as in `run_tui`'s loop.
    struct SignalRun {
        app: App,
        model: RunModel,
        state: serde_json::Value,
    }

    impl SignalRun {
        const NOW: &'static str = "2026-01-01T00:00:09Z";

        /// The prompt `build` runs in its pass `index`.
        fn start_pass(&mut self, index: u64) {
            self.state["prime"]["build"][format!("iter_{index}")] = serde_json::json!({
                "value": null, "meta": {"created_at": "2026-01-01T00:00:02Z"},
                "ask": {"value": null, "meta": {"created_at": "2026-01-01T00:00:02Z",
                    "adapter": "openai", "prompt_sent": "Which files?"}},
            });
        }

        fn new() -> Self {
            let mut app = App::new(false);
            app.screen = oscilloscope_core::screens::Screen::Signal;
            let state = serde_json::json!({
                "prime": {"value": null, "meta": {"created_at": "2026-01-01T00:00:00Z"},
                    "build": {"value": null, "meta": {"created_at": "2026-01-01T00:00:01Z",
                        "progress": {"done": 0, "total": 3}}}}
            });
            let model = RunModel::new();
            let mut run = SignalRun { app, model, state };
            run.start_pass(0);
            run
        }

        fn screen(&mut self) -> String {
            let plan = PlanTree::empty();
            let rendered = oscilloscope_core::render::build_folded(
                "do-thing.yml",
                "cof",
                &plan,
                &mut self.model,
                Some(&self.state),
                ProcessState::Running,
                9.0,
                Self::NOW,
                &[],
                true,
                &Default::default(),
            );
            self.app.reconcile_folding(&rendered.rows);
            self.app.flow_rows = rendered.unfolded_rows.clone();
            let screen = build_signal_screen_if_active(
                &mut self.app,
                &rendered,
                &plan,
                &self.model,
                Some(&self.state),
                Self::NOW,
            );
            let ctx = tui::DrawCtx {
                theme: &theme::Theme::for_name(theme::ThemeName::CatppuccinMocha),
                theme_banner: None,
                zone: &LocalZone,
                no_animation: true,
            };
            let backend = ratatui::backend::TestBackend::new(120, 30);
            let mut terminal = ratatui::Terminal::new(backend).unwrap();
            let (app, state) = (&mut self.app, Some(&self.state));
            let screen = screen.as_ref();
            terminal
                .draw(|f| {
                    tui::draw(
                        f,
                        &rendered,
                        None,
                        &[],
                        app,
                        state,
                        &ctx,
                        0,
                        Self::NOW,
                        None,
                        None,
                        None,
                        screen,
                        None,
                    )
                })
                .unwrap();
            let cells = terminal.backend().buffer().content().iter();
            cells.map(|cell| cell.symbol()).collect()
        }

        fn press(&mut self, code: crossterm::event::KeyCode) -> String {
            let key = crossterm::event::KeyEvent::from(code);
            self.app.handle_key(key, &[], &[], true, false, None);
            self.screen()
        }
    }

    const LEDGER_HEAD: &str = "CALLS";

    #[test]
    fn the_signals_open_step_stays_when_another_call_starts_under_its_row() {
        let mut run = SignalRun::new();
        assert!(run.screen().contains(LEDGER_HEAD));
        let opened = run.press(crossterm::event::KeyCode::Enter);
        assert!(opened.contains("ask · Selected"), "{opened}");
        assert!(!opened.contains(LEDGER_HEAD));
        run.start_pass(1);
        let later = run.screen();
        assert!(later.contains("ask · Selected"), "{later}");
        assert_eq!(
            run.app.selected_path.as_deref(),
            Some("prime.build.iter_0.ask")
        );
    }

    #[test]
    fn enter_opens_the_signals_step_and_closes_it() {
        let mut run = SignalRun::new();
        run.screen();
        assert!(
            !run.press(crossterm::event::KeyCode::Enter)
                .contains(LEDGER_HEAD)
        );
        assert!(
            run.press(crossterm::event::KeyCode::Enter)
                .contains(LEDGER_HEAD)
        );
        assert!(
            !run.press(crossterm::event::KeyCode::Enter)
                .contains(LEDGER_HEAD)
        );
        assert!(
            run.press(crossterm::event::KeyCode::Esc)
                .contains(LEDGER_HEAD)
        );
    }

    /// `[` and `]` go to every step that has started, whether or not it
    /// is a row's only call.
    #[test]
    fn the_signals_open_step_moves_to_a_loop_and_to_a_loops_call() {
        let mut run = SignalRun::new();
        run.screen();
        run.press(crossterm::event::KeyCode::Enter);
        run.start_pass(1);
        run.screen();
        for (code, path, title) in [
            (']', "prime.build.iter_1.ask", "ask · Selected"),
            ('[', "prime.build", "build · Selected"),
        ] {
            let mut at_path = false;
            for _ in 0..5 {
                let screen = run.press(crossterm::event::KeyCode::Char(code));
                assert!(!screen.contains(LEDGER_HEAD), "{screen}");
                at_path = run.app.selected_path.as_deref() == Some(path);
                if at_path {
                    assert!(screen.contains(title), "{screen}");
                    break;
                }
            }
            assert!(at_path, "`{code}` gets to {path}");
        }
    }

    /// The keys must not stay with a step that isn't drawn.
    #[test]
    fn the_signals_open_step_closes_when_its_step_is_gone() {
        let mut run = SignalRun::new();
        run.screen();
        run.press(crossterm::event::KeyCode::Enter);
        run.app.selected_path = Some("prime.elsewhere".to_string());
        assert!(run.screen().contains(LEDGER_HEAD));
        assert!(!run.app.tape_fullscreen_step);
    }

    fn agent_running_state_for_transcript_path_test() -> serde_json::Value {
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
        let source = oscilloscope_core::spending::SpendingSource {
            rows: &rendered.unfolded_rows,
            flat: &flat,
            plan: &plan,
            header: &rendered.header,
            state: Some(&state),
            model: &model,
            now: "2026-01-01T00:00:01Z",
        };
        let mut signal_screen = oscilloscope_core::spending_screen::SpendingScreen::build(
            &source,
            &rendered.rows,
            Some("prime.fix"),
        );
        signal_screen.show_step(&source, "prime.fix");
        let store_screen = oscilloscope_core::data_store::build_data_store(
            &rendered.unfolded_rows,
            &rendered.header,
            &flat,
            &plan,
            &model,
            Some(&state),
            "2026-01-01T00:00:01Z",
            &Default::default(),
            oscilloscope_core::data_store::StoreView {
                selected: Some("prime.fix"),
                ..Default::default()
            },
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

        // Its end is found once the file is longer than what is read of
        // it, and kept while the later run writes on.
        app.tape_fullscreen_step = false;
        let mut cache = TranscriptTailCache::default();
        for _ in 0..2 {
            let more = format!("{later}\n").repeat(1500);
            let mut file = std::fs::OpenOptions::new()
                .append(true)
                .open(&transcript)
                .unwrap();
            file.write_all(more.as_bytes()).unwrap();
            let view =
                tail_focused_transcript(&app, tape.as_ref(), None, None, None, &mut cache).unwrap();
            assert_eq!(view.last_reply.as_deref(), Some("Done."));
            assert_eq!(cache.found_end, Some(format!("{own}\n").len() as u64));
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
        app.screen = oscilloscope_core::screens::Screen::Tape;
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
            None,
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
        assert_eq!(parsed.theme.as_deref(), Some("dracula"));

        let err = resolve_theme_choice(Some("bogus"), None, Loaded::default())
            .expect_err("an unknown theme name is a usage error");
        assert!(err.contains("dracula"), "{err}");
    }

    #[test]
    fn resolve_theme_choice_prefers_the_cli_flag_over_osi_theme() {
        // `resolve_theme_choice` takes its own
        // `OSI_THEME` reading as a plain argument now, so this test
        // never touches the process environment at all.
        let choose = |cli, env| resolve_theme_choice(cli, env, Loaded::default()).map(|c| c.name);
        assert_eq!(
            choose(Some("dracula"), Some("nord")),
            Ok(theme::ThemeName::Dracula)
        );
        assert_eq!(choose(None, Some("nord")), Ok(theme::ThemeName::Nord));
        assert_eq!(choose(None, None), Ok(theme::ThemeName::Terminal));
        assert_eq!(choose(None, Some("")), Ok(theme::ThemeName::Terminal));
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
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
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
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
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

    /// The final state both engines write of a run named *run_id* that
    /// ended with *error*.
    fn final_state_of(run_id: &str, error: Option<&str>) -> String {
        let error =
            error.map(|message| serde_json::json!({"type": "ToolError", "message": message}));
        serde_json::json!({
            "_run_id": run_id,
            "prime": {"meta": {"created_at": "2026-01-01T01:00:00Z", "error": error}},
            "runtime": {"last_run": {
                "run_id": run_id,
                "started_at": "2026-01-01T01:00:00Z",
                "completed_at": "2026-01-01T01:01:00Z",
                "document_hash": "h1",
            }},
        })
        .to_string()
    }

    /// [`finish_watch_in`] for the run `run-2` of *run_dir*, which has
    /// written its `run_end`, with this process as its engine.
    fn finish_watch_of_run_2(run_dir: &Path) -> (u8, String, Vec<String>) {
        let pid = std::process::id();
        std::fs::write(
            run_dir.join("events.jsonl"),
            format!(
                "{{\"v\":1,\"seq\":0,\"ts\":\"t\",\"ev\":\"run_start\",\"run_id\":\"run-2\",\"pid\":{pid}}}\n\
                 {{\"v\":1,\"seq\":1,\"ts\":\"t\",\"ev\":\"run_end\",\"ok\":true,\"error\":null,\"signal\":null}}\n"
            ),
        )
        .unwrap();
        finish_watch_in(run_dir, Some("run-2"), None)
    }

    /// `finish_watch` in *run_dir* for a watch that has read the run id
    /// *run_id*: the exit code, what it printed, and the run ids then in
    /// the history.
    fn finish_watch_in(
        run_dir: &Path,
        run_id: Option<&str>,
        local_signal: Option<ForwardSignal>,
    ) -> (u8, String, Vec<String>) {
        let home = tempfile::tempdir().unwrap();
        let history_dir = home.path().join("history");
        let history = history_io::HistoryHandle::for_watch(
            Some(history_dir.clone()),
            Some(PathBuf::from("/tmp/does-not-need-to-exist.yml")),
            None,
            None,
        );
        let mut out: Vec<u8> = Vec::new();
        let code = finish_watch(
            &mut out,
            &mut Clock::new(),
            &mut LiveStatePoller::new(run_dir.join("state.live.json")),
            &mut EventsTailer::new(run_dir.join("events.jsonl")),
            &mut Differ::new(),
            &mut RunModel::new(),
            &PlanTree::empty(),
            run_dir,
            &mut None,
            run_id,
            local_signal,
            false,
            &history,
        );
        assert_eq!(history.finish_writing(), Vec::<String>::new());
        let run_ids = oscilloscope_core::history::read_all_records(&history_dir)
            .into_iter()
            .map(|record| record.run_id)
            .collect();
        (code, String::from_utf8(out).unwrap(), run_ids)
    }

    /// Issue #970: an engine writes `--out` after the final live state
    /// and `run_end`, so a watch that has seen the run end can find no
    /// `state.json`, half of one, or an earlier run's, here a failed one:
    /// the exit code is the followed run's too.
    #[test]
    fn finish_watch_records_the_run_from_its_live_state_before_out_is_written() {
        let whole = final_state_of("run-2", None);
        for state_json in [
            None,
            Some(whole[..whole.len() / 2].to_string()),
            Some(final_state_of("run-1", Some("boom"))),
        ] {
            let dir = tempfile::tempdir().unwrap();
            std::fs::write(dir.path().join("state.live.json"), &whole).unwrap();
            if let Some(text) = &state_json {
                std::fs::write(dir.path().join("state.json"), text).unwrap();
            }
            let (code, out, run_ids) = finish_watch_of_run_2(dir.path());
            assert_eq!(run_ids, ["run-2"], "state.json: {state_json:?}");
            assert!(out.ends_with("  ok\n"), "{state_json:?}: {out}");
            assert_eq!(code, 0, "state.json: {state_json:?}");
        }
    }

    /// Issue #970: with no `--live-state`, `--out` is the only final
    /// state there is, and its engine still has it to write.
    #[test]
    fn finish_watch_waits_for_out_when_the_run_has_no_live_state() {
        let dir = tempfile::tempdir().unwrap();
        let state_json = dir.path().join("state.json");
        std::fs::write(&state_json, final_state_of("run-1", None)).unwrap();
        let engine = std::thread::spawn(move || {
            std::thread::sleep(POLL_INTERVAL * 2);
            std::fs::write(&state_json, final_state_of("run-2", None)).unwrap();
        });
        let (code, out, run_ids) = finish_watch_of_run_2(dir.path());
        engine.join().unwrap();
        assert_eq!(run_ids, ["run-2"]);
        assert!(out.ends_with("  ok\n"), "{out}");
        assert_eq!(code, 0);
    }

    /// Issue #970: Ctrl-C on a watch that has read no run id, where an
    /// earlier run left its `state.json`: that run isn't the watched one.
    #[test]
    fn finish_watch_with_no_run_id_leaves_an_earlier_runs_state_json_alone() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("state.json"), final_state_of("run-1", None)).unwrap();
        let (code, out, run_ids) = finish_watch_in(dir.path(), None, Some(ForwardSignal::Int));
        assert_eq!(run_ids, Vec::<String>::new());
        assert!(!out.ends_with("  ok\n"), "{out}");
        assert_eq!(code, 130);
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
            profile: None,
            state: None,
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
            profile: None,
            state: None,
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
            profile: None,
            state: None,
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
        let last_state = Some(serde_json::json!({"runtime": {"last_run": {"run_id": "run-a"}}}));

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
            run_command: false,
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
            run_command: false,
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
            run_command: true,
            missing: false,
            timed_out: false,
        };
        assert_eq!(engine_capability_notice(&fully_capable, "cof"), None);

        let missing = EngineCaps {
            events: false,
            live_state: false,
            label: false,
            run_command: false,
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
    fn the_engines_own_options_for_a_config_a_profile_and_a_state_parse() {
        let given = [
            "do.yml",
            "--config",
            "c.json",
            "--profile",
            "large",
            "--state",
            "in.json",
        ];
        let parsed = RunArgs::try_parse_from(args(&given)).expect("they should parse");
        assert_eq!(parsed.config_option.as_deref(), Some("c.json"));
        assert_eq!(parsed.profile.as_deref(), Some("large"));
        assert_eq!(parsed.state, Some(PathBuf::from("in.json")));
        RunArgs::try_parse_from(args(&["do.yml", "c.json", "--config", "d.json"]))
            .expect_err("two configs");
    }

    #[test]
    fn label_capability_notice_only_fires_with_a_label_against_an_engine_with_no_label_support() {
        let no_label = EngineCaps {
            events: true,
            live_state: true,
            label: false,
            run_command: false,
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
            run_command: true,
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
            profile: None,
            state: None,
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

    /// A document, a model or the engine wrote it, and the plain
    /// stream can go to a terminal.
    #[test]
    fn a_printed_line_only_shows() {
        let mut buf: Vec<u8> = Vec::new();
        let mut clock = Clock::new();
        let text = "\u{1b}]52;c;aGk=\u{7} \u{1b}c\u{1b}[2J\u{9b}31m\u{202e}";
        print_line(&mut buf, &mut clock, None, &format!("▸ hi{text}"));
        print_engine_line(&mut buf, &mut clock, "\u{1b}[33mhi\u{1b}[0m\u{1b}c\u{202e}");
        let printed = String::from_utf8(buf).unwrap();
        let lines: Vec<&str> = printed.lines().map(|line| &line[9..]).collect();
        assert_eq!(lines, ["▸ hi]52;c;aGk= c[2J31m", "engine: hi"]);
    }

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
