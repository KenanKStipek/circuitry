"""Random documents whose steps read each other by full path (#1095).

:func:`document` gives, for a seed, a document of groups, trees, ``if``
branches and loops in each other, three deep, and what each of its readers must
get. A *writer* is a ``yield`` with a text that no other step and no other pass
writes. A *reader* reads the writers by their full path: in a tag, in a section,
with ``{from: ...}`` and in CEL. Also those that it must not see, the neighbors
in a tree and the passes that come later, which have to be empty.

What is expected comes from :class:`_Model`, which knows only the rule and none
of the engines: the path of a value is the names above it, from the top.
"""

from __future__ import annotations

import copy
import random
from collections.abc import Iterator
from typing import Any

import yaml

Effect = dict[str, Any]
Path = tuple[str, ...]

ITEMS = {"input": {"two": ["0", "1"], "three": ["0", "1", "2"]}}
MAX_DEPTH = 3
PATHS_PER_READER = 14


class _Unknown(dict):  # type: ignore[type-arg]
    """Where what can be read isn't promised: in the pass that is running, and
    what a container still has from a run before (*was*), in a loop without a
    name."""

    def __init__(self, was: Any = None) -> None:
        super().__init__()
        self.was = was


def _put(tree: dict[str, Any], path: Path, node: Any) -> None:
    for name in path[:-1]:
        tree = tree.setdefault(name, {})
    tree[path[-1]] = node


def _get(tree: Any, path: Path) -> Any:
    for name in path:
        if isinstance(tree, _Unknown):
            return tree
        tree = tree.get(name) if isinstance(tree, dict) else None
    return tree


def _values(tree: dict[str, Any], path: Path = ()) -> Iterator[Path]:
    """The path of each writer's node in *tree*."""
    for name, node in tree.items():
        if isinstance(node, dict) and not isinstance(node, _Unknown):
            if "value" in node:
                yield (*path, name)
            else:
                yield from _values(node, (*path, name))


class _Model:
    """Runs a document as the rule says it."""

    def __init__(self) -> None:
        #: What each reader saw, once for each time that it ran.
        self.seen: dict[str, list[dict[str, Any]]] = {}

    def run(
        self, effects: list[Effect], view: dict[str, Any], at: Path, item: str
    ) -> dict[str, Any]:
        """Runs *effects*, which read *view* and write at *at*."""
        written: dict[str, Any] = {}
        for effect in effects:
            kind, name = effect["kind"], effect.get("name")
            if kind == "reader":
                self.seen.setdefault(name, []).append(copy.deepcopy(view))
                continue
            if kind == "writer":
                written[name] = {"value": f"{name}:{item}"}
            elif kind in ("group", "if") and name:
                left = self.enter(view, (*at, name))
                written[name] = left | self.run(effect["body"], view, (*at, name), item)
            elif kind == "if":
                written |= self.run(effect["body"], view, at, item)
                continue
            elif kind == "tree":
                written[name] = self.enter(view, (*at, name))
                for branch in effect["body"]:
                    own = copy.deepcopy(view)
                    written[name] |= self.run([branch], own, (*at, name), item)
            else:
                written |= self.loop(effect, view, at, item)
                continue
            _put(view, (*at, name), written[name])
        return written

    def enter(self, view: dict[str, Any], at: Path) -> dict[str, Any]:
        """What a container has from a run before when it starts."""
        left = _get(view, at)
        if isinstance(left, _Unknown):
            left = left.was
        left = left or {}
        _put(view, at, {key: _Unknown(node) for key, node in left.items()})
        return copy.deepcopy(left)

    def loop(
        self, effect: Effect, view: dict[str, Any], at: Path, item: str
    ) -> dict[str, Any]:
        name, tree = effect.get("name"), effect["kind"] == "tree-loop"
        passes = self.enter(view, (*at, name)) if name else {}
        written: dict[str, Any] = {}
        done: dict[str, Any] = {}
        before: dict[str, Any] | None = None
        for index in range(effect["passes"]):
            own_item = f"{item}{index}"
            if name is None:
                own = copy.deepcopy(view) if tree else view
                written |= self.run(effect["body"], own, at, own_item)
                continue
            own = copy.deepcopy(view)
            left = passes.get(f"iter_{index}", {})
            for key in left:
                _put(own, ("prime", key), _Unknown(left[key]))
            node = {key: _Unknown() for key in passes}
            if not tree:
                node |= {**done, f"iter_{index}": _Unknown()}
            if before is not None and not tree:
                node["prev"] = before
            _put(own, (*at, name), copy.deepcopy(node))
            before = self.run(effect["body"], own, ("prime",), own_item)
            done[f"iter_{index}"] = before
        if name is None:
            if tree:
                for key, node in written.items():
                    _put(view, (*at, key), node)
            return written
        node = {**passes, **done, "last": before}
        _put(view, (*at, name), node)
        return {name: node}


