//! A run that was put aside while it waited for a person, by a restart of the computer for example, goes
//! on: the Studio starts it again, and from then on it is one of its own.

use electricity_ask::folder::{self, WaitingRun};
use oscilloscope_core::asking_runs::{AskingRun, TakesOver, live_state_of, takes_over};

use super::*;
use crate::places::Places;
use crate::questions::{self, engine_for, paused_run};

/// How long an engine may take until its run has begun. One that takes longer is shown all the same.
const BEGINS_WITHIN: Duration = Duration::from_secs(30);

/// What becomes of a run that the Studio started when its engine is gone.
pub(super) enum After {
    Over,
    /// It waits until somebody goes on with it.
    Paused,
    /// Somebody goes on with it in the same files, as `cof answer` does.
    Another,
}

impl Runs {
    /// Why *run* can't go on, as far as that shows without starting it.
    pub(super) fn why_not(&self, run: &WaitingRun) -> Result<(), String> {
        let chosen = self.shared.state().settings.electricity();
        let why = questions::why_not(run, &self.computer, chosen.as_deref());
        why.map_or(Ok(()), |why| Err(format!("This run can't go on: {why}")))
    }

    fn paused(&self, run_id: &str) -> Result<WaitingRun, String> {
        let run = paused_run(&self.computer.places, run_id);
        run.ok_or_else(|| folder::goes_on_already().to_string())
    }

    /// Starts the paused run *run_id* again, which has its answers. Answers with the new run's id as soon
    /// as that has begun. If it doesn't, everything is as it was.
    pub fn go_on_with(&self, run_id: &str) -> Result<String, String> {
        let one = self.going_on.lock();
        let _one = one.unwrap_or_else(PoisonError::into_inner);
        let run = &self.paused(run_id)?;
        self.why_not(run)?;
        let chosen = self.shared.state().settings.electricity();
        let name = engine_for(run, &self.computer, chosen.as_deref())?;
        let held = (name == EngineName::Electricity).then(|| self.hold_electricity());
        let engine = self.usable(name, self.engine(name))?;
        let about = AskingRun::of(run);
        let document = about.document.clone().unwrap_or_default();
        let text = read_whole(&document)?.1;
        let Computer {
            places,
            environment,
        } = &*self.computer;
        let its = about.live_state.as_deref();
        let its = its.and_then(|live_state| run_folder::own_name(places, live_state));
        let its = its.and_then(|name| RunFolder::named(places, &name));
        let state = about.live_state.as_ref();
        let state = state.and_then(|state| std::fs::read(state).ok());
        let state = state.and_then(|state| serde_json::from_slice(&state).ok());
        let inputs = inputs_in(&state.unwrap_or_default());
        let variables = its.as_ref().map(|its| its.note.variables.clone());
        let launch = Launch {
            document: &document,
            text: &text,
            started_in: &about.works_in,
            inputs: &[],
            label: about.label.as_deref(),
            engine: &engine,
            from: None,
            texts: TextsAtStart::of(&self.computer, &document, &about.works_in, &inputs),
            model: None,
            variables: variables.unwrap_or_default(),
            goes_on_with: Some(&about.run_id),
            tried: None,
        };
        let (folder, mut child) = RunFolder::launch(places, environment, &launch)?;
        drop(held);
        let live_state = folder.files().live_state;
        let has_ended = || !matches!(child.try_wait(), Ok(None));
        let questions = Some(places.questions.as_path());
        match takes_over(questions, run_id, &live_state, BEGINS_WITHIN, has_ended) {
            TakesOver::No => {
                let why = folder.printed(&places.home);
                let _ = std::fs::remove_dir_all(&folder.path);
                return Err(why.unwrap_or_else(|| "it gave no reason".to_string()));
            }
            TakesOver::Yes(other) => {
                if let Some(its) = its {
                    self.has_gone_on(&its.name(), other);
                }
            }
            // It can still fail, or somebody else be faster. Its end is looked at as every other's.
            TakesOver::NotYet => {}
        }
        Ok(self.look_after(folder, child, false))
    }

    /// The Studio's run *name* went on in the run that the engine calls *other*.
    fn has_gone_on(&self, name: &str, other: String) {
        let mut state = self.shared.state();
        let mut own = state.own.iter_mut();
        if let Some(own) = own.find(|own| own.folder.name() == name) {
            own.folder.note.went_on_in = Some(other);
            // Its end is noted at the next look, and this with it.
            let _ = own.folder.save();
        }
    }

    /// Removes a paused run, with its questions: nobody goes on with it any more.
    pub fn forget(&self, run_id: &str) -> Result<(), String> {
        let run = self.paused(run_id)?;
        folder::forget(&run).map_err(|error| error.to_string())?;
        let mut state = self.shared.state();
        for own in state.own.iter_mut().filter(|own| !own.is_over) {
            if own.folder.run_id().as_deref() == Some(run_id) {
                own.folder.note.stop_asked = true;
            }
        }
        state.asking.look_now();
        state.look_now();
        drop(state);
        self.shared.wake.notify_all();
        Ok(())
    }
}

impl Own {
    pub(super) fn after_its_engine(&mut self, places: &Places) -> After {
        let events = self.folder.files().events;
        let written_by = run_folder::run_id_in(&events);
        if self.folder.note.went_on_in.is_some() {
            return After::Over;
        }
        // Whoever goes on with a paused run empties the file before its own first line is there.
        let Some(run_id) = written_by.or_else(|| self.was_paused.clone()) else {
            return After::Over;
        };
        let pid = run_folder::pid_in(&events);
        let pid = pid.filter(|pid| *pid != self.folder.note.pid);
        let is_another = self.was_paused.as_ref().is_some_and(|was| *was != run_id);
        // It can have begun while the Studio was closed.
        let is_there = |pid| Process::other(pid, None).is_there();
        if let Some(pid) = pid.filter(|pid| is_another || is_there(*pid)) {
            self.goes_on_in_its_files(pid);
            return After::Another;
        }
        if self.put_aside.is_dying(places, &run_id) {
            // Somebody can have emptied its file before the next look, to go on with it.
            self.was_paused = Some(run_id);
            return After::Paused;
        }
        let is_paused = self.put_aside.is_paused(places, &run_id);
        if self.folder.note.stop_asked {
            // It was ended while it waited, for it couldn't be asked: it isn't meant to go on.
            if let Some(run) = is_paused.then(|| paused_run(places, &run_id)).flatten() {
                let _ = folder::forget(&run);
            }
            return After::Over;
        }
        if is_paused {
            self.was_paused = Some(run_id);
            return After::Paused;
        }
        if self.put_aside.went_on_in.is_some() && self.goes_on_here(places, &run_id) {
            return After::Paused;
        }
        // It can have begun here and have ended since the file was read above.
        if run_folder::run_id_in(&events).is_some_and(|now| now != run_id) {
            return After::Paused;
        }
        self.folder.note.went_on_in = self.put_aside.went_on_in.clone();
        After::Over
    }

    /// Whether the run that has just taken over *run_id* is about to write to the files here.
    fn goes_on_here(&self, places: &Places, run_id: &str) -> bool {
        let about = folder::went_on_in(&places.questions, run_id);
        let live_state = about.as_ref().and_then(live_state_of);
        live_state == Some(self.folder.files().live_state)
    }

    /// The run in this folder is another one now, with the process *pid*.
    fn goes_on_in_its_files(&mut self, pid: u32) {
        self.folder.note.pid = pid;
        let _ = self.folder.save();
        self.process = Process::other(pid, None);
        self.entry = None;
        self.was_paused = None;
        self.put_aside = PutAside::default();
    }
}
