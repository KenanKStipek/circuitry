"""Where a run begins that starts from a step of an earlier one (#1106).

``rewind`` takes the saved state of a run and the path of a step in it, and
gives back the state as it was when the run got there, the place in the
document as a cursor (``core.resume.Cursor``), and what is reused. It is pure:
nothing is read, asked or run, and the state that it gets stays as it is.
electricity has the same function (``electricity-vm/src/rewind.rs``), and a
corpus that this one writes compares the two.

An ordinary ``--resume`` asks each node whether it finished. Here the place
alone decides: what stands before the step is reused as it was recorded, also a
step that failed and was passed over, and no question before it is asked again.

The cursor has one level for each container on the way to the step:

- ``{"at": i}`` in a list of effects. ``"done": true`` says that effect *i*
  counts as finished (``--set``). In a ``flow: tree`` group ``"keep"`` names
  the siblings that are reused.
- ``{"branch": "then"}`` in an ``if``, ``{"pass": n}`` in a loop (with
  ``"keep"`` for ``flow: tree``), ``{"child": <sha256>}`` in a ``use``, and
  ``{"iteration": k, "planning": bool}`` in a reflector.
"""

from __future__ import annotations

import copy
import json
from collections.abc import Callable, Collection, Iterable, Mapping, Sequence
from contextlib import suppress
from dataclasses import dataclass, field
from datetime import datetime
from typing import Any, TypeGuard

from .conditional import ConditionalDefinition
from .disabled import DISABLED_META_KEY, is_enabled
from .dynamic import DynamicDefinition, region_effect_names
from .library_ref import same_entry
from .loop import PASS_KEY, LoopDefinition, collection_at
from .reflector import ReflectorDefinition, plan_ended
from .report import ReportDefinition
from .resume import (
    began_again,
    drop_bad_writes,
    effect_completed_ok,
    forget_unnamed_record,
    has_writes,
    has_writes_for,
    is_parallel,
    last_write,
    own_node,
    place_order,
    saved_unnamed_record,
    started_at,
    take_back,
    writes_of,
    written_again,
)
from .scope import scope_ctx
from .tree_passes import (
    begun_passes,
    finished_passes,
    has_finished_passes,
    item_digest,
    passes_with_the_same_items,
)
from .use import UseDefinition

__all__ = [
    "Child",
    "ChildLoader",
    "RewindError",
    "Rewound",
    "kept_library_refs",
    "rewind",
    "still_runs",
    "until_error",
]

_REDACTED = "***REDACTED***"
_TOKEN_FIELDS = (
    "tokens_sent",
    "tokens_received",
    "tokens_cached_in",
    "tokens_cache_write",
)
_SPENT = (*_TOKEN_FIELDS, *(f"{name}_total" for name in _TOKEN_FIELDS), "cost_usd")


class RewindError(ValueError):
    """Why a run can't start from the step that was named, as one sentence."""


class _WrittenOverError(RewindError):
    """The step's value isn't there any more."""


class _StartAtReflectorError(RewindError):
    """The step is in a reflector that can only be started as a whole."""


@dataclass(frozen=True)
class Child:
    """The document that a ``use`` ran, compiled, and what loads its own."""

    root: DynamicDefinition
    sha256: str | None
    load: ChildLoader


#: Gives the child of a ``use`` whose node is the second argument, or the
#: sentence that says why it can't be had.
ChildLoader = Callable[[UseDefinition, Mapping[str, Any]], "Child | str"]


@dataclass(frozen=True)
class Rewound:
    state: dict[str, Any]
    cursor: list[dict[str, Any]]
    reused: dict[str, Any]
    #: The paths of the steps, not of the groups around them, that are reused.
    steps: list[str]
    #: How many effects are reused, counted as ``cof run`` counts those that ran.
    effects: int
    notes: list[str]


@dataclass
class _Names:
    """The steps of a group, with those in its ``if``s and loops without a name,
    write into the same nodes. What is known of them on the way to the step."""

    #: The group's node as it was before it began. In a loop without a name, a group
    #: begins again on what the last pass left in it.
    left: Mapping[str, Any] = field(default_factory=dict)
    #: Those of the steps that come after it, and aren't kept.
    later: set[str] = field(default_factory=set)
    #: The branches that are kept, if the group is a ``flow: tree``.
    kept_branches: frozenset[int] | None = None


@dataclass
class _Walk:
    option: str
    path: str
    now: str
    #: ``from``: the step runs. ``set``: it counts as finished with *value*.
    #: ``edit``: like ``set``, and nothing after it is dropped.
    mode: str
    value: Any = None
    notes: list[str] = field(default_factory=list)
    decisions: list[dict[str, Any]] = field(default_factory=list)
    #: The paths of the step that the run starts from and of those after it. What still
    #: stands there is from an earlier try, pass or run, so it doesn't count as reused. (It
    #: does if a step before them, which has the same name, has left it.)
    runs_again: set[str] = field(default_factory=set)

    def error(self, sentence: str, kind: type[RewindError] = RewindError) -> RewindError:
        return kind(f"{self.option} {self.path}: {sentence}")


def rewind(
    root: DynamicDefinition,
    state: Mapping[str, Any],
    *,
    from_path: str | None = None,
    set_values: Sequence[tuple[str, Any]] = (),
    load_child: ChildLoader,
    now: str,
) -> Rewound:
    """*state* as it was at *from_path*, or after the step of a lone set value.

    Raises ``RewindError`` with one sentence for the person.
    """
    if from_path is None and len(set_values) > 1:
        raise RewindError(
            "More than one --set needs --from, which says where the run begins."
        )
    rewound = copy.deepcopy(dict(state))
    prime = rewound.get(root.name)
    if not isinstance(prime, dict):
        raise RewindError("The saved state has no steps in it.")
    drop_bad_writes(prime)
    notes: list[str] = []
    decisions: list[dict[str, Any]] = []
    runs_again: set[str] = set()
    cursor: list[dict[str, Any]] = []

    def walk(option: str, path: str, mode: str, value: Any = None) -> None:
        nonlocal cursor
        steps = path.split(".")
        here = _Walk(option, path, now, mode, value, notes, decisions, runs_again)
        if steps[0] != root.name or len(steps) < 2 or "" in steps:
            raise here.error(
                f"A step's path begins with '{root.name}.'"
                + _there_are(_reached_names(root.effects, prime, prime), root.name)
            )
        because = _tree_because(root, {})
        if because is not None and mode != "edit":
            raise here.error(
                f"A run can't start in {root.name}, because {because}. Run the document again."
            )
        levels = _in_group(here, root, prime, steps[1:], root.name, load_child) or []
        if mode != "edit":
            cursor = levels

    if from_path is None:
        for path, value in set_values:
            walk("--set", path, "set", value)
    else:
        walk("--from", from_path, "from")
        for path, value in set_values:
            try:
                walk("--set", path, "edit", value)
            except (_WrittenOverError, _StartAtReflectorError):
                raise
            except RewindError:
                # Is it a step at all, and one that the run got to?
                with suppress(_StartAtReflectorError):
                    alone = ((path, value),)
                    rewind(root, state, set_values=alone, load_child=load_child, now=now)
                raise RewindError(
                    f"--set {path}: The run starts at {from_path}, and this step "
                    "comes after it or is it. Set a step before it."
                ) from None
    reused, reused_steps, effects = _what_is_reused(root.name, prime, decisions, runs_again)
    return Rewound(
        state=rewound,
        cursor=cursor,
        reused=reused,
        steps=reused_steps,
        effects=effects,
        notes=notes,
    )


