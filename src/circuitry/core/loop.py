from __future__ import annotations

import logging
import re
import threading
import time
from collections.abc import Mapping, Sequence
from concurrent.futures import ThreadPoolExecutor
from contextlib import contextmanager, nullcontext
from dataclasses import dataclass
from datetime import datetime, timezone
from functools import partial
from typing import TYPE_CHECKING, Any, Literal, Union

from rich.markup import escape

from ..adapters import Adapter
from ..adapters.base import call_generate
from ..capability_gate import without_the_users_addresses
from ..default_models import model_argument
from ..output import console as _console
from ..output import live_region as _live_region
from .answers import parse_boolean_answer
from .cancellation import (
    RunCancelledBySignal,
    as_completed_promptly,
    copy_signal_outranked_tag,
    deferred_signal_region,
    get_token,
    raise_if_interrupted_outside_cleanup,
    submit_with_context,
    wait_for_cancelled_branches,
)
from .decision import (
    Decision,
    DecisionDef,
    ask_decision,
    decision_meta,
    forget_question,
    probability_inputs,
)
from .disabled import is_disabled_node, is_enabled
from .effect_identity import call_path, model_call, nested_container, step_label
from .label import render_effect_label
from .resume import (
    FIRST_N,
    Cursor,
    RegionResume,
    Resume,
    begin_step,
    beginning_again,
    effect_completed_ok,
    end_loop,
    first_started_at,
    forget_effects,
    forget_ends,
    forget_pass,
    forget_unnamed_record,
    forget_unnamed_records,
    forget_what_runs_again,
    is_parallel,
    nested_record_key,
    next_number,
    note_cut_off,
    note_writer,
    own_node,
    saved_unnamed_record,
    sort_notes,
    start_unnamed_record,
    start_writes,
    try_since,
)
from .scope import SeenFromBranches, enter_container, place_node
from .scope import local_writes as _local_writes_state
from .scope import step_ctx as _step_ctx
from .stop_after import RegionStop, RunStopped, stop_after
from .store import Store
from .templates import render_template
from .tree_passes import (
    TREE_PASS_FIELDS,
    TreePasses,
    has_finished_passes,
    item_digest,
    passes_with_the_same_items,
)

logger = logging.getLogger(__name__)

if TYPE_CHECKING:
    from .conditional import ConditionalDefinition
    from .dynamic import DynamicDefinition
    from .prompt import PromptDefinition
    from .reflector import ReflectorDefinition
    from .tool import ToolDefinition


#: The name of a pass in a loop's node.
PASS_KEY = re.compile(r"iter_(0|[1-9][0-9]*)\Z")


def _now_iso() -> str:
    return datetime.now(timezone.utc).isoformat()


def collection_at(path: str, ctx: Mapping[str, Any]) -> tuple[list[Any], str | None]:
    """The list at an ``each``'s *path* in *ctx*, or an empty one and why there is none."""
    current: Any = ctx
    for part in path.split("."):
        if not part:
            continue
        if not isinstance(current, Mapping):
            return [], f"path {path!r} hit non-dict at segment {part!r}"
        current = current.get(part)
        if current is None:
            return [], f"path {path!r} resolved to None at segment {part!r}"
    if isinstance(current, list):
        return current, None
    return [], f"path {path!r} resolved to {type(current).__name__} instead of list"


def _forget_passes_after(node: dict[str, Any], last: int) -> None:
    """Drop the passes after *last* that an earlier run left in *node*: a
    ``--resume`` would go on in the next one."""
    for name in list(node):
        match = PASS_KEY.match(name)
        if match is not None and int(match.group(1)) > last:
            del node[name]
            forget_unnamed_record(node, name)


def _loop_progress(t0: float, done: int, total: int | None) -> dict[str, Any]:
    """``meta.progress`` for a loop mid-run: what's done, what's known about
    the rest, and how long it's taken so far.

    ``eta_s`` is the average pass time (elapsed / done) times the passes
    still to go — ``None`` before the first pass completes (no average yet)
    or when ``total`` itself is unknown (an uncapped ``while`` loop). Costs
    one ``time.monotonic()`` call and a few float ops per pass — see #271's
    "must cost nothing measurable per pass" for long-running loops.
    """
    elapsed = time.monotonic() - t0
    eta: float | None = None
    if total is not None and done > 0:
        remaining = max(total - done, 0)
        eta = (elapsed / done) * remaining
    return {"done": done, "total": total, "elapsed_s": elapsed, "eta_s": eta}


def _human_duration(seconds: float) -> str:
    """A short, human ETA: ``45s``, ``4 min``, ``1.5 hr`` — never more than
    one unit, since a progress line is glanced at, not read closely."""
    seconds = max(seconds, 0.0)
    if seconds < 60:
        return f"{round(seconds)}s"
    minutes = seconds / 60
    if minutes < 60:
        return f"{round(minutes)} min"
    hours = minutes / 60
    return f"{hours:.1f} hr"


def _format_loop_progress_line(
    name: str, done: int, total: int | None, eta_s: float | None
) -> str:
    text = f"{name} {done}/{total}" if total is not None else f"{name} {done} done"
    if eta_s is not None:
        text += f", ~{_human_duration(eta_s)} left"
    return text


@contextmanager
def _loop_progress_status(enabled: bool, initial_text: str):
    """The single interactive progress-status line a chain/while loop may
    show, via the process-wide ``live_region`` guard (see ``output.py``): a
    loop nested inside another progress-displaying loop (or a prompt/tool
    spinner nested inside this loop's own body) simply shows no live region
    of its own rather than fighting over the console."""
    if not enabled:
        yield None
        return
    with _live_region(lambda: _console.status(initial_text)) as status:
        yield status


EffectDef = Union[
    "DynamicDefinition",
    "PromptDefinition",
    "ConditionalDefinition",
    "LoopDefinition",
    "ReflectorDefinition",
    "ToolDefinition",
]


@dataclass(frozen=True)
class LoopWhileDef:
    """Defines continuation condition for while loops."""

    mode: Literal["model", "cel", "decision"] = "model"
    template: str | None = None  # for mode: model
    expr: str | None = None  # for mode: cel
    decision: DecisionDef | None = None  # for mode: decision
    #: mode: cel — raise instead of reading an unset ``state.`` path as
    #: false, so a missing field cannot quietly end (or extend) the loop.
    strict: bool = False


@dataclass(frozen=True)
class LoopEachDef:
    """Defines collection iteration for each loops."""

    in_path: str  # dot-delimited path into effective context
    as_name: str = "item"  # binding name for current element
    #: An each-loop's collection length is known before the first pass runs,
    #: so by default a collection larger than max_iterations fails the loop
    #: at start rather than silently running a truncated subset (see
    #: LoopBoundsError). Setting this opts into the old truncate-and-continue
    #: behavior, recording max_iterations_reached + unvisited on the node.
    truncate: bool = False


class LoopBoundsError(ValueError):
    """Raised when an ``each`` loop's collection outgrows ``max_iterations``.

    Unlike ``while``, an each-loop's bound is known up front — hitting the
    cap here is never a runaway, it is a caller error. Raise
    ``max_iterations``, bound the collection, or opt into
    ``each.truncate: true`` to process the first N and record the rest as
    unvisited.
    """


@dataclass(frozen=True)
class LoopDefinition:
    """
    A Loop repeats execution of a body while a condition is true or over a collection.

    Per the spec:
    - type: loop
    - while: LoopWhileDef (mode + template/expr) OR
    - each: LoopEachDef (in + as)
    - body: list of effects
    - name: optional (named loop vs transparent control)
    """

    name: str | None
    body: Sequence[EffectDef]

    # Continuation strategy (exactly one of these should be set)
    while_def: LoopWhileDef | None = None
    each_def: LoopEachDef | None = None

    # Iteration bounds. None (the default) means no cap: an each loop runs
    # every item, a while loop runs until its condition is false.
    max_iterations: int | None = None
    min_iterations: int = 0

    # Error behavior
    on_error: Literal["fail", "break", "continue"] = "fail"

    # Collection output: if set, aggregate this body effect's .value across all
    # iterations into an array written to prime.<loop_name>.collected.value
    collect: str | None = None

    # Execution topology for each-loops: "chain" = sequential (default),
    # "tree" = parallel iterations via ThreadPoolExecutor.
    # while-loops always run sequentially regardless of this setting.
    flow: Literal["chain", "tree"] = "chain"

    # Maximum parallel workers when flow="tree". None = unbounded.
    max_concurrency: int | None = None

    # False = skip execution (whole body, every iteration) and write a
    # disabled node.
    enabled: bool = True

    # Free-form metadata, recorded on this loop's own meta (named only — an
    # unnamed loop has no node to carry it). Observability tagging, not
    # behavior — see DynamicDefinition.labels.
    labels: Mapping[str, Any] | None = None

    # An optional Mustache template (#861) rendered at the start of every
    # pass, against that pass's own bindings (``as:``/``iter.index``) —
    # names the pass, not the loop: the loop's own start line carries no
    # label of its own. See core.label.render_effect_label and
    # LoopRuntime._execute_body.
    label: str | None = None


def _write_passes(meta: dict[str, Any], completed: list[int], failed: list[int]) -> None:
    """Which passes ended well, and which didn't, so far. They come after the
    other fields, also if an earlier run left some."""
    for name in ("completed_passes", "failed_passes"):
        meta.pop(name, None)
    meta["completed_passes"] = sorted(set(completed))
    if failed:
        meta["failed_passes"] = list(failed)


