"""The `ask` step in a document: its check, its run, and who may ask."""

from __future__ import annotations

from pathlib import Path
from typing import Any

import pytest
import yaml

from circuitry.cli.runtime_shim import RunRequest, run, validate
from circuitry.core.decompose import _check_generated_tool_ceiling
from circuitry.generated_doc import generated_document_errors, static_tool_providers

ASK = {"name": "go", "type": "tool", "provider": "ask", "params": {"question": "Fine?"}}


def _written(folder: Path, *effects: dict[str, Any]) -> Path:
    path = folder / "doc.yml"
    path.write_text(yaml.safe_dump({"effects": list(effects)}), encoding="utf-8")
    return path


def _problems(path: Path) -> list[tuple[str, str | None]]:
    found = validate(path)["problems"]
    return [(problem["code"], problem["document_path"]) for problem in found]


def test_each_mistake_of_a_form_has_its_own_place(tmp_path: Path) -> None:
    fields = {"a": {"requird": True}, "b": {"options": ["x", "x"]}}
    path = _written(tmp_path, {**ASK, "group": "gpu", "params": {"fields": fields}})
    assert _problems(path) == [
        ("misplaced-key", "effects[0].group"),
        ("unknown-key", "effects[0].params.fields.a.requird"),
        ("invalid-params", "effects[0].params.fields.b.options[1]"),
    ]


@pytest.mark.parametrize(
    "key, value",
    [("timeout_ms", 5), ("retries", {"max_attempts": 2}), ("group", "g"), ("prompt", "x"), ("model", "m")],
)
def test_keys_that_make_no_sense_for_a_question_are_refused(
    tmp_path: Path, key: str, value: Any
) -> None:
    assert _problems(_written(tmp_path, {**ASK, key: value})) == [
        ("misplaced-key", f"effects[0].{key}")
    ]


def test_what_had_a_tag_is_checked_when_the_step_runs(tmp_path: Path) -> None:
    params = {"question": "Which?", "options": ["{{input.x}}", "b"], "default": "c"}
    path = _written(tmp_path, {**ASK, "on_error": "continue", "params": params})
    assert _problems(path) == []
    request = RunRequest(
        orchestration_path=path,
        state_path=None,
        out_path=None,
        dry_run=False,
        validate_only=False,
        initial_state={"input": {"x": "a"}},
    )
    assert run(request).state["prime"]["go"]["meta"]["error"] == (
        "params.default: 'c' isn't one of the options ('a', 'b')."
    )


def _generated(allowed: frozenset[str]) -> list[str]:
    return generated_document_errors(
        {"effects": [ASK]},
        allowed_providers=allowed,
        generating_effect_path="prime.plan",
        allowed_shell_commands=frozenset(),
    )


def test_a_plan_asks_only_where_allow_tools_says_so() -> None:
    # That the document asks itself isn't enough.
    assert _generated(static_tool_providers({"effects": [ASK]})) == [
        (
            "generated effect 'go' asks a question, which a document generated at run time "
            "may do only with a literal 'allow_tools: [ask]' on prime.plan."
        )
    ]
    assert _generated(frozenset({"ask"})) == []


def test_the_plan_of_a_split_prompt_never_asks() -> None:
    # Also inside a generated document that may.
    limits = {"_document_tool_providers": ["ask"], "_document_is_generated": True}
    errors = _check_generated_tool_ceiling(
        yaml.safe_dump({"effects": [ASK]}), limits, generating_effect_path="prime.p"
    )
    assert errors == [
        "generated effect 'go' asks a question, which the plan of a split prompt can't do (prime.p)."
    ]
