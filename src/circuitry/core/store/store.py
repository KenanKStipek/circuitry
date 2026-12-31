from __future__ import annotations

import threading
from collections.abc import Callable, Iterator
from contextlib import contextmanager, nullcontext
from contextvars import ContextVar
from copy import deepcopy
from dataclasses import dataclass, field
from datetime import datetime, timezone
from pathlib import Path
from typing import TYPE_CHECKING, Any, TypeVar

from ..saved_state import dumps_saved_state
from ..whole_file import write_whole

if TYPE_CHECKING:  # pragma: no cover - typing only
    from ...ask.sources import Answer
    from ...ask.waiting import Question

_T = TypeVar("_T")


def _now_iso() -> str:
    return datetime.now(timezone.utc).isoformat()


#: ``Store.effect_start`` / ``Store.effect_complete``.
_EffectCallback = Callable[[str, dict[str, Any]], None]

#: ``Store.report`` -- ``(path, level, message, data)``.
_ReportCallback = Callable[[str, str, str, Any], None]

#: ``Store.progress`` -- ``(path, data)``, fired on a streamed prompt's
#: own throttled publishes (#674), never on the write that starts or ends
#: ``meta.live``.
_ProgressCallback = Callable[[str, dict[str, Any]], None]

#: ``Store.decision`` -- ``(path, payload)``, fired by an ``if``/``while``
#: condition right after it evaluates (#628). *payload* carries ``kind``,
#: ``mode``, the outcome (``branch`` for an ``if``; ``continue`` +
#: ``iteration`` for a ``while``), the inputs (``values`` [+``unset``]
#: for a CEL condition; ``answer`` for a model one) and ``error`` when
#: the condition raised -- see :meth:`Store.fire_decision`.
_DecisionCallback = Callable[[str, dict[str, Any]], None]

#: ``Store.open_instance_id`` -- ``(path) -> (instance id, started at) |
#: None``, a query rather than a notification: the currently open
#: ``--events`` ``start`` instance for *path*, read the moment a prompt's
#: own attempt begins (#674) so its later ``progress`` lines always carry
#: the instance they actually belong to, never one re-derived at fire
#: time from a lookup that a same-path concurrent ``start`` (an unnamed
#: tree-flow loop sharing one compiled path) could have since moved on to
#: a different instance.
_OpenInstanceQuery = Callable[[str], "tuple[int, float] | None"]


def replace_node(
    state: dict[str, Any], parts: list[str], replacement: dict[str, Any]
) -> dict[str, Any]:
    """A shallow copy of *state* with the node at *parts* swapped out.

    Only the dicts along the path are copied; everything else stays a live
    reference, which is all a snapshot consumer (JSON dump, deepcopy) needs.
    """
    head, rest = parts[0], parts[1:]
    if not rest:
        return {**state, head: replacement}
    inner = state.get(head)
    if not isinstance(inner, dict):
        return state
    return {**state, head: replace_node(inner, rest, replacement)}


def _under_prefix(prefix: str, relative: str) -> str:
    """*relative* nested under *prefix* — *prefix* itself when *relative* is
    empty (an unnamed loop/dynamic dispatching directly in a branch whose
    own relative path is ""), never a trailing-dot ``f"{prefix}."``.
    """
    return f"{prefix}.{relative}" if relative else prefix


def _prefixed_effect_cb(
    callback: _EffectCallback | None, prefix: str
) -> _EffectCallback | None:
    """Wrap a lifecycle callback so branch-relative paths nest under *prefix*."""
    if callback is None or not prefix:
        return callback

    def _forward(path: str, payload: dict[str, Any]) -> None:
        callback(_under_prefix(prefix, path), payload)

    return _forward


def _prefixed_dispatch_cb(
    callback: Callable[[str, int, int], None] | None, prefix: str
) -> Callable[[str, int, int], None] | None:
    """Wrap ``concurrent_dispatch`` so a branch-relative path nests under
    *prefix*, the same rule :func:`_prefixed_effect_cb` applies to
    ``start``/``end`` — a nested tree loop's/dynamic's own ``dispatch``
    (#475) must use the same absolute path those already do.
    """
    if callback is None or not prefix:
        return callback

    def _forward(path: str, concurrency: int, total: int) -> None:
        callback(_under_prefix(prefix, path), concurrency, total)

    return _forward


