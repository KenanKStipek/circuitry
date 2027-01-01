"""SQL on a database: one tool, and a ``kind`` for each database it knows.

A kind is a module of this package (:mod:`.kind` says what it has), and its entry
in :data:`KINDS`. What is the same for all of them is in :mod:`.job`: what a
statement may be, one transaction around every step, the result and the errors.
Values are bound by the database, or by the protocol of its driver, and never
put into the text of a statement (:mod:`.statement`).

A server's address comes from the environment only, never from a document or the
config: an address has a password in it, and both are saved with a run. What is
no secret can be in ``runtime.plugins.sql.<kind>``.
"""

from __future__ import annotations

import re
from collections.abc import Iterator, Mapping
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any

from ...core.output_limit import MAX_OUTPUT_MB
from ...preflight import CheckResult
from ...python_libraries import command_to_add, how_to_add
from ..base import LIMITED_WRITE_FIX, ToolResult, _as_bool
from ..tool_params import Mode, Param, Refusal, ToolParams, When
from . import clickhouse, duckdb, mssql, mysql, postgres, sqlite
from .job import job_of, mode_of, run_job
from .kind import Kind, Place
from .statement import read

#: Every kind, in the order in which people read them.
KINDS: dict[str, Kind] = {
    kind.name: kind
    for kind in (
        postgres.KIND,
        sqlite.KIND,
        duckdb.KIND,
        mysql.KIND,
        mssql.KIND,
        clickhouse.KIND,
    )
}

_FILES = tuple(name for name, kind in KINDS.items() if kind.is_file)
_SERVERS = tuple(name for name, kind in KINDS.items() if not kind.is_file)

_ONLY_BY_PATH = (
    "only a document run by path may name another variable for the address (a limited "
    "document, a library entry or a generated plan cannot)" + LIMITED_WRITE_FIX
)


def _refusals() -> tuple[Refusal, ...]:
    found = []
    for name, kind in KINDS.items():
        for what, says in kind.cannot.items():
            other = When("read_only", (True,)) if what == "read_only" else When("mode", (what,))
            found.append(Refusal((When("kind", (name,)), other), says))
    return tuple(found)


PARAMS = ToolParams(
    group="Databases and storage",
    about="Runs SQL on a database.",
    modes=(
        Mode("query", "Runs a statement, and gives its rows."),
        Mode("execute", "Runs a statement, and gives how many rows it changed."),
        Mode("transaction", "Runs several statements. If one fails, none of them counts."),
    ),
    default_mode="query",
    takes=(
        Param("kind", "text", "Which database it is.", needed=True, values=tuple(KINDS), any_case=True),
        Param("sql", "text", "One statement. A value stands in it as `%(name)s`, without quotes, and comes from `params`.", modes=("query", "execute"), needed=True),
        Param("params", "mapping", "The values for the statement, by name. The database never takes them for SQL.", modes=("query", "execute"), default_about="none"),
        Param("statements", "list[mapping]", "The statements, each with its `sql` and its `params`.", modes=("transaction",), needed=True),
        Param("path", "text", "The file of the database. `execute` and `transaction` make one that isn't there.", only_with=When("kind", _FILES, refused=True), needed_with=When("kind", tuple(name for name in _FILES if KINDS[name].needs_path)), strict=True),
        Param("url", "mapping", "Another environment variable with the address, for a second database: `{env: SHOP_DB}`. Never the address itself, as it has a password in it. Write the name out: a template, a `{from: ...}` and `params_json` can't set it.", only_with=When("kind", _SERVERS, refused=True), default_about="the usual variable", written="{env: SHOP_DB}", trusted_only="A document from a library, and a plan that a model makes during a run, can't set it."),
        Param("read_only", "bool", "The step can then change nothing: the database refuses it, and a statement has to begin with a word that asks, such as SELECT.", default=False),
    ),
    refusals=_refusals(),
    extra="sql",
    library_for=tuple((name, kind.package) for name, kind in KINDS.items() if kind.package),
    keys=tuple(kind.variables[0] for kind in KINDS.values() if kind.variables),
    setup="`sqlite` needs nothing at all. Each other kind needs a driver of its own, and `cof check` has the command for just that one. A server also needs its address in the environment.",
    example="""
- type: tool
  name: late_orders
  provider: sql
  params:
    kind: sqlite
    path: shop.db
    sql: "SELECT id, due FROM orders WHERE due < %(day)s"
    params: {day: "2026-05-01"}
    read_only: true
""",
)

_VARIABLE = re.compile(r"[A-Za-z_][A-Za-z0-9_]*")