class _Shape:
    """A random document, without what its readers read."""

    def __init__(self, rng: random.Random) -> None:
        self.rng = rng
        self.count = 0

    def name(self, letter: str) -> str:
        self.count += 1
        return f"{letter}{self.count}"

    def body(self, depth: int) -> list[Effect]:
        effects: list[Effect] = [self.writer()]
        containers = self.rng.randint(1, 2) if depth < MAX_DEPTH else 0
        for _ in range(containers):
            effects.append(self.container(depth))
            if self.rng.random() < 0.5:
                effects.append(self.reader())
        self.rng.shuffle(effects)
        return [*effects, self.reader()]

    def writer(self) -> Effect:
        return {"kind": "writer", "name": self.name("w")}

    def reader(self) -> Effect:
        return {"kind": "reader", "name": self.name("r")}

    def container(self, depth: int) -> Effect:
        kind = self.rng.choice(["group", "group", "tree", "if", "if", "loop", "loop", "tree-loop"])
        effect: Effect = {"kind": kind, "name": self.name(kind[0])}
        if kind in ("if", "loop", "tree-loop") and self.rng.random() < 0.5:
            effect["name"] = None
        if kind == "tree":
            branches = [self.writer(), self.container(depth + 1)]
            if self.rng.random() < 0.5:
                branches.append(self.container(depth + 1))
            self.rng.shuffle(branches)
            # An unnamed `if` with nothing but readers would be no branch.
            return {**effect, "body": branches}
        if "loop" in kind:
            effect["passes"] = self.rng.choice([2, 3])
            effect["while"] = kind == "loop" and self.rng.random() < 0.3
        return {**effect, "body": self.body(depth + 1)}


def _dotted(path: Path) -> str:
    return ".".join(path)


class _Reads:
    """The paths for each reader, and what it must get."""

    def __init__(self, model: _Model, rng: random.Random) -> None:
        self.model, self.rng = model, rng
        views = [view for seen in model.seen.values() for view in seen]
        self.everywhere = sorted({path for view in views for path in _values(view)})

    def of(self, reader: str) -> tuple[list[Path], list[Path]]:
        """Paths to read, and those of them that are there every time."""
        views = self.model.seen.get(reader, [])
        there, absent = [], []
        for path in self.everywhere:
            nodes = [_get(view, path) for view in views]
            if any(isinstance(node, _Unknown) for node in nodes):
                continue
            (there if any(nodes) else absent).append(path)
        always = [path for path in there if all(_get(view, path) for view in views)]
        count = min(len(there), PATHS_PER_READER)
        chosen = self.rng.sample(there, count)
        # The own scope comes first in what can break: always read all `prev`.
        chosen += [path for path in there if "prev" in path and path not in chosen]
        chosen += self.rng.sample(absent, min(len(absent), 6))
        return sorted(chosen), always

    def expected(self, reader: str, path: Path) -> str:
        """After the last time that the reader ran."""
        node = _get(self.model.seen[reader][-1], path)
        return node["value"] if node else ""


