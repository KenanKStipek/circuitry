"""Random documents whose steps write the nodes of others: ``if``s and loops without a
name, groups, named loops, and few names. ``test_run_from_shared_nodes.py`` and
``tests/conformance/test_run_from_parity.py`` start runs from their steps.
"""

from __future__ import annotations

import random
from collections.abc import Iterator
from typing import Any

#: The inputs that the loops go over.
INPUT = {"one": ["x"], "two": ["x", "y"]}
_NAMES = "abcd"


def document(rng: random.Random) -> dict[str, Any]:
    return {"effects": _Writer(rng).effects(3, False, rng.randint(2, 5))}


class _Writer:
    def __init__(self, rng: random.Random) -> None:
        self._rng = rng
        self._count = 0

    def _number(self) -> int:
        self._count += 1
        return self._count

    def _prompt(self, name: str) -> dict[str, Any]:
        reads = self._rng.sample(_NAMES, self._rng.randint(0, 2))
        words = [f"P{self._number()} i{{{{iter.index}}}}"]
        words += [f"{read}=[{{{{{read}.value}}}}]" for read in reads]
        return {"type": "prompt", "name": name, "template": " ".join(words)}

    def _if(self, depth: int, in_loop: bool) -> dict[str, Any]:
        choices = ["true", "true", "false"]
        if in_loop:
            choices += ["state.iter.index == 0", "state.iter.index == 1"]
        question = {"mode": "cel", "expr": self._rng.choice(choices)}
        effect = {"type": "if", "if": question, "then": self.effects(depth, in_loop)}
        if self._rng.random() < 0.4:
            effect["else"] = self.effects(depth, in_loop)
        return effect

    def _loop(self, depth: int) -> dict[str, Any]:
        each = {"in": f"input.{self._rng.choice(['two', 'two', 'one'])}", "as": "item"}
        return {"type": "loop", "max_iterations": 5, "each": each, "body": self.effects(depth, True)}

    def effects(self, depth: int, in_loop: bool, size: int | None = None) -> list[Any]:
        free = list(_NAMES)
        self._rng.shuffle(free)
        found: list[Any] = []
        for _ in range(size or self._rng.randint(1, 4)):
            kind = self._rng.random() if depth else 1
            if kind < 0.22:
                found.append(self._if(depth - 1, in_loop))
            elif kind < 0.40:
                found.append(self._loop(depth - 1))
            elif kind < 0.47:
                group = {"type": "dynamic", "name": f"g{self._number()}"}
                found.append({**group, "effects": self.effects(depth - 1, False)})
            elif kind < 0.54:
                found.append({**self._loop(depth - 1), "name": f"l{self._number()}"})
            elif free:
                found.append(self._prompt(free.pop()))
        return found or [self._prompt(free.pop())]


def prompts(node: dict[str, Any], path: str = "prime") -> Iterator[str]:
    """The path of each prompt that *node*, a saved ``prime``, has a node of."""
    for key, value in node.items():
        if key in ("value", "meta", "last") or not isinstance(value, dict):
            continue
        if "prompt_sent" in (value.get("meta") or {}):
            yield f"{path}.{key}"
        else:
            yield from prompts(value, f"{path}.{key}")
