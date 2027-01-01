//! `--events`: `cli/events.py::EventLog`, ported (issue #431's
//! "`--events`" section; `electricity/docs/spec/runtime-semantics.md`
//! §8.7 has the wire format). One JSONL line per event, flushed at
//! once; a write failure disables every further write and is folded
//! into one run-level warning rather than ever failing the run.
//!
//! Single-threaded (electricity runs concurrent tree/loop branches as
//! tasks on one OS thread, never a worker thread of their own --
//! DESIGN.md §6.1-6.2), so `cli/events.py`'s own per-thread `start`/
//! `end` pairing stack narrows to one stack per path here rather than
//! one per `threading.local()` -- but, unlike Python's thread-affined
//! stack, two *concurrent* calls at the same path (an unnamed tree
//! branch, or a `flow: tree` loop's own concurrent passes, both
//! sharing one path until `electricity_vm::Frame` disambiguates them)
//! can both be open on this single stack at once, so `on_complete`
//! removes *its own* [`EventLog::on_start`] id from wherever it sits
//! on the path's own stack (PR #454), never just
//! the top -- a bare LIFO `pop` paired the wrong end with the wrong
//! start whenever two such calls overlapped (`id`s came out reversed).

use electricity_value::{Dict, Value};
use electricity_vm::totals::effect_totals_fields;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::Write;
use std::path::Path;
use std::time::Instant;

/// An effect/run error's text is cut to this many characters before it
/// reaches the stream -- `cli/events.py::_ERROR_MAX_CHARS`.
const ERROR_MAX_CHARS: usize = 500;

/// A `report` event's compact `data` JSON, in bytes, above which it is
/// replaced by `"data_truncated": <that byte count>` instead (#605) --
/// `cli/events.py::_REPORT_DATA_MAX_BYTES`.
const REPORT_DATA_MAX_BYTES: usize = 16 * 1024;

/// [`EventLog::encoded_size_or_disable`]'s own result: whether a
/// value's compact JSON fits under [`REPORT_DATA_MAX_BYTES`], or the
/// byte count it was truncated to instead.
enum EncodedSize {
    Fits,
    Truncated(i64),
}

fn truncate_error(error: &str) -> String {
    error.chars().take(ERROR_MAX_CHARS).collect()
}

fn now_iso_ms() -> String {
    chrono::Utc::now()
        .format("%Y-%m-%dT%H:%M:%S%.3fZ")
        .to_string()
}

/// `cli/events.py::_engine_label` -- `"electricity <version>"` (issue
/// #431's "Events engine label" decision; `cof`'s own label is `"cof
/// <version>"`, not reused here since the two engines are never
/// confused for one another in an event stream).
fn engine_label() -> String {
    format!("electricity {}", crate::VERSION)
}

/// Writes one JSONL line per `run_start`/`dispatch`/`start`/`end`/
/// `run_end` event to its own path, opened once at construction
/// (create-or-truncate, parent directory made first).
pub struct EventLog {
    file: RefCell<Option<File>>,
    seq: Cell<u64>,
    next_instance_id: Cell<u64>,
    /// One stack per effect path, the ids (and start `Instant`) still
    /// open on it -- `cli/events.py`'s own per-thread stack, narrowed to
    /// one thread (this module's own doc comment); [`EventLog::on_complete`]
    /// removes its own matching id from anywhere in the `Vec`, not just
    /// the end, so a path with more than one call open at once still
    /// pairs each `end` with its *own* `start`.
    stacks: RefCell<HashMap<String, Vec<(u64, Instant)>>>,
    /// Every instance id's own start [`Instant`], by id -- what
    /// [`EventLog::on_progress`] computes its own `ms` from, since a
    /// progress line always already knows the exact instance it
    /// belongs to (passed in directly, never re-derived from *path*
    /// the way Python's own `_open_by_path` fallback has to be).
    /// Inserted by [`EventLog::on_start`], removed by
    /// [`EventLog::on_complete`].
    instant_by_id: RefCell<HashMap<u64, Instant>>,
    /// The first `progress` line for a given instance id's own
    /// current attempt records its own `ms` as that attempt's
    /// `first_token_ms`; every later `progress` line for the same
    /// instance *and* attempt reuses it (#674/#676) -- reset when a
    /// new attempt's own first delta arrives, so a failed earlier
    /// attempt's `first_token_ms` never leaks into the next one's.
    first_token_ms: RefCell<HashMap<u64, i64>>,
    first_token_ms_attempt: RefCell<HashMap<u64, u32>>,
    disabled: Cell<bool>,
}

impl EventLog {
    /// Opens *path* for writing. A failure to open it disables every
    /// further write from the start (`cli/events.py::EventLog.__init__`'s
    /// own `except OSError` branch) -- this never fails to construct;
    /// [`EventLog::close`] is how a caller learns whether that happened.
    pub fn open(path: &Path) -> Self {
        let log = EventLog {
            file: RefCell::new(None),
            seq: Cell::new(0),
            next_instance_id: Cell::new(0),
            stacks: RefCell::new(HashMap::new()),
            instant_by_id: RefCell::new(HashMap::new()),
            first_token_ms: RefCell::new(HashMap::new()),
            first_token_ms_attempt: RefCell::new(HashMap::new()),
            disabled: Cell::new(false),
        };
        let opened = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .map(fs::create_dir_all)
            .unwrap_or(Ok(()))
            .and_then(|()| File::create(path));
        match opened {
            Ok(file) => *log.file.borrow_mut() = Some(file),
            Err(err) => log.disable_with("open", &err),
        }
        log
    }

    /// `cli/events.py::EventLog._disable`'s own `if not self._disabled:
    /// logger.warning("--events %s failed, disabling further writes: %s",
    /// operation, exc)` -- logged once, for whichever operation first
    /// failed (issue #442); every later failure still disables (if it
    /// hasn't already) but never logs a second line.
    fn disable_with(&self, op: &str, err: &dyn std::fmt::Display) {
        if !self.disabled.get() {
            log::warn!("--events {op} failed, disabling further writes: {err}");
        }
        self.disabled.set(true);
    }

    fn take_seq(&self) -> u64 {
        let seq = self.seq.get();
        self.seq.set(seq + 1);
        seq
    }

    /// [`EncodedSize::Fits`] or [`EncodedSize::Truncated`], past
    /// [`REPORT_DATA_MAX_BYTES`] -- the one encode-and-compare both
    /// `report`'s own `data`/`data_truncated` choice and `decision`'s
    /// own `values`/`values_truncated` one go through, rather than
    /// each writing its own. `None` once *value*'s compact JSON itself
    /// fails to encode, having already disabled further writes
    /// (`op` names which line's own failure this was, for the one
    /// warning `disable_with` logs).
    fn encoded_size_or_disable(&self, op: &str, value: &Value) -> Option<EncodedSize> {
        match electricity_json::dumps_default_str(value, electricity_json::WriteMode::EVENTS) {
            Ok(text) => {
                let byte_len = text.len();
                if byte_len > REPORT_DATA_MAX_BYTES {
                    Some(EncodedSize::Truncated(byte_len as i64))
                } else {
                    Some(EncodedSize::Fits)
                }
            }
            Err(err) => {
                self.disable_with(op, &err);
                None
            }
        }
    }

