"""Where the `llamacpp` adapter, `cof setup` and `cof doctor` look for
llama.cpp's server (#1018), with servers on free ports in place of 9931 and
8080."""

from __future__ import annotations

import http.server
import json
import socket
import threading
from collections.abc import Callable, Iterator
from pathlib import Path
from typing import Any

import pytest

from circuitry.adapters import llamacpp
from circuitry.adapters.factory import build_adapter
from circuitry.api import run_orchestration
from circuitry.cli.detect import detect_llamacpp

StartServer = Callable[[str], int]


class _Handler(http.server.BaseHTTPRequestHandler):
    def _answer(self, body: dict[str, Any]) -> None:
        data = json.dumps(body).encode()
        self.send_response(200)
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def do_GET(self) -> None:
        self._answer({"data": [{"id": self.server.label}]})  # type: ignore[attr-defined]

    def do_POST(self) -> None:
        self.rfile.read(int(self.headers["Content-Length"]))
        label = self.server.label  # type: ignore[attr-defined]
        self._answer({"choices": [{"message": {"content": label}}]})

    def log_message(self, *_: Any) -> None:
        pass


@pytest.fixture
def start_server() -> Iterator[StartServer]:
    servers: list[http.server.ThreadingHTTPServer] = []

    def start(label: str) -> int:
        server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), _Handler)
        server.label = label  # type: ignore[attr-defined]
        threading.Thread(target=server.serve_forever, daemon=True).start()
        servers.append(server)
        return server.server_address[1]

    yield start
    for server in servers:
        server.shutdown()
        server.server_close()


@pytest.fixture(autouse=True)
def _look_afresh(monkeypatch: pytest.MonkeyPatch) -> Iterator[None]:
    for name in ("http_proxy", "all_proxy", "ALL_PROXY"):
        monkeypatch.delenv(name, raising=False)
    llamacpp.forget_server_url()
    yield
    llamacpp.forget_server_url()


def _closed_port() -> int:
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


def _look_on(monkeypatch: pytest.MonkeyPatch, *ports: int) -> None:
    urls = tuple(f"http://localhost:{port}/v1" for port in ports)
    monkeypatch.setattr(llamacpp, "SERVER_URLS", urls)


def _answer(**config: Any) -> str:
    runtime = {"adapters": {"llamacpp": {"stream": False, **config}}}
    return build_adapter(adapter_name="llamacpp", runtime=runtime).generate(
        model="m", prompt="hi"
    ).text


def test_the_ports_are_the_servers_default_and_the_one_before_it() -> None:
    assert llamacpp.SERVER_URLS == ("http://localhost:9931/v1", "http://localhost:8080/v1")


def test_the_current_port_comes_first(
    start_server: StartServer, monkeypatch: pytest.MonkeyPatch
) -> None:
    _look_on(monkeypatch, start_server("current"), start_server("older"))
    assert _answer() == "current"
    assert detect_llamacpp().models == ["current"]


def test_the_older_port_is_used_when_the_current_one_refuses(
    start_server: StartServer, monkeypatch: pytest.MonkeyPatch
) -> None:
    _look_on(monkeypatch, _closed_port(), start_server("older"))
    assert _answer() == "older"
    status = detect_llamacpp()
    assert (status.available, status.models) == (True, ["older"])
    # Not for the config `cof setup` writes: the adapter goes on looking.
    assert status.url == ""


def test_a_base_url_from_config_is_used_as_it_is(
    start_server: StartServer, monkeypatch: pytest.MonkeyPatch
) -> None:
    closed, current = _closed_port(), start_server("current")
    _look_on(monkeypatch, current, start_server("older"))
    named = f"http://127.0.0.1:{start_server('named')}/v1"
    assert _answer(base_url=named) == "named"
    assert detect_llamacpp(named).models == ["named"]
    assert detect_llamacpp(named).url == named

    nobody_there = f"http://localhost:{closed}/v1"
    _look_on(monkeypatch, closed, current)
    with pytest.raises(RuntimeError, match=str(closed)):
        _answer(base_url=nobody_there)
    assert detect_llamacpp(nobody_there).available is False


def test_a_run_looks_once_and_the_next_one_again(
    start_server: StartServer, monkeypatch: pytest.MonkeyPatch
) -> None:
    looked: list[str] = []
    refuses = llamacpp._refuses_connections

    def counting(url: str) -> bool:
        looked.append(url)
        return refuses(url)

    monkeypatch.setattr(llamacpp, "_refuses_connections", counting)
    closed = _closed_port()
    _look_on(monkeypatch, closed, start_server("older"))
    assert [_answer() for _ in range(3)] == ["older"] * 3
    assert len(looked) == 2

    llamacpp.forget_server_url()
    _look_on(monkeypatch, start_server("current"), closed)
    assert _answer() == "current"


def test_each_run_looks_again(
    start_server: StartServer, monkeypatch: pytest.MonkeyPatch, tmp_path: Path
) -> None:
    document = tmp_path / "document.yml"
    document.write_text(
        "adapter: llamacpp\nmodel: m\neffects:\n  - {type: prompt, name: p, template: hi}\n",
        encoding="utf-8",
    )

    def run() -> str:
        return run_orchestration(orchestration_path=document).state["prime"]["p"]["value"]

    closed = _closed_port()
    _look_on(monkeypatch, closed, start_server("older"))
    assert run() == "older"
    _look_on(monkeypatch, start_server("current"), closed)
    assert run() == "current"


def test_without_a_server_the_error_names_the_current_port(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    current = _closed_port()
    _look_on(monkeypatch, current, _closed_port())
    with pytest.raises(RuntimeError, match=str(current)):
        _answer()
    assert detect_llamacpp().available is False
