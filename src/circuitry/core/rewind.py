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
from collections.abc import Callable, Iterable, Mapping, Sequence
from dataclasses import dataclass, field
from datetime import datetime
from typing import Any

from .conditional import ConditionalDefinition
from .disabled import is_enabled
from .dynamic import DynamicDefinition, region_effect_names
from .library_ref import same_entry
from .loop import PASS_KEY, LoopDefinition
from .reflector import ReflectorDefinition, plan_ended
from .report import ReportDefinition
from .resume import (
    effect_completed_ok,
    forget_unnamed_record,
    is_from_earlier_step,
    own_node,
    saved_unnamed_record,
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
    notes: list[str]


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

    def error(self, sentence: str) -> RewindError:
        return RewindError(f"{self.option} {self.path}: {sentence}")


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
    notes: list[str] = []
    decisions: list[dict[str, Any]] = []
    cursor: list[dict[str, Any]] = []

    def walk(option: str, path: str, mode: str, value: Any = None) -> None:
        nonlocal cursor
        steps = path.split(".")
        here = _Walk(option, path, now, mode, value, notes, decisions)
        if steps[0] != root.name or len(steps) < 2 or "" in steps:
            raise here.error(
                f"A step's path begins with '{root.name}.'"
                + _there_are(_reached_names(root.effects, prime), root.name)
            )
        levels = _in_group(
            here, root, prime, steps[1:], root.name, load_child
        )
        if mode != "edit":
            cursor = levels

    if from_path is None:
        for path, value in set_values:
            walk("--set", path, "set", value)
    else:
        for path, value in set_values:
            walk("--set", path, "edit", value)
        walk("--from", from_path, "from")
        for path, _value in set_values:
            if not _is_edited(rewound, path):
                raise RewindError(
                    f"--set {path}: The run starts at {from_path}, and this step "
                    "comes after it or is it. Set a step before it."
                )
    reused, reused_steps = _what_is_reused(root.name, prime, decisions)
    return Rewound(
        state=rewound,
        cursor=cursor,
        reused=reused,
        steps=reused_steps,
        notes=notes,
    )


def _is_edited(state: Mapping[str, Any], path: str) -> bool:
    node: Any = state
    for part in path.split("."):
        node = node.get(part) if isinstance(node, Mapping) else None
    meta = node.get("meta") if isinstance(node, Mapping) else None
    return isinstance(meta, Mapping) and meta.get("edited") is True


def _meta(node: Any) -> dict[str, Any]:
    """*node*'s ``meta``; an empty one is put there if it has none."""
    meta = node.get("meta")
    if not isinstance(meta, dict):
        meta = {}
        node["meta"] = meta
    return meta


def _reopen(node: dict[str, Any]) -> None:
    """A container on the way to the step hasn't finished yet."""
    meta = _meta(node)
    node["value"] = None
    meta["completed_at"] = None
    meta["error"] = None
    meta.pop("finally_error", None)


def _reached_names(effects: Iterable[Any], nodes: Mapping[str, Any]) -> list[str]:
    found: list[str] = []
    for effect in effects:
        for name in sorted(region_effect_names([effect])):
            if _was_reached(nodes.get(name)) and name not in found:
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
) -> list[dict[str, Any]]:
    finished = effect_completed_ok(node)
    if walk.mode != "edit":
        _reopen(node)
        cleanup = region_effect_names(group.finally_effects)
        for name in cleanup - region_effect_names(group.effects):
            node.pop(name, None)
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
    tree_finished: bool | None = None,
    cleanup: Sequence[Any] = (),
    in_unnamed: bool = False,
) -> list[dict[str, Any]]:
    """The step among *effects*, whose nodes are in *nodes* and whose unnamed
    ones are recorded in *holder*'s ``meta.unnamed`` under *prefix*. *in_unnamed*:
    they are those of an ``if`` or a loop without a name."""
    name = steps[0]
    index = _position(
        walk, effects, nodes, holder, prefix, name, path, cleanup, in_unnamed
    )
    effect = effects[index]
    key = f"{prefix}{index}"
    level: dict[str, Any] = {"at": index}
    if walk.mode != "edit" and not getattr(effect, "name", None):
        for inner_name in region_effect_names([effect]):
            own_node(nodes, inner_name)

    if walk.mode != "edit":
        if tree_finished is None:
            others = list(range(index + 1, len(effects)))
        else:
            keep = [
                i
                for i, other in enumerate(effects)
                if i != index
                and (
                    tree_finished
                    or effect_completed_ok(_saved(other, nodes, holder, f"{prefix}{i}"))
                )
            ]
            level["keep"] = keep
            others = [i for i in range(len(effects)) if i != index and i not in keep]
        kept = region_effect_names(
            [e for i, e in enumerate(effects) if i not in set(others)]
        )
        for i in others:
            for dropped in region_effect_names([effects[i]]) - kept:
                nodes.pop(dropped, None)
            forget_unnamed_record(holder, f"{prefix}{i}")

    def anew() -> list[dict[str, Any]]:
        before = region_effect_names(
            [e for i, e in enumerate(effects) if i != index]
        )
        for dropped in region_effect_names([effect]) - before:
            node = nodes.pop(dropped, None)
            if isinstance(effect, ReflectorDefinition) and isinstance(node, dict):
                # In a loop without a name it plans in the same node in each
                # pass, and its planner may read what became of the last plan.
                earlier = _plans(node)[: _planning(effect, node).first]
                if earlier:
                    nodes[dropped] = {"value": None, "meta": {"iterations": earlier}}
        forget_unnamed_record(holder, key)
        return [level]

    inner = _inside(
        walk,
        effect,
        nodes=nodes,
        holder=holder,
        key=key,
        steps=steps,
        path=path,
        load=load,
    )
    if inner is not None:
        return [level, *inner]
    if walk.mode == "from":
        return anew()
    if isinstance(
        effect,
        (DynamicDefinition, ConditionalDefinition, LoopDefinition, ReflectorDefinition),
    ):
        raise walk.error(
            f"{path}.{name} is a group of steps. Only the value of a step can be set."
        )
    step = nodes[name]
    meta = _meta(step)
    step["value"] = copy.deepcopy(walk.value)
    meta["edited"] = True
    meta["error"] = None
    if not meta.get("completed_at"):
        meta["completed_at"] = walk.now
    level["done"] = True
    return [level]


