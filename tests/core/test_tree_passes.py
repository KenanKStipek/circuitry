"""The passes of a loop with ``flow: tree`` that a later run keeps (#1221).

What a whole run does with them is in ``tests/conformance/test_tree_loop_*.py``.
"""

from __future__ import annotations

import json
import threading
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from typing import Any

import pytest
import yaml

from circuitry.cli.runtime_shim import RunRequest, RunResult, run
from circuitry.core import dynamic, loop
from circuitry.core.saved_state import dumps_saved_state
from circuitry.core.tree_passes import item_digest


@pytest.mark.parametrize(
    ("item", "digest"),
    [
        ("a.txt", "3e85a3efed13c615"),
        (1, "6b86b273ff34fce1"),
        (1.0, "d0ff5974b6aa52cf"),
        (2**70, "acd0f1dd559f310f"),
        (5e-324, "c46e7ca1be4c8734"),
        (float("nan"), "d5b592c05dc25b50"),
        ("é \U0001f600\u2028\x7f", "c8a7d1fcea465d8d"),
        ({"b": [None, True], "a": {"é": {}, "z": []}}, "41bd48232ab7aa6c"),
    ],
)
def test_the_digest_of_an_item(item: Any, digest: str) -> None:
    """electricity's ``tree_passes.rs`` has the same table."""
    assert item_digest(item) == digest


def test_the_digest_does_not_depend_on_the_order_of_keys() -> None:
    assert item_digest([{"b": 1, "a": 2}]) == item_digest([{"a": 2, "b": 1}])


def test_an_item_that_is_no_json_has_no_digest() -> None:
    itself: list[Any] = []
    itself.append(itself)
    assert item_digest(itself) is None


def _run(folder: Path, state: dict[str, Any], *, resume: bool = False) -> RunResult:
    return run(
        RunRequest(
            orchestration_path=folder / "doc.yml", state_path=None, out_path=None, dry_run=False,
            validate_only=False, initial_state=state, resume=resume,
        )
    )  # fmt: skip


class _Interrupted(ThreadPoolExecutor):
    """The signal comes when all that ran in it has ended."""

    def shutdown(self, wait: bool = True, *, cancel_futures: bool = False) -> None:
        super().shutdown(wait, cancel_futures=cancel_futures)
        if not cancel_futures:
            raise KeyboardInterrupt


def test_a_signal_between_the_last_pass_and_the_end_of_the_loop(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """The state says that the passes have finished, so it has what they did."""
    step = {"type": "yield", "name": "it", "template": "{{file}}"}
    files = {"type": "loop", "name": "files", "flow": "tree", "each": {"in": "input.files", "as": "file"}, "body": [step]}
    (tmp_path / "doc.yml").write_text(yaml.safe_dump({"effects": [files]}))

    with monkeypatch.context() as patched:
        patched.setattr(loop, "ThreadPoolExecutor", _Interrupted)
        first = _run(tmp_path, {"input": {"files": ["a", "b"]}})
    assert first.interrupted
    saved = json.loads(dumps_saved_state(first.state))
    node = saved["prime"]["files"]
    assert node["meta"]["finished_passes"] == [0, 1]
    assert [node[f"iter_{i}"]["it"]["value"] for i in range(2)] == ["a", "b"]

    second = _run(tmp_path, saved, resume=True)
    assert second.ok, second.error
    assert second.state["prime"]["files"]["last"]["it"]["value"] == "b"


def test_a_signal_between_the_last_branch_and_the_end_of_the_group(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    branches = [{"type": "yield", "name": name, "template": name} for name in ("a", "b")]
    group = {"type": "dynamic", "name": "both", "flow": "tree", "effects": branches}
    (tmp_path / "doc.yml").write_text(yaml.safe_dump({"effects": [group]}))
    with monkeypatch.context() as patched:
        patched.setattr(dynamic, "ThreadPoolExecutor", _Interrupted)
        first = _run(tmp_path, {})
    assert first.interrupted
    node = first.state["prime"]["both"]
    assert node["meta"]["error"] == "Interrupted (Ctrl-C/SIGINT)"
    assert [node[name]["value"] for name in ("a", "b")] == ["a", "b"]


def test_a_cut_off_branch_is_not_taken_for_a_later_one_with_a_step_of_its_name(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Also if the thread of the later branch was the first to get to its step."""

    def step(script: str) -> dict[str, Any]:
        params = {"command": "sh", "allowed_commands": ["sh"], "args": ["-c", script]}
        return {"type": "tool", "name": "same", "provider": "shell", "params": params}

    fails_once = step("echo first >> log; test -e again")
    later = {"type": "if", "if": {"mode": "cel", "expr": "true"}, "then": [step("echo later >> log")]}
    group = {"type": "dynamic", "name": "both", "flow": "tree", "effects": [fails_once, later]}
    (tmp_path / "doc.yml").write_text(yaml.safe_dump({"effects": [group]}))
    monkeypatch.chdir(tmp_path)
    later_has_ended = threading.Event()
    execute_branch = dynamic.DynamicRuntime._execute_branch

    def in_the_other_order(self: Any, effect: Any, **given: Any) -> None:
        if given["index"] == 0:
            assert later_has_ended.wait(30), "the later branch never ended"
        try:
            execute_branch(self, effect, **given)
        finally:
            if given["index"] == 1:
                later_has_ended.set()

    with monkeypatch.context() as patched:
        patched.setattr(dynamic, "ThreadPoolExecutor", _Interrupted)
        patched.setattr(dynamic.DynamicRuntime, "_execute_branch", in_the_other_order)
        first = _run(tmp_path, {})
    assert first.interrupted
    assert (tmp_path / "log").read_text().split() == ["later", "first"]

    (tmp_path / "again").touch()
    second = _run(tmp_path, json.loads(dumps_saved_state(first.state)), resume=True)
    assert second.ok, second.error
    assert (tmp_path / "log").read_text().split() == ["later", "first", "first"]
