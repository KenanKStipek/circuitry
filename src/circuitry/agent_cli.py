"""Run a coding-agent CLI (pi or Claude Code) headlessly, through its own login.

Shared by the ``pi`` and ``claude_code`` adapters (#366) and the ``agent``
tool. One call is four steps, each its own function so a caller can vary
the command without re-implementing the rest:

1. :func:`child_env` — the environment for the child: the caller's, minus
   the variables that make a CLI think it runs inside a parent session
   (:data:`PARENT_SESSION_ENV`, always removed) and minus ``unset_env``
   (by default :data:`DEFAULT_UNSET_ENV`, so the CLI uses its own login
   rather than an API key that happens to be exported), then plus the
   variables an adapter alias sets in ``env``.
2. :func:`pi_command` / :func:`claude_command` — the argv for one headless
   call. Tools are off and nothing is saved unless the caller asks.
3. :func:`run_agent_cli` — runs the command in its own process group,
   tracked by the run's cancellation token (``core.cancellation``), so a
   timeout or a cancelled run kills the CLI and everything it started.
4. :func:`parse_pi_output` / :func:`parse_claude_output` — the CLI's JSON
   output as an :class:`AgentCliResult`, or an :class:`AgentCliError`
   carrying the CLI's own message (an auth failure, a CLI too old for the
   requested model, ...).

Every failure is an :class:`AgentCliError`; a timeout is the subclass
:class:`AgentCliTimeout`. A cancelled run raises
``core.cancellation.RunCancelledBySignal`` unchanged.
"""

from __future__ import annotations

import json
import os
import re
import subprocess
from collections.abc import Callable, Mapping, Sequence
from dataclasses import dataclass
from typing import Any, Literal

from .core.cancellation import (
    OutputNotHandedOver,
    OutputSilent,
    SilenceLimit,
    get_token,
    run_tracked,
)
from .line_split import split_json_lines
from .reply_limit import ReplyLimit

#: Variables a parent pi or Claude Code session exports to its children.
#: A CLI that inherits them acts as part of that session, so they are
#: always removed from the child's environment.
PARENT_SESSION_ENV: tuple[str, ...] = (
    "PI_SESSION_ID",
    "PI_SESSION_FILE",
    "PI_PANE_ARGS",
    "PI_CODING_AGENT",
    "PI_MODEL",
    "PI_PROVIDER",
    "PI_REASONING_LEVEL",
    "CLAUDECODE",
    "CLAUDE_CODE_ENTRYPOINT",
)

#: The default ``unset_env``: API credentials that would make the CLI bill
#: a key instead of using its own login.
DEFAULT_UNSET_ENV: tuple[str, ...] = ("ANTHROPIC_API_KEY", "ANTHROPIC_AUTH_TOKEN")

#: The message argument sent with pi's ``@<prompt-file>`` attachment. pi does
#: not read a prompt from stdin, and a long prompt does not belong in argv.
PI_ATTACHED_PROMPT_INSTRUCTION = (
    "The attached file is the prompt. Reply to it as if its contents had been sent as this message."
)

#: The property a non-object schema is wrapped in for Claude Code's
#: ``--json-schema`` (see :func:`claude_json_schema`).
CLAUDE_SCHEMA_VALUE_KEY = "value"

#: Top-level schema keywords that stay at the root when a schema is wrapped,
#: so a ``#/$defs/...`` reference still resolves.
_SCHEMA_ROOT_KEYWORDS = ("$defs", "definitions")

#: How much of a failed CLI's stderr an error message carries.
_STDERR_TAIL_CHARS = 2000

#: pi stop reasons that mean the call failed.
_PI_ERROR_STOP_REASONS = frozenset({"error", "aborted"})

#: pi prints many ``message_update`` delta lines; this is a plain prefix
#: check, cheaper than a full ``json.loads`` on every one of them, and safe
#: because pi's own lines always put ``"type"`` first. The single source
#: for this knowledge (#856): ``agent_live.py``'s own ``LiveTracker`` uses
#: it unparsed, to skip a ``message_update`` line before ever calling
#: ``json.loads`` on it; :func:`pi_stream_delta` below uses it to decide
#: whether a line is worth parsing at all.
PI_MESSAGE_UPDATE_RE = re.compile(r'^\{\s*"type"\s*:\s*"message_update"')