def _has_all_writes(
    walk: _Walk,
    node: dict[str, Any],
    effects: Sequence[Any],
    cleanup: Sequence[Any] = (),
    *,
    prefix: str = "",
    path: str,
) -> None:
    """Raises if the steps of the group at *path* can write a node again, and its *node*
    doesn't say what was there before. What the step read may be gone then."""
    again = written_again(effects, cleanup)
    if has_writes_for(node, effects, cleanup, prefix=prefix) or not again:
        return
    names = ", ".join(f"{path}.{name}" for name in sorted(again))
    raise walk.error(
        f"The run can have written these more than once: {names}. The state doesn't say "
        "what was there before, as it is from an older version or for another document. "
        + ("Start at " + path if "." in path else "Run the document again")
        + "."
    )


def _meta(node: Any) -> dict[str, Any]:
    """*node*'s ``meta``; an empty one is put there if it has none."""
    meta = node.get("meta")
    if not isinstance(meta, dict):
        meta = {}
        node["meta"] = meta
    return meta


def _is_number(value: Any) -> TypeGuard[int]:
    """Whether *value*, which is from the state, can be the number of a pass."""
    return type(value) is int and 0 <= value < 2**32


def _numbers(passes: Any) -> list[int]:
    return [i for i in passes if _is_number(i)] if isinstance(passes, list) else []


def _reopen(node: dict[str, Any], left: Mapping[str, Any]) -> None:
    """A container on the way to the step hasn't finished yet. (*left*: see ``_Names``.)"""
    meta = _meta(node)
    node["value"] = copy.deepcopy(left.get("value"))
    meta["completed_at"] = None
    meta["error"] = None
    meta.pop("finally_error", None)
    meta.pop("child_finished", None)


def _reached_names(
    effects: Iterable[Any], nodes: Mapping[str, Any], holder: Mapping[str, Any], prefix: str = ""
) -> list[str]:
    """The steps that the run got to, since the group began if its *holder* tells."""
    place = f"{prefix}0"
    found: list[str] = []
    for effect in effects:
        for name in sorted(region_effect_names([effect])):
            if name in found or not _was_reached(nodes.get(name)):
                continue
            if last_write(holder, place, name) is not None or not has_writes(holder):
                found.append(name)
    return found


def _was_reached(node: Any) -> bool:
    if not isinstance(node, Mapping):
        return False
    meta = node.get("meta")
    # A reflector has no `created_at`.
    return isinstance(meta, Mapping) and bool(
        meta.get("created_at") or "iterations" in meta
    )


def _there_are(names: Sequence[str], where: str) -> str:
    if not names:
        return f" The run got to no step in {where}."
    return " The run got to: " + ", ".join(f"{where}.{name}" for name in names) + "."


def _in_group(
    walk: _Walk,
    group: DynamicDefinition,
    node: dict[str, Any],
    steps: Sequence[str],
    path: str,
    load: ChildLoader,
    left: Mapping[str, Any] | None = None,
) -> list[dict[str, Any]] | None:
    """The levels in *group*, or None if it starts again as a whole."""
    because = None if walk.mode == "edit" else _tree_because(group, left or {})
    if because is not None:
        _is_there(walk, node, steps, path, left or {})
        _starts_again(walk, path, because)
        return None
    finished = effect_completed_ok(node)
    names = _Names(left=left or {})
    _has_all_writes(walk, node, group.effects, group.finally_effects, path=path)
    if walk.mode != "edit":
        _reopen(node, names.left)
        for name in sorted(region_effect_names(group.finally_effects)):
            if has_writes(node):
                take_back(node, node, "", name, lambda entry: entry["by"] == "finally")
            else:
                _as_left(node, name, names.left)
            if last_write(node, "", name) is None:
                walk.runs_again.add(f"{path}.{name}")
    return _in_effects(
        walk,
        group.effects,
        nodes=node,
        holder=node,
        prefix="",
        steps=steps,
        path=path,
        load=load,
        tree_finished=finished if group.flow == "tree" else None,
        cleanup=group.finally_effects,
        names=names,
    )


def _in_effects(
    walk: _Walk,
    effects: Sequence[Any],
    *,
    nodes: dict[str, Any],
    holder: dict[str, Any],
    prefix: str,
    steps: Sequence[str],
    path: str,
    load: ChildLoader,
    names: _Names,
    tree_finished: bool | None = None,
    cleanup: Sequence[Any] = (),
) -> list[dict[str, Any]]:
    """The step among *effects*, whose nodes are in *nodes* and whose unnamed
    ones are recorded in *holder*'s ``meta.unnamed`` under *prefix*. *names* are
    those of the group that they are in, with an ``if`` or a loop without a name
    around them or not."""
    name = steps[0]
    is_tree = tree_finished is not None
    index = _position(
        walk, effects, nodes, holder, prefix, name, path, cleanup, names, is_tree=is_tree
    )
    effect = effects[index]
    key = f"{prefix}{index}"
    level: dict[str, Any] = {"at": index}
    if walk.mode != "edit":
        if not is_tree:
            others = list(range(index + 1, len(effects)))
        else:
            keep = [
                i
                for i, other in enumerate(effects)
                if i != index
                and (
                    tree_finished
                    or _has_ended(other, _saved(other, nodes, holder, f"{prefix}{i}"))
                )
            ]
            level["keep"] = keep
            names.kept_branches = frozenset(keep)
            others = [i for i in range(len(effects)) if i != index and i not in keep]
        names.later |= region_effect_names([effects[i] for i in others])
        for i in others:
            forget_unnamed_record(holder, f"{prefix}{i}")

    inner = _inside(
        walk,
        effect,
        nodes=nodes,
        holder=holder,
        key=key,
        steps=steps,
        path=path,
        load=load,
        names=names,
    )
    if inner is not None:
        if getattr(effect, "name", None):
            _drop_later(walk, names, nodes, holder, key, name, path)
        return [level, *inner]
    if walk.mode == "from":
        node = nodes.get(name)
        earlier: list[Any] = []
        if isinstance(effect, ReflectorDefinition) and isinstance(node, dict):
            # In a loop without a name it plans in the same node in each
            # pass, and its planner may read what became of the last plan.
            earlier = _plans(node)[: _planning(effect, node).first]
        _drop_later(
            walk, names, nodes, holder, key, name, path, own=region_effect_names([effect])
        )
        if earlier and name not in nodes:
            nodes[name] = {"value": None, "meta": {"iterations": earlier}}
        forget_unnamed_record(holder, key)
        return [level]
    if isinstance(
        effect,
        (DynamicDefinition, ConditionalDefinition, LoopDefinition, ReflectorDefinition),
    ):
        raise walk.error(
            f"{path}.{name} is a group of steps. Only the value of a step can be set."
        )
    _drop_later(walk, names, nodes, holder, key, name, path)
    step = nodes[name]
    meta = _meta(step)
    step["value"] = copy.deepcopy(walk.value)
    meta.pop("disabled", None)
    meta["edited"] = True
    meta["error"] = None
    if not meta.get("completed_at"):
        meta["completed_at"] = walk.now
    level["done"] = True
    return [level]


