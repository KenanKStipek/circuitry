//! How a run waits for the answer of a person (`ask/waiting.py`).
//!
//! [`People`] put the question into the folder of the run ([`crate::folder`]),
//! say on stderr that it waits, and look for an answer there. All that answers a
//! question goes through that folder, its countdown too.

use crate::drawn_terminal::ShownForm;
use crate::folder::{
    OpenQuestion, QuestionsOfRun, Sent, WaitingQuestion, hold, let_go, remove_question, timestamp,
};
use crate::kept_state::Beside;
use crate::terminal::{Asked, RunTerminal, Shown, Typed};
use crate::{
    Clock, DrawnForm, Form, Places, PlainForm, check_answer, default_answer, has_its_answer,
    introduction, joined,
};
use electricity_platform::terminal::END_KEY;
use electricity_value::{CancellationToken, Dict, Value};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::io::Write;
use std::rc::Rc;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// How often a question that waits looks for its answer.
const POLL: Duration = Duration::from_millis(100);
/// How often a form that is drawn looks for a key.
const KEYS: Duration = Duration::from_millis(10);
const CLOCK_MAY_BE_OFF_MS: i64 = 1000;
/// How old `clock.json` gets: of a run that has died, nobody knows when it did.
const CLOCK_IS_WRITTEN_EVERY: Duration = Duration::from_secs(10);

pub const FOLDER_REMOVED: &str =
    "somebody has removed the folder of this question, so nobody can answer it";

/// What a step asks, for those who answer it.
pub struct Question<'a> {
    pub form: &'a Form,
    pub places: Option<&'a dyn Places>,
    /// Whether a model wrote it.
    pub by_model: bool,
    /// Called when the question is there, with `meta.question` as it is while it
    /// waits, and the milliseconds of its countdown.
    pub on_open: &'a dyn Fn(&Dict, Option<u64>),
}

/// The answer of a person, or of the countdown.
#[derive(Debug, Clone, PartialEq)]
pub struct Waited {
    pub given: Value,
    pub source: String,
    /// `meta.question` as it was while it waited.
    pub record: Dict,
    pub waited_ms: i64,
    /// If it was given while the run wasn't there.
    pub answered_at: Option<String>,
}

/// The time that a question still has. *now* counts from any moment, only goes
/// forward, and doesn't while the computer sleeps.
pub struct Countdown {
    remaining: f64,
    seen: Duration,
    /// What a reader of `clock.json` goes by: what was left, when, and if it stood.
    written: Option<(i64, Duration, bool)>,
}

impl Countdown {
    pub fn new(remaining_ms: u64, now: Duration) -> Self {
        Countdown {
            remaining: remaining_ms as f64 / 1000.0,
            seen: now,
            written: None,
        }
    }

    pub fn tick(&mut self, now: Duration, stands: bool) {
        if !stands {
            self.remaining -= now.saturating_sub(self.seen).as_secs_f64();
        }
        self.seen = now;
    }

    pub fn remaining_ms(&self) -> i64 {
        (self.remaining * 1000.0).round().max(0.0) as i64
    }

    /// Whether a reader is more than a second off by now, or would be a while after the
    /// end of this program. *wall* is the time of day, which readers have to go by.
    pub fn has_to_be_written(&mut self, stands: bool, wall: Duration) -> bool {
        if let Some((remaining, at, stood)) = self.written {
            let passed_ms = match stood {
                true => 0,
                false => i64::try_from(wall.saturating_sub(at).as_millis()).unwrap_or(i64::MAX),
            };
            let shown = remaining.saturating_sub(passed_ms);
            let is_old = !stands && wall.saturating_sub(at) > CLOCK_IS_WRITTEN_EVERY;
            if !is_old
                && stood == stands
                && shown.saturating_sub(self.remaining_ms()).saturating_abs() <= CLOCK_MAY_BE_OFF_MS
            {
                return false;
            }
        }
        self.written = Some((self.remaining_ms(), wall, stands));
        true
    }
}

/// The time in which a question was open and no step did anything.
#[derive(Debug, Default)]
pub struct PausedTime {
    counted: Mutex<Counted>,
}

