"""Web page fetch + main-content extraction tool plugin.

Fetches a URL with ``requests`` and runs the response through
``trafilatura`` to strip boilerplate (navigation, ads, footers) and
return only the article content.

Optional deps: ``requests``, ``trafilatura``. Install with
``pip install circuitry-cof[web_fetch]``.

ToolResult's ``exit_code`` is always ``None`` — this plugin issues no
process. The HTTP status lands on ``meta.status_code`` (from
``raw["status"]``), not ``exit_code``.
"""

from __future__ import annotations

import importlib.util
from dataclasses import dataclass
from typing import Any

from .. import http_conventions
from ..preflight import CheckResult
from .base import ToolResult, _as_bool, http_error_excerpt
from .tool_params import WRITTEN_AS_TEXT, Mode, Param, ToolParams

_DEFAULT_UA = "circuitry/0.1 (+https://github.com/kenankstipek/circuitry)"


PARAMS = ToolParams(
    group="The internet",
    about="Reads the main text of a web page.",
    modes=(
        Mode("text", "Gives the main text, without menus and ads."),
        Mode("markdown", "The same, with its headings and links as Markdown."),
        Mode("html", "Gives the whole page as the server sent it."),
        Mode("json", "Reads the answer as JSON."),
    ),
    default_mode="text",
    takes=(
        Param("url", "text", "The address of the page.", needed=True),
        Param("timeout_ms", "ms", "How long to wait for the server, each time that it is quiet. It can't be longer than the step has.", default_about="as long as the step has"),
        Param("user_agent", "text", "What to tell the server about who asks.", default=_DEFAULT_UA, takes_too=WRITTEN_AS_TEXT, strict=True),
        Param("include_images", "bool", "Keeps the links to pictures.", modes=("text", "markdown"), default=False),
        Param("fail_on_error", "bool", "Fails the step when the server answers with an error (400 or more). With `false` the step goes on, and `meta.status_code` has the number.", default=True),
    ),
    extra="web_fetch",
    example="""
- type: tool
  name: article
  provider: web_fetch
  params:
    url: https://example.com
    mode: markdown
""",
)


@dataclass(frozen=True)
class WebFetchPlugin:
    name: str = "web_fetch"

    def execute(
        self,
        *,
        params: dict[str, Any],
        timeout_seconds: int = 300,
    ) -> ToolResult:
        try:
            import requests  # type: ignore[import-not-found]
        except ImportError as exc:
            raise RuntimeError(
                "web_fetch: requests not installed. "
                "Install with: pip install requests trafilatura"
            ) from exc

        url = params.get("url")
        if not isinstance(url, str) or not url.strip():
            raise ValueError("web_fetch requires params['url'].")
        mode = str(params.get("mode") or "text").lower()
        if mode not in PARAMS.mode_names:
            raise ValueError(
                f"web_fetch: mode must be text|markdown|html|json, got {mode!r}"
            )
        timeout_ms_param = params.get("timeout_ms")
        timeout_ms = (
            min(int(timeout_ms_param), int(timeout_seconds * 1000))
            if timeout_ms_param
            else int(timeout_seconds * 1000)
        )
        ua = str(params.get("user_agent") or _DEFAULT_UA)
        fail_on_error = _as_bool(params.get("fail_on_error"), default=True)

        try:
            with http_conventions.requests_session(requests) as session:
                resp = session.get(
                    url.strip(),
                    headers={"User-Agent": ua},
                    timeout=max(0.1, timeout_ms / 1000.0),
                )
        except requests.exceptions.RequestException as exc:
            # requests' own exception text commonly echoes the full
            # request URL, userinfo included (issue #819).
            raise RuntimeError(
                f"web_fetch request failed: {http_conventions.scrub_embedded_urls(str(exc))}"
            ) from exc

        status = int(resp.status_code)
        text = resp.text
        raw: dict[str, Any] = {
            "url": http_conventions.redact_request_url(url), "status": status, "mode": mode,
            "content_type": resp.headers.get("Content-Type", ""),
        }
        ok = not (fail_on_error and status >= 400)
        stderr = None
        if status >= 400:
            excerpt = http_error_excerpt(text)
            stderr = f"HTTP {status}: {excerpt}" if excerpt else f"HTTP {status}"

        if mode == "html":
            return ToolResult(
                value=text, raw=raw, stdout=None, stderr=stderr, exit_code=None, ok=ok
            )
        if mode == "json":
            try:
                import json as _json
                value: Any = _json.loads(text) if text else None
            except ValueError as exc:
                raise RuntimeError(
                    f"web_fetch: response is not JSON: {exc}"
                ) from exc
            return ToolResult(
                value=value, raw=raw, stdout=None, stderr=stderr, exit_code=None, ok=ok
            )

        # text / markdown — needs trafilatura.
        try:
            import trafilatura  # type: ignore[import-not-found]
        except ImportError as exc:
            raise RuntimeError(
                "web_fetch: trafilatura not installed (required for "
                "text/markdown modes). Install with: pip install trafilatura"
            ) from exc

        output_format = "markdown" if mode == "markdown" else "txt"
        extracted = trafilatura.extract(
            text,
            output_format=output_format,
            include_images=_as_bool(params.get("include_images")),
            url=url,
        ) or ""
        return ToolResult(
            value=extracted, raw=raw, stdout=None, stderr=stderr, exit_code=None, ok=ok
        )

    def check(self) -> CheckResult:
        missing: list[str] = []
        if importlib.util.find_spec("requests") is None:
            missing.append("library:requests")
        if importlib.util.find_spec("trafilatura") is None:
            missing.append("library:trafilatura")
        if missing:
            return CheckResult(
                ok=False,
                missing=missing,
                message="pip install requests trafilatura",
            )
        return CheckResult(ok=True, missing=[])
