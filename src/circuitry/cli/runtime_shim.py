from __future__ import annotations

import json
import logging
import os
import re
import signal
import threading
import time
from collections.abc import Callable, Iterable, Iterator, Mapping, Sequence
from contextlib import contextmanager
from copy import deepcopy
from dataclasses import dataclass, field, replace
from datetime import datetime, timezone
from functools import partial
from pathlib import Path
from typing import Any
from uuid import uuid4

from ..adapters import Adapter, HostClaudeAdapter, build_adapter
from ..adapters.factory import (
    adapter_api_key_env_errors,
    alias_config_errors,
    alias_names,
    configured_timeout_seconds,
    is_known_adapter,
)
from ..adapters.llamacpp import forget_server_url
from ..allowlist_gate import AllowlistError, install_allowlists, require_adapter
from ..ask.folder import QuestionsOfRun, WaitingRun
from ..ask.kept_state import KeptState
from ..ask.lines import stdin_lines
from ..ask.questions import (
    questions_of,
    unknown_answer,
    variables_for_secrets,
    without_answer,
)
from ..ask.sources import Answers
from ..ask.terminal import own_terminal
from ..ask.waiting import PausedTime, People
from ..capability_gate import (
    APPROVED_FILES_KEY,
    CAPABILITY_ALLOW_KEY,
    install_capability_ceiling,
)
from ..core.cancellation import RunCancelledBySignal, RunLimitInterrupt, get_token
from ..core.cel_eval import cel_warnings_of_a_run
from ..core.compiler import (
    apply_effect_overrides,
    collect_named_secrets,
    compile_orchestration,
    unknown_concurrency_group_errors,
)
from ..core.concurrency import RUNTIME_CONFIG_KEY as _CONCURRENCY_LIMITER_KEY
from ..core.concurrency import RunConcurrencyLimiter
from ..core.cycle_check import _walk_effects
from ..core.disabled import DISABLED_META_KEY, without_disabled
from ..core.document_check import (
    name_syntax_error,
    structural_errors,
    unknown_key_warnings,
)
from ..core.document_text import (
    Document,
    DocumentText,
    document_bytes,
    document_suffix,
    place_of,
)
from ..core.dry_steps import forget_dry_run
from ..core.dynamic import DynamicRuntime, region_effect_names
from ..core.finding import Finding, Rewrite
from ..core.interface_inputs import check_interface_inputs
from ..core.label import clean_label as _clean_label
from ..core.label import render_document_label
from ..core.library_ref import PINS_KEY as LIBRARY_PINS_KEY
from ..core.library_ref import STATE_KEY as LIBRARY_REFS_KEY
from ..core.library_ref import LibraryPins
from ..core.outputs import normalize_outputs
from ..core.parsed_stdout import parsed_stdout_errors
from ..core.problems import finding_of, problems
from ..core.programs_of_run import (
    RUN_ID,
    empty_program_stdin,
    programs_of_a_run,
    tell_programs,
)
from ..core.prompt_files import document_folder, document_path
from ..core.prompt_record import prompt_sent_errors
from ..core.provider_names import (
    PlacedEffect,
    misspelled_adapters,
    old_tool_names,
    unknown_tool_findings,
)
from ..core.reflector import INNER_DOCUMENTS_KEY
from ..core.report import build_report_payload
from ..core.resume import AFTER_RESTART_KEY, FIRST_STARTED_KEY, Cursor, drop_bad_writes
from ..core.rewind import (
    RewindError,
    Rewound,
    kept_library_refs,
    rewind,
    still_runs,
    until_error,
)
from ..core.run_limits import LimitWatch, RunLimits, resolve_run_limits
from ..core.runtime_plugins import (
    PLUGIN_CONTRACT_VERSION,
    PluginContext,
    RuntimePlugin,
    invoke_plugins,
    load_plugins,
)
from ..core.saved_state import compact_last_aliases, link_last_refs
from ..core.scope import SeenFromBranches
from ..core.stand_in import STAND_INS_KEY, StandIns, with_stand_ins
from ..core.state_ns import migrate_legacy_state
from ..core.stop_after import RUNTIME_CONFIG_KEY as STOP_AFTER_KEY
from ..core.stop_after import RunStopped, StopAfter
from ..core.store import Store, build_persistence_backend
from ..core.store.persistence import PersistenceBackend
from ..core.tool_param_check import (
    misspelled_params,
    misspelled_params_of_used_documents,
    tool_param_findings,
)
from ..core.use import DOCUMENT_PATH_KEY, ChildChangedError, child_loader
from ..core.whole_file import why_not_written
from ..default_models import (
    CONFIG_DEFAULT_MODEL_KEY,
    UNCHOSEN_MODEL_KEY,
    unchosen_model,
)
from ..evals.file import is_evals, with_lines
from ..plugins.factory import build_plugin
from ..plugins.sql import SqlPlugin
from ..plugins.web_search import WebSearchPlugin
from ..preflight import CheckResult, call_check
from ..recorders.kinds import is_enabled
from ..recorders.old_form import each_once
from ..recorders.record_to import (
    NO_RECORDERS,
    Entry,
    check_recorder,
    load_recorders,
    read_record_to,
)
from ..secrets import runtime_env_secret_paths
from .allowlist import (
    ToolUsage,
    check_allowlist,
    collect_adapter_usages,
    collect_tool_usages,
    dependent_usages,
    hard_effect_names,
    is_hard_adapter_dependency,
    profile_provider_denials,
    soft_dependency_outcomes,
    spare_effect_names,
    tool_params_in,
    walk_orchestration_refs,
)
from .complexity_config import ComplexityConfigError, resolve_complexity_settings
from .config import (
    CircuitryConfig,
    config_files,
    trust_store_path,
    where_a_plugin_is_configured,
)
from .document_consent import ConsentPrompt, enforce_consent
from .effective_settings import (
    ORCHESTRATION_RUNTIME_KEYS,
    EffectiveSettings,
    _merge_runtime,
    _split_orchestration_runtime,
    _web_search_settings,
    old_form_warnings,
    orchestration_host_setting_warnings,
    recorders_of_a_run,
    resolve_effective_settings,
    secret_definition_sources,
)
from .events import (
    EventLog,
    _effect_totals_fields,
    _expect_totals_fields,
    _int_field,
    _int_field_optional,
    model_cost_unknown,
)
from .interrupts import SigHupInterrupt, SigTermInterrupt, main_thread_waker
from .kept_steps import changed_documents, nothing_to_do
from .library_sources import LibraryRegistry, LibrarySourceError, library_root
from .live_state import LiveStateMirror
from .orchestration_loader import ORCHESTRATION_SUFFIXES, load_orchestration_file
from .paused_run import (
    allowed_in_run_json,
    as_finished,
    consent_of,
    variables_in_run_json,
)
from .profiles import (
    HOST_KEYS,
    ProfileSettings,
    load_profile,
    profile_from_record,
    validate_profile_routing_pins,
)
from .redaction import REDACTED, redact
from .run_from import source_file_error
from .version import resolve_version

logger = logging.getLogger(__name__)

#: ``None`` on a platform with no SIGHUP (Windows) — the `sighup` check
#: below then never matches, the same as every other POSIX-only signal
#: concept this module already relies on (``cli.interrupts``).
_SIGHUP: int | None = getattr(signal, "SIGHUP", None)

try:
    import jsonschema as _jsonschema
except ImportError:
    _jsonschema = None  # type: ignore[assignment]

_SCHEMA_PATH = Path(__file__).parent.parent / "schema" / "orchestration.schema.json"


def _load_schema() -> dict[str, Any] | None:
    if _jsonschema is None:
        return None
    try:
        return json.loads(_SCHEMA_PATH.read_text(encoding="utf-8"))
    except FileNotFoundError:
        return None


def load_schema() -> dict[str, Any] | None:
    """The orchestration JSON schema, or ``None`` when it cannot be used.

    Public entry point for callers that validate against the same schema
    ``validate`` does (the TUI's Validate view) without reaching for a private.
    """
    return _load_schema()


@dataclass(frozen=True)
class RunRequest:
    orchestration_path: Path
    state_path: Path | None
    out_path: Path | None
    dry_run: bool
    validate_only: bool
    # `--as`: the text to run instead of the file at `orchestration_path`, which
    # it stands for.
    text: DocumentText | None = None
    initial_state: dict[str, Any] | None = None
    # Seeds this run's own file-read cache (#405) with whatever a caller's
    # own pre-run check (`cli.app._resolve_resume_state`'s `--resume`
    # change check) already read -- the document (and every referenced
    # prompt file) that check found unchanged is the exact same document
    # this run then loads, digests and compiles, one read each, never two.
    # `None` (the default everywhere else) just means "build a fresh one".
    file_cache: dict[Path, bytes] | None = None
    shared_library_metadata: dict[str, Any] | None = None
    verbose: bool = False
    # The caller already knows whether this run is interactive (a TTY,
    # neither --quiet nor --json) — run() itself never checks stdout, so
    # every non-CLI caller (SDK, MCP, the scheduler) defaults to no
    # progress line rather than one that assumes a terminal exists. See
    # cli.app's run commands, the only built-in caller that passes True.
    show_loop_progress: bool = False
    config: CircuitryConfig | None = None
    # The ``--config`` path exactly as given on the command line (``None``
    # when the caller passed none and config was discovered instead) --
    # distinct from ``config`` above, which is the already-resolved
    # ``CircuitryConfig``. Its file name (never the whole path) is named
    # in ``--events``' own ``run_start`` line, the same way
    # ``orchestration_path``'s own file name already is.
    config_path: Path | None = None
    live_state_path: Path | None = None
    # ``--events``: a JSONL stream of effect starts and ends, written by
    # ``cli.events.EventLog`` next to the ``--live-state`` mirror (#419).
    events_path: Path | None = None
    adapter: Adapter | None = None
    state_observer: Callable[[dict[str, Any]], None] | None = None
    # Per-effect completion notifications: ``(effect_path, effect_node)``,
    # the same payload runtime plugins receive from ``on_effect_complete``.
    effect_observer: Callable[[str, dict[str, Any]], None] | None = None
    # The counterpart, fired before each effect dispatches: same
    # ``(effect_path, effect_node)`` payload runtime plugins receive from
    # ``on_effect_start``.
    effect_start_observer: Callable[[str, dict[str, Any]], None] | None = None
    # Fired once, before any of its branches start, by a ``flow: tree`` loop
    # or a parallel ``dynamic`` — ``(effect_path, concurrency, total)``. MCP's
    # RunManager uses ``concurrency`` (the ceiling the pool actually enforces)
    # to wait for a real per-run "settle" signal instead of a fixed debounce
    # window a scheduling delay can race (#237); it ignores ``total`` (the
    # true branch count, added for ``--events``, #423).
    concurrent_dispatch_observer: Callable[[str, int, int], None] | None = None
    # Fired once per branch of a dispatch announced via
    # ``concurrent_dispatch_observer``, as soon as that branch's own
    # execution genuinely finishes — ``(effect_path,)``. Lets MCP's
    # RunManager lower how many settle points it's still owed by a branch
    # that will never produce one (#237).
    branch_settled_observer: Callable[[str], None] | None = None
    # Fired by a ``report`` effect (#605), never by any other —
    # ``(path, level, message, data)``, the same payload ``Store.fire_report``
    # takes. Composes with ``--events``'s own report line, never replaces it
    # (``cli.app``'s console line for ``cof run`` rides this).
    report_observer: Callable[[str, str, str, Any], None] | None = None
    skip_preflight: bool = False
    # `--answers`: what the questions of `ask` steps are answered with, by the
    # paths of the steps (`ask.sources.Answers`).
    answers: Mapping[str, Any] | None = None
    # `--no-ask`: the other questions take their defaults, and a run with one that
    # has none doesn't start. So it is for whoever can't ask a person. Without it,
    # each takes a line of this process's stdin, and after the last one waits for a
    # person.
    no_ask: bool = True
    # What repeats this run, as ``last-run.json`` has it, for the folder in which its
    # questions wait (``ask.folder``).
    arguments: Mapping[str, Any] | None = None
    # The run that has died while a question was open, and that this one goes on with:
    # `initial_state` is its state, and `resume` is set. Its folder is that of this run
    # from right before the first step.
    goes_on_with: WaitingRun | None = None
    # Caller-level overrides, ranked above the orchestration's own
    # ``adapter``/``model`` (the ``cli`` tier of resolve_effective_settings).
    # ``adapter_override`` is ignored when ``adapter`` supplies an instance —
    # that already pins the transport.
    adapter_override: str | None = None
    model_override: str | None = None
    # Per-run overrides for the three `runtime.complexity` switches — the
    # `cli` tier of `resolve_effective_settings`, same rank as
    # `adapter_override`/`model_override`. `None` means "leave the resolved
    # config alone"; `True`/`False` force the switch on/off for this run.
    # `routing_override is False` additionally strips any profile per-effect
    # `routing` pin before the orchestration compiles — a run-level
    # `--no-routing` beats a finer-grained profile pin, see `run()` below.
    scoring_override: bool | None = None
    routing_override: bool | None = None
    decompose_override: bool | None = None
    split_override: bool | None = None
    # ``--max-time``, ``--max-tokens`` and ``--max-cost``, by the keys of
    # `runtime.limits`. The smallest of these, the document's and the config's
    # counts, so none of them can raise another.
    limits: dict[str, Any] | None = None
    # ``--label TEXT`` (#752): literal text, never rendered, that wins over
    # the document's own top-level ``name:`` template (#908). Cleaned the same way
    # either way (``core.label.clean_label``) before it reaches ``--events``'
    # ``run_start`` or ``runtime.last_run.label`` — both omit the key with no
    # label, the same whether that's because neither was given or because
    # cleaning emptied one out.
    label_override: str | None = None
    profile_name: str | None = None
    # A recorded `runtime.effective_settings.profile` mapping ({name, content})
    # to reconstruct and apply instead of discovering a profile file by name.
    # Mutually exclusive with `profile_name`; raises if both are set.
    profile_record: dict[str, Any] | None = None
    # Directory to persist every triggered decomposition's generated plan to,
    # one file per effect — see `circuitry.cli.decompose_out`. `None` (the
    # default) writes nothing to disk; the plan still lands in
    # `meta.decomposition` either way.
    decompose_out: Path | None = None
    # Test/host hook (core.decompose's own `_decomposition_planner_path`):
    # an absolute path to a planner orchestration to run instead of the
    # bundled one. Reaches `runtime_config` only through this explicit,
    # non-config field -- never through a user config, a project config, a
    # profile, or a document's own `runtime:` block, however trusted, which
    # is stripped unconditionally below (issue #778): otherwise a run could
    # be pointed at an arbitrary file to execute as its own decomposition
    # plan generator.
    decomposition_planner_path: Path | None = None
    # True only when whoever owns this machine named the document by path
    # (`cof run ./my.yml`, the SDK's `run_orchestration`, a scheduler job): the
    # document's whole `runtime:` block and `plugins:` list then apply, with a
    # notice naming the host settings among them. Library, fetched, generated
    # and network/tool-chosen documents keep the default and stay limited to
    # ORCHESTRATION_RUNTIME_KEYS — see `resolve_effective_settings`.
    trust_document: bool = False
    # Capability consent (#275). Pre-approved capabilities for this run only
    # (never persisted to the consent store) — the scripted/CI escape hatch
    # named in a `DocumentConsentError`'s own message, e.g.
    # `frozenset({"shell", "network"})` for `--allow-capabilities shell,network`.
    allow_capabilities: frozenset[str] | None = None
    # An interactive callback — `(label, capabilities) -> bool` — the CLI
    # supplies to ask the user before a document that needs fresh consent
    # runs; `None` (every non-CLI caller: SDK, MCP, REST, TUI, scheduler)
    # means never prompt, so a missing consent always refuses rather than
    # blocking on input nobody can give (#275 rule 5).
    capability_prompt: ConsentPrompt | None = None
    # True when `orchestration_path` was resolved from a refreshable (today,
    # `github`) library source run by bare name rather than through
    # `run_shared_orchestration`/`cof run-library` — the other half of
    # `gate_whole_document` below, so a remote library source gets the same
    # whole-document capability gate whichever surface reaches it (#275).
    remote_library_source: bool = False
    # `cof run --resume`: when true, this run skips any effect whose node in
    # `initial_state` already finished without error (see `core.resume`),
    # and a named loop keeps its finished passes instead of rerunning every
    # pass. Resolving *which* saved state to pass
    # as `initial_state` (an explicit --state file, the --last stash, or a
    # persistence backend's run-id lookup) and the document-hash/input
    # safety checks are the caller's job (see `cli.app.run_cmd`) — this flag
    # only turns on the engine-level skip behavior once that state is here.
    resume: bool = False
    # The file this resume's state came from (an explicit --state file, or
    # the --last stash's --out), named by `cli.app.run_cmd` — used as the
    # `out` a run writes back to when neither --out nor a profile named one,
    # so a resumed run saves its own progress by default (#270 F10). `None`
    # for a bare run-id resume (no single file the state came from) or any
    # non-resumed run.
    resume_default_out: Path | None = None
    # `cof run --from/--set`: the run starts from this step of the earlier run
    # whose state is `initial_state`, or after the one whose value is set
    # (`core.rewind`). Never together with `resume`.
    from_path: str | None = None
    set_values: tuple[tuple[str, Any], ...] = ()
    # The file that this state came from, if this run saves its own: a profile's
    # `out:` can't be the same one. For a dry run, no file that it writes can.
    starts_from_file: Path | None = None
    # `cof run --until`: the run ends, as a success, after this step.
    until_path: str | None = None
    # Gets what is to be said before the first step (#1267), in that moment.
    # `RunResult.warnings` has it as well.
    on_warning: Callable[[str], None] | None = None
    # `cof eval`: the steps that don't begin, and the value that each has instead.
    stand_ins: StandIns | None = None
    # `cof eval`: nothing outside hears of the run or keeps it, whatever the settings say:
    # no recorder and no `runtime.persistence`.
    leaves_no_trace: bool = False
    # `cof eval`: `validate` has proven the `rules:` of the document, once for all runs.
    rules_are_proven: bool = False


