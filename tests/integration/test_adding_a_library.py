"""Somebody installs ``cof`` in one of three ways, runs a step whose library is missing,
does what the message says, and runs the step again.

It installs from PyPI into new folders, so it is opt-in:

    CIRCUITRY_RUN_INTEGRATION=1 pytest -m integration tests/integration/test_adding_a_library.py

It needs ``uv`` on the PATH to build the wheel, and ``pipx`` for its way.
"""

from __future__ import annotations

import json
import os
import re
import shutil
import subprocess
import sys
from collections.abc import Callable
from dataclasses import dataclass
from pathlib import Path

import pytest

pytestmark = [
    pytest.mark.integration,
    pytest.mark.skipif(
        os.environ.get("CIRCUITRY_RUN_INTEGRATION") != "1", reason="set CIRCUITRY_RUN_INTEGRATION=1"
    ),
]

ROOT = Path(__file__).resolve().parents[2]
ON_WINDOWS = os.name == "nt"
FEED = '<rss version="2.0"><channel><title>News</title><item><title>It works</title></item></channel></rss>'
STEP = "effects:\n  - {type: tool, name: news, provider: rss, params: {url: feed.xml}}\n"


@pytest.fixture(scope="module")
def wheel(tmp_path_factory: pytest.TempPathFactory) -> Path:
    if shutil.which("uv") is None:
        pytest.skip("no uv here")
    folder = tmp_path_factory.mktemp("wheel")
    source = folder / "source"
    source.mkdir()
    for name in ("pyproject.toml", "README.md", "LICENSE"):
        shutil.copy(ROOT / name, source)
    for name in ("src", "man"):
        shutil.copytree(ROOT / name, source / name, ignore=shutil.ignore_patterns("*.egg-info", "__pycache__"))
    subprocess.run(["uv", "build", "--wheel", "-o", folder, source], check=True, timeout=600)
    [built] = folder.glob("*.whl")
    return built


@dataclass
class Computer:
    """A home folder, and what runs there."""

    home: Path
    env: dict[str, str]

    def run(self, *command: str | Path) -> str:
        """What *command* prints. It has to succeed."""
        done = self.start([str(word) for word in command])
        assert done.returncode == 0, f"{command}\n{done.stdout}\n{done.stderr}"
        return done.stdout

    def start(self, command: list[str]) -> subprocess.CompletedProcess[str]:
        return subprocess.run(
            command, env=self.env, cwd=self.home, capture_output=True, text=True, encoding="utf-8",
            timeout=600, check=False,
        )  # fmt: skip

    def type(self, line: str) -> None:
        """Runs *line* as somebody does who has copied it into a terminal."""
        # (PowerShell, as cmd is in the tests of the quoting.)
        shell = ["powershell", "-NoProfile", "-Command"] if ON_WINDOWS else ["sh", "-c"]
        self.run(*shell, line)


@pytest.fixture
def computer(tmp_path: Path) -> Computer:
    # With a space, as in many names of users on Windows.
    home = tmp_path / "ada l"
    home.mkdir()
    (home / "feed.xml").write_text(FEED)
    (home / "news.yml").write_text(STEP)
    env = {name: value for name, value in os.environ.items() if name not in ("VIRTUAL_ENV", "PYTHONPATH")}
    env |= {
        "HOME": str(home),
        "USERPROFILE": str(home),
        "PIPX_HOME": str(home / "pipx"),
        "PIPX_BIN_DIR": str(home / "bin"),
        "PIPX_MAN_DIR": str(home / "man"),
        "PIPX_DEFAULT_PYTHON": sys.executable,
        "UV_TOOL_DIR": str(home / "uv"),
        "UV_TOOL_BIN_DIR": str(home / "bin"),
        "PYTHONUTF8": "1",
    }
    return Computer(home, env)


def with_pipx(computer: Computer, wheel: Path) -> tuple[Path, list[str]]:
    if shutil.which("pipx") is None:
        pytest.skip("no pipx here")
    computer.run("pipx", "install", wheel)
    return computer.home / "bin", ["pipx", "reinstall", "circuitry-cof"]


def with_pipx_and_a_suffix(computer: Computer, wheel: Path) -> tuple[Path, list[str]]:
    if shutil.which("pipx") is None:
        pytest.skip("no pipx here")
    computer.run("pipx", "install", "--suffix", "@new", wheel)
    return computer.home / "bin", ["pipx", "reinstall", "circuitry-cof@new"]


def as_a_tool_of_uv(computer: Computer, wheel: Path) -> tuple[Path, list[str]]:
    computer.run("uv", "tool", "install", "--python", sys.executable, "--with", "xmltodict", wheel)
    return computer.home / "bin", ["uv", "tool", "upgrade", "--reinstall", "circuitry-cof"]


def with_pip(computer: Computer, wheel: Path) -> tuple[Path, list[str]]:
    computer.run(sys.executable, "-m", "venv", "own")
    bin_dir = computer.home / "own" / ("Scripts" if ON_WINDOWS else "bin")
    computer.run(bin_dir / "python", "-m", "pip", "install", "--quiet", wheel)
    return bin_dir, []


def with_uv_and_without_pip(computer: Computer, wheel: Path) -> tuple[Path, list[str]]:
    computer.run("uv", "venv", "--python", sys.executable, "own")
    bin_dir = computer.home / "own" / ("Scripts" if ON_WINDOWS else "bin")
    # (uv looks for a file of just that name, and doesn't add the ending.)
    python = bin_dir / ("python.exe" if ON_WINDOWS else "python")
    computer.run("uv", "pip", "install", "--python", python, wheel)
    return bin_dir, []


@pytest.mark.parametrize("install", [with_pipx, with_pipx_and_a_suffix, as_a_tool_of_uv, with_pip, with_uv_and_without_pip])
def test_the_command_in_the_message_makes_the_step_run(
    install: Callable[[Computer, Path], tuple[Path, list[str]]], computer: Computer, wheel: Path
) -> None:
    bin_dir, upgrade = install(computer, wheel)
    suffix = "@new" if install is with_pipx_and_a_suffix else ""
    cof = str(bin_dir / f"cof{suffix}{'.exe' if ON_WINDOWS else ''}")
    said = set()
    for how in (["run", "news.yml"], ["run", "news.yml", "--skip-preflight"]):
        refused = computer.start([cof, *how])
        assert refused.returncode == 1, refused.stderr
        error = json.loads(refused.stdout)["error"]
        found = re.search(r"Install it with: (.*?)(?:\. Re-run with .*)?$", error)
        assert found, error
        said.add(found[1])
    # On a line of its own, in the other places that have it.
    assert f"Install it with: {found[1]}" in computer.run(cof, "info", "tool:rss").splitlines()
    assert f"rss: Install it with: {found[1]}" in computer.start([cof, "doctor"]).stdout.splitlines()
    checked = computer.start([cof, "check", "news.yml"])
    assert checked.stdout.rstrip().endswith(f"Install it with: {found[1]}")

    [command] = said
    computer.type(command)
    state = json.loads(computer.run(cof, "run", "news.yml"))
    assert state["prime"]["news"]["value"][0]["title"] == "It works"
    if upgrade:
        computer.run(*upgrade)
        computer.run(cof, "run", "news.yml")
    if install is as_a_tool_of_uv:
        # What was there before is still there.
        assert "xmltodict" in (computer.home / "uv" / "circuitry-cof" / "uv-receipt.toml").read_text()
