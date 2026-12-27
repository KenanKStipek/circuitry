#!/usr/bin/env python3
"""A differential corpus for the real LLM provider adapters
(issue #503), covering the pure functions and transport-outcome
decision tables electricity's port has to match exactly:

- the request-building halves (`adapters/ollama.py::_request`,
  `adapters/_openai_compat.py::chat_messages`/`sampling_fields`,
  `adapters/anthropic.py::_request_body`,
  `adapters/perplexity.py::_request_body`), driven with `run_curl`
  monkeypatched to record `(url, headers, data, timeout_seconds)` and
  return a scripted `CompletedProcess`;
- the outcome-interpretation halves (each adapter's own handling of a
  curl `(returncode, stdout, stderr)` triple -- JSON error-body
  shapes, the exit-code-to-hint table, token coercion, secret
  masking), driven by scripted triples through the same monkeypatch;
- the pure helpers in `curl_support.py` (`parse_error_body`,
  `curl_failure_message`, and `run_curl`'s own control-character and
  `--config`-size checks).

Must be run with Python 3.11 (`actions/setup-python`
3.11 in CI, per every other `generate_*.py`). Usage:

    python3 generate_adapter_corpus.py [--check]
"""

from __future__ import annotations

import json
import sys
from pathlib import Path
from subprocess import CompletedProcess
from typing import Any
from unittest import mock

REPO_ROOT = Path(__file__).resolve().parent.parent.parent
sys.path.insert(0, str(REPO_ROOT / "src"))

from circuitry.adapters._retry import AdapterCallError, classify_curl_exit  # noqa: E402
from circuitry.adapters._temperature import without_refused_temperature  # noqa: E402
from circuitry.adapters.anthropic import AnthropicAdapter  # noqa: E402
from circuitry.adapters.base import (  # noqa: E402
    ChatMessage,
    GenerateOptions,
    GenerateResult,
    ImageInput,
)
from circuitry.adapters.lmstudio import LMStudioAdapter  # noqa: E402
from circuitry.adapters.ollama import OllamaAdapter  # noqa: E402
from circuitry.adapters.openai import OpenAIAdapter  # noqa: E402
from circuitry.adapters.perplexity import SONAR_MODELS, PerplexityAdapter  # noqa: E402
from circuitry.adapters.replicate import ReplicateAdapter  # noqa: E402
from circuitry.curl_support import (  # noqa: E402
    _MAX_CONFIG_BYTES,
    _curl_config_file,
    _validate_no_control_chars,
    curl_failure_message,
    parse_error_body,
    parse_error_code,
)
from circuitry.default_models import unknown_default_model_hint  # noqa: E402

OUTPUT = (
    Path(__file__).resolve().parent.parent
    / "crates"
    / "electricity-adapters"
    / "tests"
    / "golden"
    / "adapter_corpus.json"
)


# ---------------------------------------------------------------------
# Options encoding: a plain JSON shape both this generator and the
# Rust replay build a real `GenerateOptions`/`GenerateOptions` from.
# `temperature` may be the literal string `"NaN"` -- the one non-JSON-
# standard float this corpus needs to round-trip; every other field
# stays within strict JSON (int/float/str/bool/null/list/dict).
# ---------------------------------------------------------------------


def _options_from_json(spec: dict[str, Any]) -> GenerateOptions:
    temperature = spec.get("temperature")
    if temperature == "NaN":
        temperature = float("nan")
    messages = tuple(
        ChatMessage(role=m["role"], content=m["content"]) for m in spec.get("messages", [])
    )
    images = tuple(
        ImageInput(
            data=bytes.fromhex(img["data_hex"]) if img.get("data_hex") is not None else None,
            url=img.get("url"),
            media_type=img.get("media_type") or "",
        )
        for img in spec.get("images", [])
    )
    return GenerateOptions(
        temperature=temperature,
        max_tokens=spec.get("max_tokens"),
        stop=tuple(spec.get("stop", [])),
        params=spec.get("params", {}),
        deterministic=spec.get("deterministic", False),
        messages=messages,
        images=images,
    )


def _retry_info_json(exc: BaseException) -> dict[str, Any]:
    if isinstance(exc, AdapterCallError):
        info = exc.retry_info
        error_code = exc.error_code
    else:
        info = classify_curl_exit(0, "")
        error_code = None
    return {
        "retryable": info.retryable,
        "status": info.status,
        "retry_after": info.retry_after,
        "error_code": error_code,
    }


def _sources_json(result: GenerateResult) -> dict[str, Any]:
    """What only an adapter with sources reports (`perplexity`)."""
    if result.citations is None:
        return {}
    return {"cost_usd": result.cost_usd, "citations": list(result.citations)}


def _fake_completed(returncode: int, stdout: str, stderr: str) -> CompletedProcess[str]:
    return CompletedProcess(args=["curl"], returncode=returncode, stdout=stdout, stderr=stderr)


def _call_generate(
    module_path: str,
    build_call: Any,
    *,
    returncode: int = 0,
    stdout: str = "{}",
    stderr: str = "",
) -> tuple[dict[str, Any], dict[str, Any]]:
    """Patches `<module_path>.run_curl`, invokes *build_call* (a
    zero-arg callable that runs `adapter.generate(...)`), and returns
    `(captured_run_curl_kwargs, result_json)`.
    """
    captured: dict[str, Any] = {}

    def fake_run_curl(**kwargs: Any) -> CompletedProcess[str]:
        captured.update(kwargs)
        return _fake_completed(returncode, stdout, stderr)

    with mock.patch(f"{module_path}.run_curl", fake_run_curl):
        try:
            result = build_call()
            result_json: dict[str, Any] = {
                "ok": True,
                "text": result.text,
                "raw": result.raw,
                "tokens_sent": result.tokens_sent,
                "tokens_received": result.tokens_received,
                "tokens_cached_in": result.tokens_cached_in,
                "tokens_cache_write": result.tokens_cache_write,
                "finish_reason": result.finish_reason,
                "warnings": list(result.warnings),
                **_sources_json(result),
            }
        except Exception as exc:
            result_json = {
                "ok": False,
                "class": type(exc).__name__,
                "message": str(exc),
                "retry": _retry_info_json(exc),
            }
    return captured, result_json


