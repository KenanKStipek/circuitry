"""Adapter for vLLM (https://github.com/vllm-project/vllm) — high-throughput
self-hosted inference server with OpenAI-compatible chat completions.

No authentication by default. The caller specifies the model name
(matches whatever vLLM was launched with). Override ``base_url`` via
``runtime.adapters.vllm.base_url`` in config.json to point at the deployed
instance.
"""

from __future__ import annotations

from dataclasses import dataclass
from typing import ClassVar

from ..preflight import CheckResult
from ._openai_compat import (
    OpenAICompatibleAdapter,
    OpenAICompatibleConfig,
    chat_completion,
    check_dependencies,
)
from .base import GenerateOptions, GenerateResult


@dataclass(frozen=True)
class VllmAdapter(OpenAICompatibleAdapter):
    accepts_images: ClassVar[bool] = True
    #: Every delta from this adapter's own stream (``reasoning_content``/
    #: ``reasoning``, where the server sends one) tells a thinking delta
    #: from a text one -- #868.
    distinguishes_thinking: ClassVar[bool] = True
    name: str = "vllm"
    base_url: str = "http://localhost:8000/v1"
    default_model: str = ""

    #: Self-hosted; no auth by default. ``runtime.adapters.vllm.api_key_env``
    #: can name a variable to send as a Bearer token (a gateway in front of
    #: vLLM that does check one).
    api_key_env: str = ""
    streams: bool = True

    def _cfg(self) -> OpenAICompatibleConfig:
        return OpenAICompatibleConfig(
            base_url=self.base_url,
            api_key_env=self.api_key_env,
            default_model=self.default_model,
            name=self.name,
    streams=self.streams,
        )

    def generate(
        self,
        *,
        model: str,
        prompt: str,
        timeout_seconds: int | None = None,
        options: GenerateOptions | None = None,
    ) -> GenerateResult:
        return chat_completion(
            cfg=self._cfg(),
            model=model,
            prompt=prompt,
            timeout_seconds=timeout_seconds,
            options=options,
        )

    def check(self) -> CheckResult:
        return check_dependencies(self._cfg())