class LoopRuntime:
    """
    Executes a LoopDefinition:
      1) Determine continuation strategy (while/each)
      2) For each iteration:
         - Check continuation condition
         - Execute body effects
         - Update state
      3) Record outcomes according to recording mode
    """

    def __init__(
        self,
        definition: LoopDefinition,
        *,
        adapter: Adapter,
        model: str,
        model_locked: bool = False,
        runtime_config: dict[str, Any] | None = None,
        dry_run: bool = False,
        timeout_seconds: int | None = None,
        verbose: bool = False,
        # See core.dynamic.DynamicRuntime: gates the single updating progress
        # line this loop itself may print (``shots 7/32, ~4 min left``) as
        # well as being forwarded to every nested runtime its body builds.
        progress_display: bool = False,
        depth: int = 0,
        ancestors: list | None = None,
        label_prefix: str | None = None,
        resume: Resume = False,
        # Where an unnamed loop keeps its record in the enclosing node
        # (``core.resume.start_unnamed_record``); None keeps none.
        record_key: str | None = None,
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
        # Set by an enclosing ``use`` effect — see ``_child_display_name``.
        self._label_prefix = label_prefix
        # ``cof run --resume``: a named loop in chain flow (every ``while``,
        # or an ``each`` not running ``flow: tree``) resumes at its first
        # unfinished pass, keeping whatever contiguous prefix of passes
        # ``meta.completed_passes`` (this loop's own record of which passes
        # it actually finished, not a guess from what an ``iter_<N>`` node
        # happens to contain) already covers — see ``execute``. That first
        # unfinished pass continues inside its body when its ``iter_<N>``
        # node was saved (#573). A tree-flow each loop's passes finish out of
        # order: it keeps the finished ones, and goes on in each that had
        # begun (``core.tree_passes``). An unnamed loop has no ``iter_<N>``
        # record to resume from (each pass overwrites the last at the same
        # path), so it just reruns whole.
        self.resume = resume
        self.record_key = None if definition.name else record_key
        # `cof run --from` a step in a loop without a name: the `n` of the pass it is in.
        self._pass_n: int | None = None
        # Raw reply from the last `mode: model` while-condition evaluation,
        # success or failure — set inside _evaluate_model and read back in
        # execute() to record meta["answer"] alongside the parsed result.
        # Token counts ride the same path: this call bypasses PromptRuntime
        # entirely, so nowhere else ever sees what it spent. `_tokens_sent`/
        # `_tokens_received` are the last check's own count (what meta's
        # `tokens_sent`/`tokens_received` always mean); `_..._total` sum
        # every check a `while` made before it stopped — a ten-pass loop's
        # condition doesn't cost one check's worth of tokens, it costs ten.
        # Reset in execute(), not here: this same Loop instance re-executes
        # once per outer pass when it sits inside another loop's body or a
        # --state resume (see completed_indices's comment below), and a
        # prior pass's total must not bleed into this one's (#260).
        self._model_answer: str | None = None
        self._model_tokens_sent: int | None = None
        self._model_tokens_received: int | None = None
        self._model_tokens_cached_in: int | None = None
        self._model_tokens_cache_write: int | None = None
        self._model_tokens_sent_total: int | None = None
        self._model_tokens_received_total: int | None = None
        self._model_tokens_cached_in_total: int | None = None
        self._model_tokens_cache_write_total: int | None = None
        # The last `mode: decision` answer, None when it had none.
        self._decision: Decision | None = None
        self._own_names: frozenset[str] | None = None

    def execute(
        self, *, store: Store, ctx: dict[str, Any], in_body: bool = False
    ) -> None:
        # Reset at the top of every execute() call, not just __init__: this
        # same Loop instance re-executes once per outer pass when it sits
        # inside another loop's body or a --state resume, and a prior pass's
        # while-condition token total must not bleed into this one's (#260).
        self._model_tokens_sent_total = None
        self._model_tokens_received_total = None
        self._model_tokens_cached_in_total = None
        self._model_tokens_cache_write_total = None

        # Named loop: create a node for this loop
        # Transparent control: effects merge directly into parent
        is_named = bool(self.defn.name)

        iteration_count = 0
        # Index of the final pass that ran to completion — what `last` will
        # alias. Tracked separately from iteration_count because a pass that
        # errored under on_error: continue/break leaves a partial iter node
        # (and, in while mode, still advances the count).
        last_completed: int | None = None
        #: The last pass that began, for a loop whose passes run in turn.
        last_begun: int | None = None
        # `cof run --from` a step in here: the pass that holds it goes on
        # there, without its question; the ones before it are reused.
        placed = self.resume if isinstance(self.resume, Cursor) else None
        until = stop_after(self.runtime_config)
        #: The step that the run stops after ended with the pass before.
        stopping = False
        termination_reason = "max_iterations_reached"
        # Set only when an each-loop's `truncate: true` actually cut the
        # collection short — the count of elements the loop never visited.
        unvisited: int | None = None
        # Set only by the each-loop bounds check (a collection longer than
        # max_iterations under on_error: break/continue): the one "error"
        # termination with no failed pass of its own to carry the detail —
        # see LoopBoundsError and the ch. 8 termination-reasons table.
        termination_detail: str | None = None
        # The previous *completed* pass's own writes (same shape as
        # _local_writes), exposed to the next pass's body as
        # prime.<loop>.prev — chain flow only (each and while), named loops
        # only (there is no spelling without the loop's own name). None
        # before the first completed pass, so the key is absent rather than
        # an empty node: a template renders empty and CEL's has() reads
        # false, the same "absent" every other unset path gets (#243).
        prev_writes: dict[str, Any] | None = None
        # Indices (pass order) of every pass that raised under on_error:
        # break/continue/fail. Excluded from `collected` regardless of
        # whether the collect target itself produced a value before the
        # pass's later failure, and surfaced on the node as
        # meta.failed_passes — see #239.
        failed_passes: list[int] = []
        # Indices (pass order) of every pass THIS execute() call actually
        # completed. Collection reads only from this list, never from the
        # iter_<N> keys left on *node* — a named loop's node is reused
        # across outer passes (it sits inside an unnamed outer loop) or
        # across a --state/persistence resume, so a prior run's iter_<N>
        # keys can still be sitting on the node when this run starts.
        # Walking those keys collected stale passes alongside this run's
        # own; this list can't, since it only ever grows during this call.
        completed_indices: list[int] = []
        #: Those that the record of a loop without a name has from before this call.
        passes_before = 0

        # ``cof run --resume``: the count of leading passes already sitting
        # on *node* (a named loop in chain flow) that finished without
        # error, contiguous from iter_0 — the first index where that streak
        # breaks is "the first unfinished pass" the loop resumes at. Stays 0
        # for an unnamed loop, a tree-flow each loop (``TreePasses``), or a
        # plain (non-resumed) run.
        resume_from = 0
        # ``cof run --resume`` (#573): the pass at ``resume_from`` when the
        # saved state holds its ``iter_<N>`` node — the pass the saved run
        # stopped in. It continues inside its body (``_execute_body``'s
        # ``resume``) instead of from its first effect, and a ``while``
        # loop runs it without asking its condition again: the condition
        # held when the pass started. None when there is no such pass.
        resume_pass: int | None = None

        record: dict[str, Any] | None = None

        def forget_passes_from(first: int) -> None:
            """The passes from *first* on begin again, or the loop has them no more."""
            assert node is not None
            passes = (match for match in map(PASS_KEY.match, list(node)) if match)
            for name in [match.group(0) for match in passes if int(match.group(1)) >= first]:
                forget_pass(
                    name,
                    self._body_names(),
                    store=store.child(str(self.defn.name)),
                    since=first_started_at(self.runtime_config),
                )

        def go_back_to(first: int) -> None:
            """The pass *first* and those after it begin again: the list has other items there
            now."""
            nonlocal resume_from, resume_pass, iteration_count, last_completed, prev_writes
            assert node is not None and meta is not None
            forget_passes_from(first)
            for passes in (completed_indices, failed_passes):
                passes[:] = [i for i in passes if i < first]
            _write_passes(meta, completed_indices, failed_passes)
            if isinstance(labels := meta.get("pass_labels"), list):
                del labels[first:]
            iteration_count = len(completed_indices)
            del iterations_effects[iteration_count:]
            resume_from, resume_pass = first, None
            last_completed = max(completed_indices, default=None)
            prev_writes = None
            if last_completed is not None:
                prev_writes = _local_writes_state(
                    node[f"iter_{last_completed}"], frozenset(), self._body_names()
                )

        if is_named:
            assert self.defn.name is not None
            node = store.ensure_dict(self.defn.name)
            node.setdefault("value", None)
            meta = node.get("meta")
            if not isinstance(meta, dict):
                meta = {}
                node["meta"] = meta
            meta["created_at"] = _now_iso()
            # Clear a previous call's own completed_at/error before this one
            # runs — this node is reused across a --state/persistence
            # carryover or a `cof run --resume`, and a stale meta.error left
            # over from an earlier failed attempt would make a later resume
            # treat this loop as still unfinished even after it just
            # completed cleanly (#270 F4). `meta.completed_passes` stays only
            # for a loop that goes on: resume_from is computed from it below.
            meta["completed_at"] = None
            meta["error"] = None
            if self.defn.max_iterations is not None:
                meta["max_iterations"] = self.defn.max_iterations
            else:
                meta.pop("max_iterations", None)
            meta["min_iterations"] = self.defn.min_iterations
            meta["labels"] = dict(self.defn.labels) if self.defn.labels else None
            meta.pop("each_in_error", None)
            forget_question(meta)
            meta.pop("threshold", None)
            if self.defn.while_def is not None:
                meta.pop("each_in_path", None)
                meta.pop("each_as", None)
            iterations_effects: list[dict[str, Any]] = []

            if placed:
                if self.defn.while_def is not None or self.defn.flow == "chain":
                    resume_from = resume_pass = placed.level["pass"]
                # A `flow: tree` loop counts them anew when its passes come together.
                # They are here in case it ends before that.
                completed_indices.extend(meta.get("completed_passes") or [])
                failed_passes.extend(meta.get("failed_passes") or [])
                iteration_count = len(completed_indices)
                if completed_indices:
                    last_completed = completed_indices[-1]
                    prev_writes = _local_writes_state(
                        node[f"iter_{last_completed}"], frozenset(), self._body_names()
                    )
            elif self.resume and (
                self.defn.while_def is not None
                or (self.defn.each_def is not None and self.defn.flow == "chain")
            ):
                # Which passes actually finished, per the *loop's own* record
                # (meta.completed_passes, written below on both the success and
                # the failure path) — not by eyeballing the iter_<N> node and
                # guessing it looks done. A pass that was only partway written
                # when the run stopped (an unnamed `if` in the body whose
                # condition raised before touching the node, or any interruption
                # between body effects) never reached `completed_indices.append`
                # on the run that produced it, so it is correctly absent here
                # even though iter_<N> itself holds some finished-looking
                # children (#270 F5).
                prior = {
                    field: {i for i in passes if isinstance(i, int)}
                    for field in ("completed_passes", "failed_passes")
                    if isinstance(passes := meta.get(field), list)
                }
                prior_completed = prior.get("completed_passes", set())
                prior_failed: set[int] = set()
                goes_past_a_failure = self.defn.on_error == "continue"
                if goes_past_a_failure and try_since(self.runtime_config) is not None:
                    # Nobody has asked for another try of these.
                    prior_failed = prior.get("failed_passes", set())
                while resume_from in prior_completed or resume_from in prior_failed:
                    resume_from += 1
                failed_passes.extend(sorted(i for i in prior_failed if i < resume_from))
                completed_indices.extend(sorted(i for i in prior_completed if i < resume_from))
                # A failed pass that runs again hasn't failed any more.
                _write_passes(meta, completed_indices, failed_passes)
                if completed_indices:
                    iteration_count = len(completed_indices)
                    last_completed = completed_indices[-1]
                    prev_writes = _local_writes_state(
                        node[f"iter_{last_completed}"], frozenset(), self._body_names()
                    )
                if isinstance(node.get(f"iter_{resume_from}"), dict):
                    resume_pass = resume_from

            # `meta.pass_labels` (#861) never outlives the passes this call
            # actually resumes from: a named loop's node is reused across an
            # outer loop's own passes (the #668/#270 reuse this file already
            # documents above) or a --state/persistence carryover, and an
            # earlier call's own entries past resume_from (0 on a fresh start)
            # belong to passes this call is about to redo, not to keep. Cut
            # here, before `fire_effect_start` publishes this run's live
            # state below -- cut after, the live state would show the
            # previous run's own list for the moment between the two.
            if not self.resume:
                forget_unnamed_records(node)
                # Or a run that is killed in this loop's first pass goes on after
                # the passes of an earlier run (#1052).
                meta.pop("completed_passes", None)
                meta.pop("failed_passes", None)
            if not self.resume or not is_parallel(self.defn):
                meta.pop("finished_passes", None)
            if (not self.resume or self.defn.each_def is None) and "item_digests" in meta:
                # `progress` comes after them, as in a loop that is new.
                del meta["item_digests"]
                meta.pop("progress", None)
            if self.resume is True:
                # A run in one go has them only at the loop's end.
                node.pop("last", None)
                node.pop("collected", None)
            self._noted = start_writes(node, self.defn.body, goes_on=bool(self.resume))
            if self.resume is True and not is_parallel(self.defn):
                forget_passes_from(resume_from + 1)  # They all run again, too.
            elif self.resume is True and not has_finished_passes(meta):
                forget_passes_from(0)  # Of an older version: it begins again as a whole.
            iterations_effects.extend(self._kept_record(node, i) for i in completed_indices)
            pass_labels = meta.get("pass_labels")
            if isinstance(pass_labels, list) and not (
                placed and "keep" in placed.level
            ) and not has_finished_passes(meta):
                del pass_labels[resume_from:]

            ctx = enter_container(
                ctx, store=store, name=self.defn.name, node=node, in_body=in_body
            )
            child_store = store.child(self.defn.name)
            # Before the first iteration, so the loop's own start brackets
            # every start/complete pair its body produces.
            store.fire_effect_start(self.defn.name, node)
        else:
            node = None
            meta = None
            child_store = store
            self.runtime_config = beginning_again(
                self.runtime_config, "the loop around it has no name and began again"
            )
            iterations_effects = []
            if self.record_key is not None:
                steps = self._body_names()
                if placed:
                    saved = saved_unnamed_record(
                        store.record_node, self.record_key, kind="loop", steps=steps
                    )
                    resume_from = resume_pass = placed.level["pass"]
                    passes_before = (saved or {}).get("passes") or 0
                    began = (saved or {}).get("n")
                    self._pass_n = began if type(began) is int and began > 0 else None
                with store._lock:
                    record = start_unnamed_record(
                        store.record_node,
                        self.record_key,
                        kind="loop",
                        steps=steps,
                        outcome={"passes": passes_before, "pass": None},
                    )
                if store.noted:
                    with store._lock:
                        if is_parallel(self.defn):
                            record["n"] = next_number(store, self.record_key)
                        elif not placed:
                            record[FIRST_N] = next_number(store, self.record_key)
                        elif saved and type(saved.get(FIRST_N)) is int:
                            record[FIRST_N] = saved[FIRST_N]

        # Keys the loop's store already carried before the first pass. An
        # unnamed (transparent) loop writes body effects straight into the
        # enclosing node, so this is what separates "the enclosing scope" from
        # "what this iteration produced" when the scope overlay is built.
        baseline = frozenset(child_store.state)

        # Build ancestor context for children (this loop is now a parent)
        from .dynamic import _EFFECT_STYLE as _ES
        from .dynamic import AncestorContext

        _loop_t0 = time.monotonic()
        _loop_icon, _loop_color = _ES.get(f"loop:{self.defn.flow}", ("↻", "yellow"))
        self._child_ancestors = list(self._ancestors)
        self._child_ancestors.append(AncestorContext(
            name=self.defn.name or "loop",
            icon=_loop_icon,
            color=_loop_color,
            start=_loop_t0,
            indent="  " * self.depth,
        ))

        try:
            if self.defn.each_def:
                # Collection iteration mode
                if meta:
                    meta["mode"] = "each"
                    meta["each_in_path"] = self.defn.each_def.in_path
                    meta["each_as"] = self.defn.each_def.as_name

                collection, each_error = self._resolve_collection(ctx)
                if placed:
                    self._has_pass(placed.level["pass"], collection, each_error, store)
                if meta and (
                    not collection or self._bounds_text(len(collection)) is not None
                ):
                    meta.pop("progress", None)  # No pass runs.
                    if not collection and self.defn.flow == "chain" and "item_digests" in meta:
                        go_back_to(0)
                        for field in ("item_digests", "pass_labels"):
                            meta.pop(field, None)
                    if not collection and has_finished_passes(meta):
                        # The loop is over, and has none of the passes that an earlier run left.
                        TreePasses(child_store, []).go_on()
                        for field in (*TREE_PASS_FIELDS, "pass_labels"):
                            meta.pop(field, None)

                if each_error is not None:
                    # An unresolved path is not an exhausted collection: the
                    # caller pointed at nothing, and silently running zero
                    # iterations would mask the misspelled path.
                    termination_reason = "collection_unresolved"
                    if meta:
                        meta["each_in_error"] = each_error
                elif not collection:
                    termination_reason = "collection_exhausted"
                elif (bounds_text := self._bounds_text(len(collection))) is not None:
                    bounds_error = LoopBoundsError(bounds_text)
                    if self.defn.on_error == "fail":
                        raise bounds_error
                    # break/continue: gated the same way a pass-level failure
                    # is (see below) — the loop never starts a pass, same as
                    # collection_unresolved, but the bound violation is still
                    # recorded since there is no per-pass node to carry it.
                    # An unnamed loop has no node (meta is None) to carry
                    # that record at all, so log loudly here or the failure
                    # leaves no trace anywhere.
                    logger.warning(
                        "Loop %r: %s; on_error=%s, stopping the loop",
                        self.defn.name or "<unnamed>",
                        bounds_error,
                        self.defn.on_error,
                    )
                    termination_reason = "error"
                    termination_detail = str(bounds_error)
                    if meta:
                        meta["error"] = str(bounds_error)
                    if record is not None:
                        record["error"] = str(bounds_error)
                    # An interrupt is never lost just because on_error
                    # degraded this loop's own bounds error (#799).
                    raise_if_interrupted_outside_cleanup()
                elif self.defn.flow == "tree":
                    # Parallel iteration: submit all at once, collect results in order.
                    # Each thread gets a shallow overlay of ctx, the same
                    # {**ctx, ...} the chain path below builds, not a
                    # deepcopy — cheap regardless of how large the run state
                    # or the collection is (#268). This is safe because
                    # nothing a body effect does can write back through a
                    # shared nested dict: every write lands in the thread's
                    # own isolated Store (below), never in ctx itself, and
                    # every value a body effect reads out of ctx and hands to
                    # a tool/prompt is already a fresh copy by the time it
                    # leaves this process — template rendering stringifies it
                    # (core.templates), and params_json round-trips it through
                    # json.loads. A nested dict an iteration's own item shares
                    # with a sibling (or with ctx itself) is read, never
                    # mutated in place, so sharing it by reference costs
                    # nothing. See test_loop_tree_each_shallow_overlay for the
                    # isolation this relies on. What the containers around note
                    # meanwhile is no part of it (SeenFromBranches).
                    capped = (
                        collection
                        if self.defn.max_iterations is None
                        else collection[: self.defn.max_iterations]
                    )
                    total = len(capped)
                    # Per #271: "total is the collection length for each
                    # loops" — the uncapped length, even when `truncate`
                    # means fewer than that will ever actually run.
                    _progress_total = len(collection)
                    kept = frozenset(placed.level["keep"]) if placed else frozenset()
                    passes: TreePasses | None = None
                    if meta is not None:
                        passes = TreePasses(child_store, capped)
                        if placed:
                            passes.start_from(kept, meta.get("failed_passes") or [])
                        elif self.resume:
                            passes.go_on()
                            kept = passes.kept
                        else:
                            passes.start()
                        meta["progress"] = _loop_progress(
                            _loop_t0, len(passes.kept), _progress_total
                        )

                    # The real ceiling on how many iterations can ever be
                    # concurrently pending — bounded by max_concurrency when
                    # set, else every iteration runs at once.
                    running = total - len([i for i in kept if i < total])
                    effective_concurrency = (
                        running
                        if self.defn.max_concurrency is None
                        else max(1, min(self.defn.max_concurrency, running))
                    )

                    # One signal, before any branch starts, naming how many
                    # can ever be concurrently pending — lets a listener
                    # (MCP's RunManager) wait for a real completion/pause
                    # count instead of guessing from a debounce window (#237)
                    # — and the true branch total, for `--events` (#423).
                    if running or not kept:
                        store.fire_concurrent_dispatch(
                            self.defn.name, effective_concurrency, running
                        )

                    seen = SeenFromBranches(child_store._lock, call_path(child_store, None))
                    seen.now(ctx)  # Before any pass makes its notes.
                    iter_ctxs: list[tuple[int, dict[str, Any]]] = []
                    for idx, item in enumerate(capped):
                        iter_ctx = {
                            **ctx,
                            self.defn.each_def.as_name: item,
                            "_loop_index": idx,
                            "iter": {"index": idx},
                        }
                        iter_ctxs.append((idx, iter_ctx))

                    # Per-thread isolated stores: each thread writes into its own
                    # state dict, so no iteration sees another's writes, while
                    # every effect inside still reports to the run's observers
                    # at its full path (see Store.parallel_branches).
                    isolated_stores = child_store.parallel_branches(total)
                    if self.record_key is not None:
                        for isolated in isolated_stores:
                            isolated.noted_at = self.record_key

                    results: dict[int, dict[str, Any]] = {}
                    errors: dict[int, Exception] = {}
                    kept_failed: list[int] = []
                    #: The passes in which `--until`'s step ended, and those of
                    #: them that it left unfinished.
                    tree_stopped: list[int] = []
                    unfinished: list[int] = []
                    if placed and meta is not None and passes is not None:
                        kept_failed = [i for i in meta.get("failed_passes") or [] if i < total]
                        for i in kept - {*kept_failed}:
                            if i < total:
                                results[i] = self._kept_record(node, i)
                        at = placed.level["pass"]
                        if at < total:
                            isolated_stores[at].state[f"iter_{at}"] = passes.node_to_go_on_in(at)
                    elif passes is not None:
                        results.update((i, self._kept_record(node, i)) for i in passes.kept)
                        for i in passes.begun:
                            isolated_stores[i].state[f"iter_{i}"] = passes.node_to_go_on_in(i)

                    def bring_together() -> None:
                        """The passes ran in stores of their own: puts what they wrote, and
                        which of them ended well, in the loop's."""
                        nonlocal iteration_count, last_completed
                        if self.defn.name:
                            with child_store._lock:
                                sort_notes(child_store.record_node)
                        # Merge isolated stores back into child_store sequentially
                        with child_store._lock:
                            for isolated in isolated_stores:
                                child_store.state.update(isolated.state)
                        if passes is not None:
                            passes.put_in_order()

                        # Assemble results in original order
                        iterations_effects.clear()
                        completed_indices.clear()
                        failed_passes.clear()
                        iteration_count, last_completed = 0, None
                        for idx in range(total):
                            if idx in results:
                                iterations_effects.append(results[idx])
                                iteration_count += 1
                                last_completed = idx
                                completed_indices.append(idx)
                                if record is not None:
                                    record["passes"] = passes_before + len(completed_indices)
                        failed_passes.extend(sorted({*errors, *kept_failed}))

                    _tree_done = len(results) + len(kept_failed)

                    # Build animated per-iteration tracker for verbose display
                    tree_tracker: _LoopIterTracker | None = None
                    if self.verbose and total > 0 and self.defn.body:
                        from .dynamic import _EFFECT_STYLE, _effect_type_label
                        _tl = _effect_type_label(self.defn.body[0])
                        _icon, _color = _EFFECT_STYLE.get(_tl, ("◆", "cyan"))
                        _bname = getattr(self.defn.body[0], "name", None) or "?"
                        tree_tracker = _LoopIterTracker(
                            total=total,
                            name=_bname,
                            indent="  " * (self.depth + 1),
                            icon=_icon,
                            color=_color,
                            ancestors=self._child_ancestors,
                            loop_name=self.defn.name if meta is not None else None,
                        )
                        if meta is not None:
                            tree_tracker.set_progress(meta["progress"])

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

                    with live_ctx:
                        # Deliberately not ``with ThreadPoolExecutor(...) as
                        # executor:`` — ``Executor.__exit__`` unconditionally
                        # calls ``shutdown(wait=True)`` on the way out of a
                        # ``with`` block, exception or not, which would
                        # silently re-block the main thread on an already-
                        # running pass's own worker thread even after the
                        # cancellation path below already called
                        # ``shutdown(wait=False, cancel_futures=True)``
                        # (#385 follow-up, same fix as dynamic.py's own tree
                        # flow — see its longer comment). Managing shutdown
                        # explicitly means the cancellation path's own
                        # non-blocking shutdown is the only one that ever
                        # runs.
                        executor = ThreadPoolExecutor(
                            max_workers=self.defn.max_concurrency
                        )
                        # Built empty, before the try, and filled by a
                        # plain loop rather than a dict comprehension
                        # (#385): a ``KeyboardInterrupt``/
                        # ``RunCancelledBySignal`` landing mid-comprehension
                        # left this name unbound, so the ``except`` below
                        # calling ``future_to_idx.keys()`` raised
                        # ``UnboundLocalError`` instead of a cancellation
                        # (mirrors dynamic.py's own tree-flow fix). Filling
                        # it incrementally also means any pass already
                        # submitted before that happens is still waited for
                        # below, not silently dropped.
                        future_to_idx: dict = {}
                        # Second line of defense (#555 follow-up):
                        # every future the pool actually accepted,
                        # appended inside the same `deferred_signal_
                        # region` as the submit call that returned it
                        # below -- independent of `future_to_idx` itself
                        # ever recording it, mirrors dynamic.py's own
                        # tree-flow fix.
                        all_submitted: list = []
                        try:
                            # Each branch's own ``isolated_stores[idx]`` resets
                            # its path prefix (Store.parallel_branches), so a
                            # model call inside it would otherwise lose this
                            # loop's own absolute path — pushed here, before
                            # ``submit_with_context`` copies the submitting
                            # thread's contextvars into the worker (#362).
                            # ``child_store``, not ``self.defn.name`` on the
                            # outer ``store``: an unnamed loop's ``child_store``
                            # *is* ``store`` (see above), so this also covers
                            # the transparent case without formatting a
                            # ``None`` name into the path (#370).
                            with nested_container(child_store, None):
                                for idx, iter_ctx in iter_ctxs:
                                    if idx in kept:
                                        continue
                                    # One `deferred_signal_region` around
                                    # both the submit and recording its
                                    # future (#555 follow-up) -- mirrors
                                    # dynamic.py's own tree-flow fix; see
                                    # `submit_with_context`'s own
                                    # docstring for why it asserts rather
                                    # than opening its own narrower region.
                                    with deferred_signal_region():
                                        future = submit_with_context(
                                            executor,
                                            self._execute_tree_pass,
                                            stopped=tree_stopped,
                                            results=results,
                                            passes=passes,
                                            store=isolated_stores[idx],
                                            ctx=iter_ctx,
                                            iteration=idx,
                                            baseline=baseline,
                                            parallel=True,
                                            tracker=tree_tracker,
                                            iter_label=f"[{idx}]",
                                            resume=self._pass_resume(idx, placed.level["pass"], placed)
                                            if placed
                                            else passes is not None and idx in passes.begun,
                                            seen=seen,
                                            loop_meta=meta,
                                        )
                                        all_submitted.append(future)
                                        future_to_idx[future] = idx
                            # as_completed_promptly, not stdlib
                            # as_completed: a signal landing on a
                            # worker thread rather than this one must
                            # still wake this thread promptly enough
                            # to run its pending handler (#385
                            # follow-up, mirrors dynamic.py's own
                            # tree-flow fix) — see that function's own
                            # docstring.
                            for future in as_completed_promptly(future_to_idx):
                                i = future_to_idx[future]
                                try:
                                    if not future.result():
                                        unfinished.append(i)
                                except RunCancelledBySignal:
                                    unfinished.append(i)
                                    raise
                                except Exception as exc:
                                    errors[i] = exc
                                finally:
                                    _tree_done += i not in unfinished
                                    _tree_progress = _loop_progress(
                                        _loop_t0, _tree_done, _progress_total
                                    )
                                    if meta is not None:
                                        # Mutates the same dict `child_store`'s
                                        # branch publishers read `self.state`
                                        # from (see Store.parallel_branches) —
                                        # it rides along on the next branch's
                                        # own publish (or the merge-then-
                                        # publish below, for the last one) and
                                        # must NOT publish here itself: at this
                                        # point `store.root_state` is still the
                                        # pre-merge snapshot (this iteration's
                                        # own isolated-store write hasn't been
                                        # folded into `child_store.state` yet),
                                        # so publishing it would overwrite the
                                        # correct, already-published snapshot
                                        # with a stale one that's missing the
                                        # pass that just finished.
                                        meta["progress"] = _tree_progress
                                    if tree_tracker is not None:
                                        tree_tracker.set_progress(_tree_progress)
                                    # This iteration is done, whether or not
                                    # it ever registered a prompt — one fewer
                                    # settle point a listener still needs to
                                    # see (#237).
                                    store.fire_branch_settled(self.defn.name)
                            # Every future is already done by the time the loop
                            # above ends, so this only reaps finished worker
                            # threads. It is one region with the merge: the loop
                            # has noted which passes have finished, and a signal
                            # in between would leave the notes without what the
                            # passes did.
                            with deferred_signal_region():
                                executor.shutdown(wait=True)
                                bring_together()
                        except BaseException:
                            # Cancellation (SIGINT/SIGTERM): a pass the
                            # pool has not yet dequeued must never start
                            # (#356), the same fix as dynamic.py's own
                            # tree flow — see its longer comment on the
                            # identical call, including
                            # ``wait_for_cancelled_branches``'s own
                            # unbounded, polled wait (not ``wait=True``,
                            # not no-wait-at-all) for an already-running
                            # pass's worker thread.
                            #
                            # One region around both calls, not two --
                            # see dynamic.py's own identical call for the
                            # full reasoning: `shutdown(cancel_futures=
                            # True)` dequeues not-yet-started futures
                            # itself (`get_nowait()`, no worker races it
                            # for them), but its own `Future.cancel()` still
                            # touches a lock a worker could be mid-
                            # release of; splitting this into two regions
                            # let a first signal landing during the wait
                            # below cut it short, reset the token while a
                            # still-running pass was mid-step, and let it
                            # start its next step after cancellation had
                            # already been reported. One region keeps the
                            # signal's exception parked (via `check_
                            # deferred_signal`, polled inside `as_
                            # completed_promptly`) until every already-
                            # submitted pass has actually finished; a
                            # second signal still ends the process at
                            # once regardless. When this `except` was
                            # entered by something other than a signal and
                            # one then lands during the wait, it is the
                            # signal's exception that reaches the top
                            # (chained onto the original via the implicit
                            # `__context__` this `except` is already
                            # handling) and picks the exit code -- a
                            # cancelled run reports cancellation.
                            #
                            # `all_submitted`, not `future_to_idx.keys()`
                            # (#555 follow-up): a strict superset.
                            with deferred_signal_region():
                                executor.shutdown(wait=False, cancel_futures=True)
                                wait_for_cancelled_branches(all_submitted)
                                if passes is not None:
                                    # What the passes did is what a `--resume` keeps.
                                    bring_together()
                            raise

                    # Fire on_write once after merge
                    if store.on_write:
                        store.on_write(store.root_state)

                    # Truncation status is independent of whether any
                    # iteration errored — an on_error: continue run with
                    # failures is still exhausted (or still truncated) on its
                    # own terms, not silently relabeled by the errors.
                    if total < len(collection):
                        # each.truncate: true cut the collection short.
                        termination_reason = "max_iterations_reached"
                        unvisited = len(collection) - total
                    else:
                        termination_reason = "collection_exhausted"

                    if tree_stopped and until is not None:
                        if unfinished and not (errors and self.defn.on_error == "fail"):
                            raise RunStopped
                        # Every pass is done: the loop ends, and what is around it stops.
                        until.hand_on()
                    if errors or kept_failed:
                        if errors and self.defn.on_error == "fail":
                            termination_reason = "error"
                            # `errors` fills in completion order (as_completed_promptly),
                            # not iteration order — every pass is already
                            # running under tree flow, so raising whichever
                            # thread happened to fail first is nondeterministic
                            # and names no index. Report the lowest `each`
                            # index instead, deterministically, with the index
                            # named in the message; the original exception and
                            # traceback are preserved as the cause.
                            lowest_idx = min(errors)
                            failing_exc = errors[lowest_idx]
                            raise RuntimeError(
                                f"loop {self.defn.name or '<unnamed>'!r} "
                                f"iteration [{lowest_idx}]: {failing_exc}"
                            ) from failing_exc
                        if self.defn.on_error == "break":
                            termination_reason = "error"
                        # continue: keep the truncation/exhaustion reason
                        # computed above — errors don't change it.
                        # Every branch already finished running (tree flow
                        # dispatches them all at once) — an interrupt one
                        # of them hit is never lost just because on_error
                        # degraded its own failure (#799).
                        raise_if_interrupted_outside_cleanup()
                else:
                    # Sequential iteration (default)
                    total = len(collection)
                    # A resumed loop's reused passes (#270) already happened
                    # on an earlier call — `done` starts at `resume_from`,
                    # not 0, so the progress line and meta.progress don't
                    # claim a fresh run is further behind than it is.
                    if meta is not None:
                        items = collection[: self.defn.max_iterations]
                        if self.resume is True and isinstance(meta.get("item_digests"), list):
                            others_from = passes_with_the_same_items(meta["item_digests"], items)
                            if others_from <= resume_from:
                                go_back_to(others_from)
                        meta["item_digests"] = [item_digest(item) for item in items[:resume_from]]
                        meta["progress"] = _loop_progress(_loop_t0, resume_from, total)
                    _progress_enabled = self.progress_display and bool(self.defn.name)
                    _progress_name = self.defn.name or ""
                    with _loop_progress_status(
                        _progress_enabled,
                        _format_loop_progress_line(_progress_name, resume_from, total, None),
                    ) as _status:
                        for idx, item in enumerate(collection):
                            if idx < resume_from:
                                # Kept from the saved state above (#270) — not
                                # re-rendered, not re-dispatched.
                                continue
                            if (
                                self.defn.max_iterations is not None
                                and idx >= self.defn.max_iterations
                            ):
                                # Only reachable under each.truncate: true — the
                                # fail-fast check above already stopped the
                                # untruncated case before the first pass.
                                termination_reason = "max_iterations_reached"
                                unvisited = total - idx
                                break

                            # Bind current item to context
                            if stopping:
                                raise RunStopped
                            last_begun = idx
                            if record is not None:
                                self._begin_pass(store, record, idx)
                            if meta is not None:
                                meta["item_digests"].append(item_digest(item))
                            iter_ctx = dict(ctx)
                            iter_ctx[self.defn.each_def.as_name] = item
                            iter_ctx["_loop_index"] = idx
                            iter_ctx["iter"] = {"index": idx}
                            iter_ctx = self._with_prev(iter_ctx, prev_writes, child_store)

                            try:
                                iter_effects, iter_writes, stopping = self._execute_body(
                                    store=child_store,
                                    ctx=iter_ctx,
                                    iteration=idx,
                                    baseline=baseline,
                                    iter_label=f"[{idx}]",
                                    resume=self._pass_resume(idx, resume_pass, placed),
                                    loop_meta=meta,
                                )
                                iterations_effects.append(iter_effects)
                                iteration_count += 1
                                last_completed = idx
                                completed_indices.append(idx)
                                if record is not None:
                                    record["passes"] = passes_before + len(completed_indices)
                                prev_writes = iter_writes
                                if meta is not None:
                                    # `idx + 1`, not `iteration_count`
                                    # (successes only): `done` must count
                                    # every pass that's finished running,
                                    # the same as the failed-pass branch
                                    # below and tree flow's `_tree_done` —
                                    # otherwise a run with any earlier
                                    # on_error: continue failure would
                                    # undercount `done` for every pass after
                                    # it (issue #331).
                                    progress = _loop_progress(_loop_t0, idx + 1, total)
                                    meta["progress"] = progress
                                    if _status is not None:
                                        _status.update(
                                            _format_loop_progress_line(
                                                _progress_name,
                                                idx + 1,
                                                total,
                                                progress["eta_s"],
                                            )
                                        )
                                # A run that is killed goes on after them.
                                if meta is not None:
                                    _write_passes(meta, completed_indices, failed_passes)
                                # Publish after every completed pass, the same
                                # path the tree flow uses since #291 — otherwise
                                # --live-state and other state observers see
                                # nothing of a chain loop until it finishes (#299).
                                if store.on_write:
                                    store.on_write(store.root_state)
                            except Exception:
                                stopping = until is not None and until.take()
                                if stopping and until is not None and self.defn.on_error == "fail":
                                    until.hand_on()
                                failed_passes.append(idx)
                                # A failed pass still finished running — tree
                                # flow counts it toward `done` the same way
                                # (see the `finally` above); leaving `done`
                                # frozen here would freeze the line and
                                # overestimate the ETA across a run with any
                                # on_error: continue/break failures (issue
                                # #331).
                                if meta is not None:
                                    progress = _loop_progress(_loop_t0, idx + 1, total)
                                    meta["progress"] = progress
                                    if _status is not None:
                                        _status.update(
                                            _format_loop_progress_line(
                                                _progress_name,
                                                idx + 1,
                                                total,
                                                progress["eta_s"],
                                            )
                                        )
                                if self.defn.on_error == "fail":
                                    termination_reason = "error"
                                    raise
                                if self.defn.on_error == "break":
                                    termination_reason = "error"
                                # An interrupt during this pass's own
                                # handling is never lost just because
                                # on_error degraded its failure (#799).
                                raise_if_interrupted_outside_cleanup()
                                if self.defn.on_error == "break":
                                    break
                                # continue: skip this iteration
                                # As above: a run that is killed goes on after it.
                                if meta is not None:
                                    _write_passes(meta, completed_indices, failed_passes)
                        else:
                            termination_reason = "collection_exhausted"

            elif self.defn.while_def:
                # Condition-based iteration mode
                if meta:
                    meta["mode"] = self.defn.while_def.mode
                if placed:
                    self._has_pass(placed.level["pass"], None, None, store)

                # What the pass that just finished wrote. The condition is
                # checked *between* passes, so it reads the previous
                # iteration's output under the same within-iteration names the
                # body itself uses — a grammar a body template can use but a
                # condition template cannot would send control flow wrong
                # rather than merely rendering a prompt empty.
                last_writes: dict[str, Any] = (
                    prev_writes if resume_from > 0 and prev_writes is not None else {}
                )
                iteration_count = resume_from

                # A resumed loop's reused passes (#270) count toward `done`
                # from the start, the same as the chain `each` branch above.
                if meta is not None:
                    meta["progress"] = _loop_progress(
                        _loop_t0, iteration_count, self.defn.max_iterations
                    )
                _progress_enabled = self.progress_display and bool(self.defn.name)
                _progress_name = self.defn.name or ""
                _progress_cm = _loop_progress_status(
                    _progress_enabled,
                    _format_loop_progress_line(
                        _progress_name, iteration_count, self.defn.max_iterations, None
                    ),
                )
                _status = _progress_cm.__enter__()
                try:
                    while (
                        self.defn.max_iterations is None
                        or iteration_count < self.defn.max_iterations
                    ):
                        # A pass `min_iterations` already forces runs without
                        # consulting the condition at all — not evaluating it and
                        # discarding the answer, never evaluating it (#298). A
                        # `mode: cel` condition that reads state only the body
                        # itself sets would otherwise warn about an unset path on
                        # every one of these passes; a `mode: model` condition
                        # would otherwise make — and throw away — a model call.
                        if stopping and until is not None and not until.question_next:
                            raise RunStopped
                        if iteration_count < self.defn.min_iterations:
                            should_continue = True
                        elif iteration_count == resume_pass:
                            # The pass the saved run stopped in (#573): its
                            # condition held when it started, and asking
                            # again against a half-updated state could end
                            # the loop with the pass half done.
                            should_continue = True
                        else:
                            # Check continuation condition. A CEL expression that
                            # cannot be evaluated raises (see ``cel_eval``) rather
                            # than answering False — a broken condition used to be
                            # indistinguishable from an exhausted loop.
                            # A per-check overlay, not a mutation of ctx: a while
                            # loop must not leak its own _loop_index/iter onto the
                            # caller's dict (see #260). The values match what the
                            # old leaking mutation left behind for this same check,
                            # on purpose — the condition sees the *last finished*
                            # pass's index (-1 before the first pass), not the pass
                            # about to run, because that is the spelling every
                            # existing `+ 1`-compensated condition already assumes.
                            # `iter.count` (0 before the first pass) is the
                            # uncompensated equivalent for new conditions:
                            # `state.iter.count < N` reads the same as
                            # `state.iter.index + 1 < N`.
                            cond_ctx = {
                                **ctx,
                                "iter": {"index": iteration_count - 1, "count": iteration_count},
                            }
                            try:
                                eval_ctx = _step_ctx(
                                cond_ctx, store=child_store, local=last_writes
                            )
                                should_continue = self._evaluate_condition(
                                    store=child_store,
                                    ctx=eval_ctx,
                                )
                                if meta:
                                    self._record_answer(meta)

                                # Written right after the evaluation above and before the
                                # chosen outcome's pass or break (#628) -- the exception
                                # branches below (fail, break/continue) already wrote their
                                # own, since neither falls through to here.
                                child_store.fire_decision(
                                    None,
                                    kind="while",
                                    mode=self.defn.while_def.mode,
                                    outcome={"continue": should_continue, "iteration": iteration_count},
                                    inputs=(
                                        self._decision_inputs(ctx=eval_ctx)
                                        if child_store.decision is not None
                                        else {}
                                    ),
                                )
                            except Exception as exc:
                                if meta:
                                    self._record_answer(meta)
                                if self.defn.on_error == "fail":
                                    termination_reason = "error"
                                    child_store.fire_decision(
                                        None,
                                        kind="while",
                                        mode=self.defn.while_def.mode,
                                        outcome={"continue": False, "iteration": iteration_count},
                                        inputs=(
                                            self._decision_inputs(ctx=eval_ctx)
                                            if child_store.decision is not None
                                            else {}
                                        ),
                                        error=str(exc),
                                    )
                                    raise
                                # break/continue: a condition we cannot evaluate can
                                # never become false, so continuing would spin to
                                # max_iterations. Both stop the loop, loudly.
                                logger.warning(
                                    "Loop %r: while-condition failed (%s); on_error=%s, "
                                    "stopping the loop",
                                    self.defn.name or "<unnamed>",
                                    exc,
                                    self.defn.on_error,
                                )
                                termination_reason = "condition_error"
                                if meta:
                                    meta["error"] = str(exc)
                                if record is not None:
                                    record["error"] = str(exc)
                                child_store.fire_decision(
                                    None,
                                    kind="while",
                                    mode=self.defn.while_def.mode,
                                    outcome={"continue": False, "iteration": iteration_count},
                                    inputs=(
                                        self._decision_inputs(ctx=eval_ctx)
                                        if child_store.decision is not None
                                        else {}
                                    ),
                                    error=str(exc),
                                )
                                # An interrupt is never lost just because
                                # on_error degraded this condition's own
                                # failure (#799).
                                raise_if_interrupted_outside_cleanup()
                                break

                        if not should_continue and iteration_count >= self.defn.min_iterations:
                            termination_reason = "condition_false"
                            break

                        # Per-pass overlay, like each already builds — never a
                        # mutation of the caller's ctx (see #260): at the root
                        # ctx IS the run state, and nested inside another loop's
                        # body it is that outer pass's own dict.
                        if stopping:
                            raise RunStopped
                        last_begun = iteration_count
                        if record is not None:
                            self._begin_pass(store, record, iteration_count)
                        iter_ctx = {
                            **ctx,
                            "_loop_index": iteration_count,
                            "iter": {"index": iteration_count},
                        }
                        iter_ctx = self._with_prev(iter_ctx, prev_writes, child_store)
                        try:
                            iter_effects, last_writes, stopping = self._execute_body(
                                store=child_store,
                                ctx=iter_ctx,
                                iteration=iteration_count,
                                baseline=baseline,
                                iter_label=f"[{iteration_count}]",
                                resume=self._pass_resume(iteration_count, resume_pass, placed),
                                loop_meta=meta,
                            )
                            iterations_effects.append(iter_effects)
                            last_completed = iteration_count
                            completed_indices.append(iteration_count)
                            if record is not None:
                                record["passes"] = passes_before + len(completed_indices)
                            iteration_count += 1
                            prev_writes = last_writes
                            if meta is not None:
                                progress = _loop_progress(
                                    _loop_t0, iteration_count, self.defn.max_iterations
                                )
                                meta["progress"] = progress
                                if _status is not None:
                                    _status.update(
                                        _format_loop_progress_line(
                                            _progress_name,
                                            iteration_count,
                                            self.defn.max_iterations,
                                            progress["eta_s"],
                                        )
                                    )
                            # A run that is killed goes on after them.
                            if meta is not None:
                                _write_passes(meta, completed_indices, failed_passes)
                            # Publish after every completed pass — see the each
                            # (chain) branch above and #299.
                            if store.on_write:
                                store.on_write(store.root_state)
                        except Exception:
                            stopping = until is not None and until.take()
                            if stopping and until is not None and self.defn.on_error == "fail":
                                until.hand_on()
                            failed_passes.append(iteration_count)
                            # A failed pass still finished running — tree
                            # flow counts it toward `done` the same way;
                            # leaving `done` frozen here would freeze the
                            # line and overestimate the ETA across a run
                            # with any on_error: continue/break failures
                            # (issue #331).
                            if meta is not None:
                                progress = _loop_progress(
                                    _loop_t0, iteration_count + 1, self.defn.max_iterations
                                )
                                meta["progress"] = progress
                                if _status is not None:
                                    _status.update(
                                        _format_loop_progress_line(
                                            _progress_name,
                                            iteration_count + 1,
                                            self.defn.max_iterations,
                                            progress["eta_s"],
                                        )
                                    )
                            if self.defn.on_error == "fail":
                                termination_reason = "error"
                                raise
                            if self.defn.on_error == "break":
                                termination_reason = "error"
                            # An interrupt during this pass's own handling
                            # is never lost just because on_error
                            # degraded its failure (#799).
                            raise_if_interrupted_outside_cleanup()
                            if self.defn.on_error == "break":
                                break
                            # continue: skip this iteration
                            # As above: a run that is killed goes on after it.
                            if meta is not None:
                                _write_passes(meta, completed_indices, failed_passes)
                            iteration_count += 1
                finally:
                    _progress_cm.__exit__(None, None, None)

                if termination_reason == "max_iterations_reached":
                    # The while python-loop above exited on its own condition
                    # (iteration_count reached the cap) without any break
                    # setting a different reason — the cap stopped the loop,
                    # not the while-condition converging. Distinguishable from
                    # a converged run only here, so surface it loudly — via
                    # the console under --verbose (nicer formatting, already
                    # the user-facing channel for this flag), or `logger`
                    # otherwise so it still reaches the CLI's stderr handler;
                    # never both, or the same message doubles up on screen.
                    if self.verbose:
                        _console.print(
                            f"[warn]⚠[/warn] Loop {self.defn.name or '<unnamed>'!r} "
                            f"stopped after {iteration_count} iterations: "
                            f"max_iterations ({self.defn.max_iterations}) reached "
                            f"without the while-condition becoming false"
                        )
                    else:
                        logger.warning(
                            "Loop %r: stopped after %d iterations because "
                            "max_iterations (%d) was reached, not because the "
                            "while-condition became false",
                            self.defn.name or "<unnamed>",
                            iteration_count,
                            self.defn.max_iterations,
                        )

            if stopping and node is not None and last_begun is not None:
                # The loop may have ended because its `while` couldn't be asked.
                _forget_passes_after(node, last_begun)
            if node:
                termination: dict[str, Any] = {"reason": termination_reason}
                if unvisited is not None:
                    termination["unvisited"] = unvisited
                if termination_detail is not None:
                    termination["detail"] = termination_detail
                node["value"] = {
                    "iterations": iteration_count,
                    "termination": termination,
                    "effects_by_iteration": iterations_effects,
                }
                if meta:
                    meta["completed_at"] = _now_iso()
                    _write_passes(meta, completed_indices, failed_passes)

                # collect: aggregate the named body effect's .value across all iterations
                if self.defn.collect:
                    node["collected"] = {
                        "value": self._collect_values(node, completed_indices)
                    }

                self._link_last(node, last_completed)
            if record is not None:
                record["completed_at"] = _now_iso()
                if self.record_key is not None and not record["error"]:
                    end_loop(store, self.record_key)

            if is_named and self.defn.name:
                store.fire_effect_complete(self.defn.name, node or {})
            if stopping and until is not None:
                until.hand_on()

        except RunStopped:
            # `--until`: unfinished and without an error. The passes that are done
            # are on the record, so `--resume` goes on in the one that isn't.
            if meta is not None and node is not None:
                node["value"] = None
                _write_passes(meta, completed_indices, failed_passes)
                if last_begun is not None:
                    _forget_passes_after(node, last_begun)
                node.pop("last", None)
                node.pop("collected", None)
                self._link_last(node, last_completed)
                if self.defn.name:
                    store.fire_effect_complete(self.defn.name, node)
            raise
        except BaseException as e:
            # An interrupt (Ctrl-C, SIGTERM, SIGHUP, a cancelled run) is not
            # an Exception, but the passes finished before it are exactly
            # what `cof run --resume` continues after (#574): it records the
            # same as a failure, then propagates unchanged. Its text is
            # never empty, or the record would read as finished cleanly.
            from .dynamic import _error_text

            if stopping and until is not None:
                until.hand_on()
                if node is not None and last_begun is not None:
                    _forget_passes_after(node, last_begun)
            error_text = str(e) if isinstance(e, Exception) else _error_text(e)
            if meta:
                note_cut_off(meta, e)
                meta["error"] = error_text
                meta["completed_at"] = _now_iso()
                # Whatever passes this call did complete before the
                # failure stay resumable, even though the loop as a whole
                # didn't finish (#270 F5).
                _write_passes(meta, completed_indices, failed_passes)
            if node:
                node["value"] = {
                    "iterations": iteration_count,
                    "termination": {
                        "reason": "error",
                        "detail": error_text,
                    },
                    "effects_by_iteration": iterations_effects,
                }
                if self.defn.collect:
                    node["collected"] = {
                        "value": self._collect_values(node, completed_indices)
                    }
                self._link_last(node, last_completed)
            if record is not None:
                note_cut_off(record, e)
                record["error"] = error_text
                record["completed_at"] = _now_iso()
            if is_named and self.defn.name:
                # Balances the start fired before the first iteration — a
                # loop that blew up still closes its pair.
                store.fire_effect_complete(self.defn.name, node or {})
            raise

    def _link_last(
        self, node: dict[str, Any], last_completed: int | None
    ) -> None:
        """Expose the final *completed* pass at ``last``.

        An alias, not a copy: ``last`` and ``iter_<N>`` share the same dict,
        so ``prime.<loop>.last.<step>.value`` and every deeper field path
        resolve exactly as the iter node does. A pass that errored under
        ``on_error: continue``/``break`` is skipped in favor of the last one
        that finished, and a zero-iteration loop writes no ``last`` key at
        all — reads fall through/render empty exactly like a missing
        ``iter_<N>``. Saved state writes the alias as a reference to the
        pass, not a second copy (:mod:`circuitry.core.saved_state`).
        """
        if last_completed is None:
            return
        iter_node = node.get(f"iter_{last_completed}")
        if isinstance(iter_node, dict):
            node["last"] = iter_node

    def _collect_values(
        self, node: dict[str, Any], completed_indices: list[int]
    ) -> list[Any]:
        """Aggregate the ``collect`` target's value across every pass that
        produced one, in pass order.

        Reads *completed_indices* — the passes this ``execute()`` call
        itself completed, tracked as they happen — rather than scanning
        ``node`` for ``iter_<N>`` keys. A named loop's node is reused across
        calls (the loop sits inside an unnamed outer loop, so every outer
        pass writes to the same node; or the run was seeded with
        ``--state``/a persistence resume), so an *older* run's ``iter_<N>``
        keys can already be sitting on the node when this call starts —
        scanning the node's keys would collect those stale passes alongside
        this run's own (#239 follow-up). A failed pass is left out entirely
        — the same contract a disabled collect target already has (its node
        exists, value ``None``, ``meta.disabled``, elided here rather than
        surfacing as a run of ``None`` entries) — even if the collect target
        itself produced a value before a later body effect in that pass
        failed.
        """
        key = self.defn.collect
        if not key:
            return []
        collected: list[Any] = []
        for i in completed_indices:
            iter_node = node.get(f"iter_{i}")
            if not isinstance(iter_node, dict):
                continue
            effect_node = iter_node.get(key)
            if not isinstance(effect_node, dict):
                continue
            if is_disabled_node(effect_node):
                continue
            collected.append(effect_node.get("value"))
        return collected

    def _resolve_collection(
        self, ctx: dict[str, Any]
    ) -> tuple[list[Any], str | None]:
        """Resolve the collection path to an actual list.

        Returns ``(collection, error)``. *error* is ``None`` only when the
        path resolved to an actual list (possibly empty); otherwise it says
        why resolution failed, so the loop can terminate with
        ``collection_unresolved`` instead of masquerading as exhausted.
        """
        if not self.defn.each_def:
            return [], None

        collection, error = collection_at(self.defn.each_def.in_path, ctx)
        if error is not None:
            logger.warning("Loop collection %s; running zero iterations", error)
        return collection, error

    def _bounds_text(self, items: int) -> str | None:
        """What is wrong with a collection of so many *items*, or None."""
        each, cap = self.defn.each_def, self.defn.max_iterations
        if each is None or cap is None or each.truncate or items <= cap:
            return None
        return (
            f"each loop {self.defn.name or '<unnamed>'!r} ({each.in_path}): collection "
            f"has {items} items but max_iterations is {cap} — raise max_iterations, bound "
            f"the collection, or set each.truncate: true to process the first {cap} and "
            "record the rest as unvisited"
        )

    def _has_pass(
        self, index: int, collection: list[Any] | None, each_error: str | None, store: Store
    ) -> None:
        """Raises if the pass that the run starts in (``--from``) is none of this loop any
        more: the inputs, or ``max_iterations``, are others than in the earlier run.
        *collection* is that of an ``each``, None for a ``while``."""
        cap = self.defn.max_iterations
        if collection is None:
            if cap is None or index < cap:
                return
            now = f"max_iterations is {cap} now."
        else:
            problem = each_error or self._bounds_text(len(collection))
            passes = 0 if problem else len(collection[:cap])
            if index < passes:
                return
            now = f"It has {passes} now" + (f": {problem}." if problem else ".")
        from .use import ChildChangedError

        path = call_path(store, self.defn.name)
        loop = path if self.defn.name else f"the loop without a name in {path}"
        raise ChildChangedError(f"There is no pass {index} of {loop} any more. {now}")

    def _record_answer(self, meta: dict[str, Any]) -> None:
        """What the model that judged this check answered, and what that and
        all the checks before it used; nothing for a CEL condition."""
        if self.defn.while_def is None or self.defn.while_def.mode == "cel":
            return
        if self.defn.while_def.decision is not None:
            meta.update(decision_meta(self.defn.while_def.decision, self._decision))
        else:
            meta["answer"] = self._model_answer
            meta["adapter"] = getattr(self.adapter, "name", "unknown")
            meta["model"] = self.model
        meta["tokens_sent"] = self._model_tokens_sent
        meta["tokens_received"] = self._model_tokens_received
        if self._model_tokens_cached_in is not None:
            meta["tokens_cached_in"] = self._model_tokens_cached_in
        else:
            meta.pop("tokens_cached_in", None)
        if self._model_tokens_cache_write is not None:
            meta["tokens_cache_write"] = self._model_tokens_cache_write
        else:
            meta.pop("tokens_cache_write", None)
        meta["tokens_sent_total"] = self._model_tokens_sent_total
        meta["tokens_received_total"] = self._model_tokens_received_total
        if self._model_tokens_cached_in_total is not None:
            meta["tokens_cached_in_total"] = (
                self._model_tokens_cached_in_total
            )
        if self._model_tokens_cache_write_total is not None:
            meta["tokens_cache_write_total"] = (
                self._model_tokens_cache_write_total
            )

    def _evaluate_condition(self, *, store: Store, ctx: dict[str, Any]) -> bool:
        """Evaluate the while condition and return a boolean result."""
        if not self.defn.while_def:
            return False

        if self.defn.while_def.mode == "cel":
            return self._evaluate_cel(store=store, ctx=ctx)
        if self.defn.while_def.decision is not None:
            return self._evaluate_decision(self.defn.while_def.decision, store=store, ctx=ctx)
        return self._evaluate_model(store=store, ctx=ctx)

    def _decision_inputs(self, *, ctx: dict[str, Any]) -> dict[str, Any]:
        """The ``decision`` line's own inputs (#628): ``answer`` for a
        model-mode condition, ``probability``/``threshold`` for a decision
        model's (#1000), or ``values``/``unset`` for a CEL one, computed from
        the same *ctx* :meth:`_evaluate_condition` read.

        Never raises -- an expression that cannot even parse already
        surfaced that as this evaluation's own failure; this bookkeeping
        must not mask it with one of its own.
        """
        if self.defn.while_def and self.defn.while_def.decision is not None:
            return probability_inputs(self.defn.while_def.decision, self._decision)
        if not self.defn.while_def or self.defn.while_def.mode == "model":
            return {"answer": self._model_answer}
        from .cel_eval import CelError, decision_inputs

        try:
            values, unset = decision_inputs(self.defn.while_def.expr or "", ctx)
        except CelError:
            return {"values": {}}
        inputs: dict[str, Any] = {"values": values}
        if unset:
            inputs["unset"] = unset
        return inputs

    def _evaluate_model(self, *, store: Store, ctx: dict[str, Any]) -> bool:
        """Cybernetic evaluation: invoke model with rendered template."""
        self._model_answer = None
        self._model_tokens_sent = None
        self._model_tokens_received = None
        self._model_tokens_cached_in = None
        self._model_tokens_cache_write = None
        if self.dry_run:
            return False  # Stop loop in dry run after first iteration

        template = self.defn.while_def.template if self.defn.while_def else ""

        # Render template against context; a failure raises into the
        # caller's on_error handling rather than asking about raw text.
        # The rendered text is the model's question, so it is prompt text:
        # ``{{x}}`` does not HTML-escape (#925).
        rendered = render_template(
            template, ctx, label="while.template", escape=False
        )

        # Invoke model to get yes/no decision. The ending says what each
        # answer does; it asks nothing. A second question there ("Should the
        # loop continue?") made smaller models end loops whose condition was
        # still true (#994).
        prompt = f"""Evaluate the following condition and respond with ONLY 'yes' or 'no':

{rendered}

If the condition is true, answer yes: the loop runs again. If it is not true, answer no: the loop ends.
Answer (yes/no):"""

        # The decision itself is this loop's own identity, not a separately
        # named sub-effect — *store* is already ``child_store``, whose own
        # path already includes this loop's name when it has one
        # (``Store.child``), so ``model_call`` is passed ``None`` rather than
        # ``self.defn.name`` again, which would double it (``prime.lp.lp``)
        # (#370). Each re-check re-asks at the same path, consumed
        # in order like any other retry/re-ask.
        with model_call(store, None), without_the_users_addresses(self.runtime_config):
            res = call_generate(
                self.adapter,
                model=model_argument(self.adapter, self.model, self.runtime_config),
                prompt=prompt,
                timeout_seconds=self.timeout_seconds,
            )
        self._model_answer = res.text
        self._model_tokens_sent = res.tokens_sent
        self._model_tokens_received = res.tokens_received
        self._model_tokens_cached_in = res.tokens_cached_in
        self._model_tokens_cache_write = res.tokens_cache_write
        if res.tokens_sent is not None:
            self._model_tokens_sent_total = (
                self._model_tokens_sent_total or 0
            ) + res.tokens_sent
        if res.tokens_received is not None:
            self._model_tokens_received_total = (
                self._model_tokens_received_total or 0
            ) + res.tokens_received
        if res.tokens_cached_in is not None:
            self._model_tokens_cached_in_total = (
                self._model_tokens_cached_in_total or 0
            ) + res.tokens_cached_in
        if res.tokens_cache_write is not None:
            self._model_tokens_cache_write_total = (
                self._model_tokens_cache_write_total or 0
            ) + res.tokens_cache_write

        # Parse response as a lenient yes/no; raises on an answer that
        # doesn't unambiguously read as one (see core.answers).
        return parse_boolean_answer(res.text or "")

    def _evaluate_decision(
        self, defn: DecisionDef, *, store: Store, ctx: dict[str, Any]
    ) -> bool:
        """Cybernetic evaluation by a decision model (#1000)."""
        self._decision = None
        self._model_tokens_sent = None
        self._model_tokens_received = None
        if self.dry_run:
            return False  # Stop loop in dry run after first iteration
        # As for a question in model mode: a run that was stopped doesn't ask,
        # and a limit on its time ends the wait for the answer.
        with model_call(store, None):
            self._decision = ask_decision(
                defn,
                field="while",
                effect_label=self.defn.name or "<unnamed>",
                ctx=ctx,
                runtime_config=self.runtime_config,
                timeout_seconds=self.timeout_seconds,
            )
        sent, received = self._decision.tokens_sent, self._decision.tokens_received
        self._model_tokens_sent, self._model_tokens_received = sent, received
        if sent is not None:
            self._model_tokens_sent_total = (self._model_tokens_sent_total or 0) + sent
        if received is not None:
            self._model_tokens_received_total = (
                self._model_tokens_received_total or 0
            ) + received
        return self._decision.probability >= defn.threshold

    def _evaluate_cel(self, *, store: Store, ctx: dict[str, Any]) -> bool:
        """Deterministic evaluation: evaluate CEL expression against state."""
        from .cel_eval import evaluate_cel

        if not self.defn.while_def:
            return False

        return evaluate_cel(
            self.defn.while_def.expr or "",
            ctx,
            strict=self.defn.while_def.strict,
            where=step_label("while of loop", store, self.defn.name, own_store=True),
        )

    def _body_names(self) -> frozenset[str]:
        """The names that this loop's body writes, those in an unnamed ``if``
        or loop in it too."""
        if self._own_names is None:
            from .dynamic import region_effect_names

            self._own_names = region_effect_names(self.defn.body)
        return self._own_names

    def _kept_record(self, node: dict[str, Any], index: int) -> dict[str, Any]:
        """What ``effects_by_iteration`` says of pass *index* of *node*, the loop's
        own, when the pass is reused: a step was disabled if its node says so."""
        nodes = node.get(f"iter_{index}")
        effects = []
        for i, effect in enumerate(self.defn.body):
            name = getattr(effect, "name", None)
            effects.append({"type": type(effect).__name__, "name": name})
            if (
                name
                and isinstance(nodes, dict)
                and is_disabled_node(own_node(node, nodes, f"iter_{index}.{i}", name))
            ):
                effects[-1]["disabled"] = True
        return {"executed_effects": effects, "count": len(effects)}

    @staticmethod
    def _pass_resume(index: int, resume_pass: int | None, placed: Cursor | None) -> Resume:
        if index != resume_pass:
            return False
        return placed.rest if placed else True

    def _execute_tree_pass(
        self,
        *,
        stopped: list[int],
        results: dict[int, dict[str, Any]],
        passes: TreePasses | None,
        store: Store,
        iteration: int,
        **body: Any,
    ) -> bool:
        """One pass of a ``flow: tree`` loop, whose record goes to *results*. False if
        ``--until``'s step ended in it before its last step; the other passes finish
        either way."""
        get_token().check()
        until = stop_after(self.runtime_config)
        try:
            if passes is not None:
                passes.begins(iteration, store)
            effects, _writes, stopping = self._execute_body(
                store=store, iteration=iteration, **body
            )
            results[iteration] = effects
            if passes is not None:
                passes.has_finished(iteration, store)
        except RunStopped:
            stopped.append(iteration)
            return False
        except Exception:
            if until is not None and until.take():
                stopped.append(iteration)
            raise
        if stopping:
            stopped.append(iteration)
        return True

    def _begin_pass(self, store: Store, record: dict[str, Any], index: int) -> None:
        """Pass *index* of a loop without a name begins. Its record says which one, and
        with what number, if the group notes who writes its nodes."""
        assert self.record_key is not None
        record["pass"] = index
        if store.noted:
            # What stands before the step that the run starts from is reused.
            with store._lock:
                record["n"] = self._pass_n or next_number(store, self.record_key)
            self._pass_n = None

    def _local_writes(
        self, iter_store: Store, baseline: frozenset[str]
    ) -> dict[str, Any]:
        """The nodes the current iteration has written so far.

        For a named loop the iteration store is fresh, so everything in it is
        local. For an unnamed one the body writes into the enclosing node, so
        *baseline* (the keys present when the loop started) is subtracted —
        otherwise the whole parent scope would be re-exported as if this pass
        had produced it. A body effect that shadows an enclosing name keeps
        its slot either way: inside the body, that name means the body's own
        effect.
        """
        return _local_writes_state(iter_store.state, baseline, self._body_names())

    def _with_prev(
        self,
        iter_ctx: dict[str, Any],
        prev_writes: dict[str, Any] | None,
        loop_store: Store,
    ) -> dict[str, Any]:
        """Layer ``prime.<loop>.prev`` onto *iter_ctx* for the pass about to run.

        Chain flow only (both ``each`` and ``while`` build *iter_ctx* this
        way; tree flow never calls this — ``cof check`` rejects a
        ``prime.<loop>.prev`` reference in a tree loop's body instead, since
        tree passes run in parallel and there is no previous one). A no-op
        for an unnamed loop (nothing to spell ``prime.<loop>`` with) or
        before the first completed pass (*prev_writes* is ``None``) — the
        key stays absent rather than an empty node, so a template renders
        empty and CEL's ``has()`` reads false, same as any other unset path.

        Merges at the ``prime`` dict level, and again one level down at this
        loop's own name, rather than replacing either — ``prime.<name>``
        there is this loop's own live node (``ctx["prime"]`` is the run
        state itself at the root, mutated in place as the loop writes), so
        replacing it wholesale would drop ``iter_<N>``/``meta`` out of a
        body's view, and replacing ``prime`` wholesale would drop an outer
        loop's own already-layered ``prime.<outer>.prev`` — each loop's
        ``prev`` is its own (#243).
        """
        if not self.defn.name or prev_writes is None:
            return iter_ctx
        prime = dict(iter_ctx.get("prime") or {})
        own_node = prime.get(self.defn.name)
        own_node = dict(own_node) if isinstance(own_node, dict) else {}
        own_node["prev"] = prev_writes
        prime[self.defn.name] = own_node
        iter_ctx = dict(iter_ctx)
        iter_ctx["prime"] = prime
        names = loop_store.scope_names
        if names == ("prime", self.defn.name):
            return iter_ctx
        # The loop is in a group: `prev` is at its full path too (#1095).
        return place_node(iter_ctx, names, {**loop_store.state, "prev": prev_writes})

    def _execute_body(
        self,
        *,
        store: Store,
        ctx: dict[str, Any],
        iteration: int,
        baseline: frozenset[str] = frozenset(),
        parallel: bool = False,
        tracker: _LoopIterTracker | None = None,
        iter_label: str | None = None,
        resume: Resume = False,
        loop_meta: dict[str, Any] | None = None,
        seen: SeenFromBranches | None = None,
    ) -> tuple[dict[str, Any], dict[str, Any], bool]:
        """Execute all effects in the loop body for one iteration.

        Returns the iteration's effect record and the nodes it wrote, the
        latter so a while-condition can be evaluated against the pass that
        just finished.

        *resume* (``cof run --resume``, #573) continues the pass the saved
        run stopped in, by the same positional rule as a chain
        ``dynamic``: body effects whose saved node finished without error
        are reused until the first one that didn't, which runs — itself
        resumed, when it is a container or a ``use`` — along with
        everything after it.
        """
        # A cancelled run (#356) must not start a new iteration — chain flow
        # calls this once per pass from the main thread (where a real
        # signal already raises directly), but tree flow's own
        # ``cancel_futures`` only stops a pass still in the pool's work
        # queue; this closes the race where a worker already dequeued one
        # the instant cancellation was requested.
        get_token().check()
        from .conditional import ConditionalDefinition, ConditionalRuntime
        from .dynamic import DynamicDefinition, DynamicRuntime, _effect_type_label
        from .prompt import PromptDefinition, PromptRuntime
        from .reflector import ReflectorDefinition, ReflectorRuntime
        from .report import ReportDefinition, ReportRuntime
        from .stand_in import StandInDefinition, run_stand_in
        from .tool import ToolDefinition, ToolRuntime
        from .use import UseDefinition, UseRuntime
        from .yield_effect import YieldDefinition, YieldRuntime

        live_ctx = ctx
        if seen is not None:
            ctx = seen.now(live_ctx)

        # This pass's own label (#861), rendered against *ctx* -- the same
        # bindings (``as:``/``iter.index``) its body's own templates see --
        # before anything in it runs, so the `pass` line always precedes
        # that pass's first effect `start` line. Only a labelled loop's
        # `meta.pass_labels` exists at all; a loop with no `label:` leaves
        # this call a no-op and touches neither the node nor --events.
        if self.defn.label:
            pass_label, pass_label_warning = render_effect_label(self.defn.label, ctx)
            if pass_label_warning:
                logger.warning(
                    "Loop %r pass %d: %s", self.defn.name, iteration, pass_label_warning
                )
            if loop_meta is not None:
                store.set_pass_label(loop_meta, iteration, pass_label)
                if seen is not None:
                    ctx = seen.now(live_ctx)  # The steps can read the label.
            if pass_label:
                store.fire_pass_started(iteration, pass_label)

        # Create iteration-specific store if named
        if self.defn.name:
            iter_key = f"iter_{iteration}"
            iter_store = store.child(iter_key)
            # In a pass, paths begin with what is in the body.
            iter_store.scope_names = ("prime",)
            # The pass's node has no `meta`: the loop's own keeps its records.
            iter_store._record_node = store.record_node
            iter_store.noted = self._noted
        else:
            iter_store = store

        from .dynamic import (
            _EFFECT_STYLE,
            _child_display_name,
            _elapsed_str,
            _skip_disabled_effect,
            saved_effect_node,
        )

        body_indent = "  " * (self.depth + 1)
        executed: list[dict[str, Any]] = []
        region = RegionResume(resume, self.runtime_config)
        # A pass of a loop without a name leaves nothing that a resume reuses.
        stop = RegionStop(
            self.runtime_config,
            region,
            partial(
                forget_effects,
                self.defn.body,
                store=iter_store,
                prefix=f"iter_{iteration}.",
            )
            if self.defn.name
            else lambda _index: None,
        )
        if region.asks_nodes:
            forget_what_runs_again(
                self.defn.body,
                store=iter_store,
                prefix=f"iter_{iteration}.",
                runtime_config=self.runtime_config,
            )
        # Overlays are always rebuilt from the context the iteration started
        # with, never from the previous overlay — layering copies on copies
        # would freeze whatever the enclosing scope looked like one step ago.
        if not self.defn.name:
            # What the pass before left, for the first step of this one.
            ctx = _step_ctx(
                ctx, store=iter_store, local=self._local_writes(iter_store, baseline)
            )
        base_ctx = ctx
        if self.defn.name:
            body_keys: list[str | None] = [
                f"iter_{iteration}.{i}" for i in range(len(self.defn.body))
            ]
            if self.resume and not resume:
                with store._lock:
                    forget_unnamed_records(
                        store.record_node, under=f"iter_{iteration}"
                    )
        else:
            # The passes of an unnamed tree loop end in any order and share
            # one node, so nothing in them keeps a record.
            parent_key = None if parallel else self.record_key
            body_keys = [
                nested_record_key(parent_key, "body", i)
                for i in range(len(self.defn.body))
            ]
        for body_idx, effect in enumerate(self.defn.body):
            # A cancelled run (#356) must not start the next
            # body effect either — the check at this method's own entry
            # only guards the first one. A body effect whose own
            # ``on_error: continue``/``skip`` swallows a killed branch's
            # failure (ToolRuntime.execute et al. return normally instead
            # of raising) would otherwise let this loop start the next
            # effect's subprocess with nothing left to kill it.
            get_token().check(done=stop.stopping)
            question_only = stop.only_asks(effect)
            effect_record = {
                "type": type(effect).__name__,
                "name": getattr(effect, "name", None),
            }
            type_label = _effect_type_label(effect)
            icon, color = _EFFECT_STYLE.get(type_label, ("·", "white"))
            name = getattr(effect, "name", None) or "?"
            is_prompt = isinstance(effect, PromptDefinition)
            is_tool = isinstance(effect, ToolDefinition)
            is_use = isinstance(effect, UseDefinition)
            is_yield = isinstance(effect, YieldDefinition)
            is_report = isinstance(effect, ReportDefinition)

            effect_key = body_keys[body_idx]
            if not is_enabled(effect) and not region.reuses(body_idx, None):
                note_writer(iter_store, getattr(effect, "name", None), effect_key)
                _skip_disabled_effect(
                    effect,
                    store=iter_store,
                    indent=body_indent,
                    icon=icon,
                    color=color,
                    verbose=self.verbose,
                )
                effect_record["disabled"] = True
                executed.append(effect_record)
                # Expose the skip node to later body effects on the same terms
                # as a produced one (see the sibling merge below).
                ctx = _step_ctx(
                    base_ctx,
                    store=iter_store,
                    local=self._local_writes(iter_store, baseline),
                )
                continue

            existing_node = saved_effect_node(
                effect, store=iter_store, record_key=effect_key
            )
            use_inputs_changed = False
            if (
                is_use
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

            region.raise_if_failed(effect, existing_node, by_name=True)
            if region.reuses(body_idx, existing_node) and not use_inputs_changed:
                if self.verbose and not is_prompt and not is_tool and not is_use and not is_yield and not is_report:
                    _console.print(
                        f"{body_indent}[ok]↻[/ok] [{color}]{icon}[/{color}]"
                        f" {name} [dim](resumed)[/dim]"
                    )
                if is_disabled_node(existing_node):
                    effect_record["disabled"] = True
                executed.append(effect_record)
                ctx = _step_ctx(
                    base_ctx,
                    store=iter_store,
                    local=self._local_writes(iter_store, baseline),
                )
                stop.after(was_set=body_idx == region.set_at)
                continue
            # The first body effect that isn't reused continues inside
            # itself when it can; every effect after it runs whole. An
            # unnamed report is never "reused" (it always runs again
            # when reached, per #605; a completed named report is
            # skipped above instead) and must not count as that first
            # effect either — it fires no effect_start/effect_complete,
            # so it carries no record of whether it "ran" on resume at
            # all, and treating it as the pivot would re-run every
            # already-completed sibling after it.
            effect_resume = begin_step(
                iter_store,
                effect,
                effect_key,
                region.goes_into(body_idx, existing_node),
                runtime_config=self.runtime_config,
            )
            if not is_report:
                if region.asks_nodes:
                    forget_ends(
                        self.defn.body,
                        body_idx + 1,
                        store=iter_store,
                        prefix=f"iter_{iteration}.",
                        since=first_started_at(self.runtime_config),
                    )
                region.ran()

            if self.verbose and not is_prompt and not is_tool and not is_use and not is_yield and not is_report:
                _console.print(
                    f"{body_indent}[info]→[/info] [{color}]{icon}[/{color}]"
                    f" {name}"
                )

            t0 = time.monotonic()
            try:
                if is_prompt:
                    if tracker is not None:
                        def _cb_start(_i=iteration):
                            return (tracker.on_start(_i))
                        def _cb_done(line, _i=iteration):
                            return (tracker.on_done(_i, line))
                        def _cb_error(line, _i=iteration):
                            return (tracker.on_error(_i, line))
                        def _cb_running(t, e, _i=iteration):
                            return (tracker.on_running(_i, t, e))
                    elif parallel:
                        def _cb_start(_n=name, _ico=icon, _col=color, _ind=body_indent):
                            return (_console.print(
                                                        f"{_ind}[info]→[/info] [{_col}]{_ico}[/{_col}] {_n}"
                                                    ))
                        _cb_done = _console.print
                        _cb_error = _console.print
                        _cb_running = None
                    else:
                        _cb_start = None
                        _cb_done = None
                        _cb_error = None
                        _cb_running = None

                    PromptRuntime(
                        effect,
                        adapter=self.adapter,
                        model=self.model,
                        model_locked=self.model_locked,
                        runtime_config=self.runtime_config,
                        dry_run=self.dry_run,
                        timeout_seconds=self.timeout_seconds,
                        verbose=self.verbose,
                        depth=self.depth + 1,
                        cb_start=_cb_start,
                        cb_done=_cb_done,
                        cb_error=_cb_error,
                        cb_running=_cb_running,
                        display_name=_child_display_name(
                            name, label_prefix=self._label_prefix, iter_label=iter_label
                        ),
                        ancestors=self._child_ancestors if tracker is None else None,
                    ).execute(store=iter_store, ctx=ctx)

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
                        depth=self.depth + 2,
                        ancestors=self._child_ancestors,
                        label_prefix=self._label_prefix,
                        resume=effect_resume,
                    ).execute(store=iter_store, ctx_override=ctx, in_body=True)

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
                        depth=self.depth + 1,
                        ancestors=self._child_ancestors,
                        resume=effect_resume,
                        record_key=effect_key,
                        question_only=question_only,
                    ).execute(store=iter_store, ctx=ctx, in_body=True)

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
                        depth=self.depth + 1,
                        ancestors=self._child_ancestors,
                        label_prefix=self._label_prefix,
                        resume=effect_resume,
                        record_key=effect_key,
                    ).execute(store=iter_store, ctx=ctx, in_body=True)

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
                        resume=effect_resume,
                    ).execute(store=iter_store, ctx=ctx)

                elif is_tool:
                    ToolRuntime(
                        effect,
                        adapter=self.adapter,
                        model=self.model,
                        model_locked=self.model_locked,
                        runtime_config=self.runtime_config,
                        dry_run=self.dry_run,
                        timeout_seconds=self.timeout_seconds,
                        verbose=self.verbose,
                        depth=self.depth + 1,
                        display_name=_child_display_name(
                            name, label_prefix=self._label_prefix, iter_label=iter_label
                        ),
                        ancestors=self._child_ancestors if tracker is None else None,
                    ).execute(store=iter_store, ctx=ctx)

                elif isinstance(effect, UseDefinition):
                    use_display_name = _child_display_name(
                        name, label_prefix=self._label_prefix, iter_label=iter_label
                    )
                    if tracker is not None:
                        def _cb_start(_i=iteration):
                            return (tracker.on_start(_i))
                        def _cb_done(line, _i=iteration):
                            return (tracker.on_done(_i, line))
                        def _cb_error(line, _i=iteration):
                            return (tracker.on_error(_i, line))
                    elif parallel:
                        def _cb_start(_n=use_display_name or name, _ind=body_indent):
                            return (_console.print(
                                                        f"{_ind}[info]→[/info] [green]⊕[/green] {_n}"
                                                    ))
                        _cb_done = _console.print
                        _cb_error = _console.print
                    else:
                        _cb_start = None
                        _cb_done = None
                        _cb_error = None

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
                        depth=self.depth + 1,
                        cb_start=_cb_start,
                        cb_done=_cb_done,
                        cb_error=_cb_error,
                        display_name=use_display_name,
                        ancestors=self._child_ancestors if tracker is None else None,
                        resume=effect_resume,
                    ).execute(store=iter_store, ctx=ctx)

                elif isinstance(effect, YieldDefinition):
                    YieldRuntime(
                        effect,
                        runtime_config=self.runtime_config,
                        dry_run=self.dry_run,
                        verbose=self.verbose,
                        depth=self.depth + 1,
                        display_name=_child_display_name(
                            name, label_prefix=self._label_prefix, iter_label=iter_label
                        ),
                        ancestors=self._child_ancestors if tracker is None else None,
                    ).execute(store=iter_store, ctx=ctx)

                elif isinstance(effect, StandInDefinition):
                    run_stand_in(effect, store=iter_store)

                elif isinstance(effect, ReportDefinition):
                    ReportRuntime(
                        effect,
                        runtime_config=self.runtime_config,
                        dry_run=self.dry_run,
                    ).execute(store=iter_store, ctx=ctx)

                else:
                    raise TypeError(f"Unsupported effect type: {type(effect)}")

                if self.verbose and not is_prompt and not is_tool and not is_use and not is_yield and not is_report:
                    elapsed = time.monotonic() - t0
                    _console.print(
                        f"{body_indent}[ok]✓[/ok] [{color}]{icon}[/{color}]"
                        f" {name} [dim]{_elapsed_str(elapsed)}[/dim]"
                    )

            except RunStopped:
                stop.ended_inside()
                raise
            except Exception as _body_exc:
                stop.failed()
                if self.verbose and not is_prompt and not is_tool and not is_use and not is_yield and not is_report:
                    elapsed = time.monotonic() - t0
                    _console.print(
                        f"{body_indent}[err]✗[/err] [{color}]{icon}[/{color}]"
                        f" {name} [dim]{_elapsed_str(elapsed)}[/dim]"
                    )
                # Name the failing body effect, the same way
                # DynamicRuntime._effect_path does for its own children —
                # without this, an outer, unnamed-loop-unaware wrapper has
                # nothing but the loop's own (possibly absent) name to go on
                # and falls back to a bare Python class name, not a state
                # path (#269 item 12 follow-up).
                effect_name = getattr(effect, "name", None)
                if isinstance(effect_name, str) and effect_name:
                    wrapped = RuntimeError(f"{effect_name}: {_body_exc}")
                    copy_signal_outranked_tag(_body_exc, wrapped)
                    raise wrapped from _body_exc
                raise
            finally:
                # As in a group, the end of every step is handed over: a run
                # that dies later goes on after it, and --live-state shows it.
                # With `flow: tree` it is in a store of its own until the
                # loop merges them. Before the record of this loop says that
                # the pass is done, too, as another branch can hand that over.
                if iter_store.on_write:
                    iter_store.on_write(iter_store.root_state)

            executed.append(effect_record)

            # Make prior body effects' outputs available to subsequent body
            # effects under the canonical within-iteration names — both
            # {{prime.<step>.value}} and the bare {{<step>.value}}.  Named and
            # unnamed loops go through the same overlay, so adding or removing
            # a loop's `name:` no longer silently changes which spelling
            # resolves.
            ctx = _step_ctx(
                base_ctx,
                store=iter_store,
                local=self._local_writes(iter_store, baseline),
            )
            stop.after()

        return (
            {
                "executed_effects": executed,
                "count": len(executed),
            },
            self._local_writes(iter_store, baseline),
            stop.stopping,
        )


