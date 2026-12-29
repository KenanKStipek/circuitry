"""Linear (linear.app) GraphQL tool plugin.

Optional dep: ``requests``. Install with ``pip install circuitry-cof[linear]``.

Linear has no first-party Python SDK; this plugin issues GraphQL
requests directly against ``api.linear.app/graphql``.

Auth: ``LINEAR_API_KEY`` (personal access token from
https://linear.app/settings/api).

ToolResult's ``exit_code`` is always ``None`` — this plugin issues no
process. The HTTP status lands on ``meta.status_code`` (from
``raw["status"]``), not ``exit_code``.
"""

from __future__ import annotations

import importlib.util
import os
from dataclasses import dataclass
from typing import Any

from ..cli.redaction import redact
from ..core.output_limit import limited_requests
from ..preflight import CheckResult
from .base import ToolResult, _as_bool, _as_int, _of_kind, http_error_excerpt
from .tool_params import Mode, Param, ToolParams

_LINEAR_ENDPOINT = "https://api.linear.app/graphql"

_LIST_ISSUES_QUERY = """
query ListIssues($first: Int!, $filter: IssueFilter) {
  issues(first: $first, filter: $filter) {
    nodes {
      id identifier title state { name }
      team { key name } assignee { name }
      priority createdAt updatedAt url
    }
  }
}
"""


PARAMS = ToolParams(
    group="Messages and services",
    about="Reads and writes Linear.",
    modes=(
        Mode("query", "Sends a request of your own in GraphQL, the language of Linear's API."),
        Mode("list_issues", "Gives issues, without a request to write."),
    ),
    default_mode="query",
    takes=(
        Param("query", "text", "The request, in GraphQL.", modes=("query",), needed=True),
        Param("variables", "mapping", "The values for the variables in the request.", modes=("query",), default_about="none", takes_too=("any",)),
        Param("team", "text", "Only the issues of this team, by its key, such as `ENG`.", modes=("list_issues",), default_about="all teams"),
        Param("state", "text", "Only issues with this status, such as `In Progress`.", modes=("list_issues",), default_about="any status"),
        Param("limit", "int", "How many issues to give at most.", modes=("list_issues",), default=50),
        Param("fail_on_error", "bool", "Fails the step when Linear answers with an error. With `false` the step goes on, and `value` is `null`.", default=True),
    ),
    extra="linear",
    keys=("LINEAR_API_KEY",),
    example="""
- type: tool
  name: in_progress
  provider: linear
  params:
    mode: list_issues
    team: ENG
    state: In Progress
""",
)


@dataclass(frozen=True)
class LinearPlugin:
    name: str = "linear"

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
                "linear: requests not installed. "
                "Install with: pip install requests"
            ) from exc

        api_key = os.environ.get("LINEAR_API_KEY", "")
        if not api_key:
            raise RuntimeError("linear: LINEAR_API_KEY not set.")

        mode = str(params.get("mode") or "query").lower()
        query: str
        variables: Any
        if mode == "list_issues":
            filter_obj: dict[str, Any] = {}
            team = _of_kind(params.get("team"), str, param="linear: params['team']")
            if team is not None:
                filter_obj["team"] = {"key": {"eq": team}}
            state = _of_kind(params.get("state"), str, param="linear: params['state']")
            if state is not None:
                filter_obj["state"] = {"name": {"eq": state}}
            variables = {
                "first": _as_int(params.get("limit"), param="linear: params['limit']") or 50,
                "filter": filter_obj or None,
            }
            query = _LIST_ISSUES_QUERY
        elif mode == "query":
            raw_query = params.get("query")
            if not isinstance(raw_query, str) or not raw_query.strip():
                raise ValueError("linear query mode requires params['query'].")
            query = raw_query
            variables = params.get("variables")
        else:
            raise ValueError(f"linear: unknown mode {mode!r}")

        fail_on_error = _as_bool(params.get("fail_on_error"), default=True)

        try:
            resp = requests.post(
                _LINEAR_ENDPOINT,
                headers={
                    "Authorization": api_key,
                    "Content-Type": "application/json",
                },
                json={"query": query, "variables": variables},
                timeout=int(timeout_seconds),
                **limited_requests(),
            )
        except requests.exceptions.RequestException as exc:
            raise RuntimeError(f"linear request failed: {exc}") from exc

        if resp.status_code >= 400:
            excerpt = http_error_excerpt(resp.text)
            error = f"linear HTTP {resp.status_code}" + (f": {excerpt}" if excerpt else "")
            return ToolResult(
                value=None,
                raw={"mode": mode, "status": resp.status_code},
                stdout=None, stderr=error, exit_code=None,
                ok=not fail_on_error,
            )
        body = resp.json()
        if isinstance(body, dict) and body.get("errors"):
            redacted_errors = redact(body["errors"])
            error = f"linear GraphQL errors: {redacted_errors}"[:500]
            return ToolResult(
                value=None,
                raw={"mode": mode, "status": resp.status_code, "errors": body["errors"]},
                stdout=None, stderr=error, exit_code=None,
                ok=not fail_on_error,
            )
        data = (body or {}).get("data")

        if mode == "list_issues":
            value: Any = (
                ((data or {}).get("issues") or {}).get("nodes") or []
            )
        else:
            value = data
        return ToolResult(
            value=value,
            raw={"mode": mode, "status": resp.status_code},
            stdout=None, stderr=None, exit_code=None,
        )

    def check(self) -> CheckResult:
        missing: list[str] = []
        if importlib.util.find_spec("requests") is None:
            missing.append("library:requests")
        if not os.environ.get("LINEAR_API_KEY"):
            missing.append("env:LINEAR_API_KEY")
        if missing:
            return CheckResult(ok=False, missing=missing)
        return CheckResult(ok=True, missing=[])
