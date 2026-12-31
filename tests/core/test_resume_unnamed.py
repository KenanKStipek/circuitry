"""`cof run --resume` after an `if` or a loop without a name (#1116).

Such an effect has no node of its own. What it decided and whether it
finished is in ``meta.unnamed`` of the group it is in, under its place there;
a pass of a named loop has no ``meta``, so its records are in the loop's.
"""

from __future__ import annotations

import json
import time
from pathlib import Path
from typing import Any

import pytest
import yaml

from circuitry.adapters.base import GenerateResult
from circuitry.cli.runtime_shim import RunRequest, RunResult, run
from circuitry.core.compiler import compile_orchestration
from circuitry.core.dynamic import DynamicRuntime
from circuitry.core.resume import effect_completed_ok
from circuitry.core.saved_state import dumps_saved_state
from circuitry.core.store import Store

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


def _fail_then_resume(
    tmp_path: Path, effects: list[Any], failing: str, adapter: _Adapter | None = None
) -> list[str]:
    path = _document(tmp_path, effects)
    adapter = adapter or _Adapter()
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


def _in_a_tree(*branches: Any) -> dict[str, Any]:
    return {"type": "dynamic", "name": "group", "flow": "tree", "effects": list(branches)}


def test_an_unfinished_unnamed_if_in_a_tree_continues_where_it_stopped(tmp_path: Path) -> None:
    inner = _if(YES, [_prompt("b"), _prompt("c")])
    group = _in_a_tree(_if(YES, [_prompt("a"), inner, _prompt("d")]), _prompt("e"))
    assert _fail_then_resume(tmp_path, [group], "c") == ["c", "d"]


class _Slow(_Adapter):
    """The prompt *slow* takes long enough for all other branches to begin."""

    def __init__(self, slow: str) -> None:
        super().__init__()
        self._slow = slow

    def generate(self, *, model: str, prompt: str, timeout_seconds: int = 120) -> GenerateResult:
        if prompt == self._slow:
            time.sleep(0.3)
        return super().generate(model=model, prompt=prompt, timeout_seconds=timeout_seconds)


_SHARED = {
    "in an if": ([_if(YES, [_prompt("a"), _prompt("b")]), _prompt("b", "other")], "a", ["a", "b", "other"]),
    "in two": ([_if(YES, [_prompt("a"), _prompt("b")]), _if(YES, [_prompt("a", "other")])], "b", ["a", "b", "other"]),
    "in a loop": ([_each([_prompt("b", "b{{item}}")]), _prompt("b", "other")], "other", ["b0", "b1", "other"]),
    "in the else": ([_if(YES, [_prompt("a")], [_prompt("b")]), _prompt("b", "other")], "other", ["a", "other"]),
}


@pytest.mark.parametrize("slow", ["first", "last", "none"])
@pytest.mark.parametrize("what", _SHARED)
def test_branches_that_share_a_name_begin_again_and_no_other_one(tmp_path: Path, what: str, slow: str) -> None:
    """Also one of them that had finished, whichever of them wrote last."""
    branches, fails, again = _SHARED[what]
    adapter = _Slow({"first": again[0], "last": again[-1]}.get(slow, "none"))
    group = _in_a_tree(_prompt("own"), *branches, _if(YES, [_prompt("c")]))
    assert sorted(_fail_then_resume(tmp_path, [group], fails, adapter)) == again


@pytest.mark.parametrize("kind", ["if", "chain loop", "tree loop"])
def test_the_last_step_is_handed_over_before_the_record_says_that_it_is_done(kind: str) -> None:
    """In a tree the record is in a dict of all branches, and each of them can hand it over
    at any time. A state that has it as done has to have its steps as done, too."""
    body = [_prompt("b")]
    effect = _if(YES, body) if kind == "if" else _each(body, flow=kind.split()[0])
    seen: list[tuple[bool, bool]] = []

    def on_write(state: dict[str, Any]) -> None:
        group = state["prime"].get("group", {})
        record = group.get("meta", {}).get("unnamed", {}).get("0", {})
        # The loop's second pass; an `if` has only the first.
        step = group.get("b", {})
        is_last = kind == "if" or step.get("value") == "ok:b-1"
        seen.append((is_last and effect_completed_ok(step), bool(record.get("completed_at"))))

    if kind != "if":
        body[0]["template"] = "b-{{item}}"
    root = compile_orchestration(orch={"effects": [_in_a_tree(effect)]}, root_name="prime")
    store = Store(state={"input": {"items": ["0", "1"]}}, on_write=on_write)
    DynamicRuntime(root, adapter=_Adapter(), model="m").execute(store=store)
    assert (True, False) in seen
    assert seen[-1] == (True, True)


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
