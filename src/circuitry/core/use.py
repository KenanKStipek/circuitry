"""Use effect — runs another orchestration as an isolated sub-step."""

from __future__ import annotations

import copy
import hashlib
import json
import logging
import os
import time
from collections.abc import Callable, Mapping, Sequence
from dataclasses import dataclass
from datetime import datetime, timezone
from pathlib import Path
from typing import TYPE_CHECKING, Any, Literal, cast

import yaml  # type: ignore[import-untyped]
from rich.markup import escape

from ..adapters import Adapter
from ..adapters._retry import RetryInfo, next_backoff_delay_ms
from ..capability_gate import LIBRARY_ROOT_KEY, without_the_users_addresses
from ..default_models import (
    CONFIG_DEFAULT_MODEL_KEY,
    PROFILE_MODEL_KEY,
    UNCHOSEN_MODEL_KEY,
    model_argument,
    unchosen_model,
)
from ..output import console as _console
from .cancellation import (
    RunCancelledBySignal,
    get_token,
    mark_signal_outranked_by_failure,
    raise_if_interrupted_outside_cleanup,
    signal_outranked_by_failure,
)
from .child_templates import render_child_document, render_child_text
from .document_check import structural_errors
from .document_rules import broken_rules
from .effect_identity import call_path, model_call, nested_container, step_label
from .expect import (
    ExpectDef,
    ExpectResult,
    evaluate_expect,
    expect_failure_summary,
    only_later_attempts,
)
from .finding import mistake
from .interface_inputs import check_interface_inputs
from .label import render_effect_label
from .outputs import normalize_outputs
from .programs_of_run import empty_program_stdin
from .prompt import RetryPolicyDef
from .prompt_compose import (
    declared_prompts,
    known_effect_names,
    render_with_composition,
)
from .prompt_files import (
    document_folder,
    document_path,
    followed,
    in_its_folder,
    leads_into,
    path_is_inside,
)
from .provider_names import unknown_tool_errors
from .resume import (
    CUT_OFF,
    FAILED_BRANCHES,
    WRITTEN_OVER,
    Cursor,
    Resume,
    ResumeMode,
    effect_completed_ok,
    note_cut_off,
    of_earlier_try,
    restarting,
    try_since,
)
from .saved_state import canonical_key_order
from .stand_in import STAND_INS_KEY, StandIns, with_stand_ins
from .stop_after import RunStopped, stop_after
from .store import Store
from .store.store import replace_node
from .tool_param_check import tool_param_errors, tool_param_findings
from .yaml_load import load_yaml

if TYPE_CHECKING:  # pragma: no cover - typing only
    from ..cli.library_sources import LibraryRegistry
    from .library_ref import ResolvedRef
    from .rewind import Child, ChildLoader

logger = logging.getLogger(__name__)

#: The key every compiled orchestration — parent or child — is rooted under.
_CHILD_ROOT = "prime"

#: Where ``runtime_config`` has the path of the document whose steps run, links
#: followed: that of the enclosing one for an ``inline:`` child.
DOCUMENT_PATH_KEY = "_orchestration_path"

#: ``Store.effect_start`` / ``Store.effect_complete``.
_EffectCallback = Callable[[str, dict[str, Any]], None]


def _relative_child_path(child_path: str) -> str | None:
    """The child effect path with the child's own root key stripped.

    ``None`` means the path *is* the child's root container, which the parent
    already represents as the ``use`` effect's own node — forwarding it would
    duplicate that node under itself.
    """
    if child_path == _CHILD_ROOT:
        return None
    prefix = f"{_CHILD_ROOT}."
    if child_path.startswith(prefix):
        return child_path[len(prefix) :]
    return child_path


def _namespaced_effect_cb(
    callback: _EffectCallback | None, node_path: str
) -> _EffectCallback | None:
    """Wrap a lifecycle callback so child effect paths nest under *node_path*.

    The child runs in its own store rooted at ``prime``; left alone its
    effects would announce themselves at top-level paths that collide with
    the parent's own. Rewriting ``prime.step`` → ``<use path>.step`` gives
    observers one coherent tree, and composes to arbitrary depth because a
    nested ``use`` rewrites against an already-rewritten parent path.
    """
    if callback is None:
        return None

    def _forward(child_path: str, payload: dict[str, Any]) -> None:
        relative = _relative_child_path(child_path)
        if relative is None:
            return
        callback(f"{node_path}.{relative}", payload)

    return _forward


def _namespaced_dispatch_cb(
    callback: Callable[[str, int, int], None] | None, node_path: str
) -> Callable[[str, int, int], None] | None:
    """Wrap ``concurrent_dispatch`` the same way :func:`_namespaced_effect_cb`
    wraps ``effect_start``/``effect_complete`` (#483) — a child loop's own
    dispatch must land at the same absolute path its ``start``/``end``
    events use, composing with tree-branch prefixing (#475) and nested
    ``use`` to any depth the same way.

    Unlike ``effect_start``/``effect_complete``, the child's own root path
    (an unnamed tree loop that is the entire child body) is not dropped: the
    ``use`` node itself never dispatches, so this is the only dispatch that
    loop gets. It lands at ``node_path`` — the node the loop's ``start``/
    ``end`` events already report as.
    """
    if callback is None:
        return None

    def _forward(child_path: str, concurrency: int, total: int) -> None:
        relative = _relative_child_path(child_path)
        if relative is None:
            callback(node_path, concurrency, total)
            return
        callback(f"{node_path}.{relative}", concurrency, total)

    return _forward


def _namespaced_branch_settled_cb(
    callback: Callable[[str], None] | None, node_path: str
) -> Callable[[str], None] | None:
    """Wrap ``branch_settled`` the same way :func:`_namespaced_dispatch_cb`
    wraps ``concurrent_dispatch`` (#483) — both must agree on a child loop's
    dispatch path, since ``RunManager`` pairs one's settle points against
    the other's announced count.
    """
    if callback is None:
        return None

    def _forward(child_path: str) -> None:
        relative = _relative_child_path(child_path)
        if relative is None:
            callback(node_path)
            return
        callback(f"{node_path}.{relative}")

    return _forward


def _namespaced_report_cb(
    callback: Callable[[str, str, str, Any], None] | None, node_path: str
) -> Callable[[str, str, str, Any], None] | None:
    """Wrap ``report`` the same way :func:`_namespaced_dispatch_cb` wraps
    ``concurrent_dispatch`` (#605) -- an unnamed report running directly in
    the child's own root (its own path is the child root, same as an
    unnamed tree loop's own dispatch) lands at *node_path* itself; a named
    one, or one nested under a named child container, nests under it.
    """
    if callback is None:
        return None

    def _forward(child_path: str, level: str, message: str, data: Any) -> None:
        relative = _relative_child_path(child_path)
        if relative is None:
            callback(node_path, level, message, data)
            return
        callback(f"{node_path}.{relative}", level, message, data)

    return _forward


def _namespaced_progress_cb(
    callback: Callable[[str, dict[str, Any]], None] | None, node_path: str
) -> Callable[[str, dict[str, Any]], None] | None:
    """Wrap ``progress`` the same way :func:`_namespaced_report_cb` wraps
    ``report`` (#674) -- a streamed prompt running inside a ``use`` or
    decomposition child nests its ``progress`` line under the child's own
    path too, the same as its ``meta.live`` writes already do via
    ``Store.child``.
    """
    if callback is None:
        return None

    def _forward(child_path: str, data: dict[str, Any]) -> None:
        relative = _relative_child_path(child_path)
        if relative is None:
            callback(node_path, data)
            return
        callback(f"{node_path}.{relative}", data)

    return _forward


def _namespaced_decision_cb(
    callback: Callable[[str, dict[str, Any]], None] | None, node_path: str
) -> Callable[[str, dict[str, Any]], None] | None:
    """Wrap ``decision`` the same way :func:`_namespaced_report_cb` wraps
    ``report`` (#628) -- an unnamed ``if``/``while`` running directly in
    the child's own root lands at *node_path* itself, same as an unnamed
    report does.
    """
    if callback is None:
        return None

    def _forward(child_path: str, payload: dict[str, Any]) -> None:
        relative = _relative_child_path(child_path)
        if relative is None:
            callback(node_path, payload)
            return
        callback(f"{node_path}.{relative}", payload)

    return _forward


def _namespaced_query(
    callback: Callable[..., Any] | None, node_path: str
) -> Callable[..., Any] | None:
    """Wrap ``open_instance_id``, ``take_answer`` or ``ask_begins`` as :func:`_namespaced_progress_cb`
    wraps ``progress`` (#674) -- a query, not a notification, so this
    returns the parent's own answer for the nested path rather than
    forwarding void.
    """
    if callback is None:
        return None

    def _query(child_path: str, *rest: Any) -> Any:
        relative = _relative_child_path(child_path)
        if relative is None:
            return callback(node_path, *rest)
        return callback(f"{node_path}.{relative}", *rest)

    return _query


def _namespaced_pass_started_cb(
    callback: Callable[[str, int, str], None] | None, node_path: str
) -> Callable[[str, int, str], None] | None:
    """Wrap ``pass_started`` the same way :func:`_namespaced_dispatch_cb`
    wraps ``concurrent_dispatch`` (#861) -- an unnamed loop that is the
    child's own root lands its pass at *node_path* itself, same as that
    loop's own ``concurrent_dispatch``/``start``/``end`` already do.
    """
    if callback is None:
        return None

    def _forward(child_path: str, iteration: int, label: str) -> None:
        relative = _relative_child_path(child_path)
        if relative is None:
            callback(node_path, iteration, label)
            return
        callback(f"{node_path}.{relative}", iteration, label)

    return _forward


def _grafted_snapshot(
    root_state: dict[str, Any],
    node_path: str,
    node: dict[str, Any],
    child_snapshot: dict[str, Any],
) -> dict[str, Any]:
    """Parent state with the child's in-flight effects mirrored under the node.

    Observation only: the returned dict is a copy, so the child's state stays
    isolated from the parent's namespace and the output mapping still decides
    what actually lands in ``node``.
    """
    child_effects = child_snapshot.get(_CHILD_ROOT)
    if not isinstance(child_effects, dict):
        return root_state
    mirrored = {
        key: value
        for key, value in child_effects.items()
        if key not in ("value", "meta")
    }
    if not mirrored:
        return root_state
    meta = dict(node.get("meta") or {})
    _put_records(meta, _records_of_child(child_effects))
    return replace_node(root_state, node_path.split("."), {**node, "meta": meta, **mirrored})


#: What the ``meta`` of a ``use`` has of its child's root, where the child's effects go
#: into its node: the records of its effects without a name, who wrote its nodes
#: (``core.resume``), that it had finished (``_records_of_child``), and which of its branches
#: have failed so far.
_CHILD_RECORDS = ("unnamed", "writes", "child_finished", FAILED_BRANCHES)


def _records_of(node: Mapping[str, Any]) -> dict[str, Any]:
    meta = node.get("meta")
    if not isinstance(meta, dict):
        return {}
    return {key: meta[key] for key in _CHILD_RECORDS if key in meta}


def _records_of_child(root: Mapping[str, Any]) -> dict[str, Any]:
    """What goes into the ``meta`` of the ``use`` whose child has *root*. Only branches
    can need to know that the root had finished, if several of them have a step of one
    name (``DynamicRuntime._branches_that_share_a_name``)."""
    records = _records_of(root)
    if "writes" in records and root["meta"].get("flow") == "tree" and effect_completed_ok(root):
        records["child_finished"] = True
    return records


def _put_records(meta: dict[str, Any], records: Mapping[str, Any]) -> None:
    for key in _CHILD_RECORDS:
        meta.pop(key, None)
    meta.update(records)


def _collect_child_errors(node: Any, prefix: str = "") -> list[dict[str, Any]]:
    """Gather ``{path, error}`` for every effect under *node* whose meta carries an error.

    A child effect's own ``on_error: skip``/``continue`` swallows its
    exception at that effect's level, leaving the ``use`` node's own
    ``meta.error`` (and thus the parent's view of the run) untouched — the
    composed failure is otherwise only visible by walking the child's full
    state tree. Recurses into every nested container (dynamic/conditional/
    loop bodies, nested ``use`` effects) so a swallowed error at any depth
    surfaces here.
    """
    errors: list[dict[str, Any]] = []
    if not isinstance(node, dict):
        return errors
    meta = node.get("meta")
    if isinstance(meta, dict) and meta.get("error"):
        errors.append({"path": prefix or _CHILD_ROOT, "error": meta["error"]})
    for key, value in node.items():
        if key in ("value", "meta") or not isinstance(value, dict):
            continue
        child_path = f"{prefix}.{key}" if prefix else key
        errors.extend(_collect_child_errors(value, child_path))
    return errors


def _now_iso() -> str:
    return datetime.now(timezone.utc).isoformat()


def _elapsed_str(seconds: float) -> str:
    if seconds >= 1:
        return f"{seconds:.2f}s"
    return f"{seconds * 1000:.0f}ms"


