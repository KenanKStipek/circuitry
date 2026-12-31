"""A question in a document that a step uses: the run that goes on does none of the
document's earlier steps again, without a setting (#1230).

Each run is a program of its own, as in ``test_paused_run_parity.py``.
"""

from __future__ import annotations

import contextlib
import functools
import http.server
import json
import os
import shutil
import signal
import subprocess
import threading
import time
from collections.abc import Callable, Iterator
from pathlib import Path
from typing import Any

import pytest
import yaml

from circuitry.core.yaml_load import read_yaml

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


def _asks_again(runs: _Runs, engine: str, *args: str) -> None:
    """The same for a run that doesn't use the answer which is there."""
    run = runs.start(engine, "--resume", runs.folder().name, *args)
    runs.answer()
    code, said = runs.end(run)
    assert code == 0, said
    assert "the answer from before the restart isn't used" in said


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


def _two_ask(runs: _Runs) -> None:
    until = time.monotonic() + _DEADLINE_S
    while len(list(runs.questions.glob("*/[0-9]*/question.json"))) < 2:
        assert time.monotonic() < until, f"only {runs.log()} ran, and two questions never came"
        time.sleep(0.02)


@_ACROSS
def test_two_used_documents_wait_at_once(runs: _Runs, first: str, second: str) -> None:
    both = ", ".join(f"{{type: use, name: {at}, path: part.yml, inputs: {{at: {at}}}}}" for at in "ab")
    _write(runs, f"effects:\n  - {{type: dynamic, name: both, flow: tree, effects: [{both}]}}\n")
    run = runs.start(first, "doc.yml")
    _two_ask(runs)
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


@_ACROSS
def test_a_run_that_dies_again_at_the_question_of_the_second_try_goes_on_in_that_try(
    runs: _Runs, first: str, second: str, tmp_path: Path
) -> None:
    # Nothing has finished between the end of the first try and the question.
    tries = _writes("tries", "tries", then="; test $(grep -c tries log) -ge 2")
    use = f"{_USE[:-1]}, retries: {{max_attempts: 2, backoff_ms: 1}}}}"
    _write(runs, f"effects:\n  - {use}\n", f"effects:\n  - {_ASKS}\n  - {tries}\n")
    run = runs.start(first, "doc.yml")
    runs.asked()
    runs.dies(run)
    runs.answer()
    again = runs.start(second, "--resume", runs.folder().name)
    runs.wait_for("tries")
    runs.asked()
    runs.dies(again)
    runs.answer()
    out = tmp_path / "out.json"
    _goes_on(runs, first, "--out", str(out))
    assert runs.log() == ["tries", "tries"]
    meta = json.loads(out.read_text())["prime"]["part"]["meta"]
    assert (meta["retries_used"], len(meta["attempts"])) == (1, 2)


def _saved(runs: _Runs) -> str:
    """The text of the state beside the questions, empty while a run takes it over."""
    try:
        return (runs.folder() / "state.json").read_text()
    except (FileNotFoundError, ValueError):
        return ""


@pytest.mark.parametrize("in_the", ["pause before it", "first step"])
@_ACROSS
def test_a_run_that_dies_again_before_the_second_try_has_done_a_step_does_not_get_a_third(
    runs: _Runs, first: str, second: str, in_the: str, tmp_path: Path
) -> None:
    # No step has finished since the first try failed, and nothing asks.
    in_pause = in_the != "first step"
    tries = _writes("tries", "tries", then="; test $(grep -c tries log) -ge 2 || exit 1; test -e fast || sleep 60")
    use = f"{_USE[:-1]}, retries: {{max_attempts: 2, backoff_ms: {60000 if in_pause else 1}}}}}"
    _write(runs, f"effects:\n  - {_ASKS}\n  - {use}\n", f"effects:\n  - {tries}\n")
    run = runs.start(first, "doc.yml")
    runs.asked()
    runs.dies(run)
    runs.answer()
    again = runs.start(second, "--resume", runs.folder().name)
    until = time.monotonic() + _DEADLINE_S
    if in_pause:
        while '"attempts": [' not in _saved(runs):
            assert time.monotonic() < until, f"the first try was never saved as failed; {runs.log()} ran"
            time.sleep(0.02)
    while runs.log().count("tries") < (1 if in_pause else 2):
        assert time.monotonic() < until, f"the second try never began; {runs.log()} ran"
        time.sleep(0.02)
    runs.dies(again)
    (runs.work / "fast").touch()
    out = tmp_path / "out.json"
    _goes_on(runs, first, "--out", str(out))
    assert runs.log() == ["tries"] * (2 if in_pause else 3)
    meta = json.loads(out.read_text())["prime"]["part"]["meta"]
    assert (meta.get("retries_used"), len(meta.get("attempts", []))) == (1, 2)


