"""Microsoft SQL Server, through Microsoft's own driver, which brings its ODBC
driver along."""

from __future__ import annotations

import re
import time
from collections.abc import Mapping
from dataclasses import replace
from typing import Any, ClassVar

from .job import (
    ROWS_AT_ONCE,
    TOOK_TOO_LONG,
    Failure,
    Job,
    Ran,
    Session,
    Step,
    failure_of,
    go_on,
    in_parts,
    interrupted_in_time,
)
from .kind import Address, Place, ServerKind, milliseconds_for, refuse_unencrypted
from .statement import Dialect, Statement
from .values import without_mappings

#: One ``key=value`` of an address in Microsoft's own form.
_PAIR = re.compile(r"\s*([^=;]+?)\s*=\s*(?:\{((?:[^}]|\}\})*)\}|([^;]*?))\s*(?:;|$)")
#: The other names of the keys that this tool looks at.
_SAME = {
    "address": "server",
    "addr": "server",
    "data source": "server",
    "network address": "server",
    "initial catalog": "database",
    "user id": "uid",
    "user": "uid",
    "password": "pwd",
}
#: What it says of a statement that was ended from outside.
_ENDED = ("HY008", "HYT00")
_ANYWHERE = re.compile(
    r"\b(?:COMMIT|ROLLBACK|BEGIN (?:DISTRIBUTED )?TRAN(?:SACTION)?|SAVE TRAN(?:SACTION)?"
    r"|SET IMPLICIT_TRANSACTIONS)\b"
)
_NOT_ENCRYPTED = frozenset({"no", "false", "optional", "0"})
#: How many values are fetched at once, as the driver has room for 256 MB.
_VALUES_AT_ONCE = 4000


