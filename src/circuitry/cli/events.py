"""The ``--events`` writer: a JSONL stream of effect starts and ends (#419).

See ``electricity/docs/spec/runtime-semantics.md``'s "Event stream
(``--events``)" section for the format and ordering rules this
implements; ``docs/orchestration-reference.md``'s "Watching a Run" section
documents the flag itself.

:class:`EventLog` is wired into ``cli.runtime_shim.run`` next to
``LiveStateMirror``: ``on_start``/``on_complete`` ride the same
``Store.effect_start``/``effect_complete`` hooks that drive the live-state
mirror and runtime plugins, and ``on_dispatch`` composes with the existing
``concurrent_dispatch`` callback rather than replacing it.

This stream must never change what a run does or how it ends — not even
when something about *this* class goes wrong. Every public method here
therefore catches any exception of its own (not just an ``OSError``
writing the file), logs one warning, and disables all further writes for
the rest of this instance's life, the same contract an ``OSError`` already
had. A composed observer that raises elsewhere — e.g. a plugin's own
``on_effect_complete`` throwing before this one runs — is a different
concern this class cannot see or fix; what it *can* guarantee is that an
``on_complete`` this instance is actually called with is always safe,
including one with no matching ``on_start`` on this thread's stack (a
double-fire, or a call this instance never saw the start of): that is not
an error here, it just writes ``end`` with ``"id": null`` and no ``ms``.
"""

from __future__ import annotations

import json
import logging
import os
import threading
import time
from pathlib import Path
from typing import Any

from ..core.expect import expect_attempts
from ..core.report import encode_report_data
from ..core.report import now_iso_ms as _now_iso_ms
from ..core.saved_state import json_safe_default
from .version import resolve_version

logger = logging.getLogger(__name__)

#: An effect's (or the run's) error text is cut to this many characters
#: before it reaches the stream — the same limit the format documents.
_ERROR_MAX_CHARS = 500


def _truncate_error(error: str) -> str:
    return error[:_ERROR_MAX_CHARS]


def _int_field(meta: dict[str, Any], *keys: str) -> int:
    """The first of *keys* present on *meta* as a real (non-bool) int, else 0.

    Tries ``<field>_total`` before the plain field so a prompt's run total
    (#313: every attempt — failed, retried, fallen-back-from) counts instead
    of just the attempt that finally answered. Shared with ``runtime_shim``'s
    own ``_TotalsAccumulator``/``_run_totals``, which this module's
    ``_int_field_optional`` also backs (#855): an effect's own ``end`` line
    must read these fields the same way the run's totals do, so the
    invariant between them holds by construction.
    """
    for key in keys:
        value = meta.get(key)
        if isinstance(value, int) and not isinstance(value, bool):
            return value
    return 0


def _int_field_optional(meta: dict[str, Any], *keys: str) -> int | None:
    """Like :func:`_int_field`, but ``None`` (not 0) when none of *keys* is
    present -- for a count that is itself absent rather than null/zero when
    a provider never reported it (#627's ``tokens_cached_in``/
    ``tokens_cache_write``): a run with no cache usage anywhere must not
    gain these keys on ``last_run.totals`` at all.
    """
    for key in keys:
        value = meta.get(key)
        if isinstance(value, int) and not isinstance(value, bool):
            return value
    return None


#: The fixed key order ``last_run.totals`` and an ``end`` line's own fields
#: carry these in -- shared so merging an effect's own call with its
#: ``expect:`` check's spend (below) can never reorder them.
_TOTALS_FIELD_ORDER = (
    "tokens_sent",
    "tokens_received",
    "tokens_cached_in",
    "tokens_cache_write",
    "cost_usd",
)


def _merge_totals_fields(a: dict[str, Any], b: dict[str, Any]) -> dict[str, Any]:
    """*a* and *b*, added key by key, in ``_TOTALS_FIELD_ORDER`` -- a key
    missing from both is omitted, present in either is the sum (0 for the
    side that lacks it)."""
    merged: dict[str, Any] = {}
    for key in _TOTALS_FIELD_ORDER:
        if key not in a and key not in b:
            continue
        merged[key] = a.get(key, 0) + b.get(key, 0)
    return merged


