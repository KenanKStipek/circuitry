"""A run that dies while a question is open, and the one that goes on with it (#1052)."""

from __future__ import annotations

import json
import os
import signal
import stat
import subprocess
import sys
import time
from collections.abc import Iterator
from pathlib import Path
from typing import Any

import pytest

pytestmark = pytest.mark.skipif(os.name != "posix", reason="needs signals")

_DEADLINE_S = 60


def _writes(name: str, text: str, *, then: str = "") -> str:
    args = json.dumps(["-c", f"echo {text} >> log{then}"])
    return (
        f"{{type: tool, name: {name}, provider: shell, "
        f"params: {{command: sh, allowed_commands: [sh], args: {args}}}}}"
    )


_ASKS = "{type: tool, name: go, provider: ask, params: {question: Go on?, options: [go, stop]}}"
_BRANCHES = f"""
effects:
  - {_writes("first", "first")}
  - type: dynamic
    name: both
    flow: tree
    effects:
      - type: dynamic
        name: a
        effects:
          - {_writes("draft", "draft")}
          - {_ASKS}
          - {_writes("publish", "publish")}
      - type: dynamic
        name: b
        effects:
          - {_writes("one", "one")}
          - {_writes("two", "two", then="; test -e fast || sleep 60")}
  - {_writes("last", "last")}
finally:
  - {_writes("cleanup", "cleanup")}
"""
_PASSES = f"""
effects:
  - {{type: tool, name: list, provider: cel, params: {{expr: "['a', 'b', 'c', 'd']"}}}}
  - type: loop
    name: pages
    each: {{in: prime.list.value, as: page}}
    body:
      - {_writes("draft", "draft-{{page}}")}
      - {_ASKS}
      - {_writes("publish", "publish-{{page}}")}
"""


class _Runs:
    """The runs of one document, each in a process of its own."""

    def __init__(self, folder: Path) -> None:
        self.work = folder / "work"
        self.questions = folder / "questions"
        self.work.mkdir()
        self._env = {
            **os.environ,
            "HOME": str(folder / "home"),
            "CIRCUITRY_QUESTIONS_DIR": str(self.questions),
        }
        self._env.pop("CIRCUITRY_RUN_ID", None)
        self._started: list[subprocess.Popen[str]] = []

    def start(self, *args: str, cwd: Path | None = None, **env: str) -> subprocess.Popen[str]:
        process = subprocess.Popen(
            [sys.executable, "-m", "circuitry.cli.app", "run", *args, "--skip-preflight"],
            stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
            text=True, cwd=cwd or self.work, env={**self._env, **env}, start_new_session=True,
        )  # fmt: skip
        self._started.append(process)
        return process

    def end(self, process: subprocess.Popen[str]) -> tuple[int, str]:
        _out, err = process.communicate(timeout=_DEADLINE_S)
        return process.returncode, err

    def log(self) -> list[str]:
        file = self.work / "log"
        return file.read_text().split() if file.exists() else []

    def folder(self) -> Path:
        [folder] = self.questions.iterdir()
        return folder

    def asked(self) -> Path:
        """The folder of the question that waits, once one does."""
        until = time.monotonic() + _DEADLINE_S
        while time.monotonic() < until:
            for question in self.questions.glob("*/[0-9]*/question.json"):
                if not (question.parent / "answer.json").exists():
                    return question.parent
            time.sleep(0.02)
        raise AssertionError(f"no question came; the steps that ran: {self.log()}")

    def answer(self, answer: Any = "go", at: str = "2099-01-01T00:00:00+00:00") -> None:
        question = self.asked()
        written = question / ("." + "0" * 16)
        written.write_text(json.dumps({"v": 1, "answer": answer, "from": "cof answer", "at": at}))
        written.rename(question / "answer.json")

    def wait_for(self, entry: str) -> None:
        until = time.monotonic() + _DEADLINE_S
        while entry not in self.log():
            assert time.monotonic() < until, f"'{entry}' never ran, only {self.log()}"
            time.sleep(0.02)

    def close(self) -> None:
        for process in self._started:
            if process.poll() is None:
                os.killpg(process.pid, signal.SIGKILL)
                process.communicate()


@pytest.fixture
def runs(tmp_path: Path) -> Iterator[_Runs]:
    found = _Runs(tmp_path)
    yield found
    found.close()



