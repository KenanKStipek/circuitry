"""CockroachDB B-prime persistence runtime plugin.

CockroachDB is wire-compatible with PostgreSQL and uses the same
Python driver. The plugin reuses :class:`PostgresPlugin` with the
COCKROACHDB dialect (an alias of POSTGRES).

Optional dep: ``psycopg[binary]``, as for the tool ``sql``. Its extra is ``cockroachdb``.
``psycopg2`` goes on working for now, where it is there alone.

Its settings are in ``recorders.kinds``.
"""

from __future__ import annotations

from collections.abc import Mapping
from typing import Any

from ._sql_schema import COCKROACHDB
from .postgres import PostgresPlugin


class CockroachDBPlugin(PostgresPlugin):
    name: str = "cockroachdb"
    kind = "cockroachdb"
    dialect = COCKROACHDB

    def _open_connection(self, settings: Mapping[str, Any]) -> Any:
        if not settings["url"]:
            raise RuntimeError("cockroachdb: it needs `url`, or the variable CRDB_URL.")
        return super()._open_connection(settings)


def plugin() -> CockroachDBPlugin:
    return CockroachDBPlugin()
