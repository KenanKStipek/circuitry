"""TCP port-reachability tool plugin via stdlib socket.

Returns ``value`` = bool (open/closed). A closed port is not a tool
failure — ``ok`` stays ``True`` regardless of open/closed; check ``value``.
``exit_code`` is always ``None``; this plugin issues no process.
"""

from __future__ import annotations

import socket
from dataclasses import dataclass
from typing import Any

from ..preflight import CheckResult
from .base import ToolResult
from .tool_params import Param, ToolParams

PARAMS = ToolParams(
    group="This computer and the network",
    about="Checks whether a port is open.",
    takes=(
        Param("host", "text", "Which computer, by name or address.", needed=True),
        Param("port", "int", "Which port, from 1 to 65535.", needed=True),
        Param("timeout_ms", "ms", "How long to wait for an answer.", default=2000),
    ),
    example="""
- type: tool
  name: database_is_up
  provider: port_check
  params:
    host: localhost
    port: 5432
""",
)


@dataclass(frozen=True)
class PortCheckPlugin:
    name: str = "port_check"

    def execute(
        self,
        *,
        params: dict[str, Any],
        timeout_seconds: int = 300,
    ) -> ToolResult:
        del timeout_seconds
        host = params.get("host")
        port = params.get("port")
        if not isinstance(host, str) or not host:
            raise ValueError("port_check requires params['host'].")
        try:
            port_int = int(port)  # type: ignore[arg-type]
        except (TypeError, ValueError) as exc:
            raise ValueError("port_check requires params['port'] as int.") from exc
        if not (1 <= port_int <= 65535):
            raise ValueError("port_check: port out of range.")
        timeout_s = max(0.1, float(params.get("timeout_ms") or 2000) / 1000.0)

        sock = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
        sock.settimeout(timeout_s)
        try:
            sock.connect((host, port_int))
            open_state = True
            error: str | None = None
        except (TimeoutError, OSError) as exc:
            open_state = False
            error = type(exc).__name__ + ": " + str(exc)
        finally:
            try:
                sock.close()
            except Exception:
                pass

        return ToolResult(
            value=open_state,
            raw={
                "host": host,
                "port": port_int,
                "timeout_seconds": timeout_s,
                "error": error,
            },
            stdout=None,
            stderr=None,
            exit_code=None,
        )

    def check(self) -> CheckResult:
        return CheckResult(ok=True, missing=[])
