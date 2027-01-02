"""What ``docs/rules.md`` shows is what ``cof check`` says (#1318)."""

from __future__ import annotations

import json
import re
import shutil
from pathlib import Path
from typing import Any

import yaml

from circuitry.cli.runtime_shim import validate

DOCS = Path(__file__).resolve().parents[2] / "docs"
PAGE = DOCS / "rules.md"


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


def test_the_rules_for_the_guidebook_s_agent_hold(tmp_path: Path) -> None:
    folder = tmp_path / "agent"
    shutil.copytree(DOCS / "guidebook" / "examples" / "issue-to-pr", folder)
    text = (folder / "agent.yml").read_text(encoding="utf-8")
    checked = _checked(folder, "agent.yml", f"{text}\n{_blocks('yaml')[1]}")
    assert checked["errors"] == []
    assert [(rule["result"], rule["unless_stopped"]) for rule in checked["rules"]] == [
        ("holds", False)
    ] * 3


def test_what_the_page_says_of_conditions(tmp_path: Path) -> None:
    def says(asks: str, when: str, **more: Any) -> str:
        check = {"type": "prompt", "name": "check", "template": "?", "prompt_type": "json", "schema": {}, **more}
        last = {"type": "yield", "name": "last", "template": "x"}
        document = {
            "interface": {"inputs": {"most": {"type": "number"}}},
            "effects": [check, {"type": "if", "if": {"mode": "cel", "expr": asks}, "then": [last]}],
            "rules": [{"step": "last", "only_after": "check", "when": when}],
        }
        checked = _checked(tmp_path, "asks.yml", json.dumps(document))
        assert "rules" in checked, (asks, more, checked["errors"])
        return str(checked["rules"][0]["result"])

    value = "state.prime.check.value"
    assert says(f"{value} >= 0.8", "value > 0.5") == "holds"
    assert says(f"{value} in ['a', 'b']", "value != 'c'") == "holds"
    assert says(f"size({value}) > 0", "value != ''") == "holds"
    assert says(f"{value}.startsWith('ok')", "value.startsWith('ok')") == "holds"
    assert says(f"{value}.startsWith('ok')", "!value.startsWith('no')") == "undecided"
    assert says(f"{value} > state.input.most", "value != null") == "undecided"
    assert says(value, "value == true") == "broken"
    assert says(value, "value == true", prompt_type="boolean") == "holds"
    assert says(value, "value == true", schema={"type": "boolean"}) == "holds"


def test_the_question_to_ask_instead_is_proven(tmp_path: Path) -> None:
    step = "{name: %s, type: tool, provider: shell, params: {command: x, allowed_commands: [x]}%s}"
    looks = '{mode: search, pattern: passed, input: "{{prime.tests.value}}"}'

    def rule_behind(condition: str, rule: str, on_error: str = "") -> dict[str, Any]:
        return _checked(tmp_path, "deploy.yml", "\n".join([
            "effects:",
            "  - " + step % ("tests", on_error),
            "  - {name: passed, type: tool, provider: regex, params: " + looks + "}",
            "  - type: if",
            '    if: {mode: cel, expr: "' + condition + '"}',
            "    then:",
            "      - " + step % ("deploy", ""),
            "rules:",
            "  - " + rule,
        ]))  # fmt: skip

    rule = """{step: deploy, only_after: tests, when: "value.contains('passed')"}"""
    checked = rule_behind("state.prime.passed.value != null", rule)
    assert checked["ok"], checked["errors"]
    (warning,) = [each for each in checked["warnings"] if "proven" in each]
    assert f"Warning: {warning}\n" in _blocks("text")
    instead = "state.prime.tests.value.contains('passed')"
    assert f'`if: "{instead}"`' in PAGE.read_text("utf-8")
    assert rule_behind(instead, rule)["rules"][0]["result"] == "holds"
    # How the program has ended, can be asked, too.
    for well in ("state.prime.tests.meta.error == null", "state.prime.tests.meta.exit_code == 0"):
        assert f"`{well}`" in PAGE.read_text("utf-8")
        checked = rule_behind(well, "{step: deploy, only_after: tests}", ", on_error: skip")
        assert checked["rules"][0]["result"] == "holds"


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
        block for block in _blocks("text") if block.startswith("Warning: plan.yml")
    ]
