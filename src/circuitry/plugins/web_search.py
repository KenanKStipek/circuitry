"""Web search tool plugin.

Asks one of these engines:

  - ``brave``, ``tavily``, ``exa``: search services, each with its key in the
    environment (``BRAVE_API_KEY``, ``TAVILY_API_KEY``, ``EXA_API_KEY``).
  - ``searxng``: a SearXNG server of your own, without a key.
  - ``duckduckgo``: DuckDuckGo's Instant Answers. No key, but not a web
    search: most questions have no instant answer.

Without an ``engine``: ``runtime.plugins.web_search.engine``, else the first of
the services above whose key is set, else a configured SearXNG, else
``duckduckgo``. An engine that can't do what a search asks for refuses it.
Without an ``engine``, a ``base_url`` can be any address that answers a GET.

``value`` is a list of ``{title, url, text, date}``. For ``duckduckgo`` (and a
``base_url`` without an ``engine``) it is the parsed JSON of the reply, or its
text when that isn't JSON.

A key only ever goes to its own service: no param changes where, only
``runtime.plugins.web_search.<engine>.base_url`` in the user's own config (see
``cli.effective_settings``), and a redirect is never followed.
"""

from __future__ import annotations

import contextlib
import json as _json
import os
import re
import shutil
import urllib.parse
from collections.abc import Callable, Mapping
from dataclasses import dataclass, field
from datetime import datetime, timedelta, timezone
from email.utils import parsedate_to_datetime
from typing import Any

from .. import http_conventions
from ..curl_support import (
    curl_failure_message,
    extract_http_status,
    extract_retry_after,
    run_curl,
)
from ..preflight import CheckResult
from ..secrets import SecretValues
from .base import ToolResult, http_error_excerpt
from .tool_params import WRITTEN_AS_TEXT, Param, ToolParams, When

_DUCKDUCKGO_IA = "https://api.duckduckgo.com/"
DUCKDUCKGO = "duckduckgo"
SEARXNG = "searxng"

#: The part of an Instant Answers reply that can answer something.
_DUCKDUCKGO_ANSWERS = (
    "Abstract", "AbstractText", "Answer", "Definition", "Infobox", "Redirect",
    "RelatedTopics", "Results",
)  # fmt: skip

DEFAULT_MAX_RESULTS = 5

#: How many days back each ``recency`` goes.
_RECENCY_DAYS = {"day": 1, "week": 7, "month": 31, "year": 365}

_DOMAIN = re.compile(r"[\w.*/-]+")


@dataclass(frozen=True)
class _Search:
    """What an effect asks of an engine, whichever it is."""

    query: str
    max_results: int
    recency: str | None
    include_domains: list[str]
    exclude_domains: list[str]


@dataclass(frozen=True)
class _Engine:
    #: Its server, and the path of its search there.
    base_url: str | None
    path: str
    #: The request's own parameters: a query string, or with ``post`` a JSON body.
    request: Callable[[_Search], dict[str, Any]]
    #: The results in its reply, ``None`` when it isn't one of its replies.
    results: Callable[[dict[str, Any]], Any]
    #: A result's text, and its date.
    text: Callable[[dict[str, Any]], Any]
    date: str
    post: bool = False
    #: The variable with its key, and the header (and what goes before the
    #: key in it) that carries it.
    api_key_env: str | None = None
    key_header: tuple[str, str] = ("", "")
    #: The most results one request can ask for.
    most_results: int | None = None
    #: Common options that it has nothing for.
    cannot: tuple[str, ...] = ()


def _brave_request(search: _Search) -> dict[str, Any]:
    # Brave limits a search to domains with operators in the query itself.
    words = [search.query]
    if search.include_domains:
        words.append(" OR ".join(f"site:{domain}" for domain in search.include_domains))
    words += [f"NOT site:{domain}" for domain in search.exclude_domains]
    request: dict[str, Any] = {
        "q": " ".join(words),
        "count": search.max_results,
        "result_filter": "web",
        "text_decorations": False,
    }
    if search.recency:
        request["freshness"] = f"p{search.recency[0]}"
    return request


