"""Every kind of recorder against its table, `recorders.kinds` (#1327)."""

from __future__ import annotations

import importlib
import importlib.util
import pkgutil
import re
import sys
from collections.abc import Iterator
from pathlib import Path
from typing import Any
from unittest.mock import AsyncMock, MagicMock

import pytest

from circuitry import runtime_plugins
from circuitry.core.runtime_plugins import PluginContext, load_plugins
from circuitry.python_libraries import libraries_of
from circuitry.recorders import settings as settings_module
from circuitry.recorders.kinds import (
    GROUPS,
    KINDS,
    VALUES,
    RecorderKind,
    Setting,
    is_enabled,
    kind_called,
    kind_of_module,
)
from circuitry.recorders.record_to import load_recorders, read_record_to
from circuitry.recorders.settings import Recorder, settings_of

ALL = list(KINDS.values())
#: The top of everything that a recorder imports and that Circuitry doesn't need itself.
DRIVERS = ["azure", "boto3", "clickhouse_connect", "confluent_kafka", "datadog", "duckdb", "elasticsearch", "google", "mssql_python", "mysql", "nats", "opensearchpy", "opentelemetry", "pika", "prometheus_client", "psycopg", "psycopg2", "pymemcache", "pymongo", "pyodbc", "redis", "requests", "sentry_sdk", "surrealdb"]


def _some(setting: Setting, at: int = 0) -> Any:
    """A value for *setting*, another one for another *at*."""
    if setting.is_address:
        return setting.example.replace("host", f"host{at}").replace("name", f"name{at}").replace("key", f"key{at}")
    return {"int": 7 + at, "bool": bool(at % 2), "mapping": {"a": f"b{at}"}, "text": f"some{at}"}[setting.value]


def _all_settings(kind: RecorderKind, at: int = 0) -> dict[str, Any]:
    return {setting.name: _some(setting, at) for setting in kind.settings}


@pytest.fixture(autouse=True)
def no_variables(monkeypatch: pytest.MonkeyPatch) -> None:
    for kind in ALL:
        for setting in kind.settings:
            for variable in setting.variables:
                monkeypatch.delenv(variable, raising=False)


@pytest.fixture
def drivers(monkeypatch: pytest.MonkeyPatch, tmp_path: Path) -> Iterator[dict[str, MagicMock]]:
    """Every library that a recorder uses, and none of them does anything."""
    monkeypatch.chdir(tmp_path)
    fakes = {name: MagicMock(name=name) for name in DRIVERS}
    fakes["nats"].connect = AsyncMock()
    fakes["pyodbc"].drivers.return_value = ["ODBC Driver 18 for SQL Server"]
    answer = fakes["requests"].Session.return_value.put.return_value
    answer.status_code, answer.json.return_value = 200, {"rev": "1-a"}
    for name in [it for it in sys.modules if it.split(".")[0] in DRIVERS]:
        monkeypatch.delitem(sys.modules, name)

    class Finder:
        def find_spec(self, name: str, path: Any = None, target: Any = None) -> Any:
            if name.split(".")[0] not in fakes:
                return None
            spec = importlib.util.spec_from_loader(name, self)  # type: ignore[arg-type]
            assert spec is not None
            spec.submodule_search_locations = []
            return spec

        def create_module(self, spec: Any) -> Any:
            first, *rest = spec.name.split(".")
            module: Any = fakes[first]
            for name in rest:
                module = getattr(module, name)
            return module

        def exec_module(self, module: Any) -> None:
            pass

    monkeypatch.setattr(sys, "meta_path", [Finder(), *sys.meta_path])
    yield fakes
    # Or the next test would find them: pytest only brings back what was there before.
    for name in [it for it in sys.modules if it.split(".")[0] in DRIVERS]:
        del sys.modules[name]


def _context(tmp_path: Path, runtime: dict[str, Any] | None = None) -> PluginContext:
    return PluginContext(
        run_id="r1",
        orchestration_path=tmp_path / "doc.yml",
        dry_run=False,
        validate_only=False,
        runtime_config=runtime or {},
    )


