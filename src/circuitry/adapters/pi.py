from __future__ import annotations

import os
import tempfile
from dataclasses import dataclass, field
from typing import ClassVar

from ..agent_cli import (
    DEFAULT_UNSET_ENV,
    TEXT_ONLY_ENV,
    child_env,
    parse_pi_output,
    pi_command,
    pi_model_has_thinking,
    pi_stream_delta,
    run_agent_cli,
)
from ..preflight import CheckResult
from ..reply_limit import ReplyLimit, reply_limit
from ._agent_cli import agent_cli_call_errors, check_binary, generate_result
from .base import GenerateOptions, GenerateProgress, GenerateResult


@dataclass(frozen=True)
class PiAdapter:
    """One completion through the ``pi`` coding-agent CLI and its own login.

    Runs ``pi -p --mode json --no-session --no-tools --no-approve`` with the
    prompt in a temporary file attached as ``@<file>`` (pi reads no prompt
    from stdin), in a fresh temporary directory so no project's context
    files are picked up. ``model`` is pi's ``provider/id``; ``thinking`` its
    thinking level, for a model that doesn't name one itself
    (``provider/id:low``). Generation options pi has no flag for are ignored, with
    a warning.

    ``pi --mode json`` already prints one event per line, text and thinking
    deltas among them, whether or not anyone reads them (#856): the argv
    never changes. ``streams`` (default ``True``, ``runtime.adapters.pi.
    stream: false`` to turn off) decides only whether this adapter *reads*
    them as they arrive and reports them through ``GenerateOptions.
    on_progress`` — the result is parsed from the complete output exactly
    the same either way (:func:`~circuitry.agent_cli.parse_pi_output`
    already fails the call when the stream never reaches its own
    ``message_end``, streamed or not).
    """

    #: pi's own ``message_update`` events tell a thinking delta from a text
    #: one (#856) — read by ``core.prompt``'s live-attempt publisher the
    #: same way it reads ``streams``.
    distinguishes_thinking: ClassVar[bool] = True

    name: str = "pi"
    binary: str = "pi"
    default_model: str = ""
    thinking: str = ""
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
        on_progress = options.on_progress if options is not None else None
        streaming = self.streams and on_progress is not None

        def _on_line(line: str) -> None:
            if not streaming:
                return
            delta = pi_stream_delta(line)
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

        model = model or self.default_model
        with tempfile.TemporaryDirectory(prefix="circuitry-pi-") as workdir:
            prompt_file = os.path.join(workdir, "prompt.md")
            with open(prompt_file, "w", encoding="utf-8") as handle:
                handle.write(prompt)
            cmd = pi_command(
                binary=self.binary,
                prompt_file=prompt_file,
                model=model,
                # pi takes ``--thinking`` before the level behind a name, but
                # whoever wrote that one meant this model.
                thinking="" if pi_model_has_thinking(model) else self.thinking,
                extra_args=self.extra_args,
            )
            with agent_cli_call_errors():
                proc = run_agent_cli(
                    cmd,
                    env=child_env(self.unset_env, env={**TEXT_ONLY_ENV, **dict(self.env)}),
                    timeout_seconds=self.reply_limit(timeout_seconds),
                    cwd=workdir,
                    on_line=_on_line if self.streams else None,
                )
                result = parse_pi_output(proc)
        return generate_result(self.name, result, options)

    def check(self) -> CheckResult:
        return check_binary(self.name, self.binary)
