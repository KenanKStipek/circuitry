"""`cof check` proves the ``rules:`` of a document, and a run refuses one that can be
broken (#1318)."""

from __future__ import annotations

import json
import re
import sys
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from typing import Any

import pytest
import yaml
from typer.testing import CliRunner

from circuitry import allowlist_gate, capability_gate
from circuitry.cli.app import app
from circuitry.core import document_rules
from circuitry.core.use import _validate_inline_yaml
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


@pytest.mark.parametrize("on_error", ["fail", "skip"])
def test_a_tool_that_a_profile_names_and_that_isn_t_allowed_ends_the_run(
    tmp_path: Path, on_error: str
) -> None:
    """Whatever the step's `on_error` says."""
    look = {"type": "tool", "name": "look", "provider": "json", "on_error": on_error}
    look["params"] = {"mode": "parse", "input": "1"}
    rule = {"step": "done", "always": True}
    done = {"type": "yield", "name": "done", "template": "x"}
    path = write(tmp_path, "doc.yml", {"effects": [look, done], "rules": [rule]})
    config = write(tmp_path, "config.json", json.dumps({"enabled_tools": ["json", "fs"]}))
    for provider, is_allowed in (("fs", True), ("shell", False)):
        write(tmp_path, "other.yaml", {"effects": {"look": {"provider": provider}}})
        code, output = cof("run", path, "--config", config, "--profile", str(tmp_path / "other"))
        assert code == (0 if is_allowed and on_error == "skip" else 1)
        assert ("this rule can be broken: done always runs" in output) is (code == 1)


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


NOTIFY = {
    "effects": [{"type": "prompt", "name": "notify", "template": "Write to them."}],
    "rules": [{"step": "notify", "at_most": 1}],
}


@pytest.mark.parametrize("is_used", [False, True])
def test_a_prompt_is_tried_as_often_as_the_settings_say(tmp_path: Path, is_used: bool) -> None:
    config = write(tmp_path, "config.json", json.dumps({"runtime": {"default_prompt_retries": 2}}))
    path = write(tmp_path, "notify.yml", NOTIFY)
    if is_used:
        uses = {"type": "use", "name": "inner", "path": "notify.yml"}
        path = write(tmp_path, "doc.yml", {"effects": [uses]})
    assert check(path)[0] == 0
    for command in ("check", "run"):
        code, output = cof(command, path, "--config", config, "--skip-preflight")
        assert code == 1
        assert "this rule can be broken: notify runs at most once" in output
        assert "runs for the second time" in output
    # What the step says itself goes before.
    step = {**NOTIFY["effects"][0], "retries": {"max_attempts": 1}}
    write(tmp_path, "notify.yml", {**NOTIFY, "effects": [step]})
    assert cof("check", path, "--config", config, "--skip-preflight")[0] == 0


def test_so_is_one_in_a_document_that_a_run_comes_to(tmp_path: Path) -> None:
    path = write(tmp_path, "notify.yml", NOTIFY)
    for _ in range(2):
        assert document_rules.broken_rules(NOTIFY, root_path=path, runtime={}) == []
        runtime = {"default_prompt_retries": 2}
        (found,) = document_rules.broken_rules(NOTIFY, root_path=path, runtime=runtime)
        assert "notify runs at most once" in found
        # Also if a model has written it, or it is in an `inline:`.
        assert _validate_inline_yaml(yaml.safe_dump(NOTIFY)) == (True, [])
        assert _validate_inline_yaml(yaml.safe_dump(NOTIFY), runtime)[0] is False


def test_what_a_run_may_use_is_part_of_what_is_known_of_a_document(tmp_path: Path) -> None:
    """One run may use a tool, and the next one in the same program may not."""
    step = {"type": "tool", "name": "pay", "provider": "shell", "on_error": "skip"}
    step["params"] = {"command": "true", "allowed_commands": ["true"]}
    told = {"type": "yield", "name": "told", "template": "Done."}
    document = {"effects": [step, told], "rules": [{"step": "told", "always": True}]}
    path = write(tmp_path, "doc.yml", document)
    tools: dict[str, Any] = {}
    allowlist_gate.install_allowlists(tools, enabled_adapters=None, enabled_tools=["ask"])
    ceiling: dict[str, Any] = {}
    capability_gate.install_capability_ceiling(ceiling, frozenset(), None)
    for _ in range(2):
        assert document_rules.broken_rules(document, root_path=path, runtime={}) == []
        for runtime in (tools, ceiling):
            (found,) = document_rules.broken_rules(document, root_path=path, runtime=runtime)
            assert "told always runs" in found