@pytest.mark.parametrize("name", ["other", "after"], ids=["its own names", "a name of the other branch"])
@_ACROSS
def test_an_if_without_a_name_goes_on_in_a_branch_if_its_names_are_its_own(
    runs: _Runs, first: str, second: str, name: str
) -> None:
    then = f"{_USE}, {_ASKS}, {_writes('after', 'after')}"
    branches = f"{{type: if, if: {{mode: cel, expr: 'true'}}, then: [{then}]}}, {_writes(name, 'other')}"
    _write(
        runs,
        f"effects:\n  - {{type: dynamic, name: both, flow: tree, effects: [{branches}]}}\n",
        f"effects:\n  - {_writes('upload', 'upload')}\n",
    )
    run = runs.start(first, "doc.yml")
    runs.asked()
    runs.wait_for("other")
    _settles(runs)
    runs.dies(run)
    runs.answer()
    (_goes_on if name == "other" else _asks_again)(runs, second)
    # The state can't say whose node it is that both can write. So both branches begin again.
    times = 1 if name == "other" else 2
    assert sorted(runs.log()) == ["after", *["other"] * times, *["upload"] * times]


_FIRST = _ASKS.replace("name: go", "name: first")
_UPLOADS = f"{{type: loop, flow: tree, each: {{in: %s, as: f}}, body: [{_writes('upload', 'upload-{{f}}')}]}}"
_TRIES = _writes("tries", "tries", then="; test $(grep -c tries log) -ge 2")
_SLOW = _writes("slow", "slow", then="; test -e fast || sleep 60")


class _TooShort(Exception):
    """A pause was over before anybody could end the run in it."""


def _until_the_pause_is_long(test: Callable[..., None]) -> Callable[..., None]:
    """How long a run pauses before its second try is a matter of chance, from nothing to
    60 s. A *test* that ends it there begins again if that was too short."""

    @functools.wraps(test)
    def again(runs: _Runs, *args: Any, **kwargs: Any) -> None:
        for _ in range(20):
            try:
                return test(runs, *args, **kwargs)
            except _TooShort:
                runs.close()
                shutil.rmtree(runs.questions, ignore_errors=True)
                shutil.rmtree(runs.work)
                runs.work.mkdir()
        raise AssertionError("20 pauses were too short")

    return again


def _dies_in_the_pause(
    runs: _Runs, run: subprocess.Popen[str], first_try: int, is_there: Callable[[], Any], what: str
) -> None:
    """Once *is_there*, and before the second try: the first one has noted *first_try* steps."""
    until = time.monotonic() + _DEADLINE_S
    while not is_there():
        if run.poll() is not None or len(runs.log()) > first_try:
            raise _TooShort
        assert time.monotonic() < until, f"there never was {what}"
        time.sleep(0.02)
    runs.dies(run)
    time.sleep(0.2)  # A step that has begun goes on for a moment without its run.
    if len(runs.log()) > first_try:
        raise _TooShort


def _has_gone_on(runs: _Runs, first: str, second: str) -> subprocess.Popen[str]:
    """The run of *second*. Before its first step, that of *first* was killed at a question."""
    (runs.work / "input.json").write_text('{"input": {"files": ["a", "b", "c"]}}')
    run = runs.start(first, "doc.yml", "--state", "input.json")
    runs.asked()
    runs.dies(run)
    runs.answer()
    return runs.start(second, "--resume", runs.folder().name)


def _settles(runs: _Runs) -> None:
    """Until the state has been the same for a second: nothing begins any more."""
    until, has_settled = time.monotonic() + _DEADLINE_S, _settling(runs)
    while not has_settled():
        assert time.monotonic() < until, f"the state kept changing, or was never there; {runs.log()} ran"
        time.sleep(0.02)


def _settling(runs: _Runs) -> Callable[[], bool]:
    """Says whether the state has been the same for a second."""
    last, since = "", time.monotonic()

    def has_settled() -> bool:
        nonlocal last, since
        if (now := _saved(runs)) != last:
            last, since = now, time.monotonic()
        return bool(last) and time.monotonic() - since >= 1

    return has_settled


