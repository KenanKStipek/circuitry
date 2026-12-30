//! `--live-state`: `cli/live_state.py::LiveStateMirror`, ported (issue
//! #431's "`--live-state`" section).
//!
//! Circuitry's own version runs a background thread so a slow disk
//! never stalls the effect dispatching it mirrors, coalescing writes
//! under a `threading.Condition`. electricity has no worker threads of
//! its own, and no second thread for a `--live-state` write to race a
//! store borrow against either -- but it still never takes a snapshot
//! (`Store::saved`) or does I/O from inside [`RunObserver::write`]
//! itself (PR #441): that hook fires synchronously,
//! *from inside* whatever `exec::dynamic`/`exec::tool` call just wrote
//! to the store, which may still be holding a `RefCell` borrow a step
//! or two up its own call stack -- `Store::saved` walking the same
//! tree right then could panic on an already-borrowed node. Instead,
//! [`LiveStateMirror::mark_pending`] (what the observer hook actually
//! calls) only ever sets a flag; [`LiveStateMirror::flush_if_due`] is
//! the one place that ever calls `Store::saved` or touches the
//! filesystem for a coalesced write, and `run_orchestration`'s own
//! `tokio::select!` loop (`src/lib.rs`) calls it only between
//! `execute_root` polls -- never while that future is still holding
//! control (and so never while any node's own borrow from this exact
//! poll could still be live).
//!
//! The one write this module makes unconditionally, regardless of
//! timing or the pending flag, is [`LiveStateMirror::close`]'s final
//! one -- `--live-state`'s own promise to end equal to `--out` (issue
//! #431's acceptance criteria).

use crate::out::render_state;
use electricity_bytecode::EffectPath;
use electricity_platform::private_files::{self, REPLACE_WAIT};
use electricity_value::{Dict, Value};
use electricity_vm::{NodeRef, Store};
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// `cli/live_state.py::LIVE_STATE_INTERVAL_SECONDS`.
pub const LIVE_STATE_INTERVAL: Duration = Duration::from_millis(500);

/// How long a write in the middle of a run waits, on Windows, for a program that
/// has the file open. The run itself waits with it.
const MID_RUN_WAIT: Duration = Duration::from_millis(200);

static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// How many candidate temp names [`create_temp_file`] tries before
/// giving up -- each collision (another writer's own live temp file,
/// or an attacker's planted symlink, see that function's own doc
/// comment) just means "pick another name", so this should never need
/// more than a handful of attempts in practice; the ceiling only turns
/// a pathological case (a directory an attacker has filled with every
/// name this could ever generate) into an `io::Error` instead of an
/// infinite loop.
const MAX_TEMP_NAME_ATTEMPTS: u32 = 1000;

/// Opens a fresh, exclusively-created temp file for *path*'s own
/// atomic write, alongside it in the same directory -- `tempfile::
/// mkstemp`'s own two defenses, ported directly rather than `fs::
/// write`'s plain "truncate or create" (PR #441):
///
/// - `O_CREAT | O_EXCL` (`create_new(true)`): fails outright if
///   *anything* already exists at the candidate path, symlink
///   included -- `fs::write`'s plain open follows a symlink there and
///   happily writes through it to whatever it points at. A
///   predictable name (pid plus a process-local counter) is exactly
///   what makes that attack possible: another local user able to
///   predict this run's own next temp name could plant a symlink at
///   it ahead of time and have this process overwrite -- or, since
///   the file was previously world-readable, read the contents of --
///   whatever that symlink points to. `O_EXCL` closes that window: a
///   pre-placed symlink (or file) at the exact name this call tries
///   makes this `Err(AlreadyExists)`, never followed, so
///   [`write_atomic`] just retries under a new name instead.
/// - mode `0600` (`cli/live_state.py::_replace_file`'s own final live
///   file is `0600` too): nobody but this process's own user can even
///   read the --live-state mirror while a run is in progress, not
///   just once it lands at *path* via the rename below.
fn create_temp_file(parent: &Path, file_name: &str) -> io::Result<(PathBuf, fs::File)> {
    let pid = std::process::id();
    for _ in 0..MAX_TEMP_NAME_ATTEMPTS {
        let counter = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let candidate = parent.join(format!(".{file_name}.{pid}.{counter}.tmp"));
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        match private_files::private(&mut options).open(&candidate) {
            Ok(file) => return Ok((candidate, file)),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        format!(
            "could not create a unique temp file alongside {}",
            parent.display()
        ),
    ))
}

/// Writes *payload* to *path* atomically: a sibling temp file, written
/// in full, then renamed into place in the same directory (so the
/// rename stays on one filesystem) -- `cli/live_state.py::_replace_file`'s
/// own tmp-file-plus-rename shape, with [`create_temp_file`]'s own
/// `mkstemp`-equivalent exclusive create standing in for Python's own
/// `tempfile.mkstemp` call. *wait*: as [`private_files::replace_within`] has it.
fn write_atomic(path: &Path, payload: &str, wait: Duration) -> io::Result<()> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    fs::create_dir_all(&parent)?;
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("live-state");
    let (tmp_path, mut file) = create_temp_file(&parent, file_name)?;
    let written = file
        .write_all(payload.as_bytes())
        .and_then(|()| file.sync_all());
    drop(file);
    let result = written.and_then(|()| private_files::replace_within(&tmp_path, path, wait));
    if result.is_err() {
        let _ = fs::remove_file(&tmp_path);
    }
    result
}

/// `core/use.py::_grafted_snapshot`'s own seam (issue #448, item U6):
/// *root* with *node_path*'s own
/// existing value overlaid by *child_snapshot*'s mirrored effects --
/// every key of the child's own `prime` root except `value`/`meta`
/// (the child document's own effects, not its own top-level result).
/// The records of its effects without a name and of its writers go into
/// the node's `meta`. Without a `prime` dict in *child_snapshot* *root*
/// is returned unchanged. A plain,
/// stateless `Value` -> `Value` transform -- unlike Python's own
/// `replace_node` (which walks a live `Store`'s own mutable state
/// dict), this only ever touches a `Store::saved` snapshot already
/// taken, so there is no node identity/aliasing of a live store to
/// preserve or disturb.
fn grafted_snapshot(root: &Value, node_path: &str, child_snapshot: &Value) -> Value {
    let Some(child_effects) = child_snapshot
        .as_dict()
        .and_then(|d| d.get(&Value::Str("prime".to_string())))
        .and_then(Value::as_dict)
    else {
        return root.clone();
    };
    let mirrored: Dict = child_effects
        .iter()
        .filter(|(k, _)| !matches!(k, Value::Str(s) if s == "value" || s == "meta"))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    let segments: Vec<&str> = node_path.split('.').collect();
    // `core/use.py::_records_of`: the `meta` of the `use` has them.
    let meta = child_effects.get(&Value::from("meta"));
    let records: Dict = ["unnamed", "writes"]
        .into_iter()
        .filter_map(|name| Some((Value::from(name), meta?.as_dict()?.get(&Value::from(name))?)))
        .map(|(name, record)| (name, record.clone()))
        .collect();
    let root = match mirrored.is_empty() {
        // With `flow: tree` they are in the branches until all of these have ended.
        true => root.clone(),
        false => overlay_at_path(root, &segments, &mirrored),
    };
    if records.is_empty() {
        return root;
    }
    let in_meta: Vec<&str> = segments.into_iter().chain(["meta"]).collect();
    overlay_at_path(&root, &in_meta, &records)
}

/// Walks *root* down *segments*, returning a full copy with the dict at
/// that path's own keys from *mirrored* inserted/overwritten -- every
/// other key already there (a `use` node's own `value`/`meta`
/// included) survives untouched, Python's own `{**node, **mirrored}`.
/// A missing/non-dict node along the way is treated as an empty dict,
/// same as [`crate::out::render_state`]'s own tolerant reads --
/// `node_path` always names a real, already-created node in practice
/// (the use effect's own `store.fire_effect_start` already ran before
/// any child write could happen), so this only ever matters for a test
/// fixture that skips that step.
fn overlay_at_path(root: &Value, segments: &[&str], mirrored: &Dict) -> Value {
    let mut dict = root.as_dict().cloned().unwrap_or_default();
    match segments {
        [] => {
            for (k, v) in mirrored {
                dict.insert(k.clone(), v.clone());
            }
        }
        [first, rest @ ..] => {
            let key = Value::Str(first.to_string());
            let existing = dict.get(&key).cloned().unwrap_or(Value::Dict(Dict::new()));
            dict.insert(key, overlay_at_path(&existing, rest, mirrored));
        }
    }
    Value::Dict(dict)
}

