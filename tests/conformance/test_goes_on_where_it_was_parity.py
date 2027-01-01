"""After a restart, a run goes on exactly where it was (#1258, #1259).

What had ended, well or not, doesn't run again: a run that was killed while a question was
open ends as one that nobody has killed, with the same steps, state, error and exit code.
Each step writes its name into a file when it runs, so one that is done twice is there twice.
"""

from __future__ import annotations

import json
import os
import re
import signal
import time
from collections.abc import Iterator
from pathlib import Path
from typing import Any

import pytest

from .test_ask_parity import electricity_binary  # noqa: F401  (the fixture)
from .test_kept_state_random import _comparable
from .test_paused_run_parity import (
    _ASKS,
    _DEADLINE_S,
    _PAIRS,
    _fails_until,
    _Runs,
    _writes,
)

pytestmark = pytest.mark.skipif(os.name != "posix", reason="needs signals")


def _fails(name: str, on_error: str = "fail") -> str:
    return _writes(name, name, then="; exit 3").replace("{type: tool,", f"{{type: tool, on_error: {on_error},")


def _does(*names: str) -> str:
    return ", ".join(_writes(name, name) for name in names)


def _asks(name: str = "go") -> str:
    return _ASKS.replace("name: go", f"name: {name}")


_YES = "{mode: cel, expr: 'true'}"
_BROKEN = "{mode: cel, expr: 'state.prime.nothing.here > 1', strict: true}"
#: Fails with another type of exception, which the text of a group names.
_NO_JSON = "{type: tool, name: bad, provider: json, params_json: '[{{input.nothing}}'}"

