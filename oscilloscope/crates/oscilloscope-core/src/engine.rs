//! `trait Engine { fn command(&RunSpec) -> Command; fn caps() }` and its
//! two implementations, `CofEngine` and `ElectricityEngine` (DESIGN.md
//! §4 and §6.1).

use std::ffi::OsStr;
use std::fmt;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use crate::supervise::SignalWatcher;

/// How long a `--help` capability probe may run before osi gives up on
/// it (issue #433): an engine binary whose `--help` hangs -- a corrupt
/// install, a broken Python startup hook -- must not block osi (or the
/// Ctrl-C a user sends while it waits) forever. 10s is generous for a
/// subprocess that only prints its own help text.
const PROBE_TIMEOUT: Duration = Duration::from_secs(10);

/// What one run needs, independent of which engine runs it (DESIGN.md
/// §4): the document, an optional config, inline `-e key=value` sets
/// passed through untouched, and the run directory that holds
/// `state.live.json`/`state.json`/`events.jsonl`/`stdout.txt`/`stderr.txt`.
#[derive(Debug, Clone)]
pub struct RunSpec {
    pub orchestration: PathBuf,
    pub config: Option<PathBuf>,
    pub sets: Vec<String>,
    pub run_dir: PathBuf,
    /// `osi <doc> --label TEXT` (issue #752), passed through to
    /// whichever engine runs this: literal text that wins over the
    /// document's own `name:` template. `None` with no `--label`
    /// given at all -- `osi watch` never sets this, since it never
    /// launches anything.
    pub label: Option<String>,
    /// `osi <doc> --profile NAME` (#1117): a profile by its name, or, with
    /// electricity, the path of one ([`find_profile`]).
    pub profile: Option<String>,
    /// `osi <doc> --state FILE` (#1117): the state that the run starts from.
    pub state: Option<PathBuf>,
}

impl RunSpec {
    pub fn live_state_path(&self) -> PathBuf {
        self.run_dir.join("state.live.json")
    }

    pub fn out_path(&self) -> PathBuf {
        self.run_dir.join("state.json")
    }

    pub fn events_path(&self) -> PathBuf {
        self.run_dir.join("events.jsonl")
    }

    pub fn stdout_path(&self) -> PathBuf {
        self.run_dir.join("stdout.txt")
    }

    pub fn stderr_path(&self) -> PathBuf {
        self.run_dir.join("stderr.txt")
    }
}

/// What this engine binary can do, detected once at startup (the
/// decision behind issue #424: detect `--events` support
/// from `cof run --help` rather than assuming a version; issue #431
/// detects `--live-state` the same way from `electricity
/// --help`, since an older electricity built before M0-H has neither
/// flag).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct EngineCaps {
    pub events: bool,
    /// `cof run` has had `--live-state` unconditionally since before
    /// capability detection existed at all (`CofEngine::command` below
    /// always passes it), so `CofEngine`'s own caps hardcode this
    /// `true` rather than detecting it; electricity detects it for
    /// real, since M0-H added both flags together and an older build
    /// has neither.
    pub live_state: bool,
    /// `--label` (issue #752), detected the same way as `events` --
    /// an older `cof`/`electricity` built before the engines took
    /// `--label` doesn't have it. `RunSpec::label` is always osi's own
    /// display fallback regardless (`names::display_name`'s own
    /// `label_hint`), so a run against an engine with no `--label`
    /// still shows its label in osi, it just never reaches the
    /// engine, nor `run_start`/state at all.
    pub label: bool,
    /// Whether this electricity has `electricity run` with `--state`, which
    /// the `electricity <config> <document>` form never had. `cof run` always
    /// had it.
    pub run_command: bool,
    /// Set when the `--help` probe itself couldn't find the binary at
    /// all: lets a caller skip the "this cof has no --events"
    /// notice in that case, which otherwise printed -- wrongly --
    /// ahead of the real "couldn't launch cof" error the later spawn
    /// goes on to report for the exact same reason.
    pub missing: bool,
    /// Set when the probe itself didn't finish within [`PROBE_TIMEOUT`]
    /// (issue #433): every other field stays at its default (no
    /// `--events`/`--live-state`), the same as a binary that answered
    /// but mentioned neither flag, so a caller falls back to state-only
    /// either way -- this field only changes which notice it prints.
    pub timed_out: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EngineError {
    /// electricity always gets its config as an explicit argument (DESIGN.md
    /// §4.2) -- `electricity run`'s own config discovery (#728) isn't used
    /// here yet. osi refuses rather than inventing an empty `{}` config,
    /// which would silently drop settings `cof` would have applied.
    MissingConfig(String),
    /// `--state` for an electricity that can't take one.
    NoStateOption(String),
    /// No profile of that name, and no file either.
    ProfileNotFound(String),
}

impl fmt::Display for EngineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            EngineError::MissingConfig(message)
            | EngineError::NoStateOption(message)
            | EngineError::ProfileNotFound(message) => write!(f, "{message}"),
        }
    }
}

impl std::error::Error for EngineError {}

