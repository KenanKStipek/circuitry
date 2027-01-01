"""What `--resume` keeps of a loop with ``flow: tree``, case by case (#1221).

The first run fails in a step, so its state is there to be looked at and to be changed.
Each case begins on one engine and goes on with the other, both ways.
"""

from __future__ import annotations

import copy
import json
from typing import Any

import pytest

from .test_ask_parity import electricity_binary  # noqa: F401  (the fixture)
from .test_paused_run_parity import _Runs, runs  # noqa: F401
from .test_tree_loop_random import _without_times

pytestmark = pytest.mark.parametrize("engines", [("cof", "electricity"), ("electricity", "cof")], ids="-".join)


def _step(name: str, of: str = "") -> str:
    """A step that says in the log that it ran, and fails as long as there is a file."""
    said = f"{name}{of}"
    script = f'echo "{said}" >> log; test ! -e "broken-{said}" || exit 1; echo "{said}"'
    return json.dumps(
        {"type": "tool", "name": name, "provider": "shell",
         "params": {"command": "sh", "allowed_commands": ["sh"], "args": ["-c", script]}}
    )  # fmt: skip


def _loop(*body: str, name: str | None = "files", flow: str = "tree", of: str = "input.items", more: str = "") -> str:
    named = f"name: {name}, " if name else ""
    return (
        f"{{type: loop, {named}flow: {flow}, {more}each: {{in: {of}, as: {name or 'file'}}}, "
        f"body: [{', '.join(body)}]}}"
    )


_AB = (_step("a", "-{{files}}"), _step("b", "-{{files}}"))


class _Two:
    """A run that fails, and the one that goes on with what it has left."""

    def __init__(self, runs: _Runs, engines: tuple[str, str]) -> None:  # noqa: F811
        self.runs, self.engines = runs, engines
        self.out = runs.work / "out.json"
        self.events = runs.work / "events.jsonl"

    def fails(
        self, *effects: str, items: list[Any], in_: str, more: tuple[str, ...] = (), head: str = "", ends_well: bool = False
    ) -> Any:
        """The state that it leaves."""
        listed = "".join(f"  - {effect}\n" for effect in effects)
        (self.runs.work / "doc.yml").write_text(f"{head}effects:\n{listed}")
        (self.runs.work / "given.json").write_text(json.dumps({"input": {"items": items, "pair": ["x", "y"]}}))
        self.broken = self.runs.work / f"broken-{in_}"
        self.broken.touch()
        run = self.runs.start(self.engines[0], "doc.yml", "--state", "given.json", "--out", str(self.out), *more)
        code, said = self.runs.end(run)
        assert code == (0 if more or ends_well else 1), said
        return json.loads(self.out.read_text())

    def goes_on(self, state: Any, *more: str) -> tuple[list[str], Any]:
        """The steps that run now, and the ``prime`` that they leave."""
        self.broken.unlink()
        (self.runs.work / "saved.json").write_text(json.dumps(state))
        (self.runs.work / "log").unlink()
        run = self.runs.start(
            self.engines[1], "doc.yml", "--state", "saved.json", *(more or ("--resume", "x")),
            "--out", str(self.out), "--events", str(self.events),
        )  # fmt: skip
        code, said = self.runs.end(run)
        assert code == 0, said
        return self.runs.log(), json.loads(self.out.read_text())["prime"]

    def said(self, kind: str) -> list[dict[str, Any]]:
        lines = [json.loads(line) for line in self.events.read_text().splitlines()]
        return [line for line in lines if line["ev"] == kind]


@pytest.fixture
def two(runs: _Runs, engines: tuple[str, str]) -> _Two:  # noqa: F811
    return _Two(runs, engines)


def _is_killed_in(node: dict[str, Any]) -> None:
    """*node* as it is in the state while its step runs."""
    node["meta"].update(completed_at=None, error=None)


