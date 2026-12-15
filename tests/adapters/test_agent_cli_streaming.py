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


def test_pi_reports_thinking_then_text_deltas(tmp_path: Path) -> None:
    fake = write_replay_cli(tmp_path, "fake-pi")
    stream = write_replay_stream(
        tmp_path / "pi-stream.jsonl",
        [
            {"type": "session", "id": "sess-1"},
            {"type": "message_update", "delta": {"type": "thinking_delta", "thinking": "hmm, "}},
            {"type": "message_update", "delta": {"type": "thinking_delta", "thinking": "let's see"}},
            {"type": "message_update", "delta": {"type": "text_delta", "text": "Paris"}},
            {
                "type": "message_end",
                "message": {
                    "role": "assistant",
                    "content": [{"type": "text", "text": "Paris"}],
                    "stopReason": "stop",
                    "usage": {"input": 5, "output": 2, "cost": {"total": 0.001}},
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
    ]


def test_claude_code_reports_thinking_then_text_deltas(tmp_path: Path) -> None:
    fake = write_replay_cli(tmp_path, "fake-claude")
    stream = write_replay_stream(
        tmp_path / "claude-stream.jsonl",
        [
            {"type": "system", "subtype": "init", "session_id": "sess-2", "model": "m"},
            {
                "type": "stream_event",
                "event": {
                    "type": "content_block_delta",
                    "delta": {"type": "thinking_delta", "thinking": "hmm"},
                },
            },
            {
                "type": "stream_event",
                "event": {
                    "type": "content_block_delta",
                    "delta": {"type": "text_delta", "text": "Paris"},
                },
            },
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
    ]


def test_pi_with_no_on_progress_never_reads_the_stream(tmp_path: Path) -> None:
    """``stream: false`` is realised as "no ``on_progress``" at the call
    site (``core.prompt``'s own ``_live_attempt``); either way, the
    adapter must not need to wire ``on_line`` to get the right answer,
    since pi's own argv never changes to signal it."""
    fake = write_replay_cli(tmp_path, "fake-pi")
    stream = write_replay_stream(
        tmp_path / "pi-stream.jsonl",
        [
            {"type": "message_update", "delta": {"type": "text_delta", "text": "ignored"}},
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
            {"type": "message_update", "delta": {"type": "text_delta", "text": "Pa"}},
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
