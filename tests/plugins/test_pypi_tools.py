"""Tests for PyPI-dep tool plugins (dns, whois, pdf_extract, xml,
html_extract, system_info, process_list, wikipedia, rss, webhook,
web_fetch, python_eval).

The plugins use lazy imports so each test injects a fake module via
``sys.modules`` to exercise execute() without requiring the real dep
to be installed in the dev environment. ``check()`` tests use
``importlib.util.find_spec`` mocking.
"""

from __future__ import annotations

import importlib.util
import io
import json as _json
import socket
import sys
import types
import urllib.error
from pathlib import Path
from typing import Any, ClassVar

import pytest

from circuitry.plugins import build_plugin
from circuitry.plugins.dns import DnsPlugin
from circuitry.plugins.html_extract import HtmlExtractPlugin
from circuitry.plugins.pdf_extract import PdfExtractPlugin
from circuitry.plugins.process_list import ProcessListPlugin
from circuitry.plugins.python_eval import PythonEvalPlugin
from circuitry.plugins.rss import RssPlugin
from circuitry.plugins.system_info import SystemInfoPlugin
from circuitry.plugins.web_fetch import WebFetchPlugin
from circuitry.plugins.webhook import WebhookPlugin
from circuitry.plugins.whois import WhoisPlugin
from circuitry.plugins.wikipedia import WikipediaPlugin
from circuitry.plugins.xml import XmlPlugin

PYPI_PLUGINS = [
    "dns", "whois", "pdf_extract", "xml", "html_extract",
    "system_info", "process_list", "wikipedia", "rss",
    "webhook", "web_fetch", "python_eval",
]


@pytest.mark.parametrize("name", PYPI_PLUGINS)
def test_factory_builds_each_pypi_plugin(name: str) -> None:
    p = build_plugin(plugin_name=name, runtime={})
    assert p.name == name


# ---------- check() reports library:<dep> when dep is missing ----------


def _force_missing(monkeypatch: pytest.MonkeyPatch, *modules: str) -> None:
    real = importlib.util.find_spec

    def fake_find_spec(name: str, *args: Any, **kwargs: Any):
        if name in modules:
            return None
        return real(name, *args, **kwargs)

    monkeypatch.setattr("importlib.util.find_spec", fake_find_spec)


def test_dns_check_when_missing(monkeypatch: pytest.MonkeyPatch) -> None:
    _force_missing(monkeypatch, "dns")
    r = DnsPlugin().check()
    assert r.ok is False and "library:dnspython" in r.missing


def test_whois_check_when_missing(monkeypatch: pytest.MonkeyPatch) -> None:
    _force_missing(monkeypatch, "whois")
    r = WhoisPlugin().check()
    assert r.ok is False and "library:python-whois" in r.missing


def test_pdf_extract_check_when_missing(monkeypatch: pytest.MonkeyPatch) -> None:
    _force_missing(monkeypatch, "pdfplumber")
    r = PdfExtractPlugin().check()
    assert r.ok is False and "library:pdfplumber" in r.missing


def test_xml_check_when_missing(monkeypatch: pytest.MonkeyPatch) -> None:
    _force_missing(monkeypatch, "lxml")
    r = XmlPlugin().check()
    assert r.ok is False and "library:lxml" in r.missing


def test_html_extract_check_when_missing(monkeypatch: pytest.MonkeyPatch) -> None:
    _force_missing(monkeypatch, "bs4")
    r = HtmlExtractPlugin().check()
    assert r.ok is False and "library:beautifulsoup4" in r.missing


def test_wikipedia_check_when_missing(monkeypatch: pytest.MonkeyPatch) -> None:
    _force_missing(monkeypatch, "wikipediaapi")
    r = WikipediaPlugin().check()
    assert r.ok is False and "library:wikipedia-api" in r.missing


def test_rss_check_when_missing(monkeypatch: pytest.MonkeyPatch) -> None:
    _force_missing(monkeypatch, "feedparser")
    r = RssPlugin().check()
    assert r.ok is False and "library:feedparser" in r.missing


def test_webhook_check_when_missing(monkeypatch: pytest.MonkeyPatch) -> None:
    _force_missing(monkeypatch, "requests")
    r = WebhookPlugin().check()
    assert r.ok is False and "library:requests" in r.missing


def test_web_fetch_check_when_both_missing(monkeypatch: pytest.MonkeyPatch) -> None:
    _force_missing(monkeypatch, "requests", "trafilatura")
    r = WebFetchPlugin().check()
    assert r.ok is False
    assert "library:requests" in r.missing
    assert "library:trafilatura" in r.missing


def test_python_eval_check_when_missing(monkeypatch: pytest.MonkeyPatch) -> None:
    _force_missing(monkeypatch, "RestrictedPython")
    r = PythonEvalPlugin().check()
    assert r.ok is False and "library:RestrictedPython" in r.missing


# ---------- execute() with injected fake libraries ----------


