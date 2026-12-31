"""The form that is drawn in the terminal of a run, on both engines (#1052).

Each run is a program on a terminal of its own, with a size. What stands there is what a
person would see (:class:`~.screen.Screen`), and every wait has a deadline. The form
itself is compared key by key in ``tests/ask/drawn.json``; this is about the terminal
around it.
"""

from __future__ import annotations

import errno
import os
import re
import shutil
import signal
import sys
import tempfile
import time
from collections.abc import Callable, Iterator
from pathlib import Path
from typing import Any

import pytest

from circuitry.ask.drawn_terminal import _file_with
from circuitry.ask.folder import all_runs, forget, send, waiting_runs

from .on_terminal import OnTerminal
from .test_ask_parity import (
    GO,
    NOTES,
    X,
    ask,
    assert_same,
    document,
    electricity_binary,  # noqa: F401  (the fixture)
    shell,
)
from .test_ask_stdin_parity import node_at, wait_until
from .test_ask_terminal_parity import (  # noqa: F401  (the fixtures)
    Start,
    Typing,
    _answer,
    questions,
    start,
)

pytestmark = pytest.mark.skipif(os.name == "nt", reason="it needs the terminals of a Unix")

SIZE = (80, 24)
WAITS = "? Waits for You"
STOPS = "ctrl+c Stop the Run"
QUITS = "ctrl+c Quit"
ENTER, ESCAPE, TAB, CTRL_C = "\r", "\x1b", "\t", "\x03"
TWO = {"a": {"question": "A?"}, "b": {"question": "B?"}}


#: An editor that changes the terminal, and never ends.
OPEN = "stty raw -echo\nprintf '\\033[2;5r'\ntouch opened\nexec sleep 50"


def editor(folder: Path, script: str) -> str:
    file = folder / "edit.sh"
    file.write_text(f"#!/bin/sh\n{script}\n", encoding="utf-8")
    file.chmod(0o755)
    return str(file)


def pasted(text: str) -> str:
    return f"\x1b[200~{text}\x1b[201~"


Answering = Callable[..., OnTerminal]


@pytest.fixture
def answering(tmp_path: Path) -> Iterator[Answering]:
    """`cof answer` on another terminal."""
    env = {name: value for name, value in os.environ.items() if name != "CIRCUITRY_RUN_ID"}
    env |= {"HOME": str(tmp_path / "home"), "TERM": "xterm"}
    begun: list[OnTerminal] = []

    def begin(**environ: str) -> OnTerminal:
        program = [sys.executable, "-m", "circuitry.cli.app", "answer"]
        begun.append(OnTerminal(program, cwd=tmp_path / "home", env={**env, **environ}, size=SIZE))
        return begun[-1]

    yield begin
    for each in begun:
        each.close()


def seen(run: Typing | OnTerminal) -> str:
    """What stands there, but for times and ids."""
    terminal = run if isinstance(run, OnTerminal) else run.terminal
    text = re.sub(r"(cof answer |doc\.yml \()[0-9a-f]{8}", r"\1RUNRUNRU", str(terminal.now))
    text = re.sub(r"\b[0-9]:[0-9]{2}:[0-9]{2}\b", "H:MM:SS", text)
    return re.sub(r"· [0-9]+s( *)", "· 0s ", text)


def is_left_alone(terminal: OnTerminal, before: list[object]) -> None:
    """No form is there, and the terminal is as it was before one was."""
    now = terminal.now
    assert now is not None
    assert WAITS not in str(now) and STOPS not in str(now), str(now)
    assert terminal.settings() == before
    assert (now.region, now.shows_cursor, now.wraps, now.takes_pastes) == ((0, now.lines - 1), True, True, False)


def is_put_aside(run: Typing) -> None:
    """Its question outlives it. Nobody goes on with it here."""
    [paused] = all_runs()
    assert paused.is_paused, run.engine
    run.terminal.shows("doc.yml is paused, not running", f"cof answer {str(paused.data['run_id'])[:8]}")
    forget(paused)


