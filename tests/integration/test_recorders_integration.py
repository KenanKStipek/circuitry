"""The recorders `postgres`, `mysql` (with MariaDB, too) and `mssql` on real servers (#1327).

Each one runs where its address is set::

    CIRCUITRY_RUN_INTEGRATION=1 \\
    DATABASE_URL=postgresql://postgres:pw@127.0.0.1:5432/postgres \\
    MYSQL_URL=mysql://root:pw@127.0.0.1:3306/shop \\
    MSSQL_URL='mssql://sa:<password>@127.0.0.1:1433/master?TrustServerCertificate=yes' \\
    pytest -m integration tests/integration/test_recorders_integration.py

`mssql` runs here with the driver of the tool `sql`, which needs nothing beside Python:
`pyodbc` would need Microsoft's ODBC driver on the computer.
"""

from __future__ import annotations

import json
import os
import re
import sys
from collections.abc import Iterator
from importlib.machinery import ModuleSpec
from pathlib import Path
from types import ModuleType
from typing import Any
from urllib.parse import unquote, urlsplit
from uuid import uuid4

import pytest

from circuitry.cli.config import CircuitryConfig
from circuitry.cli.runtime_shim import RunRequest, RunResult, run
from circuitry.recorders.kinds import KINDS

pytestmark = [
    pytest.mark.integration,
    pytest.mark.skipif(
        os.environ.get("CIRCUITRY_RUN_INTEGRATION") != "1", reason="CIRCUITRY_RUN_INTEGRATION isn't 1"
    ),
]

ADDRESSES = {"postgres": "DATABASE_URL", "mysql": "MYSQL_URL", "mariadb": "MARIADB_URL", "mssql": "MSSQL_URL"}
LIBRARIES = {"postgres": "psycopg2", "mysql": "mysql.connector", "mssql": "mssql_python"}
DOCUMENT = """
effects:
  - {name: say, type: yield, template: "hi {{input.who}}"}
  - name: each
    type: loop
    each: {in: input.two, as: one}
    body:
      - {name: id, type: tool, provider: uuid}
"""


def _as_pyodbc(library: Any) -> Any:
    library.pooling(enabled=False)  # Or a database couldn't be dropped after its last connection.

    def connect(text: str) -> Any:
        return library.connect(re.sub(r"Driver=\{[^}]*\};", "", text))

    module: Any = ModuleType("pyodbc")
    module.__spec__ = ModuleSpec("pyodbc", None)
    module.connect, module.drivers = connect, lambda: ["ODBC Driver 18 for SQL Server"]
    return module


class Server:
    """A server with databases that only this test has."""

    def __init__(self, kind: str, url: str) -> None:
        self.kind, self.url = kind, url
        self.names: list[str] = []

    def _connect(self, url: str) -> Any:
        read = urlsplit(url)
        login = {"host": read.hostname, "port": read.port, "user": read.username, "password": unquote(read.password or "")}
        if self.kind == "postgres":
            import psycopg2

            connection = psycopg2.connect(dbname=read.path[1:], **login)
            connection.autocommit = True
            return connection
        if self.kind == "mssql":
            import mssql_python

            return mssql_python.connect(
                f"Server={read.hostname},{read.port};Database={read.path[1:]};UID={read.username};"
                f"PWD={{{login['password']}}};{read.query.replace('&', ';')}",
                autocommit=True,
            )
        import mysql.connector

        return mysql.connector.connect(database=read.path[1:], autocommit=True, **login)

    def ask(self, url: str, sql: str) -> list[tuple[Any, ...]]:
        connection = self._connect(url)
        try:
            cursor = connection.cursor()
            cursor.execute(sql)
            return [tuple(row) for row in cursor.fetchall()] if cursor.description else []
        finally:
            connection.close()

    def new_database(self) -> str:
        name = f"runs_{uuid4().hex[:12]}"
        self.ask(self.url, f"CREATE DATABASE {name}")
        self.names.append(name)
        return urlsplit(self.url)._replace(path=f"/{name}").geturl()


