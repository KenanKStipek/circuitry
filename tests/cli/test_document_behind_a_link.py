"""A document behind a link that can't be read. macOS opens it all the same,
and Python before 3.13 can't say where it leads (#1010)."""

from __future__ import annotations

import json
from pathlib import Path

import pytest
from link_support import forbid_reading
from typer.testing import CliRunner

from circuitry.cli.app import app
from circuitry.cli.config import CircuitryConfig
from circuitry.cli.runtime_shim import RunRequest, run, validate


@pytest.fixture
def linked(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Path:
    """One that uses another, each by such a link."""
    use = {"type": "use", "name": "u", "path": "child-link.yml", "outputs": {"v": "prime.y.value"}}
    texts = {"child": {"type": "yield", "name": "y", "template": "hello"}, "parent": use}
    for name, effect in texts.items():
        (tmp_path / f"{name}.yml").write_text(json.dumps({"effects": [effect]}), encoding="utf-8")
        (tmp_path / f"{name}-link.yml").symlink_to(f"{name}.yml")
        forbid_reading(tmp_path / f"{name}-link.yml", monkeypatch)
    (tmp_path / "profiles").mkdir()
    (tmp_path / "profiles" / "p.yml").write_text("effects: {}", encoding="utf-8")
    return tmp_path / "parent-link.yml"


def test_it_runs_like_any_other(linked: Path) -> None:
    result = run(
        RunRequest(
            orchestration_path=linked,
            state_path=None,
            out_path=None,
            dry_run=False,
            validate_only=False,
            config=CircuitryConfig(default_adapter="ollama", default_model="m"),
            trust_document=True,
            profile_name="p",
        )
    )
    assert result.ok, result.error
    assert result.state["prime"]["u"]["value"] == {"v": "hello"}
    assert validate(linked)["ok"]


def test_the_commands_take_it(linked: Path, tmp_path: Path) -> None:
    config = tmp_path / "config.json"
    config.write_text('{"runtime": {"complexity": {"scoring": {"enabled": true}}}}', encoding="utf-8")
    for command in (["check"], ["score", "--config", str(config)], ["inspect"]):
        result = CliRunner().invoke(app, [command[0], str(linked), *command[1:]])
        assert result.exit_code == 0, (command, result.output)