def _variable_of(url: Any) -> str | None:
    """The name in ``{env: NAME}``. What is there instead isn't shown: it can be an
    address with its password."""
    if url is None:
        return None
    name = url.get("env") if isinstance(url, Mapping) and set(url) == {"env"} else None
    if isinstance(name, str) and "://" not in name and _VARIABLE.fullmatch(name):
        return name
    raise ValueError(
        "sql: params['url'] is the name of an environment variable, as `{env: SHOP_DB}`. An "
        "address itself can't stand in a document: it has a password in it."
    )


def _path_of(kind: Kind, path: Any) -> Path | None:
    if path is None or path == "":
        if kind.needs_path:
            raise ValueError(f"sql: kind {kind.name} needs params['path'], the file of the database.")
        return None
    if not isinstance(path, str):
        raise ValueError("sql: params['path'] must be a text.")
    if "\x00" in path:
        raise ValueError("sql: params['path'] has a null byte in it.")
    if path == ":memory:":
        raise ValueError(
            "sql: a database in memory is gone when the step has ended. params['path'] is the "
            "path of a file." + ("" if kind.needs_path else f" Without it, {kind.name} works in memory.")
        )
    return Path(path).expanduser()


def static_param_errors(
    params: Mapping[str, Any], *, has_params_json: bool, trusted: bool
) -> list[str]:
    """What ``cof check`` can see beside the table: a ``url`` that isn't for this
    document, or isn't a name, and a statement that would never be sent."""
    found = []
    url = params.get("url")
    if url is not None and not trusted:
        found.append(f"params.url: {_ONLY_BY_PATH}.")
    elif isinstance(url, Mapping):  # The table has a sentence for the rest.
        try:
            _variable_of(url)
        except ValueError as exc:
            found.append(str(exc))
    kind = _kind_named(params.get("kind"))
    if kind is not None and not has_params_json:
        found += _statement_errors(kind, params)
    return found


def _kind_named(name: Any) -> Kind | None:
    return KINDS.get(name.strip().lower()) if isinstance(name, str) else None


def kind_of(params: Mapping[str, Any]) -> str | None:
    """The name of the kind that *params* have, or None: the run fills it in, or there is
    no such kind."""
    kind = _kind_named(params.get("kind"))
    return kind.name if kind else None


def _statement_errors(kind: Kind, params: Mapping[str, Any]) -> Iterator[str]:
    """What is wrong with the statements, as far as they are written out."""
    mode = str(params.get("mode") or "query").lower()
    read_only = params.get("read_only")
    entries: list[tuple[str, Any]] = [("params.sql", params)]
    if mode == "transaction":
        statements = params.get("statements")
        entries = [
            (f"params.statements[{index}].sql", entry)
            for index, entry in enumerate(statements if isinstance(statements, list) else ())
        ]
    for place, entry in entries:
        sql, values = (entry.get("sql"), entry.get("params")) if isinstance(entry, dict) else (None, None)
        if not isinstance(sql, str) or not sql.strip() or "{{" in sql:
            continue
        # The names are all that counts here. A `{from: ...}` brings its own.
        if values is not None and (not isinstance(values, dict) or "from" in values):
            continue
        try:
            statement = read(sql, kind.dialect, values)
        except ValueError as exc:
            yield f"{place}: {exc}"
            continue
        refusal = kind.refusal(
            statement, mode, read_only=not is_open(read_only) and _as_bool(read_only)
        )
        if refusal is not None:
            yield f"{place}: {refusal}"


def is_open(value: Any) -> bool:
    """Whether only the run knows it: a template, or a ``{from: ...}``."""
    return isinstance(value, dict) or (isinstance(value, str) and "{{" in value)


def reject_url_from_the_run(written: Mapping[str, Any], given: Mapping[str, Any]) -> None:
    """A step's ``url`` is the one that stands in the document: what a template, a
    ``{from: ...}`` or ``params_json`` brings can come from a model, and could name
    any variable of the environment."""
    url = given.get("url")
    if url is not None and url != written.get("url"):
        raise ValueError(
            "params.url: the name of the variable has to be written out. A template, a "
            "'{from: ...}' and params_json can't set it."
        )


def capabilities(params: Mapping[str, Any], *, overlaid: bool, final: bool) -> frozenset[str]:
    """What a step with these *params* needs (``plugins.capabilities``). As long as
    the kind isn't known, it is all that any of them does."""
    kind = None if overlaid else _kind_named(params.get("kind"))
    if kind is None:
        return ALL_CAPABILITIES
    read_only = params.get("read_only")
    if (final or not is_open(read_only)) and _as_bool(read_only):
        return kind.needs_to_read
    return kind.needs


ALL_CAPABILITIES: frozenset[str] = frozenset().union(*(kind.needs for kind in KINDS.values()))


def goes_to_a_server(params: Mapping[str, Any]) -> bool:
    """Whether the step goes to a server of the user's, whose address its errors
    can have in them. A file is one that the document names."""
    kind = _kind_named(params.get("kind"))
    return kind is None or not kind.is_file


