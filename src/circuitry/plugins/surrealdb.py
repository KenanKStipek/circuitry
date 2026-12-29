"""SurrealDB tool plugin via the official ``surrealdb`` SDK.

Optional dep: ``surrealdb``. Install with
``pip install circuitry-cof[surrealdb]``.

Auth: credentials are read from the environment ONLY — ``SURREAL_USER`` +
``SURREAL_PASS``, or a pre-issued JWT in ``SURREAL_TOKEN``. They are never
read from ``runtime.plugins.surrealdb``, so they cannot reach
``runtime.effective_settings`` or persisted run state.

Config (``runtime.plugins.surrealdb``):
  - ``url``: RPC endpoint (default ``ws://localhost:8000/rpc``).
  - ``namespace`` / ``database``: bound with ``USE`` after signin. Either
    may be overridden per-effect via params.

A ``query`` may hold more than one statement; a failing statement raises,
whichever one it is.
"""

from __future__ import annotations

import importlib.util
import os
import socket
import sys
from collections.abc import Callable
from dataclasses import dataclass
from typing import Any
from urllib.parse import urlsplit

from .. import http_conventions
from ..curl_support import redact_host_url
from ..preflight import CheckResult
from ..surrealdb_sdk import (
    is_record_range,
    open_client,
    record_target,
    run_delete_range,
    run_query_raw,
    run_select,
    run_select_range,
    run_write,
)
from .base import ToolResult
from .tool_params import Mode, OneOf, Param, ToolParams

DEFAULT_URL = "ws://localhost:8000/rpc"

_DEFAULT_PORTS = {"ws": 8000, "wss": 443, "http": 8000, "https": 443}


def _load_sdk() -> Any:
    try:
        from surrealdb import Surreal  # type: ignore[import-not-found]
    except ImportError as exc:
        # Rich renders `[...]` as console markup, so the extras form is
        # spelled out rather than written as circuitry-cof[surrealdb].
        raise RuntimeError(
            "surrealdb: surrealdb SDK not installed. "
            "Install with: pip install surrealdb"
        ) from exc
    return Surreal


def _sdk_available() -> bool:
    """Whether the SDK is importable, without importing it.

    ``find_spec`` raises for an already-imported module that carries no
    ``__spec__`` (test doubles, namespace shims), so an in-``sys.modules``
    entry short-circuits the lookup.
    """
    module = sys.modules.get("surrealdb")
    if module is not None:
        return True
    try:
        return importlib.util.find_spec("surrealdb") is not None
    except (ImportError, ValueError):
        return False


def _credentials() -> dict[str, str]:
    """Resolve credentials from the environment.

    Returns either ``{"token": ...}`` or ``{"username": ..., "password": ...}``.
    """
    token = (os.environ.get("SURREAL_TOKEN") or "").strip()
    if token:
        return {"token": token}
    user = (os.environ.get("SURREAL_USER") or "").strip()
    password = os.environ.get("SURREAL_PASS") or ""
    if user and password:
        return {"username": user, "password": password}
    raise RuntimeError(
        "surrealdb: no credentials. Set SURREAL_USER and SURREAL_PASS, or "
        "SURREAL_TOKEN. Credentials are read from the environment only — "
        "never from runtime.plugins.surrealdb."
    )


def _is_timeout_error(exc: BaseException) -> bool:
    """A request that timed out, as distinct from one that never reached the server.

    SDK 3.x raises its own ``TransportTimeoutError`` for this; SDK 2.x has no
    request timeout and never raises it. Checked ahead of
    ``_is_connection_error`` so a slow query is reported as having timed out,
    not as the server being unreachable.
    """
    try:
        from surrealdb.errors import (
            TransportTimeoutError,  # type: ignore[import-not-found]
        )
    except ImportError:
        pass
    else:
        if isinstance(exc, TransportTimeoutError):
            return True
    if isinstance(exc, TimeoutError | socket.timeout):
        return True
    text = f"{type(exc).__name__}: {exc}".lower()
    return "timed out" in text or "timeout" in text


