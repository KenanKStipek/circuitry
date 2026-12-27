from __future__ import annotations

from typing import TYPE_CHECKING, Any

if TYPE_CHECKING:
    from .store import Store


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
