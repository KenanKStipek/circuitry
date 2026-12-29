"""Shared helper for adapters that speak the OpenAI Chat Completions
wire format.

A growing number of providers expose ``POST /chat/completions`` with
the same request shape as OpenAI (Bearer auth, ``messages`` array,
``choices[0].message.content`` response, ``usage.{prompt,completion}_tokens``).
Rather than duplicate the same ~80 lines of curl plumbing across each
provider's adapter, those adapters delegate to this helper.

The helper is intentionally curl-based to match existing OpenAI/
Anthropic adapter conventions (no extra Python deps). Each adapter
file remains small (~40 lines) — its job is to declare the per-provider
defaults (base URL, env var name, default model) and surface a stable
class for the factory to construct.
"""

from __future__ import annotations

import json
import os
import shutil
from dataclasses import dataclass
from typing import Any
from urllib.parse import quote

from ..curl_support import (
    curl_error_code,
    curl_failure_message,
    run_curl,
    run_curl_streaming,
)
from ..default_models import unknown_default_model_hint
from ..line_split import skipped_stream_lines_warning, split_json_lines
from ..preflight import CheckResult
from ..reply_limit import ReplyLimit, reply_limit
from ._retry import AdapterCallError, RetryInfo, classify_curl_exit, status_is_retryable
from ._temperature import without_refused_temperature
from .base import GenerateOptions, GenerateProgress, GenerateResult, last_user_index


@dataclass(frozen=True)
class OpenAICompatibleConfig:
    """Per-provider configuration for the OpenAI Chat Completions helper.

    ``api_key_env`` may be empty for self-hosted endpoints (vllm, llama.cpp,
    LM Studio) that don't require auth. When empty, ``check()`` reports
    only host-level readiness.

    ``chat_completions_path`` may contain ``{model}`` for providers whose
    URL embeds the deployment / model name (notably Azure OpenAI:
    ``/openai/deployments/{model}/chat/completions?api-version=...``).
    A path without that placeholder formats unchanged.
    """

    base_url: str
    api_key_env: str
    default_model: str
    chat_completions_path: str = "/chat/completions"
    #: Whether this adapter sends ``stream: true`` by default; an instance
    #: can build this ``False`` from ``runtime.adapters.<name>.stream``.
    streams: bool = True
    #: The adapter's own name, or its alias's, for a warning or a hint.
    name: str = "OpenAI-compatible"
    #: ``default_model`` while it is the adapter's built-in one, else ``""``.
    built_in_default: str = ""

    def reply_limit(self, timeout_seconds: int | None) -> ReplyLimit:
        return reply_limit(self.name, timeout_seconds, streamed=self.streams)


class OpenAICompatibleAdapter:
    """What every adapter that sends its calls through :func:`chat_completion` shares."""

    def _cfg(self) -> OpenAICompatibleConfig:
        raise NotImplementedError

    def reply_limit(self, timeout_seconds: int | None) -> ReplyLimit:
        """See :func:`~circuitry.adapters.base.adapter_reply_limit`."""
        return self._cfg().reply_limit(timeout_seconds)


def chat_messages(prompt: str, options: GenerateOptions) -> list[dict[str, Any]]:
    """The ``messages`` array for ``prompt`` and ``options``.

    Role-tagged turns go through as they are, except ``tool``: the Chat
    Completions API only accepts a tool turn that answers a ``tool_call_id``,
    so a bare one is sent as a user turn prefixed ``tool:``. Images become
    ``image_url`` parts (a ``data:`` URL for a local file) on the last user
    turn, which is added if the conversation has none.
    """
    messages: list[dict[str, Any]] = [
        {"role": "user", "content": f"tool: {m.content}"}
        if m.role == "tool"
        else {"role": m.role, "content": m.content}
        for m in options.messages
    ] or [{"role": "user", "content": prompt}]
    if options.images:
        index = last_user_index(messages)
        if index is None:
            messages.append({"role": "user", "content": ""})
            index = len(messages) - 1
        text = messages[index]["content"]
        messages[index]["content"] = [
            *([{"type": "text", "text": text}] if text else []),
            *(
                {"type": "image_url", "image_url": {"url": image.data_url()}}
                for image in options.images
            ),
        ]
    return messages


def sampling_fields(
    options: GenerateOptions, *, max_tokens_key: str = "max_tokens"
) -> dict[str, Any]:
    """Request-body fields for the portable knobs, then ``params`` verbatim."""
    fields: dict[str, Any] = {}
    if options.temperature is not None:
        fields["temperature"] = options.temperature
    if options.max_tokens is not None:
        fields[max_tokens_key] = options.max_tokens
    if options.stop:
        fields["stop"] = list(options.stop)
    fields.update(options.params)
    return fields


