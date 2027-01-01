"""Live Postgres round-trip for the ``postgres`` tool plugin.

Opt-in: set ``CIRCUITRY_RUN_INTEGRATION=1`` and point the standard libpq
env vars (``PGHOST``/``PGPORT``/``PGUSER``/``PGPASSWORD``/``PGDATABASE``) —
or ``DATABASE_URL`` — at a disposable Postgres. Credentials come from the
same env vars the plugin uses in production; there is no test-only DSN
variable, unlike ``tests/integration/test_postgres_persistence_integration.
py``, since this plugin never accepts one as config in the first place.

Local server:

    docker run --rm -p 55432:5432 -e POSTGRES_PASSWORD=postgres postgres:16
    export CIRCUITRY_RUN_INTEGRATION=1
    export PGHOST=127.0.0.1 PGPORT=55432 PGUSER=postgres PGPASSWORD=postgres PGDATABASE=postgres
    pip install "psycopg[binary]"
    pytest -m integration tests/integration/test_postgres_tool_integration.py -q

In CI this runs against a Postgres 16 service container; see
``docs/plugins/postgres.md`` and
``.github/workflows/sql-tool-integration.yml``.
"""

from __future__ import annotations

import decimal
import importlib.util
import os
import uuid
from typing import Any

import pytest

from circuitry.plugins.postgres import PostgresPlugin

if os.getenv("CIRCUITRY_RUN_INTEGRATION") != "1":
    pytest.skip(
        "Integration tests disabled. Set CIRCUITRY_RUN_INTEGRATION=1 to enable.",
        allow_module_level=True,
    )

if importlib.util.find_spec("psycopg") is None:
    pytest.skip(
        'psycopg not installed. `pip install "psycopg[binary]"`.',
        allow_module_level=True,
    )

pytestmark = pytest.mark.integration

_HOST = os.getenv("PGHOST", "127.0.0.1")
_PORT = int(os.getenv("PGPORT", "55432"))
_DBNAME = os.getenv("PGDATABASE", "postgres")


@pytest.fixture
def plugin() -> PostgresPlugin:
    instance = PostgresPlugin(host=_HOST, port=_PORT, dbname=_DBNAME, sslmode="disable")
    result = instance.check()
    if not result.ok:
        pytest.skip(f"Postgres not ready: {', '.join(result.missing)}")
    return instance


@pytest.fixture
def table(plugin: PostgresPlugin) -> str:
    """A fresh table per test so runs don't collide on a shared server."""
    name = f"circuitry_pg_tool_test_{uuid.uuid4().hex[:8]}"
    plugin.execute(
        params={
            "mode": "execute",
            "sql": (
                f"CREATE TABLE {name} "
                "(id int PRIMARY KEY, name text, meta jsonb, amount numeric(12,4))"
            ),
        }
    )
    yield name
    plugin.execute(params={"mode": "execute", "sql": f"DROP TABLE IF EXISTS {name}"})


def test_execute_insert_then_query_round_trips_jsonb_and_numeric(
    plugin: PostgresPlugin, table: str
) -> None:
    inserted = plugin.execute(
        params={
            "mode": "execute",
            "sql": f"INSERT INTO {table} (id, name, meta, amount) "
            "VALUES (%(id)s, %(name)s, %(meta)s, %(amount)s)",
            "params": {
                "id": 1,
                "name": "ada",
                "meta": {"tags": ["a", "b"], "score": 1},
                "amount": "19.995",
            },
        }
    )
    assert inserted.ok is True
    assert inserted.value == 1

    selected = plugin.execute(params={"mode": "query", "sql": f"SELECT * FROM {table}"})
    assert selected.ok is True
    row = selected.value[0]
    assert row["name"] == "ada"
    assert row["meta"] == {"tags": ["a", "b"], "score": 1}
    assert row["amount"] == "19.9950"  # exact string, never a rounded float
    assert decimal.Decimal(row["amount"]) == decimal.Decimal("19.995")
    assert selected.raw["columns"] == ["id", "name", "meta", "amount"]


def test_on_conflict_upsert_then_journal_insert_in_one_transaction(
    plugin: PostgresPlugin, table: str
) -> None:
    journal = f"{table}_journal"
    plugin.execute(
        params={
            "mode": "execute",
            "sql": f"CREATE TABLE {journal} (id serial PRIMARY KEY, book text, event text)",
        }
    )
    try:
        result = plugin.execute(
            params={
                "mode": "transaction",
                "statements": [
                    {
                        "sql": f"INSERT INTO {table} (id, name, amount) "
                        "VALUES (%(id)s, %(name)s, %(amount)s) "
                        "ON CONFLICT (id) DO UPDATE SET name = EXCLUDED.name",
                        "params": {"id": 1, "name": "ada", "amount": "1.00"},
                    },
                    {
                        "sql": f"INSERT INTO {journal} (book, event) VALUES (%(book)s, %(event)s)",
                        "params": {"book": "trend", "event": "armed"},
                    },
                ],
            }
        )
        assert result.ok is True
        assert result.value == [[], []]
        assert result.raw["rowcount"] == [1, 1]

        # Re-running the same upsert hits the ON CONFLICT branch, not a
        # duplicate-key failure.
        again = plugin.execute(
            params={
                "mode": "transaction",
                "statements": [
                    {
                        "sql": f"INSERT INTO {table} (id, name, amount) "
                        "VALUES (%(id)s, %(name)s, %(amount)s) "
                        "ON CONFLICT (id) DO UPDATE SET name = EXCLUDED.name",
                        "params": {"id": 1, "name": "grace", "amount": "1.00"},
                    },
                ],
            }
        )
        assert again.ok is True

        read_back = plugin.execute(
            params={"mode": "query", "sql": f"SELECT name FROM {table} WHERE id = 1"}
        )
        assert read_back.value == [{"name": "grace"}]
    finally:
        plugin.execute(params={"mode": "execute", "sql": f"DROP TABLE IF EXISTS {journal}"})


