"""Every streaming adapter's own delta carries its text (#856, #868):
``ollama``, the OpenAI-compatible family (``_openai_compat.StreamAssembly``,
shared by ``openai`` and the rest of that family) and ``anthropic`` all pass
their reply characters through ``GenerateProgress.delta_text``, which is
what ``core.prompt``'s ``meta.live.text_tail``/``thinking_tail`` are built
from. All three now also tell a thinking delta from a text one (#868):
``kind`` is ``"thinking"`` for ``anthropic``'s own ``thinking_delta``,
``ollama``'s own ``thinking``/``message.thinking`` and the OpenAI-compatible
family's own ``reasoning_content``/``reasoning``, ``"text"`` for a reply
delta, and the extraction is a single function per protocol, used by both
the streaming callback and these tests directly.
"""

from __future__ import annotations

import http.server
import inspect
import json

import pytest
from curl_test_support import local_server

from circuitry.adapters import build_adapter
from circuitry.adapters._openai_compat import StreamAssembly, reasoning_delta_text
from circuitry.adapters.anthropic import (
    AnthropicAdapter,
    _AnthropicStream,
    _thinking_delta_text,
)
from circuitry.adapters.base import GenerateOptions, GenerateProgress
from circuitry.adapters.factory import ADAPTER_REGISTRY
from circuitry.adapters.ollama import OllamaAdapter, _delta_text
from circuitry.adapters.ollama import _thinking_delta_text as _ollama_thinking_text


def test_openai_compat_stream_assembly_reports_delta_text() -> None:
    deltas: list[GenerateProgress] = []
    assembly = StreamAssembly(deltas.append)
    assembly.on_line(
        "data: " + json.dumps({"choices": [{"delta": {"content": "hello "}}]})
    )
    assembly.on_line("data: " + json.dumps({"choices": [{"delta": {"content": "world"}}]}))
    assert [d.delta_text for d in deltas] == ["hello ", "world"]
    assert all(d.kind == "text" for d in deltas)


def test_openai_compat_stream_assembly_reports_a_thinking_delta_before_the_text_one() -> None:
    deltas: list[GenerateProgress] = []
    assembly = StreamAssembly(deltas.append)
    assembly.on_line(
        "data: "
        + json.dumps(
            {"choices": [{"delta": {"reasoning_content": "pondering...", "content": None}}]}
        )
    )
    assembly.on_line("data: " + json.dumps({"choices": [{"delta": {"content": "answer"}}]}))
    assert [(d.kind, d.delta_text) for d in deltas] == [
        ("thinking", "pondering..."),
        ("text", "answer"),
    ]


def test_openai_compat_stream_assembly_reasoning_and_content_in_one_delta_reports_thinking_first() -> (
    None
):
    deltas: list[GenerateProgress] = []
    assembly = StreamAssembly(deltas.append)
    assembly.on_line(
        "data: "
        + json.dumps({"choices": [{"delta": {"reasoning_content": "still thinking", "content": "x"}}]})
    )
    assert [(d.kind, d.delta_text) for d in deltas] == [
        ("thinking", "still thinking"),
        ("text", "x"),
    ]


def test_reasoning_delta_text_counts_a_delta_carrying_both_keys_once() -> None:
    # Same text under both keys at once -- a server that sends both.
    assert reasoning_delta_text({"reasoning_content": "same", "reasoning": "same"}) == "same"
    # `reasoning_content` wins when both are non-empty strings.
    assert reasoning_delta_text({"reasoning_content": "a", "reasoning": "b"}) == "a"
    # An empty `reasoning_content` falls through to `reasoning`.
    assert reasoning_delta_text({"reasoning_content": "", "reasoning": "b"}) == "b"


def test_reasoning_delta_text_ignores_null_and_non_string_values() -> None:
    assert reasoning_delta_text({"reasoning_content": None}) == ""
    assert reasoning_delta_text({"reasoning_content": 3}) == ""
    assert reasoning_delta_text({"reasoning": None, "reasoning_content": None}) == ""
    assert reasoning_delta_text({}) == ""
    assert reasoning_delta_text(None) == ""


def test_anthropic_stream_reports_delta_text_only_for_content_deltas() -> None:
    deltas: list[GenerateProgress] = []
    stream = _AnthropicStream(deltas.append)
    stream.on_line(
        "data: "
        + json.dumps(
            {"type": "message_start", "message": {"usage": {"input_tokens": 3}}}
        )
    )
    stream.on_line(
        "data: "
        + json.dumps(
            {
                "type": "content_block_delta",
                "delta": {"type": "text_delta", "text": "hi"},
            }
        )
    )
    # message_start never carries reply text.
    assert deltas[0].delta_text == ""
    assert deltas[0].kind is None
    assert deltas[1].delta_text == "hi"
    assert deltas[1].kind == "text"


