"""Unit tests for the ``postgres`` tool plugin.

``psycopg`` is lazy-imported inside ``execute()``, so these tests inject a
fake ``psycopg`` module via ``sys.modules`` — no server and no real dep
needed. Everything that touches a live Postgres lives in
``tests/integration/test_postgres_tool_integration.py``.
"""

from __future__ import annotations

import datetime
import decimal
import json
import re
import sys
import types
import uuid
from pathlib import Path
from typing import Any

import pytest

from circuitry.cli.config import CircuitryConfig
from circuitry.cli.runtime_shim import RunRequest, run
from circuitry.core.output_limit import OutputLimit, output_limited_to
from circuitry.plugins import build_plugin
from circuitry.plugins.postgres import PostgresPlugin
from circuitry.python_libraries import how_to_add


class FakeColumn:
    def __init__(self, name: str) -> None:
        self.name = name


class FakeJsonb:
    """Stands in for ``psycopg.types.json.Jsonb`` — equality by wrapped value."""

    def __init__(self, obj: Any) -> None:
        self.obj = obj

    def __eq__(self, other: object) -> bool:
        return isinstance(other, FakeJsonb) and other.obj == self.obj

    def __repr__(self) -> str:
        return f"Jsonb({self.obj!r})"

    __hash__ = None  # type: ignore[assignment]


class FakeDbError(Exception):
    def __init__(self, message: str, sqlstate: str | None = None) -> None:
        super().__init__(message)
        self.sqlstate = sqlstate


class FakeCursor:
    def __init__(self, conn: FakeConnection, row_factory: Any = None) -> None:
        self.conn = conn
        self.row_factory = row_factory
        self.description: list[FakeColumn] | None = None
        self.rowcount = -1
        self._rows: list[dict[str, Any]] = []

    def __enter__(self) -> FakeCursor:
        return self

    def __exit__(self, *exc_info: object) -> None:
        return None

    def execute(self, sql: str, params: dict[str, Any] | None = None) -> None:
        self.conn.calls.append((sql, params))
        script = self.conn.db.script
        if not script:
            raise AssertionError(f"no scripted result for statement: {sql!r}")
        step = script.pop(0)
        if isinstance(step, BaseException):
            raise step
        rows, rowcount, columns = step
        self._rows = rows if rows is not None else []
        self.description = [FakeColumn(c) for c in columns] if columns is not None else None
        self.rowcount = rowcount

    def fetchall(self) -> list[dict[str, Any]]:
        return self._rows


class FakeTransaction:
    def __init__(self, conn: FakeConnection) -> None:
        self.conn = conn

    def __enter__(self) -> FakeTransaction:
        return self

    def __exit__(self, exc_type: object, exc: object, tb: object) -> None:
        if exc_type is None:
            self.conn.committed = True
        else:
            self.conn.rolled_back = True


class FakeConnection:
    def __init__(self, db: FakeDb, conninfo: str, kwargs: dict[str, Any]) -> None:
        self.db = db
        self.conninfo = conninfo
        self.kwargs = kwargs
        self.calls: list[tuple[str, dict[str, Any] | None]] = []
        self.closed = False
        self.read_only: bool | None = None
        self.committed = False
        self.rolled_back = False
        # A text without values is shown to the server before it is run.
        self.info = types.SimpleNamespace(encoding="utf-8")
        self.pgconn = types.SimpleNamespace(
            prepare=lambda _name, _text: types.SimpleNamespace(status="COMMAND_OK")
        )

    def transaction(self) -> FakeTransaction:
        return FakeTransaction(self)

    def cursor(self, row_factory: Any = None) -> FakeCursor:
        return FakeCursor(self, row_factory=row_factory)

    def close(self) -> None:
        self.closed = True


