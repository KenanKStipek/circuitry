"""Weather tool plugin via wttr.in (free, no key, ASCII-by-default).

Mutually exclusive: ``format`` and ``json``.
"""

from __future__ import annotations

import json as _json
import shutil
import urllib.parse
from dataclasses import dataclass
from typing import Any

from .. import http_conventions
from ..curl_support import curl_failure_message, run_curl
from ..preflight import CheckResult
from .base import ToolResult, _as_bool
from .tool_params import WRITTEN_AS_TEXT, OneOf, Param, ToolParams

PARAMS = ToolParams(
    group="The internet",
    about="Looks up the weather.",
    takes=(
        Param("location", "text", "A city, the code of an airport, or a place as `@latitude,longitude`.", default_about="where your internet address is", takes_too=WRITTEN_AS_TEXT, strict=True),
        Param("format", "text", "What to say, with the codes of wttr.in: `%C` is the sky, `%t` the temperature.", default_about="a small picture of the weather, in letters", takes_too=WRITTEN_AS_TEXT, strict=True),
        Param("json", "bool", "Gives the whole forecast as data.", default=False),
    ),
    one_of=(OneOf(("format", "json"), needed=False),),
    programs=("curl",),
    example="""
- type: tool
  name: weather
  provider: weather
  params:
    location: Lisbon
    format: "%C, %t"
""",
)


@dataclass(frozen=True)
class WeatherPlugin:
    name: str = "weather"

    def execute(
        self,
        *,
        params: dict[str, Any],
        timeout_seconds: int = 300,
    ) -> ToolResult:
        location = str(params.get("location") or "").strip()
        format_str = params.get("format")
        as_json = _as_bool(params.get("json"))
        if format_str and as_json:
            raise ValueError(
                "weather: pass either params['format'] or params['json'], not both."
            )

        if shutil.which("curl") is None:
            raise RuntimeError("weather: curl not on PATH.")

        # wttr.in expects the location as the path segment.
        path = urllib.parse.quote(location, safe="@,.+-")
        query: dict[str, str] = {}
        if as_json:
            query["format"] = "j1"
        elif format_str:
            query["format"] = str(format_str)

        url = f"https://wttr.in/{path}"
        if query:
            url += "?" + urllib.parse.urlencode(query)

        proc = run_curl(
            url=url,
            headers={"Accept-Language": "en"},
            timeout_seconds=timeout_seconds,
        )
        if proc.returncode != 0:
            raise RuntimeError(
                curl_failure_message(
                    source="weather",
                    url=url,
                    returncode=proc.returncode,
                    stdout=proc.stdout,
                    stderr=proc.stderr,
                )
            )

        body = proc.stdout
        if as_json:
            try:
                value: Any = _json.loads(body)
            except _json.JSONDecodeError as exc:
                raise RuntimeError(
                    f"weather: expected JSON but parse failed: {exc}"
                ) from exc
        else:
            value = body.strip()

        return ToolResult(
            value=value,
            raw={"url": http_conventions.redact_request_url(url), "body": body},
            stdout=None, stderr=None, exit_code=proc.returncode,
        )

    def check(self) -> CheckResult:
        if shutil.which("curl") is None:
            return CheckResult(ok=False, missing=["binary:curl"])
        return CheckResult(ok=True, missing=[])
