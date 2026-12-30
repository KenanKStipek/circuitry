//! The state of a run, kept beside its open questions (`ask/kept_state.py`).
//!
//! When the computer restarts, or the run is killed, `state.json` in the folder of its
//! questions ([`crate::folder`]) is what another run goes on from. It has the text that
//! `--live-state` writes. Whatever the run hands over is in it before another step begins,
//! and as soon as all of the run waits, so that nothing is done twice. What isn't handed
//! over for this is named where it changes: a mark that somebody forgets there costs a
//! little time, and never a step.

use crate::folder::{STATE, put_text, unlink};
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;

/// Whoever starts the run gives the text of its state, and says when it has changed
/// ([`KeptState::state_changed`]) and when it can be read ([`KeptState::write_what_is_new`]).
pub struct KeptState {
    /// None for a state that no JSON can have.
    text: Box<dyn Fn() -> Option<String>>,
    on_failure: Box<dyn Fn(String)>,
    /// If something has changed that isn't in the file.
    is_new: Cell<bool>,
    is_written: Cell<bool>,
    has_failed: Cell<bool>,
    folder: RefCell<Option<PathBuf>>,
    open_questions: Cell<usize>,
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
}

impl Drop for Beside {
    fn drop(&mut self) {
        let kept = &self.0;
        kept.open_questions.set(kept.open_questions.get() - 1);
        if kept.open_questions.get() == 0 && !kept.until_the_end.get() {
            kept.remove();
        }
    }
}

impl KeptState {
    pub fn new(
        text: impl Fn() -> Option<String> + 'static,
        on_failure: impl Fn(String) + 'static,
    ) -> Self {
        KeptState {
            text: Box::new(text),
            on_failure: Box::new(on_failure),
            is_new: Cell::new(true),
            is_written: Cell::new(false),
            has_failed: Cell::new(false),
            folder: RefCell::new(None),
            open_questions: Cell::new(0),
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

    /// The run has ended.
    pub(crate) fn close(&self) {
        self.remove();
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
        let is_wanted = self.open_questions.get() > 0 || self.until_the_end.get();
        let is_there = self.is_written.get() && !self.is_new.get();
        if !is_wanted || is_there || self.has_failed.get() {
            return;
        }
        let written = match (&*self.folder.borrow(), (self.text)()) {
            (None, _) => return,
            (Some(_), None) => Err("it has a value that JSON can't have".to_string()),
            (Some(folder), Some(text)) => {
                put_text(folder, STATE, text).map_err(|err| err.to_string())
            }
        };
        self.is_new.set(false);
        self.is_written.set(written.is_ok());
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_is_there_as_long_as_a_question_is_open_and_written_only_when_it_has_changed() {
        let base = std::env::temp_dir().join("e-ask-");
        let folder = electricity_platform::private_files::temp_dir(&base).unwrap();
        let file = folder.join(STATE);
        let written = Rc::new(Cell::new(0));
        let warnings = Rc::new(RefCell::new(Vec::new()));
        let (count, said) = (Rc::clone(&written), Rc::clone(&warnings));
        let text = move || {
            count.set(count.get() + 1);
            Some(count.get().to_string())
        };
        let kept = Rc::new(KeptState::new(text, move |why| said.borrow_mut().push(why)));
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
