from __future__ import annotations

import logging
import re
import signal
import threading
import time
from collections import Counter
from collections.abc import Callable, Collection, Mapping, Sequence
from concurrent.futures import Future, ThreadPoolExecutor
from contextlib import nullcontext
from copy import deepcopy
from dataclasses import dataclass, field
from datetime import datetime, timezone
from functools import partial
from typing import TYPE_CHECKING, Any, Literal, Union

from rich.markup import escape

from ..adapters import Adapter
from ..output import console as _console
from ..output import live_region as _live_region
from ..plugins._subprocess import ProcessExitError
from .cancellation import (
    RunCancelledBySignal,
    RunLimitInterrupt,
    as_completed_promptly,
    copy_signal_outranked_tag,
    deferred_signal_region,
    get_token,
    mark_signal_outranked_by_failure,
    raise_if_interrupted_outside_cleanup,
    submit_with_context,
    wait_for_cancelled_branches,
)
from .disabled import is_enabled, write_disabled_node
from .effect_identity import call_path, nested_container
from .expect import expect_attempts
from .label import render_effect_label
from .prompt import PromptDefinition, PromptRuntime
from .resume import (
    CUT_OFF,
    FAILED_BRANCHES,
    Cursor,
    EndedBefore,
    RegionResume,
    Resume,
    ResumeMode,
    begin_step,
    can_go_on,
    effect_completed_ok,
    failure_to_hand_on,
    first_started_at,
    forget_effects,
    forget_ends,
    forget_names,
    forget_shared,
    forget_unnamed_record,
    forget_unnamed_records,
    forget_what_runs_again,
    forget_what_runs_again_in,
    has_writes,
    is_from_before,
    is_over,
    is_question,
    note_cut_off,
    note_writer,
    of_earlier_try,
    own_node,
    restarting,
    saved_unnamed_record,
    sort_notes,
    start_writes,
    try_since,
    written_again,
)
from .scope import SeenFromBranches, enter_container
from .stop_after import RegionStop, RunStopped, stop_after
from .store import Store
from .templates import pop_bare_effect_scope, push_bare_effect_scope

logger = logging.getLogger(__name__)

if TYPE_CHECKING:
    # Type-only imports to avoid circular imports at runtime
    from .conditional import ConditionalDefinition
    from .loop import LoopDefinition
    from .reflector import ReflectorDefinition
    from .tool import ToolDefinition
    from .use import UseDefinition


class _TreeResume(RegionResume):
    """A ``flow: tree`` group's branches: those that are *kept* are reused as they are,
    whatever is saved of them. A run that starts in one of them reuses no other."""

    def __init__(self, resume: Resume, runtime_config: Mapping[str, Any], kept: frozenset[int]) -> None:
        super().__init__(resume, runtime_config)
        self._kept = kept

    def reuses(self, index: int, node: Any) -> bool:
        return index in self._kept or (self.asks_nodes and super().reuses(index, node))


class TreeExecutionError(RuntimeError):
    """Raised when one or more effects fail during parallel (tree) execution."""

    def __init__(self, errors: list[Exception]) -> None:
        self.errors = errors
        super().__init__(self._format())

    def _format(self) -> str:
        if len(self.errors) == 1:
            return str(self.errors[0])
        parts = [f"{len(self.errors)} effects failed in parallel:"]
        for i, err in enumerate(self.errors, 1):
            # Each entry is wrapped in a RuntimeError to carry the failing
            # child's path (#289); show the original error's own type,
            # which is what the author's exception handling actually cares
            # about, not the wrapper's. A process's non-zero exit reads as
            # the `RuntimeError` it is a subclass of (#963).
            original = err.__cause__ or err
            parts.append(f"  [{i}] {_shown_type(original)}: {err}")
        return "\n".join(parts)


def _shown_type(exc: BaseException) -> str:
    if isinstance(exc, EndedBefore):
        return exc.shown_type
    return RuntimeError.__name__ if isinstance(exc, ProcessExitError) else type(exc).__name__



def _now_iso() -> str:
    return datetime.now(timezone.utc).isoformat()


def _error_text(exc: BaseException) -> str:
    """Human-readable text for *exc* on this dynamic's own ``meta.error`` —
    never empty.

    A bare ``KeyboardInterrupt``/``SigTermInterrupt``/``SigHupInterrupt``/
    ``RunCancelledBySignal``
    (what a real signal, or a cancelled worker-thread wait, raises — see
    ``core.cancellation``) stringifies to ``''``. Left as ``str(exc)``, an
    interrupted dynamic's own ``meta.error`` would then be falsy — exactly
    what ``core.resume.effect_completed_ok`` (``completed_at`` set *and* no
    ``error``) reads as "finished cleanly" — so `cof run --resume` would
    skip its still-unfinished children as if this dynamic had completed
    normally (#356 follow-up). Same wording ``runtime_shim.run``'s own
    top-level ``RunResult.error`` already uses for the identical case, so a
    container's `meta.error` and the run's own top-level error read the
    same way for the same interrupt.

    A ``RunCancelledBySignal`` a worker thread's own poll raised carries a
    message of its own ("run cancelled", "run cancelled during backoff"),
    which would otherwise be read back verbatim. Every container uses the
    signal-name wording instead, whichever thread noticed the cancellation,
    the same as the root and as electricity (#796).
    """
    if isinstance(exc, RunCancelledBySignal):
        exc = RunCancelledBySignal()
    text = str(exc)
    if text:
        return text
    if isinstance(exc, Exception):
        return repr(exc)
    from ..cli.interrupts import SigHupInterrupt, SigTermInterrupt

    if isinstance(exc, (RunCancelledBySignal, RunLimitInterrupt)):
        limit_error = get_token().limit_error()
        if limit_error is not None:
            return limit_error
    signum = get_token().signum
    sigterm = isinstance(exc, SigTermInterrupt) or signum == signal.SIGTERM
    sighup = isinstance(exc, SigHupInterrupt) or (
        signum is not None and signum == getattr(signal, "SIGHUP", None)
    )
    if sigterm:
        return "Interrupted (SIGTERM)"
    if sighup:
        return "Interrupted (SIGHUP)"
    return "Interrupted (Ctrl-C/SIGINT)"


EffectDef = Union[
    "DynamicDefinition",
    PromptDefinition,
    "ReflectorDefinition",
    "ConditionalDefinition",
    "LoopDefinition",
    "ToolDefinition",
    "UseDefinition",
]


@dataclass
class AncestorContext:
    """Tracks a running parent/grandparent container for live elapsed-time display."""

    name: str
    icon: str
    color: str
    start: float  # time.monotonic()
    indent: str


def _render_ancestors(ancestors: list[AncestorContext], spinner_chars: str) -> list[str]:
    """Render ancestor context lines with live count-up timers."""
    now = time.monotonic()
    char = spinner_chars[int(now * 8) % len(spinner_chars)]
    lines: list[str] = []
    for a in ancestors:
        elapsed = _elapsed_str(now - a.start)
        lines.append(
            f"{a.indent}[info]{char}[/info] [{a.color}]{a.icon}[/{a.color}]"
            f" {a.name} [dim]{elapsed}[/dim]"
        )
    return lines


def region_effect_names(effects: Sequence[Any]) -> frozenset[str]:
    """The effect names that write straight into the enclosing container's
    own namespace -- every named effect in *effects*, plus (because it has
    no namespace of its own to write into instead) the names an unnamed
    ``if``'s own branches or an unnamed loop's own body write there too, at
    any depth through further unnamed ``if``/loop nesting (#778). A named
    ``if``/loop, like a nested ``dynamic``/``use``/``reflector``, owns its
    own node and its children's names stay out of this set.
    """
    from .conditional import ConditionalDefinition
    from .loop import LoopDefinition

    names: set[str] = set()
    for e in effects:
        name = getattr(e, "name", None)
        if isinstance(name, str):
            names.add(name)
        elif isinstance(e, ConditionalDefinition):
            names |= region_effect_names(e.then_effects)
            names |= region_effect_names(e.else_effects)
        elif isinstance(e, LoopDefinition):
            names |= region_effect_names(e.body)
    return frozenset(names)


def saved_effect_node(effect: Any, *, store: Store, record_key: str | None) -> Any:
    """What *store* holds of *effect* from an earlier run: its node or, for an
    unnamed ``if`` or loop, its record in the shape of one. None for an
    unnamed report, which leaves nothing behind, and for an effect whose node an
    earlier step with the same name left."""
    from .conditional import ConditionalDefinition
    from .loop import LoopDefinition

    name = getattr(effect, "name", None)
    if isinstance(name, str) and name:
        in_branch = bool(store.branch_of)
        return own_node(store.record_node, store.state, record_key, name, in_branch=in_branch)
    if isinstance(effect, (ConditionalDefinition, LoopDefinition)):
        record = saved_unnamed_record(
            store.record_node,
            record_key,
            kind="if" if isinstance(effect, ConditionalDefinition) else "loop",
            steps=region_effect_names([effect]),
        )
        return {"meta": record}
    return None