class FakeDb:
    """Per-test scripted connect/execute state, installed as the fake
    ``psycopg`` module's ``connect`` function."""

    def __init__(self) -> None:
        self.script: list[Any] = []
        self.connect_error: BaseException | None = None
        self.connections: list[FakeConnection] = []

    def connect(self, conninfo: str = "", **kwargs: Any) -> FakeConnection:
        if self.connect_error is not None:
            raise self.connect_error
        conn = FakeConnection(self, conninfo, kwargs)
        self.connections.append(conn)
        return conn


@pytest.fixture
def fake_db(monkeypatch: pytest.MonkeyPatch) -> FakeDb:
    db = FakeDb()
    module = types.ModuleType("psycopg")
    module.connect = db.connect  # type: ignore[attr-defined]
    module.Error = FakeDbError  # type: ignore[attr-defined]
    module.rows = types.SimpleNamespace(dict_row=object())  # type: ignore[attr-defined]
    module.pq = types.SimpleNamespace(  # type: ignore[attr-defined]
        ExecStatus=types.SimpleNamespace(FATAL_ERROR="FATAL_ERROR")
    )
    module.types = types.SimpleNamespace(  # type: ignore[attr-defined]
        json=types.SimpleNamespace(Jsonb=FakeJsonb)
    )
    monkeypatch.setitem(sys.modules, "psycopg", module)
    monkeypatch.delenv("DATABASE_URL", raising=False)
    return db


def _plugin(**overrides: Any) -> PostgresPlugin:
    return PostgresPlugin(host="db.internal", port=5432, dbname="app", sslmode="require", **overrides)


# --------------------------------------------------------------------------
# query / execute / transaction dispatch
# --------------------------------------------------------------------------


def test_query_returns_rows_and_binds_dict_and_list_params_as_jsonb(
    fake_db: FakeDb,
) -> None:
    fake_db.script = [([{"id": 1, "name": "ada"}], 1, ["id", "name"])]

    result = _plugin().execute(
        params={
            "mode": "query",
            "sql": "SELECT * FROM person WHERE tags = %(tags)s AND meta = %(meta)s",
            "params": {"tags": ["a", "b"], "meta": {"x": 1}, "plain": "ok"},
        }
    )

    assert result.ok is True
    assert result.value == [{"id": 1, "name": "ada"}]
    assert result.raw == {"mode": "query", "rowcount": 1, "columns": ["id", "name"]}

    conn = fake_db.connections[-1]
    _, bound = conn.calls[0]
    assert bound == {"tags": FakeJsonb(["a", "b"]), "meta": FakeJsonb({"x": 1}), "plain": "ok"}


def test_query_without_params_binds_nothing(fake_db: FakeDb) -> None:
    fake_db.script = [([], 0, None)]

    _plugin().execute(params={"mode": "query", "sql": "SELECT 1"})

    conn = fake_db.connections[-1]
    _, bound = conn.calls[0]
    assert bound == {}


def test_execute_mode_returns_rowcount_as_value(fake_db: FakeDb) -> None:
    fake_db.script = [(None, 3, None)]

    result = _plugin().execute(
        params={"mode": "execute", "sql": "UPDATE person SET active = true"}
    )

    assert result.ok is True
    assert result.value == 3
    assert result.raw == {"mode": "execute", "rowcount": 3, "columns": None}


def test_transaction_runs_every_statement_in_one_transaction_and_commits(
    fake_db: FakeDb,
) -> None:
    fake_db.script = [
        (None, 1, None),
        ([{"id": 1}], 1, ["id"]),
    ]

    result = _plugin().execute(
        params={
            "mode": "transaction",
            "statements": [
                {"sql": "INSERT INTO t (id) VALUES (%(id)s)", "params": {"id": 1}},
                {"sql": "SELECT id FROM t"},
            ],
        }
    )

    assert result.ok is True
    assert result.value == [[], [{"id": 1}]]
    assert result.raw == {"mode": "transaction", "rowcount": [1, 1], "columns": [None, ["id"]]}
    assert fake_db.connections[-1].committed is True
    assert fake_db.connections[-1].rolled_back is False