def _position(
    walk: _Walk,
    effects: Sequence[Any],
    nodes: Mapping[str, Any],
    holder: Mapping[str, Any],
    prefix: str,
    name: str,
    path: str,
    cleanup: Sequence[Any],
    in_unnamed: bool,
) -> int:
    places = [i for i, e in enumerate(effects) if name in region_effect_names([e])]
    reached = _there_are(_reached_names(effects, nodes), path)
    if not places:
        if name in region_effect_names(cleanup):
            raise walk.error(
                f"{path}.{name} is in a 'finally:', which always runs at the end. "
                "Name a step before it."
            )
        raise walk.error(f"There is no step {name!r} in {path}." + reached)
    for index in reversed(places):
        effect = effects[index]
        if not is_enabled(effect):
            continue
        if getattr(effect, "name", None) and (
            (not in_unnamed and is_from_earlier_step(nodes.get(name)))
            or any(
                _run_ended_in(effects[i], _record(effects[i], holder, f"{prefix}{i}"))
                for i in places
                if i < index
            )
        ):
            # An earlier step has the same name, and the run got only to that one.
            continue
        if _was_reached(nodes.get(name)) and _ran_it(
            effect, nodes, holder, f"{prefix}{index}", name
        ):
            return index
    if not any(is_enabled(effects[i]) for i in places):
        raise walk.error(f"{path}.{name} is disabled, so it never runs.")
    raise walk.error(f"The run never got to {path}.{name}." + reached)


