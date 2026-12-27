"""`cof run --resume` after an `if` or a loop without a name (#1116).

Such an effect has no node of its own. What it decided and whether it
finished is in ``meta.unnamed`` of the group it is in, under its place there;
a pass of a named loop has no ``meta``, so its records are in the loop's.
"""

from __future__ import annotations

import json
from pathlib import Path
from typing import Any

import yaml

from circuitry.adapters.base import GenerateResult
from circuitry.cli.runtime_shim import RunRequest, RunResult, run
from circuitry.core.saved_state import dumps_saved_state

YES = {"mode": "cel", "expr": "true"}
NO = {"mode": "cel", "expr": "false"}


class _Adapter:
    name = "scripted"

    def __init__(self) -> None:
        self.calls: list[str] = []
        self.fail: set[str] = set()

    def generate(
        self, *, model: str, prompt: str, timeout_seconds: int = 120
    ) -> GenerateResult:
        self.calls.append(prompt)
        if prompt in self.fail:
            raise RuntimeError(f"boom: {prompt}")
        return GenerateResult(text=f"ok:{prompt}", raw={})


def _prompt(name: str, template: str | None = None) -> dict[str, Any]:
    return {"type": "prompt", "name": name, "template": template or name}


def _if(condition: dict[str, Any], then: list[Any], other: list[Any] | None = None) -> dict[str, Any]:
    effect: dict[str, Any] = {"type": "if", "if": condition, "then": then}
    if other is not None:
        effect["else"] = other
    return effect


def _each(body: list[Any], **extra: Any) -> dict[str, Any]:
    return {"type": "loop", "each": {"in": "input.items", "as": "item"}, "body": body, **extra}


def _document(tmp_path: Path, effects: list[Any]) -> Path:
    path = tmp_path / "doc.yml"
    path.write_text(yaml.safe_dump({"effects": effects}, sort_keys=False), encoding="utf-8")
    return path


def _run(
    path: Path,
    adapter: _Adapter,
    *,
    saved: dict[str, Any] | None = None,
) -> tuple[RunResult, list[str]]:
    before = len(adapter.calls)
    result = run(
        RunRequest(
            orchestration_path=path,
            state_path=None,
            out_path=None,
            dry_run=False,
            validate_only=False,
            adapter=adapter,
            initial_state=saved if saved is not None else {"input": {"items": ["0", "1"]}},
            resume=saved is not None,
        )
    )
    return result, adapter.calls[before:]


def _saved(result: RunResult) -> dict[str, Any]:
    loaded: dict[str, Any] = json.loads(dumps_saved_state(result.state))
    return loaded


def _fail_then_resume(tmp_path: Path, effects: list[Any], failing: str) -> list[str]:
    path = _document(tmp_path, effects)
    adapter = _Adapter()
    adapter.fail = {failing}
    first, _ = _run(path, adapter)
    assert first.ok is False
    adapter.fail = set()
    second, calls = _run(path, adapter, saved=_saved(first))
    assert second.ok is True, second.error
    return calls


def test_what_comes_after_a_finished_unnamed_if_is_kept(tmp_path: Path) -> None:
    effects = [_prompt("a"), _if(YES, [_prompt("b")]), _prompt("c"), _prompt("d")]
    assert _fail_then_resume(tmp_path, effects, "d") == ["d"]


def test_an_unnamed_if_that_took_no_branch_counts_as_finished(tmp_path: Path) -> None:
    effects = [_if(NO, [_prompt("b")]), _prompt("c"), _prompt("d")]
    assert _fail_then_resume(tmp_path, effects, "d") == ["d"]


def test_what_comes_after_a_finished_unnamed_loop_is_kept(tmp_path: Path) -> None:
    effects = [_each([_prompt("b", "b-{{item}}")]), _prompt("c"), _prompt("d")]
    assert _fail_then_resume(tmp_path, effects, "d") == ["d"]


