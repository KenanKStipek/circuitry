"""`cof check` and complexity settings that a run would refuse (#1101)."""

from __future__ import annotations

import json
from pathlib import Path
from typing import Any

import pytest
from typer.testing import CliRunner

from circuitry.cli.app import app
from circuitry.cli.config import CircuitryConfig
from circuitry.cli.runtime_shim import validate

NO_CATCH_ALL = {
    "scoring": {"enabled": True},
    "routing": {"enabled": True, "bands": [{"name": "light", "max": 21, "model": "a"}]},
}
NO_SCORING = {"routing": {"enabled": True, "bands": [{"model": "a"}]}}
UNKNOWN_SIGNAL = {"scoring": {"weights": {"lenght": 1}}}
GOOD = {"scoring": {"enabled": True}}


def document(folder: Path, complexity: Any = None) -> Path:
    body: dict[str, Any] = {"effects": [{"type": "yield", "name": "a", "template": "x"}]}
    if complexity is not None:
        body["runtime"] = {"complexity": complexity}
    path = folder / "plain.json"
    path.write_text(json.dumps(body), encoding="utf-8")
    return path


@pytest.mark.parametrize("complexity", [NO_CATCH_ALL, NO_SCORING, UNKNOWN_SIGNAL])
def test_a_config_that_cant_work_fails_the_check_as_it_fails_the_run(
    complexity: dict[str, Any], tmp_path: Path
) -> None:
    config = tmp_path / "bad.json"
    config.write_text(
        json.dumps({"default_adapter": "ollama", "runtime": {"complexity": complexity}}),
        encoding="utf-8",
    )
    options = [str(document(tmp_path)), "-c", str(config)]
    checked = CliRunner().invoke(app, ["check", "--json", *options])
    ran = CliRunner().invoke(app, ["run", *options])
    assert checked.exit_code == ran.exit_code == 1
    (problem,) = json.loads(checked.stdout)["problems"]
    assert problem["code"] == "invalid-config"
    file, message = problem["message"].split(": ", 1)
    assert file == str(config)
    assert " ".join(message.split()) in " ".join(ran.output.split())


@pytest.mark.parametrize("complexity", [NO_CATCH_ALL, NO_SCORING, UNKNOWN_SIGNAL])
def test_the_documents_own_settings_are_named_with_the_document(
    complexity: dict[str, Any], tmp_path: Path
) -> None:
    (problem,) = validate(document(tmp_path, complexity))["problems"]
    assert problem["message"].startswith("plain.json: runtime.complexity.")
    assert problem["document_path"].startswith("runtime.complexity.")


def test_the_documents_block_goes_instead_of_the_configs(tmp_path: Path) -> None:
    config = CircuitryConfig(runtime={"complexity": NO_CATCH_ALL})
    assert validate(document(tmp_path, GOOD), config=config, skip_preflight=True)["ok"]
