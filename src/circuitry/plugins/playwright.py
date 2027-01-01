"""Browser automation tool plugin via Playwright (sync API).

Optional dep: ``playwright`` plus a one-time browser install
(:func:`~circuitry.python_libraries.command_to_get_browser`). Its extra is ``playwright``.

Each ``execute()`` call launches an ephemeral browser, runs the
specified steps, and tears it down. This keeps the plugin stateless at
the cost of startup latency per call — for high-volume use the
orchestration should batch operations into a single ``steps`` list.
"""

from __future__ import annotations

import importlib.util
from dataclasses import dataclass
from typing import Any

from .. import http_conventions
from ..core.output_limit import held_to_limit
from ..preflight import CheckResult
from ..python_libraries import command_to_get_browser, how_to_add
from .base import ToolResult, _as_bool
from .tool_params import Mode, Param, ToolParams

_VALID_BROWSERS = ("chromium", "firefox", "webkit")


def _action(step: dict[str, Any]) -> str:
    return str(step.get("action") or "").lower()


def _checked_steps(steps: Any) -> list[dict[str, Any]]:
    if not isinstance(steps, list) or not steps:
        raise ValueError(
            "playwright steps mode requires params['steps'] as a list with at least one step."
        )
    for i, step in enumerate(steps):
        if not isinstance(step, dict):
            raise ValueError(f"playwright: steps[{i}] must be a dict.")
        action = _action(step)
        if action not in ("click", "fill", "wait_for", "extract"):
            raise ValueError(f"playwright: steps[{i}] unknown action {action!r}")
        if not isinstance(step.get("selector"), str):
            raise ValueError(
                f"playwright: steps[{i}] action {action!r} requires 'selector'."
            )
    return steps


def _run_steps(page: Any, steps: list[dict[str, Any]]) -> Any:
    """Execute ordered ``steps``, which :func:`_checked_steps` has looked at,
    against ``page``. Returns the last extraction result (or None if no extract
    step ran)."""
    last_extract: Any = None
    for step in steps:
        action, selector = _action(step), step["selector"]
        if action == "click":
            page.click(selector)
        elif action == "fill":
            page.fill(selector, str(step.get("value") or ""))
        elif action == "wait_for":
            page.wait_for_selector(selector)
        else:
            attr = str(step.get("attribute") or "text").lower()
            element = page.query_selector(selector)
            if element is None:
                last_extract = None
            elif attr == "text":
                last_extract = element.inner_text()
            elif attr == "html":
                last_extract = element.inner_html()
            else:
                last_extract = element.get_attribute(attr)
    return last_extract


PARAMS = ToolParams(
    group="The internet",
    about="Drives a browser.",
    modes=(
        Mode("text", "Gives the text that a person sees on the page."),
        Mode("html", "Gives the page's HTML, after its scripts have run."),
        Mode("steps", "Clicks, types and reads, one step after the other, and gives what the last `extract` found."),
    ),
    default_mode="text",
    takes=(
        Param("url", "text", "The address of the page.", needed=True),
        Param("steps", "list[mapping]", "What to do on the page. Each one has an `action` (`click`, `fill`, `wait_for` or `extract`) and a `selector`, which says where as in CSS. `fill` takes a `value`. `extract` takes an `attribute`: `text`, `html`, or one of the element's own, such as `href`.", modes=("steps",), needed=True),
        Param("browser", "text", "Which browser to use.", values=_VALID_BROWSERS, any_case=True, default="chromium"),
        Param("headless", "bool", "Runs the browser without a window.", default=True),
        Param("user_agent", "text", "What the browser says that it is.", default_about="the browser's own", leaves_out=True),
    ),
    extra="playwright",
    setup="It also needs a browser, which you get once.",
    example="""
- type: tool
  name: headline
  provider: playwright
  params:
    url: https://example.com
    mode: steps
    steps:
      - {action: extract, selector: h1}
""",
)


def launched(playwright: Any, tool: str, browser: str = "chromium", *, headless: bool = True) -> Any:
    """*browser*, for *tool*. Playwright's own error for one that isn't there names a
    program that pipx and uv don't put on the PATH."""
    try:
        return getattr(playwright, browser).launch(headless=headless)
    except Exception as exc:
        if "Executable doesn't exist" not in str(exc):
            raise
        raise RuntimeError(
            f"{tool}: {browser} isn't there yet. Get it with: {command_to_get_browser(browser)}"
        ) from exc


@dataclass(frozen=True)
class PlaywrightPlugin:
    name: str = "playwright"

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
                f"playwright: playwright not installed. {how_to_add('playwright')}"
            ) from exc

        url = params.get("url")
        if not isinstance(url, str) or not url.strip():
            raise ValueError("playwright requires params['url'].")
        mode = str(params.get("mode") or "text").lower()
        if mode not in PARAMS.mode_names:
            raise ValueError(f"playwright: unknown mode {mode!r}")
        browser_name = str(params.get("browser") or "chromium").lower()
        if browser_name not in _VALID_BROWSERS:
            raise ValueError(
                f"playwright: browser must be {_VALID_BROWSERS}, got {browser_name!r}"
            )
        steps = _checked_steps(params.get("steps")) if mode == "steps" else []
        headless = _as_bool(params.get("headless"), default=True)
        user_agent = params.get("user_agent")

        with sync_playwright() as pw:
            browser = launched(pw, self.name, browser_name, headless=headless)
            try:
                ctx_kwargs: dict[str, Any] = {}
                if isinstance(user_agent, str) and user_agent:
                    ctx_kwargs["user_agent"] = user_agent
                context = browser.new_context(**ctx_kwargs)
                page = context.new_page()
                page.set_default_timeout(int(timeout_seconds) * 1000)
                try:
                    page.goto(url.strip())
                except Exception as exc:
                    # Playwright's own navigation error names the URL,
                    # userinfo included (issue #819).
                    raise RuntimeError(
                        f"playwright: navigation failed: "
                        f"{http_conventions.scrub_embedded_urls(str(exc))}"
                    ) from exc
                if mode == "text":
                    value: Any = held_to_limit(page.inner_text("body"), "playwright: the page")
                elif mode == "html":
                    value = held_to_limit(page.content(), "playwright: the page")
                else:
                    value = _run_steps(page, steps)
                final_url = page.url
            finally:
                browser.close()

        return ToolResult(
            value=value,
            raw={
                "url": http_conventions.redact_request_url(url),
                "final_url": http_conventions.redact_request_url(final_url),
                "mode": mode,
            },
            stdout=None, stderr=None, exit_code=None,
        )

    def check(self) -> CheckResult:
        if importlib.util.find_spec("playwright") is None:
            return CheckResult(
                ok=False,
                missing=["library:playwright"],
            )
        return CheckResult(ok=True, missing=[])
