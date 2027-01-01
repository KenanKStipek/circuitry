"""What begins again in a run that goes on finds what was there before it began the first time,
and nothing that it had left itself (#1273, #1274, #1276).

A run ends in a step: it fails there, or Ctrl-C or a kill ends it. The next one, on either
engine, ends with the state of a run in one go. Each step writes its name into a file when it
runs, so what runs again is there to be seen.
"""

from __future__ import annotations

import json
import os
import signal
import subprocess
import time
from collections.abc import Callable
from pathlib import Path
from typing import Any

import pytest

from .test_ask_parity import electricity_binary  # noqa: F401  (the fixture)
from .test_kept_state_random import _comparable
from .test_paused_run_parity import (  # noqa: F401
    _ASKS,
    _DEADLINE_S,
    _PAIRS,
    _Runs,
    runs,
)

pytestmark = pytest.mark.skipif(os.name != "posix", reason="needs signals")

#: `sh step.sh <name in the log> <what it says>`: while there is a file `broken-<name>`, the
#: step fails, or waits until something ends its run.
_STEP = """\
echo "$1" >> log
if test -e "broken-$1"; then
  n=0
  if test -e waits; then
    touch waiting
    while test -e "broken-$1" && test $n -lt 3000; do sleep 0.02; n=$((n + 1)); done
  fi
  exit 1
fi
printf %s "$2"
"""
_SUM = 'echo "$1" >> log; printf %s $(( ${2:-0} + $3 ))'


def _step(name: str, says: str = "", of: str = "", *, more: str = "") -> str:
    return _tool(name, "step.sh", f"{name}{of}", says or name, more=more)


def _tool(name: str, *args: str, more: str = "") -> str:
    params = {"command": "sh", "allowed_commands": ["sh"], "args": args}
    return f"{{type: tool, name: {name}, provider: shell, {more}params: {json.dumps(params)}}}"


def _loop(over: str, *body: str, name: str = "", more: str = "") -> str:
    named = f"name: {name}, " if name else ""
    return f"{{type: loop, {named}{more}{over}, body: [{', '.join(body)}]}}"


def _if(condition: str, *then: str, other: str = "", name: str = "") -> str:
    named = f"name: {name}, " if name else ""
    cel = json.dumps({"mode": "cel", "expr": condition})
    return f"{{type: if, {named}if: {cel}, then: [{', '.join(then)}], else: [{other}]}}"


_UNTIL_GOOD = """\
max_iterations: 5, while: {mode: cel, expr: "!has(state.prime.review) || state.prime.review.value != 'good'"}"""
_EACH = "each: {in: input.amounts, as: amount}"
_TOTAL = _loop(_EACH, _tool("total", "-c", _SUM, "sh", "total-{{amount}}", "{{total.value}}", "{{amount}}"), _step("book", of="-{{amount}}"))
_BOOKED = [f"{step}-{amount}" for amount in (10, 20, 30) for step in ("total", "book")]
_CRITIQUED = _loop(_EACH, _step("critique", "of {{draft.value}}", "-{{amount}}"), _step("draft", "draft {{amount}}", "-{{amount}}"))
_DRAFTS = [f"{step}-{amount}" for amount in (10, 20, 30) for step in ("critique", "draft")]

