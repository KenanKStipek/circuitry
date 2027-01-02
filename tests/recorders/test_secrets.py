"""Nobody sees a password, a key or an address with a login of a recorder (#1327)."""

from __future__ import annotations

import json
import logging
import sys
from pathlib import Path
from typing import Any
from unittest.mock import MagicMock
from urllib.parse import quote

import pytest
from typer.testing import CliRunner

from circuitry.cli.app import app
from circuitry.cli.config import CircuitryConfig
from circuitry.cli.config_trust import flatten_settings, host_sensitive_reason
from circuitry.cli.redaction import redact
from circuitry.cli.runtime_shim import RunRequest, RunResult, run, validate
from circuitry.recorders.address import (
    Address,
    has_password,
    read_address,
    secrets_in,
    without_login,
)
from circuitry.recorders.kinds import KINDS, RecorderKind, Setting
from circuitry.recorders.record_to import read_record_to

PASSWORD = "pw#7/x@y"
DOCUMENT = "effects:\n  - {name: say, type: yield, template: hi}\n"
WITH_A_LOGIN = [
    (kind, setting) for kind in KINDS.values() for setting in kind.settings if "password@" in setting.example
]
IN_PAIRS = {
    "postgres": "host=db password={0}",
    "cockroachdb": "host=db password={0}",
    "mssql": "Driver=x;Server=db;PWD={0}",
    "azure_blob": "AccountName=n;AccountKey={0}",
}


def _run(tmp_path: Path, runtime: dict[str, Any], **more: Any) -> RunResult:
    document = tmp_path / "doc.yml"
    document.write_text(DOCUMENT, encoding="utf-8")
    config = CircuitryConfig.from_dict({"runtime": runtime, **more})
    return run(
        RunRequest(
            orchestration_path=document, state_path=None, out_path=None, dry_run=False,
            validate_only=False, verbose=False, config=config, skip_preflight=True,
        )
    )


def _with_password(setting: Setting, password: str) -> str:
    return setting.example.replace("password@", f"{password}@")


@pytest.mark.parametrize(("kind", "setting"), WITH_A_LOGIN, ids=lambda it: it.name)
def test_an_address_that_cannot_be_read_is_not_in_the_message(kind: RecorderKind, setting: Setting) -> None:
    wrong = [
        _with_password(setting, PASSWORD),
        _with_password(setting, "hunter2").replace("host", "host:port"),
        _with_password(setting, "hunter2").partition("://")[2],
        _with_password(setting, "hunter2").replace("://", ":/"),
        "ftp" + _with_password(setting, "hunter2"),
    ]
    for address in wrong:
        found = read_record_to({"record_to": [{"kind": kind.name, setting.name: address}]})
        said = "\n".join([*found.errors, *found.warnings])
        assert "can't be read as an address" in said, address
        for secret in (PASSWORD, "hunter2", "7/x@y", "x@y", "pw#"):
            assert secret not in said


@pytest.mark.parametrize(("kind", "setting"), WITH_A_LOGIN, ids=lambda it: it.name)
def test_a_password_with_signs_in_it_arrives_as_it_is(kind: RecorderKind, setting: Setting) -> None:
    del kind
    read = read_address(setting, _with_password(setting, quote(PASSWORD, safe="")))
    assert isinstance(read, Address)
    assert read.password == PASSWORD
    assert read_address(setting, read.text()) == read
    # An `@` alone is clear, as the last one ends the login.
    read = read_address(setting, _with_password(setting, "a@b"))
    assert isinstance(read, Address)
    assert (read.password, "a%40b@" in read.text()) == ("a@b", True)


