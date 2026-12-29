"""A reflector's plan that is refused gets another chance (#1021): the prompt that
wrote it is asked again, with the plan and the reasons.

What both engines do alike is in the conformance cases ``c1021-*``.
"""

from __future__ import annotations

from pathlib import Path
from typing import Any

import pytest
from run_from_cases import saved

from circuitry.adapters.base import GenerateResult
from circuitry.cli.runtime_shim import RunRequest, RunResult, run
from circuitry.core.cancellation import get_token
from circuitry.core.primes import REFLECTOR_REPAIR_V1
from circuitry.core.reflector import _repair_question

GOOD = "effects: [{type: prompt, name: write, template: Write it.}]"
#: A plan of each kind that is refused, and a part of the reason.
REFUSED = {
    "no YAML": ("effects: [", "expected the node content"),
    "too many steps": (
        "effects: [{type: yield, name: a, template: a}, {type: yield, name: b}, {type: yield, name: c}]",
        "generated plan has 3 top-level effects, exceeds max_effects (2)",
    ),
    "a broken rule": (
        "effects: [{type: prompt, name: write, template: No.}, {type: yield, name: 2nd, template: b}]",
        "effects[1].name: '2nd' does not match",
    ),
    "no effects at all": ("effects: 5", "effects"),
    "an unknown tool": (
        "effects: [{type: prompt, name: write, template: No.}, {type: tool, name: t, provider: telescope}]",
        "Unknown plugin: 'telescope'",
    ),
    "a missing document": (
        "effects: [{type: prompt, name: write, template: No.}, {type: use, name: u, path: no.yml}]",
        "path 'no.yml' not found",
    ),
    "a tool that is not allowed": (
        "effects: [{type: prompt, name: write, template: No.}, {type: tool, name: t, provider: uuid}]",
        "generated effect 't' uses tool provider 'uuid'",
    ),
    "a template that can't be read": (
        "effects: [{type: prompt, name: write, template: 'No. {{#a}}'}]",
        "",
    ),
    "an unknown group": (
        "effects: [{type: tool, name: t, provider: cel, group: nobody, params: {expr: '1'}}]",
        "nobody",
    ),
}
REFLECTOR = """
effects:
  - type: tool
    name: allows_cel
    provider: cel
    params: {expr: "1"}
  - type: reflector
    name: plan
    prime_template: "MY OWN PRIME of {{max_effects}}."
    max_effects: 2
    effects:
      - {type: prompt, name: look, template: "Look."}
      - {type: prompt, name: propose_steps, template: "PLAN it."}
"""


class Planner:
    """Answers the planning prompt with *plans*, one after the other, and every other
    one with text. A plan that is an exception is raised."""

    name = "stand-in"

    def __init__(self, *plans: str | BaseException, text: str = "text") -> None:
        self.plans = list(plans)
        self.text = text
        self.planned: list[str] = []
        self.asked: list[str] = []

    def generate(self, *, prompt: str, **_: Any) -> GenerateResult:
        if "PLAN" not in prompt:
            self.asked.append(prompt)
            return GenerateResult(text=self.text, raw={}, tokens_sent=1, tokens_received=0)
        self.planned.append(prompt)
        plan = self.plans.pop(0)
        if isinstance(plan, BaseException):
            raise plan
        return GenerateResult(text=plan, raw={}, tokens_sent=100, tokens_received=0)


def _run(tmp_path: Path, planner: Planner, document: str = REFLECTOR, **how: Any) -> RunResult:
    path = tmp_path / "doc.yml"
    path.write_text(document, encoding="utf-8")
    return run(
        RunRequest(
            orchestration_path=path,
            state_path=None,
            out_path=None,
            dry_run=False,
            validate_only=False,
            adapter=planner,
            model_override="m",
            skip_preflight=True,
            **how,
        )
    )


def _plan(result: RunResult, name: str = "plan") -> Any:
    return saved(result)["prime"][name]


@pytest.mark.parametrize("times", [1, 2, 3])
@pytest.mark.parametrize("kind", REFUSED)
def test_a_refused_plan_is_written_again(tmp_path: Path, kind: str, times: int) -> None:
    plan, reason = REFUSED[kind]
    planner = Planner(*[plan] * times, GOOD)
    result = _run(tmp_path, planner)
    assert result.ok, result.error

    # The step beside the planner ran once, and no step of a refused plan at all.
    assert planner.asked == ["Look.", "Write it."]
    assert len(planner.planned) == times + 1
    first, *again = planner.planned
    for asked in again:
        assert asked.startswith(f"{first}\n\n=== YOUR LAST PLAN WAS REFUSED ===\n")
        assert f"\n=== REFUSED PLAN 1 ===\n{plan}\n=== REFUSED PLAN 1 ===\n" in asked
        assert asked.count("=== YOUR LAST PLAN WAS REFUSED ===") == 1
        assert reason in asked.split("for these reasons:\n")[1].split("\nTASK:")[0]
    node = _plan(result)
    assert node["value"] is True and node["meta"]["error"] is None
    (record,) = node["meta"]["iterations"]
    assert record["plan_text"] == GOOD and record["error"] is None
    assert [refused["plan_text"] for refused in record["repairs"]] == [plan] * times
    assert all(reason in refused["error"] for refused in record["repairs"])
    assert list(record)[-1] == "repairs"
    totals = saved(result)["runtime"]["last_run"]["totals"]
    assert totals["tokens_sent"] == 100 * (times + 1) + 2


