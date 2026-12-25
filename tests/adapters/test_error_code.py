"""Issue #660: `AdapterCallError.error_code` for every adapter that can
carry one.

Each curl-based adapter's failure path is exercised the same way
`test_curl_hygiene.py` already does for its message — a fake
``subprocess.Popen`` standing in for curl, never a real network call.
"""

from __future__ import annotations

import json
from dataclasses import dataclass
from typing import Any

import pytest

from circuitry.adapters._retry import AdapterCallError
from circuitry.adapters.anthropic import AnthropicAdapter
from circuitry.adapters.factory import build_adapter
from circuitry.adapters.ollama import OllamaAdapter
from circuitry.adapters.openai import OpenAIAdapter
from circuitry.adapters.replicate import ReplicateAdapter


@dataclass(frozen=True)
class FakeProc:
    returncode: int
    stdout: str = ""
    stderr: str = ""

    def communicate(self, input: object = None, timeout: object = None) -> tuple[str, str]:
        return (self.stdout, self.stderr)

    def __enter__(self) -> FakeProc:
        return self

    def __exit__(self, *exc: object) -> bool:
        return False


def _fake_popen(returncode: int, stdout: str, stderr: str = "HTTP 400"):
    def fake_run(*args: Any, **kwargs: Any) -> FakeProc:
        del args, kwargs
        return FakeProc(returncode=returncode, stdout=stdout, stderr=stderr)

    return fake_run