@dataclass(frozen=True)
class DynamicDefinition:
    name: str
    effects: Sequence[EffectDef]
    flow: Literal["chain", "tree"] = "chain"

    # Cleanup effects run after ``effects`` completes, win or lose, and on a
    # Ctrl-C/cancellation (best effort, then the cancellation still
    # propagates). Always sequential, regardless of this dynamic's own
    # ``flow``. Only legal here and on the document root (``compiler``
    # raises on any other effect type) — see guidebook ch. 6.
    finally_effects: Sequence[EffectDef] = ()

    # Tree flow only. None (default) runs every child at once, as before
    # this field existed; set, it bounds the worker pool.
    max_concurrency: int | None = None

    # Tree flow only. True cancels children that have not yet started once
    # one fails; chain flow already stops at the failing child (see
    # ``execute``) so this has no effect there.
    stop_on_error: bool = False

    # Error behavior for a failure anywhere inside this dynamic that is not
    # itself absorbed by a child's own on_error: 'fail' propagates to this
    # dynamic's own parent (the default); 'skip'/'continue' record the error
    # on this dynamic's own meta and let the parent carry on, the same
    # degradation a leaf effect's on_error gives (see guidebook ch. 6).
    on_error: Literal["fail", "skip", "continue"] = "fail"

    # `cof run --resume` (#590): 'restart' runs an unfinished saved dynamic
    # from its first effect in a fresh state instead of continuing at its
    # first unfinished effect. A finished one is skipped either way.
    resume: ResumeMode = "continue"

    # Free-form metadata, recorded on this dynamic's own meta. Observability
    # tagging, not behavior.
    labels: Mapping[str, Any] | None = None

    # False = skip execution (whole subtree) and write a disabled node.
    enabled: bool = True

    # This document's own declared `prompts:` (#396) — only ever populated
    # on the root `DynamicDefinition` a `core.compiler.compile_orchestration`
    # call returns; always empty on a nested `dynamic` effect (it has no
    # declarations of its own, and inherits none — see the module's own
    # `prompts:` docs). Threaded into `runtime_config` by the caller, not
    # read from here at render time.
    prompts: Mapping[str, str] = field(default_factory=dict)

    # Every effect name this document's tree contains anywhere (#396) —
    # same lifecycle as `prompts` above: only populated on the root, threaded
    # into `runtime_config` by the caller. Lets `{{> name}}`'s runtime
    # expansion (`core.prompt_compose._resolve_effect_text`) tell "this is a
    # real effect that simply has not written its value yet" (an untaken
    # `if` branch, a `flow: tree` sibling, one later in the chain — renders
    # "", like a bare `{{{prime.x.value}}}` miss) apart from a genuinely
    # unknown name (a backstop error, for a generated/`use: inline` document
    # that skipped `cof check`'s own, scope-aware name validation).
    effect_names: frozenset[str] = field(default_factory=frozenset)

    # An optional Mustache template (#861), rendered against the same
    # context its own children see, right before this dynamic's own
    # start fires. See core.label.render_effect_label.
    label: str | None = None