@dataclass(frozen=True)
class RunResult:
    ok: bool
    state: dict[str, Any]
    warnings: list[str]
    error: str | None = None
    # Resolved --out path (cli > profile > default) callers should write the
    # final state to, instead of re-deriving precedence themselves. None for a
    # run that never began: what is saved there is of an earlier one.
    out_path: Path | None = None
    # Whether the run got to its first step. If not, it was refused (a wrong option,
    # a missing input, a failed preflight, a document that isn't valid), or it was only
    # a check (`validate_only`).
    began: bool = True
    # Set when `error` is a Ctrl-C/SIGINT rather than an ordinary failure —
    # same `ok=False` shape (state/out_path are still written the usual way,
    # so the run is resumable), but the CLI exits 130 for it instead of 1.
    interrupted: bool = False
    # Set (alongside `interrupted`) when the interrupt was specifically a
    # SIGTERM (#338) rather than Ctrl-C/SIGINT — same resumable shape, but
    # the CLI exits 143 (128 + SIGTERM) instead of 130.
    sigterm: bool = False
    # Set (alongside `interrupted`) when the interrupt was specifically a
    # SIGHUP (a terminal hangup) rather than Ctrl-C/SIGINT or SIGTERM —
    # same resumable shape, but the CLI exits 129 (128 + SIGHUP) instead.
    sighup: bool = False
    # `time`, `tokens` or `cost_usd`: the limit of `runtime.limits` that
    # stopped the run, as resumable as an interrupted one. The CLI exits 124
    # for it. None if a signal came as well.
    limit: str | None = None
    # The document's `interface.outputs`, each name with its path in the
    # state; empty when it declares none, and for a run that didn't end well.
    declared_outputs: dict[str, str] = field(default_factory=dict)
    # The names of the document's effects that clean up (`finally:`), for a
    # run that ended well: their values aren't what the run was for.
    cleanup_effects: frozenset[str] = frozenset()
    # `--from`/`--set`: the paths of the steps of the earlier run that this one reused.
    reused_steps: list[str] = field(default_factory=list)
    # How many effects ran, and how many `--from`/`--set` reused. Unlike
    # `totals.effects_run` and `reused.effects` in the state, neither counts a
    # document (the run's own, or a reflector's) or a disabled effect.
    effects_ran: int = 0
    effects_reused: int = 0


def _declared_outputs(orch: dict[str, Any]) -> dict[str, str]:
    """*orch*'s ``interface.outputs``, name to state path. A declaration no
    path can be read from (a blank one) never fails the run it belongs to."""
    interface = orch.get("interface")
    if not isinstance(interface, dict):
        return {}
    try:
        return normalize_outputs(interface.get("outputs"), context="interface.outputs")
    except ValueError:
        return {}


def _cleanup_effects(orch: dict[str, Any]) -> frozenset[str]:
    """The names of *orch*'s effects in a ``finally:``, its own or that of a
    ``dynamic`` at any depth, without those that an effect elsewhere has too."""
    main = _walk_effects(orch.get("effects") or orch.get("steps"))
    every = [*main, *_walk_effects(orch.get("finally"))]
    lists = [orch.get("finally"), *(effect.get("finally") for effect in main)]
    cleanup = {id(effect) for effects in lists for effect in _walk_effects(effects)}
    names: dict[bool, set[str]] = {True: set(), False: set()}
    for effect in every:
        if isinstance(effect.get("name"), str):
            names[id(effect) in cleanup].add(effect["name"])
    return frozenset(names[True] - names[False])


def _now_iso() -> str:
    return datetime.now(timezone.utc).isoformat()


def _effect_meta_nodes(state: dict[str, Any]) -> list[dict[str, Any]]:
    """Every effect's ``meta`` dict in *state*, each counted once.

    Alias-aware like ``tui.execution.sum_tokens``: a named loop exposes its
    final completed pass at both ``iter_<N>`` and ``last`` — the same dict,
    reachable twice — so dedupe by ``id()`` rather than walking every path
    to it.
    """
    metas: list[dict[str, Any]] = []
    seen: set[int] = set()
    stack: list[Any] = [state]
    while stack:
        current = stack.pop()
        if isinstance(current, dict):
            if id(current) in seen:
                continue
            seen.add(id(current))
            meta = current.get("meta")
            if isinstance(meta, dict):
                metas.append(meta)
            for key, value in current.items():
                if key != "meta":
                    stack.append(value)
        elif isinstance(current, list):
            stack.extend(current)
    return metas


def _run_totals(state: dict[str, Any], *, wall_time_s: float) -> dict[str, Any]:
    """``state.runtime.last_run.totals`` recomputed from a *finished* state
    tree — wall time, effects run, tokens both ways over every attempt, and
    cost where some effect reported one (``meta.cost_usd``, which only the
    ``pi`` and ``claude_code`` adapters report so far; ``None`` when no
    effect did).

    A pure function of the final state, so it's only correct for effects
    that actually landed there. ``run()`` itself does not use this for its
    own ``last_run.totals`` (see ``_TotalsAccumulator``): a ``use`` child in
    declared-outputs mode (no ``record_children``) never leaves its effects
    in the final state at all, and an unnamed loop overwrites the same node
    every pass, so walking the finished tree undercounts both. Kept as a
    standalone utility for recomputing totals against a state snapshot
    that wasn't accumulated live (e.g. a loaded ``--state`` file).
    """
    effects_run = 0
    tokens_sent = tokens_received = 0
    tokens_cached_in: int | None = None
    tokens_cache_write: int | None = None
    cost_usd: float | None = None
    for meta in _effect_meta_nodes(state):
        if meta.get("completed_at"):
            effects_run += 1
        tokens_sent += _int_field(meta, "tokens_sent_total", "tokens_sent")
        tokens_received += _int_field(meta, "tokens_received_total", "tokens_received")
        cached_in = _int_field_optional(meta, "tokens_cached_in_total", "tokens_cached_in")
        if cached_in is not None:
            tokens_cached_in = (tokens_cached_in or 0) + cached_in
        cache_write = _int_field_optional(
            meta, "tokens_cache_write_total", "tokens_cache_write"
        )
        if cache_write is not None:
            tokens_cache_write = (tokens_cache_write or 0) + cache_write
        cost = meta.get("cost_usd")
        if isinstance(cost, (int, float)) and not isinstance(cost, bool):
            cost_usd = (cost_usd or 0.0) + cost
        # A model-mode `expect:` check's own tokens/cost, summed over every
        # attempt it ran (#866) -- the same walk `_effect_totals_fields`
        # does for the live accumulator below.
        expect_fields = _expect_totals_fields(meta)
        tokens_sent += expect_fields.get("tokens_sent", 0)
        tokens_received += expect_fields.get("tokens_received", 0)
        if "tokens_cached_in" in expect_fields:
            tokens_cached_in = (tokens_cached_in or 0) + expect_fields["tokens_cached_in"]
        if "tokens_cache_write" in expect_fields:
            tokens_cache_write = (tokens_cache_write or 0) + expect_fields["tokens_cache_write"]
        if "cost_usd" in expect_fields:
            cost_usd = (cost_usd or 0.0) + expect_fields["cost_usd"]
    totals: dict[str, Any] = {
        "wall_time_s": wall_time_s,
        "effects_run": effects_run,
        "tokens_sent": tokens_sent,
        "tokens_received": tokens_received,
    }
    if tokens_cached_in is not None:
        totals["tokens_cached_in"] = tokens_cached_in
    if tokens_cache_write is not None:
        totals["tokens_cache_write"] = tokens_cache_write
    totals["cost_usd"] = cost_usd
    return totals


class _TotalsAccumulator:
    """Builds ``state.runtime.last_run.totals`` live, from the same
    ``effect_complete`` stream plugins and ``--live-state`` already observe
    (issue #331), instead of walking the finished state tree:

    - A ``use`` child's effects reach this observer namespaced under the
      parent path (see ``use.py``'s ``_namespaced_effect_cb``) even in
      declared-outputs mode, where they never land in the final state at
      all — walking the tree after the fact cannot see them.
    - An unnamed loop's pass overwrites the same state node every
      iteration, so only the last pass would ever be visible to a
      post-hoc walk; each pass's own ``effect_complete`` firing is still
      distinct here.
    """

    def __init__(self) -> None:
        self.effects_run = 0
        #: Those of ``effects_run`` that are steps: see ``RunResult.effects_ran``.
        self.effects_ran = 0
        self.documents = {"prime"}
        self.tokens_sent = 0
        self.tokens_received = 0
        self.tokens_cached_in: int | None = None
        self.tokens_cache_write: int | None = None
        self.cost_usd: float | None = None
        #: Of a run that asks somebody.
        self.paused = PausedTime()

    @property
    def paused_seconds(self) -> float:
        return self.paused.seconds

    def observe(self, effect_path: str, effect_result: dict[str, Any]) -> None:
        meta = effect_result.get("meta")
        if not isinstance(meta, dict):
            return
        if meta.get("completed_at"):
            self.effects_run += 1
            if effect_path not in self.documents and not meta.get(DISABLED_META_KEY):
                self.effects_ran += 1
        # The same keys, precedence and presence rule as this one effect's
        # own `--events` `end` line (#855): the totals are this function's
        # sum of every effect's `_effect_totals_fields`.
        fields = _effect_totals_fields(meta)
        self.tokens_sent += fields.get("tokens_sent", 0)
        self.tokens_received += fields.get("tokens_received", 0)
        if "tokens_cached_in" in fields:
            self.tokens_cached_in = (self.tokens_cached_in or 0) + fields["tokens_cached_in"]
        if "tokens_cache_write" in fields:
            self.tokens_cache_write = (self.tokens_cache_write or 0) + fields[
                "tokens_cache_write"
            ]
        if "cost_usd" in fields:
            self.cost_usd = (self.cost_usd or 0.0) + fields["cost_usd"]

    def totals(self, *, wall_time_s: float) -> dict[str, Any]:
        totals: dict[str, Any] = {
            "wall_time_s": wall_time_s,
            "effects_run": self.effects_run,
            "tokens_sent": self.tokens_sent,
            "tokens_received": self.tokens_received,
        }
        if self.tokens_cached_in is not None:
            totals["tokens_cached_in"] = self.tokens_cached_in
        if self.tokens_cache_write is not None:
            totals["tokens_cache_write"] = self.tokens_cache_write
        totals["cost_usd"] = self.cost_usd
        if paused_s := round(self.paused_seconds, 3):
            totals["paused_s"] = paused_s
        return totals


def _out_file_error(effective: EffectiveSettings) -> str | None:
    """Why the state of the run can't be saved where it is told to, or None. The run
    ends with it, and a step that has run by then has sent its mails."""
    why = why_not_written(effective.out) if effective.out is not None else None
    if why is None:
        return None
    what = {"profile": "the profile's 'out:'", "resume": "the state back to"}
    where = f"{what.get(effective.sources.get('out', ''), '--out')} {effective.out}"
    return f"Could not write {where}: {why}. No step has run."


def _changed_since(
    state: Mapping[str, Any], root: str, runtime: dict[str, Any] | None, came_in: Path | None
) -> list[str]:
    began = state["runtime"]["last_run"]["started_at"]
    return changed_documents(
        state.get(root), root_name=root, kept_before=began, runtime=runtime, came_in=came_in
    )


def _load_state(
    path: Path | None, initial_state: dict[str, Any] | None = None
) -> dict[str, Any]:
    # The single choke point where caller state enters a run: whatever the
    # source (--state file, -e inline values, REST/TUI/MCP initial_state),
    # legacy bare root keys are lifted under the `input` namespace here, and
    # a previous run's saved `last` references are relinked to their passes.
    if initial_state is not None:
        # Isolate runtime mutations from caller-owned dictionaries.
        return link_last_refs(migrate_legacy_state(deepcopy(initial_state)))
    if path is None:
        return migrate_legacy_state({})
    if not path.exists():
        raise FileNotFoundError(f"state file not found: {path}")
    return link_last_refs(
        migrate_legacy_state(json.loads(path.read_text(encoding="utf-8")))
    )


def _is_fetched(document: Document, registry: LibraryRegistry) -> bool:
    """Whether *document* is a file in the library cache. A text that stands for
    one there is the user's own."""
    return isinstance(document, Path) and registry.is_cache_path(document)


def effective_document_trust(
    trust_document: bool, orchestration_path: Document, registry: LibraryRegistry
) -> bool:
    """*trust_document*, overridden back to ``False`` when *orchestration_path*
    (symlinks followed) lies inside one of *registry*'s own cache
    directories: that is fetched content regardless of what string named it,
    the same content a bare library-name run already limits (#343). The one
    shared choke point every caller that computes a document's trust must go
    through — ``run()``, ``validate()``, and a CLI ``--resume <run-id>``
    lookup of the document's own ``runtime.persistence`` backend.
    """
    return trust_document and not _is_fetched(orchestration_path, registry)


def _library_around(
    req: RunRequest, registry: LibraryRegistry, runtime: dict[str, Any] | None
) -> Path | None:
    """The library that the path of a text leads into, if any: the text is the
    user's own, but a profile beside that path came with the library."""
    if req.text is None or not registry.is_cache_path(req.orchestration_path):
        return None
    return library_root(req.orchestration_path, runtime=runtime)


