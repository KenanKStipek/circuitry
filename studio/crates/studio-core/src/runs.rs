//! Starts runs, stops them, lists them and follows the one that is open. A thread of its own reads
//! their files, ten times a second while a run goes that somebody looks at, and sleeps when there is
//! nothing to read. What it finds goes to the page through one function, in order.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use electricity_compiler::inspect::{Format, InspectOptions, inspect};
use oscilloscope_core::format::ClockZone;
use oscilloscope_core::history::{self, HistoryRecord};
use oscilloscope_core::observe::now_rfc3339;
use oscilloscope_core::registry::{self, RegistryEntry};
use oscilloscope_core::system;
use serde::{Deserialize, Serialize};
use specta::Type;

use crate::engine::{self, Engine, EngineName};
use crate::run_detail::{StepDetail, ValueDetail, Values};
use crate::run_folder::{self, Launch, RunFolder};
use crate::run_list::{self, Listing, RunList, RunListChange};
use crate::run_reader::Computer;
use crate::run_view::{RunChange, RunView};
use crate::run_watch::{self, Process, Source, Watched};
use crate::settings::{SettingsFile, short_path};

/// How often the files of a run are read while somebody looks at it.
const EACH: Duration = Duration::from_millis(100);
/// How often a run that nobody looks at is looked after.
const EACH_UNSEEN: Duration = Duration::from_secs(1);
/// How long a run may take to end once it was told to a second time.
const LAST_WAIT: Duration = Duration::from_secs(3);

/// What the page is told, in this order: something whole, then its changes.
#[derive(Debug, Clone, PartialEq, Serialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum News {
    /// The run that was opened.
    Run(RunView),
    RunChange(RunChange),
    /// The list that was asked for.
    Runs(RunList),
    RunsChange(RunListChange),
}

/// What the page says of a run it wants.
#[derive(Debug, Clone, Default, PartialEq, Deserialize, Type)]
pub struct RunOptions {
    /// The run's name, instead of the one that the document gives it.
    pub label: Option<String>,
    /// electricity, if nothing is said.
    pub engine: Option<EngineName>,
}

/// An input's name and its value, as text.
#[derive(Debug, Clone, PartialEq, Deserialize, Type)]
pub struct RunInput {
    pub name: String,
    pub value: String,
}

/// The engines on this computer.
#[derive(Debug, Clone, PartialEq, Serialize, Type)]
pub struct Engines {
    pub electricity: Option<EngineInfo>,
    pub cof: Option<EngineInfo>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Type)]
pub struct EngineInfo {
    /// `0.3.0`, if it says so.
    pub version: Option<String>,
    /// The Studio can run documents with it.
    pub new_enough: bool,
    /// Where it is, with `~` for the home folder.
    pub place: String,
}

/// A run that the Studio started and looks after until its engine is gone.
struct Own {
    folder: RunFolder,
    process: Process,
    /// It is in osi's registry.
    entry: Option<RegistryEntry>,
    /// When it was told to stop a second time.
    told_twice: Option<Instant>,
    is_over: bool,
}

struct Open {
    run: Watched,
    /// What the page has.
    sent: Option<RunView>,
}

struct State {
    computer: Arc<Computer>,
    settings: SettingsFile,
    zone: Box<dyn ClockZone + Send>,
    own: Vec<Own>,
    /// Records for the history that another program was in the way of.
    records: Vec<HistoryRecord>,
    open: Option<Open>,
    listing: Option<Listing>,
    /// Files that somebody chose.
    chosen: Vec<Source>,
    is_closing: bool,
}

struct Shared {
    state: Mutex<State>,
    /// There is something to do.
    wake: Condvar,
}

pub struct Runs {
    shared: Arc<Shared>,
    computer: Arc<Computer>,
}

