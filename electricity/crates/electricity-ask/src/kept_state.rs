//! The state of a run, kept beside its open questions (`ask/kept_state.py`).
//!
//! When the computer restarts, or the run is killed, `state.json` in the folder of its
//! questions ([`crate::folder`]) is what another run goes on from. It has the text that
//! `--live-state` writes. Whatever the run hands over is in it before another step begins,
//! and as soon as all of the run waits, so that nothing is done twice. What isn't handed
//! over for this is named where it changes: a mark that somebody forgets there costs a
//! little time, and never a step.
//!
//! A question that was answered goes with the first state that has the end of its step
//! ([`Beside::goes_with_its_end`]). So a run that dies in between has one or the other.

use crate::folder::{STATE, WaitingQuestion, put_text, remove_question, unlink};
use electricity_value::{Dict, Value};
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;

/// Whoever starts the run gives its state, and says when it has changed
/// ([`KeptState::state_changed`]) and when it can be read ([`KeptState::write_what_is_new`]).
pub struct KeptState {
    state: Box<dyn Fn() -> Value>,
    /// None for a state that no JSON can have.
    as_text: fn(&Value) -> Option<String>,
    on_failure: Box<dyn Fn(String)>,
    /// If something has changed that isn't in the file.
    is_new: Cell<bool>,
    is_written: Cell<bool>,
    has_failed: Cell<bool>,
    folder: RefCell<Option<PathBuf>>,
    open_questions: Cell<usize>,
    /// These have their answers, and the file doesn't have the end of their steps yet.
    answered: RefCell<Vec<WaitingQuestion>>,
    until_the_end: Cell<bool>,
}

impl std::fmt::Debug for KeptState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("KeptState").finish_non_exhaustive()
    }
}

/// The state is beside a question until this is dropped.
#[derive(Debug)]
pub(crate) struct Beside(Rc<KeptState>);

impl Beside {
    pub(crate) fn is_there(&self) -> bool {
        self.0.is_written.get()
    }

    /// *question* has its answer, and is removed with the first state that has the end of
    /// its step; at once if none is saved.
    pub(crate) fn goes_with_its_end(&self, question: WaitingQuestion) {
        match self.is_there() {
            true => self.0.answered.borrow_mut().push(question),
            false => remove_question(&question.folder),
        }
    }
}

impl Drop for Beside {
    fn drop(&mut self) {
        let kept = &self.0;
        kept.open_questions.set(kept.open_questions.get() - 1);
        if !kept.is_needed() {
            kept.remove();
        }
    }
}

impl KeptState {
    pub fn new(
        state: impl Fn() -> Value + 'static,
        as_text: fn(&Value) -> Option<String>,
        on_failure: impl Fn(String) + 'static,
    ) -> Self {
        KeptState {
            state: Box::new(state),
            as_text,
            on_failure: Box::new(on_failure),
            is_new: Cell::new(true),
            is_written: Cell::new(false),
            has_failed: Cell::new(false),
            folder: RefCell::new(None),
            open_questions: Cell::new(0),
            answered: RefCell::default(),
            until_the_end: Cell::new(false),
        }
    }

    pub fn state_changed(&self) {
        self.is_new.set(true);
    }

    /// For a run that goes on, whose `state.json` is there already.
    pub(crate) fn keep_until_the_end(&self, folder: &Path) {
        self.until_the_end.set(true);
        *self.folder.borrow_mut() = Some(folder.to_path_buf());
        self.write_what_is_new();
    }

    /// The state is there from now on, if that is possible.
    pub(crate) fn open_question(self: &Rc<Self>, folder: &Path) -> Beside {
        self.open_questions.set(self.open_questions.get() + 1);
        *self.folder.borrow_mut() = Some(folder.to_path_buf());
        self.write_what_is_new();
        Beside(Rc::clone(self))
    }

    /// Whether the step that asked *question* has ended, as far as the state says.
    pub(crate) fn has_the_end_of(&self, question: &WaitingQuestion) -> bool {
        has_the_end_of(&(self.state)(), question)
    }

    fn is_needed(&self) -> bool {
        self.open_questions.get() > 0
            || self.until_the_end.get()
            || !self.answered.borrow().is_empty()
    }

    /// Those that have ended in what was written, or all if there is nothing.
    fn remove_answered(&self, written: Option<&Value>) {
        self.answered.borrow_mut().retain(|question| {
            let stays = written.is_some_and(|state| !has_the_end_of(state, question));
            if !stays {
                remove_question(&question.folder);
            }
            stays
        });
    }

    /// The run has ended.
    pub(crate) fn close(&self) {
        self.remove();
        self.remove_answered(None);
        *self.folder.borrow_mut() = None;
    }

    fn remove(&self) {
        if let Some(folder) = &*self.folder.borrow() {
            unlink(&folder.join(STATE));
        }
        self.is_written.set(false);
    }

    /// Between two steps, or while all of them wait: nothing may be writing to the state.
    pub fn write_what_is_new(&self) {
        let is_there = self.is_written.get() && !self.is_new.get();
        if !self.is_needed() || is_there || self.has_failed.get() {
            return;
        }
        let state = (self.state)();
        let written = match (&*self.folder.borrow(), (self.as_text)(&state)) {
            (None, _) => return,
            (Some(_), None) => Err("it has a value that JSON can't have".to_string()),
            (Some(folder), Some(text)) => {
                put_text(folder, STATE, text).map_err(|err| err.to_string())
            }
        };
        self.is_new.set(false);
        self.is_written.set(written.is_ok());
        self.remove_answered(written.is_ok().then_some(&state));
        if !self.is_needed() {
            self.remove();
        }
        if let Err(why) = written {
            // An old one would have a later run do again what is done.
            self.remove();
            self.has_failed.set(true);
            (self.on_failure)(format!(
                "The state of this run can't be saved beside its question, so the question \
                 won't outlive a restart of the computer: {why}"
            ));
        }
    }
}

