//! Starts runs, stops them, lists them and follows the one that is open. A thread of its own reads
//! their files, ten times a second while a run goes that somebody looks at, and sleeps when there is
//! nothing to read. What it finds goes to the page through one function, in order.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Child;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use oscilloscope_core::diff::parse_instant;
use oscilloscope_core::format::ClockZone;
use oscilloscope_core::history::{self, HistoryRecord};
use oscilloscope_core::observe::now_rfc3339;
use oscilloscope_core::plan::{self, RunInputs};
use oscilloscope_core::refused::{self, RefusedStart};
use oscilloscope_core::registry::{self, RegistryEntry};
use oscilloscope_core::system;
use oscilloscope_core::text_of_run::{copy_in, hash_of};
use serde::{Deserialize, Serialize};
use specta::Type;

use crate::before_run::{self, Needed};
pub use crate::before_run::{BeforeRun, FromLibrary, InUsed, Need, OnlyInCof, Setting};
use crate::document::{self, Inspection, Outline, Problem, Severity};
use crate::earlier::{Beginning, Earlier};
pub use crate::earlier::{CannotStart, Reused, StartNote, StartNoteKind};
use crate::engine::{self, Engine, EngineName};
use crate::models::{ModelGroup, NamedModel};
use crate::own_electricity::{Desk, ElectricityReport, OlderElectricity};
use crate::questions::{Asking, Questions};
use crate::run_detail::{StepDetail, ValueDetail, Values};
use crate::run_folder::{self, Launch, LaunchFrom, RunFolder, TextsAtStart, Tried};
use crate::run_list::{self, Listing, RunList, RunListChange};
use crate::run_model::ForRun;
use crate::run_reader::Computer;
use crate::run_view::{Bar, LastStep, LocalZone, Moment, RunChange, RunStatus, RunView};
use crate::run_watch::{self, Process, PutAside, Source, Watched};
use crate::settings::{SettingsFile, short_path, with_short_paths};
use crate::shell;
use goes_on::After;
use tries::Trying;

/// How often the files of a run are read while somebody looks at it.
const EACH: Duration = Duration::from_millis(100);
/// How often a run that nobody looks at is looked after.
const EACH_UNSEEN: Duration = Duration::from_secs(1);
/// How long a run may take to end once it was told to a second time.
const LAST_WAIT: Duration = Duration::from_secs(3);

mod asked;
mod goes_on;
mod keep;
mod model;
mod tries;
mod unsaved;

pub use keep::{Keep, KeptFile, OpenText};
pub use model::ChosenModel;
pub use tries::{TryInput, TryPrompt, TryReply, TryStatus, TryStep, TryView, TryWith};
pub use unsaved::{StartOf, UnsavedUsed};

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
    /// A try as it is now, whenever something about it is new.
    Try(Box<TryView>),
    /// Every question that is open, whenever one is new or gone, or its countdown changes.
    Questions(Questions),
}

/// What the page says of a run it wants.
#[derive(Debug, Clone, Default, PartialEq, Deserialize, Type)]
pub struct RunOptions {
    /// The run's name, instead of the one that the document gives it.
    pub label: Option<String>,
    /// electricity, if nothing is said.
    pub engine: Option<EngineName>,
    /// What the person was told and said yes to: the `asks` of `BeforeRun`. The answer holds until
    /// the document needs something else.
    #[serde(default)]
    pub allow: Vec<String>,
}

/// An input's name and its value, as text.
#[derive(Debug, Clone, PartialEq, Deserialize, Type)]
pub struct RunInput {
    pub name: String,
    pub value: String,
}

/// What a run goes on with that starts from a step of an earlier one.
#[derive(Debug, Clone, PartialEq, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum GoOnWith {
    /// The step runs again, and what comes after it.
    Nothing,
    /// The step counts as finished with this value, and what comes after it runs.
    Value(String),
    /// The same with the whole reply of a try of this step, by the try's id.
    Try(String),
}

/// What there is to say and to ask before a run starts from a step of an earlier one.
#[derive(Debug, Clone, PartialEq, Serialize, Type)]
pub struct BeforeStart {
    /// What there is before any run of the document.
    pub run: BeforeRun,
    /// What doesn't run again. Nothing when it can't start there.
    pub reused: Option<Reused>,
    pub notes: Vec<StartNote>,
    /// Everything that nobody has said yes to yet, for `RunOptions::allow`: `run.asks`, and the
    /// key of each note.
    pub asks: Vec<String>,
    /// Why it can't start there, and where it can.
    pub cannot: Option<CannotStart>,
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
    /// It can also try a step, or go on from one.
    pub starts_from_a_step: bool,
    /// Where it is, with `~` for the home folder.
    pub place: String,
}

/// The document that a run was of, as it was then.
#[derive(Debug, Clone, PartialEq)]
pub struct RanDocument {
    /// Where it is, or was.
    pub path: Option<PathBuf>,
    pub outline: Outline,
    /// The documents that it uses, as its steps write them, whose steps aren't in the outline: the
    /// files have changed since the run, or are gone, and nobody has kept what ran.
    pub left_out: Vec<String>,
}

/// The earlier run beside the one that goes on in it.
#[derive(Debug, Clone, PartialEq, Serialize, Type)]
pub struct EarlierLine {
    /// What it is opened by.
    pub id: String,
    pub name: String,
    pub timeline: Vec<Bar>,
    /// Up to here both are the same, in milliseconds after the start of the earlier one.
    pub parts_at: u32,
}

/// The latest run of a document.
#[derive(Debug, Clone, PartialEq, Serialize, Type)]
pub struct LastRun {
    pub id: String,
    pub is_going: bool,
    pub steps: Vec<LastStep>,
}

/// A run that the Studio started and looks after until its engine is gone.
struct Own {
    folder: RunFolder,
    process: Process,
    /// It is in osi's registry.
    entry: Option<RegistryEntry>,
    /// When it was told to stop a second time.
    told_twice: Option<Instant>,
    /// Its engine is gone, and it can go on.
    put_aside: PutAside,
    /// Which run it was then: somebody can go on with it in the same files.
    was_paused: Option<String>,
    is_over: bool,
}

struct Open {
    run: Watched,
    /// What the page has.
    sent: Option<RunView>,
    /// Something else than its files says something new about it.
    is_other: bool,
}