def _ran_it(
    effect: Any, nodes: Mapping[str, Any], holder: Any, key: str, name: str
) -> bool:
    """False if *effect* is an unnamed ``if`` that is known to have taken
    another branch than the one that *name* is in, or to have ended before it."""
    if getattr(effect, "name", None) or not isinstance(effect, ConditionalDefinition):
        return True
    record = _record(effect, holder, key)
    if record is None:
        return True
    branch = record.get("branch")
    return branch in ("then", "else") and name in region_effect_names(
        _branch(effect, branch)[: record.get("next")]
    )


def _branch(effect: ConditionalDefinition, branch: Any) -> Sequence[Any]:
    return effect.then_effects if branch == "then" else effect.else_effects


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
        return nodes.get(name)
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
) -> list[dict[str, Any]] | None:
    """The levels in *effect*, or None if the run begins at (or after) it."""
    named = bool(getattr(effect, "name", None))
    if named and len(steps) == 1:
        return None
    rest = steps[1:] if named else steps
    own = f"{path}.{steps[0]}" if named else path
    if isinstance(effect, ConditionalDefinition):
        return _in_if(walk, effect, nodes, holder, key, rest, own, load)
    if isinstance(effect, LoopDefinition):
        return _in_loop(walk, effect, nodes, holder, key, rest, own, load)
    if (
        isinstance(effect, (DynamicDefinition, UseDefinition))
        and effect.resume == "restart"
        and walk.mode != "edit"
    ):
        _starts_again(walk, own, "it has 'resume: restart'")
        return None
    if isinstance(effect, DynamicDefinition):
        return _in_group(walk, effect, nodes[steps[0]], rest, own, load)
    if isinstance(effect, UseDefinition):
        return _in_use(walk, effect, nodes[steps[0]], rest, own, load)
    if isinstance(effect, ReflectorDefinition):
        return _in_reflector(walk, effect, nodes[steps[0]], rest, own, load)
    raise walk.error(f"{own} is one step, with no steps in it.")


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
            f"{other!r}." + _there_are(_reached_names(effects, nodes), own)
        )
    if walk.mode != "edit":
        if node is not None:
            _reopen(node)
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
            in_unnamed=node is None,
        ),
    ]


