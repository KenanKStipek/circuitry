"""What one kind of database is for the tool ``sql``: a :class:`Kind`.

A further kind is a module here with its ``KIND``, and an entry in ``KINDS``
(``plugins/sql/__init__.py``). The table of parameters, the checks, the
documentation of the tool and the tests of every kind take it from there.
"""

from __future__ import annotations

import importlib
import importlib.util
import os
import socket
import sys
from abc import ABC, abstractmethod
from collections.abc import Mapping
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any, ClassVar
from urllib.parse import parse_qsl, unquote, urlsplit

from ...preflight import CheckResult
from ...python_libraries import how_to_add
from .job import ASKING_WORDS, Failure, Job, Session, failure_of, refusal_of
from .statement import Dialect, Statement


@dataclass(frozen=True)
class Place:
    """Where the database of a step is, with what the settings say of its kind."""

    settings: Mapping[str, Any] = field(default_factory=dict)
    path: Path | None = None
    #: The name of the environment variable with the address, where the step
    #: names one: a second database, so the settings don't say where it is.
    variable: str | None = None

    def address(self, default_variable: str) -> str:
        """What the environment has as its address; empty if it has none."""
        return (os.environ.get(self.variable or default_variable) or "").strip()

    def setting(self, name: str) -> Any:
        """A setting that says where the database is, which goes for the first one."""
        return None if self.variable else self.settings.get(name)


class Kind(ABC):
    name: ClassVar[str]
    #: What it is for people: "Postgres, and CockroachDB".
    title: ClassVar[str]
    dialect: ClassVar[Dialect]
    #: The driver: what Python imports, and its package on PyPI. Empty without one.
    module: ClassVar[str] = ""
    package: ClassVar[str] = ""
    #: Its database is a file, which ``path`` names, and not a server.
    is_file: ClassVar[bool] = False
    needs_path: ClassVar[bool] = False
    #: The environment variables with its address, the one that a step can name
    #: another for first.
    variables: ClassVar[tuple[str, ...]] = ()
    #: What ``runtime.plugins.sql.<kind>`` can have, with what each one does.
    settings: ClassVar[Mapping[str, str]] = {}
    #: The modes, and ``read_only``, that it can't do, each with a sentence.
    cannot: ClassVar[Mapping[str, str]] = {}
    asking_words: ClassVar[tuple[str, ...]] = ASKING_WORDS
    #: What its SQL can do beside asking the database, of ``plugins.capabilities``,
    #: and the same where the step only reads.
    needs: ClassVar[frozenset[str]] = frozenset({"network"})
    needs_to_read: ClassVar[frozenset[str]] = frozenset({"network"})

    def driver(self) -> Any:
        if not self.module:
            return None
        try:
            return importlib.import_module(self.module)
        except ImportError as exc:
            raise RuntimeError(f"sql: {self._install_hint()}") from exc

    def _install_hint(self) -> str:
        return f"kind {self.name} needs a driver. {how_to_add(self.package)}"

    def is_installed(self) -> bool:
        if not self.module or sys.modules.get(self.module) is not None:
            return True
        try:
            return importlib.util.find_spec(self.module) is not None
        except (ImportError, ValueError):
            return False

    def refusal(self, statement: Statement, mode: str, *, read_only: bool) -> str | None:
        """Why *statement* is never sent, whatever the database would say to it."""
        return refusal_of(
            statement,
            mode,
            read_only=read_only,
            asking_words=self.asking_words,
            has_transactions="transaction" not in self.cannot,
        ) or (self.refusal_to_read(statement) if read_only else None)

    def refusal_to_read(self, statement: Statement) -> str | None:
        """The same with ``read_only``, for what begins with a word that asks."""
        del statement
        return None

    @abstractmethod
    def connect(self, place: Place, job: Job) -> Session: ...

    def failure(self, exc: BaseException) -> Failure:
        return failure_of(exc)

    def check(self, place: Place) -> CheckResult:
        """Whether a step can use it here."""
        if self.is_installed():
            return CheckResult(ok=True)
        return CheckResult(
            ok=False,
            missing=[f"library:{self.module}"],
            message=self._install_hint(),
        )


def file_to_open(path: Path, job: Job) -> bool:
    """Whether the step makes the file at *path*, which isn't there yet. Raises for
    one that can't be opened, as a driver would make it, or say less."""
    if path.is_dir():
        raise ValueError(f"{path} is a folder, not a database")
    if path.exists():
        return False
    if job.mode == "query" or job.read_only:
        raise FileNotFoundError(f"there is no file {path}")
    folder = path.absolute().parent
    if not folder.is_dir():
        raise FileNotFoundError(f"there is no folder {folder} to make {path.name} in")
    return True


