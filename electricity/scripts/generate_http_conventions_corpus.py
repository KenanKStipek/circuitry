#!/usr/bin/env python3
"""A differential corpus for `circuitry.http_conventions` (issue #778):
the proxy rule (including `no_proxy`'s exact-IP and
`host:port` matching), strict port parsing, the http(s)-only
scheme check, userinfo/credential redaction, and RFC 9110 `Retry-After`
parsing -- Circuitry's own conventions now, never urllib's or curl's,
so this corpus runs cof's own functions directly and lets electricity
replay the result, rather than comparing either engine against a
third-party reference.

Must be run with Python 3.11 (`actions/setup-python`
3.11 in CI, per every other `generate_*.py`). Usage:

    python3 generate_http_conventions_corpus.py [--check]
"""

from __future__ import annotations

import json
import math
import sys
from datetime import datetime, timezone
from pathlib import Path
from typing import Any

REPO_ROOT = Path(__file__).resolve().parent.parent.parent
sys.path.insert(0, str(REPO_ROOT / "src"))

from circuitry import http_conventions  # noqa: E402
from circuitry.adapters._retry import parse_retry_after_seconds  # noqa: E402

OUTPUT = (
    Path(__file__).resolve().parent.parent
    / "crates"
    / "electricity-tools"
    / "tests"
    / "golden"
    / "http_conventions_corpus.json"
)


# ---------------------------------------------------------------------
# 1. `check_url` -- scheme detection, then strict ports.
# ---------------------------------------------------------------------


def _scheme_detection_cases() -> list[dict[str, Any]]:
    urls = [
        "http://example.com/x",
        "https://example.com/x",
        "not a url",
        ":::",
        "javascript:alert(1)",
        "//example.com/x",
        "127.0.0.1:8080/x",
        "ftp://example.com/x",
        "FTP://example.com/x",
        "HTTP://EXAMPLE.COM/x",
        "http://user:pass@example.com/x",
        "http://host\0/x",
        "http://ho st/x",
        "http://host\t/x",
        "http://host\n/x",
        "http://host/\x7fx",
        # A refused scheme with a password hidden behind the
        # authority's own boundary (issue #778): the refusal must
        # never echo it.
        "ftp://user:pa/ss@host/x",
        "ftp://user:pa?ss@host/x",
        "ftp://user:pa#ss@host/x",
        # A control character or whitespace, with the same hidden
        # password (issue #778): checked before the scheme, but the
        # refusal must still never echo it.
        "http://user:pa/ss@host\0/x",
        "http://user:pa?ss@host\t/x",
        "http://user:pa#ss@host\n/x",
    ]
    cases = []
    for url in urls:
        try:
            http_conventions.check_url(url)
            error = None
        except ValueError as exc:
            error = str(exc)
        cases.append({"url": url, "error": error})
    return cases


# ---------------------------------------------------------------------
# 2. `check_strict_port`.
# ---------------------------------------------------------------------


def _strict_port_cases() -> list[dict[str, Any]]:
    urls = [
        "http://host/x",
        "http://host:80/x",
        "http://host:1/x",
        "http://host:65535/x",
        "http://host:/x",
        "http://[::1]/x",
        "http://[::1]:8080/x",
        "http://[::1]x/x",
        "http://host:0/x",
        "http://host:65536/x",
        "http://host:+9/x",
        "http://host:0_9/x",
        "http://host: 9/x",
        "http://user:p@ss@host:99999/x",
        "http://host:80#x",
        # A password hidden behind the authority's own boundary (issue
        # #778): the "port" is really a credential fragment, never
        # echoed in the refusal.
        "https://user:pa/ss@api.example.com/v1",
        "https://user:pa?ss@api.example.com/v1",
        "https://user:pa#ss@api.example.com/v1",
        # The same hidden password, but behind an authority that
        # already has userinfo of its own -- an email address used as
        # a username (issue #778). The refusal must still never echo
        # it, even though the netloc itself already contains an `@`.
        "https://me@corp.com:pa/ss@api.example.com/v1",
    ]
    cases = []
    for url in urls:
        try:
            http_conventions.check_strict_port(url)
            error = None
        except ValueError as exc:
            error = str(exc)
        cases.append({"url": url, "error": error})
    return cases


