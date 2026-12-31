"""Webhook POST tool plugin via requests.

Optional dep: ``requests``. Install with ``pip install circuitry-cof[webhook]``.

Why a separate plugin from ``http``? The http tool uses stdlib urllib
to keep circuitry dependency-free. Webhook callers typically want
features that requests provides cleanly: easy connection pooling, retry
on transient failures, multipart bodies, robust redirect handling.

Returns ``value`` = parsed JSON body if Content-Type is JSON, else text.
``exit_code`` is always ``None`` — this plugin issues no process; the HTTP
status lands on ``meta.status_code`` (from ``raw["status"]``). ``stderr``
carries the status and, when available, a bounded redacted excerpt of the
response body on non-2xx.
"""

from __future__ import annotations

import importlib.util
import time
from dataclasses import dataclass
from typing import Any

from .. import http_conventions
from ..preflight import CheckResult
from .base import ToolResult, _as_bool, http_error_excerpt
from .tool_params import OneOf, Param, ToolParams

PARAMS = ToolParams(
    group="The internet",
    about="Posts to a webhook.",
    takes=(
        Param("url", "text", "The address of the webhook.", needed=True),
        Param("method", "text", "What kind of request to send.", default="POST", strict=True),
        Param("json", "any", "What to send, as JSON."),
        Param("data", "any", "What to send, as a form (a mapping) or as it is (a text)."),
        Param("headers", "mapping", "Headers to send along, by name.", default_about="none", takes_too=("list",)),
        Param("params", "mapping", "What to add to the address after the `?`, by name.", default_about="nothing", takes_too=("text", "list"), strict=True),
        Param("retries", "int", "How often to try again when the server can't be reached or has an error of its own (500 to 599). It waits longer each time.", default=0),
        Param("fail_on_error", "bool", "Fails the step when the server answers with an error (400 or more). With `false` the step goes on, and `meta.status_code` has the number.", default=True),
    ),
    one_of=(OneOf(("json", "data"), needed=False),),
    extra="webhook",
    example="""
- type: tool
  name: tell
  provider: webhook
  params:
    url: https://example.com/hooks/done
    json: {status: finished}
""",
)


@dataclass(frozen=True)
class WebhookPlugin:
    name: str = "webhook"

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
                "webhook: requests not installed. "
                "Install with: pip install requests"
            ) from exc

        url = params.get("url")
        if not isinstance(url, str) or not url.strip():
            raise ValueError("webhook requires params['url'].")
        method = str(params.get("method") or "POST").upper()
        headers = dict(params.get("headers") or {})
        json_body = params.get("json")
        data_body = params.get("data")
        if json_body is not None and data_body is not None:
            raise ValueError(
                "webhook: pass either params['json'] or params['data'], not both."
            )
        query = params.get("params")
        retries = int(params.get("retries") or 0)
        fail_on_error = _as_bool(params.get("fail_on_error"), default=True)

        last_error: Exception | None = None
        last_status: int | None = None
        last_text: str = ""
        last_headers: dict[str, str] = {}

        for attempt in range(retries + 1):
            try:
                with http_conventions.requests_session(requests) as session:
                    resp = session.request(
                        method=method,
                        url=url.strip(),
                        headers=headers,
                        json=json_body,
                        data=data_body,
                        params=query,
                        timeout=int(timeout_seconds),
                    )
                last_status = int(resp.status_code)
                last_text = resp.text
                last_headers = {k.lower(): v for k, v in resp.headers.items()}
                if 500 <= resp.status_code < 600 and attempt < retries:
                    # Transient — back off and retry.
                    time.sleep(min(30.0, 2.0 ** attempt))
                    continue
                break
            except requests.exceptions.RequestException as exc:
                last_error = exc
                if attempt < retries:
                    time.sleep(min(30.0, 2.0 ** attempt))
                    continue
                # requests' own exception text commonly echoes the full
                # request URL, userinfo included (issue #819).
                raise RuntimeError(
                    f"webhook request failed: {http_conventions.scrub_embedded_urls(str(exc))}"
                ) from exc

        if last_status is None:
            raise RuntimeError(
                f"webhook request failed after {retries + 1} attempts: "
                f"{http_conventions.scrub_embedded_urls(str(last_error))}"
            )

        is_json = "json" in (last_headers.get("content-type") or "")
        if is_json and last_text:
            try:
                import json as _json
                value: Any = _json.loads(last_text)
            except ValueError:
                value = last_text
        else:
            value = last_text

        stderr = None
        if not (200 <= last_status < 300):
            excerpt = http_error_excerpt(last_text)
            stderr = f"HTTP {last_status}: {excerpt}" if excerpt else f"HTTP {last_status}"
        return ToolResult(
            value=value,
            raw={
                "url": http_conventions.redact_request_url(url),
                "status": last_status,
                "headers": last_headers,
                "body": last_text,
            },
            stdout=None,
            stderr=stderr,
            exit_code=None,
            ok=not (fail_on_error and last_status >= 400),
        )

    def check(self) -> CheckResult:
        if importlib.util.find_spec("requests") is None:
            return CheckResult(
                ok=False,
                missing=["library:requests"],
                message="pip install requests",
            )
        return CheckResult(ok=True, missing=[])