#: Claude Code's own ``--include-partial-messages`` wraps each raw
#: Anthropic Messages API SSE event in a ``stream_event`` line; the same
#: cheap prefix check as :data:`PI_MESSAGE_UPDATE_RE`, for the same reason.
CLAUDE_STREAM_EVENT_RE = re.compile(r'^\{\s*"type"\s*:\s*"stream_event"')


class AgentCliError(RuntimeError):
    """A coding-agent CLI call failed; the message names the CLI and carries
    its own error text when it gave one."""


class AgentCliTimeout(AgentCliError):
    """The CLI did not finish within its timeout; its process group was killed."""


@dataclass(frozen=True)
class AgentCliResult:
    """One CLI call's answer.

    ``text`` is the final assistant text (for Claude Code with a JSON schema,
    ``structured_output`` serialized as JSON). ``tokens_sent`` counts every
    input token the model processed, cache reads and writes included;
    ``tokens_received`` the output tokens. Both are summed over every model
    turn the call made and are ``None`` when the CLI reported no usage.
    ``cost_usd`` is the CLI's own cost figure, ``None`` when it gave none.
    ``finish_reason`` is the CLI's stop reason. ``raw`` keeps the parsed
    output: Claude Code's result object, or pi's events under ``"events"``.
    """

    text: str
    raw: dict[str, Any]
    session_id: str | None = None
    tokens_sent: int | None = None
    tokens_received: int | None = None
    #: Cache reads/writes summed over every model turn, each set only when
    #: at least one turn's usage reported that field -- ``None`` otherwise.
    #: Already folded into ``tokens_sent`` above; these are the separate
    #: breakdown (#627).
    tokens_cached_in: int | None = None
    tokens_cache_write: int | None = None
    cost_usd: float | None = None
    finish_reason: str | None = None
    structured_output: Any = None


@dataclass(frozen=True)
class AgentCliDelta:
    """One streamed delta read from a coding-agent CLI's own event line
    (#856): ``kind`` tells a reply-text delta from a thinking delta;
    ``text`` is the characters this delta added. Never carries anything
    beyond that one piece of text — no tool arguments, no ids.
    """

    kind: Literal["text", "thinking"]
    text: str


def pi_stream_delta(line: str) -> AgentCliDelta | None:
    """One delta from a line of ``pi --mode json``'s event stream, or
    ``None`` for a line that isn't a ``message_update`` delta, or is one
    this doesn't recognise (#856).

    pi's own ``message_update`` event is its ``usage`` plus one
    ``assistantMessageEvent`` (pi's own ``AgentEvent``/``
    AssistantMessageEvent`` union — not the Anthropic Messages API's own
    SSE shape, which only ``claude_stream_delta`` below reads). The kinds
    this reads are ``text_delta``/``thinking_delta``, each with its own
    ``delta`` as a plain string; every other kind — ``start``,
    ``thinking_start``/``thinking_end``, ``text_start``/``text_end`` (whose
    own ``content`` repeats what the deltas already carried), a tool
    call's own ``toolcall_start``/``toolcall_delta``/``toolcall_end``
    (never reply text), ``done``, ``error`` — gives no delta.
    """
    if not PI_MESSAGE_UPDATE_RE.match(line):
        return None
    try:
        event = json.loads(line)
    except json.JSONDecodeError:
        return None
    if not isinstance(event, dict):
        return None
    assistant_event = event.get("assistantMessageEvent")
    if not isinstance(assistant_event, dict):
        return None
    kind = assistant_event.get("type")
    delta = assistant_event.get("delta")
    if not isinstance(delta, str):
        return None
    if kind == "text_delta":
        return AgentCliDelta(kind="text", text=delta)
    if kind == "thinking_delta":
        return AgentCliDelta(kind="thinking", text=delta)
    return None