def _call_generate_streaming(
    module_path: str,
    build_call: Any,
    *,
    returncode: int = 0,
    stdout: str = "{}",
    stderr: str = "",
) -> dict[str, Any]:
    """Like [`_call_generate`], but patches `<module_path>.
    run_curl_streaming` instead of `run_curl` -- each adapter's own
    streaming entry point parses its *final* result from the complete
    scripted *stdout* the exact same way the non-streamed path parses
    its one JSON object (`on_line`'s only job is a progress callback
    this corpus never drives), so the result this returns is directly
    comparable with what the non-streamed path would give the same
    adapter for the same scripted body.
    """

    def fake_run_curl_streaming(**kwargs: Any) -> CompletedProcess[str]:
        # `chat_completion`'s own `StreamAssembly.saw_data_line` (the
        # OpenAI-compatible family's/`openai`'s own flag for "answered
        # with SSE at all, vs. one plain JSON body") is set only by
        # `on_line`, never derived from the final body after the fact --
        # so a scripted SSE body has to be replayed through it line by
        # line here, the same way a real streaming call would deliver it.
        on_line = kwargs.get("on_line")
        if on_line is not None:
            for line in stdout.splitlines():
                on_line(line)
        return _fake_completed(returncode, stdout, stderr)

    with mock.patch(f"{module_path}.run_curl_streaming", fake_run_curl_streaming):
        try:
            result = build_call()
            result_json: dict[str, Any] = {
                "ok": True,
                "text": result.text,
                "raw": result.raw,
                "tokens_sent": result.tokens_sent,
                "tokens_received": result.tokens_received,
                "tokens_cached_in": result.tokens_cached_in,
                "tokens_cache_write": result.tokens_cache_write,
                "finish_reason": result.finish_reason,
                "warnings": list(result.warnings),
                **_sources_json(result),
            }
        except Exception as exc:
            result_json = {
                "ok": False,
                "class": type(exc).__name__,
                "message": str(exc),
                "retry": _retry_info_json(exc),
            }
    return result_json


# ---------------------------------------------------------------------
# 1. Pure helpers (`curl_support.py`).
# ---------------------------------------------------------------------


def _parse_error_body_cases() -> list[dict[str, Any]]:
    bodies = [
        "",
        "   ",
        '{"error": {"message": "Invalid API Key"}}',
        '{"error": {"message": ""}}',
        '{"error": "model \\"m\\" not found, try pulling it first"}',
        '{"error": {}}',
        '{"unrelated": "field"}',
        "not json at all {",
        "x" * 250,
        "é" * 250,
        "[1, 2, 3]",
        "null",
    ]
    return [{"stdout": body, "expected": parse_error_body(body)} for body in bodies]


def _parse_error_code_cases() -> list[dict[str, Any]]:
    bodies = [
        "",
        '{"error": {"code": "guardrail_violation", "message": "nope"}}',
        '{"error": {"code": null, "type": "overloaded_error"}}',
        '{"error": {"code": 5}}',
        '{"error": "model not found"}',
        '{"error": {"code": "", "type": "overloaded_error"}}',
        '{"error": {"type": ""}}',
        "not json at all {",
        '{"error": [1, 2, 3]}',
        "null",
    ]
    return [{"stdout": body, "expected": parse_error_code(body)} for body in bodies]


def _curl_failure_message_cases() -> list[dict[str, Any]]:
    cases = [
        {
            "source": "ollama",
            "model": None,
            "url": "http://localhost:11434/api/generate",
            "returncode": 7,
            "stdout": "",
            "stderr": "",
            "hint": "Ollama at http://localhost:11434 is not reachable.",
            "secrets": (),
        },
        {
            "source": "OpenAI-compatible",
            "model": "m",
            "url": "http://127.0.0.1:1/v1/chat/completions?api_key=s3cr3t",
            "returncode": 22,
            "stdout": '{"error": {"message": "bad key s3cr3t"}}',
            "stderr": "",
            "hint": "",
            "secrets": ("s3cr3t",),
        },
        {
            "source": "openai",
            "model": "gpt",
            "url": "https://api.openai.com/v1/chat/completions",
            "returncode": 22,
            "stdout": "",
            "stderr": "curl: (22) The requested URL returned error: 401",
            "hint": "",
            "secrets": ("sk-live-abc",),
        },
        {
            "source": "watsonx-iam",
            "model": None,
            "url": "http://user:pass@127.0.0.1:1/identity/token",
            "returncode": 7,
            "stdout": "",
            "stderr": "",
            "hint": "",
            "secrets": ("apikey123",),
        },
    ]
    out = []
    for case in cases:
        expected = curl_failure_message(
            source=case["source"],
            model=case["model"],
            url=case["url"],
            returncode=case["returncode"],
            stdout=case["stdout"],
            stderr=case["stderr"],
            hint=case["hint"],
            secrets=case["secrets"],
        )
        out.append({**case, "secrets": list(case["secrets"]), "expected": expected})
    return out


def _control_char_cases() -> list[dict[str, Any]]:
    values = [
        ("url", "http://example.com/ok"),
        ("url", "http://example.com/\r\nbad"),
        ("header name", "X-Good"),
        ("header name", "X-Bad\n"),
        ("header value", "fine"),
        ("header value", "bad\0value"),
    ]
    cases = []
    for label, value in values:
        try:
            _validate_no_control_chars(value, label)
            error = None
        except ValueError as exc:
            error = str(exc)
        cases.append({"label": label, "value": value, "error": error})
    return cases


def _config_size_cases() -> list[dict[str, Any]]:
    small = [("Content-Type", "application/json")]
    huge = [("X-Big", "x" * 70_000)]
    cases = []
    for headers in (small, huge):
        for proxy_url in (None, "http://proxy.corp:3128"):
            config_bytes = _curl_config_file(
                "http://example.com/x", headers, proxy_url=proxy_url
            ).encode()
            over = len(config_bytes) > _MAX_CONFIG_BYTES
            cases.append(
                {
                    "headers": [list(h) for h in headers],
                    "proxy_url": proxy_url,
                    "config_bytes": len(config_bytes),
                    "over_limit": over,
                }
            )
    return cases


# ---------------------------------------------------------------------
# 2. Native Ollama: request building and outcome interpretation.
# ---------------------------------------------------------------------


