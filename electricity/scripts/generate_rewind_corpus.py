#!/usr/bin/env python3
"""What ``core.rewind`` makes of the state of an earlier run, for
``electricity-vm``'s ``tests/rewind_corpus.rs`` to compare with its own (#1106).

Each document of ``tests/core/run_from_cases.py``, and the ones below, runs once
with an adapter that answers by the text of the prompt. Then a run starts from
every step, group and pass in its state (``from``), after a value that was set
there (``set``), or before one step and with another one set (``both``), and
``until`` says why a run can't end after a path. A state is told by what is
different in it from the saved one: ``{path: value}``, or None at a path that is
gone.

Must be run with Python 3.11 (`actions/setup-python` 3.11 in CI). Usage:
    python3 generate_rewind_corpus.py [--check]
"""

from __future__ import annotations

import json
import logging
import random
import sys
import tempfile
from collections.abc import Iterator
from dataclasses import replace
from datetime import datetime, timedelta, timezone
from pathlib import Path
from typing import Any

sys.path.insert(0, str(Path(__file__).resolve().parent))
sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "tests" / "core"))

from _compiler_corpus import write_or_check
from random_run_from_documents import INPUT, NO_ANSWER
from random_run_from_documents import document as random_document
from run_from_cases import (
    BAD_WRITES,
    DOCUMENTS,
    FAILED_BEFORE,
    FAILED_PASS,
    LOOP_IN_A_LOOP,
    ONE_FAILS,
    PLANS,
    REFLECTOR_READS_ITS_LAST_PLAN,
    REPAIR,
    SECOND_PLAN,
    SHARED_NAMES,
    Replies,
    saved,
    start,
    steps,
)

from circuitry.adapters.base import GenerateResult
from circuitry.core.compiler import compile_orchestration
from circuitry.core.dynamic import DynamicDefinition
from circuitry.core.rewind import RewindError, Rewound, rewind, until_error
from circuitry.core.saved_state import compact_last_aliases, link_last_refs
from circuitry.core.use import child_loader
from circuitry.core.yaml_load import load_yaml

OUTPUT = (
    Path(__file__).resolve().parent.parent
    / "crates/electricity-vm/tests/golden/rewind.json"
)
NOW = "2026-01-02T03:04:05.000006+00:00"

MORE = {
    "a failure that was passed over": """
effects:
  - type: dynamic
    name: g
    on_error: continue
    effects:
      - {type: prompt, name: b, template: "b"}
      - {type: prompt, name: c, template: "FAIL"}
      - {type: prompt, name: d, template: "d"}
    finally:
      - {type: prompt, name: clean, template: "clean"}
  - {type: prompt, name: e, template: "e"}
""",
    "a run that failed": """
effects:
  - {type: prompt, name: a, template: "a"}
  - type: loop
    name: l
    max_iterations: 3
    each: {in: input.files, as: file}
    body:
      - type: if
        if: {mode: cel, expr: "state.file == 'p'"}
        then: [{type: prompt, name: b, template: "b {{file}}"}]
        else:
          - {type: prompt, name: c, template: "c"}
          - {type: prompt, name: d, template: "FAIL"}
      - {type: prompt, name: e, template: "e"}
  - {type: prompt, name: z, template: "z"}
""",
    "a run that failed before the second of two steps with one name": """
effects:
  - type: if
    if: {mode: cel, expr: "true"}
    then: [{type: prompt, name: s, template: "s"}, {type: prompt, name: x, template: "FAIL"}]
  - {type: prompt, name: y, template: "y"}
  - {type: prompt, name: s, template: "again"}
""",
    "a tree with a failure": """
effects:
  - type: dynamic
    name: t
    flow: tree
    on_error: continue
    effects:
      - {type: prompt, name: x, template: "x"}
      - {type: prompt, name: y, template: "FAIL"}
      - type: if
        if: {mode: model, template: "yes?"}
        then: [{type: prompt, name: z, template: "z"}, {type: prompt, name: zz, template: "zz"}]
  - {type: prompt, name: end, template: "end"}
""",
    "groups that start again": """
effects:
  - type: dynamic
    name: g
    resume: restart
    effects: [{type: prompt, name: b, template: "b"}, {type: prompt, name: c, template: "c"}]
  - type: loop
    flow: tree
    each: {in: input.files, as: file}
    body: [{type: prompt, name: read, template: "read {{file}}"}]
  - {type: prompt, name: unused, template: "u", enabled: false}
  - {type: report, name: told, message: "told"}
  - {type: prompt, name: d, template: "d"}
""",
    "a use without its steps": """
runtime: {state: {record_children: false}}
effects:
  - type: use
    name: child
    inline: |
      interface: {inputs: {}, outputs: {out: prime.one.value}}
      effects: [{type: prompt, name: one, template: "one"}]
  - {type: prompt, name: z, template: "z"}
""",
    "a use that says that its branches had finished": """
runtime: {state: {record_children: true}}
effects:
  - type: use
    name: child
    inline: |
      flow: tree
      max_concurrency: 1
      effects:
        - {type: loop, max_iterations: 2, while: {mode: cel, expr: "true"}, body: [{type: prompt, name: s, template: "s"}]}
        - {type: prompt, name: own, template: "own"}
""",
    "a loop with a name in one without": LOOP_IN_A_LOOP,
    "a reflector that reads its last plan": REFLECTOR_READS_ITS_LAST_PLAN,
    "a planning that fails": """
effects:
  - type: reflector
    name: r
    plan_from_step: propose
    effects:
      - {type: prompt, name: look, template: "look"}
      - {type: prompt, name: propose, template: "FAIL"}
""",
}
#: The random documents, by their seeds. The states of the others are long.
RANDOM = (40, 80, 137)
#: Not in any state.
NOWHERE = ["a", "prime", "prime.", "prime.nope", "prime.nope.x"]


