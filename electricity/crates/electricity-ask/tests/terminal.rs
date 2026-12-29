//! The terminal on which a run's questions are answered (`tests/ask/test_terminal.py`).

use electricity_ask::terminal::{Asked, Input, Shown, Terminal, Typed};
use electricity_ask::{PlainForm, ReadOptions, read_form};
use electricity_value::{Dict, Value};
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::io;
use std::rc::Rc;
use std::time::Duration;

type Line = io::Result<Option<Vec<u8>>>;

/// A terminal with somebody in front of it.
#[derive(Clone, Default)]
struct Desk {
    lines: Rc<RefCell<VecDeque<Line>>>,
    is_behind: Rc<Cell<bool>>,
    screen: Rc<RefCell<String>>,
    time: Rc<Cell<Duration>>,
}

impl Input for Desk {
    fn is_ours(&self) -> bool {
        !self.is_behind.get()
    }

    fn is_there(&mut self) -> bool {
        assert!(self.is_ours(), "a program in the background is stopped");
        !self.lines.borrow().is_empty()
    }

    fn line(&mut self) -> Line {
        self.lines.borrow_mut().pop_front().expect("a line")
    }

    fn discard(&mut self) {
        assert!(self.is_ours(), "a program in the background is stopped");
        self.lines.borrow_mut().clear();
    }
}

impl Desk {
    fn terminal(&self) -> Terminal {
        let (screen, time) = (Rc::clone(&self.screen), Rc::clone(&self.time));
        time.set(Duration::from_secs(100));
        let write = move |text: &str| {
            screen.borrow_mut().push_str(text);
            Ok(())
        };
        Terminal::new(
            Box::new(self.clone()),
            Box::new(write),
            Box::new(move || time.get()),
        )
    }

    fn typed(&self, line: &str) {
        let line = Some(line.as_bytes().to_vec());
        self.lines.borrow_mut().push_back(Ok(line));
    }

    fn ctrl_d(&self) {
        self.lines.borrow_mut().push_back(Ok(None));
    }

    fn passes(&self, ms: u64) {
        self.time.set(self.time.get() + Duration::from_millis(ms));
    }

    /// What it shows since the last time.
    fn shown(&self) -> String {
        std::mem::take(&mut self.screen.borrow_mut())
    }
}

fn form(question: &str) -> Value {
    let params = Dict::from_iter([(Value::from("question"), Value::from(question))]);
    let options = ReadOptions {
        step: question,
        is_open: &|_| false,
        more_to_come: false,
        places: None,
    };
    read_form(&params, &options).form.expect("a form").data
}

fn asks<'a>(terminal: &'a Terminal, name: &str, form: &'a Value) -> Shown<'a> {
    let asked = Asked {
        path: name.to_string(),
        title: format!("{name}?"),
        introduction: format!("[{name}]\n"),
        elsewhere: format!("Elsewhere {name}."),
        command: format!("cof answer {name}"),
    };
    terminal.ask(asked, PlainForm::new(form, None))
}

#[test]
fn one_question_at_a_time_the_oldest_first() {
    let (desk, forms) = (Desk::default(), [form("first?"), form("second?")]);
    let terminal = desk.terminal();
    let mut first = asks(&terminal, "first", &forms[0]);
    let mut second = asks(&terminal, "second", &forms[1]);
    desk.typed("typed before it was shown\n");
    assert_eq!((second.turn(), first.turn()), (None, None));
    assert_eq!(desk.shown(), "\x07[first]\n\nfirst?\nText: ");
    desk.typed("\n");
    desk.typed("one\r\n");
    assert_eq!(second.turn(), None);
    assert_eq!(first.turn(), Some(Typed::Answer(Value::from("one"))));
    assert_eq!(desk.shown(), "This needs an answer.\nText: ");
    desk.typed("half of a line");
    first.is_answered("It is one.".to_string());
    assert_eq!(second.turn(), None);
    assert_eq!(desk.shown(), "It is one.\n\x07[second]\n\nsecond?\nText: ");
    drop(second);
    assert_eq!(desk.shown(), "\n");
}

#[test]
fn a_question_that_was_put_off_comes_back_with_enter() {
    let (desk, forms) = (Desk::default(), [form("first?"), form("second?")]);
    let terminal = desk.terminal();
    let mut first = asks(&terminal, "first", &forms[0]);
    let mut second = asks(&terminal, "second", &forms[1]);
    first.turn();
    desk.shown();
    desk.ctrl_d();
    assert_eq!(first.turn(), Some(Typed::PutOff));
    second.turn();
    assert_eq!(
        desk.shown(),
        "\nPut off.\nElsewhere first.\n\x07[second]\n\nsecond?\nText: "
    );
    desk.ctrl_d();
    second.turn();
    assert_eq!(
        desk.shown(),
        "\nPut off. Enter shows it again.\nElsewhere second.\n"
    );
    desk.ctrl_d();
    first.turn();
    first.turn();
    desk.typed("\n");
    second.turn();
    first.turn();
    assert_eq!(desk.shown(), "");
    first.turn();
    assert_eq!(desk.shown(), "[first]\n\nfirst?\nText: ");
}

#[test]
fn a_run_in_the_background_reads_nothing() {
    let (desk, forms) = (Desk::default(), form("first?"));
    let terminal = desk.terminal();
    let mut first = asks(&terminal, "first", &forms);
    desk.is_behind.set(true);
    first.turn();
    first.turn();
    assert_eq!(
        desk.shown(),
        "first waits for an answer: first?\nElsewhere first.\n"
    );
    desk.is_behind.set(false);
    first.turn();
    assert_eq!(desk.shown(), "[first]\n\nfirst?\nText: ");
    // As after Ctrl-Z and `fg`.
    desk.passes(60_000);
    first.turn();
    assert_eq!(desk.shown(), "\n\nfirst?\nText: ");
    desk.is_behind.set(true);
    first.is_answered("Answered.".to_string());
    assert_eq!(desk.shown(), "\nAnswered.\n");
}

#[test]
fn a_line_that_is_no_text_and_a_terminal_that_has_gone() {
    let (desk, forms) = (Desk::default(), form("first?"));
    let terminal = desk.terminal();
    let mut first = asks(&terminal, "first", &forms);
    first.turn();
    desk.shown();
    desk.lines
        .borrow_mut()
        .push_back(Ok(Some(vec![0xff, b'\n'])));
    assert_eq!(first.turn(), Some(Typed::Something));
    assert_eq!(
        desk.shown(),
        "That can't be taken: it isn't UTF-8 text\n\nfirst?\nText: "
    );
    first.refused("it has gone");
    assert!(
        desk.shown()
            .starts_with("\nThe answer can't be taken: it has gone\n")
    );
    let gone = io::Error::from_raw_os_error(5);
    desk.lines.borrow_mut().push_back(Err(gone));
    desk.typed("x\n");
    assert_eq!((first.turn(), first.turn()), (None, None));
    first.is_answered("Answered.".to_string());
    assert_eq!(desk.shown(), "");
}
