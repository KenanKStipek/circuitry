"""A run from a step of an earlier one, with other inputs, settings or a profile than that one
had (#1106): the step has to run, or the run ends with an error, and what is reused stays."""

from __future__ import annotations

import tracemalloc
from pathlib import Path
from typing import Any

import pytest
from run_from_cases import (
    CHAIN,
    CHILD_THAT_FAILS,
    FAILED_CHILD,
    ONE_FAILS,
    saved,
    start,
)

EACH = """
effects:
  - type: dynamic
    name: g
    on_error: continue
    effects:
      - type: loop
        name: l
        on_error: continue
        max_iterations: 60
        each: {in: input.files, as: file}
        body:
          - {type: prompt, name: a, template: "a {{file}}"}
          - {type: prompt, name: b, template: "b {{file}}"}
      - {type: prompt, name: y, template: "y"}
  - {type: prompt, name: z, template: "z"}
"""
UNNAMED = EACH.replace("        name: l\n", "")
TREE = EACH.replace("        max_iterations", "        flow: tree\n        max_iterations")
WHILE = EACH.replace(
    "each: {in: input.files, as: file}", 'while: {mode: cel, expr: "state.iter.count < 3"}'
)
P, PQR = {"input": {"files": ["p"]}}, {"input": {"files": ["p", "q", "r"]}}


@pytest.mark.parametrize(
    ("document", "step", "change", "sentence"),
    [
        (EACH, "l.iter_2.b", P, "There is no pass 2 of prime.g.l any more. It has 1 now."),
        (TREE, "l.iter_2.b", P, "There is no pass 2 of prime.g.l any more. It has 1 now."),
        (
            UNNAMED,
            "b",
            P,
            "There is no pass 2 of the loop without a name in prime.g any more. It has 1 now.",
        ),
        (
            EACH,
            "l.iter_0.b",
            {"input": {"files": []}},
            "There is no pass 0 of prime.g.l any more. It has 0 now.",
        ),
        (
            EACH,
            "l.iter_0.b",
            {"input": {}},
            (
                "There is no pass 0 of prime.g.l any more. It has 0 now: path 'input.files' "
                "resolved to None at segment 'files'."
            ),
        ),
        (
            EACH,
            "l.iter_1.b",
            {"input": {"files": ["p"] * 61}},
            (
                "There is no pass 1 of prime.g.l any more. It has 0 now: each loop 'l' "
                "(input.files): collection has 61 items but max_iterations is 60 — raise "
                "max_iterations, bound the collection, or set each.truncate: true to process "
                "the first 60 and record the rest as unvisited."
            ),
        ),
        (
            EACH.replace("as: file}", "as: file, truncate: true}"),
            "l.iter_2.b",
            2,
            "There is no pass 2 of prime.g.l any more. It has 2 now.",
        ),
        (
            WHILE,
            "l.iter_2.b",
            2,
            "There is no pass 2 of prime.g.l any more. max_iterations is 2 now.",
        ),
    ],
    ids=[
        "each", "tree", "without a name", "nothing", "no list", "too many", "truncated", "while",
    ],
)  # fmt: skip
@pytest.mark.parametrize("option", ["from_path", "set_values"])
def test_a_pass_that_is_not_there_any_more_ends_the_run(
    tmp_path: Path, document: str, step: str, change: Any, sentence: str, option: str
) -> None:
    """The loop and the group around it pass over what fails, but not this."""
    whole, _ = start(tmp_path, document, PQR)
    assert whole.ok, whole.error
    state = saved(whole)
    if isinstance(change, int):
        document = document.replace("max_iterations: 60", f"max_iterations: {change}")
    else:
        state.update(change)
    path = f"prime.g.{step}"
    how: dict[str, Any] = {option: path if option == "from_path" else ((path, "mine"),)}
    again, asked = start(tmp_path, document, state, **how)
    assert again.error == sentence
    assert asked.asked == []


def test_a_pass_that_is_still_there_runs(tmp_path: Path) -> None:
    whole, _ = start(tmp_path, EACH, PQR)
    fewer = {**saved(whole), "input": {"files": ["p", "q"]}}
    again, now = start(tmp_path, EACH, fewer, from_path="prime.g.l.iter_1.b")
    assert again.ok, again.error
    assert now.asked == ["b q", "y", "z"]


