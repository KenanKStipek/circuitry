"""The recorders `postgres`, `mysql` (with MariaDB, too) and `mssql` on real servers (#1327).

Each one runs where its address is set::

    CIRCUITRY_RUN_INTEGRATION=1 \\
    DATABASE_URL=postgresql://postgres:pw@127.0.0.1:5432/postgres \\
    MYSQL_URL=mysql://root:pw@127.0.0.1:3306/shop \\
    MSSQL_URL='mssql://sa:<password>@127.0.0.1:1433/master?TrustServerCertificate=yes' \\
    pytest -m integration tests/integration/test_recorders_integration.py

Postgres and SQL Server have two libraries, an old one and a new one (#1338). The tests take
the one that the recorder would take, so they run with either of them installed alone. With
both, they also compare what the two write. `pyodbc` needs Microsoft's ODBC driver, too.
"""

from __future__ import annotations

import importlib
import json
import os
import sys
from collections.abc import Iterator
from pathlib import Path
from typing import Any
from urllib.parse import unquote, urlsplit
from uuid import uuid4

import pytest

from circuitry.cli.config import CircuitryConfig
from circuitry.cli.runtime_shim import RunRequest, RunResult, run
from circuitry.core.runtime_plugins import PluginContext
from circuitry.recorders.kinds import KINDS
from circuitry.recorders.record_to import load_recorders, read_record_to
from circuitry.runtime_plugins import _sql_persistence

pytestmark = [
    pytest.mark.integration,
    pytest.mark.skipif(
        os.environ.get("CIRCUITRY_RUN_INTEGRATION") != "1", reason="CIRCUITRY_RUN_INTEGRATION isn't 1"
    ),
]

ADDRESSES = {"postgres": "DATABASE_URL", "mysql": "MYSQL_URL", "mariadb": "MARIADB_URL", "mssql": "MSSQL_URL"}
#: The new library first.
LIBRARIES = {
    "postgres": ("psycopg", "psycopg2"),
    "mysql": ("mysql.connector",),
    "mssql": ("mssql_python", "pyodbc"),
}
DOCUMENT = """
effects:
  - {name: say, type: yield, template: "hi {{input.who}}"}
  - name: each
    type: loop
    each: {in: input.two, as: one}
    body:
      - {name: id, type: tool, provider: uuid}
"""


def _libraries(kind: str) -> list[Any]:
    """Those that are there, in the order in which the recorder takes them."""
    found = []
    for name in LIBRARIES[kind]:
        try:
            found.append(importlib.import_module(name))
        except ImportError:
            continue
    return found


class Server:
    """A server with databases that only this test has."""

    def __init__(self, kind: str, url: str) -> None:
        self.kind, self.url = kind, url
        self.names: list[str] = []

    def _connect(self, url: str) -> Any:
        read = urlsplit(url)
        login = {"host": read.hostname, "port": read.port, "user": read.username, "password": unquote(read.password or "")}
        library = _libraries(self.kind)[0]
        if self.kind == "postgres":
            connection = library.connect(dbname=read.path[1:], **login)
            connection.autocommit = True
            return connection
        if self.kind == "mssql":
            driver = f"Driver={{{library.drivers()[-1]}}};" if library.__name__ == "pyodbc" else ""
            return library.connect(
                f"{driver}Server={read.hostname},{read.port};Database={read.path[1:]};UID={read.username};"
                f"PWD={{{login['password']}}};{read.query.replace('&', ';')}",
                autocommit=True,
            )
        return library.connect(database=read.path[1:], autocommit=True, **login)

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
    libraries = _libraries(kind)
    if not libraries:
        pytest.skip(f"no library for {kind} is installed")
    for library in libraries if kind == "mssql" else ():
        # Or a database couldn't be dropped after its last connection.
        if library.__name__ == "pyodbc":
            library.pooling = False
        else:
            library.pooling(enabled=False)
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

    is_old = _libraries(server.kind)[0].__name__ != LIBRARIES[server.kind][0]
    assert len([it for it in result.warnings if "a later version" in it]) == is_old