def parse_chat_response(raw: dict[str, Any]) -> tuple[str, str | None]:
    """``(text, finish_reason)`` from a Chat Completions response."""
    text = ""
    finish_reason = None
    choices = raw.get("choices") or []
    if choices and isinstance(choices, list) and isinstance(choices[0], dict):
        message = choices[0].get("message") or {}
        text = message.get("content") or ""
        reason = choices[0].get("finish_reason")
        finish_reason = reason if isinstance(reason, str) else None
    return (text.strip() if isinstance(text, str) else "", finish_reason)


def reasoning_delta_text(delta: Any) -> str:
    """The thinking text of one Chat Completions ``delta``, if any --
    ``reasoning_content`` when it is a non-empty string, else
    ``reasoning`` (#868). A delta that carries both keys with the same
    text counts once.
    """
    if not isinstance(delta, dict):
        return ""
    for key in ("reasoning_content", "reasoning"):
        value = delta.get(key)
        if isinstance(value, str) and value:
            return value
    return ""


def stream_error_retry_info(error: Any) -> RetryInfo:
    """Classify an ``{"error": ...}`` payload seen mid-SSE-stream, the same
    way an HTTP error status would be: a numeric ``code`` is read as the
    status it stands in for; anything else is not retryable, the same
    conservative default :func:`classify_curl_exit` falls back to when it
    can't read curl's own status line.
    """
    code = error.get("code") if isinstance(error, dict) else None
    if isinstance(code, int) and not isinstance(code, bool):
        return RetryInfo(retryable=status_is_retryable(code), status=code)
    return RetryInfo(retryable=False)


def usage_tokens(usage: Any) -> tuple[int | None, int | None, int | None]:
    """``(tokens_sent, tokens_received, tokens_cached_in)`` from a Chat
    Completions ``usage`` object. ``prompt_tokens`` already counts cache
    reads, so ``tokens_sent`` is unchanged; ``tokens_cached_in`` is
    ``usage.prompt_tokens_details.cached_tokens`` when the provider reports
    one, else ``None`` -- there is no write count in this wire format.
    """
    if not isinstance(usage, dict):
        return None, None, None
    sent = usage.get("prompt_tokens")
    received = usage.get("completion_tokens")
    details = usage.get("prompt_tokens_details")
    cached_in = details.get("cached_tokens") if isinstance(details, dict) else None
    return (
        int(sent) if isinstance(sent, int) else None,
        int(received) if isinstance(received, int) else None,
        int(cached_in) if isinstance(cached_in, int) else None,
    )


class StreamAssembly:
    """Drives *on_progress* from each SSE delta as it arrives — never the
    source of the final result, which is parsed from the complete body
    once the call finishes (:func:`parse_sse_stream`), exactly the way
    the non-streamed path parses its one JSON object. ``saw_data_line`` is
    whether any ``data:`` line was seen at all — a server that answers a
    streaming request with one plain JSON body (no SSE at all) leaves
    this ``False``, which tells :func:`chat_completion` to fall back to
    :func:`parse_chat_response` on the whole body instead.
    """

    def __init__(self, on_progress: Any) -> None:
        self._on_progress = on_progress
        self.saw_data_line = False

    def on_line(self, line: str) -> None:
        line = line.strip()
        if not line.startswith("data:"):
            return
        payload = line[len("data:") :].strip()
        if not payload or payload == "[DONE]":
            return
        self.saw_data_line = True
        if self._on_progress is None:
            return
        try:
            event = json.loads(payload)
        except json.JSONDecodeError:
            return
        if not isinstance(event, dict) or event.get("error") is not None:
            return
        choices = event.get("choices") or []
        if not (choices and isinstance(choices, list) and isinstance(choices[0], dict)):
            return
        delta = choices[0].get("delta") or {}
        thinking = reasoning_delta_text(delta)
        if thinking:
            self._on_progress(
                GenerateProgress(
                    delta_chars=len(thinking),
                    delta_count=1,
                    delta_text=thinking,
                    kind="thinking",
                )
            )
        content = delta.get("content") if isinstance(delta, dict) else None
        if isinstance(content, str) and content:
            self._on_progress(
                GenerateProgress(
                    delta_chars=len(content), delta_count=1, delta_text=content, kind="text"
                )
            )