def test_the_loop_of_the_notes_looks_the_same_on_both(start: Start) -> None:  # noqa: F811
    told, looks = [], []
    for run in start({"doc.yml": NOTES}, size=SIZE):
        look = []

        def shows(*texts: str, run: Typing = run, look: list[str] = look) -> None:
            run.terminal.shows(*texts, STOPS, "─" * SIZE[0])
            look.append(seen(run))

        shows("What should happen?", "1. Publish")
        run.type("2")
        shows("What should change?")
        run.type("Kürzer 📝")
        shows("Kürzer 📝")
        run.type(ENTER)
        shows("What should happen?", "Draft : Kürzer 📝")
        run.type(f"1{ENTER}")
        told.append(run.ends())
        look.append(seen(run))
        looks.append(look)
        assert run.terminal.now is not None
        assert run.terminal.now.bells == 2
    assert_same(*told)
    assert told[0]["code"] == 0
    assert node_at(told[0], "done")["value"] == "Draft : Kürzer 📝"
    question = node_at(told[0], "notes.iter_0.approve")["meta"]["question"]
    assert (question["from"], question["waited_ms"] > 0) == ("terminal", True)
    for cof, electricity in zip(*looks, strict=True):
        assert cof == electricity
    assert looks[0][-1].splitlines()[:2] == [
        "? approve → what: Change Something; change: Kürzer 📝",
        "? approve → what: Publish",
    ]


def test_what_others_write_stands_above_the_form(start: Start) -> None:  # noqa: F811
    says = {"type": "report", "name": "says", "message": "half way"}
    works = {"type": "dynamic", "name": "works", "effects": [shell("a", "sleep", "1"), says]}
    tree = {"type": "dynamic", "name": "both", "flow": "tree", "effects": [ask(fields=TWO), works]}
    for run in start({"doc.yml": document(tree)}, all_of_it=True, size=SIZE):
        run.terminal.shows("A?", STOPS)
        run.type("typed")
        run.terminal.shows("half way", "typed", STOPS)
        for number in range(30):
            run.terminal.write_from_elsewhere(f"line {number}\n")
        text = run.terminal.shows("line 29", "typed", STOPS)
        assert text.index("line 29") < text.index("A?") and text.count(WAITS) == 1
        run.type(f" on{TAB}b{ENTER}")
        assert run.terminal.ends() == 0
        assert run.terminal.now is not None
        everything = run.terminal.now.everything
        lines = [f"line {number}" for number in range(30)]
        assert [line for line in everything.splitlines() if line.startswith("line ")] == lines
        assert "? go → a: typed on; b: b\n" in everything
        assert WAITS not in everything


def test_a_window_can_change_while_somebody_types(start: Start) -> None:  # noqa: F811
    looks = []
    for run in start({"doc.yml": NOTES}, size=(100, 40)):
        run.terminal.shows("What should happen?", STOPS)
        run.type("2")
        run.terminal.shows("What should change?", STOPS)
        run.type("a long text that doesn't fit into a line of a small window any more")
        run.terminal.shows("any more", STOPS)
        look = []
        for size, last in [((44, 14), "enter "), ((20, 6), WAITS), ((120, 30), STOPS), ((60, 16), "enter ")]:
            run.terminal.resize(size)
            run.terminal.shows(WAITS, last)
            look.append(seen(run))
            assert look[-1].count(WAITS) == 1
        looks.append(look)
        run.type(f"!{ENTER}")
        run.terminal.shows("Draft : a long text", WAITS)
        run.type(f"3{ENTER}")
        told = run.ends()
        assert node_at(told, "done")["value"].endswith("small window any more!")
    assert looks[0] == looks[1]


@pytest.mark.parametrize(
    ("size", "at_first", "with_text"),
    [((110, 40), (4, 19), (4, 11)), ((80, 24), (3, 4), (2, 4)), ((60, 16), (2, 0), (2, 0))],
)
def test_a_long_text_has_the_lines_that_the_form_leaves_free(
    start: Start,  # noqa: F811
    size: tuple[int, int],
    at_first: tuple[int, int],
    with_text: tuple[int, int],
) -> None:
    """And a box that grows takes them, so the form stays where it is. Each time, how
    many lines stay above the form, and how many of the text are seen."""
    details = "\n".join(f"line {number}" for number in range(1, 71))
    page = ask(title="Page 12", details=details, fields={"wrong": {"question": "What is wrong?", "lines": 20}})
    looks = []
    for run in start({"doc.yml": document(page)}, size=size):
        look = []
        for typed, (above, count) in (("", at_first), ("x\n" * 15 + "end", with_text)):
            if typed:
                run.type(pasted(typed))
                run.terminal.shows("end")
            text = run.terminal.shows("What is wrong?" if count else "ctrl+g", "Read All", STOPS)
            look.append(seen(run))
            assert text.count("│ line ") == count, text
            assert next(at for at, line in enumerate(text.splitlines()) if line.startswith("─")) == above, text
        looks.append(look)
        run.type(ENTER)
        assert run.terminal.ends() == 0
    assert looks[0] == looks[1]