@pytest.fixture
def failing_drivers(monkeypatch: pytest.MonkeyPatch) -> list[str]:
    """Libraries whose errors have all in them that they were given."""
    given: list[str] = []

    def fails(*args: Any, **more: Any) -> Any:
        said = f"cannot connect: {args} {more}"
        given.append(said)
        raise OSError(said)

    for name, attribute in {
        "psycopg": "connect", "psycopg2": "connect", "mssql_python": "connect", "pyodbc": "connect",
        "mysql.connector": "connect",
        "clickhouse_connect": "get_client", "pymongo": "MongoClient", "opensearchpy": "OpenSearch",
        "elasticsearch": "Elasticsearch", "redis": "from_url", "pika": "URLParameters", "surrealdb": "Surreal",
        "nats": "connect", "requests": "Session", "azure.storage.blob": "BlobServiceClient",
    }.items():  # fmt: skip
        fake = MagicMock()
        setattr(fake, attribute, fails)
        fake.drivers.return_value = ["ODBC Driver 18 for SQL Server"]
        fake.ConnectionStringParseError = KeyError
        if name == "azure.storage.blob":
            fake.BlobServiceClient = MagicMock(from_connection_string=fails)
        if name == "requests":
            fake.Session = lambda: MagicMock(put=fails)
        parts = name.split(".")
        for at in range(1, len(parts)):
            parent = MagicMock()
            setattr(parent, parts[at], fake)
            monkeypatch.setitem(sys.modules, ".".join(parts[:at]), parent)
        monkeypatch.setitem(sys.modules, name, fake)
    return given


@pytest.mark.parametrize("form", ["new", "old"])
@pytest.mark.parametrize("secret", ["hunter2", "a%40b%2Fc", "x@y", "a}b"])
@pytest.mark.parametrize(
    ("name", "setting", "written"),
    [
        *((kind.name, it.name, it.example.replace("password@", "{0}@")) for kind, it in WITH_A_LOGIN),
        *((name, "url", written) for name, written in IN_PAIRS.items()),
        ("mysql", "password", "{0}"),
        ("clickhouse", "password", "{0}"),
    ],
)
def test_what_a_library_says_goes_without_the_login_into_the_state_and_the_log(
    name: str,
    setting: str,
    written: str,
    secret: str,
    form: str,
    failing_drivers: list[str],
    tmp_path: Path,
    caplog: pytest.LogCaptureFixture,
    capfd: pytest.CaptureFixture[str],
) -> None:
    kind = KINDS[name]
    settings = {setting: written.format(secret)}
    if setting == "password":
        settings |= {"host": "db", "database": "d", "user": "u"}
    if name == "azure_blob":
        settings["container"] = "c"
    runtime: dict[str, Any] = (
        {"record_to": [{"kind": name, **settings}]}
        if form == "new"
        else {"runtime_plugins": {kind.name_in_old_form: settings}}
    )
    with caplog.at_level(logging.DEBUG):
        result = _run(tmp_path, runtime, plugins=[kind.module] if form == "old" else [])

    assert result.ok
    events = result.state["runtime"]["plugins"]["events"]
    started = next(event for event in events if event["hook"] == "on_run_start")
    assert not started["ok"]
    assert failing_drivers
    assert "cannot connect" in started["error"]
    _is_not_shown(secret, result, caplog, capfd)


def _is_not_shown(
    secret: str, result: RunResult, caplog: pytest.LogCaptureFixture, capfd: pytest.CaptureFixture[str]
) -> None:
    out = capfd.readouterr()
    everything = [json.dumps(result.state, default=str), caplog.text, *result.warnings, out.out, out.err]
    for text in everything:
        for shown in {secret, secret.replace("%40", "@").replace("%2F", "/")}:
            assert shown not in text