# ---------------------------------------------------------------------
# 3. Userinfo/credential redaction -- `redact_request_url`, the one
#    function every refusal/warning/event/state/hint/`host:` text that
#    names a request URL on either engine uses (issue #778).
# ---------------------------------------------------------------------


def _redaction_cases() -> list[dict[str, Any]]:
    urls = [
        "http://user:pass@host/x",
        "http://host/x",
        "socks5://alice:p@ss@proxy:1080/x",
        "https://user:s3cr3t@host/x?api_key=sk-test",
        "https://host/x?api_key=sk-test&q=widgets",
        "https://host/x",
        # Hostile passwords (issue #778): a control character or
        # whitespace inside one must still be redacted in full.
        "http://alice:pa ss@host:1234/x",
        "http://alice:pa\rss@host:1234/x",
        "http://alice:pa:ss@host:1234/x",
        # A credential-like query key behind an `@` that follows the
        # authority (issue #778): the cut to the last `@` runs on the
        # value's original text, before the query is masked, so it
        # still finds the query string's own `@` at its original
        # position.
        "https://alice:longsecret/x@api.example.com/v1?api_key=sk",
        # The same shape, but the text before the `@` IS a valid port:
        # `http://user:12/34@host` (a password containing a `/` whose
        # first part happens to be all digits) must still be cut in
        # full, so a port-shaped `:` suffix is never special-cased,
        # and `http://localhost:8080/@alice` is cut too.
        "https://alice:443/x@api.example.com/v1?api_key=sk",
        "http://localhost:8080/@alice",
        "http://user:12/34@host",
        # A URL with no `scheme://` prefix at all (issue #778): the
        # same shape as a schemeless proxy value, which
        # `redact_proxy_value` already handles -- the whole value is
        # searched for the LAST `@`, same as it would be.
        "alice:pw@host/x",
        "alice:pw@localhost:11434",
        # The same shape, but with a literal `://` elsewhere in the
        # value (issue #778): the parsed `netloc` is still empty, so
        # the whole value must still be cut at the LAST `@`, not just
        # left alone because `"://" in url` is true.
        "alice:pw@host/x?next=http://y",
        "alice:p://w@host/x",
        # A schemeless value with an `@` and no `:` at all -- a bare
        # token used as a username is itself a credential once *url*
        # is already known to be a request URL, not just the
        # `user:pass@host` shape.
        "mytoken@host.example.test/api",
        # The authority's own userinfo is cut first, whether or not
        # another `@` also appears later in the value: a
        # scoped-package-style path here.
        "https://npmTOKEN123@registry.example.test/@acme/widget",
        # The query key is matched percent-decoded ("token"); only the
        # raw value text is replaced.
        "https://host/x?tok%65n=secretvalue123",
        # The query key is matched percent-decoded even when the
        # decode is lossy, like `urllib.parse.unquote`'s own default:
        # an invalid trailing byte decodes to U+FFFD, and the result
        # still contains "token".
        "https://h/?tok%65n%ff=secretvalue456",
        # Python's `re.IGNORECASE` folds the Kelvin sign (U+212A) to
        # "k", matching "key" against a decoded key of "Key".
        "https://h/?%E2%84%AAey=secretvaluekelvin",
        # The ":" search for a later "@" runs from the start of the
        # ORIGINAL authority, userinfo included, not just the host: a
        # password containing an "@" of its own ("alice:p@ss") must
        # still be found, or its own tail (past the authority's own
        # cut) survives uncut.
        "http://alice:p@ss/word@proxy:3128",
        "http://alice:p@ss?word@proxy:3128",
        "http://alice:p@ss#word@proxy:3128",
        # The over-redaction this causes when the authority already
        # has its own userinfo is accepted.
        "http://u:p@host/@alice",
        # A credential-free URL keeps a literal `+` untouched: neither
        # engine decodes it (`+` for a space is a form-encoding
        # convention, not a URL one), so the byte-for-byte promise
        # holds for it too.
        "https://host/a+b?q=c+d",
    ]
    return [{"url": url, "redacted": http_conventions.redact_request_url(url)} for url in urls]


