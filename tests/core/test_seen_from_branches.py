"""Steps that run at the same time read the state while others write into it (#1293).

Python ends whoever goes through a mapping that grows meanwhile, with "dictionary changed
size during iteration". So a branch reads copies of the containers around it, whose ``meta``
is all that the others write to (``core.scope.SeenFromBranches``).
"""

from __future__ import annotations

import json
import sys
import textwrap
import threading
import types
from collections.abc import Iterator
from dataclasses import dataclass
from pathlib import Path
from typing import Any

import pytest
from run_from_cases import saved, start

from circuitry.adapters.base import GenerateResult
from circuitry.cli.config import CircuitryConfig
from circuitry.cli.runtime_shim import RunRequest, run
from circuitry.core.scope import SeenFromBranches

#: Longer than any of these waits takes, on a machine that has much else to do.
DEADLINE = 60


@dataclass(frozen=True)
class EchoAdapter:
    name: str = "echo"

    def generate(self, *, model: str, prompt: str, timeout_seconds: int = 120) -> GenerateResult:
        return GenerateResult(text=prompt, raw={})


def _run(folder: Path, document: str, **state_and_more: Any) -> Any:
    folder.mkdir(exist_ok=True)
    (folder / "document.yml").write_text(document, encoding="utf-8")
    inputs = state_and_more.pop("inputs", {})
    result = run(
        RunRequest(
            orchestration_path=folder / "document.yml",
            state_path=None,
            out_path=None,
            dry_run=False,
            validate_only=False,
            initial_state={"input": inputs},
            adapter=EchoAdapter(),
            skip_preflight=True,
            **state_and_more,
        )
    )
    assert result.ok, result.error
    assert not result.warnings
    return result.state["prime"]


@pytest.fixture
def threads_that_take_turns_all_the_time() -> Iterator[None]:
    before = sys.getswitchinterval()
    sys.setswitchinterval(1e-6)
    yield
    sys.setswitchinterval(before)


CHILD = """
name: child
interface: {inputs: {x: {type: integer}, around: {type: object}}}
effects:
  - {type: tool, name: twice, provider: cel, params: {expr: "state.input.x * 2"}}
"""

#: What a pass or a branch does: each step reads all of the state, or the container around.
STEPS = """
- {type: tool, name: sum, provider: cel, params: {expr: "state.input.one + size(state.prime)"}, expect: "value > 0"}
- {type: if, if: {mode: cel, expr: "size(state) > 0"}, then: [{type: tool, name: then, provider: cel, params: {expr: "1"}}]}
- {type: prompt, name: say, template: "{{#prime.all.meta}}{{flow}}{{mode}}{{/prime.all.meta}} {{{prime.all}}}"}
- {type: use, name: child, path: child.yml, inputs: {x: 2, around: {from: prime.all}}}
- {type: if, if: {mode: cel, expr: "state.prime.child.twice.value == 4 && has(state.prime.all.meta)"}, then: []}
"""


def _indented(text: str, by: int) -> str:
    return "".join(" " * by + line + "\n" for line in text.strip().splitlines())


LOOP = f"""
name: loop
effects:
  - type: loop
    name: all
    flow: tree
    max_concurrency: 8
    label: "pass {{{{x}}}}"
    collect: sum
    each: {{in: input.items, as: x}}
    body:
{_indented(STEPS, 6)}
"""

#: Its branches are loops without a name: these, too, note what they did in the group's node.
GROUP = """
name: group
effects:
  - type: dynamic
    name: all
    flow: tree
    effects:
""" + "".join(
    f"""
      - type: loop
        each: {{in: input.few, as: x}}
        body:
{_indented(STEPS.replace("name: ", f"name: b{n}_").replace("prime.child", f"prime.b{n}_child"), 10)}
"""
    for n in range(8)
)


def _in_a_branch(document: str) -> str:
    """*document*, with its effects in a branch of the group ``top``."""
    effects = document.split("effects:\n", 1)[1]
    return f"""
name: nested
effects:
  - type: dynamic
    name: top
    flow: tree
    effects:
{textwrap.indent(effects, "    ")}
"""


def _in_a_loop(document: str) -> str:
    """*document*, with its effects in the passes of the loop ``rounds``, one after the other."""
    effects = document.split("effects:\n", 1)[1]
    return f"""
name: rounds
effects:
  - type: loop
    name: rounds
    each: {{in: input.rounds, as: round}}
    body:
{textwrap.indent(effects, "    ")}
"""


#: In a branch, the path of a container begins at the branch. Its full one is needed.
LOOP_IN_A_BRANCH = _in_a_branch(LOOP).replace("prime.all", "prime.top.all")
GROUP_IN_A_LOOP_IN_A_BRANCH = _in_a_branch(_in_a_loop(GROUP))


