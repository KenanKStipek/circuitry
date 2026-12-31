"""A loop with ``flow: tree`` that ends before all its passes have, and the run that goes on
with it (#1221). It keeps the passes that have finished, and goes on in those that have begun.

Each run is a program of its own. What one engine has left, the other goes on with. The
steps write what they do into a file, so a step that is done twice is in it twice.
"""

from __future__ import annotations

import json
import os
import signal
import time
from collections.abc import Callable
from pathlib import Path
from typing import Any

import pytest

from .test_ask_parity import electricity_binary  # noqa: F401  (the fixture)
from .test_paused_run_parity import (  # noqa: F401
    _DEADLINE_S,
    _PAIRS,
    _Runs,
    _writes,
    runs,
)

pytestmark = pytest.mark.skipif(os.name != "posix", reason="needs signals")

_FILES = [f"f{i}" for i in range(6)]
_UPLOADS = f"""
effects:
  - type: loop
    name: files
    flow: tree
    max_concurrency: 4
    collect: ok
    each: {{in: input.files, as: file}}
    body:
      - {_writes("look", "look-{{file}}")}
      - type: tool
        name: ok
        provider: ask
        params: {{question: "Upload {{{{file}}}}?", options: ["yes", "no"]}}
      - type: if
        if: {{mode: cel, expr: "state.prime.ok.value == 'yes'"}}
        then:
          - {_writes("upload", "upload-{{file}}")}
"""


def _open_questions(runs: _Runs) -> dict[str, Path]:  # noqa: F811
    """The folders of the questions that wait, by the path of their step."""
    found = {}
    for question in runs.shown("question.json"):
        try:
            path = json.loads(question.read_text())["path"]
        except FileNotFoundError:
            continue  # It has its answer, and went just now.
        if not (question.parent / "answer.json").exists() and question.exists():
            found[path] = question.parent
    return found


def _until(is_so: Callable[[], bool], what: str) -> None:
    until = time.monotonic() + _DEADLINE_S
    while not is_so():
        assert time.monotonic() < until, f"it never came: {what}"
        time.sleep(0.02)


def _answers(runs: _Runs, index: int, answer: str = "yes") -> None:  # noqa: F811
    path = f"prime.files.iter_{index}.ok"
    _until(lambda: path in _open_questions(runs), f"the question at {path}")
    folder = _open_questions(runs)[path]
    written = folder / ("." + "0" * 16)
    at = "2099-01-01T00:00:00+00:00"
    written.write_text(json.dumps({"v": 1, "answer": answer, "from": "cof answer", "at": at}))
    written.rename(folder / "answer.json")


def _done(files: list[str]) -> list[str]:
    return sorted(f"{step}-{file}" for file in files for step in ("look", "upload"))


@pytest.mark.parametrize(("first", "second"), _PAIRS)
@pytest.mark.parametrize("ended_by", [signal.SIGINT, signal.SIGTERM, signal.SIGKILL])
def test_each_file_is_asked_about_once_and_uploaded_once(
    runs: _Runs, ended_by: signal.Signals, first: str, second: str, tmp_path: Path  # noqa: F811
) -> None:
    (runs.work / "doc.yml").write_text(_UPLOADS)
    (runs.work / "input.json").write_text(json.dumps({"input": {"files": _FILES}}))
    out = tmp_path / "out.json"
    shown = ("--out", str(out))
    run = runs.start(first, "doc.yml", "--state", "input.json", *shown)
    # Not the first ones, and more than run at the same time.
    for index in (3, 1, 4, 0):
        _answers(runs, index)
    for file in ("f3", "f1", "f4", "f0"):
        runs.wait_for(f"upload-{file}")
    runs.wait_for("look-f5")
    _until(lambda: len(_open_questions(runs)) == 2, "the last two questions")
    kept: dict[str, Any] = {}

    def is_saved() -> bool:
        if ended_by == signal.SIGINT:
            return True
        kept.update(json.loads((runs.folder() / "state.json").read_text()))
        return kept["prime"]["files"]["meta"]["finished_passes"] == [0, 1, 3, 4]

    _until(is_saved, "the passes that have finished, in the state beside the questions")
    code, said = runs.dies(run, ended_by)
    if ended_by == signal.SIGINT:
        assert code == 130, said
        meta = json.loads(out.read_text())["prime"]["files"]["meta"]
        assert meta["finished_passes"] == meta["completed_passes"] == [0, 1, 3, 4]
        run = runs.start(second, "doc.yml", "--state", str(out), "--resume", "x", *shown)
    else:
        before = runs.folder()
        run = runs.start(second, "--resume", before.name, *shown)
        # Its questions are there all the time, but the folder gets the name of the new run.
        _until(lambda: not before.exists(), "the run that goes on")
    _until(lambda: len(_open_questions(runs)) == 2, "the two questions, once more")
    assert sorted(_open_questions(runs)) == ["prime.files.iter_2.ok", "prime.files.iter_5.ok"]
    for index in (5, 2):
        _answers(runs, index)
    code, said = runs.end(run)
    assert code == 0, said
    assert sorted(runs.log()) == _done(_FILES)

    loop = json.loads(out.read_text())["prime"]["files"]
    assert list(loop) == ["value", "meta", *(f"iter_{i}" for i in range(6)), "collected", "last"]
    assert loop["meta"]["finished_passes"] == loop["meta"]["completed_passes"] == [*range(6)]
    assert loop["collected"]["value"] == ["yes"] * 6
    assert loop["last"] == {"$ref": "iter_5"}
    assert loop["value"]["iterations"] == 6
    assert loop["meta"]["progress"]["done"] == 6
