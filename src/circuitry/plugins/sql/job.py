"""What a step asks of a database, read and looked at before anything is sent,
and how it is done: the same for every kind, and for the tool ``postgres``."""

from __future__ import annotations

import re
import threading
import time
from abc import ABC, abstractmethod
from collections.abc import Callable, Iterable, Iterator, Mapping, Sequence
from contextlib import contextmanager, suppress
from dataclasses import dataclass
from typing import Any, NamedTuple

from ... import http_conventions
from ...core.cancellation import get_token
from ...core.output_limit import OutputLimit, OutputLimitExceeded, step_output_limit
from ..base import ToolResult, _as_bool
from .statement import Dialect, Statement, code_alone, read
from .values import named, size_of

MODES = ("query", "execute", "transaction")

#: With ``read_only``, a statement begins with one of these, whatever the kind.
ASKING_WORDS = ("SELECT", "WITH", "VALUES", "TABLE", "SHOW", "DESCRIBE", "DESC", "EXPLAIN")

#: The tool begins and ends the transaction itself: a statement that does, too,
#: would end it in the middle, and ``read_only`` with it.
_TRANSACTION = re.compile(
    r"""BEGIN(?:;|$|\ (?:TRAN|TRANSACTION|WORK|DEFERRED|IMMEDIATE|EXCLUSIVE|CONCURRENT
                        |DISTRIBUTED|ISOLATION|READ|NOT|PRIORITY)\b)
      | (?:COMMIT|END|ROLLBACK|ABORT|SAVEPOINT|RELEASE|XA)\b
      | (?:START|PREPARE)\ TRANSACTION\b
      | SAVE\ TRAN
      | (?:UN)?LOCK\ TABLES\b
      | SET\ (?:@@)?(?:(?:SESSION|LOCAL|GLOBAL)[ .]\ ?(?:@@)?)?TRANSACTION
      | SET\ SESSION\ CHARACTERISTICS\b
      | SET\ [^;]*\b(?:AUTOCOMMIT|IMPLICIT_TRANSACTIONS|(?:DEFAULT_)?TRANSACTION_(?:READ_ONLY|ISOLATION))\b
    """,
    re.VERBOSE,
)


#: How an error says that the step's own limit ended a statement.
TOOK_TOO_LONG = "it took longer than the step may (`timeout_ms`)"


class Step(NamedTuple):
    """One statement of a step, with its values by name."""

    sql: str
    statement: Statement
    values: Mapping[str, Any]


@dataclass(frozen=True)
class Job:
    mode: str
    steps: tuple[Step, ...]
    read_only: bool
    timeout_seconds: int = 300


class Ran(NamedTuple):
    """What one statement gave."""

    rows: list[dict[str, Any]]
    rowcount: int
    #: ``None`` for a statement that gives no rows at all.
    columns: list[str] | None


class Session(ABC):
    """An open connection to a database."""

    #: What the rows of the whole step may have, as JSON text, and what they have so far.
    limit: OutputLimit | None = None
    _brought_back = 0
    #: False for ``mode: execute``, which only says how many there are.
    wants_rows = True

    def rows_of(self, columns: list[str], rows: Iterable[Any]) -> list[dict[str, Any]]:
        """*rows*, each of them by the names of its *columns*. Ends with the one that goes
        over the limit, so hand them over as they come. Without :attr:`wants_rows`, as
        many that have nothing in them."""
        if not self.wants_rows:
            nothing: dict[str, Any] = {}
            return [nothing for _ in rows]
        return [self.counted(row) for row in named(columns, rows)]

    def counted(self, row: dict[str, Any]) -> dict[str, Any]:
        if self.limit is not None:
            self._brought_back += size_of(row)
            if self._brought_back > self.limit.max_bytes:
                raise OutputLimitExceeded("the rows have", self.limit)
        return row

    @abstractmethod
    def run(self, step: Step) -> Ran: ...

    @abstractmethod
    def close(self) -> None: ...

    def begin(self) -> None:  # noqa: B027 - not every database has transactions
        pass

    def commit(self) -> None:  # noqa: B027
        pass

    def rollback(self) -> None:  # noqa: B027
        pass

    @contextmanager
    def transaction(self) -> Iterator[None]:
        self.begin()
        try:
            yield
        except BaseException:
            with suppress(Exception):
                self.rollback()
            raise
        self.commit()


