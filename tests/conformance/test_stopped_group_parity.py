"""A group with ``flow: tree`` that is stopped, and the run that goes on with it (#1238). It has
what its branches have done, as a group with ``flow: chain`` has what its steps have done.

Each run is a program of its own. What one engine has left, the other goes on with. The
steps write what they do into a file, so a step that is done twice is in it twice.
"""

from __future__ import annotations

import json
import os
import signal
import subprocess
import time
from typing import Any

import pytest

from .test_ask_parity import electricity_binary  # noqa: F401  (the fixture)
from .test_paused_run_parity import _PAIRS, _Runs, _writes, runs  # noqa: F401

pytestmark = pytest.mark.skipif(os.name != "posix", reason="needs signals")

#: It writes its name first, so that the run can be stopped in it. The next run gets through.
_SLOW = "; test -e fast || sleep 60"
_STOPS = {signal.SIGINT: (130, "Interrupted (Ctrl-C/SIGINT)"), signal.SIGTERM: (143, "Interrupted (SIGTERM)")}


def _step(name: str) -> str:
    return _writes(name, name)


def _slow(name: str) -> str:
    return _writes(name, name, then=_SLOW)


def _group(name: str, *effects: str, flow: str = "chain", more: str = "") -> str:
    return f"{{type: dynamic, name: {name}, flow: {flow}, {more}effects: [{', '.join(effects)}]}}"


def _if(*effects: str) -> str:
    return f"{{type: if, if: {{mode: cel, expr: 'true'}}, then: [{', '.join(effects)}]}}"


def _document(*effects: str, more: str = "") -> str:
    return "\n".join(["effects:", *(f"  - {effect}" for effect in effects), more])


def _stopped(
    runs: _Runs, engine: str, document: str, *cut_off: str, by: signal.Signals = signal.SIGINT  # noqa: F811
) -> Any:
    """The state that a run leaves which is stopped while the steps *cut_off* run."""
    (runs.work / "doc.yml").write_text(document)
    (runs.work / "input.json").write_text('{"input": {"pair": ["x", "y"]}}')
    run = runs.start(engine, "doc.yml", "--state", "input.json", "--out", "stopped.json")
    return _is_stopped(runs, run, *cut_off, by=by)


def _is_stopped(
    runs: _Runs, run: subprocess.Popen[str], *cut_off: str, by: signal.Signals = signal.SIGINT  # noqa: F811
) -> Any:
    for step in cut_off:
        runs.wait_for(step)
    _settles(runs)
    code, said = runs.dies(run, by)
    assert code == _STOPS[by][0], said
    return json.loads((runs.work / "stopped.json").read_text())["prime"]


def _settles(runs: _Runs) -> None:  # noqa: F811
    """What a step has done is in the live state a moment after the step wrote its name."""
    log = None
    while log != runs.log():
        log = runs.log()
        time.sleep(0.5)


def _goes_on(runs: _Runs, engine: str) -> tuple[list[str], Any]:  # noqa: F811
    """What the run that goes on does, and its state at the end."""
    before = len(runs.log())
    (runs.work / "fast").touch()
    run = runs.start(engine, "doc.yml", "--state", "stopped.json", "--resume", "it", "--out", "ended.json")
    code, said = runs.end(run)
    assert code == 0, said
    return runs.log()[before:], json.loads((runs.work / "ended.json").read_text())["prime"]


def _is_done(node: Any) -> bool:
    return bool(node["meta"]["completed_at"]) and not node["meta"]["error"]


@pytest.mark.parametrize("by", _STOPS)
@pytest.mark.parametrize(("first", "second"), _PAIRS)
def test_a_branch_that_had_finished_is_not_done_again(
    runs: _Runs, first: str, second: str, by: signal.Signals  # noqa: F811
) -> None:
    # `late` begins when `upload` has ended, and `waits` never does.
    branches = [_step("upload"), _slow("slow"), _slow("late"), _step("waits")]
    both = _group("both", *branches, flow="tree", more="max_concurrency: 2, ")
    group = _stopped(runs, first, _document(both, _step("after")), "upload", "slow", "late", by=by)["both"]

    assert _is_done(group["upload"])
    for cut_off in ("slow", "late"):
        meta = group[cut_off]["meta"]
        assert meta["created_at"] and meta["completed_at"] is None and meta["error"] is None
    assert list(group) == ["value", "meta", "upload", "slow", "late"]
    assert (group["value"], group["meta"]["error"]) == (False, _STOPS[by][1])

    again, ended = _goes_on(runs, second)
    assert sorted(again[:3]) == ["late", "slow", "waits"]
    assert again[3:] == ["after"]
    assert _is_done(ended["both"])


