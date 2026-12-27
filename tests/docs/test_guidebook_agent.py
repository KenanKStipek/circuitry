"""The guidebook's issue agent runs, and is the agent that its chapters show.

`docs/guidebook/examples/NN-name.yml` is the agent as it stands after a chapter.
Each one runs here with the `scripted` adapter: the words are made up, the
steps, the paths and the programs are not. `git` and `pytest` are the real
ones, on a copy of `examples/durations`. `rg` and `gh` are stand-ins, since not
every machine that runs the tests has them.
"""

from __future__ import annotations

import os
import re
import shutil
import subprocess
import sys
from pathlib import Path
from typing import Any

import pytest
import yaml

from circuitry.adapters.scripted import ScriptedAdapter
from circuitry.api import run_orchestration
from circuitry.cli.config import CircuitryConfig
from circuitry.core.tool import _HTTP_FAMILY_PROVIDERS

GUIDEBOOK = Path("docs/guidebook")
EXAMPLES = GUIDEBOOK / "examples"
AGENTS = sorted(EXAMPLES.glob("*.yml"))
FENCE = re.compile(r"^```(\w+)\n(.*?)^```", re.MULTILINE | re.DOTALL)
ISSUE = (
    "parse_duration fails on 1h30m with ValueError: invalid duration. 90m works."
)

# What a chapter shows of the agent: steps of the file with its name.
SHOWN = {
    "02-prompt": ["facts"],
    "03-dynamic": ["summary"],
    "05-tools": ["plan"],
    "06-errors": ["bench"],
    "07-if": ["check"],
}
REPLIES = {
    "prime.kind": "Bug",
    "prime.reply": "Thank you.",
    "prime.facts": '{"kind": "bug", "error": "invalid duration"}',
    "prime.drafts.title": "1h30m is refused",
    "prime.drafts.reply": "Thank you.",
    "prime.plan": "1. Allow more than one unit.",
    "prime.look.plan": "1. Allow more than one unit.",
    "prime.look.check": "yes",
}


def _blocks(chapter: str, language: str) -> list[str]:
    text = (GUIDEBOOK / f"{chapter}.md").read_text(encoding="utf-8")
    return [body for name, body in FENCE.findall(text) if name == language]


def _steps(node: Any) -> dict[str, Any]:
    """Every named step in *node*, by its name; of two with one name, the first."""
    found: dict[str, Any] = {}
    for step in node:
        inside: dict[str, Any] = {step["name"]: step} if "name" in step else {}
        for key in ("effects", "then", "else", "body"):
            inside = _steps(step.get(key, [])) | inside
        found = inside | found
    return found


@pytest.mark.parametrize("chapter", SHOWN)
def test_a_chapter_shows_the_steps_of_its_agent(chapter: str) -> None:
    agent = yaml.safe_load((EXAMPLES / f"{chapter}.yml").read_text(encoding="utf-8"))
    steps = _steps(agent["effects"])
    shown = [yaml.safe_load(block) for block in _blocks(chapter, "yaml")]
    lists = [b.get("effects", []) if isinstance(b, dict) else b for b in shown]
    for name in SHOWN[chapter]:
        assert steps[name] in [s for steps_ in lists for s in steps_], name


def test_the_chapter_shows_the_repository_it_works_on() -> None:
    files = [path.read_text("utf-8") for path in (EXAMPLES / "durations").glob("*.py")]
    assert sorted(_blocks("05-tools", "python")) == sorted(files)


def test_the_list_of_tools_is_not_called_a_lock() -> None:
    """An agent that may write files and run `pytest` can run any code."""
    text = (GUIDEBOOK / "05-tools.md").read_text(encoding="utf-8")
    (warning,) = re.findall(r"^\*\*The agent is not locked in\.\*\*.*$", text, re.MULTILINE)
    assert "`pytest` runs the code that the agent has written" in warning
    assert "nothing else" not in warning


def test_the_retry_table_names_the_tools_that_give_up_at_once() -> None:
    text = (GUIDEBOOK / "06-errors.md").read_text(encoding="utf-8")
    (row,) = re.findall(r"^\| (`http`.*?) \|", text, re.MULTILINE)
    assert set(re.findall(r"`(\w+)`", row)) == _HTTP_FAMILY_PROVIDERS


