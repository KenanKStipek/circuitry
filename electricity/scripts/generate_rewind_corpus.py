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
import sys
import tempfile
from collections.abc import Iterator
from datetime import datetime, timedelta, timezone
from pathlib import Path
from typing import Any

sys.path.insert(0, str(Path(__file__).resolve().parent))
sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "tests" / "core"))

from _compiler_corpus import write_or_check
from run_from_cases import DOCUMENTS, SHARED_NAMES, saved, start, steps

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


def main() -> int:
    logging.disable(logging.CRITICAL)
    cases = []
    with tempfile.TemporaryDirectory(prefix="electricity-rewind-corpus-") as tmp:
        for name, document in {**DOCUMENTS, **SHARED_NAMES, **MORE}.items():
            cases.append(case(name, document, Path(tmp)))
            cases.append(stopped(name, document, Path(tmp)))
    lines = [f" {json.dumps(case, ensure_ascii=False)}" for case in cases]
    text = f'{{"now": "{NOW}", "cases": [\n' + ",\n".join(lines) + "\n]}\n"
    if tempfile.gettempdir() in text:
        raise ValueError("a path of this machine is in the corpus")
    return write_or_check(OUTPUT, text, check="--check" in sys.argv[1:])


if __name__ == "__main__":
    raise SystemExit(main())
