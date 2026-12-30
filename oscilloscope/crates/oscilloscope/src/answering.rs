//! `a`: the form of a question that a run asks, over the screen that is open. What it asks,
//! takes and says is [`DrawnForm`]'s, the same as in the terminal of the run. Here it gets its
//! keys, a box and the colours of the theme, and its answer is sent.
//!
//! What somebody types stays in the form: no message here has any of it.

use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use crossterm::event::{Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use electricity_ask::folder::{self, FolderError, Outcome, WaitingQuestion, WaitingRun};
use electricity_ask::{Clock, Did, DrawnForm, EditedText, Key, Line, PlacesOfRun, Style, joined};
use oscilloscope_core::asking_runs::{AskingRun, text, why_not_here};
use oscilloscope_core::cannot_go_on::CannotGoOn;
use oscilloscope_core::diff::parse_instant;
use oscilloscope_core::questions::{self, StepQuestion};
use oscilloscope_core::supervise::SignalWatcher;
use ratatui::Frame;
use ratatui::layout::{Position, Rect};
use ratatui::style::{Color, Modifier, Style as Look};
use ratatui::text::{Line as Row, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph};
use serde_json::Value;

use crate::events::EventReader;
use crate::keys::Said;
use crate::terminal::{self, FullScreenTerminal};
use crate::theme::Theme;
use crate::tui::asks_style;

/// Whose answers these are, and who holds the countdown.
const FROM: &str = "osi";
/// How long a run has to look at an answer.
const TAKES: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 10 });
const ANOTHER_WAITS: &str = "The run hasn't looked at an earlier answer yet. This one wasn't sent.";
const STARTING: &str = "starting the run again…";
const STARTS: &str = " Your answer starts the run again, here: ctrl+c stops it then ";
/// How often it is looked whether the question is still open, and what its clock says.
const LOOKS: Duration = Duration::from_millis(200);
/// How long the state of a run has to say who else has answered.
const SAYS: Duration = Duration::from_secs(2);
/// How often whoever works in an editor counts as typing.
const EDITING: Duration = Duration::from_secs(30);
const EDITOR_LOOKS: Duration = Duration::from_millis(30);
const EDITOR_CLOSES: Duration = Duration::from_secs(2);
/// The Ctrl-C that has ended an editor can still be on its way to osi.
const ON_ITS_WAY: Duration = Duration::from_millis(50);

/// What Ctrl-C does while the form is open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CtrlC {
    /// osi has started the run.
    StopsTheRun,
    LeavesOsi,
}

/// The forms of the questions, and what was typed into those that were put off: it is there
/// as long as osi is.
pub struct Answering {
    /// None if this user has none.
    place: Option<PathBuf>,
    forms: HashMap<String, DrawnForm<'static>>,
    /// Those that are left for later, by their ids.
    put_off: Vec<String>,
    open: Option<Open>,
    /// A question that somebody else has answered, or nobody any more.
    gone: Option<Gone>,
    /// A paused run that has its answer.
    goes_on: Option<AskingRun>,
    /// The screen says that it is started: osi stands still until it has begun.
    says_so: bool,
    /// Why a paused run can't go on.
    why_not: fn(&WaitingRun) -> Option<CannotGoOn>,
    said: Option<Said>,
}

struct Open {
    id: String,
    run: WaitingRun,
    question: WaitingQuestion,
    /// The run's name, and the step that asks.
    title: String,
    ctrl_c: CtrlC,
    /// How many of the run's questions were answered here, one after the other.
    done: usize,
    /// Its place among those that are open now, and how many these are.
    among: (usize, usize),
    /// When something was typed here last: the countdown stands because of that.
    held: Option<Instant>,
    sent: Option<Receiver<Result<Outcome, FolderError>>>,
    looked: Instant,
    /// Where the box begins, so that it doesn't jump when a page has fewer lines.
    top: Option<u16>,
    size: (u16, u16),
}

struct Gone {
    id: String,
    path: String,
    run_id: String,
    from: Option<String>,
    since: Instant,
}

/// What has changed since the last look.
#[derive(Debug, Default, PartialEq)]
pub struct Looked {
    pub needs_draw: bool,
    /// For the line that says what has happened.
    pub said: Option<Said>,
}

impl Answering {
    pub fn of_the_user() -> Self {
        Self::within(folder::questions_dir().ok())
    }

    pub fn within(place: Option<PathBuf>) -> Self {
        Answering {
            place,
            forms: HashMap::new(),
            put_off: Vec::new(),
            open: None,
            gone: None,
            goes_on: None,
            says_so: false,
            why_not: why_not_here,
            said: None,
        }
    }

    /// On a computer that has every engine, whatever this one has.
    #[cfg(test)]
    pub fn with_every_engine(place: PathBuf) -> Self {
        let mut answering = Self::within(Some(place));
        answering.why_not = oscilloscope_core::asking_runs::why_not_of;
        answering
    }

    pub fn is_open(&self) -> bool {
        self.open.is_some()
    }

    /// The run whose question is open here.
    pub fn run_id(&self) -> Option<String> {
        text(&self.open.as_ref()?.run.data, "run_id")
    }

    /// The paused run that is to be started now: it has its answer, and the screen says so.
    pub fn goes_on(&mut self) -> Option<AskingRun> {
        self.goes_on.take_if(|_| self.says_so)
    }

