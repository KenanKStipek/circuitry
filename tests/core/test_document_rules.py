"""What isn't a rule, and a rule that names no step, is an error (#1318)."""

from __future__ import annotations

from pathlib import Path
from typing import Any

import pytest

from circuitry.cli.runtime_shim import validate
from circuitry.core.document_check import structural_errors
from circuitry.core.document_rules import rule_errors

STEP = {"type": "yield", "template": "x"}


def _document(*rules: Any) -> dict[str, Any]:
    return {
        "effects": [
            {"name": "approve", **STEP},
            {
                "name": "leaving",
                "type": "if",
                "if": {"mode": "cel", "expr": "state.prime.approve.value == 'x'"},
                "then": [{"name": "pay", **STEP}],
            },
            {
                "type": "if",
                "if": {"mode": "cel", "expr": "state.prime.approve.value == 'x'"},
                "then": [{"name": "plain", **STEP}],
            },
            {
                "name": "again",
                "type": "loop",
                "each": {"in": "input.items"},
                "body": [{"name": "patch", **STEP}],
            },
            {"name": "helper", "type": "use", "path": "helper.yml"},
            {
                "name": "fixed",
                "type": "use",
                "inline": "effects:\n  - {name: inner, type: yield, template: x}\n",
            },
        ],
        "finally": [{"name": "reply", **STEP}],
        "rules": list(rules),
    }


def _errors(tmp_path: Path, *rules: Any, **more: Any) -> list[str]:
    (tmp_path / "helper.yml").write_text(
        "effects:\n  - {name: notify, type: yield, template: x}\n"
    )
    document = {**_document(*rules), **more}
    assert structural_errors(document) == []
    return rule_errors(document, root_path=tmp_path / "root.yml")


@pytest.mark.parametrize(
    "step",
    [
        "pay", "leaving.pay", "plain", "leaving", "patch", "again.patch", "reply",
        "notify", "helper.notify", "inner", "fixed.inner",
    ],
)  # fmt: skip
def test_a_name_and_a_path_lead_to_a_step(tmp_path: Path, step: str) -> None:
    assert _errors(tmp_path, {"step": step, "always": True}) == []


@pytest.mark.parametrize(
    ("step", "meant"),
    [
        ("aprove", "approve"),
        ("leaving.pya", "leaving.pay"),
        ("helper.notifi", "helper.notify"),
        ("again.iter_0.patch", None),
        ("somewhere", None),
    ],
)
def test_a_step_that_is_nowhere_says_which_one_is_close(
    tmp_path: Path, step: str, meant: str | None
) -> None:
    (found,) = _errors(tmp_path, {"step": "pay", "only_after": step})
    hint = f" — did you mean {meant!r}?" if meant else ""
    assert found == f"rules[0].only_after: there is no step {step!r}{hint}"


def test_a_plan_can_have_a_step_of_any_name(tmp_path: Path) -> None:
    plan = {"name": "plan", "type": "use", "inline": "{{input.plan}}"}
    document = _document({"step": "anything", "at_most": 1}, {"step": "plan.any", "at_most": 1})
    document["effects"].append(plan)
    assert rule_errors(document, root_path=tmp_path / "root.yml") == []


@pytest.mark.parametrize(
    "rule",
    [
        "pay",
        {"step": "pay"},
        {"at_most": 1},
        {"step": "pay", "always": False},
        {"step": "pay", "always": True, "at_most": 1},
        {"step": "pay", "at_most": -1},
        {"step": "pay", "always": True, "when": "value == 1"},
        {"step": "pay now", "always": True},
        {"step": "pay", "allways": True},
    ],
)
def test_what_is_no_rule_is_refused(rule: Any) -> None:
    assert structural_errors(_document(rule))


@pytest.mark.parametrize("when", ["value ==", "state.prime.approve.value == 'x'", "answer == 'x'"])
def test_when_is_a_condition_on_value(tmp_path: Path, when: str) -> None:
    rule = {"step": "pay", "only_after": "approve", "when": when}
    assert len(_errors(tmp_path, rule)) == 1
    assert _errors(tmp_path, {**rule, "when": "value == 'x'"}) == []


def test_check_has_the_place_and_the_fix(tmp_path: Path) -> None:
    file = tmp_path / "root.yml"
    file.write_text(
        "effects:\n  - {name: pay, type: yield, template: x}\nrules:\n  - {step: payy, always: true}\n"
    )
    report = validate(file)
    assert not report["ok"]
    (problem,) = report["problems"]
    assert problem["code"] == "unknown-step"
    assert problem["span"]["start"]["line"] == 3
    assert problem["fix"]["text"] == "pay"


def test_a_mistake_in_the_proof_stops_no_document(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    def fails(*_: Any, **__: Any) -> Any:
        raise TypeError("no such thing")

    path = tmp_path / "doc.yml"
    path.write_text("effects:\n  - {name: pay, type: yield, template: paid}\nrules:\n  - {step: pay, at_most: 1}\n")
    assert validate(path)["rules"][0]["result"] == "holds"
    monkeypatch.setattr("circuitry.rules.proof.prove", fails)
    found = validate(path)
    assert found["ok"] and [rule["result"] for rule in found["rules"]] == ["undecided"]
    (warning,) = [each for each in found["warnings"] if "proven" in each]
    assert warning.endswith(
        "this rule can't be proven: pay runs at most once (the check itself has failed, "
        "which is no mistake of yours: TypeError: no such thing)"
    )
