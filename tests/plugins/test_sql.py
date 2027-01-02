"""The tool ``sql`` without a server: what is refused before anything is sent,
where a database is, what each kind has of its own, and the old name.

How a statement is read is in ``test_sql_statement.py``, and what every kind does
with a real database in ``test_sql_kinds.py``.
"""

from __future__ import annotations

import datetime
import decimal
import json
import re
import sqlite3
import subprocess
import sys
import threading
import time
import tracemalloc
from collections.abc import Callable
from pathlib import Path
from types import SimpleNamespace
from typing import Any
from unittest.mock import MagicMock

import pytest
import yaml

from circuitry.cli.allowlist import document_capabilities
from circuitry.cli.config import CircuitryConfig
from circuitry.cli.runtime_shim import RunRequest, run, validate
from circuitry.core.compiler import compile_orchestration
from circuitry.core.prompt import RetryPolicyDef
from circuitry.core.store.store import Store
from circuitry.core.tool import ToolDefinition, ToolRuntime
from circuitry.plugins.base import ToolResult
from circuitry.plugins.capabilities import tool_capabilities
from circuitry.plugins.factory import build_plugin
from circuitry.plugins.sql import KINDS, SqlPlugin
from circuitry.plugins.sql.statement import read
from circuitry.python_libraries import command_to_add, how_to_add

SECRET = "sekrit-of-mine"


def execute(
    params: dict[str, Any], *, provider: str = "sql", plugins: dict[str, Any] | None = None, timeout: int = 20
) -> ToolResult:
    plugin = build_plugin(plugin_name=provider, runtime={"plugins": plugins or {}})
    return plugin.execute(params=params, timeout_seconds=timeout)


def a_step(kind: str) -> dict[str, Any]:
    return {"kind": kind, **({"path": "shop.db"} if KINDS[kind].needs_path else {})}


#: Each kind, and the tool with the old name.
ALL = {kind: ("sql", a_step(kind)) for kind in KINDS} | {"old name": ("postgres", {})}


