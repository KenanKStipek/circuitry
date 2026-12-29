"""Both engines publish the same new `meta.live` keys while a streamed
`prompt` effect through `pi`/`claude_code` is still running (issue
#856): `phase` moves from `thinking` to `writing`, `thinking_chars`
grows, and `text_tail` is always a suffix of the text sent so far.
Also `phase_started_at`/`thinking_ms` (#882), the moment the current
phase began and the time spent in thinking phases that have ended.
Not a `tests/conformance/cases/` case (those only ever compare a run's
*final* state) -- this samples `--live-state` while a bounded fake is
deliberately held open by a semaphore file, for each engine in turn,
the same reason `test_agent_live_state.py` isn't one either.
"""

from __future__ import annotations

import json
import os
import signal
import subprocess
import sys
import time
from pathlib import Path

import pytest

from . import harness

_POLL_DEADLINE_SECONDS = 20.0
_POLL_INTERVAL_SECONDS = 0.1

_FAKE_PI = '''#!/usr/bin/env python3
"""A fake `pi` that streams a thinking delta, waits for the first
semaphore, streams a text delta, waits for the second, then finishes --
bounded (#661): gives up and exits once orphaned or after 120 s,
whichever comes first, never waiting forever."""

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


attached = [arg[1:] for arg in sys.argv[1:] if arg.startswith("@")]
with open(attached[0], encoding="utf-8") as handle:
    handle.read()

if "PID_FILE" in os.environ:
    with open(os.environ["PID_FILE"], "w", encoding="utf-8") as handle:
        handle.write(str(os.getpid()))

go1 = os.environ["GO_FILE_1"]
go2 = os.environ["GO_FILE_2"]
parent = os.getppid()
deadline = time.monotonic() + 120

stream_usage = {"input": 3, "output": 0, "totalTokens": 3, "cost": {"total": 0}}
sys.stdout.write(json.dumps({"type": "session", "id": "sess-prompt-live"}) + "\\n")
sys.stdout.write(
    json.dumps(
        {
            "type": "message_update",
            "usage": stream_usage,
            "assistantMessageEvent": {
                "type": "thinking_delta",
                "contentIndex": 0,
                "delta": "hmm ",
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
            "type": "message_update",
            "usage": stream_usage,
            "assistantMessageEvent": {
                "type": "text_delta",
                "contentIndex": 1,
                "delta": "Paris",
            },
        }
    )
    + "\\n"
)
sys.stdout.flush()
_wait_for(go2, parent, deadline)

usage = {"input": 3, "output": 2, "cacheRead": 0, "cacheWrite": 0, "cost": {"total": 0.001}}
sys.stdout.write(
    json.dumps(
        {
            "type": "message_end",
            "message": {
                "role": "assistant",
                "usage": usage,
                "content": [{"type": "text", "text": "Paris"}],
                "stopReason": "stop",
            },
        }
    )
    + "\\n"
)
'''

_FAKE_CLAUDE = '''#!/usr/bin/env python3
"""A fake `claude` that streams a thinking delta, waits for the first
semaphore, streams a text delta, waits for the second, then finishes --
bounded (#661) the same way the fake `pi` above is."""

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


sys.stdin.read()
if "PID_FILE" in os.environ:
    with open(os.environ["PID_FILE"], "w", encoding="utf-8") as handle:
        handle.write(str(os.getpid()))
go1 = os.environ["GO_FILE_1"]
go2 = os.environ["GO_FILE_2"]
parent = os.getppid()
deadline = time.monotonic() + 120

sys.stdout.write(
    json.dumps({"type": "system", "subtype": "init", "session_id": "sess-prompt-live"}) + "\\n"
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
                "type": "content_block_delta",
                "delta": {"type": "text_delta", "text": "Paris"},
            },
        }
    )
    + "\\n"
)
sys.stdout.flush()
_wait_for(go2, parent, deadline)

result = {
    "type": "result",
    "subtype": "success",
    "is_error": False,
    "result": "Paris",
    "session_id": "sess-prompt-live",
    "total_cost_usd": 0.001,
    "usage": {"input_tokens": 3, "output_tokens": 2},
}
sys.stdout.write(json.dumps(result) + "\\n")
'''