@dataclass(frozen=True)
class SqlPlugin:
    name: str = "sql"
    #: ``runtime.plugins.sql``, and for ``postgres`` also what the tool of that
    #: name has.
    settings: Mapping[str, Any] = field(default_factory=dict)
    #: For a document that isn't run by its path.
    limited: bool = False

    def _kind(self, params: Mapping[str, Any]) -> Kind:
        name = params.get("kind")
        kind = _kind_named(name)
        if kind is None:
            known = ", ".join(KINDS)
            if not name:
                raise ValueError(f"sql: needs params['kind'], the kind of the database: {known}.")
            raise ValueError(f"sql: unknown kind {name!r}. It can be one of {known}.")
        return kind

    def _place(self, kind: Kind, params: Mapping[str, Any]) -> Place:
        settings = self._settings_of(kind)
        if kind.is_file:
            if params.get("url") is not None:
                raise ValueError(f"sql: kind {kind.name} takes params['path'], not params['url'].")
            return Place(settings, path=_path_of(kind, params.get("path")))
        if params.get("path"):
            raise ValueError(
                f"sql: kind {kind.name} takes no params['path']: its address comes from the "
                f"environment ({kind.variables[0]})."
            )
        url = params.get("url")
        if url is not None and self.limited:
            raise ValueError(f"sql: params['url']: {_ONLY_BY_PATH}.")
        return Place(settings, variable=_variable_of(url))

    def _settings_of(self, kind: Kind) -> dict[str, Any]:
        settings = self.settings.get(kind.name) or {}
        place = f"runtime.plugins.sql.{kind.name}"
        if not isinstance(settings, Mapping):
            raise ValueError(f"{place} must be a mapping.")
        for name in settings:
            if name not in kind.settings:
                takes = ", ".join(kind.settings) or "no settings"
                raise ValueError(
                    f"{place} has no setting {name!r}. It can have: {takes}. A password or an "
                    "address comes from the environment only."
                )
        return dict(settings)

    def execute(self, *, params: dict[str, Any], timeout_seconds: int = 300) -> ToolResult:
        kind = self._kind(params)
        mode = mode_of(self.name, params)
        read_only = _as_bool(params.get("read_only"))
        for what, is_so in ((mode, True), ("read_only", read_only)):
            if is_so and what in kind.cannot:
                raise ValueError(f"sql: {kind.cannot[what]}")
        job = job_of(
            self.name,
            params,
            kind.dialect,
            refusal=kind.refusal,
            timeout_seconds=timeout_seconds,
        )
        place = self._place(kind, params)
        kind.driver()
        return run_job(self.name, job, lambda: kind.connect(place, job), failure=kind.failure)

    def check(
        self, params: Mapping[str, Any] | None = None, *, overlaid: bool = False
    ) -> CheckResult:
        """Whether what the step with *params* needs is there. Without *params*,
        which kinds are ready. *overlaid* as for the capabilities."""
        if params is None:
            return self._which_are_ready()
        name = params.get("kind")
        if overlaid or is_open(name):
            return CheckResult(ok=True, message="kind: the one it is given when it runs")
        try:
            kind = self._kind(params)
            if is_open(params.get("path")):
                params = {**params, "path": "filled in when it runs"}
            return kind.check(self._place(kind, params))
        except ValueError as exc:
            return CheckResult(ok=False, message=str(exc))

    def _which_are_ready(self) -> CheckResult:
        ready = [name for name, kind in KINDS.items() if kind.is_installed()]
        said = [f"{', '.join(ready)}: ready"]
        needed = {name: kind.package for name, kind in KINDS.items() if name not in ready}
        said += [f"{name}: {command_to_add(library) or library}" for name, library in needed.items()]
        if needed and command_to_add(*needed.values()) is None:
            said.append(how_to_add(*needed.values()))
        return CheckResult(ok=True, message="; ".join(said))


def make_plugin(plugins: Mapping[str, Any], *, limited: bool = False) -> SqlPlugin:
    """The tool for *plugins*, which is ``runtime.plugins``."""
    settings = plugins.get("sql") or {}
    if not isinstance(settings, Mapping):
        raise ValueError("runtime.plugins.sql must be a mapping.")
    for name in settings:
        if name not in KINDS and name != MAX_OUTPUT_MB:
            raise ValueError(f"runtime.plugins.sql has no kind {name!r}. It can have: {', '.join(KINDS)}.")
    before = plugins.get("postgres")
    if isinstance(before, Mapping):
        known = {{"dbname": "database"}.get(name, name): value for name, value in before.items()}
        kept = {name: value for name, value in known.items() if name in postgres.KIND.settings}
        own = settings.get("postgres")
        settings = {**settings, "postgres": {**kept, **(own if isinstance(own, Mapping) else {})}}
    return SqlPlugin(settings=settings, limited=limited)
