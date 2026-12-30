//! The terminal of a run, on which its questions are drawn ([`DrawnForm`]) and answered
//! key by key (`ask/drawn_terminal.py`).
//!
//! As with [`crate::terminal`], one question is shown at a time, the oldest first. The
//! form stands below the lines of the run ([`Screen`]). While none is shown, the
//! terminal has the settings that it had before.

use crate::colors::Colors;
use crate::drawn::{Clock, Did, DrawnForm, answered, put_off};
use crate::keys::{Keys, Sent};
use crate::terminal::{Asked, Typed};
use electricity_platform::errors::strerror;
use electricity_platform::private_files::temp_dir;
use electricity_platform::screen::Screen;
use electricity_platform::terminal::TypedLines;
use electricity_value::cancel::WithAnEditor;
use electricity_value::pycompat::shlex_split;
use electricity_value::{CancellationToken, Value};
use std::cell::RefCell;
use std::io::{self, IsTerminal};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// Below this, the plain form asks.
const SMALLEST: (u16, u16) = (60, 16);
/// How often the clock of a form is looked at.
const CLOCK: Duration = Duration::from_millis(200);
/// How often whoever works in an editor counts as typing.
const EDITING: Duration = Duration::from_secs(30);
const CLOSES: Duration = Duration::from_secs(2);
/// The Ctrl-C that has ended an editor can still be on its way to this program.
const ON_ITS_WAY: Duration = Duration::from_millis(50);
const ASK_FOR_BACKGROUND: &str = "\x1b]11;?\x1b\\";

/// Whether a form can be drawn on a terminal of *size*, and is wanted.
fn is_drawable(size: Option<(u16, u16)>, environ: impl Fn(&str) -> Option<String>) -> bool {
    let term = environ("TERM").unwrap_or_default();
    let forms = environ("CIRCUITRY_FORMS").unwrap_or_default();
    !matches!(term.as_str(), "" | "dumb")
        && forms.trim().to_lowercase() != "plain"
        && size.is_some_and(|(wide, high)| wide >= SMALLEST.0 && high >= SMALLEST.1)
}

fn variable(name: &str) -> Option<String> {
    std::env::var(name).ok()
}

pub struct DrawnTerminal {
    state: RefCell<State>,
}

struct State {
    screen: Screen,
    input: TypedLines,
    colors: Colors,
    open: Vec<Open>,
    count: usize,
    /// The question that is on the screen.
    shows: Option<usize>,
    has_gone: bool,
}

struct Open {
    number: usize,
    is_put_off: bool,
    was_announced: bool,
}

impl std::fmt::Debug for DrawnTerminal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("DrawnTerminal")
    }
}

impl DrawnTerminal {
    /// The terminal that this program was started in, or None if no form can be drawn
    /// there, or somebody wants none.
    pub fn of_run() -> Option<Self> {
        let is_one = io::stdin().is_terminal() && io::stderr().is_terminal();
        if !is_one || !is_drawable(Screen::size_of_terminal(), variable) {
            return None;
        }
        Some(DrawnTerminal {
            state: RefCell::new(State {
                screen: Screen::default(),
                input: TypedLines::default(),
                colors: Colors::new(variable),
                open: Vec::new(),
                count: 0,
                shows: None,
                has_gone: false,
            }),
        })
    }

    /// A question of *run* that waits until what this gives is dropped.
    pub fn ask<'a>(
        &'a self,
        asked: Asked,
        form: DrawnForm<'a>,
        run: CancellationToken,
    ) -> ShownForm<'a> {
        let mut state = self.state.borrow_mut();
        state.count += 1;
        let number = state.count;
        state.open.push(Open {
            number,
            is_put_off: false,
            was_announced: false,
        });
        ShownForm {
            terminal: self,
            number,
            run,
            asked,
            form,
            keys: Keys::default(),
            size: (0, 0),
            looked_at: None,
            editor: None,
            said: None,
        }
    }
}

impl State {
    /// No question is shown now. *said* is a line that stays.
    fn leave(&mut self, said: Option<&str>) {
        self.shows = None;
        self.screen.put_back();
        self.say(said);
    }