class _LoopIterTracker:
    """
    Tracks running state for parallel loop iterations.
    Rendered as a multi-line animated block inside a single rich.live.Live context.
    After Live exits (transient), done_lines are printed as static output.
    """

    _SPINNER = "⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏"

    def __init__(
        self,
        total: int,
        name: str,
        indent: str,
        icon: str,
        color: str,
        ancestors: list | None = None,
        loop_name: str | None = None,
    ) -> None:
        self._lock = threading.Lock()
        self._total = total
        self._name = name
        self._states: list[str] = ["pending"] * total
        self._targets: list[str] = [""] * total
        self._estimated: list[int] = [0] * total
        self._item_starts: list[float | None] = [None] * total
        self._start = time.monotonic()
        self._indent = indent
        self._icon = icon
        self._color = color
        self._ancestors = ancestors or []
        #: The loop's own name, for the `name k/N, ~ETA left` header row
        #: (issue #331) — None for an unnamed loop, which has no
        #: `meta.progress` to show (same gating as the chain/while status
        #: line).
        self._loop_name = loop_name
        self._progress: dict[str, Any] | None = None

    def set_progress(self, progress: dict[str, Any]) -> None:
        with self._lock:
            self._progress = progress

    def on_start(self, idx: int) -> None:
        with self._lock:
            if idx < self._total:
                self._states[idx] = "running"
                self._item_starts[idx] = time.monotonic()

    def on_running(self, idx: int, target: str, estimated_out: int) -> None:
        with self._lock:
            if idx < self._total:
                self._targets[idx] = target
                self._estimated[idx] = estimated_out

    def on_done(self, idx: int, line: str) -> None:
        with self._lock:
            if idx < self._total:
                self._states[idx] = "done"
        _console.print(line)

    def on_error(self, idx: int, line: str) -> None:
        with self._lock:
            if idx < self._total:
                self._states[idx] = "error"
        _console.print(line)

    def __rich__(self) -> str:
        from .dynamic import _elapsed_str, _render_ancestors

        now = time.monotonic()
        spinner_char = self._SPINNER[int(now * 8) % len(self._SPINNER)]
        with self._lock:
            states = list(self._states)
            targets = list(self._targets)
            estimated = list(self._estimated)
            item_starts = list(self._item_starts)
            progress = self._progress
        ic = self._icon
        co = self._color

        # Render ancestor context lines above the iteration items
        lines = _render_ancestors(self._ancestors, self._SPINNER)

        # The loop's own `k/N, ~ETA left` header (issue #331) — a tree
        # loop's progress is otherwise invisible: the ancestor line above
        # shows only that the loop is running, not how far through it is.
        if self._loop_name and progress is not None:
            lines.append(
                f"{self._indent}[dim]"
                f"{_format_loop_progress_line(self._loop_name, progress['done'], progress['total'], progress['eta_s'])}"
                "[/dim]"
            )

        for idx, state in enumerate(states):
            label = self._name if self._total == 1 else f"{self._name} [{idx}]"
            if state == "running":
                t = targets[idx]
                e = estimated[idx]
                parts: list[str] = []
                if t:
                    parts.append(escape(t))
                if item_starts[idx] is not None:
                    parts.append(_elapsed_str(now - item_starts[idx]))
                if e:
                    parts.append(f"~{e}tok ↑")
                dim_suffix = f" [dim]{' | '.join(parts)}[/dim]" if parts else ""
                lines.append(
                    f"{self._indent}[info]{spinner_char}[/info] [{co}]{ic}[/{co}] {label}{dim_suffix}"
                )
            elif state == "pending":
                lines.append(f"{self._indent}[dim]· {ic} {label}[/dim]")
            # done/error: already printed above via on_done/on_error; omit from live display
        return "\n".join(lines)