    fn write_line(&self, op: &str, payload: Value) {
        if self.disabled.get() {
            return;
        }
        // `dumps_default_str`, not `dumps` (#605): a
        // report's own `data` can hold a shadow-state value plain JSON
        // can't otherwise encode (a YAML date, `!!binary` bytes), the same
        // as `--out`. Without it, encoding this one line disables every
        // later write on this stream for the rest of the run -- a watcher
        // would silently lose every subsequent `start`/`end`/`run_end`
        // too, not just this report.
        let text = match electricity_json::dumps_default_str(
            &payload,
            electricity_json::WriteMode::EVENTS,
        ) {
            Ok(text) => text,
            Err(err) => {
                self.disable_with(op, &err);
                return;
            }
        };
        let mut file_slot = self.file.borrow_mut();
        let Some(file) = file_slot.as_mut() else {
            self.disable_with(op, &"the file is not open");
            return;
        };
        if let Err(err) = writeln!(file, "{text}") {
            self.disable_with(op, &err);
        } else if let Err(err) = file.flush() {
            self.disable_with(op, &err);
        }
    }

    pub fn run_start(
        &self,
        run_id: &str,
        orchestration: &str,
        config: Option<&str>,
        label: Option<&str>,
    ) {
        if self.disabled.get() {
            return;
        }
        let mut payload = Dict::new();
        payload.insert(Value::Str("v".to_string()), Value::from(1i64));
        payload.insert(
            Value::Str("seq".to_string()),
            Value::from(self.take_seq() as i64),
        );
        payload.insert(Value::Str("ts".to_string()), Value::Str(now_iso_ms()));
        payload.insert(
            Value::Str("ev".to_string()),
            Value::Str("run_start".to_string()),
        );
        payload.insert(
            Value::Str("run_id".to_string()),
            Value::Str(run_id.to_string()),
        );
        payload.insert(
            Value::Str("orchestration".to_string()),
            Value::Str(orchestration.to_string()),
        );
        // Present only when this run has one (#752), right after
        // `orchestration` -- an unlabelled run's `run_start` line is
        // byte-for-byte what it was before this field existed.
        if let Some(label) = label.filter(|l| !l.is_empty()) {
            payload.insert(
                Value::Str("label".to_string()),
                Value::Str(label.to_string()),
            );
        }
        payload.insert(
            Value::Str("config".to_string()),
            config
                .map(|c| Value::Str(c.to_string()))
                .unwrap_or(Value::None),
        );
        payload.insert(Value::Str("engine".to_string()), Value::Str(engine_label()));
        payload.insert(
            Value::Str("pid".to_string()),
            Value::from(std::process::id() as i64),
        );
        self.write_line("run_start", Value::Dict(payload));
    }

    /// Once, right after `run_start`, for a run that starts from a step of an
    /// earlier one: where, and what it reuses. No other line tells of the steps
    /// that are reused.
    pub fn reused(&self, from: &Value, totals: &Value) {
        if self.disabled.get() {
            return;
        }
        let mut payload = Dict::new();
        payload.insert(Value::from("v"), Value::from(1));
        payload.insert(Value::from("seq"), Value::from(self.take_seq() as i64));
        payload.insert(Value::from("ts"), Value::Str(now_iso_ms()));
        payload.insert(Value::from("ev"), Value::from("reused"));
        payload.insert(Value::from("from"), from.clone());
        for (field, value) in totals.as_dict().into_iter().flatten() {
            payload.insert(field.clone(), value.clone());
        }
        self.write_line("reused", Value::Dict(payload));
    }

    pub fn on_dispatch(&self, path: &str, branches: usize, concurrency: usize) {
        if self.disabled.get() {
            return;
        }
        let mut payload = Dict::new();
        payload.insert(Value::Str("v".to_string()), Value::from(1i64));
        payload.insert(
            Value::Str("seq".to_string()),
            Value::from(self.take_seq() as i64),
        );
        payload.insert(Value::Str("ts".to_string()), Value::Str(now_iso_ms()));
        payload.insert(
            Value::Str("ev".to_string()),
            Value::Str("dispatch".to_string()),
        );
        payload.insert(Value::Str("path".to_string()), Value::Str(path.to_string()));
        payload.insert(
            Value::Str("branches".to_string()),
            Value::from(branches as i64),
        );
        payload.insert(
            Value::Str("concurrency".to_string()),
            Value::from(concurrency as i64),
        );
        self.write_line("dispatch", Value::Dict(payload));
    }

    /// Returns the id this call was assigned -- the one
    /// [`EventLog::on_complete`] must be given back, so the matching
    /// `end` line still reports it even when another call at the same
    /// path starts (or finishes) in between (PR #454). `0` when
    /// this log is already disabled: a caller still
    /// holding a token from a now-disabled log hits [`EventLog::on_complete`]'s
    /// own early return before that token is ever looked up again.
    pub fn on_start(&self, path: &str, label: Option<&str>) -> u64 {
        if self.disabled.get() {
            return 0;
        }
        let instance_id = self.next_instance_id.get();
        self.next_instance_id.set(instance_id + 1);
        let started_at = Instant::now();
        self.stacks
            .borrow_mut()
            .entry(path.to_string())
            .or_default()
            .push((instance_id, started_at));
        self.instant_by_id
            .borrow_mut()
            .insert(instance_id, started_at);
        let mut payload = Dict::new();
        payload.insert(Value::Str("v".to_string()), Value::from(1i64));
        payload.insert(
            Value::Str("seq".to_string()),
            Value::from(self.take_seq() as i64),
        );
        payload.insert(Value::Str("ts".to_string()), Value::Str(now_iso_ms()));
        payload.insert(
            Value::Str("ev".to_string()),
            Value::Str("start".to_string()),
        );
        payload.insert(
            Value::Str("id".to_string()),
            Value::from(instance_id as i64),
        );
        payload.insert(Value::Str("path".to_string()), Value::Str(path.to_string()));
        // Present only when this effect has one (#861), right after
        // `path` -- an unlabelled effect's `start` line is byte-for-byte
        // what it was before this field existed.
        if let Some(label) = label {
            payload.insert(
                Value::Str("label".to_string()),
                Value::Str(label.to_string()),
            );
        }
        self.write_line("start", Value::Dict(payload));
        instance_id
    }

    /// Write one `pass` line (#861): a labelled loop's own pass
    /// *iteration* starting, before that pass's first `start` line --
    /// `v`, `seq`, `ts`, `ev`, `path` (the loop's own), then `iteration`
    /// (0-based) and `label` (already rendered, cleaned and scrubbed).
    /// Never called for a pass whose own label rendered empty, nor for
    /// a loop with no `label:` at all -- `electricity_vm`'s own
    /// `RunObserver::pass_started` doc comment.
    pub fn on_pass(&self, path: &str, iteration: usize, label: &str) {
        if self.disabled.get() {
            return;
        }
        let mut payload = Dict::new();
        payload.insert(Value::Str("v".to_string()), Value::from(1i64));
        payload.insert(
            Value::Str("seq".to_string()),
            Value::from(self.take_seq() as i64),
        );
        payload.insert(Value::Str("ts".to_string()), Value::Str(now_iso_ms()));
        payload.insert(Value::Str("ev".to_string()), Value::Str("pass".to_string()));
        payload.insert(Value::Str("path".to_string()), Value::Str(path.to_string()));
        payload.insert(
            Value::Str("iteration".to_string()),
            Value::from(iteration as i64),
        );
        payload.insert(
            Value::Str("label".to_string()),
            Value::Str(label.to_string()),
        );
        self.write_line("pass", Value::Dict(payload));
    }

