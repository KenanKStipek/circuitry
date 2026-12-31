"""Questions that are answered in the terminal of the run, on both engines (#1052).

Each run is a program on a terminal of its own, into which the test types. Every wait
has a deadline.
"""

from __future__ import annotations

import os
import re
import signal
import sys
import time
from collections.abc import Callable, Iterator
from pathlib import Path
from typing import Any

import pytest

from circuitry.ask.folder import all_runs, forget, send, waiting_runs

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
from .test_ask_stdin_parity import READS, events_of, node_at, wait_until

pytestmark = pytest.mark.skipif(os.name == "nt", reason="it needs the terminals of a Unix")

PROMPT = "Number or name: "


class Typing:
    """A run in a terminal, and somebody in front of it."""

    def __init__(
        self,
        engines: Engines,
        engine: str,
        *options: str,
        all_of_it: bool,
        size: tuple[int, int] | None = None,
        has_shell: bool = False,
        **environ: str,
    ) -> None:
        self.engine = engine
        self._engines = engines
        program, env = engines.program(engine, *engines.of_document(*options))
        self._said = engines.folder / "said"
        self.terminal = OnTerminal(
            program,
            cwd=engines.folder,
            env={**env, "TERM": "xterm", **environ},
            stdout=None if all_of_it else self._said,
            size=size,
            has_shell=has_shell,
        )
        self.answer, self.see, self.type = self.terminal.answer, self.terminal.see, self.terminal.type

    def ends(self) -> dict[str, Any]:
        code = self.terminal.ends()
        said = self._said.read_text(encoding="utf-8") if self._said.exists() else "null"
        return self._engines.saved(code, said)

    def events(self, kind: str) -> list[str]:
        return events_of(self._engines, kind)

    @property
    def folder(self) -> Path:
        """The one in which it works."""
        return self._engines.folder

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

    def runs(files: Files, *options: str, all_of_it: bool = False, **terminal: Any) -> Iterator[Typing]:
        engines = Engines(tmp_path, electricity_binary, files)
        for engine in ENGINES:
            started.append(Typing(engines, engine, *options, all_of_it=all_of_it, **terminal))
            yield started[-1]
            assert started[-1].terminal.process.poll() is not None
            assert not questions.exists() or list(questions.iterdir()) == [], engine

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
        run.answer("There is no 4: the numbers go from 1 to 3.\nNumber or name: ", "publish")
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


def test_what_a_when_holds_does_nothing_to_the_terminal(start: Start) -> None:
    """The person reads it once they have answered, if it gives neither true nor false."""
    controls = "\x1b]0;title\x07\x9b2J\u202e"
    fields = {"a": {"question": "A?"}, "b": {"question": "B?", "when": f"a == 'x' || a + '{controls}'"}}
    screens = []
    for run in start({"doc.yml": document(ask(fields=fields))}):
        run.answer("A?\nText: ", "y")
        run.see("its 'when' gives neither true nor false here: a == 'x' || a + ']0;title2J'\n")
        run.answer("a number changes that one: ", "1")
        run.answer("Text (Enter: y): ", "x")
        run.answer("B?\nText: ", "z")
        run.answer("a number changes that one: ", "", count=2)
        assert run.ends()["code"] == 0
        screens.append(run.screen)
    assert screens[0] == screens[1]
    assert screens[0].startswith("\a\ndoc.yml asks at prime.go:")
    assert not {"\x1b", "\x9b", "\u202e"} & set(screens[0])
    assert screens[0].count("\a") == 1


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


@pytest.mark.parametrize("default", ["y", None])
def test_a_countdown_ends_while_nobody_types(start: Start, default: str | None) -> None:
    fields = {"a": {"question": "A?", "default": "x"}, "b": {"question": "B?", "default": default}}
    go = ask(fields=fields, countdown="2s", then={"on_error": "continue"})
    told, screens = [], []
    for run in start({"doc.yml": document(go, X)}):
        told.append(run.ends())
        screens.append(run.screen)
    assert_same(*told)
    assert told[0]["code"] == 0
    node = node_at(told[0], "go")
    ends = "the defaults count" if default else "this step fails"
    assert f"\nWithout an answer, {ends} in 2s. Each line" in screens[0]
    if default:
        assert node["value"] == {"a": "x", "b": "y"}
        assert 1900 < node["meta"]["question"]["waited_ms"] < 20_000
        assert screens[0].endswith("\nText (Enter: x): \nprime.go has its answer from countdown: a: x; b: y\n")
    else:
        assert node["meta"]["error"] == "the countdown is over, and the defaults are no answer: b: needs an answer"
    assert screens[0] == screens[1]