#: The question is `go`, and a second one `again`.
_DOCUMENTS = {
    "a step was passed over": f"effects: [{_fails('lint', 'skip')}, {_does('upload')}, {_asks()}, {_does('announce')}]",
    "two questions": f"effects: [{_fails('lint', 'continue')}, {_asks()}, {_does('pay')}, {_asks('again')}, {_does('receipt')}]",
    "a group was passed over": f"effects: [{{type: dynamic, name: all, on_error: skip, effects: [{_does('one')}, {_fails('two')}]}}, {_asks()}, {_asks('again')}, {_does('last')}]",
    "a use was passed over": f"effects: [{{type: use, name: child, path: failing.yml, on_error: skip}}, {_asks()}, {_does('last')}]",
    "the question of an if was passed over": f"effects: [{{type: if, name: gate, on_error: skip, if: {_BROKEN}, then: [{_does('one')}]}}, {{type: if, on_error: skip, if: {_BROKEN}, then: [{_does('two')}]}}, {_asks()}, {_does('last')}]",
    "an if goes on in its else": f"effects: [{{type: if, name: gate, on_error: continue, if: {_BROKEN}, then: [], else: [{_does('one')}, {_asks()}, {_does('two')}]}}, {_does('last')}]",
    "an else had failed": f"effects: [{{type: dynamic, name: all, effects: [{{type: if, on_error: continue, if: {_BROKEN}, then: [], else: [{_fails('one')}]}}, {_does('never')}], finally: [{_asks()}]}}, {_does('last')}]",
    "a while that couldn't be asked": f"effects: [{{type: loop, name: some, on_error: continue, max_iterations: 3, while: {_BROKEN}, body: [{_does('one')}]}}, {_asks()}, {_does('last')}]",
    "a pass was passed over": f"effects: [{{type: loop, name: some, on_error: continue, each: {{in: input.items, as: it}}, body: [{_does('draft')}, {{type: if, if: {{mode: cel, expr: 'state.it != 2'}}, then: [{_fails('bad')}]}}, {_asks()}, {_does('sent')}]}}, {_does('last')}]",
    "a pass of a while was passed over": f"effects: [{{type: loop, name: some, on_error: continue, max_iterations: 5, while: {{mode: cel, expr: 'state.iter.count < 4'}}, body: [{_does('draft')}, {{type: if, if: {{mode: cel, expr: 'state.iter.index != 2'}}, then: [{_fails('bad')}]}}, {_asks()}, {_does('sent')}]}}, {_does('last')}]",
    "a step in a pass was passed over": f"effects: [{{type: loop, name: some, each: {{in: input.items, as: it}}, body: [{_fails('lint', 'skip')}, {_does('draft')}, {_asks()}, {_does('sent')}]}}]",
    "a pass beside others had failed": f"effects: [{{type: loop, name: some, flow: tree, each: {{in: input.items, as: it}}, body: [{{type: if, if: {{mode: cel, expr: 'state.it != 2'}}, then: [{_fails('bad')}]}}, {_asks()}, {_does('sent')}]}}, {_does('last')}]",
    "a pass beside others was passed over": f"effects: [{{type: loop, name: some, flow: tree, on_error: continue, each: {{in: input.items, as: it}}, body: [{{type: if, if: {{mode: cel, expr: 'state.it != 2'}}, then: [{_fails('bad')}]}}, {_asks()}, {_does('sent')}]}}, {_does('last')}]",
    "a branch had failed": f"effects: [{{type: dynamic, name: all, flow: tree, effects: [{_fails('bad')}, {{type: dynamic, name: b, effects: [{_does('one')}, {_asks()}, {_does('two')}]}}]}}, {_does('last')}]",
    "a branch had failed, and the other one fails": f"effects: [{{type: dynamic, name: all, flow: tree, effects: [{_NO_JSON}, {{type: dynamic, name: b, effects: [{_asks()}, {_fails('two')}]}}]}}, {_does('last')}]",
    "a branch of a used document had failed": f"effects: [{{type: use, name: child, path: parallel.yml}}, {_does('last')}]",
    "a branch had failed, and the group stops": f"effects: [{{type: dynamic, name: all, flow: tree, stop_on_error: true, max_concurrency: 2, effects: [{{type: dynamic, name: b, effects: [{_asks()}, {_does('two')}]}}, {_fails('bad')}, {_does('never')}]}}, {_does('last')}]",
    "both branches had failed before the finally": f"effects: [{{type: dynamic, name: all, flow: tree, effects: [{_NO_JSON}, {{type: dynamic, name: b, effects: [{_writes('nap', 'nap', then='; sleep 0.5')}, {_fails('two')}]}}], finally: [{_asks()}]}}, {_does('last')}]",
    "a finally after a failure": f"effects: [{_fails('deploy')}]\nfinally: [{_does('note')}, {_asks('back')}, {_does('more')}, {_asks()}, {{type: if, if: {{mode: cel, expr: \"state.prime.go.value == 'go' && state.prime.deploy.meta.error != null\"}}, then: [{_does('rollback')}]}}]",
    "a finally with a step's name": f"effects: [{_does('same')}, {_fails('deploy')}]\nfinally: [{_asks()}, {_does('note')}]",
    "a finally that fails": f"effects: [{_does('one')}]\nfinally: [{_fails('note', 'skip')}, {_asks()}, {_fails('clean')}]",
    "a use whose try fails": f"effects: [{{type: use, name: child, path: failing-then-asks.yml, retries: {{max_attempts: 2, backoff_ms: 10}}}}, {_does('last')}]",
    "a use whose check says no": f"effects: [{{type: use, name: child, path: asks.yml, retries: {{max_attempts: 2, backoff_ms: 10}}, expect: {{mode: cel, expr: 'false'}}}}, {_does('last')}]",
}  # fmt: skip

