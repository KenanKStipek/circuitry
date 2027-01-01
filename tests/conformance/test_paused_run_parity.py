"""A run that dies while a question is open, and the one that goes on with it (#1052).

Each run is a program of its own. What one engine has left, the other goes on with. The
steps write what they do into a file, so a step that is done twice is in it twice.
"""

from __future__ import annotations

import contextlib
import json
import os
import shutil
import signal
import stat
import subprocess
import sys
import time
from collections.abc import Iterator
from pathlib import Path
from typing import Any
from unittest.mock import patch

import pytest

from circuitry.ask.folder import QuestionsOfRun, all_runs

from .on_terminal import OnTerminal
from .test_ask_parity import electricity_binary  # noqa: F401  (the fixture)

pytestmark = pytest.mark.skipif(os.name != "posix", reason="needs signals")

#: A busy computer can take a minute until a program has only started.
_DEADLINE_S = 180
#: Which one asks, and which one goes on.
_PAIRS = [("cof", "cof"), ("electricity", "electricity"), ("cof", "electricity"), ("electricity", "cof")]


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

    def __init__(self, folder: Path, electricity: Path) -> None:
        self._engines = {"cof": [sys.executable, "-m", "circuitry.cli.app"], "electricity": [str(electricity)]}
        self.work = folder / "work"
        self.questions = folder / "questions"
        self.work.mkdir()
        self._env = {
            **os.environ,
            "HOME": str(folder / "home"),
            "CIRCUITRY_QUESTIONS_DIR": str(self.questions),
        }
        for name in ("CIRCUITRY_RUN_ID", "CIRCUITRY_CONFIG", "XDG_STATE_HOME"):
            self._env.pop(name, None)
        # `cof answer` looks for it there.
        (folder / "bin").mkdir()
        (folder / "bin" / "electricity").symlink_to(electricity)
        self._env["PATH"] = f"{folder / 'bin'}{os.pathsep}{self._env['PATH']}"
        self._started: list[subprocess.Popen[str]] = []

    def answering(self, *args: str, cwd: Path) -> tuple[int, str]:
        """`cof answer`, and what comes of it."""
        done = subprocess.run(
            [*self._engines["cof"], "answer", *args], capture_output=True, text=True, check=False,
            stdin=subprocess.DEVNULL, cwd=cwd, env=self._env, timeout=_DEADLINE_S,
        )  # fmt: skip
        return done.returncode, " ".join((done.stderr + done.stdout).split())

    def on_a_terminal(self, *args: str, cwd: Path, **env: str) -> OnTerminal:
        env = {**self._env, "TERM": "xterm-256color", **env}
        return OnTerminal([*self._engines["cof"], *args], cwd=cwd, env=env, size=(80, 24))

    def start(self, engine: str, *args: str, cwd: Path | None = None, **env: str) -> subprocess.Popen[str]:
        process = subprocess.Popen(
            [*self._engines[engine], "run", *args],
            stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
            text=True, cwd=cwd or self.work, env={**self._env, **env}, start_new_session=True,
        )  # fmt: skip
        self._started.append(process)
        return process

    def end(self, process: subprocess.Popen[str]) -> tuple[int, str]:
        """Its exit code, and all that it said."""
        out, err = process.communicate(timeout=_DEADLINE_S)
        return process.returncode, " ".join((err + out).split())

    def dies(self, process: subprocess.Popen[str], of: signal.Signals = signal.SIGKILL) -> tuple[int, str]:
        os.kill(process.pid, of)
        return self.end(process)

    def log(self) -> list[str]:
        file = self.work / "log"
        return file.read_text().split() if file.exists() else []

    def folder(self) -> Path:
        [folder] = self.questions.iterdir()
        return folder

    def shown(self, name: str) -> list[Path]:
        """The files with this *name* of all questions that somebody can see."""
        while True:
            try:
                return list(self.questions.glob(f"*/[0-9]*/{name}"))
            except FileNotFoundError:
                continue  # A folder has gone just when it was read.

    def waiting(self) -> list[Path]:
        """The folders of the questions that wait for an answer, as `cof answer` finds them."""
        with patch.dict(os.environ, {"CIRCUITRY_QUESTIONS_DIR": str(self.questions)}):
            found = [it for run in all_runs() for it in run.questions if not it.is_answered]
        # The whole folder can go in between, when the run takes the answer.
        return [it.folder for it in found if (it.folder / "question.json").exists()]

    def asked(self) -> Path:
        """The folder of the question that waits, once one does."""
        until = time.monotonic() + _DEADLINE_S
        while time.monotonic() < until:
            if waiting := self.waiting():
                return waiting[0]
            time.sleep(0.02)
            last = self._started[-1]
            if last.poll() is not None and all(run.poll() is not None for run in self._started):
                raise AssertionError(f"the run ended, and asked nothing: {self.end(last)}")
        raise AssertionError(f"no question came; the steps that ran: {self.log()}")

    def answer(self, answer: Any = "go", at: str = "2099-01-01T00:00:00+00:00") -> None:
        until = time.monotonic() + _DEADLINE_S
        while True:
            question = self.asked()
            written = question / ("." + "0" * 16)
            try:
                written.write_text(json.dumps({"v": 1, "answer": answer, "from": "cof answer", "at": at}))
                written.rename(question / "answer.json")
                return
            except FileNotFoundError:
                # The run that goes on with this one has just taken the folder, under a name of its own.
                assert time.monotonic() < until, f"{question} was gone each time"

    def wait_for(self, entry: str) -> None:
        until = time.monotonic() + _DEADLINE_S
        while entry not in self.log():
            assert time.monotonic() < until, f"'{entry}' never ran, only {self.log()}"
            time.sleep(0.02)

    def close(self) -> None:
        for process in self._started:
            if process.poll() is None:
                # It can have gone just now. For such a one, macOS says that it isn't permitted.
                with contextlib.suppress(ProcessLookupError, PermissionError):
                    os.killpg(process.pid, signal.SIGKILL)
                process.communicate()


@pytest.fixture
def runs(tmp_path: Path, electricity_binary: Path) -> Iterator[_Runs]:  # noqa: F811
    found = _Runs(tmp_path, electricity_binary)
    yield found
    found.close()


@pytest.mark.parametrize("ended_by", [signal.SIGKILL, signal.SIGTERM])
@pytest.mark.parametrize(("first", "second"), _PAIRS)
def test_what_two_branches_have_done_is_not_done_again(
    runs: _Runs, ended_by: signal.Signals, first: str, second: str, tmp_path: Path
) -> None:
    (runs.work / "doc.yml").write_text(_BRANCHES)
    run = runs.start(first, "doc.yml")
    question = runs.asked()
    runs.wait_for("two")
    code, said = runs.dies(run, ended_by)

    assert code == (143 if ended_by == signal.SIGTERM else -signal.SIGKILL)
    if ended_by == signal.SIGTERM:
        assert "doc.yml is paused, not running: prime.both.a.go still waits for an answer." in said
        assert f"Answer it with: cof answer {question.parent.name[:8]}" in said
    assert "cleanup" not in runs.log()
    assert stat.S_IMODE((runs.folder() / "state.json").stat().st_mode) == 0o600

    (runs.work / "fast").touch()
    runs.answer()
    out = tmp_path / "out.json"
    # From another folder: the run goes on in its own.
    code, said = runs.end(runs.start(second, "--resume", runs.folder().name[:8], "--out", str(out), cwd=tmp_path))
    assert code == 0, said
    # Only `two` was cut off.
    assert sorted(runs.log()) == sorted(["first", "draft", "one", "two", "two", "publish", "last", "cleanup"])
    assert not list(runs.questions.iterdir())
    state = json.loads(out.read_text())
    assert state["runtime"]["last_run"]["continues"] == question.parent.name
    record = state["prime"]["both"]["a"]["go"]["meta"]["question"]
    assert record["from"] == "cof answer"
    assert record["answered_at"] == "2099-01-01T00:00:00+00:00"
    assert record["waited_ms"] > 1_000_000


@pytest.mark.parametrize(("first", "second"), _PAIRS)
def test_a_loop_goes_on_in_its_pass_however_often_it_is_killed(runs: _Runs, first: str, second: str) -> None:
    (runs.work / "doc.yml").write_text(_PASSES)
    run = runs.start(first, "doc.yml")
    for page in "ab":
        runs.wait_for(f"draft-{page}")
        runs.answer()
    for page, engine, ended_by in (("c", second, signal.SIGKILL), ("d", first, signal.SIGTERM)):
        runs.wait_for(f"draft-{page}")
        runs.asked()
        runs.dies(run, ended_by)
        runs.answer()
        run = runs.start(engine, "--resume", runs.folder().name)
    code, said = runs.end(run)
    assert code == 0, said
    assert runs.log() == [f"{step}-{page}" for page in "abcd" for step in ("draft", "publish")]


