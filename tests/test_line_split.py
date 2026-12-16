"""`circuitry.line_split` (#871, #873): a collected stream split at `\n`
only, shared by every reader -- `pi`/Claude Code's own stdout and the
`ollama`/OpenAI-compatible/`anthropic` adapters' curl-collected bodies."""

from __future__ import annotations

from circuitry.line_split import split_json_lines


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