def _expect_totals_fields(meta: dict[str, Any]) -> dict[str, Any]:
    """A model-mode ``expect:`` check's own tokens/cost, summed over every
    attempt that ran one, retried ones included (#866) -- in the same key
    order ``_effect_totals_fields`` returns.

    A ``mode: cel`` check never spends anything and never sets either
    token key on its own ``meta.expect`` at all -- only a ``mode: model``
    check always inserts both, even as ``None`` when the adapter reported
    neither (`core.expect.evaluate_expect`'s own model-mode branch) -- so
    checking either key's mere presence, not its value, tells the two
    apart without reading ``mode`` itself.
    """
    sent = received = 0
    cached_in: int | None = None
    cache_write: int | None = None
    cost: float | None = None
    saw_one = False
    for expect in expect_attempts(meta):
        if "tokens_sent" not in expect and "tokens_received" not in expect:
            continue
        saw_one = True
        sent += expect.get("tokens_sent") or 0
        received += expect.get("tokens_received") or 0
        ci = expect.get("tokens_cached_in")
        if isinstance(ci, int) and not isinstance(ci, bool):
            cached_in = (cached_in or 0) + ci
        cw = expect.get("tokens_cache_write")
        if isinstance(cw, int) and not isinstance(cw, bool):
            cache_write = (cache_write or 0) + cw
        c = expect.get("cost_usd")
        if isinstance(c, (int, float)) and not isinstance(c, bool):
            cost = (cost or 0.0) + c
    if not saw_one:
        return {}
    fields: dict[str, Any] = {"tokens_sent": sent, "tokens_received": received}
    if cached_in is not None:
        fields["tokens_cached_in"] = cached_in
    if cache_write is not None:
        fields["tokens_cache_write"] = cache_write
    if cost is not None:
        fields["cost_usd"] = cost
    return fields


def _effect_totals_fields(meta: dict[str, Any] | None) -> dict[str, Any]:
    """What this one effect added to the run's totals (#855): the keys
    present on ``runtime.last_run.totals`` for this effect alone, in the
    order those totals carry them.

    Reads ``meta`` with the exact same precedence
    ``_TotalsAccumulator.observe``/``_run_totals`` use (``<field>_total``
    before the plain field, present only when the adapter reported it, zero
    included). What an ``if`` or a loop spent on its question counts also when
    ``--until`` ended the run there, before it finished (#1106) --
    ``_TotalsAccumulator.observe`` sums this function's own return value,
    so the key list, the precedence and the presence rule are written once
    -- so the sum of every effect's own end-line fields equals the run's
    own totals -- a container (``use``, ``dynamic``, a plain ``loop``/
    ``if``) never sets any of these fields on its own ``meta`` directly, but
    a model-mode ``expect:`` check on a ``tool`` or ``use`` alike spends its
    own tokens on every attempt it ran, retried ones included, and those are
    summed in here too (#866) -- a ``use``'s own line can carry these keys
    purely from its ``expect:`` check even though it makes no base call of
    its own.
    """
    if not isinstance(meta, dict):
        return {}
    own_fields: dict[str, Any] = {}
    sent = _int_field_optional(meta, "tokens_sent_total", "tokens_sent")
    if sent is not None:
        own_fields["tokens_sent"] = sent
    received = _int_field_optional(meta, "tokens_received_total", "tokens_received")
    if received is not None:
        own_fields["tokens_received"] = received
    cached_in = _int_field_optional(meta, "tokens_cached_in_total", "tokens_cached_in")
    if cached_in is not None:
        own_fields["tokens_cached_in"] = cached_in
    cache_write = _int_field_optional(meta, "tokens_cache_write_total", "tokens_cache_write")
    if cache_write is not None:
        own_fields["tokens_cache_write"] = cache_write
    cost = meta.get("cost_usd")
    if isinstance(cost, (int, float)) and not isinstance(cost, bool):
        own_fields["cost_usd"] = cost
    return _merge_totals_fields(own_fields, _expect_totals_fields(meta))