def _a_run(recorder: Any, context: PluginContext) -> None:
    told = {"state": {"input": {}}, "context": context}
    recorder.on_run_start(**told)
    if hasattr(recorder, "on_effect_complete"):
        recorder.on_effect_complete(
            **told, effect_path="prime.a", effect_result={"value": "x", "meta": {"tokens_sent": 1}}
        )
    recorder.on_run_success(**told)


def _in_record_to(kind: RecorderKind, settings: dict[str, Any], runtime: dict[str, Any] | None = None) -> Any:
    found = read_record_to({**(runtime or {}), "record_to": [{"kind": kind.name, **settings}]})
    assert not found.errors
    (result,) = load_recorders(found.entries, None)
    assert result.plugin is not None, result.error
    return result.plugin


def test_every_recorder_that_comes_with_circuitry_has_a_kind() -> None:
    modules = {
        f"{runtime_plugins.__name__}.{it.name}"
        for it in pkgutil.iter_modules(runtime_plugins.__path__)
        if not it.name.startswith("_")
    }
    assert {kind.module for kind in ALL} == modules
    assert len(KINDS) == len(modules)


@pytest.mark.parametrize("kind", ALL, ids=lambda kind: kind.name)
def test_the_table_is_whole(kind: RecorderKind) -> None:
    assert kind.group in GROUPS
    assert kind.about.endswith(".")
    assert not kind.extra or libraries_of(kind.extra)
    names = [name for setting in kind.settings for name in (setting.name, *setting.old_names)]
    assert len(names) == len(set(names))
    for setting in kind.settings:
        assert setting.value in VALUES
        assert setting.about.endswith(".")
        assert bool(setting.example) == setting.is_address
        assert all(kind.setting(name) for name in setting.or_else)
        # An address can always have a login in it, whatever it is meant for.
        assert setting.is_secret or not setting.is_address
        if setting.needed:
            assert setting.variables
            assert setting.default is None
    assert all(kind.setting(name) for names in kind.one_of for name in names)
    (loaded,) = load_plugins([kind.module])
    assert isinstance(loaded.plugin, Recorder)
    assert (loaded.plugin.kind, loaded.plugin.name) == (kind.name, kind.name_in_old_form)


class _Read(dict[str, Any]):
    """Settings that know which of them were read."""

    def __init__(self, values: dict[str, Any], names: set[str]) -> None:
        super().__init__(values)
        self._names = names

    def __getitem__(self, name: str) -> Any:
        self._names.add(name)
        return super().__getitem__(name)

    def get(self, name: str, default: Any = None) -> Any:
        raise AssertionError(f"`settings.get({name!r})` would hide that the table hasn't got it")


