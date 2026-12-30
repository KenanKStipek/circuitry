//! Runs' own loop: finds the runs, reads each one's files, and opens the
//! chosen one (`design/tui-design.md` §2.5).

use super::*;
use oscilloscope_core::asking_runs::{
    AskingRun, Called, QuestionsFolder, add_asking, complete_found,
};
use oscilloscope_core::discovery::DiscoveredRun;
use oscilloscope_core::history::HistoryRecord;
use oscilloscope_core::registry::{self, RegistryEntry, RunEnd};
use oscilloscope_core::runs::{self, EarlierRun, NamedRun, RunBlock, RunIdentity, RunsScreen};

/// How often the runs are looked for again (§7.2).
pub const REFRESH_INTERVAL: Duration = Duration::from_secs(2);
/// How often a run going on is built again when nothing new came: its
/// times count on.
const BUILD_INTERVAL: Duration = Duration::from_secs(1);
/// How long an ended run's `state.json` is waited for.
const FINAL_STATE_WAIT: Duration = Duration::from_secs(5);
/// How many finished runs one pass of the loop reads for the first
/// time. Nothing limits how many the registry keeps, and each one's plan
/// and files are read on the thread that draws and answers keys.
const FINISHED_PER_PASS: usize = 3;

/// One run's files, as they are read while Runs is open.
pub struct RunSlot {
    pub run: DiscoveredRun,
    pub document_label: String,
    pub config_label: Option<String>,
    pub plan: WatchPlan,
    pub model: RunModel,
    live_poller: LiveStatePoller,
    events_tailer: EventsTailer,
    differ: Differ,
    pub last_state: Option<serde_json::Value>,
    history: history_io::HistoryHandle,
    transcripts: keys::RunningTranscripts,
    /// It isn't there, and goes on with an answer.
    is_paused: bool,
    /// The end its registry entry records.
    end: Option<RunEnd>,
    end_seen: Option<Instant>,
    /// It ended here, and no osi had it in the registry.
    unregistered_end: bool,
    /// Its last state is read: nothing about it changes any more.
    settled: bool,
    changed: bool,
    block: Option<RunBlock>,
}

fn history_of(run: &DiscoveredRun, history_dir: Option<PathBuf>) -> history_io::HistoryHandle {
    let run_dir = run.run_dir.as_deref().map(history_io::absolute_path);
    history_io::HistoryHandle::for_watch(
        history_dir,
        run.orchestration.as_ref().map(PathBuf::from),
        run.config.clone(),
        run_dir.map(|dir| dir.to_string_lossy().into_owned()),
    )
}

fn run_dir_of(run: &DiscoveredRun) -> PathBuf {
    run.run_dir.clone().unwrap_or_else(|| PathBuf::from("."))
}

fn live_state_of(run: &DiscoveredRun) -> PathBuf {
    let live_state = run.live_state.clone();
    live_state.unwrap_or_else(|| run_dir_of(run).join("state.live.json"))
}

fn plan_of(run: &DiscoveredRun) -> WatchPlan {
    WatchPlan::start(
        Some(WatchPlanSource {
            plan_arg: None,
            discovered_document: run.orchestration.as_ref().map(PathBuf::from),
            config: run.config.as_ref().map(PathBuf::from),
            set: Vec::new(),
            run_dir: run_dir_of(run),
            working_dir: None,
        }),
        &live_state_of(run),
        &run_dir_of(run),
    )
}

impl RunSlot {
    fn new(run: DiscoveredRun, end: Option<RunEnd>, history_dir: Option<PathBuf>) -> Self {
        let events = run.events.clone();
        let events = events.unwrap_or_else(|| run_dir_of(&run).join("events.jsonl"));
        RunSlot {
            document_label: String::new(),
            config_label: run.config.as_deref().map(runs::file_name),
            plan: plan_of(&run),
            model: RunModel::new(),
            live_poller: LiveStatePoller::new(live_state_of(&run)),
            events_tailer: EventsTailer::new(events),
            differ: Differ::new(),
            last_state: None,
            history: history_of(&run, history_dir),
            transcripts: Default::default(),
            is_paused: false,
            end,
            end_seen: None,
            unregistered_end: false,
            settled: false,
            changed: true,
            block: None,
            run,
        }
    }

    /// A run found in the current directory can learn its document and
    /// its config only once its events name them.
    fn update(&mut self, run: DiscoveredRun, end: Option<RunEnd>, history_dir: Option<PathBuf>) {
        if self.end.is_none() && end.is_some() {
            self.end = end;
            self.changed = true;
        }
        if self.settled {
            return;
        }
        if run.orchestration != self.run.orchestration || run.config != self.run.config {
            self.config_label = run.config.as_deref().map(runs::file_name);
            self.plan = plan_of(&run);
            // The names kept from the last state were read with the
            // plan this one replaces.
            self.model.note_new_state();
            self.history = history_of(&run, history_dir);
            self.changed = true;
        }
        self.run = run;
    }

    fn run_id(&self) -> Option<&str> {
        let found = self.run.run_id.as_deref();
        found.or_else(|| self.model.run_start_id())
    }

    fn is_for(&self, run: &DiscoveredRun) -> bool {
        match (self.run_id(), run.run_id.as_deref()) {
            (Some(own), Some(other)) => own == other,
            _ => live_state_of(&self.run) == live_state_of(run),
        }
    }

    pub fn tick(&mut self) {
        if self.settled {
            return;
        }
        let (lines, state) = observe_tick(
            &mut self.live_poller,
            &mut self.events_tailer,
            &mut self.differ,
            &mut self.model,
            &self.plan.tree,
        );
        self.changed |= !lines.is_empty() || state.is_some();
        if let Some(state) = state {
            if self.plan.settle(Some(&state)) {
                self.model.note_new_state();
            }
            self.last_state = Some(state);
        }
    }

    /// Keeps an ended run's outcome: its entry in the registry when no
    /// osi wrote one, then its last state, and its history record.
    fn keep_end(&mut self, runs_dir: Option<&Path>, wait: bool) {
        self.history.write_waiting();
        let ended = self.model.run_ended_by_events();
        if self.settled || !ended && self.end.is_none() {
            return;
        }
        if self.end_seen.is_none() {
            self.end_seen = Some(Instant::now());
            if self.end.is_none() {
                self.unregistered_end = self.register_end(runs_dir).unwrap_or(false);
            }
        }
        let run_dir = run_dir_of(&self.run);
        let state = read_state_file(&run_dir.join("state.json"))
            .filter(oscilloscope_core::model::run_ended)
            .filter(|state| match (live_state_run_id(state), self.run_id()) {
                (Some(state_id), Some(own)) => state_id == own,
                _ => true,
            });
        let waited = self
            .end_seen
            .is_some_and(|t| t.elapsed() > FINAL_STATE_WAIT);
        if state.is_none() && wait && !waited && run_dir.is_dir() {
            return;
        }
        if let Some(state) = state {
            self.plan.settle(Some(&state));
            self.differ.note_preview(&state);
            self.model.state_changed();
            self.model.note_new_state();
            self.differ.diff(&state, &self.plan.tree);
            self.last_state = Some(state);
        }
        let last = self.last_state.as_ref();
        self.model.backfill_from_final_state(last, &self.plan.tree);
        if self.unregistered_end {
            let engine = self.model.run_start_engine();
            self.history
                .write(engine, last, &self.model, &self.plan.tree);
        }
        self.settled = true;
        self.changed = true;
    }

