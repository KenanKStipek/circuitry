//! What the page does with the questions of runs: shows one, keeps what is written, and answers it.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use electricity_ask::folder::{self, Outcome};
use electricity_value::Value;
use oscilloscope_core::asking_runs::text;
use oscilloscope_core::observe::now_rfc3339;
use oscilloscope_core::questions::answered_from;

use super::{Runs, State};
use crate::answer_form::{FieldDraft, LookedAt};
use crate::questions::{self, AnswerSent, Became, FROM, Found, OpenedQuestion, Questions};
use crate::run_view::LocalZone;
use crate::run_watch::Watched;

const GONE: &str = "This question isn't open any more";
/// How long a run may take to look at an answer.
const LOOKS_WITHIN: Duration = Duration::from_secs(10);
/// How long the run's state may take to say what became of a question.
const SAID_WITHIN: Duration = Duration::from_secs(3);
const POLL: Duration = Duration::from_millis(50);

/// *from* is what `meta.question.from` has.
fn became(from: &str) -> Became {
    match from {
        "countdown" => Became::TimeOver,
        from => Became::Answered(answered_from(from)),
    }
}

impl State {
    pub(super) fn find_question(&mut self, id: &str) -> Option<Found> {
        let places = &self.computer.places;
        let found = self.asking.find(id, places);
        // It can have been asked since the last look. What is new is told at the next one.
        found.or_else(|| self.asking.find_anew(id, places))
    }
}

impl Runs {
    /// Every question that is open. What changes in it is told.
    pub fn questions(&self) -> Questions {
        self.shared.state().asking.sent.clone()
    }

    fn found(&self, id: &str) -> Result<Found, String> {
        let found = self.shared.state().find_question(id);
        found.filter(Found::is_open).ok_or_else(|| GONE.to_string())
    }

    /// The question with its form, and what somebody has begun to write into it.
    pub fn question(&self, id: &str) -> Result<OpenedQuestion, String> {
        let found = self.found(id)?;
        if found.run.is_paused {
            // Before anybody types.
            self.why_not(&found.run)?;
        }
        found.opened()
    }

    /// Keeps what somebody writes, holds the countdown for as long as they do, and says what is
    /// asked and what is wrong with it.
    pub fn write_answer(&self, id: &str, draft: &[FieldDraft]) -> Result<LookedAt, String> {
        self.found(id)?.write(draft)
    }

    /// The countdown goes on.
    pub fn put_off(&self, id: &str) {
        if let Ok(found) = self.found(id) {
            found.let_go();
        }
    }

    /// Answers the question, and waits until its run has looked at the answer.
    pub fn answer(&self, id: &str, draft: &[FieldDraft]) -> Result<AnswerSent, String> {
        let Ok(found) = self.found(id) else {
            return Ok(AnswerSent::TooLate(self.what_became_of(id)));
        };
        let (looked, answer) = found.look_at(draft);
        if !looked.problems.is_empty() {
            return Ok(AnswerSent::Wrong(looked));
        }
        if found.run.is_paused {
            return self.answer_paused(id, &found, answer);
        }
        let deadline = Instant::now() + LOOKS_WITHIN;
        let mut another = None;
        let outcome = loop {
            let (run, question) = (&found.run, &found.question);
            let left = deadline.saturating_duration_since(Instant::now());
            let outcome = folder::send(run, question, answer.clone(), FROM, left);
            match outcome.map_err(|error| error.to_string())? {
                // The run looks at another one just now, and may refuse it.
                Outcome::Another if found.is_open() && !left.is_zero() => {
                    another = question.answered_from().or(another);
                    std::thread::sleep(POLL);
                }
                outcome => break outcome,
            }
        };
        self.look_at_questions();
        Ok(match outcome {
            Outcome::Taken => {
                found.forget_the_draft();
                AnswerSent::Taken
            }
            Outcome::Refused(mut errors) => {
                if errors.is_empty() {
                    errors.push("The run didn't take this answer. Send it again.".to_string());
                }
                AnswerSent::Wrong(found.refused(draft, errors))
            }
            Outcome::Another if found.is_open() => AnswerSent::AnotherWaits,
            Outcome::Another => AnswerSent::TooLate(match another {
                Some(from) => became(&from),
                None => self.what_became_of(id),
            }),
            Outcome::Gone => AnswerSent::TooLate(self.what_became_of(id)),
            Outcome::Waits => AnswerSent::Waits,
        })
    }

    /// The answer stays beside the question of a run that isn't there, and the run is started again.
    fn answer_paused(&self, id: &str, found: &Found, answer: Value) -> Result<AnswerSent, String> {
        self.why_not(&found.run)?;
        let sent = folder::leave_answer(&found.question, answer, FROM);
        match sent.map_err(|error| error.to_string())? {
            Outcome::Another => {
                let from = found.question.answered_from();
                let became = from.map(|from| became(&from));
                let became = became.unwrap_or_else(|| self.what_became_of(id));
                return Ok(AnswerSent::TooLate(became));
            }
            Outcome::Gone => return Ok(AnswerSent::TooLate(self.what_became_of(id))),
            _ => found.forget_the_draft(),
        }
        let run_id = text(&found.run.data, "run_id").unwrap_or_default();
        let started = self.go_on_with(&run_id);
        self.look_at_questions();
        Ok(match started {
            Ok(run) => AnswerSent::GoesOn(run),
            Err(why) => AnswerSent::NotStarted(why),
        })
    }

    fn look_at_questions(&self) {
        self.shared.state().asking.look_now();
        self.shared.wake.notify_all();
    }

    /// Why a question isn't open any more. Its run may take a moment to say it.
    pub fn what_became_of(&self, id: &str) -> Became {
        let run_id = id.rsplit_once('/').map_or(id, |(run_id, _)| run_id);
        let source = {
            let mut state = self.shared.state();
            let known = state.asking.source(run_id).cloned();
            known.or_else(|| state.find_run(run_id))
        };
        let Some(source) = source.filter(|it| crate::run_list::has_files(&it.files)) else {
            return Became::Closed;
        };
        let mut run = Watched::new(source, &self.computer);
        let deadline = Instant::now() + SAID_WITHIN;
        loop {
            run.read(None);
            let known = run.known(None);
            let status = run.status;
            let now = now_rfc3339();
            let answered = run.moment(&known, &LocalZone, &now).answered(id);
            if let Some(answered) = answered {
                return became(&answered);
            }
            if !status.is_going() {
                return Became::Over(status);
            }
            if Instant::now() >= deadline {
                return Became::Closed;
            }
            std::thread::sleep(POLL);
        }
    }

    /// Where the run of a question works: the system's dialog for a file begins there.
    pub fn works_in(&self, question: &str) -> Result<PathBuf, String> {
        Ok(questions::works_in(&self.found(question)?.run))
    }
}
