"""MySQL and MariaDB, through Oracle's own driver in Python alone.

Only its prepared cursor hands the values over beside the text: the ordinary one
writes them into it. And only the driver in pure Python says what an error of a
prepared statement is: the faster one in C, which it takes by itself, makes each
of them "MySQL server has gone away".
"""

from __future__ import annotations

import datetime
import json
import math
import re
import time
from collections.abc import Callable, Mapping
from contextlib import suppress
from functools import partial
from typing import Any, ClassVar

from ...core.output_limit import OutputLimitExceeded
from .job import (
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
from .kind import Place, ServerKind, milliseconds_for, refuse_unencrypted
from .statement import RUNS_WHAT_IT_EXPLAINS, Dialect, Statement
from .values import without_mappings

#: The number that MySQL has for its type JSON.
_JSON = 245
#: "This command is not supported in the prepared statement protocol yet".
_CANT_BE_PREPARED = 1295
#: From MySQL, or the driver, and from MariaDB.
_TOOK_TOO_LONG = (3024, 1969)
#: What changes how a text in quotes is read: this tool has to read it as the
#: server does.
_OTHER_QUOTES = frozenset({"ANSI", "ANSI_QUOTES", "NO_BACKSLASH_ESCAPES"})
#: What the address can have after its `?`.
_OPTIONS = ("ssl_ca", "ssl_cert", "ssl_key", "ssl_verify_cert", "ssl_verify_identity", "unix_socket")


def _value(value: Any) -> Any:
    if isinstance(value, datetime.timedelta):  # A TIME, which can be over a day.
        seconds = int(abs(value).total_seconds())
        sign = "-" if value < datetime.timedelta() else ""
        rest = f".{value.microseconds:06}" if value.microseconds else ""
        return f"{sign}{seconds // 3600:02}:{seconds // 60 % 60:02}:{seconds % 60:02}{rest}"
    return value


def _from_json(value: Any) -> Any:
    if value is None:
        return None
    return json.loads(bytes(value) if isinstance(value, bytearray) else value)


class _Session(Session):
    def __init__(
        self, connection: Any, job: Job, milliseconds: int, connect_again: Callable[[], Any]
    ) -> None:
        self._connection = connection
        self._connect_again = connect_again
        self._was_ended = False
        self._read_only = job.read_only
        self._milliseconds = milliseconds
        # For the results after the first one. (The `nextset` of a prepared cursor fails for
        # one with rows, and a new cursor would first ask the server whether it is there.)
        self._rest = connection.cursor()
        [[version, mode]] = self._ask("SELECT VERSION(), @@sql_mode")
        modes = [name for name in str(mode).split(",") if name and name not in _OTHER_QUOTES]
        self._tell(f"SET SESSION sql_mode = '{','.join(modes)}'")
        if "mariadb" in str(version).lower():
            self._tell(f"SET SESSION max_statement_time = {milliseconds / 1000}")
        else:
            self._tell(f"SET SESSION max_execution_time = {milliseconds}")

    def _tell(self, text: str) -> None:
        """For statements of this tool's own."""
        cursor = self._connection.cursor()
        try:
            cursor.execute(text)
        finally:
            cursor.close()

    def _ask(self, text: str) -> list[Any]:
        cursor = self._connection.cursor()
        try:
            cursor.execute(text)
            rows: list[Any] = cursor.fetchall()
            return rows
        finally:
            cursor.close()

    def _end_the_statement(self) -> None:
        """Has the server itself end what runs there, over a second connection: the first
        one waits for it, and if it were only closed, the statement would run on."""
        if self._was_ended:
            return
        self._was_ended = True
        try:
            second = self._connect_again()
            try:
                cursor = second.cursor()
                cursor.execute(f"KILL QUERY {int(self._connection.connection_id)}")
                cursor.close()
            finally:
                second.close()
        except Exception:
            # Then at least the run goes on without it.
            self._connection.shutdown()

    def begin(self) -> None:
        if self._read_only:
            # For the whole session, as a statement like CREATE TABLE ends the
            # transaction by itself, and would then go through.
            self._tell("SET SESSION TRANSACTION READ ONLY")
        self._tell("START TRANSACTION READ ONLY" if self._read_only else "START TRANSACTION")

    def commit(self) -> None:
        self._connection.commit()

    def rollback(self) -> None:
        self._connection.rollback()

    def run(self, step: Step) -> Ran:
        text = step.statement.text(lambda _name: "?")
        _refuse_what_the_driver_would_change(text)
        for name, value in step.values.items():
            if isinstance(value, int) and not -(2**63) <= value < 2**64:
                raise ValueError(f"the value of {name!r} is a whole number that is too large for MySQL")
        values = tuple(
            without_mappings(step.values[part.name])
            for part in step.statement.parts
            if not isinstance(part, str)
        )
        deadline = time.monotonic() + self._milliseconds / 1000
        try:
            with interrupted_in_time(self._end_the_statement, deadline):
                ran = self._run(text, values, deadline)
        except OutputLimitExceeded:
            raise
        except Exception as exc:
            if self._was_ended:
                raise TimeoutError(TOOK_TOO_LONG) from exc
            raise
        except BaseException:
            # A signal. What comes next, a rollback, would wait for the statement.
            self._end_the_statement()
            raise
        # (A SLEEP that was ended is no error.)
        if self._was_ended:
            raise TimeoutError(TOOK_TOO_LONG)
        return ran

    def _run(self, text: str, values: tuple[Any, ...], deadline: float) -> Ran:
        cursor, is_prepared = self._connection.cursor(prepared=True), True
        try:
            cursor.execute(text, values)
        except Exception as exc:
            cursor.close()
            if getattr(exc, "errno", None) != _CANT_BE_PREPARED or values or self._read_only:
                raise
            # No values, so there is nothing that could get into the text.
            cursor, is_prepared = self._connection.cursor(), False
            cursor.execute(text)
        try:
            ran = self._result(cursor, deadline)
            self._read_the_rest(is_prepared, deadline)
        except BaseException as exc:
            # (An error of the server is the last that it says, and has a code.)
            has_ended = getattr(exc, "sqlstate", None) is not None
            if not has_ended and (
                self._connection.unread_result or self._connection.have_next_result
            ):
                # Nothing else can be sent before the rest is read, so the connection
                # goes, and the server takes back what the transaction did.
                self._end_the_statement()
                self._connection.shutdown()
            with suppress(Exception):
                cursor.close()
            raise
        cursor.close()
        return ran

    def _result(self, cursor: Any, deadline: float) -> Ran:
        if not cursor.description:
            return Ran([], cursor.rowcount, None)
        columns = [str(column[0]) for column in cursor.description]
        read = [_from_json if column[1] == _JSON else _value for column in cursor.description]
        # Not `fetchall`: an error after the first row is one more row to it, and then it
        # waits for an end that never comes.
        rows = self.rows_of(
            columns,
            (
                [take(value) for take, value in zip(read, row, strict=True)]
                for row in in_parts(cursor.fetchmany, deadline)
            ),
        )
        return Ran(rows, len(rows), columns)

    def _read_the_rest(self, is_prepared: bool, deadline: float) -> None:
        """A CALL can have more than one result. What isn't read of it, the driver takes for
        the answer to what is sent next, and an error in it for one of the COMMIT."""
        while self._rest.nextset():
            while self._connection.unread_result:
                self._connection.get_rows(
                    1, binary=is_prepared, columns=self._rest.description
                )
                go_on(deadline)

    def close(self) -> None:
        self._connection.close()


def _refuse_what_the_driver_would_change(text: str) -> None:
    """The driver takes a ``%s`` for a place of a value, where it doesn't see that it
    is in quotes."""
    if "%s" not in text:
        return
    from mysql.connector import cursor  # type: ignore[import-not-found]

    place = getattr(cursor, "RE_SQL_FIND_PARAM", re.compile(rb"%s"))
    if place.search(text.encode("utf-8", "replace")):
        raise ValueError(
            "the driver of MySQL would take the `%s` in this statement for the place of a value. "
            "Put the text that it is in into `params`, or a space after a `%` that is a sign"
        )


class MysqlKind(ServerKind):
    name = "mysql"
    title = "MySQL, and MariaDB"
    dialect = Dialect(
        text_quotes="'\"",
        name_quotes="`",
        backslash_in="'\"",
        has_hash_comments=True,
        dashes_need_a_space=True,
        has_marked_comments=True,
    )
    module = "mysql.connector"
    package = "mysql-connector-python"
    variables = (
        "MYSQL_URL",
        "MYSQL_HOST",
        "MYSQL_PORT",
        "MYSQL_USER",
        "MYSQL_PASSWORD",
        "MYSQL_DATABASE",
    )
    parts: ClassVar[Mapping[str, str]] = {
        "MYSQL_HOST": "host",
        "MYSQL_PORT": "port",
        "MYSQL_USER": "user",
        "MYSQL_PASSWORD": "password",
        "MYSQL_DATABASE": "database",
    }
    default_port = 3306
    schemes = ("mysql", "mariadb")

    def refusal_to_read(self, statement: Statement) -> str | None:
        if RUNS_WHAT_IT_EXPLAINS.match(statement.words):
            return "with `read_only`, EXPLAIN ANALYZE can't be used: it runs what it explains."
        if re.search(r"\bINTO (?:OUTFILE|DUMPFILE)\b", statement.words):
            return "with `read_only`, a statement can't write a file (INTO OUTFILE, INTO DUMPFILE)."
        return None

    def connect(self, place: Place, job: Job) -> Session:
        mysql = self.driver()
        address = self.needed_address(place)
        for option in address.options:
            if option not in _OPTIONS:
                raise ValueError(f"the address has an option {option!r}. It can have: {', '.join(_OPTIONS)}")
        options: dict[str, Any] = {
            name: value.lower() == "true" if name.startswith("ssl_verify") else value
            for name, value in address.options.items()
        }
        if address.host.startswith("/"):
            options["unix_socket"] = address.host
        milliseconds = milliseconds_for(place, job)
        connect = partial(
            mysql.connect,
            host=address.host,
            port=address.port,
            user=address.user,
            password=address.password or "",
            database=address.database,
            use_pure=True,
            # The server could otherwise ask for a file of this computer.
            allow_local_infile=False,
            # Without its own default, which older MariaDBs don't know.
            charset="utf8mb4",
            collation="utf8mb4_general_ci",
            # One text is one statement, whatever is in it.
            client_flags=[-mysql.constants.ClientFlag.MULTI_STATEMENTS],
            connection_timeout=int(place.settings.get("connect_timeout_s") or 10),
            # Where not even the end of a statement comes back.
            read_timeout=math.ceil(milliseconds / 1000) + 5,
            **options,
        )
        connection = connect()
        try:
            is_here = address.is_this_computer or "unix_socket" in options
            if not is_here and not connection.is_secure:
                refuse_unencrypted(self, place, "Set up TLS on the server.")
            return _Session(connection, job, milliseconds, connect)
        except BaseException:
            connection.close()
            raise

    def failure(self, exc: BaseException) -> Failure:
        said = failure_of(exc)
        if getattr(exc, "errno", None) in _TOOK_TOO_LONG:
            return said._replace(message=TOOK_TOO_LONG)
        return said


KIND = MysqlKind()
