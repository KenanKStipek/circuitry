"""Made-up documents for the proof of ``rules:`` (#1318), and a run of one of them as a
way through the model.

Each step is a program that fails or answers by the seed, so a document can be run in
both engines. What the model has to offer at every moment is what the run did there:
if it doesn't, the model is wrong, whatever the rules say.

``python -m tests.rules.made_up <first seed> <how many> [<program> [stopped]]`` runs more of them.
"""

from __future__ import annotations

import json
import os
import random
import re
import signal
import subprocess
import sys
import tempfile
import time
from collections.abc import Iterable
from pathlib import Path
from typing import Any, NamedTuple

from circuitry.adapters.base import GenerateResult
from circuitry.core.compiler import compile_orchestration
from circuitry.core.rules_outline import _outline
from circuitry.rules.graph import Graph
from circuitry.rules.moves import Event, Moves
from circuitry.rules.proof import BROKEN, HOLDS, prove
from circuitry.rules.rule import BEGINS, FAILED, WELL, Rule

#: `sh step.sh <step> <how often it fails, of ten> [<what it can say>...]`: what it says,
#: and whether it fails, depends on the seed and on how often it has run. With a folder `plan`, that
#: says it, and how many lines the log has to have before the step may end.
STEP = """\
set -f
echo "B $1" >> "$LOG"
n=$(grep -cx "B $1" "$LOG")
if test -d plan; then
  set -- "$1" $(sed -n "${n}p" "plan/$1" 2>/dev/null)
  for _ in $(seq 40); do test "$(wc -l < "$LOG")" -ge "${3:-0}" && break; sleep 0.05; done
  echo "E $1" >> "$LOG"
  test "${2:-c}" != - && printf %s "${2:-c}"
  exit
fi
h=$(printf '%s' "$SEED $1 $n" | cksum | cut -d ' ' -f 1)
test $((h % 10)) -ge "$2" || { echo "F $1" >> "$LOG"; exit 1; }
test $# -gt 2 || set -- "$1" "$2" a b c
shift $((2 + h / 10 % ($# - 2)))
printf %s "$1"
"""

#: What a step can say that prints JSON.
VALUES: list[Any] = [
    None, True, False, 0, 1, 1.0, 0.5, -3, 2**60, 2**70, "", "a", "b", "true", "1", [], ["a"], {},
    {"k": None}, {"k": "a"}, {"k": "b"}, {"k": 1}, {"k": False}, {"k": {}}, {"k": {"m": "a"}},
    {"k": {"m": None}}, {"k": ["a"]}, {"j": "a"}, {"k": "a", "j": None}, [1, 2], [0, 1, 2],
]  # fmt: skip
LITERALS = [*["'a'", "'b'", "null", "true", "false"] * 2, "1", "0", "0.5", "''", "'true'", '"a"']
FIELDS = ["", "", "", ".k", ".k", ".k.m", "['k']", ".j"]


class Seen(NamedTuple):
    """What a run has done: a step has begun, or ended."""

    what: str
    path: str
    value: Any = None
    has_value: bool = False


class TooManyStates(Exception):
    """There are more places in the model where the run can be than a test looks at."""


#: Questions about a value that any JSON value answers somehow.
FORMS = [
    "{} > 0", "{} <= 1", "{} < 1.5", "size({}) > 1", "size({}) == 0", "has({}.k)", "{} in ['a', 'b', 1]",
    "{}", "{}.startsWith('a')", "{}.k.startsWith('a')", "{}.matches('^[ab]$')",
]  # fmt: skip
#: Questions about a list that loops go through.
OF_LISTS = [
    "size({}) > 0", "size({}) > 0", "size({}) > 1", "size({}) == 2", "size({}) <= 2", "{} != []",
    "{} != []", "{} == []", "{} == [1, 2]", "{} != [0]",
]  # fmt: skip
#: Questions about the inputs of the run, and about what a loop goes through.
OUTSIDE = [
    "state.input.mode == 'a'", "state.input.mode == 'a'", "state.input.mode != 'b'", "size(state.input.mode) > 0",
    "state.input.mode.startsWith('a')", "state.input.count > 1", "state.input.count > 1", "state.input.count <= 1",
    "state.input.count == 1", "state.input.flag", "state.input.flag == true", "state.input.box.k == 'a'",
    *["state.item > 1", "state.item > 1", "state.item == 0", "state.item < 2"] * 2,
]  # fmt: skip
#: Questions about how a step went.
OF_META = ["{}.error == null", "{}.error != null", "has({}.error)", "{}.exit_code == 0", "{}.exit_code != 0"]