    /// `path` finished, with `error` the text that became (or would
    /// have become) its `meta.error`, `None` on success. *id* is the
    /// value the matching [`EventLog::on_start`] call returned --
    /// removed from *path*'s own stack by that exact id, not by popping
    /// whatever happens to be on top (PR #454: a
    /// bare `Vec::pop` pairs the wrong start with the wrong end once
    /// two calls at the same path overlap, e.g. an unnamed `flow: tree`
    /// loop's own concurrent passes). A completion with no matching
    /// start on this path's own stack (a double-fire, or a call this
    /// instance never saw the start of) is not an error: `id: null` and
    /// no `ms`, same as `cli/events.py::EventLog.on_complete`.
    ///
    /// *meta* is whatever [`crate::Totals::observe_meta`] last saw for
    /// this same effect (`lib.rs`'s own `Observer::record_totals`,
    /// called immediately before `effect_complete` on every call site
    /// that has one at all) -- `None` for a container (`use`, `dynamic`,
    /// a plain `loop`/`if`) or any other effect that never reported a
    /// token/cost figure. Issue #855: the `end` line carries this
    /// effect's own contribution to `runtime.last_run.totals`, read
    /// with the exact same field precedence `Totals::observe_meta`
    /// uses, so the sum of every effect's own line equals the totals.
    pub fn on_complete(&self, path: &str, id: u64, error: Option<&str>, meta: Option<&Value>) {
        if self.disabled.get() {
            return;
        }
        let popped = {
            let mut stacks = self.stacks.borrow_mut();
            stacks.get_mut(path).and_then(|stack| {
                let position = stack.iter().position(|&(entry_id, _)| entry_id == id)?;
                Some(stack.remove(position))
            })
        };
        let (id_value, ms_value) = match popped {
            Some((instance_id, started_at)) => {
                let ms = started_at.elapsed().as_millis().min(i64::MAX as u128) as i64;
                self.instant_by_id.borrow_mut().remove(&instance_id);
                self.first_token_ms.borrow_mut().remove(&instance_id);
                self.first_token_ms_attempt
                    .borrow_mut()
                    .remove(&instance_id);
                (Value::from(instance_id as i64), Some(ms))
            }
            None => (Value::None, None),
        };
        let question = meta
            .and_then(Value::as_dict)
            .and_then(|meta| meta.get(&Value::from("question")))
            .and_then(Value::as_dict);
        // Without a time, it is one of `--answers` that the step couldn't take.
        let has_time = |it: &&Dict| it.contains_key(&Value::from("waited_ms"));
        if let Some(question) = question.filter(has_time) {
            self.on_answer(path, &id_value, question);
        }
        let mut payload = Dict::new();
        payload.insert(Value::Str("v".to_string()), Value::from(1i64));
        payload.insert(
            Value::Str("seq".to_string()),
            Value::from(self.take_seq() as i64),
        );
        payload.insert(Value::Str("ts".to_string()), Value::Str(now_iso_ms()));
        payload.insert(Value::Str("ev".to_string()), Value::Str("end".to_string()));
        payload.insert(Value::Str("id".to_string()), id_value);
        payload.insert(Value::Str("path".to_string()), Value::Str(path.to_string()));
        payload.insert(Value::Str("ok".to_string()), Value::Bool(error.is_none()));
        if let Some(ms) = ms_value {
            payload.insert(Value::Str("ms".to_string()), Value::from(ms));
        }
        let waited_ms = question.and_then(|it| it.get(&Value::from("waited_ms")));
        if let Some(waited_ms) = waited_ms.filter(|it| **it != Value::from(0i64)) {
            payload.insert(Value::from("waited_ms"), waited_ms.clone());
        }
        if let Some(error) = error {
            payload.insert(
                Value::Str("error".to_string()),
                Value::Str(truncate_error(error)),
            );
        }
        if let Some(meta) = meta.and_then(Value::as_dict) {
            for (key, value) in effect_totals_fields(meta) {
                payload.insert(Value::Str(key.to_string()), value);
            }
            // A tool's only (`meta.raw` is what tells one): a prompt's own
            // `meta.warnings` stay in state.
            if let (Some(_), Some(warnings)) = (
                meta.get(&Value::from("raw")),
                meta.get(&Value::from("warnings")),
            ) {
                payload.insert(Value::from("warnings"), warnings.clone());
            }
        }
        self.write_line("end", Value::Dict(payload));
    }

    /// The `ask` line of a step that waits for a person (#1052); *id* is that of
    /// its `start`.
    pub fn on_ask(&self, path: &str, id: u64, countdown_ms: Option<u64>) {
        if self.disabled.get() {
            return;
        }
        let mut payload = vec![
            ("v", Value::from(1i64)),
            ("seq", Value::from(self.take_seq() as i64)),
            ("ts", Value::Str(now_iso_ms())),
            ("ev", Value::from("ask")),
            ("id", Value::from(id as i64)),
            ("path", Value::from(path)),
        ];
        payload.extend(countdown_ms.map(|ms| ("countdown_ms", Value::from(ms as i64))));
        let payload = payload.into_iter().map(|(key, it)| (Value::from(key), it));
        self.write_line("ask", Value::Dict(payload.collect()));
    }

    /// The `answer` line of a step that asked (#1052), which says nothing of the
    /// answer itself: *question* is its `meta.question`.
    fn on_answer(&self, path: &str, id: &Value, question: &Dict) {
        let recorded = |key: &str| question.get(&Value::from(key)).cloned();
        let payload = [
            ("v", Value::from(1i64)),
            ("seq", Value::from(self.take_seq() as i64)),
            ("ts", Value::Str(now_iso_ms())),
            ("ev", Value::from("answer")),
            ("id", id.clone()),
            ("path", Value::from(path)),
            ("from", recorded("from").unwrap_or(Value::None)),
            ("waited_ms", recorded("waited_ms").unwrap_or(Value::None)),
        ];
        let payload = payload.map(|(key, value)| (Value::from(key), value));
        self.write_line("answer", Value::Dict(Dict::from_iter(payload)));
    }

