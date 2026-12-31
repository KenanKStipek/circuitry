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
from .resume import of_pass

__all__ = ["forget_dry_run"]

#: A step with one of these in its ``meta`` doesn't run in any run.
_NEVER_RAN = ("disabled", "edited")
#: The lists of a loop's passes that have ended.
_PASS_LISTS = ("completed_passes", "finished_passes", "failed_passes")


def forget_dry_run(root: Any, last_run: Any, *, takes_back: bool) -> None:
    """Changes *root*, the node with the steps of a saved state. *last_run* is the state's
    ``runtime.last_run``: if that was a dry run, all that has ended since it began is of a
    dry run. A loop, an ``if`` and what has no name don't say so themselves.

    With *takes_back*, for ``--resume``, a node that several steps write is again what a
    real run had left in it. ``--from`` does that itself, and needs to know what began."""
    since = None
    if isinstance(last_run, Mapping) and last_run.get("dry_run") is True:
        since = last_run.get("started_at")
    _DryRun(since if isinstance(since, str) and since else None, takes_back).forget_in(root)


class _DryRun:
    def __init__(self, since: str | None, takes_back: bool) -> None:
        self._since = since
        self._takes_back = takes_back

    def _ended_in_it(self, record: Mapping[str, Any]) -> bool:
        if record.get("dry_run") is True:
            return True
        ended = record.get("completed_at")
        # Both engines write these in UTC, so that their order is the one of the texts.
        return self._since is not None and isinstance(ended, str) and ended >= self._since

    def forget_in(self, node: Any) -> bool:
        """Whether something in *node* was only a dry run."""
        if not isinstance(node, dict):
            return False
        meta = node.get("meta")
        if not isinstance(meta, dict):
            return bool(self._forget_steps(node, {}))
        if any(meta.get(mark) for mark in _NEVER_RAN):
            return False
        was_dry = self._ended_in_it(meta)
        if was_dry and "orchestration" in meta:
            # A `use` whose document didn't run. Steps that are there are of an earlier run,
            # and nothing tells any more what that one was given.
            _leave_only_that_it_began(node)
            return True
        dry = self._forget_steps(node, meta)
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
        if isinstance(plans := meta.get("iterations"), list):
            meta["iterations"] = [plan for plan in plans if not _is_dry_plan(plan)]
        return True

    def _forget_steps(self, node: dict[str, Any], meta: dict[str, Any]) -> set[str]:
        """The names of what in *node* was only a dry run. *meta* is that of *node*, or
        empty."""
        # By what the names of each list of steps begin with in `meta.writes` and
        # `meta.unnamed`: nothing, or the pass of a loop.
        dry: dict[str, set[str]] = {"": set()}
        for name in _steps(node, meta):
            below = node[name]
            if PASS_KEY.match(name) and isinstance(below, dict) and "meta" not in below:
                dry[f"{name}."] = self._forget_steps(below, {})
                if dry[f"{name}."]:
                    dry[""].add(name)
            elif self.forget_in(below):
                dry[""].add(name)
        writes = meta.get("writes")
        writes = writes if isinstance(writes, dict) else {}
        #: By the same names, the places of the steps whose node is of a dry run.
        writers: dict[str, set[str]] = {}
        for name, entry in list(writes.items()):
            writers[name] = {
                version["by"]
                for version in entry.get("before", ())
                if self.forget_in(version.get("node")) and version["by"] is not None
            }
            head = of_pass(name)
            step = name.removeprefix(head)
            if step in dry.get(head, ()):
                writers[name].add(entry["by"])
                nodes = node[head.removesuffix(".")] if head else node
                if self._takes_back and _only_began(nodes[step]):
                    _take_back(writes, name, nodes, step)
        records = meta.get("unnamed")
        for key, record in (records if isinstance(records, dict) else {}).items():
            if not isinstance(record, dict):
                continue
            head = of_pass(key)
            steps = [name for name in record.get("steps") or () if isinstance(name, str)]
            if self._ended_in_it(record) or any(
                any(by == key or by.startswith(f"{key}.") for by in writers[head + name])
                if head + name in writers
                else name in dry.get(head, ())  # Only one step can write it.
                for name in steps
            ):
                record["completed_at"] = None
                record["error"] = None
                dry[""].add(head.removesuffix("."))
        dry[""].discard("")
        return dry[""]


def _steps(node: Mapping[str, Any], meta: Mapping[str, Any]) -> list[str]:
    others = {"value", "meta"}
    if _is_loop(meta):
        others |= {"last", "collected"}  # What its passes have, once more.
    return [name for name in node if name not in others]


def _is_loop(meta: Mapping[str, Any]) -> bool:
    return any(name in meta for name in _PASS_LISTS)


def _only_began(node: Any) -> bool:
    """Whether no step in *node* has come to an end."""
    if not isinstance(node, dict):
        return True
    meta = node.get("meta")
    if isinstance(meta, dict) and (meta.get("completed_at") or meta.get("error")):
        return False
    return all(_only_began(node[name]) for name in node if name not in ("value", "meta"))


def _take_back(writes: dict[str, Any], key: str, nodes: dict[str, Any], name: str) -> None:
    """*nodes* gets the last *name* again that isn't only of a dry run, if there is one.
    (*key*: the name in *writes*.)"""
    versions = writes[key].get("before", [])
    for place, version in enumerate(versions):
        if _only_began(version.get("node")):
            continue
        nodes[name] = version["node"]
        if version["by"] is None:
            del writes[key]
        else:
            before = versions[place + 1 :]
            writes[key] = {"by": version["by"], "n": version["n"], "before": before}
        return


def _is_dry_plan(plan: Any) -> bool:
    """Whether the planner of a reflector wasn't asked for *plan*. One that says itself
    that all is done has a text."""
    return isinstance(plan, dict) and plan.get("done") is True and not plan.get("plan_text")


def _leave_only_that_it_began(node: dict[str, Any]) -> None:
    meta = node["meta"]
    began = meta.get("created_at") or meta.get("completed_at")  # A tool has only the second.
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
