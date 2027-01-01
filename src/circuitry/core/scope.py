from __future__ import annotations

import threading
from collections.abc import Collection, Mapping
from typing import TYPE_CHECKING, Any

if TYPE_CHECKING:
    from .store import Store

#: What a ``meta`` has of the steps in its group: one entry for each that has no name, and one
#: for each node that can be written again (``core.resume``).
_NOTES_OF_STEPS = ("unnamed", "writes")


class SeenFromBranches:
    """What steps that run at the same time read of the containers around them (#1293).

    A branch writes into a store of its own. Only the ``meta`` of the containers around it
    changes while it runs: each branch notes there what it did, and a loop its progress.
    Python stops whoever goes through a mapping that grows meanwhile, as an expression, a
    template or a tool does with the state. So a branch reads copies of these containers,
    and shares all that is in them, which nobody writes to. That costs the same however
    much the state holds.

    *path* is the full one of the innermost container around (``effect_identity.call_path``):
    ``Store.own_path`` begins at the branch, and leaves out what is around that.

    Whatever adds something to these notes or takes it away holds *lock*, the store's.
    """

    def __init__(self, lock: threading.RLock, path: str) -> None:
        self._lock = lock
        # A pass, and a document of its own, call the outermost one "prime".
        self._names = {"prime", *path.split(".")}
        self._notes_of_steps: dict[int, dict[str, Any]] = {}

    def now(self, ctx: dict[str, Any]) -> dict[str, Any]:
        """*ctx* with the containers as they are now. The notes of their steps stay as they
        were the first time, or many passes would copy those of all the others."""
        with self._lock:
            return self._with_copies(ctx)

    def _with_copies(self, node: dict[str, Any]) -> dict[str, Any]:
        node = dict(node)
        for name in self._names:
            inner = node.get(name)
            if isinstance(inner, dict):
                inner = node[name] = self._with_copies(inner)
                if isinstance(meta := inner.get("meta"), dict):
                    inner["meta"] = self._copy_of_meta(meta)
        return node

    def _copy_of_meta(self, meta: dict[str, Any]) -> dict[str, Any]:
        notes = self._notes_of_steps.get(id(meta))
        if notes is None:
            notes = self._notes_of_steps[id(meta)] = {
                key: {step: _copy(note) for step, note in meta[key].items()}
                for key in _NOTES_OF_STEPS
                if isinstance(meta.get(key), dict)
            }
        return {
            key: notes[key] if key in notes else _copy(value)
            for key, value in meta.items()
            if key in notes or key not in _NOTES_OF_STEPS
        }


def _copy(value: Any) -> Any:
    return value.copy() if isinstance(value, (dict, list)) else value


def scope_ctx(ctx: dict[str, Any], local: dict[str, Any]) -> dict[str, Any]:
    """Layer a container's own writes over the context its children render against.

    A step reading the step before it — inside a loop iteration or an ``if``
    branch — is a *within-container* reference, and it resolves through a
    scope chain: the container's own writes so far first, then the enclosing
    scope, then root state. The overlay lands in two places so both taught
    spellings mean the same node:

    * top level, for the bare ``{{step.value}}`` form
    * inside ``prime``, for the canonical ``{{prime.step.value}}`` form (and
      its CEL twin ``state.prime.step.value``)

    Shallow by design. Nested nodes stay shared by reference, so every path
    that already resolved against the enclosing scope — ``{{prime.<dynamic>.
    <name>.value}}``, a loop's own ``prime.<loop>.iter_<N>`` subtree, root
    inputs — keeps resolving. Only the container's own names are shadowed.
    """
    if not local:
        return ctx
    merged = {**ctx, **local}
    parent = ctx.get("prime")
    merged["prime"] = {**parent, **local} if isinstance(parent, dict) else dict(local)
    return merged