def _run_ended_in(effect: Any, record: Mapping[str, Any] | None) -> bool:
    """Whether the run ended in *effect*, an unnamed ``if`` or loop with this
    *record*. It may have passed over an error if its ``on_error`` says so."""
    if record is None:
        return False
    failed = bool(record.get("error")) and effect.on_error == "fail"
    return failed or not record.get("completed_at")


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
) -> list[dict[str, Any]] | None:
    if not effect.name:
        return _in_unnamed_loop(walk, effect, nodes, holder, key, steps, own, load)
    node = nodes[effect.name]
    match = PASS_KEY.match(steps[0])
    passes = sorted(
        int(m.group(1))
        for m in (PASS_KEY.match(k) for k in node)
        if m is not None and isinstance(node[m.group(0)], dict)
    )
    if match is None or int(match.group(1)) not in passes:
        raise walk.error(
            f"There is no pass {steps[0]!r} in {own}."
            + _there_are([f"iter_{n}" for n in passes], own)
        )
    n = int(match.group(1))
    whole_pass = len(steps) == 1
    if whole_pass and walk.mode != "from":
        raise walk.error(f"{own}.{steps[0]} is a pass. Only the value of a step can be set.")
    meta = _meta(node)
    level: dict[str, Any] = {"pass": n}
    tree = effect.flow == "tree" and effect.each_def is not None
    if walk.mode != "edit":
        ok = [i for i in meta.get("completed_passes") or [] if isinstance(i, int)]
        failed = [i for i in meta.get("failed_passes") or [] if isinstance(i, int)]
        if tree:
            finished = effect_completed_ok(node)
            keep = [i for i in passes if i != n and (i in ok or (finished and i in failed))]
            level["keep"] = keep
        else:
            keep = [i for i in passes if i < n]
        for i in passes:
            if i != n and i not in keep:
                node.pop(f"iter_{i}", None)
                forget_unnamed_record(node, f"iter_{i}")
        labels = meta.get("pass_labels")
        if isinstance(labels, list) and not tree:
            del labels[n:]
        meta["completed_passes"] = [i for i in ok if i in keep]
        meta["failed_passes"] = [i for i in failed if i in keep]
        if not meta["failed_passes"]:
            del meta["failed_passes"]
        for spent in _SPENT:
            meta.pop(spent, None)
        node.pop("last", None)
        node.pop("collected", None)
        _reopen(node)
    elif effect.collect:
        walk.notes.append(f"{own}.collected keeps the values from before the change.")
    if whole_pass:
        node[f"iter_{n}"] = {}
        forget_unnamed_record(node, f"iter_{n}")
        return [level, {"at": 0}]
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
) -> list[dict[str, Any]] | None:
    what = f"the loop without a name in {own}"
    if effect.flow == "tree" and effect.each_def is not None:
        _starts_again(walk, what, "its passes run at the same time")
        return None
    record = _record(effect, holder, key)
    n = record.get("pass") if record is not None else None
    if record is None or not isinstance(n, int):
        raise walk.error(
            f"The state doesn't say which pass of {what} was the last. Start at a "
            "step before the loop, or give the loop a name and run it again."
        )
    if walk.mode != "edit":
        _reopen_record(record)
        if record.get("passes", 0) > n:
            record["passes"] = n
        walk.notes.append(
            f"The passes of {what} write over each other. "
            f"The run starts in the last one, pass {n}."
        )
    return [
        {"pass": n},
        *_in_effects(
            walk,
            effect.body,
            nodes=nodes,
            holder=holder,
            prefix=f"{key}.body.",
            steps=steps,
            path=own,
            load=load,
            in_unnamed=True,
        ),
    ]


def _in_use(
    walk: _Walk,
    effect: UseDefinition,
    node: dict[str, Any],
    steps: Sequence[str],
    own: str,
    load: ChildLoader,
) -> list[dict[str, Any]]:
    if not any(k not in ("value", "meta") for k in node):
        raise walk.error(
            f"The state has no steps of what {own} ran. With "
            "'runtime.state.record_children: true' a run records them. "
            f"Start at {own}, or run it again with that setting."
        )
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
    return [
        {"child": recorded if child.sha256 is not None else None},
        *_in_group(walk, child.root, node, steps, own, child.load),
    ]


def _plans(node: dict[str, Any]) -> list[Any]:
    plans = _meta(node).get("iterations")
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


def _planning(effect: ReflectorDefinition, node: dict[str, Any]) -> _Planning:
    plans = [plan if isinstance(plan, dict) else {} for plan in _plans(node)]
    first = max((n for n, plan in enumerate(plans) if plan.get("i") == 0), default=0)
    error = str(_meta(node).get("error") or "")
    if effect_completed_ok(node.get(effect.inner.name)) or error.startswith("inner_failed"):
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


