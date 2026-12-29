"""Postgres tool plugin via psycopg 3. Parameter-bound SQL and transactions
from an orchestration — distinct from ``runtime.persistence.backend:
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

import datetime
import decimal
import importlib.util
import os
import socket
import sys
import uuid
from dataclasses import dataclass
from typing import Any
from urllib.parse import unquote, urlsplit

from .. import http_conventions
from ..preflight import CheckResult
from .base import ToolResult, _as_bool
from .tool_params import Mode, Param, ToolParams

DEFAULT_SSLMODE = "require"
INSECURE_SSLMODES = frozenset({"disable", "allow", "prefer"})

#: How an error of this tool starts when it isn't about the SQL.
CANNOT_CONNECT = "postgres: cannot connect"


def _load_driver() -> Any:
    try:
        import psycopg  # type: ignore[import-not-found]
    except ImportError as exc:
        raise RuntimeError(
            'postgres: psycopg not installed. Install with: pip install "psycopg[binary]"'
        ) from exc
    return psycopg


def _driver_available() -> bool:
    """Whether ``psycopg`` is importable, without importing it — same
    in-``sys.modules`` short-circuit as ``surrealdb``'s ``_sdk_available``,
    for a test double with no ``__spec__``."""
    module = sys.modules.get("psycopg")
    if module is not None:
        return True
    try:
        return importlib.util.find_spec("psycopg") is not None
    except (ImportError, ValueError):
        return False


def _host_reachable(host: str, port: int, *, timeout: float = 2.0) -> bool:
    try:
        with socket.create_connection((host, port), timeout=timeout):
            return True
    except Exception:
        return False


def _first(value: Any) -> str:
    """The first item of a comma-joined libpq multi-host/multi-port value
    (or just ``str(value)`` for a single one) — ``check()`` probes only the
    first host of a ``host1,host2`` ``DATABASE_URL``, same as connecting
    would try first."""
    return str(value).split(",")[0].strip()


def _database_url_conninfo(url: str) -> dict[str, Any]:
    """``{"host": ..., "port": ...}`` (whatever keys ``DATABASE_URL`` sets),
    via ``psycopg.conninfo.conninfo_to_dict`` when the driver is installed,
    else a best-effort ``urlsplit`` fallback — never the DSN itself, which
    may carry a password."""
    try:
        import psycopg
    except ImportError:
        return _database_url_conninfo_fallback(url)
    try:
        return psycopg.conninfo.conninfo_to_dict(url)
    except Exception:
        return {}


def _database_url_conninfo_fallback(url: str) -> dict[str, Any]:
    """``urlsplit``-based stand-in for ``conninfo_to_dict`` when ``psycopg``
    isn't installed — only a ``postgres://``/``postgresql://`` URI is
    understood; a libpq keyword/value string (``host=... port=...``) is not,
    the same gap ``conninfo_to_dict`` itself would have without the driver.
    ``urlsplit(...).port`` raises on a multi-host netloc, so the host/port
    split is done by hand instead."""
    scheme, sep, _ = url.partition("://")
    if not sep or scheme not in ("postgres", "postgresql"):
        return {}
    netloc = urlsplit(url).netloc
    netloc = netloc.rsplit("@", 1)[-1]  # drop user:password@, if present
    if not netloc:
        return {}
    first_host = netloc.split(",")[0]
    host, _, port_str = first_host.rpartition(":")
    if not host:
        host, port_str = first_host, ""
    host = unquote(host)
    if not host:
        return {}
    info: dict[str, Any] = {"host": host}
    if port_str.isdigit():
        info["port"] = int(port_str)
    return info


def _database_url_host_port() -> tuple[str | None, int | None]:
    url = (os.environ.get("DATABASE_URL") or "").strip()
    if not url:
        return None, None
    info = _database_url_conninfo(url)
    host = info.get("host")
    port = info.get("port")
    return (_first(host) or None) if host else None, (
        int(_first(port)) if port and _first(port).isdigit() else None
    )


def _pgport_env() -> int | None:
    value = os.environ.get("PGPORT")
    if value and _first(value).isdigit():
        return int(_first(value))
    return None


def _scrub_exc(exc: BaseException) -> str:
    """``str(exc)``, with any embedded URL's userinfo removed — a libpq
    error naming the server it tried never carries credentials, but this
    stays consistent with every other surface that interpolates ``{exc}``
    into a failure message (``surrealdb``, ``webhook``, ``mcp``)."""
    return http_conventions.scrub_embedded_urls(str(exc))


def _jsonable(value: Any) -> Any:
    """Coerce a driver-decoded value to a JSON-safe one.

    ``jsonb`` columns already decode to ``dict``/``list`` by default; this
    recurses into them (a no-op past the first level) and converts the
    three types the default decode leaves non-JSON: ``Decimal`` to its exact
    string (never a ``float`` — money must not round), a date/time value to
    ISO-8601, and a ``UUID`` to its string form.
    """
    if value is None or isinstance(value, bool | int | float | str):
        return value
    if isinstance(value, decimal.Decimal):
        return str(value)
    if isinstance(value, datetime.datetime | datetime.date | datetime.time):
        return value.isoformat()
    if isinstance(value, uuid.UUID):
        return str(value)
    if isinstance(value, bytes | bytearray | memoryview):
        return bytes(value).hex()
    if isinstance(value, dict):
        return {str(k): _jsonable(v) for k, v in value.items()}
    if isinstance(value, list | tuple | set):
        return [_jsonable(item) for item in value]
    return str(value)


def _bind_params(psycopg: Any, params: dict[str, Any] | None) -> dict[str, Any]:
    """*params* with every ``dict``/``list`` value wrapped as ``jsonb`` —
    psycopg never adapts a bare ``dict``/``list`` parameter on its own, and
    values are bound, never interpolated into the SQL text."""
    if not params:
        return {}
    jsonb = psycopg.types.json.Jsonb
    return {
        str(k): (jsonb(v) if isinstance(v, dict | list) else v) for k, v in params.items()
    }


def _fetch_rows(cur: Any) -> list[dict[str, Any]]:
    if cur.description is None:
        return []
    return [{str(k): _jsonable(v) for k, v in row.items()} for row in cur.fetchall()]


def _columns(cur: Any) -> list[str] | None:
    if cur.description is None:
        return None
    return [col.name for col in cur.description]


def _require_sql(params: dict[str, Any], *, mode: str) -> str:
    sql = params.get("sql")
    if not isinstance(sql, str) or not sql.strip():
        raise ValueError(f"postgres {mode} requires params['sql'] as a non-empty string.")
    return sql


def _require_bound_params(params: dict[str, Any], *, mode: str) -> dict[str, Any]:
    bound = params.get("params")
    if bound is not None and not isinstance(bound, dict):
        raise ValueError(f"postgres {mode}: params['params'] must be a dict of bound values.")
    return bound or {}


def _parse_statements(params: dict[str, Any]) -> list[tuple[str, dict[str, Any]]]:
    statements = params.get("statements")
    if not isinstance(statements, list) or not statements:
        raise ValueError(
            "postgres transaction requires params['statements'] as a non-empty list."
        )
    parsed: list[tuple[str, dict[str, Any]]] = []
    for index, statement in enumerate(statements):
        if not isinstance(statement, dict):
            raise ValueError(
                f"postgres transaction: statements[{index}] must be an object with 'sql'."
            )
        sql = statement.get("sql")
        if not isinstance(sql, str) or not sql.strip():
            raise ValueError(
                f"postgres transaction: statements[{index}] requires 'sql' as a non-empty "
                "string."
            )
        bound = statement.get("params")
        if bound is not None and not isinstance(bound, dict):
            raise ValueError(
                f"postgres transaction: statements[{index}]['params'] must be a dict."
            )
        parsed.append((sql, bound or {}))
    return parsed


PARAMS = ToolParams(
    group="Databases and storage",
    about="Runs SQL on Postgres.",
    modes=(
        Mode("query", "Runs a statement, and gives its rows."),
        Mode("execute", "Runs a statement, and gives how many rows it changed."),
        Mode("transaction", "Runs several statements. If one fails, none of them counts."),
    ),
    default_mode="query",
    takes=(
        Param("sql", "text", "The statement. A value stands in it as `%(name)s`, and comes from `params`.", modes=("query", "execute"), needed=True),
        Param("params", "mapping", "The values for the statement, by name. The database never takes them for SQL.", modes=("query", "execute"), default_about="none"),
        Param("statements", "list[mapping]", "The statements, each with its `sql` and its `params`.", modes=("transaction",), needed=True),
        Param("read_only", "bool", "The database then refuses to change anything.", default=False),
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

        mode = str(params.get("mode") or "query").lower()
        if mode not in PARAMS.mode_names:
            raise ValueError(
                f"postgres: unknown mode {mode!r}. Expected one of: {', '.join(PARAMS.mode_names)}."
            )
        read_only = _as_bool(params.get("read_only"), default=False)

        if mode == "transaction":
            statements = _parse_statements(params)
        else:
            statements = [(_require_sql(params, mode=mode), _require_bound_params(params, mode=mode))]

        psycopg = _load_driver()
        conninfo = (os.environ.get("DATABASE_URL") or "").strip()

        try:
            conn = psycopg.connect(conninfo, **self._connect_kwargs())
        except Exception as exc:
            return ToolResult(
                value=None,
                raw={"mode": mode, "sqlstate": getattr(exc, "sqlstate", None), "retryable": True},
                stdout=None,
                stderr=f"{CANNOT_CONNECT} ({_scrub_exc(exc)}).",
                exit_code=None,
                ok=False,
            )

        try:
            rows_per_statement: list[list[dict[str, Any]]] = []
            rowcounts: list[int] = []
            columns_per_statement: list[list[str] | None] = []
            conn.read_only = read_only
            with conn.transaction():
                for sql, bound in statements:
                    with conn.cursor(row_factory=psycopg.rows.dict_row) as cur:
                        cur.execute(sql, _bind_params(psycopg, bound))
                        rows_per_statement.append(_fetch_rows(cur))
                        rowcounts.append(cur.rowcount)
                        columns_per_statement.append(_columns(cur))
        except Exception as exc:
            return ToolResult(
                value=None,
                raw={
                    "mode": mode,
                    "sqlstate": getattr(exc, "sqlstate", None),
                    "retryable": False,
                },
                stdout=None,
                stderr=f"postgres {mode} failed: {_scrub_exc(exc)}",
                exit_code=None,
                ok=False,
            )
        finally:
            conn.close()

        if mode == "query":
            value: Any = rows_per_statement[0]
            raw_rowcount: Any = rowcounts[0]
            raw_columns: Any = columns_per_statement[0]
        elif mode == "execute":
            value = rowcounts[0]
            raw_rowcount = rowcounts[0]
            raw_columns = columns_per_statement[0]
        else:
            value = rows_per_statement
            raw_rowcount = rowcounts
            raw_columns = columns_per_statement

        return ToolResult(
            value=value,
            raw={"mode": mode, "rowcount": raw_rowcount, "columns": raw_columns},
            stdout=None,
            stderr=None,
            exit_code=None,
        )

    def _probe_host_port(self) -> tuple[str, int]:
        """The ``(host, port)`` ``check()`` probes — resolved the same way
        ``execute()`` connects: this plugin's own ``host``/``port`` first,
        else ``DATABASE_URL``, else ``PGHOST``/``PGPORT``, else
        ``localhost:5432``. Each field resolves independently, matching
        ``_connect_kwargs()``, which overrides only the fields it sets."""
        url_host, url_port = _database_url_host_port()
        host = self.host or url_host or os.environ.get("PGHOST") or "localhost"
        port = self.port or url_port or _pgport_env() or 5432
        return _first(host), port

    def check(self) -> CheckResult:
        missing: list[str] = []
        driver_available = _driver_available()
        if not driver_available:
            missing.append("library:psycopg")

        host, port = self._probe_host_port()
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
