"""What ``docs/rules.md`` shows is what ``cof check`` says (#1318)."""

from __future__ import annotations

import json
import re
from pathlib import Path
from typing import Any

import yaml

from circuitry.cli.runtime_shim import validate

PAGE = Path(__file__).resolve().parents[2] / "docs" / "rules.md"


def _blocks(language: str) -> list[str]:
    return re.findall(rf"^```{language}\n(.*?)^```$", PAGE.read_text("utf-8"), re.MULTILINE | re.DOTALL)


def _checked(folder: Path, name: str, text: str) -> dict[str, Any]:
    (folder / name).write_text(text, encoding="utf-8")
    return validate(folder / name)


def _shown(errors: list[str]) -> str:
    return "".join(f" - {error}\n" for error in errors)


def test_the_first_document_breaks_two_rules_in_the_ways_shown(tmp_path: Path) -> None:
    text = _blocks("yaml")[0]
    checked = _checked(tmp_path, "refund.yml", text)
    assert _shown(checked["errors"]) == _blocks("text")[0].split("Invalid\n")[1]
    shown = json.loads("{" + _blocks("json")[0] + "}")["rules"]
    assert [rule for rule in checked["rules"] if rule["line"] != 15] == shown


def test_with_both_mistakes_put_right_all_three_hold(tmp_path: Path) -> None:
    document = yaml.safe_load(_blocks("yaml")[0])
    leaving, reply = document["effects"]
    document["effects"] = leaving["else"]
    document["finally"] = [reply]
    asks = document["effects"][1]["if"]
    asks["expr"] = asks["expr"].replace("leaving.", "")
    checked = _checked(tmp_path, "refund.yml", yaml.safe_dump(document))
    assert checked["ok"], checked["errors"]
    assert [rule["rule"] for rule in checked["rules"] if rule["unless_stopped"]] == [
        "reply always runs"
    ]


def test_a_condition_that_isn_t_followed_goes_both_ways(tmp_path: Path) -> None:
    step = "{name: %s, type: tool, provider: shell, params: {command: x, allowed_commands: [x]}%s}"
    text = "\n".join([
        "effects:",
        "  - " + step % ("check", ", on_error: skip"),
        "  - type: if",
        '    if: {mode: cel, expr: "state.prime.check.meta.exit_code == 0"}',
        "    then:",
        "      - " + step % ("deploy", ""),
        "rules:",
        "  - {step: deploy, at_most: 1}",
        "  - {step: deploy, only_after: check}",
    ])  # fmt: skip
    checked = _checked(tmp_path, "deploy.yml", text)
    assert _shown(checked["errors"]) in _blocks("text")


def test_the_warning_about_a_plan_is_the_one_shown(tmp_path: Path) -> None:
    text = """\
effects:
  - type: reflector
    name: plan
    effects: [{type: prompt, name: propose, template: Plan it.}]
  - {type: yield, name: pay, template: Paid.}
rules:
  - {step: pay, at_most: 1}
"""
    checked = _checked(tmp_path, "plan.yml", text)
    assert checked["ok"]
    assert [f"Warning: {warning}\n" for warning in checked["warnings"]] == [
        block for block in _blocks("text") if block.startswith("Warning")
    ]