def _is_connection_error(exc: BaseException) -> bool:
    """Best-effort split between 'server unreachable' and 'server said no'.

    The SDK wraps transport failures in its own exception types, so type
    checks alone under-report; the message sniff catches the wrapped cases.
    A timeout is never a connection error here -- see ``_is_timeout_error``.
    """
    if _is_timeout_error(exc):
        return False
    if isinstance(exc, ConnectionError | socket.gaierror | OSError):
        return True
    text = f"{type(exc).__name__}: {exc}".lower()
    return any(
        needle in text
        for needle in (
            "refused",
            "unreachable",
            "connection",
            "name or service not known",
            "failed to establish",
            "handshake",
        )
    )


def _scrub_exc(exc: BaseException) -> str:
    """``str(exc)``, with any embedded URL's userinfo removed (issue
    #819) -- the SDK's own exception text can echo the configured
    ``url`` back (a connection-refused message naming the address it
    tried, say), and every place here that interpolates ``({exc})``
    into a failure message goes through this first.
    """
    return http_conventions.scrub_embedded_urls(str(exc))


def _jsonable(value: Any) -> Any:
    """Coerce SDK objects (RecordID, datetime, Decimal, ...) to JSON-safe types.

    Tool values land in run state, which is serialized to JSON; anything the
    encoder can't handle would fail the run *after* the write already
    happened server-side.
    """
    if value is None or isinstance(value, bool | int | float | str):
        return value
    if isinstance(value, dict):
        return {str(k): _jsonable(v) for k, v in value.items()}
    if isinstance(value, list | tuple | set):
        return [_jsonable(item) for item in value]
    return str(value)


def _require_str(params: dict[str, Any], keys: tuple[str, ...], *, mode: str) -> str:
    for key in keys:
        value = params.get(key)
        if isinstance(value, str) and value.strip():
            return value.strip()
    expected = " / ".join(f"params[{k!r}]" for k in keys)
    raise ValueError(f"surrealdb {mode} requires {expected} as a non-empty string.")


def _require_data(params: dict[str, Any], *, mode: str) -> dict[str, Any]:
    data = params.get("data")
    if not isinstance(data, dict):
        raise ValueError(f"surrealdb {mode} requires params['data'] as a dict.")
    return data


def _build_call(mode: str, params: dict[str, Any]) -> Callable[[Any], Any]:
    """Validate params up front and return the SDK call to run once connected.

    Argument validation happens before any socket is opened so a malformed
    effect fails fast and identically whether or not a server is reachable.
    """
    if mode == "query":
        statement = _require_str(params, ("query",), mode="query")
        variables = params.get("params")
        if variables is not None and not isinstance(variables, dict):
            raise ValueError(
                "surrealdb query: params['params'] must be a dict of SurrealQL variables."
            )
        vars_dict: dict[str, Any] = dict(variables or {})

        def _query(db: Any) -> Any:
            response = (
                db.query_raw(statement, vars_dict) if vars_dict else db.query_raw(statement)
            )
            return run_query_raw(response, mode="query")

        return _query

    if mode == "select":
        target = _require_str(params, ("target", "record", "table"), mode="select")
        if is_record_range(target):
            return lambda db: run_select_range(db, target)
        return lambda db: run_select(db.select(record_target(target)))

    if mode == "create":
        table = _require_str(params, ("table", "target"), mode="create")
        data = _require_data(params, mode="create")
        return lambda db: run_write(db.create(record_target(table), data))

    if mode == "upsert":
        record = _require_str(params, ("record", "target"), mode="upsert")
        data = _require_data(params, mode="upsert")
        return lambda db: run_write(db.upsert(record_target(record), data))

    record = _require_str(params, ("record", "target"), mode="delete")
    if is_record_range(record):
        return lambda db: run_delete_range(db, record)
    return lambda db: run_write(db.delete(record_target(record)))