def _drop_later(
    walk: _Walk,
    names: _Names,
    nodes: dict[str, Any],
    holder: dict[str, Any],
    place: str,
    name: str,
    path: str,
    own: Iterable[str] = (),
) -> None:
    """Take back what was written after the step *name* at *place* had begun, and
    what is its *own*, if it runs again."""
    if walk.mode == "edit":
        return
    own = frozenset(own)
    writes = writes_of(holder, place)
    begun = started_at(holder, writes[name]) if name in writes else None
    branch = place_order(place)[0]

    def is_later(entry: Mapping[str, Any]) -> bool:
        # The branches of a tree don't wait for each other: what another one wrote goes,
        # all of it, if that branch isn't kept.
        if names.kept_branches is not None and place_order(entry["by"])[0] != branch:
            return True
        return begun is not None and bool(entry["n"] >= begun)

    def runs_again(name: str) -> bool:
        """Whether what is there of *name* now isn't from a step before this one."""
        if name not in names.later and name not in own:
            return False
        entry = last_write(holder, place, name)
        if entry is None:
            return True
        by = place_order(entry["by"])
        is_kept = names.kept_branches is not None and by[0] != branch
        return not is_kept and by >= place_order(place)

    for other in sorted(names.later | own | set(writes)):
        if other not in writes:
            if other in names.later or other in own:
                _as_left(nodes, other, names.left)
                walk.runs_again.add(f"{path}.{other}")
            continue
        by = place_order(writes[other]["by"])[0]
        if (other == name and not own) or by in (names.kept_branches or ()):
            continue
        start = begun if names.kept_branches is None or by == branch else None
        if not take_back(holder, nodes, place, other, is_later, start):
            raise walk.error(
                f"What {path}.{other} was when {path}.{name} began isn't in the state any "
                "more. Start at a step after it, or run the document again."
            )
        if runs_again(other):
            walk.runs_again.add(f"{path}.{other}")


def _part(left: Mapping[str, Any], name: str) -> Mapping[str, Any]:
    part = left.get(name)
    return part if isinstance(part, dict) else {}


def _as_left(nodes: dict[str, Any], name: str, left: Mapping[str, Any]) -> None:
    if name in left:
        nodes[name] = copy.deepcopy(left[name])
    else:
        nodes.pop(name, None)


def _position(
    walk: _Walk,
    effects: Sequence[Any],
    nodes: Mapping[str, Any],
    holder: Mapping[str, Any],
    prefix: str,
    name: str,
    path: str,
    cleanup: Sequence[Any],
    names: _Names,
    *,
    is_tree: bool,
) -> int:
    places = [i for i, e in enumerate(effects) if name in region_effect_names([e])]
    reached = _there_are(_reached_names(effects, nodes, holder, prefix), path)
    if not places:
        if name in region_effect_names(cleanup):
            raise walk.error(
                f"{path}.{name} is in a 'finally:', which always runs at the end. "
                "Name a step before it."
            )
        raise walk.error(f"There is no step {name!r} in {path}." + reached)
    places = [i for i in places if is_enabled(effects[i])]
    if not places:
        raise walk.error(f"{path}.{name} is disabled, so it never runs.")
    if not _was_reached(nodes.get(name)):
        raise walk.error(f"The run never got to {path}.{name}." + reached)
    index = places[0]
    entry = last_write(holder, f"{prefix}0", name)
    if entry is not None and entry["by"] == "finally":
        raise _WrittenOverError(
            f"{walk.option} {walk.path}: A step in the 'finally:' of {path} wrote over it."
        )
    if entry is not None and not entry["by"].startswith(prefix):
        entry = None  # The other branch, in an earlier pass.
    if entry is not None:
        index = int(entry["by"][len(prefix) :].partition(".")[0])
    if not is_tree:
        _went_on_to(walk, effects, index, nodes, holder, prefix, name, path, entry)
    if index not in places or (entry is None and has_writes(holder)):
        raise walk.error(f"The run never got to {path}.{name}." + reached)
    return index


def _went_on_to(
    walk: _Walk,
    effects: Sequence[Any],
    index: int,
    nodes: Mapping[str, Any],
    holder: Mapping[str, Any],
    prefix: str,
    name: str,
    path: str,
    entry: Mapping[str, Any] | None,
) -> None:
    """Raises if the run didn't go on from each effect before *index*, or has begun
    one of them again since it got to *name*."""
    for i, effect in enumerate(effects[:index]):
        if not is_enabled(effect):
            continue
        own = getattr(effect, "name", None)
        place = f"{prefix}{i}"
        if own is None:
            saved: Any = _saved(effect, nodes, holder, place)
            if saved is None or saved["meta"] is None:
                continue  # A report, or the state of an older version.
            where = f"the {'if' if isinstance(effect, ConditionalDefinition) else 'loop'} before it"
        else:
            where = f"{path}.{own}"
            other = last_write(holder, place, own)
            if (
                entry is not None
                and other is not None
                and other["n"] > entry["n"]
                and place_order(other["by"]) < place_order(entry["by"])
            ):
                raise walk.error(
                    f"The run didn't get to {path}.{name} again after {where}. Start there."
                )
            saved = own_node(holder, nodes, place, own)
        if not _has_ended(effect, saved):
            raise walk.error(
                f"The run never got to {path}.{name}, because {where} didn't finish. "
                "Start there."
            )


def _has_ended(effect: Any, saved: Any) -> bool:
    """Whether the run went on after *effect*, of which *saved* is left: it finished, or
    its ``on_error`` passed over that it failed."""
    meta = saved.get("meta") if isinstance(saved, Mapping) else None
    if not isinstance(meta, Mapping) or not meta.get("completed_at"):
        return False
    return not meta.get("error") or getattr(effect, "on_error", "fail") != "fail"


def _branch(effect: ConditionalDefinition, branch: Any) -> Sequence[Any]:
    return effect.then_effects if branch == "then" else effect.else_effects


def _got_to(effects: Sequence[Any], meta: Mapping[str, Any] | None) -> Sequence[Any]:
    """Those of an ``if``'s branch that the run got to, if ``--until`` ended it in there.
    What there is of a later one is from before."""
    first_left = (meta or {}).get("next")
    return effects[:first_left] if type(first_left) is int and first_left >= 0 else effects


def _record(effect: Any, holder: Any, key: str) -> dict[str, Any] | None:
    return saved_unnamed_record(
        holder,
        key,
        kind="if" if isinstance(effect, ConditionalDefinition) else "loop",
        steps=region_effect_names([effect]),
    )


def _saved(effect: Any, nodes: Mapping[str, Any], holder: Any, key: str) -> Any:
    name = getattr(effect, "name", None)
    if name:
        return own_node(holder, nodes, key, name)
    if isinstance(effect, (ConditionalDefinition, LoopDefinition)):
        return {"meta": _record(effect, holder, key)}
    return None




