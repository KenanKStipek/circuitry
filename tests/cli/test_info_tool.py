"""``cof info tool:<name>``: one tool's page, from its table of parameters."""

from __future__ import annotations

import json
import re
from pathlib import Path

import pytest
from click.testing import Result
from typer.testing import CliRunner

from circuitry.cli.app import app
from circuitry.plugins.factory import PLUGIN_REGISTRY
from circuitry.plugins.tool_page import tool_json
from circuitry.plugins.tool_params import params_of


def _cof(*args: str) -> Result:
    return CliRunner().invoke(app, list(args))


def _words(result: Result) -> str:
    """What was printed, on one line and without colors."""
    return " ".join(re.sub(r"\x1b\[[0-9;]*m", "", result.output).split())


def test_the_page_has_the_needs_the_parameters_and_an_example() -> None:
    result = _cof("info", "tool:gzip")
    assert result.exit_code == 0
    page = _words(result)
    assert "Compresses and expands gzip." in page
    assert "electricity doesn't have it yet" in page
    for param in params_of("gzip").params:
        assert param.name in page
    assert "- type: tool name: smaller provider: gzip" in page


def test_as_json_it_is_the_tools_part_of_the_file_for_programs() -> None:
    result = _cof("info", "tool:notion", "--json")
    assert json.loads(result.output) == {"name": "notion", **tool_json(params_of("notion"))}


def test_a_tool_that_isnt_there_is_an_error_with_a_hint() -> None:
    result = _cof("info", "tool:notin")
    assert result.exit_code == 1
    assert "No tool is called 'notin'. Did you mean 'notion'?" in _words(result)


def test_a_tools_name_alone_says_how_to_ask() -> None:
    result = _cof("info", "notion")
    assert result.exit_code == 1
    assert "run cof info tool:notion" in _words(result)


def test_a_source_called_tool_still_works(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    folder = tmp_path / "mine"
    folder.mkdir()
    (folder / "notion.yml").write_text(
        "effects:\n  - {name: now, type: tool, provider: clock}\n", encoding="utf-8"
    )
    source = {"type": "folder", "name": "tool", "path": str(folder)}
    config = tmp_path / "config.json"
    config.write_text(
        json.dumps({"runtime": {"library": {"sources": [source]}}}), encoding="utf-8"
    )
    monkeypatch.chdir(tmp_path)
    result = _cof("info", "tool:notion", "--json", "--config", str(config))
    assert result.exit_code == 0, result.output
    assert "complexity" in json.loads(result.output)


def test_the_list_of_extensions_has_each_tools_parameters() -> None:
    result = _cof("list", "--extensions", "--json")
    tools = {tool["name"]: tool for tool in json.loads(result.output)["tool_plugins"]}
    assert set(tools) == set(PLUGIN_REGISTRY)
    for name, tool in tools.items():
        assert {"name", "status"} < tool.keys()
        assert {k: v for k, v in tool.items() if k not in ("name", "status")} == tool_json(
            params_of(name)
        )
