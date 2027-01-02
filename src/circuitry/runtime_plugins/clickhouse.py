"""ClickHouse B-prime persistence runtime plugin.

Optional dep: ``clickhouse-connect``. Its extra is ``clickhouse``.

ClickHouse uses MergeTree engines and lacks DBAPI cursor semantics —
``clickhouse-connect`` exposes a ``Client`` with ``command()`` / ``insert()`` /
``query()`` methods rather than ``cursor.execute()``. This plugin
therefore does not extend :class:`SqlPersistenceBase` and instead
implements its own lifecycle hooks against the Client interface.

Schema notes:
  * Both tables use ``ENGINE = MergeTree()``.
  * ``runs`` is ordered by ``run_id``; ``effect_results`` by
    ``(run_id, id)`` for fast filtering by run.
  * ``id`` is a plugin-managed monotonic counter (per-run) since
    ClickHouse has no native auto-increment.
  * JSON values are stored as ``String`` (text-encoded JSON) for
    portability — ClickHouse 24.x has a native JSON type, but the
    String approach works on every version with no settings.

Its settings are in ``recorders.kinds``.
"""

from __future__ import annotations

import importlib.util
import json
import logging
import threading
from collections.abc import Mapping
from datetime import datetime, timezone
from typing import Any

from ..preflight import CheckResult
from ..recorders.settings import Recorder, address_in
from ._sql_persistence import (
    extract_inputs,
    infer_effect_type,
    stores_raw,
)
from ._sql_schema import parse_effect_path

logger = logging.getLogger(__name__)


_RUNS_DDL = (
    "CREATE TABLE IF NOT EXISTS runs ("
    "  run_id String,"
    "  orchestration_path String,"
    "  status String,"
    "  started_at DateTime64(3),"
    "  ended_at Nullable(DateTime64(3)),"
    "  error Nullable(String),"
    "  inputs String"
    ") ENGINE = ReplacingMergeTree() ORDER BY run_id"
)


_EFFECT_RESULTS_DDL = (
    "CREATE TABLE IF NOT EXISTS effect_results ("
    "  id UInt64,"
    "  run_id String,"
    "  state_path String,"
    "  effect_name String,"
    "  effect_type String,"
    "  parent_path Nullable(String),"
    "  iteration_index Nullable(Int32),"
    "  value Nullable(String),"
    "  raw Nullable(String),"
    "  tokens_sent Nullable(Int32),"
    "  tokens_received Nullable(Int32),"
    "  started_at DateTime64(3),"
    "  ended_at DateTime64(3),"
    "  status String,"
    "  error Nullable(String)"
    ") ENGINE = MergeTree() ORDER BY (run_id, id)"
)


def _now() -> datetime:
    return datetime.now(timezone.utc)


def _connection_of(settings: Mapping[str, Any]) -> dict[str, Any]:
    """What the driver calls the address, or the settings that say it in parts."""
    if settings["url"]:
        read = address_in("clickhouse", "url", settings["url"])
        assert read is not None  # ClickHouse has no addresses in pairs.
        found = {
            "host": read.host,
            "port": read.port,
            "username": read.user,
            "password": read.password,
            "database": read.path,
            "secure": read.scheme == "https",
        }
    else:
        found = {name: settings[name] for name in ("host", "password", "database", "port")}
        found["username"] = settings["user"]
    return {name: value for name, value in found.items() if value}