#[derive(Debug, Default)]
struct Counted {
    /// How many steps run at a path, and how many of them ask.
    steps: BTreeMap<String, (usize, usize)>,
    since: Option<Instant>,
    paused: Duration,
}

impl PausedTime {
    pub fn on_start(&self, path: &str) {
        self.change(path, |(runs, _)| *runs += 1);
    }

    pub fn on_complete(&self, path: &str) {
        self.change(path, |(runs, _)| *runs = runs.saturating_sub(1));
    }

    pub fn so_far(&self) -> Duration {
        let counted = self.counted();
        counted.paused
            + counted
                .since
                .map_or(Duration::ZERO, |since| since.elapsed())
    }

    pub fn is_paused(&self) -> bool {
        self.counted().since.is_some()
    }

    fn counted(&self) -> MutexGuard<'_, Counted> {
        self.counted.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The step at *path* asks until this is dropped.
    pub fn asking<'a>(&'a self, path: &'a str) -> Asking<'a> {
        self.change(path, |(_, asks)| *asks += 1);
        Asking { paused: self, path }
    }

    fn change(&self, path: &str, how: impl Fn(&mut (usize, usize))) {
        let mut counted = self.counted();
        how(counted.steps.entry(path.to_string()).or_default());
        counted.steps.retain(|_, counts| *counts != (0, 0));
        let is_paused = is_paused(&counted.steps);
        match counted.since {
            None if is_paused => counted.since = Some(Instant::now()),
            Some(since) if !is_paused => {
                counted.paused += since.elapsed();
                counted.since = None;
            }
            _ => {}
        }
    }
}

/// Somebody asks, and every step that runs has asked, or has another one in it
/// that runs.
fn is_paused(steps: &BTreeMap<String, (usize, usize)>) -> bool {
    let has_one_in_it = |path: &str| {
        let inside = format!("{path}.");
        let mut below = steps.range(inside.clone()..);
        below
            .by_ref()
            .take_while(|(other, _)| other.starts_with(&inside))
            .any(|(_, (runs, _))| *runs > 0)
    };
    steps.values().any(|(_, asks)| *asks > 0)
        && steps
            .iter()
            .all(|(path, (runs, asks))| runs <= asks || has_one_in_it(path))
}

pub struct Asking<'a> {
    paused: &'a PausedTime,
    path: &'a str,
}

impl Drop for Asking<'_> {
    fn drop(&mut self) {
        self.paused.change(self.path, |(_, asks)| *asks -= 1);
    }
}

/// Whoever answers the questions of one run. Without a terminal, one line on stderr
/// says of each that it waits.
#[derive(Debug)]
pub struct People {
    folder: RefCell<QuestionsOfRun>,
    document: String,
    paused: Arc<PausedTime>,
    terminal: Option<RunTerminal>,
    run: CancellationToken,
    /// What the run says at its end as well.
    warnings: Rc<RefCell<Vec<String>>>,
}

/// What is on record of a wait. 0 says that nobody was waited for, however quick somebody was.
fn waited_ms(wait: Duration) -> i64 {
    i64::try_from(wait.as_millis()).unwrap_or(i64::MAX).max(1)
}

/// The same for a question that another run asked first. *from* is its `asked_at`.
fn ms_between(from: &Value, to: &str) -> i64 {
    let moment = |text: &str| chrono::DateTime::parse_from_rfc3339(text).ok();
    let passed = from.as_str().and_then(moment).zip(moment(to));
    passed.map_or(1, |(from, to)| (to - from).num_milliseconds().max(1))
}

impl People {
    /// *run* is what stops the run.
    pub fn new(
        folder: QuestionsOfRun,
        document: String,
        paused: Arc<PausedTime>,
        terminal: Option<RunTerminal>,
        run: CancellationToken,
    ) -> Self {
        People {
            folder: RefCell::new(folder),
            document,
            paused,
            terminal,
            run,
            warnings: Rc::default(),
        }
    }

    /// Puts what it warns of into *warnings*, too.
    pub fn warning_in(mut self, warnings: Rc<RefCell<Vec<String>>>) -> Self {
        self.warnings = warnings;
        self
    }