    fn starts(&mut self, run: &WaitingRun) {
        self.goes_on = Some(AskingRun::of(run));
        self.says_so = false;
        self.said = Some(STARTING.into());
    }

    /// Shows a question of the run, the oldest that wasn't put off. [`Self::look`] says why
    /// there is none.
    pub fn open(&mut self, run_id: Option<&str>, ctrl_c: CtrlC) {
        let is_open = self.open_next(run_id, ctrl_c, 0);
        if !is_open && self.said.is_none() && self.goes_on.is_none() {
            self.said = Some("nothing waits for your answer here".into());
        }
    }

    fn open_next(&mut self, run_id: Option<&str>, ctrl_c: CtrlC, done: usize) -> bool {
        let Some(mut run) = run_id.and_then(|run_id| self.run(run_id)) else {
            return false;
        };
        if run.is_paused {
            // Before anybody types.
            if let Some(why) = (self.why_not)(&run) {
                self.said = Some(Said::CannotGoOn(why));
                return false;
            }
            run.questions.retain(|question| !question.is_answered());
            if run.questions.is_empty() {
                self.starts(&run);
                return false;
            }
        }
        let ids: Vec<String> = run.questions.iter().map(id_of).collect();
        let is_free = |id: &String| !self.put_off.contains(id);
        let at = match ids.iter().position(is_free) {
            Some(at) => at,
            None if ids.is_empty() => return false,
            None => {
                self.put_off.retain(|id| !ids.contains(id));
                0
            }
        };
        let question = run.questions[at].clone();
        if question.is_of_a_newer_version() {
            let newer = "this question is of a newer version of Circuitry, which can answer it";
            self.said = Some(newer.into());
            return false;
        }
        let id = ids[at].clone();
        let form = self.forms.entry(id.clone()).or_insert_with(|| {
            let places = PlacesOfRun {
                works_in: text(&run.data, "cwd")
                    .map(PathBuf::from)
                    .unwrap_or_default(),
            };
            let today = chrono::Local::now().date_naive();
            DrawnForm::new(&question.data, (0, 0), today, Some(Box::new(places)))
        });
        form.ctrl_c_does(match ctrl_c {
            CtrlC::StopsTheRun => "Stop the Run",
            CtrlC::LeavesOsi => "Quit",
        });
        let step = electricity_ask::name_of(&path_of(&question));
        self.open = Some(Open {
            id,
            title: format!("{} · {step} asks", AskingRun::of(&run).name()),
            among: (at, ids.len()),
            run,
            question,
            ctrl_c,
            done,
            held: None,
            sent: None,
            looked: Instant::now(),
            top: None,
            size: (0, 0),
        });
        self.gone = None;
        terminal::take_pastes(true);
        true
    }

    fn run(&mut self, run_id: &str) -> Option<WaitingRun> {
        match folder::look_at_all_runs_in(self.place.as_deref()?) {
            Ok(runs) => runs
                .into_iter()
                .find(|run| text(&run.data, "run_id").as_deref() == Some(run_id)),
            Err(err) => {
                self.said = Some(err.to_string().into());
                None
            }
        }
    }

    /// The screen behind is there again. What was typed stays until the question is gone.
    fn close(&mut self) -> Option<Open> {
        let open = self.open.take()?;
        if open.held.is_some() {
            folder::let_go(&open.question.folder);
        }
        terminal::take_pastes(false);
        Some(open)
    }

    /// The screen that has the form is left.
    pub fn leave(&mut self) {
        self.close();
    }

