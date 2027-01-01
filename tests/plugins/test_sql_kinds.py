"""The tool ``sql`` on real databases: one set of tests for every kind.

``sqlite`` always runs, ``duckdb`` where it is installed. The servers are marked
``integration``, and each one runs where its address is set
(``.github/workflows/sql-tool-integration.yml``)::

    export CIRCUITRY_RUN_INTEGRATION=1
    export DATABASE_URL=postgresql://postgres:pw@127.0.0.1:5432/postgres
    export MYSQL_URL=mysql://root:pw@127.0.0.1:3306/test
    export MARIADB_URL=mysql://root:pw@127.0.0.1:3307/test
    export CLICKHOUSE_URL=http://default:pw@127.0.0.1:8123/default
    export MSSQL_URL='mssql://sa:...@127.0.0.1:1433/master?TrustServerCertificate=yes'
    pytest -m integration tests/plugins/test_sql_kinds.py

A further kind gets all of them with an entry in :data:`PLACES`.
"""

from __future__ import annotations

import json
import os
import threading
import time
import uuid
from collections.abc import Iterator
from dataclasses import dataclass, field
from http.client import HTTPConnection
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from importlib.metadata import version
from pathlib import Path
from typing import Any
from urllib.parse import urlsplit

import pytest

from circuitry.core.cancellation import RunCancelledBySignal, get_token
from circuitry.core.output_limit import (
    BYTES_PER_MB,
    OutputLimit,
    OutputLimitExceeded,
    output_limited_to,
)
from circuitry.plugins.base import ToolResult
from circuitry.plugins.factory import build_plugin
from circuitry.plugins.sql import KINDS, make_plugin
from circuitry.plugins.sql.job import Job, Step, run_job
from circuitry.plugins.sql.statement import code_alone

#: A text that would do harm, or get lost, wherever it was put into the statement.
EVIL = "x'; DROP TABLE o; -- \" ` $$ \\ \\' ü 🐘 \n \t %s %(name)s {a:String} ? :a @a"


@dataclass(frozen=True)
class Here:
    """What is different from one database to the other, in the tests."""

    kind: str
    #: The environment variable with its address, for a server.
    variable: str = ""
    settings: dict[str, Any] = field(default_factory=dict)
    #: A statement that says what the server itself has of it, with a value in it.
    sees_itself: str = ""
    #: One that takes longer than a second.
    slow: str = ""
    #: One that gives its first rows at once, and never comes to the last one. The rows
    #: are wide, so that they are sent, and few, so that they never fill the memory, not
    #: even where nothing ends the statement.
    endless: str = ""
    #: What an INSERT has in the middle and at its end to give back what it wrote.
    gives_back: tuple[str, str] | None = None
    #: What can be in a row beside texts and numbers, and how it has to come.
    row: str = ""
    comes_as: dict[str, Any] = field(default_factory=dict)
    #: How an entry of JSON text is asked for.
    json_entry: str = ""
    #: The type for any text.
    text: str = "VARCHAR(200)"


RETURNING = ("", " RETURNING id, name")
POSTGRES_ROW = (
    "SELECT CAST('10.10' AS DECIMAL(9,2)) AS n, DATE '2026-01-02' AS d, "
    "TIMESTAMP '2026-01-02 03:04:05' AS t, TIMESTAMPTZ '2026-01-02 03:04:05+01' AS z, "
    "TIME '03:04:05' AS c, CAST('00000000-0000-0000-0000-000000000005' AS UUID) AS u, "
)
ROW = {
    "n": "10.10", "d": "2026-01-02", "t": "2026-01-02T03:04:05", "z": "2026-01-02T02:04:05+00:00",
    "c": "03:04:05", "u": "00000000-0000-0000-0000-000000000005", "b": "6162",
}  # fmt: skip
MYSQL = Here(
    "mysql",
    "MYSQL_URL",
    slow="SELECT COUNT(*) FROM information_schema.columns a, information_schema.columns b, information_schema.columns c",
    endless="SELECT REPEAT('x', 2000) AS t, SLEEP(0.01) AS s FROM information_schema.columns a, information_schema.columns b",
    row=(
        "SELECT CAST('10.10' AS DECIMAL(9,2)) AS n, DATE '2026-01-02' AS d, "
        "TIMESTAMP '2026-01-02 03:04:05' AS t, TIME '03:04:05' AS c, x'6162' AS b"
    ),
    comes_as={key: ROW[key] for key in "ndtcb"},
    json_entry="JSON_EXTRACT(%(j)s, '$.k[1]')",
)

