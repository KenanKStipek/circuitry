from __future__ import annotations

import copy
import logging
import time
from collections.abc import Mapping, Sequence
from dataclasses import dataclass
from datetime import datetime, timezone
from functools import partial
from typing import TYPE_CHECKING, Any, Literal, Union

from ..adapters import Adapter
from ..adapters.base import call_generate
from ..capability_gate import without_the_users_addresses
from ..default_models import model_argument
from ..output import console as _console
from .answers import parse_boolean_answer
from .cancellation import copy_signal_outranked_tag, get_token
from .decision import (
    Decision,
    DecisionDef,
    ask_decision,
    decision_meta,
    forget_question,
    probability_inputs,
)
from .disabled import is_disabled_node, is_enabled
from .effect_identity import call_path, model_call, step_label
from .label import render_effect_label
from .resume import (
    Cursor,
    RegionResume,
    Resume,
    begin_step,
    effect_completed_ok,
    first_started_at,
    forget_effects,
    forget_ends,
    forget_names,
    forget_unnamed_records,
    forget_what_runs_again,
    has_writes,
    nested_record_key,
    note_cut_off,
    note_writer,
    saved_unnamed_record,
    start_unnamed_record,
    start_writes,
)
from .scope import enter_container, local_writes, step_ctx, with_other_nodes
from .stop_after import RegionStop, RunStopped
from .store import Store
from .templates import render_template

logger = logging.getLogger(__name__)

if TYPE_CHECKING:
    from .dynamic import DynamicDefinition
    from .loop import LoopDefinition
    from .prompt import PromptDefinition
    from .reflector import ReflectorDefinition


def _now_iso() -> str:
    return datetime.now(timezone.utc).isoformat()


EffectDef = Union[
    "DynamicDefinition",
    "PromptDefinition",
    "ConditionalDefinition",
    "LoopDefinition",
    "ReflectorDefinition",
]


@dataclass(frozen=True)
class ConditionDef:
    """Defines how a condition is evaluated."""

    mode: Literal["model", "cel", "decision"] = "model"
    template: str | None = None  # for mode: model
    expr: str | None = None  # for mode: cel
    decision: DecisionDef | None = None  # for mode: decision
    #: mode: cel — raise instead of reading an unset ``state.`` path as
    #: false. For conditions where a missing field must not silently pick
    #: a branch (an order-exit rule, a safety gate).
    strict: bool = False


@dataclass(frozen=True)
class ConditionalDefinition:
    """
    A Conditional evaluates an 'if' condition and executes exactly one branch.

    Per the spec:
    - type: conditional | if
    - if: ConditionDef (mode + template/expr)
    - then: list of effects
    - else: optional list of effects
    - name: optional (named decision vs transparent control)
    """

    name: str | None
    condition: ConditionDef
    then_effects: Sequence[EffectDef]
    else_effects: Sequence[EffectDef] = ()

    # Evaluation behavior
    threshold: float = 0.5  # deprecated: recorded, never consulted
    on_error: Literal["fail", "continue", "skip"] = "fail"

    # False = skip execution (condition + both branches) and write a disabled
    # node. The condition itself is never separately disableable — see
    # ``cli.profiles`` validation.
    enabled: bool = True

    # Free-form metadata, recorded on this conditional's own meta (named
    # only — an unnamed conditional has no node to carry it). Observability
    # tagging, not behavior — see DynamicDefinition.labels.
    labels: Mapping[str, Any] | None = None

    # An optional Mustache template (#861), rendered against the same
    # context the condition itself evaluates against, right before this
    # decision's own start fires. An unnamed conditional has no start
    # event either, so it renders nothing. See core.label.render_effect_label.
    label: str | None = None


