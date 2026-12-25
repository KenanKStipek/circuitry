"""What a model-judged ``if`` and ``while`` ask, word for word (#994).

The whole prompt matters here: a ``while`` whose prompt ended with a second
question ("Should the loop continue?") got *no* from smaller models while its
condition was still true.
"""

from __future__ import annotations

from dataclasses import dataclass, field

from circuitry.adapters.base import GenerateResult
from circuitry.core.compiler import compile_orchestration
from circuitry.core.dynamic import DynamicRuntime
from circuitry.core.store import Store

ASKS = "Evaluate the following condition and respond with ONLY 'yes' or 'no':\n\n"


@dataclass
class RecordingAdapter:
    answers: list[str]
    name: str = "recording"
    calls: list[str] = field(default_factory=list)

    def generate(self, *, model: str, prompt: str, timeout_seconds: int = 120) -> GenerateResult:
        self.calls.append(prompt)
        return GenerateResult(text=self.answers.pop(0), raw={})


def _run(effect: dict, answers: list[str]) -> tuple[list[str], dict]:
    adapter = RecordingAdapter(answers)
    state: dict = {"input": {"text": "Please add a test."}}
    root = compile_orchestration(orch={"effects": [effect]}, root_name="prime")
    DynamicRuntime(root, adapter=adapter, model="unit-test").execute(store=Store(state))
    return adapter.calls, state["prime"]


def test_a_while_ends_with_what_each_answer_does() -> None:
    calls, prime = _run(
        {
            "type": "loop",
            "name": "fix",
            "while": {"mode": "model", "template": "{{input.text}}\nDoes this ask for a change?"},
            "max_iterations": 5,
            "body": [{"type": "yield", "name": "step", "template": "again"}],
        },
        ["yes", "no"],
    )

    assert calls == [
        ASKS + "Please add a test.\nDoes this ask for a change?\n\n"
        "If the condition is true, answer yes: the loop runs again. "
        "If it is not true, answer no: the loop ends.\n"
        "Answer (yes/no):"
    ] * 2
    assert prime["fix"]["value"]["iterations"] == 1
    assert prime["fix"]["value"]["termination"]["reason"] == "condition_false"


def test_an_if_asks_its_condition_and_nothing_else() -> None:
    calls, prime = _run(
        {
            "type": "if",
            "name": "gate",
            "if": {"mode": "model", "template": "Is this a bug?"},
            "then": [{"type": "yield", "name": "step", "template": "fix"}],
        },
        ["yes"],
    )

    assert calls == [ASKS + "Is this a bug?\n\nAnswer (yes/no):"]
    assert prime["gate"]["value"]["branch"] == "then"