@pytest.mark.parametrize("secret", ["SECRET_4", "a%40b%2Fc", "a}b"])
@pytest.mark.parametrize(
    ("name", "written"),
    [
        ("postgres", "postgresql://user:{0}@host/d"),
        ("postgres", IN_PAIRS["postgres"]),
        ("cockroachdb", "postgresql://user:{0}@host/d"),
        ("mssql", "mssql://user:{0}@host/d"),
        ("mssql", IN_PAIRS["mssql"]),
    ],
)
@pytest.mark.parametrize("new_one", ["is missing", "can't read the address"])
def test_the_drivers_from_before_show_no_login_either(
    new_one: str,
    name: str,
    written: str,
    secret: str,
    failing_drivers: list[str],
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
    caplog: pytest.LogCaptureFixture,
    capfd: pytest.CaptureFixture[str],
) -> None:
    address = written.format(secret)
    if new_one == "is missing":
        for module in ("psycopg", "mssql_python"):
            monkeypatch.setitem(sys.modules, module, None)
    elif name == "mssql":
        address += "&a=b" if "?" in address else "?a=b" if "://" in address else ";a=b"
        sys.modules["mssql_python"].connect = MagicMock(side_effect=KeyError(address))
    else:
        pytest.skip("both of them read an address with libpq")
    with caplog.at_level(logging.DEBUG):
        result = _run(tmp_path, {"record_to": [{"kind": name, "url": address}]})

    assert len(failing_drivers) == 1
    assert len([it for it in result.warnings if "a later version" in it]) == 1
    _is_not_shown(secret, result, caplog, capfd)


def test_a_secret_of_the_config_is_not_seen_either(
    failing_drivers: list[str], tmp_path: Path, monkeypatch: pytest.MonkeyPatch, caplog: pytest.LogCaptureFixture
) -> None:
    monkeypatch.setenv("RUNS", "postgresql://u:hunter2@db/runs")
    monkeypatch.setenv("SASL", "hunter3")
    runtime = {
        "secrets": {"runs": {"env": "RUNS"}, "sasl": {"env": "SASL"}},
        "record_to": [
            {"kind": "postgres", "url": {"secret": "runs"}},
            {"kind": "elasticsearch", "url": "https://es", "api_key": {"secret": "sasl"}},
        ],
    }
    result = _run(tmp_path, runtime)

    assert len(failing_drivers) == 2
    assert "hunter2" in failing_drivers[0]
    assert "hunter3" in failing_drivers[1]
    shown = json.dumps(result.state, default=str) + caplog.text
    assert "hunter" not in shown
    assert "[secret:sasl]" in shown
    assert result.warnings == []


def test_a_password_in_plain_text_works_with_a_warning_that_says_what_is_better() -> None:
    found = read_record_to(
        {
            "record_to": [
                {"kind": "postgres", "url": "postgresql://u:hunter2@db/runs"},
                {"kind": "honeycomb", "api_key": "hunter2"},
                {"kind": "kafka", "brokers": "b:1", "producer_config": {"sasl.password": "hunter2"}},
                {"kind": "loki", "url": "http://loki", "labels": {"team": "a"}},
                {"kind": "postgres", "url": "postgresql://db/runs"},
            ]
        }
    )
    assert len(found.entries) == 5
    assert not found.errors
    assert [warning.path for warning in found.warnings] == [f"runtime.record_to[{at}]" for at in range(3)]
    assert found.warnings[0] == (
        "runtime.record_to[0]: `url` has a password or a key in plain text. Better: put it into the "
        "environment variable DATABASE_URL, write postgres_url: {env: DATABASE_URL} under runtime.secrets, "
        "and here url: {secret: postgres_url}."
    )
    assert "hunter2" not in "".join(found.warnings)


def test_what_others_see_of_the_settings() -> None:
    settings = {
        "record_to": [
            "jsonl",
            {"kind": "postgres", "url": "postgresql://u:hunter2@db/runs"},
            {"kind": "MSSQL", "connection_string": "Server=db;PWD=hunter2"},
            {"kind": "honeycomb", "api_key": {"secret": "honey"}, "dataset": "d"},
            {"kind": "kafka", "brokers": "b:1", "producer_config": {"sasl.password": "hunter2", "acks": 1}},
            {"kind": "elasticsearch", "url": "https://es", "api_key": "hunter2"},
            {"module": "my.recorder", "token": "hunter2", "to": "https://u:hunter2@x/y", "level": 3},
        ],
        "runtime_plugins": {
            "mssql": {"connection_string": "Server=db;PWD=hunter2"},
            "azure-blob": {"connection_string": "AccountName=n;AccountKey=hunter2", "container": "c"},
            "mine": {"password": "hunter2", "path": "a.db"},
        },
    }
    in_state = redact(settings)
    in_question = flatten_settings({"runtime": settings})

    assert "hunter2" not in json.dumps([in_state, dict(in_question)["runtime.record_to[1]"]])
    assert all("hunter2" not in json.dumps(value) for key, value in in_question if "record_to" in key)
    assert in_state["record_to"][0] == "jsonl"
    assert in_state["record_to"][1]["url"] == "postgresql://***REDACTED***@db/runs"
    assert in_state["record_to"][3] == settings["record_to"][3]  # type: ignore[index]
    assert in_state["record_to"][4]["producer_config"]["acks"] == 1
    assert in_state["record_to"][6]["level"] == 3
    assert in_state["runtime_plugins"]["mine"]["path"] == "a.db"
    for key, _ in in_question:
        reason = host_sensitive_reason(key)
        assert reason is not None
        assert reason.startswith("recorder: where each run is written down or sent")