_USED = _document(_step("one"), _slow("cut"), _step("two"))
_THREE = ", ".join([_step("one"), _slow("cut"), _step("two")])
#: What a branch has in it, and what the next run does of it.
_BRANCHES = {
    "steps": ([_THREE], ["cut", "two"]),
    "an if without a name": ([_if(_THREE)], ["cut", "two"]),
    "a loop": (
        [f"{{type: loop, name: each, each: {{in: input.pair, as: p}}, body: [{_step('one')}, {_slow('cut')}]}}"],
        ["cut", "one", "cut"],
    ),
    "a loop with flow tree": (
        [
            f"{{type: loop, name: each, flow: tree, each: {{in: input.pair, as: p}}, body: [{_THREE}]}}"
        ],
        ["cut", "cut", "two", "two"],
    ),
    "a loop without a name": (
        [f"{{type: loop, each: {{in: input.pair, as: p}}, body: [{_step('one')}, {_slow('cut')}]}}"],
        ["one", "cut", "one", "cut"],
    ),
    "a group with finally": (
        [_group("inner", _step("one"), _slow("cut"), more=f"finally: [{_step('tidy')}], ")],
        ["cut", "tidy"],
    ),
    "a group that begins again": ([_group("inner", _step("one"), _slow("cut"), more="resume: restart, ")], ["one", "cut"]),
    "a group with flow tree": ([_group("inner", _step("one"), _slow("cut"), flow="tree")], ["cut"]),
    "a step that may fail": ([_step("one"), _slow("cut")[:-1] + ", on_error: continue}"], ["cut"]),
    "a used document": (["{type: use, name: used, path: used.yml}"], ["one", "cut", "two"]),
    "a used document whose steps are kept": (["{type: use, name: used, path: used.yml}"], ["cut", "two"]),
}


def _without_times(value: Any) -> Any:
    if isinstance(value, dict):
        times = ("created_at", "elapsed_s", "eta_s")
        return {
            k: "at some time" if k == "completed_at" and v else _without_times(v)
            for k, v in value.items()
            if k not in times
        }
    return [_without_times(v) for v in value] if isinstance(value, list) else value


@pytest.mark.parametrize("engine", ["cof", "electricity"])
@pytest.mark.parametrize("what", _BRANCHES)
def test_a_branch_that_was_cut_off_goes_on_as_in_a_chain(
    runs: _Runs, engine: str, what: str  # noqa: F811
) -> None:
    effects, does = _BRANCHES[what]
    more = "runtime: {state: {record_children: true}}" if "kept" in what else ""
    (runs.work / "used.yml").write_text(_USED)
    other = "electricity" if engine == "cof" else "cof"
    left = {}
    for flow in ("chain", "tree"):
        document = _document(_group("around", _group("branch", *effects), flow=flow), more=more)
        for name in ("log", "fast"):
            (runs.work / name).unlink(missing_ok=True)
        left[flow] = _without_times(_stopped(runs, engine, document, "cut")["around"]["branch"])
        again, _ = _goes_on(runs, other)
        if "loop with flow tree" in what:
            again.sort()
        assert again == does, flow
    assert left["tree"] == left["chain"]


@pytest.mark.parametrize(("first", "second"), _PAIRS)
def test_the_stop_is_the_error_also_when_a_branch_had_failed(
    runs: _Runs, first: str, second: str  # noqa: F811
) -> None:
    fails = _writes("fails", "fails", then="; test -e fast")
    branches = [_step("done"), _group("cut", _step("one"), _slow("two")), fails, _step("never")]
    group = _group("all", *branches, flow="tree", more="max_concurrency: 2, stop_on_error: true, ")
    # `fails` begins when `done` has ended, and `never` doesn't begin because of it.
    left = _stopped(runs, first, _document(group), "two", "fails")["all"]
    assert left["meta"]["error"] == "Interrupted (Ctrl-C/SIGINT)"
    assert _is_done(left["done"]) and _is_done(left["cut"]["one"])
    assert left["fails"]["meta"]["error"] and left["fails"]["meta"]["completed_at"]
    assert "never" not in left
    again, ended = _goes_on(runs, second)
    assert sorted(again) == ["fails", "never", "two"]
    assert _is_done(ended["all"])


@pytest.mark.parametrize(("first", "second"), _PAIRS)
def test_the_finally_of_the_group_reads_what_a_branch_did(runs: _Runs, first: str, second: str) -> None:  # noqa: F811
    makes = '{type: yield, name: made, template: "a copy"}'
    tidies = '{type: yield, name: tidied, template: "no more {{prime.all.made.value}}"}'
    group = _group("all", makes, _slow("slow"), flow="tree", more=f"finally: [{tidies}], ")
    left = _stopped(runs, first, _document(group), "slow")["all"]
    assert left["tidied"]["value"] == "no more a copy"
    again, ended = _goes_on(runs, second)
    assert again == ["slow"]
    assert ended["all"]["tidied"]["value"] == "no more a copy"


