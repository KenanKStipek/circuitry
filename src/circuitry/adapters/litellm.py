from __future__ import annotations

import importlib.util
import re
from dataclasses import dataclass
from typing import Any

from ..preflight import CheckResult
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
      - openai/gpt-4o-mini
      - anthropic/claude-sonnet-4-20250514
      - ollama/llama3.2
      - azure/gpt-4
      - huggingface/meta-llama/Llama-2-7b-chat-hf

    Authentication:
      Set appropriate API keys as environment variables (recommended via .env file):
      - OPENAI_API_KEY for OpenAI models
      - ANTHROPIC_API_KEY for Anthropic models
      - AZURE_API_KEY for Azure models
      - etc.

    Requirements:
      pip install litellm

    Config options (in config.json under runtime.adapters.litellm):
      - default_model: Default model if not specified (defaults to openai/gpt-4o-mini)
      - api_base: Optional API base URL override
      - timeout_seconds: Request timeout in seconds (``timeout`` is accepted
        as a deprecated alias and logs a warning; every other adapter's
        config uses ``timeout_seconds``, and a per-attempt dispatch always
        passes one explicitly, so this is only the default for a direct
        caller that doesn't)
    """

    name: str = "litellm"
    default_model: str = "openai/gpt-4o-mini"
    api_base: str = ""
    timeout: int = 120

    def generate(
        self,
        *,
        model: str,
        prompt: str,
        timeout_seconds: int = 120,
        options: GenerateOptions | None = None,
    ) -> GenerateResult:
        try:
            import litellm  # type: ignore[import-not-found]
        except ImportError as e:
            raise RuntimeError(
                "litellm package not installed. Install with: pip install litellm"
            ) from e

        model = model or self.default_model
        _check_model_name(model)
        timeout = timeout_seconds or self.timeout

        # Build kwargs
        kwargs: dict[str, Any] = {
            "model": model,
            "messages": [{"role": "user", "content": prompt}],
            "timeout": timeout,
        }

        if self.api_base:
            kwargs["api_base"] = self.api_base

        try:
            response = litellm.completion(**kwargs)
        except Exception as e:
            raise AdapterCallError(
                f"LiteLLM request failed: {e}",
                retry_info=classify_litellm_exception(e),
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
            message=(
                "litellm relays per-provider keys (e.g. OPENAI_API_KEY); "
                "exact env requirement depends on the model name."
            ),
        )
