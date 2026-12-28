"""``--from``, ``--set`` and ``--until`` where steps run at the same time, and where a step
that the state has a node of is one that the run got to only in an earlier pass (#1106).
"""

from __future__ import annotations

from pathlib import Path
from typing import Any

import pytest
from run_from_cases import FAILED_PASS, ONE_FAILS, saved, start

TREE_LOOP_AFTER_A_STEP = """
effects:
  - {type: prompt, name: a, template: "a"}
  - {type: prompt, name: b, template: "b"}
  - type: loop
    flow: tree
    max_concurrency: 1
    max_iterations: 3
    each: {in: input.files, as: file}
    body:
      - {type: prompt, name: c, template: "c {{file}} {{a.value}}"}
      - {type: if, if: {mode: cel, expr: "false"}, then: [{type: prompt, name: a, template: "never"}]}
      - {type: if, if: {mode: cel, expr: "true"}, then: [{type: prompt, name: b, template: "b {{file}}"}]}
  - {type: prompt, name: z, template: "z {{a.value}} {{b.value}}"}
"""
TREE_IN_A_LOOP = """
effects:
  - type: loop
    max_iterations: 3
    each: {in: input.files, as: file}
    body:
      - type: dynamic
        name: g
        flow: tree
        max_concurrency: 1
        effects:
          - {type: prompt, name: a, template: "a {{file}} {{prime.g.b.value}}"}
          - {type: prompt, name: b, template: "b {{file}}"}
      - type: loop
        name: l
        flow: tree
        max_concurrency: 1
        max_iterations: 3
        each: {in: input.two, as: n}
        body: [{type: prompt, name: c, template: "c {{file}} {{n}}"}]
  - {type: prompt, name: z, template: "z"}
"""
ONE_NAME_IN_TWO_BRANCHES = """
effects:
  - type: dynamic
    name: g
    flow: tree
    max_concurrency: 1
    effects:
      - {type: if, if: {mode: cel, expr: "true"}, then: [{type: prompt, name: check, template: "one"}]}
      - type: if
        if: {mode: cel, expr: "true"}
        then:
          - {type: prompt, name: check, template: "two"}
          - {type: prompt, name: fix, template: "fix {{check.value}}"}
  - {type: prompt, name: z, template: "z"}
"""
RESTART = """
effects:
  - type: dynamic
    name: g
    resume: restart
    effects:
      - {type: prompt, name: a, template: "a"}
      - {type: dynamic, name: inner, effects: [{type: prompt, name: b, template: "b"}]}
"""
BRANCH_THAT_FAILED = """
effects:
  - type: dynamic
    name: g
    flow: tree
    max_concurrency: 1
    effects:
      - {type: prompt, name: a, template: "FAIL a", on_error: skip}
      - {type: prompt, name: b, template: "{{input.x}} b"}
      - {type: prompt, name: c, template: "c"}
"""
LATER_PASS = """
effects:
  - type: loop
    max_iterations: 3
    each: {in: input.files, as: file}
    body:
      - type: loop
        name: tries
        max_iterations: 3
        each: {in: input.two, as: n}
        body: [{type: prompt, name: fix, template: "fix {{file}} {{n}}"}]
      - {type: if, if: {mode: cel, expr: "state.input.x == 'both'"}, then: [{type: prompt, name: a, template: "a"}]}
      - {type: prompt, name: b, template: "b {{file}}"}
"""
USE = """
runtime: {state: {record_children: true}}
effects:
  - type: use
    name: child
    inputs: {two: {from: input.two}}
    inline: |
      interface: {inputs: {two: {type: array}}, outputs: {}}
      effects:
        - {type: loop, max_iterations: 2, each: {in: input.two, as: n}, body: [{type: prompt, name: s, template: "s {{n}}"}]}
        - {type: prompt, name: t, template: "t {{s.value}}"}
"""


def state(x: str = "good") -> dict[str, Any]:
    return {"input": {"files": ["p", "q"], "two": ["0", "1"], "x": x}}