PLACES: dict[str, Here] = {
    "postgres": Here(
        "postgres",
        "DATABASE_URL",
        {"sslmode": "prefer", "allow_insecure": True},
        sees_itself="SELECT query AS seen, %(v)s::text AS v FROM pg_stat_activity WHERE pid = pg_backend_pid()",
        slow="SELECT pg_sleep(5)",
        gives_back=RETURNING,
        endless="SELECT repeat('x', 2000) AS t, pg_sleep(0.01)::text AS s FROM generate_series(1, 1000000)",
        row=POSTGRES_ROW + "CAST('ab' AS BYTEA) AS b, '{\"k\": [1.50]}'::jsonb AS j",
        comes_as=ROW | {"j": {"k": [1.5]}},
        json_entry="%(j)s->'k'->1",
    ),
    "sqlite": Here(
        "sqlite",
        gives_back=RETURNING,
        slow="WITH RECURSIVE a(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM a) SELECT count(*) FROM a",
        endless=(
            "WITH RECURSIVE a(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM a) "
            "SELECT hex(zeroblob(1000)) AS t FROM a WHERE n % 50000 = 1"
        ),
        row="SELECT 1.5 AS n, '2026-01-02' AS d, x'6162' AS b",
        comes_as={"n": 1.5, "d": "2026-01-02", "b": "6162"},
        json_entry="json_extract(%(j)s, '$.k[1]')",
    ),
    "duckdb": Here(
        "duckdb",
        gives_back=RETURNING,
        slow="SELECT count(*) FROM range(1000000000000) a, range(1000) b",
        # It gives the first ones when it has about 2000 of them.
        endless="SELECT repeat('x', 2000) AS t FROM range(1000000000000000) a WHERE a.range % 100000 = 0",
        row=POSTGRES_ROW + "CAST('ab' AS BLOB) AS b, {'k': [1.50]} AS j",
        comes_as=ROW | {"j": {"k": ["1.50"]}},
        json_entry="(%(j)s::JSON)->'$.k[1]'",
    ),
    "mysql": MYSQL,
    "mariadb": Here(**{**MYSQL.__dict__, "variable": "MARIADB_URL", "gives_back": RETURNING}),
    "mssql": Here(
        "mssql",
        "MSSQL_URL",
        sees_itself=(
            "SELECT t.text AS seen, %(v)s AS v FROM sys.dm_exec_requests r "
            "CROSS APPLY sys.dm_exec_sql_text(r.sql_handle) t WHERE r.session_id = @@SPID"
        ),
        slow="SELECT COUNT_BIG(*) FROM sys.all_columns a, sys.all_columns b, sys.all_columns c",
        endless=(
            "WITH a (n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM a) "
            "SELECT REPLICATE(N'x', 2000) AS t FROM a WHERE n % 1000 = 1 OPTION (MAXRECURSION 0)"
        ),
        row=(
            "SELECT CAST('10.10' AS DECIMAL(9,2)) AS n, CAST('2026-01-02' AS DATE) AS d, "
            "CAST('2026-01-02 03:04:05' AS DATETIME2) AS t, CAST('03:04:05' AS TIME) AS c, "
            "CAST('2026-01-02 02:04:05 +00:00' AS DATETIMEOFFSET) AS z, 0x6162 AS b, "
            "CAST('00000000-0000-0000-0000-000000000005' AS UNIQUEIDENTIFIER) AS u"
        ),
        comes_as=ROW,
        json_entry="JSON_VALUE(%(j)s, '$.k[1]')",
        text="NVARCHAR(200)",
        gives_back=(" OUTPUT inserted.id, inserted.name", ""),
    ),
    "clickhouse": Here(
        "clickhouse",
        "CLICKHOUSE_URL",
        slow="SELECT count() FROM numbers(1000000000000)",
        endless="SELECT repeat('x', 2000) AS t, sleepEachRow(0.01) AS s FROM numbers(1000000) SETTINGS max_block_size = 1",
        row=(
            "SELECT CAST('10.10' AS Decimal(9,2)) AS n, toDate('2026-01-02') AS d, "
            "toDateTime('2026-01-02 03:04:05', 'UTC') AS t, "
            "toUUID('00000000-0000-0000-0000-000000000005') AS u, map('k', [1]) AS j"
        ),
        comes_as={key: ROW[key] for key in "ndtu"} | {"j": {"k": [1]}},
        json_entry="JSONExtractInt(%(j)s, 'k', 2)",
    ),
}