@pytest.mark.parametrize("then", ["a question", "a slow step"])
@_ACROSS
def test_the_passes_of_a_loop_without_a_name_in_a_used_document_run_once(
    runs: _Runs, first: str, second: str, then: str
) -> None:
    # The loop ends after its last pass, whose steps have handed their ends over before.
    is_slow = then == "a slow step"
    use = f"{_USE[:-1]}, inputs: {{files: [a, b, c]}}}}"
    steps = [_UPLOADS % "input.files", _SLOW if is_slow else _ASKS, _writes("last", "last")]
    _write(
        runs,
        f"effects:\n  - {_FIRST}\n  - {use}\n",
        "interface: {inputs: {files: {type: array}}}\neffects:\n" + "".join(f"  - {step}\n" for step in steps),
    )
    run = _has_gone_on(runs, first, second)
    if is_slow:
        runs.wait_for("slow")
    else:
        assert '"prime.part.go"' in (runs.asked() / "question.json").read_text()
    runs.dies(run)
    if is_slow:
        (runs.work / "fast").touch()
    else:
        runs.answer()
    _goes_on(runs, first)
    log = runs.log()
    assert sorted(log[:3]) == ["upload-a", "upload-b", "upload-c"]
    assert log[3:] == ["slow", "slow", "last"] if is_slow else ["last"]


@_ACROSS
def test_the_passes_of_a_loop_without_a_name_beside_a_slow_step_run_once(
    runs: _Runs, first: str, second: str
) -> None:
    # Nothing begins after the loop has ended: its end has to be saved all the same.
    both = f"{{type: dynamic, name: both, flow: tree, effects: [{_UPLOADS % 'input.files'}, {_SLOW}]}}"
    _write(runs, f"effects:\n  - {_FIRST}\n  - {both}\n")
    run = _has_gone_on(runs, first, second)
    for entry in ("upload-a", "upload-b", "upload-c", "slow"):
        runs.wait_for(entry)
    _settles(runs)
    runs.dies(run)
    (runs.work / "fast").touch()
    _goes_on(runs, first)
    assert sorted(runs.log()) == ["slow", "slow", "upload-a", "upload-b", "upload-c"]


@_ACROSS
@_until_the_pause_is_long
def test_a_run_that_dies_in_the_pause_after_a_try_with_branches_goes_on_with_the_next(
    runs: _Runs, first: str, second: str, tmp_path: Path
) -> None:
    # The branches of the first try run on threads of their own, in a store of their own.
    use = f"{_USE[:-1]}, retries: {{max_attempts: 2, backoff_ms: 60000}}}}"
    _write(runs, f"effects:\n  - {_FIRST}\n  - {use}\n", f"flow: tree\neffects:\n  - {_TRIES}\n  - {_writes('ok', 'ok')}\n")
    run = _has_gone_on(runs, first, second)
    for entry in ("tries", "ok"):
        runs.wait_for(entry)
    _dies_in_the_pause(runs, run, 2, _settling(runs), "a state that stays the same")
    out = tmp_path / "out.json"
    _goes_on(runs, first, "--out", str(out))
    assert sorted(runs.log()) == ["ok", "ok", "tries", "tries"]
    meta = json.loads(out.read_text())["prime"]["part"]["meta"]
    assert (meta["retries_used"], [bool(each["error"]) for each in meta["attempts"]]) == (1, [True, False])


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
    runs.answer("stop")
    # Whoever has given this answer has seen what the first upload was, and not the second.
    _asks_again(runs, engine, *(["--force"] if why == "document" else []))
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


def _live(runs: _Runs, seen: Callable[[Any], Any], what: str, file: str = "live.json") -> None:
    """Until what `--live-state` has of the `use` is as *seen* says."""
    until = time.monotonic() + _DEADLINE_S
    while not seen(_live_part(runs, file)):
        assert time.monotonic() < until, f"the live state never had {what}"
        time.sleep(0.02)


def _live_part(runs: _Runs, name: str = "live.json") -> Any:
    """What `--live-state` has of the `use`."""
    file = runs.work / name
    state = json.loads(file.read_text()) if file.exists() else {}
    return state.get("prime", {}).get("part") or {}


def _has_uploaded(part: Any) -> bool:
    return bool(part.get("upload", {}).get("meta", {}).get("completed_at"))


def _goes_on_from(runs: _Runs, engine: str, file: str, *args: str) -> Any:
    """The state that the run has at its end which goes on with the one in *file*."""
    given = ("--state", file, "--resume", "it", "--out", "end.json", *args)
    code, said = runs.end(runs.start(engine, "doc.yml", *given))
    assert code == 0, said
    return json.loads((runs.work / "end.json").read_text())["prime"]