#: Steps that fail, each in a way of its own. The run ends with what their nodes say.
_FAILURES = {
    "an exit code": _fails("bad"),
    "a program that isn't there": "{type: tool, name: bad, provider: shell, params: {command: no-such-program, allowed_commands: [no-such-program]}}",
    "a program that isn't allowed": "{type: tool, name: bad, provider: shell, params: {command: rm, allowed_commands: [sh]}}",
    "too slow": "{type: tool, name: bad, timeout_ms: 1000, provider: shell, params: {command: sleep, args: ['30'], allowed_commands: [sleep]}}",
    "no JSON": "{type: tool, name: bad, provider: shell, params: {command: echo, args: [no], parse: json, allowed_commands: [echo]}}",
    "too much": "{type: tool, name: bad, provider: shell, params: {command: head, args: ['-c', '3000000', /dev/zero], max_output_mb: 1, allowed_commands: [head]}}",
    "params that aren't JSON": _NO_JSON,
    "a check that says no": "{type: tool, name: bad, provider: json, params: {input: '{\"a\": 1}'}, expect: {mode: cel, expr: 'value.a == 2'}}",
    "a check that can't be made": "{type: tool, name: bad, provider: json, params: {input: '{\"a\": 1}'}, expect: {mode: cel, expr: 'value.b.c == 2'}}",
    "each of its tries": _writes("bad", "bad", then="; exit 3").replace("{type: tool,", "{type: tool, retries: {max_attempts: 2, backoff_ms: 10},"),
    "nobody answers there": "{type: tool, name: bad, provider: http, params: {url: 'http://127.0.0.1:9/', method: GET, allow_private: true}}",
    "a file that isn't there": "{type: tool, name: bad, provider: fs, params: {operation: read, path: nothing.txt}}",
    "each try of a prompt": "{type: prompt, name: unfit, prompt_type: json, template: hi, schema: {type: object, required: [a]}, retries: {max_attempts: 2, backoff_ms: 10}}",
    "an adapter's error": "{type: prompt, name: bad, template: hi}",
    "a reply that doesn't fit": "{type: prompt, name: unfit, prompt_type: json, template: hi, schema: {type: object, required: [a]}}",
    "a document that isn't there": "{type: use, name: bad, path: '{{input.nothing}}nothing.yml'}",
    "an input that a document needs": "{type: use, name: bad, path: needs.yml}",
    "a document that fails": "{type: use, name: bad, path: failing.yml}",
    "a plan that isn't one": "{type: use, name: bad, inline: '{{input.items}}'}",
    "a question that can't be answered": f"{{type: if, name: bad, if: {_BROKEN}, then: [{_does('never')}]}}",
    "one without a name": f"{{type: if, if: {_BROKEN}, then: [{_does('never')}]}}",
    "a branch of it": f"{{type: if, name: bad, if: {_YES}, then: [{_fails('two')}]}}",
    "a while": f"{{type: loop, name: bad, max_iterations: 3, while: {_BROKEN}, body: [{_does('never')}]}}",
    "too many passes": f"{{type: loop, name: bad, max_iterations: 2, each: {{in: input.items, as: it}}, body: [{_does('never')}]}}",
    "a pass": f"{{type: loop, name: bad, each: {{in: input.items, as: it}}, body: [{_fails('two')}]}}",
    "a pass beside others": f"{{type: loop, name: bad, flow: tree, each: {{in: input.items, as: it}}, body: [{_fails('two')}]}}",
    "two branches": f"{{type: dynamic, name: bad, flow: tree, effects: [{_writes('two', 'two', then='; sleep 0.5; exit 3')}, {_NO_JSON.replace('bad', 'three')}]}}",
    "a finally": f"{{type: dynamic, name: bad, effects: [{_does('one')}], finally: [{_fails('two')}]}}",
    "both of them": f"{{type: dynamic, name: bad, effects: [{_fails('one')}], finally: [{_fails('two')}]}}",
}  # fmt: skip
_CHILDREN = {
    "failing.yml": f"effects: [{_does('one')}, {_fails('two')}]",
    "failing-then-asks.yml": f"effects: [{_does('one')}, {_fails('two')}]\nfinally: [{_asks()}]",
    "needs.yml": f"interface: {{inputs: {{who: {{type: string, required: true}}}}}}\neffects: [{_does('never')}]",
    "scripted-replies.yaml": "{prime.all.bad: [error: {kind: unauthorized}], prime.bad: [error: {kind: unauthorized}], prime.all.unfit: [text: 'no'], prime.unfit: [text: 'no']}",
    "parallel.yml": f"flow: tree\neffects: [{_NO_JSON}, {{type: dynamic, name: b, effects: [{_asks()}, {_fails('two')}]}}]",
    "asks.yml": f"effects: [{_fails('one', 'skip')}, {_asks()}, {_does('two')}]",
}


