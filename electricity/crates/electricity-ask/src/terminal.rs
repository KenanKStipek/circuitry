//! The terminal of a run, on which its questions are answered in plain text
//! (`ask/terminal.py`).
//!
//! One question is shown at a time, the oldest first, and only one reads what is
//! typed. Each question that waits calls [`Shown::turn`] now and then, and the one
//! whose turn it is shows itself, or takes the lines that are there. So nothing is
//! read while no question is shown. What others write meanwhile stands above: the
//! question is then shown again.

use crate::drawn_terminal::DrawnTerminal;
use crate::plain::{PlainForm, Reply};
use electricity_platform::terminal::{TypedLines, without_controls};
use electricity_value::Value;
use std::cell::RefCell;
use std::io::{self, IsTerminal, Write};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::time::{Duration, Instant};

/// How long others may write before the question is shown again below that.
const SETTLES: Duration = Duration::from_secs(1);
/// A gap between two turns that says that the program was stopped, or the computer slept.
const WAS_AWAY: Duration = Duration::from_secs(5);

/// What somebody types.
pub trait Input {
    /// False if this program is in the background and must not read.
    fn is_ours(&self) -> bool;
    /// If [`Input::line`] gives something without waiting.
    fn is_there(&mut self) -> bool;
    /// A line, or None for the end of the input.
    ///
    /// # Errors
    ///
    /// If the terminal has gone.
    fn line(&mut self) -> io::Result<Option<Vec<u8>>>;
    /// Forget what was typed so far.
    fn discard(&mut self);
}

impl Input for TypedLines {
    fn is_ours(&self) -> bool {
        self.are_ours()
    }

    fn is_there(&mut self) -> bool {
        self.has_line()
    }

    fn line(&mut self) -> io::Result<Option<Vec<u8>>> {
        TypedLines::line(self)
    }

    fn discard(&mut self) {
        TypedLines::discard(self);
    }
}

/// A question that waits, as this terminal knows it.
#[derive(Debug, Clone)]
pub struct Asked {
    pub path: String,
    pub title: String,
    pub introduction: String,
    /// What else can be done if it is put off, or can't be shown.
    pub elsewhere: String,
    /// The command that answers it elsewhere.
    pub command: String,
}

impl Asked {
    /// The lines for a question that isn't shown.
    pub fn announcement(&self) -> String {
        let Asked {
            path,
            title,
            elsewhere,
            ..
        } = self;
        format!("{path} waits for an answer: {title}\n{elsewhere}\n")
    }
}

/// What somebody did in a turn.
#[derive(Debug, Clone, PartialEq)]
pub enum Typed {
    /// A line, but not yet the whole answer.
    Something,
    PutOff,
    Answer(Value),
}

/// Whether the cursor stands behind the prompt of a question. Whoever writes on the
/// terminal can be another thread, or hold what this one waits for.
#[derive(Debug, Default)]
struct Prompt(AtomicU8);

impl Prompt {
    const AWAY: u8 = 0;
    const THERE: u8 = 1;
    const DISTURBED: u8 = 2;

    fn is(&self, state: u8) -> bool {
        self.0.load(Ordering::SeqCst) == state
    }

    fn set(&self, state: u8) {
        self.0.store(state, Ordering::SeqCst);
    }

    /// True if a line break is needed first.
    fn others_write(&self) -> bool {
        let (there, disturbed) = (Self::THERE, Self::DISTURBED);
        let order = Ordering::SeqCst;
        self.0
            .compare_exchange(there, disturbed, order, order)
            .is_ok()
    }
}

static PROMPT_OF_RUN: Mutex<Weak<Prompt>> = Mutex::new(Weak::new());

/// To call before anything but a question is written on stderr.
pub fn others_write() {
    let prompt = PROMPT_OF_RUN.lock().unwrap_or_else(PoisonError::into_inner);
    if prompt.upgrade().is_some_and(|prompt| prompt.others_write()) {
        let _ = io::stderr().write_all(b"\n");
    }
}

/// The terminal of a run, in one of its two ways to ask.
#[derive(Debug)]
pub enum RunTerminal {
    Plain(Terminal),
    Drawn(DrawnTerminal),
}