def _ollama_request_cases() -> list[dict[str, Any]]:
    specs: list[dict[str, Any]] = [
        {"model": "m", "prompt": "hello", "options": {}},
        {
            "model": "m",
            "prompt": "hello",
            "options": {
                "temperature": 0.2,
                "max_tokens": 50,
                "stop": ["END"],
                "deterministic": True,
                "params": {"num_ctx": 4096, "format": "json", "keep_alive": "5m", "think": False},
            },
        },
        {
            "model": "m",
            "prompt": "hello",
            "options": {
                "messages": [
                    {"role": "system", "content": "sys"},
                    {"role": "user", "content": "hi"},
                    {"role": "assistant", "content": "hi back"},
                    {"role": "tool", "content": "tool out"},
                ],
            },
        },
        {
            "model": "m",
            "prompt": "hello",
            "options": {
                "messages": [{"role": "user", "content": "hi"}],
                "images": [{"data_hex": "89504e47", "media_type": "image/png", "url": None}],
            },
        },
        {
            "model": "m",
            "prompt": "hello",
            "options": {
                "messages": [{"role": "system", "content": "sys"}],
                "images": [{"data_hex": "ff", "media_type": "image/png", "url": None}],
            },
        },
        {
            "model": "",
            "prompt": "héllo wörld",
            "options": {
                "params": {"seed": 7},
                "deterministic": True,
            },
        },
        {
            "model": "m",
            "prompt": "hi",
            "options": {"temperature": "NaN"},
        },
        {
            "model": "m",
            "prompt": "hi",
            "options": {
                "params": {"format": {"type": "object", "properties": {}}},
            },
        },
    ]
    cases = []
    for spec in specs:
        adapter = OllamaAdapter(base_url="http://localhost:11434", streams=False)
        options = _options_from_json(spec["options"])
        captured, _result = _call_generate(
            "circuitry.adapters.ollama",
            lambda a=adapter, m=spec["model"], p=spec["prompt"], o=options: a.generate(
                model=m, prompt=p, options=o
            ),
        )
        cases.append(
            {
                "spec": spec,
                "url": captured.get("url"),
                "headers": captured.get("headers"),
                "data": captured.get("data"),
            }
        )
    return cases


def _ollama_outcome_cases() -> list[dict[str, Any]]:
    scripted = [
        (0, '{"response": " hi ", "prompt_eval_count": 3, "eval_count": 5, "done_reason": "stop"}', ""),
        (0, '{"message": {"content": "chat reply"}}', ""),
        (0, "<html>not json</html>", ""),
        (0, "[1,2,3]", ""),
        (
            22,
            '{"error": "model \\"m\\" not found, try pulling it first"}',
            "curl: (22) The requested URL returned error: 404",
        ),
        (22, '{"error": {"message": "bad request"}}', "curl: (22) The requested URL returned error: 400"),
        # Issue #660: ollama's own body is always flat (`{"error": "..."}`),
        # so it never carries a code by the generic rule -- pinned here
        # rather than left to the shared assertion to notice by omission.
        (22, '{"error": "model not found"}', "curl: (22) The requested URL returned error: 404"),
        (7, "", ""),
        (28, "", ""),
        (52, "", ""),
        (6, "", ""),
        (35, "", ""),
        (60, "", ""),
        # Issue #778: a refused port whose authority ends at a valid
        # port number (`443`) hides a second `@` -- and a real host --
        # behind it. The "not reachable" hint and the failure's own
        # `url=` field must both name only the part after the LAST
        # `@`, never the port-shaped credential fragment (`443/ss`) in
        # between.
        (7, "", "", "http://127.0.0.1:443/ss@localhost:11434"),
    ]
    cases = []
    for scripted_case in scripted:
        returncode, stdout, stderr = scripted_case[:3]
        base_url = scripted_case[3] if len(scripted_case) > 3 else "http://localhost:11434"
        adapter = OllamaAdapter(base_url=base_url, streams=False)
        _captured, result = _call_generate(
            "circuitry.adapters.ollama",
            lambda a=adapter: a.generate(model="m", prompt="hi", timeout_seconds=30),
            returncode=returncode,
            stdout=stdout,
            stderr=stderr,
        )
        cases.append(
            {
                "returncode": returncode,
                "stdout": stdout,
                "stderr": stderr,
                "model": "m",
                "timeout_seconds": 30,
                "base_url": base_url,
                "result": result,
            }
        )
    return cases


def _ollama_streaming_outcome_cases() -> list[dict[str, Any]]:
    """Issue #676: the streaming entry point's own outcome handling --
    same scripted shapes as [`_ollama_outcome_cases`], fed through
    `_curl_json_streaming` (`streams=True`) instead, so a case here
    whose final text/tokens/finish_reason match a same-named case
    there pins that the two parsing paths agree.
    """
    scripted = [
        # success: two NDJSON deltas, then the final `done: true` line.
        (
            0,
            (
                '{"message": {"content": "hi "}}\n'
                '{"message": {"content": "there"}, "done": true, '
                '"prompt_eval_count": 3, "eval_count": 5, "done_reason": "stop"}\n'
            ),
            "",
        ),
        # length: Ollama's own `done_reason` for a budget cutoff.
        (
            0,
            (
                '{"message": {"content": "hi"}}\n'
                '{"message": {"content": ""}, "done": true, '
                '"prompt_eval_count": 3, "eval_count": 2, "done_reason": "length"}\n'
            ),
            "",
        ),
        # an HTTP error body -- curl's own generic HTTP-failure exit.
        (22, '{"error": "model \\"m\\" not found, try pulling it first"}', "curl: (22) The requested URL returned error: 404"),
        # a disconnect after two deltas: curl's own mid-stream drop exit,
        # whatever the model had already answered still in stdout.
        (
            18,
            '{"message": {"content": "hi "}}\n{"message": {"content": "there"}}\n',
            "curl: (18) transfer closed with outstanding read data remaining",
        ),
        # an incomplete stream: curl exited 0, but no line ever carried
        # `done: true` -- classified the same as the disconnect above.
        (0, '{"message": {"content": "hi"}}\n{"message": {"content": " there"}}\n', ""),
        # a timeout: curl's own `--max-time` exit, nothing received yet.
        (28, "", ""),
    ]
    cases = []
    for returncode, stdout, stderr in scripted:
        adapter = OllamaAdapter(base_url="http://localhost:11434", streams=True)
        result = _call_generate_streaming(
            "circuitry.adapters.ollama",
            lambda a=adapter: a.generate(model="m", prompt="hi", timeout_seconds=30),
            returncode=returncode,
            stdout=stdout,
            stderr=stderr,
        )
        cases.append(
            {
                "returncode": returncode,
                "stdout": stdout,
                "stderr": stderr,
                "model": "m",
                "timeout_seconds": 30,
                "base_url": "http://localhost:11434",
                "result": result,
            }
        )
    return cases


# ---------------------------------------------------------------------
# 3. The OpenAI-compatible family (via `lmstudio`, no API key, so the
#    request/response shapes are isolated from the key-env precheck).
# ---------------------------------------------------------------------


