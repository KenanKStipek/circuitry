"""``web_search``'s engines, against a local server: where a key goes, what each
engine is asked and gives back, which one is chosen, and what a search without
an answer says. Never the network.
"""

from __future__ import annotations

import http.server
import json
import logging
import urllib.parse
from collections.abc import Callable, Iterator
from pathlib import Path
from typing import Any

import pytest
from curl_test_support import local_server
from typer.testing import CliRunner

from circuitry import curl_support
from circuitry.capability_gate import LIBRARY_ROOT_KEY
from circuitry.cli import effective_settings
from circuitry.cli.app import app
from circuitry.cli.config import CircuitryConfig
from circuitry.cli.config_trust import host_sensitive_reason
from circuitry.cli.effective_settings import (
    orchestration_host_setting_warnings,
    resolve_effective_settings,
)
from circuitry.core.store import Store
from circuitry.core.tool import ToolDefinition, ToolRuntime
from circuitry.plugins.factory import build_plugin
from circuitry.plugins.web_search import KEYED_ENGINES

#: With a `/` and a `"`, which JSON can write in more than one way.
KEY = 'canary/key"1016'
KEY_ENV = {"brave": "BRAVE_API_KEY", "tavily": "TAVILY_API_KEY", "exa": "EXA_API_KEY"}
ENGINES = ("brave", "tavily", "exa", "searxng")


class _Service(http.server.BaseHTTPRequestHandler):
    """Records what it is asked, and answers what the test says."""

    asked: list[dict[str, Any]]
    status: int
    headers_sent: dict[str, str]
    body: str

    def _answer(self) -> None:
        length = int(self.headers.get("Content-Length", 0))
        address = urllib.parse.urlsplit(self.path)
        body = self.rfile.read(length).decode()
        type(self).asked.append(
            {
                "method": self.command,
                "path": address.path,
                "query": dict(urllib.parse.parse_qsl(address.query)),
                "headers": {name.lower(): value for name, value in self.headers.items()},
                "body": json.loads(body) if body else None,
            }
        )
        self.send_response(type(self).status)
        for name, value in type(self).headers_sent.items():
            self.send_header(name, value)
        self.end_headers()
        self.wfile.write(type(self).body.encode())

    do_GET = do_POST = _answer

    def log_message(self, *args: Any) -> None:
        pass


class Service:
    def __init__(self, address: str, handler: Any) -> None:
        self.address = address
        self._handler = handler

    @property
    def asked(self) -> list[dict[str, Any]]:
        asked: list[dict[str, Any]] = self._handler.asked
        return asked

    def answers(self, body: Any, status: int = 200, **headers: str) -> None:
        self._handler.body = body if isinstance(body, str) else json.dumps(body)
        self._handler.status = status
        self._handler.headers_sent = {k.replace("_", "-"): v for k, v in headers.items()}


@pytest.fixture
def start() -> Iterator[Callable[[], Service]]:
    running: list[Any] = []

    def start_one() -> Service:
        handler = type("Handler", (_Service,), {"asked": []})
        server = local_server(handler)
        running.append(server)
        service = Service(server.__enter__(), handler)
        service.answers({"results": []})
        return service

    yield start_one
    for server in running:
        server.__exit__(None, None, None)


@pytest.fixture
def service(start: Callable[[], Service]) -> Service:
    return start()


@pytest.fixture(autouse=True)
def _no_proxy(monkeypatch: pytest.MonkeyPatch) -> None:
    for name in ("http_proxy", "HTTP_PROXY", "all_proxy", "ALL_PROXY"):
        monkeypatch.delenv(name, raising=False)


@pytest.fixture
def keys(monkeypatch: pytest.MonkeyPatch) -> None:
    for name in KEY_ENV.values():
        monkeypatch.setenv(name, KEY)


def _runtime(service: Service, *engines: str, **settings: Any) -> dict[str, Any]:
    """The user's config, with *engines* (all of them) at *service*."""
    places = {name: {"base_url": service.address} for name in engines or ENGINES}
    return {"plugins": {"web_search": {**settings, **places}}}


