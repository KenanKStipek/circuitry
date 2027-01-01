"""Which steps a run can get to, and how many prompts there are at least (#1319)."""

from __future__ import annotations

from pathlib import Path
from typing import Any

import pytest
import yaml

from circuitry.cli.orchestration_loader import load_orchestration_file
from circuitry.core.compiler import compile_orchestration
from circuitry.core.stand_in import (
    STAND_INS_KEY,
    StandInDefinition,
    StandIns,
    with_stand_ins,
)
from circuitry.evals.steps import Reach, Step, reach, read_steps

from .documents import ask, branch, each, group, prompt, shell, text, write

CURATION = Path(__file__).resolve().parents[2] / "src" / "circuitry" / "curation"


def _root(tmp_path: Path, *effects: Any, **more: Any) -> Step:
    document = {"effects": list(effects), **more}
    return read_steps(document, root_path=write(tmp_path, "doc.yml", document))


def _reach(root: Step, until: str | None = None, **values: Any) -> Reach:
    return reach(root, StandIns((values,)), until)


def _paths(steps: list[Step]) -> list[str]:
    return [step.path for step in steps]


@pytest.mark.parametrize(
    ("effects", "until", "fewest"),
    [
        ([prompt("a"), prompt("b")], None, 2),
        ([prompt("a"), prompt("b")], "a", 1),
        ([branch(None, [prompt("a"), prompt("b")], [prompt("c")])], None, 1),
        ([branch(None, [prompt("a")], [], mode="model")], None, 1),
        # It ends after b only in one branch: the other one goes on to c.
        ([branch(None, [prompt("a"), prompt("b")], []), prompt("c")], "b", 1),
        ([each("loop", prompt("a")), prompt("b")], None, 1),
        ([each("loop", prompt("a"), prompt("b"))], "loop.b", 0),
        ([each("loop", prompt("a"), prompt("b")), prompt("c")], "loop.b", 1),
        ([group("g", prompt("a"), prompt("b"), flow="tree"), prompt("c")], "g.a", 2),
        ([group("g", prompt("a")), branch("next", [], [], mode="model")], "g.a", 1),
        # The question of an `if` right after the last step is asked.
        ([prompt("a"), branch("next", [prompt("b")], [], mode="model")], "a", 2),
        ([shell("a", expect={"mode": "model", "template": "Good?"})], None, 1),
        ([text("a"), text("b")], None, 0),
    ],
)
def test_the_fewest_prompts(
    tmp_path: Path, effects: list[Any], until: str | None, fewest: int
) -> None:
    assert _reach(_root(tmp_path, *effects), until).fewest == fewest


def test_a_loop_that_has_to_go_round_asks_each_time(tmp_path: Path) -> None:
    loop = {
        "name": "loop", "type": "loop", "min_iterations": 3, "max_iterations": 5,
        "while": {"mode": "cel", "expr": "true"}, "body": [prompt("a")],
    }  # fmt: skip
    assert _reach(_root(tmp_path, loop)).fewest == 3


def test_what_comes_after_the_last_step_isnt_reached(tmp_path: Path) -> None:
    root = _root(tmp_path, text("a"), shell("pay"), shell("mail"))
    assert _paths(_reach(root, "pay").missing) == ["pay"]
    assert _paths(_reach(root, "a").missing) == []


def test_a_group_that_fails_can_go_on_to_what_comes_after_it(tmp_path: Path) -> None:
    inside = group("g", text("a"), on_error="skip")
    assert _paths(_reach(_root(tmp_path, inside, shell("pay")), "g.a").missing) == ["pay"]


def test_a_finally_always_runs(tmp_path: Path) -> None:
    root = _root(tmp_path, text("a"), text("b"), **{"finally": [shell("clean"), prompt("reply")]})
    found = _reach(root, "a")
    assert _paths(found.missing) == ["clean"]
    assert _paths(found.prompts_of_cleanup) == ["reply"]
    assert found.fewest == 1
    assert not _reach(root, "clean").gets_to_until


def test_nothing_in_a_step_with_a_stand_in_is_reached(tmp_path: Path) -> None:
    root = _root(tmp_path, group("g", shell("pay"), prompt("a")), prompt("b"))
    found = _reach(root, g=None)
    assert (_paths(found.stand_ins), _paths(found.runs), found.fewest) == (["g"], ["b"], 1)
    assert not _reach(root, "g.pay", g=None).gets_to_until


def test_the_steps_of_a_used_document_are_part_of_it(tmp_path: Path) -> None:
    write(tmp_path, "child.yml", {"effects": [prompt("think"), shell("pay")]})
    root = _root(tmp_path, {"name": "child", "type": "use", "path": "child.yml"}, prompt("b"))
    found = _reach(root)
    assert _paths(found.missing) == ["child.pay"]
    assert found.fewest == 2
    assert root.may_have("child.pay") and root.may_have("pay")
    assert not root.may_have("child.nothing") and not root.may_have("nothing")


def test_any_step_can_be_in_what_only_the_run_knows(tmp_path: Path) -> None:
    inline = {"name": "child", "type": "use", "inline": "{{input.document}}"}
    root = _root(tmp_path, text("a"), inline)
    assert root.may_have("whatever") and root.may_have("child.whatever")
    assert not root.may_have("a.whatever") and not root.may_have("other.whatever")
    assert _reach(root).can_ask_a_model