    /// The step at *path* begins, before anything of that is saved. An answer from before the
    /// restart counts only if it *goes_on* there. If not, *began_again* says why.
    pub fn step_begins(&self, path: &str, goes_on: bool, asked: Option<&str>, began_again: &str) {
        let gone = self.folder.borrow_mut().step_begins(path, goes_on, asked);
        if gone.iter().any(WaitingQuestion::is_answered) {
            let text = format!(
                "{path}: the answer from before the restart isn't used, because {began_again}. \
                 The question is asked again."
            );
            say(&format!("Warning: {text}\n"));
            self.warnings.borrow_mut().push(text);
        }
        for question in &gone {
            remove_question(&question.folder);
        }
    }

    pub fn needs_no_person(&self, path: &str) {
        self.folder.borrow_mut().needs_no_person(path);
    }

    /// Whether the question was answered while no run was there.
    pub fn has_answer(&self, path: &str, question: &Question<'_>) -> bool {
        self.folder.borrow().has_answer(path, &question.form.data)
    }

    fn last_words(&self, path: &str) -> String {
        let (document, run) = (&self.document, self.short_run_id());
        format!(
            "\n{document} is paused, not running: {path} still waits for an answer.\n\
             Answer it with: cof answer {run}\n"
        )
    }

    fn short_run_id(&self) -> String {
        self.folder.borrow().run_id.chars().take(8).collect()
    }

