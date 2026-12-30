"""The state of a run beside its open questions (``ask/kept_state.py``)."""

from __future__ import annotations

import json
import os
import stat
import threading
from pathlib import Path
from typing import Any

import pytest

from circuitry.ask import kept_state as module
from circuitry.ask.folder import QuestionsOfRun
from circuitry.ask.kept_state import KeptState
from circuitry.core.store import Store


class Kept:
    def __init__(self) -> None:
        self.warnings: list[str] = []
        self.kept = KeptState(lock=threading.RLock(), on_failure=self.warnings.append)
        self.run = QuestionsOfRun("run-1", dict, kept=self.kept)
        self.state: dict[str, Any] = {"prime": {}}
        self.kept.on_write(self.state)

    def finishes(self, name: str) -> None:
        number = {"x": 1, "y": 2}.get(name)
        asked = {"question": {"id": f"run-1/{number}"}} if number else {}
        self.state["prime"][name] = {"value": 1, "meta": {"completed_at": "now", **asked}}
        self.kept.on_write(self.state)


@pytest.fixture
def file(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Path:
    monkeypatch.setenv("CIRCUITRY_QUESTIONS_DIR", str(tmp_path / "questions"))
    return tmp_path / "questions" / "run-1" / "state.json"


def test_it_is_there_before_the_question_and_as_long_as_one_is_open(file: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    run = Kept()
    run.finishes("a")
    assert not file.parent.exists()
    seen = []
    put = module.put

    def puts(folder: Path, name: str, data: Any) -> None:
        seen.append(sorted(path.name for path in folder.iterdir()))
        put(folder, name, data)

    monkeypatch.setattr(module, "put", puts)
    first = run.run.ask({"path": "prime.x"})
    assert seen == [["lock", "run.json"]]
    assert first.outlives_restart
    second = run.run.ask({"path": "prime.y"})
    run.finishes("b")
    assert list(json.loads(file.read_text())["prime"]) == ["a", "b"]
    first.take()
    run.finishes("x")
    assert file.exists()
    second.take()
    run.finishes("y")
    assert not file.exists()
    run.finishes("c")
    assert not file.exists()
    run.run.close()


def test_a_question_that_was_answered_goes_with_the_first_state_that_has_the_end_of_its_step(
    file: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    run = Kept()
    question = run.run.ask({"path": "prime.x"})
    assert question.send("yes", source="terminal")
    question.take()
    put_away = file.parent / ".1"

    def left() -> list[str]:
        return sorted(path.name for path in put_away.iterdir()) if put_away.exists() else []

    # Whoever has answered sees that it was taken, and nobody else can answer it.
    assert not question.folder.exists()
    assert left() == ["answer.json", "question.json"]
    # The end of another step, and of one at the same path in another branch.
    run.finishes("a")
    run.state["prime"]["x"] = {"meta": {"completed_at": "now", "question": {"id": "run-1/2"}}}
    run.kept.on_write(run.state)
    assert left() == ["answer.json", "question.json"]
    seen = []
    put = module.put

    def puts(folder: Path, name: str, data: Any) -> None:
        put(folder, name, data)
        seen.append(left())

    monkeypatch.setattr(module, "put", puts)
    run.finishes("x")
    # First the end is saved, and then the question goes.
    assert seen == [["answer.json", "question.json"]]
    assert left() == []
    assert not file.exists()
    run.run.close()


def test_a_question_goes_when_its_step_has_failed_with_the_answer(file: Path) -> None:
    run = Kept()
    question = run.run.ask({"path": "prime.x"})
    question.take()
    run.state["prime"]["x"] = {"meta": {"completed_at": "now", "error": "it can't be taken"}}
    run.kept.on_write(run.state)
    assert not (file.parent / ".1").exists()


def test_a_run_that_ends_before_the_end_of_the_step_is_saved_leaves_nothing(file: Path) -> None:
    run = Kept()
    question = run.run.ask({"path": "prime.x"})
    question.send("yes", source="terminal")
    question.take()
    run.run.close()
    assert not file.parent.exists()


def test_what_is_handed_over_is_written_but_for_what_is_named(file: Path) -> None:
    kept = KeptState(lock=threading.RLock(), on_failure=lambda _why: None)
    state: dict[str, Any] = {"prime": {}}
    store = Store(state, on_write=kept.on_write)
    kept.on_write(state)
    QuestionsOfRun("run-1", dict, kept=kept).ask({"path": "prime.x"})

    def saved() -> Any:
        return json.loads(file.read_text())["prime"]

    store.set("prime.a.value", 1)
    assert saved() == {"a": {"value": 1}}
    # What a step says about itself while it runs.
    store.set("prime.b.meta.live", {"seconds": 1}, passing=True)
    assert saved() == {"a": {"value": 1}}
    store.unset("prime.b.meta.live")
    assert saved() == {"a": {"value": 1}}
    # In a branch, which hands over a copy of its own.
    [branch] = store.child("prime").parallel_branches(1)
    branch.set("c.meta.waiting_for", "gpu", passing=True)
    assert saved() == {"a": {"value": 1}}
    branch.publish()
    assert saved() == {"a": {"value": 1}, "b": {"meta": {}}, "c": {"meta": {"waiting_for": "gpu"}}}


@pytest.mark.skipif(os.name != "posix", reason="needs the modes of files")
def test_only_the_user_can_read_it(file: Path) -> None:
    Kept().run.ask({"path": "prime.x"})
    assert stat.S_IMODE(file.stat().st_mode) == 0o600


def test_a_state_that_cannot_be_written_is_said_once_and_the_old_one_goes(file: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    run = Kept()
    question = run.run.ask({"path": "prime.x"})
    assert file.exists()

    def is_full(*_given: Any) -> None:
        raise OSError(28, "No space left on device")

    answered = run.run.ask({"path": "prime.y"})
    answered.take()
    assert (file.parent / ".2").exists()
    monkeypatch.setattr(module, "put", is_full)
    run.finishes("a")
    # Nothing goes on from here any more, so nobody needs its answer.
    assert not (file.parent / ".2").exists()
    run.finishes("b")
    assert not file.exists()
    [warning] = run.warnings
    assert "won't outlive a restart of the computer" in warning and "No space left" in warning
    monkeypatch.undo()
    # The question is asked all the same.
    assert (question.folder / "question.json").exists()
    question.take()
    assert not (file.parent / ".1").exists()


def test_a_run_that_nobody_expected_to_ask_says_that_it_will_not_go_on(file: Path) -> None:
    kept = KeptState(lock=threading.RLock(), on_failure=lambda _why: None)
    assert not QuestionsOfRun("run-1", dict, kept=kept).ask({"path": "prime.x"}).outlives_restart
    assert not file.exists()
