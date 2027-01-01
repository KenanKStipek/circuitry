"""The tool ``postgres``: the old name of ``sql`` with ``kind: postgres``
(:mod:`circuitry.plugins.sql`), with settings of its own. Parameter-bound SQL and
transactions from an orchestration — distinct from ``runtime.persistence.backend:
postgres`` (whole-run snapshots, :mod:`circuitry.core.store.postgres`) and
the ``postgres`` runtime plugin (runs/effects, :mod:`circuitry.
runtime_plugins.postgres`): neither lets a document query a table.

Optional dep: ``psycopg``. Install with ``pip install "psycopg[binary]"`` —
*not* ``circuitry-cof[postgres]``, which installs ``psycopg2-binary`` for the
unrelated ``postgres`` *runtime* plugin above (#851).

Auth: credentials are read from the environment ONLY — ``DATABASE_URL`` (a
full libpq connection URI) or the standard libpq variables (``PGHOST``,
``PGPORT``, ``PGUSER``, ``PGPASSWORD``, ``PGDATABASE``, ...), exactly as
``psycopg.connect()`` already resolves them with no further arguments. They
are never read from ``runtime.plugins.postgres`` or from a param, so they
cannot reach ``runtime.effective_settings`` or persisted run state.

Config (``runtime.plugins.postgres``), non-secret only:
  - ``host`` / ``port`` / ``dbname``: override whatever ``DATABASE_URL`` or
    the libpq env vars would otherwise pick, when given.
  - ``sslmode``: default ``"require"``. ``disable``/``allow``/``prefer``
    need an explicit ``allow_insecure: true`` (same guard as
    ``PostgresStatePersistence``). Always passed explicitly to the driver,
    so it overrides whatever ``sslmode`` a ``DATABASE_URL`` embeds, default
    included -- a connection string can't silently downgrade it.
  - ``connect_timeout_s``: libpq connect timeout, in seconds.
  - ``statement_timeout_ms``: server-side ``statement_timeout``, in
    milliseconds.

A ``dict`` or ``list`` among the bound values binds as ``jsonb``.

Every mode runs inside one explicit transaction (``conn.transaction()``),
including a lone ``query``/``execute`` call — the only way ``read_only``
actually takes effect server-side is inside an explicit transaction block,
not Postgres's own implicit per-statement one (verified against a live
Postgres 16 while building this plugin: ``conn.read_only = True`` under
autocommit silently did nothing).
"""

from __future__ import annotations

import os
from dataclasses import dataclass
from typing import Any

from ..preflight import CheckResult
from .base import ToolResult
from .sql.job import job_of, run_job
from .sql.kind import host_reachable as _host_reachable
from .sql.postgres import (
    DEFAULT_SSLMODE,
    DIALECT,
    PostgresSession,
    host_and_port,
    load_driver,
)
from .sql.postgres import connect as open_connection
from .sql.postgres import driver_available as _driver_available
from .tool_params import Mode, Param, ToolParams

PARAMS = ToolParams(
    group="Databases and storage",
    about="The old name of `sql` with `kind: postgres`. It goes on working.",
    modes=(
        Mode("query", "Runs a statement, and gives its rows."),
        Mode("execute", "Runs a statement, and gives how many rows it changed."),
        Mode("transaction", "Runs several statements. If one fails, none of them counts."),
    ),
    default_mode="query",
    old_name_of="sql",
    takes=(
        Param("sql", "text", "One statement. A value stands in it as `%(name)s`, and comes from `params`.", modes=("query", "execute"), needed=True),
        Param("params", "mapping", "The values for the statement, by name. The database never takes them for SQL.", modes=("query", "execute"), default_about="none"),
        Param("statements", "list[mapping]", "The statements, each with its `sql` and its `params`.", modes=("transaction",), needed=True),
        Param("read_only", "bool", "The step can then change nothing: the database refuses it, and a statement has to begin with a word that asks, such as SELECT.", default=False),
    ),
    keys=("DATABASE_URL",),
    setup="Install the driver with `pip install \"psycopg[binary]\"`. In place of `DATABASE_URL` you can set `PGHOST`, `PGUSER`, `PGPASSWORD` and `PGDATABASE`.",
    example="""
- type: tool
  name: late_orders
  provider: postgres
  params:
    sql: "SELECT id, due FROM orders WHERE due < %(day)s"
    params: {day: "2026-05-01"}
    read_only: true
""",
)


@dataclass(frozen=True)
class PostgresPlugin:
    name: str = "postgres"
    host: str | None = None
    port: int | None = None
    dbname: str | None = None
    sslmode: str = DEFAULT_SSLMODE
    connect_timeout_s: int | None = None
    statement_timeout_ms: int | None = None

    @property
    def base_url(self) -> str:
        """Surfaced as the effect's target in verbose/TUI output. Names
        only the configured, non-secret host/port/dbname — never the
        environment-sourced DSN, which may carry credentials."""
        return f"{self.host or '(env)'}:{self.port or 5432}/{self.dbname or '(env)'}"

    def _connect_kwargs(self) -> dict[str, Any]:
        kwargs: dict[str, Any] = {"sslmode": self.sslmode}
        if self.host:
            kwargs["host"] = self.host
        if self.port:
            kwargs["port"] = self.port
        if self.dbname:
            kwargs["dbname"] = self.dbname
        if self.connect_timeout_s:
            kwargs["connect_timeout"] = int(self.connect_timeout_s)
        if self.statement_timeout_ms:
            kwargs["options"] = f"-c statement_timeout={int(self.statement_timeout_ms)}"
        return kwargs

    def execute(
        self,
        *,
        params: dict[str, Any],
        timeout_seconds: int = 300,
    ) -> ToolResult:
        del timeout_seconds  # covered by connect_timeout_s / statement_timeout_ms instead.

        job = job_of(self.name, params, DIALECT, reads_names=False)
        psycopg = load_driver(self.name)

        def connect() -> PostgresSession:
            conninfo = (os.environ.get("DATABASE_URL") or "").strip()
            connection = open_connection(
                psycopg, conninfo, "DATABASE_URL", self._connect_kwargs()
            )
            return PostgresSession(
                psycopg, connection, read_only=job.read_only, passes_names_on=True
            )

        return run_job(self.name, job, connect, has_limit=False)

    def _probe_host_port(self) -> tuple[str, int]:
        """The ``(host, port)`` ``check()`` probes — resolved the same way
        ``execute()`` connects: this plugin's own ``host``/``port`` first,
        else ``DATABASE_URL``, else ``PGHOST``/``PGPORT``, else
        ``localhost:5432``. Each field resolves independently, matching
        ``_connect_kwargs()``, which overrides only the fields it sets."""
        url = (os.environ.get("DATABASE_URL") or "").strip()
        return host_and_port(url, self.host, self.port)

    def check(self) -> CheckResult:
        missing: list[str] = []
        driver_available = _driver_available()
        if not driver_available:
            missing.append("library:psycopg")

        try:
            host, port = self._probe_host_port()
        except ValueError as exc:
            hints = [] if driver_available else ['pip install "psycopg[binary]"']
            return CheckResult(ok=False, missing=missing, message="; ".join([*hints, str(exc)]))
        host_missing = False
        if not host.startswith("/") and not _host_reachable(host, port):
            missing.append(f"host:{host}:{port}")
            host_missing = True

        if missing:
            hints = []
            if not driver_available:
                hints.append('pip install "psycopg[binary]"')
            if host_missing:
                hints.append(f"{host}:{port} is not accepting connections")
            return CheckResult(ok=False, missing=missing, message="; ".join(hints))
        return CheckResult(ok=True, missing=[])