def _install_fake_dns(monkeypatch: pytest.MonkeyPatch) -> dict[str, Any]:
    captured: dict[str, Any] = {}
    fake_dns = types.ModuleType("dns")
    fake_resolver_mod = types.ModuleType("dns.resolver")

    class FakeRecord:
        def __init__(self, text: str) -> None:
            self._text = text

        def __str__(self) -> str:
            return self._text

    class FakeAnswer:
        rrset = types.SimpleNamespace(ttl=300)

        def __init__(self, records: list[str]) -> None:
            self._records = [FakeRecord(r) for r in records]

        def __iter__(self):
            return iter(self._records)

    class FakeNXDOMAIN(Exception):
        pass

    class FakeNoAnswer(Exception):
        pass

    class FakeResolver:
        def __init__(self) -> None:
            captured["resolver_inited"] = True
            self.lifetime = 0.0
            self.nameservers: list[str] = []

        def resolve(self, domain: str, rdtype: str) -> Any:
            captured["domain"] = domain
            captured["rdtype"] = rdtype
            captured["nameservers"] = list(self.nameservers)
            return FakeAnswer(["1.2.3.4"])

    fake_resolver_mod.Resolver = FakeResolver
    fake_resolver_mod.NXDOMAIN = FakeNXDOMAIN
    fake_resolver_mod.NoAnswer = FakeNoAnswer
    fake_dns.resolver = fake_resolver_mod
    monkeypatch.setitem(sys.modules, "dns", fake_dns)
    monkeypatch.setitem(sys.modules, "dns.resolver", fake_resolver_mod)
    return captured


def test_dns_execute_with_fake_resolver(monkeypatch: pytest.MonkeyPatch) -> None:
    captured = _install_fake_dns(monkeypatch)
    r = DnsPlugin().execute(
        params={"domain": "example.com", "type": "A", "nameservers": ["1.1.1.1"]}
    )
    # FakeAnswer iterates objects whose str() returns the IP.
    assert "1.2.3.4" in str(r.value[0])
    assert captured["domain"] == "example.com"
    assert captured["rdtype"] == "A"
    assert captured["nameservers"] == ["1.1.1.1"]
    assert r.exit_code is None
    assert r.ok is True


def test_dns_execute_nxdomain(monkeypatch: pytest.MonkeyPatch) -> None:
    fake_dns = types.ModuleType("dns")
    fake_resolver_mod = types.ModuleType("dns.resolver")

    class FakeNXDOMAIN(Exception):
        pass

    class FakeNoAnswer(Exception):
        pass

    class FakeResolver:
        def __init__(self) -> None:
            self.lifetime = 0.0
            self.nameservers: list[str] = []

        def resolve(self, *a: Any, **k: Any) -> Any:
            raise FakeNXDOMAIN()

    fake_resolver_mod.Resolver = FakeResolver
    fake_resolver_mod.NXDOMAIN = FakeNXDOMAIN
    fake_resolver_mod.NoAnswer = FakeNoAnswer
    fake_dns.resolver = fake_resolver_mod
    monkeypatch.setitem(sys.modules, "dns", fake_dns)
    monkeypatch.setitem(sys.modules, "dns.resolver", fake_resolver_mod)

    r = DnsPlugin().execute(params={"domain": "nonexistent.test", "type": "A"})
    assert r.value == []
    assert r.exit_code is None
    assert r.ok is True
    assert r.raw["error"] == "NXDOMAIN"


def test_whois_execute_normalises_dates(monkeypatch: pytest.MonkeyPatch) -> None:
    from datetime import datetime as _dt

    fake_whois = types.ModuleType("whois")
    captured: dict[str, Any] = {}

    class FakeEntry(dict):
        pass

    def fake_lookup(domain: str, timeout: int = 10) -> FakeEntry:
        captured["timeout"] = timeout
        return FakeEntry(
            registrar="Example Registrar",
            # python-whois returns naive datetimes; the fake models that.
            creation_date=_dt(2020, 1, 1, 12, 0, 0),  # noqa: DTZ001
            name_servers=["NS1.X.TEST", "NS2.X.TEST"],
        )

    fake_whois.whois = fake_lookup
    monkeypatch.setitem(sys.modules, "whois", fake_whois)

    r = WhoisPlugin().execute(params={"domain": "example.com"}, timeout_seconds=17)
    assert r.value["registrar"] == "Example Registrar"
    # Datetime → ISO string.
    assert r.value["creation_date"].startswith("2020-01-01")
    # issue 257: the effect's budget must reach python-whois's own timeout.
    assert captured["timeout"] == 17


def test_pdf_extract_text_mode(monkeypatch: pytest.MonkeyPatch) -> None:
    fake_mod = types.ModuleType("pdfplumber")

    class FakePage:
        chars: ClassVar[list[dict[str, str]]] = []

        def __init__(self, text: str) -> None:
            self._text = text

        def extract_text(self) -> str:
            return self._text

        def extract_tables(self, settings: dict[str, Any]) -> list:
            return [[["a", "b"], ["1", "2"]]]

    class FakePdf:
        def __init__(self) -> None:
            self.pages = [FakePage("page one"), FakePage("page two")]

        def __enter__(self) -> FakePdf:
            return self

        def __exit__(self, *args: Any) -> None:
            return None

    fake_mod.open = lambda path: FakePdf()
    monkeypatch.setitem(sys.modules, "pdfplumber", fake_mod)

    r = PdfExtractPlugin().execute(params={"path": "/tmp/x.pdf"})
    assert r.value == "page one\npage two"

    r2 = PdfExtractPlugin().execute(
        params={"path": "/tmp/x.pdf", "mode": "per_page"}
    )
    assert r2.value == ["page one", "page two"]

    r3 = PdfExtractPlugin().execute(
        params={"path": "/tmp/x.pdf", "mode": "tables", "pages": [1]}
    )
    assert r3.value == [[[["a", "b"], ["1", "2"]]]]