def _openai_compat_request_cases() -> list[dict[str, Any]]:
    specs: list[dict[str, Any]] = [
        {"model": "m", "prompt": "hello", "options": {}},
        {
            "model": "m",
            "prompt": "hello",
            "options": {
                "messages": [{"role": "tool", "content": "tool out"}],
                "temperature": 0.5,
                "max_tokens": 10,
                "stop": ["END"],
                "params": {"model": "override", "seed": 1},
            },
        },
        {
            "model": "m",
            "prompt": "hello",
            "options": {
                "messages": [{"role": "user", "content": "describe"}],
                "images": [{"data_hex": "89504e47", "media_type": "image/png", "url": None}],
            },
        },
        {
            "model": "m",
            "prompt": "hello",
            "options": {"deterministic": True},
        },
    ]
    cases = []
    for spec in specs:
        adapter = LMStudioAdapter(base_url="http://localhost:1234/v1", streams=False)
        options = _options_from_json(spec["options"])
        captured, _result = _call_generate(
            "circuitry.adapters._openai_compat",
            lambda a=adapter, m=spec["model"], p=spec["prompt"], o=options: a.generate(
                model=m, prompt=p, options=o
            ),
        )
        cases.append(
            {
                "spec": spec,
                "url": captured.get("url"),
                "headers": captured.get("headers"),
                "data": captured.get("data"),
            }
        )
    return cases


def _openai_compat_outcome_cases() -> list[dict[str, Any]]:
    scripted = [
        (0, '{"choices": [{"message": {"content": " hi "}, "finish_reason": "stop"}], "usage": {"prompt_tokens": 3, "completion_tokens": 5}}', ""),
        (0, '{"choices": []}', ""),
        (0, "not json", ""),
        # Issue #627: a truthy non-dict `usage` raises, same as `usage_tokens`'s own callers.
        (0, '{"choices": [{"message": {"content": "hi"}}], "usage": "x"}', ""),
        (
            22,
            '{"error": {"message": "Invalid API Key"}}',
            "curl: (22) The requested URL returned error: 401",
        ),
        # Issue #660: error.code, else error.type.
        (
            22,
            '{"error": {"code": "guardrail_violation", "message": "blocked"}}',
            "curl: (22) The requested URL returned error: 400",
        ),
        (
            22,
            '{"error": {"code": null, "type": "server_error"}}',
            "curl: (22) The requested URL returned error: 503",
        ),
        (29, "", ""),
    ]
    cases = []
    for returncode, stdout, stderr in scripted:
        adapter = LMStudioAdapter(base_url="http://localhost:1234/v1", streams=False)
        _captured, result = _call_generate(
            "circuitry.adapters._openai_compat",
            lambda a=adapter: a.generate(model="m", prompt="hi", timeout_seconds=30),
            returncode=returncode,
            stdout=stdout,
            stderr=stderr,
        )
        cases.append(
            {
                "returncode": returncode,
                "stdout": stdout,
                "stderr": stderr,
                "model": "m",
                "result": result,
            }
        )
    return cases


def _openai_compat_streaming_outcome_cases() -> list[dict[str, Any]]:
    """Issue #676: the SSE streaming entry point's own outcome handling,
    the OpenAI-compatible family's own version of
    [`_ollama_streaming_outcome_cases`].
    """
    scripted = [
        (
            0,
            (
                'data: {"choices": [{"delta": {"content": "hi "}}]}\n'
                'data: {"choices": [{"delta": {"content": "there"}, "finish_reason": "stop"}], '
                '"usage": {"prompt_tokens": 3, "completion_tokens": 5}}\n'
                "data: [DONE]\n"
            ),
            "",
        ),
        (
            0,
            (
                'data: {"choices": [{"delta": {"content": "hi"}}]}\n'
                'data: {"choices": [{"delta": {"content": ""}, "finish_reason": "length"}], '
                '"usage": {"prompt_tokens": 3, "completion_tokens": 2}}\n'
                "data: [DONE]\n"
            ),
            "",
        ),
        (
            22,
            '{"error": {"message": "Invalid API Key"}}',
            "curl: (22) The requested URL returned error: 401",
        ),
        (
            18,
            (
                'data: {"choices": [{"delta": {"content": "hi "}}]}\n'
                'data: {"choices": [{"delta": {"content": "there"}}]}\n'
            ),
            "curl: (18) transfer closed with outstanding read data remaining",
        ),
        (0, 'data: {"choices": [{"delta": {"content": "hi"}}]}\n', ""),
        (28, "", ""),
    ]
    cases = []
    for returncode, stdout, stderr in scripted:
        adapter = LMStudioAdapter(base_url="http://localhost:1234/v1", streams=True)
        result = _call_generate_streaming(
            "circuitry.adapters._openai_compat",
            lambda a=adapter: a.generate(model="m", prompt="hi", timeout_seconds=30),
            returncode=returncode,
            stdout=stdout,
            stderr=stderr,
        )
        cases.append(
            {"returncode": returncode, "stdout": stdout, "stderr": stderr, "model": "m", "result": result}
        )
    return cases


# ---------------------------------------------------------------------
# 4. `openai` -- the own-file response coercion (`max_completion_tokens`,
#    `int(x)`-coerced usage counts).
# ---------------------------------------------------------------------


def _openai_request_cases() -> list[dict[str, Any]]:
    """Issue #515: `openai` had an outcome-
    interpretation case but no request-building one -- its own
    `max_completion_tokens`/deterministic-`seed` placement, distinct
    from the rest of the OpenAI-compatible family, was untested here."""
    specs: list[dict[str, Any]] = [
        {"model": "m", "prompt": "hello", "options": {}},
        {
            "model": "m",
            "prompt": "hello",
            "options": {
                "messages": [{"role": "tool", "content": "tool out"}],
                "temperature": 0.5,
                "max_tokens": 10,
                "stop": ["END"],
            },
        },
        {
            "model": "m",
            "prompt": "hello",
            "options": {"deterministic": True},
        },
        {
            "model": "m",
            "prompt": "hello",
            "options": {"params": {"seed": 7}, "deterministic": True},
        },
    ]
    cases = []
    for spec in specs:
        adapter = OpenAIAdapter(base_url="https://api.openai.com/v1", streams=False)
        options = _options_from_json(spec["options"])
        with mock.patch.dict("os.environ", {"OPENAI_API_KEY": "circuitry-test-fake-key"}):
            captured, _result = _call_generate(
                "circuitry.adapters.openai",
                lambda a=adapter, m=spec["model"], p=spec["prompt"], o=options: a.generate(
                    model=m, prompt=p, options=o
                ),
            )
        cases.append(
            {
                "spec": spec,
                "url": captured.get("url"),
                "headers": captured.get("headers"),
                "data": captured.get("data"),
            }
        )
    return cases