@_ACROSS
def test_the_live_state_of_a_killed_run_is_enough(runs: _Runs, first: str, second: str) -> None:
    slow = _writes("slow", "slow", then="; test -e fast || sleep 60")
    _write(runs, f"effects:\n  - {_USE}\n", f"effects:\n  - {_writes('upload', 'upload')}\n  - {slow}\n")
    run = runs.start(first, "doc.yml", "--live-state", "live.json")
    runs.wait_for("slow")
    _live(runs, _has_uploaded, "the step as finished")
    runs.dies(run)
    (runs.work / "fast").touch()
    _goes_on_from(runs, second, "live.json")
    assert runs.log() == ["upload", "slow", "slow"]


@pytest.mark.parametrize(
    ("more", "steps", "ran", "fails"),
    [
        ("", [_writes("upload", "upload"), _TRIES], "upload tries upload tries", [True, False]),
        # Here the steps of the first try have all finished.
        (", expect: 'false', on_error: continue", [_writes("upload", "upload")], "upload upload", [True, True]),
    ],
    ids=["a step fails", "the check fails"],
)
@_ACROSS
@_until_the_pause_is_long
def test_a_run_that_dies_between_two_tries_goes_on_with_the_second(
    runs: _Runs, first: str, second: str, more: str, steps: list[str], ran: str, fails: list[bool]
) -> None:
    use = f"{_USE[:-1]}, retries: {{max_attempts: 2, backoff_ms: 60000}}{more}}}"
    _write(runs, f"effects:\n  - {use}\n", "effects:\n" + "".join(f"  - {step}\n" for step in steps))
    run = runs.start(first, "doc.yml", "--live-state", "live.json")
    has_failed = lambda: _live_part(runs).get("meta", {}).get("error")  # noqa: E731
    _dies_in_the_pause(runs, run, len(steps), has_failed, "a first try in the live state that had failed")
    meta = _goes_on_from(runs, second, "live.json")["part"]["meta"]
    assert runs.log() == ran.split()
    assert meta["retries_used"] == 1
    assert [bool(each["error"]) for each in meta["attempts"]] == fails


class _Model:
    """Gives one answer to all that it is asked, once it may."""

    def __init__(self) -> None:
        self.answer = "true"
        self.can_answer = True
        self.asked, self.may_answer = threading.Event(), threading.Event()

    def is_asked(self, runs: _Runs, run: subprocess.Popen[str]) -> None:
        """Until it is, by *run*."""
        until = time.monotonic() + _DEADLINE_S
        while not self.asked.wait(0.05):
            assert run.poll() is None, f"the run ended, and never asked the model: {runs.end(run)}"
            assert time.monotonic() < until, f"the model was never asked; the steps that ran: {runs.log()}"


@contextlib.contextmanager
def _model(runs: _Runs) -> Iterator[_Model]:
    """A stand-in for Ollama, which ``config.json`` names."""
    model = _Model()

    class Ollama(http.server.BaseHTTPRequestHandler):
        def do_GET(self) -> None:
            self.send_response_only(200)
            self.end_headers()
            self.wfile.write(b'{"models": [{"name": "m"}]}')

        def do_POST(self) -> None:
            self.rfile.read(int(self.headers["Content-Length"]))
            model.asked.set()
            if model.may_answer.wait(_DEADLINE_S):
                self.send_response_only(200 if model.can_answer else 400)
                self.end_headers()
                self.wfile.write(json.dumps({"response": model.answer, "done": True}).encode() + b"\n")

        def log_message(self, format: str, *args: Any) -> None:
            pass

    with http.server.ThreadingHTTPServer(("127.0.0.1", 0), Ollama) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        url = f"http://127.0.0.1:{server.server_port}"
        config = {"runtime": {"adapters": {"ollama": {"base_url": url}}}}
        (runs.work / "config.json").write_text(json.dumps(config))
        try:
            yield model
        finally:
            model.may_answer.set()
            server.shutdown()


_CONFIG = ("--config", "config.json")


@_ACROSS
def test_a_run_that_dies_while_a_model_checks_the_output_only_checks_again(
    runs: _Runs, first: str, second: str
) -> None:
    use = f"{_USE[:-1]}, expect: {{mode: model, template: 'Is it good?'}}}}"
    part = f"interface: {{outputs: {{said: prime.upload.value}}}}\neffects: [{_writes('upload', 'upload')}]\n"
    _write(runs, f"adapter: ollama\nmodel: m\neffects:\n  - {use}\n", part)
    with _model(runs) as model:
        run = runs.start(first, "doc.yml", "--live-state", "live.json", *_CONFIG)
        model.is_asked(runs, run)
        _live(runs, _has_uploaded, "the step as finished while the model is asked")
        runs.dies(run)
        model.may_answer.set()
        part_node = _goes_on_from(runs, second, "live.json", *_CONFIG)["part"]
    assert runs.log() == ["upload"]
    assert part_node["meta"]["expect"]["result"] is True


