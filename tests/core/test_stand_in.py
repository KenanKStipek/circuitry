"""Stand-ins: the step doesn't begin, and has its value (#1319)."""

from __future__ import annotations

from pathlib import Path
from typing import Any

import pytest
import yaml

from circuitry.cli.config import CircuitryConfig
from circuitry.cli.runtime_shim import RunRequest, RunResult, run
from circuitry.core.stand_in import StandIns


def _touch(name: str, file: Path) -> dict[str, Any]:
    params = {"command": "touch", "args": [str(file)], "allowed_commands": ["touch"]}
    return {"name": name, "type": "tool", "provider": "shell", "params": params}


def _run(tmp_path: Path, document: dict[str, Any], stand_ins: StandIns, **more: Any) -> RunResult:
    path = tmp_path / "doc.yml"
    path.write_text(yaml.safe_dump(document, sort_keys=False))
    request = {
        "orchestration_path": path, "state_path": None, "out_path": None, "dry_run": False,
        "validate_only": False, "config": CircuitryConfig(default_adapter="scripted", default_model="m"), "trust_document": True,
        "skip_preflight": True, "stand_ins": stand_ins, "leaves_no_trace": True,
    }  # fmt: skip
    return run(RunRequest(**{**request, **more}))


def _in(kind: str, step: dict[str, Any], tmp_path: Path) -> dict[str, Any]:
    """A step that has *step* in it, as each kind of container has one."""
    here = {"name": "around", "type": kind}
    if kind == "dynamic":
        return {**here, "effects": [step]}
    if kind == "tree":
        return {**here, "type": "dynamic", "flow": "tree", "effects": [step]}
    if kind == "if":
        return {**here, "if": {"mode": "cel", "expr": "true"}, "then": [step]}
    if kind in ("loop", "loop-tree"):
        flow = "tree" if kind == "loop-tree" else "chain"
        return {**here, "type": "loop", "flow": flow, "each": {"in": "input.items"}, "body": [step]}
    (tmp_path / "child.yml").write_text(yaml.safe_dump({"effects": [step]}))
    if kind == "use":
        return {**here, "path": "child.yml"}
    return {**here, "type": "use", "inline": yaml.safe_dump({"effects": [step]})}


KINDS = ("dynamic", "tree", "if", "loop", "loop-tree", "use", "inline")


@pytest.mark.parametrize("named", ["pay", "around.pay"])
@pytest.mark.parametrize("kind", KINDS)
def test_a_step_with_a_stand_in_never_begins(tmp_path: Path, kind: str, named: str) -> None:
    file = tmp_path / "paid"
    document = {"effects": [_in(kind, _touch("pay", file), tmp_path)]}
    state = {"input": {"items": [1, 2]}}
    result = _run(tmp_path, document, StandIns(({named: {"sum": 3}},)), initial_state=state)
    assert result.ok, result.error
    assert not file.exists()
    around = result.state["prime"]["around"]
    nodes = [around["iter_0"]["pay"], around["iter_1"]["pay"]] if "loop" in kind else [around["pay"]]
    for node in nodes:
        assert node["value"] == {"sum": 3}
        assert node["meta"]["stand_in"] is True
        assert node["meta"]["completed_at"]


@pytest.mark.parametrize("kind", KINDS)
def test_one_that_nobody_allowed_never_begins_either(tmp_path: Path, kind: str) -> None:
    file = tmp_path / "paid"
    document = {"effects": [_in(kind, _touch("pay", file), tmp_path)]}
    state = {"input": {"items": [1]}}
    stand_ins = StandIns()
    result = _run(tmp_path, document, stand_ins, initial_state=state)
    assert not result.ok
    assert "around.pay can do something outside of this run" in (result.error or "")
    assert stand_ins.refused == {"around.pay"}
    assert not file.exists()

    allowed = _run(tmp_path, document, StandIns(real=frozenset({"pay"})), initial_state=state)
    assert allowed.ok, allowed.error
    assert file.exists()


def test_a_path_stands_for_one_step_and_the_first_values_win(tmp_path: Path) -> None:
    steps = [_touch("pay", tmp_path / "a"), {"name": "other", "type": "dynamic", "effects": [_touch("pay", tmp_path / "b")]}]
    values = StandIns(({"pay": "of the case"}, {"other.pay": "of the file"}))
    prime = _run(tmp_path, {"effects": steps}, values).state["prime"]
    assert [prime["pay"]["value"], prime["other"]["pay"]["value"]] == ["of the case"] * 2

    values = StandIns(({"pay": "all", "other.pay": "one"},))
    prime = _run(tmp_path, {"effects": steps}, values).state["prime"]
    assert [prime["pay"]["value"], prime["other"]["pay"]["value"]] == ["all", "one"]


def test_what_is_in_a_step_with_a_stand_in_doesnt_run(tmp_path: Path) -> None:
    file = tmp_path / "paid"
    for kind in KINDS:
        document = {"effects": [_in(kind, _touch("pay", file), tmp_path)]}
        result = _run(tmp_path, document, StandIns(({"around": False},)))
        assert result.ok, result.error
        assert result.state["prime"]["around"]["value"] is False
        assert "pay" not in result.state["prime"]["around"]
    assert not file.exists()