def test_openai_adapter_call_error_carries_error_code(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setenv("OPENAI_API_KEY", "sk-canary")
    monkeypatch.setattr(
        "subprocess.Popen",
        _fake_popen(22, json.dumps({"error": {"code": "context_length_exceeded"}})),
    )
    with pytest.raises(AdapterCallError) as exc:
        OpenAIAdapter(streams=False).generate(model="m", prompt="x")
    assert exc.value.error_code == "context_length_exceeded"


def test_openai_compatible_adapter_call_error_falls_back_to_type(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    monkeypatch.setattr(
        "subprocess.Popen",
        _fake_popen(
            22, json.dumps({"error": {"code": None, "type": "server_error"}}), "HTTP 503"
        ),
    )
    adapter = build_adapter(
        adapter_name="vllm", runtime={"adapters": {"vllm": {"stream": False}}}
    )
    with pytest.raises(AdapterCallError) as exc:
        adapter.generate(model="m", prompt="x")
    assert exc.value.error_code == "server_error"


def test_anthropic_adapter_call_error_carries_error_type(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    monkeypatch.setenv("ANTHROPIC_API_KEY", "sk-ant-canary")
    monkeypatch.setattr(
        "subprocess.Popen",
        _fake_popen(22, json.dumps({"type": "error", "error": {"type": "overloaded_error"}})),
    )
    with pytest.raises(AdapterCallError) as exc:
        AnthropicAdapter(streams=False).generate(model="m", prompt="x")
    assert exc.value.error_code == "overloaded_error"


def test_ollama_adapter_call_error_has_no_code_for_a_flat_body(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    monkeypatch.setattr(
        "subprocess.Popen",
        _fake_popen(22, json.dumps({"error": "model 'm' not found"})),
    )
    with pytest.raises(AdapterCallError) as exc:
        OllamaAdapter(streams=False).generate(model="m", prompt="x")
    assert exc.value.error_code is None


def test_replicate_adapter_call_error_carries_error_code(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    monkeypatch.setenv("REPLICATE_API_TOKEN", "r8-canary")
    monkeypatch.setattr(
        "subprocess.Popen",
        _fake_popen(22, json.dumps({"error": {"code": "rate_limit_exceeded"}}), "HTTP 429"),
    )
    with pytest.raises(AdapterCallError) as exc:
        ReplicateAdapter().generate(model="owner/model", prompt="x")
    assert exc.value.error_code == "rate_limit_exceeded"


@pytest.fixture
def _clean_watsonx_token_cache() -> Any:
    """Cleared before and after every test, including one that raises before
    its own trailing `clear()` would otherwise run -- a leaked cached token
    would let a later, unrelated test skip the IAM exchange it means to
    exercise."""
    from circuitry.adapters import watsonx as watsonx_mod

    watsonx_mod._TOKEN_CACHE.clear()
    try:
        yield watsonx_mod
    finally:
        watsonx_mod._TOKEN_CACHE.clear()


def test_watsonx_generate_adapter_call_error_carries_error_code(
    monkeypatch: pytest.MonkeyPatch, _clean_watsonx_token_cache: Any
) -> None:
    monkeypatch.setenv("WATSONX_API_KEY", "k")
    monkeypatch.setenv("WATSONX_PROJECT_ID", "p")
    watsonx_mod = _clean_watsonx_token_cache

    watsonx_mod._TOKEN_CACHE["k"] = ("cached-token", 9_999_999_999.0)

    monkeypatch.setattr(
        "subprocess.Popen",
        _fake_popen(22, json.dumps({"error": {"code": "invalid_input"}}), "HTTP 400"),
    )
    with pytest.raises(AdapterCallError) as exc:
        watsonx_mod.WatsonXAdapter().generate(model="m", prompt="x")
    assert exc.value.error_code == "invalid_input"


def test_watsonx_iam_exchange_adapter_call_error_carries_error_code(
    monkeypatch: pytest.MonkeyPatch, _clean_watsonx_token_cache: Any
) -> None:
    monkeypatch.setenv("WATSONX_API_KEY", "k")
    monkeypatch.setenv("WATSONX_PROJECT_ID", "p")
    watsonx_mod = _clean_watsonx_token_cache

    monkeypatch.setattr(
        "subprocess.Popen",
        _fake_popen(22, json.dumps({"errorCode": "BXNIM0415E"}), "HTTP 400"),
    )
    with pytest.raises(AdapterCallError) as exc:
        watsonx_mod.WatsonXAdapter().generate(model="m", prompt="x")
    # IAM's own error shape (`errorCode`) isn't the generic `error.code`
    # rule this issue covers, so no code is read from it.
    assert exc.value.error_code is None


def test_litellm_adapter_call_error_reads_the_exceptions_own_code(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    import circuitry.adapters.litellm as litellm_mod

    class _FakeLitellmError(Exception):
        def __init__(self) -> None:
            super().__init__("boom")
            self.code = "insufficient_quota"
            self.status_code = 429

    class _FakeLitellmModule:
        @staticmethod
        def completion(**kwargs: Any) -> Any:
            raise _FakeLitellmError()

    monkeypatch.setitem(__import__("sys").modules, "litellm", _FakeLitellmModule())
    with pytest.raises(AdapterCallError) as exc:
        litellm_mod.LiteLLMAdapter().generate(model="openai/gpt-4o-mini", prompt="x")
    assert exc.value.error_code == "insufficient_quota"


def test_litellm_adapter_call_error_falls_back_to_type(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    import circuitry.adapters.litellm as litellm_mod

    class _FakeLitellmError(Exception):
        def __init__(self) -> None:
            super().__init__("boom")
            self.type = "rate_limit_error"
            self.status_code = 429

    class _FakeLitellmModule:
        @staticmethod
        def completion(**kwargs: Any) -> Any:
            raise _FakeLitellmError()

    monkeypatch.setitem(__import__("sys").modules, "litellm", _FakeLitellmModule())
    with pytest.raises(AdapterCallError) as exc:
        litellm_mod.LiteLLMAdapter().generate(model="openai/gpt-4o-mini", prompt="x")
    assert exc.value.error_code == "rate_limit_error"


def test_litellm_adapter_call_error_has_no_code_without_one(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    import circuitry.adapters.litellm as litellm_mod

    class _FakeLitellmModule:
        @staticmethod
        def completion(**kwargs: Any) -> Any:
            raise TimeoutError("timed out")

    monkeypatch.setitem(__import__("sys").modules, "litellm", _FakeLitellmModule())
    with pytest.raises(AdapterCallError) as exc:
        litellm_mod.LiteLLMAdapter().generate(model="openai/gpt-4o-mini", prompt="x")
    assert exc.value.error_code is None


def test_litellm_is_not_given_a_name_that_picks_where_the_key_goes(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """For AWS it makes a host name of the fourth part of a name, and sends
    the user's key there."""
    import circuitry.adapters.litellm as litellm_mod

    asked: list[str] = []

    class _FakeLitellmModule:
        @staticmethod
        def completion(**kwargs: Any) -> Any:
            asked.append(kwargs["model"])
            return {}

    monkeypatch.setitem(__import__("sys").modules, "litellm", _FakeLitellmModule())
    fine = [
        "openai/gpt-4o-mini",
        "ft:gpt-4o-mini-2024-07-18:acme::A1b2C3",
        "ft:gpt-4o-mini-2024-07-18:acme:my_tune:A1b2C3",
        "ollama/hf.co/bartowski/x-GGUF:Q4_K_M",
        "oobabooga/https://example.invalid:5000/x",
        "bedrock/anthropic.claude-3-haiku-20240307-v1:0",
        "bedrock/arn:aws:bedrock:us-east-1:1:inference-profile/us.anthropic.claude-3-v1:0",
        "bedrock/agentcore/arn:aws-us-gov:bedrock-agentcore:us-gov-west-1:1:runtime/a",
        "bedrock/arn:aws:bedrock::foundation-model/x",
    ]
    for model in fine:
        litellm_mod.LiteLLMAdapter().generate(model=model, prompt="x")
    assert asked == fine
    for end in ("/x", "?", "#", "\\x", "@y", "/x:1:inference-profile/anthropic.claude-3"):
        for start in (
            "bedrock/arn:aws:bedrock:",
            "bedrock/converse/arn:aws:bedrock:",
            "bedrock/agentcore/a:b:c:",
            "bedrock/x:arn:aws:bedrock.",
            "sagemaker_chat/arn:aws:bedrock:",
        ):
            with pytest.raises(ValueError, match="where AWS has a region"):
                litellm_mod.LiteLLMAdapter().generate(model=f"{start}example.invalid{end}", prompt="x")
    assert asked == fine
