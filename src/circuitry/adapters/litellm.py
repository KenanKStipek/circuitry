from __future__ import annotations

import importlib.util
import re
import time
from dataclasses import dataclass
from typing import Any

from ..default_models import (
    DEFAULT_MODELS,
    built_in_default,
    unknown_default_model_hint,
)
from ..preflight import CheckResult
from ..python_libraries import how_to_add
from ..reply_limit import ReplyLimit, reply_limit
from ._retry import AdapterCallError, classify_litellm_exception
from .base import GenerateOptions, GenerateResult, ignored_options_warning


def _litellm_error_code(exc: BaseException) -> str | None:
    """The exception's own ``code``, else ``type``, each only when a
    non-empty string -- litellm's exception hierarchy mirrors the OpenAI
    SDK's, which carries both."""
    for attr in ("code", "type"):
        value = getattr(exc, attr, None)
        if isinstance(value, str) and value:
            return value
    return None


def _check_model_name(model: str) -> None:
    """Refuse a name that has litellm send the user's key to an address in it.

    For AWS, litellm makes the host it asks out of the name's fourth part
    (``bedrock/arn:aws:bedrock:<region>:...``). Many versions take whatever is
    there, and 1.115 still does for ``bedrock/agentcore/...``: ``example.com/x``
    ends the host name after ``example.com``. A document names its models, and
    somebody else may have written it.
    """
    region = model.split(":")[3:4]
    if region and not re.fullmatch(r"[\w.-]*", region[0], re.ASCII):
        raise ValueError(
            f"litellm: {model!r} is no model's name: where AWS has a region, it has "
            f"{region[0]!r}, which litellm would make an address of."
        )


@dataclass(frozen=True)
class LiteLLMAdapter:
    """
    Adapter for LiteLLM - a unified interface for 100+ LLM providers.

    LiteLLM supports OpenAI, Anthropic, Azure, Hugging Face, Ollama, and many more
    through a unified API. Model names follow the format: provider/model-name

    Examples:
      - openai/gpt-6-luna
      - anthropic/claude-sonnet-5-6
      - ollama/llama3.2
      - azure/<deployment name>
      - huggingface/meta-llama/Llama-3.3-70B-Instruct

    Authentication:
      Set appropriate API keys as environment variables (recommended via .env file):
      - OPENAI_API_KEY for OpenAI models
      - ANTHROPIC_API_KEY for Anthropic models
      - AZURE_API_KEY for Azure models
      - etc.

    Requirements:
      The library ``litellm``

    Config options (in config.json under runtime.adapters.litellm):
      - default_model: Default model if not specified (defaults to its entry
        in circuitry.default_models)
      - api_base: Optional API base URL override
      - timeout_seconds: Request timeout in seconds (``timeout`` is accepted
        as a deprecated alias and logs a warning; every other adapter's
        config uses ``timeout_seconds``, and a per-attempt dispatch always
        passes one explicitly, so this is only the default for a direct
        caller that doesn't)
    """

    name: str = "litellm"
    default_model: str = DEFAULT_MODELS["litellm"]
    api_base: str = ""
    timeout: int | None = None

    def reply_limit(self, timeout_seconds: int | None) -> ReplyLimit:
        """See :func:`~circuitry.adapters.base.adapter_reply_limit`."""
        return reply_limit(self.name, timeout_seconds or self.timeout, streamed=False)

    def generate(
        self,
        *,
        model: str,
        prompt: str,
        timeout_seconds: int | None = None,
        options: GenerateOptions | None = None,
    ) -> GenerateResult:
        try:
            import litellm  # type: ignore[import-not-found]
        except ImportError as e:
            raise RuntimeError(
                f"litellm package not installed. {how_to_add('litellm')}"
            ) from e

        asked_for = model
        model = model or self.default_model
        _check_model_name(model)
        limit = self.reply_limit(timeout_seconds)

        # Build kwargs
        kwargs: dict[str, Any] = {
            "model": model,
            "messages": [{"role": "user", "content": prompt}],
            "timeout": limit.whole,
        }

        if self.api_base:
            kwargs["api_base"] = self.api_base

        started_at = time.monotonic()
        try:
            response = litellm.completion(**kwargs)
        except Exception as e:
            retry_info = classify_litellm_exception(e)
            assert limit.whole is not None
            ended_by_limit = (
                type(e).__name__ == "Timeout" and time.monotonic() - started_at >= limit.whole
            )
            reason = limit.whole_words() if ended_by_limit else e
            hint = unknown_default_model_hint(
                self.name,
                asked_for=asked_for,
                built_in=built_in_default(self),
                status=retry_info.status,
                body=str(e),
            )
            raise AdapterCallError(
                f"LiteLLM request failed: {reason}" + (f" {hint}" if hint else ""),
                retry_info=retry_info,
                error_code=_litellm_error_code(e),
            ) from e

        # Extract response - litellm returns OpenAI-compatible format
        raw = (
            response.model_dump() if hasattr(response, "model_dump") else dict(response)
        )

        text = ""
        choices = getattr(response, "choices", [])
        if choices:
            message = getattr(choices[0], "message", None)
            if message:
                text = getattr(message, "content", "") or ""

        # Extract token usage
        usage = getattr(response, "usage", None)
        tokens_sent = None
        tokens_received = None

        if usage:
            tokens_sent = getattr(usage, "prompt_tokens", None)
            tokens_received = getattr(usage, "completion_tokens", None)

        return GenerateResult(
            text=text.strip() if text else "",
            raw=raw,
            tokens_sent=int(tokens_sent) if tokens_sent is not None else None,
            tokens_received=int(tokens_received)
            if tokens_received is not None
            else None,
            warnings=ignored_options_warning(self.name, options),
        )

    def check(self) -> CheckResult:
        missing: list[str] = []
        if importlib.util.find_spec("litellm") is None:
            missing.append("library:litellm")
        return CheckResult(
            ok=not missing,
            missing=missing,
            message=how_to_add("litellm")
            if missing
            else (
                "litellm relays per-provider keys (e.g. OPENAI_API_KEY); "
                "exact env requirement depends on the model name."
            ),
        )