@programs_of_a_run()
@cel_warnings_of_a_run()
def run(req: RunRequest) -> RunResult:
    state: dict[str, Any] = {}
    warnings: list[str] = []
    plugins: list[RuntimePlugin] = []
    # Loaded, and told that the run started: a failure before either still
    # reaches them (see the except branch below).
    plugins_loaded = plugins_started = req.leaves_no_trace
    run_label = _clean_label(req.label_override) or None if req.label_override else None
    run_id: str | None = None
    runtime_config: dict[str, Any] = {}
    # Bound inside the try once the orchestration's runtime.persistence is
    # resolved; kept outside it (like run_id) so the except branch below can
    # still persist a failure snapshot even though it shares this function's
    # one try/except rather than its own.
    persistence: PersistenceBackend | None = None
    # Resolved --out path (cli > profile > default); refined once the
    # profile, if any, is loaded below. Kept outside the try's happy path so
    # a failure before that point still reports the caller's own --out.
    resolved_out: Path | None = req.out_path
    # Every store of this run shares one lock; the --live-state mirror
    # serialises under it and writes the file after releasing it.
    store_lock = threading.RLock()
    live_mirror: LiveStateMirror | None = None
    event_log: EventLog | None = None
    people: People | None = None
    questions_folder: QuestionsOfRun | None = None
    kept_state: KeptState | None = None
    keeps_state = False
    # The result this run actually produced — read back in `finally:` below
    # to emit `run_end` (ok/error/signal) only once the result itself is
    # known, and only when one was actually built (not left `None` by some
    # exception the `except` tuple below doesn't catch).
    result: RunResult | None = None
    # Wall time for `state.runtime.last_run.totals` — monotonic, not the
    # `started_at`/`completed_at` ISO timestamps (which a system clock
    # adjustment mid-run could skew).
    _run_t0 = time.monotonic()
    # Fed every effect_complete event below, success or failure — defined
    # before the try so a failure before that wiring still reports zeroed,
    # accurate totals rather than raising in the except block.
    totals_accumulator = _TotalsAccumulator()
    limit_watch: LimitWatch | None = None
    # The one place that says so is right before the first step.
    began = False

    try:
        state = _load_state(req.state_path, req.initial_state)
        cfg = req.config or CircuitryConfig()
        forget_server_url()
        # A skipped (untrusted) project config, first, so a failing run
        # still says which settings it ran without.
        warnings.extend(cfg.resolution_warnings())
        # This run's single on-disk read for the document and every prompt
        # file it references (#405): built once, here, and threaded through
        # the consent gate below, the `document_hash` stamped further down
        # and the actual compile step, so none of them can see different
        # bytes than another. `req.file_cache`, when a caller's own
        # pre-run check already read this document (`--resume`'s change
        # check), seeds this one instead of starting empty -- that check's
        # bytes are this run's bytes too, never a second, possibly
        # different read of the same file.
        file_cache: dict[Path, bytes] = req.file_cache if req.file_cache is not None else {}
        # Whoever reads the document, or asks whether a `use` leads back to it,
        # gets this; its name, its folder and its records are the path's.
        document: Document = req.text or req.orchestration_path
        orch = load_orchestration_file(document, file_cache=file_cache)
        if is_evals(orch):
            name = place_of(req.orchestration_path).name
            raise ValueError(f"{name} has the cases of an eval. To run them: cof eval {name}")

        # Capability consent (#275): gated on the whole document for a
        # `cof fetch`/`cof run-library` asset (`shared_library_metadata` is
        # the signal both the CLI command and `run_shared_orchestration` set),
        # for a remote library source run by bare name (`remote_library_source`,
        # set by `cof run` when the resolved path came from a `github`-type
        # source), and for a document whose resolved path (symlinks followed)
        # lies inside any `github`-type source's own cache directory — naming
        # that path directly instead of the library name is naming the exact
        # same fetched content, and an MCP/TUI/CLI caller must not be able to
        # dodge the gate just by pointing at the file instead of the name
        # (#337). A `use: ref:` child is independently in scope regardless,
        # including one reached from a path-trusted document. Raises/prompts
        # before anything compiles or dispatches, same fail-fast spirit as the
        # allowlist check above.
        library_registry = LibraryRegistry.from_runtime(cfg.runtime)
        document_is_cache_path = _is_fetched(document, library_registry)
        gate_whole_document = (
            req.shared_library_metadata is not None
            or req.remote_library_source
            or document_is_cache_path
        )
        # The folder it then came in, where it finds its own files first.
        came_in = (
            library_root(req.orchestration_path, runtime=cfg.runtime)
            if gate_whole_document
            else None
        )

        allowlist_errors = check_allowlist(
            orch=orch, config=cfg, root_path=document, came_in=came_in
        )
        if allowlist_errors:
            raise AllowlistError(
                "Allowlist enforcement failed: " + "; ".join(allowlist_errors)
            )

        # A path inside a library source's own cache directory names the
        # exact same fetched content a library-name run would resolve to
        # (#340's capability-consent gate below treats it that way too);
        # its runtime:/plugins: block must stay limited too, or the cache
        # path is a second door around #284's path-trust rule (#343).
        document_trust_document = effective_document_trust(
            req.trust_document, document, library_registry
        )
        # The user's own document may name libraries of its own, and the run
        # finds what it uses there.
        document_runtime = orch.get("runtime")
        consent_runtime = cfg.runtime
        if (
            not gate_whole_document
            and (document_trust_document or cfg.trust_orchestration_runtime)
            and isinstance(document_runtime, dict)
            and "library" in document_runtime
        ):
            consent_runtime = _merge_runtime(cfg.runtime, {"library": document_runtime["library"]})

        granted = enforce_consent(
            orch=orch,
            orchestration_path=document,
            gate_whole_document=gate_whole_document,
            runtime=consent_runtime,
            store_path=trust_store_path(),
            allow_capabilities=req.allow_capabilities,
            prompt=req.capability_prompt,
            file_cache=file_cache,
            earlier=consent_of(req.goes_on_with, consent_runtime) if req.goes_on_with is not None else None,
        )

        if req.profile_name and req.profile_record is not None:
            raise ValueError(
                "RunRequest.profile_name and RunRequest.profile_record are "
                "mutually exclusive; pass at most one."
            )

        profile: ProfileSettings | None = None
        if req.profile_record is not None:
            profile = profile_from_record(req.profile_record, orch=orch)
        elif req.profile_name:
            profile = load_profile(
                name=req.profile_name,
                orchestration_path=req.orchestration_path,
                orch=orch,
                came_in=came_in or _library_around(req, library_registry, cfg.runtime),
                runtime=cfg.runtime,
                file_cache=file_cache,
            )
            warnings.extend(
                f"Ignored {key} from profile {profile.name!r}: it came with the document, and "
                f"where a run is saved is the host's to say (./profiles/{profile.name}.yml can)."
                for key in profile.ignored
            )
        if profile is not None and profile.inputs:
            # Profile inputs are a lower-priority base layer under
            # whatever the caller already resolved from --state/-e (CLI
            # values win — see cli.app.run_cmd). Both layers live in the
            # `input` namespace.
            input_ns = state.get("input")
            merged = dict(profile.inputs)
            if isinstance(input_ns, dict):
                merged.update(input_ns)
            state["input"] = merged

        effective = resolve_effective_settings(
            cfg=cfg,
            orch=orch,
            cli_model=req.model_override,
            cli_adapter=req.adapter_override,
            cli_out=req.out_path,
            cli_scoring=req.scoring_override,
            cli_routing=req.routing_override,
            cli_decompose=req.decompose_override,
            cli_split=req.split_override,
            cli_limits=req.limits,
            profile=profile,
            trust_document=document_trust_document,
            document_name=req.orchestration_path.name,
            resume_default_out=req.resume_default_out if req.resume else None,
        )
        config_default_for_other_adapters = False
        if isinstance(req.adapter, HostClaudeAdapter):
            if not (
                req.model_override is not None
                or (profile is not None and profile.model is not None)
                or orch.get("model") is not None
            ):
                # In a chat the assistant is the model: one that only the
                # config or an adapter's default names isn't meant for it.
                sources = dict(effective.sources)
                if sources.get("model") != "router":
                    sources["model"] = "default"
                config_default_for_other_adapters = not cfg.default_model_is_built_in
                effective = replace(
                    effective,
                    model="",
                    sources=sources,
                    unchosen_model=cfg.default_model or "",
                )
        elif req.adapter is not None and effective.unchosen_model is not None:
            # The injected instance is what a prompt calls, not the config's
            # adapter; its own default counts as one from config.
            choice = unchosen_model(
                req.adapter.name, effective.runtime, effective.unchosen_model
            )
            model = getattr(req.adapter, "default_model", "") or choice.model
            sources = dict(effective.sources)
            if sources.get("model") != "router":
                sources["model"] = choice.source if model == choice.model else "config"
            effective = replace(effective, model=model, sources=sources)
        warnings.extend(effective.warnings)
        if req.dry_run:
            if effective.out is not None and req.out_path is None:
                # A dry run is saved only where it was asked to: what is in the file of
                # the profile, or of the run that it goes on with, is of a real run.
                effective = replace(
                    effective, out=None, sources={**effective.sources, "out": "default"}
                )
            written = {"--out": req.out_path, "--live-state": req.live_state_path}
        else:
            written = {"The profile's 'out:'": effective.out}
        source = req.starts_from_file or (req.state_path if req.dry_run else None)
        problem = source_file_error(source, written) or _out_file_error(effective)
        if problem is not None:
            raise ValueError(problem)
        resolved_out = effective.out

        # Built once for the whole run, from the same merged runtime config
        # every effect will see (document `runtime:` key by key over config,
        # per #316) — shared by every tool/prompt leaf dispatched anywhere in
        # the tree, including a `use` child's, via `runtime_config` (#274).
        # Its group names are checked against the compiled document below,
        # once `root_def` exists.
        concurrency_limiter = RunConcurrencyLimiter.from_runtime_config(
            effective.runtime or {}
        )

        # Every alias in the run's merged runtime, whether or not the
        # document actually selects it, built up front (#656) — `cof check`
        # already reports the identical errors, so a document that passed it
        # must not reach preflight (or the first effect) only to fail
        # against a different adapter instance.
        alias_errors = alias_config_errors(effective.runtime)
        if alias_errors:
            raise ValueError(
                "Invalid adapter aliases:\n"
                + "\n".join(f"  - {e}" for e in alias_errors)
            )

        api_key_env_errors = adapter_api_key_env_errors(effective.runtime)
        if api_key_env_errors:
            raise ValueError(
                "Invalid adapter api_key_env:\n"
                + "\n".join(f"  - {e}" for e in api_key_env_errors)
            )

        if profile is not None and profile.effects:
            # A pinned band name can only be checked once the run's actual
            # routing table is known — the profile alone can't tell, since
            # bands live in the orchestration/config, not the profile. Same
            # fail-fast spirit as the allowlist/schema checks above: before
            # anything compiles or dispatches, not mid-run on the one effect
            # that hits it.
            validate_profile_routing_pins(
                profile.effects,
                routing=effective.complexity.routing,
                profile_name=profile.name,
            )
            profile_denials = profile_provider_denials(
                profile.effects, enabled_adapters=cfg.enabled_adapters
            )
            if profile_denials:
                raise AllowlistError(
                    "Allowlist enforcement failed: " + "; ".join(profile_denials)
                )
        # One shared dict for the whole run.
        runtime_config = effective.runtime if effective.runtime is not None else {}
        # Every internal value this function and its callees install below
        # lives on this same shared dict under an `_`-prefixed name, read
        # straight back by trusting code elsewhere (`use`'s cycle guard,
        # decomposition's depth ceiling, the capability ceiling/allowlist,
        # ...) -- never a config/document setting a user can legitimately
        # reach (checked: neither the config/profile schema nor
        # `ORCHESTRATION_RUNTIME_KEYS` names one). Dropped in this one step,
        # before anything below installs the real value, rather than a
        # per-key pop list that would need to grow every time a new
        # internal key does (#778): the user config, the project config, a
        # profile, a document's `runtime:` block (trusted documents
        # included) and `-e` can carry a `_`-prefixed key through to here,
        # but never past it.
        for _internal_key in [key for key in runtime_config if key.startswith("_")]:
            del runtime_config[_internal_key]
        runtime_config[_CONCURRENCY_LIMITER_KEY] = concurrency_limiter
        # Where the `path:` of a `use` effect leads from first, and the
        # document that names it — see `UseRuntime`, which rewrites both
        # per-child as composition descends into subdirectories.
        _document_path = document_path(req.orchestration_path)
        runtime_config["_orchestration_dir"] = str(_document_path.parent)
        runtime_config[DOCUMENT_PATH_KEY] = str(_document_path)
        # What every nested runtime builds — `use` children, generated plans,
        # profile provider overrides — is checked against these as it is
        # built; the document check above only sees the document's text.
        install_allowlists(
            runtime_config,
            enabled_adapters=cfg.enabled_adapters,
            enabled_tools=cfg.enabled_tools,
        )
        if effective.unchosen_model is not None:
            runtime_config[UNCHOSEN_MODEL_KEY] = effective.unchosen_model
        if config_default_for_other_adapters:
            runtime_config[CONFIG_DEFAULT_MODEL_KEY] = True
        # The ceiling a generated plan (reflector/decompose) inside this
        # document may not exceed (#275 rule 4) — `None` (a path-run or
        # plain library-name document) leaves it unrestricted.
        install_capability_ceiling(runtime_config, granted.ceiling, granted.files)
        # So a `use: ref:` child only known once a Mustache tag renders
        # (unreachable to the static walk above) still honors this run's
        # own `--allow-capabilities` (and that of the run that it goes on with)
        # when `UseRuntime` re-checks it. Always
        # overwritten, never left alone, for the same reason as the ceiling
        # above: a stray `_capability_allow` a trusted document's own
        # `runtime:` block happened to carry must never survive into the
        # shared runtime_config and widen what a `use: ref:` child is
        # allowed without the user's own `--allow-capabilities` (#275).
        runtime_config[CAPABILITY_ALLOW_KEY] = sorted(granted.allowed)
        # A run always starts at the top of its own call stack and at
        # decomposition depth 0: the blanket strip above already dropped
        # any user-supplied `_use_call_stack`/`_decomposition_depth`, so
        # `use`'s cycle guard (core.use.UseRuntime) and decomposition's
        # depth ceiling (core.decompose), which both read these straight
        # out of this shared dict, see only what this run itself appends --
        # never a value that could fake or hide a `use` cycle, or skip
        # decomposition by claiming the ceiling is already reached.
        # `_decomposition_planner_path` reaches `runtime_config` only
        # through `req.decomposition_planner_path` -- never through config,
        # a profile or a document's `runtime:` block, however trusted,
        # which could otherwise point it at an arbitrary file.
        if req.decomposition_planner_path is not None:
            runtime_config["_decomposition_planner_path"] = str(
                req.decomposition_planner_path
            )
        if req.leaves_no_trace:
            effective = replace(effective, plugins=[], record_to=NO_RECORDERS)
        else:
            persistence = build_persistence_backend(effective.runtime)
        plugins, plugin_events = _initialize_plugins(
            effective.plugins,
            effective.record_to.entries,
            cfg=cfg,
            document=req.orchestration_path,
            warnings=warnings,
            # A check before the first step says it, and then there is no run.
            says_what_is_wrong=req.skip_preflight or req.dry_run or req.config is None,
        )
        plugins_loaded = True

        loaded_from_persistence = False
        if (
            persistence is not None
            and req.initial_state is None
            and req.state_path is None
        ):
            try:
                persisted = persistence.load_latest_state(
                    orchestration_path=str(req.orchestration_path)
                )
                if isinstance(persisted, dict):
                    # Lift-on-hydrate: pre-namespace snapshots get their
                    # bare root keys moved under `input` (logged once).
                    hydrated = link_last_refs(
                        migrate_legacy_state(deepcopy(persisted))
                    )
                    if profile is not None and profile.inputs:
                        # Profile inputs stay the lowest layer: they fill
                        # keys the persisted snapshot doesn't carry rather
                        # than overwriting resumed values.
                        input_ns = hydrated.setdefault("input", {})
                        if isinstance(input_ns, dict):
                            for key, value in profile.inputs.items():
                                input_ns.setdefault(key, value)
                    state = hydrated
                    loaded_from_persistence = True
            except Exception as e:
                state.setdefault("runtime", {})
                state["runtime"]["persistence"] = {
                    "enabled": True,
                    "status": "load_failed",
                    "error": str(e),
                }
                raise RuntimeError(f"Failed to load persisted state: {e}") from e

        saved_runtime = state.get("runtime") if req.resume else None
        runtime_config[LIBRARY_PINS_KEY] = LibraryPins(
            saved_runtime.get(LIBRARY_REFS_KEY) if isinstance(saved_runtime, dict) else None
        )

        # Top-level `interface.inputs`: the same required/type contract
        # `use:` children get, enforced here once so every surface that
        # reaches `run()` (cof run, the SDK, REST, MCP, the scheduler)
        # behaves the same way. Fills in declared `default:`s and coerces
        # declared-typed `-e`/`--state` string values before anything runs.
        input_ns = state.get("input")
        if not isinstance(input_ns, dict):
            input_ns = {}
            state["input"] = input_ns
        check_interface_inputs(
            orch.get("interface") if isinstance(orch, dict) else None,
            input_ns,
            label="",
        )

        # Run label (#752): rendered once, here, now that `input_ns` holds
        # its final resolved values (declared `default:`s applied, `-e`/
        # `--state` overrides merged, and — for `--resume` — the resumed
        # run's own inputs). `--label` is literal text and always wins over
        # the document's own; otherwise the document's top-level `name:`
        # template (#908) renders against `{"input": ...}` only — nothing has run
        # yet. A render failure warns once (`core.label`) and the run
        # continues with no label; either way the result passes through
        # the same cleaning before it reaches `--events`/`runtime.last_run`.
        if req.label_override is not None:
            run_label = _clean_label(req.label_override) or None
        else:
            run_label, label_warning = render_document_label(
                orch.get("name") if isinstance(orch, dict) else None,
                {"input": input_ns},
            )
            if label_warning is not None:
                warnings.append(label_warning)

        state.setdefault("runtime", {})
        run_id = str(uuid4())
        tell_programs(run_id)
        # Assigned here, immediately, rather than right before execution:
        # `on_run_start` plugins and preflight both run before that point, and
        # see the state. A new run that only begins with a saved state
        # (`--state`/persistence) gets new ones. One that goes on in an
        # earlier run keeps its: the steps it reuses can have named files by
        # them. So `_run_id` isn't always this run's id, which is in
        # `runtime.last_run.run_id`.
        goes_on = req.resume or req.from_path is not None or bool(req.set_values)
        timestamp = datetime.now(timezone.utc).strftime("%Y%m%d_%H%M%S")
        for key, new in (("_run_id", run_id), ("_timestamp", timestamp)):
            if not (goes_on and isinstance(state.get(key), str)):
                state[key] = new
        try:
            from ..core.prompt_compose import document_content_digest
            from .library_sources import confinement_root_for_document

            # Same confinement root `compile_orchestration` below resolves
            # for this document (#407). A document can read this one, so it
            # isn't the digest that its consent is recorded under.
            document_hash = document_content_digest(
                document,
                orch,
                confinement_root=confinement_root_for_document(
                    req.orchestration_path,
                    document_folder(req.orchestration_path),
                    library_registry=library_registry,
                    is_cache_path=document_is_cache_path,
                    remote_library_source=gate_whole_document,
                ),
                file_cache=file_cache,
            )
        except OSError:
            # The document check above already loaded this same file; an
            # unreadable path would have failed there first. Still, a race
            # (the file vanished between then and now) shouldn't block a run
            # over a hash that only matters for a *future* --resume.
            document_hash = None
        started_at = _now_iso()
        try_since: str | None = None
        if req.goes_on_with is not None:
            try_since = str(req.goes_on_with.data.get("try_since") or "")
        earlier = state["runtime"].get("last_run")
        earlier = earlier if isinstance(earlier, dict) else {}
        earlier_run_id = earlier.get("run_id")
        first_started_at = None
        if goes_on:
            # `created_at` says of a node if the run has written it, or had begun with it.
            first_started_at = earlier.get("first_started_at") or earlier.get("started_at")
            first_started_at = first_started_at if isinstance(first_started_at, str) else None
        state["runtime"]["last_run"] = {
            "run_id": run_id,
            "orchestration_path": str(req.orchestration_path),
            **({"text_path": str(req.text.read_from)} if req.text is not None else {}),
            "document_hash": document_hash,
            "dry_run": req.dry_run,
            "validate_only": req.validate_only,
            "verbose": req.verbose,
            "started_at": started_at,
            "completed_at": None,
        }
        if first_started_at is not None:
            state["runtime"]["last_run"]["first_started_at"] = first_started_at
        if run_label:
            # Absent entirely with no label, so an existing --out/state file
            # with no `name:`/`--label` is byte-for-byte unchanged (#752).
            state["runtime"]["last_run"]["label"] = run_label

        # Redact credential-bearing fields before embedding in state, since
        # state is serialized to --out, --json, --live-state, and last-run.json.
        # Live adapter calls keep using the un-redacted `effective.runtime`.
        # The concurrency limiter rides the same dict purely for in-process
        # plumbing (see core.concurrency) and, unlike every other private key
        # already in here, isn't JSON-serializable at all — dropped before
        # this snapshot, never before a live call reads `effective.runtime`.
        # A document's templates can read `runtime`, and the host's settings
        # hold more than redaction can know (an MCP server's address with its
        # key in the path): a limited one from a library finds only the keys
        # it may set.
        _hides_settings = gate_whole_document and not cfg.trust_orchestration_runtime
        _snapshot_runtime = {
            k: v
            for k, v in effective.runtime.items()
            if k
            not in (
                _CONCURRENCY_LIMITER_KEY,
                APPROVED_FILES_KEY,
                UNCHOSEN_MODEL_KEY,
                LIBRARY_PINS_KEY,
                DOCUMENT_PATH_KEY,
                CONFIG_DEFAULT_MODEL_KEY,
            )
            and (not _hides_settings or k in ORCHESTRATION_RUNTIME_KEYS)
        }
        state["runtime"]["effective_settings"] = {
            "model": effective.model,
            "adapter": effective.adapter,
            "out": (REDACTED if _hides_settings else str(effective.out)) if effective.out else None,
            "plugins": effective.plugins,
            "runtime": redact(_snapshot_runtime),
            "sources": effective.sources,
        }
        if profile is not None:
            content = redact(profile.raw)
            if _hides_settings:
                # Where the user saves runs, with what a database is opened
                # with. Marked, so that `--profile-from-state` says why it
                # can't use this record.
                content.update({key: REDACTED for key in HOST_KEYS if key in content})
            state["runtime"]["effective_settings"]["profile"] = {
                "name": profile.name,
                "content": content,
            }
        if req.shared_library_metadata is not None:
            state["runtime"]["shared_library"] = req.shared_library_metadata
        state["runtime"]["plugins"] = {
            "contract_version": PLUGIN_CONTRACT_VERSION,
            "configured": [
                *effective.plugins,
                *(entry.label for entry in effective.record_to.entries),
            ],
            "loaded": [getattr(p, "name", type(p).__name__) for p in plugins],
            "events": plugin_events,
        }
        if persistence is not None:
            state["runtime"]["persistence"] = {
                "enabled": True,
                "status": "ready",
                "error": None,
                "loaded_from_persistence": loaded_from_persistence,
                "persisted": False,
                "run_id": run_id,
                **(
                    {"backend": persistence.describe().get("backend")}
                    if _hides_settings
                    else persistence.describe()
                ),
            }

        if not req.validate_only:
            plugins_started = True
            start_events = invoke_plugins(
                plugins=plugins,
                hook_name="on_run_start",
                state=state,
                context=PluginContext(
                    run_id=run_id,
                    orchestration_path=req.orchestration_path,
                    dry_run=req.dry_run,
                    validate_only=req.validate_only,
                    runtime_config=effective.runtime,
                    environment=cfg.environment,
                    label=run_label,
                ),
            )
            state["runtime"]["plugins"]["events"].extend(start_events)

        from ..core.document_rules import prove_rules, rule_errors

        # The structural gate `cof check` applies, then compile YAML -> core
        # definitions, both before adapter/model initialization and before
        # any effect: a document `validate` rejects never reaches its first
        # effect, and fails here like a compile error (run-failure hooks see it).
        document_errors = structural_errors(orch) or rule_errors(
            orch,
            root_path=document,
            runtime=runtime_config,
            came_in=came_in,
            registry=library_registry,
            file_cache=file_cache,
        )
        if document_errors:
            raise ValueError(
                "Orchestration validation failed:\n"
                + "\n".join(f"  - {error}" for error in document_errors)
            )
        from ..core.prompt_compose import EFFECT_NAMES_RUNTIME_KEY as _EFFECT_NAMES_KEY
        from ..core.prompt_compose import RUNTIME_CONFIG_KEY as _PROMPTS_KEY
        from .library_sources import confinement_root_for_document

        _document_dir = document_folder(req.orchestration_path)
        _confinement_root = confinement_root_for_document(
            req.orchestration_path,
            _document_dir,
            library_registry=library_registry,
            is_cache_path=document_is_cache_path,
            remote_library_source=gate_whole_document,
        )
        if came_in is not None:
            from ..capability_gate import LIBRARY_ROOT_KEY

            runtime_config[LIBRARY_ROOT_KEY] = str(came_in)
        root_def = compile_orchestration(
            orch=orch,
            root_name="prime",
            document_dir=_document_dir,
            confinement_root=_confinement_root,
            # The same trust the document's `runtime:` block gets: a document
            # run by path can name any `within` for a prompt's
            # `file: {from: ...}`; a limited one stays inside its project.
            trusted=document_trust_document or cfg.trust_orchestration_runtime,
            # The same single on-disk read the consent gate and
            # `document_hash` above already used (#405).
            file_cache=file_cache,
        )
        runtime_config[_PROMPTS_KEY] = root_def.prompts
        runtime_config[_EFFECT_NAMES_KEY] = root_def.effect_names

        group_errors = unknown_concurrency_group_errors(
            root_def, concurrency_limiter.group_names
        )
        if group_errors:
            raise ValueError(
                "Orchestration validation failed:\n"
                + "\n".join(f"  - {error}" for error in group_errors)
            )

        # A `use:` cycle is otherwise only caught mid-execution (core/use.py);
        # `validate()`/`cof check` already reject it here, so `validate_only`
        # must too rather than returning ok for a document `cof check` rejects.
        from ..core.cycle_check import detect_cycles

        cycle = detect_cycles(
            orch,
            root_path=document,
            runtime=effective.runtime,
            came_in=came_in,
            file_cache=file_cache,
        )
        if cycle is not None:
            raise ValueError(f"Cycle: {' → '.join(cycle)}")

        if profile is not None and profile.effects:
            effect_overrides = {
                path: {
                    k: v
                    for k, v in override.items()
                    if k in ("model", "provider", "enabled", "routing")
                }
                for path, override in profile.effects.items()
            }
            if req.routing_override is False:
                # A run-level `--no-routing` outranks a profile's per-effect
                # `routing` pin/opt-out: routing is off for this run, full
                # stop, so a pin naming a band is dropped here rather than
                # reaching the compiled definition and quietly reactivating
                # routing for one effect. (An opt-out — `routing: false` — is
                # already equivalent to "off", so dropping it changes nothing.)
                for override in effect_overrides.values():
                    override.pop("routing", None)
            effect_overrides = {
                path: override for path, override in effect_overrides.items() if override
            }
            if effect_overrides:
                root_def, _ = apply_effect_overrides(
                    root_def, effect_overrides, profile_name=profile.name
                )

        is_left_out = partial(_is_left_out, profile.effects if profile is not None else {})
        param_findings = tool_param_findings(orch, is_left_out=is_left_out)
        if param_findings.errors:
            raise ValueError(
                "Orchestration validation failed:\n"
                + "\n".join(f"  - {error}" for error in param_findings.errors)
            )
        misspelled = misspelled_params_of_used_documents(
            orch,
            root_path=document,
            runtime=effective.runtime,
            came_in=came_in,
            file_cache=file_cache,
            is_left_out=is_left_out,
        )
        if not req.validate_only:
            # A tool ignores it, so the run goes on with something else than
            # what was meant: worth to be known before it is done (#1267).
            misspelled = [
                *misspelled_params(param_findings.warnings),
                *old_tool_names(orch, is_left_out=is_left_out),
                *misspelled,
            ]
        # The profile may have switched steps off, so they are proven as it runs them.
        proven = prove_rules(
            {} if req.rules_are_proven else orch,
            root_def,
            root_path=document,
            runtime=effective.runtime,
            came_in=came_in,
            registry=library_registry,
            file_cache=file_cache,
        )
        label = place_of(req.orchestration_path).name
        if proven.broken:
            raise ValueError(
                "Orchestration validation failed:\n"
                + "\n".join(f"  - {each.finding(label)}" for each in proven.broken)
            )
        undecided = [each.finding(label) for each in proven.undecided]
        misspelled = [*misspelled, *undecided]
        if not req.validate_only and req.on_warning is not None:
            for name in misspelled:
                req.on_warning(name)
        warnings.extend(misspelled)

        # The root document is the first "enclosing document" a nested
        # use/reflector effect's generated child is judged against (#772).
        # Walked off the compiled, profile-overridden `root_def` -- after
        # any `provider:` override above already applied -- the same
        # compiled-tree semantics electricity's own
        # `static_tool_providers_from_op` uses (rule 9), not the raw,
        # pre-override `orch` dict.
        from ..generated_doc import (
            GENERATED_DOCUMENT_IS_GENERATED_KEY as _DOC_IS_GENERATED_KEY,
        )
        from ..generated_doc import (
            GENERATED_DOCUMENT_PROVIDERS_KEY as _DOC_PROVIDERS_KEY,
        )
        from ..generated_doc import (
            GENERATED_DOCUMENT_SHELL_COMMANDS_KEY as _DOC_SHELL_KEY,
        )
        from ..generated_doc import host_shell_pin as _shell_host_pin
        from ..generated_doc import (
            resolved_shell_allowlist as _resolved_shell_allowlist,
        )
        from ..generated_doc import (
            static_shell_allowed_commands_from_definitions as _static_shell_commands_from_definitions,
        )
        from ..generated_doc import (
            static_tool_providers_from_definitions as _static_tool_providers_from_definitions,
        )

        runtime_config[_DOC_IS_GENERATED_KEY] = False
        runtime_config[_DOC_PROVIDERS_KEY] = sorted(
            _static_tool_providers_from_definitions(root_def)
        )
        runtime_config[_DOC_SHELL_KEY] = sorted(
            _resolved_shell_allowlist(
                _static_shell_commands_from_definitions(root_def),
                host_pin=_shell_host_pin(runtime_config),
            )
        )

        if req.stand_ins is not None:
            runtime_config[STAND_INS_KEY] = req.stand_ins
            root_def = with_stand_ins(root_def, runtime_config)

        adapter: Adapter
        timeout_seconds: int | None = None
        # Resolve the adapter/model *names* first; the actual adapter object
        # (the factory call that raises on an unknown name) isn't built until
        # after preflight below, so an unknown default adapter fails with
        # preflight's structured message, not the factory's raw ValueError
        # (#235).
        #
        # Before `validate_only` can return, only a *name* is needed (for the
        # image-asset warning below) — `cof check`/`validate_orchestration`
        # never require a resolved adapter to say ok, so this stays as lenient
        # as `effective.adapter` itself; the strict "no adapter resolved"
        # error (`_require_resolved_settings`) is deferred past the
        # `validate_only` return, right before the adapter is actually built.
        needs_real_adapter = _has_prompt_effects(root_def)
        if needs_real_adapter:
            if req.adapter is not None:
                # Caller supplied a fully-constructed adapter (e.g. circuitry-mcp
                # injecting a HostClaudeAdapter wired to per-prompt queues).
                # Skip factory dispatch but still resolve a model — the adapter
                # may pin its own, in which case effective.model can be empty.
                resolved_adapter = req.adapter.name
                resolved_model = effective.model or ""
            else:
                resolved_adapter = effective.adapter or ""
                resolved_model = effective.model or ""
        else:
            resolved_adapter = "_noop"
            resolved_model = effective.model or ""

        until: StopAfter | None = None
        rewound: Rewound | None = None
        load_child = child_loader(runtime_config, state)
        if goes_on:
            saved_root = state.get(root_def.name)
            drop_bad_writes(saved_root)
            forget_dry_run(saved_root, earlier, takes_back=req.resume)
        if not req.validate_only and (req.from_path is not None or req.set_values):
            rewound = rewind(
                root_def,
                {root_def.name: state.get(root_def.name)},
                from_path=req.from_path,
                set_values=req.set_values,
                load_child=load_child,
                now=_now_iso(),
            )
            library_refs = kept_library_refs(
                state["runtime"].pop(LIBRARY_REFS_KEY, None) or [],
                state.get(root_def.name),
                rewound.state[root_def.name],
            )
            runtime_config[LIBRARY_PINS_KEY] = LibraryPins(library_refs)
            state[root_def.name] = rewound.state[root_def.name]
        if not req.validate_only and req.until_path is not None:
            problem = until_error(
                root_def,
                req.until_path,
                cursor=rewound.cursor if rewound is not None else (),
                from_path=req.from_path or (req.set_values[0][0] if req.set_values else None),
                state=state if try_since is None else as_finished(state, try_since),
                    resume=req.resume,
                    load_child=load_child,
            )
            if problem is not None:
                raise RewindError(problem)
            until = StopAfter(
                req.until_path,
                already_set=req.from_path is None
                and any(path == req.until_path for path, _value in req.set_values),
            )
        if rewound is not None:
            warnings.extend(rewound.notes)
            state["runtime"]["last_run"]["from"] = {
                "run_id": earlier_run_id,
                "step": req.from_path or req.set_values[0][0],
                "edited": [path for path, _value in req.set_values],
            }
            state["runtime"]["last_run"]["reused"] = rewound.reused

        #: Of the environment: a run that goes on with this one needs those that are set now.
        needed_variables: set[str] = set()
        # Preflight (Story 1). Resolved but before the run-default adapter is
        # actually built, before any LLM / tool effect runs. ``--skip-preflight``
        # opts out for advanced use; ``--dry-run`` also skips it since the
        # whole point of dry-run is to avoid touching the world. Only runs
        # when a config was supplied (programmatic callers without a config
        # keep default-open behavior). When the caller injected an adapter via
        # RunRequest.adapter we trust them for *that* check only — the adapter
        # may not be buildable from config (host_claude) — but tool and
        # library-ref preflight still run; an injected adapter is not a
        # license to skip everything else (#265 part 4).
        if not req.skip_preflight and not req.dry_run and req.config is not None:
            runtime_for_preflight = preflight_runtime(req.config.runtime, effective.runtime)
            switched_off = {
                path
                for path, override in (profile.effects if profile is not None else {}).items()
                if override.get("enabled") is False
            }
            rest = still_runs(orch, rewound.cursor) if rewound is not None else None
            preflight_results = preflight(
                document,
                req.config,
                skip_adapter_check=req.adapter is not None,
                runtime=runtime_for_preflight,
                came_in=came_in,
                still_runs=without_disabled(orch if rest is None else rest, switched_off),
                file_cache=file_cache,
            )
            hard_results, soft_results = classify_preflight_results(
                document,
                preflight_results,
                runtime_for_preflight,
                file_cache=file_cache,
                run_adapter=resolved_adapter,
                still_runs=rest,
            )
            preflight_errors = format_preflight_errors(hard_results)
            if preflight_errors:
                raise RuntimeError(
                    "Preflight failed: "
                    + "; ".join(preflight_errors).removesuffix(".")
                    + ". Re-run with --skip-preflight to bypass."
                )
            warnings.extend(format_preflight_warnings(soft_results))
            needed_variables |= variables_of_adapters(
                document,
                preflight_results,
                runtime_for_preflight,
                file_cache=file_cache,
                run_adapter=resolved_adapter,
                still_runs=rest,
            )
            warnings.extend(
                image_asset_warnings(
                    orch,
                    default_adapter=resolved_adapter,
                    runtime_cfg=effective.runtime,
                )
            )

        if req.validate_only:
            # The same checks `cof check` / api.validate_orchestration run by
            # default have all already passed above — structural check,
            # compile, preflight — plus the same lint warnings; stop here
            # instead of building the adapter or dispatching any effect
            # (#302).
            from ..core.lint import lint_orchestration, prompt_file_warnings
            from ..core.prompt_compose import tree_sibling_warnings

            warnings.extend(lint_orchestration(orch))
            warnings.extend(unknown_key_warnings(orch))
            warnings.extend(param_findings.warnings)
            warnings.extend(
                tree_sibling_warnings(
                    orch,
                    document_dir=_document_dir,
                    confinement_root=_confinement_root,
                    file_cache=file_cache,
                    declared=root_def.prompts,
                )
            )
            warnings.extend(
                prompt_file_warnings(
                    orch,
                    document_dir=_document_dir,
                    confinement_root=_confinement_root,
                    file_cache=file_cache,
                )
            )
            state["runtime"]["last_run"]["completed_at"] = _now_iso()
            return RunResult(ok=True, state=state, warnings=warnings, began=False)

        lines = None if req.no_ask or req.dry_run else stdin_lines()
        if not req.no_ask and not req.dry_run:
            # A run that a step of another one has started ends with that one.
            within = os.environ.get(RUN_ID)
            # What had ended before this doesn't count as done for a run that goes on
            # with this one: it is from the state that this one only began with.
            if req.goes_on_with is not None:
                done_since = req.goes_on_with.data.get("done_since")
            else:
                done_since = None if goes_on else started_at
            if not within:
                kept_state = KeptState(lock=store_lock, on_failure=warnings.append)
            questions_folder = QuestionsOfRun(
                run_id,
                lambda: {
                    "document": str(req.orchestration_path),
                    "document_hash": document_hash,
                    "name": root_def.name,
                    **({"label": run_label} if run_label else {}),
                    "engine": "cof",
                    "version": resolve_version(),
                    "cwd": os.path.abspath(os.curdir),
                    "started_at": started_at,
                    **({"done_since": done_since} if done_since else {}),
                    # What had failed before this is from an earlier try (`--resume`).
                    "try_since": started_at if try_since is None else try_since,
                    **({"within": within} if within else {}),
                    **variables_in_run_json(needed_variables),
                    **allowed_in_run_json(granted.allowed, granted.documents),
                    "arguments": dict(req.arguments or {}),
                },
                kept=kept_state,
            )
            people = People(
                questions_folder,
                document=req.orchestration_path.name,
                paused=totals_accumulator.paused,
                terminal=own_terminal(),
                on_ask=lambda path, countdown_ms: (
                    None if event_log is None else event_log.on_ask(path, countdown_ms)
                ),
                on_warning=warnings.append,
            )
        answers = Answers(req.answers, no_ask=req.no_ask, lines=lines, people=people)
        if req.goes_on_with is not None:
            answers.go_on_from(state, root_def.name or "prime", since=try_since or "")
        if not req.dry_run:
            overrides = profile.effects if profile is not None else {}
            questions_in = partial(
                questions_of,
                root_name=root_def.name,
                root_path=document,
                came_in=came_in,
                runtime=effective.runtime,
                providers={
                    path: own["provider"] for path, own in overrides.items() if own.get("provider")
                },
            )
            questions = questions_in(orch)
            needed_variables |= variables_for_secrets(questions, effective.runtime or {})
            if not questions.is_empty:
                empty_program_stdin()
            keeps_state = kept_state is not None and (
                req.goes_on_with is not None or not questions.is_empty or questions.has_unseen
            )
            problem = unknown_answer(questions, answers) if answers.given else None
            if problem is None and answers.no_ask:
                switched_off = {
                    path for path, own in overrides.items() if own.get("enabled") is False
                }
                rest = orch if rewound is None else still_runs(orch, rewound.cursor)
                left = questions_in(without_disabled(rest, switched_off))
                if req.stand_ins is not None:
                    # The others don't begin.
                    left.asked = [each for each in left.asked if req.stand_ins.lets_run(each.shown)]
                problem, warning = without_answer(
                    left,
                    answers,
                    finished=state if req.resume else {},
                    since=try_since,
                )
                if warning is not None:
                    warnings.append(warning)
            if problem is not None:
                raise ValueError(problem)

        if needs_real_adapter:
            if req.adapter is not None:
                adapter = req.adapter
            else:
                # The strict "no adapter resolved" check, deferred from
                # above so `validate_only` isn't rejected for a document
                # `cof check` accepts (neither requires one to say ok).
                resolved_adapter, resolved_model = _require_resolved_settings(
                    effective=effective, orchestration_path=req.orchestration_path
                )
                # `--adapter` and the config's `default_adapter` resolve
                # here, after the document check and preflight — gate them
                # at the build.
                require_adapter(resolved_adapter, cfg.enabled_adapters)
                adapter = build_adapter(
                    adapter_name=resolved_adapter, runtime=effective.runtime or {}
                )
            timeout_seconds = configured_timeout_seconds(resolved_adapter, effective.runtime)
        else:
            adapter = _NoOpAdapter()

        # Execute using core runtime against Store
        callbacks: list[Callable[[dict[str, Any]], None]] = []
        if req.live_state_path is not None:
            live_mirror = LiveStateMirror(req.live_state_path, store_lock=store_lock)
            callbacks.append(live_mirror)
        if kept_state is not None and keeps_state:
            callbacks.append(kept_state.on_write)
        if req.events_path is not None:
            event_log = EventLog(req.events_path)
            event_log.run_start(
                run_id=run_id,
                orchestration=req.orchestration_path.name,
                label=run_label,
                config=req.config_path.name if req.config_path is not None else None,
            )
        if rewound is not None and event_log is not None:
            event_log.reused(
                state["runtime"]["last_run"]["from"], rewound.reused
            )
        if req.state_observer is not None:
            callbacks.append(req.state_observer)

        on_write: Callable[[dict[str, Any]], None] | None
        if not callbacks:
            on_write = None
        elif len(callbacks) == 1:
            on_write = callbacks[0]
        else:
            def on_write(s: dict[str, Any]) -> None:
                for cb in callbacks:
                    cb(s)

        if on_write is not None:
            # Write initial snapshot so watchers see the pending state
            on_write(state)

        # Story 2: per-effect lifecycle hooks. ``on_effect_start`` fires
        # before an effect dispatches, ``on_effect_complete`` once its
        # node["value"] is finalized; both are skipped silently for plugins
        # that don't implement them. ``req.effect_start_observer`` /
        # ``req.effect_observer`` ride the same hooks, which is how a live UI
        # learns an effect started or landed without diffing whole state
        # snapshots.
        start_observers: list[Callable[[str, dict[str, Any]], None]] = []
        effect_observers: list[Callable[[str, dict[str, Any]], None]] = [
            totals_accumulator.observe
        ]
        if effective.limits and not req.dry_run:
            limit_watch = LimitWatch(
                effective.limits, started=_run_t0, spent=totals_accumulator
            )
            effect_observers.append(
                _limit_observer(limit_watch, effective.limits, warnings)
            )
        dispatch_observers: list[Callable[[str, int, int], None]] = []
        report_observers: list[Callable[[str, str, str, Any], None]] = []
        progress_observers: list[Callable[[str, dict[str, Any]], None]] = []
        if people is not None:
            start_observers.append(totals_accumulator.paused.on_start)
            effect_observers.append(totals_accumulator.paused.on_complete)
        if until is not None:
            start_observers.append(until.observe_start)
            effect_observers.append(until.observe)
            report_observers.append(until.observe_report)
        if event_log is not None:
            start_observers.append(event_log.on_start)
            effect_observers.append(event_log.on_complete)
            dispatch_observers.append(event_log.on_dispatch)
            report_observers.append(event_log.on_report)
            progress_observers.append(event_log.on_progress)
        if req.concurrent_dispatch_observer is not None:
            dispatch_observers.append(req.concurrent_dispatch_observer)
        if plugins:
            _plugin_ctx = PluginContext(
                run_id=run_id,
                orchestration_path=req.orchestration_path,
                dry_run=req.dry_run,
                validate_only=req.validate_only,
                runtime_config=effective.runtime,
                environment=cfg.environment,
                label=run_label,
            )
            run_thread = threading.get_ident()

            def _state_at(path: str) -> dict[str, Any]:
                """The state for what a plugin is told at *path*. In a branch, others run."""
                if threading.get_ident() == run_thread:
                    return state
                return SeenFromBranches(store_lock, path).now(state)

            def _notify_plugins_start(
                effect_path: str, effect_node: dict[str, Any]
            ) -> None:
                invoke_plugins(
                    plugins=plugins,
                    hook_name="on_effect_start",
                    state=_state_at(effect_path),
                    context=_plugin_ctx,
                    effect_path=effect_path,
                    effect_node=effect_node,
                )

            def _notify_plugins(
                effect_path: str, effect_result: dict[str, Any]
            ) -> None:
                invoke_plugins(
                    plugins=plugins,
                    hook_name="on_effect_complete",
                    state=_state_at(effect_path),
                    context=_plugin_ctx,
                    effect_path=effect_path,
                    effect_result=effect_result,
                )

            def _notify_plugins_report(
                path: str, level: str, message: str, data: Any
            ) -> None:
                invoke_plugins(
                    plugins=plugins,
                    hook_name="on_report",
                    state=_state_at(path),
                    context=_plugin_ctx,
                    report=build_report_payload(
                        path=path, level=level, message=message, data=data
                    ),
                )

            start_observers.append(_notify_plugins_start)
            effect_observers.append(_notify_plugins)
            report_observers.append(_notify_plugins_report)
        if req.effect_start_observer is not None:
            start_observers.append(req.effect_start_observer)
        if req.effect_observer is not None:
            effect_observers.append(req.effect_observer)
        if req.report_observer is not None:
            report_observers.append(req.report_observer)
        if req.decompose_out is not None:
            from .decompose_out import make_decompose_out_observer

            effect_observers.append(
                make_decompose_out_observer(req.decompose_out, run_id)
            )

        if req.goes_on_with is not None and questions_folder is not None:
            # As late as this: what fails before leaves the paused run as it was.
            questions_folder.take_over(req.goes_on_with)
            state["runtime"]["last_run"]["continues"] = req.goes_on_with.data["run_id"]

        store = Store(
            state,
            on_write=on_write,
            effect_complete=_compose_effect_observers(effect_observers),
            effect_start=_compose_effect_observers(start_observers),
            concurrent_dispatch=_compose_dispatch_observers(dispatch_observers),
            branch_settled=req.branch_settled_observer,
            report=_compose_report_observers(report_observers),
            progress=_compose_progress_observers(progress_observers),
            decision=None if event_log is None else event_log.on_decision,
            open_instance_id=None if event_log is None else event_log.current_instance,
            pass_started=None if event_log is None else event_log.on_pass,
            take_answer=answers.take,
            ask_begins=answers.step_begins,
            _lock=store_lock,
        )

        if until is not None:
            runtime_config[STOP_AFTER_KEY] = until
        runtime_config[INNER_DOCUMENTS_KEY] = totals_accumulator.documents
        if try_since is not None:
            runtime_config[AFTER_RESTART_KEY] = try_since
        if first_started_at is not None:
            runtime_config[FIRST_STARTED_KEY] = first_started_at
        runtime = DynamicRuntime(
            root_def,
            adapter=adapter,
            model=resolved_model,
            # The one thing the runtime cannot work out for itself: whether
            # `resolved_model` was pinned with `--model`/a profile or merely
            # inherited from the orchestration or config. The complexity
            # router defers to the first and overrides the second.
            model_locked=effective.model_locked,
            runtime_config=runtime_config,
            dry_run=req.dry_run,
            timeout_seconds=timeout_seconds,
            verbose=req.verbose,
            resume=Cursor(rewound.cursor) if rewound is not None else req.resume,
            progress_display=req.show_loop_progress,
        )
        began = True
        try:
            with _within_limits(limit_watch):
                runtime.execute(store=store)
        except RunStopped:
            assert until is not None
            state["runtime"]["last_run"]["stopped_after"] = until.path
        else:
            if until is not None and until.reached:
                state["runtime"]["last_run"]["stopped_after"] = until.path
            elif until is not None:
                warnings.append(
                    f"--until {until.path}: the run never got to this step, so it "
                    "ran to its end."
                )

        if req.resume:
            runs_always = region_effect_names(root_def.finally_effects)
            # A step of the same name in the body is one that can be left to do.
            runs_always -= region_effect_names(root_def.effects)
            warnings.extend(
                nothing_to_do(state.get(root_def.name), began=started_at, runs_always=runs_always)
            )
        if goes_on:
            warnings.extend(_changed_since(state, root_def.name, effective.runtime, came_in))
        _record_library_pins(state, runtime_config, warnings)
        state["runtime"]["last_run"]["completed_at"] = _now_iso()
        state["runtime"]["last_run"]["totals"] = totals_accumulator.totals(
            wall_time_s=time.monotonic() - _run_t0
        )

        success_events = invoke_plugins(
            plugins=plugins,
            hook_name="on_run_success",
            state=state,
            context=PluginContext(
                run_id=run_id,
                orchestration_path=req.orchestration_path,
                dry_run=req.dry_run,
                validate_only=req.validate_only,
                runtime_config=effective.runtime,
                environment=cfg.environment,
                label=run_label,
            ),
        )
        state["runtime"]["plugins"]["events"].extend(success_events)

        # The next run would begin with the empty values of a dry one.
        if persistence is not None and not req.dry_run:
            try:
                persistence.save_run_snapshot(
                    orchestration_path=str(req.orchestration_path),
                    run_id=run_id,
                    ok=True,
                    error=None,
                    # Each loop's `last` as a sibling reference, not a full
                    # copy of its final pass (#236, mirroring `--out`); the
                    # load side above already relinks it back.
                    state=compact_last_aliases(state),
                )
                state["runtime"]["persistence"]["status"] = "persisted"
                state["runtime"]["persistence"]["persisted"] = True
            except Exception as e:
                state["runtime"]["persistence"]["status"] = "save_failed"
                state["runtime"]["persistence"]["error"] = str(e)
                raise RuntimeError(f"Failed to persist runtime state: {e}") from e

        result = RunResult(
            ok=True,
            state=state,
            warnings=warnings,
            out_path=resolved_out,
            declared_outputs=_declared_outputs(orch),
            cleanup_effects=_cleanup_effects(orch),
            reused_steps=rewound.steps if rewound is not None else [],
            effects_ran=totals_accumulator.effects_ran,
            effects_reused=rewound.effects if rewound is not None else 0,
        )
        return result

    except (Exception, KeyboardInterrupt, RunCancelledBySignal, ChildChangedError) as e:
        # Ctrl-C/SIGINT during a long effect dispatch reaches here exactly
        # like any other failure (KeyboardInterrupt isn't an Exception
        # subclass, hence the explicit tuple): the same cleanup records
        # what finished, writes the usual failure snapshot/--out, and the
        # error below just says why, so an interrupted run is resumable
        # the same way a crashed one is (#270 F6). A SIGTERM mid-run (#338)
        # arrives here the same way, as `SigTermInterrupt` — a
        # `KeyboardInterrupt` subclass the CLI's own `sigterm_as_interrupt`
        # raises in place of the interpreter's default (process-killing,
        # state-losing) SIGTERM handling — so `interrupted` still covers it,
        # and `sigterm` lets the caller tell the two apart for the exit code.
        # A cancelled run (#356) can instead surface here as `RunCancelledBySignal`
        # — a tree-flow branch's own worker thread noticing the run was
        # cancelled (a retry backoff, a concurrency-slot wait) before the
        # main thread's own blocked wait got interrupted by the signal
        # itself; `interrupted`/`sigterm` read the signal that actually
        # caused it from the shared `CancellationToken` either way.
        limit = (
            limit_watch.reached
            if limit_watch is not None
            and isinstance(e, (RunLimitInterrupt, RunCancelledBySignal))
            and get_token().signum is None
            else None
        )
        interrupted = limit is None and isinstance(
            e, (KeyboardInterrupt, RunCancelledBySignal)
        )
        sigterm = isinstance(e, SigTermInterrupt) or (
            isinstance(e, (RunCancelledBySignal, RunLimitInterrupt))
            and get_token().signum == signal.SIGTERM
        )
        sighup = isinstance(e, SigHupInterrupt) or (
            isinstance(e, (RunCancelledBySignal, RunLimitInterrupt))
            and _SIGHUP is not None
            and get_token().signum == _SIGHUP
        )
        error_message = (
            "Interrupted (SIGTERM)"
            if sigterm
            else "Interrupted (SIGHUP)"
            if sighup
            else "Interrupted (Ctrl-C/SIGINT)"
            if interrupted
            else limit_watch.error() or ""
            if limit is not None and limit_watch is not None
            else str(e)
        )
        try:
            # Pins resolved before the failure still describe what this run
            # reached for — keep them for the post-mortem.
            _record_library_pins(state, runtime_config, warnings)
            if began and goes_on and not interrupted:
                warnings.extend(
                    _changed_since(state, root_def.name, effective.runtime, came_in)
                )
            if run_id is None:
                run_id = str(uuid4())
            # Written before on_run_failure runs (not after, as success's
            # on_run_success could previously assume) so a failure-hook
            # plugin sees the same totals a success-hook plugin would
            # (issue #331).
            last_run_node = state.setdefault("runtime", {}).setdefault("last_run", {})
            last_run_node["completed_at"] = _now_iso()
            last_run_node["totals"] = totals_accumulator.totals(
                wall_time_s=time.monotonic() - _run_t0
            )
            plugins_meta = state.setdefault("runtime", {}).setdefault("plugins", {})
            if isinstance(plugins_meta, dict):
                configured = plugins_meta.get("configured")
                if not isinstance(configured, list):
                    plugins_meta["configured"] = []
                loaded = plugins_meta.get("loaded")
                if not isinstance(loaded, list):
                    plugins_meta["loaded"] = []
                events = plugins_meta.get("events")
                if not isinstance(events, list):
                    plugins_meta["events"] = []
                failure_cfg = req.config or CircuitryConfig()
                if not (plugins_loaded or interrupted or req.validate_only):
                    # The run failed before it knew all its settings: the
                    # recorders of the config, not those of the document.
                    record_to = read_record_to(failure_cfg.runtime)
                    configured_plugins = each_once(failure_cfg.plugins, record_to)[0]
                    plugins, load_events = _initialize_plugins(
                        configured_plugins,
                        record_to.entries,
                        cfg=failure_cfg,
                        document=req.orchestration_path,
                        warnings=warnings,
                    )
                    plugins_meta["configured"] = [
                        *configured_plugins,
                        *(entry.label for entry in record_to.entries),
                    ]
                    plugins_meta["loaded"] = [
                        getattr(p, "name", type(p).__name__) for p in plugins
                    ]
                    plugins_meta["events"].extend(load_events)
                failure_context = PluginContext(
                    run_id=run_id,
                    orchestration_path=req.orchestration_path,
                    dry_run=req.dry_run,
                    validate_only=req.validate_only,
                    runtime_config=runtime_config or failure_cfg.runtime or {},
                    environment=failure_cfg.environment,
                    label=run_label,
                )
                if not (plugins_started or req.validate_only):
                    # A plugin reads its settings when the run starts, so a
                    # failure alone would find it without any.
                    plugins_meta["events"].extend(
                        invoke_plugins(
                            plugins=plugins,
                            hook_name="on_run_start",
                            state=state,
                            context=failure_context,
                        )
                    )
                failure_events = invoke_plugins(
                    plugins=plugins,
                    hook_name="on_run_failure",
                    state=state,
                    context=failure_context,
                    error=error_message,
                )
                plugins_meta["events"].extend(failure_events)
            persistence_node = state.setdefault("runtime", {}).get("persistence")
            if isinstance(persistence_node, dict):
                if not persistence_node.get("status"):
                    persistence_node["status"] = "failed"
                persistence_node["error"] = error_message
            already_broken = (
                isinstance(persistence_node, dict)
                and persistence_node.get("status") == "load_failed"
            )
            if (
                persistence is not None
                and not already_broken
                and not req.dry_run
            ):
                # A failed run is exactly the one `--resume <run-id>` most
                # needs to find — a snapshot that only ever saved on
                # success made run-id resume of a failed run impossible.
                # Skipped when this same run already failed to *load* from
                # this backend: it's demonstrably unreachable, so a second
                # call would only clobber that diagnosis with a less useful
                # "save_failed".
                try:
                    persistence.save_run_snapshot(
                        orchestration_path=str(req.orchestration_path),
                        run_id=run_id,
                        ok=False,
                        error=error_message,
                        state=state,
                    )
                    if isinstance(persistence_node, dict):
                        persistence_node["status"] = "persisted"
                        persistence_node["persisted"] = True
                except Exception as persist_exc:
                    if isinstance(persistence_node, dict):
                        persistence_node["status"] = "save_failed"
                        persistence_node["error"] = str(persist_exc)
        except Exception:
            logger.exception("Error during error-handling cleanup")
        result = RunResult(
            ok=False,
            state=state,
            warnings=warnings,
            error=error_message,
            out_path=resolved_out if began else None,
            began=began,
            interrupted=interrupted,
            sigterm=sigterm,
            sighup=sighup,
            limit=limit,
            effects_ran=totals_accumulator.effects_ran,
        )
        return result
    finally:
        if people is not None:
            people.close()
        # The final flush, success or failure: everything recorded after the
        # last effect included, so the mirror ends equal to --out. `warnings`
        # is the same list every already-built RunResult above holds, so
        # appending to it here still reaches whichever one is about to be
        # returned.
        if live_mirror is not None and live_mirror.close(state):
            warnings.append(
                f"Could not keep --live-state {req.live_state_path} in sync with "
                "the run; see the log for details."
            )
        # `run_end` goes out only after the live-state mirror's own final
        # write above, and only when `run()` actually reached a normal
        # return (not left `None` by some exception the `except` tuple
        # above doesn't catch) — a second SIGINT/SIGTERM never reaches
        # here at all (`cli.interrupts`'s `os._exit`), so that path
        # correctly never gets a `run_end` either (#419).
        if event_log is not None:
            if result is not None:
                event_log.run_end(
                    ok=result.ok,
                    error=result.error,
                    signal=(
                        "SIGTERM"
                        if result.sigterm
                        else "SIGHUP"
                        if result.sighup
                        else "SIGINT"
                        if result.interrupted
                        else None
                    ),
                    limit=result.limit,
                )
            if event_log.close():
                warnings.append(
                    f"Could not keep --events {req.events_path} in sync with "
                    "the run; see the log for details."
                )


