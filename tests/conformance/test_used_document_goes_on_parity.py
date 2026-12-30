"""A question in a document that a step uses: the run that goes on does none of the
document's earlier steps again, without a setting (#1230).

Each run is a program of its own, as in ``test_paused_run_parity.py``.
"""

from __future__ import annotations

import json
import os
import signal
import time
from pathlib import Path
from typing import Any

import pytest

# ruff: noqa: F811  (`runs` is a fixture of the other file)
from .test_ask_parity import electricity_binary  # noqa: F401  (the fixture)
from .test_paused_run_parity import (  # noqa: F401  (the fixture)
    _ASKS,
    _DEADLINE_S,
    _PAIRS,
    _Runs,
    _writes,
    runs,
)

pytestmark = pytest.mark.skipif(os.name != "posix", reason="needs signals")

_ENGINES = pytest.mark.parametrize("engine", ["cof", "electricity"])
_ACROSS = pytest.mark.parametrize(("first", "second"), _PAIRS)

_PART = f"""
interface: {{inputs: {{at: {{type: string, default: x}}}}, outputs: {{said: prime.go.value}}}}
effects:
  - {_writes("upload", "upload-{{input.at}}")}
  - {_ASKS}
  - {_writes("after", "after-{{input.at}}")}
"""
_USE = "{type: use, name: part, path: part.yml}"
#: Where the `use` is, and the `at` of each time that it runs.
_PLACES = {
    "in the document": (f"effects:\n  - {_USE}\n", "x"),
    "in a document that is used": ("effects:\n  - {type: use, name: outer, path: outer.yml}\n", "x"),
    "in a pass": (
        ("effects:\n  - type: loop\n    name: pages\n    while: {mode: cel, expr: 'true'}\n    max_iterations: 2\n"
        "    body:\n      - {type: use, name: part, path: part.yml, inputs: {at: 'p{{iter.index}}'}}\n"),
        "p0 p1",
    ),
    "in an if": (
        f"effects:\n  - {{type: if, name: maybe, if: {{mode: cel, expr: 'true'}}, then: [{_USE}]}}\n",
        "x",
    ),
    "in an if without a name": (
        f"effects:\n  - {{type: if, if: {{mode: cel, expr: 'true'}}, then: [{_USE}]}}\n",
        "x",
    ),
}


def _write(runs: _Runs, document: str, part: str = _PART) -> None:
    (runs.work / "part.yml").write_text(part)
    (runs.work / "outer.yml").write_text(f"effects:\n  - {_writes('before', 'before')}\n  - {_USE}\n")
    (runs.work / "doc.yml").write_text(document)


def _goes_on(runs: _Runs, engine: str, *args: str) -> None:
    code, said = runs.end(runs.start(engine, "--resume", runs.folder().name, *args))
    assert code == 0, said


@pytest.mark.parametrize("ended_by", [signal.SIGTERM, signal.SIGKILL], ids=["shutdown", "kill"])
@pytest.mark.parametrize("place", _PLACES)
@_ACROSS
def test_the_steps_before_the_question_run_once(
    runs: _Runs, first: str, second: str, place: str, ended_by: signal.Signals
) -> None:
    document, times = _PLACES[place]
    _write(runs, document)
    engine, expected = first, ["before"] if "outer" in document else []
    run = runs.start(engine, "doc.yml")
    for at in times.split():
        runs.wait_for(f"upload-{at}")
        runs.asked()
        runs.dies(run, ended_by)
        runs.answer()
        engine = second if engine == first else first
        run = runs.start(engine, "--resume", runs.folder().name)
        expected += [f"upload-{at}", f"after-{at}"]
    code, said = runs.end(run)
    assert code == 0, said
    assert runs.log() == expected


@_ACROSS
def test_two_used_documents_wait_at_once(runs: _Runs, first: str, second: str) -> None:
    both = ", ".join(f"{{type: use, name: {at}, path: part.yml, inputs: {{at: {at}}}}}" for at in "ab")
    _write(runs, f"effects:\n  - {{type: dynamic, name: both, flow: tree, effects: [{both}]}}\n")
    run = runs.start(first, "doc.yml")
    until = time.monotonic() + _DEADLINE_S
    while len(list(runs.questions.glob("*/[0-9]*/question.json"))) < 2:
        assert time.monotonic() < until, f"only {runs.log()} ran, and two questions never came"
        time.sleep(0.02)
    runs.dies(run)
    runs.answer()
    runs.answer()
    _goes_on(runs, second)
    assert sorted(runs.log()) == ["after-a", "after-b", "upload-a", "upload-b"]