def _in_reflector(
    walk: _Walk,
    effect: ReflectorDefinition,
    node: dict[str, Any],
    steps: Sequence[str],
    own: str,
    load: ChildLoader,
) -> list[dict[str, Any]]:
    plans = _plans(node)
    generated = node.get(effect.generated_key)
    generated = generated if isinstance(generated, dict) else {}
    iterations = [
        int(m.group(1)) for m in (PASS_KEY.match(k) for k in generated) if m is not None
    ]
    inner_node = node.get(effect.inner.name)

    if steps[0] == effect.inner.name and isinstance(inner_node, dict):
        begun = _planning(effect, node)
        k, kept_plans = begun.iteration, begun.records
        if len(steps) == 1:
            if walk.mode != "from":
                raise walk.error(
                    f"{own}.{steps[0]} is a group of steps. Only the value of a step "
                    "can be set."
                )
            node.pop(effect.inner.name)
            levels: list[dict[str, Any]] = []
        else:
            levels = _in_group(
                walk, effect.inner, inner_node, steps[1:], f"{own}.{steps[0]}", load
            )
        planning = True
    elif steps[0] == effect.generated_key and len(steps) > 1:
        match = PASS_KEY.match(steps[1])
        k = int(match.group(1)) if match else -1
        plan_node = generated.get(steps[1])
        kept_plans = _planning(effect, node).first + k + 1
        record = plans[kept_plans - 1] if k >= 0 and kept_plans <= len(plans) else None
        plan = record.get("parsed") if isinstance(record, dict) else None
        where = f"{own}.{effect.generated_key}"
        if not isinstance(plan_node, dict) or k < 0:
            raise walk.error(
                f"There is no plan {steps[1]!r} in {where}."
                + _there_are([f"iter_{n}" for n in sorted(iterations)], where)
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
            generated.pop(steps[1])
            levels = []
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
        planning = False
    else:
        there = [effect.inner.name] if isinstance(inner_node, dict) else []
        there += [f"{effect.generated_key}.iter_{n}" for n in sorted(iterations)]
        raise walk.error(f"There is no step {steps[0]!r} in {own}." + _there_are(there, own))

    if walk.mode != "edit":
        del plans[kept_plans:]
        for n in iterations:
            if n > k or (planning and n == k):
                generated.pop(f"iter_{n}", None)
        _reopen(node)
    return [{"iteration": k, "planning": planning}, *levels]


def _milliseconds(meta: Mapping[str, Any]) -> int:
    try:
        begin = datetime.fromisoformat(str(meta["created_at"]))
        end = datetime.fromisoformat(str(meta["completed_at"]))
        return max(0, round((end - begin).total_seconds() * 1000))
    except (KeyError, ValueError, TypeError):
        return 0


def _what_is_reused(
    root_name: str, prime: Mapping[str, Any], decisions: Iterable[Mapping[str, Any]]
) -> tuple[dict[str, Any], list[str]]:
    """What is reused, with the fields of ``runtime.last_run.totals``, and the
    paths of the steps.

    Every node that finished counts, as it does in a run's own totals. The time
    is that of the steps themselves, not of the groups around them. *decisions*
    are what the reused questions of the ``if``s around the step took.
    """
    from ..cli.events import _effect_totals_fields, _merge_totals_fields

    effects = 0
    ms = 0
    fields: dict[str, Any] = {}
    steps: list[str] = []

    def visit(node: Mapping[str, Any], path: str) -> bool:
        """True if *node* is or holds an effect that finished."""
        nonlocal effects, ms, fields
        meta = node.get("meta")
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
    return totals, steps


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
    done = bool(cursor) and _completed_at(state, steps)
    problem = _until_in_effects(
        root.effects, steps[1:], root.name, cursor, root.finally_effects, done=done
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
            root.effects, prime, prime, "", steps[1:], load_child, tree=root.flow == "tree"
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
    tree: bool = False,
) -> bool:
    """Whether an ordinary ``--resume`` reuses the step: it and all that comes
    before it finished."""
    for index, effect in enumerate(effects):
        key = f"{prefix}{index}"
        holds = steps[0] in region_effect_names([effect])
        if not is_enabled(effect) or (tree and not holds):
            continue
        saved = _saved(effect, nodes, holder, key)
        if effect_completed_ok(saved):
            if holds:
                return True
        elif holds:
            return _resume_keeps_inside(
                effect, saved, nodes, holder, key, steps, load
            )
        elif not isinstance(effect, ReportDefinition):
            return False
    return False


def _resume_keeps_inside(
    effect: Any,
    saved: Any,
    nodes: Mapping[str, Any],
    holder: Any,
    key: str,
    steps: Sequence[str],
    load: ChildLoader,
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
        effects = _branch(effect, branch)[: meta.get("next")]
        if named:
            return _resume_keeps(effects, saved, saved, f"{branch}.", rest, load)
        return _resume_keeps(effects, nodes, holder, f"{key}.{branch}.", rest, load)
    if isinstance(effect, DynamicDefinition):
        return _resume_keeps(
            effect.effects, saved, saved, "", rest, load, tree=effect.flow == "tree"
        )
    if isinstance(effect, LoopDefinition):
        match = PASS_KEY.match(rest[0])
        if not named or match is None or len(rest) == 1 or effect.flow == "tree":
            return False
        n = int(match.group(1))
        finished = meta.get("completed_passes") or []
        body = saved.get(rest[0])
        if not isinstance(body, dict) or any(i not in finished for i in range(n)):
            return False
        return n in finished or _resume_keeps(
            effect.body, body, saved, f"{rest[0]}.", rest[1:], load
        )
    if isinstance(effect, UseDefinition):
        child = load(effect, saved)
        if isinstance(child, str) or child.sha256 != meta.get("orchestration_sha256"):
            return False
        tree = child.root.flow == "tree"
        return _resume_keeps(
            child.root.effects, saved, saved, "", rest, child.load, tree=tree
        )
    return False


_BEFORE = "before"


def _until_in_effects(
    effects: Sequence[Any],
    steps: Sequence[str],
    path: str,
    cursor: Sequence[Mapping[str, Any]],
    cleanup: Sequence[Any] = (),
    *,
    done: bool,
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
        there = ", ".join(f"{path}.{n}" for n in names)
        return f"There is no step {name!r} in {path}. There are: {there}."
    problem: str | None = None
    for index in places:
        problem = _until_at(effects[index], index, steps, path, cursor, done)
        if problem is None:
            return None
    return problem


def _until_at(
    effect: Any,
    index: int,
    steps: Sequence[str],
    path: str,
    cursor: Sequence[Mapping[str, Any]],
    done: bool,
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
    if isinstance(effect, DynamicDefinition):
        return _until_in_effects(
            effect.effects, rest, own, inside, effect.finally_effects, done=done
        )
    if isinstance(effect, ConditionalDefinition):
        if inside:
            branch = inside[0]["branch"]
            if rest[0] not in region_effect_names(_branch(effect, branch)):
                return f"The run is in the {branch!r} branch of {own}, without this step."
            return _until_in_effects(_branch(effect, branch), rest, own, inside[1:], done=done)
        for effects in (effect.then_effects, effect.else_effects):
            if rest[0] in region_effect_names(effects):
                return _until_in_effects(effects, rest, own, (), done=done)
        return _until_in_effects([*effect.then_effects, *effect.else_effects], rest, own, (), done=done)
    if isinstance(effect, LoopDefinition):
        here = own
        if named:
            match = PASS_KEY.match(rest[0])
            if match is None or len(rest) == 1:
                return (
                    f"Name a step in a pass of the loop {own}, "
                    f"as in {own}.iter_0.{min(region_effect_names(effect.body))}."
                )
            here, rest, n = f"{own}.{rest[0]}", rest[1:], int(match.group(1))
            if inside:
                level = inside[0]
                if n in level["keep"] if "keep" in level else n < level["pass"]:
                    return _BEFORE
                if n != level["pass"]:
                    inside = ()
            return _until_in_effects(effect.body, rest, here, inside[1:], done=done)
        return _until_in_effects(effect.body, rest, here, (), done=False)
    if isinstance(effect, (UseDefinition, ReflectorDefinition)):
        return _BEFORE if done else None
    return f"{own} is one step, with no steps in it."
