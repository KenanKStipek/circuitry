"""`claude_code` with a JSON schema streams its answer as a structured-
output tool call's own `input_json_delta` events, not `text_delta`
(issue #856): `phase` still moves `thinking` -> `writing`, and
`text_tail` is the JSON written so far, exactly as for a plain reply.
Not a `tests/conformance/cases/` case (those only ever compare a run's
*final* state) -- this samples `--live-state` while a bounded fake is
deliberately held open by a semaphore file, the same reason
`test_prompt_live_state.py` isn't one either.
"""

from __future__ import annotations

import json
import subprocess
import sys
import time
from pathlib import Path

import pytest

from . import harness

_POLL_DEADLINE_SECONDS = 20.0
_POLL_INTERVAL_SECONDS = 0.1

_FAKE_CLAUDE_SCHEMA = '''#!/usr/bin/env python3
"""A fake `claude` that streams a thinking delta, waits for the first
semaphore, streams its answer as a structured-output tool call's own
`input_json_delta` events, waits for the second, then prints the
terminal result -- bounded (#661): gives up and exits once orphaned or
after 120 s, whichever comes first."""

from __future__ import annotations

import json
import os
import sys
import time


def _wait_for(path, parent, deadline):
    while not os.path.exists(path):
        if os.getppid() != parent or time.monotonic() > deadline:
            raise SystemExit(1)
        time.sleep(0.05)


assert "--json-schema" in sys.argv[1:], "this case must run with a schema"
sys.stdin.read()
go1 = os.environ["GO_FILE_1"]
go2 = os.environ["GO_FILE_2"]
parent = os.getppid()
deadline = time.monotonic() + 120

sys.stdout.write(
    json.dumps({"type": "system", "subtype": "init", "session_id": "sess-schema-live"}) + "\\n"
)
sys.stdout.write(
    json.dumps(
        {
            "type": "stream_event",
            "event": {
                "type": "content_block_delta",
                "delta": {"type": "thinking_delta", "thinking": "hmm "},
            },
        }
    )
    + "\\n"
)
sys.stdout.flush()
_wait_for(go1, parent, deadline)

sys.stdout.write(
    json.dumps(
        {
            "type": "stream_event",
            "event": {
                "type": "content_block_start",
                "index": 1,
                "content_block": {
                    "type": "tool_use",
                    "id": "toolu_1",
                    "name": "StructuredOutput",
                    "input": {},
                },
            },
        }
    )
    + "\\n"
)
sys.stdout.write(
    json.dumps(
        {
            "type": "stream_event",
            "event": {
                "type": "content_block_delta",
                "delta": {"type": "input_json_delta", "partial_json": \'{"echo": "Par\'},
            },
        }
    )
    + "\\n"
)
sys.stdout.flush()
_wait_for(go2, parent, deadline)

sys.stdout.write(
    json.dumps(
        {
            "type": "stream_event",
            "event": {
                "type": "content_block_delta",
                "delta": {"type": "input_json_delta", "partial_json": \'is"}\'},
            },
        }
    )
    + "\\n"
)
usage = {"input": 3, "output": 2, "cacheRead": 0, "cacheWrite": 0, "cost": {"total": 0.001}}
sys.stdout.write(
    json.dumps(
        {
            "type": "result",
            "subtype": "success",
            "is_error": False,
            "result": "",
            "structured_output": {"echo": "Paris"},
            "session_id": "sess-schema-live",
            "total_cost_usd": 0.001,
            "usage": usage,
        }
    )
    + "\\n"
)
'''

_ORCHESTRATION = """\
name: prompt-live-state-schema-sample
adapter: claude_code
effects:
  - type: prompt
    name: ask
    prompt_type: object
    template: "Capital of France?"
    schema:
      type: object
      properties:
        echo: {type: string}
      required: [echo]
"""