def _resolve_dot_path(state: dict[str, Any], dot_path: str) -> Any:
    """Walk a dot-delimited path into a nested dict, returning the value or None."""
    parts = dot_path.split(".")
    current: Any = state
    for part in parts:
        if not isinstance(current, dict):
            return None
        current = current.get(part)
    return current


#: The key of a by-reference input: ``name: {from: <path>}``.
REFERENCE_KEY = "from"
#: The optional modifier key on a by-reference value: ``{from: <path>, as: json}``.
REFERENCE_AS_KEY = "as"
#: Every ``as:`` value a by-reference value accepts.
REFERENCE_AS_FORMATS: tuple[str, ...] = ("json",)


def reference_path(value: Any) -> str | None:
    """The path of a by-reference input (``{from: <path>}``), or None for any other value.

    Only a mapping with the key ``from`` (a string), optionally with ``as``,
    is a reference; every other mapping stays a literal, as before.
    """
    if (
        isinstance(value, dict)
        and REFERENCE_KEY in value
        and set(value) <= {REFERENCE_KEY, REFERENCE_AS_KEY}
    ):
        path = value[REFERENCE_KEY]
        if isinstance(path, str):
            return path.strip()
    return None


def reference_as(value: Any) -> Any:
    """The ``as:`` modifier of a by-reference input (None when it has none)."""
    if reference_path(value) is None:
        return None
    return value.get(REFERENCE_AS_KEY)


def reference_with_default_mistake(value: Any) -> bool:
    """True for a ``use`` input mistakenly written as a reference with a 'default'.

    A mapping with a string ``from``, a ``default`` key, and no key outside
    ``from``, ``default`` and ``as`` -- not a reference (:func:`reference_path`
    requires an exact ``{from}``/``{from, as}`` key set), so it would
    otherwise reach the child as a literal mapping, silently (#891). Every
    other mapping -- ``from`` with an unrelated key, or a non-string
    ``from`` -- stays a literal, as before.
    """
    return (
        isinstance(value, dict)
        and isinstance(value.get(REFERENCE_KEY), str)
        and "default" in value
        and set(value) <= {REFERENCE_KEY, REFERENCE_AS_KEY, "default"}
    )


def validate_reference_as(as_value: Any, *, label: str, effect_path: str) -> None:
    """Hard-error unless a by-reference value's ``as:`` names a supported format."""
    if as_value is None or as_value in REFERENCE_AS_FORMATS:
        return
    formats = ", ".join(REFERENCE_AS_FORMATS)
    raise mistake(
        f"{label} at '{effect_path}': unknown 'as: {as_value}' on a "
        f"'{{from: ...}}' reference (supported: {formats}).",
        "invalid-value",
    )


def serialize_reference(value: Any, *, as_value: Any, label: str, path: str) -> Any:
    """Apply a by-reference value's ``as:`` modifier to the resolved *value*.

    ``as: json`` is compact JSON text, keys in their stored order and
    non-ASCII text kept as is. A value JSON can't carry (``NaN``, bytes, a
    non-scalar key, a cycle) raises, naming *label* and the reference *path*.
    """
    if as_value is None:
        return copy.deepcopy(value)
    if as_value not in REFERENCE_AS_FORMATS:
        raise ValueError(f"{label}: unknown 'as: {as_value}' on '{{from: {path}}}'.")
    try:
        return json.dumps(value, ensure_ascii=False, separators=(",", ":"), allow_nan=False)
    except (TypeError, ValueError) as exc:
        raise ValueError(
            f"{label}: '{{from: {path}, as: json}}' did not serialize to JSON: {exc}"
        ) from exc


def _resolve_reference(ctx: Mapping[str, Any], path: str) -> Any:
    """Walk *path* through mappings (by key) and lists (by integer index).

    Returns None when any segment is missing, like an unset template path.
    """
    current: Any = ctx
    for part in path.split("."):
        if isinstance(current, Mapping):
            if part not in current:
                return None
            current = current[part]
        elif isinstance(current, (list, tuple)):
            try:
                current = current[int(part)]
            except (ValueError, IndexError):
                return None
        else:
            return None
    return current


def _render_inputs(
    inputs: dict[str, Any],
    ctx: dict[str, Any],
    *,
    declared: dict[str, str] | None = None,
    known_names: frozenset[str] = frozenset(),
) -> dict[str, Any]:
    """Render input values for a child run.

    A by-reference input (``{from: <path>}``) passes the resolved value itself,
    deep-copied so the child can never alias parent state. Strings are
    Mustache-rendered (``{{> name}}`` expanded against *declared* — the
    *parent's* own declared prompts, #396); anything else passes through
    unchanged.
    """
    rendered: dict[str, Any] = {}
    for key, value in inputs.items():
        path = reference_path(value)
        if path is not None:
            resolved = _resolve_reference(ctx, path)
            as_value = reference_as(value)
            if as_value is not None and resolved is not None:
                rendered[key] = serialize_reference(
                    resolved,
                    as_value=as_value,
                    label=f"inputs.{key}",
                    path=path,
                )
            else:
                rendered[key] = copy.deepcopy(resolved)
        elif isinstance(value, str):
            rendered[key] = render_with_composition(
                value, ctx, declared=declared, known_effect_names=known_names, label=f"inputs.{key}"
            )
        else:
            rendered[key] = value
    return rendered


def _unresolved_references(
    inputs: dict[str, Any], rendered: dict[str, Any]
) -> dict[str, str]:
    """``{input_name: path}`` for every by-reference input that resolved to nothing."""
    unresolved: dict[str, str] = {}
    for key, value in inputs.items():
        path = reference_path(value)
        if path is not None and rendered.get(key) is None:
            unresolved[key] = path
    return unresolved


def _record_children_enabled(runtime_config: Mapping[str, Any]) -> bool:
    """True when ``runtime.state.record_children`` asks for complete child records."""
    state_cfg = runtime_config.get("state")
    return isinstance(state_cfg, Mapping) and bool(state_cfg.get("record_children"))


def _graft_child_record(node: dict[str, Any], child_state: Mapping[str, Any]) -> None:
    """Keep the child's effects under the use node, in the shape live state shows them."""
    child_prime = child_state.get(_CHILD_ROOT)
    if not isinstance(child_prime, dict):
        return
    for key, val in child_prime.items():
        if key in ("value", "meta"):
            continue
        node[key] = val
    _put_records(node["meta"], _records_of_child(child_prime))


class ChildChangedError(BaseException):
    """The step that the run starts from (``--from``) can't be found any more: what a
    ``use`` runs isn't what ran when the state was saved, or a loop or a reflector has
    fewer passes now. A ``BaseException``: no ``on_error`` and no ``retries`` may pass
    it over or run something else instead."""


def _take_child_record(node: dict[str, Any]) -> dict[str, Any]:
    """Remove the child effects a saved record left under *node*, and return them, in
    the form of a child's root."""
    records = _records_of(node)
    _put_records(node["meta"], {})
    if records.pop("child_finished", None) is True:
        records["completed_at"] = True
    keys = [key for key in node if key not in ("value", "meta")]
    return {"meta": records, **{key: node.pop(key) for key in keys}}


def _child_record_copy(child_store: Store | None) -> dict[str, Any]:
    """The child's effects as one attempt left them, in their saved form.

    A copy, so nothing a later attempt does reaches it; a named loop's
    ``last`` is written as its ``{"$ref": "iter_<N>"}`` reference, the form
    saved state gives it.
    """
    from .saved_state import compact_last_aliases

    if child_store is None:
        return {}
    child_prime = child_store.state.get(_CHILD_ROOT)
    if not isinstance(child_prime, dict):
        return {}
    record = {
        key: value for key, value in child_prime.items() if key not in ("value", "meta")
    }
    return compact_last_aliases(copy.deepcopy(record))


def _attempt_entry(
    *,
    created_at: str | None,
    completed_at: str | None,
    value: Any,
    error: str | None,
    child_errors: list[dict[str, Any]] | None,
    expect: Any,
    children: dict[str, Any] | None,
) -> dict[str, Any]:
    """One ``meta.attempts`` entry: what the node held when that attempt ended."""
    entry: dict[str, Any] = {
        "created_at": created_at,
        "completed_at": completed_at,
        "value": copy.deepcopy(value),
        "error": error,
        "child_errors": child_errors,
        "expect": copy.deepcopy(expect),
    }
    if children is not None:
        entry["children"] = children
    return entry


def _write_attempts(meta: dict[str, Any], attempts: list[dict[str, Any]]) -> None:
    """``meta.attempts``, always written as the last key of *meta*."""
    meta.pop("attempts", None)
    meta["attempts"] = list(attempts)


_UNSAVEABLE = object()


def _saved_form(value: Any) -> Any:
    """*value* as it reads back from saved state (JSON), or a sentinel when it can't be saved."""
    from .saved_state import json_safe_default

    try:
        return json.loads(json.dumps(value, sort_keys=True, default=json_safe_default))
    except (TypeError, ValueError):
        return _UNSAVEABLE


@dataclass(frozen=True)
class _SavedChildRun:
    """What a saved, unfinished ``use`` node says about its child's last run.

    ``cof run --resume`` continues inside the child (#567) only when the child
    would run the same document (``meta.orchestration_sha256``) with the same
    inputs (``meta.inputs``) as the run that left the record; otherwise the
    record is stale and the child runs from its start. A child whose output
    the ``use``'s own ``expect:`` judged false (``meta.expect.result``) runs
    from its start too: reused whole, it would hand the same output to the
    same check and fail again on every resume. An ``expect`` that raised
    (its adapter call failed) recorded no result, so the finished child is
    reused and only the check runs again.
    """

    inputs: Any
    orchestration_sha256: Any
    expect_failed: bool = False
    #: After a restart: what the ``expect:`` of this try had said already.
    expect: dict[str, Any] | None = None
    #: Those that had failed before the one in which the run ended.
    attempts: Sequence[dict[str, Any]] = ()

    @classmethod
    def of(
        cls, node: dict[str, Any], *, record_children: bool, after_restart: bool
    ) -> _SavedChildRun | None:
        """None if nothing in *node* can be gone on with. A ``use`` that has ended keeps
        its child's steps only with *record_children* (or as its output). While it runs,
        the state has them in any case (#1230)."""
        meta = node["meta"]
        has_ended = bool(meta.get("completed_at"))
        if has_ended and not record_children:
            return None
        waited_for_next_attempt = not has_ended and bool(meta.get("error"))
        if waited_for_next_attempt:
            _take_child_record(node)  # That one begins with nothing.
        attempts = meta.get("attempts")
        if has_ended or not isinstance(attempts, list):
            attempts = []
        expect = meta.get("expect")
        has_said = isinstance(expect, dict) and "result" in expect and not waited_for_next_attempt
        return cls(
            inputs=meta.get("inputs"),
            orchestration_sha256=meta.get("orchestration_sha256"),
            expect_failed=isinstance(expect, dict)
            and not expect.get("result")
            and not waited_for_next_attempt
            and not after_restart,
            expect=copy.deepcopy(expect) if after_restart and has_said else None,
            attempts=[each for each in attempts if isinstance(each, dict)],
        )

    def matches(self, *, digest: str, inputs: dict[str, Any]) -> bool:
        if self.expect_failed:
            return False
        if not self.orchestration_sha256 or self.orchestration_sha256 != digest:
            return False
        if not isinstance(self.inputs, dict):
            return False
        saved = _saved_form(self.inputs)
        return saved is not _UNSAVEABLE and saved == _saved_form(inputs)


def _canonical_json_digest(doc: dict[str, Any]) -> str:
    """The sha256 a reflector-generated document's ``meta.orchestration_sha256``
    records: canonical JSON, not the document's own (nonexistent) YAML text.

    Compact separators, and keys pre-sorted by :func:`canonical_key_order`
    (then written with ``sort_keys=False``, which only ever affects an
    unordered ``dict`` literal, never this one) so the digest never
    depends on the model's own key order, matching on both engines.
    """
    canonical = json.dumps(
        canonical_key_order(doc),
        sort_keys=False,
        separators=(",", ":"),
        ensure_ascii=False,
        default=str,
    )
    return hashlib.sha256(canonical.encode("utf-8")).hexdigest()


def _validate_inline_document(
    parsed: Any, runtime_config: Mapping[str, Any] | None = None
) -> tuple[bool, list[str]]:
    """Validate an already-parsed document the way :func:`_validate_inline_yaml`
    validates text — shared by an ordinary ``inline:`` child (parsed from its
    own rendered text) and a reflector's generated plan (handed over as a
    document object, never dumped to YAML and reparsed). *runtime_config* is that
    of the run: its ``rules:`` are proven for the settings there, and its own paths
    lead from the folder of the document around it.

    Returns (ok, errors) where errors is a list of human-readable messages.
    """
    if not isinstance(parsed, dict):
        return False, ["Inline orchestration must be a YAML mapping with an 'effects' key."]

    if "effects" not in parsed:
        return False, ["Inline orchestration is missing required 'effects' key."]

    runtime = dict(runtime_config or {})
    folder, came_in = runtime.get("_orchestration_dir"), runtime.get(LIBRARY_ROOT_KEY)
    errors = structural_errors(parsed) or broken_rules(
        parsed, root_path=None, runtime=runtime, came_in=Path(came_in) if came_in else None,
        folder=Path(folder) if folder else None,
    )  # fmt: skip
    return (len(errors) == 0), errors