def _of(settings: list[str]) -> list[str]:
    return list(http_conventions.addresses_in(settings))


def _hide_cases() -> list[dict[str, Any]]:
    """`hide_addresses`: what a text repeats of an address that somebody
    isn't to know, in the text itself or known otherwise."""
    gateway = ["https://acme-prod.gw.test:8443/K3YK3YK3Y1/v1/", "http://localhost", "ws://u:s3cret-pw@[fe80::5]/b"]
    cases: list[tuple[str, list[str]]] = [
        ("url=http://h:9/K3Y/v1/chat: Unexpected endpoint. (POST /K3Y/v1/chat), /k3y/V1/CHAT, /K3Y/v1/chats", []),
        ("Unexpected endpoint (POST /K3YK3YK3Y1/v1/messages?x=1)", gateway),
        ("invalid key k3yk3yk3y1 for ACME-PROD at acme-prod.gw.test. or x.acme-prod.gw.test, not acme", gateway),
        ("no localhost here, my-localhost, localhost.; /v1 /v10 a/v1b and s3cret-pw xs3cret-pwx", gateway),
        ("url=https://h/openai/deployments/gpt-4.1-mini/chat?api-version=2024-10-21&key=AIzaSyA1: gpt-4.1-mini AIzaSyA1 2024-10-21 deployments", []),
        ("Connect call failed ('127.0.0.1', 9), ('::1', 9, 0, 0); 10.0.0.5:8000. from FE80::1%en0, [2001:db8::1]:80", []),
        ("Your IP: 203.0.113.7. at 12:30:45, v1.2.3, 1.2.3.4.5, 01.2.3.4, 256.1.1.1, std::string, x::y, :: a::b ::ffff:1.2.3.4", []),
        ("größe 1.2.3.4ö ö1.2.3.4 K3YK3YK3Y1ö", gateway),
        ("nothing", ["http://", "://", "x", "http://?", "http://@/"]),
        # An answer that is cut, or says it in the other of the two spellings.
        ("not found: /K3YK3YK3", gateway),
        ("K3YK3YK and K3YK3YK3 and k3yk3yk3y1k3yk3yk3 and K3YK3YK3ö", gateway),
        ("no aGVsbG8+S2V5WQ==, aGVsbG8%2BS2V5WQ%3D%3D, /größe/x or /gr%C3%B6%C3%9Fe/x", ["http://h/aGVsbG8%2BS2V5WQ%3D%3D/v1", "http://h/gr%C3%B6%C3%9Fe/x", "http://h/%zz%+4%C3%"]),
        ("no /K3YK3YK3%2BREST, /k3yk3yk3%2brest/x, /gr%C3%B6%C3%9FeK3Y1 or /größeK3Y1", ["http://h/K3YK3YK3+REST/v1", "http://h/größeK3Y1"]),
        # Two that begin alike: the longer one doesn't take that from the other.
        ("no key sk-proj-MINE4242", ["https://a.test/SECRET_4/v1", "https://b.test/sk-proj-MINE4242/v1"]),
        ("unknown key acme-prod-K3Y42", ["https://acme-prod-gateway.test/acme-prod-K3Y42/v1"]),
        ("no /K3YK3YK3+REST0123 here", ["http://a.test/K3YK3YK3", "http://b.test/K3YK3YK3+REST0123"]),
        ("abcabcabcabcabcabcabc1", ["http://a.test/abcabcabcabcabcabc1"]),
        # A plain word isn't taken out of a sentence.
        ("ollama request failed url=http://ollama:9/x: no route to ollama or Ollama", ["postgres://u:p@db/app"]),
        ("the db on LOCALHOST and db1 at db.test", ["postgres://u:p@db/x", "http://localhost", "http://db1", "http://db.test"]),
        # A host and a port, without a scheme.
        ("no proxy.corp.test, proxy2.corp.test, 12:30, a:b or c.test here", _of(["proxy.corp.test:3128", "u:p@proxy2.corp.test:80/", "12:30", "a:b", "c.test:123456", "c.test", "x c.test:80"])),
        ("gw.corp.test:11434", []),
        ("", gateway),
    ]
    return [
        {"text": text, "known": known, "hidden": http_conventions.hide_addresses(text, known)}
        for text, known in cases
    ]


