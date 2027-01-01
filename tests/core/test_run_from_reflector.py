"""Where a run can start in a reflector (#1106).

Each planning runs in the same steps, under ``inner``, and the planner may read
what the one before left there. The state only has what the last one left. So a
start is refused if the planner would read something else than it did.
"""

from __future__ import annotations

from pathlib import Path
from typing import Any

import pytest
from run_from_cases import (
    PLANS,
    REFLECTOR_READS_ITS_LAST_PLAN,
    SECOND_PLAN,
    Replies,
    saved,
    start,
)
from test_run_from_step import settled

ONE_PLAN = REFLECTOR_READS_ITS_LAST_PLAN.replace("max_iterations: 2", "max_iterations: 1")
#: The planner of each pass reads the plan of the pass before.
IN_A_LOOP = """
effects:
  - type: loop
    max_iterations: 5
    each: {in: input.files, as: file}
    body:
      - type: reflector
        name: plan
        prime_template: "Make it."
        plan_from_step: propose
        effects:
          - {type: prompt, name: look, template: "look {{file}} after {{inner.look.value}}"}
          - {type: prompt, name: propose, template: "PLAN {{file}} after {{{inner.propose.value}}}"}
"""

BEGAN_ON = (
    "The last planning of prime.plan began on what the one before had left in "
    "prime.plan.inner, and wrote over it. Start at prime.plan."
)
PLANNED_AGAIN = (
    "After plan 0, prime.plan planned again and wrote over what was in prime.plan.inner. "
    "Start at prime.plan."
)


class FailsOnceAtP2(Replies):
    def __init__(self) -> None:
        super().__init__()
        self.failed = False

    def generate(self, *, prompt: str, **how: Any) -> Any:
        if prompt == "p2" and not self.failed:
            self.failed = True
            raise RuntimeError("no reply")
        return super().generate(prompt=prompt, **how)


@pytest.mark.parametrize(
    ("option", "step", "sentence"),
    [
        ("from", "inner", BEGAN_ON),
        ("from", "inner.look", BEGAN_ON),
        ("from", "inner.propose", BEGAN_ON),
        ("from", "generated.iter_0", PLANNED_AGAIN),
        ("from", "generated.iter_0.p1", PLANNED_AGAIN),
        ("from", "generated.iter_0.p2", PLANNED_AGAIN),
        ("set", "inner.propose", BEGAN_ON),
        ("set", "generated.iter_0.p1", PLANNED_AGAIN),
    ],
)
def test_no_start_where_the_planner_would_read_another_plan(
    tmp_path: Path, option: str, step: str, sentence: str
) -> None:
    path = f"prime.plan.{step}"
    whole, _ = start(tmp_path, REFLECTOR_READS_ITS_LAST_PLAN)
    how: dict[str, Any] = (
        {"from_path": path} if option == "from" else {"set_values": ((path, "mine"),)}
    )
    again, asked = start(tmp_path, REFLECTOR_READS_ITS_LAST_PLAN, saved(whole), **how)
    assert again.error == f"--{option} {path}: {sentence}"
    assert asked.asked == []


@pytest.mark.parametrize(
    ("step", "first"),
    [("plan", 1), ("plan.generated.iter_1", 7), ("plan.generated.iter_1.p2", 8)],
)
def test_a_start_at_the_reflector_or_in_its_last_plan_asks_the_same(
    tmp_path: Path, step: str, first: int
) -> None:
    whole, asked = start(tmp_path, REFLECTOR_READS_ITS_LAST_PLAN)
    assert len(asked.asked) == 10
    assert "PLAN after effects:" in asked.asked[6]
    again, asked_again = start(
        tmp_path, REFLECTOR_READS_ITS_LAST_PLAN, saved(whole), from_path=f"prime.{step}"
    )
    assert again.ok, again.error
    assert asked_again.asked == asked.asked[first:]


@pytest.mark.parametrize(
    ("step", "first"), [("inner.look", 1), ("inner.propose", 2), ("generated.iter_0.p1", 3)]
)
def test_a_start_before_the_reflector_planned_again_asks_the_same(
    tmp_path: Path, step: str, first: int
) -> None:
    _, asked = start(tmp_path, REFLECTOR_READS_ITS_LAST_PLAN)
    part, _ = start(
        tmp_path, REFLECTOR_READS_ITS_LAST_PLAN, until_path="prime.plan.generated.iter_0.p1"
    )
    again, asked_again = start(
        tmp_path, REFLECTOR_READS_ITS_LAST_PLAN, saved(part), from_path=f"prime.plan.{step}"
    )
    assert again.ok, again.error
    assert asked_again.asked == asked.asked[first:]


