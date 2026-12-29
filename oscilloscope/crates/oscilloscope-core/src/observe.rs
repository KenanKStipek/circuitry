//! The live-state poller and the `--events` tailer (DESIGN.md §3 and
//! §6.1): polling every 100 ms rather than `notify`, since the live
//! file is replaced by rename on every write, and reading a partial
//! JSONL line safely at EOF while a write is in progress.

use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde_json::Value;

use crate::system::file_identity;

pub const POLL_INTERVAL: std::time::Duration = std::time::Duration::from_millis(100);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FileFingerprint {
    mtime: Option<SystemTime>,
    len: u64,
    identity: (u64, u64),
}

fn fingerprint(path: &Path) -> Option<FileFingerprint> {
    let meta = fs::metadata(path).ok()?;
    Some(FileFingerprint {
        mtime: meta.modified().ok(),
        len: meta.len(),
        identity: file_identity(&meta),
    })
}

/// Polls a live-state file (`state.live.json`/`state.json`) every call,
/// returning a freshly parsed snapshot only when the file's mtime, size
/// or inode changed since the last call that returned `Some` — the file
/// is replaced by rename on every write (DESIGN.md §1.1), so a change
/// in any of those three means a new, complete write landed.
pub struct LiveStatePoller {
    path: PathBuf,
    last: Option<FileFingerprint>,
    /// The file's bytes, read into the same buffer on every poll, so
    /// a state of tens of megabytes isn't allocated afresh each time
    /// it changes (issue #865). It is kept between polls on purpose:
    /// on the large-state benchmark, keeping it gives a lower resident
    /// peak than freeing it after each parse, which leaves the
    /// allocator a new, slightly larger block to find every time.
    bytes: Vec<u8>,
}

impl LiveStatePoller {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        LiveStatePoller {
            path: path.into(),
            last: None,
            bytes: Vec::new(),
        }
    }

    /// Returns `Some(snapshot)` when the file changed and parsed
    /// cleanly. A change caught mid-write (invalid JSON) is not an
    /// error: the next poll picks up the completed write, since the
    /// fingerprint will have changed again by then. A missing file (no
    /// run started yet, or an engine that doesn't write one) is not an
    /// error either.
    pub fn poll(&mut self) -> Option<Value> {
        let fp = fingerprint(&self.path)?;
        if Some(fp) == self.last {
            return None;
        }
        let Ok(mut file) = File::open(&self.path) else {
            return None;
        };
        let size = file.metadata().map_or(0, |meta| meta.len() as usize);
        self.bytes.clear();
        // Grows by doubling, so a state that grows by a little on
        // every write doesn't get a new buffer on every poll.
        self.bytes.reserve(size);
        if file.read_to_end(&mut self.bytes).is_err() {
            return None;
        }
        let Ok(value) = serde_json::from_slice(&self.bytes) else {
            return None;
        };
        self.last = Some(fp);
        Some(value)
    }
}

/// Tails a JSONL file from the start, safely across partial lines
/// (DESIGN.md §3's flushing rules: one `write()` per whole line, so a
/// reader never sees a torn line except a trailing one still being
/// written).
pub struct EventsTailer {
    path: PathBuf,
    offset: u64,
    partial: String,
    /// The last file this tailer actually read from, by device and
    /// inode (issue #433): a replacement file that happens to be
    /// *longer* than `offset` isn't caught by the length check alone
    /// (a fresh run reusing the same path, started again right after
    /// a short one) -- without this, the tailer would seek into the
    /// new file at a leftover offset from the old one and read
    /// nonsense from the middle of it instead of starting over.
    identity: Option<(u64, u64)>,
    /// The file's own first complete line, the last time this
    /// tailer actually read one (issue #870): a replacement that
    /// reuses the same path's own inode -- an in-place truncate, not
    /// a rename, which a run that gets replaced soon after its own
    /// start (DESIGN.md's own "replaced while still running" rule)
    /// can easily do, since its own short-lived content is no
    /// longer than the new run's own first few lines -- defeats the
    /// length and identity checks above entirely: neither the
    /// length nor the inode need differ at all. Comparing the first
    /// line's own bytes instead catches it regardless, since a
    /// truncated-and-rewritten file's first line (its own
    /// `run_start`) is always different content from whatever was
    /// there before. Only ever compared once a *complete* line has
    /// been read on both sides (`read_first_line`'s own contract) --
    /// a first line caught mid-write on one poll and completed by
    /// the next must never read as "changed" against itself.
    first_line: Option<Vec<u8>>,
    /// Set the moment a `poll` detects the truncation/replacement
    /// above, and left set across calls that turn up nothing new
    /// yet -- `osi watch`'s own run-switch detection (issue #870)
    /// reads this to tell a `run_start` read off an ordinary,
    /// continuing file (never a new run on its own) from one read
    /// right after this tailer started over (which is, unless it
    /// names the very run already on screen). Cleared only by
    /// [`EventsTailer::clear_restart_pending`], once a caller has
    /// actually found that `run_start` and used it -- a replacement
    /// whose own first line hasn't landed yet on the poll that first
    /// noticed it must not be forgotten before a later poll gets to
    /// read it.
    restart_pending: bool,
}

/// Reads *file*'s own first line, from the start, up to the first
/// `\n` within *cap* bytes -- `None` with no complete line there yet
/// (an empty file, or one whose first line is still being written),
/// never a partial fragment: a caller comparing this against an
/// earlier complete line must never see a still-growing one read as
/// "changed" purely because it isn't finished yet. Leaves *file*'s
/// own cursor wherever this read ends; every caller here re-seeks
/// before reading anything else regardless.
fn read_first_line(file: &mut File, cap: usize) -> Option<Vec<u8>> {
    file.seek(SeekFrom::Start(0)).ok()?;
    let mut buf = vec![0u8; cap];
    let n = file.read(&mut buf).ok()?;
    buf.truncate(n);
    let newline_at = buf.iter().position(|&b| b == b'\n')?;
    buf.truncate(newline_at);
    Some(buf)
}