class DynamicRuntime:
    def __init__(
        self,
        definition: DynamicDefinition,
        *,
        adapter: Adapter,
        model: str,
        model_locked: bool = False,
        runtime_config: dict[str, Any] | None = None,
        dry_run: bool = False,
        timeout_seconds: int | None = None,
        verbose: bool = False,
        # Gates the single updating loop-progress line (``shots 7/32, ~4
        # min left``) a verbose interactive run prints — distinct from
        # ``verbose`` itself because it additionally requires a TTY and
        # neither ``--quiet`` nor ``--json`` (see cli.app's run commands,
        # the only place that knows both). Forwarded to every child runtime
        # the same way ``verbose`` is, so a loop nested arbitrarily deep
        # still gets it.
        progress_display: bool = False,
        depth: int = 0,
        ancestors: list[AncestorContext] | None = None,
        label_prefix: str | None = None,
        resume: Resume = False,
    ):
        self.defn = definition
        self.adapter = adapter
        self.model = model
        # See PromptRuntime: the run default was pinned by ``--model`` or a
        # profile's run-level ``model:``, so the complexity router defers to
        # it. Containers only carry the flag down to the prompts they run.
        self.model_locked = model_locked
        self.runtime_config = runtime_config or {}
        self.dry_run = dry_run
        self.timeout_seconds = timeout_seconds
        self.verbose = verbose
        self.progress_display = progress_display
        self.depth = depth
        self._ancestors = ancestors or []
        # Set by an enclosing ``use`` effect so this dynamic's own leaf
        # effects (prompt/tool/use) can be traced back to the invocation
        # that spawned them — see ``_child_display_name`` and
        # ``UseRuntime.execute``.
        self._label_prefix = label_prefix
        # ``cof run --resume``: when true, ``_execute_effect`` skips a child
        # whose own node already finished without error, reusing it as-is —
        # see ``core.resume``. Carried down into every nested ``dynamic``/
        # ``loop`` this instance constructs, so the skip applies at any
        # depth a chain of ``dynamic``s reaches. A ``reflector``
        # child continues in a plan that hasn't ended, and otherwise plans
        # again. A ``use`` child continues inside its child when the saved
        # state has the child's steps (#567, #1230; see
        # ``UseRuntime.execute``). A ``conditional`` continues inside the
        # branch its saved node took when its condition selects that branch
        # again (#573).
        self.resume = resume
        #: Whether a step has begun, and isn't only reused.
        self._has_run = False

    def execute(
        self,
        *,
        store: Store,
        ctx_override: dict[str, Any] | None = None,
        in_body: bool = False,
    ) -> None:
        if self.resume is True and self.defn.resume == "restart":
            # `resume: restart` (#590): a finished node was already skipped
            # by the parent, so this one is unfinished. Drop what it saved
            # and run it from its first effect, like a fresh run.
            self.resume = False
            store.state.pop(self.defn.name, None)
        self.runtime_config = restarting(self.runtime_config, self.defn)
        dyn = store.ensure_dict(self.defn.name)
        dyn.setdefault("value", None)
        meta = dyn.get("meta")
        if not isinstance(meta, dict):
            meta = {}
            dyn["meta"] = meta
        # Only that of a document: a finished group in one is skipped by what is around it.
        had_finished = self.resume is True and effect_completed_ok(dyn)
        if not self.resume:
            forget_unnamed_records(dyn)
        since = try_since(self.runtime_config) if self.resume is True else None
        if since is None:
            meta.pop(FAILED_BRANCHES, None)

        meta.update(
            {
                "created_at": _now_iso(),
                "completed_at": None,
                "adapter": getattr(self.adapter, "name", "unknown"),
                "model": self.model,
                "tokens_sent": None,
                "tokens_received": None,
                "error": None,
                "flow": self.defn.flow,
                "dry_run": self.dry_run,
                "labels": dict(self.defn.labels) if self.defn.labels else None,
            }
        )
        meta.pop("finally_error", None)
        meta.pop(CUT_OFF, None)

        if self.defn.flow not in ("chain", "tree"):
            meta["error"] = f"Unsupported flow: {self.defn.flow}"
            meta["completed_at"] = _now_iso()
            dyn["value"] = False
            raise ValueError(meta["error"])

        if ctx_override is not None:
            ctx_override = enter_container(
                ctx_override,
                store=store,
                name=self.defn.name,
                node=dyn,
                in_body=in_body,
            )

        # An optional label (#861), rendered against the same context its
        # own children see -- computed the same way the real `ctx` just
        # below is, since nothing it depends on (`ctx_override`, `dyn`) has
        # changed yet between here and there.
        label_ctx = (
            store.state if ctx_override is None else {**ctx_override, self.defn.name: dyn}
        )
        label, label_warning = render_effect_label(self.defn.label, label_ctx)
        if label_warning:
            logger.warning("Dynamic %r: %s", self.defn.name, label_warning)
        if label:
            meta["label"] = label
        else:
            meta.pop("label", None)

        # Below the unsupported-flow guard, which rejects the container
        # before it ever dispatches: a container that cannot run announces
        # neither start nor complete.
        store.fire_effect_start(self.defn.name, dyn)

        # A container parent (loop body, conditional branch, enclosing dynamic)
        # hands down the context its own children render against — iteration
        # bindings, root inputs, absolute state paths. This dynamic's own
        # effects write straight into it, live, with no overlay of its own:
        # a bare reference to one of this dynamic's own children resolves
        # through `core.templates`'s own fallback, via this dynamic's own
        # self-alias -- the single flat `self.defn.name: dyn` key below --
        # never a dotted path built from an ancestor's own name. Bare and
        # dotted land on the same live node either way, reached
        # differently: bare through the self-alias chain, dotted through
        # `child_store.state`'s own nesting (#778).
        #
        # `ctx_override` is widened with only this dynamic's own entry in
        # *store* (``store.state[self.defn.name]`` -- the very ``dyn`` dict
        # just below, live), never with the rest of *store*'s own state (the
        # caller's full namespace, this dynamic's own siblings included):
        # pre-#778, a bare ``{{<this dynamic's own name>.<child>.value}}``
        # already worked from one of this dynamic's own children this way
        # (see test_nested_dynamic_in_loop_still_sees_root_inputs_and_
        # siblings), and that keeps working -- but merging the *whole* of
        # *store*'s state the way the pre-#778 line did also leaked every
        # one of this dynamic's own siblings in as bare top-level names,
        # which outranks the new fallback below for any name this
        # dynamic's own child happens to share with one of them, so a
        # nearest-wins lookup would disagree between bare and dotted
        # (#778). The dotted
        # `prime.*` path was never affected either way; it is the same
        # live `ctx["prime"]` regardless.
        ctx = (
            store.state
            if ctx_override is None
            else {**ctx_override, self.defn.name: dyn}
        )
        child_store = store.child(self.defn.name)
        child_store.noted = start_writes(
            dyn, self.defn.effects, self.defn.finally_effects, goes_on=bool(self.resume)
        )
        if self.resume is True and since is None:
            # It runs again as a whole, whatever the body does.
            self._forget_cleanup(region_effect_names(self.defn.finally_effects), child_store)
        if ctx_override is None:
            # A document of its own: its paths begin with this name.
            child_store.scope_names = (self.defn.name,)
        # `finally:` shares this dynamic's own child_store namespace and
        # scope (compiler.py), so its own names count too -- a `finally:`
        # effect can shadow, or be shadowed by, a body effect the same way
        # two body effects can shadow each other. This dynamic's own entry
        # on the bare-reference chain (`core.templates`) carries both: a
        # bare head naming one of them resolves to this dynamic's own
        # self-alias plus the rest of the reference, nearest container
        # first -- never a dotted path built from an ancestor's own name.
        # `isolated=True` starts a
        # fresh chain rooted at this dynamic's own name instead of nesting
        # under whatever chain is already running -- the document's real
        # root, and a `use`/reflector/decomposition child's own root (each
        # always called with `ctx_override=None`, like the root itself)
        # share nothing with their caller's own effect names.
        own_names = region_effect_names(self.defn.effects) | region_effect_names(
            self.defn.finally_effects
        )
        bare_scope_token = push_bare_effect_scope(
            own_name=self.defn.name,
            own_effect_names=own_names,
            isolated=ctx_override is None,
        )

        try:
            # Build ancestor context for children (this dynamic is now a parent).
            # Skip depth 0 — that's the invisible root "prime" container.
            t0 = time.monotonic()
            self._child_ancestors = list(self._ancestors)
            if self.depth > 0:
                icon, color = _EFFECT_STYLE.get(f"dynamic:{self.defn.flow}", ("⬡", "blue"))
                self._child_ancestors.append(AncestorContext(
                    name=self.defn.name,
                    icon=icon,
                    color=color,
                    start=t0,
                    indent="  " * (self.depth - 1),
                ))

            body_exc: BaseException | None = None
            try:
                if self.defn.flow == "chain":
                    # `cof run --resume`: positional, not per-effect. Skipping
                    # stops for good the moment one effect in this chain isn't
                    # resumed whole — whatever an old run's later nodes show,
                    # they're either past the point this run actually diverged
                    # from (a stale leftover, #270 F2) or sit after a failure
                    # that on_error absorbed (also stale: the chain kept going
                    # past it last time, so this run must too). A disabled
                    # effect doesn't count: it's a deterministic no-op this run
                    # regardless of resume, not a sign the position is stale.
                    region = RegionResume(self.resume, self.runtime_config)
                    if region.asks_nodes:
                        forget_what_runs_again(
                            self.defn.effects,
                            store=child_store,
                            runtime_config=self.runtime_config,
                        )
                    stop = RegionStop(
                        self.runtime_config,
                        region,
                        partial(forget_effects, self.defn.effects, store=child_store),
                    )
                    for idx, effect in enumerate(self.defn.effects):
                        # A cancelled run must not start the chain's next effect
                        # (#356) — the only way this chain itself ever notices,
                        # when it is running on a tree-flow worker thread rather
                        # than the main thread a real signal interrupts directly.
                        get_token().check(done=stop.stopping)
                        effect_path = self._effect_path(effect=effect, index=idx)
                        question_only = stop.only_asks(effect)
                        outcome = None
                        try:
                            outcome = self._execute_effect(
                                effect,
                                store=child_store,
                                ctx=ctx,
                                region=region,
                                index=idx,
                                record_key=str(idx),
                                question_only=question_only,
                                )
                        except RunStopped:
                            stop.ended_inside()
                            raise
                        except Exception as e:
                            stop.failed()
                            wrapped = RuntimeError(f"{effect_path}: {e}")
                            copy_signal_outranked_tag(e, wrapped)
                            raise wrapped from e
                        finally:
                            # Nothing of a step that is reused is new.
                            if store.on_write and outcome != "resumed":
                                store.on_write(store.root_state)
                        if outcome == "ran":
                            region.ran()
                        stop.after(was_set=idx == region.set_at)
                    stop.at_the_end()
                else:
                    tree_errors: list[Exception] = []
                    # The branches in which `--until`'s step ended.
                    tree_stopped: list[int] = []

                    # Build animated per-effect tracker for verbose display
                    tree_tracker: _TreeStatus | None = None
                    if self.verbose and self.defn.effects:
                        tracker_items = []
                        for effect in self.defn.effects:
                            _tl = _effect_type_label(effect)
                            _icon, _color = _EFFECT_STYLE.get(_tl, ("·", "white"))
                            _ename = getattr(effect, "name", None) or "?"
                            tracker_items.append((_ename, _icon, _color))
                        tree_tracker = _TreeStatus(
                            items=tracker_items,
                            indent="  " * self.depth,
                            ancestors=self._child_ancestors,
                        )

                    if tree_tracker is not None:
                        from rich.live import Live

                        live_ctx: Any = _live_region(
                            lambda: Live(
                                tree_tracker,
                                refresh_per_second=10,
                                transient=True,
                                console=_console,
                            )
                        )
                    else:
                        live_ctx = nullcontext()

                    # Give each thread its own isolated Store so concurrent
                    # effects never mutate shared dicts.  Results are merged
                    # back into child_store sequentially after all futures
                    # complete; observers see each branch as it runs (see
                    # Store.parallel_branches).
                    isolated_stores = child_store.parallel_branches(
                        len(self.defn.effects)
                    )

                    def bring_together() -> None:
                        """What the branches wrote goes to the group's node, in their order."""
                        with child_store._lock:
                            sort_notes(child_store.record_node)
                            for isolated in isolated_stores:
                                child_store.state.update(isolated.state)

                    # `cof run --resume`: a branch store starts life as
                    # ``state={}`` (Store.parallel_branches), so without this
                    # ``_execute_effect``'s own skip check (`store.state.get`)
                    # could never see a finished node from a prior run — tree
                    # children would always rerun. Seed the one key each branch
                    # is actually responsible for from the pre-existing
                    # child_store (which, under resume, still carries the
                    # earlier run's children) before dispatch.
                    placed = self.resume if isinstance(self.resume, Cursor) else None
                    kept_branches: frozenset[int] = frozenset()
                    begin_again: set[int] = set()
                    if placed:
                        # `cof run --from`: the place says which branches are
                        # reused; the one that holds the step gets its nodes.
                        at = placed.level["at"]
                        kept_branches = frozenset(placed.level["keep"])
                        if placed.level.get("done"):
                            kept_branches |= {at}
                        for idx in {*kept_branches, at}:
                            for region_name in region_effect_names([self.defn.effects[idx]]):
                                if region_name in child_store.state:
                                    node = child_store.state[region_name]
                                    # A copy where it goes on: the other branches read
                                    # the state with this node in it.
                                    isolated_stores[idx].state[region_name] = (
                                        node if idx in kept_branches else deepcopy(node)
                                    )
                    elif self.resume:
                        sharing = self._branches_that_share_a_name()
                        if had_finished and self._have_all_ended_well(sharing, child_store):
                            kept_branches = frozenset(sharing)
                        else:
                            begin_again = sharing
                            self._forget_branches(sharing, child_store)
                        for idx, effect in enumerate(self.defn.effects):
                            if idx in begin_again:
                                continue
                            branch_name = getattr(effect, "name", None)
                            if not isinstance(branch_name, str):
                                saved = saved_effect_node(
                                    effect, store=child_store, record_key=str(idx)
                                )
                                is_completed = is_over(saved, since)
                                if is_completed or self._goes_on_without_a_name(effect, saved):
                                    for region_name in region_effect_names([effect]):
                                        if region_name in child_store.state:
                                            node = child_store.state[region_name]
                                            isolated_stores[idx].state[region_name] = (
                                                node if is_completed else deepcopy(node)
                                            )
                                else:
                                    # It begins again, without the nodes of its steps.
                                    forget_names(
                                        region_effect_names([effect]),
                                        str(idx),
                                        store=child_store,
                                        since=first_started_at(self.runtime_config),
                                    )
                                    forget_unnamed_record(dyn, str(idx))
                                if not is_completed:
                                    # The other branches don't see what runs again in it.
                                    forget_what_runs_again_in(
                                        effect,
                                        str(idx),
                                        store=isolated_stores[idx],
                                        runtime_config=self.runtime_config,
                                    )
                                continue
                            existing = child_store.state.get(branch_name)
                            if is_over(existing, since):
                                isolated_stores[idx].state[branch_name] = existing
                            elif existing is not None and (can_go_on(effect) or is_question(effect)):
                                # It goes on inside, as in a chain. A copy: the other
                                # branches show the state with this node in it meanwhile.
                                isolated_stores[idx].state[branch_name] = deepcopy(existing)
                            elif since is None:
                                # It begins again. (After a restart, its node says that it had begun.)
                                forget_names(
                                    [branch_name],
                                    str(idx),
                                    store=child_store,
                                    since=first_started_at(self.runtime_config),
                                )

                    failed_before: set[int] = set()
                    has_begun: set[int] = set()
                    if since is not None:
                        for idx, failure in self._failed_before(child_store, begin_again, since):
                            failed_before.add(idx)
                            if not (tree_errors and self.defn.stop_on_error):
                                tree_errors.append(self._of_branch(idx, failure))
                        has_begun = {
                            idx
                            for idx, effect in enumerate(self.defn.effects)
                            if self._has_begun(effect, store=child_store, index=idx, since=since)
                        }

                    # An empty tree runs nothing, like an empty chain;
                    # ThreadPoolExecutor itself refuses max_workers=0. Unset
                    # max_concurrency keeps every child running at once, as
                    # before this field existed; set, it bounds the pool.
                    if self.defn.max_concurrency is None:
                        max_workers = max(1, len(self.defn.effects))
                    else:
                        max_workers = max(
                            1, min(self.defn.max_concurrency, len(self.defn.effects))
                        )

                    # One signal, before any branch starts, naming how many can
                    # ever be concurrently pending — bounded by max_concurrency,
                    # since that's the real ceiling the pool enforces, not the
                    # total item count — lets a listener (MCP's RunManager) wait
                    # for a real completion/pause count instead of guessing from
                    # a debounce window (#237); the true branch total goes along
                    # for `--events` (#423).
                    store.fire_concurrent_dispatch(
                        self.defn.name,
                        min(max_workers, len(self.defn.effects)),
                        len(self.defn.effects),
                    )

                    # Tree semantics: all effects run concurrently against the same
                    # deterministic snapshot from dynamic start, not sibling
                    # writes. A shallow overlay (`dict(ctx)`), not a per-run
                    # deepcopy(ctx) — cheap regardless of how large the run
                    # state is (#318), for the same reason the tree each loop's
                    # overlay is safe (#268): every write lands in a branch's own
                    # isolated Store (below), never in ctx itself, and every
                    # value a branch reads out of ctx and hands to a tool/prompt
                    # is already a fresh copy by the time it leaves this process
                    # (template rendering stringifies it; params_json
                    # round-trips it through json.loads). See
                    # tests/core/test_dynamic_tree_shallow_overlay.py for the
                    # isolation this relies on.
                    tree_ctx = SeenFromBranches(
                        child_store._lock, call_path(child_store, None)
                    ).now(ctx)

                    # Set by a worker that just failed, before it re-raises
                    # (see _execute_branch), so the *same* worker thread checks
                    # it before taking its next queued child — no race against
                    # the main thread's own cancellation below, which only
                    # reaches children a free worker hasn't already started.
                    stop_event = (
                        threading.Event() if self.defn.stop_on_error else None
                    )
                    if stop_event is not None and tree_errors:
                        stop_event.set()

                    with live_ctx:
                        # Deliberately not ``with ThreadPoolExecutor(...) as
                        # executor:`` — ``Executor.__exit__`` unconditionally
                        # calls ``shutdown(wait=True)`` on the way out of a
                        # ``with`` block, exception or not. That would silently
                        # re-block the main thread on every already-running
                        # branch's own worker thread even after the
                        # cancellation path below already called
                        # ``shutdown(wait=False, cancel_futures=True)`` — for
                        # as long as it takes that branch's killed subprocess to
                        # actually be noticed, which is ordinarily instant but,
                        # under heavy CPU load, is itself just another
                        # unbounded wait while this run is armed (#385 follow-
                        # up: load-testing the as_completed fix caught exactly
                        # this). Managing shutdown explicitly means the
                        # cancellation path's own non-blocking shutdown is the
                        # only one that ever runs.
                        executor = ThreadPoolExecutor(max_workers=max_workers)
                        # Built empty, before the try, and filled by a plain
                        # loop rather than a dict comprehension (issue #385): a
                        # ``KeyboardInterrupt``/``RunCancelledBySignal``
                        # landing mid-comprehension left this name unbound, so
                        # the ``except`` below calling ``futures.keys()`` raised
                        # ``UnboundLocalError`` instead — an ordinary
                        # ``Exception``, not a cancellation, so the outer
                        # ``is_cancellation`` check misreported it as a plain
                        # failure. Filling it incrementally also means any
                        # branch already submitted before that happens is still
                        # waited for below, not silently dropped.
                        futures: dict = {}
                        # Second line of defense (#555 follow-up): every
                        # future the pool actually accepted, appended inside
                        # the same `deferred_signal_region` as the submit
                        # call that returned it below -- independent of
                        # `futures` itself ever recording it, so the
                        # cancellation path still waits for (and can cancel)
                        # a branch even if some other bug kept it out of
                        # `futures`.
                        all_submitted: list = []
                        try:
                            # Each branch's own ``isolated_stores[idx]`` resets
                            # its path prefix (Store.parallel_branches), so a
                            # model call inside it would otherwise lose this
                            # dynamic's own absolute path — pushed here, before
                            # ``submit_with_context`` copies the submitting
                            # thread's contextvars into the worker (#362).
                            # ``child_store`` directly, not ``self.defn.name`` on
                            # the outer ``store`` — see loop.py's own tree-flow
                            # dispatch for why (#370).
                            with nested_container(child_store, None):
                                for idx, effect in enumerate(self.defn.effects):
                                    if idx in failed_before:
                                        store.fire_branch_settled(self.defn.name)
                                        continue
                                    # One `deferred_signal_region` around both
                                    # the submit and recording its future
                                    # (#555 follow-up): `submit_with_
                                    # context` itself asserts the caller
                                    # already holds one rather than opening
                                    # its own narrower one that would raise
                                    # before `future` -- let alone `futures`
                                    # -- is ever bound, silently losing a
                                    # branch the pool already started running.
                                    with deferred_signal_region():
                                        future = submit_with_context(
                                            executor,
                                            self._execute_branch,
                                            effect,
                                            store=isolated_stores[idx],
                                            ctx=tree_ctx,
                                            index=idx,
                                            region=_TreeResume(
                                                False if idx in begin_again else self.resume,
                                                self.runtime_config,
                                                kept_branches,
                                            ),
                                            tree_stopped=tree_stopped,
                                            # One that had begun goes on, whatever has failed.
                                            stop_event=stop_event,
                                            is_begun=idx in has_begun,
                                            tracker=tree_tracker,
                                        )
                                        all_submitted.append(future)
                                        futures[future] = idx
                            self._await_tree_branches(
                                futures, tree_errors=tree_errors, store=store
                            )
                            # ``stop_on_error`` breaks out of that drain after
                            # the first failure (#385) while other
                            # branches can still be running — their futures
                            # are only *cancelled* if the pool hasn't dequeued
                            # them yet, never force-stopped. Waiting for them
                            # here, inside this ``try``, means a signal that
                            # lands on one of those still-running workers
                            # reaches the ``except BaseException`` below
                            # instead of leaving while a branch still runs.
                            #
                            # `all_submitted`, not `futures.keys()` (#555
                            # follow-up): a strict superset, so this still
                            # waits for a branch even if some other bug kept
                            # it out of `futures` itself.
                            wait_for_cancelled_branches(all_submitted)
                            self._raise_what_stopped(all_submitted)
                            # Every future is done, so this only reaps finished worker
                            # threads. It is one region with the merge: a signal in
                            # between would lose what the branches did.
                            with deferred_signal_region():
                                executor.shutdown(wait=True)
                                bring_together()
                        except BaseException:
                            # Cancellation (SIGINT/SIGTERM): a future the
                            # pool has not yet dequeued must never start
                            # (#356) — ``cancel_futures`` is what makes that
                            # true. Not ``wait=True`` (see above: unbounded,
                            # and risks the hang #385 found) — but not a bare
                            # ``wait=False`` with no wait at all either:
                            # ``wait_for_cancelled_branches`` below waits
                            # (with no total time limit, only its own polled
                            # wait — see that function's own docstring) for
                            # every already-running branch's worker thread to
                            # actually notice its just-killed subprocess and
                            # return before this re-raises.
                            #
                            # One region around both calls, not two:
                            # `shutdown(cancel_futures=True)` itself calls
                            # `Future.cancel()` on every not-yet-dequeued
                            # future -- it dequeues
                            # those with its own `get_nowait()`, so no worker
                            # races it for them, but that `cancel()` still
                            # touches each one's own lock a worker could be
                            # mid-release of, the same #555 exposure. If the
                            # region ended here instead, a first signal
                            # landing during `wait_for_cancelled_branches`
                            # would raise immediately and cut that wait
                            # short: `sigterm_as_interrupt`'s own `finally`
                            # would then reset the token while an already-
                            # running branch the kill can't reach is still
                            # mid-step, letting it pass its next `check()` and
                            # start the next one after cancellation was
                            # already reported. Keeping both calls in one
                            # region means `check_deferred_signal` (polled by
                            # `as_completed_promptly` inside the wait) leaves
                            # the signal's exception parked until every
                            # already-submitted branch has actually finished
                            # and this region's own exit raises it -- a
                            # second signal still ends the process at once,
                            # region or not.
                            #
                            # When this `except` was entered by something
                            # other than a signal (`executor.submit` itself
                            # raising, or an observer callback raising) and a
                            # first signal then lands during the wait: the
                            # region's exit raises that signal's exception,
                            # chained (via the implicit `__context__` this
                            # `except` clause is already handling) onto the
                            # original one, and it is the signal's exception
                            # -- not the original -- that reaches `runtime_
                            # shim` and picks the exit code (130/143/129): a
                            # cancelled run reports cancellation, with the
                            # original failure preserved as context rather
                            # than lost.
                            with deferred_signal_region():
                                executor.shutdown(wait=False, cancel_futures=True)
                                wait_for_cancelled_branches(all_submitted)
                                # What the branches did is what a `--resume` keeps.
                                bring_together()
                            raise

                    if store.on_write:
                        store.on_write(store.root_state)

                    until = stop_after(self.runtime_config)
                    if placed and placed.level.get("done") and until and until.already_set:
                        tree_stopped.append(placed.level["at"])
                    if tree_stopped and not tree_errors:
                        raise RunStopped
                    if tree_stopped and until is not None:
                        until.hand_on()

                    if tree_errors:
                        exc = TreeExecutionError(tree_errors)
                        exc.__cause__ = tree_errors[0]
                        raise exc

            except BaseException as e:
                # Caught as BaseException, not Exception, so a Ctrl-C/
                # cancellation (KeyboardInterrupt/SystemExit) still runs this
                # dynamic's own `finally:` on the way out (best effort) — see
                # the cancellation check below, which re-raises it regardless
                # of on_error.
                body_exc = e

            stopped = body_exc if isinstance(body_exc, RunStopped) else None
            if stopped is not None:
                body_exc = None
            finally_exc: BaseException | None = None
            if self.defn.finally_effects:
                # Read before `finally:` starts (#796): a real signal handler
                # still runs (and raises, or kills a tracked process) on the
                # main thread no matter what `get_token().cleanup()`
                # suppresses below, so a signal landing *during* an otherwise-
                # successful `finally:` leaves no exception for the `except`
                # below to catch -- it must be recognised from the token
                # itself afterwards instead.
                was_set_before_finally = get_token().is_set()
                try:
                    # Suppress this run's own cancellation check for the
                    # duration of `finally:` (#356) — a `finally:`
                    # must still run in full after Ctrl-C/SIGTERM, including
                    # any nested dynamic/loop/use/conditional it contains, not
                    # abort the moment one of them polls the already-cancelled
                    # token. See CancellationToken.cleanup.
                    with get_token().cleanup():
                        self._execute_chain(
                            self.defn.finally_effects,
                            store=store,
                            child_store=child_store,
                            ctx=ctx,
                            # No distinct 'finally' label segment: a finally effect
                            # writes into the same child_store namespace as the body
                            # (same state path a same-named body effect would have),
                            # so the wrapped error's path should match the state
                            # tree it actually names, not a '.finally.' segment that
                            # isn't really there (issue #272).
                            label=self.defn.name,
                            since=since,
                        )
                except BaseException as fe:
                    finally_exc = fe
                else:
                    # A signal arriving while this `finally:` ran (#796): the
                    # running cleanup step finished instead of being killed
                    # (`CancellationToken.track`), so nothing inside this
                    # `finally:` ever raised -- but the run still ends
                    # interrupted once cleanup is done, with this signal's
                    # exit code. Never true when the token was *already* set
                    # before `finally:` started (the body's own interruption,
                    # if any, is already `body_exc`).
                    # Never true either while an outer `finally:` is still the
                    # one running this one as one of its own cleanup steps
                    # (`in_cleanup()`): raising here would abandon that outer
                    # `finally:`'s own remaining steps the moment this nested
                    # one returns (#796). The outermost `cleanup()` scope's own
                    # exit raises the parked signal once every nested
                    # `finally:` is actually done.
                    if (
                        not was_set_before_finally
                        and get_token().is_set()
                        and not get_token().in_cleanup()
                        # A limit ends no run whose work is done; if it
                        # isn't, the next step asks the token.
                        and get_token().limit_error() is None
                    ):
                        # No message, deliberately: `_error_text` stringifies
                        # this to `str(exc)` first, and a non-empty message
                        # here would read back as this dynamic's own
                        # `meta.error` verbatim instead of the standard
                        # "Interrupted (SIGTERM)"/... wording every other
                        # interrupt uses.
                        finally_exc = RunCancelledBySignal()

            if stopped is not None and finally_exc is None:
                # `--until`: unfinished and without an error, so that `--resume`
                # goes on from here.
                dyn["value"] = None
                meta.pop(FAILED_BRANCHES, None)
                store.fire_effect_complete(self.defn.name, dyn)
                raise stopped

            if body_exc is not None:
                dyn["value"] = False
                note_cut_off(meta, body_exc)
                meta["error"] = _error_text(body_exc)
                if finally_exc is not None:
                    # The body's own failure is reported as-is; a finally
                    # failure on top of it is a second note, never the thing
                    # that hides the original (#272).
                    meta["finally_error"] = _error_text(finally_exc)
            elif finally_exc is not None:
                dyn["value"] = False
                note_cut_off(meta, finally_exc)
                meta["error"] = _error_text(finally_exc)
            else:
                dyn["value"] = True

            if CUT_OFF not in meta:  # Such a group can still go on.
                meta.pop(FAILED_BRANCHES, None)
            meta["completed_at"] = _now_iso()
            # Balances the start fired above, on every exit — success, a body
            # failure, a finally failure, or both.
            store.fire_effect_complete(self.defn.name, dyn)

            if body_exc is not None:
                # Anything that is not an Exception (KeyboardInterrupt, SystemExit,
                # or the MCP server's own RunCancelled(BaseException)) is a
                # cancellation: it always propagates, regardless of this
                # dynamic's own on_error, which only degrades an ordinary failure.
                is_cancellation = not isinstance(body_exc, Exception)
                if finally_exc is not None:
                    logger.warning(
                        "Dynamic %r: cleanup in 'finally' also failed (%s) after "
                        "the original failure (%s)",
                        self.defn.name,
                        finally_exc,
                        body_exc,
                    )
                if is_cancellation or self.defn.on_error == "fail":
                    if (
                        not is_cancellation
                        and finally_exc is not None
                        and not isinstance(finally_exc, Exception)
                    ):
                        # on_error: fail deliberately lets this ordinary
                        # failure win over the signal `finally_exc` itself
                        # reports (#799's own row 3) -- tagged so an ancestor
                        # (`use.py`'s own tree-branch fallback, #796) never
                        # re-detects the same still-set token and re-converts
                        # this already-settled decision back into a
                        # cancellation once body_exc propagates past it.
                        mark_signal_outranked_by_failure(body_exc)
                    raise body_exc
                # skip/continue: the same degradation a leaf effect's on_error
                # gives — the failure is recorded on this dynamic's own meta.error
                # (above) and the exception stops here instead of propagating to
                # this dynamic's parent, which runs its next effect normally.
                logger.warning(
                    "Dynamic %r: %s; on_error=%s, continuing with the next effect",
                    self.defn.name,
                    body_exc,
                    self.defn.on_error,
                )
                # A signal landing while this dynamic's own `finally:` ran, or
                # anywhere else in this run, is never lost just because
                # on_error degraded the body's own, unrelated, already-handled
                # failure (#799).
                raise_if_interrupted_outside_cleanup()
                return

            if finally_exc is not None:
                # The body succeeded; a 'finally' effect's own failure (its
                # on_error is 'fail', the default — skip/continue already
                # swallowed it inside _execute_effect) fails this dynamic the
                # same way a body failure would — unless this *dynamic's own*
                # on_error says to degrade that failure too (issue #272).
                is_cancellation = not isinstance(finally_exc, Exception)
                until = stop_after(self.runtime_config)
                if stopped is not None and until is not None:
                    until.hand_on()
                if is_cancellation or self.defn.on_error == "fail":
                    raise finally_exc
                logger.warning(
                    "Dynamic %r: finally failed (%s); on_error=%s, continuing with "
                    "the next effect",
                    self.defn.name,
                    finally_exc,
                    self.defn.on_error,
                )
                raise_if_interrupted_outside_cleanup()
                return
        finally:
            pop_bare_effect_scope(bare_scope_token)

    def ask_again(self, index: int, question: PromptDefinition, *, store: Store) -> None:
        """Runs *question* in the place of the effect at *index*, after this dynamic
        has ended: a reflector asks for its plan again, and nothing else runs. The
        dynamic starts and ends around it, as around everything that it runs."""
        self._child_ancestors = list(self._ancestors)
        node = store.ensure_dict(self.defn.name)
        meta = node["meta"]
        node["value"] = None
        meta.update(completed_at=None, error=None)
        store.fire_effect_start(self.defn.name, node)
        scope = push_bare_effect_scope(
            own_name=self.defn.name,
            own_effect_names=region_effect_names(self.defn.effects),
            isolated=True,
        )
        failure: BaseException | None = None
        try:
            self._execute_effect(
                question,
                store=store.child(self.defn.name),
                ctx=store.state,
                region=RegionResume(False, self.runtime_config),
                index=index,
            )
        except Exception as e:
            failure = RuntimeError(f"{self._effect_path(effect=question, index=index)}: {e}")
            failure.__cause__ = e
        except BaseException as e:
            failure = e
        finally:
            pop_bare_effect_scope(scope)
        node["value"] = failure is None
        if failure is not None:
            note_cut_off(meta, failure)
        meta["error"] = None if failure is None else _error_text(failure)
        meta["completed_at"] = _now_iso()
        store.fire_effect_complete(self.defn.name, node)
        if store.on_write:
            store.on_write(store.root_state)
        if failure is not None:
            raise failure

    def _await_tree_branches(
        self,
        futures: dict[Any, int],
        *,
        tree_errors: list[Exception],
        store: Store,
    ) -> None:
        """Drain *futures* as they complete, recording each branch's own
        (ordinary) failure on *tree_errors*.

        Split out from ``execute()`` so a cancellation escaping this loop
        (``as_completed_promptly``/``future.result()`` re-raising a real
        ``BaseException`` that is not one of these per-branch ``Exception``
        failures) reaches the caller's own ``except BaseException`` —
        which cancels every not-yet-started future (#356) — instead of
        being swallowed by the ordinary per-branch handling below.

        ``as_completed_promptly``, not stdlib ``as_completed``: a signal
        landing on a worker thread rather than this one must still wake
        this thread promptly enough to run its pending handler (#385
        follow-up) — see that function's own docstring.
        """
        if self.defn.stop_on_error and tree_errors:
            return  # Only the first failure counts, and that was before the restart.
        for future in as_completed_promptly(futures):
            idx = futures[future]
            try:
                future.result()
            except Exception as e:
                # Name the failing child's path, same as chain flow does
                # (#289), so a tree container's own meta.error is a
                # breadcrumb into the child either way.
                tree_errors.append(self._of_branch(idx, e))
                if self.defn.stop_on_error:
                    # stop_event (set in _execute_branch) is what actually
                    # keeps a freed worker from picking up the next queued
                    # child; this cancel() is a second line of defense for
                    # a future the pool hasn't dequeued at all yet. Neither
                    # can kill an already-running thread — the executor's
                    # own shutdown, at the call site, still waits for
                    # whatever was already running to finish before the
                    # isolated stores are merged.
                    for pending in futures:
                        if pending is not future:
                            # Wrapped in `deferred_signal_region` (#555):
                            # see the identical `executor.shutdown(...,
                            # cancel_futures=True)` call above for why a
                            # not-yet-started future's own `cancel()` is
                            # just as exposed.
                            with deferred_signal_region():
                                pending.cancel()
            finally:
                # This branch is done, whether or not it ever registered a
                # prompt — one fewer settle point a listener still needs to
                # see (#237).
                store.fire_branch_settled(self.defn.name)
            if self.defn.stop_on_error and tree_errors:
                break

    def _of_branch(self, index: int, exc: Exception) -> RuntimeError:
        path = self._effect_path(effect=self.defn.effects[index], index=index)
        wrapped = RuntimeError(f"{path}: {exc}")
        wrapped.__cause__ = exc
        copy_signal_outranked_tag(exc, wrapped)
        return wrapped

    def _failed_before(
        self, store: Store, begin_again: set[int], since: str
    ) -> list[tuple[int, EndedBefore]]:
        """The branches that had failed before the restart, in the order in which they did.
        *store* is that of the group. Those that *begin_again* aren't among them."""
        meta = store.record_node["meta"]
        noted = meta.get(FAILED_BRANCHES)
        noted = [each for each in noted if isinstance(each, dict)] if isinstance(noted, list) else []
        types = {each.get("at"): str(each.get("type")) for each in noted}
        order = {at: number for number, at in enumerate(types)}
        found = []
        for idx, effect in enumerate(self.defn.effects):
            if idx in begin_again:
                continue
            failure = failure_to_hand_on(
                effect, saved_effect_node(effect, store=store, record_key=str(idx)), since
            )
            if failure is not None:
                failure.shown_type = types.get(idx, failure.shown_type)
                found.append((idx, failure))
        found.sort(key=lambda each: order.get(each[0], len(order)))
        # Those that begin again can fail again.
        meta[FAILED_BRANCHES] = [
            {"at": idx, "type": failure.shown_type} for idx, failure in found
        ]
        if not found:
            del meta[FAILED_BRANCHES]
        return found

    def _has_begun(self, effect: EffectDef, *, store: Store, index: int, since: str) -> bool:
        saved = saved_effect_node(effect, store=store, record_key=str(index))
        meta = saved.get("meta") if isinstance(saved, dict) else None
        return bool(meta) and not of_earlier_try(meta, since)

    @staticmethod
    def _raise_what_stopped(futures: Sequence[Future[Any]]) -> None:
        """Raise the stop that ended one of *futures*, which are all done, in place of
        the failure of another one. ``_await_tree_branches`` doesn't look at those that
        end after the first failure under ``stop_on_error``, and only the main thread is
        interrupted by a signal: a tree in a branch of another one has to ask."""
        raise_if_interrupted_outside_cleanup()
        for future in futures:
            ended_by = None if future.cancelled() else future.exception()
            if ended_by is not None and not isinstance(ended_by, Exception):
                raise ended_by

    def _execute_chain(
        self,
        effects: Sequence[EffectDef],
        *,
        store: Store,
        child_store: Store,
        ctx: dict[str, Any],
        label: str | None = None,
        since: str | None = None,
    ) -> None:
        """Run *effects* in sequence, stopping at the first failure.

        This dynamic's own ``finally:`` list's only caller — ``finally``
        always runs sequentially regardless of this dynamic's own
        ``flow``, and (unlike the chain-flow body, which inlines its own
        positional ``cof run --resume`` skip logic in ``execute()``)
        never skips via ``--resume``). *since*: after a restart, the run goes on in this
        dynamic. If no step of the body ran, it had been in this ``finally:``
        already, and the steps that had ended don't run again.
        ``label`` overrides the wrapped error's path prefix, defaulting to
        this dynamic's own name — see ``_effect_path``. A ``finally``
        effect writes into the same child_store namespace as the body, so
        its own call passes this dynamic's name too (not a distinct
        ``.finally`` segment, which wouldn't match the real state tree).
        """
        container_name = label or self.defn.name
        names = region_effect_names(effects)
        goes_on = since is not None and not self._has_run
        # Whose end a node has can't be told if another step writes it, too.
        unsure = written_again(self.defn.effects, effects)
        begin_again: set[str] = set()
        if self.resume and not goes_on:
            # Those that ended did so before the body went on.
            begin_again = names
            self._forget_cleanup(names, child_store)
        elif goes_on and since is not None:
            # An earlier try did these. Cleanup runs again in each one.
            old = {name for name in names if is_from_before(child_store.state.get(name), since)}
            begin_again = old - unsure
            self._forget_cleanup(begin_again, child_store)
        for name in sorted(names):
            note_writer(
                child_store, name, "finally", goes_on=goes_on and name not in begin_again
            )

        def begin_again_from(first: int) -> None:
            later = region_effect_names(effects[first:]) - region_effect_names(effects[:first])
            self._forget_cleanup(later, child_store)
            for name in sorted(later):
                note_writer(child_store, name, "finally")

        region = RegionResume(goes_on, self.runtime_config)
        for idx, effect in enumerate(effects):
            effect_path = self._effect_path(
                effect=effect, index=idx, container_name=container_name
            )
            try:
                # `cof run --resume` (#330) never skips a `finally:` effect, even
                # if its node already completed OK in the prior run: cleanup
                # (stopping a server, releasing a lock) must run again every time
                # the body finishes, not just the first time it ever ran.
                if region.asks_nodes and region_effect_names([effect]) & unsure:
                    begin_again_from(idx)
                    region.ran()
                outcome = self._execute_effect(
                    effect,
                    store=child_store,
                    ctx=ctx,
                    region=region,
                    index=idx,
                    forgets=lambda at=idx + 1: begin_again_from(at),
                )
                if outcome == "ran":
                    region.ran()
            except Exception as e:
                wrapped = RuntimeError(f"{effect_path}: {e}")
                copy_signal_outranked_tag(e, wrapped)
                raise wrapped from e
            finally:
                if store.on_write:
                    store.on_write(store.root_state)

    def _forget_cleanup(self, names: Collection[str], store: Store) -> None:
        """No step of the ``finally:`` with one of these *names* has begun yet."""
        if not has_writes(store.record_node):
            # Nothing says which step a node is from that the body writes, too.
            names = names - written_again(self.defn.effects, self.defn.finally_effects)
        since = first_started_at(self.runtime_config)
        forget_names(names, "finally", store=store, since=since)

    def _branches_that_share_a_name(self) -> set[int]:
        """The branches of a tree that have a step's name in common with another one. The
        tree's node has only one of the two steps. So a resumed run begins all of these
        branches again, finished or not, unless the tree had finished."""
        names = [region_effect_names([effect]) for effect in self.defn.effects]
        count = Counter(name for of_branch in names for name in of_branch)
        return {
            i for i, of_branch in enumerate(names) if any(count[name] > 1 for name in of_branch)
        }

    def _have_all_ended_well(self, branches: set[int], store: Store) -> bool:
        """Whether nothing in *store* says that one of *branches* had failed, in a tree that
        had finished. ``meta.writes`` isn't asked: it can't tell about each of them."""
        for idx in branches:
            effect = self.defn.effects[idx]
            name = getattr(effect, "name", None)
            if name:
                saved = store.state.get(name)
            else:
                saved = saved_effect_node(effect, store=store, record_key=str(idx))
            if not effect_completed_ok(saved):
                return False
        return True

    def _forget_branches(self, branches: set[int], store: Store) -> None:
        """*store* keeps nothing of *branches*, which begin again."""
        node = store.record_node
        since = first_started_at(self.runtime_config)
        with store._lock:
            for idx in branches:
                forget_unnamed_record(node, str(idx))
            names = [region_effect_names([self.defn.effects[idx]]) for idx in branches]
            forget_shared(frozenset().union(*names), store=store, since=since)

    @staticmethod
    def _goes_on_without_a_name(effect: EffectDef, saved: Any) -> bool:
        """Whether a resumed run goes on in the branch *effect*, which has no name: in an
        ``if`` that had begun. *saved* is as ``saved_effect_node`` has it."""
        from .conditional import ConditionalDefinition

        return isinstance(effect, ConditionalDefinition) and bool(saved and saved["meta"])

    def _execute_branch(
        self,
        effect: EffectDef,
        *,
        store: Store,
        ctx: dict[str, Any],
        index: int,
        region: RegionResume,
        tree_stopped: list[int],
        stop_event: threading.Event | None = None,
        is_begun: bool = False,
        tracker: _TreeStatus | None = None,
    ) -> None:
        """Run one tree branch, then republish its isolated store.

        The branch's writes stay in its own store until the dynamic merges
        them, so it publishes them itself — how ``--live-state`` shows a
        parallel branch that landed while its siblings still run.

        ``stop_event`` is set once ``stop_on_error`` sees a sibling fail; a
        branch that has not started yet when it checks returns without
        running at all, rather than racing the main thread's own
        cancellation of futures a free worker hasn't picked up yet.

        A cancelled run (#356) is checked here too: ``shutdown(wait=False,
        cancel_futures=True)`` at the call site already stops a future
        still sitting in the pool's own work queue from ever reaching this
        method, but this closes the narrow race where a worker has already
        dequeued the work item (so cancel_futures can no longer stop it)
        the instant cancellation is requested.
        """
        if stop_event is not None and stop_event.is_set() and not is_begun:
            return
        get_token().check()
        until = stop_after(self.runtime_config)
        try:
            self._execute_effect(
                effect,
                store=store,
                ctx=ctx,
                tracker=tracker,
                check_use_input_change=False,
                region=region,
                index=index,
                record_key=str(index),
            )
            if until is not None and until.take():
                tree_stopped.append(index)
        except RunStopped:
            # The other branches finish; the dynamic stops after them.
            tree_stopped.append(index)
        except Exception as e:
            with store._lock:
                # Before the state is handed over that has the end of the branch.
                failed = store.record_node["meta"].setdefault(FAILED_BRANCHES, [])
                failed.append({"at": index, "type": _shown_type(e)})
            if until is not None and until.take():
                tree_stopped.append(index)
            if stop_event is not None:
                stop_event.set()
            raise
        finally:
            if store.on_write:
                store.on_write(store.root_state)

    def _execute_effect(
        self,
        effect: EffectDef,
        *,
        store: Store,
        ctx: dict[str, Any],
        cb_start: Callable[[], None] | None = None,
        cb_done: Callable[[str], None] | None = None,
        cb_error: Callable[[str], None] | None = None,
        tracker: _TreeStatus | None = None,
        region: RegionResume,
        index: int,
        check_use_input_change: bool = True,
        record_key: str | None = None,
        question_only: bool = False,
        forgets: Callable[[], None] | None = None,
    ) -> str:
        """Execute a single effect within the dynamic.

        Returns which of four things happened: ``"disabled"`` (the effect
        didn't run, deterministically, regardless of resume), ``"resumed"``
        (skipped because its own node already finished without error --
        this is how a completed named report is skipped too), ``"reported"``
        (an unnamed report ran -- it always does, whether or not resume is
        active, but fires no effect_start/effect_complete and so carries
        nothing for later siblings' resume eligibility), or ``"ran"`` (any
        other effect actually dispatched this call, success or an absorbed
        failure). Chain flow uses this to know when to stop treating later
        nodes as resumable — see the call site in ``execute()``.

        *check_use_input_change* (#584): a finished ``use``'s inputs,
        resolved now, are checked against its recorded ``meta.inputs`` —
        changed, it reruns (and so does everything after it in the chain)
        instead of being skipped whole. ``False`` for a tree-flow branch
        (the call from ``_execute_branch``): each branch is already
        checked and skipped independently, with no "later in the chain"
        to protect, and is out of scope for this check (#584).

        *record_key* is where an unnamed ``if`` or loop keeps its record in
        this dynamic's node (``core.resume.start_unnamed_record``); None for
        a ``finally:`` effect. *forgets* is for such a one, too: a run that goes on in the
        ``finally:`` still has to do those after it.
        """
        # Local imports to avoid circular imports at module load time
        from .conditional import ConditionalDefinition, ConditionalRuntime
        from .loop import LoopDefinition, LoopRuntime
        from .reflector import ReflectorDefinition, ReflectorRuntime
        from .report import ReportDefinition, ReportRuntime
        from .stand_in import StandInDefinition, run_stand_in
        from .tool import ToolDefinition, ToolRuntime
        from .use import UseDefinition, UseRuntime
        from .yield_effect import YieldDefinition, YieldRuntime

        indent = "  " * self.depth
        type_label = _effect_type_label(effect)
        icon, color = _EFFECT_STYLE.get(type_label, ("·", "white"))
        name = getattr(effect, "name", None) or "?"
        is_prompt = isinstance(effect, PromptDefinition)
        is_tool = isinstance(effect, ToolDefinition)
        is_use = isinstance(effect, UseDefinition)
        is_yield = isinstance(effect, YieldDefinition)
        is_report = isinstance(effect, ReportDefinition)

        # If a tracker is provided, derive all callbacks from it
        _cb_running: Callable[[str, int], None] | None = None
        if tracker is not None:
            _n = name
            def cb_start(_k=_n):
                return tracker.on_start(_k)
            def cb_done(line, _k=_n):
                return tracker.on_done(_k, line)
            def cb_error(line, _k=_n):
                return tracker.on_error(_k, line)
            def _cb_running(t, e, _k=_n):
                return tracker.on_running(_k, t, e)

        if not is_enabled(effect) and not region.reuses(index, None):
            note_writer(store, getattr(effect, "name", None), record_key)
            _skip_disabled_effect(
                effect,
                store=store,
                indent=indent,
                icon=icon,
                color=color,
                verbose=self.verbose,
                cb_done=cb_done,
            )
            return "disabled"

        existing_node = saved_effect_node(effect, store=store, record_key=record_key)
        effective_resume = region.goes_into(index, existing_node)
        use_inputs_changed = False
        if (
            is_use
            and check_use_input_change
            and region.asks_inputs
            and effect_completed_ok(existing_node)
        ):
            from .use import use_rerun_for_changed_inputs

            use_inputs_changed = use_rerun_for_changed_inputs(
                effect,
                node=existing_node,
                ctx=ctx,
                adapter=self.adapter,
                model=self.model,
                model_locked=self.model_locked,
                runtime_config=self.runtime_config,
                dry_run=self.dry_run,
                timeout_seconds=self.timeout_seconds,
            )

        region.raise_if_failed(effect, existing_node)
        if region.reuses(index, existing_node) and not use_inputs_changed:
            if self.verbose and not is_prompt and not is_tool and not is_use and not is_yield and not is_report:
                line = (
                    f"{indent}[ok]↻[/ok] [{color}]{icon}[/{color}]"
                    f" {name} [dim](resumed)[/dim]"
                )
                if cb_done is not None:
                    cb_done(line)
                else:
                    _console.print(line)
            return "resumed"
        effective_resume = begin_step(
            store, effect, record_key, effective_resume, runtime_config=self.runtime_config
        )
        if not is_report:
            self._has_run = True
        if forgets is not None:
            if region.asks_nodes and not is_report:
                forgets()
        elif region.asks_nodes and self.defn.flow == "chain" and not is_report:
            since = first_started_at(self.runtime_config)
            forget_ends(self.defn.effects, index + 1, store=store, since=since)

        if self.verbose and not is_prompt and not is_tool and not is_use and not is_yield and not is_report:
            if cb_start is not None:
                cb_start()
            else:
                _console.print(
                    f"{indent}[info]→[/info] [{color}]{icon}[/{color}] {name}"
                )

        t0 = time.monotonic()
        try:
            if is_prompt:
                PromptRuntime(
                    effect,
                    adapter=self.adapter,
                    model=self.model,
                    model_locked=self.model_locked,
                    runtime_config=self.runtime_config,
                    dry_run=self.dry_run,
                    timeout_seconds=self.timeout_seconds,
                    verbose=self.verbose,
                    depth=self.depth,
                    cb_start=cb_start,
                    cb_done=cb_done,
                    cb_error=cb_error,
                    cb_running=_cb_running,
                    display_name=_child_display_name(name, label_prefix=self._label_prefix),
                    ancestors=self._child_ancestors if tracker is None else None,
                ).execute(store=store, ctx=ctx)

            elif isinstance(effect, DynamicDefinition):
                DynamicRuntime(
                    effect,
                    adapter=self.adapter,
                    model=self.model,
                    model_locked=self.model_locked,
                    runtime_config=self.runtime_config,
                    dry_run=self.dry_run,
                    timeout_seconds=self.timeout_seconds,
                    verbose=self.verbose,
                    progress_display=self.progress_display,
                    depth=self.depth + 1,
                    ancestors=self._child_ancestors,
                    label_prefix=self._label_prefix,
                    resume=effective_resume,
                ).execute(store=store, ctx_override=ctx)

            elif isinstance(effect, ReflectorDefinition):
                ReflectorRuntime(
                    effect,
                    adapter=self.adapter,
                    model=self.model,
                    model_locked=self.model_locked,
                    runtime_config=self.runtime_config,
                    dry_run=self.dry_run,
                    timeout_seconds=self.timeout_seconds,
                    verbose=self.verbose,
                    progress_display=self.progress_display,
                    resume=effective_resume,
                ).execute(store=store, ctx=ctx)

            elif isinstance(effect, ConditionalDefinition):
                ConditionalRuntime(
                    effect,
                    adapter=self.adapter,
                    model=self.model,
                    model_locked=self.model_locked,
                    runtime_config=self.runtime_config,
                    dry_run=self.dry_run,
                    timeout_seconds=self.timeout_seconds,
                    verbose=self.verbose,
                    progress_display=self.progress_display,
                    depth=self.depth,
                    ancestors=self._child_ancestors,
                    resume=effective_resume,
                    record_key=record_key,
                    question_only=question_only,
                ).execute(store=store, ctx=ctx)

            elif isinstance(effect, LoopDefinition):
                LoopRuntime(
                    effect,
                    adapter=self.adapter,
                    model=self.model,
                    model_locked=self.model_locked,
                    runtime_config=self.runtime_config,
                    dry_run=self.dry_run,
                    timeout_seconds=self.timeout_seconds,
                    verbose=self.verbose,
                    progress_display=self.progress_display,
                    depth=self.depth,
                    ancestors=self._child_ancestors,
                    label_prefix=self._label_prefix,
                    resume=effective_resume,
                    record_key=record_key,
                ).execute(store=store, ctx=ctx)

            elif isinstance(effect, ToolDefinition):
                ToolRuntime(
                    effect,
                    adapter=self.adapter,
                    model=self.model,
                    model_locked=self.model_locked,
                    runtime_config=self.runtime_config,
                    dry_run=self.dry_run,
                    timeout_seconds=self.timeout_seconds,
                    verbose=self.verbose,
                    depth=self.depth,
                    cb_start=cb_start,
                    cb_done=cb_done,
                    cb_error=cb_error,
                    cb_running=_cb_running,
                    display_name=_child_display_name(name, label_prefix=self._label_prefix),
                    ancestors=self._child_ancestors if tracker is None else None,
                ).execute(store=store, ctx=ctx)

            elif isinstance(effect, UseDefinition):
                UseRuntime(
                    effect,
                    adapter=self.adapter,
                    model=self.model,
                    model_locked=self.model_locked,
                    runtime_config=self.runtime_config,
                    dry_run=self.dry_run,
                    timeout_seconds=self.timeout_seconds,
                    verbose=self.verbose,
                    progress_display=self.progress_display,
                    depth=self.depth,
                    cb_start=cb_start,
                    cb_done=cb_done,
                    cb_error=cb_error,
                    display_name=_child_display_name(name, label_prefix=self._label_prefix),
                    ancestors=self._child_ancestors if tracker is None else None,
                    resume=effective_resume,
                ).execute(store=store, ctx=ctx)

            elif isinstance(effect, YieldDefinition):
                YieldRuntime(
                    effect,
                    runtime_config=self.runtime_config,
                    dry_run=self.dry_run,
                    verbose=self.verbose,
                    depth=self.depth,
                    cb_start=cb_start,
                    cb_done=cb_done,
                    cb_error=cb_error,
                    display_name=_child_display_name(name, label_prefix=self._label_prefix),
                    ancestors=self._child_ancestors if tracker is None else None,
                ).execute(store=store, ctx=ctx)

            elif isinstance(effect, StandInDefinition):
                run_stand_in(effect, store=store)

            elif isinstance(effect, ReportDefinition):
                ReportRuntime(
                    effect,
                    runtime_config=self.runtime_config,
                    dry_run=self.dry_run,
                ).execute(store=store, ctx=ctx)

            else:
                raise TypeError(f"Unsupported effect type: {type(effect)}")

            if self.verbose and not is_prompt and not is_tool and not is_use and not is_yield and not is_report:
                elapsed = time.monotonic() - t0
                suffix = _elapsed_str(elapsed)
                # A dynamic with on_error: skip/continue absorbs its own
                # failure and returns normally (no exception reaches here),
                # the same degradation a leaf effect's on_error gives — so
                # it is reported the same way a leaf effect's own failure
                # is, not as a success.
                absorbed_error = None
                if isinstance(effect, DynamicDefinition):
                    node = store.state.get(name, {})
                    sent, recv = _sum_tokens(node)
                    if sent or recv:
                        suffix += f" | ↑{_fmt_tokens(sent)} ↓{_fmt_tokens(recv)} tok"
                    if isinstance(node, dict):
                        absorbed_error = node.get("meta", {}).get("error")
                if absorbed_error is not None:
                    line = (
                        f"{indent}[err]✗[/err] [{color}]{icon}[/{color}]"
                        f" {name} [dim]{suffix}[/dim]"
                    )
                    if cb_error is not None:
                        cb_error(line)
                    else:
                        _console.print(line)
                else:
                    line = (
                        f"{indent}[ok]✓[/ok] [{color}]{icon}[/{color}]"
                        f" {name} [dim]{suffix}[/dim]"
                    )
                    if cb_done is not None:
                        cb_done(line)
                    else:
                        _console.print(line)

            return "reported" if is_report else "ran"

        except Exception:
            if self.verbose and not is_prompt and not is_tool and not is_use and not is_yield and not is_report:
                elapsed = time.monotonic() - t0
                suffix = _elapsed_str(elapsed)
                if isinstance(effect, DynamicDefinition):
                    sent, recv = _sum_tokens(store.state.get(name, {}))
                    if sent or recv:
                        suffix += f" | ↑{_fmt_tokens(sent)} ↓{_fmt_tokens(recv)} tok"
                line = (
                    f"{indent}[err]✗[/err] [{color}]{icon}[/{color}]"
                    f" {name} [dim]{suffix}[/dim]"
                )
                if cb_error is not None:
                    cb_error(line)
                else:
                    _console.print(line)
            raise

    def _effect_path(
        self, *, effect: EffectDef, index: int, container_name: str | None = None
    ) -> str:
        prefix = container_name if container_name is not None else self.defn.name
        name = getattr(effect, "name", None)
        if isinstance(name, str) and name:
            return f"{prefix}.{name}"
        # An unnamed loop/conditional has no state node of its own and
        # contributes no path segment — same convention
        # `cli.profiles.collect_orchestration_effect_paths` documents for
        # addressing them. `type(effect).__name__` (e.g. `LoopDefinition[0]`)
        # is a Python class name, not a state path, and was surfacing
        # verbatim in error messages (#269 item 12 follow-up).
        return prefix