    /// The answer to *question*, of the step at *path*, or None if *stop* came
    /// first. Whoever drops this doesn't wait any more.
    ///
    /// # Errors
    ///
    /// If nobody can answer, or the countdown has ended without a whole answer.
    pub async fn wait(
        &self,
        path: &str,
        question: &Question<'_>,
        stop: Option<&CancellationToken>,
    ) -> Result<Option<Waited>, String> {
        let asked_now = timestamp(chrono::Utc::now());
        let started = Instant::now();
        let countdown_ms = question.form.countdown_ms;
        let mut entries = vec![
            ("path", Value::from(path)),
            ("asked_at", Value::from(asked_now.as_str())),
            ("document", Value::from(self.document.as_str())),
            ("by_model", Value::Bool(question.by_model)),
        ];
        entries.extend(countdown_ms.map(|ms| ("countdown_ms", Value::from(ms as i64))));
        entries.push(("form", question.form.data.clone()));
        let entries = entries.into_iter().map(|(key, it)| (Value::from(key), it));
        let data: Dict = entries.collect();
        let _is_open = self.run.waiting_for_a_person();
        // Before the question can be seen, and until it has gone.
        let last_words = self.last_words(path);
        let (state, mut opened) = {
            let mut folder = self.folder.borrow_mut();
            let state = folder.keep_state().map_err(|err| err.to_string())?;
            let opened = if state.as_ref().is_some_and(Beside::is_there) {
                let ask = || folder.ask(data);
                let opened = self.run.opening_a_question(last_words, ask);
                opened.map(|(mut opened, outliving)| {
                    opened.outliving = Some(outliving);
                    opened
                })
            } else {
                folder.ask(data)
            };
            (state, opened.map_err(|err| err.to_string())?)
        };
        let data = opened.data.clone();
        let asked_at = data.get(&Value::from("asked_at")).cloned();
        let asked_at = asked_at.unwrap_or(Value::None);
        let was_asked_before = asked_at.as_str() != Some(asked_now.as_str());
        let left = |ms: u64| match opened.remaining {
            Some(left) => ms.min(u64::try_from(left.as_millis()).unwrap_or(ms)),
            None => ms,
        };
        let countdown_ms = countdown_ms.map(left);
        let mut countdown = countdown_ms.map(|ms| Countdown::new(ms, Duration::ZERO));
        if let Some(countdown) = &mut countdown {
            keep(countdown, started, &opened);
        }
        let record = Dict::from_iter([
            (Value::from("id"), Value::from(opened.id.as_str())),
            (Value::from("asked_at"), asked_at.clone()),
        ]);
        let first = Clock {
            waited_s: 0,
            remaining_ms: None,
            stands: false,
            is_paused: None,
        };
        if let Some((sent, _)) = look(&mut opened, state.as_ref(), question, &mut None, &first)? {
            // From the time when no run was there.
            return Ok(Some(Waited {
                given: sent.given,
                source: sent.source,
                record,
                waited_ms: ms_between(&asked_at, &sent.at),
                answered_at: Some(sent.at),
            }));
        }
        (question.on_open)(&record, countdown_ms);
        let asked = self.shown_as(path, &data, question);
        let mut shown = self.show(asked, &data, question);
        // From the terminal, and not sent yet.
        let mut typed: Option<Value> = None;
        let asking = self.paused.asking(path);
        loop {
            if stop.is_some_and(CancellationToken::is_set) {
                return Ok(None);
            }
            let clock = Clock {
                waited_s: started.elapsed().as_secs(),
                remaining_ms: countdown.as_ref().map(Countdown::remaining_ms),
                stands: countdown.is_some() && opened.is_held(),
                is_paused: Some(self.paused.is_paused()),
            };
            if let Some((sent, value)) =
                look(&mut opened, state.as_ref(), question, &mut shown, &clock)?
            {
                drop(asking);
                if let Some(shown) = shown {
                    let elsewhere = Some(sent.source.as_str()).filter(|it| *it != "terminal");
                    shown.has_come_to(path, &question.form.data, &value, elsewhere);
                }
                let waited_ms = match was_asked_before {
                    true => ms_between(&asked_at, &timestamp(chrono::Utc::now())),
                    false => waited_ms(started.elapsed()),
                };
                return Ok(Some(Waited {
                    given: sent.given,
                    source: sent.source,
                    record,
                    waited_ms,
                    answered_at: None,
                }));
            }
            if let Some(shown) = &mut shown {
                typed = typed.or_else(|| turn(shown, &opened, &clock));
                if let Some(answer) = &typed {
                    let sent = opened.send(answer.clone(), "terminal");
                    // Not sent if there is another one, which may be refused yet.
                    if sent.map_err(no_folder(&opened))? {
                        typed = None;
                        continue;
                    }
                }
            }
            if let Some(countdown) = &mut countdown {
                keep(countdown, started, &opened);
                if countdown.remaining_ms() == 0 {
                    take_the_defaults(&opened, question)?;
                    continue;
                }
            }
            if !opened.is_there() {
                return Err(FOLDER_REMOVED.to_string());
            }
            let stopped = async {
                match stop {
                    Some(stop) => stop.cancelled().await,
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                () = stopped => {}
                () = something_typed(shown.as_ref()) => {}
            }
        }
    }

    fn show<'a>(
        &'a self,
        asked: Asked,
        data: &Dict,
        question: &Question<'a>,
    ) -> Option<OnTerminal<'a>> {
        let (form, places) = (&question.form.data, question.places);
        Some(match &self.terminal {
            Some(RunTerminal::Plain(terminal)) => {
                let form = PlainForm::new(form, places);
                let form = form.filled_in(data.get(&Value::from("filled_in")));
                OnTerminal::Plain(Box::new(terminal.ask(asked, form)))
            }
            Some(RunTerminal::Drawn(terminal)) => {
                let today = chrono::Local::now().date_naive();
                let places = places.map(|it| Box::new(it) as Box<dyn Places>);
                let form = DrawnForm::new(data, (0, 0), today, places);
                OnTerminal::Drawn(Box::new(terminal.ask(asked, form, self.run.clone())))
            }
            None => {
                say(&asked.announcement());
                return None;
            }
        })
    }

    fn shown_as(&self, path: &str, data: &Dict, question: &Question<'_>) -> Asked {
        let title = question.form.data.as_dict();
        let title = title.and_then(|it| it.get(&Value::from("title")));
        let command = format!("cof answer {}", self.short_run_id());
        let elsewhere = format!("Answer it from another terminal with: {command}");
        let how = format!("{END_KEY} puts it off, and Ctrl-C stops the run.\n{elsewhere}");
        Asked {
            path: path.to_string(),
            title: title
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            introduction: introduction(data, &how, question.places),
            elsewhere,
            command,
        }
    }
}