impl Shared {
    fn state(&self) -> MutexGuard<'_, State> {
        // A panic while a run was read leaves nothing that the next look doesn't put right.
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Runs {
    /// *tell* is called from the thread that reads the runs.
    pub fn new(
        computer: Computer,
        settings: SettingsFile,
        zone: impl ClockZone + Send + 'static,
        tell: impl Fn(News) + Send + 'static,
    ) -> Self {
        let computer = Arc::new(computer);
        let going = RunFolder::all(&computer.places).into_iter();
        let going = going.filter(|run| run.note.ended_at.is_none());
        let own = going.map(|folder| Own {
            process: Process::other(folder.note.pid, Some(folder.name())),
            folder,
            entry: None,
            told_twice: None,
            is_over: false,
        });
        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                own: own.collect(),
                computer: Arc::clone(&computer),
                settings,
                zone: Box::new(zone),
                records: Vec::new(),
                open: None,
                listing: None,
                chosen: Vec::new(),
                is_closing: false,
            }),
            wake: Condvar::new(),
        });
        let theirs = Arc::clone(&shared);
        std::thread::spawn(move || {
            let mut state = theirs.state();
            while !state.is_closing {
                let news = state.tick();
                if !news.is_empty() {
                    drop(state);
                    news.into_iter().for_each(&tell);
                    state = theirs.state();
                }
                // Asked with the lock held, so nothing that was wanted since is missed.
                state = match state.rests() {
                    Some(time) if time.is_zero() => state,
                    Some(time) => {
                        let waited = theirs.wake.wait_timeout(state, time);
                        waited.unwrap_or_else(PoisonError::into_inner).0
                    }
                    None => {
                        let woken = theirs.wake.wait(state);
                        woken.unwrap_or_else(PoisonError::into_inner)
                    }
                };
            }
        });
        Runs { shared, computer }
    }

    fn engine(&self, name: EngineName) -> Option<Engine> {
        let chosen = self.shared.state().settings.electricity();
        let chosen = chosen.filter(|_| name == EngineName::Electricity);
        let Computer {
            places,
            environment,
        } = &*self.computer;
        engine::find(name, chosen.as_deref(), environment, &places.home)
    }

    /// Takes a moment: each engine is asked for its version.
    pub fn engines(&self) -> Engines {
        let info = |name| {
            let engine = self.engine(name)?;
            Some(EngineInfo {
                version: engine.version,
                new_enough: engine.new_enough,
                place: short_path(&engine.path, &self.computer.places.home),
            })
        };
        Engines {
            electricity: info(EngineName::Electricity),
            cof: info(EngineName::Cof),
        }
    }

    /// From now on the electricity at *program* is used, which somebody chose.
    pub fn use_electricity(&self, program: &Path) -> Result<Engines, String> {
        let Computer {
            places,
            environment,
        } = &*self.computer;
        let name = EngineName::Electricity;
        let found = engine::find(name, Some(program), environment, &places.home);
        let is_one = |engine: &Engine| engine.path == program && engine.version.is_some();
        if !found.as_ref().is_some_and(is_one) {
            let place = short_path(program, &places.home);
            return Err(format!("{place} isn't an electricity that runs here"));
        }
        self.shared.state().settings.save_electricity(program)?;
        Ok(self.engines())
    }

    /// Starts a run of *document*, which is in the open *folder* or somewhere else. Answers with the
    /// run's id.
    pub fn start(
        &self,
        document: &Path,
        folder: Option<&Path>,
        inputs: &[RunInput],
        options: &RunOptions,
    ) -> Result<String, String> {
        let shown = document.file_name().unwrap_or(document.as_os_str());
        let shown = shown.to_string_lossy();
        let failed = |error: std::io::Error| format!("Can't read {shown}: {error}");
        let document = whole_path(document).map_err(failed)?;
        let text = std::fs::read_to_string(&document).map_err(failed)?;
        let name = options.engine.unwrap_or(EngineName::Electricity);
        if name == EngineName::Electricity {
            can_run(&text, &document)?;
        }
        let word = name.as_str();
        let engine = self.engine(name);
        let engine = engine.ok_or_else(|| format!("{word} isn't installed"))?;
        if !engine.new_enough {
            let version = engine.version.as_deref().unwrap_or("this one");
            return Err(format!(
                "{word} {version} is too old for the Studio: {}",
                short_path(&engine.path, &self.computer.places.home)
            ));
        }
        // Where a terminal would be: the project's own config is looked for there.
        let folder = folder.and_then(|folder| whole_path(folder).ok());
        let folder = folder.filter(|folder| document.starts_with(folder));
        let beside = document.parent().unwrap_or(&document);
        let inputs = inputs.iter();
        let inputs = inputs.map(|input| (input.name.clone(), input.value.clone()));
        let label = options.label.as_deref().map(str::trim);
        let launch = Launch {
            document: &document,
            text: &text,
            started_in: folder.as_deref().unwrap_or(beside),
            inputs: &inputs.collect::<Vec<_>>(),
            label: label.filter(|label| !label.is_empty()),
            engine: &engine,
        };
        let Computer {
            places,
            environment,
        } = &*self.computer;
        let (folder, mut child) = RunFolder::launch(places, environment, &launch)?;
        let id = folder.name();
        let has_ended = Arc::new(AtomicBool::new(false));
        let mut state = self.shared.state();
        state.own.push(Own {
            folder,
            process: Process::Child(Arc::clone(&has_ended)),
            entry: None,
            told_twice: None,
            is_over: false,
        });
        state.look_now();
        drop(state);
        self.shared.wake.notify_all();
        // A child that nobody waits for stays in the system's list as if it were there.
        let shared = Arc::downgrade(&self.shared);
        std::thread::spawn(move || {
            let _ = child.wait();
            has_ended.store(true, Ordering::Release);
            if let Some(shared) = shared.upgrade() {
                let _state = shared.state();
                shared.wake.notify_all();
            }
        });
        Ok(id)
    }

    /// Asks a run that the Studio started to stop: `finally:` runs and the state is saved. Asked a
    /// second time, it ends at once.
    pub fn stop(&self, id: &str) -> Result<(), String> {
        let mut state = self.shared.state();
        let mut own = state.own.iter_mut();
        let own = own.find(|own| own.folder.name() == id && !own.is_over);
        let own = own.ok_or("The Studio didn't start this run, or it has ended")?;
        if !own.process.is_there() {
            return Ok(());
        }
        let failed = |error: std::io::Error| format!("Can't stop the run: {error}");
        system::ask_to_stop(own.folder.note.pid).map_err(failed)?;
        if own.folder.note.stop_asked {
            own.told_twice.get_or_insert_with(Instant::now);
        }
        own.folder.note.stop_asked = true;
        // The run is told, and only the reason of its end would be missing.
        let _ = own.folder.save();
        state.look_now();
        drop(state);
        self.shared.wake.notify_all();
        Ok(())
    }

    /// While the list is shown, it is told, and then what changes in it.
    pub fn show_list(&self, is_shown: bool) {
        self.shared.state().listing = is_shown.then(Listing::default);
        self.shared.wake.notify_all();
    }

    /// Opens a run: one that goes, one that ended, or files that somebody chose. It is told as a
    /// whole, and then what changes in it, until another one is opened or it is closed.
    pub fn open(&self, id: &str) -> Result<(), String> {
        let mut state = self.shared.state();
        let source = state.find(id).ok_or("This run isn't there any more")?;
        if source.note.is_none() && !run_list::has_files(&source.files) {
            return Err("The files of this run are gone".to_string());
        }
        let written_by = run_folder::run_id_in(&source.files.events);
        if written_by.is_some() && source.run_id.is_some() && written_by != source.run_id {
            return Err("A later run has written over the files of this one".to_string());
        }
        state.open = Some(Open {
            run: Watched::new(source, &self.computer),
            sent: None,
        });
        drop(state);
        self.shared.wake.notify_all();
        Ok(())
    }

    pub fn close(&self) {
        self.shared.state().open = None;
    }

    /// Finds the run whose folder, state or events somebody chose. Answers with the id to open it
    /// by.
    pub fn choose_files(&self, path: &Path) -> Result<String, String> {
        let files = run_watch::chosen(path)?;
        let is_there = |file: &&PathBuf| file.is_file();
        let all = [&files.live_state, &files.state, &files.events];
        let any = all.into_iter().find(is_there).unwrap_or(&files.events);
        if let Some(own) = run_folder::own_name(&self.computer.places, any) {
            return Ok(own);
        }
        let id = run_list::id_of_file(any);
        let mut state = self.shared.state();
        state.chosen.retain(|source| source.id != id);
        state.chosen.push(Source {
            id: id.clone(),
            files,
            ..Source::default()
        });
        Ok(id)
    }

    /// All of one step of the open run.
    pub fn step(&self, run: &str, id: &str) -> Result<Option<StepDetail>, String> {
        self.shared.state().at(run, |moment, _| moment.detail(id))
    }

    /// Everything the open run has written.
    pub fn values(&self, run: &str) -> Result<Values, String> {
        self.shared
            .state()
            .at(run, |moment, now| moment.values(now))
    }

    pub fn value(&self, run: &str, id: &str) -> Result<Option<ValueDetail>, String> {
        self.shared
            .state()
            .at(run, |moment, now| moment.value(id, now))
    }
}