def test_a_question_is_put_off_and_keeps_what_was_typed(start: Start) -> None:  # noqa: F811
    looks = []
    for run in start({"doc.yml": document(ask(fields=TWO, countdown="2h"))}, size=SIZE):
        before = run.terminal.settings()
        run.terminal.shows("A?", "2:00:00", STOPS)
        assert run.terminal.settings() != before
        run.type("typed")
        run.terminal.shows("typed", "the countdown stands still")
        assert run.terminal.now is not None and run.terminal.now.takes_pastes
        run.type(ESCAPE)
        run.terminal.shows("? go waits for you", "enter Answer", without=WAITS)
        look = [seen(run)]
        is_left_alone(run.terminal, before)
        [waiting] = waiting_runs()
        held = waiting.questions[0].folder / "hold.json"
        run.terminal.waits_for(lambda held=held: not held.exists(), "the countdown goes on")
        run.type("\n")
        run.terminal.shows("typed", STOPS)
        run.type(f"{TAB}b{ENTER}")
        assert node_at(run.ends(), "go")["value"] == {"a": "typed", "b": "b"}
        look.append(seen(run))
        is_left_alone(run.terminal, before)
        looks.append(look)
    assert looks[0] == looks[1]


def test_the_next_question_comes_when_one_is_put_off(start: Start) -> None:  # noqa: F811
    tree = {"type": "dynamic", "name": "both", "flow": "tree", "effects": [ask("a", question="A?"), ask("b", question="B?")]}
    for run in start({"doc.yml": document(tree)}, size=SIZE):
        first = "A?" if "A?" in run.terminal.shows("Waits", STOPS) else "B?"
        second = "B?" if first == "A?" else "A?"
        wait_until(lambda: len(waiting_runs()[0].questions) == 2, run.terminal.process, "both ask")
        run.type(ESCAPE)
        # Enter is for the next question, and doesn't bring that one back.
        assert "enter Answer" not in run.terminal.shows(f"? {first[0].lower()} waits for you", second, STOPS)
        run.type(f"2nd{ENTER}")
        run.terminal.shows("→ 2nd", without=WAITS)
        run.type("\n")
        run.terminal.shows(first, STOPS)
        run.type(f"1st{ENTER}")
        told = run.ends()
        names = {first[0].lower(): "1st", second[0].lower(): "2nd"}
        assert {name: node_at(told, f"both.{name}")["value"] for name in names} == names


def test_an_answer_from_elsewhere_ends_the_form(start: Start) -> None:  # noqa: F811
    looks = []
    for run in start({"doc.yml": document(GO, ask("next", question="And now?"))}, size=SIZE):
        run.terminal.shows("Publish?", STOPS)
        _answer("stop")
        run.terminal.shows("And now?", STOPS, without="Publish?")
        run.type(f"go on{ENTER}")
        assert node_at(run.ends(), "next")["value"] == "go on"
        looks.append(seen(run))
    assert looks[0] == looks[1]
    assert looks[0].splitlines()[:2] == ["? go → stop  from cof answer", "? next → go on"]


def test_an_answer_that_the_run_refuses_can_be_changed(start: Start) -> None:  # noqa: F811
    """As if a file had gone just after somebody had chosen it."""
    looks = []
    for run in start({"doc.yml": document(ask(question="A?", options=["x", "y"]))}, size=SIZE):
        run.terminal.shows("A?", STOPS)
        [waiting] = waiting_runs()
        sent = send(waiting, waiting.questions[0], "z", source="terminal", wait_s=30)
        assert sent.kind == "refused"
        run.terminal.shows("The answer can't be taken: ", STOPS)
        looks.append(seen(run))
        run.type(f"2{ENTER}")
        assert node_at(run.ends(), "go")["value"] == "y"
    assert looks[0] == looks[1]


def test_no_text_does_anything_to_the_terminal(start: Start) -> None:  # noqa: F811
    controls = "\x1b]0;title\x07\x9b2J\u202e\x1b[2J"
    fields = {
        "a": {"question": f"A{controls}?"},
        "b": {"question": "B?", "when": f"a == 'x' || a + '{controls}'"},
    }
    looks = []
    for run in start({"doc.yml": document(ask(title=f"T{controls}", fields=fields))}, size=SIZE):
        run.terminal.shows("A]0;title2J[2J?", STOPS)
        run.type(pasted(f"y{controls}") + ENTER)
        run.terminal.shows("y]0;title2J[2J", "neither true nor false", STOPS)
        look = [seen(run)]
        run.type(f"\x15x{TAB}")
        run.terminal.shows("B?", STOPS, without="neither true nor false")
        look.append(seen(run))
        run.type(f"z{ENTER}")
        assert node_at(run.ends(), "go")["value"] == {"a": "x", "b": "z"}
        looks.append([*look, seen(run)])
        assert not {"\x9b", "\u202e"} & set(run.terminal.written)
        assert "\x1b]0;" not in run.terminal.written and "\x1b[2J" not in run.terminal.written
    assert looks[0] == looks[1]