def _inside(
    walk: _Walk,
    effect: Any,
    *,
    nodes: dict[str, Any],
    holder: dict[str, Any],
    key: str,
    steps: Sequence[str],
    path: str,
    load: ChildLoader,
    names: _Names,
) -> list[dict[str, Any]] | None:
    """The levels in *effect*, or None if the run begins at (or after) it."""
    named = bool(getattr(effect, "name", None))
    if named and len(steps) == 1:
        return None
    rest = steps[1:] if named else steps
    own = f"{path}.{steps[0]}" if named else path
    left = _left_before(walk, names, holder, key, steps[0], own) if named else {}
    because = None
    if named and walk.mode != "edit":
        if getattr(effect, "resume", None) == "restart":
            because = "it has 'resume: restart'"
        elif isinstance(effect, LoopDefinition) and is_parallel(effect) and left:
            because = _BEGAN_ON_LEFT
    if because is not None:
        _is_there(walk, nodes[steps[0]], rest, own, left)
        _starts_again(walk, own, because)
        return None
    if isinstance(effect, ConditionalDefinition):
        inner = _Names(left=left) if named else names
        return _in_if(walk, effect, nodes, holder, key, rest, own, load, inner)
    if isinstance(effect, LoopDefinition):
        inner = _Names(left=left) if named else names
        return _in_loop(walk, effect, nodes, holder, key, rest, own, load, inner)
    if isinstance(effect, DynamicDefinition):
        return _in_group(walk, effect, nodes[steps[0]], rest, own, load, left)
    if isinstance(effect, UseDefinition):
        return _in_use(walk, effect, nodes[steps[0]], rest, own, load)
    if isinstance(effect, ReflectorDefinition):
        return _in_reflector(walk, effect, nodes[steps[0]], rest, own, load, left)
    raise walk.error(f"{own} is one step, with no steps in it.")


def _left_before(
    walk: _Walk, names: _Names, holder: Any, place: str, name: str, own: str
) -> Mapping[str, Any]:
    """The node of the group *name* at *place*, at the path *own*, as it was before the
    group began."""
    entry = writes_of(holder, place).get(name)
    if entry is None:
        node = names.left.get(name)
    else:
        version: Mapping[str, Any] = next(iter(entry.get("before", ())), {})
        node = version.get("node")
        if "before" in entry and version.get("to") != entry["n"]:
            # A later step had written over the group, and has been taken back since.
            if walk.mode == "edit":
                return {}
            raise walk.error(
                f"What was in {own} when it began isn't in the state any more. Start at a "
                "step after it, or run the document again."
            )
    return node if isinstance(node, dict) else {}


#: A branch of a tree begins with no nodes, and the tree with those that are there.
_BEGAN_ON_LEFT = "its steps run at the same time, and began on what was left there before"


def _tree_because(group: DynamicDefinition, left: Mapping[str, Any]) -> str | None:
    """Why a run can't start in one branch of *group*, or None."""
    if group.flow != "tree":
        return None
    if left:
        return _BEGAN_ON_LEFT
    seen: set[str] = set()
    for effect in group.effects:
        names = region_effect_names([effect])
        for name in sorted(names & seen):  # The node is that of the last branch.
            return (
                "its steps run at the same time, and more than one of its branches "
                f"writes {name!r}"
            )
        seen |= names
    return None


def _is_there(
    walk: _Walk,
    node: Mapping[str, Any],
    steps: Sequence[str],
    own: str,
    left: Mapping[str, Any],
) -> None:
    """Raises if the run got to no such step since the group of *node* began on what was
    *left*. The group starts again as a whole, so nothing else has to be known of it."""
    for step in steps:
        there = [
            name
            for name, inner in sorted(node.items())
            if name not in ("value", "meta")
            and isinstance(inner, Mapping)
            and inner != left.get(name)
        ]
        # A loop also has the last pass once more, and `collected`.
        there = [name for name in there if PASS_KEY.match(name)] or there
        if step not in there:
            raise walk.error(f"There is no step {step!r} in {own}." + _there_are(there, own))
        node, left, own = node[step], _part(left, step), f"{own}.{step}"


def _starts_again(walk: _Walk, own: str, because: str) -> None:
    if walk.mode != "from":
        raise walk.error(
            f"{own} would start again from its first step, because {because}. "
            "Set a step outside of it."
        )
    walk.notes.append(f"{own} starts again from its first step, because {because}.")


def _in_if(
    walk: _Walk,
    effect: ConditionalDefinition,
    nodes: dict[str, Any],
    holder: dict[str, Any],
    key: str,
    steps: Sequence[str],
    own: str,
    load: ChildLoader,
    names: _Names,
) -> list[dict[str, Any]]:
    name = steps[0]
    if effect.name:
        node = nodes[effect.name]
        holder, nodes, prefix = node, node, ""
        branch = _meta(node).get("branch")
    else:
        node = None
        prefix = f"{key}."
        record = _record(effect, holder, key)
        if record is not None:
            branch = record.get("branch")
        else:
            of = [
                b
                for b in ("then", "else")
                if name in region_effect_names(_branch(effect, b))
            ]
            if len(of) != 1:
                raise walk.error(
                    "The state doesn't say which branch of the 'if' ran, and both "
                    f"have a step {name!r}. It is from an older version. Start at a "
                    "step before the 'if'."
                )
            branch = of[0]
    if branch not in ("then", "else"):
        raise walk.error(f"The run took no branch of {own}.")
    effects = _branch(effect, branch)
    other = "else" if branch == "then" else "then"
    if name not in region_effect_names(effects) and name in region_effect_names(
        _branch(effect, other)
    ):
        raise walk.error(
            f"The run took the {branch!r} branch of {own}, and {name!r} is in "
            f"{other!r}."
            + _there_are(_reached_names(effects, nodes, holder, f"{prefix}{branch}."), own)
        )
    if node is not None:
        _has_all_writes(walk, node, effects, prefix=f"{branch}.", path=own)
    else:
        got_to = _got_to(effects, _record(effect, holder, key))
        if name not in region_effect_names(got_to):
            raise walk.error(
                f"The run never got to {own}.{name}."
                + _there_are(_reached_names(got_to, nodes, holder, f"{prefix}{branch}."), own)
            )
    if walk.mode != "edit":
        if node is not None:
            _reopen(node, names.left)
            meta = _meta(node)
            asked = {k: meta.pop(k) for k in _SPENT if k in meta}
            walk.decisions.append(asked)
        else:
            _reopen_record(_record(effect, holder, key))
    return [
        {"branch": branch},
        *_in_effects(
            walk,
            effects,
            nodes=nodes,
            holder=holder,
            prefix=f"{prefix}{branch}.",
            steps=steps,
            path=own,
            load=load,
            names=names,
        ),
    ]


def _reopen_record(record: dict[str, Any] | None) -> None:
    if record is not None:
        record["completed_at"] = None
        record["error"] = None