def test_anthropic_stream_reports_a_thinking_delta_for_thinking_delta_events() -> None:
    deltas: list[GenerateProgress] = []
    stream = _AnthropicStream(deltas.append)
    stream.on_line(
        "data: "
        + json.dumps(
            {
                "type": "content_block_delta",
                "delta": {"type": "thinking_delta", "thinking": "weighing it"},
            }
        )
    )
    stream.on_line(
        "data: "
        + json.dumps(
            {
                "type": "content_block_delta",
                "delta": {"type": "text_delta", "text": "answer"},
            }
        )
    )
    assert [(d.kind, d.delta_text) for d in deltas] == [
        ("thinking", "weighing it"),
        ("text", "answer"),
    ]


def test_anthropic_stream_signature_delta_and_redacted_thinking_give_no_delta() -> None:
    deltas: list[GenerateProgress] = []
    stream = _AnthropicStream(deltas.append)
    stream.on_line(
        "data: "
        + json.dumps(
            {
                "type": "content_block_delta",
                "delta": {"type": "signature_delta", "signature": "c2ln"},
            }
        )
    )
    stream.on_line(
        "data: "
        + json.dumps(
            {
                "type": "content_block_start",
                "index": 0,
                "content_block": {"type": "redacted_thinking", "data": "xyz"},
            }
        )
    )
    assert deltas == []


def test_thinking_delta_text_ignores_null_and_non_string_thinking() -> None:
    assert _thinking_delta_text({"type": "thinking_delta", "thinking": None}) == ""
    assert _thinking_delta_text({"type": "thinking_delta", "thinking": 5}) == ""
    assert _thinking_delta_text({"type": "signature_delta", "thinking": "nope"}) == ""
    assert _thinking_delta_text(None) == ""


def test_ollama_delta_text_reads_generate_and_chat_shapes() -> None:
    assert _delta_text({"response": "hi"}) == "hi"
    assert _delta_text({"message": {"content": "hi"}}) == "hi"
    assert _delta_text({"message": {"content": None}}) == ""
    assert _delta_text({}) == ""


def test_ollama_thinking_delta_text_reads_generate_and_chat_shapes() -> None:
    assert _ollama_thinking_text({"thinking": "pondering"}) == "pondering"
    assert _ollama_thinking_text({"message": {"thinking": "pondering"}}) == "pondering"
    # A chunk carrying both thinking and answer text -- read independently
    # of `_delta_text`, so a caller reports the thinking first, then the
    # text (`ollama.py`'s own streaming `on_line`).
    assert _ollama_thinking_text({"response": "answer", "thinking": "pondering"}) == "pondering"


def test_ollama_thinking_delta_text_ignores_null_and_non_string_thinking() -> None:
    assert _ollama_thinking_text({"thinking": None}) == ""
    assert _ollama_thinking_text({"thinking": 5}) == ""
    assert _ollama_thinking_text({"message": {"thinking": None}}) == ""
    assert _ollama_thinking_text({}) == ""


def test_openai_compat_stream_assembly_reports_interleaved_thinking_and_text() -> None:
    deltas: list[GenerateProgress] = []
    assembly = StreamAssembly(deltas.append)
    assembly.on_line("data: " + json.dumps({"choices": [{"delta": {"reasoning_content": "a"}}]}))
    assembly.on_line("data: " + json.dumps({"choices": [{"delta": {"content": "b"}}]}))
    assembly.on_line("data: " + json.dumps({"choices": [{"delta": {"reasoning_content": "c"}}]}))
    assembly.on_line("data: " + json.dumps({"choices": [{"delta": {"content": "d"}}]}))
    assert [(d.kind, d.delta_text) for d in deltas] == [
        ("thinking", "a"),
        ("text", "b"),
        ("thinking", "c"),
        ("text", "d"),
    ]


def test_openai_compat_stream_assembly_both_reasoning_keys_in_one_delta_reports_one_thinking_delta() -> (
    None
):
    # A delta carrying both OpenAI-compatible keys with the same text, at
    # the level that actually reports deltas (`StreamAssembly.on_line`):
    # one thinking delta, not two.
    deltas: list[GenerateProgress] = []
    assembly = StreamAssembly(deltas.append)
    assembly.on_line(
        "data: "
        + json.dumps(
            {"choices": [{"delta": {"reasoning_content": "same", "reasoning": "same"}}]}
        )
    )
    assert [(d.kind, d.delta_text) for d in deltas] == [("thinking", "same")]


