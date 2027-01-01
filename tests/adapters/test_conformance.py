from __future__ import annotations

import json
import re
import sys
from dataclasses import dataclass
from types import SimpleNamespace
from typing import Any

import pytest

from circuitry.adapters import (
    AnthropicAdapter,
    LiteLLMAdapter,
    OllamaAdapter,
    OpenAIAdapter,
)
from circuitry.adapters.base import GenerateResult
from circuitry.adapters.conformance import validate_generate_result
from circuitry.python_libraries import how_to_add


@dataclass(frozen=True)
class FakeProc:
    returncode: int
    stdout: str = ""
    stderr: str = ""

    # run_curl/run_binary are tracked for cancellation (`core.cancellation
    # .run_tracked`, #356) via `subprocess.Popen` + `communicate`, not
    # `subprocess.run` — this fake stands in for the former now.
    def communicate(self, input: object = None, timeout: object = None) -> tuple[str, str]:
        return (self.stdout, self.stderr)

    def __enter__(self) -> FakeProc:
        return self

    def __exit__(self, *exc: object) -> bool:
        return False


def test_openai_adapter_conformance_with_mocked_transport(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    monkeypatch.setenv("OPENAI_API_KEY", "test-key")

    payload = {
        "choices": [{"message": {"content": "hello from openai"}}],
        "usage": {"prompt_tokens": 11, "completion_tokens": 7},
    }

    def fake_run(*args: Any, **kwargs: Any) -> FakeProc:
        del args, kwargs
        return FakeProc(returncode=0, stdout=json.dumps(payload))

    monkeypatch.setattr("subprocess.Popen", fake_run)

    adapter = OpenAIAdapter(streams=False)
    result = adapter.generate(model="gpt-4o-mini", prompt="ping")

    assert result.text == "hello from openai"
    assert result.tokens_cached_in is None
    assert validate_generate_result(result, adapter_name="openai") == []


def test_openai_adapter_conformance_with_cached_tokens(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """#627: ``prompt_tokens`` already includes the cache; ``cached_tokens``
    lands separately on ``tokens_cached_in``, with no write count."""
    monkeypatch.setenv("OPENAI_API_KEY", "test-key")

    payload = {
        "choices": [{"message": {"content": "hello from openai"}}],
        "usage": {
            "prompt_tokens": 111,
            "completion_tokens": 7,
            "prompt_tokens_details": {"cached_tokens": 96},
        },
    }

    def fake_run(*args: Any, **kwargs: Any) -> FakeProc:
        del args, kwargs
        return FakeProc(returncode=0, stdout=json.dumps(payload))

    monkeypatch.setattr("subprocess.Popen", fake_run)

    adapter = OpenAIAdapter(streams=False)
    result = adapter.generate(model="gpt-4o-mini", prompt="ping")

    assert result.tokens_sent == 111
    assert result.tokens_cached_in == 96
    assert result.tokens_cache_write is None
    assert validate_generate_result(result, adapter_name="openai") == []


def test_anthropic_adapter_conformance_with_mocked_transport(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    monkeypatch.setenv("ANTHROPIC_API_KEY", "test-key")

    payload = {
        "content": [{"type": "text", "text": "hello from anthropic"}],
        "usage": {"input_tokens": 3, "output_tokens": 5},
    }

    def fake_run(*args: Any, **kwargs: Any) -> FakeProc:
        del args, kwargs
        return FakeProc(returncode=0, stdout=json.dumps(payload))

    monkeypatch.setattr("subprocess.Popen", fake_run)

    adapter = AnthropicAdapter(streams=False)
    result = adapter.generate(model="claude-sonnet-4-20250514", prompt="ping")

    assert result.text == "hello from anthropic"
    assert result.tokens_cached_in is None
    assert result.tokens_cache_write is None
    assert validate_generate_result(result, adapter_name="anthropic") == []


def test_anthropic_adapter_conformance_with_cache_fields(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """#627: ``tokens_sent`` includes cache reads/writes; the two counts
    land separately on ``tokens_cached_in``/``tokens_cache_write``."""
    monkeypatch.setenv("ANTHROPIC_API_KEY", "test-key")

    payload = {
        "content": [{"type": "text", "text": "hello from anthropic"}],
        "usage": {
            "input_tokens": 3,
            "output_tokens": 5,
            "cache_read_input_tokens": 100,
            "cache_creation_input_tokens": 20,
        },
    }

    def fake_run(*args: Any, **kwargs: Any) -> FakeProc:
        del args, kwargs
        return FakeProc(returncode=0, stdout=json.dumps(payload))

    monkeypatch.setattr("subprocess.Popen", fake_run)

    adapter = AnthropicAdapter(streams=False)
    result = adapter.generate(model="claude-sonnet-4-20250514", prompt="ping")

    assert result.tokens_sent == 3 + 100 + 20
    assert result.tokens_received == 5
    assert result.tokens_cached_in == 100
    assert result.tokens_cache_write == 20
    assert validate_generate_result(result, adapter_name="anthropic") == []


def test_ollama_adapter_conformance_with_mocked_transport(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    payload = {
        "response": "hello from ollama",
        "prompt_eval_count": 9,
        "eval_count": 4,
    }

    def fake_run(*args: Any, **kwargs: Any) -> FakeProc:
        del args, kwargs
        return FakeProc(returncode=0, stdout=json.dumps(payload))

    monkeypatch.setattr("subprocess.Popen", fake_run)

    adapter = OllamaAdapter(streams=False)
    result = adapter.generate(model="phi3:mini", prompt="ping")

    assert result.text == "hello from ollama"
    assert validate_generate_result(result, adapter_name="ollama") == []


def test_litellm_adapter_conformance_with_mocked_provider_module(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    class FakeLiteResponse:
        def __init__(self) -> None:
            self.choices = [
                SimpleNamespace(message=SimpleNamespace(content="hello from litellm"))
            ]
            self.usage = SimpleNamespace(prompt_tokens=8, completion_tokens=6)

        def model_dump(self) -> dict[str, Any]:
            return {"provider": "litellm"}

    def fake_completion(**kwargs: Any) -> FakeLiteResponse:
        del kwargs
        return FakeLiteResponse()

    fake_module = SimpleNamespace(completion=fake_completion)
    monkeypatch.setitem(sys.modules, "litellm", fake_module)

    adapter = LiteLLMAdapter(default_model="openai/gpt-4o-mini")
    result = adapter.generate(model="", prompt="ping")

    assert result.text == "hello from litellm"
    assert validate_generate_result(result, adapter_name="litellm") == []


def test_conformance_validator_surfaces_actionable_contract_mismatch() -> None:
    bad = GenerateResult(
        text="ok",
        raw="not-a-dict",  # type: ignore[arg-type]
        tokens_sent=-1,
        tokens_received="bad",  # type: ignore[arg-type]
    )
    diagnostics = validate_generate_result(bad, adapter_name="fake")

    assert len(diagnostics) == 3
    assert "fake: 'raw' must be dict" in diagnostics[0]
    assert "tokens_sent" in " ".join(diagnostics)
    assert "tokens_received" in " ".join(diagnostics)


@pytest.mark.parametrize(
    ("adapter", "error_substring"),
    [
        (OpenAIAdapter(streams=False), "request failed (curl exit 28)"),
        (AnthropicAdapter(streams=False), "request failed (curl exit 28)"),
    ],
)
def test_direct_provider_errors_are_actionable(
    monkeypatch: pytest.MonkeyPatch,
    adapter: Any,
    error_substring: str,
) -> None:
    if isinstance(adapter, OpenAIAdapter):
        monkeypatch.setenv("OPENAI_API_KEY", "test-key")
    if isinstance(adapter, AnthropicAdapter):
        monkeypatch.setenv("ANTHROPIC_API_KEY", "test-key")

    def fake_run(*args: Any, **kwargs: Any) -> FakeProc:
        del args, kwargs
        return FakeProc(returncode=28, stderr="operation timed out")

    monkeypatch.setattr("subprocess.Popen", fake_run)

    with pytest.raises(RuntimeError) as exc:
        adapter.generate(model="model", prompt="ping")

    message = str(exc.value)
    assert error_substring in message
    # The fix for #246: never echo the curl argv (it carries the
    # Authorization/api-key header) back in the error message.
    assert "cmd=" not in message
    assert "operation timed out" in message


@pytest.mark.parametrize(
    ("adapter", "env_var"),
    [
        (OpenAIAdapter(streams=False), "OPENAI_API_KEY"),
        (AnthropicAdapter(streams=False), "ANTHROPIC_API_KEY"),
    ],
)
def test_direct_provider_curl_failure_masks_api_key(
    monkeypatch: pytest.MonkeyPatch,
    adapter: Any,
    env_var: str,
) -> None:
    """Regression for #246: the canary key must never appear in the raised
    error, whether via the (now-removed) echoed curl command line or the
    provider's response body."""
    secret = "sk-canary-" + "x" * 24
    monkeypatch.setenv(env_var, secret)

    def fake_run(*args: Any, **kwargs: Any) -> FakeProc:
        del args, kwargs
        return FakeProc(
            returncode=22,
            stdout=json.dumps({"error": {"message": "Incorrect API key provided"}}),
            stderr="curl: (22) The requested URL returned error: 401",
        )

    monkeypatch.setattr("subprocess.Popen", fake_run)

    with pytest.raises(RuntimeError) as exc:
        adapter.generate(model="model", prompt="ping")

    message = str(exc.value)
    assert secret not in message
    assert "cmd=" not in message
    assert "Incorrect API key provided" in message


@pytest.mark.parametrize(
    ("adapter", "env_var"),
    [
        (OpenAIAdapter(streams=False), "OPENAI_API_KEY"),
        (AnthropicAdapter(streams=False), "ANTHROPIC_API_KEY"),
    ],
    ids=["openai", "anthropic"],
)
def test_missing_api_key_error_does_not_point_at_a_dead_config_key(
    monkeypatch: pytest.MonkeyPatch, adapter: Any, env_var: str
) -> None:
    """Issue #263 part 1: no adapter builder ever read an ``api_key`` config
    key (``factory.py``'s builders only take ``base_url``/``default_model``/
    etc.), so the hint pointing at ``runtime.adapters.<name>.api_key`` was
    dead advice — removed; the environment variable is the one documented
    path for a key (GHSA-vgm9-f98v-6pjx — keys/endpoints aren't steerable
    from document layers).
    """
    monkeypatch.delenv(env_var, raising=False)

    with pytest.raises(RuntimeError) as exc:
        adapter.generate(model="model", prompt="ping")

    message = str(exc.value)
    assert env_var in message
    assert "api_key" not in message
    assert "runtime.adapters" not in message


def test_litellm_errors_are_actionable(monkeypatch: pytest.MonkeyPatch) -> None:
    def fake_completion(**kwargs: Any) -> Any:
        del kwargs
        raise RuntimeError("provider mismatch")

    fake_module = SimpleNamespace(completion=fake_completion)
    monkeypatch.setitem(sys.modules, "litellm", fake_module)

    adapter = LiteLLMAdapter(default_model="openai/gpt-4o-mini")
    with pytest.raises(RuntimeError) as exc:
        adapter.generate(model="", prompt="ping")

    assert "LiteLLM request failed" in str(exc.value)
    assert "provider mismatch" in str(exc.value)


@pytest.mark.parametrize(
    "adapter",
    [OpenAIAdapter(streams=False), AnthropicAdapter(streams=False)],
    ids=["openai", "anthropic"],
)
def test_a_429_response_raises_a_retryable_adapter_call_error(
    monkeypatch: pytest.MonkeyPatch, adapter: Any
) -> None:
    """Issue #263 part 2: a curl-based adapter's 429 must classify as
    retryable for core.prompt's retry loop. ``--fail-with-body`` collapses
    every HTTP 4xx/5xx into exit 22 with no status in ``proc.returncode`` —
    the status is read from curl's own stderr line instead (verified
    against curl 8.7.1; see adapters/_retry.py).
    """
    from circuitry.adapters._retry import AdapterCallError

    monkeypatch.setenv("OPENAI_API_KEY", "test-key")
    monkeypatch.setenv("ANTHROPIC_API_KEY", "test-key")

    def fake_run(*args: Any, **kwargs: Any) -> FakeProc:
        del args, kwargs
        return FakeProc(
            returncode=22,
            stdout=json.dumps({"error": {"message": "rate limited"}}),
            stderr="curl: (22) The requested URL returned error: 429",
        )

    monkeypatch.setattr("subprocess.Popen", fake_run)

    with pytest.raises(AdapterCallError) as exc:
        adapter.generate(model="model", prompt="ping")

    assert exc.value.retry_info.retryable is True
    assert exc.value.retry_info.status == 429


@pytest.mark.parametrize(
    "adapter",
    [OpenAIAdapter(streams=False), AnthropicAdapter(streams=False)],
    ids=["openai", "anthropic"],
)
def test_a_404_response_raises_a_non_retryable_adapter_call_error(
    monkeypatch: pytest.MonkeyPatch, adapter: Any
) -> None:
    from circuitry.adapters._retry import AdapterCallError

    monkeypatch.setenv("OPENAI_API_KEY", "test-key")
    monkeypatch.setenv("ANTHROPIC_API_KEY", "test-key")

    def fake_run(*args: Any, **kwargs: Any) -> FakeProc:
        del args, kwargs
        return FakeProc(
            returncode=22,
            stdout=json.dumps({"error": {"message": "not found"}}),
            stderr="curl: (22) The requested URL returned error: 404",
        )

    monkeypatch.setattr("subprocess.Popen", fake_run)

    with pytest.raises(AdapterCallError) as exc:
        adapter.generate(model="model", prompt="ping")

    assert exc.value.retry_info.retryable is False
    assert exc.value.retry_info.status == 404


def test_ollama_a_connection_failure_raises_a_retryable_adapter_call_error(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """curl exit 7 (couldn't connect) is retryable without needing a status
    at all — the daemon never answered."""
    from circuitry.adapters._retry import AdapterCallError
    from circuitry.adapters.ollama import OllamaAdapter

    def fake_run(*args: Any, **kwargs: Any) -> FakeProc:
        del args, kwargs
        return FakeProc(returncode=7, stderr="curl: (7) Failed to connect")

    monkeypatch.setattr("subprocess.Popen", fake_run)

    with pytest.raises(AdapterCallError) as exc:
        OllamaAdapter(streams=False).generate(model="model", prompt="ping")

    assert exc.value.retry_info.retryable is True


def test_litellm_a_status_code_429_exception_raises_a_retryable_adapter_call_error(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    from circuitry.adapters._retry import AdapterCallError

    class _RateLimitError(Exception):
        status_code = 429

    def fake_completion(**kwargs: Any) -> Any:
        del kwargs
        raise _RateLimitError("rate limited")

    fake_module = SimpleNamespace(completion=fake_completion)
    monkeypatch.setitem(sys.modules, "litellm", fake_module)

    adapter = LiteLLMAdapter(default_model="openai/gpt-4o-mini")
    with pytest.raises(AdapterCallError) as exc:
        adapter.generate(model="", prompt="ping")

    assert exc.value.retry_info.retryable is True
    assert exc.value.retry_info.status == 429


# ---------------------------------------------------------------------------
# Phase 1: Adapter Hardening — Non-JSON response tests
# ---------------------------------------------------------------------------


@pytest.mark.parametrize(
    ("adapter_cls", "env_key"),
    [
        (OpenAIAdapter, "OPENAI_API_KEY"),
        (AnthropicAdapter, "ANTHROPIC_API_KEY"),
    ],
)
def test_non_json_html_response_raises_runtime_error(
    monkeypatch: pytest.MonkeyPatch,
    adapter_cls: type,
    env_key: str,
) -> None:
    """curl returns 200 but body is HTML (e.g. Cloudflare challenge page)."""
    monkeypatch.setenv(env_key, "test-key")

    html_body = "<html><body>Service Unavailable</body></html>"

    def fake_run(*args: Any, **kwargs: Any) -> FakeProc:
        del args, kwargs
        return FakeProc(returncode=0, stdout=html_body)

    monkeypatch.setattr("subprocess.Popen", fake_run)

    adapter = adapter_cls(streams=False)
    with pytest.raises(RuntimeError, match="non-JSON response"):
        adapter.generate(model="model", prompt="ping")


def test_ollama_non_json_html_response_raises_runtime_error(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """Ollama endpoint returns HTML instead of JSON."""
    html_body = "<html><body>Bad Gateway</body></html>"

    def fake_run(*args: Any, **kwargs: Any) -> FakeProc:
        del args, kwargs
        return FakeProc(returncode=0, stdout=html_body)

    monkeypatch.setattr("subprocess.Popen", fake_run)

    adapter = OllamaAdapter(streams=False)
    with pytest.raises(RuntimeError, match="non-JSON response"):
        adapter.generate(model="phi3:mini", prompt="ping")


# ---------------------------------------------------------------------------
# Phase 1: Malformed JSON response tests
# ---------------------------------------------------------------------------


def test_openai_empty_choices_returns_empty_text(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """OpenAI returns valid JSON but choices array is empty."""
    monkeypatch.setenv("OPENAI_API_KEY", "test-key")

    payload = {"choices": [], "usage": {"prompt_tokens": 5, "completion_tokens": 0}}

    def fake_run(*args: Any, **kwargs: Any) -> FakeProc:
        del args, kwargs
        return FakeProc(returncode=0, stdout=json.dumps(payload))

    monkeypatch.setattr("subprocess.Popen", fake_run)

    adapter = OpenAIAdapter(streams=False)
    result = adapter.generate(model="gpt-4o-mini", prompt="ping")
    assert result.text == ""


def test_openai_missing_message_key_returns_empty_text(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """OpenAI returns choices but first choice has no 'message' key."""
    monkeypatch.setenv("OPENAI_API_KEY", "test-key")

    payload = {"choices": [{}], "usage": {"prompt_tokens": 5, "completion_tokens": 0}}

    def fake_run(*args: Any, **kwargs: Any) -> FakeProc:
        del args, kwargs
        return FakeProc(returncode=0, stdout=json.dumps(payload))

    monkeypatch.setattr("subprocess.Popen", fake_run)

    adapter = OpenAIAdapter(streams=False)
    result = adapter.generate(model="gpt-4o-mini", prompt="ping")
    assert result.text == ""


def test_openai_missing_usage_returns_none_tokens(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """OpenAI response has no 'usage' key — tokens should be None, not crash."""
    monkeypatch.setenv("OPENAI_API_KEY", "test-key")

    payload = {"choices": [{"message": {"content": "hi"}}]}

    def fake_run(*args: Any, **kwargs: Any) -> FakeProc:
        del args, kwargs
        return FakeProc(returncode=0, stdout=json.dumps(payload))

    monkeypatch.setattr("subprocess.Popen", fake_run)

    adapter = OpenAIAdapter(streams=False)
    result = adapter.generate(model="gpt-4o-mini", prompt="ping")
    assert result.text == "hi"
    assert result.tokens_sent is None
    assert result.tokens_received is None


def test_anthropic_empty_content_returns_empty_text(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """Anthropic returns valid JSON but content array is empty."""
    monkeypatch.setenv("ANTHROPIC_API_KEY", "test-key")

    payload = {"content": [], "usage": {"input_tokens": 3, "output_tokens": 0}}

    def fake_run(*args: Any, **kwargs: Any) -> FakeProc:
        del args, kwargs
        return FakeProc(returncode=0, stdout=json.dumps(payload))

    monkeypatch.setattr("subprocess.Popen", fake_run)

    adapter = AnthropicAdapter(streams=False)
    result = adapter.generate(model="claude-sonnet-4-20250514", prompt="ping")
    assert result.text == ""


def test_anthropic_missing_usage_returns_none_tokens(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """Anthropic response has no 'usage' key — tokens should be None."""
    monkeypatch.setenv("ANTHROPIC_API_KEY", "test-key")

    payload = {"content": [{"type": "text", "text": "hi"}]}

    def fake_run(*args: Any, **kwargs: Any) -> FakeProc:
        del args, kwargs
        return FakeProc(returncode=0, stdout=json.dumps(payload))

    monkeypatch.setattr("subprocess.Popen", fake_run)

    adapter = AnthropicAdapter(streams=False)
    result = adapter.generate(model="claude-sonnet-4-20250514", prompt="ping")
    assert result.text == "hi"
    assert result.tokens_sent is None
    assert result.tokens_received is None


def test_ollama_missing_response_key_returns_empty_text(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """Ollama returns valid JSON but no 'response' key."""
    payload = {"model": "phi3:mini"}

    def fake_run(*args: Any, **kwargs: Any) -> FakeProc:
        del args, kwargs
        return FakeProc(returncode=0, stdout=json.dumps(payload))

    monkeypatch.setattr("subprocess.Popen", fake_run)

    adapter = OllamaAdapter(streams=False)
    result = adapter.generate(model="phi3:mini", prompt="ping")
    assert result.text == ""
    assert result.tokens_sent is None
    assert result.tokens_received is None


# ---------------------------------------------------------------------------
# Phase 1: FileNotFoundError (curl not installed) tests
# ---------------------------------------------------------------------------


@pytest.mark.parametrize(
    ("adapter_cls", "env_key"),
    [
        (OpenAIAdapter, "OPENAI_API_KEY"),
        (AnthropicAdapter, "ANTHROPIC_API_KEY"),
    ],
)
def test_curl_not_installed_raises_actionable_error(
    monkeypatch: pytest.MonkeyPatch,
    adapter_cls: type,
    env_key: str,
) -> None:
    """FileNotFoundError from subprocess.run -> actionable RuntimeError."""
    monkeypatch.setenv(env_key, "test-key")

    def fake_run(*args: Any, **kwargs: Any) -> FakeProc:
        del args, kwargs
        raise FileNotFoundError("No such file or directory: 'curl'")

    monkeypatch.setattr("subprocess.Popen", fake_run)

    adapter = adapter_cls(streams=False)
    with pytest.raises(RuntimeError, match="curl is not installed"):
        adapter.generate(model="model", prompt="ping")


def test_ollama_curl_not_installed_raises_actionable_error(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """Ollama adapter: FileNotFoundError -> actionable RuntimeError."""

    def fake_run(*args: Any, **kwargs: Any) -> FakeProc:
        del args, kwargs
        raise FileNotFoundError("No such file or directory: 'curl'")

    monkeypatch.setattr("subprocess.Popen", fake_run)

    adapter = OllamaAdapter(streams=False)
    with pytest.raises(RuntimeError, match="curl is not installed"):
        adapter.generate(model="phi3:mini", prompt="ping")


# ---------------------------------------------------------------------------
# Issue #158: config-driven timeout, and distinct exit-7/exit-28 hints
# ---------------------------------------------------------------------------


def test_ollama_curl_cmd_carries_the_requested_timeout(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """`generate(timeout_seconds=...)` reaches `curl --max-time` verbatim."""
    captured: dict[str, Any] = {}

    def fake_run(cmd: list[str], *args: Any, **kwargs: Any) -> FakeProc:
        del args, kwargs
        captured["cmd"] = cmd
        return FakeProc(returncode=0, stdout=json.dumps({"response": "ok"}))

    monkeypatch.setattr("subprocess.Popen", fake_run)

    adapter = OllamaAdapter(streams=False)
    adapter.generate(model="qwen3.8:27b", prompt="ping", timeout_seconds=300)

    cmd = captured["cmd"]
    assert cmd[cmd.index("--max-time") + 1] == "300"


def test_ollama_exit_7_hint_says_not_reachable(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """Exit 7 (couldn't connect) hints at starting the daemon, not a timeout."""

    def fake_run(*args: Any, **kwargs: Any) -> FakeProc:
        del args, kwargs
        return FakeProc(returncode=7, stderr="curl: (7) Failed to connect")

    monkeypatch.setattr("subprocess.Popen", fake_run)

    adapter = OllamaAdapter(streams=False)
    with pytest.raises(RuntimeError) as exc_info:
        adapter.generate(model="phi3:mini", prompt="ping")

    message = str(exc_info.value)
    assert "not reachable" in message
    assert "ollama serve" in message
    assert "didn't finish" not in message


def test_ollama_exit_7_hint_does_not_leak_base_url_credentials(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """Regression for #246 follow-up: the exit-7 hint interpolates
    `self.base_url` directly (not the `url=` field the helper already
    masks), so a self-hosted Ollama configured with credentials in its
    base_url must not leak them here."""

    def fake_run(*args: Any, **kwargs: Any) -> FakeProc:
        del args, kwargs
        return FakeProc(returncode=7, stderr="curl: (7) Failed to connect")

    monkeypatch.setattr("subprocess.Popen", fake_run)

    adapter = OllamaAdapter(base_url="http://user:canarypw@example.test:11434", streams=False)
    with pytest.raises(RuntimeError) as exc_info:
        adapter.generate(model="phi3:mini", prompt="ping")

    message = str(exc_info.value)
    assert "canarypw" not in message
    assert "not reachable" in message


def test_ollama_exit_28_before_the_limit_is_left_in_curls_words(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """curl also exits with 28 when the system gives up on connecting, which
    no limit of ours did: the message must not name one."""

    def fake_run(*args: Any, **kwargs: Any) -> FakeProc:
        del args, kwargs
        return FakeProc(returncode=28, stderr="curl: (28) Operation timed out")

    monkeypatch.setattr("subprocess.Popen", fake_run)

    adapter = OllamaAdapter(streams=False)
    with pytest.raises(RuntimeError) as exc_info:
        adapter.generate(model="qwen3.8:27b", prompt="ping", timeout_seconds=45)

    message = str(exc_info.value)
    assert message.endswith("curl: (28) Operation timed out")
    assert "not reachable" not in message
    assert "ollama serve" not in message


def test_ollama_404_model_not_found_includes_body_and_pull_hint(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """A 404 from Ollama (`--fail-with-body` -> curl exit 22) writes the
    provider's explanation to stdout, not stderr; today's code prioritized
    stderr and reported only the useless `curl: (22) ...` line. The parsed
    body must be surfaced, plus a `ollama pull <model>` hint."""

    def fake_run(*args: Any, **kwargs: Any) -> FakeProc:
        del args, kwargs
        return FakeProc(
            returncode=22,
            stdout=json.dumps(
                {"error": 'model "ghost:latest" not found, try pulling it first'}
            ),
            stderr="curl: (22) The requested URL returned error: 404",
        )

    monkeypatch.setattr("subprocess.Popen", fake_run)

    adapter = OllamaAdapter(streams=False)
    with pytest.raises(RuntimeError) as exc_info:
        adapter.generate(model="ghost:latest", prompt="ping")

    message = str(exc_info.value)
    assert "not found, try pulling it first" in message
    assert "cmd=" not in message
    assert "ollama pull ghost:latest" in message


# ---------------------------------------------------------------------------
# Phase 1: Missing API key tests
# ---------------------------------------------------------------------------


def test_openai_missing_api_key_raises(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.delenv("OPENAI_API_KEY", raising=False)

    adapter = OpenAIAdapter(streams=False)
    with pytest.raises(RuntimeError, match="OPENAI_API_KEY"):
        adapter.generate(model="gpt-4o-mini", prompt="ping")


def test_anthropic_missing_api_key_raises(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.delenv("ANTHROPIC_API_KEY", raising=False)

    adapter = AnthropicAdapter(streams=False)
    with pytest.raises(RuntimeError, match="ANTHROPIC_API_KEY"):
        adapter.generate(model="claude-sonnet-4-20250514", prompt="ping")


# ---------------------------------------------------------------------------
# Phase 1: API key masking tests
# ---------------------------------------------------------------------------


@pytest.mark.parametrize(
    ("adapter_cls", "env_key"),
    [
        (OpenAIAdapter, "OPENAI_API_KEY"),
        (AnthropicAdapter, "ANTHROPIC_API_KEY"),
    ],
)
def test_api_key_not_leaked_in_error_message(
    monkeypatch: pytest.MonkeyPatch,
    adapter_cls: type,
    env_key: str,
) -> None:
    """When curl fails, the API key must not appear in the exception message."""
    secret = "sk-super-secret-key-12345"
    monkeypatch.setenv(env_key, secret)

    def fake_run(*args: Any, **kwargs: Any) -> FakeProc:
        del args, kwargs
        return FakeProc(returncode=22, stderr="HTTP 401 Unauthorized")

    monkeypatch.setattr("subprocess.Popen", fake_run)

    adapter = adapter_cls(streams=False)
    with pytest.raises(RuntimeError) as exc:
        adapter.generate(model="model", prompt="ping")

    assert secret not in str(exc.value)


# ---------------------------------------------------------------------------
# Phase 1: LiteLLM import error test
# ---------------------------------------------------------------------------


def test_litellm_import_error_gives_actionable_message(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """When litellm is not installed, the error message tells you how to fix it."""
    monkeypatch.delitem(sys.modules, "litellm", raising=False)

    # Temporarily make the import fail
    import builtins

    original_import = builtins.__import__

    def failing_import(name: str, *args: Any, **kwargs: Any) -> Any:
        if name == "litellm":
            raise ImportError("No module named 'litellm'")
        return original_import(name, *args, **kwargs)

    monkeypatch.setattr(builtins, "__import__", failing_import)

    adapter = LiteLLMAdapter(default_model="openai/gpt-4o-mini")
    with pytest.raises(RuntimeError, match=re.escape(how_to_add("litellm"))):
        adapter.generate(model="", prompt="ping")
