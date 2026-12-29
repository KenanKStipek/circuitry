"""`meta.live`'s `phase`/`thinking_chars`/tails while a streamed `prompt`
effect through `ollama`, `anthropic` or an OpenAI-compatible adapter is
still running (#868, extending #856's own `pi`/`claude_code` coverage in
`test_prompt_live_state.py`): a mock HTTP server for each protocol sends a
thinking chunk, holds the response open on a semaphore file, then sends a
text chunk and holds again, the same two-stage hold `test_prompt_live_state
.py`'s subprocess fakes use. Not a `tests/conformance/cases/` case (those
only ever compare a run's *final* state).

`anthropic` needs a fake `ANTHROPIC_API_KEY`; `ollama` and the OpenAI-
compatible adapter under test (`lmstudio`, self-hosted, no key by default)
need none.
"""

from __future__ import annotations

import http.server
import json
import os
import signal
import subprocess
import sys
import threading
import time
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any

import pytest

from . import harness

_POLL_DEADLINE_SECONDS = 20.0
_POLL_INTERVAL_SECONDS = 0.1
#: How long the mock server's handler waits for a semaphore file before
#: giving up. Longer than every wait below: once it gives up, the connection
#: closes and a curl that nothing has killed ends by itself.
_HOLD_DEADLINE_SECONDS = 90.0


def _sse(obj: dict[str, Any]) -> bytes:
    return f"data: {json.dumps(obj)}\n\n".encode()


@dataclass(frozen=True)
class _Protocol:
    name: str
    #: `runtime.adapters.<key>` in `config.json`.
    adapter_key: str
    #: `None` when the adapter is the CLI's own default (`ollama`).
    adapter_line: str | None
    request_path: str
    content_type: str
    base_url_suffix: str
    chunk1: bytes
    chunk2: bytes
    chunk3: bytes
    fake_credentials: dict[str, str] = field(default_factory=dict)


_PROTOCOLS = [
    _Protocol(
        name="ollama",
        adapter_key="ollama",
        adapter_line=None,
        request_path="/api/generate",
        content_type="application/json",
        base_url_suffix="",
        chunk1=(json.dumps({"response": "", "thinking": "hmm ", "done": False}) + "\n").encode(),
        chunk2=(json.dumps({"response": "Paris", "done": False}) + "\n").encode(),
        chunk3=(
            json.dumps(
                {
                    "response": "",
                    "done": True,
                    "prompt_eval_count": 3,
                    "eval_count": 2,
                    "done_reason": "stop",
                }
            )
            + "\n"
        ).encode(),
    ),
    _Protocol(
        name="anthropic",
        adapter_key="anthropic",
        adapter_line="anthropic",
        request_path="/v1/messages",
        content_type="text/event-stream",
        base_url_suffix="",
        chunk1=_sse({"type": "message_start", "message": {"usage": {"input_tokens": 3}}})
        + _sse({"type": "content_block_delta", "delta": {"type": "thinking_delta", "thinking": "hmm "}}),
        chunk2=_sse({"type": "content_block_delta", "delta": {"type": "text_delta", "text": "Paris"}}),
        chunk3=_sse(
            {"type": "message_delta", "delta": {"stop_reason": "end_turn"}, "usage": {"output_tokens": 2}}
        )
        + _sse({"type": "message_stop"}),
        fake_credentials={"ANTHROPIC_API_KEY": "circuitry-test-fake-key"},
    ),
    _Protocol(
        name="lmstudio",
        adapter_key="lmstudio",
        adapter_line="lmstudio",
        request_path="/v1/chat/completions",
        content_type="text/event-stream",
        base_url_suffix="/v1",
        chunk1=_sse({"choices": [{"delta": {"reasoning_content": "hmm ", "content": None}}]}),
        chunk2=_sse({"choices": [{"delta": {"content": "Paris"}}]}),
        chunk3=_sse({"choices": [{"delta": {}}], "usage": {"prompt_tokens": 3, "completion_tokens": 2}})
        + b"data: [DONE]\n\n",
    ),
]

_PROTOCOL_IDS = [p.name for p in _PROTOCOLS]


def _wait_for(path: Path, deadline: float) -> None:
    while not path.exists():
        if time.monotonic() > deadline:
            raise TimeoutError(f"{path} never appeared")
        time.sleep(0.05)


