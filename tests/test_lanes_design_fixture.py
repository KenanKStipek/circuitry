"""The osi design fixture `oscilloscope/design/fixtures/lanes/` (issue #941): its document is valid,
each frozen moment still shows what its README says, and no recording machine's path is in it."""

from __future__ import annotations

import importlib.util
import json
import os
import subprocess
import sys
from pathlib import Path
from types import ModuleType

import pytest
from typer.testing import CliRunner

from circuitry.cli.app import app

REPO_ROOT = Path(__file__).resolve().parent.parent
LANES = REPO_ROOT / "oscilloscope" / "design" / "fixtures" / "lanes"
ENGINES = ("cof", "electricity")


@pytest.fixture(scope="module")
def recorder() -> ModuleType:
    script = REPO_ROOT / "oscilloscope" / "scripts" / "record_fixtures.py"
    spec = importlib.util.spec_from_file_location("record_fixtures", script)
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    # Its dataclasses look their own module up while the class is being made.
    sys.modules[spec.name] = module
    spec.loader.exec_module(module)
    return module


def _state(path: Path) -> dict:
    return json.loads(path.read_text(encoding="utf-8"))


@pytest.mark.parametrize(
    "document", ["change.yml", *sorted(f"parts/{p.name}" for p in (LANES / "parts").glob("*.yml"))]
)
def test_every_document_passes_check(document: str, monkeypatch: pytest.MonkeyPatch) -> None:
    # The documents' prompts go through the staged `pi` in fakes/, as when the fixture is recorded.
    monkeypatch.setenv("PATH", f"{LANES / 'fakes'}{os.pathsep}{os.environ.get('PATH', '')}")
    result = CliRunner().invoke(app, ["check", str(LANES / document)])
    assert result.exit_code == 0, result.output


@pytest.mark.parametrize("engine", ENGINES)
@pytest.mark.parametrize("moment", ["build", "check", "verify"])
def test_a_frozen_moment_shows_its_calls_running(recorder: ModuleType, engine: str, moment: str) -> None:
    directory = LANES / engine / moment
    state = _state(directory / "state.live.json")
    events = (directory / "events.jsonl").read_text(encoding="utf-8").splitlines()
    assert recorder.LANES_MOMENTS[moment](state)
    assert recorder._events_agree(state, events)


@pytest.mark.parametrize("engine", ENGINES)
def test_the_ended_run_has_one_failed_check_and_every_phase(recorder: ModuleType, engine: str) -> None:
    prime = _state(LANES / engine / "ended" / "state.json")["prime"]
    nodes = recorder._lanes_nodes(prime)
    assert all(node["meta"].get("completed_at") for node in nodes.values())
    failed = [path for path, node in nodes.items() if node["meta"].get("error")]
    assert failed == ["prime.check.sweep.checks.iter_1.each_check.iter_3.run_check"]
    phases = ["intake", "plan", "setup", "build", "check", "fix", "verify", "ship", "release", "report"]
    assert [key for key in prime if key in phases] == phases


def test_fix_did_work_in_four_of_the_ten_history_runs() -> None:
    states = [_state(path) for path in LANES.glob("hist/run-h*/state.live.json")]
    assert len(states) == 10
    assert sum("fix_findings" in state["prime"]["fix"]["anything_to_fix"] for state in states) == 4
    # Usual times come from earlier runs of the very same document.
    ended = _state(LANES / "cof" / "ended" / "state.json")
    hashes = {state["runtime"]["last_run"]["document_hash"] for state in [*states, ended]}
    assert len(hashes) == 1


def test_no_recorded_file_names_the_recording_machine(recorder: ModuleType, tmp_path: Path) -> None:
    assert recorder.check_no_leaked_paths() == 0
    (tmp_path / "state.json").write_text('{"cwd": "/Users/someone/work"}', encoding="utf-8")
    assert recorder._report_leaked_paths(tmp_path) == 1


def test_git_ignores_none_of_the_files() -> None:
    files = [str(path) for path in LANES.rglob("*") if path.is_file() and "__pycache__" not in path.parts]
    ignored = subprocess.run(
        ["git", "check-ignore", "--no-index", "--stdin"],
        input="\n".join(files),
        capture_output=True,
        text=True,
        cwd=REPO_ROOT,
        check=False,
    )
    assert ignored.returncode == 1, ignored.stdout