@pytest.mark.parametrize(("first", "second"), _PAIRS)
def test_a_run_says_which_one_it_goes_on_with(runs: _Runs, first: str, second: str) -> None:
    (runs.work / "doc.yml").write_text(f"effects:\n  - {_ASKS}\n  - {_fails_until('fixed', 'ok')}\n")
    saved = ("--out", "out.json")
    live = ("--live-state", "live.json")

    def asks_and_continues(earlier: str | None) -> str:
        """The id of the run that asks now, once its state says which one it goes on with."""
        until = time.monotonic() + _DEADLINE_S
        told: Any = None
        while time.monotonic() < until:
            asks = runs.asked().parent.name
            if asks != earlier and (runs.work / "live.json").exists():
                told = json.loads((runs.work / "live.json").read_text())["runtime"]["last_run"]
                if (told["run_id"], told.get("continues")) == (asks, earlier):
                    return asks
            time.sleep(0.02)
        raise AssertionError(f"no run said that it goes on with {earlier}, only {told}")

    run = runs.start(first, "doc.yml", *saved, *live)
    earlier = asks_and_continues(None)
    for engine in (second, first):
        runs.dies(run)
        run = runs.start(engine, "--resume", earlier, *saved, *live)
        # A run that went on twice names the one just before it.
        before, earlier = earlier, asks_and_continues(earlier)
    runs.answer()
    code, _said = runs.end(run)
    assert code == 1
    last_run = json.loads((runs.work / "out.json").read_text())["runtime"]["last_run"]
    assert (last_run["run_id"], last_run["continues"]) == (earlier, before)
    # What goes on with a file goes on with no run that waited.
    (runs.work / "fixed").touch()
    code, said = runs.end(runs.start(first, "doc.yml", "--state", "out.json", "--resume", "it", *saved))
    assert code == 0, said
    assert "continues" not in json.loads((runs.work / "out.json").read_text())["runtime"]["last_run"]


def _older_state(runs: _Runs, engine: str, document: str, *args: str, **answers: str) -> str:
    """The state that a finished run of *document* has left, for `--state`."""
    (runs.work / "doc.yml").write_text(document)
    (runs.work / "answers.json").write_text(json.dumps({f"prime.{path}": it for path, it in answers.items()}))
    code, said = runs.end(runs.start(engine, "doc.yml", *args, "--answers", "answers.json", "--out", "older.json"))
    assert code == 0, said
    (runs.work / "log").unlink(missing_ok=True)
    return "older.json"


@pytest.mark.parametrize(("first", "second"), _PAIRS)
def test_the_passes_of_an_older_run_do_not_count(runs: _Runs, first: str, second: str, tmp_path: Path) -> None:
    older = _older_state(runs, first, _PASSES, **{"pages.go": "stop"})
    run = runs.start(first, "doc.yml", "--state", older)
    runs.asked()
    runs.dies(run)
    runs.answer()
    out = tmp_path / "out.json"
    run = runs.start(second, "--resume", runs.folder().name, "--out", str(out))
    for page in "bcd":
        runs.wait_for(f"draft-{page}")
        runs.answer()
    code, said = runs.end(run)
    assert code == 0, said
    assert runs.log() == [f"{step}-{page}" for page in "abcd" for step in ("draft", "publish")]
    pages = json.loads(out.read_text())["prime"]["pages"]
    assert [pages[f"iter_{number}"]["go"]["value"] for number in range(4)] == ["go"] * 4


@pytest.mark.parametrize(("first", "second"), _PAIRS)
def test_the_steps_of_an_older_run_do_not_count_after_a_second_death(
    runs: _Runs, first: str, second: str, tmp_path: Path
) -> None:
    again = _ASKS.replace("name: go", "name: again")
    draft, publish = _writes("draft", "draft"), _writes("publish", "publish")
    older = _older_state(
        runs, first, f"effects:\n  - {_ASKS}\n  - {draft}\n  - {again}\n  - {publish}\n", go="stop", again="stop"
    )
    run = runs.start(first, "doc.yml", "--state", older)
    runs.asked()
    runs.dies(run)
    runs.answer()
    run = runs.start(second, "--resume", runs.folder().name)
    runs.wait_for("draft")
    runs.asked()
    runs.dies(run)
    runs.answer()
    out = tmp_path / "out.json"
    code, said = runs.end(runs.start(first, "--resume", runs.folder().name, "--out", str(out)))
    assert code == 0, said
    assert runs.log() == ["draft", "publish"]
    assert json.loads(out.read_text())["prime"]["again"]["value"] == "go"


def _has_died_with_the_answer(question: Path, question_id: str | None = None) -> None:
    """The run has died just when it had taken the answer to *question*."""
    if question_id is not None:
        data = json.loads((question / "question.json").read_text())
        (question / "question.json").write_text(json.dumps({**data, "id": question_id}))
    question.rename(question.with_name(f".{question.name}"))


@pytest.mark.parametrize(("first", "second"), _PAIRS)
def test_an_answer_counts_if_the_run_dies_before_the_end_of_the_step_is_saved(
    runs: _Runs, first: str, second: str
) -> None:
    (runs.work / "doc.yml").write_text(f"effects:\n  - {_ASKS}\n  - {_writes('publish', 'publish')}\n")
    run = runs.start(first, "doc.yml")
    question = runs.asked()
    runs.dies(run)
    runs.answer()
    _has_died_with_the_answer(question)
    code, said = runs.answering(cwd=runs.work)
    assert code == 0
    assert "paused, not running" in said and "asks at" not in said
    code, said = runs.end(runs.start(second, "--resume", runs.folder().name))
    assert code == 0, said
    assert "waits for an answer" not in said
    assert runs.log() == ["publish"]
    assert not list(runs.questions.iterdir())


@pytest.mark.parametrize(("first", "second"), _PAIRS)
def test_a_question_whose_step_has_ended_is_removed_and_not_asked(runs: _Runs, first: str, second: str) -> None:
    again, draft = _ASKS.replace("name: go", "name: again"), _writes("draft", "draft")
    (runs.work / "doc.yml").write_text(f"effects:\n  - {_ASKS}\n  - {draft}\n  - {again}\n")
    run = runs.start(first, "doc.yml")
    runs.asked()
    runs.dies(run)
    runs.answer()
    run = runs.start(first, "--resume", runs.folder().name)
    runs.wait_for("draft")
    question = runs.asked()
    runs.dies(run)
    # As if it had died before it could remove the first one.
    folder = runs.folder()
    ended = json.loads((folder / "state.json").read_text())["prime"]["go"]["meta"]["question"]["id"]
    answered = shutil.copytree(question, folder / "7")
    asked = json.loads((answered / "question.json").read_text())
    (answered / "question.json").write_text(json.dumps({**asked, "path": "prime.go"}))
    (answered / "answer.json").write_text(json.dumps({"v": 1, "answer": "go", "from": "osi", "at": "then"}))
    _has_died_with_the_answer(answered, ended)
    code, said = runs.answering("--json", cwd=runs.work)
    assert [each["path"] for each in json.loads(said)] == ["prime.again"], said

    run = runs.start(second, "--resume", folder.name)
    until = time.monotonic() + _DEADLINE_S
    while runs.asked().parent == folder:
        assert time.monotonic() < until, "nobody goes on with the run"
        time.sleep(0.02)
    until = time.monotonic() + _DEADLINE_S
    while {path.name for path in runs.folder().iterdir()} & {"7", ".7"}:
        assert time.monotonic() < until, "nobody removes the question that has its answer"
        time.sleep(0.02)
    runs.answer()
    code, said = runs.end(run)
    assert code == 0, said
    assert runs.log() == ["draft"]
    assert not list(runs.questions.iterdir())


#: What the question and the step after it are in.
_AROUND = {
    "the document": "effects:\n{2}",
    "a named if": "effects:\n  - type: if\n    name: all\n    if: {yes}\n    then:\n{6}",
    "an if without a name": "effects:\n  - type: if\n    if: {yes}\n    then:\n{6}",
    "a pass": "effects:\n  - type: loop\n    name: all\n    while: {yes}\n    max_iterations: 1\n    body:\n{6}",
    "a pass of a loop without a name": "effects:\n  - type: loop\n    while: {yes}\n    max_iterations: 1\n    body:\n{6}",
    "a pass beside others": "effects:\n  - type: loop\n    flow: tree\n    name: all\n    each: {in: input.one, as: it}\n    body:\n{6}",
    "a branch": "effects:\n  - type: dynamic\n    name: both\n    flow: tree\n    effects:\n      - type: dynamic\n        name: all\n        effects:\n{10}      - {other}\n",
    "a document that a branch uses": "effects:\n  - type: dynamic\n    name: both\n    flow: tree\n    effects:\n      - {type: use, name: all, path: child.yml}\n      - {other}\n",
    "a finally": "effects:\n  - {other}\nfinally:\n{2}",
}