def _make_handler(
    protocol: _Protocol, go1: Path, go2: Path
) -> type[http.server.BaseHTTPRequestHandler]:
    class Handler(http.server.BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.1"

        def do_POST(self) -> None:
            length = int(self.headers.get("Content-Length") or 0)
            if length:
                self.rfile.read(length)
            total = len(protocol.chunk1) + len(protocol.chunk2) + len(protocol.chunk3)
            self.send_response(200)
            self.send_header("Content-Type", protocol.content_type)
            self.send_header("Content-Length", str(total))
            self.end_headers()
            self.wfile.write(protocol.chunk1)
            self.wfile.flush()
            _wait_for(go1, time.monotonic() + _HOLD_DEADLINE_SECONDS)
            self.wfile.write(protocol.chunk2)
            self.wfile.flush()
            _wait_for(go2, time.monotonic() + _HOLD_DEADLINE_SECONDS)
            self.wfile.write(protocol.chunk3)
            self.wfile.flush()

        def log_message(self, *args: object) -> None:
            pass

    return Handler


def _start_server(protocol: _Protocol, go1: Path, go2: Path) -> tuple[http.server.ThreadingHTTPServer, threading.Thread]:
    handler_cls = _make_handler(protocol, go1, go2)
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), handler_cls)
    server.daemon_threads = True
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    return server, thread


def _stop_server(server: http.server.ThreadingHTTPServer, thread: threading.Thread) -> None:
    server.shutdown()
    server.server_close()
    thread.join(timeout=5)


def _write_fixture(case_dir: Path, protocol: _Protocol, port: int) -> None:
    case_dir.mkdir(parents=True, exist_ok=True)
    base_url = f"http://127.0.0.1:{port}{protocol.base_url_suffix}"
    config = {"runtime": {"adapters": {protocol.adapter_key: {"base_url": base_url}}}}
    (case_dir / "config.json").write_text(json.dumps(config), encoding="utf-8")
    adapter_field = f"adapter: {protocol.adapter_line}\n" if protocol.adapter_line else ""
    orchestration = (
        "name: prompt-live-state-sample\n"
        "model: test-model\n"
        f"{adapter_field}"
        "effects:\n"
        "  - type: prompt\n"
        "    name: ask\n"
        '    template: "Capital of France?"\n'
    )
    (case_dir / "orchestration.yml").write_text(orchestration, encoding="utf-8")


def _poll_live(live_state_path: Path, predicate: Any) -> dict[str, Any] | None:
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


def _run_cmd(case_dir: Path, out_path: Path, live_state_path: Path) -> list[str]:
    return [
        sys.executable, "-m", "circuitry.cli.app", "run", "orchestration.yml",
        "--out", str(out_path), "--quiet", "--config", "config.json",
        "--live-state", str(live_state_path),
    ]  # fmt: skip


def _pid_alive(pid: int) -> bool:
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return False
    except PermissionError:
        return False
    return True


def _find_curl_child_pid(parent_pid: int, *, timeout: float = 30.0) -> int:
    """Poll `ps` for a direct child of *parent_pid* named `curl` -- curl's
    own argv never carries the URL at all (`curl_support.py`'s whole
    point), so parentage is the only way to find it."""
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        out = subprocess.run(
            ["ps", "-eo", "pid,ppid,comm"], capture_output=True, text=True, check=True
        ).stdout
        for line in out.splitlines()[1:]:
            parts = line.split(None, 2)
            if len(parts) != 3:
                continue
            pid_s, ppid_s, comm = parts
            if ppid_s == str(parent_pid) and "curl" in comm:
                return int(pid_s)
        time.sleep(0.05)
    raise TimeoutError(f"no curl child of pid {parent_pid} appeared within {timeout}s")