/// Strips ANSI/CSI escape sequences (`\x1b\[[0-9;?]*[ -/]*[@-~]`) from
/// a `--help` probe's own output before matching a flag's name in it.
/// Typer forces Rich's terminal styling whenever `GITHUB_ACTIONS`,
/// `FORCE_COLOR` or `PY_COLORS` is set in the probe's own environment
/// (true of every CI runner, which sets `GITHUB_ACTIONS` itself), and
/// Rich then splits a flag's own text into separately-styled runs --
/// `--events` becomes `\x1b[1;36m-\x1b[0m\x1b[1;36m-events\x1b[0m` --
/// which a plain `.contains("--events")` never matches, so detection
/// silently read every such run as "this binary has no --events" and
/// fell back to running it with the live-state file only.
pub fn strip_ansi_escapes(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    // Looked for to the end of `text` once, not for every escape.
    let mut terminator_ahead = true;
    while let Some(c) = chars.next() {
        if c != '\u{1b}' {
            out.push(c);
            continue;
        }
        match chars.peek() {
            Some('[') => {
                chars.next();
                while matches!(chars.peek(), Some(c) if c.is_ascii_digit() || *c == ';' || *c == '?')
                {
                    chars.next();
                }
                while matches!(chars.peek(), Some(c) if (' '..='/').contains(c)) {
                    chars.next();
                }
                if matches!(chars.peek(), Some(c) if ('@'..='~').contains(c)) {
                    chars.next();
                }
            }
            // OSC (`]`) and the three string-shaped controls (DCS
            // `P`, PM `^`, APC `_`) all carry a body of their own
            // (issue #752's "escape sequences are dropped": a
            // terminal title set with `\x1b]0;title\x07` must drop
            // `title` too, not just the two control bytes around
            // it) -- swallowed up to its own terminator, either a
            // bare BEL or the two-byte ST (`ESC \`), whichever comes
            // first. One that never closes has only the rest of its
            // own line, up to any next escape: what follows is text.
            Some(&kind @ (']' | 'P' | '^' | '_')) => {
                chars.next();
                let body = chars.clone();
                let closed = terminator_ahead
                    && loop {
                        match chars.next() {
                            None => {
                                terminator_ahead = false;
                                break false;
                            }
                            Some('\u{7}') => break true,
                            Some('\u{1b}') if chars.peek() == Some(&'\\') => {
                                chars.next();
                                break true;
                            }
                            // A title holds no escape; a DCS may.
                            Some('\u{1b}') if kind == ']' => break false,
                            Some(_) => continue,
                        }
                    };
                if !closed {
                    chars = body;
                    while chars.next_if(|c| !matches!(c, '\n' | '\u{1b}')).is_some() {}
                }
            }
            // Every other two-byte escape (cursor save/restore,
            // charset selection, ...) -- just the one byte after
            // `ESC` itself, dropped along with it.
            Some(_) => {
                chars.next();
            }
            None => {}
        }
    }
    out
}

/// Shared by [`CofEngine::detect`] and [`ElectricityEngine::detect`]:
/// does a `--help` probe's stdout or stderr mention `flag`'s own name
/// at all, once ANSI/CSI escape sequences are stripped from both?
fn help_mentions(stdout: &str, stderr: &str, flag: &str) -> bool {
    strip_ansi_escapes(stdout).contains(flag) || strip_ansi_escapes(stderr).contains(flag)
}

/// A `--help` probe's outcome: it either finished (with its captured
/// output) or didn't, within [`PROBE_TIMEOUT`] (issue #433).
enum ProbeOutcome {
    Completed { stdout: String, stderr: String },
    TimedOut,
}

/// Runs an already-configured probe `cmd` (stdin null, its own process
/// group) to completion, polling rather than blocking on it the way
/// `Command::output` does -- a `--help` that hangs must not block osi,
/// or the Ctrl-C a user sends while it waits, past `timeout`. On a
/// timeout, the probe's whole process group is killed; on either
/// outcome, the two reader threads are given a bounded moment to
/// report back what they read before this gives up on joining them --
/// a probe binary that leaves a grandchild holding its stdout/stderr
/// pipe open must not block osi either (the same concern as
/// `supervise::SupervisedChild::wait`'s own bounded join).
///
/// `signals`, when given, is polled (non-consuming, `has_pending`) on
/// every 20ms tick of the wait loop alongside the deadline, so a
/// signal landing mid-probe ends it exactly as early as a timeout
/// would, rather than leaving a user's Ctrl-C waiting for up to
/// `timeout` before `do_run`'s own `pending_signal_exit_code` check
/// -- reached only after this function returns -- ever gets a chance
/// to act on it.
fn run_probe(
    mut cmd: Command,
    timeout: Duration,
    mut signals: Option<&mut SignalWatcher>,
) -> std::io::Result<ProbeOutcome> {
    cmd.stdin(Stdio::null());
    cmd.stdout(Stdio::piped());
    cmd.stderr(Stdio::piped());

    let mut child = cmd.spawn()?;
    let pid = child.id();

    let mut stdout_pipe = child.stdout.take().expect("piped stdout");
    let mut stderr_pipe = child.stderr.take().expect("piped stderr");
    let (stdout_tx, stdout_rx) = mpsc::channel();
    let (stderr_tx, stderr_rx) = mpsc::channel();
    thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stdout_pipe.read_to_end(&mut buf);
        let _ = stdout_tx.send(buf);
    });
    thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stderr_pipe.read_to_end(&mut buf);
        let _ = stderr_tx.send(buf);
    });

    let deadline = Instant::now() + timeout;
    loop {
        if matches!(child.try_wait(), Ok(Some(_))) {
            break;
        }
        let signalled = signals
            .as_deref_mut()
            .is_some_and(SignalWatcher::has_pending);
        if signalled || Instant::now() >= deadline {
            crate::system::kill_group(pid);
            let _ = child.wait();
            // Give the readers a short, bounded moment to notice their
            // pipes just closed -- never block on them past this.
            let _ = stdout_rx.recv_timeout(Duration::from_secs(2));
            let _ = stderr_rx.recv_timeout(Duration::from_secs(2));
            return Ok(ProbeOutcome::TimedOut);
        }
        thread::sleep(Duration::from_millis(20));
    }
    let stdout = stdout_rx
        .recv_timeout(Duration::from_secs(2))
        .unwrap_or_default();
    let stderr = stderr_rx
        .recv_timeout(Duration::from_secs(2))
        .unwrap_or_default();
    Ok(ProbeOutcome::Completed {
        stdout: String::from_utf8_lossy(&stdout).into_owned(),
        stderr: String::from_utf8_lossy(&stderr).into_owned(),
    })
}