def test_anthropic_stream_reports_interleaved_thinking_and_text() -> None:
    deltas: list[GenerateProgress] = []
    stream = _AnthropicStream(deltas.append)
    for delta in (
        {"type": "thinking_delta", "thinking": "a"},
        {"type": "text_delta", "text": "b"},
        {"type": "thinking_delta", "thinking": "c"},
        {"type": "text_delta", "text": "d"},
    ):
        stream.on_line(
            "data: " + json.dumps({"type": "content_block_delta", "delta": delta})
        )
    assert [(d.kind, d.delta_text) for d in deltas] == [
        ("thinking", "a"),
        ("text", "b"),
        ("thinking", "c"),
        ("text", "d"),
    ]


def test_anthropic_stream_malformed_thinking_delta_with_a_text_key_reports_nothing() -> None:
    # A `content_block_delta` whose `delta.type` is `thinking_delta` and
    # whose `thinking` is null must never fall through to the `text` key,
    # even when the delta carries one (#868).
    deltas: list[GenerateProgress] = []
    stream = _AnthropicStream(deltas.append)
    stream.on_line(
        "data: "
        + json.dumps(
            {
                "type": "content_block_delta",
                "delta": {"type": "thinking_delta", "thinking": None, "text": "leaked"},
            }
        )
    )
    assert deltas == []


class _OllamaThinkingThenTextHandler(http.server.BaseHTTPRequestHandler):
    body: bytes = (
        json.dumps({"message": {"thinking": "a"}}).encode() + b"\n"
        + json.dumps({"message": {"content": "b"}}).encode() + b"\n"
        + json.dumps({"message": {"thinking": "c"}}).encode() + b"\n"
        + json.dumps({"message": {"content": "d"}}).encode() + b"\n"
        + json.dumps(
            {
                "message": {"content": ""},
                "done": True,
                "prompt_eval_count": 3,
                "eval_count": 2,
                "done_reason": "stop",
            }
        ).encode()
        + b"\n"
    )

    def do_POST(self) -> None:
        length = int(self.headers.get("Content-Length", 0))
        self.rfile.read(length)
        self.send_response(200)
        self.send_header("Content-Length", str(len(self.body)))
        self.end_headers()
        self.wfile.write(self.body)

    def log_message(self, *args: object) -> None:
        pass


class _OllamaBothInOneChunkHandler(http.server.BaseHTTPRequestHandler):
    body: bytes = (
        json.dumps({"message": {"thinking": "hmm", "content": "hi"}}).encode() + b"\n"
        + json.dumps(
            {
                "message": {"content": ""},
                "done": True,
                "prompt_eval_count": 1,
                "eval_count": 1,
                "done_reason": "stop",
            }
        ).encode()
        + b"\n"
    )

    def do_POST(self) -> None:
        length = int(self.headers.get("Content-Length", 0))
        self.rfile.read(length)
        self.send_response(200)
        self.send_header("Content-Length", str(len(self.body)))
        self.end_headers()
        self.wfile.write(self.body)

    def log_message(self, *args: object) -> None:
        pass


def test_ollama_live_callback_reports_interleaved_thinking_and_text() -> None:
    with local_server(_OllamaThinkingThenTextHandler) as base_url:
        adapter = OllamaAdapter(base_url=base_url, streams=True)
        deltas: list[GenerateProgress] = []
        adapter.generate(
            model="m",
            prompt="hi",
            options=GenerateOptions(on_progress=deltas.append),
        )
        assert [(d.kind, d.delta_text) for d in deltas] == [
            ("thinking", "a"),
            ("text", "b"),
            ("thinking", "c"),
            ("text", "d"),
        ]


def test_ollama_live_callback_reports_thinking_before_text_in_one_chunk() -> None:
    # `ollama`'s own live callback (not just the pure `_thinking_delta_text`
    # helper): a chunk carrying both `thinking` and answer text reports the
    # thinking first, then the text (#868).
    with local_server(_OllamaBothInOneChunkHandler) as base_url:
        adapter = OllamaAdapter(base_url=base_url, streams=True)
        deltas: list[GenerateProgress] = []
        adapter.generate(
            model="m",
            prompt="hi",
            options=GenerateOptions(on_progress=deltas.append),
        )
        assert [(d.kind, d.delta_text) for d in deltas] == [
            ("thinking", "hmm"),
            ("text", "hi"),
        ]