@pytest.mark.parametrize("kind", ALL, ids=lambda kind: kind.name)
def test_a_recorder_reads_what_its_table_has_and_nothing_else(
    kind: RecorderKind, drivers: dict[str, MagicMock], tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    read: set[str] = set()
    monkeypatch.setattr(
        settings_module, "settings_of", lambda *args, **more: _Read(settings_of(*args, **more), read)
    )
    # Where it can say the same in two ways, each of them is a run of its own.
    ways = [_all_settings(kind)]
    ways += [{k: v for k, v in ways[0].items() if k != it.name} for it in kind.settings if it.or_else]
    for settings in ways:
        _a_run(_in_record_to(kind, settings), _context(tmp_path))

    assert read == {setting.name for setting in kind.settings}


def test_no_recorder_looks_at_the_environment_or_the_config_by_itself() -> None:
    allowed = {
        # Whether the address is the one that the library finds by itself.
        "opentelemetry.py": {"OTEL_EXPORTER_OTLP_ENDPOINT"},
        # Not a setting of a recorder: what `store_raw` is without it depends on it.
        "_sql_persistence.py": {"CIRCUITRY_ENV", "CIRCUITRY_ENVIRONMENT"},
    }
    for file in Path(runtime_plugins.__path__[0]).glob("*.py"):
        code = file.read_text(encoding="utf-8")
        reads = re.findall(r"os\.(?:environ|getenv)\W*(?:get\W*)?(\w*)", code)
        assert set(reads) == allowed.get(file.name, set()), file.name
        assert '"runtime_plugins"' not in code, file.name


def _opened(drivers: dict[str, MagicMock]) -> str:
    """All that the libraries were told when the recorder began."""
    return "\n".join(str(call) for name in DRIVERS for call in drivers[name].mock_calls)


@pytest.mark.parametrize("kind", [it for it in ALL if it.settings], ids=lambda kind: kind.name)
def test_the_old_form_and_the_new_one_give_the_same_settings(kind: RecorderKind) -> None:
    given = _all_settings(kind, 1)
    by_old_names = {(kind.setting(name).old_names or (name,))[-1]: it for name, it in given.items()}  # type: ignore[union-attr]
    (loaded,) = load_plugins([kind.module])
    old = loaded.plugin.settings(  # type: ignore[union-attr]
        {"runtime_plugins": {kind.name_in_old_form: by_old_names}}
    )
    assert old == _in_record_to(kind, given).settings({}) == given
    # The old names go on working in the new form, too.
    assert _in_record_to(kind, by_old_names).settings({}) == given


@pytest.mark.parametrize("kind", [it for it in ALL if it.extra], ids=lambda kind: kind.name)
def test_a_run_tells_the_library_the_same_in_both_forms(
    kind: RecorderKind, drivers: dict[str, MagicMock], tmp_path: Path
) -> None:
    given = {name: value for name, value in _all_settings(kind, 1).items() if name != "path"}
    _in_record_to(kind, given).on_run_start(state={"input": {}}, context=_context(tmp_path))
    new = _opened(drivers)
    assert new
    for fake in drivers.values():
        fake.reset_mock()
    (loaded,) = load_plugins([kind.module])
    runtime = {"runtime_plugins": {kind.name_in_old_form: given}}
    assert loaded.plugin is not None
    loaded.plugin.on_run_start(state={"input": {}}, context=_context(tmp_path, runtime))
    times = re.compile(r"\d{4}-\d\d-\d\dT[\d:.+]+|datetime\.datetime\([^)]*\)|\d{13,}|id='\d+'")
    assert times.sub("", _opened(drivers)) == times.sub("", new)


@pytest.mark.parametrize(
    ("kind", "setting"),
    [(kind, setting) for kind in ALL for setting in kind.settings if setting.variables],
    ids=lambda it: it.name,
)
def test_an_entry_counts_before_a_variable_and_the_old_form_after_it(
    kind: RecorderKind, setting: Setting, monkeypatch: pytest.MonkeyPatch
) -> None:
    here, there = _some(setting, 1), _some(setting, 2)
    monkeypatch.setenv(setting.variables[0], str(there))
    (loaded,) = load_plugins([kind.module])
    old = {"runtime_plugins": {kind.name_in_old_form: {setting.name: here}}}

    assert _in_record_to(kind, {setting.name: here}).settings({})[setting.name] == here
    assert _in_record_to(kind, {}).settings({})[setting.name] == there
    assert loaded.plugin.settings(old)[setting.name] == there  # type: ignore[union-attr]
    for name in setting.or_else:
        other = kind.setting(name)
        assert other is not None
        found = _in_record_to(kind, {name: _some(other)}).settings({})
        assert found[setting.name] == setting.default, "the variable would count before the entry"


WITH_A_LOGIN_IN = [(kind, it) for kind in ALL for it in kind.settings if it.or_login_in]


def test_these_can_have_their_login_in_an_address() -> None:
    names = {(kind.name, it.or_login_in, it.name) for kind, it in WITH_A_LOGIN_IN}
    assert names == {
        *((kind, "url", name) for kind in ("opensearch", "loki") for name in ("user", "password")),
        *(("couchdb", "host", name) for name in ("user", "password")),
        ("elasticsearch", "url", "api_key"),
        *(("surrealdb", "url", name) for name in ("user", "password", "token")),
    }


@pytest.mark.parametrize("is_secret", [False, True])
@pytest.mark.parametrize(("kind", "setting"), WITH_A_LOGIN_IN, ids=lambda it: it.name)
def test_a_login_in_the_address_of_an_entry_counts_before_a_variable(
    kind: RecorderKind, setting: Setting, is_secret: bool, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setenv(setting.variables[0], "of another server")
    monkeypatch.setenv("WHERE", "https://me:mine@host:9200")
    runtime = {"secrets": {"where": {"env": "WHERE"}}}
    place = {"secret": "where"} if is_secret else "https://me:mine@host:9200"
    settings = _in_record_to(kind, {setting.or_login_in: place}).settings(runtime)
    assert settings[setting.name] is None
    # It counts where the address has no login, and what stands in the entry always does.
    without = {setting.or_login_in: "https://host:9200"}
    assert _in_record_to(kind, without).settings({})[setting.name] == "of another server"
    both = {setting.or_login_in: place, setting.name: "here"}
    assert _in_record_to(kind, both).settings(runtime)[setting.name] == "here"
    # In the old form, the variable counts before everything.
    (loaded,) = load_plugins([kind.module])
    old = {"runtime_plugins": {kind.name_in_old_form: {setting.or_login_in: "https://me:mine@host:9200"}}}
    assert loaded.plugin.settings(old)[setting.name] == "of another server"  # type: ignore[union-attr]


@pytest.mark.parametrize("name", ["opensearch", "elasticsearch", "loki", "couchdb", "surrealdb"])
def test_a_server_never_gets_the_login_of_another_one(
    name: str, drivers: dict[str, MagicMock], tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    for setting in KINDS[name].settings:
        for variable in setting.variables:
            value = "https://theirs:theirs@other" if setting.is_address else "theirs"
            monkeypatch.setenv(variable, value)
    place = {"host": "https://me:mine@host", "database": "d"} if name == "couchdb" else {"url": "https://me:mine@host"}
    if name == "surrealdb":
        place |= {"namespace": "n", "database": "d"}
    recorder = _in_record_to(KINDS[name], place)
    recorder.on_run_start(state={"input": {}}, context=_context(tmp_path))
    recorder.on_run_success(state={"input": {}}, context=_context(tmp_path))
    told = _opened(drivers)
    assert "mine" in told
    assert "theirs" not in told


@pytest.mark.parametrize("name", ["azure_blob", "azure-blob", "Azure-Blob", " AZURE_BLOB "])
def test_upper_and_lower_case_and_both_lines_are_the_same(name: str) -> None:
    assert kind_called(name) is KINDS["azure_blob"]


def test_enabled_plugins_can_have_a_kind_or_a_module() -> None:
    module = KINDS["jsonl"].module
    for listed in ("jsonl", "JSONL", module, f"{module}:plugin"):
        assert is_enabled(module, [listed])
    assert is_enabled(module, None)
    assert not is_enabled(module, [])
    assert not is_enabled(module, ["sqlite"])
    assert is_enabled("my.recorder:Recorder", ["my.recorder:Recorder"])
    assert not is_enabled("my.recorder:Recorder", ["my.recorder"])
    assert kind_of_module("circuitry.runtime_plugins") is None


def test_importing_the_table_loads_no_library() -> None:
    assert importlib.util.find_spec("circuitry.recorders.kinds") is not None
    source = Path(importlib.import_module("circuitry.recorders.kinds").__file__ or "").read_text(encoding="utf-8")
    assert not re.search(r"^(?:import|from) (?!__future__|collections|dataclasses|typing)", source, re.MULTILINE)