@contextmanager
def interrupted_in_time(interrupt: Callable[[], Any], deadline: float) -> Iterator[None]:
    """Around a statement whose driver only comes back when it is done: calls
    *interrupt* when the time is over (``time.monotonic()``), or the run is ended."""
    token = get_token()
    goes_on = token.in_cleanup()
    is_done = threading.Event()

    def watch() -> None:
        while not is_done.wait(0.05):
            if time.monotonic() > deadline or (not goes_on and token.is_set()):
                interrupt()

    watcher = threading.Thread(target=watch, daemon=True)
    watcher.start()
    try:
        yield
    finally:
        is_done.set()
        watcher.join()


#: How many rows :func:`in_parts` asks a driver for at once.
ROWS_AT_ONCE = 100


def in_parts(
    fetchmany: Callable[[int], Sequence[Any]], deadline: float, at_once: int = ROWS_AT_ONCE
) -> Iterator[Any]:
    """The rows of a statement, for use inside of :func:`interrupted_in_time`: a driver may
    not notice in the middle of its rows that it was interrupted."""
    while part := fetchmany(at_once):
        yield from part
        go_on(deadline)


def go_on(deadline: float) -> None:
    """Raises when the run is ended, or the time is over."""
    get_token().check()
    if time.monotonic() > deadline:
        raise TimeoutError(TOOK_TOO_LONG)


class Failure(NamedTuple):
    """What a driver's error says."""

    message: str
    sqlstate: str | None = None


def failure_of(exc: BaseException) -> Failure:
    sqlstate = getattr(exc, "sqlstate", None)
    said = http_conventions.scrub_embedded_urls(str(exc))
    return Failure(said, sqlstate if isinstance(sqlstate, str) else None)


def mode_of(tool: str, params: Mapping[str, Any]) -> str:
    mode = str(params.get("mode") or "query").lower()
    if mode not in MODES:
        raise ValueError(f"{tool}: unknown mode {mode!r}. Expected one of: {', '.join(MODES)}.")
    return mode


def _statements(
    tool: str, mode: str, params: Mapping[str, Any]
) -> list[tuple[str, dict[str, Any] | None]]:
    """Each statement of the step as it is written, with its values."""
    if mode != "transaction":
        sql, bound = params.get("sql"), params.get("params")
        if not isinstance(sql, str) or not sql.strip():
            raise ValueError(f"{tool} {mode} requires params['sql'] as a non-empty string.")
        if bound is not None and not isinstance(bound, dict):
            raise ValueError(f"{tool} {mode}: params['params'] must be a dict of bound values.")
        return [(sql, bound)]
    statements = params.get("statements")
    if not isinstance(statements, list) or not statements:
        raise ValueError(f"{tool} transaction requires params['statements'] as a non-empty list.")
    found = []
    for index, statement in enumerate(statements):
        where = f"{tool} transaction: statements[{index}]"
        if not isinstance(statement, dict):
            raise ValueError(f"{where} must be an object with 'sql'.")
        sql, bound = statement.get("sql"), statement.get("params")
        if not isinstance(sql, str) or not sql.strip():
            raise ValueError(f"{where} requires 'sql' as a non-empty string.")
        if bound is not None and not isinstance(bound, dict):
            raise ValueError(f"{where}['params'] must be a dict.")
        found.append((sql, bound))
    return found


