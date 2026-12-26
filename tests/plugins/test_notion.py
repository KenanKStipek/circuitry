"""The `notion` tool plugin through the real notion-client, against a local
server that answers the way Notion does for the API version the client sends.

What the installed client sends decides which half of the tests runs: before
2.6 it queries a database, from 2.6 on a data source. CI runs this file with
version 3 on every Python, and with both kinds of version 2.
"""

from __future__ import annotations

import functools
import json
import threading
from collections.abc import Iterator
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from typing import Any

import pytest

from circuitry.plugins.notion import NotionPlugin

notion_client = pytest.importorskip("notion_client")

HAS_DATA_SOURCES = hasattr(notion_client.Client(auth="x"), "data_sources")
with_data_sources = pytest.mark.skipif(
    not HAS_DATA_SOURCES, reason="needs a notion-client with data sources (2.6 or later)"
)
without_data_sources = pytest.mark.skipif(
    HAS_DATA_SOURCES, reason="needs a notion-client without data sources (before 2.6)"
)

TOKEN = "ntn_a_token_nobody_may_see"
ROWS = [{"object": "page", "id": "row-1"}, {"object": "page", "id": "row-2"}]
#: What each database holds.
DATABASES: dict[str, list[dict[str, str]]] = {
    "db-one": [{"id": "ds-tasks", "name": "Tasks"}],
    "db-two": [{"id": "ds-open", "name": "Open"}, {"id": "ds-done", "name": "Done"}],
    "db-none": [],
}


class FakeNotion:
    """Records each request as ``(method and path, body)``."""

    def __init__(self) -> None:
        self.requests: list[tuple[str, Any]] = []

    def answer(self, request: str, body: Any, *, version: str) -> tuple[int, dict[str, Any]]:
        multi_source = version >= "2025-09-03"
        method, path = request.split(" ")
        kind, _, rest = path.removeprefix("/v1/").partition("/")
        object_id, _, action = rest.partition("/")
        if method == "GET" and kind == "databases" and object_id in DATABASES:
            found: dict[str, Any] = {"object": "database", "id": object_id}
            if multi_source:
                found["data_sources"] = DATABASES[object_id]
            return 200, found
        queried = "data_sources" if multi_source else "databases"
        if (method, kind, action) == ("POST", queried, "query"):
            return 200, {"object": "list", "results": ROWS, "has_more": False}
        if request == "POST /v1/pages":
            return 200, {"object": "page", "id": "new-page", "parent": body["parent"]}
        if request == "GET /v1/pages/row-1":
            return 200, ROWS[0]
        if request == "POST /v1/search":
            return 200, {"object": "list", "results": ROWS[:1]}
        message = f"Invalid request URL: {path}"
        return 400, {"object": "error", "status": 400, "code": "invalid_request_url", "message": message}


@pytest.fixture
def notion(monkeypatch: pytest.MonkeyPatch) -> Iterator[FakeNotion]:
    fake = FakeNotion()

    class Handler(BaseHTTPRequestHandler):
        def _handle(self) -> None:
            raw = self.rfile.read(int(self.headers.get("Content-Length") or 0))
            body = json.loads(raw) if raw else None
            request = f"{self.command} {self.path}"
            assert self.headers["Authorization"] == f"Bearer {TOKEN}"
            fake.requests.append((request, body))
            status, answer = fake.answer(request, body, version=self.headers["Notion-Version"])
            data = json.dumps(answer).encode()
            self.send_response(status)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            self.wfile.write(data)

        do_GET = do_POST = _handle

        def log_message(self, *_args: Any) -> None:
            pass

    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    local_client = functools.partial(
        notion_client.Client, base_url=f"http://127.0.0.1:{server.server_port}"
    )
    monkeypatch.setattr(notion_client, "Client", local_client)
    monkeypatch.setenv("NOTION_TOKEN", TOKEN)
    monkeypatch.setenv("NO_PROXY", "127.0.0.1")
    yield fake
    server.shutdown()
    server.server_close()
    thread.join()


def _execute(**params: Any) -> Any:
    return NotionPlugin().execute(params=params, timeout_seconds=10).value


# With any version


