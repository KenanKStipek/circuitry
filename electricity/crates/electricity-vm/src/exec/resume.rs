//! What a container is told about the state that it finds, ported from
//! `core/resume.py`'s own `Resume` and `RegionResume`.

/// `core/resume.py::Resume`.
#[derive(Clone, Debug, PartialEq)]
pub enum Resume {
    /// It runs from its start.
    No,
    /// `--resume`: each node says whether it finished.
    Saved,
}

impl Resume {
    pub(crate) fn is_saved(&self) -> bool {
        *self == Resume::Saved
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

    /// What effect *index* is told.
    pub(crate) fn goes_into(&self, _index: usize) -> Resume {
        self.0.clone()
    }

    /// An effect ran, so what is saved of the later ones is stale.
    pub(crate) fn ran(&mut self) {
        if self.0.is_saved() {
            self.0 = Resume::No;
        }
    }
}