def parse_sse_stream(
    stdout: str,
) -> tuple[str, str | None, Any, bool, Any, int, str]:
    """``(text, finish_reason, usage, saw_done, error, skipped,
    first_skipped)`` from a completed SSE Chat Completions stream, parsed
    in full — the authoritative result for a streamed call, built the
    same way the non-streamed path builds its one JSON object's.
    ``saw_done`` is whether a ``data: [DONE]`` sentinel was seen; ``error``
    is the first ``{"error": ...}`` event's own value, if any (OpenRouter,
    vLLM and others can send one mid-stream, over an HTTP 200 response,
    once generation has already started). ``skipped`` counts a ``data:``
    line whose payload is neither empty nor ``[DONE]`` (both skipped by
    design) and still fails to parse as a JSON object (#880);
    ``first_skipped`` is the first such payload, or ``""`` when ``skipped``
    is 0.
    """
    text_parts: list[str] = []
    finish_reason: str | None = None
    usage: Any = None
    saw_done = False
    error: Any = None
    skipped = 0
    first_skipped = ""
    for raw_line in split_json_lines(stdout):
        line = raw_line.strip()
        if not line.startswith("data:"):
            continue
        payload = line[len("data:") :].strip()
        if not payload:
            continue
        if payload == "[DONE]":
            saw_done = True
            continue
        try:
            event = json.loads(payload)
        except json.JSONDecodeError:
            skipped += 1
            first_skipped = first_skipped or payload
            continue
        if not isinstance(event, dict):
            skipped += 1
            first_skipped = first_skipped or payload
            continue
        line_error = event.get("error")
        if line_error is not None and error is None:
            error = line_error
            continue
        line_usage = event.get("usage")
        if line_usage is not None:
            usage = line_usage
        choices = event.get("choices") or []
        if not (choices and isinstance(choices, list) and isinstance(choices[0], dict)):
            continue
        choice = choices[0]
        delta = choice.get("delta") or {}
        reason = choice.get("finish_reason")
        if isinstance(reason, str):
            finish_reason = reason
        content = delta.get("content") if isinstance(delta, dict) else None
        if isinstance(content, str) and content:
            text_parts.append(content)
    return "".join(text_parts), finish_reason, usage, saw_done, error, skipped, first_skipped