    /// One `report` line (#605): `v`, `seq`, `ts`, `ev`, `path`,
    /// `level`, `message`, then `data` (omitted when *data* is `None`)
    /// or `data_truncated` (the compact JSON's byte count) when that
    /// JSON exceeds 16 KiB -- a named report still keeps the full
    /// value in the shadow state, only this line is capped. Ports
    /// `cli/events.py::EventLog.on_report`.
    pub fn on_report(&self, path: &str, level: &str, message: &str, data: Option<&Value>) {
        if self.disabled.get() {
            return;
        }
        let mut payload = Dict::new();
        payload.insert(Value::Str("v".to_string()), Value::from(1i64));
        payload.insert(
            Value::Str("seq".to_string()),
            Value::from(self.take_seq() as i64),
        );
        payload.insert(Value::Str("ts".to_string()), Value::Str(now_iso_ms()));
        payload.insert(
            Value::Str("ev".to_string()),
            Value::Str("report".to_string()),
        );
        payload.insert(Value::Str("path".to_string()), Value::Str(path.to_string()));
        payload.insert(
            Value::Str("level".to_string()),
            Value::Str(level.to_string()),
        );
        payload.insert(
            Value::Str("message".to_string()),
            Value::Str(message.to_string()),
        );
        if let Some(data) = data {
            match self.encoded_size_or_disable("report", data) {
                Some(EncodedSize::Fits) => {
                    payload.insert(Value::Str("data".to_string()), data.clone());
                }
                Some(EncodedSize::Truncated(byte_len)) => {
                    payload.insert(
                        Value::Str("data_truncated".to_string()),
                        Value::from(byte_len),
                    );
                }
                None => return,
            }
        }
        self.write_line("report", Value::Dict(payload));
    }

    /// One `decision` line (#628): `v`, `seq`, `ts`, `ev`, `path`, then
    /// *payload*'s own entries in order -- `kind`, `mode`, the outcome
    /// (`branch` for an `if`; `continue`/`iteration` for a `while`),
    /// the inputs (`values`[/`unset`] for a CEL condition; `answer`
    /// for a model one) and `error` when the condition raised, exactly
    /// as `electricity_vm::exec::conditional`/`loop_` built it. Ports
    /// `cli/events.py::EventLog.on_decision`.
    ///
    /// A CEL condition's own `values` follows the same 16 KiB rule as
    /// a `report`'s own `data` ([`REPORT_DATA_MAX_BYTES`]): replaced
    /// by `values_truncated` (the compact JSON's byte count) past
    /// that, with `unset` kept either way.
    pub fn on_decision(&self, path: &str, payload: &Value) {
        if self.disabled.get() {
            return;
        }
        let Value::Dict(payload) = payload else {
            return;
        };
        let mut line = Dict::new();
        line.insert(Value::Str("v".to_string()), Value::from(1i64));
        line.insert(
            Value::Str("seq".to_string()),
            Value::from(self.take_seq() as i64),
        );
        line.insert(Value::Str("ts".to_string()), Value::Str(now_iso_ms()));
        line.insert(
            Value::Str("ev".to_string()),
            Value::Str("decision".to_string()),
        );
        line.insert(Value::Str("path".to_string()), Value::Str(path.to_string()));
        for (key, value) in payload {
            let key_str = match key {
                Value::Str(s) => s.as_str(),
                _ => continue,
            };
            if key_str == "values" {
                match self.encoded_size_or_disable("decision", value) {
                    Some(EncodedSize::Fits) => {
                        line.insert(key.clone(), value.clone());
                    }
                    Some(EncodedSize::Truncated(byte_len)) => {
                        line.insert(
                            Value::Str("values_truncated".to_string()),
                            Value::from(byte_len),
                        );
                    }
                    None => return,
                }
            } else if key_str == "error" {
                match value {
                    Value::Str(error_text) => {
                        line.insert(key.clone(), Value::Str(truncate_error(error_text)));
                    }
                    _ => {
                        line.insert(key.clone(), value.clone());
                    }
                }
            } else {
                line.insert(key.clone(), value.clone());
            }
        }
        self.write_line("decision", Value::Dict(line));
    }

    /// One `progress` line (#674/#676): the same running figures
    /// `meta.live` carries (`tokens_received_estimate`,
    /// `chars_received`, `tokens_sent`, `tokens_sent_estimate`), plus
    /// `id`/`ms`/`first_token_ms` computed from *instance*'s own start
    /// time -- the same reference [`EventLog::on_complete`]'s own `ms`
    /// uses, so the two can never drift. Ports `cli/events.py::
    /// EventLog.on_progress`; unlike that port, *instance* is always
    /// the exact id the matching [`EventLog::on_start`] call returned
    /// (electricity's own [`electricity_vm::observer::RunObserver::
    /// effect_start`] hands it back directly to its caller), so this
    /// never needs Python's own `_open_by_path` fallback lookup at
    /// all.
    pub fn on_progress(
        &self,
        path: &str,
        instance: u64,
        attempt: u32,
        data: &electricity_vm::observer::ProgressData,
    ) {
        if self.disabled.get() {
            return;
        }
        let ms = self
            .instant_by_id
            .borrow()
            .get(&instance)
            .map(|started_at| started_at.elapsed().as_millis().min(i64::MAX as u128) as i64);
        if ms.is_some() {
            let mut attempt_map = self.first_token_ms_attempt.borrow_mut();
            if attempt_map.get(&instance) != Some(&attempt) {
                // A new attempt's own first delta -- the previous
                // attempt's `first_token_ms`, if any, belongs to a
                // failed try and must not leak into this one's.
                self.first_token_ms.borrow_mut().remove(&instance);
                attempt_map.insert(instance, attempt);
            }
        }
        let first_token_ms = ms.map(|ms_value| {
            *self
                .first_token_ms
                .borrow_mut()
                .entry(instance)
                .or_insert(ms_value)
        });
        let mut payload = Dict::new();
        payload.insert(Value::Str("v".to_string()), Value::from(1i64));
        payload.insert(
            Value::Str("seq".to_string()),
            Value::from(self.take_seq() as i64),
        );
        payload.insert(Value::Str("ts".to_string()), Value::Str(now_iso_ms()));
        payload.insert(
            Value::Str("ev".to_string()),
            Value::Str("progress".to_string()),
        );
        payload.insert(Value::Str("id".to_string()), Value::from(instance as i64));
        payload.insert(Value::Str("path".to_string()), Value::Str(path.to_string()));
        payload.insert(
            Value::Str("ms".to_string()),
            ms.map(Value::from).unwrap_or(Value::None),
        );
        payload.insert(
            Value::Str("tokens_received_estimate".to_string()),
            Value::from(data.tokens_received_estimate),
        );
        payload.insert(
            Value::Str("chars_received".to_string()),
            Value::from(data.chars_received),
        );
        payload.insert(
            Value::Str("tokens_sent".to_string()),
            data.tokens_sent.map(Value::from).unwrap_or(Value::None),
        );
        payload.insert(
            Value::Str("tokens_sent_estimate".to_string()),
            Value::from(data.tokens_sent_estimate),
        );
        payload.insert(
            Value::Str("first_token_ms".to_string()),
            first_token_ms.map(Value::from).unwrap_or(Value::None),
        );
        self.write_line("progress", Value::Dict(payload));
    }