def _tavily_request(search: _Search) -> dict[str, Any]:
    request: dict[str, Any] = {
        "query": search.query,
        "max_results": search.max_results,
        "include_published_date": True,
    }
    if search.recency:
        request["time_range"] = search.recency
    if search.include_domains:
        request["include_domains"] = search.include_domains
    if search.exclude_domains:
        request["exclude_domains"] = search.exclude_domains
    return request


def _exa_request(search: _Search) -> dict[str, Any]:
    request: dict[str, Any] = {
        "query": search.query,
        "numResults": search.max_results,
        "contents": {"highlights": True},
    }
    if search.recency:
        since = datetime.now(timezone.utc) - timedelta(days=_RECENCY_DAYS[search.recency])
        request["startPublishedDate"] = since.strftime("%Y-%m-%dT%H:%M:%S.000Z")
    if search.include_domains:
        request["includeDomains"] = search.include_domains
    if search.exclude_domains:
        request["excludeDomains"] = search.exclude_domains
    return request


def _searxng_request(search: _Search) -> dict[str, Any]:
    request: dict[str, Any] = {"q": search.query, "format": "json"}
    if search.recency:
        request["time_range"] = search.recency
    return request


def _brave_results(reply: dict[str, Any]) -> Any:
    # A search without results has no `web` at all.
    web = reply.get("web")
    return web.get("results") if isinstance(web, dict) else []


def _exa_text(result: dict[str, Any]) -> Any:
    highlights = result.get("highlights")
    if result.get("text") or not isinstance(highlights, list):
        return result.get("text")
    return "\n".join(str(highlight) for highlight in highlights)


#: The engines that return a list of results, those with a key first, in the
#: order in which one is chosen.
ENGINES: dict[str, _Engine] = {
    "brave": _Engine(
        base_url="https://api.search.brave.com",
        path="/res/v1/web/search",
        api_key_env="BRAVE_API_KEY",
        key_header=("X-Subscription-Token", ""),
        most_results=20,
        request=_brave_request,
        results=_brave_results,
        text=lambda result: result.get("description"),
        date="page_age",
    ),
    "tavily": _Engine(
        base_url="https://api.tavily.com",
        path="/search",
        post=True,
        api_key_env="TAVILY_API_KEY",
        key_header=("Authorization", "Bearer "),
        most_results=20,
        request=_tavily_request,
        results=lambda reply: reply.get("results"),
        text=lambda result: result.get("content"),
        date="published_date",
    ),
    "exa": _Engine(
        base_url="https://api.exa.ai",
        path="/search",
        post=True,
        api_key_env="EXA_API_KEY",
        key_header=("x-api-key", ""),
        most_results=100,
        request=_exa_request,
        results=lambda reply: reply.get("results"),
        text=_exa_text,
        date="publishedDate",
    ),
    SEARXNG: _Engine(
        base_url=None,
        path="/search",
        request=_searxng_request,
        results=lambda reply: reply.get("results"),
        text=lambda result: result.get("content"),
        date="publishedDate",
        cannot=("include_domains", "exclude_domains"),
    ),
}

#: The engines that have a key: only the user's config can say where one is.
KEYED_ENGINES = tuple(name for name, engine in ENGINES.items() if engine.api_key_env)

ENGINE_NAMES = (*ENGINES, DUCKDUCKGO)

#: What to set for a web search, as errors and warnings name it.
SET_UP_HINT = (
    "for a web search, set "
    + ", ".join(
        f"{engine.api_key_env} ({name})" for name, engine in ENGINES.items() if engine.api_key_env
    )
    + " or SEARXNG_URL (a SearXNG server)"
)

_COMMON_OPTIONS = ("max_results", "recency", "include_domains", "exclude_domains")


def _given(params: Mapping[str, Any], name: str) -> Any:
    """Param *name*, ``None`` when there is nothing in it (a template can
    render to nothing)."""
    value = params.get(name)
    if isinstance(value, str):
        value = value.strip()
    return None if value in ("", []) else value


def _domains(params: Mapping[str, Any], name: str) -> list[str]:
    value = _given(params, name)
    if value is None:
        return []
    if not isinstance(value, list) or not all(
        isinstance(domain, str) and _DOMAIN.fullmatch(domain) for domain in value
    ):
        raise ValueError(
            f"web_search: params[{name!r}] must be a list of domains, such as example.com."
        )
    return value


