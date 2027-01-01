"""Random documents for runs that start from a step of an earlier one: nearly every kind of
group, and few names, so that steps write the nodes of others.
``test_run_from_random_documents.py`` and ``tests/conformance/test_run_from_parity.py`` start
runs from their steps.

A prompt begins with its own number and the pass of every loop around it. So no two questions
of a run are the same, and one says which step asked it, and when.
"""

from __future__ import annotations

import random
from collections.abc import Iterator
from dataclasses import dataclass, replace
from pathlib import Path
from typing import Any

import yaml

#: The inputs that the loops go over.
INPUT = {"one": ["x"], "two": ["x", "y"]}
#: A prompt with this in it gets no answer. Its ``on_error`` passes that over, or that of a
#: loop or a group around it.
NO_ANSWER = "NOBODY"
#: One with this is in a ``finally:``. No run starts there.
CLEANUP = "CLEANUP"
_NAMES = "abcde"
_TREE = {"flow": "tree", "max_concurrency": 1}


def document(rng: random.Random, folder: Path | None = None, *, asks_state: bool = False) -> str:
    """A document, as text. The ones that it calls are written to *folder*; without one, it
    calls none. *asks_state*: its conditions depend on what the steps before have left, and on
    the inputs."""
    effects = _Writer(rng, folder, asks_state).effects(_Place(), 3, rng.randint(2, 5))
    runtime = {"state": {"record_children": True}}
    return yaml.safe_dump({"runtime": runtime, "effects": effects}, sort_keys=False)


@dataclass(frozen=True)
class _Place:
    """Where a list of effects is."""

    #: The templates that say the pass of each loop around it.
    passes: str = ""
    #: What its steps can be called.
    names: str = _NAMES
    #: Those of the other branches of a tree around it, which no step of this one reads.
    beside: str = ""
    #: Groups around it. (`prime.g` in a `g` would be another one.)
    groups: frozenset[str] = frozenset()
    loops: bool = True
    #: Whether a loop or a group around it passes a failure over.
    can_fail: bool = False


