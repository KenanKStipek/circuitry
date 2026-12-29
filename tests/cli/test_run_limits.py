"""The limits of a run (#1170) for everything that starts one: a program that
uses the package, a server's thread, `cof check` and `cof run`. What a stopped
run looks like on both engines is in `test_run_limits_engine_parity.py`."""

from __future__ import annotations

import json
import re
import threading
import time
from collections.abc import Callable
from dataclasses import dataclass, field, replace
from pathlib import Path
from typing import Any

import pytest
import yaml
from typer.testing import CliRunner

from circuitry.adapters.scripted import ScriptedAdapter
from circuitry.cli.app import app
from circuitry.cli.config import CircuitryConfig
from circuitry.cli.runtime_shim import RunRequest, RunResult, run
from circuitry.core import run_limits
from circuitry.core.cancellation import process_token

_LIMIT_THREAD = "circuitry-run-limit"

_REPLIES = {
    "prime.a": [{"text": "x", "tokens_sent": 5, "tokens_received": 6}],
    "prime.b": [{"text": "x", "tokens_sent": 5, "tokens_received": 6}],
}


@dataclass
class _Folder:
    path: Path
    #: The names of the threads there were, whenever a step had ended.
    threads: list[set[str]] = field(default_factory=list)

    def request(self, effects: list[dict[str, Any]], **limits: Any) -> RunRequest:
        document = self.path / "doc.yml"
        document.write_text(
            yaml.safe_dump({"adapter": "scripted", "model": "m", "effects": effects}),
            encoding="utf-8",
        )
        replies = self.path / "replies.json"
        replies.write_text(json.dumps(_REPLIES), encoding="utf-8")
        runtime: dict[str, Any] = {"adapters": {"scripted": {"replies_file": str(replies)}}}
        if limits:
            runtime["limits"] = limits
        return RunRequest(
            orchestration_path=document,
            state_path=None,
            out_path=None,
            dry_run=False,
            validate_only=False,
            config=CircuitryConfig(runtime=runtime),
            effect_start_observer=self._note,
        )

    def _note(self, *_: Any) -> None:
        self.threads.append({thread.name for thread in threading.enumerate()})


@pytest.fixture
def folder(tmp_path: Path) -> _Folder:
    return _Folder(tmp_path)


def _here(request: RunRequest) -> RunResult:
    return run(request)


def _in_a_thread(request: RunRequest) -> RunResult:
    results: list[RunResult] = []
    thread = threading.Thread(target=lambda: results.append(run(request)), daemon=True)
    thread.start()
    thread.join(60)
    assert results, "the run never ended"
    return results[0]


_ASKS = [{"type": "prompt", "name": name, "template": "hi"} for name in "ab"]


@pytest.mark.parametrize("start", [_here, _in_a_thread])
def test_the_limits_of_the_config_hold_for_a_run_without_options(
    folder: _Folder, start: Callable[[RunRequest], RunResult]
) -> None:
    result = start(folder.request(_ASKS, tokens=11))
    assert (result.ok, result.limit, result.interrupted) == (False, "tokens", False)
    assert result.error == (
        "The run reached its limit: 11 tokens (runtime.limits of the config); it had used 11. "
        "1 step had run. Go on with --resume and a higher limit."
    )
    assert "value" not in result.state["prime"].get("b", {})
    # The next run in this process is another one.
    assert not process_token().is_set()
    assert start(folder.request(_ASKS)).ok


@pytest.mark.parametrize("start", [_here, _in_a_thread])
def test_the_time_ends_a_program_that_runs(
    folder: _Folder, start: Callable[[RunRequest], RunResult]
) -> None:
    params = {"command": "sleep", "args": ["60"], "allowed_commands": ["sleep"]}
    sleep = {"type": "tool", "name": "sleeps", "provider": "shell", "params": params}
    began = time.monotonic()
    result = start(folder.request([sleep, *_ASKS], time="1s"))
    assert (result.ok, result.limit) == (False, "time"), result.error
    assert time.monotonic() - began < 40
    assert "a" not in result.state["prime"]