def test_the_finished_passes_are_kept_and_the_failed_one_goes_on_inside(two: _Two) -> None:
    state = two.fails(_loop(*_AB, more="max_concurrency: 2, "), _step("last"), items=["0", "1", "2"], in_="b-1")
    loop = state["prime"]["files"]
    assert loop["meta"]["finished_passes"] == [0, 2]
    log, prime = two.goes_on(state)
    assert log == ["b-1", "last"]
    # The kept passes take no place.
    [dispatch] = two.said("dispatch")
    assert (dispatch["branches"], dispatch["concurrency"]) == (1, 1)
    assert prime["files"]["meta"]["finished_passes"] == [0, 1, 2]
    assert prime["files"]["meta"]["item_digests"] == loop["meta"]["item_digests"]


@pytest.mark.parametrize(
    ("items", "runs_again"),
    [
        (["0", "1", "new", "3"], ["a-new", "b-1", "b-new"]),
        (["0", "1", "2", "3", "4"], ["a-4", "b-1", "b-4"]),
        (["0", "1"], ["b-1"]),
        # Another one at each place.
        (["1", "2", "3"], ["a-1", "a-2", "a-3", "b-1", "b-2", "b-3"]),
        ([], []),
    ],
    ids=["one replaced", "one more", "two fewer", "the first one gone", "none"],
)
def test_a_pass_whose_item_is_another_one_now_runs_again(two: _Two, items: list[str], runs_again: list[str]) -> None:
    state = two.fails(_loop(*_AB, more="collect: a, label: 'of {{files}}', "), items=["0", "1", "2", "3"], in_="b-1")
    state["input"]["items"] = items
    log, prime = two.goes_on(state)
    assert sorted(log) == runs_again
    loop = prime["files"]
    assert loop["collected"]["value"] == [f"a-{item}\n" for item in items]
    if items:
        assert [name for name in loop if name.startswith("iter_")] == [f"iter_{i}" for i in range(len(items))]
        assert loop["meta"]["finished_passes"] == list(range(len(items)))
        assert len(loop["meta"]["item_digests"]) == len(items)
        assert loop["meta"]["pass_labels"] == [f"of {item}" for item in items]
    else:
        assert not {"finished_passes", "item_digests", "pass_labels"} & {*loop["meta"]}
        assert {*loop} == {"value", "meta", "collected"}


@pytest.mark.parametrize("items", [[], None], ids=["an empty list", "no list"])
def test_without_items_the_loop_is_as_after_a_run_in_one_go(two: _Two, items: list[str] | None) -> None:
    """A later step that reads ``prime.files.last`` doesn't get the value of an item that is gone."""
    loop = _loop(*_AB, more="collect: a, label: 'of {{files}}', on_error: continue, ")
    state = two.fails(loop, _step("last"), items=["0", "1", "2"], in_="last")
    assert "iter_0" in state["prime"]["files"] and "last" in state["prime"]["files"]
    _is_killed_in(state["prime"]["files"])
    state["input"]["items"] = items
    log, prime = two.goes_on(state)
    assert log == ["last"]
    (two.runs.work / "given.json").write_text(json.dumps({"input": state["input"]}))
    run = two.runs.start(two.engines[1], "doc.yml", "--state", "given.json", "--out", str(two.out))
    code, said = two.runs.end(run)
    assert code == 0, said
    assert _without_times(prime) == _without_times(json.loads(two.out.read_text())["prime"])


def test_both_engines_know_every_item_again(two: _Two) -> None:
    odd = [1.0, 1, True, None, 1e300, 0.1, 5e-324, 2**70, "", "é\u2028\U0001f600\x7f", {"b": 1, "a": {"é": [], "z": {}}}]
    state = two.fails(_loop(_step("a", "-{{iter.index}}")), _step("last"), items=odd, in_="a-3")
    digests = state["prime"]["files"]["meta"]["item_digests"]
    assert len({*digests}) == len(odd), "one digest for two items"
    # The keys of an object can come in another order.
    state["input"]["items"][-1] = {"a": {"z": {}, "é": []}, "b": 1}
    assert two.goes_on(state)[0] == ["a-3", "last"]


def test_a_state_without_the_list_begins_again(two: _Two) -> None:
    """An older version has left it."""
    state = two.fails(_loop(*_AB), items=["0", "1"], in_="b-1")
    for field in ("finished_passes", "item_digests"):
        del state["prime"]["files"]["meta"][field]
    assert sorted(two.goes_on(state)[0]) == ["a-0", "a-1", "b-0", "b-1"]