def _openai_outcome_cases() -> list[dict[str, Any]]:
    scripted = [
        (
            0,
            ('{"choices": [{"message": {"content": "hi"}, "finish_reason": "stop"}], '
            '"usage": {"prompt_tokens": "7", "completion_tokens": 7.9}}'),
            "",
        ),
        (
            0,
            '{"choices": [{"message": {"content": "hi"}}], "usage": {"prompt_tokens": true}}',
            "",
        ),
        (
            0,
            '{"choices": [{"message": {"content": "hi"}}], "usage": {"prompt_tokens": "x"}}',
            "",
        ),
        (
            0,
            ('{"choices": [{"message": {"content": "hi"}, "finish_reason": "stop"}], '
            '"usage": {"prompt_tokens": 100, "completion_tokens": 2, '
            '"prompt_tokens_details": {"cached_tokens": 96.0}}}'),
            "",
        ),
        (
            0,
            ('{"choices": [{"message": {"content": "hi"}, "finish_reason": "stop"}], '
            '"usage": {"prompt_tokens": 100, "completion_tokens": 2, '
            '"prompt_tokens_details": {"cached_tokens": "96"}}}'),
            "",
        ),
        (22, '{"error": {"message": "bad key"}}', "curl: (22) The requested URL returned error: 401"),
        # Issue #660.
        (
            22,
            '{"error": {"code": "context_length_exceeded", "message": "too long"}}',
            "curl: (22) The requested URL returned error: 400",
        ),
    ]
    cases = []
    for returncode, stdout, stderr in scripted:
        adapter = OpenAIAdapter(base_url="https://api.openai.com/v1", streams=False)
        with mock.patch.dict("os.environ", {"OPENAI_API_KEY": "circuitry-test-fake-key"}):
            _captured, result = _call_generate(
                "circuitry.adapters.openai",
                lambda a=adapter: a.generate(model="m", prompt="hi", timeout_seconds=30),
                returncode=returncode,
                stdout=stdout,
                stderr=stderr,
            )
        cases.append(
            {"returncode": returncode, "stdout": stdout, "stderr": stderr, "model": "m", "result": result}
        )
    return cases


def _openai_streaming_outcome_cases() -> list[dict[str, Any]]:
    """Issue #676: `openai`'s own `stream_options.include_usage` SSE
    stream, the same shapes [`_openai_compat_streaming_outcome_cases`]
    exercises for the rest of the family.
    """
    scripted = [
        (
            0,
            (
                'data: {"choices": [{"delta": {"content": "hi "}}]}\n'
                'data: {"choices": [{"delta": {"content": "there"}, "finish_reason": "stop"}], '
                '"usage": {"prompt_tokens": 3, "completion_tokens": 5}}\n'
                "data: [DONE]\n"
            ),
            "",
        ),
        (
            0,
            (
                'data: {"choices": [{"delta": {"content": "hi"}}]}\n'
                'data: {"choices": [{"delta": {"content": ""}, "finish_reason": "length"}], '
                '"usage": {"prompt_tokens": 3, "completion_tokens": 2}}\n'
                "data: [DONE]\n"
            ),
            "",
        ),
        (22, '{"error": {"message": "bad key"}}', "curl: (22) The requested URL returned error: 401"),
        (
            18,
            (
                'data: {"choices": [{"delta": {"content": "hi "}}]}\n'
                'data: {"choices": [{"delta": {"content": "there"}}]}\n'
            ),
            "curl: (18) transfer closed with outstanding read data remaining",
        ),
        (0, 'data: {"choices": [{"delta": {"content": "hi"}}]}\n', ""),
        (28, "", ""),
    ]
    cases = []
    for returncode, stdout, stderr in scripted:
        adapter = OpenAIAdapter(base_url="https://api.openai.com/v1", streams=True)
        with mock.patch.dict("os.environ", {"OPENAI_API_KEY": "circuitry-test-fake-key"}):
            result = _call_generate_streaming(
                "circuitry.adapters.openai",
                lambda a=adapter: a.generate(model="m", prompt="hi", timeout_seconds=30),
                returncode=returncode,
                stdout=stdout,
                stderr=stderr,
            )
        cases.append(
            {"returncode": returncode, "stdout": stdout, "stderr": stderr, "model": "m", "result": result}
        )
    return cases


# ---------------------------------------------------------------------
# 5. `anthropic` -- system hoisting, image-before-text, token coercion.
# ---------------------------------------------------------------------


def _anthropic_request_cases() -> list[dict[str, Any]]:
    specs: list[dict[str, Any]] = [
        {"options": {}},
        {
            "options": {
                "messages": [
                    {"role": "system", "content": "be nice"},
                    {"role": "user", "content": "hi"},
                    {"role": "tool", "content": "tool out"},
                ],
                "stop": ["END"],
                "temperature": 0.3,
            },
        },
        {"options": {"messages": [{"role": "system", "content": "only system"}]}},
        {
            "options": {
                "messages": [{"role": "user", "content": "describe"}],
                "images": [{"data_hex": "89504e47", "media_type": "image/png", "url": None}],
            },
        },
        {"options": {"max_tokens": 50}},
    ]
    cases = []
    for spec in specs:
        adapter = AnthropicAdapter(base_url="https://api.anthropic.com", max_tokens=4096, streams=False)
        options = _options_from_json(spec["options"])
        with mock.patch.dict("os.environ", {"ANTHROPIC_API_KEY": "circuitry-test-fake-key"}):
            captured, _result = _call_generate(
                "circuitry.adapters.anthropic",
                lambda a=adapter, o=options: a.generate(model="m", prompt="hi", options=o),
            )
        cases.append(
            {
                "spec": spec,
                "url": captured.get("url"),
                "headers": captured.get("headers"),
                "data": captured.get("data"),
            }
        )
    return cases


def _anthropic_outcome_cases() -> list[dict[str, Any]]:
    scripted = [
        (
            0,
            ('{"content": [{"type": "text", "text": " hi "}], "usage": {"input_tokens": 3, '
            '"output_tokens": 5}, "stop_reason": "end_turn"}'),
            "",
        ),
        (
            0,
            ('{"content": [{"type": "text", "text": "a"}, {"type": "text", "text": "b"}], '
            '"stop_reason": "max_tokens"}'),
            "",
        ),
        (
            0,
            ('{"content": [{"type": "text", "text": "hi"}], "usage": {"input_tokens": 3.0, '
            '"output_tokens": 5, "cache_read_input_tokens": 100, '
            '"cache_creation_input_tokens": 20}, "stop_reason": "end_turn"}'),
            "",
        ),
        (
            0,
            ('{"content": [{"type": "text", "text": "hi"}], "usage": {"input_tokens": "3", '
            '"output_tokens": 5, "cache_read_input_tokens": 100, '
            '"cache_creation_input_tokens": 20}, "stop_reason": "end_turn"}'),
            "",
        ),
        (22, '{"error": {"message": "overloaded"}}', "curl: (22) The requested URL returned error: 529"),
        # Issue #660: anthropic bodies only ever carry `type`, never `code`.
        (
            22,
            '{"type": "error", "error": {"type": "overloaded_error", "message": "Overloaded"}}',
            "curl: (22) The requested URL returned error: 529",
        ),
    ]
    cases = []
    for returncode, stdout, stderr in scripted:
        adapter = AnthropicAdapter(base_url="https://api.anthropic.com", max_tokens=4096, streams=False)
        with mock.patch.dict("os.environ", {"ANTHROPIC_API_KEY": "circuitry-test-fake-key"}):
            _captured, result = _call_generate(
                "circuitry.adapters.anthropic",
                lambda a=adapter: a.generate(model="m", prompt="hi"),
                returncode=returncode,
                stdout=stdout,
                stderr=stderr,
            )
        cases.append(
            {"returncode": returncode, "stdout": stdout, "stderr": stderr, "model": "m", "result": result}
        )
    return cases


