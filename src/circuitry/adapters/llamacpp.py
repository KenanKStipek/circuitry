"""Adapter for llama.cpp's HTTP server (``llama-server``) — self-hosted
inference for GGUF models with an OpenAI-compatible chat completions
endpoint at ``/v1``.

No authentication by default. The server is looked for on port 9931, its
default since October 2026, then on 8080, the one before (and still the one
in its Docker images); ``runtime.adapters.llamacpp.base_url`` in config.json
names another address, which is used as it is.
"""

from __future__ import annotations

import socket
from dataclasses import dataclass, replace
from typing import ClassVar
from urllib.parse import urlsplit

from ..preflight import CheckResult
from ._openai_compat import (
    OpenAICompatibleAdapter,
    OpenAICompatibleConfig,
    chat_completion,
    check_dependencies,
)
from .base import GenerateOptions, GenerateResult

#: Where a server started without options listens, current versions first.
SERVER_URLS = ("http://localhost:9931/v1", "http://localhost:8080/v1")

#: Long enough for Windows, which tries a refused port again for two seconds.
_CONNECT_TIMEOUT_SECONDS = 5.0

#: The address :func:`server_url` found, until :func:`forget_server_url`.
_found: str | None = None


def _refuses_connections(url: str) -> bool:
    parts = urlsplit(url)
    try:
        with socket.create_connection(
            (parts.hostname or "", parts.port or 80), timeout=_CONNECT_TIMEOUT_SECONDS
        ):
            return False
    except ConnectionRefusedError:
        return True
    except OSError:
        return False


def server_url() -> str:
    """The first of :data:`SERVER_URLS` where something listens, else the first.

    Only a refused connection leads to the next address, never what a server
    answers. An address that was found is kept, so a run asks once and not for
    every prompt.
    """
    global _found
    # Read once: a run that starts in another thread can forget it meanwhile.
    found = _found
    if found is not None:
        return found
    for url in SERVER_URLS:
        if not _refuses_connections(url):
            _found = url
            return url
    return SERVER_URLS[0]


def forget_server_url() -> None:
    """Look again next time: called when a run starts."""
    global _found
    _found = None


@dataclass(frozen=True)
class LlamaCppAdapter(OpenAICompatibleAdapter):
    accepts_images: ClassVar[bool] = True
    #: Every delta from this adapter's own stream (``reasoning_content``/
    #: ``reasoning``, where the server sends one) tells a thinking delta
    #: from a text one -- #868.
    distinguishes_thinking: ClassVar[bool] = True
    name: str = "llamacpp"
    base_url: str = SERVER_URLS[0]
    default_model: str = ""

    #: Self-hosted; no auth by default. ``runtime.adapters.llamacpp.api_key_env``
    #: can name a variable to send as a Bearer token (a proxy in front of
    #: llama-server that does check one).
    api_key_env: str = ""
    streams: bool = True
    #: Whether nobody named an address, so that a request goes to
    #: :func:`server_url` instead of ``base_url``.
    finds_server: bool = False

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
            cfg=replace(self._cfg(), base_url=server_url()) if self.finds_server else self._cfg(),
            model=model,
            prompt=prompt,
            timeout_seconds=timeout_seconds,
            options=options,
        )

    def check(self) -> CheckResult:
        return check_dependencies(self._cfg())