@pytest.mark.parametrize("comes_from", ["a paste", "an editor"])
def test_a_text_can_have_any_length(start: Start, tmp_path: Path, comes_from: str) -> None:  # noqa: F811
    """A terminal that gives whole lines takes 1,024 bytes of one on macOS, and a text
    that is only shown is cut after 200,000 characters."""
    text = "\n".join(f"line {number} " + "x" * 200 for number in range(1200))
    (tmp_path / "long.txt").write_text(text, encoding="utf-8")
    edits = editor(tmp_path, f"cat '{tmp_path / 'long.txt'}' > \"$1\"")
    told = []
    for run in start({"doc.yml": document(ask(question="A?", lines=4))}, size=SIZE, EDITOR=edits):
        run.terminal.shows("A?", STOPS)
        run.type("\x07" if comes_from == "an editor" else pasted(text))
        run.terminal.shows("line 1199")
        run.type(ENTER)
        told.append(run.ends())
    assert_same(*told)
    assert node_at(told[0], "go")["value"] == text


def test_what_is_typed_before_the_question_does_not_answer_it(start: Start) -> None:  # noqa: F811
    for run in start({"doc.yml": document(shell("works", "sleep", "1"), ask(question="A?"))}, size=SIZE):
        wait_until(lambda: "prime.works" in run.events("start"), run.terminal.process, "it works")  # noqa: B023
        run.type("before\nmore")
        run.terminal.shows("A?", STOPS)
        run.type(f"x{ENTER}")
        assert node_at(run.ends(), "go")["value"] == "x"


def test_the_countdown_stands_with_every_key(start: Start) -> None:  # noqa: F811
    field = {"question": "A?", "default": "x"}
    told, looks = [], []
    for run in start({"doc.yml": document(ask(fields={"a": field}, countdown="3s"))}, size=SIZE):
        run.terminal.shows("A?", STOPS)
        run.type("y")
        time.sleep(4)
        assert waiting_runs()[0].questions, run.engine
        run.type(ESCAPE)
        told.append(run.ends())
        looks.append(seen(run))
    assert_same(*told)
    assert node_at(told[0], "go")["value"] == {"a": "x"}
    assert node_at(told[0], "go")["meta"]["question"]["from"] == "countdown"
    assert looks[0] == looks[1]


LIMITED = {"runtime": {"limits": {"time": "3s"}}}
AT_ONCE = {"type": "dynamic", "name": "both", "flow": "tree"}
SOON = ask(question="Publish?", options=["publish", "stop"], default="stop", countdown="2s")


def _signal(sent: signal.Signals) -> Callable[[Typing], None]:
    return lambda run: run.terminal.process.send_signal(sent)


ENDS: dict[str, tuple[dict[str, Any], Callable[[Typing], None], int]] = {
    "an answer": (document(GO, X), lambda run: run.type(f"1{ENTER}"), 0),
    "ctrl-c": (document(GO, X), lambda run: run.type(CTRL_C), 130),
    "a request to end": (document(GO, X), _signal(signal.SIGTERM), 143),
    "a hangup sent to the program": (
        document(GO, X),
        lambda run: (_signal(signal.SIGHUP)(run), time.sleep(0.5), _answer("stop"), None)[-1],
        0,
    ),
    "a step that fails": (
        document(ask(question="Publish?", countdown="2s")),
        lambda run: None,
        1,
    ),
    "the limit of the run": (
        document({**AT_ONCE, "effects": [GO, shell("a", "sleep", "60")]}, **LIMITED),
        lambda run: None,
        124,
    ),
    "the end of the countdown": (document(SOON, X), lambda run: None, 0),
}


