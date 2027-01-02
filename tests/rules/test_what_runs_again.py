"""Each way in which a step is tried again or a loop runs, in each kind of container, for a
rule that names the step and for one with its path (#1318)."""

from __future__ import annotations

from collections.abc import Callable, Iterator
from itertools import product
from typing import Any

import pytest

from circuitry.rules.proof import BROKEN, HOLDS

from .test_proof import group, loop, say, step, tree, when

AGAIN = {"retries": {"max_attempts": 2, "backoff_ms": 0}}
TOOL = step("s")
PROMPT = {"type": "prompt", "name": "s", "template": "x"}
INLINE = {"type": "use", "name": "s", "inline": "effects: [{type: yield, name: y, template: x}]"}
OPEN = {"type": "use", "name": "s", "inline": "{{{input.text}}}"}
OTHER = {"type": "yield", "name": "o", "template": "x"}
TWICE = {"default_prompt_retries": 2}
CAN_PLAN = {"complexity": {"scoring": {"enabled": True}, "decomposition": {"enabled": True}}}
CONTAINERS: dict[str, Callable[[Any], list[Any]]] = {
    "root": lambda one: [one],
    "group": lambda one: [group("g", one)],
    "tree": lambda one: [tree("g", one, OTHER)],
    "if": lambda one: [when(None, one, name="g")],
    "finally": lambda one: [group("g", OTHER, **{"finally": [one]})],
}


def _paths(effects: list[Any], above: tuple[str, ...] = ()) -> Iterator[str]:
    for effect in effects:
        here = (*above, effect["name"]) if "name" in effect else above
        if "name" in effect:
            yield ".".join(here)
        for key in ("effects", "body", "then", "else", "finally"):
            yield from _paths(effect.get(key) or [], here)


def _results(effects: list[Any], most: int, **keys: Any) -> set[str]:
    """Of a rule with the name of the step, and of one with its path."""
    path = next(path for path in _paths(effects) if path.rpartition(".")[2] == "s")
    return {say(effects, {"step": each, "at_most": most}, **keys).result for each in ("s", path)}


@pytest.mark.parametrize("container", CONTAINERS)
def test_a_step_that_can_be_tried_again_is_never_said_to_run_once(container: str) -> None:
    put = CONTAINERS[container]
    for one in (TOOL, PROMPT, INLINE, OPEN):
        # A `use` is only tried again for sure if its document can fail.
        assert HOLDS not in _results(put({**one, **AGAIN}), 1), one
    for runtime in (TWICE, {**TWICE, **CAN_PLAN}):
        assert HOLDS not in _results(put(PROMPT), 1, runtime=runtime), runtime
    assert HOLDS not in _results(put({**PROMPT, **AGAIN}), 1, runtime=CAN_PLAN)
    assert _results(put(TOOL), 1) == _results(put(PROMPT), 1) == {HOLDS}


@pytest.mark.parametrize(
    "how",
    [
        {"each": {"in": "input.l", "as": "i"}},
        {"while": {"mode": "model", "template": "x"}},
        {"while": {"mode": "cel", "expr": "state.input.text != 'a'"}},
    ],
    ids=["each", "while by a model", "while by an expression"],
)
def test_the_passes_of_a_loop_are_counted_however_it_runs(how: dict[str, Any]) -> None:
    for flow, name, on_error in product(("chain", "tree"), ("g", None), ("fail", "break", "continue")):
        keys = {**({"name": name} if name else {}), **how, "flow": flow, "on_error": on_error}
        runs = loop(step("s", on_error="skip"), max_iterations=3, **keys)
        assert HOLDS not in _results([runs], 2), keys
        assert _results([runs], 3) == {HOLDS}, keys
        if how.get("while", {}).get("mode") == "model" and on_error == "fail":
            # The question can fail after a pass, and then nothing comes behind the loop.
            after = {"type": "yield", "name": "after", "template": "x"}
            rule = {"step": "after", "always_after": "s"}
            assert say([runs, after], rule).result == BROKEN, keys