@pytest.mark.parametrize("at", ["old form", "module"])
def test_a_recorder_of_your_own_has_its_secrets_hidden_by_their_names(at: str) -> None:
    own = {
        "passphrase": "hunter3",
        "credentials": ["hunter3"],
        "password": 73313,
        "headers": {"Authorization": "Basic hunter3", "Cookie": "a=hunter3", "Accept": "text/plain"},
        "login": {"secret": "hunter3", "user": "me"},
        "proxy": "hunter3@proxy:3128",
        "to": "nats://hunter3@host",
        "ssl.key.pem": "hunter3",
        "level": 3,
    }
    settings: dict[str, Any] = (
        {"runtime_plugins": {"mine": {**own, "key": {"secret": "hunter3"}}}}
        if at == "old form"
        else {"record_to": [{"module": "my.recorder", **own, "key": {"secret": "its_name"}}]}
    )
    shown = redact(settings)
    for text in [json.dumps(shown), json.dumps(flatten_settings({"runtime": settings})) if at == "module" else ""]:
        assert "hunter3" not in text
        assert "73313" not in text
    mine = shown["runtime_plugins"]["mine"] if at == "old form" else shown["record_to"][0]
    assert mine["headers"]["Accept"] == "text/plain"
    assert mine["login"]["user"] == "me"
    assert mine["level"] == 3
    assert redact({"runtime_plugins": {"monkey": {"a": 1}}}) == {"runtime_plugins": {"monkey": {"a": 1}}}
    # Only `record_to` fills in a secret for a recorder of somebody's own.
    assert mine["key"] == ("***REDACTED***" if at == "old form" else {"secret": "its_name"})


@pytest.mark.parametrize("given", [73313, {"secret": "its_name", "value": "hunter3"}, ["hunter3"]])
def test_a_secret_of_the_wrong_sort_is_hidden_too(given: Any) -> None:
    for settings in (
        {"record_to": [{"kind": "mysql", "password": given}]},
        {"runtime_plugins": {"mysql": {"password": given}}},
    ):
        assert "***REDACTED***" in json.dumps(redact(settings))
        assert "hunter3" not in json.dumps(redact(settings))
        assert "73313" not in json.dumps(redact(settings))


@pytest.mark.parametrize("key", ["", "kind", "module"])
@pytest.mark.parametrize(
    ("address", "meant"),
    [
        ("postgresql://u:hunter3@db/runs", "postgres"),
        ("redis://:hunter3@host:6379", "redis"),
        ("nats://hunt/hunter3@host", "nats"),
        ("https://u:hunter3@host", "postgres"),
        ("u:hunter3@db/runs", "postgres"),
        ("Server=db;PWD=hunter3", "postgres"),
        ("hunter3a1b2c3d4e5f60718", "postgres"),
    ],
)
def test_an_address_in_place_of_the_kind_is_not_repeated(
    address: str, meant: str, key: str, tmp_path: Path, caplog: pytest.LogCaptureFixture
) -> None:
    if key == "module" and "@" not in address and "=" not in address:
        pytest.skip("a module can have a long name")
    runtime = {"record_to": [{key: address} if key else address]}
    (error,) = read_record_to(runtime).errors
    assert error.endswith(
        "this is an address, a key or a setting, where the name of a recorder has to be. Write the kind, and "
        f"its settings beside it, such as {{kind: {meant}, url: ...}}."
    )
    result = _run(tmp_path, runtime)
    assert not result.ok
    seen = [error, result.error, *result.warnings, caplog.text, result.state, redact(runtime)]
    assert "hunter3" not in json.dumps([*seen, flatten_settings({"runtime": runtime})], default=str)


