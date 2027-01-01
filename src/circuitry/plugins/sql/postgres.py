"""Postgres, and CockroachDB, through psycopg 3. The tool ``postgres``
(``plugins/postgres.py``) is this, too, under its old name."""

from __future__ import annotations

import importlib.util
import os
import re
import sys
from collections.abc import Iterator, Mapping
from contextlib import contextmanager
from typing import Any, ClassVar
from urllib.parse import unquote, urlsplit

from ...preflight import CheckResult
from ...python_libraries import how_to_add
from .job import Job, Ran, Session, Step
from .kind import Kind, Place, ServerKind, host_reachable, milliseconds_for
from .statement import Dialect
from .values import jsonable

DEFAULT_SSLMODE = "require"
INSECURE_SSLMODES = frozenset({"disable", "allow", "prefer"})

#: What psycopg takes for the place of a value, a name among them, as it goes through a
#: text: a `%%` is taken as a whole.
_PLACE = re.compile(r"%(?:\(([^)]+)\)[sbt]|.)")

DIALECT = Dialect(has_e_texts=True, has_dollar_texts=True, has_nested_comments=True)


def load_driver(tool: str) -> Any:
    try:
        import psycopg  # type: ignore[import-not-found]
    except ImportError as exc:
        raise RuntimeError(
            f"{tool}: psycopg not installed. {how_to_add('psycopg[binary]')}"
        ) from exc
    return psycopg


def driver_available() -> bool:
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


def _first(value: Any) -> str:
    """The first item of a comma-joined libpq multi-host/multi-port value
    (or just ``str(value)`` for a single one) — ``check()`` probes only the
    first host of a ``host1,host2`` ``DATABASE_URL``, same as connecting
    would try first."""
    return str(value).split(",")[0].strip()


def _unreadable(variable: str) -> ValueError:
    """For an address that can't be read: without a piece of it, as any piece can be one
    of its password."""
    return ValueError(
        f"{variable} can't be read as an address. It has to be like "
        "postgresql://user:password@host:5432/database. In a password, @ is written as %40, "
        ": as %3A, / as %2F, % as %25 and # as %23"
    )


def _conninfo(url: str, variable: str) -> dict[str, Any]:
    """``{"host": ..., "port": ...}`` (whatever keys *url*, the text of *variable*, sets),
    via ``psycopg.conninfo.conninfo_to_dict`` when the driver is installed, else a
    best-effort ``urlsplit`` fallback. Raises for one that the driver can't read, or reads
    a part of the password in for another thing."""
    if not url:
        return {}
    try:
        from psycopg import conninfo
    except ImportError:
        found = _conninfo_fallback(url)
    else:
        try:
            found = dict(conninfo.conninfo_to_dict(url))
        except Exception:
            raise _unreadable(variable) from None
    _, is_url, rest = url.partition("://")
    after_the_host = re.split(r"[/?]", rest, maxsplit=1)[1:] if is_url else []
    ports = str(found.get("port") or "").split(",")
    if (
        "@" in str(found.get("host") or "")
        or any("@" in part.partition("?")[0] for part in after_the_host)
        or any(port.strip() and not port.strip().isdigit() for port in ports)
    ):
        raise _unreadable(variable)
    return found


def _conninfo_fallback(url: str) -> dict[str, Any]:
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
    if port_str:
        info["port"] = port_str
    return info


def host_and_port(
    url: str, host: str | None = None, port: int | None = None, *, variable: str = "DATABASE_URL"
) -> tuple[str, int]:
    """Where a connection goes: *host* and *port* of the settings first, else
    *url*, else ``PGHOST``/``PGPORT``, else ``localhost:5432``. Each on its own,
    as libpq does it."""
    info = _conninfo(url, variable)
    for given in (port, info.get("port"), os.environ.get("PGPORT")):
        if given and _first(given).isdigit():
            port = int(_first(given))
            break
    return (
        _first(host or _first(info.get("host") or "") or os.environ.get("PGHOST") or "localhost"),
        port or 5432,
    )


def connect(psycopg: Any, url: str, variable: str, options: Mapping[str, Any]) -> Any:
    """A connection to *url*, the text of *variable*. What the driver says of an address
    that it can't read has pieces of it, so that is looked at first."""
    _conninfo(url, variable)
    return psycopg.connect(url, **options)