impl EventsTailer {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        EventsTailer {
            path: path.into(),
            offset: 0,
            partial: String::new(),
            identity: None,
            first_line: None,
            restart_pending: false,
        }
    }

    /// Whether a truncation or replacement has been seen since the
    /// last [`EventsTailer::clear_restart_pending`] (issue #870).
    pub fn restart_pending(&self) -> bool {
        self.restart_pending
    }

    /// Clears [`EventsTailer::restart_pending`] -- called once a
    /// caller has actually read the replacement's own `run_start`
    /// and acted on it (whether that named a new run or the same one
    /// rewritten in place).
    pub fn clear_restart_pending(&mut self) {
        self.restart_pending = false;
    }

    /// Returns every newly complete line since the last call, parsed as
    /// JSON. A line that fails to parse is skipped (never crashes the
    /// poll loop) — the format promises whole lines, not valid ones
    /// forever, and a reader that can't make sense of one future field
    /// should not stop reading the rest of the stream.
    pub fn poll(&mut self) -> Vec<Value> {
        let Ok(mut file) = File::open(&self.path) else {
            return Vec::new();
        };
        let Ok(meta) = file.metadata() else {
            return Vec::new();
        };
        let identity = file_identity(&meta);
        const FIRST_LINE_CAP: usize = 4096;
        let first_line = read_first_line(&mut file, FIRST_LINE_CAP);
        let first_line_changed =
            self.first_line.is_some() && first_line.is_some() && first_line != self.first_line;
        if meta.len() < self.offset
            || self.identity.is_some_and(|prev| prev != identity)
            || first_line_changed
        {
            // Truncated, or a different file at the same path
            // entirely: replaced by rename (the length check alone
            // misses a replacement that happens to be longer than
            // the old offset), or truncated in place with a new
            // first line that happens to leave the length and the
            // inode alike unchanged -- start over either way.
            self.offset = 0;
            self.partial.clear();
            self.restart_pending = true;
        }
        self.identity = Some(identity);
        if first_line.is_some() {
            self.first_line = first_line;
        }
        if meta.len() == self.offset {
            return Vec::new();
        }
        if file.seek(SeekFrom::Start(self.offset)).is_err() {
            return Vec::new();
        }
        let mut bytes = Vec::new();
        if file.read_to_end(&mut bytes).is_err() {
            return Vec::new();
        }
        // Not `meta.len()`: the read above reads to whatever EOF is
        // *now*, which can be past the length `meta` reported if the
        // file grew between the two calls. Advancing by the metadata's
        // (possibly stale) length instead would leave the next poll
        // re-reading -- and re-emitting -- the overlap.
        self.offset += bytes.len() as u64;
        // Lossy, not `String::from_utf8` (issue #433): cof writes
        // ASCII JSON, so this never actually loses anything in
        // practice, but a strict decode failing here would leave
        // `self.partial` holding bytes this tailer can never advance
        // past -- the same offset, the same error, forever. A lossy
        // decode always makes progress; any byte range it had to
        // substitute just fails that one line's own JSON parse below,
        // the same tolerance an unparseable-but-valid line already
        // gets.
        let buf = String::from_utf8_lossy(&bytes).into_owned();

        self.partial.push_str(&buf);
        let mut lines = Vec::new();
        let ends_with_newline = self.partial.ends_with('\n');
        let mut parts: Vec<&str> = self.partial.split('\n').collect();
        let trailing = if ends_with_newline {
            ""
        } else {
            parts.pop().unwrap_or("")
        };
        for line in &parts {
            if line.is_empty() {
                continue;
            }
            if let Ok(value) = serde_json::from_str::<Value>(line) {
                lines.push(value);
            }
        }
        self.partial = trailing.to_string();
        lines
    }
}

/// Issue #637: how much of an agent step's own transcript
/// (`docs/plugins/agent.md`) osi ever reads -- a step whose own file
/// has grown far larger than this still costs a bounded read every
/// poll, never a read proportional to the whole file.
pub const TRANSCRIPT_TAIL_BYTES: u64 = 64 * 1024;

/// Reads the last `max_bytes` of `path` and returns its complete JSON
/// lines, oldest first, parsed. Deliberately stateless (no offset kept
/// between calls, unlike [`EventsTailer`]): the step this reads for
/// changes with the user's own focus, is only read at all while that
/// step is on screen, and this crate's own transcript lines are meant
/// to be read as a *tail* -- the newest 64 KiB, not everything since
/// the last poll -- so there is nothing worth remembering between one
/// call and the next.
///
/// Tolerant of everything DESIGN.md's own transcript-tailing rules
/// name: a missing or unreadable file (`Vec::new()`, not an error), a
/// last line still being written (parsed only once it is complete --
/// a trailing partial line is dropped), and a file replaced mid-run
/// (the next call simply opens whatever is at `path` now; there is no
/// stale offset to seek into the wrong place with). When the file is
/// larger than `max_bytes`, the read starts partway through a line
/// that was already complete elsewhere in the file -- that one partial
/// first line is dropped too, same as the trailing one, so a reader
/// never sees a torn line from either end of the window.
pub fn tail_transcript_lines(path: &Path, max_bytes: u64) -> Vec<Value> {
    let Ok(meta) = std::fs::metadata(path) else {
        return Vec::new();
    };
    transcript_lines_before(path, meta.len(), max_bytes)
}

/// [`tail_transcript_lines`] of the file's first `end` bytes.
fn transcript_lines_before(path: &Path, end: u64, max_bytes: u64) -> Vec<Value> {
    let start = end.saturating_sub(max_bytes);
    let Some(bytes) = read_range(path, start, end) else {
        return Vec::new();
    };
    let (_, lines) = complete_lines(&bytes, start);
    lines
        .split(|&b| b == b'\n')
        .filter_map(|line| serde_json::from_slice::<Value>(line).ok())
        .collect()
}

fn read_range(path: &Path, start: u64, end: u64) -> Option<Vec<u8>> {
    let mut file = File::open(path).ok()?;
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut bytes = Vec::new();
    file.take(end - start).read_to_end(&mut bytes).ok()?;
    Some(bytes)
}

/// The whole lines in `bytes`, read from `start`, and where they begin
/// in it: neither a line cut by `start` nor one still being written.
fn complete_lines(bytes: &[u8], start: u64) -> (usize, &[u8]) {
    let after = |newline: Option<usize>| newline.map_or(0, |at| at + 1);
    let first = match start {
        0 => 0,
        _ => after(bytes.iter().position(|&b| b == b'\n')),
    };
    let last = after(bytes.iter().rposition(|&b| b == b'\n'));
    (first, &bytes[first..last.max(first)])
}

/// Where in the file the lines of a step that ended at `finished` end:
/// a later run can have appended any number of its own to the same
/// file. It goes back `max_bytes` at a time. With it, whether a later
/// run's line follows: the step's lines end there for good.
fn step_transcript_end(
    path: &Path,
    finished: chrono::DateTime<chrono::FixedOffset>,
    max_bytes: u64,
) -> Option<(u64, bool)> {
    let is_later = |line: &[u8]| {
        let line = serde_json::from_slice::<Value>(line).ok()?;
        let t = line.get("t").and_then(Value::as_str);
        Some(crate::diff::parse_instant(t?)? > finished)
    };
    let mut end = std::fs::metadata(path).ok()?.len();
    let mut later_follows = false;
    while end > 0 {
        let start = end.saturating_sub(max_bytes);
        let bytes = read_range(path, start, end)?;
        let (first, lines) = complete_lines(&bytes, start);
        // The lines are in the order of their times: one look at the
        // oldest tells whether all of them are a later run's.
        let oldest = lines.split(|&b| b == b'\n').find_map(is_later);
        if oldest == Some(false) {
            let mut own = lines.len();
            for line in lines.split_inclusive(|&b| b == b'\n').rev() {
                if is_later(line.trim_ascii_end()) != Some(true) {
                    break;
                }
                own -= line.len();
            }
            later_follows |= own < lines.len();
            return Some((start + (first + own) as u64, later_follows));
        }
        later_follows |= oldest.is_some();
        end = match oldest {
            Some(_) if first > 0 => start + first as u64,
            _ => start,
        };
    }
    Some((0, later_follows))
}