/// A question on the terminal of its run.
enum OnTerminal<'a> {
    Plain(Box<Shown<'a>>),
    Drawn(Box<ShownForm<'a>>),
}

impl OnTerminal<'_> {
    fn turn(&mut self, clock: &Clock) -> Option<Typed> {
        match self {
            OnTerminal::Plain(shown) => shown.turn(),
            OnTerminal::Drawn(shown) => shown.turn(clock),
        }
    }

    fn refused(&mut self, why: &str, clock: &Clock) {
        match self {
            OnTerminal::Plain(shown) => shown.refused(why),
            OnTerminal::Drawn(shown) => shown.refused(why, clock),
        }
    }

    /// It has its answer. *source* is where that is from, if not from here.
    fn has_come_to(self, path: &str, form: &Value, value: &Value, source: Option<&str>) {
        match self {
            OnTerminal::Plain(shown) => {
                shown.is_answered(has_its_answer(path, form, value, source))
            }
            OnTerminal::Drawn(shown) => shown.is_answered(form, value, source),
        }
    }
}

/// Until the next turn, which comes at once for a key.
async fn something_typed(shown: Option<&OnTerminal<'_>>) {
    let Some(OnTerminal::Drawn(shown)) = shown else {
        return tokio::time::sleep(POLL).await;
    };
    let from = Instant::now();
    while from.elapsed() < POLL && !shown.is_typed() {
        tokio::time::sleep(KEYS).await;
    }
}

/// The answer, if somebody has typed all of it.
fn turn(shown: &mut OnTerminal<'_>, opened: &OpenQuestion, clock: &Clock) -> Option<Value> {
    let has_a_countdown = clock.remaining_ms.is_some();
    match shown.turn(clock)? {
        Typed::Answer(answer) => return Some(answer),
        Typed::PutOff if has_a_countdown => let_go(&opened.folder),
        Typed::Something if has_a_countdown => hold(&opened.folder, "terminal"),
        _ => {}
    }
    None
}

/// The answer that is there, if it is a valid one, and the value that it comes to.
/// Others are refused.
fn look(
    opened: &mut OpenQuestion,
    state: Option<&Beside>,
    question: &Question<'_>,
    shown: &mut Option<OnTerminal<'_>>,
    clock: &Clock,
) -> Result<Option<(Sent, Value)>, String> {
    while let Some(sent) = opened.answer() {
        let errors = match &sent.unread {
            Some(why) => vec![why.clone()],
            None => match check_answer(&question.form.data, &sent.given, question.places) {
                Ok(value) => {
                    match state {
                        Some(state) => state.goes_with_its_end(opened.put_away()),
                        None => opened.take(),
                    }
                    return Ok(Some((sent, value)));
                }
                Err(problems) => problems.iter().map(|it| it.sentence("")).collect(),
            },
        };
        let why = joined(errors.clone());
        opened.refuse(&sent, errors).map_err(no_folder(opened))?;
        if let Some(shown) = shown.as_mut().filter(|_| sent.source == "terminal") {
            shown.refused(&why, clock);
        }
    }
    Ok(None)
}

fn take_the_defaults(opened: &OpenQuestion, question: &Question<'_>) -> Result<(), String> {
    let value = default_answer(&question.form.data, question.places).map_err(|problems| {
        let why = joined(problems.iter().map(|it| it.sentence("")).collect());
        format!("the countdown is over, and the defaults are no answer: {why}")
    })?;
    opened.send(value, "countdown").map_err(no_folder(opened))?;
    Ok(())
}

fn no_folder(opened: &OpenQuestion) -> impl Fn(std::io::Error) -> String + '_ {
    |err| match err.kind() {
        std::io::ErrorKind::NotFound => FOLDER_REMOVED.to_string(),
        _ => opened.unusable(err).to_string(),
    }
}

fn keep(countdown: &mut Countdown, started: Instant, opened: &OpenQuestion) {
    let stands = opened.is_held();
    countdown.tick(started.elapsed(), stands);
    let wall = SystemTime::now().duration_since(UNIX_EPOCH);
    if countdown.has_to_be_written(stands, wall.unwrap_or_default()) {
        let _ = opened.write_clock(countdown.remaining_ms(), stands);
    }
}

/// On stderr, if anybody is there to read it.
pub fn say(text: &str) {
    let _ = write!(std::io::stderr(), "{text}");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whoever_answers_at_once_was_waited_for() {
        assert_eq!(waited_ms(Duration::from_micros(900)), 1);
        assert_eq!(waited_ms(Duration::from_millis(1500)), 1500);
    }
}
