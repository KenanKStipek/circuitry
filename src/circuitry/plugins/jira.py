"""Jira tool plugin via atlassian-python-api.

Optional dep: ``atlassian-python-api``. Install with
``pip install circuitry-cof[jira]``.

Auth (Atlassian Cloud):
  - ``JIRA_URL`` — your Atlassian site (``https://acme.atlassian.net``).
  - ``JIRA_USER`` — email.
  - ``JIRA_TOKEN`` — API token from id.atlassian.com/manage-profile/security.
"""

from __future__ import annotations

import importlib.util
import os
from dataclasses import dataclass
from typing import Any

from ..preflight import CheckResult
from .base import ToolResult
from .tool_params import WRITTEN_AS_TEXT, Mode, Param, ToolParams


def _jira_client(timeout_seconds: int) -> Any:
    """Build a Jira client using Atlassian Cloud env vars."""
    from atlassian import Jira  # type: ignore[import-not-found]

    url = os.environ.get("JIRA_URL", "").rstrip("/")
    user = os.environ.get("JIRA_USER", "")
    token = os.environ.get("JIRA_TOKEN", "")
    if not (url and user and token):
        raise RuntimeError(
            "jira: JIRA_URL, JIRA_USER, JIRA_TOKEN must all be set."
        )
    return Jira(url=url, username=user, password=token, cloud=True, timeout=timeout_seconds)


PARAMS = ToolParams(
    group="Messages and services",
    about="Reads and writes Jira.",
    modes=(
        Mode("get_issue", "Gives one issue."),
        Mode("search", "Gives the issues that a search finds."),
        Mode("create_issue", "Opens a new issue."),
        Mode("transition", "Moves an issue to another status."),
    ),
    default_mode="get_issue",
    takes=(
        Param("key", "text", "Which issue, such as `PROJ-123`.", modes=("get_issue", "transition"), needed=True),
        Param("jql", "text", "What to search for, in Jira's own search language, such as `project = PROJ AND status = Open`.", modes=("search",), needed=True),
        Param("fields", "list[text]", "Which fields of each issue to give.", modes=("search",), default_about="Jira's own choice", takes_too=("text",), strict=True, any_entries=True),
        Param("project", "text", "The key of the project for the new issue, such as `PROJ`.", modes=("create_issue",), needed=True),
        Param("summary", "text", "The title of the new issue.", modes=("create_issue",), needed=True),
        Param("description", "text", "The text of the new issue.", modes=("create_issue",), default_about="none", leaves_out=True),
        Param("issuetype", "text", "What kind of issue, by the names of your project.", modes=("create_issue",), default="Task", takes_too=WRITTEN_AS_TEXT, strict=True),
        Param("status", "text", "The status to move the issue to, such as `Done`.", modes=("transition",), needed=True),
    ),
    extra="jira",
    keys=("JIRA_URL", "JIRA_USER", "JIRA_TOKEN"),
    setup="These are the address of your site (`https://acme.atlassian.net`), your email address, and a token that Atlassian gives you.",
    example="""
- type: tool
  name: my_issues
  provider: jira
  params:
    mode: search
    jql: "assignee = currentUser() AND status != Done"
""",
)


@dataclass(frozen=True)
class JiraPlugin:
    name: str = "jira"

    def execute(
        self,
        *,
        params: dict[str, Any],
        timeout_seconds: int = 300,
    ) -> ToolResult:
        try:
            import atlassian  # type: ignore[import-not-found]
            del atlassian  # presence check only — actual import below
        except ImportError as exc:
            raise RuntimeError(
                "jira: atlassian-python-api not installed. "
                "Install with: pip install atlassian-python-api"
            ) from exc

        client = _jira_client(int(timeout_seconds))
        mode = str(params.get("mode") or "get_issue").lower()

        if mode == "get_issue":
            key = params.get("key")
            if not isinstance(key, str) or not key:
                raise ValueError("jira get_issue requires params['key'].")
            value: Any = client.issue(key)
        elif mode == "search":
            jql = params.get("jql")
            if not isinstance(jql, str) or not jql.strip():
                raise ValueError("jira search requires params['jql'].")
            fields = params.get("fields")
            value = client.jql(jql, fields=fields)
        elif mode == "create_issue":
            project = params.get("project")
            summary = params.get("summary")
            if not isinstance(project, str) or not project:
                raise ValueError("jira create_issue requires params['project'].")
            if not isinstance(summary, str) or not summary:
                raise ValueError("jira create_issue requires params['summary'].")
            issue_fields: dict[str, Any] = {
                "project": {"key": project},
                "summary": summary,
                "issuetype": {"name": str(params.get("issuetype") or "Task")},
            }
            if isinstance(params.get("description"), str):
                issue_fields["description"] = params["description"]
            value = client.create_issue(fields=issue_fields)
        elif mode == "transition":
            key = params.get("key")
            status = params.get("status")
            if not isinstance(key, str) or not key:
                raise ValueError("jira transition requires params['key'].")
            if not isinstance(status, str) or not status:
                raise ValueError("jira transition requires params['status'].")
            value = client.set_issue_status(key, status)
        else:
            raise ValueError(f"jira: unknown mode {mode!r}")

        return ToolResult(
            value=value, raw={"mode": mode},
            stdout=None, stderr=None, exit_code=None,
        )

    def check(self) -> CheckResult:
        missing: list[str] = []
        if importlib.util.find_spec("atlassian") is None:
            missing.append("library:atlassian-python-api")
        missing.extend(
            f"env:{env}"
            for env in ("JIRA_URL", "JIRA_USER", "JIRA_TOKEN")
            if not os.environ.get(env)
        )
        if missing:
            return CheckResult(ok=False, missing=missing)
        return CheckResult(ok=True, missing=[])