/// The file of the profile *name*, looked for as `cof run --profile` does it
/// (`cli/profiles.py::discover_profile_path`): in the folder `profiles` beside
/// the document, then in the one in *cwd*. For a document from the library it is
/// the other way round, so that a profile that came with it can't stand in for
/// the user's own. electricity takes a path only, so *name* can be one, too.
pub fn find_profile(name: &str, orchestration: &Path, cwd: &Path) -> Result<PathBuf, EngineError> {
    use electricity_compiler::library::is_cached;
    let document = electricity_compiler::prompt_files::document_path(orchestration);
    let beside = document.parent().unwrap_or(&document).join("profiles");
    let here = cwd.join("profiles");
    let folders = if !is_cached(orchestration, None) {
        vec![beside, here]
    } else if is_cached(cwd, None) {
        vec![beside]
    } else {
        vec![here, beside]
    };
    let searched: Vec<PathBuf> = folders
        .iter()
        .flat_map(|folder| [".yml", ".yaml"].map(|suffix| folder.join(format!("{name}{suffix}"))))
        .collect();
    if let Some(found) = searched.iter().find(|file| file.is_file()) {
        return Ok(found.clone());
    }
    if cwd.join(name).is_file() {
        return Ok(PathBuf::from(name));
    }
    let searched: Vec<String> = searched
        .iter()
        .map(|file| file.display().to_string())
        .collect();
    Err(EngineError::ProfileNotFound(format!(
        "profile '{name}' not found. Searched: {}. Give its name without the ending, or the path \
         of its file",
        searched.join("; ")
    )))
}

pub trait Engine {
    fn name(&self) -> &'static str;
    fn caps(&self) -> EngineCaps;
    fn command(&self, spec: &RunSpec) -> Result<Command, EngineError>;
    /// Goes on with the paused run *run_id*, which has its document and its inputs. Of *spec*
    /// only its folder counts.
    fn go_on_command(&self, run_id: &str, spec: &RunSpec) -> Command;
}

fn go_on_command(binary: &str, caps: EngineCaps, run_id: &str, spec: &RunSpec) -> Command {
    let mut cmd = Command::new(binary);
    cmd.args(["run", "--resume", run_id]);
    cmd.arg("--live-state").arg(spec.live_state_path());
    cmd.arg("--out").arg(spec.out_path());
    if caps.events {
        cmd.arg("--events").arg(spec.events_path());
    }
    cmd
}

/// Whether *path* is a file that can be started.
pub fn is_program(path: &Path) -> bool {
    let Ok(metadata) = std::fs::metadata(path) else {
        return false;
    };
    #[cfg(unix)]
    let can_run = std::os::unix::fs::PermissionsExt::mode(&metadata.permissions()) & 0o111 != 0;
    #[cfg(windows)]
    let can_run = true;
    metadata.is_file() && can_run
}

/// Whether the program *name* is on the `PATH`, without starting it.
pub fn is_installed(name: &str) -> bool {
    // Without a `PATH` the system has places of its own.
    std::env::var_os("PATH").is_none_or(|path| is_on(&path, name))
}

fn is_on(path: &OsStr, name: &str) -> bool {
    let file = format!("{name}{}", std::env::consts::EXE_SUFFIX);
    std::env::split_paths(path).any(|folder| is_program(&folder.join(&file)))
}

/// `cof run <doc> [--config <cfg>] --quiet --live-state <dir>/state.live.json
/// --out <dir>/state.json [--events <dir>/events.jsonl] [--profile <name>]
/// [--state <file>] [-e k=v]...` (DESIGN.md §4.1).
pub struct CofEngine {
    binary: String,
    caps: EngineCaps,
}

impl CofEngine {
    /// Detects `--events` support by running `<binary> run --help` once
    /// and looking for the flag's own name in its output — the same
    /// detection serves a `cof` built before #419 lands and any older
    /// release a user still has on `PATH`. `signals`, when given, lets
    /// a Ctrl-C landing mid-probe end it immediately rather than
    /// waiting out `PROBE_TIMEOUT`.
    pub fn detect(binary: impl Into<String>, signals: Option<&mut SignalWatcher>) -> Self {
        Self::detect_with_timeout(binary, signals, PROBE_TIMEOUT)
    }

    /// [`CofEngine::detect`], with the probe's own timeout given
    /// explicitly rather than always `PROBE_TIMEOUT` -- lets a test
    /// exercise `detect` end to end against a hanging `--help`
    /// without really waiting out the production 10s bound.
    fn detect_with_timeout(
        binary: impl Into<String>,
        signals: Option<&mut SignalWatcher>,
        timeout: Duration,
    ) -> Self {
        let binary = binary.into();
        let mut cmd = std::process::Command::new(&binary);
        cmd.args(["run", "--help"]);
        // Typer/Rich otherwise style the help text (see
        // `strip_ansi_escapes`) whenever `GITHUB_ACTIONS`, `FORCE_COLOR`
        // or `PY_COLORS` is set in this probe's own environment --
        // `NO_COLOR` on the probe alone (never the real run) keeps the
        // detection itself simple without changing cof's own output
        // formatting for the user.
        cmd.env("NO_COLOR", "1");
        // Its own process group, same as the real engine spawn
        // (supervise.rs), so a terminal Ctrl-C landing while this
        // probe is still running doesn't kill it directly — that used
        // to make `.output()` return early/incomplete, which
        // `.unwrap_or(false)` then read as "no --events support" and
        // silently ran the real engine state-only even on a `cof` that
        // actually has the flag.
        crate::system::in_its_own_group(&mut cmd);
        let outcome = run_probe(cmd, timeout, signals);
        let missing = matches!(&outcome, Err(e) if e.kind() == std::io::ErrorKind::NotFound);
        let (events, label, timed_out) = match outcome {
            Ok(ProbeOutcome::Completed { stdout, stderr }) => (
                help_mentions(&stdout, &stderr, "--events"),
                help_mentions(&stdout, &stderr, "--label"),
                false,
            ),
            Ok(ProbeOutcome::TimedOut) => (false, false, true),
            Err(_) => (false, false, false),
        };
        CofEngine {
            binary,
            caps: EngineCaps {
                events,
                live_state: true,
                label,
                run_command: true,
                missing,
                timed_out,
            },
        }
    }

