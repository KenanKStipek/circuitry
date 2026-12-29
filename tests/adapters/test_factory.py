from __future__ import annotations

from typing import Any, cast

import pytest

from circuitry.adapters.anthropic import AnthropicAdapter
from circuitry.adapters.factory import build_adapter
from circuitry.adapters.litellm import LiteLLMAdapter
from circuitry.adapters.ollama import OllamaAdapter
from circuitry.adapters.openai import OpenAIAdapter

# ---------------------------------------------------------------------------
# Unknown adapter name
# ---------------------------------------------------------------------------


def test_unknown_adapter_raises_value_error() -> None:
    with pytest.raises(ValueError, match=r"Unknown adapter.*'nope'"):
        build_adapter(adapter_name="nope", runtime={})


def test_empty_adapter_name_raises_value_error() -> None:
    with pytest.raises(ValueError, match="Unknown adapter"):
        build_adapter(adapter_name="", runtime={})


# ---------------------------------------------------------------------------
# Each supported name returns correct type
# ---------------------------------------------------------------------------


def test_build_ollama_returns_ollama_adapter() -> None:
    adapter = build_adapter(adapter_name="ollama", runtime={})
    assert isinstance(adapter, OllamaAdapter)
    assert adapter.name == "ollama"


def test_build_openai_returns_openai_adapter() -> None:
    adapter = build_adapter(adapter_name="openai", runtime={})
    assert isinstance(adapter, OpenAIAdapter)
    assert adapter.name == "openai"


def test_build_anthropic_returns_anthropic_adapter() -> None:
    adapter = build_adapter(adapter_name="anthropic", runtime={})
    assert isinstance(adapter, AnthropicAdapter)
    assert adapter.name == "anthropic"


def test_build_litellm_returns_litellm_adapter() -> None:
    adapter = build_adapter(adapter_name="litellm", runtime={})
    assert isinstance(adapter, LiteLLMAdapter)
    assert adapter.name == "litellm"


# ---------------------------------------------------------------------------
# Config passthrough
# ---------------------------------------------------------------------------


def test_ollama_config_passthrough() -> None:
    runtime = {"adapters": {"ollama": {"base_url": "http://gpu-box:11434"}}}
    adapter = build_adapter(adapter_name="ollama", runtime=runtime)
    assert isinstance(adapter, OllamaAdapter)
    assert adapter.base_url == "http://gpu-box:11434"


@pytest.mark.parametrize("adapter_name", ["ollama", "openai", "anthropic", "groq"])
def test_stream_defaults_true(adapter_name: str) -> None:
    adapter = build_adapter(adapter_name=adapter_name, runtime={})
    assert cast(Any, adapter).streams is True


@pytest.mark.parametrize("adapter_name", ["ollama", "openai", "anthropic", "groq"])
def test_stream_false_opts_out(adapter_name: str) -> None:
    runtime = {"adapters": {adapter_name: {"stream": False}}}
    adapter = build_adapter(adapter_name=adapter_name, runtime=runtime)
    assert cast(Any, adapter).streams is False


@pytest.mark.parametrize("adapter_name", ["ollama", "openai", "anthropic", "groq"])
def test_stream_non_boolean_is_rejected(adapter_name: str) -> None:
    runtime = {"adapters": {adapter_name: {"stream": "yes"}}}
    with pytest.raises(ValueError, match=f"adapters.{adapter_name}.stream must be a boolean"):
        build_adapter(adapter_name=adapter_name, runtime=runtime)


def test_openai_config_passthrough() -> None:
    runtime = {
        "adapters": {
            "openai": {
                "base_url": "https://custom.api/v1",
                "default_model": "gpt-3.5-turbo",
            }
        }
    }
    adapter = build_adapter(adapter_name="openai", runtime=runtime)
    assert isinstance(adapter, OpenAIAdapter)
    assert adapter.base_url == "https://custom.api/v1"
    assert adapter.default_model == "gpt-3.5-turbo"


def test_anthropic_config_passthrough() -> None:
    runtime = {
        "adapters": {
            "anthropic": {
                "base_url": "https://custom.anthropic/",
                "default_model": "claude-3-haiku",
                "max_tokens": 2048,
            }
        }
    }
    adapter = build_adapter(adapter_name="anthropic", runtime=runtime)
    assert isinstance(adapter, AnthropicAdapter)
    assert adapter.base_url == "https://custom.anthropic/"
    assert adapter.default_model == "claude-3-haiku"
    assert adapter.max_tokens == 2048


@pytest.mark.parametrize(
    ("configured", "sent"),
    [({}, 64_000), ({"max_tokens": 0}, 64_000), ({"max_tokens": "8192"}, 8192)],
    ids=["none", "zero", "text"],
)
def test_anthropic_max_tokens_from_config(configured: dict[str, object], sent: int) -> None:
    adapter = build_adapter(
        adapter_name="anthropic", runtime={"adapters": {"anthropic": configured}}
    )
    assert isinstance(adapter, AnthropicAdapter)
    assert adapter.max_tokens == sent


def test_litellm_config_passthrough() -> None:
    runtime = {
        "adapters": {
            "litellm": {
                "default_model": "anthropic/claude-3-haiku",
                "api_base": "https://proxy.example.com",
                "timeout_seconds": 60,
            }
        }
    }
    adapter = build_adapter(adapter_name="litellm", runtime=runtime)
    assert isinstance(adapter, LiteLLMAdapter)
    assert adapter.default_model == "anthropic/claude-3-haiku"
    assert adapter.api_base == "https://proxy.example.com"
    assert adapter.timeout == 60


def test_litellm_deprecated_timeout_key_still_works_and_warns(
    caplog: pytest.LogCaptureFixture,
) -> None:
    """Issue #263: ``runtime.adapters.litellm.timeout`` never took effect
    (the caller always passed an explicit ``timeout_seconds`` to
    ``generate()``, so ``timeout_seconds or self.timeout`` never fell
    through); it is now a deprecated, working alias for ``timeout_seconds``.
    """
    runtime = {"adapters": {"litellm": {"timeout": 45}}}
    with caplog.at_level("WARNING"):
        adapter = build_adapter(adapter_name="litellm", runtime=runtime)
    assert isinstance(adapter, LiteLLMAdapter)
    assert adapter.timeout == 45
    assert any("deprecated" in record.message for record in caplog.records)


def test_litellm_timeout_seconds_wins_over_deprecated_timeout() -> None:
    runtime = {"adapters": {"litellm": {"timeout_seconds": 90, "timeout": 45}}}
    adapter = build_adapter(adapter_name="litellm", runtime=runtime)
    assert isinstance(adapter, LiteLLMAdapter)
    assert adapter.timeout == 90


# ---------------------------------------------------------------------------
# Name normalization (whitespace, case)
# ---------------------------------------------------------------------------


def test_adapter_name_is_case_insensitive() -> None:
    adapter = build_adapter(adapter_name="Ollama", runtime={})
    assert isinstance(adapter, OllamaAdapter)


def test_adapter_name_strips_whitespace() -> None:
    adapter = build_adapter(adapter_name="  openai  ", runtime={})
    assert isinstance(adapter, OpenAIAdapter)
