from __future__ import annotations

import json
import os
import shutil
from dataclasses import dataclass
from typing import Any, ClassVar

from ..curl_support import (
    curl_error_code,
    curl_failure_message,
    run_curl,
    run_curl_streaming,
)
from ..default_models import (
    DEFAULT_MODELS,
    built_in_default,
    unknown_default_model_hint,
)
from ..line_split import skipped_stream_lines_warning
from ..preflight import CheckResult
from ..reply_limit import ReplyLimit, reply_limit
from ._openai_compat import (
    StreamAssembly,
    chat_messages,
    parse_chat_response,
    parse_sse_stream,
    sampling_fields,
    stream_error_retry_info,
    usage_tokens,
)
from ._retry import AdapterCallError, classify_curl_exit
from ._temperature import without_refused_temperature
from .base import DETERMINISTIC_SEED, GenerateOptions, GenerateResult


@dataclass(frozen=True)
class OpenAIAdapter:
    """
    Adapter for OpenAI API.

    Authentication:
      Set OPENAI_API_KEY environment variable (recommended via .env file)

    Config options (in config.json under runtime.adapters.openai):
      - base_url: API base URL (defaults to https://api.openai.com/v1)
      - default_model: Default model if not specified (defaults to its entry in
        circuitry.default_models)
      - api_key_env: Name of the environment variable to read the key from
        (defaults to OPENAI_API_KEY)
    """

    accepts_images: ClassVar[bool] = True
    #: Every delta from this adapter's own stream (``reasoning_content``/
    #: ``reasoning``, where the server sends one) tells a thinking delta
    #: from a text one -- #868.
    distinguishes_thinking: ClassVar[bool] = True
    name: str = "openai"
    base_url: str = "https://api.openai.com/v1"
    default_model: str = DEFAULT_MODELS["openai"]
    api_key_env: str = "OPENAI_API_KEY"
    streams: bool = True

    def reply_limit(self, timeout_seconds: int | None) -> ReplyLimit:
        """See :func:`~circuitry.adapters.base.adapter_reply_limit`."""
        return reply_limit(self.name, timeout_seconds, streamed=self.streams)

    def generate(
        self,
        *,
        model: str,
        prompt: str,
        timeout_seconds: int | None = None,
        options: GenerateOptions | None = None,
    ) -> GenerateResult:
        options = options or GenerateOptions()
        asked_for = model
        model = model or self.default_model
        options, option_warnings = without_refused_temperature(self.name, model, options)
        api_key = os.environ.get(self.api_key_env, "")

        if not api_key:
            raise RuntimeError(
                f"OpenAI API key not found. Set {self.api_key_env} in the environment "
                "(recommended: ~/.config/circuitry/.env). Run `cof doctor` to verify."
            )

        url = f"{self.base_url.rstrip('/')}/chat/completions"

        payload: dict[str, Any] = {
            "model": model,
            "messages": chat_messages(prompt, options),
            # max_tokens is deprecated here and rejected by reasoning models.
            **sampling_fields(options, max_tokens_key="max_completion_tokens"),
        }
        if options.deterministic:
            payload.setdefault("seed", DETERMINISTIC_SEED)
        if self.streams:
            payload["stream"] = True
            payload["stream_options"] = {"include_usage": True}

        headers = {
            "Content-Type": "application/json",
            "Authorization": f"Bearer {api_key}",
        }
        assembly = StreamAssembly(options.on_progress) if self.streams else None
        limit = self.reply_limit(timeout_seconds)
        try:
            if self.streams:
                assert assembly is not None
                proc = run_curl_streaming(
                    url=url,
                    headers=headers,
                    data=json.dumps(payload),
                    limit=limit,
                    on_line=assembly.on_line,
                )
            else:
                proc = run_curl(
                    url=url,
                    headers=headers,
                    data=json.dumps(payload),
                    timeout_seconds=limit,
                )
        except FileNotFoundError as e:
            raise RuntimeError("curl is not installed or not on PATH") from e

        if proc.returncode != 0:
            # On the streaming path, a non-22 failure leaves whatever
            # OpenAI had already answered in `proc.stdout` -- only a
            # complete HTTP response (22) has a body worth reporting.
            stdout_for_message = proc.stdout if (proc.returncode == 22 or not self.streams) else ""
            retry_info = classify_curl_exit(proc.returncode, proc.stderr)
            raise AdapterCallError(
                curl_failure_message(
                    source="openai",
                    model=model,
                    url=url,
                    returncode=proc.returncode,
                    stdout=stdout_for_message,
                    stderr=proc.stderr,
                    hint=self._hint(asked_for, retry_info.status, stdout_for_message),
                    secrets=[api_key],
                ),
                retry_info=retry_info,
                error_code=curl_error_code(stdout_for_message, [api_key]),
            )

        if assembly is not None and assembly.saw_data_line:
            text, finish_reason, usage, saw_done, stream_error, skipped, first_skipped = (
                parse_sse_stream(proc.stdout)
            )

            if stream_error is not None:
                error_body = json.dumps({"error": stream_error})
                retry_info = stream_error_retry_info(stream_error)
                raise AdapterCallError(
                    curl_failure_message(
                        source="openai",
                        model=model,
                        url=url,
                        returncode=22,
                        stdout=error_body,
                        stderr="",
                        hint=self._hint(asked_for, retry_info.status, error_body),
                        secrets=[api_key],
                    ),
                    retry_info=retry_info,
                    error_code=curl_error_code(error_body, [api_key]),
                )

            if not saw_done:
                raise AdapterCallError(
                    curl_failure_message(
                        source="openai",
                        model=model,
                        url=url,
                        returncode=18,
                        stdout="",
                        stderr="curl: (18) transfer closed with outstanding read data remaining",
                        secrets=[api_key],
                    ),
                    retry_info=classify_curl_exit(18, ""),
                )

            tokens_sent, tokens_received, tokens_cached_in = usage_tokens(usage)
            warning = skipped_stream_lines_warning(self.name, skipped, first_skipped, [api_key])
            return GenerateResult(
                text=text.strip(),
                raw={
                    "choices": [{"message": {"content": text}, "finish_reason": finish_reason}],
                    "usage": usage,
                },
                warnings=(*option_warnings, *((warning,) if warning else ())),
                tokens_sent=tokens_sent,
                tokens_received=tokens_received,
                tokens_cached_in=tokens_cached_in,
                finish_reason=finish_reason,
            )

        try:
            raw = json.loads(proc.stdout)
        except json.JSONDecodeError as e:
            raise RuntimeError(
                f"OpenAI returned non-JSON response: {proc.stdout[:200]}"
            ) from e

        text, finish_reason = parse_chat_response(raw)

        # Extract token usage. This adapter's own non-streamed path has
        # always cast with a lenient `int(x) if x is not None` (truncating
        # a float, raising on a bad string) rather than `usage_tokens`'s
        # own strict `isinstance(x, int)` check its streamed path uses --
        # kept exactly as it was; only `tokens_cached_in` is new.
        usage = raw.get("usage", {})
        tokens_sent = usage.get("prompt_tokens")
        tokens_received = usage.get("completion_tokens")
        _, _, tokens_cached_in = usage_tokens(usage)

        return GenerateResult(
            text=text,
            raw=raw,
            tokens_sent=int(tokens_sent) if tokens_sent is not None else None,
            tokens_received=int(tokens_received)
            if tokens_received is not None
            else None,
            tokens_cached_in=tokens_cached_in,
            finish_reason=finish_reason,
            warnings=option_warnings,
        )

    def _hint(self, asked_for: str, status: int | None, body: str) -> str:
        return unknown_default_model_hint(
            self.name,
            asked_for=asked_for,
            built_in=built_in_default(self),
            status=status,
            body=body,
        )

    def check(self) -> CheckResult:
        missing: list[str] = []
        if not os.environ.get(self.api_key_env):
            missing.append(f"env:{self.api_key_env}")
        if shutil.which("curl") is None:
            missing.append("binary:curl")
        return CheckResult(ok=not missing, missing=missing)
