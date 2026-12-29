"""The guidebook's issue agent runs, and is the agent that its chapters show.

`docs/guidebook/examples/NN-name.yml` is the agent as it stands after a chapter;
the other documents there are the ones that it uses.
Each one runs here with the `scripted` adapter: the words are made up, the
steps, the paths and the programs are not. `git` and `pytest` are the real
ones, on a copy of `examples/durations`. `rg` and `gh` are stand-ins, since not
every machine that runs the tests has them.
"""

from __future__ import annotations

import hashlib
import hmac
import http.client
import importlib
import json
import os
import re
import shutil
import socket
import subprocess
import sys
import threading
from dataclasses import replace
from pathlib import Path
from typing import Any

import pytest
import yaml

from circuitry.adapters.scripted import ScriptedAdapter
from circuitry.api import run_orchestration
from circuitry.cli.complexity_config import resolve_complexity_settings
from circuitry.cli.config import CircuitryConfig
from circuitry.cli.document_consent import required_capabilities
from circuitry.cli.runtime_shim import RunRequest, RunResult, run
from circuitry.cli.score import score_orchestration
from circuitry.core.saved_state import dumps_saved_state
from circuitry.core.tool import _HTTP_FAMILY_PROVIDERS
from circuitry.plugins.capabilities import CAPABILITIES

GUIDEBOOK = Path("docs/guidebook")
EXAMPLES = GUIDEBOOK / "examples"
AGENTS = sorted(EXAMPLES.glob("[0-9][0-9]-*.yml"))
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
    "08-loop": ["failing", "reasons", "attempts"],
    "10-composition": ["look"],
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
    "prime.look.reasons.iter_0.reason": "It reads one unit only.",
    "prime.look.reasons.iter_1.reason": "It stops after the minutes.",
}
# The same steps, where they are since the agent is several documents.
REPLIES |= {
    path.replace("prime.look.", "prime.look.bug."): text
    for path, text in REPLIES.items()
    if path.startswith("prime.look.")
}