@pytest.mark.parametrize("until", ["inner.look", "inner.propose"])
def test_a_run_that_ended_in_the_first_planning_goes_on(tmp_path: Path, until: str) -> None:
    document = REFLECTOR_READS_ITS_LAST_PLAN
    _, asked = start(tmp_path, document)
    part, _ = start(tmp_path, document, until_path=f"prime.plan.{until}")
    assert part.ok, part.error
    again, asked_again = start(
        tmp_path, document, saved(part), from_path=f"prime.plan.{until}"
    )
    assert again.ok, again.error
    assert asked_again.asked == asked.asked[1 if until == "inner.look" else 2 :]
    resumed, _ = start(tmp_path, document, saved(part), resume=True)
    assert resumed.ok, resumed.error
    plans = [plan["i"] for plan in saved(resumed)["prime"]["plan"]["meta"]["iterations"]]
    assert plans == [0, 1]


def test_a_value_set_in_an_earlier_plan_beside_a_start_after_it(tmp_path: Path) -> None:
    whole, asked = start(tmp_path, REFLECTOR_READS_ITS_LAST_PLAN)
    again, asked_again = start(
        tmp_path,
        REFLECTOR_READS_ITS_LAST_PLAN,
        saved(whole),
        from_path="prime.plan.generated.iter_1.p2",
        set_values=(("prime.plan.generated.iter_0.p1", "mine"),),
    )
    assert again.ok, again.error
    assert asked_again.asked == asked.asked[8:]


def test_a_reflector_that_planned_anew_after_a_failure(tmp_path: Path) -> None:
    whole, asked_first = start(tmp_path, ONE_PLAN)
    failed, _ = start(tmp_path, ONE_PLAN, adapter=FailsOnceAtP2())
    assert not failed.ok
    resumed, asked = start(tmp_path, ONE_PLAN, saved(failed), resume=True)
    assert resumed.ok, resumed.error
    # Nothing of the plan that had failed was there any more (#1276).
    assert asked.asked == asked_first.asked[1:]
    assert settled(saved(resumed)["prime"]) == settled(saved(whole)["prime"])
    path = "prime.plan.inner.propose"
    again, asked_again = start(tmp_path, ONE_PLAN, saved(resumed), from_path=path)
    assert again.ok, again.error
    assert asked_again.asked == asked.asked[1:]


def test_a_reflector_that_planned_anew_on_what_a_failed_run_had_left(tmp_path: Path) -> None:
    """The state doesn't say when the run had begun, as in older versions."""
    failed, _ = start(tmp_path, ONE_PLAN, adapter=FailsOnceAtP2())
    state = saved(failed)
    del state["runtime"]["last_run"]["started_at"]
    resumed, asked = start(tmp_path, ONE_PLAN, state, resume=True)
    assert resumed.ok, resumed.error
    assert "PLAN after effects:" in asked.asked[1]  # It read the plan that had failed.
    path = "prime.plan.inner.propose"
    again, asked_again = start(tmp_path, ONE_PLAN, saved(resumed), from_path=path)
    assert again.error == f"--from {path}: {BEGAN_ON}"
    assert asked_again.asked == []
    again, asked_again = start(
        tmp_path, ONE_PLAN, saved(resumed), from_path="prime.plan.generated.iter_0.p2"
    )
    assert again.ok, again.error
    assert asked_again.asked == asked.asked[3:]


@pytest.mark.parametrize(("step", "first"), [("inner.look", 8), ("inner.propose", 9)])
def test_the_plan_of_the_pass_before_is_in_the_state(
    tmp_path: Path, step: str, first: int
) -> None:
    whole, asked = start(tmp_path, IN_A_LOOP)
    assert whole.ok, whole.error
    assert len(asked.asked) == 12
    again, asked_again = start(
        tmp_path, IN_A_LOOP, saved(whole), from_path=f"prime.plan.{step}"
    )
    assert again.ok, again.error
    assert asked_again.asked == asked.asked[first:]


def _second_plan(tmp_path: Path, what: str) -> tuple[str, Any, list[str]]:
    """The document whose second pass plans *what*, the state after a run of it, and what
    that run asked."""
    document = SECOND_PLAN.replace("WHAT", what)
    whole, asked = start(tmp_path, document)
    assert whole.ok, whole.error
    assert "p1" in saved(whole)["prime"]["plan"]["generated"]["iter_0"]
    return document, saved(whole), asked.asked