@pytest.mark.parametrize("name", ENDS)
def test_the_terminal_is_as_it_was_whatever_ends_the_form(
    start: Start,  # noqa: F811
    name: str,
) -> None:
    doc, do, code = ENDS[name]
    for run in start({"doc.yml": doc}, size=SIZE):
        before = run.terminal.settings()
        run.terminal.shows("Publish?", STOPS)
        assert run.terminal.settings() != before
        do(run)
        assert run.terminal.ends() == code, run.engine
        is_left_alone(run.terminal, before)
        if code == 143:
            is_put_aside(run)


@pytest.mark.parametrize("is_in_editor", [False, True])
def test_the_terminal_is_as_it_was_after_two_signals_at_once(
    start: Start,  # noqa: F811
    questions: Path,  # noqa: F811
    tmp_path: Path,
    is_in_editor: bool,
) -> None:
    """The second one ends the program without its cleanup, while the form is there."""
    for run in start({"doc.yml": document(ask(question="A?", lines=4))}, size=SIZE, EDITOR=editor(tmp_path, OPEN)):
        (tmp_path / "opened").unlink(missing_ok=True)
        before = run.terminal.settings()
        run.terminal.shows("A?", STOPS)
        if is_in_editor:
            run.type("\x07")
            wait_until((tmp_path / "opened").exists, run.terminal.process, "it is in the editor")
        for sent in (signal.SIGSTOP, signal.SIGINT, signal.SIGTERM, signal.SIGCONT):
            run.terminal.process.send_signal(sent)
        assert run.terminal.ends() in (130, 143), run.engine
        is_left_alone(run.terminal, before)
        shutil.rmtree(questions, ignore_errors=True)


def test_ctrl_z_stops_the_program_and_the_form_comes_back(start: Start) -> None:  # noqa: F811
    for run in start({"doc.yml": document(ask(question="A?"))}, size=SIZE, has_shell=True):
        before = run.terminal.settings()
        run.terminal.shows("A?", STOPS)
        run.type("typed")
        run.terminal.shows("typed")
        for count in (1, 2):
            run.type("\x1a")
            run.terminal.see("[stopped]", count=count)
            is_left_alone(run.terminal, before)
            run.type("fg\n")
            run.terminal.shows("typed", STOPS)
        run.type(ENTER)
        assert run.terminal.ends() == 0
        is_left_alone(run.terminal, before)


def test_a_program_in_the_background_leaves_the_terminal_alone(start: Start) -> None:  # noqa: F811
    """Else the system stops it, and it never takes the answer from elsewhere."""
    for run in start({"doc.yml": document(ask(question="A?"))}, size=SIZE, has_shell=True):
        before = run.terminal.settings()
        run.terminal.shows("A?", STOPS)
        run.type("\x1a")
        run.terminal.see("[stopped]")
        run.type("bg\n")
        time.sleep(0.5)
        _answer("from elsewhere")
        run.terminal.shows("? go → from elsewhere  from cof answer", without=WAITS)
        run.type("fg\n")
        assert run.terminal.ends() == 0
        is_left_alone(run.terminal, before)


def test_a_text_can_be_written_in_an_editor(start: Start, tmp_path: Path) -> None:  # noqa: F811
    edits = editor(tmp_path, "stty -a > modes\nprintf 'from the editor\\nof more lines' >> \"$1\"")
    told = []
    for run in start({"doc.yml": document(ask(question="A?", lines=4))}, size=SIZE, VISUAL=edits, EDITOR="nope"):
        run.terminal.shows("A?", "ctrl+g", STOPS)
        run.type("typed, and ")
        run.terminal.shows("typed, and")
        run.type("\x07")
        run.terminal.shows("typed, and from the editor", "of more lines", STOPS)
        assert re.search(r"[ ;]icanon", (tmp_path / "modes").read_text(encoding="utf-8"))
        run.type(ENTER)
        told.append(run.ends())
    assert_same(*told)
    assert node_at(told[0], "go")["value"] == "typed, and from the editor\nof more lines"


#: An editor that does something else on Ctrl-C. It can still be read what the terminal
#: is like when it has come.
CATCHES = """trap 'touch caught' INT
touch opened
until [ -e caught ]; do sleep 0.1; done
stty -a > modes
until [ -e saves ]; do sleep 0.1; done
printf 'all of it' > "$1"
"""


def _opens(terminal: OnTerminal, folder: Path) -> None:
    for name in ("opened", "caught", "saves"):
        (folder / name).unlink(missing_ok=True)
    terminal.shows("A?")
    terminal.type("\x07")
    terminal.waits_for((folder / "opened").exists, "the editor is open")