@_ACROSS
def test_a_restart_in_the_second_try_goes_on_in_that_try(
    runs: _Runs, first: str, second: str, tmp_path: Path
) -> None:
    tries = _writes("tries", "tries", then="; test $(grep -c tries log) -ge 2")
    fails = _writes("fails", "fails", then="; exit 1")
    _write(
        runs,
        "effects:\n  - {type: use, name: part, path: part.yml, on_error: continue, "
        "retries: {max_attempts: 2, backoff_ms: 1}}\n",
        f"effects:\n  - {tries}\n  - {_writes('upload', 'upload')}\n  - {_ASKS}\n  - {fails}\n",
    )
    run = runs.start(first, "doc.yml")
    runs.asked()
    runs.dies(run)
    # It can die once more in the same try.
    out = tmp_path / "out.json"
    again = runs.start(second, "--resume", runs.folder().name)
    runs.asked()
    runs.dies(again)
    runs.answer()
    _goes_on(runs, first, "--out", str(out))
    assert runs.log() == ["tries", "tries", "upload", "fails"]
    meta = json.loads(out.read_text())["prime"]["part"]["meta"]
    assert meta["retries_used"] == 1
    assert len(meta["attempts"]) == 2
    assert meta["created_at"] == meta["attempts"][0]["created_at"]


@_ENGINES
@pytest.mark.parametrize("why", ["restart", "inputs", "document"])
def test_it_begins_again_if_it_says_so_or_is_another_one(runs: _Runs, engine: str, why: str) -> None:
    asks_for = "{type: tool, name: at, provider: shell, params: {command: cat, allowed_commands: [cat], args: [at]}}"
    use = "{type: use, name: part, path: part.yml, inputs: {at: '{{prime.at.value}}'}}"
    if why == "restart":
        use = f"{use[:-1]}, resume: restart}}"
    _write(runs, f"effects:\n  - {asks_for}\n  - {use}\n")
    (runs.work / "at").write_text("a")
    run = runs.start(engine, "doc.yml")
    runs.asked()
    runs.dies(run)
    at = "a"
    if why == "inputs":
        # The step before it runs again, as if it had been cut off, and gives something else.
        at = "b"
        (runs.work / "at").write_text(at)
        state = runs.folder() / "state.json"
        saved = json.loads(state.read_text())
        saved["prime"]["at"]["meta"]["completed_at"] = None
        state.write_text(json.dumps(saved))
    elif why == "document":
        (runs.work / "part.yml").write_text(_PART + "# changed\n")
    runs.answer()
    _goes_on(runs, engine, *(["--force"] if why == "document" else []))
    assert runs.log() == ["upload-a", f"upload-{at}", f"after-{at}"]


@_ACROSS
def test_what_an_older_run_left_in_the_use_does_not_count(runs: _Runs, first: str, second: str) -> None:
    # Without outputs, the steps of its document are what a `use` gives, so they stay.
    steps = [_writes("upload", "upload"), _ASKS, _writes("after", "after")]
    _write(runs, f"effects:\n  - {_USE}\n", "effects:\n" + "".join(f"  - {step}\n" for step in steps))
    (runs.work / "answers.json").write_text('{"prime.part.go": "stop"}')
    code, said = runs.end(runs.start(first, "doc.yml", "--answers", "answers.json", "--out", "older.json"))
    assert (code, runs.log()) == (0, ["upload", "after"]), said
    (runs.work / "log").unlink()
    run = runs.start(first, "doc.yml", "--state", "older.json")
    runs.asked()
    runs.dies(run)
    runs.answer()
    _goes_on(runs, second)
    assert runs.log() == ["upload", "after"]


@_ACROSS
def test_the_live_state_of_a_killed_run_is_enough(runs: _Runs, first: str, second: str) -> None:
    slow = _writes("slow", "slow", then="; test -e fast || sleep 60")
    _write(runs, f"effects:\n  - {_USE}\n", f"effects:\n  - {_writes('upload', 'upload')}\n  - {slow}\n")
    run = runs.start(first, "doc.yml", "--live-state", "live.json")
    runs.wait_for("slow")

    def upload() -> Any:
        return json.loads((runs.work / "live.json").read_text()).get("prime", {}).get("part", {}).get("upload", {})

    until = time.monotonic() + _DEADLINE_S
    while not (upload().get("meta") or {}).get("completed_at"):
        assert time.monotonic() < until, "the live state never had the step as finished"
        time.sleep(0.02)
    runs.dies(run)
    (runs.work / "fast").touch()
    code, said = runs.end(runs.start(second, "doc.yml", "--state", "live.json", "--resume", "it"))
    assert code == 0, said
    assert runs.log() == ["upload", "slow", "slow"]