def test_transaction_rolls_back_on_its_second_statement(fake_db: FakeDb) -> None:
    fake_db.script = [
        (None, 1, None),
        FakeDbError("duplicate key value violates unique constraint", sqlstate="23505"),
    ]

    result = _plugin().execute(
        params={
            "mode": "transaction",
            "statements": [
                {"sql": "INSERT INTO t (id) VALUES (1)"},
                {"sql": "INSERT INTO t (id) VALUES (1)"},
            ],
        }
    )

    assert result.ok is False
    assert result.raw == {"mode": "transaction", "sqlstate": "23505", "retryable": False}
    assert "postgres transaction failed" in (result.stderr or "")
    conn = fake_db.connections[-1]
    assert conn.rolled_back is True
    assert conn.committed is False
    assert len(conn.calls) == 2  # never attempted a third statement
    assert conn.closed is True


# --------------------------------------------------------------------------
# Type conversion
# --------------------------------------------------------------------------


def test_its_rows_have_no_limit(fake_db: FakeDb) -> None:
    """As before. `sql`, its new name, has the one for a step."""
    fake_db.script = [([{"a": "x" * 1000}], 1, ["a"])]
    with output_limited_to(OutputLimit(0.0001)):
        result = _plugin().execute(params={"sql": "SELECT a FROM t"})
    assert result.value == [{"a": "x" * 1000}]


def test_row_values_are_converted_to_json_safe_types(fake_db: FakeDb) -> None:
    row_id = uuid.uuid4()
    fake_db.script = [
        (
            [
                {
                    "amount": decimal.Decimal("12.3456"),
                    "ts": datetime.datetime(2026, 1, 2, 3, 4, 5, tzinfo=datetime.timezone.utc),
                    "day": datetime.date(2026, 1, 2),
                    "id": row_id,
                    "payload": {"nested": [decimal.Decimal("1.50")]},
                    "raw": b"\x01\x02",
                }
            ],
            1,
            ["amount", "ts", "day", "id", "payload", "raw"],
        )
    ]

    result = _plugin().execute(params={"mode": "query", "sql": "SELECT * FROM t"})

    row = result.value[0]
    assert row["amount"] == "12.3456"  # exact string, never a rounded float
    assert row["ts"] == "2026-01-02T03:04:05+00:00"
    assert row["day"] == "2026-01-02"
    assert row["id"] == str(row_id)
    assert row["payload"] == {"nested": ["1.50"]}
    assert row["raw"] == "0102"
    json.dumps(result.value)  # must round-trip into run state


# --------------------------------------------------------------------------
# read_only
# --------------------------------------------------------------------------


def test_read_only_true_sets_the_connections_read_only_attribute(fake_db: FakeDb) -> None:
    fake_db.script = [([], 0, None)]

    _plugin().execute(params={"mode": "query", "sql": "SELECT 1", "read_only": True})

    assert fake_db.connections[-1].read_only is True


def test_read_only_defaults_to_false(fake_db: FakeDb) -> None:
    fake_db.script = [(None, 1, None)]

    _plugin().execute(params={"mode": "execute", "sql": "DELETE FROM t"})

    assert fake_db.connections[-1].read_only is False


# --------------------------------------------------------------------------
# Errors
# --------------------------------------------------------------------------


def test_connect_failure_is_ok_false_and_retryable_with_no_sqlstate(
    fake_db: FakeDb,
) -> None:
    fake_db.connect_error = FakeDbError("connection refused")

    result = _plugin().execute(params={"mode": "query", "sql": "SELECT 1"})

    assert result.ok is False
    assert result.value is None
    assert result.raw == {"mode": "query", "sqlstate": None, "retryable": True}
    assert "cannot connect" in (result.stderr or "")
    assert fake_db.connections == []