def settle(node: Any, clock: Iterator[int]) -> None:
    """Gives every time in *node* one that is the same in each run of this script."""
    begin = datetime(2026, 1, 1, tzinfo=timezone.utc)
    if isinstance(node, list):
        for value in node:
            settle(value, clock)
    if not isinstance(node, dict):
        return
    node.pop("progress", None)
    for key, value in node.items():
        if key in ("created_at", "completed_at") and value:
            seconds = next(clock)
            node[key] = (begin + timedelta(seconds=seconds, microseconds=seconds * 1237)).isoformat()
        else:
            settle(value, clock)


def seconds() -> Iterator[int]:
    n = 0
    while True:
        yield n
        n += 1


def nodes(node: dict[str, Any], path: str) -> Iterator[str]:
    """The path of everything in *node* that isn't a value or about one."""
    for key, value in node.items():
        if key in ("value", "meta", "collected") or not isinstance(value, dict):
            continue
        yield f"{path}.{key}"
        if key != "last":
            yield from nodes(value, f"{path}.{key}")


def differences(old: Any, new: Any, path: str) -> Iterator[tuple[str, Any]]:
    if not (isinstance(old, dict) and isinstance(new, dict)):
        if old != new or type(old) is not type(new):
            yield path, new
        return
    for key in old.keys() | new.keys():
        if key not in new:
            yield f"{path}.{key}", None
        elif key not in old:
            yield f"{path}.{key}", new[key]
        else:
            yield from differences(old[key], new[key], f"{path}.{key}")


class Case:
    def __init__(self, document: str, state: dict[str, Any]) -> None:
        self.saved = state
        self.state = json.loads(json.dumps(state))
        link_last_refs(self.state)
        self.root: DynamicDefinition = compile_orchestration(orch=load_yaml(document))
        self.load = child_loader({}, self.state)

    def rewound(self, **how: Any) -> Rewound | str:
        try:
            return rewind(self.root, self.state, load_child=self.load, now=NOW, **how)
        except RewindError as e:
            return str(e)

    def told(self, result: Rewound | str) -> Any:
        if isinstance(result, str):
            return result
        prime = compact_last_aliases(result.state)["prime"]
        return {
            "state": dict(sorted(differences(self.saved["prime"], prime, "prime"))),
            "cursor": result.cursor,
            "reused": result.reused,
            "steps": result.steps,
            "notes": result.notes,
        }

    def until(self, paths: list[str], start: Rewound | None, **how: Any) -> dict[str, str]:
        state = self.state if start is None else start.state
        cursor = [] if start is None else start.cursor
        found = {
            path: until_error(
                self.root, path, cursor=cursor, state=state, load_child=self.load, **how
            )
            for path in paths
        }
        return {path: problem for path, problem in found.items() if problem is not None}


