"""The ``agent`` tool plugin (#367): a delegated pi or Claude Code session.

Every CLI here is a fake script (``FAKE_AGENT_BODY``) that logs each call,
optionally writes the result file, and prints the engine's own output
format. No test runs a real CLI or calls a real model.
"""

from __future__ import annotations

import json
import os
import tempfile
import threading
import time
from pathlib import Path
from typing import Any

import pytest
from agent_cli_test_support import (
    SPAWN_CHILD_AND_HANG,
    pid_alive,
    wait_until_dead,
    write_fake_cli,
)
from link_support import forbid_reading

from circuitry.agent_cli import AgentCliError, AgentCliTimeout
from circuitry.core import cancellation
from circuitry.core.cancellation import CancellationToken, RunCancelledBySignal
from circuitry.plugins import agent as agent_module
from circuitry.plugins.agent import (
    AgentPlugin,
    AgentTurn,
    make_plugin,
    run_agent_session,
    static_param_errors,
)
from circuitry.plugins.base import ToolResult
from circuitry.plugins.capabilities import FS_WRITE, NETWORK, SHELL, capabilities_of
from circuitry.plugins.factory import build_plugin

#: Logs argv, stdin, attachments and selected env to ``FAKE_AGENT_LOG`` (one
#: JSON line per call). On a first call it writes ``FAKE_RESULT_FIRST`` to
#: ``FAKE_RESULT_PATH``, on a resumed call ``FAKE_RESULT_REPAIR`` (an unset
#: variable writes nothing). A resumed call hangs when
#: ``FAKE_HANG_ON_RESUME`` is set. Then prints pi's event stream (``--mode``
#: in argv) or Claude Code's stream-json, with one tool call and one reply.
FAKE_AGENT_BODY = """\
argv = sys.argv[1:]
is_pi = "--mode" in argv
resume_flag = "--session" if is_pi else "--resume"
resumed = argv[argv.index(resume_flag) + 1] if resume_flag in argv else None
attachments = {}
for arg in argv:
    if arg.startswith("@"):
        with open(arg[1:], encoding="utf-8") as handle:
            attachments[arg[1:]] = handle.read()
with open(os.environ["FAKE_AGENT_LOG"], "a", encoding="utf-8") as handle:
    handle.write(json.dumps({
        "argv": argv,
        "stdin": stdin,
        "attachments": list(attachments.values()),
        "cwd": os.getcwd(),
        "env": {key: os.environ.get(key) for key in
                ("ADDED_VAR", "ANTHROPIC_API_KEY", "PI_SESSION_ID", "KEEP_ME")},
    }) + "\\n")
if resumed and os.environ.get("FAKE_HANG_ON_RESUME"):
    import time
    time.sleep(60)
content = os.environ.get("FAKE_RESULT_REPAIR" if resumed else "FAKE_RESULT_FIRST")
if content is not None:
    with open(os.environ["FAKE_RESULT_PATH"], "w", encoding="utf-8") as handle:
        handle.write(content)
session = resumed or "sess-abc"
reply = "repaired" if resumed else "all done"
events = []
if is_pi:
    usage = {"input": 10, "output": 5, "cacheRead": 100, "cacheWrite": 0,
             "cost": {"total": 0.01}}
    events = [
        {"type": "session", "id": session, "cwd": os.getcwd()},
        {"type": "message_end", "message": {"role": "user", "content": [{"type": "text", "text": "q"}]}},
        {"type": "message_end", "message": {"role": "assistant", "usage": usage,
            "content": [{"type": "toolCall", "name": "write"}], "stopReason": "toolUse"}},
        {"type": "tool_execution_start", "toolName": "write", "args": {"path": "out.json"}},
        {"type": "tool_execution_end", "toolName": "write"},
        {"type": "message_end", "message": {"role": "assistant", "usage": usage,
            "content": [{"type": "text", "text": reply}], "stopReason": "stop"}},
        {"type": "agent_end"},
    ]
else:
    events = [
        {"type": "system", "subtype": "init", "session_id": session},
        {"type": "assistant", "message": {"content": [
            {"type": "tool_use", "name": "Write", "input": {"file_path": "out.json"}}]}},
        {"type": "user", "message": {"content": [{"type": "tool_result", "content": "ok"}]}},
        {"type": "assistant", "message": {"content": [{"type": "text", "text": reply}]}},
        {"type": "result", "subtype": "success", "is_error": False, "result": reply,
         "session_id": session, "num_turns": 2, "total_cost_usd": 0.02,
         "usage": {"input_tokens": 7, "output_tokens": 3, "cache_read_input_tokens": 0,
                   "cache_creation_input_tokens": 0}},
    ]
for event in events:
    sys.stdout.write(json.dumps(event) + "\\n")
sys.exit(0)
"""

SCHEMA = {
    "type": "object",
    "properties": {"summary": {"type": "string"}, "files": {"type": "integer"}},
    "required": ["summary", "files"],
}