def _checked(runs: _Runs, *, more: str = "") -> None:
    """A model checks what a document says in which two branches share a name. The first one of
    them ends last."""
    use = f"{_USE[:-1]}, expect: {{mode: model, template: 'Is it good?'}}}}"
    slow = _writes("slow", "slow", then="; sleep 0.3")
    first = f"{{type: if, if: {{mode: cel, expr: 'true'}}, then: [{slow}, {_writes('same', 'one')}]}}"
    part = f"interface: {{outputs: {{said: prime.own.value}}}}\nflow: tree\neffects:\n  - {first}\n"
    part += f"  - {_writes('same', 'two')}\n  - {_writes('own', 'own')}\n"
    _write(runs, f"{more}adapter: ollama\nmodel: m\neffects:\n  - {use}\n", part)


_CHECKED = sorted(["slow", "one", "two", "own"])


@_ACROSS
def test_while_a_model_checks_what_branches_with_one_name_did_these_are_kept(
    runs: _Runs, first: str, second: str
) -> None:
    """However often the run dies there."""
    _checked(runs)
    with _model(runs) as model:
        given: tuple[str, ...] = ()
        for engine, live in ((first, "live.json"), (second, "live-2.json")):
            model.asked.clear()
            run = runs.start(engine, "doc.yml", *given, "--live-state", live, *_CONFIG)
            model.is_asked(runs, run)
            _live(runs, lambda part: part.get("meta", {}).get("child_finished"), "the document as finished", live)
            runs.dies(run)
            given = ("--state", live, "--resume", "it")
        model.may_answer.set()
        part_node = _goes_on_from(runs, first, "live-2.json", *_CONFIG)["part"]
    assert sorted(runs.log()) == _CHECKED
    assert part_node["meta"]["expect"]["result"] is True


@_ACROSS
def test_after_a_check_without_an_answer_branches_with_one_name_are_kept(
    runs: _Runs, first: str, second: str
) -> None:
    _checked(runs, more="runtime: {state: {record_children: true}}\n")
    with _model(runs) as model:
        model.may_answer.set()
        model.can_answer = False
        code, said = runs.end(runs.start(first, "doc.yml", "--out", "failed.json", *_CONFIG))
        assert code == 1, said
        assert sorted(runs.log()) == _CHECKED
        model.can_answer = True
        part_node = _goes_on_from(runs, second, "failed.json", *_CONFIG)["part"]
    assert sorted(runs.log()) == _CHECKED
    assert part_node["meta"]["expect"]["result"] is True


def _with_an_if_that_asks_a_model(runs: _Runs, then: str, beside: str) -> None:
    """A document with an `if` without a name in a tree. Its other branch does *beside*."""
    asks = f"{{type: if, if: {{mode: model, template: 'Is it good?'}}, then: [{then}]}}"
    branches = f"{asks}, {{type: dynamic, name: b, effects: [{beside}]}}"
    part = f"{{type: dynamic, name: part, flow: tree, max_concurrency: 2, effects: [{branches}]}}"
    _write(runs, f"adapter: ollama\nmodel: m\neffects:\n  - {part}\n")


@_ACROSS
def test_a_run_that_dies_while_an_if_without_a_name_asks_again_keeps_what_its_branch_has_done(
    runs: _Runs, first: str, second: str
) -> None:
    # The steps of the other branch save the state while the model is asked for the second time.
    _with_an_if_that_asks_a_model(
        runs,
        f"{_writes('upload', 'upload')}, {_FIRST}, {_writes('after', 'after')}",
        f"{_ASKS}, {_writes('one', 'one')}, {_writes('two', 'two')}",
    )
    with _model(runs) as model:
        model.may_answer.set()
        run = runs.start(first, "doc.yml", *_CONFIG)
        _two_ask(runs)
        runs.dies(run)
        runs.answer()
        runs.answer()
        model.may_answer.clear()
        model.asked.clear()
        again = runs.start(second, "--resume", runs.folder().name)
        model.is_asked(runs, again)
        runs.wait_for("two")
        _settles(runs)
        runs.dies(again)
        assert sorted(runs.log()) == ["one", "two", "upload"]
        model.may_answer.set()
        _goes_on(runs, first)
    assert sorted(runs.log()) == ["after", "one", "two", "upload"]