class _Writer:
    def __init__(self, rng: random.Random, folder: Path | None, asks_state: bool) -> None:
        self._rng = rng
        self._folder = folder
        self._asks_state = asks_state
        self._count = 0

    def _number(self) -> int:
        self._count += 1
        return self._count

    def _often(self, share: float) -> bool:
        return self._rng.random() < share

    def _prompt(self, name: str, at: _Place) -> dict[str, Any]:
        reads = self._rng.sample(_NAMES, self._rng.randint(0, 2))
        words = [f"P{self._number()}{at.passes} |"]
        words += [f"{read}=[{{{{{read}.value}}}}]" for read in reads if read not in at.beside]
        if at.can_fail and self._often(0.25):
            in_a_pass = self._rng.choice(["{}", "{{{{#iter.index}}}}{}{{{{/iter.index}}}}"])
            if self._often(0.3):
                in_a_pass = "{{{{^iter.index}}}}{}{{{{/iter.index}}}}"
            words.append(in_a_pass.format(NO_ANSWER))
        elif self._often(0.1):
            words.append(NO_ANSWER)
            return {"type": "prompt", "name": name, "template": " ".join(words), "on_error": "skip"}
        return {"type": "prompt", "name": name, "template": " ".join(words)}

    def _name(self, letter: str, at: _Place) -> str:
        """A name of its own, or one that another group has, too."""
        free = sorted({"g", "h"} - at.groups)
        return self._rng.choice(free) if free and self._often(0.3) else f"{letter}{self._number()}"

    def _condition(self, at: _Place, expr: str) -> dict[str, Any]:
        """*expr*, or whether there is a step of some name, or what it has said."""
        names = [name for name in _NAMES if name not in at.beside]
        if self._asks_state and names:
            step = f"state.prime.{self._rng.choice(names)}"
            says = f"has({step}) && string({step}.value) < '8'"
            expr = self._rng.choice(
                [f"!has({step})", f"has({step})", says, f"!({says})", "size(state.input.two) > 1", expr]
            )
        return {"mode": "cel", "expr": expr}

    def _if(self, at: _Place, depth: int) -> dict[str, Any]:
        expr = self._rng.choice(["true", "true", "false"])
        effect: dict[str, Any] = {"type": "if", "if": self._condition(at, expr)}
        if self._often(0.3):
            effect["name"] = self._name("f", at)
            at = replace(at, names=_NAMES, groups=at.groups | {effect["name"]})
        effect["then"] = self.effects(at, depth)
        if self._often(0.4):
            effect["else"] = self.effects(at, depth)
        return effect

    def _loop(self, at: _Place, depth: int) -> dict[str, Any]:
        effect: dict[str, Any] = {"type": "loop", "max_iterations": 2}
        if self._often(0.3):
            effect["on_error"] = self._rng.choice(["continue", "continue", "break"])
            at = replace(at, can_fail=True)
        if self._often(0.5):
            effect["name"] = self._name("l", at)
            at = replace(at, names=_NAMES, groups=at.groups | {effect["name"]})
        if self._often(0.3):
            effect["while"] = self._condition(at, "true")
            at = replace(at, passes=at.passes + " w={{iter.index}}", loops=False)
        else:
            item = f"v{self._number()}"
            effect["each"] = {"in": self._rng.choice(["input.two", "input.two", "input.one"]), "as": item}
            at = replace(at, passes=f"{at.passes} {item}={{{{{item}}}}}")
            if self._often(0.3):
                effect.update(_TREE)
                # Nor is a pass, if the loop fails with it.
                at = replace(at, can_fail="on_error" in effect)
        return {**effect, "body": self.effects(at, depth)}

    def _group(self, at: _Place, depth: int) -> dict[str, Any]:
        effect: dict[str, Any] = {"type": "dynamic", "name": self._name("g", at)}
        at = replace(at, names=_NAMES, groups=at.groups | {effect["name"]})
        if self._often(0.15):
            effect["resume"] = "restart"
        if self._often(0.15):
            effect["on_error"] = "continue"
            at = replace(at, can_fail=True)
        if self._often(0.4):
            effect.update(_TREE)
            # If one of its branches fails, it isn't kept: the group has failed.
            at = replace(at, can_fail=False)
            own = self._rng.sample(_NAMES, self._rng.randint(1, 4))
            branches = {}
            for name in own:
                beside = at.beside + "".join(own).replace(name, "")
                branch = self.effects(replace(at, names=name, beside=beside), depth, 1)[0]
                branches[branch.get("name", name)] = branch
            effect["effects"] = list(branches.values())
        else:
            effect["effects"] = self.effects(at, depth)
        if self._often(0.3):
            taken = {step.get("name") for step in effect["effects"]}
            free = [name for name in _NAMES if name not in taken]
            if free:
                last = self._prompt(self._rng.choice(free), replace(at, can_fail=False))
                effect["finally"] = [{**last, "template": f"{last['template']} {CLEANUP}"}]
        return effect

    def _use(self, at: _Place, depth: int, folder: Path) -> dict[str, Any]:
        inputs = {name: {"type": "array"} for name in INPUT}
        inside = _Place(passes="{{input.passes}}", loops=at.loops, can_fail=at.can_fail)
        child = {
            "interface": {"inputs": {**inputs, "passes": {"type": "string"}}, "outputs": {}},
            "effects": self.effects(inside, depth),
        }
        given = {**{name: {"from": f"input.{name}"} for name in INPUT}, "passes": at.passes or " "}
        name = f"u{self._number()}"
        (folder / f"{name}.yml").write_text(yaml.safe_dump(child, sort_keys=False), "utf-8")
        return {"type": "use", "name": name, "inputs": given, "path": f"{name}.yml"}

    def effects(self, at: _Place, depth: int, size: int | None = None) -> list[Any]:
        free = list(at.names)
        self._rng.shuffle(free)
        found: list[Any] = []
        for _ in range(size or self._rng.randint(1, 4)):
            kind = self._rng.random() if depth else 1
            if kind < 0.20:
                effect = self._if(at, depth - 1)
            elif kind < 0.45 and at.loops:
                effect = self._loop(at, depth - 1)
            elif kind < 0.60:
                effect = self._group(at, depth - 1)
            elif kind < 0.66 and self._folder is not None:
                effect = self._use(at, depth - 1, self._folder)
            elif free:
                effect = self._prompt(free.pop(), at)
            else:
                break
            if not effect.get("name") or effect["name"] not in {e.get("name") for e in found}:
                found.append(effect)
        return found or [self._prompt(at.names[0], at)]


def prompts(node: dict[str, Any], path: str = "prime") -> Iterator[tuple[str, str]]:
    """The path of each prompt that *node*, a saved ``prime``, has a node of, and what it
    asked."""
    for key, value in node.items():
        if key in ("value", "meta", "last", "collected") or not isinstance(value, dict):
            continue
        asked = (value.get("meta") or {}).get("prompt_sent")
        if isinstance(asked, str):
            yield f"{path}.{key}", asked
        else:
            yield from prompts(value, f"{path}.{key}")