    /// While the form is open, every key is for it, but Ctrl-C.
    pub fn takes(&self, event: &Event) -> bool {
        let is_ctrl_c = |key: &KeyEvent| {
            key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL)
        };
        self.is_open()
            && match event {
                Event::Key(key) => !is_ctrl_c(key),
                Event::Paste(_) => true,
                _ => false,
            }
    }

    /// *event* is one that it [takes](Self::takes).
    pub fn take(
        &mut self,
        event: Event,
        terminal: &mut FullScreenTerminal,
        events: &mut EventReader,
        signals: &mut Option<SignalWatcher>,
    ) {
        let key = match event {
            Event::Key(key) if key.kind == KeyEventKind::Release => None,
            Event::Key(key) => key_of(&key),
            Event::Paste(text) => Some(Key::Paste(text)),
            _ => None,
        };
        if key.is_some_and(|key| self.key(&key)) {
            self.edit(terminal, events, signals);
        }
    }

    /// Whether the text is to be opened in an editor.
    fn key(&mut self, key: &Key) -> bool {
        let Some(open) = &mut self.open else {
            return false;
        };
        if open.sent.is_some() {
            // The run looks at the answer.
            return false;
        }
        let Some(form) = self.forms.get_mut(&open.id) else {
            return false;
        };
        match form.key(key) {
            Did::Something => open.hold(),
            Did::Later => {
                self.put_off.push(open.id.clone());
                self.close();
            }
            Did::Editor => {
                open.hold();
                return true;
            }
            Did::Answer(answer) => {
                open.hold();
                let (run, question) = (open.run.clone(), open.question.clone());
                let (tell, told) = channel();
                std::thread::spawn(move || {
                    let sent = match run.is_paused {
                        true => folder::leave_answer(&question, answer, FROM),
                        false => folder::send(&run, &question, answer, FROM, TAKES),
                    };
                    let _ = tell.send(sent);
                });
                open.sent = Some(told);
            }
        }
        false
    }

    /// What has become of the question since. *state_of* gives the state of a run, which says
    /// who else has answered.
    pub fn look<'s>(
        &mut self,
        events: &mut EventReader,
        state_of: impl Fn(&str) -> Option<&'s Value>,
    ) -> Looked {
        let was_open = self.is_open();
        let mut needs_draw = self.look_at_the_answer(events);
        if let Some(open) = &mut self.open {
            if open.sent.is_none() && open.looked.elapsed() >= LOOKS {
                open.looked = Instant::now();
                needs_draw = true;
                // One that was killed leaves its folder.
                if open.run.is_paused {
                    if !open.is_asked() || open.run.is_there() {
                        self.close();
                        self.said = Some(folder::goes_on_already().to_string().into());
                    }
                } else if !open.is_asked() || !open.run.is_there() {
                    self.has_gone();
                } else if let Some(from) = open.question.answered_from() {
                    // It is gone in a moment, if its run takes that.
                    self.gone = Some(Gone::of(open, Some(from)));
                } else {
                    self.gone = None;
                }
            }
        }
        if let Some(gone) = self.gone.take_if(|_| self.open.is_none()) {
            let state = state_of(&gone.run_id);
            match gone.says(state) {
                Some(said) => self.said = Some(said.into()),
                None => self.gone = Some(gone),
            }
        }
        let said = self.said.take();
        Looked {
            needs_draw: needs_draw || was_open != self.is_open() || said.is_some(),
            said,
        }
    }

    /// Somebody else was faster, or the run has ended.
    fn has_gone(&mut self) {
        let Some(open) = self.close() else { return };
        self.forms.remove(&open.id);
        let from = self.gone.take().filter(|gone| gone.id == open.id);
        let from = from.and_then(|gone| gone.from);
        let from = from.or_else(|| open.question.answered_from());
        self.gone = Some(Gone::of(&open, from));
    }

    fn look_at_the_answer(&mut self, events: &mut EventReader) -> bool {
        let Some(open) = &mut self.open else {
            return false;
        };
        let outcome = match open.sent.as_ref().map(Receiver::try_recv) {
            None | Some(Err(TryRecvError::Empty)) => return false,
            Some(Ok(outcome)) => outcome,
            Some(Err(TryRecvError::Disconnected)) => {
                Err(FolderError("the answer couldn't be sent".to_string()))
            }
        };
        open.sent = None;
        let waits = matches!(outcome, Ok(Outcome::Waits));
        let form = self.forms.get_mut(&open.id);
        let said = match outcome {
            Err(err) => {
                if let Some(form) = form {
                    form.not_edited(&err.to_string());
                }
                return true;
            }
            Ok(Outcome::Refused(errors)) => {
                let nothing = || vec!["it gave no reason".to_string()];
                let errors = Some(errors).filter(|errors| !errors.is_empty());
                if let Some(form) = form {
                    form.refused(&joined(errors.unwrap_or_else(nothing)));
                }
                return true;
            }
            Ok(Outcome::Waits) if open.run.is_paused => {
                if let Some(answered) = self.close() {
                    self.starts(&answered.run);
                    self.forms.remove(&answered.id);
                }
                events.discard();
                return true;
            }
            Ok(Outcome::Another | Outcome::Gone) if open.run.is_paused => {
                self.close();
                self.said = Some("somebody else has answered this question already".into());
                return true;
            }
            // The run may yet refuse the one that is there.
            Ok(Outcome::Another) if open.is_asked() => {
                if let Some(form) = form {
                    form.not_edited(ANOTHER_WAITS);
                }
                return true;
            }
            Ok(Outcome::Another) => {
                self.has_gone();
                return true;
            }
            Ok(Outcome::Taken) => "has your answer",
            Ok(Outcome::Gone) => "the run has ended, and hasn't taken the answer",
            Ok(Outcome::Waits) => {
                "the run hasn't looked at the answer yet: it will once it goes on"
            }
        };
        let Some(open) = self.close() else {
            return true;
        };
        self.said = Some(format!("{}: {said}", step_of(&open.question)).into());
        // What is typed before the next question is there must not answer it.
        events.discard();
        if waits {
            // The question is still open, and what was typed is needed if the run refuses it.
            self.put_off.push(open.id);
            return true;
        }
        self.forms.remove(&open.id);
        let run_id = text(&open.run.data, "run_id");
        self.open_next(run_id.as_deref(), open.ctrl_c, open.done + 1);
        true
    }

    /// osi leaves the screen to the editor until that has ended. Ctrl-C is the editor's.
    fn edit(
        &mut self,
        terminal: &mut FullScreenTerminal,
        events: &mut EventReader,
        signals: &mut Option<SignalWatcher>,
    ) {
        let Some(open) = &mut self.open else { return };
        let Some(form) = self.forms.get_mut(&open.id) else {
            return;
        };
        let text = match EditedText::new(form.text_to_edit()) {
            Ok(text) => text,
            Err(why) => return form.not_edited(&why),
        };
        // Else osi would read the keys that are typed in the editor.
        if !events.rest() {
            return form.not_edited("The editor can't have this terminal.");
        }
        terminal.lend();
        let edited = text.open(Stdio::inherit()).and_then(|mut editor| {
            let mut typed = Instant::now();
            let mut ends = None;
            while matches!(editor.try_wait(), Ok(None)) {
                let has_to_end = signals.as_mut().is_some_and(SignalWatcher::has_one_to_end);
                if has_to_end && ends.is_none() {
                    ends = Some(Instant::now() + EDITOR_CLOSES);
                    // SAFETY: it takes no pointer, and the program is this one's child.
                    unsafe { libc::kill(editor.id() as libc::pid_t, libc::SIGTERM) };
                }
                if ends.is_some_and(|ends| Instant::now() >= ends) {
                    let _ = editor.kill();
                }
                if typed.elapsed() >= EDITING {
                    typed = Instant::now();
                    open.hold();
                }
                std::thread::sleep(EDITOR_LOOKS);
            }
            text.text()
        });
        std::thread::sleep(ON_ITS_WAY);
        if let Some(signals) = signals {
            signals.has_one_to_end();
        }
        // If that fails, the next frame does, too: then osi knows that the terminal is gone.
        let _ = terminal.take_back();
        terminal::take_pastes(true);
        events.go_on();
        match edited {
            Ok(text) => form.edited(&text),
            Err(why) => form.not_edited(&why),
        }
    }

    /// Over what is on the screen. *is_paused* if nothing else of the run works, as far as that
    /// is known.
    pub fn draw(&mut self, frame: &mut Frame, is_paused: Option<bool>, theme: &Theme) {
        self.draw_at(frame, is_paused, Utc::now(), theme);
    }

    pub(crate) fn draw_at(
        &mut self,
        frame: &mut Frame,
        is_paused: Option<bool>,
        now: DateTime<Utc>,
        theme: &Theme,
    ) {
        // Said at the last look, and so in this frame.
        self.says_so = self.goes_on.is_some() && self.said.is_none();
        let Some(open) = &mut self.open else { return };
        let Some(form) = self.forms.get_mut(&open.id) else {
            return;
        };
        let area = frame.area();
        let (wide, high) = box_in(area);
        // The rule above the form is the upper side of the box.
        let size = (wide.saturating_sub(2), high.saturating_sub(1));
        if size != open.size {
            open.size = size;
            open.top = None;
            form.resize(size);
        }
        let mut lines = form.lines(&open.clock(is_paused, now));
        if lines.first().is_some_and(is_rule) {
            lines.remove(0);
        }
        let high = (lines.len() as u16 + 2).min(area.height);
        let top = open.top.unwrap_or((area.height - high) / 2);
        let top = top.min(area.height - high);
        open.top = Some(top);
        let place = Rect {
            x: area.x + (area.width - wide.min(area.width)) / 2,
            y: area.y + top,
            width: wide.min(area.width),
            height: high,
        };
        let mut behind = Look::default().fg(theme.dim);
        if let Some(background) = theme.background {
            behind = behind.bg(background);
        }
        let behind = behind.remove_modifier(Modifier::all());
        frame.buffer_mut().set_style(area, behind);
        frame.render_widget(Clear, place);
        let mut within = Look::default().fg(theme.text);
        if let Some(background) = theme.background {
            within = within.bg(background);
        }
        let mut block = Block::default()
            .borders(Borders::ALL)
            .border_set(ratatui::symbols::border::ROUNDED)
            .border_style(Look::default().fg(theme.accent_secondary))
            .title(open.head(wide, theme))
            .style(within);
        if open.sent.is_some() {
            block = block.title_bottom(" Sending… ");
        } else if open.run.is_paused {
            block = block.title_bottom(STARTS);
        }
        let inside = block.inner(place);
        let caret = place_of_caret(&lines);
        let rows = lines.iter().map(|line| row_of(line, theme));
        let rows = Paragraph::new(rows.collect::<Vec<_>>());
        frame.render_widget(rows.block(block), place);
        if let Some((column, row)) = caret.filter(|_| open.sent.is_none()) {
            frame.set_cursor_position(Position::new(inside.x + column, inside.y + row));
        }
    }
}