def _write_fixture(tmp_path: Path) -> tuple[Path, Path, Path]:
    case_dir = tmp_path / "doc"
    fakes_dir = case_dir / "fakes"
    fakes_dir.mkdir(parents=True)
    (case_dir / "orchestration.yml").write_text(_ORCHESTRATION, encoding="utf-8")
    go1 = tmp_path / "go1"
    go2 = tmp_path / "go2"
    config = {
        "runtime": {
            "adapters": {
                "claude_code": {"env": {"GO_FILE_1": str(go1), "GO_FILE_2": str(go2)}},
            }
        }
    }
    (case_dir / "config.json").write_text(json.dumps(config), encoding="utf-8")
    fake_path = fakes_dir / "claude"
    fake_path.write_text(_FAKE_CLAUDE_SCHEMA, encoding="utf-8")
    fake_path.chmod(0o700)
    return case_dir, go1, go2


def _poll_live(live_state_path: Path, predicate) -> dict | None:
    deadline = time.monotonic() + _POLL_DEADLINE_SECONDS
    while time.monotonic() < deadline:
        if live_state_path.exists():
            try:
                data = json.loads(live_state_path.read_text(encoding="utf-8"))
            except (json.JSONDecodeError, OSError):
                data = None
            if data is not None:
                live = data.get("prime", {}).get("ask", {}).get("meta", {}).get("live")
                if isinstance(live, dict) and predicate(live):
                    return live
        time.sleep(_POLL_INTERVAL_SECONDS)
    return None


def _run(cmd: list[str], *, cwd: Path, env: dict[str, str]) -> subprocess.Popen:
    return subprocess.Popen(
        cmd,
        cwd=cwd,
        env=env,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    )


def _sample(tmp_path: Path, *, binary: Path | None) -> tuple[dict, dict]:
    case_dir, go1, go2 = _write_fixture(tmp_path)
    home_dir = tmp_path / "home"
    home_dir.mkdir()
    live_state_path = tmp_path / "live-state.json"
    out_path = tmp_path / "out.json"
    if binary is None:
        cmd = [
            sys.executable, "-m", "circuitry.cli.app", "run", "orchestration.yml",
            "--out", str(out_path), "--quiet", "--config", "config.json",
            "--live-state", str(live_state_path),
        ]  # fmt: skip
    else:
        cmd = [
            str(binary), "config.json", "orchestration.yml",
            "--out", str(out_path),
            "--live-state", str(live_state_path),
        ]  # fmt: skip
    proc = _run(cmd, cwd=case_dir, env=harness._sandboxed_env(case_dir, home_dir))
    try:
        thinking = _poll_live(live_state_path, lambda live: live.get("phase") == "thinking")
        assert thinking is not None, "never observed phase == thinking"
        time.sleep(1.1)
        go1.write_text("go", encoding="utf-8")

        writing = _poll_live(live_state_path, lambda live: live.get("phase") == "writing")
        assert writing is not None, "never observed phase == writing"
        go2.write_text("go", encoding="utf-8")

        stdout, stderr = proc.communicate(timeout=harness.DEFAULT_TIMEOUT_SECONDS)
    finally:
        if proc.poll() is None:
            proc.kill()
            proc.wait(timeout=5)
    assert proc.returncode == 0, f"run failed: {stdout}\n{stderr}"
    final_state = json.loads(live_state_path.read_text(encoding="utf-8"))
    assert "live" not in final_state["prime"]["ask"]["meta"]
    assert final_state["prime"]["ask"]["value"] == {"echo": "Paris"}
    return thinking, writing


@pytest.fixture(scope="module")
def electricity_binary() -> Path | None:
    binary, failure = harness.resolve_electricity_binary()
    if failure is not None:
        pytest.fail(failure)
    return binary


@pytest.mark.parametrize("use_electricity", [False, True], ids=["python", "electricity"])
def test_claude_code_schema_phase_and_tail_sampled_mid_stream(
    tmp_path: Path, use_electricity: bool, electricity_binary: Path | None
) -> None:
    if use_electricity and electricity_binary is None:
        pytest.skip("cargo not available; electricity binary cannot be built")
    thinking, writing = _sample(
        tmp_path, binary=electricity_binary if use_electricity else None
    )

    assert thinking["phase"] == "thinking"
    assert thinking["thinking_tail"] == "hmm "
    assert "text_tail" not in thinking

    assert writing["phase"] == "writing"
    # The JSON written so far by the structured-output tool call's own
    # streamed arguments -- a non-empty suffix of what the fake has sent
    # up to this sample.
    assert writing["text_tail"]
    assert '{"echo": "Par'.endswith(writing["text_tail"])