@_ACROSS
def test_while_an_if_without_a_name_asks_again_it_knows_where_until_ended_it(
    runs: _Runs, first: str, second: str
) -> None:
    _with_an_if_that_asks_a_model(
        runs, f"{_writes('upload', 'upload')}, {_writes('after', 'after')}", _writes("one", "one")
    )
    with _model(runs) as model:
        model.may_answer.set()
        code, said = runs.end(runs.start(first, "doc.yml", "--out", "older.json", *_CONFIG))
        assert code == 0, said
        (runs.work / "log").unlink()
        until = ("--until", "prime.part.upload", "--out", "until.json")
        code, said = runs.end(runs.start(first, "doc.yml", "--state", "older.json", *until, *_CONFIG))
        assert code == 0, said
        assert "after" not in runs.log()
        # The other branch has something left to do.
        state = json.loads((runs.work / "until.json").read_text())
        state["prime"]["part"].pop("b", None)
        (runs.work / "until.json").write_text(json.dumps(state))
        (runs.work / "log").unlink()
        model.may_answer.clear()
        model.asked.clear()
        given = ("--state", "until.json", "--resume", "it", "--live-state", "live.json")
        run = runs.start(second, "doc.yml", *given, *_CONFIG)
        model.is_asked(runs, run)
        _live(runs, lambda part: part.get("b", {}).get("meta", {}).get("completed_at"), "the other branch as finished")
        runs.dies(run)
        model.may_answer.set()
        _goes_on_from(runs, first, "live.json", *_CONFIG)
    # What the older run did of `after` doesn't count.
    assert runs.log() == ["one", "after"]


@pytest.mark.parametrize("mode", ["model", "cel"])
@_ACROSS
def test_an_if_without_a_name_whose_question_fails_the_second_time_has_no_branch(
    runs: _Runs, first: str, second: str, mode: str
) -> None:
    condition = "mode: model, template: 'Is it good?'" if mode == "model" else "mode: cel, expr: 'int(state.input.sure) == 1'"
    then = f"{_writes('upload', 'upload')}, {_TRIES}"
    _write(runs, f"adapter: ollama\nmodel: m\neffects:\n  - {{type: if, if: {{{condition}}}, then: [{then}]}}\n")

    def run(engine: str, out: str, sure: str, *given: str) -> tuple[int, Any]:
        model.answer = "true" if sure == "1" else "perhaps"
        code, said = runs.end(runs.start(engine, "doc.yml", "-e", f"sure={sure}", "--out", out, *given, *_CONFIG))
        assert (runs.work / out).exists(), said
        return code, json.loads((runs.work / out).read_text())["prime"]["meta"]["unnamed"]["0"]

    with _model(runs) as model:
        model.may_answer.set()
        code, record = run(first, "one.json", "1")
        assert (code, record["branch"]) == (1, "then")
        code, record = run(second, "two.json", "x", "--state", "one.json", "--resume", "it")
        assert (code, record["branch"], runs.log()) == (1, None, ["upload", "tries"])
        assert record["error"]
        code, record = run(first, "three.json", "1", "--state", "two.json", "--resume", "it")
        assert (code, record["branch"]) == (0, "then")
    assert runs.log() == ["upload", "tries"] * 2


@_ACROSS
def test_after_until_a_step_in_the_document_the_next_run_goes_on_there(runs: _Runs, first: str, second: str) -> None:
    _write(runs, f"effects:\n  - {_USE}\n", f"effects:\n  - {_writes('upload', 'upload')}\n  - {_writes('after', 'after')}\n")
    code, said = runs.end(runs.start(first, "doc.yml", "--until", "prime.part.upload", "--out", "until.json"))
    assert (code, runs.log()) == (0, ["upload"]), said
    _goes_on_from(runs, second, "until.json")
    assert runs.log() == ["upload", "after"]