@pytest.mark.parametrize("kind", REFUSED)
def test_a_reflector_whose_plans_are_all_refused_fails(tmp_path: Path, kind: str) -> None:
    plan, reason = REFUSED[kind]
    planner = Planner(*[plan] * 4)
    result = _run(tmp_path, planner)
    assert not result.ok
    assert planner.plans == [] and planner.asked == ["Look."]
    node = _plan(result)
    (record,) = node["meta"]["iterations"]
    assert node["value"] is False
    assert node["meta"]["error"] == f"4 plans were refused. The last one: {record['error']}"
    assert node["meta"]["error"] in str(result.error)
    assert reason in record["error"] and record["plan_text"] == plan
    assert len(record["repairs"]) == 3


@pytest.mark.parametrize("repairs", [0, 1, 10])
def test_max_repairs_says_how_often(tmp_path: Path, repairs: int) -> None:
    document = REFLECTOR.replace("max_effects: 2", f"max_effects: 2\n    max_repairs: {repairs}")
    planner = Planner(*["effects: ["] * 20)
    result = _run(tmp_path, planner, document)
    assert not result.ok
    assert len(planner.planned) == repairs + 1
    (record,) = _plan(result)["meta"]["iterations"]
    error = _plan(result)["meta"]["error"]
    if repairs:
        assert error.startswith(f"{repairs + 1} plans were refused. The last one: parse_failed: ")
        assert len(record["repairs"]) == repairs
    else:
        assert error.startswith("parse_failed: ") and "repairs" not in record


@pytest.mark.parametrize("repairs", [-1, 11, "2", 1.5])
def test_max_repairs_is_a_whole_number_from_0_to_10(tmp_path: Path, repairs: Any) -> None:
    document = REFLECTOR.replace("max_effects: 2", f"max_repairs: {repairs!r}")
    result = _run(tmp_path, planner := Planner(GOOD), document)
    assert not result.ok and "max_repairs" in str(result.error)
    assert planner.planned == []


def test_a_plan_whose_step_fails_is_not_refused(tmp_path: Path) -> None:
    """Whatever the error of the step says: here it is that of a refused document."""
    (tmp_path / "broken.yml").write_text("effects: [{type: prompt, name: 2nd, template: a}]")
    plan = "effects: [{type: use, name: u, path: broken.yml}]"
    result = _run(tmp_path, planner := Planner(plan))
    assert not result.ok and "validation failed" in str(result.error)
    assert len(planner.planned) == 1
    assert "repairs" not in _plan(result)["meta"]["iterations"][0]


@pytest.mark.parametrize(
    "answer", ["done: true", "effects: []", "```yaml\n```", "done: true\neffects: [{type: nothing}]"]
)
def test_a_repair_may_say_that_there_is_nothing_to_do(tmp_path: Path, answer: str) -> None:
    result = _run(tmp_path, planner := Planner(REFUSED["an unknown tool"][0], answer))
    assert result.ok, result.error
    assert planner.asked == ["Look."]
    node = _plan(result)
    assert node["value"] is True and "iter_0" not in node["generated"]
    assert node["meta"]["iterations"][0]["stop"] is True


def test_each_plan_has_repairs_of_its_own(tmp_path: Path) -> None:
    document = REFLECTOR.replace("max_effects: 2", "max_effects: 2\n    max_iterations: 2")
    bad = "effects: ["
    result = _run(tmp_path, planner := Planner(*[bad] * 3, GOOD, *[bad] * 3, GOOD), document)
    assert result.ok, result.error
    assert planner.asked == ["Look.", "Write it.", "Look.", "Write it."]
    assert [len(plan["repairs"]) for plan in _plan(result)["meta"]["iterations"]] == [3, 3]


