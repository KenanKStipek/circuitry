//! What a container is told about the state that it finds, ported from
//! `core/resume.py`'s own `Resume`, `Cursor` and `RegionResume`.

use std::rc::Rc;

/// `core/resume.py::Resume`.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Resume {
    /// It runs from its start.
    #[default]
    No,
    /// `--resume`: each node says whether it finished.
    Saved,
    /// The same for a run that goes on after a restart, where another one was killed
    /// (`core/resume.py::AFTER_RESTART_KEY`). Nobody has asked for another try, so what
    /// had ended with an error counts as finished, too, and its failure is handed on
    /// (`super::ended`). It has the time at which this try began: what had failed earlier
    /// has to be done again, and the run hadn't got to it.
    AfterRestart(Rc<str>),
    /// `--from`: the place says what is reused, and nothing is asked.
    At(Cursor),
    /// The effect itself is reused as it was recorded. Only `execute_op` is
    /// ever told this.
    Reused,
}

/// One container on the way to the step that a run starts from. The form of
/// `core/rewind.py`, whose docstring says what each one means.
#[derive(Clone, Debug, PartialEq)]
pub enum Level {
    Effect {
        at: usize,
        /// The effect's value was set, so it counts as finished.
        done: bool,
        /// The other branches of a `flow: tree` group that are reused.
        keep: Option<Vec<usize>>,
    },
    Branch {
        then: bool,
    },
    Pass {
        pass: u32,
        keep: Option<Vec<u32>>,
    },
    Child {
        sha256: Option<String>,
    },
    Iteration {
        iteration: u32,
        planning: bool,
    },
}

/// Where a run begins that starts from a step of an earlier one: one level for
/// each container on the way, outermost first. Never empty.
#[derive(Clone, Debug, PartialEq)]
pub struct Cursor {
    levels: Rc<[Level]>,
    depth: usize,
}

impl Cursor {
    pub fn new(levels: Vec<Level>) -> Option<Self> {
        (!levels.is_empty()).then(|| Cursor {
            levels: levels.into(),
            depth: 0,
        })
    }

    pub(crate) fn level(&self) -> &Level {
        &self.levels[self.depth]
    }

    /// What the next container on the way is told.
    pub(crate) fn rest(&self) -> Resume {
        if self.depth + 1 == self.levels.len() {
            return Resume::No;
        }
        Resume::At(Cursor {
            levels: self.levels.clone(),
            depth: self.depth + 1,
        })
    }
}

impl Resume {
    pub fn is_saved(&self) -> bool {
        matches!(self, Resume::Saved | Resume::AfterRestart(_))
    }

    pub(crate) fn is_after_restart(&self) -> bool {
        self.try_since().is_some()
    }

    /// `core/resume.py::try_since`.
    pub fn try_since(&self) -> Option<&str> {
        match self {
            Resume::AfterRestart(since) => Some(since),
            _ => None,
        }
    }

    pub(crate) fn placed(&self) -> Option<&Cursor> {
        match self {
            Resume::At(cursor) => Some(cursor),
            Resume::No | Resume::Saved | Resume::AfterRestart(_) | Resume::Reused => None,
        }
    }
}

/// `core/resume.py::RegionResume`: which effects of one list are reused, those
/// of a chain, a tree, a branch or a pass's body. The one place that says it for
/// all of them.
pub(crate) struct RegionResume(Resume);

impl RegionResume {
    pub(crate) fn new(resume: Resume) -> Self {
        RegionResume(resume)
    }

    /// The effect that the run begins at, and whether its value was set.
    fn at(&self) -> Option<(usize, bool, Option<&[usize]>)> {
        match self.0.placed()?.level() {
            Level::Effect { at, done, keep } => Some((*at, *done, keep.as_deref())),
            level => unreachable!("a list of effects was given {level:?}"),
        }
    }

    /// The effect whose value was set, which counts as finished.
    pub(crate) fn set_at(&self) -> Option<usize> {
        self.at().filter(|(_, done, _)| *done).map(|(at, ..)| at)
    }

    /// What effect *index* is told.
    pub(crate) fn goes_into(&self, index: usize) -> Resume {
        let Some((at, done, keep)) = self.at() else {
            return self.0.clone();
        };
        let before = keep.map_or(index < at, |keep| keep.contains(&index));
        if before || (done && index == at) {
            Resume::Reused
        } else if index == at {
            self.0.placed().map_or(Resume::No, Cursor::rest)
        } else {
            Resume::No
        }
    }

    /// Whether each node is still asked if it finished.
    pub(crate) fn asks_nodes(&self) -> bool {
        self.0.is_saved()
    }

    /// An effect ran, so what is saved of the later ones is stale.
    pub(crate) fn ran(&mut self) {
        if self.0.is_saved() {
            self.0 = Resume::No;
        }
    }
}