class Case:
    def __init__(self, seed: int, *, with_models: bool = True) -> None:
        self.seed = seed
        self.random = random.Random(seed)
        self.with_models = with_models
        self.names = 0
        self.steps = 0
        self.questions = 0
        #: The path of each prompt, by the number of its question.
        self.asked: dict[str, str] = {}
        #: The paths of the prompts, one for each time that a model is called.
        self.calls: list[str] = []
        #: How often a prompt is tried, by the settings of the run.
        self.tries: int | None = None
        self.loops = 0
        #: What the questions are answered with, by the path of the step.
        self.answers: dict[str, Any] = {}
        self.files: dict[str, str] = {}
        #: The inputs of the run: a list for each loop, and documents that are only known then.
        self.inputs: dict[str, Any] = {}
        #: What the models say, by the number of the question, if that isn't left to the seed.
        self.plan: dict[str, list[str]] | None = None
        #: The steps whose document is only known during the run.
        self.unknown: set[str] = set()
        #: The names of the steps that give any JSON value.
        self.any_value: set[str] = set()
        #: The paths of all steps, in the order in which they stand there.
        self.paths: list[str] = []
        #: The lists that the document asks for that is being made, if it isn't the first one.
        self.lists: list[str] | None = None
        #: How many loops over a list are around what is made now.
        self.in_each = 0
        for name, values in {
            "mode": ["a", "b", "", "ab"], "count": [0, 1, 2, 1.5], "flag": [True, False],
            "box": [{}, {"k": "a"}, {"k": 1}],
        }.items():  # fmt: skip
            if self._one(0.8):
                self.inputs[name] = self.random.choice(values)
        effects = self._list(self.random.randint(2, 4), 0, (), [])
        kinds = {"mode": "string", "count": "number", "flag": "boolean", "box": "object"}
        declared = {name: {"type": kind} for name, kind in kinds.items()}
        self.document: dict[str, Any] = {"interface": {"inputs": declared}, "effects": effects}
        if self.random.random() < 0.4:
            own = [each["name"] for each in effects if "name" in each]
            self.document["finally"] = self._list(
                self.random.randint(1, 2), 1, (), [own], _all_of(effects)
            )
        for name, value in self.inputs.items():
            kind = kinds.get(name, "array" if isinstance(value, list) else "string")
            self.document["interface"]["inputs"][name] = {"type": kind}

    def _one(self, chance: float) -> bool:
        return self.random.random() < chance

    def _list(
        self, count: int, depth: int, path: tuple[str, ...], seen: list[list[str]], body: Any = ()
    ) -> list[Any]:
        """*seen*: paths, as an expression reads them there, of steps that came before."""
        found: list[Any] = []
        here: list[str] = []
        for _ in range(count):
            found.append(self._effect(depth, path, [*seen, here], taken={e.get("name") for e in [*body, *found]}))
            if "name" in found[-1]:
                here.append(found[-1]["name"])
        return found

    def _name(self, taken: set[Any]) -> str:
        self.names += 1
        if self._one(0.35) and (free := [n for n in ("p", "q") if n not in taken]):
            return self.random.choice(free)
        return f"n{self.names}"

    def _condition(
        self, seen: list[list[str]], own: Iterable[str] = (), *, with_models: bool = True
    ) -> dict[str, Any]:
        pick = self.random
        if with_models and self.with_models and self._one(0.2):
            self.questions += 1
            return {"mode": "model", "template": f"Yes? {self.questions}"}
        paths = [*(name for names in seen for name in names), *own, "nothing"]
        parts = []
        for _ in range(pick.choice([1, 1, 2])):
            if (lists := self._lists()) and self._one(0.3):
                part = pick.choice(OF_LISTS).format(f"state.input.{pick.choice(lists)}")
                parts.append(f"!({part})" if self._one(0.2) else part)
                continue
            if self._one(0.3):
                part = pick.choice(OUTSIDE if self.in_each else OUTSIDE[:-8])
                parts.append(f"!({part})" if self._one(0.2) else part)
                continue
            path = pick.choice(paths[-5:])
            part = self._comparison(f"state.prime.{path}.value", path.rpartition(".")[2])
            if self._one(0.1):
                part = f"has(state.prime.{path}.value)"
            elif self._one(0.15):
                part = pick.choice(OF_META).format(f"state.prime.{path}.meta")
            parts.append(f"!({part})" if self._one(0.2) else part)
        return {
            "mode": "cel", "expr": pick.choice([" && ", " || "]).join(parts),
            **({"strict": True} if self._one(0.2) else {}),
        }  # fmt: skip

    def _lists(self) -> list[str]:
        """The lists so far that the document that is being made has for its loops."""
        if self.lists is not None:
            return self.lists
        return [name for name in self.inputs if name.startswith("items")]

    def _items(self) -> list[int]:
        return [self.random.randint(0, 3) for _ in range(self.random.randint(0, 3))]

    def _comparison(self, value: str, name: str = "") -> str:
        """Of the value of step *name*, or of one that gives any JSON value."""
        pick = self.random
        sign = pick.choice(["==", "!="])
        if name and name not in self.any_value and self._one(0.9):
            return f"{value} {sign} '{pick.choice('ab')}'"
        if self._one(0.3):
            return pick.choice(FORMS).format(value)
        sides = [f"{value}{pick.choice(FIELDS)}", sign, pick.choice(LITERALS)]
        return " ".join(sides if self._one(0.9) else sides[::-1])

    def _of_value(self) -> str:
        """An ``expect`` or a ``when`` about any JSON value."""
        found = self._comparison("value")
        while self._one(0.35):
            sign = self.random.choice(["&&", "||"])
            found = f"({found}) {sign} {self._comparison('value')}"
        return f"!({found})" if self._one(0.15) else found

    def _effect(self, depth: int, path: tuple[str, ...], seen: list[list[str]], taken: set[Any]) -> Any:
        pick = self.random
        kinds = ["step"] * (3 + 2 * depth)
        if depth < 3 and self.steps < 9:
            kinds += ["group", "group", "if", "if", "loop", "loop", "use"]
        kind = pick.choice(kinds)
        name = self._name(taken)
        self.paths.append(".".join((*path, name)))
        if kind == "step":
            return self._step(name, path, seen)
        on_error = {"on_error": pick.choice(["skip", "continue"])} if self._one(0.4) else {}
        count = pick.randint(1, 3 if depth == 0 else 2)
        if kind == "group":
            full = ".".join((*path, name))
            node = {"type": "dynamic", "name": name, **on_error}
            if self._one(0.5):
                node["flow"] = "tree"
                if self._one(0.4):
                    node["stop_on_error"] = True
                if self._one(0.4):
                    node["max_concurrency"] = pick.randint(1, 2)
            node["effects"] = self._list(count, depth + 1, (*path, name), seen)
            if self._one(0.4):
                own = [f"{full}.{each['name']}" for each in node["effects"] if "name" in each]
                node["finally"] = self._list(
                    1, depth + 1, (*path, name), [*seen, own], _all_of(node["effects"])
                )
            if self._one(0.1):
                node["enabled"] = False
            return node
        if kind == "use":
            file = f"child{self.names}.yml"
            around, self.lists = self.lists, []
            loops, self.in_each = self.in_each, 0
            inside = self._list(count, depth + 1, (*path, name), [])
            child: dict[str, Any] = {"effects": inside}
            if self._one(0.4):
                child["finally"] = self._list(1, depth + 1, (*path, name), [], _all_of(inside))
            node = {"type": "use", "name": name, **on_error}
            if self.lists:
                child["interface"] = {"inputs": {each: {"type": "array"} for each in self.lists}}
                from_here = [name for name in self.inputs if name.startswith("items")]
                node["inputs"] = {
                    each: {"from": f"input.{pick.choice(from_here)}"}
                    if around is None and from_here and self._one(0.4) else self._items()
                    for each in self.lists
                }  # fmt: skip
            if self._one(0.5):
                mode = pick.choice(["a", "b", "{{input.mode}}", {"from": "input.mode"}])
                node["inputs"] = {**node.get("inputs", {}), "mode": mode}
            if self._one(0.3):
                count = pick.choice([1, 2, {"from": "input.count"}])
                node["inputs"] = {**node.get("inputs", {}), "count": count}
            self.lists, self.in_each = around, loops
            if depth == 0 and name.startswith("n") and self._one(0.25):
                # Nobody knows its steps before the run.
                self.inputs[f"text_{name}"] = json.dumps(child)
                node["inline"] = f"{{{{{{input.text_{name}}}}}}}"
                self.unknown.add(name)
            elif self._one(0.4) and "{{" not in json.dumps(child):
                node["inline"] = json.dumps(child)
            else:
                self.files[file] = json.dumps(child)
                node["path"] = file
            if self._one(0.4):
                node["retries"] = {"max_attempts": 2, "backoff_ms": 0}
            return node
        has_name = self._one(0.5)
        named = {"name": name} if has_name else {}
        inner = (*path, name) if has_name else path
        if kind == "if":
            return {
                "type": "if", **named, **on_error, "if": self._condition(seen),
                "then": self._list(count, depth + 1, inner, seen),
                **({"else": self._list(1, depth + 1, inner, seen)} if self._one(0.6) else {}),
            }  # fmt: skip
        is_while = self._one(0.5)
        given = [f"prime.{name}.value" for names in seen for name in names
                 if name.rpartition(".")[2] in self.any_value]
        self.in_each += not is_while
        body = self._list(count, depth + 1, inner, seen)
        self.in_each -= not is_while
        node = {"type": "loop", **named, "body": body}
        if self._one(0.5):
            node["on_error"] = pick.choice(["break", "continue"])
        if is_while:
            own = [each["name"] for each in body if "name" in each]
            node["while"] = self._condition(seen, [*own, *own, *own])
            node["max_iterations"] = pick.randint(1, 3)
            if self._one(0.3):
                node["flow"] = "tree"  # Its passes run one after the other all the same.
            if self._one(0.3):
                node["min_iterations"] = 1
        else:
            there = [*(f"input.{name}" for name in self._lists()), *given]
            if there and self._one(0.5):
                items = pick.choice(there)
            else:
                self.loops += 1
                items = f"input.items{self.loops}"
                if self.lists is None:
                    self.inputs[f"items{self.loops}"] = self._items()
                else:
                    self.lists.append(f"items{self.loops}")
            node["each"] = {"in": items, "as": "item"}
            node["max_iterations"] = pick.randint(2, 3)
            if self._one(0.5):
                node["flow"] = "tree"
                if self._one(0.3):
                    node["max_concurrency"] = pick.randint(1, 2)
            if self._one(0.3):
                node["each"]["truncate"] = True
        return node

    def _works_out(self, name: str, seen: list[list[str]]) -> dict[str, Any]:
        """A step that only works with what is there: the tool ``cel``."""
        pick = self.random
        self.any_value.add(name)
        condition = self._condition(seen, with_models=False)
        params = {key: condition[key] for key in ("expr", "strict") if key in condition}
        if (before := [name for names in seen for name in names]) and self._one(0.25):
            params["expr"] = f"state.prime.{pick.choice(before[-5:])}.value"
        node: dict[str, Any] = {"type": "tool", "name": name, "provider": "cel", "params": params}
        if self._one(0.3):
            node["on_error"] = pick.choice(["skip", "continue"])
        if self._one(0.3):
            node["expect"] = pick.choice(["value", "value == true", "value == false", "value != null"])
        return node

    def _of_others(self, seen: list[list[str]], expect: str) -> str:
        """*expect*, or one that reads the state, with it or without."""
        if self._one(0.5):
            return expect
        pick = self.random
        paths = [name for names in seen for name in names][-5:]
        if not paths or self._one(0.3):
            found = pick.choice(OUTSIDE if self.in_each else OUTSIDE[:-8])
        else:
            path = pick.choice(paths)
            found = self._comparison(f"state.prime.{path}.value", path.rpartition(".")[2])
        if self._one(0.5):
            found = f"({found}) {pick.choice(['&&', '||'])} ({expect})"
        return f"!({found})" if self._one(0.2) else found

    def _step(self, name: str, path: tuple[str, ...], seen: list[list[str]]) -> Any:
        pick = self.random
        self.steps += 1
        full = ".".join((*path, name))
        before = [path for names in seen for path in names][-5:]
        if self._one(0.13):
            # It says something itself, or passes on what another step has said.
            template = f"{{{{prime.{pick.choice(before)}.value}}}}" if before and self._one(0.5) else pick.choice("ab")
            node = {"type": "yield", "name": name, "template": template}
            if self._one(0.3):
                node["on_error"] = pick.choice(["skip", "continue"])
            return node
        if self._one(0.15):
            options = pick.choice([["a", "b"], ["a", "b", "c"], ["a"]])
            self.answers[f"prime.{full}"] = [pick.choice(options) for _ in range(60)]
            node = {"type": "tool", "name": name, "provider": "ask"}
            node["params"] = {"question": "Which?", "options": options}
            if self._one(0.3):
                node["params"]["default"] = options[0]
            if self._one(0.3):
                node["on_error"] = pick.choice(["skip", "continue"])
            return node
        if self.with_models and self._one(0.15):
            self.questions += 1
            node = {"type": "prompt", "name": name, "prompt_type": "boolean"}
            node["template"] = f"Yes? {self.questions}"
            self.asked[str(self.questions)] = full
            if self._one(0.3):
                node["on_error"] = pick.choice(["skip", "continue"])
            return node
        if self._one(0.12):
            return self._works_out(name, seen)
        node: dict[str, Any] = {"type": "tool", "name": name}
        node.update(
            provider="shell",
            params={
                "command": "sh", "args": ["step.sh", full, str(pick.choice([0, 1, 2, 4, 9]))],
                "allowed_commands": ["sh"],
            },
        )
        if self._one(0.3):
            node["retries"] = {"max_attempts": pick.randint(2, 3), "backoff_ms": 0}
        if self._one(0.3):
            node["on_error"] = pick.choice(["skip", "continue"])
        if self._one(0.25):
            node["expect"] = f"value {pick.choice(['==', '!='])} '{pick.choice('ab')}'"
        if self._one(0.4):
            self.any_value.add(name)
            can = [json.dumps(value, separators=(",", ":")) for value in pick.sample(VALUES, 4)]
            node["params"]["args"] += can
            node["params"]["parse"] = "json"
            if "expect" in node:
                node["expect"] = self._of_value()
        if self._one(0.1):
            node["params"]["allow_nonzero"] = True
        if "expect" in node:
            node["expect"] = self._of_others(seen, node["expect"])
        if self._one(0.07):
            node["enabled"] = False
        return node

    def rules(self) -> list[dict[str, Any]]:
        """Rules about the steps that the document has most of."""
        pick, names = self.random, ["p", "q", *(f"n{n}" for n in range(1, self.names + 1))]
        text = json.dumps([self.document, self.files]).replace("\\", "")
        names = [name for name in names if f'"name": "{name}"' in text]
        # A path that has a dot stands for one step; but not one that nobody can know.
        names += [
            path for path in self.paths
            if "." in path and not {*path.split(".")[:-1]} & self.unknown
            and '"name": "' + path.rpartition(".")[2] + '"' in text
        ][:len(names) // 2]  # fmt: skip
        made = []
        for _ in range(4):
            step, other = pick.choice(names), pick.choice(names)
            made.append(
                {"step": step}
                | pick.choice(
                    [
                        {"only_after": other},
                        {"only_after": other, "when": self._of_value()}
                        if other.rpartition(".")[2] in self.any_value
                        else {"only_after": other, "when": f"value {pick.choice(['==', '!='])} 'a'"},
                        {"at_most": pick.randint(1, 3)},
                        {"always": True},
                        {"always_after": other},
                    ]
                )
            )
        return made

    def write(self, folder: Path) -> Path:
        (folder / "step.sh").write_text(STEP)
        for name, text in self.files.items():
            (folder / name).write_text(text)
        (folder / "doc.yml").write_text(json.dumps(self.document))
        (folder / "log").write_text("")
        return folder / "doc.yml"


def _all_of(effects: list[Any]) -> list[Any]:
    """*effects* with those of containers without a name, whose names count with theirs."""
    found = []
    for effect in effects:
        found.append(effect)
        if "name" not in effect:
            for key in ("then", "else", "body"):
                found += _all_of(effect.get(key, []))
    return found


class _Model:
    """Says yes or no, or nothing that can be read, by the seed, or what *plan* has for
    the number of the question."""

    name = "ollama"

    def __init__(self, case: Case) -> None:
        self.random = random.Random(case.seed)
        self.plan, self.case = case.plan, case

    def generate(self, *args: Any, **kwargs: Any) -> GenerateResult:
        text = self.random.choice(["yes", "no", "yes", "no", "perhaps"])
        asked = re.search(r"Yes\? (\d+)", str((args, kwargs)))
        if asked is not None and asked[1] in self.case.asked:
            self.case.calls.append(self.case.asked[asked[1]])
        if self.plan is not None:
            assert asked is not None
            left = self.plan.get(asked[1])
            text = left.pop(0) if left else "no"
            if text == "fails":
                raise RuntimeError("no answer")
        return GenerateResult(text=text, raw={}, tokens_sent=1, tokens_received=1)


def plain(path: str) -> str:
    return ".".join(
        name for name in path.split(".")[1:] if re.fullmatch(r"iter_\d+", name) is None
    )


def run_in_cof(case: Case, document: Path) -> tuple[list[Seen], bool]:
    from circuitry.cli.config import CircuitryConfig
    from circuitry.cli.runtime_shim import RunRequest, run

    seen: list[Seen] = []

    def ended(path: str, node: dict[str, Any]) -> None:
        is_ok = not (node.get("meta") or {}).get("error")
        seen.append(Seen(WELL if is_ok else FAILED, plain(path), node.get("value"), True))

    result = run(
        RunRequest(
            orchestration_path=document, state_path=None, out_path=None, dry_run=False,
            validate_only=False, initial_state={"input": case.inputs}, answers=case.answers,
            effect_start_observer=lambda path, _node: seen.append(Seen(BEGINS, plain(path))),
            effect_observer=ended, adapter=_Model(case),
            skip_preflight=True, config=CircuitryConfig(runtime=settings_of(case)) if settings_of(case) else None,
        )
    )
    assert result.began, f"it didn't begin: {result.error}"
    return [each for each in seen if each.path], result.ok


def run_in_program(
    program: str, case: Case, document: Path, stop_at: int | None = None
) -> tuple[list[Seen], bool]:
    """The same in a process of its own, of either engine. With *stop_at*, it gets a SIGINT
    once its steps have written so many lines, or a few milliseconds later."""
    folder = document.parent
    events = folder / "events.jsonl"
    (folder / "answers.json").write_text(json.dumps(case.answers))
    given = [f"{name}={value if isinstance(value, str) else json.dumps(value)}"
             for name, value in case.inputs.items()]
    (folder / "home").mkdir()
    running = subprocess.Popen(
        [program, "run", str(document), "--events", str(events), "--answers", "answers.json",
         *(part for each in given for part in ("-e", each))],
        cwd=folder, env={**os.environ, "HOME": str(folder / "home")}, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
        stderr=subprocess.PIPE, text=True,
    )  # fmt: skip
    if stop_at is not None:
        log = folder / "log"
        until = time.monotonic() + 60
        while running.poll() is None and time.monotonic() < until:
            if len(log.read_text().splitlines()) >= stop_at and events.exists():
                time.sleep(case.random.random() * 0.02)
                running.send_signal(signal.SIGINT)
                break
            time.sleep(0.001)
    _, errors = running.communicate(timeout=120)
    assert events.exists(), f"it didn't begin: {errors}"
    seen = []
    for line in events.read_text().splitlines():
        event = json.loads(line)
        if event["ev"] == "start":
            seen.append(Seen(BEGINS, plain(event["path"])))
        elif event["ev"] == "end":
            seen.append(Seen(WELL if event["ok"] else FAILED, plain(event["path"])))
    return [each for each in seen if each.path], running.returncode == 0


def settings_of(case: Case) -> dict[str, Any]:
    return {} if case.tries is None else {"default_prompt_retries": case.tries}


def outline_of(
    document: Path, rules: list[dict[str, Any]], settings: dict[str, Any] | None = None
) -> Any:
    orch = json.loads(document.read_text())
    root = compile_orchestration(
        orch=orch, document_dir=document.parent, confinement_root=document.parent, trusted=True
    )
    return _outline(
        root, rules, root_path=document, interface=orch["interface"], runtime=settings
    )


def _is_hidden(event: Event) -> bool:
    return not event.step.path or event.again or (event.what == BEGINS and event.attempt > 1)


def why_not_offered(case: Case, document: Path, seen: list[Seen], is_ok: bool, with_stop: bool = False) -> str | None:
    """Where the model doesn't offer what the run did, or None if it always does."""
    root, _, builder = outline_of(document, [], settings_of(case))
    cells = {cell.number: cell for cell in builder.cells.values()}
    moves = Moves(Graph(root, None, passes=8, follow_all=True, with_stops=with_stop, with_open=True))

    # A step that a stop has cut off has no end in the events.
    begun = [each.path for each in seen if each.what == BEGINS]
    for each in seen:
        if each.what != BEGINS and each.path in begun:
            begun.remove(each.path)
    cut_off = set(begun)

    def closed(states: set[Any]) -> set[Any]:
        """With all that can come of them without anything to be seen."""
        found, todo = set(states), list(states)
        while todo:
            state, events = todo.pop()
            if events and events[0].what == FAILED and events[0].step.path in cut_off:
                todo.append((state, events[1:]))
                found.add((state, events[1:]))
            if events and not _is_hidden(events[0]):
                continue
            after = [(state, events[1:])] if events else [(m.to, m.events) for m in moves.after(state)]
            for each in after:
                if each not in found:
                    found.add(each)
                    todo.append(each)
            if len(found) > 200_000:
                raise TooManyStates
        return found

    def fits(event: Event, each: Seen) -> bool:
        if (event.what, event.step.path) != (each.what, each.path):
            return False
        cell = cells.get(getattr(event.step, "cell", None))
        if each.what != WELL or not each.has_value or cell is None or event.value < 0:
            return True
        return cell.answers(each.value) == cell.answers(cell.values[event.value])

    states = closed({(moves.start, ())})
    opens = tuple(f"{path}." for path in case.unknown)
    for n, each in enumerate(seen):
        if each.path.startswith(opens):
            continue
        offered = {events[0] for _, events in states if events and not _is_hidden(events[0])}
        states = closed(
            {(at, events[1:]) for at, events in states
             if events and not _is_hidden(events[0]) and fits(events[0], each)}
        )  # fmt: skip
        if not states:
            could = sorted({(event.what, event.step.path) for event in offered})
            return f"event {n}, {each[:2]}, isn't among {could} after {[e[:2] for e in seen[:n]]}"
    ends = ("well",) if is_ok else ("failed", "stopped")
    if not any(moves.ended(state) in ends and not events for state, events in states):
        return f"it can't end {ends} after {[e[:2] for e in seen]}"
    return None


def is_step(path: str, name: str) -> bool:
    return path == name if "." in name else path.rpartition(".")[2] == name


def breaks(rule: Rule, seen: list[Seen], log: list[str], when: Any) -> bool:
    """Whether the run has broken *rule*."""
    if rule.at_most is not None:
        ran = [line[2:] for line in log if line.startswith("B ")]
        programs = sum(is_step(path, rule.step) for path in ran)
        begun = sum(e.what == BEGINS and is_step(e.path, rule.step) for e in seen)
        return max(programs, begun) > rule.at_most
    now = rule.start
    for each in seen:
        for role, name in enumerate((rule.step, rule.other)):
            if name is not None and is_step(each.path, name):
                is_met = rule.when is None or not each.has_value or when(rule.when, each.value)
                now, is_broken = rule.sees(now, role, each.what, is_met)
                if is_broken:
                    return True
    return rule.is_broken_at_the_end(now)


def _when(expr: str, value: Any) -> bool:
    from circuitry.core.cel_eval import CelEvaluationError, evaluate_cel_names
    from circuitry.core.rules_outline import _as_decimal

    try:
        return bool(evaluate_cel_names(expr, {"value": _as_decimal(value)}))
    except CelEvaluationError:
        return False


def run_in(
    folder: Path, case: Case, document: Path, program: str | None = None, stop_at: int | None = None
) -> tuple[list[Seen], bool, list[str]]:
    """Runs *document*. What it did, whether it went well, and what its programs wrote."""
    log = folder / "log"
    before = {key: os.environ.get(key) for key in ("SEED", "LOG")}
    os.environ.update(SEED=str(case.seed), LOG=str(log))
    there = os.getcwd()
    os.chdir(folder)
    try:
        if program is None:
            seen, is_ok = run_in_cof(case, document)
        else:
            seen, is_ok = run_in_program(program, case, document, stop_at)
    finally:
        os.chdir(there)
        for key, old in before.items():
            os.environ.pop(key) if old is None else os.environ.update({key: old})
    return seen, is_ok, [*log.read_text().splitlines(), *(f"B {path}" for path in case.calls)]


def look_at(
    seed: int, folder: Path, program: str | None = None, *, with_stop: bool = False,
    tries: int | None = None,
) -> str:  # fmt: skip
    """Runs the document of *seed*. What the run did has to be a way through the
    model, and no rule that holds can be broken by it. *program*: the engine that runs
    it, if not this one. *with_stop*: somebody stops the run at some moment. *tries*: how
    often a prompt is tried, by the settings of the run."""
    case = Case(seed, with_models=program is None)
    case.tries = tries
    document = case.write(folder)
    stop_at = case.random.randint(0, 2 * case.steps) if with_stop else None
    seen, is_ok, log = run_in(folder, case, document, program, stop_at)
    try:
        problem = why_not_offered(case, document, seen, is_ok, with_stop)
    except TooManyStates:
        return "?"
    assert problem is None, f"seed {seed}, {stop_at=}: {problem}\n{json.dumps(case.document)}\n{case.files}"
    asked = [] if tries is None else [
        {"step": path, "at_most": most} for path in case.asked.values() for most in (1, 2)
    ]  # fmt: skip
    root, rules, _ = outline_of(document, [*case.rules(), *asked], settings_of(case))
    verdicts = prove(root, rules)
    for verdict in verdicts:
        if verdict.result == HOLDS and not (with_stop and verdict.unless_stopped):
            assert not breaks(verdict.rule, seen, log, _when), (
                f"seed {seed}: {verdict.rule} is broken\n{seen}\n{json.dumps(case.document)}\n{case.files}"
            )
    return "".join({HOLDS: "h", BROKEN: "b"}.get(verdict.result, "u") for verdict in verdicts) + (
        "+" if seen else "-"
    )


if __name__ == "__main__":
    first, count = int(sys.argv[1]), int(sys.argv[2])
    results = ""
    bad = 0
    for number in range(first, first + count):
        with tempfile.TemporaryDirectory() as made:
            try:
                results += look_at(
                    number, Path(made).resolve(), *sys.argv[3:4], with_stop="stopped" in sys.argv
                )
            except AssertionError as problem:
                bad += 1
                print(str(problem).partition("\n")[0][:1200], "\n")
                if bad > 4:
                    break
    print({each: results.count(each) for each in sorted(set(results))}, bad, "bad")