/// Whether the file is longer than its last `max_bytes`: only then can
/// a later run's lines fill all that is read of it, so that
/// [`read_step_transcript`] has to look for a finished step's end. A
/// missing or unreadable file isn't.
pub fn transcript_tail_truncated(path: &Path, max_bytes: u64) -> bool {
    std::fs::metadata(path).is_ok_and(|meta| meta.len() > max_bytes)
}

/// What the last `max_bytes` of a step's transcript say of the step:
/// the last before its end, once it has finished. `found_end` keeps that
/// end for the next read of the same step, however much later runs add
/// to the file, until the file is shorter than that.
pub fn read_step_transcript(
    transcript: &crate::transcript::StepTranscript,
    max_bytes: u64,
    found_end: &mut Option<u64>,
) -> crate::transcript::TranscriptView {
    let path = Path::new(&transcript.path);
    let finished = (transcript.finished.as_deref()).and_then(crate::diff::parse_instant);
    let len = std::fs::metadata(path).map_or(0, |meta| meta.len());
    *found_end = found_end.filter(|&end| end <= len);
    let end = match (finished, *found_end) {
        (Some(finished), found) if transcript_tail_truncated(path, max_bytes) => found
            .unwrap_or_else(|| {
                let (end, for_good) =
                    step_transcript_end(path, finished, max_bytes).unwrap_or_default();
                *found_end = for_good.then_some(end);
                end
            }),
        _ => len,
    };
    let lines = transcript_lines_before(path, end, max_bytes);
    crate::transcript::step_transcript_view(&lines, end > max_bytes, transcript)
}

/// One parsed `--events` line (DESIGN.md §3). `v`/`seq` aren't carried
/// through: osi only orders by `ts`, same as a state diff, and the
/// tailer already delivers lines in file order.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    RunStart {
        ts: String,
        run_id: String,
        /// The engine's own pid (DESIGN.md §3's format table): lets
        /// `osi watch` tell a genuine abort (the process died with no
        /// `run_end`) from a run that is simply still going, when it
        /// has no child handle of its own to `wait` on (#424).
        pid: Option<i32>,
        /// `cof`/`electricity`'s own label (`"cof"`/`"electricity"`),
        /// when the line carries one -- both engines always write it,
        /// but a stream from an older build might not. History
        /// (issue #649) records `null` rather than guessing when it's
        /// absent.
        engine: Option<String>,
        /// The run's own config path (issue #697), when the engine
        /// writes one -- neither engine does yet, so this is always
        /// `None` today; read as optional so osi already picks it up
        /// the moment either one starts to.
        config: Option<String>,
        /// The run's own label (issue #752), when the line carries
        /// one -- rendered and cleaned by the engine already, but
        /// kept raw here (uncleaned) all the same: osi cleans every
        /// label again on its own read, since a file can be written
        /// by anything, not only an engine that cleaned it first.
        label: Option<String>,
    },
    /// Sent once by a tree loop or tree dynamic before its branches
    /// start. `branches` is the true total (an `each` loop's item
    /// count, or a `dynamic`'s effect count); `concurrency`, when the
    /// stream has it, is the running ceiling (DESIGN.md §2.1 rule 4) —
    /// optional, so a stream from a `cof` built before it was added
    /// still parses.
    Dispatch {
        ts: String,
        path: String,
        branches: u64,
        concurrency: Option<u64>,
    },
    Start {
        ts: String,
        id: Option<i64>,
        path: String,
        /// Issue #861's own `label:`, rendered once right before
        /// this `start` -- present only when the effect actually
        /// has one (never an empty string).
        label: Option<String>,
    },
    /// Issue #861: a labelled loop's own pass, written right before
    /// that pass's first effect's own `start` -- only when the
    /// pass's own `label:` rendered to something non-empty. `path`
    /// is the loop's own path (an unnamed loop's own container
    /// fallback, the same one a `decision` line's path already uses
    /// for an unnamed `if`/`while`).
    Pass {
        ts: String,
        path: String,
        iteration: u64,
        label: String,
    },
    End {
        ts: String,
        id: Option<i64>,
        path: String,
        ok: bool,
        ms: Option<u64>,
        error: Option<String>,
        /// Issue #855: the effect's own sums across its attempts
        /// and fallbacks, the same figures the run totals add, on
        /// an `end` line for an effect that made an adapter call --
        /// `None` on every line from an engine built before this,
        /// and on a container's own line (a `use`, `dynamic` or
        /// `loop` with no model-mode condition of its own) either
        /// way. Preferred over anything `--live-state` observed
        /// for the same effect once it finishes (issue #857):
        /// an `end` line survives a `use` child's own node leaving
        /// the state, where a state snapshot's figures do not.
        tokens_sent: Option<u64>,
        tokens_received: Option<u64>,
        tokens_cached_in: Option<u64>,
        tokens_cache_write: Option<u64>,
        cost_usd: Option<f64>,
    },
    /// An `if`'s condition was evaluated (issue #628). `path` is the
    /// `if`'s own, or its container's when it has no name. A `while`
    /// loop's own `decision` lines are none of these.
    Decision {
        ts: String,
        path: String,
        took_else: bool,
    },
    /// A step waits for a person.
    Ask {
        ts: String,
        /// That of the step's `start`.
        id: Option<i64>,
        path: String,
    },
    /// The question of an `ask` line has its answer.
    Answer {
        ts: String,
        id: Option<i64>,
        path: String,
        from: Option<String>,
        waited_ms: Option<u64>,
    },
    RunEnd {
        ts: String,
        ok: bool,
        error: Option<String>,
        signal: Option<String>,
    },
    /// A `report` effect (#605/#610): never paired with a `start`/
    /// `end` of its own, so there is no `id` here at all. `data` is
    /// `None` either when the report had none, or when the engine
    /// replaced an oversized one with `data_truncated: <size in bytes>`
    /// instead.
    Report {
        ts: String,
        path: String,
        level: ReportLevel,
        message: String,
        data: Option<Value>,
        data_truncated: bool,
    },
    /// A streaming prompt effect's own throttled update (issue #675,
    /// `docs/orchestration-reference.md`'s `--events` format table),
    /// emitted only on a publish a delta actually caused -- never on
    /// the write that starts or clears `meta.live`, so a non-
    /// streaming adapter's event stream carries none of these at
    /// all. `id` is the open `start` instance for `path`, `None` when
    /// there is none. Carries no `tokens_received`/`tokens_per_
    /// second`/`streaming`/`attempt` of its own -- a reader with no
    /// live state to fall back on derives what it can from `ms`/
    /// `first_token_ms` instead (`model::prompt_live_figures`).
    Progress {
        ts: String,
        id: Option<i64>,
        path: String,
        ms: Option<u64>,
        tokens_received_estimate: Option<u64>,
        chars_received: Option<u64>,
        tokens_sent: Option<u64>,
        tokens_sent_estimate: Option<u64>,
        first_token_ms: Option<u64>,
    },
}

