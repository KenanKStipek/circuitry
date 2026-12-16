"""`circuitry.agent_cli` (#366): the child environment, both engines'
commands, the process-group run with its timeout and cancellation, and
both output formats. Every CLI here is a fake script."""

from __future__ import annotations

import json
import os
import subprocess
import threading
import time
from pathlib import Path

import pytest
from agent_cli_test_support import (
    SPAWN_CHILD_AND_HANG,
    claude_result,
    pi_events,
    pid_alive,
    read_record,
    wait_until_dead,
    write_fake_cli,
)

from circuitry import agent_cli
from circuitry.agent_cli import (
    DEFAULT_UNSET_ENV,
    PARENT_SESSION_ENV,
    AgentCliDelta,
    AgentCliError,
    AgentCliTimeout,
    child_env,
    claude_command,
    claude_json_schema,
    claude_stream_delta,
    parse_claude_output,
    parse_pi_output,
    pi_command,
    pi_stream_delta,
    run_agent_cli,
    split_json_lines,
)
from circuitry.core import cancellation
from circuitry.core.cancellation import CancellationToken, RunCancelledBySignal


def _completed(stdout: str, *, returncode: int = 0, stderr: str = "") -> subprocess.CompletedProcess[str]:
    return subprocess.CompletedProcess(["cli"], returncode, stdout, stderr)


# ---------- split_json_lines ----------


def test_split_json_lines_splits_at_newline_only() -> None:
    # issue #871: U+2028, U+2029 and U+0085 -- all three `str.splitlines()`
    # also treats as line boundaries, and all three a Node CLI's own
    # `JSON.stringify` leaves raw inside a string value -- must never
    # split a line; only `\n` does.
    text = "a\u2028b\u2029c\x85d\ne"
    assert split_json_lines(text) == ["a\u2028b\u2029c\x85d", "e"]


def test_split_json_lines_drops_a_trailing_carriage_return() -> None:
    assert split_json_lines("a\r\nb\r\n") == ["a", "b", ""]


def test_split_json_lines_keeps_a_lone_carriage_return_in_place() -> None:
    # A bare `\r` with no following `\n` is not a line boundary either --
    # only a `\r` immediately before a `\n` is dropped.
    assert split_json_lines("a\rb\n") == ["a\rb", ""]


# ---------- child_env ----------


def test_child_env_drops_parent_session_and_unset_env_and_keeps_the_rest() -> None:
    base = dict.fromkeys(PARENT_SESSION_ENV, "x")
    base.update({"ANTHROPIC_API_KEY": "k", "ANTHROPIC_AUTH_TOKEN": "t", "PATH": "/bin", "HOME": "/h"})
    assert child_env(base=base) == {"PATH": "/bin", "HOME": "/h"}


def test_child_env_unset_env_replaces_the_default_list() -> None:
    base = {"ANTHROPIC_API_KEY": "k", "OTHER_KEY": "o", "CLAUDECODE": "1"}
    assert child_env(["OTHER_KEY"], base=base) == {"ANTHROPIC_API_KEY": "k"}
    assert child_env([], base=base) == {"ANTHROPIC_API_KEY": "k", "OTHER_KEY": "o"}