@pytest.mark.parametrize("engine", ["cof", "electricity"])
@pytest.mark.parametrize("around", _AROUND)
def test_an_answered_question_has_gone_when_the_next_step_begins(runs: _Runs, engine: str, around: str) -> None:
    looks = _writes("looks", "looks", then='; ls -A "$CIRCUITRY_QUESTIONS_DIR"/*/ > seen')
    document = _AROUND[around]
    for by in (2, 6, 10):
        document = document.replace(f"{{{by}}}", _indented([_ASKS, looks], by))
    document = document.replace("{yes}", "{mode: cel, expr: 'true'}").replace("{other}", _writes("other", "other"))
    (runs.work / "doc.yml").write_text(document)
    (runs.work / "child.yml").write_text("effects:\n" + _indented([_ASKS, looks], 2))
    run = runs.start(engine, "doc.yml", "-e", 'one=["a"]')
    runs.answer()
    code, said = runs.end(run)
    assert code == 0, said
    # Nor is there a state: no question is open, and nobody goes on with this run.
    assert (runs.work / "seen").read_text().split() == ["lock", "run.json"]


#: Of all that the document has done, only the answer stays in the state.
_USES_FOR_ITS_ANSWER = "type: use, name: all, path: child.yml, outputs: {go: prime.go.value}"


@pytest.mark.parametrize("engine", ["cof", "electricity"])
def test_an_answered_question_has_gone_with_the_document_that_ended_with_it(runs: _Runs, engine: str) -> None:
    looks = _writes("looks", "looks", then='; ls -A "$CIRCUITRY_QUESTIONS_DIR"/*/ > seen')
    (runs.work / "doc.yml").write_text(f"effects:\n  - {{{_USES_FOR_ITS_ANSWER}}}\n  - {looks}\n")
    (runs.work / "child.yml").write_text(f"effects:\n  - {_ASKS}\n")
    run = runs.start(engine, "doc.yml")
    runs.answer()
    code, said = runs.end(run)
    assert code == 0, said
    assert (runs.work / "seen").read_text().split() == ["lock", "run.json"]


@pytest.mark.parametrize(("first", "second"), _PAIRS)
def test_an_answer_does_not_count_for_the_next_attempt(
    runs: _Runs, first: str, second: str, tmp_path: Path
) -> None:
    """A document that is used asks, its answer isn't the expected one, and the run dies in
    the second attempt, before it asks."""
    slow = _writes("draft", "draft", then="; test $(wc -l < log) -ne 2 || sleep 60")
    (runs.work / "child.yml").write_text(f"effects:\n  - {slow}\n  - {_ASKS}\n")
    (runs.work / "doc.yml").write_text(
        f"effects:\n  - {{{_USES_FOR_ITS_ANSWER}, retries: {{max_attempts: 2, backoff_ms: 0}}, "
        "expect: {mode: cel, expr: value.go == 'go'}}\n"
    )
    run = runs.start(first, "doc.yml")
    runs.asked()
    runs.dies(run)
    runs.answer("stop")
    run = runs.start(second, "--resume", runs.folder().name)
    until = time.monotonic() + _DEADLINE_S
    while runs.log() != ["draft", "draft"]:
        assert time.monotonic() < until and run.poll() is None, f"no second attempt, only {runs.log()}"
        time.sleep(0.02)
    runs.dies(run)
    out = tmp_path / "out.json"
    run = runs.start(first, "--resume", runs.folder().name, "--out", str(out))
    runs.answer()
    code, said = runs.end(run)
    assert code == 0, said
    assert json.loads(out.read_text())["prime"]["all"]["value"] == {"go": "go"}
    assert runs.log() == ["draft"] * 3
    assert not list(runs.questions.iterdir())


@pytest.mark.parametrize("engine", ["cof", "electricity"])
def test_whoever_sees_a_question_can_shut_the_computer_down(runs: _Runs, engine: str) -> None:
    (runs.work / "doc.yml").write_text(f"effects:\n  - {_ASKS}\n")
    for _ in range(5):
        run = runs.start(engine, "doc.yml")
        until = time.monotonic() + _DEADLINE_S
        while not (seen := runs.shown("question.json")):
            assert time.monotonic() < until, "no question came"
        code, said = runs.dies(run, signal.SIGTERM)
        assert code == 143
        assert "doc.yml is paused, not running: prime.go still waits for an answer." in said
        assert seen[0].exists() and (seen[0].parent.parent / "state.json").exists()
        shutil.rmtree(seen[0].parent.parent)


def _fails_until(file: str, name: str) -> str:
    return _writes(name, name, then=f"; test -e {file}")


def _indented(steps: list[str], by: int) -> str:
    return "".join(f"{' ' * by}- {step}\n" for step in steps)


_AGAIN = _ASKS.replace("name: go", "name: again")
_STEPS = [_fails_until("fixed", "ok"), _ASKS, _writes("draft", "draft"), _AGAIN, _writes("publish", "publish")]
#: Where the five steps are in the document, and in the state.
_PLACES = {
    "in the document": ("effects:\n" + _indented(_STEPS, 2), ""),
    "in an if": (
        "effects:\n  - type: if\n    name: all\n    if: {mode: cel, expr: 'true'}\n    then:\n" + _indented(_STEPS, 6),
        "all",
    ),
    "in an if without a name": (
        "effects:\n  - type: if\n    if: {mode: cel, expr: 'true'}\n    then:\n" + _indented(_STEPS, 6),
        "",
    ),
    "in a pass": (
        "effects:\n  - type: loop\n    name: all\n    while: {mode: cel, expr: 'true'}\n    max_iterations: 1\n    body:\n" + _indented(_STEPS, 6),
        "all.iter_0",
    ),
    "in a group after the step that failed": (
        f"effects:\n  - {_STEPS[0]}\n  - type: dynamic\n    name: all\n    effects:\n" + _indented(_STEPS[1:], 6),
        "all",
    ),
    "in a document that is used": (
        "runtime: {state: {record_children: true}}\neffects:\n  - {type: use, name: all, path: child.yml}\n",
        "all",
    ),
}


def _failed_state(runs: _Runs, engine: str, older: str, *args: str) -> str:
    """The state of a run that began with the one in *older*, and has failed."""
    given = ("--state", older, "--answers", "answers.json", "--out", "failed.json")
    code, said = runs.end(runs.start(engine, "doc.yml", *given, *args))
    assert code == 1, said
    (runs.work / "log").unlink()
    return "failed.json"


@pytest.mark.parametrize("engine", ["cof", "electricity"])
@pytest.mark.parametrize("place", _PLACES)
def test_after_a_resume_the_steps_of_an_older_run_do_not_count_either(
    runs: _Runs, engine: str, place: str, tmp_path: Path
) -> None:
    document, group = _PLACES[place]
    (runs.work / "child.yml").write_text("effects:\n" + _indented(_STEPS, 2))
    (runs.work / "fixed").touch()
    in_answers = f"{group.removesuffix('.iter_0')}." if group else ""
    older = _older_state(runs, engine, document, **{f"{in_answers}go": "stop", f"{in_answers}again": "stop"})
    (runs.work / "fixed").unlink()
    failed = _failed_state(runs, engine, older)
    (runs.work / "fixed").touch()

    run = runs.start(engine, "doc.yml", "--state", failed, "--resume", "it")
    runs.asked()
    runs.dies(run)
    runs.answer()
    run = runs.start(engine, "--resume", runs.folder().name)
    runs.wait_for("draft")
    runs.asked()
    runs.dies(run)
    runs.answer()
    out = tmp_path / "out.json"
    code, said = runs.end(runs.start(engine, "--resume", runs.folder().name, "--out", str(out)))
    assert code == 0, said
    assert runs.log() == ["ok", "draft", "publish"]
    steps = json.loads(out.read_text())["prime"]
    for name in filter(None, group.split(".")):
        steps = steps[name]
    assert (steps["go"]["value"], steps["again"]["value"]) == ("go", "go")


#: It ends once the test has seen the question, so it is saved while that is open, before the
#: next one begins.
_ONE = _writes("one", "one", then="; while test ! -e asked; do sleep 0.02; done")
_TWO = _writes("two", "two", then="; test -e fast || sleep 60")