class _Session(Session):
    """A connection begins its transaction by itself."""

    def __init__(self, connection: Any, deadline: float) -> None:
        self._connection = connection
        self._deadline = deadline

    def commit(self) -> None:
        self._connection.commit()

    def rollback(self) -> None:
        self._connection.rollback()

    def run(self, step: Step) -> Ran:
        values = tuple(
            without_mappings(step.values[part.name])
            for part in step.statement.parts
            if not isinstance(part, str)
        )
        text = step.statement.text(lambda _name: "?")
        cursor = self._connection.cursor()
        try:
            with interrupted_in_time(cursor.cancel, self._deadline):
                cursor.execute(text, values) if values else cursor.execute(text)
                ran = self._result(cursor)
                # An error after the first result only comes when the next one is asked for.
                while cursor.nextset():
                    go_on(self._deadline)
                    if self.wants_rows and ran.columns is None and cursor.description:
                        # What a procedure changes before its SELECT has a result of its own.
                        ran = self._result(cursor)
            return ran
        finally:
            cursor.close()

    def _result(self, cursor: Any) -> Ran:
        if not cursor.description:
            return Ran([], cursor.rowcount, None)
        columns = [str(column[0]) for column in cursor.description]
        at_once = max(1, min(ROWS_AT_ONCE, _VALUES_AT_ONCE // len(columns)))
        rows = self.rows_of(columns, in_parts(cursor.fetchmany, self._deadline, at_once))
        return Ran(rows, len(rows), columns)

    def close(self) -> None:
        self._connection.close()


def pairs_of(text: str) -> dict[str, str]:
    """The address *text* in Microsoft's own form, by its keys in small letters, each with
    the name that this driver knows. Of a key that is there twice, the first one counts, as
    in ODBC."""
    pairs: dict[str, str] = {}
    for key, quoted, plain in _PAIR.findall(text):
        name = key.lower()
        pairs.setdefault(_SAME.get(name, name), quoted.replace("}}", "}") or plain)
    # Of another driver, which this one doesn't need.
    pairs.pop("driver", None)
    return pairs


def connection_text(pairs: Mapping[str, str]) -> str:
    return "".join(
        f"{name}={{{value.replace('}', '}}')}}};" for name, value in pairs.items() if value
    )


class MssqlKind(ServerKind):
    name = "mssql"
    title = "Microsoft SQL Server"
    dialect = Dialect(name_quotes='"[', has_nested_comments=True)
    module = "mssql_python"
    package = "mssql-python"
    variables = ("MSSQL_URL",)
    default_port = 1433
    schemes = ("mssql", "sqlserver")
    cannot: ClassVar[Mapping[str, str]] = {
        "read_only": (
            "`kind: mssql` has no `read_only`, as SQL Server has nothing that makes sure of it. "
            "Leave it out, and use a login that may only read (its role is db_datareader)."
        )
    }

    def refusal(self, statement: Statement, mode: str, *, read_only: bool) -> str | None:
        why_not = super().refusal(statement, mode, read_only=read_only)
        if why_not is not None:
            return why_not
        # It needs no `;` between two statements, so nobody can count them: what would
        # end the transaction is looked for everywhere. These are all reserved words.
        if found := _ANYWHERE.search(statement.words):
            return (
                f"`{found[0]}` can't be in a statement here: the tool begins and ends the "
                "transaction itself. (A column of that name goes into brackets, `[commit]`.)"
            )
        return None

    def _pairs(self, place: Place) -> dict[str, str]:
        """The address as Microsoft writes it, by its keys in small letters."""
        text = place.address(self.variables[0])
        if not text and place.variable:
            return {}
        pairs: dict[str, str] = {}
        if "://" in text.split("=")[0]:
            address = self.address_from_url(text, place.variable or self.variables[0])
            pairs = {
                "server": f"{address.host},{address.port}",
                "database": address.database or "",
                "uid": address.user or "",
                "pwd": address.password or "",
                **{name.lower(): value for name, value in address.options.items()},
            }
            pairs = {name: value for name, value in pairs.items() if value}
        elif text:
            pairs = pairs_of(text)
            if "server" not in pairs:
                raise ValueError(
                    f"{place.variable or self.variables[0]} has to be like "
                    "Server=host,1433;Database=...;UID=...;PWD=...;, or mssql://user:password@host/database"
                )
        host, port = place.setting("host"), place.setting("port")
        if host or port:
            was_host, _, was_port = pairs.get("server", "localhost").partition(",")
            pairs["server"] = f"{host or was_host},{port or was_port or self.default_port}"
        if place.setting("database"):
            pairs["database"] = str(place.setting("database"))
        return pairs

    def address_from_url(self, url: str, variable: str) -> Address:
        found = self._read_url(url, variable)
        return Address(**{"host": "localhost", "port": self.default_port, **found})

    def address_of(self, place: Place) -> Address | None:
        pairs = self._pairs(place)
        if "server" not in pairs:
            return None
        host, _, port = pairs["server"].removeprefix("tcp:").partition(",")
        host, _, instance = host.partition("\\")
        address = Address(
            host="localhost" if host.strip() in (".", "(local)", "(localdb)") else host.strip(),
            port=int(port) if port.strip().isdigit() else self.default_port,
        )
        # Which port an instance has is known to the server alone.
        return replace(address, scheme="instance") if instance else address

    def connect(self, place: Place, job: Job) -> Session:
        mssql = self.driver()
        address = self.needed_address(place)
        pairs = self._pairs(place)
        is_encrypted = pairs.get("encrypt", "yes").lower() not in _NOT_ENCRYPTED
        if not is_encrypted and not address.is_this_computer:
            refuse_unencrypted(self, place, "Take `Encrypt` out of the address.")
        # (The timeout is the one for logging in.)
        timeout = int(place.settings.get("connect_timeout_s") or 10)
        connection = mssql.connect(connection_text(pairs), autocommit=False, timeout=timeout)
        return _Session(connection, time.monotonic() + milliseconds_for(place, job) / 1000)

    def failure(self, exc: BaseException) -> Failure:
        said = failure_of(exc)
        if said.sqlstate in _ENDED:
            return said._replace(message=TOOK_TOO_LONG)
        # "Driver Error: ...; DDBC Error: [Microsoft][SQL Server]Invalid object name 'a'."
        _, is_the_servers, rest = said.message.partition("DDBC Error:")
        if is_the_servers:
            said = said._replace(message=re.sub(r"^\s*(?:\[[^\]]*\]\s*)*", "", rest) or said.message)
        if said.message.startswith("Login failed"):
            message = (
                f"{said.message.rstrip('.')}. It also says this when there is no such database, or "
                "when the login may not use it"
            )
            return said._replace(message=message)
        return said


KIND = MssqlKind()
