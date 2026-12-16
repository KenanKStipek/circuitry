"""``pi`` and ``claude_code`` stream their own CLI's event lines as they
arrive and report each text/thinking delta through
``GenerateOptions.on_progress`` (#856). The final result is still parsed
from the complete output either way; a call with ``stream: false`` (here,
simply no ``on_progress``) never reads the stream at all.
"""

from __future__ import annotations

from pathlib import Path

import pytest
from agent_cli_test_support import write_replay_cli, write_replay_stream

from circuitry.adapters._retry import AdapterCallError
from circuitry.adapters.base import GenerateOptions, GenerateProgress
from circuitry.adapters.claude_code import ClaudeCodeAdapter
from circuitry.adapters.pi import PiAdapter

PI_USAGE = {
    "input": 5,
    "output": 2,
    "cacheRead": 0,
    "cacheWrite": 0,
    "totalTokens": 7,
    "cost": {"total": 0.001},
}


def _pi_update(event: dict) -> dict:
    """One real ``pi --mode json`` ``message_update`` line (#856): its
    own ``assistantMessageEvent`` (pi's own ``AgentEvent``/
    ``AssistantMessageEvent`` union), never the Anthropic Messages API's
    own SSE delta shape.
    """
    return {"type": "message_update", "usage": PI_USAGE, "assistantMessageEvent": event}


def test_pi_reports_thinking_then_text_deltas(tmp_path: Path) -> None:
    fake = write_replay_cli(tmp_path, "fake-pi")
    stream = write_replay_stream(
        tmp_path / "pi-stream.jsonl",
        [
            {"type": "session", "id": "sess-1"},
            _pi_update({"type": "thinking_start", "contentIndex": 0}),
            _pi_update({"type": "thinking_delta", "contentIndex": 0, "delta": "hmm, "}),
            _pi_update({"type": "thinking_delta", "contentIndex": 0, "delta": "let's see"}),
            _pi_update(
                {"type": "thinking_end", "contentIndex": 0, "content": "hmm, let's see"}
            ),
            _pi_update({"type": "text_start", "contentIndex": 1}),
            _pi_update({"type": "text_delta", "contentIndex": 1, "delta": "Paris"}),
            _pi_update({"type": "text_end", "contentIndex": 1, "content": "Paris"}),
            # A tool call's own delta is never reply text.
            _pi_update({"type": "toolcall_delta", "id": "t1", "delta": '{"path"'}),
            _pi_update({"type": "done", "reason": "stop"}),
            {
                "type": "message_end",
                "message": {
                    "role": "assistant",
                    "content": [{"type": "text", "text": "Paris"}],
                    "stopReason": "stop",
                    "usage": PI_USAGE,
                },
            },
        ],
    )
    adapter = PiAdapter(binary=str(fake), env=(("FAKE_STREAM", str(stream)),))
    deltas: list[GenerateProgress] = []

    result = adapter.generate(
        model="m", prompt="Capital of France?", options=GenerateOptions(on_progress=deltas.append)
    )

    assert result.text == "Paris"
    assert [(d.kind, d.delta_text) for d in deltas] == [
        ("thinking", "hmm, "),
        ("thinking", "let's see"),
        ("text", "Paris"),
    ]  # the toolcall_delta/thinking_end/text_end/done lines gave no delta


CLAUDE_STREAM_EVENT_EXTRA_KEYS = {
    "parent_tool_use_id": None,
    "uuid": "11111111-1111-1111-1111-111111111111",
    "session_id": "sess-2",
}


def _claude_stream_event(delta: dict) -> dict:
    """One real ``claude --output-format stream-json
    --include-partial-messages`` line (#856): the raw Anthropic Messages
    API SSE event wrapped in ``{"type": "stream_event", "event": {...},
    "parent_tool_use_id": ..., "uuid": ..., "session_id": ...}``.
    """
    return {
        "type": "stream_event",
        "event": {"type": "content_block_delta", "delta": delta},
        **CLAUDE_STREAM_EVENT_EXTRA_KEYS,
    }


