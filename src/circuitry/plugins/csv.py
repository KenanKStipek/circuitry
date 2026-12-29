"""CSV tool plugin — parse and serialise via stdlib csv.
"""

from __future__ import annotations

import csv as _csv
import io
from dataclasses import dataclass
from pathlib import Path
from typing import Any

from ..core.output_limit import decode_text, read_file_limited
from ..preflight import CheckResult
from .base import ToolResult, _as_bool
from .tool_params import Mode, Param, ToolParams

PARAMS = ToolParams(
    group="Files and archives",
    about="Reads and writes CSV.",
    modes=(
        Mode("parse", "Reads CSV text, and gives a list with one entry for each row."),
        Mode("write", "Makes CSV text from a list of rows."),
    ),
    default_mode="parse",
    takes=(
        Param("input", "text | list", "With `parse`, the CSV text, or the path of a file (see `from_path`). With `write`, the rows: a list of mappings, or a list of lists.", needed=True),
        Param("delimiter", "text", "The character between two cells.", default=",", takes_too=("number",)),
        Param("has_header", "bool", "The first row has the names of the columns, and each row becomes a mapping. With `false`, each row is a list.", modes=("parse",), default=True),
        Param("from_path", "bool", "`input` is the path of a file to read.", modes=("parse",), default=False),
        Param("header", "list[text]", "The names of the columns, in their order.", modes=("write",), default_about="the names in the rows, when they are mappings; otherwise no header", takes_too=("text", "mapping"), any_entries=True),
    ),
    example="""
- type: tool
  name: rows
  provider: csv
  params:
    mode: parse
    input: people.csv
    from_path: true
""",
)


@dataclass(frozen=True)
class CsvPlugin:
    name: str = "csv"

    def execute(
        self,
        *,
        params: dict[str, Any],
        timeout_seconds: int = 300,
    ) -> ToolResult:
        del timeout_seconds
        mode = str(params.get("mode", "parse")).lower()
        delimiter = str(params.get("delimiter") or ",")

        if mode == "parse":
            return self._parse(params, delimiter)
        if mode == "write":
            return self._write(params, delimiter)
        raise ValueError(f"csv: unknown mode {mode!r}")

    @staticmethod
    def _parse(params: dict[str, Any], delimiter: str) -> ToolResult:
        text = params.get("input")
        if not isinstance(text, str):
            raise ValueError("csv: parse requires params['input'] as a string.")
        if _as_bool(params.get("from_path")):
            text = decode_text(read_file_limited(Path(text).expanduser(), "csv"), "utf-8")
        has_header = _as_bool(params.get("has_header"), default=True)
        reader = _csv.reader(io.StringIO(text), delimiter=delimiter)
        rows = list(reader)
        if has_header and rows:
            header, *body = rows
            value: Any = [dict(zip(header, row, strict=False)) for row in body]
        else:
            value = rows
        return ToolResult(
            value=value,
            raw={"rows": len(rows), "has_header": has_header},
            stdout=None,
            stderr=None,
            exit_code=None,
        )

    @staticmethod
    def _write(params: dict[str, Any], delimiter: str) -> ToolResult:
        rows = params.get("input")
        if not isinstance(rows, list):
            raise ValueError(
                "csv: write requires params['input'] as a list of rows."
            )
        buf = io.StringIO()
        if rows and isinstance(rows[0], dict):
            fieldnames = params.get("header")
            if not fieldnames:
                # Preserve insertion order across all rows.
                fieldnames = list(
                    {k: None for r in rows if isinstance(r, dict) for k in r}.keys()
                )
            dict_writer = _csv.DictWriter(
                buf, fieldnames=list(fieldnames), delimiter=delimiter
            )
            dict_writer.writeheader()
            for row in rows:
                dict_writer.writerow(row)
        else:
            list_writer = _csv.writer(buf, delimiter=delimiter)
            header = params.get("header")
            if header:
                list_writer.writerow(header)
            for row in rows:
                list_writer.writerow(row)
        text = buf.getvalue()
        return ToolResult(
            value=text,
            raw={"bytes": len(text.encode("utf-8"))},
            stdout=None,
            stderr=None,
            exit_code=None,
        )

    def check(self) -> CheckResult:
        return CheckResult(ok=True, missing=[])