/// `ev: "report"`'s own `level` (electricity's runtime-semantics.md
/// §8.7, orchestration-reference "### report"): `info` unless the line says `warning`. Deliberately
/// not `electricity_bytecode::ReportLevel` -- that type belongs to the
/// compiler's own IR, not to a parsed `--events` line, and osi's own
/// read of this field must not depend on an engine crate at all.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReportLevel {
    Info,
    Warning,
}

/// Parses one already-deserialized `--events` line. An unrecognized
/// `ev` (a future addition) or a line missing a field this version
/// needs returns `None` rather than an error — a reader that can't
/// make sense of one future line shouldn't stop reading the rest of
/// the stream (same tolerance as `EventsTailer::poll`'s own per-line
/// parse failures).
pub fn parse_event(value: &Value) -> Option<Event> {
    let ts = value.get("ts")?.as_str()?.to_string();
    match value.get("ev")?.as_str()? {
        "run_start" => Some(Event::RunStart {
            ts,
            run_id: value.get("run_id")?.as_str()?.to_string(),
            pid: value.get("pid").and_then(Value::as_i64).map(|p| p as i32),
            engine: value
                .get("engine")
                .and_then(Value::as_str)
                .map(str::to_string),
            config: value
                .get("config")
                .and_then(Value::as_str)
                .map(str::to_string),
            label: value
                .get("label")
                .and_then(Value::as_str)
                .map(str::to_string),
        }),
        "dispatch" => Some(Event::Dispatch {
            ts,
            path: value.get("path")?.as_str()?.to_string(),
            branches: value.get("branches")?.as_u64()?,
            concurrency: value.get("concurrency").and_then(Value::as_u64),
        }),
        "start" => Some(Event::Start {
            ts,
            id: value.get("id").and_then(Value::as_i64),
            path: value.get("path")?.as_str()?.to_string(),
            label: value
                .get("label")
                .and_then(Value::as_str)
                .map(str::to_string),
        }),
        "pass" => Some(Event::Pass {
            ts,
            path: value.get("path")?.as_str()?.to_string(),
            iteration: value.get("iteration")?.as_u64()?,
            label: value.get("label")?.as_str()?.to_string(),
        }),
        "end" => Some(Event::End {
            ts,
            id: value.get("id").and_then(Value::as_i64),
            path: value.get("path")?.as_str()?.to_string(),
            ok: value.get("ok")?.as_bool()?,
            ms: value.get("ms").and_then(Value::as_u64),
            error: value
                .get("error")
                .and_then(Value::as_str)
                .map(str::to_string),
            tokens_sent: value.get("tokens_sent").and_then(Value::as_u64),
            tokens_received: value.get("tokens_received").and_then(Value::as_u64),
            tokens_cached_in: value.get("tokens_cached_in").and_then(Value::as_u64),
            tokens_cache_write: value.get("tokens_cache_write").and_then(Value::as_u64),
            cost_usd: value.get("cost_usd").and_then(Value::as_f64),
        }),
        "decision" if value.get("kind").and_then(Value::as_str) == Some("if") => {
            Some(Event::Decision {
                ts,
                path: value.get("path")?.as_str()?.to_string(),
                took_else: match value.get("branch")?.as_str()? {
                    "then" => false,
                    "else" => true,
                    _ => return None,
                },
            })
        }
        "ask" => Some(Event::Ask {
            ts,
            id: value.get("id").and_then(Value::as_i64),
            path: value.get("path")?.as_str()?.to_string(),
        }),
        "answer" => Some(Event::Answer {
            ts,
            id: value.get("id").and_then(Value::as_i64),
            path: value.get("path")?.as_str()?.to_string(),
            from: value
                .get("from")
                .and_then(Value::as_str)
                .map(str::to_string),
            waited_ms: value.get("waited_ms").and_then(Value::as_u64),
        }),
        "run_end" => Some(Event::RunEnd {
            ts,
            ok: value.get("ok")?.as_bool()?,
            error: value
                .get("error")
                .and_then(Value::as_str)
                .map(str::to_string),
            signal: value
                .get("signal")
                .and_then(Value::as_str)
                .map(str::to_string),
        }),
        "progress" => Some(Event::Progress {
            ts,
            id: value.get("id").and_then(Value::as_i64),
            path: value.get("path")?.as_str()?.to_string(),
            ms: value.get("ms").and_then(Value::as_u64),
            tokens_received_estimate: value
                .get("tokens_received_estimate")
                .and_then(Value::as_u64),
            chars_received: value.get("chars_received").and_then(Value::as_u64),
            tokens_sent: value.get("tokens_sent").and_then(Value::as_u64),
            tokens_sent_estimate: value.get("tokens_sent_estimate").and_then(Value::as_u64),
            first_token_ms: value.get("first_token_ms").and_then(Value::as_u64),
        }),
        "report" => Some(Event::Report {
            ts,
            path: value.get("path")?.as_str()?.to_string(),
            level: match value.get("level").and_then(Value::as_str) {
                Some("warning") => ReportLevel::Warning,
                _ => ReportLevel::Info,
            },
            message: value.get("message")?.as_str()?.to_string(),
            data: value.get("data").cloned(),
            // Both engines write the compact JSON's byte count here
            // (`"data_truncated": <size in bytes>`), not a boolean --
            // any value other than `null` or `false` marks a report as
            // truncated.
            data_truncated: value
                .get("data_truncated")
                .is_some_and(|v| !v.is_null() && v.as_bool() != Some(false)),
        }),
        _ => None,
    }
}

/// Parses two `cof`-style timestamps (ISO-8601 UTC) and returns the
/// elapsed seconds between them. Used for a log line's duration
/// (DESIGN.md §2.4) and the duration formatter's own rounding.
pub fn duration_seconds(start: &str, end: &str) -> Option<f64> {
    let start = chrono::DateTime::parse_from_rfc3339(start).ok()?;
    let end = chrono::DateTime::parse_from_rfc3339(end).ok()?;
    let micros = (end - start).num_microseconds()?;
    Some(micros as f64 / 1_000_000.0)
}

