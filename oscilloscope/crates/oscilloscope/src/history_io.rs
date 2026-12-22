//! `osi`'s own wiring for run history (issue #649): the one place in
//! the binary crate that reads `OSI_HISTORY`/`OSI_HISTORY_DIR`/
//! `$XDG_STATE_HOME`/`$HOME`, resolves the document a run or watch is
//! keyed by, reads a document's own history once and keeps its
//! statistics in memory, and writes one record at a run's own end.
//! `oscilloscope_core::history` holds every rule; this module only
//! decides *when* those functions run and with which paths.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use oscilloscope_core::history::{self, DocumentStats, HistoryRecord};
use oscilloscope_core::model::RunModel;
use oscilloscope_core::plan::PlanTree;
use oscilloscope_core::render::Header;

/// The longest osi waits, on its way out, for another process to let go
/// of a history file's lock.
const LOCK_WAIT: Duration = Duration::from_secs(2);
const LOCK_RETRY_INTERVAL: Duration = Duration::from_millis(20);

/// `OSI_HISTORY_DIR`, else `OSI_HISTORY=off`, else the XDG state path
/// (issue #649) -- `no_history_flag` is `--no-history`, checked
/// first since it always wins. Reads the process environment exactly
/// once, here; every other function in this module takes the result
/// as a plain parameter.
pub fn resolve_history_dir(no_history_flag: bool) -> Option<PathBuf> {
    if no_history_flag {
        return None;
    }
    if std::env::var("OSI_HISTORY").ok().as_deref() == Some("off") {
        return None;
    }
    let override_dir = std::env::var_os("OSI_HISTORY_DIR").map(PathBuf::from);
    let xdg_state_home = std::env::var_os("XDG_STATE_HOME").map(PathBuf::from);
    let home = std::env::var_os("HOME").map(PathBuf::from);
    history::resolve_history_dir(
        override_dir.as_deref(),
        xdg_state_home.as_deref(),
        home.as_deref(),
    )
}

/// Makes `path` absolute -- `canonicalize` when it still exists (the
/// common case, and the one that also resolves symlinks so two
/// different paths to the same file resolve the same way), else a
/// plain `cwd`-joined fallback so a path that vanished (the document
/// mid-run, a run directory not yet created) still resolves to
/// *something* usable. Shared by [`resolve_run_document_path`] (issue
/// #649) and the registry's own absolute `orchestration`/`config`/
/// `run_dir`.
pub(crate) fn absolute_path(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| {
        if path.is_absolute() {
            path.to_path_buf()
        } else {
            std::env::current_dir()
                .map(|cwd| cwd.join(path))
                .unwrap_or_else(|_| path.to_path_buf())
        }
    })
}

/// `osi <doc>`'s own document key (issue #649's `document (absolute
/// path)`): the orchestration argument `osi` was actually given,
/// made absolute.
pub fn resolve_run_document_path(orchestration: &Path) -> String {
    absolute_path(orchestration).to_string_lossy().into_owned()
}

/// `osi watch`'s own document key: an absolute `runtime.last_run.
/// orchestration_path`, else `--plan`, else history is off for this
/// watch (issue #649's own decision) -- `None` only while there is no
/// state to decide from yet at all (too early to tell either way, and
/// too early to fall back to `--plan` either: deciding before the
/// first live-state write exists at all would settle on `--plan` on
/// the very first frame even when that write, once it arrives, would
/// have given an absolute path of its own -- `document_settled`
/// never asks again after this answers once). The caller only warns
/// once, the first time this actually settles on "off" rather than
/// "not yet known".
fn resolve_watch_document_path(
    state: Option<&serde_json::Value>,
    plan_arg: Option<&Path>,
) -> Option<Option<String>> {
    let state = state?;
    if let Some(path) = oscilloscope_core::model::orchestration_path(state) {
        let path = Path::new(path);
        if path.is_absolute() {
            // Canonicalized the same way `resolve_run_document_path`
            // already is (issue #649): without this, the very same
            // document could key to two different history files
            // depending on whether it was reached through `osi <doc>`
            // (which canonicalizes) or `osi watch`'s own state-read
            // path (which otherwise wouldn't) -- symlinked temp
            // directories (macOS's own `/tmp` included) make this a
            // real, not just theoretical, mismatch.
            let resolved = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
            return Some(Some(resolved.to_string_lossy().into_owned()));
        }
    }
    if let Some(plan_arg) = plan_arg {
        let resolved = std::fs::canonicalize(plan_arg).unwrap_or_else(|_| plan_arg.to_path_buf());
        return Some(Some(resolved.to_string_lossy().into_owned()));
    }
    Some(None)
}

