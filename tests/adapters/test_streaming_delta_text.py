"""Every text-only streaming adapter's own delta carries its text (#856):
``ollama``, the OpenAI-compatible family (``_openai_compat.StreamAssembly``,
shared by ``openai`` and the rest of that family) and ``anthropic`` all pass
their reply characters through ``GenerateProgress.delta_text``, which is
what ``core.prompt``'s ``meta.live.text_tail`` is built from. None of these
protocols distinguish thinking from text, so ``kind`` is always ``None``.
"""

from __future__ import annotations

import json

from circuitry.adapters._openai_compat import StreamAssembly
from circuitry.adapters.anthropic import _AnthropicStream
from circuitry.adapters.base import GenerateProgress


def test_openai_compat_stream_assembly_reports_delta_text() -> None:
    deltas: list[GenerateProgress] = []
    assembly = StreamAssembly(deltas.append)
    assembly.on_line(
        "data: " + json.dumps({"choices": [{"delta": {"content": "hello "}}]})
    )
    assembly.on_line("data: " + json.dumps({"choices": [{"delta": {"content": "world"}}]}))
    assert [d.delta_text for d in deltas] == ["hello ", "world"]
    assert all(d.kind is None for d in deltas)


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
    assert deltas[1].delta_text == "hi"
    assert all(d.kind is None for d in deltas)