def local_writes(
    state: dict[str, Any], baseline: frozenset[str], own_names: frozenset[str]
) -> dict[str, Any]:
    """The nodes written into *state* since *baseline*.

    A name already present in *baseline* still counts as local if it is one
    of *own_names* — a step that shadows an enclosing name of the same spelling
    keeps its slot: inside the container, that name means the container's own
    step, not the pre-existing one.
    """
    return {
        key: value
        for key, value in state.items()
        if key not in baseline or key in own_names
    }


def enter_container(
    ctx: dict[str, Any],
    *,
    store: Store,
    name: str,
    node: dict[str, Any],
    in_body: bool,
) -> dict[str, Any]:
    """What the steps in a container that starts now read: *ctx* with the
    container's live *node* at its full path (#1095).

    Mostly it is there already. It isn't when ``prime`` is a copy that an
    ``if`` branch or a loop pass made before the container existed, or when
    the container is in a branch of a tree, whose writes nobody sees before
    the tree is done. Then only the dicts on the way to it are copied.

    *in_body*: the container stands directly in an ``if`` branch or in a loop's
    body, where the steps after it read it as ``prime.<name>``. So do the
    steps in it, unless that is the name of the outermost container around.
    """
    names = store.scope_names
    if in_body and names[1:2] != (name,):
        ctx = place_node(ctx, ("prime", name), node)
    return place_node(ctx, (*names, name), node)


def step_ctx(
    ctx: dict[str, Any], *, store: Store, local: dict[str, Any]
) -> dict[str, Any]:
    """:func:`scope_ctx`, with the writes also at the full path of the
    container that they are in. An unnamed ``if`` or loop writes into the
    container around it, and in a branch of a tree that isn't in *ctx*."""
    ctx = scope_ctx(ctx, local)
    if len(store.scope_names) < 2:
        return ctx
    return with_own_writes(ctx, store=store, local=local)


def with_own_writes(
    ctx: dict[str, Any], *, store: Store, local: dict[str, Any]
) -> dict[str, Any]:
    """*ctx* with the *local* writes at *store*'s own full path, if its node
    isn't there anyway."""
    names = store.scope_names
    if not local or not names:
        return ctx
    node = _node_at(ctx, names)
    if node is store.state:
        return ctx
    around = node if isinstance(node, dict) else {}
    return place_node(ctx, names, {**around, **local})


def with_other_nodes(
    ctx: dict[str, Any], names: Collection[str], others: Mapping[str, tuple[Collection[Any], Any]]
) -> dict[str, Any]:
    """*ctx* with other nodes: *others* has, by name, the ones that can stand there and what takes
    their place, or None for nothing. Nodes that are equal count as the same, because a branch of
    a tree goes on with copies of those that *ctx* has. A step finds a node at several paths, so
    this looks in all containers called one of *names*. Copies only what changes."""
    changed: dict[str, Any] = {}
    for name in names:
        inner = ctx.get(name)
        if isinstance(inner, dict) and name not in others:
            new = with_other_nodes(inner, names, others)
            if new is not inner:
                changed[name] = new
    for name, (there, new) in others.items():
        if name in ctx and ctx[name] in there:
            changed[name] = new
    if not changed:
        return ctx
    return {k: v for k, v in {**ctx, **changed}.items() if k not in changed or v is not None}


def _node_at(ctx: dict[str, Any], names: tuple[str, ...]) -> Any:
    node: Any = ctx
    for name in names:
        node = node.get(name) if isinstance(node, dict) else None
    return node


def place_node(
    ctx: dict[str, Any], names: tuple[str, ...], node: dict[str, Any]
) -> dict[str, Any]:
    """*ctx* with *node* at the path *names*. Copies the dicts on the way,
    and nothing if *node* is there already."""
    if _node_at(ctx, names) is node:
        return ctx
    head, rest = names[0], names[1:]
    if not rest:
        return {**ctx, head: node}
    inner = ctx.get(head)
    return {**ctx, head: place_node(inner if isinstance(inner, dict) else {}, rest, node)}