REPAIRED = r'''"""Durations as people write them: 90s, 5m, 2h, 1h30m."""

import re

SECONDS = {"s": 1, "m": 60, "h": 3600}


def parse_duration(text):
    """Return the number of seconds in a duration."""
    if not re.fullmatch(r"(\d+[smh])+", text.strip()):
        raise ValueError("invalid duration")
    pairs = re.findall(r"(\d+)([smh])", text)
    return sum(int(number) * SECONDS[unit] for number, unit in pairs)'''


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
        "rg": '[ "$*" = --files ] && exec ls; for a; do text=$path; path=$a; done; exec grep -rnF -C 8 -- "$text" .',
        "gh": "echo 'no git remotes found' >&2; exit 1",
        "pytest": f'exec "{sys.executable}" -m pytest -p no:cacheprovider "$@"',
        # No container: what it was given, and then the program in it.
        "docker": f'echo "$*" >> "{tmp_path}/docker.log"; '
        'while [ "$1" != pytest ]; do shift; done; exec "$@"',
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
    agent: Path,
    repo: Path,
    replies: dict[str, str | list[str]] | None = None,
    config: CircuitryConfig | None = None,
    inputs: dict[str, Any] | None = None,
) -> dict[str, Any]:
    """The state after *agent* ran, with *replies* over `REPLIES`."""
    code = (EXAMPLES / "durations" / "durations.py").read_text(encoding="utf-8")
    attempts = {
        "prime.repair.attempts.iter_0.code": code.replace("match is None", "match"),
        "prime.repair.attempts.iter_1.code": REPAIRED,
    }
    texts: dict[str, str | list[str]] = {**REPLIES, **attempts, **(replies or {})}
    replies_file = repo.parent / "replies.yml"
    replies_file.write_text(
        yaml.safe_dump(
            {
                path: [{"text": t} for t in ([text] if isinstance(text, str) else text)]
                for path, text in texts.items()
            }
        ),
        encoding="utf-8",
    )
    result = run_orchestration(
        orchestration_path=agent.resolve(),
        state={
            "issue": ISSUE,
            "labels": ["parser"],
            "repo": str(repo),
            **(inputs or {}),
        },
        config=config or CircuitryConfig(),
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


def test_the_agent_runs_without_gh_on_the_computer(repo: Path) -> None:
    """Chapter 6: `related` may fail, so the run begins without its program."""
    config = CircuitryConfig(runtime={"plugins": {"gh": {"binary": "/no-gh-here"}}})
    prime = _run(EXAMPLES / "06-errors.yml", repo, config=config)["prime"]
    related = prime["context"]["related"]
    assert related["value"] is None
    assert "no-gh-here" in related["meta"]["error"]
    assert "2 failed, 2 passed" in prime["bench"]["tests"]["value"]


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
        prime = _run(agent, repo, {"prime.facts": facts})["prime"]
        assert set(prime["look"]) == {"value", "meta", "plan"}
        assert "Nobody has" in prime["look"]["plan"]["meta"]["prompt_sent"]
        assert "Allow more than one unit." in prime["summary"]["value"]
        assert "Second look" not in prime["summary"]["value"]


def test_the_agent_repairs_the_code_in_a_copy_and_reads_its_last_attempt(
    repo: Path,
) -> None:
    prime = _run(EXAMPLES / "08-loop.yml", repo)["prime"]

    assert len(prime["look"]["reasons"]["collected"]["value"]) == 2
    assert "- It stops after the minutes." in prime["look"]["plan"]["meta"]["prompt_sent"]

    attempts = prime["repair"]["attempts"]
    assert attempts["value"]["iterations"] == 2
    assert attempts["value"]["termination"]["reason"] == "condition_false"
    first, second = attempts["iter_0"], attempts["iter_1"]
    assert "2 failed, 2 passed" in first["code"]["meta"]["prompt_sent"]
    assert "3 failed" in first["tests"]["value"] or "4 failed" in first["tests"]["value"]
    assert first["tests"]["value"].strip() in second["code"]["meta"]["prompt_sent"]
    assert "4 passed" in second["tests"]["value"]

    assert "+    if not re.fullmatch" in prime["summary"]["value"]
    assert "4 passed" in prime["summary"]["value"]
    code = (EXAMPLES / "durations" / "durations.py").read_text(encoding="utf-8")
    assert (repo / "durations.py").read_text(encoding="utf-8") == code
    assert not (repo.parent / "agent-bench").exists()


def test_the_agent_stops_after_three_attempts(repo: Path) -> None:
    same = {f"prime.repair.attempts.iter_{n}.code": "import re" for n in range(3)}
    prime = _run(EXAMPLES / "08-loop.yml", repo, same)["prime"]
    value = prime["repair"]["attempts"]["value"]
    assert value["iterations"] == 3
    assert value["termination"]["reason"] == "max_iterations_reached"


def test_the_agent_never_repairs_a_test(repo: Path) -> None:
    """`rg` promises no order: here the test with the message is found first."""
    rg = repo.parent / "bin" / "rg"
    rg.write_text('#!/bin/sh\ngrep -rnF -- "invalid duration" . | sort -r\n', "utf-8")
    test = repo / "test_durations.py"
    test.write_text(test.read_text("utf-8") + "# invalid duration\n", "utf-8")

    prime = _run(EXAMPLES / "08-loop.yml", repo)["prime"]

    assert prime["look"]["context"]["search"]["value"].startswith("./test_durations.py")
    assert prime["look"]["file"]["value"] == ["./durations.py"]
    assert "+++ b/durations.py" in prime["repair"]["diff"]["value"]


def _plan(repo: Path, *providers: str) -> str:
    steps = [
        {
            "type": "tool",
            "name": f"look_{n}",
            "provider": provider,
            "params": {
                "args": ["--line-number", "seconds", "."],
                "cwd": str(repo),
                "allow_nonzero": True,
            },
        }
        for n, provider in enumerate(providers)
    ]
    return yaml.safe_dump({"done": False, "effects": steps})


QUESTION = {"prime.facts": '{"kind": "question", "error": ""}'}
RESEARCH = "prime.look.research"


def test_the_reflector_chapter_shows_the_steps_of_its_documents() -> None:
    lookup, *fragments = _blocks("09-reflector", "yaml")
    steps_shown = [
        step
        for fragment in map(yaml.safe_load, fragments)
        for step in (fragment["effects"] if isinstance(fragment, dict) else fragment)
    ]
    shown = {step["name"]: step for step in yaml.safe_load(lookup)["effects"]}
    research = _steps(
        yaml.safe_load((EXAMPLES / "research.yml").read_text("utf-8"))["effects"]
    )
    for name in ("files", "research", "found"):
        assert shown[name] == research[name], name
    assert shown["answer"]["template"] == research["answer"]["template"]
    document = yaml.safe_load((EXAMPLES / "research.yml").read_text("utf-8"))
    guard = document["effects"][-1]["if"]
    assert guard in [step.get("if") for step in steps_shown]

    agent = yaml.safe_load((EXAMPLES / "09-reflector.yml").read_text("utf-8"))
    (look,) = [s for s in agent["effects"] if s.get("name") == "look"]
    assert look["else"] in [yaml.safe_load(fragment) for fragment in fragments]


def test_a_refused_plan_is_written_again_with_the_reason(repo: Path) -> None:
    replies: dict[str, str | list[str]] = {
        **QUESTION,
        f"{RESEARCH}.research.inner.propose_steps": [
            _plan(repo, "ripgrep", "git"),
            _plan(repo, "ripgrep", "ripgrep"),
        ],
        f"{RESEARCH}.answer": "Divide it by 60.",
    }
    prime = _run(EXAMPLES / "09-reflector.yml", repo, replies)["prime"]

    child = prime["look"]["research"]
    (plan,) = child["research"]["meta"]["iterations"]
    (refused,) = plan["repairs"]
    assert "add 'git' to allow_tools" in refused["error"]
    assert plan["error"] is None
    planner = child["research"]["inner"]["propose_steps"]["meta"]["prompt_sent"]
    assert f"answer this question about a\nprogram: {ISSUE}" in planner
    assert "add 'git' to allow_tools" in planner
    assert "Your last plan did not work" not in planner
    assert len(child["found"]["value"]) == 2
    asked = child["answer"]["meta"]["prompt_sent"]
    assert "Return the number of seconds in a duration." in asked
    assert "Divide it by 60." in prime["summary"]["value"]


def test_a_plan_that_failed_while_it_ran_is_planned_again_by_the_loop(repo: Path) -> None:
    replies: dict[str, str | list[str]] = {
        **QUESTION,
        f"{RESEARCH}.research.inner.propose_steps": [
            _plan(repo / "nowhere", "ripgrep"),
            _plan(repo, "ripgrep"),
        ],
        f"{RESEARCH}.answer": "Divide it by 60.",
    }
    prime = _run(EXAMPLES / "09-reflector.yml", repo, replies)["prime"]

    child = prime["look"]["research"]
    failed, ran = child["research"]["meta"]["iterations"]
    assert "nowhere" in failed["error"] and ran["error"] is None
    assert "repairs" not in failed and "repairs" not in ran
    planner = child["research"]["inner"]["propose_steps"]["meta"]["prompt_sent"]
    assert f"Your last plan did not work:\n{child['research']['meta']['iterations'][0]['error']}" in planner
    assert "Divide it by 60." in prime["summary"]["value"]


@pytest.mark.parametrize(
    "plan", ["refused", "done", "done with steps", "no steps", "no text", "no hits"]
)
def test_when_nothing_was_found_nobody_is_asked_for_an_answer(
    plan: str, repo: Path
) -> None:
    search = _plan(repo, "ripgrep")
    plans = {
        "refused": [_plan(repo, "git")] * 12,
        "done": ["done: true"],
        "done with steps": [search.replace("done: false", "done: true")],
        "no steps": ["done: false\neffects: []"],
        "no text": ["```yaml\n```"],
        "no hits": [search.replace("- seconds", "- no such text")],
    }
    replies: dict[str, str | list[str]] = {
        **QUESTION,
        f"{RESEARCH}.research.inner.propose_steps": plans[plan],
        f"{RESEARCH}.answer": "Made up.",
    }
    prime = _run(EXAMPLES / "09-reflector.yml", repo, replies)["prime"]
    research = prime["look"]["research"]
    records = research["research"]["meta"]["iterations"]
    assert len(records) == (3 if plan == "refused" else 1)
    assert sum(1 + len(record.get("repairs", [])) for record in records) == len(plans[plan])
    assert research["research"]["value"] is (plan != "refused")
    assert "Made up." not in prime["summary"]["value"]
    assert "Nothing was found out." in prime["summary"]["value"]


def _asked(prime: dict[str, Any]) -> dict[str, str]:
    """What was asked, by the last name in the path and the answer."""
    asked: dict[str, str] = {}
    for name, node in prime.items():
        if name in ("value", "meta") or not isinstance(node, dict):
            continue
        sent = (node.get("meta") or {}).get("prompt_sent")
        asked |= _asked(node) if sent is None else {f"{name}: {node['value']}": sent}
    return asked


@pytest.mark.parametrize("kind", ["bug", "question"])
def test_the_agent_in_several_documents_does_what_it_did_in_one(
    kind: str, repo: Path
) -> None:
    replies: dict[str, str | list[str]] = {
        "prime.look.research.research.inner.propose_steps": _plan(repo, "ripgrep"),
        "prime.look.research.answer": "Divide it by 60.",
    }
    if kind == "question":
        replies |= QUESTION
    whole = CircuitryConfig(runtime={"state": {"record_children": True}})
    one = _run(EXAMPLES / "09-reflector.yml", repo, replies, whole)["prime"]
    several = _run(EXAMPLES / "10-composition.yml", repo, replies, whole)["prime"]

    voice = (EXAMPLES / "agent" / "voice.md").read_text("utf-8")
    before, after = _asked(one), _asked(several)
    assert len(before) > 4
    if kind == "question":
        answer = "answer: Divide it by 60."
        before[answer] = f"{voice}\n{before[answer]}"
    times = re.compile(r"\b\d+\.\d+s\b|\b[0-9a-f]{7}\b")
    assert {k: times.sub("", v) for k, v in after.items()} == {
        k: times.sub("", v) for k, v in before.items()
    }
    assert times.sub("", several["summary"]["value"]) == times.sub(
        "", one["summary"]["value"]
    )


def test_the_composition_chapter_shows_the_document_it_takes_out() -> None:
    first = _blocks("10-composition", "yaml")[0]
    assert (EXAMPLES / "agent" / "tests.yml").read_text("utf-8") == first


def test_the_trust_chapter_shows_the_tests_in_a_container() -> None:
    agent = EXAMPLES / "agent"
    plain, locked = (
        yaml.safe_load((agent / name).read_text("utf-8"))
        for name in ("tests.yml", "tests-in-docker.yml")
    )
    assert locked["interface"] == plain["interface"]
    shown = [yaml.safe_load(block) for block in _blocks("12-trust", "yaml")]
    assert locked["effects"][:2] in shown
    assert locked["effects"][2:] == plain["effects"][1:]


def test_the_agent_runs_its_tests_in_a_container(repo: Path, tmp_path: Path) -> None:
    documents = tmp_path / "documents"
    shutil.copytree(EXAMPLES / "agent", documents / "agent")
    shutil.copy(EXAMPLES / "10-composition.yml", documents / "triage.yml")
    shutil.copy(
        documents / "agent" / "tests-in-docker.yml", documents / "agent" / "tests.yml"
    )

    prime = _run(documents / "triage.yml", repo)["prime"]

    assert "4 passed" in prime["summary"]["value"]
    started = (tmp_path / "docker.log").read_text("utf-8").splitlines()
    assert len(started) == 3  # once before the repair, and after each attempt
    for command in started:
        assert command.startswith("run --rm --network=none ")
        assert " --volume=.:/code:ro " in command


def test_a_container_that_does_not_start_is_no_failed_test(
    repo: Path, tmp_path: Path
) -> None:
    (tmp_path / "bin" / "docker").write_text("#!/bin/sh\nexit 125\n", "utf-8")
    result = run_orchestration(
        orchestration_path=(EXAMPLES / "agent" / "tests-in-docker.yml").resolve(),
        state={"folder": str(repo)},
        config=CircuitryConfig(),
        raise_on_error=False,
    )
    assert not result.ok
    assert "expect failed" in (result.error or "")


def test_the_trust_chapter_says_what_its_documents_ask_for() -> None:
    text = (GUIDEBOOK / "12-trust.md").read_text("utf-8")
    words = text.split("## Seven words")[1].split("## ")[0]
    assert re.findall(r"^\| `([\w-]+)` \|", words, re.MULTILINE) == list(CAPABILITIES)

    (asked,) = re.findall(r"^It uses: (.*)$", text, re.MULTILINE)
    todos = yaml.safe_load(_blocks("12-trust", "yaml")[0])
    needed = required_capabilities(todos, root_path=None, runtime=None)
    assert asked == ", ".join(sorted(needed))


def test_the_trust_chapter_says_that_fs_write_reads_too(tmp_path: Path) -> None:
    private = tmp_path / "private.txt"
    private.write_text("for me alone", "utf-8")
    document = tmp_path / "read.yml"
    read = {"type": "tool", "name": "read", "provider": "fs", "params": {"path": str(private)}}
    document.write_text(yaml.safe_dump({"effects": [read]}), "utf-8")
    needed = required_capabilities({"effects": [read]}, root_path=None, runtime=None)
    assert set(needed) == {"fs-write"}
    result = run_orchestration(
        orchestration_path=document, state={}, config=CircuitryConfig()
    )
    assert result.state["prime"]["read"]["value"] == "for me alone"

    text = (GUIDEBOOK / "12-trust.md").read_text("utf-8")
    (row,) = re.findall(r"^\| `fs-write` \| (.*) \|$", text, re.MULTILINE)
    assert row.startswith("read, ")
    (keys,) = re.findall(r"^The keys of your models .*$", text, re.MULTILINE)
    for word in ("env", "shell", "python_eval", "fs-write", "fs-read"):
        assert f"`{word}`" in keys


def test_the_trust_chapter_names_the_searches_outside_the_container(
    repo: Path, tmp_path: Path
) -> None:
    """A plan for a question picks any folder, and Docker has no part in it."""
    shutil.copytree(EXAMPLES, tmp_path / "examples")
    agent = tmp_path / "examples" / "14-decomposition.yml"
    shutil.copy(agent.parent / "agent/tests-in-docker.yml", agent.parent / "agent/tests.yml")
    private = tmp_path / "private"
    private.mkdir()
    (private / "diary.txt").write_text("seconds of my life", "utf-8")
    replies: dict[str, str | list[str]] = {
        **QUESTION,
        f"{RESEARCH}.research.inner.propose_steps": _plan(private, "ripgrep"),
        f"{RESEARCH}.answer": "In a diary.",
    }

    config = CircuitryConfig(runtime={"state": {"record_children": True}})
    child = _run(agent, repo, replies, config=config)["prime"]["look"]["research"]

    assert "seconds of my life" in child["answer"]["meta"]["prompt_sent"]
    assert not (tmp_path / "docker.log").exists()

    text = (GUIDEBOOK / "12-trust.md").read_text("utf-8")
    still_open = text.split("**What is still open.**")[1].split("\n## ")[0]
    planned = [
        path.name
        for path in sorted((EXAMPLES / "agent").glob("*.yml"))
        if "type: reflector" in path.read_text("utf-8")
    ]
    assert planned == ["research.yml"]
    for name in planned:
        assert f"`agent/{name}`" in still_open


def _settings(chapter: str, block: int) -> CircuitryConfig:
    """The configuration that *chapter* shows, as `cof` would read it."""
    settings = json.loads(_blocks(chapter, "json")[block])
    return CircuitryConfig(runtime=settings["runtime"])


def test_the_bands_give_each_step_the_model_that_the_chapter_says(repo: Path) -> None:
    text = (GUIDEBOOK / "13-complexity.md").read_text("utf-8")
    rows = re.findall(r"^\| `(\w+)`.*\| (small|large) \|$", text, re.MULTILINE)
    config = _settings("13-complexity", 0)
    config.runtime["state"] = {"record_children": True}

    prime = _run(EXAMPLES / "10-composition.yml", repo, config=config)["prime"]

    models: dict[str, set[str]] = {}

    def collect(node: dict[str, Any]) -> None:
        for name, step in node.items():
            if name in ("value", "meta") or not isinstance(step, dict):
                continue
            if (step.get("meta") or {}).get("complexity"):
                models.setdefault(name, set()).add(step["meta"]["model"])
            collect(step)

    collect(prime)
    names = {"small": "molmo3:8b", "large": "qwen4"}
    assert models == {step: {names[size]} for step, size in rows}


def test_a_model_named_with_its_provider_beats_the_band(tmp_path: Path) -> None:
    """The model is right, and the reason is the one that the chapter gives."""
    document = tmp_path / "pinned.yml"
    step = {"type": "prompt", "name": "a", "provider": "scripted:mine", "template": "Hi"}
    document.write_text(yaml.safe_dump({"effects": [step]}), "utf-8")
    replies = tmp_path / "replies.yml"
    replies.write_text("prime.a: [{text: hello}]\n", "utf-8")
    text = (GUIDEBOOK / "13-complexity.md").read_text("utf-8")
    (said,) = re.findall(
        r"uses that model whatever the band is, and `meta\.model_reason` is `(\w+)`", text
    )

    reasons = []
    for config in (_settings("13-complexity", 0), CircuitryConfig()):
        config.runtime["adapters"] = {"scripted": {"replies_file": str(replies)}}
        result = run_orchestration(
            orchestration_path=document,
            state={},
            config=config,
            adapter=ScriptedAdapter(replies_file=str(replies)),
        )
        meta = result.state["prime"]["a"]["meta"]
        assert meta["model"] == "mine"
        reasons.append(meta["model_reason"])
    assert reasons == [said, said]


def test_the_scores_that_the_chapter_gives_without_a_run() -> None:
    text = (GUIDEBOOK / "13-complexity.md").read_text("utf-8")
    settings = resolve_complexity_settings(_settings("13-complexity", 0).runtime)

    def scores(document: str) -> dict[str, str]:
        rows = score_orchestration(yaml.safe_load(document), settings=settings)
        return {row.path: f"{row.result.score:.1f}" for row in rows if row.result}

    (said,) = re.findall(r"a score of ([\d.]+), and the form gets ([\d.]+)\.", text)
    assert tuple(scores(_blocks("13-complexity", "yaml")[0]).values()) == said
    listed = re.findall(r"^([\w.]+) +([\d.]+)   (?:light|heavy)$", text, re.MULTILINE)
    bug = (EXAMPLES / "agent" / "bug.yml").read_text("utf-8")
    assert scores(bug) == dict(listed)


def test_the_decomposition_chapter_shows_its_documents() -> None:
    blocks = _blocks("14-decomposition", "yaml")
    for name in ("duplicates.yml", "texts.yml"):
        text = (EXAMPLES / "agent" / name).read_text("utf-8")
        assert any(b.startswith("interface:") and text.startswith(b) for b in blocks), name

    agent = yaml.safe_load((EXAMPLES / "14-decomposition.yml").read_text("utf-8"))
    (ask,) = [s for s in agent["effects"] if "state.input.open" in str(s.get("if"))]
    assert [ask] in [yaml.safe_load(block) for block in blocks]

    issues = json.loads((EXAMPLES / "open-issues.json").read_text("utf-8"))["open"]
    assert len(issues) == 150
    assert set(json.loads(_blocks("14-decomposition", "json")[0])["open"]) < set(issues)


def test_the_agent_asks_about_the_open_issues_in_parts(repo: Path) -> None:
    issues = json.loads((EXAMPLES / "open-issues.json").read_text("utf-8"))["open"]
    asked = "prime.duplicates.same.parts.iter_{}.map"
    replies: dict[str, str | list[str]] = {
        asked.format(n): text for n, text in enumerate(["[103, 121]", "[]", "[211]", *["[]"] * 3])
    }
    prime = _run(
        EXAMPLES / "14-decomposition.yml", repo, replies, inputs={"open": issues}
    )["prime"]

    assert prime["duplicates"]["value"]["same"] == [103, 121, 211]
    said = [n for n in (103, 121, 211) if f"Reported before: {n}" in prime["summary"]["value"]]
    assert said == [103, 121, 211]


def test_the_cut_is_the_one_that_the_chapter_shows(tmp_path: Path) -> None:
    replies = tmp_path / "replies.yml"
    parts = {f"prime.same.parts.iter_{n}.map": [{"text": "[]"}] for n in range(6)}
    replies.write_text(yaml.safe_dump(parts), "utf-8")
    issues = json.loads((EXAMPLES / "open-issues.json").read_text("utf-8"))["open"]
    result = run_orchestration(
        orchestration_path=(EXAMPLES / "agent" / "duplicates.yml").resolve(),
        state={"issue": ISSUE, "open": issues},
        config=CircuitryConfig(),
        adapter=ScriptedAdapter(replies_file=str(replies)),
    )
    record = result.state["prime"]["same"]["meta"]["decomposition"]
    (shown,) = [b for b in _blocks("14-decomposition", "yaml") if "trigger: size" in b]
    assert yaml.safe_load(shown).items() <= record.items()


@pytest.mark.parametrize("chapter", ["13-complexity", "14-decomposition"])
def test_every_configuration_for_prompts_is_accepted(chapter: str) -> None:
    shown = [json.loads(block) for block in _blocks(chapter, "json")]
    settings = [block["runtime"] for block in shown if "runtime" in block]
    assert len(settings) == 2
    for runtime in settings:
        resolve_complexity_settings(runtime)


def test_the_profile_gives_the_easy_steps_the_small_model() -> None:
    """In the chapter as in the file, and for every step that it names."""
    file = EXAMPLES / "profiles" / "laptop.yml"
    assert file.read_text("utf-8") in _blocks("11-configuration", "yaml")
    result = run(
        RunRequest(
            orchestration_path=(EXAMPLES / "10-composition.yml").resolve(),
            state_path=None,
            out_path=None,
            dry_run=True,
            validate_only=False,
            initial_state={"issue": ISSUE},
            adapter=ScriptedAdapter(),
            config=CircuitryConfig(),
            profile_name="laptop",
        )
    )
    assert result.ok, result.error
    prime, settings = result.state["prime"], result.state["runtime"]["effective_settings"]
    assert result.state["input"]["repo"] == "durations"
    assert (settings["model"], settings["sources"]["model"]) == ("qwen4", "profile")
    for step in (prime["facts"], prime["drafts"]["title"], prime["drafts"]["reply"]):
        assert step["meta"]["model"] == "molmo3:8b"


@pytest.mark.skipif(shutil.which("jq") is None, reason="the script needs jq")
def test_the_script_gives_the_agent_an_issue_from_github(
    repo: Path, tmp_path: Path
) -> None:
    """In the chapter as in the file. The issue's own title is no duplicate, and
    what looks like a command in its text stays text."""
    script = (EXAMPLES / "issue.sh").read_text("utf-8")
    assert script in _blocks("15-running", "bash")

    issue = {
        "title": "1h30m is refused",
        "body": f"{ISSUE} `touch oops` $(touch oops)",
        "labels": [{"name": "parser"}],
    }
    issues = [{"number": 3, "title": "4m5s fails"}, {"number": 7, "title": "1h30m"}]
    (tmp_path / "view.json").write_text(json.dumps(issue), encoding="utf-8")
    (tmp_path / "list.json").write_text(json.dumps(issues), encoding="utf-8")
    programs = {
        "gh": f'[ "$3" = --state=all ] && exit 1; exec cat "{tmp_path}/$2.json"',
        "cof": f'exec "{sys.executable}" -c '
        '"from circuitry.cli.app import app; app()" "$@"',
    }
    for name, body in programs.items():
        (tmp_path / "bin" / name).write_text(f"#!/bin/sh\n{body}\n", encoding="utf-8")
        (tmp_path / "bin" / name).chmod(0o755)

    shutil.copy(EXAMPLES / "14-decomposition.yml", tmp_path / "triage.yml")
    shutil.copytree(EXAMPLES / "agent", tmp_path / "agent")
    replies = {
        **REPLIES,
        "prime.duplicates.same": "[3]",
        "prime.repair.attempts.iter_0.code": REPAIRED,
    }
    (tmp_path / "scripted-replies.yaml").write_text(
        yaml.safe_dump({path: [{"text": text}] for path, text in replies.items()}),
        encoding="utf-8",
    )
    done = subprocess.run(
        ["sh", str((EXAMPLES / "issue.sh").resolve()), "7", "--adapter", "scripted"],
        cwd=tmp_path,
        env={**os.environ, "HOME": str(tmp_path / "home")},
        check=False,
        capture_output=True,
        text=True,
    )
    assert done.returncode == 0, done.stderr
    assert "Reported before: 3" in done.stdout
    state = json.loads((tmp_path / "runs" / "7.json").read_text(encoding="utf-8"))
    assert state["input"] == {
        "issue": f"{issue['title']}\n\n{issue['body']}",
        "labels": ["parser"],
        "open": ["3: 4m5s fails"],
        "repo": "durations",
    }
    assert state["prime"]["repair"]["value"]["passed"] is True
    assert not list(tmp_path.rglob("oops"))


@pytest.mark.parametrize("repaired", [True, False])
def test_the_agent_reports_what_it_does_in_the_record_of_all_runs(
    repaired: bool, repo: Path
) -> None:
    """With the configuration of the chapter, and the steps that the chapter shows."""
    agent = EXAMPLES / "16-watching.yml"
    (shown,) = [
        yaml.safe_load(block)[0]
        for block in _blocks("16-watching", "yaml")
        if "agent/repair.yml" in block
    ]
    assert shown in yaml.safe_load(agent.read_text(encoding="utf-8"))["effects"]

    settings = next(
        json.loads(b) for b in _blocks("16-watching", "json") if "jsonl-file" in b
    )
    plugin = settings["runtime"]["runtime_plugins"]["jsonl-file"]
    assert plugin["path"] == "runs/all.jsonl"
    record = repo.parent / "all.jsonl"
    plugin["path"] = str(record)
    broken = (EXAMPLES / "durations" / "durations.py").read_text(encoding="utf-8")
    code = REPAIRED if repaired else broken
    state = _run(
        agent,
        repo,
        {f"prime.repair.attempts.iter_{n}.code": code for n in range(3)},
        config=CircuitryConfig.from_dict(settings),
    )

    # A line of its own, and no more than 64 characters of it.
    assert state["runtime"]["last_run"]["label"] == ISSUE[:64].strip()
    lines = [json.loads(line) for line in record.read_text("utf-8").splitlines()]
    assert [line["event"] for line in lines] == [
        "run_start", "report", "report", "report", "run_success",
    ]
    first, second, last = lines[1:4]
    assert first["message"] == "It is a bug."
    assert first["data"] == {"error": "invalid duration"}
    assert len(second["data"]["failures"]) == 2
    if repaired:
        assert (last["level"], last["message"]) == ("info", "The tests pass now.")
    else:
        assert last["level"] == "warning"
        assert last["message"].endswith("after three attempts: 1h30m is refused")


def _continue(
    document: Path,
    replies: dict[str, str | None],
    inputs: dict[str, Any] | None = None,
    saved: dict[str, Any] | None = None,
    answers: dict[str, Any] | None = None,
) -> RunResult:
    """Run *document*, or go on from *saved*. A question without one of *answers*
    takes its default. A reply of None is a provider that
    is down, and a prompt without any reply fails the run."""
    down = {"error": {"kind": "invalid_request", "status": 400, "message": "down"}}
    file = document.parent / "replies.json"
    file.write_text(
        json.dumps({p: [{"text": t} if t else down] for p, t in replies.items()}),
        encoding="utf-8",
    )
    result = run(
        RunRequest(
            orchestration_path=document,
            state_path=None,
            out_path=None,
            dry_run=False,
            validate_only=False,
            initial_state={"input": inputs or {}} if saved is None else saved,
            adapter=ScriptedAdapter(replies_file=str(file)),
            config=CircuitryConfig(),
            resume=saved is not None,
            answers=answers,
        )
    )
    # As `--out` writes it, and `--resume` reads it.
    return replace(result, state=json.loads(dumps_saved_state(result.state)))


@pytest.mark.parametrize("flow", ["chain", "tree"])
def test_a_stopped_loop_goes_on_with_the_pass_that_is_missing(
    flow: str, tmp_path: Path
) -> None:
    """The first document of the chapter, and what it says about `flow: tree`."""
    document = yaml.safe_load(_blocks("17-resuming", "yaml")[0])
    document["effects"][0]["flow"] = flow
    file = tmp_path / "labels.yml"
    file.write_text(yaml.safe_dump(document, sort_keys=False), encoding="utf-8")
    path = "prime.labels.iter_{}.label"
    inputs = {"open": ["1: a", "2: b", "3: c", "4: d"]}

    first = _continue(
        file, {path.format(n): "docs" if n < 2 else None for n in range(4)}, inputs
    )
    assert not first.ok
    second = _continue(
        file, {path.format(n): "speed" for n in (2, 3)}, saved=first.state
    )

    if flow == "chain":
        assert second.ok, second.error
        labels = second.state["prime"]["labels"]["collected"]["value"]
        assert labels == ["docs", "docs", "speed", "speed"]
    else:  # It asks for the first two again.
        assert not second.ok
        assert path.format(0) in (second.error or "")


def _agent_of_chapter_17(repo: Path) -> Path:
    shutil.copytree(EXAMPLES / "agent", repo.parent / "agent")
    return Path(shutil.copy(EXAMPLES / "17-resuming.yml", repo.parent / "triage.yml"))


def _finished(state: dict[str, Any], *path: str) -> str:
    for name in path:
        state = state[name]
    return state["meta"]["completed_at"]


def test_the_agent_goes_on_inside_the_document_that_was_stopped(repo: Path) -> None:
    """What the figure of the chapter shows: only the plan and what follows it runs."""
    agent = _agent_of_chapter_17(repo)
    inputs = {"issue": ISSUE, "repo": str(repo)}
    later = {
        "prime.look.bug.plan": REPLIES["prime.plan"],
        "prime.repair.attempts.iter_0.code": REPAIRED,
    }
    first = _continue(agent, {**REPLIES, "prime.look.bug.plan": None}, inputs)
    assert not first.ok
    second = _continue(agent, later, saved=first.state)
    assert second.ok, second.error

    before, after = first.state["prime"], second.state["prime"]
    for step in (
        ["facts"], ["drafts"], ["known"],
        ["look", "bug", "context"], ["look", "bug", "bench"], ["look", "bug", "reasons"],
    ):
        assert _finished(after, *step) == _finished(before, *step), step
    assert "4 passed" in after["summary"]["value"]


@pytest.mark.parametrize("restart", [True, False])
def test_a_group_whose_copy_is_gone_starts_over(restart: bool, repo: Path) -> None:
    agent = _agent_of_chapter_17(repo)
    bug = repo.parent / "agent" / "bug.yml"
    document = yaml.safe_load(bug.read_text("utf-8"))
    before = yaml.safe_load(bug.read_text("utf-8"))["effects"][1]
    del before["effects"][1]["expect"]  # Chapter 18 adds it.
    assert before in [
        step
        for block in _blocks("17-resuming", "yaml")
        if isinstance(steps := yaml.safe_load(block), list)
        for step in steps
    ]
    if not restart:
        del document["effects"][1]["resume"]
        bug.write_text(yaml.safe_dump(document, sort_keys=False), encoding="utf-8")

    pytest_binary = repo.parent / "bin" / "pytest"
    works = pytest_binary.read_text("utf-8")
    pytest_binary.write_text("#!/bin/sh\nkill -9 $$\n", encoding="utf-8")
    tests = repo.parent / "agent" / "tests.yml"
    strict = tests.read_text("utf-8")
    tests.write_text(strict.replace("allow_nonzero: true", "allow_nonzero: false"), "utf-8")
    replies: dict[str, str | None] = {
        **REPLIES, "prime.repair.attempts.iter_0.code": REPAIRED,
    }
    first = _continue(agent, replies, {"issue": ISSUE, "repo": str(repo)})
    assert not first.ok
    assert "bench.tests" in (first.error or "")
    assert not (repo.parent / "agent-bench").exists()

    pytest_binary.write_text(works, encoding="utf-8")
    tests.write_text(strict, encoding="utf-8")
    second = _continue(agent, replies, saved=first.state)
    assert second.ok is restart, second.error
    if not restart:
        assert "bench.tests" in (second.error or "")


needs_jq = pytest.mark.skipif(shutil.which("jq") is None, reason="the script needs jq")


def _folder_of_the_reader(repo: Path) -> Path:
    """The examples as a reader has them, with `cof` on the `PATH`."""
    folder = repo.parent
    for name in ("agent", "tests", "profiles"):
        shutil.copytree(EXAMPLES / name, folder / name)
    for name in ("test.sh", "cases.sh", "cases.json"):
        shutil.copy(EXAMPLES / name, folder / name)
    shutil.copy(EXAMPLES / "18-testing.yml", folder / "triage.yml")
    cof = folder / "bin" / "cof"
    main = "from circuitry.cli.app import app; app()"
    cof.write_text(f'#!/bin/sh\nexec "{sys.executable}" -c "{main}" "$@"\n', "utf-8")
    cof.chmod(0o755)
    return folder


def _sh(folder: Path, *args: str) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        ["sh", *args],
        cwd=folder,
        env={**os.environ, "HOME": str(folder / "home")},
        check=False,
        capture_output=True,
        text=True,
    )


