"""Hexadecimal encode / decode tool plugin via stdlib bytes.hex / bytes.fromhex.
"""

from __future__ import annotations

from dataclasses import dataclass
from typing import Any

from ..preflight import CheckResult
from .base import ToolResult
from .tool_params import Mode, Param, ToolParams

PARAMS = ToolParams(
    group="Values and text",
    about="Encodes and decodes hexadecimal.",
    modes=(
        Mode("encode", "Turns text into hexadecimal digits."),
        Mode("decode", "Turns hexadecimal digits back into text. What isn't a letter or a digit is skipped."),
    ),
    default_mode="encode",
    takes=(
        Param("input", "text", "The text to encode, or the digits to decode.", needed=True),
        Param("encoding", "text", "The character encoding of the plain text.", default="utf-8"),
        Param("separator", "text", "One character to put between every two digits, such as `:`.", modes=("encode",), default_about="none", takes_too=("number",)),
    ),
    example="""
- type: tool
  name: digits
  provider: hex
  params:
    input: "Hello"
    separator: ":"
""",
)


@dataclass(frozen=True)
class HexPlugin:
    name: str = "hex"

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
            raise ValueError("hex requires params['input'] as a string.")
        encoding = str(params.get("encoding") or "utf-8")

        if mode == "encode":
            sep = str(params.get("separator") or "")
            data = text.encode(encoding)
            value = data.hex(sep) if sep else data.hex()
        elif mode == "decode":
            cleaned = "".join(ch for ch in text if ch.isalnum())
            try:
                raw = bytes.fromhex(cleaned)
            except ValueError as exc:
                raise ValueError(f"hex: decode failed: {exc}") from exc
            value = raw.decode(encoding, errors="replace")
        else:
            raise ValueError(f"hex: unknown mode {mode!r}")

        return ToolResult(
            value=value,
            raw={"mode": mode},
            stdout=None, stderr=None, exit_code=None,
        )

    def check(self) -> CheckResult:
        return CheckResult(ok=True, missing=[])