@pytest.mark.parametrize("cut_off", ["the first branch", "the second branch"])
@pytest.mark.parametrize(("first", "second"), _PAIRS)
def test_of_two_branches_with_a_step_of_one_name_the_one_that_was_cut_off_runs_again(
    runs: _Runs, first: str, second: str, cut_off: str  # noqa: F811
) -> None:
    """However often the run is stopped in it."""
    branches = [_writes("same", "slow", then=_SLOW), _if(_writes("same", "other"))]
    if cut_off == "the second branch":
        branches.reverse()
    _stopped(runs, first, _document(_group("all", *branches, flow="tree")), "slow", "other")
    before = len(runs.log())
    given = ("doc.yml", "--state", "stopped.json", "--resume", "it", "--out", "stopped.json")
    run = runs.start(second, *given)
    while runs.log()[before:].count("slow") < 1:
        assert run.poll() is None, runs.end(run)
    _is_stopped(runs, run)
    again, _ = _goes_on(runs, first)
    assert "slow" in again


def _after(step: str, name: str) -> str:
    """The step *name*, which ends when *step* of another branch has begun. It fails if that never comes."""
    waits = f"; n=0; until grep -qx {step} log; do sleep 0.02; n=$((n + 1)); test $n -lt 1500 || exit 9; done"
    return _writes(name, name, then=waits)


@pytest.mark.parametrize("branches", ["two", "three"])
@pytest.mark.parametrize(("first", "second"), _PAIRS)
def test_a_finished_branch_is_not_done_again_if_an_earlier_one_came_later_to_a_step_of_its_name(
    runs: _Runs, first: str, second: str, branches: str  # noqa: F811
) -> None:
    """The last branch is the first to get to `same`, and the first branch is the last."""
    slow, quick = _writes("same", "slow", then=_SLOW), _writes("same", "quick")
    effects = [_if(_after("quick", "prep"), slow), quick]
    places = ["1", "0.then.1"]
    if branches == "three":
        middle = _if(_after("quick", "between"), _writes("same", "middle"))
        effects = [_if(_after("middle", "prep"), slow), middle, quick]
        places = ["2", "1.then.1", "0.then.1"]
    left = _stopped(runs, first, _document(_group("all", *effects, flow="tree")), "slow")["all"]

    assert _is_done(left["same"])
    note = left["meta"]["writes"]["same"]
    # The group's own beginning can be noted there as well, by nobody.
    assert [note["by"], *(version["by"] for version in note["before"] if version["by"])] == places
    begun = 3 if branches == "two" else 5
    assert (note["n"], note["before"][0]["to"]) == (begun, begun)

    again, ended = _goes_on(runs, second)
    assert "slow" in again and "quick" not in again
    assert _is_done(ended["all"])


@pytest.mark.parametrize(("first", "second"), _PAIRS)
def test_what_a_finally_wrote_is_not_taken_for_a_branch(runs: _Runs, first: str, second: str) -> None:  # noqa: F811
    """The `finally:` of the first run has a step of the name of a branch that never began."""
    fails = "{type: tool, name: tidy, provider: shell, params: {command: 'false', allowed_commands: ['false']}}"
    more = f"max_concurrency: 1, finally: [{fails}, {_if(_writes('same', 'finally'))}], "
    branch = _if(_writes("same", "branch"), _writes("cut", "cut", then="; test -e faster || sleep 60"))
    document = _document(_group("all", _slow("slow"), branch, flow="tree", more=more))
    left = _stopped(runs, first, document, "slow")["all"]
    assert left["meta"]["writes"]["same"]["by"] == "finally" and "same" not in left

    given = ("doc.yml", "--state", "stopped.json", "--resume", "it", "--out", "stopped.json")
    (runs.work / "fast").touch()
    _is_stopped(runs, runs.start(second, *given), "cut")
    (runs.work / "faster").touch()
    code, said = runs.end(runs.start(first, *given))
    assert code == 1, said  # `tidy` fails.
    assert runs.log() == ["slow", "slow", "branch", "cut", "cut"]


@pytest.mark.parametrize(("first", "second"), _PAIRS)
def test_a_pass_and_a_used_document_with_such_a_group(runs: _Runs, first: str, second: str) -> None:  # noqa: F811
    group = _group("both", _writes("quick", "quick{{input.of}}"), _writes("slow", "slow{{input.of}}", then=_SLOW), flow="tree")
    interface = "interface: {inputs: {of: {type: string}}}"
    (runs.work / "used.yml").write_text(_document(group, more=interface))
    use = '{type: use, name: used, path: used.yml, inputs: {of: "-{{p}}"}}'
    loop = f"{{type: loop, name: each, each: {{in: input.pair, as: p}}, body: [{use}]}}"
    document = _document(loop, more="runtime: {state: {record_children: true}}")
    left = _stopped(runs, first, document, "quick-x", "slow-x")
    assert _is_done(left["each"]["iter_0"]["used"]["both"]["quick"])
    again, _ = _goes_on(runs, second)
    assert again[0] == "slow-x"
    assert sorted(again[1:]) == ["quick-y", "slow-y"]