def claude_stream_delta(line: str, *, has_schema: bool = False) -> AgentCliDelta | None:
    """One delta from a line of ``claude --output-format stream-json
    --include-partial-messages``'s event stream, or ``None`` for a line
    that isn't one, or is one this doesn't recognise (#856).

    ``--include-partial-messages`` wraps each raw Anthropic Messages API
    SSE event in ``{"type": "stream_event", "event": {...}, ...}``
    (``parent_tool_use_id``/``uuid``/``session_id`` alongside it, ignored);
    this reads only its ``content_block_delta`` events, whose own
    ``delta.type`` is ``text_delta``/``thinking_delta`` with a string
    ``text``/``thinking`` — a ``signature_delta`` gives no delta, the
    same as any other ``delta.type``.

    ``has_schema`` -- whether this call itself passed ``--json-schema``
    (``claude_command``'s own argument, never a property of the CLI's
    output alone) -- also reads ``input_json_delta``'s own
    ``partial_json`` as a text delta: with a schema, Claude Code makes
    the model answer by calling a structured-output tool instead of
    ever writing a ``text_delta`` for the answer itself, so that tool
    call's own streamed arguments *are* the reply (issue #856). Without
    a schema this still gives no delta, exactly as before -- a real
    tool call's own arguments are never reply text.
    """
    if not CLAUDE_STREAM_EVENT_RE.match(line):
        return None
    try:
        event = json.loads(line)
    except json.JSONDecodeError:
        return None
    if not isinstance(event, dict) or event.get("type") != "stream_event":
        return None
    inner = event.get("event")
    if not isinstance(inner, dict) or inner.get("type") != "content_block_delta":
        return None
    return _delta_from_sse_shape(inner.get("delta"), has_schema=has_schema)


def _delta_from_sse_shape(delta: Any, *, has_schema: bool = False) -> AgentCliDelta | None:
    """An :class:`AgentCliDelta` from an Anthropic Messages API SSE
    ``content_block_delta``'s own ``delta`` object (``text_delta``/
    ``thinking_delta``, plus ``input_json_delta`` when ``has_schema``),
    or ``None`` for anything else — :func:`claude_stream_delta`'s own
    helper (pi's event shape is unrelated to this one; see
    :func:`pi_stream_delta`).
    """
    if not isinstance(delta, dict):
        return None
    dtype = delta.get("type")
    if dtype == "text_delta" and isinstance(delta.get("text"), str):
        return AgentCliDelta(kind="text", text=delta["text"])
    if dtype == "thinking_delta" and isinstance(delta.get("thinking"), str):
        return AgentCliDelta(kind="thinking", text=delta["thinking"])
    if has_schema and dtype == "input_json_delta" and isinstance(delta.get("partial_json"), str):
        return AgentCliDelta(kind="text", text=delta["partial_json"])
    return None


#: Set for a one-completion call. Claude Code otherwise reads a file that the
#: prompt mentions as ``@path`` and attaches it, even with every tool off and
#: whoever wrote that text (#1004). ``pi`` hands it to a Claude Code it runs.
TEXT_ONLY_ENV: Mapping[str, str] = {"CLAUDE_CODE_DISABLE_ATTACHMENTS": "1"}


def child_env(
    unset_env: Sequence[str] = DEFAULT_UNSET_ENV,
    *,
    base: Mapping[str, str] | None = None,
    env: Mapping[str, str] | None = None,
) -> dict[str, str]:
    """``base`` (default ``os.environ``) without :data:`PARENT_SESSION_ENV`
    and without ``unset_env``, then with ``env`` applied last (so a variable
    in both ``unset_env`` and ``env`` gets the ``env`` value); every other
    variable is kept."""
    removed = set(PARENT_SESSION_ENV) | set(unset_env)
    source = os.environ if base is None else base
    result = {key: value for key, value in source.items() if key not in removed}
    result.update(env or {})
    return result


#: pi's thinking levels, as its ``--thinking`` takes them.
PI_THINKING_LEVELS: tuple[str, ...] = ("off", "minimal", "low", "medium", "high", "xhigh", "max")


def pi_model_has_thinking(model: Any) -> bool:
    """Whether *model* ends in a thinking level, as in ``provider/id:low``."""
    if not isinstance(model, str):
        return False
    name, _, level = model.rpartition(":")
    return bool(name) and level in PI_THINKING_LEVELS