_ORCHESTRATIONS = {
    "pi": """\
name: prompt-live-state-sample
adapter: pi
effects:
  - type: prompt
    name: ask
    template: "Capital of France?"
""",
    "claude_code": """\
name: prompt-live-state-sample
adapter: claude_code
effects:
  - type: prompt
    name: ask
    template: "Capital of France?"
""",
}

_FAKES = {"pi": _FAKE_PI, "claude_code": _FAKE_CLAUDE}


def _write_fixture(
    tmp_path: Path, engine: str, *, pid_file: Path | None = None
) -> tuple[Path, Path, Path]:
    case_dir = tmp_path / "doc"
    fakes_dir = case_dir / "fakes"
    fakes_dir.mkdir(parents=True)
    (case_dir / "orchestration.yml").write_text(_ORCHESTRATIONS[engine], encoding="utf-8")
    go1 = tmp_path / "go1"
    go2 = tmp_path / "go2"
    env = {"GO_FILE_1": str(go1), "GO_FILE_2": str(go2)}
    if pid_file is not None:
        env["PID_FILE"] = str(pid_file)
    config = {"runtime": {"adapters": {engine: {"env": env}}}}
    (case_dir / "config.json").write_text(json.dumps(config), encoding="utf-8")
    fake_path = fakes_dir / ("pi" if engine == "pi" else "claude")
    fake_path.write_text(_FAKES[engine], encoding="utf-8")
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


def _sample(engine: str, tmp_path: Path, *, binary: Path | None) -> tuple[dict, dict]:
    """Samples `meta.live` once while `phase == "thinking"`, releases the
    first semaphore, samples again once `phase == "writing"`, then
    releases the second and waits for the run to finish. Returns
    `(thinking_sample, writing_sample)`."""
    case_dir, go1, go2 = _write_fixture(tmp_path, engine)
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
        thinking = _poll_live(
            live_state_path, lambda live: live.get("phase") == "thinking"
        )
        assert thinking is not None, "never observed phase == thinking"
        # Both engines publish a delta immediately only once the 1 s
        # throttle window since the last publish has passed -- clearing
        # it here means the text delta below lands outside it too,
        # rather than depending on either engine's own delayed-flush
        # timer (whose own exact cadence isn't this test's concern).
        time.sleep(1.1)
        go1.write_text("go", encoding="utf-8")

        writing = _poll_live(
            live_state_path, lambda live: live.get("phase") == "writing"
        )
        assert writing is not None, "never observed phase == writing"
        go2.write_text("go", encoding="utf-8")

        stdout, stderr = proc.communicate(timeout=harness.DEFAULT_TIMEOUT_SECONDS)
    finally:
        if proc.poll() is None:
            proc.kill()
            proc.wait(timeout=5)
    assert proc.returncode == 0, f"run failed: {stdout}\n{stderr}"
    # The tails exist only while the attempt runs (#856): the final
    # --live-state write (byte-identical to --out) must carry no "live"
    # key at all once the run has finished, on either engine.
    final_state = json.loads(live_state_path.read_text(encoding="utf-8"))
    assert "live" not in final_state["prime"]["ask"]["meta"]
    assert live_state_path.read_bytes() == out_path.read_bytes()
    return thinking, writing


@pytest.fixture(scope="module")
def electricity_binary() -> Path | None:
    binary, failure = harness.resolve_electricity_binary()
    if failure is not None:
        pytest.fail(failure)
    return binary