@pytest.fixture
def here(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Path:
    """A folder of its own, and nothing in the environment that says where a server is."""
    monkeypatch.chdir(tmp_path)
    for kind in KINDS.values():
        for name in kind.variables:
            monkeypatch.delenv(name, raising=False)
    return tmp_path


@pytest.fixture
def nobody_is_called(here: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    def connect(*_: Any, **__: Any) -> Any:
        raise AssertionError("something was sent")

    for kind in KINDS.values():
        monkeypatch.setattr(type(kind), "connect", connect)
        monkeypatch.setattr(type(kind), "driver", connect)
    monkeypatch.setattr("circuitry.plugins.postgres.load_driver", connect)


# What a statement may be


@pytest.mark.parametrize("who", ALL)
@pytest.mark.parametrize("values", [{}, {"params": {"a": 1}}], ids=["without values", "with values"])
def test_one_sql_is_one_statement(who: str, values: dict[str, Any], nobody_is_called: None) -> None:
    provider, params = ALL[who]
    several = "SELECT 1; COMMIT; CREATE TABLE hole (a INT)"
    with pytest.raises(ValueError, match="there are several statements in one `sql`") as caught:
        execute({**params, **values, "sql": several}, provider=provider)
    said = str(caught.value)
    assert said.startswith(f"{provider} query: ")
    has_transactions = params.get("kind") != "clickhouse"
    assert ("`mode: transaction`" in said) is has_transactions
    if has_transactions:
        with pytest.raises(ValueError, match=r"statements\[1\]: there are several statements"):
            execute(
                {**params, "mode": "transaction", "statements": [{"sql": "SELECT 1"}, {"sql": several}]},
                provider=provider,
            )


TRANSACTION_WORDS = (
    "BEGIN", "BEGIN;", "begin transaction", "BEGIN IMMEDIATE", "BEGIN TRAN", "BEGIN ISOLATION LEVEL SERIALIZABLE",
    "START TRANSACTION", "COMMIT", "/* x */ commit work", "END", "END TRANSACTION", "ROLLBACK", "ROLLBACK TO a",
    "ABORT", "SAVEPOINT a", "RELEASE a", "RELEASE SAVEPOINT a", "PREPARE TRANSACTION 'a'", "COMMIT PREPARED 'a'",
    "SET TRANSACTION READ WRITE", "SET LOCAL transaction_read_only = off", "SET SESSION TRANSACTION READ WRITE",
    "SET SESSION CHARACTERISTICS AS TRANSACTION READ WRITE", "SET default_transaction_read_only = off",
    "SET autocommit = 1", "SET @@session.autocommit = 1", "SET sql_notes = 0, autocommit = 1",
    "SET @@SESSION.transaction_read_only = 0", "SAVE TRANSACTION a", "SET IMPLICIT_TRANSACTIONS ON",
    "XA START 'a'", "LOCK TABLES o WRITE", "UNLOCK TABLES", "; COMMIT", ";/**/ROLLBACK", ";; commit",
    "\ufeffCOMMIT", ";\ufeffCOMMIT",
)  # fmt: skip


@pytest.mark.parametrize("who", ALL)
@pytest.mark.parametrize("sql", TRANSACTION_WORDS)
def test_no_statement_begins_or_ends_a_transaction(who: str, sql: str, nobody_is_called: None) -> None:
    provider, params = ALL[who]
    with pytest.raises(ValueError, match="the tool begins and ends the transaction itself"):
        execute({**params, "mode": "execute", "sql": sql}, provider=provider)


@pytest.mark.parametrize("who", ALL)
def test_a_commit_behind_a_carriage_return_isnt_sent(who: str, nobody_is_called: None) -> None:
    provider, params = ALL[who]
    if params.get("kind") == "clickhouse":
        return  # It has no such mode.
    statements = [{"sql": "-- x\r COMMIT /*\nSELECT 1 */"}]
    with pytest.raises(ValueError, match="a carriage return in a comment"):
        execute({**params, "mode": "transaction", "statements": statements}, provider=provider)


@pytest.mark.parametrize(
    "sql",
    ["SELECT 1 COMMIT", "SELECT 1 commit tran", "UPDATE o SET a = 1 ROLLBACK", "SELECT 1 BEGIN/**/TRAN",
     "SELECT 1 BEGIN DISTRIBUTED TRANSACTION", "SELECT 1 SAVE TRAN a", "SELECT 1 SET IMPLICIT_TRANSACTIONS ON"],
)  # fmt: skip
def test_sql_server_needs_nothing_between_two_statements(sql: str, nobody_is_called: None) -> None:
    with pytest.raises(ValueError, match="the tool begins and ends the transaction itself"):
        execute({"kind": "mssql", "sql": sql})


def test_what_only_looks_like_a_transaction_is_fine() -> None:
    mssql = KINDS["mssql"]
    for sql in ("SELECT [commit] FROM o", "SELECT 'COMMIT' AS a -- COMMIT", "SELECT rollback_at FROM o"):
        assert mssql.refusal(read(sql, mssql.dialect, None), "query", read_only=False) is None, sql
    for sql in ("SELECT 1 AS commit", "BEGIN TRY SELECT 1 END TRY", "LOCK TABLE o", "SET search_path = a", "ENDPOINT"):
        for kind in KINDS.values():
            if kind is mssql and sql.endswith("commit"):
                continue
            assert kind.refusal(read(sql, kind.dialect, None), "execute", read_only=False) is None, sql


@pytest.mark.parametrize("who", [who for who in ALL if who != "mssql"])
@pytest.mark.parametrize(
    "sql",
    ["INSERT INTO o VALUES (1)", "UPDATE o SET a = 1", "DELETE FROM o", "CREATE TABLE a (b INT)", "DROP TABLE o",
     "COPY (SELECT 1) TO PROGRAM 'touch hole'", "COPY o TO 'hole.csv'", "DO $$ BEGIN PERFORM 1 END $$", "CALL p()",
     "SET GLOBAL max_connections = 1", "ATTACH 'a.db' AS a", "VACUUM INTO 'a.db'", "INSTALL httpfs", "-- SELECT\nDELETE FROM o",
     "/* SELECT */ DELETE FROM o", "MERGE INTO o USING a ON b", "GRANT ALL ON o TO ada", "TRUNCATE o"],
)  # fmt: skip
def test_a_step_that_only_reads_begins_with_a_word_that_asks(
    who: str, sql: str, nobody_is_called: None
) -> None:
    provider, params = ALL[who]
    with pytest.raises(ValueError, match="with `read_only`, a statement has to begin with a word that asks"):
        execute({**params, "sql": sql, "read_only": True}, provider=provider)


@pytest.mark.parametrize("name", KINDS)
def test_the_words_that_ask(name: str) -> None:
    kind = KINDS[name]
    asks = ["SELECT 1", "select 1", "(SELECT 1)", "WITH a AS (SELECT 1) SELECT * FROM a", "VALUES (1)", "TABLE o",
            "SHOW TABLES", "DESCRIBE o", "DESC o", "EXPLAIN SELECT 1"]  # fmt: skip
    asks += {"duckdb": ["FROM o", "SUMMARIZE o"], "sqlite": ["PRAGMA user_version"], "clickhouse": ["EXISTS TABLE o"]}.get(name, [])
    for sql in asks:
        assert kind.refusal(read(sql, kind.dialect, None), "query", read_only=True) is None, sql


@pytest.mark.parametrize(
    ("kind", "sql", "why"),
    [
        ("sqlite", "PRAGMA user_version = 5", "a PRAGMA can only ask"),
        ("sqlite", "PRAGMA user_version(5)", "a PRAGMA can only ask"),
        ("sqlite", "PRAGMA query_only = 0", "a PRAGMA can only ask"),
        ("sqlite", "PRAGMA writable_schema", "a PRAGMA can only ask"),
        ("duckdb", "EXPLAIN ANALYZE SELECT 1", "it runs what it explains"),
        ("duckdb", "EXPLAIN\u200bANALYZE SELECT 1", "it runs what it explains"),
        ("duckdb", "EXPLAIN (FORMAT json, ANALYZE) SELECT 1", "it runs what it explains"),
        ("mysql", "EXPLAIN ANALYZE SELECT 1", "it runs what it explains"),
        ("mysql", "SELECT 1 INTO OUTFILE '/tmp/a'", "can't write a file"),
        ("mysql", "SELECT 1 INTO/**/DUMPFILE '/tmp/a'", "can't write a file"),
        ("mysql", "SELECT 1 /*!50000 INTO OUTFILE '/tmp/a' */", "run by one version of the server"),
        ("postgres", "-- x\r COPY (SELECT 1) TO PROGRAM 'touch /tmp/pwned' /*\nSELECT 1 */", "a carriage return"),
        ("postgres", "SELECT 1 \0$$;DROP TABLE hole", "NUL"),
        ("duckdb", "SELECT 1 \0$$;DROP TABLE hole", "NUL"),
    ],
)
def test_what_writes_though_it_begins_with_a_word_that_asks(
    kind: str, sql: str, why: str, nobody_is_called: None
) -> None:
    with pytest.raises(ValueError, match=why):
        execute({**a_step(kind), "sql": sql, "read_only": True})


def test_a_pragma_can_ask_for_a_table() -> None:
    sqlite = KINDS["sqlite"]
    for sql in ("PRAGMA table_info(o)", "PRAGMA main.index_list('o')", "PRAGMA database_list;"):
        assert sqlite.refusal(read(sql, sqlite.dialect, None), "query", read_only=True) is None
    assert sqlite.refusal(read("SELECT 'INTO OUTFILE'", KINDS["mysql"].dialect, None), "query", read_only=True) is None


# Which kind, and where its database is


@pytest.mark.parametrize(
    ("params", "says"),
    [
        ({}, r"needs params\['kind'\], the kind of the database: postgres, sqlite,"),
        ({"kind": "oracle"}, "unknown kind 'oracle'. It can be one of postgres, sqlite,"),
        ({"kind": "sqlite"}, r"kind sqlite needs params\['path'\]"),
        ({"kind": "sqlite", "path": ":memory:"}, "gone when the step has ended"),
        ({"kind": "duckdb", "path": ":memory:"}, "Without it, duckdb works in memory"),
        ({"kind": "sqlite", "path": "a\0b"}, "null byte"),
        ({"kind": "sqlite", "path": "a.db", "url": {"env": "A"}}, r"takes params\['path'\], not params\['url'\]"),
        ({"kind": "mysql", "path": "a.db"}, r"takes no params\['path'\]: its address comes from the environment \(MYSQL_URL\)"),
        ({"kind": "mssql", "read_only": True}, "has no `read_only`.*use a login that may only read"),
        ({"kind": "clickhouse", "mode": "transaction", "statements": [{"sql": "SELECT 1"}]}, "has no `mode: transaction`"),
        ({"kind": "postgres", "mode": "drop"}, "unknown mode 'drop'"),
    ],
)  # fmt: skip
def test_what_cant_be_is_refused_before_anything_is_sent(
    params: dict[str, Any], says: str, nobody_is_called: None
) -> None:
    with pytest.raises(ValueError, match=says):
        execute({"sql": "SELECT 1", **params})


@pytest.mark.parametrize(
    "url",
    [f"postgresql://ada:{SECRET}@db/shop", {"env": f"postgresql://ada:{SECRET}@db/shop"}, {"env": ""}, {"env": 5},
     {"env": "A", "password": SECRET}, {"dsn": SECRET}, [SECRET], {"secret": SECRET}],
)  # fmt: skip
def test_only_the_name_of_a_variable_stands_in_a_document(url: Any, nobody_is_called: None) -> None:
    with pytest.raises(ValueError, match=r"the name of an environment variable, as `\{env: SHOP_DB\}`") as caught:
        execute({"kind": "postgres", "sql": "SELECT 1", "url": url})
    assert SECRET not in str(caught.value)
    found = check({"kind": "postgres", "sql": "SELECT 1", "url": url})["errors"]
    assert found
    assert SECRET not in str(found)


def test_the_name_of_the_variable_has_to_be_written_out() -> None:
    """A model could bring another one: any variable of the environment."""
    wanted = {"kind": "sqlite", "path": "a.db", "sql": "SELECT 1"}
    state = {"input": {"which": "OPENAI_API_KEY", "url": {"env": "OPENAI_API_KEY"}}}
    for params, params_json in (
        ({**wanted, "url": {"env": "{{input.which}}"}}, None),
        ({**wanted, "url": {"from": "input.url"}}, None),
        ({**wanted, "url": {"env": "SHOP_DB"}}, '{"url": {"env": "OPENAI_API_KEY"}}'),
        (wanted, '{"url": {"env": "OPENAI_API_KEY"}}'),
    ):
        step = ToolDefinition(name="a", provider="sql", params=params, params_json=params_json)
        store = Store(state=state)
        with pytest.raises(ValueError, match="the name of the variable has to be written out"):
            ToolRuntime(step).execute(store=store, ctx=store.state)


def test_a_limited_step_cant_name_another_variable(nobody_is_called: None) -> None:
    plugin = build_plugin(plugin_name="sql", runtime={}, limited=True)
    with pytest.raises(ValueError, match="only a document run by path"):
        plugin.execute(params={"kind": "mysql", "sql": "SELECT 1", "url": {"env": "SHOP_DB"}})


@pytest.mark.parametrize("kind", [name for name, kind in KINDS.items() if not kind.is_file])
def test_without_an_address_it_says_which_variable_is_missing(
    kind: str, here: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setattr(type(KINDS[kind]), "driver", lambda _: MagicMock())
    result = execute({"kind": kind, "sql": "SELECT 1", "url": {"env": "SHOP_DB"}})
    assert result.stderr == (
        "sql: cannot connect (the environment doesn't say where the database is: set SHOP_DB)."
    )
    checked = SqlPlugin().check({"kind": kind, "url": {"env": "SHOP_DB"}})
    assert "env:SHOP_DB" in checked.missing
    if kind != "postgres":  # libpq finds one on this computer without any.
        assert f"env:{KINDS[kind].variables[0]}" in SqlPlugin().check({"kind": kind}).missing


@pytest.mark.parametrize(
    ("kind", "variables", "settings", "host", "port", "database"),
    [
        ("mysql", {"MYSQL_URL": "mysql://ada:p%40w@db.test:3307/shop"}, {}, "db.test", 3307, "shop"),
        ("mysql", {"MYSQL_HOST": "db.test", "MYSQL_DATABASE": "shop"}, {}, "db.test", 3306, "shop"),
        ("mysql", {"MYSQL_URL": "mysql://db.test/shop"}, {"host": "own", "port": 1, "database": "b"}, "own", 1, "b"),
        ("mssql", {"MSSQL_URL": "mssql://ada:pw@db.test/shop"}, {}, "db.test", 1433, None),
        ("mssql", {"MSSQL_URL": "DRIVER={ODBC Driver 18};Server=tcp:db.test,1444;UID=a;PWD={a;b}};c}"}, {}, "db.test", 1444, None),
        ("mssql", {"MSSQL_URL": "Data Source=db.test;UID=a"}, {"port": 7}, "db.test", 7, None),
        ("clickhouse", {"CLICKHOUSE_URL": "https://db.test/shop"}, {}, "db.test", 8443, "shop"),
        ("clickhouse", {"CLICKHOUSE_URL": "http://localhost"}, {}, "localhost", 8123, None),
        ("clickhouse", {"CLICKHOUSE_HOST": "db.test"}, {}, "db.test", 8443, None),
        ("clickhouse", {"CLICKHOUSE_HOST": "localhost"}, {}, "localhost", 8123, None),
    ],
)  # fmt: skip
def test_where_a_server_is(
    kind: str, variables: dict[str, str], settings: dict[str, Any], host: str, port: int, database: str | None,
    here: Path, monkeypatch: pytest.MonkeyPatch,
) -> None:  # fmt: skip
    for name, value in variables.items():
        monkeypatch.setenv(name, value)
    plugin = SqlPlugin(settings={kind: settings})
    server: Any = KINDS[kind]
    address = server.address_of(plugin._place(server, {}))
    assert (address.host, address.port, address.database) == (host, port, database)


def test_the_settings_of_the_first_database_dont_move_the_second_one(
    here: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setenv("SHOP_DB", "mysql://ada@second.test/shop")
    mysql: Any = KINDS["mysql"]
    plugin = SqlPlugin(settings={"mysql": {"host": "first.test", "database": "first"}})
    address = mysql.address_of(plugin._place(mysql, {"url": {"env": "SHOP_DB"}}))
    assert (address.host, address.database) == ("second.test", "shop")


def test_an_address_that_cant_be_read_isnt_shown(here: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    for kind in ("mysql", "mssql", "clickhouse"):
        monkeypatch.setattr(type(KINDS[kind]), "driver", lambda _: MagicMock())
        for address in (SECRET, f"oracle://ada:{SECRET}@db/shop", f"{SECRET}://x:y:z"):
            monkeypatch.setenv("SHOP_DB", address)
            result = execute({"kind": kind, "sql": "SELECT 1", "url": {"env": "SHOP_DB"}})
            assert "SHOP_DB has to be" in (result.stderr or "")
            checked = SqlPlugin().check({"kind": kind, "url": {"env": "SHOP_DB"}})
            assert not checked.ok
            assert SECRET not in f"{result}{checked}"


# Settings


@pytest.mark.parametrize(
    ("settings", "says"),
    [
        ({"oracle": {}}, "runtime.plugins.sql has no kind 'oracle'"),
        ({"mysql": {"password": SECRET}}, "has no setting 'password'.*comes from the environment only"),
        ({"mysql": {"url": SECRET}}, "has no setting 'url'"),
        ({"sqlite": {"path": "a.db"}}, "runtime.plugins.sql.sqlite has no setting 'path'"),
    ],
)
def test_a_setting_that_isnt_there_is_named(settings: dict[str, Any], says: str, nobody_is_called: None) -> None:
    kind = next(iter(settings))
    with pytest.raises(ValueError, match=says) as caught:
        execute({**a_step(kind if kind in KINDS else "sqlite"), "sql": "SELECT 1"}, plugins={"sql": settings})
    assert SECRET not in str(caught.value)


class Postgres:
    """What stands in for psycopg: it notes how it is called."""

    def __init__(self, monkeypatch: pytest.MonkeyPatch) -> None:
        self.module = MagicMock()
        self.module.connect.return_value.info.encoding = "utf-8"
        monkeypatch.setitem(sys.modules, "psycopg", self.module)

    def called_with(self) -> dict[str, Any]:
        found: dict[str, Any] = self.module.connect.call_args.kwargs
        return found


def test_what_the_tool_postgres_has_goes_on_counting_for_its_kind(
    here: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    postgres = Postgres(monkeypatch)
    before = {"host": "db.test", "port": 5433, "dbname": "shop", "sslmode": "disable", "allow_insecure": True}
    step = {"kind": "postgres", "sql": "SELECT 1"}
    execute(step, plugins={"postgres": before})
    assert postgres.called_with() == {"host": "db.test", "port": 5433, "dbname": "shop", "sslmode": "disable"}
    own = {"postgres": {"host": "own.test", "database": "own", "sslmode": "verify-full", "connect_timeout_s": 5}}
    execute(step, plugins={"postgres": before, "sql": own})
    assert postgres.called_with() == {
        "host": "own.test", "port": 5433, "dbname": "own", "sslmode": "verify-full", "connect_timeout": 5,
    }  # fmt: skip
    monkeypatch.setenv("SHOP_DB", "postgresql://second.test/shop")
    execute({**step, "url": {"env": "SHOP_DB"}}, plugins={"postgres": before, "sql": own})
    assert postgres.module.connect.call_args.args == ("postgresql://second.test/shop",)
    assert postgres.called_with() == {"sslmode": "verify-full", "connect_timeout": 5}


def test_postgres_is_encrypted_without_a_setting(here: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    postgres = Postgres(monkeypatch)
    step = {"kind": "postgres", "sql": "SELECT 1"}
    execute(step)
    assert postgres.called_with() == {"sslmode": "require"}
    postgres.module.connect.reset_mock()
    result = execute(step, plugins={"sql": {"postgres": {"sslmode": "disable"}}})
    assert "can send the password without encryption" in (result.stderr or "")
    assert not postgres.module.connect.called


ELSEWHERE = {
    "mysql": "mysql://ada:pw@db.test/shop",
    "mssql": "Server=db.test;UID=ada;PWD=pw;Encrypt=no",
    "clickhouse": "http://ada:pw@db.test/shop",
}


def a_driver() -> MagicMock:
    """One whose server takes every statement, and has no rows for it."""
    driver = MagicMock()
    cursor = driver.connect.return_value.cursor.return_value
    cursor.description = None
    cursor.fetchall.return_value = [["8.4", ""]]  # What MySQL is asked at first.
    cursor.fetchmany.return_value = []
    cursor.nextset.return_value = False
    return driver


@pytest.mark.parametrize("kind", ELSEWHERE)
def test_a_password_goes_to_another_computer_only_encrypted(
    kind: str, here: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    driver = a_driver()
    connection = driver.connect.return_value
    connection.is_secure = False  # MySQL's driver only says it afterwards.
    monkeypatch.setattr(type(KINDS[kind]), "driver", lambda _: driver)
    monkeypatch.setenv("SHOP_DB", ELSEWHERE[kind])
    step = {"kind": kind, "sql": "SELECT 1", "url": {"env": "SHOP_DB"}}
    result = execute(step)
    assert "would go to another computer without encryption" in (result.stderr or "")
    assert f"runtime.plugins.sql.{kind}.allow_insecure" in (result.stderr or "")
    if kind == "mysql":
        assert connection.close.called
        assert not connection.cursor.called
    else:
        assert not driver.mock_calls
    allowed = execute(step, plugins={"sql": {kind: {"allow_insecure": True}}})
    assert "without encryption" not in (allowed.stderr or "")
    for computer in ("localhost", "127.0.0.1", "[::1]"):
        monkeypatch.setenv("SHOP_DB", ELSEWHERE[kind].replace("db.test", computer))
        assert "without encryption" not in (execute(step).stderr or ""), computer


def test_mssql_gets_its_address_in_microsofts_form(here: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    driver = a_driver()
    monkeypatch.setattr(type(KINDS["mssql"]), "driver", lambda _: driver)
    step = {"kind": "mssql", "sql": "SELECT 1"}
    for address in (
        "mssql://ada:a%3Bb%7D@db.test:1444/shop?TrustServerCertificate=yes",
        "DRIVER={ODBC Driver 18 for SQL Server};Server=db.test,1444;Initial Catalog=shop;User Id=ada;Password={a;b}}};TrustServerCertificate=yes",
        # Of a key that is there twice, the first one counts, also by its other name.
        "Server=db.test,1444;Database=shop;UID=ada;PWD={a;b}}};TrustServerCertificate=yes;Server=other;User=eve;Database=;",
    ):
        monkeypatch.setenv("MSSQL_URL", address)
        execute(step)
        text = driver.connect.call_args.args[0]
        given = {name: value.replace("}}", "}") for name, value in re.findall(r"(\w+)=\{((?:[^}]|\}\})*)\};", text)}
        assert given == {
            "server": "db.test,1444", "database": "shop", "uid": "ada", "pwd": "a;b}", "trustservercertificate": "yes",
        }  # fmt: skip


# What it says


def test_a_missing_driver_is_one_sentence_with_the_command_for_it(
    here: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    for name, kind in KINDS.items():
        if not kind.module:
            continue
        monkeypatch.setitem(sys.modules, kind.module, None)
        with pytest.raises(RuntimeError) as caught:
            execute({"kind": name, "sql": "SELECT 1"})
        assert str(caught.value).endswith(f". {how_to_add(kind.package)}")


@pytest.mark.parametrize(
    ("kind", "error", "says"),
    [
        (
            "clickhouse",
            "code: 60, server response: Code: 60. DB::Exception: Unknown table 'nix'. (UNKNOWN_TABLE) (version 26 (official)) (for url http://127.0.0.1:8123)",
            "Unknown table 'nix'. (UNKNOWN_TABLE)",
        ),
        (
            "clickhouse",
            "DB::Exception: Syntax error: failed at position 1 (SELEC): SELEC 1. Maybe you meant: SELECT. Expected one of: Query, (a), END. (SYNTAX_ERROR) (version 26.12)",
            "Syntax error: failed at position 1 (SELEC): SELEC 1. Maybe you meant: SELECT. (SYNTAX_ERROR)",
        ),
        ("clickhouse", "nobody answers at http://ada:pw@db.test:8123/a", "nobody answers at http://db.test:8123/a"),
        (
            "mssql",
            "Driver Error: Base table or view not found; DDBC Error: [Microsoft][SQL Server]Invalid object name 'nix'.",
            "Invalid object name 'nix'.",
        ),
        ("mssql", "Driver Error: a [b] c", "Driver Error: a [b] c"),
        (
            "mssql",
            "Driver Error: x; DDBC Error: [Microsoft][SQL Server]Login failed for user 'sa'.",
            "Login failed for user 'sa'. It also says this when there is no such database, or when the login may not use it",
        ),
    ],
)  # fmt: skip
def test_the_error_of_a_driver_without_what_is_around_it(kind: str, error: str, says: str) -> None:
    assert KINDS[kind].failure(Exception(error)).message == says


@pytest.mark.parametrize(
    ("kind", "error"),
    [("mysql", {"errno": 3024}), ("mysql", {"errno": 1969}), ("mssql", {"sqlstate": "HYT00"}), ("clickhouse", {"code": 159})],
)
def test_a_time_that_is_over_is_said_in_the_same_words(kind: str, error: dict[str, Any]) -> None:
    exc = type("E", (Exception,), error)("whatever the driver says")
    assert KINDS[kind].failure(exc).message == "it took longer than the step may (`timeout_ms`)"


# A document


def document(*steps: dict[str, Any]) -> dict[str, Any]:
    return {"effects": [{"type": "tool", "name": f"step_{n}", "provider": "sql", **step} for n, step in enumerate(steps)]}


def check(params: dict[str, Any], *, config: CircuitryConfig | None = None, **step: Any) -> dict[str, Any]:
    path = Path("checked.yml")
    path.write_text(yaml.safe_dump(document({"params": params, **step})), encoding="utf-8")
    return validate(path, config=config, skip_preflight=config is None, trust_document=True)


@pytest.mark.parametrize(
    ("params", "says"),
    [
        ({"kind": "mssql", "read_only": True}, "has no `read_only`"),
        ({"kind": "mssql", "read_only": "true"}, "has no `read_only`"),
        ({"kind": "ClickHouse", "mode": "transaction", "statements": [{"sql": "SELECT 1"}]}, "has no `mode: transaction`"),
        ({"kind": "sqlite"}, "needs 'path', a text, when 'kind' is 'sqlite'"),
        ({"kind": "mysql", "path": "a.db"}, "takes 'path' only when 'kind' is 'sqlite' or 'duckdb'"),
        ({"kind": "sqlite", "path": "a.db", "url": {"env": "A"}}, "takes 'url' only when 'kind' is"),
        ({"kind": "postgres", "url": "a"}, "has to be a mapping, not a text. Write it as {env: SHOP_DB}."),
        ({"kind": "postgres", "sql": "SELECT %(a)s"}, "params.sql: there is no value for %(a)s"),
        ({"kind": "postgres", "sql": "SELECT '%(a)s'", "params": {"a": 1}}, "Take the quotes away"),
        ({"kind": "postgres", "sql": "SELECT 1; SELECT 2"}, "params.sql: there are several statements"),
        ({"kind": "postgres", "sql": "DROP TABLE o", "read_only": True}, "begin with a word that asks"),
        ({"kind": "sqlite", "path": "a.db", "mode": "transaction", "statements": [{"sql": "SELECT 1"}, {"sql": "COMMIT"}]},
         "params.statements[1].sql: `COMMIT` can't be a statement here"),
    ],
)  # fmt: skip
def test_cof_check_says_it_before_the_run(params: dict[str, Any], says: str, here: Path) -> None:
    given = params if "statements" in params else {"sql": "SELECT 1", **params}
    [error] = check(given)["errors"]
    assert says in error


@pytest.mark.parametrize(
    "params",
    [
        {"kind": "{{input.kind}}", "read_only": True, "sql": "SELECT 1"},
        {"kind": "mssql", "read_only": False, "sql": "SELECT 1"},
        {"kind": "mssql", "read_only": "{{input.ro}}", "sql": "SELECT 1"},
        {"kind": "sqlite", "path": "{{input.path}}", "sql": "{{input.sql}}", "read_only": True},
        {"kind": "sqlite", "path": "a.db", "sql": "SELECT %(a)s", "params": {"from": "input.values"}},
        {"kind": "sqlite", "path": "a.db", "sql": "DROP TABLE o", "mode": "execute", "read_only": "{{input.ro}}"},
        {"kind": "duckdb", "sql": "SELECT * FROM 'orders.csv'"},
        {"kind": "mysql", "sql": "SELECT 1", "url": {"env": "SHOP_DB"}},
    ],
)
def test_cof_check_says_nothing_of_what_only_the_run_knows(params: dict[str, Any], here: Path) -> None:
    assert check(params)["errors"] == []


def test_the_run_refuses_what_a_template_gives(here: Path) -> None:
    for params, says in (
        ({"kind": "{{input.kind}}", "read_only": True, "sql": "SELECT 1"}, "has no `read_only`"),
        ({"kind": "{{input.other}}", "path": "a.db", "sql": "{{input.sql}}", "read_only": True}, "a word that asks"),
    ):
        store = Store(state={"input": {"kind": "mssql", "other": "sqlite", "sql": "DROP TABLE o"}})
        with pytest.raises(ValueError, match=says):
            ToolRuntime(ToolDefinition(name="a", provider="sql", params=params)).execute(store=store, ctx=store.state)


READ, WRITE, NET = "fs-read", "fs-write", "network"


@pytest.mark.parametrize(
    ("params", "needs"),
    [
        *(({"kind": name}, {NET}) for name, kind in KINDS.items() if not kind.is_file),
        ({"kind": "postgres", "read_only": True}, {NET}),
        ({"kind": "sqlite"}, {READ, WRITE}),
        ({"kind": "SQLite", "read_only": "true"}, {READ}),
        ({"kind": "sqlite", "read_only": "{{input.ro}}"}, {READ, WRITE}),
        ({"kind": "duckdb"}, {READ, WRITE, NET}),
        ({"kind": "duckdb", "read_only": True}, {READ, WRITE, NET}),
        ({"kind": "{{input.kind}}"}, {READ, WRITE, NET}),
        ({"kind": {"from": "input.kind"}}, {READ, WRITE, NET}),
        ({}, {READ, WRITE, NET}),
    ],
)
def test_what_a_step_needs_goes_by_its_kind(params: dict[str, Any], needs: set[str]) -> None:
    assert tool_capabilities("sql", params) == needs
    assert document_capabilities(document({"params": params})) == needs
    overlaid = document({"params": params, "params_json": "{{{input.more}}}"})
    assert document_capabilities(overlaid) == {READ, WRITE, NET}


def test_a_step_that_only_reads_a_file_runs_with_no_more_than_that(here: Path) -> None:
    sqlite3.connect("shop.db").close()
    params = {"kind": "sqlite", "path": "shop.db", "sql": "SELECT 1 AS a"}
    for given, is_allowed in (({**params, "read_only": True}, True), (params, False)):
        store = Store(state={})
        step = ToolRuntime(
            ToolDefinition(name="a", provider="sql", params=given, on_error="continue"),
            runtime_config={"_capability_ceiling": [READ]},
        )
        if is_allowed:
            step.execute(store=store, ctx={})
            assert store.state["a"]["value"] == [{"a": 1}]
        else:
            with pytest.raises(ValueError, match="needs fs-write, beyond this document's"):
                step.execute(store=store, ctx={})


def test_the_check_before_a_run_looks_for_what_the_kinds_in_the_document_need(
    here: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setattr("circuitry.plugins.sql.kind.importlib.util.find_spec", lambda _name: None)
    for kind in KINDS.values():
        if kind.module:
            monkeypatch.delitem(sys.modules, kind.module, raising=False)
    config = CircuitryConfig()
    assert check({"kind": "sqlite", "path": "a.db", "sql": "SELECT 1"}, config=config)["ok"]
    [error] = check({"kind": "duckdb", "sql": "SELECT 1"}, config=config)["errors"]
    assert "library:duckdb" in error
    assert how_to_add("duckdb") in error
    assert check({"kind": "duckdb", "sql": "SELECT 1"}, config=config, on_error="continue")["ok"]
    assert check({"kind": "{{input.kind}}", "sql": "SELECT 1"}, config=config)["ok"]


def test_cof_doctor_says_which_kinds_are_ready(monkeypatch: pytest.MonkeyPatch) -> None:
    for kind in KINDS.values():
        if kind.module:
            monkeypatch.setitem(sys.modules, kind.module, MagicMock())
    monkeypatch.delitem(sys.modules, "duckdb")
    monkeypatch.setattr("circuitry.plugins.sql.kind.importlib.util.find_spec", lambda _name: None)
    checked = SqlPlugin().check()
    assert checked.ok
    assert checked.message == f"postgres, sqlite, mysql, mssql, clickhouse: ready; duckdb: {command_to_add('duckdb')}"


# The old name


def old(params: dict[str, Any], name: str = "late") -> dict[str, Any]:
    return {"type": "tool", "name": name, "provider": "postgres", "params": params}


def test_cof_check_says_of_each_step_what_its_tool_is_called_now(here: Path) -> None:
    Path("a.yml").write_text(yaml.safe_dump({"effects": [old({"sql": "SELECT 1"}), old({"sql": "SELECT 2"}, "b")]}))
    warnings = validate(Path("a.yml"), trust_document=True)["warnings"]
    assert warnings == [
        f"effects[{n}]: the tool 'postgres' is an old name. Write 'provider: sql', and 'kind: postgres' in its "
        "params. The old name goes on working."
        for n in (0, 1)
    ]


@pytest.mark.parametrize("sql", ["SELECT 5 %% 2", "SELECT %(a)b"])
def test_no_change_is_offered_where_the_two_read_a_statement_differently(sql: str, here: Path) -> None:
    Path("a.yml").write_text(yaml.safe_dump({"effects": [old({"sql": sql})]}))
    [problem] = validate(Path("a.yml"), trust_document=True)["problems"]
    assert (problem["code"], problem["fix"]) == ("deprecated", None)


def test_a_run_says_it_once_for_a_document(here: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    Postgres(monkeypatch)
    Path("child.yml").write_text(yaml.safe_dump({"effects": [old({"sql": "SELECT 3"}, "c")]}))
    Path("a.yml").write_text(
        yaml.safe_dump(
            {"effects": [old({"sql": "SELECT 1"}), old({"sql": "SELECT 2"}, "b"), {"type": "use", "name": "u", "path": "child.yml"}]}
        )
    )
    told: list[str] = []
    request = RunRequest(
        orchestration_path=Path("a.yml"), state_path=None, out_path=None, dry_run=False, validate_only=False,
        config=CircuitryConfig(default_adapter="ollama", default_model="none"), skip_preflight=True,
        on_warning=told.append,
    )  # fmt: skip
    result = run(request)
    assert result.ok, result.error
    sentence = (
        "the tool 'postgres' is an old name (steps: {}). Write 'provider: sql', and 'kind: postgres' in its "
        "params. The old name goes on working."
    )
    assert told == [sentence.format("late, b"), f"child.yml: {sentence.format('c')}"]


# SQLite


SHOP = {"kind": "sqlite", "path": "shop.db"}


@pytest.fixture
def shop(here: Path) -> Path:
    with sqlite3.connect("shop.db") as made:
        made.execute("CREATE TABLE o (id INTEGER PRIMARY KEY, who TEXT)")
        made.execute("INSERT INTO o (who) VALUES ('ada'), ('bob')")
    made.close()
    return here / "shop.db"


def test_a_write_makes_the_file_and_a_question_doesnt(here: Path) -> None:
    for params in ({"sql": "SELECT 1"}, {"mode": "execute", "sql": "SELECT 1", "read_only": True}):
        result = execute({**SHOP, **params})
        assert result.stderr == "sql: cannot connect (there is no file shop.db)."
        assert not Path("shop.db").exists()
    assert execute({**SHOP, "mode": "execute", "sql": "CREATE TABLE o (id INT)"}).ok
    assert Path("shop.db").exists()
    result = execute({"kind": "sqlite", "path": "no/shop.db", "mode": "execute", "sql": "CREATE TABLE o (id INT)"})
    assert "there is no folder" in (result.stderr or "")
    assert "is a folder, not a database" in (execute({**SHOP, "path": ".", "sql": "SELECT 1"}).stderr or "")


def test_a_path_is_a_path_whatever_is_in_it(here: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    """It gets to SQLite as an address, where some signs mean something."""
    monkeypatch.setenv("HOME", str(here))
    for name in ("a ?mode=memory&x.db", "a#b%41.db", "ü.db", "~/home.db"):
        made = execute({"kind": "sqlite", "path": name, "mode": "execute", "sql": "CREATE TABLE o (id INT)"})
        assert made.ok, made.stderr
        assert (here / name.removeprefix("~/")).is_file()


def test_a_step_that_only_reads_changes_nothing_in_the_file(shop: Path) -> None:
    before = shop.read_bytes()
    steps = [{"sql": "SELECT * FROM o"}, {"sql": "WITH a AS (SELECT 1) DELETE FROM o"}]
    result = execute({**SHOP, "mode": "transaction", "statements": steps, "read_only": True})
    assert "readonly database" in (result.stderr or "")
    assert shop.read_bytes() == before


def test_what_is_no_database_cant_be_connected_to(here: Path) -> None:
    Path("shop.db").write_text("no database at all, but longer than its header would be. " * 20)
    result = execute({**SHOP, "sql": "SELECT 1"})
    assert result.stderr == "sql: cannot connect (file is not a database)."


def test_times_and_decimals_go_in_as_sqlite_writes_them(shop: Path) -> None:
    values = {
        "d": datetime.date(2026, 1, 2), "t": datetime.datetime.fromisoformat("2026-01-02T03:04:05"), "n": decimal.Decimal("1.50"),
    }  # fmt: skip
    result = execute({**SHOP, "sql": "SELECT %(d)s AS d, date(%(t)s) = %(d)s AS same, %(t)s AS t, %(n)s AS n", "params": values})
    assert result.value == [{"d": "2026-01-02", "same": 1, "t": "2026-01-02 03:04:05", "n": "1.50"}]


def test_a_number_that_is_too_large_is_an_error_of_the_step(shop: Path) -> None:
    result = execute({**SHOP, "sql": "SELECT %(n)s", "params": {"n": 2**64}})
    assert "too large for SQLite" in (result.stderr or "")


def test_steps_that_write_at_the_same_time_take_turns(shop: Path) -> None:
    results = _at_the_same_time(
        [lambda: execute({**SHOP, "mode": "execute", "sql": "INSERT INTO o (who) VALUES ('c')"})] * 12
    )
    assert [result.stderr for result in results] == [None] * 12
    assert execute({**SHOP, "sql": "SELECT count(*) AS n FROM o"}).value == [{"n": 14}]


def _at_the_same_time(calls: list[Callable[[], ToolResult]]) -> list[ToolResult]:
    results: list[ToolResult] = []
    threads = [threading.Thread(target=lambda call=call: results.append(call())) for call in calls]
    for thread in threads:
        thread.start()
    for thread in threads:
        thread.join(timeout=60)
    assert len(results) == len(calls), "a step never came back"
    return results


def test_a_file_that_something_else_keeps_locked_is_waited_for_and_then_said(shop: Path) -> None:
    other = sqlite3.connect("shop.db", isolation_level=None, check_same_thread=False)
    other.execute("BEGIN EXCLUSIVE")
    before = time.monotonic()
    result = execute({**SHOP, "sql": "SELECT 1"}, timeout=1)
    assert time.monotonic() - before >= 1
    assert "something else has the file" in (result.stderr or "")
    assert result.raw["retryable"] is True
    later = threading.Timer(0.5, other.execute, ["COMMIT"])
    later.start()
    assert execute({**SHOP, "sql": "SELECT 1 AS a"}, timeout=60).value == [{"a": 1}]
    later.join()
    other.close()


def test_a_write_waits_for_a_step_that_still_reads(shop: Path) -> None:
    """A COMMIT only gets the file when nobody reads it any more."""
    reader = sqlite3.connect("shop.db", isolation_level=None, check_same_thread=False)
    reader.execute("BEGIN")
    reader.execute("SELECT count(*) FROM o").fetchone()
    later = threading.Timer(1, reader.execute, ["COMMIT"])
    later.start()
    before = time.monotonic()
    add = {**SHOP, "mode": "execute", "sql": "INSERT INTO o (who) VALUES ('c')"}
    result = execute(add, timeout=60)
    took = time.monotonic() - before
    later.join()
    assert result.stderr is None
    assert took > 0.5, "the reader was in nobody's way"
    reader.execute("BEGIN")
    assert reader.execute("SELECT count(*) FROM o").fetchone() == (3,)
    result = execute(add, timeout=1)
    reader.close()
    assert "something else has the file" in (result.stderr or "")
    assert execute({**SHOP, "sql": "SELECT count(*) AS n FROM o"}).value == [{"n": 3}]


# The limit for one step


@pytest.mark.parametrize(
    ("params", "config"), [({"max_output_mb": 0.5}, {}), ({}, {"sql": {"max_output_mb": 0.5}})]
)
def test_a_step_with_too_many_rows_fails_and_isnt_tried_again(
    params: dict[str, Any], config: dict[str, Any], shop: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    calls = []
    kind = type(KINDS["sqlite"])
    connect = kind.connect
    monkeypatch.setattr(kind, "connect", lambda *given: calls.append(1) or connect(*given))
    store = Store(state={})
    sql = "INSERT INTO o (who) VALUES (printf('%.*c', %(n)s, 'x')) RETURNING who"
    definition = ToolDefinition(
        name="a",
        provider="sql",
        params={**SHOP, "sql": sql, "params": {"n": 600_000}, **params},
        on_error="continue",
        retries=RetryPolicyDef(max_attempts=3, backoff_ms=1),
    )
    ToolRuntime(definition, runtime_config={"plugins": config}).execute(store=store, ctx={})
    step = store.state["a"]
    assert step["value"] is None
    assert step["meta"]["error"].startswith("the rows have more than 0.5 MB, the limit for one step. ")
    assert step["meta"]["error"].endswith("raise the limit with params.max_output_mb.")
    assert calls == [1]
    assert execute({**SHOP, "sql": "SELECT count(*) AS n FROM o"}).value == [{"n": 2}]


def test_execute_counts_the_rows_and_doesnt_keep_them(shop: Path) -> None:
    sql = "WITH RECURSIVE a(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM a WHERE n < 2000) SELECT printf('%.*c', 10000, 'x') FROM a"
    tracemalloc.start()
    try:
        assert execute({**SHOP, "mode": "execute", "sql": sql}).value == 2000
        most = tracemalloc.get_traced_memory()[1]
    finally:
        tracemalloc.stop()
    assert most < 2_000_000, "the rows have 20 MB"


# DuckDB


@pytest.fixture
def duckdb() -> Any:
    return pytest.importorskip("duckdb")


def test_duckdb_asks_files_of_other_kinds_without_a_path(here: Path, duckdb: Any) -> None:
    Path("orders.csv").write_text("id,amount\n1,1.50\n2,2.25\n")
    step = {"kind": "duckdb", "sql": "SELECT sum(amount) AS n FROM 'orders.csv' WHERE id < %(id)s", "params": {"id": 9}}
    assert execute({**step, "read_only": True}).value == [{"n": 3.75}]
    with pytest.raises(ValueError, match="a word that asks"):
        execute({**step, "sql": "COPY (SELECT 1) TO 'hole.csv'", "params": None, "read_only": True})
    made = execute({"kind": "duckdb", "mode": "execute", "sql": "COPY (SELECT 1) TO 'made.csv'"})
    assert made.value == 1
    assert sorted(path.name for path in here.iterdir()) == ["made.csv", "orders.csv"]


def test_duckdb_itself_says_what_a_statement_is(here: Path, duckdb: Any) -> None:
    """Were a statement that writes ever taken for one that asks."""
    from circuitry.plugins.sql.job import Job, Step, run_job
    from circuitry.plugins.sql.kind import Place
    from circuitry.plugins.sql.statement import code_alone

    kind = KINDS["duckdb"]
    for sql, read_only, says in (
        ("COPY (SELECT 1) TO 'hole.csv'", True, "can only ask"),
        ("SELECT 1; COPY (SELECT 1) TO 'hole.csv'", False, "several statements"),
        ("COMMIT", False, "ends the transaction"),
    ):
        job = Job("query", (Step(sql, code_alone(sql, kind.dialect), {}),), read_only=read_only)
        result = run_job("sql", job, lambda job=job: kind.connect(Place(), job))  # type: ignore[misc]
        assert says in (result.stderr or "")
    assert not Path("hole.csv").exists()


def test_steps_on_one_file_of_duckdb_take_turns(here: Path, duckdb: Any) -> None:
    """One that only reads, beside one that writes: DuckDB opens a file once in a
    process, and would refuse the second one."""
    step = {"kind": "duckdb", "path": "shop.duckdb"}
    assert execute({**step, "mode": "execute", "sql": "CREATE TABLE o (id INT)"}).ok
    write = {**step, "mode": "execute", "sql": "INSERT INTO o VALUES (1)"}
    ask = {**step, "sql": "SELECT count(*) FROM o", "read_only": True}
    results = _at_the_same_time([lambda: execute(write), lambda: execute(ask)] * 6)
    assert [result.stderr for result in results] == [None] * 12


def test_a_file_that_another_program_has_open_is_said(here: Path, duckdb: Any) -> None:
    script = "import duckdb, sys; c = duckdb.connect('shop.duckdb'); print('open', flush=True); sys.stdin.read()"
    with subprocess.Popen(
        [sys.executable, "-c", script], stdin=subprocess.PIPE, stdout=subprocess.PIPE, cwd=here
    ) as other:
        assert other.stdout is not None
        assert other.stdout.readline().strip() == b"open", "the other program never opened the file"
        result = execute({"kind": "duckdb", "path": "shop.duckdb", "sql": "SELECT 1"})
        other.communicate(timeout=30)
    assert result.stderr == "sql: cannot connect (another program has the file open)."


@pytest.mark.parametrize(
    "sql",
    [
        "WITH x AS (COPY (SELECT 1) TO 'hole') SELECT 1",
        "WITH x AS (/**/copy (SELECT 1) TO 'hole') SELECT 1",
        "SELECT * FROM enable_logging(storage='file', storage_path='hole')",
        "SELECT * FROM enable_profiling(format='json', save_location='hole.json')",
        "SELECT * FROM json_execute_serialized_sql('{}')",
        "SELECT * FROM query('SELECT * FROM enable_' || 'logging(storage=''file'', storage_path=''hole'')')",
        "SELECT * FROM main.query /**/ ('SELECT 1')",
        "SELECT * FROM \"query\"('SELECT 1')",
        'SELECT * FROM "enable_logging" ()',
    ],
)
def test_what_writes_inside_of_a_question_to_duckdb_isnt_sent(sql: str, nobody_is_called: None) -> None:
    """DuckDB itself says that each of these is a SELECT, and a connection that only
    reads writes the file."""
    with pytest.raises(ValueError, match="can't be anywhere in a statement: it can write a file"):
        execute({"kind": "duckdb", "sql": sql, "read_only": True})


def test_what_only_has_such_a_name_is_a_question_to_duckdb() -> None:
    duck = KINDS["duckdb"]
    for sql in ('SELECT "copy", query FROM o', "SELECT 'COPY' AS a", "SELECT copy_of FROM o", "SELECT current_query()",
                'SELECT count(*) FROM o WHERE "id" IN (1, 2)'):  # fmt: skip
        assert duck.refusal(read(sql, duck.dialect, None), "query", read_only=True) is None, sql


def test_the_settings_of_duckdb_are_locked_for_a_step_that_only_reads(here: Path, duckdb: Any) -> None:
    from circuitry.plugins.sql.job import Job
    from circuitry.plugins.sql.kind import Place

    session: Any = KINDS["duckdb"].connect(Place(), Job("query", (), read_only=True))
    try:
        with pytest.raises(duckdb.Error, match="locked"):
            session._connection.execute("SET threads = 1")
    finally:
        session.close()


def test_duckdb_takes_no_extension_of_somebody_else(here: Path, duckdb: Any) -> None:
    """It is a program, and one of them runs commands out of a SELECT."""
    known = {name for (name,) in duckdb.sql("SELECT name FROM duckdb_settings()").fetchall()}
    for name, value in (("allow_community_extensions", "false"), ("allow_extension_repositories", "forbidden")):
        if name not in known:
            continue
        step = {"kind": "duckdb", "sql": "SELECT value FROM duckdb_settings() WHERE name = %(n)s", "params": {"n": name}}
        assert execute(step).value == [{"value": value}]
    opened = execute({"kind": "duckdb", "mode": "execute", "sql": "SET allow_community_extensions = true"})
    assert not opened.ok


def test_an_older_duckdb_that_lacks_a_setting_is_fine(
    here: Path, duckdb: Any, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setitem(
        sys.modules["circuitry.plugins.sql.duckdb"]._SETTINGS, "a_setting_of_the_next_version", "true"
    )
    assert execute({"kind": "duckdb", "sql": "SELECT 1 AS a"}).value == [{"a": 1}]


def test_duckdb_draws_nothing_on_stdout(here: Path, duckdb: Any) -> None:
    """In a program without a file of its own (a notebook, ``python -c``), it takes the
    session for an interactive one, and draws a bar when a statement takes long."""
    ask = "SELECT current_setting('enable_progress_bar') AS a"
    program = f"""
import duckdb
from circuitry.plugins.sql import SqlPlugin
print(duckdb.sql("{ask}").fetchall(), SqlPlugin().execute(params={{"kind": "duckdb", "sql": "{ask}"}}).value)
"""
    done = subprocess.run(
        [sys.executable, "-c", program], capture_output=True, text=True, timeout=60, check=False
    )
    assert done.stdout == "[(True,)] [{'a': False}]\n", done.stderr


def test_a_name_that_is_no_table_isnt_looked_for_in_this_program(here: Path, duckdb: Any) -> None:
    result = execute({"kind": "duckdb", "sql": "SELECT * FROM values"})
    assert "values" in (result.stderr or "")
    assert ".py" not in (result.stderr or "")


# Postgres


PASSWORDS = {
    "a key": "sk-proj-{}", "a slash": "postgresql://ada:pa/{}@127.0.0.1:1/shop",
    "a slash after a number": "postgresql://ada:12/{}@127.0.0.1:1/shop",
    "a question mark": "postgresql://ada:pa?{}@127.0.0.1:1/shop", "an at sign": "postgresql://ada:pa@{}@127.0.0.1:1/shop",
    "a percent sign": "postgresql://ada:100%{}@127.0.0.1:1/shop", "no port": "postgresql://ada:x@127.0.0.1:{}/shop",
    "no scheme": "ada:{}@127.0.0.1", "another scheme": "redis://ada:{}@127.0.0.1/shop",
    "an option": "postgresql://ada:x@127.0.0.1:1/shop?foo={}", "quotes": '"postgresql://ada:{}@127.0.0.1:1/shop"',
    "a wrong key": "host=127.0.0.1 port=1 user=ada Foo={}",
}  # fmt: skip


@pytest.mark.parametrize("address", PASSWORDS.values(), ids=PASSWORDS)
@pytest.mark.parametrize("provider", ["sql", "postgres"])
@pytest.mark.parametrize("has_driver", [True, False])
def test_an_address_of_postgres_that_cant_be_read_isnt_shown(
    provider: str, address: str, has_driver: bool, here: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    if has_driver:
        pytest.importorskip("psycopg")
    else:
        monkeypatch.setitem(sys.modules, "psycopg", None)
    monkeypatch.setenv("DATABASE_URL", address.format(SECRET))
    step = {"sql": "SELECT 1", **({"kind": "postgres"} if provider == "sql" else {})}
    plugin: Any = build_plugin(plugin_name=provider, runtime={})
    checked = plugin.check(step) if provider == "sql" else plugin.check()
    said = f"{checked.missing} {checked.message}"
    if has_driver:
        result = execute(step, provider=provider)
        assert (result.stderr or "").startswith(
            f"{provider}: cannot connect (DATABASE_URL can't be read as an address. It has to be like postgresql://"
        )
        assert "DATABASE_URL can't be read as an address" in said
        said += str(result)
    assert SECRET not in said


def test_an_address_of_postgres_with_its_signs_written_right_is_read(
    here: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    from circuitry.plugins.sql.postgres import host_and_port

    monkeypatch.setitem(sys.modules, "psycopg", None)
    for address, place in {
        "postgresql://ada:p%40a%2Fb%25@db.test:7/shop": ("db.test", 7),
        "postgresql://ada:p%40@db.test/a%40b?sslmode=require": ("db.test", 5432),
        "postgresql://h1:1,h2:2/shop?user=a@b": ("h1", 1),
        "postgresql://%2Fvar%2Frun:7/shop": ("/var/run", 7),
        "postgresql:///shop": ("localhost", 5432),
    }.items():
        assert host_and_port(address) == place


# MySQL


def test_a_statement_of_mysql_is_ended_over_a_second_connection() -> None:
    """Once, however often the watch over it asks; and where there is no second one, the
    first is given up."""
    from circuitry.plugins.sql.job import Job
    from circuitry.plugins.sql.mysql import _Session

    def session(connect_again: Any) -> tuple[Any, _Session]:
        first = MagicMock(connection_id=7)
        first.cursor.return_value.fetchall.return_value = [["8.4", ""]]
        return first, _Session(first, Job("query", (), False), 1000, connect_again)

    second = MagicMock()
    connect = MagicMock(return_value=second)
    first, ended = session(connect)
    for _ in range(3):
        ended._end_the_statement()
    assert connect.call_count == 1
    second.cursor.return_value.execute.assert_called_once_with("KILL QUERY 7")
    assert second.close.called
    assert not first.shutdown.called
    first, ended = session(MagicMock(side_effect=OSError("too many connections")))
    ended._end_the_statement()
    assert first.shutdown.called


def test_the_driver_of_mysql_doesnt_change_a_statement(monkeypatch: pytest.MonkeyPatch) -> None:
    """It looks for ``%s`` by itself, and doesn't always see that it is in quotes."""
    from circuitry.plugins.sql.mysql import _refuse_what_the_driver_would_change

    place = re.compile(b"""%s(?=(?:[^"'`]*["'`][^"'`]*["'`])*[^"'`]*$)""")
    connector = SimpleNamespace(cursor=SimpleNamespace(RE_SQL_FIND_PARAM=place))
    monkeypatch.setitem(sys.modules, "mysql", SimpleNamespace(connector=connector))
    monkeypatch.setitem(sys.modules, "mysql.connector", connector)
    _refuse_what_the_driver_would_change("SELECT * FROM o WHERE a LIKE '%some%'")
    for sql in ("SELECT 5 %s", "SELECT \"'%s'\""):
        with pytest.raises(ValueError, match="would take the `%s`"):
            _refuse_what_the_driver_would_change(sql)


def test_a_time_of_mysql_is_a_time() -> None:
    from circuitry.plugins.sql.mysql import _value

    for given, shown in (
        ({"hours": 5, "minutes": 6, "seconds": 7}, "05:06:07"),
        ({"hours": 100, "milliseconds": 1500}, "100:00:01.500000"),
        ({"hours": -5}, "-05:00:00"),
    ):
        assert _value(datetime.timedelta(**given)) == shown


def test_a_compiled_document_keeps_its_secrets_out(here: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    """Neither the address nor its variable's text gets into what a run saves."""
    monkeypatch.setenv("SHOP_DB", f"mysql://ada:{SECRET}@127.0.0.1:1/shop")
    driver = MagicMock()
    driver.connect.side_effect = RuntimeError(f"can't reach mysql://ada:{SECRET}@127.0.0.1:1/shop")
    monkeypatch.setattr(type(KINDS["mysql"]), "driver", lambda _: driver)
    step = {"params": {"kind": "mysql", "sql": "SELECT 1", "url": {"env": "SHOP_DB"}}, "on_error": "continue"}
    compiled = compile_orchestration(orch=document(step), root_name="prime", trusted=True)
    [effect] = compiled.effects
    store = Store(state={})
    ToolRuntime(effect).execute(store=store, ctx={})
    assert "cannot connect" in store.state["step_0"]["meta"]["error"]
    assert SECRET not in json.dumps(store.state)


# Its page


PAGE = Path(__file__).resolve().parents[2] / "docs" / "plugins" / "sql.md"


def test_the_steps_on_its_page_are_ones_that_cof_check_takes(here: Path) -> None:
    blocks = re.findall(r"```yaml\n(- .*?)```", PAGE.read_text(encoding="utf-8"), re.DOTALL)
    assert len(blocks) >= 4
    for block in blocks:
        steps = yaml.safe_load(block)
        inputs = {name: {"type": "string"} for name in re.findall(r"input\.(\w+)", block)}
        Path("step.yml").write_text(yaml.safe_dump({"interface": {"inputs": inputs}, "effects": steps}))
        report = validate(Path("step.yml"), skip_preflight=True, trust_document=True)
        assert (report["errors"], report["warnings"]) == ([], []), block


def test_its_page_has_each_kind_with_its_driver_and_its_settings() -> None:
    page = PAGE.read_text(encoding="utf-8")
    for name, kind in KINDS.items():
        assert f"\n## {name}\n" in page
        assert not kind.package or f"`{kind.package}` |" in page
        assert all(f"`{setting}`" in page for setting in kind.settings), name
        assert not kind.variables or f"`{kind.variables[0]}`" in page
