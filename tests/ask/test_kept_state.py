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


class Kept:
    def __init__(self) -> None:
        self.warnings: list[str] = []
        self.kept = KeptState(lock=threading.RLock(), on_failure=self.warnings.append)
        self.run = QuestionsOfRun("run-1", dict, kept=self.kept)
        self.state: dict[str, Any] = {"prime": {}}
        self.kept.on_write(self.state)

    def begins(self, name: str) -> None:
        self.kept.on_start(f"prime.{name}", {})
        self.kept.on_write(self.state)

    def finishes(self, name: str) -> None:
        self.state["prime"][name] = {"value": 1, "meta": {"completed_at": "now"}}
        self.kept.on_complete(f"prime.{name}", {})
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
    run.begins("b")
    assert len(seen) == 2
    second = run.run.ask({"path": "prime.y"})
    # Nothing has finished since, and what only began isn't written.
    run.begins("c")
    run.kept.on_write(run.state)
    assert len(seen) == 2
    run.finishes("b")
    assert len(seen) == 3
    assert list(json.loads(file.read_text())["prime"]) == ["a", "b"]
    first.take()
    assert file.exists()
    second.take()
    assert not file.exists()
    run.finishes("c")
    assert not file.exists()
    run.run.close()


def test_what_changes_between_two_steps_is_written_until_the_next_one_begins(file: Path) -> None:
    run = Kept()
    run.finishes("a")
    run.run.ask({"path": "prime.x"})

    def saved() -> Any:
        return json.loads(file.read_text())["prime"].get("part")

    # Another thread, which has finished nothing, begins a step.
    other = threading.Thread(target=run.begins, args=("z",))
    other.start()
    other.join()
    # A `use` waits before its next try.
    run.state["prime"]["part"] = "waits"
    run.kept.on_write(run.state)
    assert saved() == "waits"
    # What nobody has handed over is there when the next step begins, too.
    run.state["prime"]["part"] = "tries again"
    run.begins("b")
    assert saved() == "tries again"
    run.state["prime"]["part"] = "in the step"
    run.kept.on_write(run.state)
    assert saved() == "tries again"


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

    monkeypatch.setattr(module, "put", is_full)
    run.finishes("a")
    run.finishes("b")
    assert not file.exists()
    [warning] = run.warnings
    assert "won't outlive a restart of the computer" in warning and "No space left" in warning
    monkeypatch.undo()
    # The question is asked all the same.
    assert (question.folder / "question.json").exists()


def test_a_run_that_nobody_expected_to_ask_says_that_it_will_not_go_on(file: Path) -> None:
    kept = KeptState(lock=threading.RLock(), on_failure=lambda _why: None)
    assert not QuestionsOfRun("run-1", dict, kept=kept).ask({"path": "prime.x"}).outlives_restart
    assert not file.exists()