def test_steps_at_the_same_time_share_what_has_been_proven(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setattr(document_rules, "_FOUND", {})
    before = sys.getswitchinterval()
    sys.setswitchinterval(1e-6)

    def look(number: int) -> list[str]:
        document = {
            "effects": [{"type": "yield", "name": f"n{number % 90}", "template": "x"}],
            "rules": [{"step": f"n{number % 90}", "at_most": 1}],
        }
        return document_rules.broken_rules(document, root_path=None)

    try:
        with ThreadPoolExecutor(8) as pool:
            assert not any(pool.map(look, range(1500)))
    finally:
        sys.setswitchinterval(before)
    assert 0 < len(document_rules._FOUND) <= 64


@pytest.mark.parametrize("on_error", ["fail", "skip"])
def test_the_rules_of_an_inline_document_are_looked_at_before(tmp_path: Path, on_error: str) -> None:
    uses = {"type": "use", "name": "inner", "inline": yaml.safe_dump(CHILD), "on_error": on_error}
    outer = {"type": "use", "name": "outer", "inline": yaml.safe_dump({"effects": [uses]})}
    for effects in ([uses], [outer]):
        path = write(tmp_path, "doc.yml", {"effects": effects})
        report = check_json(path)
        assert report["ok"] is (on_error == "skip")
        (problem,) = report["problems"]
        assert problem["code"] == "child-document"
        assert problem["document_path"] == "effects[0]"
        assert problem["message"].startswith(
            "inline 'inner': rules[0]: this rule can be broken: unlock always runs after lock\n"
        )
    # What the run doesn't look at is no mistake, and what a tag puts in isn't known.
    write(tmp_path, "doc.yml", {"effects": [{**uses, "validate": False}]})
    assert check_json(path)["problems"] == []
    text = f"{uses['inline']}# {{{{input.more}}}}\n"
    write(tmp_path, "doc.yml", {"effects": [{**uses, "inline": text}]})
    assert check_json(path)["problems"] == []


def test_one_that_can_t_be_proven_in_an_inline_document_is_a_warning(tmp_path: Path) -> None:
    child = {"effects": [PLAN, sh("pay")], "rules": [{"step": "pay", "at_most": 1}]}
    uses = {"type": "use", "name": "inner", "inline": yaml.safe_dump(child)}
    report = check_json(write(tmp_path, "doc.yml", {"effects": [uses]}))
    assert report["ok"] is True
    (warning,) = report["warnings"]
    assert warning == (
        "inline 'inner': rules[0]: this rule can't be proven: pay runs at most once "
        "(plan: a model writes its steps during the run)"
    )


def test_an_inline_document_finds_what_it_uses_beside_the_one_around_it(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Not in the folder that the run starts in, where another file has that name."""
    there = tmp_path / "there"
    here = tmp_path / "here"
    there.mkdir()
    here.mkdir()
    monkeypatch.chdir(here)
    write(here, "deep.yml", {"effects": [sh("work")]})
    write(there, "deep.yml", {"effects": [sh("work", retries={"max_attempts": 2})]})
    child = {
        "effects": [{"type": "use", "name": "deep", "path": "deep.yml"}],
        "rules": [{"step": "work", "at_most": 1}],
    }
    uses = {"type": "use", "name": "inner", "inline": yaml.safe_dump(child)}
    path = write(there, "doc.yml", {"effects": [uses]})
    for command in ("check", "run"):
        code, output = cof(command, path)
        assert code == 1
        assert "this rule can be broken: work runs at most once" in output


@pytest.mark.parametrize(
    ("rule", "keys", "is_ok"),
    [
        ({"step": "unlock", "always_after": "lock"}, {}, False),
        ({"step": "unlok", "always": True}, {}, False),
        # The run doesn't look at them.
        ({"step": "unlock", "always_after": "lock"}, {"validate": False}, True),
        ({"step": "unlok", "always": True}, {"validate": False}, True),
        # What is no rule isn't taken for one.
        ("unlock", {}, True),
        ({"step": "unlock"}, {}, True),
    ],
)
def test_the_rules_of_a_document_from_a_library(
    tmp_path: Path, rule: Any, keys: dict[str, Any], is_ok: bool
) -> None:
    library = tmp_path / "library"
    library.mkdir()
    write(library, "child.yml", {**CHILD, "rules": [rule]})
    sources = [{"type": "folder", "path": str(library)}]
    config = {"runtime": {"library": {"sources": sources}}}
    write(tmp_path, "config.json", json.dumps(config))
    uses = {"type": "use", "name": "inner", "ref": "child", **keys}
    path = write(tmp_path, "doc.yml", {"effects": [uses]})
    code, output = cof(
        "check", path, "--config", tmp_path / "config.json", "--skip-preflight", "--json"
    )
    report = json.loads(output)
    assert report["ok"] is is_ok, report
    assert code == (0 if is_ok else 1)
    assert (report["problems"] == []) is is_ok


def test_validate_yaml_says_it_too() -> None:
    done = ValidateYamlPlugin().execute(params={"yaml": yaml.safe_dump(CHILD)})
    assert done.value["ok"] is False
    assert done.value["errors"][0].startswith("rules[0]: this rule can be broken: ")