def _in_loop(
    walk: _Walk,
    effect: LoopDefinition,
    nodes: dict[str, Any],
    holder: dict[str, Any],
    key: str,
    steps: Sequence[str],
    own: str,
    load: ChildLoader,
    names: _Names,
) -> list[dict[str, Any]] | None:
    if not effect.name:
        return _in_unnamed_loop(walk, effect, nodes, holder, key, steps, own, load, names)
    node = nodes[effect.name]
    meta = _meta(node)
    ok = _numbers(meta.get("completed_passes"))
    failed = _numbers(meta.get("failed_passes"))
    match = PASS_KEY.match(steps[0])
    # Without those that are still there from before the loop began.
    passes = sorted(
        n
        for n, name in ((int(m.group(1)), m.group(0)) for m in map(PASS_KEY.match, node) if m)
        if isinstance(node[name], dict)
        and (n in ok or n in failed or node[name] != names.left.get(name))
    )
    if match is None or int(match.group(1)) not in passes:
        raise walk.error(
            f"There is no pass {steps[0]!r} in {own}."
            + _there_are([f"iter_{n}" for n in passes], own)
        )
    left_passes = [int(m.group(1)) for m in map(PASS_KEY.match, names.left) if m is not None]
    n = int(match.group(1))
    tree = is_parallel(effect)
    if not tree:
        ended = {*ok, *(failed if effect.on_error == "continue" else ())}
        behind = next((i for i in range(n) if i not in ended), None)
        if behind is not None:
            raise walk.error(
                f"The run never got to {own}.iter_{n}, because {own}.iter_{behind} "
                "didn't finish. Start there."
            )
    whole_pass = len(steps) == 1
    if whole_pass and walk.mode != "from":
        raise walk.error(f"{own}.{steps[0]} is a pass. Only the value of a step can be set.")
    level: dict[str, Any] = {"pass": n}
    if walk.mode != "edit":
        if tree:
            # A failed pass that `on_error` let the loop go on after has ended, too.
            passed_over = failed if effect.on_error != "fail" else ()
            keep = [i for i in passes if i != n and (i in ok or i in passed_over)]
            level["keep"] = keep
        else:
            keep = [i for i in passes if i < n]
        # A run that ended in here has dropped the passes that were left from before.
        for i in sorted({*passes, *left_passes}):
            if i != n and i not in keep:
                walk.runs_again.add(f"{own}.iter_{i}")
                _as_left(node, f"iter_{i}", names.left)
                forget_unnamed_record(node, f"iter_{i}")
        labels = meta.get("pass_labels")
        if isinstance(labels, list) and not tree:
            del labels[n:]
        meta["completed_passes"] = [i for i in ok if i in keep]
        if has_finished_passes(meta):
            meta["finished_passes"] = [i for i in _numbers(meta["finished_passes"]) if i in keep]
        meta["failed_passes"] = [i for i in failed if i in keep]
        if not meta["failed_passes"]:
            del meta["failed_passes"]
        for spent in _SPENT:
            meta.pop(spent, None)
        _as_left(node, "collected", names.left)
        _reopen(node, names.left)
    elif effect.collect:
        walk.notes.append(f"{own}.collected keeps the values from before the change.")
    left = _part(names.left, f"iter_{n}")
    if whole_pass:
        walk.runs_again.add(f"{own}.iter_{n}")
        node[f"iter_{n}"] = copy.deepcopy(dict(left))
    if walk.mode != "edit":
        _as_left(node, "last", names.left)
        last = names.left.get("last")
        for i in left_passes:
            if last is not None and names.left.get(f"iter_{i}") is last:
                node["last"] = node[f"iter_{i}"]
    if whole_pass:
        forget_unnamed_record(node, f"iter_{n}")
        return [level, {"at": 0}]
    _has_all_writes(walk, node, effect.body, path=f"{own}.iter_{n}")
    return [
        level,
        *_in_effects(
            walk,
            effect.body,
            nodes=node[f"iter_{n}"],
            holder=node,
            prefix=f"iter_{n}.",
            steps=steps[1:],
            path=f"{own}.iter_{n}",
            load=load,
            names=_Names(left=left),
        ),
    ]


def _in_unnamed_loop(
    walk: _Walk,
    effect: LoopDefinition,
    nodes: dict[str, Any],
    holder: dict[str, Any],
    key: str,
    steps: Sequence[str],
    own: str,
    load: ChildLoader,
    names: _Names,
) -> list[dict[str, Any]] | None:
    what = f"the loop without a name in {own}"
    if is_parallel(effect):
        _is_there(walk, nodes, steps, own, {})
        _starts_again(walk, what, "its passes run at the same time")
        if began_again(holder, writes_of(holder, key)[steps[0]]):
            raise walk.error(
                f"The run didn't get to {own}.{steps[0]} again when {what} ran the last "
                "time. Start at a step that it got to then."
            )
        return None
    record = _record(effect, holder, key)
    n = record.get("pass") if record is not None else None
    if record is None or not _is_number(n):
        raise walk.error(
            f"The state doesn't say which pass of {what} was the last. Start at a "
            "step before the loop, or give the loop a name and run it again."
        )
    entry = last_write(holder, key, steps[0])
    if walk.mode != "edit":
        _reopen_record(record)
        passes = record.get("passes")
        record["passes"] = min(passes, n) if _is_number(passes) else 0
        walk.notes.append(
            f"The passes of {what} write over each other. "
            f"The run starts in the last one, pass {n}."
        )
    levels = _in_effects(
        walk,
        effect.body,
        nodes=nodes,
        holder=holder,
        prefix=f"{key}.body.",
        steps=steps,
        path=own,
        load=load,
        names=names,
    )
    began = record.get("n")
    if walk.mode != "edit" and entry and type(began) is int and entry["n"] < began:
        raise walk.error(
            f"The run didn't get to {own}.{steps[0]} again in the last pass of {what}, "
            f"pass {n}. Start at a step that it got to in that pass."
        )
    return [{"pass": n}, *levels]


def _in_use(
    walk: _Walk,
    effect: UseDefinition,
    node: dict[str, Any],
    steps: Sequence[str],
    own: str,
    load: ChildLoader,
) -> list[dict[str, Any]] | None:
    if not any(k not in ("value", "meta") for k in node):
        raise walk.error(
            f"The state has no steps of what {own} ran. With "
            "'runtime.state.record_children: true' a run records them. "
            f"Start at {own}, or run it again with that setting."
        )
    if _failed_before_its_steps(node):
        raise walk.error(f"{own} failed before its first step. Start at {own}.")
    child = load(effect, node)
    if isinstance(child, str):
        raise walk.error(child)
    recorded = _meta(node).get("orchestration_sha256")
    if child.sha256 is not None and child.sha256 != recorded:
        raise walk.error(
            f"What {own} runs has changed since, or depends on values that aren't in "
            f"the state. Start at {own}."
        )
    if walk.mode == "edit":
        walk.notes.append(f"The value of {own} is still the one from before the change.")
    inner = _in_group(walk, child.root, node, steps, own, child.load)
    if inner is None:
        return None
    return [{"child": recorded if child.sha256 is not None else None}, *inner]


def _plans(node: Mapping[str, Any]) -> list[Any]:
    plans = _part(node, "meta").get("iterations")
    return plans if isinstance(plans, list) else []


@dataclass(frozen=True)
class _Planning:
    """Where the last planning of a reflector is on its record. In a loop without
    a name, and after a ``--resume``, the record also has the plans of before."""

    #: The place of iteration 0.
    first: int
    iteration: int
    #: How many plans come before this one.
    records: int


def _asks_again(plan: Mapping[str, Any]) -> bool:
    """Whether the run ended while the planner was asked again for a refused *plan*."""
    got_on = any(plan.get(name) for name in ("error", "stop", "plan_text"))
    return bool(plan.get("repairs")) and not got_on


def _planning(effect: ReflectorDefinition, node: dict[str, Any]) -> _Planning:
    plans = [plan if isinstance(plan, dict) else {} for plan in _plans(node)]
    first = max((n for n, plan in enumerate(plans) if plan.get("i") == 0), default=0)
    error = str(_meta(node).get("error") or "")
    if (
        effect_completed_ok(node.get(effect.inner.name))
        or error.startswith("inner_failed")
        or (plans and _asks_again(plans[-1]))
    ):
        # It has a record. One of an older version may have none.
        last = max(first, len(plans) - 1)
        return _Planning(first=first, iteration=last - first, records=last)
    # The run ended in this planning, which has no record yet.
    iteration = len(plans) - first
    if plans:
        last_plan = plans[-1]
        goes_on = (
            not last_plan.get("error")
            and not last_plan.get("stop")
            and plan_ended(last_plan, node.get(effect.generated_key) or {})
            and iteration < effect.max_iterations
        )
        if not goes_on:
            first, iteration = len(plans), 0
    return _Planning(first=first, iteration=iteration, records=len(plans))


