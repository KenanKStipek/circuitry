"""A prompt effect's `meta.live` tails exist only while the attempt runs
(#856, extended to `ollama`, `anthropic` and an OpenAI-compatible adapter
by #868): a marker that appeared only in a thinking delta must never reach
`--out`, `--events`, `--live-state`, or the run's own stdout/stderr --
`test_prompt_live_tail_privacy.py`'s own check, for `pi` and `claude_code`.

Each protocol here replies from a local mock HTTP server, not a real
model: no test runs a real call.
"""

from __future__ import annotations

import http.server
import json
import threading
from pathlib import Path
from typing import Any

import pytest

pytest.importorskip("typer")
from typer.testing import CliRunner

from circuitry.cli.app import app

runner = CliRunner()

MARKER_THINKING = "PROMPT-LIVE-MARKER-THINKING-PROTOCOL-9c1e"
#: The documented final answer differs from the mid-stream thinking
#: marker above -- its presence in any artifact can only mean it leaked
#: from `thinking_tail`, never that it is simply the final value.
MARKER_REPLY = "PROMPT-LIVE-MARKER-REPLY-PROTOCOL-9c1e"


def _write(path: Path, content: str) -> Path:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(content, encoding="utf-8")
    return path


def _files_under(tmp_path: Path) -> set[Path]:
    return {path for path in tmp_path.rglob("*") if path.is_file()}


def _assert_marker_absent_everywhere(
    tmp_path: Path, files_before: set[Path], result_stdout: str, marker: str
) -> None:
    assert marker not in result_stdout, f"{marker} leaked into stdout/stderr"
    for path in _files_under(tmp_path) - files_before:
        try:
            text = path.read_text(encoding="utf-8")
        except (UnicodeDecodeError, OSError):
            continue
        assert marker not in text, f"{marker} leaked into {path.relative_to(tmp_path)}"


def _sse(obj: dict[str, Any]) -> bytes:
    return f"data: {json.dumps(obj)}\n\n".encode()


class _StaticBodyHandler(http.server.BaseHTTPRequestHandler):
    body: bytes = b""
    content_type: str = "application/json"

    def do_POST(self) -> None:
        length = int(self.headers.get("Content-Length") or 0)
        self.rfile.read(length)
        self.send_response(200)
        self.send_header("Content-Type", self.content_type)
        self.send_header("Content-Length", str(len(self.body)))
        self.end_headers()
        self.wfile.write(self.body)

    def log_message(self, *args: object) -> None:
        pass


def _local_server(
    handler_cls: type[http.server.BaseHTTPRequestHandler],
) -> tuple[http.server.ThreadingHTTPServer, threading.Thread]:
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), handler_cls)
    server.daemon_threads = True
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    return server, thread


def _stop_server(server: http.server.ThreadingHTTPServer, thread: threading.Thread) -> None:
    server.shutdown()
    server.server_close()
    thread.join(timeout=5)


def _invoke(tmp_path: Path, config: dict[str, Any], adapter: str) -> dict[str, Path]:
    document = f"adapter: {adapter}\neffects:\n  - type: prompt\n    name: greeting\n    template: say hello\n"
    orch = _write(tmp_path / "doc.yml", document)
    config_path = _write(tmp_path / "config.json", json.dumps(config))
    paths = {
        "out": tmp_path / "out.json",
        "live": tmp_path / "live.json",
        "events": tmp_path / "events.jsonl",
    }
    files_before = _files_under(tmp_path)
    result = runner.invoke(
        app,
        [
            "run",
            str(orch),
            "--config",
            str(config_path),
            "--out",
            str(paths["out"]),
            "--live-state",
            str(paths["live"]),
            "--events",
            str(paths["events"]),
        ],
    )
    assert result.exit_code == 0, result.output
    _assert_marker_absent_everywhere(tmp_path, files_before, result.output, MARKER_THINKING)
    events_lines = [
        json.loads(line)
        for line in paths["events"].read_text(encoding="utf-8").splitlines()
        if line.strip()
    ]
    assert any(
        line.get("ev") == "progress" and line.get("path") == "prime.greeting"
        for line in events_lines
    ), events_lines
    return paths


