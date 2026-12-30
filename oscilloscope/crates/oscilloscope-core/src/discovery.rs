//! Finding the orchestrations running on this machine, from three
//! sources, most trusted first: (1) the run registry
//! ([`crate::registry`]); (2) a `ps -axo pid=,args=` scan for `cof
//! run`/`electricity` processes carrying `--events`/`--live-state`;
//! (3) a `state.live.json` modified in the last ten seconds, under
//! the current directory or one level of subdirectories. A run
//! found more than once counts once -- deduplicated first by pid,
//! then by its `--live-state` path.
//!
//! The process scan and its own command-line parsing are pure
//! functions ([`parse_ps_scan`], [`match_scanned_process`]) behind
//! two small, injectable traits ([`ProcessScanner`], [`ProcessCwd`]),
//! so a test exercises every case from a canned sample, never a real
//! process on the machine running it.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use crate::registry::{Liveness, RegistryEntry, engine_invocation, read_entries};

/// One orchestration run found by [`discover_runs`], from whichever
/// source first named it -- every field but `pid` is optional, since
/// the weakest source (a `state.live.json` found in the current
/// directory) knows only where it is, not yet what it runs.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct DiscoveredRun {
    pub run_id: Option<String>,
    pub orchestration: Option<String>,
    pub config: Option<String>,
    pub engine: Option<String>,
    pub pid: Option<u32>,
    pub launcher: Option<String>,
    pub run_dir: Option<PathBuf>,
    pub events: Option<PathBuf>,
    pub live_state: Option<PathBuf>,
    pub started_at: Option<String>,
    /// This run's own label (issue #752), already [`crate::names::
    /// clean_label`]'d -- read from `events`' own `run_start` line
    /// first, else `live_state`'s own `runtime.last_run.label`,
    /// backfilled by [`discover_runs`] the same way `run_id` is for
    /// a scanned process, for every source here (the registry never
    /// knows it, having been written before `run_start` arrived).
    pub label: Option<String>,
}

impl From<RegistryEntry> for DiscoveredRun {
    fn from(entry: RegistryEntry) -> Self {
        DiscoveredRun {
            run_id: Some(entry.run_id),
            orchestration: Some(entry.orchestration),
            config: entry.config,
            engine: Some(entry.engine),
            pid: Some(entry.pid),
            launcher: Some(entry.launcher),
            run_dir: Some(PathBuf::from(entry.run_dir)),
            events: Some(PathBuf::from(entry.events)),
            live_state: Some(PathBuf::from(entry.live_state)),
            started_at: Some(entry.started_at),
            label: None,
        }
    }
}

/// Every `pid`/`args` pair currently on the machine -- behind a
/// trait so a test supplies a canned sample instead of scanning the
/// real machine's own processes.
pub trait ProcessScanner {
    fn scan(&self) -> Vec<(u32, String)>;
}

/// A [`ProcessScanner`] that never finds anything -- `OSI_PROCESS_
/// SCAN=0`'s own "no process scan" (and every test that must never
/// let the real machine's own processes affect its outcome).
pub struct NullProcessScanner;

impl ProcessScanner for NullProcessScanner {
    fn scan(&self) -> Vec<(u32, String)> {
        Vec::new()
    }
}

/// [`ProcessScanner`] backed by a real `ps -ww -axo pid=,args=` call.
/// Windows has no `ps`: only the registry finds runs there.
pub struct RealProcessScanner;

impl ProcessScanner for RealProcessScanner {
    fn scan(&self) -> Vec<(u32, String)> {
        crate::system::processes()
    }
}

/// The process scan's own `ps` call, with `-ww` for the same reason
/// as [`crate::registry::liveness_ps_command`]: whole command lines,
/// whatever `$COLUMNS` says.
#[cfg(unix)]
pub fn scan_ps_command() -> std::process::Command {
    let mut command = std::process::Command::new("ps");
    command.args(["-ww", "-axo", "pid=,args="]);
    command
}

/// Parses `ps -axo pid=,args=`'s own output into `(pid, args)` pairs
/// -- pulled out of [`RealProcessScanner`] so a test exercises it
/// from a canned sample, one of this module's own required tests
/// (issue #698).
pub fn parse_ps_scan(text: &str) -> Vec<(u32, String)> {
    text.lines()
        .filter_map(|line| {
            let line = line.trim_start();
            let (pid_str, rest) = line.split_once(char::is_whitespace)?;
            let pid: u32 = pid_str.parse().ok()?;
            Some((pid, rest.trim_start().to_string()))
        })
        .collect()
}

/// A scanned process's own working directory, used to resolve a
/// relative `--events`/`--live-state` path -- behind a trait since
/// not every platform exposes this at all (macOS has no `/proc`);
/// [`RealProcessCwd`] answers `None` wherever it can't, and
/// [`match_scanned_process`] then shows that path as given rather
/// than failing.
pub trait ProcessCwd {
    fn cwd_of(&self, pid: u32) -> Option<PathBuf>;
}

pub struct RealProcessCwd;

impl ProcessCwd for RealProcessCwd {
    #[cfg(target_os = "linux")]
    fn cwd_of(&self, pid: u32) -> Option<PathBuf> {
        std::fs::read_link(format!("/proc/{pid}/cwd")).ok()
    }

    #[cfg(not(target_os = "linux"))]
    fn cwd_of(&self, _pid: u32) -> Option<PathBuf> {
        None
    }
}

fn resolve_maybe_relative(path: &str, cwd: Option<&Path>) -> PathBuf {
    let p = Path::new(path);
    if p.is_absolute() {
        return p.to_path_buf();
    }
    match cwd {
        Some(dir) => dir.join(p),
        None => p.to_path_buf(),
    }
}