def _skip_disabled_effect(
    effect: Any,
    *,
    store: Store,
    indent: str,
    icon: str,
    color: str,
    verbose: bool,
    cb_done: Callable[[str], None] | None = None,
) -> None:
    """Write the disabled node for *effect* and report the skip.

    Shared by every container runtime (dynamic/conditional/loop) so the skip
    node shape and the verbose line stay identical wherever an effect is
    dispatched. An anonymous effect (transparent conditional/loop) has no
    state node to write, so it is simply not executed.
    """
    from .report import ReportDefinition

    name = getattr(effect, "name", None)
    if isinstance(name, str) and name:
        write_disabled_node(
            store=store, name=name, fire_hooks=not isinstance(effect, ReportDefinition)
        )
    if verbose:
        label = name or "?"
        line = (
            f"{indent}[dim]⊘[/dim] [{color}]{icon}[/{color}]"
            f" {label} [dim]disabled[/dim]"
        )
        if cb_done is not None:
            cb_done(line)
        else:
            _console.print(line)


def _effect_type_label(effect: Any) -> str:
    """Return a short human-readable type label for verbose output.

    For dynamic and loop effects the label includes the flow topology
    (e.g. ``"dynamic:tree"``, ``"loop:chain"``) so callers can pick
    distinct icons for parallel vs sequential execution.
    """
    # Deferred imports to avoid circular dependency at module level
    from .conditional import ConditionalDefinition
    from .loop import LoopDefinition
    from .reflector import ReflectorDefinition
    from .report import ReportDefinition
    from .tool import ToolDefinition
    from .use import UseDefinition
    from .yield_effect import YieldDefinition

    if isinstance(effect, PromptDefinition):
        return "prompt"
    if isinstance(effect, YieldDefinition):
        return "yield"
    if isinstance(effect, ReportDefinition):
        return "report"
    if isinstance(effect, DynamicDefinition):
        return f"dynamic:{effect.flow}"
    if isinstance(effect, ConditionalDefinition):
        return "if"
    if isinstance(effect, LoopDefinition):
        return f"loop:{effect.flow}"
    if isinstance(effect, ReflectorDefinition):
        return "reflector"
    if isinstance(effect, ToolDefinition):
        return "tool"
    if isinstance(effect, UseDefinition):
        return "use"
    return type(effect).__name__.lower()


