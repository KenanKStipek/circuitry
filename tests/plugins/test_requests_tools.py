"""``web_fetch`` and ``webhook`` against a local server: which logins they send."""

from __future__ import annotations

import base64
from collections.abc import Iterator
from pathlib import Path
from typing import Any

import pytest
from http_server_support import Route, ServerPair, serve_pair

from circuitry.plugins.web_fetch import WebFetchPlugin
from circuitry.plugins.webhook import WebhookPlugin

pytest.importorskip("requests")

FETCH = {"mode": "html"}
TOOLS = [(WebFetchPlugin(), FETCH), (WebhookPlugin(), {"method": "GET"})]


@pytest.fixture
def servers(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Iterator[ServerPair]:
    """With a login for every server in the user's ``~/.netrc``."""
    netrc = tmp_path / "netrc"
    netrc.write_text("default login me password s3cret\n", encoding="utf-8")
    netrc.chmod(0o600)
    monkeypatch.setenv("NETRC", str(netrc))
    yield from serve_pair(tmp_path, monkeypatch)


@pytest.mark.parametrize(("tool", "params"), TOOLS)
def test_the_users_logins_stay_where_they_are(
    servers: ServerPair, tool: Any, params: dict[str, Any]
) -> None:
    """Neither for the address a document names, nor for one that leads on to."""
    servers.routes["/here"] = Route()
    servers.routes["/there"] = Route()
    # `localhost` is another host than `127.0.0.1` to it.
    there = f"http://localhost:{servers.http_port}/there"
    servers.routes["/go"] = Route(302, {"Location": there})
    for path in ("/here", "/go"):
        assert tool.execute(params={**params, "url": servers.http + path}).ok
    assert [request.path for request in servers.received] == ["/here", "/go", "/there"]
    for request in servers.received:
        assert "authorization" not in request.headers, request.path


@pytest.mark.parametrize(("tool", "params"), TOOLS)
def test_a_login_in_the_address_is_sent(
    servers: ServerPair, tool: Any, params: dict[str, Any]
) -> None:
    servers.routes["/here"] = Route()
    url = f"http://a:b@127.0.0.1:{servers.http_port}/here"
    assert tool.execute(params={**params, "url": url}).ok
    login = base64.b64encode(b"a:b").decode()
    assert servers.arrived("/here").headers["authorization"] == f"Basic {login}"


def test_a_webhooks_own_header_is_sent(servers: ServerPair) -> None:
    servers.routes["/here"] = Route()
    headers = {"Authorization": "Bearer mine"}
    assert WebhookPlugin().execute(params={"url": f"{servers.http}/here", "headers": headers}).ok
    assert servers.arrived("/here").headers["authorization"] == "Bearer mine"