class _Folder:
    def __init__(self, folder: Path, electricity: Path, document: str) -> None:
        folder.mkdir()
        self.runs = _Runs(folder, electricity)
        self.out = folder / "out.json"
        for name, text in {**_CHILDREN, "doc.yml": document}.items():
            (self.runs.work / name).write_text(text + "\n")
        (self.runs.work / "input.json").write_text(json.dumps({"input": {"items": [1, 2, 3]}}))

    def start(self, engine: str, *args: str) -> Any:
        as_json = ["--json"] if engine == "cof" else []  # electricity always gives it.
        return self.runs.start(engine, *args, *as_json, "--out", str(self.out))

    def ends(self, process: Any) -> dict[str, Any]:
        out, said = process.communicate(timeout=_DEADLINE_S)
        assert out.startswith("{"), (out, said)
        told = json.loads(out)
        state = _comparable(json.loads(self.out.read_text())["prime"])
        return {
            "log": self.runs.log(), "code": process.returncode, "error": told["error"],
            "warnings": told["warnings"], "state": state,
        }  # fmt: skip


@pytest.fixture
def folders(tmp_path: Path, electricity_binary: Path) -> Iterator[Any]:  # noqa: F811
    made: list[_Folder] = []

    def make(document: str) -> _Folder:
        made.append(_Folder(tmp_path / str(len(made)), electricity_binary, document))
        return made[-1]

    yield make
    for folder in made:
        folder.runs.close()


def _answers_until_the_end(folder: _Folder, process: Any, killed_at_each: list[str]) -> dict[str, Any]:
    """Answers each question. The run is killed at each one, and the next of the engines goes on."""
    runs, until = folder.runs, time.monotonic() + 2 * _DEADLINE_S
    engines = iter(killed_at_each * 20)
    while process.poll() is None:
        assert time.monotonic() < until, f"it doesn't end: {runs.log()}"
        time.sleep(0.05)
        # Whatever runs beside the question comes to its end.
        size = len(runs.log())
        if not runs.waiting():
            continue
        time.sleep(0.7)
        if len(runs.log()) != size or not (waiting := runs.waiting()):
            continue
        if killed_at_each:
            runs.dies(process)
        for _ in waiting if killed_at_each else waiting[:1]:
            runs.answer()
        if killed_at_each:
            process = folder.start(next(engines), "--resume", runs.folder().name)
    return folder.ends(process)


@pytest.mark.parametrize("what", _DOCUMENTS)
@pytest.mark.parametrize(("first", "second"), _PAIRS)
def test_a_run_that_was_killed_ends_as_one_in_one_go(folders: Any, what: str, first: str, second: str) -> None:
    given = ("doc.yml", "--state", "input.json")
    whole = folders(_DOCUMENTS[what])
    in_one_go = _answers_until_the_end(whole, whole.start(first, *given), [])
    killed = folders(_DOCUMENTS[what])
    gone_on = _answers_until_the_end(killed, killed.start(first, *given), [second, first])
    if "flow: tree" in _DOCUMENTS[what]:
        for each in (in_one_go, gone_on):
            each["log"].sort()
    assert gone_on == in_one_go


