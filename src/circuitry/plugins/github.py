"""GitHub API tool plugin via PyGithub.

Optional dep: ``PyGithub``. Install with ``pip install circuitry-cof[github]``.

Auth: ``GITHUB_TOKEN`` (PAT or fine-grained token). For unauthenticated
public-repo reads, the env var can be omitted (with reduced rate limits).
"""

from __future__ import annotations

import importlib.util
import os
from dataclasses import dataclass
from typing import Any

from ..preflight import CheckResult
from .base import ToolResult, _as_int, _of_kind
from .tool_params import WRITTEN_AS_TEXT, Mode, Param, ToolParams


def _issue_to_dict(issue: Any) -> dict[str, Any]:
    return {
        "number": getattr(issue, "number", None),
        "title": getattr(issue, "title", ""),
        "state": getattr(issue, "state", ""),
        "url": getattr(issue, "html_url", ""),
        "user": getattr(getattr(issue, "user", None), "login", ""),
        "labels": [getattr(label, "name", "") for label in getattr(issue, "labels", []) or []],
        "created_at": str(getattr(issue, "created_at", "")),
    }


def _pr_to_dict(pr: Any) -> dict[str, Any]:
    return {
        "number": getattr(pr, "number", None),
        "title": getattr(pr, "title", ""),
        "state": getattr(pr, "state", ""),
        "url": getattr(pr, "html_url", ""),
        "user": getattr(getattr(pr, "user", None), "login", ""),
        "merged": bool(getattr(pr, "merged", False)),
        "draft": bool(getattr(pr, "draft", False)),
        "head": getattr(getattr(pr, "head", None), "ref", ""),
        "base": getattr(getattr(pr, "base", None), "ref", ""),
    }


_STATES = ("open", "closed", "all")

PARAMS = ToolParams(
    group="Messages and services",
    about="Uses GitHub's API.",
    modes=(
        Mode("get_repo", "Gives a repository's description, stars and the like."),
        Mode("list_issues", "Gives a repository's issues."),
        Mode("create_issue", "Opens a new issue."),
        Mode("list_pulls", "Gives a repository's pull requests."),
        Mode("get_pull", "Gives one pull request."),
    ),
    default_mode="get_repo",
    takes=(
        Param("repo", "text", "The repository, as `owner/name`.", needed=True),
        Param("state", "text", "Which ones to give.", modes=("list_issues", "list_pulls"), values=_STATES, any_case=True, default="open"),
        Param("limit", "int", "How many to look at. With `list_issues`, pull requests count too and are then left out, so there can be fewer.", modes=("list_issues", "list_pulls"), default=50),
        Param("title", "text", "The title of the new issue.", modes=("create_issue",), needed=True),
        Param("body", "text", "The text of the new issue, in Markdown.", modes=("create_issue",), default="", takes_too=WRITTEN_AS_TEXT, strict=True),
        Param("labels", "list[text]", "Labels for the new issue.", modes=("create_issue",), default_about="none", any_entries=True),
        Param("number", "int", "The number of the pull request.", modes=("get_pull",), needed=True),
    ),
    extra="github",
    keys=("GITHUB_TOKEN",),
    setup="Without the key you can still read public repositories, but not often.",
    example="""
- type: tool
  name: open_issues
  provider: github
  params:
    mode: list_issues
    repo: kenankstipek/circuitry
    limit: 10
""",
)


def _request(mode: str, params: dict[str, Any]) -> dict[str, Any]:
    """What *mode* asks GitHub for, all of it looked at before the first request."""
    if mode not in PARAMS.mode_names:
        raise ValueError(f"github: unknown mode {mode!r}")
    if mode in ("list_issues", "list_pulls"):
        given = params.get("state") or "open"
        state = given.strip().lower() if isinstance(given, str) else given
        if state not in _STATES:
            raise ValueError(f"github: params['state'] must be one of {_STATES}, got {given!r}.")
        limit = _as_int(params.get("limit"), param="github: params['limit']")
        return {"state": state, "limit": limit or 50}
    if mode == "create_issue":
        title = params.get("title")
        if not isinstance(title, str) or not title.strip():
            raise ValueError("github create_issue requires params['title'].")
        body = str(params.get("body") or "")
        labels = _of_kind(
            params.get("labels"), list, param="github: params['labels']", empty_text=True
        )
        return {"title": title, "body": body, "labels": labels or []}
    if mode == "get_pull":
        number = _as_int(params.get("number"), param="github: params['number']")
        if number is None or number <= 0:
            raise ValueError("github get_pull requires params['number'].")
        return {"number": number}
    return {}


@dataclass(frozen=True)
class GitHubPlugin:
    name: str = "github"

    def execute(
        self,
        *,
        params: dict[str, Any],
        timeout_seconds: int = 300,
    ) -> ToolResult:
        # Validate the repo slug first so a malformed value yields a
        # clean ValueError even when PyGithub isn't installed.
        repo_slug = params.get("repo")
        if not isinstance(repo_slug, str) or "/" not in repo_slug:
            raise ValueError("github requires params['repo'] as 'owner/name'.")
        mode = str(params.get("mode") or "get_repo").lower()
        request = _request(mode, params)

        try:
            from github import Github  # type: ignore[import-not-found]
        except ImportError as exc:
            raise RuntimeError(
                "github: PyGithub not installed. "
                "Install with: pip install PyGithub"
            ) from exc

        token = os.environ.get("GITHUB_TOKEN", "")
        gh = Github(token, timeout=int(timeout_seconds)) if token else Github(timeout=int(timeout_seconds))
        repo = gh.get_repo(repo_slug.strip())

        if mode == "get_repo":
            value: Any = {
                "name": repo.name,
                "full_name": repo.full_name,
                "description": repo.description or "",
                "stars": repo.stargazers_count,
                "forks": repo.forks_count,
                "open_issues": repo.open_issues_count,
                "default_branch": repo.default_branch,
                "url": repo.html_url,
            }
        elif mode == "list_issues":
            issues = list(repo.get_issues(state=request["state"])[: request["limit"]])
            value = [_issue_to_dict(i) for i in issues if not getattr(i, "pull_request", None)]
        elif mode == "create_issue":
            value = _issue_to_dict(repo.create_issue(**request))
        elif mode == "list_pulls":
            prs = list(repo.get_pulls(state=request["state"])[: request["limit"]])
            value = [_pr_to_dict(p) for p in prs]
        else:
            value = _pr_to_dict(repo.get_pull(request["number"]))

        return ToolResult(
            value=value, raw={"repo": repo_slug, "mode": mode},
            stdout=None, stderr=None, exit_code=None,
        )

    def check(self) -> CheckResult:
        if importlib.util.find_spec("github") is None:
            return CheckResult(
                ok=False,
                missing=["library:PyGithub"],
                message="pip install PyGithub",
            )
        return CheckResult(ok=True, missing=[])