def _prefixed_branch_settled_cb(
    callback: Callable[[str], None] | None, prefix: str
) -> Callable[[str], None] | None:
    """Wrap ``branch_settled`` the same way :func:`_prefixed_dispatch_cb`
    wraps ``concurrent_dispatch`` (#475) — both must agree on a nested
    dispatch's path, since ``RunManager`` pairs one's settle points against
    the other's announced count.
    """
    if callback is None or not prefix:
        return callback

    def _forward(path: str) -> None:
        callback(_under_prefix(prefix, path))

    return _forward


def _prefixed_report_cb(
    callback: _ReportCallback | None, prefix: str
) -> _ReportCallback | None:
    """Wrap ``report`` the same way :func:`_prefixed_effect_cb` wraps
    ``effect_start``/``effect_complete`` (#605) — a ``report`` fired from
    inside a parallel branch must nest under this store's own path too.
    """
    if callback is None or not prefix:
        return callback

    def _forward(path: str, level: str, message: str, data: Any) -> None:
        callback(_under_prefix(prefix, path), level, message, data)

    return _forward


def _prefixed_progress_cb(
    callback: _ProgressCallback | None, prefix: str
) -> _ProgressCallback | None:
    """Wrap ``progress`` the same way :func:`_prefixed_report_cb` wraps
    ``report`` (#674) — a streamed prompt running inside a parallel branch
    must nest its progress under this store's own path too.
    """
    if callback is None or not prefix:
        return callback

    def _forward(path: str, data: dict[str, Any]) -> None:
        callback(_under_prefix(prefix, path), data)

    return _forward


def _prefixed_query(
    callback: Callable[..., _T] | None, prefix: str
) -> Callable[..., _T] | None:
    """Wrap ``open_instance_id``, ``take_answer`` or ``ask_begins`` as :func:`_prefixed_progress_cb`
    wraps ``progress`` -- a query, not a notification, so this returns the
    parent's own answer for the nested path rather than forwarding void.
    """
    if callback is None or not prefix:
        return callback

    def _query(path: str, *rest: Any) -> _T:
        return callback(_under_prefix(prefix, path), *rest)

    return _query


def _prefixed_decision_cb(
    callback: _DecisionCallback | None, prefix: str
) -> _DecisionCallback | None:
    """Wrap ``decision`` the same way :func:`_prefixed_report_cb` wraps
    ``report`` (#628) -- an unnamed ``if``/``while`` running directly in a
    parallel branch's own root fires its decision at that branch's own
    path, same as an unnamed report does.
    """
    if callback is None or not prefix:
        return callback

    def _forward(path: str, payload: dict[str, Any]) -> None:
        callback(_under_prefix(prefix, path), payload)

    return _forward


def _prefixed_pass_started_cb(
    callback: Callable[[str, int, str], None] | None, prefix: str
) -> Callable[[str, int, str], None] | None:
    """Wrap ``pass_started`` the same way :func:`_prefixed_dispatch_cb`
    wraps ``concurrent_dispatch`` (#861) -- a tree loop's own pass starts
    inside its own worker thread, whose isolated store's ``own_path`` is
    ``""`` (:func:`_under_prefix` then returns *prefix* itself).
    """
    if callback is None or not prefix:
        return callback

    def _forward(path: str, iteration: int, label: str) -> None:
        callback(_under_prefix(prefix, path), iteration, label)

    return _forward


_is_passing: ContextVar[bool] = ContextVar("_is_passing", default=False)


@contextmanager
def _passing() -> Iterator[None]:
    token = _is_passing.set(True)
    try:
        yield
    finally:
        _is_passing.reset(token)


def is_passing() -> bool:
    """For an ``on_write``: whether the state is handed over only for what a running step
    says about itself (``Store.set``)."""
    return _is_passing.get()