#: What the used document has around its questions, what has run when the run dies, and all that runs.
#: (A run that goes on has the question that was answered in its folder for a moment.)
_DOCUMENTS = {
    "a loop": (
        ("effects:\n  - {type: tool, name: list, provider: cel, params: {expr: \"['a', 'b']\"}}\n"
        "  - type: loop\n    name: pages\n    each: {in: prime.list.value, as: page}\n    body:\n"
        f"      - {_writes('draft', 'draft-{{page}}')}\n      - {_ASKS}\n      - {_writes('publish', 'publish-{{page}}')}\n"),
        ("draft-a", "draft-b"),
        "draft-a publish-a draft-b publish-b",
    ),
    "a cleanup": (
        f"effects:\n  - {_writes('upload', 'upload')}\n  - {_ASKS}\nfinally:\n  - {_writes('cleanup', 'cleanup')}\n",
        ("upload",),
        "upload cleanup",
    ),
    "a document in a branch": (
        ("effects:\n  - type: dynamic\n    name: both\n    flow: tree\n    effects:\n"
        "      - {type: use, name: deep, path: deep.yml}\n"
        f"      - {{type: dynamic, name: b, effects: [{_writes('one', 'one')}, {_ASKS}, {_writes('two', 'two')}]}}\n"),
        ("one",),
        "after-x one two upload-x",
    ),
}


@pytest.mark.parametrize("has", _DOCUMENTS)
@_ACROSS
def test_the_used_document_has(runs: _Runs, first: str, second: str, has: str) -> None:
    part, deaths, expected = _DOCUMENTS[has]
    _write(runs, f"effects:\n  - {_USE}\n", part)
    (runs.work / "deep.yml").write_text(_PART)
    at_once = "branch" in has
    engine = first
    run = runs.start(engine, "doc.yml")
    for has_run in deaths:
        runs.wait_for(has_run)
        if at_once:
            _two_ask(runs)
        runs.asked()
        runs.dies(run)
        runs.answer()
        if at_once:
            runs.answer()
        engine = second if engine == first else first
        run = runs.start(engine, "--resume", runs.folder().name)
    code, said = runs.end(run)
    assert code == 0, said
    assert (sorted(runs.log()) if at_once else runs.log()) == expected.split()


@_ACROSS
def test_a_run_that_goes_on_has_spent_only_what_its_own_checks_have(
    runs: _Runs, first: str, second: str
) -> None:
    use = (
        "{type: use, name: part, path: part.yml, retries: {max_attempts: 3, backoff_ms: 1}, "
        "expect: {mode: model, template: 'Is it good?'}}"
    )
    _write(runs, f"adapter: scripted\nmodel: m\neffects:\n  - {use}\n", f"effects:\n  - {_ASKS}\n")
    config = {"runtime": {"adapters": {"scripted": {"replies_file": "replies.yml"}}}}
    (runs.work / "config.json").write_text(json.dumps(config))

    def check_says(text: str, tokens: int) -> None:
        reply = {"text": text, "tokens_sent": tokens, "tokens_received": 1}
        (runs.work / "replies.yml").write_text(yaml.safe_dump({"prime.part": [reply]}))

    check_says("no", 100)
    run = runs.start(first, "doc.yml", *_CONFIG)
    runs.answer()
    for engine, text, tokens in ((second, "no", 30), (first, "yes", 7)):
        # The check has said no, and the next try waits for its answer when the run dies.
        runs.asked()
        runs.dies(run)
        check_says(text, tokens)
        runs.answer()
        given = ("--events", "events.jsonl", "--out", "out.json")
        run = runs.start(engine, "--resume", runs.folder().name, *given)
    code, said = runs.end(run)
    assert code == 0, said
    state = json.loads((runs.work / "out.json").read_text())
    checks = [each["expect"]["tokens_sent"] for each in state["prime"]["part"]["meta"]["attempts"]]
    assert checks == [100, 30, 7]
    totals = state["runtime"]["last_run"]["totals"]
    assert (totals["tokens_sent"], totals["tokens_received"]) == (7, 1)
    lines = [json.loads(line) for line in (runs.work / "events.jsonl").read_text().splitlines()]
    [end] = [line for line in lines if (line["ev"], line.get("path")) == ("end", "prime.part")]
    assert (end["tokens_sent"], end["tokens_received"]) == (7, 1)


def _write_plans(runs: _Runs, *plans: Any) -> None:
    replies = [{"text": yaml.safe_dump(plan)} for plan in plans]
    (runs.work / "replies.yml").write_text(yaml.safe_dump({"prime.part.inner.propose_steps": replies}))


