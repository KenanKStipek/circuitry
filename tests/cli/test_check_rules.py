"""`cof check` proves the ``rules:`` of a document, and a run refuses one that can be
broken (#1318)."""

from __future__ import annotations

import json
import re
from pathlib import Path
from typing import Any

import pytest
import yaml
from typer.testing import CliRunner

from circuitry.cli.app import app
from circuitry.core import document_rules
from circuitry.plugins.validate_yaml import ValidateYamlPlugin

PAY = "{name: pay, type: tool, provider: shell, params: {command: pay, allowed_commands: [pay]}}"
REFUND = f"""\
interface:
  inputs: {{mail: {{type: string}}}}
effects:
  - name: leaving
    type: if
    if: {{mode: model, template: "Does this customer say that they will leave us?"}}
    then:
      - {PAY}
    else:
      - {{name: approve, type: tool, provider: ask, params: {{question: Refund?, options: [refund, refuse]}}}}
      - type: if
        if: {{mode: cel, expr: "state.prime.leaving.approve.value == 'refund'"}}
        then:
          - {PAY}
  - {{name: reply, type: prompt, template: "Write a short, friendly reply."}}
rules:
  - {{step: pay, only_after: approve, when: "value == 'refund'"}}
  - {{step: pay, at_most: 1}}
  - {{step: reply, always: true}}
"""


#: A step whose own steps a model writes.
PLAN = {
    "type": "reflector",
    "name": "plan",
    "effects": [{"type": "prompt", "name": "propose_steps", "template": "Plan it."}],
}


def write(folder: Path, name: str, document: Any) -> Path:
    text = document if isinstance(document, str) else yaml.safe_dump(document, sort_keys=False)
    (folder / name).write_text(text)
    return folder / name


def sh(name: str, command: str = "true", **keys: Any) -> dict[str, Any]:
    params = {"command": command, "allowed_commands": [command]}
    return {"type": "tool", "name": name, "provider": "shell", "params": params, **keys}


def cof(*args: str | Path) -> tuple[int, str]:
    done = CliRunner().invoke(app, [str(arg) for arg in args], env={"COLUMNS": "200"})
    return done.exit_code, re.sub(r"\x1b\[[0-9;]*m", "", done.output)


def check(path: Path) -> tuple[int, str]:
    return cof("check", path, "--skip-preflight")


def check_json(path: Path) -> dict[str, Any]:
    code, output = cof("check", path, "--skip-preflight", "--json")
    report = json.loads(output)
    assert code == (0 if report["ok"] else 1)
    return report


def test_a_rule_that_can_be_broken_is_said_at_its_line_with_the_way(tmp_path: Path) -> None:
    code, output = check(write(tmp_path, "refund.yml", REFUND))
    assert code == 1
    assert output.endswith(
        """\
Invalid
 - refund.yml:17: this rule can be broken: pay runs only after approve (value == 'refund')
    leaving      the model says yes
    leaving.pay  runs, and approve hasn't ended before
 - refund.yml:19: this rule can be broken: reply always runs
    leaving  the question fails
    the end  reply never ran
"""
    )


def test_json_has_the_same(tmp_path: Path) -> None:
    report = check_json(write(tmp_path, "refund.yml", REFUND))
    broken = report["problems"]
    assert [each["code"] for each in broken] == ["broken-rule", "broken-rule"]
    assert [each["document_path"] for each in broken] == ["rules[0]", "rules[2]"]
    assert [each["span"]["start"]["line"] for each in broken] == [16, 18]
    assert broken[0]["way"] == [
        {"step": "leaving", "what": "the model says yes"},
        {"step": "leaving.pay", "what": "runs, and approve hasn't ended before"},
    ]
    assert report["rules"] == [
        {"rule": "pay runs only after approve (value == 'refund')", "line": 17, "result": "broken"},
        {"rule": "pay runs at most once", "line": 18, "result": "holds", "unless_stopped": False},
        {"rule": "reply always runs", "line": 19, "result": "broken"},
    ]


def test_one_line_says_that_all_hold(tmp_path: Path) -> None:
    effects = [sh("lock"), sh("work")]
    document = {
        "effects": effects,
        "finally": [sh("unlock")],
        "rules": [{"step": "unlock", "always_after": "lock"}, {"step": "work", "at_most": 1}],
    }
    path = write(tmp_path, "doc.yml", document)
    code, output = check(path)
    assert code == 0
    assert output.endswith("Valid\nAll 2 rules hold, whatever the models say.\n")
    document["rules"].append({"step": "unlock", "always": True})
    _, output = check(write(tmp_path, "doc.yml", document))
    assert output.endswith(
        "All 3 rules hold, whatever the models say.\n"
        " - unlock always runs, unless somebody stops the run\n"
    )
    _, output = check(write(tmp_path, "one.yml", {**document, "rules": [{"step": "work", "at_most": 1}]}))
    assert output.endswith("Its rule holds, whatever the models say.\n")


def test_one_that_can_t_be_decided_is_a_warning_and_never_counted(tmp_path: Path) -> None:
    document = {
        "effects": [PLAN, sh("pay"), {"type": "dynamic", "name": "box", "effects": [sh("work")]}],
        "rules": [{"step": "pay", "at_most": 1}, {"step": "box.work", "at_most": 1}],
    }
    path = write(tmp_path, "doc.yml", document)
    report = check_json(path)
    assert report["ok"] is True
    (doubt,) = [each for each in report["problems"] if each["code"] == "undecided-rule"]
    line = yaml.safe_dump(document, sort_keys=False).splitlines().index("rules:") + 2
    assert doubt["severity"] == "warning"
    assert doubt["message"] == (
        f"doc.yml:{line}: this rule can't be proven: pay runs at most once "
        "(plan: a model writes its steps during the run)"
    )
    assert "1 of 2 rules holds, whatever the models say." in check(path)[1]