@pytest.mark.parametrize("what", PLANS)
def test_no_start_in_a_plan_that_never_ran(tmp_path: Path, what: str) -> None:
    """What the state has in its place is from the plan of the pass before."""
    document, state, asked = _second_plan(tmp_path, what)
    assert asked == [asked[0], "p1", "p2", asked[3], "z"]
    place = "prime.plan.generated.iter_0"
    for option, path in (("from", place), ("from", f"{place}.p2"), ("set", f"{place}.p1")):
        how: dict[str, Any] = (
            {"from_path": path} if option == "from" else {"set_values": ((path, "mine"),)}
        )
        again, asked_again = start(tmp_path, document, state, **how)
        error = str(again.error)
        assert error.startswith(f"--{option} {path}: The plan of {place} {PLANS[what][1]}"), error
        assert error.endswith(". Start at prime.plan.") and ".. Start" not in error
        assert asked_again.asked == []
    again, asked_again = start(tmp_path, document, state, from_path="prime.plan")
    assert again.ok, again.error
    assert asked_again.asked == asked[3:]


def test_a_plan_that_failed_while_it_ran_can_be_started_in(tmp_path: Path) -> None:
    document = "runtime: {state: {record_children: true}}" + ONE_PLAN
    failed, _ = start(tmp_path, document, adapter=FailsOnceAtP2())
    assert not failed.ok
    for step, first in (("p2", 4), ("p1", 3)):
        again, asked_again = start(
            tmp_path, document, saved(failed), from_path=f"prime.plan.generated.iter_0.{step}"
        )
        assert again.ok, again.error
        assert asked_again.asked == [*["p1", "p2"][first - 3 :], " z"]


def _longer(state: Any) -> Any:
    """*state* with seven steps more in the plan than there were."""
    more = [{"type": "prompt", "name": f"q{n}", "template": f"q{n}"} for n in range(7)]
    state["prime"]["plan"]["meta"]["iterations"][0]["parsed"]["effects"] += more
    return state


def test_no_start_in_a_plan_with_more_steps_than_it_may_have(tmp_path: Path) -> None:
    state = _longer(saved(start(tmp_path, ONE_PLAN)[0]))
    path = "prime.plan.generated.iter_0"
    again, asked = start(tmp_path, ONE_PLAN, state, from_path=path)
    assert again.error == (
        f"--from {path}: The plan of {path} has 9 steps, and max_effects is 8. "
        "Start at prime.plan."
    )
    assert asked.asked == []


@pytest.mark.parametrize("effects", [[], None, "missing"])
def test_no_start_in_a_plan_whose_steps_are_not_its_effects(tmp_path: Path, effects: Any) -> None:
    """They would run, and `max_effects` doesn't count them."""
    state = _longer(saved(start(tmp_path, ONE_PLAN)[0]))
    plan = state["prime"]["plan"]["meta"]["iterations"][0]["parsed"]
    plan["steps"] = plan.pop("effects")
    if effects != "missing":
        plan["effects"] = effects
    place = "prime.plan.generated.iter_0"
    for path in (place, f"{place}.p2"):
        again, asked = start(tmp_path, ONE_PLAN, state, from_path=path)
        assert again.error == (
            f"--from {path}: The plan of {place} has no steps, and never ran. Start at prime.plan."
        )
        assert asked.asked == []


@pytest.mark.parametrize("document", [ONE_PLAN, REFLECTOR_READS_ITS_LAST_PLAN])
def test_a_value_in_a_plan_that_the_run_makes_anew_is_not_sent_back_to_where_it_starts(
    tmp_path: Path, document: str
) -> None:
    state = _longer(saved(start(tmp_path, document)[0]))
    path = "prime.plan.generated.iter_0.p1"
    again, asked = start(
        tmp_path, document, state, from_path="prime.plan", set_values=((path, "mine"),)
    )
    assert again.error == (
        f"--set {path}: The run starts at prime.plan, and this step comes after it or is it. "
        "Set a step before it."
    )
    assert asked.asked == []


def test_a_plan_that_the_reflector_no_longer_makes_ends_the_run(tmp_path: Path) -> None:
    group = "effects:\n  - type: dynamic\n    name: g\n    on_error: continue\n" + "".join(
        f"    {line}\n" for line in REFLECTOR_READS_ITS_LAST_PLAN.splitlines() if line
    )
    whole, _ = start(tmp_path, group)
    path = "prime.g.plan.generated.iter_1.p2"
    again, asked = start(
        tmp_path, group.replace("max_iterations: 2", "max_iterations: 1"), saved(whole), from_path=path
    )
    assert again.error == (
        "There is no iteration 1 of prime.g.plan any more. max_iterations is 1 now."
    )
    assert asked.asked == []