    pub fn run_end(
        &self,
        ok: bool,
        error: Option<&str>,
        signal: Option<&str>,
        limit: Option<&str>,
    ) {
        if self.disabled.get() {
            return;
        }
        let mut payload = Dict::new();
        payload.insert(Value::Str("v".to_string()), Value::from(1i64));
        payload.insert(
            Value::Str("seq".to_string()),
            Value::from(self.take_seq() as i64),
        );
        payload.insert(Value::Str("ts".to_string()), Value::Str(now_iso_ms()));
        payload.insert(
            Value::Str("ev".to_string()),
            Value::Str("run_end".to_string()),
        );
        payload.insert(Value::Str("ok".to_string()), Value::Bool(ok));
        if !ok {
            if let Some(error) = error {
                payload.insert(
                    Value::Str("error".to_string()),
                    Value::Str(truncate_error(error)),
                );
            }
        }
        if let Some(signal) = signal {
            payload.insert(
                Value::Str("signal".to_string()),
                Value::Str(signal.to_string()),
            );
        }
        if let Some(limit) = limit {
            payload.insert(Value::from("limit"), Value::from(limit));
        }
        self.write_line("run_end", Value::Dict(payload));
    }

    /// Stops writing; returns whether this instance ever failed to open
    /// or write the file -- the caller folds that into one run-level
    /// warning, the same as [`crate::live_state::LiveStateMirror::close`].
    pub fn close(&self) -> bool {
        *self.file.borrow_mut() = None;
        self.disabled.get()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn temp_path(name: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!(
            "electricity-events-test-{}-{name}-{}",
            std::process::id(),
            name.len()
        ))
    }

    fn read_lines(path: &Path) -> Vec<Value> {
        fs::read_to_string(path)
            .unwrap()
            .lines()
            .map(|line| electricity_json::loads(line).unwrap())
            .collect()
    }