/// [`HistoryHandle`]'s statistics, and what they were worked out for: a
/// watch can learn the document's plan only after its first redraw.
struct CachedStats {
    document_hash: Option<String>,
    plan_id: u64,
    stats: Rc<DocumentStats>,
}

/// Run history's own state for one `osi`/`osi watch` invocation
/// (issue #649): resolves the document lazily for a watch (once the
/// first live-state write names it), reads a document's history
/// exactly once, and recomputes [`DocumentStats`] only when the
/// current run's own `document_hash` changes (it never does, but a
/// watch attaching mid-run and a run starting are both "the first
/// time" this is asked). `RefCell`s rather than `&mut self`
/// throughout: every real call site already holds `model`/`plan`
/// borrows of its own, and this is never touched from more than one
/// place at a time.
pub struct HistoryHandle {
    dir: Option<PathBuf>,
    document: RefCell<Option<String>>,
    /// `osi watch --plan`'s own value, used only to resolve
    /// [`Self::document`] when `runtime.last_run.orchestration_path`
    /// isn't absolute -- `None` for `osi <doc>`, which already knows
    /// its document from the CLI argument alone.
    watch_plan_fallback: Option<PathBuf>,
    /// Set once [`Self::ensure_document`] has made its one decision
    /// for a watch (a real path, or off) -- never retried after that,
    /// even if a later state write would have resolved differently.
    document_settled: std::cell::Cell<bool>,
    warned_no_document: std::cell::Cell<bool>,
    /// The config path as given, recorded in the history record
    /// exactly as given -- never resolved further, and never the
    /// config's own contents.
    config: Option<String>,
    /// This run's own, already-absolute run directory -- lets
    /// "Recent Runs" open a finished run read-only once the
    /// registry entry for it is long gone.
    run_dir: Option<String>,
    records: RefCell<Option<Vec<HistoryRecord>>>,
    stats: RefCell<Option<CachedStats>>,
    /// A notice [`Self::ensure_document`] has, but hasn't printed yet
    /// -- `ensure_document` itself runs on every redraw inside the
    /// TUI's own raw-mode, alternate-screen loop, where a bare
    /// `eprintln!` would land as a stray line over the drawn frame.
    /// The caller takes these with [`Self::take_notices`] once the
    /// terminal is back to normal (or, for `--glance`, once its own
    /// loop ends) and prints them there instead.
    pending_notices: RefCell<Vec<String>>,
    /// What went wrong, or is unsafe, about the last [`Self::write`]
    /// -- taken with [`Self::take_warnings`] and shown on the status
    /// line while the TUI is up, else on stderr (issue #940).
    warnings: RefCell<Vec<String>>,
    warned_insecure_dir: std::cell::Cell<bool>,
    /// The `run_id` and `started_at` of the run already recorded: its
    /// end is written once, when it's first seen (issue #953), and
    /// again asked for when osi quits.
    recorded: RefCell<Option<(String, String)>>,
    /// Records not in the history yet because another process holds
    /// the file's lock, oldest first: [`Self::write_waiting`] tries
    /// them again, [`Self::finish_writing`] waits for them.
    waiting: RefCell<VecDeque<HistoryRecord>>,
}

impl HistoryHandle {
    /// `osi <doc>`: the document is already known, so there is
    /// nothing left to resolve lazily. `config` is as given on the
    /// command line (`None` for a run with none); `run_dir` is
    /// already absolute.
    pub fn for_run(
        dir: Option<PathBuf>,
        document: String,
        config: Option<String>,
        run_dir: Option<String>,
    ) -> Self {
        HistoryHandle {
            dir,
            document: RefCell::new(Some(document)),
            watch_plan_fallback: None,
            document_settled: std::cell::Cell::new(true),
            warned_no_document: std::cell::Cell::new(false),
            config,
            run_dir,
            records: RefCell::new(None),
            stats: RefCell::new(None),
            pending_notices: RefCell::new(Vec::new()),
            warnings: RefCell::new(Vec::new()),
            warned_insecure_dir: std::cell::Cell::new(false),
            recorded: RefCell::new(None),
            waiting: RefCell::new(VecDeque::new()),
        }
    }