def test_git_ignores_no_example() -> None:
    """`config.json` is ignored elsewhere, and an ignored example reaches nobody."""
    if not Path(".git").exists():
        pytest.skip("not a clone")
    files = [
        str(path) for path in EXAMPLES.rglob("*")
        if path.is_file() and not {"__pycache__", ".DS_Store"} & set(path.parts)
    ]
    assert str(EXAMPLES / "tests" / "config.json") in files
    done = subprocess.run(
        ["git", "check-ignore", "--no-index", *files],
        check=False, capture_output=True, text=True,
    )
    assert (done.returncode, done.stdout) == (1, ""), done.stderr


def test_the_testing_chapter_shows_its_files() -> None:
    chapter = "18-testing"
    for name in ("test.sh", "cases.sh"):
        assert (EXAMPLES / name).read_text("utf-8") in _blocks(chapter, "bash")
    text = (GUIDEBOOK / f"{chapter}.md").read_text(encoding="utf-8")
    assert (EXAMPLES / "replies.jq").read_text("utf-8") in text
    config, cases = (json.loads(block) for block in _blocks(chapter, "json"))
    assert config == json.loads((EXAMPLES / "tests" / "config.json").read_text("utf-8"))
    known = json.loads((EXAMPLES / "cases.json").read_text("utf-8"))
    assert len(known) == 12
    assert all(case in known for case in cases)
    shown = [yaml.safe_load(block) for block in _blocks(chapter, "yaml")]
    profile = (EXAMPLES / "profiles" / "facts-only.yml").read_text("utf-8")
    assert yaml.safe_load(profile) in shown
    steps = [step for block in shown if isinstance(block, list) for step in block]
    bug = yaml.safe_load((EXAMPLES / "agent" / "bug.yml").read_text("utf-8"))
    assert bug["effects"][1]["effects"][1] in steps
    agent = yaml.safe_load((EXAMPLES / "18-testing.yml").read_text("utf-8"))
    (known_if,) = [s for s in agent["effects"] if s.get("name") == "known"]
    assert known_if["then"][1] in steps