impl Drop for Runs {
    fn drop(&mut self) {
        self.shared.state().is_closing = true;
        self.shared.wake.notify_all();
    }
}

impl State {
    /// The list shows what was just done, without waiting for its next look.
    fn look_now(&mut self) {
        if let Some(listing) = &mut self.listing {
            listing.look_now();
        }
    }

    fn find(&mut self, id: &str) -> Option<Source> {
        if let Some(chosen) = self.chosen.iter().find(|source| source.id == id) {
            return Some(chosen.clone());
        }
        let places = &self.computer.places;
        let listing = self.listing.as_ref();
        if let Some(found) = listing.and_then(|listing| listing.find(id, places)) {
            return Some(found);
        }
        let mut listing = Listing::default();
        listing.look(&self.computer, &[]);
        listing.find(id, places)
    }

    fn at<T>(
        &mut self,
        run: &str,
        look: impl FnOnce(&crate::run_view::Moment<'_>, &str) -> T,
    ) -> Result<T, String> {
        let open = self.open.as_mut();
        let open = open.filter(|open| open.run.source.id == run);
        let open = open.ok_or("This run isn't open")?;
        let now = now_rfc3339();
        let known = open.run.known(None);
        let moment = open.run.moment(&known, &*self.zone, &now);
        Ok(look(&moment, &now))
    }

    /// How long there is nothing to do; `None` until somebody wants something.
    fn rests(&self) -> Option<Duration> {
        let open = self.open.as_ref();
        let open = open.filter(|open| open.sent.is_none() || !open.run.is_over());
        let own = self.own.iter().filter(|own| !own.is_over);
        // The registry waits for a run's first event.
        let own = own.map(|own| match own.entry {
            Some(_) if own.told_twice.is_none() => EACH_UNSEEN,
            _ => EACH,
        });
        let records = (!self.records.is_empty()).then_some(EACH_UNSEEN);
        let listing = self.listing.as_ref();
        let listing = listing.map(|listing| match listing.sent {
            None => Duration::ZERO,
            Some(_) => listing.rests(),
        });
        let open = open.map(|open| match open.sent {
            None => Duration::ZERO,
            Some(_) => EACH,
        });
        own.chain(records).chain(listing).chain(open).min()
    }

    fn tick(&mut self) -> Vec<News> {
        self.look_after_own();
        let mut news = Vec::new();
        news.extend(self.read_open());
        news.extend(self.read_list());
        news
    }

    fn read_open(&mut self) -> Option<News> {
        let open = self.open.as_mut()?;
        let id = open.run.source.id.as_str();
        let own = self.own.iter_mut().filter(|own| !own.is_over);
        let own = own
            .into_iter()
            .find(|own| own.folder.name() == id)
            .map(|own| (&mut own.process, &own.folder.note));
        let is_new = open.run.read(own);
        if !is_new && open.sent.is_some() {
            return None;
        }
        let now = now_rfc3339();
        let known = open.run.known(None);
        let view = open.run.moment(&known, &*self.zone, &now).view();
        let news = match &open.sent {
            None => Some(News::Run(view.clone())),
            Some(sent) => sent.change_to(&view).map(News::RunChange),
        };
        open.sent = Some(view);
        news
    }

    fn read_list(&mut self) -> Option<News> {
        let listing = self.listing.as_mut()?;
        let own: Vec<&RunFolder> = self.own.iter().map(|own| &own.folder).collect();
        let list = listing.tick(&self.computer, &own, &*self.zone)?;
        let news = match &listing.sent {
            None => Some(News::Runs(list.clone())),
            Some(sent) => sent.change_to(&list).map(News::RunsChange),
        };
        listing.sent = Some(list);
        news
    }

    fn look_after_own(&mut self) {
        let computer = &self.computer;
        let mut has_ended = false;
        for own in self.own.iter_mut().filter(|own| !own.is_over) {
            let is_there = own.process.is_there();
            own.register(computer, is_there);
            if is_there {
                // Two signals that come close together can be one for the engine. It ends its tools
                // too when it hears it again, and leaves them behind when it is killed.
                let pid = own.folder.note.pid;
                let _ = match own.told_twice.map(|told| told.elapsed() >= LAST_WAIT) {
                    None => Ok(()),
                    Some(false) => system::ask_to_stop(pid),
                    Some(true) => system::end_now(pid),
                };
                continue;
            }
            self.records.extend(own.end(computer));
            has_ended = true;
        }
        if has_ended {
            // One that the registry has is found there from now on.
            self.own.retain(|own| !own.is_over || own.entry.is_none());
            let open = self.open.as_ref().map(|open| open.run.source.id.clone());
            let keep = self.settings.settings().keep_runs;
            run_folder::delete_old(&computer.places, keep, open.as_deref());
        }
        let folder = &computer.places.history;
        let is_waiting = |record: &HistoryRecord| {
            let written = history::append_record(folder, &record.document, record);
            if matches!(written, Ok(true)) {
                let _ = history::evict_if_needed(folder);
            }
            // Another program writes to the same file just now.
            matches!(written, Ok(false))
        };
        self.records.retain(is_waiting);
        if has_ended {
            self.look_now();
        }
    }
}

impl Own {
    /// Puts the run into osi's registry as soon as it says which one it is.
    fn register(&mut self, computer: &Computer, is_there: bool) {
        if self.entry.is_some() {
            return;
        }
        let Some(run_id) = self.folder.run_id() else {
            return;
        };
        let text = |path: &Path| path.to_string_lossy().into_owned();
        let files = self.folder.files();
        let note = &self.folder.note;
        let entry = RegistryEntry {
            run_id,
            orchestration: text(&note.document),
            config: None,
            engine: note.engine.as_str().to_string(),
            pid: note.pid,
            launcher: format!("studio {}", env!("CARGO_PKG_VERSION")),
            run_dir: text(&self.folder.path),
            events: text(&files.events),
            live_state: text(&files.live_state),
            started_at: note.started_at.clone(),
            end: None,
        };
        let folder = &computer.places.registry;
        if is_there || matches!(self.process, Process::Child(_)) {
            // Without the registry the run goes all the same, and the Studio still has its folder.
            let _ = registry::write_entry(folder, &entry);
        } else if !registry::registry_file_path(folder, &entry.run_id).exists() {
            // It ended while the Studio was closed, and somebody has dismissed it.
            return;
        }
        self.entry = Some(entry);
    }