@pytest.fixture(params=sorted(ADDRESSES))
def server(request: pytest.FixtureRequest, monkeypatch: pytest.MonkeyPatch) -> Iterator[Server]:
    url = os.environ.get(ADDRESSES[request.param])
    if not url:
        pytest.skip(f"{ADDRESSES[request.param]} isn't set")
    kind = "mysql" if request.param == "mariadb" else request.param
    library = pytest.importorskip(LIBRARIES[kind])
    if kind == "mssql":
        monkeypatch.setitem(sys.modules, "pyodbc", _as_pyodbc(library))
    for setting in KINDS[kind].settings:
        for variable in setting.variables:
            monkeypatch.delenv(variable, raising=False)
    server = Server(kind, url)
    try:
        yield server
    finally:
        for name in server.names:
            server.ask(url, f"DROP DATABASE {name}")


def _run(tmp_path: Path, runtime: dict[str, Any], **more: Any) -> RunResult:
    document = tmp_path / "doc.yml"
    document.write_text(DOCUMENT, encoding="utf-8")
    return run(
        RunRequest(
            orchestration_path=document, state_path=None, out_path=None, dry_run=False, validate_only=False,
            verbose=False, initial_state={"input": {"who": "Zoë", "two": [1, 2]}},
            config=CircuitryConfig.from_dict({"runtime": runtime, **more}),
        )
    )  # fmt: skip


def _rows(server: Server, url: str) -> list[tuple[Any, ...]]:
    steps = "SELECT state_path, effect_type, parent_path, iteration_index, status FROM effect_results ORDER BY id"
    return [
        *server.ask(url, "SELECT status, error, inputs FROM runs"),
        *server.ask(url, steps),
    ]


def _failures(result: RunResult) -> list[Any]:
    return [it for it in result.state["runtime"]["plugins"]["events"] if not it["ok"]]


def test_two_databases_in_one_run_and_the_old_form_have_the_same_rows(
    server: Server, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    one, two, old = (server.new_database() for _ in range(3))
    monkeypatch.setenv("RUNS_1327", two)
    result = _run(
        tmp_path,
        {
            "secrets": {"runs": {"env": "RUNS_1327"}},
            "record_to": [{"kind": server.kind, "url": one}, {"kind": server.kind, "url": {"secret": "runs"}}],
        },
    )
    assert result.ok, result.error
    assert _failures(result) == []
    kind = KINDS[server.kind]
    address = kind.setting("url")
    assert address is not None
    settings = {address.old_names[0]: old}
    in_old_form = _run(tmp_path, {"runtime_plugins": {server.kind: settings}}, plugins=[kind.module])
    assert _failures(in_old_form) == []

    rows = _rows(server, one)
    assert rows == _rows(server, two) == _rows(server, old)
    status, error, inputs = rows[0]
    assert (status, error) == ("success", None)
    assert (json.loads(inputs) if isinstance(inputs, str) else inputs) == {"who": "Zoë", "two": [1, 2]}
    assert [row[0] for row in rows[1:]] == [
        "prime.say", "prime.each.iter_0.id", "prime.each.iter_1.id", "prime.each", "prime",
    ]  # fmt: skip
    assert urlsplit(server.url).password not in json.dumps(result.state, default=str).split('"')


def test_a_server_that_says_no_ends_no_run_and_the_password_stays_out(server: Server, tmp_path: Path) -> None:
    address = urlsplit(server.url)
    url = f"{address.scheme}://nobody:hunter2%40x@{address.hostname}:{address.port}/runs?{address.query}"
    result = _run(tmp_path, {"record_to": [{"kind": server.kind, "url": url}]})
    assert result.ok
    (failure, *_) = _failures(result)
    assert failure["hook"] == "on_run_start"
    assert "nobody" in failure["error"]
    assert "hunter2" not in json.dumps(result.state, default=str)