def test_nothing_is_said_without_rules(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    def never(*_args: Any, **_keys: Any) -> None:
        raise AssertionError("no outline is made for a document without rules")

    monkeypatch.setattr("circuitry.core.rules_outline.document_outline", never)
    report = check_json(write(tmp_path, "doc.yml", {"effects": [sh("work")]}))
    assert report["ok"] is True
    assert "rules" not in report


def test_a_run_refuses_it_before_its_first_step(tmp_path: Path) -> None:
    made = tmp_path / "made"
    first = sh("first", "touch")
    first["params"]["args"] = [str(made)]
    document = {"effects": [first, sh("reply")], "rules": [{"step": "reply", "always": True}]}
    path = write(tmp_path, "doc.yml", document)
    code, output = cof("run", path)
    assert code == 1
    assert "this rule can be broken: reply always runs" in output
    assert not made.exists()
    document["rules"] = [{"step": "reply", "only_after": "first"}]
    assert cof("run", write(tmp_path, "doc.yml", document))[0] == 0
    assert made.exists()


def test_a_profile_that_switches_a_step_off_counts_for_the_run(tmp_path: Path) -> None:
    document = {
        "effects": [sh("approve"), sh("pay")],
        "rules": [{"step": "pay", "only_after": "approve"}],
    }
    path = write(tmp_path, "doc.yml", document)
    profile = {"effects": {"approve": {"enabled": False}}}
    assert cof("run", path)[0] == 0
    quick = write(tmp_path, "quick.yaml", profile)
    code, output = cof("run", path, "--profile", str(quick.with_suffix("")))
    assert code == 1
    assert "pay runs only after approve" in output


CHILD = {
    "effects": [sh("lock"), sh("unlock")],
    "rules": [{"step": "unlock", "always_after": "lock"}],
}


@pytest.mark.parametrize("on_error", ["fail", "skip"])
def test_the_rules_of_a_used_document_are_proven_for_it_alone(tmp_path: Path, on_error: str) -> None:
    write(tmp_path, "child.yml", CHILD)
    uses = {"type": "use", "name": "inner", "path": "child.yml", "on_error": on_error}
    path = write(tmp_path, "doc.yml", {"effects": [uses]})
    line = yaml.safe_dump(CHILD, sort_keys=False).splitlines().index("rules:") + 2
    report = check_json(path)
    # As with every other mistake in such a document.
    assert report["ok"] is (on_error == "skip")
    (problem,) = report["problems"]
    assert problem["code"] == "child-document"
    assert problem["document_path"].startswith("effects[0]")
    assert problem["message"].startswith(
        f"child.yml:{line}: this rule can be broken: unlock always runs after lock\n"
    )
    assert problem["way"][-1] == {"step": "the end", "what": "unlock never ran after lock"}
    code, output = cof("run", path)
    assert code == (0 if on_error == "skip" else 1)
    if on_error == "fail":
        assert "this rule can be broken: unlock always runs after lock" in output


def test_a_mistake_in_the_rules_of_a_used_document_is_said_too(tmp_path: Path) -> None:
    write(tmp_path, "child.yml", {**CHILD, "rules": [{"step": "unlok", "always": True}]})
    uses = {"type": "use", "name": "inner", "path": "child.yml"}
    report = check_json(write(tmp_path, "doc.yml", {"effects": [uses]}))
    assert "there is no step 'unlok'" in report["errors"][0]


def test_an_inline_document_that_breaks_its_own_rule_doesn_t_run(tmp_path: Path) -> None:
    uses = {"type": "use", "name": "inner", "inline": yaml.safe_dump(CHILD)}
    code, output = cof("run", write(tmp_path, "doc.yml", {"effects": [uses]}))
    assert code == 1
    assert "unlock always runs after lock" in output


def test_what_a_run_comes_to_is_proven_once(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    proven = []
    prove = document_rules.prove_rules
    monkeypatch.setattr(
        document_rules, "prove_rules", lambda *a, **k: proven.append(1) or prove(*a, **k)
    )
    document = {
        "effects": [{"type": "use", "name": "deep", "path": "deep.yml"}, sh("last")],
        "rules": [{"step": "work", "at_most": 1}],
    }
    write(tmp_path, "deep.yml", {"effects": [sh("work")]})
    path = write(tmp_path, "child.yml", document)
    for _ in range(3):
        assert document_rules.broken_rules(document, root_path=path) == []
    assert len(proven) == 1
    # A document that it uses has changed.
    write(tmp_path, "deep.yml", {"effects": [sh("work", retries={"max_attempts": 2})]})
    (found,) = document_rules.broken_rules(document, root_path=path)
    assert "work runs at most once" in found


def test_validate_yaml_says_it_too() -> None:
    done = ValidateYamlPlugin().execute(params={"yaml": yaml.safe_dump(CHILD)})
    assert done.value["ok"] is False
    assert done.value["errors"][0].startswith("rules[0]: this rule can be broken: ")