def whole_run(tmp_path: Path, text: str) -> tuple[dict[str, Any], list[str]]:
    whole, adapter = start(tmp_path, text, state())
    assert whole.ok, whole.error
    return saved(whole), adapter.asked


def test_a_tree_loop_without_a_name_only_notes_the_steps_that_it_got_to(tmp_path: Path) -> None:
    whole, asked = whole_run(tmp_path, TREE_LOOP_AFTER_A_STEP)
    meta = whole["prime"]["meta"]
    assert {name: (entry["by"], entry["n"]) for name, entry in meta["writes"].items()} == {
        "a": ("0", 1),
        "b": ("2", 4),
        "c": ("2", 3),
        "z": ("3", 5),
    }
    # Where the loop began. A run that starts in it goes back to that moment.
    assert meta["unnamed"]["2"]["n"] == 3
    for step, count in (("prime.a", 7), ("prime.b", 5), ("prime.c", 5)):
        again, now = start(tmp_path, TREE_LOOP_AFTER_A_STEP, whole, from_path=step)
        assert again.ok, again.error
        assert now.asked == asked[-count:], step
        assert (step == "prime.a") != any("starts again" in w for w in again.warnings)


@pytest.mark.parametrize("step", ["prime.g.b", "prime.l.iter_1.c"])
def test_a_tree_that_began_on_something_starts_again_as_a_whole(tmp_path: Path, step: str) -> None:
    whole, asked = whole_run(tmp_path, TREE_IN_A_LOOP)
    group = step[:7]
    again, now = start(tmp_path, TREE_IN_A_LOOP, whole, from_path=step)
    assert again.ok, again.error
    assert now.asked == (asked[-5:] if group == "prime.g" else asked[-3:])
    why = "its steps run at the same time, and began on what was left there before"
    assert f"{group} starts again from its first step, because {why}." in again.warnings
    refused, now = start(tmp_path, TREE_IN_A_LOOP, whole, set_values=((step, "mine"),))
    assert f"{group} would start again from its first step, because {why}" in str(refused.error)
    assert now.asked == []


def test_a_tree_is_entered_where_nothing_was_left_in_it(tmp_path: Path) -> None:
    broken, _ = start(tmp_path, TREE_IN_A_LOOP.replace('"b {{file}}"', '"{{input.x}} b {{file}}"'), state("FAIL"))
    healed = {**saved(broken), **state()}
    again, now = start(
        tmp_path, TREE_IN_A_LOOP.replace('"b {{file}}"', '"{{input.x}} b {{file}}"'), healed, from_path="prime.g.b"
    )
    assert again.ok, again.error
    assert now.asked[:2] == ["good b p", "c p 0"]
    assert not any("starts again" in warning for warning in again.warnings)


def test_a_tree_whose_branches_write_one_node_starts_again_as_a_whole(tmp_path: Path) -> None:
    whole, asked = whole_run(tmp_path, ONE_NAME_IN_TWO_BRANCHES)
    again, now = start(tmp_path, ONE_NAME_IN_TWO_BRANCHES, whole, from_path="prime.g.fix")
    assert again.ok, again.error
    assert now.asked == asked
    assert any("more than one of its branches writes 'check'" in w for w in again.warnings)
    root = "flow: tree\n" + ONE_NAME_IN_TWO_BRANCHES.partition("    effects:\n")[2].partition("  - {type: prompt, name: z")[0]
    root = root.replace("flow: tree\n", "flow: tree\neffects:\n").replace("\n      ", "\n  ").replace("effects:\n      ", "effects:\n  ")
    whole, _ = whole_run(tmp_path, root)
    refused, now = start(tmp_path, root, whole, from_path="prime.fix")
    assert "Run the document again." in str(refused.error)
    assert now.asked == []