#: What could come out differently: every type that a row has, and signs that mean something
#: to a library or to SQL.
STEPS: list[tuple[str, dict[str, Any]]] = [
    ("prime.a", {"value": "100 %s, 5 %, %(a)s, ? 'x' \\ \"y\" {z} \n\t Zoë 🦊", "meta": {"tokens_sent": 1, "tokens_received": 0}}),
    ("prime.each.iter_3.b", {
        "value": {"b": [1, 2.5, None, True, 10**25, 1e-7], "a": {"ü": "x" * 9000}},
        "meta": {
            "raw": {"stdout": "a\r\nb", "n": -0.0}, "stdout": "x", "error": "it's 50 % wrong: ?",
            "created_at": "2026-07-01T14:00:00.123456+02:00", "completed_at": "2026-07-01T12:00:01Z",
        },
    }),
    ("prime.c", {"value": None, "meta": {}}),
    ("prime.d", {"value": "", "meta": {"error": ""}}),
    ("prime.e", {"value": False, "meta": {"tokens_sent": 2**31 - 1}}),
]  # fmt: skip
AS_TEXT = {"postgres": "CAST({} AS TEXT)", "mssql": "CONVERT(NVARCHAR(MAX), {}, 121)"}
COLUMNS = {
    "runs": "orchestration_path status started_at ended_at error inputs",
    "effect_results": "state_path effect_name effect_type parent_path iteration_index value raw "
    "tokens_sent tokens_received started_at ended_at status error",
}


def test_both_libraries_write_the_same_rows_into_the_same_tables(
    server: Server, monkeypatch: pytest.MonkeyPatch
) -> None:
    libraries = _libraries(server.kind)
    if len(libraries) < 2:
        pytest.skip(f"only {libraries[0].__name__} is installed")
    monkeypatch.setattr(_sql_persistence, "now_iso", lambda: "2027-01-02T03:04:05.678901+00:00")
    url = server.new_database()
    # The old one makes the tables, and the new one goes on with them, and the other way round.
    other = server.new_database()
    for place, names in ((url, ("old", "new", "old again")), (other, ("new", "old", "new again"))):
        for name in names:
            with monkeypatch.context() as patched:
                used = libraries[1 if name.startswith("old") else 0]
                if name.startswith("old"):
                    patched.setitem(sys.modules, LIBRARIES[server.kind][0], None)
                connect = used.connect
                calls: list[str] = []
                patched.setattr(used, "connect", lambda *a, _c=connect, _n=calls, **k: _n.append("") or _c(*a, **k))
                _write(server.kind, place, name)
                assert len(calls) == 1, f"{used.__name__} wasn't used for {name}"

    found = [_as_texts(server, place, name) for place, name in (
        (url, "old"), (url, "new"), (url, "old again"), (other, "new"), (other, "old"), (other, "new again")
    )]  # fmt: skip
    assert len(found[0]) == 1 + len(STEPS)
    assert "🦊" in str(found[0][1]) or "\\ud83e" in str(found[0][1])
    for rows in found[1:]:
        assert rows == found[0]


def _write(kind: str, url: str, run_id: str) -> None:
    (loaded,) = load_recorders(read_record_to({"record_to": [{"kind": kind, "url": url, "store_raw": True}]}).entries, None)
    recorder: Any = loaded.plugin
    context = PluginContext(
        run_id=run_id, orchestration_path=Path("50 % ?/Zoë.yml"), dry_run=False, validate_only=False, runtime_config={}
    )
    recorder.on_run_start(state={"input": {"who": "Zoë %s", "n": [1, None]}}, context=context)
    for path, result in STEPS:
        recorder.on_effect_complete(state={}, context=context, effect_path=path, effect_result=result)
    recorder.on_run_failure(state={}, context=context, error="a 'wrong' %s ? 🦊")


def _as_texts(server: Server, url: str, run_id: str) -> list[tuple[Any, ...]]:
    rows = []
    for table, columns in COLUMNS.items():
        texts = ", ".join(AS_TEXT[server.kind].format(column) for column in columns.split())
        order = "id" if table == "effect_results" else "run_id"
        rows += server.ask(url, f"SELECT {texts} FROM {table} WHERE run_id = '{run_id}' ORDER BY {order}")
    return rows


def test_a_server_that_says_no_ends_no_run_and_the_password_stays_out(server: Server, tmp_path: Path) -> None:
    address = urlsplit(server.url)
    url = f"{address.scheme}://nobody:hunter2%40x@{address.hostname}:{address.port}/runs?{address.query}"
    result = _run(tmp_path, {"record_to": [{"kind": server.kind, "url": url}]})
    assert result.ok
    (failure, *_) = _failures(result)
    assert failure["hook"] == "on_run_start"
    assert "nobody" in failure["error"]
    assert "hunter2" not in json.dumps(result.state, default=str)