/// The real wall clock's own current time, in the same RFC3339 shape
/// as every `created_at`/`completed_at` an engine writes -- the one
/// place `render::build`'s caller (osi-cli, which has no direct
/// `chrono` dependency of its own) reads the real clock, so a running
/// row's own live duration can still be computed with the same
/// `duration_seconds` a *finished* row's already is, rather than a
/// second, `Instant`-based notion of elapsed time that would need its
/// own epoch reconciled with the engine's.
pub fn now_rfc3339() -> String {
    chrono::Utc::now().to_rfc3339()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn tailer_does_not_duplicate_lines_when_the_file_grows_concurrently() {
        // `poll` used to advance its offset by `meta.len()` (the
        // size read *before* `read_to_string`), not by how much it
        // actually read. If the file grew between those two calls,
        // `read_to_string` picks up the newer bytes too (it reads to
        // whatever EOF is current), but the next poll started from the
        // stale, smaller offset and re-read -- and re-emitted -- the
        // overlap. A writer thread racing real polls on a real file is
        // the only way to exercise that actual gap.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("events.jsonl");
        std::fs::File::create(&path).unwrap();

        let total_lines = 400;
        let writer_path = path.clone();
        let writer = std::thread::spawn(move || {
            let mut file = std::fs::OpenOptions::new()
                .append(true)
                .open(&writer_path)
                .unwrap();
            for i in 0..total_lines {
                writeln!(file, "{{\"ev\":\"x\",\"n\":{i}}}").unwrap();
                file.flush().unwrap();
            }
        });

        let mut tailer = EventsTailer::new(&path);
        let mut seen = Vec::new();
        loop {
            seen.extend(tailer.poll());
            if seen.len() >= total_lines && writer.is_finished() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_micros(50));
        }
        writer.join().unwrap();
        // Drain anything written after the loop's own last check.
        seen.extend(tailer.poll());

        let ns: Vec<i64> = seen
            .iter()
            .map(|v| v.get("n").and_then(Value::as_i64).unwrap())
            .collect();
        let mut sorted = ns.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(ns.len(), total_lines, "no event should be lost");
        assert_eq!(sorted.len(), total_lines, "no event should be duplicated");
    }

    #[test]
    fn poller_returns_none_until_the_file_changes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.live.json");
        let mut poller = LiveStatePoller::new(&path);
        assert!(poller.poll().is_none(), "no file yet");

        fs::write(&path, br#"{"a":1}"#).unwrap();
        let first = poller.poll();
        assert_eq!(first, Some(serde_json::json!({"a": 1})));
        assert!(poller.poll().is_none(), "unchanged file");

        // Simulate the real write pattern: write to a temp file, rename
        // over the original (DESIGN.md §1.1).
        let tmp = dir.path().join("state.live.json.tmp");
        fs::write(&tmp, br#"{"a":2}"#).unwrap();
        fs::rename(&tmp, &path).unwrap();
        assert_eq!(poller.poll(), Some(serde_json::json!({"a": 2})));
    }

    #[test]
    fn tailer_handles_a_partial_line_across_two_polls() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("events.jsonl");
        let mut file = fs::File::create(&path).unwrap();
        write!(file, "{{\"ev\":\"a\"}}\n{{\"ev\":\"b\"").unwrap();
        file.flush().unwrap();
        drop(file);

        let mut tailer = EventsTailer::new(&path);
        let first = tailer.poll();
        assert_eq!(first, vec![serde_json::json!({"ev": "a"})]);

        let mut file = fs::OpenOptions::new().append(true).open(&path).unwrap();
        writeln!(file, "}}").unwrap();
        drop(file);

        let second = tailer.poll();
        assert_eq!(second, vec![serde_json::json!({"ev": "b"})]);
    }

    #[test]
    fn tailer_detects_a_replacement_file_even_when_it_is_longer_than_the_old_offset() {
        // Issue #433: a fresh run reusing the same events path,
        // replaced by rename, whose own content happens to be longer
        // than wherever the previous run's tailer had gotten to --
        // the length-only truncation check never catches this, so
        // without tracking the file's own identity (device, inode)
        // the tailer would seek into the new file at a leftover
        // offset and read nonsense instead of starting over.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("events.jsonl");
        fs::write(&path, b"{\"ev\":\"a\"}\n{\"ev\":\"b\"}\n").unwrap();

        let mut tailer = EventsTailer::new(&path);
        let first = tailer.poll();
        assert_eq!(
            first,
            vec![
                serde_json::json!({"ev": "a"}),
                serde_json::json!({"ev": "b"}),
            ]
        );

        // A longer replacement, written to a temp file and renamed
        // over the original -- a new inode, a length well past the
        // old offset.
        let tmp = dir.path().join("events.jsonl.tmp");
        fs::write(&tmp, b"{\"ev\":\"c\"}\n{\"ev\":\"d\"}\n{\"ev\":\"e\"}\n").unwrap();
        fs::rename(&tmp, &path).unwrap();

        let second = tailer.poll();
        assert_eq!(
            second,
            vec![
                serde_json::json!({"ev": "c"}),
                serde_json::json!({"ev": "d"}),
                serde_json::json!({"ev": "e"}),
            ],
            "should have started over from the new file's own beginning"
        );
    }

    #[test]
    fn tailer_detects_a_replacement_truncated_in_place_with_no_inode_or_length_change() {
        // Issue #870: a run replaced soon after it started (DESIGN.md's
        // own "replaced while still running" rule) can leave a very
        // short events file behind -- a new run's own first few
        // lines, written with the same `open(path, "w")`-style
        // in-place truncate neither engine renames for, can easily
        // land at the very same length and the very same inode as
        // what was there before. Neither the length nor the identity
        // check alone catches this; only the first line's own bytes
        // changing does.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("events.jsonl");
        fs::write(
            &path,
            b"{\"ev\":\"run_start\",\"run_id\":\"run-a\"}\n{\"ev\":\"start\",\"path\":\"prime.x\"}\n",
        )
        .unwrap();

        let mut tailer = EventsTailer::new(&path);
        let first = tailer.poll();
        assert_eq!(
            first,
            vec![
                serde_json::json!({"ev": "run_start", "run_id": "run-a"}),
                serde_json::json!({"ev": "start", "path": "prime.x"}),
            ]
        );
        assert!(!tailer.restart_pending());

        // Truncated in place (no rename at all -- the same inode,
        // `std::fs::write` on an existing path), with a different
        // run's own content of exactly the same length.
        fs::write(
            &path,
            b"{\"ev\":\"run_start\",\"run_id\":\"run-b\"}\n{\"ev\":\"start\",\"path\":\"prime.y\"}\n",
        )
        .unwrap();

        let second = tailer.poll();
        assert!(
            tailer.restart_pending(),
            "a same-length, same-inode replacement must still be caught"
        );
        assert_eq!(
            second,
            vec![
                serde_json::json!({"ev": "run_start", "run_id": "run-b"}),
                serde_json::json!({"ev": "start", "path": "prime.y"}),
            ],
            "must start over from the new file's own beginning, not read from the old offset"
        );
    }

    #[test]
    fn restart_pending_is_false_until_the_file_is_replaced_and_stays_set_until_cleared() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("events.jsonl");
        fs::write(&path, b"{\"ev\":\"a\"}\n").unwrap();

        let mut tailer = EventsTailer::new(&path);
        assert!(!tailer.restart_pending());
        tailer.poll();
        assert!(
            !tailer.restart_pending(),
            "the very first poll is never a restart -- there is no earlier file to replace"
        );

        let tmp = dir.path().join("events.jsonl.tmp");
        fs::write(&tmp, b"{\"ev\":\"b\"}\n").unwrap();
        fs::rename(&tmp, &path).unwrap();
        tailer.poll();
        assert!(tailer.restart_pending());

        // Stays set across a poll that finds nothing new -- a
        // caller watching for the new run's own `run_start` (issue
        // #870) must not lose this before it actually arrives.
        tailer.poll();
        assert!(tailer.restart_pending());

        tailer.clear_restart_pending();
        assert!(!tailer.restart_pending());
    }

    #[test]
    fn tailer_skips_invalid_utf8_without_stalling_on_the_rest_of_the_file() {
        // Issue #433: invalid UTF-8 must never permanently stall the
        // tailer -- a strict decode failing here, with no bytes
        // consumed, would leave every later poll retrying the exact
        // same bytes and failing the exact same way forever.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("events.jsonl");
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"{\"ev\":\"a\"}\n");
        bytes.extend_from_slice(&[0xFF, 0xFE]);
        bytes.extend_from_slice(b"\n{\"ev\":\"b\"}\n");
        fs::write(&path, &bytes).unwrap();

        let mut tailer = EventsTailer::new(&path);
        let lines = tailer.poll();
        assert_eq!(
            lines,
            vec![
                serde_json::json!({"ev": "a"}),
                serde_json::json!({"ev": "b"})
            ],
            "the invalid line should be skipped, not block the valid ones around it"
        );
    }

    #[test]
    fn tailer_on_a_missing_file_returns_nothing() {
        let mut tailer = EventsTailer::new("/nonexistent-osi-events/events.jsonl");
        assert!(tailer.poll().is_empty());
    }

    #[test]
    fn parse_event_reads_dispatch_with_and_without_concurrency() {
        let with_concurrency: Value = serde_json::from_str(
            r#"{"v":1,"seq":7,"ts":"t","ev":"dispatch","path":"prime.each_tree","branches":3,"concurrency":2}"#,
        )
        .unwrap();
        assert_eq!(
            parse_event(&with_concurrency),
            Some(Event::Dispatch {
                ts: "t".to_string(),
                path: "prime.each_tree".to_string(),
                branches: 3,
                concurrency: Some(2),
            })
        );

        let without_concurrency: Value = serde_json::from_str(
            r#"{"v":1,"seq":7,"ts":"t","ev":"dispatch","path":"prime.each_tree","branches":3}"#,
        )
        .unwrap();
        assert_eq!(
            parse_event(&without_concurrency),
            Some(Event::Dispatch {
                ts: "t".to_string(),
                path: "prime.each_tree".to_string(),
                branches: 3,
                concurrency: None,
            })
        );
    }

    #[test]
    fn parse_event_reads_a_pass_line() {
        let value: Value = serde_json::from_str(
            r#"{"v":1,"seq":3,"ts":"t","ev":"pass","path":"prime.drafts","iteration":2,"label":"roof"}"#,
        )
        .unwrap();
        assert_eq!(
            parse_event(&value),
            Some(Event::Pass {
                ts: "t".to_string(),
                path: "prime.drafts".to_string(),
                iteration: 2,
                label: "roof".to_string(),
            })
        );
    }

    #[test]
    fn parse_event_reads_end_with_null_id() {
        let value: Value = serde_json::from_str(
            r#"{"v":1,"seq":1,"ts":"t","ev":"end","id":null,"path":"prime.x","ok":true}"#,
        )
        .unwrap();
        assert_eq!(
            parse_event(&value),
            Some(Event::End {
                ts: "t".to_string(),
                id: None,
                path: "prime.x".to_string(),
                ok: true,
                ms: None,
                error: None,
                tokens_sent: None,
                tokens_received: None,
                tokens_cached_in: None,
                tokens_cache_write: None,
                cost_usd: None,
            })
        );
    }

    /// Issue #855: an `end` line carrying an effect's own token
    /// counts and cost, in the order the issue's own shape gives
    /// them. Not yet written by either engine -- this is the
    /// reader's own forward-compatible side, exercised with a
    /// hand-written line of exactly that shape.
    #[test]
    fn parse_event_reads_end_with_token_counts() {
        let value: Value = serde_json::from_str(
            r#"{"v":1,"seq":41,"ts":"t","ev":"end","id":17,
                "path":"prime.parts.iter_2.part.first","ok":true,"ms":41230,
                "tokens_sent":3804,"tokens_received":789,"tokens_cached_in":0,
                "tokens_cache_write":3790,"cost_usd":0.0}"#,
        )
        .unwrap();
        assert_eq!(
            parse_event(&value),
            Some(Event::End {
                ts: "t".to_string(),
                id: Some(17),
                path: "prime.parts.iter_2.part.first".to_string(),
                ok: true,
                ms: Some(41230),
                error: None,
                tokens_sent: Some(3804),
                tokens_received: Some(789),
                tokens_cached_in: Some(0),
                tokens_cache_write: Some(3790),
                cost_usd: Some(0.0),
            })
        );
    }

    /// An `end` line from an engine built before issue #855 has
    /// none of the new keys at all -- every one of them must read
    /// as `None`, not fail to parse the line.
    #[test]
    fn parse_event_reads_end_with_no_token_keys_at_all() {
        let value: Value = serde_json::from_str(
            r#"{"v":1,"seq":1,"ts":"t","ev":"end","id":1,"path":"prime.tool","ok":true,"ms":5}"#,
        )
        .unwrap();
        let Some(Event::End {
            tokens_sent,
            tokens_received,
            tokens_cached_in,
            tokens_cache_write,
            cost_usd,
            ..
        }) = parse_event(&value)
        else {
            panic!("expected an End event");
        };
        assert_eq!(
            (
                tokens_sent,
                tokens_received,
                tokens_cached_in,
                tokens_cache_write,
                cost_usd
            ),
            (None, None, None, None, None)
        );
    }

    #[test]
    fn parse_event_ignores_an_unrecognized_ev() {
        let value: Value =
            serde_json::from_str(r#"{"v":1,"seq":1,"ts":"t","ev":"something_future"}"#).unwrap();
        assert_eq!(parse_event(&value), None);
    }

    /// Issue #628: an `if`'s `decision` line says which branch it took.
    /// A `while` loop's own is no `if`'s, and is ignored.
    #[test]
    fn parse_event_reads_the_decision_line_of_an_if_only() {
        let line = |kind: &str, outcome: &str| -> Value {
            serde_json::from_str(&format!(
                r#"{{"v":1,"seq":1,"ts":"t","ev":"decision","path":"prime.gate",
                "kind":"{kind}","mode":"cel",{outcome},"values":{{"state.input.n":5}}}}"#,
            ))
            .unwrap()
        };
        let took = |took_else| {
            Some(Event::Decision {
                ts: "t".to_string(),
                path: "prime.gate".to_string(),
                took_else,
            })
        };
        assert_eq!(parse_event(&line("if", r#""branch":"then""#)), took(false));
        assert_eq!(parse_event(&line("if", r#""branch":"else""#)), took(true));
        assert_eq!(
            parse_event(&line("while", r#""continue":true,"iteration":0"#)),
            None
        );
    }

    #[test]
    fn parse_event_reads_a_progress_line() {
        let value: Value = serde_json::from_str(
            r#"{"v":1,"seq":3,"ts":"t","ev":"progress","id":7,"path":"prime.ask",
            "ms":1200,"tokens_received_estimate":41,"chars_received":160,
            "tokens_sent":null,"tokens_sent_estimate":10,"first_token_ms":600}"#,
        )
        .unwrap();
        assert_eq!(
            parse_event(&value),
            Some(Event::Progress {
                ts: "t".to_string(),
                id: Some(7),
                path: "prime.ask".to_string(),
                ms: Some(1200),
                tokens_received_estimate: Some(41),
                chars_received: Some(160),
                tokens_sent: None,
                tokens_sent_estimate: Some(10),
                first_token_ms: Some(600),
            })
        );
    }

    #[test]
    fn parse_event_reads_a_progress_line_with_no_id() {
        let value: Value = serde_json::from_str(
            r#"{"v":1,"seq":3,"ts":"t","ev":"progress","id":null,"path":"prime.ask",
            "ms":100,"tokens_received_estimate":null,"chars_received":0,
            "tokens_sent":null,"tokens_sent_estimate":10,"first_token_ms":null}"#,
        )
        .unwrap();
        assert_eq!(
            parse_event(&value),
            Some(Event::Progress {
                ts: "t".to_string(),
                id: None,
                path: "prime.ask".to_string(),
                ms: Some(100),
                tokens_received_estimate: None,
                chars_received: Some(0),
                tokens_sent: None,
                tokens_sent_estimate: Some(10),
                first_token_ms: None,
            })
        );
    }

    #[test]
    fn parse_event_reads_a_report_with_data() {
        let value: Value = serde_json::from_str(
            r#"{"v":1,"seq":2,"ts":"t","ev":"report","path":"prime.status","level":"info","message":"halfway","data":{"n":3}}"#,
        )
        .unwrap();
        assert_eq!(
            parse_event(&value),
            Some(Event::Report {
                ts: "t".to_string(),
                path: "prime.status".to_string(),
                level: ReportLevel::Info,
                message: "halfway".to_string(),
                data: Some(serde_json::json!({"n": 3})),
                data_truncated: false,
            })
        );
    }

    #[test]
    fn parse_event_reads_a_warning_report_with_no_data() {
        let value: Value = serde_json::from_str(
            r#"{"v":1,"seq":2,"ts":"t","ev":"report","path":"prime","level":"warning","message":"slow"}"#,
        )
        .unwrap();
        assert_eq!(
            parse_event(&value),
            Some(Event::Report {
                ts: "t".to_string(),
                path: "prime".to_string(),
                level: ReportLevel::Warning,
                message: "slow".to_string(),
                data: None,
                data_truncated: false,
            })
        );
    }

    #[test]
    fn parse_event_reads_a_report_with_data_truncated() {
        // Both engines write the compact JSON's byte count here, not a
        // boolean (electricity/src/events.rs, src/circuitry/cli/events.py).
        let value: Value = serde_json::from_str(
            r#"{"v":1,"seq":2,"ts":"t","ev":"report","path":"prime","level":"info","message":"big","data_truncated":20000}"#,
        )
        .unwrap();
        assert_eq!(
            parse_event(&value),
            Some(Event::Report {
                ts: "t".to_string(),
                path: "prime".to_string(),
                level: ReportLevel::Info,
                message: "big".to_string(),
                data: None,
                data_truncated: true,
            })
        );
    }

    #[test]
    fn parse_event_treats_a_null_or_false_data_truncated_as_not_truncated() {
        for raw in [r#"null"#, r#"false"#] {
            let value: Value = serde_json::from_str(&format!(
                r#"{{"v":1,"seq":2,"ts":"t","ev":"report","path":"prime","level":"info","message":"m","data_truncated":{raw}}}"#
            ))
            .unwrap();
            match parse_event(&value) {
                Some(Event::Report { data_truncated, .. }) => {
                    assert!(!data_truncated, "data_truncated: {raw}")
                }
                other => panic!("expected a report event, got {other:?}"),
            }
        }
    }

    #[test]
    fn parse_event_skips_a_malformed_report_missing_path_or_message() {
        let no_path: Value =
            serde_json::from_str(r#"{"v":1,"seq":1,"ts":"t","ev":"report","message":"m"}"#)
                .unwrap();
        assert_eq!(parse_event(&no_path), None);

        let no_message: Value =
            serde_json::from_str(r#"{"v":1,"seq":1,"ts":"t","ev":"report","path":"prime"}"#)
                .unwrap();
        assert_eq!(parse_event(&no_message), None);
    }

    #[test]
    fn duration_seconds_parses_rfc3339_timestamps() {
        let d = duration_seconds("2026-10-08T19:56:22.000Z", "2026-10-08T19:56:24.500Z").unwrap();
        assert!((d - 2.5).abs() < 1e-9);
    }

    #[test]
    fn transcript_tail_truncated_is_false_when_the_file_fits_in_one_window() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("transcript.jsonl");
        std::fs::write(&path, "{\"t\":\"a\",\"type\":\"turn\"}\n").unwrap();
        assert!(!transcript_tail_truncated(&path, TRANSCRIPT_TAIL_BYTES));
    }

    #[test]
    fn transcript_tail_truncated_is_true_past_the_window() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("transcript.jsonl");
        std::fs::write(&path, "x".repeat(300)).unwrap();
        assert!(transcript_tail_truncated(&path, 200));
        assert!(!transcript_tail_truncated(&path, 300));
    }

    #[test]
    fn transcript_tail_truncated_is_false_for_a_missing_file() {
        assert!(!transcript_tail_truncated(
            std::path::Path::new("/does/not/exist.jsonl"),
            100
        ));
    }

    #[test]
    fn tail_transcript_lines_reads_every_complete_line_when_the_file_fits() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("transcript.jsonl");
        std::fs::write(
            &path,
            "{\"t\":\"a\",\"type\":\"turn\"}\n{\"t\":\"b\",\"type\":\"tool_start\",\"id\":1}\n",
        )
        .unwrap();
        let lines = tail_transcript_lines(&path, TRANSCRIPT_TAIL_BYTES);
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0]["type"], "turn");
        assert_eq!(lines[1]["type"], "tool_start");
    }

    #[test]
    fn tail_transcript_lines_is_empty_for_a_missing_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("missing.jsonl");
        assert_eq!(
            tail_transcript_lines(&path, TRANSCRIPT_TAIL_BYTES),
            Vec::<Value>::new()
        );
    }

    #[test]
    fn tail_transcript_lines_drops_a_cut_off_trailing_line() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("transcript.jsonl");
        let mut content = String::new();
        content.push_str("{\"t\":\"a\",\"type\":\"turn\"}\n");
        content.push_str("{\"t\":\"b\",\"type\":\"tool_sta");
        std::fs::write(&path, &content).unwrap();
        let lines = tail_transcript_lines(&path, TRANSCRIPT_TAIL_BYTES);
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0]["type"], "turn");
    }

    #[test]
    fn tail_transcript_lines_never_reads_more_than_max_bytes_and_drops_the_partial_first_line() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("transcript.jsonl");
        // Each line is well over 100 bytes; with a 200-byte window only
        // the newest two or so complete lines can possibly survive, and
        // line 0 (the oldest) must never appear.
        let mut content = String::new();
        for i in 0..50 {
            content.push_str(&format!(
                "{{\"t\":\"t{i}\",\"type\":\"tool_start\",\"id\":{i},\"tool\":\"bash\",\"target\":\"padding-padding-padding-padding\"}}\n"
            ));
        }
        std::fs::write(&path, &content).unwrap();
        assert!(content.len() as u64 > 200, "fixture must exceed the window");
        let lines = tail_transcript_lines(&path, 200);
        assert!(!lines.is_empty());
        for line in &lines {
            assert_ne!(
                line["id"], 0,
                "the oldest line must have fallen outside the 200-byte window"
            );
        }
        let last = lines.last().unwrap();
        assert_eq!(last["id"], 49, "the newest line must always survive");
    }

    #[test]
    fn tail_transcript_lines_handles_a_file_replaced_mid_run() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("transcript.jsonl");
        std::fs::write(&path, "{\"t\":\"a\",\"type\":\"turn\"}\n").unwrap();
        let first = tail_transcript_lines(&path, TRANSCRIPT_TAIL_BYTES);
        assert_eq!(first.len(), 1);
        // A fresh run reusing the same path, replaced by rename --
        // stateless means the next read just sees the new file, with
        // no leftover offset from the old one to go stale.
        std::fs::write(
            &path,
            "{\"t\":\"z\",\"type\":\"reply\",\"text\":\"new run\"}\n",
        )
        .unwrap();
        let second = tail_transcript_lines(&path, TRANSCRIPT_TAIL_BYTES);
        assert_eq!(second.len(), 1);
        assert_eq!(second[0]["text"], "new run");
    }

    /// `count` calls of one minute of 2026-01-01, a start and an end each.
    fn calls_of_minute(minute: u32, target: &str, count: usize) -> String {
        let line = |second: usize, fields: &str| {
            format!("{{\"t\":\"2026-01-01T00:{minute:02}:{second:02}Z\",{fields}}}\n")
        };
        (1..=count)
            .map(|id| {
                let second = id * 59 / count;
                let start = format!(
                    "\"type\":\"tool_start\",\"id\":{id},\"tool\":\"bash\",\"target\":\"{target}\""
                );
                let end = format!("\"type\":\"tool_end\",\"id\":{id},\"ok\":true,\"ms\":5");
                line(second, &start) + &line(second, &end)
            })
            .collect()
    }

    fn step_of_minute(path: &std::path::Path, minute: u32) -> crate::transcript::StepTranscript {
        crate::transcript::StepTranscript {
            path: path.display().to_string(),
            started: Some(format!("2026-01-01T00:{minute:02}:00Z")),
            finished: Some(format!("2026-01-01T00:{:02}:00Z", minute + 1)),
        }
    }

    #[test]
    fn a_finished_steps_calls_are_read_from_before_a_later_runs() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("transcript.jsonl");
        let own = calls_of_minute(1, "own", 3);
        let mut later = calls_of_minute(5, "later", 1);
        while later.len() < 100 * 1024 {
            later.push_str(&calls_of_minute(5, "later", 50));
        }
        std::fs::write(&path, own.clone() + &later).unwrap();

        let mut step = step_of_minute(&path, 1);
        let view = read_step_transcript(&step, TRANSCRIPT_TAIL_BYTES, &mut None);
        let targets: Vec<_> = view.calls.iter().map(|c| c.target.as_deref()).collect();
        assert_eq!(targets, [Some("own"); 3]);
        assert!(!view.truncated);

        // One line longer than a whole window is gone back over too.
        let long = calls_of_minute(6, &"x".repeat(100 * 1024), 1);
        std::fs::write(&path, own + &later + &long).unwrap();
        assert_eq!(
            read_step_transcript(&step, TRANSCRIPT_TAIL_BYTES, &mut None),
            view
        );

        // A step that wrote nothing has no calls, and a running one is
        // read from the tail.
        let nothing = step_of_minute(&path, 3);
        let nothing = read_step_transcript(&nothing, TRANSCRIPT_TAIL_BYTES, &mut None);
        assert!(nothing.calls.is_empty());
        step.finished = None;
        std::fs::write(&path, &later).unwrap();
        let running = read_step_transcript(&step, TRANSCRIPT_TAIL_BYTES, &mut None);
        assert!(
            running.truncated
                && running
                    .calls
                    .iter()
                    .all(|c| c.target.as_deref() == Some("later"))
        );
    }

    /// The pane of a long finished step is the same whether or not a
    /// later run wrote to its file.
    #[test]
    fn a_later_runs_lines_change_nothing_of_a_long_finished_steps() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("transcript.jsonl");
        let own = calls_of_minute(1, "own", 900);
        std::fs::write(&path, &own).unwrap();
        let step = step_of_minute(&path, 1);
        let alone = read_step_transcript(&step, TRANSCRIPT_TAIL_BYTES, &mut None);
        assert!(alone.truncated && alone.calls.len() > 100);
        for later in [1, 200, 900] {
            std::fs::write(&path, own.clone() + &calls_of_minute(5, "later", later)).unwrap();
            assert_eq!(
                read_step_transcript(&step, TRANSCRIPT_TAIL_BYTES, &mut None),
                alone
            );
        }
    }

    #[test]
    fn a_finished_steps_end_is_searched_for_once_while_its_file_grows() {
        use std::io::Write;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("transcript.jsonl");
        let own = calls_of_minute(1, "own", 900);
        std::fs::write(&path, &own).unwrap();
        let step = step_of_minute(&path, 1);
        let mut found_end = None;
        let mut read = || {
            let view = read_step_transcript(&step, TRANSCRIPT_TAIL_BYTES, &mut found_end);
            (view, found_end)
        };
        let append = |lines: &str| {
            let mut file = std::fs::OpenOptions::new().append(true).open(&path);
            file.as_mut().unwrap().write_all(lines.as_bytes()).unwrap();
        };
        let (alone, end) = read();
        assert_eq!(end, None, "the step's last line can still be on its way");

        append(&calls_of_minute(5, "later", 900));
        let own_end = Some(own.len() as u64);
        assert_eq!(read(), (alone.clone(), own_end));
        // Another search would stop at these, which have the step's time.
        append(&calls_of_minute(1, "searched", 1));
        assert_eq!(read(), (alone, own_end));

        // A file written anew is searched again.
        let anew = calls_of_minute(1, "anew", 3);
        std::fs::write(&path, &anew).unwrap();
        let (view, end) = read();
        assert_eq!((view.calls.len(), end), (3, None));
        append(&calls_of_minute(5, "later", 900));
        assert_eq!(read(), (view, Some(anew.len() as u64)));
    }
}
