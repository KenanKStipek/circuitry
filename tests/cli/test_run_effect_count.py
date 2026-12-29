"""How many effects ``cof run`` says that ran (#1075): the steps, without the
documents that they are in. ``totals.effects_run`` in the state counts both."""

from __future__ import annotations

import json
import re
from pathlib import Path
from typing import Any

import pytest

pytest.importorskip("typer")
from typer.testing import BytesIOCopy, CliRunner

from circuitry.cli.app import app

Effect = dict[str, Any]


def says(name: str, **more: Any) -> Effect:
    return {"type": "yield", "name": name, "template": name, **more}


def asks(name: str, **more: Any) -> Effect:
    return {"type": "prompt", "name": name, "template": name, **more}


def fails(name: str, **more: Any) -> Effect:
    params = {"mode": "parse", "input": "{"}
    return {"type": "tool", "name": name, "provider": "json", "params": params, **more}


def twice(*body: Effect, **more: Any) -> Effect:
    return {"type": "loop", "each": {"in": "input.items", "as": "item"}, "body": list(body), **more}


def when(condition: str, *then: Effect, **more: Any) -> Effect:
    return {"type": "if", "if": {"mode": "cel", "expr": condition}, "then": list(then), **more}


def group(name: str, *effects: Effect, **more: Any) -> Effect:
    return {"type": "dynamic", "name": name, "effects": list(effects), **more}


def inline(name: str, *effects: Effect, **more: Any) -> Effect:
    return {"type": "use", "name": name, "inline": json.dumps({"effects": effects}), **more}


def plans(name: str = "r", **more: Any) -> Effect:
    return {"type": "reflector", "name": name, "effects": [asks("propose_steps")], **more}


def plan(*effects: Effect, done: bool = False) -> dict[str, str]:
    return {"text": json.dumps({"done": done, "effects": effects})}


CHILD = {"effects": [says("one"), says("two")]}
LONG = "one two three four five six seven eight nine ten\n\n" * 2
ONE_PLAN = {"prime.r.inner.propose_steps": [plan(says("a"), says("b"))]}
#: The planner's answer, for a prompt that is split into a plan of its own.
CHUNKS = json.dumps(
    {
        "say": "two",
        "chunks": [{"name": "x", "job": "x"}, {"name": "y", "job": "y"}],
        "yaml": json.dumps({"effects": [says("x"), says("y"), says("merge")]}),
    }
)