fn has_the_end_of(state: &Value, question: &WaitingQuestion) -> bool {
    fn get<'a>(of: &'a Dict, key: &str) -> Option<&'a Value> {
        of.get(&Value::from(key))
    }
    let path = get(&question.data, "path").and_then(Value::as_str);
    let mut names = path.unwrap_or_default().split('.');
    let node = names.try_fold(state, |node, name| get(node.as_dict()?, name));
    let meta = node
        .and_then(|node| get(node.as_dict()?, "meta"))
        .and_then(Value::as_dict);
    let Some(meta) = meta else { return false };
    let is_set = |key| get(meta, key).is_some_and(|value| !value.is_none());
    is_set("completed_at")
        && match get(meta, "question").and_then(Value::as_dict) {
            // The answer didn't help.
            None => is_set("error"),
            // Two branches can have a step at the same path.
            Some(asked) => get(asked, "id") == get(&question.data, "id"),
        }
}

#[cfg(test)]
mod tests {
    use super::*;
    use electricity_json::WriteMode;

    #[test]
    fn a_question_that_was_answered_goes_with_the_first_state_that_has_the_end_of_its_step() {
        let base = std::env::temp_dir().join("e-ask-");
        let folder = electricity_platform::private_files::temp_dir(&base).unwrap();
        let read = |text: &str| electricity_json::loads(text).unwrap();
        let state = Rc::new(RefCell::new(read(r#"{"prime": {}}"#)));
        let shared = Rc::clone(&state);
        let as_text = |state: &Value| electricity_json::dumps(state, WriteMode::COMPACT).ok();
        let kept = Rc::new(KeptState::new(
            move || shared.borrow().clone(),
            as_text,
            |_| {},
        ));
        let becomes = |node: &str| {
            *state.borrow_mut() = read(&format!(r#"{{"prime": {{"a": {{"go": {node}}}}}}}"#));
            kept.state_changed();
            kept.write_what_is_new();
        };
        let answered = |number: u32| {
            let own = folder.join(format!(".{number}"));
            std::fs::create_dir(&own).unwrap();
            std::fs::write(own.join("answer.json"), "{}").unwrap();
            let data = format!(r#"{{"id": "run-1/{number}", "path": "prime.a.go"}}"#);
            let data = read(&data).as_dict().unwrap().clone();
            WaitingQuestion {
                folder: own,
                data,
                is_paused: false,
            }
        };
        let file = folder.join(STATE);

        let first = answered(1);
        let open = kept.open_question(&folder);
        open.goes_with_its_end(first.clone());
        drop(open);
        // Not with a state that says nothing of its end, nor with the end of another one.
        becomes(r#"{"meta": {"completed_at": null, "question": {"id": "run-1/1"}}}"#);
        becomes(r#"{"meta": {"completed_at": "now", "question": {"id": "run-1/2"}}}"#);
        assert!(first.folder.exists() && file.exists());
        becomes(r#"{"meta": {"completed_at": "now", "question": {"id": "run-1/1"}}}"#);
        assert!(!first.folder.exists());
        // No question is open, and nobody goes on with this run.
        assert!(!file.exists());

        // The step has failed with its answer.
        let second = answered(2);
        kept.open_question(&folder)
            .goes_with_its_end(second.clone());
        becomes(r#"{"meta": {"completed_at": "now", "error": "it can't be taken"}}"#);
        assert!(!second.folder.exists());

        // Where no state can be saved, nothing goes on, and nobody needs the answer.
        let third = answered(3);
        kept.open_question(&folder).goes_with_its_end(third.clone());
        std::fs::remove_file(&file).unwrap();
        std::fs::create_dir(&file).unwrap();
        becomes("{}");
        assert!(!third.folder.exists());
        let fourth = answered(4);
        kept.open_question(&folder)
            .goes_with_its_end(fourth.clone());
        assert!(!fourth.folder.exists());
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn it_is_there_as_long_as_a_question_is_open_and_written_only_when_it_has_changed() {
        let base = std::env::temp_dir().join("e-ask-");
        let folder = electricity_platform::private_files::temp_dir(&base).unwrap();
        let file = folder.join(STATE);
        let written = Rc::new(Cell::new(0));
        let warnings = Rc::new(RefCell::new(Vec::new()));
        let (count, said) = (Rc::clone(&written), Rc::clone(&warnings));
        let state = move || {
            count.set(count.get() + 1);
            Value::from(count.get())
        };
        let as_text = |state: &Value| electricity_json::dumps(state, WriteMode::COMPACT).ok();
        let kept = Rc::new(KeptState::new(state, as_text, move |why| {
            said.borrow_mut().push(why)
        }));
        kept.state_changed();
        kept.write_what_is_new();
        assert_eq!(written.get(), 0);

        let first = kept.open_question(&folder);
        assert!(first.is_there() && file.exists());
        let second = kept.open_question(&folder);
        kept.write_what_is_new();
        assert_eq!(written.get(), 1);
        kept.state_changed();
        kept.write_what_is_new();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "2");
        drop(first);
        assert!(file.exists());
        drop(second);
        assert!(!file.exists());

        // A run that goes on keeps it to its end.
        kept.keep_until_the_end(&folder);
        drop(kept.open_question(&folder));
        assert!(file.exists());
        kept.close();
        assert!(!file.exists());

        // Nothing can be put in the place of a folder.
        std::fs::create_dir(&file).unwrap();
        for _ in 0..2 {
            assert!(!kept.open_question(&folder).is_there());
            kept.state_changed();
        }
        assert_eq!(warnings.borrow().len(), 1);
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