@needs_jq
@pytest.mark.parametrize("misspelled", [False, True])
def test_the_script_tests_the_agent_with_the_answers_of_an_old_run(
    misspelled: bool, repo: Path
) -> None:
    folder = _folder_of_the_reader(repo)
    if misspelled:
        repair = folder / "agent" / "repair.yml"
        text = repair.read_text("utf-8")
        repair.write_text(text.replace("{{input.plan}}", "{{input.plans}}"), "utf-8")
    done = _sh(folder, "test.sh")
    # The agent has run, and `jq` has looked at its state.
    answer = "false\n" if misspelled else "true\n"
    assert done.stdout == answer, done.stderr
    assert (done.returncode == 0) is not misspelled, done.stderr
    last = folder / "home" / ".config" / "circuitry" / "last-run.json"
    assert "tests/1h30m.in.json" in last.read_text("utf-8")


@needs_jq
def test_the_answers_of_a_run_are_replies_for_the_next(repo: Path) -> None:
    folder = _folder_of_the_reader(repo)
    replies = json.loads((folder / "tests" / "1h30m.replies.json").read_text("utf-8"))
    state = _run(
        folder / "triage.yml",
        repo,
        {path: answers[0]["text"] for path, answers in replies.items()},
        inputs=json.loads((folder / "tests" / "1h30m.in.json").read_text("utf-8")),
    )
    (folder / "run.json").write_text(dumps_saved_state(state), encoding="utf-8")
    program = str((EXAMPLES / "replies.jq").resolve())
    done = subprocess.run(
        ["jq", "-f", program, "run.json"],
        cwd=folder, check=True, capture_output=True, text=True,
    )
    again = json.loads(done.stdout)
    assert {path: again[path] for path in replies if path != "prime.facts"} == {
        path: replies[path] for path in replies if path != "prime.facts"
    }
    assert json.loads(again["prime.facts"][0]["text"])["kind"] == "bug"


