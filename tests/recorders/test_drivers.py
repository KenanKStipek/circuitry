"""Which library writes the runs down, where a database has an old one and a new one (#1338)."""

from __future__ import annotations

import json
import sys
from pathlib import Path
from types import SimpleNamespace
from typing import Any
from unittest.mock import MagicMock

import pytest

from circuitry.cli.config import CircuitryConfig
from circuitry.cli.runtime_shim import RunRequest, RunResult, run
from circuitry.python_libraries import how_to_add
from circuitry.recorders.record_to import check_recorder, load_recorders, read_record_to
from circuitry.runtime_plugins import mssql

URLS = {
    "postgres": "postgresql://u:SECRET_4@db/runs",
    "cockroachdb": "postgresql://u:SECRET_4@db/runs",
    "mssql": "mssql://u:SECRET_4@db/runs",
}
LIBRARIES = {
    "postgres": ("psycopg", "psycopg2", "psycopg[binary]"),
    "cockroachdb": ("psycopg", "psycopg2", "psycopg[binary]"),
    "mssql": ("mssql_python", "pyodbc", "mssql-python"),
}
DOCUMENT = "effects:\n  - {name: a, type: yield, template: hi}\n"
EVERY_KIND = pytest.mark.parametrize("kind", sorted(URLS))


class NotReadable(Exception):
    """What ``mssql-python`` says of an address."""


@pytest.fixture
def libraries(monkeypatch: pytest.MonkeyPatch) -> dict[str, MagicMock]:
    """Stand-ins for all four; a test takes out those that aren't there."""
    found = {}
    for name in ("psycopg", "psycopg2", "mssql_python", "pyodbc"):
        found[name] = MagicMock(name=name)
        monkeypatch.setitem(sys.modules, name, found[name])
    found["pyodbc"].drivers.return_value = ["ODBC Driver 18 for SQL Server"]
    found["mssql_python"].ConnectionStringParseError = NotReadable
    return found


def _run(tmp_path: Path, record_to: list[Any], document: str = DOCUMENT) -> RunResult:
    path = tmp_path / "doc.yml"
    path.write_text(document, encoding="utf-8")
    config = CircuitryConfig.from_dict({"runtime": {"record_to": record_to}})
    return run(
        RunRequest(
            orchestration_path=path, state_path=None, out_path=None, dry_run=False,
            validate_only=False, verbose=False, config=config,
        )
    )  # fmt: skip


def _events(result: RunResult) -> list[dict[str, Any]]:
    return [it for it in result.state["runtime"]["plugins"]["events"] if it["hook"] != "load"]


def _check(kind: str) -> Any:
    (entry,) = read_record_to({"record_to": [{"kind": kind, "url": URLS[kind]}]}).entries
    return check_recorder(entry, {})


