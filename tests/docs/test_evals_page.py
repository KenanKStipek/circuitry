"""The example of docs/evals.md is as the page says (#1319)."""

from __future__ import annotations

import json
import re
from pathlib import Path

from typer.testing import CliRunner

from circuitry.cli.app import app
from circuitry.cli.runtime_shim import validate

ROOT = Path(__file__).resolve().parents[2]
PAGE = (ROOT / "docs" / "evals.md").read_text(encoding="utf-8")
SCHEMA = json.loads((ROOT / "src/circuitry/schema/evals.schema.json").read_text(encoding="utf-8"))


def _blocks(language: str) -> list[str]:
    found = re.findall(r"^```(\w*)\n(.*?)^```", PAGE, re.DOTALL | re.MULTILINE)
    return [text for its, text in found if its == language]


def _write(folder: Path) -> Path:
    document, evals = _blocks("yaml")
    (folder / "refund.yml").write_text(document, encoding="utf-8")
    path = folder / "refund.evals.yml"
    path.write_text(evals, encoding="utf-8")
    return path


def test_the_files_of_the_page_are_good(tmp_path: Path) -> None:
    report = validate(_write(tmp_path))
    assert report["ok"], report["errors"]


def test_without_until_it_says_what_the_page_shows(tmp_path: Path) -> None:
    path = _write(tmp_path)
    lines = [line for line in path.read_text().splitlines() if not line.startswith(("until", "stand_ins"))]
    path.write_text("\n".join(lines))
    (shown,) = [block for block in _blocks("") if "can do something outside" in block]
    result = CliRunner().invoke(app, ["eval", str(path)])
    assert result.exit_code == 2
    said = re.sub(r"\x1b\[[0-9;]*m", "", result.stderr)
    assert said.strip() == shown.partition("\n")[2].strip()


def test_the_page_has_every_key_and_option() -> None:
    from typer.main import get_command

    for key in (*SCHEMA["properties"], *SCHEMA["properties"]["cases"]["items"]["properties"]):
        assert f"| `{key}` |" in PAGE, key
    command = get_command(app).commands["eval"]  # type: ignore[attr-defined]
    for param in command.params:
        for option in param.opts:
            if option.startswith("--") and option != "--help":
                assert f"`{option}`" in PAGE, option
