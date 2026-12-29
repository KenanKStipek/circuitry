"""Disabled-effect semantics.

An effect carries ``enabled: bool`` on its ``*Definition``. The flag is set by
a profile's per-effect map (``effects.<path>.enabled: false``) via
``compiler.apply_effect_overrides``; orchestration YAML itself never sets it,
so a run without ``--profile`` behaves exactly as before.

A disabled effect is **not executed**. In its place the runtime writes a
uniform skip node::

    {"value": None, "meta": {"disabled": True, "created_at": ..., "completed_at": ...}}

which deliberately mirrors the shape ``on_error: skip`` leaves behind, so
downstream template/CEL handling is uniform. ``fire_effect_start`` /
``fire_effect_complete`` still fire for the node — observability sees the
skip rather than a gap.

Disabling a container (dynamic/loop/conditional/reflector) disables its whole
subtree: the container node is written as disabled and nothing inside it runs.
"""

from __future__ import annotations

from collections.abc import Mapping, Set
from datetime import datetime, timezone
from typing import Any

from .store import Store

#: Marker key written into a skipped effect's ``meta``.
DISABLED_META_KEY = "disabled"


def _now_iso() -> str:
    return datetime.now(timezone.utc).isoformat()


def is_enabled(effect: Any) -> bool:
    """Return whether *effect* should execute. Missing flag means enabled."""
    return bool(getattr(effect, "enabled", True))


def is_disabled_node(node: Any) -> bool:
    """Return whether a state node was written by :func:`write_disabled_node`."""
    if not isinstance(node, dict):
        return False
    meta = node.get("meta")
    return isinstance(meta, dict) and meta.get(DISABLED_META_KEY) is True


def write_disabled_node(
    *, store: Store, name: str, fire_hooks: bool = True
) -> dict[str, Any]:
    """Write the skip node for a disabled effect named *name* and notify hooks.

    Any pre-existing content at *name* (e.g. a value restored from persisted
    state) is replaced — the effect did not run in *this* run, so its node must
    not advertise a stale value.

    *fire_hooks* is ``False`` for a disabled ``report``: a report never fires
    ``effect_start``/``effect_complete`` even when it runs, so a disabled one
    writes its node the same as any other disabled effect but stays just as
    silent on those hooks, and so still doesn't count toward
    ``runtime.last_run.totals.effects_run``.
    """
    node = store.ensure_dict(name)
    now = _now_iso()
    node["value"] = None
    node["meta"] = {
        DISABLED_META_KEY: True,
        "created_at": now,
        "completed_at": now,
    }
    if fire_hooks:
        # A skip is a zero-length effect: it still opens and closes its pair
        # so an observer counting starts against completes stays balanced.
        store.fire_effect_start(name, node)
        store.fire_effect_complete(name, node)
    if store.on_write:
        store.on_write(store.root_state)
    return node


def without_disabled(document: Mapping[str, Any], switched_off: Set[str]) -> dict[str, Any]:
    """*document* without the effects that a profile switches off, by their paths
    there (``compiler.apply_effect_overrides``) *switched_off*."""
    return _without_disabled(document, "", switched_off)


def _without_disabled(
    container: Mapping[str, Any], path: str, switched_off: Set[str]
) -> dict[str, Any]:
    out = dict(container)
    for field in ("effects", "steps", "then", "else", "body", "finally"):
        children = container.get(field)
        if not isinstance(children, list):
            continue
        out[field] = left = []
        for child in children:
            if not isinstance(child, dict):
                left.append(child)
                continue
            name = child.get("name")
            has_name = isinstance(name, str) and name.strip()
            own_path = ".".join(filter(None, (path, name))) if has_name else path
            if not has_name or own_path not in switched_off:
                left.append(_without_disabled(child, own_path, switched_off))
    return out
