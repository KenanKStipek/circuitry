"""Hash tool plugin via stdlib hashlib.
"""

from __future__ import annotations

import base64 as _base64
import hashlib
from dataclasses import dataclass
from pathlib import Path
from typing import Any

from ..preflight import CheckResult
from .base import ToolResult, _as_bool
from .tool_params import Param, ToolParams

ALGORITHMS = (
    "md5", "sha1", "sha224", "sha256", "sha384", "sha512",
    "sha3_256", "sha3_512", "blake2b", "blake2s",
)
OUTPUT_FORMATS = ("hex", "base64")


PARAMS = ToolParams(
    group="Values and text",
    about="Computes a checksum.",
    takes=(
        Param("input", "text", "The text, or the path of a file (see `from_path`).", needed=True),
        Param("algorithm", "text", "How to compute it. `md5` and `sha1` can tell whether a file has changed, but aren't safe for secrets.", default="sha256", values=ALGORITHMS, any_case=True),
        Param("from_path", "bool", "`input` is the path of a file to read.", default=False),
        Param("encoding", "text", "The character encoding of the text. A file is read as it is.", default="utf-8"),
        Param("output_format", "text", "How to write the checksum.", default="hex", values=OUTPUT_FORMATS, any_case=True),
    ),
    electricity=True,
    example="""
- type: tool
  name: checksum
  provider: hash
  params:
    input: download.zip
    from_path: true
""",
)


@dataclass(frozen=True)
class HashPlugin:
    name: str = "hash"

    def execute(
        self,
        *,
        params: dict[str, Any],
        timeout_seconds: int = 300,
    ) -> ToolResult:
        del timeout_seconds
        algorithm = str(params.get("algorithm") or "sha256").lower()
        if algorithm not in ALGORITHMS:
            raise ValueError(
                f"hash: unsupported algorithm {algorithm!r}. "
                f"Supported: {sorted(ALGORITHMS)}"
            )
        output_format = str(params.get("output_format") or "hex").lower()
        if output_format not in OUTPUT_FORMATS:
            raise ValueError("hash: output_format must be 'hex' or 'base64'.")

        try:
            hasher = hashlib.new(algorithm)
        except ValueError as exc:
            raise ValueError(f"hash: hashlib refused {algorithm!r}: {exc}") from exc

        if _as_bool(params.get("from_path")):
            src = params.get("input")
            if not isinstance(src, str) or not src:
                raise ValueError("hash: from_path=True requires params['input'] path.")
            path = Path(src).expanduser()
            with open(path, "rb") as fh:
                while True:
                    chunk = fh.read(65536)
                    if not chunk:
                        break
                    hasher.update(chunk)
        else:
            text = params.get("input")
            if not isinstance(text, str):
                raise ValueError("hash: in-memory mode requires params['input'] as str.")
            encoding = str(params.get("encoding") or "utf-8")
            hasher.update(text.encode(encoding))

        digest_bytes = hasher.digest()
        if output_format == "hex":
            value = digest_bytes.hex()
        else:
            value = _base64.b64encode(digest_bytes).decode("ascii")

        return ToolResult(
            value=value,
            raw={"algorithm": algorithm, "output_format": output_format},
            stdout=None, stderr=None, exit_code=None,
        )

    def check(self) -> CheckResult:
        return CheckResult(ok=True, missing=[])