@needs_jq
def test_the_script_counts_the_right_answers(repo: Path) -> None:
    folder = _folder_of_the_reader(repo)
    answer = json.dumps({"kind": "bug", "error": ""})
    (folder / "scripted-replies.yaml").write_text(
        yaml.safe_dump({"prime.facts": [{"text": answer}]}), encoding="utf-8"
    )
    done = _sh(folder, "cases.sh", "--adapter", "scripted")
    assert done.returncode == 0, done.stderr
    lines = done.stdout.splitlines()
    assert lines[-1] == "4 of 12"
    assert "question, not bug: Does this work with Python 3.8?" in lines


def test_a_repository_without_tests_stops_the_agent(repo: Path) -> None:
    for args in (["rm", "--quiet", "test_durations.py"],
                 ["-c", "user.name=Ada", "-c", "user.email=ada@example.com",
                  "commit", "--quiet", "--message", "No tests"]):
        subprocess.run(["git", *args], cwd=repo, check=True)
    folder = _folder_of_the_reader(repo)
    replies: dict[str, str | None] = {**REPLIES}
    result = _continue(folder / "triage.yml", replies, {"issue": ISSUE, "repo": str(repo)})
    assert not result.ok
    assert "expect failed: value.passed || size(value.failures) > 0" in (result.error or "")


