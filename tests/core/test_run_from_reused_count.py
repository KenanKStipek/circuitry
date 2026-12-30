"""What a run from a step says that it reuses is what it doesn't do again: not the step that it
starts from, nor one after it, whatever an earlier try, run or pass has left there (#1162).
"""

from __future__ import annotations

import json
from pathlib import Path
from typing import Any

import pytest
from run_from_cases import FAILED_BEFORE, TWO_WITH_ONE_NAME, UNNAMED_LOOP, saved, start

from circuitry.adapters.scripted import ScriptedAdapter

_INPUT = {"input": {"one": ["x"], "two": ["x", "y"]}}


def _scripted(folder: Path, step: str, *answers: str) -> ScriptedAdapter:
    """Gives *answers* to `stop`, for 100 tokens each, and one for 10 to every other prompt."""
    group = step.removesuffix(".stop")
    places = {group, group.replace("iter_0", "iter_1"), "prime.t"}
    others = [f"{place}.{name}" for place in places for name in ("q", "stop_all", "z", "other")]
    replies: dict[str, Any] = {
        path: [{"text": "a", "tokens_sent": 10, "tokens_received": 1}] * 3 for path in others
    }
    for path in {step, step.replace("iter_0", "iter_1")}:
        replies[path] = [{"text": text, "tokens_sent": 100, "tokens_received": 5} for text in answers]
    file = folder / "replies.json"
    file.write_text(json.dumps(replies), encoding="utf-8")
    return ScriptedAdapter(replies_file=str(file))


def _reused(result: Any) -> tuple[list[str], int, int, int]:
    assert result.ok, result.error
    reused = result.state["runtime"]["last_run"]["reused"]
    sums = (reused[name] for name in ("effects", "tokens_sent", "tokens_received"))
    return (sorted(result.reused_steps), *sums)


@pytest.mark.parametrize("place", FAILED_BEFORE)
def test_the_failed_try_of_the_step_is_not_reused(tmp_path: Path, place: str) -> None:
    document, step, steps = FAILED_BEFORE[place]
    failed, _ = start(tmp_path, document, _INPUT, adapter=_scripted(tmp_path, step, "no", "no"))
    assert not failed.ok
    # Both of its attempts got an answer.
    assert failed.state["runtime"]["last_run"]["totals"]["tokens_sent"] >= 200
    went_on, _ = start(
        tmp_path, document, saved(failed), adapter=_scripted(tmp_path, step, "1", "2"), resume=True
    )
    assert went_on.ok, went_on.error
    again, _ = start(
        tmp_path, document, saved(went_on), adapter=_scripted(tmp_path, step, "3", "4"), from_path=step
    )
    assert _reused(again) == (sorted(steps), len(steps), 10 * len(steps), len(steps))


@pytest.mark.parametrize("place", FAILED_BEFORE)
def test_what_an_older_run_has_left_of_the_step_and_those_after_it_is_not_reused(
    tmp_path: Path, place: str
) -> None:
    document, step, steps = FAILED_BEFORE[place]
    state: Any = _INPUT
    for _ in range(2):  # The second run does all of it again.
        whole, _ = start(tmp_path, document, state, adapter=_scripted(tmp_path, step, "1", "2"))
        assert whole.ok, whole.error
        state = saved(whole)
    again, _ = start(
        tmp_path, document, state, adapter=_scripted(tmp_path, step, "3", "4"), from_path=step
    )
    assert _reused(again) == (sorted(steps), len(steps), 10 * len(steps), len(steps))


_GROUP = "{type: dynamic, name: g, MORE effects: [{type: prompt, name: a, template: a}, {type: prompt, name: b, template: B}]}"
_WHOLE = """
effects:
  - {type: loop, each: {in: input.one, as: n}, body: [{type: prompt, name: q, template: q}]}
  - WHAT
  - {type: prompt, name: z, template: z}
"""


@pytest.mark.parametrize(
    ("what", "step"),
    [
        (_GROUP.replace("MORE", ""), "prime.g"),
        (_GROUP.replace("MORE", "resume: restart,"), "prime.g.b"),
        (f"{{type: loop, name: l, each: {{in: input.two, as: m}}, body: [{_GROUP.replace('MORE', '')}]}}", "prime.l"),
        (f"{{type: loop, name: l, each: {{in: input.two, as: m}}, body: [{_GROUP.replace('MORE', '')}]}}", "prime.l.iter_0"),
        ("{type: use, name: u, inline: 'effects: [{type: prompt, name: a, template: a}]'}", "prime.u"),
        ("{type: reflector, name: r, max_iterations: 1, plan_from_step: p, effects: [{type: prompt, name: p, template: PLAN}]}", "prime.r"),
        ("{type: reflector, name: r, max_iterations: 1, plan_from_step: p, effects: [{type: prompt, name: p, template: PLAN}]}", "prime.r.inner"),
    ],
    ids=["a group", "a group that starts again", "a loop", "a pass", "a use", "a reflector", "a planning"],
)
def test_nothing_in_a_group_that_the_run_starts_from_is_reused(tmp_path: Path, what: str, step: str) -> None:
    document = "runtime: {state: {record_children: true}}" + _WHOLE.replace("WHAT", what)
    first, _ = start(tmp_path, document, _INPUT)
    second, _ = start(tmp_path, document, saved(first))
    again, _ = start(tmp_path, document, saved(second), from_path=step)
    assert _reused(again) == (["prime.q"], 1, 10, 1)


def test_a_value_that_is_set_counts_with_what_the_step_has_spent(tmp_path: Path) -> None:
    first, _ = start(tmp_path, UNNAMED_LOOP)
    again, replies = start(tmp_path, UNNAMED_LOOP, saved(first), set_values=(("prime.read", "mine"),))
    assert replies.asked == ["check mine 2", "z <check mine 2>"]
    # What the pass before has left of `check` doesn't count, as that runs again.
    assert _reused(again) == (["prime.read"], 1, 10, 1)


def test_what_an_earlier_step_of_the_same_name_has_left_is_reused(tmp_path: Path) -> None:
    first, _ = start(tmp_path, TWO_WITH_ONE_NAME)
    for step, steps in {"y": ["prime.s", "prime.x"], "s": ["prime.s", "prime.x", "prime.y"]}.items():
        again, replies = start(tmp_path, TWO_WITH_ONE_NAME, saved(first), from_path=f"prime.{step}")
        assert "inner" not in replies.asked
        assert _reused(again) == (steps, len(steps), 10 * len(steps), len(steps))