def _has_its_planning(
    walk: _Walk,
    begun: _Planning,
    plan: int | None,
    own: str,
    inner: str,
    left: Mapping[str, Any],
) -> None:
    """Raises if the state has lost what the reflector at *own* had in its *inner* steps when
    the run got to the step in *plan*, or in the last planning if that is None. Each planning
    runs in the same nodes, begins on what is there, and its planner may read that."""
    if plan is not None:
        if begun.iteration > plan:
            raise walk.error(
                f"After plan {plan}, {own} planned again and wrote over what was in "
                f"{own}.{inner}. Start at {own}.",
                _StartAtReflectorError,
            )
    # The plans of before that aren't in what was left are of a run that --resume took up.
    elif begun.iteration > 0 or begun.first > len(_plans(left)):
        raise walk.error(
            f"The last planning of {own} began on what the one before had left in "
            f"{own}.{inner}, and wrote over it. Start at {own}.",
            _StartAtReflectorError,
        )


def _failed_before_its_steps(node: Mapping[str, Any]) -> bool:
    """Whether what the ``use`` of *node* names was refused. The steps that are there are
    then those of an earlier run of it. (Its inputs are noted right before it runs.)"""
    meta = _part(node, "meta")
    return bool(meta.get("error")) and "inputs" in meta and meta["inputs"] is None


def _why_not_in_plan(record: Any, node: Mapping[str, Any], max_effects: int) -> str | None:
    """Why no run can start in the plan of *record*, or None. If it never ran, what stands
    in its place is from another plan."""
    if not isinstance(record, dict):
        return None
    error = str(record.get("error") or "")
    if error.startswith(("invalid_plan", "parse_failed")) or (
        error.startswith("generated_exec_failed") and _failed_before_its_steps(node)
    ):
        return f"was refused and never ran: {error.rstrip('.')}"
    if record.get("stop"):
        what = "said that it was done" if record.get("done") else "has no steps"
        return f"{what}, and never ran"
    plan = record.get("parsed")
    effects = plan.get("effects") if isinstance(plan, dict) else None
    if isinstance(plan, dict) and not effects:
        # Its `steps` would run instead, however many there are.
        return "has no steps, and never ran"
    if isinstance(effects, list) and len(effects) > max_effects:
        return f"has {len(effects)} steps, and max_effects is {max_effects}"
    return None


def _in_reflector(
    walk: _Walk,
    effect: ReflectorDefinition,
    node: dict[str, Any],
    steps: Sequence[str],
    own: str,
    load: ChildLoader,
    left: Mapping[str, Any],
) -> list[dict[str, Any]]:
    plans = _plans(node)
    generated = node.get(effect.generated_key)
    generated = generated if isinstance(generated, dict) else {}
    iterations = [
        int(m.group(1)) for m in (PASS_KEY.match(k) for k in generated) if m is not None
    ]
    inner_node = node.get(effect.inner.name)
    left_plans = _part(left, effect.generated_key)
    begun = _planning(effect, node)

    if steps[0] == effect.inner.name and isinstance(inner_node, dict):
        k, kept_plans = begun.iteration, begun.records
        if len(steps) == 1:
            if walk.mode != "from":
                raise walk.error(
                    f"{own}.{steps[0]} is a group of steps. Only the value of a step "
                    "can be set."
                )
            levels: list[dict[str, Any]] | None = None
        else:
            levels = _in_group(
                walk,
                effect.inner,
                inner_node,
                steps[1:],
                f"{own}.{steps[0]}",
                load,
                _part(left, effect.inner.name),
            )
        if levels is None:
            walk.runs_again.add(f"{own}.{effect.inner.name}")
            _as_left(node, effect.inner.name, left)
        planning = True
    elif steps[0] == effect.generated_key and len(steps) > 1:
        match = PASS_KEY.match(steps[1])
        k = int(match.group(1)) if match else -1
        plan_node = generated.get(steps[1])
        kept_plans = begun.first + k + 1
        record = plans[kept_plans - 1] if k >= 0 and kept_plans <= len(plans) else None
        plan = record.get("parsed") if isinstance(record, dict) else None
        where = f"{own}.{effect.generated_key}"
        if not isinstance(plan_node, dict) or k < 0:
            raise walk.error(
                f"There is no plan {steps[1]!r} in {where}."
                + _there_are([f"iter_{n}" for n in sorted(iterations)], where)
            )
        problem = _why_not_in_plan(record, plan_node, effect.max_effects)
        if problem is not None:
            raise walk.error(
                f"The plan of {where}.{steps[1]} {problem}. Start at {own}.",
                _StartAtReflectorError,
            )
        if not isinstance(plan, dict) or _REDACTED in json.dumps(plan, default=str):
            raise walk.error(
                f"The state doesn't have all of the plan of {where}.{steps[1]}. "
                f"Start at {own}."
            )
        if len(steps) == 2:
            if walk.mode != "from":
                raise walk.error(
                    f"{where}.{steps[1]} is a group of steps. Only the value of a step "
                    "can be set."
                )
            levels = None
        else:
            levels = _in_use(
                walk,
                UseDefinition(
                    name=steps[1],
                    inline_document=copy.deepcopy(plan),
                    force_generated=True,
                    allow_tools=effect.allow_tools,
                ),
                plan_node,
                steps[2:],
                f"{where}.{steps[1]}",
                load,
            )
        if levels is None:
            walk.runs_again.add(f"{where}.{steps[1]}")
            _as_left(generated, steps[1], left_plans)
        planning = False
    else:
        there = [effect.inner.name] if isinstance(inner_node, dict) else []
        there += [f"{effect.generated_key}.iter_{n}" for n in sorted(iterations)]
        raise walk.error(f"There is no step {steps[0]!r} in {own}." + _there_are(there, own))

    if walk.mode != "edit":
        _has_its_planning(walk, begun, None if planning else k, own, effect.inner.name, left)
        del plans[kept_plans:]
        for n in iterations:
            if n > k or (planning and n == k):
                walk.runs_again.add(f"{own}.{effect.generated_key}.iter_{n}")
                _as_left(generated, f"iter_{n}", left_plans)
        _reopen(node, left)
    return [{"iteration": k, "planning": planning}, *(levels or [])]


def _milliseconds(meta: Mapping[str, Any]) -> int:
    try:
        begin = datetime.fromisoformat(str(meta["created_at"]))
        end = datetime.fromisoformat(str(meta["completed_at"]))
        return max(0, round((end - begin).total_seconds() * 1000))
    except (KeyError, ValueError, TypeError):
        return 0


