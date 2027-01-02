"""`runtime.record_to`: what it says, and what a run does with it (#1327)."""

from __future__ import annotations

import json
import re
import sqlite3
import sys
import threading
import time
from pathlib import Path
from typing import Any

import pytest
from typer.testing import CliRunner

from circuitry.cli import config as config_module
from circuitry.cli.app import app
from circuitry.cli.config import CircuitryConfig, ConfigError, resolve_config
from circuitry.cli.effective_settings import resolve_effective_settings
from circuitry.cli.runtime_shim import RunRequest, RunResult, run, validate
from circuitry.core.finding import Rename, Replace
from circuitry.recorders.kinds import KINDS
from circuitry.recorders.record_to import read_record_to
from circuitry.runtime_plugins.sqlite import SqlitePlugin

STEPS = "effects:\n  - {name: say, type: yield, template: 'hi {{input.who}}'}\n  - {name: bye, type: yield, template: bye}\n"


def _run(
    tmp_path: Path,
    record_to: Any = None,
    *,
    document: str = STEPS,
    runtime: dict[str, Any] | None = None,
    trusted: bool = True,
    **more: Any,
) -> RunResult:
    path = tmp_path / "doc.yml"
    path.write_text(document, encoding="utf-8")
    request = {k: more.pop(k) for k in ("dry_run", "skip_preflight", "profile_name") if k in more}
    settings = {**(runtime or {}), **({"record_to": record_to} if record_to is not None else {})}
    return run(
        RunRequest(
            orchestration_path=path, state_path=None, out_path=None, validate_only=False, verbose=False,
            dry_run=request.pop("dry_run", False), initial_state={"input": {"who": "Ada"}},
            config=CircuitryConfig.from_dict({"runtime": settings, **more}), trust_document=trusted, **request,
        )
    )  # fmt: skip


def _rows(path: Path) -> list[tuple[Any, ...]]:
    with sqlite3.connect(path) as database:
        return [
            *database.execute("SELECT status, error, inputs FROM runs"),
            *database.execute("SELECT state_path, effect_type, value, status FROM effect_results ORDER BY id"),
        ]


def _lines(path: Path) -> list[dict[str, Any]]:
    return [json.loads(line) for line in path.read_text(encoding="utf-8").splitlines()]


def _events(result: RunResult) -> list[tuple[str, str, bool]]:
    return [(it["plugin"], it["hook"], it["ok"]) for it in result.state["runtime"]["plugins"]["events"]]