def model_cost_unknown(meta: Any) -> bool:
    """Whether a finished step has used a model and says nothing about its
    cost, which a limit on the run's cost then can't see (#1170)."""
    if not isinstance(meta, dict) or not meta.get("completed_at"):
        return False
    fields = _effect_totals_fields(meta)
    if "cost_usd" in fields:
        return False
    if "tokens_sent" in fields or "tokens_received" in fields:
        return True
    # An adapter that reports no tokens either. The parts of a prompt that was
    # split or decomposed are steps of their own.
    is_prompt = "prompt_type" in meta and "decomposition" not in meta
    return is_prompt and not meta.get("error")


def _engine_label() -> str:
    return f"cof {resolve_version()}"


class EventLog:
    """Writes one JSONL line per ``run_start``/``dispatch``/``start``/
    ``end``/``run_end`` event to *path*.

    Opened once, here, create-or-truncate (the parent directory is made
    first, like ``--live-state``) — the file is ready before the first
    effect, the same as ``--live-state``'s first write. Every event is one
    ``write()`` of one whole line, flushed at once, under one lock — a
    reader tailing the file never sees a torn line, except a trailing one
    still being written. A failure to open the file, or anything that goes
    wrong writing to it, is logged once (a warning) and then ignored for
    the rest of this instance's life: writing this stream must never fail
    the run, the same as the live-state mirror (see the module docstring).

    Instance ids come from one counter, incremented under the same lock as
    every write, so ``id`` stays unique even across several concurrent
    tree-flow branches. Pairing a ``start`` with its ``end`` uses a
    per-thread stack keyed by path (``threading.local``): ``on_start`` and
    ``on_complete`` for one effect instance always arrive on the same
    thread, nested instances included, so a thread's own stack for a path
    holds exactly the ids that thread has opened there and not yet closed.
    """

    def __init__(self, path: Path) -> None:
        self._lock = threading.Lock()
        self._seq = 0
        self._next_instance_id = 0
        self._local = threading.local()
        self._disabled = False
        self._file: Any = None
        # The first `progress` line for a given `start` instance id records
        # its own `ms` as that instance's `first_token_ms`; every later
        # `progress` line for the same id reuses it (#674) -- protected by
        # `self._lock` like everything else that touches shared state here.
        self._first_token_ms: dict[int, int] = {}
        # One `start`/`end` pair covers every attempt of a retried prompt
        # (`core.prompt`'s own retry loop fires `effect_start` once, before
        # the attempt loop runs), so `first_token_ms` must be reset when a
        # new attempt's own first delta arrives, never carried over from an
        # earlier, failed attempt the way the bare instance id would. Keyed
        # the same as `_first_token_ms`; absent until the first progress
        # call for a given instance names its own attempt.
        self._first_token_ms_attempt: dict[int, int] = {}
        # `on_progress` fires from a streaming adapter's own reader thread
        # or `agent_live.LivePublisher`'s own throttling thread (#674) --
        # never the thread that called `on_start` for this path, so it
        # cannot use `_stack_for`'s per-thread stacks the way `on_complete`
        # does. This mirrors the *latest* open instance per path instead,
        # updated under the same lock: one prompt effect's own path is
        # never concurrently open with itself (a tree-flow loop's own
        # iterations each get their own, distinct path), so "latest" and
        # "the one this progress line belongs to" always agree in practice.
        self._open_by_path: dict[str, tuple[int, float]] = {}
        try:
            path.parent.mkdir(parents=True, exist_ok=True)
            # Kept open for this instance's whole lifetime, closed by
            # :meth:`close` -- not a `with` block, which would close it
            # right after this line.
            self._file = open(path, "w", encoding="utf-8")  # noqa: SIM115
        except OSError as exc:
            self._disable("open", exc)

    def _disable(self, operation: str, exc: Exception) -> None:
        if not self._disabled:
            logger.warning(
                "--events %s failed, disabling further writes: %s", operation, exc
            )
        self._disabled = True

    def _stack_for(self, path: str) -> list[tuple[int, float]]:
        stacks: dict[str, list[tuple[int, float]]] | None = getattr(
            self._local, "stacks", None
        )
        if stacks is None:
            stacks = {}
            self._local.stacks = stacks
        return stacks.setdefault(path, [])

    def _take_seq(self) -> int:
        seq = self._seq
        self._seq += 1
        return seq

    def _write_line(self, payload: dict[str, Any]) -> None:
        """Write one JSON line; caller holds ``self._lock`` and has
        already checked ``self._disabled``.

        ``default=json_safe_default`` (#605): a
        report's own ``data`` can hold a shadow-state value
        ``json.dumps`` can't otherwise encode (a YAML date, ``!!binary``
        bytes), the same as ``--out``. Without it, encoding this one line
        raises and disables every later write on this stream for the rest
        of the run -- a watcher would silently lose every subsequent
        ``start``/``end``/``run_end`` too, not just this report.
        """
        self._file.write(
            json.dumps(payload, separators=(",", ":"), default=json_safe_default) + "\n"
        )
        self._file.flush()

    def run_start(
        self,
        *,
        run_id: str,
        orchestration: str,
        config: str | None,
        label: str | None = None,
    ) -> None:
        if self._disabled:
            return
        try:
            with self._lock:
                if self._disabled:
                    return
                payload = {
                    "v": 1,
                    "seq": self._take_seq(),
                    "ts": _now_iso_ms(),
                    "ev": "run_start",
                    "run_id": run_id,
                    "orchestration": orchestration,
                }
                # Present only when this run has one (#752), right after
                # `orchestration` — an unlabelled run's `run_start` line is
                # byte-for-byte what it was before this field existed.
                if label:
                    payload["label"] = label
                payload["config"] = config
                payload["engine"] = _engine_label()
                payload["pid"] = os.getpid()
                self._write_line(payload)
        except Exception as exc:
            self._disable("run_start", exc)

    def reused(self, start: dict[str, Any], totals: dict[str, Any]) -> None:
        """Once, right after ``run_start``, for a run that starts from a step of
        an earlier one (``--from``, ``--set``): where, and what it reuses. No other
        line tells of the steps that are reused."""
        if self._disabled:
            return
        try:
            with self._lock:
                if self._disabled:
                    return
                self._write_line(
                    {
                        "v": 1,
                        "seq": self._take_seq(),
                        "ts": _now_iso_ms(),
                        "ev": "reused",
                        "from": start,
                        **totals,
                    }
                )
        except Exception as exc:
            self._disable("reused", exc)

    def on_dispatch(self, path: str, concurrency: int, total: int) -> None:
        if self._disabled:
            return
        try:
            with self._lock:
                if self._disabled:
                    return
                self._write_line(
                    {
                        "v": 1,
                        "seq": self._take_seq(),
                        "ts": _now_iso_ms(),
                        "ev": "dispatch",
                        "path": path,
                        "branches": total,
                        "concurrency": concurrency,
                    }
                )
        except Exception as exc:
            self._disable("dispatch", exc)

    def on_pass(self, path: str, iteration: int, label: str) -> None:
        """Write one ``pass`` line (#861): a labelled loop's own pass
        *iteration* starting, before that pass's first ``start`` line --
        ``v``, ``seq``, ``ts``, ``ev``, ``path`` (the loop's own), then
        ``iteration`` (0-based) and ``label`` (already rendered, cleaned
        and scrubbed). Never called for a pass whose own label rendered
        empty, nor for a loop with no ``label:`` at all -- see
        ``Store.fire_pass_started``.
        """
        if self._disabled:
            return
        try:
            with self._lock:
                if self._disabled:
                    return
                self._write_line(
                    {
                        "v": 1,
                        "seq": self._take_seq(),
                        "ts": _now_iso_ms(),
                        "ev": "pass",
                        "path": path,
                        "iteration": iteration,
                        "label": label,
                    }
                )
        except Exception as exc:
            self._disable("pass", exc)

    def current_instance(self, path: str) -> tuple[int, float] | None:
        """The ``(instance id, started at)`` currently open for *path* --
        ``Store.open_instance_id``'s own backing call (issue #674): a
        streamed prompt's own attempt captures this once, right as it
        begins, rather than letting a later ``progress`` line re-derive it
        from this same lookup at fire time, which a same-path concurrent
        ``start`` could have since moved on to a different instance.
        """
        with self._lock:
            return self._open_by_path.get(path)

    def on_start(self, path: str, node: dict[str, Any]) -> None:
        if self._disabled:
            return
        try:
            with self._lock:
                if self._disabled:
                    return
                instance_id = self._next_instance_id
                self._next_instance_id += 1
                started_at = time.monotonic()
                self._stack_for(path).append((instance_id, started_at))
                self._open_by_path[path] = (instance_id, started_at)
                payload = {
                    "v": 1,
                    "seq": self._take_seq(),
                    "ts": _now_iso_ms(),
                    "ev": "start",
                    "id": instance_id,
                    "path": path,
                }
                # Present only when this effect has one (#861), right
                # after `path` -- an unlabelled effect's `start` line is
                # byte-for-byte what it was before this field existed.
                meta = node.get("meta") if isinstance(node, dict) else None
                label = meta.get("label") if isinstance(meta, dict) else None
                if label:
                    payload["label"] = label
                self._write_line(payload)
        except Exception as exc:
            self._disable("start", exc)

    def on_ask(self, path: str, countdown_ms: int | None) -> None:
        """Write one ``ask`` line (#1052): the effect at *path* waits for a person."""
        if self._disabled:
            return
        try:
            with self._lock:
                if self._disabled:
                    return
                open_instance = self._open_by_path.get(path)
                payload: dict[str, Any] = {
                    "v": 1,
                    "seq": self._take_seq(),
                    "ts": _now_iso_ms(),
                    "ev": "ask",
                    "id": None if open_instance is None else open_instance[0],
                    "path": path,
                }
                if countdown_ms is not None:
                    payload["countdown_ms"] = countdown_ms
                self._write_line(payload)
        except Exception as exc:
            self._disable("ask", exc)

    def on_complete(self, path: str, node: dict[str, Any]) -> None:
        """Write one ``end`` line, after an ``answer`` line if the effect asked
        a question and has its answer (#1052), plus whatever *node*'s own ``meta``
        added to the run's totals (#855): ``tokens_sent``/
        ``tokens_received``/``tokens_cached_in``/``tokens_cache_write``/
        ``cost_usd``, each present only when ``_effect_totals_fields``
        finds it there, in that order, after ``ms``/``error``. A tool's
        ``meta.warnings`` come last, when it has any.
        """
        if self._disabled:
            return
        try:
            with self._lock:
                if self._disabled:
                    return
                stack = self._stack_for(path)
                # A completion with no matching start on this thread's own
                # stack (a double-fire; a call whose start this instance
                # never saw) is not an error: emit `id: null` and no `ms`,
                # and carry on -- see the module docstring.
                ms: int | None
                if stack:
                    instance_id, started_at = stack.pop()
                    ms = max(0, round((time.monotonic() - started_at) * 1000))
                    if self._open_by_path.get(path) == (instance_id, started_at):
                        del self._open_by_path[path]
                    self._first_token_ms.pop(instance_id, None)
                    self._first_token_ms_attempt.pop(instance_id, None)
                else:
                    instance_id = None
                    ms = None
                meta = node.get("meta") if isinstance(node, dict) else None
                question = meta.get("question") if isinstance(meta, dict) else None
                # Without a time, it is one of --answers that the step couldn't take.
                if question and "waited_ms" in question:
                    self._write_line(
                        {
                            "v": 1,
                            "seq": self._take_seq(),
                            "ts": _now_iso_ms(),
                            "ev": "answer",
                            "id": instance_id,
                            "path": path,
                            "from": question["from"],
                            "waited_ms": question["waited_ms"],
                        }
                    )
                error = meta.get("error") if isinstance(meta, dict) else None
                payload: dict[str, Any] = {
                    "v": 1,
                    "seq": self._take_seq(),
                    "ts": _now_iso_ms(),
                    "ev": "end",
                    "id": instance_id,
                    "path": path,
                    "ok": error is None,
                }
                if ms is not None:
                    payload["ms"] = ms
                if question and question.get("waited_ms"):
                    payload["waited_ms"] = question["waited_ms"]
                if error is not None:
                    payload["error"] = _truncate_error(str(error))
                payload.update(_effect_totals_fields(meta))
                # A tool's only (`meta.raw` is what tells one): a prompt's own
                # `meta.warnings` stay in state.
                if isinstance(meta, dict) and "raw" in meta and meta.get("warnings"):
                    payload["warnings"] = meta["warnings"]
                self._write_line(payload)
        except Exception as exc:
            self._disable("end", exc)

    def on_progress(self, path: str, data: dict[str, Any]) -> None:
        """Write one ``progress`` line (#674): the same running figures
        ``meta.live`` carries (``tokens_received_estimate``,
        ``chars_received``, ``tokens_sent``, ``tokens_sent_estimate``),
        plus ``id`` and ``ms``/``first_token_ms`` computed from that
        instance's own start time -- the same reference :meth:`on_complete`'s
        own ``ms`` uses, so the two can never drift. Called only on a
        streamed prompt's own throttled publishes, never on the write that
        starts or clears ``meta.live``.

        ``data['_instance']`` (set by :meth:`Store.resolve_open_instance`,
        captured once when the attempt began) is preferred over a fresh
        ``_open_by_path`` lookup here: a same-path concurrent ``start`` (an
        unnamed tree-flow loop sharing one compiled path) can have since
        moved that lookup on to a different instance than the one this
        progress line actually belongs to. Absent only for a caller that
        predates the capture-at-attempt-start convention, in which case
        this falls back to the lookup as before.
        """
        if self._disabled:
            return
        try:
            with self._lock:
                if self._disabled:
                    return
                captured = data.get("_instance")
                open_instance = captured if captured is not None else self._open_by_path.get(path)
                if open_instance is not None:
                    instance_id, started_at = open_instance
                    ms = max(0, round((time.monotonic() - started_at) * 1000))
                else:
                    instance_id = None
                    ms = None
                attempt = data.get("attempt")
                if (
                    instance_id is not None
                    and attempt is not None
                    and self._first_token_ms_attempt.get(instance_id) != attempt
                ):
                    # A new attempt's own first delta -- the previous
                    # attempt's `first_token_ms`, if any, belongs to a
                    # failed try and must not leak into this one's.
                    self._first_token_ms.pop(instance_id, None)
                    self._first_token_ms_attempt[instance_id] = attempt
                first_token_ms: int | None
                if instance_id is None:
                    first_token_ms = None
                elif instance_id in self._first_token_ms:
                    first_token_ms = self._first_token_ms[instance_id]
                else:
                    first_token_ms = ms
                    self._first_token_ms[instance_id] = ms  # type: ignore[assignment]
                payload: dict[str, Any] = {
                    "v": 1,
                    "seq": self._take_seq(),
                    "ts": _now_iso_ms(),
                    "ev": "progress",
                    "id": instance_id,
                    "path": path,
                    "ms": ms,
                    "tokens_received_estimate": data.get("tokens_received_estimate"),
                    "chars_received": data.get("chars_received"),
                    "tokens_sent": data.get("tokens_sent"),
                    "tokens_sent_estimate": data.get("tokens_sent_estimate"),
                    "first_token_ms": first_token_ms,
                }
                self._write_line(payload)
        except Exception as exc:
            self._disable("progress", exc)

    def on_report(self, path: str, level: str, message: str, data: Any) -> None:
        """Write one ``report`` line (#605): ``v``, ``seq``, ``ts``, ``ev``,
        ``path``, ``level``, ``message``, then ``data`` (omitted when there
        is none) or ``data_truncated`` (the compact JSON's byte count) when
        that JSON exceeds 16 KiB -- a named report still keeps the full
        value in the shadow state, only this line is capped.
        """
        if self._disabled:
            return
        try:
            with self._lock:
                if self._disabled:
                    return
                payload: dict[str, Any] = {
                    "v": 1,
                    "seq": self._take_seq(),
                    "ts": _now_iso_ms(),
                    "ev": "report",
                    "path": path,
                    "level": level,
                    "message": message,
                }
                value, truncated = encode_report_data(data)
                if truncated is not None:
                    payload["data_truncated"] = truncated
                elif value is not None:
                    payload["data"] = value
                self._write_line(payload)
        except Exception as exc:
            self._disable("report", exc)

    def on_decision(self, path: str, payload: dict[str, Any]) -> None:
        """Write one ``decision`` line (#628): ``v``, ``seq``, ``ts``, ``ev``,
        ``path``, then *payload*'s own fields in order -- ``kind``, ``mode``,
        the outcome (``branch`` for an ``if``; ``continue``/``iteration``
        for a ``while``), the inputs (``values``[/``unset``] for a CEL
        condition; ``answer`` for a model one) and ``error`` when the
        condition raised, exactly as :meth:`circuitry.core.store.Store.
        fire_decision` built it.

        A CEL condition's own ``values`` follows the same 16 KiB rule as a
        ``report``'s own ``data`` (:func:`encode_report_data`): replaced by
        ``values_truncated`` (the compact JSON's byte count) past that,
        with ``unset`` kept either way.
        """
        if self._disabled:
            return
        try:
            with self._lock:
                if self._disabled:
                    return
                line: dict[str, Any] = {
                    "v": 1,
                    "seq": self._take_seq(),
                    "ts": _now_iso_ms(),
                    "ev": "decision",
                    "path": path,
                }
                for key, value in payload.items():
                    if key == "values":
                        encoded, truncated = encode_report_data(value)
                        if truncated is not None:
                            line["values_truncated"] = truncated
                        else:
                            line["values"] = encoded
                    elif key == "error":
                        line["error"] = _truncate_error(str(value))
                    else:
                        line[key] = value
                self._write_line(line)
        except Exception as exc:
            self._disable("decision", exc)

    def run_end(
        self,
        *,
        ok: bool,
        error: str | None,
        signal: str | None,
        limit: str | None = None,
    ) -> None:
        if self._disabled:
            return
        try:
            with self._lock:
                if self._disabled:
                    return
                payload: dict[str, Any] = {
                    "v": 1,
                    "seq": self._take_seq(),
                    "ts": _now_iso_ms(),
                    "ev": "run_end",
                    "ok": ok,
                }
                if not ok and error is not None:
                    payload["error"] = _truncate_error(error)
                if signal is not None:
                    payload["signal"] = signal
                if limit is not None:
                    payload["limit"] = limit
                self._write_line(payload)
        except Exception as exc:
            self._disable("run_end", exc)

    def close(self) -> bool:
        """Stop writing and close the file; returns whether this instance
        ever failed to open or write it — the caller folds that into one
        run-level warning, the same as ``LiveStateMirror.close``."""
        with self._lock:
            if self._file is not None:
                try:
                    self._file.close()
                except OSError:
                    pass
                self._file = None
            return self._disabled
