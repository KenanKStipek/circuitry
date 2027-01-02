"""PostgreSQL B-prime persistence runtime plugin.

Optional dep: ``psycopg[binary]``, as for the tool ``sql``. Its extra is ``postgres``.
``psycopg2`` goes on working for now, where it is there alone.

Its settings are in ``recorders.kinds``.
"""

from __future__ import annotations

from collections.abc import Mapping
from typing import Any

from ..plugins.sql.postgres import KIND
from ..recorders.settings import address_in
from ._sql_persistence import WithDriverOfTheTool
from ._sql_schema import POSTGRES


def for_libpq(kind: str, url: str) -> str:
    """*url* as libpq understands it. It ends a login at the first ``@``, and would say a
    part of a password as if that were the host."""
    read = address_in(kind, "url", url) if url else None
    return read.text() if read is not None else url


class PostgresPlugin(WithDriverOfTheTool):
    name: str = "postgres"
    kind = "postgres"
    dialect = POSTGRES
    of_tool = KIND
    old_module = "psycopg2"

    def _open_connection(self, settings: Mapping[str, Any]) -> Any:
        library, is_old = self._driver()
        # Without an address, libpq looks at PGHOST, PGUSER and so on by itself.
        address = for_libpq(self.kind, settings["url"] or "")
        if is_old:
            connection = library.connect(address)
            self.notice = self._of_old_driver()
            return connection
        # psycopg 3 prepares a statement that comes often, for the whole connection, which
        # a pooler such as PgBouncer can give to another client in between. psycopg2 never did.
        return library.connect(address, prepare_threshold=None)


def plugin() -> PostgresPlugin:
    return PostgresPlugin()