    #[test]
    fn run_start_and_run_end_write_matching_lines() {
        let path = temp_path("basic");
        let log = EventLog::open(&path);
        log.run_start("run-1", "doc.yml", None, None);
        log.run_end(true, None, None, None);
        assert!(!log.close());
        let lines = read_lines(&path);
        assert_eq!(lines.len(), 2);
        let run_start = lines[0].as_dict().unwrap();
        assert_eq!(
            run_start.get(&Value::Str("ev".to_string())),
            Some(&Value::Str("run_start".to_string()))
        );
        assert_eq!(
            run_start.get(&Value::Str("config".to_string())),
            Some(&Value::None)
        );
        assert_eq!(
            lines[1]
                .as_dict()
                .unwrap()
                .get(&Value::Str("ev".to_string())),
            Some(&Value::Str("run_end".to_string()))
        );
        let raw = fs::read_to_string(&path).unwrap();
        assert!(
            raw.lines()
                .next()
                .unwrap()
                .contains(r#""orchestration":"doc.yml","config":null,"engine":"electricity "#)
        );
        fs::remove_file(&path).unwrap();
    }

    #[test]
    fn run_start_names_the_config_file() {
        let path = temp_path("run_start_config");
        let log = EventLog::open(&path);
        log.run_start("run-1", "doc.yml", Some("config.json"), None);
        assert!(!log.close());
        let lines = read_lines(&path);
        assert_eq!(
            lines[0]
                .as_dict()
                .unwrap()
                .get(&Value::Str("config".to_string())),
            Some(&Value::Str("config.json".to_string()))
        );
        let raw = fs::read_to_string(&path).unwrap();
        assert!(raw.lines().next().unwrap().contains(
            r#""orchestration":"doc.yml","config":"config.json","engine":"electricity "#
        ));
        fs::remove_file(&path).unwrap();
    }

    #[test]
    fn run_start_omits_label_when_absent() {
        // No `label` argument at all carries no `label` key -- an
        // unlabelled run's line is unchanged by this field existing
        // (#752).
        let path = temp_path("run_start_no_label");
        let log = EventLog::open(&path);
        log.run_start("run-1", "doc.yml", None, None);
        log.close();
        let lines = read_lines(&path);
        assert!(
            !lines[0]
                .as_dict()
                .unwrap()
                .contains_key(&Value::Str("label".to_string()))
        );
        fs::remove_file(&path).unwrap();
    }

    #[test]
    fn run_start_carries_label_right_after_orchestration() {
        let path = temp_path("run_start_label");
        let log = EventLog::open(&path);
        log.run_start("run-1", "doc.yml", None, Some("ticket 42"));
        log.close();
        let lines = read_lines(&path);
        let payload = lines[0].as_dict().unwrap();
        assert_eq!(
            payload.get(&Value::Str("label".to_string())),
            Some(&Value::Str("ticket 42".to_string()))
        );
        let keys: Vec<&str> = payload.keys().map(|k| k.as_str().unwrap()).collect();
        let orchestration_idx = keys.iter().position(|k| *k == "orchestration").unwrap();
        let label_idx = keys.iter().position(|k| *k == "label").unwrap();
        let config_idx = keys.iter().position(|k| *k == "config").unwrap();
        assert_eq!(label_idx, orchestration_idx + 1);
        assert_eq!(config_idx, label_idx + 1);
        fs::remove_file(&path).unwrap();
    }

    #[test]
    fn run_start_treats_an_empty_label_as_absent() {
        let path = temp_path("run_start_empty_label");
        let log = EventLog::open(&path);
        log.run_start("run-1", "doc.yml", None, Some(""));
        log.close();
        let lines = read_lines(&path);
        assert!(
            !lines[0]
                .as_dict()
                .unwrap()
                .contains_key(&Value::Str("label".to_string()))
        );
        fs::remove_file(&path).unwrap();
    }

    fn progress_data(
        tokens_received_estimate: i64,
        chars_received: i64,
        tokens_sent: Option<i64>,
    ) -> electricity_vm::observer::ProgressData {
        electricity_vm::observer::ProgressData {
            tokens_received_estimate,
            chars_received,
            tokens_sent,
            tokens_sent_estimate: 3,
        }
    }

    #[test]
    fn on_progress_writes_the_cof_shaped_fields_in_order() {
        let path = temp_path("progress-fields");
        let log = EventLog::open(&path);
        let id = log.on_start("prime.greeting", None);
        log.on_progress("prime.greeting", id, 0, &progress_data(1, 6, None));
        log.close();
        let lines = read_lines(&path);
        let payload = lines[1].as_dict().unwrap();
        assert_eq!(
            payload
                .keys()
                .map(|k| k.as_str().unwrap())
                .collect::<Vec<_>>(),
            vec![
                "v",
                "seq",
                "ts",
                "ev",
                "id",
                "path",
                "ms",
                "tokens_received_estimate",
                "chars_received",
                "tokens_sent",
                "tokens_sent_estimate",
                "first_token_ms",
            ]
        );
        fs::remove_file(&path).unwrap();
    }

    #[test]
    fn on_progress_resets_first_token_ms_on_a_new_attempt() {
        let path = temp_path("progress-first-token-reset");
        let log = EventLog::open(&path);
        let id = log.on_start("prime.greeting", None);
        // Attempt 0's own first delta -- `first_token_ms` is pinned to
        // this call's own elapsed time.
        log.on_progress("prime.greeting", id, 0, &progress_data(1, 3, None));
        // Attempt 0 fails and retries; attempt 1's own first delta must
        // not reuse attempt 0's `first_token_ms` -- a fresh entry, not
        // the one from several lines up.
        std::thread::sleep(std::time::Duration::from_millis(5));
        log.on_progress("prime.greeting", id, 1, &progress_data(1, 3, None));
        log.close();
        let lines = read_lines(&path);
        let first = lines[1].as_dict().unwrap();
        let second = lines[2].as_dict().unwrap();
        let first_ms = first.get(&Value::Str("ms".to_string())).unwrap();
        let first_token_ms_0 = first
            .get(&Value::Str("first_token_ms".to_string()))
            .unwrap();
        assert_eq!(first_ms, first_token_ms_0);
        let second_ms = second.get(&Value::Str("ms".to_string())).unwrap();
        let first_token_ms_1 = second
            .get(&Value::Str("first_token_ms".to_string()))
            .unwrap();
        assert_eq!(second_ms, first_token_ms_1);
        assert_ne!(first_token_ms_0, first_token_ms_1);
        fs::remove_file(&path).unwrap();
    }

    fn blob_dict(blob_len: usize) -> Value {
        let mut d = electricity_value::Dict::new();
        d.insert(
            Value::Str("blob".to_string()),
            Value::Str("x".repeat(blob_len)),
        );
        Value::Dict(d)
    }

    fn report_data(lines: &[Value]) -> &Value {
        lines[0]
            .as_dict()
            .unwrap()
            .get(&Value::Str("data".to_string()))
            .unwrap()
    }

    #[test]
    fn report_data_at_exactly_16384_bytes_is_not_truncated() {
        // The limit is "exceeds 16 KiB", not "at least" (#605): a
        // payload whose compact JSON is exactly REPORT_DATA_MAX_BYTES
        // keeps `data`, with no `data_truncated` at that exact boundary.
        let path = temp_path("boundary-exact");
        let log = EventLog::open(&path);
        let blob_len = REPORT_DATA_MAX_BYTES - "{\"blob\":\"\"}".len();
        let data = blob_dict(blob_len);
        let encoded = electricity_json::dumps(&data, electricity_json::WriteMode::EVENTS).unwrap();
        assert_eq!(encoded.len(), REPORT_DATA_MAX_BYTES);
        log.on_report("prime", "info", "boundary", Some(&data));
        log.close();
        let lines = read_lines(&path);
        let payload = lines[0].as_dict().unwrap();
        assert!(!payload.contains_key(&Value::Str("data_truncated".to_string())));
        assert_eq!(report_data(&lines), &data);
        fs::remove_file(&path).unwrap();
    }

    #[test]
    fn report_data_one_byte_over_16384_is_truncated() {
        let path = temp_path("boundary-over");
        let log = EventLog::open(&path);
        let blob_len = REPORT_DATA_MAX_BYTES - "{\"blob\":\"\"}".len() + 1;
        let data = blob_dict(blob_len);
        let encoded = electricity_json::dumps(&data, electricity_json::WriteMode::EVENTS).unwrap();
        assert_eq!(encoded.len(), REPORT_DATA_MAX_BYTES + 1);
        log.on_report("prime", "info", "boundary", Some(&data));
        log.close();
        let lines = read_lines(&path);
        let payload = lines[0].as_dict().unwrap();
        assert!(!payload.contains_key(&Value::Str("data".to_string())));
        assert_eq!(
            payload.get(&Value::Str("data_truncated".to_string())),
            Some(&Value::from(encoded.len() as i64))
        );
        fs::remove_file(&path).unwrap();
    }

    fn decision_dict(entries: Vec<(&str, Value)>) -> Value {
        let mut d = electricity_value::Dict::new();
        for (key, value) in entries {
            d.insert(Value::Str(key.to_string()), value);
        }
        Value::Dict(d)
    }

    #[test]
    fn on_decision_if_key_order_and_basic_fields() {
        let path = temp_path("decision-if-basic");
        let log = EventLog::open(&path);
        let mut values = electricity_value::Dict::new();
        values.insert(
            Value::Str("state.prime.x.value".to_string()),
            Value::from(1i64),
        );
        log.on_decision(
            "prime.gate",
            &decision_dict(vec![
                ("kind", Value::Str("if".to_string())),
                ("mode", Value::Str("cel".to_string())),
                ("branch", Value::Str("then".to_string())),
                ("values", Value::Dict(values)),
            ]),
        );
        log.close();
        let lines = read_lines(&path);
        let event = lines[0].as_dict().unwrap();
        assert_eq!(
            event
                .keys()
                .map(|k| k.as_str().unwrap())
                .collect::<Vec<_>>(),
            vec![
                "v", "seq", "ts", "ev", "path", "kind", "mode", "branch", "values"
            ],
        );
        assert_eq!(
            event.get(&Value::Str("ev".to_string())),
            Some(&Value::Str("decision".to_string()))
        );
        assert_eq!(
            event.get(&Value::Str("path".to_string())),
            Some(&Value::Str("prime.gate".to_string()))
        );
        assert_eq!(
            event.get(&Value::Str("branch".to_string())),
            Some(&Value::Str("then".to_string()))
        );
        fs::remove_file(&path).unwrap();
    }

    #[test]
    fn on_decision_while_outcome_and_iteration() {
        let path = temp_path("decision-while-outcome");
        let log = EventLog::open(&path);
        log.on_decision(
            "prime.lp",
            &decision_dict(vec![
                ("kind", Value::Str("while".to_string())),
                ("mode", Value::Str("cel".to_string())),
                ("continue", Value::Bool(false)),
                ("iteration", Value::from(3i64)),
                ("values", Value::Dict(electricity_value::Dict::new())),
            ]),
        );
        log.close();
        let lines = read_lines(&path);
        let event = lines[0].as_dict().unwrap();
        assert_eq!(
            event.get(&Value::Str("continue".to_string())),
            Some(&Value::Bool(false))
        );
        assert_eq!(
            event.get(&Value::Str("iteration".to_string())),
            Some(&Value::from(3i64))
        );
        fs::remove_file(&path).unwrap();
    }

    #[test]
    fn on_decision_model_mode_carries_answer_and_omits_values() {
        let path = temp_path("decision-model-answer");
        let log = EventLog::open(&path);
        log.on_decision(
            "prime.gate",
            &decision_dict(vec![
                ("kind", Value::Str("if".to_string())),
                ("mode", Value::Str("model".to_string())),
                ("branch", Value::Str("else".to_string())),
                ("answer", Value::Str("no".to_string())),
            ]),
        );
        log.close();
        let lines = read_lines(&path);
        let event = lines[0].as_dict().unwrap();
        assert_eq!(
            event.get(&Value::Str("mode".to_string())),
            Some(&Value::Str("model".to_string()))
        );
        assert_eq!(
            event.get(&Value::Str("answer".to_string())),
            Some(&Value::Str("no".to_string()))
        );
        assert!(!event.contains_key(&Value::Str("values".to_string())));
        fs::remove_file(&path).unwrap();
    }

    #[test]
    fn on_decision_carries_unset_paths_right_after_values() {
        let path = temp_path("decision-unset");
        let log = EventLog::open(&path);
        let unset = Value::List(vec![Value::Str("state.prime.missing.value".to_string())]);
        log.on_decision(
            "prime.gate",
            &decision_dict(vec![
                ("kind", Value::Str("if".to_string())),
                ("mode", Value::Str("cel".to_string())),
                ("branch", Value::Str("else".to_string())),
                ("values", Value::Dict(electricity_value::Dict::new())),
                ("unset", unset.clone()),
            ]),
        );
        log.close();
        let lines = read_lines(&path);
        let event = lines[0].as_dict().unwrap();
        assert_eq!(event.get(&Value::Str("unset".to_string())), Some(&unset));
        let keys: Vec<&str> = event.keys().map(|k| k.as_str().unwrap()).collect();
        let values_idx = keys.iter().position(|k| *k == "values").unwrap();
        let unset_idx = keys.iter().position(|k| *k == "unset").unwrap();
        assert_eq!(unset_idx, values_idx + 1);
        fs::remove_file(&path).unwrap();
    }

    #[test]
    fn on_decision_truncates_values_over_16kib() {
        let path = temp_path("decision-values-truncated");
        let log = EventLog::open(&path);
        let mut values = electricity_value::Dict::new();
        values.insert(
            Value::Str("state.prime.blob.value".to_string()),
            Value::Str("x".repeat(20_000)),
        );
        let values = Value::Dict(values);
        let encoded =
            electricity_json::dumps(&values, electricity_json::WriteMode::EVENTS).unwrap();
        log.on_decision(
            "prime.gate",
            &decision_dict(vec![
                ("kind", Value::Str("if".to_string())),
                ("mode", Value::Str("cel".to_string())),
                ("branch", Value::Str("then".to_string())),
                ("values", values),
            ]),
        );
        log.close();
        let lines = read_lines(&path);
        let event = lines[0].as_dict().unwrap();
        assert!(!event.contains_key(&Value::Str("values".to_string())));
        assert_eq!(
            event.get(&Value::Str("values_truncated".to_string())),
            Some(&Value::from(encoded.len() as i64))
        );
        fs::remove_file(&path).unwrap();
    }

    #[test]
    fn on_decision_carries_error_last_and_truncated_to_500_chars() {
        let path = temp_path("decision-error-truncated");
        let log = EventLog::open(&path);
        log.on_decision(
            "prime.gate",
            &decision_dict(vec![
                ("kind", Value::Str("while".to_string())),
                ("mode", Value::Str("cel".to_string())),
                ("continue", Value::Bool(false)),
                ("iteration", Value::from(0i64)),
                ("values", Value::Dict(electricity_value::Dict::new())),
                ("error", Value::Str("x".repeat(1000))),
            ]),
        );
        log.close();
        let lines = read_lines(&path);
        let event = lines[0].as_dict().unwrap();
        let keys: Vec<&str> = event.keys().map(|k| k.as_str().unwrap()).collect();
        assert_eq!(*keys.last().unwrap(), "error");
        let Value::Str(error) = event.get(&Value::Str("error".to_string())).unwrap() else {
            panic!("error should be a string");
        };
        assert_eq!(error.chars().count(), 500);
        fs::remove_file(&path).unwrap();
    }

    #[test]
    fn start_and_complete_pair_by_path_with_an_ms_field() {
        let path = temp_path("pairing");
        let log = EventLog::open(&path);
        let id = log.on_start("prime", None);
        log.on_complete("prime", id, None, None);
        log.close();
        let lines = read_lines(&path);
        let end = lines[1].as_dict().unwrap();
        assert_eq!(
            end.get(&Value::Str("id".to_string())),
            Some(&Value::from(0i64))
        );
        assert!(end.contains_key(&Value::Str("ms".to_string())));
        fs::remove_file(&path).unwrap();
    }

    #[test]
    fn on_complete_carries_token_and_cost_keys_after_ms_and_error_in_order() {
        // #855: tokens_sent, tokens_received, tokens_cached_in,
        // tokens_cache_write, cost_usd, in that order, right after ms/error.
        let path = temp_path("end-tokens-order");
        let log = EventLog::open(&path);
        let id = log.on_start("prime.ask", None);
        let meta = decision_dict(vec![
            (
                "completed_at",
                Value::Str("2024-01-01T00:00:00Z".to_string()),
            ),
            ("tokens_sent_total", Value::from(13i64)),
            ("tokens_received_total", Value::from(5i64)),
            ("tokens_cached_in_total", Value::from(9i64)),
            ("tokens_cache_write_total", Value::from(3i64)),
            ("cost_usd", Value::from(0.02)),
        ]);
        log.on_complete("prime.ask", id, Some("boom"), Some(&meta));
        log.close();
        let lines = read_lines(&path);
        let end = lines[1].as_dict().unwrap();
        let keys: Vec<&str> = end.keys().map(|k| k.as_str().unwrap()).collect();
        let error_pos = keys.iter().position(|k| *k == "error").unwrap();
        assert_eq!(
            &keys[error_pos + 1..],
            &[
                "tokens_sent",
                "tokens_received",
                "tokens_cached_in",
                "tokens_cache_write",
                "cost_usd"
            ]
        );
        assert_eq!(
            end.get(&Value::Str("tokens_sent".to_string())),
            Some(&Value::from(13i64))
        );
        assert_eq!(
            end.get(&Value::Str("cost_usd".to_string())),
            Some(&Value::from(0.02))
        );
        fs::remove_file(&path).unwrap();
    }

    #[test]
    fn on_complete_prefers_the_total_field_over_the_plain_one() {
        // #855: the same precedence the run's own totals use.
        let path = temp_path("end-tokens-total-precedence");
        let log = EventLog::open(&path);
        let id = log.on_start("prime.ask", None);
        let meta = decision_dict(vec![
            (
                "completed_at",
                Value::Str("2024-01-01T00:00:00Z".to_string()),
            ),
            ("tokens_sent", Value::from(8i64)),
            ("tokens_sent_total", Value::from(13i64)),
            ("tokens_received", Value::from(3i64)),
            ("tokens_received_total", Value::from(5i64)),
        ]);
        log.on_complete("prime.ask", id, None, Some(&meta));
        log.close();
        let lines = read_lines(&path);
        let end = lines[1].as_dict().unwrap();
        assert_eq!(
            end.get(&Value::Str("tokens_sent".to_string())),
            Some(&Value::from(13i64))
        );
        assert_eq!(
            end.get(&Value::Str("tokens_received".to_string())),
            Some(&Value::from(5i64))
        );
        fs::remove_file(&path).unwrap();
    }

    #[test]
    fn on_complete_omits_a_token_key_the_adapter_never_reported() {
        // #855/#786: absent on meta, so absent on the end line too.
        let path = temp_path("end-tokens-absent");
        let log = EventLog::open(&path);
        let id = log.on_start("prime.ask", None);
        let meta = decision_dict(vec![
            (
                "completed_at",
                Value::Str("2024-01-01T00:00:00Z".to_string()),
            ),
            ("tokens_sent", Value::from(4i64)),
            ("tokens_received", Value::from(6i64)),
        ]);
        log.on_complete("prime.ask", id, None, Some(&meta));
        log.close();
        let lines = read_lines(&path);
        let end = lines[1].as_dict().unwrap();
        assert_eq!(
            end.get(&Value::Str("tokens_sent".to_string())),
            Some(&Value::from(4i64))
        );
        assert!(!end.contains_key(&Value::Str("tokens_cached_in".to_string())));
        assert!(!end.contains_key(&Value::Str("tokens_cache_write".to_string())));
        assert!(!end.contains_key(&Value::Str("cost_usd".to_string())));
        fs::remove_file(&path).unwrap();
    }

    #[test]
    fn on_complete_includes_a_zero_token_count_the_adapter_did_report() {
        // #786's presence rule: present when the adapter reported it,
        // zero included -- distinct from absent entirely.
        let path = temp_path("end-tokens-zero");
        let log = EventLog::open(&path);
        let id = log.on_start("prime.ask", None);
        let meta = decision_dict(vec![
            (
                "completed_at",
                Value::Str("2024-01-01T00:00:00Z".to_string()),
            ),
            ("tokens_sent", Value::from(4i64)),
            ("tokens_received", Value::from(6i64)),
            ("tokens_cached_in", Value::from(0i64)),
        ]);
        log.on_complete("prime.ask", id, None, Some(&meta));
        log.close();
        let lines = read_lines(&path);
        let end = lines[1].as_dict().unwrap();
        assert_eq!(
            end.get(&Value::Str("tokens_cached_in".to_string())),
            Some(&Value::from(0i64))
        );
        fs::remove_file(&path).unwrap();
    }

    #[test]
    fn on_complete_carries_nothing_for_a_container_effect() {
        // #855: a `use`/`dynamic`/plain `loop`/`if` never sets any of
        // these fields on its own meta, so its end line gains none.
        let path = temp_path("end-tokens-container");
        let log = EventLog::open(&path);
        let id = log.on_start("prime.child", None);
        log.on_complete("prime.child", id, None, None);
        log.close();
        let lines = read_lines(&path);
        let end = lines[1].as_dict().unwrap();
        for key in [
            "tokens_sent",
            "tokens_received",
            "tokens_cached_in",
            "tokens_cache_write",
            "cost_usd",
        ] {
            assert!(!end.contains_key(&Value::Str(key.to_string())));
        }
        fs::remove_file(&path).unwrap();
    }

    #[test]
    fn on_complete_has_token_keys_without_completed_at() {
        // As in the run's own totals (`Totals::observe_meta`): an `if` that
        // `--until` ended the run at has asked its question and has no
        // `completed_at` (#1106).
        let path = temp_path("end-tokens-no-completed-at");
        let log = EventLog::open(&path);
        let id = log.on_start("prime.ask", None);
        let meta = decision_dict(vec![
            ("tokens_sent", Value::from(4i64)),
            ("tokens_received", Value::from(6i64)),
            ("cost_usd", Value::from(0.01)),
        ]);
        log.on_complete("prime.ask", id, None, Some(&meta));
        log.close();
        let lines = read_lines(&path);
        let end = lines[1].as_dict().unwrap();
        for key in ["tokens_sent", "tokens_received", "cost_usd"] {
            assert!(end.contains_key(&Value::Str(key.to_string())));
        }
        fs::remove_file(&path).unwrap();
    }

    #[test]
    fn two_overlapping_calls_on_the_same_path_each_end_pairs_with_its_own_start() {
        // PR #454: start A, start B
        // (both on the same path -- an unnamed `flow: tree` loop's own
        // concurrent passes, once loop support lands, share exactly this
        // shape), then end A, then end B. A bare `Vec::pop` would hand
        // B's own id back for A's own end (and vice versa); removing by
        // the exact id `on_start` returned keeps them straight
        // regardless of finish order.
        let path = temp_path("overlapping");
        let log = EventLog::open(&path);
        let id_a = log.on_start("prime.lp.step", None);
        let id_b = log.on_start("prime.lp.step", None);
        assert_eq!((id_a, id_b), (0, 1));
        log.on_complete("prime.lp.step", id_a, None, None);
        log.on_complete("prime.lp.step", id_b, None, None);
        log.close();
        let lines = read_lines(&path);
        let end_a = lines[2].as_dict().unwrap();
        let end_b = lines[3].as_dict().unwrap();
        assert_eq!(
            end_a.get(&Value::Str("id".to_string())),
            Some(&Value::from(0i64))
        );
        assert_eq!(
            end_b.get(&Value::Str("id".to_string())),
            Some(&Value::from(1i64))
        );
        fs::remove_file(&path).unwrap();
    }

    #[test]
    fn a_complete_with_no_matching_start_gets_a_null_id_and_no_ms() {
        let path = temp_path("unmatched");
        let log = EventLog::open(&path);
        log.on_complete("prime", 0, Some("boom"), None);
        log.close();
        let lines = read_lines(&path);
        let end = lines[0].as_dict().unwrap();
        assert_eq!(end.get(&Value::Str("id".to_string())), Some(&Value::None));
        assert!(!end.contains_key(&Value::Str("ms".to_string())));
        assert_eq!(
            end.get(&Value::Str("error".to_string())),
            Some(&Value::Str("boom".to_string()))
        );
        fs::remove_file(&path).unwrap();
    }

    #[test]
    fn a_write_failure_disables_further_writes_without_panicking() {
        // (A folder can't be created below a file.)
        let file = temp_path("no-folder");
        fs::write(&file, "x").unwrap();
        let log = EventLog::open(&file.join("events.jsonl"));
        log.run_start("run-1", "doc.yml", None, None);
        assert!(log.close());
        fs::remove_file(&file).unwrap();
    }

    /// Pins the wire format against `cof`'s own `_write_line`
    /// (`json.dumps(payload, separators=(",", ":"))`, `cli/events.py`):
    /// no space after either `,` or `:`, for a known payload.
    #[test]
    fn write_line_matches_cof_s_compact_separators_for_a_known_payload() {
        let path = temp_path("separators");
        let log = EventLog::open(&path);
        log.run_end(true, None, None, None);
        log.close();
        let line = fs::read_to_string(&path).unwrap();
        let line = line.trim_end_matches('\n');
        let parsed = electricity_json::loads(line).unwrap();
        let ts = parsed
            .as_dict()
            .unwrap()
            .get(&Value::Str("ts".to_string()))
            .unwrap()
            .as_str()
            .unwrap()
            .to_string();
        let expected =
            format!("{{\"v\":1,\"seq\":0,\"ts\":\"{ts}\",\"ev\":\"run_end\",\"ok\":true}}");
        assert_eq!(line, expected);
        fs::remove_file(&path).unwrap();
    }

    #[test]
    fn error_text_is_truncated_at_500_characters() {
        let path = temp_path("truncate");
        let log = EventLog::open(&path);
        let long_error = "x".repeat(600);
        log.on_complete("prime", 0, Some(&long_error), None);
        log.close();
        let lines = read_lines(&path);
        let error = lines[0]
            .as_dict()
            .unwrap()
            .get(&Value::Str("error".to_string()))
            .unwrap()
            .as_str()
            .unwrap();
        assert_eq!(error.chars().count(), 500);
        fs::remove_file(&path).unwrap();
    }
}