    /// Writes the entry of a run that ended while it had none. Whether
    /// it did.
    fn register_end(&self, runs_dir: Option<&Path>) -> Option<bool> {
        let (dir, run_id) = (runs_dir?, self.run_id()?);
        if registry::registry_file_path(dir, run_id).exists() {
            return Some(false);
        }
        let run_dir = history_io::absolute_path(&run_dir_of(&self.run));
        let text = |path: PathBuf| path.to_string_lossy().into_owned();
        let events = run_dir.join("events.jsonl");
        let events = self.run.events.clone().unwrap_or(events);
        let end = registry::recorded_end(&events, run_id)?;
        let engine = self.run.engine.as_deref();
        let engine = engine.or_else(|| self.model.run_start_engine());
        let entry = RegistryEntry {
            run_id: run_id.to_string(),
            orchestration: self.run.orchestration.clone().unwrap_or_default(),
            config: self.run.config.clone(),
            engine: engine?.split_whitespace().next()?.to_string(),
            pid: self.run.pid.unwrap_or_default(),
            launcher: format!("osi {} watch", env!("CARGO_PKG_VERSION")),
            run_dir: text(run_dir),
            events: text(history_io::absolute_path(&events)),
            live_state: text(history_io::absolute_path(&live_state_of(&self.run))),
            started_at: self.model.run_start_ts().unwrap_or_default().to_string(),
            end: Some(end),
        };
        registry::write_entry(dir, &entry).ok().map(|()| true)
    }

    fn is_of(&self, asking: &AskingRun) -> bool {
        let live_state = self.run.live_state.as_deref();
        asking.is(self.run_id(), self.run.pid, live_state)
    }

    fn label(&self) -> Option<&str> {
        let found = self.run.label.as_deref();
        found.or_else(|| self.model.run_start_label())
    }

    fn render(&mut self, now: &str) -> oscilloscope_core::render::RenderState {
        let state = self.last_state.as_ref();
        let ended = self.model.run_ended_by_events()
            || state.is_some_and(oscilloscope_core::model::run_ended);
        let process = if ended {
            oscilloscope_core::model::ProcessState::exited(false)
        } else if self.is_paused {
            oscilloscope_core::model::ProcessState::Paused
        } else {
            oscilloscope_core::model::ProcessState::Running
        };
        oscilloscope_core::render::build_folded(
            &self.document_label,
            self.run.engine.as_deref().unwrap_or("cof"),
            &self.plan.tree,
            &mut self.model,
            state,
            process,
            0.0,
            now,
            &[],
            true,
            &Default::default(),
        )
    }

    fn build_block(&mut self, now: &str, records: &[HistoryRecord]) {
        let mut rendered = self.render(now);
        let state = self.last_state.as_ref();
        let plan = &self.plan.tree;
        if state.is_none() {
            self.fill_header_without_files(&mut rendered.header, records);
        } else {
            let header = &mut rendered.header;
            history_io::apply_history(&self.history, header, state, &self.model, plan, now);
        }
        let empty = serde_json::Value::Null;
        let flat = self.model.flatten_run_state(state.unwrap_or(&empty));
        let root = rendered.unfolded_rows.first();
        let level = root.map_or_else(|| "prime".to_string(), |row| row.path.clone());
        let (mut track, timeline) = oscilloscope_core::rail::build_level_views(
            &rendered.unfolded_rows,
            &flat,
            plan,
            &rendered.header,
            state,
            &LocalZone,
            &self.model,
            now,
            &level,
            true,
        );
        let timeline = timeline.unwrap_or_default();
        add_running_transcripts(&mut track, now, &mut self.transcripts);
        let live_state = live_state_of(&self.run);
        let key = self.run_id().map(str::to_string);
        let identity = RunIdentity {
            key: key.unwrap_or_else(|| live_state.to_string_lossy().into_owned()),
            name: String::new(),
            document: String::new(),
            recorded_end: self.end.clone(),
        };
        let block = runs::build_block(
            identity,
            rendered,
            track,
            &timeline,
            plan,
            &self.model,
            state,
            now,
        );
        self.block = Some(block);
        self.changed = false;
    }

    /// A finished run whose directory is gone has what its history
    /// record says, else how long it ran.
    fn fill_header_without_files(
        &self,
        header: &mut oscilloscope_core::render::Header,
        records: &[HistoryRecord],
    ) {
        let Some(end) = &self.end else { return };
        header.run_start_ts.clone_from(&self.run.started_at);
        header.run_end_ts = Some(end.ended_at.clone());
        let started = self.run.started_at.as_deref();
        let ran = started.and_then(|from| runs::seconds_between(from, &end.ended_at));
        header.elapsed_s = ran.unwrap_or_default().max(0.0);
        let record = records
            .iter()
            .find(|record| Some(record.run_id.as_str()) == self.run_id());
        if let Some(record) = record {
            header.elapsed_s = record.wall_s;
            header.tokens_sent = record.tokens_sent;
            header.tokens_received = record.tokens_received;
            header.effects_done = record.effects_run;
            header.cost = record
                .cost_usd
                .map(|usd| oscilloscope_core::render::RunCost {
                    usd,
                    is_lower_bound: false,
                    unpriced_share: 0.0,
                });
        }
    }
}

/// The slots for `found`, in its order: the ones there were, then new
/// ones. A slot nothing found is dropped.
pub fn update_slots(
    slots: &mut Vec<RunSlot>,
    found: Vec<(DiscoveredRun, Option<RunEnd>)>,
    history_dir: Option<&Path>,
) {
    let mut before = std::mem::take(slots);
    for (run, end) in found {
        let history_dir = history_dir.map(Path::to_path_buf);
        match before.iter().position(|slot| slot.is_for(&run)) {
            Some(i) => {
                let mut slot = before.swap_remove(i);
                slot.update(run, end, history_dir);
                slots.push(slot);
            }
            None => slots.push(RunSlot::new(run, end, history_dir)),
        }
    }
    label_documents(slots);
}

fn label_documents(slots: &mut [RunSlot]) {
    let documents: Vec<Option<&str>> = slots
        .iter()
        .map(|slot| slot.run.orchestration.as_deref())
        .collect();
    let labels = runs::document_labels(&documents);
    for (slot, label) in slots.iter_mut().zip(labels) {
        slot.document_label = label;
    }
}

