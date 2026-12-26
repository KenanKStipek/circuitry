"""What the command tools do on both engines and a case directory can't
show (#1045): the bundled `agents/agent_loop.yml`, whole, with the `scripted`
adapter against a throwaway repository, and a run that is stopped while a
command of theirs is running.
"""

from __future__ import annotations

import json
import os
import signal
import subprocess
import sys
import time
from pathlib import Path
from typing import Any

import pytest

from . import harness
from .normalize import (
    assert_states_equal,
    normalize_for_comparison,
    redact_runtime_strings,
)

ENGINES = ("cof", "electricity")
AGENT_LOOP = Path(__file__).resolve().parents[2] / "src/circuitry/curation/agents/agent_loop.yml"

#: Finds the pattern as ripgrep would, but doesn't need it installed.
_FAKE_RG = '''#!/bin/sh
for arg in "$@"; do
  case "$arg" in --regexp=*) pattern="${arg#--regexp=}" ;; esac
  last="$arg"
done
exec grep -rn -e "$pattern" "$last"
'''

#: Says who it is, then runs until it is killed, whatever else it is sent;
#: gives up by itself after a minute.
_STUBBORN = '''#!/bin/sh
trap '' TERM INT
echo $$ > "$PID_FILE.new"
mv "$PID_FILE.new" "$PID_FILE"
i=0
while [ $i -lt 300 ]; do sleep 0.2; i=$((i + 1)); done
'''

#: One tool for each way that a command is started.
_SLOW_CALLS = {
    "git": ("git", "{args: [status]}"),
    "gpg": ("gpg", "{mode: decrypt, input: x}"),
    "diff_patch": ("patch", "{mode: patch, patch: x, target: y}"),
    "pdf_render": ("weasyprint", "{input: x, output: page.pdf}"),
}


@pytest.fixture(scope="module")
def electricity_binary() -> Path:
    """The shared `electricity` binary -- see `harness.resolve_electricity_binary`."""
    binary, failure = harness.resolve_electricity_binary()
    if failure is not None:
        pytest.fail(failure)
    if binary is None:
        pytest.skip("cargo not available; electricity binary cannot be built")
    return binary


def _command(engine: str, binary: Path, *args: str) -> list[str]:
    program = [str(binary)] if engine == "electricity" else [sys.executable, "-m", "circuitry.cli.app"]
    return [*program, "run", *args]


def _script(path: Path, text: str) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text, encoding="utf-8")
    path.chmod(0o755)


def _repository(root: Path, env: dict[str, str]) -> None:
    (root / "src").mkdir(parents=True)
    source = "def parse_duration(text):\n    raise ValueError('invalid duration')\n"
    (root / "src" / "durations.py").write_text(source, encoding="utf-8")
    (root / "README.md").write_text("A duration parser.\n", encoding="utf-8")
    author = ["-c", "user.name=Test", "-c", "user.email=test@example.com"]
    message = ["commit", "-q", "-m", "Add the duration parser"]
    for args in (["init", "-q", "-b", "main"], ["add", "."], [*author, *message]):
        subprocess.run(["git", *args], cwd=root, env=env, check=True, capture_output=True)
    (root / "README.md").write_text("A duration parser, documented.\n", encoding="utf-8")


def _decision(tool: str, **args: str) -> dict[str, Any]:
    done = not tool
    answer = "It always raises." if done else ""
    said = {"thought": "next", "tool": tool, "args": args, "done": done, "answer": answer}
    return {"text": json.dumps(said), "tokens_sent": 10, "tokens_received": 5}