def _beside_a_question(runs: _Runs, *steps: str) -> None:
    """A document with two parallel branches: one asks, and the other has *steps*."""
    asks = f"{{type: dynamic, name: a, effects: [{_fails_until('fixed', 'ok')}, {_ASKS}]}}"
    does = f"{{type: dynamic, name: b, effects: [{', '.join(steps)}]}}"
    (runs.work / "doc.yml").write_text(
        f"effects:\n  - {{type: dynamic, name: both, flow: tree, effects: [{asks}, {does}]}}\n"
    )


def _dies_in_two(runs: _Runs, engine: str, *args: str) -> list[str]:
    """The run dies in `two` while the question is open. All that ran, once it has gone on."""
    run = runs.start(engine, "doc.yml", *args)
    runs.asked()
    (runs.work / "asked").touch()
    runs.wait_for("two")
    runs.dies(run)
    (runs.work / "fast").touch()
    runs.answer()
    code, said = runs.end(runs.start(engine, "--resume", runs.folder().name))
    assert code == 0, said
    return sorted(runs.log())


@pytest.mark.parametrize("engine", ["cof", "electricity"])
def test_after_a_resume_a_branch_does_again_what_comes_after_the_step_that_ran(runs: _Runs, engine: str) -> None:
    one = _writes("one", "one", then="; while test ! -e asked; do sleep 0.02; done; test -e fixed")
    _beside_a_question(runs, f"{one[:-1]}, on_error: continue}}", _TWO, _fails_until("fixed", "three"))
    for file in ("fast", "asked"):
        (runs.work / file).touch()
    code, said = runs.end(runs.start(engine, "doc.yml", "--out", "failed.json"))
    assert (code, sorted(runs.log())) == (1, ["ok", "one", "three", "two"]), said
    (runs.work / "fixed").touch()
    for file in ("fast", "asked", "log"):
        (runs.work / file).unlink()

    ran = _dies_in_two(runs, engine, "--state", "failed.json", "--resume", "it")
    assert ran == ["ok", "one", "three", "two", "two"]


@pytest.mark.parametrize("engine", ["cof", "electricity"])
def test_after_a_resume_the_later_passes_of_an_older_run_do_not_count(runs: _Runs, engine: str) -> None:
    check = _writes("check", "check-{{iter.index}}", then="; test {{iter.index}} != 1 -o -e fixed")
    steps = [check, _writes("draft", "draft-{{iter.index}}"), _ASKS, _writes("publish", "publish-{{iter.index}}")]
    document = (
        "effects:\n  - type: loop\n    name: pages\n    while: {mode: cel, expr: 'true'}\n"
        "    max_iterations: 3\n    body:\n" + _indented(steps, 6)
    )
    (runs.work / "fixed").touch()
    older = _older_state(runs, engine, document, **{"pages.go": "stop"})
    (runs.work / "fixed").unlink()
    failed = _failed_state(runs, engine, older)
    (runs.work / "fixed").touch()

    run = runs.start(engine, "doc.yml", "--state", failed, "--resume", "it")
    runs.asked()
    runs.dies(run)
    runs.answer()
    run = runs.start(engine, "--resume", runs.folder().name)
    runs.wait_for("draft-2")
    runs.asked()
    runs.dies(run)
    runs.answer()
    code, said = runs.end(runs.start(engine, "--resume", runs.folder().name))
    assert code == 0, said
    assert runs.log() == [f"{step}-{page}" for page in (1, 2) for step in ("check", "draft", "publish")]


@pytest.mark.parametrize("engine", ["cof", "electricity"])
@pytest.mark.parametrize("name", ["name: all, ", ""], ids=["named", "unnamed"])
def test_after_a_resume_the_other_branch_of_an_if_does_not_count(runs: _Runs, engine: str, name: str) -> None:
    steps = [_ONE, _TWO, _fails_until("fixed", "three")]
    _beside_a_question(
        runs,
        f"{{type: if, {name}if: {{mode: cel, expr: state.input.side == 'then'}}, "
        f"then: [{_writes('fails', 'fails', then='; exit 1')}], else: [{', '.join(steps)}]}}",
    )
    for file in ("fast", "asked"):
        (runs.work / file).touch()
    state: tuple[str, ...] = ()
    for side, ran in (("else", ["ok", "one", "three", "two"]), ("then", ["fails", "ok"])):
        given = ("-e", f"side={side}", "--out", "failed.json")
        code, said = runs.end(runs.start(engine, "doc.yml", *given, *state))
        assert (code, sorted(runs.log())) == (1, ran), said
        (runs.work / "log").unlink()
        state = ("--state", "failed.json", "--resume", "it")
    (runs.work / "fixed").touch()
    for file in ("fast", "asked"):
        (runs.work / file).unlink()

    assert _dies_in_two(runs, engine, *state, "-e", "side=else") == ["ok", "one", "three", "two", "two"]


@pytest.mark.parametrize("engine", ["cof", "electricity"])
def test_the_steps_of_an_earlier_group_with_the_same_name_do_not_count(runs: _Runs, engine: str) -> None:
    (runs.work / "fixed").touch()
    before = [_writes(name, f"{name}-before") for name in ("one", "two")]
    _beside_a_question(
        runs,
        f"{{type: dynamic, name: all, effects: [{', '.join(before)}]}}",
        f"{{type: if, if: {{mode: cel, expr: 'true'}}, then: [{{type: dynamic, name: all, effects: [{_ONE}, {_TWO}]}}]}}",
    )
    assert _dies_in_two(runs, engine) == ["ok", "one", "one-before", "two", "two", "two-before"]


@pytest.mark.parametrize(("first", "second"), _PAIRS)
def test_a_branch_that_had_not_begun_runs_and_still_reads_the_older_values(
    runs: _Runs, first: str, second: str, tmp_path: Path
) -> None:
    note = "{type: yield, name: note, template: '{{prime.note.value}}x'}"
    older = _older_state(
        runs,
        first,
        f"""
effects:
  - type: dynamic
    name: both
    flow: tree
    max_concurrency: 1
    effects:
      - {_ASKS}
      - type: dynamic
        name: b
        effects:
          - {_writes("one", "one")}
          - {_writes("two", "two")}
      - type: loop
        name: more
        while: {{mode: cel, expr: state.iter.count < int(state.input.passes)}}
        max_iterations: 5
        body:
          - {_writes("three", "three")}
  - {note}
""",
        "-e",
        "passes=2",
        **{"both.go": "stop"},
    )
    run = runs.start(first, "doc.yml", "--state", older, "-e", "passes=0")
    runs.asked()
    runs.dies(run)
    assert runs.log() == []
    runs.answer()
    out = tmp_path / "out.json"
    code, said = runs.end(runs.start(second, "--resume", runs.folder().name, "--out", str(out)))
    assert code == 0, said
    assert runs.log() == ["one", "two"]
    assert json.loads(out.read_text())["prime"]["note"]["value"] == "xx"


@pytest.mark.parametrize("resumes", [False, True], ids=["state", "resume"])
@pytest.mark.parametrize(("first", "second"), _PAIRS)
def test_a_while_is_asked_before_a_pass_that_only_an_older_run_had(
    runs: _Runs, first: str, second: str, resumes: bool, tmp_path: Path
) -> None:
    document = f"""
effects:
  - {_fails_until("fixed", "ok")}
  - type: loop
    name: pages
    while: {{mode: cel, expr: state.iter.count < int(state.input.passes)}}
    max_iterations: 5
    body:
      - {_ASKS}
"""
    (runs.work / "fixed").touch()
    older = _older_state(runs, first, document, "-e", "passes=3", **{"pages.go": "stop"})
    if resumes:
        (runs.work / "fixed").unlink()
        older = _failed_state(runs, first, older, "-e", "passes=3")
        (runs.work / "fixed").touch()
    goes_on = ("--resume", "it") if resumes else ()
    run = runs.start(first, "doc.yml", "--state", older, "-e", "passes=1", *goes_on)
    runs.asked()
    runs.dies(run)
    # As if it had died right after the first pass.
    state = runs.folder() / "state.json"
    saved = json.loads(state.read_text())
    pages = saved["prime"]["pages"]
    assert "completed_passes" not in pages["meta"]
    pages["meta"]["completed_passes"] = [0]
    pages["iter_0"]["go"]["meta"]["completed_at"] = "2099-01-01T00:00:00+00:00"
    state.write_text(json.dumps(saved))
    out = tmp_path / "out.json"
    code, said = runs.end(runs.start(second, "--resume", runs.folder().name, "--out", str(out)))
    assert code == 0, said
    pages = json.loads(out.read_text())["prime"]["pages"]
    assert pages["value"]["iterations"] == 1
    assert [name for name in pages if name.startswith("iter_")] == ["iter_0"]