@contextmanager
def _within_limits(watch: LimitWatch | None) -> Iterator[None]:
    if watch is None:
        yield
        return
    with main_thread_waker() as wake_main, watch.stopping(wake_main):
        yield


def _limit_observer(
    watch: LimitWatch, limits: RunLimits, warnings: list[str]
) -> Callable[[str, dict[str, Any]], None]:
    """Looks after each step whether the run has used what it may, and says
    once if the limit on the cost can't see a step."""
    unseen: dict[str, str] = {}

    def observe(effect_path: str, effect_result: dict[str, Any]) -> None:
        watch.after_step()
        if limits.cost_usd is None or unseen:
            return
        if (
            model_cost_unknown(effect_result.get("meta"))
            and unseen.setdefault("first", effect_path) is effect_path
        ):
            warnings.append(
                f"The limit on the cost can't see {effect_path}: it used a model "
                "whose cost isn't known. Nor can it see any other step like that."
            )

    return observe


def _compose_effect_observers(
    observers: list[Callable[[str, dict[str, Any]], None]],
) -> Callable[[str, dict[str, Any]], None] | None:
    """Fold per-effect observers into the single callback ``Store`` takes."""
    if not observers:
        return None
    if len(observers) == 1:
        return observers[0]

    def fan_out(effect_path: str, effect_node: dict[str, Any]) -> None:
        for observer in observers:
            observer(effect_path, effect_node)

    return fan_out