#: The effects, a `finally:`, the step in which the run ends, and what the next one runs.
_DOCUMENTS: dict[str, tuple[list[str], list[str], str, list[str]]] = {
    "a while whose condition had been reached": (
        [_loop(_UNTIL_GOOD, _step("draft"), _step("review", "good"), _step("publish")), _step("mail")],
        [], "publish", ["draft", "review", "publish", "mail"],
    ),
    "a sum": ([_TOTAL, _step("last", "{{total.value}}")], [], "book-20", [*_BOOKED, "last"]),
    "a step before the loop has the name": ([_step("draft"), _CRITIQUED, _step("last")], [], "critique-20", [*_DRAFTS, "last"]),
    # `draft` is in the state that the run begins with, too.
    "only the loop has the name": ([_CRITIQUED, _step("last")], [], "critique-20", [*_DRAFTS, "last"]),
    "in a group": (
        [f"{{type: dynamic, name: books, effects: [{_step('prep')}, {_TOTAL}]}}"], [], "book-20", _BOOKED,
    ),
    "in a pass of a loop with a name": (
        [_loop("each: {in: input.pair, as: it}", _step("prep"), _TOTAL.replace("-{{amount}}", "-{{amount}}{{it}}"), name="files")],
        [], "book-20y", [f"{step}y" for step in _BOOKED],
    ),
    "in an if": ([_if("true", _step("prep"), _TOTAL), _step("last")], [], "book-30", [*_BOOKED, "last"]),
    "in a used document": (["{type: use, name: kid, path: kid.yml, inputs: {amounts: {from: input.amounts}}}"], [], "book-20", _BOOKED),
    "in a finally": ([_step("prep")], [_TOTAL, _step("last", "{{total.value}}")], "book-20", [*_BOOKED, "last"]),
}  # fmt: skip
_KID = f"interface: {{inputs: {{amounts: {{type: array}}}}}}\neffects: [{_step('prep')}, {_TOTAL}]\n"
_INPUT: dict[str, Any] = {"input": {"amounts": [10, 20, 30], "pair": ["x", "y"]}, "prime": {"draft": {"value": "given"}}}
_HEAD = "runtime: {state: {record_children: true}}\n"


class _Case:
    def __init__(self, runs: _Runs, effects: list[str], cleanup: list[str] = (), *, head: str = _HEAD) -> None:  # noqa: F811
        self.runs, self.work = runs, runs.work
        self.asks = False
        self._effects, self._cleanup, self._head = effects, cleanup, head

    def _write(self, folder: Path, state: Any) -> None:
        effects = [_ASKS, *self._effects] if self.asks else self._effects
        cleanup = f"finally: [{', '.join(self._cleanup)}]\n" if self._cleanup else ""
        (folder / "doc.yml").write_text(f"{self._head}effects:\n" + "".join(f"  - {e}\n" for e in effects) + cleanup)
        (folder / "kid.yml").write_text(_KID)
        (folder / "step.sh").write_text(_STEP)
        (folder / "given.json").write_text(json.dumps(state))
        (folder / "answers.json").write_text('{"prime.go": "go"}')

    def in_one_go(self, engine: str, state: Any, *more: str, code: int = 0) -> Any:
        """The ``prime`` that it ends with."""
        folder = self.work.parent / "whole"
        folder.mkdir()
        self._write(folder, state)
        answers = ("--answers", "answers.json") if self.asks else ()
        run = self.runs.start(engine, "doc.yml", "--state", "given.json", *answers, "--out", "out.json", *more, cwd=folder)
        ended, said = self.runs.end(run)
        assert ended == code, said
        return json.loads((folder / "out.json").read_text())["prime"]

    def fails(self, engine: str, state: Any, in_: str, *more: str) -> Any:
        """The state that it leaves."""
        self._write(self.work, state)
        (self.work / f"broken-{in_}").touch()
        code, said = self.runs.end(self.runs.start(engine, "doc.yml", "--state", "given.json", "--out", "out.json", *more))
        assert code == 1, said
        return json.loads((self.work / "out.json").read_text())

    def goes_on(self, engine: str, *args: str, code: int = 0) -> tuple[list[str], Any, str]:
        """The steps that run now, the state that they leave, and what the run said."""
        (self.work / "log").unlink(missing_ok=True)
        out = self.work / "out2.json"
        ended, said = self.runs.end(self.runs.start(engine, *args, "--out", str(out)))
        assert ended == code, said
        return self.runs.log(), json.loads(out.read_text()), said

    def is_mended(self) -> None:
        for file in self.work.glob("broken-*"):
            file.unlink()

    def resumes(self, engine: str, state: Any, *more: str, code: int = 0) -> tuple[list[str], Any, str]:
        (self.work / "saved.json").write_text(json.dumps(state))
        return self.goes_on(engine, "doc.yml", "--state", "saved.json", "--resume", "x", *more, code=code)

    def waits(self, run: subprocess.Popen[str]) -> None:
        until = time.monotonic() + _DEADLINE_S
        while not (self.work / "waiting").exists():
            assert run.poll() is None, f"the run ended before the step that waits: {self.runs.end(run)}"
            assert time.monotonic() < until, f"the step that waits never began, only {self.runs.log()}"
            time.sleep(0.02)