impl Drop for Answering {
    fn drop(&mut self) {
        self.close();
    }
}

impl Open {
    fn is_asked(&self) -> bool {
        self.question.folder.join("question.json").exists()
    }

    /// With each key: the countdown stands while somebody is typing.
    fn hold(&mut self) {
        if !self.run.is_paused && self.question.clock().is_some() {
            self.held = Some(Instant::now());
            folder::hold(&self.question.folder, FROM);
        }
    }

    fn clock(&self, is_paused: Option<bool>, now: DateTime<Utc>) -> Clock {
        let asked = text(&self.question.data, "asked_at");
        let asked = asked.and_then(|at| parse_instant(&at));
        let waited = asked.map_or(0, |at| (now - at.to_utc()).num_seconds());
        let left = self.question.remaining();
        Clock {
            waited_s: waited.try_into().unwrap_or(0),
            remaining_ms: left.map(|(left, _)| left.as_millis().try_into().unwrap_or(i64::MAX)),
            // The run says so a moment later.
            stands: self.held.is_some_and(|at| at.elapsed() < SAYS)
                || left.is_some_and(|(_, stands)| stands),
            is_paused,
        }
    }

    fn head(&self, wide: u16, theme: &Theme) -> Row<'static> {
        let all = self.done + self.among.1;
        let count = match all {
            0 | 1 => String::new(),
            all => format!(" · {} of {all}", self.done + self.among.0 + 1),
        };
        let room = usize::from(wide).saturating_sub(6 + count.chars().count());
        let title = oscilloscope_core::names::truncate_display_width(&self.title, room);
        Row::from(Span::styled(
            format!(" {title}{count} "),
            Look::default().fg(theme.text).add_modifier(Modifier::BOLD),
        ))
    }
}