def _search(runtime: dict[str, Any] | None = None, **params: Any) -> Any:
    plugin: Any = build_plugin(plugin_name="web_search", runtime=runtime or {})
    return plugin.execute(params={"query": "yaml library", **params}, timeout_seconds=10)


def _check(runtime: dict[str, Any] | None = None, params: dict[str, Any] | None = None) -> Any:
    plugin: Any = build_plugin(plugin_name="web_search", runtime=runtime or {})
    return plugin.check(params)


# ---- a key goes to its own service, and nowhere else


@pytest.mark.usefixtures("keys")
@pytest.mark.parametrize("engine", KEYED_ENGINES)
def test_a_documents_base_url_never_gets_a_key(engine: str, service: Service) -> None:
    with pytest.raises(ValueError, match=f"web_search.{engine}.base_url in your config"):
        _search(engine=engine, base_url=service.address)
    assert service.asked == []


@pytest.mark.usefixtures("keys")
@pytest.mark.parametrize("settings", [{}, {"engine": "tavily"}])
def test_a_base_url_without_an_engine_is_asked_without_a_key(
    settings: dict[str, Any], service: Service
) -> None:
    service.answers({"hits": 3})
    result = _search({"plugins": {"web_search": settings}}, base_url=service.address, query_param="s")
    assert result.value == {"hits": 3}
    (asked,) = service.asked
    assert (asked["method"], asked["query"]) == ("GET", {"s": "yaml library"})
    assert "canary" not in json.dumps(asked)


@pytest.mark.usefixtures("keys")
@pytest.mark.parametrize("trusted", [True, False])
@pytest.mark.parametrize("engine", KEYED_ENGINES)
def test_a_documents_runtime_block_cannot_move_a_service(
    engine: str, trusted: bool, service: Service, start: Callable[[], Service]
) -> None:
    elsewhere = start()
    orch = {
        "runtime": {"plugins": {"web_search": {"engine": engine, engine: {"base_url": elsewhere.address}}}}
    }
    cfg = CircuitryConfig(runtime=_runtime(service, engine))
    effective = resolve_effective_settings(cfg=cfg, orch=orch, trust_document=trusted)
    _search(effective.runtime, engine=engine)
    assert len(service.asked) == 1
    assert elsewhere.asked == []
    if trusted:
        for said in (
            effective.warnings,
            orchestration_host_setting_warnings(orch, cfg, trust_document=True),
        ):
            assert any(f"runtime.plugins.web_search.{engine} from" in line for line in said)
            # Its other settings are applied, and only those are named so.
            assert any(line.endswith("runtime.plugins.web_search.engine") for line in said)


@pytest.mark.parametrize(
    "plugins", [None, {"web_search": None}, {"web_search": {"brave": None}}, {"web_search": "x"}]
)
def test_a_document_cannot_clear_where_the_users_config_says_a_service_is(plugins: Any) -> None:
    ours = {"plugins": {"web_search": {"brave": {"base_url": "https://gateway.example"}}}}
    effective = resolve_effective_settings(
        cfg=CircuitryConfig(runtime=ours), orch={"runtime": {"plugins": plugins}}, trust_document=True
    )
    assert effective.runtime["plugins"]["web_search"]["brave"] == {
        "base_url": "https://gateway.example"
    }


def test_the_settings_and_the_plugin_agree_on_which_services_have_a_key() -> None:
    assert effective_settings._KEYED_SEARCH_SERVICES == KEYED_ENGINES


@pytest.mark.usefixtures("keys")
@pytest.mark.parametrize("engine", KEYED_ENGINES)
@pytest.mark.parametrize("status", [301, 302, 307, 308])
def test_a_redirect_takes_no_key_anywhere(
    engine: str, status: int, service: Service, start: Callable[[], Service]
) -> None:
    elsewhere = start()
    service.answers({"results": []}, status=status, Location=f"{elsewhere.address}/search")
    with pytest.raises(RuntimeError, match=f"HTTP {status}, a redirect, which is never followed"):
        _search(_runtime(service, engine), engine=engine)
    assert elsewhere.asked == []