/// Issue #465's own overlay: *root* with *node_path*'s own existing
/// node (a tree `dynamic`/loop's own container, still holding whatever
/// skeleton `value`/`meta` it wrote before dispatching) overlaid by
/// every branch in *branches*, in index order -- `core/store/
/// store.py::Store.parallel_branches`'s own publisher, `node =
/// dict(self.state); for snapshot in latest: if snapshot is not None:
/// node.update(snapshot)`. Each branch's own current content is read
/// straight off its live [`NodeRef`] via [`Store::saved`] -- lazily,
/// right here, never pushed on every write (this function is only
/// ever called from [`Grafts::apply`], itself only
/// called from [`LiveStateMirror::flush_if_due`], the one place that
/// enforces the whole mirror's own coalescing). A branch that hasn't
/// written anything yet resolves to an empty dict, contributing
/// nothing -- the same as cof's own `latest[index] is None` check
/// skipping it, since merging an empty dict is a no-op either way.
/// A branch index earlier in *branches* whose keys a later branch
/// also wrote loses that key, exactly as cof's own ascending-index
/// `node.update` loop does.
///
/// A branch that *has* started but not yet finished its own first
/// effect is a known, deliberate difference from cof, not a match for
/// it (PR #549; `electricity/DESIGN.md` §13, Q11):
/// every electricity effect type writes an in-progress `meta` node
/// (`created_at` set, `completed_at` still `None`) the moment it
/// starts, the same as a plain chain effect already does, so that
/// branch's own [`Store::saved`] is non-empty and shows through this
/// overlay well before it finishes. cof's own publisher only
/// republishes a branch once that branch's own `Store.on_write` has
/// fired at least once -- which, for a `tool` effect specifically,
/// only happens once it completes (`core/tool.py` writes no
/// in-progress state of its own at attempt start the way a `prompt`
/// effect's `waiting_for` does) -- so a `tool`/`shell` branch that has
/// started but not finished stays invisible in cof's own mid-run
/// `--live-state`, visible in electricity's. Matching cof's staler
/// view here would mean taking a branch snapshot on every write
/// instead of lazily at publish time, which issue #465 forbids for
/// performance reasons -- so this divergence is kept, not
/// hidden.
fn tree_overlay_snapshot(
    root: &Value,
    node_path: &str,
    store: &Store,
    branches: &[NodeRef],
) -> Value {
    let mut merged = Dict::new();
    for branch in branches {
        if let Some(d) = store.saved(branch).as_dict() {
            for (k, v) in d.iter() {
                merged.insert(k.clone(), v.clone());
            }
        }
    }
    if merged.is_empty() {
        return root.clone();
    }
    let segments: Vec<&str> = node_path.split('.').collect();
    overlay_at_path(root, &segments, &merged)
}

/// One [`Grafts::grafts`] entry: either a `use` child's own
/// still-live root [`NodeRef`], read lazily
/// ([`Grafts::register_child_graft`]), or a tree's own
/// still-live branch `NodeRef`s, read lazily
/// ([`Grafts::register_tree_branches`]) -- see each
/// variant's own constructor for which. Both variants are read the
/// same way, at the same point ([`Grafts::apply`]):
/// issue #662 brought a `use` child's own overlay in line with a
/// tree's, which never pushed a snapshot up front to begin with.
enum GraftEntry {
    Child(NodeRef),
    Tree(Vec<NodeRef>),
}

/// The parts of a run that write into nodes of their own while they run, by where each
/// of them comes to be: whoever saves the state in the middle of a run lays them over it.
#[derive(Default)]
pub struct Grafts {
    /// Every currently in-flight overlay -- a `use` child's own live
    /// root ([`Self::register_child_graft`]/[`Self::clear_graft`],
    /// issue #448 item U6, read lazily since issue #662) or a tree's
    /// own still-live branches
    /// ([`Self::register_tree_branches`]/[`Self::clear_tree_branches`],
    /// issue #465) -- keyed by the overlaid node's own absolute dotted
    /// path. A `BTreeMap`, not a `HashMap`, so [`Self::apply`]
    /// walks shallower paths before any deeper one nested under them (a
    /// dotted path that is a strict prefix of another always sorts
    /// first), composing a nested `use`/tree correctly on top of its
    /// own parent's, in whichever order the two kinds actually nest.
    ///
    /// Each path maps to a `Vec`, not a single entry -- more than one
    /// overlay can legitimately share the exact same path (PR #549):
    /// a `use` child whose own document has a
    /// top-level `flow: tree` registers that tree's branches at the
    /// same path the child's own graft already uses (the child frame
    /// maps the child root to the `use` node's own path, and an
    /// unnamed/transparent root tree appends no name segment of its
    /// own); an unnamed tree loop that is a direct branch of another
    /// tree registers at the same path as that outer tree's own
    /// container (an unnamed loop appends no name segment either,
    /// `exec::loop_::run_each_tree`'s own `dispatch_path` comment); and
    /// two concurrent sibling unnamed tree loops, or two concurrent
    /// `use` children, can collide the same way with each other
    /// (issue #662: an unnamed `flow: tree` loop's own body gives every
    /// concurrent instance the same path). [`Self::register_child_graft`]
    /// always pushes a new `GraftEntry::Child` entry, never replacing
    /// one already there, exactly like [`Self::register_tree_branches`];
    /// [`Self::clear_graft`] removes only the one entry whose root is
    /// *this* child's own (matched by `Rc::ptr_eq`, the same way
    /// [`Self::clear_tree_branches`] matches its own tree's branches) --
    /// so a sibling `use` child, or a tree overlay, at the same path is
    /// untouched by this child's own clear.
    grafts: RefCell<BTreeMap<String, Vec<GraftEntry>>>,
}

impl Grafts {
    /// [`electricity_vm::RunObserver::register_child_graft`]'s own
    /// implementation: records *child_root* as a *new* live overlay at
    /// *node_path*, read lazily -- straight off the still-running
    /// child's own tree, through [`Self::apply`] -- every time
    /// this mirror actually publishes, the same lazy-pull pattern
    /// [`Self::register_tree_branches`] already used for a tree's own
    /// branches (issue #662: a `use` child's own overlay used to be a
    /// snapshot pushed, throttled, on every child write instead).
    /// Called once, when the child's own execution starts, before it
    /// could have written anything yet -- so, like
    /// [`Self::register_tree_branches`], this never marks a write
    /// pending on its own; the child's own first write does that
    /// through the ordinary [`LiveStateMirror::mark_pending`] path. Always pushed,
    /// never replacing an existing entry there (this struct's own
    /// `grafts` field doc comment): two concurrent `use` children can
    /// share a path (an unnamed `flow: tree` loop's own body), and each
    /// gets its own entry, undone independently by [`Self::clear_graft`].
    pub fn register_child_graft(&self, node_path: &EffectPath, child_root: &NodeRef) {
        self.grafts
            .borrow_mut()
            .entry(node_path.to_string())
            .or_default()
            .push(GraftEntry::Child(child_root.clone()));
    }

    /// [`electricity_vm::RunObserver::clear_graft`]'s own
    /// implementation: *node_path* no longer needs *child_root*'s own
    /// `GraftEntry::Child` overlay (that child finished) -- a no-op if
    /// nothing matching was registered there (or it was already
    /// cleared). Matches by `Rc::ptr_eq` (this struct's own `grafts`
    /// field doc comment), not by *node_path* alone: a sibling `use`
    /// child sharing the same path, or a `GraftEntry::Tree` entry
    /// there (#549 -- a tree nested directly at a
    /// `use` child's own root path must keep overlaying after this
    /// child's own graft is gone), is untouched.
    pub fn clear_graft(&self, node_path: &EffectPath, child_root: &NodeRef) {
        let path = node_path.to_string();
        let mut grafts = self.grafts.borrow_mut();
        if let Some(entries) = grafts.get_mut(&path) {
            if let Some(pos) = entries.iter().position(
                |entry| matches!(entry, GraftEntry::Child(root) if Rc::ptr_eq(root, child_root)),
            ) {
                entries.remove(pos);
            }
            if entries.is_empty() {
                grafts.remove(&path);
            }
        }
    }

    /// [`electricity_vm::RunObserver::register_tree_branches`]'s own
    /// implementation: records *branches* (cloned `Rc`s, cheap) as a
    /// *new* tree overlay at *node_path*, always pushed, never
    /// replacing an existing entry there (PR #549:
    /// two sibling trees, or a child graft and a tree, can share a
    /// path). Like [`Self::register_child_graft`] this never marks a
    /// write pending on its own -- it runs once, before any branch has
    /// written anything at all, so there would be nothing new to
    /// publish yet; every branch's own first effect write already
    /// calls [`LiveStateMirror::mark_pending`] through the ordinary
    /// [`electricity_vm::RunObserver::write`] hook.
    pub fn register_tree_branches(&self, node_path: &EffectPath, branches: &[NodeRef]) {
        self.grafts
            .borrow_mut()
            .entry(node_path.to_string())
            .or_default()
            .push(GraftEntry::Tree(branches.to_vec()));
    }

    /// [`electricity_vm::RunObserver::clear_tree_branches`]'s own
    /// implementation: *node_path*'s own tree (identified by
    /// *branches*, this exact tree's own `NodeRef`s, not merely its
    /// path) has merged -- a no-op if nothing matching was registered
    /// there (or it was already cleared). Matches by `Rc::ptr_eq` on
    /// the first branch (#549): *branches* is
    /// never empty in practice (both callers guard the zero-branch
    /// case before ever registering), and two distinct trees never
    /// share the same `NodeRef` allocation, so this removes exactly
    /// the one entry this call's own tree pushed, leaving a sibling or
    /// nested tree -- or a `use` child's own graft -- at the same path
    /// untouched.
    pub fn clear_tree_branches(&self, node_path: &EffectPath, branches: &[NodeRef]) {
        let Some(first) = branches.first() else {
            return;
        };
        let path = node_path.to_string();
        let mut grafts = self.grafts.borrow_mut();
        if let Some(entries) = grafts.get_mut(&path) {
            if let Some(pos) = entries.iter().position(|entry| {
                matches!(entry, GraftEntry::Tree(b) if b.first().is_some_and(|b0| Rc::ptr_eq(b0, first)))
            }) {
                entries.remove(pos);
            }
            if entries.is_empty() {
                grafts.remove(&path);
            }
        }
    }