    pub fn with_caps(binary: impl Into<String>, caps: EngineCaps) -> Self {
        CofEngine {
            binary: binary.into(),
            caps,
        }
    }
}

impl Engine for CofEngine {
    fn name(&self) -> &'static str {
        "cof"
    }

    fn caps(&self) -> EngineCaps {
        self.caps
    }

    fn command(&self, spec: &RunSpec) -> Result<Command, EngineError> {
        let mut cmd = Command::new(&self.binary);
        cmd.arg("run").arg(&spec.orchestration);
        if let Some(config) = &spec.config {
            cmd.arg("--config").arg(config);
        }
        cmd.arg("--quiet");
        cmd.arg("--live-state").arg(spec.live_state_path());
        cmd.arg("--out").arg(spec.out_path());
        if self.caps.events {
            cmd.arg("--events").arg(spec.events_path());
        }
        if self.caps.label {
            if let Some(label) = &spec.label {
                cmd.arg("--label").arg(label);
            }
        }
        if let Some(profile) = &spec.profile {
            cmd.arg("--profile").arg(profile);
        }
        if let Some(state) = &spec.state {
            cmd.arg("--state").arg(state);
        }
        for kv in &spec.sets {
            cmd.arg("-e").arg(kv);
        }
        Ok(cmd)
    }

    fn go_on_command(&self, run_id: &str, spec: &RunSpec) -> Command {
        let mut cmd = go_on_command(&self.binary, self.caps, run_id, spec);
        cmd.arg("--quiet");
        cmd
    }
}

/// `electricity run <orchestration.yml> --config <config.json> -e k=v...
/// [--profile <path>] [--state <file>] --out <dir>/state.json [--events
/// <dir>/events.jsonl] [--live-state <dir>/state.live.json]` (DESIGN.md §4.2,
/// issue #431), or `electricity <config.json> <orchestration.yml> ...` for a
/// build without `run`, which has no `--label` and no `--state` either:
/// M0-H gave electricity both flags together, so an older build on
/// `PATH` from before that landed has neither — osi falls back to
/// supervising it with no observation at all in that case, the same
/// no-events path `CofEngine` already falls back to, rather than
/// passing a flag the binary doesn't understand.
pub struct ElectricityEngine {
    binary: String,
    caps: EngineCaps,
}

impl ElectricityEngine {
    /// No capability detection: every caller that cares which flags
    /// this binary supports uses [`ElectricityEngine::detect`]
    /// instead. Kept for a caller that only needs `command`'s own
    /// argument shape (e.g. `looks_swapped`'s own tests), with every
    /// flag left off, same as the pre-M0-H behaviour this replaces.
    pub fn new(binary: impl Into<String>) -> Self {
        ElectricityEngine {
            binary: binary.into(),
            caps: EngineCaps::default(),
        }
    }

    /// Detects `--events`/`--live-state` support by running
    /// `<binary> --help` once and looking for each flag's own name in
    /// its output — the same probe shape as [`CofEngine::detect`],
    /// including its own process group (so a terminal Ctrl-C landing
    /// mid-probe doesn't kill it directly and get misread as "no
    /// support"). `signals`, when given, lets a Ctrl-C landing mid-probe
    /// end it immediately rather than waiting out `PROBE_TIMEOUT`.
    pub fn detect(binary: impl Into<String>, signals: Option<&mut SignalWatcher>) -> Self {
        let binary = binary.into();
        let mut cmd = std::process::Command::new(&binary);
        cmd.arg("--help");
        // See `CofEngine::detect`'s own comment: `NO_COLOR` on the
        // probe only, never the real run.
        cmd.env("NO_COLOR", "1");
        crate::system::in_its_own_group(&mut cmd);
        let outcome = run_probe(cmd, PROBE_TIMEOUT, signals);
        let missing = matches!(&outcome, Err(e) if e.kind() == std::io::ErrorKind::NotFound);
        let (events, live_state, label, run_command, timed_out) = match outcome {
            Ok(ProbeOutcome::Completed { stdout, stderr }) => (
                help_mentions(&stdout, &stderr, "--events"),
                help_mentions(&stdout, &stderr, "--live-state"),
                help_mentions(&stdout, &stderr, "--label"),
                help_mentions(&stdout, &stderr, "--state "),
                false,
            ),
            Ok(ProbeOutcome::TimedOut) => (false, false, false, false, true),
            Err(_) => (false, false, false, false, false),
        };
        ElectricityEngine {
            binary,
            caps: EngineCaps {
                events,
                live_state,
                label,
                run_command,
                missing,
                timed_out,
            },
        }
    }

    pub fn with_caps(binary: impl Into<String>, caps: EngineCaps) -> Self {
        ElectricityEngine {
            binary: binary.into(),
            caps,
        }
    }
}

impl Engine for ElectricityEngine {
    fn go_on_command(&self, run_id: &str, spec: &RunSpec) -> Command {
        go_on_command(&self.binary, self.caps, run_id, spec)
    }