def _search(name: str, params: Mapping[str, Any]) -> _Search:
    """The common options in *params*, checked for engine *name*."""
    max_results = _given(params, "max_results")
    if max_results is None:
        max_results = DEFAULT_MAX_RESULTS
    if isinstance(max_results, str) and max_results.isdecimal():
        max_results = int(max_results)
    if not isinstance(max_results, int) or isinstance(max_results, bool) or max_results < 1:
        raise ValueError("web_search: params['max_results'] must be a whole number, 1 or more.")
    most = ENGINES[name].most_results
    if most is not None and max_results > most:
        raise ValueError(f"web_search: {name} gives {most} results at most, not {max_results}.")
    recency = _given(params, "recency")
    if recency is not None and recency not in _RECENCY_DAYS:
        raise ValueError(
            f"web_search: params['recency'] must be one of {', '.join(_RECENCY_DAYS)}."
        )
    return _Search(
        query=params["query"],
        max_results=max_results,
        recency=recency,
        include_domains=_domains(params, "include_domains"),
        exclude_domains=_domains(params, "exclude_domains"),
    )


def _server(address: Any, setting: str) -> str:
    """*address* as the server of an engine, without a trailing slash."""
    text = address.strip().rstrip("/") if isinstance(address, str) else ""
    try:
        parts = urllib.parse.urlsplit(text)
        usable = parts.scheme in ("http", "https") and bool(parts.hostname)
        usable = usable and not (parts.query or parts.fragment)
    except ValueError:
        usable = False
    if not usable:
        # (Not the address itself: it can hold a password.)
        raise ValueError(
            f"web_search: {setting} must be a server's address, such as http://localhost:8080."
        )
    return text


def _query_text(value: Any) -> str:
    if isinstance(value, bool):
        return "true" if value else "false"
    if isinstance(value, list):
        return ",".join(_query_text(item) for item in value)
    return str(value)


def _iso_date(value: Any) -> str | None:
    """A result's date, in ISO 8601: Tavily writes one as in a mail header."""
    if not isinstance(value, str) or not value.strip():
        return None
    if re.match(r"[A-Z][a-z]{2}, ", value):
        with contextlib.suppress(ValueError):
            return parsedate_to_datetime(value).isoformat()
    return value


def _is_empty_instant_answer(value: Any) -> bool:
    if isinstance(value, dict):
        return not any(value.get(name) for name in _DUCKDUCKGO_ANSWERS)
    return value is None


#: The engines that search the web, and can do what a search asks for.
_REAL_ENGINES = (*KEYED_ENGINES, SEARXNG)

PARAMS = ToolParams(
    group="The internet",
    about="Searches the web.",
    takes=(
        Param("query", "text", "What to look for.", needed=True),
        Param("engine", "text", "Who to ask.", values=ENGINE_NAMES, default_about="the one in your config, else the first whose key you have, else your SearXNG server, else `duckduckgo`"),
        Param("max_results", "int", "How many pages to give at most: 20 is the most with `brave` and `tavily`, 100 with `exa`.", default=DEFAULT_MAX_RESULTS, only_with=When("engine", _REAL_ENGINES, refused=True)),
        Param("recency", "text", "Only pages from the last day, week, month or year.", values=tuple(_RECENCY_DAYS), default_about="of any age", only_with=When("engine", _REAL_ENGINES, refused=True)),
        Param("include_domains", "list[text]", "Only pages from these sites, such as `example.com`.", default_about="all sites", only_with=When("engine", KEYED_ENGINES, refused=True)),
        Param("exclude_domains", "list[text]", "No pages from these sites.", default_about="none", only_with=When("engine", KEYED_ENGINES, refused=True)),
        Param("base_url", "text", "The address of your SearXNG server. Without an `engine`, any address to ask.", only_with=When("engine", (SEARXNG, DUCKDUCKGO), refused=True), default_about="the one in your config"),
        Param("query_param", "text", "What an address of your own calls the text to look for.", only_with=When("engine", (DUCKDUCKGO,), refused=True), default="q", takes_too=WRITTEN_AS_TEXT, strict=True),
        Param("extra_params", "mapping", "More for the engine, by its own names, such as `country`. They win over the ones above.", default_about="none"),
    ),
    programs=("curl",),
    setup="`brave`, `tavily` and `exa` need a key in `BRAVE_API_KEY`, `TAVILY_API_KEY` or `EXA_API_KEY`. `searxng` needs a server of your own. `duckduckgo` needs nothing, but only knows short facts.",
    example="""
- type: tool
  name: found
  provider: web_search
  params:
    query: "how long do honeybees live"
    max_results: 3
""",
)