/// Matches one scanned `(pid, args)` pair against `cof run`/
/// `electricity` invocations carrying `--events`/`--live-state` --
/// `None` for anything else (an unrelated process, or a
/// `cof`/`electricity` invocation with neither flag, which this scan
/// can't observe at all). A relative
/// `--events`/`--live-state`/`--out`/`--config` path is resolved
/// against `cwd` when given, else shown as-is.
///
/// `cof run <doc> [--config <cfg>] --quiet --live-state <path> --out
/// <path> [--events <path>] [-e k=v]... [--label TEXT]`, the same with
/// `electricity run`, and `electricity <config> <doc> [-e k=v]... --out <path> [--events
/// <path>] [--live-state <path>] [--label TEXT]`
/// (`oscilloscope_core::engine`'s own two `command` builders) are
/// the only shapes this ever needs to parse: a plain
/// `split_whitespace` is enough for them, since osi never invokes
/// either engine with a path argument containing a space -- but
/// `--label`'s own value can be several words (issue #752), so the
/// loop below treats every token after `--label` as part of it, up
/// to the next token starting with `-`, rather than splitting on
/// whitespace there too. A label containing its own `-`-prefixed
/// word (`--label "--urgent fix"`) still confuses this the same way
/// a path with a space would; this scan never reads a label's own
/// value regardless, falling back to the run's own `events`/`live_
/// state` for it instead (`discovered_label`), so a mis-parsed
/// argument here costs this one source a correct document/config
/// pair at worst, never a wrong label. `cof` is a pip console
/// script, so a real `cof run`'s own command line names the Python
/// interpreter first and `cof` second; [`engine_invocation`]
/// recognises that shape the same way liveness does.
pub fn match_scanned_process(
    pid: u32,
    args_line: &str,
    cwd: Option<&Path>,
) -> Option<DiscoveredRun> {
    let tokens: Vec<&str> = args_line.split_whitespace().collect();
    let (engine, after_bin) = engine_invocation(&tokens)?;
    // `electricity run` takes what `cof run` does; without the word,
    // electricity's config comes before its document.
    let says_run = tokens.get(after_bin) == Some(&"run");
    if engine == "cof" && !says_run {
        return None;
    }
    let positional_start = after_bin + usize::from(says_run);

    let mut events: Option<&str> = None;
    let mut live_state: Option<&str> = None;
    let mut out: Option<&str> = None;
    let mut config_flag: Option<&str> = None;
    let mut as_path: Option<&str> = None;
    let mut positionals: Vec<&str> = Vec::new();
    let mut i = positional_start;
    while i < tokens.len() {
        match tokens[i] {
            "--events" => {
                events = tokens.get(i + 1).copied();
                i += 2;
            }
            "--live-state" => {
                live_state = tokens.get(i + 1).copied();
                i += 2;
            }
            "--out" | "-o" => {
                out = tokens.get(i + 1).copied();
                i += 2;
            }
            "--config" | "-c" => {
                config_flag = tokens.get(i + 1).copied();
                i += 2;
            }
            // `changed.yml --as issue.yml` runs the text of the first in
            // place of the second, which is the document (issue #1130).
            "--as" => {
                as_path = tokens.get(i + 1).copied();
                i += 2;
            }
            // Every other option of `cof run` with a value:
            // `tests/test_osi_process_scan.py` finds one that is missing.
            "-e"
            | "--adapter"
            | "--allow-capabilities"
            | "--answers"
            | "--decompose-out"
            | "--from"
            | "--max-cost"
            | "--max-time"
            | "--max-tokens"
            | "--model"
            | "--profile"
            | "--profile-from-state"
            | "--resume"
            | "--set"
            | "--state"
            | "-s"
            | "--until" => {
                i += 2;
            }
            // `--label TEXT` (issue #752): never read here (osi
            // backfills the real, engine-cleaned label from
            // `events`/`live_state` instead), but its own value
            // still needs skipping explicitly -- otherwise the
            // generic flag fallback below would leave it to be
            // picked up as a stray positional (or several: a multi-
            // word label splits on whitespace the same as every
            // other token here) by the branch after it. Every token
            // up to the next one starting with `-` is this label's
            // own, however many words it has.
            "--label" => {
                i += 1;
                while tokens.get(i).is_some_and(|t| !t.starts_with('-')) {
                    i += 1;
                }
            }
            t if t.starts_with('-') => {
                i += 1;
            }
            t => {
                positionals.push(t);
                i += 1;
            }
        }
    }

    // "carrying --events/--live-state": a cof/electricity process
    // with neither flag can't be told apart from one osi never
    // started watching at all (no observation files to find it by).
    if events.is_none() && live_state.is_none() {
        return None;
    }

    let (orchestration, config) = if says_run {
        (
            as_path.or(positionals.first().copied()).map(str::to_string),
            config_flag.map(str::to_string),
        )
    } else {
        // `electricity <config> <doc> ...`: the first positional is
        // the config, the second the document.
        (
            positionals.get(1).map(|s| s.to_string()),
            positionals.first().map(|s| s.to_string()),
        )
    };

    let run_dir = out
        .or(events)
        .or(live_state)
        .map(|p| resolve_maybe_relative(p, cwd))
        .and_then(|p| p.parent().map(Path::to_path_buf));

    Some(DiscoveredRun {
        run_id: None,
        orchestration,
        config,
        engine: Some(engine.to_string()),
        pid: Some(pid),
        launcher: None,
        label: None,
        run_dir,
        events: events.map(|p| resolve_maybe_relative(p, cwd)),
        live_state: live_state.map(|p| resolve_maybe_relative(p, cwd)),
        started_at: None,
    })
}

/// How fresh a `state.live.json` found in the current directory (or
/// one level of subdirectories) must be to count as running.
const LIVE_STATE_FRESHNESS: Duration = Duration::from_secs(10);