def _validate_inline_yaml(
    yaml_text: str, runtime_config: Mapping[str, Any] | None = None
) -> tuple[bool, list[str]]:
    """Validate an inline YAML string the way ``cof check`` validates a file.

    A repeated key, a near-miss unknown key, or a schema violation fails it
    (see ``core.document_check``).

    Returns (ok, errors) where errors is a list of human-readable messages.
    """
    import yaml as _yaml  # type: ignore[import-untyped]

    try:
        parsed = load_yaml(yaml_text)
    except _yaml.YAMLError as e:
        return False, [f"YAML parse error: {e}"]

    return _validate_inline_document(parsed, runtime_config)


def _clean_yaml_fences(text: str) -> str:
    """Strip markdown code fences and YAML document separators from LLM output."""
    lines = []
    for line in text.splitlines():
        stripped = line.strip()
        if stripped.startswith("```"):
            continue
        if stripped == "---":
            continue
        lines.append(line)
    return "\n".join(lines).strip()


def resolve_filesystem_use_path(
    value: str, *, document_dir: Path | None, came_in: Path | None = None
) -> Path | None:
    """Resolve a `path:`/legacy `orchestration:` use effect's reference
    against the filesystem only: absolute, relative to *document_dir* (the
    directory of the document carrying the use effect), then cwd-relative. So
    what a document runs doesn't depend on where it is started from, as long as
    the file is beside it (#1123). A library's document (*came_in*: the folder
    it came in) finds what it brought along, in either place, ahead of any other
    file.

    The chain `UseRuntime._resolve_orchestration` tries before any library
    fallback, for either field -- shared so a static walk of these children
    (`core.cycle_check`) can't drift from what a run actually does. None
    when nothing resolves on disk; the caller decides what that means (an
    outright failure for `path:`, a library fallback for the deprecated
    `orchestration:` field).
    """
    if (own := _own_file(value, document_dir, came_in)) is not None:
        return own
    candidates = [Path(value)]
    # Where both are one folder, the file keeps the name that it was given.
    if document_dir is not None and not _is_working_directory(document_dir):
        candidates.insert(0, document_dir / value)
    return next((candidate for candidate in candidates if os.path.isfile(candidate)), None)


def resolve_use_file(
    field: str, value: str, *, document_dir: Path | None, came_in: Path | None = None
) -> Path | None:
    """:func:`resolve_filesystem_use_path` for the *field* that names the file:
    ``path``, or the deprecated ``orchestration``. In a library's document, a
    plain name in that one (:func:`is_surely_a_path`) is a file that it brought
    along or else a library entry, never one of the user's files."""
    if field == "orchestration" and came_in is not None and not is_surely_a_path(value):
        return _own_file(value, document_dir, came_in)
    return resolve_filesystem_use_path(value, document_dir=document_dir, came_in=came_in)


def is_surely_a_path(value: str) -> bool:
    """Whether an ``orchestration:`` can't be the name of a library entry: it
    ends like a document's file, is a whole path or has a ``..`` in it."""
    from ..cli.orchestration_loader import ORCHESTRATION_SUFFIXES

    path = Path(value)
    is_a_file = path.suffix.lower() in ORCHESTRATION_SUFFIXES
    return is_a_file or path.is_absolute() or ".." in path.parts


def _own_file(value: str, document_dir: Path | None, came_in: Path | None) -> Path | None:
    """The file that a library's document names and that it brought along: beside
    it, or else from the working directory. Both go before any file of the
    user's, or what runs would tell the document whether they have that one."""
    if came_in is None:
        return None
    beside = [document_dir / value] if document_dir is not None else []
    for own in (*beside, Path(value)):
        # (`os.path.isfile`: a folder that the user can't enter has no files,
        # where `Path.is_file` would tell that it is there.)
        if os.path.isfile(own) and leads_into(own, came_in):
            return own
    return None


def _is_working_directory(folder: Path) -> bool:
    try:
        return os.path.samefile(folder, os.curdir)
    except OSError:
        return False


def two_files_warning(
    name: str,
    value: str,
    *,
    document: str | None,
    document_dir: Path | None,
    came_in: Path | None = None,
) -> str | None:
    """What `cof check` and a run say when *value* is one file beside the
    document and another in the working directory; ``None`` when it isn't.
    *document* is the path of the document carrying the use effect, links
    followed. A library's document that takes its own file has no choice to
    be told about."""
    if document_dir is None or _own_file(value, document_dir, came_in) is not None:
        return None
    # (As the lookup has them: a `/` at the end of *value* says nothing.)
    beside, here = document_dir / value, Path(value)
    if not (os.path.isfile(beside) and os.path.isfile(here)):
        return None
    try:
        if os.path.samefile(beside, here):
            return None
    except OSError:
        return None
    shown = _seen_from_here(Path(document)) if document else "the document"
    return (
        f"use '{name}': {value!r} is beside {shown} and in the working directory. "
        f"The run takes {_seen_from_here(beside)}."
    )


def _seen_from_here(file: Path) -> str:
    """*file* as a path from the working directory, if it is in there."""
    file, here = in_its_folder(file), followed(os.curdir)
    return str(file.relative_to(here) if path_is_inside(file, here) else file)


def ref_not_found_message(
    name: str, value: str, registry: LibraryRegistry, *, came_in: Path | None
) -> str:
    """The run's own message when no library of *registry* has a `use: ref:` --
    shared with `core.library_ref.check_use_refs`, which says it before the run.
    Which libraries the user has is not for a library's document (*came_in*: the
    folder it came in) to know.
    """
    names = f" ({', '.join(registry.source_names) or 'none'})" if came_in is None else ""
    return (
        f"Use effect '{name}': ref '{value}' did not resolve "
        f"in any configured library source{names}. "
        "Run `cof list` to see available entries."
    )


def path_not_found_message(name: str, value: str) -> str:
    """The run's own message when a `use: path:` value resolves nowhere on
    disk -- shared with `core.cycle_check.check_use_path_children` so the
    two surfaces can't drift apart (#832).
    """
    return (
        f"Use effect '{name}': path '{value}' not found "
        "(checked absolute, parent-orchestration-relative, and cwd-relative)."
    )


def orchestration_not_found_message(name: str, value: str) -> str:
    """The run's own message when the deprecated `use: orchestration:`
    field resolves neither on disk nor in the library -- shared with
    `core.cycle_check.check_use_path_children` (#832).
    """
    return (
        f"Use effect '{name}': orchestration '{value}' not found. "
        "Provide a valid file path or a bundled orchestration name "
        "(run `cof list` to see available names)."
    )


@dataclass(frozen=True)
class UseDefinition:
    name: str
    ref: str | None = None
    path: str | None = None
    orchestration: str | None = None
    inline: str | None = None
    #: A reflector's generated plan, already parsed and normalized
    #: (``core.reflector._extract_done_flag``) — never set by a document
    #: author, and mutually exclusive with ``inline`` (only ``ReflectorRuntime``
    #: builds a ``UseDefinition`` with this set, always alongside
    #: ``force_generated=True``). Every string leaf renders through Mustache
    #: the same way ``inline``'s own text does (:mod:`core.child_templates`),
    #: but unlike ``inline`` there is no YAML dump-and-reparse: the document
    #: itself (keys included) is never rendered as a whole, so the plan runs
    #: with its keys in the order the model wrote them. Its own
    #: ``meta.orchestration_sha256`` is the sha256 of its canonical JSON text
    #: (:func:`_canonical_json_digest`) rather than of rendered YAML text.
    inline_document: dict[str, Any] | None = None
    inputs: dict[str, Any] | None = None
    #: name -> state path. Values may be the canonical ``{path: ...}`` object
    #: or the bare-path shorthand; both normalize through ``core.outputs``.
    outputs: dict[str, Any] | None = None
    validate: bool = True
    on_error: Literal["fail", "skip", "continue"] = "fail"
    description: str | None = None

    # `cof run --resume` (#590): 'restart' runs an unfinished saved use's
    # child from its start in a fresh state, even when what the saved state has
    # of the child matches.
    resume: ResumeMode = "continue"

    # Reliability (#273) — same key names, default and backoff as prompts
    # (see core.prompt.RetryPolicyDef). None: one attempt, no retry. A
    # retry re-runs the whole child orchestration from scratch.
    retries: RetryPolicyDef | None = None

    # Output check (#273), run after a successful child run — see core.expect.
    expect: ExpectDef | None = None

    # False = skip execution and write a disabled node (see core.disabled).
    enabled: bool = True

    #: Whether the document that carries this effect is trusted (run by path),
    #: set from its compile context. A child named by ``path:`` gets this trust,
    #: so a prompt's ``file: {from: ...}`` there may name any ``within`` (#578);
    #: a child resolved through the library is always limited.
    parent_trusted: bool = False

    # Generated-document ceiling (#772): the tool providers this effect's
    # own, literal 'allow_tools:' field allows beyond the enclosing
    # document's own static providers, for an inline child that counts as
    # generated. Never set from a rendered value, params_json or state —
    # compiler._compile_use rejects anything else at compile time.
    allow_tools: frozenset[str] = frozenset()

    #: True only for the synthetic 'use' a reflector builds to run its own
    #: generated plan (#772) — never set by a document author. A reflector's
    #: plan has no unrendered template of its own to compare against, so it
    #: is unconditionally generated, unlike an ordinary 'inline:' child (see
    #: ``generated_doc.is_generated_inline``).
    force_generated: bool = False

    #: The dotted state path of the effect that actually generated this
    #: child, named in a generated-document refusal so the fix is
    #: actionable (#772) -- ``None`` for an ordinary 'use' effect (its own
    #: node path is the generating effect); set by ``ReflectorRuntime`` to
    #: the reflector's own path for its synthetic 'use'.
    generating_effect_path_override: str | None = None

    # An optional Mustache template (#861), rendered against the same
    # context the child's own inputs render against, right before this
    # use's own start fires. See core.label.render_effect_label.
    label: str | None = None

    #: What a profile's ``effects.<path>`` says for this step (#1115), never
    #: the document: the model and the adapter (or ``adapter:model``) that the
    #: called document runs with, where its own steps name none.
    model: str | None = None
    provider: str | None = None


@dataclass(frozen=True)
class _ChildModel:
    """The adapter and the model that a called document runs with."""

    adapter: Adapter
    model: str
    model_locked: bool
    timeout_seconds: int | None