@dataclass(frozen=True)
class WebSearchPlugin:
    name: str = "web_search"
    #: ``runtime.plugins.web_search.engine``.
    engine: str | None = None
    #: ``runtime.plugins.web_search.<engine>.base_url``, by engine.
    base_urls: Mapping[str, str] = field(default_factory=dict)

    def engine_for(self, params: Mapping[str, Any]) -> str:
        """The engine that a search with *params* goes to."""
        named = _given(params, "engine")
        if named is not None:
            if named not in ENGINE_NAMES:
                raise ValueError(
                    f"web_search: unknown engine {named!r}; expected one of "
                    f"{', '.join(ENGINE_NAMES)}."
                )
            return str(named)
        if _names_an_address(params):
            return DUCKDUCKGO
        if self.engine is not None:
            return self.engine
        for name in KEYED_ENGINES:
            if _key(name):
                return name
        return SEARXNG if self._searxng_address() else DUCKDUCKGO

    def goes_to_the_users_server(self, params: Mapping[str, Any]) -> bool:
        """Whether the address of a search with *params* is one of the user's
        settings, which a library's document isn't to read."""
        name = self.engine_for(params)
        if name == SEARXNG:
            return _given(params, "base_url") is None
        return name in self.base_urls

    def execute(
        self,
        *,
        params: dict[str, Any],
        timeout_seconds: int = 300,
    ) -> ToolResult:
        query = params.get("query")
        if not isinstance(query, str) or not query.strip():
            raise ValueError("web_search: params['query'] required.")
        extra = params.get("extra_params") or {}
        if not isinstance(extra, dict):
            raise ValueError(
                "web_search: params['extra_params'] must be a dict."
            )
        name = self.engine_for(params)
        refusal = _refusal(name, params)
        if refusal is not None:
            raise ValueError(refusal)
        if name == DUCKDUCKGO:
            return self._ask_address(params, query, extra, timeout_seconds)
        return self._ask_engine(name, params, extra, timeout_seconds)

    def _ask_address(
        self, params: dict[str, Any], query: str, extra: dict[Any, Any], timeout_seconds: int
    ) -> ToolResult:
        """DuckDuckGo's Instant Answers, or whatever is at the ``base_url`` of
        a document that names no engine."""
        base_url = params.get("base_url") or _DUCKDUCKGO_IA
        query_param = str(params.get("query_param") or "q")
        is_duckduckgo = "duckduckgo.com" in str(base_url)

        merged: dict[str, str] = {query_param: query}
        # DuckDuckGo IA needs format=json.
        if is_duckduckgo and "format" not in extra:
            merged["format"] = "json"
            merged.setdefault("no_html", "1")
            merged.setdefault("skip_disambig", "1")
        for k, v in extra.items():
            merged[str(k)] = str(v)

        sep = "&" if "?" in str(base_url) else "?"
        url = f"{base_url}{sep}{urllib.parse.urlencode(merged, doseq=True)}"

        if shutil.which("curl") is None:
            raise RuntimeError("web_search: curl not on PATH.")

        proc = run_curl(url=url, timeout_seconds=timeout_seconds)
        if proc.returncode != 0:
            raise RuntimeError(
                curl_failure_message(
                    source="web_search",
                    url=url,
                    returncode=proc.returncode,
                    stdout=proc.stdout,
                    stderr=proc.stderr,
                )
            )

        body = proc.stdout
        try:
            value: Any = _json.loads(body) if body.strip() else None
        except _json.JSONDecodeError:
            value = body
        warnings: list[str] = []
        if is_duckduckgo and _is_empty_instant_answer(value):
            warnings.append(
                "DuckDuckGo has no instant answer for this query, and it isn't a web "
                f"search; {SET_UP_HINT}"
            )
        return ToolResult(
            value=value,
            raw={"url": http_conventions.redact_request_url(url), "body": body},
            stdout=None, stderr=None, exit_code=proc.returncode,
            warnings=tuple(warnings),
        )

    def _ask_engine(
        self, name: str, params: dict[str, Any], extra: dict[Any, Any], timeout_seconds: int
    ) -> ToolResult:
        engine = ENGINES[name]
        search = _search(name, params)
        server = self._address(name, params)
        headers = [("Accept", "application/json")]
        secrets = SecretValues()
        key = _key(name)
        if engine.api_key_env is not None:
            if not key:
                raise RuntimeError(f"web_search: {name} needs its key in {engine.api_key_env}.")
            if not (key.isascii() and key.isprintable()):
                raise RuntimeError(
                    f"web_search: the key in {engine.api_key_env} has characters that "
                    "cannot be sent in a header."
                )
            secrets.add(key, "[redacted]")
            header, before = engine.key_header
            headers.append((header, before + key))

        request = {**engine.request(search), **{str(k): v for k, v in extra.items()}}
        url = server + engine.path
        data: str | None = None
        if engine.post:
            headers.append(("Content-Type", "application/json"))
            data = _json.dumps(request)
        else:
            url += "?" + urllib.parse.urlencode(
                {k: _query_text(v) for k, v in request.items() if v is not None}
            )

        if shutil.which("curl") is None:
            raise RuntimeError("web_search: curl not on PATH.")
        proc = run_curl(
            url=url,
            headers=headers,
            data=data,
            timeout_seconds=timeout_seconds,
            report_status=True,
        )
        status = extract_http_status(proc.stderr)
        if status is not None and not 200 <= status < 300:
            retry_after = extract_retry_after(proc.stderr)
            raise RuntimeError(
                secrets.scrub(
                    _refused(name, status, retry_after, proc.stdout, scrub=secrets.scrub)
                )
            )
        if proc.returncode != 0:
            raise RuntimeError(
                secrets.scrub(
                    curl_failure_message(
                        source=f"web_search: {name}",
                        url=url,
                        returncode=proc.returncode,
                        stdout=proc.stdout,
                        stderr=proc.stderr,
                        secrets=[key],
                    )
                )
            )

        try:
            reply = _json.loads(proc.stdout)
        except _json.JSONDecodeError:
            reply = None
        found = engine.results(reply) if isinstance(reply, dict) else None
        if not isinstance(found, list):
            raise RuntimeError(f"web_search: {name}'s reply has no list of results in it.")
        value = [
            {
                "title": str(result.get("title") or ""),
                "url": result["url"],
                "text": str(engine.text(result) or ""),
                "date": _iso_date(result.get(engine.date)),
            }
            for result in found
            if isinstance(result, dict) and isinstance(result.get("url"), str)
        ]
        return ToolResult(
            value=secrets.scrub(value[: search.max_results]),
            raw=secrets.scrub(
                {
                    "engine": name,
                    "url": http_conventions.redact_request_url(url),
                    "reply": reply,
                }
            ),
            exit_code=proc.returncode,
        )

    def _searxng_address(self) -> str:
        return self.base_urls.get(SEARXNG) or os.environ.get("SEARXNG_URL", "").strip()

    def _address(self, name: str, params: Mapping[str, Any]) -> str:
        if name != SEARXNG:
            return self.base_urls.get(name) or str(ENGINES[name].base_url)
        given = _given(params, "base_url")
        if given is not None:
            return _server(given, "params['base_url']")
        address = self._searxng_address()
        if not address:
            raise RuntimeError(
                "web_search: searxng needs its server's address: SEARXNG_URL, "
                "runtime.plugins.web_search.searxng.base_url or params['base_url']."
            )
        return _server(address, "SEARXNG_URL")

    def check(
        self, params: Mapping[str, Any] | None = None, *, overlaid: bool = False
    ) -> CheckResult:
        """Whether the engine that a search with *params* would use is set up.
        Without *params*: the engine of a search that names none. *overlaid*:
        a ``params_json`` can still set any of them when the search runs."""
        written = params or {}
        missing = [] if shutil.which("curl") else ["binary:curl"]
        if overlaid or _is_filled_in_later(written.get("engine")):
            return CheckResult(
                ok=not missing, missing=missing, message="engine: the one it is given when it runs"
            )
        base_url = written.get("base_url")
        given = {
            name: value
            for name, value in written.items()
            if name in ("base_url", "query_param") or not _is_filled_in_later(value)
        }
        try:
            name = self.engine_for(given)
            message = _refusal(name, given)
            if message is None and name in KEYED_ENGINES and not _key(name):
                missing.append(f"env:{ENGINES[name].api_key_env}")
            elif message is None and name == SEARXNG:
                if not base_url and not self._searxng_address():
                    missing.append("env:SEARXNG_URL")
                elif not _is_filled_in_later(base_url):
                    self._address(name, given)
        except ValueError as exc:
            message = str(exc)
        if message is not None:
            return CheckResult(ok=False, missing=missing, message=message)
        about = f"engine: {name}"
        if given.get("base_url") and _given(given, "engine") is None:
            about = "engine: none, it asks the document's base_url"
        elif name == DUCKDUCKGO and self.engine is None and _given(given, "engine") is None:
            about += f" (instant answers only; {SET_UP_HINT})"
        return CheckResult(ok=not missing, missing=missing, message=about)