@pytest.mark.parametrize(
    "document",
    [LOOP, GROUP, LOOP_IN_A_BRANCH, GROUP_IN_A_LOOP_IN_A_BRANCH],
    ids=["loop", "group", "loop-in-a-branch", "group-in-a-loop-in-a-branch"],
)
def test_no_step_fails_because_another_one_writes(
    document: str, tmp_path: Path, threads_that_take_turns_all_the_time: None
) -> None:
    (tmp_path / "child.yml").write_text(CHILD, encoding="utf-8")
    prime = _run(
        tmp_path,
        document,
        inputs={"one": 1, "items": list(range(48)), "few": [1, 2, 3], "rounds": [1]},
        live_state_path=tmp_path / "live.json",
        events_path=tmp_path / "events.jsonl",
    )
    outermost = "top" if "top" in prime else "all"
    if document in (LOOP, LOOP_IN_A_BRANCH):
        loop = prime["all"] if document is LOOP else prime["top"]["all"]
        assert len(loop["collected"]["value"]) == 48
    live = json.loads((tmp_path / "live.json").read_text(encoding="utf-8"))
    assert list(live["prime"][outermost]) == list(prime[outermost])


def test_what_the_others_note_does_not_reach_a_branch_that_has_begun() -> None:
    meta: dict[str, Any] = {"flow": "tree", "labels": ["a"], "unnamed": {"0": {"pass": 1}}}
    inner = {"meta": meta, "before": {"value": 1}}
    outer = {"meta": {"mode": "each"}, "inner": inner}
    # As a step sees them: by the full path, by the group's own name, and with a `prev`.
    ctx: dict[str, Any] = {
        "input": {"much": [1]},
        "prime": {"outer": outer, "inner": {**inner, "prev": {}}},
        "inner": inner,
    }
    as_it_was = json.loads(json.dumps(ctx))

    seen = SeenFromBranches(threading.RLock(), "prime.outer.inner").now(ctx)
    outer["meta"]["progress"] = {"done": 1}
    meta["labels"].append("b")
    meta["unnamed"]["0"]["n"] = 1
    meta["unnamed"]["1"] = {}
    meta["writes"] = {}

    assert seen == as_it_was
    assert seen["input"] is ctx["input"]
    assert seen["prime"]["outer"]["inner"]["before"] is inner["before"]


def test_a_pass_sees_the_loop_as_it_is_when_the_pass_begins(tmp_path: Path) -> None:
    prime = _run(
        tmp_path,
        """
name: loop
effects:
  - type: loop
    name: all
    flow: tree
    max_concurrency: 1
    label: "pass {{x}}"
    collect: sizes
    each: {in: input.items, as: x}
    body:
      - type: tool
        name: sizes
        provider: cel
        params:
          expr: >-
            [size(state.prime.all.meta.pass_labels), size(state.prime.all.meta.item_digests),
            size(state.prime.all.meta.finished_passes)]
""",
        inputs={"items": [5, 6, 7]},
    )
    assert prime["all"]["collected"]["value"] == [[1, 1, 0], [2, 2, 1], [3, 3, 2]]


STEPS_BEFORE_AND_AFTER = """
effects:
  - type: dynamic
    name: all
    flow: tree
    effects:
      - type: dynamic
        name: other
        effects:
          - {type: prompt, name: one, template: "other one"}
          - {type: prompt, name: two, template: "other sees {{{prime.all.start}}}"}
      - type: dynamic
        name: start
        effects:
          - {type: prompt, name: one, template: "start one"}
          - {type: prompt, name: two, template: "start two"}
          - {type: prompt, name: three, template: "start three"}
"""
PASSES_BEFORE_AND_AFTER = """
effects:
  - type: loop
    name: all
    flow: tree
    each: {in: input.items, as: x}
    body:
      - {type: prompt, name: one, template: "{{x}} one"}
      - {type: prompt, name: two, template: "{{x}} {{^iter.index}}sees {{{prime.all.iter_1}}}{{/iter.index}}{{#iter.index}}two{{/iter.index}}"}
      - {type: prompt, name: three, template: "{{x}} three"}
"""


class _OtherReadsLate:
    """Answers. In the second run, ``other`` goes on when ``start`` has written ``two``."""

    name = "other-reads-late"

    def __init__(self, *, is_first_run: bool) -> None:
        self._is_first_run = is_first_run
        self._has_written = threading.Event()
        self.seen = ""

    def generate(self, *, prompt: str, **_: Any) -> GenerateResult:
        if self._is_first_run and not prompt.endswith("one"):
            raise RuntimeError("no reply")
        if prompt == "start three":
            self._has_written.set()
        elif prompt == "other one" and not self._is_first_run:
            assert self._has_written.wait(DEADLINE), "`start` never got to its third step"
        elif prompt.startswith("other sees "):
            self.seen = prompt.removeprefix("other sees ")
        return GenerateResult(text="reply", raw={})


@pytest.mark.parametrize(
    "document, start_at",
    [(STEPS_BEFORE_AND_AFTER, "prime.all.start"), (PASSES_BEFORE_AND_AFTER, "prime.all.iter_1")],
    ids=["group", "loop"],
)
def test_what_a_run_from_a_step_writes_does_not_reach_the_other_branches(
    document: str, start_at: str, tmp_path: Path
) -> None:
    inputs = {"input": {"items": ["other", "start"]}}
    earlier, _ = start(tmp_path, document, inputs, _OtherReadsLate(is_first_run=True))
    assert not earlier.ok

    adapter = _OtherReadsLate(is_first_run=False)
    again, _ = start(tmp_path, document, saved(earlier), adapter, from_path=f"{start_at}.two")
    assert again.ok, again.error
    seen = json.loads(adapter.seen)
    assert "one" in seen
    assert "two" not in seen
    assert "three" in again.state["prime"]["all"][start_at.rpartition(".")[2]]