def test_an_unnamed_if_in_an_unnamed_if_continues_where_it_stopped(tmp_path: Path) -> None:
    inner = _if(YES, [_prompt("b"), _prompt("c"), _prompt("d")])
    effects = [_if(YES, [_if(NO, [_prompt("x")]), inner, _prompt("e")])]
    assert _fail_then_resume(tmp_path, effects, "c") == ["c", "d", "e"]


def test_a_finished_unnamed_if_in_a_pass_of_a_named_loop_is_kept(tmp_path: Path) -> None:
    body = [_if(YES, [_prompt("b", "b-{{item}}")]), _prompt("c", "c-{{item}}")]
    effects = [_each(body, name="passes")]
    assert _fail_then_resume(tmp_path, effects, "c-1") == ["c-1"]


def test_a_pass_has_no_meta_of_its_own(tmp_path: Path) -> None:
    effects = [_each([_if(YES, [_prompt("b")])], name="passes")]
    result, _ = _run(_document(tmp_path, effects), _Adapter())
    passes = result.state["prime"]["passes"]
    assert set(passes["iter_0"]) == {"b"}
    assert set(passes["meta"]["unnamed"]) == {"iter_0.0", "iter_1.0"}


def test_a_finished_unnamed_if_in_a_tree_is_kept(tmp_path: Path) -> None:
    group = {
        "type": "dynamic",
        "name": "group",
        "flow": "tree",
        "effects": [_if(YES, [_prompt("b")]), _prompt("c")],
    }
    assert _fail_then_resume(tmp_path, [group], "c") == ["c"]


def test_the_record_says_what_was_decided(tmp_path: Path) -> None:
    effects = [
        _if(NO, [_prompt("a")], [_prompt("b")]),
        _each([_prompt("c"), _if(YES, [_prompt("d")])]),
    ]
    result, _ = _run(_document(tmp_path, effects), _Adapter())
    records = result.state["prime"]["meta"]["unnamed"]
    for record in records.values():
        assert record.pop("completed_at")
    assert records == {
        "0": {"type": "if", "steps": ["a", "b"], "branch": "else", "error": None},
        "1": {"type": "loop", "steps": ["c", "d"], "passes": 2, "pass": 1, "error": None, "n": 4},
        "1.body.1": {"type": "if", "steps": ["d"], "branch": "then", "error": None},
    }


def test_a_record_of_something_else_at_the_same_place_does_not_count(tmp_path: Path) -> None:
    """As with `--force` after an edit: the loop that now stands where another
    one finished has never run."""
    first_loop, other_loop = _each([_prompt("b")]), _each([_prompt("c")])
    adapter = _Adapter()
    adapter.fail = {"c"}
    first, _ = _run(_document(tmp_path, [first_loop, other_loop]), adapter)
    adapter.fail = set()

    swapped = _document(tmp_path, [other_loop, first_loop])
    second, calls = _run(swapped, adapter, saved=_saved(first))
    assert second.ok is True, second.error
    assert calls == ["c", "c", "b", "b"]


def test_a_step_before_an_unnamed_loop_moves_it_away_from_its_record(tmp_path: Path) -> None:
    loops = [_each([_prompt("b")]), _each([_prompt("c")]), _prompt("d")]
    adapter = _Adapter()
    adapter.fail = {"d"}
    first, _ = _run(_document(tmp_path, loops), adapter)
    adapter.fail = set()

    moved = _document(tmp_path, [_prompt("new"), *loops])
    second, calls = _run(moved, adapter, saved=_saved(first))
    assert second.ok is True, second.error
    assert calls == ["new", "b", "b", "c", "c", "d"]


def test_a_state_without_records_is_resumed_as_before(tmp_path: Path) -> None:
    path = _document(tmp_path, [_prompt("a"), _if(YES, [_prompt("b")]), _prompt("c")])
    adapter = _Adapter()
    adapter.fail = {"c"}
    first, _ = _run(path, adapter)
    adapter.fail = set()
    saved = _saved(first)
    del saved["prime"]["meta"]["unnamed"]
    second, calls = _run(path, adapter, saved=saved)
    assert second.ok is True, second.error
    assert calls == ["b", "c"]
