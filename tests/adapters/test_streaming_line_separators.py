"""A streamed reply's own text can carry a raw U+2028, U+2029 or U+0085
(#873): none of the three needs escaping in a JSON string, so a server
that leaves one raw splits that NDJSON/SSE line in two under
`str.splitlines()`'s wider rule, and neither half parses -- `ollama`,
the OpenAI-compatible family and `anthropic` all split their collected
body at `\n` only (`circuitry.line_split.split_json_lines`) instead.
"""

from __future__ import annotations

from circuitry.adapters._openai_compat import parse_sse_stream
from circuitry.adapters.anthropic import parse_anthropic_stream
from circuitry.adapters.ollama import _parse_ndjson_stream

LINE_SEPARATOR = "\u2028"
PARAGRAPH_SEPARATOR = "\u2029"
NEXT_LINE = "\x85"


def test_ollama_ndjson_stream_keeps_a_raw_line_separator_inside_a_delta() -> None:
    text = f"hi{LINE_SEPARATOR}there"
    body = (
        '{"response": "' + text + '", "done": true, '
        '"prompt_eval_count": 1, "eval_count": 1, "done_reason": "stop"}\n'
    )
    final_raw, parsed_text, saw_done, error, _skipped, _first_skipped = _parse_ndjson_stream(body)
    assert parsed_text == text
    assert saw_done
    assert error is None
    assert final_raw["done_reason"] == "stop"


def test_openai_compat_sse_stream_keeps_a_raw_paragraph_separator_inside_a_delta() -> None:
    text = f"hi{PARAGRAPH_SEPARATOR}there"
    body = (
        'data: {"choices": [{"delta": {"content": "' + text + '"}, '
        '"finish_reason": "stop"}]}\n'
        "data: [DONE]\n"
    )
    text_out, finish_reason, _usage, saw_done, error, _skipped, _first_skipped = (
        parse_sse_stream(body)
    )
    assert text_out == text
    assert finish_reason == "stop"
    assert saw_done
    assert error is None


def test_anthropic_sse_stream_keeps_a_raw_next_line_separator_inside_a_delta() -> None:
    text = f"hi{NEXT_LINE}there"
    body = (
        'data: {"type": "content_block_delta", '
        '"delta": {"type": "text_delta", "text": "' + text + '"}}\n'
        'data: {"type": "message_delta", "delta": {"stop_reason": "end_turn"}}\n'
        'data: {"type": "message_stop"}\n'
    )
    (
        text_out,
        _tokens_sent,
        _tokens_received,
        _tokens_cached_in,
        _tokens_cache_write,
        stop_reason,
        saw_message_stop,
        error_message,
        _error_type,
        _skipped,
        _first_skipped,
    ) = parse_anthropic_stream(body)
    assert text_out == text
    assert stop_reason == "end_turn"
    assert saw_message_stop
    assert error_message is None