def test_a_loop_without_a_name_begins_again(two: _Two) -> None:
    body = (_step("a", "-{{file}}"), _step("b", "-{{file}}"))
    state = two.fails(_loop(*body, name=None), items=["0", "1"], in_="b-1")
    assert "finished_passes" not in json.dumps(state)
    assert sorted(two.goes_on(state)[0]) == ["a-0", "a-1", "b-0", "b-1"]


def test_a_pass_that_has_not_begun_in_the_run_before_is_not_taken_for_begun(two: _Two) -> None:
    """What an even older run has left there says nothing about this one."""
    state = two.fails(_loop(*_AB), items=["0", "1", "2"], in_="b-1")
    state["prime"]["files"]["meta"]["item_digests"][2] = None
    state["prime"]["files"]["meta"]["finished_passes"] = [0]
    assert sorted(two.goes_on(state)[0]) == ["a-2", "b-1", "b-2"]


def test_a_run_that_was_killed_after_the_last_pass(two: _Two) -> None:
    state = two.fails(_loop(*_AB, more="collect: b, "), _step("last"), items=["0", "1"], in_="last")
    loop = state["prime"]["files"]
    complete = copy.deepcopy(loop)
    _is_killed_in(loop)
    for name in ("last", "collected"):
        del loop[name]
    del loop["meta"]["completed_passes"], state["prime"]["last"]
    log, prime = two.goes_on(state)
    assert log == ["last"]
    assert two.said("dispatch") == []
    loop = prime["files"]
    assert loop["collected"]["value"] == ["b-0\n", "b-1\n"]
    assert loop["last"] == {"$ref": "iter_1"}
    assert loop["meta"]["completed_passes"] == [0, 1]
    assert loop["meta"]["progress"]["done"] == 2
    assert loop["value"]["effects_by_iteration"] == complete["value"]["effects_by_iteration"]


def test_a_failed_pass_is_not_one_that_has_finished(two: _Two) -> None:
    """`on_error: continue` passes over it, and the loop is killed before its end."""
    state = two.fails(
        _loop(*_AB, more="on_error: continue, "), _step("last"), items=["0", "1", "2"], in_="b-1", ends_well=True
    )
    loop = state["prime"]["files"]
    assert loop["meta"]["failed_passes"] == [1]
    assert loop["meta"]["finished_passes"] == [0, 2]
    _is_killed_in(loop)
    log, prime = two.goes_on(state)
    assert log == ["b-1", "last"]
    assert "failed_passes" not in prime["files"]["meta"]


def test_a_tree_loop_in_a_pass_of_a_chain_loop(two: _Two) -> None:
    inner = _loop(_step("a", "-{{outer}}{{files}}"), _step("b", "-{{outer}}{{files}}"), of="input.pair")
    outer = _loop(inner, _step("c", "-{{outer}}"), name="outer", flow="chain")
    state = two.fails(outer, items=["0", "1", "2"], in_="b-1x")
    assert state["prime"]["outer"]["iter_1"]["files"]["meta"]["finished_passes"] == [1]
    log, _ = two.goes_on(state)
    assert log[:2] == ["b-1x", "c-1"]
    assert sorted(log[2:]) == ["a-2x", "a-2y", "b-2x", "b-2y", "c-2"]


@pytest.mark.parametrize("record_children", [True, False])
def test_a_tree_loop_in_a_used_document(two: _Two, record_children: bool) -> None:
    (two.runs.work / "child.yml").write_text(f"effects:\n  - {_loop(*_AB)}\n")
    use = "{type: use, name: it, path: child.yml, inputs: {items: {from: input.items}}}"
    head = "runtime: {state: {record_children: true}}\n" if record_children else ""
    state = two.fails(use, items=["0", "1", "2"], in_="b-1", head=head)
    log, _ = two.goes_on(state)
    assert sorted(log) == (["b-1"] if record_children else sorted(f"{s}-{i}" for s in "ab" for i in range(3)))