@pytest.mark.parametrize("what", _FAILURES)
@pytest.mark.parametrize(("first", "second"), [("cof", "electricity"), ("electricity", "cof")])
def test_a_failure_from_before_the_restart_is_the_one_in_one_go(folders: Any, what: str, first: str, second: str) -> None:
    """At the end of the run, and in the text of a group in which another branch fails as well."""
    other = f"{{type: dynamic, name: b, effects: [{_asks()}, {_fails('other')}]}}"
    group = f"{{type: dynamic, name: all, flow: tree, effects: [{_FAILURES[what]}, {other}]}}"
    ends = []
    for document in (f"effects: [{_FAILURES[what]}]\nfinally: [{_asks()}]", f"effects: [{group}]"):
        for killed_at_each in ([], [second, first]):
            folder = folders(f"{document}\nadapter: scripted\nmodel: m")
            process = folder.start(first, "doc.yml", "--state", "input.json")
            ends.append(_answers_until_the_end(folder, process, killed_at_each))
            ends[-1]["log"].sort()
    assert ends[0]["code"] == ends[2]["code"] == 1
    assert ends[0]["error"] and "failed in parallel" in ends[2]["error"]
    assert ends[1::2] == ends[::2]


@pytest.mark.parametrize(("first", "second"), _PAIRS)
def test_a_step_that_a_shutdown_ends_before_the_run_begins_again(folders: Any, first: str, second: str) -> None:
    """A computer that shuts down ends every program, in any order."""
    waits = "echo $$ > pid; test -e again || exec sleep 60; echo sent >> log"
    long = _writes("long", "long").replace("echo long >> log", waits)
    folder = folders(f"effects: [{{type: dynamic, name: all, flow: tree, effects: [{_asks()}, {long}]}}, {_does('last')}]")
    runs = folder.runs
    process = folder.start(first, "doc.yml")
    runs.asked()
    until = time.monotonic() + _DEADLINE_S
    while not (pid := runs.work / "pid").exists() or not pid.read_text().strip():
        assert time.monotonic() < until, "the step didn't begin"
        time.sleep(0.02)
    os.kill(int(pid.read_text()), signal.SIGTERM)
    time.sleep(0.3)
    code, said = runs.dies(process, signal.SIGTERM)
    assert code == 143, said
    (runs.work / "again").touch()
    runs.answer()
    ended = folder.ends(folder.start(second, "--resume", runs.folder().name))
    assert (ended["code"], ended["error"], ended["log"]) == (0, None, ["sent", "last"])


#: What a run is stopped in, at `long`. That is no failure, so nothing passes over it.
_CUT_OFF = {
    "a group": "{type: dynamic, name: all, on_error: skip, effects: [LONG, AFTER]}",
    "a group whose failure counts": "{type: dynamic, name: all, effects: [LONG, AFTER]}",
    "a group beside another one": "{type: dynamic, name: all, flow: tree, on_error: skip, effects: [{type: dynamic, name: a, on_error: skip, effects: [LONG, AFTER]}, {type: dynamic, name: b, effects: [BESIDE]}]}",
    "a group beside one that has failed": "{type: dynamic, name: all, flow: tree, on_error: skip, effects: [{type: dynamic, name: b, flow: tree, effects: [FAILS, TOO]}, {type: dynamic, name: a, effects: [LONG, LATE]}]}",
    "a loop": "{type: loop, name: all, on_error: continue, each: {in: input.items, as: it}, body: [LONG, AFTER]}",
    "a loop that ends in a finally": "{type: loop, name: all, on_error: break, each: {in: input.items, as: it}, body: [{type: dynamic, name: a, effects: [FAILS], finally: [LONG]}, AFTER]}",
    "a loop with a while": "{type: loop, name: all, on_error: break, max_iterations: 2, while: YES, body: [LONG, AFTER]}",
    "a loop whose passes run at the same time": "{type: loop, name: all, flow: tree, on_error: continue, each: {in: input.one, as: it}, body: [LONG, AFTER]}",
    "a loop without a name": "{type: loop, on_error: continue, each: {in: input.items, as: it}, body: [LONG, AFTER]}",
    "a use": "{type: use, name: all, on_error: skip, path: long.yml}",
    "an if": "{type: if, name: all, on_error: skip, if: YES, then: [LONG, AFTER]}",
    "an if without a name": "{type: if, on_error: continue, if: YES, then: [LONG, AFTER]}",
    "a finally": "{type: dynamic, name: all, on_error: skip, effects: [{type: dynamic, name: a, on_error: skip, effects: [BESIDE], finally: [LONG]}, AFTER]}",
}  # fmt: skip


