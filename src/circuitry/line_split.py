"""Splitting a collected stream into lines, at ``\\n`` only.

Shared by every adapter and tool that reads one JSON object (or an SSE
``data:`` line) per line from a collected process or request body:
`pi`/Claude Code's own stdout (:mod:`circuitry.agent_cli`,
:mod:`circuitry.plugins.agent`) and the ``ollama``, OpenAI-compatible and
``anthropic`` adapters' curl-collected NDJSON/SSE bodies
(:mod:`circuitry.adapters.ollama`, :mod:`circuitry.adapters._openai_compat`,
:mod:`circuitry.adapters.anthropic`).
"""

from __future__ import annotations

__all__ = ["split_json_lines"]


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