def pi_command(
    *,
    binary: str,
    prompt_file: str,
    model: str = "",
    thinking: str = "",
    tools: bool = False,
    session_id: str | None = None,
    persist_session: bool = False,
    extra_args: Sequence[str] = (),
    instruction: str = PI_ATTACHED_PROMPT_INSTRUCTION,
) -> list[str]:
    """argv for ``pi -p --mode json``, with the prompt attached as ``@prompt_file``.

    ``model`` is pi's ``provider/id`` and ``thinking`` its level; either is
    left to pi's own default when empty. ``tools=False`` adds ``--no-tools``.
    ``session_id`` resumes that session (``--session``); without one,
    ``persist_session=False`` adds ``--no-session``. ``--no-approve`` is
    always passed, so a project-local pi config never gets trusted.
    ``extra_args`` go before the attachment.
    """
    cmd = [binary, "-p", "--mode", "json", "--no-approve"]
    if not tools:
        cmd.append("--no-tools")
    if session_id:
        cmd += ["--session", session_id]
    elif not persist_session:
        cmd.append("--no-session")
    if model:
        cmd += ["--model", model]
    if thinking:
        cmd += ["--thinking", thinking]
    cmd += list(extra_args)
    cmd += [f"@{prompt_file}", instruction]
    return cmd


def claude_command(
    *,
    binary: str,
    model: str = "",
    json_schema: Mapping[str, Any] | None = None,
    tools: bool = False,
    session_id: str | None = None,
    persist_session: bool = False,
    extra_args: Sequence[str] = (),
    strict_mcp: bool = True,
    stream: bool = True,
) -> list[str]:
    """argv for ``claude -p``; the prompt goes on stdin.

    ``stream=True`` (the default) runs ``--output-format stream-json
    --verbose --include-partial-messages``, which prints one JSON event
    per line as the model replies, text and thinking deltas among them
    (#856), plus the same terminal result object ``stream=False``'s
    ``--output-format json`` prints as its one and only line —
    :func:`parse_claude_output` reads that terminal event either way, so
    the two never disagree on the answer. ``--verbose`` is required by
    ``stream-json`` in non-interactive mode.

    ``model`` is left to Claude Code's default when empty. ``json_schema``
    adds ``--json-schema`` as :func:`claude_json_schema` sends it (the answer
    then arrives as ``structured_output``; pass the same schema to
    :func:`parse_claude_output`). ``tools=False`` adds ``--tools ""``, which
    turns off only Claude Code's built-in tools, and
    ``--disable-slash-commands``, so that a prompt that starts with ``/``
    runs no skill or command of the user's. ``strict_mcp=True`` adds
    ``--strict-mcp-config``: with no ``--mcp-config`` no MCP server starts,
    neither the user's nor a project ``.mcp.json``. ``session_id`` resumes
    that session (``--resume``); without one, ``persist_session=False`` adds
    ``--no-session-persistence``. ``extra_args`` go last.
    """
    if stream:
        cmd = [
            binary,
            "-p",
            "--output-format",
            "stream-json",
            "--verbose",
            "--include-partial-messages",
        ]
    else:
        cmd = [binary, "-p", "--output-format", "json"]
    if not tools:
        cmd += ["--tools", "", "--disable-slash-commands"]
    if strict_mcp:
        cmd.append("--strict-mcp-config")
    if session_id:
        cmd += ["--resume", session_id]
    elif not persist_session:
        cmd.append("--no-session-persistence")
    if model:
        cmd += ["--model", model]
    if json_schema is not None:
        cmd += ["--json-schema", json.dumps(claude_json_schema(json_schema))]
    cmd += list(extra_args)
    return cmd


def claude_wraps_schema(schema: Mapping[str, Any]) -> bool:
    """Whether :func:`claude_json_schema` wraps ``schema``: its top-level
    ``type`` is not ``"object"``."""
    return schema.get("type") != "object"