def chat_completion(
    *,
    cfg: OpenAICompatibleConfig,
    model: str,
    prompt: str,
    timeout_seconds: int | None = None,
    extra_headers: dict[str, str] | None = None,
    extra_body: dict[str, object] | None = None,
    options: GenerateOptions | None = None,
) -> GenerateResult:
    """Issue a single chat-completion request.

    ``extra_headers`` / ``extra_body`` cover provider-specific quirks
    (e.g. anthropic-version header, Azure deployment routing). ``options``
    carries the prompt effect's generation settings, turns and images; no
    seed is added for ``deterministic`` because not every provider in the
    family accepts one (``params: {seed: ...}`` sends one explicitly).
    """
    options = options or GenerateOptions()
    asked_for = model
    model = model or cfg.default_model
    options, option_warnings = without_refused_temperature(cfg.name, model, options)
    api_key = os.environ.get(cfg.api_key_env, "") if cfg.api_key_env else ""

    if cfg.api_key_env and not api_key:
        raise RuntimeError(
            f"API key not found for {cfg.api_key_env}. "
            f"Export {cfg.api_key_env}=... in the environment."
        )

    if model in (".", "..") and "{model}" in cfg.chat_completions_path:
        raise ValueError(f"{model!r} is no name of a model: it would lead to another address.")
    # ``str.format(model=...)`` substitutes the placeholder when present
    # (Azure deployments) and is a no-op otherwise. Quoted, so that a name
    # with a ``../`` or a ``?`` in it can't lead to another address there.
    path = cfg.chat_completions_path.format(model=quote(model, safe=""))
    url = f"{cfg.base_url.rstrip('/')}{path}"

    payload: dict[str, object] = {
        "model": model,
        "messages": chat_messages(prompt, options),
    }
    if extra_body:
        payload.update(extra_body)
    payload.update(sampling_fields(options))
    if cfg.streams:
        payload["stream"] = True
        payload["stream_options"] = {"include_usage": True}

    headers = {"Content-Type": "application/json"}
    if api_key:
        headers["Authorization"] = f"Bearer {api_key}"
    headers.update(extra_headers or {})

    # Header values under 8 chars are treated as non-secret (a future
    # short header like "1" shouldn't get masked wherever it appears in
    # the message) — credentials are effectively never that short.
    secrets = [api_key] + [v for v in (extra_headers or {}).values() if len(v) >= 8]

    limit = cfg.reply_limit(timeout_seconds)
    if cfg.streams:
        assembly = StreamAssembly(options.on_progress)
        try:
            proc = run_curl_streaming(
                url=url,
                headers=headers,
                data=json.dumps(payload),
                limit=limit,
                on_line=assembly.on_line,
            )
        except FileNotFoundError as e:
            raise RuntimeError("curl is not installed or not on PATH") from e
    else:
        assembly = None
        try:
            proc = run_curl(
                url=url,
                headers=headers,
                data=json.dumps(payload),
                timeout_seconds=limit,
            )
        except FileNotFoundError as e:
            raise RuntimeError("curl is not installed or not on PATH") from e

    def hint(status: int | None, body: str) -> str:
        return unknown_default_model_hint(
            cfg.name,
            asked_for=asked_for,
            built_in=cfg.built_in_default,
            status=status,
            body=body,
        )

    if proc.returncode != 0:
        # On the streaming path, a non-22 failure leaves whatever the
        # provider had already answered in `proc.stdout` (curl's
        # `--no-buffer` flushes it there as it arrives) -- only a complete
        # HTTP response (22) has a body worth reporting.
        stdout_for_message = proc.stdout if (proc.returncode == 22 or not cfg.streams) else ""
        retry_info = classify_curl_exit(proc.returncode, proc.stderr)
        raise AdapterCallError(
            curl_failure_message(
                source="OpenAI-compatible",
                model=model,
                url=url,
                returncode=proc.returncode,
                stdout=stdout_for_message,
                stderr=proc.stderr,
                hint=hint(retry_info.status, stdout_for_message),
                secrets=secrets,
            ),
            retry_info=retry_info,
            error_code=curl_error_code(stdout_for_message, secrets),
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
                    source="OpenAI-compatible",
                    model=model,
                    url=url,
                    returncode=22,
                    stdout=error_body,
                    stderr="",
                    hint=hint(retry_info.status, error_body),
                    secrets=secrets,
                ),
                retry_info=retry_info,
                error_code=curl_error_code(error_body, secrets),
            )

        if not saw_done:
            # The stream ended (curl exited 0) without a `[DONE]` sentinel
            # -- classified the same way an actual mid-stream disconnect is.
            raise AdapterCallError(
                curl_failure_message(
                    source="OpenAI-compatible",
                    model=model,
                    url=url,
                    returncode=18,
                    stdout="",
                    stderr="curl: (18) transfer closed with outstanding read data remaining",
                    secrets=secrets,
                ),
                retry_info=classify_curl_exit(18, ""),
            )

        tokens_sent, tokens_received, tokens_cached_in = usage_tokens(usage)
        raw: dict[str, Any] = {
            "choices": [{"message": {"content": text}, "finish_reason": finish_reason}],
            "usage": usage,
        }
        warning = skipped_stream_lines_warning("OpenAI-compatible", skipped, first_skipped, secrets)
        return GenerateResult(
            text=text.strip(),
            raw=raw,
            warnings=(*option_warnings, *((warning,) if warning else ())),
            tokens_sent=tokens_sent,
            tokens_received=tokens_received,
            tokens_cached_in=tokens_cached_in,
            finish_reason=finish_reason,
        )

    # Either streaming was off, or the server answered a streaming request
    # with one plain JSON body instead of SSE — parse the whole body the
    # non-streamed way either way, so the two paths can never drift apart.
    try:
        raw = json.loads(proc.stdout)
    except json.JSONDecodeError as e:
        raise RuntimeError(
            f"Provider returned non-JSON response: {proc.stdout[:200]}"
        ) from e

    text, finish_reason = parse_chat_response(raw)

    usage = raw.get("usage") or {}
    tokens_sent = usage.get("prompt_tokens")
    tokens_received = usage.get("completion_tokens")
    _, _, tokens_cached_in = usage_tokens(usage)

    return GenerateResult(
        text=text,
        raw=raw,
        tokens_sent=int(tokens_sent) if isinstance(tokens_sent, int) else None,
        tokens_received=int(tokens_received)
        if isinstance(tokens_received, int)
        else None,
        tokens_cached_in=tokens_cached_in,
        finish_reason=finish_reason,
        warnings=option_warnings,
    )


def check_dependencies(cfg: OpenAICompatibleConfig) -> CheckResult:
    """Standard preflight check for OpenAI-compatible adapters: curl on
    PATH and (when required) the API-key env var set."""
    missing: list[str] = []
    if shutil.which("curl") is None:
        missing.append("binary:curl")
    if cfg.api_key_env and not os.environ.get(cfg.api_key_env):
        missing.append(f"env:{cfg.api_key_env}")
    return CheckResult(ok=not missing, missing=missing)