ONE_NAME_TWICE_IN_A_PASS = """
effects:
  - type: loop
    name: all
    flow: tree
    each: {in: input.items, as: x}
    body:
      - {type: prompt, name: text, template: "{{x}} draft"}
      - {type: prompt, name: check, template: "{{x}} check", on_error: skip}
      - type: if
        if: {mode: cel, expr: "true"}
        then: [{type: prompt, name: text, template: "{{x}} text"}]
      - {type: prompt, name: wait, template: "{{x}} wait"}
      - {type: prompt, name: read, template: "{{x}} sees {{{prime.all.meta.writes}}}"}
"""


class _OtherReadsTheNotesLate:
    """Answers. In the second run, ``other`` goes on when ``start`` has written ``text``
    over what it took back."""

    name = "other-reads-the-notes-late"

    def __init__(self, *, is_first_run: bool) -> None:
        self._is_first_run = is_first_run
        self._has_written = threading.Event()
        self.seen = ""

    def generate(self, *, prompt: str, **_: Any) -> GenerateResult:
        if self._is_first_run:
            if prompt.endswith(("check", "wait")):
                raise RuntimeError("no reply")
            return GenerateResult(text=f"first {prompt}", raw={})
        if prompt == "start wait":
            self._has_written.set()
        elif prompt == "other check":
            assert self._has_written.wait(DEADLINE), "`start` never got to its last steps"
        elif prompt.startswith("other sees "):
            self.seen = prompt.removeprefix("other sees ")
        return GenerateResult(text=f"second {prompt[:12]}", raw={})


def test_what_a_resumed_pass_takes_back_does_not_change_what_the_others_read(
    tmp_path: Path,
) -> None:
    """``check`` runs again, so ``text`` is again what was there before it (``take_back``)."""
    inputs = {"input": {"items": ["other", "start"]}}
    adapter = _OtherReadsTheNotesLate(is_first_run=True)
    earlier, _ = start(tmp_path, ONE_NAME_TWICE_IN_A_PASS, inputs, adapter)
    assert not earlier.ok
    left = saved(earlier)

    adapter = _OtherReadsTheNotesLate(is_first_run=False)
    again, _ = start(tmp_path, ONE_NAME_TWICE_IN_A_PASS, left, adapter, resume=True)
    assert again.ok, again.error
    assert again.state["prime"]["all"]["iter_1"]["text"]["value"] == "second start text"
    of_start = json.loads(adapter.seen)["iter_1.text"]
    assert of_start == left["prime"]["all"]["meta"]["writes"]["iter_1.text"]


class _SlowReader:
    """A runtime plugin that goes through the notes of the group ``all`` when ``a`` has
    ended, and isn't done before the other branch has added one."""

    name = "slow-reader"

    def __init__(self) -> None:
        self.notes: list[str] = []
        self._loop_began, self._reads, self._has_noted = (threading.Event() for _ in range(3))

    def on_run_start(self, **_: Any) -> None: ...

    def on_run_success(self, **_: Any) -> None: ...

    def on_run_failure(self, **_: Any) -> None: ...

    def on_effect_start(self, *, effect_path: str, **_: Any) -> None:
        if effect_path == "prime.all.a":
            assert self._loop_began.wait(DEADLINE), "the other branch never began"
        elif effect_path == "prime.all.first":
            self._loop_began.set()
            assert self._reads.wait(DEADLINE), "the plugin was never told that `a` ended"
        elif effect_path == "prime.all.second":
            self._has_noted.set()

    def on_effect_complete(self, *, state: dict[str, Any], effect_path: str, **_: Any) -> None:
        if effect_path != "prime.all.a":
            return
        read = []
        for place in state["prime"]["all"]["meta"]["unnamed"]:
            self._reads.set()
            assert self._has_noted.wait(DEADLINE), "the other branch never got to its `if`"
            read.append(place)
        self.notes = read


def test_a_runtime_plugin_reads_a_state_that_stays_as_it_is(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    plugin = _SlowReader()
    monkeypatch.setitem(sys.modules, "slow_reader", types.SimpleNamespace(plugin=plugin))
    _run(
        tmp_path,
        """
name: group
effects:
  - type: dynamic
    name: all
    flow: tree
    effects:
      - {type: tool, name: a, provider: cel, params: {expr: "1"}}
      - type: loop
        each: {in: input.items, as: x}
        body:
          - {type: tool, name: first, provider: cel, params: {expr: "1"}}
          - type: if
            if: {mode: cel, expr: "true"}
            then: [{type: tool, name: second, provider: cel, params: {expr: "2"}}]
""",
        inputs={"items": [1]},
        config=CircuitryConfig(runtime={"record_to": [{"module": "slow_reader"}]}),
    )
    assert plugin.notes == ["1"]