# (icon, rich color) per primitive type.
# Dynamic and loop have distinct icons for chain (sequential) vs tree (parallel).
_EFFECT_STYLE: dict[str, tuple[str, str]] = {
    "prompt": ("◆", "cyan"),
    "yield": ("○", "magenta"),
    "dynamic:chain": ("⬡", "blue"),
    "dynamic:tree": ("⬢", "blue"),
    "loop:chain": ("↻", "yellow"),
    "loop:tree": ("⇶", "yellow"),
    "if": ("◇", "magenta"),
    "reflector": ("✺", "green"),
    "tool": ("⚙", "white"),
    "use": ("⊕", "green"),
    "report": ("▸", "cyan"),
}


def _make_start_cb(effect: Any, depth: int) -> Callable[[], None]:
    """Return a callback that prints the '→ <icon> <name>' start line for an effect."""
    type_label = _effect_type_label(effect)
    icon, color = _EFFECT_STYLE.get(type_label, ("·", "white"))
    name = getattr(effect, "name", None) or "?"
    indent = "  " * depth

    def _cb() -> None:
        _console.print(f"{indent}[info]→[/info] [{color}]{icon}[/{color}] {name}")

    return _cb


def _elapsed_str(seconds: float) -> str:
    if seconds >= 1:
        return f"{seconds:.2f}s"
    return f"{seconds * 1000:.0f}ms"


