"""SQLite: a file, with the driver that comes with Python."""

from __future__ import annotations

import datetime
import decimal
import re
import sqlite3
import time
import uuid
from collections.abc import Callable
from typing import Any

from ...core.cancellation import get_token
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
from .kind import Kind, Place, file_to_open
from .statement import Dialect, Statement
from .values import rows_of, without_mappings

#: What ``PRAGMA`` can ask for. The first ones take the name of a table; the
#: others would set something if they had a value.
_PRAGMAS = re.compile(
    r"""PRAGMA\ (?:\w+\.)?(?:
        (?:TABLE_INFO|TABLE_XINFO|TABLE_LIST|INDEX_LIST|INDEX_INFO|INDEX_XINFO|FOREIGN_KEY_LIST
          |FOREIGN_KEY_CHECK|INTEGRITY_CHECK|QUICK_CHECK)\b
      | (?:DATABASE_LIST|COLLATION_LIST|FUNCTION_LIST|MODULE_LIST|PRAGMA_LIST|COMPILE_OPTIONS
          |USER_VERSION|APPLICATION_ID|SCHEMA_VERSION|PAGE_COUNT|PAGE_SIZE|FREELIST_COUNT|ENCODING
          |JOURNAL_MODE|FOREIGN_KEYS)(?:\ ?;)?\ ?$
    )""",
    re.VERBOSE,
)

#: How long SQLite itself waits for a lock, before Python looks around.
_ONE_WAIT_S = 0.25


def _bindable(value: Any) -> Any:
    """*value* as SQLite can keep it: times as its own functions write them."""
    if isinstance(value, datetime.datetime):
        return value.isoformat(" ")
    if isinstance(value, datetime.date | datetime.time):
        return value.isoformat()
    if isinstance(value, decimal.Decimal | uuid.UUID):
        return str(value)
    return without_mappings(value)


class _Session(Session):
    def __init__(self, connection: sqlite3.Connection, job: Job) -> None:
        self._connection = connection
        self._writes = job.mode != "query" and not job.read_only
        self._deadline = time.monotonic() + job.timeout_seconds
        # Called in the middle of a long statement: for the time, and so that
        # Python sees a signal.
        connection.set_progress_handler(self._is_over, 20_000)

    def _is_over(self) -> bool:
        token = get_token()
        return time.monotonic() > self._deadline or (token.is_set() and not token.in_cleanup())

    def take_the_lock(self) -> None:
        """Begins the transaction. After that, only the end of a write has to wait."""
        # A step that writes takes the lock for writing at once: two that first
        # read could each wait for the other.
        self._when_it_is_free(self._begin)

    def _begin(self) -> None:
        try:
            self._connection.execute("BEGIN IMMEDIATE" if self._writes else "BEGIN")
            self._connection.execute("SELECT count(*) FROM sqlite_master").fetchone()
        except sqlite3.OperationalError:
            self.rollback()
            raise

    def _when_it_is_free(self, do: Callable[[], Any]) -> None:
        """Tries it until the time of the step is over, while something else has the file."""
        while True:
            try:
                do()
                return
            except sqlite3.OperationalError as exc:
                if "locked" not in str(exc) or time.monotonic() > self._deadline:
                    raise
            get_token().sleep_or_raise(0.01)

    def run(self, step: Step) -> Ran:
        names = {name: f"value_{number}" for number, name in enumerate(step.statement.names, 1)}
        cursor = self._connection.execute(
            step.statement.text(lambda name: f":{names[name]}"),
            {names[name]: _bindable(value) for name, value in step.values.items()},
        )
        if cursor.description is None:
            return Ran([], cursor.rowcount, None)
        columns = [str(column[0]) for column in cursor.description]
        rows = rows_of(columns, cursor.fetchall())
        return Ran(rows, cursor.rowcount if cursor.rowcount >= 0 else len(rows), columns)

    def commit(self) -> None:
        # Not before every step that reads the file is done. (The transaction stays open.)
        self._when_it_is_free(lambda: self._connection.execute("COMMIT"))

    def rollback(self) -> None:
        if self._connection.in_transaction:
            self._connection.execute("ROLLBACK")

    def close(self) -> None:
        self._connection.close()


class SqliteKind(Kind):
    name = "sqlite"
    title = "SQLite, a database in one file"
    dialect = Dialect(name_quotes='"`[')
    is_file = True
    needs_path = True
    asking_words = (*ASKING_WORDS, "PRAGMA")
    needs = frozenset({"fs-read", "fs-write"})
    needs_to_read = frozenset({"fs-read"})

    def refusal_to_read(self, statement: Statement) -> str | None:
        words = statement.words
        if words.startswith("PRAGMA") and not _PRAGMAS.match(words):
            return (
                f"with `read_only`, a PRAGMA can only ask, like `PRAGMA table_info(orders)` or "
                f"`PRAGMA user_version`. `{words[:40]}` isn't one of those."
            )
        return None

    def connect(self, place: Place, job: Job) -> Session:
        path = place.path
        assert path is not None
        makes_it = file_to_open(path, job)
        access = "ro" if job.read_only else "rwc" if makes_it else "rw"
        connection = sqlite3.connect(
            f"{path.absolute().as_uri()}?mode={access}",
            uri=True,
            timeout=_ONE_WAIT_S,
            isolation_level=None,
        )
        try:
            if job.read_only:
                connection.execute("PRAGMA query_only = ON")
            session = _Session(connection, job)
            session.take_the_lock()
        except BaseException:
            connection.close()
            raise
        return session

    def failure(self, exc: BaseException) -> Failure:
        if isinstance(exc, sqlite3.OperationalError) and str(exc) == "interrupted":
            return Failure(TOOK_TOO_LONG)
        if isinstance(exc, sqlite3.OperationalError) and "locked" in str(exc):
            return Failure(f"something else has the file, and didn't let it go: {exc}")
        if isinstance(exc, OverflowError):
            return Failure("a whole number among the values is too large for SQLite (64 bits at most)")
        return failure_of(exc)


KIND = SqliteKind()