def test_a_number_in_the_state_makes_no_list(tmp_path: Path) -> None:
    """The record of a loop without a name can come from somebody else."""
    whole, _ = start(tmp_path, UNNAMED, PQR)
    for number in ("pass", "passes"):
        state = saved(whole)
        record = state["prime"]["g"]["meta"]["unnamed"]["0"]
        record[number] = 2**31
        tracemalloc.start()
        try:
            again, _ = start(tmp_path, UNNAMED, state, from_path="prime.g.b")
            _, most = tracemalloc.get_traced_memory()
        finally:
            tracemalloc.stop()
        assert most < 100_000_000
        if number == "pass":
            assert str(again.error).startswith(f"There is no pass {2**31} of the loop")
        else:
            assert again.ok, again.error
            assert saved(again)["prime"]["g"]["meta"]["unnamed"]["0"]["passes"] == 3
    for number in (True, -1, "2", 2.0, 2**40, None):
        state = saved(whole)
        state["prime"]["g"]["meta"]["unnamed"]["0"]["pass"] = number
        again, asked = start(tmp_path, UNNAMED, state, from_path="prime.g.b")
        assert "doesn't say which pass" in str(again.error), number
        assert asked.asked == []
    state = saved(whole)
    state["prime"]["g"]["meta"]["unnamed"]["0"]["passes"] = "many"
    again, _ = start(tmp_path, UNNAMED, state, from_path="prime.g.b")
    assert again.ok, again.error


GROUPS = """
effects:
  - {type: prompt, name: a, template: "a"}
  - type: if
    name: gate
    if: {mode: cel, expr: "true"}
    then:
      - {type: prompt, name: a, template: "in the if {{a.value}}"}
      - {type: prompt, name: b, template: "b {{a.value}}"}
  - type: loop
    name: l
    max_iterations: 1
    each: {in: input.files, as: file, truncate: true}
    body:
      - {type: prompt, name: a, template: "in the loop"}
      - {type: prompt, name: b, template: "b {{a.value}}"}
  - type: dynamic
    name: t
    flow: tree
    effects:
      - {type: prompt, name: a, template: "in the tree"}
      - {type: prompt, name: b, template: "b"}
  - {type: prompt, name: z, template: "z {{prime.a.value}} {{prime.t.a.value}}"}
"""


@pytest.mark.parametrize(
    ("document", "disabled", "step"),
    [
        (CHAIN, "a", "prime.b"),
        (GROUPS, "gate.a", "prime.gate.b"),
        (GROUPS, "l.a", "prime.l.iter_0.b"),
        (GROUPS, "t.a", "prime.t.b"),
        (GROUPS, "gate", "prime.l.iter_0.b"),
    ],
)
def test_a_profile_that_disables_a_step_leaves_what_is_reused(
    tmp_path: Path, document: str, disabled: str, step: str
) -> None:
    whole, _ = start(tmp_path, document)
    profile = {"name": "off", "content": {"effects": {disabled: {"enabled": False}}}}
    plain, asked = start(tmp_path, document, saved(whole), from_path=step)
    again, now = start(tmp_path, document, saved(whole), from_path=step, profile_record=profile)
    assert again.ok, again.error
    assert now.asked == asked.asked
    assert again.reused_steps == plain.reused_steps
    node, then = saved(again)["prime"], saved(whole)["prime"]
    for part in disabled.split("."):
        node, then = (n.get(part) or n["iter_0"][part] for n in (node, then))
    assert node == then


def test_the_steps_that_a_failed_child_shows_are_its_own(tmp_path: Path) -> None:
    """In a loop without a name, those of the pass before are under the same node."""
    (tmp_path / "child.yml").write_text(CHILD_THAT_FAILS, encoding="utf-8")
    inputs = {"input": {"files": ONE_FAILS}}
    for recorded in (False, True):
        document = FAILED_CHILD
        if recorded:
            document = "runtime: {state: {record_children: true}}" + document
        whole, asked = start(tmp_path, document, inputs)
        assert whole.ok, whole.error
        assert asked.asked == ["a p", "b <a p> ", "a q", "b <a q> FAIL", "z"]
        child = saved(whole)["prime"]["child"]
        assert child["meta"]["error"]
        assert ("a" in child) == recorded
        again, now = start(tmp_path, document, saved(whole), from_path="prime.child.b")
        if recorded:
            assert again.ok, again.error
            assert now.asked == asked.asked[3:]
        else:
            assert "The state has no steps of what prime.child ran." in str(again.error)
            assert now.asked == []


def test_no_start_in_a_child_that_was_refused_before_its_first_step(tmp_path: Path) -> None:
    child = CHILD_THAT_FAILS.replace("mood: {type: string}", "mood: {type: integer}")
    (tmp_path / "child.yml").write_text(child, encoding="utf-8")
    inputs = {"input": {"files": [{"name": "p", "mood": 1}, {"name": "q", "mood": "none"}]}}
    whole, asked = start(tmp_path, FAILED_CHILD, inputs)
    assert whole.ok, whole.error
    assert asked.asked == ["a p", "b <a p> 1", "z"]
    path = "prime.child.b"
    again, now = start(tmp_path, FAILED_CHILD, saved(whole), from_path=path)
    assert again.error == (
        f"--from {path}: prime.child failed before its first step. Start at prime.child."
    )
    assert now.asked == []
