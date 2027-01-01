"""The steps of a document before a run of it: their names, which of them a run can get
to, what each needs, and how many prompts there are at least.

The documents that a ``use`` runs are part of it. Names are those of ``rules:`` and of
``core.stand_in``: steps of an ``if`` or a loop without a name are part of what is around
it, and the passes of a loop aren't in a path. What a model plans, and a document that
only the run knows, is "open": any step can be in there, beside those that can be read.
"""

from __future__ import annotations

import re
from collections.abc import Iterator, Mapping, Sequence
from dataclasses import dataclass, field
from pathlib import Path
from typing import TYPE_CHECKING, Any, NamedTuple

from ..core.decision import condition_mode, condition_tool
from ..core.stand_in import StandIns
from ..plugins.capabilities import (
    ASK,
    FS_READ,
    capabilities_of,
    prompt_capabilities,
    tool_capabilities,
    written_params,
)

if TYPE_CHECKING:  # pragma: no cover - typing only
    from ..cli.library_sources import LibraryRegistry

__all__ = ["Reach", "Step", "reach", "read_steps", "wrong_place"]

#: The keys of a step that have steps, in the order in which they run.
_PARTS = ("effects", "then", "else", "body", "finally")
_IFS = ("if", "conditional")
_TREES = ("tree", "tree_of_thought", "tot")
#: A document that a ``use`` runs, or the one that is measured.
_DOCUMENT = "document"
#: What is in the state at a step, beside the steps in it.
_OF_A_NODE = ("value", "meta")
_PASS = re.compile(r"iter_\d+|last")
#: A tag that can leave out what stands in the text after it.
_LEAVES_OUT = re.compile(r"\{\{[#^!=]")


@dataclass
class Step:
    """A step, or the document itself: that one has no path."""

    kind: str
    #: As the document has it.
    effect: Mapping[str, Any]
    name: str | None = None
    path: str = ""
    #: Where it is in the state of a run, in the first pass of each loop.
    state_path: str = "prime"
    parts: dict[str, list[Step]] = field(default_factory=dict)
    is_open: bool = False
    #: Whether a run can be without some of the steps in it that can be read.
    may_lack_steps: bool = False
    #: A ``use`` whose value is the outputs that are declared for it: the steps in it
    #: aren't in the state then.
    has_outputs: bool = False

    def inside(self) -> Iterator[Step]:
        """Every step in it, at any depth."""
        for part in self.parts.values():
            for step in part:
                yield step
                yield from step.inside()

    def right_inside(self) -> Iterator[Step]:
        """The steps with a name that are right in it in the state: not in another one."""
        for part in self.parts.values():
            for step in part:
                if step.name is None:
                    yield from step.right_inside()
                else:
                    yield step

    def named(self, name: str) -> list[Step]:
        """The steps of this name right in it."""
        return [step for step in self.right_inside() if step.name == name]

    def has_open(self) -> bool:
        """Whether a step right in it can be one that nobody knows."""
        return self.is_open or any(
            step.has_open() for part in self.parts.values() for step in part if step.name is None
        )

    def may_have(self, name: str) -> bool:
        """Whether a step is, or can be, called that: *name* is a name or a path."""
        if "." not in name:
            return any(step.name == name or step.is_open for step in (self, *self.inside()))
        return bool(self.at(name)) or self._opens_before(name)

    def at(self, path: str) -> list[Step]:
        """The steps with this path: two branches of an ``if`` can both have one."""
        return [step for step in self.inside() if step.name is not None and step.path == path]

    def _opens_before(self, path: str) -> bool:
        here = [self]
        for name in path.split("."):
            if any(step.has_open() for step in here):
                return True
            here = [found for step in here for found in step.named(name)]
        return False

    @property
    def needs(self) -> frozenset[str]:
        """What the step itself can do outside of the run, by the table that the consent
        for a document uses, but for reading a file."""
        needs: frozenset[str] = frozenset()
        if self.kind == "tool":
            needs = tool_capabilities(
                str(self.effect.get("provider") or ""),
                written_params(self.effect),
                overlaid=self.effect.get("params_json") is not None,
            )
        elif self.kind == "prompt":
            needs = prompt_capabilities(self.effect)
        elif (tool := condition_tool(self.effect)) is not None:
            needs = capabilities_of(tool)
        return needs - {FS_READ}

    @property
    def is_question(self) -> bool:
        return ASK in self.needs

    @property
    def is_agent(self) -> bool:
        provider = str(self.effect.get("provider") or "")
        return self.kind == "tool" and provider.strip().lower() == "agent"

    @property
    def what(self) -> str:
        """What kind of step it is, for a message."""
        provider = str(self.effect.get("provider") or "")
        if self.kind == "tool":
            return "asks a person" if self.is_question else provider
        return self.kind

    @property
    def is_tolerant(self) -> bool:
        return self.effect.get("on_error") in ("skip", "continue", "break")

    def own_prompts(self) -> int:
        """How many times it asks a model itself, if it gets to it and nothing fails."""
        if self.kind == "prompt":
            return 1
        for key in ("if", "while"):
            condition = self.effect.get(key)
            if condition is not None and self.kind in (*_IFS, "loop"):
                return int(condition_mode(condition) == "model")
        expect = self.effect.get("expect")
        return int(isinstance(expect, Mapping) and expect.get("mode") == "model")

    def as_document(self, runs: set[int]) -> dict[str, Any]:
        """The step as a document has it, with only those in it whose ``id`` is in *runs*."""
        kept = {key: value for key, value in self.effect.items() if key not in (*_PARTS, "steps")}
        if self.kind == "use":
            return dict(self.effect)
        for part, steps in self.parts.items():
            if steps:
                kept[part] = [step.as_document(runs) for step in steps if id(step) in runs]
        return kept