def claude_json_schema(schema: Mapping[str, Any]) -> dict[str, Any]:
    """The schema to send as Claude Code's ``--json-schema``.

    Claude Code sends it as a tool's input schema, which the API rejects
    unless its top-level ``type`` is ``"object"``. An object schema is sent
    unchanged; any other is wrapped as the one required property
    :data:`CLAUDE_SCHEMA_VALUE_KEY` of an object, and
    :func:`parse_claude_output` unwraps the answer again. ``$defs`` and
    ``definitions`` move to the wrapper so ``#/...`` references still resolve.
    """
    if not claude_wraps_schema(schema):
        return dict(schema)
    inner = {key: value for key, value in schema.items() if key not in _SCHEMA_ROOT_KEYWORDS}
    wrapper: dict[str, Any] = {
        "type": "object",
        "properties": {CLAUDE_SCHEMA_VALUE_KEY: inner},
        "required": [CLAUDE_SCHEMA_VALUE_KEY],
        "additionalProperties": False,
    }
    for key in _SCHEMA_ROOT_KEYWORDS:
        if key in schema:
            wrapper[key] = schema[key]
    return wrapper


def run_agent_cli(
    cmd: Sequence[str],
    *,
    env: Mapping[str, str],
    timeout_seconds: float | ReplyLimit,
    input: str = "",
    cwd: str | None = None,
    on_line: Callable[[str], None] | None = None,
) -> subprocess.CompletedProcess[str]:
    """Run ``cmd`` to completion in its own process group and return it,
    whatever its exit code.

    ``input`` is written to stdin, which is then closed. Tracked by
    ``core.cancellation``: a cancelled run kills the whole process group and
    raises ``RunCancelledBySignal``. Raises :class:`AgentCliTimeout` after
    ``timeout_seconds`` (the group is killed first; when the binary had
    exited by then and only its output was still being handed to
    ``on_line``, nothing is killed, and whatever the binary left running
    is left as after any other exit) and :class:`AgentCliError` when the
    binary cannot be started.

    ``on_line``, when given, sees each line of stdout as it arrives (#636) --
    see :func:`circuitry.core.cancellation.run_tracked`.

    A :class:`ReplyLimit` as ``timeout_seconds`` is for a call to a model
    (the ``pi`` and ``claude_code`` adapters): the error says in its words
    which limit it was. One without ``whole`` seconds needs ``on_line``.
    """
    name = os.path.basename(cmd[0])
    limit, seconds = (
        (timeout_seconds, timeout_seconds.whole)
        if isinstance(timeout_seconds, ReplyLimit)
        else (None, timeout_seconds)
    )
    silence = (
        SilenceLimit(limit.first_byte, limit.silence)
        if limit is not None and limit.whole is None
        else None
    )
    try:
        proc = run_tracked(
            cmd,
            input=input,
            timeout=seconds,
            cwd=cwd,
            env=dict(env),
            new_session=True,
            on_line=on_line,
            silence=silence,
        )
    except OutputNotHandedOver as exc:
        raise AgentCliTimeout(
            f"{name} exited, but its output was still being read after {seconds:g}s."
        ) from exc
    except subprocess.TimeoutExpired as exc:
        if limit is not None:
            words = (
                limit.silence_words(before_first_byte=exc.before_first_byte)
                if isinstance(exc, OutputSilent)
                else limit.whole_words()
            )
            raise AgentCliTimeout(
                f"{name} was stopped with everything it started: {words}"
            ) from exc
        raise AgentCliTimeout(
            f"{name} did not finish within {seconds:g}s; it was stopped "
            "with everything it started."
        ) from exc
    except OSError as exc:
        raise AgentCliError(f"{name} could not be started ({cmd[0]}): {exc}") from exc
    # A cancellation that killed the group mid-call ends the call here, not
    # as a CLI failure.
    get_token().check()
    return proc


