"""Where a run can start in a reflector (#1106).

Each planning runs in the same steps, under ``inner``, and the planner may read
what the one before left there. The state only has what the last one left. So a
start is refused if the planner would read something else than it did.
"""

from __future__ import annotations

from pathlib import Path
from typing import Any

import pytest
from run_from_cases import REFLECTOR_READS_ITS_LAST_PLAN, Replies, saved, start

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
    failed, _ = start(tmp_path, ONE_PLAN, adapter=FailsOnceAtP2())
    assert not failed.ok
    resumed, asked = start(tmp_path, ONE_PLAN, saved(failed), resume=True)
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