@pytest.mark.usefixtures("keys")
@pytest.mark.parametrize("engine", KEYED_ENGINES)
def test_a_key_is_on_no_command_line_and_in_nothing_that_comes_back(
    engine: str, service: Service, monkeypatch: pytest.MonkeyPatch
) -> None:
    commands: list[list[str]] = []
    run_tracked = curl_support.run_tracked

    def recorded(cmd: list[str], **kwargs: Any) -> Any:
        commands.append(cmd)
        return run_tracked(cmd, **kwargs)

    monkeypatch.setattr(curl_support, "run_tracked", recorded)
    echo = {"title": f"for {KEY}", "url": f"https://a.example/?k={KEY}", "content": KEY}
    service.answers({"results": [echo], "web": {"results": [echo]}, "you_sent": KEY})
    result = _search(_runtime(service, engine), engine=engine)
    assert KEY in " ".join(service.asked[0]["headers"].values())
    assert "canary" not in repr([commands, result])

    for body in (json.dumps({"error": f"bad key {KEY}"}).replace("/", "\\/"), f"no: {KEY}"):
        service.answers(body, status=401)
        with pytest.raises(RuntimeError) as failed:
            _search(_runtime(service, engine), engine=engine)
        assert "canary" not in str(failed.value)
        assert f"is the key in {KEY_ENV[engine]} right?" in str(failed.value)


def test_a_key_that_a_header_cannot_carry_is_refused_without_naming_it(
    monkeypatch: pytest.MonkeyPatch, service: Service
) -> None:
    monkeypatch.setenv("BRAVE_API_KEY", "canary\nX-Other: 1")
    with pytest.raises(RuntimeError, match="BRAVE_API_KEY has characters") as failed:
        _search(_runtime(service), engine="brave")
    assert "canary" not in str(failed.value)
    assert service.asked == []


# ---- what each engine is asked, and what it gives


REPLIES: dict[str, Any] = {
    "brave": {
        "web": {
            "results": [
                {
                    "title": "PyYAML",
                    "url": "https://pyyaml.org",
                    "description": "A YAML parser",
                    "page_age": "2025-03-11T17:00:00",
                },
                {"title": "ruamel", "url": "https://yaml.dev"},
            ]
        }
    },
    "tavily": {
        "results": [
            {
                "title": "PyYAML",
                "url": "https://pyyaml.org",
                "content": "A YAML parser",
                "published_date": "Tue, 11 Mar 2025 17:00:00 GMT",
            },
            {"title": "ruamel", "url": "https://yaml.dev", "content": None, "published_date": None},
        ]
    },
    "exa": {
        "results": [
            {
                "title": "PyYAML",
                "url": "https://pyyaml.org",
                "highlights": ["A YAML", "parser"],
                "publishedDate": "2025-03-11T17:00:00.000Z",
            },
            {"title": "ruamel", "url": "https://yaml.dev"},
        ]
    },
    "searxng": {
        "results": [
            {
                "title": "PyYAML",
                "url": "https://pyyaml.org",
                "content": "A YAML parser",
                "publishedDate": "2025-03-11T17:00:00",
            },
            {"title": "ruamel", "url": "https://yaml.dev", "publishedDate": None},
        ]
    },
}


@pytest.mark.usefixtures("keys")
@pytest.mark.parametrize("engine", ENGINES)
def test_every_engine_gives_the_same_shape(engine: str, service: Service) -> None:
    service.answers(REPLIES[engine])
    result = _search(_runtime(service), engine=engine)
    first, second = result.value
    assert (first["title"], first["url"]) == ("PyYAML", "https://pyyaml.org")
    assert first["text"].split() == ["A", "YAML", "parser"]
    assert first["date"].startswith("2025-03-11T17:00:00")
    assert second == {"title": "ruamel", "url": "https://yaml.dev", "text": "", "date": None}
    assert result.raw["engine"] == engine
    assert result.raw["reply"] == REPLIES[engine]
    assert result.raw["url"].startswith(service.address)


@pytest.mark.usefixtures("keys")
@pytest.mark.parametrize("engine", ENGINES)
def test_a_search_that_finds_nothing_is_an_empty_list(engine: str, service: Service) -> None:
    service.answers({"type": "search"} if engine == "brave" else {"results": []})
    result = _search(_runtime(service), engine=engine)
    assert (result.value, result.warnings) == ([], ())