#: What it is, the effects, what the models say, the number shown, `effects_run`.
CASES: list[tuple[str, list[Effect], dict[str, Any], int, int]] = [
    ("one step", [says("a")], {}, 1, 2),
    ("two steps", [says("a"), says("b")], {}, 2, 3),
    ("a group", [group("g", says("a"), says("b"))], {}, 3, 4),
    ("a tree", [group("g", says("a"), says("b"), flow="tree")], {}, 3, 4),
    ("a named if", [when("true", says("a"), name="i")], {}, 2, 3),
    ("an if without a name", [when("true", says("a"))], {}, 1, 2),
    ("an if that takes no way", [when("false", says("a"), name="i")], {}, 1, 2),
    ("a named loop", [twice(says("a"), says("b"), name="l")], {}, 5, 6),
    ("a loop without a name", [twice(says("a"))], {}, 2, 3),
    ("a tree loop", [twice(says("a"), says("b"), name="l", flow="tree")], {}, 5, 6),
    ("a tree loop without a name", [twice(says("a"), flow="tree")], {}, 2, 3),
    ("a use with a path", [{"type": "use", "name": "u", "path": "child.yml"}], {}, 3, 4),
    (
        "a use that gives outputs",
        [{"type": "use", "name": "u", "path": "child.yml", "outputs": {"o": "prime.two.value"}}],
        {}, 3, 4,
    ),
    ("an inline use", [inline("u", says("a"))], {}, 2, 3),
    ("a use in a use", [inline("u", inline("v", says("a")))], {}, 3, 4),
    ("a use in a tree loop", [twice(inline("u", says("a")), name="l", flow="tree")], {}, 5, 6),
    # The reflector, the step that plans, and those of the plan.
    ("a reflector", [plans()], ONE_PLAN, 4, 7),
    ("a reflector with a generated_key", [plans(generated_key="made")], ONE_PLAN, 4, 7),
    (
        "a reflector that plans twice",
        [plans(max_iterations=2)],
        {"prime.r.inner.propose_steps": [plan(says("a")), plan(says("b"), says("c"))]},
        6, 11,
    ),
    (
        "a reflector that is done at once",
        [plans()],
        {"prime.r.inner.propose_steps": [plan(done=True)]},
        2, 4,
    ),
    (
        "a reflector in a tree loop",
        [twice(plans(), name="l", flow="tree")],
        {f"prime.l.iter_{i}.r.inner.propose_steps": [plan(says("a"))] for i in (0, 1)},
        7, 12,
    ),
    (
        "a reflector in a loop without a name",
        [twice(plans())],
        {"prime.r.inner.propose_steps": [plan(says("a")), plan(says("a"))]},
        6, 11,
    ),
    (
        "a reflector in a tree in a use",
        [inline("u", group("g", plans(), says("b"), flow="tree"))],
        {"prime.u.g.r.inner.propose_steps": [plan(says("a"))]},
        6, 9,
    ),
    (
        "a reflector in a plan",
        [plans(allow_tools=[])],
        {
            "prime.r.inner.propose_steps": [plan(plans("s"))],
            "prime.r.generated.iter_0.s.inner.propose_steps": [plan(says("a"))],
        },
        5, 10,
    ),
    (
        "steps with the names of a reflector's documents",
        [group("r", says("inner"), group("generated", says("a")))],
        {}, 4, 5,
    ),
    (
        "a prompt that is too long, in two parts",
        [asks("big", template="{{{input.long}}}", split={"budget_tokens": 20})],
        {f"prime.big.parts.iter_{i}.map": [{"text": "part"}] for i in (0, 1)},
        4, 5,  # The prompt, the loop over the parts, and the two.
    ),
    (
        "a prompt that a planner splits",
        [asks("hard", template="Analyze, compare and justify every step in depth. " * 9)],
        {"prime.hard.plan": [{"text": CHUNKS}]},
        11, 12,  # The prompt, the planner's seven steps, and the three of its plan.
    ),
    ("a disabled step", [says("idle"), says("b")], {}, 1, 3),
    ("a disabled group", [group("idle", says("a")), says("b")], {}, 1, 3),
    ("a failed step that is skipped", [fails("a", on_error="skip"), says("b")], {}, 2, 3),
    ("a step that is tried again", [fails("a", on_error="skip", retries={"max_attempts": 2})], {}, 1, 2),
    ("only a report", [{"type": "report", "message": "hello"}], {}, 0, 1),
]


