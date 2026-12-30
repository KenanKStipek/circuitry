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
* ``prime.<step>`` of a step that runs only after the reader, or that is
  nowhere in the document (#1109).
* ``input.<name>`` that the document doesn't declare, if it declares any (#1109).
* ``state.`` in a template: that name is only there in expressions (#1080).
* a step in another branch of a ``flow: tree`` around: the branches run at the
  same time and don't see each other. In a loop without a name the path has what
  the pass before wrote.

And one path has more than it looks like: ``{{prime.<step>}}`` or ``{{<step>}}``
puts the whole step into the text, as JSON with its times and its cost, and not
its value (#1231).

:class:`StatePaths` knows every named step of a document and where it is, and
follows a path from where it is written. A name that it doesn't know, or that
two steps have, gets no warning. Inputs, ``state.``, steps that run later or are
nowhere, and whole steps are looked for only where a text is rendered
(:func:`_reads`), never in the words around a tag.
"""

from __future__ import annotations

import json
import re
from collections.abc import Iterable, Iterator, Mapping, Sequence
from dataclasses import dataclass, field, replace
from typing import Any

from .document_check import close_names
from .finding import Finding, Rewrite
from .prompt_compose import (
    _effect_is_text_producing,
    _is_tree_flow,
    _tree_container_label,
    all_effect_names,
    inline_as_written,
    partial_references,
)
from .state_ns import (
    NAMESPACES,
    _iter_template_strings,
    _nested_strings,
    declared_input_names,
)
from .template_quote import without_quotes
from .tool import param_reference
from .use import reference_path

__all__ = ["CHILD_KEYS", "StatePaths"]

#: Keys whose value is a list of child effects, in walk order.
CHILD_KEYS = ("effects", "then", "else", "body", "finally")

_ITER_SEGMENT = re.compile(r"iter_\d+")
_STATE_PATH = re.compile(r"\bprime((?:\.\w+)+)")
#: A comment, or a tag that reads: its sign and its path.
_TAG = re.compile(r"\{\{!.*?\}\}|\{\{\{?\s*([#^/&]?)\s*([A-Za-z0-9_.\-]+)\s*\}?\}\}", re.DOTALL)
_PATH = re.compile(r"[A-Za-z0-9_.\-]+")
#: A tag that can bring a whole part of a document, such as a step.
_WHOLE_PART = re.compile(r"\{\{[{&#^>]")

#: Any tag, up to its own end: ``{{a}}}`` is one and the brace after it.
_ANY_TAG = re.compile(r"\{\{\{.*?\}\}\}|\{\{\s*([#^/!]?).*?\}\}", re.DOTALL)
#: In JSON, a quote that opens or closes a string, or what a backslash escapes.
_QUOTE = re.compile(r'\\.|(")', re.DOTALL)

#: Input types whose section has no names of its own.
_SCALAR_TYPES = ("string", "number", "integer", "boolean")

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
    #: What its ``.value`` is called; empty if there is none that would help.
    value: str = ""
    #: What a loop calls its item and its passes.
    binds: frozenset[str] = frozenset()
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
    #: Where a ``<name>`` without ``prime.`` is looked up: also in the groups around.
    short: tuple[_Scope, ...] = ()
    #: The container with a name that is around it.
    container: _Step | None = None
    #: In a `reflector`, whose steps read its own node.
    in_reflector: bool = False


@dataclass(frozen=True)
class _Read:
    """A path that a rendered text reads."""

    path: str
    #: The field of the step that has the text, and the path's characters in it.
    at: str
    start: int
    end: int
    #: Whether a fix can be made here: not in a section's name, whose end has it
    #: too, nor in a text that quotes another.
    can_fix: bool
    #: In a section whose items can have names of their own.
    in_items: bool = False
    #: The braces of a tag that puts the value there into the text, but not as a
    #: value of JSON: there the whole step can be meant.
    braces: tuple[str, str] | None = None


class StatePaths:
    """The named steps of a document, to follow the paths written in it."""

    def __init__(self, orch: Mapping[str, Any], effects: Any) -> None:
        self._places: dict[str, _Place] = {}
        self._named: _Scope = {}
        #: The path of each list of branches, and what to call the tree.
        self._trees: dict[str, str] = {}
        root: _Scope = {}
        at_the_top = _Place(position=(), scopes=(root,), loops=(), short=(root,))
        #: For a declared prompt. Its tags read what is around the ``{{> name}}``
        #: that it goes into, so a short name can be a key of a section there.
        self._any_place = replace(at_the_top, short=())
        if _is_tree(orch):
            self._trees["effects"] = _tree_container_label(effect_path=None, name=None)
        self._declared = declared_input_names(orch)
        self._scalars = _scalar_inputs(orch, self._declared)
        #: Every name of a step, wherever it is.
        self._step_names = all_effect_names(orch)
        #: What a loop binds, or a step is called.
        self._bound = set(self._step_names)
        #: A step without a name writes its own steps where nothing tells.
        self._writes_unknown_names = False
        self._keeps_state = _keeps_state(orch)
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
            if kind in ("reflector", "use") and not named:
                self._writes_unknown_names = True
            each = effect.get("each")
            binds = {"iter", "_loop_index"} if kind == "loop" else set()
            if isinstance(each, Mapping):
                binds.add(str(each.get("as") or "item"))
            self._bound |= binds
            step = _Step(
                name=str(name) if named else "",
                position=(*around.position, (path, index)),
                container=around.container,
                is_loop=kind == "loop",
                is_tree=_is_tree(effect),
                value=_value_word(effect, kind),
                binds=frozenset(binds),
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
            in_reflector = around.in_reflector or kind == "reflector"
            short = (*around.short, step.steps)
            within = _Place(step.position, scopes, loops, short, container, in_reflector)
            # A loop's own `while` and `each` are read where its body is.
            own = within if kind == "loop" else replace(around, position=step.position, loops=loops, container=None)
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
        reads, own = list(_reads(effect, self._scalars)), _own_names(effect)
        found += self._gaps(reads, where, place, own)
        reads += _merge_reads(effect, self._scalars)
        found += self._whole_steps(reads, where, place, own)
        return found

    def prompt_warnings(self, text: str, where: str) -> list[Finding]:
        """The same for a declared prompt, which any step can use."""
        reads, own = list(_reads_in(text, "", self._scalars)), _OwnNames()
        return [
            *self._gaps(reads, where, None, own),
            *self._whole_steps(reads, where, self._any_place, own),
        ]

    def file_warnings(
        self, effect: Mapping[str, Any] | None, where: str, texts: Iterable[tuple[str, str, str]]
    ) -> list[Finding]:
        """The whole steps in the files that *effect* takes its texts from, or a
        declared prompt, for which it is ``None``. Each of *texts* is the field,
        the name of the file and what is in it."""
        place = self._any_place if effect is None else self._places[where]
        own = _OwnNames() if effect is None else _own_names(effect)
        return [
            finding
            for at, file, text in texts
            for finding in self._whole_steps(
                list(_reads_in(text, at, self._scalars)), where, place, own, file=file
            )
        ]

    def _whole_steps(
        self, reads: list[_Read], where: str, place: _Place, own: _OwnNames, *, file: str = ""
    ) -> list[Finding]:
        """What to say about each of *reads* that puts a whole step into a text."""
        found: dict[str, Finding] = {}
        for read in reads:
            if read.braces is None or read.path in found:
                continue
            word = self._whole_step(read, place, own)
            if not word:
                continue
            opening, closing = read.braces
            fix = None
            same = [r for r in reads if (r.at, r.path) == (read.at, read.path) and r.braces]
            if read.can_fix and len(same) == 1:
                fix = Rewrite(read.start, read.end, f"{read.path}.value")
            in_file = f" in '{file}'" if file else ""
            message = (
                f"{where}: `{opening}{read.path}{closing}`{in_file} is the whole step, with its "
                f"times and cost. Its {word} is `{opening}{read.path}.value{closing}`."
            )
            found[read.path] = Finding(message, "whole-step", where, at=read.at, fix=fix)
        return list(found.values())

    def _whole_step(self, read: _Read, place: _Place, own: _OwnNames) -> str:
        """What to call the value of the step that *read* names as a whole at
        *place*. Empty if it doesn't, or if nothing of the step is there yet."""
        root, *names = read.path.split(".")
        in_child = read.at == "inline"
        if place.in_reflector or root in own.bound or (in_child and own.unknown_child):
            return ""
        if root == "prime" and names:
            if "prime" in self._bound or (in_child and names[0] in own.steps):
                return ""
        else:
            # Such a name can also be an input, what a loop around or a prompt
            # brings, a key of the item of a section, or a name of a child.
            names = [root, *names]
            around = {name for loop in place.loops for name in loop.binds}
            if in_child or read.in_items or root in self._declared or root in around:
                return ""
            place = replace(place, scopes=place.short)
        if self._follow(names, None, place) is not None:
            return ""
        scope = next((s for s in reversed(place.scopes) if names[0] in s), {})
        in_a_pass = False
        while names:
            name, *names = names
            steps = scope.get(name, [])
            if not in_a_pass and any(self._runs_later(place, step) for step in steps):
                return ""
            if not names:
                there = in_a_pass or all(self._can_be_read(place, step) for step in steps)
                words = {step.value for step in steps}
                return ("value" if len(words) > 1 else "".join(words)) if there and all(words) else ""
            one = _the_one(steps, place)
            if one is None:
                return ""
            scope = one.steps
            if one.is_loop:
                if not _is_pass(names.pop(0)):
                    return ""
                in_a_pass = True
        return ""

    def _gaps(
        self, reads: Iterable[_Read], where: str, place: _Place | None, own: _OwnNames
    ) -> list[Finding]:
        """What to say about *reads* that can only be empty. Each name is said
        once."""
        reads = list(reads)
        found: dict[str, Finding] = {}
        for read in reads:
            root, *names = read.path.split(".")
            if not names or not all(names) or root in own.bound:
                continue
            name = f"{root}.{names[0]}"
            gap: tuple[str, str | None] | None = None
            if own.unknown_child and read.at == "inline" and root != "state":
                continue
            if root == "state":
                gap = self._state_gap(names, read)
            elif root == "input":
                if names[0] not in own.inputs and not read.in_items:
                    gap = self._input_gap(names[0])
            elif root == "prime" and place is not None and names[0] not in own.steps:
                gap = self._step_gap(names, place)
            if gap is None or name in found:
                continue
            message, instead = gap
            wrong = read.path if root == "state" else name
            fix = None
            if instead is not None and read.can_fix and _is_only(name, read, reads):
                fix = Rewrite(read.start, read.start + len(wrong), instead)
            found[name] = Finding(
                f"{where}: {message}", "unknown-state-path", where, at=read.at, fix=fix
            )
        return list(found.values())

    def _state_gap(self, names: list[str], read: _Read) -> tuple[str, str | None] | None:
        """The sentence for ``state.`` in a template, and what to write instead."""
        if "state" in self._bound:
            return None
        why = f"'{read.path}' has no value in a template — only expressions have 'state'."
        if names[0] in NAMESPACES:
            path = ".".join(names)
            return f"{why} Write '{path}'.", path
        if read.in_items:
            return None
        message = (
            f"{why} Write 'input.{names[0]}' for a caller's value or "
            f"'prime.{names[0]}.value' for a step's."
        )
        return message, None

    def _input_gap(self, name: str) -> tuple[str, str | None] | None:
        if not self._declared or name in self._declared or "input" in self._bound:
            return None
        close = close_names(name, self._declared)
        message = (
            f"'input.{name}' is none of the inputs that this document declares, so it is "
            f"empty unless a caller gives it anyway.{_did_you_mean('input', close)}"
        )
        return message, f"input.{close[0]}" if len(close) == 1 else None

    def _step_gap(self, names: list[str], place: _Place) -> tuple[str, str | None] | None:
        """For a step that nothing can have written yet, or that isn't there."""
        if place.in_reflector or "prime" in self._bound:
            return None
        if names[0] == "meta":
            return None  # The run's own, there before its first step.
        scope = next((s for s in reversed(place.scopes) if names[0] in s), None)
        if scope is None:
            if self._writes_unknown_names or names[0] in self._step_names:
                return None
            close = close_names(names[0], self._readable(place))
            message = (
                f"'prime.{names[0]}' has no value — no step has this name."
                f"{_did_you_mean('prime', close)}"
            )
            return message, f"prime.{close[0]}" if len(close) == 1 else None
        for at, name in enumerate(names):
            step = _the_one(scope.get(name, []), place)
            if step is None:
                return None
            if self._runs_later(place, step) and not self._keeps_state:
                path = ".".join(names[: at + 1])
                message = (
                    f"'prime.{path}' has no value yet in this run — '{name}' runs after "
                    "this step."
                )
                return message, None
            if step.is_loop:
                return None
            scope = step.steps
        return None

    def _readable(self, place: _Place) -> set[str]:
        """The steps that ``prime.<name>`` can mean at *place*."""
        return {
            name
            for scope in place.scopes
            for name, steps in scope.items()
            if (step := _the_one(steps, place)) is not None
            and self._can_be_read(place, step)
        }

    def _can_be_read(self, place: _Place, step: _Step) -> bool:
        """Whether *step* has run when the one at *place* reads it."""
        return (
            step.position != place.position
            and not self._runs_later(place, step)
            and self._tree_between(place, step) is None
        )

    def _runs_later(self, place: _Place, step: _Step) -> bool:
        """Whether *step* stands after *place* in the same list of steps, one
        after another, and no loop has run it before."""
        both = zip(place.position, step.position, strict=False)
        for depth, ((path, index), (other_path, other_index)) in enumerate(both):
            if path != other_path:
                return False
            if index != other_index:
                # A loop without a name has what its pass before wrote.
                again = any(not loop.name for loop in place.loops if len(loop.position) <= depth)
                return index < other_index and path not in self._trees and not again
        return False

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


@dataclass(frozen=True)
class _OwnNames:
    """The names that a step brings to its own texts."""

    bound: frozenset[str] = frozenset()
    #: Inputs and steps of an ``inline:`` child.
    inputs: frozenset[str] = frozenset()
    steps: frozenset[str] = frozenset()
    #: Whether nothing tells the names of the ``inline:`` child.
    unknown_child: bool = False


def _kind(effect: Mapping[str, Any]) -> str:
    return str(effect.get("type") or "").strip().lower()


def _own_names(effect: Mapping[str, Any]) -> _OwnNames:
    given = effect.get("inputs")
    inputs = frozenset(map(str, given)) if isinstance(given, Mapping) else frozenset()
    if _kind(effect) != "use":
        return _OwnNames(bound=inputs)
    inline = effect.get("inline")
    if not isinstance(inline, str):
        return _OwnNames()
    child = inline_as_written(inline)
    if not isinstance(child, Mapping) or _WHOLE_PART.search(without_quotes(inline)):
        return _OwnNames(unknown_child=True)
    return _OwnNames(
        inputs=inputs | declared_input_names(child), steps=all_effect_names(child)
    )


def _value_word(effect: Mapping[str, Any], kind: str) -> str:
    """What the ``.value`` of a step is called. A group, a loop, a reflector and a
    ``use`` without ``outputs`` have their steps instead, and get no word."""
    if _effect_is_text_producing(kind, effect):
        return "text"
    has_value = kind in ("prompt", "tool", "report") or (
        kind == "use" and isinstance(effect.get("outputs"), Mapping)
    )
    return "value" if has_value else ""


def _keeps_state(orch: Mapping[str, Any]) -> bool:
    """Whether a run starts with what the one before it wrote."""
    runtime = orch.get("runtime")
    persistence = runtime.get("persistence") if isinstance(runtime, Mapping) else None
    return isinstance(persistence, Mapping) and bool(persistence.get("enabled"))


def _scalar_inputs(orch: Mapping[str, Any], declared: frozenset[str]) -> frozenset[str]:
    """The paths of the inputs that are a text, a number, or a yes or no."""
    if not declared:
        return frozenset()
    inputs = orch["interface"]["inputs"]
    return frozenset(
        f"input.{name}"
        for name in declared
        if isinstance(inputs[name], Mapping) and inputs[name].get("type") in _SCALAR_TYPES
    )


def _reads(effect: Mapping[str, Any], scalars: frozenset[str]) -> Iterator[_Read]:
    """Every path in the texts of *effect* that are rendered, and in its
    ``{from: <path>}``, without those of the effects in it."""
    kind = _kind(effect)
    given = effect.get("inputs") if kind == "use" else None
    # Any other value of an input goes to the child as it is.
    inputs = {
        key: value
        for key, value in (given.items() if isinstance(given, Mapping) else ())
        if isinstance(value, str) or reference_path(value) is not None
    }
    texts = _iter_template_strings({**effect, "inputs": inputs})
    expect = effect.get("expect")
    if isinstance(expect, Mapping):
        texts += _nested_strings(expect.get("template"), prefix="expect.template")
    texts += _nested_strings(effect.get("label"), prefix="label")
    texts += _nested_strings(effect.get("timeout_ms"), prefix="timeout_ms")
    assets = effect.get("assets")
    texts += [
        (f"assets[{index}].ref", asset["ref"])
        for index, asset in enumerate(assets if isinstance(assets, list) else ())
        if isinstance(asset, Mapping) and isinstance(asset.get("ref"), str)
    ]
    for key in ("template", "messages"):  # `{file: {from: <path>}, within: {from: <path>}}`
        nested = _nested_strings(effect.get(key), prefix=key)
        # The compiler refuses a `within` from anything but an input.
        texts += [
            (at, text)
            for at, text in nested
            if at.endswith(".file.from")
            or (at.endswith(".within.from") and text.startswith("input."))
        ]
    if kind == "tool" and str(effect.get("provider") or "").strip().lower() == "cel":
        # The expression, which is never rendered.
        texts = [(at, text) for at, text in texts if at != "params.expr"]
    if kind == "report":
        texts += _nested_strings(effect.get("message"), prefix="message")
        texts += _nested_strings(effect.get("data"), prefix="data")
    fields = ("template", "messages", "timeout_ms", "while", "if", "data")
    references = [
        *_references(inputs, "inputs"),
        *_references(effect.get("params"), "params"),
        *_references({key: effect.get(key) for key in fields}, ""),
    ]
    for at, text in texts:
        reference = next((place for place in references if at.startswith(f"{place}.")), None)
        if reference is None:
            yield from _reads_in(text, at, scalars)
        # The compiler refuses `state.` there. A `default` is never rendered.
        elif (
            at == f"{reference}.from" and _PATH.fullmatch(text) and not text.startswith("state.")
        ):
            yield _Read(text, at, 0, len(text), can_fix=True)


def _merge_reads(effect: Mapping[str, Any], scalars: frozenset[str]) -> list[_Read]:
    """The paths in the ``split.merge.template`` of a prompt. ``parts`` is the
    list of the answers there. Apart from :func:`_reads`, for the prompt that
    puts them together also has steps that aren't in the document."""
    node: Any = effect if _kind(effect) == "prompt" else None
    for key in ("split", "merge", "template"):
        node = node.get(key) if isinstance(node, Mapping) else None
    reads = _reads_in(node, "split.merge.template", scalars) if isinstance(node, str) else ()
    return [read for read in reads if read.path.split(".")[0] != "parts"]


def _references(container: Any, at: str) -> Iterator[str]:
    """The place of every ``{from: <path>}`` in *container*, the one at *at*.
    It isn't one itself: a parameter can be called ``from`` (#1109)."""
    children: Iterable[tuple[str, Any]] = ()
    if isinstance(container, Mapping):
        children = ((f"{at}.{key}" if at else str(key), child) for key, child in container.items())
    elif isinstance(container, list):
        children = ((f"{at}[{index}]", child) for index, child in enumerate(container))
    for place, child in children:
        if param_reference(child) is not None:
            yield place
        else:
            yield from _references(child, place)


def _reads_in(text: str, at: str, scalars: frozenset[str]) -> Iterator[_Read]:
    plain = without_quotes(text)
    if "{{=" in plain:
        return  # Other delimiters: the tags aren't where they look to be.
    sections: list[bool] = []
    json_values = _json_values(plain, at)
    for tag in _TAG.finditer(plain):
        sign, path = tag.groups()
        if path is None:
            continue
        if sign == "/":
            del sections[-1:]
            continue
        opens = sign in ("#", "^")
        braces = ("{{{", "}}}") if tag[0].startswith("{{{") else ("{{" + sign, "}}")
        yield _Read(
            path,
            at,
            *tag.span(2),
            can_fix=plain == text and not opens,
            in_items=any(sections),
            braces=None if opens or tag.start() in json_values else braces,
        )
        if opens:
            sections.append(sign == "#" and path not in scalars)


def _json_values(plain: str, at: str) -> set[int]:
    """Where the tags start that stand for a value in the JSON that *plain* is,
    outside of quotes: a text that is JSON with ``null`` for each of them.
    ``params_json`` has to be JSON, so there the quotes are enough to go by if
    sections or anything else leave that open."""
    text, end, in_quotes, has_sections = "", 0, False, False
    values = set()
    for tag in _ANY_TAG.finditer(plain):
        between = plain[end : tag.start()]
        in_quotes ^= len([quote for quote in _QUOTE.finditer(between) if quote[1]]) % 2 == 1
        text += between
        end = tag.end()
        if tag[1] in ("#", "^", "/"):
            has_sections = True
        elif tag[1] != "!":
            text += "null"
            if not in_quotes:
                values.add(tag.start())
    if not values:
        return values
    is_json, is_open = False, has_sections
    if not has_sections:
        try:
            # A tag alone has no JSON around it.
            is_json = isinstance(json.loads(text + plain[end:]), (dict, list))
        except (ValueError, RecursionError):
            is_open = True
    return values if is_json or (is_open and at == "params_json") else set()


def _is_only(name: str, read: _Read, reads: list[_Read]) -> bool:
    """Whether *read* is the one place of its text that has *name*."""
    same = [r for r in reads if r.at == read.at and f"{r.path}.".startswith(f"{name}.")]
    return len(same) == 1


def _did_you_mean(root: str, close: list[str]) -> str:
    names = " or ".join(f"'{root}.{name}'" for name in close)
    return f" Did you mean {names}?" if names else ""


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
