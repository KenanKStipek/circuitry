"""Adapter for Google's Gemini models via the OpenAI compatibility layer
exposed at ``generativelanguage.googleapis.com/v1beta/openai/``.

Authentication: ``GOOGLE_API_KEY`` (the same key used elsewhere in
Google's AI stack). Generated with `aistudio.google.com/apikey`.

Config options (under ``runtime.adapters.gemini``):
  - ``base_url``: defaults to the OpenAI-compat endpoint; override for
    a region-specific or proxied deployment.
  - ``default_model``: defaults to the entry in ``circuitry.default_models``.
"""

from __future__ import annotations

from dataclasses import dataclass
from typing import ClassVar

from ..default_models import DEFAULT_MODELS, built_in_default
from ..preflight import CheckResult
from ._openai_compat import (
    OpenAICompatibleAdapter,
    OpenAICompatibleConfig,
    chat_completion,
    check_dependencies,
)
from .base import GenerateOptions, GenerateResult


@dataclass(frozen=True)
class GeminiAdapter(OpenAICompatibleAdapter):
    accepts_images: ClassVar[bool] = True
    #: Every delta from this adapter's own stream (``reasoning_content``/
    #: ``reasoning``, where the server sends one) tells a thinking delta
    #: from a text one -- #868.
    distinguishes_thinking: ClassVar[bool] = True
    name: str = "gemini"
    base_url: str = "https://generativelanguage.googleapis.com/v1beta/openai"
    default_model: str = DEFAULT_MODELS["gemini"]
    api_key_env: str = "GOOGLE_API_KEY"

    streams: bool = True

    def _cfg(self) -> OpenAICompatibleConfig:
        return OpenAICompatibleConfig(
            base_url=self.base_url,
            api_key_env=self.api_key_env,
            default_model=self.default_model,
            name=self.name,
            built_in_default=built_in_default(self),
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