def test_transaction_rolls_back_entirely_on_its_second_statement(
    plugin: PostgresPlugin, table: str
) -> None:
    plugin.execute(
        params={
            "mode": "execute",
            "sql": f"INSERT INTO {table} (id, name) VALUES (1, 'ada')",
        }
    )

    result = plugin.execute(
        params={
            "mode": "transaction",
            "statements": [
                {"sql": f"INSERT INTO {table} (id, name) VALUES (2, 'grace')"},
                # id=1 already exists -- this statement fails, rolling back
                # the id=2 insert above it in the same transaction too.
                {"sql": f"INSERT INTO {table} (id, name) VALUES (1, 'duplicate')"},
            ],
        }
    )

    assert result.ok is False
    assert result.raw["sqlstate"] == "23505"
    assert result.raw["retryable"] is False

    remaining = plugin.execute(params={"mode": "query", "sql": f"SELECT id FROM {table}"})
    assert remaining.value == [{"id": 1}]  # the id=2 insert did not survive


def test_read_only_rejects_a_write(plugin: PostgresPlugin, table: str) -> None:
    result = plugin.execute(
        params={
            "mode": "execute",
            # It begins with a word that asks, so the database has to refuse it.
            "sql": f"WITH a AS (INSERT INTO {table} (id, name) VALUES (1, 'ada') RETURNING id) SELECT * FROM a",
            "read_only": True,
        }
    )

    assert result.ok is False
    assert result.raw["sqlstate"] == "25006"  # read_only_sql_transaction
    assert "read-only" in (result.stderr or "")


@pytest.mark.parametrize(
    ("values", "beside"),
    [({}, ""), ({"params": {"x": 1}}, ""), ({"params": {"x": 1}}, "%%(x)s")],
    ids=["no values", "a value that isn't in the text", "a value that only seems to be"],
)
def test_a_commit_in_the_middle_doesnt_end_read_only(
    plugin: PostgresPlugin, table: str, values: dict[str, Any], beside: str
) -> None:
    """Until 0.5.0 a text without values went to the server as it was: the COMMIT
    ended the transaction that only reads, and the table was made."""
    hole = f"{table}_hole"
    with pytest.raises(ValueError, match="several statements in one `sql`"):
        plugin.execute(
            params={"sql": f"SELECT 1; COMMIT; CREATE TABLE {hole} (a int)", "read_only": True}
        )
    # Where the tool takes it for one statement, the server itself doesn't: here
    # a setting changes what a backslash is, and so where the text ends.
    result = plugin.execute(
        params={
            "mode": "transaction",
            "statements": [
                {"sql": "SELECT set_config('standard_conforming_strings', 'off', true)"},
                {"sql": f"SELECT 'a\\'' ; COMMIT; CREATE TABLE {hole} (a int); --{beside}'", **values},
            ],
            "read_only": True,
        }
    )
    assert result.ok is False
    assert "multiple commands" in (result.stderr or "")
    there = plugin.execute(params={"sql": f"SELECT to_regclass('{hole}') AS hole"})
    assert there.value == [{"hole": None}]


def test_statement_syntax_error_is_actionable_and_not_retryable(
    plugin: PostgresPlugin,
) -> None:
    result = plugin.execute(params={"mode": "query", "sql": "SELEC 1"})

    assert result.ok is False
    assert result.raw["retryable"] is False
    assert "postgres query failed" in (result.stderr or "")


def test_connection_refused_is_retryable() -> None:
    unreachable = PostgresPlugin(
        host="127.0.0.1", port=1, sslmode="disable", connect_timeout_s=2
    )

    result = unreachable.execute(params={"mode": "query", "sql": "SELECT 1"})

    assert result.ok is False
    assert result.raw["retryable"] is True
    assert result.raw["sqlstate"] is None
    assert "cannot connect" in (result.stderr or "")


def test_check_is_ready_from_database_url_alone(monkeypatch: pytest.MonkeyPatch) -> None:
    """#853: a deployment that keeps credentials in ``DATABASE_URL`` only
    (no ``host``/``port`` config) must pass preflight against the real
    database it would actually connect to, not ``localhost:5432``."""
    database_url = os.getenv("DATABASE_URL")
    if not database_url:
        password = os.getenv("PGPASSWORD", "")
        user = os.getenv("PGUSER", "postgres")
        auth = f"{user}:{password}@" if password else f"{user}@"
        database_url = f"postgresql://{auth}{_HOST}:{_PORT}/{_DBNAME}"
    monkeypatch.setenv("DATABASE_URL", database_url)
    monkeypatch.delenv("PGHOST", raising=False)
    monkeypatch.delenv("PGPORT", raising=False)

    result = PostgresPlugin().check()

    assert result.ok is True
    assert result.missing == []
