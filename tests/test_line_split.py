"""`circuitry.line_split` (#871, #873): a collected stream split at `\n`
only, shared by every reader -- `pi`/Claude Code's own stdout and the
`ollama`/OpenAI-compatible/`anthropic` adapters' curl-collected bodies."""

from __future__ import annotations

from circuitry.line_split import skipped_stream_lines_warning, split_json_lines


def test_split_json_lines_splits_at_newline_only() -> None:
    # issue #871: U+2028, U+2029 and U+0085 -- all three `str.splitlines()`
    # also treats as line boundaries, and all three a server or a Node
    # CLI's own `JSON.stringify` leaves raw inside a string value -- must
    # never split a line; only `\n` does.
    text = "a\u2028b\u2029c\x85d\ne"
    assert split_json_lines(text) == ["a\u2028b\u2029c\x85d", "e"]


def test_split_json_lines_drops_a_trailing_carriage_return() -> None:
    assert split_json_lines("a\r\nb\r\n") == ["a", "b", ""]


def test_split_json_lines_keeps_a_lone_carriage_return_in_place() -> None:
    # A bare `\r` with no following `\n` is not a line boundary either --
    # only a `\r` immediately before a `\n` is dropped.
    assert split_json_lines("a\rb\n") == ["a\rb", ""]


def test_skipped_stream_lines_warning_is_empty_when_nothing_was_skipped() -> None:
    assert skipped_stream_lines_warning("ollama", 0, "") == ""


def test_skipped_stream_lines_warning_has_the_exact_text() -> None:
    assert skipped_stream_lines_warning("x", 2, "some unparsed garbage") == (
        "adapter 'x' skipped 2 stream line(s) that failed to parse; "
        "first: 'some unparsed garbage'"
    )


def test_skipped_stream_lines_warning_redacts_a_token_shaped_first_line() -> None:
    token_shaped = "sk-" + "a" * 25
    warning = skipped_stream_lines_warning("x", 1, token_shaped)
    assert warning == (
        "adapter 'x' skipped 1 stream line(s) that failed to parse; first: '***REDACTED***'"
    )


def test_skipped_stream_lines_warning_cuts_the_excerpt_at_eighty_characters() -> None:
    first_line = "x" * 100
    warning = skipped_stream_lines_warning("x", 1, first_line)
    expected_excerpt = "x" * 80
    assert warning == (
        f"adapter 'x' skipped 1 stream line(s) that failed to parse; first: {expected_excerpt!r}"
    )


def test_skipped_stream_lines_warning_keeps_a_multi_byte_character_whole_at_the_cut() -> None:
    # A character outside the BMP (one Python string index, four bytes in
    # UTF-8) sitting right at the 80-character cut: the excerpt must carry
    # it whole, never a half-encoded surrogate.
    first_line = "x" * 79 + "\U0001f600" + "y" * 20
    warning = skipped_stream_lines_warning("x", 1, first_line)
    expected_excerpt = "x" * 79 + "\U0001f600"
    assert warning == (
        f"adapter 'x' skipped 1 stream line(s) that failed to parse; first: {expected_excerpt!r}"
    )


def test_skipped_stream_lines_warning_masks_the_calls_own_secret_inside_other_text() -> None:
    secret = "sk-" + "a" * 25
    first_line = f"upstream error key={secret} while generating"
    warning = skipped_stream_lines_warning("x", 1, first_line, [secret])
    assert secret not in warning
    assert warning == (
        "adapter 'x' skipped 1 stream line(s) that failed to parse; "
        "first: 'upstream error key=*** while generating'"
    )


def test_skipped_stream_lines_warning_scrubs_a_url_password_inside_other_text() -> None:
    first_line = "upstream error https://alice:hunter2@gw.example.com/v1 unreachable"
    warning = skipped_stream_lines_warning("x", 1, first_line)
    assert "hunter2" not in warning
    assert warning == (
        "adapter 'x' skipped 1 stream line(s) that failed to parse; "
        "first: 'upstream error https://gw.example.com/v1 unreachable'"
    )