def _is_left_to_the_editor(terminal: OnTerminal, folder: Path) -> None:
    """Ctrl-C there, once and twice, and Ctrl-\\."""
    _opens(terminal, folder)
    terminal.type("\x1c")
    terminal.type(CTRL_C)
    terminal.waits_for((folder / "caught").exists, "the editor has got Ctrl-C")
    terminal.type(CTRL_C)
    time.sleep(0.5)
    assert terminal.process.poll() is None
    (folder / "saves").touch()
    terminal.shows("all of it", "ctrl+c")


@pytest.mark.parametrize("flow", ["chain", "tree"])
def test_ctrl_c_in_an_editor_is_for_the_editor(start: Start, tmp_path: Path, flow: str) -> None:  # noqa: F811
    """In a tree, the step that asks isn't on the thread that gets signals."""
    effects = [shell("works", "sh", "works.sh"), ask(question="A?", lines=4)]
    if flow == "chain":
        effects = effects[1:]
    doc = document({"type": "dynamic", "name": "all", "flow": flow, "effects": effects})
    waits = "until [ -e saves ]; do sleep 0.1; done"
    told = []
    for run in start({"doc.yml": doc, "works.sh": waits}, size=SIZE, EDITOR=editor(tmp_path, CATCHES)):
        before = run.terminal.settings()
        _is_left_to_the_editor(run.terminal, tmp_path)
        # The other branch has ended, too, or only one of the two runs has waited for the answer alone.
        run.terminal.shows("all of it", "the run is paused")
        run.type(ENTER)
        told.append(run.ends())
        is_left_alone(run.terminal, before)
    assert_same(*told)
    assert told[0]["code"] == 0
    assert node_at(told[0], "all.go")["value"] == "all of it"


def test_ctrl_c_stops_the_run_again_after_the_editor(start: Start, tmp_path: Path) -> None:  # noqa: F811
    """Also if it has ended the editor: the form is there again with what was saved."""
    edits = editor(tmp_path, "printf 'saved' > \"$1\"\ntouch opened\nexec sleep 50")
    doc = document(ask(question="A?", lines=4), X)
    for run in start({"doc.yml": doc}, size=SIZE, EDITOR=edits):
        before = run.terminal.settings()
        _opens(run.terminal, tmp_path)
        run.type(CTRL_C)
        run.terminal.shows("A?", "saved", STOPS)
        run.type(CTRL_C)
        assert run.terminal.ends() == 130, run.engine
        is_left_alone(run.terminal, before)


def test_ctrl_c_in_an_editor_of_cof_answer_is_for_the_editor(
    start: Start,  # noqa: F811
    answering: Answering,
    tmp_path: Path,
) -> None:
    edits = editor(tmp_path, f"cd '{tmp_path}'\n{CATCHES}")
    for run in start({"doc.yml": document(ask(question="A?", lines=4))}, size=SIZE):
        run.terminal.shows("A?", STOPS)
        other = answering(VISUAL=edits)
        before = other.settings()
        _is_left_to_the_editor(other, tmp_path)
        other.type(ENTER)
        assert other.ends() == 0
        is_left_alone(other, before)
        assert node_at(run.ends(), "go")["value"] == "all of it"


@pytest.mark.parametrize("who", ["the run", "cof answer"])
def test_a_second_signal_takes_the_text_of_the_editor_along(
    start: Start,  # noqa: F811
    answering: Answering,
    questions: Path,  # noqa: F811
    tmp_path: Path,
    who: str,
) -> None:
    """The editor doesn't end at the first one, so the second comes while it is there."""
    texts = tmp_path / "texts"
    texts.mkdir()
    edits = editor(tmp_path, f"trap '' TERM\ncd '{tmp_path}'\ntouch opened\nsleep 4")
    environ = {"VISUAL": edits, "TMPDIR": str(texts)}
    for run in start({"doc.yml": document(ask(question="A?", lines=4))}, size=SIZE, **environ):
        before = run.terminal.settings()
        run.terminal.shows("A?", STOPS)
        asks = run.terminal
        if who == "cof answer":
            asks = answering(**environ)
            before = asks.settings()
        _opens(asks, tmp_path)
        assert list(texts.glob("circuitry-answer-*"))
        asks.process.send_signal(signal.SIGTERM)
        time.sleep(0.5)
        asks.process.send_signal(signal.SIGTERM)
        assert asks.ends() == 143, run.engine
        assert list(texts.glob("circuitry-answer-*")) == []
        is_left_alone(asks, before)
        if who == "cof answer":
            run.type(CTRL_C)
            assert run.terminal.ends() == 130
        shutil.rmtree(questions, ignore_errors=True)


