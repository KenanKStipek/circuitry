//! One run that is looked at: its files, and whether its engine is still there. From the two comes
//! its status.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime};

use oscilloscope_core::format::ClockZone;
use oscilloscope_core::model::{self, EndedOutcome};
use oscilloscope_core::registry::{Liveness, PidLiveness, RealLiveness, RunEnd};
use oscilloscope_core::{names, system};

use crate::run_folder::{self, Note, RunFolder};
use crate::run_reader::{Computer, RunFiles, RunReader};
use crate::run_view::{Known, Moment, RunStatus};

/// How long an answer about somebody else's process holds: it takes a `ps`.
const ASK_AGAIN: Duration = Duration::from_secs(2);

/// A run without a process that is known goes on while its state is written.
const WRITTEN_LATELY: Duration = Duration::from_secs(60);

/// A run that was found, by whoever started it.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Source {
    /// What the page calls it.
    pub id: String,
    /// What the engine calls it.
    pub run_id: Option<String>,
    pub files: RunFiles,
    pub pid: Option<u32>,
    pub started_at: Option<String>,
    /// What the registry says of its end.
    pub end: Option<RunEnd>,
    /// The Studio started it.
    pub note: Option<Note>,
    /// How many questions its folder says are open, for a run that was found by them.
    pub asks: u32,
}

impl Source {
    pub fn of_folder(run: &RunFolder) -> Self {
        Source {
            id: run.name(),
            run_id: run.run_id(),
            files: run.files(),
            pid: Some(run.note.pid),
            started_at: Some(run.note.started_at.clone()),
            end: None,
            note: Some(run.note.clone()),
            asks: 0,
        }
    }

    /// It has written no files that anybody knows of.
    pub fn is_known_by_its_questions(&self) -> bool {
        self.asks > 0 && !crate::run_list::has_files(&self.files)
    }
}

/// Whether an engine's process is still there.
#[derive(Debug, Clone)]
pub enum Process {
    /// The Studio started it, and a thread waits for its end.
    Child(Arc<AtomicBool>),
    /// It was started by somebody else, or at an earlier start of the Studio.
    Other {
        pid: u32,
        /// It has this in its command line, if that can be seen: another engine can have got the
        /// number of one that is gone.
        with: Option<String>,
        asked: Option<(Instant, bool)>,
    },
}

impl Process {
    pub fn other(pid: u32, with: Option<String>) -> Self {
        Process::Other {
            pid,
            with,
            asked: None,
        }
    }

    pub fn is_there(&mut self) -> bool {
        let (pid, with, asked) = match self {
            Process::Child(has_ended) => return !has_ended.load(Ordering::Acquire),
            Process::Other { pid, with, asked } => (*pid, with, asked),
        };
        if !system::is_running(pid) {
            return false;
        }
        match asked {
            Some((at, answer)) if at.elapsed() < ASK_AGAIN => *answer,
            _ => {
                let answer = is_the_engine(pid, with.as_deref());
                *asked = Some((Instant::now(), answer));
                answer
            }
        }
    }
}

fn is_the_engine(pid: u32, with: Option<&str>) -> bool {
    #[cfg(unix)]
    if let Some(with) = with
        && let Ok(output) = oscilloscope_core::registry::liveness_ps_command(pid).output()
        && output.status.success()
    {
        return String::from_utf8_lossy(&output.stdout).contains(with);
    }
    #[cfg(windows)]
    let _ = with;
    let answer = RealLiveness.check(pid);
    matches!(answer, PidLiveness::Alive | PidLiveness::Unknown)
}

/// A run that is read while somebody looks at it.
pub struct Watched {
    pub source: Source,
    pub reader: RunReader,
    process: Option<Process>,
    pub status: RunStatus,
    /// Why it failed, as the engine printed it: a run that never began has no other place for it.
    error: Option<String>,
}

impl Watched {
    pub fn new(source: Source, computer: &Arc<Computer>) -> Self {
        Watched {
            reader: RunReader::new(source.files.clone(), Arc::clone(computer)),
            process: None,
            status: RunStatus::Starting,
            error: None,
            source,
        }
    }

    /// Nothing about it changes any more.
    pub fn is_over(&self) -> bool {
        self.reader.is_whole() && !self.status.is_going()
    }

    /// Reads what is new, and says whether anything about the run is different. *own* is the process
    /// and the note of a run that the Studio started and that still goes.
    pub fn read(&mut self, own: Option<(&mut Process, &Note)>) -> bool {
        if self.is_over() {
            return false;
        }
        let is_there = match own {
            Some((process, note)) => {
                self.source.note = Some(note.clone());
                process.is_there()
            }
            None => self.is_somebody_elses_there(),
        };
        let is_new = self.reader.read(is_there);
        let status = self.status_now(is_there);
        let is_other = status != self.status;
        self.status = status;
        if status == RunStatus::Failed && self.error.is_none() {
            let folder = self.reader.files.folder.clone();
            let note = self.source.note.clone();
            let folder = folder
                .zip(note)
                .map(|(path, note)| RunFolder { path, note });
            self.error = folder.and_then(|folder| folder.printed());
        }
        is_new || is_other
    }