@pytest.fixture(autouse=True)
def folder(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.chdir(tmp_path)
    monkeypatch.setattr("circuitry.cli.last_run.LAST_RUN_PATH", tmp_path / "home" / "last-run.json")
    monkeypatch.setattr("circuitry.cli.app._LAST_RUN_PATH", tmp_path / "home" / "last-run.json")
    # (Only on a terminal does a run say more than its state.)
    monkeypatch.setattr(BytesIOCopy, "isatty", lambda self: True)
    Path("child.yml").write_text(json.dumps(CHILD), encoding="utf-8")
    Path("profiles").mkdir()
    Path("profiles/usual.yml").write_text("effects: {idle: {enabled: false}}", encoding="utf-8")
    Path("in.json").write_text(json.dumps({"items": [1, 2], "long": LONG}), encoding="utf-8")


def cof(
    effects: list[Effect], *args: str, replies: dict[str, Any] | None = None, code: int = 0,
    planner: bool = False,
) -> str:
    """What a run of a document with *effects* says at its end."""
    document = json.dumps({"effects": effects})
    Path("doc.yml").write_text(document, encoding="utf-8")
    Path("replies.yaml").write_text(json.dumps(replies or {}), encoding="utf-8")
    runtime: dict[str, Any] = {"adapters": {"scripted": {"replies_file": "replies.yaml"}}}
    if planner:
        runtime["complexity"] = {
            "scoring": {"enabled": True},
            "decomposition": {"enabled": True, "threshold": 1},
        }
    config = {"default_adapter": "scripted", "default_model": "m", "runtime": runtime}
    Path("config.json").write_text(json.dumps(config), encoding="utf-8")
    if '"idle"' in document:
        args = (*args, "--profile", "usual")
    result = CliRunner().invoke(app, ["run", "doc.yml", "-c", "config.json", *args])
    said = re.sub(r"\x1b\[[0-9;]*m", "", result.output)
    assert result.exit_code == code, said
    return said


def shown(said: str, line: str = "Totals") -> str:
    found = re.search(rf"^{line}: [\d.]+s  ·  (\d+ effects?)  ·  ", said, re.MULTILINE)
    assert found, said
    return found[1]


def effects(count: int) -> str:
    return "1 effect" if count == 1 else f"{count} effects"


def last_run(name: str) -> dict[str, Any]:
    state = json.loads(Path(name).read_text(encoding="utf-8"))
    return dict(state["runtime"]["last_run"])


@pytest.mark.parametrize(
    ("steps", "replies", "count", "in_the_state"),
    [case[1:] for case in CASES],
    ids=[case[0] for case in CASES],
)
def test_the_totals_line_counts_the_steps(
    steps: list[Effect], replies: dict[str, Any], count: int, in_the_state: int
) -> None:
    said = cof(
        steps, "--state", "in.json", "--out", "run.json",
        replies=replies, planner="prime.hard.plan" in replies,
    )
    assert shown(said) == effects(count)
    assert last_run("run.json")["totals"]["effects_run"] == in_the_state


def test_a_failed_run_counts_the_step_that_failed_and_none_after_it() -> None:
    said = cof([says("a"), fails("b"), says("c")], "--out", "run.json", code=1)
    assert shown(said) == "2 effects"
    assert last_run("run.json")["totals"]["effects_run"] == 3


def test_a_resumed_run_counts_no_step_that_was_kept() -> None:
    steps = [says("a"), group("g", says("b")), asks("c"), says("d")]
    cof(steps, "--out", "run.json", replies={"prime.c": [{"error": {"kind": "not_found"}}]}, code=1)
    said = cof(
        steps, "--state", "run.json", "--resume", "last", "--out", "new.json",
        replies={"prime.c": [{"text": "c"}]},
    )
    assert shown(said) == "2 effects"
    assert last_run("new.json")["totals"]["effects_run"] == 3


def test_a_run_from_a_step_counts_what_it_reuses_in_the_same_way() -> None:
    steps = [says("idle"), plans(), group("g", says("inner")), says("z")]
    first = cof(steps, "--out", "run.json", replies=ONE_PLAN)
    assert shown(first) == "7 effects"
    said = cof(steps, "--state", "run.json", "--from", "prime.z", "--out", "new.json")
    assert shown(said) == "1 effect"
    assert shown(said, "Reused") == "6 effects"
    assert last_run("new.json")["reused"]["effects"] == 9


def test_the_first_example_has_one_effect() -> None:
    cof([])  # For its config.
    Path("replies.yaml").write_text('{"prime.greet": [{"text": "Hi"}]}', encoding="utf-8")
    arguments = ["run", "learn/hello", "-e", "name=World", "-c", "config.json"]
    result = CliRunner().invoke(app, arguments)
    assert shown(re.sub(r"\x1b\[[0-9;]*m", "", result.output)) == "1 effect"