def _child_display_name(
    name: str, *, label_prefix: str | None = None, iter_label: str | None = None
) -> str | None:
    """Combine an effect's own name with an inherited ``use`` prefix and/or loop tag.

    ``label_prefix`` traces a line back to the ``use`` invocation that spawned
    it (see ``UseRuntime.execute``); ``iter_label`` is the ``[N]`` a loop body
    adds for its own iteration. Returns ``None`` when neither applies, so
    callers can pass the result straight through to ``display_name=`` and
    keep each runtime's own "no override" default of the bare effect name —
    this is what keeps unaffected call sites (no loop, no enclosing ``use``)
    byte-identical to before.
    """
    parts = [name]
    if label_prefix:
        parts.append(label_prefix)
    if iter_label:
        parts.append(iter_label)
    if len(parts) == 1:
        return None
    return " ".join(parts)


def _fmt_tokens(n: int) -> str:
    """Format a token count in compact human-readable form."""
    if n >= 1_000_000:
        return f"{n / 1_000_000:.1f}M"
    if n >= 1_000:
        return f"{n / 1_000:.1f}k"
    return str(n)


_ITER_KEY = re.compile(r"iter_\d+")


def _sum_tokens(d: dict) -> tuple[int, int]:
    """Recursively sum tokens_sent/received from all prompt meta dicts in a store subtree."""
    sent = recv = 0
    if not isinstance(d, dict):
        return sent, recv
    meta = d.get("meta")
    if isinstance(meta, dict):
        sent += meta.get("tokens_sent") or 0
        recv += meta.get("tokens_received") or 0
        # A tool/use's own expect: {mode: model} spends tokens too (#273),
        # recorded under meta.expect rather than meta directly — counted
        # here, over every attempt that ran one, retried ones included
        # (#866), so a parent dynamic's own token total counts a retried
        # check's spend the same way the run's totals do.
        for expect in expect_attempts(meta):
            sent += expect.get("tokens_sent") or 0
            recv += expect.get("tokens_received") or 0
    # A named loop's `last` is an alias of its final completed pass's own
    # node (`node["last"] is node["iter_<N>"]`, see LoopRuntime._link_last),
    # so walking it too would count that pass twice. Only a loop node has
    # `iter_<N>` children (the names are reserved), so a `last` next to them
    # is that alias, while an effect a dynamic itself names `last` still counts.
    is_loop_node = any(isinstance(k, str) and _ITER_KEY.fullmatch(k) for k in d)
    for key, v in d.items():
        if key == "last" and is_loop_node:
            continue
        if isinstance(v, dict):
            s, r = _sum_tokens(v)
            sent += s
            recv += r
    return sent, recv


