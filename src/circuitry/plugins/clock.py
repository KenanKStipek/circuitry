"""Clock tool plugin — returns the current wall-clock time.
"""

from __future__ import annotations

from dataclasses import dataclass
from datetime import datetime, timezone, tzinfo
from typing import Any

from ..preflight import CheckResult
from .base import ToolResult, _as_bool
from .tool_params import WRITTEN_AS_TEXT, Param, ToolParams

#: ISO 8601, with the offset from UTC.
DEFAULT_FORMAT = "%Y-%m-%dT%H:%M:%S%z"

PARAMS = ToolParams(
    group="Values and text",
    about="Tells the time.",
    takes=(
        Param("format", "text", "How to write the time, with the codes of `strftime`: `%Y-%m-%d` is the date.", default=DEFAULT_FORMAT, takes_too=WRITTEN_AS_TEXT, strict=True),
        Param("timezone", "text", "The time zone, such as `Europe/Berlin`.", default="UTC"),
        Param("epoch", "bool", "Gives the seconds since 1970 as a number. `format` then does nothing.", default=False),
    ),
    electricity=True,
    example="""
- type: tool
  name: today
  provider: clock
  params:
    format: "%Y-%m-%d"
    timezone: Europe/Berlin
""",
)


@dataclass(frozen=True)
class ClockPlugin:
    name: str = "clock"

    def execute(
        self,
        *,
        params: dict[str, Any],
        timeout_seconds: int = 300,
    ) -> ToolResult:
        del timeout_seconds
        epoch_mode = _as_bool(params.get("epoch"))
        tz_name = params.get("timezone")
        tz: tzinfo
        if tz_name:
            try:
                from zoneinfo import ZoneInfo

                tz = ZoneInfo(str(tz_name))
            except Exception as exc:
                raise ValueError(f"clock: unknown timezone {tz_name!r}") from exc
        else:
            tz = timezone.utc

        now = datetime.now(tz)
        if epoch_mode:
            value: Any = int(now.timestamp())
        else:
            fmt = str(params.get("format", DEFAULT_FORMAT))
            value = now.strftime(fmt)

        return ToolResult(
            value=value,
            raw={
                "iso": now.isoformat(),
                "epoch": int(now.timestamp()),
                "timezone": str(tz),
            },
            stdout=None,
            stderr=None,
            exit_code=None,
        )

    def check(self) -> CheckResult:
        return CheckResult(ok=True, missing=[])
