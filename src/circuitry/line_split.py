"""Splitting a collected stream into lines, at ``\\n`` only.

Shared by every adapter and tool that reads one JSON object (or an SSE
``data:`` line) per line from a collected process or request body:
`pi`/Claude Code's own stdout (:mod:`circuitry.agent_cli`,
:mod:`circuitry.plugins.agent`) and the ``ollama``, OpenAI-compatible and
``anthropic`` adapters' curl-collected NDJSON/SSE bodies
(:mod:`circuitry.adapters.ollama`, :mod:`circuitry.adapters._openai_compat`,
:mod:`circuitry.adapters.anthropic`). The last three also share
:func:`skipped_stream_lines_warning` (#880): a line that isn't skipped by
design (blank, a comment, an ``event:`` line, ``[DONE]``) and still fails
to parse is not silent -- a successful streamed reply that dropped one
says so.
"""

from __future__ import annotations

from .cli.redaction import redact

__all__ = ["skipped_stream_lines_warning", "split_json_lines"]

#: Cap on the quoted excerpt :func:`skipped_stream_lines_warning` takes from
#: the first skipped line -- enough to recognize the line, never the whole
#: of it.
_SKIPPED_LINE_EXCERPT_MAX_CHARS = 80


def skipped_stream_lines_warning(adapter_name: str, skipped: int, first_line: str) -> str:
    """One warning for a streamed reply whose stream held *skipped* lines
    that were not skipped by design (a blank line, a comment, an
    ``event:`` line, ``[DONE]``) and still failed to parse -- naming
    *adapter_name* and quoting the start of *first_line* (the first such
    line), redacted the same way :func:`~circuitry.plugins.base.
    http_error_excerpt` redacts an HTTP error body before any of it
    reaches a message (#880).

    Returns ``""`` when *skipped* is 0 -- nothing to report.
    """
    if skipped <= 0:
        return ""
    excerpt: str = redact(first_line.strip())[:_SKIPPED_LINE_EXCERPT_MAX_CHARS]
    return (
        f"adapter '{adapter_name}' skipped {skipped} stream line(s) that "
        f"failed to parse; first: {excerpt!r}"
    )


def split_json_lines(stdout: str) -> list[str]:
    """``stdout`` split into lines the way one JSON object (or an SSE
    ``data:`` line) per line must be: at ``\\n`` only, each line's own
    trailing ``\\r`` dropped -- never :meth:`str.splitlines`'s own wider
    rule.

    ``str.splitlines()`` also breaks a line at U+2028, U+2029 and U+0085;
    a server or CLI leaving any of them raw inside a JSON string value
    (JSON allows it; none of the three needs escaping) cuts the line that
    carries it in two, and neither half parses as JSON (#871, #873).
    """
    return [line.removesuffix("\r") for line in stdout.split("\n")]