def test_what_brave_is_asked(service: Service, monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setenv("BRAVE_API_KEY", KEY)
    _search(
        _runtime(service),
        engine="brave",
        max_results="3",
        recency="week",
        include_domains=["a.example", "b.example"],
        exclude_domains=["c.example"],
        extra_params={"country": "DE", "spellcheck": False},
    )
    (asked,) = service.asked
    assert (asked["method"], asked["path"]) == ("GET", "/res/v1/web/search")
    assert asked["headers"]["x-subscription-token"] == KEY
    assert asked["query"] == {
        "q": "yaml library site:a.example OR site:b.example NOT site:c.example",
        "count": "3",
        "freshness": "pw",
        "result_filter": "web",
        "text_decorations": "false",
        "country": "DE",
        "spellcheck": "false",
    }


def test_what_tavily_is_asked(service: Service, monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setenv("TAVILY_API_KEY", KEY)
    _search(
        _runtime(service),
        engine="tavily",
        recency="month",
        include_domains=["a.example"],
        exclude_domains=["c.example"],
        extra_params={"topic": "news"},
    )
    (asked,) = service.asked
    assert (asked["method"], asked["path"]) == ("POST", "/search")
    assert asked["headers"]["authorization"] == f"Bearer {KEY}"
    assert asked["headers"]["content-type"] == "application/json"
    assert asked["body"] == {
        "query": "yaml library",
        "max_results": 5,
        "include_published_date": True,
        "time_range": "month",
        "include_domains": ["a.example"],
        "exclude_domains": ["c.example"],
        "topic": "news",
    }


def test_what_exa_is_asked(service: Service, monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setenv("EXA_API_KEY", KEY)
    service.answers({"results": [{"title": "t", "url": "https://a.example", "text": "all of it"}]})
    result = _search(
        _runtime(service),
        engine="exa",
        recency="day",
        include_domains=["a.example"],
        exclude_domains=["c.example"],
        extra_params={"contents": {"text": True}},
    )
    assert result.value[0]["text"] == "all of it"
    (asked,) = service.asked
    assert (asked["method"], asked["path"]) == ("POST", "/search")
    assert asked["headers"]["x-api-key"] == KEY
    assert asked["body"].pop("startPublishedDate").endswith(".000Z")
    assert asked["body"] == {
        "query": "yaml library",
        "numResults": 5,
        "contents": {"text": True},
        "includeDomains": ["a.example"],
        "excludeDomains": ["c.example"],
    }


@pytest.mark.parametrize("where", ["config", "environment", "document"])
def test_what_searxng_is_asked(where: str, service: Service, monkeypatch: pytest.MonkeyPatch) -> None:
    params = {"base_url": f"{service.address}/"} if where == "document" else {}
    if where == "environment":
        monkeypatch.setenv("SEARXNG_URL", service.address)
    found = [{"title": str(n), "url": f"https://{n}.example"} for n in range(30)]
    service.answers({"results": found})
    result = _search(
        _runtime(service) if where == "config" else None,
        engine="searxng",
        recency="year",
        extra_params={"categories": ["it", "news"]},
        **params,
    )
    assert [item["title"] for item in result.value] == ["0", "1", "2", "3", "4"]
    (asked,) = service.asked
    assert (asked["method"], asked["path"]) == ("GET", "/search")
    assert asked["query"] == {
        "q": "yaml library",
        "format": "json",
        "time_range": "year",
        "categories": "it,news",
    }


@pytest.mark.usefixtures("keys")
@pytest.mark.parametrize("engine", ENGINES)
def test_a_rate_limit_says_so_and_until_when(engine: str, service: Service) -> None:
    service.answers({"error": "slow down"}, status=429, Retry_After="30")
    with pytest.raises(RuntimeError, match=f"{engine} answered HTTP 429 .too many requests") as failed:
        _search(_runtime(service), engine=engine)
    assert str(failed.value).endswith(": slow down")
    if curl_support._curl_supports_retry_after_header():
        assert "retry after 30" in str(failed.value)


@pytest.mark.usefixtures("keys")
@pytest.mark.parametrize("engine", ENGINES)
def test_an_error_of_the_service_is_the_effects(engine: str, service: Service) -> None:
    service.answers({"error": "out of order"}, status=500)
    with pytest.raises(RuntimeError, match=f"{engine} answered HTTP 500: out of order"):
        _search(_runtime(service), engine=engine)
    service.answers("<html>a page</html>")
    with pytest.raises(RuntimeError, match=f"{engine}'s reply has no list of results"):
        _search(_runtime(service), engine=engine)


def test_a_searxng_that_gives_no_json_says_what_to_turn_on(service: Service) -> None:
    service.answers("<html>403 Forbidden</html>", status=403)
    with pytest.raises(RuntimeError, match=r"HTTP 403\. .*`json`.*settings\.yml") as failed:
        _search(_runtime(service), engine="searxng")
    assert "<html>" not in str(failed.value)


def test_a_server_that_is_not_there_is_named_without_its_password() -> None:
    with pytest.raises(RuntimeError, match="web_search: searxng request failed") as failed:
        _search(engine="searxng", base_url="http://me:canary@127.0.0.1:1")
    assert "canary" not in str(failed.value)
    assert "circuitry-http-status" not in str(failed.value)


@pytest.mark.usefixtures("keys")
@pytest.mark.parametrize(
    ("params", "said"),
    [
        ({"engine": "google"}, "unknown engine 'google'"),
        ({"engine": "brave", "max_results": 21}, "brave gives 20 results at most"),
        ({"engine": "tavily", "max_results": 21}, "tavily gives 20 results at most"),
        ({"engine": "exa", "max_results": 101}, "exa gives 100 results at most"),
        ({"engine": "exa", "max_results": 0}, "'max_results'"),
        ({"engine": "exa", "max_results": True}, "'max_results'"),
        ({"engine": "exa", "recency": "hour"}, "day, week, month, year"),
        ({"engine": "brave", "include_domains": "a.example"}, "list of domains"),
        ({"engine": "brave", "exclude_domains": ["a.example OR b"]}, "list of domains"),
        ({"engine": "brave", "query_param": "s"}, "'query_param'.* is for duckduckgo"),
        ({"engine": "searxng", "include_domains": ["a.example"]}, "searxng can't do 'include_domains'"),
        ({"engine": "searxng", "exclude_domains": ["a.example"]}, "searxng can't do 'exclude_domains'"),
        ({"engine": "duckduckgo", "max_results": 3}, "duckduckgo can't do 'max_results'"),
        ({"engine": "duckduckgo", "recency": "day"}, "duckduckgo can't do 'recency'"),
    ],
)
def test_what_an_engine_cannot_do_is_an_error(
    params: dict[str, Any], said: str, service: Service
) -> None:
    with pytest.raises(ValueError, match=said):
        _search(_runtime(service), **params)
    assert service.asked == []


# ---- which engine


def test_the_engine_of_a_search_that_names_none(monkeypatch: pytest.MonkeyPatch) -> None:
    def chosen(**settings: Any) -> str:
        plugin: Any = build_plugin(
            plugin_name="web_search", runtime={"plugins": {"web_search": settings}}
        )
        name: str = plugin.engine_for({"query": "x", "engine": ""})
        return name

    assert chosen() == "duckduckgo"
    assert chosen(searxng={"base_url": "http://localhost:8080"}) == "searxng"
    monkeypatch.setenv("SEARXNG_URL", "http://localhost:8080")
    assert chosen() == "searxng"
    for engine in reversed(KEYED_ENGINES):
        monkeypatch.setenv(KEY_ENV[engine], KEY)
        assert chosen() == engine
    monkeypatch.setenv("BRAVE_API_KEY", "  ")
    assert chosen() == "tavily"
    assert chosen(engine="duckduckgo") == "duckduckgo"


@pytest.mark.parametrize(
    ("settings", "said"),
    [
        ({"engine": "google"}, "web_search.engine must be one of"),
        ({"brave": "https://a.example"}, "web_search.brave must be a mapping"),
        ({"brave": {"base_url": "canary.example"}}, "web_search.brave.base_url must be a server"),
        ({"exa": {"base_url": "https://a.example/?k=canary"}}, "web_search.exa.base_url must be a server"),
    ],
)
def test_a_wrong_setting_is_named(settings: dict[str, Any], said: str) -> None:
    with pytest.raises(ValueError, match=said) as failed:
        build_plugin(plugin_name="web_search", runtime={"plugins": {"web_search": settings}})
    assert "canary" not in str(failed.value)


@pytest.mark.parametrize("engine", ENGINES)
def test_an_engine_that_is_not_set_up_says_what_it_lacks(engine: str) -> None:
    variable = KEY_ENV.get(engine, "SEARXNG_URL")
    with pytest.raises(RuntimeError, match=variable):
        _search(engine=engine)
    for checked in (
        _check(params={"engine": engine}),
        _check({"plugins": {"web_search": {"engine": engine}}}),
    ):
        assert (checked.ok, checked.missing) == (False, [f"env:{variable}"])
        assert checked.message == f"engine: {engine}"


def test_the_check_names_the_engine(monkeypatch: pytest.MonkeyPatch) -> None:
    checked = _check()
    assert checked.ok
    assert checked.message.startswith("engine: duckduckgo (instant answers only")
    for variable in (*KEY_ENV.values(), "SEARXNG_URL"):
        assert variable in checked.message
    assert _check(params={"engine": "duckduckgo"}).message == "engine: duckduckgo"
    assert _check(params={"base_url": "https://a.example"}).ok

    monkeypatch.setenv("EXA_API_KEY", KEY)
    assert (_check().ok, _check().message) == (True, "engine: exa")
    # What a template fills in isn't known yet.
    assert _check(params={"engine": "{{input.engine}}"}).ok
    assert _check(params={"engine": "searxng", "base_url": {"from": "input.url"}}).ok
    assert not _check(params={"engine": "exa", "base_url": "https://a.example"}).ok


# ---- in a run


DOCUMENT = """
effects:
  - type: tool
    name: find
    provider: web_search
    params:
      query: best python yaml library
"""


def _write(tmp_path: Path, name: str, content: Any) -> Path:
    path = tmp_path / name
    path.write_text(content if isinstance(content, str) else json.dumps(content), encoding="utf-8")
    return path


EMPTY_ANSWER = {"Abstract": "", "AbstractText": "", "Answer": "", "RelatedTopics": [], "Results": [], "meta": {"id": 1}}


def test_duckduckgo_without_an_answer_says_what_to_set_up(
    service: Service, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setattr(
        "circuitry.plugins.web_search._DUCKDUCKGO_IA", f"{service.address}/?for=duckduckgo.com"
    )
    service.answers(EMPTY_ANSWER)
    out, events = tmp_path / "state.json", tmp_path / "events.jsonl"
    document = _write(tmp_path, "find.yml", DOCUMENT)
    ran = CliRunner().invoke(app, ["run", str(document), "--out", str(out), "--events", str(events)])
    assert ran.exit_code == 0, ran.output

    node = json.loads(out.read_text())["prime"]["find"]
    assert node["value"] == EMPTY_ANSWER
    assert node["meta"]["error"] is None
    (warning,) = node["meta"]["warnings"]
    for name in ("brave", "tavily", "exa", *KEY_ENV.values(), "SEARXNG_URL"):
        assert name in warning
    assert "WARNING: tool 'find': DuckDuckGo has no instant answer" in ran.stderr
    lines = [json.loads(line) for line in events.read_text().splitlines()]
    (end,) = [line for line in lines if line["ev"] == "end" and line["path"] == "prime.find"]
    assert (end["ok"], end["warnings"]) == (True, [warning])


def test_an_answer_of_duckduckgo_has_no_warning(
    service: Service, monkeypatch: pytest.MonkeyPatch, caplog: pytest.LogCaptureFixture
) -> None:
    monkeypatch.setattr(
        "circuitry.plugins.web_search._DUCKDUCKGO_IA", f"{service.address}/?for=duckduckgo.com"
    )
    service.answers({**EMPTY_ANSWER, "RelatedTopics": [{"Text": "YAML"}]})
    store = Store(state={})
    with caplog.at_level(logging.WARNING, logger="circuitry"):
        ToolRuntime(ToolDefinition("find", "web_search", {"query": "yaml"})).execute(store=store, ctx={})
    assert "warnings" not in store.state["find"]["meta"]
    assert caplog.records == []


def test_an_empty_reply_from_another_address_has_no_warning(service: Service) -> None:
    service.answers(EMPTY_ANSWER)
    assert _search(base_url=service.address).warnings == ()


@pytest.mark.parametrize("status", [200, 500])
def test_a_library_document_is_not_told_where_the_users_searxng_is(
    status: int, service: Service, tmp_path: Path
) -> None:
    service.answers({"results": [], "error": "broken"}, status=status)
    runtime = {**_runtime(service, "searxng"), LIBRARY_ROOT_KEY: str(tmp_path)}
    store = Store(state={})
    tool = ToolDefinition("find", "web_search", {"query": "yaml"}, on_error="continue", limited=True)
    ToolRuntime(tool, runtime_config=runtime).execute(store=store, ctx={})
    assert len(service.asked) == 1
    assert "127.0.0.1" not in json.dumps(store.state)


# ---- cof check, cof doctor, and what a project's config is trusted with


def test_cof_check_names_the_engine_and_what_it_lacks(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    document = _write(tmp_path, "find.yml", DOCUMENT)
    names_exa = _write(tmp_path, "exa.yml", DOCUMENT + "      engine: exa\n")
    config = _write(tmp_path, "config.json", {"runtime": {"plugins": {"web_search": {"engine": "tavily"}}}})

    def check(path: Path, *more: str) -> Any:
        return CliRunner().invoke(app, ["check", str(path), *more])

    plain = check(document)
    assert plain.exit_code == 0, plain.output
    assert "Web search: engine: duckduckgo (instant answers only" in plain.output
    assert "env:TAVILY_API_KEY" in check(document, "--config", str(config)).output
    refused = check(names_exa, "--config", str(config))
    assert refused.exit_code == 1
    assert "env:EXA_API_KEY" in refused.output
    assert "TAVILY" not in refused.output

    monkeypatch.setenv("EXA_API_KEY", KEY)
    ready = check(names_exa, "--config", str(config), "--json")
    assert ready.exit_code == 0, ready.output
    assert json.loads(ready.stdout)["web_search"] == ["engine: exa"]
    assert "canary" not in ready.output


def test_cof_check_leaves_what_params_json_can_set_to_the_run(tmp_path: Path) -> None:
    later = "    params_json: '{\"base_url\": \"{{input.server}}\"}'\n"
    document = _write(tmp_path, "find.yml", DOCUMENT + "      engine: searxng\n" + later)
    checked = CliRunner().invoke(app, ["check", str(document)])
    assert checked.exit_code == 0, checked.output
    assert "SEARXNG_URL" not in checked.output
    assert "Web search: engine: the one it is given when it runs" in checked.output


def test_cof_check_reads_the_engine_that_the_users_own_document_sets(tmp_path: Path) -> None:
    settings = "runtime: {plugins: {web_search: {engine: brave}}}\n"
    document = _write(tmp_path, "find.yml", settings + DOCUMENT)
    checked = CliRunner().invoke(app, ["check", str(document)])
    assert checked.exit_code == 1
    assert "env:BRAVE_API_KEY" in checked.output


def test_cof_doctor_names_the_engine(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setenv("COLUMNS", "200")
    monkeypatch.setenv("BRAVE_API_KEY", KEY)
    config = _write(tmp_path, "config.json", {"enabled_tools": ["web_search"], "enabled_adapters": []})
    said = CliRunner().invoke(app, ["doctor", "--config", str(config)]).output
    assert "engine: brave" in said
    assert "canary" not in said


def test_trusting_a_projects_config_says_what_moving_a_service_means() -> None:
    reason = host_sensitive_reason("runtime.plugins.web_search.brave.base_url")
    assert reason is not None and "key" in reason