/// `events`'s own first line, parsed once as JSON -- `None` for a
/// missing, empty or unparseable file, or a first line that isn't
/// valid JSON at all. Reads only that one line (a `BufRead`, never
/// the whole file into memory): the first line is always `run_start`
/// when the stream has one, so nothing here ever reads any further.
fn first_event(events: &Path) -> Option<serde_json::Value> {
    use std::io::BufRead;
    let file = std::fs::File::open(events).ok()?;
    let mut first_line = String::new();
    std::io::BufReader::new(file)
        .read_line(&mut first_line)
        .ok()?;
    serde_json::from_str(first_line.trim_end()).ok()
}

/// The document and `run_id` (issue #717) `events`'s own first line
/// names, read together off one [`first_event`] call rather than two
/// separate reads of the same file.
pub(crate) fn orchestration_and_run_id_from_events_first_line(
    events: &Path,
) -> (Option<String>, Option<String>) {
    let Some(value) = first_event(events) else {
        return (None, None);
    };
    let orchestration = value
        .get("orchestration")
        .and_then(|v| v.as_str())
        .map(str::to_string);
    let run_id = value
        .get("run_id")
        .and_then(|v| v.as_str())
        .map(str::to_string);
    (orchestration, run_id)
}

/// `run_id`, from `state.live.json` ([`crate::model::run_id`])
/// -- the fallback issue #717 names for a run found with no
/// `--events` stream of its own at all (`osi watch` of a bare
/// `state.live.json`).
fn run_id_from_state_file(live_state: &Path) -> Option<String> {
    let bytes = std::fs::read(live_state).ok()?;
    let value: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    crate::model::run_id(&value).map(str::to_string)
}

/// `label` (issue #752), cleaned, from `events`' own first line --
/// `None` for a stream with no `run_start` carrying one at all.
fn label_from_events_first_line(events: &Path) -> Option<String> {
    let value = first_event(events)?;
    let raw = value.get("label")?.as_str()?;
    crate::names::clean_label(raw)
}

/// `label`, cleaned, from `state.live.json`'s own `runtime.last_run.
/// label` -- the fallback issue #752 names for a run found with no
/// `--events` stream of its own at all, the same shape `run_id_
/// from_state_file`'s own fallback already uses.
fn label_from_state_file(live_state: &Path) -> Option<String> {
    let bytes = std::fs::read(live_state).ok()?;
    let value: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    let raw = value.pointer("/runtime/last_run/label")?.as_str()?;
    crate::names::clean_label(raw)
}

/// `label` (issue #752), events' own first line preferred over
/// `state.live.json`'s `runtime.last_run.label` -- the same
/// preference order [`discovered_run_id`] already uses for `run_id`.
fn discovered_label(events: Option<&Path>, live_state: Option<&Path>) -> Option<String> {
    events
        .and_then(label_from_events_first_line)
        .or_else(|| live_state.and_then(label_from_state_file))
}

/// `run_id` (issue #717), events' own first line preferred over
/// `state.live.json`'s own -- either, both or neither of
/// `events`/`live_state` may be known, and this never fails just
/// because one is absent or unreadable.
fn discovered_run_id(events: Option<&Path>, live_state: Option<&Path>) -> Option<String> {
    events
        .and_then(|e| orchestration_and_run_id_from_events_first_line(e).1)
        .or_else(|| live_state.and_then(run_id_from_state_file))
}

fn live_state_run_if_fresh(dir: &Path, now: SystemTime) -> Option<DiscoveredRun> {
    let live_state = dir.join("state.live.json");
    let modified = std::fs::metadata(&live_state).ok()?.modified().ok()?;
    let age = now.duration_since(modified).ok()?;
    if age > LIVE_STATE_FRESHNESS {
        return None;
    }
    let events = dir.join("events.jsonl");
    let events = events.exists().then_some(events);
    let (orchestration, run_id) = match events.as_deref() {
        Some(e) => orchestration_and_run_id_from_events_first_line(e),
        None => (None, None),
    };
    let run_id = run_id.or_else(|| run_id_from_state_file(&live_state));
    // `label` stays `None` here -- `discover_runs`'s own backfill
    // loop reads this run's `events`/`live_state` for it exactly
    // once; computing it here too, ahead of that, used to parse
    // `state.live.json` a second time for every run this source
    // found with no label at all, on every refresh.
    Some(DiscoveredRun {
        run_id,
        run_dir: Some(dir.to_path_buf()),
        live_state: Some(live_state),
        events,
        orchestration,
        ..Default::default()
    })
}

/// Scans `cwd` and one level of its subdirectories for a
/// `state.live.json` modified within [`LIVE_STATE_FRESHNESS`] of
/// `now` (the third discovery source) -- `now` is the caller's own,
/// so a test fixes it rather than racing the real clock.
pub fn scan_live_state_in_cwd(cwd: &Path, now: SystemTime) -> Vec<DiscoveredRun> {
    let mut found = Vec::new();
    if let Some(run) = live_state_run_if_fresh(cwd, now) {
        found.push(run);
    }
    if let Ok(read_dir) = std::fs::read_dir(cwd) {
        for item in read_dir.flatten() {
            let path = item.path();
            if path.is_dir() {
                if let Some(run) = live_state_run_if_fresh(&path, now) {
                    found.push(run);
                }
            }
        }
    }
    found
}

/// One plain line per running run (bare `osi` without a TTY, or
/// with `--log`, prints one of these per [`discover_runs`] result
/// and exits 0) -- document, its own short name (issue #717,
/// `—` before its `run_start` has arrived), config, engine, pid, run
/// directory, `"—"` for anything not known. `name` is the caller's
/// own, already [`crate::names::disambiguated_names`]'d against
/// every other run in the same listing.
pub fn format_plain_line(run: &DiscoveredRun, name: Option<&str>) -> String {
    let document = run.orchestration.as_deref().unwrap_or("—");
    let name = name.unwrap_or("—");
    let config = run.config.as_deref().unwrap_or("—");
    let engine = run.engine.as_deref().unwrap_or("—");
    let pid = run
        .pid
        .map(|p| p.to_string())
        .unwrap_or_else(|| "—".to_string());
    let run_dir = run
        .run_dir
        .as_deref()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| "—".to_string());
    format!("{document}  {name}  {config}  {engine}  pid {pid}  {run_dir}")
}

