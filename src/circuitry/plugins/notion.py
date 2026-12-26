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

Params (see ``docs/plugins/notion.md``):
  - ``mode``: ``"query_database" | "get_page" | "create_page" |
    "search"``.
  - ``database_id`` (query_database): its only data source is looked up; a
    database with several needs ``data_source_id``.
  - ``data_source_id`` (query_database, create_page): the data source to use,
    instead of ``database_id`` / ``parent_id``. Needs notion-client 2.6 or
    later.
  - ``page_id`` (get_page).
  - ``parent_id`` (create_page): parent database id, looked up the same way.
  - ``properties`` (create_page): properties dict in Notion's format.
  - ``query`` (search, optional): substring filter.
  - ``filter`` (query_database, optional): filter object.
  - ``sorts`` (query_database, optional).
  - ``page_size`` (query_database / search, optional, default 100).
"""

from __future__ import annotations

import importlib.util
import os
from dataclasses import dataclass
from typing import Any

from ..preflight import CheckResult
from .base import ToolResult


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