    fn name(&self) -> &'static str {
        "electricity"
    }

    fn caps(&self) -> EngineCaps {
        self.caps
    }

    fn command(&self, spec: &RunSpec) -> Result<Command, EngineError> {
        let Some(config) = &spec.config else {
            return Err(EngineError::MissingConfig(
                "electricity needs a config: osi <orchestration> <config.json> --engine electricity"
                    .to_string(),
            ));
        };
        let mut cmd = Command::new(&self.binary);
        if self.caps.run_command {
            cmd.arg("run").arg(&spec.orchestration);
            cmd.arg("--config").arg(config);
        } else {
            cmd.arg(config).arg(&spec.orchestration);
        }
        for kv in &spec.sets {
            cmd.arg("-e").arg(kv);
        }
        if let Some(profile) = &spec.profile {
            let cwd = std::env::current_dir().unwrap_or_default();
            let file = find_profile(profile, &spec.orchestration, &cwd)?;
            cmd.arg("--profile").arg(file);
        }
        if let Some(state) = &spec.state {
            if !self.caps.run_command {
                return Err(EngineError::NoStateOption(
                    "this electricity has no --state: use a newer one, or --engine cof".to_string(),
                ));
            }
            cmd.arg("--state").arg(state);
        }
        if self.caps.label && self.caps.run_command {
            if let Some(label) = &spec.label {
                cmd.arg("--label").arg(label);
            }
        }
        cmd.arg("--out").arg(spec.out_path());
        if self.caps.events {
            cmd.arg("--events").arg(spec.events_path());
        }
        if self.caps.live_state {
            cmd.arg("--live-state").arg(spec.live_state_path());
        }
        Ok(cmd)
    }
}

/// `osi <orchestration> [config]`'s own argument-order hint (DESIGN.md
/// §4.2): neither file can be told apart by extension (an orchestration
/// may be `.json`), so osi keeps the order strict and only hints when
/// the first argument looks like a config and the second like a
/// document (an `effects` key present only on the second).
pub fn looks_swapped(first: &Path, second: &Path) -> bool {
    !looks_like_a_document(first) && looks_like_a_document(second)
}