    fn say(&self, said: Option<&str>) {
        if let Some(said) = said.filter(|_| !self.has_gone) {
            let _ = self.screen.write(&format!("{said}\n"));
        }
    }

    /// The columns and the lines for a form. Two lines stay for the run.
    fn size(&self) -> io::Result<(u16, u16)> {
        let (wide, high) = Screen::size_of_terminal().ok_or_else(io::Error::last_os_error)?;
        Ok((wide, high.saturating_sub(2).max(1)))
    }
}

struct Editor {
    program: Child,
    folder: PathBuf,
    counted_at: Instant,
    /// Ctrl-C is for it.
    _has_terminal: WithAnEditor,
}

/// A question that waits, on the terminal of its run.
pub struct ShownForm<'a> {
    terminal: &'a DrawnTerminal,
    number: usize,
    run: CancellationToken,
    asked: Asked,
    form: DrawnForm<'a>,
    keys: Keys,
    size: (u16, u16),
    looked_at: Option<Instant>,
    editor: Option<Editor>,
    /// The line that stays of it.
    said: Option<String>,
}

impl ShownForm<'_> {
    /// Show it if it is the one to be shown, and take what was typed.
    pub fn turn(&mut self, clock: &Clock) -> Option<Typed> {
        let mut state = self.terminal.state.borrow_mut();
        if state.has_gone {
            return None;
        }
        self.look(&mut state, clock).unwrap_or_else(|_| {
            // Nobody is there any more. The question waits for the others.
            state.has_gone = true;
            self.end_editor(&state);
            state.leave(None);
            None
        })
    }

    /// Whether the next turn is for a key, and not only for the clock.
    pub fn is_typed(&self) -> bool {
        let state = self.terminal.state.borrow();
        let is_shown = state.shows == Some(self.number) && self.editor.is_none();
        is_shown && state.screen.is_taken() && state.screen.is_typed()
    }

    /// The run hasn't taken the answer that was typed.
    pub fn refused(&mut self, why: &str, clock: &Clock) {
        let mut state = self.terminal.state.borrow_mut();
        if state.shows == Some(self.number) {
            self.form.refused(why);
            let _ = self.draw(&mut state, clock, true);
        }
    }

    /// It has its answer, which comes to *value*. *source* is where it is from, if not
    /// from here.
    pub fn is_answered(mut self, form: &Value, value: &Value, source: Option<&str>) {
        let wide = Screen::size_of_terminal().map_or(80, |size| size.0);
        let line = answered(&self.asked.path, form, value, source, wide);
        self.said = Some(self.terminal.state.borrow().colors.of(&line));
    }

    fn look(&mut self, state: &mut State, clock: &Clock) -> io::Result<Option<Typed>> {
        if self.editor.is_some() {
            return self.look_at_editor(state, clock);
        }
        let Some(at) = state.open.iter().position(|it| it.number == self.number) else {
            return Ok(None);
        };
        if !state.input.are_ours() {
            if !std::mem::replace(&mut state.open[at].was_announced, true) {
                state.screen.write(&self.asked.announcement())?;
            }
            // Its settings are those of another program by now.
            state.screen.lose();
            return Ok(None);
        }
        let Some(current) = state.open.iter().position(|it| !it.is_put_off) else {
            if at == 0 && state.input.has_line() && state.input.line()?.is_some() {
                state.open[at].is_put_off = false;
            }
            return Ok(None);
        };
        // While another one is in an editor, that has the terminal.
        if at != current || state.shows.is_some_and(|it| it != self.number) {
            return Ok(None);
        }
        if state.shows.is_none() {
            self.show(state, at, clock)?;
        } else if !state.screen.is_taken() {
            state.screen.take("")?;
            self.draw(state, clock, true)?;
        }
        self.take(state, at, clock)
    }

    fn show(&mut self, state: &mut State, at: usize, clock: &Clock) -> io::Result<()> {
        // What is typed before a question is there must not answer it.
        state.input.discard();
        self.size = state.size()?;
        // What was typed before it was put off is still there.
        self.form.resize(self.size);
        self.keys = Keys::default();
        state.shows = Some(self.number);
        let bell = match std::mem::replace(&mut state.open[at].was_announced, true) {
            true => "",
            false => "\x07",
        };
        state.screen.take(bell)?;
        if state.colors.asks_for_background {
            state.screen.write(ASK_FOR_BACKGROUND)?;
        }
        self.draw(state, clock, true)
    }

    fn draw(&mut self, state: &mut State, clock: &Clock, is_whole: bool) -> io::Result<()> {
        self.looked_at = Some(Instant::now());
        let lines = self.form.lines(clock);
        let lines = lines.iter().map(|line| state.colors.of(line)).collect();
        state.screen.draw(lines, is_whole)
    }

    fn take(&mut self, state: &mut State, at: usize, clock: &Clock) -> io::Result<Option<Typed>> {
        let size = state.size()?;
        if size != self.size {
            self.size = size;
            self.form.resize(size);
            self.draw(state, clock, true)?;
        }
        let keys = self.read(state)?;
        let has_keys = !keys.is_empty();
        let mut typed = None;
        for key in keys {
            let key = match key {
                Sent::Background(color) => {
                    state.colors.on(&color);
                    continue;
                }
                Sent::Pause => {
                    state.screen.pause_program();
                    return Ok(Some(Typed::Something));
                }
                Sent::Key(key) => key,
            };
            typed = Some(Typed::Something);
            match self.form.key(&key) {
                Did::Something => {}
                Did::Answer(answer) => {
                    self.draw(state, clock, true)?;
                    return Ok(Some(Typed::Answer(answer)));
                }
                Did::Later => {
                    self.put_off(state, at);
                    return Ok(Some(Typed::PutOff));
                }
                Did::Editor => {
                    self.edit(state, clock)?;
                    return Ok(typed);
                }
            }
        }
        if has_keys {
            self.draw(state, clock, true)?;
        } else if self.looked_at.is_none_or(|at| at.elapsed() >= CLOCK) {
            self.draw(state, clock, false)?;
        }
        Ok(typed)
    }

    fn read(&mut self, state: &mut State) -> io::Result<Vec<Sent>> {
        let mut found = Vec::new();
        let mut has_read = false;
        while state.input.has_line() {
            let Some(read) = state.input.line()? else {
                return Err(io::ErrorKind::UnexpectedEof.into());
            };
            has_read = true;
            found.extend(self.keys.take(&read));
        }
        Ok(match has_read {
            true => found,
            false => self.keys.nothing_follows(),
        })
    }

    fn put_off(&self, state: &mut State, at: usize) {
        state.open[at].is_put_off = true;
        // Enter is for the next question if there is one.
        let is_last = state.open.iter().all(|it| it.is_put_off);
        let line = put_off(&self.asked.path, Some(&self.asked.command), is_last);
        let line = state.colors.of(&line);
        state.leave(Some(&line));
    }

    // A text in an editor.

    fn edit(&mut self, state: &mut State, clock: &Clock) -> io::Result<()> {
        let named = |name| variable(name).filter(|it| !it.is_empty());
        let command = named("VISUAL").or_else(|| named("EDITOR"));
        let command = command.unwrap_or_else(|| "vi".to_string());
        let folder = match folder_with(self.form.text_to_edit()) {
            Ok(folder) => folder,
            Err(err) => {
                let why = strerror(&err);
                self.form
                    .not_edited(&format!("There can't be a file for the editor: {why}."));
                return self.draw(state, clock, true);
            }
        };
        let file = folder.join("answer.txt");
        state.screen.lend();
        let has_terminal = self.run.with_an_editor();
        let started = shlex_split(&command).and_then(|words| {
            let mut words = words.into_iter();
            let mut program = Command::new(words.next().unwrap_or_default());
            // stdout can be a file.
            program.args(words).arg(&file).stdout(own_stderr());
            program.spawn().map_err(|err| strerror(&err))
        });
        match started {
            Ok(program) => {
                state.screen.an_editor_runs(program.id(), &folder);
                self.editor = Some(Editor {
                    program,
                    folder,
                    counted_at: Instant::now(),
                    _has_terminal: has_terminal,
                });
                Ok(())
            }
            Err(why) => {
                let _ = std::fs::remove_dir_all(folder);
                self.form.not_edited(&format!(
                    "The editor '{command}' can't be opened: {why}. Set VISUAL or EDITOR to another one."
                ));
                state.screen.take("")?;
                self.draw(state, clock, true)
            }
        }
    }

    fn look_at_editor(&mut self, state: &mut State, clock: &Clock) -> io::Result<Option<Typed>> {
        let Some(editor) = &mut self.editor else {
            return Ok(None);
        };
        if editor.program.try_wait()?.is_none() {
            if editor.counted_at.elapsed() < EDITING {
                return Ok(None);
            }
            editor.counted_at = Instant::now();
            return Ok(Some(Typed::Something));
        }
        state.screen.no_editor_runs(false);
        match std::fs::read_to_string(editor.folder.join("answer.txt")) {
            Ok(text) => self.form.edited(&text),
            Err(_) => self
                .form
                .not_edited("The editor has left no text that can be read."),
        }
        self.end_editor(state);
        state.screen.take("")?;
        self.draw(state, clock, true)?;
        Ok(Some(Typed::Something))
    }

    fn end_editor(&mut self, state: &State) {
        let Some(mut editor) = self.editor.take() else {
            return;
        };
        if matches!(editor.program.try_wait(), Ok(None)) {
            state.screen.ask_to_end(editor.program.id());
            let asked = Instant::now();
            while matches!(editor.program.try_wait(), Ok(None)) && asked.elapsed() < CLOSES {
                std::thread::sleep(Duration::from_millis(10));
            }
            state.screen.no_editor_runs(true);
        }
        std::thread::sleep(ON_ITS_WAY);
        let _ = std::fs::remove_dir_all(&editor.folder);
    }
}