def _anthropic_streaming_outcome_cases() -> list[dict[str, Any]]:
    """Issue #676: Anthropic's own SSE event stream (`message_start`/
    `content_block_delta`/`message_delta`/`message_stop`), the same
    shapes [`_ollama_streaming_outcome_cases`] exercises for NDJSON.
    """
    scripted = [
        (
            0,
            (
                'data: {"type": "message_start", "message": {"usage": {"input_tokens": 3}}}\n'
                'data: {"type": "content_block_delta", "delta": {"text": "hi "}}\n'
                'data: {"type": "content_block_delta", "delta": {"text": "there"}}\n'
                'data: {"type": "message_delta", "delta": {"stop_reason": "end_turn"}, '
                '"usage": {"output_tokens": 5}}\n'
                'data: {"type": "message_stop"}\n'
            ),
            "",
        ),
        (
            0,
            (
                'data: {"type": "message_start", "message": {"usage": {"input_tokens": 3}}}\n'
                'data: {"type": "content_block_delta", "delta": {"text": "hi"}}\n'
                'data: {"type": "message_delta", "delta": {"stop_reason": "max_tokens"}, '
                '"usage": {"output_tokens": 2}}\n'
                'data: {"type": "message_stop"}\n'
            ),
            "",
        ),
        (
            22,
            '{"type": "error", "error": {"type": "overloaded_error", "message": "Overloaded"}}',
            "curl: (22) The requested URL returned error: 529",
        ),
        (
            18,
            (
                'data: {"type": "content_block_delta", "delta": {"text": "hi "}}\n'
                'data: {"type": "content_block_delta", "delta": {"text": "there"}}\n'
            ),
            "curl: (18) transfer closed with outstanding read data remaining",
        ),
        (0, 'data: {"type": "content_block_delta", "delta": {"text": "hi"}}\n', ""),
        (28, "", ""),
    ]
    cases = []
    for returncode, stdout, stderr in scripted:
        adapter = AnthropicAdapter(
            base_url="https://api.anthropic.com", max_tokens=4096, streams=True
        )
        with mock.patch.dict("os.environ", {"ANTHROPIC_API_KEY": "circuitry-test-fake-key"}):
            result = _call_generate_streaming(
                "circuitry.adapters.anthropic",
                lambda a=adapter: a.generate(model="m", prompt="hi"),
                returncode=returncode,
                stdout=stdout,
                stderr=stderr,
            )
        cases.append(
            {"returncode": returncode, "stdout": stdout, "stderr": stderr, "model": "m", "result": result}
        )
    return cases


# ---------------------------------------------------------------------
# 6. `replicate` -- its own non-OpenAI-compatible wire shape.
# ---------------------------------------------------------------------


def _replicate_request_cases() -> list[dict[str, Any]]:
    cases = []
    adapter = ReplicateAdapter(base_url="https://api.replicate.com/v1")
    with mock.patch.dict("os.environ", {"REPLICATE_API_TOKEN": "circuitry-test-fake-token"}):
        captured, _result = _call_generate(
            "circuitry.adapters.replicate",
            lambda a=adapter: a.generate(model="meta/llama", prompt="hi", timeout_seconds=90),
        )
    cases.append(
        {
            "model": "meta/llama",
            "timeout_seconds": 90,
            "url": captured.get("url"),
            "headers": captured.get("headers"),
            "data": captured.get("data"),
        }
    )
    return cases


def _replicate_outcome_cases() -> list[dict[str, Any]]:
    scripted = [
        (0, '{"status": "succeeded", "output": ["a", "b", "c"]}', ""),
        (0, '{"status": "succeeded", "output": "plain"}', ""),
        (0, '{"status": "processing", "id": "abc123"}', ""),
        (0, '{"status": "failed", "error": "boom"}', ""),
        (22, '{"detail": "unauthorized"}', "curl: (22) The requested URL returned error: 401"),
        # Issue #660: replicate's problem-details body has neither
        # `error.code` nor `error.type` by the generic rule.
        (22, '{"error": {"message": "rate limited"}}', "curl: (22) The requested URL returned error: 429"),
        # Issue #515: a non-string `id` reprs as Python shows it
        # (`None`, not the Rust port's old `'?'`).
        (0, '{"status": "processing", "id": null}', ""),
        # A non-string `status` with no `error` key -- `err = raw.get("error")
        # or status` falls through to `status` itself (`None`), formatted
        # with plain `str()`.
        (0, '{"status": null}', ""),
    ]
    cases = []
    for returncode, stdout, stderr in scripted:
        adapter = ReplicateAdapter(base_url="https://api.replicate.com/v1")
        with mock.patch.dict("os.environ", {"REPLICATE_API_TOKEN": "circuitry-test-fake-token"}):
            _captured, result = _call_generate(
                "circuitry.adapters.replicate",
                lambda a=adapter: a.generate(model="meta/llama", prompt="hi", timeout_seconds=90),
                returncode=returncode,
                stdout=stdout,
                stderr=stderr,
            )
        cases.append(
            {
                "returncode": returncode,
                "stdout": stdout,
                "stderr": stderr,
                "model": "meta/llama",
                "wait": 60,
                "result": result,
            }
        )
    return cases


# ---------------------------------------------------------------------
# 7. `perplexity` (issue #1064): the Agent API's own request and reply.
# ---------------------------------------------------------------------