PLACES: dict[str, dict[str, Any]] = {
    "a setting": {"runtime": {"record_to": [{"kind": "postgres", "{0}": None}]}},
    "a setting of a module": {"runtime": {"record_to": [{"module": "json:loads", "{0}": None}]}},
    "a setting in a setting": {
        "runtime": {"record_to": [{"kind": "loki", "url": "http://h", "labels": {"{0}": None}}]}
    },
    "no list": {"runtime": {"record_to": "{0}"}},
    "a mapping": {"runtime": {"record_to": {"{0}": None}}},
    "the address of a mapping": {"runtime": {"record_to": {"kind": "postgres", "url": "{0}"}}},
    "plugins": {"plugins": ["{0}"]},
    "plugins that may not": {"plugins": ["{0}", KINDS["sqlite"].module], "enabled_plugins": ["jsonl", "{0}x"]},
    "runtime_plugins": {"plugins": ["json"], "runtime": {"runtime_plugins": {"{0}": {"a": 1}}}},
    "the settings of one": {
        "plugins": [KINDS["postgres"].module], "runtime": {"runtime_plugins": {"postgres": "{0}"}}
    },
    "a setting of the old form": {
        "plugins": [KINDS["postgres"].module], "runtime": {"runtime_plugins": {"postgres": {"{0}": "a"}}}
    },
    "the name of a secret": {"runtime": {"record_to": [{"kind": "postgres", "url": {"secret": "{0}"}}]}},
    "the name of a secret of a path": {"runtime": {"record_to": [{"kind": "sqlite", "path": {"secret": "{0}"}}]}},
    "the name of a secret in a setting": {
        "runtime": {"record_to": [{"kind": "loki", "url": "http://h", "labels": {"a": {"secret": "{0}"}}}]}
    },
    "the name of a secret of a module": {
        "runtime": {"record_to": [{"module": "json:loads", "where": {"secret": "{0}"}}]}
    },
    "the name of a secret deep in a module": {
        "runtime": {"record_to": [{"module": "json:loads", "a": {"b": [{"secret": "{0}"}]}}]}
    },
    "beside the name of a secret": {
        "runtime": {"record_to": [{"kind": "postgres", "url": {"secret": "db", "{0}": None}}]}
    },
    "the name of a secret in the old form": {
        "plugins": [KINDS["postgres"].module], "runtime": {"runtime_plugins": {"postgres": {"dsn": {"secret": "{0}"}}}}
    },
    "the name of a secret of a path in the old form": {
        "plugins": [KINDS["sqlite"].module], "runtime": {"runtime_plugins": {"sqlite": {"db_path": {"secret": "{0}"}}}}
    },
    "the name of a secret in a setting of the old form": {
        "plugins": [KINDS["loki"].module],
        "runtime": {"runtime_plugins": {"loki": {"url": "http://127.0.0.1:1", "labels": {"a": {"secret": "{0}"}}}}},
    },
}  # fmt: skip


