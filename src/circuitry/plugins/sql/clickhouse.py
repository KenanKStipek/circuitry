"""ClickHouse, over HTTP, through its own driver.

The server binds a value only to a name with a type: ``{day:Date32}``. The driver
also takes ``%(day)s``, and writes the value into the text then.
"""

from __future__ import annotations

import datetime
import decimal
import logging
import re
import uuid
from collections.abc import Mapping
from typing import Any, ClassVar

from .job import (
    ASKING_WORDS,
    TOOK_TOO_LONG,
    Failure,
    Job,
    Ran,
    Session,
    Step,
    failure_of,
)
from .kind import (
    Place,
    ServerKind,
    is_this_computer,
    milliseconds_for,
    refuse_unencrypted,
)
from .statement import Dialect
from .values import rows_of, without_mappings

#: The number of an error of the server.
_TIMEOUT_EXCEEDED = 159
_ENCRYPTED_PORTS = (443, 8443)


def _type_of(name: str, value: Any) -> str:
    """The type that *value* has for the server."""
    if value is None:
        return "Nullable(String)"
    if isinstance(value, bool):
        return "Bool"
    if isinstance(value, int):
        for bits, is_signed in ((64, True), (256, True), (256, False)):
            low = -(2 ** (bits - 1)) if is_signed else 0
            if low <= value < 2 ** (bits - is_signed):
                return f"{'' if is_signed else 'U'}Int{bits}"
        raise ValueError(f"the value of {name!r} is a whole number that is too large for ClickHouse")
    for of, type_name in (
        (float, "Float64"),
        (datetime.datetime, "DateTime64(6)"),
        (datetime.date, "Date32"),
        (uuid.UUID, "UUID"),
    ):
        if isinstance(value, of):
            return type_name
    if isinstance(value, decimal.Decimal):
        exponent = value.as_tuple().exponent
        return f"Decimal(76, {max(0, -exponent) if isinstance(exponent, int) else 0})"
    return "String"


class _Session(Session):
    """It has no transactions: each statement counts by itself."""

    def __init__(self, client: Any, job: Job, milliseconds: int) -> None:
        self._client = client
        self._settings: dict[str, Any] = {"max_execution_time": max(1, milliseconds // 1000)}
        if job.read_only:
            self._settings["readonly"] = 1

    def run(self, step: Step) -> Ran:
        names = {name: f"value_{number}" for number, name in enumerate(step.statement.names, 1)}
        values = {name: without_mappings(value) for name, value in step.values.items()}
        types = {name: _type_of(name, value) for name, value in values.items()}
        text = step.statement.text(lambda name: f"{{{names[name]}:{types[name]}}}")
        given: dict[str, Any] = {"settings": self._settings}
        if values:
            given["parameters"] = {names[name]: value for name, value in values.items()}
        first = re.match(r"\w*", step.statement.words)
        if first is not None and first[0] in ClickhouseKind.asking_words:
            result = self._client.query(text, **given)
            columns = [str(name) for name in result.column_names]
            rows = result.result_rows
            if not columns and first[0] in ("SELECT", "WITH"):
                # Without a row it doesn't say how they are called.
                described = self._client.query(f"DESCRIBE ({text.rstrip().rstrip(';')}\n)", **given)
                columns = [str(row[0]) for row in described.result_rows]
            return Ran(rows_of(columns, rows), len(rows), columns)
        done = self._client.command(text, **given)
        summary = getattr(done, "summary", None)
        written = summary.get("written_rows") if isinstance(summary, Mapping) else None
        # It counts what it has written. How many rows a DELETE took away, it doesn't say.
        is_insert = step.statement.words.startswith("INSERT")
        return Ran([], int(written) if is_insert and written is not None else -1, None)

    def close(self) -> None:
        self._client.close()


class ClickhouseKind(ServerKind):
    name = "clickhouse"
    title = "ClickHouse"
    dialect = Dialect(
        name_quotes='"`', backslash_in="'\"`", has_dollar_texts=True, has_nested_comments=True
    )
    module = "clickhouse_connect"
    package = "clickhouse-connect"
    variables = (
        "CLICKHOUSE_URL",
        "CLICKHOUSE_HOST",
        "CLICKHOUSE_PORT",
        "CLICKHOUSE_USER",
        "CLICKHOUSE_PASSWORD",
        "CLICKHOUSE_DATABASE",
    )
    parts: ClassVar[Mapping[str, str]] = {
        "CLICKHOUSE_HOST": "host",
        "CLICKHOUSE_PORT": "port",
        "CLICKHOUSE_USER": "user",
        "CLICKHOUSE_PASSWORD": "password",
        "CLICKHOUSE_DATABASE": "database",
    }
    default_port = 8443
    schemes = ("https", "http")
    asking_words = (*ASKING_WORDS, "EXISTS")
    cannot: ClassVar[Mapping[str, str]] = {
        "transaction": (
            "`kind: clickhouse` has no `mode: transaction`, as ClickHouse has no transactions. Use "
            "a step with `mode: execute` for each statement."
        )
    }

    def default_port_of(self, found: Mapping[str, Any]) -> int:
        if found.get("scheme"):
            return 8123 if found["scheme"] == "http" else self.default_port
        return 8123 if is_this_computer(str(found.get("host") or "")) else self.default_port

    def connect(self, place: Place, job: Job) -> Session:
        # It writes an error to stderr by itself, which this tool says, too.
        logging.getLogger("clickhouse_connect").setLevel(logging.CRITICAL)
        clickhouse = self.driver()
        address = self.needed_address(place)
        is_encrypted = (
            address.scheme == "https" if address.scheme else address.port in _ENCRYPTED_PORTS
        )
        if not is_encrypted and not address.is_this_computer:
            refuse_unencrypted(self, place, "Use an https:// address, or the port 8443.")
        milliseconds = milliseconds_for(place, job)
        client = clickhouse.get_client(
            host=address.host,
            port=address.port,
            username=address.user or "default",
            password=address.password or "",
            database=address.database or "__default__",
            secure=is_encrypted,
            connect_timeout=int(place.settings.get("connect_timeout_s") or 10),
            send_receive_timeout=milliseconds // 1000 + 5,
            # Steps can run at the same time, and a session takes one after the other.
            autogenerate_session_id=False,
        )
        return _Session(client, job, milliseconds)

    def failure(self, exc: BaseException) -> Failure:
        said = failure_of(exc)
        if getattr(exc, "code", None) == _TIMEOUT_EXCEEDED:
            return said._replace(message=TOOK_TOO_LONG)
        # "Received ClickHouse exception, code: 60, server response: Code: 60.
        # DB::Exception: Unknown table ... (UNKNOWN_TABLE) (version 26.12 ...) (for url ...)",
        # with all that could stand in place of a mistake, or a page about passwords.
        message = said.message.rpartition("DB::Exception: ")[2]
        message = re.sub(r"\s*\((?:version|for url) .*", "", message, flags=re.DOTALL)
        message = re.sub(r"\. Expected one of: .*(?=\(\w+\)$)", ". ", message, flags=re.DOTALL)
        return said._replace(message=re.sub(r"\n\n.*(?=\(\w+\)$)", " ", message, flags=re.DOTALL).strip())


KIND = ClickhouseKind()