def _has_an_end(node: Any) -> bool:
    return bool(node and node["meta"]["completed_at"])


@pytest.mark.parametrize("what", _CUT_OFF)
@pytest.mark.parametrize(("first", "second"), _PAIRS)
def test_what_a_signal_has_cut_off_begins_again(folders: Any, what: str, first: str, second: str) -> None:
    """SIGTERM ends a run that goes on while it asks nothing, and the computer doesn't wait for
    its `finally:`. What the run was in then has an end, too, but it still has to be done."""

    def waits(name: str) -> str:
        until = f"for i in $(seq 600); do test -e {name}.go && break; sleep 0.1; done"
        return _writes(name, name, then=f"; {until}")

    late = _writes("late", "late", then="; sleep 2; exit 3")  # Also in one go it fails after the others.
    steps = {"LONG": waits("long"), "AFTER": _does("after"), "BESIDE": _does("beside"), "YES": _YES}
    steps |= {"FAILS": _fails("fails"), "TOO": _fails("too"), "LATE": late}
    cut_off = re.sub("|".join(steps), lambda word: steps[word[0]], _CUT_OFF[what])
    document = f"effects: [{_asks()}, {cut_off}, {_does('last')}]\nfinally: [{waits('slow')}]"
    in_one_go, folder = (folders(document) for _ in range(2))
    for each in (in_one_go, folder):
        (each.runs.work / "long.yml").write_text(f"effects: [{waits('long')}, {_does('after')}]")
        (each.runs.work / "input.json").write_text(json.dumps({"input": {"items": [1, 2], "one": [1]}}))
    for name in ("long.go", "slow.go"):
        (in_one_go.runs.work / name).touch()
    given = ("doc.yml", "--state", "input.json")
    whole = _answers_until_the_end(in_one_go, in_one_go.start(first, *given), [])
    assert (whole["code"], whole["error"]) == (0, None)

    runs = folder.runs
    process = folder.start(first, *given)
    runs.asked()
    runs.dies(process)
    runs.answer()
    process = folder.start(second, "--resume", runs.folder().name)
    runs.wait_for("long")
    if what.startswith("a group beside"):
        until = time.monotonic() + _DEADLINE_S
        while not _has_an_end(json.loads((runs.folder() / "state.json").read_text())["prime"].get("all", {}).get("b")):
            assert time.monotonic() < until, "the other group didn't end"
            time.sleep(0.05)
    os.kill(process.pid, signal.SIGTERM)
    again = ["long", "slow"]
    if what.endswith("a finally"):  # A signal doesn't cut it short. What comes after it doesn't begin.
        time.sleep(0.5)
        again = ["slow"]
        (runs.work / "long.go").touch()
    runs.wait_for("slow")
    assert "after" not in runs.log()
    runs.dies(process)
    for name in ("long.go", "slow.go"):
        (runs.work / name).touch()
    ended = folder.ends(folder.start(first, "--resume", runs.folder().name))
    assert ended["log"][-2:] == ["last", "slow"]
    if what == "a loop that ends in a finally":  # The group had failed, and says what came while it cleaned up.
        assert ended["state"]["all"]["iter_0"]["a"]["meta"].pop("finally_error") == "Interrupted (SIGTERM)"
    for each in (whole, ended):
        each["log"].sort()
    assert ended == {**whole, "log": sorted([*whole["log"], *again])}