impl Drop for ShownForm<'_> {
    fn drop(&mut self) {
        let mut state = self.terminal.state.borrow_mut();
        let state = &mut *state;
        state.open.retain(|it| it.number != self.number);
        if state.shows != Some(self.number) {
            state.say(self.said.as_deref());
            return;
        }
        self.end_editor(state);
        if state.input.are_ours() {
            // What is typed there must not answer the next question.
            state.input.discard();
        }
        state.leave(self.said.as_deref());
    }
}

/// This program's stderr, as the stdout of another one.
fn own_stderr() -> Stdio {
    #[cfg(unix)]
    {
        use std::os::fd::AsFd;
        let stderr = io::stderr().as_fd().try_clone_to_owned();
        stderr.map_or_else(|_| Stdio::inherit(), Stdio::from)
    }
    #[cfg(not(unix))]
    Stdio::inherit()
}

/// A new folder with *text* in `answer.txt`.
fn folder_with(text: &str) -> io::Result<PathBuf> {
    let folder = temp_dir(&std::env::temp_dir().join("circuitry-answer-"))?;
    if let Err(err) = std::fs::write(folder.join("answer.txt"), text) {
        let _ = std::fs::remove_dir_all(&folder);
        return Err(err);
    }
    Ok(folder)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_form_is_drawn_where_there_is_room_and_it_is_wanted() {
        let on = |size, environ: &'static [(&str, &str)]| {
            let find = |name: &str| environ.iter().find(|it| it.0 == name);
            is_drawable(size, |name| find(name).map(|it| it.1.to_string()))
        };
        let xterm: &[(&str, &str)] = &[("TERM", "xterm")];
        assert!(on(Some((60, 16)), xterm));
        assert!(!on(Some((59, 16)), xterm));
        assert!(!on(Some((60, 15)), xterm));
        assert!(!on(None, xterm));
        assert!(!on(Some((100, 40)), &[("TERM", "dumb")]));
        assert!(!on(Some((100, 40)), &[]));
        let plain = &[("TERM", "xterm"), ("CIRCUITRY_FORMS", " Plain")];
        assert!(!on(Some((100, 40)), plain));
        let empty = &[("TERM", "xterm"), ("CIRCUITRY_FORMS", "")];
        assert!(on(Some((100, 40)), empty));
    }
}