fn runs_from_sources() -> Vec<DiscoveredRun> {
    let scan_enabled = process_scan_enabled();
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    oscilloscope_core::discovery::runs_from_sources(
        registry_io::resolve_runs_dir().as_deref(),
        &registry::RealLiveness,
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

/// Every run Runs shows. It outlives an opened run, so that `esc` comes
/// back to a screen that is already read.
struct Runs {
    runs_dir: Option<PathBuf>,
    history_dir: Option<PathBuf>,
    slots: Vec<RunSlot>,
    /// Finished runs that have no slot yet, latest end first.
    unread: std::collections::VecDeque<(DiscoveredRun, Option<RunEnd>)>,
    records: Vec<HistoryRecord>,
    records_read_at: Option<std::time::SystemTime>,
    /// The runs above the earlier ones when those were last worked out;
    /// `None` once the records have changed since.
    shown: Option<std::collections::HashSet<String>>,
    screen: RunsScreen,
    built: Instant,
    asking: QuestionsFolder,
    /// Those that write files and have asked, as long as they are found: what the folder said of
    /// one counts after its answer, too.
    asked: Vec<AskingRun>,
    called: Called,
}

impl Runs {
    fn new(no_history: bool) -> Self {
        Runs {
            runs_dir: registry_io::resolve_runs_dir(),
            history_dir: history_io::resolve_history_dir(no_history),
            slots: Vec::new(),
            unread: Default::default(),
            records: Vec::new(),
            records_read_at: None,
            shown: None,
            screen: RunsScreen::default(),
            built: Instant::now(),
            asking: QuestionsFolder::of_the_user(),
            asked: Vec::new(),
            called: Called::new(&now_rfc3339()),
        }
    }

    fn tick(&mut self) {
        for slot in &mut self.slots {
            slot.tick();
            slot.keep_end(self.runs_dir.as_deref(), true);
        }
    }

    /// Looks for the runs again. A run that ended since the last tick
    /// is no longer found running, so its end is read, and registered,
    /// before the finished ones are listed.
    fn refresh(&mut self, now: &str) {
        self.list(runs_from_sources(), now);
    }

    fn list(&mut self, mut running: Vec<DiscoveredRun>, now: &str) {
        self.tick();
        self.asking.look();
        let asking = self.asking.runs.iter();
        // A restart takes away what a run has written in a folder for temporary files.
        let is_there = |run: &AskingRun, file: &Option<PathBuf>| {
            let mut file = file.iter();
            file.any(|file| !run.is_paused || file.is_file())
        };
        let writes =
            |run: &&AskingRun| is_there(run, &run.live_state) || is_there(run, &run.events);
        let asking: Vec<&AskingRun> = asking.filter(writes).collect();
        self.asked.retain(|run| {
            let asks = asking.iter().any(|asking| asking.run_id == run.run_id);
            !asks && complete_found(&mut running, run)
        });
        add_asking(&mut running, asking.iter().copied());
        self.asked.extend(asking.into_iter().cloned());
        let finished = self
            .runs_dir
            .as_deref()
            .map(registry::read_finished_entries)
            .unwrap_or_default();
        oscilloscope_core::discovery::leave_out_finished(&mut running, &finished);
        let mut found: Vec<_> = running.into_iter().map(|run| (run, None)).collect();
        self.unread.clear();
        for entry in finished {
            let end = entry.end.clone();
            let run = DiscoveredRun::from(entry);
            if self.slots.iter().any(|slot| slot.is_for(&run)) {
                found.push((run, end));
            } else {
                self.unread.push_back((run, end));
            }
        }
        update_slots(&mut self.slots, found, self.history_dir.as_deref());
        self.tick();
        let dir = self.history_dir.as_deref();
        let changed_at = dir.and_then(oscilloscope_core::history::history_dir_signature);
        if changed_at != self.records_read_at {
            self.records_read_at = changed_at;
            let records = dir.map(oscilloscope_core::history::read_all_records);
            self.records = records.unwrap_or_default();
            self.shown = None;
        }
        self.build(now, true);
    }

    /// Gives the next few unread finished runs their slots.
    fn read_finished(&mut self) {
        let next = self.unread.len().min(FINISHED_PER_PASS);
        if next == 0 {
            return;
        }
        for (run, end) in self.unread.drain(..next) {
            let history_dir = self.history_dir.clone();
            self.slots.push(RunSlot::new(run, end, history_dir));
        }
        label_documents(&mut self.slots);
    }

    fn is_due(&self) -> bool {
        self.built.elapsed() >= BUILD_INTERVAL || self.slots.iter().any(|slot| slot.changed)
    }

    /// Builds what the screen draws: every run with something new, and
    /// with `all` or once a second every run that goes on.
    fn build(&mut self, now: &str, all: bool) {
        let all = all || self.built.elapsed() >= BUILD_INTERVAL;
        if all {
            self.built = Instant::now();
        }
        for slot in &mut self.slots {
            let asks = self.asking.runs.iter().find(|run| slot.is_of(run));
            let is_paused = asks.is_some_and(|run| run.is_paused);
            slot.changed |= is_paused != slot.is_paused;
            slot.is_paused = is_paused;
            if slot.changed || slot.block.is_none() || all && !slot.settled {
                slot.build_block(now, &self.records);
            }
        }
        // Those that write no files, or none that osi has found.
        let others = self.asking.runs.iter();
        let others = others.filter(|run| !self.slots.iter().any(|slot| slot.is_of(run)));
        let others: Vec<&AskingRun> = others.collect();
        let documents = others.iter().map(|run| {
            let document = run.document.as_ref()?;
            Some(document.to_string_lossy().into_owned())
        });
        let documents: Vec<Option<String>> = documents.collect();
        let named = self.slots.iter().map(|slot| NamedRun {
            label: slot.label(),
            document: slot.run.orchestration.as_deref(),
            run_id: slot.run_id(),
        });
        let named = named.chain(
            others
                .iter()
                .zip(&documents)
                .map(|(run, document)| NamedRun {
                    label: run.label.as_deref(),
                    document: document.as_deref(),
                    run_id: Some(&run.run_id),
                }),
        );
        let mut names = runs::run_names(&named.collect::<Vec<_>>());
        let names_of_others = names.split_off(self.slots.len());
        let mut blocks: Vec<RunBlock> = self
            .slots
            .iter()
            .zip(names)
            .filter_map(|(slot, name)| {
                let mut block = slot.block.clone()?;
                let asking = self.asking.runs.iter().find(|run| slot.is_of(run));
                if let Some(run) = asking {
                    block.header.waits.read_from(run);
                }
                Some(RunBlock {
                    name,
                    document: slot.document_label.clone(),
                    ..block
                })
            })
            .collect();
        let others = others.into_iter().zip(names_of_others);
        blocks.extend(others.map(|(run, name)| runs::asking_block(run, name, now)));
        let unread = self.unread.iter().filter_map(|(run, _)| run.run_id.clone());
        let shown = blocks.iter().map(|block| block.key.clone());
        let shown: std::collections::HashSet<String> = shown.chain(unread).collect();
        let earlier = if self.shown.as_ref() == Some(&shown) {
            std::mem::take(&mut self.screen.earlier)
        } else {
            let is_dir = |dir: &str| Path::new(dir).is_dir();
            let earlier = runs::earlier_runs(&self.records, &shown, &is_dir);
            self.shown = Some(shown);
            earlier
        };
        self.screen = RunsScreen::new(blocks, earlier);
        self.screen.trouble.clone_from(&self.asking.trouble);
    }

    /// The finished run at `cursor`, or with `None` all of them, the
    /// unread ones too.
    fn finished_ids(&self, cursor: Option<usize>) -> Vec<String> {
        let running = self.screen.running.len();
        match cursor {
            Some(cursor) => {
                let run = cursor.checked_sub(running);
                let run = run.and_then(|i| self.screen.finished.get(i));
                run.map(|run| run.key.clone()).into_iter().collect()
            }
            None => {
                let unread = self.unread.iter().filter_map(|(run, _)| run.run_id.clone());
                let finished = self.screen.finished.iter();
                finished.map(|run| run.key.clone()).chain(unread).collect()
            }
        }
    }

    /// Takes finished runs off the list: the one at `cursor`, or with
    /// `None` all of them.
    fn dismiss(&mut self, cursor: Option<usize>, now: &str) {
        let dismissed = self.finished_ids(cursor);
        let Some(dir) = self.runs_dir.clone() else {
            return;
        };
        if dismissed.is_empty() {
            return;
        }
        for slot in &mut self.slots {
            if slot
                .run_id()
                .is_some_and(|id| dismissed.iter().any(|d| d == id))
            {
                // Its history record is what it leaves behind.
                slot.keep_end(Some(&dir), false);
            }
        }
        for run_id in &dismissed {
            let _ = registry::remove_entry(&dir, run_id);
        }
        self.refresh(now);
    }

    /// Removes a paused run with its questions. What there is to say of it.
    fn forget(&mut self, run_id: &str, now: &str) -> Option<String> {
        let forgotten = self.asking.forget(run_id);
        self.refresh(now);
        forgotten.err()
    }

    /// The run at `cursor`, or why it can't be opened.
    fn at(&self, cursor: usize) -> Result<OpenRun, Option<String>> {
        let current = self.screen.running.iter().chain(&self.screen.finished);
        let current: Vec<&RunBlock> = current.collect();
        let gone = |name: &str| Some(format!("{name}'s run directory is gone"));
        if let Some(block) = current.get(cursor) {
            if block.is_only_asking {
                let command = oscilloscope_core::questions::answer_command(&block.key);
                return Err(Some(format!(
                    "started without files to watch · answer it with a, or {command}"
                )));
            }
            let slot = self.slots.iter().find(|slot| {
                let built = slot.block.as_ref();
                built.is_some_and(|built| built.key == block.key)
            });
            let run = slot.ok_or(None)?.run.clone();
            if !block.state.is_going() && !run_dir_of(&run).is_dir() {
                return Err(gone(&block.name));
            }
            return Ok(OpenRun::Current(Box::new(run)));
        }
        let earlier = self.screen.earlier.get(cursor - current.len());
        let earlier = earlier.ok_or(None)?;
        let run_dir = earlier.run_dir.as_deref();
        if run_dir.is_some_and(|dir| Path::new(dir).is_dir()) {
            Ok(OpenRun::Earlier(earlier.clone()))
        } else {
            Err(gone(&earlier.name))
        }
    }
}

enum OpenRun {
    Current(Box<DiscoveredRun>),
    Earlier(EarlierRun),
}

enum RunsAction {
    Quit(u8),
    Open(OpenRun),
    /// A paused run has its answer, and osi has started it.
    GoOn(Box<going_on::GoesOn>),
}

/// Bare `osi` on a TTY without `--log`: Runs, and from it any run,
/// until one of them quits.
///
/// One `TerminalGuard` for all of it ([`run_tui_watch`]'s
/// `manage_terminal`): a run that is opened, or left, keeps the screen.
/// Only an editor gets the terminal meanwhile, while nothing here reads
/// it ([`terminal::FullScreenTerminal::lend`]).
pub fn run_runs(theme_name: theme::ThemeChoice, no_animation: bool, no_history: bool) -> ExitCode {
    let guard = match TerminalGuard::enter() {
        Ok(guard) => guard,
        Err(err) => {
            eprintln!("osi: couldn't start the TUI ({err})");
            return ExitCode::from(1);
        }
    };
    let mut runs = Runs::new(no_history);
    let mut state = keys::RunsState::default();
    let mut theme_name = theme_name;
    let mut reader = EventReader::spawn();
    let mut answering = Answering::of_the_user();
    let (code, output) = loop {
        let (action, handed_back, new_theme) =
            run_runs_leg(&mut runs, &mut state, theme_name, reader, &mut answering);
        theme_name = new_theme;
        let opened = match &action {
            RunsAction::Open(OpenRun::Current(run)) => run.run_id.clone(),
            _ => None,
        };
        let outcome = match action {
            RunsAction::Quit(code) => break (ExitCode::from(code), Vec::new()),
            RunsAction::GoOn(run) => {
                let mut handed_back = handed_back;
                handed_back.rest();
                drop(guard);
                for slot in &runs.slots {
                    print_warnings(slot.history.finish_writing());
                }
                return going_on::show(*run, handed_back, no_animation, theme_name, no_history);
            }
            RunsAction::Open(OpenRun::Current(run)) => attach_discovered_run(
                &run,
                no_animation,
                theme_name,
                no_history,
                handed_back,
                oscilloscope_core::screens::Screen::Flow,
                &mut answering,
            ),
            RunsAction::Open(OpenRun::Earlier(run)) => attach_earlier_run(
                &run,
                no_animation,
                theme_name,
                no_history,
                handed_back,
                &mut answering,
            ),
        };
        match outcome {
            WatchOutcome::Exited(code, output) => break (code, output),
            WatchOutcome::GoesOn(run, handed_back, new_theme) => {
                drop(guard);
                for slot in &runs.slots {
                    print_warnings(slot.history.finish_writing());
                }
                return going_on::show(*run, handed_back, no_animation, new_theme, no_history);
            }
            WatchOutcome::BackToRuns(handed_back, new_theme) => {
                // The opened run has called for its own.
                runs.asking.look();
                let opened = opened.as_deref().and_then(|id| runs.asking.of_run(id));
                runs.called.know(opened);
                reader = handed_back;
                theme_name = new_theme;
            }
        }
    };
    drop(guard);
    // An opened run's last lines, which couldn't go onto the alternate
    // screen.
    if !output.is_empty() {
        let mut out = std::io::stdout().lock();
        let _ = out.write_all(&output);
        let _ = out.flush();
    }
    for slot in &runs.slots {
        print_warnings(slot.history.finish_writing());
    }
    code
}

/// Runs from when it opens, or an opened run comes back, to the next key
/// that leaves it. The event reader and the theme are handed back.
fn run_runs_leg(
    runs: &mut Runs,
    state: &mut keys::RunsState,
    mut theme_name: theme::ThemeChoice,
    mut event_rx: EventReader,
    answering: &mut Answering,
) -> (RunsAction, EventReader, theme::ThemeChoice) {
    let mut terminal = match terminal::FullScreenTerminal::new() {
        Ok(terminal) => terminal,
        Err(err) => {
            eprintln!("osi: couldn't start the TUI ({err})");
            return (RunsAction::Quit(1), event_rx, theme_name);
        }
    };
    // The screen still has what an opened run drew last.
    let _ = terminal.clear();
    let color_mode = theme::ColorMode::from_env();
    let mut theme = theme::resolve(theme_name.name, color_mode).theme;
    let mut theme_banner_until: Option<Instant> = None;
    let mut signals = SignalWatcher::new().ok();
    let mut lost_terminal = false;
    let mut last_refresh: Option<Instant> = None;
    let mut last_draw: Option<Instant> = None;
    let mut needs_draw = true;

    let action = 'runs: loop {
        let signal = signals
            .as_mut()
            .and_then(|s| s.pending().into_iter().next());
        if let Some(signal) = signal {
            break RunsAction::Quit(forward_signal_exit_code(signal));
        }
        if last_refresh.is_none_or(|t| t.elapsed() >= REFRESH_INTERVAL) {
            runs.refresh(&now_rfc3339());
            last_refresh = Some(Instant::now());
            needs_draw = true;
        }
        runs.read_finished();
        runs.tick();
        needs_draw |= runs.is_due();
        let looked = answering.look(&mut event_rx, |run_id| {
            let slot = runs.slots.iter().find(|it| it.run_id() == Some(run_id));
            slot?.last_state.as_ref()
        });
        needs_draw |= looked.needs_draw;
        if let Some(said) = looked.said {
            state.note = Some(said);
            // Its run may ask no more.
            last_refresh = None;
        }
        if let Some(run) = answering.goes_on() {
            match going_on::start(&run) {
                Ok(run) => break RunsAction::GoOn(Box::new(run)),
                Err(why) => {
                    state.note = Some(format!("the run didn't start: {why}"));
                    runs.refresh(&now_rfc3339());
                    // Somebody else was faster: that is the run to look at.
                    let by_another = runs.asking.runs.iter();
                    let mut by_another =
                        by_another.filter(|it| it.continues.as_deref() == Some(&run.run_id));
                    if let Some(other) = by_another.next() {
                        state.key = Some(other.run_id.clone());
                    }
                    needs_draw = true;
                }
            }
        }
        if needs_draw && last_draw.is_none_or(|t| t.elapsed() >= REDRAW_INTERVAL) {
            let now = now_rfc3339();
            if runs.is_due() {
                runs.build(&now, false);
            }
            let width = terminal.size().unwrap_or_default().width;
            state.clock &= has_clock(&runs.screen);
            state.follow(&reachable(&runs.screen, state.clock, width));
            let banner = theme_banner_until.filter(|until| Instant::now() < *until);
            let ctx = tui::DrawCtx {
                theme: &theme,
                theme_banner: banner.map(|_| theme.name.as_str()),
                zone: &LocalZone,
                no_animation: true,
            };
            if runs.called.has_new_in(&runs.asking.runs) {
                let _ = terminal.ring();
            }
            let drew = terminal.draw(|frame| {
                runs_screen::draw_runs(
                    frame,
                    &runs.screen,
                    state,
                    process_scan_enabled(),
                    &now,
                    &ctx,
                );
                let asks = answering.run_id();
                let is_its = |run: &&RunBlock| Some(run.key.as_str()) == asks.as_deref();
                let waits = runs.screen.running.iter().find(is_its);
                let waits = waits.filter(|run| !run.is_only_asking);
                let is_paused = waits.map(|run| run.header.waits.paused_now_s.is_some());
                answering.draw(frame, is_paused, &theme);
            });
            last_draw = Some(Instant::now());
            needs_draw = false;
            if drew.is_err() {
                lost_terminal = true;
                break RunsAction::Quit(0);
            }
        }
        let event = if stdin_hung_up() {
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected)
        } else {
            // With runs still to read, only a key that is already there.
            let wait = if runs.unread.is_empty() {
                KEY_POLL_INTERVAL
            } else {
                Duration::ZERO
            };
            event_rx.next(wait, answering.is_open())
        };
        match event {
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) | Ok(Err(_)) => {
                lost_terminal = true;
                break RunsAction::Quit(0);
            }
            Ok(Ok(event)) if answering.takes(&event) => {
                answering.take(event, &mut terminal, &mut event_rx, &mut signals);
                needs_draw = true;
            }
            Ok(Ok(CEvent::Key(key))) if key.kind == KeyEventKind::Press => {
                needs_draw = true;
                let width = terminal.size().unwrap_or_default().width;
                let count = reachable(&runs.screen, state.clock, width).len();
                match state.handle_key(key.code, key.modifiers, count) {
                    keys::RunsKeyOutcome::None => {}
                    keys::RunsKeyOutcome::Quit(code) => break RunsAction::Quit(code),
                    keys::RunsKeyOutcome::Open => match runs.at(state.cursor) {
                        Ok(run) => break 'runs RunsAction::Open(run),
                        Err(note) => state.note = note,
                    },
                    keys::RunsKeyOutcome::Answer => {
                        let run = runs.screen.running.get(state.cursor);
                        let run_id = run.map(|run| run.key.as_str());
                        answering.open(run_id, CtrlC::LeavesOsi);
                    }
                    keys::RunsKeyOutcome::Forget(run) => {
                        state.note = runs.forget(&run, &now_rfc3339());
                    }
                    keys::RunsKeyOutcome::Dismiss => {
                        let run = runs.screen.running.get(state.cursor);
                        let paused = run.filter(|run| run.state == runs::RunState::Paused);
                        if let Some(run) = paused {
                            state.forgets = Some(run.key.clone());
                            continue;
                        }
                        // The row below takes the dismissed run's place.
                        state.key = None;
                        runs.dismiss(Some(state.cursor), &now_rfc3339());
                    }
                    keys::RunsKeyOutcome::DismissAll => runs.dismiss(None, &now_rfc3339()),
                    keys::RunsKeyOutcome::Clock => switch_clock(state, &runs.screen),
                    keys::RunsKeyOutcome::CycleTheme => {
                        theme_name = theme_name.next();
                        theme = theme::resolve(theme_name.name, color_mode).theme;
                        theme_banner_until = Some(Instant::now() + Duration::from_secs(2));
                    }
                }
                state.follow(&reachable(&runs.screen, state.clock, width));
            }
            Ok(Ok(CEvent::Resize(..))) => needs_draw = true,
            Ok(Ok(_)) => {}
        }
    };
    answering.leave();
    if lost_terminal {
        std::mem::forget(terminal);
    }
    (action, event_rx, theme_name)
}