def _compose_dispatch_observers(
    observers: list[Callable[[str, int, int], None]],
) -> Callable[[str, int, int], None] | None:
    """Fold ``--events``' own dispatch observer and ``RunRequest.concurrent_dispatch_observer``
    into the single callback ``Store`` takes — ``--events`` composes with it,
    never replaces it (#419)."""
    if not observers:
        return None
    if len(observers) == 1:
        return observers[0]

    def fan_out(path: str, concurrency: int, total: int) -> None:
        for observer in observers:
            observer(path, concurrency, total)

    return fan_out


def _compose_report_observers(
    observers: list[Callable[[str, str, str, Any], None]],
) -> Callable[[str, str, str, Any], None] | None:
    """Fold ``--events``' own report observer and ``RunRequest.report_observer``
    into the single callback ``Store`` takes (#605), the same way
    :func:`_compose_dispatch_observers` composes ``dispatch``."""
    if not observers:
        return None
    if len(observers) == 1:
        return observers[0]

    def fan_out(path: str, level: str, message: str, data: Any) -> None:
        for observer in observers:
            observer(path, level, message, data)

    return fan_out


def _compose_progress_observers(
    observers: list[Callable[[str, dict[str, Any]], None]],
) -> Callable[[str, dict[str, Any]], None] | None:
    """Fold ``--events``' own progress observer into the single callback
    ``Store`` takes (#674), the same way :func:`_compose_report_observers`
    composes ``report``."""
    if not observers:
        return None
    if len(observers) == 1:
        return observers[0]

    def fan_out(path: str, data: dict[str, Any]) -> None:
        for observer in observers:
            observer(path, data)

    return fan_out


