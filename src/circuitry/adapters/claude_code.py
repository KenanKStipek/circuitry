from __future__ import annotations

import tempfile
from dataclasses import dataclass, field
from typing import ClassVar

from ..agent_cli import (
    DEFAULT_UNSET_ENV,
    TEXT_ONLY_ENV,
    child_env,
    claude_command,
    claude_stream_delta,
    parse_claude_output,
    run_agent_cli,
)
from ..preflight import CheckResult
from ..reply_limit import ReplyLimit, reply_limit
from ._agent_cli import agent_cli_call_errors, check_binary, generate_result
from .base import GenerateOptions, GenerateProgress, GenerateResult


@dataclass(frozen=True)
class ClaudeCodeAdapter:
    """One completion through the Claude Code CLI (``claude``) and its own login.

    Runs ``claude -p --no-session-persistence --tools ""
    --disable-slash-commands --strict-mcp-config`` with the prompt on stdin, in
    a fresh temporary directory so no project's ``CLAUDE.md`` is picked up. The
    prompt is only text: an ``@path`` in it attaches no file
    (:data:`~circuitry.agent_cli.TEXT_ONLY_ENV`; ``runtime.adapters.
    claude_code.env`` wins over it). A JSON prompt with a ``schema`` adds
    ``--json-schema`` and takes Claude Code's ``structured_output`` as the
    answer (a schema whose top level is not an object is wrapped, see
    ``agent_cli.claude_json_schema``). Tokens and cost come from Claude
    Code's result. Generation options Claude Code has no flag for are
    ignored, with a warning.

    ``streams`` (default ``True``, ``runtime.adapters.claude_code.
    stream: false`` to turn off) picks the output format
    (:func:`~circuitry.agent_cli.claude_command`'s own ``stream`` argument):
    streaming runs ``--output-format stream-json --verbose
    --include-partial-messages``, printing text and thinking deltas as the
    model replies (#856); off keeps today's single-object
    ``--output-format json``. The result is parsed from the same terminal
    event either way (:func:`~circuitry.agent_cli.parse_claude_output`).
    """

    #: Claude Code's own stream events tell a thinking delta from a text
    #: one (#856) — read by ``core.prompt``'s live-attempt publisher the
    #: same way it reads ``streams``.
    distinguishes_thinking: ClassVar[bool] = True

    name: str = "claude_code"
    binary: str = "claude"
    default_model: str = ""
    streams: bool = True
    unset_env: tuple[str, ...] = DEFAULT_UNSET_ENV
    extra_args: tuple[str, ...] = ()
    # Values may be credentials-adjacent: never in the repr.
    env: tuple[tuple[str, str], ...] = field(default=(), repr=False)

    def reply_limit(self, timeout_seconds: int | None) -> ReplyLimit:
        """See :func:`~circuitry.adapters.base.adapter_reply_limit`."""
        return reply_limit(
            self.name, timeout_seconds, streamed=self.streams, agent_cli=True
        )

    def generate(
        self,
        *,
        model: str,
        prompt: str,
        timeout_seconds: int | None = None,
        options: GenerateOptions | None = None,
    ) -> GenerateResult:
        json_schema = options.json_schema if options is not None else None
        on_progress = options.on_progress if options is not None else None
        streaming = self.streams and on_progress is not None
        cmd = claude_command(
            binary=self.binary,
            model=model or self.default_model,
            json_schema=json_schema,
            extra_args=self.extra_args,
            stream=self.streams,
        )

        def _on_line(line: str) -> None:
            if not streaming:
                return
            delta = claude_stream_delta(line, has_schema=json_schema is not None)
            if delta is None:
                return
            assert on_progress is not None
            on_progress(
                GenerateProgress(
                    delta_chars=len(delta.text),
                    delta_count=1,
                    delta_text=delta.text,
                    kind=delta.kind,
                )
            )

        with tempfile.TemporaryDirectory(prefix="circuitry-claude-") as workdir:
            with agent_cli_call_errors():
                proc = run_agent_cli(
                    cmd,
                    env=child_env(self.unset_env, env={**TEXT_ONLY_ENV, **dict(self.env)}),
                    timeout_seconds=self.reply_limit(timeout_seconds),
                    input=prompt,
                    cwd=workdir,
                    on_line=_on_line if self.streams else None,
                )
                result = parse_claude_output(proc, json_schema=json_schema, stream=self.streams)
        return generate_result(self.name, result, options)

    def check(self) -> CheckResult:
        return check_binary(self.name, self.binary)