/// The keys of the runs the cursor can reach at this width.
fn reachable(screen: &RunsScreen, clock: bool, width: u16) -> Vec<&str> {
    let mut keys = screen.keys();
    keys.truncate(if clock {
        current_runs(screen)
    } else {
        runs_screen::selectable(screen, width)
    });
    keys
}

/// How many runs the clock lists.
fn current_runs(screen: &RunsScreen) -> usize {
    screen.running.len() + screen.finished.len()
}

/// Whether a run has a place on the clock: one whose start isn't known
/// has none.
fn has_clock(screen: &RunsScreen) -> bool {
    let mut runs = screen.running.iter().chain(&screen.finished);
    runs.any(|run| run.clock.is_some())
}

/// `t`: the runs on one clock, or the blocks again.
fn switch_clock(state: &mut keys::RunsState, screen: &RunsScreen) {
    state.clock = !state.clock && has_clock(screen);
    if !has_clock(screen) {
        state.note = Some("no run to show on the clock".to_string());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn running(run_id: Option<&str>, live_state: &str) -> DiscoveredRun {
        DiscoveredRun {
            run_id: run_id.map(str::to_string),
            live_state: Some(PathBuf::from(live_state)),
            ..Default::default()
        }
    }

    fn update(slots: &mut Vec<RunSlot>, runs: &[DiscoveredRun]) {
        let found = runs.iter().map(|run| (run.clone(), None)).collect();
        update_slots(slots, found, None);
    }

    #[test]
    fn a_run_keeps_its_slot_and_one_not_found_again_loses_it() {
        let a = running(Some("a"), "/none/a/state.live.json");
        let b = running(None, "/none/b/state.live.json");
        let mut slots = Vec::new();
        update(&mut slots, &[a.clone(), b.clone()]);
        for slot in &mut slots {
            slot.last_state = Some(serde_json::Value::Null);
        }
        // `b`'s id is known now; its live state is the same file.
        let b = running(Some("b"), "/none/b/state.live.json");
        let c = running(None, "/none/c/state.live.json");
        update(&mut slots, &[c, b]);
        let kept: Vec<_> = slots.iter().map(|slot| slot.last_state.is_some()).collect();
        assert_eq!(kept, [false, true]);
        assert_eq!(slots[1].run.run_id.as_deref(), Some("b"));
    }

    #[test]
    fn a_later_run_in_the_same_directory_gets_a_slot_of_its_own() {
        let mut slots = Vec::new();
        update(&mut slots, &[running(Some("a"), "/none/state.live.json")]);
        slots[0].last_state = Some(serde_json::Value::Null);
        update(&mut slots, &[running(Some("b"), "/none/state.live.json")]);
        assert!(slots[0].last_state.is_none());
    }

    #[test]
    fn a_plan_is_compiled_once_the_document_is_known() {
        let dir = tempfile::tempdir().unwrap();
        let document = dir.path().join("demo.yml");
        std::fs::write(&document, "effects: []\n").unwrap();
        let live_state = dir.path().join("state.live.json");
        std::fs::write(&live_state, "{}").unwrap();
        let mut run = running(Some("a"), &live_state.to_string_lossy());
        let mut slots = Vec::new();
        update(&mut slots, std::slice::from_ref(&run));
        assert!(!slots[0].plan.tree.has_plan());
        run.orchestration = Some(document.to_string_lossy().into_owned());
        update(&mut slots, &[run]);
        assert!(slots[0].plan.tree.has_plan());
        assert_eq!(slots[0].document_label, "demo.yml");
    }

    /// Issue #1225: another text of the document is no plan of this run.
    #[test]
    fn a_run_whose_document_has_changed_is_read_without_its_new_steps() {
        let dir = tempfile::tempdir().unwrap();
        let document = dir.path().join("demo.yml");
        std::fs::write(&document, "effects: []\n").unwrap();
        let live_state = dir.path().join("state.live.json");
        let state = serde_json::json!({"runtime": {"last_run": {"document_hash": "of another"}}});
        std::fs::write(&live_state, state.to_string()).unwrap();
        let mut run = running(Some("a"), &live_state.to_string_lossy());
        run.orchestration = Some(document.to_string_lossy().into_owned());
        let mut slots = Vec::new();
        update(&mut slots, &[run]);
        assert!(!slots[0].plan.tree.has_plan());
    }

    fn write_ended_run(dir: &Path, run_id: &str) -> DiscoveredRun {
        let line = |event: &str, rest: &str| {
            format!(
                "{{\"ev\":\"{event}\",\"ts\":\"2026-01-01T00:00:00Z\",\"run_id\":\"{run_id}\"{rest}}}\n"
            )
        };
        let events =
            line("run_start", ",\"engine\":\"cof 1.0\"") + &line("run_end", ",\"ok\":true");
        std::fs::write(dir.join("events.jsonl"), events).unwrap();
        DiscoveredRun {
            run_id: Some(run_id.to_string()),
            run_dir: Some(dir.to_path_buf()),
            events: Some(dir.join("events.jsonl")),
            live_state: Some(dir.join("state.live.json")),
            ..Default::default()
        }
    }

    #[test]
    fn a_run_that_ends_with_no_registry_entry_gets_one_with_its_end() {
        let dir = tempfile::tempdir().unwrap();
        let runs_dir = dir.path().join("runs");
        let run = write_ended_run(dir.path(), "r1");
        let mut slot = RunSlot::new(run, None, None);
        slot.tick();
        slot.keep_end(Some(&runs_dir), false);
        let finished = registry::read_finished_entries(&runs_dir);
        assert_eq!(finished.len(), 1);
        assert_eq!(finished[0].run_id, "r1");
        assert_eq!(finished[0].engine, "cof");
        assert!(finished[0].end.as_ref().unwrap().ok);
        assert!(slot.settled);
    }

    /// Runs and the Signal name the command a lone agent is in, from its
    /// own lines: an earlier run left a command open in the same file.
    #[test]
    fn a_lone_agents_row_has_none_of_an_earlier_runs_commands() {
        let dir = tempfile::tempdir().unwrap();
        let document = dir.path().join("main.yml");
        let effects = "name: main\neffects:\n\
            \x20 - {type: tool, name: walk, provider: agent, params: {engine: pi, prompt: hi}}\n";
        std::fs::write(&document, effects).unwrap();
        let transcript = dir.path().join("walk.jsonl");
        let start = |t: &str, target: &str| serde_json::json!({"t": t, "type": "tool_start", "id": 1, "tool": "bash", "target": target});
        let earlier = start("2026-01-01T00:00:02Z", "task earlier");
        std::fs::write(&transcript, format!("{earlier}\n")).unwrap();
        let (created, now) = ("2026-01-01T00:05:00Z", "2026-01-01T00:05:03Z");
        let state = serde_json::json!({"prime": {
            "value": null, "meta": {"created_at": created, "completed_at": null},
            "walk": {"value": null, "meta": {
                "created_at": created, "completed_at": null, "provider": "agent",
                "live": {"engine": "pi", "turns": 1, "tool_calls": 1, "updated_at": now,
                    "current_tool": {"name": "bash", "started_at": created},
                    "transcript": transcript},
            }},
        }});
        let live_state = dir.path().join("state.live.json");
        std::fs::write(&live_state, state.to_string()).unwrap();
        let mut run = running(Some("a"), &live_state.to_string_lossy());
        run.orchestration = Some(document.to_string_lossy().into_owned());
        let mut slot = RunSlot::new(run, None, None);
        slot.tick();
        let mut app = App::new(false);
        app.screen = oscilloscope_core::screens::Screen::Signal;

        let mut texts = || {
            slot.build_block(now, &[]);
            let track = &slot.block.as_ref().unwrap().track;
            let in_runs = track.opened[0].rows[0].doing.clone();
            let rendered = slot.render(now);
            let (plan, state) = (&slot.plan.tree, slot.last_state.as_ref());
            let signal =
                build_signal_screen_if_active(&mut app, &rendered, plan, &slot.model, state, now);
            let phase = signal.unwrap().spending.phases.remove(0);
            [in_runs, phase.doing.unwrap().doing]
        };
        let call = |tool: &str| {
            let text = ["turn 1".to_string(), tool.to_string()];
            oscilloscope_core::track::Doing::Call("agent", text.to_vec())
        };
        assert_eq!(texts(), [call("bash"), call("bash")]);
        let own = start("2026-01-01T00:05:02Z", "task order");
        std::fs::write(&transcript, format!("{earlier}\n{own}\n")).unwrap();
        assert_eq!(texts(), [call("bash task order"), call("bash task order")]);
    }

    struct OneProcess(String);
    impl oscilloscope_core::discovery::ProcessScanner for OneProcess {
        fn scan(&self) -> Vec<(u32, String)> {
            vec![(1, self.0.clone())]
        }
    }

    struct NoCwd;
    impl oscilloscope_core::discovery::ProcessCwd for NoCwd {
        fn cwd_of(&self, _pid: u32) -> Option<PathBuf> {
            None
        }
    }

    fn runs_in(dir: &Path) -> Runs {
        Runs {
            runs_dir: Some(dir.join("runs")),
            history_dir: None,
            asking: QuestionsFolder::at(dir.join("questions")),
            ..Runs::new(true)
        }
    }

    const NOW: &str = "2026-01-01T01:00:00Z";

    /// A process with a relative `--live-state`, whose directory isn't
    /// known off Linux, and the same run found in the current directory
    /// are one row, so the cursor has one row for each key.
    #[test]
    fn down_reaches_every_run_past_one_with_a_relative_live_state() {
        let dir = tempfile::tempdir().unwrap();
        for run_id in ["r1", "r2", "r3"] {
            let run_dir = dir.path().join(run_id);
            std::fs::create_dir(&run_dir).unwrap();
            let state = format!(r#"{{"runtime":{{"last_run":{{"run_id":"{run_id}"}}}}}}"#);
            std::fs::write(run_dir.join("state.live.json"), state).unwrap();
        }
        let up = std::env::current_dir().unwrap().components().count() - 1;
        let relative = "../".repeat(up) + dir.path().to_str().unwrap().trim_start_matches('/');
        let found = oscilloscope_core::discovery::discover_runs(
            None,
            &registry::RealLiveness,
            &OneProcess(format!(
                "cof run doc.yml --live-state {relative}/r1/state.live.json"
            )),
            &NoCwd,
            Some(dir.path()),
            std::time::SystemTime::now(),
        );
        let mut runs = runs_in(dir.path());
        update(&mut runs.slots, &found);
        runs.build(NOW, true);

        let keys = reachable(&runs.screen, false, 160);
        let mut state = keys::RunsState::default();
        state.follow(&keys);
        let mut visited = vec![state.key.clone().unwrap()];
        for _ in 1..keys.len() {
            state.handle_key(
                crossterm::event::KeyCode::Down,
                crossterm::event::KeyModifiers::NONE,
                keys.len(),
            );
            state.follow(&keys);
            // The next draw's.
            state.follow(&keys);
            visited.push(state.key.clone().unwrap());
        }
        visited.sort();
        assert_eq!(visited, ["r1", "r2", "r3"]);
    }

    const ASKED_AT: &str = "2026-01-01T00:58:00.000000+00:00";

    /// The state of the run `watched-1`, which asks, in a directory of its own.
    fn write_asking_state(dir: &Path) -> PathBuf {
        let live_state = dir.join("watched/state.live.json");
        std::fs::create_dir(dir.join("watched")).unwrap();
        let asked_at = ASKED_AT;
        let state = serde_json::json!({
            "runtime": {"last_run": {"run_id": "watched-1", "started_at": asked_at}},
            "prime": {"value": null, "meta": {"created_at": asked_at, "completed_at": null},
                "go": {"value": null, "meta": {"created_at": asked_at, "completed_at": null,
                    "provider": "ask", "question": {"id": "watched-1/1", "asked_at": asked_at}}}},
        });
        std::fs::write(&live_state, state.to_string()).unwrap();
        live_state
    }

    /// A run of this process that works in *dir* and asks, as long as this is kept.
    fn ask(
        dir: &Path,
        run_id: &str,
        live_state: Option<&str>,
    ) -> (
        electricity_ask::folder::OpenQuestion,
        electricity_ask::folder::QuestionsOfRun,
    ) {
        use electricity_value::{Dict, Value};
        let dict = |entries: &[(&str, Value)]| {
            let entries = entries.iter();
            Dict::from_iter(entries.map(|(key, value)| (Value::from(*key), value.clone())))
        };
        let live_state = live_state.map_or(Value::None, Value::from);
        let arguments = Value::Dict(dict(&[("live_state", live_state)]));
        let about = dict(&[
            ("started_at", Value::from(ASKED_AT)),
            ("cwd", Value::from(dir.to_str().unwrap())),
            ("arguments", arguments),
        ]);
        let run = electricity_ask::folder::QuestionsOfRun::new(run_id, about);
        let mut run = run.within(dir.join("questions"));
        let field = Value::Dict(dict(&[("question", Value::from("Ship it?"))]));
        let form = Value::Dict(dict(&[("fields", Value::List(vec![field]))]));
        let question = run.ask(dict(&[
            ("path", Value::from("prime.go")),
            ("asked_at", Value::from(ASKED_AT)),
            ("by_model", Value::Bool(true)),
            ("form", form),
        ]));
        (question.unwrap(), run)
    }

    /// Another terminal's `cof run ship.yml --live-state watched/state.live.json`, where the
    /// system doesn't tell the directory of a process: nothing can be read from what is found.
    #[test]
    fn a_run_that_asks_is_read_where_it_works_whatever_its_process_says() {
        let dir = tempfile::tempdir().unwrap();
        let live_state = write_asking_state(dir.path());
        let command = "cof run ship.yml --live-state watched/state.live.json -c config.json";
        let pid = std::process::id();
        let scanned = oscilloscope_core::discovery::match_scanned_process(pid, command, None);
        let scanned = scanned.unwrap();
        let mut runs = runs_in(dir.path());
        runs.list(vec![scanned.clone()], NOW);
        assert_eq!(runs.screen.running[0].state, runs::RunState::Running);

        // The current directory shows the same run by its absolute path.
        let beside = running(Some("watched-1"), &live_state.to_string_lossy());
        let question = ask(dir.path(), "watched-1", Some("watched/state.live.json"));
        for found in [vec![scanned.clone()], vec![scanned.clone(), beside.clone()]] {
            runs.list(found, NOW);
            assert_eq!(runs.screen.keys(), ["watched-1"]);
            let run = &runs.screen.running[0];
            assert_eq!(run.state, runs::RunState::Waits);
            let form = run.header.waits.open[0].form.as_ref().unwrap();
            assert_eq!((form.says().as_str(), form.by_model), ("Ship it?", true));
            let Ok(OpenRun::Current(run)) = runs.at(0) else {
                panic!("it can be opened");
            };
            assert_eq!(run.live_state.as_ref(), Some(&live_state));
            let config = dir.path().join("config.json");
            assert_eq!(run.config.as_deref(), config.to_str());
        }

        // Its files are still known once it has its answer, until it is gone.
        drop(question);
        runs.list(vec![scanned, beside], NOW);
        assert_eq!(runs.screen.keys(), ["watched-1"]);
        assert_eq!(runs.slots[0].run.live_state.as_ref(), Some(&live_state));
        runs.list(Vec::new(), NOW);
        assert!(runs.screen.keys().is_empty() && runs.asked.is_empty());
    }

    /// The registry still has a run that has ended, and a later one writes to its file.
    #[test]
    fn a_run_that_asks_is_not_hidden_behind_an_earlier_one_with_the_same_file() {
        let dir = tempfile::tempdir().unwrap();
        let live_state = write_asking_state(dir.path());
        let ended_at = "2026-01-01T00:50:00Z";
        write_finished_entry(&dir.path().join("runs"), "earlier-1", ended_at);
        let entry = registry::read_finished_entries(&dir.path().join("runs")).remove(0);
        let entry = RegistryEntry {
            live_state: live_state.to_string_lossy().into_owned(),
            ..entry
        };
        registry::write_entry(&dir.path().join("runs"), &entry).unwrap();
        let _question = ask(dir.path(), "watched-1", Some("watched/state.live.json"));
        let mut runs = runs_in(dir.path());
        // The earlier run is there before the later one asks, and beside it.
        for _ in 0..3 {
            runs.list(Vec::new(), NOW);
            runs.read_finished();
            runs.tick();
            runs.build(NOW, true);
            let waits = &runs.screen.running;
            assert_eq!((waits.len(), waits[0].key.as_str()), (1, "watched-1"));
            assert_eq!(waits[0].state, runs::RunState::Waits);
            assert!(!waits[0].is_only_asking);
        }
        assert_eq!(runs.screen.finished[0].key, "earlier-1");
        assert!(!runs.screen.finished[0].asks());
    }

    /// Two runs of other programs wait for an answer: one writes its live state, and
    /// one nothing.
    #[test]
    fn a_run_that_asks_is_there_whoever_started_it() {
        let dir = tempfile::tempdir().unwrap();
        let live_state = write_asking_state(dir.path());
        let watched = ask(dir.path(), "watched-1", Some("watched/state.live.json"));
        let unwatched = ask(dir.path(), "alone-567890", None);
        let mut runs = runs_in(dir.path());
        runs.list(Vec::new(), NOW);
        runs.list(Vec::new(), NOW);
        let screen = &runs.screen;
        let mut keys = screen.keys();
        keys.sort();
        assert_eq!(keys, ["alone-567890", "watched-1"]);
        for run in &screen.running {
            assert_eq!(run.state, runs::RunState::Waits, "{}", run.key);
            let open = &run.header.waits.open[0];
            assert_eq!(open.waited_s, 120.0);
            let form = open.form.as_ref().unwrap();
            assert_eq!((form.says().as_str(), form.by_model), ("Ship it?", true));
        }
        let at = |key: &str| screen.keys().iter().position(|it| *it == key).unwrap();
        assert!(matches!(runs.at(at("watched-1")), Ok(OpenRun::Current(_))));
        let Err(Some(note)) = runs.at(at("alone-567890")) else {
            panic!("there is nothing to open");
        };
        assert_eq!(
            note,
            "started without files to watch · answer it with a, or cof answer alone-56"
        );

        drop((watched, unwatched));
        std::fs::remove_file(&live_state).unwrap();
        runs.list(Vec::new(), NOW);
        assert!(runs.screen.keys().is_empty());
    }

    fn write_finished_entry(runs_dir: &Path, run_id: &str, ended_at: &str) {
        let entry = RegistryEntry {
            run_id: run_id.to_string(),
            orchestration: "/none/demo.yml".to_string(),
            config: None,
            engine: "cof".to_string(),
            pid: 1,
            launcher: "osi".to_string(),
            run_dir: format!("/none/{run_id}"),
            events: format!("/none/{run_id}/events.jsonl"),
            live_state: format!("/none/{run_id}/state.live.json"),
            started_at: "2026-01-01T00:00:00Z".to_string(),
            end: Some(RunEnd {
                ended_at: ended_at.to_string(),
                ok: true,
            }),
        };
        registry::write_entry(runs_dir, &entry).unwrap();
    }

    #[test]
    fn a_pass_reads_a_few_finished_runs_latest_end_first() {
        let dir = tempfile::tempdir().unwrap();
        let mut runs = runs_in(dir.path());
        let count = 2 * FINISHED_PER_PASS + 1;
        let id = |n: usize| format!("r{n}");
        for n in 0..count {
            let ended_at = format!("2026-01-01T00:{:02}:00Z", 59 - n);
            write_finished_entry(&dir.path().join("runs"), &id(n), &ended_at);
        }
        runs.list(Vec::new(), NOW);
        assert!(runs.slots.is_empty());
        for read in [FINISHED_PER_PASS, 2 * FINISHED_PER_PASS, count, count] {
            runs.read_finished();
            runs.tick();
            // Looking for the runs again reads none of them.
            runs.list(Vec::new(), NOW);
            let shown: Vec<_> = runs.screen.finished.iter().map(|run| &run.key).collect();
            assert_eq!(
                shown,
                (0..read)
                    .map(id)
                    .collect::<Vec<_>>()
                    .iter()
                    .collect::<Vec<_>>()
            );
            // `X` is for the ones not read yet too, and for `x` there is
            // only the one at the cursor.
            assert_eq!(runs.finished_ids(None).len(), count);
            assert_eq!(runs.finished_ids(Some(0)), [id(0)]);
        }
    }

    #[test]
    fn t_opens_the_clock_only_with_a_run_whose_start_is_known() {
        let dir = tempfile::tempdir().unwrap();
        let mut runs = runs_in(dir.path());
        for (id, ended_at) in [
            ("r1", "2026-01-01T00:02:00Z"),
            ("r2", "2026-01-01T00:01:00Z"),
        ] {
            write_finished_entry(&dir.path().join("runs"), id, ended_at);
        }
        runs.list(Vec::new(), NOW);
        runs.read_finished();
        runs.tick();
        runs.list(Vec::new(), NOW);
        let mut screen = runs.screen;
        let known = screen.finished[0].clock.take();
        assert!(known.is_some());
        screen.finished[1].clock = None;
        let mut state = keys::RunsState::default();
        switch_clock(&mut state, &screen);
        assert!(!state.clock);
        assert_eq!(state.note.as_deref(), Some("no run to show on the clock"));

        state.note = None;
        screen.finished[0].clock = known;
        switch_clock(&mut state, &screen);
        assert!(state.clock);
        assert_eq!(state.note, None);
        // The other one is still listed there.
        assert_eq!(reachable(&screen, true, 120), ["r1", "r2"]);
        switch_clock(&mut state, &screen);
        assert!(!state.clock);
        assert_eq!(state.note, None);
    }

    #[test]
    fn earlier_runs_are_worked_out_again_only_when_the_runs_above_change() {
        let dir = tempfile::tempdir().unwrap();
        let mut runs = runs_in(dir.path());
        let run_dir = dir.path().join("old");
        std::fs::create_dir(&run_dir).unwrap();
        let record = serde_json::json!({
            "v": 1,
            "run_id": "old",
            "document": "/none/demo.yml",
            "run_dir": run_dir,
            "started_at": "2026-01-01T00:00:00Z",
            "ended_at": "2026-01-01T00:01:00Z",
            "outcome": "ok",
            "wall_s": 60.0,
            "resumed": false,
            "effects_run": 1,
            "tokens_sent": 1,
            "tokens_received": 1,
            "cost_usd": null,
            "steps": {},
            "phases": {},
        });
        runs.records = vec![serde_json::from_value(record).unwrap()];
        runs.list(Vec::new(), NOW);
        assert!(runs.screen.earlier[0].openable);
        assert!(matches!(runs.at(0), Ok(OpenRun::Earlier(_))));

        std::fs::remove_dir(&run_dir).unwrap();
        runs.list(Vec::new(), NOW);
        assert!(runs.screen.earlier[0].openable);
        // Opening it looks for the directory itself.
        assert!(matches!(runs.at(0), Err(Some(_))));

        write_finished_entry(&dir.path().join("runs"), "new", "2026-01-01T00:02:00Z");
        runs.list(Vec::new(), NOW);
        assert!(!runs.screen.earlier[0].openable);
    }
}