    /// `osi watch`: the document is resolved lazily, from the first
    /// live-state write that names one (issue #649). `config` is
    /// `--config`, as given; `run_dir` is the watch's own, already
    /// absolute run directory.
    pub fn for_watch(
        dir: Option<PathBuf>,
        plan_fallback: Option<PathBuf>,
        config: Option<String>,
        run_dir: Option<String>,
    ) -> Self {
        HistoryHandle {
            dir,
            document: RefCell::new(None),
            watch_plan_fallback: plan_fallback,
            document_settled: std::cell::Cell::new(false),
            warned_no_document: std::cell::Cell::new(false),
            config,
            run_dir,
            records: RefCell::new(None),
            stats: RefCell::new(None),
            pending_notices: RefCell::new(Vec::new()),
            warnings: RefCell::new(Vec::new()),
            warned_insecure_dir: std::cell::Cell::new(false),
            recorded: RefCell::new(None),
            waiting: RefCell::new(VecDeque::new()),
        }
    }

    /// Every notice queued so far, removing them -- the caller's own
    /// job to print, once it's safe to (issue #649; see
    /// [`Self::pending_notices`]'s own doc comment).
    pub fn take_notices(&self) -> Vec<String> {
        std::mem::take(&mut self.pending_notices.borrow_mut())
    }

    /// Every warning queued so far, removing them.
    pub fn take_warnings(&self) -> Vec<String> {
        std::mem::take(&mut self.warnings.borrow_mut())
    }

    fn ensure_document(&self, state: Option<&serde_json::Value>) {
        if self.document_settled.get() {
            return;
        }
        match resolve_watch_document_path(state, self.watch_plan_fallback.as_deref()) {
            None => {}
            Some(resolved) => {
                self.document_settled.set(true);
                *self.document.borrow_mut() = resolved;
                if self.document.borrow().is_none() && !self.warned_no_document.get() {
                    self.warned_no_document.set(true);
                    self.pending_notices.borrow_mut().push(
                        "osi: this watch has no absolute orchestration path and no --plan; \
                         history is off for it"
                            .to_string(),
                    );
                }
            }
        }
    }

    fn cached_stats(
        &self,
        current_hash: Option<&str>,
        plan: &PlanTree,
    ) -> Option<Rc<DocumentStats>> {
        let dir = self.dir.as_ref()?;
        let document = self.document.borrow();
        let document = document.as_ref()?;
        if self.records.borrow().is_none() {
            *self.records.borrow_mut() = Some(history::read_records(dir, document));
        }
        let up_to_date = self.stats.borrow().as_ref().is_some_and(|cached| {
            cached.document_hash.as_deref() == current_hash && cached.plan_id == plan.id()
        });
        if !up_to_date {
            let records = self.records.borrow();
            *self.stats.borrow_mut() = Some(CachedStats {
                document_hash: current_hash.map(str::to_string),
                plan_id: plan.id(),
                stats: Rc::new(history::compute_stats(
                    records.as_ref().unwrap(),
                    current_hash,
                    plan,
                )),
            });
        }
        self.stats
            .borrow()
            .as_ref()
            .map(|cached| Rc::clone(&cached.stats))
    }

    /// What this document's past runs say (issue #649) -- `None` with
    /// no state yet, history off, or a watch whose document isn't
    /// known.
    pub fn stats(
        &self,
        state: Option<&serde_json::Value>,
        plan: &PlanTree,
    ) -> Option<Rc<DocumentStats>> {
        self.ensure_document(state);
        let current_hash = state?
            .pointer("/runtime/last_run/document_hash")
            .and_then(serde_json::Value::as_str);
        self.cached_stats(current_hash, plan)
    }