@dataclass
class Store:
    """
    Nested state store with optional persistence callbacks.

    Thread-safe: all mutations are protected by a reentrant lock.
    Child stores created via ``child()`` share the parent's lock,
    ``on_write`` callback, and the ``effect_start`` / ``effect_complete``
    callbacks so that concurrent access from parallel (tree) execution paths
    is serialised correctly and per-effect lifecycle hooks see the canonical
    absolute state path of every effect result.

    They also carry a reference to the *root* state dict, so that a write
    deep in the tree still publishes a whole-run snapshot to ``on_write``
    rather than the subtree it happened to occur in — a subtree snapshot
    would overwrite ``--live-state`` with a fragment that no consumer can
    place.
    """

    state: dict[str, Any]
    on_write: Callable[[dict[str, Any]], None] | None = None
    effect_complete: Callable[[str, dict[str, Any]], None] | None = None
    effect_start: Callable[[str, dict[str, Any]], None] | None = None
    #: Fired once, synchronously, by a ``flow: tree`` loop or a parallel
    #: ``dynamic`` right before it submits its branches to a thread pool —
    #: ``(effect_path, concurrency, total)``. ``concurrency`` already
    #: accounts for ``max_concurrency`` (the most that can ever be pending at
    #: once, not the total item count); MCP's ``RunManager`` is the one
    #: listener that uses it, to know how many "settle points" (a registered
    #: prompt, or a branch that finished without one) to wait for before
    #: ``start_run`` reports a snapshot, instead of guessing from a fixed
    #: debounce window that a scheduling delay can race (#237). ``total`` is
    #: the true branch count — the loop's item total, or ``len(effects)`` for
    #: a dynamic — added for ``--events``'s own `dispatch` event (#423).
    concurrent_dispatch: Callable[[str, int, int], None] | None = None
    #: Fired once per branch of a dispatch announced via ``concurrent_dispatch``,
    #: as soon as that branch's own execution genuinely finishes (whether or
    #: not it ever registered a prompt) — ``(effect_path,)``. Lets a listener
    #: lower how many settle points it's still owed by a branch that will
    #: never produce one (a tool-only branch, a ``when:`` skip), rather than
    #: waiting out the full safety-net budget for a count that can never be
    #: reached (#237).
    branch_settled: Callable[[str], None] | None = None
    #: Fired by a ``report`` effect (#605), never by any other — a report
    #: never fires ``effect_start``/``effect_complete``, so it never counts
    #: as work and never appears as a start/end event.
    #: ``(path, level, message, data)``: ``path`` is the report's own state
    #: path when it is named, otherwise the path of the container it runs
    #: in (see ``Store.fire_report``); ``data`` is the already-resolved
    #: value (``None`` when the report has none).
    report: _ReportCallback | None = None
    #: Fired by a streamed prompt effect's own throttled live publisher
    #: (#674), never by anything else -- ``(path, data)``, where ``data``
    #: carries the same running figures ``meta.live`` does (minus its
    #: timestamps/version), and never on the write that starts or clears
    #: ``meta.live`` itself.
    progress: _ProgressCallback | None = None
    #: Fired by an ``if``/``while`` condition right after it evaluates
    #: (#628), never on anything else -- ``(path, payload)``: ``path`` is
    #: the same fallback :meth:`fire_report` uses (the condition's own
    #: state path when named, otherwise the path of the container it runs
    #: in); ``payload`` is :meth:`fire_decision`'s own keyword arguments
    #: folded into one dict, in the order a ``--events`` line writes them.
    decision: _DecisionCallback | None = None
    #: See ``_OpenInstanceQuery`` above. ``None`` when nothing is wired
    #: (no ``--events``, or a store built without one, e.g. most tests).
    open_instance_id: _OpenInstanceQuery | None = None
    #: The answer that the run has for the ``ask`` step at a path. ``None`` if it
    #: has no answers at all.
    take_answer: Callable[[str, Question], Answer | None] | None = None
    #: Called when the ``ask`` step at a path begins, before anything of that is saved:
    #: whether it goes on where an earlier run left it, the id of the question that it had
    #: open then, and why it didn't go on (``core.resume.begin_step``).
    ask_begins: Callable[[str, bool, str | None, str], None] | None = None
    #: Fired by a labelled loop (#861) at the start of every pass, before
    #: that pass's first effect -- ``(path, iteration, label)``, where
    #: ``path`` is the loop's own path (the same fallback :meth:`fire_report`
    #: uses: this loop's own node, named or not) and ``label`` is already
    #: rendered, cleaned and scrubbed. Never fired for a pass whose own
    #: label rendered empty, nor for a loop with no ``label:`` at all.
    pass_started: Callable[[str, int, str], None] | None = None
    _path_prefix: str = ""
    #: The path at which this store's own node is read, name by name from the
    #: top (``("prime", "group")``). Not :attr:`own_path`: a pass of a named
    #: loop starts again at ``("prime",)``.
    scope_names: tuple[str, ...] = ()
    _lock: threading.RLock = field(default_factory=threading.RLock, repr=False)
    #: The top-level state dict this store is a view into; None for a root.
    _root_state: dict[str, Any] | None = field(default=None, repr=False)
    #: The true run-root state dict, preserved through the isolation a
    #: parallel/tree branch applies to ``root_state``. None means this
    #: store's own ``root_state`` already is the true root.
    _true_root: dict[str, Any] | None = field(default=None, repr=False)
    #: See :attr:`record_node`; None when that is this store's own state.
    _record_node: dict[str, Any] | None = field(default=None, repr=False)
    #: The names whose writers are noted, if a node here can be written again
    #: (``core.resume.start_writes``).
    noted: frozenset[str] = frozenset()
    #: In a branch of a tree, whose own state begins empty: the nodes around it as they
    #: were before the branches began, the nearest first.
    branch_of: tuple[dict[str, Any], ...] = field(default=(), repr=False)
    #: In a pass of a ``flow: tree`` loop without a name: the place of the loop, under
    #: which all its steps are noted (``core.resume.note_writer``).
    noted_at: str | None = None

    @property
    def root_state(self) -> dict[str, Any]:
        """The whole-run state dict — this store's own state if it is a root."""
        return self.state if self._root_state is None else self._root_state

    @property
    def own_path(self) -> str:
        """This store's own absolute dotted path prefix (``""`` at a run root).

        What ``effect_path`` composes a name onto — exposed directly for a
        caller that needs *this* store's own identity rather than a named
        child's, such as a transparent (unnamed) conditional/loop's model
        call (``core.effect_identity``), which is the container itself, not
        a further-named effect under it.
        """
        return self._path_prefix

    @property
    def true_root_state(self) -> dict[str, Any]:
        """The whole-run state dict, even inside an isolated parallel/tree branch.

        ``root_state`` is deliberately reset to a branch's own isolated
        snapshot by :meth:`parallel_branches`, so each branch's ``on_write``
        publishes its own data rather than the whole run. This reference
        survives that isolation, so code that needs the actual run root
        regardless of nesting — e.g. a reflector reading a top-level
        ``goal`` effect — can still reach it from inside a ``flow: tree``
        dynamic or a parallel loop branch.
        """
        return self.root_state if self._true_root is None else self._true_root

    def get(self, path: str, default: Any = None) -> Any:
        cur: Any = self.state
        for part in path.split("."):
            if not isinstance(cur, dict) or part not in cur:
                return default
            cur = cur[part]
        return cur

    def ensure_dict(self, path: str) -> dict[str, Any]:
        with self._lock:
            cur: Any = self.state
            parts = [p for p in path.split(".") if p]
            for p in parts:
                if not isinstance(cur, dict):
                    raise TypeError(
                        f"Cannot descend into non-dict at '{p}' in path '{path}'"
                    )
                nxt = cur.get(p)
                if not isinstance(nxt, dict):
                    nxt = {}
                    cur[p] = nxt
                cur = nxt
            if not isinstance(cur, dict):
                raise TypeError(f"Expected dict at path '{path}', got {type(cur)}")
            return cur

    def set(self, path: str, value: Any, *, passing: bool = False) -> None:
        """Write *value* at *path*, and hand the state over. *passing* names what a step
        says about itself only while it runs (``meta.live``, ``meta.waiting_for``): no
        run goes on from that, so the state isn't saved for it (:func:`is_passing`)."""
        with self._lock:
            parts = [p for p in path.split(".") if p]
            if not parts:
                raise ValueError("Path cannot be empty")
            parent_path = ".".join(parts[:-1])
            key = parts[-1]
            parent = self.ensure_dict(parent_path) if parent_path else self.state
            parent[key] = value
            if self.on_write:
                with _passing() if passing else nullcontext():
                    self.on_write(self.root_state)

    def unset(self, path: str) -> None:
        """Remove the key at *path*, if present — a no-op otherwise. It was ``passing``
        (:meth:`set`), and so is this.

        For a key a writer only carries while something is in progress
        (a prompt effect's ``meta.live``, #674): :meth:`set` can write it
        and overwrite it, but has no way to make it disappear again, which
        is what a finished node needs to stay byte-identical to one that
        never had it.
        """
        with self._lock:
            parts = [p for p in path.split(".") if p]
            if not parts:
                raise ValueError("Path cannot be empty")
            parent_path = ".".join(parts[:-1])
            key = parts[-1]
            parent = self.ensure_dict(parent_path) if parent_path else self.state
            if key in parent:
                del parent[key]
                if self.on_write:
                    with _passing():
                        self.on_write(self.root_state)

    def child(self, path: str) -> Store:
        """Return a child Store rooted at *path*, sharing the same lock,
        on_write callback, effect lifecycle callbacks, and root state, and
        accumulating an absolute path prefix for canonical effect paths."""
        node = self.ensure_dict(path)
        new_prefix = f"{self._path_prefix}.{path}" if self._path_prefix else path
        return Store(
            state=node,
            on_write=self.on_write,
            effect_complete=self.effect_complete,
            effect_start=self.effect_start,
            concurrent_dispatch=self.concurrent_dispatch,
            branch_settled=self.branch_settled,
            report=self.report,
            progress=self.progress,
            decision=self.decision,
            open_instance_id=self.open_instance_id,
            take_answer=self.take_answer,
            ask_begins=self.ask_begins,
            pass_started=self.pass_started,
            _path_prefix=new_prefix,
            scope_names=(*self.scope_names, path),
            _lock=self._lock,
            _root_state=self.root_state,
            _true_root=self.true_root_state,
        )

    @property
    def record_node(self) -> dict[str, Any]:
        """The node that keeps the records of unnamed effects run here.

        A parallel branch's own state is merged into the group's node when
        all have finished, so its records go to that node directly, each
        under a key of its own (``core.resume.start_unnamed_record``).
        """
        return self.state if self._record_node is None else self._record_node

    def parallel_branches(self, count: int) -> list[Store]:
        """One isolated store per parallel branch of this store's node.

        Isolated state, shared observation — the bargain a ``use`` child
        strikes, made per branch of a ``flow: tree`` loop or dynamic. Each
        branch writes into its own fresh state dict, so concurrent branches
        never touch shared dicts and never read each other's writes; the
        caller merges them back into this store's node, in index order, once
        every branch has finished.

        What a branch inherits is everything an observer needs to see it
        while it runs: the shared lock, the effect lifecycle callbacks with
        paths nested under this store's own (``prime.lp`` + ``iter_3.step``),
        and an ``on_write`` that republishes the whole run with every
        branch's latest snapshot laid over this node. A branch hands over a
        deep copy taken on its own thread — the only thread that writes it —
        so a snapshot never shares a dict another branch is still mutating.

        A branch's own ``root_state`` is reset to its isolated snapshot (so
        the ``on_write`` above publishes the right thing), but it still
        carries ``true_root_state`` through to the real run root, unaffected
        by the isolation.
        """
        latest: list[dict[str, Any] | None] = [None] * count
        on_write = self.on_write
        parts = self._path_prefix.split(".") if self._path_prefix else []

        def _publisher(index: int) -> Callable[[dict[str, Any]], None]:
            def _publish(branch_snapshot: dict[str, Any]) -> None:
                assert on_write is not None
                frozen = deepcopy(branch_snapshot)
                with self._lock:
                    latest[index] = frozen
                    node = dict(self.state)
                    for snapshot in latest:
                        if snapshot is not None:
                            node.update(snapshot)
                    on_write(
                        replace_node(self.root_state, parts, node) if parts else node
                    )

            return _publish

        return [
            Store(
                state={},
                on_write=None if on_write is None else _publisher(index),
                effect_complete=_prefixed_effect_cb(
                    self.effect_complete, self._path_prefix
                ),
                effect_start=_prefixed_effect_cb(self.effect_start, self._path_prefix),
                concurrent_dispatch=_prefixed_dispatch_cb(
                    self.concurrent_dispatch, self._path_prefix
                ),
                branch_settled=_prefixed_branch_settled_cb(
                    self.branch_settled, self._path_prefix
                ),
                report=_prefixed_report_cb(self.report, self._path_prefix),
                progress=_prefixed_progress_cb(self.progress, self._path_prefix),
                decision=_prefixed_decision_cb(self.decision, self._path_prefix),
                open_instance_id=_prefixed_query(self.open_instance_id, self._path_prefix),
                take_answer=_prefixed_query(self.take_answer, self._path_prefix),
                ask_begins=_prefixed_query(self.ask_begins, self._path_prefix),
                pass_started=_prefixed_pass_started_cb(self.pass_started, self._path_prefix),
                scope_names=self.scope_names,
                _record_node=self.record_node,
                noted=self.noted,
                branch_of=(self.state, *self.branch_of),
                noted_at=self.noted_at,
                _lock=self._lock,
                _true_root=self.true_root_state,
            )
            for index in range(count)
        ]

    def effect_path(self, name: str) -> str:
        """The canonical dotted path of the effect *name* in this store."""
        if name is None:
            raise ValueError(
                "Store.effect_path requires a name; an unnamed container "
                "has no further-named path of its own -- use own_path"
            )
        return f"{self._path_prefix}.{name}" if self._path_prefix else name

    def answer_for(self, name: str, question: Question) -> Answer | None:
        """The answer that the run has for the ``ask`` step *name* in this store."""
        if self.take_answer is None:
            return None
        return self.take_answer(self.effect_path(name), question)

    def ask_begins_at(
        self, name: str, *, goes_on: bool, asked: str | None, began_again: str
    ) -> None:
        """The ``ask`` step *name* in this store begins: see :attr:`ask_begins`."""
        if self.ask_begins is not None:
            self.ask_begins(self.effect_path(name), goes_on, asked, began_again)

    def fire_effect_start(self, name: str, effect_node: dict[str, Any]) -> None:
        """Notify ``effect_start`` (if set) that *name* is about to dispatch,
        and republish this store's own live view.

        The mirror of :meth:`fire_effect_complete`: same canonical dotted
        path, same callback shape. The payload is the effect's live state
        node as it stands *before* dispatch — meta the runtime has already
        recorded (adapter, model, and the complexity score when scoring is
        enabled) is therefore visible at start.

        Also calls ``on_write`` (if set) with this store's own
        ``root_state`` — every effect mutates its node directly rather than
        through :meth:`set` (so the mirror never otherwise wakes while it
        runs), and at the run's own root that direct mutation already lands
        in the one shared state dict the mirror serialises, with no further
        help needed. A tree-flow pass or a ``use`` child's root is an
        *isolated* dict instead (``Store.parallel_branches``, ``use.py``'s
        ``_child_on_write``) — nothing ever reads it until something
        publishes a snapshot, so without this call a running effect inside
        one stays invisible to ``--live-state`` until it finishes (#634).

        ``effect_start`` fires *before* that publish, not after: a watcher
        like a TUI's own ``on_write`` observer can treat "the next state
        write" as its cancellation point (stopping the run by raising from
        there), and this call's own publish is exactly such a write. Firing
        ``effect_start`` first guarantees it always runs even when the
        publish right after it raises. If it does, this method closes the
        pair itself -- marking *effect_node* complete (if its own ``meta``
        isn't already) and firing :meth:`fire_effect_complete` -- before
        re-raising, so a run stopped exactly here never leaves a node with
        ``created_at`` set and no ``completed_at``, nor a start event with
        no matching end event (#634).
        """
        if self.effect_start is not None:
            self.effect_start(self.effect_path(name), effect_node)
        self.publish_or_finalize(name, effect_node)

    def publish_or_finalize(
        self, name: str, effect_node: dict[str, Any], *, passing: bool = False
    ) -> None:
        """Republish, but close *effect_node*'s start/complete pair first if
        the publish raises (a cancelled run stopping at exactly this write)
        rather than leaving it stuck mid-dispatch. Used by
        :meth:`fire_effect_start` for a pass's first publish, and directly
        by a caller that republishes an *already started* effect again
        later (a tool's retry resetting its meta, for one). *passing* is as in
        :meth:`set`.
        """
        try:
            with _passing() if passing else nullcontext():
                self.publish()
        except Exception:
            meta = effect_node.get("meta")
            if isinstance(meta, dict) and meta.get("completed_at") is None:
                meta["completed_at"] = _now_iso()
                # A regular attempt already sets `error: None` as part of
                # its own pre-dispatch reset, so `setdefault` wouldn't
                # replace it -- an explicit assignment is needed here.
                if not meta.get("error"):
                    meta["error"] = "cancelled"
            self.fire_effect_complete(name, effect_node)
            raise

    def publish(self) -> None:
        """Republish this store's current view through ``on_write`` (if set).

        A tool's attempt loop keeps mutating its node (``created_at``,
        ``waiting_for``, a retry's reset meta) after ``fire_effect_start``
        already fired once for the whole pass -- each attempt calls this
        again once its own meta is in place, so a retry is visible too.

        A retry's own republish needs the same cancellation safety
        :meth:`fire_effect_start` gives the pass's first one -- use
        :meth:`publish_or_finalize` for that instead of calling this
        directly.
        """
        if self.on_write is not None:
            self.on_write(self.root_state)

    def fire_effect_complete(
        self, name: str, effect_result: dict[str, Any]
    ) -> None:
        """Notify ``effect_complete`` (if set) that *name* finished writing.

        Builds the canonical dotted path from the store's prefix + name
        and invokes the callback. Failures inside the callback are the
        callback's responsibility (the runtime catches via
        ``invoke_plugins`` semantics).

        Every effect that fires this also fires :meth:`fire_effect_start`
        first — including the error paths, so the pair stays balanced when
        an effect fails.
        """
        if self.effect_complete is None:
            return
        self.effect_complete(self.effect_path(name), effect_result)

    def fire_concurrent_dispatch(
        self, name: str | None, concurrency: int, total: int
    ) -> None:
        """Notify ``concurrent_dispatch`` (if set) that *name* is about to run
        up to *concurrency* branches at once, out of *total* branches overall
        — called once, before any of them starts, from the same thread that
        submits them to the pool.

        *name* is ``None`` for an unnamed ``flow: tree`` loop (a dynamic is
        always named) — its branches run directly in this store rather than
        a further-named child, so the dispatch belongs to this store's own
        path (:attr:`own_path`), the enclosing container the passes actually
        run in, rather than ``effect_path``'s literal ``"None"`` suffix if
        handed straight through (#470).
        """
        if self.concurrent_dispatch is None:
            return
        path = self.own_path if name is None else self.effect_path(name)
        self.concurrent_dispatch(path, concurrency, total)

    def fire_branch_settled(self, name: str | None) -> None:
        """Notify ``branch_settled`` (if set) that one branch of *name*'s
        dispatch just finished — called once per branch, as it completes.

        *name* is ``None`` for an unnamed ``flow: tree`` loop, the same
        case :meth:`fire_concurrent_dispatch` handles — falls back to this
        store's own path (:attr:`own_path`) rather than ``effect_path``'s
        literal ``"None"`` suffix if handed straight through (#470, #475).
        """
        if self.branch_settled is None:
            return
        path = self.own_path if name is None else self.effect_path(name)
        self.branch_settled(path)

    def fire_report(
        self, name: str | None, *, level: str, message: str, data: Any
    ) -> None:
        """Notify ``report`` (if set) that a ``report`` effect published
        *message* (#605).

        *name* is ``None`` for an unnamed report — the same fallback
        :meth:`fire_concurrent_dispatch`/:meth:`fire_branch_settled` use:
        the path of the container it runs in (:attr:`own_path`) rather than
        ``effect_path``'s literal ``"None"`` suffix if handed straight
        through. Never fires ``effect_start``/``effect_complete``, so a
        report never counts as work and never appears as a start/end event.
        """
        if self.report is None:
            return
        path = self.own_path if name is None else self.effect_path(name)
        self.report(path, level, message, data)

    def fire_pass_started(self, iteration: int, label: str) -> None:
        """Notify ``pass_started`` (if set) that a labelled loop's pass
        *iteration* begins, before that pass's first effect (#861).

        Always fired at *this* store's own path (:attr:`own_path`) — the
        loop's own node, named or not — the same fallback
        :meth:`fire_report` uses for an unnamed effect, since a pass always
        belongs to the loop currently executing it, never to a further
        name. Callers only fire this for a pass whose own label did not
        render empty.
        """
        if self.pass_started is None:
            return
        self.pass_started(self.own_path, iteration, label)

    def set_pass_label(self, meta: dict[str, Any], index: int, label: str | None) -> None:
        """Record *label* at pass *index* of a labelled loop's own
        ``meta.pass_labels`` (#861), padding any earlier, not-yet-started
        pass with ``None`` — under this store's own lock, so tree flow's
        own concurrent passes never race the same list.
        """
        with self._lock:
            labels = meta.get("pass_labels")
            if not isinstance(labels, list):
                labels = []
                meta["pass_labels"] = labels
            while len(labels) <= index:
                labels.append(None)
            labels[index] = label

    def fire_decision(
        self,
        name: str | None,
        *,
        kind: str,
        mode: str,
        outcome: dict[str, Any],
        inputs: dict[str, Any],
        error: str | None = None,
    ) -> None:
        """Notify ``decision`` (if set) that an ``if``/``while`` condition
        just evaluated (#628).

        *name* is ``None`` for an unnamed conditional/loop — the same
        fallback :meth:`fire_report` uses: the path of the container it
        runs in (:attr:`own_path`) rather than ``effect_path``'s literal
        ``"None"`` suffix if handed straight through. *outcome* is
        ``{"branch": ...}`` for an ``if`` or ``{"continue": ...,
        "iteration": ...}`` for a ``while``; *inputs* is ``{"values": ...}``
        (plus ``"unset"`` when some read path has none) for a CEL
        condition, or ``{"answer": ...}`` for a model one. *error* is the
        same text that became (or would have become) this condition's own
        ``meta.error`` — folded in last, after *outcome* and *inputs*, the
        field order a ``--events`` line writes them in.
        """
        if self.decision is None:
            return
        path = self.own_path if name is None else self.effect_path(name)
        payload: dict[str, Any] = {"kind": kind, "mode": mode, **outcome, **inputs}
        if error is not None:
            payload["error"] = error
        self.decision(path, payload)

    def fire_progress(self, name: str, data: dict[str, Any]) -> None:
        """Notify ``progress`` (if set) of a streamed prompt effect's own
        throttled publish (#674) — never on the write that starts or
        clears ``meta.live``.

        Unlike :meth:`fire_report`, *name* is never ``None``: a prompt
        effect that streams is always a named effect.
        """
        if self.progress is None:
            return
        self.progress(self.effect_path(name), data)

    def resolve_open_instance(self, name: str) -> tuple[int, float] | None:
        """The ``--events`` ``start`` instance currently open for *name*,
        read right now on this thread -- the capture-at-attempt-start call
        a streamed prompt makes once, before it ever calls *on_progress*
        (issue #674), so every later ``progress`` line it fires carries
        this same instance, never one a same-path concurrent ``start``
        (an unnamed tree-flow loop sharing one compiled path) has since
        moved a path-keyed lookup on to. ``None`` when nothing is wired or
        there is no such open instance.
        """
        if self.open_instance_id is None:
            return None
        return self.open_instance_id(self.effect_path(name))

    def dump_json(self, out_path: Path, *, pretty: bool = False) -> None:
        write_whole(out_path, dumps_saved_state(self.state, pretty=pretty) + "\n")