/// Merges the registry, a process scan and a `state.live.json` scan
/// of the current directory into one deduplicated list: a run found
/// twice counts once (by pid, `--live-state` path or run id: off
/// Linux a process's relative path stays relative, while the
/// current directory's scan finds the same file by its absolute
/// one), and the
/// result is ordered by `started_at` (oldest -- i.e. earliest launch
/// -- first), runs with no known `started_at` (a bare scan match, or
/// the cwd source) ordered after every run that has one. `cwd` is
/// `None` to skip the third source entirely (`OSI_PROCESS_SCAN=0`'s
/// own "no process scan, no current-directory source"); `scanner`
/// answering an empty scan already does the same for the second.
/// A run the registry has an outcome for is left out
/// ([`leave_out_finished`]).
pub fn discover_runs(
    registry_dir: Option<&Path>,
    liveness: &dyn Liveness,
    scanner: &dyn ProcessScanner,
    process_cwd: &dyn ProcessCwd,
    cwd: Option<&Path>,
    now: SystemTime,
) -> Vec<DiscoveredRun> {
    let mut runs = runs_from_sources(registry_dir, liveness, scanner, process_cwd, cwd, now);
    if let Some(dir) = registry_dir {
        leave_out_finished(&mut runs, &crate::registry::read_finished_entries(dir));
    }
    runs
}

/// A run counts as running only until its `run_end`: one the registry
/// already has an outcome for isn't found again by the process that is
/// still exiting or by its last state file. A later run can write to the
/// same file: only a run without an id is told by that.
pub fn leave_out_finished(runs: &mut Vec<DiscoveredRun>, finished: &[RegistryEntry]) {
    runs.retain(|run| {
        !finished.iter().any(|entry| match run.run_id.as_deref() {
            Some(run_id) => run_id == entry.run_id,
            None => run.live_state.as_deref() == Some(Path::new(&entry.live_state)),
        })
    });
}

/// [`discover_runs`] before the finished runs are left out, for a caller
/// that reads those itself.
pub fn runs_from_sources(
    registry_dir: Option<&Path>,
    liveness: &dyn Liveness,
    scanner: &dyn ProcessScanner,
    process_cwd: &dyn ProcessCwd,
    cwd: Option<&Path>,
    now: SystemTime,
) -> Vec<DiscoveredRun> {
    let mut runs: Vec<DiscoveredRun> = Vec::new();
    if let Some(dir) = registry_dir {
        runs.extend(
            read_entries(dir, liveness)
                .into_iter()
                .map(DiscoveredRun::from),
        );
    }

    for (pid, args_line) in scanner.scan() {
        if runs.iter().any(|r| r.pid == Some(pid)) {
            continue;
        }
        let Some(mut discovered) =
            match_scanned_process(pid, &args_line, process_cwd.cwd_of(pid).as_deref())
        else {
            continue;
        };
        if discovered.live_state.is_some()
            && runs.iter().any(|r| r.live_state == discovered.live_state)
        {
            continue;
        }
        // `match_scanned_process` is a pure function (never touches
        // the filesystem, so a test exercises it from a canned
        // command line alone) and so never learns `run_id` from the
        // command line itself -- backfilled here, the one place this
        // source is allowed to read the events/live-state files its
        // own match already pointed at.
        discovered.run_id = discovered_run_id(
            discovered.events.as_deref(),
            discovered.live_state.as_deref(),
        );
        if is_listed(&runs, discovered.run_id.as_deref()) {
            continue;
        }
        // `label` stays `None` here -- the backfill loop below, the
        // one place every source's own `events`/`live_state` is ever
        // read for a label, reads it exactly once there instead.
        runs.push(discovered);
    }

    for discovered in cwd
        .map(|cwd| scan_live_state_in_cwd(cwd, now))
        .unwrap_or_default()
    {
        if runs.iter().any(|r| r.live_state == discovered.live_state)
            || is_listed(&runs, discovered.run_id.as_deref())
        {
            continue;
        }
        runs.push(discovered);
    }

    // The registry source carries no label of its own (written
    // before `run_start` ever arrives) -- backfilled here, the one
    // place every source's own `events`/`live_state` paths are
    // already known, the same way the scanned-process source's own
    // `run_id` is backfilled above.
    for run in runs.iter_mut() {
        if run.label.is_none() {
            run.label = discovered_label(run.events.as_deref(), run.live_state.as_deref());
        }
    }

    runs.sort_by(|a, b| match (&a.started_at, &b.started_at) {
        (Some(a), Some(b)) => a.cmp(b),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => std::cmp::Ordering::Equal,
    });
    runs
}