@pytest.mark.parametrize("protocol", _PROTOCOLS, ids=_PROTOCOL_IDS)
def test_phase_and_tails_sampled_mid_stream(protocol: _Protocol, tmp_path: Path) -> None:
    case_dir = tmp_path / "doc"
    go1 = tmp_path / "go1"
    go2 = tmp_path / "go2"
    server, thread = _start_server(protocol, go1, go2)
    try:
        port = server.server_address[1]
        _write_fixture(case_dir, protocol, port)
        home_dir = tmp_path / "home"
        home_dir.mkdir()
        live_state_path = tmp_path / "live-state.json"
        out_path = tmp_path / "out.json"
        env = harness._sandboxed_env(
            case_dir, home_dir, fake_credentials=protocol.fake_credentials or None
        )
        proc = subprocess.Popen(
            _run_cmd(case_dir, out_path, live_state_path),
            cwd=case_dir,
            env=env,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )
        try:
            thinking = _poll_live(
                live_state_path, lambda live: live.get("phase") == "thinking"
            )
            assert thinking is not None, "never observed phase == thinking"
            # Both engines publish a delta immediately only once the 1 s
            # throttle window since the last publish has passed -- clearing
            # it here means the text delta below lands outside it too.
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

        final_state = json.loads(live_state_path.read_text(encoding="utf-8"))
        assert "live" not in final_state["prime"]["ask"]["meta"]
        assert live_state_path.read_bytes() == out_path.read_bytes()
    finally:
        _stop_server(server, thread)

    assert thinking["v"] == 1
    assert thinking["streaming"] is True
    assert thinking["first_token_at"] is not None
    assert thinking["phase"] == "thinking"
    assert thinking["thinking_chars"] == len("hmm ")
    assert thinking["thinking_tail"] == "hmm "
    # #856: absent, never "", while the model is still only thinking.
    assert "text_tail" not in thinking
    assert thinking["tokens_received_estimate"] >= 1

    assert writing["phase"] == "writing"
    assert writing["thinking_chars"] == len("hmm ")
    assert writing["thinking_tail"] == "hmm "
    assert writing["text_tail"]
    assert "Paris".endswith(writing["text_tail"])
    assert writing["tokens_received_estimate"] > thinking["tokens_received_estimate"]


@pytest.mark.parametrize("protocol", _PROTOCOLS, ids=_PROTOCOL_IDS)
def test_cancel_mid_stream_leaves_no_process_and_no_partial_value(
    protocol: _Protocol, tmp_path: Path
) -> None:
    """A SIGINT while the model is still only thinking leaves no curl
    process behind, no partial value, and no `live` key in the final
    state -- #856's own acceptance criterion, extended here to the
    protocols whose stream is a real curl call rather than a subprocess
    CLI (`test_prompt_live_state.py`'s own version of this test)."""
    case_dir = tmp_path / "doc"
    go1 = tmp_path / "go1"
    go2 = tmp_path / "go2"
    server, thread = _start_server(protocol, go1, go2)
    try:
        port = server.server_address[1]
        _write_fixture(case_dir, protocol, port)
        home_dir = tmp_path / "home"
        home_dir.mkdir()
        live_state_path = tmp_path / "live-state.json"
        out_path = tmp_path / "out.json"
        env = harness._sandboxed_env(
            case_dir, home_dir, fake_credentials=protocol.fake_credentials or None
        )
        proc = subprocess.Popen(
            _run_cmd(case_dir, out_path, live_state_path),
            cwd=case_dir,
            env=env,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )
        try:
            thinking = _poll_live(
                live_state_path, lambda live: live.get("phase") == "thinking"
            )
            assert thinking is not None, "never observed phase == thinking"
            curl_pid = _find_curl_child_pid(proc.pid)

            proc.send_signal(signal.SIGINT)
            stdout, stderr = proc.communicate(timeout=harness.DEFAULT_TIMEOUT_SECONDS)
        finally:
            if proc.poll() is None:
                proc.kill()
                proc.wait(timeout=5)
        assert proc.returncode == 130, (proc.returncode, stdout, stderr)

        deadline = time.monotonic() + 30.0
        while time.monotonic() < deadline and _pid_alive(curl_pid):
            time.sleep(0.05)
        assert not _pid_alive(curl_pid), f"curl pid {curl_pid} survived the SIGINT"

        assert out_path.exists(), "--out must still be written on an interrupted run"
        out_state = json.loads(out_path.read_text(encoding="utf-8"))
        ask = out_state["prime"]["ask"]
        assert ask.get("value") is None
        assert "live" not in ask.get("meta", {})

        live_final = json.loads(live_state_path.read_text(encoding="utf-8"))
        assert "live" not in live_final["prime"]["ask"]["meta"]
        # `go1`/`go2` were never released -- the mock server never reached
        # its own final chunk, confirming the cancellation, not a race with
        # a reply that simply finished first, is what this test observed.
        assert not go1.exists()
    finally:
        _stop_server(server, thread)