def _record_library_pins(
    state: dict[str, Any], runtime_config: dict[str, Any] | None, warnings: list[str]
) -> None:
    """Put the library entries that the run has used into `runtime.library_refs`,
    and what there is to say about them into *warnings*."""
    pins = (runtime_config or {}).get(LIBRARY_PINS_KEY)
    if not isinstance(pins, LibraryPins):  # It failed before it had a list.
        return
    warnings.extend(pins.take_warnings())
    if entries := pins.entries():
        state.setdefault("runtime", {})[LIBRARY_REFS_KEY] = entries


def _relative_to_root(path: str, root_dir: Path) -> str:
    """*path* relative to *root_dir* when it names a file inside it, else
    unchanged -- the same display rule the Secrets line already applies
    (#611, `cli.app._do_validate`): a child outside the root's own folder
    keeps its full path rather than a `../`-climbing relative one.
    """
    candidate = Path(path)
    if not candidate.is_absolute():
        return path
    try:
        return str(candidate.relative_to(root_dir))
    except ValueError:
        return path


def _is_left_out(overrides: Mapping[str, Mapping[str, Any]], placed: PlacedEffect) -> bool:
    """Whether a profile's *overrides* turn this step off, or give it another
    tool: then its ``params`` aren't for the one that the document names."""
    path = placed.named_path.removeprefix("prime.")
    return "provider" in overrides.get(path, {}) or any(
        override.get("enabled") is False and f"{path}.".startswith(f"{off}.")
        for off, override in overrides.items()
    )


def _use_path_child_check_errors(
    orch: dict[str, Any],
    *,
    orchestration_path: Document,
    trusted: bool,
    runtime: dict[str, Any] | None,
    known_groups: frozenset[str] = frozenset(),
    file_cache: dict[Path, bytes] | None = None,
) -> tuple[list[str], list[str]]:
    """Every `use: path:`/legacy `orchestration:` child of *orch* that fails
    to resolve, parse, validate or compile, recursively (#832), as one
    display string per failure: the child's own reference, relative to
    *orchestration_path*'s directory when it resolved to a file inside it,
    followed by the same message a run of the root would raise reaching it
    (`core.cycle_check.check_use_path_children`). Returned as
    ``(errors, warnings)`` -- a failure whose own `use` effect tolerates it
    (`on_error: skip`/`continue`) lands in *warnings* instead, the same way
    a soft adapter dependency already does (`classify_preflight_results`).

    *file_cache*, when given, is `cof check`'s own cache (#405), passed
    straight through to :func:`check_use_path_children`.
    """
    from ..core.cycle_check import ChildProblem, check_use_path_children

    root_dir = document_folder(place_of(orchestration_path))
    failures, soft = check_use_path_children(
        orch,
        root_path=orchestration_path,
        trusted=trusted,
        runtime=runtime,
        known_groups=known_groups,
        file_cache=file_cache,
    )

    def render(found: list[ChildProblem]) -> list[str]:
        return [
            Finding(problem.message, "ambiguous-path", problem.place, key=problem.key)
            if problem.is_about_two_files
            else problem.rule.finding(
                _relative_to_root(problem.label, root_dir), "child-document", problem.place
            )
            if problem.rule is not None
            else Finding(
                f"{_relative_to_root(problem.label, root_dir)}: {problem.message}",
                "child-document",
                problem.place,
            )
            for problem in found
        ]

    return render(failures), render(soft)


def _use_path_child_secrets(
    orch: dict[str, Any],
    *,
    orchestration_path: Document,
    trusted: bool,
    runtime: dict[str, Any] | None,
    file_cache: dict[Path, bytes] | None = None,
) -> dict[str, list[str]]:
    """Every secret a `use: path:` child of *orch* names anywhere in its own
    tree, recursively (#611), by name: the resolved path of every child that
    names it, in discovery order.

    Each child is compiled exactly as its own run would compile it --
    ``trusted`` the same as the root's own, since a `path:` child inherits
    the root's trust -- so an untrusted root's limited child still refuses a
    secret the same way `compile_orchestration` always has, and a child that
    fails to compile for any other reason is skipped, same tolerance
    `iter_use_path_children` gives an unresolvable reference: the real run
    reports it. The `{file: ...}` confinement root is the run's own --
    `child_confinement_root(parent_dir)`, the nearest
    `circuitry.config.json`/`config.json` at or above a child of the user's
    own -- not the child's own directory, since a `path:` child routinely
    shares a prompt file with the rest of its project
    (`UseRuntime._confinement_root_for`,
    never pinned here: `iter_use_path_children` only ever returns a
    filesystem-resolved child).
    """
    from ..core.cycle_check import iter_use_path_children
    from .library_sources import child_confinement_root

    by_name: dict[str, list[str]] = {}
    for label, child_orch, parent_dir in iter_use_path_children(
        orch, root_path=orchestration_path, file_cache=file_cache
    ):
        try:
            child_def = compile_orchestration(
                orch=child_orch,
                root_name="prime",
                document_dir=parent_dir,
                confinement_root=(
                    child_confinement_root(parent_dir, runtime=runtime)
                    if parent_dir is not None
                    else parent_dir
                ),
                trusted=trusted,
                file_cache=file_cache,
            )
        except Exception:
            continue
        for name in sorted(collect_named_secrets(child_def)):
            by_name.setdefault(name, []).append(label)
    return by_name


def validate(
    orchestration_path: Document,
    *,
    config: CircuitryConfig | None = None,
    skip_preflight: bool = False,
    trust_document: bool = False,
    skip_adapter_check: bool = False,
) -> dict[str, Any]:
    """What ``cof check`` says of the document: ``ok``, its ``errors`` and
    ``warnings`` as sentences, and both again as ``problems``, with a code, a
    place and sometimes a fix (``core.problems``). A text that stands for a
    document is checked as if it stood there."""
    file_cache: dict[Path, bytes] = {}
    report = _validate(
        orchestration_path,
        config=config,
        skip_preflight=skip_preflight,
        trust_document=trust_document,
        skip_adapter_check=skip_adapter_check,
        file_cache=file_cache,
    )
    errors, warnings = report["errors"], report["warnings"]
    report["problems"] = problems(
        document_bytes(orchestration_path, file_cache).decode("utf-8"),
        document_suffix(orchestration_path),
        errors,
        warnings,
        read=lambda: load_orchestration_file(orchestration_path, file_cache=file_cache),
    )
    report["errors"] = [str(error) for error in errors]
    report["warnings"] = [str(warning) for warning in warnings]
    return report


def _coded(sentences: Iterable[str], code: str) -> list[str]:
    """*sentences* with this code, but for those that have one."""
    return [
        sentence if isinstance(sentence, Finding) else Finding(sentence, code)
        for sentence in sentences
    ]


def _about_adapter(
    sentence: str, slips: list[tuple[str, Finding]], warnings: list[str]
) -> str:
    """What preflight says, with the place and the fix if it is about an adapter
    that is misspelled. That one's own warning goes: it is the same mistake."""
    for name, found in slips:
        if f"Unknown adapter: {name!r}." in sentence and found in warnings:
            warnings.remove(found)
            meant = found.fix.text if isinstance(found.fix, Rewrite) else ""
            return found.saying(f"{sentence} Did you mean {meant!r}?")
    return sentence