def test_every_kind_has_a_place_to_be_tried_in() -> None:
    assert {here.kind for here in PLACES.values()} == set(KINDS)


@dataclass(frozen=True)
class Database:
    here: Here
    params: dict[str, Any]
    runtime: dict[str, Any]

    def run(self, sql: str = "", *, timeout: int = 30, **params: Any) -> ToolResult:
        plugin = build_plugin(plugin_name="sql", runtime=self.runtime)
        given = {"sql": sql} if sql else {}
        return plugin.execute(params={**self.params, **given, **params}, timeout_seconds=timeout)

    def ask(self, sql: str, **values: Any) -> Any:
        """The first value of the first row."""
        result = self.run(sql, params=values) if values else self.run(sql)
        assert result.ok, result.stderr
        return next(iter(result.value[0].values()))

    def send(self, *statements: str, mode: str = "query", read_only: bool = True) -> ToolResult:
        """Sends what this tool would never send, to see what the database says."""
        kind = KINDS[self.here.kind]
        steps = [Step(sql, code_alone(sql, kind.dialect), {}) for sql in statements]
        plugin = make_plugin(self.runtime["plugins"])
        place = plugin._place(kind, self.params)
        job = Job(mode, tuple(steps), read_only, 30)
        return run_job("sql", job, lambda: kind.connect(place, job), failure=kind.failure)


def _param(name: str) -> Any:
    return pytest.param(name, marks=pytest.mark.integration) if PLACES[name].variable else name