class _Ways(NamedTuple):
    """The fewest prompts of a run that goes on after something, and of one that ends in
    it. None if there is no such run."""

    on: int | None
    ends: int | None

    def then(self, after: _Ways) -> _Ways:
        return _Ways(_plus(self.on, after.on), _least(self.ends, _plus(self.on, after.ends)))

    def beside(self, other: _Ways) -> _Ways:
        """Both run at the same time, and both to their end."""
        ends = (
            _plus(self.on, other.ends), _plus(self.ends, other.on), _plus(self.ends, other.ends),
        )  # fmt: skip
        return _Ways(_plus(self.on, other.on), _least(*ends))

    def or_else(self, other: _Ways) -> _Ways:
        return _Ways(_least(self.on, other.on), _least(self.ends, other.ends))

    def with_more(self, prompts: int) -> _Ways:
        return _Ways(_plus(self.on, prompts), _plus(self.ends, prompts))


def _plus(one: int | None, other: int | None) -> int | None:
    return None if one is None or other is None else one + other


def _least(*numbers: int | None) -> int | None:
    return min((each for each in numbers if each is not None), default=None)


_NOTHING = _Ways(0, None)


@dataclass
class Reach:
    """What a run with its stand-ins can get to."""

    #: The steps that can begin, without those that have a stand-in.
    runs: list[Step] = field(default_factory=list)
    #: The steps that it can get to and that have one.
    stand_ins: list[Step] = field(default_factory=list)
    #: Those of *runs* that can do something outside, and nobody has said that they may.
    missing: list[Step] = field(default_factory=list)
    #: Those of *runs* that can do something outside, and may.
    for_real: list[Step] = field(default_factory=list)
    #: Those of *runs* that ask a model.
    prompts: list[Step] = field(default_factory=list)
    #: Those of *prompts* that are in a ``finally:``, which runs whatever a run ends after.
    prompts_of_cleanup: list[Step] = field(default_factory=list)
    #: How many prompts there are at least.
    fewest: int = 0
    #: Whether a run can end after the step that it was told to end after.
    gets_to_until: bool = True

    @property
    def can_ask_a_model(self) -> bool:
        return bool(self.prompts) or bool(self.open)

    @property
    def open(self) -> list[Step]:
        """Those of *runs* in which there can be steps that only a run knows."""
        return [step for step in self.runs if step.is_open]

    @property
    def can_vary(self) -> bool:
        """Whether a second run can end in another way than the first. A question doesn't
        count: it takes its default each time."""
        return self.can_ask_a_model or any(not step.is_question for step in self.for_real)


def reach(root: Step, stand_ins: StandIns, until: str | None) -> Reach:
    """*until* is the path of a step, as :class:`Step` has it."""
    found = Reach()
    walk = _Walk(found, stand_ins, until)
    ways = walk.inside(root)
    found.fewest = _least(ways.on, ways.ends) or 0
    found.gets_to_until = until is None or ways.ends is not None
    return found