@pytest.mark.parametrize("engine", ["cof", "electricity"])
def test_a_run_that_goes_on_can_die_between_two_questions(runs: _Runs, engine: str) -> None:
    slow = _writes("slow", "slow", then="; test -e fast || sleep 60")
    (runs.work / "doc.yml").write_text(f"effects:\n  - {_ASKS}\n  - {_writes('publish', 'publish')}\n  - {slow}\n")
    run = runs.start(engine, "doc.yml")
    runs.asked()
    runs.dies(run)
    runs.answer()
    again = runs.start(engine, "--resume", runs.folder().name)
    runs.wait_for("slow")
    runs.dies(again)
    (runs.work / "fast").touch()
    code, said = runs.end(runs.start(engine, "--resume", runs.folder().name))
    assert code == 0, said
    assert runs.log() == ["publish", "slow", "slow"]


@pytest.mark.parametrize("engine", ["cof", "electricity"])
def test_a_run_without_an_open_question_is_stopped_by_a_shutdown(runs: _Runs, engine: str) -> None:
    (runs.work / "doc.yml").write_text(_BRANCHES.replace("sleep 60", "sleep 30").replace(_ASKS, _writes("go", "go")))
    run = runs.start(engine, "doc.yml")
    runs.wait_for("two")
    code, _said = runs.dies(run, signal.SIGTERM)
    assert code == 143
    assert runs.log()[-1] == "cleanup"


@pytest.mark.parametrize("engine", ["cof", "electricity"])
def test_an_interrupt_ends_a_run_that_waits(runs: _Runs, engine: str) -> None:
    (runs.work / "doc.yml").write_text(_BRANCHES)
    run = runs.start(engine, "doc.yml")
    runs.asked()
    runs.wait_for("two")
    code, _said = runs.dies(run, signal.SIGINT)
    assert code == 130
    assert runs.log()[-1] == "cleanup"
    assert not list(runs.questions.iterdir())


@pytest.mark.parametrize("engine", ["cof", "electricity"])
def test_a_run_goes_on_although_somebody_lists_the_runs_just_then(runs: _Runs, engine: str) -> None:
    fcntl = pytest.importorskip("fcntl")
    (runs.work / "doc.yml").write_text(f"effects:\n  - {_ASKS}\n  - {_writes('draft', 'draft')}\n")
    run = runs.start(engine, "doc.yml")
    runs.asked()
    runs.dies(run)
    runs.answer()
    # What osi, the Studio and `cof answer` do to see whether the run is there, only longer.
    looks = os.open(runs.folder() / "lock", os.O_RDWR)
    fcntl.flock(looks, fcntl.LOCK_SH)
    run = runs.start(engine, "--resume", runs.folder().name)
    # `cof` takes that long to get there. electricity has tried in vain by then, and waits a second.
    time.sleep(0.6 if engine == "cof" else 0.3)
    os.close(looks)
    code, said = runs.end(run)
    assert code == 0, said
    assert runs.log() == ["draft"]


@pytest.mark.parametrize("engine", ["cof", "electricity"])
def test_only_one_run_goes_on(runs: _Runs, engine: str) -> None:
    (runs.work / "doc.yml").write_text(_PASSES)
    run = runs.start(engine, "doc.yml")
    runs.asked()
    runs.dies(run)
    paused = runs.folder().name
    runs.answer()
    both = [runs.start(engine, "--resume", paused) for _ in range(2)]
    runs.wait_for("draft-b")
    runs.asked()
    until = time.monotonic() + _DEADLINE_S
    while all(run.poll() is None for run in both):
        assert time.monotonic() < until, "both go on"
        time.sleep(0.02)
    [late] = [run for run in both if run.poll() is not None]
    code, said = runs.end(late)
    assert code == 1
    assert "goes on with this run already" in said or "No run waits for an answer with the id" in said
    assert runs.log() == ["draft-a", "publish-a", "draft-b"]


@pytest.mark.parametrize("engine", ["cof", "electricity"])
def test_a_document_that_has_changed_is_refused_and_nothing_is_lost(runs: _Runs, engine: str) -> None:
    document = runs.work / "doc.yml"
    document.write_text(_PASSES)
    run = runs.start(engine, "doc.yml")
    runs.asked()
    runs.dies(run)
    runs.answer()
    document.write_text(_PASSES + "\n# changed\n")
    code, said = runs.end(runs.start(engine, "--resume", runs.folder().name))
    assert code == 1
    assert "changed since the run being resumed" in said
    assert (runs.folder() / "1" / "answer.json").exists()
    code, said = runs.end(runs.start(engine, "--resume", runs.folder().name, "-e", "a=b"))
    assert code == 1
    assert "can't be combined with -e here" in said.replace("--env", "-e")


@pytest.mark.parametrize("engine", ["cof", "electricity"])
def test_the_run_of_a_step_ends_with_the_run_around_it(runs: _Runs, engine: str) -> None:
    (runs.work / "doc.yml").write_text(_BRANCHES)
    run = runs.start(engine, "doc.yml", CIRCUITRY_RUN_ID="outer")
    folder = runs.asked().parent
    assert json.loads((folder / "run.json").read_text())["within"] == "outer"
    assert not (folder / "state.json").exists()
    code, _said = runs.dies(run, signal.SIGTERM)
    assert code == 143
    assert "cleanup" in runs.log()
    assert not folder.exists()


@pytest.mark.parametrize("engine", ["cof", "electricity"])
def test_a_state_that_cannot_be_saved_is_one_warning(runs: _Runs, engine: str) -> None:
    (runs.work / "doc.yml").write_text(_PASSES)
    run = runs.start(engine, "doc.yml")
    folder = runs.asked().parent
    # Nothing can be put in the place of a folder. The run can just be saving it once more.
    until = time.monotonic() + _DEADLINE_S
    while not (folder / "state.json").is_dir():
        assert time.monotonic() < until, "the state was always there again"
        (folder / "state.json").unlink(missing_ok=True)
        with contextlib.suppress(FileExistsError):
            (folder / "state.json").mkdir()
    for page in "abcd":
        runs.wait_for(f"draft-{page}")
        runs.answer()
        runs.wait_for(f"publish-{page}")
    code, said = runs.end(run)
    assert code == 0, said
    assert said.count("won't outlive a restart of the computer") >= 1
    assert said.count("The state of this run can't be saved") <= 2  # On stderr, and in the JSON on stdout.
    assert len(runs.log()) == 8


@pytest.mark.parametrize(("first", "second"), _PAIRS)
def test_an_answer_to_a_form_that_has_changed_is_only_filled_in(runs: _Runs, first: str, second: str) -> None:
    (runs.work / "doc.yml").write_text(f"effects:\n  - {_ASKS}\n")
    run = runs.start(first, "doc.yml")
    runs.asked()
    runs.dies(run)
    runs.answer("go")
    (runs.work / "doc.yml").write_text(f"effects:\n  - {_ASKS.replace('stop', 'wait')}\n")
    run = runs.start(second, "--resume", runs.folder().name, "--force")
    # Nobody sees the old question without its answer.
    question = json.loads((runs.asked() / "question.json").read_text())
    assert question["filled_in"] == "go"
    assert [each["value"] for each in question["form"]["fields"][0]["options"]] == ["go", "wait"]
    runs.answer("wait")
    code, said = runs.end(run)
    assert code == 0, said


@pytest.mark.parametrize("engine", ["cof", "electricity"])
def test_a_countdown_stands_while_no_run_is_there(runs: _Runs, engine: str, tmp_path: Path) -> None:
    ask = _ASKS.replace("options: [go, stop]", "options: [go, stop], default: stop, countdown: 1h")
    (runs.work / "doc.yml").write_text(f"effects:\n  - {ask}\n")
    run = runs.start(engine, "doc.yml")
    clock = runs.asked() / "clock.json"
    runs.dies(run)
    # It was like this a day ago.
    clock.write_text(json.dumps({"remaining_ms": 2000, "at": "2020-01-01T00:00:00+00:00", "stands": False}))
    asked_at = json.loads((clock.parent / "question.json").read_text())["asked_at"]
    out = tmp_path / "out.json"
    began = time.monotonic()
    code, said = runs.end(runs.start(engine, "--resume", runs.folder().name, "--out", str(out)))
    assert code == 0, said
    assert time.monotonic() - began > 1.5
    node = json.loads(out.read_text())["prime"]["go"]
    assert node["value"] == "stop"
    assert node["meta"]["question"]["from"] == "countdown"
    assert node["meta"]["question"]["asked_at"] == asked_at