fn is_listed(runs: &[DiscoveredRun], run_id: Option<&str>) -> bool {
    run_id.is_some() && runs.iter().any(|run| run.run_id.as_deref() == run_id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registry::{PidLiveness, RegistryEntry};
    use std::time::Duration;

    #[test]
    fn the_scan_ps_call_asks_for_whole_command_lines() {
        let command = scan_ps_command();
        let args: Vec<_> = command
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert_eq!(args, ["-ww", "-axo", "pid=,args="]);
    }

    struct AllAlive;
    impl Liveness for AllAlive {
        fn check(&self, _pid: u32) -> PidLiveness {
            PidLiveness::Alive
        }
    }

    struct NoScan;
    impl ProcessScanner for NoScan {
        fn scan(&self) -> Vec<(u32, String)> {
            Vec::new()
        }
    }

    struct FixedScan(Vec<(u32, String)>);
    impl ProcessScanner for FixedScan {
        fn scan(&self) -> Vec<(u32, String)> {
            self.0.clone()
        }
    }

    struct NoCwd;
    impl ProcessCwd for NoCwd {
        fn cwd_of(&self, _pid: u32) -> Option<PathBuf> {
            None
        }
    }

    struct FixedCwd(PathBuf);
    impl ProcessCwd for FixedCwd {
        fn cwd_of(&self, _pid: u32) -> Option<PathBuf> {
            Some(self.0.clone())
        }
    }

    #[test]
    fn format_plain_line_shows_an_em_dash_for_anything_unknown() {
        let run = DiscoveredRun {
            pid: Some(42),
            run_dir: Some(PathBuf::from("/work/run-dir")),
            ..Default::default()
        };
        assert_eq!(
            format_plain_line(&run, None),
            "—  —  —  —  pid 42  /work/run-dir"
        );
    }

    #[test]
    fn format_plain_line_shows_every_known_field() {
        let run = DiscoveredRun {
            orchestration: Some("/work/doc.yml".to_string()),
            config: Some("/work/cfg.json".to_string()),
            engine: Some("cof".to_string()),
            pid: Some(42),
            run_dir: Some(PathBuf::from("/work/run-dir")),
            ..Default::default()
        };
        assert_eq!(
            format_plain_line(&run, Some("amber-falcon")),
            "/work/doc.yml  amber-falcon  /work/cfg.json  cof  pid 42  /work/run-dir"
        );
    }

    #[test]
    fn parse_ps_scan_reads_pid_and_args() {
        let sample = "  123 cof run doc.yml --live-state /tmp/a/state.live.json\n\
                        456  electricity /tmp/cfg.json doc.yml --out /tmp/b/state.json\n";
        let parsed = parse_ps_scan(sample);
        assert_eq!(
            parsed,
            vec![
                (
                    123,
                    "cof run doc.yml --live-state /tmp/a/state.live.json".to_string()
                ),
                (
                    456,
                    "electricity /tmp/cfg.json doc.yml --out /tmp/b/state.json".to_string()
                ),
            ]
        );
    }

    #[test]
    fn parse_ps_scan_skips_unparseable_lines() {
        assert_eq!(parse_ps_scan("not-a-pid some args\n"), Vec::new());
        assert_eq!(parse_ps_scan(""), Vec::new());
    }

    #[test]
    fn match_scanned_process_reads_a_cof_run_line() {
        let run = match_scanned_process(
            123,
            "/usr/local/bin/cof run /work/doc.yml --config /work/cfg.json --quiet \
             --live-state /work/run-dir/state.live.json --out /work/run-dir/state.json \
             --events /work/run-dir/events.jsonl",
            None,
        )
        .unwrap();
        assert_eq!(run.engine, Some("cof".to_string()));
        assert_eq!(run.pid, Some(123));
        assert_eq!(run.orchestration, Some("/work/doc.yml".to_string()));
        assert_eq!(run.config, Some("/work/cfg.json".to_string()));
        assert_eq!(run.run_dir, Some(PathBuf::from("/work/run-dir")));
        assert_eq!(
            run.events,
            Some(PathBuf::from("/work/run-dir/events.jsonl"))
        );
        assert_eq!(
            run.live_state,
            Some(PathBuf::from("/work/run-dir/state.live.json"))
        );
    }

    #[test]
    fn match_scanned_process_reads_a_cof_run_line_through_its_own_interpreter() {
        // `cof` is a pip console script: a real `ps` report names the
        // Python interpreter first and `cof` second.
        let run = match_scanned_process(
            123,
            "/x/.venv/bin/python /x/.venv/bin/cof run /work/doc.yml \
             --live-state /work/run-dir/state.live.json",
            None,
        )
        .unwrap();
        assert_eq!(run.engine, Some("cof".to_string()));
        assert_eq!(run.orchestration, Some("/work/doc.yml".to_string()));
    }

    #[test]
    fn match_scanned_process_reads_an_electricity_line_config_then_doc() {
        let run = match_scanned_process(
            456,
            "electricity /work/cfg.json /work/doc.yml --out /work/run-dir/state.json \
             --events /work/run-dir/events.jsonl --live-state /work/run-dir/state.live.json",
            None,
        )
        .unwrap();
        assert_eq!(run.engine, Some("electricity".to_string()));
        assert_eq!(run.orchestration, Some("/work/doc.yml".to_string()));
        assert_eq!(run.config, Some("/work/cfg.json".to_string()));
    }

    #[test]
    fn match_scanned_process_reads_an_electricity_run_line() {
        let line = "/usr/local/bin/electricity run doc.yml --config cfg.json \
                    --live-state /tmp/r/state.live.json --events /tmp/r/events.jsonl";
        let run = match_scanned_process(9, line, None).unwrap();
        assert_eq!(run.engine.as_deref(), Some("electricity"));
        assert_eq!(run.orchestration.as_deref(), Some("doc.yml"));
        assert_eq!(run.config.as_deref(), Some("cfg.json"));

        let line = "electricity run --adapter ollama doc.yml --events /tmp/r/events.jsonl";
        let run = match_scanned_process(9, line, None).unwrap();
        assert_eq!(run.orchestration.as_deref(), Some("doc.yml"));
        assert_eq!(run.config, None);

        for state in ["-s", "--state"] {
            let line = format!("electricity run {state} saved.json doc.yml --events events.jsonl");
            let run = match_scanned_process(9, &line, None).unwrap();
            assert_eq!(run.orchestration.as_deref(), Some("doc.yml"));
        }
    }

    #[test]
    fn match_scanned_process_takes_the_path_after_as_for_the_document() {
        for words in ["changed.yml --as issue.yml", "--as issue.yml changed.yml"] {
            for engine in ["cof", "electricity"] {
                let line = format!("{engine} run {words} --config cfg.json --events events.jsonl");
                let run = match_scanned_process(9, &line, None).unwrap();
                assert_eq!(run.orchestration.as_deref(), Some("issue.yml"), "{line}");
                assert_eq!(run.config.as_deref(), Some("cfg.json"), "{line}");
            }
        }
    }

    #[test]
    fn match_scanned_process_never_takes_the_value_of_an_option_for_the_document() {
        for option in [
            "--answers answers.yml",
            "--max-cost 2",
            "--max-time 30m",
            "--max-tokens 200000",
            "--no-ask",
            "--decompose-out parts.json",
            "--from prime.b",
            "--model qwen4",
            "--profile-from-state saved.json",
            "--set prime.b.value=x",
            "--until prime.c",
        ] {
            let line = format!("cof run {option} doc.yml --events events.jsonl");
            let run = match_scanned_process(9, &line, None).unwrap();
            assert_eq!(run.orchestration.as_deref(), Some("doc.yml"), "{line}");
        }
    }

    #[test]
    fn match_scanned_process_ignores_unrelated_processes() {
        assert!(match_scanned_process(1, "python3 something.py", None).is_none());
    }

    #[test]
    fn match_scanned_process_ignores_a_cof_or_electricity_run_with_neither_flag() {
        assert!(match_scanned_process(1, "cof run doc.yml", None).is_none());
    }

    #[test]
    fn match_scanned_process_resolves_a_relative_path_against_the_process_cwd() {
        let run = match_scanned_process(
            1,
            "cof run doc.yml --live-state run-dir/state.live.json",
            Some(Path::new("/work")),
        )
        .unwrap();
        assert_eq!(
            run.live_state,
            Some(PathBuf::from("/work/run-dir/state.live.json"))
        );
    }

    #[test]
    fn match_scanned_process_shows_a_relative_path_as_given_with_no_cwd() {
        let run = match_scanned_process(
            1,
            "cof run doc.yml --live-state run-dir/state.live.json",
            None,
        )
        .unwrap();
        assert_eq!(
            run.live_state,
            Some(PathBuf::from("run-dir/state.live.json"))
        );
    }

    #[test]
    fn scan_live_state_in_cwd_finds_a_fresh_file_and_skips_a_stale_one() {
        let dir = tempfile::tempdir().unwrap();
        let fresh_dir = dir.path().join("fresh");
        let stale_dir = dir.path().join("stale");
        std::fs::create_dir(&fresh_dir).unwrap();
        std::fs::create_dir(&stale_dir).unwrap();
        std::fs::write(fresh_dir.join("state.live.json"), b"{}").unwrap();
        let stale_path = stale_dir.join("state.live.json");
        std::fs::write(&stale_path, b"{}").unwrap();
        let old = std::time::SystemTime::now() - Duration::from_secs(3600);
        let file = std::fs::File::open(&stale_path).unwrap();
        file.set_modified(old).unwrap();

        let found = scan_live_state_in_cwd(dir.path(), std::time::SystemTime::now());
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].run_dir, Some(fresh_dir));
    }

    #[test]
    fn scan_live_state_in_cwd_names_the_document_from_the_events_first_line() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("state.live.json"), b"{}").unwrap();
        std::fs::write(
            dir.path().join("events.jsonl"),
            "{\"v\":1,\"ts\":\"2026-01-01T00:00:00Z\",\"ev\":\"run_start\",\"run_id\":\"r1\",\"orchestration\":\"do.yml\"}\n",
        )
        .unwrap();

        let found = scan_live_state_in_cwd(dir.path(), std::time::SystemTime::now());
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].orchestration, Some("do.yml".to_string()));
    }

    #[test]
    fn scan_live_state_in_cwd_leaves_the_document_unknown_with_no_events_file() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("state.live.json"), b"{}").unwrap();

        let found = scan_live_state_in_cwd(dir.path(), std::time::SystemTime::now());
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].orchestration, None);
    }

    #[test]
    fn scan_live_state_in_cwd_leaves_the_label_for_discover_runs_own_backfill() {
        // `scan_live_state_in_cwd` itself never reads a label at all
        // any more (only `discover_runs`'s own backfill loop does,
        // the one place every source's `events`/`live_state` is ever
        // read for one) -- so this source's own result always comes
        // back with `label: None`, whatever the run's files actually
        // hold.
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("state.live.json"), b"{}").unwrap();
        std::fs::write(
            dir.path().join("events.jsonl"),
            "{\"v\":1,\"ts\":\"2026-01-01T00:00:00Z\",\"ev\":\"run_start\",\"run_id\":\"r1\",\"orchestration\":\"do.yml\",\"label\":\"ticket 42\"}\n",
        )
        .unwrap();

        let found = scan_live_state_in_cwd(dir.path(), std::time::SystemTime::now());
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].label, None);
    }

    #[test]
    fn discover_runs_names_a_cwd_sourced_runs_label_from_the_events_first_line() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("state.live.json"), b"{}").unwrap();
        std::fs::write(
            dir.path().join("events.jsonl"),
            "{\"v\":1,\"ts\":\"2026-01-01T00:00:00Z\",\"ev\":\"run_start\",\"run_id\":\"r1\",\"orchestration\":\"do.yml\",\"label\":\"ticket 42\"}\n",
        )
        .unwrap();

        let runs = discover_runs(
            None,
            &AllAlive,
            &NoScan,
            &NoCwd,
            Some(dir.path()),
            std::time::SystemTime::now(),
        );
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].label, Some("ticket 42".to_string()));
    }

    #[test]
    fn discover_runs_falls_back_to_a_cwd_sourced_runs_own_live_state_label_with_no_events() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("state.live.json"),
            br#"{"runtime":{"last_run":{"label":"ticket 42"}}}"#,
        )
        .unwrap();

        let runs = discover_runs(
            None,
            &AllAlive,
            &NoScan,
            &NoCwd,
            Some(dir.path()),
            std::time::SystemTime::now(),
        );
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].label, Some("ticket 42".to_string()));
        // No `run_id` in this bare `state.live.json` and no events
        // file at all -- exactly the shape a file written by
        // something other than cof/electricity can take (a label
        // with no run id known at all), which `names::
        // disambiguated_names` must never panic on (see its own
        // tests).
        assert_eq!(runs[0].run_id, None);
    }

    #[test]
    fn discover_runs_cleans_a_cwd_sourced_runs_label_holding_ansi_and_a_newline() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("state.live.json"), b"{}").unwrap();
        std::fs::write(
            dir.path().join("events.jsonl"),
            "{\"v\":1,\"ts\":\"2026-01-01T00:00:00Z\",\"ev\":\"run_start\",\"run_id\":\"r1\",\"label\":\"\\u001b[1mticket\\n42\\u001b[0m\"}\n",
        )
        .unwrap();

        let runs = discover_runs(
            None,
            &AllAlive,
            &NoScan,
            &NoCwd,
            Some(dir.path()),
            std::time::SystemTime::now(),
        );
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].label, Some("ticket 42".to_string()));
    }

    #[test]
    fn match_scanned_process_skips_the_labels_own_value_rather_than_taking_it_as_a_positional() {
        let run = match_scanned_process(
            123,
            "cof run /work/doc.yml --live-state /work/run-dir/state.live.json --label a-label",
            None,
        )
        .unwrap();
        assert_eq!(run.orchestration, Some("/work/doc.yml".to_string()));
        assert_eq!(run.label, None);
    }

    #[test]
    fn match_scanned_process_skips_every_word_of_a_multi_word_labels_own_value() {
        let run = match_scanned_process(
            123,
            "cof run /work/doc.yml --live-state /work/run-dir/state.live.json --label ticket 42 -e x=1",
            None,
        )
        .unwrap();
        // Every word up to the next `-`-prefixed token belongs to
        // the label, not to the document/config positionals a
        // one-word skip would otherwise have spilled "42" into.
        assert_eq!(run.orchestration, Some("/work/doc.yml".to_string()));
        assert_eq!(run.label, None);
    }

    #[test]
    fn match_scanned_process_never_reports_a_multi_word_labels_own_word_as_the_document() {
        // A `cof run` started by something other than osi can put
        // `--label` ahead of the document -- osi's own two command
        // builders never do (DESIGN.md §4), but a `ps` scan can see
        // any `cof`/`electricity` invocation on the machine, not
        // only ones osi started. A one-word skip used to read this
        // multi-word label's own second word, "42", as the document
        // itself; skipping every word up to the next `-`-prefixed
        // token instead at least never reports that, even though the
        // real document is lost here too (a known limit: nothing
        // marks where a positional-less label's own value ends).
        let run = match_scanned_process(
            123,
            "cof run --label ticket 42 doc.yml --live-state /work/run-dir/state.live.json",
            None,
        )
        .unwrap();
        assert_ne!(run.orchestration, Some("42".to_string()));
    }

    #[test]
    fn discover_runs_backfills_a_registry_entrys_label_from_events() {
        let dir = tempfile::tempdir().unwrap();
        let run_dir = dir.path().join("run");
        std::fs::create_dir(&run_dir).unwrap();
        std::fs::write(
            run_dir.join("events.jsonl"),
            "{\"v\":1,\"ts\":\"2026-01-01T00:00:00Z\",\"ev\":\"run_start\",\"run_id\":\"run-1\",\"label\":\"ticket 42\"}\n",
        )
        .unwrap();
        std::fs::write(run_dir.join("state.live.json"), b"{}").unwrap();
        let registry_dir = dir.path().join("registry");
        let entry = RegistryEntry {
            run_id: "run-1".to_string(),
            orchestration: "/work/doc.yml".to_string(),
            config: None,
            engine: "cof".to_string(),
            pid: 123,
            launcher: "osi 0.1.0".to_string(),
            run_dir: run_dir.to_string_lossy().into_owned(),
            events: run_dir.join("events.jsonl").to_string_lossy().into_owned(),
            live_state: run_dir
                .join("state.live.json")
                .to_string_lossy()
                .into_owned(),
            started_at: "2026-01-01T00:00:00Z".to_string(),
            end: None,
        };
        crate::registry::write_entry(&registry_dir, &entry).unwrap();

        let runs = discover_runs(
            Some(&registry_dir),
            &AllAlive,
            &NoScan,
            &NoCwd,
            None,
            std::time::SystemTime::now(),
        );
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].label, Some("ticket 42".to_string()));
    }

    #[test]
    fn discover_runs_dedups_a_registry_entry_also_found_by_the_scan() {
        let dir = tempfile::tempdir().unwrap();
        let entry = RegistryEntry {
            run_id: "run-1".to_string(),
            orchestration: "/work/doc.yml".to_string(),
            config: None,
            engine: "cof".to_string(),
            pid: 123,
            launcher: "osi 0.1.0".to_string(),
            run_dir: "/work/run-dir".to_string(),
            events: "/work/run-dir/events.jsonl".to_string(),
            live_state: "/work/run-dir/state.live.json".to_string(),
            started_at: "2026-01-01T00:00:00Z".to_string(),
            end: None,
        };
        crate::registry::write_entry(dir.path(), &entry).unwrap();

        let scan = FixedScan(vec![(
            123,
            "cof run /work/doc.yml --live-state /work/run-dir/state.live.json".to_string(),
        )]);
        let empty_cwd = tempfile::tempdir().unwrap();
        let runs = discover_runs(
            Some(dir.path()),
            &AllAlive,
            &scan,
            &NoCwd,
            Some(empty_cwd.path()),
            std::time::SystemTime::now(),
        );
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].run_id, Some("run-1".to_string()));
    }

    #[test]
    fn discover_runs_dedups_two_scanned_processes_sharing_a_live_state_path() {
        // Same `--live-state` path, different pid -- the registry
        // key (pid) can't tell these apart, but the live-state path
        // can (issue #698's "a run found twice counts once (pid,
        // then the `--live-state` path)").
        let scan = FixedScan(vec![
            (
                1,
                "cof run doc.yml --live-state /work/run-dir/state.live.json".to_string(),
            ),
            (
                2,
                "cof run doc.yml --live-state /work/run-dir/state.live.json".to_string(),
            ),
        ]);
        let empty_cwd = tempfile::tempdir().unwrap();
        let runs = discover_runs(
            None,
            &AllAlive,
            &scan,
            &NoCwd,
            Some(empty_cwd.path()),
            std::time::SystemTime::now(),
        );
        assert_eq!(runs.len(), 1);
    }

    #[test]
    fn discover_runs_dedups_a_scanned_process_also_found_by_the_cwd_scan() {
        let cwd = tempfile::tempdir().unwrap();
        std::fs::write(cwd.path().join("state.live.json"), b"{}").unwrap();
        let live_state = cwd.path().join("state.live.json");
        let scan = FixedScan(vec![(
            1,
            format!("cof run doc.yml --live-state {}", live_state.display()),
        )]);
        let runs = discover_runs(
            None,
            &AllAlive,
            &scan,
            &NoCwd,
            Some(cwd.path()),
            std::time::SystemTime::now(),
        );
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].pid, Some(1));
    }

    /// `path` as a process started in this test's own directory would
    /// be given it.
    fn relative_to_current_dir(path: &Path) -> PathBuf {
        let up = std::env::current_dir().unwrap().components().count() - 1;
        let up: PathBuf = std::iter::repeat_n("..", up).collect();
        up.join(path.strip_prefix("/").unwrap())
    }

    #[test]
    fn discover_runs_lists_a_run_with_a_relative_live_state_once() {
        let cwd = tempfile::tempdir().unwrap();
        let run_dir = cwd.path().join("run");
        std::fs::create_dir(&run_dir).unwrap();
        std::fs::write(
            run_dir.join("state.live.json"),
            r#"{"runtime":{"last_run":{"run_id":"r1"}}}"#,
        )
        .unwrap();
        let live_state = relative_to_current_dir(&run_dir.join("state.live.json"));
        let scan = FixedScan(vec![(
            1,
            format!("cof run doc.yml --live-state {}", live_state.display()),
        )]);
        let runs = discover_runs(
            None,
            &AllAlive,
            &scan,
            &NoCwd,
            Some(cwd.path()),
            std::time::SystemTime::now(),
        );
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].pid, Some(1));
        assert_eq!(runs[0].run_id.as_deref(), Some("r1"));
    }

    #[test]
    fn discover_runs_orders_by_started_at_oldest_first() {
        let dir = tempfile::tempdir().unwrap();
        let later = RegistryEntry {
            started_at: "2026-01-01T00:00:05Z".to_string(),
            ..sample_entry_for_order("later", 2)
        };
        let earlier = RegistryEntry {
            started_at: "2026-01-01T00:00:00Z".to_string(),
            ..sample_entry_for_order("earlier", 1)
        };
        crate::registry::write_entry(dir.path(), &later).unwrap();
        crate::registry::write_entry(dir.path(), &earlier).unwrap();

        let empty_cwd = tempfile::tempdir().unwrap();
        let runs = discover_runs(
            Some(dir.path()),
            &AllAlive,
            &NoScan,
            &NoCwd,
            Some(empty_cwd.path()),
            std::time::SystemTime::now(),
        );
        assert_eq!(
            runs.iter().map(|r| r.run_id.clone()).collect::<Vec<_>>(),
            vec![Some("earlier".to_string()), Some("later".to_string())]
        );
    }

    fn sample_entry_for_order(run_id: &str, pid: u32) -> RegistryEntry {
        RegistryEntry {
            run_id: run_id.to_string(),
            orchestration: "/work/doc.yml".to_string(),
            config: None,
            engine: "cof".to_string(),
            pid,
            launcher: "osi 0.1.0".to_string(),
            run_dir: "/work/run-dir".to_string(),
            events: "/work/run-dir/events.jsonl".to_string(),
            live_state: format!("/work/run-dir-{pid}/state.live.json"),
            started_at: String::new(),
            end: None,
        }
    }

    #[test]
    fn discover_runs_orders_a_run_with_no_started_at_after_those_with_one() {
        let scan = FixedScan(vec![(
            1,
            "cof run doc.yml --live-state /work/run-dir/state.live.json".to_string(),
        )]);
        let dir = tempfile::tempdir().unwrap();
        crate::registry::write_entry(
            dir.path(),
            &RegistryEntry {
                started_at: "2026-01-01T00:00:00Z".to_string(),
                ..sample_entry_for_order("known", 2)
            },
        )
        .unwrap();
        let empty_cwd = tempfile::tempdir().unwrap();
        let runs = discover_runs(
            Some(dir.path()),
            &AllAlive,
            &scan,
            &NoCwd,
            Some(empty_cwd.path()),
            std::time::SystemTime::now(),
        );
        assert_eq!(runs.len(), 2);
        assert_eq!(runs[0].run_id, Some("known".to_string()));
        assert_eq!(runs[1].started_at, None);
    }

    #[test]
    fn process_cwd_trait_is_consulted_for_a_relative_path() {
        let scan = FixedScan(vec![(
            1,
            "cof run doc.yml --live-state run-dir/state.live.json".to_string(),
        )]);
        let empty_cwd = tempfile::tempdir().unwrap();
        let runs = discover_runs(
            None,
            &AllAlive,
            &scan,
            &FixedCwd(PathBuf::from("/work")),
            Some(empty_cwd.path()),
            std::time::SystemTime::now(),
        );
        assert_eq!(
            runs[0].live_state,
            Some(PathBuf::from("/work/run-dir/state.live.json"))
        );
    }
}
