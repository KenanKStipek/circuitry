"""Process list tool plugin via psutil.

Optional dep: ``psutil``. Install with ``pip install circuitry-cof[psutil]``.

Returns ``value`` = list of dicts:
``{"pid", "name", "username", "status", "cpu_percent", "memory_percent"}``.
"""

from __future__ import annotations

import importlib.util
from dataclasses import dataclass
from typing import Any

from ..preflight import CheckResult
from .base import ToolResult, _as_int
from .tool_params import Param, ToolParams

_VALID_SORT = ("pid", "cpu", "memory", "name")


PARAMS = ToolParams(
    group="This computer and the network",
    about="Lists the running processes.",
    takes=(
        Param("filter", "text", "Only processes with this in their name.", default_about="all of them"),
        Param("sort_by", "text", "What to put them in order by.", values=_VALID_SORT, any_case=True, default="pid"),
        Param("limit", "int", "How many to give at most.", default_about="all of them"),
    ),
    extra="psutil",
    example="""
- type: tool
  name: busiest
  provider: process_list
  params:
    sort_by: cpu
    limit: 5
""",
)


@dataclass(frozen=True)
class ProcessListPlugin:
    name: str = "process_list"

    def execute(
        self,
        *,
        params: dict[str, Any],
        timeout_seconds: int = 300,
    ) -> ToolResult:
        del timeout_seconds
        try:
            import psutil  # type: ignore[import-not-found]
        except ImportError as exc:
            raise RuntimeError(
                "process_list: psutil not installed. "
                "Install with: pip install psutil"
            ) from exc

        name_filter = params.get("filter")
        if name_filter is not None and not isinstance(name_filter, str):
            raise ValueError("process_list: params['filter'] must be a string.")
        sort_by = str(params.get("sort_by") or "pid").lower()
        if sort_by not in _VALID_SORT:
            raise ValueError(
                f"process_list: sort_by must be {_VALID_SORT}, got {sort_by!r}"
            )
        limit = _as_int(params.get("limit"), param="process_list: params['limit']")

        rows: list[dict[str, Any]] = []
        attrs = ("pid", "name", "username", "status", "cpu_percent", "memory_percent")
        for proc in psutil.process_iter(attrs=attrs):
            try:
                info = proc.info
                if name_filter and name_filter.lower() not in (
                    info.get("name") or ""
                ).lower():
                    continue
                rows.append({
                    "pid": int(info.get("pid") or 0),
                    "name": info.get("name") or "",
                    "username": info.get("username") or "",
                    "status": info.get("status") or "",
                    "cpu_percent": float(info.get("cpu_percent") or 0.0),
                    "memory_percent": float(info.get("memory_percent") or 0.0),
                })
            except (psutil.NoSuchProcess, psutil.AccessDenied):
                continue

        sort_key_map = {
            "pid": lambda r: r["pid"],
            "cpu": lambda r: r["cpu_percent"],
            "memory": lambda r: r["memory_percent"],
            "name": lambda r: r["name"].lower(),
        }
        rows.sort(key=sort_key_map[sort_by], reverse=(sort_by in ("cpu", "memory")))
        if limit is not None and limit > 0:
            rows = rows[:limit]

        return ToolResult(
            value=rows,
            raw={"filter": name_filter, "sort_by": sort_by, "count": len(rows)},
            stdout=None, stderr=None, exit_code=None,
        )

    def check(self) -> CheckResult:
        if importlib.util.find_spec("psutil") is None:
            return CheckResult(
                ok=False,
                missing=["library:psutil"],
                message="pip install psutil",
            )
        return CheckResult(ok=True, missing=[])