@pytest.mark.parametrize(("first", "second"), _PAIRS)
def test_a_list_of_answers_goes_on_where_it_was(runs: _Runs, first: str, second: str) -> None:
    named = _ASKS.replace("name: go", "name: tone")
    (runs.work / "doc.yml").write_text(
        _PASSES.replace(f"- {_ASKS}\n", f"- {named}\n      - {_ASKS}\n", 1)
        .replace("publish-{{page}}", "publish-{{page}}-{{prime.tone.value}}")
    )
    (runs.work / "answers.yml").write_text("prime.pages.tone: [go, stop, stop, go]\n")
    run = runs.start(first, "doc.yml", "--answers", "answers.yml")
    runs.answer()
    runs.wait_for("draft-b")
    runs.asked()
    runs.dies(run)
    runs.answer()
    run = runs.start(second, "--resume", runs.folder().name)
    for page in "cd":
        runs.wait_for(f"draft-{page}")
        runs.answer()
    code, said = runs.end(run)
    assert code == 0, said
    assert [each for each in runs.log() if each.startswith("publish")] == [
        "publish-a-go", "publish-b-stop", "publish-c-stop", "publish-d-go",
    ]  # fmt: skip


@pytest.mark.parametrize(("first", "second"), _PAIRS)
def test_an_answer_of_a_list_that_was_refused_is_used_up(runs: _Runs, first: str, second: str) -> None:
    picks = _ASKS.replace("name: go", "name: tone").replace("provider: ask", "provider: ask, on_error: skip")
    (runs.work / "doc.yml").write_text(
        _PASSES.replace(f"- {_ASKS}\n", f"- {picks}\n      - {_ASKS}\n", 1)
        .replace("publish-{{page}}", "publish-{{page}}-{{prime.tone.value}}")
    )
    (runs.work / "answers.yml").write_text("prime.pages.tone: [pink, stop, go, stop]\n")
    run = runs.start(first, "doc.yml", "--answers", "answers.yml")
    runs.asked()
    runs.dies(run)
    state = json.loads((runs.folder() / "state.json").read_text())
    assert state["prime"]["pages"]["iter_0"]["tone"]["meta"]["question"] == {"from": "answers"}
    runs.answer()
    run = runs.start(second, "--resume", runs.folder().name, "--events", "events.jsonl")
    for page in "bcd":
        runs.wait_for(f"draft-{page}")
        runs.answer()
    code, said = runs.end(run)
    assert code == 0, said
    assert [each for each in runs.log() if each.startswith("publish")] == [
        "publish-a-", "publish-b-stop", "publish-c-go", "publish-d-stop",
    ]  # fmt: skip


@pytest.mark.parametrize("engine", ["cof", "electricity"])
def test_a_step_whose_answer_was_refused_has_no_answer_in_the_events(runs: _Runs, engine: str) -> None:
    picks = _ASKS.replace("provider: ask", "provider: ask, on_error: skip")
    (runs.work / "doc.yml").write_text(f"effects:\n  - {picks}\n")
    (runs.work / "answers.yml").write_text("prime.go: pink\n")
    code, said = runs.end(runs.start(engine, "doc.yml", "--answers", "answers.yml", "--events", "events.jsonl"))
    assert code == 0, said
    lines = [json.loads(line) for line in (runs.work / "events.jsonl").read_text().splitlines()]
    assert [(line["ev"], line.get("ok")) for line in lines if line.get("path") == "prime.go"] == [
        ("start", None), ("end", False),
    ]  # fmt: skip


_PAYS = f"""
runtime: {{secrets: {{token: {{env: PAY_TOKEN}}, other: {{env: OTHER_TOKEN}}, unused: {{env: UNUSED_TOKEN}}}}}}
effects:
  - {_ASKS}
  - type: tool
    name: pay
    provider: http
    on_error: skip
    params: {{url: "http://127.0.0.1:9/", headers: {{A: {{secret: token}}, B: {{secret: other}}}}}}
  - {_writes("paid", "paid")}
"""


@pytest.mark.parametrize(("first", "second"), _PAIRS)
def test_a_secret_that_is_not_set_any_more_is_named_before_the_first_step(
    runs: _Runs, first: str, second: str
) -> None:
    (runs.work / "doc.yml").write_text(_PAYS)
    # The other one was never set, so it stops nobody.
    run = runs.start(first, "doc.yml", PAY_TOKEN="abc-123", UNUSED_TOKEN="def-456")
    runs.asked()
    runs.dies(run)
    about = (runs.folder() / "run.json").read_text()
    assert json.loads(about)["variables"] == ["PAY_TOKEN"]
    assert "abc-123" not in about
    runs.answer()
    lacks = "It needs the environment variable PAY_TOKEN, which isn't set here."
    _code, said = runs.answering("--json", cwd=runs.work)
    assert lacks in said
    code, said = runs.end(runs.start(second, "--resume", runs.folder().name))
    assert code == 1
    assert lacks in said
    assert (runs.folder() / "1" / "answer.json").exists()
    assert runs.log() == []
    code, said = runs.end(runs.start(second, "--resume", runs.folder().name, PAY_TOKEN="abc-123"))
    assert code == 0, said
    assert runs.log() == ["paid"]


@pytest.mark.parametrize("engine", ["cof", "electricity"])
def test_a_run_notes_the_names_of_the_variables_that_it_can_not_do_without(runs: _Runs, engine: str) -> None:
    """Those of a used document and of a tool, too. An adapter that the run can do without isn't one."""
    secrets = ", ".join(f"{name}: {{env: {name.upper()}}}" for name in ("web", "tool", "unused"))
    runtime = f"runtime: {{secrets: {{{secrets}}}, plugins: {{shell: {{env: {{T: {{secret: tool}}}}}}}}}}\n"
    (runs.work / "doc.yml").write_text(f"""{runtime}adapter: groq
model: m
effects:
  - {_ASKS}
  - {{type: prompt, name: a, template: Hi}}
  - {{type: prompt, name: b, provider: mistral, template: Hi, on_error: skip}}
  - {{type: use, name: c, path: part.yml}}
""")
    (runs.work / "part.yml").write_text(f"""{runtime}effects:
  - {_writes("log", "part")}
  - {{type: tool, name: get, provider: http, params: {{url: "http://127.0.0.1:9/", headers: {{A: {{secret: web}}}}}}}}
""")
    keys = dict.fromkeys(("WEB", "TOOL", "UNUSED", "GROQ_API_KEY", "MISTRAL_API_KEY", "XAI_API_KEY"), "abc-123")
    run = runs.start(engine, "doc.yml", **keys)
    runs.asked()
    about = json.loads((runs.folder() / "run.json").read_text())
    assert about["variables"] == ["GROQ_API_KEY", "TOOL", "WEB"]
    runs.dies(run)


def _uses_a_library(runs: _Runs, *, is_named_by_a_template: bool = False) -> Path:
    """`doc.yml` uses an entry that asks and writes. The file of that entry."""
    library = runs.work / "library"
    library.mkdir()
    entry = library / "helper.yml"
    entry.write_text(f"effects:\n  - {_ASKS}\n  - {_writes('sent', 'sent')}\n")
    sources = [{"type": "folder", "name": "own", "path": str(library)}]
    (runs.work / "config.json").write_text(json.dumps({"runtime": {"library": {"sources": sources}}}))
    (runs.work / "doc.yml").write_text(f"""
effects:
  - {_writes("first", "first")}
  - {{type: yield, name: entry, template: helper}}
  - type: use
    name: part
    allow_tools: [ask, shell]
    inline: "effects: [{{type: use, name: in, ref: '{{{{prime.entry.value}}}}', allow_tools: [ask, shell]}}]"
""" if is_named_by_a_template else f"effects:\n  - {_writes('first', 'first')}\n  - {{type: use, name: part, ref: helper}}\n")
    return entry


_GIVES = ("doc.yml", "--config", "config.json", "--allow-capabilities", "ask,shell")


@pytest.mark.parametrize("is_named_by_a_template", [False, True])
@pytest.mark.parametrize(("first", "second"), _PAIRS)
def test_what_a_run_was_allowed_counts_when_it_goes_on(
    runs: _Runs, first: str, second: str, is_named_by_a_template: bool
) -> None:
    _uses_a_library(runs, is_named_by_a_template=is_named_by_a_template)
    run = runs.start(first, *_GIVES)
    # It can die more than once.
    for engine in (second, first):
        runs.asked()
        runs.dies(run)
        run = runs.start(engine, "--resume", runs.folder().name)
    runs.asked()
    runs.answer()
    code, said = runs.end(run)
    assert code == 0, said
    assert runs.log() == ["first", "sent"]


