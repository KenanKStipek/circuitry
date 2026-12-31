"""Which passes of a named loop with ``flow: tree`` have finished (#1221).

They run at the same time, so they end in any order. The loop notes each one that has
ended well in ``meta.finished_passes``, and ``meta.item_digests`` has the digest of the
item of each pass that has begun. ``cof run --resume`` keeps a finished pass and goes on
in one that has begun, if the loop still has the same item there. electricity has a port
in ``electricity-vm/src/exec/tree_passes.rs``.

A named ``each`` loop whose passes run in turn has ``meta.item_digests``, too (#1274). Its passes
can read each other. So all of them run again from the first one on that has another item now.
"""

from __future__ import annotations

import bisect
import hashlib
import json
from collections.abc import Collection, Sequence
from copy import deepcopy
from typing import Any

from .resume import forget_unnamed_record
from .saved_state import canonical_key_order, json_safe_default
from .store import Store

#: The two fields of the loop's ``meta``.
TREE_PASS_FIELDS = ("finished_passes", "item_digests")

#: As many hex digits of the SHA-256 as tell two items of one place apart.
_DIGITS = 16


def item_digest(item: Any) -> str | None:
    """What is saved of the *item* of a pass: it can be long, or secret. None if it can't
    be written as JSON. Then its pass isn't known again."""
    try:
        text = json.dumps(
            canonical_key_order(item),
            separators=(",", ":"),
            ensure_ascii=False,
            default=json_safe_default,
        )
        return hashlib.sha256(text.encode("utf-8")).hexdigest()[:_DIGITS]
    except (TypeError, ValueError, RecursionError):
        return None


def passes_with_the_same_items(digests: Sequence[Any], items: Sequence[Any]) -> int:
    """How many passes at the beginning of a loop whose passes run in turn had, by their
    *digests*, the item that is in *items* now. The next one hasn't begun, or had another."""
    for i, digest in enumerate(digests):
        if i >= len(items) or digest is None or digest != item_digest(items[i]):
            return i
    return len(digests)


def has_finished_passes(meta: Any) -> bool:
    """Whether *meta* is that of a ``flow: tree`` loop that says which passes have finished.
    An older version left no such list."""
    return isinstance(meta, dict) and isinstance(meta.get("finished_passes"), list)


def finished_passes(meta: Any) -> set[int]:
    if not has_finished_passes(meta):
        return set()
    return {i for i in meta["finished_passes"] if type(i) is int and i >= 0}


def begun_passes(meta: Any) -> set[int]:
    """The passes that have begun, the finished ones too."""
    digests = meta.get("item_digests") if isinstance(meta, dict) else None
    if not isinstance(digests, list):
        return set()
    return {i for i, digest in enumerate(digests) if isinstance(digest, str)}


class TreePasses:
    """The passes of the loop whose node *store* has, one for each of *items*."""

    def __init__(self, store: Store, items: Sequence[Any]) -> None:
        self._store = store
        self._node = store.state
        self._meta: dict[str, Any] = self._node["meta"]
        self._items = items
        #: Those that a ``--resume`` doesn't run, and those that it goes on in.
        self.kept: frozenset[int] = frozenset()
        self.begun: frozenset[int] = frozenset()

    def start(self) -> None:
        """All of them run."""
        self._write([], [])

    def go_on(self) -> None:
        """The loop goes on where an earlier run left it. What isn't kept goes, so that a run
        that is killed before it gets there doesn't take it for its own."""
        if not has_finished_passes(self._meta):
            self.start()
            return
        from .loop import PASS_KEY

        digests: list[str | None] = []
        for i in sorted(begun_passes(self._meta)):
            is_there = i < len(self._items) and isinstance(self._node.get(f"iter_{i}"), dict)
            if is_there and self._meta["item_digests"][i] == item_digest(self._items[i]):
                digests += [None] * (i - len(digests)) + [self._meta["item_digests"][i]]
        same = {i for i, digest in enumerate(digests) if digest is not None}
        self.kept = frozenset(same & finished_passes(self._meta))
        self.begun = frozenset(same - self.kept)
        with self._store._lock:
            for name in list(self._node):
                match = PASS_KEY.match(name)
                if match is not None and int(match.group(1)) not in same:
                    del self._node[name]
                    forget_unnamed_record(self._node, name)
            for name in ("last", "collected"):
                self._node.pop(name, None)
            for name in ("completed_passes", "failed_passes"):
                self._meta.pop(name, None)
            labels = self._meta.get("pass_labels")
            if isinstance(labels, list):
                labels = [label if i in self.kept else None for i, label in enumerate(labels)]
                self._meta["pass_labels"] = labels[: max(self.kept, default=-1) + 1]
            self._write(sorted(self.kept), digests)

    def start_from(self, keep: Collection[int], failed: Collection[int]) -> None:
        """``--from`` a step in one of them: the others in *keep* are reused, and so are the
        *failed* ones of them, which ``on_error`` had passed over."""
        reused = sorted(i for i in keep if i < len(self._items))
        digests: list[str | None] = [None] * (max(reused, default=-1) + 1)
        for i in reused:
            digests[i] = item_digest(self._items[i])
        self._write([i for i in reused if i not in failed], digests)

    def _write(self, finished: list[int], digests: list[str | None]) -> None:
        with self._store._lock:
            self._meta["finished_passes"] = finished
            self._meta["item_digests"] = digests

    def node_to_go_on_in(self, index: int) -> Any:
        """What an earlier run left of pass *index*. A copy: the other passes show the state
        with this node in it meanwhile."""
        return deepcopy(self._node[f"iter_{index}"])

    def begins(self, index: int, branch: Store) -> None:
        """Pass *index* begins, which writes to *branch*."""
        digest = item_digest(self._items[index])
        name = f"iter_{index}"
        with self._store._lock:
            digests = self._meta["item_digests"]
            digests += [None] * (index + 1 - len(digests))
            digests[index] = digest
            if name in self._node and index not in self.begun:
                # Here are nodes from before the loop began. No state may show them as those
                # of a pass that has begun.
                branch.ensure_dict(name)
                branch.publish()

    def has_finished(self, index: int, branch: Store) -> None:
        with self._store._lock:
            finished = self._meta["finished_passes"]
            if index not in finished:
                bisect.insort(finished, index)
            branch.publish()

    def put_in_order(self) -> None:
        """The nodes of the passes stand in their order, as after a run in one go."""
        if not self.kept and not self.begun:
            return
        with self._store._lock:
            for i in range(len(self._items)):
                name = f"iter_{i}"
                if name in self._node:
                    self._node[name] = self._node.pop(name)