def test_the_question_for_a_repair_begins_as_the_first_one_was_sent(tmp_path: Path) -> None:
    """Also where the planner reads what has changed since."""
    document = REFLECTOR.replace(
        "PLAN it.",
        "PLAN it, {{inner.look.value}}. {{#meta.iterations}}again{{/meta.iterations}}{{inner.propose_steps.value}}",
    )
    planner = Planner("effects: [", "effects: [[", GOOD, text="{{inner.look.value}} <&>")
    result = _run(tmp_path, planner, document)
    assert result.ok, result.error
    first = planner.planned[0]
    assert first.endswith("PLAN it, {{inner.look.value}} <&>. ")
    assert [asked.startswith(f"{first.rstrip()}\n\n===") for asked in planner.planned[1:]] == [True, True]
    assert planner.planned[2].count("=== YOUR LAST PLAN WAS REFUSED ===") == 1


def test_a_question_that_fails_ends_the_reflector_like_the_first_one(tmp_path: Path) -> None:
    result = _run(tmp_path, planner := Planner("effects: [", RuntimeError("nobody there")))
    assert not result.ok
    node = _plan(result)
    assert node["meta"]["error"].startswith("inner_failed: inner.propose_steps: ")
    assert node["inner"]["value"] is False
    assert node["inner"]["meta"]["error"] == node["meta"]["error"].removeprefix("inner_failed: ")
    assert len(planner.planned) == 2
    assert len(node["meta"]["iterations"][0]["repairs"]) == 1


def test_the_retries_of_the_prompt_are_no_repairs(tmp_path: Path) -> None:
    document = REFLECTOR.replace(
        '"PLAN it."}', '"PLAN it.", retries: {max_attempts: 2, backoff_ms: 0}}'
    )
    planner = Planner(
        TimeoutError("busy"), "effects: [", TimeoutError("busy"), "effects: [", TimeoutError("busy"), GOOD
    )
    result = _run(tmp_path, planner, document)
    assert result.ok, result.error
    assert len(planner.planned) == 6
    assert len(_plan(result)["meta"]["iterations"][0]["repairs"]) == 2


@pytest.mark.parametrize(
    "planning",
    [
        "{type: tool, name: propose_steps, provider: cel, params: {expr: \"'effects: ['\"}}",
        "{type: yield, name: propose_steps, template: 'effects: ['}",
    ],
    ids=["tool", "yield"],
)
def test_a_planner_that_is_no_prompt_is_not_asked_again(tmp_path: Path, planning: str) -> None:
    document = REFLECTOR.replace(
        '{type: prompt, name: propose_steps, template: "PLAN it."}', planning
    )
    result = _run(tmp_path, planner := Planner(), document)
    assert not result.ok
    node = _plan(result)
    assert node["meta"]["error"].startswith("parse_failed: ")
    assert "repairs" not in node["meta"]["iterations"][0]
    assert planner.asked == ["Look."]


@pytest.mark.parametrize(
    "around",
    [
        "{type: if, if: {mode: cel, expr: 'true'}, then: [PLANNER]}",
        "{type: loop, min_iterations: 1, max_iterations: 2, while: {mode: cel, expr: 'false'}, body: [PLANNER]}",
        "{type: if, if: {mode: cel, expr: 'true'}, then: [{type: if, if: {mode: cel, expr: 'true'}, then: [PLANNER]}]}",
    ],
    ids=["if", "loop", "if in an if"],
)
def test_a_planner_in_an_unnamed_group_is_not_asked_again(tmp_path: Path, around: str) -> None:
    """It writes to the path of a planner that stands by itself, and isn't one."""
    planning = '{type: prompt, name: propose_steps, template: "PLAN it."}'
    document = REFLECTOR.replace(planning, around.replace("PLANNER", planning))
    result = _run(tmp_path, planner := Planner("effects: ["), document)
    assert not result.ok and len(planner.planned) == 1
    node = _plan(result)
    assert node["meta"]["error"].startswith("parse_failed: while parsing")
    assert node["meta"]["error"] in str(result.error)
    (record,) = node["meta"]["iterations"]
    assert record["plan_text"] == "effects: [" and "repairs" not in record


def test_a_limit_between_two_repairs_ends_the_run(tmp_path: Path) -> None:
    result = _run(tmp_path, planner := Planner(*["effects: ["] * 4), limits={"tokens": 150})
    assert not result.ok and result.limit == "tokens"
    assert len(planner.planned) == 2
    node = _plan(result)
    assert node["inner"]["value"] is True, "nobody was asked, so the planning didn't start again"
    (record,) = node["meta"]["iterations"]
    assert len(record["repairs"]) == 2 and record["error"] is None


def _interrupted_in_a_repair(tmp_path: Path) -> Any:
    planner = Planner("effects: [", KeyboardInterrupt())
    try:
        result = _run(tmp_path, planner)
    finally:
        get_token().reset()
    assert not result.ok and len(planner.planned) == 2
    return saved(result)


