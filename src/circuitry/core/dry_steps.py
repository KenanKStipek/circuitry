"""What a dry run left in a saved state is still to do (#1272).

A step of a dry run has ``completed_at``, as if it had done its work, and
``meta.dry_run: true``. A run that goes on with such a state (``--resume``,
``--from``) first takes back that these steps have ended, and with them the groups,
loops and ``if``s around them. What a real run had done stays done. electricity never
makes a dry run, but goes on with such states: ``electricity-vm/src/dry_steps.rs`` is a
port of this.
"""

from __future__ import annotations

from collections.abc import Mapping
from typing import Any

from .loop import PASS_KEY

__all__ = ["forget_dry_run"]

#: A step with one of these in its ``meta`` doesn't run in any run.
_NEVER_RAN = ("disabled", "edited")
#: The lists of a loop's passes that have ended.
_PASS_LISTS = ("completed_passes", "finished_passes", "failed_passes")


def forget_dry_run(root: Any, last_run: Any) -> None:
    """Changes *root*, the node with the steps of a saved state. *last_run* is the state's
    ``runtime.last_run``: if that was a dry run, all that has ended since it began is of a
    dry run. A loop, an ``if`` and what has no name don't say so themselves."""
    since = None
    if isinstance(last_run, Mapping) and last_run.get("dry_run") is True:
        since = last_run.get("started_at")
    _forget_in(root, since if isinstance(since, str) and since else None)


def _ended_dry(record: Mapping[str, Any], since: str | None) -> bool:
    if record.get("dry_run") is True:
        return True
    ended = record.get("completed_at")
    # Both engines write these in UTC, so that their order is the one of the texts.
    return since is not None and isinstance(ended, str) and ended >= since


def _forget_in(node: Any, since: str | None) -> bool:
    """Whether something in *node* was only a dry run."""
    if not isinstance(node, dict):
        return False
    meta = node.get("meta")
    if not isinstance(meta, dict):
        return bool(_forget_steps(node, {}, since))
    if any(meta.get(mark) for mark in _NEVER_RAN):
        return False
    was_dry = _ended_dry(meta, since)
    if was_dry and "orchestration" in meta:
        # A `use` whose document didn't run. Steps that are there are of an earlier run,
        # and nothing tells any more what that one was given.
        _leave_only_that_it_began(node)
        return True
    dry = _forget_steps(node, meta, since)
    if not (was_dry or dry):
        return False
    if not any(isinstance(node[name], dict) for name in _steps(node, meta)):
        _leave_only_that_it_began(node)
        return True
    node["value"] = None
    meta["completed_at"] = None
    meta["error"] = None
    for name in ("dry_run", "finally_error", "child_finished"):
        meta.pop(name, None)
    _forget_passes(node, meta, dry)
    plans = meta.get("iterations")
    if isinstance(plans, list) and plans and any("meta" in node[name] for name in dry):
        # A reflector that planned in the dry run. Its record says that it was done.
        del plans[-1]
    return True


def _forget_steps(node: dict[str, Any], meta: dict[str, Any], since: str | None) -> set[str]:
    """The names of what in *node* was only a dry run. *meta* is that of *node*, or empty."""
    # By what the names of each list of steps begin with in `meta.writes` and `meta.unnamed`:
    # nothing, or the pass of a loop.
    dry: dict[str, set[str]] = {"": set()}
    for name in _steps(node, meta):
        below = node[name]
        if PASS_KEY.match(name) and isinstance(below, dict) and "meta" not in below:
            dry[f"{name}."] = _forget_steps(below, {}, since)
            if dry[f"{name}."]:
                dry[""].add(name)
        elif _forget_in(below, since):
            dry[""].add(name)
    writes = meta.get("writes")
    writes = writes if isinstance(writes, dict) else {}
    for entry in writes.values():
        for version in entry.get("before", ()):
            _forget_in(version.get("node"), since)
    records = meta.get("unnamed")
    for key, record in (records if isinstance(records, dict) else {}).items():
        if not isinstance(record, dict):
            continue
        first, dot, _ = key.partition(".")
        head = f"{first}." if dot and PASS_KEY.match(first) else ""
        if _ended_dry(record, since) or any(
            name in dry.get(head, ()) and _is_in(key, writes.get(head + name))
            for name in record.get("steps") or ()
        ):
            record["completed_at"] = None
            record["error"] = None
            dry[""].add(first if head else "")
    dry[""].discard("")
    return dry[""]


def _steps(node: Mapping[str, Any], meta: Mapping[str, Any]) -> list[str]:
    others = {"value", "meta"}
    if _is_loop(meta):
        others |= {"last", "collected"}  # What its passes have, once more.
    return [name for name in node if name not in others]


def _is_loop(meta: Mapping[str, Any]) -> bool:
    return any(name in meta for name in _PASS_LISTS)


def _is_in(key: str, entry: Any) -> bool:
    """Whether the ``if`` or loop at *key* has the step that wrote a node last, of which
    ``meta.writes`` has *entry*. Without one, only one step can write it."""
    by = entry["by"] if entry is not None else key
    return bool(by == key or by.startswith(f"{key}."))


def _leave_only_that_it_began(node: dict[str, Any]) -> None:
    began = node["meta"].get("created_at")
    node.clear()
    node["value"] = None
    node["meta"] = {"created_at": began, "completed_at": None, "error": None}


def _forget_passes(node: dict[str, Any], meta: dict[str, Any], dry: set[str]) -> None:
    if not _is_loop(meta):
        return
    for name in _PASS_LISTS:
        if isinstance(passes := meta.get(name), list):
            meta[name] = [n for n in passes if f"iter_{n}" not in dry]
    for name in ("last", "collected"):
        node.pop(name, None)
