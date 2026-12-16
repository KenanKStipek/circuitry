"""A prompt effect's ``meta.live`` tails exist only while the attempt
runs (#856): a marker that appeared in a thinking delta's or a text
delta's ``thinking_tail``/``text_tail`` mid-stream -- and never in the
model's own final answer -- must never reach ``--out``, ``--events``,
``--live-state``, the run's own stdout/stderr, or any other file the
run writes (``--last`` bookkeeping included).

Both fakes here are replay scripts (``agent_cli_test_support``'s
``REPLAY_BODY``) streaming a scrubbed, synthetic event stream built in
this file. No test runs a real CLI or calls a real model.
"""

from __future__ import annotations

import json
from pathlib import Path
from typing import Any

import pytest
from agent_cli_test_support import REPLAY_BODY, write_fake_cli, write_replay_stream

pytest.importorskip("typer")
from typer.testing import CliRunner

from circuitry.cli.app import app

runner = CliRunner()

MARKER_THINKING = "PROMPT-LIVE-MARKER-THINKING-7f3a"
#: A text delta mid-stream -- the model's own final answer below is
#: deliberately a *different* string, so this marker's presence in any
#: artifact can only mean it leaked from `text_tail`, never that it was
#: simply part of the documented final value.
MARKER_TEXT_MIDSTREAM = "PROMPT-LIVE-MARKER-MIDSTREAM-TEXT-7f3a"
MARKER_REPLY = "PROMPT-LIVE-MARKER-REPLY-7f3a"

DOCUMENT = """\
effects:
  - type: prompt
    name: greeting
    template: say hello
"""


def _write(path: Path, content: str) -> Path:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(content, encoding="utf-8")
    return path


def _files_under(tmp_path: Path) -> set[Path]:
    return {path for path in tmp_path.rglob("*") if path.is_file()}


def _assert_marker_absent_everywhere(
    tmp_path: Path,
    files_before: set[Path],
    result_stdout: str,
    marker: str,
) -> None:
    """*marker* in none of stdout/stderr, nor any file the run itself
    wrote anywhere under *tmp_path* -- ``--out``/``--live-state``/
    ``--events`` by name, but also whatever else a run leaves behind
    (the isolated ``--last`` record `tests/conftest.py`'s own
    hermetic-global-config fixture redirects under this same
    `tmp_path`), so a future artifact this test doesn't yet know the
    name of is covered too. *files_before* -- this test's own fixture
    input (the synthetic event stream, the document, the config), which
    legitimately contains the marker -- is excluded: this checks only
    what the run itself created or changed.
    """
    assert marker not in result_stdout, f"{marker} leaked into stdout/stderr"
    for path in _files_under(tmp_path) - files_before:
        try:
            text = path.read_text(encoding="utf-8")
        except (UnicodeDecodeError, OSError):
            continue
        assert marker not in text, f"{marker} leaked into {path.relative_to(tmp_path)}"


def _invoke(tmp_path: Path, config: dict[str, Any], stream: Path) -> dict[str, Path]:
    orch = _write(tmp_path / "doc.yml", DOCUMENT)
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
        env={"FAKE_STREAM": str(stream)},
    )
    assert result.exit_code == 0, result.output
    _assert_marker_absent_everywhere(tmp_path, files_before, result.output, MARKER_THINKING)
    _assert_marker_absent_everywhere(
        tmp_path, files_before, result.output, MARKER_TEXT_MIDSTREAM
    )
    # A reader that reads nothing (a fake CLI that never streamed, a
    # broken `on_progress` wiring, ...) would trivially pass every
    # marker-absence check above -- this fails that case by requiring
    # the attempt to have actually published a `progress` line.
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