@pytest.mark.parametrize(("first", "second"), [("cof", "electricity"), ("electricity", "cof")])
def test_what_a_limit_has_cut_off_begins_again(folders: Any, first: str, second: str) -> None:
    waits = "; for i in $(seq 600); do test -e again && break; sleep 0.1; done"
    long, slow = (_writes(name, name, then=waits) for name in ("long", "slow"))
    group = f"{{type: dynamic, name: all, on_error: skip, effects: [{long}, {_does('after')}]}}"
    folder = folders(f"effects: [{_asks()}, {group}, {_does('last')}]\nfinally: [{slow}]")
    runs = folder.runs
    # Only the run that it is to stop has the limit, however slow the others are.
    config = runs.work.parent / "home" / ".config" / "circuitry" / "config.json"
    process = folder.start(first, "doc.yml")
    runs.asked()
    runs.dies(process)
    runs.answer()
    config.parent.mkdir(parents=True, exist_ok=True)
    config.write_text(json.dumps({"runtime": {"limits": {"time": "8s"}}}))
    process = folder.start(second, "--resume", runs.folder().name)
    runs.wait_for("slow")  # The limit has stopped `long`.
    runs.dies(process)
    config.unlink()
    (runs.work / "again").touch()
    ended = folder.ends(folder.start(first, "--resume", runs.folder().name))
    assert (ended["code"], ended["error"]) == (0, None)
    assert ended["log"] == ["long", "slow", "long", "after", "last", "slow"]


def test_what_electricity_cant_run_isnt_passed_over_after_a_restart(folders: Any) -> None:
    """It ends the run, whatever `on_error` says, so nothing after it runs. Cof can run it."""
    group = f"{{type: dynamic, name: all, on_error: skip, effects: [{{type: use, name: child, inline: '{{{{input.plan}}}}', on_error: skip}}, {_does('after')}]}}"
    document = f"effects: [{group}, {_does('last')}]\nfinally: [{_asks()}]"
    ends = {}
    for second in ("electricity", "cof"):
        folder = folders(document)
        plan = "effects: [{type: tool, name: encoded, provider: base64, params: {mode: encode, input: a}}]"
        (folder.runs.work / "input.json").write_text(json.dumps({"input": {"plan": plan}}))
        process = folder.start("electricity", "doc.yml", "--state", "input.json")
        folder.runs.asked()
        folder.runs.dies(process)
        process = folder.start(second, "--resume", folder.runs.folder().name)
        ends[second] = _answers_until_the_end(folder, process, [])
    assert (ends["electricity"]["code"], ends["electricity"]["log"]) == (1, [])
    assert "can't run this orchestration" in ends["electricity"]["error"]
    assert (ends["cof"]["code"], ends["cof"]["log"]) == (0, ["after", "last"])


@pytest.mark.parametrize(("first", "second"), _PAIRS)
def test_a_run_that_has_ended_is_tried_again_from_its_first_failure(folders: Any, first: str, second: str) -> None:
    """Somebody asks for another try with `--resume`, also of what `on_error` had passed over."""
    steps = f"{_does('one')}, {_fails('lint', 'skip')}, {_does('two')}, {_fails('bad')}"
    folder = folders(f"effects: [{steps}]\nfinally: [{_does('clean')}]")
    assert folder.ends(folder.start(first, "doc.yml"))["code"] == 1
    begins = ["one", "lint", "two", "bad", "clean"]
    assert folder.runs.log() == begins
    (folder.runs.work / "ended.json").write_text(folder.out.read_text())
    again = folder.ends(folder.start(second, "doc.yml", "--state", "ended.json", "--resume", "it"))
    assert (again["code"], again["log"]) == (1, [*begins, "lint", "two", "bad", "clean"])