class _OllamaNonStreamedThinkingHandler(http.server.BaseHTTPRequestHandler):
    body = json.dumps(
        {
            "response": "hi",
            "thinking": "should never be read",
            "prompt_eval_count": 1,
            "eval_count": 1,
            "done_reason": "stop",
        }
    ).encode()

    def do_POST(self) -> None:
        length = int(self.headers.get("Content-Length", 0))
        self.rfile.read(length)
        self.send_response(200)
        self.send_header("Content-Length", str(len(self.body)))
        self.end_headers()
        self.wfile.write(self.body)

    def log_message(self, *args: object) -> None:
        pass


def test_ollama_stream_false_publishes_no_deltas() -> None:
    with local_server(_OllamaNonStreamedThinkingHandler) as base_url:
        adapter = OllamaAdapter(base_url=base_url, streams=False)
        deltas: list[GenerateProgress] = []
        result = adapter.generate(
            model="m",
            prompt="hi",
            options=GenerateOptions(on_progress=deltas.append),
        )
        assert result.text == "hi"
        assert deltas == []


class _AnthropicNonStreamedThinkingHandler(http.server.BaseHTTPRequestHandler):
    body = json.dumps(
        {
            "content": [{"type": "text", "text": "hi"}],
            "usage": {"input_tokens": 1, "output_tokens": 1},
            "stop_reason": "end_turn",
        }
    ).encode()

    def do_POST(self) -> None:
        length = int(self.headers.get("Content-Length", 0))
        self.rfile.read(length)
        self.send_response(200)
        self.send_header("Content-Length", str(len(self.body)))
        self.end_headers()
        self.wfile.write(self.body)

    def log_message(self, *args: object) -> None:
        pass


def test_anthropic_stream_false_publishes_no_deltas(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setenv("ANTHROPIC_API_KEY", "SECRET_4test")
    with local_server(_AnthropicNonStreamedThinkingHandler) as base_url:
        adapter = AnthropicAdapter(base_url=base_url, streams=False)
        deltas: list[GenerateProgress] = []
        result = adapter.generate(
            model="m",
            prompt="hi",
            options=GenerateOptions(on_progress=deltas.append),
        )
        assert result.text == "hi"
        assert deltas == []


class _OpenAICompatNonStreamedThinkingHandler(http.server.BaseHTTPRequestHandler):
    body = json.dumps(
        {
            "choices": [{"message": {"content": "hi"}, "finish_reason": "stop"}],
            "usage": {"prompt_tokens": 1, "completion_tokens": 1},
        }
    ).encode()

    def do_POST(self) -> None:
        length = int(self.headers.get("Content-Length", 0))
        self.rfile.read(length)
        self.send_response(200)
        self.send_header("Content-Length", str(len(self.body)))
        self.end_headers()
        self.wfile.write(self.body)

    def log_message(self, *args: object) -> None:
        pass


def test_openai_compat_stream_false_publishes_no_deltas(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    from circuitry.adapters.groq import GroqAdapter

    monkeypatch.setenv("GROQ_API_KEY", "test-key")
    with local_server(_OpenAICompatNonStreamedThinkingHandler) as base_url:
        adapter = GroqAdapter(base_url=base_url, streams=False)
        deltas: list[GenerateProgress] = []
        result = adapter.generate(
            model="m",
            prompt="hi",
            options=GenerateOptions(on_progress=deltas.append),
        )
        assert result.text == "hi"
        assert deltas == []


def _protocol_adapter_names() -> list[str]:
    """Every registered adapter whose `generate()` goes through one of the
    three protocols this module covers (`ollama`, `anthropic`, or the
    OpenAI-compatible transport) -- built straight from the registry so a
    future adapter added to one of these protocols without the flag is
    caught here, rather than relying on a hand-maintained list.
    """
    names = []
    for name in ADAPTER_REGISTRY:
        if name == "host_claude":
            # Never buildable from config alone (requires a request_handler
            # injected at runtime).
            continue
        adapter = build_adapter(adapter_name=name, runtime={})
        module = inspect.getmodule(type(adapter))
        assert module is not None
        if module.__name__ in ("circuitry.adapters.ollama", "circuitry.adapters.anthropic"):
            names.append(name)
            continue
        if "_openai_compat" in inspect.getsource(module):
            names.append(name)
    return names


def test_every_protocol_adapter_distinguishes_thinking() -> None:
    names = _protocol_adapter_names()
    # Confirms the walk itself found the three protocols' own members,
    # rather than vacuously passing over an empty list.
    assert "ollama" in names
    assert "anthropic" in names
    assert "groq" in names
    for name in names:
        adapter = build_adapter(adapter_name=name, runtime={})
        assert getattr(adapter, "distinguishes_thinking", False) is True, name