def test_an_editor_that_is_not_there(start: Start) -> None:  # noqa: F811
    looks = []
    for run in start({"doc.yml": document(ask(question="A?", lines=4))}, size=SIZE, EDITOR="no-such-editor -x"):
        run.terminal.shows("A?", STOPS)
        run.type("\x07")
        run.terminal.shows("The editor 'no-such-editor -x' can't be opened", STOPS)
        looks.append(seen(run))
        run.type(f"x{ENTER}")
        assert run.terminal.ends() == 0
    assert looks[0] == looks[1]


def test_there_can_be_no_file_for_the_editor(start: Start, tmp_path: Path) -> None:  # noqa: F811
    """The form is still there, with what was typed."""
    edits, files = editor(tmp_path, "printf ' and edited' >> \"$1\""), tmp_path / "files"
    looks = []
    for run in start({"doc.yml": document(ask(question="A?", lines=4))}, size=SIZE, EDITOR=edits, TMPDIR=str(files)):
        files.mkdir()
        run.terminal.shows("A?", STOPS)
        run.type("typed")
        # Python looks for the folder of temporary files once.
        run.type("\x07")
        run.terminal.shows("typed and edited", STOPS)
        shutil.rmtree(files)
        run.type("\x07")
        run.terminal.shows("There can't be a file for the editor: No such file or directory.", "typed and edited", STOPS)
        looks.append(seen(run))
        run.type(f"!{ENTER}")
        assert node_at(run.ends(), "go")["value"] == "typed and edited!"
    assert looks[0] == looks[1]