@dataclass(frozen=True)
class Address:
    """Where a server is, and who logs in there."""

    host: str
    port: int
    user: str | None = None
    password: str | None = None
    database: str | None = None
    #: The scheme of a URL, and what stands after its ``?``.
    scheme: str = ""
    options: Mapping[str, str] = field(default_factory=dict)

    @property
    def is_this_computer(self) -> bool:
        return is_this_computer(self.host)


def is_this_computer(host: str) -> bool:
    host = host.strip("[]").lower()
    return host in ("", "localhost", "::1") or host.startswith(("127.", "/"))


def host_reachable(host: str, port: int, *, timeout: float = 2.0) -> bool:
    try:
        with socket.create_connection((host, port), timeout=timeout):
            return True
    except Exception:
        return False


class ServerKind(Kind):
    """One whose address the environment has: a URL, or a variable for each part
    (``MYSQL_HOST``, ``MYSQL_PORT``, ...)."""

    default_port: ClassVar[int]
    #: What its URLs begin with.
    schemes: ClassVar[tuple[str, ...]]
    #: The part that each of the other variables has.
    parts: ClassVar[Mapping[str, str]] = {}

    settings: ClassVar[Mapping[str, str]] = {
        "host": "the host, in place of the one in the environment",
        "port": "the port, in place of the one in the environment",
        "database": "the database, in place of the one in the environment",
        "connect_timeout_s": "how long to wait for a connection, in seconds",
        "statement_timeout_ms": "how long a statement may take, in milliseconds; without it, as long as the step",
        "allow_insecure": "`true` lets the password go to another computer without encryption",
    }

    def address_of(self, place: Place) -> Address | None:
        """``None`` where nothing says where the server is. Raises ``ValueError``,
        without the address in it, for one that can't be read."""
        variable = place.variable or self.variables[0]
        url = place.address(self.variables[0])
        found: dict[str, Any] = {}
        if url:
            found = self._read_url(url, variable)
        elif place.variable is None:
            found = {
                part: os.environ[name]
                for name, part in self.parts.items()
                if os.environ.get(name)
            }
        for name in ("host", "port", "database"):
            if place.setting(name):
                found[name] = place.setting(name)
        if not found:
            return None
        try:
            port = int(found.pop("port", None) or self.default_port_of(found))
        except ValueError:
            raise ValueError(f"the port that {self.name} has is no number") from None
        return Address(host=str(found.pop("host", None) or "localhost"), port=port, **found)

    def default_port_of(self, found: Mapping[str, Any]) -> int:
        del found
        return self.default_port

    def _read_url(self, url: str, variable: str) -> dict[str, Any]:
        wanted = f"{variable} has to be a URL like {self.schemes[0]}://user:password@host:{self.default_port}/database"
        try:
            read = urlsplit(url)
            port = read.port
        except ValueError:
            raise ValueError(wanted) from None
        if read.scheme.lower() not in self.schemes:
            raise ValueError(wanted)
        found: dict[str, Any] = {"scheme": read.scheme.lower(), "options": dict(parse_qsl(read.query))}
        for name, value in (
            ("host", read.hostname),
            ("port", port),
            ("user", read.username),
            ("password", read.password),
            ("database", read.path.strip("/")),
        ):
            if value:
                found[name] = unquote(value) if isinstance(value, str) else value
        return found

    def needed_address(self, place: Place) -> Address:
        address = self.address_of(place)
        if address is None:
            raise ValueError(f"the environment doesn't say where the database is: set {self._where(place)}")
        return address

    def _where(self, place: Place) -> str:
        if place.variable:
            return place.variable
        others = [name for name in self.variables[1:] if name.endswith("_HOST")]
        return " or ".join([self.variables[0], *others])

    def check(self, place: Place) -> CheckResult:
        ready = super().check(place)
        missing, hints = [*ready.missing], [ready.message] if ready.message else []
        try:
            address = self.address_of(place)
        except ValueError as exc:
            return CheckResult(ok=False, missing=missing, message="; ".join([*hints, str(exc)]))
        if address is None:
            missing.append(f"env:{place.variable or self.variables[0]}")
        elif not address.host.startswith("/") and not host_reachable(address.host, address.port):
            missing.append(f"host:{address.host}:{address.port}")
            hints.append(f"{address.host}:{address.port} is not accepting connections")
        return CheckResult(ok=not missing, missing=missing, message="; ".join(hints) or None)


def refuse_unencrypted(kind: Kind, place: Place, how: str) -> None:
    """For a server on another computer, whose connection isn't encrypted."""
    if not place.settings.get("allow_insecure"):
        raise ValueError(
            f"the password and the data would go to another computer without encryption. {how} Or "
            f"set runtime.plugins.sql.{kind.name}.allow_insecure to true in your config"
        )


def milliseconds_for(place: Place, job: Job) -> int:
    """How long a statement may take."""
    return int(place.settings.get("statement_timeout_ms") or job.timeout_seconds * 1000)
