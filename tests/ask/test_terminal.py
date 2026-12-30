"""The terminal on which a run's questions are answered (``ask/terminal.py``)."""

from __future__ import annotations

import io
import logging
from collections.abc import Iterator
from typing import Any

import pytest
from rich.console import Console
from rich.live import Live

from circuitry import output
from circuitry.ask.form import read_form
from circuitry.ask.plain import PlainForm
from circuitry.ask.terminal import Asked, Terminal, Typed
from circuitry.cli.logging_setup import configure_cli_logging, reset_cli_logging


class Keys:
    """What somebody types: a line, None for Ctrl-D, or an error."""

    def __init__(self) -> None:
        self.lines: list[str | Exception | None] = []
        self.is_in_front = True

    def is_ours(self) -> bool:
        return self.is_in_front

    def is_there(self) -> bool:
        assert self.is_in_front, "a program in the background that reads is stopped"
        return bool(self.lines)

    def line(self) -> str | None:
        line = self.lines.pop(0)
        if isinstance(line, Exception):
            raise line
        return line

    def discard(self) -> None:
        assert self.is_in_front, "a program in the background that does this is stopped"
        self.lines.clear()


class Desk:
    """A terminal with somebody in front of it."""

    def __init__(self) -> None:
        self.keys = Keys()
        self.screen = ""
        self.time = 100.0
        self.terminal = Terminal(self.keys, self._write, now=lambda: self.time)

    def _write(self, text: str) -> None:
        self.screen += text

    def asks(self, name: str, **params: Any) -> Asked:
        form = read_form({"question": f"{name}?", **params}, step=name).form
        assert form is not None
        asked = Asked(name, f"{name}?", f"[{name}]\n", PlainForm(form.data), f"Elsewhere {name}.")
        self.terminal.ask(asked)
        return asked

    def turn(self, *asked: Asked, typed: Any = ()) -> list[Typed | None]:
        """A turn of each, with what was typed since, and what it shows."""
        self.keys.lines += typed
        return [self.terminal.turn(each) for each in asked]

    def new(self) -> str:
        shown, self.screen = self.screen, ""
        return shown


@pytest.fixture
def desk() -> Desk:
    return Desk()


@pytest.fixture(autouse=True)
def nothing_stays_hidden() -> Iterator[None]:
    yield
    output.before_others_write = None
    output.show_live_regions()


def test_a_spinner_that_comes_back_takes_no_line_away() -> None:
    file = io.StringIO()
    console = Console(file=file, force_terminal=True, width=40, height=10, color_system=None)
    live = Live("one\ntwo", console=console, auto_refresh=False, transient=True)
    with output.hidden_by_questions(live):
        live.refresh()
        output.hide_live_regions()
        file.write("answered\n")
        output.show_live_regions()
        live.refresh()
    goes_up = "\x1b[1A"
    assert goes_up not in file.getvalue().partition("answered")[2].partition("two")[0]


def test_one_question_at_a_time_the_oldest_first(desk: Desk) -> None:
    first, second = desk.asks("first"), desk.asks("second")
    assert desk.turn(second, first, second) == [None] * 3
    assert desk.new() == "\a[first]\n\nfirst?\nText: "
    assert desk.turn(second, first, typed=["", "one"]) == [None, Typed(is_answered=True, answer="one")]
    assert desk.new() == "This needs an answer.\nText: "
    desk.terminal.close(first, "It is one.")
    assert desk.turn(second) == [None]
    assert desk.new() == "It is one.\n\a[second]\n\nsecond?\nText: "


def test_what_was_typed_before_a_question_is_no_answer_to_it(desk: Desk) -> None:
    asked = desk.asks("first", default="x")
    assert desk.turn(asked, typed=["", "ls"]) == [None]
    assert desk.keys.lines == []
    desk.keys.lines.append("half of an answer")
    desk.terminal.close(asked, "Somebody else was faster.")
    assert desk.keys.lines == []
    assert desk.screen.endswith("Text (Enter: x): \nSomebody else was faster.\n")


def test_what_others_write_stands_above_the_question(desk: Desk) -> None:
    asked = desk.asks("first")
    desk.turn(asked)
    desk.new()
    desk.terminal.others_write()
    desk.terminal.others_write()
    desk.time += 0.9
    desk.turn(asked)
    assert desk.new() == "\n"
    desk.time += 0.2
    desk.turn(asked)
    desk.turn(asked)
    assert desk.new() == "\nfirst?\nText: "