def _after_a_failure(case: _Case, engine: str, in_: str) -> list[str]:
    """What the run that goes on is started with."""
    case.fails(engine, _INPUT, in_)
    return ["doc.yml", "--state", "out.json", "--resume", "x"]


def _after_ctrl_c(case: _Case, engine: str, in_: str) -> list[str]:
    case._write(case.work, _INPUT)
    for name in (f"broken-{in_}", "waits"):
        (case.work / name).touch()
    run = case.runs.start(engine, "doc.yml", "--state", "given.json", "--out", "out.json")
    case.waits(run)
    code, said = case.runs.dies(run, signal.SIGINT)
    assert code == 130, said
    return ["doc.yml", "--state", "out.json", "--resume", "x"]


def _after_a_kill(case: _Case, engine: str, in_: str) -> list[str]:
    """A run keeps its state where a kill leaves it once it has gone on after a question."""
    case.asks = True
    case._write(case.work, _INPUT)
    for name in (f"broken-{in_}", "waits"):
        (case.work / name).touch()
    run = case.runs.start(engine, "doc.yml", "--state", "given.json")
    case.runs.asked()
    case.runs.dies(run)
    case.runs.answer()
    run = case.runs.start(engine, "--resume", case.runs.folder().name, "--out", "out.json")
    case.waits(run)
    code, said = case.runs.dies(run)
    assert code == -signal.SIGKILL, said
    return ["--resume", case.runs.folder().name]


_ENDS: dict[str, Callable[[_Case, str, str], list[str]]] = {
    "a failure": _after_a_failure, "Ctrl-C": _after_ctrl_c, "a kill": _after_a_kill,
}  # fmt: skip


@pytest.mark.parametrize(
    ("what", "after"),
    # Ctrl-C lets a `finally:` go on to its end.
    [(what, after) for what in _DOCUMENTS for after in _ENDS if (what, after) != ("in a finally", "Ctrl-C")],
)
@pytest.mark.parametrize(("ends", "goes_on"), _PAIRS)
def test_a_loop_without_a_name_begins_again_as_it_began(
    what: str, after: str, ends: str, goes_on: str, runs: _Runs  # noqa: F811
) -> None:
    effects, cleanup, in_, runs_again = _DOCUMENTS[what]
    case = _Case(runs, effects, cleanup)
    args = _ENDS[after](case, ends, in_)
    case.is_mended()
    log, state, _ = case.goes_on(goes_on, *args)
    assert log == runs_again
    assert _comparable(state["prime"]) == _comparable(case.in_one_go(ends, _INPUT))
    # What is only noted until such a loop has ended.
    assert "first_n" not in json.dumps(state) and "for_loop" not in json.dumps(state)


_NAPS = _TOTAL.replace("body: [", f"body: [{_tool('nap', '-c', 'echo nap >> log; sleep 0.5')}, ")


@pytest.mark.parametrize(
    "branch",
    [_NAPS, f"{{type: dynamic, name: books, effects: [{_NAPS}, {_step('sent', '{{total.value}}')}]}}"],
    ids=["a branch", "in a branch"],
)
@pytest.mark.parametrize(("ends", "goes_on"), _PAIRS)
def test_the_loop_was_killed_beside_a_branch_that_had_failed(
    branch: str, ends: str, goes_on: str, runs: _Runs  # noqa: F811
) -> None:
    """The branch that had failed isn't tried again (#1258), and the group fails with it. The
    loop begins again with what was there before it (#1273)."""
    bad = _tool("bad", "-c", "echo bad >> log; exit 3")
    case = _Case(runs, [f"{{type: dynamic, name: all, flow: tree, effects: [{bad}, {branch}]}}", _step("never")])
    args = _after_a_kill(case, ends, "book-20")
    assert runs.log().count("bad") == 1
    kept = json.loads((runs.folder() / "state.json").read_text())
    # It had some steps' time to get there, but not for sure.
    is_known = "failed_branches" in kept["prime"].get("all", {}).get("meta", {})
    case.is_mended()
    log, state, _ = case.goes_on(goes_on, *args, code=1)
    again = [step for amount in (10, 20, 30) for step in ("nap", f"total-{amount}", f"book-{amount}")]
    again += ["sent"] if "books" in branch else []
    assert [step for step in log if step != "bad"] == again
    assert log.count("bad") == (not is_known)
    assert _comparable(state["prime"]) == _comparable(case.in_one_go(ends, _INPUT, code=1))
    assert "first_n" not in json.dumps(state) and "for_loop" not in json.dumps(state)