def test_no_step_begins_after_the_time(
    folder: _Folder, monkeypatch: pytest.MonkeyPatch
) -> None:
    """The first step takes an hour, on the clock of this test."""
    now = [time.monotonic()]
    monkeypatch.setattr(run_limits, "_now", lambda: now[0])
    generate = ScriptedAdapter.generate

    def an_hour_passes(*args: Any, **options: Any) -> Any:
        now[0] += 3600
        return generate(*args, **options)

    monkeypatch.setattr(ScriptedAdapter, "generate", an_hour_passes)
    result = run(folder.request(_ASKS, time="59m"))
    assert result.limit == "time"
    assert result.state["prime"]["a"]["value"] == "x"
    assert "b" not in result.state["prime"]


def test_a_question_that_fails_after_the_time_was_stopped(
    folder: _Folder, monkeypatch: pytest.MonkeyPatch
) -> None:
    now = [time.monotonic()]
    monkeypatch.setattr(run_limits, "_now", lambda: now[0])

    def is_cut_off(*_: Any, **__: Any) -> Any:
        now[0] += 3600
        raise ConnectionError("the connection is gone")

    monkeypatch.setattr(ScriptedAdapter, "generate", is_cut_off)
    result = run(folder.request(_ASKS, time="59m"))
    assert result.limit == "time"
    assert "connection" not in json.dumps(result.state["prime"])


def test_a_run_without_limits_has_no_thread_more(folder: _Folder) -> None:
    result = run(folder.request(_ASKS))
    assert result.ok and result.limit is None
    assert folder.threads and not any(_LIMIT_THREAD in names for names in folder.threads)
    settings = result.state["runtime"]["effective_settings"]
    assert "limits" not in settings["runtime"]
    assert not [key for key in settings["sources"] if key.startswith("limits")]

    folder.threads.clear()
    assert run(folder.request(_ASKS, tokens=500)).ok
    assert any(_LIMIT_THREAD in names for names in folder.threads)
    assert _LIMIT_THREAD not in {thread.name for thread in threading.enumerate()}


def test_a_dry_run_has_no_limit(folder: _Folder) -> None:
    result = run(replace(folder.request(_ASKS, tokens=1, time="1s"), dry_run=True))
    assert result.ok
    assert not any(_LIMIT_THREAD in names for names in folder.threads)


def _cof(*args: str) -> tuple[int, str]:
    result = CliRunner().invoke(app, [*args])
    text = re.sub(r"\x1b\[[0-9;]*m", "", result.output)
    return result.exit_code, " ".join(text.split())


def test_check_says_what_is_wrong_with_the_limits(tmp_path: Path) -> None:
    document = tmp_path / "doc.yml"
    document.write_text("runtime: {limits: {token: 5, time: 30}}\neffects: []\n", encoding="utf-8")
    config = tmp_path / "config.json"
    config.write_text('{"runtime": {"limits": {"cost_usd": "2"}}}', encoding="utf-8")
    code, output = _cof("check", str(document), "--config", str(config))
    assert code == 1
    assert (
        "runtime.limits.token of the document isn't a limit; the limits are time, tokens, "
        "cost_usd. Did you mean 'tokens'?" in output
    )
    assert "runtime.limits.time of the document must be a duration with its unit" in output
    assert "runtime.limits.cost_usd of the config must be a number above 0, got '2'." in output


def test_the_stash_has_limits_only_if_some_were_given(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setenv("HOME", str(tmp_path))
    document = tmp_path / "doc.yml"
    document.write_text("effects: [{type: yield, name: a, template: x}]\n", encoding="utf-8")

    def stashed(*options: str) -> dict[str, Any]:
        code, output = _cof("run", str(document), *options)
        assert code == 0, output
        (stash,) = tmp_path.rglob("last-run.json")
        args = json.loads(stash.read_text(encoding="utf-8"))
        return args.get("args", args)

    assert "limits" not in stashed()
    assert stashed("--max-cost", "2", "--max-time", "5m")["limits"] == {
        "time": "5m", "cost_usd": 2.0
    }