def test_child_env_defaults_to_os_environ(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setenv("PI_SESSION_ID", "parent")
    monkeypatch.setenv("ANTHROPIC_API_KEY", "key")
    monkeypatch.setenv("CIRCUITRY_AGENT_CLI_KEEP", "kept")
    env = child_env()
    assert "PI_SESSION_ID" not in env
    assert "ANTHROPIC_API_KEY" not in env
    assert env["CIRCUITRY_AGENT_CLI_KEEP"] == "kept"
    assert DEFAULT_UNSET_ENV == ("ANTHROPIC_API_KEY", "ANTHROPIC_AUTH_TOKEN")


# ---------- commands ----------


def test_pi_command_defaults_to_one_toolless_unsaved_call() -> None:
    assert pi_command(binary="pi", prompt_file="/w/prompt.md") == [
        "pi", "-p", "--mode", "json", "--no-approve", "--no-tools", "--no-session",
        "@/w/prompt.md", agent_cli.PI_ATTACHED_PROMPT_INSTRUCTION,
    ]  # fmt: skip


def test_pi_command_with_model_thinking_session_tools_and_extra_args() -> None:
    cmd = pi_command(
        binary="/opt/pi",
        prompt_file="/w/p.md",
        model="claude-bridge/claude-sonnet-4-5",
        thinking="high",
        tools=True,
        session_id="abc",
        extra_args=["--verbose"],
        instruction="go",
    )
    assert cmd == [
        "/opt/pi", "-p", "--mode", "json", "--no-approve", "--session", "abc",
        "--model", "claude-bridge/claude-sonnet-4-5", "--thinking", "high", "--verbose",
        "@/w/p.md", "go",
    ]  # fmt: skip


def test_pi_command_persist_session_drops_no_session() -> None:
    assert "--no-session" not in pi_command(binary="pi", prompt_file="p", persist_session=True)


def test_claude_command_defaults_to_one_toolless_unsaved_call() -> None:
    assert claude_command(binary="claude") == [
        "claude", "-p", "--output-format", "stream-json", "--verbose",
        "--include-partial-messages", "--tools", "", "--strict-mcp-config",
        "--no-session-persistence",
    ]  # fmt: skip


def test_claude_command_stream_false_keeps_the_single_object_output_format() -> None:
    assert claude_command(binary="claude", stream=False) == [
        "claude", "-p", "--output-format", "json", "--tools", "", "--strict-mcp-config",
        "--no-session-persistence",
    ]  # fmt: skip


def test_claude_command_strict_mcp_is_independent_of_tools() -> None:
    assert "--strict-mcp-config" in claude_command(binary="claude", tools=True)
    assert "--strict-mcp-config" not in claude_command(binary="claude", strict_mcp=False)
    assert "--tools" in claude_command(binary="claude", strict_mcp=False)


def test_claude_command_with_model_schema_session_tools_and_extra_args() -> None:
    schema = {"type": "object", "properties": {"a": {"type": "integer"}}}
    cmd = claude_command(
        binary="claude",
        model="claude-sonnet-4-5",
        json_schema=schema,
        tools=True,
        session_id="s1",
        extra_args=["--max-turns", "3"],
    )
    assert cmd == [
        "claude", "-p", "--output-format", "stream-json", "--verbose",
        "--include-partial-messages", "--strict-mcp-config", "--resume", "s1",
        "--model", "claude-sonnet-4-5", "--json-schema", json.dumps(schema),
        "--max-turns", "3",
    ]  # fmt: skip


def test_claude_command_sends_a_non_object_schema_wrapped() -> None:
    schema = {"type": "array", "items": {"type": "integer"}}
    cmd = claude_command(binary="claude", json_schema=schema)
    assert json.loads(cmd[cmd.index("--json-schema") + 1]) == claude_json_schema(schema)


def test_claude_json_schema_sends_an_object_schema_unchanged() -> None:
    schema = {"type": "object", "properties": {"a": {"type": "integer"}}}
    assert claude_json_schema(schema) == schema


@pytest.mark.parametrize(
    "schema",
    [
        {"type": "array", "items": {"type": "string"}},
        {"type": "string"},
        {"type": ["object", "null"]},
        {"anyOf": [{"type": "object"}, {"type": "string"}]},
    ],
)
def test_claude_json_schema_wraps_any_other_schema_in_an_object(schema: dict) -> None:
    assert claude_json_schema(schema) == {
        "type": "object",
        "properties": {"value": schema},
        "required": ["value"],
        "additionalProperties": False,
    }


def test_claude_json_schema_keeps_definitions_at_the_root() -> None:
    defs = {"item": {"type": "string"}}
    schema = {"type": "array", "items": {"$ref": "#/$defs/item"}, "$defs": defs}
    wrapped = claude_json_schema(schema)
    assert wrapped["$defs"] == defs
    assert wrapped["properties"]["value"] == {"type": "array", "items": {"$ref": "#/$defs/item"}}


# ---------- run_agent_cli ----------


def test_run_agent_cli_passes_stdin_env_and_cwd(tmp_path: Path) -> None:
    record = tmp_path / "record.json"
    fake = write_fake_cli(tmp_path, "fake", stdout="out", stderr="err", exit_code=3)
    workdir = tmp_path / "work"
    workdir.mkdir()
    proc = run_agent_cli(
        [str(fake), "a"],
        env={"FAKE_CLI_RECORD": str(record), "ONLY": "this"},
        timeout_seconds=30,
        input="the prompt",
        cwd=str(workdir),
    )
    assert (proc.returncode, proc.stdout, proc.stderr) == (3, "out", "err")
    seen = read_record(record)
    assert seen["argv"] == ["a"]
    assert seen["stdin"] == "the prompt"
    assert Path(seen["cwd"]).resolve() == workdir.resolve()
    assert seen["env"]["ONLY"] == "this"
    assert "PATH" not in seen["env"]


def test_run_agent_cli_missing_binary_is_an_agent_cli_error(tmp_path: Path) -> None:
    with pytest.raises(AgentCliError, match="could not be started"):
        run_agent_cli([str(tmp_path / "nope")], env={}, timeout_seconds=5)


def test_run_agent_cli_says_so_when_only_the_output_was_late(tmp_path: Path) -> None:
    """The binary exits at once, but ``on_line`` is still busy with its
    output when the timeout runs out: the message says what happened, and
    doesn't claim anything was stopped.
    """
    fake = write_fake_cli(tmp_path, "fake", stdout="one\ntwo\n")
    release = threading.Event()

    def _on_line(line: str) -> None:
        if line == "one":
            release.wait(40.0)

    started = time.monotonic()
    try:
        with pytest.raises(AgentCliTimeout, match="exited, but its output was still being read after 6s"):
            run_agent_cli([str(fake)], env=dict(os.environ), timeout_seconds=6, on_line=_on_line)
    finally:
        release.set()
    assert time.monotonic() - started < 25


@pytest.mark.skipif(os.name != "posix", reason="process groups are POSIX-only")
def test_run_agent_cli_timeout_kills_the_whole_process_group(tmp_path: Path) -> None:
    pid_file = tmp_path / "child.pid"
    fake = write_fake_cli(tmp_path, "fake", body=SPAWN_CHILD_AND_HANG)
    env = {**os.environ, "FAKE_CLI_CHILD_PID": str(pid_file)}
    started = time.monotonic()
    # Long enough for the fake's Python to start and write the pid file under load.
    with pytest.raises(AgentCliTimeout, match="did not finish within 3s"):
        run_agent_cli([str(fake)], env=env, timeout_seconds=3)
    assert time.monotonic() - started < 20
    child_pid = int(pid_file.read_text())
    assert wait_until_dead(child_pid), "the CLI's own child survived the timeout"


@pytest.mark.skipif(os.name != "posix", reason="process groups are POSIX-only")
def test_run_agent_cli_cancellation_kills_the_group_and_raises(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    token = CancellationToken()
    monkeypatch.setattr(cancellation, "_token", token)
    pid_file = tmp_path / "child.pid"
    fake = write_fake_cli(tmp_path, "fake", body=SPAWN_CHILD_AND_HANG)
    env = {**os.environ, "FAKE_CLI_CHILD_PID": str(pid_file)}
    outcome: list[BaseException] = []

    def _call() -> None:
        try:
            run_agent_cli([str(fake)], env=env, timeout_seconds=60)
        except BaseException as exc:
            outcome.append(exc)

    thread = threading.Thread(target=_call)
    thread.start()
    deadline = time.monotonic() + 20
    while not (pid_file.exists() and pid_file.read_text()) and time.monotonic() < deadline:
        time.sleep(0.05)
    child_pid = int(pid_file.read_text())
    assert pid_alive(child_pid)
    token.request()
    thread.join(timeout=20)
    assert not thread.is_alive()
    assert len(outcome) == 1 and isinstance(outcome[0], RunCancelledBySignal)
    assert wait_until_dead(child_pid), "the CLI's own child survived the cancellation"


# ---------- parse_pi_output ----------


def test_parse_pi_output_reads_the_last_assistant_text_usage_and_cost() -> None:
    usage = {"input": 10, "output": 5, "cacheRead": 1000, "cacheWrite": 100, "totalTokens": 1115,
             "cost": {"input": 0.01, "output": 0.02, "total": 0.03}}  # fmt: skip
    result = parse_pi_output(_completed(pi_events("  the answer \n", usage=usage)))
    assert result.text == "the answer"
    assert result.session_id == "sess-1"
    assert (result.tokens_sent, result.tokens_received) == (1110, 5)
    assert (result.tokens_cached_in, result.tokens_cache_write) == (1000, 100)
    assert result.cost_usd == pytest.approx(0.03)
    assert result.finish_reason == "stop"
    assert result.raw["events"][0]["type"] == "session"


def test_parse_pi_output_takes_a_plain_number_cost_and_sums_turns() -> None:
    turn = {"role": "assistant", "content": [{"type": "toolCall", "name": "x"}],
            "stopReason": "toolUse", "usage": {"input": 1, "output": 2, "cost": 0.5}}  # fmt: skip
    stream = json.dumps({"type": "message_end", "message": turn}) + "\n"
    stream += pi_events("done", usage={"input": 3, "output": 4, "cost": 0.25})
    result = parse_pi_output(_completed(stream))
    assert result.text == "done"
    assert (result.tokens_sent, result.tokens_received) == (4, 6)
    assert result.cost_usd == pytest.approx(0.75)


def test_parse_pi_output_without_usage_reports_none() -> None:
    result = parse_pi_output(_completed(pi_events("x")))
    assert (result.tokens_sent, result.tokens_received, result.cost_usd) == (None, None, None)
    assert (result.tokens_cached_in, result.tokens_cache_write) == (None, None)


def test_parse_pi_output_auth_failure_carries_the_cli_text() -> None:
    text = "Failed to authenticate. API Error: 401 invalid credentials"
    with pytest.raises(AgentCliError, match=r"pi failed \(error\): Failed to authenticate\. API Error: 401"):
        parse_pi_output(_completed(pi_events(text, stop_reason="error"), returncode=1))


def test_parse_pi_output_prefers_error_message() -> None:
    stream = pi_events("", stop_reason="error", error_message="model not found")
    with pytest.raises(AgentCliError, match="model not found"):
        parse_pi_output(_completed(stream))


def test_parse_pi_output_without_an_answer_reports_exit_code_and_stderr() -> None:
    with pytest.raises(AgentCliError, match="pi exited with code 2 without an answer: bad flag"):
        parse_pi_output(_completed("not json\n", returncode=2, stderr="bad flag\n"))


# ---------- parse_claude_output ----------


def test_parse_claude_output_reads_text_usage_cost_and_session() -> None:
    result = parse_claude_output(_completed(claude_result(result=" hi \n")))
    assert result.text == "hi"
    assert result.session_id == "sess-2"
    assert (result.tokens_sent, result.tokens_received) == (1110, 5)
    assert (result.tokens_cached_in, result.tokens_cache_write) == (1000, 100)
    assert result.cost_usd == pytest.approx(0.0123)
    assert result.structured_output is None


def test_parse_claude_output_uses_structured_output() -> None:
    result = parse_claude_output(_completed(claude_result(result="", structured_output={"a": 1})))
    assert result.structured_output == {"a": 1}
    assert json.loads(result.text) == {"a": 1}


def test_parse_claude_output_unwraps_the_answer_to_a_wrapped_schema() -> None:
    stdout = claude_result(result="", structured_output={"value": [" x ", 2]})
    result = parse_claude_output(_completed(stdout), json_schema={"type": "array"})
    assert result.structured_output == [" x ", 2]
    assert json.loads(result.text) == [" x ", 2]


def test_parse_claude_output_keeps_an_object_schema_answer_with_a_value_key() -> None:
    stdout = claude_result(result="", structured_output={"value": 1})
    result = parse_claude_output(_completed(stdout), json_schema={"type": "object"})
    assert result.structured_output == {"value": 1}


def test_parse_claude_output_error_hides_a_success_subtype_and_shows_others() -> None:
    stdout = claude_result(is_error=True, subtype="success", result="API Error: 400 bad")
    with pytest.raises(AgentCliError, match=r"^claude failed: API Error: 400 bad$"):
        parse_claude_output(_completed(stdout, returncode=1))
    stdout = claude_result(is_error=True, subtype="error_max_turns", result="stopped")
    with pytest.raises(AgentCliError, match=r"^claude failed \(error_max_turns\): stopped$"):
        parse_claude_output(_completed(stdout, returncode=1))


def test_parse_claude_output_is_error_passes_the_cli_message_through() -> None:
    message = (
        "Claude Code 2.1.12 does not support this model; version 2.1.280 or newer is required"
    )
    stdout = claude_result(is_error=True, subtype="success", result=message)
    with pytest.raises(AgentCliError, match=r"version 2\.1\.280 or newer is required"):
        parse_claude_output(_completed(stdout, returncode=1))


def test_parse_claude_output_nonzero_exit_without_json() -> None:
    with pytest.raises(AgentCliError, match="claude exited with code 1 without an answer: boom"):
        parse_claude_output(_completed("", returncode=1, stderr="boom"))


def test_parse_claude_output_stream_json_reads_the_terminal_result_line() -> None:
    stdout = "\n".join(
        [
            json.dumps({"type": "system", "subtype": "init", "session_id": "s1"}),
            json.dumps(
                {
                    "type": "stream_event",
                    "event": {
                        "type": "content_block_delta",
                        "delta": {"type": "text_delta", "text": "hi"},
                    },
                }
            ),
            claude_result(result="hi"),
        ]
    )
    result = parse_claude_output(_completed(stdout))
    assert result.text == "hi"


def test_parse_claude_output_stream_json_whole_body_is_one_non_result_object() -> None:
    # issue #856: the whole of stdout parses as one JSON object outright
    # (no multi-line scan needed at all) -- Claude Code printed only its
    # own init line and exited 0 before any real turn. The `"type"`
    # check must still apply: this fails the same way an early-ended
    # multi-line stream does, never succeeding with empty text.
    stdout = json.dumps({"type": "system", "subtype": "init", "session_id": "s1"})
    with pytest.raises(AgentCliError, match="without an answer"):
        parse_claude_output(_completed(stdout))


def test_parse_claude_output_stream_json_without_a_result_line_has_no_answer() -> None:
    stdout = "\n".join(
        [
            json.dumps({"type": "system", "subtype": "init", "session_id": "s1"}),
            json.dumps(
                {
                    "type": "stream_event",
                    "event": {
                        "type": "content_block_delta",
                        "delta": {"type": "text_delta", "text": "hi"},
                    },
                }
            ),
        ]
    )
    with pytest.raises(AgentCliError, match="without an answer"):
        parse_claude_output(_completed(stdout))


def test_parse_claude_output_stream_false_ignores_the_result_type_requirement() -> None:
    # `stream=False`'s own single-object reply has no `"type"` key at all
    # in some callers' fakes -- still readable.
    result = parse_claude_output(_completed('{"result": "hi", "is_error": false}'), stream=False)
    assert result.text == "hi"


def test_parse_claude_output_stream_json_and_single_object_forms_agree() -> None:
    # issue #856: a `stream-json` transcript and the equivalent single
    # `--output-format json` object -- the same `result`/`usage`/
    # `session_id`/`total_cost_usd` fields -- must parse to the exact
    # same `AgentCliResult`, whichever of `stream`'s two values the
    # adapter used to run the call.
    # Carries its own "type": "result" in both forms -- `stream=False`
    # never requires its absence, so the two wire shapes can be exactly
    # the same object, and this checks that `raw`, not just the
    # derived fields, then comes out equal too.
    result_fields = {
        "type": "result",
        "is_error": False,
        "result": "hi",
        "session_id": "s9",
        "total_cost_usd": 0.002,
        "usage": {"input_tokens": 4, "output_tokens": 2},
    }
    streamed_stdout = "\n".join(
        [
            json.dumps({"type": "system", "subtype": "init", "session_id": "s9"}),
            json.dumps(
                {
                    "type": "stream_event",
                    "event": {
                        "type": "content_block_delta",
                        "delta": {"type": "text_delta", "text": "hi"},
                    },
                }
            ),
            json.dumps(result_fields),
        ]
    )
    single_stdout = json.dumps(result_fields)
    streamed = parse_claude_output(_completed(streamed_stdout), stream=True)
    single = parse_claude_output(_completed(single_stdout), stream=False)
    assert streamed == single


# ---------- pi_stream_delta / claude_stream_delta ----------


# Verbatim lines from a real `pi --mode json` (1.8.0) stream: one
# `assistantMessageEvent` (pi's own `AgentEvent`/`AssistantMessageEvent`
# union) per `message_update` line, never the Anthropic Messages API's
# own SSE delta shape (that's `claude_stream_delta`'s own protocol, read
# through a `stream_event` wrapper, below).
PI_THINKING_START = '{"type":"message_update","usage":{"input":9100,"output":0,"cacheRead":0,"cacheWrite":0,"totalTokens":9100,"cost":{"total":0}},"assistantMessageEvent":{"type":"thinking_start","contentIndex":0}}'
PI_THINKING_DELTA = '{"type":"message_update","usage":{"input":9100,"output":0,"cacheRead":0,"cacheWrite":0,"totalTokens":9100,"cost":{"total":0}},"assistantMessageEvent":{"type":"thinking_delta","contentIndex":0,"delta":"Let me think"}}'
PI_THINKING_END = '{"type":"message_update","usage":{"input":9100,"output":0,"cacheRead":0,"cacheWrite":0,"totalTokens":9100,"cost":{"total":0}},"assistantMessageEvent":{"type":"thinking_end","contentIndex":0,"content":"Let me think about it."}}'
PI_TEXT_START = '{"type":"message_update","usage":{"input":9100,"output":0,"cacheRead":0,"cacheWrite":0,"totalTokens":9100,"cost":{"total":0}},"assistantMessageEvent":{"type":"text_start","contentIndex":1}}'
PI_TEXT_DELTA_1 = '{"type":"message_update","usage":{"input":9100,"output":0,"cacheRead":0,"cacheWrite":0,"totalTokens":9100,"cost":{"total":0}},"assistantMessageEvent":{"type":"text_delta","contentIndex":1,"delta":"Par"}}'
PI_TEXT_DELTA_2 = '{"type":"message_update","usage":{"input":9100,"output":0,"cacheRead":0,"cacheWrite":0,"totalTokens":9100,"cost":{"total":0}},"assistantMessageEvent":{"type":"text_delta","contentIndex":1,"delta":"is"}}'
PI_TEXT_END = '{"type":"message_update","usage":{"input":9100,"output":0,"cacheRead":0,"cacheWrite":0,"totalTokens":9100,"cost":{"total":0}},"assistantMessageEvent":{"type":"text_end","contentIndex":1,"content":"Paris"}}'
PI_TOOLCALL_DELTA = '{"type":"message_update","usage":{"input":9100,"output":0,"cacheRead":0,"cacheWrite":0,"totalTokens":9100,"cost":{"total":0}},"assistantMessageEvent":{"type":"toolcall_delta","id":"t1","delta":"{\\"path\\""}}'
PI_DONE = '{"type":"message_update","usage":{"input":9100,"output":0,"cacheRead":0,"cacheWrite":0,"totalTokens":9100,"cost":{"total":0}},"assistantMessageEvent":{"type":"done","reason":"stop"}}'


def test_pi_stream_delta_reads_text_and_thinking_deltas() -> None:
    assert pi_stream_delta(PI_THINKING_DELTA) == AgentCliDelta(kind="thinking", text="Let me think")
    assert pi_stream_delta(PI_TEXT_DELTA_1) == AgentCliDelta(kind="text", text="Par")
    assert pi_stream_delta(PI_TEXT_DELTA_2) == AgentCliDelta(kind="text", text="is")


def test_pi_stream_delta_ignores_everything_that_is_not_a_text_or_thinking_delta() -> None:
    for line in (
        PI_THINKING_START,
        PI_THINKING_END,
        PI_TEXT_START,
        PI_TEXT_END,
        PI_TOOLCALL_DELTA,
        PI_DONE,
        json.dumps({"type": "session", "id": "s1"}),
        "not json at all",
    ):
        assert pi_stream_delta(line) is None, line


# Verbatim-shaped lines from Claude Code's `--output-format stream-json
# --include-partial-messages`: the real Anthropic Messages API SSE event
# wrapped in `{"type": "stream_event", "event": {...}, "parent_tool_use_id":
# ..., "uuid": ..., "session_id": ...}`.
CLAUDE_STREAM_EVENT_EXTRA_KEYS = {
    "parent_tool_use_id": None,
    "uuid": "11111111-1111-1111-1111-111111111111",
    "session_id": "sess-1",
}


def _claude_stream_event(delta: dict) -> str:
    return json.dumps(
        {
            "type": "stream_event",
            "event": {"type": "content_block_delta", "delta": delta},
            **CLAUDE_STREAM_EVENT_EXTRA_KEYS,
        }
    )


def test_claude_stream_delta_reads_text_and_thinking_deltas() -> None:
    text_line = _claude_stream_event({"type": "text_delta", "text": "hi"})
    thinking_line = _claude_stream_event({"type": "thinking_delta", "thinking": "hmm"})
    assert claude_stream_delta(text_line) == AgentCliDelta(kind="text", text="hi")
    assert claude_stream_delta(thinking_line) == AgentCliDelta(kind="thinking", text="hmm")


def test_claude_stream_delta_ignores_non_delta_stream_events_and_other_delta_kinds() -> None:
    assert claude_stream_delta(json.dumps({"type": "system", "subtype": "init"})) is None
    assert (
        claude_stream_delta(
            json.dumps({"type": "stream_event", "event": {"type": "message_start"}}))
        is None
    )
    assert claude_stream_delta("not json") is None
    assert (
        claude_stream_delta(_claude_stream_event({"type": "signature_delta", "signature": "x"}))
        is None
    )
    assert (
        claude_stream_delta(_claude_stream_event({"type": "input_json_delta", "partial_json": "{"}))
        is None
    )


def test_claude_stream_delta_reads_input_json_delta_as_text_only_with_a_schema() -> None:
    # #856: with `--json-schema`, Claude Code answers by calling a
    # structured-output tool instead of ever writing a `text_delta` --
    # that tool call's own streamed `partial_json` is the reply.
    line = _claude_stream_event({"type": "input_json_delta", "partial_json": '{"a": 1'})
    assert claude_stream_delta(line, has_schema=True) == AgentCliDelta(
        kind="text", text='{"a": 1'
    )
    assert claude_stream_delta(line, has_schema=False) is None
    # `text_delta`/`thinking_delta` are unaffected by `has_schema`.
    text_line = _claude_stream_event({"type": "text_delta", "text": "hi"})
    assert claude_stream_delta(text_line, has_schema=True) == AgentCliDelta(
        kind="text", text="hi"
    )
