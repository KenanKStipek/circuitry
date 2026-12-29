"""Gzip compression tool plugin via stdlib gzip.
"""

from __future__ import annotations

import base64
import gzip as _gzip
import io
from dataclasses import dataclass
from pathlib import Path
from typing import Any

from ..core.output_limit import read_limited
from ..preflight import CheckResult
from .base import ToolResult, _as_bool
from .tool_params import Mode, Param, ToolParams, When

PARAMS = ToolParams(
    group="Files and archives",
    about="Compresses and expands gzip.",
    modes=(
        Mode("compress", "Makes something smaller. Without a file, the result is Base64 text."),
        Mode("decompress", "Brings it back. Without a file, `input` has to be Base64 text."),
    ),
    default_mode="compress",
    takes=(
        Param("input", "text", "The text, or the path of a file (see `from_path`).", needed=True),
        Param("from_path", "bool", "`input` is the path of a file, and the result goes to the file `output`.", default=False),
        Param("output", "text", "The path of the new file.", only_with=When("from_path", (True,)), needed_with=When("from_path", (True,))),
        Param("encoding", "text", "The character encoding of the plain text.", default="utf-8", only_with=When("from_path", (False,))),
    ),
    example="""
- type: tool
  name: smaller
  provider: gzip
  params:
    mode: compress
    from_path: true
    input: report.txt
    output: report.txt.gz
""",
)


@dataclass(frozen=True)
class GzipPlugin:
    name: str = "gzip"

    def execute(
        self,
        *,
        params: dict[str, Any],
        timeout_seconds: int = 300,
    ) -> ToolResult:
        del timeout_seconds
        mode = str(params.get("mode") or "compress").lower()
        if mode not in PARAMS.mode_names:
            raise ValueError(f"gzip: unknown mode {mode!r}")
        from_path = _as_bool(params.get("from_path"))
        output_param = params.get("output")
        encoding = str(params.get("encoding") or "utf-8")

        if from_path:
            src = params.get("input")
            if not isinstance(src, str) or not src:
                raise ValueError("gzip: from_path=True requires params['input'] path.")
            if not isinstance(output_param, str) or not output_param:
                raise ValueError(
                    "gzip: from_path=True requires params['output'] path."
                )
            src_path = Path(src).expanduser()
            dst_path = Path(output_param).expanduser()
            dst_path.parent.mkdir(parents=True, exist_ok=True)
            if mode == "compress":
                with open(src_path, "rb") as src_f, _gzip.open(dst_path, "wb") as out_f:
                    out_f.writelines(src_f)
            else:
                with _gzip.open(src_path, "rb") as src_f, open(dst_path, "wb") as out_f:
                    out_f.writelines(src_f)
            return ToolResult(
                value=str(dst_path),
                raw={"mode": mode, "input_bytes": src_path.stat().st_size},
                stdout=None, stderr=None, exit_code=None,
            )

        # In-memory path — input is a string payload.
        text = params.get("input")
        if not isinstance(text, str):
            raise ValueError("gzip: in-memory mode requires params['input'] as str.")
        if mode == "compress":
            compressed = _gzip.compress(text.encode(encoding))
            value: Any = base64.b64encode(compressed).decode("ascii")
            raw = {"compressed_bytes": len(compressed), "encoding": "base64"}
        else:
            try:
                blob = base64.b64decode(text, validate=True)
            except Exception as exc:
                raise ValueError(
                    "gzip: in-memory decompress expects base64 input."
                ) from exc
            with _gzip.open(io.BytesIO(blob), "rb") as unpacked:
                value = read_limited(unpacked, "gzip: the unpacked input").decode(encoding)
            raw = {"decompressed_bytes": len(value.encode(encoding))}
        return ToolResult(
            value=value, raw=raw, stdout=None, stderr=None, exit_code=None,
        )

    def check(self) -> CheckResult:
        return CheckResult(ok=True, missing=[])