@EVERY_KIND
@pytest.mark.parametrize("has_old", [True, False])
def test_the_new_library_is_used_without_a_word(
    kind: str, has_old: bool, libraries: dict[str, MagicMock], tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    new, old, _ = LIBRARIES[kind]
    if not has_old:
        monkeypatch.setitem(sys.modules, old, None)
    result = _run(tmp_path, [{"kind": kind, "url": URLS[kind]}])
    assert result.ok
    assert all(event["ok"] for event in _events(result)), _events(result)
    libraries[new].connect.assert_called_once()
    libraries[old].connect.assert_not_called()
    assert "later version" not in "".join(result.warnings)
    assert (_check(kind).ok, _check(kind).message) == (True, None)


@EVERY_KIND
def test_the_old_library_alone_goes_on_working_and_a_run_says_so_once(
    kind: str, libraries: dict[str, MagicMock], tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    new, old, package = LIBRARIES[kind]
    monkeypatch.setitem(sys.modules, new, None)
    other = URLS[kind].replace("/runs", "/others")
    result = _run(tmp_path, [{"kind": kind, "url": URLS[kind]}, {"kind": kind, "url": other}])
    assert result.ok
    assert all(event["ok"] for event in _events(result)), _events(result)
    assert libraries[old].connect.call_count == 2
    said = [it for it in result.warnings if "later version" in it]
    assert said == [
        (
            f"Your runs are written down with the library {old}, which a later version of cof won't use "
            f"any more. {package} takes its place. {how_to_add(package)}"
        )
    ]
    assert _check(kind).ok
    assert _check(kind).message == said[0]


def test_a_run_that_fails_before_its_first_step_says_it_once_too(
    libraries: dict[str, MagicMock], tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setitem(sys.modules, "psycopg", None)
    for document in ("effects: [", "effects:\n  - {name: a, type: nix}\n"):
        libraries["psycopg2"].reset_mock()
        result = _run(tmp_path, [{"kind": "postgres", "url": URLS["postgres"]}], document)
        assert not result.ok
        libraries["psycopg2"].connect.assert_called_once()
        assert len([it for it in result.warnings if "later version" in it]) == 1


@EVERY_KIND
def test_without_any_library_only_the_new_one_is_named(
    kind: str, libraries: dict[str, MagicMock], tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    new, old, package = LIBRARIES[kind]
    for name in (new, old):
        monkeypatch.setitem(sys.modules, name, None)
    ready = _check(kind)
    assert (ready.ok, ready.missing) == (False, [f"library:{package}"])
    assert ready.message == how_to_add(package)

    (loaded,) = load_recorders(read_record_to({"record_to": [{"kind": kind, "url": URLS[kind]}]}).entries, None)
    with pytest.raises(RuntimeError) as raised:
        loaded.plugin._open_connection({"url": URLS[kind]})  # type: ignore[union-attr]
    assert str(raised.value) == f"{kind}: it needs the library {package}. {how_to_add(package)}"
    assert old not in str(raised.value)
    result = _run(tmp_path, [{"kind": kind, "url": URLS[kind]}])
    assert not result.ok
    assert package in str(result.error)
    assert "SECRET_4" not in json.dumps([result.state, result.error, result.warnings], default=str)


def test_a_new_library_that_cannot_be_loaded_is_as_if_it_were_not_there(
    libraries: dict[str, MagicMock], tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """``psycopg`` alone, without ``[binary]``, finds no libpq on most computers."""
    monkeypatch.delitem(sys.modules, "psycopg")
    (tmp_path / "psycopg.py").write_text("raise ImportError('no pq wrapper available')\n", encoding="utf-8")
    monkeypatch.syspath_prepend(tmp_path)
    result = _run(tmp_path, [{"kind": "postgres", "url": URLS["postgres"]}])
    libraries["psycopg2"].connect.assert_called_once()
    assert "psycopg[binary]" in "".join(result.warnings)


def test_psycopg_prepares_nothing_as_a_pooler_could_not_follow(
    libraries: dict[str, MagicMock], tmp_path: Path
) -> None:
    _run(tmp_path, [{"kind": "postgres", "url": URLS["postgres"]}])
    libraries["psycopg"].connect.assert_called_once_with(URLS["postgres"], prepare_threshold=None)


@pytest.mark.parametrize(
    "url",
    [
        # The tool refuses each of them, or asks for `allow_insecure`.
        "postgresql://u:x@db/runs?sslmode=disable",
        "postgresql://u:x@db/a@b",
        "host=@abstract dbname=runs",
        "",
    ],
)
def test_an_address_of_postgres_that_worked_goes_on_working(
    url: str, libraries: dict[str, MagicMock], tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    for name in ("DATABASE_URL", "CIRCUITRY_POSTGRES_DSN"):
        monkeypatch.delenv(name, raising=False)
    _run(tmp_path, [{"kind": "postgres", **({"url": url} if url else {})}])
    libraries["psycopg"].connect.assert_called_once_with(url, prepare_threshold=None)


def _mssql(url: str) -> Any:
    recorder = mssql.plugin()
    recorder._open_connection({"url": url})
    return recorder


@pytest.mark.parametrize(
    ("url", "given"),
    [
        (
            "mssql://sa:p%7Dw@db:1433/runs?TrustServerCertificate=yes",
            "server={db,1433};database={runs};uid={sa};pwd={p}}w};trustservercertificate={yes};",
        ),
        # Without a port, a server with a name of its own says it itself.
        ("sqlserver://db\\runs/d", "server={db\\runs};database={d};"),
        # Of the old library.
        ("mssql://db/runs?driver=ODBC+Driver+18+for+SQL+Server", "server={db};database={runs};"),
        (
            "Driver={ODBC Driver 18 for SQL Server};Server=tcp:db,1;PWD={a;}}b};UID=;Trusted_Connection=yes",
            "server={tcp:db,1};pwd={a;}}b};trusted_connection={yes};",
        ),
        # As the tool reads it; of two with the same name, ODBC takes the first.
        ("Data Source=db;User ID=me;Password=pw;UID=other", "server={db};uid={me};pwd={pw};"),
    ],
)
def test_an_address_of_sql_server_as_the_new_library_takes_it(
    url: str, given: str, libraries: dict[str, MagicMock]
) -> None:
    recorder = _mssql(url)
    libraries["mssql_python"].connect.assert_called_once_with(given)
    libraries["pyodbc"].connect.assert_not_called()
    assert recorder.notice is None


def test_an_address_of_sql_server_as_the_old_library_takes_it(
    libraries: dict[str, MagicMock], monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setitem(sys.modules, "mssql_python", None)
    given: list[str] = []
    drivers = ["ODBC Driver 9 for SQL Server", "ODBC Driver 18 for SQL Server", "SQLite3"]
    monkeypatch.setitem(sys.modules, "pyodbc", SimpleNamespace(connect=given.append, drivers=lambda: drivers))
    _mssql("mssql://sa:p%7Dw@db:1433/runs?TrustServerCertificate=yes")
    _mssql("Driver=x;Server=db;PWD=pw")
    assert given == [
        ("Driver={ODBC Driver 18 for SQL Server};Server={db,1433};Database={runs};UID={sa};PWD={p}}w};"
        "TrustServerCertificate={yes}"),
        "Driver=x;Server=db;PWD=pw",
    ]
    drivers.clear()
    with pytest.raises(RuntimeError, match="ODBC driver for SQL Server isn't on this computer"):
        _mssql("mssql://db/runs")


def test_an_address_that_only_the_old_library_can_read_stays_with_it(libraries: dict[str, MagicMock]) -> None:
    libraries["mssql_python"].connect.side_effect = NotReadable("Unknown keyword 'dsn' is not recognized")
    recorder = _mssql("DSN=runs;PWD=SECRET_4")
    libraries["pyodbc"].connect.assert_called_once_with("DSN=runs;PWD=SECRET_4")
    assert recorder.notice == (
        "mssql: the address has a setting in it that mssql-python doesn't know. So this run is written down "
        "with the library pyodbc, which a later version of cof won't use any more. Write it like "
        "mssql://user:password@host:1433/database."
    )


@pytest.mark.parametrize("url", ["DSN=runs", "Server=db;PWD=piece;rest=1", "mssql://db/runs?a=b"])
def test_an_address_that_no_library_can_use_says_how_to_write_it(
    url: str, libraries: dict[str, MagicMock], monkeypatch: pytest.MonkeyPatch
) -> None:
    """Without the words of the library: they name what it doesn't know, and after a `;` in a
    password that is the rest of it."""
    libraries["mssql_python"].connect.side_effect = NotReadable("Unknown keyword 'rest' is not recognized")
    libraries["pyodbc"].drivers.return_value = []
    if "Server=" in url or "DSN" in url:
        monkeypatch.setitem(sys.modules, "pyodbc", None)
    with pytest.raises(RuntimeError) as failed:
        _mssql(url)
    assert str(failed.value) == (
        "mssql: the address has a setting in it that mssql-python doesn't know. "
        "Write it like mssql://user:password@host:1433/database."
    )
    assert failed.value.__suppress_context__


@EVERY_KIND
def test_nothing_is_said_of_a_library_that_has_written_nothing(
    kind: str, libraries: dict[str, MagicMock], tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    new, old, _ = LIBRARIES[kind]
    monkeypatch.setitem(sys.modules, new, None)
    libraries[old].connect.side_effect = OSError("nobody answers")
    result = _run(tmp_path, [{"kind": kind, "url": URLS[kind]}])
    assert not all(event["ok"] for event in _events(result))
    assert "later version" not in "".join(result.warnings)


@pytest.mark.parametrize(
    ("url", "drivers", "used"),
    [
        ("mssql://db/runs", ["ODBC Driver 17 for SQL Server"], "pyodbc"),
        ("mssql://db/runs", ["ODBC Driver 17 for SQL Server", "ODBC Driver 18 for SQL Server"], "mssql_python"),
        ("mssql://db/runs", [], "mssql_python"),
        ("mssql://db/runs?Encrypt=no", ["ODBC Driver 17 for SQL Server"], "mssql_python"),
        ("Driver={ODBC Driver 17 for SQL Server};Server=db", ["ODBC Driver 18 for SQL Server"], "pyodbc"),
        ("Driver={SQL Server};Server=db", [], "pyodbc"),
        ("Driver={SQL Server};Server=db;Encrypt=yes", [], "mssql_python"),
        ("Server=db", ["ODBC Driver 17 for SQL Server"], "mssql_python"),
    ],
)
def test_a_server_that_was_reached_without_encryption_still_is(
    url: str, drivers: list[str], used: str, libraries: dict[str, MagicMock]
) -> None:
    libraries["pyodbc"].drivers.return_value = drivers
    recorder = _mssql(url)
    assert [name for name in ("mssql_python", "pyodbc") if libraries[name].connect.called] == [used]
    assert ("Put `Encrypt` into the address" in (recorder.notice or "")) == (used == "pyodbc")