    /// Writes one record for this run, once it has truly ended
    /// (issue #649: "a run that aborts with no final write ... [is]
    /// not recorded" -- covered here by `run_ended`, same gate every
    /// other ending already uses). A no-op with history off, an
    /// unresolved watch document, or a `state` that didn't end this
    /// way (still running, or genuinely aborted). Never waits: with the
    /// file locked by another process, the record is kept for
    /// [`Self::write_waiting`] and [`Self::finish_writing`].
    pub fn write(
        &self,
        engine: Option<&str>,
        state: Option<&serde_json::Value>,
        model: &RunModel,
        plan: &PlanTree,
    ) {
        self.ensure_document(state);
        let Some(dir) = &self.dir else { return };
        let Some(document) = self.document.borrow().clone() else {
            return;
        };
        let Some(state) = state else { return };
        if !oscilloscope_core::model::run_ended(state) {
            return;
        }
        // `self.config` as given (`--config`, or whatever the
        // registry/process-arguments fallback resolved to at attach
        // time) -- else the
        // engine's own `run_start.config` (issue A), known by now
        // even for a run `attach_discovered_run` first found with
        // neither (the live-state-in-cwd source): this is the one
        // point a finished run's history is actually written, well
        // after its own events have had a chance to name one.
        let config = self.config.as_deref().or_else(|| model.run_start_config());
        let Some(record) = history::build_record(
            &document,
            config,
            self.run_dir.as_deref(),
            engine,
            state,
            model,
            plan,
        ) else {
            return;
        };
        let written = (record.run_id.clone(), record.started_at.clone());
        if self.recorded.borrow().as_ref() == Some(&written) {
            return;
        }
        // The ended run stays on screen after this (issue #953), with
        // the usual times of the runs before it: read them now, while
        // its own record isn't among them.
        self.cached_stats(record.document_hash.as_deref(), plan);
        if !self.warned_insecure_dir.replace(true) {
            self.warnings
                .borrow_mut()
                .extend(history::insecure_history_dir_warning(dir));
        }
        *self.recorded.borrow_mut() = Some(written);
        self.waiting.borrow_mut().push_back(record);
        self.write_waiting();
    }

    /// Writes the records still waiting for a lock another process
    /// held, without waiting for it now either. True once none is left.
    pub fn write_waiting(&self) -> bool {
        let mut waiting = self.waiting.borrow_mut();
        let Some(dir) = &self.dir else { return true };
        while let Some(record) = waiting.front() {
            match history::append_record(dir, &record.document, record) {
                Ok(false) => return false,
                Ok(true) => {
                    let _ = history::evict_if_needed(dir);
                    // Another run has started since: this record is
                    // one of the runs before it.
                    if self.recorded.borrow().is_none() {
                        *self.records.borrow_mut() = None;
                        *self.stats.borrow_mut() = None;
                    }
                }
                Err(err) => {
                    self.warnings
                        .borrow_mut()
                        .push(format!("osi: couldn't write run history: {err}"));
                    // Not recorded after all: a later `write` of the
                    // same run tries again.
                    self.recorded.borrow_mut().take_if(|(run_id, started_at)| {
                        *run_id == record.run_id && *started_at == record.started_at
                    });
                }
            }
            waiting.pop_front();
        }
        true
    }

    /// The last step of every way out of osi: waits up to [`LOCK_WAIT`]
    /// for the records still waiting for a lock, then gives up on them
    /// with one warning. Returns every warning not shown yet.
    pub fn finish_writing(&self) -> Vec<String> {
        let deadline = Instant::now() + LOCK_WAIT;
        while !self.write_waiting() {
            if Instant::now() >= deadline {
                self.waiting.borrow_mut().clear();
                self.warnings.borrow_mut().push(
                    "osi: couldn't write run history: another process has its file locked"
                        .to_string(),
                );
                break;
            }
            std::thread::sleep(LOCK_RETRY_INTERVAL);
        }
        self.take_warnings()
    }

    /// Another run starts in the directory being watched: its usual
    /// times include the run just recorded, so nothing read before
    /// that is kept.
    pub fn start_new_run(&self) {
        *self.recorded.borrow_mut() = None;
        *self.records.borrow_mut() = None;
        *self.stats.borrow_mut() = None;
    }
}

