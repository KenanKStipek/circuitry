"""Base64 encode / decode tool plugin via stdlib base64.
"""

from __future__ import annotations

import base64 as _base64
from dataclasses import dataclass
from typing import Any

from ..preflight import CheckResult
from .base import ToolResult, _as_bool
from .tool_params import Mode, Param, ToolParams

PARAMS = ToolParams(
    group="Values and text",
    about="Encodes and decodes Base64.",
    modes=(
        Mode("encode", "Turns text into Base64."),
        Mode("decode", "Turns Base64 back into text."),
    ),
    default_mode="encode",
    takes=(
        Param("input", "text", "The text to encode, or the Base64 to decode.", needed=True),
        Param("encoding", "text", "The character encoding of the plain text.", default="utf-8"),
        Param("urlsafe", "bool", "Uses `-` and `_` in place of `+` and `/`, and no `=` at the end, so that the result can stand in a web address.", default=False),
    ),
    example="""
- type: tool
  name: encoded
  provider: base64
  params:
    mode: encode
    input: "Hello, world"
""",
)


@dataclass(frozen=True)
class Base64Plugin:
    name: str = "base64"

    def execute(
        self,
        *,
        params: dict[str, Any],
        timeout_seconds: int = 300,
    ) -> ToolResult:
        del timeout_seconds
        mode = str(params.get("mode") or "encode").lower()
        text = params.get("input")
        if not isinstance(text, str):
            raise ValueError("base64 requires params['input'] as a string.")
        urlsafe = _as_bool(params.get("urlsafe"))
        encoding = str(params.get("encoding") or "utf-8")

        if mode == "encode":
            data = text.encode(encoding)
            if urlsafe:
                value = _base64.urlsafe_b64encode(data).decode("ascii").rstrip("=")
            else:
                value = _base64.b64encode(data).decode("ascii")
        elif mode == "decode":
            try:
                if urlsafe:
                    # Re-pad: base64 expects len % 4 == 0.
                    pad = "=" * (-len(text) % 4)
                    raw = _base64.urlsafe_b64decode(text + pad)
                else:
                    raw = _base64.b64decode(text, validate=True)
            except Exception as exc:
                raise ValueError(f"base64: decode failed: {exc}") from exc
            value = raw.decode(encoding, errors="replace")
        else:
            raise ValueError(f"base64: unknown mode {mode!r}")

        return ToolResult(
            value=value,
            raw={"mode": mode, "urlsafe": urlsafe},
            stdout=None, stderr=None, exit_code=None,
        )

    def check(self) -> CheckResult:
        return CheckResult(ok=True, missing=[])