/// A best-effort, parser-free guess (compiling is the real check): does
/// this file have a top-level `effects` key, YAML or JSON? Good enough
/// for a hint, never for validation.
fn looks_like_a_document(path: &Path) -> bool {
    let Ok(text) = std::fs::read_to_string(path) else {
        return false;
    };
    text.lines().any(|line| {
        let trimmed = line.trim_start();
        trimmed.starts_with("effects:") || trimmed.starts_with("\"effects\":")
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::supervise::ForwardSignal;

    #[test]
    fn looks_swapped_is_false_for_the_documented_order() {
        // `osi <orchestration> [config.json]` (DESIGN.md §4.2): a
        // regression -- `do_run` used to call this
        // with the two arguments flipped, warning on every correctly
        // ordered invocation and staying silent on a really swapped
        // one.
        let dir = tempfile::tempdir().unwrap();
        let orchestration = dir.path().join("do.yml");
        let config = dir.path().join("config.json");
        std::fs::write(&orchestration, "effects:\n  - name: hello\n").unwrap();
        std::fs::write(&config, "{}").unwrap();
        assert!(!looks_swapped(&orchestration, &config));
    }

    #[test]
    fn looks_swapped_is_true_for_a_really_swapped_pair() {
        let dir = tempfile::tempdir().unwrap();
        let orchestration = dir.path().join("do.yml");
        let config = dir.path().join("config.json");
        std::fs::write(&orchestration, "effects:\n  - name: hello\n").unwrap();
        std::fs::write(&config, "{}").unwrap();
        // The caller passed `config` first, `orchestration` second --
        // exactly the swapped-argument case this hint exists for.
        assert!(looks_swapped(&config, &orchestration));
    }

    #[cfg(unix)]
    #[test]
    fn a_program_is_installed_if_a_file_on_the_path_can_be_started() {
        use std::os::unix::fs::PermissionsExt;
        let around = tempfile::tempdir().unwrap();
        let (one, two) = (around.path().join("one"), around.path().join("two"));
        let path = std::env::join_paths([&one, &two]).unwrap();
        std::fs::create_dir_all(one.join("cof")).unwrap();
        std::fs::create_dir(&two).unwrap();
        assert!(!is_on(&path, "cof"));
        let file = two.join("cof");
        std::fs::write(&file, "").unwrap();
        assert!(!is_on(&path, "cof"));
        std::fs::set_permissions(&file, PermissionsExt::from_mode(0o755)).unwrap();
        assert!(is_on(&path, "cof") && !is_on(&path, "electricity"));
    }

    #[test]
    fn a_run_goes_on_by_its_id_with_files_of_its_own() {
        let caps = EngineCaps {
            events: true,
            live_state: true,
            label: true,
            run_command: true,
            missing: false,
            timed_out: false,
        };
        let spec = RunSpec {
            orchestration: PathBuf::from("do.yml"),
            config: Some(PathBuf::from("config.json")),
            sets: Vec::new(),
            run_dir: PathBuf::from("run"),
            label: Some("Notes".to_string()),
            profile: None,
            state: None,
        };
        let args = |engine: &dyn Engine| -> Vec<String> {
            let command = engine.go_on_command("run-1", &spec);
            let args = command.get_args();
            args.map(|arg| arg.to_string_lossy().replace('\\', "/"))
                .collect()
        };
        // It has its document, its config, its inputs and its label.
        let mut want = vec!["run", "--resume", "run-1"];
        want.extend(["--live-state", "run/state.live.json"]);
        want.extend(["--out", "run/state.json"]);
        want.extend(["--events", "run/events.jsonl"]);
        assert_eq!(
            args(&ElectricityEngine::with_caps("electricity", caps)),
            want
        );
        want.push("--quiet");
        assert_eq!(args(&CofEngine::with_caps("cof", caps)), want);
        let caps = EngineCaps {
            events: false,
            ..caps
        };
        let without = args(&ElectricityEngine::with_caps("electricity", caps));
        assert!(!without.iter().any(|arg| arg == "--events"));
    }

    #[test]
    fn cof_command_includes_live_state_out_and_events_when_supported() {
        let engine = CofEngine::with_caps(
            "cof",
            EngineCaps {
                events: true,
                live_state: true,
                label: true,
                run_command: true,
                missing: false,
                timed_out: false,
            },
        );
        let spec = RunSpec {
            orchestration: PathBuf::from("do.yml"),
            config: None,
            sets: vec!["k=v".to_string()],
            run_dir: PathBuf::from("/tmp/run"),
            label: None,
            profile: None,
            state: None,
        };
        let cmd = engine.command(&spec).unwrap();
        let args: Vec<String> = cmd
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert!(args.contains(&"--live-state".to_string()));
        assert!(args.contains(&"/tmp/run/state.live.json".to_string()));
        assert!(args.contains(&"--events".to_string()));
        assert!(args.contains(&"-e".to_string()));
        assert!(args.contains(&"k=v".to_string()));
    }

    #[test]
    fn cof_command_includes_label_when_given() {
        let engine = CofEngine::with_caps(
            "cof",
            EngineCaps {
                label: true,
                run_command: true,
                ..EngineCaps::default()
            },
        );
        let spec = RunSpec {
            orchestration: PathBuf::from("do.yml"),
            config: None,
            sets: vec![],
            run_dir: PathBuf::from("/tmp/run"),
            label: Some("ticket 42".to_string()),
            profile: None,
            state: None,
        };
        let cmd = engine.command(&spec).unwrap();
        let args: Vec<String> = cmd
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        let label_idx = args.iter().position(|a| a == "--label").expect("--label");
        assert_eq!(args[label_idx + 1], "ticket 42");
    }

    #[test]
    fn cof_command_omits_label_when_none() {
        let engine = CofEngine::with_caps(
            "cof",
            EngineCaps {
                label: true,
                run_command: true,
                ..EngineCaps::default()
            },
        );
        let spec = RunSpec {
            orchestration: PathBuf::from("do.yml"),
            config: None,
            sets: vec![],
            run_dir: PathBuf::from("/tmp/run"),
            label: None,
            profile: None,
            state: None,
        };
        let cmd = engine.command(&spec).unwrap();
        let args: Vec<String> = cmd
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert!(!args.contains(&"--label".to_string()));
    }

    #[test]
    fn cof_command_omits_label_when_the_engine_does_not_support_it() {
        let engine = CofEngine::with_caps("cof", EngineCaps::default());
        let spec = RunSpec {
            orchestration: PathBuf::from("do.yml"),
            config: None,
            sets: vec![],
            run_dir: PathBuf::from("/tmp/run"),
            label: Some("ticket 42".to_string()),
            profile: None,
            state: None,
        };
        let cmd = engine.command(&spec).unwrap();
        let args: Vec<String> = cmd
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert!(!args.contains(&"--label".to_string()));
    }

    #[test]
    fn cof_command_omits_events_when_unsupported() {
        let engine = CofEngine::with_caps(
            "cof",
            EngineCaps {
                events: false,
                live_state: true,
                label: true,
                run_command: true,
                missing: false,
                timed_out: false,
            },
        );
        let spec = RunSpec {
            orchestration: PathBuf::from("do.yml"),
            config: None,
            sets: vec![],
            run_dir: PathBuf::from("/tmp/run"),
            label: None,
            profile: None,
            state: None,
        };
        let cmd = engine.command(&spec).unwrap();
        let args: Vec<String> = cmd
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert!(!args.contains(&"--events".to_string()));
    }

    #[test]
    fn electricity_requires_a_config() {
        let engine = ElectricityEngine::new("electricity");
        let spec = RunSpec {
            orchestration: PathBuf::from("do.yml"),
            config: None,
            sets: vec![],
            run_dir: PathBuf::from("/tmp/run"),
            label: None,
            profile: None,
            state: None,
        };
        assert!(matches!(
            engine.command(&spec),
            Err(EngineError::MissingConfig(_))
        ));
    }

    #[test]
    fn electricity_command_puts_config_before_orchestration() {
        let engine = ElectricityEngine::new("electricity");
        let spec = RunSpec {
            orchestration: PathBuf::from("do.yml"),
            config: Some(PathBuf::from("config.json")),
            sets: vec![],
            run_dir: PathBuf::from("/tmp/run"),
            label: None,
            profile: None,
            state: None,
        };
        let cmd = engine.command(&spec).unwrap();
        let args: Vec<String> = cmd
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert_eq!(args[0], "config.json");
        assert_eq!(args[1], "do.yml");
    }

    #[test]
    fn electricity_command_adds_events_and_live_state_when_supported() {
        let engine = ElectricityEngine::with_caps(
            "electricity",
            EngineCaps {
                events: true,
                live_state: true,
                label: true,
                run_command: true,
                missing: false,
                timed_out: false,
            },
        );
        let spec = RunSpec {
            orchestration: PathBuf::from("do.yml"),
            config: Some(PathBuf::from("config.json")),
            sets: vec!["k=v".to_string()],
            run_dir: PathBuf::from("/tmp/run"),
            label: None,
            profile: None,
            state: None,
        };
        let cmd = engine.command(&spec).unwrap();
        let args: Vec<String> = cmd
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        // DESIGN.md §4.2's own argv shape: `run <doc> --config <config>
        // -e k=v... --out <dir>/state.json [--events ...] [--live-state ...]`.
        assert_eq!(
            args,
            vec![
                "run",
                "do.yml",
                "--config",
                "config.json",
                "-e",
                "k=v",
                "--out",
                "/tmp/run/state.json",
                "--events",
                "/tmp/run/events.jsonl",
                "--live-state",
                "/tmp/run/state.live.json",
            ]
        );
    }

    #[test]
    fn electricity_command_includes_label_when_given() {
        let engine = ElectricityEngine::with_caps(
            "electricity",
            EngineCaps {
                label: true,
                run_command: true,
                ..EngineCaps::default()
            },
        );
        let spec = RunSpec {
            orchestration: PathBuf::from("do.yml"),
            config: Some(PathBuf::from("config.json")),
            sets: vec![],
            run_dir: PathBuf::from("/tmp/run"),
            label: Some("ticket 42".to_string()),
            profile: None,
            state: None,
        };
        let cmd = engine.command(&spec).unwrap();
        let args: Vec<String> = cmd
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        let label_idx = args.iter().position(|a| a == "--label").expect("--label");
        assert_eq!(args[label_idx + 1], "ticket 42");
    }

    fn arguments(engine: &dyn Engine, spec: &RunSpec) -> Vec<String> {
        let cmd = engine.command(spec).unwrap();
        cmd.get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect()
    }

    /// A folder with `do.yml`, and `profiles/large.yml` beside it.
    fn a_document_with_a_profile() -> (tempfile::TempDir, RunSpec) {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("do.yml"), "effects: []\n").unwrap();
        std::fs::create_dir(dir.path().join("profiles")).unwrap();
        std::fs::write(dir.path().join("profiles/large.yml"), "model: big\n").unwrap();
        let spec = RunSpec {
            orchestration: dir.path().join("do.yml"),
            config: Some(PathBuf::from("config.json")),
            sets: vec!["k=v".to_string()],
            run_dir: PathBuf::from("/tmp/run"),
            label: None,
            profile: Some("large".to_string()),
            state: Some(PathBuf::from("in.json")),
        };
        (dir, spec)
    }

    #[test]
    fn cof_gets_the_profile_by_its_name_and_the_state() {
        let (_dir, spec) = a_document_with_a_profile();
        let args = arguments(&CofEngine::with_caps("cof", EngineCaps::default()), &spec);
        let tail = ["--profile", "large", "--state", "in.json", "-e", "k=v"];
        assert!(args.ends_with(&tail.map(str::to_string)), "{args:?}");
    }

    #[test]
    fn electricity_gets_the_file_of_the_profile_and_the_state() {
        let (dir, spec) = a_document_with_a_profile();
        let caps = EngineCaps {
            run_command: true,
            ..EngineCaps::default()
        };
        let args = arguments(&ElectricityEngine::with_caps("electricity", caps), &spec);
        let value_of = |flag: &str| {
            let at = args.iter().position(|a| a == flag).expect("the option");
            PathBuf::from(&args[at + 1])
        };
        let file = dir.path().join("profiles/large.yml");
        assert_eq!(
            value_of("--profile").canonicalize().unwrap(),
            file.canonicalize().unwrap()
        );
        assert_eq!(value_of("--state"), PathBuf::from("in.json"));
    }

    #[test]
    fn an_electricity_without_run_refuses_a_state_and_gets_no_label() {
        let (_dir, mut spec) = a_document_with_a_profile();
        let caps = EngineCaps {
            label: true,
            ..EngineCaps::default()
        };
        let engine = ElectricityEngine::with_caps("electricity", caps);
        let refused = engine.command(&spec).unwrap_err();
        assert!(refused.to_string().contains("no --state"), "{refused}");
        spec.state = None;
        spec.label = Some("ticket 42".to_string());
        assert!(!arguments(&engine, &spec).contains(&"--label".to_string()));
    }

    #[test]
    fn a_profile_beside_the_document_comes_before_one_in_the_folder_and_a_file() {
        let (dir, spec) = a_document_with_a_profile();
        let here = tempfile::tempdir().unwrap();
        std::fs::create_dir(here.path().join("profiles")).unwrap();
        for file in ["profiles/large.yml", "profiles/own.yaml", "other.yml"] {
            std::fs::write(here.path().join(file), "model: big\n").unwrap();
        }
        let find = |name: &str| find_profile(name, &spec.orchestration, here.path());
        let beside = dir.path().canonicalize().unwrap();
        assert_eq!(
            find("large").unwrap(),
            beside.join("profiles").join("large.yml")
        );
        assert_eq!(find("own").unwrap(), here.path().join("profiles/own.yaml"));
        assert_eq!(find("other.yml").unwrap(), PathBuf::from("other.yml"));
        let missing = find("nowhere").unwrap_err().to_string();
        assert!(missing.starts_with("profile 'nowhere' not found. Searched: "));
        assert!(missing.contains("nowhere.yaml"), "{missing}");
    }

    #[test]
    fn electricity_command_omits_label_when_the_engine_does_not_support_it() {
        let engine = ElectricityEngine::new("electricity");
        let spec = RunSpec {
            orchestration: PathBuf::from("do.yml"),
            config: Some(PathBuf::from("config.json")),
            sets: vec![],
            run_dir: PathBuf::from("/tmp/run"),
            label: Some("ticket 42".to_string()),
            profile: None,
            state: None,
        };
        let cmd = engine.command(&spec).unwrap();
        let args: Vec<String> = cmd
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert!(!args.contains(&"--label".to_string()));
    }

    #[test]
    fn electricity_command_omits_events_and_live_state_when_unsupported() {
        let engine = ElectricityEngine::with_caps(
            "electricity",
            EngineCaps {
                events: false,
                live_state: false,
                label: true,
                run_command: true,
                missing: false,
                timed_out: false,
            },
        );
        let spec = RunSpec {
            orchestration: PathBuf::from("do.yml"),
            config: Some(PathBuf::from("config.json")),
            sets: vec![],
            run_dir: PathBuf::from("/tmp/run"),
            label: None,
            profile: None,
            state: None,
        };
        let cmd = engine.command(&spec).unwrap();
        let args: Vec<String> = cmd
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert!(!args.contains(&"--events".to_string()));
        assert!(!args.contains(&"--live-state".to_string()));
    }

    #[test]
    fn help_mentions_finds_a_plain_flag() {
        assert!(help_mentions(
            "usage: cof run --help\n  --events PATH\n",
            "",
            "--events"
        ));
    }

    #[test]
    fn help_mentions_finds_a_rich_styled_flag_split_across_two_runs() {
        // The exact bytes `cof run --help` prints under Typer/Rich
        // once `GITHUB_ACTIONS`, `FORCE_COLOR` or `PY_COLORS` forces
        // color (every CI runner sets `GITHUB_ACTIONS` itself): Rich
        // styles the leading `-` and the rest of the flag's name as
        // two separate runs, so the literal substring `--events`
        // never appears unstyled anywhere in the output.
        let styled = "\x1b[1;36m-\x1b[0m\x1b[1;36m-events\x1b[0m PATH";
        assert!(help_mentions(styled, "", "--events"));
        assert!(!help_mentions(styled, "", "--live-state"));
    }

    #[test]
    fn electricity_detect_reports_missing_for_an_absent_binary() {
        let engine = ElectricityEngine::detect("osi-test-nonexistent-electricity-binary", None);
        assert!(engine.caps().missing);
        assert!(!engine.caps().events);
        assert!(!engine.caps().live_state);
    }

    #[test]
    fn run_probe_times_out_on_a_hanging_binary_instead_of_blocking_forever() {
        // Issue #433: a `--help` that never exits (`sleep` standing in
        // for a hung/corrupt engine binary) must not block the probe
        // past its own bound.
        use std::os::unix::process::CommandExt;
        let mut cmd = Command::new("sleep");
        cmd.arg("300");
        cmd.process_group(0);
        let started = Instant::now();
        let outcome = run_probe(cmd, Duration::from_millis(200), None).unwrap();
        assert!(started.elapsed() < Duration::from_secs(30));
        assert!(matches!(outcome, ProbeOutcome::TimedOut));
    }

    #[test]
    fn run_probe_captures_output_from_a_binary_that_exits_in_time() {
        let mut cmd = Command::new("sh");
        cmd.arg("-c").arg("echo out; echo err >&2");
        let outcome = run_probe(cmd, Duration::from_secs(30), None).unwrap();
        match outcome {
            ProbeOutcome::Completed { stdout, stderr } => {
                assert_eq!(stdout.trim(), "out");
                assert_eq!(stderr.trim(), "err");
            }
            ProbeOutcome::TimedOut => panic!("should not have timed out"),
        }
    }

    #[test]
    fn cof_detect_falls_back_to_state_only_on_a_hanging_help() {
        // The real `detect()` path end to end -- calling `run_probe`
        // directly instead would never actually exercise `detect`
        // itself at all -- with a short probe timeout substituted in via
        // `detect_with_timeout` so this doesn't really wait out the
        // production 10s bound: a `cof` stand-in whose `run --help`
        // hangs still returns promptly, with `timed_out` set and no
        // `--events` support assumed.
        let dir = tempfile::tempdir().unwrap();
        let fake_cof = dir.path().join("cof");
        // Written by a short-lived child process, never held open for
        // writing by this test process: a fork from another test thread
        // would keep such a handle until its own exec, and starting the
        // script meanwhile fails with ETXTBSY on Linux (#623).
        let mut writer = std::process::Command::new("/bin/sh")
            .arg("-c")
            .arg("cat > \"$1\" && chmod 755 \"$1\"")
            .arg("sh")
            .arg(&fake_cof)
            .stdin(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        std::io::Write::write_all(&mut writer.stdin.take().unwrap(), b"#!/bin/sh\nsleep 300\n")
            .unwrap();
        assert!(
            writer.wait().unwrap().success(),
            "writing the fake cof failed"
        );
        let started = Instant::now();
        let engine = CofEngine::detect_with_timeout(
            fake_cof.to_str().unwrap(),
            None,
            Duration::from_millis(200),
        );
        assert!(started.elapsed() < Duration::from_secs(30));
        assert!(engine.caps().timed_out);
        assert!(!engine.caps().events);
        assert!(!engine.caps().missing);
    }

    #[test]
    fn run_probe_is_cancelled_promptly_by_a_pending_signal_instead_of_waiting_out_the_timeout() {
        // A Ctrl-C landing mid-probe must end
        // it right away, not leave a user waiting out the probe's own
        // (generous, 10s in production) timeout.
        let mut signals = SignalWatcher::new().unwrap();
        unsafe {
            libc::kill(std::process::id() as i32, libc::SIGINT);
        }
        // Give the signal a moment to actually land before the probe
        // starts, so this can't flake into the deadline branch instead.
        let deadline = Instant::now() + Duration::from_secs(30);
        while !signals.has_pending() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(5));
        }

        use std::os::unix::process::CommandExt;
        let mut cmd = Command::new("sleep");
        cmd.arg("300");
        cmd.process_group(0);
        let started = Instant::now();
        let outcome = run_probe(cmd, Duration::from_secs(120), Some(&mut signals)).unwrap();
        assert!(
            started.elapsed() < Duration::from_secs(30),
            "the probe should have been cancelled almost immediately, took {:?}",
            started.elapsed()
        );
        assert!(matches!(outcome, ProbeOutcome::TimedOut));

        // The signal must still be there afterwards for `do_run`'s own
        // `pending_signal_exit_code` check to see -- the probe only
        // peeked at it (`has_pending`), it never consumed it.
        assert_eq!(signals.pending(), vec![ForwardSignal::Int]);
    }
}
