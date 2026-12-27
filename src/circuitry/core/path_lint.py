"""Warnings about paths of state that read nothing, or not what they look like.

The path of a value is the names above it, from the top of the document, and it
is the same from everywhere (:mod:`circuitry.core.scope`). Some paths look like
that and still have no value where they are read. A template renders them empty,
without an error, so ``cof check`` says it (#1095):

* ``prime.<loop>.<step>``: a loop's own node has ``iter_<N>``, ``last`` and
  ``collected``, never a step of its body, neither in the loop nor after it.
* ``prime.<loop>.iter_<N>`` and ``prime.<loop>.last`` in that loop's own body: a
  fixed pass, and a pass that is there only when the loop is done.
* ``prime.<loop>.prev`` outside the loop, or in one with ``flow: tree``.
* ``prime.<step>`` outside the group, the ``if`` or the loop that has the step:
  that is a part of its path.
* a step in another branch of a ``flow: tree`` around: the branches run at the
  same time and don't see each other. In a loop without a name the path has what
  the pass before wrote.

:class:`StatePaths` knows every named step of a document and where it is, and
follows a path from where it is written. A name that it doesn't know, or that
two steps have, gets no warning.
"""

from __future__ import annotations

import re
from collections.abc import Iterator, Mapping, Sequence
from dataclasses import dataclass, field
from typing import Any

from .finding import Finding
from .prompt_compose import (
    _is_tree_flow,
    _tree_container_label,
    all_effect_names,
    inline_as_written,
    partial_references,
)

__all__ = ["CHILD_KEYS", "StatePaths"]

#: Keys whose value is a list of child effects, in walk order.
CHILD_KEYS = ("effects", "then", "else", "body", "finally")

_ITER_SEGMENT = re.compile(r"iter_\d+")
_STATE_PATH = re.compile(r"\bprime((?:\.\w+)+)")

#: What a loop's own node has besides its passes.
_LOOP_KEYS = frozenset({"value", "meta", "collected"})

_Scope = dict[str, "list[_Step]"]


@dataclass(eq=False)
class _Step:
    """A step: where it stands, and the steps that its own path leads to."""

    name: str
    position: _Position
    #: The container with a name that it is in.
    container: _Step | None
    is_loop: bool
    is_tree: bool
    steps: _Scope = field(default_factory=dict)


#: From the top, the path of each list of effects and the index in it.
_Position = tuple[tuple[str, int], ...]


@dataclass(frozen=True)
class _Place:
    """What a step can name, and where it stands."""

    position: _Position
    #: Where ``prime.<name>`` is looked up: the outermost first.
    scopes: tuple[_Scope, ...]
    loops: tuple[_Step, ...]
    #: The container with a name that is around it.
    container: _Step | None = None


