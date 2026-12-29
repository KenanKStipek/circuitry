"""Regex tool plugin — match / search / findall / sub on a string.
"""

from __future__ import annotations

import re
from dataclasses import dataclass
from typing import Any

from ..preflight import CheckResult
from .base import ToolResult
from .tool_params import Mode, Param, ToolParams

_FLAG_MAP = {
    "IGNORECASE": re.IGNORECASE,
    "MULTILINE": re.MULTILINE,
    "DOTALL": re.DOTALL,
    "VERBOSE": re.VERBOSE,
    "ASCII": re.ASCII,
}


def _resolve_flags(flag_names: Any) -> int:
    if not flag_names:
        return 0
    if not isinstance(flag_names, (list, tuple)):
        raise ValueError("regex: params['flags'] must be a list of flag names.")
    flags = 0
    for name in flag_names:
        key = str(name).upper()
        if key not in _FLAG_MAP:
            raise ValueError(f"regex: unknown flag {name!r}")
        flags |= _FLAG_MAP[key]
    return flags


PARAMS = ToolParams(
    group="Values and text",
    about="Searches or replaces with a regular expression.",
    modes=(
        Mode("findall", "Gives everything that fits, as a list."),
        Mode("search", "Gives the first thing that fits, anywhere in the text, or `null`."),
        Mode("match", "Like `search`, but only at the start of the text."),
        Mode("sub", "Replaces what fits, and gives the new text."),
    ),
    default_mode="findall",
    takes=(
        Param("pattern", "text", "The regular expression, as Python writes them.", needed=True),
        Param("input", "text", "The text to search.", needed=True),
        Param("flags", "list[text]", "How to read the pattern: `IGNORECASE` makes upper and lower case the same, `MULTILINE` lets `^` and `$` fit at every line, `DOTALL` lets `.` fit a line break too, `VERBOSE` allows spaces and comments in the pattern, `ASCII` keeps `\\\\w` and the like to plain English letters.", values=tuple(_FLAG_MAP), any_case=True, default_about="none"),
        Param("replacement", "text", "What to put in place of what fits. `\\\\1` is the first group of the pattern.", modes=("sub",), needed=True),
        Param("count", "int", "How many to replace at most; `0` is all of them.", modes=("sub",), default=0),
    ),
    electricity=True,
    example="""
- type: tool
  name: numbers
  provider: regex
  params:
    pattern: "[0-9]+"
    input: "3 apples and 12 pears"
""",
)


@dataclass(frozen=True)
class RegexPlugin:
    name: str = "regex"

    def execute(
        self,
        *,
        params: dict[str, Any],
        timeout_seconds: int = 300,
    ) -> ToolResult:
        del timeout_seconds
        pattern = params.get("pattern")
        text = params.get("input")
        mode = str(params.get("mode", "findall")).lower()

        if not isinstance(pattern, str) or not pattern:
            raise ValueError("RegexPlugin requires params['pattern'].")
        if not isinstance(text, str):
            raise ValueError("RegexPlugin requires params['input'] as a string.")
        if mode not in PARAMS.mode_names:
            raise ValueError(
                f"regex: unknown mode {mode!r}; "
                "expected match|search|findall|sub."
            )

        flags = _resolve_flags(params.get("flags"))
        try:
            compiled = re.compile(pattern, flags=flags)
        except re.error as exc:
            raise ValueError(f"regex: invalid pattern: {exc}") from exc

        value: Any
        if mode == "match":
            m = compiled.match(text)
            value = list(m.groups()) if m and m.groups() else (m.group(0) if m else None)
        elif mode == "search":
            m = compiled.search(text)
            value = list(m.groups()) if m and m.groups() else (m.group(0) if m else None)
        elif mode == "findall":
            value = compiled.findall(text)
        else:  # sub
            replacement = params.get("replacement")
            if not isinstance(replacement, str):
                raise ValueError(
                    "regex: params['replacement'] required when mode='sub'."
                )
            count = int(params.get("count", 0))
            value = compiled.sub(replacement, text, count=count)

        return ToolResult(
            value=value,
            raw={"pattern": pattern, "mode": mode, "flags": params.get("flags")},
            stdout=None,
            stderr=None,
            exit_code=None,
        )

    def check(self) -> CheckResult:
        return CheckResult(ok=True, missing=[])