def _perplexity_request_cases() -> list[dict[str, Any]]:
    turns = [
        {"role": "system", "content": "be nice"},
        {"role": "user", "content": "describe"},
        {"role": "tool", "content": "tool out"},
    ]
    images = [
        {"data_hex": "89504e47", "media_type": "image/png", "url": None},
        {"data_hex": None, "media_type": None, "url": "https://example.com/a.png"},
    ]
    filters = {
        "last_updated_after_filter": "01/01/2026",
        "top_p": 0.5,
        "search_domain_filter": ["example.com", "-example.org"],
    }
    location = {"country": "FR", "city": "Lyon"}
    located = {
        "web_search_options": {"search_context_size": "low", "user_location": location},
        "top_p": 0.5,
    }
    specs: list[dict[str, Any]] = [
        *({"model": name, "options": {}} for name in SONAR_MODELS),
        {"model": "openai/gpt-6-luna", "options": {}},
        {"model": "sonar", "options": {"messages": turns, "temperature": 0.3, "max_tokens": 50}},
        {"model": "sonar", "options": {"messages": turns, "images": images}},
        {"model": "sonar", "options": {"messages": turns[:1], "images": images[1:]}},
        {"model": "sonar", "options": {"params": filters}},
        {"model": "sonar-pro", "options": {"params": filters}},
        {"model": "sonar-pro", "options": {"params": {"num_search_results": 3}}},
        {"model": "sonar", "options": {"params": {"tools": [], **filters}}},
        {
            "model": "sonar-deep-research",
            "options": {"max_tokens": 5, "params": {"effort": "low", "max_output_tokens": 9}},
        },
        {
            "model": "sonar-deep-research",
            "options": {"max_tokens": 5, "params": {"reasoning_effort": "high", "top_p": 0.5}},
        },
        {
            "model": "sonar",
            "options": {
                "params": {"reasoning": {"effort": "low"}, "reasoning_effort": "high", "tools": []}
            },
        },
        {
            "model": "sonar",
            "options": {"params": {"web_search_options": {"user_location": location}, **filters}},
        },
        {"model": "sonar-pro", "options": {"params": located}},
        {"model": "sonar", "options": {"params": {"tools": [], **located}}},
        {"model": "sonar", "options": {"params": {"web_search_options": "x"}}},
    ]
    cases = []
    for spec in specs:
        adapter = PerplexityAdapter(streams=False)
        options = _options_from_json(spec["options"])
        with mock.patch.dict("os.environ", {"PERPLEXITY_API_KEY": "circuitry-test-fake-key"}):
            captured, _result = _call_generate(
                "circuitry.adapters.perplexity",
                lambda a=adapter, m=spec["model"], o=options: a.generate(
                    model=m, prompt="hi", options=o
                ),
            )
        cases.append(
            {
                "spec": spec,
                "url": captured.get("url"),
                "headers": captured.get("headers"),
                "data": captured.get("data"),
            }
        )
    return cases


def _perplexity_outcome_cases() -> list[dict[str, Any]]:
    """`stream` says which of the two ways of calling curl a case went
    through; the same reading of a reply serves both."""
    message = {"type": "message", "content": [{"type": "output_text", "text": " hi[1] "}]}
    sources = [
        {"id": 2, "url": "https://example.com/b", "title": "B", "date": None, "snippet": "s"},
        {"id": 1, "url": "https://example.com/a", "title": "A", "date": "2026-05-01"},
        {"url": "https://example.com/c", "title": ""},
        {"id": 3, "title": "without an address"},
        "no object",
    ]
    search = {"type": "search_results", "queries": ["q"], "results": sources}
    usage = {
        "input_tokens": 120,
        "output_tokens": 9,
        "input_tokens_details": {
            "cached_tokens": 100,
            "cache_read_input_tokens": 90,
            "cache_creation_input_tokens": 15,
        },
        "cost": {"currency": "USD", "total_cost": 0.0055},
    }
    done = {"status": "completed", "error": None, "output": [search, message], "usage": usage}
    cut = {
        "status": "incomplete",
        "incomplete_details": {"reason": "max_output_tokens"},
        "output": [message, message],
        "usage": {
            "input_tokens": True,
            "input_tokens_details": {"cached_tokens": 4},
            "cost": {"currency": "USD", "total_cost": 1},
        },
    }
    failed = {"code": "invalid_request", "message": "invalid request", "type": "invalid_request"}
    limited = {"code": 429, "message": "try later", "type": "request_rate_limit_exceeded"}

    def sse(*events: Any) -> str:
        return "".join(f"event: x\ndata: {json.dumps(event)}\n\n" for event in events)

    deltas = (
        {"type": "response.created", "response": {"status": "in_progress"}},
        {"type": "response.reasoning.search_results", "results": sources},
        {"type": "response.output_text.delta", "delta": "hi"},
        {"type": "response.output_text.delta", "delta": "[1]"},
    )
    bodies: list[tuple[bool, str]] = [
        *(
            (False, json.dumps(body))
            for body in (
                done,
                cut,
                {"status": "completed"},
                {"status": "completed", "output": "x", "usage": [], "error": None},
                {"status": "completed", "usage": {"cost": {"currency": "EUR", "total_cost": 1}}},
                {"status": "failed", "error": failed},
                {"status": "failed", "error": {"type": "overloaded", "code": "x"}},
                {"status": "failed", "error": "a text"},
                {"status": "queued"},
                {},
                [],
            )
        ),
        (False, "not json"),
        (True, sse(*deltas, {"type": "response.completed", "response": done})),
        (True, sse(*deltas, {"type": "response.completed", "response": {"usage": usage}})),
        (True, sse(*deltas, {"type": "response.completed"})),
        (True, sse(*deltas, {"type": "response.incomplete", "response": cut})),
        (True, sse(*deltas, {"type": "response.failed", "error": limited})),
        (True, sse(*deltas, {"type": "response.failed"})),
        (True, sse({"error": failed})),
        (True, sse(*deltas)),
        (True, ": keepalive\ndata: {broken\n\ndata: 1\n\n" + sse({"type": "response.completed", "response": done}) + "data: [DONE]\n"),
        (True, json.dumps(done)),
    ]
    scripted: list[tuple[bool, int, str, str]] = [
        *((stream, 0, body, "") for stream, body in bodies),
        *(
            (stream, 22, json.dumps({"error": limited}), "curl: (22) The requested URL returned error: 429")
            for stream in (False, True)
        ),
        (True, 18, sse(*deltas), "curl: (18) transfer closed with outstanding read data remaining"),
        (True, 28, "", ""),
    ]
    cases = []
    for stream, returncode, stdout, stderr in scripted:
        adapter = PerplexityAdapter(streams=stream)
        with mock.patch.dict("os.environ", {"PERPLEXITY_API_KEY": "circuitry-test-fake-key"}):
            call = _call_generate_streaming if stream else _call_generate
            answer = call(
                "circuitry.adapters.perplexity",
                lambda a=adapter: a.generate(model="m", prompt="hi", timeout_seconds=30),
                returncode=returncode,
                stdout=stdout,
                stderr=stderr,
            )
        cases.append(
            {
                "stream": stream,
                "returncode": returncode,
                "stdout": stdout,
                "stderr": stderr,
                "model": "m",
                "result": answer if isinstance(answer, dict) else answer[1],
            }
        )
    return cases