@pytest.fixture
def repo(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Path:
    """The small repository with its two commits, and the programs on `PATH`."""
    programs = {
        # The text to find is the last argument but one.
        "rg": 'for a; do text=$path; path=$a; done; exec grep -rnF -- "$text" .',
        "gh": "echo 'no git remotes found' >&2; exit 1",
        "pytest": f'exec "{sys.executable}" -m pytest -p no:cacheprovider "$@"',
    }
    bin_dir = tmp_path / "bin"
    bin_dir.mkdir()
    for name, script in programs.items():
        (bin_dir / name).write_text(f"#!/bin/sh\n{script}\n", encoding="utf-8")
        (bin_dir / name).chmod(0o755)
    monkeypatch.setenv("PATH", f"{bin_dir}{os.pathsep}{os.environ['PATH']}")

    repo = tmp_path / "durations"
    shutil.copytree(
        EXAMPLES / "durations", repo, ignore=shutil.ignore_patterns("__pycache__")
    )
    who = ["-c", "user.name=Ada", "-c", "user.email=ada@example.com"]
    for args in (
        ["init", "--quiet"],
        ["add", "durations.py"],
        [*who, "commit", "--quiet", "--message", "Parse durations"],
        ["add", "test_durations.py"],
        [*who, "commit", "--quiet", "--message", "Test durations with two units"],
    ):
        subprocess.run(["git", *args], cwd=repo, check=True)
    return repo


def _run(
    agent: Path, repo: Path, issue: str = ISSUE, **replies: str
) -> dict[str, Any]:
    """The state after *agent* ran; *replies* are by step name, over `REPLIES`."""
    texts = REPLIES | {f"prime.{name}": text for name, text in replies.items()}
    replies_file = repo.parent / "replies.yml"
    replies_file.write_text(
        yaml.safe_dump({path: [{"text": text}] for path, text in texts.items()}),
        encoding="utf-8",
    )
    result = run_orchestration(
        orchestration_path=agent.resolve(),
        state={"issue": issue, "labels": ["parser"], "repo": str(repo)},
        config=CircuitryConfig(),
        adapter=ScriptedAdapter(replies_file=str(replies_file)),
    )
    assert result.ok, result.error
    return result.state


@pytest.mark.parametrize("agent", AGENTS, ids=[path.stem for path in AGENTS])
def test_the_agent_runs(agent: Path, repo: Path) -> None:
    prime = _run(agent, repo)["prime"]
    last = yaml.safe_load(agent.read_text(encoding="utf-8"))["effects"][-1]["name"]
    assert "Thank you." in prime[last]["value"]


def test_the_agent_reads_the_code_and_the_tests(repo: Path) -> None:
    prime = _run(EXAMPLES / "06-errors.yml", repo)["prime"]

    assert 'raise ValueError("invalid duration")' in prime["context"]["search"]["value"]
    assert "Test durations with two units" in prime["context"]["history"]["value"]
    related = prime["context"]["related"]
    assert related["value"] is None
    assert "no git remotes found" in related["meta"]["error"]
    assert "2 failed, 2 passed" in prime["bench"]["tests"]["value"]
    asked = prime["plan"]["meta"]["prompt_sent"]
    assert "2 failed, 2 passed" in asked
    assert "Other issues with this error" not in asked


def test_the_agent_leaves_no_copy_behind(repo: Path) -> None:
    _run(EXAMPLES / "06-errors.yml", repo)
    assert not (repo.parent / "agent-bench").exists()
    listed = subprocess.run(
        ["git", "worktree", "list"], cwd=repo, check=True, capture_output=True, text=True
    )
    assert len(listed.stdout.splitlines()) == 1


def test_the_agent_looks_at_the_code_only_for_a_bug_with_an_error(repo: Path) -> None:
    agent = EXAMPLES / "07-if.yml"
    bug = _run(agent, repo)["prime"]
    assert bug["look"]["check"]["value"]["branch"] == "then"
    assert "Second look: this plan can work." in bug["summary"]["value"]

    for facts in ('{"kind": "question", "error": ""}', '{"kind": "bug", "error": ""}'):
        prime = _run(agent, repo, facts=facts)["prime"]
        assert set(prime["look"]) == {"value", "meta", "plan"}
        assert "Nobody has" in prime["look"]["plan"]["meta"]["prompt_sent"]
        assert "Allow more than one unit." in prime["summary"]["value"]
        assert "Second look" not in prime["summary"]["value"]