def test_no_step_takes_what_is_typed(start: Start) -> None:
    told = []
    for run in start({"doc.yml": document(READS, GO)}):
        run.answer(PROMPT, "publish")
        told.append(run.ends())
    assert_same(*told)
    assert node_at(told[0], "reads")["value"] == ""


def test_another_terminal_answers_with_cof_answer(
    start: Start, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.delenv("CIRCUITRY_RUN_ID", raising=False)
    fields = {"a": {"question": "A?"}, "b": {"question": "B?", "format": "file"}}
    screens = []
    for run in start({"doc.yml": document(ask(fields=fields, countdown="2h")), "sub/x.txt": "x"}):
        run.see("A?\nText: ")
        env = {**os.environ, "HOME": str(tmp_path / "home"), "TERM": "xterm"}
        other = OnTerminal([sys.executable, "-m", "circuitry.cli.app", "answer"], cwd=tmp_path / "home", env=env)
        try:
            other.answer("A?\nText: ", "from elsewhere")
            [waiting] = waiting_runs()
            wait_until(lambda: (waiting.questions[0].remaining_ms() or (0, False))[1], run.terminal.process, "it stands")  # noqa: B023
            other.answer("B?\nPath of a file: ", "sub/x.txt")
            other.answer("changes that one: ", "")
            assert other.ends() == 0
        finally:
            other.close()
        assert other.screen.startswith("\ndoc.yml asks at prime.go:\ngo\n\nWithout an answer, this step fails in ")
        assert "Ctrl-D leaves the question open, and so does Ctrl-C.\n" in other.screen
        shown = re.sub(r"\([0-9a-f]{8}\)", "(RUN)", other.screen)
        assert shown.endswith("\ndoc.yml (RUN): prime.go has its answer: a: from elsewhere; b: sub/x.txt\n")
        assert node_at(run.ends(), "go")["value"] == {"a": "from elsewhere", "b": "sub/x.txt"}
        screens.append(run.screen)
    assert screens[0] == screens[1]
    assert screens[0].endswith("\nprime.go has its answer from cof answer: a: from elsewhere; b: sub/x.txt\n")


@pytest.mark.parametrize("key", ["\x03", "\x04"])
def test_cof_answer_can_be_left(start: Start, tmp_path: Path, monkeypatch: pytest.MonkeyPatch, key: str) -> None:
    monkeypatch.delenv("CIRCUITRY_RUN_ID", raising=False)
    for run in start({"doc.yml": document(ask(question="A?", countdown="2h"))}):
        run.see("Text: ")
        env = {**os.environ, "HOME": str(tmp_path / "home"), "TERM": "xterm"}
        other = OnTerminal([sys.executable, "-m", "circuitry.cli.app", "answer"], cwd=tmp_path, env=env)
        try:
            other.answer("Text: ", "")
            other.see("This needs an answer.")
            other.type(key)
            assert other.ends() == (0 if key == "\x04" else 130)
            last = other.screen.splitlines()[-1]
            assert re.fullmatch(r"doc\.yml \([0-9a-f]{8}\) still waits: this step fails in (2h|1h59m\d+s)\.", last), last
        finally:
            other.close()
        [waiting] = waiting_runs()
        held = waiting.questions[0].folder / "hold.json"
        run.terminal.waits_for(lambda held=held: not held.exists(), "the countdown goes on")
        run.type("here\n")
        assert run.terminal.ends() == 0


@pytest.mark.skipif(os.name != "posix" or os.geteuid() == 0, reason="needs the modes of files")
def test_cof_answer_says_so_if_it_cannot_write(
    tmp_path: Path, electricity_binary: Path, questions: Path, monkeypatch: pytest.MonkeyPatch  # noqa: F811
) -> None:
    monkeypatch.delenv("CIRCUITRY_RUN_ID", raising=False)
    engines = Engines(tmp_path, electricity_binary, {"doc.yml": document(ask(question="A?"))})
    process = engines.begun("cof")
    other = None
    try:
        wait_until(lambda: bool(questions.exists() and waiting_runs()), process, "it asks")
        folder = waiting_runs()[0].questions[0].folder
        folder.chmod(0o500)
        env = {**os.environ, "HOME": str(tmp_path / "home"), "TERM": "xterm"}
        other = OnTerminal([sys.executable, "-m", "circuitry.cli.app", "answer"], cwd=tmp_path, env=env)
        other.answer("Text: ", "x")
        assert other.ends() == 1
        assert other.screen.endswith(f"Error: The folder for questions can't be used: Permission denied: {folder}\n")
        folder.chmod(0o700)
        _answer("x")
        assert engines.ended(process)["code"] == 0
    finally:
        process.kill()
        if other is not None:
            other.close()


def _answer(answer: str) -> None:
    [waiting] = waiting_runs()
    assert send(waiting, waiting.questions[0], answer, source="cof answer", wait_s=30).kind == "taken"


@pytest.mark.parametrize("all_of_it", [False, True])
def test_a_question_outlives_its_terminal(start: Start, all_of_it: bool) -> None:
    """The second hangup is that of a shell that tells of it once more."""
    report = {"type": "report", "name": "says", "message": "half way"}
    steps = GO, report, shell("works", "sleep", "0.6"), ask("next", question="And now?"), X
    told = []
    for run in start({"doc.yml": document(*steps)}, all_of_it=all_of_it):
        run.see(PROMPT)
        run.terminal.hang_up()
        time.sleep(0.5)
        run.terminal.process.send_signal(signal.SIGHUP)
        time.sleep(0.5)
        _answer("publish")
        wait_until(lambda: "prime.works" in run.events("start"), run.terminal.process, "it works")  # noqa: B023
        run.terminal.process.send_signal(signal.SIGHUP)
        wait_until(lambda: "prime.next" in run.events("ask"), run.terminal.process, "it asks again")  # noqa: B023
        time.sleep(0.5)
        _answer("go on")
        told.append(run.ends())
    assert_same(*told)
    assert told[0]["code"] == 0
    assert [node_at(told[0], name)["value"] for name in ("go", "next", "x")] == ["publish", "go on", "x"]


@pytest.mark.parametrize("is_answered", [False, True])
def test_a_terminal_that_closes_before_or_after_the_question_stops_the_run(start: Start, is_answered: bool) -> None:
    params = {"command": "sh", "args": ["-c", "touch works; exec sleep 30"], "allowed_commands": ["sh"]}
    works = {"type": "tool", "name": "works", "provider": "shell", "params": params}
    told = []
    for run in start({"doc.yml": document(GO, works) if is_answered else document(works, GO)}):
        if is_answered:
            run.answer(PROMPT, "stop")
        # Not with its event: what the step has in the state then is a matter of the moment (#1249).
        file = run.folder / "works"
        wait_until(file.exists, run.terminal.process, "it works")
        run.terminal.hang_up()
        told.append(run.ends())
        file.unlink()
    assert_same(*told)
    assert told[0]["code"] == 129


def test_a_run_without_its_terminal_still_stops(start: Start) -> None:
    told = []
    for run in start({"doc.yml": document(GO, X)}):
        run.see(PROMPT)
        run.terminal.hang_up()
        time.sleep(0.5)
        run.terminal.process.send_signal(signal.SIGINT)
        told.append(run.ends())
    assert_same(*told)
    # Saved, so this is the first signal that has counted.
    assert (told[0]["code"], told[0]["said"]["ok"]) == (130, False)


def test_a_run_without_its_terminal_is_put_aside_by_a_shutdown(start: Start) -> None:
    for run in start({"doc.yml": document(GO, X)}):
        run.see(PROMPT)
        run.terminal.hang_up()
        time.sleep(0.5)
        run.terminal.process.send_signal(signal.SIGTERM)
        assert run.terminal.process.wait(30) == 143, run.engine
        [paused] = all_runs()
        assert paused.is_paused
        forget(paused)