def _temperature_cases() -> list[dict[str, Any]]:
    """What `deterministic: true` sends to one model: `without_refused_temperature`."""
    specs: list[tuple[str, dict[str, Any]]] = [
        *(
            (model, {})
            for model in (
                "claude-sonnet-5",
                "claude-opus-5-6",
                "claude-opus-4-7",
                "claude-opus-4-6",
                "claude-opus-4-6-20260101",
                "claude-opus-4-20250514",
                "claude-haiku-4-5-20251001",
                "claude-3-5-sonnet-20241022",
                "claude-mythos-preview",
                "claude-opus-10",
                "anthropic/claude-opus-4.8:beta",
                "anthropic/claude-3.5-sonnet",
                "~anthropic/claude-sonnet-latest",
                "gpt-6-luna",
                " GPT-6-Luna ",
                "ft:gpt-6-luna:acme::A1",
                "ft:gpt-4o-mini-2024-07-18:acme::A1",
                "openai/gpt-6-luna",
                "~openai/gpt-luna-latest",
                "gpt-5",
                "gpt-5-mini",
                "gpt-5.1",
                "gpt-5.2-2025-12-11",
                "gpt-5.4-mini",
                "gpt-5.5",
                "gpt-7",
                "gpt-4.1",
                "gpt-4o-latest",
                "gpt-latest",
                "~openai/gpt-latest",
                "chat-latest",
                "openai/gpt-chat-latest",
                "gpt-3.5-turbo",
                "gpt-35-turbo",
                "openai/gpt-oss-120b",
                "EleutherAI/gpt-neox-20b",
                "llama3.1:8b",
                "it's gpt-6",
                "",
            )
        ),
        ("claude-opus-4-6", {"thinking": {"type": "enabled", "budget_tokens": 1024}}),
        ("claude-opus-4-6", {"thinking": {"type": "disabled"}}),
        ("claude-opus-4-6", {"thinking": None, "top_p": 0.9}),
        ("claude-opus-4-6", {"thinking": None, "top_p": None}),
        ("gpt-6-luna", {"reasoning_effort": "none"}),
        ("gpt-6-luna", {"reasoning_effort": "low"}),
        ("gpt-5.4", {"reasoning_effort": "high"}),
        ("gpt-5.4", {"reasoning_effort": None}),
        ("openai/gpt-6-luna", {"reasoning": {"effort": "none"}}),
        ("openai/gpt-5.4", {"reasoning": {"effort": "high"}}),
        ("openai/gpt-6-luna", {"reasoning": "none"}),
    ]
    cases = []
    for model, params in specs:
        for from_deterministic in (True, False):
            options, warnings = without_refused_temperature(
                "a",
                model,
                GenerateOptions(
                    temperature=0.0,
                    params=params,
                    deterministic=True,
                    temperature_is_from_deterministic=from_deterministic,
                ),
            )
            cases.append(
                {
                    "model": model,
                    "params": params,
                    "from_deterministic": from_deterministic,
                    "temperature": options.temperature,
                    "warnings": list(warnings),
                }
            )
    return cases


def _unknown_default_model_hint_cases() -> list[dict[str, Any]]:
    specs: list[tuple[str, str, int | None, str]] = [
        ("", "m", 404, ""),
        ("mine", "m", 404, ""),
        ("", "", 404, ""),
        ("", "m", None, "model_not_found"),
        ("", "m", 401, "model_not_found"),
        ("", "m", 400, '{"error": {"code": "model_decommissioned"}}'),
        ("", "m", 400, '{"error": {"message": "Model Not Exist"}}'),
        ("", "m", 400, '{"error": {"message": "x is not a valid model ID", "code": 400}}'),
        ("", "m", 400, '{"error": {"message": "temperature is not supported with this model"}}'),
    ]
    return [
        {
            "asked_for": asked_for,
            "built_in": built_in,
            "status": status,
            "body": body,
            "hint": unknown_default_model_hint(
                "it's", asked_for=asked_for, built_in=built_in, status=status, body=body
            ),
        }
        for asked_for, built_in, status, body in specs
    ]


def build_corpus() -> dict[str, Any]:
    return {
        "parse_error_body_cases": _parse_error_body_cases(),
        "parse_error_code_cases": _parse_error_code_cases(),
        "curl_failure_message_cases": _curl_failure_message_cases(),
        "control_char_cases": _control_char_cases(),
        "config_size_cases": _config_size_cases(),
        "ollama_request_cases": _ollama_request_cases(),
        "ollama_outcome_cases": _ollama_outcome_cases(),
        "ollama_streaming_outcome_cases": _ollama_streaming_outcome_cases(),
        "openai_compat_request_cases": _openai_compat_request_cases(),
        "openai_compat_outcome_cases": _openai_compat_outcome_cases(),
        "openai_compat_streaming_outcome_cases": _openai_compat_streaming_outcome_cases(),
        "openai_request_cases": _openai_request_cases(),
        "openai_outcome_cases": _openai_outcome_cases(),
        "openai_streaming_outcome_cases": _openai_streaming_outcome_cases(),
        "anthropic_request_cases": _anthropic_request_cases(),
        "anthropic_outcome_cases": _anthropic_outcome_cases(),
        "anthropic_streaming_outcome_cases": _anthropic_streaming_outcome_cases(),
        "replicate_request_cases": _replicate_request_cases(),
        "replicate_outcome_cases": _replicate_outcome_cases(),
        "perplexity_request_cases": _perplexity_request_cases(),
        "perplexity_outcome_cases": _perplexity_outcome_cases(),
        "temperature_cases": _temperature_cases(),
        "unknown_default_model_hint_cases": _unknown_default_model_hint_cases(),
    }


def main() -> int:
    data = (json.dumps(build_corpus(), indent=2, ensure_ascii=False, allow_nan=True) + "\n").encode(
        "utf-8"
    )
    OUTPUT.parent.mkdir(parents=True, exist_ok=True)
    if "--check" in sys.argv[1:]:
        current = OUTPUT.read_bytes() if OUTPUT.exists() else b""
        if current != data:
            print(f"{OUTPUT} is stale; run without --check to regenerate", file=sys.stderr)
            return 1
        return 0
    OUTPUT.write_bytes(data)
    print(f"wrote corpus to {OUTPUT}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
