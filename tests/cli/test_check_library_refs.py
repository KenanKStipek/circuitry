"""A `use: ref:` that no library has is found before the run (#1056): by `cof
check`, the TUI's Validate view and the MCP server's check, and by the preflight
of `cof run`. What both engines do in a run is in
``tests/conformance/test_library_documents_parity.py``.
"""

from __future__ import annotations

import json
import os
import re
import subprocess
import sys
from pathlib import Path
from typing import Any

import pytest

from circuitry.cli.config import CircuitryConfig
from circuitry.cli.orchestration_loader import load_orchestration_file
from circuitry.cli.registry import _curation_dir
from circuitry.cli.runtime_shim import validate
from circuitry.core.library_ref import RefProblem, check_use_refs
from circuitry.mcp import server
from circuitry.tui.diagnostics import validate_report

NOWHERE = (
    "Use effect 'u': ref 'nowhere' did not resolve in any configured library source (curation). "
    "Run `cof list` to see available entries."
)
MISSING = {"type": "use", "name": "u", "ref": "nowhere"}
FIRST = {"type": "yield", "name": "first", "template": "ran"}


def _write(file: Path, *effects: dict[str, Any], **document: Any) -> Path:
    file.parent.mkdir(parents=True, exist_ok=True)
    file.write_text(json.dumps({"effects": list(effects), **document}), encoding="utf-8")
    return file


def _cof(folder: Path, *args: str) -> tuple[int, str]:
    """What the command says, without colors and line breaks."""
    credentials = ("OPENAI_API_KEY", "CYBERDINER_TOKEN", "CYBERDINER_EXPO_URL")
    env = {key: value for key, value in os.environ.items() if key not in credentials}
    env |= {"HOME": str(folder / "home"), "COLUMNS": "200"}
    command = [sys.executable, "-m", "circuitry.cli.app", *args]
    result = subprocess.run(
        command, cwd=folder, env=env, capture_output=True, text=True, timeout=120, check=False
    )
    said = re.sub(r"\x1b\[[0-9;]*m", "", result.stdout + result.stderr)
    return result.returncode, " ".join(said.split())


def test_check_and_run_say_it_and_skip_preflight_skips_it(tmp_path: Path) -> None:
    _write(tmp_path / "doc.yml", FIRST, MISSING)
    code, said = _cof(tmp_path, "check", "doc.yml")
    assert code == 1 and NOWHERE in said
    code, said = _cof(tmp_path, "check", "doc.yml", "--skip-preflight")
    assert code == 0 and "nowhere" not in said

    code, said = _cof(tmp_path, "run", "doc.yml", "--out", "out.json")
    assert code == 1 and f"Preflight failed: library_ref:nowhere: not ready — {NOWHERE}" in said
    assert ".." not in said.split("Preflight failed", 1)[1]
    assert not (tmp_path / "out.json").exists()
    code, said = _cof(tmp_path, "run", "doc.yml", "--out", "out.json", "--skip-preflight")
    assert code == 1 and "Preflight" not in said
    prime = json.loads((tmp_path / "out.json").read_text(encoding="utf-8"))["prime"]
    # The step has the same words, at its turn.
    assert prime["first"]["value"] == "ran" and prime["u"]["meta"]["error"] == NOWHERE


def test_what_an_on_error_absorbs_is_a_warning(tmp_path: Path) -> None:
    said = validate(
        _write(tmp_path / "doc.yml", {**MISSING, "on_error": "skip"}), config=CircuitryConfig()
    )
    assert said["ok"] and said["warnings"] == [NOWHERE]
    # One place where nothing absorbs it is enough, whichever comes first.
    group = {"type": "dynamic", "name": "group", "on_error": "continue", "effects": [MISSING]}
    for steps in ([group, MISSING], [MISSING, group]):
        assert check_use_refs({"effects": steps}) == [RefProblem("nowhere", NOWHERE)]


def test_the_validate_view_and_the_mcp_server_say_the_same(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.chdir(tmp_path)
    document = _write(tmp_path / "doc.yml", MISSING)
    report = validate_report(document, config=CircuitryConfig(), trust_document=True)
    assert [issue.message for issue in report.of_kind("preflight")] == [NOWHERE]
    assert validate_report(document, config=CircuitryConfig(), skip_preflight=True).ok
    said = server._validate_orchestration_impl(str(document))
    assert not said["ok"] and NOWHERE in said["errors"][0]

    _write(document, {**MISSING, "on_error": "skip"})
    report = validate_report(document, config=CircuitryConfig(), trust_document=True)
    assert report.ok and NOWHERE in report.warnings
    said = server._validate_orchestration_impl(str(document))
    assert said["ok"] and NOWHERE in said["warnings"]


def test_a_library_that_the_document_itself_names(tmp_path: Path) -> None:
    """Where a run applies it: in a document of the user's own."""
    _write(tmp_path / "shelf" / "mine.yml", FIRST)
    sources = [{"type": "folder", "name": "shelf", "path": str(tmp_path / "shelf")}]
    document = _write(
        tmp_path / "doc.yml",
        {"type": "use", "name": "u", "ref": "mine"},
        runtime={"library": {"sources": sources}},
    )
    config = CircuitryConfig()
    assert validate(document, config=config, trust_document=True)["ok"]
    assert validate_report(document, config=config, trust_document=True).ok
    assert not validate(document, config=config)["ok"]
    assert not validate_report(document, config=config).ok


def test_a_circle_of_documents_ends(tmp_path: Path) -> None:
    _write(tmp_path / "b.yml", {"type": "use", "name": "back", "path": "a.yml"}, MISSING)
    root = _write(tmp_path / "a.yml", {"type": "use", "name": "there", "path": "b.yml"})
    found = check_use_refs(json.loads(root.read_text(encoding="utf-8")), root_path=root)
    assert found == [RefProblem("nowhere", NOWHERE)]


def test_a_librarys_link_to_a_file_of_the_users_is_left_to_the_run(tmp_path: Path) -> None:
    """Whether the document may follow it is asked first. Whether there is a file
    at its end makes no difference to what it is told."""
    shelf = tmp_path / "shelf"
    entry = _write(shelf / "entry.yml", {"type": "use", "name": "u", "ref": "link"}, MISSING)
    (shelf / "link.yml").symlink_to(tmp_path / "users.yml")
    runtime = {"library": {"sources": [{"type": "folder", "name": "shelf", "path": str(shelf)}]}}
    orch = json.loads(entry.read_text(encoding="utf-8"))
    for there in (False, True):
        if there:
            _write(tmp_path / "users.yml", FIRST)
        found = check_use_refs(orch, root_path=entry, runtime=runtime, came_in=shelf)
        assert [problem.ref for problem in found] == ["nowhere"], there


BUNDLED = sorted(str(file.relative_to(_curation_dir())) for file in _curation_dir().rglob("*.yml"))


def test_no_bundled_document_names_one_that_is_missing() -> None:
    assert BUNDLED
    for name in BUNDLED:
        file = _curation_dir() / name
        assert check_use_refs(load_orchestration_file(file), root_path=file) == [], name
