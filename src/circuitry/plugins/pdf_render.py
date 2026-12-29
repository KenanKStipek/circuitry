"""PDF render tool plugin.

Renders HTML to PDF via either ``weasyprint`` or ``wkhtmltopdf``,
whichever is on PATH (preference: weasyprint). Pure-Python pdf engines
(Reportlab etc) aren't used here — those would be separate plugins
focused on programmatic PDF construction; this one targets HTML→PDF.
"""

from __future__ import annotations

import tempfile
from dataclasses import dataclass
from pathlib import Path
from typing import Any

from ..core.cancellation import run_tracked
from ..preflight import CheckResult
from ._subprocess import ProcessExitError, resolve_binary
from .base import ToolResult, _as_bool
from .tool_params import Param, ToolParams

_CANDIDATES = ("weasyprint", "wkhtmltopdf")


PARAMS = ToolParams(
    group="Pictures, sound and documents",
    about="Makes a PDF of HTML.",
    takes=(
        Param("input", "text", "The HTML to make it from, or the path of a file (see `from_path`).", needed=True),
        Param("output", "text", "The path of the new PDF.", needed=True),
        Param("from_path", "bool", "`input` is the path of a file to read.", default=False),
        Param("base_url", "text", "Where the pictures and styles are that the HTML names without an address. `wkhtmltopdf` doesn't use it.", default_about="beside the HTML file", leaves_out=True),
    ),
    programs=_CANDIDATES,
    electricity=True,
    example="""
- type: tool
  name: pdf
  provider: pdf_render
  params:
    input: "<h1>The weekly report</h1>"
    output: report.pdf
""",
)


@dataclass(frozen=True)
class PdfRenderPlugin:
    name: str = "pdf_render"

    def execute(
        self,
        *,
        params: dict[str, Any],
        timeout_seconds: int = 300,
    ) -> ToolResult:
        output = params.get("output")
        if not isinstance(output, str) or not output:
            raise ValueError("pdf_render: params['output'] required.")
        binary = resolve_binary(_CANDIDATES)
        if binary is None:
            raise RuntimeError(
                f"pdf_render: none of {list(_CANDIDATES)} on PATH."
            )

        from_path = _as_bool(params.get("from_path"))
        src_payload = params.get("input")
        if not isinstance(src_payload, str):
            raise ValueError("pdf_render: params['input'] must be a string.")

        out_path = Path(output).expanduser()
        out_path.parent.mkdir(parents=True, exist_ok=True)

        # Build invocation per-binary. Both accept (input, output) as
        # positional args; weasyprint additionally supports --base-url.
        is_weasy = Path(binary).name == "weasyprint" or binary.endswith("/weasyprint")

        with tempfile.TemporaryDirectory() as tmp_dir:
            input_arg = src_payload
            if not from_path:
                input_arg = str(Path(tmp_dir) / "input.html")
                Path(input_arg).write_text(src_payload, encoding="utf-8")

            cmd = [binary, str(input_arg), str(out_path)]
            if is_weasy and isinstance(params.get("base_url"), str):
                cmd.insert(1, "--base-url")
                cmd.insert(2, str(params["base_url"]))

            proc = run_tracked(cmd, timeout=int(timeout_seconds))

        if proc.returncode != 0:
            raise ProcessExitError(
                f"pdf_render: {Path(binary).name} failed (exit {proc.returncode}): "
                f"{(proc.stderr or proc.stdout).strip()}",
                exit_code=proc.returncode,
            )

        return ToolResult(
            value=str(out_path),
            raw={"binary": binary, "args": cmd[1:]},
            stdout=proc.stdout,
            stderr=proc.stderr,
            exit_code=proc.returncode,
        )

    def check(self) -> CheckResult:
        if resolve_binary(_CANDIDATES):
            return CheckResult(ok=True, missing=[])
        return CheckResult(
            ok=False,
            missing=["binary:weasyprint"],
            message="install weasyprint (preferred) or wkhtmltopdf.",
        )