@pytest.mark.parametrize(("ends", "goes_on"), _PAIRS)
def test_a_run_that_is_stopped_twice_in_the_loop(ends: str, goes_on: str, runs: _Runs) -> None:  # noqa: F811
    case = _Case(runs, [_step("draft"), _CRITIQUED, _step("last")])
    state = case.fails(ends, _INPUT, "critique-20")
    case.is_mended()
    (case.work / "broken-critique-30").touch()
    _, state, _ = case.resumes(goes_on, state, code=1)
    case.is_mended()
    log, state, _ = case.resumes(ends, state)
    assert log == [*_DRAFTS, "last"]
    assert _comparable(state["prime"]) == _comparable(case.in_one_go(ends, _INPUT))


@pytest.mark.parametrize(("ends", "goes_on"), _PAIRS)
def test_a_state_that_does_not_say_when_the_loop_began(ends: str, goes_on: str, runs: _Runs) -> None:  # noqa: F811
    """An older version left it. The loop finds what it had left itself, and the run says so."""
    case = _Case(runs, [_TOTAL])
    state = case.fails(ends, _INPUT, "book-30")
    case.is_mended()
    del state["prime"]["meta"]["unnamed"]["0"]["first_n"]
    for entry in state["prime"]["meta"]["writes"].values():
        entry["before"] = [version for version in entry.get("before", []) if not version.get("for_loop")]
    log, state, said = case.resumes(goes_on, state)
    assert log == _BOOKED
    assert state["prime"]["total"]["value"] == "120"
    assert "prime.total: the state doesn't say what this was before the steps that begin again now" in said


@pytest.mark.parametrize("change", ["a step more", "another name"])
@pytest.mark.parametrize(("ends", "goes_on"), _PAIRS)
def test_a_loop_whose_steps_have_changed_since(change: str, ends: str, goes_on: str, runs: _Runs) -> None:  # noqa: F811
    """What is noted still counts if it is about the same steps. If not, the run says what it doesn't know."""
    steps = [_step("draft"), _step("review", "good"), _step("publish")]
    case = _Case(runs, [_loop(_UNTIL_GOOD, *steps), _step("mail")])
    state = case.fails(ends, _INPUT, "publish")
    case.is_mended()
    steps = [*steps, _step("tell")] if change == "a step more" else [*steps[:2], _step("release")]
    case._effects[0] = _loop(_UNTIL_GOOD, *steps)
    case._write(case.work, _INPUT)
    log, state, said = case.resumes(goes_on, state, "--force")
    unknown = "the state doesn't say what this was before the steps that begin again now"
    if change == "a step more":
        assert log == ["draft", "review", "publish", "tell", "mail"]
        assert _comparable(state["prime"]) == _comparable(case.in_one_go(ends, _INPUT))
        assert unknown not in said
    else:
        assert log == ["mail"]
        assert f"prime.review: {unknown}" in said and f"prime.release: {unknown}" not in said


@pytest.mark.parametrize(("ends", "goes_on"), _PAIRS)
def test_until_a_step_in_the_loop_and_then_resume(ends: str, goes_on: str, runs: _Runs) -> None:  # noqa: F811
    case = _Case(runs, [_if("true", _step("prep"), _TOTAL, _step("sent"))])
    case._write(case.work, _INPUT)
    log, state, _ = case.goes_on(ends, "doc.yml", "--state", "given.json", "--until", "prime.total")
    assert log == ["prep", "total-10"]
    log, state, _ = case.resumes(goes_on, state)
    assert log == [*_BOOKED, "sent"]
    assert _comparable(state["prime"]) == _comparable(case.in_one_go(ends, _INPUT))


