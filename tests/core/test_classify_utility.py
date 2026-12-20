"""The ``utilities/classify`` curation utility takes each label as a plain
string or as a ``{label, description}`` object (issue #915).

Runs the bundled utility through a ``use`` effect with a scripted adapter
and reads the prompt it sent: a plain label is listed by name, an object
label by name followed by its description, and the chosen label comes back
through the utility's declared outputs. ``patterns/classify_then_route``
calls it with described labels and branches on the label it returns.
"""

from __future__ import annotations

import json
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any

import yaml

from circuitry.adapters.base import GenerateResult
from circuitry.core.compiler import compile_orchestration
from circuitry.core.dynamic import DynamicRuntime
from circuitry.core.store import Store


@dataclass
class ScriptedAdapter:
    """Pops scripted replies in call order and records every prompt."""

    name: str = "scripted"
    replies: list[str] = field(default_factory=list)
    prompts: list[str] = field(default_factory=list)

    def generate(
        self, *, model: str, prompt: str, timeout_seconds: int = 120
    ) -> GenerateResult:
        self.prompts.append(prompt)
        return GenerateResult(text=self.replies.pop(0), raw={"model": model})


CLASSIFY_THEN_ROUTE_PATH = Path("src/circuitry/curation/patterns/classify_then_route.yml")


def _classify(labels: list[Any], reply: dict[str, Any]) -> tuple[str, dict[str, Any]]:
    orch = {
        "effects": [
            {
                "type": "use",
                "name": "triage",
                "ref": "utilities/classify",
                "inputs": {"content": "The export button does nothing.", "labels": labels},
            }
        ]
    }
    root = compile_orchestration(orch=orch, root_name="prime")
    adapter = ScriptedAdapter(replies=[json.dumps(reply)])
    state: dict[str, Any] = {}
    DynamicRuntime(root, adapter=adapter, model="unit-test").execute(store=Store(state))
    assert len(adapter.prompts) == 1
    return adapter.prompts[0], state["prime"]["triage"]["value"]


def _allowed_labels_block(prompt: str) -> str:
    return prompt.split("Allowed labels:\n", 1)[1].split("\n\nContent:", 1)[0]


def test_classify_lists_plain_string_labels_by_name() -> None:
    prompt, value = _classify(
        ["bug", "feature", "question"], {"label": "bug", "confidence": 0.9}
    )
    assert _allowed_labels_block(prompt) == "- bug\n- feature\n- question"
    assert value == {"label": "bug", "confidence": 0.9}


def test_classify_lists_object_labels_with_their_descriptions() -> None:
    prompt, value = _classify(
        [
            {"label": "bug", "description": "Something that worked & now doesn't"},
            {"label": "feature"},
            "question",
        ],
        {"label": "bug", "confidence": 0.8},
    )
    assert _allowed_labels_block(prompt) == (
        "- bug: Something that worked & now doesn't\n- feature\n- question"
    )
    assert value == {"label": "bug", "confidence": 0.8}


def test_classify_then_route_sends_described_labels_and_answers_on_the_chosen_branch() -> None:
    orch = yaml.safe_load(CLASSIFY_THEN_ROUTE_PATH.read_text(encoding="utf-8"))
    root = compile_orchestration(orch=orch, root_name="prime")
    adapter = ScriptedAdapter(
        replies=[json.dumps({"label": "comparison", "confidence": 0.7}), "THE CONTRAST"]
    )
    state: dict[str, Any] = {"input": {"query": "dynamic vs loop?"}}
    DynamicRuntime(root, adapter=adapter, model="unit-test").execute(store=Store(state))

    assert _allowed_labels_block(adapter.prompts[0]) == (
        '- definition: asks what something is ("what is X?")\n'
        '- comparison: asks how two things differ ("X vs Y?")\n'
        '- howto: asks how to do something ("how do I do X?")'
    )
    assert "Compare the two concepts" in adapter.prompts[1]
    assert state["prime"]["triage"]["value"]["label"] == "comparison"