def _what_is_reused(
    root_name: str,
    prime: Mapping[str, Any],
    decisions: Iterable[Mapping[str, Any]],
    runs_again: Collection[str],
) -> tuple[dict[str, Any], list[str], int]:
    """What is reused, with the fields of ``runtime.last_run.totals``, the paths of
    the steps, and the number without a reflector's documents and disabled effects.

    Every node that finished counts, as it does in a run's own totals. The time
    is that of the steps themselves, not of the groups around them. *decisions*
    are what the reused questions of the ``if``s around the step took, and *runs_again*
    are the paths of ``_Walk.runs_again``, which don't count, nor does what is in them.
    """
    from ..cli.events import _effect_totals_fields, _merge_totals_fields

    effects = 0
    counted = 0
    documents: set[str] = set()
    ms = 0
    fields: dict[str, Any] = {}
    steps: list[str] = []

    def visit(node: Mapping[str, Any], path: str) -> bool:
        """True if *node* is or holds an effect that finished."""
        nonlocal effects, counted, ms, fields
        if path in runs_again:
            return False
        meta = node.get("meta")
        if isinstance(meta, Mapping) and isinstance(meta.get("iterations"), list):
            documents.add(f"{path}.inner")
            for key, plans in node.items():
                if isinstance(plans, Mapping) and "meta" not in plans:
                    documents.update(f"{path}.{key}.{plan}" for plan in plans)
        inner = False
        for key, value in node.items():
            if key in ("meta", "value", "collected") or not isinstance(value, Mapping):
                continue
            if key == "last" and isinstance(meta, Mapping) and "completed_passes" in meta:
                continue
            inner = visit(value, f"{path}.{key}") or inner
        if not (isinstance(meta, Mapping) and meta.get("completed_at")):
            return inner
        effects += 1
        counted += path not in documents and not meta.get(DISABLED_META_KEY)
        fields = _merge_totals_fields(fields, _effect_totals_fields(dict(meta)))
        if not inner:
            ms += _milliseconds(meta)
            steps.append(path)
        return True

    for key, node in prime.items():
        if key not in ("meta", "value") and isinstance(node, Mapping):
            visit(node, f"{root_name}.{key}")
    for spent in decisions:
        fields = _merge_totals_fields(fields, _effect_totals_fields(dict(spent)))
    if "cost_usd" in fields:
        fields["cost_usd"] = float(fields["cost_usd"])
    totals = {
        "effects": effects,
        "ms": ms,
        "tokens_sent": fields.pop("tokens_sent", 0),
        "tokens_received": fields.pop("tokens_received", 0),
        **fields,
    }
    return totals, steps, counted


def still_runs(document: Mapping[str, Any], cursor: Sequence[Mapping[str, Any]]) -> dict[str, Any]:
    """*document* without the steps, and the questions, that a run from *cursor*
    reuses. A loop, a ``use`` and a reflector on the way are left whole."""
    key = "effects" if document.get("effects") else "steps"
    return {**document, key: _effects_still_run(document.get(key), cursor)}


def _effects_still_run(effects: Any, cursor: Sequence[Mapping[str, Any]]) -> list[Any]:
    level, rest = cursor[0], cursor[1:]
    left = []
    for i, effect in enumerate(effects if isinstance(effects, list) else []):
        if i == level["at"]:
            if not level.get("done"):
                left.append(_effect_still_runs(effect, rest))
        elif i not in level["keep"] if "keep" in level else i > level["at"]:
            left.append(effect)
    return left


def _effect_still_runs(effect: Any, inside: Sequence[Mapping[str, Any]]) -> Any:
    if not inside or not isinstance(effect, dict):
        return effect
    if "branch" in inside[0]:
        branch = inside[0]["branch"]
        kept = {k: v for k, v in effect.items() if k not in ("if", "then", "else")}
        return {**kept, branch: _effects_still_run(effect.get(branch), inside[1:])}
    if "at" in inside[0]:
        return still_runs(effect, inside)
    return effect


def kept_library_refs(
    entries: Iterable[Any], saved: Any, rewound: Any
) -> list[dict[str, Any]]:
    """Those of ``runtime.library_refs`` that the reused steps have used.

    *saved* and *rewound* are the root's node before and after ``rewind``. A
    ``use`` whose own steps aren't in the state hides which documents they
    used, so while one is reused an entry that no step names is kept.
    """
    before, _ = _library_refs_of(saved)
    after, hidden = _library_refs_of(rewound)
    return [
        entry
        for entry in entries
        if isinstance(entry, dict)
        and (
            any(same_entry(entry, pin) for pin in after)
            or (hidden and not any(same_entry(entry, pin) for pin in before))
        )
    ]


def _library_refs_of(node: Any) -> tuple[list[dict[str, Any]], bool]:
    """The library entries that the steps in *node* name, and whether a ``use``
    that finished is there without its own steps."""
    if not isinstance(node, dict):
        return [], False
    found: list[dict[str, Any]] = []
    meta = node.get("meta")
    children = [
        value
        for key, value in node.items()
        if key not in ("meta", "value", "collected") and isinstance(value, dict)
    ]
    hidden = False
    if isinstance(meta, dict):
        pin = meta.get("library_ref")
        if isinstance(pin, dict):
            found.append(pin)
        hidden = bool(meta.get("orchestration_sha256") and meta.get("completed_at"))
        hidden = hidden and not children
    for child in children:
        inner, inner_hidden = _library_refs_of(child)
        found += inner
        hidden = hidden or inner_hidden
    return found, hidden


def until_error(
    root: DynamicDefinition,
    path: str,
    *,
    cursor: Sequence[Mapping[str, Any]] = (),
    from_path: str | None = None,
    state: Mapping[str, Any],
    resume: bool = False,
    load_child: ChildLoader,
) -> str | None:
    """Why no run can end after the step at *path*, or None.

    *state* is what the run starts with: rewound (*cursor*), or as it was saved
    for an ordinary ``--resume`` (*resume*). What a ``use`` or a reflector will run
    isn't looked at: if there is no such step in it, the run goes to its end and
    says so.
    """
    steps = path.split(".")
    if steps[0] != root.name or len(steps) < 2 or "" in steps:
        return f"--until {path}: A step's path begins with '{root.name}.'"
    prime = state.get(root.name)
    # What isn't reused has no node any more, or one that is open again.
    there = _There(prime, load_child, done=bool(cursor) and _completed_at(state, steps))
    problem = _until_in_effects(
        root.effects, steps[1:], root.name, cursor, there, root.finally_effects
    )
    if problem == _BEFORE:
        problem = (
            f"The run starts at {from_path}, so this step is reused and doesn't run."
        )
    if (
        problem is None
        and resume
        and isinstance(prime, dict)
        and _resume_keeps(
            root.effects,
            prime,
            prime,
            "",
            steps[1:],
            load_child,
            scope=state,
            tree=root.flow == "tree",
        )
    ):
        problem = (
            "This step is finished in the saved state, and --resume doesn't run it "
            "again. Use --from to say where the run begins."
        )
    return None if problem is None else f"--until {path}: {problem}"


def _completed_at(state: Any, steps: Sequence[str]) -> bool:
    for part in (*steps, "meta"):
        state = state.get(part) if isinstance(state, Mapping) else None
    return isinstance(state, Mapping) and bool(state.get("completed_at"))


def _resume_keeps(
    effects: Sequence[Any],
    nodes: Mapping[str, Any],
    holder: Any,
    prefix: str,
    steps: Sequence[str],
    load: ChildLoader,
    *,
    scope: Mapping[str, Any],
    tree: bool = False,
) -> bool:
    """Whether an ordinary ``--resume`` reuses the step: it and all that comes
    before it finished. *scope* is what is around the *effects* to read."""
    scope = scope_ctx(dict(scope), dict(nodes))
    kept = False
    for index, effect in enumerate(effects):
        key = f"{prefix}{index}"
        holds = steps[0] in region_effect_names([effect])
        if not is_enabled(effect) or (tree and not holds):
            continue
        saved = _saved(effect, nodes, holder, key)
        if effect_completed_ok(saved):
            kept = kept or holds
        elif holds:
            return _resume_keeps_inside(
                effect, saved, nodes, holder, key, steps, load, scope
            )
        elif not isinstance(effect, ReportDefinition):
            # What comes after it runs again, also another step of that name.
            return kept and not any(
                steps[0] in region_effect_names([e]) for e in effects[index:] if is_enabled(e)
            )
    return kept


