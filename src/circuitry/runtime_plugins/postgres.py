"""PostgreSQL B-prime persistence runtime plugin.

Optional dep: ``psycopg2-binary``. Its extra is ``postgres``.

Its settings are in ``recorders.kinds``.
"""

from __future__ import annotations

import importlib.util
from collections.abc import Mapping
from typing import Any

from ..recorders.settings import address_in
from ._sql_persistence import SqlPersistenceBase
from ._sql_schema import POSTGRES


def for_libpq(kind: str, url: str) -> str:
    """*url* as libpq understands it. It ends a login at the first ``@``, and would say a
    part of a password as if that were the host."""
    read = address_in(kind, "url", url) if url else None
    return read.text() if read is not None else url


class PostgresPlugin(SqlPersistenceBase):
    name: str = "postgres"
    kind = "postgres"
    dialect = POSTGRES

    def _check_dep(self) -> tuple[bool, list[str]]:
        # psycopg2 import name; psycopg2-binary is the wheel package.
        if importlib.util.find_spec("psycopg2") is None:
            return False, ["library:psycopg2-binary"]
        return True, []

    def _open_connection(self, settings: Mapping[str, Any]) -> Any:
        import psycopg2  # type: ignore[import-not-found]

        # Without an address, libpq looks at PGHOST, PGUSER and so on by itself.
        return psycopg2.connect(for_libpq(self.kind, settings["url"] or ""))


def plugin() -> PostgresPlugin:
    return PostgresPlugin()