@pytest.mark.parametrize("where", ["config", "document", "document that may not"])
@pytest.mark.parametrize("address", ["postgresql://u:hunter3@db/runs", "nats://hunter3@host", "Server=db;PWD=hunter3"])
@pytest.mark.parametrize("place", PLACES)
def test_an_address_in_any_other_place_is_not_repeated(
    place: str,
    address: str,
    where: str,
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
    caplog: pytest.LogCaptureFixture,
    capfd: pytest.CaptureFixture[str],
) -> None:
    for variable in ("DATABASE_URL", "CIRCUITRY_POSTGRES_DSN"):
        monkeypatch.delenv(variable, raising=False)
    monkeypatch.setenv("PGHOST", str(tmp_path))
    monkeypatch.chdir(tmp_path)  # Where `sqlite` writes without a `path`.
    settings = json.loads(json.dumps(PLACES[place]).replace("{0}", address))
    document = tmp_path / "doc.yml"
    own = where != "config"
    document.write_text((json.dumps(settings)[:-1] + ', "effects": []}') if own else DOCUMENT, encoding="utf-8")
    config = CircuitryConfig.from_dict({} if own else settings)
    request = RunRequest(
        orchestration_path=document, state_path=None, out_path=None, dry_run=False, validate_only=False,
        verbose=False, config=config, skip_preflight=True, trust_document=where == "document",
    )  # fmt: skip
    with caplog.at_level(logging.DEBUG):
        result = run(request)
        checked = validate(document, config=config, trust_document=where == "document")
    out = capfd.readouterr()
    seen = [result.error, result.warnings, result.state, checked, caplog.text, out.out, out.err, flatten_settings(settings)]
    for at, text in enumerate(seen):
        assert "hunter3" not in json.dumps(text, default=str), at


@pytest.mark.parametrize(
    ("address", "shown"),
    [
        ("redis://:pw@h:6379/0", "redis://***@h:6379/0"),
        ("http://h:8123/db", "http://h:8123/db"),
        ("host=db user=u password='a b'", "***"),
        ("localhost:11211", "localhost:11211"),
        ("https://h/?a=b&sig=hunter3", "***"),
    ],
)
def test_an_address_without_its_login(address: str, shown: str) -> None:
    assert without_login(address) == shown
    assert has_password(address) == (address != shown)
    texts = [text for text, _ in secrets_in(address)]
    assert (address in texts) == (address != shown)


@pytest.mark.parametrize("name", ["postgres", "cockroachdb"])
def test_the_library_of_postgres_gets_a_login_that_it_cannot_misread(
    name: str, failing_drivers: list[str], tmp_path: Path
) -> None:
    """It ends a login at the first `@`, and would then say `y@db` as if that were the host."""
    _run(tmp_path, {"record_to": [{"kind": name, "url": "postgres://u:x@y@db:1,db2:2/runs?sslmode=require"}]})
    assert failing_drivers == ["cannot connect: ('postgres://u:x%40y@db:1,db2:2/runs?sslmode=require',) {'prepare_threshold': None}"]


def test_a_password_in_place_of_the_name_of_a_secret_is_in_no_sentence_and_on_no_screen() -> None:
    wrong = {"secret": "pa$$word"}
    entries = [
        {"kind": "mysql", "host": "h", "password": wrong},
        {"kind": "sqlite", "path": wrong},
        {"module": "my.recorder", "where": wrong},
    ]
    found = read_record_to({"record_to": entries})
    assert len(found.errors) == 3
    assert all("needs the name of a secret after `secret`, not the value itself" in it for it in found.errors)
    settings = {"runtime": {"record_to": entries}}
    assert "pa$$word" not in json.dumps([*found.errors, *found.warnings, redact(settings), flatten_settings(settings)])
    # A name stays.
    right = {"runtime": {"record_to": [{"kind": "mysql", "host": "h", "password": {"secret": "runs_db"}}]}}
    assert redact(right) == right


@pytest.mark.parametrize("name", ["postgresql://u:hunter2@db/runs", "nats://hunter2@host", "Server=db;PWD=hunter2"])
def test_an_address_in_plugins_is_in_no_list(name: str, tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    config = tmp_path / "config.json"
    config.write_text(json.dumps({"plugins": [name, "my.recorder"], "enabled_plugins": [name]}), encoding="utf-8")
    monkeypatch.setenv("CIRCUITRY_CONFIG", str(config))
    runner = CliRunner(env={"COLUMNS": "300"})
    for command in (["list", "--extensions"], ["list", "--extensions", "--json"], ["trust", str(config), "--yes"]):
        shown = runner.invoke(app, command)
        assert shown.exit_code == 0, shown.output
        assert "my.recorder" in shown.output, command
        assert "hunter2" not in shown.output, command