@pytest.mark.parametrize("is_named_by_a_template", [False, True])
@pytest.mark.parametrize(("first", "second"), _PAIRS)
def test_a_library_document_that_has_changed_needs_consent_again(
    runs: _Runs, first: str, second: str, is_named_by_a_template: bool
) -> None:
    entry = _uses_a_library(runs, is_named_by_a_template=is_named_by_a_template)
    run = runs.start(first, *_GIVES)
    runs.asked()
    runs.dies(run)
    entry.write_text(entry.read_text() + "# Another one.\n")
    run_id = runs.folder().name
    code, said = runs.end(runs.start(second, "--resume", run_id))
    assert code == 1
    allow = f"--resume {run_id[:8]} --allow-capabilities ask,shell"
    assert f"helper.yml' needs capabilities nobody has consented to: ask, shell. Run `cof trust {entry}`" in said
    assert f"or go on with `{second} run {allow}`." in said
    assert runs.folder().name == run_id
    run = runs.start(second, *allow.split())
    until = time.monotonic() + _DEADLINE_S
    while [it.name for it in runs.questions.iterdir()] == [run_id] or not runs.waiting():
        assert time.monotonic() < until and run.poll() is None, "it never asked again"
        time.sleep(0.02)
    runs.answer()
    code, said = runs.end(run)
    assert code == 0, said
    assert runs.log() == ["first", "sent"]


@pytest.mark.parametrize("engine", ["cof", "electricity"])
def test_the_list_says_which_document_begins_again(runs: _Runs, engine: str, tmp_path: Path) -> None:
    (runs.work / "doc.yml").write_text(
        "effects:\n"
        "  - {type: use, name: done, path: done.yml}\n"
        "  - {type: use, name: part, path: part.yml}\n"
        "  - {type: use, name: later, path: later.yml}\n"
    )
    for name in ("done", "later"):
        (runs.work / f"{name}.yml").write_text(f"effects:\n  - {_writes(name, name)}\n")
    (runs.work / "part.yml").write_text("effects:\n  - {type: use, name: in, path: asks.yml}\n")
    (runs.work / "asks.yml").write_text(f"effects:\n  - {_ASKS}\n")
    run = runs.start(engine, "doc.yml")
    runs.asked()
    runs.dies(run)
    # The state has the names as the run found them, from its own folder. Here they are others.
    for name in ("part", "asks"):
        (tmp_path / f"{name}.yml").write_text("effects: []\n")
    _code, said = runs.answering("--json", cwd=tmp_path)
    assert "begins_again" not in said
    for name in ("done", "later", "asks"):
        file = runs.work / f"{name}.yml"
        file.write_text(file.read_text() + "# Another one.\n")
    changed = runs.work.resolve() / "asks.yml"
    again = f"{changed} has changed since. It begins again, and asks its questions again."
    for folder in (tmp_path, runs.work):
        [asked] = json.loads(runs.answering("--json", cwd=folder)[1])
        assert asked["begins_again"] == [again]
        assert "cannot_go_on" not in asked
        assert again in runs.answering(cwd=folder)[1]
    assert again in runs.answering(runs.folder().name, "go", "--no-start", cwd=tmp_path)[1]


@pytest.mark.parametrize("engine", ["cof", "electricity"])
def test_what_fails_before_the_first_step_leaves_the_run_as_it_was(runs: _Runs, engine: str) -> None:
    (runs.work / "doc.yml").write_text(_PASSES)
    run = runs.start(engine, "doc.yml")
    runs.asked()
    runs.dies(run)
    runs.answer()

    def files() -> dict[Path, bytes]:
        return {path: path.read_bytes() for path in runs.questions.rglob("*") if path.is_file()}

    before = files()
    # The last thing that can go wrong: the file can't be put where a folder is.
    code, said = runs.end(runs.start(engine, "--resume", runs.folder().name, "--live-state", str(runs.work)))
    assert code == 1, said
    assert files() == before
    assert runs.log() == ["draft-a"]


@pytest.mark.parametrize("engine", ["cof", "electricity"])
def test_cof_answer_goes_on_with_the_run_and_ends_as_it_does(runs: _Runs, engine: str, tmp_path: Path) -> None:
    fails = _writes("fails", "fails", then="; exit 3")
    (runs.work / "doc.yml").write_text(f"effects:\n  - {_ASKS}\n  - {_writes('publish', 'publish')}\n  - {fails}\n")
    run = runs.start(engine, "doc.yml")
    runs.asked()
    runs.dies(run)
    code, said = runs.answering(cwd=tmp_path)
    assert code == 0
    assert "paused, not running" in said
    code, said = runs.answering(runs.folder().name[:6], "go", cwd=tmp_path)
    assert (code, runs.log()) == (1, ["publish", "fails"]), said
    assert "doc.yml goes on in this terminal." in said
    assert not list(runs.questions.iterdir())


@pytest.mark.parametrize("engine", ["cof", "electricity"])
def test_the_next_question_is_asked_where_the_first_one_was_answered(runs: _Runs, engine: str, tmp_path: Path) -> None:
    second = _ASKS.replace("name: go", "name: and").replace("Go on?", "And now?")
    (runs.work / "doc.yml").write_text(f"effects:\n  - {_ASKS}\n  - {second}\n  - {_writes('last', 'last')}\n")
    run = runs.start(engine, "doc.yml")
    runs.asked()
    runs.dies(run)
    terminal = runs.on_a_terminal("answer", cwd=tmp_path)
    before = terminal.settings()
    terminal.shows("Go on?", "1. go")
    terminal.type("1\r")
    terminal.shows("doc.yml goes on in this terminal.")
    terminal.shows("And now?", "2. stop")
    terminal.type("2\r")
    assert terminal.ends() == 0
    assert terminal.settings() == before
    assert runs.log() == ["last"]
    # The first run went into a pipe, and this one doesn't.
    assert '"last_run"' not in terminal.written or engine == "electricity"


@pytest.mark.parametrize("engine", ["cof", "electricity"])
def test_resume_of_a_run_that_is_there_names_it_as_cof_answer_takes_it(runs: _Runs, engine: str) -> None:
    (runs.work / "doc.yml").write_text(f"effects:\n  - {_ASKS}\n")
    runs.start("cof", "doc.yml")
    run_id = runs.asked().parent.name
    code, said = runs.end(runs.start(engine, "--resume", run_id[:3]))
    assert code != 0
    assert f"This run is still there, and waits: answer it with cof answer {run_id[:8]}" in said
    # Of two, nobody is told to answer the one that is found first.
    held = QuestionsOfRun(f"{run_id[:3]}-another", dict)
    with pytest.MonkeyPatch.context() as patched:
        patched.setenv("CIRCUITRY_QUESTIONS_DIR", str(runs.questions))
        held.ask({"path": "prime.go"})
        code, said = runs.end(runs.start(engine, "--resume", run_id[:3]))
        held.close()
    assert code != 0
    assert f"Several runs begin with '{run_id[:3]}': give more of the id." in said


_PAY_ANN_AND_BOB = "\n".join(
    f"      - {{type: if, if: {{mode: cel, expr: 'true'}}, then: [{{type: tool, name: ok, provider: ask, "
    f"params: {{question: Pay {who}?}}}}]}}"
    for who in ("Ann", "Bob")
)


@pytest.mark.parametrize("engine", ["cof", "electricity"])
def test_a_form_for_one_of_two_questions_at_one_path_names_the_new_one(
    runs: _Runs, engine: str, tmp_path: Path
) -> None:
    document = f"effects:\n  - type: dynamic\n    name: both\n    flow: tree\n    effects:\n{_PAY_ANN_AND_BOB}\n"
    (runs.work / "doc.yml").write_text(document)

    def asks_both() -> dict[str, str]:
        """The number of each question, once the run that is there has asked both."""
        until = time.monotonic() + _DEADLINE_S
        while time.monotonic() < until:
            found = {}
            for file in runs.shown("question.json"):
                with contextlib.suppress(FileNotFoundError):
                    question = json.loads(file.read_text())
                    if question["id"].startswith(file.parts[-3]):
                        found[question["form"]["title"]] = file.parts[-2]
            if len(found) == 2:
                return found
            time.sleep(0.02)
        raise AssertionError(f"the two questions never came: {runs.shown('question.json')}")

    run = runs.start(engine, "doc.yml")
    numbers = asks_both()
    runs.dies(run)
    earlier = runs.folder().name
    step = f"prime.both.ok#{numbers['Pay Bob?']}"
    terminal = runs.on_a_terminal("answer", earlier, "--step", step, cwd=tmp_path)
    try:
        terminal.shows("Pay Bob?")
        terminal.type("typed")
        terminal.shows("typed")
        runs.start(engine, "--resume", earlier)
        assert terminal.ends() == 1
        [folder] = runs.questions.iterdir()
        now = asks_both()
        assert not set(now.values()) & set(numbers.values())
        told = " ".join(terminal.screen.split())
        assert f"It has asked at prime.both.ok again: cof answer {folder.name[:8]}" in told
    finally:
        terminal.close()
    code, said = runs.answering(folder.name[:8], "yes", "--step", f"prime.both.ok#{now['Pay Bob?']}", cwd=tmp_path)
    assert code == 0, said
    assert f"no step '{step}' waits" in runs.answering(folder.name[:8], "yes", "--step", step, cwd=tmp_path)[1]