def test_pi_thinking_marker_never_reaches_out_events_live_state_or_stdout(
    tmp_path: Path,
) -> None:
    bin_dir = tmp_path / "bin"
    bin_dir.mkdir()
    fake = write_fake_cli(bin_dir, "pi", body=REPLAY_BODY)
    events: list[Any] = [
        {"type": "session", "id": "fx-prompt-pi"},
        # A real pi event: one `assistantMessageEvent` per `message_update`
        # line, never the Anthropic Messages API's own SSE delta shape.
        {
            "type": "message_update",
            "usage": {"input": 5, "output": 0, "totalTokens": 5, "cost": {"total": 0}},
            "assistantMessageEvent": {
                "type": "thinking_delta",
                "contentIndex": 0,
                "delta": MARKER_THINKING,
            },
        },
        {
            "type": "message_update",
            "usage": {"input": 5, "output": 0, "totalTokens": 5, "cost": {"total": 0}},
            "assistantMessageEvent": {
                "type": "text_delta",
                "contentIndex": 1,
                "delta": MARKER_TEXT_MIDSTREAM,
            },
        },
        {
            "type": "message_end",
            "message": {
                "role": "assistant",
                "usage": {"input": 5, "output": 2, "cost": {"total": 0.001}},
                # The final answer differs from the mid-stream text delta
                # above -- a real model can revise its own draft before
                # it ends the turn; the deltas are progress only (#674).
                "content": [{"type": "text", "text": MARKER_REPLY}],
                "stopReason": "stop",
            },
        },
    ]
    stream = write_replay_stream(tmp_path / "pi-marker-stream.jsonl", events)
    config = {"default_adapter": "pi", "runtime": {"adapters": {"pi": {"binary": str(fake)}}}}
    paths = _invoke(tmp_path, config, stream)

    out = json.loads(paths["out"].read_text(encoding="utf-8"))
    # The reply text itself is the documented final value -- present as
    # always; only the mid-stream-only markers are what this gate is about.
    assert out["prime"]["greeting"]["value"] == MARKER_REPLY
    assert "live" not in out["prime"]["greeting"]["meta"]


def test_claude_code_thinking_marker_never_reaches_out_events_live_state_or_stdout(
    tmp_path: Path,
) -> None:
    bin_dir = tmp_path / "bin"
    bin_dir.mkdir()
    fake = write_fake_cli(bin_dir, "claude", body=REPLAY_BODY)
    events: list[Any] = [
        {"type": "system", "subtype": "init", "session_id": "fx-prompt-claude", "model": "m"},
        {
            "type": "stream_event",
            "event": {
                "type": "content_block_delta",
                "delta": {"type": "thinking_delta", "thinking": MARKER_THINKING},
            },
            "parent_tool_use_id": None,
            "uuid": "11111111-1111-1111-1111-111111111111",
            "session_id": "fx-prompt-claude",
        },
        {
            "type": "stream_event",
            "event": {
                "type": "content_block_delta",
                "delta": {"type": "text_delta", "text": MARKER_TEXT_MIDSTREAM},
            },
            "parent_tool_use_id": None,
            "uuid": "11111111-1111-1111-1111-111111111111",
            "session_id": "fx-prompt-claude",
        },
        {
            "type": "result",
            "subtype": "success",
            "is_error": False,
            # Differs from the mid-stream text delta above, same reason
            # as the pi case.
            "result": MARKER_REPLY,
            "session_id": "fx-prompt-claude",
            "total_cost_usd": 0.001,
            "usage": {"input_tokens": 5, "output_tokens": 2},
        },
    ]
    stream = write_replay_stream(tmp_path / "claude-marker-stream.jsonl", events)
    config = {
        "default_adapter": "claude_code",
        "runtime": {"adapters": {"claude_code": {"binary": str(fake)}}},
    }
    paths = _invoke(tmp_path, config, stream)

    out = json.loads(paths["out"].read_text(encoding="utf-8"))
    assert out["prime"]["greeting"]["value"] == MARKER_REPLY
    assert "live" not in out["prime"]["greeting"]["meta"]