    /// *snapshot* with every currently active overlay applied,
    /// shallowest path first ([`BTreeMap`]'s own sorted iteration order
    /// over a dotted path -- this struct's own `grafts` field doc
    /// comment), and within a path, in the order each entry was first
    /// registered (the `Vec`'s own order -- same field doc comment).
    /// *store* resolves both a [`GraftEntry::Tree`] entry's own branch
    /// `NodeRef`s and a [`GraftEntry::Child`] entry's own still-running
    /// child root lazily, right here -- the only place either is ever
    /// read (issue #662: a `use` child's own root used to arrive as an
    /// already-rendered snapshot, taken -- throttled -- inside the
    /// VM's own child observer; now it is pulled fresh here instead,
    /// the same lazy pattern the tree overlay always used).
    /// `Store::saved` reads only the `NodeRef` it is given, never
    /// anything of *store*'s own, so resolving a child's root this way
    /// through the run's own *store* -- not the child's own, separate
    /// `Store`, which this function never even sees -- is exactly as
    /// correct as resolving it through any other `Store` value would
    /// be. Of the mirror, only [`LiveStateMirror::flush_if_due`] calls this:
    /// [`LiveStateMirror::write_initial`] runs before anything could have
    /// grafted, and [`LiveStateMirror::close`] writes the final, already-really-
    /// merged state, where no overlay should ever still apply.
    pub fn apply(&self, store: &Store, snapshot: Value) -> Value {
        self.grafts
            .borrow()
            .iter()
            .fold(snapshot, |acc, (path, entries)| {
                entries.iter().fold(acc, |acc, entry| match entry {
                    GraftEntry::Child(child_root) => {
                        grafted_snapshot(&acc, path, &store.saved(child_root))
                    }
                    GraftEntry::Tree(branches) => {
                        tree_overlay_snapshot(&acc, path, store, branches)
                    }
                })
            })
    }
}

/// The `--live-state` writer -- see this module's own doc comment.
pub struct LiveStateMirror {
    path: PathBuf,
    interval: Duration,
    next_due: Cell<Option<Instant>>,
    /// Set by [`Self::mark_pending`] (the observer hook); cleared by
    /// [`Self::flush_if_due`] once it actually writes. `close` ignores
    /// this entirely -- its own write is unconditional.
    pending: Cell<bool>,
    had_failure: Cell<bool>,
    /// What runs apart from the run's own state just now.
    pub grafts: Rc<Grafts>,
}

impl LiveStateMirror {
    pub fn new(path: PathBuf) -> Self {
        LiveStateMirror::with_interval(path, LIVE_STATE_INTERVAL)
    }

    fn with_interval(path: PathBuf, interval: Duration) -> Self {
        LiveStateMirror {
            path,
            interval,
            next_due: Cell::new(None),
            pending: Cell::new(false),
            had_failure: Cell::new(false),
            grafts: Rc::default(),
        }
    }

    /// The run's very first write: synchronous and fatal on error
    /// (issue #431's run-wiring step 16) -- an unwritable path fails
    /// the run up front, before any effect, rather than silently never
    /// mirroring anything. A state [`render_state`] still can't
    /// serialize even with its own `default=str` fallback (issue #512)
    /// is skipped silently here, exactly like `cli/live_state.py::
    /// LiveStateMirror.__call__`'s own first write (`_encode` returning
    /// `None`): the mirror is for watchers, and this is reached before
    /// any effect has run, so a document that will never actually make
    /// it into state can't yet be blamed.
    pub fn write_initial(&self, state: &Value) -> io::Result<()> {
        if let Ok(payload) = render_state(state, false) {
            write_atomic(&self.path, &payload, REPLACE_WAIT)?;
        }
        self.next_due.set(Some(Instant::now() + self.interval));
        Ok(())
    }

    /// Records that the store has changed since the last write --
    /// [`crate::run::RunObserver::write`]'s own hook, called
    /// synchronously from inside whatever just wrote to the store.
    /// Never touches the store or the filesystem itself (this module's
    /// own doc comment).
    pub fn mark_pending(&self) {
        self.pending.set(true);
    }

    /// Writes the current state if, and only if, both a change is
    /// pending ([`Self::mark_pending`] was called at least once since
    /// the last write) and at least [`Self::interval`] has passed since
    /// that one ended -- *snapshot* (`Store::saved`) is computed lazily, only
    /// when a write is actually about to happen, so a caller that
    /// polls this far more often than the interval itself (as
    /// `run_orchestration`'s own select loop does, to stay responsive)
    /// never pays for a snapshot it then discards. A failure here is
    /// recorded (see [`Self::close`]), never propagated: the mirror is
    /// for watchers, not the run's own result.
    ///
    /// A file that couldn't be replaced once isn't waited for again until
    /// [`Self::close`]: a program that keeps it open would hold up the run at
    /// every write.
    pub fn flush_if_due(&self, store: &Store, snapshot: impl FnOnce() -> Value) {
        if !self.pending.get() {
            return;
        }
        let due = self.next_due.get().is_none_or(|due| Instant::now() >= due);
        if !due {
            return;
        }
        self.pending.set(false);
        let state = self.grafts.apply(store, snapshot());
        // A state `render_state` still can't serialize even with its own
        // `default=str` fallback (issue #512) is skipped, same as
        // `cli/live_state.py::_encode` returning `None` -- not counted as
        // a failure; only an actual write failure below is.
        if let Ok(payload) = render_state(&state, false) {
            let wait = match self.had_failure.get() {
                true => Duration::ZERO,
                false => MID_RUN_WAIT,
            };
            if let Err(err) = write_atomic(&self.path, &payload, wait) {
                self.had_failure.set(true);
                // `cli/live_state.py::LiveStateMirror._write`'s own
                // `logger.warning("Could not write --live-state %s: %s",
                // self._path, exc)`, once per failed write (issue #442) --
                // the OS-specific suffix is Rust's own `io::Error::Display`,
                // not byte-for-byte Python's `OSError.__str__` (same
                // long-standing divergence as `electricity-compiler`'s own
                // prompt-file read errors).
                log::warn!(
                    "Could not write --live-state {}: {err}",
                    self.path.display()
                );
            }
        }
        // From here on, and not from where it began: a slow disk gets its pause,
        // too, and the run, which waits for each write, gets on.
        self.next_due.set(Some(Instant::now() + self.interval));
    }