impl Gone {
    fn of(open: &Open, from: Option<String>) -> Self {
        Gone {
            id: open.id.clone(),
            path: path_of(&open.question),
            run_id: text(&open.run.data, "run_id").unwrap_or_default(),
            from,
            since: Instant::now(),
        }
    }

    /// Nothing as long as its run may still say who has answered.
    fn says(&self, state: Option<&Value>) -> Option<String> {
        let step = electricity_ask::name_of(&self.path);
        let node = state.and_then(|state| questions::node_at(state, &self.path));
        let asked = node.and_then(|node| StepQuestion::of(node.get("meta")?));
        let asked = asked.filter(|asked| asked.id() == Some(self.id.as_str()));
        let from = asked.and_then(StepQuestion::from).or(self.from.as_deref());
        // The run closes its own questions when it ends.
        match from.filter(|from| *from != "run") {
            Some(from) => Some(format!(
                "{step} was answered {}",
                questions::answered_from(from)
            )),
            None if state.is_some() && self.since.elapsed() < SAYS => None,
            None => Some(format!("{step} doesn't wait for an answer any more")),
        }
    }
}

fn id_of(question: &WaitingQuestion) -> String {
    text(&question.data, "id").unwrap_or_default()
}

fn path_of(question: &WaitingQuestion) -> String {
    text(&question.data, "path").unwrap_or_default()
}

fn step_of(question: &WaitingQuestion) -> String {
    electricity_ask::name_of(&path_of(question))
}

/// The columns and the most lines of the box, with its sides.
fn box_in(area: Rect) -> (u16, u16) {
    let least = area.width.saturating_sub(4).min(76);
    let wide = (area.width / 4 * 3).clamp(least, 120);
    (wide, area.height.saturating_sub(2))
}

fn is_rule(line: &Line) -> bool {
    matches!(line.as_slice(), [(_, Style::Rule)])
}

fn place_of_caret(lines: &[Line]) -> Option<(u16, u16)> {
    lines.iter().enumerate().find_map(|(row, line)| {
        let at = line.iter().position(|(_, style)| *style == Style::Caret)?;
        let before = line[..at].iter().map(|(text, _)| Span::raw(text).width());
        Some((before.sum::<usize>() as u16, row as u16))
    })
}

fn row_of(line: &Line, theme: &Theme) -> Row<'static> {
    let spans = line.iter();
    let spans = spans.map(|(text, style)| Span::styled(text.clone(), look_of(*style, theme)));
    Row::from(spans.collect::<Vec<_>>())
}

fn look_of(style: Style, theme: &Theme) -> Look {
    let look = Look::default();
    let bold = Modifier::BOLD;
    match style {
        Style::Plain => look.fg(theme.text),
        Style::Accent => asks_style(theme),
        Style::Rule => look.fg(theme.border),
        Style::Key => look.fg(theme.keyhint_key).add_modifier(bold),
        Style::Dim => look.fg(theme.dim),
        Style::Bold => look.fg(theme.text).add_modifier(bold),
        Style::Done => look.fg(theme.status_done),
        Style::Error => look.fg(theme.error),
        Style::Chosen if theme.accent_secondary == Color::Reset => {
            look.add_modifier(bold | Modifier::REVERSED)
        }
        Style::Chosen => {
            let look = look.fg(theme.on_accent).bg(theme.accent_secondary);
            look.add_modifier(bold)
        }
        // The terminal's own cursor stands there.
        Style::Field | Style::Caret if theme.selection_bg == Color::Reset => {
            look.add_modifier(Modifier::UNDERLINED)
        }
        Style::Field | Style::Caret => look.fg(theme.selection_fg).bg(theme.selection_bg),
    }
}

