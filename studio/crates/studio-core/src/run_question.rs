//! The questions of a run to a person, as its state has them: which steps wait for an answer, who
//! gave the others, and how much of the run's time was only waiting.

use std::collections::HashSet;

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

/// *from* is what `meta.question.from` has.
pub fn answered_from(from: &str) -> String {
    match from {
        "answers" => "from a file".to_string(),
        "stdin" => "over stdin".to_string(),
        "default" => "by its defaults".to_string(),
        "countdown" => "by its defaults, when the time was over".to_string(),
        "terminal" => "in the terminal".to_string(),
        "studio" => "in the Studio".to_string(),
        "osi" => "in osi".to_string(),
        "cof answer" => "with cof answer".to_string(),
        // The file can say anything.
        other => format!("from {}", electricity_ask::one_line(other)),
    }
}

/// From, and to if it is over.
type Span = (u32, Option<u32>);

impl Moment<'_> {
    fn question_of(&self, path: &str) -> Option<&Value> {
        let question = &self.flat.get(path)?.meta["question"];
        question.is_object().then_some(question)
    }

    /// It waits for a person, if it runs at all.
    pub(crate) fn asks(&self, path: &str) -> bool {
        let question = self.question_of(path);
        question.is_some_and(|it| it["id"].is_string() && it["answered_at"].is_null())
    }

    pub(crate) fn asked_step(&self, path: &str) -> Option<AskedStep> {
        let question = self.question_of(path)?;
        let text = |name: &str| question[name].as_str();
        let waited = question["waited_ms"].as_u64().filter(|waited| *waited > 0);
        Some(AskedStep {
            id: text("id").map(str::to_string),
            answered: text("from").map(answered_from),
            waited: waited.map(|waited| time_text(u32::try_from(waited).unwrap_or(u32::MAX))),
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
        let params = &self.flat.get(path)?.meta["params_rendered"];
        let title = params["title"].as_str().or(params["question"].as_str())?;
        Some(electricity_ask::one_line(title))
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
        let is_alone = open > 0 && working(&steps).next().is_none();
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
        let is_ask = |path: &str| {
            self.question_of(path)
                .is_some_and(|it| it["id"].is_string())
        };
        let around: HashSet<&str> = steps.iter().filter_map(|step| parent(&step.id)).collect();
        let (mut open, mut worked): (Vec<Span>, Vec<Span>) = (Vec::new(), Vec::new());
        for call in self.reader.model.step_intervals() {
            let from = self.after_start(&call.start_ts);
            let Some((from, to)) = from.zip(self.after_start(&call.end_ts)) else {
                continue;
            };
            if is_ask(&call.path) {
                open.push((from, Some(to)));
            } else if !around.contains(call.path.as_str()) && !self.is_around(&call.path) {
                worked.push((from, Some(to)));
            }
        }
        for step in &steps {
            let Some(started) = step.started else {
                continue;
            };
            if step.status == StepStatus::Asks {
                open.push((started, None));
            }
        }
        worked.extend(working(&steps).filter_map(|step| Some((step.started?, None))));
        for decision in &self.reader.decisions {
            let asked = decision.asked_at.as_deref();
            let asked = asked.and_then(|at| self.after_start(at));
            if let Some((from, to)) = asked.zip(self.after_start(&decision.at)) {
                worked.push((from, Some(to)));
            }
        }
        Some(only_open(open, worked))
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

/// The steps that do something now: neither those that ask, nor what is only around others that run.
fn working(steps: &[StepRow]) -> impl Iterator<Item = &StepRow> {
    let goes = |step: &&StepRow| matches!(step.status, StepStatus::Running | StepStatus::Asks);
    steps.iter().filter(move |step| {
        let inside = format!("{}.", step.id);
        let mut others = steps.iter().filter(goes);
        step.status == StepStatus::Running && !others.any(|it| it.id.starts_with(&inside))
    })
}

/// The time that *open* covers and *worked* doesn't.
fn only_open(mut open: Vec<Span>, mut worked: Vec<Span>) -> Paused {
    const NOW: u32 = u32::MAX;
    open.sort_unstable();
    worked.sort_unstable();
    let mut paused = Paused {
        before: 0,
        since: None,
    };
    let mut take = |from: u32, to: u32| match to {
        _ if from >= to => {}
        NOW => paused.since = Some(from),
        _ => paused.before += to - from,
    };
    let mut at = 0;
    for (from, to) in open {
        let to = to.unwrap_or(NOW);
        at = at.max(from);
        for (begins, ends) in &worked {
            let ends = ends.unwrap_or(NOW);
            if ends <= at {
                continue;
            }
            if *begins >= to {
                break;
            }
            take(at, *begins);
            at = ends;
        }
        take(at, to);
        at = at.max(to);
    }
    paused
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paused(before: u32, since: Option<u32>) -> Paused {
        Paused { before, since }
    }

    #[test]
    fn only_the_time_in_which_nothing_else_ran_counts_as_waiting() {
        let of = |open: &[Span], worked: &[Span]| only_open(open.to_vec(), worked.to_vec());
        assert_eq!(of(&[], &[(0, Some(9))]), paused(0, None));
        assert_eq!(of(&[(10, Some(30))], &[(0, Some(10))]), paused(20, None));
        // Another branch worked at the beginning, and one in the middle.
        let worked = [(5, Some(12)), (15, Some(18)), (16, Some(17))];
        assert_eq!(of(&[(10, Some(30))], &worked), paused(15, None));
        // Two questions at once wait once.
        let two = [(10, Some(30)), (20, Some(40))];
        assert_eq!(of(&two, &[(0, Some(10))]), paused(30, None));
        assert_eq!(of(&[(10, Some(20)), (25, None)], &[]), paused(10, Some(25)));
        assert_eq!(of(&[(10, None)], &[(5, Some(14))]), paused(0, Some(14)));
        assert_eq!(of(&[(10, None)], &[(20, None)]), paused(10, None));
        assert_eq!(of(&[(10, None)], &[(20, Some(25))]), paused(10, Some(25)));
    }

    #[test]
    fn where_an_answer_came_from_is_said_in_words() {
        assert_eq!(answered_from("terminal"), "in the terminal");
        assert_eq!(answered_from("my\nscript"), "from my script");
    }
}