class StatePaths:
    """The named steps of a document, to follow the paths written in it."""

    def __init__(self, orch: Mapping[str, Any], effects: Any) -> None:
        self._places: dict[str, _Place] = {}
        self._named: _Scope = {}
        #: The path of each list of branches, and what to call the tree.
        self._trees: dict[str, str] = {}
        root: _Scope = {}
        at_the_top = _Place(position=(), scopes=(root,), loops=())
        if _is_tree(orch):
            self._trees["effects"] = _tree_container_label(effect_path=None, name=None)
        self._add(effects, "effects", at_the_top, (root,))
        self._add(orch.get("finally"), "finally", at_the_top, (root,))

    def _add(
        self, effects: Any, path: str, around: _Place, targets: tuple[_Scope, ...]
    ) -> None:
        """Adds the steps of the list at *path*; *targets* are the scopes that
        have them as their own."""
        if not isinstance(effects, Sequence) or isinstance(effects, (str, bytes)):
            return
        for index, effect in enumerate(effects):
            if not isinstance(effect, Mapping):
                continue
            here = f"{path}[{index}]"
            raw_type, name = effect.get("type"), effect.get("name")
            kind = raw_type.strip().lower() if isinstance(raw_type, str) else ""
            named = isinstance(name, str) and name != ""
            step = _Step(
                name=str(name) if named else "",
                position=(*around.position, (path, index)),
                container=around.container,
                is_loop=kind == "loop",
                is_tree=_is_tree(effect),
            )
            if named and targets:
                for target in (*targets, self._named):
                    target.setdefault(step.name, []).append(step)

            scopes, loops = around.scopes, around.loops
            inner: tuple[_Scope, ...] = (step.steps,)
            if kind in ("if", "conditional", "loop"):
                # Without a name it writes into what is around it.
                inner = inner if named else (*targets, step.steps)
                if kind == "loop":
                    loops = (*loops, step)
                    scopes = (*scopes, {step.name: [step]}) if named else scopes
                scopes = (*scopes, step.steps)
            elif kind != "dynamic":
                # The steps of a `reflector` read its own node and not the
                # state, so there is no path to give them.
                inner = ()
                scopes = tuple({loop.name: [loop]} for loop in loops if loop.name)
            elif step.is_tree:
                label = _tree_container_label(effect_path=here, name=step.name)
                self._trees[f"{here}.effects"] = label

            container = step if named else around.container
            within = _Place(step.position, scopes, loops, container)
            # A loop's own `while` and `each` are read where its body is.
            own = within if kind == "loop" else _Place(step.position, around.scopes, loops)
            self._places[here] = own
            for key in CHILD_KEYS:
                self._add(effect.get(key), f"{here}.{key}", within, inner)

    def warnings(self, effect: Mapping[str, Any], where: str) -> list[Finding]:
        """What to say about the paths in *effect*, the one at *where*, without
        those in the effects in it. Each path is named once."""
        place = self._places[where]
        found: list[Finding] = []
        seen: set[str] = set()
        for text, names_of_child in _reference_strings(effect):
            for names, partial in _paths(text):
                if names[0] in names_of_child:
                    continue
                warning = self._follow(names, partial, place)
                if warning is None or warning[0] in seen:
                    continue
                path, code, message = warning
                seen.add(path)
                found.append(Finding(f"{where}: {message}", code, where))
        return found

    def _follow(
        self, names: list[str], partial: str | None, place: _Place
    ) -> tuple[str, str, str] | None:
        """The path up to the name that is wrong, the warning's code and text."""
        scope = next((s for s in reversed(place.scopes) if names[0] in s), None)
        if scope is None:
            return self._elsewhere(names[0], place) if partial is None else None
        # What a pass that is done has written doesn't run next to the reader.
        running = True
        at = 0
        while at < len(names):
            step = _the_one(scope.get(names[at], []), place)
            if step is None:
                return None
            path = ".".join(names[: at + 1])
            tree = self._tree_between(place, step)
            if tree is not None and running and partial is None:
                return path, "sibling-reference", _neighbor_message(path, *tree)
            scope = step.steps
            at += 1
            if step.is_loop and at < len(names):
                key = names[at]
                inside = running and step in place.loops
                message = _loop_message(path, key, step, inside=inside, partial=partial)
                if message is not None:
                    return f"{path}.{key}", "loop-reference", message
                if not _is_pass(key):
                    return None
                running = False
                at += 1
        return None

    def _elsewhere(self, name: str, place: _Place) -> tuple[str, str, str] | None:
        """For a name that nothing has from the top: the path of the only step
        that has it."""
        steps = self._named.get(name, [])
        within = steps[0].container if len(steps) == 1 else None
        if within is None:
            return None
        names = [name]
        container: _Step | None = within
        while container is not None and container not in place.loops:
            names = [container.name, *(["last"] if container.is_loop else []), *names]
            container = container.container
        if not any(names[0] in scope for scope in place.scopes):
            return None
        why = (
            f"'prime.{name}' has no value here — '{name}' is a step in "
            f"'{within.name}', and that is part of its path."
        )
        wrong = self._follow(names, None, place)
        if wrong is not None:
            return name, wrong[1], f"{why} {wrong[2]}"
        path = ".".join(names)
        return name, "unknown-state-path", f"{why} From here it is 'prime.{path}'."

    def _tree_between(self, place: _Place, step: _Step) -> tuple[str, bool] | None:
        """What to call the tree that has the two in different branches, and
        whether a pass before this one has run it."""
        both = zip(place.position, step.position, strict=False)
        for depth, ((path, index), (other_path, other_index)) in enumerate(both):
            if path != other_path:
                return None
            if index != other_index:
                label = self._trees.get(path)
                return None if label is None else (label, self._runs_again(place, depth))
        return None

    def _runs_again(self, place: _Place, depth: int) -> bool:
        """Whether a loop without a name runs the container at *depth* above
        *place* again where its last run has written. What runs next to others,
        a branch of a tree or a pass of a loop that is one, starts with nothing."""
        loops = {len(loop.position): loop for loop in place.loops}
        for up in range(depth, 0, -1):
            loop = loops.get(up)
            if loop is not None and not (loop.name or loop.is_tree):
                return True
            if (loop is not None and loop.is_tree) or place.position[up - 1][0] in self._trees:
                return False
        return False


def _the_one(steps: list[_Step], place: _Place) -> _Step | None:
    """The step that a name means. A `then` and an `else` can have one each:
    then it is the one around the reader, if any."""
    if len(steps) == 1:
        return steps[0]
    around = place.position
    return next((s for s in steps if s.position == around[: len(s.position)]), None)


def _is_pass(name: str) -> bool:
    return name in ("last", "prev") or _ITER_SEGMENT.fullmatch(name) is not None


def _is_tree(container: Mapping[str, Any]) -> bool:
    return _is_tree_flow(container.get("flow") or container.get("strategy"))