def _signin_scopes(namespace: str, database: str) -> list[dict[str, str]]:
    """Namespace/database pairs to try in a signin payload, most specific first.

    SurrealDB's signin has no cross-level fallback server-side: a payload
    carrying both fields only matches a DATABASE-scoped user, one with just
    ``namespace`` only matches a NAMESPACE-scoped user, and a bare payload
    only matches a ROOT user. This plugin's ``namespace``/``database`` are
    mandatory config (needed for ``USE`` regardless of auth level), so there
    is no way to tell from config alone which kind of user is configured —
    trying all three levels client-side covers ROOT, NAMESPACE-scoped, and
    DATABASE-scoped deployments with a single credential.
    """
    scopes: list[dict[str, str]] = []
    if namespace and database:
        scopes.append({"namespace": namespace, "database": database})
    if namespace:
        scopes.append({"namespace": namespace})
    scopes.append({})
    return scopes


def _authenticate(
    db: Any,
    creds: dict[str, str],
    *,
    url: str,
    namespace: str = "",
    database: str = "",
) -> None:
    try:
        if "token" in creds:
            db.authenticate(creds["token"])
        else:
            last_exc: Exception = RuntimeError("surrealdb: no signin scope attempted")
            for scope in _signin_scopes(namespace, database):
                try:
                    db.signin({**creds, **scope})
                    break
                except Exception as exc:
                    if _is_timeout_error(exc) or _is_connection_error(exc):
                        raise
                    last_exc = exc
            else:
                raise last_exc
    except Exception as exc:
        if _is_timeout_error(exc):
            raise RuntimeError(_timed_out(url, exc)) from exc
        if _is_connection_error(exc):
            raise RuntimeError(_unreachable(url, exc)) from exc
        raise RuntimeError(
            f"surrealdb: authentication rejected by {redact_host_url(url)} "
            f"({_scrub_exc(exc)}). Check SURREAL_TOKEN, or SURREAL_USER / SURREAL_PASS, "
            "and that the user has access to the configured namespace and database."
        ) from exc


def _unreachable(url: str, exc: BaseException) -> str:
    return (
        f"surrealdb: cannot connect to {redact_host_url(url)} ({_scrub_exc(exc)}). "
        "Is the server running and is runtime.plugins.surrealdb.url correct? "
        "Start one locally with: surreal start --user root --pass root"
    )


def _timed_out(url: str, exc: BaseException) -> str:
    return (
        f"surrealdb: {redact_host_url(url)} timed out ({_scrub_exc(exc)}). The request may "
        "still be running on the server; a slow query may need more time than this "
        "client allows."
    )


PARAMS = ToolParams(
    group="Databases and storage",
    about="Queries SurrealDB.",
    modes=(
        Mode("query", "Runs statements in SurrealQL."),
        Mode("select", "Gives a table, one record, or a range of records."),
        Mode("create", "Adds a record to a table."),
        Mode("upsert", "Writes a record, whether it is there or not."),
        Mode("delete", "Deletes a record, or a range of records."),
    ),
    default_mode="query",
    takes=(
        Param("query", "text", "The statements, in SurrealQL.", modes=("query",), needed=True),
        Param("params", "mapping", "The values for the variables in the statements (`$name`).", modes=("query",), default_about="none"),
        Param("target", "text", "What to work on: a table (`person`), a record (`person:ann`), or a range (`person:1..10`).", modes=("select", "create", "upsert", "delete")),
        Param("table", "text", "The table. Another name for `target`.", modes=("select", "create")),
        Param("record", "text", "The record. Another name for `target`.", modes=("select", "upsert", "delete")),
        Param("data", "mapping", "What to write in the record.", modes=("create", "upsert"), needed=True),
        Param("namespace", "text", "Which namespace.", default_about="the one in your config; without one, it is needed", leaves_out=True),
        Param("database", "text", "Which database.", default_about="the one in your config; without one, it is needed", leaves_out=True),
    ),
    one_of=(
        OneOf(("target", "record", "table"), modes=("select",), more="first", same=True),
        OneOf(("table", "target"), modes=("create",), more="first", same=True),
        OneOf(("record", "target"), modes=("upsert", "delete"), more="first", same=True),
    ),
    extra="surrealdb",
    keys=("SURREAL_USER", "SURREAL_PASS"),
    setup="In place of the two you can set `SURREAL_TOKEN`.",
    example="""
- type: tool
  name: adults
  provider: surrealdb
  params:
    query: "SELECT name FROM person WHERE age >= $age"
    params: {age: 18}
    namespace: my_app
    database: my_app
""",
)