class ConditionalRuntime:
    """
    Executes a ConditionalDefinition:
      1) Evaluate the condition (model or CEL)
      2) Select exactly one branch (then or else)
      3) Execute the selected branch's effects
      4) Record outcomes according to recording mode
    """

    def __init__(
        self,
        definition: ConditionalDefinition,
        *,
        adapter: Adapter,
        model: str,
        model_locked: bool = False,
        runtime_config: dict[str, Any] | None = None,
        dry_run: bool = False,
        timeout_seconds: int | None = None,
        verbose: bool = False,
        # See DynamicRuntime: gates the loop-progress line, forwarded the
        # same way ``verbose`` is to every child runtime a branch builds.
        progress_display: bool = False,
        depth: int = 0,
        ancestors: list | None = None,
        resume: Resume = False,
        # Where an unnamed conditional keeps its record in the enclosing
        # node (``core.resume.start_unnamed_record``); None keeps none.
        record_key: str | None = None,
        # `cof run --until`: the step before this `if` was the last one. The
        # question is asked and recorded, and the run stops there.
        question_only: bool = False,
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
        # ``cof run --resume`` (#573): a named conditional whose saved node
        # records the branch it took (``meta.branch``) continues inside that
        # branch when its condition, evaluated again, selects it again.
        self.resume = resume
        self.record_key = None if definition.name else record_key
        self.question_only = question_only
        # Raw reply from the last `mode: model` evaluation, success or
        # failure — set inside _evaluate_model and read back in execute()
        # to record meta["answer"] alongside the parsed result. Token counts
        # ride the same path: this call bypasses PromptRuntime entirely, so
        # nowhere else ever sees what it spent.
        self._model_answer: str | None = None
        self._model_tokens_sent: int | None = None
        self._model_tokens_received: int | None = None
        self._model_tokens_cached_in: int | None = None
        self._model_tokens_cache_write: int | None = None
        # The last `mode: decision` answer, None when it had none.
        self._decision: Decision | None = None

    def execute(
        self, *, store: Store, ctx: dict[str, Any], in_body: bool = False
    ) -> None:
        # Named decision: create a node for this conditional
        # Transparent control: effects merge directly into parent
        is_named = bool(self.defn.name)

        if is_named:
            assert self.defn.name is not None
            node = store.ensure_dict(self.defn.name)
            node.setdefault("value", None)
            meta = node.get("meta")
            if not isinstance(meta, dict):
                meta = {}
                node["meta"] = meta
            saved_branch = meta.get("branch") if self.resume else None
            if not self.resume and "branch" in meta:
                # Its steps run anew. If the question fails now, a later resume
                # must not take this branch, and what is in it, for this run's.
                meta["branch"] = None
            # `cof run --from` a step in here goes on after the decision. A condition
            # of another kind than the recorded one has no answer of its own then.
            forget_question(
                meta,
                keeps_answer=isinstance(self.resume, Cursor)
                and meta.get("mode") == self.defn.condition.mode,
            )
            meta["created_at"] = _now_iso()
            # Clear a previous call's own completed_at/error before this one
            # runs — this node is reused across a --state/persistence
            # carryover or a `cof run --resume`, and a stale meta.error left
            # over from an earlier attempt would make a later resume treat
            # this conditional as still unfinished even after it just
            # completed cleanly (#270). `_decide_and_run` below sets both
            # again, fresh, if *this* call's own condition eval fails.
            meta["completed_at"] = None
            meta["error"] = None
            meta.pop("branch_failed", None)
            meta["mode"] = self.defn.condition.mode
            decision = self.defn.condition.decision
            meta["threshold"] = decision.threshold if decision else self.defn.threshold
            meta["labels"] = dict(self.defn.labels) if self.defn.labels else None
            label, label_warning = render_effect_label(self.defn.label, ctx)
            if label_warning:
                logger.warning("Conditional %r: %s", self.defn.name, label_warning)
            if label:
                meta["label"] = label
            else:
                meta.pop("label", None)
            ctx = enter_container(
                ctx, store=store, name=self.defn.name, node=node, in_body=in_body
            )
            child_store = store.child(self.defn.name)
            # Before the condition is evaluated, so the decision's own start
            # brackets every start/complete pair its branch produces.
            store.fire_effect_start(self.defn.name, node)
            try:
                self._decide_and_run(
                    child_store=child_store,
                    node=node,
                    meta=meta,
                    ctx=ctx,
                    saved_branch=saved_branch,
                )
            finally:
                # Balances the start on every exit: a taken branch, an
                # on_error: skip, and a failed condition or branch alike.
                store.fire_effect_complete(self.defn.name, node)
        elif self.record_key is None:
            self._decide_and_run(child_store=store, node=None, meta=None, ctx=ctx)
        else:
            from .dynamic import region_effect_names

            steps = region_effect_names([self.defn])
            saved = saved_unnamed_record(
                store.record_node, self.record_key, kind="if", steps=steps
            )
            outcome: dict[str, Any] = {"branch": None}
            if self.resume is True and saved and saved.get("branch") is not None:
                # Until the condition is answered, or a run that is killed meanwhile would
                # have the next one begin the branch again.
                outcome = {k: saved[k] for k in ("branch", "next") if k in saved}
            with store._lock:
                record = start_unnamed_record(
                    store.record_node,
                    self.record_key,
                    kind="if",
                    steps=steps,
                    outcome=outcome,
                )
            try:
                self._decide_and_run(
                    child_store=store,
                    node=None,
                    meta=None,
                    ctx=ctx,
                    saved_branch=saved.get("branch") if self.resume and saved else None,
                    saved_next=saved.get("next") if saved else None,
                    record=record,
                )
            except RunStopped:
                raise
            except BaseException as e:
                from .dynamic import _error_text

                self._note_branch_failure(record, e)
                note_cut_off(record, e)
                record["error"] = _error_text(e)
                record["completed_at"] = _now_iso()
                raise
            else:
                record["completed_at"] = _now_iso()

    def _without_its_own(self, ctx: dict[str, Any], store: Store, around: str) -> dict[str, Any]:
        """*ctx* without what an earlier try had left in the branches: the question is asked
        again, and finds what it found then. The nodes stay where they are, since the branch may
        go on with them, or the run may be killed before there is an answer."""
        from .dynamic import region_effect_names

        since, record_node = first_started_at(self.runtime_config), store.record_node
        with store._lock:
            left = {
                name: store.state[name]
                for name in sorted(region_effect_names([*self.defn.then_effects, *self.defn.else_effects]))
                if name in store.state
            }
            if not left or (since is None and not has_writes(record_node)):
                return ctx
            notes = {"writes": dict(record_node["meta"]["writes"])} if has_writes(record_node) else {}
            before = Store(
                state=copy.deepcopy(left),
                _record_node={"meta": notes},
                _path_prefix=store.own_path,
            )
        self._forget_branches(before, around, since)
        others = {name: ((node,), before.state.get(name)) for name, node in left.items()}
        return self._with_others(ctx, store, others)

    @staticmethod
    def _with_others(
        ctx: dict[str, Any], store: Store, others: dict[str, tuple[tuple[Any, ...], Any]]
    ) -> dict[str, Any]:
        return with_other_nodes(ctx, {"prime", *call_path(store, None).split(".")}, others)

    def _forget_branches(self, store: Store, around: str, since: str | None) -> None:
        """What an earlier try had left in the branches goes."""
        from .dynamic import region_effect_names

        for part, effects in (("then", self.defn.then_effects), ("else", self.defn.else_effects)):
            place = f"{around}{part}"
            forget_names(region_effect_names(effects), place, store=store, since=since)
            forget_unnamed_records(store.record_node, under=place)

    def _decide_and_run(
        self,
        *,
        child_store: Store,
        node: dict[str, Any] | None,
        meta: dict[str, Any] | None,
        ctx: dict[str, Any],
        saved_branch: Any = None,
        saved_next: Any = None,
        record: dict[str, Any] | None = None,
    ) -> None:
        """Evaluate the condition and run the branch it selects.

        When it selects *saved_branch* (the branch a resumed run's saved
        node took, #573), the branch continues by the same positional rule
        as a chain ``dynamic``: effects whose saved node finished without
        error are reused until the first one that didn't, which runs —
        itself resumed, when it is a container or a ``use`` — along with
        everything after it. The other branch runs from its start.

        *saved_next* is what the record of an unnamed ``if`` says after
        ``--until``: the first effect of the branch that the run didn't get to.
        Its steps have no namespace of their own, so a node with the name of a
        later one can be that of another step.
        """
        from .dynamic import DynamicDefinition, DynamicRuntime
        from .loop import LoopDefinition, LoopRuntime
        from .prompt import PromptDefinition, PromptRuntime
        from .reflector import ReflectorDefinition, ReflectorRuntime
        from .report import ReportDefinition, ReportRuntime
        from .stand_in import StandInDefinition, run_stand_in
        from .tool import ToolDefinition, ToolRuntime
        from .use import UseDefinition, UseRuntime
        from .yield_effect import YieldDefinition, YieldRuntime

        # Keys child_store already carried before this branch runs — for a
        # transparent (unnamed) conditional that is the enclosing scope's own
        # state (a loop iteration's prior siblings, an outer container's), so
        # the branch's own writes can be told apart from what it inherited.
        branch_baseline = frozenset(child_store.state)

        def took(branch: str | None) -> None:
            """The condition is answered: what the record kept of an earlier run goes."""
            assert record is not None
            with child_store._lock:
                record.pop("next", None)
                record["branch"] = branch

        # Evaluate condition. A CEL expression that cannot be evaluated
        # raises (see ``cel_eval``); the failure is recorded on the effect
        # and, under the default ``on_error: fail``, propagates so the run
        # ends ``ok=False`` — the same shape a failing tool effect has.
        # Falling to the else branch is only ever an explicit opt-in via
        # ``on_error: continue``.
        # `cof run --from` a step in here: the decision is taken as it was
        # recorded, and nothing is asked.
        placed = self.resume if isinstance(self.resume, Cursor) else None
        # Where the effects of the branches are in the ``meta`` that tells about them.
        around = "" if node is not None else f"{self.record_key}."
        branches_ctx = ctx
        if self.resume is True:
            ctx = self._without_its_own(ctx, child_store, around)
        try:
            result = (
                placed.level["branch"] == "then"
                if placed
                else self._evaluate_condition(store=child_store, ctx=ctx)
            )
        except Exception as e:
            if meta:
                meta["error"] = str(e)
                meta["completed_at"] = _now_iso()
                self._record_answer(meta)
            if record is not None:
                took(None)
                record["error"] = str(e)
            if self.defn.on_error == "fail":
                child_store.fire_decision(
                    None,
                    kind="if",
                    mode=self.defn.condition.mode,
                    outcome={"branch": None},
                    inputs=(
                        self._decision_inputs(ctx=ctx)
                        if child_store.decision is not None
                        else {}
                    ),
                    error=str(e),
                )
                raise
            if self.defn.on_error == "skip":
                child_store.fire_decision(
                    None,
                    kind="if",
                    mode=self.defn.condition.mode,
                    outcome={"branch": None},
                    inputs=(
                        self._decision_inputs(ctx=ctx)
                        if child_store.decision is not None
                        else {}
                    ),
                    error=str(e),
                )
                if node:
                    node["value"] = {"result": None, "branch": None, "effects": {}}
                return
            # continue - default to else branch
            logger.warning(
                "Conditional %r: condition failed (%s); on_error=continue, "
                "taking the else branch",
                self.defn.name or "<unnamed>",
                e,
            )
            if meta:
                meta["completed_at"] = None  # The branch is yet to come.
            result = False
            condition_error: str | None = str(e)
        else:
            condition_error = None

        branch = "then" if result else "else"
        effects_to_run = self.defn.then_effects if result else self.defn.else_effects
        from .dynamic import region_effect_names

        branch_names = region_effect_names(effects_to_run)

        since = first_started_at(self.runtime_config)

        def begins_anew(first: int) -> None:
            """Nothing that is saved of the branch counts from the effect at *first* on."""
            forget_ends(effects_to_run, first, store=child_store, prefix=prefix, since=since)

        prefix = f"{around}{branch}."
        if self.resume is True and saved_branch != branch:
            # An earlier try took the other one, or none: what it left there goes, too.
            names = region_effect_names([*self.defn.then_effects, *self.defn.else_effects])
            # With a copy of each, since what goes is also taken out of the nodes themselves.
            left = {
                name: (child_store.state[name], copy.deepcopy(child_store.state[name]))
                for name in names
                if name in child_store.state
            }
            self._forget_branches(child_store, around, since)
            now = {name: (there, child_store.state.get(name)) for name, there in left.items()}
            branches_ctx = self._with_others(branches_ctx, child_store, now)
        if meta:
            if "condition_result" not in meta:
                # An earlier run's is there already. It comes after the new answer.
                meta.pop("branch", None)
            meta["condition_result"] = result
            meta["branch"] = branch
            if not placed:
                self._record_answer(meta)

        # Written right after the evaluation above and before the chosen
        # branch's effects run -- the exception branches above (fail,
        # skip) already wrote their own, since neither reaches this line.
        if not placed:
            child_store.fire_decision(
                None,
                kind="if",
                mode=self.defn.condition.mode,
                outcome={"branch": branch},
                inputs=(
                    self._decision_inputs(ctx=ctx)
                    if child_store.decision is not None
                    else {}
                ),
                error=condition_error,
            )
        # After the event: its values are the state that the condition read.
        if record is not None:
            took(branch)
        ctx = branches_ctx

        if self.question_only:
            goes_on = saved_branch == branch
            if record is not None and (not goes_on or saved_next is not None):
                record["next"] = saved_next if goes_on else 0
            if node is not None:
                node["value"] = None
                if not goes_on:
                    forget_effects(
                        [*self.defn.then_effects, *self.defn.else_effects],
                        0,
                        store=child_store,
                    )
                    forget_unnamed_records(node)
                    if has_writes(node):
                        node["meta"]["writes"] = {}
            raise RunStopped

        branch_indent = "  " * (self.depth + 1)
        if self.verbose:
            _console.print(f"{branch_indent}[info]branch: {branch}[/info]")

        # Execute selected branch effects
        executed_effects: list[dict[str, Any]] = []
        # Overlays are always rebuilt from the ctx the branch started with,
        # never from the previous overlay — see loop.py's _execute_body for
        # why layering copies on copies is the wrong move.
        base_ctx = ctx
        region = RegionResume(
            placed.rest
            if placed
            else saved_branch is not None and saved_branch == branch,
            self.runtime_config,
        )

        def stops_before(index: int) -> None:
            if record is not None:
                record["next"] = index

        stop = RegionStop(
            self.runtime_config,
            region,
            stops_before
            if node is None
            else partial(
                forget_effects, effects_to_run, store=child_store, prefix=f"{branch}."
            ),
        )
        if node is not None:
            goes_on = placed is not None or region.asks_nodes
            if not goes_on:
                forget_unnamed_records(node)
            child_store.noted = start_writes(
                node, effects_to_run, prefix=f"{branch}.", goes_on=goes_on
            )

        if region.asks_nodes:
            forget_what_runs_again(
                effects_to_run,
                store=child_store,
                prefix=prefix,
                runtime_config=self.runtime_config,
                first=saved_next,
            )

        try:
            from .dynamic import (
                _EFFECT_STYLE,
                _effect_type_label,
                _elapsed_str,
                _skip_disabled_effect,
                saved_effect_node,
            )

            for idx, effect in enumerate(effects_to_run):
                # As in a chain: a cancelled run starts no further effect.
                get_token().check(done=stop.stopping)
                if idx == saved_next:
                    if region.asks_nodes:
                        begins_anew(idx)
                    region.ran()
                question_only = stop.only_asks(effect)
                effect_record = self._effect_record(effect=effect, index=idx)
                type_label = _effect_type_label(effect)
                icon, color = _EFFECT_STYLE.get(type_label, ("·", "white"))
                name = getattr(effect, "name", None) or "?"
                is_prompt = isinstance(effect, PromptDefinition)
                is_report = isinstance(effect, ReportDefinition)
                is_use = isinstance(effect, UseDefinition)

                effect_key = (
                    f"{branch}.{idx}"
                    if node is not None
                    else nested_record_key(self.record_key, branch, idx)
                )
                if not is_enabled(effect) and not region.reuses(idx, None):
                    note_writer(child_store, getattr(effect, "name", None), effect_key)
                    _skip_disabled_effect(
                        effect,
                        store=child_store,
                        indent=branch_indent,
                        icon=icon,
                        color=color,
                        verbose=self.verbose,
                    )
                    effect_record["disabled"] = True
                    executed_effects.append(effect_record)
                    # Expose the skip node to later branch steps on the same
                    # terms as a produced one (see the sibling merge below).
                    ctx = step_ctx(
                        base_ctx,
                        store=child_store,
                        local=local_writes(
                            child_store.state, branch_baseline, branch_names
                        ),
                    )
                    continue

                existing_node = saved_effect_node(
                    effect, store=child_store, record_key=effect_key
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
                if region.reuses(idx, existing_node) and not use_inputs_changed:
                    if self.verbose and not is_prompt and not is_report:
                        _console.print(
                            f"{branch_indent}[ok]↻[/ok] [{color}]{icon}[/{color}]"
                            f" {name} [dim](resumed)[/dim]"
                        )
                    if is_disabled_node(existing_node):
                        effect_record["disabled"] = True
                    executed_effects.append(effect_record)
                    ctx = step_ctx(
                        base_ctx,
                        store=child_store,
                        local=local_writes(
                            child_store.state, branch_baseline, branch_names
                        ),
                    )
                    stop.after(was_set=idx == region.set_at)
                    continue
                # The first branch effect that isn't reused continues inside
                # itself when it can; every effect after it runs whole. An
                # unnamed report is never "reused" (it always runs again
                # when reached, per #605; a completed named report is
                # skipped above instead) and must not count as that first
                # effect either — it fires no effect_start/effect_complete,
                # so treating it as the pivot would re-run every
                # already-completed sibling after it.
                effect_resume = begin_step(
                    child_store,
                    effect,
                    effect_key,
                    region.goes_into(idx, existing_node),
                    runtime_config=self.runtime_config,
                )
                if not is_report:
                    if region.asks_nodes:
                        begins_anew(idx + 1)
                    region.ran()

                if self.verbose and not is_prompt and not is_report:
                    _console.print(
                        f"{branch_indent}[info]→[/info] [{color}]{icon}[/{color}]"
                        f" {name}"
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
                            depth=self.depth + 1,
                            ancestors=self._ancestors,
                        ).execute(store=child_store, ctx=ctx)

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
                            ancestors=self._ancestors,
                            resume=effect_resume,
                        ).execute(store=child_store, ctx_override=ctx, in_body=True)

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
                            ancestors=self._ancestors,
                            resume=effect_resume,
                            record_key=effect_key,
                            question_only=question_only,
                        ).execute(store=child_store, ctx=ctx, in_body=True)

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
                            ancestors=self._ancestors,
                            resume=effect_resume,
                            record_key=effect_key,
                        ).execute(store=child_store, ctx=ctx, in_body=True)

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
                        ).execute(store=child_store, ctx=ctx)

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
                            depth=self.depth + 1,
                            ancestors=self._ancestors,
                        ).execute(store=child_store, ctx=ctx)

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
                            depth=self.depth + 1,
                            ancestors=self._ancestors,
                            resume=effect_resume,
                        ).execute(store=child_store, ctx=ctx)

                    elif isinstance(effect, YieldDefinition):
                        YieldRuntime(
                            effect,
                            runtime_config=self.runtime_config,
                            dry_run=self.dry_run,
                            verbose=self.verbose,
                            depth=self.depth + 1,
                            ancestors=self._ancestors,
                        ).execute(store=child_store, ctx=ctx)

                    elif isinstance(effect, StandInDefinition):
                        run_stand_in(effect, store=child_store)

                    elif isinstance(effect, ReportDefinition):
                        ReportRuntime(
                            effect,
                            runtime_config=self.runtime_config,
                            dry_run=self.dry_run,
                        ).execute(store=child_store, ctx=ctx)

                    else:
                        raise TypeError(f"Unsupported effect type: {type(effect)}")

                    if self.verbose and not is_prompt and not is_report:
                        elapsed = time.monotonic() - t0
                        _console.print(
                            f"{branch_indent}[ok]✓[/ok] [{color}]{icon}[/{color}]"
                            f" {name} [dim]{_elapsed_str(elapsed)}[/dim]"
                        )

                except RunStopped:
                    stop.ended_inside()
                    raise
                except Exception as _branch_exc:
                    if self.verbose and not is_prompt and not is_report:
                        elapsed = time.monotonic() - t0
                        _console.print(
                            f"{branch_indent}[err]✗[/err] [{color}]{icon}[/{color}]"
                            f" {name} [dim]{_elapsed_str(elapsed)}[/dim]"
                        )
                    # Name the failing branch effect, the same way
                    # loop.py's body loop does — without this, a prompt's
                    # own error (which carries no name of its own) surfaces
                    # with nothing saying which effect in the branch failed.
                    effect_name = getattr(effect, "name", None)
                    if isinstance(effect_name, str) and effect_name:
                        wrapped = RuntimeError(f"{effect_name}: {_branch_exc}")
                        copy_signal_outranked_tag(_branch_exc, wrapped)
                        raise wrapped from _branch_exc
                    raise
                finally:
                    # As in a group. Before the record of this `if` says that it is
                    # done, too, as another branch can hand that over.
                    if child_store.on_write:
                        child_store.on_write(child_store.root_state)

                executed_effects.append(effect_record)

                # Make prior branch steps' outputs available to subsequent
                # branch steps under the canonical within-branch names — both
                # {{prime.<step>.value}} and the bare {{<step>.value}}. This is
                # what lets a step read a sibling earlier in the same branch,
                # in a loop body exactly as at the top level.
                ctx = step_ctx(
                    base_ctx,
                    store=child_store,
                    local=local_writes(
                        child_store.state, branch_baseline, branch_names
                    ),
                )
                stop.after()

            stop.at_the_end()
            if node:
                node["value"] = {
                    "result": result,
                    "branch": branch,
                    "effects": executed_effects,
                }
                if meta:
                    meta["completed_at"] = _now_iso()

        except RunStopped:
            # `--until`: unfinished, without an error (see `core.stop_after`).
            if node is not None:
                node["value"] = None
            raise
        except Exception as e:
            stop.failed()
            if node:
                node["value"] = {
                    "result": result,
                    "branch": branch,
                    "effects": executed_effects,
                }
            if meta:
                self._note_branch_failure(meta, e)
                meta["error"] = str(e)
                meta["completed_at"] = _now_iso()
            raise
        except BaseException as e:
            # An interrupt (Ctrl-C, SIGTERM, a cancelled run) is not an
            # Exception (#796): recording both the error and
            # `completed_at` -- the same pair an interrupted `dynamic`/
            # `use`/named loop already records -- keeps this conditional's
            # own `end` event `ok: false` instead of `true`.
            # `resume.effect_completed_ok` requires both `completed_at`
            # truthy *and* no `error`, so a truthy `error` alone already
            # keeps `cof run --resume` rerunning this branch regardless of
            # `completed_at`.
            if node:
                node["value"] = {
                    "result": result,
                    "branch": branch,
                    "effects": executed_effects,
                }
            if meta:
                from .dynamic import _error_text

                note_cut_off(meta, e)
                meta["error"] = _error_text(e)
                meta["completed_at"] = _now_iso()
            raise

    def _note_branch_failure(self, meta: dict[str, Any], exc: BaseException) -> None:
        """Its ``on_error`` only takes a failure of the condition, and ``meta.error`` can be
        that of either. So *meta* says if the branch failed (``failure_to_hand_on``)."""
        if self.defn.on_error != "fail" and isinstance(exc, Exception):
            meta["branch_failed"] = True

    def _effect_record(self, *, effect: EffectDef, index: int) -> dict[str, Any]:
        effect_name = getattr(effect, "name", None)
        return {
            "index": index,
            "type": type(effect).__name__,
            "name": effect_name if isinstance(effect_name, str) else None,
        }

    def _evaluate_condition(self, *, store: Store, ctx: dict[str, Any]) -> bool:
        """Evaluate the condition and return a boolean result."""
        if self.defn.condition.mode == "cel":
            return self._evaluate_cel(store=store, ctx=ctx)
        if self.defn.condition.decision is not None:
            return self._evaluate_decision(self.defn.condition.decision, store=store, ctx=ctx)
        return self._evaluate_model(store=store, ctx=ctx)

    def _record_answer(self, meta: dict[str, Any]) -> None:
        """What the model that judged the condition answered, and what that
        used; nothing for a CEL condition."""
        if self.defn.condition.mode == "cel":
            return
        if self.defn.condition.decision is not None:
            meta.update(decision_meta(self.defn.condition.decision, self._decision))
        else:
            meta["answer"] = self._model_answer
            meta["adapter"] = getattr(self.adapter, "name", "unknown")
            meta["model"] = self.model
        meta["tokens_sent"] = self._model_tokens_sent
        meta["tokens_received"] = self._model_tokens_received
        if self._model_tokens_cached_in is not None:
            meta["tokens_cached_in"] = self._model_tokens_cached_in
        if self._model_tokens_cache_write is not None:
            meta["tokens_cache_write"] = self._model_tokens_cache_write

    def _decision_inputs(self, *, ctx: dict[str, Any]) -> dict[str, Any]:
        """The ``decision`` line's own inputs (#628): ``answer`` for a
        model-mode condition, ``probability``/``threshold`` for a decision
        model's (#1000), or ``values``/``unset`` for a CEL one, computed from
        the same *ctx* :meth:`_evaluate_condition` read.

        Never raises -- an expression that cannot even parse already
        surfaced that as this evaluation's own failure; this bookkeeping
        must not mask it with one of its own.
        """
        if self.defn.condition.decision is not None:
            return probability_inputs(self.defn.condition.decision, self._decision)
        if self.defn.condition.mode == "model":
            return {"answer": self._model_answer}
        from .cel_eval import CelError, decision_inputs

        try:
            values, unset = decision_inputs(self.defn.condition.expr or "", ctx)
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
            return True  # Default to then branch in dry run

        template = self.defn.condition.template or ""

        # Render template against context; a failure raises into the
        # caller's on_error handling rather than asking about raw text.
        # The rendered text is the model's question, so it is prompt text:
        # ``{{x}}`` does not HTML-escape (#925).
        rendered = render_template(template, ctx, label="if.template", escape=False)

        # Invoke model to get yes/no decision
        prompt = f"""Evaluate the following condition and respond with ONLY 'yes' or 'no':

{rendered}

Answer (yes/no):"""

        # The decision itself is this conditional's own identity, not a
        # separately named sub-effect — *store* is already ``child_store``,
        # whose own path already includes this conditional's name when it
        # has one (``Store.child``), so ``model_call`` is passed ``None``
        # rather than ``self.defn.name`` again, which would double it
        # (``prime.gate.gate``) (#370).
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
            return True  # Default to then branch in dry run
        # As for a question in model mode: a run that was stopped doesn't ask,
        # and a limit on its time ends the wait for the answer.
        with model_call(store, None):
            self._decision = ask_decision(
                defn,
                field="if",
                effect_label=self.defn.name or "<unnamed>",
                ctx=ctx,
                runtime_config=self.runtime_config,
                timeout_seconds=self.timeout_seconds,
            )
        self._model_tokens_sent = self._decision.tokens_sent
        self._model_tokens_received = self._decision.tokens_received
        return self._decision.probability >= defn.threshold

    def _evaluate_cel(self, *, store: Store, ctx: dict[str, Any]) -> bool:
        """Deterministic evaluation: evaluate CEL expression against state.

        Propagates ``CelEvaluationError`` — a broken expression is a
        defect, not a false condition. ``execute`` records it on the
        effect's ``meta.error`` and then honours ``on_error``. Under
        ``strict: true`` an unset ``state.`` path is such a defect too.
        """
        from .cel_eval import evaluate_cel

        return evaluate_cel(
            self.defn.condition.expr or "",
            ctx,
            strict=self.defn.condition.strict,
            where=step_label("if", store, self.defn.name, own_store=True),
        )
