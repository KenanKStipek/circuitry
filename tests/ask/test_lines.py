"""The lines of a stream, one for each question, and what programs get instead."""

from __future__ import annotations

import os
import signal
import subprocess
import threading
import time
from collections.abc import Iterator
from pathlib import Path
from queue import SimpleQueue
from typing import Any

import pytest
import yaml

from circuitry.ask.form import Form
from circuitry.ask.lines import MAX_LINE_BYTES, Lines
from circuitry.ask.sources import Answers
from circuitry.ask.waiting import Question
from circuitry.cli.runtime_shim import RunRequest, run
from circuitry.core.cancellation import RunCancelledBySignal, get_token
from circuitry.core.programs_of_run import (
    empty_program_stdin,
    program_env,
    program_stdin,
    programs_of_a_run,
    tell_programs,
)


class Stream:
    def __init__(self, content: bytes) -> None:
        self.content = content
        self.read = 0

    def read_byte(self) -> bytes:
        self.read += 1
        return self.content[self.read - 1 : self.read]


def test_a_line_is_read_when_it_is_asked_for_and_nothing_after_it() -> None:
    stream = Stream(b"one\ntwo\nthree")
    lines = Lines(stream.read_byte)
    assert stream.read == 0
    assert (lines.next(), stream.read) == ("one", 4)
    assert (lines.next(), stream.read) == ("two", 8)
    assert lines.next() == "three"
    after = stream.read
    assert (lines.next(), lines.next(), stream.read) == (None, None, after)


def test_the_rest_of_a_line_that_is_too_long_is_no_answer() -> None:
    stream = Stream(b"x" * (MAX_LINE_BYTES + 5) + b"\nnext\n")
    lines = Lines(stream.read_byte)
    with pytest.raises(ValueError, match="longer than 1 MiB"):
        lines.next()
    # What follows is read when somebody asks: it may be endless.
    assert stream.read == MAX_LINE_BYTES + 1
    assert lines.next() == "next"


@pytest.fixture
def silent() -> Iterator[Lines]:
    """The lines of somebody who says nothing until the test is over."""
    is_over = threading.Event()
    yield Lines(lambda: b"" if is_over.wait(60) else b"\n")
    is_over.set()
    get_token().reset()


QUESTION = Question(Form({"title": "Go?", "single": True, "fields": []}))


def test_a_stop_ends_the_wait(silent: Lines) -> None:
    stop = threading.Timer(0.2, get_token().request)
    stop.start()
    with pytest.raises(RunCancelledBySignal):
        silent.next()
    with get_token().cleanup():
        assert silent.next() is None


@pytest.mark.skipif(not hasattr(signal, "setitimer"), reason="needs the timer of a Unix")
def test_a_signal_whose_handler_takes_its_time_ends_the_wait() -> None:
    """A wait with a time limit is one without if its handler takes longer than that."""
    given: SimpleQueue[bytes] = SimpleQueue()
    lines = Lines(given.get)

    def stops(*_: object) -> None:
        time.sleep(0.2)
        get_token().request()

    before = signal.signal(signal.SIGALRM, stops)
    too_late = threading.Timer(10, given.put, [b""])
    too_late.start()
    try:
        signal.setitimer(signal.ITIMER_REAL, 0.23)
        with get_token().cleanup():
            started = time.monotonic()
            assert lines.next() is None
        assert time.monotonic() - started < 5
    finally:
        signal.setitimer(signal.ITIMER_REAL, 0)
        signal.signal(signal.SIGALRM, before)
        too_late.cancel()
        given.put(b"")
        get_token().reset()


def test_what_the_system_says_of_a_stream_that_cannot_be_read() -> None:
    def fails() -> bytes:
        raise OSError(5, "Input/output error")

    answers = Answers(no_ask=False, lines=Lines(fails))
    with pytest.raises(ValueError, match="the line on stdin can't be taken: it can't be read: Input"):
        answers.take("prime.go", QUESTION)


@pytest.mark.parametrize(
    ("step", "wanted"),
    [
        (
            {
                "type": "tool", "name": "last", "provider": "ask",
                "params": {"question": "Go?", "default": "yes"},
            },
            subprocess.DEVNULL,
        ),
        ({"type": "yield", "name": "last", "template": "x"}, None),
        (
            {
                "type": "use", "name": "last", "allow_tools": ["ask"],
                "inline": "effects: [{type: yield, name: a, template: x}]",
            },
            subprocess.DEVNULL,
        ),
    ],
    ids=["asks", "asks nothing", "lets a plan ask"],
)  # fmt: skip
def test_programs_get_an_empty_stdin_only_in_a_run_that_may_ask(
    tmp_path: Path, step: dict[str, Any], wanted: int | None
) -> None:
    seen: list[int | None] = []
    first = {"type": "yield", "name": "first", "template": "x"}
    document = tmp_path / "main.yml"
    document.write_text(yaml.safe_dump({"adapter": "scripted", "model": "m", "effects": [first, step]}))

    def note(path: str, _node: Any) -> None:
        if path == "prime.first":
            seen.append(program_stdin())

    result = run(
        RunRequest(
            document, None, None, dry_run=False, validate_only=False, trust_document=True,
            initial_state={"input": {}}, effect_start_observer=note,
        )
    )  # fmt: skip
    assert (result.error, seen) == (None, [wanted])
    # The next run in this process starts anew.
    assert program_stdin() is None


def test_what_one_run_says_of_its_programs_holds_for_no_other() -> None:
    with programs_of_a_run():
        empty_program_stdin()
        tell_programs("outer")
        with programs_of_a_run():
            assert (program_stdin(), program_env(None)) == (None, None)
        assert program_stdin() == subprocess.DEVNULL
        assert program_env({"A": "b"}) == {"A": "b", "CIRCUITRY_RUN_ID": "outer"}
        assert program_env(None) == {**os.environ, "CIRCUITRY_RUN_ID": "outer"}
    empty_program_stdin()
    tell_programs("nobody")
    assert (program_stdin(), program_env(None)) == (None, None)