impl RunTerminal {
    /// The terminal that this program was started in, or None if its stdin or its
    /// stderr isn't one. On one that can't draw a form, or for somebody who wants
    /// none, the questions are plain text.
    pub fn of_run() -> Option<Self> {
        let drawn = DrawnTerminal::of_run().map(RunTerminal::Drawn);
        drawn.or_else(|| Terminal::of_run().map(RunTerminal::Plain))
    }
}

type WriteText = Box<dyn FnMut(&str) -> io::Result<()>>;

pub struct Terminal {
    prompt: Arc<Prompt>,
    state: RefCell<State>,
}

struct State {
    input: Box<dyn Input>,
    write: WriteText,
    open: Vec<Open>,
    count: usize,
    /// The question that is shown.
    shows: Option<usize>,
    disturbed_at: Option<Duration>,
    last_turn: Duration,
    now: Box<dyn Fn() -> Duration>,
    has_gone: bool,
}

struct Open {
    number: usize,
    is_put_off: bool,
    was_announced: bool,
}

impl std::fmt::Debug for Terminal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Terminal")
    }
}

impl Terminal {
    /// *now* counts from any moment, and only goes forward.
    pub fn new(input: Box<dyn Input>, write: WriteText, now: Box<dyn Fn() -> Duration>) -> Self {
        Terminal {
            prompt: Arc::default(),
            state: RefCell::new(State {
                input,
                write,
                open: Vec::new(),
                count: 0,
                shows: None,
                disturbed_at: None,
                last_turn: Duration::ZERO,
                now,
                has_gone: false,
            }),
        }
    }

    /// The terminal that this program was started in, or None if its stdin or its
    /// stderr isn't one.
    pub fn of_run() -> Option<Self> {
        if !io::stdin().is_terminal() || !io::stderr().is_terminal() {
            return None;
        }
        let write = |text: &str| {
            let bell = if text.starts_with('\x07') { "\x07" } else { "" };
            io::stderr().write_all(format!("{bell}{}", without_controls(text)).as_bytes())
        };
        let start = Instant::now();
        let terminal = Terminal::new(
            Box::new(TypedLines::default()),
            Box::new(write),
            Box::new(move || start.elapsed()),
        );
        *PROMPT_OF_RUN.lock().unwrap_or_else(PoisonError::into_inner) =
            Arc::downgrade(&terminal.prompt);
        Some(terminal)
    }

    /// A question that waits until what this gives is dropped.
    pub fn ask<'a>(&'a self, asked: Asked, form: PlainForm<'a>) -> Shown<'a> {
        let mut state = self.state.borrow_mut();
        state.count += 1;
        let number = state.count;
        state.open.push(Open {
            number,
            is_put_off: false,
            was_announced: false,
        });
        Shown {
            terminal: self,
            number,
            asked,
            form,
            said: None,
        }
    }

    fn write(&self, state: &mut State, text: &str) -> io::Result<()> {
        if self.prompt.others_write() {
            (state.write)("\n")?;
        }
        (state.write)(text)
    }

    fn show(&self, state: &mut State, number: usize, text: &str) -> io::Result<()> {
        self.write(state, text)?;
        state.shows = Some(number);
        state.disturbed_at = None;
        self.prompt.set(Prompt::THERE);
        Ok(())
    }

    /// No question is shown now.
    fn leave(&self, state: &mut State) {
        state.shows = None;
        state.disturbed_at = None;
        self.prompt.set(Prompt::AWAY);
    }
}

/// A question that waits, on the terminal of its run.
pub struct Shown<'a> {
    terminal: &'a Terminal,
    number: usize,
    asked: Asked,
    form: PlainForm<'a>,
    /// The line that stays of it.
    said: Option<String>,
}