class _Writer:
    """The document as it is written, from its shape."""

    def __init__(self, reads: _Reads, rng: random.Random) -> None:
        self.reads, self.rng = reads, rng
        self.items: list[str] = []
        self.expected: dict[str, dict[str, Any]] = {}

    def effects(self, shape: list[Effect]) -> list[Effect]:
        return [effect for one in shape for effect in self.effect(one)]

    def effect(self, shape: Effect) -> list[Effect]:
        kind, name = shape["kind"], shape["name"]
        named = {"name": name} if name else {}
        if kind == "writer":
            passes = "".join(f"{{{{{item}}}}}" for item in self.items)
            return [{"type": "yield", **named, "template": f"{name}:{passes}"}]
        if kind == "reader":
            return self.reader(name)
        if kind in ("group", "tree"):
            tree = {"flow": "tree", "max_concurrency": 1} if kind == "tree" else {}
            return [{"type": "dynamic", **named, **tree, "effects": self.effects(shape["body"])}]
        if kind == "if":
            condition = {"mode": "cel", "expr": "true"}
            return [{"type": "if", **named, "if": condition, "then": self.effects(shape["body"])}]
        passes = shape["passes"]
        item = f"n{len(self.items)}"
        loop: Effect = {"type": "loop", **named}
        if shape["while"]:
            loop["while"] = {"mode": "cel", "expr": f"state.iter.count < {passes}"}
            loop["min_iterations"] = 1
            loop["max_iterations"] = 5
        else:
            loop["each"] = {"in": f"input.{'two' if passes == 2 else 'three'}", "as": item}
        if kind == "tree-loop":
            loop |= {"flow": "tree", "max_concurrency": 1}
        body: list[Effect] = []
        if shape["while"]:
            # A `while` has no item; its number is kept under a name like one.
            item = f"{item}.value"
            body.append({"type": "yield", "name": item[:-6], "template": "{{iter.index}}"})
        self.items.append(item)
        body += self.effects(shape["body"])
        self.items.pop()
        return [{**loop, "body": body}]

    def reader(self, name: str) -> list[Effect]:
        paths, always = self.reads.of(name)
        if not paths:
            return []
        lines, wanted = [], []
        for path in paths:
            dotted = _dotted(path)
            if self.rng.random() < 0.5:
                lines.append(f"{dotted}={{{{{dotted}.value}}}}")
            else:
                lines.append(f"{dotted}={{{{#{dotted}}}}}{{{{value}}}}{{{{/{dotted}}}}}")
            wanted.append(f"{dotted}={self.reads.expected(name, path)}")
        effects: list[Effect] = [
            {"type": "yield", "name": name, "template": "\n".join(lines)}
        ]
        self.expected[name] = {"value": "\n".join(wanted)}
        taken = {
            _dotted(path): {"from": f"{_dotted(path)}.value", "default": ""} for path in paths
        }
        self.expected[f"{name}_from"] = {
            "json": {_dotted(path): self.reads.expected(name, path) for path in paths}
        }
        effects.append(
            {
                "type": "tool",
                "name": f"{name}_from",
                "provider": "json",
                "params": {"mode": "stringify", "input": taken},
            }
        )
        if always:
            some = sorted(self.rng.sample(always, min(len(always), 8)))
            expr = ", ".join(f"state.{_dotted(path)}.value" for path in some)
            effects.append(
                {
                    "type": "tool",
                    "name": f"{name}_cel",
                    "provider": "cel",
                    "params": {"expr": f"[{expr}]"},
                }
            )
            self.expected[f"{name}_cel"] = {
                "value": [self.reads.expected(name, path) for path in some]
            }
        return effects


def document(seed: int) -> tuple[dict[str, Any], dict[str, dict[str, Any]]]:
    """The document of *seed*, and what each reader in it must have in the end:
    its ``value``, or as ``json`` what its value says as JSON."""
    rng = random.Random(seed)
    shape = _Shape(rng).body(0)
    model = _Model()
    model.run(shape, {}, ("prime",), "")
    writer = _Writer(_Reads(model, rng), rng)
    effects = writer.effects(shape)
    inputs = {name: {"type": "array", "default": list(value)} for name, value in ITEMS["input"].items()}
    return {
        "name": f"state-paths-{seed}",
        "interface": {"inputs": inputs},
        "effects": effects,
    }, writer.expected


def in_a_child(definition: dict[str, Any]) -> dict[str, Any]:
    """*definition* as the ``inline:`` child of a document around it."""
    inputs = definition["interface"]["inputs"]
    use = {
        "type": "use",
        "name": "child",
        "inline": yaml.safe_dump(definition, sort_keys=False),
        "inputs": {name: {"from": f"input.{name}"} for name in inputs},
    }
    return {**definition, "name": f"{definition['name']}-child", "effects": [use]}


def readers(prime: Any) -> dict[str, Any]:
    """The value of each reader in a finished state, by name; the last pass
    counts for one in a loop."""
    found: dict[str, Any] = {}
    if isinstance(prime, dict):
        for name, node in prime.items():
            if name == "last":
                continue
            if name[:1] == "r" and name[1:2].isdigit() and isinstance(node, dict):
                found[name] = node.get("value")
            else:
                found |= readers(node)
    return found
