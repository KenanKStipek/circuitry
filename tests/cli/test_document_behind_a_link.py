"""A document behind a link that can't be read. macOS opens it all the same,
and Python before 3.13 can't say where it leads (#1010)."""

from __future__ import annotations

import json
from pathlib import Path
from typing import Any

import pytest
from link_support import forbid_reading
from typer.testing import CliRunner

from circuitry.cli.app import app
from circuitry.cli.config import CircuitryConfig
from circuitry.cli.library_sources import LibraryRegistry
from circuitry.cli.runtime_shim import RunRequest, RunResult, run, validate

HELLO = {"type": "yield", "name": "y", "template": "hello"}
SHELL = {"type": "tool", "name": "say", "provider": "shell", "params": {"command": "echo", "args": ["ran"]}}


def _run(document: Path, **more: Any) -> RunResult:
    return run(
        RunRequest(
            orchestration_path=document,
            state_path=None,
            out_path=None,
            dry_run=False,
            validate_only=False,
            config=CircuitryConfig(default_adapter="ollama", default_model="m"),
            trust_document=True,
            **more,
        )
    )


@pytest.fixture
def folder(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Path:
    """`hello` says hello, `uses` uses that, `shell` runs a program and
    `names` uses `hello-link`. There is such a link to each."""
    documents = {
        "hello": HELLO,
        "uses": {"type": "use", "name": "u", "path": "hello.yml", "outputs": {"v": "prime.y.value"}},
        "names": {"type": "use", "name": "u", "path": "hello-link.yml", "outputs": {"v": "prime.y.value"}},
        "shell": SHELL,
    }
    for name, effect in documents.items():
        (tmp_path / f"{name}.yml").write_text(json.dumps({"effects": [effect]}), encoding="utf-8")
        (tmp_path / f"{name}-link.yml").symlink_to(f"{name}.yml")
        forbid_reading(tmp_path / f"{name}-link.yml", monkeypatch)
    (tmp_path / "profiles").mkdir()
    (tmp_path / "profiles" / "p.yml").write_text("effects: {}", encoding="utf-8")
    return tmp_path


def test_it_runs(folder: Path) -> None:
    for name in ("uses-link", "names"):
        result = _run(folder / f"{name}.yml", profile_name="p")
        assert result.ok, result.error
        assert result.state["prime"]["u"]["value"] == {"v": "hello"}
        assert validate(folder / f"{name}.yml")["ok"]


def test_it_counts_as_a_librarys(folder: Path) -> None:
    """It could be one, and nobody can say."""
    assert LibraryRegistry([]).is_cache_path(folder / "shell-link.yml")
    assert not LibraryRegistry([]).is_cache_path(folder / "shell.yml")
    assert _run(folder / "shell.yml").ok
    refused = _run(folder / "shell-link.yml")
    assert not refused.ok and "nobody has consented to: shell." in str(refused.error)
    assert _run(folder / "shell-link.yml", allow_capabilities=frozenset({"shell"})).ok


def test_the_commands_take_it(folder: Path) -> None:
    config = folder / "config.json"
    config.write_text('{"runtime": {"complexity": {"scoring": {"enabled": true}}}}', encoding="utf-8")
    for command in (["check"], ["score", "--config", str(config)], ["inspect"]):
        result = CliRunner().invoke(app, [command[0], str(folder / "uses-link.yml"), *command[1:]])
        assert result.exit_code == 0, (command, result.output)
