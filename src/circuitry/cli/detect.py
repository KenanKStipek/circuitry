"""Backend detection — probes available LLM backends, tools, and models."""

from __future__ import annotations

import json
import os
import shutil
import subprocess
from dataclasses import dataclass, field
from typing import Any

from .. import http_conventions
from ..default_models import DEFAULT_MODELS

#: The backends that can answer a prompt.
LLM_BACKENDS = frozenset({"ollama", "llamacpp", "openai", "anthropic"})


@dataclass
class BackendStatus:
    """Result of probing a single backend.

    ``detail`` is always safe to print (``cof doctor``/``cof setup``'s
    table, issue #819) -- a configured URL in it is redacted. ``url``
    keeps the raw, unredacted value a caller (``setup.py``'s own
    ``_build_config``) needs to write into config.json.
    """

    name: str
    available: bool
    detail: str = ""
    url: str = ""
    models: list[str] = field(default_factory=list)


@dataclass
class DetectionResult:
    """Aggregate result of all backend probes."""

    backends: list[BackendStatus] = field(default_factory=list)

    @property
    def available_names(self) -> set[str]:
        return {b.name for b in self.backends if b.available}

    def get(self, name: str) -> BackendStatus | None:
        for b in self.backends:
            if b.name == name:
                return b
        return None


def _curl_json_get(url: str, timeout: int = 5) -> dict[str, Any]:
    """Quick GET via urllib (no extra deps). Raises on failure."""
    import urllib.error
    import urllib.request

    # Checked, then its userinfo stripped, before urllib ever sees it
    # (issue #819): `check_url` refuses a malformed port with
    # Circuitry's own redacted text, so `http.client` never gets a
    # chance to raise its own credential-bearing `InvalidURL("nonnumeric
    # port: 'longsecret'")` for a userinfo with a colon but no port
    # (`http://alice:longsecret/x@127.0.0.1`), which `scrub_embedded_urls`
    # can't find (that exception text has no `scheme://` of its own).
    http_conventions.check_url(url)
    req = urllib.request.Request(http_conventions.strip_request_url_userinfo(url), method="GET")
    with urllib.request.urlopen(req, timeout=timeout) as resp:
        return json.loads(resp.read())


def detect_ollama(base_url: str = "http://localhost:11434") -> BackendStatus:
    """Probe Ollama at the given base URL."""
    try:
        data = _curl_json_get(f"{base_url.rstrip('/')}/api/tags")
        models_raw = data.get("models") or []
        names = [m.get("name", "") for m in models_raw if isinstance(m, dict)]
        return BackendStatus(
            name="ollama",
            available=True,
            detail=f"{http_conventions.redact_request_url(base_url)} ({len(names)} models)",
            url=base_url,
            models=names,
        )
    except Exception as e:
        # urllib's own exception text (e.g. `InvalidURL`) may echo the
        # configured URL back, userinfo included (issue #819).
        return BackendStatus(
            name="ollama", available=False, detail=http_conventions.scrub_embedded_urls(str(e))
        )


def detect_llamacpp(base_url: str = "") -> BackendStatus:
    """Probe llama.cpp's server at *base_url*, else where the adapter finds it."""
    # Imported here for the reason `detect_anthropic` gives.
    from ..adapters.llamacpp import forget_server_url, server_url

    forget_server_url()
    url = base_url or server_url()
    try:
        data = _curl_json_get(f"{url.rstrip('/')}/models")
        names = [
            m["id"]
            for m in data.get("data") or []
            if isinstance(m, dict) and isinstance(m.get("id"), str)
        ]
        return BackendStatus(
            name="llamacpp",
            available=True,
            detail=f"{http_conventions.redact_request_url(url)} ({len(names)} models)",
            # Empty when nobody named it: a config that names it would stop
            # the adapter from looking on both ports.
            url=base_url,
            models=names,
        )
    except Exception as e:
        # As for ollama: the exception may hold the configured URL.
        return BackendStatus(
            name="llamacpp", available=False, detail=http_conventions.scrub_embedded_urls(str(e))
        )


def detect_openai() -> BackendStatus:
    """Check if OPENAI_API_KEY is set."""
    key = os.getenv("OPENAI_API_KEY", "")
    if key:
        return BackendStatus(
            name="openai",
            available=True,
            detail="API key set (OPENAI_API_KEY)",
            models=[DEFAULT_MODELS["openai"], "gpt-6.1-terra", "gpt-6.2-sol", "gpt-6.3-astra"],
        )
    return BackendStatus(name="openai", available=False, detail="OPENAI_API_KEY not set")


def detect_anthropic() -> BackendStatus:
    """Check if ANTHROPIC_API_KEY is set."""
    key = os.getenv("ANTHROPIC_API_KEY", "")
    if key:
        # Importing one adapter module is cheap on its own, but it's a
        # submodule of `circuitry.adapters`, whose package __init__ builds
        # every adapter SDK eagerly — real cost for `cof setup`/`cof doctor`
        # (which call this), wasted on `--help`/every other command.
        from ..adapters.anthropic import AnthropicAdapter

        return BackendStatus(
            name="anthropic",
            available=True,
            detail="API key set (ANTHROPIC_API_KEY)",
            models=list(AnthropicAdapter.KNOWN_MODELS),
        )
    return BackendStatus(name="anthropic", available=False, detail="ANTHROPIC_API_KEY not set")


def detect_comfyui(base_url: str = "http://localhost:8188") -> BackendStatus:
    """Probe ComfyUI at the given base URL."""
    try:
        _curl_json_get(f"{base_url.rstrip('/')}/system_stats")
        return BackendStatus(
            name="comfyui",
            available=True,
            detail=http_conventions.redact_request_url(base_url),
            url=base_url,
        )
    except Exception as e:
        # urllib's own exception text (e.g. `InvalidURL`) may echo the
        # configured URL back, userinfo included (issue #819).
        return BackendStatus(
            name="comfyui", available=False, detail=http_conventions.scrub_embedded_urls(str(e))
        )


def detect_ffmpeg() -> BackendStatus:
    """Check if ffmpeg is on PATH."""
    path = shutil.which("ffmpeg")
    if path:
        try:
            result = subprocess.run(
                ["ffmpeg", "-version"],
                capture_output=True,
                text=True,
                timeout=5,
                check=False,
            )
            first_line = result.stdout.split("\n")[0] if result.stdout else "found"
            return BackendStatus(name="ffmpeg", available=True, detail=first_line)
        except Exception:
            return BackendStatus(name="ffmpeg", available=True, detail=str(path))
    return BackendStatus(name="ffmpeg", available=False, detail="not found in PATH")


def detect_all(
    ollama_url: str = "http://localhost:11434",
    comfyui_url: str = "http://localhost:8188",
    llamacpp_url: str = "",
) -> DetectionResult:
    """Run all backend probes and return aggregated results."""
    return DetectionResult(
        backends=[
            detect_ollama(ollama_url),
            detect_llamacpp(llamacpp_url),
            detect_openai(),
            detect_anthropic(),
            detect_comfyui(comfyui_url),
            detect_ffmpeg(),
        ]
    )