def test_a_question_that_was_put_off_comes_back_with_enter(desk: Desk) -> None:
    first, second = desk.asks("first"), desk.asks("second")
    desk.turn(first)
    desk.new()
    assert desk.turn(first, second, typed=[None]) == [Typed(is_put_off=True), None]
    assert desk.new() == "\nPut off.\nElsewhere first.\n\a[second]\n\nsecond?\nText: "
    desk.turn(second, typed=[None])
    assert desk.new() == "\nPut off. Enter shows it again.\nElsewhere second.\n"
    desk.turn(first, second)
    assert desk.new() == ""
    desk.turn(second, first, typed=[None, ""])
    assert desk.new() == ""
    desk.turn(first, second)
    assert desk.new() == ""
    desk.turn(first, second)
    assert desk.new() == "[first]\n\nfirst?\nText: "


def test_a_run_in_the_background_reads_nothing(desk: Desk) -> None:
    asked = desk.asks("first")
    desk.keys.is_in_front = False
    desk.turn(asked)
    desk.turn(asked)
    assert desk.new() == "first waits for an answer: first?\nElsewhere first.\n"
    desk.keys.is_in_front = True
    desk.turn(asked)
    assert desk.new() == "[first]\n\nfirst?\nText: "
    desk.keys.is_in_front = False
    desk.terminal.close(asked, "Answered.")
    assert desk.new() == "\nAnswered.\n"


def test_a_question_is_shown_again_after_the_program_was_stopped(desk: Desk) -> None:
    asked = desk.asks("first")
    desk.turn(asked)
    desk.new()
    desk.time += 60
    desk.turn(asked)
    assert desk.new() == "\n\nfirst?\nText: "


def test_a_line_that_is_no_text(desk: Desk) -> None:
    asked = desk.asks("first")
    desk.turn(asked)
    desk.new()
    assert desk.turn(asked, typed=[ValueError("it isn't UTF-8 text")]) == [Typed()]
    assert desk.new() == "That can't be taken: it isn't UTF-8 text\n\nfirst?\nText: "


def test_a_terminal_that_has_gone_asks_nothing_more(desk: Desk) -> None:
    asked = desk.asks("first")
    desk.turn(asked)
    assert desk.turn(asked, typed=[OSError(5, "gone"), "x"]) == [None]
    desk.new()
    desk.turn(asked)
    desk.terminal.close(asked, "Answered.")
    assert desk.new() == ""


def test_an_answer_that_the_run_refuses_can_be_changed(desk: Desk) -> None:
    asked = desk.asks("first")
    desk.turn(asked)
    desk.turn(asked, typed=["x"])
    desk.new()
    desk.terminal.refused(asked, "it has gone")
    assert desk.new().startswith("The answer can't be taken: it has gone\n\nYour answers:\n  1. first? x\n")


def test_only_one_draws_at_a_time(desk: Desk) -> None:
    console = Console(force_terminal=True, file=open("/dev/null", "w"))  # noqa: SIM115
    asked = desk.asks("first")
    status = console.status("Running…")
    with output.hidden_by_questions(status):
        assert status._live.is_started
        desk.turn(asked)
        assert not status._live.is_started
        with output.live_region(lambda: console.status("one more")) as another:
            assert another is not None and not another._live.is_started
        desk.terminal.close(asked, None)
        assert status._live.is_started
    assert not status._live.is_started


def test_lines_of_the_run_and_warnings_say_that_they_write(
    desk: Desk, monkeypatch: pytest.MonkeyPatch, capsys: pytest.CaptureFixture[str]
) -> None:
    asked = desk.asks("first")
    output.before_others_write = desk.terminal.others_write
    console = output.ResilientConsole(force_terminal=True)
    configure_cli_logging()
    try:
        for write in (lambda: console.print("a line"), lambda: logging.getLogger("circuitry.x").warning("careful")):
            desk.time += 60
            desk.turn(asked)
            desk.new()
            write()
            assert desk.new() == "\n"
    finally:
        reset_cli_logging()
    output.ResilientConsole(file=open("/dev/null", "w")).print("not on the terminal")  # noqa: SIM115
    assert desk.new() == ""
