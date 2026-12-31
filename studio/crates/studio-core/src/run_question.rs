//! The questions of a run to a person, as its state has them: which steps wait for an answer, who
//! gave the others, and how much of the run's time was only waiting.

use std::collections::{BTreeSet, HashSet};

use oscilloscope_core::questions::{self, AskedAndWorked, StepNow, StepQuestion};
use serde::Serialize;
use serde_json::Value;
use specta::Type;

use crate::run_view::{Moment, RunStatus, StepRow, StepStatus, time_text};

/// The question of a step that asks a person.
#[derive(Debug, Clone, PartialEq, Serialize, Type)]
pub struct AskedStep {
    /// `<run id>/1`. Not there if nobody had to wait for the answer.
    pub id: Option<String>,
    /// `in the terminal`, `from a file`: where the answer came from, once there is one.
    pub answered: Option<String>,
    /// `3m12s`, once it is answered.
    pub waited: Option<String>,
}

/// The time in which a question was open and nothing else ran.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Type)]
pub struct Paused {
    /// Milliseconds that are over.
    pub before: u32,
    /// Since when, in milliseconds after the start, it is so now.
    pub since: Option<u32>,
}

impl Moment<'_> {
    fn question_of(&self, path: &str) -> Option<StepQuestion<'_>> {
        StepQuestion::of(self.flat.get(path)?.meta)
    }

    /// It waits for a person, if it runs at all. A run that goes on after a restart hasn't come to
    /// each question from before yet.
    pub(crate) fn asks(&self, path: &str) -> bool {
        let run_id = (!self.is_paused()).then(|| self.reader.run_id()).flatten();
        self.question_of(path)
            .is_some_and(|question| question.is_open() && question.is_of(run_id))
    }

    pub(crate) fn asked_step(&self, path: &str) -> Option<AskedStep> {
        let question = self.question_of(path)?;
        Some(AskedStep {
            id: question.id().map(str::to_string),
            answered: question.from().map(questions::answered_from),
            waited: question.waited_ms().map(milliseconds).map(time_text),
        })
    }

    /// What `meta.question.from` has for the question *id*, once it has an answer.
    pub(crate) fn answered(&self, id: &str) -> Option<String> {
        let mut nodes = self.flat.values();
        let node = nodes.find(|node| node.meta["question"]["id"] == id)?;
        node.meta["question"]["from"].as_str().map(str::to_string)
    }

    /// The title of its form, or else its question.
    pub(crate) fn title_of_question(&self, path: &str) -> Option<String> {
        questions::title(self.flat.get(path)?.meta)
    }

    fn has_questions(&self) -> bool {
        let mut nodes = self.flat.values();
        nodes.any(|node| node.meta["question"]["id"].is_string())
    }

    /// How many questions are open, and what becomes of the run's status with them.
    pub(crate) fn status_with_questions(&self, status: RunStatus) -> (RunStatus, u32) {
        if !status.is_going() || !self.has_questions() {
            return (status, 0);
        }
        let steps = self.steps();
        let open = |step: &&StepRow| step.status == StepStatus::Asks;
        let open = steps.iter().filter(open).count() as u32;
        let is_alone = open > 0 && working(&steps).is_empty();
        match status {
            RunStatus::Running if is_alone => (RunStatus::Waits, open),
            other => (other, open),
        }
    }

    /// Nothing if the run never waited for a person.
    pub(crate) fn paused(&self) -> Option<Paused> {
        let said = self.state().pointer("/runtime/last_run/totals/paused_s");
        if let Some(seconds) = said.and_then(Value::as_f64) {
            let before = (seconds * 1000.0).round() as u32;
            return Some(Paused {
                before,
                since: None,
            });
        }
        if !self.has_questions() {
            return None;
        }
        let steps = self.steps();
        let asked = |path: &str| self.question_of(path).is_some_and(|it| it.id().is_some());
        let around: HashSet<&str> = steps.iter().filter_map(|step| parent(&step.id)).collect();
        let (mut open, mut worked) = (Vec::new(), Vec::new());
        for call in self.reader.model.step_intervals() {
            let from = self.after_start(&call.start_ts);
            let Some((from, to)) = from.zip(self.after_start(&call.end_ts)) else {
                continue;
            };
            let span = (call.path.clone(), (from.into(), Some(to.into())));
            if asked(&call.path) {
                open.push(span);
            } else if !around.contains(call.path.as_str()) && !self.is_around(&call.path) {
                worked.push(span);
            }
        }
        let working = working(&steps);
        for step in &steps {
            let Some(started) = step.started else {
                continue;
            };
            let span = (step.id.clone(), (started.into(), None));
            if step.status == StepStatus::Asks {
                open.push(span);
            } else if working.contains(step.id.as_str()) {
                worked.push(span);
            }
        }
        for decision in &self.reader.decisions {
            let asked = decision.asked_at.as_deref();
            let asked = asked.and_then(|at| self.after_start(at));
            if let Some((from, to)) = asked.zip(self.after_start(&decision.at)) {
                let span = (from.into(), Some(to.into()));
                worked.push((decision.path.clone(), span));
            }
        }
        let paused = AskedAndWorked::new(open, worked).paused();
        Some(Paused {
            before: milliseconds(paused.before_ms()),
            since: paused.since().map(milliseconds),
        })
    }

    /// Other steps are in it.
    fn is_around(&self, path: &str) -> bool {
        let inside = format!("{path}.");
        let after = self.flat.range(inside.clone()..).next();
        after.is_some_and(|(path, _)| path.starts_with(&inside))
    }
}

fn parent(path: &str) -> Option<&str> {
    path.rsplit_once('.').map(|(parent, _)| parent)
}

fn milliseconds(number: u64) -> u32 {
    u32::try_from(number).unwrap_or(u32::MAX)
}

fn working(steps: &[StepRow]) -> BTreeSet<&str> {
    let goes = |step: &&StepRow| matches!(step.status, StepStatus::Running | StepStatus::Asks);
    let going = steps.iter().filter(goes).map(|step| StepNow {
        path: &step.id,
        asks: step.status == StepStatus::Asks,
    });
    questions::working(&Vec::from_iter(going))
}