/// The key of a form, as `electricity_ask::Keys` has it for the bytes of a terminal.
fn key_of(key: &KeyEvent) -> Option<Key> {
    let has = |modifier| key.modifiers.contains(modifier);
    let (ctrl, alt) = (has(KeyModifiers::CONTROL), has(KeyModifiers::ALT));
    let shift = has(KeyModifiers::SHIFT);
    Some(match key.code {
        KeyCode::Char(c) if ctrl && !alt => match c.to_ascii_lowercase() {
            'a' => Key::Home,
            'b' => Key::Left,
            'd' => Key::Delete,
            'e' => Key::End,
            'f' => Key::Right,
            'g' => Key::Editor,
            'h' => Key::Backspace,
            'j' => Key::NewLine,
            'n' => Key::Down,
            'p' => Key::Up,
            'u' => Key::DeleteLine,
            'w' => Key::DeleteWord,
            _ => return None,
        },
        KeyCode::Char('b') if alt && !ctrl => Key::WordLeft,
        KeyCode::Char('f') if alt && !ctrl => Key::WordRight,
        KeyCode::Char(_) if alt != ctrl => return None,
        KeyCode::Char(c) => Key::Text(c.to_string()),
        KeyCode::Enter if ctrl || alt || shift => Key::NewLine,
        KeyCode::Enter => Key::Enter,
        KeyCode::Tab if shift => Key::BackTab,
        KeyCode::Tab => Key::Tab,
        KeyCode::BackTab => Key::BackTab,
        KeyCode::Esc => Key::Esc,
        KeyCode::Up if alt => Key::AltUp,
        KeyCode::Down if alt => Key::AltDown,
        KeyCode::Up => Key::Up,
        KeyCode::Down => Key::Down,
        KeyCode::Left if alt || ctrl => Key::WordLeft,
        KeyCode::Right if alt || ctrl => Key::WordRight,
        KeyCode::Left => Key::Left,
        KeyCode::Right => Key::Right,
        KeyCode::Home => Key::Home,
        KeyCode::End => Key::End,
        KeyCode::PageUp => Key::PageUp,
        KeyCode::PageDown => Key::PageDown,
        KeyCode::Backspace if alt => Key::DeleteWord,
        KeyCode::Backspace => Key::Backspace,
        KeyCode::Delete => Key::Delete,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use electricity_ask::folder::{OpenQuestion, QuestionsOfRun};
    use electricity_ask::{Keys, Sent};
    use electricity_value::Dict;
    use tempfile::TempDir;

    const RUN: &str = "a5c00000-run";

    fn dict(json: &serde_json::Value) -> Dict {
        let value = electricity_json::loads(&json.to_string()).unwrap();
        value.as_dict().unwrap().clone()
    }

    /// A run with one question, whose folder goes with what this gives.
    struct Asks {
        question: OpenQuestion,
        run: QuestionsOfRun,
        dir: TempDir,
    }

    impl Asks {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let about = dict(&serde_json::json!({"document": "ship.yml"}));
            let run = QuestionsOfRun::new(RUN, about).within(dir.path().join("questions"));
            let mut run = run;
            let question = Self::ask(&mut run, "prime.ship.go");
            Asks { question, run, dir }
        }

        fn ask(run: &mut QuestionsOfRun, path: &str) -> OpenQuestion {
            let field = serde_json::json!({"name": "value", "question": "Go?", "type": "string"});
            let form = serde_json::json!({"title": "Go?", "single": true, "fields": [field]});
            let asked = serde_json::json!({"path": path, "form": form});
            run.ask(dict(&asked)).unwrap()
        }

        fn opened(&self) -> Answering {
            let mut answering = Answering::within(Some(self.dir.path().join("questions")));
            answering.open(Some(RUN), CtrlC::LeavesOsi);
            answering
        }
    }

    /// What [`Answering::look`] finds the next time that it looks.
    fn look(answering: &mut Answering) -> Looked {
        std::thread::sleep(LOOKS);
        answering.look(&mut EventReader::without_a_terminal(), |_| None)
    }

    fn says(answering: &mut Answering) -> Option<String> {
        look(answering).said.map(|said| said.line(80))
    }

    /// Types *text* and sends the form. What is said once that has come to something.
    fn send(answering: &mut Answering, text: &str) -> Option<String> {
        if !text.is_empty() {
            answering.key(&Key::Text(text.to_string()));
        }
        answering.key(&Key::Enter);
        let is_sent = |it: &Answering| it.open.as_ref().is_some_and(|open| open.sent.is_some());
        assert!(is_sent(answering));
        let deadline = Instant::now() + TAKES * 10;
        loop {
            let said = says(answering);
            if !is_sent(answering) {
                return said;
            }
            assert!(Instant::now() < deadline, "nothing came of the answer");
        }
    }

    fn path_of_open(answering: &Answering) -> String {
        path_of(&answering.open.as_ref().unwrap().question)
    }

    fn shows(answering: &mut Answering, text: &str) -> bool {
        let id = &answering.open.as_ref().unwrap().id;
        let form = answering.forms.get_mut(id).unwrap();
        form.resize((76, 20));
        let lines = form.lines(&Clock::default());
        let words = lines
            .iter()
            .flatten()
            .flat_map(|(text, _)| text.split_whitespace());
        words.collect::<Vec<_>>().join(" ").contains(text)
    }

    #[test]
    fn an_answer_the_run_has_not_looked_at_closes_the_form_and_keeps_its_text() {
        let mut asks = Asks::new();
        let _second = Asks::ask(&mut asks.run, "prime.ship.who");
        let mut answering = asks.opened();
        let said = send(&mut answering, "plan");
        let waits = "go: the run hasn't looked at the answer yet: it will once it goes on";
        assert_eq!(said.as_deref(), Some(waits));
        assert!(!answering.is_open(), "{}", path_of_open(&answering));
        // The run goes on, and refuses it.
        let sent = asks.question.answer().unwrap();
        assert_eq!(sent.given, "plan".into());
        asks.question.refuse(&sent, vec!["no".into()]).unwrap();
        // It is put off, so the other one is first.
        answering.open(Some(RUN), CtrlC::LeavesOsi);
        assert_eq!(path_of_open(&answering), "prime.ship.who");
        answering.key(&Key::Esc);
        answering.open(Some(RUN), CtrlC::LeavesOsi);
        assert_eq!(path_of_open(&answering), "prime.ship.go");
        send(&mut answering, "");
        assert_eq!(asks.question.answer().unwrap().given, "plan".into());
    }

    #[test]
    fn an_answer_behind_one_that_waits_stays_in_the_form() {
        let mut asks = Asks::new();
        let mut answering = asks.opened();
        let other = |asks: &Asks| asks.question.send("other".into(), "terminal").unwrap();
        assert!(other(&asks));
        assert_eq!(send(&mut answering, "plan"), None);
        assert!(answering.is_open() && shows(&mut answering, ANOTHER_WAITS));
        // The run refuses the other one, and it is the turn of this one.
        let sent = asks.question.answer().unwrap();
        asks.question.refuse(&sent, vec!["no".into()]).unwrap();
        send(&mut answering, "");
        let sent = asks.question.answer().unwrap();
        assert_eq!((sent.given.clone(), &*sent.source), ("plan".into(), FROM));
        asks.question.refuse(&sent, vec!["no".into()]).unwrap();
        // The run takes the other one.
        assert!(other(&asks));
        answering.open(Some(RUN), CtrlC::LeavesOsi);
        assert_eq!(send(&mut answering, ""), None);
        assert_eq!(says(&mut answering), None);
        asks.question.take();
        let said = says(&mut answering);
        assert_eq!(said.as_deref(), Some("go was answered in the terminal"));
        assert!(!answering.is_open() && answering.forms.is_empty());
    }

    #[test]
    fn the_countdown_stands_from_the_first_key_until_the_form_is_closed() {
        let asks = Asks::new();
        asks.question.write_clock(600_000, false).unwrap();
        let mut answering = asks.opened();
        let clock = |it: &Answering| it.open.as_ref().unwrap().clock(None, Utc::now());
        assert!(!asks.question.is_held() && !clock(&answering).stands);
        answering.key(&Key::Text("x".to_string()));
        assert!(asks.question.is_held() && clock(&answering).stands);
        answering.key(&Key::Esc);
        assert!(!answering.is_open() && !asks.question.is_held());
        answering.open(Some(RUN), CtrlC::LeavesOsi);
        answering.key(&Key::Text("y".to_string()));
        assert!(asks.question.is_held());
        drop(answering);
        assert!(!asks.question.is_held());
    }

    #[test]
    fn without_a_countdown_nothing_is_held() {
        let asks = Asks::new();
        let mut answering = asks.opened();
        answering.key(&Key::Text("x".to_string()));
        assert!(!asks.question.folder.join("hold.json").exists());
    }

    #[test]
    fn a_run_that_ends_closes_the_form() {
        let Asks { question, run, dir } = Asks::new();
        let mut answering = Answering::within(Some(dir.path().join("questions")));
        answering.open(Some(RUN), CtrlC::LeavesOsi);
        assert_eq!(says(&mut answering), None);
        assert!(answering.is_open());
        drop((question, run));
        let said = says(&mut answering);
        let gone = "go doesn't wait for an answer any more";
        assert_eq!(said.as_deref(), Some(gone));
        assert!(!answering.is_open() && answering.forms.is_empty());
    }

    /// Nobody removes the folder of such a run at once.
    #[test]
    fn a_run_that_was_killed_closes_the_form() {
        let asks = Asks::new();
        let mut answering = asks.opened();
        let run = asks.question.folder.parent().unwrap();
        // Another file is there, which nobody holds.
        std::fs::remove_file(run.join("lock")).unwrap();
        std::fs::write(run.join("lock"), "").unwrap();
        let said = says(&mut answering);
        let gone = "go doesn't wait for an answer any more";
        assert_eq!(said.as_deref(), Some(gone));
        assert!(asks.question.folder.join("question.json").exists());
    }

    /// Its process has gone, and the run can go on if *document* is there.
    fn paused(document: bool) -> Asks {
        let dir = tempfile::tempdir().unwrap();
        if document {
            std::fs::write(dir.path().join("ship.yml"), "effects: []").unwrap();
        }
        let about = dict(&serde_json::json!({
            "document": "ship.yml", "cwd": dir.path(), "engine": "electricity",
            "arguments": {"orchestration": "ship.yml"},
        }));
        let mut run = QuestionsOfRun::new(RUN, about).within(dir.path().join("questions"));
        let question = Asks::ask(&mut run, "prime.ship.go");
        let folder = dir.path().join("questions").join(RUN);
        std::fs::write(folder.join("state.json"), "{}").unwrap();
        std::fs::remove_file(folder.join("lock")).unwrap();
        Asks { question, run, dir }
    }

    fn draw(answering: &mut Answering) {
        let screen = ratatui::backend::TestBackend::new(80, 24);
        let mut terminal = ratatui::Terminal::new(screen).unwrap();
        let theme = Theme::for_name(crate::theme::ThemeName::CatppuccinMocha);
        let drawn = terminal.draw(|frame| answering.draw(frame, None, &theme));
        drawn.unwrap();
    }

    /// The form of a paused run, on a computer that has its engine.
    fn opened_with_an_engine(asks: &Asks) -> Answering {
        let mut answering = Answering::with_every_engine(asks.dir.path().join("questions"));
        answering.open(Some(RUN), CtrlC::LeavesOsi);
        answering
    }

    #[test]
    fn the_answer_to_a_paused_run_stays_and_lets_it_go_on() {
        let asks = paused(true);
        asks.question.write_clock(600_000, false).unwrap();
        let mut answering = opened_with_an_engine(&asks);
        assert!(answering.is_open() && answering.goes_on().is_none());
        // It is open as long as nobody else goes on with the run.
        assert_eq!(says(&mut answering), None);
        assert!(answering.is_open());
        assert_eq!(send(&mut answering, "plan").as_deref(), Some(STARTING));
        assert!(!answering.is_open() && !asks.question.is_held());
        // The screen says it first.
        assert!(answering.goes_on().is_none());
        draw(&mut answering);
        let run = answering.goes_on().unwrap();
        assert_eq!((run.run_id.as_str(), run.is_paused), (RUN, true));
        let sent = asks.question.answer().unwrap();
        assert_eq!((sent.given, &*sent.source), ("plan".into(), FROM));
        // It didn't start: `a` tries again, and doesn't ask again.
        answering.open(Some(RUN), CtrlC::LeavesOsi);
        assert!(!answering.is_open());
        draw(&mut answering);
        assert!(answering.goes_on().is_none(), "nothing has said it yet");
        assert_eq!(says(&mut answering).as_deref(), Some(STARTING));
        draw(&mut answering);
        assert_eq!(answering.goes_on().unwrap().run_id, RUN);
        assert_eq!(says(&mut answering), None);
    }

    #[test]
    fn why_a_paused_run_cannot_go_on_is_said_before_anybody_types() {
        let asks = paused(false);
        let mut answering = asks.opened();
        assert!(!answering.is_open() && answering.goes_on().is_none());
        let said = says(&mut answering).unwrap();
        let gone = "this run can't go on: ship.yml has gone from ";
        assert!(said.starts_with(gone), "{said}");
    }

    #[test]
    fn a_paused_run_that_somebody_else_goes_on_with_closes_the_form() {
        let asks = paused(true);
        let mut answering = opened_with_an_engine(&asks);
        let folder = asks.dir.path().join("questions");
        std::fs::rename(folder.join(RUN), folder.join("another-run")).unwrap();
        let said = says(&mut answering);
        assert_eq!(
            said.as_deref(),
            Some("Somebody else goes on with this run already.")
        );
        assert!(!answering.is_open() && answering.goes_on().is_none());
    }

    #[test]
    fn a_question_of_a_newer_version_is_not_opened() {
        let asks = Asks::new();
        let file = asks.question.folder.join("question.json");
        let text = std::fs::read_to_string(&file).unwrap();
        let newer = text.replacen("\"v\": 1", "\"v\": 2", 1);
        assert_ne!(newer, text);
        std::fs::write(&file, newer).unwrap();
        let mut answering = asks.opened();
        assert!(!answering.is_open());
        let said = says(&mut answering).unwrap();
        assert!(said.contains("newer version of Circuitry"), "{said}");
    }

    #[test]
    fn a_run_without_a_question_says_so() {
        let mut answering = Answering::within(Some(PathBuf::from("no-such-folder")));
        answering.open(Some(RUN), CtrlC::LeavesOsi);
        let said = says(&mut answering);
        assert_eq!(said.as_deref(), Some("nothing waits for your answer here"));
        assert_eq!(look(&mut answering), Looked::default());
    }

    /// What crossterm makes of a key, and the bytes that a terminal sends for it, which the
    /// form of a run's own terminal reads.
    #[test]
    fn a_key_is_the_same_as_in_the_terminal_of_the_run() {
        use KeyCode::{BackTab, Backspace, Char, Delete, Down, End, Enter, Esc, Home};
        use KeyCode::{Left, PageDown, PageUp, Right, Tab, Up};
        const NONE: KeyModifiers = KeyModifiers::NONE;
        const SHIFT: KeyModifiers = KeyModifiers::SHIFT;
        const CTRL: KeyModifiers = KeyModifiers::CONTROL;
        const ALT: KeyModifiers = KeyModifiers::ALT;
        let ctrl = ('a'..='y').filter(|c| !"cijm".contains(*c));
        let ctrl = ctrl.map(|c| (Char(c), CTRL, vec![c as u8 - b'a' + 1]));
        let others = [
            (Char('q'), NONE, "q"),
            (Char('T'), SHIFT, "T"),
            (Char('é'), NONE, "é"),
            (Char(' '), NONE, " "),
            (Enter, NONE, "\r"),
            (Char('j'), CTRL, "\n"),
            (Enter, ALT, "\x1b\r"),
            (Tab, NONE, "\t"),
            (BackTab, SHIFT, "\x1b[Z"),
            (Esc, NONE, "\x1b"),
            (Backspace, NONE, "\x7f"),
            (Backspace, ALT, "\x1b\x7f"),
            (Delete, NONE, "\x1b[3~"),
            (Up, NONE, "\x1b[A"),
            (Down, NONE, "\x1b[B"),
            (Right, NONE, "\x1b[C"),
            (Left, NONE, "\x1b[D"),
            (Up, ALT, "\x1b[1;3A"),
            (Down, ALT, "\x1b[1;3B"),
            (Right, ALT, "\x1b[1;3C"),
            (Left, ALT, "\x1b[1;3D"),
            (Right, CTRL, "\x1b[1;5C"),
            (Left, CTRL, "\x1b[1;5D"),
            (Char('b'), ALT, "\x1bb"),
            (Char('f'), ALT, "\x1bf"),
            (Char('x'), ALT, "\x1bx"),
            (Home, NONE, "\x1b[H"),
            (End, NONE, "\x1b[F"),
            (PageUp, NONE, "\x1b[5~"),
            (PageDown, NONE, "\x1b[6~"),
        ];
        let others = others.map(|(code, modifiers, sent)| (code, modifiers, sent.into()));
        for (code, modifiers, sent) in ctrl.chain(others) {
            let mut keys = Keys::default();
            let mut there = keys.take(&sent);
            there.extend(keys.nothing_follows());
            let here = key_of(&KeyEvent::new(code, modifiers)).map(Sent::Key);
            assert_eq!(Vec::from_iter(here), there, "{modifiers:?} {code:?}");
        }
    }
}