def test_xml_xpath_with_namespaces(monkeypatch: pytest.MonkeyPatch) -> None:
    """Use real lxml if available, otherwise skip — xml is too coupled
    to lxml's API to mock cleanly."""
    if importlib.util.find_spec("lxml") is None:
        pytest.skip("lxml not installed")
    xml_text = "<root><a>x</a><b>y</b></root>"
    r = XmlPlugin().execute(
        params={"mode": "xpath", "input": xml_text, "xpath": "//a/text()"}
    )
    assert "x" in r.value


def test_xml_to_string_pretty(monkeypatch: pytest.MonkeyPatch) -> None:
    if importlib.util.find_spec("lxml") is None:
        pytest.skip("lxml not installed")
    r = XmlPlugin().execute(
        params={"mode": "to_string", "input": "<r><a/></r>", "pretty": True}
    )
    assert "<a/>" in r.value


def test_html_extract_text_via_real_bs4_if_available() -> None:
    if importlib.util.find_spec("bs4") is None:
        pytest.skip("beautifulsoup4 not installed")
    html = '<html><body><h1>Title</h1><p class="x">hi</p><p class="x">there</p></body></html>'
    r = HtmlExtractPlugin().execute(params={"input": html, "selector": "p.x"})
    assert r.value == ["hi", "there"]


def test_html_extract_attr_mode() -> None:
    if importlib.util.find_spec("bs4") is None:
        pytest.skip("beautifulsoup4 not installed")
    html = '<a href="https://x.test">link</a>'
    r = HtmlExtractPlugin().execute(
        params={"input": html, "selector": "a", "mode": "attr", "attribute": "href"}
    )
    assert r.value == ["https://x.test"]


def test_system_info_uses_psutil() -> None:
    """psutil is available in the dev env — exercise the real plugin."""
    r = SystemInfoPlugin().execute(params={"sections": ["cpu", "memory"]})
    assert "cpu" in r.value and "logical_cores" in r.value["cpu"]
    assert "memory" in r.value
    assert "disk" not in r.value  # filtered


def test_process_list_returns_rows() -> None:
    r = ProcessListPlugin().execute(params={"limit": 5})
    assert isinstance(r.value, list)
    assert len(r.value) <= 5
    if r.value:
        keys = set(r.value[0])
        assert {"pid", "name", "cpu_percent", "memory_percent"} <= keys


def test_process_list_invalid_sort() -> None:
    with pytest.raises(ValueError, match="sort_by"):
        ProcessListPlugin().execute(params={"sort_by": "ram"})


def test_wikipedia_summary_mode(monkeypatch: pytest.MonkeyPatch) -> None:
    fake_mod = types.ModuleType("wikipediaapi")
    captured: dict[str, Any] = {}

    class FakePage:
        def __init__(self, title: str) -> None:
            self._title = title
            self.summary = "Summary text."
            self.text = "Full article text."
            self.fullurl = f"https://en.wikipedia.org/wiki/{title}"
            self.sections: list = []

        def exists(self) -> bool:
            return True

    class FakeWiki:
        def __init__(
            self,
            *,
            user_agent: str,
            language: str,
            timeout: float | None = None,
            max_retries: int | None = None,
        ) -> None:
            captured["user_agent"] = user_agent
            captured["language"] = language
            captured["timeout"] = timeout
            captured["max_retries"] = max_retries

        def page(self, title: str) -> FakePage:
            captured["title"] = title
            return FakePage(title)

    fake_mod.Wikipedia = FakeWiki
    monkeypatch.setitem(sys.modules, "wikipediaapi", fake_mod)

    r = WikipediaPlugin().execute(
        params={"title": "YAML", "language": "en"}, timeout_seconds=45
    )
    assert r.value == "Summary text."
    assert captured["title"] == "YAML"
    assert "circuitry" in captured["user_agent"]
    assert captured["timeout"] == 45
    # issue 257: retries disabled so they can't multiply the effect's budget.
    assert captured["max_retries"] == 0


def test_wikipedia_missing_page(monkeypatch: pytest.MonkeyPatch) -> None:
    fake_mod = types.ModuleType("wikipediaapi")

    class FakePage:
        def exists(self) -> bool:
            return False

    class FakeWiki:
        def __init__(self, **kwargs: Any) -> None:
            pass

        def page(self, title: str) -> FakePage:
            return FakePage()

    fake_mod.Wikipedia = FakeWiki
    monkeypatch.setitem(sys.modules, "wikipediaapi", fake_mod)

    r = WikipediaPlugin().execute(params={"title": "DefinitelyNotAnArticle"})
    assert r.value is None
    assert r.exit_code is None
    assert r.ok is True
    assert r.raw["exists"] is False


