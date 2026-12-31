"""``cof answer`` for a run that isn't there any more (``cli/answer.py``, ``cli/paused_run.py``)."""

from __future__ import annotations

import json
import os
import re
import shutil
import subprocess
import sys
import sysconfig
from collections.abc import Callable
from pathlib import Path
from types import SimpleNamespace
from typing import Any

import pytest
import typer
from typer.testing import CliRunner, Result

from circuitry.ask.folder import (
    VERSION,
    Outcome,
    QuestionsOfRun,
    WaitingQuestion,
    WaitingRun,
    all_runs,
    forget,
    remove_question,
)
from circuitry.ask.form import read_form
from circuitry.ask.terminal import Asked, Terminal, Typed
from circuitry.cli.answer import _ask, _command
from circuitry.cli.app import app
from circuitry.core.prompt_compose import document_content_digest

DOCUMENT = "effects: [{type: yield, name: x, template: x}]\n"
Leaves = Callable[..., Path]


@pytest.fixture(autouse=True)
def questions(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Path:
    folder = tmp_path / "questions"
    folder.mkdir(mode=0o700)
    monkeypatch.setenv("CIRCUITRY_QUESTIONS_DIR", str(folder))
    monkeypatch.delenv("CIRCUITRY_RUN_ID", raising=False)
    return folder


@pytest.fixture
def started(monkeypatch: pytest.MonkeyPatch) -> list[list[str]]:
    """What `cof answer` has become. Nothing is started."""
    commands: list[list[str]] = []

    def becomes(_program: str, command: list[str]) -> None:
        commands.append(command)
        raise SystemExit(7)

    monkeypatch.setattr(os, "name", "posix")
    monkeypatch.setattr(os, "execv", becomes)
    return commands


@pytest.fixture
def leaves(tmp_path: Path, questions: Path) -> Leaves:
    """What a run with this id has left that has died: an open question for each path of
    *asks*, and one with an answer for each path of *answered*."""
    work = tmp_path / "work"
    work.mkdir()
    (work / "doc.yml").write_text(DOCUMENT)
    digest = document_content_digest(work / "doc.yml", {})
    form = read_form({"question": "Publish?", "options": ["publish", "stop"]}, step="go").form
    assert form is not None

    def left(run_id: str, *asks: str, answered: tuple[str, ...] = (), **about: Any) -> Path:
        folder = questions / run_id
        run = {
            "v": VERSION, "run_id": run_id, "document": "doc.yml", "document_hash": digest, "name": "prime",
            "engine": "cof", "cwd": str(work), "started_at": "2026-12-28T10:00:00+00:00",
            "arguments": {"orchestration": "doc.yml"}, "continues": "before", **about,
        }  # fmt: skip
        folder.mkdir(mode=0o700)
        for name, data in (("run.json", run), ("state.json", {}), ("lock", "")):
            (folder / name).write_text(json.dumps(data))
        for number, path in enumerate([*asks, *answered], 1):
            question = {"v": VERSION, "id": f"{run_id}/{number}", "path": path, "asked_at": "2026-12-28T10:00:01+00:00",
                        "document": "doc.yml", "by_model": False, "form": form.data}  # fmt: skip
            (folder / str(number)).mkdir(mode=0o700)
            (folder / str(number) / "question.json").write_text(json.dumps(question))
            if path in answered:
                sent = {"v": VERSION, "answer": "stop", "from": "osi", "at": "2026-12-28T10:00:02+00:00"}
                (folder / str(number) / "answer.json").write_text(json.dumps(sent))
        return folder

    return left


def answer(*arguments: str) -> Result:
    return CliRunner().invoke(app, ["answer", *arguments], env={"COLUMNS": "200"})


def said(result: Result) -> str:
    return re.sub(r"\x1b\[[0-9;]*m", "", result.output)


def goes_on(run_id: str) -> list[str]:
    # These tests aren't started by an installed `cof`.
    program, *how, run, resume, named = _command_of(run_id)
    assert (program, how[0], run, resume, named) == (sys.executable, "-c", "run", "--resume", run_id)
    return [program, *how, run, resume, named]


def _command_of(run_id: str) -> list[str]:
    return _command(WaitingRun(Path(), {"run_id": run_id, "engine": "cof"}, is_paused=True))[0]


@pytest.mark.parametrize("starts", ["the installed cof", "anything else"])
def test_no_python_file_of_the_folder_is_run(
    starts: str, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    cof = Path(sysconfig.get_path("scripts"), "cof.exe" if os.name == "nt" else "cof")
    monkeypatch.setattr(sys, "argv", [str(cof.with_suffix("")) if starts == "the installed cof" else "app.py"])
    command = _command_of("aaaa-1")
    assert (command[0] == str(cof)) == (starts == "the installed cof")
    here = tmp_path / "somebody's"
    here.mkdir()
    for name in ("yaml", "typer", "secrets", "circuitry"):
        (here / f"{name}.py").write_text(f"open({str(tmp_path / 'was-run')!r}, 'w').close()\n")
    env = {**os.environ, "HOME": str(tmp_path / "home")}
    ran = subprocess.run(command, cwd=here, env=env, capture_output=True, text=True, timeout=60, check=False)
    assert not (tmp_path / "was-run").exists()
    # There is no such run.
    assert ran.returncode == 1, ran.stderr
    assert "aaaa-1" in ran.stdout + ran.stderr or "orchestration" in ran.stdout + ran.stderr


def test_the_list_says_that_a_run_is_paused(leaves: Leaves) -> None:
    leaves("aaaa-1", "prime.go", label="nightly")
    leaves("bbbb-2", answered=("prime.go",), started_at="2026-12-29T10:00:00+00:00")
    lines = said(answer()).splitlines()
    assert lines[0] == "1. doc.yml asks at prime.go: Publish?"
    assert re.fullmatch(r"   Run aaaa-1 \(nightly\), paused, not running, asked at 2026-12-28 \d\d:\d\d", lines[1])
    assert lines[2] == "2. doc.yml waits for no answer any more, and can go on: cof answer bbbb-2"
    assert re.fullmatch(r"   Run bbbb-2, paused, not running, started at 2026-12-(29|30) \d\d:\d\d", lines[3])
    one, two = json.loads(answer("--json").output)
    assert (one["run_id"], one["path"], one["paused"]) == ("aaaa-1", "prime.go", True)
    assert (two["run_id"], two["paused"], "path" in two, "cannot_go_on" in two) == ("bbbb-2", True, False, False)


def test_an_answer_lets_the_run_go_on_in_this_terminal(leaves: Leaves, started: list[list[str]]) -> None:
    folder = leaves("aaaa-1", "prime.go")
    result = answer("aaaa", "Publish")
    # The exit code is that of the run.
    assert (result.exit_code, started) == (7, [goes_on("aaaa-1")])
    assert "doc.yml goes on in this terminal." in said(result)
    sent = json.loads((folder / "1" / "answer.json").read_text())
    assert (sent["answer"], sent["from"]) == ("Publish", "cof answer")


def test_a_run_goes_on_with_its_own_engine_or_with_cof(
    leaves: Leaves, started: list[list[str]], monkeypatch: pytest.MonkeyPatch
) -> None:
    leaves("aaaa-1", "prime.go", "prime.b", engine="electricity")
    monkeypatch.setattr(shutil, "which", lambda name: f"/bin/{name}")
    answer("aaaa", "publish", "--step", "prime.go")
    assert started == [["/bin/electricity", "run", "--resume", "aaaa-1"]]
    monkeypatch.setattr(shutil, "which", lambda _name: None)
    result = answer("aaaa", "publish", "--step", "prime.b")
    assert started[1:] == [goes_on("aaaa-1")]
    assert "with cof, because electricity isn't installed here" in said(result)


@pytest.mark.parametrize("no_start", ["--no-start", "--json"])
def test_an_answer_can_be_left_without_a_start(leaves: Leaves, started: list[list[str]], no_start: str) -> None:
    folder = leaves("aaaa-1", "prime.go")
    result = answer("aaaa", "stop", no_start)
    assert (result.exit_code, started) == (0, [])
    assert (folder / "1" / "answer.json").exists()
    if no_start == "--json":
        told = json.loads(result.output)
        assert told == {
            "ok": True, "outcome": "waits", "run_id": "aaaa-1", "document": "doc.yml", "path": "prime.go",
            "goes_on_with": goes_on("aaaa-1"),
        }  # fmt: skip
    else:
        assert "doc.yml (aaaa-1) goes on with: cof run --resume aaaa-1" in said(result)


def test_an_answer_that_does_not_fit_starts_nothing(leaves: Leaves, started: list[list[str]]) -> None:
    folder = leaves("aaaa-1", "prime.go")
    result = answer("aaaa", "perhaps")
    assert (result.exit_code, started) == (1, [])
    assert "'perhaps' isn't one of the options" in said(result)
    assert not (folder / "1" / "answer.json").exists()


def test_a_run_whose_questions_are_answered_is_just_started(leaves: Leaves, started: list[list[str]]) -> None:
    leaves("aaaa-1", answered=("prime.go",))
    # Nothing goes on that nobody has named.
    assert answer().exit_code == 0
    assert started == []
    assert "waits for no answer any more" in said(answer("aaaa", "stop"))
    assert started == []
    assert (answer("aaaa").exit_code, started) == (7, [goes_on("aaaa-1")])


@pytest.mark.parametrize(
    ("what", "why"),
    [
        ("changed", "doc.yml has changed since. To go on all the same: cof run --resume aaaa-1 --force"),
        ("gone", "Its document has gone: "),
        ("folder", "The folder that this run worked in has gone: "),
        ("arguments", "The program that started this run didn't save how to repeat it."),
    ],
)
def test_why_a_run_cannot_go_on_is_said_before_the_answer(
    leaves: Leaves, started: list[list[str]], tmp_path: Path, what: str, why: str
) -> None:
    folder = leaves("aaaa-1", "prime.go", **({"arguments": {}} if what == "arguments" else {}))
    if what == "changed":
        (tmp_path / "work" / "doc.yml").write_text(DOCUMENT + "# more\n")
    elif what == "gone":
        (tmp_path / "work" / "doc.yml").unlink()
    elif what == "folder":
        shutil.rmtree(tmp_path / "work")
    assert why in said(answer())
    whole = json.loads(answer("--json").output)[0]["cannot_go_on"]
    assert why in whole
    why = whole
    result = answer("aaaa", "stop")
    assert (result.exit_code, started) == (1, [])
    assert f"this run can't go on: {why}" in said(result)
    assert not (folder / "1" / "answer.json").exists()
    # It can still be left for a run that is started in another way.
    result = answer("aaaa", "stop", "--no-start")
    assert result.exit_code == 0
    assert f"doc.yml (aaaa-1) can't go on: {why}" in said(result)
    assert "goes on with" not in said(result)
    assert (folder / "1" / "answer.json").exists()
    # Now it waits for no answer any more.
    lines = said(answer()).splitlines()
    assert lines[0] == "1. doc.yml waits for no answer any more"
    assert f"It can't go on: {why}" in lines[2]
    refused = said(answer("aaaa", "stop"))
    assert f"doc.yml (aaaa-1) waits for no answer any more. It can't go on: {why}" in refused
    (folder / "1" / "answer.json").unlink()
    told = json.loads(answer("aaaa", "stop", "--no-start", "--json").output)
    assert (told["ok"], why in told["cannot_go_on"], "goes_on_with" in told) == (True, True, False)


def test_a_run_is_only_forgotten_by_whoever_says_so(leaves: Leaves, questions: Path) -> None:
    folder = leaves("aaaa-1", "prime.go", "prime.b")
    result = answer("aaaa", "--forget")
    assert result.exit_code == 1
    assert "What its finally: would do isn't done." in said(result)
    assert "say --yes if nobody is there" in said(result)
    assert folder.exists()
    assert answer("--forget", "--yes").exit_code == 1
    assert answer("aaaa", "stop", "--forget", "--yes").exit_code == 1
    assert answer("aaaa", "--yes").exit_code == 1
    assert folder.exists()
    result = answer("aaaa", "--forget", "--yes")
    assert (result.exit_code, "Forgotten." in said(result)) == (0, True)
    assert list(questions.iterdir()) == []


def test_a_run_that_is_there_is_not_forgotten(questions: Path) -> None:
    run = QuestionsOfRun("aaaa-1", lambda: {"document": "doc.yml"})
    run.ask({"path": "prime.go"})
    result = answer("aaaa", "--forget", "--yes")
    assert result.exit_code == 1
    assert "this run is still there" in said(result)
    assert len(all_runs()) == 1
    run.close()


def _ask_again(run: QuestionsOfRun, earlier: WaitingRun, *, goes_on: bool = True, form: Any = None) -> None:
    """The step begins that had asked the first question of *earlier*. Unless it *goes_on*, that
    question goes, as :meth:`.waiting.People.step_begins` lets it."""
    before = earlier.questions[0].data
    for gone in run.step_begins(before["path"], goes_on=goes_on, asked=None):
        remove_question(gone.folder)
    run.ask({"path": before["path"], "asked_at": "", "form": form or before["form"]})


def test_somebody_else_goes_on_with_the_run_meanwhile(
    leaves: Leaves, started: list[list[str]], monkeypatch: pytest.MonkeyPatch
) -> None:
    leaves("aaaa-1", "prime.go")
    [paused] = all_runs()
    monkeypatch.setattr("circuitry.ask.folder.all_runs", lambda: [paused])
    other = QuestionsOfRun("cccc-3", lambda: {"document": "doc.yml"})
    other.take_over(paused)
    is_with = "Somebody else goes on with this run already, as doc.yml (cccc-3)."
    result = answer("aaaa", "stop")
    assert (result.exit_code, started) == (1, [])
    assert f"{is_with} It hasn't asked at prime.go again yet." in said(result)
    _ask_again(other, paused)
    result = answer("aaaa", "stop")
    assert (result.exit_code, started) == (1, [])
    assert f"{is_with} The question is open there: cof answer cccc-3 --step prime.go" in said(result)
    other.close()


class _TypesPublish(Terminal):
    """Somebody who answers in each turn, after *does* has got the number of the turn."""

    def __init__(self, does: Callable[[int], None]) -> None:
        super().__init__(None, lambda _text: None)  # type: ignore[arg-type]
        self._does = does
        self.turns = 0
        self.why: list[str] = []

    def turn(self, asked: Asked) -> Typed:
        self.turns += 1
        assert self.turns < 200, "cof answer never sends the answer"
        self._does(self.turns)
        return Typed(is_answered=True, answer="publish")

    def refused(self, asked: Asked, why: str) -> None:
        self.why.append(why)


def test_an_answer_that_is_sent_before_the_run_that_goes_on_asks_again_is_kept(
    leaves: Leaves, monkeypatch: pytest.MonkeyPatch, capsys: pytest.CaptureFixture[str]
) -> None:
    leaves("aaaa-1", "prime.go")
    [paused] = all_runs()
    other = QuestionsOfRun("cccc-3", lambda: {"document": "doc.yml"})

    def goes_on(turn: int) -> None:
        if turn == 1:
            other.take_over(paused)
        elif turn == 3:
            _ask_again(other, paused)

    terminal = _TypesPublish(goes_on)
    monkeypatch.setattr("circuitry.ask.terminal.own_terminal", lambda: terminal)
    sent = []

    def send(run: WaitingRun, _question: WaitingQuestion, answer: str, *, source: str) -> Outcome:
        sent.append((run.data["run_id"], answer, source))
        return Outcome("taken")

    monkeypatch.setattr("circuitry.ask.folder.send", send)
    assert _ask([(paused, paused.questions[0])]) is None
    other.close()
    assert sent == [("cccc-3", "publish", "cof answer")]
    assert set(terminal.why) == {"somebody else goes on with this run just now. Send it again in a moment"}
    assert re.sub(r"\x1b\[[0-9;]*m", "", capsys.readouterr().out) == "doc.yml (cccc-3): prime.go has its answer: publish\n"


_GOES_ON = "Somebody else goes on with this run already, as doc.yml (cccc-3). "


@pytest.mark.parametrize(
    ("happens", "told"),
    [
        ("asks something else", _GOES_ON + "It has asked at prime.go again: cof answer cccc-3 --step prime.go"),
        ("asks it anew", _GOES_ON + "It has asked at prime.go again: cof answer cccc-3 --step prime.go"),
        ("asks two", _GOES_ON + "It has asked at prime.go again: cof answer cccc-3 --step 'prime.go#3'"),
        ("asks nothing", _GOES_ON + "prime.go doesn't wait for this answer any more."),
        ("is forgotten", "doc.yml (aaaa-1): prime.go doesn't wait for this answer any more."),
    ],
)
def test_a_form_ends_if_nobody_waits_for_its_answer_any_more(
    leaves: Leaves, monkeypatch: pytest.MonkeyPatch, capsys: pytest.CaptureFixture[str], happens: str, told: str
) -> None:
    leaves("aaaa-1", "prime.go")
    [paused] = all_runs()
    other = QuestionsOfRun("cccc-3", lambda: {"document": "doc.yml"})

    def does(_turn: int) -> None:
        if happens == "is forgotten":
            forget(paused)
        else:
            other.take_over(paused)
            for gone in other.step_begins("prime.go", goes_on=False, asked=None):
                remove_question(gone.folder)
            if happens in ("asks something else", "asks two"):
                _ask_again(other, paused, goes_on=False, form={"title": "Really?"})
            if happens == "asks it anew":
                _ask_again(other, paused, goes_on=False)

    now = 0.0

    def sleep(seconds: float) -> None:
        nonlocal now
        # The other branch is a little slower.
        if happens == "asks two" and now == 0:
            _ask_again(other, paused, goes_on=False)
        now += seconds

    monkeypatch.setattr("circuitry.cli.answer.time", SimpleNamespace(sleep=sleep, monotonic=lambda: now))
    monkeypatch.setattr("circuitry.ask.terminal.own_terminal", lambda: _TypesPublish(does))
    with pytest.raises(typer.Exit) as ended:
        _ask([(paused, paused.questions[0])])
    other.close()
    assert ended.value.exit_code == 1
    said = re.sub(r"\x1b\[[0-9;]*m", "", capsys.readouterr().err)
    assert said == f"{told}\n"


@pytest.mark.parametrize("has_changed", [False, True])
def test_ctrl_c_leaves_a_paused_run_as_it_is(
    leaves: Leaves,
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
    tmp_path: Path,
    has_changed: bool,
) -> None:
    folder = leaves("aaaa-1", "prime.go")
    if has_changed:
        (tmp_path / "work" / "doc.yml").write_text(DOCUMENT + "# more\n")
    [paused] = all_runs()

    def interrupted(_turn: int) -> None:
        raise KeyboardInterrupt

    monkeypatch.setattr("circuitry.ask.terminal.own_terminal", lambda: _TypesPublish(interrupted))
    with pytest.raises(KeyboardInterrupt):
        # As with `--no-start`: else the form of one that can't go on doesn't open.
        _ask([(paused, paused.questions[0])], starts=False)
    said = re.sub(r"\x1b\[[0-9;]*m", "", capsys.readouterr().err)
    if has_changed:
        assert said.startswith("doc.yml (aaaa-1) still waits, but it can't go on: ")
        assert said.endswith("doc.yml has changed since. To go on all the same: cof run --resume aaaa-1 --force\n")
    else:
        assert said == "doc.yml (aaaa-1) still waits. It is paused, and goes on once it has an answer.\n"
    assert not (folder / "1" / "answer.json").exists()


def test_a_run_that_dies_before_it_looks_at_the_answer_is_paused(leaves: Leaves, monkeypatch: pytest.MonkeyPatch) -> None:
    leaves("aaaa-1", "prime.go")
    [paused] = all_runs()
    there = WaitingRun(paused.folder, paused.data, [WaitingQuestion(paused.questions[0].folder, paused.questions[0].data)])
    # It was there when `cof answer` looked, and has died since.
    with monkeypatch.context() as patched:
        patched.setattr("circuitry.cli.answer._found", lambda _name, _step: [(there, there.questions[0])])
        result = answer("aaaa", "stop")
    assert result.exit_code == 1
    has_it = "doc.yml (aaaa-1) isn't there any more, but it has the answer."
    assert f"{has_it} It goes on with: cof answer aaaa-1" in said(result)
    assert "doc.yml waits for no answer any more, and can go on" in said(answer())


def test_an_electricity_of_this_folder_is_not_run(leaves: Leaves, monkeypatch: pytest.MonkeyPatch) -> None:
    # What Windows finds first.
    monkeypatch.setattr(shutil, "which", lambda name: None if os.path.isabs(name) else f"./{name}.EXE")
    run = WaitingRun(Path(), {"run_id": "aaaa-1", "engine": "electricity"}, is_paused=True)
    assert _command(run)[0] == goes_on("aaaa-1")