def parse_pi_output(proc: subprocess.CompletedProcess[str]) -> AgentCliResult:
    """Read ``pi --mode json``'s event stream (one JSON object per line).

    The answer is the last assistant message's text. A last assistant
    message that stopped with ``error`` (or ``aborted``) raises
    :class:`AgentCliError` with pi's ``errorMessage``, or the message's own
    text when pi gave none (an auth failure arrives as text). Usage and
    cost are summed over every assistant message.
    """
    events: list[dict[str, Any]] = []
    for line in split_json_lines(proc.stdout or ""):
        if not line.strip():
            continue
        try:
            event = json.loads(line)
        except json.JSONDecodeError:
            continue
        if isinstance(event, dict):
            events.append(event)

    session_id: str | None = None
    last_message: dict[str, Any] | None = None
    usage_totals = _UsageTotals()
    for event in events:
        if event.get("type") == "session" and isinstance(event.get("id"), str):
            session_id = event["id"]
        message = event.get("message")
        if event.get("type") != "message_end" or not isinstance(message, dict):
            continue
        if message.get("role") != "assistant":
            continue
        last_message = message
        usage = message.get("usage")
        if isinstance(usage, dict):
            cost = usage.get("cost")
            usage_totals.add(
                sent=(usage.get("input"), usage.get("cacheRead"), usage.get("cacheWrite")),
                received=usage.get("output"),
                cost=cost.get("total") if isinstance(cost, dict) else cost,
                cache_read=usage.get("cacheRead"),
                cache_write=usage.get("cacheWrite"),
            )

    if last_message is None:
        raise AgentCliError(_no_answer_message("pi", proc))
    text = _pi_message_text(last_message)
    stop_reason = last_message.get("stopReason")
    if stop_reason in _PI_ERROR_STOP_REASONS:
        error_message = last_message.get("errorMessage")
        detail = error_message if isinstance(error_message, str) and error_message else text
        raise AgentCliError(f"pi failed ({stop_reason}): {detail or 'no message'}")
    if proc.returncode != 0:
        raise AgentCliError(_no_answer_message("pi", proc))
    return AgentCliResult(
        text=text,
        raw={"events": events},
        session_id=session_id,
        tokens_sent=usage_totals.sent,
        tokens_received=usage_totals.received,
        tokens_cached_in=usage_totals.cached_in,
        tokens_cache_write=usage_totals.cache_write,
        cost_usd=usage_totals.cost,
        finish_reason=stop_reason if isinstance(stop_reason, str) else None,
    )


def parse_claude_output(
    proc: subprocess.CompletedProcess[str],
    *,
    json_schema: Mapping[str, Any] | None = None,
    stream: bool = True,
) -> AgentCliResult:
    """Read ``claude``'s terminal result object — ``--output-format json``'s
    one and only line, or, with ``stream=True`` (:func:`claude_command`'s
    own default), ``stream-json``'s last line, the same object under a
    stream of progress events.

    ``is_error`` raises :class:`AgentCliError` carrying Claude Code's own
    ``result`` text (e.g. "... version 2.1.280 or newer is required"). With
    ``--json-schema``, the answer is ``structured_output`` and ``text`` is
    that value as JSON; ``json_schema`` is the schema given to
    :func:`claude_command`, so a wrapped answer is unwrapped. Otherwise
    ``text`` is the result text, stripped.

    ``stream=True`` requires the object it picks to be the stream's own
    terminal ``{"type": "result", ...}`` line (or the whole body, when it
    parses as one single JSON object outright) — a stream killed or ended
    before that line ever printed leaves only progress events behind, none
    of them a dict carrying ``"type": "result"``, so this finds none and
    the call fails exactly like one with no answer at all (#856). A line
    with no ``"type"`` key still counts: ``stream=False``'s own single-line
    reply never carries one.
    """
    raw = _last_json_object(proc.stdout or "", require_result_type=stream)
    if raw is None:
        raise AgentCliError(_no_answer_message("claude", proc))
    result_text = raw.get("result")
    text = result_text if isinstance(result_text, str) else ""
    if raw.get("is_error") is True:
        # Claude Code reports an API error as an error result whose subtype
        # is still "success", which says nothing.
        subtype = raw.get("subtype")
        shown = isinstance(subtype, str) and subtype not in ("", "success")
        label = f" ({subtype})" if shown else ""
        raise AgentCliError(f"claude failed{label}: {text or 'no message'}")
    if proc.returncode != 0:
        raise AgentCliError(_no_answer_message("claude", proc))

    structured = raw.get("structured_output")
    if structured is not None:
        if (
            json_schema is not None
            and claude_wraps_schema(json_schema)
            and isinstance(structured, dict)
            and CLAUDE_SCHEMA_VALUE_KEY in structured
        ):
            structured = structured[CLAUDE_SCHEMA_VALUE_KEY]
        text = json.dumps(structured)
    else:
        text = text.strip()
    usage = raw.get("usage")
    usage = usage if isinstance(usage, dict) else {}
    usage_totals = _UsageTotals()
    usage_totals.add(
        sent=(
            usage.get("input_tokens"),
            usage.get("cache_read_input_tokens"),
            usage.get("cache_creation_input_tokens"),
        ),
        received=usage.get("output_tokens"),
        cost=raw.get("total_cost_usd"),
        cache_read=usage.get("cache_read_input_tokens"),
        cache_write=usage.get("cache_creation_input_tokens"),
    )
    session_id = raw.get("session_id")
    stop_reason = raw.get("stop_reason")
    return AgentCliResult(
        text=text,
        raw=raw,
        session_id=session_id if isinstance(session_id, str) else None,
        tokens_sent=usage_totals.sent,
        tokens_received=usage_totals.received,
        tokens_cached_in=usage_totals.cached_in,
        tokens_cache_write=usage_totals.cache_write,
        cost_usd=usage_totals.cost,
        finish_reason=stop_reason if isinstance(stop_reason, str) else None,
        structured_output=structured,
    )