def _validate(
    document: Document,
    *,
    config: CircuitryConfig | None = None,
    skip_preflight: bool = False,
    trust_document: bool = False,
    skip_adapter_check: bool = False,
    file_cache: dict[Path, bytes],
) -> dict[str, Any]:
    # *trust_document*: the caller named this file by path, as `cof check`
    # does — see RunRequest.trust_document.
    # *skip_adapter_check*: passed straight through to `preflight()`. A
    # caller that always injects its own adapter regardless of the
    # document's own `adapter:` (MCP's HostClaudeAdapter) sets this so a
    # document that validates here also runs — see `preflight`'s own
    # docstring for exactly what stays checked (#265 part 4/9).
    # A skipped (untrusted) project config: the checks below ran without it.
    config_warnings = _coded(
        config.resolution_warnings() if config is not None else [], "invalid-config"
    )
    # Same cache-path override `run()` applies (#343): a document named by a
    # path inside a library source's own cache directory is fetched content,
    # so `cof check`'s "Applied host settings" notice and `trusted` merge
    # below must agree with what the actual run would do, not just what the
    # caller believed about the path. Only built when trust_document is
    # already true: `False and ...` never needs the registry, and building
    # it unconditionally would make a malformed `runtime.library.sources`
    # crash `cof check`/MCP validate instead of reporting a document error
    # (#345). A malformed config falls back to the
    # curation-only default, same tolerance as MCP's `_run_registry` and
    # `cof run`'s own resolution — `is_cache_path` still checks the shared
    # `default_cache_root()` regardless of which sources are configured, so
    # the fallback doesn't reopen the gate this override exists for.
    # Built unconditionally now (issue #396) — confinement
    # for a `{file: ...}` prompt source below needs `is_cache_path` whether
    # or not the caller passed `trust_document`, not just for the host-
    # settings override above. Still falls back to the curation-only
    # default on a malformed config, the same tolerance as before.
    try:
        library_registry = LibraryRegistry.from_runtime(
            config.runtime if config is not None else None
        )
    except LibrarySourceError:
        library_registry = LibraryRegistry.default()
    orchestration_path = place_of(document)
    document_is_cache_path = _is_fetched(document, library_registry)
    if trust_document:
        trust_document = effective_document_trust(trust_document, document, library_registry)
    # *file_cache* is this command's own load/compile cycle (#405): reused
    # below by the actual parse and by `compile_orchestration` further down,
    # so a `{file: ...}` prompt source referenced from this document is never
    # read from disk more than once for this one check.
    text = (
        document_bytes(document, file_cache)
        .decode("utf-8")
        .replace("\r\n", "\n")
        .replace("\r", "\n")
        .strip()
    )
    if not text:
        empty = Finding("Orchestration file is empty.", "empty-document")
        return {"ok": False, "errors": [empty], "warnings": config_warnings}

    # Advisory lint (deprecated aliases, type-keyword effect names). Populated
    # as soon as the document parses and carried through every exit below —
    # warnings never change ``ok``, so a file can be valid and still noisy.
    lint_warnings: list[str] = list(config_warnings)

    try:
        orch = load_orchestration_file(document, file_cache=file_cache)
        if is_evals(orch):
            from ..evals.check import check_evals

            _checked, wrong, said = check_evals(document, orch, config=config)
            return {
                "ok": not wrong,
                "errors": with_lines(wrong, document),
                "warnings": [*config_warnings, *said],
            }

        from ..core.lint import lint_orchestration, prompt_file_warnings
        lint_warnings = [
            *config_warnings,
            *lint_orchestration(orch),
            *unknown_key_warnings(orch),
        ]
        # Host settings the document sets are dropped at run time, or applied
        # with a notice when it is trusted; say which here too, whether or not
        # the rest of the file is valid.
        host_setting_warnings = orchestration_host_setting_warnings(
            orch,
            config or CircuitryConfig(),
            trust_document=trust_document,
            document_name=orchestration_path.name,
        )
        lint_warnings += _coded(host_setting_warnings, "host-setting")

        document_errors = structural_errors(orch)
        if document_errors:
            return {
                "ok": False,
                "errors": document_errors,
                "warnings": lint_warnings,
            }

        name_error = name_syntax_error(orch)
        if name_error is not None:
            return {
                "ok": False,
                "errors": [name_error],
                "warnings": lint_warnings,
            }

        # A check says this of the document, whether or not it looks at what
        # this machine has. A run doesn't: an `on_error` may let it go on.
        tool_errors = unknown_tool_findings(orch)
        if tool_errors:
            return {"ok": False, "errors": tool_errors, "warnings": lint_warnings}

        # Allowlist gate. Skipped when caller supplies no config — keeps
        # programmatic callers (tests, MCP server, internal scripts)
        # default-open. The CLI resolves a config from disk + env vars and
        # passes it explicitly so AC 0.2 (env-var enforcement) holds.
        if config is not None:
            allowlist_errors = check_allowlist(
                orch=orch, config=config, root_path=document
            )
            if allowlist_errors:
                return {
                    "ok": False,
                    "errors": _coded(allowlist_errors, "not-allowed"),
                    "warnings": lint_warnings,
                }

        from .library_sources import confinement_root_for_document

        _document_dir = document_folder(orchestration_path)
        # Same merge `run()` applies (document `runtime:` key by key over
        # config, trusted document keeps its whole block) — just enough to
        # know the run-wide cap/named groups `cof check` would actually run
        # with, without resolving model/adapter/profile too (#274). Also a
        # `use: path:` child's own trust (#611): it inherits the root's.
        trusted = trust_document or (config is not None and config.trust_orchestration_runtime)
        _confinement_root = confinement_root_for_document(
            orchestration_path,
            _document_dir,
            library_registry=library_registry,
            is_cache_path=document_is_cache_path,
        )
        root_def = compile_orchestration(
            orch=orch,
            root_name="prime",
            document_dir=_document_dir,
            confinement_root=_confinement_root,
            trusted=trusted,
            # This check's own single on-disk read (#405), already used
            # above for the parse -- a `{file: ...}` prompt source this
            # document references sees the exact same bytes here.
            file_cache=file_cache,
        )
        from ..core.prompt_compose import tree_sibling_warnings

        lint_warnings += tree_sibling_warnings(
            orch,
            document_dir=_document_dir,
            confinement_root=_confinement_root,
            file_cache=file_cache,
            declared=root_def.prompts,
        )
        lint_warnings += prompt_file_warnings(
            orch,
            document_dir=_document_dir,
            confinement_root=_confinement_root,
            file_cache=file_cache,
        )
        # After the compiler, as some tools have sentences of their own there.
        param_findings = tool_param_findings(orch)
        lint_warnings += param_findings.warnings
        if param_findings.errors:
            return {"ok": False, "errors": param_findings.errors, "warnings": lint_warnings}
        # The secrets the document names (#598), for `cof check` to list;
        # compiling already refused them in a limited document.
        root_named_secrets = sorted(
            collect_named_secrets(root_def)
            | {
                value["secret"]
                for _path, value in runtime_env_secret_paths(orch.get("runtime"))
            }
        )
        # The same secrets its `use: path:` children name, recursively, as
        # far as the compiler resolves them (#611) -- a `ref:`/`inline:`
        # child is always limited, so it never resolves the root's own
        # secrets and is never walked here; refusing one that names a
        # secret anyway stays the actual run's job, unchanged by this.
        child_secret_labels = _use_path_child_secrets(
            orch,
            orchestration_path=document,
            trusted=trusted,
            runtime=config.runtime if config is not None else None,
            file_cache=file_cache,
        )
        named_secrets = sorted({*root_named_secrets, *child_secret_labels})
        secret_children = {
            name: [*(["root"] if name in root_named_secrets else []), *labels]
            for name, labels in child_secret_labels.items()
        }

        merged_runtime, accepted_orch_runtime = runtime_of_a_run(
            orch, config, trusted=trusted, document_name=orchestration_path.name
        )
        from ..core.lint import splitting_merge_warnings

        lint_warnings += splitting_merge_warnings(orch, merged_runtime)
        adapter_slips = misspelled_adapters(orch, merged_runtime)
        lint_warnings += [found for _name, found in adapter_slips]
        try:
            resolve_complexity_settings(merged_runtime)
        except ComplexityConfigError as exc:
            of_document = "complexity" in accepted_orch_runtime
            file = orchestration_path.name if of_document else config_files(config)
            # The sentence begins with the setting that it is about.
            place = re.split("[: ]", str(exc), maxsplit=1)[0] if of_document else ""
            error = Finding(f"{file}: {exc}", "invalid-config", place)
            return {"ok": False, "errors": [error], "warnings": lint_warnings}
        secret_sources = secret_definition_sources(
            named_secrets,
            config_runtime=config.runtime if config is not None else None,
            orch_runtime=accepted_orch_runtime,
        )
        from ..core.concurrency import parse_concurrency_groups, parse_max_concurrency

        _, mc_errors = parse_max_concurrency(merged_runtime.get("max_concurrency"))
        groups, group_cfg_errors = parse_concurrency_groups(
            merged_runtime.get("concurrency_groups")
        )
        concurrency_config_errors = [*mc_errors, *group_cfg_errors]
        if concurrency_config_errors:
            return {
                "ok": False,
                "errors": _coded(concurrency_config_errors, "invalid-config"),
                "warnings": lint_warnings,
            }
        # An alias whose own `api_key_env` is malformed is already reported
        # once, building it, by `alias_config_errors` above -- drop the
        # identical message `adapter_api_key_env_errors` would add for the
        # same entry rather than listing it twice.
        orch_plugins = orch.get("plugins")
        orch_plugins = orch_plugins if isinstance(orch_plugins, list) else []
        recorders_config = config or CircuitryConfig()
        if not all(isinstance(it, str) for it in recorders_config.plugins):
            no_names = "Plugins must be strings. A recorder with its settings goes into runtime.record_to."
            return {
                "ok": False,
                "errors": _coded([no_names], "invalid-config"),
                "warnings": lint_warnings,
            }
        _, record_to = recorders_of_a_run(
            merged_runtime,
            [*recorders_config.plugins, *(it for it in orch_plugins if isinstance(it, str) and trusted)],
            cfg=recorders_config,
            orch_runtime=accepted_orch_runtime,
            document_name=orchestration_path.name,
        )
        lint_warnings += record_to.warnings
        lint_warnings += old_form_warnings(
            orch_plugins,
            accepted_orch_runtime,
            merged_runtime,
            cfg=recorders_config,
            trusted=trusted,
            document_name=orchestration_path.name,
        )
        if record_to.errors:
            return {"ok": False, "errors": list(record_to.errors), "warnings": lint_warnings}
        merged_alias_errors = alias_config_errors(merged_runtime)
        merged_api_key_env_errors = [
            e for e in adapter_api_key_env_errors(merged_runtime) if e not in merged_alias_errors
        ]
        state_config_errors = [
            *prompt_sent_errors(merged_runtime),
            *parsed_stdout_errors(merged_runtime),
            *resolve_run_limits(
                document=accepted_orch_runtime,
                config=config.runtime if config is not None else None,
            )[1],
            *merged_alias_errors,
            *merged_api_key_env_errors,
        ]
        if state_config_errors:
            return {
                "ok": False,
                "errors": _coded(state_config_errors, "invalid-config"),
                "warnings": lint_warnings,
            }
        group_name_errors = unknown_concurrency_group_errors(
            root_def, frozenset(groups), orch
        )
        if group_name_errors:
            return {
                "ok": False,
                "errors": group_name_errors,
                "warnings": lint_warnings,
            }

        document_adapter = orch.get("adapter")
        run_adapter = (
            document_adapter.strip()
            if isinstance(document_adapter, str) and document_adapter.strip()
            else (config.default_adapter if config is not None else None)
        )
        image_warnings = image_asset_warnings(
            orch,
            default_adapter=run_adapter,
            runtime_cfg=config.runtime if config is not None else None,
        )
        lint_warnings += _coded(image_warnings, "image-not-sent")

        from ..core.cycle_check import find_cycle

        found_cycle = find_cycle(
            orch,
            root_path=document,
            runtime=(config.runtime if config is not None else None),
            file_cache=file_cache,
        )
        if found_cycle is not None:
            cycle, place = found_cycle
            return {
                "ok": False,
                "errors": [Finding(f"Cycle: {' → '.join(cycle)}", "use-cycle", place)],
                "warnings": lint_warnings,
            }

        from ..core.document_rules import prove_rules, rule_errors

        found_in_rules = rule_errors(
            orch, root_path=document, runtime=merged_runtime, file_cache=file_cache
        )
        if found_in_rules:
            return {"ok": False, "errors": found_in_rules, "warnings": lint_warnings}

        # A `use: path:`/legacy `orchestration:` child that fails to
        # resolve, parse, validate or compile fails the root's own check
        # (#832) -- the real run would fail reaching it too. Checked after
        # the cycle above: a document can hide a cycle behind a child with
        # a duplicate YAML key (`core.cycle_check.load_orch`'s own
        # docstring), and that cycle is the more fundamental problem,
        # reported first even though the same child also fails this check.
        # `merged_runtime`, not the config's own alone, so a legacy
        # `orchestration:` child this document's own `runtime.library.sources`
        # falls back for resolves here exactly as the run's own registry
        # resolves it.
        child_check_errors, child_check_warnings = _use_path_child_check_errors(
            orch,
            orchestration_path=document,
            trusted=trusted,
            runtime=merged_runtime,
            known_groups=frozenset(groups),
            file_cache=file_cache,
        )
        misspelled = misspelled_params_of_used_documents(
            orch, root_path=document, runtime=merged_runtime, file_cache=file_cache
        )
        lint_warnings = [*lint_warnings, *child_check_warnings, *misspelled]
        if child_check_errors:
            return {
                "ok": False,
                "errors": child_check_errors,
                "warnings": lint_warnings,
            }

        proven = prove_rules(
            orch, root_def, root_path=document, runtime=merged_runtime, file_cache=file_cache
        )
        lint_warnings += [each.finding(place_of(document).name) for each in proven.undecided]
        its_rules = {"rules": proven.rules} if proven.rules else {}
        if proven.broken:
            return {
                "ok": False,
                "errors": [each.finding(place_of(document).name) for each in proven.broken],
                "warnings": lint_warnings,
                **its_rules,
            }

        # Preflight gate (Story 1). Same gating policy as allowlist — only
        # runs when the caller supplied a config so programmatic callers
        # without an environment-resolved config don't hit network probes.
        # ``skip_preflight`` lets offline / structure-only contexts (CI
        # smoke tests, ``cof check --skip-preflight``) bypass it.
        web_search_engines: list[str] = []
        if config is not None and not skip_preflight:
            runtime_for_preflight = preflight_runtime(config.runtime, merged_runtime)
            preflight_results = preflight(
                document,
                config,
                skip_adapter_check=skip_adapter_check,
                runtime=runtime_for_preflight,
                file_cache=file_cache,
            )
            hard_results, soft_results = classify_preflight_results(
                document,
                preflight_results,
                runtime_for_preflight,
                file_cache=file_cache,
                run_adapter=run_adapter,
            )
            preflight_errors = [
                _about_adapter(error, adapter_slips, lint_warnings)
                for error in format_preflight_errors(hard_results)
            ]
            if preflight_errors:
                return {
                    "ok": False,
                    "errors": _coded(preflight_errors, "not-ready"),
                    "warnings": lint_warnings,
                }
            preflight_warnings = [
                _about_adapter(warning, adapter_slips, lint_warnings)
                for warning in format_preflight_warnings(soft_results)
            ]
            lint_warnings = [*lint_warnings, *_coded(preflight_warnings, "not-ready")]
            web_search_engines = [
                result.message
                for label, result in preflight_results
                if label == "tool:web_search" and result.message
            ]

        return {
            "ok": True,
            "errors": [],
            "warnings": lint_warnings,
            "secrets": named_secrets,
            "secret_sources": secret_sources,
            "secret_children": secret_children,
            **its_rules,
            **({"web_search": web_search_engines} if web_search_engines else {}),
        }
    except Exception as e:
        return {"ok": False, "errors": finding_of(e).by_place(), "warnings": lint_warnings}


def runtime_of_a_run(
    orch: dict[str, Any], config: CircuitryConfig | None, *, trusted: bool, document_name: str
) -> tuple[dict[str, Any], dict[str, Any]]:
    """The ``runtime`` that a run of *orch* has, but for what a profile or an
    option sets, and what of it is the document's own."""
    own = orch.get("runtime")
    accepted = _split_orchestration_runtime(
        own if isinstance(own, dict) else {},
        trusted=trusted,
        enabled_adapters=config.enabled_adapters if config is not None else None,
        document_name=document_name,
    )[0]
    return _merge_runtime((config.runtime if config is not None else {}) or {}, accepted), accepted


def preflight_runtime(
    config_runtime: dict[str, Any] | None, run_runtime: dict[str, Any] | None
) -> dict[str, Any]:
    """*config_runtime* plus the adapter aliases *run_runtime* defines, its
    settings for ``web_search``, which say the engine that has to be set up, its
    libraries, which say what a ``ref:`` leads to, and its recorders with its secrets.

    Preflight builds adapters from the config alone, not from the run's merge
    of config and a trusted document's ``runtime:``. An alias that only the
    document defines (``runtime.adapters.<alias>.adapter``) would be an
    unknown adapter there, so those entries are carried over; nothing else of
    the document's ``runtime:`` is.
    """
    base = dict(config_runtime or {})
    adapters = (run_runtime or {}).get("adapters") or {}
    aliases = {name: adapters[name] for name in alias_names(run_runtime)}
    if aliases:
        base["adapters"] = {**(base.get("adapters") or {}), **aliases}
    web_search = _web_search_settings(run_runtime)
    if web_search:
        base["plugins"] = {**(base.get("plugins") or {}), "web_search": web_search}
    for name in ("library", "record_to", "secrets"):
        if name in (run_runtime or {}):
            base[name] = (run_runtime or {})[name]
    return base


def preflight(
    orchestration_path: Document,
    config: CircuitryConfig,
    *,
    skip_adapter_check: bool = False,
    runtime: dict[str, Any] | None = None,
    came_in: Path | None = None,
    still_runs: dict[str, Any] | None = None,
    file_cache: dict[Path, bytes] | None = None,
) -> list[tuple[str, CheckResult]]:
    """Walk an orchestration's referenced extensions and call ``check()`` on
    each. Returns an ordered list of ``(label, CheckResult)`` tuples.

    Labels are prefixed by category for actionable error messages:
      * ``adapter:<name>``
      * ``tool:<name>``
      * ``recorder:<name>``
      * ``library_ref:<ref>``

    Adapters that can only be built at runtime (host_claude needs a
    request_handler) are reported as ok with a deferred message; preflight
    cannot exercise them outside the MCP context.

    *skip_adapter_check*: the caller injected an already-built adapter (e.g.
    MCP's ``HostClaudeAdapter``), which may not be buildable from config at
    all — only the document-level ``adapter:`` check is skipped; tool and
    library-ref preflight still run, so a broken tool config or a bad
    library ref is still caught before any effect runs (#265 part 4). A
    per-effect ``provider:`` (or ``provider_fallbacks``) adapter is still
    checked even then: the injected adapter only ever stands in for the
    document-level default, never for a prompt effect's own named provider,
    which is built from config and actually called at run time regardless
    (``PromptRuntime._resolve_adapter``) (#265 part 9).

    *runtime*: the runtime config adapters and tools are built from, when it
    is not ``config.runtime``: see :func:`preflight_runtime`.

    *came_in* as in :func:`~circuitry.core.cycle_check.iter_use_children`.

    *still_runs* is the document without the steps that this run doesn't take: no
    ``use`` of those is looked up.

    *file_cache*, when given, is the calling cycle's own cache (#405): the
    same document bytes the gate digested and compile read, not a second
    read of the same file.
    """
    orch = load_orchestration_file(orchestration_path, file_cache=file_cache)
    adapter_refs, tool_refs = walk_orchestration_refs(orch)
    checked_adapter_refs = (
        walk_orchestration_refs(orch, include_document_adapter=False)[0]
        if skip_adapter_check
        else adapter_refs
    )
    runtime_cfg = (config.runtime if runtime is None else runtime) or {}
    results: list[tuple[str, CheckResult]] = []

    # `use ref:` entries that no source has, or that are served by one that was
    # never refreshed, fail here, before any effect runs, the latter carrying the
    # `cof library refresh` command that fixes them.
    from ..core.library_ref import check_use_refs

    results += [
        (
            f"library_ref:{problem.ref}",
            CheckResult(ok=False, message=problem.message, is_absorbed=problem.is_absorbed),
        )
        for problem in check_use_refs(
            orch if still_runs is None else still_runs,
            root_path=orchestration_path,
            runtime=runtime_cfg,
            came_in=came_in,
        )
    ]

    for adapter_name in sorted(checked_adapter_refs):
        try:
            adapter = build_adapter(adapter_name=adapter_name, runtime=runtime_cfg)
        except RuntimeError as exc:
            # Adapters that require runtime injection (e.g. host_claude) raise
            # RuntimeError at factory time. Treat as deferred — preflight
            # cannot exercise them, but they are not a failure here.
            results.append(
                (
                    f"adapter:{adapter_name}",
                    CheckResult(
                        ok=True,
                        missing=[],
                        message=f"deferred (runtime-injected): {exc}",
                    ),
                )
            )
            continue
        except ValueError as exc:
            results.append(
                (
                    f"adapter:{adapter_name}",
                    CheckResult(ok=False, missing=[], message=str(exc)),
                )
            )
            continue
        results.append((f"adapter:{adapter_name}", call_check(adapter)))

    for tool_name in sorted(tool_refs):
        try:
            tool = build_plugin(plugin_name=tool_name, runtime=runtime_cfg)
        except (RuntimeError, ValueError) as exc:
            results.append(
                (
                    f"tool:{tool_name}",
                    CheckResult(ok=False, missing=[], message=str(exc)),
                )
            )
            continue
        if isinstance(tool, (WebSearchPlugin, SqlPlugin)):
            # What it needs depends on the engine, or the kind, that an effect names.
            checked: list[CheckResult] = []
            for params, overlaid in tool_params_in(orch, tool.name):
                result = tool.check(params, overlaid=overlaid)
                if result not in checked:
                    checked.append(result)
            results += [(f"tool:{tool_name}", result) for result in checked]
            continue
        results.append((f"tool:{tool_name}", call_check(tool)))

    record_to = read_record_to(runtime_cfg)
    for entry in record_to.entries:
        # (`runtime.record_to` was already read, with a warning for one that isn't enabled.)
        if is_enabled(entry.module, config.enabled_plugins):
            results.append((f"recorder:{entry.label}", check_recorder(entry, runtime_cfg)))
    plugins = each_once(config.plugins, record_to)[0]
    if plugins:
        # Plugin load failures are non-fatal warnings — surfaced via the
        # ``runtime.plugins.events`` log, not preflight. Preflight only
        # exercises ``check()`` on plugins that loaded cleanly.
        for load_result in load_plugins(
            plugins, allowed=config.enabled_plugins
        ):
            if load_result.plugin is None:
                continue
            name = getattr(load_result.plugin, "name", load_result.plugin_id)
            results.append(
                (f"recorder:{name}", call_check(load_result.plugin))
            )

    return results


