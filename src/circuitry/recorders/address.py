"""The addresses that recorders write to, which can have a login in them.

An address is read here before a library gets it, as the message of a library can
have all of it in it, or a part of a password. What is raised here never has.
"""

from __future__ import annotations

import re
from collections.abc import Iterator
from dataclasses import dataclass
from urllib.parse import parse_qsl, quote, unquote

from .. import http_conventions
from .kinds import Setting

_SCHEME = re.compile(r"([a-zA-Z][a-zA-Z0-9+.-]*)://")
#: The names of a text in pairs, and of a query, whose values are secret.
_SECRET_NAME = re.compile(
    r".*pass(word|wd|phrase)?|pwd|.*key|.*secret|.*signature|.*token|sig|.*authorization|.*cookie|.*credentials?",
    re.IGNORECASE,
)
#: Names of more than one part, as Kafka has them: ``ssl.key.pem``, ``sasl.jaas.config``.
_SECRET_NAME_IN_PARTS = re.compile(r".*key[. _]pem|.*(jaas|oauthbearer)[. _]config", re.IGNORECASE)
#: ``host=db password='a b'``, as Postgres has it.
_PAIR_WITH_SPACES = re.compile(r"""\s*(\w+)\s*=\s*('(?:[^'\\]|\\.)*'|(?:[^\s\\]|\\.)*)(?:\s+|$)""")
#: ``Server=db;PWD={a;b}``, as ODBC and Azure have it.
_PAIR_WITH_SEMICOLONS = re.compile(r"\s*([^=;{}]+?)\s*=\s*(\{(?:[^}]|\}\})*\}|[^;]*?)\s*(?:;+\s*|$)")

#: Schemes whose address is a place on this computer, without a server.
_WITHOUT_SERVER = frozenset({"mem", "memory", "file", "surrealkv", "rocksdb", "unix", "postgres", "postgresql"})

IN_A_LOGIN = (
    "In a user name or a password, `@` is written as %40, `:` as %3A, `/` as %2F, "
    "`#` as %23, `?` as %3F and `%` as %25."
)


@dataclass(frozen=True)
class Address:
    """The parts of an address that is a URL, as they are meant: without ``%40``."""

    scheme: str
    user: str
    password: str
    #: Host and port, as they are written; more than one with commas between them.
    places: str
    #: What is behind the places, as it is written: path, query and fragment.
    rest: str

    @property
    def host(self) -> str:
        return self._first[0]

    @property
    def port(self) -> int | None:
        return self._first[1]

    @property
    def _first(self) -> tuple[str, int | None]:
        return _host_and_port(self.places.split(",")[0])

    @property
    def path(self) -> str:
        """Without the ``/`` at its ends."""
        return unquote(re.split("[?#]", self.rest, maxsplit=1)[0].strip("/"))

    @property
    def login(self) -> str:
        """The user and the password as they have to stand in a URL."""
        if not (self.user or self.password):
            return ""
        password = f":{quote(self.password, safe='')}" if self.password else ""
        return f"{quote(self.user, safe='')}{password}@"

    def text(self, *, scheme: str = "") -> str:
        return f"{scheme or self.scheme}://{self.login}{self.places}{self.rest}"


def _host_and_port(place: str) -> tuple[str, int | None]:
    """Raises ``ValueError`` for a port that is no number."""
    found = re.fullmatch(r"(\[[^\]]*\]|[^:\[\]]*)(?::(\d*))?", place)
    if found is None:
        raise ValueError("no host and port")
    port = int(found[2]) if found[2] else None
    if port is not None and not 0 < port < 65536:
        raise ValueError("no port")
    return found[1].strip("[]"), port


def read_address(setting: Setting, text: str) -> Address | None:
    """*text* in its parts, or ``None`` where it is one in pairs. Raises ``ValueError``
    for one that can't be read, and never has it in the message."""
    wanted = f"can't be read as an address. Write it like `{setting.example}`."
    text = text.strip()
    begins = _SCHEME.match(text)
    if begins is None and setting.in_pairs and not setting.schemes:
        if pairs_in(text):
            return None
        raise ValueError(wanted)
    if begins is None and setting.in_pairs and pairs_in(text):
        return None
    if begins is None and not setting.is_bare:
        raise ValueError(wanted)
    scheme = begins[1].lower() if begins else setting.schemes[0] if setting.schemes else ""
    if begins and scheme not in setting.schemes:
        raise ValueError(wanted)
    after = text[begins.end() :] if begins else text
    server, rest = _server_and_rest(after)
    login, at, places = server.rpartition("@")
    user, _, password = login.partition(":")
    if not at and "@" in rest.partition("?")[0]:
        # A password with a `/` or a `#` in it: what comes before would be the server.
        raise ValueError(f"{wanted} {IN_A_LOGIN}")
    try:
        hosts = [_host_and_port(place)[0] for place in places.split(",")]
    except ValueError:
        raise ValueError(f"{wanted} {IN_A_LOGIN if password or ':' in places else ''}".strip()) from None
    if not all(hosts) and scheme not in _WITHOUT_SERVER:
        raise ValueError(wanted)
    return Address(scheme, unquote(user), unquote(password), places, rest)