def _paths(text: str) -> Iterator[tuple[list[str], str | None]]:
    """The names of each path in *text* below ``prime``, and the whole name for
    one that is written as ``{{> loop.step}}``, which reads the same state."""
    for match in _STATE_PATH.finditer(text):
        yield match.group(1)[1:].split("."), None
    for name in sorted(partial_references(text)):
        if "." in name:
            yield name.split("."), name


def _reference_strings(effect: Mapping[str, Any]) -> Iterator[tuple[str, frozenset[str]]]:
    """Every string an effect renders or evaluates, minus its child effects.

    Templates, message contents, tool params, CEL expressions, `use` inputs —
    they are all just strings carrying state paths, and none of them can be
    told apart usefully here. With an ``inline:`` child come the names of its
    steps: a path that starts with one is the child's own. The paths in a
    ``use``'s ``outputs:`` all are.
    """
    is_use = str(effect.get("type") or "").strip().lower() == "use"
    for key, value in effect.items():
        if key in CHILD_KEYS or (is_use and key == "outputs"):
            continue
        own: frozenset[str] = frozenset()
        if key == "inline" and isinstance(value, str):
            child = inline_as_written(value)
            own = all_effect_names(child) if isinstance(child, Mapping) else own
        for text in _strings(value):
            yield text, own


def _strings(value: Any) -> Iterator[str]:
    if isinstance(value, str):
        yield value
    elif isinstance(value, Mapping):
        for sub in value.values():
            yield from _strings(sub)
    elif isinstance(value, Sequence) and not isinstance(value, bytes):
        for sub in value:
            yield from _strings(sub)


def _neighbor_message(path: str, tree: str, has_pass_before: bool) -> str:
    reads = (
        "reads the pass before here, and nothing in the first one"
        if has_pass_before
        else "has no value here"
    )
    return (
        f"'prime.{path}' {reads} — it is in another branch of {tree}, "
        "and the branches run at the same time and don't see each other. Read it "
        "in a step after the tree, or use 'flow: chain'."
    )


def _loop_message(
    loop: str, key: str, step: _Step, *, inside: bool, partial: str | None
) -> str | None:
    """The warning for *key* below the loop at the path *loop*, read in its own
    body or not (*inside*). *partial* is the whole name of a ``{{> name}}``; the
    fix is then written as one too."""
    if partial is None:
        tag = f"prime.{loop}.{key}"
        generic_current_pass = "{{prime.<step>.value}}"
        concrete_current_pass = f"{{{{prime.{key}.value}}}}"
        last_fix = f"prime.{loop}.last.<step>.value"
        last_of_step = f"prime.{loop}.last.{key}.value"
        collected_fix = f"prime.{loop}.collected.value"
    else:
        tag = f"{{{{> {partial}}}}}"
        generic_current_pass = "{{> <step>}}"
        concrete_current_pass = f"{{{{> {key}}}}}"
        last_fix = f"{{{{> {loop}.last.<step>}}}}"
        last_of_step = f"{{{{> {loop}.last.{key}}}}}"
        collected_fix = f"{{{{> {loop}.collected}}}}"

    if key == "prev":
        if not inside:
            return (
                f"'{tag}' has no value outside the loop — 'prev' is the pass "
                f"before, for the steps of its body. Use '{last_fix}' for the "
                "last pass."
            )
        if step.is_tree:
            return (
                f"'{tag}' has no value in a loop with 'flow: tree' — its passes "
                "run at the same time, so there is none before. Use "
                "'flow: chain' if the body needs the pass before."
            )
        return None
    if inside and _is_pass(key) and key != "last":
        return (
            f"'{tag}' names a fixed pass of the loop it sits "
            f"inside. It does not fail — it resolves to pass "
            f"{key.removeprefix('iter_')}'s output in every iteration, "
            f"so every later pass reads stale data. Use "
            f"'{generic_current_pass}' for the current pass; iter_<N> is "
            f"only meaningful outside the loop."
        )
    if inside and key == "last":
        return (
            f"'{tag}' inside the loop it names resolves to the "
            f"previous pass at best — 'last' is written when the loop "
            f"completes. Use '{generic_current_pass}' for the current "
            f"pass; '{last_fix}' is only meaningful after the loop."
        )
    if key not in step.steps or key in _LOOP_KEYS or _is_pass(key):
        return None
    never = (
        f"'{tag}' never resolves — 'prime.{loop}' is "
        f"the loop's own node (iter_<N>, last, collected, meta), not a "
        f"scope its body steps live in. Use "
    )
    if inside:
        return (
            f"{never}'{concrete_current_pass}' "
            f"for the current pass, or '{collected_fix}' after the loop."
        )
    return (
        f"{never}'{last_of_step}' for the last pass, or 'collect: {key}' on the "
        f"loop and '{collected_fix}' for all of them."
    )