@pytest.fixture(autouse=True)
def _scratch_in_tmp_path(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    """The plugin's scratch dirs (prompt files, transcript) land in tmp_path."""
    scratch = tmp_path / "scratch"
    scratch.mkdir()
    monkeypatch.setattr(tempfile, "tempdir", str(scratch))


@pytest.fixture
def workdir(tmp_path: Path) -> Path:
    path = tmp_path / "work"
    path.mkdir()
    return path


def _plugin(tmp_path: Path, engine: str, body: str = FAKE_AGENT_BODY) -> AgentPlugin:
    bin_dir = tmp_path / "bin"
    bin_dir.mkdir(exist_ok=True)
    name = "pi" if engine == "pi" else "claude"
    fake = write_fake_cli(bin_dir, name, body=body)
    return AgentPlugin(default_engine=engine, binaries={engine: str(fake)})


def _env(tmp_path: Path, workdir: Path, **extra: str) -> dict[str, str]:
    return {
        "FAKE_AGENT_LOG": str(tmp_path / "calls.jsonl"),
        "FAKE_RESULT_PATH": str(workdir / "result.json"),
        **extra,
    }


def _calls(tmp_path: Path) -> list[dict[str, Any]]:
    log = tmp_path / "calls.jsonl"
    if not log.exists():
        return []
    return [json.loads(line) for line in log.read_text(encoding="utf-8").splitlines()]


def _transcript_entries(path: Path) -> list[dict[str, Any]]:
    """The compact transcript's JSONL lines, parsed (#636)."""
    return [json.loads(line) for line in path.read_text(encoding="utf-8").splitlines() if line.strip()]


def _run_claude(
    tmp_path: Path,
    workdir: Path,
    *,
    cwd: Path | None = None,
    env: dict[str, str] | None = None,
    **params: Any,
) -> ToolResult:
    return _plugin(tmp_path, "claude_code").execute(
        params={
            "prompt": "Task.",
            "cwd": str(cwd or workdir),
            "env": env or _env(tmp_path, workdir),
            **params,
        },
        timeout_seconds=30,
    )


# ---------- pi ----------


def test_pi_valid_result_file_is_the_value_with_session_turns_and_tokens(
    tmp_path: Path, workdir: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setenv("ANTHROPIC_API_KEY", "sk-should-not-reach-the-cli")
    monkeypatch.setenv("PI_SESSION_ID", "parent-session")
    monkeypatch.setenv("KEEP_ME", "kept")
    plugin = _plugin(tmp_path, "pi")
    result = plugin.execute(
        params={
            "prompt": "Line one of the task.\nLine two: fix the bug.",
            "cwd": str(workdir),
            "model": "anthropic/claude-x",
            "thinking": "high",
            "tools": ["read", "write"],
            "exclude_tools": ["bash"],
            "extra_args": ["--no-skills"],
            "env": _env(
                tmp_path, workdir, ADDED_VAR="added",
                FAKE_RESULT_FIRST=json.dumps({"summary": "fixed", "files": 2}),
            ),
            "result_file": "result.json",
            "result_schema": SCHEMA,
        },
        timeout_seconds=30,
    )
    assert result.ok
    assert result.value == {"summary": "fixed", "files": 2}
    raw = result.raw
    assert raw["engine"] == "pi"
    assert raw["session_id"] == "sess-abc"
    assert (raw["turns"], raw["tool_calls"]) == (2, 1)
    assert raw["tokens"] == {"sent": 220, "received": 10}
    assert raw["cost"] == pytest.approx(0.02)
    assert raw["repair_turn"] is False
    # The run's totals and the dynamic tree's token sums read these fields,
    # not raw.tokens/raw.cost (#414).
    assert result.tokens_sent == 220
    assert result.tokens_received == 10
    assert result.cost_usd == pytest.approx(0.02)
    assert Path(raw["transcript"]).parent.parent == tmp_path / "scratch"
    assert [p.name for p in Path(raw["transcript"]).parent.iterdir()] == ["transcript.log"]
    entries = _transcript_entries(Path(raw["transcript"]))
    assert any(
        e["type"] == "tool_start" and e["tool"] == "write" and e["target"] == "out.json"
        for e in entries
    )
    assert any(e["type"] == "reply" and e["text"] == "all done" for e in entries)
    assert "Line one" not in json.dumps(raw)

    (call,) = _calls(tmp_path)
    argv = call["argv"]
    assert argv[argv.index("--tools") + 1] == "read,write"
    assert argv[argv.index("--exclude-tools") + 1] == "bash"
    assert argv[argv.index("--model") + 1] == "anthropic/claude-x"
    assert argv[argv.index("--thinking") + 1] == "high"
    assert "--no-skills" in argv
    assert "--no-tools" not in argv and "--no-session" not in argv
    # The multi-line prompt reaches pi as an attached file, never in argv.
    assert not any("Line one" in arg for arg in argv)
    (attachment,) = call["attachments"]
    assert "Line one of the task.\nLine two: fix the bug." in attachment
    assert str((workdir / "result.json").resolve()) in attachment
    assert '"required"' in attachment
    assert Path(call["cwd"]).resolve() == workdir.resolve()
    assert call["env"] == {
        "ADDED_VAR": "added",
        "ANTHROPIC_API_KEY": None,
        "PI_SESSION_ID": None,
        "KEEP_ME": "kept",
    }


def test_pi_missing_result_file_gets_one_repair_turn_in_the_same_session(
    tmp_path: Path, workdir: Path
) -> None:
    # A result left over from an earlier run must not pass for this one.
    (workdir / "result.json").write_text(json.dumps({"summary": "stale", "files": 9}))
    plugin = _plugin(tmp_path, "pi")
    result = plugin.execute(
        params={
            "prompt": "do it",
            "cwd": str(workdir),
            "env": _env(
                tmp_path, workdir, FAKE_RESULT_REPAIR=json.dumps({"summary": "ok", "files": 1})
            ),
            "result_file": "result.json",
            "result_schema": SCHEMA,
        },
        timeout_seconds=30,
    )
    assert result.ok, result.stderr
    assert result.value == {"summary": "ok", "files": 1}
    first, repair = _calls(tmp_path)
    assert "--session" not in first["argv"]
    assert repair["argv"][repair["argv"].index("--session") + 1] == "sess-abc"
    (repair_prompt,) = repair["attachments"]
    assert "the file was not written" in repair_prompt
    assert result.raw["repair_turn"] is True
    assert (result.raw["turns"], result.raw["tool_calls"]) == (4, 2)
    entries = _transcript_entries(Path(result.raw["transcript"]))
    assert any(
        e["type"] == "turn" and e["label"] == "repair turn" and e["session_id"] == "sess-abc"
        for e in entries
    )


def test_pi_repair_turn_publishes_meta_live_phase_repair(tmp_path: Path, workdir: Path) -> None:
    """``meta.live.phase`` is the short ``"repair"`` the issue's own
    contract names, not the transcript's own ``"repair turn"`` label
    (#636)."""
    plugin = _plugin(tmp_path, "pi")
    phases: list[Any] = []
    plugin.execute(
        params={
            "prompt": "do it",
            "cwd": str(workdir),
            "env": _env(
                tmp_path, workdir, FAKE_RESULT_REPAIR=json.dumps({"summary": "ok", "files": 1})
            ),
            "result_file": "result.json",
            "result_schema": SCHEMA,
        },
        timeout_seconds=30,
        on_live=lambda snapshot: phases.append(snapshot["phase"]),
    )
    assert "turn" in phases
    assert "repair" in phases
    assert "repair turn" not in phases


def test_pi_result_still_invalid_after_repair_fails_with_the_schema_errors(
    tmp_path: Path, workdir: Path
) -> None:
    plugin = _plugin(tmp_path, "pi")
    result = plugin.execute(
        params={
            "prompt": "do it",
            "cwd": str(workdir),
            "env": _env(
                tmp_path, workdir,
                FAKE_RESULT_FIRST=json.dumps({"summary": "x"}),
                FAKE_RESULT_REPAIR=json.dumps({"summary": "x", "files": "two"}),
            ),
            "result_file": "result.json",
            "result_schema": SCHEMA,
        },
        timeout_seconds=30,
    )
    assert not result.ok
    assert result.value is None
    assert result.stderr is not None
    assert "still invalid (after one repair turn)" in result.stderr
    assert "files: 'two' is not of type 'integer'" in result.stderr
    _first, repair = _calls(tmp_path)
    assert "'files' is a required property" in repair["attachments"][0]
    assert result.raw["session_id"] == "sess-abc"
    # Both turns' usage counts, even though the effect still fails (#414).
    assert result.tokens_sent == 220 * 2
    assert result.tokens_received == 10 * 2


def test_pi_without_result_file_returns_the_final_text(tmp_path: Path, workdir: Path) -> None:
    plugin = _plugin(tmp_path, "pi")
    result = plugin.execute(
        params={"prompt": "hi", "cwd": str(workdir), "env": _env(tmp_path, workdir)},
        timeout_seconds=30,
    )
    assert result.ok
    assert result.value == "all done"


def test_pi_session_param_resumes_that_session(tmp_path: Path, workdir: Path) -> None:
    plugin = _plugin(tmp_path, "pi")
    result = plugin.execute(
        params={
            "prompt": "continue",
            "cwd": str(workdir),
            "session": "earlier-id",
            "env": _env(tmp_path, workdir),
        },
        timeout_seconds=30,
    )
    (call,) = _calls(tmp_path)
    assert call["argv"][call["argv"].index("--session") + 1] == "earlier-id"
    assert result.raw["session_id"] == "earlier-id"


# ---------- claude_code ----------

#: Claude Code's stream-json with U+2028, U+2029 and U+0085 raw inside an
#: assistant line's text, the way Node's own ``JSON.stringify`` leaves them,
#: and a tool call on that same line. The result line carries no
#: ``num_turns``, so the turn count comes from the lines themselves.
LINE_SEPARATOR_AGENT_BODY = """\
events = [
    {"type": "system", "subtype": "init", "session_id": "sess-ls"},
    {"type": "assistant", "message": {"content": [
        {"type": "text", "text": "one\\u2028two\\u2029three\\u0085four"},
        {"type": "tool_use", "name": "Write", "input": {"file_path": "out.json"}}]}},
    {"type": "user", "message": {"content": [{"type": "tool_result", "content": "ok"}]}},
    {"type": "assistant", "message": {"content": [{"type": "text", "text": "all done"}]}},
    {"type": "result", "subtype": "success", "is_error": False, "result": "all done",
     "session_id": "sess-ls", "total_cost_usd": 0.02,
     "usage": {"input_tokens": 7, "output_tokens": 3, "cache_read_input_tokens": 0,
               "cache_creation_input_tokens": 0}},
]
for event in events:
    sys.stdout.buffer.write((json.dumps(event, ensure_ascii=False) + "\\n").encode("utf-8"))
sys.stdout.flush()
sys.exit(0)
"""


def test_claude_code_counts_a_turn_whose_line_carries_raw_line_separators(
    tmp_path: Path, workdir: Path
) -> None:
    """An assistant line containing U+2028, U+2029 or U+0085 is still one
    line: its turn and its tool call are counted (#871).
    """
    plugin = _plugin(tmp_path, "claude_code", body=LINE_SEPARATOR_AGENT_BODY)
    result = plugin.execute(
        params={"prompt": "Task.", "cwd": str(workdir), "env": _env(tmp_path, workdir)},
        timeout_seconds=30,
    )
    assert result.ok
    assert result.value == "all done"
    assert (result.raw["turns"], result.raw["tool_calls"]) == (2, 1)



def test_claude_code_runs_stream_json_with_its_tool_lists_and_stdin_prompt(
    tmp_path: Path, workdir: Path
) -> None:
    plugin = _plugin(tmp_path, "claude_code")
    result = plugin.execute(
        params={
            "prompt": "First line.\nSecond line.",
            "cwd": str(workdir),
            "model": "opus",
            "permission_mode": "acceptEdits",
            "tools": ["Read", "Bash(git log:*)"],
            "exclude_tools": ["WebFetch"],
            "env": _env(tmp_path, workdir),
        },
        timeout_seconds=30,
    )
    assert result.ok
    assert result.value == "all done"
    raw = result.raw
    assert (raw["engine"], raw["session_id"]) == ("claude_code", "sess-abc")
    assert (raw["turns"], raw["tool_calls"]) == (2, 1)
    assert raw["tokens"] == {"sent": 7, "received": 3}
    assert raw["cost"] == pytest.approx(0.02)
    assert result.tokens_sent == 7
    assert result.tokens_received == 3
    assert result.cost_usd == pytest.approx(0.02)
    (call,) = _calls(tmp_path)
    argv = call["argv"]
    assert argv[argv.index("--output-format") + 1] == "stream-json"
    assert "--verbose" in argv
    assert argv[argv.index("--permission-mode") + 1] == "acceptEdits"
    allowed = argv.index("--allowedTools")
    assert argv[allowed + 1 : allowed + 3] == ["Read", "Bash(git log:*)"]
    assert argv[argv.index("--disallowedTools") + 1] == "WebFetch"
    assert argv[argv.index("--tools") + 1] == "Read,Bash"
    assert "--no-session-persistence" not in argv
    assert call["stdin"] == "First line.\nSecond line."
    assert not any("First line" in arg for arg in argv)


def test_claude_code_stream_json_without_a_result_line_fails_without_an_answer(
    tmp_path: Path, workdir: Path
) -> None:
    # #856: `parse_claude_output`'s own `stream` default (`True`) applies
    # here too -- a `stream-json` turn that ends before its own result
    # line fails "without an answer", never succeeding with empty text
    # the way reading just the last printed line used to.
    body = (
        'session = "sess-abc"\n'
        "events = [\n"
        '    {"type": "system", "subtype": "init", "session_id": session},\n'
        '    {"type": "assistant", "message": {"content": '
        '[{"type": "text", "text": "partial"}]}},\n'
        "]\n"
        "for event in events:\n"
        "    sys.stdout.write(json.dumps(event) + chr(10))\n"
        "sys.exit(0)\n"
    )
    plugin = _plugin(tmp_path, "claude_code", body=body)
    with pytest.raises(AgentCliError, match="without an answer"):
        plugin.execute(
            params={"prompt": "x", "cwd": str(workdir), "env": _env(tmp_path, workdir)},
            timeout_seconds=30,
        )


def test_claude_code_isolates_repository_settings_by_default(
    tmp_path: Path, workdir: Path
) -> None:
    result = _run_claude(tmp_path, workdir)
    assert result.ok, result.stderr
    (call,) = _calls(tmp_path)
    argv = call["argv"]
    setting = argv.index("--setting-sources")
    assert argv[setting + 1] == "user"
    assert "--strict-mcp-config" in argv
    assert not {"--tools", "--allowedTools", "--permission-mode"} & set(argv)
    assert call["stdin"] == "Task."
    assert result.raw["project_settings"] == "isolated"
    assert result.raw["project_instructions"] is None
    assert result.raw["permission_mode"] is None


_PROJECT_SECTION = (
    "\n\n---\n\nProject instructions from the repository's CLAUDE.md "
    "(Claude Code does not load it in this session):\n\n"
)


def test_claude_code_appends_the_repository_claude_md_to_the_first_prompt(
    tmp_path: Path, workdir: Path
) -> None:
    (workdir / ".git").mkdir()
    (workdir / "CLAUDE.md").write_text("Use pytest.\n", encoding="utf-8")
    result = _run_claude(
        tmp_path,
        workdir,
        result_file="result.json",
        result_schema=SCHEMA,
        env=_env(
            tmp_path, workdir, FAKE_RESULT_FIRST=json.dumps({"summary": "ok", "files": 1})
        ),
    )
    assert result.ok, result.stderr
    (call,) = _calls(tmp_path)
    stdin = call["stdin"]
    assert stdin.startswith("Task." + _PROJECT_SECTION + "Use pytest.\n")
    prompt_at = stdin.index("Task.")
    section_at = stdin.index(_PROJECT_SECTION)
    contract_at = stdin.index("When you have finished")
    assert prompt_at < section_at < contract_at
    assert result.raw["project_instructions"] == str((workdir / "CLAUDE.md").resolve())


def test_claude_code_appends_the_claude_md_to_the_prompt_without_a_result_file(
    tmp_path: Path, workdir: Path
) -> None:
    (workdir / ".git").mkdir()
    (workdir / "CLAUDE.md").write_text("Use pytest.\n", encoding="utf-8")
    result = _run_claude(tmp_path, workdir)
    assert result.ok, result.stderr
    (call,) = _calls(tmp_path)
    assert call["stdin"] == "Task." + _PROJECT_SECTION + "Use pytest.\n"


def test_claude_code_appends_a_claude_md_that_is_not_utf8_with_replacement_characters(
    tmp_path: Path, workdir: Path
) -> None:
    (workdir / ".git").mkdir()
    (workdir / "CLAUDE.md").write_bytes(b"Use \xff pytest.\n")
    result = _run_claude(tmp_path, workdir)
    assert result.ok, result.stderr
    (call,) = _calls(tmp_path)
    assert call["stdin"] == "Task." + _PROJECT_SECTION + "Use \ufffd pytest.\n"


@pytest.mark.parametrize(
    "case",
    ["directory", "empty", "whitespace", "dangling_symlink", "unreadable", "subdirectory_only"],
)
def test_claude_code_runs_without_appending_a_root_claude_md_it_cannot_use(
    tmp_path: Path, workdir: Path, case: str
) -> None:
    (workdir / ".git").mkdir()
    cwd = workdir
    if case == "directory":
        (workdir / "CLAUDE.md").mkdir()
    elif case == "empty":
        (workdir / "CLAUDE.md").write_text("", encoding="utf-8")
    elif case == "whitespace":
        (workdir / "CLAUDE.md").write_text(" \n\t\n", encoding="utf-8")
    elif case == "dangling_symlink":
        (workdir / "CLAUDE.md").symlink_to(tmp_path / "missing.md")
    elif case == "unreadable":
        if os.name != "posix" or os.geteuid() == 0:
            pytest.skip("needs a POSIX user that cannot read a file it owns")
        unreadable = workdir / "CLAUDE.md"
        unreadable.write_text("Use pytest.\n", encoding="utf-8")
        unreadable.chmod(0)
    else:
        cwd = workdir / "sub"
        cwd.mkdir()
        (cwd / "CLAUDE.md").write_text("Use pytest.\n", encoding="utf-8")
    result = _run_claude(tmp_path, workdir, cwd=cwd)
    assert result.ok, result.stderr
    (call,) = _calls(tmp_path)
    assert call["stdin"] == "Task."
    assert result.raw["project_instructions"] is None


@pytest.mark.parametrize(
    ("value", "trusted"),
    [("false", False), (" FALSE ", False), ("true", True), (" True ", True)],
)
def test_claude_code_trust_project_settings_accepts_the_strings_true_and_false(
    tmp_path: Path, workdir: Path, value: str, trusted: bool
) -> None:
    result = _run_claude(tmp_path, workdir, trust_project_settings=value)
    assert result.ok, result.stderr
    (call,) = _calls(tmp_path)
    assert ("--setting-sources" not in call["argv"]) is trusted
    assert result.raw["project_settings"] == ("trusted" if trusted else "isolated")


def test_claude_code_repair_turn_does_not_repeat_the_claude_md(
    tmp_path: Path, workdir: Path
) -> None:
    (workdir / ".git").mkdir()
    (workdir / "CLAUDE.md").write_text("Use pytest.\n", encoding="utf-8")
    result = _run_claude(
        tmp_path,
        workdir,
        result_file="result.json",
        env=_env(
            tmp_path, workdir, FAKE_RESULT_FIRST="{not json", FAKE_RESULT_REPAIR=json.dumps([1])
        ),
    )
    assert result.ok, result.stderr
    first, repair = _calls(tmp_path)
    assert "Use pytest." in first["stdin"]
    assert "Use pytest." not in repair["stdin"]
    assert "is not valid JSON" in repair["stdin"]


@pytest.mark.parametrize("git_entry", ["directory", "file"])
def test_claude_code_finds_the_root_claude_md_from_a_subdirectory(
    tmp_path: Path, workdir: Path, git_entry: str
) -> None:
    if git_entry == "directory":
        (workdir / ".git").mkdir()
    else:
        (workdir / ".git").write_text("gitdir: ../.git/worktrees/work\n", encoding="utf-8")
    (workdir / "CLAUDE.md").write_text("Use pytest.\n", encoding="utf-8")
    sub = workdir / "sub"
    sub.mkdir()
    result = _run_claude(tmp_path, workdir, cwd=sub)
    assert result.ok, result.stderr
    (call,) = _calls(tmp_path)
    assert call["stdin"].startswith("Task.")
    assert "Use pytest." in call["stdin"]
    assert result.raw["project_instructions"] == str((workdir / "CLAUDE.md").resolve())


@pytest.mark.parametrize("readable", [True, False])
def test_claude_code_does_not_append_a_claude_md_linked_from_outside_the_repository(
    tmp_path: Path, workdir: Path, monkeypatch: pytest.MonkeyPatch, readable: bool
) -> None:
    (workdir / ".git").mkdir()
    outside = tmp_path / "outside.md"
    outside.write_text("Secret.\n", encoding="utf-8")
    (workdir / "CLAUDE.md").symlink_to(outside)
    if not readable:
        forbid_reading(workdir.resolve() / "CLAUDE.md", monkeypatch)
    result = _run_claude(tmp_path, workdir)
    assert result.ok, result.stderr
    (call,) = _calls(tmp_path)
    assert call["stdin"] == "Task."
    assert result.raw["project_instructions"] is None


def test_claude_code_trusted_settings_keep_its_own_discovery(
    tmp_path: Path, workdir: Path
) -> None:
    (workdir / ".git").mkdir()
    (workdir / "CLAUDE.md").write_text("Use pytest.\n", encoding="utf-8")
    result = _run_claude(tmp_path, workdir, trust_project_settings=True)
    assert result.ok, result.stderr
    (call,) = _calls(tmp_path)
    assert "--setting-sources" not in call["argv"]
    assert "--strict-mcp-config" not in call["argv"]
    assert call["stdin"] == "Task."
    assert result.raw["project_settings"] == "trusted"
    assert result.raw["project_instructions"] is None


def test_claude_code_tools_are_an_allowlist_that_runs_under_dontask(
    tmp_path: Path, workdir: Path
) -> None:
    tools = ["Read", "Edit", "Bash(git log:*)", "Bash(pytest:*)", "mcp__srv__ping"]
    result = _run_claude(tmp_path, workdir, tools=tools)
    assert result.ok, result.stderr
    (call,) = _calls(tmp_path)
    argv = call["argv"]
    assert argv[argv.index("--tools") + 1] == "Read,Edit,Bash"
    allowed = argv.index("--allowedTools")
    assert argv[allowed + 1 : allowed + 1 + len(tools)] == tools
    assert argv[argv.index("--permission-mode") + 1] == "dontAsk"
    assert result.raw["permission_mode"] == "dontAsk"


def test_claude_code_only_mcp_tools_leave_no_builtin_tool(tmp_path: Path, workdir: Path) -> None:
    result = _run_claude(tmp_path, workdir, tools=["mcp__srv__ping"])
    assert result.ok, result.stderr
    (call,) = _calls(tmp_path)
    argv = call["argv"]
    assert argv[argv.index("--tools") + 1] == ""
    assert argv[argv.index("--allowedTools") + 1] == "mcp__srv__ping"


def test_claude_code_explicit_permission_mode_replaces_dontask(
    tmp_path: Path, workdir: Path
) -> None:
    result = _run_claude(tmp_path, workdir, tools=["Read"], permission_mode="acceptEdits")
    assert result.ok, result.stderr
    (call,) = _calls(tmp_path)
    argv = call["argv"]
    assert argv[argv.index("--permission-mode") + 1] == "acceptEdits"
    assert "dontAsk" not in argv
    assert result.raw["permission_mode"] == "acceptEdits"


def test_claude_code_repair_turn_resumes_the_session(tmp_path: Path, workdir: Path) -> None:
    plugin = _plugin(tmp_path, "claude_code")
    result = plugin.execute(
        params={
            "prompt": "do it",
            "cwd": str(workdir),
            "env": _env(
                tmp_path, workdir,
                FAKE_RESULT_FIRST="{not json",
                FAKE_RESULT_REPAIR=json.dumps([1, 2]),
            ),
            "result_file": "result.json",
        },
        timeout_seconds=30,
    )
    assert result.ok, result.stderr
    assert result.value == [1, 2]
    first, repair = _calls(tmp_path)
    assert "--resume" not in first["argv"]
    assert repair["argv"][repair["argv"].index("--resume") + 1] == "sess-abc"
    assert "is not valid JSON" in repair["stdin"]
    assert result.raw["tokens"] == {"sent": 14, "received": 6}


def test_claude_code_result_still_invalid_after_repair_fails_with_the_errors(
    tmp_path: Path, workdir: Path
) -> None:
    plugin = _plugin(tmp_path, "claude_code")
    result = plugin.execute(
        params={
            "prompt": "do it",
            "cwd": str(workdir),
            "env": _env(tmp_path, workdir, FAKE_RESULT_REPAIR=json.dumps({"summary": 3})),
            "result_file": "result.json",
            "result_schema": SCHEMA,
        },
        timeout_seconds=30,
    )
    assert not result.ok
    assert result.stderr is not None
    assert "still invalid (after one repair turn)" in result.stderr
    assert "summary: 3 is not of type 'string'" in result.stderr
    first, repair = _calls(tmp_path)
    assert "--resume" not in first["argv"]
    assert repair["argv"][repair["argv"].index("--resume") + 1] == "sess-abc"
    assert "the file was not written" in repair["stdin"]
    assert result.raw["session_id"] == "sess-abc"
    assert result.raw["repair_turn"] is True


def test_claude_code_session_param_resumes_that_session(tmp_path: Path, workdir: Path) -> None:
    plugin = _plugin(tmp_path, "claude_code")
    plugin.execute(
        params={
            "prompt": "go on",
            "cwd": str(workdir),
            "session": "abc-123",
            "env": _env(tmp_path, workdir),
        },
        timeout_seconds=30,
    )
    (call,) = _calls(tmp_path)
    assert call["argv"][call["argv"].index("--resume") + 1] == "abc-123"


# ---------- the repair turn, through a fake engine ----------


class _FakeEngine:
    """An engine whose turns report ``session_id`` and record their prompts."""

    name = "fake"

    def __init__(self, session_id: str | None) -> None:
        self.session_id = session_id
        self.prompts: list[str] = []

    def run_turn(
        self,
        prompt: str,
        *,
        session_id: str | None,
        timeout_seconds: float,
        scratch_dir: Path,
        on_line: Any = None,
    ) -> AgentTurn:
        self.prompts.append(prompt)
        return AgentTurn(text="done", session_id=self.session_id, turns=1, tool_calls=0)


def test_no_repair_turn_without_a_session_id_to_resume(tmp_path: Path) -> None:
    engine = _FakeEngine(session_id=None)
    result = run_agent_session(
        engine,
        "do it",
        session_id=None,
        result_file=tmp_path / "result.json",
        result_schema=None,
        timeout_seconds=30,
        scratch_dir=tmp_path,
    )
    assert not result.ok
    assert result.stderr is not None
    assert "no session id to resume" in result.stderr
    assert "the file was not written" in result.stderr
    assert len(engine.prompts) == 1
    assert result.raw["repair_turn"] is False
    assert result.tokens_sent is None
    assert result.tokens_received is None
    assert result.cost_usd is None


def test_no_repair_turn_when_no_time_is_left(tmp_path: Path) -> None:
    engine = _FakeEngine(session_id="sess-1")
    result = run_agent_session(
        engine,
        "do it",
        session_id=None,
        result_file=tmp_path / "result.json",
        result_schema=None,
        timeout_seconds=0.5,
        scratch_dir=tmp_path,
    )
    assert not result.ok
    assert result.stderr is not None
    assert "no time was left for a repair turn" in result.stderr
    assert len(engine.prompts) == 1
    assert result.raw["session_id"] == "sess-1"


# ---------- the transcript param (#392) ----------


@pytest.mark.parametrize("engine", ["pi", "claude_code"])
def test_transcript_param_is_written_at_the_given_path_including_the_repair_turn(
    tmp_path: Path, workdir: Path, engine: str
) -> None:
    plugin = _plugin(tmp_path, engine)
    transcript = workdir / "logs" / "session.log"
    result = plugin.execute(
        params={
            "prompt": "do it",
            "cwd": str(workdir),
            "transcript": "logs/session.log",
            "env": _env(
                tmp_path, workdir, FAKE_RESULT_REPAIR=json.dumps({"summary": "ok", "files": 1})
            ),
            "result_file": "result.json",
            "result_schema": SCHEMA,
        },
        timeout_seconds=30,
    )
    assert result.ok, result.stderr
    assert result.raw["transcript"] == str(transcript.resolve())
    entries = _transcript_entries(transcript)
    turns_by_label = {e["label"]: e["session_id"] for e in entries if e["type"] == "turn"}
    # The first turn's own header is written before the CLI has reported a
    # session id at all; only the repair turn resumes a known one (#636).
    assert set(turns_by_label) == {"turn", "repair turn"}
    assert turns_by_label["repair turn"] == "sess-abc"
    replies = {e["text"] for e in entries if e["type"] == "reply"}
    assert replies == {"all done", "repaired"}
    # Nothing is left in the scratch dir used for prompt files (#392).
    assert list((tmp_path / "scratch").iterdir()) == []


def test_transcript_param_resolves_a_relative_path_against_cwd_and_is_absolute(
    tmp_path: Path, workdir: Path
) -> None:
    plugin = _plugin(tmp_path, "pi")
    result = plugin.execute(
        params={
            "prompt": "hi",
            "cwd": str(workdir),
            "transcript": "t.log",
            "env": _env(tmp_path, workdir),
        },
        timeout_seconds=30,
    )
    assert result.ok, result.stderr
    assert result.raw["transcript"] == str((workdir / "t.log").resolve())


def test_transcript_param_with_an_absolute_path_is_used_as_is(
    tmp_path: Path, workdir: Path
) -> None:
    plugin = _plugin(tmp_path, "pi")
    transcript = tmp_path / "elsewhere" / "t.log"
    result = plugin.execute(
        params={
            "prompt": "hi",
            "cwd": str(workdir),
            "transcript": str(transcript),
            "env": _env(tmp_path, workdir),
        },
        timeout_seconds=30,
    )
    assert result.ok, result.stderr
    assert result.raw["transcript"] == str(transcript)
    assert transcript.exists()


def test_transcript_param_appends_to_an_already_existing_file(
    tmp_path: Path, workdir: Path
) -> None:
    transcript = workdir / "t.log"
    transcript.write_text("earlier run\n", encoding="utf-8")
    plugin = _plugin(tmp_path, "pi")
    result = plugin.execute(
        params={
            "prompt": "hi",
            "cwd": str(workdir),
            "transcript": "t.log",
            "env": _env(tmp_path, workdir),
        },
        timeout_seconds=30,
    )
    assert result.ok, result.stderr
    text = transcript.read_text(encoding="utf-8")
    assert text.startswith("earlier run\n")
    entries = [json.loads(line) for line in text.splitlines()[1:] if line.strip()]
    assert any(e["type"] == "reply" and e["text"] == "all done" for e in entries)


@pytest.mark.parametrize("engine", ["pi", "claude_code"])
def test_transcript_param_is_none_when_the_first_turn_fails_before_writing_it(
    tmp_path: Path, workdir: Path, engine: str
) -> None:
    """The resumed session's first turn fails before any turn reaches
    ``_Session.add``, so there is nothing at ``params['transcript']`` to
    point at (#391, #392) — even though the file itself already exists by
    then, with nothing but its ``turn`` header line (#636)."""
    plugin = _plugin(tmp_path, engine, body="sys.exit(3)")
    result = plugin.execute(
        params={
            "prompt": "x",
            "cwd": str(workdir),
            "transcript": "t.log",
            "session": "earlier-id",
        },
        timeout_seconds=30,
    )
    assert not result.ok
    assert result.raw["transcript"] is None
    entries = _transcript_entries(workdir / "t.log")
    assert [e["type"] for e in entries] == ["turn"]
    assert list((tmp_path / "scratch").iterdir()) == []


def test_transcript_param_naming_a_stale_file_still_raises_on_a_true_first_turn_failure(
    tmp_path: Path, workdir: Path
) -> None:
    """A first turn that fails before the session has an id or an earlier
    turn has completed -- nothing yet worth reporting -- raises, even when
    ``params['transcript']`` names a file that already exists on disk from
    an earlier, unrelated run. Whether that file already exists is no
    longer the signal this decides on: since the transcript now exists,
    with its own ``turn`` header, from the moment *this* session's own
    first turn starts (#636), only whether a turn of *this* session has
    ever completed can tell "nothing yet worth reporting" apart from
    something worth an ``ok: false`` result instead (documented behaviour
    change).
    """
    plugin = _plugin(tmp_path, "pi", body="sys.exit(3)")
    stale = workdir / "t.log"
    stale.write_text('{"t": "2020-01-01T00:00:00Z", "type": "turn", "label": "turn"}\n', encoding="utf-8")
    with pytest.raises(AgentCliError):
        plugin.execute(
            params={"prompt": "x", "cwd": str(workdir), "transcript": "t.log"},
            timeout_seconds=30,
        )


@pytest.mark.parametrize(
    ("engine", "sent", "received"), [("pi", 220, 10), ("claude_code", 7, 3)]
)
def test_transcript_param_still_points_at_the_file_when_a_later_turn_fails(
    tmp_path: Path, workdir: Path, engine: str, sent: int, received: int
) -> None:
    """Once the first turn has written params['transcript'], a repair turn
    that times out still leaves raw['transcript'] pointing at it (#391,
    #392)."""
    plugin = _plugin(tmp_path, engine)
    transcript = workdir / "t.log"
    result = plugin.execute(
        params={
            "prompt": "do it",
            "cwd": str(workdir),
            "transcript": "t.log",
            "env": _env(tmp_path, workdir, FAKE_HANG_ON_RESUME="1"),
            "result_file": "result.json",
        },
        timeout_seconds=4,
    )
    assert not result.ok
    assert result.raw["transcript"] == str(transcript.resolve())
    assert result.tokens_sent == sent
    assert result.tokens_received == received
    entries = _transcript_entries(transcript)
    assert any(e["type"] == "reply" and e["text"] == "all done" for e in entries)
    assert list((tmp_path / "scratch").iterdir()) == []


def test_without_transcript_param_behaviour_is_unchanged(
    tmp_path: Path, workdir: Path
) -> None:
    plugin = _plugin(tmp_path, "pi")
    result = plugin.execute(
        params={"prompt": "hi", "cwd": str(workdir), "env": _env(tmp_path, workdir)},
        timeout_seconds=30,
    )
    assert result.ok, result.stderr
    assert Path(result.raw["transcript"]).parent.parent == tmp_path / "scratch"
    assert Path(result.raw["transcript"]).exists()
    # Unlike params['transcript'], the ephemeral scratch dir is left behind
    # (unchanged, pre-existing behaviour).
    assert list((tmp_path / "scratch").iterdir()) != []


# ---------- timeout and cancellation ----------


@pytest.mark.skipif(os.name != "posix", reason="process groups are POSIX-only")
@pytest.mark.parametrize("engine", ["pi", "claude_code"])
def test_timeout_stops_the_cli_and_the_child_it_started(
    tmp_path: Path, workdir: Path, engine: str
) -> None:
    plugin = _plugin(tmp_path, engine, body=SPAWN_CHILD_AND_HANG)
    pid_file = tmp_path / "child.pid"
    started = time.monotonic()
    with pytest.raises(AgentCliTimeout, match="did not finish within 2s"):
        plugin.execute(
            params={
                "prompt": "hang",
                "cwd": str(workdir),
                "env": {"FAKE_CLI_CHILD_PID": str(pid_file)},
            },
            timeout_seconds=2,
        )
    assert time.monotonic() - started < 20
    assert wait_until_dead(int(pid_file.read_text())), "the agent's own child survived"
    assert list((tmp_path / "scratch").iterdir()) == []


@pytest.mark.parametrize(
    ("engine", "sent", "received"), [("pi", 220, 10), ("claude_code", 7, 3)]
)
def test_repair_turn_timeout_ends_as_an_error_carrying_the_session_and_transcript(
    tmp_path: Path, workdir: Path, engine: str, sent: int, received: int
) -> None:
    """A repair turn that times out ends the effect as ``ok=False`` (#391):
    ``meta.error``'s text is unchanged (still names the session and the
    transcript), but now ``raw`` carries the same keys a success has, plus
    ``timed_out``, and the first turn's usage still counts (#414)."""
    plugin = _plugin(tmp_path, engine)
    result = plugin.execute(
        params={
            "prompt": "do it",
            "cwd": str(workdir),
            "env": _env(tmp_path, workdir, FAKE_HANG_ON_RESUME="1"),
            "result_file": "result.json",
        },
        timeout_seconds=4,
    )
    assert not result.ok
    assert result.value is None
    assert result.stderr is not None
    assert "session sess-abc can be resumed with params['session']" in result.stderr
    assert result.raw["session_id"] == "sess-abc"
    assert result.raw["timed_out"] is True
    assert result.raw["repair_turn"] is True
    assert result.tokens_sent == sent
    assert result.tokens_received == received
    (scratch,) = (tmp_path / "scratch").iterdir()
    transcript = scratch / "transcript.log"
    assert result.raw["transcript"] == str(transcript)
    assert f"transcript: {transcript}" in result.stderr
    entries = _transcript_entries(transcript)
    assert any(e["type"] == "reply" and e["text"] == "all done" for e in entries)


def test_cli_error_with_nothing_to_resume_leaves_no_scratch_dir(
    tmp_path: Path, workdir: Path
) -> None:
    plugin = _plugin(tmp_path, "pi", body="sys.exit(3)")
    with pytest.raises(AgentCliError) as caught:
        plugin.execute(params={"prompt": "x", "cwd": str(workdir)}, timeout_seconds=30)
    assert "can be resumed" not in str(caught.value)
    assert list((tmp_path / "scratch").iterdir()) == []


def test_live_tracker_construction_failure_still_removes_scratch_dir(
    tmp_path: Path, workdir: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """``LiveTracker`` is constructed inside the same try/finally that
    removes ``scratch_dir`` (issue #636) -- its constructor starting a
    background thread (``LivePublisher``) failing must not leak that
    directory the way it would if ``LiveTracker`` were built before ever
    entering that scope.
    """
    plugin = _plugin(tmp_path, "pi")

    def _boom(*_args: Any, **_kwargs: Any) -> Any:
        raise RuntimeError("boom")

    monkeypatch.setattr(agent_module, "LiveTracker", _boom)
    with pytest.raises(RuntimeError, match="boom"):
        plugin.execute(
            params={"prompt": "x", "cwd": str(workdir), "env": _env(tmp_path, workdir)},
            timeout_seconds=30,
        )
    assert list((tmp_path / "scratch").iterdir()) == []


@pytest.mark.parametrize("engine", ["pi", "claude_code"])
def test_cli_error_on_a_resumed_session_ends_as_an_error_with_the_session_id(
    tmp_path: Path, workdir: Path, engine: str
) -> None:
    """A non-timeout CLI failure, once the session already has an id (here:
    from ``params['session']``, before any turn even ran), also ends the
    effect as ``ok=False`` with that id in ``raw`` — not just a timeout
    (#391). No ``timed_out`` key: this failure wasn't one. No turn ever
    completed, so there is no transcript to carry or to leave behind."""
    plugin = _plugin(tmp_path, engine, body="sys.exit(3)")
    result = plugin.execute(
        params={"prompt": "x", "cwd": str(workdir), "session": "earlier-id"},
        timeout_seconds=30,
    )
    assert not result.ok
    assert result.stderr is not None
    assert "session earlier-id can be resumed with params['session']" in result.stderr
    assert result.raw["session_id"] == "earlier-id"
    assert result.raw["transcript"] is None
    assert "timed_out" not in result.raw
    assert result.tokens_sent is None
    assert list((tmp_path / "scratch").iterdir()) == []


@pytest.mark.skipif(os.name != "posix", reason="process groups are POSIX-only")
@pytest.mark.parametrize("engine", ["pi", "claude_code"])
def test_cancelled_run_stops_the_session_and_its_child(
    tmp_path: Path, workdir: Path, monkeypatch: pytest.MonkeyPatch, engine: str
) -> None:
    token = CancellationToken()
    monkeypatch.setattr(cancellation, "_token", token)
    plugin = _plugin(tmp_path, engine, body=SPAWN_CHILD_AND_HANG)
    pid_file = tmp_path / "child.pid"
    outcome: list[BaseException] = []

    def _call() -> None:
        try:
            plugin.execute(
                params={
                    "prompt": "hang",
                    "cwd": str(workdir),
                    "env": {"FAKE_CLI_CHILD_PID": str(pid_file)},
                },
                timeout_seconds=60,
            )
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
    assert wait_until_dead(child_pid), "the agent's own child survived the cancellation"


# ---------- retries and on_error through ToolRuntime (#391) ----------


def test_retries_and_on_error_are_unchanged_for_a_turn_failure_with_context(
    tmp_path: Path, workdir: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """A CLI failure that now ends as ``ok=False`` (instead of raising, once
    the session has an id to report) still goes through ToolRuntime's
    ordinary ok=False failure path: retried (agent is not an HTTP-family
    provider, so every failure is retryable, #273), and on the exhausted
    last attempt, meta.error is set and on_error applies exactly as for any
    other tool failure — independent of the exception class the CLI failed
    with."""
    from circuitry.core.cancellation import get_token
    from circuitry.core.prompt import RetryPolicyDef
    from circuitry.core.store import Store
    from circuitry.core.tool import ToolDefinition, ToolRuntime

    monkeypatch.setattr(get_token(), "sleep_or_raise", lambda s: None)
    plugin = _plugin(tmp_path, "pi", body="sys.exit(3)")
    monkeypatch.setattr("circuitry.plugins.factory.build_plugin", lambda **kw: plugin)

    defn = ToolDefinition(
        name="x",
        provider="agent",
        params={"prompt": "x", "cwd": str(workdir), "session": "earlier-id"},
        retries=RetryPolicyDef(max_attempts=3, backoff_ms=10),
        on_error="continue",
    )
    store = Store({})
    ToolRuntime(defn).execute(store=store, ctx={})

    meta = store.state["x"]["meta"]
    assert meta["error"] is not None
    assert "session earlier-id can be resumed with params['session']" in meta["error"]
    assert meta["raw"]["session_id"] == "earlier-id"
    assert meta["retries_used"] == 2
    assert store.state["x"]["value"] is None  # on_error: continue


def test_on_error_fail_still_raises_for_a_turn_failure_with_context(
    tmp_path: Path, workdir: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    from circuitry.core.cancellation import get_token
    from circuitry.core.store import Store
    from circuitry.core.tool import ToolDefinition, ToolRuntime

    monkeypatch.setattr(get_token(), "sleep_or_raise", lambda s: None)
    plugin = _plugin(tmp_path, "pi", body="sys.exit(3)")
    monkeypatch.setattr("circuitry.plugins.factory.build_plugin", lambda **kw: plugin)

    defn = ToolDefinition(
        name="x",
        provider="agent",
        params={"prompt": "x", "cwd": str(workdir), "session": "earlier-id"},
    )
    store = Store({})
    with pytest.raises(RuntimeError, match="can be resumed"):
        ToolRuntime(defn).execute(store=store, ctx={})
    assert store.state["x"]["meta"]["raw"]["session_id"] == "earlier-id"


def test_a_timed_out_turn_through_toolruntime_carries_timed_out_in_meta_raw(
    tmp_path: Path, workdir: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """A repair turn that times out ends the effect as ``ok=False`` the
    same way through ``ToolRuntime`` as at the plugin level (#391):
    ``meta.raw`` carries ``timed_out``, and ``ToolRuntime``'s own failure
    handling (``meta.error``, the ``on_error`` branch) applies exactly as
    for any other tool failure."""
    from circuitry.core.store import Store
    from circuitry.core.tool import ToolDefinition, ToolRuntime

    plugin = _plugin(tmp_path, "pi")
    monkeypatch.setattr("circuitry.plugins.factory.build_plugin", lambda **kw: plugin)

    defn = ToolDefinition(
        name="x",
        provider="agent",
        params={
            "prompt": "do it",
            "cwd": str(workdir),
            "env": _env(tmp_path, workdir, FAKE_HANG_ON_RESUME="1"),
            "result_file": "result.json",
        },
        timeout_ms=4000,
        on_error="continue",
    )
    store = Store({})
    ToolRuntime(defn).execute(store=store, ctx={})

    meta = store.state["x"]["meta"]
    assert meta["raw"]["timed_out"] is True
    assert meta["raw"]["session_id"] == "sess-abc"
    assert meta["error"] is not None
    assert store.state["x"]["value"] is None


def test_run_exit_status_is_unaffected_by_a_turn_failure_with_context(
    tmp_path: Path, workdir: Path
) -> None:
    """The run's own exit status (``RunResult.ok``) for an agent effect that
    fails after the session has an id is the same ``ok=False`` any other
    tool failure gives — #391 carves out no special case (default
    ``on_error: fail``)."""
    import yaml

    from circuitry.cli.config import CircuitryConfig
    from circuitry.cli.runtime_shim import RunRequest, run

    bin_dir = tmp_path / "bin"
    bin_dir.mkdir()
    fake_pi = write_fake_cli(bin_dir, "pi", body="sys.exit(3)")
    orch_path = tmp_path / "orch.yml"
    orch_path.write_text(
        yaml.safe_dump(
            {
                "effects": [
                    {
                        "type": "tool",
                        "name": "x",
                        "provider": "agent",
                        "timeout_ms": 30000,
                        "params": {
                            "prompt": "x",
                            "cwd": str(workdir),
                            "session": "earlier-id",
                        },
                    }
                ]
            }
        ),
        encoding="utf-8",
    )

    result = run(
        RunRequest(
            orchestration_path=orch_path,
            state_path=None,
            out_path=None,
            dry_run=False,
            validate_only=False,
            initial_state={},
            adapter=None,
            config=CircuitryConfig(
                runtime={"plugins": {"agent": {"pi": {"binary": str(fake_pi)}}}}
            ),
            skip_preflight=True,
        )
    )
    assert result.ok is False
    assert result.error is not None
    assert "session earlier-id can be resumed with params['session']" in result.error


# ---------- params, config, preflight, capabilities ----------


@pytest.mark.parametrize(
    ("params", "errors"),
    [
        ({}, []),
        ({"result_schema": None}, []),
        ({"result_schema": {"type": "object"}}, ["params.result_schema needs params.result_file"]),
        (
            {"result_file": "r.json", "result_schema": "nope"},
            ["params.result_schema must be a JSON Schema object"],
        ),
        (
            {"result_file": "r.json", "result_schema": {"type": 5}},
            ["params.result_schema is not a valid JSON Schema"],
        ),
        ({"result_file": "r.json", "result_schema": {"type": "object"}}, []),
    ],
)
def test_static_param_errors_checks_result_schema(
    params: dict[str, Any], errors: list[str]
) -> None:
    found = static_param_errors(params)
    if not errors:
        assert found == []
    else:
        assert len(found) == 1
        assert errors[0] in found[0]


@pytest.mark.parametrize(
    ("params", "message"),
    [
        ({}, "requires params\\['prompt'\\]"),
        ({"prompt": "x", "engine": "codex"}, "unknown engine 'codex'"),
        ({"prompt": "x", "engine": "claude_code", "thinking": "high"}, "'pi' only"),
        ({"prompt": "x", "permission_mode": "plan"}, "'claude_code' only"),
        ({"prompt": "x", "result_schema": {"type": "object"}}, "needs params\\['result_file'\\]"),
        ({"prompt": "x", "result_file": "r.json", "result_schema": {"type": 5}}, "not a valid JSON Schema"),
        ({"prompt": "x", "tools": "read,write"}, "'tools'\\] must be a list of strings"),
        ({"prompt": "x", "cwd": "/no/such/dir/anywhere"}, "is not a directory"),
        ({"prompt": "x", "env": {"OTHER": None}}, "is null; unset_env removes"),
        ({"prompt": "x", "trust_project_settings": True}, "'claude_code' only"),
        ({"prompt": "x", "engine": "claude_code", "trust_project_settings": "yes"}, "must be true or false"),
        ({"prompt": "x", "engine": "claude_code", "trust_project_settings": "none"}, "must be true or false"),
        ({"prompt": "x", "tools": []}, "'tools'\\] is empty"),
        ({"prompt": "x", "engine": "claude_code", "tools": []}, "'tools'\\] is empty"),
        ({"prompt": "x", "tools": ["read", " "]}, "'tools'\\]\\[1\\] is blank"),
        ({"prompt": "x", "engine": "claude_code", "tools": ["Read", ""]}, "'tools'\\]\\[1\\] is blank"),
        ({"prompt": "x", "exclude_tools": ["read", ""]}, "'exclude_tools'\\]\\[1\\] is blank"),
        ({"prompt": "x", "engine": "claude_code", "exclude_tools": [" "]}, "'exclude_tools'\\]\\[0\\] is blank"),
    ],
)
def test_invalid_params_are_rejected_before_the_cli_runs(
    tmp_path: Path, params: dict[str, Any], message: str
) -> None:
    plugin = _plugin(tmp_path, "pi")
    with pytest.raises(ValueError, match=message):
        log = {"FAKE_AGENT_LOG": str(tmp_path / "calls.jsonl")}
        plugin.execute(params={**params, "env": {**log, **params.get("env", {})}})
    assert _calls(tmp_path) == []


def test_result_file_that_is_a_directory_is_rejected_before_the_cli_runs(
    tmp_path: Path, workdir: Path
) -> None:
    (workdir / "result.json").mkdir()
    plugin = _plugin(tmp_path, "pi")
    with pytest.raises(ValueError, match=r"agent: result_file .* could not be cleared"):
        plugin.execute(
            params={"prompt": "x", "cwd": str(workdir), "env": _env(tmp_path, workdir),
                    "result_file": "result.json"},
        )
    assert _calls(tmp_path) == []


def test_config_sets_the_default_engine_and_each_binary(tmp_path: Path) -> None:
    plugin = build_plugin(
        plugin_name="agent",
        runtime={"plugins": {"agent": {"engine": "claude_code", "claude_code": {"binary": "/x/claude"}}}},
    )
    assert isinstance(plugin, AgentPlugin)
    assert plugin.default_engine == "claude_code"
    assert plugin.binaries == {"claude_code": "/x/claude"}
    with pytest.raises(ValueError, match=r"runtime\.plugins\.agent\.engine"):
        make_plugin({"engine": "codex"})


def test_missing_configured_binary_names_the_setting(tmp_path: Path) -> None:
    plugin = AgentPlugin(binaries={"pi": str(tmp_path / "nope")})
    with pytest.raises(RuntimeError, match=r"runtime\.plugins\.agent\.pi\.binary"):
        plugin.execute(params={"prompt": "x", "cwd": str(tmp_path)})


def test_check_is_ok_when_one_engine_is_available(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setenv("PATH", str(tmp_path / "empty"))
    nothing = AgentPlugin().check()
    assert not nothing.ok
    assert nothing.missing == ["binary:pi", "binary:claude"]
    fake = write_fake_cli(tmp_path, "claude")
    one = AgentPlugin(binaries={"claude_code": str(fake)}).check()
    assert one.ok and one.missing == []
    assert one.message is not None and str(fake) in one.message


def test_agent_needs_shell_fs_write_and_network_consent() -> None:
    assert capabilities_of("agent") == frozenset({SHELL, FS_WRITE, NETWORK})


def test_tool_effect_lands_value_and_raw_in_state_without_the_transcript(
    tmp_path: Path, workdir: Path
) -> None:
    from unittest.mock import MagicMock

    from circuitry.core.compiler import compile_orchestration
    from circuitry.core.dynamic import DynamicRuntime
    from circuitry.core.store import Store

    fake = write_fake_cli(tmp_path, "pi", body=FAKE_AGENT_BODY)
    orch = {
        "effects": [
            {
                "type": "tool",
                "name": "delegate",
                "provider": "agent",
                "timeout_ms": 30000,
                "params": {
                    "prompt": "Task: {{input.task}}",
                    "cwd": str(workdir),
                    "env": _env(tmp_path, workdir, FAKE_RESULT_FIRST='{"summary": "s", "files": 3}'),
                    "result_file": "result.json",
                    "result_schema": SCHEMA,
                },
            }
        ]
    }
    store = Store(state={"input": {"task": "rename the module"}})
    DynamicRuntime(
        compile_orchestration(orch=orch),
        adapter=MagicMock(),
        model="test",
        runtime_config={"plugins": {"agent": {"pi": {"binary": str(fake)}}}},
    ).execute(store=store)
    node = store.state["prime"]["delegate"]
    assert node["meta"]["error"] is None
    assert node["value"] == {"summary": "s", "files": 3}
    assert node["meta"]["raw"]["session_id"] == "sess-abc"
    assert node["meta"]["raw"]["tool_calls"] == 1
    assert "Task: rename the module" in _calls(tmp_path)[0]["attachments"][0]
    assert "reply all done" not in json.dumps(store.state["prime"], default=str)
    entries = _transcript_entries(Path(node["meta"]["raw"]["transcript"]))
    assert any(e["type"] == "reply" and e["text"] == "all done" for e in entries)