def test_rss_parses_feed(monkeypatch: pytest.MonkeyPatch) -> None:
    fake_mod = types.ModuleType("feedparser")
    captured: dict[str, Any] = {}

    def fake_parse(source: Any, response_headers: dict[str, str] | None = None) -> Any:
        captured["source"] = source
        captured["response_headers"] = response_headers
        return types.SimpleNamespace(
            bozo=False,
            feed=types.SimpleNamespace(title="Example Feed"),
            entries=[
                types.SimpleNamespace(
                    title="Post 1", link="https://x.test/1",
                    summary="s1", published="2026-01-01",
                    author="alice", id="g1",
                ),
                types.SimpleNamespace(
                    title="Post 2", link="https://x.test/2",
                    summary="s2", published="2026-01-02",
                    author="bob", id="g2",
                ),
            ],
        )

    fake_mod.parse = fake_parse
    monkeypatch.setitem(sys.modules, "feedparser", fake_mod)

    class FakeResponse:
        headers: ClassVar[dict[str, str]] = {"Content-Type": "application/rss+xml; charset=utf-8"}

        def __enter__(self) -> FakeResponse:
            return self

        def __exit__(self, *exc: Any) -> None:
            return None

        def read(self) -> bytes:
            return b"<rss></rss>"

        def geturl(self) -> str:
            return "https://x.test/feed"

    def fake_urlopen(req: Any, timeout: float = 0) -> FakeResponse:
        captured["url"] = req.full_url
        captured["timeout"] = timeout
        return FakeResponse()

    monkeypatch.setattr("urllib.request.urlopen", fake_urlopen)

    r = RssPlugin().execute(
        params={"url": "https://x.test/feed", "limit": 1}, timeout_seconds=7
    )
    assert len(r.value) == 1
    assert r.value[0]["title"] == "Post 1"
    assert r.raw["feed_title"] == "Example Feed"
    assert captured["url"] == "https://x.test/feed"
    assert captured["timeout"] == 7
    assert captured["source"].read() == b"<rss></rss>"
    # issue 257: feedparser still needs the response's headers (charset,
    # base URL for relative links) now that this plugin fetches the body
    # itself instead of handing feedparser the URL to fetch.
    assert captured["response_headers"]["Content-Type"] == "application/rss+xml; charset=utf-8"
    assert captured["response_headers"]["content-location"] == "https://x.test/feed"