@pytest.mark.parametrize("engine", ["pi", "claude_code"])
@pytest.mark.parametrize("use_electricity", [False, True], ids=["python", "electricity"])
def test_phase_and_tails_sampled_mid_stream(
    tmp_path: Path, engine: str, use_electricity: bool, electricity_binary: Path | None
) -> None:
    if use_electricity and electricity_binary is None:
        pytest.skip("cargo not available; electricity binary cannot be built")
    thinking, writing = _sample(
        engine, tmp_path, binary=electricity_binary if use_electricity else None
    )

    assert thinking["v"] == 1
    assert thinking["streaming"] is True
    assert thinking["first_token_at"] is not None
    assert thinking["phase"] == "thinking"
    # #882: in the first phase, `phase_started_at` is `first_token_at`,
    # and `thinking_ms` is 0 -- this, the first thinking stretch, hasn't
    # ended yet.
    assert thinking["phase_started_at"] == thinking["first_token_at"]
    assert thinking["thinking_ms"] == 0
    assert thinking["thinking_chars"] == len("hmm ")
    assert thinking["thinking_tail"] == "hmm "
    # #856: absent, never "", while the model is still only thinking.
    assert "text_tail" not in thinking
    assert thinking["tokens_received_estimate"] >= 1

    assert writing["phase"] == "writing"
    # #882: the phase changed, so `phase_started_at` moved to the text
    # delta's own arrival, and `thinking_ms` now holds the ended
    # thinking stretch -- at least the 1.1s `_sample` waited before
    # releasing it.
    assert writing["phase_started_at"] != thinking["phase_started_at"]
    assert writing["thinking_ms"] >= 1000
    assert writing["thinking_chars"] == len("hmm ")
    assert writing["thinking_tail"] == "hmm "
    # A non-empty suffix of the text sent so far, the acceptance
    # criterion's own wording -- here the whole thing, since it's well
    # under 400 chars.
    assert writing["text_tail"]
    assert "Paris".endswith(writing["text_tail"])
    assert writing["tokens_received_estimate"] > thinking["tokens_received_estimate"]


@pytest.mark.parametrize("engine", ["pi", "claude_code"])
@pytest.mark.parametrize("use_electricity", [False, True], ids=["python", "electricity"])
def test_cancel_mid_stream_leaves_no_process_and_no_partial_value(
    tmp_path: Path, engine: str, use_electricity: bool, electricity_binary: Path | None
) -> None:
    """A call cancelled mid-stream (issue #856's own acceptance
    criterion) leaves no process behind and no partial value: holds the
    staged fake after its first (thinking) delta, sends SIGINT, then
    checks the fake's own pid is gone, the node has no value, and
    neither `--out` nor the final `--live-state` carries a `live` key.
    """
    if use_electricity and electricity_binary is None:
        pytest.skip("cargo not available; electricity binary cannot be built")
    pid_file = tmp_path / "fake.pid"
    case_dir, go1, _go2 = _write_fixture(tmp_path, engine, pid_file=pid_file)
    home_dir = tmp_path / "home"
    home_dir.mkdir()
    live_state_path = tmp_path / "live-state.json"
    out_path = tmp_path / "out.json"
    binary = electricity_binary if use_electricity else None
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
        thinking = _poll_live(
            live_state_path, lambda live: live.get("phase") == "thinking"
        )
        assert thinking is not None, "never observed phase == thinking"
        deadline = time.monotonic() + _POLL_DEADLINE_SECONDS
        while not pid_file.exists() and time.monotonic() < deadline:
            time.sleep(_POLL_INTERVAL_SECONDS)
        assert pid_file.exists(), "fake never recorded its own pid"
        fake_pid = int(pid_file.read_text(encoding="utf-8").strip())

        proc.send_signal(signal.SIGINT)
        stdout, stderr = proc.communicate(timeout=harness.DEFAULT_TIMEOUT_SECONDS)
    finally:
        if proc.poll() is None:
            proc.kill()
            proc.wait(timeout=5)
    assert proc.returncode == 130, (proc.returncode, stdout, stderr)

    deadline = time.monotonic() + 30.0
    while time.monotonic() < deadline:
        try:
            os.kill(fake_pid, 0)
        except ProcessLookupError:
            break
        time.sleep(0.05)
    else:
        pytest.fail("the fake process is still alive after cancellation")

    assert out_path.exists(), "--out must still be written on an interrupted run"
    out_state = json.loads(out_path.read_text(encoding="utf-8"))
    ask = out_state["prime"]["ask"]
    assert ask.get("value") is None
    assert "live" not in ask.get("meta", {})

    live_final = json.loads(live_state_path.read_text(encoding="utf-8"))
    assert "live" not in live_final["prime"]["ask"]["meta"]
    # `go1`/`go2` were never released -- the fake never reached its own
    # final event, confirming the cancellation, not a race with a reply
    # that simply finished first, is what this test actually observed.
    assert not go1.exists()
