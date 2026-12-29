"""JSON tool plugin — parse, stringify, and dotted-path extraction.
"""

from __future__ import annotations

import json as _json
import re
from dataclasses import dataclass
from typing import Any

from ..preflight import CheckResult
from .base import ToolResult
from .tool_params import Mode, Param, ToolParams

_PATH_TOKEN = re.compile(r"([A-Za-z_][A-Za-z0-9_-]*)|\[(-?\d+)\]")


def _walk_path(value: Any, path: str) -> tuple[Any, bool]:
    """Walk a dotted/indexed path. Returns (value, found)."""
    cursor = value
    pos = 0
    while pos < len(path):
        if path[pos] == ".":
            pos += 1
            continue
        m = _PATH_TOKEN.match(path, pos)
        if m is None:
            raise ValueError(f"json: invalid path token at offset {pos}")
        key, index = m.group(1), m.group(2)
        if key is not None:
            if not isinstance(cursor, dict) or key not in cursor:
                return (None, False)
            cursor = cursor[key]
        else:
            if not isinstance(cursor, list):
                return (None, False)
            try:
                cursor = cursor[int(index)]
            except (IndexError, ValueError):
                return (None, False)
        pos = m.end()
    return (cursor, True)


PARAMS = ToolParams(
    group="Values and text",
    about="Reads, writes and picks from JSON.",
    modes=(
        Mode("parse", "Reads JSON text, and gives the value in it."),
        Mode("stringify", "Writes a value as JSON text."),
        Mode("extract", "Gives one part of a value, found by its path."),
    ),
    default_mode="parse",
    takes=(
        Param("input", "any", "With `parse`, the JSON text. With `stringify`, any value. With `extract`, a value, or JSON text.", needed=("parse",), default_about="`null`"),
        Param("path", "text", "Where the part is: names with dots between them, and places in a list in brackets, such as `user.pets[0].name`.", modes=("extract",), needed=True),
        Param("indent", "int", "How many spaces to indent each level with.", modes=("stringify",), default_about="everything on one line"),
        Param("default", "any", "What to give when there is nothing at `path`.", modes=("extract",), default=None),
    ),
    electricity=True,
    example="""
- type: tool
  name: first_pet
  provider: json
  params:
    mode: extract
    input: '{"user": {"pets": [{"name": "Rex"}]}}'
    path: user.pets[0].name
""",
)


@dataclass(frozen=True)
class JsonPlugin:
    name: str = "json"

    def execute(
        self,
        *,
        params: dict[str, Any],
        timeout_seconds: int = 300,
    ) -> ToolResult:
        del timeout_seconds
        mode = str(params.get("mode", "parse")).lower()
        if mode == "parse":
            text = params.get("input")
            if not isinstance(text, str):
                raise ValueError(
                    "JsonPlugin: parse mode requires params['input'] as a string."
                )
            try:
                value = _json.loads(text)
            except _json.JSONDecodeError as exc:
                raise ValueError(f"json: parse failed: {exc}") from exc
        elif mode == "stringify":
            indent = params.get("indent")
            value = _json.dumps(
                params.get("input"),
                indent=int(indent) if indent is not None else None,
                ensure_ascii=False,
                default=str,
            )
        elif mode == "extract":
            subject = params.get("input")
            if isinstance(subject, str):
                try:
                    subject = _json.loads(subject)
                except _json.JSONDecodeError as exc:
                    raise ValueError(
                        f"json: extract input is a string but not valid JSON: {exc}"
                    ) from exc
            path = params.get("path")
            if not isinstance(path, str) or not path:
                raise ValueError(
                    "JsonPlugin: extract mode requires params['path']."
                )
            found_value, hit = _walk_path(subject, path)
            value = found_value if hit else params.get("default")
        else:
            raise ValueError(f"json: unknown mode {mode!r}")

        return ToolResult(
            value=value,
            raw={"mode": mode},
            stdout=None,
            stderr=None,
            exit_code=None,
        )

    def check(self) -> CheckResult:
        return CheckResult(ok=True, missing=[])