@pytest.fixture(params=[_param(name) for name in PLACES])
def database(
    request: pytest.FixtureRequest, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> Database:
    here = PLACES[request.param]
    kind = KINDS[here.kind]
    if here.variable and os.getenv("CIRCUITRY_RUN_INTEGRATION") != "1":
        pytest.skip("set CIRCUITRY_RUN_INTEGRATION=1, and the address of the server")
    if here.variable and not os.getenv(here.variable):
        pytest.skip(f"{here.variable} isn't set")
    if not kind.is_installed():
        pytest.skip(f'pip install "{kind.package}"')
    monkeypatch.chdir(tmp_path)
    runtime = {"plugins": {"sql": {here.kind: here.settings}}}
    params: dict[str, Any] = {"kind": here.kind}
    if here.variable:
        params["url"] = {"env": here.variable}
    else:
        params["path"] = "shop.db"
        made = build_plugin(plugin_name="sql", runtime=runtime).execute(
            params={**params, "mode": "execute", "sql": "CREATE TABLE made (id INT)"}
        )
        assert made.ok, made.stderr
    return Database(here, params, runtime)


@pytest.fixture
def table(database: Database) -> Iterator[str]:
    name = f"circuitry_{uuid.uuid4().hex[:12]}"
    made = database.run(
        f"CREATE TABLE {name} (id INT PRIMARY KEY, name {database.here.text})", mode="execute"
    )
    assert made.ok, made.stderr
    yield name
    database.run(f"DROP TABLE IF EXISTS {name}", mode="execute")


def test_a_value_comes_back_as_it_was(database: Database) -> None:
    result = database.run(
        "SELECT %(a)s AS a, %(b)s AS b, %(a)s AS again, %(c)s AS c", params={"a": EVIL, "b": 7, "c": 1.5}
    )
    assert result.ok, result.stderr
    assert result.value == [{"a": EVIL, "b": 7, "again": EVIL, "c": 1.5}]
    assert result.raw == {"mode": "query", "rowcount": 1, "columns": ["a", "b", "again", "c"]}


def test_nothing_and_yes_and_no_are_values(database: Database) -> None:
    result = database.run("SELECT %(a)s AS a, %(b)s AS b", params={"a": None, "b": True})
    assert result.ok, result.stderr
    assert result.value == [{"a": None, "b": True}]


def test_the_server_sees_the_value_beside_the_text(
    database: Database, monkeypatch: pytest.MonkeyPatch
) -> None:
    here = database.here
    if not here.variable:
        pytest.skip("there is no server: the library binds it")
    mark = f"value{uuid.uuid4().hex}"
    if here.kind == "mysql":
        seen = _log_of_mysql(database, mark)
    elif here.kind == "clickhouse":
        seen = _sent_to_clickhouse(database, mark, monkeypatch)
    else:
        result = database.run(here.sees_itself, params={"v": mark})
        assert result.ok, result.stderr
        assert result.value[0]["v"] == mark
        seen = result.value[0]["seen"]
    assert seen
    assert mark not in seen


def _log_of_mysql(database: Database, mark: str) -> str:
    """What it was given to prepare. (Its log fills the values in only for what it
    then runs.)"""
    what = uuid.uuid4().hex
    for setting in ("log_output = 'TABLE'", "general_log = 1"):
        assert database.run(f"SET GLOBAL {setting}", mode="execute").ok
    try:
        assert database.ask(f"SELECT %(v)s AS v, '{what}' AS what", v=mark) == mark
    finally:
        database.run("SET GLOBAL general_log = 0", mode="execute")
    log = database.run(
        "SELECT command_type AS how, CONVERT(argument USING utf8mb4) AS text FROM mysql.general_log "
        "WHERE argument LIKE %(what)s AND argument NOT LIKE '%general_log%'",
        params={"what": f"%{what}%"},
    )
    assert log.ok, log.stderr
    assert {row["how"] for row in log.value} == {"Prepare", "Execute"}
    return "\n".join(row["text"] for row in log.value if row["how"] == "Prepare")


def _sent_to_clickhouse(database: Database, mark: str, monkeypatch: pytest.MonkeyPatch) -> str:
    """The texts that it gets. Its log doesn't help: it shows what the server has
    made of a text and its values, as one text."""
    server = urlsplit(os.environ[database.here.variable])
    texts: list[str] = []
    asked: list[str] = []

    class PassesOn(BaseHTTPRequestHandler):
        def do_POST(self) -> None:
            body = self.rfile.read(int(self.headers.get("Content-Length") or 0))
            asked.append(self.path)
            texts.append(body.decode())
            there = HTTPConnection(server.hostname or "", server.port, timeout=30)
            there.request("POST", self.path, body, dict(self.headers))
            reply = there.getresponse()
            content = reply.read()
            self.send_response(reply.status)
            for name, value in reply.getheaders():
                if name.lower() not in ("transfer-encoding", "connection", "content-length"):
                    self.send_header(name, value)
            self.send_header("Content-Length", str(len(content)))
            self.end_headers()
            self.wfile.write(content)

        def log_message(self, *_: Any) -> None:
            pass

    with ThreadingHTTPServer(("127.0.0.1", 0), PassesOn) as between:
        threading.Thread(target=between.serve_forever, daemon=True).start()
        login = server.netloc.rpartition("@")[0]
        address = f"http://{login}@127.0.0.1:{between.server_port}{server.path}"
        monkeypatch.setenv("BETWEEN", address)
        try:
            result = database.run("SELECT %(v)s AS v", params={"v": mark}, url={"env": "BETWEEN"})
        finally:
            between.shutdown()
    assert result.ok, result.stderr
    assert result.value == [{"v": mark}]
    assert any(f"param_value_1={mark}" in path for path in asked)
    assert any("{value_1:String}" in text for text in texts)
    return "\n".join(texts)


def test_a_mapping_and_a_list_go_in_as_json(database: Database) -> None:
    found = database.ask(f"SELECT {database.here.json_entry} AS entry", j={"k": ["ü", 7]})
    assert str(found) == "7"
    if database.here.kind != "postgres":
        assert json.loads(database.ask("SELECT %(l)s AS l", l=[1, "ü"])) == [1, "ü"]


def test_a_percent_sign_is_one(database: Database) -> None:
    assert database.ask("SELECT 'a%' AS a") == "a%"
    assert database.ask("SELECT 'a%%' AS a") == "a%%"
    assert database.ask("SELECT 'a%% %s b%' AS a, %(v)s AS v", v=1) == "a% %s b%"
    assert database.ask("SELECT 7 % 4 AS a") == 3


def test_the_row_of_a_database_is_json(database: Database) -> None:
    result = database.run(database.here.row)
    assert result.ok, result.stderr
    assert json.loads(json.dumps(result.value)) == [database.here.comes_as]


def test_what_is_written_is_there(database: Database, table: str) -> None:
    for number in (1, 2):
        result = database.run(
            f"INSERT INTO {table} (id, name) VALUES (%(id)s, %(name)s)",
            mode="execute",
            params={"id": number, "name": EVIL},
        )
        assert result.ok, result.stderr
        assert result.value == 1
        assert result.raw == {"mode": "execute", "rowcount": 1, "columns": None}
    found = database.run(
        f"SELECT id, name FROM {table} WHERE name LIKE %(q)s ORDER BY id", params={"q": "x';%"}
    )
    assert found.value == [{"id": 1, "name": EVIL}, {"id": 2, "name": EVIL}]
    assert database.run(f"SELECT id FROM {table} WHERE id = 9").value == []
    assert database.run(f"SELECT id FROM {table} WHERE id = 9").raw["columns"] == ["id"]


def test_how_many_rows_it_changed(database: Database, table: str) -> None:
    if database.here.kind == "clickhouse":
        pytest.skip("it only says how many it has written")
    assert database.run(f"INSERT INTO {table} (id) VALUES (1), (2), (3)", mode="execute").value == 3
    assert database.run(f"UPDATE {table} SET name = 'a' WHERE id > 1", mode="execute").value == 2
    assert database.run(f"DELETE FROM {table} WHERE id = 9", mode="execute").value == 0


def _has_transactions(database: Database) -> bool:
    return "transaction" not in KINDS[database.here.kind].cannot


def test_all_statements_of_a_transaction_count_or_none(database: Database, table: str) -> None:
    if not _has_transactions(database):
        with pytest.raises(ValueError, match="has no `mode: transaction`"):
            database.run(mode="transaction", statements=[{"sql": "SELECT 1"}])
        return
    add = f"INSERT INTO {table} (id, name) VALUES (%(id)s, %(name)s)"
    done = database.run(
        mode="transaction",
        statements=[
            {"sql": add, "params": {"id": 1, "name": "a"}},
            {"sql": f"SELECT name FROM {table} WHERE id = %(id)s", "params": {"id": 1}},
        ],
    )
    assert done.ok, done.stderr
    assert done.value == [[], [{"name": "a"}]]
    assert done.raw == {"mode": "transaction", "rowcount": [1, 1], "columns": [None, ["name"]]}
    failed = database.run(
        mode="transaction",
        statements=[
            {"sql": add, "params": {"id": 2, "name": "b"}},
            {"sql": add, "params": {"id": 1, "name": "there already"}},
        ],
    )
    assert not failed.ok
    assert failed.value is None
    assert (failed.stderr or "").startswith("sql transaction failed: ")
    assert failed.raw["retryable"] is False
    assert database.run(f"SELECT id FROM {table}").value == [{"id": 1}]


def _can_promise_to_read(database: Database) -> bool:
    return "read_only" not in KINDS[database.here.kind].cannot


def test_a_step_that_only_reads_can_read(database: Database, table: str) -> None:
    if not _can_promise_to_read(database):
        with pytest.raises(ValueError, match="use a login that may only read"):
            database.run("SELECT 1", read_only=True)
        return
    for sql in (f"SELECT id FROM {table}", f"(SELECT id FROM {table})", f"WITH a AS (SELECT id FROM {table}) SELECT * FROM a"):
        if sql.startswith("(") and database.here.kind == "sqlite":
            continue  # Its SQL has no parentheses there.
        result = database.run(sql, read_only=True)
        assert result.ok, result.stderr
        assert result.value == []


def test_the_database_itself_refuses_a_step_that_only_reads_to_write(
    database: Database, table: str
) -> None:
    """Whatever this tool would make of the statement."""
    if not _can_promise_to_read(database):
        pytest.skip("it has no read_only")
    for sql in (
        f"INSERT INTO {table} (id) VALUES (1)",
        f"CREATE TABLE {table}_new (id INT PRIMARY KEY)",
        f"DROP TABLE {table}",
    ):
        for mode in ("query", "execute"):
            assert not database.send(sql, mode=mode).ok, sql
    assert database.run(f"SELECT id FROM {table}").value == []
    assert not database.run(f"SELECT id FROM {table}_new").ok


def test_a_commit_in_the_middle_opens_nothing(database: Database, table: str) -> None:
    """Until 0.5.0 the tool ``postgres`` sent this text as it was: the COMMIT ended
    the transaction that only reads, and the table was made."""
    if not _can_promise_to_read(database):
        pytest.skip("it has no read_only")
    text = f"SELECT 1; COMMIT; CREATE TABLE {table}_hole (id INT PRIMARY KEY)"
    with pytest.raises(ValueError, match="several statements in one `sql`"):
        database.run(text, read_only=True)
    database.send(text)
    database.send("SELECT 1", "COMMIT", f"CREATE TABLE {table}_hole (id INT PRIMARY KEY)")
    assert not database.run(f"SELECT id FROM {table}_hole").ok


@pytest.mark.parametrize(
    "text",
    [
        "-- x\r CREATE TABLE {hole} (id INT PRIMARY KEY) /*\nSELECT 1 */",
        "-- x\r COMMIT /*\nSELECT 1 */",
        "SELECT 1 \0$$;DROP TABLE {table}",
    ],
)
def test_what_databases_read_in_another_way_isnt_sent(
    database: Database, table: str, text: str
) -> None:
    """A carriage return ends a comment in Postgres and DuckDB, which hid a whole
    statement from this tool. What a NUL ends is different everywhere."""
    hole = f"{table}_hole"
    text = text.replace("{hole}", hole).replace("{table}", table)
    for read_only in {False, _can_promise_to_read(database)}:
        with pytest.raises(ValueError, match=r"a carriage return in a comment|NUL"):
            database.run(text, read_only=read_only)
    assert database.run(f"SELECT id FROM {table}").ok
    assert not database.run(f"SELECT id FROM {hole}").ok


def test_a_commit_without_a_semicolon_leaves_the_transaction_alone(
    database: Database, table: str
) -> None:
    """SQL Server needs none, and takes ``SELECT 1 COMMIT`` for two statements."""
    if database.here.kind != "mssql":
        pytest.skip("it is one statement there, or an error")
    add = {"sql": f"INSERT INTO {table} (id) VALUES (1)"}
    with pytest.raises(ValueError, match="`COMMIT` can't be in a statement here"):
        database.run(mode="transaction", statements=[add, {"sql": "SELECT 1 COMMIT"}, {"sql": "SELEC"}])
    assert database.send(add["sql"], "SELECT 1 COMMIT", "SELEC", mode="transaction", read_only=False).ok is False
    assert database.ask(f"SELECT count(*) AS n FROM {table}") == 1, "it isn't so any more"


def test_an_error_of_the_sql_says_so(database: Database) -> None:
    for sql in ("SELEC 1", "SELECT * FROM there_is_no_such_table"):
        result = database.run(sql)
        assert not result.ok
        assert result.value is None
        assert (result.stderr or "").startswith("sql query failed: ")
        assert set(result.raw) == {"mode", "sqlstate", "retryable"}
        assert result.raw["retryable"] is False
    assert "there_is_no_such_table" in (result.stderr or "")


def test_a_statement_ends_when_the_time_of_the_step_is_over(database: Database) -> None:
    before = time.monotonic()
    result = database.run(database.here.slow, timeout=1)
    assert time.monotonic() - before < 15
    assert not result.ok
    assert "timeout" in (result.stderr or "")


def test_the_rows_of_a_statement_have_the_limit_of_the_step_too(database: Database) -> None:
    before = time.monotonic()
    result = database.run(database.here.endless, timeout=1)
    assert time.monotonic() - before < 15
    assert not result.ok
    assert "timeout" in (result.stderr or "")


def _of(what: int) -> OutputLimit:
    return OutputLimit(what / BYTES_PER_MB)


@pytest.fixture
def full_table(database: Database, table: str) -> str:
    """With more rows than a driver is asked for at once."""
    rows = ", ".join(f"({number}, 'ü{'x' * 150}')" for number in range(250))
    added = database.run(f"INSERT INTO {table} (id, name) VALUES {rows}", mode="execute")
    assert added.ok, added.stderr
    return table


def test_rows_have_the_limit_for_one_step(database: Database, full_table: str) -> None:
    ask = f"SELECT id, name FROM {full_table} ORDER BY id"
    rows = database.run(ask).value
    size = len(json.dumps(rows, ensure_ascii=False).encode())
    assert len(rows) == 250
    with output_limited_to(_of(size)):
        assert database.run(ask).value == rows
    with output_limited_to(_of(size - 1)):
        with pytest.raises(OutputLimitExceeded, match=r"^the rows have more than .* MB, the limit for one step"):
            database.run(ask)
        assert database.run(ask, mode="execute").ok, "it brings no rows back"
    if _has_transactions(database):
        with output_limited_to(_of(2 * size - 1)), pytest.raises(OutputLimitExceeded):
            database.run(mode="transaction", statements=[{"sql": ask}, {"sql": ask}])
        with output_limited_to(_of(2 * size)):
            assert database.run(mode="transaction", statements=[{"sql": ask}, {"sql": ask}]).value == [rows, rows]


def test_rows_that_never_end_stop_at_the_limit_for_one_step(database: Database) -> None:
    if database.here.kind in ("postgres", "clickhouse"):
        pytest.skip("its driver reads all rows before it gives the first one")
    if database.here.kind == "duckdb" and version("duckdb").startswith(("0.", "1.")):
        pytest.skip("so does DuckDB before version 2, which Python 3.10 still gets")
    before = time.monotonic()
    with output_limited_to(_of(10_000)), pytest.raises(OutputLimitExceeded):
        database.run(database.here.endless, timeout=40)
    assert time.monotonic() - before < 30


def test_a_write_that_gives_back_too_much_doesnt_count(database: Database, full_table: str) -> None:
    if database.here.gives_back is None:
        pytest.skip("a write gives nothing back there")
    middle, end = database.here.gives_back
    add = f"INSERT INTO {full_table} (id, name){middle} SELECT id + 1000, name FROM {full_table}{end}"
    for how in ({"sql": add}, {"mode": "transaction", "statements": [{"sql": add}]}):
        with output_limited_to(_of(10_000)), pytest.raises(OutputLimitExceeded):
            database.run(**how)
        assert database.ask(f"SELECT COUNT(*) AS n FROM {full_table}") == 250
    assert database.run(add).raw["rowcount"] == 250
    assert database.ask(f"SELECT COUNT(*) AS n FROM {full_table}") == 500


def test_an_error_after_the_first_rows_is_one(database: Database) -> None:
    """The driver of MySQL takes it for one more row in ``fetchall``, and then waits for
    the end of the rows until the time is over."""
    if database.here.kind != "mysql":
        pytest.skip("it is its driver that needs this")
    wide = "SELECT REPEAT('x', 2000) AS t, a.n, IF(a.n < 90, 1, (SELECT 1 UNION SELECT 2)) AS b"
    numbers = "WITH RECURSIVE a (n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM a WHERE n < 99)"
    before = time.monotonic()
    result = database.run(f"{numbers} {wide} FROM a", timeout=20)
    assert time.monotonic() - before < 10
    assert "more than 1 row" in (result.stderr or "")


def test_an_error_after_the_first_result_of_mysql_is_one(database: Database, table: str) -> None:
    """What isn't read of a CALL is taken for the answer to what is sent next: the COMMIT
    then seemed to fail, and was done."""
    if database.here.kind != "mysql":
        pytest.skip("the next test has SQL Server, and the others have one result")
    add = f"INSERT INTO {table} (id) VALUES (1);"
    for name, body in {"bad": f"{add} SELECT 7 AS a; {add}", "good": f"SELECT 7 AS a; SELECT 8 AS b; {add}"}.items():
        made = database.run(f"CREATE PROCEDURE {table}_{name}() BEGIN {body} END", mode="execute")
        assert made.ok, made.stderr
    try:
        for mode in ("query", "execute"):
            assert "Duplicate entry" in (database.run(f"CALL {table}_bad()", mode=mode).stderr or "")
            assert database.run(f"SELECT id FROM {table}").value == [], "a part of it counts"
        done = database.run(
            mode="transaction",
            statements=[{"sql": f"CALL {table}_good()"}, {"sql": f"SELECT id FROM {table}"}],
        )
        assert done.value == [[{"a": 7}], [{"id": 1}]], done.stderr
    finally:
        for name in ("bad", "good"):
            database.run(f"DROP PROCEDURE {table}_{name}", mode="execute")


def test_an_error_after_the_first_result_of_sql_server_is_one(database: Database, table: str) -> None:
    """Its driver only says so when it is asked for the next result."""
    if database.here.kind != "mssql":
        pytest.skip("one statement has one result there")
    add = f"INSERT INTO {table} (id) VALUES"
    one, two = f"{add} (1) {add} (1)", f"SELECT 7 AS a {add} (2) {add} (2)"
    made = database.run(f"CREATE PROCEDURE {table}_p AS {one}", mode="execute")
    assert made.ok, made.stderr
    try:
        for sql in (f"EXEC {table}_p", one, two):
            for mode in ("execute", "query"):
                result = database.run(sql, mode=mode)
                assert not result.ok, sql
                assert "PRIMARY KEY" in (result.stderr or "")
                assert database.run(f"SELECT id FROM {table}").value == [], "a part of it counts"
    finally:
        database.run(f"DROP PROCEDURE {table}_p", mode="execute")
    good = f"{add} (3), (4) SELECT 7 AS a {add} (5)"
    assert database.run(good, mode="execute").value == 2
    assert database.run(f"SELECT id FROM {table} ORDER BY id").value == [{"id": 3}, {"id": 4}, {"id": 5}]
    assert database.run(f"SELECT 7 AS a {add} (6)").value == [{"a": 7}]
    assert database.ask(f"SELECT count(*) AS n FROM {table}") == 4


def test_a_procedure_writes_first_and_then_gives_rows(database: Database, table: str) -> None:
    """On SQL Server, a statement that only says how many rows it changed has a result, too."""
    if database.here.kind not in ("mssql", "mysql"):
        pytest.skip("no procedure gives rows there")
    add, ask = f"INSERT INTO {table} (id) VALUES (1), (2)", f"SELECT id FROM {table} ORDER BY id"
    body, call = (f"AS {add} {ask}", "EXEC {}") if database.here.kind == "mssql" else (f"() BEGIN {add}; {ask}; END", "CALL {}()")
    made = database.run(f"CREATE PROCEDURE {table}_p {body}", mode="execute")
    assert made.ok, made.stderr
    try:
        sql = call.format(f"{table}_p")
        result = database.run(sql)
        assert result.value == [{"id": 1}, {"id": 2}], result.stderr
        assert (result.raw["rowcount"], result.raw["columns"]) == (2, ["id"])
        twice = database.run(mode="transaction", statements=[{"sql": f"DELETE FROM {table}"}, {"sql": sql}])
        assert twice.value == [[], [{"id": 1}, {"id": 2}]], twice.stderr
        assert database.run(f"DELETE FROM {table}", mode="execute").ok
        assert database.run(sql, mode="execute").value == 2
    finally:
        database.run(f"DROP PROCEDURE {table}_p", mode="execute")


@pytest.mark.parametrize("what", ["slow", "endless"])
def test_a_run_that_is_stopped_doesnt_wait_for_its_statement(database: Database, what: str) -> None:
    """The token of the run says so, as after a signal."""
    if database.here.kind in ("postgres", "clickhouse"):
        pytest.skip("its driver looks for a signal itself, and waits in Python")
    mark = uuid.uuid4().hex
    get_token().reset()
    stop = threading.Timer(1, get_token().request)
    stop.start()
    before = time.monotonic()
    try:
        with pytest.raises(RunCancelledBySignal):
            database.run(f"{getattr(database.here, what)} /* {mark} */", timeout=40)
        assert time.monotonic() - before < 10
    finally:
        stop.join()
        get_token().reset()
    if database.here.kind == "mysql":
        left = "SELECT COUNT(*) AS n FROM information_schema.processlist WHERE info LIKE %(q)s AND id <> CONNECTION_ID()"
        deadline = time.monotonic() + 10
        while database.ask(left, q=f"%{mark}%") and time.monotonic() < deadline:
            time.sleep(0.2)
        assert database.ask(left, q=f"%{mark}%") == 0, "it runs on there"


def test_a_write_of_mysql_has_the_limit_of_the_step_too(database: Database, table: str) -> None:
    """MySQL's own limit is for SELECT alone."""
    if database.here.kind != "mysql":
        pytest.skip("its own limit is for everything")
    before = time.monotonic()
    result = database.run(
        f"INSERT INTO {table} (id) SELECT COUNT(*) FROM information_schema.columns a, "
        "information_schema.columns b, information_schema.columns c",
        mode="execute",
        timeout=1,
    )
    assert time.monotonic() - before < 5
    assert "it took longer than the step may" in (result.stderr or "")
    assert database.run(f"SELECT id FROM {table}").value == []


def test_nobody_there_is_an_error_to_try_again(
    database: Database, monkeypatch: pytest.MonkeyPatch
) -> None:
    here = database.here
    if here.variable:
        scheme = KINDS[here.kind].schemes[-1]  # type: ignore[attr-defined]
        monkeypatch.setenv("NOBODY", f"{scheme}://ada:sekrit@127.0.0.1:1/shop")
        result = database.run("SELECT 1", url={"env": "NOBODY"})
    else:
        result = database.run("SELECT 1", path="nobody.db")
        assert not Path("nobody.db").exists()
    assert not result.ok
    assert (result.stderr or "").startswith("sql: cannot connect (")
    assert result.raw["retryable"] is True
    assert "sekrit" not in str(result)