class UseRuntime:
    """
    Executes a UseDefinition: resolves an orchestration reference, runs it
    in an isolated state, and maps outputs back to the parent store.
    """

    def __init__(
        self,
        definition: UseDefinition,
        *,
        adapter: Adapter,
        model: str,
        model_locked: bool = False,
        runtime_config: dict[str, Any] | None = None,
        dry_run: bool = False,
        timeout_seconds: int | None = None,
        verbose: bool = False,
        # See DynamicRuntime: gates the loop-progress line, forwarded the
        # same way ``verbose`` is to the composed child orchestration.
        progress_display: bool = False,
        depth: int = 0,
        cb_start: Callable[[], None] | None = None,
        cb_done: Callable[[str], None] | None = None,
        cb_error: Callable[[str], None] | None = None,
        display_name: str | None = None,
        ancestors: list | None = None,
        resume: Resume = False,
        only_looks: bool = False,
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
        self.cb_start = cb_start
        self.cb_done = cb_done
        self.cb_error = cb_error
        self.display_name = display_name or definition.name
        self._ancestors = ancestors or []
        # Pin recorded when `ref:` resolved through a library source, mirrored
        # onto the effect's meta for per-effect introspection.
        self._pin: dict[str, Any] | None = None
        # ``cof run --resume`` (#567, #1230): the child's steps that the saved
        # node has let the child continue at its first unfinished one instead
        # of starting over.
        self.resume = resume
        #: Nothing runs, so there is nothing to warn about yet.
        self.only_looks = only_looks
        #: Why the child was refused before any step of it could run, each reason
        #: by itself. None if it began, whatever became of it then.
        self.refused: list[str] | None = None

    def _resolve_orchestration(self) -> Path:
        """Resolve orchestration reference to a file path
        (:meth:`_find_orchestration`), recording the pin of a library entry."""
        found = self._find_orchestration()
        if isinstance(found, Path):
            self._warn_of_two_files()
            return found
        self._record_library_entry(found)
        return found.path

    def _find_orchestration(self) -> Path | ResolvedRef:
        """The file that this effect names, or the library entry. Raises
        ``ValueError`` when there is none.

        Field-driven resolution:
          - ref: library lookup across every configured source — bare names by
            source precedence, `source:name` exactly. Remote resolutions record
            their commit pin so the run is reproducible from cache.
          - path: filesystem path (absolute, parent-orchestration-relative, or cwd-relative)
          - orchestration (deprecated): try filesystem first, then the library — same
            chain as the legacy field semantics. A plain name in a library's
            document is never one of the user's files (:func:`resolve_use_file`).
        """
        from .library_ref import build_registry

        if self.defn.ref:
            entry = self._find_library_entry(self.defn.ref)
            if entry is not None:
                return entry
            registry = build_registry(self.runtime_config)
            raise ValueError(
                ref_not_found_message(
                    self.defn.name, self.defn.ref, registry, came_in=self._came_in()
                )
            )

        if self.defn.path:
            resolved_path = self._find_file("path", self.defn.path)
            self._check_file_reach(self.defn.path, resolved_path)
            if resolved_path is not None:
                return resolved_path

            raise ValueError(path_not_found_message(self.defn.name, self.defn.path))

        # Deprecated `orchestration` field: legacy fallback chain.
        legacy = self.defn.orchestration
        if legacy:
            resolved_path = self._find_file("orchestration", legacy)
            # (A file that the document may not open is as good as none, or
            # what runs would tell it that there is one.)
            if resolved_path is None or not self._may_open(resolved_path):
                bundled = self._find_library_entry(legacy)
                if bundled is not None:
                    return bundled

            if is_surely_a_path(legacy):
                self._check_file_reach(legacy, resolved_path)
            if resolved_path is not None:
                return resolved_path

            raise ValueError(orchestration_not_found_message(self.defn.name, legacy))

        raise ValueError(
            f"Use effect '{self.defn.name}': no reference field set "
            "(expected one of ref/path/orchestration)."
        )

    def _came_in(self) -> Path | None:
        """The folder that the enclosing library document came in; ``None``
        for the user's own."""
        came_in = self.runtime_config.get(LIBRARY_ROOT_KEY)
        return Path(came_in) if came_in is not None else None

    def _find_file(self, field: str, value: str) -> Path | None:
        parent_dir = self.runtime_config.get("_orchestration_dir")
        return resolve_use_file(
            field,
            value,
            document_dir=Path(parent_dir) if parent_dir else None,
            came_in=self._came_in(),
        )

    def _warn_of_two_files(self) -> None:
        """Once in a run for each use, however often it runs."""
        from .library_ref import is_first_time

        if self.only_looks:
            return
        parent_dir = self.runtime_config.get("_orchestration_dir")
        warning = two_files_warning(
            self.defn.name,
            self.defn.path or self.defn.orchestration or "",
            document=self.runtime_config.get(DOCUMENT_PATH_KEY),
            document_dir=Path(parent_dir) if parent_dir else None,
            came_in=self._came_in(),
        )
        if warning is not None and is_first_time(self.runtime_config, warning):
            logger.warning("%s", warning)

    def _check_file_reach(self, value: str, resolved: Path | None) -> None:
        """A file outside the folder that a library document came in is one
        of the user's: before it is opened, the document needs ``fs-read``,
        as :func:`circuitry.cli.document_consent.required_capabilities`
        counts it. One that is nowhere (*resolved* is ``None``) gets the same
        answer, or the document could tell which files the user has."""
        from ..capability_gate import require_within_ceiling
        from ..plugins.capabilities import FS_READ

        if self._came_in() is None or (resolved is not None and self._is_its_own(resolved)):
            return
        require_within_ceiling(
            f"use '{self.defn.name}': {value!r}, not in the document's own folder,",
            frozenset({FS_READ}),
            self.runtime_config,
        )

    def _is_its_own(self, file: Path) -> bool:
        """Whether *file* is in the folder that the enclosing library
        document came in."""
        came_in = self._came_in()
        return came_in is not None and leads_into(file, came_in)

    def _may_open(self, file: Path) -> bool:
        """Whether the enclosing document may open *file*."""
        return self._came_in() is None or self._is_its_own(file) or self._may_read_files()

    def _may_read_files(self) -> bool:
        """Whether the enclosing document may read the user's files."""
        from ..capability_gate import capabilities_beyond_ceiling
        from ..plugins.capabilities import FS_READ

        return not capabilities_beyond_ceiling(frozenset({FS_READ}), self.runtime_config)

    def _find_library_entry(self, ref: str) -> ResolvedRef | None:
        """Resolve through the library registry.

        A never-fetched source raises with the `cof library refresh` command
        needed — validate/preflight normally catches that first, so reaching it
        here means the cache went away between check and run.
        """
        from .library_ref import LibraryRefError, build_registry, resolve_ref

        registry = build_registry(self.runtime_config)
        came_in = self._came_in()
        if came_in is not None and not self._may_read_files():
            registry = registry.without_links_out(came_in)
        try:
            return resolve_ref(ref, registry=registry)
        except LibraryRefError as exc:
            if came_in is not None:
                return None  # Which library isn't there yet isn't its to know.
            raise ValueError(f"Use effect '{self.defn.name}': {exc}") from exc

    def _record_library_entry(self, resolved: ResolvedRef) -> None:
        from .library_ref import record_pin

        record_pin(self.runtime_config, resolved)
        self._pin = resolved.as_pin()
        if resolved.ambiguous_sources and not self.only_looks:
            logger.warning(
                "use '%s': ref %r matched multiple sources; using %s:%s (also in: %s)",
                self.defn.name,
                resolved.ref,
                resolved.source,
                resolved.ref,
                ", ".join(resolved.ambiguous_sources),
            )

    def _check_plan_documents(
        self, plan: dict[str, Any], runtime_config: dict[str, Any]
    ) -> None:
        """Refuse a reflector's *plan* that uses a document which isn't there,
        before any of its steps runs. Each one is looked up as its own step
        would (:meth:`_find_orchestration`), so that a library's document
        reads here what it would read there. Nothing is fetched for it."""
        from .cycle_check import _text_in, uses_that_must_resolve

        errors: list[str] = []
        for effect in uses_that_must_resolve(plan):
            step = UseRuntime(
                UseDefinition(
                    name=_text_in(effect, "name") or "use",
                    ref=_text_in(effect, "ref"),
                    path=_text_in(effect, "path"),
                    orchestration=_text_in(effect, "orchestration"),
                ),
                adapter=self.adapter,
                model=self.model,
                runtime_config=runtime_config,
            )
            try:
                step._find_orchestration()
            except ValueError as exc:
                errors.append(str(exc))
        if errors:
            self.refused = errors
            raise ValueError("; ".join(errors))

    def _confinement_root_for(self, document_dir: Path) -> Path:
        """The project a `{file: ...}` prompt source in this child must stay
        inside (#396).

        A `ref:` resolved from a remote (github) source is confined to that
        source's own cached tree at the pinned commit — ``self._pin``'s
        ``cache_path``, recorded by ``_record_library_entry`` — and so is a
        file that such a document names by `path:` in turn. Anything else
        (a `path:`/legacy `orchestration:` field, or a `ref:` served from a
        folder/curation source already on disk) is treated like an ordinary
        filesystem document: confined to the nearest
        ``circuitry.config.json``/``config.json`` at or above it, or its own
        directory when there is none (``core.prompt_files``).
        """
        from ..cli.library_sources import child_confinement_root

        if self._pin is not None and self._pin.get("cache_path"):
            return Path(str(self._pin["cache_path"]))
        return child_confinement_root(
            document_dir,
            runtime=self.runtime_config,
            came_in=self._came_in() if self._pin is None else None,
        )

    def _content_digest(
        self,
        resolved_path: Path,
        child_orch: dict[str, Any],
        *,
        file_cache: dict[Path, bytes] | None = None,
    ) -> str:
        """SHA-256 of *resolved_path*'s bytes, plus every prompt file it
        references (``core.prompt_compose.document_content_digest``): what the
        ``use`` node records of the child it ran. *file_cache*,
        when given, is this child's single on-disk read for its whole
        load/consent/compile cycle (#405) — the same one its own compile
        step reads through later, so this digest and that compile step
        never see different bytes for the same file.
        """
        from .prompt_compose import document_content_digest

        document_dir = document_folder(resolved_path)
        return document_content_digest(
            resolved_path,
            child_orch,
            confinement_root=self._confinement_root_for(document_dir),
            file_cache=file_cache,
        )

    def _check_interface(
        self,
        orch: dict[str, Any],
        rendered_inputs: dict[str, Any],
        unresolved: dict[str, str] | None = None,
    ) -> dict[str, str] | None:
        """Validate inputs and auto-generate output mapping from interface declaration.

        Returns auto-generated outputs dict if interface has outputs and the use
        effect has no explicit outputs mapping, otherwise None.
        """
        interface = orch.get("interface")
        if not isinstance(interface, dict):
            return None

        # A by-reference input (`{from: path}`) that resolved to nothing is a
        # distinct failure from a plain missing input — name the path it came
        # from. Checked first: `rendered_inputs` always carries the key in
        # this case (as `None`), so the shared required-input check below
        # never sees it as missing.
        iface_inputs = interface.get("inputs")
        if isinstance(iface_inputs, dict) and unresolved:
            for key, spec in iface_inputs.items():
                if isinstance(spec, dict) and spec.get("required") and key in unresolved:
                    raise ValueError(
                        f"Use effect '{self.defn.name}': required input '{key}' "
                        f"resolved to nothing from '{unresolved[key]}'."
                    )

        check_interface_inputs(
            interface, rendered_inputs, label=f"Use effect '{self.defn.name}': "
        )

        # Auto-generate output mapping if not explicitly provided
        if self.defn.outputs is not None:
            return None  # explicit mapping takes precedence

        # Same canonical shape as `use.outputs`: objects with a `path`, with
        # the bare-string shorthand accepted too (see core.outputs).
        iface_outputs = normalize_outputs(
            interface.get("outputs"),
            context=f"Use effect '{self.defn.name}': child interface.outputs",
        )
        return iface_outputs or None

    def _load_child_orch(
        self,
        ctx: dict[str, Any],
        *,
        file_cache: dict[Path, bytes],
        clashes: list[str] | None = None,
    ) -> tuple[dict[str, Any], str, str, str]:
        """Load the child orchestration dict, a display label, a cycle-identity
        string, and the SHA-256 identifying it.

        Returns (orch_dict, label, identity, sha256).
        For file-based: identity is the absolute resolved path; the digest is of the file's bytes.
        For inline: identity is 'inline:<sha256-of-cleaned-yaml>'; the digest is of that YAML.
        For inline_document (a reflector's generated plan): identity is
        'inline:<sha256-of-canonical-json>'; the digest is of the rendered
        document's own canonical JSON text (:func:`_canonical_json_digest`) —
        there is no YAML text to hash, since this path never dumps one.

        *file_cache* is this one call's own load/digest cycle (#405): the
        caller owns its lifetime and decides what shares it. A dispatch
        (`execute`) builds one cache and reuses it across every retry
        attempt of the same child, so a consent decision made from the
        first attempt's bytes stays valid for every later one; a one-off
        skip-check (`resolved_inputs_match_recorded`) builds its own,
        thrown away right after. Never carried on `runtime_config` — a
        cache that outlived one load/digest/compile cycle let a dispatch
        re-run against bytes a consent decision never saw (#405).

        *clashes* gets the tags of an inline child that name one of its steps
        as well as one of the document around it.
        """
        if self.defn.inline_document is not None:
            rendered = render_child_document(
                self.defn.inline_document,
                ctx,
                declared=declared_prompts(self.runtime_config),
                known_effect_names=known_effect_names(self.runtime_config),
                clashes=clashes if clashes is not None else [],
            )
            if self.defn.validate:
                ok, errors = _validate_inline_document(rendered, self.runtime_config)
                if not ok:
                    self.refused = errors
                    raise ValueError(
                        "Inline orchestration validation failed:\n"
                        + "\n".join(f"  - {e}" for e in errors)
                    )
            if not isinstance(rendered, dict):
                raise ValueError(
                    "Inline orchestration must be a YAML mapping with an 'effects' key."
                )
            digest = _canonical_json_digest(rendered)
            return rendered, "inline", f"inline:{digest[:16]}", digest

        if self.defn.inline is not None:
            # Render Mustache template against parent context
            problems: list[str] = []
            try:
                child = render_child_text(
                    self.defn.inline,
                    ctx,
                    declared=declared_prompts(self.runtime_config),
                    known_effect_names=known_effect_names(self.runtime_config),
                    clean=_clean_yaml_fences,
                    clashes=clashes if clashes is not None else [],
                )
            except yaml.YAMLError as e:
                if not self.defn.validate:
                    raise
                problems = [f"YAML parse error: {e}"]
            else:
                # Validate against schema
                if self.defn.validate:
                    _, problems = (
                        _validate_inline_yaml(child.text, self.runtime_config)
                        if child.document is None
                        else _validate_inline_document(child.document, self.runtime_config)
                    )
            if problems:
                raise ValueError(
                    "Inline orchestration validation failed:\n"
                    + "\n".join(f"  - {e}" for e in problems)
                )

            parsed = load_yaml(child.text) if child.document is None else child.document
            if not isinstance(parsed, dict):
                raise ValueError("Inline orchestration must be a YAML mapping with an 'effects' key.")
            digest = hashlib.sha256(child.text.encode("utf-8")).hexdigest()
            return parsed, "inline", f"inline:{digest[:16]}", digest

        # File-based resolution
        from ..cli.orchestration_loader import load_orchestration_file

        resolved_path = self._resolve_orchestration()
        identity = str(document_path(resolved_path))
        # *file_cache* is this call's own load/digest cycle (#405) — shared
        # with the compile step further down `execute` (and with every
        # retry attempt that calls back in here), so neither reads this
        # child's own file, or any prompt file it references, more than
        # once for the cycle the caller built it for.
        child_orch = load_orchestration_file(resolved_path, file_cache=file_cache)
        digest = self._content_digest(resolved_path, child_orch, file_cache=file_cache)
        # A path/ref child gets the same structural check `cof check` gives a
        # file named on the command line — `cof check` on the parent never
        # loads it, and nothing else would before it runs.
        if self.defn.validate:
            errors = structural_errors(child_orch) or broken_rules(
                child_orch, root_path=resolved_path, runtime=self.runtime_config,
                came_in=self._came_in(),
            )  # fmt: skip
            if errors:
                raise ValueError(
                    f"Orchestration {resolved_path} validation failed:\n"
                    + "\n".join(f"  - {e}" for e in errors)
                )
        return child_orch, str(resolved_path), identity, digest

    def _check_allowlists(self, child_orch: dict[str, Any], label: str) -> None:
        """Refuse a child that references an adapter or tool the run disallows.

        Checked as the child loads, before any of it runs — inline and
        generated children only exist from here on, so no earlier check can
        see them. The factories still gate every build as a backstop.

        A child's own top-level ``adapter:`` is not judged: the child runs on
        the adapter object its parent already built (see ``execute`` below),
        never on a build from its own ``adapter:`` field, so that field is
        dead text. Its prompt ``provider:`` tokens are real references and are
        still checked.
        """
        from ..allowlist_gate import AllowlistError, allowed_adapters, allowed_tools
        from ..cli.allowlist import orchestration_denials

        denials = orchestration_denials(
            child_orch,
            enabled_adapters=allowed_adapters(self.runtime_config),
            enabled_tools=allowed_tools(self.runtime_config),
            skip_templated=True,
            include_document_adapter=False,
        )
        if denials:
            self.refused = denials
            raise AllowlistError(
                f"use '{self.defn.name}': child {label} failed allowlist "
                "enforcement: " + "; ".join(denials)
            )

    def _check_generated_document(
        self, child_orch: dict[str, Any], *, absolute_node_path: str
    ) -> tuple[bool, frozenset[str], frozenset[str], str]:
        """Refuse a generated child that widens the shell allowlist, enables
        a service's shell, or uses a tool provider its enclosing document
        does not itself use (#772).

        Checked right after the allowlist gate, before the child is even
        compiled: a generated document (a reflector's plan, or an
        'inline:' child whose structure only exists because it was
        rendered, see ``generated_doc.is_generated_inline``) is judged
        against the document that carries this ``use`` effect.

        Generated-ness is inherited (#772): when the document that carries
        *this* ``use`` effect is itself generated
        (``GENERATED_DOCUMENT_IS_GENERATED_KEY``), every nested child is
        generated too, whatever its own shape looks like -- including a
        ``path:``/``ref:``/``orchestration:`` child, which loads from disk
        but carries no capability ceiling of its own strong enough to stop
        a generated document from using it to escape this one; such a
        child no longer gets a fresh ceiling once its enclosing document is
        generated. Only when the enclosing document is itself *not*
        generated does a ``path:``/``ref:``/``orchestration:`` child stay
        what it always was: its own, independently trusted document. This
        effect's own ``allow_tools`` -- itself part of the enclosing
        generated text when the enclosing document is generated -- can
        never grant anything beyond what the enclosing ceiling already
        allows; naming something beyond it is refused the same way any
        other violation is, rather than silently ignored.

        Returns ``(generated, allowed_providers, allowed_shell_commands,
        generating_effect_path)`` for the caller to install as *this
        child's own* enclosing-document ceiling: a non-generated child gets
        its own, freshly computed providers/shell-commands (it is a
        document in its own right); a generated child inherits the ceiling
        it was just checked against unchanged, never recomputed from its
        own (model-written) text, so a further-nested document inside it
        can't be granted more just because the generated text happens to
        declare more. ``generating_effect_path`` is "" for a non-generated
        child.
        """
        from ..generated_doc import (
            GENERATED_DOCUMENT_IS_GENERATED_KEY,
            GENERATED_DOCUMENT_PROVIDERS_KEY,
            current_shell_allowlist,
            generated_document_errors,
            host_shell_pin,
            is_generated_inline,
            resolved_shell_allowlist,
            static_shell_allowed_commands,
            static_tool_providers,
        )

        enclosing_providers = frozenset(
            self.runtime_config.get(GENERATED_DOCUMENT_PROVIDERS_KEY) or ()
        )
        own_doc_is_generated = bool(
            self.runtime_config.get(GENERATED_DOCUMENT_IS_GENERATED_KEY)
        )

        def _fresh_ceiling() -> tuple[bool, frozenset[str], frozenset[str], str]:
            # A non-generated child is a document in its own right: its own
            # providers/shell-commands are recomputed fresh from its own
            # text, fully resolved (host default/pin included) the same way
            # the root document's own are (`runtime_shim.py`) -- never the
            # bare, unresolved set, or a document two `use` levels down from
            # here would judge its own generated children against a
            # shell allowlist missing the host default and pin entirely.
            return (
                False,
                static_tool_providers(child_orch),
                resolved_shell_allowlist(
                    static_shell_allowed_commands(child_orch),
                    host_pin=host_shell_pin(self.runtime_config),
                ),
                "",
            )

        if self.defn.inline is None and self.defn.inline_document is None:
            # A path/ref/orchestration child loads from disk; it is its own,
            # independently trusted document unless the document that
            # carries this use effect is itself generated, in which case it
            # inherits that document's ceiling unchanged, same as a
            # rendered inline child would.
            if not own_doc_is_generated:
                return _fresh_ceiling()
            generated = True
        elif self.defn.inline is not None:
            generated = (
                own_doc_is_generated
                or self.defn.force_generated
                or is_generated_inline(self.defn.inline, child_orch)
            )
            if not generated:
                return _fresh_ceiling()
        else:
            # inline_document: only ever built by the reflector's own
            # synthetic use, always with force_generated=True -- there is
            # no unrendered template of its own to compare the rendered
            # document's shape against, unlike an author's inline: field.
            generated = own_doc_is_generated or self.defn.force_generated
            if not generated:
                return _fresh_ceiling()

        # Named in a refusal as the generating effect's run-absolute path
        # (#811), not merely relative to a `flow: tree` pass's own
        # isolated store -- the override already carries the absolute
        # path when one is set (e.g. a reflector's synthetic use).
        generating_path = self.defn.generating_effect_path_override or absolute_node_path
        errors: list[str] = []
        overreach = sorted(self.defn.allow_tools - enclosing_providers)
        if own_doc_is_generated and overreach:
            errors.append(
                f"generated effect '{generating_path}' sets allow_tools to include "
                f"{overreach!r}, which the document that generated it was not itself "
                "allowed to use; a document generated at run time can't grant its "
                "own nested effects anything new this way."
            )
        allowed_providers = (
            enclosing_providers
            if own_doc_is_generated
            else enclosing_providers | self.defn.allow_tools
        )
        allowed_shell_commands = current_shell_allowlist(self.runtime_config)
        errors.extend(
            generated_document_errors(
                child_orch,
                allowed_providers=allowed_providers,
                generating_effect_path=generating_path,
                allowed_shell_commands=allowed_shell_commands,
            )
        )
        if errors:
            self.refused = errors
            raise ValueError("; ".join(errors))
        return True, allowed_providers, allowed_shell_commands, generating_path

    def _is_library_child(self, identity: str) -> bool:
        """Whether this child is a library entry: a ``ref:`` one, an
        ``orchestration:`` one that was no file here, so that the library
        resolved it, or a file in the library cache (*identity*, its resolved
        path) that the user's own document names by its path (#337). What a
        library's document names by a path came with it, or is asked about as
        one of the user's files (:meth:`_check_file_reach`)."""
        if self.defn.ref is not None or self._pin is not None:
            return True
        by_path = self.defn.path is not None or self.defn.orchestration is not None
        if not by_path or LIBRARY_ROOT_KEY in self.runtime_config:
            return False
        from .library_ref import build_registry

        return build_registry(self.runtime_config).is_cache_path(Path(identity))

    def _limits_of_child(
        self,
        child_orch: dict[str, Any],
        label: str,
        identity: str,
        *,
        file_cache: dict[Path, bytes],
    ) -> dict[str, Any] | None:
        """Capability consent for this child (#275), checked. Returns what
        differs in its ``runtime_config`` from this document's own; ``None``
        for a child that runs under what already holds.

        **In the user's own document**, which may do anything (#284), a
        library entry (:meth:`_is_library_child`) must already be consented to
        by its own digest, never interactively here — this runs deep in
        execution, possibly off the main thread, and a ``ref:`` value only
        known once a Mustache tag renders is exactly the case
        :func:`circuitry.cli.document_consent.enforce_consent`'s static
        walk up front cannot see. A missing consent always refuses, the same
        non-interactive rule every surface besides an interactive
        ``cof run``/``cof run-library`` gets (#275 rule 5). It then runs under
        its own ceiling, the files approved with it and the folder it came in.

        **In a library's document**, a child is checked against the ceiling
        that this run is already under, the same check a generated plan's tool
        refs get (:func:`circuitry.capability_gate.require_within_ceiling`).
        The yes for the document covers every file and entry it uses, as they
        were. Any other, because only a template names it or because it changed
        since, could steer what the document does with what was approved, even
        one that needs nothing itself: it runs only where nothing holds but
        what this run was given for any document. What the user approved for
        an entry on its own doesn't count here; that yes is not this
        document's to borrow.
        """
        from ..capability_gate import (
            APPROVED_FILES_KEY,
            CAPABILITY_CEILING_KEY,
            CapabilityConsentError,
            allow_hint,
            allowed_for_this_run,
            capability_ceiling,
            is_approved_file,
            require_within_ceiling,
        )
        from ..cli.allowlist import document_capabilities
        from ..cli.config import trust_store_path
        from ..cli.document_consent import (
            DocumentConsentError,
            approval_for,
            consented_capabilities,
            file_digest,
            is_bundled,
            refusal_message,
        )
        from ..cli.library_sources import library_root

        required = document_capabilities(child_orch)
        allowed = allowed_for_this_run(self.runtime_config)
        ceiling = capability_ceiling(self.runtime_config)
        path = Path(label)  # a file's, as it was opened: its suffix is its format
        is_entry = self._is_library_child(identity)
        root = library_root(path, runtime=self.runtime_config) if is_entry else self._came_in()
        installs = {LIBRARY_ROOT_KEY: str(root)} if is_entry else None

        if ceiling is None:
            if installs is None:
                return None
            approval = approval_for(
                path, child_orch, runtime=self.runtime_config, file_cache=file_cache
            )
            consented = (
                consented_capabilities(approval.digest, store_path=trust_store_path())
                or frozenset()
            )
            missing = required - consented - allowed
            if missing:
                raise DocumentConsentError(
                    f"use '{self.defn.name}': child {refusal_message(label, missing)}"
                )
            # Everything consented for its digest, not just `required`: a
            # child with few or no gated tools of its own must not wall off a
            # grandchild that needs more (#275).
            return {
                **installs,
                CAPABILITY_CEILING_KEY: sorted(consented | allowed),
                APPROVED_FILES_KEY: approval.files,
            }

        by_file = self.defn.inline is None and self.defn.inline_document is None
        if by_file and not is_bundled(Path(identity)):
            digest = None
            if root is not None:
                digest = file_digest(path, child_orch, came_in=root, file_cache=file_cache)
            if not is_approved_file(identity, digest, self.runtime_config):
                needs = ceiling | required
                if needs - allowed:
                    raise CapabilityConsentError(
                        f"use '{self.defn.name}': child {label} isn't among the files that were "
                        "approved with this document, as they were: a template named it, or it "
                        f"changed. {allow_hint(needs)}"
                    )
        require_within_ceiling(
            f"use '{self.defn.name}': child {label}", required, self.runtime_config
        )
        return installs

    def _model_for_child(self, child_runtime_config: dict[str, Any]) -> _ChildModel:
        """The run's own adapter and model, or what a profile says for this
        step. A model chosen there is one the user chose, as one for the whole
        run is; *child_runtime_config* is told so."""
        from ..adapters.factory import build_adapter, configured_timeout_seconds
        from ..allowlist_gate import allowed_adapters, require_adapter

        adapter, model, timeout_seconds = self.adapter, self.model, self.timeout_seconds
        adapter_name, _, named_model = (self.defn.provider or "").partition(":")
        adapter_name = adapter_name.strip()
        if adapter_name and adapter_name != getattr(adapter, "name", ""):
            require_adapter(adapter_name, allowed_adapters(child_runtime_config))
            adapter = build_adapter(adapter_name=adapter_name, runtime=child_runtime_config)
            timeout_seconds = configured_timeout_seconds(adapter_name, child_runtime_config)
            global_default = child_runtime_config.get(UNCHOSEN_MODEL_KEY)
            if global_default is not None:
                model = unchosen_model(
                    adapter_name, child_runtime_config, global_default
                ).model
        chosen = named_model.strip() or self.defn.model
        if not chosen:
            return _ChildModel(adapter, model, self.model_locked, timeout_seconds)
        child_runtime_config.pop(UNCHOSEN_MODEL_KEY, None)
        child_runtime_config.pop(CONFIG_DEFAULT_MODEL_KEY, None)
        child_runtime_config[PROFILE_MODEL_KEY] = True
        return _ChildModel(adapter, chosen, True, timeout_seconds)

    def _child_on_write(
        self, store: Store, node: dict[str, Any], node_path: str
    ) -> Callable[[dict[str, Any]], None] | None:
        """The child's ``on_write``: republish the parent run, child included.

        The child writes into its own state, which no parent observer can
        see — so every child write republishes the *parent's* whole-run
        snapshot with the child's effects mirrored under this use effect's
        node. The mirror is built per call and thrown away; the parent state
        dict itself is never touched, which is what keeps child state
        isolated while making it observable.

        The child's snapshot arrives as the callback's argument rather than
        being read back off the child store, so a nested ``use`` — whose own
        wrapper has already mirrored *its* child in — composes to any depth.

        Deep-copies the child's snapshot before grafting it in, the same
        protection :meth:`Store.parallel_branches` gives a tree-flow pass's
        own snapshot: this now fires on every nested effect's start as well
        as every ``set`` (#634), so the published dict can outlive this call
        by up to the mirror's coalescing interval while the child's own
        thread keeps mutating its state underneath it.
        """
        parent_on_write = store.on_write
        if parent_on_write is None:
            return None

        root_state = store.root_state

        def _publish(child_snapshot: dict[str, Any]) -> None:
            parent_on_write(
                _grafted_snapshot(
                    root_state, node_path, node, copy.deepcopy(child_snapshot)
                )
            )

        return _publish

    def resolved_inputs_match_recorded(
        self, *, node: dict[str, Any] | None, ctx: dict[str, Any]
    ) -> bool:
        """Whether this use's inputs, resolved now, equal *node*'s recorded
        ``meta.inputs`` -- the check ``cof run --resume`` (#584) makes
        before skipping a finished ``use`` whole, so a chain whose inputs
        changed reruns it (and everything after it) instead.

        Resolved the same way :meth:`execute` resolves them when it
        records ``meta.inputs``: rendered against *ctx*, then run through
        the child's own ``interface.inputs`` (defaults filled, declared-
        typed values coerced) -- never the raw, pre-check rendering.
        Compared as JSON values (:func:`_saved_form`), the same comparison
        :class:`_SavedChildRun` uses for the unfinished-child case (#567).
        Shares ``_render_inputs`` with :meth:`execute` itself; electricity's
        own ``use_.rs::resolved_inputs_now`` has no real attempt of its own
        to share that rendering with, so it keeps its own copy instead --
        see that function's own doc comment.

        Any failure to resolve the child now (it no longer loads, a newly
        missing required input, ...) answers False: the mismatch then
        surfaces normally, from the real run ``execute`` is about to make.
        """
        if not isinstance(node, dict):
            return False
        meta = node.get("meta")
        recorded = meta.get("inputs") if isinstance(meta, dict) else None
        if not isinstance(recorded, dict):
            return False
        try:
            # A standalone check, not part of any `execute()` dispatch -- its
            # own one-off load/digest cycle (#405), never shared with a real
            # dispatch's own cache: if this skip-check decides not to skip,
            # `execute()` runs moments later with a fresh cache of its own.
            file_cache: dict[Path, bytes] = {}
            child_orch, _label, _identity, _digest = self._load_child_orch(
                ctx, file_cache=file_cache
            )
            child_inputs: dict[str, Any] = {}
            unresolved: dict[str, str] = {}
            if self.defn.inputs:
                child_inputs = _render_inputs(
                    self.defn.inputs,
                    ctx,
                    declared=declared_prompts(self.runtime_config),
                    known_names=known_effect_names(self.runtime_config),
                )
                unresolved = _unresolved_references(self.defn.inputs, child_inputs)
            self._check_interface(child_orch, child_inputs, unresolved)
        except Exception:
            return False
        saved = _saved_form(child_inputs)
        return saved is not _UNSAVEABLE and saved == _saved_form(recorded)

    def execute(self, *, store: Store, ctx: dict[str, Any]) -> None:
        from .compiler import compile_orchestration
        from .dynamic import DynamicRuntime

        node = store.ensure_dict(self.defn.name)
        node.setdefault("value", None)
        meta = node.get("meta")
        if not isinstance(meta, dict):
            meta = {}
            node["meta"] = meta

        legacy_ref = self.defn.ref or self.defn.path or self.defn.orchestration
        label = legacy_ref or "inline"
        record_children = _record_children_enabled(self.runtime_config)
        # Read before the reset below clears them: what the saved run's child
        # received and ran, which decides whether its record is resumable.
        saved_child_run: _SavedChildRun | None = None
        placed = self.resume if isinstance(self.resume, Cursor) else None
        if self.resume is True:
            since = try_since(self.runtime_config)
            saved_child_run = _SavedChildRun.of(
                node,
                record_children=record_children,
                after_restart=since is not None and not of_earlier_try(meta, since),
            )
        meta["created_at"] = _now_iso()
        meta["completed_at"] = None
        meta["orchestration"] = legacy_ref
        meta["inline"] = self.defn.inline is not None or self.defn.inline_document is not None
        meta["resolved_path"] = None
        meta["validation_errors"] = None
        meta["error"] = None
        meta["child_errors"] = None
        #: What the child received, and a digest of the YAML it ran: together
        #: with the child's record they are what a later reader needs to check
        #: or reproduce this step.
        def forget_last_run() -> None:
            meta["inputs"] = None
            meta["orchestration_sha256"] = None
            for key in ("expect", "retries_used", "attempts"):
                meta.pop(key, None)

        meta.pop("dry_run", None)
        meta.pop(CUT_OFF, None)
        if saved_child_run is None:
            forget_last_run()

        #: This effect's canonical dotted path — what child effects namespace
        #: under and where their live state is mirrored for observers.
        node_path = store.effect_path(self.defn.name)

        indent = "  " * self.depth
        t0 = time.monotonic()
        # Set once the child store exists, so the `except` branch below can
        # still recover any errors a tree-flow sibling recorded before the
        # effect that actually raised — see `_collect_child_errors`.
        child_store: Store | None = None
        # Bound before the retry loop so the outer `except` below can read it
        # even for a failure raised ahead of the loop (capability consent,
        # loading the child) -- `retries > 0` is then correctly false.
        retries = 0
        attempts: list[dict[str, Any]] = []
        #: How many of them are those of the run that this one goes on with.
        earlier_attempts = 0
        #: Whether a step of the child could run.
        began = False
        until = stop_after(self.runtime_config)
        #: `--until`'s step ended in an attempt that failed. The next attempt
        #: runs all the same, and the list around this effect stops after it.
        until_ended = False

        # An optional label (#861), rendered against the same context the
        # child's own inputs render against, right before this use's own
        # start fires -- never the `label` text just above, which names the
        # child orchestration for a verbose line, not this feature.
        effect_label, effect_label_warning = render_effect_label(self.defn.label, ctx)
        if effect_label_warning:
            logger.warning("Use %r: %s", self.defn.name, effect_label_warning)
        if effect_label:
            meta["label"] = effect_label
        else:
            meta.pop("label", None)

        # The use effect announces itself the way every other effect does, so
        # the child effects forwarded below have a node to hang under. The
        # matching complete fires from the `finally` — every exit path,
        # including a child that blew up, closes the pair.
        store.fire_effect_start(self.defn.name, node)
        if saved_child_run is not None:
            # Only now: that has published the node, and nothing else does before the
            # child begins. If the run dies in between, it can still go on in the child.
            forget_last_run()

        if self.verbose:
            if self.cb_start is not None:
                self.cb_start()
            else:
                _console.print(
                    f"{indent}[info]→[/info] [green]⊕[/green] {self.display_name}"
                )

        try:
            if self.dry_run:
                node["value"] = None
                meta["completed_at"] = _now_iso()
                meta["dry_run"] = True
                if self.verbose:
                    elapsed = time.monotonic() - t0
                    line = (
                        f"{indent}[ok]✓[/ok] [green]⊕[/green] {self.display_name}"
                        f" [dim]{escape(label)} | {_elapsed_str(elapsed)} (dry)[/dim]"
                    )
                    if self.cb_done is not None:
                        self.cb_done(line)
                    else:
                        _console.print(line)
                return

            # This dispatch's own load/digest/compile cycle (#405): built
            # once here and reused for every retry attempt below and the
            # compile step further down, so a consent decision made from
            # these bytes stays decided for the bytes that actually run --
            # never carried on `runtime_config`, so a later, separate
            # dispatch of this same `use` effect (another loop iteration)
            # gets its own fresh cache and may legitimately see new bytes.
            file_cache: dict[Path, bytes] = {}

            # Capability consent (#275), checked once per execute() call,
            # before the retry loop: a `ref:` child's consent decision is a
            # property of its digest, not of which attempt is running, and a
            # refused child must never even start the retry/backoff schedule.
            #
            # Every attempt runs what was checked here, from the bytes read here:
            # looking the child up again could find another file by then.
            clashes: list[str] = []
            loaded_orch, resolved_label, identity, digest = self._load_child_orch(
                ctx, file_cache=file_cache, clashes=clashes
            )
            for tag in dict.fromkeys(clashes):
                if self.defn.inline_document is not None:
                    logger.warning(
                        "Reflector %r: %s names a step of the plan and one of the "
                        "document around it; the plan's own counts.",
                        self.defn.generating_effect_path_override or self.defn.name,
                        tag,
                    )
                else:
                    logger.warning(
                        "Use %r: %s names a step of the child and one of the document "
                        "around it; the child's own counts. Rename one of them to read both.",
                        self.defn.name,
                        tag,
                    )
            child_limits = self._limits_of_child(
                loaded_orch, resolved_label, identity, file_cache=file_cache
            )

            # Retry policy: per-use config, or one attempt (#273) — same key
            # names and backoff curve as prompts (core.prompt.RetryPolicyDef).
            # A retry re-runs the whole child orchestration from scratch.
            if self.defn.retries is not None:
                max_attempts = max(1, self.defn.retries.max_attempts)
                backoff_ms = self.defn.retries.backoff_ms
            else:
                max_attempts = 1
                backoff_ms = 1000
            next_delay_ms = backoff_ms

            for attempt_index in range(max_attempts):
                #: The attempts before this one, those of a run that this one goes on
                #: with included.
                retries = len(attempts)
                if attempt_index > 0:
                    # Cancellation-aware, not a bare time.sleep: a real
                    # signal never interrupts a worker thread directly, so
                    # a tree-flow branch retrying here must poll the
                    # cancellation token itself to stop promptly (#356).
                    get_token().sleep_or_raise(next_delay_ms / 1000)
                    if self.verbose:
                        retry_line = (
                            f"{indent}[yellow]↺[/yellow] [green]⊕[/green]"
                            f" {self.display_name} [dim]retry {retries}/{max_attempts - 1}[/dim]"
                        )
                        if self.cb_done is not None:
                            self.cb_done(retry_line)
                        else:
                            _console.print(retry_line)

                t0 = time.monotonic()
                child_store = None
                node["value"] = None
                if attempt_index > 0:
                    # The previous attempt's child effects: kept in its
                    # meta.attempts entry when record_children asks, never
                    # left under the node for this attempt's to mix with.
                    _take_child_record(node)
                attempt_started_at = _now_iso()
                # Set once, on this pass's first attempt only -- the start
                # of a retried use's final attempt is not when it started
                # (#421).
                if attempt_index == 0:
                    meta["created_at"] = attempt_started_at
                meta["completed_at"] = None
                meta["error"] = None
                meta["child_errors"] = None
                meta["inputs"] = None
                meta["orchestration_sha256"] = None
                meta.pop("expect", None)
                meta.pop("retries_used", None)

                attempt_failure: Exception | None = None
                try:
                    child_orch = copy.deepcopy(loaded_orch)
                    meta["orchestration_sha256"] = digest
                    label = resolved_label
                    if not meta["inline"]:
                        meta["resolved_path"] = resolved_label
                    if self._pin is not None:
                        meta["library_ref"] = self._pin
                    else:
                        meta.pop("library_ref", None)
                    if meta["inline"]:
                        # Before the first step, not in the middle (#1096).
                        unknown = unknown_tool_errors(child_orch)
                        if unknown:
                            self.refused = unknown
                            raise ValueError("; ".join(unknown))
                    self._check_allowlists(child_orch, label)
                    (
                        child_is_generated,
                        child_tool_providers,
                        child_shell_commands,
                        child_generating_path,
                    ) = self._check_generated_document(
                        child_orch,
                        absolute_node_path=call_path(store, self.defn.name),
                    )

                    # Cycle detection — runtime call-stack tracking by resolved identity.
                    # The stack is derived per call-path rather than mutated in place:
                    # `runtime_config` is one dict shared by every runtime in the run,
                    # and tree-flow iterations execute concurrently on a
                    # ThreadPoolExecutor, so a shared, mutated list would let sibling
                    # iterations see each other as ancestors (false-positive cycles).
                    parent_stack: list[str] = list(
                        self.runtime_config.get("_use_call_stack", [])
                    )
                    if identity in parent_stack:
                        cycle_path = " → ".join([*parent_stack, identity])
                        raise RecursionError(
                            f"use '{self.defn.name}': cycle detected — {cycle_path}"
                        )
                    child_runtime_config = dict(restarting(self.runtime_config, self.defn))
                    child_runtime_config["_use_call_stack"] = [*parent_stack, identity]
                    # The child becomes the "enclosing document" for any
                    # use/reflector effect of its own (#772). A non-generated
                    # child's own providers/shell-commands are recomputed
                    # fresh from its own text, never inherited; a generated
                    # child instead inherits the ceiling it was just checked
                    # against unchanged, carried through runtime_config the
                    # same way `_use_call_stack` is (`_check_generated_document`'s
                    # own doc comment). These limits travel with execution: a
                    # dispatch-time check reads them right before every tool
                    # effect inside the child runs (`generated_doc.dispatch_errors`,
                    # called from `core.tool.ToolRuntime.execute`).
                    from ..generated_doc import (
                        GENERATED_DOCUMENT_ALLOW_TOOLS_AVAILABLE_KEY,
                        GENERATED_DOCUMENT_GENERATING_PATH_KEY,
                        GENERATED_DOCUMENT_IS_GENERATED_KEY,
                        GENERATED_DOCUMENT_PROVIDERS_KEY,
                        GENERATED_DOCUMENT_SHELL_COMMANDS_KEY,
                    )

                    child_runtime_config[GENERATED_DOCUMENT_IS_GENERATED_KEY] = (
                        child_is_generated
                    )
                    child_runtime_config[GENERATED_DOCUMENT_GENERATING_PATH_KEY] = (
                        child_generating_path
                    )
                    # A use effect always has its own allow_tools field, so a
                    # refusal inside this child always names it as the fix,
                    # never the decomposition-plan fixed set.
                    child_runtime_config[GENERATED_DOCUMENT_ALLOW_TOOLS_AVAILABLE_KEY] = True
                    child_runtime_config[GENERATED_DOCUMENT_PROVIDERS_KEY] = sorted(
                        child_tool_providers
                    )
                    child_runtime_config[GENERATED_DOCUMENT_SHELL_COMMANDS_KEY] = sorted(
                        child_shell_commands
                    )
                    child_runtime_config.update(child_limits or {})
                    # A nested `use: {path: ...}` inside this child resolves relative
                    # to *this* child's own directory, not the root orchestration's —
                    # composition chains through each file's own location. Inline
                    # children have no file/directory of their own, so they inherit
                    # whatever directory was already in effect.
                    child_document_dir: Path | None = None
                    child_confinement_root: Path | None = None
                    if not meta["inline"]:
                        child_document_dir = Path(identity).parent
                        child_runtime_config["_orchestration_dir"] = str(child_document_dir)
                        child_runtime_config[DOCUMENT_PATH_KEY] = identity
                        child_confinement_root = self._confinement_root_for(child_document_dir)

                    # A child the caller names by path is part of the code the
                    # caller runs, so it gets its parent's trust; a library
                    # entry is someone else's document, and a generated
                    # (inline) one is limited like any plan.
                    child_trusted = (
                        self.defn.parent_trusted
                        and not meta["inline"]
                        and LIBRARY_ROOT_KEY not in (child_limits or {})
                    )
                    child_root = compile_orchestration(
                        orch=child_orch,
                        root_name="prime",
                        document_dir=child_document_dir,
                        confinement_root=child_confinement_root,
                        trusted=child_trusted,
                    # Reused rather than re-derived: this dispatch's own
                    # file-read cache (#405), already populated above by
                    # `_load_child_orch`/`_content_digest`, so its own
                    # `{file: ...}` sources read here see the exact same
                    # bytes that digest already hashed.
                        file_cache=file_cache,
                    )
                    # After the compiler, as some tools have sentences of their
                    # own there, and before the first step (#1179).
                    if meta["inline"]:
                        wrong_params = tool_param_errors(child_orch)
                        if wrong_params:
                            self.refused = wrong_params
                            raise ValueError("; ".join(wrong_params))
                    elif found := tool_param_findings(child_orch).errors:
                        raise ValueError(
                            f"Orchestration {label} validation failed:\n"
                            + "\n".join(f"  - {e}" for e in found)
                        )

                    from ..ask.questions import asks_itself

                    # A step of this run can have written it.
                    if asks_itself(child_orch):
                        empty_program_stdin()
                    # "A child document run with `use` sees only its own
                    # declared prompts" (#396) — set fresh here rather than
                    # inherited, since `child_runtime_config` started as a
                    # shallow copy of the parent's.
                    from .prompt_compose import (
                        EFFECT_NAMES_RUNTIME_KEY as _EFFECT_NAMES_KEY,
                    )
                    from .prompt_compose import RUNTIME_CONFIG_KEY as _PROMPTS_KEY

                    stand_ins = child_runtime_config.get(STAND_INS_KEY)
                    if isinstance(stand_ins, StandIns):
                        child_runtime_config[STAND_INS_KEY] = stand_ins.inside(
                            call_path(store, self.defn.name)
                        )
                        child_root = with_stand_ins(child_root, child_runtime_config)
                    child_runtime_config[_PROMPTS_KEY] = child_root.prompts
                    child_runtime_config[_EFFECT_NAMES_KEY] = child_root.effect_names

                    # The run-wide limiter (if any) is ambient — a `use` child
                    # never declares its own `runtime.concurrency_groups` (see
                    # `_load_child_orch`'s structural check, which only
                    # validates the document's own shape); it just has to
                    # honour the one group table the whole run already
                    # resolved (#274).
                    from .compiler import unknown_concurrency_group_errors
                    from .concurrency import (
                        RUNTIME_CONFIG_KEY as _CONCURRENCY_LIMITER_KEY,
                    )
                    from .concurrency import RunConcurrencyLimiter

                    group_limiter = self.runtime_config.get(_CONCURRENCY_LIMITER_KEY)
                    if isinstance(group_limiter, RunConcurrencyLimiter):
                        child_group_errors = unknown_concurrency_group_errors(
                            child_root, group_limiter.group_names
                        )
                        if child_group_errors:
                            self.refused = child_group_errors
                            raise ValueError(
                                f"Orchestration {label} validation failed:\n"
                                + "\n".join(f"  - {e}" for e in child_group_errors)
                            )

                    if self.defn.inline_document is not None:
                        self._check_plan_documents(child_orch, child_runtime_config)

                    # Build isolated child state: rendered inputs land in the
                    # child's `input` namespace, same contract as a top-level run.
                    child_inputs: dict[str, Any] = {}
                    unresolved: dict[str, str] = {}
                    if self.defn.inputs:
                        child_inputs = _render_inputs(
                            self.defn.inputs,
                            ctx,
                            declared=declared_prompts(self.runtime_config),
                            known_names=known_effect_names(self.runtime_config),
                        )
                        unresolved = _unresolved_references(self.defn.inputs, child_inputs)
                    # Check interface first — it fills in declared `default:`s and
                    # coerces declared-typed values — so `meta["inputs"]` below
                    # records what the child actually ran with, not the pre-check
                    # rendering.
                    auto_outputs = self._check_interface(child_orch, child_inputs, unresolved)
                    meta["inputs"] = copy.deepcopy(child_inputs)
                    child_model = self._model_for_child(child_runtime_config)
                    child_state: dict[str, Any] = {"input": child_inputs}

                    # `cof run --resume` (#567): the saved child record
                    # seeds the child when the document and inputs match the
                    # run that left it. Only the first attempt resumes; a
                    # retry re-runs the whole child from scratch.
                    resume_child: Resume = False
                    # Whatever becomes of this run, no step of an earlier one stays
                    # under the node: in an unnamed loop, that of the pass before.
                    left_here = _take_child_record(node)
                    if placed and attempt_index == 0:
                        # `cof run --from` a step in here: the place decides, also
                        # when the inputs are others now.
                        recorded = placed.level["child"]
                        if recorded is not None and recorded != digest:
                            raise ChildChangedError(
                                f"--from: What {node_path} runs has changed since. "
                                f"Start at {node_path}."
                            )
                        child_state[_CHILD_ROOT] = left_here
                        resume_child = placed.rest
                    elif saved_child_run is not None and attempt_index == 0:
                        # `resume: restart` (#590): the record is dropped
                        # even when it matches.
                        if self.defn.resume == "continue" and saved_child_run.matches(
                            digest=digest, inputs=child_inputs
                        ):
                            child_state[_CHILD_ROOT] = left_here
                            resume_child = True
                            attempts = list(saved_child_run.attempts)
                            retries = earlier_attempts = len(attempts)
                            if attempts:
                                meta["created_at"] = attempts[0].get("created_at")
                                _write_attempts(meta, attempts)

                    # Isolated state, shared observation: the child keeps its own
                    # state dict (and its explicit inputs/outputs mapping) but
                    # inherits the parent's callbacks, its lock — so a snapshot is
                    # never composed mid-write — and a path prefix that nests its
                    # effects under this one.
                    child_store = Store(
                        state=child_state,
                        on_write=self._child_on_write(store, node, node_path),
                        effect_complete=_namespaced_effect_cb(
                            store.effect_complete, node_path
                        ),
                        effect_start=_namespaced_effect_cb(store.effect_start, node_path),
                        concurrent_dispatch=_namespaced_dispatch_cb(
                            store.concurrent_dispatch, node_path
                        ),
                        branch_settled=_namespaced_branch_settled_cb(
                            store.branch_settled, node_path
                        ),
                        report=_namespaced_report_cb(store.report, node_path),
                        progress=_namespaced_progress_cb(store.progress, node_path),
                        decision=_namespaced_decision_cb(store.decision, node_path),
                        open_instance_id=_namespaced_query(store.open_instance_id, node_path),
                        take_answer=_namespaced_query(store.take_answer, node_path),
                        ask_begins=_namespaced_query(store.ask_begins, node_path),
                        pass_started=_namespaced_pass_started_cb(store.pass_started, node_path),
                        _lock=store._lock,
                    )

                    # Execute child orchestration. The child's own effects inherit
                    # this invocation's display name as a label prefix — but only
                    # when it actually differs from the bare effect name (i.e. an
                    # enclosing loop or `use` gave it one); otherwise every
                    # unqualified `use` would start tagging its child's lines,
                    # changing output that today has nothing to disambiguate.
                    child_label_prefix = (
                        self.display_name if self.display_name != self.defn.name else None
                    )
                    began = True
                    with nested_container(store, self.defn.name):
                        DynamicRuntime(
                            child_root,
                            adapter=child_model.adapter,
                            model=child_model.model,
                            model_locked=child_model.model_locked,
                            runtime_config=child_runtime_config,
                            dry_run=self.dry_run,
                            timeout_seconds=child_model.timeout_seconds,
                            verbose=self.verbose,
                            progress_display=self.progress_display,
                            depth=self.depth + 1,
                            ancestors=self._ancestors,
                            label_prefix=child_label_prefix,
                            resume=resume_child,
                        ).execute(store=child_store)
                        if "child_finished" in _records_of_child(child_state[_CHILD_ROOT]):
                            child_store.publish()  # A run that dies in the check goes on with that.

                    # Surface errors an on_error: skip/continue swallowed inside the
                    # child — without this, a composed failure is indistinguishable
                    # from a healthy result once only the mapped `value` is visible.
                    child_errors = _collect_child_errors(child_store.state.get(_CHILD_ROOT))
                    if child_errors:
                        meta["child_errors"] = child_errors

                    # Extract outputs (explicit > auto-generated from interface > full child state).
                    # The compiler already normalized `outputs`, but a UseDefinition can
                    # also be built directly (embedded API, tests) — normalize again so
                    # both spellings work on every path in.
                    explicit_outputs = normalize_outputs(
                        self.defn.outputs, context=f"Use effect '{self.defn.name}'"
                    )
                    effective_outputs = explicit_outputs or auto_outputs
                    if effective_outputs:
                        result: dict[str, Any] = {}
                        for output_key, child_path in effective_outputs.items():
                            result[output_key] = _resolve_dot_path(child_store.state, child_path)
                        node["value"] = result
                        # Complete record (opt-in): the child's own effects stay under
                        # this node in the final state, as --live-state showed them.
                        if record_children:
                            _graft_child_record(node, child_store.state)
                    else:
                        # Full-namespace mode: expose child's prime subtree at
                        # prime.<use_name>.<child_effect>.value (matches dynamic namespacing).
                        _graft_child_record(node, child_store.state)

                    # Output check (#273), run after a successful child run,
                    # over this use effect's own mapped value/meta plus state.
                    # A false or unreadable expectation fails this attempt —
                    # retries/on_error apply exactly like any other failure.
                    if self.defn.expect is not None:
                        said_before = saved_child_run.expect if resume_child is True and saved_child_run else None
                        if said_before is not None:
                            outcome = ExpectResult(bool(said_before["result"]), said_before)
                        else:
                            with (
                                model_call(store, self.defn.name),
                                without_the_users_addresses(self.runtime_config),
                            ):
                                outcome = evaluate_expect(
                                    self.defn.expect,
                                    value=node["value"],
                                    meta=meta,
                                    ctx=ctx,
                                    adapter=self.adapter,
                                    model=self.model
                        and model_argument(self.adapter, self.model, self.runtime_config),
                                    timeout_seconds=self.timeout_seconds,
                                    effect_label=f"use '{self.defn.name}'",
                                    where=step_label("expect of use", store, self.defn.name),
                                )
                        meta["expect"] = outcome.meta
                        if not outcome.passed:
                            raise RuntimeError(
                                f"expect failed: {expect_failure_summary(self.defn.expect)}"
                            )

                    meta["completed_at"] = _now_iso()

                    if self.verbose:
                        elapsed = time.monotonic() - t0
                        line = (
                            f"{indent}[ok]✓[/ok] [green]⊕[/green] {self.display_name}"
                            f" [dim]{escape(label)} | {_elapsed_str(elapsed)}[/dim]"
                        )
                        if self.cb_done is not None:
                            self.cb_done(line)
                        else:
                            _console.print(line)
                except Exception as e:
                    attempt_failure = e
                    if until is not None and until.take():
                        until_ended = True

                attempt_child_errors: list[dict[str, Any]] | None = None
                if child_store is not None:
                    attempt_child_errors = (
                        _collect_child_errors(child_store.state.get(_CHILD_ROOT)) or None
                    )
                attempts.append(
                    _attempt_entry(
                        created_at=attempt_started_at,
                        completed_at=(
                            meta["completed_at"] if attempt_failure is None else _now_iso()
                        ),
                        value=node["value"],
                        error=None if attempt_failure is None else str(attempt_failure),
                        child_errors=attempt_child_errors,
                        expect=meta.get("expect"),
                        children=(
                            _child_record_copy(child_store) if record_children else None
                        ),
                    )
                )

                if attempt_failure is None:
                    if retries > 0:
                        meta["retries_used"] = retries
                        _write_attempts(meta, attempts)
                    return

                is_last_attempt = retries >= max_attempts - 1
                # A cycle, a missing/unresolvable reference, a structural
                # validation failure, or a bad interface input is a
                # configuration problem, not a transient one — the same
                # ctx/defn fails the exact same way on every attempt, so a
                # retry only burns the backoff wait for nothing (issue
                # #273). These are raised before the child ever executes
                # (_load_child_orch/_check_allowlists/_check_interface); a
                # failure inside the child's own run surfaces as RuntimeError
                # (see core.dynamic._execute_chain), never these.
                if is_last_attempt or isinstance(
                    attempt_failure, (ValueError, RecursionError)
                ):
                    raise attempt_failure

                meta["error"] = str(attempt_failure)
                # The finished attempts, readable (and on --live-state)
                # before the next one starts.
                _write_attempts(meta, attempts)
                store.publish()
                if self.verbose:
                    elapsed = time.monotonic() - t0
                    line = (
                        f"{indent}[err]✗[/err] [green]⊕[/green] {self.display_name}"
                        f" [dim]{escape(label)} | {_elapsed_str(elapsed)}[/dim]"
                    )
                    if self.cb_error is not None:
                        self.cb_error(line)
                    else:
                        _console.print(line)
                next_delay_ms = next_backoff_delay_ms(
                    RetryInfo(retryable=True), attempt_index=retries, base_ms=backoff_ms
                )

        except Exception as e:
            # A real signal never reaches a tree-flow branch's own worker
            # thread directly (`core.cancellation`'s own module
            # docstring) -- cancelling it kills its tracked subprocess
            # instead, which surfaces here as an perfectly ordinary
            # nonzero-exit `Exception`, not the `BaseException` the
            # `except` below is built for. Checking the token directly
            # catches that case too (#796): reported, and recorded, the
            # same way an interrupted `use` anywhere else is, rather than
            # as a plain failure whose `on_error` might even swallow it.
            # Never true while a `finally:` is running (`in_cleanup()`):
            # an ordinary failure inside cleanup -- the child's own token
            # is fresh there too -- must still go through `on_error` as
            # usual, not be reported as this run's own interrupt. Never
            # true either for an exception a nested `dynamic`'s own
            # `on_error: fail` already deliberately let win over this
            # very signal (#799) -- re-detecting the still-set token here
            # would re-mask that decision on its way past this `use`.
            if (
                get_token().is_set()
                and not get_token().in_cleanup()
                # A step in the child that a limit stopped has said so.
                and get_token().limit_error() is None
                and not signal_outranked_by_failure(e)
            ):
                from .dynamic import _error_text

                cancelled = RunCancelledBySignal()
                if record_children and child_store is not None:
                    _graft_child_record(node, child_store.state)
                note_cut_off(meta, cancelled)
                meta["error"] = _error_text(cancelled)
                meta["completed_at"] = _now_iso()
                raise cancelled from e

            error_msg = str(e)
            if not began:
                self.refused = self.refused or [error_msg]
            meta["error"] = error_msg
            meta["completed_at"] = _now_iso()
            # Set on failure too (#421), same as success above -- absent,
            # not 0, when the first attempt is also the last.
            if retries > 0:
                meta["retries_used"] = retries
                attempts[-1]["completed_at"] = meta["completed_at"]
                _write_attempts(meta, attempts)

            # Capture validation errors separately for introspection
            if "validation failed" in error_msg.lower():
                meta["validation_errors"] = error_msg

            # A tree-flow sibling may have recorded its own swallowed error
            # before the effect that actually raised propagated — recover
            # whatever the child state tree holds, best-effort.
            if child_store is not None:
                child_errors = _collect_child_errors(child_store.state.get(_CHILD_ROOT))
                if child_errors:
                    meta["child_errors"] = child_errors
                # A failed child's record matters most: keep what it did get to.
                if record_children:
                    _graft_child_record(node, child_store.state)

            if self.verbose:
                elapsed = time.monotonic() - t0
                line = (
                    f"{indent}[err]✗[/err] [green]⊕[/green] {self.display_name}"
                    f" [dim]{escape(label)} | {_elapsed_str(elapsed)}[/dim]"
                )
                if self.cb_error is not None:
                    self.cb_error(line)
                else:
                    _console.print(line)

            if self.defn.on_error == "fail":
                wrapped = RuntimeError(f"use '{self.defn.name}' -> {label}: {e}")
                if signal_outranked_by_failure(e):
                    # Propagate the tag onto the wrapped exception too
                    # (#799): a `use` nested inside another `use`/
                    # `dynamic` with its own `on_error: fail` must see
                    # the same already-settled decision, not just this
                    # one.
                    mark_signal_outranked_by_failure(wrapped)
                raise wrapped from e
            if self.defn.on_error in ("skip", "continue"):
                # A reused node (an unnamed loop's prior pass, a resume)
                # must not let that pass's value survive next to this
                # pass's error (#260).
                node["value"] = None
                # The interrupt is never lost just because this `use`'s
                # own on_error degraded a failure a nested effect's
                # `on_error: fail` had already explicitly let win over
                # the very same signal (#799).
                raise_if_interrupted_outside_cleanup()
        except RunStopped:
            # `--until`: what the child has done is on the record, so that the
            # step can be read, and that a run can start from there.
            if child_store is not None:
                _graft_child_record(node, child_store.state)
            node["value"] = None
            until_ended = False
            raise
        except BaseException as e:
            # An interrupt (Ctrl-C, SIGTERM, a cancelled run) is not an
            # Exception, but what the child finished before it is exactly
            # what `cof run --resume` continues from (#567). Recording the
            # error and `completed_at` here (#796) makes an interrupted
            # `use` behave like an interrupted `dynamic`/named loop: its own
            # `end` event is `ok: false`, and it counts toward
            # `effects_run`. `completed_at` is set *alongside* the error,
            # never instead of it -- `resume.effect_completed_ok` requires
            # both `completed_at` truthy *and* no `error`, so `--resume`
            # still reruns this `use` rather than skipping it, and
            # `note_cut_off` says the same to a run that goes on after a restart.
            from .dynamic import _error_text

            if record_children and child_store is not None:
                _graft_child_record(node, child_store.state)
            # `check()`/`sleep_or_raise()` raise `RunCancelledBySignal`
            # with its own message ("run cancelled"/"run cancelled during
            # backoff") when a worker thread's own poll is what notices
            # cancellation -- `_error_text` would read that back verbatim,
            # unlike the root's own top-level `RunResult.error`
            # (`cli.runtime_shim`), which always uses the signal-name
            # wording regardless of which exception actually reached it.
            # A fresh, message-less instance makes this `use` node agree
            # with the root on the same interrupt (#796) -- a real
            # `KeyboardInterrupt`/`SigTermInterrupt`/`SigHupInterrupt`
            # already has no message of its own, so this is a no-op for
            # those.
            note_cut_off(meta, e)
            error_source = RunCancelledBySignal() if isinstance(e, RunCancelledBySignal) else e
            meta["error"] = _error_text(error_source)
            meta["completed_at"] = _now_iso()
            raise
        finally:
            if until_ended and until is not None:
                until.hand_on()
            with only_later_attempts(earlier_attempts):
                store.fire_effect_complete(self.defn.name, node)


def use_rerun_for_changed_inputs(
    effect: UseDefinition,
    *,
    node: dict[str, Any] | None,
    ctx: dict[str, Any],
    adapter: Adapter,
    model: str,
    model_locked: bool,
    runtime_config: dict[str, Any],
    dry_run: bool,
    timeout_seconds: int | None,
) -> bool:
    """True when a finished ``use`` *effect*'s inputs, resolved now, no
    longer match *node*'s recorded ``meta.inputs`` (#584) -- the one extra
    check ``cof run --resume`` makes, beyond ``effect_completed_ok``,
    before skipping a finished ``use`` whole. Shared by every chain body
    that re-implements the positional resume-skip loop (``dynamic``, a
    named loop pass, an ``if`` branch), so the three can't drift.
    """
    if node is WRITTEN_OVER:
        return False  # Its inputs aren't there any more. It had ended, and that counts.
    probe = UseRuntime(
        effect,
        adapter=adapter,
        model=model,
        model_locked=model_locked,
        runtime_config=runtime_config,
        dry_run=dry_run,
        timeout_seconds=timeout_seconds,
    )
    return not probe.resolved_inputs_match_recorded(node=node, ctx=ctx)


def child_loader(runtime_config: dict[str, Any], ctx: dict[str, Any]) -> ChildLoader:
    """What ``core.rewind`` asks for the document that a ``use`` ran. It is
    loaded as a run would, with what the state has for the values in it, and
    nothing of it runs."""
    from .compiler import compile_orchestration
    from .library_ref import PINS_KEY, LibraryPins
    from .prompt_compose import EFFECT_NAMES_RUNTIME_KEY
    from .prompt_compose import RUNTIME_CONFIG_KEY as PROMPTS_KEY
    from .rewind import Child

    # What is only looked at here isn't used by the run.
    runtime_config = {**runtime_config, PINS_KEY: LibraryPins()}

    def load(effect: UseDefinition, node: Mapping[str, Any]) -> Child | str:
        runtime = UseRuntime(
            effect,
            adapter=cast(Adapter, None),
            model="",
            runtime_config=runtime_config,
            only_looks=True,
        )
        file_cache: dict[Path, bytes] = {}
        try:
            orch, label, identity, digest = runtime._load_child_orch(
                ctx, file_cache=file_cache
            )
            inline = effect.inline is not None or effect.inline_document is not None
            config = dict(runtime_config)
            config.update(
                runtime._limits_of_child(orch, label, identity, file_cache=file_cache)
                or {}
            )
            folder: Path | None = None
            if not inline:
                folder = Path(identity).parent
                config["_orchestration_dir"] = str(folder)
            root = compile_orchestration(
                orch=orch,
                root_name=_CHILD_ROOT,
                document_dir=folder,
                confinement_root=runtime._confinement_root_for(folder) if folder else None,
                trusted=effect.parent_trusted and not inline and LIBRARY_ROOT_KEY not in config,
                file_cache=file_cache,
            )
            config[PROMPTS_KEY] = root.prompts
            config[EFFECT_NAMES_RUNTIME_KEY] = root.effect_names
        except Exception as e:
            return f"What {effect.name!r} runs can't be read: {e}"
        # What its own templates read: its inputs, and the steps that it left.
        meta = node.get("meta")
        child_ctx = {
            "input": (meta.get("inputs") if isinstance(meta, dict) else None) or {},
            _CHILD_ROOT: {k: v for k, v in node.items() if k not in ("value", "meta")},
        }
        # A plan comes from the state itself, and only its values can differ.
        sha256 = None if effect.inline_document is not None else digest
        return Child(root=root, sha256=sha256, load=child_loader(config, child_ctx))

    return load
