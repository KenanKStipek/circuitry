"""SurrealDB B-prime persistence runtime plugin.

Optional dep: ``surrealdb``. Its extra is ``surrealdb``.

SurrealDB is schemaless and multi-model, so this plugin talks SurrealQL
through the official SDK's ``query()`` method rather than DBAPI cursor
semantics — same driver-model split as :mod:`.clickhouse`, so this does
not extend :class:`~circuitry.runtime_plugins._sql_persistence.SqlPersistenceBase`.

Tables ``runs`` and ``effects`` carry the same field names as the SQL
B-prime schema (:mod:`._sql_schema`) — ``run_id``, ``orchestration_path``,
``status``, ``started_at``, ``ended_at``, ``error``, ``inputs`` on
``runs``; ``run_id``, ``state_path``, ``effect_name``, ``effect_type``,
``parent_path``, ``iteration_index``, ``value``, ``raw``, ``tokens_sent``,
``tokens_received``, ``started_at``, ``ended_at``, ``status``, ``error``
on ``effects``. Unlike the SQL dialects, ``inputs`` / ``value`` / ``raw``
are stored as native SurrealDB objects rather than JSON-encoded text —
SurrealDB has no need for a JSON-as-string column. There is also no
``id`` column on ``effects``: SurrealDB assigns its own record id per
``CREATE``, so — unlike ClickHouse — this plugin does not manage a
monotonic counter.

A ``token`` counts before ``user`` and ``password``. With those, the signin tries the
most specific scope first (namespace and database, then namespace only, then bare), since
SurrealDB does not fall back across auth levels server-side, and nothing says which level
the user is defined at.

Its settings are in ``recorders.kinds``.
"""

from __future__ import annotations

import importlib.util
import logging
import threading
from collections.abc import Mapping
from typing import Any

from ..preflight import CheckResult
from ..recorders.settings import Recorder, address_in
from ..surrealdb_sdk import open_client, run_query
from ._sql_persistence import (
    extract_inputs,
    infer_effect_type,
    now_iso,
    stores_raw,
)
from ._sql_schema import parse_effect_path

logger = logging.getLogger(__name__)


class SurrealdbPlugin(Recorder):
    name: str = "surrealdb"
    kind = "surrealdb"

    def __init__(self) -> None:
        self._lock = threading.Lock()
        self._client: Any = None
        self._run_id: str | None = None
        self._store_raw: bool = False

    def on_run_start(self, *, state: dict[str, Any], context: Any) -> None:
        with self._lock:
            settings = self.settings(context.runtime_config)
            self._client = self._open_client(settings)
            self._ensure_schema()
            self._store_raw = stores_raw(settings, context)
            self._run_id = context.run_id
            self._query(
                "CREATE runs CONTENT $data",
                {
                    "data": {
                        "run_id": context.run_id,
                        "orchestration_path": str(context.orchestration_path),
                        "status": "running",
                        "started_at": now_iso(),
                        "ended_at": None,
                        "error": None,
                        "inputs": extract_inputs(state),
                    }
                },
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
            raw = meta.get("raw") if self._store_raw else None
            error = meta.get("error")
            status = "failed" if error else "success"
            etype = infer_effect_type(meta, effect_result)
            try:
                self._query(
                    "CREATE effects CONTENT $data",
                    {
                        "data": {
                            "run_id": context.run_id,
                            "state_path": effect_path,
                            "effect_name": effect_name,
                            "effect_type": etype,
                            "parent_path": parent_path,
                            "iteration_index": iter_index,
                            "value": value,
                            "raw": raw,
                            "tokens_sent": meta.get("tokens_sent"),
                            "tokens_received": meta.get("tokens_received"),
                            "started_at": meta.get("created_at") or now_iso(),
                            "ended_at": meta.get("completed_at") or now_iso(),
                            "status": status,
                            "error": error,
                        }
                    },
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
        if importlib.util.find_spec("surrealdb") is None:
            return CheckResult(
                ok=False,
                missing=["library:surrealdb"],
            )
        return CheckResult(ok=True, missing=[])

    # ------------------------------------------------------------------

    def _query(self, sql: str, variables: dict[str, Any] | None = None) -> Any:
        """Run a statement, executing the builder SDK 3.x hands back for it."""
        response = (
            self._client.query(sql, variables)
            if variables is not None
            else self._client.query(sql)
        )
        return run_query(response)

    def _open_client(self, settings: Mapping[str, Any]) -> Any:
        from surrealdb import Surreal  # type: ignore[import-not-found]

        address_in(self.kind, "url", settings["url"])
        client = open_client(Surreal, settings["url"])
        if settings["token"]:
            client.authenticate(settings["token"])
        elif settings["user"] and settings["password"]:
            _signin_with_fallback(
                client,
                username=settings["user"],
                password=settings["password"],
                namespace=settings["namespace"],
                database=settings["database"],
            )
        client.use(settings["namespace"], settings["database"])
        return client

    def _ensure_schema(self) -> None:
        self._query("DEFINE TABLE IF NOT EXISTS runs SCHEMALESS")
        self._query("DEFINE TABLE IF NOT EXISTS effects SCHEMALESS")
        self._query(
            "DEFINE INDEX IF NOT EXISTS idx_runs_run_id ON TABLE runs COLUMNS run_id UNIQUE"
        )
        self._query(
            "DEFINE INDEX IF NOT EXISTS idx_effects_run_id ON TABLE effects COLUMNS run_id"
        )

    def _finalize_run(
        self, *, run_id: str, status: str, error: str | None
    ) -> None:
        with self._lock:
            if self._client is None:
                return
            try:
                self._query(
                    "UPDATE runs SET status = $status, ended_at = $ended_at, "
                    "error = $error WHERE run_id = $run_id",
                    {
                        "status": status,
                        "ended_at": now_iso(),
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


def _signin_scopes(namespace: str, database: str) -> list[dict[str, str]]:
    """Namespace/database pairs to try in a signin payload, most specific first.

    Mirrors ``circuitry.plugins.surrealdb._signin_scopes``: SurrealDB's signin
    has no cross-level fallback server-side, and ``namespace``/``database``
    here always resolve to a default rather than being genuinely unset, so
    the auth level can't be inferred from config alone. Trying full scope,
    then namespace-only, then bare covers ROOT, NAMESPACE-scoped, and
    DATABASE-scoped users with a single credential.
    """
    scopes: list[dict[str, str]] = []
    if namespace and database:
        scopes.append({"namespace": namespace, "database": database})
    if namespace:
        scopes.append({"namespace": namespace})
    scopes.append({})
    return scopes


def _signin_with_fallback(
    client: Any, *, username: str, password: str, namespace: str, database: str
) -> None:
    creds = {"username": username, "password": password}
    last_exc: Exception = RuntimeError("surrealdb: no signin scope attempted")
    for scope in _signin_scopes(namespace, database):
        try:
            client.signin({**creds, **scope})
            return
        except Exception as exc:
            last_exc = exc
    raise last_exc


def plugin() -> SurrealdbPlugin:
    return SurrealdbPlugin()