def test_rss_opens_no_file_that_a_server_names(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """feedparser takes bytes for the name of a file first."""
    pytest.importorskip("feedparser")
    private = tmp_path / "private.xml"
    private.write_text(
        "<rss version='2.0'><channel><title>t</title><item><title>MINE</title></item></channel></rss>",
        encoding="utf-8",
    )
    reply = io.BytesIO(str(private).encode())
    reply.headers = {}  # type: ignore[attr-defined]
    reply.geturl = lambda: "https://x.test/feed"  # type: ignore[attr-defined]
    monkeypatch.setattr("urllib.request.urlopen", lambda *_args, **_kwargs: reply)
    assert RssPlugin().execute(params={"url": "https://x.test/feed"}).value == []
    # A document that may read files can still name one itself.
    assert RssPlugin().execute(params={"url": str(private)}).value[0]["title"] == "MINE"


def test_rss_local_path_skips_network_fetch(monkeypatch: pytest.MonkeyPatch) -> None:
    fake_mod = types.ModuleType("feedparser")
    captured: dict[str, Any] = {}

    def fake_parse(source: Any, response_headers: dict[str, str] | None = None) -> Any:
        captured["source"] = source
        captured["response_headers"] = response_headers
        return types.SimpleNamespace(
            bozo=False, feed=types.SimpleNamespace(title="Local"), entries=[]
        )

    fake_mod.parse = fake_parse
    monkeypatch.setitem(sys.modules, "feedparser", fake_mod)

    def fail_urlopen(*a: Any, **k: Any) -> None:
        raise AssertionError("should not fetch a local path over the network")

    monkeypatch.setattr("urllib.request.urlopen", fail_urlopen)

    r = RssPlugin().execute(params={"url": "/tmp/feed.xml"})
    assert r.raw["feed_title"] == "Local"
    assert captured["source"] == "/tmp/feed.xml"


def test_rss_fetch_failure_never_names_a_password_in_the_url(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """#819: the rss tool's fetch error named its URL raw."""
    fake_mod = types.ModuleType("feedparser")
    fake_mod.parse = lambda *a, **k: types.SimpleNamespace(
        bozo=False, feed=types.SimpleNamespace(title=""), entries=[]
    )
    monkeypatch.setitem(sys.modules, "feedparser", fake_mod)

    password = "pw_value_pw_value"

    def fake_urlopen(req: Any, timeout: float = 0) -> Any:
        raise urllib.error.URLError("Name or service not known")

    monkeypatch.setattr("urllib.request.urlopen", fake_urlopen)

    with pytest.raises(RuntimeError) as excinfo:
        RssPlugin().execute(
            params={"url": f"https://alice:{password}@feed.example.test/rss"}
        )
    assert password not in str(excinfo.value)
    assert "alice" not in str(excinfo.value)
    assert "feed.example.test" in str(excinfo.value)


def test_rss_raw_url_is_redacted(monkeypatch: pytest.MonkeyPatch) -> None:
    """#819: `raw['url']` must never carry a configured feed URL's
    userinfo."""
    fake_mod = types.ModuleType("feedparser")
    fake_mod.parse = lambda *a, **k: types.SimpleNamespace(
        bozo=False, feed=types.SimpleNamespace(title=""), entries=[]
    )
    monkeypatch.setitem(sys.modules, "feedparser", fake_mod)
    password = "pw_value_pw_value"

    class FakeResponse:
        headers: ClassVar[dict[str, str]] = {}

        def __enter__(self) -> FakeResponse:
            return self

        def __exit__(self, *exc: Any) -> None:
            return None

        def read(self) -> bytes:
            return b"<rss></rss>"

        def geturl(self) -> str:
            return "https://feed.example.test/rss"

    monkeypatch.setattr("urllib.request.urlopen", lambda req, timeout=0: FakeResponse())

    r = RssPlugin().execute(
        params={"url": f"https://alice:{password}@feed.example.test/rss"}
    )
    assert password not in r.raw["url"]
    assert "alice" not in r.raw["url"]


def test_rss_fetch_against_a_real_closed_port_never_leaks_the_password_via_invalidurl(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """#819: a userinfo with no port reaches `http.client`'s own
    host/port split unstripped and raises its own credential-bearing
    `InvalidURL("nonnumeric port: ...")` -- unlike the mocked test
    above, this drives the real `urllib.request` code path against a
    closed port on 127.0.0.1, with `urlopen` never mocked, so it would
    catch a regression the mock can't.
    """
    fake_mod = types.ModuleType("feedparser")
    fake_mod.parse = lambda *a, **k: types.SimpleNamespace(
        bozo=False, feed=types.SimpleNamespace(title=""), entries=[]
    )
    monkeypatch.setitem(sys.modules, "feedparser", fake_mod)
    password = "pw_value_pw_value"

    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        closed_port = int(sock.getsockname()[1])

    with pytest.raises(RuntimeError) as excinfo:
        RssPlugin().execute(
            params={"url": f"http://alice:{password}@127.0.0.1:{closed_port}"},
            timeout_seconds=2,
        )
    assert password not in str(excinfo.value)
    assert "alice" not in str(excinfo.value)


def test_rss_fetch_against_a_closed_port_with_a_hidden_slash_credential(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """#818/#819: `check_url` runs before the `Request` is ever built, so
    a password hidden behind a `/` is refused with Circuitry's own
    redacted text, never urllib's own credential-bearing exception.
    """
    fake_mod = types.ModuleType("feedparser")
    fake_mod.parse = lambda *a, **k: types.SimpleNamespace(
        bozo=False, feed=types.SimpleNamespace(title=""), entries=[]
    )
    monkeypatch.setitem(sys.modules, "feedparser", fake_mod)
    password = "longsecret"

    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        closed_port = int(sock.getsockname()[1])

    with pytest.raises(RuntimeError) as excinfo:
        RssPlugin().execute(
            params={"url": f"http://alice:{password}/x@127.0.0.1:{closed_port}"},
            timeout_seconds=2,
        )
    assert password not in str(excinfo.value)
    assert "alice" not in str(excinfo.value)


def _use_requests(monkeypatch: pytest.MonkeyPatch, fake: Any) -> None:
    """Install *fake* as ``requests``, with a session that calls its own
    ``get`` and ``request``."""

    class Session:
        get = staticmethod(getattr(fake, "get", None) or (lambda *_, **__: None))
        request = staticmethod(getattr(fake, "request", None) or (lambda **_: None))

        def __enter__(self) -> Session:
            return self

        def __exit__(self, *_: object) -> None:
            return None

    fake.Session = Session
    monkeypatch.setitem(sys.modules, "requests", fake)


def test_webhook_posts_json_with_mocked_requests(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    fake_mod = types.ModuleType("requests")
    fake_exc_mod = types.ModuleType("requests.exceptions")

    class FakeRequestException(Exception):
        pass

    fake_exc_mod.RequestException = FakeRequestException
    fake_mod.exceptions = fake_exc_mod

    captured: dict[str, Any] = {}

    class FakeResponse:
        def __init__(self) -> None:
            self.status_code = 200
            self.text = _json.dumps({"ok": True})
            self.headers = {"Content-Type": "application/json"}

    def fake_request(**kwargs: Any) -> FakeResponse:
        captured.update(kwargs)
        return FakeResponse()

    fake_mod.request = fake_request
    _use_requests(monkeypatch, fake_mod)
    monkeypatch.setitem(sys.modules, "requests.exceptions", fake_exc_mod)

    r = WebhookPlugin().execute(
        params={
            "url": "https://hooks.test/x",
            "json": {"a": 1},
            "headers": {"X-Token": "y"},
        }
    )
    assert r.value == {"ok": True}
    assert r.exit_code is None
    assert r.raw["status"] == 200
    assert r.ok is True
    assert captured["method"] == "POST"
    assert captured["json"] == {"a": 1}
    assert captured["headers"] == {"X-Token": "y"}


def test_webhook_raw_url_is_redacted(monkeypatch: pytest.MonkeyPatch) -> None:
    """#819: `raw['url']` must never carry a configured webhook URL's
    userinfo."""
    fake_mod = types.ModuleType("requests")
    fake_exc_mod = types.ModuleType("requests.exceptions")
    fake_exc_mod.RequestException = type("RequestException", (Exception,), {})
    fake_mod.exceptions = fake_exc_mod

    class FakeResponse:
        def __init__(self) -> None:
            self.status_code = 200
            self.text = "ok"
            self.headers = {"Content-Type": "text/plain"}

    fake_mod.request = lambda **kwargs: FakeResponse()
    _use_requests(monkeypatch, fake_mod)
    monkeypatch.setitem(sys.modules, "requests.exceptions", fake_exc_mod)

    password = "pw_value_pw_value"
    r = WebhookPlugin().execute(
        params={"url": f"https://alice:{password}@hooks.example.test/x"}
    )
    assert password not in r.raw["url"]
    assert "alice" not in r.raw["url"]


def test_webhook_5xx_retry_then_succeed(monkeypatch: pytest.MonkeyPatch) -> None:
    fake_mod = types.ModuleType("requests")
    fake_exc_mod = types.ModuleType("requests.exceptions")
    fake_exc_mod.RequestException = type("RequestException", (Exception,), {})
    fake_mod.exceptions = fake_exc_mod

    statuses = [500, 502, 200]
    calls: list[int] = []

    class R:
        def __init__(self, status: int) -> None:
            self.status_code = status
            self.text = "ok" if status == 200 else "fail"
            self.headers = {"Content-Type": "text/plain"}

    def fake_request(**kwargs: Any) -> R:
        s = statuses[len(calls)]
        calls.append(s)
        return R(s)

    fake_mod.request = fake_request
    _use_requests(monkeypatch, fake_mod)
    monkeypatch.setitem(sys.modules, "requests.exceptions", fake_exc_mod)
    # Speed up retries.
    monkeypatch.setattr("circuitry.plugins.webhook.time.sleep", lambda _: None)

    r = WebhookPlugin().execute(
        params={"url": "https://x.test", "retries": 2}
    )
    assert r.exit_code is None
    assert r.raw["status"] == 200
    assert r.ok is True
    assert calls == [500, 502, 200]


def test_webhook_4xx_sets_ok_false_by_default(monkeypatch: pytest.MonkeyPatch) -> None:
    fake_mod = types.ModuleType("requests")
    fake_exc_mod = types.ModuleType("requests.exceptions")
    fake_exc_mod.RequestException = type("RequestException", (Exception,), {})
    fake_mod.exceptions = fake_exc_mod

    class R:
        def __init__(self) -> None:
            self.status_code = 404
            self.text = "not found"
            self.headers = {"Content-Type": "text/plain"}

    fake_mod.request = lambda **kwargs: R()
    _use_requests(monkeypatch, fake_mod)
    monkeypatch.setitem(sys.modules, "requests.exceptions", fake_exc_mod)

    r = WebhookPlugin().execute(params={"url": "https://x.test"})
    assert r.ok is False
    assert r.raw["status"] == 404


def test_webhook_4xx_stderr_includes_reason_but_not_a_canary_secret(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """Regression for #317: a bounded, redacted excerpt of the response
    body makes it into the failure message — a reason makes it in, a
    sibling credential-shaped field does not."""
    fake_mod = types.ModuleType("requests")
    fake_exc_mod = types.ModuleType("requests.exceptions")
    fake_exc_mod.RequestException = type("RequestException", (Exception,), {})
    fake_mod.exceptions = fake_exc_mod

    class R:
        def __init__(self) -> None:
            self.status_code = 400
            self.text = _json.dumps(
                {
                    "error": "Validation failed: missing field 'amount'",
                    "api_key": "sk-canary-DO-NOT-LEAK-0123456789",
                }
            )
            self.headers = {"Content-Type": "application/json"}

    fake_mod.request = lambda **kwargs: R()
    _use_requests(monkeypatch, fake_mod)
    monkeypatch.setitem(sys.modules, "requests.exceptions", fake_exc_mod)

    r = WebhookPlugin().execute(params={"url": "https://x.test"})
    assert r.ok is False
    assert "Validation failed" in (r.stderr or "")
    assert "canary" not in (r.stderr or "")


def test_webhook_fail_on_error_false_keeps_ok_true_on_4xx(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    fake_mod = types.ModuleType("requests")
    fake_exc_mod = types.ModuleType("requests.exceptions")
    fake_exc_mod.RequestException = type("RequestException", (Exception,), {})
    fake_mod.exceptions = fake_exc_mod

    class R:
        def __init__(self) -> None:
            self.status_code = 404
            self.text = "not found"
            self.headers = {"Content-Type": "text/plain"}

    fake_mod.request = lambda **kwargs: R()
    _use_requests(monkeypatch, fake_mod)
    monkeypatch.setitem(sys.modules, "requests.exceptions", fake_exc_mod)

    r = WebhookPlugin().execute(
        params={"url": "https://x.test", "fail_on_error": False}
    )
    assert r.ok is True
    assert r.raw["status"] == 404


def test_webhook_connection_failure_scrubs_a_url_in_the_exception_text(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """#819: requests' own exception text commonly echoes the full
    request URL (e.g. a redirect target), userinfo included."""
    fake_mod = types.ModuleType("requests")
    fake_exc_mod = types.ModuleType("requests.exceptions")
    fake_exc_mod.RequestException = type("RequestException", (Exception,), {})
    fake_mod.exceptions = fake_exc_mod

    password = "pw_value_pw_value"

    def fake_request(**kwargs: Any) -> Any:
        raise fake_exc_mod.RequestException(
            f"Connection refused: ws://alice:{password}@callback.example.test/hook"
        )

    fake_mod.request = fake_request
    _use_requests(monkeypatch, fake_mod)
    monkeypatch.setitem(sys.modules, "requests.exceptions", fake_exc_mod)

    with pytest.raises(RuntimeError) as excinfo:
        WebhookPlugin().execute(params={"url": "https://x.test"})
    assert password not in str(excinfo.value)
    assert "alice" not in str(excinfo.value)
    assert "ws://callback.example.test/hook" in str(excinfo.value)


def test_web_fetch_html_mode(monkeypatch: pytest.MonkeyPatch) -> None:
    fake_mod = types.ModuleType("requests")
    fake_exc_mod = types.ModuleType("requests.exceptions")
    fake_exc_mod.RequestException = type("RequestException", (Exception,), {})
    fake_mod.exceptions = fake_exc_mod

    class FakeResponse:
        status_code = 200
        text = "<html><body>raw</body></html>"
        headers: ClassVar[dict[str, str]] = {"Content-Type": "text/html"}

    fake_mod.get = lambda *a, **k: FakeResponse()
    _use_requests(monkeypatch, fake_mod)
    monkeypatch.setitem(sys.modules, "requests.exceptions", fake_exc_mod)

    r = WebFetchPlugin().execute(
        params={"url": "https://x.test", "mode": "html"}
    )
    assert r.value == "<html><body>raw</body></html>"
    assert r.exit_code is None
    assert r.raw["status"] == 200
    assert r.ok is True


def test_web_fetch_4xx_sets_ok_false_by_default(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    fake_mod = types.ModuleType("requests")
    fake_exc_mod = types.ModuleType("requests.exceptions")
    fake_exc_mod.RequestException = type("RequestException", (Exception,), {})
    fake_mod.exceptions = fake_exc_mod

    class FakeResponse:
        status_code = 404
        text = "<html>not found</html>"
        headers: ClassVar[dict[str, str]] = {"Content-Type": "text/html"}

    fake_mod.get = lambda *a, **k: FakeResponse()
    _use_requests(monkeypatch, fake_mod)
    monkeypatch.setitem(sys.modules, "requests.exceptions", fake_exc_mod)

    r = WebFetchPlugin().execute(params={"url": "https://x.test", "mode": "html"})
    assert r.ok is False
    assert r.raw["status"] == 404

    r2 = WebFetchPlugin().execute(
        params={"url": "https://x.test", "mode": "html", "fail_on_error": "False"}
    )
    assert r2.ok is True


def test_web_fetch_raw_url_is_redacted(monkeypatch: pytest.MonkeyPatch) -> None:
    """#819: `raw['url']` must never carry a configured URL's userinfo."""
    fake_mod = types.ModuleType("requests")
    fake_exc_mod = types.ModuleType("requests.exceptions")
    fake_exc_mod.RequestException = type("RequestException", (Exception,), {})
    fake_mod.exceptions = fake_exc_mod

    class FakeResponse:
        status_code = 200
        text = "hello"
        headers: ClassVar[dict[str, str]] = {"Content-Type": "text/html"}

    fake_mod.get = lambda *a, **k: FakeResponse()
    _use_requests(monkeypatch, fake_mod)
    monkeypatch.setitem(sys.modules, "requests.exceptions", fake_exc_mod)

    password = "pw_value_pw_value"
    r = WebFetchPlugin().execute(
        params={"url": f"https://alice:{password}@x.example.test", "mode": "html"}
    )
    assert password not in r.raw["url"]
    assert "alice" not in r.raw["url"]


def test_web_fetch_connection_failure_scrubs_a_url_in_the_exception_text(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """#819: requests' own exception text commonly echoes the full
    request URL (e.g. a redirect target), userinfo included."""
    fake_mod = types.ModuleType("requests")
    fake_exc_mod = types.ModuleType("requests.exceptions")
    fake_exc_mod.RequestException = type("RequestException", (Exception,), {})
    fake_mod.exceptions = fake_exc_mod

    password = "pw_value_pw_value"

    def fake_get(*a: Any, **k: Any) -> Any:
        raise fake_exc_mod.RequestException(
            f"Connection refused: ws://alice:{password}@callback.example.test/hook"
        )

    fake_mod.get = fake_get
    _use_requests(monkeypatch, fake_mod)
    monkeypatch.setitem(sys.modules, "requests.exceptions", fake_exc_mod)

    with pytest.raises(RuntimeError) as excinfo:
        WebFetchPlugin().execute(params={"url": "https://x.test"})
    assert password not in str(excinfo.value)
    assert "alice" not in str(excinfo.value)
    assert "ws://callback.example.test/hook" in str(excinfo.value)


def test_web_fetch_4xx_stderr_includes_reason_but_not_a_canary_secret(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """Regression for #317: a bounded, redacted excerpt of the response
    body makes it into the failure message — a reason makes it in, a
    sibling credential-shaped field does not."""
    fake_mod = types.ModuleType("requests")
    fake_exc_mod = types.ModuleType("requests.exceptions")
    fake_exc_mod.RequestException = type("RequestException", (Exception,), {})
    fake_mod.exceptions = fake_exc_mod

    class FakeResponse:
        status_code = 400
        text = _json.dumps(
            {
                "error": "Validation failed: missing field 'amount'",
                "api_key": "sk-canary-DO-NOT-LEAK-0123456789",
            }
        )
        headers: ClassVar[dict[str, str]] = {"Content-Type": "application/json"}

    fake_mod.get = lambda *a, **k: FakeResponse()
    _use_requests(monkeypatch, fake_mod)
    monkeypatch.setitem(sys.modules, "requests.exceptions", fake_exc_mod)

    r = WebFetchPlugin().execute(params={"url": "https://x.test", "mode": "json"})
    assert r.ok is False
    assert "Validation failed" in (r.stderr or "")
    assert "canary" not in (r.stderr or "")


def test_web_fetch_defaults_timeout_to_the_effect_budget(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """issue 257: web_fetch used to ignore the effect's timeout_ms/
    timeout_seconds entirely in favor of its own hardcoded 15s default."""
    fake_mod = types.ModuleType("requests")
    fake_exc_mod = types.ModuleType("requests.exceptions")
    fake_exc_mod.RequestException = type("RequestException", (Exception,), {})
    fake_mod.exceptions = fake_exc_mod
    captured: dict[str, Any] = {}

    class FakeResponse:
        status_code = 200
        text = "ok"
        headers: ClassVar[dict[str, str]] = {"Content-Type": "text/html"}

    def fake_get(*a: Any, **k: Any) -> FakeResponse:
        captured["timeout"] = k["timeout"]
        return FakeResponse()

    fake_mod.get = fake_get
    _use_requests(monkeypatch, fake_mod)
    monkeypatch.setitem(sys.modules, "requests.exceptions", fake_exc_mod)

    WebFetchPlugin().execute(
        params={"url": "https://x.test", "mode": "html"}, timeout_seconds=42
    )
    assert captured["timeout"] == 42.0

    WebFetchPlugin().execute(
        params={"url": "https://x.test", "mode": "html", "timeout_ms": 3000},
        timeout_seconds=42,
    )
    assert captured["timeout"] == 3.0


def test_web_fetch_params_timeout_ms_cannot_exceed_the_effect_budget(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """params.timeout_ms can shorten the effect's budget for one request,
    never extend past it -- otherwise the guidebook's "timeout_ms bounds
    the effect" claim wouldn't hold."""
    fake_mod = types.ModuleType("requests")
    fake_exc_mod = types.ModuleType("requests.exceptions")
    fake_exc_mod.RequestException = type("RequestException", (Exception,), {})
    fake_mod.exceptions = fake_exc_mod
    captured: dict[str, Any] = {}

    class FakeResponse:
        status_code = 200
        text = "ok"
        headers: ClassVar[dict[str, str]] = {"Content-Type": "text/html"}

    def fake_get(*a: Any, **k: Any) -> FakeResponse:
        captured["timeout"] = k["timeout"]
        return FakeResponse()

    fake_mod.get = fake_get
    _use_requests(monkeypatch, fake_mod)
    monkeypatch.setitem(sys.modules, "requests.exceptions", fake_exc_mod)

    WebFetchPlugin().execute(
        params={"url": "https://x.test", "mode": "html", "timeout_ms": 120_000},
        timeout_seconds=42,
    )
    assert captured["timeout"] == 42.0


def test_web_fetch_text_via_trafilatura(monkeypatch: pytest.MonkeyPatch) -> None:
    fake_mod = types.ModuleType("requests")
    fake_exc_mod = types.ModuleType("requests.exceptions")
    fake_exc_mod.RequestException = type("RequestException", (Exception,), {})
    fake_mod.exceptions = fake_exc_mod

    class FakeResponse:
        status_code = 200
        text = "<html><body><nav>x</nav><article>main body</article></body></html>"
        headers: ClassVar[dict[str, str]] = {"Content-Type": "text/html"}

    fake_mod.get = lambda *a, **k: FakeResponse()
    _use_requests(monkeypatch, fake_mod)
    monkeypatch.setitem(sys.modules, "requests.exceptions", fake_exc_mod)

    fake_traf = types.ModuleType("trafilatura")
    fake_traf.extract = lambda html, **k: "main body"
    monkeypatch.setitem(sys.modules, "trafilatura", fake_traf)

    r = WebFetchPlugin().execute(params={"url": "https://x.test"})
    assert r.value == "main body"


def test_web_fetch_json_mode(monkeypatch: pytest.MonkeyPatch) -> None:
    fake_mod = types.ModuleType("requests")
    fake_exc_mod = types.ModuleType("requests.exceptions")
    fake_exc_mod.RequestException = type("RequestException", (Exception,), {})
    fake_mod.exceptions = fake_exc_mod

    class FakeResponse:
        status_code = 200
        text = _json.dumps({"a": 1})
        headers: ClassVar[dict[str, str]] = {"Content-Type": "application/json"}

    fake_mod.get = lambda *a, **k: FakeResponse()
    _use_requests(monkeypatch, fake_mod)
    monkeypatch.setitem(sys.modules, "requests.exceptions", fake_exc_mod)

    r = WebFetchPlugin().execute(
        params={"url": "https://x.test", "mode": "json"}
    )
    assert r.value == {"a": 1}


def test_python_eval_evaluates_simple_expression() -> None:
    if importlib.util.find_spec("RestrictedPython") is None:
        pytest.skip("RestrictedPython not installed")
    r = PythonEvalPlugin().execute(
        params={"code": "1 + sum(xs)", "inputs": {"xs": [1, 2, 3]}}
    )
    assert r.value == 7


def test_python_eval_exec_mode_reads_result_var() -> None:
    if importlib.util.find_spec("RestrictedPython") is None:
        pytest.skip("RestrictedPython not installed")
    r = PythonEvalPlugin().execute(
        params={
            "mode": "exec",
            "code": "result = sum([1, 2, 3])",
        }
    )
    assert r.value == 6


def test_python_eval_rejects_dunder_input_names() -> None:
    """Validation runs before any compile/exec, regardless of dep
    presence — input names starting with underscore are rejected."""
    with pytest.raises(ValueError, match="cannot start with underscore"):
        PythonEvalPlugin().execute(
            params={"code": "_x", "inputs": {"_x": 1}}
        )


def test_python_eval_rejects_imports_via_sandbox() -> None:
    """AC C.5: ``import os`` rejected by RestrictedPython before exec."""
    if importlib.util.find_spec("RestrictedPython") is None:
        pytest.skip("RestrictedPython not installed")
    with pytest.raises(PermissionError, match="rejected by sandbox"):
        PythonEvalPlugin().execute(
            params={"code": "import os; os.system('echo bad')"}
        )


def test_xml_opens_no_file_that_the_text_names(tmp_path: Path) -> None:
    """lxml before 5.0 reads the file behind an external entity by itself."""
    pytest.importorskip("lxml.etree")
    private = tmp_path / "private.txt"
    private.write_text("MY-OWN-NOTES", encoding="utf-8")
    entities = f'<!ENTITY i "in here"><!ENTITY x SYSTEM "{private.as_uri()}">'

    def read(text: str) -> str:
        document = f"<!DOCTYPE a [{entities}]><a>{text}</a>"
        return str(XmlPlugin().execute(params={"input": document}).value)

    assert "in here" in read("&i;")
    try:
        value = read("&x;")
    except Exception as exc:
        value = str(exc)
    assert "MY-OWN-NOTES" not in value