def test_statement_failure_is_ok_false_and_not_retryable_with_sqlstate(
    fake_db: FakeDb,
) -> None:
    fake_db.script = [FakeDbError("relation \"nope\" does not exist", sqlstate="42P01")]

    result = _plugin().execute(params={"mode": "query", "sql": "SELECT * FROM nope"})

    assert result.ok is False
    assert result.value is None
    assert result.raw == {"mode": "query", "sqlstate": "42P01", "retryable": False}
    assert "postgres query failed" in (result.stderr or "")
    assert fake_db.connections[-1].closed is True


def test_connection_closed_even_when_statement_fails(fake_db: FakeDb) -> None:
    fake_db.script = [FakeDbError("boom")]

    _plugin().execute(params={"mode": "query", "sql": "SELECT 1"})

    assert fake_db.connections[-1].closed is True


def test_connection_closed_on_success(fake_db: FakeDb) -> None:
    fake_db.script = [([], 0, None)]

    _plugin().execute(params={"mode": "query", "sql": "SELECT 1"})

    assert fake_db.connections[-1].closed is True


def test_missing_driver_is_actionable(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setitem(sys.modules, "psycopg", None)

    with pytest.raises(RuntimeError, match=re.escape(how_to_add("psycopg[binary]"))):
        _plugin().execute(params={"mode": "query", "sql": "SELECT 1"})


# --------------------------------------------------------------------------
# Argument validation
# --------------------------------------------------------------------------


def test_unknown_mode_rejected(fake_db: FakeDb) -> None:
    with pytest.raises(ValueError, match="unknown mode"):
        _plugin().execute(params={"mode": "drop", "sql": "SELECT 1"})
    assert fake_db.connections == []


@pytest.mark.parametrize(
    ("params", "match"),
    [
        ({"mode": "query"}, r"requires params\['sql'\]"),
        ({"mode": "execute"}, r"requires params\['sql'\]"),
        ({"mode": "query", "sql": "SELECT 1", "params": "nope"}, r"must be a dict"),
        ({"mode": "transaction"}, r"requires params\['statements'\]"),
        ({"mode": "transaction", "statements": []}, r"requires params\['statements'\]"),
        ({"mode": "transaction", "statements": ["not a dict"]}, r"must be an object"),
        ({"mode": "transaction", "statements": [{}]}, r"requires 'sql'"),
        (
            {"mode": "transaction", "statements": [{"sql": "SELECT 1", "params": "nope"}]},
            r"must be a dict",
        ),
    ],
)
def test_invalid_args_rejected_before_connecting(
    fake_db: FakeDb, params: dict[str, Any], match: str
) -> None:
    with pytest.raises(ValueError, match=match):
        _plugin().execute(params=params)
    assert fake_db.connections == []


# --------------------------------------------------------------------------
# DATABASE_URL / connection kwargs
# --------------------------------------------------------------------------


def test_database_url_env_is_passed_as_conninfo(
    fake_db: FakeDb, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setenv("DATABASE_URL", "postgresql://user:secret@db.example/app")
    fake_db.script = [([], 0, None)]

    PostgresPlugin().execute(params={"mode": "query", "sql": "SELECT 1"})

    assert fake_db.connections[-1].conninfo == "postgresql://user:secret@db.example/app"


def test_sslmode_is_always_passed_overriding_database_url(
    fake_db: FakeDb, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setenv("DATABASE_URL", "postgresql://user:secret@db.example/app?sslmode=disable")
    fake_db.script = [([], 0, None)]

    _plugin().execute(params={"mode": "query", "sql": "SELECT 1"})

    assert fake_db.connections[-1].kwargs["sslmode"] == "require"


def test_host_port_dbname_passed_only_when_configured(fake_db: FakeDb) -> None:
    fake_db.script = [([], 0, None)]

    PostgresPlugin().execute(params={"mode": "query", "sql": "SELECT 1"})

    kwargs = fake_db.connections[-1].kwargs
    assert "host" not in kwargs
    assert "port" not in kwargs
    assert "dbname" not in kwargs
    assert kwargs["sslmode"] == "require"


def test_connect_timeout_and_statement_timeout_become_driver_kwargs(fake_db: FakeDb) -> None:
    fake_db.script = [([], 0, None)]

    _plugin(connect_timeout_s=5, statement_timeout_ms=2500).execute(
        params={"mode": "query", "sql": "SELECT 1"}
    )

    kwargs = fake_db.connections[-1].kwargs
    assert kwargs["connect_timeout"] == 5
    assert kwargs["options"] == "-c statement_timeout=2500"


# --------------------------------------------------------------------------
# Registration / factory / sslmode guard
# --------------------------------------------------------------------------


def test_factory_builds_postgres_with_defaults() -> None:
    plugin = build_plugin(plugin_name="postgres", runtime={})
    assert plugin.name == "postgres"
    assert isinstance(plugin, PostgresPlugin)
    assert plugin.sslmode == "require"
    assert plugin.host is None


def test_factory_reads_connection_settings_from_runtime_config() -> None:
    plugin = build_plugin(
        plugin_name="postgres",
        runtime={
            "plugins": {
                "postgres": {
                    "host": "db.internal",
                    "port": 5433,
                    "dbname": "app",
                    "connect_timeout_s": 5,
                    "statement_timeout_ms": 2000,
                }
            }
        },
    )
    assert isinstance(plugin, PostgresPlugin)
    assert plugin.host == "db.internal"
    assert plugin.port == 5433
    assert plugin.dbname == "app"
    assert plugin.connect_timeout_s == 5
    assert plugin.statement_timeout_ms == 2000


def test_factory_rejects_insecure_sslmode_without_allow_insecure() -> None:
    with pytest.raises(ValueError, match="Insecure postgres sslmode"):
        build_plugin(
            plugin_name="postgres",
            runtime={"plugins": {"postgres": {"sslmode": "disable"}}},
        )


@pytest.mark.parametrize("sslmode", ["disable", "allow", "prefer"])
def test_factory_accepts_insecure_sslmode_with_allow_insecure(sslmode: str) -> None:
    plugin = build_plugin(
        plugin_name="postgres",
        runtime={
            "plugins": {"postgres": {"sslmode": sslmode, "allow_insecure": True}}
        },
    )
    assert isinstance(plugin, PostgresPlugin)
    assert plugin.sslmode == sslmode


def test_postgres_listed_in_extensions_and_allowlist_gating(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    from typer.testing import CliRunner

    from circuitry.cli.app import app

    config_path = tmp_path / "config.json"
    config_path.write_text(json.dumps({"enabled_tools": ["clock"]}), encoding="utf-8")
    runner = CliRunner()

    result = runner.invoke(app, ["list", "--extensions", "--json"])
    assert result.exit_code == 0
    payload = json.loads(result.stdout)
    tools = {entry["name"]: entry["status"] for entry in payload["tool_plugins"]}
    assert "postgres" in tools

    gated = runner.invoke(
        app, ["list", "--extensions", "--json", "--config", str(config_path)]
    )
    assert gated.exit_code == 0
    gated_tools = {
        entry["name"]: entry["status"] for entry in json.loads(gated.stdout)["tool_plugins"]
    }
    assert gated_tools["postgres"] == "disabled (not in allowlist)"


# --------------------------------------------------------------------------
# check()
# --------------------------------------------------------------------------


def test_check_reports_missing_library_and_host(monkeypatch: pytest.MonkeyPatch) -> None:
    import importlib.util

    real_find_spec = importlib.util.find_spec

    def fake_find_spec(name: str, *args: Any, **kwargs: Any) -> Any:
        if name == "psycopg":
            return None
        return real_find_spec(name, *args, **kwargs)

    monkeypatch.setattr(importlib.util, "find_spec", fake_find_spec)
    monkeypatch.delitem(sys.modules, "psycopg", raising=False)

    # Port 1 is reserved and never listening — a deterministic unreachable host.
    result = PostgresPlugin(host="127.0.0.1", port=1).check()

    assert result.ok is False
    assert "library:psycopg" in result.missing
    assert "host:127.0.0.1:1" in result.missing


@pytest.fixture
def host_reachable_calls(monkeypatch: pytest.MonkeyPatch) -> list[tuple[str, int]]:
    """Forces the driver to read as present and records every
    ``(host, port)`` ``check()`` probes, instead of actually dialing it."""
    import circuitry.plugins.postgres as postgres_module

    monkeypatch.setattr(postgres_module, "_driver_available", lambda: True)
    calls: list[tuple[str, int]] = []
    monkeypatch.setattr(
        postgres_module,
        "_host_reachable",
        lambda host, port, **kwargs: calls.append((host, port)) or True,
    )
    monkeypatch.delenv("DATABASE_URL", raising=False)
    monkeypatch.delenv("PGHOST", raising=False)
    monkeypatch.delenv("PGPORT", raising=False)
    return calls


def test_check_probes_localhost_5432_by_default(
    host_reachable_calls: list[tuple[str, int]],
) -> None:
    assert PostgresPlugin().check().ok is True
    assert host_reachable_calls == [("localhost", 5432)]


def test_check_probes_pghost_pgport_over_the_default(
    host_reachable_calls: list[tuple[str, int]], monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setenv("PGHOST", "pg.env")
    monkeypatch.setenv("PGPORT", "2222")

    assert PostgresPlugin().check().ok is True
    assert host_reachable_calls == [("pg.env", 2222)]


def test_check_probes_database_url_over_pghost_pgport(
    host_reachable_calls: list[tuple[str, int]], monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setenv("PGHOST", "pg.env")
    monkeypatch.setenv("PGPORT", "2222")
    monkeypatch.setenv("DATABASE_URL", "postgresql://admin:sekrit-pw@dsn.example:1111/app")

    assert PostgresPlugin().check().ok is True
    assert host_reachable_calls == [("dsn.example", 1111)]


def test_check_probes_config_host_port_over_database_url(
    host_reachable_calls: list[tuple[str, int]], monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setenv("DATABASE_URL", "postgresql://admin:sekrit-pw@dsn.example:1111/app")

    assert PostgresPlugin(host="cfg.host", port=3333).check().ok is True
    assert host_reachable_calls == [("cfg.host", 3333)]


def test_check_probes_the_first_host_of_a_multi_host_database_url(
    host_reachable_calls: list[tuple[str, int]], monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setenv(
        "DATABASE_URL", "postgresql://admin:sekrit-pw@host1:1111,host2:2222/app"
    )

    assert PostgresPlugin().check().ok is True
    assert host_reachable_calls == [("host1", 1111)]


def test_check_does_not_tcp_probe_a_unix_socket_host(
    host_reachable_calls: list[tuple[str, int]], monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setenv("DATABASE_URL", "postgresql://%2Fvar%2Frun%2Fpostgresql:5432/app")

    result = PostgresPlugin().check()

    assert result.ok is True
    assert host_reachable_calls == []  # never TCP-probed, and never counted missing


def test_check_message_reports_the_unreachable_host_not_the_driver_hint(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    import circuitry.plugins.postgres as postgres_module

    monkeypatch.setattr(postgres_module, "_driver_available", lambda: True)
    monkeypatch.setattr(postgres_module, "_host_reachable", lambda host, port, **kwargs: False)
    monkeypatch.setenv("DATABASE_URL", "postgresql://admin:sekrit-pw@db.example:5433/app")

    result = PostgresPlugin().check()

    assert result.ok is False
    assert result.missing == ["host:db.example:5433"]
    assert result.message == "db.example:5433 is not accepting connections"
    assert "Install" not in (result.message or "")


def test_check_never_leaks_a_database_url_password_into_the_result(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    import circuitry.plugins.postgres as postgres_module

    monkeypatch.setattr(postgres_module, "_driver_available", lambda: True)
    monkeypatch.setattr(postgres_module, "_host_reachable", lambda host, port, **kwargs: False)
    monkeypatch.setenv("DATABASE_URL", "postgresql://admin:sekrit-pw@db.example:5433/app")

    result = PostgresPlugin().check()

    serialized = json.dumps(
        {"ok": result.ok, "missing": result.missing, "message": result.message}
    )
    assert "sekrit-pw" not in serialized
    assert "admin" not in serialized


def test_check_driver_missing_message_and_fallback_dsn_parsing(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """With the driver absent, ``DATABASE_URL`` is parsed by the
    ``urlsplit`` fallback instead of ``psycopg.conninfo`` -- the message
    names the unreachable endpoint, not the DSN or its credentials, and
    still carries the driver hint."""
    import importlib.util

    real_find_spec = importlib.util.find_spec

    def fake_find_spec(name: str, *args: Any, **kwargs: Any) -> Any:
        if name == "psycopg":
            return None
        return real_find_spec(name, *args, **kwargs)

    monkeypatch.setattr(importlib.util, "find_spec", fake_find_spec)
    monkeypatch.setitem(sys.modules, "psycopg", None)
    # Port 1 is reserved and never listening -- a deterministic unreachable host.
    monkeypatch.setenv("DATABASE_URL", "postgresql://admin:sekrit-pw@127.0.0.1:1/app")

    result = PostgresPlugin().check()

    assert result.ok is False
    assert result.missing == ["library:psycopg", "host:127.0.0.1:1"]
    assert result.message == (
        f"{how_to_add('psycopg[binary]')}; 127.0.0.1:1 is not accepting connections"
    )
    assert "sekrit-pw" not in result.message
    assert "admin" not in result.message


# --------------------------------------------------------------------------
# Credential redaction + end-to-end run recording
# --------------------------------------------------------------------------


_ORCH = """
effects:
  - type: tool
    name: upsert_row
    provider: postgres
    params:
      mode: execute
      sql: "INSERT INTO t (id) VALUES (%(id)s)"
      params:
        id: 1
""".strip() + "\n"


def _run_orchestration(tmp_path: Path, cfg: CircuitryConfig) -> Any:
    orch_path = tmp_path / "postgres.yml"
    orch_path.write_text(_ORCH, encoding="utf-8")
    return run(
        RunRequest(
            orchestration_path=orch_path,
            state_path=None,
            out_path=None,
            dry_run=False,
            validate_only=False,
            config=cfg,
            skip_preflight=True,
        )
    )


def test_credentials_never_reach_effective_settings_or_state(
    fake_db: FakeDb, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    secret = "sekrit-password-value"
    monkeypatch.setenv("PGPASSWORD", secret)
    fake_db.script = [(None, 1, None)]

    cfg = CircuitryConfig(
        runtime={"plugins": {"postgres": {"host": "db.internal", "dbname": "app"}}}
    )
    result = _run_orchestration(tmp_path, cfg)

    assert result.ok is True
    serialized = json.dumps(result.state, default=str)
    assert secret not in serialized
    assert "PGPASSWORD" not in serialized

    settings = result.state["runtime"]["effective_settings"]["runtime"]["plugins"]["postgres"]
    assert settings == {"host": "db.internal", "dbname": "app"}


def test_failed_statement_records_run_not_ok(fake_db: FakeDb, tmp_path: Path) -> None:
    fake_db.script = [FakeDbError("boom", sqlstate="XX000")]

    result = _run_orchestration(tmp_path, CircuitryConfig())

    assert result.ok is False
    meta = result.state["prime"]["upsert_row"]["meta"]
    assert "postgres execute failed" in meta["error"]
    assert meta["raw"]["sqlstate"] == "XX000"