def _question_of(runs: _Runs, earlier: str) -> Path:
    """The folder of the question, once the run that goes on after *earlier* has asked it."""
    until = time.monotonic() + _DEADLINE_S
    while time.monotonic() < until:
        for file in runs.shown("question.json"):
            with contextlib.suppress(FileNotFoundError):
                if file.parts[-3] != earlier and json.loads(file.read_text())["id"].startswith(file.parts[-3]):
                    return file.parent
        time.sleep(0.02)
    raise AssertionError(f"no other run asks after {earlier}")


@pytest.mark.parametrize("forms", ["drawn", "plain"])
@pytest.mark.parametrize("engine", ["cof", "electricity"])
def test_a_form_goes_along_when_somebody_else_goes_on_with_the_run(
    runs: _Runs, engine: str, forms: str, tmp_path: Path
) -> None:
    fields = "{why: {question: Why?}, how: {question: How?}}"
    ask = f"{{type: tool, name: go, provider: ask, params: {{countdown: 2h, fields: {fields}}}}}"
    says = _writes("says", "{{prime.go.value.why}}-{{prime.go.value.how}}")
    (runs.work / "doc.yml").write_text(f"effects:\n  - {ask}\n  - {says}\n")
    run = runs.start(engine, "doc.yml")
    earlier = runs.asked().parent.name
    runs.dies(run)
    terminal = runs.on_a_terminal("answer", cwd=tmp_path, CIRCUITRY_FORMS=forms)
    try:
        terminal.shows("Why?")
        terminal.type("typed-before\r")
        terminal.shows("How?", "typed-before")
        goes_on = runs.start(engine, "--resume", earlier)
        question = _question_of(runs, earlier)
        # It has gone along: what was typed counts there, too, so the countdown stands.
        terminal.waits_for((question / "hold.json").exists, "the countdown stands in the run that goes on")
        terminal.type("typed-after\r")
        if forms == "plain":
            terminal.shows("Your answers:")
            terminal.type("\r")
        assert terminal.ends() == 0
        assert f"doc.yml ({question.parent.name[:8]}): prime.go has its answer: why: typed-before" in terminal.screen
    finally:
        terminal.close()
    code, said = runs.end(goes_on)
    assert (code, runs.log()) == (0, ["typed-before-typed-after"]), said


@pytest.mark.parametrize("engine", ["cof", "electricity"])
def test_what_a_branch_did_last_is_saved_although_nothing_follows(runs: _Runs, engine: str) -> None:
    branch = f"{{type: dynamic, name: b, effects: [{_writes('one', 'one')}]}}"
    (runs.work / "doc.yml").write_text(
        f"effects:\n  - type: dynamic\n    name: both\n    flow: tree\n    effects:\n      - {_ASKS}\n      - {branch}\n"
    )
    run = runs.start(engine, "doc.yml")
    runs.asked()
    runs.wait_for("one")
    state = runs.folder() / "state.json"
    until = time.monotonic() + _DEADLINE_S
    while '"completed_at": "' not in json.dumps(json.loads(state.read_text())["prime"].get("both", {}).get("b", {})):
        assert time.monotonic() < until, "it isn't saved that the branch has finished"
        time.sleep(0.02)
    runs.dies(run)
    runs.answer()
    code, said = runs.end(runs.start(engine, "--resume", runs.folder().name))
    assert (code, runs.log()) == (0, ["one"]), said


@pytest.mark.parametrize("engine", ["cof", "electricity"])
def test_a_step_is_saved_before_the_next_one_begins_also_in_a_document_that_is_used(runs: _Runs, engine: str) -> None:
    looks = _writes("looks", "looks", then='; cat "$CIRCUITRY_QUESTIONS_DIR"/*/state.json > seen-in-{{input.at}}')
    steps = f"      - {_writes('one', 'one')}\n      - {looks}\n"
    child = "interface: {inputs: {at: {type: string}}}\neffects:\n" + steps
    (runs.work / "child.yml").write_text(child)
    (runs.work / "doc.yml").write_text(
        f"effects:\n  - {_ASKS}\n  - {{type: use, name: used, path: child.yml, inputs: {{at: child}}}}\n"
        f"  - type: dynamic\n    name: own\n    effects:\n{steps.replace('{{input.at}}', 'own')}"
    )
    run = runs.start(engine, "doc.yml")
    runs.asked()
    runs.dies(run)
    runs.answer()
    code, said = runs.end(runs.start(engine, "--resume", runs.folder().name))
    assert code == 0, said
    for name, place in (("child", "used"), ("own", "own")):
        seen = json.loads((runs.work / f"seen-in-{name}").read_text())
        assert seen["prime"][place]["one"]["meta"]["completed_at"], (engine, place)


@pytest.mark.parametrize("engine", ["cof", "electricity"])
def test_after_until_in_an_if_without_a_name_the_steps_of_an_older_run_do_not_count(
    runs: _Runs, engine: str
) -> None:
    x, y = _writes("x", "x", then="; test -e fast || sleep 60"), _writes("y", "y")
    document = f"""
effects:
  - type: if
    if: {{mode: cel, expr: 'true'}}
    then:
      - {_writes("first", "first")}
      - {{type: dynamic, name: group, flow: tree, max_concurrency: 2, effects: [{x}, {_ASKS}, {y}]}}
"""
    (runs.work / "fast").touch()
    older = _older_state(runs, engine, document, **{"group.go": "stop"})
    until = ("--until", "prime.first", "--out", "until.json")
    code, said = runs.end(runs.start(engine, "doc.yml", "--state", older, *until))
    assert (code, runs.log()) == (0, ["first"]), said
    (runs.work / "fast").unlink()
    # `x` runs, the question is open, and `y` waits for one of the two.
    run = runs.start(engine, "doc.yml", "--state", "until.json", "--resume", "it")
    runs.wait_for("x")
    runs.asked()
    runs.dies(run)
    (runs.work / "fast").touch()
    runs.answer()
    code, said = runs.end(runs.start(engine, "--resume", runs.folder().name))
    assert code == 0, said
    # The answer makes room for `y`, so the two run at the same time.
    assert runs.log()[:2] == ["first", "x"]
    assert sorted(runs.log()[2:]) == ["x", "y"]


@pytest.mark.parametrize("cut_off", ["the first branch", "a step before", "a branch after a loop"])
@pytest.mark.parametrize(("first", "second"), _PAIRS)
def test_two_branches_that_write_the_same_node_run_again_and_no_other_one(
    runs: _Runs, first: str, second: str, cut_off: str
) -> None:
    slow, yes = "; test -e fast || sleep 60", "{mode: cel, expr: 'true'}"
    if cut_off == "the first branch":
        branches = f"{_writes('b', 'slow', then=slow)}, {{type: if, if: {yes}, then: [{_writes('b', 'other')}]}}"
    elif cut_off == "a branch after a loop":
        # Its second pass begins while the other branch runs.
        then = "; n=0; until grep -qx slow log; do sleep 0.02; n=$((n + 1)); test $n -lt 1500 || exit 9; done"
        body = _writes("b", "other", then=then)
        branches = f"{{type: loop, each: {{in: input.pair, as: p}}, body: [{body}]}}, {_writes('b', 'slow', then=slow)}"
    else:
        steps = f"{_writes('a', 'slow', then=slow)}, {_writes('b', 'b')}"
        branches = f"{{type: if, if: {yes}, then: [{steps}]}}, {_writes('b', 'other')}"
    # The question begins last, and what has ended before it is saved with it.
    others = 2 if cut_off == "a branch after a loop" else 1
    asks = f"{{type: dynamic, name: asks, effects: [{_writes('waits', 'waits', then='; sleep 1')}, {_ASKS}]}}"
    (runs.work / "doc.yml").write_text(
        f"effects:\n  - {{type: dynamic, name: both, flow: tree, effects: [{branches}, {asks}]}}\n"
    )
    (runs.work / "input.json").write_text('{"input": {"pair": ["x", "y"]}}')
    run = runs.start(first, "doc.yml", "--state", "input.json")
    for entry in ("slow", "other"):
        runs.wait_for(entry)
    runs.asked()
    runs.dies(run)
    (runs.work / "fast").touch()
    runs.answer()
    code, said = runs.end(runs.start(second, "--resume", runs.folder().name))
    assert code == 0, said
    assert sorted(runs.log()) == sorted(
        ["slow", "slow", *["other"] * 2 * others, "waits", *(["b"] if cut_off == "a step before" else [])]
    )