def _is_filled_in_later(value: Any) -> bool:
    """Whether a param, as written, only gets its value when the effect runs."""
    if isinstance(value, list):
        return any(_is_filled_in_later(item) for item in value)
    return isinstance(value, dict) or (isinstance(value, str) and "{{" in value)


def _names_an_address(params: Mapping[str, Any]) -> bool:
    """Whether a document without an ``engine`` says itself what to ask."""
    return bool(params.get("base_url") or params.get("query_param"))


def _key(name: str) -> str:
    return os.environ.get(ENGINES[name].api_key_env or "", "").strip()


def _refusal(name: str, params: Mapping[str, Any]) -> str | None:
    """Why engine *name* can't do what *params* ask, if it can't."""
    if name == DUCKDUCKGO:
        if _given(params, "engine") is None and _names_an_address(params):
            # Whatever is there: it gets `query_param` and `extra_params` only.
            return None
        for option in _COMMON_OPTIONS:
            if _given(params, option) is not None:
                return f"web_search: duckduckgo can't do {option!r}; {SET_UP_HINT}."
        return None
    if name in KEYED_ENGINES and params.get("base_url"):
        return (
            f"web_search: params['base_url'] can't say where {name} is, as its key would go "
            f"there; only runtime.plugins.web_search.{name}.base_url in your config can."
        )
    if params.get("query_param"):
        return f"web_search: params['query_param'] is for duckduckgo, not {name}."
    for option in ENGINES[name].cannot:
        if _given(params, option) is not None:
            return f"web_search: {name} can't do {option!r}."
    return None