class _TreeStatus:
    """
    Tracks running state for parallel dynamic tree effects.
    Rendered as a multi-line animated block inside a single rich.live.Live context.
    Done/error lines are printed immediately; they are omitted from __rich__ to avoid duplicates.
    """

    _SPINNER = "⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏"

    def __init__(
        self,
        items: list[tuple[str, str, str]],  # (name, icon, color)
        indent: str = "",
        ancestors: list[AncestorContext] | None = None,
    ) -> None:
        self._lock = threading.Lock()
        self._items = list(items)  # (name, icon, color)
        self._names = [name for name, _, _ in items]
        self._states: dict[str, str] = {name: "pending" for name, _, _ in items}
        self._targets: dict[str, str] = {name: "" for name, _, _ in items}
        self._estimated: dict[str, int] = {name: 0 for name, _, _ in items}
        self._item_starts: dict[str, float] = {}
        self._start = time.monotonic()
        self._indent = indent
        self._ancestors = ancestors or []

    def on_start(self, name: str) -> None:
        with self._lock:
            self._states[name] = "running"
            self._item_starts[name] = time.monotonic()

    def on_running(self, name: str, target: str, estimated_out: int) -> None:
        with self._lock:
            self._targets[name] = target
            self._estimated[name] = estimated_out

    def on_done(self, name: str, line: str) -> None:
        with self._lock:
            self._states[name] = "done"
        _console.print(line)

    def on_error(self, name: str, line: str) -> None:
        with self._lock:
            self._states[name] = "error"
        _console.print(line)

    def __rich__(self) -> str:
        now = time.monotonic()
        spinner_char = self._SPINNER[int(now * 8) % len(self._SPINNER)]
        with self._lock:
            states = dict(self._states)
            targets = dict(self._targets)
            estimated = dict(self._estimated)
            item_starts = dict(self._item_starts)

        # Render ancestor context lines above the tree items
        lines = _render_ancestors(self._ancestors, self._SPINNER)

        for name, icon, color in self._items:
            state = states.get(name, "pending")
            if state == "running":
                t = targets.get(name, "")
                e = estimated.get(name, 0)
                parts: list[str] = []
                if t:
                    parts.append(escape(t))
                if name in item_starts:
                    parts.append(_elapsed_str(now - item_starts[name]))
                if e:
                    parts.append(f"~{e}tok ↑")
                dim_suffix = f" [dim]{' | '.join(parts)}[/dim]" if parts else ""
                lines.append(
                    f"{self._indent}[info]{spinner_char}[/info] [{color}]{icon}[/{color}] {name}{dim_suffix}"
                )
            elif state == "pending":
                lines.append(f"{self._indent}[dim]· {icon} {name}[/dim]")
            # done/error: already printed via on_done/on_error; omit from live display
        return "\n".join(lines)

