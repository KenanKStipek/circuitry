"""Questions that are answered in the terminal of the run, on both engines (#1052).

Each run is a program on a terminal of its own, into which the test types. Every wait
has a deadline.
"""

from __future__ import annotations

import os
import re
import time
from collections.abc import Callable, Iterator
from pathlib import Path
from typing import Any

import pytest

from circuitry.ask.folder import send, waiting_runs

from .on_terminal import OnTerminal
from .test_ask_parity import (
    ENGINES,
    GO,
    NOTES,
    Engines,
    Files,
    X,
    ask,
    assert_same,
    document,
    electricity_binary,  # noqa: F401  (the fixture)
    shell,
)
from .test_ask_stdin_parity import READS, node_at

pytestmark = pytest.mark.skipif(os.name == "nt", reason="it needs the terminals of a Unix")

PROMPT = "Number or name: "


class Typing:
    """A run in a terminal, and somebody in front of it."""

    def __init__(self, engines: Engines, engine: str, *options: str, all_of_it: bool) -> None:
        self.engine = engine
        self._engines = engines
        program, env = engines.program(engine, *engines.of_document(*options))
        self._said = engines.folder / "said"
        self.terminal = OnTerminal(
            program, cwd=engines.folder, env={**env, "TERM": "xterm"}, stdout=None if all_of_it else self._said
        )
        self.answer, self.see, self.type = self.terminal.answer, self.terminal.see, self.terminal.type

    def ends(self) -> dict[str, Any]:
        code = self.terminal.ends()
        return self._engines.saved(code, self._said.read_text(encoding="utf-8"))

    @property
    def screen(self) -> str:
        return re.sub(r"cof answer [0-9a-f]{8}", "cof answer RUN", self.terminal.screen)


Start = Callable[..., Iterator[Typing]]


@pytest.fixture
def questions(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Path:
    # Where a run finds it whose HOME is the one of `Engines`.
    folder = tmp_path / "home" / ".local" / "state" / "circuitry" / "questions"
    monkeypatch.setenv("CIRCUITRY_QUESTIONS_DIR", str(folder))
    return folder


@pytest.fixture
def start(tmp_path: Path, electricity_binary: Path, questions: Path) -> Iterator[Start]:  # noqa: F811
    """One run after the other, of both engines, that ends with the test."""
    started: list[Typing] = []

    def runs(files: Files, *options: str, all_of_it: bool = False) -> Iterator[Typing]:
        engines = Engines(tmp_path, electricity_binary, files)
        for engine in ENGINES:
            started.append(Typing(engines, engine, *options, all_of_it=all_of_it))
            yield started[-1]
            assert started[-1].terminal.process.poll() is not None
            assert list(questions.iterdir()) == [], engine

    yield runs
    for each in started:
        each.terminal.close()


def test_the_loop_of_the_notes_shows_the_same_on_both(start: Start) -> None:
    what = "What should happen?\n  1. Publish\n  2. Change Something\n  3. stop\nNumber or name: "
    told, screens = [], []
    for run in start({"doc.yml": NOTES}):
        run.answer(what, "2")
        run.answer("What should change?\nText: ", "Kürzer 📝")
        run.answer("a number changes that one: ", "")
        run.answer(what, "4", count=2)
        run.answer("isn't one of the options ('publish', 'change', 'stop').\nNumber or name: ", "publish")
        told.append(run.ends())
        screens.append(run.screen)
    assert_same(*told)
    assert told[0]["code"] == 0
    assert node_at(told[0], "done")["value"] == "Draft : Kürzer 📝"
    question = node_at(told[0], "notes.iter_0.approve")["meta"]["question"]
    assert (question["from"], question["waited_ms"] > 0) == ("terminal", True)
    assert screens[0] == screens[1]
    assert screens[0].startswith("\a\ndoc.yml asks at prime.notes.iter_0.approve:\nRelease notes\n\nDraft : \n")
    assert screens[0].endswith("\nprime.notes.iter_1.approve has its answer: what: Publish\n")


def test_an_answer_from_elsewhere_is_shown_and_the_run_goes_on(start: Start) -> None:
    told, screens = [], []
    for run in start({"doc.yml": document(GO, ask("next", question="And now?"))}):
        run.see(PROMPT)
        run.type("half of a li")
        [waiting] = waiting_runs()
        assert send(waiting, waiting.questions[0], "stop", source="cof answer", wait_s=30).kind == "taken"
        run.answer("And now?\nText: ", "go on")
        told.append(run.ends())
        screens.append(run.screen)
    assert_same(*told)
    assert node_at(told[0], "next")["value"] == "go on"
    assert screens[0] == screens[1]
    assert f"{PROMPT}half of a li\nprime.go has its answer from cof answer: stop\n\a\ndoc.yml asks at prime.next:" in screens[0]


def test_what_other_branches_say_stands_above_the_question(start: Start) -> None:
    says = {"type": "report", "name": "says", "message": "half way"}
    works = {"type": "dynamic", "name": "works", "effects": [shell("a", "sleep", "1"), says]}
    tree = {"type": "dynamic", "name": "both", "flow": "tree", "effects": [GO, works]}
    for run in start({"doc.yml": document(tree)}, all_of_it=True):
        run.see(f"{PROMPT}\n▸ half way\n\nPublish?\n  1. publish\n  2. stop\n{PROMPT}")
        run.type("1\n")
        assert run.terminal.ends() == 0
        assert "\nprime.both.go has its answer: publish\n" in run.screen, run.engine


def test_ctrl_c_stops_a_run_that_shows_a_question(start: Start) -> None:
    told = []
    for run in start({"doc.yml": document(GO, X)}):
        run.see(PROMPT)
        # Else `paused_s` can be 0, and isn't there.
        time.sleep(0.1)
        run.type("\x03")
        told.append(run.ends())
    assert_same(*told)
    assert told[0]["code"] == 130


def test_a_countdown_stands_after_a_line_and_goes_on_when_it_is_put_off(start: Start) -> None:
    fields = {"a": {"question": "A?", "default": "x"}, "b": {"question": "B?", "default": "y"}}
    told, screens = [], []
    for run in start({"doc.yml": document(ask(fields=fields, countdown="3s"))}):
        run.answer("A?\nText (Enter: x): ", "typed")
        run.see("B?\nText (Enter: y): ")
        time.sleep(4)
        assert waiting_runs()[0].questions, run.engine
        run.type("\x04")
        told.append(run.ends())
        screens.append(run.screen.replace("^D\b\b", ""))
    assert_same(*told)
    assert node_at(told[0], "go")["value"] == {"a": "x", "b": "y"}
    assert node_at(told[0], "go")["meta"]["question"]["from"] == "countdown"
    assert screens[0] == screens[1]
    assert screens[0].endswith("\nprime.go has its answer from countdown: a: x; b: y\n")


def test_no_step_takes_what_is_typed(start: Start) -> None:
    told = []
    for run in start({"doc.yml": document(READS, GO)}):
        run.answer(PROMPT, "publish")
        told.append(run.ends())
    assert_same(*told)
    assert node_at(told[0], "reads")["value"] == ""