def _resume_keeps_inside(
    effect: Any,
    saved: Any,
    nodes: Mapping[str, Any],
    holder: Any,
    key: str,
    steps: Sequence[str],
    load: ChildLoader,
    scope: Mapping[str, Any],
) -> bool:
    meta = saved.get("meta") if isinstance(saved, dict) else None
    if not isinstance(meta, dict):
        return False
    named = bool(getattr(effect, "name", None))
    rest = steps[1:] if named else steps
    if not rest or getattr(effect, "resume", None) == "restart":
        return False
    if isinstance(effect, ConditionalDefinition):
        branch = meta.get("branch")
        if branch not in ("then", "else"):
            return False
        effects = _got_to(_branch(effect, branch), meta)
        if named:
            return _resume_keeps(effects, saved, saved, f"{branch}.", rest, load, scope=scope)
        return _resume_keeps(
            effects, nodes, holder, f"{key}.{branch}.", rest, load, scope=scope
        )
    if isinstance(effect, DynamicDefinition):
        return _resume_keeps(
            effect.effects,
            saved,
            saved,
            "",
            rest,
            load,
            scope=scope,
            tree=effect.flow == "tree",
        )
    if isinstance(effect, LoopDefinition):
        match = PASS_KEY.match(rest[0])
        if not named or match is None or len(rest) == 1:
            return False
        n = int(match.group(1))
        finished = _numbers(meta.get("completed_passes"))
        body = saved.get(rest[0])
        each = effect.each_def
        items = collection_at(each.in_path, scope)[0] if each else []
        digests = meta.get("item_digests")
        item = items[n : n + 1]
        # A pass runs again if another item is at its place now. In a loop whose passes run in
        # turn, so do all after it.
        if is_parallel(effect):
            finished = sorted(finished_passes(meta))
            is_kept = n in begun_passes(meta) and [meta["item_digests"][n]] == [
                item_digest(i) for i in item
            ]
        else:
            is_kept = {*range(n)} <= {*finished}
            if each and isinstance(digests, list):
                is_kept = is_kept and passes_with_the_same_items(digests, items) > n
        if not isinstance(body, dict) or not is_kept:
            return False
        if each:
            scope = {**scope, each.as_name: item[0] if item else None}
        return n in finished or _resume_keeps(
            effect.body, body, saved, f"{rest[0]}.", rest[1:], load, scope=scope
        )
    if isinstance(effect, UseDefinition):
        child = load(effect, saved)
        if isinstance(child, str) or child.sha256 != meta.get("orchestration_sha256"):
            return False
        tree = child.root.flow == "tree"
        return _resume_keeps(
            child.root.effects,
            saved,
            saved,
            "",
            rest,
            child.load,
            scope={"input": meta.get("inputs")},
            tree=tree,
        )
    return False


_BEFORE = "before"


@dataclass(frozen=True)
class _There:
    """What the state that the run starts with has where ``--until`` is looked for."""

    node: Any
    load: ChildLoader
    #: The step itself finished.
    done: bool

    def inside(self, name: str) -> _There:
        node = self.node.get(name) if isinstance(self.node, Mapping) else None
        return _There(node, self.load, self.done)


def _until_in_effects(
    effects: Sequence[Any],
    steps: Sequence[str],
    path: str,
    cursor: Sequence[Mapping[str, Any]],
    there: _There,
    cleanup: Sequence[Any] = (),
) -> str | None:
    name = steps[0]
    places = [i for i, e in enumerate(effects) if name in region_effect_names([e])]
    if not places:
        if name in region_effect_names(cleanup):
            return (
                f"{path}.{name} is in a 'finally:', which always runs at the end. "
                "Name a step before it."
            )
        names = sorted(region_effect_names(effects))
        listed = ", ".join(f"{path}.{n}" for n in names)
        return f"There is no step {name!r} in {path}. There are: {listed}."
    problem: str | None = None
    for index in places:
        problem = _until_at(effects[index], index, steps, path, cursor, there)
        if problem is None:
            return None
    return problem


def _until_at(
    effect: Any,
    index: int,
    steps: Sequence[str],
    path: str,
    cursor: Sequence[Mapping[str, Any]],
    there: _There,
) -> str | None:
    named = bool(getattr(effect, "name", None))
    own = f"{path}.{steps[0]}" if named else path
    if not is_enabled(effect):
        return f"{path}.{steps[0]} is disabled, so it never runs."
    inside: Sequence[Mapping[str, Any]] = ()
    if cursor:
        level = cursor[0]
        if index == level["at"]:
            if level.get("done"):
                return None if named and len(steps) == 1 else _BEFORE
            inside = cursor[1:]
        elif index in level["keep"] if "keep" in level else index < level["at"]:
            return _BEFORE
    if named and len(steps) == 1:
        return None
    rest = steps[1:] if named else steps
    if named:
        there = there.inside(steps[0])
    if isinstance(effect, DynamicDefinition):
        return _until_in_effects(
            effect.effects, rest, own, inside, there, effect.finally_effects
        )
    if isinstance(effect, ConditionalDefinition):
        if inside:
            branch = inside[0]["branch"]
            if rest[0] not in region_effect_names(_branch(effect, branch)):
                return f"The run is in the {branch!r} branch of {own}, without this step."
            return _until_in_effects(_branch(effect, branch), rest, own, inside[1:], there)
        # Both branches can have a group of this name, and the path fits one of them.
        problem: str | None = None
        for effects in (effect.then_effects, effect.else_effects):
            if rest[0] in region_effect_names(effects):
                problem = _until_in_effects(effects, rest, own, (), there)
                if problem is None:
                    return None
        both = [*effect.then_effects, *effect.else_effects]
        return problem or _until_in_effects(both, rest, own, (), there)
    if isinstance(effect, LoopDefinition):
        here = own
        if named:
            match = PASS_KEY.match(rest[0])
            if match is None or len(rest) == 1:
                return (
                    f"Name a step in a pass of the loop {own}, "
                    f"as in {own}.iter_0.{min(region_effect_names(effect.body))}."
                )
            there = there.inside(rest[0])
            here, rest, n = f"{own}.{rest[0]}", rest[1:], int(match.group(1))
            if inside:
                level = inside[0]
                if n in level["keep"] if "keep" in level else n < level["pass"]:
                    return _BEFORE
                if n != level["pass"]:
                    inside = ()
            return _until_in_effects(effect.body, rest, here, inside[1:], there)
        # It is written in each pass.
        again = _There(there.node, there.load, done=False)
        return _until_in_effects(effect.body, rest, here, (), again)
    if isinstance(effect, UseDefinition):
        # Where the run doesn't start in it, what it will run isn't known yet.
        child = there.load(effect, there.node) if inside else None
        if not isinstance(child, Child):
            return None
        return _until_in_effects(
            child.root.effects,
            rest,
            own,
            inside[1:],
            _There(there.node, child.load, there.done),
            child.root.finally_effects,
        )
    if isinstance(effect, ReflectorDefinition):
        return _BEFORE if there.done else None
    return f"{own} is one step, with no steps in it."
