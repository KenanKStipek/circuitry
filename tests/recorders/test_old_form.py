"""The old lists of modules go on working, and say what to write in their place (#1327)."""

from __future__ import annotations

import json
from pathlib import Path
from typing import Any

import pytest

from circuitry.cli.config import CircuitryConfig
from circuitry.cli.runtime_shim import RunRequest, RunResult, run, validate
from circuitry.core.yaml_load import read_yaml
from circuitry.recorders.kinds import KINDS
from circuitry.recorders.old_form import old_form_warning
from circuitry.recorders.record_to import read_record_to
from circuitry.recorders.settings import settings_of

SQLITE, JSONL = KINDS["sqlite"].module, KINDS["jsonl"].module
STEPS = "effects:\n  - {name: say, type: yield, template: hi}\n"
END = "The old form goes on working."


def _run(document: Path, config: CircuitryConfig) -> RunResult:
    return run(
        RunRequest(
            orchestration_path=document, state_path=None, out_path=None, dry_run=False, validate_only=False,
            verbose=False, config=config, trust_document=True,
        )
    )  # fmt: skip


@pytest.fixture(autouse=True)
def here(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.chdir(tmp_path)
    for kind in KINDS.values():
        for setting in kind.settings:
            for variable in setting.variables:
                monkeypatch.delenv(variable, raising=False)


def test_a_config_is_told_once_what_to_write(tmp_path: Path) -> None:
    document = tmp_path / "doc.yml"
    document.write_text(STEPS, encoding="utf-8")
    settings = {
        "plugins": [SQLITE, JSONL],
        "enabled_plugins": [SQLITE, JSONL],
        "runtime": {"runtime_plugins": {"sqlite": {"db_path": "runs.db", "store_raw": "no", "unknown": 1}}},
    }
    wanted = {"record_to": [{"kind": "sqlite", "path": "runs.db", "store_raw": False}, "jsonl"]}
    said = (
        "the config: 'plugins' and runtime.runtime_plugins are the old way to say what writes a run down. "
        f"In its place, write {json.dumps({'runtime': wanted})}. {END}"
    )
    result = _run(document, CircuitryConfig.from_dict(settings))
    assert result.warnings == [said]
    assert result.state["runtime"]["plugins"]["loaded"] == ["sqlite", "jsonl-file"]
    assert validate(document, config=CircuitryConfig.from_dict(settings))["warnings"] == [said]
    # What it says to write works, and the same list lets it be loaded.
    new = _run(document, CircuitryConfig.from_dict({**settings, "plugins": [], "runtime": wanted}))
    assert new.warnings == []
    assert new.state["runtime"]["plugins"]["loaded"] == ["sqlite", "jsonl"]


def test_both_forms_of_the_same_recorder_record_once(tmp_path: Path) -> None:
    document = tmp_path / "doc.yml"
    document.write_text(STEPS, encoding="utf-8")
    config = CircuitryConfig.from_dict(
        {
            "plugins": [f"{JSONL}:plugin"],
            "runtime": {
                "record_to": [{"kind": "jsonl", "path": "new.jsonl"}],
                "runtime_plugins": {"jsonl-file": {"path": "old.jsonl"}},
            },
        }
    )
    result = _run(document, config)
    assert result.warnings == [
        ("'plugins' and runtime.record_to both name jsonl. What runtime.record_to says counts, and it "
        "records once. Take jsonl out of 'plugins'.")
    ]
    assert result.state["runtime"]["plugins"]["loaded"] == ["jsonl"]
    assert not (tmp_path / "old.jsonl").exists()
    assert len((tmp_path / "new.jsonl").read_text(encoding="utf-8").splitlines()) == 4


def test_a_password_is_not_in_what_to_write(monkeypatch: pytest.MonkeyPatch) -> None:
    runtime = {"runtime_plugins": {"postgres": {"dsn": "postgresql://u:hunter2@db/runs"}}}
    said = old_form_warning("c.json", [KINDS["postgres"].module], runtime, own_runtime=runtime)
    assert said is not None
    assert "hunter2" not in said
    assert said.fix is None
    new = json.loads(said[said.index("{") : said.rindex("}") + 1])["runtime"]
    assert new == {
        "record_to": [{"kind": "postgres", "url": {"secret": "postgres_url"}}],
        "secrets": {"postgres_url": {"env": "DATABASE_URL"}},
    }
    assert not read_record_to(new).errors

    monkeypatch.setenv("CRDB_URL", "postgresql://other/runs")
    runtime = {"runtime_plugins": {"cockroachdb": {"dsn": "postgresql://db/runs"}}}
    said = old_form_warning("c.json", [KINDS["cockroachdb"].module], runtime, own_runtime=runtime)
    assert said is not None
    assert said.fix is None, "the run would write somewhere else than today"
    assert "The variable CRDB_URL counts before `url` today; in the new form, what stands there does." in said


@pytest.mark.parametrize(
    ("name", "setting", "value"),
    [
        *(
            (kind.name, setting.name, f"{scheme}://hunter3@host/a")
            for kind in KINDS.values()
            for setting in kind.settings
            for scheme in setting.schemes[:1]
        ),
        ("nats", "url", "nats://hunt/hunter3@host:4222"),
        ("postgres", "url", "postgresql://u:hunt/hunter3@db/runs"),
        ("azure_blob", "account_url", "https://name.blob.core.windows.net/?sig=hunter3"),
        ("memcached", "url", "u:hunter3@host:11211"),
        ("surrealdb", "token", "hunter3"),
    ],
)
def test_no_login_in_an_address_is_in_what_to_write(name: str, setting: str, value: str) -> None:
    """NATS and Sentry write a token without a `:` after it, as others write a user."""
    kind = KINDS[name]
    runtime = {"runtime_plugins": {kind.name_in_old_form: {setting: value}}}
    said = old_form_warning("c.json", [kind.module], runtime, own_runtime=runtime)
    assert said is not None
    assert "hunter3" not in said
    assert said.fix is None
    new = json.loads(said[said.index("{") : said.rindex("}") + 1])["runtime"]
    (secret,) = new["secrets"]
    assert new["record_to"] == [{"kind": name, setting: {"secret": secret}}]
    assert not read_record_to(new).errors


def test_a_key_among_the_settings_of_a_library_is_not_in_what_to_write(monkeypatch: pytest.MonkeyPatch) -> None:
    config = {
        "ssl.key.pem": "hunter3",
        "ssl.key.password": "hunter3",
        "sasl.jaas.config": "a hunter3;",
        "http.proxy": "http://u:hunter3@proxy",
        "acks": 1,
    }
    runtime = {"runtime_plugins": {"kafka": {"brokers": "b:1", "producer_config": config}}}
    said = old_form_warning("c.json", [KINDS["kafka"].module], runtime, own_runtime=runtime)
    assert said is not None
    assert "hunter3" not in said
    new = json.loads(said[said.index("{") : said.rindex("}") + 1])["runtime"]
    found = read_record_to(new)
    assert (found.errors, found.warnings) == ((), ())
    # What it says to write gives the library the same.
    for name in config.keys() - {"acks"}:
        monkeypatch.setenv(new["secrets"][f"kafka_{name.replace('.', '_')}"]["env"], str(config[name]))
    (entry,) = found.entries
    assert settings_of(KINDS["kafka"], new, entry=entry.settings)["producer_config"] == config


def test_one_of_your_own_is_named_by_its_module() -> None:
    said = old_form_warning("c.json", ["mine:Recorder"], {"runtime_plugins": {"mine": {"a": "hunter2"}}})
    assert said == (
        "c.json: 'plugins' is the old way to say what writes a run down. In its place, write "
        '{"runtime": {"record_to": [{"module": "mine:Recorder"}]}}. The settings of your own recorder go '
        f"beside its `module`: runtime.runtime_plugins has mine. {END}"
    )
    assert old_form_warning("c.json", [], {"runtime_plugins": {"sqlite": {}}}) is None


@pytest.mark.parametrize(
    ("name", "old", "new"),
    [
        (
            "doc.yml",
            f"name: a\nplugins:\n  - {SQLITE}\n  - {JSONL}\n" + STEPS,
            "name: a\nruntime:\n  record_to:\n    - sqlite\n    - jsonl\n" + STEPS,
        ),
        (
            "doc.yml",
            (f"plugins: [{SQLITE}]\n# Why.\nruntime:\n  limits: {{tokens: 3}}\n  runtime_plugins:\n"
            f"    sqlite:\n      db_path: 'a b.db'\n      store_raw: \"yes\"\n  state: {{prompt_sent: full}}\n{STEPS}"),
            ("# Why.\nruntime:\n  limits: {tokens: 3}\n  record_to:\n"
            f"    - {{kind: sqlite, path: a b.db, store_raw: true}}\n  state: {{prompt_sent: full}}\n{STEPS}"),
        ),
        (
            "doc.yml",
            f"{STEPS}runtime: # Mine.\n    limits: {{tokens: 3}}\nplugins: [{JSONL}, 'mine:Recorder']",
            (f"{STEPS}runtime: # Mine.\n    record_to:\n      - jsonl\n      - {{module: 'mine:Recorder'}}\n"
            "    limits: {tokens: 3}\n"),
        ),
        (
            "doc.yml",
            (f"runtime: {{runtime_plugins: {{sqlite: {{db_path: a.db}}}}, limits: {{tokens: 3}}}}\n"
            f"plugins: [{SQLITE}]\n{STEPS}"),
            'runtime: {"record_to": [{"kind": "sqlite", "path": "a.db"}], limits: {tokens: 3}}\n' + STEPS,
        ),
        (
            "doc.json",
            f'{{"plugins": ["{SQLITE}"], "effects": [{{"type": "yield", "name": "a", "template": "b"}}]}}',
            '{"runtime": {"record_to": ["sqlite"]}, "effects": [{"type": "yield", "name": "a", "template": "b"}]}',
        ),
        (
            "doc.json",
            ('{\n  "effects": [{"type": "yield", "name": "a", "template": "b"}],\n'
            f'  "runtime": {{"runtime_plugins": {{"jsonl-file": {{"path": "é.jsonl"}}}}}},\n  "plugins": ["{JSONL}"]\n}}'),
            ('{\n  "effects": [{"type": "yield", "name": "a", "template": "b"}],\n'
            '  "runtime": {"record_to": [{"kind": "jsonl", "path": "é.jsonl"}]}\n}'),
        ),
    ],
)
def test_the_fix_of_a_document_makes_one_that_is_right(tmp_path: Path, name: str, old: str, new: str) -> None:
    document = tmp_path / name
    document.write_text(old, encoding="utf-8")
    checked = validate(document, config=CircuitryConfig(), trust_document=True, skip_preflight=True)
    (problem,) = [it for it in checked["problems"] if it["code"] == "deprecated"]
    assert problem["document_path"] == "plugins"
    fix = problem["fix"]
    start, end = (fix["span"][at]["offset"] for at in ("start", "end"))
    text = old.encode()  # An offset counts bytes.
    fixed = (text[:start] + fix["text"].encode() + text[end:]).decode()
    assert fixed == new

    document.write_text(fixed, encoding="utf-8")
    again = validate(document, config=CircuitryConfig(), trust_document=True, skip_preflight=True)
    assert again["ok"], again["errors"]
    assert [it["code"] for it in again["problems"]] == ["host-setting"]
    before, after = (read_record_to(read_yaml(text).get("runtime")).entries for text in (old, fixed))
    assert before == ()
    assert len(after) == len(read_yaml(old)["plugins"])


@pytest.mark.parametrize(
    ("text", "config"),
    [
        # A comment would be lost.
        (f"plugins:\n  # Mine.\n  - {SQLITE}\n{STEPS}", {}),
        # The settings of the config would be lost.
        (f"plugins: [{SQLITE}]\n{STEPS}", {"runtime_plugins": {"sqlite": {"db_path": "config.db"}}}),
        # Only whoever wrote it knows which settings are of which recorder.
        (f"plugins: [mine]\nruntime: {{runtime_plugins: {{mine: {{a: 1}}}}}}\n{STEPS}", {}),
        # There is a list already.
        (f"plugins: [{SQLITE}]\nruntime: {{record_to: [jsonl]}}\n{STEPS}", {}),
        # Settings of a recorder that the config names.
        (f"plugins: [{SQLITE}]\nruntime: {{runtime_plugins: {{jsonl-file: {{path: a}}}}}}\n{STEPS}", {}),
        # What an anchor has stands in other places, too.
        (f"x: &a [{SQLITE}]\nplugins: *a\n{STEPS}", {}),
    ],
)
def test_there_is_no_fix_where_something_would_be_lost(
    tmp_path: Path, text: str, config: dict[str, Any]
) -> None:
    document = tmp_path / "doc.yml"
    document.write_text(text, encoding="utf-8")
    checked = validate(
        document, config=CircuitryConfig(runtime=config), trust_document=True, skip_preflight=True
    )
    (problem,) = [it for it in checked["problems"] if it["code"] == "deprecated"]
    assert problem["fix"] is None


def test_a_document_that_may_not_set_it_is_not_told_to(tmp_path: Path) -> None:
    document = tmp_path / "doc.yml"
    document.write_text(f"plugins: [{SQLITE}]\n{STEPS}", encoding="utf-8")
    checked = validate(document, config=CircuitryConfig(enabled_plugins=["sqlite"]))
    assert checked["warnings"] == []
