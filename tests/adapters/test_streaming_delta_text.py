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

import json

from circuitry.adapters._openai_compat import StreamAssembly, reasoning_delta_text
from circuitry.adapters.anthropic import _AnthropicStream, _thinking_delta_text
from circuitry.adapters.base import GenerateProgress
from circuitry.adapters.ollama import _delta_text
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