def _scrub_cases() -> list[dict[str, Any]]:
    """`scrub_embedded_urls`: every `scheme://...` URL found anywhere
    inside a larger piece of text, redacted in place. `hide_addresses`:
    the same ones, gone.
    """
    texts = [
        # U+001F ends an embedded URL (`_EMBEDDED_URL_BOUNDARY`, what
        # `_EMBEDDED_URL_RE` uses, matches it; Rust's own
        # `char::is_whitespace` does not) -- before the authority cut
        # ever runs, never because of it, so the `:c@d` past it is
        # never even recognized as part of a URL, let alone cut for a
        # credential.
        "bad url http://h/a\x1fb:c@d",
        "cannot connect to ws://alice:hiddencredentialvalue@host:8000/rpc (ConnectionRefusedError)",
        "no url here at all",
        "openai request failed (curl exit 7) model='m' url=https://gw.test/K3Y/v1: curl: (7) no",
        "('https://a/b'), <http://c/d>; see ftp://e/f., x://y",
        "://a a:// é://b é-http://größe/ü... https://",
        "url=http://gw.test/K3Y: curl: (6) Could not resolve host: gw.test",
        "http://u:p@GW.test:8000: no (GW.TEST) or gw.test. but my-gw.test, gw.test.org, gw.testy, x.gw.test",
        "ws://[::1]:9/x and http://größe?q: port 9 on ::1, fe80::1, größe, größer",
        "http://a http://a.b file:///a a a.b b http://, http://. http://aa aaa aa",
        "",
    ]
    return [
        {
            "text": text,
            "scrubbed": http_conventions.scrub_embedded_urls(text),
            "hidden": http_conventions.hide_addresses(text),
        }
        for text in texts
    ]


def _proxy_redaction_cases() -> list[dict[str, Any]]:
    values = [
        "http://alice:pass@proxy:3128",
        "proxy.corp:3128",
        # Hostile passwords: a proxy value has no meaningful path, so
        # none of these end its authority early -- the whole value,
        # after its scheme (or from the start, with none), is
        # searched for the LAST `@`, whether or not a `:` precedes it.
        "http://alice:pa/ss@proxy:3128",
        "http://alice:pa?ss@proxy:3128",
        "http://alice:pa#ss@proxy:3128",
        "http://alice:pa ss@proxy:3128",
        "http://alice:pa\rss@proxy:3128",
        "http://alice:pa@ss@proxy:3128",
        "http://alice:pa:ss@proxy:3128",
        "alice:s3cret@proxy:3128 ",
        # A credential with no `:` at all, hidden behind a `/`, `?` or
        # `#`: still the whole authority, not just a password.
        "http://abc/def@proxy:3128",
        "http://abc/def@proxy:3128?q=1",
        "http://abc/def@proxy:3128#frag",
        "socks5://abc/def@proxy:1080",
        "abc/def@proxy:3128",
    ]
    return [
        {"value": value, "redacted": http_conventions.redact_proxy_value(value)}
        for value in values
    ]


# ---------------------------------------------------------------------
# 4. `resolve_proxy`, including `no_proxy`'s exact-IP and
#    `host:port` matching (issue #778).
# ---------------------------------------------------------------------