def test_until_a_step_in_the_passes_and_then_resume(two: _Two) -> None:
    state = two.fails(
        _loop(*_AB), _step("last"), items=["0", "1"], in_="nothing", more=("--until", "prime.files.iter_1.a")
    )
    assert state["prime"]["files"]["meta"]["finished_passes"] == [0]
    assert two.goes_on(state)[0] == ["b-1", "last"]


_USED = "{type: use, name: it, path: child.yml, inputs: {items: {from: input.items}}}"
_IN_A_PASS = _loop(_loop(*_AB, of="outer.parts"), name="outer", flow="chain")


@pytest.mark.parametrize(
    ("document", "path", "items", "others", "then"),
    [
        (_loop(*_AB), "prime.files.iter_1", ["0", "1"], ["0", "new"], ["a-new"]),
        (_loop(*_AB, flow="chain"), "prime.files.iter_0", ["0", "1"], ["new", "1"], ["a-new"]),
        (_loop(*_AB, flow="chain"), "prime.files.iter_1", ["0", "1"], ["new", "1"], ["a-1", "a-new", "b-new"]),
        (_USED, "prime.it.files.iter_1", ["0", "1"], None, []),
        (
            _IN_A_PASS,
            "prime.outer.iter_0.files.iter_1",
            [{"parts": ["0", "1"]}],
            [{"parts": ["0", "new"]}],
            # The pass of the loop around it has another item, too.
            ["a-0", "a-new", "b-0"],
        ),
    ],
    ids=["a loop", "in turn", "in turn, after another item", "in a used document", "in a pass"],
)
def test_resume_until_a_step_in_a_pass(
    two: _Two, document: str, path: str, items: list[Any], others: list[Any] | None, then: list[str]
) -> None:
    """It is refused if the pass is kept, and not if another item is there now."""
    (two.runs.work / "child.yml").write_text(f"effects:\n  - {_loop(*_AB)}\n")
    head = "runtime: {state: {record_children: true}}\n"
    state = two.fails(document, _step("last"), items=items, in_="b-1", head=head)
    (two.runs.work / "saved.json").write_text(json.dumps(state))
    until = ("--resume", "x", "--until", f"{path}.a")
    code, said = two.runs.end(two.runs.start(two.engines[1], "doc.yml", "--state", "saved.json", *until))
    assert code != 0
    assert "--resume doesn't run it again" in " ".join(said.split())
    if others is not None:
        log, _ = two.goes_on(state, *until, "-e", f"items={json.dumps(others)}")
        assert sorted(log) == then


def test_from_a_step_in_a_pass_and_then_resume(two: _Two) -> None:
    """The passes beside it are kept both times."""
    state = two.fails(_loop(*_AB, _step("c", "-{{files}}")), items=["0", "1", "2"], in_="c-1")
    (two.runs.work / "saved.json").write_text(json.dumps(state))
    (two.runs.work / "log").unlink()
    run = two.runs.start(
        two.engines[1], "doc.yml", "--state", "saved.json", "--from", "prime.files.iter_1.b", "--out", str(two.out)
    )
    assert two.runs.end(run)[0] == 1
    assert two.runs.log() == ["b-1", "c-1"]
    state = json.loads(two.out.read_text())
    assert state["prime"]["files"]["meta"]["finished_passes"] == [0, 2]
    two.engines = two.engines[::-1]
    assert two.goes_on(state)[0] == ["c-1"]


def test_from_a_step_in_a_pass_that_reads_itself_by_its_number(two: _Two) -> None:
    """What the pass does now isn't there before the loop has ended, as in a run in one go."""
    reads_itself = _step("c", "-{{files}}-{{#prime.files.iter_1.b}}sees-b{{/prime.files.iter_1.b}}")
    state = two.fails(_loop(*_AB, reads_itself), items=["0", "1"], in_="nothing", ends_well=True)
    in_one_go = [line for line in two.runs.log() if "-1" in line]
    assert in_one_go == ["a-1", "b-1", "c-1-"]
    log, prime = two.goes_on(state, "--from", "prime.files.iter_1.b")
    assert log == in_one_go[1:]
    assert prime["files"]["iter_1"]["b"]["value"].strip() == "b-1"
