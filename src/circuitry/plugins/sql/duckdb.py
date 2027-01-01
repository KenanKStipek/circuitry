"""DuckDB: a file, or nothing but the memory, and its SQL can also ask files of
other kinds (``SELECT * FROM 'orders.csv'``)."""

from __future__ import annotations

import os.path
import re
import threading
import time
from collections import defaultdict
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
    in_parts,
    interrupted_in_time,
)
from .kind import Kind, Place, file_to_open
from .statement import RUNS_WHAT_IT_EXPLAINS, Dialect, Statement
from .values import without_mappings

#: DuckDB opens a file once in a process: a step that only reads it and one that
#: writes, at the same time, would fail. So the steps on one file take turns.
_TURNS: defaultdict[str, threading.Lock] = defaultdict(threading.Lock)


#: What every connection is set to.
_SETTINGS = {
    # Or a time with a zone comes in that of this computer.
    "TimeZone": "'UTC'",
    # An extension is a program, and DuckDB gets one from the web by itself. Its own ones
    # are fine; what anybody can offer isn't, as some of them run commands.
    "allow_community_extensions": "false",
    "allow_extension_repositories": "'forbidden'",
    # A name that is no table would be looked for among the variables of this module.
    "python_enable_replacements": "false",
    # In a program without a file, such as a notebook, it would draw a bar on stdout.
    "enable_progress_bar": "false",
}


#: What writes in a statement that is a question to DuckDB itself: a COPY in a ``WITH``,
#: a function that begins to write a log or a profile, one that runs a text, where
#: nothing of this can be seen, and one whose name is in quotes, and could be any.
_CAN_WRITE = re.compile(
    r"\b(?:COPY|ENABLE_LOGGING|ENABLE_PROFIL(?:E|ING)|JSON_EXECUTE_SERIALIZED_SQL)\b"
    r'|\bQUERY ?\(|"" ?\('
)


class _TimeIsOver(Exception):
    pass


def _take_a_turn(path: str, deadline: float) -> threading.Lock:
    turn = _TURNS[path]
    while not turn.acquire(blocking=False):
        if time.monotonic() > deadline:
            raise _TimeIsOver("another step of this run has the file, and the time of this one is over")
        get_token().sleep_or_raise(0.01)
    return turn


class _Session(Session):
    def __init__(
        self, duckdb: Any, connection: Any, job: Job, deadline: float, turn: threading.Lock | None
    ) -> None:
        self._duckdb = duckdb
        self._connection = connection
        self._read_only = job.read_only
        self._deadline = deadline
        self._turn = turn

    def begin(self) -> None:
        self._connection.begin()

    def commit(self) -> None:
        self._connection.commit()

    def rollback(self) -> None:
        self._connection.rollback()

    def run(self, step: Step) -> Ran:
        names = {name: f"value_{number}" for number, name in enumerate(step.statement.names, 1)}
        text = step.statement.text(lambda name: f"${names[name]}")
        values = {names[name]: without_mappings(value) for name, value in step.values.items()}
        types = self._duckdb.StatementType
        found = self._duckdb.extract_statements(text)
        # DuckDB has the last word on what the text is. (A PIVOT was two to version 1.)
        is_several = len(found) > 1 and "PIVOT" not in step.statement.words
        if is_several or any(one.type == types.TRANSACTION for one in found):
            raise ValueError("there are several statements in one `sql`, or one that ends the transaction")
        if self._read_only and any(one.type not in (types.SELECT, types.EXPLAIN) for one in found):
            # A connection that only reads still writes files: `COPY ... TO`.
            raise ValueError("with `read_only`, a statement can only ask, and this one does something else")
        expected = {kind for one in found for kind in one.expected_result_type}
        results = self._duckdb.ExpectedResultType
        connection = self._connection
        with interrupted_in_time(connection.interrupt, self._deadline):
            connection.execute(text, values) if values else connection.execute(text)
            columns = [str(column[0]) for column in connection.description or ()]
            is_count = (
                results.CHANGED_ROWS in expected
                and columns == ["Count"]
                and "RETURNING" not in step.statement.words
            )
            if is_count or expected == {results.NOTHING}:
                told = connection.fetchall() if columns else []
                return Ran([], told[0][0] if is_count and told else -1, None)
            parts = in_parts(connection.fetchmany, self._deadline) if columns else ()
            rows = self.rows_of(columns, parts)
        return Ran(rows, len(rows), columns)

    def close(self) -> None:
        try:
            self._connection.close()
        finally:
            if self._turn is not None:
                self._turn.release()


class DuckdbKind(Kind):
    name = "duckdb"
    title = "DuckDB, a database in one file, or questions about files of other kinds"
    # (Backticks since version 2.)
    dialect = Dialect(
        name_quotes='"`', has_e_texts=True, has_dollar_texts=True, has_nested_comments=True
    )
    module = "duckdb"
    package = "duckdb"
    is_file = True
    asking_words = (*ASKING_WORDS, "FROM", "SUMMARIZE")
    needs = frozenset({"fs-read", "fs-write", "network"})
    needs_to_read = needs

    def refusal_to_read(self, statement: Statement) -> str | None:
        if RUNS_WHAT_IT_EXPLAINS.match(statement.words):
            return "with `read_only`, EXPLAIN ANALYZE can't be used: it runs what it explains."
        if found := _CAN_WRITE.search(statement.words):
            return (
                f"with `read_only`, `{found[0]}` can't be anywhere in a statement: it can write a "
                'file, or run a text that does. (A column of that name goes into quotes, `"copy"`, '
                "and a function without quotes.)"
            )
        return None

    def connect(self, place: Place, job: Job) -> Session:
        duckdb = self.driver()
        deadline = time.monotonic() + job.timeout_seconds
        turn = None
        if place.path is None:
            connection = duckdb.connect(":memory:")
        else:
            file_to_open(place.path, job)
            turn = _take_a_turn(os.path.realpath(place.path), deadline)
            try:
                # Asked again: the step before this one may have made it.
                file_to_open(place.path, job)
                connection = duckdb.connect(str(place.path), read_only=job.read_only)
            except BaseException:
                turn.release()
                raise
        session = _Session(duckdb, connection, job, deadline, turn)
        try:
            known = {
                name
                for (name,) in connection.execute("SELECT name FROM duckdb_settings()").fetchall()
            }
            for name, value in _SETTINGS.items():
                if name in known:  # Not every version has each of them.
                    connection.execute(f"SET {name} = {value}")
            if job.read_only:
                # Or a function could begin to write a log, or a profile.
                connection.execute("SET lock_configuration = true")
        except BaseException:
            session.close()
            raise
        return session

    def failure(self, exc: BaseException) -> Failure:
        said = failure_of(exc)
        if type(exc).__name__ == "InterruptException":
            return Failure(TOOK_TOO_LONG)
        if "Could not set lock on file" in said.message:
            return Failure("another program has the file open")
        return said


KIND = DuckdbKind()