class _Walk:
    def __init__(self, found: Reach, stand_ins: StandIns, until: str | None) -> None:
        self.found, self.stand_ins, self.until = found, stand_ins, until
        self.in_cleanup = 0

    def step(self, step: Step) -> _Ways:
        if step.kind == _DOCUMENT:
            return self.inside(step)
        ends_here = self._is_until(step) and not self.in_cleanup
        if self._has_stand_in(step):
            self.found.stand_ins.append(step)
            ways = _NOTHING
        else:
            own = self._own_prompts(step)
            ways = self.inside(step)
            if step.may_lack_steps:
                ways = _Ways(0, None if ways.ends is None else 0)
            ways = ways.with_more(own)
            if step.is_tolerant and ways.on is None:
                ways = _Ways(own, ways.ends)
        if ends_here:
            return _Ways(None, _least(*ways))
        return ways

    def _is_until(self, step: Step) -> bool:
        return self.until is not None and step.name is not None and step.path == self.until

    def _has_stand_in(self, step: Step) -> bool:
        return step.name is not None and self.stand_ins.value_of(step.path)[0]

    def _own_prompts(self, step: Step) -> int:
        """Notes the step as one that begins."""
        self.found.runs.append(step)
        may_run = step.name is not None and self.stand_ins.may_run(step.path)
        if step.needs and may_run:
            self.found.for_real.append(step)
        elif step.needs and "{{" not in step.path:
            # Nobody can name one whose name only the run knows. The run refuses that one.
            self.found.missing.append(step)
        prompts = step.own_prompts()
        if prompts:
            self.found.prompts.append(step)
            if self.in_cleanup:
                self.found.prompts_of_cleanup.append(step)
        return prompts

    def inside(self, step: Step) -> _Ways:
        parts = step.parts
        if step.kind in _IFS:
            return self._chain(parts["then"]).or_else(self._chain(parts["else"]))
        if step.kind == "loop":
            once = self._chain(parts["body"])
            passes = step.effect.get("min_iterations") if "while" in step.effect else 0
            passes = passes if isinstance(passes, int) else 0
            on: int | None = 0
            if passes:
                on = None if once.on is None else passes * once.on
            return _Ways(on, once.ends)
        effects = parts.get("effects", [])
        flow = step.effect.get("flow") or step.effect.get("strategy")
        ways = self._tree(effects) if flow in _TREES else self._chain(effects)
        self.in_cleanup += 1
        cleanup = self._chain(parts.get("finally", []))
        self.in_cleanup -= 1
        return ways.with_more(cleanup.on or 0)

    def _tree(self, steps: Sequence[Step]) -> _Ways:
        ways = _NOTHING
        for step in steps:
            ways = ways.beside(self.step(step))
        return ways

    def _chain(self, steps: Sequence[Step]) -> _Ways:
        ways = _NOTHING
        for index, step in enumerate(steps):
            its = self.step(step)
            ways = ways.then(its)
            if ways.on is None:
                # The question of an `if` right after the last step is still asked
                # (`core.stop_after`).
                after = steps[index + 1] if index + 1 < len(steps) else None
                asks = self._is_until(step) and after is not None and after.kind in _IFS
                if asks and after is not None and not self._has_stand_in(after):
                    ways = ways.with_more(self._own_prompts(after))
                break
        return ways


def read_steps(
    orch: Mapping[str, Any],
    *,
    root_path: Path,
    runtime: dict[str, Any] | None = None,
    registry: LibraryRegistry | None = None,
    file_cache: dict[Path, bytes] | None = None,
) -> Step:
    """The steps of *orch*, which is the document at *root_path* and has been checked."""
    from ..core.cycle_check import _start
    from ..core.library_ref import build_registry

    registry = registry or build_registry(runtime)
    folder, came_in = _start(root_path, None, registry=registry, runtime=runtime)
    root = Step(_DOCUMENT, orch)
    _Reader(runtime, registry, file_cache).document(orch, root, _Where(folder, came_in, ()))
    return root


class _Where(NamedTuple):
    """Where the ``path:`` of a document leads from, and the files around it."""

    folder: Path | None
    came_in: Path | None
    around: tuple[Path, ...]