/// Writes everything history has to say about this run onto `header`
/// (issue #649), right after every real `render::build`/`build_folded`
/// in the TUI and `--glance` loops. A no-op (the header keeps reading
/// `loop ETA ~`, or nothing) when [`HistoryHandle::stats`] has none.
pub fn apply_history(
    history: &HistoryHandle,
    header: &mut Header,
    state: Option<&serde_json::Value>,
    model: &RunModel,
    plan: &PlanTree,
    now: &str,
) {
    if let Some(stats) = history.stats(state, plan) {
        history::apply_history_to_header(header, &stats, state, model, plan, now);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Issue #953: a run's end is recorded once, and the ended run
    /// keeps reading the usual times of the runs before it until
    /// another one starts.
    #[test]
    fn a_run_is_recorded_once_and_counts_for_the_next_run_only() {
        let dir = tempfile::tempdir().unwrap();
        let document = "/tmp/does-not-need-to-exist.yml".to_string();
        let handle =
            HistoryHandle::for_run(Some(dir.path().to_path_buf()), document.clone(), None, None);
        let state = serde_json::json!({
            "prime": {"meta": {"created_at": "2026-01-01T01:00:00Z", "error": null}},
            "runtime": {"last_run": {
                "run_id": "run-1",
                "started_at": "2026-01-01T01:00:00Z",
                "completed_at": "2026-01-01T01:01:00Z",
                "document_hash": "h1",
            }},
        });
        let write = || {
            handle.write(
                Some("cof"),
                Some(&state),
                &RunModel::new(),
                &PlanTree::empty(),
            )
        };
        write();
        assert_eq!(history::read_records(dir.path(), &document).len(), 1);
        assert_eq!(
            handle
                .cached_stats(Some("h1"), &PlanTree::empty())
                .unwrap()
                .same_hash_ok_count,
            0
        );

        let file = history::history_file_path(dir.path(), &document);
        std::fs::remove_file(&file).unwrap();
        write();
        assert!(!file.exists(), "quitting afterwards writes nothing");

        handle.start_new_run();
        write();
        handle.start_new_run();
        assert_eq!(
            handle
                .cached_stats(Some("h1"), &PlanTree::empty())
                .unwrap()
                .same_hash_ok_count,
            1
        );
    }

    /// A finished run's state, for a test that writes its record.
    fn ended_state(run_id: &str) -> serde_json::Value {
        serde_json::json!({
            "prime": {"meta": {"created_at": "2026-01-01T01:00:00Z", "error": null}},
            "runtime": {"last_run": {
                "run_id": run_id,
                "started_at": "2026-01-01T01:00:00Z",
                "completed_at": "2026-01-01T01:01:00Z",
                "document_hash": "h1",
            }},
        })
    }

    /// Takes `document`'s history lock through a file handle of the
    /// test's own, as another process would; dropping it lets go.
    fn hold_lock(dir: &Path, document: &str) -> std::fs::File {
        use std::os::unix::io::AsRawFd;
        let mut path = history::history_file_path(dir, document).into_os_string();
        path.push(".lock");
        let file = std::fs::File::create(path).unwrap();
        assert_eq!(
            unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) },
            0
        );
        file
    }

    /// Issue #953: a run's end is written from inside the UI loop, so
    /// a lock another process holds never blocks it. The lock is let
    /// go only after the calls below have returned: one that waited
    /// for it would never return.
    #[test]
    fn a_locked_history_file_never_holds_the_loop_and_gets_the_record_later() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join("history");
        history::ensure_history_dir(&dir).unwrap();
        let document = "/tmp/does-not-need-to-exist.yml".to_string();
        let handle = HistoryHandle::for_run(Some(dir.clone()), document.clone(), None, None);
        let write = |run_id| {
            handle.write(
                Some("cof"),
                Some(&ended_state(run_id)),
                &RunModel::new(),
                &PlanTree::empty(),
            )
        };
        let run_ids = || {
            let records = history::read_records(&dir, &document);
            let mut ids: Vec<String> = records.into_iter().map(|r| r.run_id).collect();
            ids.sort();
            ids
        };

        let lock = hold_lock(&dir, &document);
        write("run-1");
        assert!(!handle.write_waiting(), "still waiting for the lock");
        // Another run takes the directory over before the lock is free.
        handle.start_new_run();
        assert_eq!(
            handle
                .cached_stats(Some("h1"), &PlanTree::empty())
                .unwrap()
                .same_hash_ok_count,
            0
        );
        assert_eq!(run_ids(), Vec::<String>::new());
        assert_eq!(handle.take_warnings(), Vec::<String>::new());

        drop(lock);
        assert!(handle.write_waiting(), "nothing left to write");
        assert_eq!(run_ids(), ["run-1"]);
        assert_eq!(
            handle
                .cached_stats(Some("h1"), &PlanTree::empty())
                .unwrap()
                .same_hash_ok_count,
            1
        );

        write("run-2");
        write("run-2");
        assert_eq!(handle.finish_writing(), Vec::<String>::new());
        assert_eq!(run_ids(), ["run-1", "run-2"]);
    }

    /// On the way out osi waits for the lock, but not for ever.
    #[test]
    fn quitting_waits_for_a_locked_history_file_then_gives_up_with_one_warning() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join("history");
        history::ensure_history_dir(&dir).unwrap();
        let document = "/tmp/does-not-need-to-exist.yml".to_string();
        let handle = HistoryHandle::for_run(Some(dir.clone()), document.clone(), None, None);
        let write = |run_id| {
            handle.write(
                Some("cof"),
                Some(&ended_state(run_id)),
                &RunModel::new(),
                &PlanTree::empty(),
            )
        };

        let lock = hold_lock(&dir, &document);
        write("run-1");
        let release = std::thread::spawn(move || {
            std::thread::sleep(LOCK_RETRY_INTERVAL * 5);
            drop(lock);
        });
        assert_eq!(handle.finish_writing(), Vec::<String>::new());
        release.join().unwrap();
        assert_eq!(history::read_records(&dir, &document).len(), 1);

        let _lock = hold_lock(&dir, &document);
        write("run-2");
        write("run-3");
        let warnings = handle.finish_writing();
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(warnings[0].contains("another process has its file locked"));
        // `finish_run` asks for the same run's record once more.
        write("run-3");
        assert_eq!(handle.finish_writing(), Vec::<String>::new());
        assert_eq!(history::read_records(&dir, &document).len(), 1);
    }

    /// Issue #940: `write` never prints; a history directory open to
    /// others, and a record that can't be written, are left for the
    /// caller to show, the first of them once.
    #[test]
    fn write_queues_its_warnings_for_the_caller() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let open_dir = |mode| {
            std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(mode)).unwrap()
        };
        let handle = HistoryHandle::for_run(
            Some(dir.path().to_path_buf()),
            "/tmp/does-not-need-to-exist.yml".to_string(),
            None,
            None,
        );
        let ended = |run_id: &str| {
            serde_json::json!({
                "prime": {"meta": {"created_at": "2026-01-01T01:00:00Z"}},
                "runtime": {"last_run": {
                    "run_id": run_id,
                    "started_at": "2026-01-01T01:00:00Z",
                    "completed_at": "2026-01-01T01:01:00Z",
                    "ok": true,
                    "document_hash": "h1",
                }},
            })
        };
        let write = |run_id| {
            handle.write(
                Some("cof"),
                Some(&ended(run_id)),
                &RunModel::new(),
                &PlanTree::empty(),
            );
            handle.take_warnings()
        };
        open_dir(0o755);
        let warnings = write("run-1");
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(warnings[0].contains("group- or world-accessible (mode 755)"));
        assert_eq!(write("run-2"), Vec::<String>::new());

        // No file yet and a directory that can't take one.
        for entry in std::fs::read_dir(dir.path()).unwrap() {
            std::fs::remove_file(entry.unwrap().path()).unwrap();
        }
        open_dir(0o500);
        let warnings = write("run-3");
        open_dir(0o700);
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(warnings[0].contains("couldn't write run history"));
    }

    /// Issue #649's "history: N of 3 runs": a real `HistoryHandle`
    /// over a temp directory holding one ok record of the current
    /// document hash, and a state shaped like a live run's (not a
    /// hand-set header, unlike `tui.rs`'s own overview goldens, which
    /// never go through `apply_history` at all and so never
    /// caught this). One ok run is below `history::P50_MIN_RUNS`, so
    /// there's no whole-run ETA yet, but the count itself must still
    /// come through as `1`, not `0`.
    #[test]
    fn apply_history_reports_the_real_count_below_the_eta_threshold() {
        let history_dir = tempfile::tempdir().unwrap();
        let document = "/tmp/does-not-need-to-exist.yml".to_string();
        let record = HistoryRecord {
            v: history::FORMAT_VERSION,
            run_id: "run-1".to_string(),
            document: document.clone(),
            config: None,
            run_dir: None,
            document_hash: Some("h1".to_string()),
            engine: Some("cof".to_string()),
            label: None,
            started_at: "2026-01-01T00:00:00Z".to_string(),
            ended_at: "2026-01-01T00:01:00Z".to_string(),
            outcome: history::Outcome::Ok,
            wall_s: 60.0,
            resumed: false,
            effects_run: 1,
            tokens_sent: 0,
            tokens_received: 0,
            cost_usd: None,
            steps: Default::default(),
            phases: Default::default(),
        };
        history::append_record(history_dir.path(), &document, &record).unwrap();

        let handle =
            HistoryHandle::for_run(Some(history_dir.path().to_path_buf()), document, None, None);
        let plan = PlanTree::empty();
        let mut model = RunModel::new();
        let state = serde_json::json!({
            "prime": {"meta": {"created_at": "2026-01-01T01:00:00Z"}},
            "runtime": {
                "last_run": {
                    "started_at": "2026-01-01T01:00:00Z",
                    "document_hash": "h1",
                },
            },
        });
        let mut rendered = oscilloscope_core::render::build(
            "/tmp/does-not-need-to-exist.yml",
            "cof",
            &plan,
            &mut model,
            Some(&state),
            oscilloscope_core::model::ProcessState::Running,
            30.0,
            "2026-01-01T01:00:30Z",
            &[],
        );
        assert_eq!(rendered.header.history_same_hash_count, None);

        apply_history(
            &handle,
            &mut rendered.header,
            Some(&state),
            &model,
            &plan,
            "2026-01-01T01:00:30Z",
        );

        assert_eq!(rendered.header.history_same_hash_count, Some(1));
    }

    /// Every frame reads the same statistics; another plan, which a watch
    /// can learn mid-run, has its own.
    #[test]
    fn the_statistics_are_shared_until_the_plan_changes() {
        let history_dir = tempfile::tempdir().unwrap();
        let handle = HistoryHandle::for_run(
            Some(history_dir.path().to_path_buf()),
            "/doc.yml".to_string(),
            None,
            None,
        );
        let state = serde_json::json!({"runtime": {"last_run": {"document_hash": "h1"}}});
        let plan = PlanTree::empty();
        let first = handle.stats(Some(&state), &plan).unwrap();
        let again = handle.stats(Some(&state), &plan).unwrap();
        assert!(Rc::ptr_eq(&first, &again));
        let other = handle.stats(Some(&state), &PlanTree::empty()).unwrap();
        assert!(!Rc::ptr_eq(&first, &other));
    }

    #[test]
    fn resolve_watch_document_path_waits_for_the_first_state_before_falling_back_to_plan() {
        // No state yet at all: too early to tell, even with `--plan`
        // in hand -- settling here would lock in `--plan` forever
        // (`document_settled` never asks again), pre-empting an
        // absolute `orchestration_path` the first real state write
        // might still give.
        assert_eq!(
            resolve_watch_document_path(None, Some(Path::new("/plan.yml"))),
            None
        );
    }

    #[test]
    fn resolve_watch_document_path_prefers_an_absolute_orchestration_path_over_plan() {
        let state =
            serde_json::json!({"runtime": {"last_run": {"orchestration_path": "/abs/doc.yml"}}});
        let resolved = resolve_watch_document_path(Some(&state), Some(Path::new("/plan.yml")));
        assert_eq!(resolved, Some(Some("/abs/doc.yml".to_string())));
    }

    #[test]
    fn resolve_watch_document_path_falls_back_to_plan_when_the_path_is_relative() {
        let state = serde_json::json!({"runtime": {"last_run": {"orchestration_path": "doc.yml"}}});
        let resolved = resolve_watch_document_path(Some(&state), Some(Path::new("/plan.yml")));
        assert_eq!(resolved, Some(Some("/plan.yml".to_string())));
    }

    #[test]
    fn resolve_watch_document_path_settles_off_once_state_exists_with_neither() {
        let state = serde_json::json!({"prime": {"value": null}});
        assert_eq!(resolve_watch_document_path(Some(&state), None), Some(None));
    }
}