@pytest.mark.parametrize(("ends", "goes_on"), _PAIRS)
def test_what_was_there_before_the_run_stays_for_the_steps_that_run_again(
    ends: str, goes_on: str, runs: _Runs  # noqa: F811
) -> None:
    """`reads` finds the value of a later step from before the run, and no value from the run."""
    reads = _step("reads", "{{old.value}}{{new.value}}")
    case = _Case(runs, [_step("first", more="on_error: skip, "), reads, _step("news"), _step("new"), _step("old"), _step("last")])
    given = {"prime": {"old": {"value": "of the state"}}}
    # The run gets to `news`, and `old` hasn't begun.
    state = case.fails(ends, given, "news")
    state["prime"]["first"]["meta"]["error"] = "no"  # So it runs again, and all after it.
    case.is_mended()
    log, state, _ = case.resumes(goes_on, state)
    assert log == ["first", "reads", "news", "new", "old", "last"]
    assert state["prime"]["reads"]["value"] == "of the state"
    assert _comparable(state["prime"]) == _comparable(case.in_one_go(ends, given))


@pytest.mark.parametrize(("ends", "goes_on"), _PAIRS)
def test_a_value_that_somebody_gave_stays_for_the_steps_that_run_again(
    ends: str, goes_on: str, runs: _Runs  # noqa: F811
) -> None:
    case = _Case(runs, [_step("first", more="on_error: skip, "), _step("reads", "{{old.value}}"), _step("old"), _step("last")])
    (case.work / "broken-first").touch()
    state = case.fails(ends, {}, "last")
    (case.work / "broken-last").unlink()
    (case.work / "saved.json").write_text(json.dumps(state))
    log, state, _ = case.goes_on(ends, "doc.yml", "--state", "saved.json", "--set", "prime.old.value=mine")
    assert log == ["last"]
    case.is_mended()
    log, state, _ = case.resumes(goes_on, state)
    assert log == ["first", "reads", "old", "last"]
    assert state["prime"]["reads"]["value"] == "mine"


_UP = _loop(
    "each: {in: input.files, as: file}", _step("upload", "url-of-{{file}}", "-{{file}}"),
    _step("link", "{{file}}: {{upload.value}}", "-{{file}}"), name="up", more="collect: link, label: 'of {{file}}', ",
)  # fmt: skip


@pytest.mark.parametrize(
    ("files", "runs_again"),
    [
        (["a", "c"], ["upload-c", "link-c"]),
        (["x", "b", "c"], [f"{step}-{file}" for file in "xbc" for step in ("upload", "link")]),
        (["a"], []),
        (["a", "b", "c", "d"], ["link-b", "upload-c", "link-c", "upload-d", "link-d"]),
        ([], []),
    ],
    ids=["one taken out", "another first one", "shorter", "longer", "none"],
)
@pytest.mark.parametrize(("ends", "goes_on"), _PAIRS)
def test_a_pass_that_had_begun_with_another_item_begins_again(
    files: list[str], runs_again: list[str], ends: str, goes_on: str, runs: _Runs  # noqa: F811
) -> None:
    case = _Case(runs, [_UP, _step("last", "{{prime.up.last.link.value}}")])
    state = case.fails(ends, {"input": {"files": ["a", "b", "c"]}}, "link-b")
    case.is_mended()
    given = ("-e", f"files={json.dumps(files)}")
    log, state, _ = case.resumes(goes_on, state, *given)
    assert log == [*runs_again, "last"]
    assert state["prime"]["up"]["collected"]["value"] == [f"{file}: url-of-{file}" for file in files]
    assert _comparable(state["prime"]) == _comparable(case.in_one_go(ends, {}, *given))