struct State {
    computer: Arc<Computer>,
    settings: SettingsFile,
    zone: Box<dyn ClockZone + Send>,
    own: Vec<Own>,
    /// Records for the history that another program was in the way of.
    records: Vec<HistoryRecord>,
    /// The tries that go.
    tries: Vec<Trying>,
    open: Option<Open>,
    listing: Option<Listing>,
    asking: Asking,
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
    /// Held while electricity is looked for or replaced, and while a run starts: a run waits for the
    /// one that is being put in place, and none is replaced under a run that is just starting.
    electricity: Mutex<()>,
    /// Held while a try starts.
    trying: Mutex<()>,
    /// What the coding agents have, once they were asked, and held while they are.
    agent_models: Mutex<Option<Vec<ModelGroup>>>,
    /// Held while a paused run is started again.
    going_on: Mutex<()>,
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
        let of_before = |folder: RunFolder| Own {
            process: Process::other(folder.note.pid, Some(folder.name())),
            folder,
            entry: None,
            told_twice: None,
            put_aside: PutAside::default(),
            was_paused: None,
            is_over: false,
        };
        let own = going.map(of_before);
        run_folder::delete_tries_of_nothing(&computer.places);
        let tries = RunFolder::tries(&computer.places).into_iter();
        let tries = tries.filter(|it| it.note.ended_at.is_none());
        let tries = tries.map(|folder| Trying::new(of_before(folder), &computer));
        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                own: own.collect(),
                tries: tries.collect(),
                computer: Arc::clone(&computer),
                settings,
                zone: Box::new(zone),
                records: Vec::new(),
                open: None,
                listing: None,
                asking: Asking::default(),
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
                let time = state.rests();
                if !time.is_zero() {
                    let waited = theirs.wake.wait_timeout(state, time);
                    state = waited.unwrap_or_else(PoisonError::into_inner).0;
                }
            }
        });
        Runs {
            shared,
            computer,
            electricity: Mutex::new(()),
            trying: Mutex::new(()),
            agent_models: Mutex::new(None),
            going_on: Mutex::new(()),
        }
    }

    fn hold_electricity(&self) -> MutexGuard<'_, ()> {
        let held = self.electricity.lock();
        held.unwrap_or_else(PoisonError::into_inner)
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
                starts_from_a_step: engine.starts_from_a_step(),
                version: engine.version,
                new_enough: engine.new_enough,
                place: short_path(&engine.path, &self.computer.places.home),
            })
        };
        let held = self.hold_electricity();
        let electricity = info(EngineName::Electricity);
        // A run needn't wait for what cof says, which takes longer.
        drop(held);
        Engines {
            electricity,
            cof: info(EngineName::Cof),
        }
    }

    /// Looks for electricity at the Studio's start, with the one that it *brought*, if it did.
    pub fn look_for_electricity(&self, brought: Option<&Path>) -> ElectricityReport {
        self.at_desk(brought, |desk| {
            desk.look(|| shell::of_a_new_terminal(shell::TIME_LIMIT))
        })
    }

    /// What the person says to an [`ElectricityReport`] that asks.
    pub fn replace_electricity(
        &self,
        brought: Option<&Path>,
        asked: &OlderElectricity,
        replace: bool,
    ) -> ElectricityReport {
        self.at_desk(brought, |desk| desk.answer(asked, replace))
    }

    fn at_desk<T>(&self, brought: Option<&Path>, act: impl FnOnce(&Desk<'_>) -> T) -> T {
        let _held = self.hold_electricity();
        let chosen = self.shared.state().settings.electricity();
        act(&Desk {
            places: &self.computer.places,
            environment: &self.computer.environment,
            chosen: chosen.as_deref(),
            brought,
        })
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

    /// What there is to say and to ask before *document* runs, which is in the open *folder* or
    /// somewhere else. Nothing of it is run.
    pub fn before_run(&self, document: &Path, folder: Option<&Path>) -> Result<BeforeRun, String> {
        let (document, text) = read_whole(document)?;
        let started_in = starts_in(&document, folder);
        let needed = Needed::of(&document, &started_in, &self.computer)?;
        self.told_before(&document, &text, &needed, &started_in, None)
    }

    fn told_before(
        &self,
        document: &Path,
        text: &str,
        needed: &Needed,
        started_in: &Path,
        ran: Option<&NamedModel>,
    ) -> Result<BeforeRun, String> {
        let run = self.model_for(document, needed, started_in, ran)?;
        let places = &self.computer.places;
        let inspection = inspected(document, text, &run);
        Ok(BeforeRun {
            asks: needed.asks(places, document),
            needs: needed.needs(),
            settings: needed.settings(),
            library: needed.library(false),
            allowed: needed.library(true),
            not_read: needed.not_read(),
            not_found: needed.not_found(),
            not_fetched: needed.not_fetched(),
            must_fetch: needed.must_fetch(),
            unsupported: OnlyInCof::of_run(&inspection, needed, &run),
            error: error_in(document, text, started_in, &run).map(|error| Problem {
                message: with_short_paths(&error.message, Some(started_in), &places.home),
                ..error
            }),
            model: run.shown,
            inputs: inspection.inputs,
            last: before_run::last_inputs(places, document),
        })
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
        self.begin(document, folder, inputs, options, None, None)
    }

    /// The run that *run* names, as a new one starts from it.
    fn earlier(&self, run: &str) -> Result<(Earlier, PathBuf), String> {
        let source = self.shared.state().find(run);
        let source = source.ok_or("This run isn't there any more")?;
        let earlier = Earlier::of(&source.files)?;
        let started_in = source.files.started_in.clone();
        let started_in = started_in.unwrap_or_else(|| starts_in(&earlier.document, None));
        Ok((earlier, started_in))
    }

    /// What there is to say and to ask before a new run goes on from *step*, a row of *run*. Nothing
    /// is run.
    pub fn before_go_on(
        &self,
        run: &str,
        step: &str,
        with: &GoOnWith,
    ) -> Result<BeforeStart, String> {
        let (earlier, started_in) = self.earlier(run)?;
        let value = self.value_of(with, run, step)?;
        let begins = Beginning {
            step,
            value: value.as_deref(),
            is_try: false,
        };
        self.before_start(&earlier, None, begins, &started_in)
    }

    fn value_of(&self, with: &GoOnWith, run: &str, step: &str) -> Result<Option<String>, String> {
        match with {
            GoOnWith::Nothing => Ok(None),
            GoOnWith::Value(value) => Ok(Some(value.clone())),
            GoOnWith::Try(id) => self.reply_of_try(id, run, step).map(Some),
        }
    }

    /// *text* stands for the document's own, for a try.
    fn before_start(
        &self,
        earlier: &Earlier,
        text: Option<&str>,
        begins: Beginning<'_>,
        started_in: &Path,
    ) -> Result<BeforeStart, String> {
        let document = &earlier.document;
        let started_in = starts_in(document, Some(started_in));
        let (run, text) = match text {
            Some(text) => {
                let needed = Needed::of_text(text, document, &started_in, &self.computer)?;
                let ran = earlier.model_that_ran(begins.step, text);
                let ran = ran.as_ref();
                let told = self.told_before(document, text, &needed, &started_in, ran)?;
                (told, text.to_string())
            }
            None => {
                let run = self.before_run(document, Some(&started_in))?;
                (run, read_whole(document)?.1)
            }
        };
        let start = earlier.start(&text, begins, &started_in, &self.computer);
        let (reused, notes, cannot) = match start {
            Ok(start) => (
                Some(earlier.reused(&start.rewound, begins)),
                earlier.notes(&text, &start, begins),
                None,
            ),
            Err(cannot) => (None, Vec::new(), Some(cannot)),
        };
        let keys = notes.iter().map(|note| note.key.clone());
        Ok(BeforeStart {
            asks: run.asks.iter().cloned().chain(keys).collect(),
            run,
            reused,
            notes,
            cannot,
        })
    }

    /// Starts a new run from *step*, a row of *run*, whose files stay as they are. Answers with the
    /// new run's id.
    pub fn go_on(
        &self,
        run: &str,
        step: &str,
        with: &GoOnWith,
        options: &RunOptions,
    ) -> Result<String, String> {
        let (earlier, started_in) = self.earlier(run)?;
        let value = self.value_of(with, run, step)?;
        let begins = Beginning {
            step,
            value: value.as_deref(),
            is_try: false,
        };
        let document = earlier.document.clone();
        self.begin(
            &document,
            Some(&started_in),
            &[],
            options,
            Some((&earlier, begins)),
            None,
        )
    }

    fn begin(
        &self,
        document: &Path,
        folder: Option<&Path>,
        inputs: &[RunInput],
        options: &RunOptions,
        from: Option<(&Earlier, Beginning<'_>)>,
        tried: Option<(&str, &Tried)>,
    ) -> Result<String, String> {
        let name = options.engine.unwrap_or(EngineName::Electricity);
        // From here until the run has started, the one that is found stays as it is.
        let held = (name == EngineName::Electricity).then(|| self.hold_electricity());
        // Before the document is read: it takes a moment, in which that could change.
        let engine = self.engine(name);
        let (document, text) = match tried {
            // The document itself needn't be there any more.
            Some((text, _)) => (document.to_path_buf(), text.to_string()),
            None => read_whole(document)?,
        };
        let started_in = starts_in(&document, folder);
        let needed = match tried {
            Some(_) => Needed::of_text(&text, &document, &started_in, &self.computer)?,
            None => Needed::of(&document, &started_in, &self.computer)?,
        };
        let ran = tried.and(from).and_then(|(earlier, begins)| {
            // What somebody chose for the document since is for its runs.
            earlier.model_that_ran(begins.step, &text)
        });
        let model = self.model_for(&document, &needed, &started_in, ran.as_ref())?;
        if name == EngineName::Electricity {
            let inspection = inspected(&document, &text, &model);
            let only_in_cof = OnlyInCof::of_run(&inspection, &needed, &model);
            if !only_in_cof.is_empty() {
                let names = Vec::from_iter(only_in_cof.iter().map(|it| it.name.as_str()));
                let names = names.join(", ");
                return Err(format!("electricity can't run it: only cof has {names}"));
            }
        }
        if needed.must_fetch() {
            return Err(needed.not_fetched().join("\n"));
        }
        let places = &self.computer.places;
        let asks = needed.asks(places, &document);
        // It can have changed since the person was told.
        let untold = asks.iter().filter(|need| !options.allow.contains(need));
        let untold: BTreeSet<&str> = untold.map(|need| before_run::word_of(need)).collect();
        if !untold.is_empty() {
            let untold = Vec::from_iter(untold).join(", ");
            return Err(format!("Nobody has allowed it yet to use {untold}"));
        }
        let mut is_changed = false;
        if let Some((earlier, begins)) = &from {
            let start = earlier.start(&text, *begins, &started_in, &self.computer);
            let start = start.map_err(|cannot| cannot.text)?;
            is_changed = start.is_changed;
            let mut notes = earlier.notes(&text, &start, *begins).into_iter();
            if let Some(untold) = notes.find(|note| !options.allow.contains(&note.key)) {
                return Err(untold.text);
            }
        }
        let word = name.as_str();
        let engine = self.usable(name, engine)?;
        let version = engine.version.as_deref().unwrap_or_default();
        if from.is_some() && !engine.starts_from_a_step() {
            return Err(format!(
                "{word} {version} can't start from a step of an earlier run: that needs 0.4.0"
            ));
        }
        let environment = &self.computer.environment;
        if model.chosen.is_some() && !engine.takes_a_model(environment) {
            return Err(format!(
                "{word} {version} can't be given a model for a run: a newer one can"
            ));
        }
        // Only now: a yes is for a run that starts.
        if !asks.is_empty() {
            needed.allow(places, &document)?;
        }
        let inputs = inputs.iter();
        let inputs = inputs.map(|input| (input.name.clone(), input.value.clone()));
        let inputs: Vec<(String, String)> = inputs.collect();
        // Without them the next form is empty, and this run goes all the same.
        if from.is_none() {
            let _ = before_run::keep_inputs(places, &document, &inputs);
        }
        let label = options.label.as_deref().map(str::trim);
        let variables = model.variables.iter();
        let variables = variables.map(|(name, value)| (name.to_string(), value.clone()));
        let launch = Launch {
            document: &document,
            text: &text,
            started_in: &started_in,
            inputs: &inputs,
            label: label.filter(|label| !label.is_empty()),
            engine: &engine,
            from: from.map(|(earlier, begins)| LaunchFrom {
                saved: &earlier.saved,
                step: begins.step,
                value: begins.value,
                is_changed,
            }),
            // A try has a text of its own.
            texts: match tried {
                Some(_) => TextsAtStart::default(),
                None => {
                    let inputs = match from {
                        Some((earlier, _)) => inputs_in(&earlier.state),
                        None => inputs.iter().cloned().collect(),
                    };
                    TextsAtStart::of(&self.computer, &document, &started_in, &inputs)
                }
            },
            model: model.chosen.as_ref(),
            variables: Vec::from_iter(variables),
            goes_on_with: None,
            tried: tried.map(|(_, tried)| tried),
        };
        let Computer {
            places,
            environment,
        } = &*self.computer;
        let (folder, child) = RunFolder::launch(places, environment, &launch)?;
        drop(held);
        // Without it the next window says once more where the prompts go. A try can have a model that
        // no run of the document has.
        if needed.asks_the_model && tried.is_none() {
            let _ = before_run::keep_whether_here(places, &document, model.goes_to.is_none());
        }
        Ok(self.look_after(folder, child, tried.is_some()))
    }

    /// Why *engine*, the one that was found for *name*, can't run anything, if it can't.
    fn usable(&self, name: EngineName, engine: Option<Engine>) -> Result<Engine, String> {
        let word = name.as_str();
        let engine = engine.ok_or_else(|| format!("{word} isn't installed"))?;
        let place = short_path(&engine.path, &self.computer.places.home);
        let Some(version) = engine.version.as_deref() else {
            return Err(format!("{word} doesn't say its version: {place}"));
        };
        if !engine.new_enough {
            return Err(format!(
                "{word} {version} is too old for the Studio: {place}"
            ));
        }
        Ok(engine)
    }

    /// Looks after a run that was just started, until its engine is gone. Answers with its id.
    fn look_after(&self, folder: RunFolder, mut child: Child, is_a_try: bool) -> String {
        let id = folder.name();
        let has_ended = Arc::new(AtomicBool::new(false));
        let mut state = self.shared.state();
        let own = Own {
            folder,
            process: Process::Child(Arc::clone(&has_ended)),
            entry: None,
            told_twice: None,
            put_aside: PutAside::default(),
            was_paused: None,
            is_over: false,
        };
        match is_a_try {
            true => state.tries.push(Trying::new(own, &self.computer)),
            false => state.own.push(own),
        }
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
        id
    }

    /// Asks a run that the Studio started to stop: `finally:` runs and the state is saved. Asked a
    /// second time, it ends at once.
    pub fn stop(&self, id: &str) -> Result<(), String> {
        let mut state = self.shared.state();
        let mut own = state.own.iter_mut();
        let own = own.find(|own| own.folder.name() == id && !own.is_over);
        let own = own.ok_or("The Studio didn't start this run, or it has ended")?;
        let told = own.ask_to_stop();
        state.look_now();
        drop(state);
        self.shared.wake.notify_all();
        told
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
            is_other: false,
        });
        drop(state);
        self.shared.wake.notify_all();
        Ok(())
    }

    /// Takes a finished run out of the list, as osi's `x` does. Its files stay, and it is among the
    /// earlier ones from then on.
    pub fn dismiss(&self, id: &str) -> Result<(), String> {
        let mut state = self.shared.state();
        let source = state.find(id).ok_or("This run isn't there any more")?;
        let noted = source.note.as_ref().and_then(|note| note.ended_at.as_ref());
        if noted.is_none() && source.end.is_none() {
            return Err("This run hasn't ended".to_string());
        }
        if let Some(run_id) = &source.run_id {
            let registry = &self.computer.places.registry;
            let removed = registry::remove_entry(registry, run_id);
            removed.map_err(|error| format!("Can't dismiss the run: {error}"))?;
        }
        state.own.retain(|own| own.folder.name() != id);
        state.look_now();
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

    /// The document that the open run is of, if its text is still there.
    pub fn document(&self, run: &str) -> Result<Option<RanDocument>, String> {
        let state = self.shared.state();
        let open = state.open.as_ref();
        let open = open.filter(|open| open.run.source.id == run);
        let reader = &open.ok_or("This run isn't open")?.run.reader;
        let (text, files) = (reader.document_text(), reader.files.clone());
        let used = (reader.document_reads > 0).then(|| reader.used.clone());
        let left_out = BTreeSet::from_iter(reader.plan.left_out().map(str::to_string));
        // The rest takes a moment, and the run goes on meanwhile.
        drop(state);
        let path = files.document.as_ref().or(files.document_copy.as_ref());
        let Some((text, path)) = text.zip(path) else {
            return Ok(None);
        };
        let (folder, name) = folder_and_name(path);
        Ok(Some(RanDocument {
            outline: match used {
                Some(used) => document::outline_of_run(folder, &name, &text, &used),
                // Nothing of it has run yet, or ever will.
                None => document::check(folder, &name, &text, None).outline,
            },
            path: files.document,
            left_out: Vec::from_iter(left_out),
        }))
    }

    /// The latest run of *document* that there is something of, whoever started it.
    pub fn last_run(&self, document: &Path) -> Option<LastRun> {
        let document = whole_path(document).ok()?;
        let places = &self.computer.places;
        let own: Vec<RunFolder> = {
            let state = self.shared.state();
            state.own.iter().map(|own| own.folder.clone()).collect()
        };
        let mut listing = Listing::default();
        listing.look(&self.computer, &own.iter().collect::<Vec<_>>(), &[]);
        let runs = listing.of_document(&document, places).into_iter();
        let mut runs = runs.filter(|source| run_list::has_files(&source.files));
        runs.find_map(|source| {
            let now = now_rfc3339();
            let mut run = Watched::new(source, &self.computer);
            run.read(None);
            let known = run.known(None);
            let steps = run.moment(&known, &LocalZone, &now).last_steps(&now);
            (!steps.is_empty()).then(|| LastRun {
                id: run.source.id.clone(),
                is_going: run.status.is_going(),
                steps,
            })
        })
    }

    /// The runs that the Studio started and that go.
    pub fn going(&self) -> Vec<String> {
        let mut state = self.shared.state();
        let own = state.own.iter_mut();
        let own = own.filter_map(|own| {
            let is_going = !own.is_over && own.process.is_there();
            is_going.then(|| own.folder.name())
        });
        own.collect()
    }

    /// The timeline of the run that the open one goes on in, if that is still there.
    pub fn earlier_line(&self, run: &str) -> Result<Option<EarlierLine>, String> {
        let from = self
            .shared
            .state()
            .at(run, |moment, _| moment.head().from)?;
        let Some(from) = from else { return Ok(None) };
        let source = self.shared.state().find_run(&from.run_id);
        let Some(source) = source.filter(|source| run_list::has_files(&source.files)) else {
            return Ok(None);
        };
        let mut earlier = Watched::new(source, &self.computer);
        earlier.read(None);
        let (known, now) = (earlier.known(None), now_rfc3339());
        let view = earlier.moment(&known, &LocalZone, &now).view();
        // At the end of its last bar, or, for a step that runs again, at its start.
        let mut bars = view.timeline.iter().filter(|bar| bar.row == from.step);
        let bar = bars.next_back().map(|bar| (Some(bar.start), bar.end));
        let step = view.steps.iter().find(|step| step.id == from.step);
        let (started, ended) = bar
            .or(step.map(|step| (step.started, step.ended)))
            .unwrap_or_default();
        let parts_at = if from.is_edited { ended } else { started };
        Ok(Some(EarlierLine {
            id: view.run.id,
            name: view.run.name,
            parts_at: parts_at.unwrap_or(0),
            timeline: view.timeline,
        }))
    }

    /// All of one step of the open run.
    pub fn step(&self, run: &str, id: &str) -> Result<Option<StepDetail>, String> {
        self.shared.state().at(run, |moment, _| moment.detail(id))
    }

    /// Everything the open run has written, or only what has the text *search* in it.
    pub fn values(&self, run: &str, search: Option<&str>) -> Result<Values, String> {
        self.shared
            .state()
            .at(run, |moment, now| moment.values(search, now))
    }

    pub fn value(&self, run: &str, id: &str) -> Result<Option<ValueDetail>, String> {
        self.shared
            .state()
            .at(run, |moment, now| moment.value(id, now))
    }

    /// A picture that one of them names, by its place among them, as a `data:` address.
    pub fn image(&self, run: &str, id: &str, which: u32) -> Result<Option<String>, String> {
        let images = self.shared.state().at(run, |moment, _| moment.images(id))?;
        let image = images.into_iter().nth(which as usize);
        image.map(|image| image.read()).transpose()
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
        if let Some(asks) = self.asking.source(id) {
            return Some(asks.clone());
        }
        let mut listing = Listing::default();
        listing.look(&self.computer, &[], &[]);
        listing.find(id, places)
    }

    /// The run that the engine gave this id.
    fn find_run(&mut self, run_id: &str) -> Option<Source> {
        let own = self.own.iter().map(|own| Source::of_folder(&own.folder));
        let mut known = own.chain(self.chosen.iter().cloned());
        if let Some(found) = known.find(|source| source.run_id.as_deref() == Some(run_id)) {
            return Some(found);
        }
        let folders = RunFolder::all(&self.computer.places).into_iter().rev();
        let mut folders = folders.map(|folder| Source::of_folder(&folder));
        let found = folders.find(|source| source.run_id.as_deref() == Some(run_id));
        found.or_else(|| self.find(run_id))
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

    /// How long there is nothing to do.
    fn rests(&self) -> Duration {
        let open = self.open.as_ref();
        let open = open.filter(|open| open.sent.is_none() || !open.run.is_over());
        let own = self.own.iter().filter(|own| !own.is_over);
        // The registry waits for a run's first event.
        let own = own.map(|own| match own.entry {
            _ if own.put_aside.was_seen() => EACH_UNSEEN,
            Some(_) if own.told_twice.is_none() => EACH_UNSEEN,
            _ => EACH,
        });
        let tries = (!self.tries.is_empty()).then_some(EACH);
        let own = own.chain(tries);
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
        let rests = own.chain(records).chain(listing).chain(open);
        rests.fold(self.asking.rests(), Duration::min)
    }

    fn tick(&mut self) -> Vec<News> {
        self.look_after_own();
        let mut news = Vec::new();
        news.extend(self.look_after_tries());
        news.extend(self.read_open());
        news.extend(self.read_questions());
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
        let is_new = open.run.read(own) | std::mem::take(&mut open.is_other);
        if !is_new && open.sent.is_some() {
            return None;
        }
        let now = now_rfc3339();
        let known = open.run.known(None);
        let view = open.run.moment(&known, &*self.zone, &now).view();
        let asked = open.sent.as_ref().map_or(0, |sent| sent.run.questions);
        if view.run.questions != asked {
            self.asking.look_now();
        }
        let news = match &open.sent {
            None => Some(News::Run(view.clone())),
            Some(sent) => sent.change_to(&view).map(News::RunChange),
        };
        open.sent = Some(view);
        news
    }

    fn read_questions(&mut self) -> Option<News> {
        let chosen = self.settings.electricity();
        let questions = self.asking.tick(&self.computer, chosen.as_deref())?;
        self.look_now();
        Some(News::Questions(questions))
    }

    fn read_list(&mut self) -> Option<News> {
        let listing = self.listing.as_mut()?;
        let own: Vec<&RunFolder> = self.own.iter().map(|own| &own.folder).collect();
        let asking = self.asking.sources();
        let list = listing.tick(&self.computer, &own, &asking, &*self.zone)?;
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
                own.insist();
                continue;
            }
            match own.after_its_engine(&computer.places) {
                After::Paused => continue,
                After::Another => {
                    // The open view and the list have read the files of the earlier one.
                    let name = own.folder.name();
                    let open = self.open.as_mut();
                    if let Some(open) = open.filter(|open| open.run.source.id == name) {
                        open.run = Watched::new(Source::of_folder(&own.folder), computer);
                        open.sent = None;
                    }
                    if let Some(listing) = &mut self.listing {
                        listing.has_another(&name);
                    }
                    continue;
                }
                After::Over => {}
            }
            let is_refused = own.leave_state_if_refused();
            self.records.extend(own.end(computer));
            // From now on the open view has the note from here: when it ended, and whether it was
            // asked to stop since the last look.
            let name = own.folder.name();
            let open = self.open.as_mut();
            if let Some(open) = open.filter(|open| open.run.source.id == name) {
                if is_refused {
                    // It can have been read without the state that is there now.
                    open.run = Watched::new(Source::of_folder(&own.folder), computer);
                }
                open.run.source.note = Some(own.folder.note.clone());
                // It can have been read as over since the last look, without the time of its end.
                open.is_other = true;
            }
            if let Some(listing) = &mut self.listing {
                listing.read_again(&name);
            }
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
    /// Asks it to stop, and the second time ends it.
    fn ask_to_stop(&mut self) -> Result<(), String> {
        if !self.process.is_there() {
            return Ok(());
        }
        let pid = self.folder.note.pid;
        let mut told = system::ask_to_stop(pid);
        let is_second = self.folder.note.stop_asked || self.folder.note.stop_failed;
        if is_second {
            self.told_twice.get_or_insert_with(Instant::now);
            // `cof` can't be asked on Windows, and neither can an engine that has just started.
            told = told.or_else(|_| system::end_now(pid));
        }
        let again = match is_second {
            true => "",
            false => ". Stop it once more to end it at once",
        };
        let told = told.map_err(|error| format!("Can't stop the run: {error}{again}"));
        // It isn't stopping when it couldn't be asked, but the next time counts as the second.
        match told {
            Ok(()) => self.folder.note.stop_asked = true,
            Err(_) => self.folder.note.stop_failed = true,
        }
        // Without the note only the reason of its end would be missing.
        let _ = self.folder.save();
        told
    }
    /// Tells it again, if it was told twice.
    fn insist(&self) {
        // Two signals that come close together can be one for the engine. It ends its tools too when
        // it hears it again, and leaves them behind when it is killed.
        let pid = self.folder.note.pid;
        let _ = match self.told_twice.map(|told| told.elapsed() >= LAST_WAIT) {
            None => Ok(()),
            Some(false) => system::ask_to_stop(pid),
            Some(true) => system::end_now(pid),
        };
    }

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

    /// Leaves a state for a run that its engine refused before the first step, as osi does: the
    /// history and osi's Runs have it from there. Whether there was one to leave.
    fn leave_state_if_refused(&self) -> bool {
        let RunFolder { path, note } = &self.folder;
        // One that somebody stopped in time wasn't refused.
        if note.stop_asked || !refused::was_refused(path) {
            return false;
        }
        let Some(started) = parse_instant(&note.started_at) else {
            return false;
        };
        let known = note.texts.iter().find(|text| text.used_by.is_empty());
        let known = known.map(|text| text.hash.clone());
        // The document can have been written since, or be gone.
        let copy = copy_in(path, &note.document);
        let start = RefusedStart {
            document: &note.document,
            document_hash: known.or_else(|| hash_of(&note.document, Some(&copy), None)),
            label: note.label.as_deref(),
            folder: path,
            started: started.into(),
        };
        refused::leave_state(&start).is_ok()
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

/// Where a run of *document* starts: in the open *folder*, as in a terminal there, for the project's
/// own config is looked for there; or beside the document, if that is somewhere else.
fn starts_in(document: &Path, folder: Option<&Path>) -> PathBuf {
    let folder = folder.and_then(|folder| whole_path(folder).ok());
    let folder = folder.filter(|folder| document.starts_with(folder));
    folder.unwrap_or_else(|| document.parent().unwrap_or(document).to_path_buf())
}

/// The inputs of the run with this *state*.
fn inputs_in(state: &serde_json::Value) -> RunInputs {
    plan::watched_run_inputs(state, &[]).unwrap_or_default()
}

/// Where the document is, and its text.
fn read_whole(document: &Path) -> Result<(PathBuf, String), String> {
    let shown = document.file_name().unwrap_or(document.as_os_str());
    let shown = shown.to_string_lossy();
    let failed = |error: std::io::Error| format!("Can't read {shown}: {error}");
    let document = whole_path(document).map_err(failed)?;
    let text = std::fs::read_to_string(&document).map_err(failed)?;
    Ok((document, text))
}

fn folder_and_name(document: &Path) -> (&Path, String) {
    let name = document.file_name().unwrap_or(document.as_os_str());
    let folder = document.parent().unwrap_or(document);
    (folder, name.to_string_lossy().into_owned())
}

/// What there is to know of the document at *path* with this *text* and the settings of its *run*,
/// without a look at the disk.
fn inspected(path: &Path, text: &str, run: &ForRun) -> Inspection {
    let (folder, name) = folder_and_name(path);
    document::inspect(folder, &name, text, run.runtime.clone())
}

/// The first error of the document, in the words that are below its line in Write.
fn error_in(path: &Path, text: &str, started_in: &Path, run: &ForRun) -> Option<Problem> {
    let name = path.strip_prefix(started_in).unwrap_or(path);
    let found = document::check(
        started_in,
        &name.to_string_lossy(),
        text,
        run.runtime.clone(),
    );
    let mut problems = found.problems.into_iter();
    problems.find(|problem| problem.severity == Severity::Error)
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::{Receiver, channel};

    use super::*;
    use crate::places::Places;
    use crate::run_folder::Note;
    use crate::run_view::RunStatus;
    use crate::shell::Environment;

    const ID: &str = "20260102T030405-run";
    /// No system gives a process such a number.
    const NOBODY: u32 = 2_000_000_000;

    /// The Studio with one run that it started, whose engine has written nothing.
    struct Desk {
        runs: Runs,
        news: Receiver<News>,
        has_ended: Arc<AtomicBool>,
        _home: tempfile::TempDir,
    }

    impl Desk {
        fn new(pid: u32) -> Self {
            let home = tempfile::tempdir().unwrap();
            let places = Places::new(home.path(), |_| None);
            let folder = RunFolder {
                path: places.studio_state.join("runs").join(ID),
                note: Note {
                    document: home.path().join("document.yml"),
                    engine: EngineName::Cof,
                    pid,
                    started_in: home.path().to_path_buf(),
                    started_at: now_rfc3339(),
                    label: None,
                    stop_asked: false,
                    stop_failed: false,
                    ended_at: None,
                    tried: None,
                    variables: Vec::new(),
                    went_on_in: None,
                    texts: Vec::new(),
                },
            };
            let scan = ("OSI_PROCESS_SCAN".into(), "0".into());
            let computer = Computer {
                places,
                environment: Environment([scan].into()),
            };
            let (tell, news) = channel();
            let utc = chrono::FixedOffset::east_opt(0).unwrap();
            let runs = Runs::new(
                computer,
                SettingsFile::in_home(home.path()),
                utc,
                move |it| {
                    let _ = tell.send(it);
                },
            );
            folder.save().unwrap();
            let has_ended = Arc::new(AtomicBool::new(false));
            runs.shared.state().own.push(Own {
                folder,
                process: Process::Child(Arc::clone(&has_ended)),
                entry: None,
                told_twice: None,
                put_aside: PutAside::default(),
                was_paused: None,
                is_over: false,
            });
            Desk {
                runs,
                news,
                has_ended,
                _home: home,
            }
        }

        /// Does *what* before the runs are looked at again.
        fn at_once(&self, what: impl FnOnce(&mut Own)) {
            what(&mut self.runs.shared.state().own[0]);
            self.runs.shared.wake.notify_all();
        }

        /// The first news that *which* takes.
        fn news<T>(&self, mut which: impl FnMut(News) -> Option<T>) -> T {
            loop {
                let news = self.news.recv_timeout(Duration::from_secs(30));
                if let Some(it) = which(news.expect("nothing more is told")) {
                    return it;
                }
            }
        }

        /// The open run with its first view told.
        fn open(&self) {
            self.runs.open(ID).unwrap();
            let status = self.news(|news| match news {
                News::Run(view) => Some(view.run.status),
                _ => None,
            });
            assert_eq!(status, RunStatus::Starting);
        }
    }

    #[test]
    fn the_open_view_has_what_was_noted_at_the_runs_end() {
        for (stop_asked, status) in [(false, RunStatus::Failed), (true, RunStatus::Stopped)] {
            let desk = Desk::new(NOBODY);
            desk.open();
            desk.at_once(|own| {
                own.folder.note.stop_asked = stop_asked;
                desk.has_ended.store(true, Ordering::Release);
            });
            let run = desk.news(|news| match news {
                News::RunChange(change) => change.run,
                _ => None,
            });
            assert_eq!(run.status, status);
            assert!(run.ended.is_some() && run.time.is_some(), "{run:?}");
        }
    }

    #[test]
    fn a_run_that_ends_between_two_looks_has_its_end() {
        let desk = Desk::new(NOBODY);
        let mut state = desk.runs.shared.state();
        let source = Source::of_folder(&state.own[0].folder);
        state.open = Some(Open {
            run: Watched::new(source, &desk.runs.computer),
            sent: None,
            is_other: false,
        });
        state.listing = Some(Listing::default());
        state.look_after_own();
        // It ends here, in the middle of a look: the open view and the list see it before its end
        // is noted.
        desk.has_ended.store(true, Ordering::Release);
        let Some(News::Run(mut view)) = state.read_open() else {
            panic!("no view");
        };
        let Some(News::Runs(mut list)) = state.read_list() else {
            panic!("no list");
        };
        assert_eq!(view.run.status, RunStatus::Failed);
        state.look_after_own();
        let noted = state.own[0].folder.note.ended_at.clone();
        let Some(News::RunChange(change)) = state.read_open() else {
            panic!("no change");
        };
        view.run = change.run.unwrap();
        assert_eq!(view.run.ended, noted);
        assert!(noted.is_some() && view.run.time.is_some());
        let Some(News::RunsChange(change)) = state.read_list() else {
            panic!("no change in the list");
        };
        list.apply(&change);
        let line = &list.lines[0];
        assert!(line.ended.is_some() && line.time.is_some(), "{line:?}");
        // Nothing more to tell.
        assert_eq!(state.read_open(), None);
    }

    #[test]
    fn a_finished_run_can_be_dismissed_and_a_going_one_cannot() {
        let desk = Desk::new(NOBODY);
        assert!(desk.runs.dismiss(ID).is_err());
        desk.at_once(|_| desk.has_ended.store(true, Ordering::Release));
        while !desk.runs.shared.state().own[0].is_over {
            std::thread::sleep(Duration::from_millis(5));
        }
        let lines = || {
            desk.runs.show_list(true);
            desk.news(|news| match news {
                News::Runs(list) => Some(list.lines.len()),
                _ => None,
            })
        };
        assert_eq!(lines(), 1);
        desk.runs.dismiss(ID).unwrap();
        assert_eq!(lines(), 0);
    }

    #[test]
    fn a_run_that_never_began_can_be_opened_from_the_list() {
        for (stop_asked, status) in [(false, RunStatus::Failed), (true, RunStatus::Stopped)] {
            let desk = Desk::new(NOBODY);
            desk.at_once(|own| {
                own.folder.note.stop_asked = stop_asked;
                desk.has_ended.store(true, Ordering::Release);
            });
            while !desk.runs.shared.state().own[0].is_over {
                std::thread::sleep(Duration::from_millis(5));
            }
            desk.runs.show_list(true);
            let mut list = RunList::default();
            let line = desk.news(|news| {
                match news {
                    News::Runs(whole) => list = whole,
                    News::RunsChange(change) => list.apply(&change),
                    _ => {}
                }
                list.lines.first().cloned()
            });
            assert_eq!((line.id.as_str(), line.status), (ID, status));
            assert!(line.can_open && !line.can_stop);
            assert!(line.ended.is_some() && line.time.is_some(), "{line:?}");
            assert!(desk.runs.open(&line.id).is_ok());
        }
    }

    /// Neither engine writes a state for it, and the Studio can look much later.
    #[test]
    fn a_run_that_was_refused_is_in_the_history_with_its_own_time_and_text() {
        const REPORT: &str = "{\"ok\": false, \"error\": \"promt isn't a type\"}";
        let hash = |text: &str| format!("{:x}", <sha2::Sha256 as sha2::Digest>::digest(text));
        for (text, label) in [("effects: []\n", None), ("effects: [\n", Some("nightly"))] {
            let desk = Desk::new(NOBODY);
            let mut state = desk.runs.shared.state();
            let hour_ago = chrono::Utc::now() - chrono::Duration::hours(1);
            let note = &mut state.own[0].folder.note;
            note.started_at = hour_ago.to_rfc3339();
            note.label = label.map(str::to_string);
            let RunFolder { path, note } = state.own[0].folder.clone();
            std::fs::write(copy_in(&path, &note.document), text).unwrap();
            std::fs::write(&note.document, "effects: [] # another one\n").unwrap();
            let mut printed = std::fs::File::create(path.join("stdout.txt")).unwrap();
            std::io::Write::write_all(&mut printed, REPORT.as_bytes()).unwrap();
            let at = hour_ago + chrono::Duration::seconds(2);
            printed.set_modified(at.into()).unwrap();
            state.open = Some(Open {
                run: Watched::new(Source::of_folder(&state.own[0].folder), &desk.runs.computer),
                sent: None,
                is_other: false,
            });
            desk.has_ended.store(true, Ordering::Release);
            // The open view sees its end before there is a state.
            let Some(News::Run(view)) = state.read_open() else {
                panic!("no view");
            };
            assert_eq!(view.run.status, RunStatus::Failed);
            state.look_after_own();
            let Some(News::RunChange(change)) = state.read_open() else {
                panic!("no change");
            };
            let run = change.run.unwrap();
            assert_eq!(run.status, RunStatus::Failed);
            assert!(run.error.unwrap().contains("promt") && !run.name.is_empty());

            let folder = &desk.runs.computer.places.history;
            let records = history::read_records(folder, &note.document.to_string_lossy());
            let [record] = &records[..] else {
                panic!("{records:?}");
            };
            assert_eq!(record.outcome, history::Outcome::Failed);
            assert_eq!(record.label.as_deref(), label);
            assert_eq!(record.document_hash, Some(hash(text)));
            assert!((1.9..2.1).contains(&record.wall_s), "{record:?}");
            assert_eq!(record.run_dir.as_deref(), path.to_str());
            // osi opens it from there.
            let saved = std::fs::read(path.join("state.json")).unwrap();
            let saved: serde_json::Value = serde_json::from_slice(&saved).unwrap();
            assert_eq!(saved["runtime"]["last_run"]["run_id"], record.run_id);
        }
    }

    /// A run that somebody stopped before it began wasn't refused.
    #[test]
    fn a_run_that_was_stopped_before_it_began_has_no_state() {
        let desk = Desk::new(NOBODY);
        let mut state = desk.runs.shared.state();
        let own = &mut state.own[0];
        own.folder.note.stop_asked = true;
        let printed = own.folder.path.join("stdout.txt");
        std::fs::write(printed, "{\"ok\": false, \"error\": \"interrupted\"}").unwrap();
        assert!(!own.leave_state_if_refused());
        own.folder.note.stop_asked = false;
        assert!(own.leave_state_if_refused());
    }

    #[test]
    fn a_run_that_cannot_be_asked_to_stop_is_ended_the_next_time() {
        let desk = Desk::new(NOBODY);
        let error = desk.runs.stop(ID).unwrap_err();
        assert!(error.contains("once more"), "{error}");
        let note = RunFolder::named(&desk.runs.computer.places, ID)
            .unwrap()
            .note;
        assert!(note.stop_failed && !note.stop_asked);
        // It goes on, and nothing says that it is stopping.
        desk.open();
        assert!(desk.runs.stop(ID).is_err());
        assert!(desk.runs.shared.state().own[0].told_twice.is_some());
    }

    /// `ping` doesn't wait for the event, as `cof` doesn't.
    #[cfg(windows)]
    #[test]
    fn a_program_that_cannot_be_asked_to_stop_is_ended_the_second_time() {
        let mut command = std::process::Command::new("ping");
        command.args(["-n", "60", "127.0.0.1"]);
        command.stdout(std::process::Stdio::null());
        let started = Instant::now();
        let mut child = command.spawn().unwrap();
        let desk = Desk::new(child.id());
        assert!(desk.runs.stop(ID).is_err());
        assert!(child.try_wait().unwrap().is_none());
        desk.runs.stop(ID).unwrap();
        child.wait().unwrap();
        assert!(started.elapsed() < Duration::from_secs(30));
    }

    /// The electricity that the Studio brings, and the runs that it makes. A program is a shell
    /// script here, which Windows can't start.
    #[cfg(unix)]
    mod with_the_studios_electricity {
        use std::os::unix::fs::PermissionsExt;

        use super::*;

        struct Studio {
            home: tempfile::TempDir,
            runs: Runs,
        }

        fn runs(home: &Path) -> Runs {
            let variables = [
                ("PATH".into(), "/usr/bin:/bin".into()),
                ("HOME".into(), home.into()),
                ("OSI_PROCESS_SCAN".into(), "0".into()),
            ];
            let computer = Computer {
                places: Places::new(home, |_| None),
                environment: Environment(variables.into()),
            };
            Runs::new(computer, SettingsFile::in_home(home), LocalZone, |_| {})
        }

        /// A run goes until there is a file `end` in the home folder.
        fn electricity(home: &Path, path: &str, version: &str) -> PathBuf {
            let path = home.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            let script = format!(
                "#!/bin/sh\necho 'electricity {version} (preview)'\n[ \"$1\" = run ] || exit 0\n\
                 while [ ! -e \"$HOME/end\" ]; do sleep 0.02; done\n"
            );
            std::fs::write(&path, script).unwrap();
            std::fs::set_permissions(&path, PermissionsExt::from_mode(0o755)).unwrap();
            path
        }

        impl Studio {
            fn new() -> Self {
                let home = tempfile::tempdir().unwrap();
                let runs = runs(home.path());
                Studio { home, runs }
            }

            fn brings(&self, version: &str) -> PathBuf {
                electricity(self.home.path(), &format!("{version}/electricity"), version)
            }

            fn start(&self) -> String {
                let _ = std::fs::remove_file(self.home.path().join("end"));
                let document = self.home.path().join("hello.yml");
                let text = "effects:\n  - {type: prompt, name: greet, template: Hello}\n";
                std::fs::write(&document, text).unwrap();
                let options = RunOptions::default();
                self.runs.start(&document, None, &[], &options).unwrap()
            }

            /// Which electricity made the run, once it says so.
            fn version_of(&self, run: &str) -> String {
                let places = &self.runs.computer.places;
                wait_for(|| RunFolder::named(places, run)?.printed(&places.home))
            }

            fn end_the_runs(&self) {
                std::fs::write(self.home.path().join("end"), "").unwrap();
                wait_for(|| self.runs.going().is_empty().then_some(()));
            }
        }

        fn wait_for<T>(mut it: impl FnMut() -> Option<T>) -> T {
            let started = Instant::now();
            loop {
                if let Some(it) = it() {
                    return it;
                }
                assert!(
                    started.elapsed() < Duration::from_secs(30),
                    "it never comes"
                );
                std::thread::sleep(Duration::from_millis(10));
            }
        }

        fn version(engines: Engines) -> Option<String> {
            engines.electricity?.version
        }

        #[test]
        fn what_was_just_put_in_place_makes_the_next_run() {
            let studio = Studio::new();
            assert_eq!(studio.runs.engines().electricity, None);
            let report = studio
                .runs
                .look_for_electricity(Some(&studio.brings("0.3.0")));
            assert!(report.news.is_some(), "{report:?}");
            assert_eq!(version(studio.runs.engines()).as_deref(), Some("0.3.0"));
            let run = studio.start();
            assert_eq!(studio.version_of(&run), "electricity 0.3.0 (preview)");
            studio.end_the_runs();
        }

        #[test]
        fn one_that_was_replaced_meanwhile_makes_the_next_run() {
            let studio = Studio::new();
            let home = studio.home.path();
            electricity(home, ".local/bin/electricity", "0.3.0");
            let brought = studio.brings("0.4.0");
            let asked = studio.runs.look_for_electricity(Some(&brought));
            assert!(asked.asks && asked.older.is_some());
            let run = studio.start();
            assert_eq!(studio.version_of(&run), "electricity 0.3.0 (preview)");
            // Not under the run, not even after a yes. The question can be asked again.
            let older = asked.older.unwrap();
            let replace = || {
                let runs = &studio.runs;
                runs.replace_electricity(Some(&brought), &older, true)
            };
            let report = replace();
            assert!(report.problem.is_some() && report.older.is_some() && !report.asks);
            assert_eq!(version(studio.runs.engines()).as_deref(), Some("0.3.0"));
            studio.end_the_runs();
            let report = wait_for(|| Some(replace()).filter(|report| report.news.is_some()));
            assert_eq!(report.line, "electricity 0.4.0 in ~/.local/bin");
            assert_eq!(version(studio.runs.engines()).as_deref(), Some("0.4.0"));
            let run = studio.start();
            assert_eq!(studio.version_of(&run), "electricity 0.4.0 (preview)");
            studio.end_the_runs();
        }

        #[test]
        fn an_update_waits_for_a_run_also_when_the_studio_was_closed_meanwhile() {
            let mut studio = Studio::new();
            studio
                .runs
                .look_for_electricity(Some(&studio.brings("0.3.0")));
            let run = studio.start();
            assert_eq!(studio.version_of(&run), "electricity 0.3.0 (preview)");
            let own = studio.home.path().join(".local/bin/electricity");
            let before = std::fs::read(&own).unwrap();
            // The next Studio brings a newer one, and finds the run going.
            studio.runs = runs(studio.home.path());
            let brought = studio.brings("0.4.0");
            let report = studio.runs.look_for_electricity(Some(&brought));
            assert!(report.waits && report.news.is_none() && !report.asks);
            let line = "electricity 0.3.0 in ~/.local/bin, updated to 0.4.0 when no run goes";
            assert_eq!(report.line, line);
            assert_eq!(std::fs::read(&own).unwrap(), before);
            studio.end_the_runs();
            let look = || studio.runs.look_for_electricity(Some(&brought));
            let report = wait_for(|| Some(look()).filter(|report| !report.waits));
            assert_eq!(report.line, "electricity 0.4.0 in ~/.local/bin");
            assert_eq!(version(studio.runs.engines()).as_deref(), Some("0.4.0"));
        }

        #[test]
        fn a_run_waits_for_the_electricity_that_is_being_put_in_place() {
            let studio = Studio::new();
            let brought = studio.brings("0.3.0");
            std::thread::scope(|scope| {
                let held = studio.runs.hold_electricity();
                let run = scope.spawn(|| studio.start());
                std::thread::sleep(Duration::from_millis(100));
                assert!(!run.is_finished());
                std::fs::create_dir_all(studio.home.path().join(".local/bin")).unwrap();
                let own = studio.home.path().join(".local/bin/electricity");
                std::fs::copy(&brought, own).unwrap();
                drop(held);
                let run = run.join().unwrap();
                assert_eq!(studio.version_of(&run), "electricity 0.3.0 (preview)");
            });
            studio.end_the_runs();
        }
    }
}