@dataclass
class _UsageTotals:
    """Token and cost sums; each stays ``None`` until a number arrives.

    ``cache_read``/``cache_write`` are summed separately from ``sent``
    (which already includes them) -- each set only when at least one
    turn's own usage reported that field.
    """

    sent: int | None = None
    received: int | None = None
    cost: float | None = None
    cached_in: int | None = None
    cache_write: int | None = None

    def add(
        self,
        *,
        sent: Sequence[Any],
        received: Any,
        cost: Any,
        cache_read: Any = None,
        cache_write: Any = None,
    ) -> None:
        for value in sent:
            if _is_number(value):
                self.sent = (self.sent or 0) + int(value)
        if _is_number(received):
            self.received = (self.received or 0) + int(received)
        if _is_number(cost):
            self.cost = (self.cost or 0.0) + float(cost)
        if _is_number(cache_read):
            self.cached_in = (self.cached_in or 0) + int(cache_read)
        if _is_number(cache_write):
            self.cache_write = (self.cache_write or 0) + int(cache_write)


def _is_number(value: Any) -> bool:
    return isinstance(value, (int, float)) and not isinstance(value, bool)


def _pi_message_text(message: dict[str, Any]) -> str:
    content = message.get("content")
    if isinstance(content, str):
        return content.strip()
    if not isinstance(content, list):
        return ""
    parts = [
        item["text"]
        for item in content
        if isinstance(item, dict) and item.get("type") == "text" and isinstance(item.get("text"), str)
    ]
    return "".join(parts).strip()


def _last_json_object(
    stdout: str, *, require_result_type: bool = False
) -> dict[str, Any] | None:
    """The whole of ``stdout`` as a JSON object, else its last line that is
    one — with ``require_result_type``, either way the object's own
    ``"type"`` must be absent or ``"result"`` (#856): a ``stream-json``
    line that isn't the terminal result always carries some other
    ``"type"`` (``system``, ``assistant``, ``stream_event``, ...), and a
    run that printed only one such object as its whole body (killed or
    ended before the result line) is rejected the same way -- never
    mistaking mid-stream progress, whole-body or line, for the answer.
    """
    try:
        whole = json.loads(stdout)
    except json.JSONDecodeError:
        whole = None
    if isinstance(whole, dict):
        if not require_result_type or whole.get("type") in (None, "result"):
            return whole
        return None
    for line in reversed(split_json_lines(stdout)):
        try:
            candidate = json.loads(line)
        except json.JSONDecodeError:
            continue
        if not isinstance(candidate, dict):
            continue
        if require_result_type and candidate.get("type") not in (None, "result"):
            continue
        return candidate
    return None


def _no_answer_message(name: str, proc: subprocess.CompletedProcess[str]) -> str:
    stderr = (proc.stderr or "").strip()
    if len(stderr) > _STDERR_TAIL_CHARS:
        stderr = "..." + stderr[-_STDERR_TAIL_CHARS:]
    detail = f": {stderr}" if stderr else ""
    return f"{name} exited with code {proc.returncode} without an answer{detail}"
