"""Screenshot tool plugin via Playwright.

Optional dep: ``playwright`` plus a one-time browser install
(``playwright install chromium``). Install with
``pip install circuitry-cof[screenshot]``.

A focused subset of the playwright plugin for the common case of "load
a URL, save a screenshot". For richer browser interaction use the
``playwright`` plugin directly.
"""

from __future__ import annotations

import importlib.util
from dataclasses import dataclass
from pathlib import Path
from typing import Any

from .. import http_conventions
from ..preflight import CheckResult
from .base import ToolResult, _as_bool
from .tool_params import Param, ToolParams

PARAMS = ToolParams(
    group="The internet",
    about="Takes a picture of a web page.",
    takes=(
        Param("url", "text", "The address of the page.", needed=True),
        Param("output", "text", "The path of the new picture. Its ending, `.png` or `.jpeg`, says what kind.", needed=True),
        Param("full_page", "bool", "Takes the whole page. With `false`, only what fits in the window.", default=True),
        Param("viewport", "mapping", "The size of the window, as `width` and `height` in pixels.", default_about="1280 by 720", leaves_out=True),
        Param("wait_for", "text", "Waits until this is on the page before it takes the picture. It is a CSS selector, such as `#chart`.", default_about="doesn't wait", leaves_out=True),
    ),
    extra="screenshot",
    setup="Get the browser once with `playwright install chromium`.",
    example="""
- type: tool
  name: picture
  provider: screenshot
  params:
    url: https://example.com
    output: example.png
""",
)


@dataclass(frozen=True)
class ScreenshotPlugin:
    name: str = "screenshot"

    def execute(
        self,
        *,
        params: dict[str, Any],
        timeout_seconds: int = 300,
    ) -> ToolResult:
        try:
            from playwright.sync_api import (
                sync_playwright,  # type: ignore[import-not-found]
            )
        except ImportError as exc:
            raise RuntimeError(
                "screenshot: playwright not installed. Install with: "
                "pip install playwright && playwright install chromium"
            ) from exc

        url = params.get("url")
        output = params.get("output")
        if not isinstance(url, str) or not url.strip():
            raise ValueError("screenshot requires params['url'].")
        if not isinstance(output, str) or not output.strip():
            raise ValueError("screenshot requires params['output'].")
        full_page = _as_bool(params.get("full_page"), default=True)
        viewport = params.get("viewport")
        wait_for = params.get("wait_for")

        out_path = Path(output).expanduser()
        out_path.parent.mkdir(parents=True, exist_ok=True)

        with sync_playwright() as pw:
            browser = pw.chromium.launch(headless=True)
            try:
                ctx_kwargs: dict[str, Any] = {}
                if isinstance(viewport, dict):
                    ctx_kwargs["viewport"] = {
                        "width": int(viewport.get("width", 1280)),
                        "height": int(viewport.get("height", 720)),
                    }
                context = browser.new_context(**ctx_kwargs)
                page = context.new_page()
                page.set_default_timeout(int(timeout_seconds) * 1000)
                try:
                    page.goto(url.strip())
                except Exception as exc:
                    # Playwright's own navigation error names the URL,
                    # userinfo included (issue #819).
                    raise RuntimeError(
                        f"screenshot: navigation failed: "
                        f"{http_conventions.scrub_embedded_urls(str(exc))}"
                    ) from exc
                if isinstance(wait_for, str) and wait_for:
                    page.wait_for_selector(wait_for)
                page.screenshot(path=str(out_path), full_page=full_page)
            finally:
                browser.close()

        return ToolResult(
            value=str(out_path),
            raw={"url": http_conventions.redact_request_url(url), "full_page": full_page},
            stdout=None, stderr=None, exit_code=None,
        )

    def check(self) -> CheckResult:
        if importlib.util.find_spec("playwright") is None:
            return CheckResult(
                ok=False,
                missing=["library:playwright"],
                message="pip install playwright && playwright install chromium",
            )
        return CheckResult(ok=True, missing=[])