@pytest.fixture(autouse=True)
def here(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.chdir(tmp_path)
    for name in ("SQLITE", "JSONL", "DUCKDB"):
        monkeypatch.delenv(f"CIRCUITRY_{name}_PATH", raising=False)


def test_each_entry_is_a_recorder_of_its_own(tmp_path: Path) -> None:
    result = _run(
        tmp_path,
        ["jsonl", {"kind": "JSONL", "path": "short.jsonl", "include_effects": False},
         {"kind": "sqlite", "path": "one.db"}, {"kind": "sqlite", "path": "two.db"}],
    )  # fmt: skip
    assert result.ok, result.error
    assert result.warnings == []
    plugins = result.state["runtime"]["plugins"]
    assert plugins["configured"] == plugins["loaded"] == ["jsonl", "jsonl (2)", "sqlite", "sqlite (2)"]
    assert all(ok for _, _, ok in _events(result))
    assert [line["event"] for line in _lines(tmp_path / "circuitry-runs.jsonl")] == [
        "run_start", *["effect_complete"] * 3, "run_success",
    ]  # fmt: skip
    assert [line["event"] for line in _lines(tmp_path / "short.jsonl")] == ["run_start", "run_success"]
    assert _rows(tmp_path / "one.db") == _rows(tmp_path / "two.db")
    assert _rows(tmp_path / "one.db")[0] == ("success", None, '{"who": "Ada"}')
    assert '"hi Ada"' in [row[2] for row in _rows(tmp_path / "one.db")[1:]]


@pytest.mark.parametrize("kind", ["sqlite", "duckdb"])
def test_the_same_rows_come_out_of_both_forms(tmp_path: Path, kind: str) -> None:
    if kind == "duckdb":
        pytest.importorskip("duckdb")
    result = _run(
        tmp_path,
        [{"kind": kind, "path": "new.db"}],
        runtime={"runtime_plugins": {kind: {"db_path": "unused.db"}}},
    )
    assert result.ok, result.error
    old = _run(
        tmp_path,
        runtime={"runtime_plugins": {kind: {"db_path": "old.db"}}},
        plugins=[KINDS[kind].module],
    )
    assert old.ok, old.error
    if kind == "sqlite":
        assert _rows(tmp_path / "new.db") == _rows(tmp_path / "old.db") != []
    else:
        import duckdb

        found = []
        for name in ("new.db", "old.db"):
            with duckdb.connect(name, read_only=True) as database:
                found.append(
                    database.execute("SELECT state_path, value, status FROM effect_results ORDER BY id").fetchall()
                )
        assert found[0] == found[1] != []
    assert not (tmp_path / "unused.db").exists()


def test_an_empty_list_records_nothing(tmp_path: Path) -> None:
    document = "runtime: {record_to: []}\n" + STEPS
    result = _run(tmp_path, ["jsonl"], document=document)
    assert result.ok
    assert result.state["runtime"]["plugins"]["loaded"] == []
    assert [it.name for it in tmp_path.iterdir()] == ["doc.yml"]


def test_a_document_has_its_own_only_if_it_is_trusted(tmp_path: Path) -> None:
    document = "runtime: {record_to: [{kind: jsonl, path: of-document.jsonl}]}\n" + STEPS
    limited = _run(tmp_path, [{"kind": "jsonl", "path": "of-config.jsonl"}], document=document, trusted=False)
    assert not (tmp_path / "of-document.jsonl").exists()
    assert (tmp_path / "of-config.jsonl").exists()
    assert len(limited.warnings) == 1
    assert limited.warnings[0].startswith("Ignored runtime.record_to from the orchestration: it is a host setting")

    trusted = _run(tmp_path, [{"kind": "jsonl", "path": "of-config.jsonl"}], document=document)
    assert trusted.warnings == ["Applied host settings from doc.yml: runtime.record_to"]
    assert len(_lines(tmp_path / "of-document.jsonl")) == 5
    assert len(_lines(tmp_path / "of-config.jsonl")) == 5, "the document's list is in place of the config's"


def test_the_list_enabled_plugins_counts(tmp_path: Path) -> None:
    result = _run(tmp_path, ["jsonl", "sqlite"], enabled_plugins=["SQLite"])
    assert result.ok
    assert result.state["runtime"]["plugins"]["loaded"] == ["sqlite"]
    said = (
        "runtime.record_to[0]: 'enabled_plugins' doesn't have jsonl, so it writes nothing down. "
        'Add "jsonl" to that list.'
    )
    assert result.warnings == [said]
    assert result.state["runtime"]["plugins"]["events"][0]["error"] == said
    checked = validate(
        tmp_path / "doc.yml",
        config=CircuitryConfig.from_dict({"enabled_plugins": [], "runtime": {"record_to": ["jsonl"]}}),
    )
    assert checked["ok"]
    assert checked["warnings"] == [said]


@pytest.mark.parametrize(
    ("entry", "said", "key", "fix"),
    [
        ("sqlitee", "there is no recorder 'sqlitee'. Did you mean 'sqlite'?", None, Replace("sqlite")),
        ("jsonl-file", "there is no recorder 'jsonl-file'. Did you mean 'jsonl'?", None, Replace("jsonl")),
        ({"kind": "my.module"}, "there is no recorder 'my.module'. For one of your own, write {module: my.module}.", None, None),
        ("sqlight", "there is no recorder 'sqlight'. Did you mean 'sqlite'?", None, None),
        ("zzz", f"there is no recorder 'zzz'. There are: {', '.join(KINDS)}.", None, None),
        ({"path": "a.db"}, "it has no `kind`, such as sqlite.", None, None),
        (5, "it has to be a kind, such as jsonl, or a mapping with `kind` and its settings.", None, None),
        ({"kind": "jsonl", "module": "x"}, "it has a `kind` and a `module`. Only one of them can be there.", "module", None),
        ({"module": ""}, "`module` has to be a text, such as my_package.recorder:Recorder.", "module", None),
        ({"kind": "sqlite", "pth": "a"}, "sqlite has no setting `pth`. Did you mean `path`?", "pth", Rename("path")),
        ({"kind": "sqlite", "db_pth": "a"}, "sqlite has no setting `db_pth`. Did you mean `path`?", "db_pth", Rename("path")),
        ({"kind": "sqlite", "colour": "a"}, "sqlite has no setting `colour`. It has: path, store_raw.", "colour", None),
        ({"kind": "sqlite", "path": "a", "db_path": "b"}, "`path` and `db_path` are the same setting. Only one of them can be there.", "db_path", None),
        ({"kind": "sqlite", "path": 5}, "`path` has to be a text, not a number. Put it in quotes.", "path", None),
        ({"kind": "sqlite", "path": ["a"]}, "`path` has to be a text, not a list.", "path", None),
        ({"kind": "sqlite", "store_raw": "yes"}, "`store_raw` has to be true or false, not a text.", "store_raw", None),
        ({"kind": "mysql", "port": True}, "`port` has to be a whole number, not true or false.", "port", None),
        ({"kind": "loki", "labels": "a"}, "`labels` has to be a mapping, not a text.", "labels", None),
        ({"kind": "mysql", "password": {"secret": "a b"}}, "`password` needs the name of a secret after `secret`, not the value itself. It is a name under runtime.secrets: letters, digits, `_` and `-`, and no digit or `-` at its beginning.", "password", None),
        ({"kind": "mysql", "password": {"secret": "a", "b": 1}}, "`password` can have only `secret` and `prefix` in its mapping, as `secret` is there.", "password", None),
        ({"kind": "mysql", "password": {"secret": "a", "prefix": 1}}, "`password` needs a text without a line break after `prefix`.", "password", None),
    ],
)  # fmt: skip
def test_a_mistake_is_one_sentence_with_its_place(entry: Any, said: str, key: str | None, fix: Any) -> None:
    found = read_record_to({"record_to": ["jsonl", entry]})
    assert [entry.label for entry in found.entries] == ["jsonl"]
    (error,) = found.errors
    assert error == f"runtime.record_to[1]: {said}"
    place = "runtime.record_to[1]" + (".kind" if entry == {"kind": "my.module"} else "")
    assert (error.path, error.key, error.fix) == (place, key, fix)


def test_what_is_only_once() -> None:
    url = {"kind": "sentry", "url": "https://key@sentry.io/1"}
    (error,) = read_record_to({"record_to": [url, url]}).errors
    assert error == (
        "runtime.record_to[1]: sentry can be there only once: Sentry's library has one address for the whole program."
    )
    assert read_record_to({"record_to": "jsonl"}).errors == (
        "runtime.record_to: it has to be a list, such as [\"jsonl\"].",
    )
    assert read_record_to({"record_to": None}).errors == ()


def test_a_mistake_is_said_before_the_run_and_by_a_check(tmp_path: Path) -> None:
    document = "runtime:\n  record_to:\n    - {kind: sqlite, pth: runs.db}\n" + STEPS
    result = _run(tmp_path, document=document)
    assert not result.ok
    sentence = "doc.yml: runtime.record_to[0]: sqlite has no setting `pth`. Did you mean `path`?"
    assert result.error == f"Invalid runtime.record_to:\n  - {sentence}"
    assert "prime" not in result.state

    checked = validate(tmp_path / "doc.yml", config=CircuitryConfig(), trust_document=True)
    assert checked["errors"] == [sentence]
    (problem,) = [it for it in checked["problems"] if it["severity"] == "error"]
    assert (problem["code"], problem["document_path"]) == ("invalid-config", "runtime.record_to[0].pth")
    fix = problem["fix"]
    start, end = (fix["span"][at]["offset"] for at in ("start", "end"))
    assert document[:start] + fix["text"] + document[end:] == document.replace("pth", "path")

    of_config = CircuitryConfig.from_dict({"runtime": {"record_to": ["sqlitee"]}})
    (tmp_path / "doc.yml").write_text(STEPS, encoding="utf-8")
    checked = validate(tmp_path / "doc.yml", config=of_config)
    assert checked["errors"] == ["the config: runtime.record_to[0]: there is no recorder 'sqlitee'. Did you mean 'sqlite'?"]
    assert checked["problems"][0]["document_path"] == ""


@pytest.mark.parametrize("kind", [it for it in KINDS.values() if it.extra], ids=lambda it: it.name)
def test_a_missing_library_is_said_before_the_run_with_the_command(
    kind: Any, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    from circuitry.recorders.record_to import check_recorder

    for name in [it for it in sys.modules if it.split(".")[0] in ("requests", "duckdb", "opentelemetry", "redis")]:
        monkeypatch.delitem(sys.modules, name)
    for name in ("psycopg", "psycopg2", "mssql_python", "pyodbc"):
        monkeypatch.setitem(sys.modules, name, None)
    monkeypatch.setattr("importlib.util.find_spec", lambda name, package=None: None)
    (entry,) = read_record_to({"record_to": [kind.name]}).entries
    ready = check_recorder(entry, {})
    assert not ready.ok
    assert any(it.startswith("library:") for it in ready.missing)
    assert ready.message is not None
    assert " install " in ready.message or " inject " in ready.message


@pytest.mark.parametrize("kind", [it for it in KINDS.values() if it.one_of or any(s.needed for s in it.settings)], ids=lambda it: it.name)  # fmt: skip
def test_what_is_needed_is_said_before_the_run(kind: Any, monkeypatch: pytest.MonkeyPatch) -> None:
    from circuitry.recorders.record_to import check_recorder

    for setting in kind.settings:
        for variable in setting.variables:
            monkeypatch.delenv(variable, raising=False)
    (entry,) = read_record_to({"record_to": [kind.name]}).entries
    said = check_recorder(entry, {}).message or ""
    for setting in kind.settings:
        if setting.needed:
            wanted = f"runtime.record_to[0]: {kind.name} needs `{setting.name}`, or the variable {setting.variables[0]}"
            assert wanted in said
            monkeypatch.setenv(setting.variables[0], "https://db:1" if setting.schemes else "a=b")
            assert wanted not in (check_recorder(entry, {}).message or "")
    for names in kind.one_of:
        assert " and ".join(f"`{name}`" for name in names) in said


def test_an_address_in_the_environment_and_a_secret_that_is_not_there_are_said_before_the_run(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setenv("REDIS_URL", "redis:hunter2")
    result = _run(tmp_path, ["redis", {"kind": "jsonl", "path": {"secret": "file"}}])
    assert not result.ok
    assert result.error is not None
    assert "runtime.record_to[0]: the variable REDIS_URL can't be read as an address." in result.error
    assert "runtime.record_to[1]: the secret 'file' isn't in runtime.secrets" in result.error
    assert "hunter2" not in result.error


OWN = '''
import json, pathlib

class Recorder:
    name = "mine"

    def on_run_start(self, *, state, context):
        self.settings = context.runtime_config["runtime_plugins"]["mine"]
        self._tell("start")

    def _tell(self, event, **more):
        with pathlib.Path(self.settings["to"]).open("a") as file:
            file.write(json.dumps([event, self.settings, more]) + "\\n")

    def on_effect_complete(self, *, state, context, effect_path, effect_result):
        assert context.runtime_config["runtime_plugins"]["mine"] is self.settings
        self._tell(effect_path)

    def on_run_success(self, *, state, context):
        raise RuntimeError("cannot say " + self.settings["token"])

    def on_run_failure(self, *, state, context, error):
        self._tell("failure")
'''


def test_one_of_your_own_gets_its_settings_as_they_are(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    (tmp_path / "own_recorder_1327.py").write_text(OWN, encoding="utf-8")
    monkeypatch.syspath_prepend(str(tmp_path))
    monkeypatch.setenv("TOKEN_1327", "hunter2")
    own = {"module": "own_recorder_1327:Recorder", "level": 3, "deep": {"a": [1, None]}, "token": {"secret": "t"}}
    result = _run(
        tmp_path,
        [{**own, "to": "a.txt"}, {**own, "to": "b.txt"}],
        runtime={"secrets": {"t": {"env": "TOKEN_1327"}}, "runtime_plugins": {"other": {"x": 1}}},
    )
    assert result.ok, result.error
    assert result.state["runtime"]["plugins"]["loaded"] == ["mine", "mine (2)"]
    for name in ("a.txt", "b.txt"):
        lines = _lines(tmp_path / name)
        assert [line[0] for line in lines] == ["start", "prime.say", "prime.bye", "prime"]
        assert lines[0][1] == {"level": 3, "deep": {"a": [1, None]}, "token": "hunter2", "to": name}
    last = result.state["runtime"]["plugins"]["events"][-1]
    assert last == {
        "plugin": "mine (2)", "hook": "on_run_success", "ok": False, "error": "cannot say [secret:t]",
    }  # fmt: skip
    assert "hunter2" not in json.dumps(result.state, default=str)


def test_a_module_that_is_not_there_is_said_before_the_run(tmp_path: Path) -> None:
    result = _run(tmp_path, [{"module": "not_there_1327"}])
    assert not result.ok
    assert result.error is not None
    assert "runtime.record_to[0]: There is no recorder 'not_there_1327': Python finds no module" in result.error
    went_on = _run(tmp_path, [{"module": "not_there_1327"}], skip_preflight=True)
    assert went_on.ok
    (warning,) = went_on.warnings
    assert warning.endswith("The run goes on without it.")


def test_a_recorder_that_fails_never_ends_the_run(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    (tmp_path / "file").write_text("", encoding="utf-8")
    at_first = _run(tmp_path, [{"kind": "sqlite", "path": "file/runs.db"}, "jsonl"])
    assert at_first.ok
    assert ("sqlite", "on_run_start", False) in _events(at_first)
    assert ("jsonl", "on_run_success", True) in _events(at_first)

    told = []

    def fails(self: SqlitePlugin, *, effect_path: str, **_: Any) -> None:
        told.append((self.name, effect_path))
        raise OSError("the disk is full")

    monkeypatch.setattr(SqlitePlugin, "on_effect_complete", fails)
    in_the_middle = _run(tmp_path, ["sqlite", "jsonl"])
    assert in_the_middle.ok
    assert told == [("sqlite", "prime.say"), ("sqlite", "prime.bye"), ("sqlite", "prime")]
    assert _rows(tmp_path / "circuitry-runs.db") == [("success", None, '{"who": "Ada"}')]


def test_a_recorder_that_hangs_holds_the_run_up_as_before(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    """Nothing gives up on it: a run waits for what it writes down."""
    hangs, goes_on = threading.Event(), threading.Event()

    def waits(self: SqlitePlugin, **_: Any) -> None:
        hangs.set()
        assert goes_on.wait(30), "nobody let it go on"

    monkeypatch.setattr(SqlitePlugin, "on_run_start", waits)
    results: list[RunResult] = []
    thread = threading.Thread(target=lambda: results.append(_run(tmp_path, ["sqlite"])), daemon=True)
    thread.start()
    assert hangs.wait(30), "the recorder was never told"
    time.sleep(0.05)
    assert not results
    goes_on.set()
    thread.join(30)
    assert results
    assert results[0].ok


def test_a_run_that_fails_before_its_settings_are_known_is_written_down(tmp_path: Path) -> None:
    result = _run(tmp_path, ["jsonl", "zzz"], document="effects: [")
    assert not result.ok
    assert [line["event"] for line in _lines(tmp_path / "circuitry-runs.jsonl")] == ["run_start", "run_failure"]
    assert result.state["runtime"]["plugins"]["configured"] == ["jsonl"]


def test_the_page_of_a_recorder_and_the_list_of_all() -> None:
    runner = CliRunner()
    page = runner.invoke(app, ["info", "recorder:SQLite"])
    assert page.exit_code == 0
    assert "db_path" in page.output
    told = json.loads(runner.invoke(app, ["info", "recorder:azure-blob", "--json"]).output)
    assert told["name"] == "azure_blob"
    assert told["libraries"] == ["azure-storage-blob", "azure-identity"]
    wrong = runner.invoke(app, ["info", "recorder:sqlit"])
    assert wrong.exit_code == 1
    assert "No recorder is called 'sqlit'. Did you mean 'sqlite'?" in " ".join(wrong.output.split())

    listed = json.loads(runner.invoke(app, ["list", "--extensions", "--json"]).output)
    assert [it["name"] for it in listed["recorders"]] == list(KINDS)
    assert {it["status"] for it in listed["recorders"]} == {"compiled-in (default-open)"}


def test_the_doctor_checks_each_entry(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.delenv("LOKI_URL", raising=False)
    config = tmp_path / "config.json"
    config.write_text(
        json.dumps(
            {
                "enabled_adapters": [], "enabled_tools": [], "enabled_plugins": ["jsonl", "loki"],
                "runtime": {"record_to": ["jsonl", "loki", "sqlite"]},
            }
        ),
        encoding="utf-8",
    )  # fmt: skip
    result = CliRunner(env={"COLUMNS": "300"}).invoke(app, ["doctor", "-c", str(config)])
    assert result.exit_code == 1
    said = result.output[result.output.index("Recorders (configured)") :]
    assert "needs `url`, or the variable LOKI_URL" in " ".join(said.split())
    assert "not enabled" in said


def test_what_is_no_text_in_plugins_of_the_config_is_an_error_and_no_crash() -> None:
    config = CircuitryConfig.from_dict({"plugins": [1]})
    with pytest.raises(ValueError, match="Plugins must be strings"):
        resolve_effective_settings(cfg=config, orch={"plugins": [KINDS["sqlite"].module]})


@pytest.mark.parametrize(
    "wrong", [[1], [{"kind": "sqlite"}], "jsonl"], ids=["a number", "the new form in the old list", "a text"]
)
@pytest.mark.parametrize("command", ["check", "run", "doctor", "list"])
def test_what_plugins_of_a_config_cant_be_is_said_by_every_command(
    command: str, wrong: object, tmp_path: Path
) -> None:
    (tmp_path / "doc.yml").write_text("effects: [{name: a, type: yield, template: hi}]\n", encoding="utf-8")
    config = tmp_path / "config.json"
    config.write_text(json.dumps({"plugins": wrong}), encoding="utf-8")
    args = {"doctor": [], "list": ["--extensions"]}.get(command, [str(tmp_path / "doc.yml")])
    result = CliRunner(env={"COLUMNS": "400"}).invoke(app, [command, *args, "-c", str(config)])
    assert result.exit_code == 1
    said = " ".join(result.output.split())
    assert f"{config}: 'plugins' has something in it that isn't the name of a module." in said
    assert "goes into runtime.record_to." in said


def test_a_global_config_with_such_plugins_isnt_passed_over(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Or the runs would go on without the model that is set in it."""
    config = tmp_path / "config.json"
    config.write_text(json.dumps({"default_model": "mine", "plugins": [{"kind": "sqlite"}]}), encoding="utf-8")
    monkeypatch.setattr(config_module, "GLOBAL_CONFIG_PATH", config)
    monkeypatch.chdir(tmp_path)
    with pytest.raises(ConfigError, match=f"{re.escape(str(config))}: 'plugins' has something in it"):
        resolve_config(cwd=tmp_path)


def test_a_check_with_such_a_config_from_a_program_is_an_error_and_no_crash(tmp_path: Path) -> None:
    (tmp_path / "doc.yml").write_text("effects: [{name: a, type: yield, template: hi}]\n", encoding="utf-8")
    config = CircuitryConfig.from_dict({"plugins": [{"kind": "sqlite"}]})
    report = validate(tmp_path / "doc.yml", config=config, skip_preflight=True)
    assert report["errors"] == [
        "Plugins must be strings. A recorder with its settings goes into runtime.record_to."
    ]