def refusal_of(
    statement: Statement,
    mode: str,
    *,
    read_only: bool,
    asking_words: Sequence[str] = ASKING_WORDS,
    has_transactions: bool = True,
) -> str | None:
    """Why *statement* can't be sent, whatever the database would say to it."""
    if statement.is_several:
        instead = "Write each one as an entry of `statements`, with `mode: transaction`."
        if mode == "transaction":
            instead = "Write an entry for each."
        elif not has_transactions:
            instead = "Write a step for each."
        return f"there are several statements in one `sql`. {instead}"
    words = statement.words
    if not words:
        return "there is no statement in it."
    if ends := _TRANSACTION.match(words):
        return (
            f"`{ends[0].rstrip(';')}` can't be a statement here: the tool begins and ends the "
            "transaction itself. All statements of `mode: transaction` count, or none does."
        )
    first = re.match(r"\w*", words)
    if read_only and first is not None and first[0] not in asking_words:
        return (
            f"with `read_only`, a statement has to begin with a word that asks, and this one "
            f"begins with `{first[0] or words[:10]}`. It can be one of {', '.join(asking_words)}."
        )
    return None


def job_of(
    tool: str,
    params: Mapping[str, Any],
    dialect: Dialect,
    *,
    refusal: Callable[..., str | None] = refusal_of,
    reads_names: bool = True,
    timeout_seconds: int = 300,
) -> Job:
    """What the step asks for. Raises ``ValueError`` for what is never sent.
    Without *reads_names*, the driver looks for the names itself."""
    mode = mode_of(tool, params)
    read_only = _as_bool(params.get("read_only"), default=False)
    steps = []
    for index, (sql, bound) in enumerate(_statements(tool, mode, params)):
        where = f"{tool} {mode}: "
        if mode == "transaction":
            where += f"statements[{index}]: "
        try:
            statement = read(sql, dialect, bound) if reads_names else code_alone(sql, dialect)
        except ValueError as exc:
            raise ValueError(where + str(exc)) from None
        why_not = refusal(statement, mode, read_only=read_only)
        if why_not is not None:
            raise ValueError(where + why_not)
        values = {name: (bound or {})[name] for name in statement.names} if reads_names else bound
        steps.append(Step(sql, statement, values or {}))
    return Job(mode, tuple(steps), read_only, timeout_seconds)


def run_job(
    tool: str,
    job: Job,
    connect: Callable[[], Session],
    *,
    failure: Callable[[BaseException], Failure] = failure_of,
    has_limit: bool = True,
) -> ToolResult:
    """Does *job* in one transaction. What the database refuses is a result that
    isn't ``ok``. With *has_limit*, rows over the limit for one step are an error, and
    nothing of the transaction counts."""

    def failed(what: str, exc: Exception, *, retryable: bool) -> ToolResult:
        # A signal that ends the run also ends the statement, as an error.
        get_token().check()
        said = failure(exc)
        return ToolResult(
            value=None,
            raw={
                "mode": job.mode,
                "sqlstate": said.sqlstate,
                "retryable": retryable,
            },
            stderr=what.format(said.message),
            ok=False,
        )

    try:
        session = connect()
    except Exception as exc:
        return failed(cannot_connect(tool) + " ({}).", exc, retryable=True)
    session.wants_rows = job.mode != "execute"
    if has_limit and session.wants_rows:
        session.limit = step_output_limit()
    try:
        with session.transaction():
            ran = [session.run(step) for step in job.steps]
    except OutputLimitExceeded:
        raise
    except Exception as exc:
        return failed(f"{tool} {job.mode} failed: {{}}", exc, retryable=False)
    finally:
        with suppress(Exception):
            session.close()

    rowcount: Any = [one.rowcount for one in ran]
    columns: Any = [one.columns for one in ran]
    value: Any = [one.rows for one in ran]
    if job.mode != "transaction":
        [rowcount], [columns], [value] = rowcount, columns, value
        if job.mode == "execute":
            value = rowcount
    return ToolResult(value=value, raw={"mode": job.mode, "rowcount": rowcount, "columns": columns})


def cannot_connect(tool: str) -> str:
    """How an error of *tool* starts when it isn't about the SQL."""
    return f"{tool}: cannot connect"