def _server_and_rest(text: str) -> tuple[str, str]:
    end = re.search("[/?#]", text)
    return (text[: end.start()], text[end.start() :]) if end else (text, "")


def pairs_in(text: str) -> list[tuple[str, str]]:
    """The names and values of a text in pairs, or nothing where it isn't one."""
    pair = _PAIR_WITH_SEMICOLONS if re.search(r";\s*[\w ]+=|;\s*$", text) else _PAIR_WITH_SPACES
    found, at = [], 0
    while at < len(text):
        match = pair.match(text, at)
        if match is None:
            return []
        found.append((match[1], match[2]))
        at = match.end()
    return found


def is_secret_name(name: str) -> bool:
    """Whether the value with this *name* is a password or a key."""
    last = re.split(r"[. _]", name)[-1]
    return bool(_SECRET_NAME.fullmatch(last) or _SECRET_NAME_IN_PARTS.fullmatch(name))


def has_password(text: str) -> bool:
    """Whether the address *text* has a password in it, or a key."""
    return any(True for _ in _passwords(text))


def has_login(text: str) -> bool:
    """Whether the address *text* says who logs in: a user, a password or a token."""
    begins = _SCHEME.match(text)
    return "@" in _server_and_rest(text[begins.end() :] if begins else text)[0]


def may_have_secret(text: str) -> bool:
    """Whether *text* is an address that has, or could have, something in it that nobody may
    see. A token can stand there without a ``:`` (``nats://token@host``), as a user does."""
    return "@" in text or has_password(text) or without_login(text) != text


def is_no_name(text: str) -> bool:
    """Whether *text*, which should be the name of a recorder, is an address or a setting."""
    return any(sign in text for sign in ("://", "@", "="))


def as_name(text: str) -> str:
    """*text*, which should be the name of a recorder, for a message and the state of a run."""
    return "?" if is_no_name(text) else text


def looks_like_a_key(text: str) -> bool:
    """Whether a part of *text* is long, with letters and digits, as no kind and no setting of
    a recorder is called."""
    return any(
        len(part) >= 16 and re.search("[0-9]", part) and re.search("[A-Za-z]", part)
        for part in re.split(r"[^A-Za-z0-9]+", text)
    )


def _passwords(text: str) -> Iterator[str]:
    begins = _SCHEME.match(text)
    if begins is None and "=" in text:
        found = pairs_in(text)
        yield from (value for name, value in found if value and is_secret_name(name))
        return
    server, rest = _server_and_rest(text[begins.end() :] if begins else text)
    login, _, _ = server.rpartition("@")
    password = login.partition(":")[2]
    if password:
        yield password
    query = rest.partition("?")[2].partition("#")[0]
    yield from (value for name, value in parse_qsl(query) if value and is_secret_name(name))


def without_login(text: str, marker: str = "***") -> str:
    """The address *text* as anybody may see it, with *marker* where something was."""
    if _SCHEME.match(text) is None and "=" in text:
        return marker
    shown = http_conventions.redact_url(text, marker)
    # A key under a name that only recorders know (`sig`), or an `@` that ends no login.
    is_left = has_password(shown.replace(marker, "")) or ("@" in text and shown == text and marker not in text)
    return marker if is_left else shown


def secrets_in(text: str) -> Iterator[tuple[str, str]]:
    """Each text that must not be seen of the address *text*, and what to show in its place."""
    shown = without_login(text)
    if shown != text:
        yield text, shown
    begins = _SCHEME.match(text)
    server = _server_and_rest(text[begins.end() :])[0] if begins else ""
    login = server.rpartition("@")[0]
    for secret in [*([login] if login else []), *_passwords(text)]:
        plain = unquote(secret)
        # (ODBC writes a `}` twice.)
        for written in {secret, plain, quote(plain, safe=""), plain.replace("}", "}}"), secret.strip("'{}")}:
            if written:
                yield written, "***"