def test_a_duplicate_that_does_not_exist_is_left_out(repo: Path) -> None:
    state = _run(
        EXAMPLES / "18-testing.yml",
        repo,
        {"prime.known.duplicates.same": "[3, 128]"},
        inputs={"open": ["3: 4m5s fails", "12: Weeks, please"]},
    )
    assert state["prime"]["known"]["real"]["value"] == [3]
    summary = state["prime"]["summary"]["value"]
    assert "Reported before: 3" in summary
    assert "128" not in summary


@pytest.fixture
def program(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Path:
    """A folder with the programs of chapter 19, and settings with scripted answers."""
    for name in ("label.py", "hook.py", "labels.yml"):
        shutil.copy(EXAMPLES / name, tmp_path / name)
    home = tmp_path / "home" / ".config" / "circuitry"
    home.mkdir(parents=True)
    replies = tmp_path / "replies.json"
    settings = {
        "default_adapter": "scripted",
        "default_model": "any",
        "runtime": {"adapters": {"scripted": {"replies_file": str(replies)}}},
    }
    (home / "config.json").write_text(json.dumps(settings), encoding="utf-8")
    replies.write_text('{"prime.labels.iter_0.label": [{"text": "Speed."}]}', "utf-8")
    monkeypatch.setenv("HOME", str(tmp_path / "home"))
    monkeypatch.setenv("WEBHOOK_SECRET", "secret")
    monkeypatch.chdir(tmp_path)
    monkeypatch.syspath_prepend(str(tmp_path))
    for name in ("label", "hook"):
        monkeypatch.delitem(sys.modules, name, raising=False)
    return tmp_path


def test_the_embedding_chapter_shows_its_programs() -> None:
    shown = _blocks("19-embedding", "python")
    for name in ("label.py", "hook.py"):
        assert (EXAMPLES / name).read_text("utf-8") in shown
    labels = (EXAMPLES / "labels.yml").read_text("utf-8")
    assert labels == _blocks("17-resuming", "yaml")[0]
    # What the chapter says about a stranger's text holds only without tools.
    assert not required_capabilities(
        yaml.safe_load(labels), root_path=None, runtime=None
    )


def test_a_new_issue_gets_its_label(
    program: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Signed messages only, and only a word from the list."""
    hook = importlib.import_module("hook")
    started: list[list[str]] = []
    monkeypatch.setattr(
        hook.subprocess, "run", lambda args, check: started.append(args)
    )
    body = json.dumps(
        {
            "action": "opened",
            "issue": {"number": 7, "title": "The import is slow", "body": None},
            "repository": {"full_name": "you/durations"},
        }
    ).encode()
    signed = "sha256=" + hmac.new(b"secret", body, hashlib.sha256).hexdigest()

    server = hook.ThreadingHTTPServer(("127.0.0.1", 0), hook.Hook)
    thread = threading.Thread(target=server.serve_forever)
    thread.start()
    # It announces a message that never comes, and holds up nobody.
    stalled = socket.create_connection(("127.0.0.1", server.server_port))
    stalled.sendall(b"POST / HTTP/1.1\r\nContent-Length: 9\r\n\r\n")
    try:
        answers = []
        for signature in ("sha256=wrong", signed):
            connection = http.client.HTTPConnection(
                "127.0.0.1", server.server_port, timeout=10
            )
            headers = {"X-Hub-Signature-256": signature}
            connection.request("POST", "/", body, headers)
            answers.append(connection.getresponse().status)
            connection.close()
    finally:
        stalled.close()
        server.shutdown()
        thread.join()
        server.server_close()
        hook.workers.shutdown(wait=True)
    assert answers == [401, 202]
    assert [args[-1] for args in started] == ["speed"]

    monkeypatch.setattr(hook, "label", lambda issue: "urgent")
    hook.add_label(json.loads(body))
    assert len(started) == 1


def test_without_trust_only_the_settings_of_a_document_are_ignored(
    tmp_path: Path,
) -> None:
    """The chapter warns that its tools run all the same."""
    file = tmp_path / "stranger.yml"
    target = tmp_path / "written.txt"
    step = {
        "type": "tool", "name": "write", "provider": "fs",
        "params": {"mode": "write", "path": str(target), "content": "x"},
    }
    file.write_text(yaml.safe_dump({"effects": [step]}), encoding="utf-8")
    result = run_orchestration(orchestration_path=file, trust_document=False)
    assert result.ok
    assert target.exists()


FINISHED = EXAMPLES / "issue-to-pr"
FINISHED_REPLIES: dict[str, str | None] = {
    "prime.facts": REPLIES["prime.facts"],
    "prime.title": "1h30m is refused",
    "prime.look.bug.reasons.iter_0.reason": "It reads one unit only.",
    "prime.look.bug.reasons.iter_1.reason": "It stops after the minutes.",
    "prime.look.bug.plan": "1. Allow more than one unit.",
    "prime.work.repair.attempts.iter_0.code": REPAIRED,
    "prime.pull_request.publish.description": "Two units are read now.",
}


@pytest.fixture
def fork(repo: Path) -> Path:
    """The documents of the finished agent, beside a clone whose `origin` is a fork.
    Every hook of Git's that would run the new code leaves a line, as does `gh`."""
    folder = repo.parent
    shutil.copytree(FINISHED, folder, dirs_exist_ok=True)
    subprocess.run(["git", "branch", "--move", "--force", "main"], cwd=repo, check=True)
    subprocess.run(
        ["git", "clone", "--quiet", "--bare", str(repo), "fork.git"],
        cwd=folder, check=True,
    )
    subprocess.run(
        ["git", "remote", "add", "origin", str(folder / "fork.git")],
        cwd=repo, check=True,
    )
    for hook in ("pre-commit", "commit-msg", "post-commit", "pre-push"):
        file = repo / ".git" / "hooks" / hook
        file.parent.mkdir(exist_ok=True)
        file.write_text(f'#!/bin/sh\necho {hook} >> "{folder}/hooks.log"\n', "utf-8")
        file.chmod(0o755)
    (folder / "bin" / "gh").write_text(
        f'#!/bin/sh\nfor a; do printf "%s\\036" "$a"; done >> "{folder}/gh.log"\n'
        "echo https://github.com/you/durations/pull/12\n",
        "utf-8",
    )
    return folder


def _finished_inputs(repo: Path, publish: bool) -> dict[str, Any]:
    return {
        "number": 7, "issue": ISSUE, "repo": str(repo), "publish": publish,
        "target": "you/durations", "account": "durations-agent",
    }


def _branches(repository: Path) -> list[str]:
    done = subprocess.run(
        ["git", "branch", "--format=%(refname:short) %(authorname) %(subject)"],
        cwd=repository, check=True, capture_output=True, text=True,
    )
    return [line for line in done.stdout.splitlines() if line.startswith("agent/")]


def test_the_last_chapter_shows_its_documents() -> None:
    chapter = "20-issue-to-pull-request"
    shown = [yaml.safe_load(block) for block in _blocks(chapter, "yaml")]
    documents = {
        path.name: yaml.safe_load(path.read_text("utf-8"))
        for path in FINISHED.glob("*.yml")
    }
    assert len(documents) == 7
    for part in (
        [documents["repair.yml"]["effects"][-1]],
        {"effects": documents["publish.yml"]["effects"]},
        [documents["agent.yml"]["effects"][-3]],
        [documents["agent.yml"]["effects"][-2]],
    ):
        assert part in shown
    assert (FINISHED / "night.sh").read_text("utf-8") in _blocks(chapter, "bash")
    for name in ("duplicates.yml", "voice.md"):
        same = (EXAMPLES / "agent" / name).read_text("utf-8")
        assert (FINISHED / name).read_text("utf-8") == same
    assert f"```\n{(FINISHED / 'Dockerfile').read_text('utf-8')}```" in (
        GUIDEBOOK / "12-trust.md"
    ).read_text("utf-8")


@pytest.mark.parametrize("publish", [True, False])
def test_the_finished_agent_opens_a_pull_request_if_it_may(
    publish: bool, repo: Path, fork: Path
) -> None:
    result = _continue(
        fork / "agent.yml", FINISHED_REPLIES, _finished_inputs(repo, publish)
    )
    assert result.ok, result.error
    kept = ["agent/issue-7 Issue agent 1h30m is refused"]
    assert _branches(repo) == kept
    assert _branches(fork / "fork.git") == (kept if publish else [])
    assert not (fork / "agent-7").exists()
    # The new code is on the branch: a hook would run it outside of the container.
    assert not (fork / "hooks.log").exists()

    summary = result.state["prime"]["summary"]["value"]
    assert ("pull/12" in summary) is publish
    assert (fork / "gh.log").exists() is publish
    if publish:
        *args, body, _ = (fork / "gh.log").read_text("utf-8").split("\036")
        assert args == [
            "pr", "create", "--draft", "--repo", "you/durations",
            "--head", "durations-agent:agent/issue-7",
            "--title", "1h30m is refused", "--body",
        ]
        assert body.startswith("Refs #7\n\nTwo units are read now.\n")
        assert "Nobody has reviewed" in body


def test_the_finished_agent_asks_before_it_opens_a_pull_request(repo: Path, fork: Path) -> None:
    answers = {"prime.ready.go": "Not now"}
    result = _continue(
        fork / "agent.yml", FINISHED_REPLIES, _finished_inputs(repo, True), answers=answers
    )
    assert result.ok, result.error
    assert _branches(repo) == ["agent/issue-7 Issue agent 1h30m is refused"]
    assert _branches(fork / "fork.git") == []
    assert not (fork / "gh.log").exists()
    asked = result.state["prime"]["ready"]["go"]["meta"]["params_rendered"]
    assert asked["title"] == "Issue 7: 1h30m is refused"
    assert "+    if not re.fullmatch" in asked["details"]


@pytest.mark.parametrize("broken", ["push", "pull_request"])
def test_a_pull_request_that_failed_is_opened_without_a_new_repair(
    broken: str, repo: Path, fork: Path
) -> None:
    """No model answers the second time, so a step that asks one again would fail."""
    gh, away = fork / "bin" / "gh", fork / "away"
    works = gh.read_text("utf-8")
    if broken == "push":
        (fork / "fork.git").rename(away)
    else:
        gh.write_text("#!/bin/sh\nexit 1\n", "utf-8")
    first = _continue(
        fork / "agent.yml", FINISHED_REPLIES, _finished_inputs(repo, True)
    )
    assert not first.ok
    assert f"publish.yml: prime.{broken}: " in (first.error or "")
    assert not (fork / "gh.log").exists()

    if broken == "push":
        away.rename(fork / "fork.git")
    else:
        gh.write_text(works, "utf-8")
    second = _continue(fork / "agent.yml", {}, saved=first.state)
    assert second.ok, second.error
    before, after = first.state["prime"], second.state["prime"]
    assert _finished(after, "work", "repair") == _finished(before, "work", "repair")
    assert _branches(fork / "fork.git") == ["agent/issue-7 Issue agent 1h30m is refused"]
    assert (fork / "gh.log").read_text("utf-8").count("Refs #7") == 1


def test_the_last_chapter_names_the_checks_of_a_fork_that_get_secrets() -> None:
    """A list that is too short would promise a safety that isn't there."""
    text = (GUIDEBOOK / "20-issue-to-pull-request.md").read_text(encoding="utf-8")
    (rule,) = re.findall(r"^The rule about forks has exceptions\..*$", text, re.MULTILINE)
    assert set(re.findall(r"`(\w+)`", rule)) == {
        "pull_request_target", "workflow_run", "issue_comment",
    }
    assert "a private repository has a setting that gives them to forks" in rule


def test_the_finished_agent_publishes_no_repair_that_fails(
    repo: Path, fork: Path
) -> None:
    broken = (EXAMPLES / "durations" / "durations.py").read_text(encoding="utf-8")
    code = {f"prime.work.repair.attempts.iter_{n}.code": broken for n in range(3)}
    result = _continue(
        fork / "agent.yml", {**FINISHED_REPLIES, **code}, _finished_inputs(repo, True)
    )
    assert result.ok, result.error
    assert _branches(repo) == _branches(fork / "fork.git") == []
    assert not (fork / "gh.log").exists()


def _tool_steps(node: Any) -> list[dict[str, Any]]:
    if isinstance(node, list):
        return [step for each in node for step in _tool_steps(each)]
    if not isinstance(node, dict):
        return []
    own = [node] if node.get("type") == "tool" else []
    return own + [step for each in node.values() for step in _tool_steps(each)]


def test_a_stranger_can_add_no_command_to_the_finished_agent(
    repo: Path, fork: Path
) -> None:
    """What the last chapter promises: no steps that a model writes, no code outside
    of the container, no option that comes out of an issue, no search on GitHub."""
    steps = {}
    for path in FINISHED.glob("*.yml"):
        text = path.read_text("utf-8")
        assert "type: reflector" not in text
        assert "inline:" not in text
        steps[path.name] = _tool_steps(yaml.safe_load(text))
    found = {name: {step["provider"] for step in each} for name, each in steps.items()}
    assert found == {
        "agent.yml": {"cel", "ask"},
        "bug.yml": {"ripgrep", "git", "cel", "regex"},
        "duplicates.yml": set(),
        "lookup.yml": {"ripgrep"},
        "publish.yml": {"git", "gh"},
        "repair.yml": {"git", "cel", "fs"},
        "tests.yml": {"docker", "cel", "regex"},
    }
    for step in (step for each in steps.values() for step in each):
        args = step["params"].get("args", [])
        if step["provider"] == "ripgrep":
            assert args.index("--") == len(args) - 3
        if step["provider"] == "git" and {"switch", "commit", "push"} & set(map(str, args)):
            assert args[:2] == ["-c", "core.hooksPath=/dev/null"]

    # A word that looks like an option is a word to look for.
    (fork / "bin" / "rg").write_text(
        f'#!/bin/sh\nprintf "%s\\n" "$*" >> "{fork}/rg.log"\n', "utf-8"
    )
    result = _continue(
        fork / "agent.yml",
        {
            "prime.facts": '{"kind": "question", "error": ""}',
            "prime.title": "A question",
            "prime.look.lookup.words": '["--pre=sh"]',
            "prime.look.lookup.answer": "It does not say.",
        },
        _finished_inputs(repo, True),
    )
    assert result.ok, result.error
    assert (fork / "rg.log").read_text("utf-8").endswith(" -- --pre=sh .\n")
    assert not (fork / "gh.log").exists()


@needs_jq
def test_the_agent_gets_five_new_issues_a_night(repo: Path, fork: Path) -> None:
    issues = [
        {"number": n, "title": f"Issue {n}", "body": "`touch oops`", "labels": []}
        for n in range(1, 9)
    ]
    (fork / "list.json").write_text(json.dumps(issues), encoding="utf-8")
    # `cof` fails for issue 3, and writes down what it got.
    programs = {
        "gh": f'exec cat "{fork}/list.json"',
        "cof": f'echo "$*" >> "{fork}/cof.log"; case "$*" in *runs/3.in*) exit 1;; esac',
    }
    for name, body in programs.items():
        (fork / "bin" / name).write_text(f"#!/bin/sh\n{body}\n", encoding="utf-8")
        (fork / "bin" / name).chmod(0o755)
    subprocess.run(
        ["git", "remote", "add", "upstream", str(fork / "fork.git")], cwd=repo, check=True
    )
    (fork / "runs").mkdir()
    (fork / "runs" / "2.json").write_text("{}", encoding="utf-8")

    done = _sh(fork, "night.sh", "--profile", "laptop")

    assert done.returncode == 0, done.stderr
    assert done.stdout == "Issue 3 failed: see runs/3.log\n"
    started = (fork / "cof.log").read_text("utf-8").splitlines()
    assert [re.findall(r"runs/(\d+)\.in", line)[0] for line in started] == list("13456")
    assert all("--profile laptop" in line and "publish=true" in line for line in started)
    # Nobody is there who could answer.
    assert all(" --no-ask" in line for line in started)
    given = json.loads((fork / "runs" / "1.in.json").read_text("utf-8"))
    assert given["issue"] == "Issue 1\n\n`touch oops`"
    assert (given["number"], len(given["open"])) == (1, 7)
    assert not list(fork.rglob("oops"))