    /// The engine is gone: notes it, and gives the record for osi's history.
    fn end(&mut self, computer: &Arc<Computer>) -> Option<HistoryRecord> {
        self.is_over = true;
        self.folder.note.ended_at = Some(now_rfc3339());
        let _ = self.folder.save();
        if let Some(entry) = &self.entry {
            let is_kept = registry::settle_entry(&computer.places.registry, entry);
            if !matches!(is_kept, Ok(true)) {
                self.entry = None;
            }
        }
        if computer.environment.get("OSI_HISTORY") == Some("off".into()) {
            return None;
        }
        let mut run = Watched::new(Source::of_folder(&self.folder), computer);
        run.read(None);
        let reader = &run.reader;
        history::build_record(
            &reader.files.document.as_ref()?.to_string_lossy(),
            None,
            Some(&self.folder.path.to_string_lossy()),
            Some(self.folder.note.engine.as_str()),
            reader.state.as_ref()?,
            &reader.model,
            &reader.plan,
        )
    }
}

/// Without links, as osi has it, so that the same document always has the same history.
fn whole_path(path: &Path) -> std::io::Result<PathBuf> {
    // There a path without links has a form that many programs can't read.
    if cfg!(windows) {
        std::path::absolute(path)
    } else {
        path.canonicalize()
    }
}

/// Says why electricity can't run the document, before anything is started.
fn can_run(text: &str, path: &Path) -> Result<(), String> {
    let options = InspectOptions {
        format: Format::of(path).unwrap_or_default(),
        path: Some(path.to_path_buf()),
        ..InspectOptions::default()
    };
    let reasons = inspect(text, &options).unsupported.into_iter();
    let reasons: Vec<String> = reasons.map(|reason| reason.message).collect();
    match reasons.is_empty() {
        true => Ok(()),
        false => Err(reasons.join("\n")),
    }
}