def image_asset_warnings(
    orch: dict[str, Any],
    *,
    default_adapter: str | None,
    runtime_cfg: dict[str, Any] | None = None,
) -> list[str]:
    """One warning per prompt whose image ``assets`` go to an adapter that
    cannot send images (see :func:`circuitry.adapters.base.adapter_accepts_images`).

    An effect's adapters are its ``provider:`` (else ``default_adapter``) and
    each of its ``provider_fallbacks``. Walks the same containers as
    :func:`walk_orchestration_refs` and, like it, not into ``use`` children.
    An unknown adapter name is left to the checks that report it.
    """
    from ..adapters.base import adapter_accepts_images
    from .allowlist import _provider_token_to_adapter

    warnings: list[str] = []

    def takes_images(adapter_name: str) -> bool | None:
        try:
            adapter = build_adapter(adapter_name=adapter_name, runtime=runtime_cfg or {})
        except ValueError:
            return None
        except RuntimeError:
            # Runtime-injected (host_claude): it relays text only.
            return False
        return adapter_accepts_images(adapter)

    def walk(effects: Any) -> None:
        if not isinstance(effects, list):
            return
        for effect in effects:
            if not isinstance(effect, dict):
                continue
            etype = effect.get("type")
            if etype == "prompt":
                assets = effect.get("assets")
                if not isinstance(assets, list) or not any(
                    isinstance(a, dict) and a.get("kind") == "image" for a in assets
                ):
                    continue
                primary = effect.get("provider")
                names = [
                    (_provider_token_to_adapter(primary) if isinstance(primary, str) else None)
                    or default_adapter,
                    *(
                        _provider_token_to_adapter(tok)
                        for tok in effect.get("provider_fallbacks") or []
                        if isinstance(tok, str)
                    ),
                ]
                warnings.extend(
                    f"prompt '{effect.get('name')}' has image assets, but adapter "
                    f"'{adapter_name}' cannot send images; it will run without them"
                    for adapter_name in dict.fromkeys(n for n in names if n)
                    if takes_images(adapter_name) is False
                )
            elif etype in ("dynamic", "reflector"):
                walk(effect.get("effects"))
            elif etype in ("if", "conditional"):
                walk(effect.get("then"))
                walk(effect.get("else"))
            elif etype == "loop":
                walk(effect.get("body"))

    if isinstance(orch, dict):
        walk(orch.get("effects"))
    return warnings


def format_preflight_errors(
    results: list[tuple[str, CheckResult]],
) -> list[str]:
    """Render preflight failures as one-line strings for CLI / RunResult."""
    errors: list[str] = []
    for label, r in results:
        if r.ok:
            continue
        parts = [f"{label}: not ready"]
        if r.missing:
            parts.append(f"missing {r.missing}")
        if r.message:
            parts.append(r.message)
        errors.append(" — ".join(parts))
    return errors


def _classify_missing_tool(
    tool_name: str,
    result: CheckResult,
    usages: list[ToolUsage],
    runtime: dict[str, Any] | None,
) -> tuple[bool, CheckResult] | None:
    """Whether the run can do without a tool that isn't ready, and *result*
    with the steps that decide it; None if none of *usages* needs it. A tool
    that does not even build (no such name, wrong settings) is a mistake, and
    never optional."""
    try:
        tool = build_plugin(plugin_name=tool_name, runtime=runtime or {})
    except (RuntimeError, ValueError):
        return False, result
    if isinstance(tool, (WebSearchPlugin, SqlPlugin)):
        # One result for each engine, or kind: only the steps that ask that one.
        usages = [u for u in usages if tool.check(u.params, overlaid=u.overlaid) == result]
    if not usages:
        return None
    names = {
        may_fail: [u.effect_name or "<unnamed>" for u in usages if u.may_fail is may_fail]
        for may_fail in (True, False)
    }
    if not names[True]:
        return False, result
    message = f"tool '{tool_name}' unavailable; "
    if names[False]:
        message += f"required by effects {names[False]}"
    else:
        message += f"effects {names[True]} will fail and the run goes on"
    if result.message:
        message += f" ({result.message})"
    return not names[False], CheckResult(ok=False, missing=result.missing, message=message)


def classify_preflight_results(
    orchestration_path: Document,
    results: list[tuple[str, CheckResult]],
    runtime: dict[str, Any] | None = None,
    *,
    file_cache: dict[Path, bytes] | None = None,
    run_adapter: str | None = None,
    still_runs: dict[str, Any] | None = None,
) -> tuple[list[tuple[str, CheckResult]], list[tuple[str, CheckResult]]]:
    """Split raw ``preflight()`` results into ``(hard, soft)``.

    A failing ``adapter:<name>`` result is soft — downgraded to a warning —
    when every effect referencing that adapter tolerates failure
    (``on_error: skip``/``continue``): the run degrades gracefully without
    it, so it shouldn't hard-fail the whole orchestration. A failing
    ``tool:<name>`` result is soft in the same way (#1081), and there the
    ``on_error`` of a group around the effect counts too. One that says itself
    that the run goes on without it (``is_absorbed``) is soft. Everything else
    (already-ok results, recorder/library_ref results, an unknown
    adapter or tool name, and those with at least one non-tolerant usage)
    stays hard: an adapter that doesn't exist is a configuration mistake, not
    a missing credential the run can degrade past. An alias
    (``runtime.adapters.<alias>.adapter``) in *runtime* is known when it builds.

    *file_cache*, when given, is the calling cycle's own cache (#405): the
    same document bytes ``preflight()`` itself just read, not a second read.

    A soft result's warning says what each of its effects does (#920): an
    effect with a later attempt on an adapter that is not failing here (the
    run's own *run_adapter*, or one of its ``provider_fallbacks``) falls back
    to the first such adapter; one with none left skips.

    An effect that reaches a failing adapter only after an attempt on an
    adapter not failing here has it as a spare (#931): the earlier attempt
    answers first, so the spare never makes the adapter required, and the
    warning says the effect loses it as a fallback.

    *still_runs* is the document without the steps that a run with ``--from``
    reuses (:func:`circuitry.core.rewind.still_runs`). A tool that only those
    need is in neither list.
    """
    orch = load_orchestration_file(orchestration_path, file_cache=file_cache)
    usages = collect_adapter_usages(orch, run_adapter or None)
    unavailable = {
        label.split(":", 1)[1]
        for label, result in results
        if not result.ok and label.startswith("adapter:")
    }
    dependent = dependent_usages(usages, unavailable)
    tool_usages = collect_tool_usages(orch if still_runs is None else still_runs)
    hard: list[tuple[str, CheckResult]] = []
    soft: list[tuple[str, CheckResult]] = []
    for label, result in results:
        if not result.ok and result.is_absorbed:
            soft.append((label, result))
            continue
        if not result.ok and label.startswith("tool:"):
            tool_name = label.split(":", 1)[1]
            told = _classify_missing_tool(
                tool_name, result, tool_usages.get(tool_name, []), runtime
            )
            if told is not None:
                may_fail, said = told
                (soft if may_fail else hard).append((label, said))
            elif still_runs is None:
                hard.append((label, result))
            continue
        if result.ok or not label.startswith("adapter:"):
            hard.append((label, result))
            continue
        adapter_name = label.split(":", 1)[1]
        spares = spare_effect_names(adapter_name, usages, unavailable)
        # An adapter every effect reaches only as a spare is never required.
        if not is_known_adapter(adapter_name, runtime) or (
            (adapter_name in dependent or not spares)
            and is_hard_adapter_dependency(adapter_name, dependent)
        ):
            # Name the non-skippable effect(s) when we have that detail —
            # the mixed case (one skippable, one not) otherwise reads as an
            # unqualified adapter failure with no clue which effect forces it.
            required_by = hard_effect_names(adapter_name, dependent)
            if required_by:
                message = (
                    f"adapter '{adapter_name}' unavailable; "
                    f"required by effects {required_by}"
                )
                if result.message:
                    message += f" ({result.message})"
                named_result = CheckResult(
                    ok=False, missing=result.missing, message=message
                )
                hard.append((label, named_result))
            else:
                hard.append((label, result))
            continue
        falls_back, skips = soft_dependency_outcomes(adapter_name, dependent, unavailable)
        outcomes = [
            f"effects {effects} will fall back to '{target}'"
            for target, effects in falls_back.items()
        ]
        if skips or not (outcomes or spares):
            outcomes.append(f"effects {skips} will skip")
        if spares:
            outcomes.append(f"effects {spares} lose it as a fallback")
        message = f"adapter '{adapter_name}' unavailable; " + "; ".join(outcomes)
        if result.message:
            message += f" ({result.message})"
        soft.append(
            (label, CheckResult(ok=False, missing=result.missing, message=message))
        )
    return hard, soft


def variables_of_adapters(
    orchestration_path: Document,
    results: list[tuple[str, CheckResult]],
    runtime: dict[str, Any] | None,
    *,
    file_cache: dict[Path, bytes] | None,
    run_adapter: str | None,
    still_runs: dict[str, Any] | None,
) -> set[str]:
    """The environment variables with the keys of the adapters that are ready in *results*,
    the ones of :func:`preflight`, as far as the run wouldn't start without them."""
    needed: set[str] = set()
    for at, (label, result) in enumerate(results):
        if not result.ok or not label.startswith("adapter:"):
            continue
        try:
            adapter = build_adapter(adapter_name=label.removeprefix("adapter:"), runtime=runtime or {})
        except (RuntimeError, ValueError):
            continue
        variable = getattr(adapter, "api_key_env", None)
        if not isinstance(variable, str) or not variable:
            continue
        without = [*results[:at], (label, CheckResult(ok=False, missing=[f"env:{variable}"])), *results[at + 1 :]]
        hard, _soft = classify_preflight_results(
            orchestration_path, without, runtime,
            file_cache=file_cache, run_adapter=run_adapter, still_runs=still_runs,
        )  # fmt: skip
        if any(found == label and not its.ok for found, its in hard):
            needed.add(variable)
    return needed


def format_preflight_warnings(
    results: list[tuple[str, CheckResult]],
) -> list[str]:
    """Render soft (skippable) preflight dependencies as one-line warnings."""
    warnings: list[str] = []
    for label, r in results:
        message = r.message or f"{label}: not ready"
        if r.missing:
            message += f" (missing {r.missing})"
        warnings.append(message)
    return warnings


def inspect_orchestration(orchestration_path: Path) -> dict[str, Any]:
    suffix = orchestration_path.suffix.lower()
    summary: dict[str, Any] = {
        "path": str(orchestration_path),
        "format": suffix.lstrip(".") or "unknown",
        "size_bytes": orchestration_path.stat().st_size,
    }

    if suffix in ORCHESTRATION_SUFFIXES:
        data = load_orchestration_file(orchestration_path)
        effects = data.get("effects") or data.get("steps") or []
        effect_names = [
            s.get("name") for s in effects if isinstance(s, dict) and s.get("name")
        ]
        summary["model"] = data.get("model")
        summary["adapter"] = data.get("adapter")
        summary["effects_count"] = len(effects) if isinstance(effects, list) else 0
        summary["effect_names"] = effect_names
        # Backward-compatible aliases.
        summary["steps_count"] = summary["effects_count"]
        summary["step_names"] = effect_names
    else:
        summary["note"] = f"Unsupported format for deep inspection: {suffix}"

    return summary


@dataclass(frozen=True)
class _NoOpAdapter:
    """Stub adapter for tool-only orchestrations that have no prompt effects."""

    name: str = "_noop"

    def generate(self, *, model: str, prompt: str, timeout_seconds: int = 120) -> Any:
        raise RuntimeError(
            "Attempted to call generate() on a tool-only orchestration. "
            "No prompt effects should be present."
        )

    def check(self) -> CheckResult:
        # Tool-only orchestrations don't exercise an LLM, so the noop
        # adapter's preflight is trivially ready.
        return CheckResult(
            ok=True,
            missing=[],
            message="no-op adapter; no LLM transport.",
        )


def _has_prompt_effects(defn: Any) -> bool:
    """Recursively check if any effect in the tree requires an LLM adapter."""
    from ..core.conditional import ConditionalDefinition
    from ..core.disabled import is_enabled
    from ..core.dynamic import DynamicDefinition
    from ..core.loop import LoopDefinition
    from ..core.prompt import PromptDefinition
    from ..core.reflector import ReflectorDefinition
    from ..core.tool import ToolDefinition

    # A disabled effect never runs, so it never needs an adapter — a profile
    # that switches every prompt off makes the run adapter-free.
    if not is_enabled(defn):
        return False

    if isinstance(defn, PromptDefinition):
        return True
    if isinstance(defn, ToolDefinition):
        # A tool's own expect: {mode: model} calls adapter.generate() the
        # same way a model-mode `if` does (#273) — a tool-only document
        # with one still needs a real adapter, not the no-op.
        return defn.expect is not None and defn.expect.mode == "model"
    if isinstance(defn, DynamicDefinition):
        return any(_has_prompt_effects(e) for e in defn.effects) or any(
            _has_prompt_effects(e) for e in defn.finally_effects
        )
    if isinstance(defn, ConditionalDefinition):
        # `mode: model` is the compiler's default for an `if` condition
        # (core/compiler.py) — it calls generate() itself even when neither
        # branch has its own prompt effect, so it needs a real adapter too
        # (#254).
        if defn.condition.mode == "model":
            return True
        return any(_has_prompt_effects(e) for e in defn.then_effects) or any(
            _has_prompt_effects(e) for e in defn.else_effects
        )
    if isinstance(defn, LoopDefinition):
        if defn.while_def is not None and defn.while_def.mode == "model":
            return True
        return any(_has_prompt_effects(e) for e in defn.body)
    if isinstance(defn, ReflectorDefinition):
        return _has_prompt_effects(defn.inner)

    from ..core.use import UseDefinition

    # Conservatively assume a child orchestration has prompts.
    return isinstance(defn, UseDefinition)


def _require_resolved_settings(
    *, effective: EffectiveSettings, orchestration_path: Path
) -> tuple[str, str]:
    if not effective.adapter:
        raise ValueError(
            "No adapter resolved for orchestration "
            f"{orchestration_path}. Set 'adapter' in the orchestration or "
            "'default_adapter' in config.json. "
            f"(adapter source: {effective.sources.get('adapter')})"
        )
    if not effective.model and effective.unchosen_model is None:
        raise ValueError(
            "No model resolved for orchestration "
            f"{orchestration_path}. Set 'model' in the orchestration or "
            "'default_model' in config.json. "
            f"(model source: {effective.sources.get('model')})"
        )
    return (effective.adapter, effective.model or "")


def _initialize_plugins(
    plugin_ids: list[str],
    entries: Sequence[Entry],
    *,
    cfg: CircuitryConfig,
    document: Path,
    warnings: list[str],
    says_what_is_wrong: bool = False,
) -> tuple[list[RuntimePlugin], list[dict[str, Any]]]:
    loaded_plugins: list[RuntimePlugin] = []
    events: list[dict[str, Any]] = []

    places = {entry.label: entry.place for entry in entries}
    for result in [
        *load_plugins(plugin_ids, allowed=cfg.enabled_plugins),
        *load_recorders(entries, cfg.enabled_plugins),
    ]:
        if result.plugin_id in places:
            if result.error is not None and result.is_enabled and says_what_is_wrong:
                warnings.append(
                    f"{places[result.plugin_id]}: {result.error} The run goes on without it."
                )
        elif result.wrong_name:
            place = where_a_plugin_is_configured(result.plugin_id, cfg, document)
            warnings.append(
                f"{result.error} It is in 'plugins' in {place}. The run goes on without it."
            )
        if result.plugin is not None:
            loaded_plugins.append(result.plugin)
            events.append(
                {
                    "plugin": result.plugin_id,
                    "hook": "load",
                    "ok": True,
                    "error": None,
                }
            )
            continue
        events.append(
            {
                "plugin": result.plugin_id,
                "hook": "load",
                "ok": False,
                "error": result.error,
            }
        )

    return (loaded_plugins, events)