class ClickhousePlugin(Recorder):
    name: str = "clickhouse"
    kind = "clickhouse"

    def __init__(self) -> None:
        self._lock = threading.Lock()
        self._client: Any = None
        self._run_id: str | None = None
        self._store_raw: bool = False
        self._effect_id_counter: int = 0

    def on_run_start(self, *, state: dict[str, Any], context: Any) -> None:
        with self._lock:
            settings = self.settings(context.runtime_config)
            self._client = self._open_client(settings)
            self._ensure_schema()
            self._store_raw = stores_raw(settings, context)
            self._run_id = context.run_id
            self._effect_id_counter = 0
            self._client.insert(
                "runs",
                [
                    [
                        context.run_id,
                        str(context.orchestration_path),
                        "running",
                        _now(),
                        None,
                        None,
                        json.dumps(extract_inputs(state), default=str),
                    ]
                ],
                column_names=[
                    "run_id", "orchestration_path", "status", "started_at",
                    "ended_at", "error", "inputs",
                ],
            )

    def on_effect_complete(
        self,
        *,
        state: dict[str, Any],
        context: Any,
        effect_path: str,
        effect_result: dict[str, Any],
    ) -> None:
        del state
        with self._lock:
            if self._client is None or self._run_id is None:
                return
            effect_name, parent_path, iter_index, _ = parse_effect_path(effect_path)
            meta = effect_result.get("meta") if isinstance(effect_result, dict) else {}
            meta = meta if isinstance(meta, dict) else {}
            value = (
                effect_result.get("value") if isinstance(effect_result, dict) else None
            )
            value_json = json.dumps(value, default=str) if value is not None else None
            raw_json: str | None = None
            if self._store_raw and meta.get("raw") is not None:
                raw_json = json.dumps(meta["raw"], default=str)
            error = meta.get("error")
            status = "failed" if error else "success"
            etype = infer_effect_type(meta, effect_result)

            self._effect_id_counter += 1
            try:
                self._client.insert(
                    "effect_results",
                    [
                        [
                            self._effect_id_counter,
                            context.run_id,
                            effect_path,
                            effect_name,
                            etype,
                            parent_path,
                            iter_index,
                            value_json,
                            raw_json,
                            meta.get("tokens_sent"),
                            meta.get("tokens_received"),
                            _now(),
                            _now(),
                            status,
                            error,
                        ]
                    ],
                    column_names=[
                        "id", "run_id", "state_path", "effect_name", "effect_type",
                        "parent_path", "iteration_index", "value", "raw",
                        "tokens_sent", "tokens_received", "started_at", "ended_at",
                        "status", "error",
                    ],
                )
            except Exception as exc:
                logger.warning(
                    "%s failed to write down step %r: %s",
                    self.name, effect_path, self.without_secrets(str(exc)),
                )
                raise

    def on_run_success(self, *, state: dict[str, Any], context: Any) -> None:
        del state
        self._finalize_run(run_id=context.run_id, status="success", error=None)

    def on_run_failure(
        self, *, state: dict[str, Any], context: Any, error: str
    ) -> None:
        del state
        self._finalize_run(run_id=context.run_id, status="failed", error=error)

    def check(self) -> CheckResult:
        if importlib.util.find_spec("clickhouse_connect") is None:
            return CheckResult(
                ok=False,
                missing=["library:clickhouse-connect"],
            )
        return CheckResult(ok=True, missing=[])

    # ------------------------------------------------------------------

    def _open_client(self, settings: Mapping[str, Any]) -> Any:
        import clickhouse_connect  # type: ignore[import-not-found]

        kwargs = _connection_of(settings)
        if not kwargs:
            raise RuntimeError(
                "clickhouse: it needs `url`, or `host`, or the variables CLICKHOUSE_URL "
                "or CLICKHOUSE_HOST."
            )
        return clickhouse_connect.get_client(**kwargs)

    def _ensure_schema(self) -> None:
        self._client.command(_RUNS_DDL)
        self._client.command(_EFFECT_RESULTS_DDL)

    def _finalize_run(
        self, *, run_id: str, status: str, error: str | None
    ) -> None:
        with self._lock:
            if self._client is None:
                return
            try:
                # ClickHouse mutations (ALTER ... UPDATE) propagate
                # asynchronously but are durable — the orchestration's
                # state will reflect the final status once the merge
                # completes. parameters embed the timestamp + escaped
                # error string; clickhouse-connect formats values via
                # parameters= dict.
                self._client.command(
                    "ALTER TABLE runs UPDATE "
                    "status = %(status)s, ended_at = %(ended_at)s, "
                    "error = %(error)s WHERE run_id = %(run_id)s",
                    parameters={
                        "status": status,
                        "ended_at": _now(),
                        "error": error,
                        "run_id": run_id,
                    },
                )
            finally:
                try:
                    self._client.close()
                except Exception:
                    pass
                self._client = None
                self._run_id = None


def plugin() -> ClickhousePlugin:
    return ClickhousePlugin()