class PostgresSession(Session):
    """*passes_names_on*: psycopg finds the names in the text itself, as it always
    did for the tool ``postgres``."""

    def __init__(
        self,
        psycopg: Any,
        connection: Any,
        *,
        read_only: bool,
        statement_timeout_ms: int | None = None,
        passes_names_on: bool = False,
    ) -> None:
        self._psycopg = psycopg
        self._connection = connection
        self._statement_timeout_ms = statement_timeout_ms
        self._passes_names_on = passes_names_on
        # Only holds inside a transaction of its own, which is why there is
        # always one: with autocommit it does nothing, silently.
        connection.read_only = read_only

    @contextmanager
    def transaction(self) -> Iterator[None]:
        with self._connection.transaction():
            if self._statement_timeout_ms is not None:
                # Not as an option of the connection: a pooler refuses those.
                self._connection.execute(
                    f"SET LOCAL statement_timeout = {int(self._statement_timeout_ms)}"
                )
            yield

    def run(self, step: Step) -> Ran:
        if self._passes_names_on:
            text = step.sql
        else:
            text = step.statement.text(
                lambda name: f"%({name})s", lambda plain: plain.replace("%", "%%")
            )
        jsonb = self._psycopg.types.json.Jsonb
        values = {
            str(k): (jsonb(v) if isinstance(v, dict | list) else v) for k, v in step.values.items()
        }
        # (The tool `postgres` passes values on that aren't in the text, too.)
        if not any(place[1] for place in _PLACE.finditer(text)):
            self._refuse_several(text)
        with self._connection.cursor(row_factory=self._psycopg.rows.dict_row) as cursor:
            cursor.execute(text, values)
            if cursor.description is None:
                return Ran([], cursor.rowcount, None)
            rows = [
                self.counted({str(k): jsonable(v) for k, v in row.items()})
                for row in cursor.fetchall()
            ]
            return Ran(rows, cursor.rowcount, [column.name for column in cursor.description])

    def _refuse_several(self, text: str) -> None:
        """Has the server itself look that *text* is one statement. Without the place of
        a value in it, psycopg sends it as it is, and the server would run all that is in it, a
        ``COMMIT`` that ends a read-only transaction as well."""
        encoding = self._connection.info.encoding
        looked_at = self._connection.pgconn.prepare(b"", text.replace("%%", "%").encode(encoding))
        if looked_at.status == self._psycopg.pq.ExecStatus.FATAL_ERROR:
            raise self._psycopg.errors.error_from_result(looked_at, encoding)

    def close(self) -> None:
        self._connection.close()


class PostgresKind(ServerKind):
    name = "postgres"
    title = "Postgres, and CockroachDB"
    dialect = DIALECT
    module = "psycopg"
    package = "psycopg[binary]"
    variables = ("DATABASE_URL", "PGHOST", "PGPORT", "PGUSER", "PGPASSWORD", "PGDATABASE")
    default_port = 5432
    schemes = ("postgresql", "postgres")
    settings: ClassVar[Mapping[str, str]] = {
        **{k: v for k, v in ServerKind.settings.items() if k != "allow_insecure"},
        "sslmode": "how the connection is encrypted, `require` without it",
        "allow_insecure": "`true` allows an `sslmode` of `disable`, `allow` or `prefer`",
    }

    def driver(self) -> Any:
        return load_driver("sql")

    def _sslmode(self, place: Place) -> str:
        mode = str(place.settings.get("sslmode") or DEFAULT_SSLMODE).strip().lower()
        if mode in INSECURE_SSLMODES and not place.settings.get("allow_insecure"):
            raise ValueError(
                f"sslmode {mode!r} can send the password without encryption. Set "
                "runtime.plugins.sql.postgres.sslmode to 'require', 'verify-ca' or 'verify-full', "
                "or also allow_insecure to true, for a database on this computer"
            )
        return mode

    def connect(self, place: Place, job: Job) -> Session:
        psycopg = self.driver()
        options: dict[str, Any] = {"sslmode": self._sslmode(place)}
        for name, option in (("host", "host"), ("port", "port"), ("database", "dbname")):
            if place.setting(name):
                options[option] = place.setting(name)
        if place.settings.get("connect_timeout_s"):
            options["connect_timeout"] = int(place.settings["connect_timeout_s"])
        url = place.address(self.variables[0])
        if place.variable and not url:
            self.needed_address(place)
        connection = connect(psycopg, url, place.variable or self.variables[0], options)
        return PostgresSession(
            psycopg,
            connection,
            read_only=job.read_only,
            statement_timeout_ms=milliseconds_for(place, job),
        )

    def check(self, place: Place) -> CheckResult:
        ready = Kind.check(self, place)
        missing, hints = [*ready.missing], [ready.message] if ready.message else []
        try:
            self._sslmode(place)
        except ValueError as exc:
            hints.append(str(exc))
            return CheckResult(ok=False, missing=missing, message="; ".join(hints))
        url = place.address(self.variables[0])
        if place.variable and not url:
            return CheckResult(
                ok=False, missing=[*missing, f"env:{place.variable}"], message="; ".join(hints) or None
            )
        try:
            host, port = host_and_port(
                url,
                place.setting("host"),
                place.setting("port"),
                variable=place.variable or self.variables[0],
            )
        except ValueError as exc:
            return CheckResult(ok=False, missing=missing, message="; ".join([*hints, str(exc)]))
        if not host.startswith("/") and not host_reachable(host, port):
            missing.append(f"host:{host}:{port}")
            hints.append(f"{host}:{port} is not accepting connections")
        return CheckResult(ok=not missing, missing=missing, message="; ".join(hints) or None)


KIND = PostgresKind()