    /// The final write (issue #431's run-wiring step 19): unconditional
    /// regardless of timing or the pending flag, so `--live-state` ends
    /// equal to `--out`. Returns whether any write over this mirror's
    /// whole lifetime -- mid-run or this one -- failed, so the caller
    /// can fold that into one warning on the run's result.
    pub fn close(&self, state: &Value) -> bool {
        if let Ok(payload) = render_state(state, false) {
            if let Err(err) = write_atomic(&self.path, &payload, REPLACE_WAIT) {
                self.had_failure.set(true);
                log::warn!(
                    "Could not write --live-state {}: {err}",
                    self.path.display()
                );
            }
        }
        self.had_failure.get()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use electricity_value::Dict;

    fn temp_path(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "electricity-live-state-test-{}-{name}",
            std::process::id()
        ))
    }

    #[test]
    fn a_grafted_child_write_mirrors_under_the_parent_use_node() {
        // Issue #448, item U6: a parent
        // store with a `use` node mid-flight (`value: null`, an
        // ordinary `meta`) -- the child's own current snapshot, once
        // grafted, must mirror its own effects under that node without
        // disturbing the node's own `value`/`meta`.
        let path = temp_path("grafted");
        let mirror = LiveStateMirror::with_interval(path.clone(), Duration::from_millis(1));

        let mut use_meta = Dict::new();
        use_meta.insert(Value::Str("error".to_string()), Value::None);
        let mut use_node = Dict::new();
        use_node.insert(Value::Str("value".to_string()), Value::None);
        use_node.insert(Value::Str("meta".to_string()), Value::Dict(use_meta));
        let mut prime = Dict::new();
        prime.insert(
            Value::Str("fetch".to_string()),
            Value::Dict(use_node.clone()),
        );
        let mut root = Dict::new();
        root.insert(Value::Str("prime".to_string()), Value::Dict(prime));
        let root = Value::Dict(root);

        mirror.write_initial(&root).unwrap();
        std::thread::sleep(Duration::from_millis(5));

        // The child's own live store: an `inner` tool effect already
        // ran inside it; the child's own top-level `value`/`meta` are
        // never mirrored (the parent's `use` node's own decide those,
        // once it actually merges for real). Registered once, the
        // same way `run_isolated_inner` registers the real child's
        // root before any effect inside it runs -- the mirror reads
        // this live store's own current content lazily, at flush
        // time, never a snapshot pushed up front.
        let child_store = Store::new();
        let child_prime = child_store
            .ensure_dict(&child_store.root, Value::Str("prime".to_string()))
            .unwrap();
        child_store.set_leaf(&child_prime, Value::Str("value".to_string()), Value::None);
        child_store.set_leaf(
            &child_prime,
            Value::Str("meta".to_string()),
            Value::Dict(Dict::new()),
        );
        let inner_node = child_store
            .ensure_dict(&child_prime, Value::Str("inner".to_string()))
            .unwrap();
        child_store.set_leaf(
            &inner_node,
            Value::Str("value".to_string()),
            Value::from("hi"),
        );
        child_store.set_leaf(
            &inner_node,
            Value::Str("meta".to_string()),
            Value::Dict(Dict::new()),
        );

        let node_path = EffectPath::root().push_name("fetch");
        mirror
            .grafts
            .register_child_graft(&node_path, &child_store.root);
        mirror.mark_pending();
        let store = Store::new();
        mirror.flush_if_due(&store, || root.clone());

        // The expected published state: the use node's own `value`/
        // `meta` untouched, with `inner` mirrored in alongside them.
        let mut inner = Dict::new();
        inner.insert(Value::Str("value".to_string()), Value::from("hi"));
        inner.insert(Value::Str("meta".to_string()), Value::Dict(Dict::new()));
        let mut expected_fetch = use_node;
        expected_fetch.insert(Value::Str("inner".to_string()), Value::Dict(inner));
        let mut expected_prime = Dict::new();
        expected_prime.insert(Value::Str("fetch".to_string()), Value::Dict(expected_fetch));
        let mut expected_root = Dict::new();
        expected_root.insert(Value::Str("prime".to_string()), Value::Dict(expected_prime));

        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            render_state(&Value::Dict(expected_root), false).unwrap()
        );

        fs::remove_file(&path).unwrap();
    }

    #[test]
    fn clear_graft_removes_a_path_so_a_later_flush_no_longer_overlays_it() {
        let path = temp_path("clear-grafted");
        let mirror = LiveStateMirror::with_interval(path.clone(), Duration::from_millis(1));
        mirror.write_initial(&Value::Dict(Dict::new())).unwrap();
        std::thread::sleep(Duration::from_millis(5));

        let child_store = Store::new();
        let child_prime = child_store
            .ensure_dict(&child_store.root, Value::Str("prime".to_string()))
            .unwrap();
        child_store.set_leaf(&child_prime, Value::Str("value".to_string()), Value::None);
        child_store.set_leaf(
            &child_prime,
            Value::Str("meta".to_string()),
            Value::Dict(Dict::new()),
        );
        child_store.set_leaf(
            &child_prime,
            Value::Str("inner".to_string()),
            Value::from("leftover"),
        );
        let node_path = EffectPath::root().push_name("fetch");
        mirror
            .grafts
            .register_child_graft(&node_path, &child_store.root);
        mirror.grafts.clear_graft(&node_path, &child_store.root);

        mirror.mark_pending();
        let store = Store::new();
        mirror.flush_if_due(&store, || Value::Dict(Dict::new()));
        assert_eq!(fs::read_to_string(&path).unwrap(), "{}\n");

        fs::remove_file(&path).unwrap();
    }

    /// Issue #662: two concurrent `use` children sharing the exact
    /// same path (an unnamed `flow: tree` loop's own body, its two
    /// passes both naming the same `use` effect) each get their own
    /// entry -- clearing the one that finished first must not clear
    /// the one still running, even though both were registered at the
    /// same *node_path*. The regression this guards: an earlier
    /// version matched a `clear_graft` call to its own path alone,
    /// which removed every `Child` entry there, sibling included.
    #[test]
    fn two_concurrent_use_children_at_the_same_path_clear_independently() {
        let path = temp_path("concurrent-use-children");
        let mirror = LiveStateMirror::with_interval(path.clone(), Duration::from_millis(1));
        let store = Store::new();
        let prime = store.ensure_dict(&store.root, str_key("prime")).unwrap();
        let job = store.ensure_dict(&prime, str_key("job")).unwrap();
        store.set_leaf(&job, str_key("value"), Value::None);
        store.set_leaf(&job, str_key("meta"), Value::Dict(Dict::new()));
        mirror.write_initial(&store.saved(&store.root)).unwrap();
        std::thread::sleep(Duration::from_millis(5));

        let node_path = EffectPath::root().push_name("job");

        let fast_child = Store::new();
        let fast_prime = fast_child
            .ensure_dict(&fast_child.root, str_key("prime"))
            .unwrap();
        fast_child.set_leaf(&fast_prime, str_key("value"), Value::None);
        fast_child.set_leaf(&fast_prime, str_key("meta"), Value::Dict(Dict::new()));
        fast_child.set_leaf(&fast_prime, str_key("slow"), Value::from("finished"));
        mirror
            .grafts
            .register_child_graft(&node_path, &fast_child.root);

        let slow_child = Store::new();
        let slow_prime = slow_child
            .ensure_dict(&slow_child.root, str_key("prime"))
            .unwrap();
        slow_child.set_leaf(&slow_prime, str_key("value"), Value::None);
        slow_child.set_leaf(&slow_prime, str_key("meta"), Value::Dict(Dict::new()));
        slow_child.set_leaf(&slow_prime, str_key("slow"), Value::from("running"));
        mirror
            .grafts
            .register_child_graft(&node_path, &slow_child.root);

        // The fast child finishes and clears its own graft by identity
        // -- the slow child's own entry, registered at the same path,
        // must survive.
        mirror.grafts.clear_graft(&node_path, &fast_child.root);

        mirror.mark_pending();
        mirror.flush_if_due(&store, || store.saved(&store.root));

        let get = |v: &Value, key: &str| -> Value {
            v.as_dict()
                .and_then(|d| d.get(&str_key(key)))
                .cloned()
                .unwrap_or(Value::None)
        };
        let text = fs::read_to_string(&path).unwrap();
        let parsed = electricity_json::loads(&text).unwrap();
        let job_node = get(&get(&parsed, "prime"), "job");
        assert_eq!(
            get(&job_node, "slow"),
            Value::from("running"),
            "the slow child's own overlay must survive the fast child's own clear, got {text}"
        );

        mirror.grafts.clear_graft(&node_path, &slow_child.root);
        mirror.mark_pending();
        std::thread::sleep(Duration::from_millis(5));
        mirror.flush_if_due(&store, || store.saved(&store.root));
        let text = fs::read_to_string(&path).unwrap();
        let parsed = electricity_json::loads(&text).unwrap();
        let job_node = get(&get(&parsed, "prime"), "job");
        assert_eq!(
            get(&job_node, "slow"),
            Value::None,
            "no overlay remains once both children have cleared, got {text}"
        );
        fs::remove_file(&path).unwrap();
    }

    /// Issue #662: a nested `use` composes through two live
    /// grafts the same way [`grafted_snapshot_composes_at_a_nested_path`]
    /// already proves for the pure transform -- here through the real
    /// [`Grafts::register_child_graft`]/[`Grafts::apply`] path, with each level's own, separate live
    /// child [`Store`], exactly the shape `run_isolated_inner` builds
    /// for a `use` effect nested inside another `use` child.
    #[test]
    fn a_nested_use_childs_live_root_composes_through_both_grafts() {
        let path = temp_path("nested-use");
        let mirror = LiveStateMirror::with_interval(path.clone(), Duration::from_millis(1));
        let store = Store::new();

        let prime = store.ensure_dict(&store.root, str_key("prime")).unwrap();
        let outer = store.ensure_dict(&prime, str_key("outer")).unwrap();
        store.set_leaf(&outer, str_key("value"), Value::None);
        store.set_leaf(&outer, str_key("meta"), Value::Dict(Dict::new()));
        mirror.write_initial(&store.saved(&store.root)).unwrap();
        std::thread::sleep(Duration::from_millis(5));

        let outer_path = EffectPath::root().push_name("outer");

        // The outer `use` child's own live store -- it contains a
        // nested `use` at `inner`, still just a skeleton so far.
        let outer_child_store = Store::new();
        let outer_child_prime = outer_child_store
            .ensure_dict(&outer_child_store.root, str_key("prime"))
            .unwrap();
        outer_child_store.set_leaf(&outer_child_prime, str_key("value"), Value::None);
        outer_child_store.set_leaf(
            &outer_child_prime,
            str_key("meta"),
            Value::Dict(Dict::new()),
        );
        let inner_skeleton = outer_child_store
            .ensure_dict(&outer_child_prime, str_key("inner"))
            .unwrap();
        outer_child_store.set_leaf(&inner_skeleton, str_key("value"), Value::None);
        outer_child_store.set_leaf(&inner_skeleton, str_key("meta"), Value::Dict(Dict::new()));
        mirror
            .grafts
            .register_child_graft(&outer_path, &outer_child_store.root);

        // The inner `use` child -- its own, separate live store,
        // registered at `prime.outer.inner`, the same way a nested
        // `use`'s own `run_isolated_inner` registers it on the *outer*
        // `ChildObserver`, which forwards it unchanged up to the
        // mirror (`exec::use_::ChildObserver::register_child_graft`).
        let inner_path = outer_path.clone().push_name("inner");
        let inner_child_store = Store::new();
        let inner_child_prime = inner_child_store
            .ensure_dict(&inner_child_store.root, str_key("prime"))
            .unwrap();
        inner_child_store.set_leaf(&inner_child_prime, str_key("value"), Value::None);
        inner_child_store.set_leaf(
            &inner_child_prime,
            str_key("meta"),
            Value::Dict(Dict::new()),
        );
        inner_child_store.set_leaf(&inner_child_prime, str_key("deep"), Value::from("found"));
        mirror
            .grafts
            .register_child_graft(&inner_path, &inner_child_store.root);

        mirror.mark_pending();
        mirror.flush_if_due(&store, || store.saved(&store.root));

        let text = fs::read_to_string(&path).unwrap();
        let parsed = electricity_json::loads(&text).unwrap();
        let get = |v: &Value, key: &str| -> Value {
            v.as_dict()
                .and_then(|d| d.get(&str_key(key)))
                .cloned()
                .unwrap_or(Value::None)
        };
        let deep = get(&get(&get(&get(&parsed, "prime"), "outer"), "inner"), "deep");
        assert_eq!(
            deep,
            Value::from("found"),
            "the inner use child's own graft must compose on top of the outer's, got {text}"
        );
        fs::remove_file(&path).unwrap();
    }

    /// Issue #662: a child that finishes *between* two flushes --
    /// the first flush still sees the running overlay off the child's
    /// own live store; once the child's real output merges into the
    /// parent's own store and its graft is cleared (the exact order
    /// `run_isolated_inner` always calls them in), the next flush
    /// shows that merged value directly, never a stale copy of the
    /// overlay the clear just removed.
    #[test]
    fn a_child_that_finishes_between_two_flushes_then_shows_the_merged_value() {
        let path = temp_path("child-finishes-between-flushes");
        let mirror = LiveStateMirror::with_interval(path.clone(), Duration::from_millis(1));
        let store = Store::new();

        let prime = store.ensure_dict(&store.root, str_key("prime")).unwrap();
        let step = store.ensure_dict(&prime, str_key("step")).unwrap();
        store.set_leaf(&step, str_key("value"), Value::None);
        store.set_leaf(&step, str_key("meta"), Value::Dict(Dict::new()));
        mirror.write_initial(&store.saved(&store.root)).unwrap();
        std::thread::sleep(Duration::from_millis(5));

        let node_path = EffectPath::root().push_name("step");

        let child_store = Store::new();
        let child_prime = child_store
            .ensure_dict(&child_store.root, str_key("prime"))
            .unwrap();
        child_store.set_leaf(&child_prime, str_key("value"), Value::None);
        child_store.set_leaf(&child_prime, str_key("meta"), Value::Dict(Dict::new()));
        child_store.set_leaf(&child_prime, str_key("inner"), Value::from("running"));
        mirror
            .grafts
            .register_child_graft(&node_path, &child_store.root);

        mirror.mark_pending();
        mirror.flush_if_due(&store, || store.saved(&store.root));

        let get = |v: &Value, key: &str| -> Value {
            v.as_dict()
                .and_then(|d| d.get(&str_key(key)))
                .cloned()
                .unwrap_or(Value::None)
        };
        let text = fs::read_to_string(&path).unwrap();
        let parsed = electricity_json::loads(&text).unwrap();
        assert_eq!(
            get(&get(&get(&parsed, "prime"), "step"), "inner"),
            Value::from("running"),
            "the first flush must show the child's own overlay while it's still registered, \
             got {text}"
        );

        // The child finishes between this flush and the next: its
        // real output merges into the parent's own store (the way
        // `execute_use`'s own merge write does, mirrored here
        // directly), and its graft is cleared.
        store.set_leaf(&step, str_key("inner"), Value::from("merged for real"));
        mirror.grafts.clear_graft(&node_path, &child_store.root);

        mirror.mark_pending();
        std::thread::sleep(Duration::from_millis(5));
        mirror.flush_if_due(&store, || store.saved(&store.root));

        let text = fs::read_to_string(&path).unwrap();
        let parsed = electricity_json::loads(&text).unwrap();
        assert_eq!(
            get(&get(&get(&parsed, "prime"), "step"), "inner"),
            Value::from("merged for real"),
            "the second flush must show the child's own real, merged value, not the cleared \
             overlay, got {text}"
        );
        fs::remove_file(&path).unwrap();
    }

    #[test]
    fn grafted_snapshot_returns_root_unchanged_for_a_non_dict_or_empty_child() {
        let root = Value::Dict(Dict::new());
        assert_eq!(grafted_snapshot(&root, "prime.fetch", &Value::None), root);

        let mut only_value_and_meta = Dict::new();
        only_value_and_meta.insert(Value::Str("value".to_string()), Value::from("x"));
        only_value_and_meta.insert(Value::Str("meta".to_string()), Value::Dict(Dict::new()));
        let mut child = Dict::new();
        child.insert(
            Value::Str("prime".to_string()),
            Value::Dict(only_value_and_meta),
        );
        assert_eq!(
            grafted_snapshot(&root, "prime.fetch", &Value::Dict(child)),
            root,
            "value/meta alone leave nothing to mirror"
        );
    }

    #[test]
    fn grafted_snapshot_has_the_records_of_a_child_whose_steps_are_all_in_branches() {
        let text = r#"{"prime": {"meta": {"unnamed": {"0": {"type": "if"}}, "flow": "tree"}}}"#;
        let child = electricity_json::loads(text).unwrap();
        let root = electricity_json::loads(r#"{"fetch": {"meta": {"error": null}}}"#).unwrap();
        let expected = r#"{"fetch": {"meta": {"error": null, "unnamed": {"0": {"type": "if"}}}}}"#;
        assert_eq!(
            grafted_snapshot(&root, "fetch", &child),
            electricity_json::loads(expected).unwrap()
        );
    }

    #[test]
    fn grafted_snapshot_composes_at_a_nested_path() {
        // A nested `use` (`prime.outer.inner_use`) grafts correctly
        // onto its own already-grafted parent -- `Grafts::apply`'
        // shallowest-first application, exercised here directly
        // against `grafted_snapshot` rather than through the mirror.
        let root = Value::Dict(Dict::new());
        let mut grandchild_prime = Dict::new();
        grandchild_prime.insert(Value::Str("deep".to_string()), Value::from("found"));
        let mut grandchild = Dict::new();
        grandchild.insert(
            Value::Str("prime".to_string()),
            Value::Dict(grandchild_prime),
        );

        let grafted = grafted_snapshot(&root, "prime.outer.inner_use", &Value::Dict(grandchild));
        let get = |v: &Value, key: &str| -> Value {
            v.as_dict()
                .and_then(|d| d.get(&Value::Str(key.to_string())))
                .cloned()
                .unwrap_or(Value::None)
        };
        let deep = get(
            &get(&get(&get(&grafted, "prime"), "outer"), "inner_use"),
            "deep",
        );
        assert_eq!(deep, Value::from("found"));
    }

    #[test]
    fn the_first_write_is_synchronous() {
        let path = temp_path("first");
        let mirror = LiveStateMirror::new(path.clone());
        mirror.write_initial(&Value::Dict(Dict::new())).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "{}\n");
        fs::remove_file(&path).unwrap();
    }

    #[test]
    fn flush_if_due_does_nothing_with_no_pending_change() {
        let path = temp_path("no-pending");
        let mirror = LiveStateMirror::with_interval(path.clone(), Duration::from_millis(1));
        mirror.write_initial(&Value::Dict(Dict::new())).unwrap();
        std::thread::sleep(Duration::from_millis(5));
        // Due, but nothing marked pending -- the closure below must
        // never even be called.
        let store = Store::new();
        mirror.flush_if_due(&store, || panic!("snapshot taken with nothing pending"));
        assert_eq!(fs::read_to_string(&path).unwrap(), "{}\n");
        fs::remove_file(&path).unwrap();
    }

    #[test]
    fn a_pending_change_before_the_interval_is_skipped() {
        let path = temp_path("coalesced");
        let mirror = LiveStateMirror::with_interval(path.clone(), Duration::from_secs(60));
        mirror.write_initial(&Value::Dict(Dict::new())).unwrap();
        mirror.mark_pending();
        let mut dict = Dict::new();
        dict.insert(Value::Str("x".to_string()), Value::from(1i64));
        let store = Store::new();
        mirror.flush_if_due(&store, || Value::Dict(dict));
        // Still the initial (empty) snapshot: the pending write landed
        // well inside the interval and was skipped.
        assert_eq!(fs::read_to_string(&path).unwrap(), "{}\n");
        fs::remove_file(&path).unwrap();
    }

    #[test]
    fn the_pause_begins_when_a_write_has_ended() {
        let path = temp_path("pause");
        let interval = Duration::from_secs(60);
        let mirror = LiveStateMirror::with_interval(path.clone(), interval);
        mirror.mark_pending();
        let mut writing_since = None;
        mirror.flush_if_due(&Store::new(), || {
            std::thread::sleep(Duration::from_millis(20));
            writing_since = Some(Instant::now());
            Value::Dict(Dict::new())
        });
        assert!(mirror.next_due.get().unwrap() >= writing_since.unwrap() + interval);
        fs::remove_file(&path).unwrap();
    }

    #[test]
    fn a_pending_change_after_the_interval_lands() {
        let path = temp_path("due");
        let mirror = LiveStateMirror::with_interval(path.clone(), Duration::from_millis(1));
        mirror.write_initial(&Value::Dict(Dict::new())).unwrap();
        std::thread::sleep(Duration::from_millis(5));
        mirror.mark_pending();
        let mut dict = Dict::new();
        dict.insert(Value::Str("x".to_string()), Value::from(1i64));
        let store = Store::new();
        mirror.flush_if_due(&store, || Value::Dict(dict));
        assert_eq!(fs::read_to_string(&path).unwrap(), "{\"x\": 1}\n");
        fs::remove_file(&path).unwrap();
    }

    #[test]
    fn a_second_pending_change_before_the_next_interval_still_lands_once() {
        let path = temp_path("re-pending");
        let mirror = LiveStateMirror::with_interval(path.clone(), Duration::from_millis(1));
        mirror.write_initial(&Value::Dict(Dict::new())).unwrap();
        std::thread::sleep(Duration::from_millis(5));
        mirror.mark_pending();
        let mut first = Dict::new();
        first.insert(Value::Str("x".to_string()), Value::from(1i64));
        let store = Store::new();
        mirror.flush_if_due(&store, || Value::Dict(first));
        assert_eq!(fs::read_to_string(&path).unwrap(), "{\"x\": 1}\n");
        // Nothing pending right after a flush -- a poll landing before
        // the next change is marked must be a no-op, proving the flag
        // (not just the timer) gates every write.
        mirror.flush_if_due(&store, || panic!("snapshot taken with nothing pending"));
        assert_eq!(fs::read_to_string(&path).unwrap(), "{\"x\": 1}\n");
        fs::remove_file(&path).unwrap();
    }

    #[test]
    fn close_always_writes_the_final_state_regardless_of_timing_or_pending() {
        let path = temp_path("close");
        let mirror = LiveStateMirror::with_interval(path.clone(), Duration::from_secs(60));
        mirror.write_initial(&Value::Dict(Dict::new())).unwrap();
        let mut dict = Dict::new();
        dict.insert(Value::Str("done".to_string()), Value::Bool(true));
        let had_failure = mirror.close(&Value::Dict(dict));
        assert!(!had_failure);
        assert_eq!(fs::read_to_string(&path).unwrap(), "{\"done\": true}\n");
        fs::remove_file(&path).unwrap();
    }

    /// Elsewhere, a file can be replaced whoever has it open.
    #[cfg(windows)]
    #[test]
    fn a_file_that_a_program_keeps_open_does_not_hold_up_the_run() {
        use std::os::windows::fs::OpenOptionsExt as _;
        let path = temp_path("kept-open");
        let mirror = LiveStateMirror::with_interval(path.clone(), Duration::ZERO);
        mirror.write_initial(&Value::Dict(Dict::new())).unwrap();
        // It lets others read and write the file, but not replace it.
        let mut options = fs::OpenOptions::new();
        let kept_open = options.read(true).share_mode(1 | 2).open(&path).unwrap();
        let store = Store::new();
        let started = Instant::now();
        for _ in 0..5 {
            mirror.mark_pending();
            mirror.flush_if_due(&store, || Value::Dict(Dict::new()));
        }
        let took = started.elapsed();
        // Five short waits are a second in all, and five whole ones would be `5 * REPLACE_WAIT`.
        assert!(took < 3 * REPLACE_WAIT, "{took:?}");
        drop(kept_open);
        let mut dict = Dict::new();
        dict.insert(Value::Str("done".to_string()), Value::Bool(true));
        assert!(mirror.close(&Value::Dict(dict)), "no write failed");
        assert_eq!(fs::read_to_string(&path).unwrap(), "{\"done\": true}\n");
        fs::remove_file(&path).unwrap();
    }

    // PR #441. (On Windows a file has no mode.)
    #[cfg(unix)]
    #[test]
    fn the_final_file_is_mode_0600() {
        use std::os::unix::fs::PermissionsExt as _;
        let path = temp_path("mode");
        let mirror = LiveStateMirror::new(path.clone());
        mirror.write_initial(&Value::Dict(Dict::new())).unwrap();
        let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "expected 0600, got {mode:o}");
        fs::remove_file(&path).unwrap();
    }

    #[test]
    fn a_symlink_planted_at_the_predictable_temp_name_is_never_followed() {
        // Reproduces the attack directly: predict `create_temp_file`'s
        // very first candidate name for this `path`/pid and plant a
        // symlink there ahead of time, pointed at a file this test
        // owns outside the live-state directory entirely. If
        // `write_atomic` ever followed it (the pre-fix `fs::write`
        // behaviour), the target's contents would become the state
        // payload; with `O_EXCL` the create fails instead and a later
        // counter value is used, leaving the target untouched.
        let path = temp_path("symlink-attack");
        let parent = path.parent().unwrap();
        fs::create_dir_all(parent).unwrap();
        let file_name = path.file_name().unwrap().to_str().unwrap();
        let pid = std::process::id();
        let next_counter = TMP_COUNTER.load(Ordering::Relaxed);
        let predicted = parent.join(format!(".{file_name}.{pid}.{next_counter}.tmp"));
        let target = temp_path("symlink-attack-target");
        fs::write(&target, "attacker-controlled").unwrap();
        electricity_platform::test_support::symlink(&target, &predicted);

        let mirror = LiveStateMirror::new(path.clone());
        mirror.write_initial(&Value::Dict(Dict::new())).unwrap();

        assert_eq!(
            fs::read_to_string(&target).unwrap(),
            "attacker-controlled",
            "the planted symlink's target must never be written through"
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), "{}\n");
        // The planted symlink itself is left alone (never consumed by
        // `fs::rename`, which only ever targets the real temp file this
        // call actually created under a different name).
        assert!(predicted.symlink_metadata().is_ok());

        fs::remove_file(&predicted).unwrap();
        fs::remove_file(&target).unwrap();
        fs::remove_file(&path).unwrap();
    }

    #[test]
    fn a_write_failure_is_recorded_not_propagated() {
        // A path through a file (not a directory) can never be created
        // as a directory out from under it -- every write under it
        // fails with ENOTDIR, exercising the recorded-failure branch.
        let blocker = temp_path("blocker-file");
        fs::write(&blocker, "not a directory").unwrap();
        let path = blocker.join("state.json");
        let mirror = LiveStateMirror::with_interval(path, Duration::from_millis(1));
        std::thread::sleep(Duration::from_millis(5));
        let mut dict = Dict::new();
        dict.insert(Value::Str("x".to_string()), Value::from(1i64));
        let had_failure = mirror.close(&Value::Dict(dict));
        assert!(had_failure);
        fs::remove_file(&blocker).unwrap();
    }

    fn str_key(s: &str) -> Value {
        Value::Str(s.to_string())
    }

    /// Issue #465's own acceptance list, first bullet: a two-branch
    /// `flow: tree` dynamic, mid-run -- *both* branches have written
    /// their own finished effect by the time this flush happens, one
    /// of them (`note`) under a key both branches use, proving the
    /// issue's own "later index wins a key" rule (`core/store/
    /// store.py::Store.parallel_branches`'s own ascending-index
    /// `node.update` loop): branch 1's own `note` value survives,
    /// branch 0's own `note` value is gone, but `note`'s own key
    /// *position* in the published dict is wherever branch 0 (the
    /// first writer) put it -- `IndexMap::insert`'s own
    /// already-present-key behaviour, the same as a Python `dict`'s.
    #[test]
    fn a_two_branch_tree_overlays_both_branches_later_index_wins_a_shared_key() {
        let path = temp_path("two-branch-tree");
        let mirror = LiveStateMirror::with_interval(path.clone(), Duration::from_millis(1));
        let store = Store::new();

        let prime = store.ensure_dict(&store.root, str_key("prime")).unwrap();
        let lp = store.ensure_dict(&prime, str_key("lp")).unwrap();
        store.set_leaf(&lp, str_key("value"), Value::None);
        store.set_leaf(&lp, str_key("meta"), Value::Dict(Dict::new()));

        mirror.write_initial(&store.saved(&store.root)).unwrap();
        std::thread::sleep(Duration::from_millis(5));

        let branches = store.parallel_branches(&lp, 2).unwrap();
        let node_path = EffectPath::root().push_name("lp");
        mirror.grafts.register_tree_branches(&node_path, &branches);

        // Branch 0 ("fast") finishes first, writing its own effect
        // plus a `note` key both branches happen to use; branch 1
        // ("slow") then finishes too, writing its own effect and its
        // own, different `note` value.
        store.set_leaf(&branches[0], str_key("fast"), Value::from("fast done"));
        store.set_leaf(&branches[0], str_key("note"), Value::from("from fast"));
        store.set_leaf(&branches[1], str_key("slow"), Value::from("slow done"));
        store.set_leaf(&branches[1], str_key("note"), Value::from("from slow"));
        mirror.mark_pending();
        mirror.flush_if_due(&store, || store.saved(&store.root));

        let mut expected_lp = Dict::new();
        expected_lp.insert(str_key("value"), Value::None);
        expected_lp.insert(str_key("meta"), Value::Dict(Dict::new()));
        expected_lp.insert(str_key("fast"), Value::from("fast done"));
        expected_lp.insert(str_key("note"), Value::from("from slow"));
        expected_lp.insert(str_key("slow"), Value::from("slow done"));
        let mut expected_prime = Dict::new();
        expected_prime.insert(str_key("lp"), Value::Dict(expected_lp));
        let mut expected_root = Dict::new();
        expected_root.insert(str_key("prime"), Value::Dict(expected_prime));

        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            render_state(&Value::Dict(expected_root), false).unwrap()
        );
        fs::remove_file(&path).unwrap();
    }

    /// Second acceptance bullet: a tree *loop*'s `iter_<N>` pass
    /// containers, mid-run -- `parallel_branches`' own branch roots are
    /// each wrapped in their own `iter_<idx>` child, exactly as
    /// `exec::loop_::run_each_tree` builds a named loop's own
    /// `pass_write_node`.
    #[test]
    fn a_tree_loops_iter_n_pass_containers_overlay_mid_run() {
        let path = temp_path("tree-loop");
        let mirror = LiveStateMirror::with_interval(path.clone(), Duration::from_millis(1));
        let store = Store::new();

        let prime = store.ensure_dict(&store.root, str_key("prime")).unwrap();
        let draft = store.ensure_dict(&prime, str_key("draft")).unwrap();
        store.set_leaf(&draft, str_key("meta"), Value::Dict(Dict::new()));

        mirror.write_initial(&store.saved(&store.root)).unwrap();
        std::thread::sleep(Duration::from_millis(5));

        let branches = store.parallel_branches(&draft, 2).unwrap();
        let node_path = EffectPath::root().push_name("draft");
        mirror.grafts.register_tree_branches(&node_path, &branches);

        let iter_0 = store.ensure_dict(&branches[0], str_key("iter_0")).unwrap();
        store.set_leaf(&iter_0, str_key("step"), Value::from("pass 0 done"));
        mirror.mark_pending();
        mirror.flush_if_due(&store, || store.saved(&store.root));

        let mut expected_iter_0 = Dict::new();
        expected_iter_0.insert(str_key("step"), Value::from("pass 0 done"));
        let mut expected_draft = Dict::new();
        expected_draft.insert(str_key("meta"), Value::Dict(Dict::new()));
        expected_draft.insert(str_key("iter_0"), Value::Dict(expected_iter_0));
        let mut expected_prime = Dict::new();
        expected_prime.insert(str_key("draft"), Value::Dict(expected_draft));
        let mut expected_root = Dict::new();
        expected_root.insert(str_key("prime"), Value::Dict(expected_prime));
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            render_state(&Value::Dict(expected_root), false).unwrap()
        );
        fs::remove_file(&path).unwrap();
    }

    /// Third acceptance bullet: dropped at merge -- once
    /// `clear_tree_branches` runs (`Store::merge`'s own caller,
    /// `exec::dynamic::execute_tree`/`exec::loop_::run_each_tree`), a
    /// later flush no longer overlays anything at that path, the same
    /// as [`clear_graft_removes_a_path_so_a_later_flush_no_longer_overlays_it`].
    #[test]
    fn clear_tree_branches_removes_a_path_so_a_later_flush_no_longer_overlays_it() {
        let path = temp_path("clear-tree-branches");
        let mirror = LiveStateMirror::with_interval(path.clone(), Duration::from_millis(1));
        let store = Store::new();

        let prime = store.ensure_dict(&store.root, str_key("prime")).unwrap();
        let lp = store.ensure_dict(&prime, str_key("lp")).unwrap();
        mirror.write_initial(&store.saved(&store.root)).unwrap();
        std::thread::sleep(Duration::from_millis(5));

        let branches = store.parallel_branches(&lp, 1).unwrap();
        let node_path = EffectPath::root().push_name("lp");
        mirror.grafts.register_tree_branches(&node_path, &branches);
        store.set_leaf(&branches[0], str_key("fast"), Value::from("leftover"));
        mirror.grafts.clear_tree_branches(&node_path, &branches);

        mirror.mark_pending();
        mirror.flush_if_due(&store, || store.saved(&store.root));

        let mut expected_root = Dict::new();
        expected_root.insert(
            str_key("prime"),
            Value::Dict({
                let mut prime = Dict::new();
                prime.insert(str_key("lp"), Value::Dict(Dict::new()));
                prime
            }),
        );
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            render_state(&Value::Dict(expected_root), false).unwrap()
        );
        fs::remove_file(&path).unwrap();
    }

    /// Fourth acceptance bullet: nested trees compose -- an outer
    /// tree's own overlay at `prime.outer` and an inner tree nested in
    /// one of its own branches, registered at `prime.outer.inner`, both
    /// apply, shallowest path first, the same way a nested `use`'s own
    /// graft already composes with its parent's. Unlike an earlier
    /// version of this test (#549), the outer
    /// branch writes something of its own (`note`) *and* an `inner`
    /// skeleton (`value`/`meta`) its own nested tree then overlays onto
    /// -- so shallowest-path-first order is actually load-bearing here:
    /// applying `prime.outer.inner`'s own overlay *before*
    /// `prime.outer`'s own would have the outer overlay's own stale
    /// (pre-`leaf`) copy of the `inner` skeleton clobber the deeper
    /// overlay's `leaf` right back out.
    #[test]
    fn a_nested_tree_composes_with_its_own_parents_overlay() {
        let path = temp_path("nested-tree");
        let mirror = LiveStateMirror::with_interval(path.clone(), Duration::from_millis(1));
        let store = Store::new();

        let prime = store.ensure_dict(&store.root, str_key("prime")).unwrap();
        let outer = store.ensure_dict(&prime, str_key("outer")).unwrap();
        mirror.write_initial(&store.saved(&store.root)).unwrap();
        std::thread::sleep(Duration::from_millis(5));

        let outer_path = EffectPath::root().push_name("outer");
        let outer_branches = store.parallel_branches(&outer, 1).unwrap();
        mirror
            .grafts
            .register_tree_branches(&outer_path, &outer_branches);

        // The outer tree's one branch writes its own effect directly,
        // and also starts its own nested tree -- creating the `inner`
        // skeleton that nested tree's own branches write into, the
        // same skeleton `value`/`meta` any named container writes
        // before it dispatches.
        store.set_leaf(
            &outer_branches[0],
            str_key("note"),
            Value::from("outer wrote"),
        );
        let inner_skeleton = store
            .ensure_dict(&outer_branches[0], str_key("inner"))
            .unwrap();
        store.set_leaf(&inner_skeleton, str_key("value"), Value::None);
        store.set_leaf(&inner_skeleton, str_key("meta"), Value::Dict(Dict::new()));

        let inner_path = outer_path.clone().push_name("inner");
        let inner_branches = store.parallel_branches(&inner_skeleton, 1).unwrap();
        mirror
            .grafts
            .register_tree_branches(&inner_path, &inner_branches);
        store.set_leaf(&inner_branches[0], str_key("leaf"), Value::from("deep"));

        mirror.mark_pending();
        mirror.flush_if_due(&store, || store.saved(&store.root));

        let mut expected_inner = Dict::new();
        expected_inner.insert(str_key("value"), Value::None);
        expected_inner.insert(str_key("meta"), Value::Dict(Dict::new()));
        expected_inner.insert(str_key("leaf"), Value::from("deep"));
        let mut expected_outer = Dict::new();
        expected_outer.insert(str_key("note"), Value::from("outer wrote"));
        expected_outer.insert(str_key("inner"), Value::Dict(expected_inner));
        let mut expected_prime = Dict::new();
        expected_prime.insert(str_key("outer"), Value::Dict(expected_outer));
        let mut expected_root = Dict::new();
        expected_root.insert(str_key("prime"), Value::Dict(expected_prime));

        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            render_state(&Value::Dict(expected_root), false).unwrap()
        );
        fs::remove_file(&path).unwrap();
    }

    /// PR #549: a `use` child's own graft and a
    /// tree's own overlay can legitimately share one path (a `use`
    /// child whose document has a top-level `flow: tree`, where the
    /// child frame maps the child root to the `use` node's own path
    /// the same way an unnamed/transparent tree appends no name
    /// segment of its own). Both entries must compose rather than one
    /// replacing the other -- and a *later* write to the child's own
    /// live store must show up at the next flush with no second
    /// [`Grafts::register_child_graft`] call at all (issue
    /// #662: the overlay is read lazily off the child's own tree each
    /// time, never a snapshot pushed per write), never disturbing the
    /// tree overlay already registered there.
    #[test]
    fn a_child_graft_and_a_tree_overlay_compose_at_the_same_path() {
        let path = temp_path("child-graft-plus-tree");
        let mirror = LiveStateMirror::with_interval(path.clone(), Duration::from_millis(1));
        let store = Store::new();

        let prime = store.ensure_dict(&store.root, str_key("prime")).unwrap();
        let step = store.ensure_dict(&prime, str_key("step")).unwrap();
        store.set_leaf(&step, str_key("value"), Value::None);
        store.set_leaf(&step, str_key("meta"), Value::Dict(Dict::new()));
        mirror.write_initial(&store.saved(&store.root)).unwrap();
        std::thread::sleep(Duration::from_millis(5));

        let node_path = EffectPath::root().push_name("step");

        // The tree registers first (as it always does inside a child
        // whose own root is the tree -- `execute_tree` runs before any
        // branch could ever call `write()`).
        let branches = store.parallel_branches(&step, 1).unwrap();
        mirror.grafts.register_tree_branches(&node_path, &branches);
        store.set_leaf(&branches[0], str_key("fast"), Value::from("fast done"));

        // A child graft registers at the same path -- a live,
        // isolated child store, read lazily at flush time, never a
        // pushed snapshot. It writes something *else* than the branch
        // overlay above, under a key that overlay never touches.
        let child_store = Store::new();
        let child_prime = child_store
            .ensure_dict(&child_store.root, str_key("prime"))
            .unwrap();
        child_store.set_leaf(&child_prime, str_key("value"), Value::None);
        child_store.set_leaf(&child_prime, str_key("meta"), Value::Dict(Dict::new()));
        child_store.set_leaf(
            &child_prime,
            str_key("sibling"),
            Value::from("from child write"),
        );
        mirror
            .grafts
            .register_child_graft(&node_path, &child_store.root);

        mirror.mark_pending();
        mirror.flush_if_due(&store, || store.saved(&store.root));

        let get = |v: &Value, key: &str| -> Value {
            v.as_dict()
                .and_then(|d| d.get(&str_key(key)))
                .cloned()
                .unwrap_or(Value::None)
        };
        let text = fs::read_to_string(&path).unwrap();
        let parsed = electricity_json::loads(&text).unwrap();
        let step_node = get(&get(&parsed, "prime"), "step");
        assert_eq!(
            get(&step_node, "fast"),
            Value::from("fast done"),
            "the tree overlay must still show, got {text}"
        );
        assert_eq!(
            get(&step_node, "sibling"),
            Value::from("from child write"),
            "the child graft at the same path must also show, got {text}"
        );

        // A later write to the same live child store shows up at the
        // next flush with no second registration call -- the tree
        // overlay (registered first) must still win over it.
        child_store.set_leaf(
            &child_prime,
            str_key("sibling"),
            Value::from("second write"),
        );
        mirror.mark_pending();
        std::thread::sleep(Duration::from_millis(5));
        mirror.flush_if_due(&store, || store.saved(&store.root));

        let text = fs::read_to_string(&path).unwrap();
        let parsed = electricity_json::loads(&text).unwrap();
        let step_node = get(&get(&parsed, "prime"), "step");
        assert_eq!(
            get(&step_node, "fast"),
            Value::from("fast done"),
            "the tree overlay must survive a later child write at the same path, got {text}"
        );
        assert_eq!(
            get(&step_node, "sibling"),
            Value::from("second write"),
            "the child graft's own later write must land, got {text}"
        );
        fs::remove_file(&path).unwrap();
    }

    /// PR #549: an outer tree and an inner,
    /// unnamed tree nested one of its branches can register at the
    /// *exact same path* (an unnamed tree loop/dynamic branch appends
    /// no name segment of its own, `exec::loop_::run_each_tree`'s own
    /// `dispatch_path` comment) -- both overlays must apply, and
    /// clearing the inner one by identity must leave the outer one
    /// alone.
    #[test]
    fn an_outer_tree_and_an_inner_unnamed_tree_compose_at_the_same_path() {
        let path = temp_path("outer-plus-inner-unnamed-tree");
        let mirror = LiveStateMirror::with_interval(path.clone(), Duration::from_millis(1));
        let store = Store::new();

        let prime = store.ensure_dict(&store.root, str_key("prime")).unwrap();
        let lp = store.ensure_dict(&prime, str_key("lp")).unwrap();
        mirror.write_initial(&store.saved(&store.root)).unwrap();
        std::thread::sleep(Duration::from_millis(5));

        let node_path = EffectPath::root().push_name("lp");
        let outer_branches = store.parallel_branches(&lp, 1).unwrap();
        mirror
            .grafts
            .register_tree_branches(&node_path, &outer_branches);
        store.set_leaf(
            &outer_branches[0],
            str_key("outer_key"),
            Value::from("outer"),
        );

        // The unnamed inner tree lives directly off the outer branch's
        // own root (no name segment), so its own branches write
        // straight into *that same node* -- `dispatch_path` for an
        // unnamed loop/dynamic is the enclosing container's, which
        // here is the exact same path the outer tree already
        // registered.
        let inner_branches = store.parallel_branches(&outer_branches[0], 1).unwrap();
        mirror
            .grafts
            .register_tree_branches(&node_path, &inner_branches);
        store.set_leaf(
            &inner_branches[0],
            str_key("inner_key"),
            Value::from("inner"),
        );

        mirror.mark_pending();
        mirror.flush_if_due(&store, || store.saved(&store.root));

        let get = |v: &Value, key: &str| -> Value {
            v.as_dict()
                .and_then(|d| d.get(&str_key(key)))
                .cloned()
                .unwrap_or(Value::None)
        };
        let text = fs::read_to_string(&path).unwrap();
        let parsed = electricity_json::loads(&text).unwrap();
        let lp_node = get(&get(&parsed, "prime"), "lp");
        assert_eq!(
            get(&lp_node, "outer_key"),
            Value::from("outer"),
            "the outer tree's own overlay must survive the inner tree registering at the same \
             path, got {text}"
        );
        assert_eq!(
            get(&lp_node, "inner_key"),
            Value::from("inner"),
            "the inner tree's own overlay must show too, got {text}"
        );

        // Clearing the inner tree by identity leaves the outer one.
        mirror
            .grafts
            .clear_tree_branches(&node_path, &inner_branches);
        mirror.mark_pending();
        std::thread::sleep(Duration::from_millis(5));
        mirror.flush_if_due(&store, || store.saved(&store.root));

        let text = fs::read_to_string(&path).unwrap();
        let parsed = electricity_json::loads(&text).unwrap();
        let lp_node = get(&get(&parsed, "prime"), "lp");
        assert_eq!(
            get(&lp_node, "outer_key"),
            Value::from("outer"),
            "clearing the inner tree must never remove the outer tree's own entry, got {text}"
        );
        assert_eq!(
            get(&lp_node, "inner_key"),
            Value::None,
            "the inner tree's own content must be gone once it's cleared, got {text}"
        );
        fs::remove_file(&path).unwrap();
    }

    /// PR #549: two concurrent *sibling* unnamed
    /// tree loops (neither nested in the other) can also register at
    /// the same path, if both are direct, unnamed branches of the same
    /// enclosing tree -- a shared key between them resolves the same
    /// "later registration wins" way a shared key between two
    /// branches of one tree does, and clearing either one by identity
    /// leaves the other's overlay (and content) alone.
    #[test]
    fn two_sibling_unnamed_tree_loops_at_the_same_path_clear_independently() {
        let path = temp_path("sibling-unnamed-trees");
        let mirror = LiveStateMirror::with_interval(path.clone(), Duration::from_millis(1));
        let store = Store::new();

        let prime = store.ensure_dict(&store.root, str_key("prime")).unwrap();
        let shared = store.ensure_dict(&prime, str_key("shared")).unwrap();
        mirror.write_initial(&store.saved(&store.root)).unwrap();
        std::thread::sleep(Duration::from_millis(5));

        let node_path = EffectPath::root().push_name("shared");
        let sibling_a = store.parallel_branches(&shared, 1).unwrap();
        mirror.grafts.register_tree_branches(&node_path, &sibling_a);
        store.set_leaf(&sibling_a[0], str_key("note"), Value::from("from a"));

        let sibling_b = store.parallel_branches(&shared, 1).unwrap();
        mirror.grafts.register_tree_branches(&node_path, &sibling_b);
        store.set_leaf(&sibling_b[0], str_key("note"), Value::from("from b"));
        store.set_leaf(&sibling_b[0], str_key("b_key"), Value::from("b"));

        mirror.mark_pending();
        mirror.flush_if_due(&store, || store.saved(&store.root));

        let get = |v: &Value, key: &str| -> Value {
            v.as_dict()
                .and_then(|d| d.get(&str_key(key)))
                .cloned()
                .unwrap_or(Value::None)
        };
        let text = fs::read_to_string(&path).unwrap();
        let parsed = electricity_json::loads(&text).unwrap();
        let shared_node = get(&get(&parsed, "prime"), "shared");
        assert_eq!(
            get(&shared_node, "note"),
            Value::from("from b"),
            "sibling b registered second, so it wins the shared key, got {text}"
        );
        assert_eq!(get(&shared_node, "b_key"), Value::from("b"));

        // Clearing sibling a by identity leaves sibling b's overlay
        // (and content) untouched.
        mirror.grafts.clear_tree_branches(&node_path, &sibling_a);
        mirror.mark_pending();
        std::thread::sleep(Duration::from_millis(5));
        mirror.flush_if_due(&store, || store.saved(&store.root));

        let text = fs::read_to_string(&path).unwrap();
        let parsed = electricity_json::loads(&text).unwrap();
        let shared_node = get(&get(&parsed, "prime"), "shared");
        assert_eq!(get(&shared_node, "note"), Value::from("from b"));
        assert_eq!(get(&shared_node, "b_key"), Value::from("b"));

        // Clearing sibling b too leaves no overlay at that path at all.
        mirror.grafts.clear_tree_branches(&node_path, &sibling_b);
        mirror.mark_pending();
        std::thread::sleep(Duration::from_millis(5));
        mirror.flush_if_due(&store, || store.saved(&store.root));

        let text = fs::read_to_string(&path).unwrap();
        let parsed = electricity_json::loads(&text).unwrap();
        let shared_node = get(&get(&parsed, "prime"), "shared");
        assert_eq!(
            shared_node,
            Value::Dict(Dict::new()),
            "both siblings cleared must leave no overlay at all, got {text}"
        );
        fs::remove_file(&path).unwrap();
    }
}
