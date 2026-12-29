"""HTML extraction tool plugin via BeautifulSoup4 + lxml.

Optional deps: ``beautifulsoup4`` and ``lxml``. Install with
``pip install circuitry-cof[html_extract]``.

Returns ``value`` = list of strings (one per matched node).
"""

from __future__ import annotations

import importlib.util
from dataclasses import dataclass
from pathlib import Path
from typing import Any

from ..preflight import CheckResult
from .base import ToolResult, _as_bool, _as_int
from .tool_params import Mode, Param, ToolParams

PARAMS = ToolParams(
    group="Pictures, sound and documents",
    about="Picks parts out of HTML.",
    modes=(
        Mode("text", "Gives the text of each part."),
        Mode("html", "Gives the HTML inside of each part."),
        Mode("attr", "Gives one attribute of each part, such as the address of a link."),
    ),
    default_mode="text",
    takes=(
        Param("input", "text", "The HTML, or the path of a file (see `from_path`).", needed=True),
        Param("selector", "text", "Which parts, as a CSS selector: `article h1` is each heading in an article.", needed=True),
        Param("attribute", "text", "Which attribute, such as `href`.", modes=("attr",), needed=True),
        Param("from_path", "bool", "`input` is the path of a file to read.", default=False),
        Param("limit", "int", "How many parts to give at most.", default_about="all of them"),
    ),
    extra="html_extract",
    example="""
- type: tool
  name: links
  provider: html_extract
  params:
    input: '<a href="/about">About</a>'
    selector: a
    mode: attr
    attribute: href
""",
)


@dataclass(frozen=True)
class HtmlExtractPlugin:
    name: str = "html_extract"

    def execute(
        self,
        *,
        params: dict[str, Any],
        timeout_seconds: int = 300,
    ) -> ToolResult:
        del timeout_seconds
        try:
            from bs4 import BeautifulSoup  # type: ignore[import-not-found]
            from bs4.element import Tag  # type: ignore[import-not-found]
        except ImportError as exc:
            raise RuntimeError(
                "html_extract: beautifulsoup4 not installed. "
                "Install with: pip install beautifulsoup4 lxml"
            ) from exc

        text = params.get("input")
        if not isinstance(text, str):
            raise ValueError("html_extract requires params['input'] as a string.")
        selector = params.get("selector")
        if not isinstance(selector, str) or not selector.strip():
            raise ValueError("html_extract requires params['selector'].")
        mode = str(params.get("mode") or "text").lower()
        if mode not in PARAMS.mode_names:
            raise ValueError(
                f"html_extract: mode must be text|html|attr, got {mode!r}"
            )
        attribute = params.get("attribute")
        if mode == "attr" and (not isinstance(attribute, str) or not attribute):
            raise ValueError("html_extract: mode=attr requires params['attribute'].")
        limit = _as_int(params.get("limit"), param="html_extract: params['limit']")
        if _as_bool(params.get("from_path")):
            text = Path(text).expanduser().read_text(encoding="utf-8")

        # Prefer lxml; fall back to html.parser when lxml isn't available.
        parser = "lxml" if importlib.util.find_spec("lxml") else "html.parser"
        soup = BeautifulSoup(text, parser)
        nodes: list[Tag] = soup.select(selector)
        if limit is not None and limit > 0:
            nodes = nodes[:limit]

        results: list[Any] = []
        for node in nodes:
            if mode == "text":
                results.append(node.get_text(strip=True))
            elif mode == "html":
                results.append(node.decode_contents())
            else:
                # mode == "attr", validated above: attribute is a non-empty str.
                assert isinstance(attribute, str)
                v = node.get(attribute)
                results.append(v if v is not None else "")

        return ToolResult(
            value=results,
            raw={"selector": selector, "mode": mode, "matches": len(results)},
            stdout=None, stderr=None, exit_code=None,
        )

    def check(self) -> CheckResult:
        missing: list[str] = []
        if importlib.util.find_spec("bs4") is None:
            missing.append("library:beautifulsoup4")
        # lxml is preferred but not strictly required (we fall back).
        # Don't surface as missing.
        if missing:
            return CheckResult(
                ok=False,
                missing=missing,
                message="pip install beautifulsoup4 lxml",
            )
        return CheckResult(ok=True, missing=[])