def test_a_prompt_with_a_stand_in_needs_no_model_and_renders_nothing(tmp_path: Path) -> None:
    ask = {"name": "ask", "type": "prompt", "template": "{{{input.nowhere}}}"}
    told = {"name": "told", "type": "yield", "template": "{{{prime.ask.value}}}"}
    result = _run(tmp_path, {"effects": [ask, told]}, StandIns(({"ask": "yes"},)))
    assert result.ok, result.error
    assert result.state["prime"]["told"]["value"] == "yes"


def test_a_run_without_a_trace_has_no_plugins_and_saves_nothing(tmp_path: Path) -> None:
    folder = tmp_path / "runs"
    document = {
        "runtime": {"persistence": {"enabled": True, "backend": "jsonl", "path": str(folder / "x.jsonl")}},
        "plugins": ["nowhere_to_be_found"],
        "effects": [{"name": "a", "type": "yield", "template": "a"}],
    }
    result = _run(tmp_path, document, StandIns())
    assert result.ok, result.error
    assert "persistence" not in result.state["runtime"]
    assert result.state["runtime"]["plugins"]["configured"] == []
    assert not folder.exists()
    document["effects"] = [{"name": "a", "type": "tool", "provider": "math", "params": {"expression": "1/0"}}]
    failed = _run(tmp_path, document, StandIns())
    assert not failed.ok
    assert failed.state["runtime"]["plugins"]["configured"] == []
    assert not folder.exists()


@pytest.mark.parametrize("kind", ["dynamic", "tree", "if", "loop", "loop-tree", "use"])
def test_a_run_can_end_after_a_step_with_a_stand_in(tmp_path: Path, kind: str) -> None:
    after = {"name": "after", "type": "yield", "template": "after"}
    document = {"effects": [_in(kind, _touch("pay", tmp_path / "paid"), tmp_path), after]}
    until = "prime.around.iter_0.pay" if "loop" in kind else "prime.around.pay"
    state = {"input": {"items": [1]}}
    stand_ins = StandIns(({"pay": 1},))
    result = _run(tmp_path, document, stand_ins, initial_state=state, until_path=until)
    assert result.ok, result.error
    assert result.state["runtime"]["last_run"]["stopped_after"] == until
    assert "after" not in result.state["prime"]


def test_a_refusal_that_an_on_error_hides_is_still_known(tmp_path: Path) -> None:
    file = tmp_path / "paid"
    steps = [{"name": "around", "type": "dynamic", "on_error": "skip", "effects": [{**_touch("pay", file), "on_error": "skip"}]}]
    stand_ins = StandIns()
    result = _run(tmp_path, {"effects": steps}, stand_ins)
    assert result.ok, result.error
    assert stand_ins.refused == {"around.pay"}
    assert not file.exists()


def test_a_step_in_a_finally_has_its_stand_in_too(tmp_path: Path) -> None:
    file = tmp_path / "paid"
    steps = [{"name": "a", "type": "yield", "template": "a"}]
    document = {"effects": steps, "finally": [_touch("pay", file)]}
    result = _run(tmp_path, document, StandIns(({"pay": None},)), until_path="prime.a")
    assert result.ok, result.error
    assert result.state["prime"]["pay"]["meta"]["stand_in"] is True
    assert result.state["prime"]["pay"]["value"] is None
    assert not file.exists()


def test_a_plan_is_held_to_the_same(tmp_path: Path) -> None:
    """A plan with a step that nobody knew of beforehand, from a planner with a stand-in. What
    the plan may use is what the document uses, also where that has a stand-in."""
    file = tmp_path / "paid"
    plan = yaml.safe_dump({"effects": [_touch("pay", file)]})
    think = {
        "name": "think", "type": "reflector", "plan_from_step": "planner", "max_iterations": 1,
        "effects": [{"name": "planner", "type": "prompt", "template": "Plan."}],
    }  # fmt: skip
    document = {"effects": [_touch("own", tmp_path / "own"), think]}
    values = ({"planner": plan, "own": "done"},)
    stand_ins = StandIns(values)
    assert not _run(tmp_path, document, stand_ins).ok
    assert {path.rpartition(".")[2] for path in stand_ins.refused} == {"pay"}
    assert not file.exists()
    allowed = _run(tmp_path, document, StandIns(values, frozenset({"pay"})))
    assert allowed.ok, allowed.error
    assert file.exists()
    assert not (tmp_path / "own").exists()


@pytest.mark.parametrize("ends_first", [False, True])
def test_a_question_that_isnt_asked_needs_no_default(tmp_path: Path, ends_first: bool) -> None:
    question = {"question": "Really?", "options": ["yes", "no"]}
    asks = {"name": "sure", "type": "tool", "provider": "ask", "params": question}
    document = {"effects": [{"name": "first", "type": "yield", "template": "x"}, asks]}
    if ends_first:
        result = _run(tmp_path, document, StandIns(), until_path="prime.first")
    else:
        result = _run(tmp_path, document, StandIns(({"sure": "no"},)))
    assert result.ok, result.error
    result = _run(tmp_path, document, StandIns(real=frozenset({"sure"})))
    assert not result.began
    assert "have no default: prime.sure" in (result.error or "")