@pytest.mark.parametrize(("ends", "goes_on"), _PAIRS)
def test_a_state_without_the_digests_goes_on_in_its_pass(ends: str, goes_on: str, runs: _Runs) -> None:  # noqa: F811
    """An older version left it, and nothing says that the pass had begun with another item."""
    case = _Case(runs, [_UP])
    state = case.fails(ends, {"input": {"files": ["a", "b", "c"]}}, "link-b")
    case.is_mended()
    del state["prime"]["up"]["meta"]["item_digests"]
    log, state, _ = case.resumes(goes_on, state, "-e", 'files=["a", "c"]')
    assert log == ["link-c"]
    assert len(state["prime"]["up"]["meta"]["item_digests"]) == 2


_ALARM = "{type: tool, name: report, provider: shell, params: {command: echo, allowed_commands: [echo], args: ['%s']}}"


@pytest.mark.parametrize("name", ["", "gate"])
@pytest.mark.parametrize(("ends", "goes_on"), _PAIRS)
def test_an_if_that_takes_its_other_branch_now(name: str, ends: str, goes_on: str, runs: _Runs) -> None:  # noqa: F811
    gate = _if("state.input.urgent", _step("alarm"), _step("call"), other=_step("note"), name=name)
    alarm = f"state.prime.{name}.alarm" if name else "state.prime.alarm"
    case = _Case(runs, [gate, _if(f"has({alarm})", _ALARM % "an alarm", other=_ALARM % "no alarm")])
    state = case.fails(ends, {"input": {"urgent": True}}, "call")
    case.is_mended()
    log, state, _ = case.resumes(goes_on, state, "-e", "urgent=false")
    assert log == ["note"]
    assert state["prime"]["report"]["value"].strip() == "no alarm"
    assert _comparable(state["prime"]) == _comparable(case.in_one_go(ends, {"input": {"urgent": False}}))


@pytest.mark.parametrize("name", ["", "gate"])
@pytest.mark.parametrize("asks", ["for the inputs", "for its own step"])
@pytest.mark.parametrize(("ends", "goes_on"), _PAIRS)
def test_an_if_that_is_a_branch_of_a_tree_does_not_see_what_it_had_left(
    asks: str, name: str, ends: str, goes_on: str, runs: _Runs  # noqa: F811
) -> None:
    """It finds its steps at the full path through the group, too."""
    inputs = asks == "for the inputs"
    alarm = f"prime.all.{name}.alarm" if name else "prime.all.alarm"
    note = _step("note", f"[{{{{{alarm}.value}}}}]")
    gate = _if("state.input.urgent" if inputs else f"!has(state.{alarm})", _step("alarm"), _step("call"), other=note, name=name)
    case = _Case(runs, [f"{{type: dynamic, name: all, flow: tree, effects: [{gate}, {_step('beside')}]}}"])
    state = case.fails(ends, {"input": {"urgent": True}}, "call")
    case.is_mended()
    given = ("-e", "urgent=false") if inputs else ()
    log, state, _ = case.resumes(goes_on, state, *given)
    assert log == (["note"] if inputs else ["call"])
    whole = case.in_one_go(ends, {"input": {"urgent": not inputs}})
    assert _comparable(state["prime"]) == _comparable(whole)


@pytest.mark.parametrize("flow", ["chain", "tree"])
@pytest.mark.parametrize("files", [[], ["c"]])
@pytest.mark.parametrize(("ends", "goes_on"), _PAIRS)
def test_a_loop_that_runs_again_with_fewer_items(
    flow: str, files: list[str], ends: str, goes_on: str, runs: _Runs  # noqa: F811
) -> None:
    up = _UP.replace("name: up,", f"name: up, flow: {flow},")
    mail = _step("mail", "last: {{prime.up.last.link.value}}")
    case = _Case(runs, [_step("first", more="on_error: skip, "), up, mail])
    (case.work / "broken-first").touch()  # So everything runs again.
    state = case.fails(ends, {"input": {"files": ["a", "b"]}}, "mail")
    case.is_mended()
    given = ("-e", f"files={json.dumps(files)}")
    log, state, _ = case.resumes(goes_on, state, *given)
    assert log == ["first", *(f"{step}-{file}" for file in files for step in ("upload", "link")), "mail"]
    assert state["prime"]["mail"]["value"] == ("last: c: url-of-c" if files else "last: ")
    assert _comparable(state["prime"]) == _comparable(case.in_one_go(ends, {}, *given))