def test_the_bundled_agent_loop_gives_the_same_state_on_both_engines(
    tmp_path: Path, electricity_binary: Path
) -> None:
    decisions = [
        _decision("list_dir", path="src"),
        _decision("search", pattern="parse_duration", path="."),
        _decision("search", pattern="nowhere to be found", path="."),
        _decision("read_file", path="src/durations.py"),
        _decision("read_file", path="../outside.txt"),
        _decision("git_status"),
        _decision("git_log"),
        _decision("git_diff"),
        _decision("git_show", rev="HEAD"),
        _decision("git_show", rev="no-such-revision"),
        _decision("format_disk"),
        _decision(""),
    ]
    env = harness._sandboxed_env(tmp_path, tmp_path / "home")
    env |= {
        "GIT_CONFIG_GLOBAL": os.devnull,
        "GIT_CONFIG_NOSYSTEM": "1",
        "GIT_AUTHOR_DATE": "2026-01-01T00:00:00Z",
        "GIT_COMMITTER_DATE": "2026-01-01T00:00:00Z",
        "LC_ALL": "C",
    }
    workdir = tmp_path / "project"
    _repository(workdir, env)
    _script(tmp_path / "bin" / "rg", _FAKE_RG)
    replies = {f"prime.agent.iter_{i}.decide": [said] for i, said in enumerate(decisions)}
    (tmp_path / "replies.json").write_text(json.dumps(replies), encoding="utf-8")
    runtime = {
        "adapters": {"scripted": {"replies_file": str(tmp_path / "replies.json")}},
        "plugins": {"ripgrep": {"binary": str(tmp_path / "bin" / "rg")}},
    }
    config = {"default_adapter": "scripted", "default_model": "test", "runtime": runtime}
    (tmp_path / "config.json").write_text(json.dumps(config), encoding="utf-8")
    transcript = tmp_path / "transcript.md"

    states, transcripts = [], []
    for engine in ENGINES:
        (tmp_path / "home").mkdir(exist_ok=True)
        out = tmp_path / f"{engine}.json"
        inputs = {
            "task": "Why does parse_duration fail?",
            "workdir": str(workdir),
            "max_steps": str(len(decisions)),
            "transcript": str(transcript),
        }
        given = [part for name, value in inputs.items() for part in ("-e", f"{name}={value}")]
        run = subprocess.run(
            _command(
                engine, electricity_binary, str(AGENT_LOOP), "--config", "config.json",
                "--out", str(out), "--quiet", *given,
            ),
            cwd=tmp_path, env=env, capture_output=True, text=True, timeout=120, check=False,
        )
        assert run.returncode == 0, (engine, run.stdout, run.stderr)
        state = json.loads(out.read_text(encoding="utf-8"))
        run_id = state["prime"]["run_id"]["value"]
        state = redact_runtime_strings(state, [(run_id, "<RUN_ID>"), (str(out), "<OUT>")])
        states.append(normalize_for_comparison(state, []))
        transcripts.append(transcript.read_text(encoding="utf-8"))

    cof, electricity = states
    assert cof["prime"]["answer"]["value"] == "It always raises."
    said = transcripts[0]
    for part in (
        "durations.py:1:def parse_duration", " M README.md", "Add the duration parser",
        "+A duration parser, documented.", "no-such-revision", "Unknown tool.",
    ):
        assert part in said, part
    assert transcripts[1] == said
    assert_states_equal(electricity, cof)


def _is_gone(pid: int) -> bool:
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return True
    return False


def _wait_until(condition: Any, what: str, timeout: float = 20.0) -> None:
    deadline = time.monotonic() + timeout
    while not condition():
        assert time.monotonic() < deadline, f"{what} within {timeout}s"
        time.sleep(0.05)


@pytest.mark.parametrize("tool", sorted(_SLOW_CALLS))
def test_a_stopped_run_kills_the_command_that_is_running(
    tool: str, tmp_path: Path, electricity_binary: Path
) -> None:
    command, params = _SLOW_CALLS[tool]
    _script(tmp_path / "fakes" / command, _STUBBORN)
    document = f"effects:\n  - {{type: tool, name: slow, provider: {tool}, params: {params}}}\n"
    (tmp_path / "d.yml").write_text(document, encoding="utf-8")
    (tmp_path / "config.json").write_text("{}", encoding="utf-8")
    (tmp_path / "home").mkdir()

    ends = []
    for engine in ENGINES:
        pid_file, out = tmp_path / f"{engine}.pid", tmp_path / f"{engine}.json"
        env = harness._sandboxed_env(tmp_path, tmp_path / "home") | {"PID_FILE": str(pid_file)}
        run = subprocess.Popen(
            _command(
                engine, electricity_binary, "d.yml", "--config", "config.json",
                "--out", str(out), "--quiet",
            ),
            cwd=tmp_path, env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
        )
        try:
            _wait_until(pid_file.exists, f"{engine} started {command}")
            pid = int(pid_file.read_text(encoding="utf-8"))
            run.send_signal(signal.SIGTERM)
            code = run.wait(timeout=20)
        finally:
            run.kill()
            run.wait(timeout=20)
        _wait_until(lambda pid=pid: _is_gone(pid), f"{engine} ended {command}", 5.0)
        step = json.loads(out.read_text(encoding="utf-8"))["prime"]["slow"]
        ends.append((code, step["value"], step["meta"]["error"], step["meta"].get("exit_code")))

    assert ends[0][0] == 143
    assert ends[1] == ends[0]