def test_query_database_returns_the_rows(notion: FakeNotion) -> None:
    query = {"filter": {"property": "Done", "checkbox": {"equals": False}}, "sorts": [{"property": "Due"}]}
    assert _execute(database_id="db-one", page_size=5, **query) == ROWS
    assert notion.requests[-1][1] == {"page_size": 5, **query}


def test_get_page_and_search(notion: FakeNotion) -> None:
    assert _execute(mode="get_page", page_id="row-1") == ROWS[0]
    assert _execute(mode="search", query="row") == ROWS[:1]


@pytest.mark.parametrize(
    ("params", "named"),
    [
        ({"mode": "query_database"}, "database_id"),
        ({"mode": "create_page", "properties": {}}, "parent_id"),
    ],
)
def test_no_database_and_no_data_source_is_an_error(
    params: dict[str, Any], named: str, notion: FakeNotion
) -> None:
    with pytest.raises(ValueError) as failed:
        _execute(**params)
    assert f"params['{named}'] or params['data_source_id']" in str(failed.value)
    assert notion.requests == []


# With data sources (2.6 and later, 3)


@with_data_sources
def test_query_database_looks_up_its_only_data_source(notion: FakeNotion) -> None:
    _execute(database_id="db-one")
    assert [request for request, _ in notion.requests] == [
        "GET /v1/databases/db-one",
        "POST /v1/data_sources/ds-tasks/query",
    ]


@with_data_sources
@pytest.mark.parametrize("also", [{}, {"database_id": "db-two"}])
def test_query_database_asks_the_given_data_source(also: dict[str, str], notion: FakeNotion) -> None:
    assert _execute(data_source_id="ds-done", **also) == ROWS
    assert [request for request, _ in notion.requests] == ["POST /v1/data_sources/ds-done/query"]


@with_data_sources
@pytest.mark.parametrize(
    "params",
    [{"database_id": "db-two"}, {"mode": "create_page", "parent_id": "db-two", "properties": {}}],
)
def test_several_data_sources_are_listed_in_the_error(
    params: dict[str, Any], notion: FakeNotion
) -> None:
    with pytest.raises(ValueError) as failed:
        _execute(**params)
    message = str(failed.value)
    assert "'Open' (ds-open), 'Done' (ds-done)" in message
    assert "params['data_source_id']" in message
    assert TOKEN not in message
    assert [request for request, _ in notion.requests] == ["GET /v1/databases/db-two"]


@with_data_sources
def test_a_database_without_a_readable_data_source_is_an_error(notion: FakeNotion) -> None:
    with pytest.raises(ValueError, match="'db-none' has no data source"):
        _execute(database_id="db-none")


@with_data_sources
@pytest.mark.parametrize(
    ("where", "data_source_id"),
    [({"parent_id": "db-one"}, "ds-tasks"), ({"data_source_id": "ds-done"}, "ds-done")],
)
def test_create_page_adds_to_a_data_source(
    where: dict[str, str], data_source_id: str, notion: FakeNotion
) -> None:
    properties = {"Name": {"title": [{"text": {"content": "New"}}]}}
    page = _execute(mode="create_page", properties=properties, **where)
    parent = {"type": "data_source_id", "data_source_id": data_source_id}
    assert page["parent"] == parent
    assert notion.requests[-1] == ("POST /v1/pages", {"parent": parent, "properties": properties})


# Without data sources (before 2.6)


@without_data_sources
def test_query_database_asks_the_database(notion: FakeNotion) -> None:
    _execute(database_id="db-one")
    assert [request for request, _ in notion.requests] == ["POST /v1/databases/db-one/query"]


@without_data_sources
def test_create_page_adds_to_a_database(notion: FakeNotion) -> None:
    page = _execute(mode="create_page", parent_id="db-one", properties={})
    assert page["parent"] == {"type": "database_id", "database_id": "db-one"}


@without_data_sources
@pytest.mark.parametrize("params", [{}, {"mode": "create_page", "properties": {}}])
def test_a_data_source_needs_a_later_client(params: dict[str, Any], notion: FakeNotion) -> None:
    with pytest.raises(RuntimeError, match=r"needs notion-client 2\.6 or later"):
        _execute(data_source_id="ds-tasks", **params)
    assert notion.requests == []
