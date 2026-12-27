//! `--until`: the run ends after one step, as a success, ported from
//! `core/stop_after.py`.
//!
//! The list of effects that the step stands in ends with [`VmError::Stopped`]:
//! every container around it is left unfinished and without an error, so
//! `--resume` goes on from there, and every `finally:` runs. Before that, the
//! decision that comes next in the same list is made: the `while` of the loop
//! whose pass ends with the step, or the question of an `if` that follows it.
//!
//! What Python keeps for each thread is kept here only while a step's end is
//! handed from an effect to the list around it, with no `.await` in between, so
//! that no other branch of a tree can take it.

use crate::{Frame, VmError};
use electricity_bytecode::{EffectPath, NodeKind, Op, Region};
use std::cell::Cell;
use std::rc::Rc;

/// The step of `--until`, and whether the run got to it.
#[derive(Debug)]
pub struct StopAfter {
    path: String,
    /// Its value was given with `--set`: it never runs, and the list that it
    /// stands in stops right after it.
    already_set: bool,
    reached: Cell<bool>,
    /// The step has just ended here; false if nothing more is asked.
    ended: Cell<Option<bool>>,
}

impl StopAfter {
    pub fn new(path: String, already_set: bool) -> Rc<Self> {
        Rc::new(StopAfter {
            path,
            already_set,
            reached: Cell::new(already_set),
            ended: Cell::new(None),
        })
    }

    pub fn path(&self) -> &str {
        &self.path
    }

    pub fn reached(&self) -> bool {
        self.reached.get()
    }

    pub(crate) fn already_set(&self) -> bool {
        self.already_set
    }

    /// The effect at *path* ended, well or not.
    pub(crate) fn effect_ended(&self, path: &EffectPath) {
        if self.path == path.to_string() {
            self.reached.set(true);
            self.ended.set(Some(true));
        }
    }

    /// What ran here ended although the step was in it (an absorbed failure, a
    /// tree, a loop's last pass): the list around it stops, and asks nothing
    /// more.
    pub(crate) fn hand_on(&self) {
        self.ended.set(Some(false));
    }

    /// Once: whether the step has just ended here, and if a question that comes
    /// next is asked.
    pub(crate) fn take(&self) -> Option<bool> {
        self.ended.take()
    }
}

/// `core/stop_after.py::RegionStop`: watches one list of effects for the step
/// that the run stops after.
pub(crate) struct RegionStop<'a> {
    stop: Option<&'a StopAfter>,
    /// The step ended in this list; false if nothing more is asked.
    stopping: Option<bool>,
    asked: bool,
}

impl<'a> RegionStop<'a> {
    pub(crate) fn new(frame: &'a Frame) -> Self {
        RegionStop {
            stop: frame.stop_after(),
            stopping: None,
            asked: false,
        }
    }

    pub(crate) fn stopping(&self) -> Option<bool> {
        self.stopping
    }

    /// Before *op*: an error if the run ends here, true if *op* is an `if` that
    /// is asked and goes no further.
    pub(crate) fn only_asks(&mut self, op: &Op) -> Result<bool, VmError> {
        let Some(question_next) = self.stopping else {
            return Ok(false);
        };
        if !op.enabled {
            return Ok(false);
        }
        if question_next && matches!(op.kind, NodeKind::Control(Region::If { .. })) {
            self.asked = true;
            return Ok(true);
        }
        Err(VmError::Stopped)
    }

    /// After *op* ended without an error. *was_set*: it is the one of `--set`.
    pub(crate) fn after(&mut self, was_set: bool) -> Result<(), VmError> {
        if self.asked {
            return Err(VmError::Stopped);
        }
        if let Some(stop) = self.stop {
            if let Some(question_next) = stop.take() {
                self.stopping = Some(question_next);
            } else if was_set && stop.already_set {
                self.stopping = Some(true);
            }
        }
        Ok(())
    }

    /// The list ends with an error of its own: what absorbs it ends the run.
    pub(crate) fn failed(&self) {
        if let Some(stop) = self.stop {
            if stop.take().is_some() || self.stopping.is_some() {
                stop.hand_on();
            }
        }
    }

    pub(crate) fn at_the_end(&self) -> Result<(), VmError> {
        match self.stopping {
            Some(_) => Err(VmError::Stopped),
            None => Ok(()),
        }
    }
}