def _proxy_cases() -> list[dict[str, Any]]:
    cases: list[dict[str, Any]] = []

    def add(
        env: dict[str, str],
        scheme: str,
        host: str,
        port: int | None = None,
    ) -> None:
        try:
            result: dict[str, Any] = {"ok": http_conventions.resolve_proxy(
                scheme, host, env, port=port
            )}
        except ValueError as exc:
            result = {"error": str(exc)}
        cases.append(
            {
                "env": sorted(env.items()),
                "scheme": scheme,
                "host": host,
                "port": port,
                "result": result,
            }
        )

    add({"http_proxy": "http://p:1"}, "http", "example.com")
    add({"HTTP_PROXY": "http://p:1"}, "http", "example.com")
    add({"http_proxy": "http://lower:2", "HTTP_PROXY": "http://upper:1"}, "http", "example.com")
    add({"https_proxy": "http://p:1"}, "https", "example.com")
    add({"HTTPS_PROXY": "http://p:1"}, "https", "example.com")
    add({"all_proxy": "http://p:1"}, "http", "example.com")
    add({"ALL_PROXY": "http://p:1"}, "https", "example.com")
    add({"http_proxy": "proxy.corp:3128"}, "http", "example.com")
    add({"http_proxy": "proxy.corp"}, "http", "example.com")
    add({"http_proxy": "http://user:pass@proxy.corp:3128"}, "http", "example.com")
    add({"http_proxy": "http://user@proxy.corp:3128"}, "http", "example.com")
    add({"http_proxy": "http://p:1", "no_proxy": "*"}, "http", "example.com")
    add({"http_proxy": "http://p:1", "no_proxy": "example.com"}, "http", "example.com")
    add({"http_proxy": "http://p:1", "no_proxy": "example.com"}, "http", "api.example.com")
    add({"http_proxy": "http://p:1", "no_proxy": ".example.com"}, "http", "api.example.com")
    add({"http_proxy": "http://p:1", "no_proxy": "example.com"}, "http", "notexample.com")
    add({"http_proxy": "http://p:1", "no_proxy": "0.0.1"}, "http", "127.0.0.1")
    add({"http_proxy": "http://p:1", "no_proxy": "0.0.1"}, "http", "0.0.1")
    add(
        {"http_proxy": "http://p:1", "no_proxy": "example.com:8080"},
        "http",
        "example.com",
        8080,
    )
    add(
        {"http_proxy": "http://p:1", "no_proxy": "example.com:8080"},
        "http",
        "example.com",
        80,
    )
    add(
        {"http_proxy": "http://p:1", "no_proxy": "example.com:8080"},
        "http",
        "example.com",
        None,
    )
    # A `host:port` entry matches a URL's implicit default port too
    # (issue #778): `example.com:443` matches a portless
    # `https://example.com/`.
    add(
        {"https_proxy": "http://p:1", "no_proxy": "example.com:443"},
        "https",
        "example.com",
        None,
    )
    add(
        {"https_proxy": "http://p:1", "no_proxy": "example.com:443"},
        "https",
        "example.com",
        8443,
    )
    # A non-ASCII decimal digit in the entry's port text is never a
    # match (issue #778).
    add({"http_proxy": "http://p:1", "no_proxy": "example.com:²"}, "http", "example.com")
    add({"http_proxy": "socks5://host:1080"}, "http", "example.com")
    add({"http_proxy": "http://host:99999"}, "http", "example.com")
    add({}, "http", "example.com")
    # The authority ends at the first `/`, `?` or `#` (issue #778), so
    # these are refused -- an `@` follows it -- never a port-parsing
    # failure, and never a `/`-bounded value silently accepted either.
    add({"http_proxy": "http://alice:pa/ss@proxy:3128"}, "http", "example.com")
    add({"http_proxy": "http://alice:pa?ss@proxy:3128"}, "http", "example.com")
    add({"http_proxy": "http://alice:pa#ss@proxy:3128"}, "http", "example.com")
    # A common form (issue #778): a trailing `/` after an explicit
    # port still works, and a portless value still gets this module's
    # own default (80), never curl's historic SOCKS default (1080).
    add({"http_proxy": "http://proxy.corp:3128/"}, "http", "example.com")
    add({"http_proxy": "http://proxy.corp/"}, "http", "example.com")
    add({"http_proxy": "http://alice:pa:ss@proxy:3128"}, "http", "example.com")
    # A proxy value with a control character or whitespace is refused
    # with the shared text, same as a request URL (issue #778).
    add({"http_proxy": "http://alice:pa ss@proxy:3128"}, "http", "example.com")
    add({"http_proxy": "http://alice:pa\rss@proxy:3128"}, "http", "example.com")
    add({"http_proxy": "alice:s3cret@proxy:3128 "}, "http", "example.com")
    return cases