def _plan_that_asks(runs: _Runs, *, allow_tools: str = "[shell, ask]") -> None:
    """A reflector whose second plan has a question."""
    own = _writes("own", "own")
    reflector = (
        f"{{type: reflector, name: part, prime_template: Plan it., max_iterations: 3, allow_tools: {allow_tools}, "
        "effects: [{type: prompt, name: propose_steps, template: x}]}"
    )
    (runs.work / "doc.yml").write_text(f"adapter: scripted\nmodel: m\neffects:\n  - {own}\n  - {reflector}\n")
    config = {"runtime": {"adapters": {"scripted": {"replies_file": "replies.yml"}}}}
    (runs.work / "config.json").write_text(json.dumps(config))
    steps = [_writes("upload", "upload"), _ASKS, _writes("after", "after")]
    _write_plans(
        runs,
        {"effects": [read_yaml(_writes("draft", "draft"))]},
        {"effects": [read_yaml(step) for step in steps]},
    )


@pytest.mark.parametrize("ended_by", [signal.SIGTERM, signal.SIGKILL], ids=["shutdown", "kill"])
@_ACROSS
def test_a_plan_that_asks_is_not_made_again(
    runs: _Runs, first: str, second: str, ended_by: signal.Signals, tmp_path: Path
) -> None:
    _plan_that_asks(runs)
    run = runs.start(first, "doc.yml", "--config", "config.json")
    runs.asked()
    runs.dies(run, ended_by)
    runs.answer()
    _write_plans(runs, {"done": True, "effects": []})
    out = tmp_path / "out.json"
    _goes_on(runs, second, "--out", str(out))
    assert runs.log() == ["own", "draft", "upload", "after"]
    part = json.loads(out.read_text())["prime"]["part"]
    assert [plan["i"] for plan in part["meta"]["iterations"]] == [0, 1, 2]
    assert part["value"] is True


@pytest.mark.parametrize("begins_with", ["a question", "another step", "another step, repaired"])
@_ACROSS
def test_a_run_that_dies_again_in_the_first_step_of_a_plan_keeps_that_plan(
    runs: _Runs, first: str, second: str, begins_with: str
) -> None:
    # A run that goes on saves its state when the planning has ended, and the plan just begins.
    _plan_that_asks(runs)
    asks, after = read_yaml(_ASKS), read_yaml(_writes("after", "after"))
    slow = read_yaml(_writes("slow", "slow", then="; test -e fast || sleep 60"))
    _write_plans(runs, {"effects": [read_yaml(_writes("draft", "draft")), asks]})
    run = runs.start(first, "doc.yml", "--config", "config.json")
    runs.asked()
    runs.dies(run)
    runs.answer()
    has_question = begins_with == "a question"
    # `cel` isn't among the tools that a plan may use.
    refused = {"effects": [{"type": "tool", "name": "no", "provider": "cel", "params": {"expr": "1"}}]}
    plan = {"effects": [asks if has_question else slow, after]}
    _write_plans(runs, *([refused] if "repaired" in begins_with else []), plan)
    again = runs.start(second, "--resume", runs.folder().name)
    if has_question:
        assert "iter_1" in (runs.asked() / "question.json").read_text()
    else:
        runs.wait_for("slow")
    runs.dies(again)
    if has_question:
        runs.answer()
    (runs.work / "fast").touch()
    _write_plans(runs, {"done": True, "effects": []})
    _goes_on(runs, first)
    assert runs.log() == ["own", "draft", *([] if has_question else ["slow", "slow"]), "after"]


@_ACROSS
def test_after_until_a_step_of_a_plan_the_next_run_goes_on_there(runs: _Runs, first: str, second: str) -> None:
    _plan_that_asks(runs)
    path = "prime.part.generated.iter_1.upload"
    given = ("--config", "config.json")
    code, said = runs.end(runs.start(first, "doc.yml", "--until", path, "--out", "until.json", *given))
    assert (code, runs.log()) == (0, ["own", "draft", "upload"]), said
    _write_plans(runs, {"done": True, "effects": []})
    (runs.work / "answers.json").write_text('{"prime.part.generated.iter_1.go": "go"}')
    _goes_on_from(runs, second, "until.json", "--config", "config.json", "--answers", "answers.json")
    assert runs.log() == ["own", "draft", "upload", "after"]


@_ENGINES
def test_a_plan_that_its_document_no_longer_allows_is_made_again(runs: _Runs, engine: str) -> None:
    _plan_that_asks(runs)
    run = runs.start(engine, "doc.yml", "--config", "config.json")
    runs.asked()
    runs.dies(run)
    runs.answer()
    _plan_that_asks(runs, allow_tools="[shell]")
    _write_plans(runs, {"effects": [read_yaml(_writes("other", "other"))]}, {"done": True, "effects": []})
    _goes_on(runs, engine, "--force")
    assert runs.log() == ["own", "draft", "upload", "other"]
