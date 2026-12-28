"""``--until`` a step that has the same path in passes, or branches, that run at the same
time: none of them goes on after it (#1106).
"""

from __future__ import annotations

import threading
from pathlib import Path
from typing import Any

import pytest
from run_from_cases import saved, start

PASSES = """
effects:
  - type: loop
    flow: tree
    each: {in: input.files, as: file}
    body:
      - {type: prompt, name: x, template: "x {{file}}"}
      - {type: prompt, name: pay, template: "pay {{file}}"}
  - {type: prompt, name: z, template: "z"}
"""
BRANCHES = """
effects:
  - type: dynamic
    name: t
    flow: tree
    effects:
      - type: if
        if: {mode: cel, expr: "true"}
        then:
          - {type: prompt, name: x, template: "x p"}
          - {type: prompt, name: pay, template: "pay p"}
      - type: if
        if: {mode: cel, expr: "true"}
        then:
          - {type: prompt, name: x, template: "x q"}
          - {type: prompt, name: pay, template: "pay q"}
  - {type: prompt, name: z, template: "z"}
"""
#: The question after the step is asked in each pass, and not what it decides.
QUESTIONS = PASSES.replace(
    '      - {type: prompt, name: pay, template: "pay {{file}}"}\n',
    """      - type: if
        if: {mode: model, template: "yes? {{file}}"}
        then: [{type: prompt, name: pay, template: "pay {{file}}"}]
""",
)


@pytest.mark.parametrize(
    ("document", "step", "questions"),
    [(PASSES, "prime.x", 0), (BRANCHES, "prime.t.x", 0), (QUESTIONS, "prime.x", 2)],
    ids=["passes", "branches", "a question after it"],
)
def test_no_pass_goes_on_when_the_step_ends_in_two_at_the_same_moment(
    tmp_path: Path, document: str, step: str, questions: int
) -> None:
    both_ended = threading.Barrier(2, timeout=20)

    def wait_for_the_other(path: str, _node: Any) -> None:
        # Called right after the run has noticed that the step ended here, and before the
        # list of effects around it is told.
        if path == step:
            both_ended.wait()

    result, replies = start(
        tmp_path,
        document,
        {"input": {"files": ["p", "q"]}},
        until_path=step,
        effect_observer=wait_for_the_other,
    )
    assert result.ok, result.error
    asked = sorted(prompt for prompt in replies.asked if "'yes' or 'no'" not in prompt)
    assert asked == ["x p", "x q"]
    assert len(replies.asked) == 2 + questions
    assert saved(result)["runtime"]["last_run"]["stopped_after"] == step