#: What a run does that is tried again after a failure, and that dies at its question.
_TRIED_AGAIN = {
    "a branch that waits for its turn": (
        f"effects: [{{type: dynamic, name: all, flow: tree, max_concurrency: 1, effects: [{{type: dynamic, name: a, effects: [{_fails_until('fixed', 'one')}, {_asks()}]}}, {_fails_until('fixed', 'two')}, {{type: use, name: c, path: child.yml, expect: {{mode: cel, expr: 'value.said == \"yes\"'}}}}]}}, {_does('last')}]",
        ["one", "two", "last"],
    ),
    "a finally": (
        f"effects: [{_fails_until('fixed', 'one')}]\nfinally: [{_does('note')}, {_asks()}, {_does('clean')}]",
        ["one", "note", "clean"],
    ),
    "a finally of which one step had worked": (
        f"effects: [{{type: dynamic, name: all, flow: tree, max_concurrency: 1, effects: [{{type: dynamic, name: a, effects: [{_fails_until('fixed', 'one')}, {_asks()}]}}, {{type: dynamic, name: b, effects: [{_does('two')}], finally: [{_does('note')}, {_fails_until('fixed', 'clean')}]}}]}}, {_does('last')}]",
        ["one", "note", "clean", "last"],
    ),
    "a pass": (
        f"effects: [{{type: loop, name: all, each: {{in: input.items, as: it}}, body: [{_fails_until('fixed', 'one')}, {_asks()}, {_does('sent')}]}}, {_fails_until('fixed', 'two')}]",
        [*["one", "sent"] * 3, "two"],
    ),
}  # fmt: skip


@pytest.mark.parametrize("what", _TRIED_AGAIN)
@pytest.mark.parametrize(("first", "second"), _PAIRS)
def test_what_had_failed_in_an_earlier_try_is_done_again(folders: Any, what: str, first: str, second: str) -> None:
    """With `--resume`, somebody asked for that. The run that does it is killed, and hadn't got there."""
    document, does = _TRIED_AGAIN[what]
    folder = folders(document)
    work = folder.runs.work
    says = "if test -e fixed; then printf yes; else printf no; fi"
    (work / "child.yml").write_text(
        "interface: {outputs: {said: prime.says.value}}\n"
        f"effects: [{{type: tool, name: says, provider: shell, params: {{command: sh, allowed_commands: [sh], args: [-c, '{says}']}}}}]"
    )
    failed = folder.start(first, "doc.yml", "--state", "input.json")
    assert _answers_until_the_end(folder, failed, [])["code"] == 1
    (work / "ended.json").write_text(folder.out.read_text())
    (work / "log").unlink(missing_ok=True)
    (work / "fixed").touch()
    again = folder.start(first, "doc.yml", "--state", "ended.json", "--resume", "it")
    ended = _answers_until_the_end(folder, again, [second, first])
    assert (ended["code"], ended["log"]) == (0, does), ended["error"]


@pytest.mark.parametrize("engine", ["cof", "electricity"])
@pytest.mark.parametrize("how", ["skip", "fail"])
def test_a_step_that_failed_counts_as_ended_for_until_too(folders: Any, engine: str, how: str) -> None:
    """The run would go past it otherwise. In a pass, after one that was passed over."""
    body = f"{{type: if, if: {{mode: cel, expr: 'state.it == 1'}}, then: [{_fails('bad')}]}}, {_fails('lint', how)}, {_does('after')}"
    loop = f"{{type: loop, name: some, on_error: continue, each: {{in: input.items, as: it}}, body: [{body}]}}"
    folder = folders(f"effects: [{loop}, {_does('last')}]\nfinally: [{_asks()}]")
    process = folder.start(engine, "doc.yml", "--state", "input.json", "--until", "prime.some.iter_1.lint")
    folder.runs.asked()
    folder.runs.dies(process)
    folder.runs.answer()
    out, _said = folder.start(engine, "--resume", folder.runs.folder().name).communicate(timeout=_DEADLINE_S)
    assert "This step is finished in the saved state" in json.loads(out)["error"]
    assert folder.runs.log() == ["bad", "lint"]