def test_claude_code_reports_thinking_then_text_deltas(tmp_path: Path) -> None:
    fake = write_replay_cli(tmp_path, "fake-claude")
    stream = write_replay_stream(
        tmp_path / "claude-stream.jsonl",
        [
            {"type": "system", "subtype": "init", "session_id": "sess-2", "model": "m"},
            _claude_stream_event({"type": "thinking_delta", "thinking": "hmm"}),
            # Never a reply delta.
            _claude_stream_event({"type": "signature_delta", "signature": "sig"}),
            _claude_stream_event({"type": "text_delta", "text": "Paris"}),
            # Never a reply delta either.
            _claude_stream_event({"type": "input_json_delta", "partial_json": "{"}),
            {
                "type": "result",
                "subtype": "success",
                "is_error": False,
                "result": "Paris",
                "session_id": "sess-2",
                "total_cost_usd": 0.001,
                "usage": {"input_tokens": 5, "output_tokens": 2},
            },
        ],
    )
    adapter = ClaudeCodeAdapter(binary=str(fake), env=(("FAKE_STREAM", str(stream)),))
    deltas: list[GenerateProgress] = []

    result = adapter.generate(
        model="m", prompt="Capital of France?", options=GenerateOptions(on_progress=deltas.append)
    )

    assert result.text == "Paris"
    assert [(d.kind, d.delta_text) for d in deltas] == [
        ("thinking", "hmm"),
        ("text", "Paris"),
    ]  # signature_delta/input_json_delta gave no delta


def test_pi_with_no_on_progress_never_reads_the_stream(tmp_path: Path) -> None:
    """``stream: false`` is realised as "no ``on_progress``" at the call
    site (``core.prompt``'s own ``_live_attempt``); either way, the
    adapter must not need to wire ``on_line`` to get the right answer,
    since pi's own argv never changes to signal it."""
    fake = write_replay_cli(tmp_path, "fake-pi")
    stream = write_replay_stream(
        tmp_path / "pi-stream.jsonl",
        [
            _pi_update({"type": "text_delta", "contentIndex": 0, "delta": "ignored"}),
            {
                "type": "message_end",
                "message": {
                    "role": "assistant",
                    "content": [{"type": "text", "text": "Paris"}],
                    "stopReason": "stop",
                },
            },
        ],
    )
    adapter = PiAdapter(binary=str(fake), streams=False, env=(("FAKE_STREAM", str(stream)),))

    result = adapter.generate(model="m", prompt="x", options=GenerateOptions())

    assert result.text == "Paris"


def test_claude_code_stream_false_keeps_the_single_object_output_format(tmp_path: Path) -> None:
    fake = write_replay_cli(tmp_path, "fake-claude")
    stream = write_replay_stream(
        tmp_path / "claude-stream.jsonl",
        [
            {
                "type": "result",
                "subtype": "success",
                "is_error": False,
                "result": "Paris",
                "session_id": "sess-3",
                "total_cost_usd": 0.001,
                "usage": {"input_tokens": 5, "output_tokens": 2},
            }
        ],
    )
    adapter = ClaudeCodeAdapter(binary=str(fake), streams=False, env=(("FAKE_STREAM", str(stream)),))
    deltas: list[GenerateProgress] = []

    result = adapter.generate(
        model="m", prompt="x", options=GenerateOptions(on_progress=deltas.append)
    )

    assert result.text == "Paris"
    assert deltas == []


def test_pi_stream_that_ends_without_message_end_fails_the_attempt(tmp_path: Path) -> None:
    fake = write_replay_cli(tmp_path, "fake-pi")
    stream = write_replay_stream(
        tmp_path / "pi-stream.jsonl",
        [
            {"type": "session", "id": "sess-1"},
            _pi_update({"type": "text_delta", "contentIndex": 0, "delta": "Pa"}),
        ],
    )
    adapter = PiAdapter(binary=str(fake), env=(("FAKE_STREAM", str(stream)),))

    with pytest.raises(AdapterCallError):
        adapter.generate(model="m", prompt="x", options=GenerateOptions(on_progress=lambda _p: None))


def test_claude_code_stream_that_ends_without_a_result_fails_the_attempt(tmp_path: Path) -> None:
    fake = write_replay_cli(tmp_path, "fake-claude")
    stream = write_replay_stream(
        tmp_path / "claude-stream.jsonl",
        [
            {"type": "system", "subtype": "init", "session_id": "sess-2", "model": "m"},
            {
                "type": "stream_event",
                "event": {
                    "type": "content_block_delta",
                    "delta": {"type": "text_delta", "text": "Pa"},
                },
            },
        ],
    )
    adapter = ClaudeCodeAdapter(binary=str(fake), env=(("FAKE_STREAM", str(stream)),))

    with pytest.raises(AdapterCallError):
        adapter.generate(model="m", prompt="x", options=GenerateOptions(on_progress=lambda _p: None))