def _inline(text: str, **more: Any) -> dict[str, Any]:
    return {"name": "child", "type": "use", "inline": text, **more}


def test_the_steps_around_a_tag_are_known(tmp_path: Path) -> None:
    child = yaml.safe_dump({"effects": [prompt("think", template="{{input.text}}"), shell("pay")]})
    root = _root(tmp_path, _inline(child), prompt("b"))
    found = _reach(root)
    assert _paths(found.prompts) == ["child.think", "b"]
    assert _paths(found.missing) == ["child.pay"]
    assert found.fewest == 2
    # The tag can bring others.
    assert _paths(found.open) == ["child"] and root.may_have("child.whatever")
    assert _paths(_reach(root, **{"child.pay": 1}).missing) == []


def test_a_step_that_a_tag_can_leave_out_isnt_counted(tmp_path: Path) -> None:
    child = "effects:\n- {name: a, type: yield, template: x}\n# {{#input.deep}}\n"
    child += "- {name: think, type: prompt, template: x}\n# {{/input.deep}}\n"
    root = _root(tmp_path, _inline(child), prompt("b"), shell("pay"))
    found = _reach(root)
    assert _paths(found.prompts) == ["child.think", "b"]
    assert found.fewest == 1
    # Without it, the run goes on to the end.
    found = _reach(root, "child.think")
    assert found.gets_to_until and found.fewest == 0
    assert _paths(found.missing) == ["pay"]


def test_a_step_whose_name_only_the_run_knows_isnt_asked_for(tmp_path: Path) -> None:
    """Nobody could name it in the file. The run refuses it."""
    child = yaml.safe_dump({"effects": [shell("{{input.who}}")]})
    assert _paths(_reach(_root(tmp_path, _inline(child))).missing) == []


@pytest.mark.parametrize("wrong", ["{{input.x}}", 5, ["{{input.x}}"], {"a": "{{input.x}}"}, None])
def test_a_text_that_isnt_a_document_yet_is_read_all_the_same(tmp_path: Path, wrong: Any) -> None:
    keys = ("name", "type", "provider", "params", "expect", "effects", "if", "while", "min_iterations")
    steps = [
        {**step, key: wrong}
        for step in (prompt("a"), shell("b"), branch("c", [], []), each("d"), group("e"))
        for key in keys
    ]
    _reach(_root(tmp_path, _inline(yaml.safe_dump({"effects": steps, "finally": wrong}))))
    _reach(_root(tmp_path, _inline(yaml.safe_dump({"effects": wrong, "interface": wrong}))))


@pytest.mark.parametrize(
    ("step", "varies"), [(shell("a"), True), (ask("a", default="no"), False), (text("a"), False)]
)
def test_whether_a_second_run_can_differ(tmp_path: Path, step: Any, varies: bool) -> None:
    found = reach(_root(tmp_path, step), StandIns(real=frozenset({"a"})), None)
    assert found.can_vary is varies and not found.can_ask_a_model


def test_where_a_step_is_in_the_state(tmp_path: Path) -> None:
    root = _root(tmp_path, each("loop", group(None, group("g", text("a")))))
    (step,) = root.at("loop.g.a")
    assert step.state_path == "prime.loop.iter_0.g.a"


@pytest.mark.parametrize(
    "path", sorted(CURATION.rglob("*.yml")), ids=lambda path: str(path.relative_to(CURATION))
)
def test_it_says_the_same_as_the_run_of_what_needs_a_stand_in(path: Path) -> None:
    """The run looks at the compiled document, and refuses there what is missing here."""
    orch = load_orchestration_file(path)
    if "effects" not in orch:
        pytest.skip("no orchestration")
    root = compile_orchestration(orch=orch, document_dir=path.parent, confinement_root=CURATION, trusted=True)
    refused: set[str] = set()

    def look(node: Any) -> None:
        if isinstance(node, StandInDefinition):
            refused.add(node.path)
        elif hasattr(node, "__dataclass_fields__"):
            for name in ("effects", "finally_effects", "then_effects", "else_effects", "body"):
                for one in getattr(node, name, None) or ():
                    look(one)
            if hasattr(node, "inner"):
                look(node.inner)

    look(with_stand_ins(root, {STAND_INS_KEY: StandIns()}))
    steps = read_steps(orch, root_path=path)
    of_others = {
        step.path for use in steps.inside() if use.kind == "use" for step in use.inside()
    }
    missing = {step.path for step in reach(steps, StandIns(), None).missing}
    assert missing - of_others == refused


def test_a_document_without_the_steps_that_dont_run(tmp_path: Path) -> None:
    root = _root(tmp_path, group("g", shell("pay"), text("a")), branch("if", [shell("b")], []))
    runs = {id(step) for step in _reach(root, "g.a", pay=1).runs}
    assert yaml.safe_dump(root.as_document(runs)["effects"]) == yaml.safe_dump(
        [{"name": "g", "type": "dynamic", "effects": [text("a")]}]
    )
