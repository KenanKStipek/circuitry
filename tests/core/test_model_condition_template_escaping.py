"""A model-mode `if`/`while`/`expect:` template is prompt text (#925).

The rendered template is the question the model is asked, so `{{x}}`
inserts its value without HTML-escaping, exactly like a prompt's own
`template`: `&`, `<` and `"` reach the model as written.
"""

from __future__ import annotations

from dataclasses import dataclass, field

from circuitry.adapters.base import GenerateResult
from circuitry.core.compiler import compile_orchestration
from circuitry.core.dynamic import DynamicRuntime
from circuitry.core.expect import ExpectDef, evaluate_expect
from circuitry.core.store import Store

REQUEST = '"drop <users> & logs"'


@dataclass
class RecordingAdapter:
    replies: list[str]
    name: str = "recording"
    prompts: list[str] = field(default_factory=list)

    def generate(
        self, *, model: str, prompt: str, timeout_seconds: int = 120
    ) -> GenerateResult:
        self.prompts.append(prompt)
        return GenerateResult(text=self.replies.pop(0), raw={})


def test_a_model_if_template_renders_double_braces_unescaped() -> None:
    root = compile_orchestration(
        orch={
            "effects": [
                {
                    "type": "if",
                    "name": "gate",
                    "if": {"mode": "model", "template": "Is {{input.request}} a change?"},
                    "then": [{"type": "prompt", "name": "yes_branch", "template": "y"}],
                }
            ]
        },
        root_name="prime",
    )
    adapter = RecordingAdapter(replies=["no"])

    DynamicRuntime(root, adapter=adapter, model="m").execute(
        store=Store({"input": {"request": REQUEST}})
    )

    assert f"Is {REQUEST} a change?" in adapter.prompts[0]


def test_a_model_while_template_renders_double_braces_unescaped() -> None:
    root = compile_orchestration(
        orch={
            "effects": [
                {
                    "type": "loop",
                    "name": "spin",
                    "max_iterations": 2,
                    "while": {"mode": "model", "template": "More after {{input.request}}?"},
                    "body": [{"type": "prompt", "name": "step", "template": "STEP"}],
                }
            ]
        },
        root_name="prime",
    )
    adapter = RecordingAdapter(replies=["no"])

    DynamicRuntime(root, adapter=adapter, model="m").execute(
        store=Store({"input": {"request": REQUEST}})
    )

    assert f"More after {REQUEST}?" in adapter.prompts[0]


def test_a_model_expect_template_renders_double_braces_unescaped() -> None:
    adapter = RecordingAdapter(replies=["yes"])

    result = evaluate_expect(
        ExpectDef(mode="model", template="Is {{value}} a change?"),
        value=REQUEST,
        meta={},
        ctx={},
        adapter=adapter,
        model="m",
        timeout_seconds=30,
        effect_label="tool 'make'",
    )

    assert result.passed is True
    assert f"Is {REQUEST} a change?" in adapter.prompts[0]
