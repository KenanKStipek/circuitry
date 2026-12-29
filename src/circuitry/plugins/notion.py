"""Notion tool plugin via notion-client.

Optional dep: ``notion-client``. Install with
``pip install circuitry-cof[notion]``.

Auth: ``NOTION_TOKEN`` from a Notion integration
(https://www.notion.so/my-integrations).

Since Notion's API version 2025-09-03 a database holds one or more data
sources, and rows are read from and added to a data source. notion-client
speaks that version from 2.6 on; older releases query the database itself.
Both work here: which one is installed is told by whether the client has a
``data_sources`` endpoint, never by its version.
"""

from __future__ import annotations

import importlib.util
import os
from dataclasses import dataclass
from typing import Any

from ..preflight import CheckResult
from .base import ToolResult
from .tool_params import Mode, OneOf, Param, ToolParams


def _only_data_source_id(client: Any, database_id: str) -> str:
    """The id of the one data source *database_id* has."""
    sources = client.databases.retrieve(database_id=database_id).get("data_sources")
    if not sources:
        raise ValueError(
            f"notion: database {database_id!r} has no data source this integration can read."
        )
    if len(sources) > 1:
        listed = ", ".join(f"{source['name']!r} ({source['id']})" for source in sources)
        raise ValueError(
            f"notion: database {database_id!r} has {len(sources)} data sources. "
            f"Give one of them as params['data_source_id']: {listed}."
        )
    return str(sources[0]["id"])


def _row_container(
    client: Any, params: dict[str, Any], *, mode: str, database_param: str
) -> dict[str, str]:
    """What holds the rows *mode* reads or adds: ``{"data_source_id": ...}``,
    or ``{"database_id": ...}`` with a client that has no data sources."""
    has_data_sources = hasattr(client, "data_sources")
    data_source_id = params.get("data_source_id")
    if data_source_id is not None:
        if not isinstance(data_source_id, str) or not data_source_id:
            raise ValueError("notion: params['data_source_id'] must be a non-empty string.")
        if not has_data_sources:
            raise RuntimeError(
                "notion: params['data_source_id'] needs notion-client 2.6 or later. "
                "Upgrade with: pip install -U notion-client"
            )
        return {"data_source_id": data_source_id}
    database_id = params.get(database_param)
    if not isinstance(database_id, str) or not database_id:
        raise ValueError(
            f"notion {mode} requires params['{database_param}'] or params['data_source_id']."
        )
    if not has_data_sources:
        return {"database_id": database_id}
    return {"data_source_id": _only_data_source_id(client, database_id)}


PARAMS = ToolParams(
    group="Messages and services",
    about="Reads and writes Notion.",
    modes=(
        Mode("query_database", "Gives the rows of a database."),
        Mode("get_page", "Gives one page."),
        Mode("create_page", "Adds a row to a database."),
        Mode("search", "Looks for pages and databases by their title."),
    ),
    default_mode="query_database",
    takes=(
        Param("database_id", "text", "Which database, by its id: the long number in its address.", modes=("query_database",)),
        Param("parent_id", "text", "Which database to add the row to, by its id.", modes=("create_page",)),
        Param("data_source_id", "text", "Which data source, by its id. Only a database with several of them needs it. It takes notion-client 2.6 or later.", modes=("query_database", "create_page")),
        Param("page_id", "text", "Which page, by its id.", modes=("get_page",), needed=True),
        Param("properties", "mapping", "What to write in each column, in the form that Notion's API has for it.", modes=("create_page",), needed=True),
        Param("query", "text", "What the title has in it.", modes=("search",), default_about="everything", leaves_out=True),
        Param("filter", "mapping", "Which rows to give, in the form that Notion's API has for it.", modes=("query_database",), default_about="all of them", leaves_out=True),
        Param("sorts", "list[mapping]", "In what order, in the form that Notion's API has for it.", modes=("query_database",), default_about="Notion's own", leaves_out=True, any_entries=True),
        Param("page_size", "int", "How many to give at most; Notion allows 100.", modes=("query_database", "search"), default=100),
    ),
    one_of=(
        OneOf(("data_source_id", "database_id"), modes=("query_database",), more="first"),
        OneOf(("data_source_id", "parent_id"), modes=("create_page",), more="first"),
    ),
    extra="notion",
    keys=("NOTION_TOKEN",),
    setup="The key is from an integration of yours, and the database has to be shared with it.",
    example="""
- type: tool
  name: new_row
  provider: notion
  params:
    mode: create_page
    parent_id: "{{{input.database}}}"
    properties:
      Name:
        title:
          - text: {content: "Write the report"}
""",
)


@dataclass(frozen=True)
class NotionPlugin:
    name: str = "notion"

    def execute(
        self,
        *,
        params: dict[str, Any],
        timeout_seconds: int = 300,
    ) -> ToolResult:
        try:
            from notion_client import Client  # type: ignore[import-not-found]
        except ImportError as exc:
            raise RuntimeError(
                "notion: notion-client not installed. "
                "Install with: pip install notion-client"
            ) from exc

        token = os.environ.get("NOTION_TOKEN", "")
        if not token:
            raise RuntimeError("notion: NOTION_TOKEN not set.")
        client: Any = Client(auth=token, timeout_ms=int(timeout_seconds) * 1000)

        mode = str(params.get("mode") or "query_database").lower()

        if mode == "query_database":
            container = _row_container(client, params, mode=mode, database_param="database_id")
            kwargs: dict[str, Any] = {
                **container,
                "page_size": int(params.get("page_size") or 100),
            }
            if isinstance(params.get("filter"), dict):
                kwargs["filter"] = params["filter"]
            if isinstance(params.get("sorts"), list):
                kwargs["sorts"] = params["sorts"]
            endpoint = client.data_sources if "data_source_id" in container else client.databases
            response = endpoint.query(**kwargs)
            value: Any = response.get("results") or []

        elif mode == "get_page":
            page_id = params.get("page_id")
            if not isinstance(page_id, str) or not page_id:
                raise ValueError("notion get_page requires params['page_id'].")
            value = client.pages.retrieve(page_id=page_id)

        elif mode == "create_page":
            properties = params.get("properties")
            if not isinstance(properties, dict):
                raise ValueError("notion create_page requires params['properties'] as dict.")
            parent = _row_container(client, params, mode=mode, database_param="parent_id")
            value = client.pages.create(
                parent={"type": next(iter(parent)), **parent}, properties=properties
            )

        elif mode == "search":
            kwargs = {"page_size": int(params.get("page_size") or 100)}
            if isinstance(params.get("query"), str):
                kwargs["query"] = params["query"]
            response = client.search(**kwargs)
            value = response.get("results") or []

        else:
            raise ValueError(f"notion: unknown mode {mode!r}")

        return ToolResult(
            value=value, raw={"mode": mode},
            stdout=None, stderr=None, exit_code=None,
        )

    def check(self) -> CheckResult:
        missing: list[str] = []
        if importlib.util.find_spec("notion_client") is None:
            missing.append("library:notion-client")
        if not os.environ.get("NOTION_TOKEN"):
            missing.append("env:NOTION_TOKEN")
        if missing:
            return CheckResult(ok=False, missing=missing)
        return CheckResult(ok=True, missing=[])