# ---------------------------------------------------------------------
# 5. `Retry-After`, RFC 9110 section 10.2.3, a fixed `now`.
# ---------------------------------------------------------------------

def _retry_after_cases() -> list[dict[str, Any]]:
    now = datetime(2026, 1, 1, 0, 0, 0, tzinfo=timezone.utc)
    values = [
        "120",
        "0",
        "-30",
        "+30",
        "1.5",
        "inf",
        "Infinity",
        "nan",
        "1_000",
        "1 2",
        "",
        "not a date or a number",
        "1" * 400,
        "Sun, 06 Nov 1994 08:49:37 GMT",
        "Sun, 06 Nov 1994 08:49:37",
        "Sunday, 06-Nov-94 08:49:37 GMT",
        "Sunday, 06-Nov-94 08:49:37 UTC",
        "Sun Nov  6 08:49:37 1994",
        "Mon, 01 Jan 2024 00:00:00 GMT",
        # Lenient forms `email.utils.parsedate_to_datetime` (and, before
        # this fix, `chrono::DateTime::parse_from_rfc2822` on the Rust
        # side) would accept, but RFC 9110's own exact grammar does not
        # (issue #778).
        "Sun, 06 Nov 1994 08:49:37 +0000",
        "06 Nov 1994 08:49:37 GMT",
        "Sun, 6 Nov 1994 08:49:37 GMT",
        "Sun, 06 Nov 94 08:49:37 GMT",
        "Sun, 06 Nov 1994 08:49:37 EST",
        "Sun Nov 6 08:49:37 1994",
        "Mon, 06-Nov-94 08:49:37 GMT",
    ]
    cases = []
    for value in values:
        seconds = parse_retry_after_seconds(value, now=now)
        # `json.dumps` happily (non-standardly) emits a bare `Infinity`
        # token for `float("inf")`, which `serde_json` refuses to parse
        # -- a string sentinel travels through strict JSON instead.
        if seconds is not None and math.isinf(seconds):
            seconds = "inf"
        cases.append({"now": now.isoformat(), "value": value, "seconds": seconds})
    return cases


def build_corpus() -> dict[str, Any]:
    return {
        "scheme_detection_cases": _scheme_detection_cases(),
        "strict_port_cases": _strict_port_cases(),
        "redaction_cases": _redaction_cases(),
        "scrub_cases": _scrub_cases(),
        "hide_cases": _hide_cases(),
        "address_cases": [
            {"text": text, "addresses": list(http_conventions.addresses_in(text))}
            for text in ("", "a", "a:1", "1:1", "a.b-c:80/", "a:80//", "u:p@h:1", "u@h", "é:1", "h:123456", "h:", ":1", " h:1", "http://h:1", "x http://h, ws://i/j", "h:1\n")
        ],
        "proxy_redaction_cases": _proxy_redaction_cases(),
        "proxy_cases": _proxy_cases(),
        "retry_after_cases": _retry_after_cases(),
    }


def main() -> int:
    data = (json.dumps(build_corpus(), indent=2, ensure_ascii=False) + "\n").encode("utf-8")
    OUTPUT.parent.mkdir(parents=True, exist_ok=True)
    if "--check" in sys.argv[1:]:
        current = OUTPUT.read_bytes() if OUTPUT.exists() else b""
        if current != data:
            print(f"{OUTPUT} is stale; run without --check to regenerate", file=sys.stderr)
            return 1
        return 0
    OUTPUT.write_bytes(data)
    print(f"wrote corpus to {OUTPUT}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