@pytest.mark.parametrize(
    ("text", "step", "there"),
    [
        (RESTART, "prime.g.x", "There is no step 'x' in prime.g. The run got to: prime.g.a, prime.g.inner."),
        (RESTART, "prime.g.inner.x", "There is no step 'x' in prime.g.inner. The run got to: prime.g.inner.b."),
        (RESTART, "prime.g.a.x", "There is no step 'x' in prime.g.a."),
        (TREE_IN_A_LOOP, "prime.l.iter_2.c", "There is no step 'iter_2' in prime.l. The run got to: prime.l.iter_0, prime.l.iter_1."),
        (TREE_IN_A_LOOP, "prime.l.iter_1.x", "There is no step 'x' in prime.l.iter_1."),
        (TREE_LOOP_AFTER_A_STEP, "prime.c.x", "There is no step 'x' in prime.c."),
    ],
)  # fmt: skip
def test_a_step_has_to_be_in_the_group_that_starts_again(
    tmp_path: Path, text: str, step: str, there: str
) -> None:
    whole, _ = whole_run(tmp_path, text)
    refused, now = start(tmp_path, text, whole, from_path=step)
    assert there in str(refused.error)
    assert now.asked == []


def test_a_branch_whose_failure_was_passed_over_is_kept(tmp_path: Path) -> None:
    broken, _ = start(tmp_path, BRANCH_THAT_FAILED, state("FAIL"))
    healed = {**saved(broken), **state()}
    again, now = start(tmp_path, BRANCH_THAT_FAILED, healed, from_path="prime.g.b")
    assert again.ok, again.error
    assert now.asked == ["good b"]


def test_one_step_of_a_called_document_can_run_alone_again(tmp_path: Path) -> None:
    whole, asked = whole_run(tmp_path, USE)
    for step, expected in (("prime.child.s", asked[1:2]), ("prime.child.t", asked[2:])):
        alone, now = start(tmp_path, USE, whole, from_path=step, until_path=step)
        assert alone.ok, alone.error
        assert now.asked == expected
    refused, now = start(
        tmp_path, USE, whole, from_path="prime.child.t", until_path="prime.child.s"
    )
    assert "is reused and doesn't run" in str(refused.error)
    assert now.asked == []


def test_a_step_that_only_an_earlier_pass_got_to_is_refused(tmp_path: Path) -> None:
    ended_early, _ = start(
        tmp_path, LATER_PASS.replace("fix {{file}}", "{{file}}"), {"input": {"files": ["p", "FAIL"], "two": ["0", "1"], "x": "both"}}
    )
    text = LATER_PASS.replace("fix {{file}}", "{{file}}")
    healed = {**saved(ended_early), **state("both")}
    for step, why in (
        ("prime.b", "The run didn't get to prime.b again after prime.tries. Start there."),
        ("prime.tries.iter_1.fix", "There is no pass 'iter_1' in prime.tries. The run got to: prime.tries.iter_0."),
    ):
        refused, now = start(tmp_path, text, healed, from_path=step)
        assert why in str(refused.error)
        assert now.asked == []


@pytest.mark.parametrize(
    ("body", "step", "why"),
    [
        (
            "[{type: loop, EACH, body: [C]}, {type: dynamic, name: g, effects: [D]}]",
            "prime.g.d",
            "The run didn't get to prime.g again in the last pass of the loop without a name",
        ),
        (
            "[{type: if, if: YES, then: [C, D]}]",
            "prime.d",
            "The run never got to prime.d. The run got to: prime.c.",
        ),
    ],
    ids=["after its loop", "in the same if"],
)
def test_a_run_that_ended_in_a_later_pass_knows_what_is_from_the_one_before(
    tmp_path: Path, body: str, step: str, why: str
) -> None:
    text = f"""
effects:
  - {{type: prompt, name: a, template: "a"}}
  - type: loop
    max_iterations: 3
    each: {{in: input.files, as: file}}
    body: {body}
""".replace("YES", '{mode: cel, expr: "true"}')
    text = text.replace("EACH", "max_iterations: 1, each: {in: input.two, as: n, truncate: true}")
    for name in "cd":
        text = text.replace(
            name.upper(), f'{{type: prompt, name: {name}, template: "{name} {{{{file}}}}"}}'
        )
    whole, asked = whole_run(tmp_path, text)
    assert whole["prime"]["meta"]["unnamed"]["1"]["n"] == 4  # The last pass began with `c`.
    stopped, now = start(tmp_path, text, whole, from_path="prime.c", until_path="prime.c")
    assert stopped.ok, stopped.error
    assert now.asked == [asked[3]]
    refused, now = start(tmp_path, text, saved(stopped), from_path=step)
    assert why in str(refused.error)
    assert now.asked == []