def case(name: str, document: str, folder: Path) -> dict[str, Any]:
    result, _ = start(folder, document)
    if "prime" not in result.state:
        raise ValueError(f"{name}: {result.error}")
    state = {"prime": saved(result)["prime"], "input": saved(result)["input"]}
    settle(state["prime"], seconds())
    this = Case(document, state)
    leaves = list(steps(state["prime"]))
    paths = [*nodes(this.state["prime"], "prime"), *NOWHERE]
    paths += [f"{path}.more" for path in leaves[:1]] + ["prime.unused", "prime.child.one"]

    told: dict[str, Any] = {"from": {}, "set": {}, "both": {}, "until": {}}
    told["until"][""] = this.until(paths, None)
    told["until"]["resume"] = this.until(paths, None, resume=True)
    for path in paths:
        begun = this.rewound(from_path=path)
        told["from"][path] = this.told(begun)
        if isinstance(begun, Rewound) and path in leaves:
            told["until"][path] = this.until(paths, begun, from_path=path)
        begun = this.rewound(set_values=[(path, "mine")])
        told["set"][path] = this.told(begun)
        if isinstance(begun, Rewound) and path in leaves[:3]:
            told["until"][f"set {path}"] = this.until(paths, begun, from_path=path)
    for first in leaves[:1]:
        for path in leaves:
            both = this.rewound(from_path=path, set_values=[(first, {"mine": 1})])
            told["both"][path] = this.told(both)
    return {"name": name, "document": document, "saved": state, **told}