    fn is_somebody_elses_there(&mut self) -> bool {
        let note = self.source.note.as_ref();
        if self.source.end.is_some() || note.is_some_and(|note| note.ended_at.is_some()) {
            return false;
        }
        if self.source.is_known_by_its_questions() {
            // Its folder is looked at each second, and it isn't there without its run.
            return true;
        }
        if self.process.is_none() {
            let said = self.reader.model.run_start_pid();
            let pid = self.source.pid.or(said.and_then(|pid| pid.try_into().ok()));
            self.process = pid.map(|pid| Process::other(pid, None));
        }
        match &mut self.process {
            Some(process) => process.is_there(),
            None => is_written_lately(&self.reader.files.live_state),
        }
    }

    fn status_now(&self, is_there: bool) -> RunStatus {
        let note = self.source.note.as_ref();
        let stop_asked = note.is_some_and(|note| note.stop_asked);
        let model = &self.reader.model;
        if let Some(ok) = model.run_end_ok() {
            return match (ok, model.run_end_signal()) {
                (true, _) => RunStatus::Ended,
                (false, Some(_)) => RunStatus::Stopped,
                (false, None) => RunStatus::Failed,
            };
        }
        let state = self.reader.state.as_ref();
        if let Some(state) = state.filter(|state| model::run_ended(state)) {
            return match model::ended_outcome(state) {
                EndedOutcome::Ok => RunStatus::Ended,
                EndedOutcome::Cancelled => RunStatus::Stopped,
                EndedOutcome::Failed => RunStatus::Failed,
            };
        }
        let has_begun = state.is_some() || model.run_start_id().is_some();
        match (is_there, stop_asked, has_begun) {
            (true, true, _) => RunStatus::Stopping,
            (true, false, true) => RunStatus::Running,
            (true, false, false) => RunStatus::Starting,
            (false, true, _) => RunStatus::Stopped,
            (false, false, true) => RunStatus::Lost,
            // The engine read the document and refused it.
            (false, false, false) => RunStatus::Failed,
        }
    }

    pub fn known(&self, name: Option<String>) -> Known {
        let note = self.source.note.as_ref();
        let ended = self.source.end.as_ref().map(|end| end.ended_at.clone());
        Known {
            id: self.source.id.clone(),
            name: name
                .or_else(|| names::display_name(self.label().as_deref(), self.run_id()))
                .unwrap_or_default(),
            status: self.status,
            error: self.error.clone(),
            started: self.source.started_at.clone(),
            ended: ended.or_else(|| note?.ended_at.clone()),
        }
    }

    pub fn label(&self) -> Option<String> {
        let model = &self.reader.model;
        let in_state = || {
            let state = self.reader.state.as_ref()?;
            state.pointer("/runtime/last_run/label")?.as_str()
        };
        let label = model.run_start_label().or_else(in_state);
        let label = label.or(self.reader.files.label.as_deref())?;
        names::clean_label(label)
    }

    pub fn run_id(&self) -> Option<&str> {
        self.reader.run_id().or(self.source.run_id.as_deref())
    }

    pub fn moment<'a>(
        &'a mut self,
        known: &'a Known,
        zone: &'a dyn ClockZone,
        now: &str,
    ) -> Moment<'a> {
        Moment::new(&mut self.reader, known, zone, now)
    }
}

fn is_written_lately(file: &Path) -> bool {
    let written = std::fs::metadata(file).and_then(|about| about.modified());
    let age = written
        .ok()
        .and_then(|at| SystemTime::now().duration_since(at).ok());
    age.is_some_and(|age| age < WRITTEN_LATELY)
}

/// The files of the run that somebody chose: its folder, or one of the files in it.
pub fn chosen(path: &Path) -> Result<RunFiles, String> {
    let folder = match path.is_dir() {
        true => path,
        false => path.parent().unwrap_or(path),
    };
    let files = RunFiles::in_folder(folder);
    let is_usual = [&files.live_state, &files.state, &files.events].contains(&&path.to_path_buf());
    let files = if path.is_dir() || is_usual {
        files
    // With a name of its own, nothing beside it has to belong to it.
    } else if path.extension().is_some_and(|it| it == "jsonl") {
        RunFiles {
            events: path.to_path_buf(),
            ..RunFiles::default()
        }
    } else {
        RunFiles {
            live_state: path.to_path_buf(),
            state: path.to_path_buf(),
            ..RunFiles::default()
        }
    };
    let is_state = |file: &Path| {
        let state = std::fs::read(file).ok();
        let state = state.and_then(|it| serde_json::from_slice::<serde_json::Value>(&it).ok());
        state.is_some_and(|state| state.pointer("/runtime/last_run").is_some())
    };
    let is_run = is_state(&files.state)
        || is_state(&files.live_state)
        || run_folder::run_id_in(&files.events).is_some();
    is_run.then_some(files).ok_or_else(|| {
        let name = path.file_name().unwrap_or(path.as_os_str());
        format!("{} isn't a run", name.to_string_lossy())
    })
}