def test_ollama_thinking_marker_never_reaches_out_events_live_state_or_stdout(
    tmp_path: Path,
) -> None:
    body = (
        json.dumps({"response": "", "thinking": MARKER_THINKING, "done": False}).encode() + b"\n"
        + json.dumps({"response": MARKER_REPLY, "done": False}).encode() + b"\n"
        + json.dumps(
            {
                "response": "",
                "done": True,
                "prompt_eval_count": 3,
                "eval_count": 2,
                "done_reason": "stop",
            }
        ).encode()
        + b"\n"
    )
    handler_cls = type("Handler", (_StaticBodyHandler,), {"body": body})
    server, thread = _local_server(handler_cls)
    try:
        port = server.server_address[1]
        config = {"runtime": {"adapters": {"ollama": {"base_url": f"http://127.0.0.1:{port}"}}}}
        paths = _invoke(tmp_path, config, adapter="ollama")
    finally:
        _stop_server(server, thread)

    out = json.loads(paths["out"].read_text(encoding="utf-8"))
    assert out["prime"]["greeting"]["value"] == MARKER_REPLY
    assert "live" not in out["prime"]["greeting"]["meta"]


def test_anthropic_thinking_marker_never_reaches_out_events_live_state_or_stdout(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setenv("ANTHROPIC_API_KEY", "circuitry-test-fake-key")
    body = (
        _sse({"type": "message_start", "message": {"usage": {"input_tokens": 3}}})
        + _sse(
            {
                "type": "content_block_delta",
                "delta": {"type": "thinking_delta", "thinking": MARKER_THINKING},
            }
        )
        + _sse({"type": "content_block_delta", "delta": {"type": "text_delta", "text": MARKER_REPLY}})
        + _sse(
            {"type": "message_delta", "delta": {"stop_reason": "end_turn"}, "usage": {"output_tokens": 2}}
        )
        + _sse({"type": "message_stop"})
    )
    handler_cls = type(
        "Handler", (_StaticBodyHandler,), {"body": body, "content_type": "text/event-stream"}
    )
    server, thread = _local_server(handler_cls)
    try:
        port = server.server_address[1]
        config = {"runtime": {"adapters": {"anthropic": {"base_url": f"http://127.0.0.1:{port}"}}}}
        paths = _invoke(tmp_path, config, adapter="anthropic")
    finally:
        _stop_server(server, thread)

    out = json.loads(paths["out"].read_text(encoding="utf-8"))
    assert out["prime"]["greeting"]["value"] == MARKER_REPLY
    assert "live" not in out["prime"]["greeting"]["meta"]


def test_lmstudio_thinking_marker_never_reaches_out_events_live_state_or_stdout(
    tmp_path: Path,
) -> None:
    body = (
        _sse({"choices": [{"delta": {"reasoning_content": MARKER_THINKING, "content": None}}]})
        + _sse({"choices": [{"delta": {"content": MARKER_REPLY}, "finish_reason": "stop"}]})
        + _sse({"choices": [{"delta": {}}], "usage": {"prompt_tokens": 3, "completion_tokens": 2}})
        + b"data: [DONE]\n\n"
    )
    handler_cls = type(
        "Handler", (_StaticBodyHandler,), {"body": body, "content_type": "text/event-stream"}
    )
    server, thread = _local_server(handler_cls)
    try:
        port = server.server_address[1]
        config = {
            "runtime": {"adapters": {"lmstudio": {"base_url": f"http://127.0.0.1:{port}/v1"}}}
        }
        paths = _invoke(tmp_path, config, adapter="lmstudio")
    finally:
        _stop_server(server, thread)

    out = json.loads(paths["out"].read_text(encoding="utf-8"))
    assert out["prime"]["greeting"]["value"] == MARKER_REPLY
    assert "live" not in out["prime"]["greeting"]["meta"]