@pytest.mark.parametrize("ended_by", [signal.SIGKILL, signal.SIGTERM])
def test_what_two_branches_have_done_is_not_done_again(runs: _Runs, ended_by: signal.Signals, tmp_path: Path) -> None:
    (runs.work / "doc.yml").write_text(_BRANCHES)
    first = runs.start("doc.yml")
    question = runs.asked()
    runs.wait_for("two")
    os.kill(first.pid, ended_by)
    code, said = runs.end(first)

    assert code == (143 if ended_by == signal.SIGTERM else -signal.SIGKILL)
    if ended_by == signal.SIGTERM:
        run_id = question.parent.name[:8]
        assert "doc.yml is paused, not running: prime.both.a.go still waits" in said
        assert f"cof answer {run_id}" in said
    assert "cleanup" not in runs.log()
    assert stat.S_IMODE((runs.folder() / "state.json").stat().st_mode) == 0o600

    (runs.work / "fast").touch()
    runs.answer()
    out = tmp_path / "out.json"
    # From another folder: the run goes on in its own.
    code, said = runs.end(runs.start("--resume", runs.folder().name[:8], "--out", str(out), cwd=tmp_path))
    assert code == 0, said
    # Only `two` was cut off.
    assert sorted(runs.log()) == sorted(["first", "draft", "one", "two", "two", "publish", "last", "cleanup"])
    assert not list(runs.questions.iterdir())
    record = json.loads(out.read_text())["prime"]["both"]["a"]["go"]["meta"]["question"]
    assert record["from"] == "cof answer"
    assert record["answered_at"] == "2099-01-01T00:00:00+00:00"
    assert record["waited_ms"] > 1_000_000


def test_a_loop_goes_on_in_its_pass_however_often_it_is_killed(runs: _Runs) -> None:
    (runs.work / "doc.yml").write_text(_PASSES)
    run = runs.start("doc.yml")
    for page in "ab":
        runs.wait_for(f"draft-{page}")
        runs.answer()
    for page in "cd":
        runs.wait_for(f"draft-{page}")
        runs.asked()
        os.kill(run.pid, signal.SIGKILL)
        runs.end(run)
        runs.answer()
        run = runs.start("--resume", runs.folder().name)
    code, said = runs.end(run)
    assert code == 0, said
    assert runs.log() == [f"{step}-{page}" for page in "abcd" for step in ("draft", "publish")]


def test_only_one_run_goes_on(runs: _Runs) -> None:
    (runs.work / "doc.yml").write_text(_PASSES)
    first = runs.start("doc.yml")
    runs.asked()
    os.kill(first.pid, signal.SIGKILL)
    runs.end(first)
    paused = runs.folder().name
    runs.answer()
    both = [runs.start("--resume", paused) for _ in range(2)]
    runs.wait_for("draft-b")
    runs.asked()
    until = time.monotonic() + _DEADLINE_S
    while all(run.poll() is None for run in both):
        assert time.monotonic() < until, "both go on"
        time.sleep(0.02)
    assert runs.log() == ["draft-a", "publish-a", "draft-b"]


def test_a_document_that_has_changed_is_refused_and_nothing_is_lost(runs: _Runs) -> None:
    document = runs.work / "doc.yml"
    document.write_text(_PASSES)
    first = runs.start("doc.yml")
    runs.asked()
    os.kill(first.pid, signal.SIGKILL)
    runs.end(first)
    runs.answer()
    document.write_text(_PASSES + "\n# changed\n")
    process = runs.start("--resume", runs.folder().name)
    out, _err = process.communicate(timeout=_DEADLINE_S)
    assert process.returncode == 1
    assert "changed since the run being resumed" in " ".join(out.split())
    assert (runs.folder() / "1" / "answer.json").exists()


def test_the_run_of_a_step_ends_with_the_run_around_it(runs: _Runs) -> None:
    (runs.work / "doc.yml").write_text(_BRANCHES)
    run = runs.start("doc.yml", CIRCUITRY_RUN_ID="outer")
    folder = runs.asked().parent
    assert json.loads((folder / "run.json").read_text())["within"] == "outer"
    assert not (folder / "state.json").exists()
    os.kill(run.pid, signal.SIGTERM)
    code, _said = runs.end(run)
    assert code == 143
    assert "cleanup" in runs.log()
    assert not folder.exists()