@dataclass
class _Reader:
    runtime: dict[str, Any] | None
    registry: LibraryRegistry | None
    file_cache: dict[Path, bytes] | None

    def document(self, orch: Mapping[str, Any], to: Step, where: _Where) -> None:
        to.parts["effects"] = self._steps(orch.get("effects") or orch.get("steps"), to, where)
        to.parts["finally"] = self._steps(orch.get("finally"), to, where)

    def _steps(self, effects: Any, around: Step, where: _Where) -> list[Step]:
        effects = effects if isinstance(effects, list) else ()
        return [self._step(each, around, where) for each in effects if isinstance(each, Mapping)]

    def _step(self, effect: Mapping[str, Any], around: Step, where: _Where) -> Step:
        name = effect.get("name")
        name = name if isinstance(name, str) and name else None
        kind = str(effect.get("type") or "").strip().lower()
        path, state_path = around.path, around.state_path
        if name is not None:
            path = f"{path}.{name}" if path else name
            state_path += f".{name}"
        step = Step(kind, effect, name, path, state_path, is_open=kind == "reflector")
        if kind == "use":
            self._used(step, where)
            return step
        before = step.state_path
        if kind == "loop" and name is not None:
            step.state_path += ".iter_0"
        for part in _PARTS:
            inner = effect.get(part)
            if part == "effects":
                inner = inner or effect.get("steps")
            step.parts[part] = self._steps(inner, step, where)
        step.state_path = before
        return step

    def _used(self, step: Step, where: _Where) -> None:
        from ..core.cycle_check import _parse_inline, follow_use, load_orch

        effect = step.effect
        inline = effect.get("inline")
        if isinstance(inline, str):
            child = _parse_inline(inline)
            # What a tag puts in can be a step, or the end of a quoted text.
            step.is_open = child is None or "{{" in inline
            step.may_lack_steps = _LEAVES_OUT.search(inline) is not None
            if child is not None:
                self._child(child, step, where)
            return
        for kind in ("ref", "path", "orchestration"):
            value = effect.get(kind)
            if not isinstance(value, str) or not value.strip():
                continue
            found = follow_use(
                kind, value.strip(), parent_dir=where.folder, came_in=where.came_in,
                registry=self.registry, runtime=self.runtime,
            )  # fmt: skip
            if found is None or found.outside or found.path in where.around:
                break
            child = load_orch(found.named, file_cache=self.file_cache)
            if not child:
                break
            around = (*where.around, found.path)
            self._child(child, step, _Where(found.path.parent, found.came_in, around))
            return
        # What can't be found or read is another check's to say.
        step.is_open = True

    def _child(self, child: Mapping[str, Any], step: Step, where: _Where) -> None:
        """The flow of a used document is its own."""
        interface = child.get("interface")
        declared = interface.get("outputs") if isinstance(interface, Mapping) else None
        step.has_outputs = bool(step.effect.get("outputs") or declared)
        document = Step(_DOCUMENT, child, None, step.path, step.state_path)
        self.document(child, document, where)
        step.parts["effects"] = [document]


def wrong_place(
    root: Step, path: str, stands_in: set[int], ended: set[int] | None
) -> str | None:
    """What is wrong with *path* in a condition on the state (``state.prime.a.value``), if no
    run has anything there. *stands_in* are the ``id``s of the steps with a stand-in, and
    *ended* those of all that a run can get to."""
    from ..core.document_check import only_close_name

    names = path.split(".")[2:]
    here, so_far = [root], ""
    for name in names:
        if name in _OF_A_NODE:
            return None
        if any(step.kind == "loop" for step in here) and _PASS.fullmatch(name):
            continue
        if any(step.has_open() for step in here):
            return None
        if all(step.has_outputs for step in here):
            return f"{so_far} has outputs, so only its value is in the state"
        if all(id(step) in stands_in for step in here):
            return f"{so_far} has a stand-in, so there is nothing else in it"
        found = [step for each in here for step in each.named(name)]
        if not found:
            known = {step.name for each in here for step in each.right_inside() if step.name}
            meant = only_close_name(name, known | set(_OF_A_NODE))
            before = f"{so_far}." if so_far else ""
            hint = f" — did you mean {before + meant!r}?" if meant is not None else ""
            return f"there is no step {before + name!r}{hint}"
        here, so_far = found, f"{so_far}.{name}" if so_far else name
        if ended is not None and not any(id(step) in ended for step in here):
            return f"the runs end before {so_far!r}"
    return None