def test_a_file_that_cannot_be_written_leaves_no_folder(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    def is_full(*_given: Any, **_options: Any) -> int:
        raise OSError(errno.ENOSPC, os.strerror(errno.ENOSPC))

    monkeypatch.setattr(tempfile, "tempdir", str(tmp_path))
    monkeypatch.setattr(Path, "write_text", is_full)
    with pytest.raises(OSError, match=os.strerror(errno.ENOSPC)):
        _file_with("typed")
    assert list(tmp_path.iterdir()) == []


@pytest.mark.parametrize("how", ["an answer from elsewhere", "a request to end"])
def test_an_editor_ends_with_its_question(start: Start, tmp_path: Path, how: str) -> None:  # noqa: F811
    edits = editor(tmp_path, OPEN)
    for run in start({"doc.yml": document(ask(question="A?", lines=4))}, size=SIZE, EDITOR=edits):
        (tmp_path / "opened").unlink(missing_ok=True)
        before = run.terminal.settings()
        run.terminal.shows("A?", STOPS)
        run.type("\x07")
        wait_until((tmp_path / "opened").exists, run.terminal.process, "it is in the editor")
        if how == "a request to end":
            run.terminal.process.send_signal(signal.SIGTERM)
        else:
            _answer("x")
        assert run.terminal.ends() == (143 if how == "a request to end" else 0), run.engine
        is_left_alone(run.terminal, before)
        if how == "a request to end":
            is_put_aside(run)


@pytest.mark.parametrize(
    ("size", "environ"),
    [((59, 16), {}), ((60, 15), {}), (SIZE, {"TERM": "dumb"}), (SIZE, {"CIRCUITRY_FORMS": "plain"})],
)
def test_the_plain_form_asks_where_none_can_be_drawn(
    start: Start,  # noqa: F811
    size: tuple[int, int],
    environ: dict[str, str],
) -> None:
    for run in start({"doc.yml": document(GO)}, size=size, **environ):
        before = run.terminal.settings()
        run.terminal.see("Publish?\n  1. publish\n  2. stop\nNumber or name: ")
        assert run.terminal.settings() == before
        run.type("1\n")
        assert run.terminal.ends() == 0


def test_colors_are_those_that_the_terminal_has(start: Start) -> None:  # noqa: F811
    for environ, expected in (({}, "\x1b[1;34menter"), ({"NO_COLOR": "1"}, "\x1b[1menter")):
        for run in start({"doc.yml": document(GO)}, size=SIZE, **environ):
            run.terminal.shows("Publish?", STOPS)
            run.terminal.gets(expected)
            run.type(f"1{ENTER}")
            assert run.terminal.ends() == 0
    for run in start({"doc.yml": document(GO)}, size=SIZE, COLORTERM="truecolor"):
        run.terminal.shows("Publish?", STOPS)
        run.terminal.gets("\x1b]11;?")
        run.type("\x1b]11;rgb:ffff/ffff/ffff\x1b\\")
        run.terminal.gets("\x1b[1;38;2;30;102;245menter")
        run.type(f"1{ENTER}")
        assert run.terminal.ends() == 0


# `cof answer`, which shows the same form for a run of either engine.


def test_cof_answer_shows_the_same_form(start: Start, answering: Answering) -> None:  # noqa: F811
    fields = {"a": {"question": "A?"}, "b": {"question": "B?", "format": "file"}}
    looks = []
    for run in start({"doc.yml": document(ask(fields=fields, countdown="2h")), "sub/x.txt": "x"}, size=SIZE):
        run.terminal.shows("A?", STOPS)
        other = answering()
        before = other.settings()
        # `esc` does the same there.
        other.shows("A?", WAITS, QUITS, without="esc")
        other.type("from elsewhere")
        other.shows("from elsewhere", "the countdown stands still")
        # The path is one from the folder of the run, and `tab` completes it there.
        other.type(f"{ENTER}su{TAB}x{TAB}")
        other.shows("sub/x.txt")
        look = [seen(other)]
        other.type(ENTER)
        assert other.ends() == 0
        is_left_alone(other, before)
        look.append(seen(other))
        assert node_at(run.ends(), "go")["value"] == {"a": "from elsewhere", "b": "sub/x.txt"}
        look.append(seen(run))
        looks.append(look)
    assert looks[0] == looks[1]
    assert looks[0][1].splitlines()[0] == "doc.yml (RUNRUNRU): prime.go has its answer: a: from elsewhere; b: sub/x.txt"
    assert looks[0][2].splitlines()[0] == "? go → a: from elsewhere; b: sub/x.txt  from cof answer"


def test_cof_answer_ends_when_somebody_else_answers(start: Start, answering: Answering) -> None:  # noqa: F811
    for run in start({"doc.yml": document(GO, ask("next", question="And now?"))}, size=SIZE):
        run.terminal.shows("Publish?", STOPS)
        other = answering()
        before = other.settings()
        other.shows("Publish?", WAITS)
        run.type(f"1{ENTER}")
        assert other.ends() == 1
        is_left_alone(other, before)
        assert "prime.go has an answer from somebody else already." in str(other.now)
        run.terminal.shows("And now?", STOPS)
        run.type(f"x{ENTER}")
        assert run.terminal.ends() == 0


@pytest.mark.parametrize(
    ("leaves", "code"),
    [
        (lambda other: other.type(ESCAPE), 0),
        (lambda other: other.type(CTRL_C), 130),
        (lambda other: other.type(CTRL_C * 2), 130),
        (lambda other: other.process.send_signal(signal.SIGTERM), 143),
        (lambda other: other.process.send_signal(signal.SIGHUP), 129),
    ],
    ids=["later", "ctrl-c", "ctrl-c twice", "a request to end", "a hangup"],
)
def test_cof_answer_can_be_left(
    start: Start,  # noqa: F811
    answering: Answering,
    leaves: Callable[[OnTerminal], None],
    code: int,
) -> None:
    for run in start({"doc.yml": document(ask(question="A?", default="pay", countdown="2h"))}, size=SIZE):
        run.terminal.shows("A?", STOPS)
        other = answering()
        before = other.settings()
        other.shows("A?", WAITS)
        other.type("typed")
        other.shows("typed", "the countdown stands still")
        leaves(other)
        assert other.ends() == code
        is_left_alone(other, before)
        # The countdown stood only for this program.
        waits = re.search(r"doc\.yml \([0-9a-f]{8}\) still waits: \"pay\" counts in (2h|1h59m\d+s)\.", str(other.now))
        assert bool(waits) == (code in (0, 130)), str(other.now)
        [waiting] = waiting_runs()
        held = waiting.questions[0].folder / "hold.json"
        run.terminal.waits_for(lambda held=held: not held.exists(), "the countdown goes on")
        run.type(f"\x15here{ENTER}")
        assert run.terminal.ends() == 0


def test_cof_answer_says_that_the_run_has_ended(start: Start, answering: Answering) -> None:  # noqa: F811
    for run in start({"doc.yml": document(GO)}, size=SIZE):
        run.terminal.shows("Publish?", STOPS)
        other = answering()
        before = other.settings()
        other.shows("Publish?", WAITS)
        run.type(CTRL_C)
        assert run.terminal.ends() == 130
        assert other.ends() == 1
        is_left_alone(other, before)
        assert ") has ended, and hasn't taken the answer." in str(other.now)