def _refused(
    name: str, status: int, retry_after: str | None, body: str, *, scrub: Callable[[str], str]
) -> str:
    """The error for an answer that isn't a 2xx."""
    said = f"web_search: {name} answered HTTP {status}"
    if status < 400:
        return f"{said}, a redirect, which is never followed."
    if name == SEARXNG and status == 403:
        return (
            f"{said}. A SearXNG server only gives JSON when `json` is one of the "
            "`search: formats:` in its settings.yml."
        )
    if status == 429:
        said += " (too many requests"
        said += f"; retry after {retry_after})" if retry_after else ")"
    elif status in (401, 403) and ENGINES[name].api_key_env:
        said += f" (is the key in {ENGINES[name].api_key_env} right?)"
    excerpt = http_error_excerpt(body, scrub_secrets=scrub)
    if excerpt and not excerpt.startswith("<"):
        said += f": {http_conventions.scrub_embedded_urls(excerpt)}"
    return said


def make_plugin(cfg: Mapping[str, Any]) -> WebSearchPlugin:
    """Build the plugin from ``runtime.plugins.web_search``."""
    engine = cfg.get("engine") or None
    if engine is not None and engine not in ENGINE_NAMES:
        raise ValueError(
            f"runtime.plugins.web_search.engine must be one of {', '.join(ENGINE_NAMES)}, "
            f"got {engine!r}."
        )
    base_urls: dict[str, str] = {}
    for name in ENGINES:
        block = cfg.get(name)
        if block is None:
            continue
        setting = f"runtime.plugins.web_search.{name}"
        if not isinstance(block, dict):
            raise ValueError(f"{setting} must be a mapping.")
        if block.get("base_url"):
            base_urls[name] = _server(block["base_url"], f"{setting}.base_url")
    return WebSearchPlugin(engine=engine, base_urls=base_urls)