def stopped(name: str, document: str, folder: Path) -> dict[str, Any]:
    """The same for the state of a run that ended after its middle step, which has
    groups in it that didn't finish."""
    whole = steps(saved(start(folder, document)[0])["prime"])
    middle = [path for path in whole if not path.endswith(".clean")]
    path = middle[len(middle) // 2]
    result, _ = start(folder, document, until_path=path)
    state = {"prime": saved(result)["prime"], "input": saved(result)["input"]}
    settle(state["prime"], seconds())
    this = Case(document, state)
    paths = list(nodes(this.state["prime"], "prime"))
    return {
        "name": f"{name}, up to {path}",
        "document": document,
        "saved": state,
        "from": {path: this.told(this.rewound(from_path=path)) for path in paths},
        "set": {},
        "both": {},
        "until": {"resume": this.until(paths, None, resume=True)},
    }


def told_from(name: str, document: str, state: Any, **how: Any) -> dict[str, Any]:
    """Only where a run starts from each of its steps."""
    state = {"prime": state["prime"], "input": state["input"]}
    settle(state["prime"], seconds())
    this = Case(document, state)
    paths = list(steps(this.state["prime"]))
    return {
        "name": name,
        "document": document,
        "saved": state,
        "from": {path: this.told(this.rewound(from_path=path)) for path in paths},
        "set": {},
        "both": {},
        "until": {},
    }


def resumed_reflector(folder: Path) -> dict[str, Any]:
    """A reflector that failed at its end, and planned anew after ``--resume``. Its first
    planning began on what the failed run left."""
    document = REFLECTOR_READS_ITS_LAST_PLAN.replace("max_iterations: 2", "max_iterations: 1")
    failed, _ = start(folder, document, adapter=FailsAtP2())
    result, _ = start(folder, document, saved(failed), resume=True)
    if failed.ok or not result.ok:
        raise ValueError(f"resumed reflector: {failed.error}, {result.error}")
    return told_from("a reflector that was resumed", document, saved(result))


def second_plans(folder: Path) -> Iterator[dict[str, Any]]:
    """States in which a plan that never ran is on record, one with a plan that has been made
    longer than it may be, and those with a plan whose steps are under ``steps``."""
    for what in PLANS:
        document = SECOND_PLAN.replace("WHAT", what)
        result, _ = start(folder, document)
        yield told_from(f"a second plan {what}", document, saved(result))
    state = saved(start(folder, REFLECTOR_READS_ITS_LAST_PLAN)[0])
    effects = state["prime"]["plan"]["meta"]["iterations"][1]["parsed"]["effects"]
    effects += [{"type": "prompt", "name": f"q{n}", "template": "q"} for n in range(7)]
    yield told_from("a plan that is too long", REFLECTOR_READS_ITS_LAST_PLAN, state)
    for name, effects in {"empty": {"effects": []}, "missing": {}}.items():
        state = saved(start(folder, REFLECTOR_READS_ITS_LAST_PLAN)[0])
        plan = state["prime"]["plan"]["meta"]["iterations"][1]["parsed"]
        state["prime"]["plan"]["meta"]["iterations"][1]["parsed"] = {**effects, "steps": plan["effects"]}
        yield told_from(f"a plan with steps, effects {name}", REFLECTOR_READS_ITS_LAST_PLAN, state)


def failed_passes(folder: Path) -> Iterator[dict[str, Any]]:
    """A run that ended in the first pass of a loop whose second one has failed."""
    for on_error in ("continue", "break"):
        document = FAILED_PASS.replace("on_error: continue", f"on_error: {on_error}")
        result, _ = start(
            folder, document, {"input": {"files": ONE_FAILS}}, until_path="prime.l.iter_0.mail"
        )
        yield told_from(f"a failed pass, on_error: {on_error}", document, saved(result))


def failed_before(folder: Path) -> Iterator[dict[str, Any]]:
    """States of a run that went on after a step in it had failed. (#1162)"""
    for place, (document, _, _) in FAILED_BEFORE.items():
        state: Any = {"input": INPUT}
        for answer in ("no number", "1"):
            how = {"resume": True} if "prime" in state else {}
            result, _ = start(folder, document, state, adapter=AnswersStop(answer), **how)
            state = saved(result)
        if not result.ok:
            raise ValueError(f"{place}: {result.error}")
        yield told_from(f"a step that had failed, in {place}", document, state)


def about_writes(folder: Path) -> Iterator[dict[str, Any]]:
    """States whose ``meta.writes`` isn't there, or can't be right, and those of
    random documents (``RANDOM``), whose steps write over each other."""
    broken, _ = start(folder, REPAIR, {"input": {"files": ["p", "FAIL", "r"]}})
    for writes in [None, *BAD_WRITES]:
        state = saved(broken)
        state["prime"]["meta"]["writes"] = writes
        if writes is None:
            del state["prime"]["meta"]["writes"]
        yield told_from(f"writes: {json.dumps(writes)}", REPAIR, state)
    for seed in RANDOM:
        text = random_document(random.Random(seed))
        result, _ = start(folder, text, {"input": INPUT}, adapter=Short())
        yield told_from(f"random document {seed}", text, saved(result))


class AnswersStop(Replies):
    def __init__(self, answer: str) -> None:
        super().__init__()
        self._answer = answer

    def generate(self, *, prompt: str, **how: Any) -> GenerateResult:
        result = super().generate(prompt=prompt, **how)
        return replace(result, text=self._answer) if prompt == "stop" else result


class FailsAtP2(Replies):
    def generate(self, *, prompt: str, **how: Any) -> GenerateResult:
        if prompt == "p2":
            raise RuntimeError("no reply")
        return super().generate(prompt=prompt, **how)


class Short(Replies):
    """An answer that has the ones before in it grows with each."""

    def generate(self, *, prompt: str, **how: Any) -> GenerateResult:
        result = super().generate(prompt=prompt, **how)
        if NO_ANSWER in prompt:
            raise RuntimeError("no reply")
        return replace(result, text=f"{prompt.split()[0]}, {len(self.asked)}")


def main() -> int:
    logging.disable(logging.CRITICAL)
    cases = []
    with tempfile.TemporaryDirectory(prefix="electricity-rewind-corpus-") as tmp:
        for name, document in {**DOCUMENTS, **SHARED_NAMES, **MORE}.items():
            cases.append(case(name, document, Path(tmp)))
            cases.append(stopped(name, document, Path(tmp)))
        cases.append(resumed_reflector(Path(tmp)))
        cases += second_plans(Path(tmp))
        cases += failed_passes(Path(tmp))
        cases += about_writes(Path(tmp))
        cases += failed_before(Path(tmp))
    lines = [f" {json.dumps(case, ensure_ascii=False)}" for case in cases]
    text = f'{{"now": "{NOW}", "cases": [\n' + ",\n".join(lines) + "\n]}\n"
    if tempfile.gettempdir() in text:
        raise ValueError("a path of this machine is in the corpus")
    return write_or_check(OUTPUT, text, check="--check" in sys.argv[1:])


if __name__ == "__main__":
    raise SystemExit(main())