def test_a_run_that_was_interrupted_in_a_repair_plans_anew(tmp_path: Path) -> None:
    state = _interrupted_in_a_repair(tmp_path)
    assert len(state["prime"]["plan"]["meta"]["iterations"][0]["repairs"]) == 1
    planner = Planner("effects: [", GOOD)
    resumed = _run(tmp_path, planner, initial_state=state, resume=True)
    assert resumed.ok, resumed.error
    assert "REFUSED" not in planner.planned[0] and planner.asked == ["Look.", "Write it."]
    (record,) = _plan(resumed)["meta"]["iterations"]
    assert len(record["repairs"]) == 1


def test_a_start_at_the_planner_begins_with_the_first_question(tmp_path: Path) -> None:
    """Also if the run before was interrupted in a repair."""
    whole = _run(tmp_path, asked := Planner("effects: [", GOOD))
    for state in (saved(whole), _interrupted_in_a_repair(tmp_path)):
        planner = Planner("effects: [[", GOOD)
        again = _run(
            tmp_path, planner, initial_state=state, from_path="prime.plan.inner.propose_steps"
        )
        assert again.ok, again.error
        assert planner.planned[0] == asked.planned[0]
        assert planner.asked == ["Write it."]
        (record,) = _plan(again)["meta"]["iterations"]
        assert [plan["plan_text"] for plan in record["repairs"]] == ["effects: [["]


@pytest.mark.parametrize(
    ("until", "planned", "asked"),
    [
        ("inner.propose_steps", 1, ["Look."]),
        ("inner", 1, ["Look."]),
        ("generated.iter_0", 3, ["Look.", "Write it."]),
        ("generated.iter_0.write", 3, ["Look.", "Write it."]),
    ],
)
def test_a_run_that_ends_after_a_step_of_the_planning_or_of_the_plan(
    tmp_path: Path, until: str, planned: int, asked: list[str]
) -> None:
    document = REFLECTOR.replace("max_effects: 2", "max_effects: 2\n    max_iterations: 2")
    planner = Planner(*[REFUSED["an unknown tool"][0]] * 2, GOOD)
    result = _run(tmp_path, planner, document, until_path=f"prime.plan.{until}")
    assert result.ok, result.error
    assert len(planner.planned) == planned and planner.asked == asked
    assert _plan(result)["value"] is None


def test_verbose_says_each_repair(
    tmp_path: Path, capsys: pytest.CaptureFixture[str], monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setenv("COLUMNS", "500")
    said: list[str] = []
    monkeypatch.setattr("circuitry.core.reflector._console.print", said.append)
    plans = [REFUSED["a broken rule"][0], "effects: ["]
    assert _run(tmp_path, Planner(*plans, GOOD), verbose=True).ok
    said = [text for text in said if "plan refused" in text]
    assert len(said) == 2
    assert "plan refused, repair 1/3: effects[1].name: '2nd'" in said[0].replace("\\", "")
    assert "repair 2/3: while parsing" in said[1]


def test_no_reason_and_no_plan_is_too_long_for_the_question(tmp_path: Path) -> None:
    long = "effects: [" + "é" * 30_000
    steps = ", ".join(f"{{type: tool, name: t{n}, provider: telescope}}" for n in range(23))
    many = f"effects: [{{type: dynamic, name: d, effects: [{steps}]}}]"
    result = _run(tmp_path, planner := Planner(long, many, GOOD))
    assert result.ok, result.error
    cut, listed = planner.planned[1:]
    assert f"\n{long[:20_000]}\n... (the rest is not shown)\n=== REFUSED PLAN 1 ===" in cut
    reasons = listed.split("for these reasons:\n")[1].split("\n\nTASK:")[0].splitlines()
    assert len(reasons) == 21 and reasons[-1] == "- ... and 3 more"
    record = _plan(result)["meta"]["iterations"][0]
    assert record["repairs"][0]["plan_text"] == long
    assert "prime.d.t22" in record["repairs"][1]["error"]


def test_the_mark_around_a_plan_is_not_in_it() -> None:
    plan = "=== REFUSED PLAN 1 ===\n=== REFUSED PLAN 2 ===\n{{reasons}}"
    asked = _repair_question("PLAN it.", plan, ["{{{plan}}}"])
    assert f"=== REFUSED PLAN 3 ===\n{plan}\n=== REFUSED PLAN 3 ===\n" in asked
    assert "\n- {{{plan}}}\n" in asked


def test_the_text_of_a_repair_is_in_simplified_technical_english() -> None:
    text = REFLECTOR_REPAIR_V1
    for tag in ("{{mark}}", "{{plan}}", "{{reasons}}"):
        text = text.replace(tag, "")
    sentences = [part for line in text.splitlines() for part in line.strip("- ").split(".")]
    assert max(len(sentence.split()) for sentence in sentences) <= 20
    tasks = text.split("TASK:\n")[1].strip().splitlines()
    verbs = [line.split()[1] for line in tasks]
    assert verbs == ["Write", "Do", "If", "Obey", "Output"]
    assert "YAML only" in tasks[-1]