def test_a_group_whose_beginning_the_state_no_longer_has_is_refused(tmp_path: Path) -> None:
    text = """
effects:
  - type: loop
    max_iterations: 3
    each: {in: input.files, as: file}
    body: [{type: dynamic, name: g, effects: [{type: prompt, name: a, template: "a {{file}} {{a.value}}"}]}]
  - {type: prompt, name: x, template: "x"}
  - type: if
    if: {mode: cel, expr: "true"}
    then: [{type: dynamic, name: g, effects: [{type: prompt, name: b, template: "b"}]}]
"""
    whole, _ = whole_run(tmp_path, text)
    # A run up to `x` takes back the second `g`. What the last pass of the loop found in
    # the first one was left out when the second one began.
    stopped, _ = start(tmp_path, text, whole, from_path="prime.x", until_path="prime.x")
    assert stopped.ok, stopped.error
    refused, now = start(tmp_path, text, saved(stopped), from_path="prime.g.a")
    assert "What was in prime.g when it began isn't in the state any more." in str(refused.error)
    assert now.asked == []


def test_until_a_step_that_only_one_of_two_groups_of_one_name_has(tmp_path: Path) -> None:
    text = """
effects:
  - type: if
    if: {mode: cel, expr: "false"}
    then: [{type: loop, name: g, max_iterations: 1, each: {in: input.two, as: n, truncate: true}, body: [{type: prompt, name: a, template: "a"}]}]
    else: [{type: dynamic, name: g, effects: [{type: prompt, name: b, template: "b"}]}]
  - {type: prompt, name: z, template: "z"}
"""
    stopped, now = start(tmp_path, text, state(), until_path="prime.g.b")
    assert stopped.ok, stopped.error
    assert now.asked == ["b"]


@pytest.mark.parametrize("on_error", ["continue", "break"])
@pytest.mark.parametrize("before", ["the whole run", "--until"])
def test_a_pass_whose_failure_was_passed_over_is_kept(
    tmp_path: Path, on_error: str, before: str
) -> None:
    """Whether the whole loop had finished doesn't matter."""
    text = FAILED_PASS.replace("on_error: continue", f"on_error: {on_error}")
    whole, asked = start(tmp_path, text, {"input": {"files": ONE_FAILS}})
    assert whole.ok, whole.error
    left = whole
    if before == "--until":
        left, _ = start(
            tmp_path, text, {"input": {"files": ONE_FAILS}}, until_path="prime.l.iter_0.mail"
        )
        assert left.ok, left.error
        loop = saved(left)["prime"]["l"]["meta"]
        assert (loop["completed_passes"], loop["failed_passes"]) == ([2], [1])
    again, now = start(
        tmp_path, text, saved(left), set_values=(("prime.l.iter_0.mail", "<mail p>"),)
    )
    assert again.ok, again.error
    assert now.asked == ["x p ", asked.asked[-1]]
    ends = [saved(result)["prime"]["l"] for result in (again, whole)]
    for field in ("completed_passes", "failed_passes"):
        assert ends[0]["meta"][field] == ends[1]["meta"][field]
    assert ends[0]["value"]["termination"] == ends[1]["value"]["termination"]
    assert ends[0]["iter_1"] == saved(left)["prime"]["l"]["iter_1"]


def test_a_pass_that_ended_the_loop_with_its_failure_runs_again(tmp_path: Path) -> None:
    text = FAILED_PASS.replace("on_error: continue", "on_error: fail")
    broken, _ = start(tmp_path, text, {"input": {"files": ONE_FAILS}})
    assert not broken.ok
    healed = {**saved(broken), "input": {"files": [{**item, "mood": ""} for item in ONE_FAILS]}}
    again, now = start(tmp_path, text, healed, from_path="prime.l.iter_2.x")
    assert again.ok, again.error
    assert sorted(now.asked) == ["mail q", "x q ", "x r ", "z <x r >"]