@dataclass(frozen=True)
class SurrealDBPlugin:
    name: str = "surrealdb"
    url: str = DEFAULT_URL
    namespace: str = ""
    database: str = ""

    @property
    def base_url(self) -> str:
        """Surfaced as the effect's target in verbose/TUI output."""
        return self.url

    def execute(
        self,
        *,
        params: dict[str, Any],
        timeout_seconds: int = 300,
    ) -> ToolResult:
        del timeout_seconds  # the SDK's own request timeout is disabled -- see open_client().

        mode = str(params.get("mode") or "query").lower()
        if mode not in PARAMS.mode_names:
            raise ValueError(
                f"surrealdb: unknown mode {mode!r}. Expected one of: {', '.join(PARAMS.mode_names)}."
            )

        call = _build_call(mode, params)

        namespace = (
            params.get("namespace")
            if isinstance(params.get("namespace"), str)
            else self.namespace
        )
        database = (
            params.get("database")
            if isinstance(params.get("database"), str)
            else self.database
        )
        if not namespace or not database:
            raise ValueError(
                "surrealdb requires a namespace and a database. Set them under "
                "runtime.plugins.surrealdb (namespace / database) or per-effect "
                "via params."
            )

        surreal = _load_sdk()
        creds = _credentials()

        try:
            db = open_client(surreal, self.url)
        except Exception as exc:
            if _is_timeout_error(exc):
                raise RuntimeError(_timed_out(self.url, exc)) from exc
            if _is_connection_error(exc):
                raise RuntimeError(_unreachable(self.url, exc)) from exc
            raise RuntimeError(
                f"surrealdb: could not open {redact_host_url(self.url)} ({_scrub_exc(exc)})."
            ) from exc

        try:
            _authenticate(db, creds, url=self.url, namespace=namespace, database=database)
            try:
                db.use(namespace, database)
            except Exception as exc:
                raise RuntimeError(
                    f"surrealdb: USE {namespace} {database} failed ({_scrub_exc(exc)}). "
                    "Check the namespace / database names and the user's grants."
                ) from exc

            try:
                response = call(db)
            except Exception as exc:
                if _is_timeout_error(exc):
                    raise RuntimeError(_timed_out(self.url, exc)) from exc
                if _is_connection_error(exc):
                    raise RuntimeError(_unreachable(self.url, exc)) from exc
                raise RuntimeError(f"surrealdb {mode} failed: {_scrub_exc(exc)}") from exc
        finally:
            close = getattr(db, "close", None)
            if callable(close):
                try:
                    close()
                except Exception:
                    pass

        return ToolResult(
            value=_jsonable(response),
            raw={
                "mode": mode,
                "url": redact_host_url(self.url),
                "namespace": namespace,
                "database": database,
            },
            stdout=None,
            stderr=None,
            exit_code=None,
        )

    def check(self) -> CheckResult:
        missing: list[str] = []
        if not _sdk_available():
            missing.append("library:surrealdb")

        if not (os.environ.get("SURREAL_TOKEN") or "").strip():
            if not (os.environ.get("SURREAL_USER") or "").strip():
                missing.append("env:SURREAL_USER")
            if not (os.environ.get("SURREAL_PASS") or ""):
                missing.append("env:SURREAL_PASS")

        if not _host_reachable(self.url):
            missing.append(f"host:{redact_host_url(self.url)}")

        if missing:
            return CheckResult(
                ok=False,
                missing=missing,
                message=(
                    "pip install surrealdb; export SURREAL_USER / SURREAL_PASS "
                    "(or SURREAL_TOKEN); surreal start --user root --pass root"
                ),
            )
        return CheckResult(ok=True, missing=[])


def _host_reachable(url: str, *, timeout: float = 2.0) -> bool:
    try:
        parts = urlsplit(url)
        host = parts.hostname
        if not host:
            return False
        port = parts.port or _DEFAULT_PORTS.get(parts.scheme, 8000)
        with socket.create_connection((host, port), timeout=timeout):
            return True
    except Exception:
        return False
