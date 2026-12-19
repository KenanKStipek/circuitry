"""A streamed line that isn't skipped by design (a blank line, a comment,
an ``event:`` line, ``[DONE]``) and still fails to parse is counted, not
dropped in silence (#880): ``ollama``'s NDJSON parser and the
OpenAI-compatible/``anthropic`` SSE parsers each return ``(skipped,
first_skipped)`` alongside their usual result.
"""

from __future__ import annotations

from circuitry.adapters._openai_compat import parse_sse_stream
from circuitry.adapters.anthropic import parse_anthropic_stream
from circuitry.adapters.ollama import _parse_ndjson_stream


def test_ollama_ndjson_stream_counts_a_line_that_fails_to_parse() -> None:
    body = (
        "not json at all\n"
        '{"response": "hi", "done": true, "prompt_eval_count": 1, "eval_count": 1}\n'
    )
    _final_raw, text, _saw_done, _error, skipped, first_skipped = _parse_ndjson_stream(body)
    assert text == "hi"
    assert skipped == 1
    assert first_skipped == "not json at all"


def test_ollama_ndjson_stream_never_counts_a_blank_line() -> None:
    body = (
        "\n"
        '{"response": "hi", "done": true, "prompt_eval_count": 1, "eval_count": 1}\n'
    )
    _final_raw, _text, _saw_done, _error, skipped, first_skipped = _parse_ndjson_stream(body)
    assert skipped == 0
    assert first_skipped == ""


def test_ollama_ndjson_stream_keeps_the_first_of_several_skipped_lines() -> None:
    body = (
        "first garbage\n"
        "second garbage\n"
        '{"response": "hi", "done": true, "prompt_eval_count": 1, "eval_count": 1}\n'
    )
    _final_raw, _text, _saw_done, _error, skipped, first_skipped = _parse_ndjson_stream(body)
    assert skipped == 2
    assert first_skipped == "first garbage"


def test_ollama_ndjson_stream_counts_a_line_that_is_valid_json_but_not_an_object() -> None:
    # `[1]` parses as JSON, but `event.get("error")` below the parse would
    # raise `AttributeError` on a list -- the `isinstance(event, dict)`
    # check this line exercises is what turns that into a counted skip.
    body = (
        "[1]\n"
        '{"response": "hi", "done": true, "prompt_eval_count": 1, "eval_count": 1}\n'
    )
    _final_raw, text, _saw_done, _error, skipped, first_skipped = _parse_ndjson_stream(body)
    assert text == "hi"
    assert skipped == 1
    assert first_skipped == "[1]"


def test_openai_compat_sse_stream_counts_a_data_payload_that_fails_to_parse() -> None:
    body = (
        "data: not json\n"
        'data: {"choices": [{"delta": {"content": "hi"}, "finish_reason": "stop"}]}\n'
        "data: [DONE]\n"
    )
    text, _finish_reason, _usage, saw_done, _error, skipped, first_skipped = parse_sse_stream(
        body
    )
    assert text == "hi"
    assert saw_done
    assert skipped == 1
    assert first_skipped == "not json"


def test_openai_compat_sse_stream_never_counts_a_line_skipped_by_design() -> None:
    # A blank line, an SSE comment, an `event:` line and the `[DONE]`
    # sentinel are all skipped by design -- none of them is a `data:`
    # line's own payload, so none can ever fail to parse as one.
    body = (
        "\n"
        ": keep-alive\n"
        "event: ping\n"
        'data: {"choices": [{"delta": {"content": "hi"}, "finish_reason": "stop"}]}\n'
        "data: [DONE]\n"
    )
    text, _finish_reason, _usage, saw_done, _error, skipped, first_skipped = parse_sse_stream(
        body
    )
    assert text == "hi"
    assert saw_done
    assert skipped == 0
    assert first_skipped == ""


def test_openai_compat_sse_stream_counts_a_data_payload_that_is_valid_json_but_not_an_object() -> (
    None
):
    body = (
        'data: "x"\n'
        'data: {"choices": [{"delta": {"content": "hi"}, "finish_reason": "stop"}]}\n'
        "data: [DONE]\n"
    )
    text, _finish_reason, _usage, saw_done, _error, skipped, first_skipped = parse_sse_stream(
        body
    )
    assert text == "hi"
    assert saw_done
    assert skipped == 1
    assert first_skipped == '"x"'


def test_anthropic_sse_stream_counts_a_data_payload_that_fails_to_parse() -> None:
    body = (
        "data: not json\n"
        'data: {"type": "content_block_delta", "delta": {"type": "text_delta", "text": "hi"}}\n'
        'data: {"type": "message_stop"}\n'
    )
    (
        text,
        *_rest,
        saw_message_stop,
        _error_message,
        _error_type,
        skipped,
        first_skipped,
    ) = parse_anthropic_stream(body)
    assert text == "hi"
    assert saw_message_stop
    assert skipped == 1
    assert first_skipped == "not json"


def test_anthropic_sse_stream_never_counts_a_line_skipped_by_design() -> None:
    body = (
        "\n"
        ": keep-alive\n"
        "event: content_block_delta\n"
        'data: {"type": "content_block_delta", "delta": {"type": "text_delta", "text": "hi"}}\n'
        "event: message_stop\n"
        'data: {"type": "message_stop"}\n'
    )
    (
        text,
        *_rest,
        saw_message_stop,
        _error_message,
        _error_type,
        skipped,
        first_skipped,
    ) = parse_anthropic_stream(body)
    assert text == "hi"
    assert saw_message_stop
    assert skipped == 0
    assert first_skipped == ""


def test_anthropic_sse_stream_counts_a_data_payload_that_is_valid_json_but_not_an_object() -> (
    None
):
    body = (
        "data: [1]\n"
        'data: {"type": "content_block_delta", "delta": {"type": "text_delta", "text": "hi"}}\n'
        'data: {"type": "message_stop"}\n'
    )
    (
        text,
        *_rest,
        saw_message_stop,
        _error_message,
        _error_type,
        skipped,
        first_skipped,
    ) = parse_anthropic_stream(body)
    assert text == "hi"
    assert saw_message_stop
    assert skipped == 1
    assert first_skipped == "[1]"