impl Shown<'_> {
    /// Show it if it is the one to be shown, and take what was typed.
    pub fn turn(&mut self) -> Option<Typed> {
        let terminal = self.terminal;
        let mut state = terminal.state.borrow_mut();
        if state.has_gone {
            return None;
        }
        self.look(&mut state).unwrap_or_else(|_| {
            // Nobody is there any more. The question waits for the others.
            state.has_gone = true;
            terminal.leave(&mut state);
            None
        })
    }

    /// The run hasn't taken the answer that was typed.
    pub fn refused(&mut self, why: &str) {
        let text = self.form.refused(why);
        let mut state = self.terminal.state.borrow_mut();
        let _ = self.terminal.show(&mut state, self.number, &text);
    }

    /// It has its answer. *said* is the line that stays of it.
    pub fn is_answered(mut self, said: String) {
        self.said = Some(said);
    }

    fn look(&mut self, state: &mut State) -> io::Result<Option<Typed>> {
        let terminal = self.terminal;
        let now = (state.now)();
        let was_away = now.saturating_sub(state.last_turn) > WAS_AWAY;
        state.last_turn = now;
        let Some(at) = state.open.iter().position(|it| it.number == self.number) else {
            return Ok(None);
        };
        if !state.input.is_ours() {
            if !std::mem::replace(&mut state.open[at].was_announced, true) {
                terminal.write(state, &self.asked.announcement())?;
            }
            terminal.leave(state);
            return Ok(None);
        }
        let Some(current) = state.open.iter().position(|it| !it.is_put_off) else {
            if at == 0 && state.input.is_there() && state.input.line()?.is_some() {
                state.open[at].is_put_off = false;
            }
            return Ok(None);
        };
        if at != current {
            return Ok(None);
        }
        if terminal.prompt.is(Prompt::DISTURBED) && state.disturbed_at.is_none() {
            state.disturbed_at = Some(now);
        }
        let has_settled = state.disturbed_at.is_some_and(|at| now >= at + SETTLES);
        if state.shows != Some(self.number) {
            state.input.discard();
            let bell = match std::mem::replace(&mut state.open[at].was_announced, true) {
                true => "",
                false => "\x07",
            };
            let text = format!("{bell}{}{}", self.asked.introduction, self.form.asked());
            terminal.show(state, self.number, &text)?;
        } else if was_away || has_settled {
            let text = self.form.asked();
            terminal.show(state, self.number, &text)?;
        }
        self.take(state, at)
    }

    fn take(&mut self, state: &mut State, at: usize) -> io::Result<Option<Typed>> {
        let terminal = self.terminal;
        let mut typed = None;
        while state.input.is_there() {
            let Some(line) = state.input.line()? else {
                state.open[at].is_put_off = true;
                let again = match state.open.iter().all(|it| it.is_put_off) {
                    true => " Enter shows it again.",
                    false => "",
                };
                let text = format!("Put off.{again}\n{}\n", self.asked.elsewhere);
                terminal.write(state, &text)?;
                terminal.leave(state);
                return Ok(Some(Typed::PutOff));
            };
            terminal.prompt.set(Prompt::AWAY);
            let reply = match std::str::from_utf8(&line) {
                Ok(line) => self.form.take(line.trim_end_matches(['\r', '\n'])),
                Err(_) => Reply::Show(format!(
                    "That can't be taken: it isn't UTF-8 text\n{}",
                    self.form.asked()
                )),
            };
            match reply {
                Reply::Answer(answer) => return Ok(Some(Typed::Answer(answer))),
                Reply::Show(text) => terminal.show(state, self.number, &text)?,
            }
            typed = Some(Typed::Something);
        }
        Ok(typed)
    }
}

impl Drop for Shown<'_> {
    fn drop(&mut self) {
        let terminal = self.terminal;
        let mut state = terminal.state.borrow_mut();
        let state = &mut *state;
        state.open.retain(|it| it.number != self.number);
        let is_shown = state.shows == Some(self.number);
        if !state.has_gone && (is_shown || self.said.is_some()) {
            let said = self.said.as_ref().map(|said| format!("{said}\n"));
            let _ = terminal.write(state, &said.unwrap_or_default());
        }
        if is_shown {
            if state.input.is_ours() {
                // What is typed there must not answer the next question.
                state.input.discard();
            }
            terminal.leave(state);
        }
    }
}
