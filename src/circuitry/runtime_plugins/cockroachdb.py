"""CockroachDB B-prime persistence runtime plugin.

CockroachDB is wire-compatible with PostgreSQL and uses the same
Python driver (``psycopg2-binary``). The plugin reuses the
:class:`PostgresPlugin` base behaviour with the COCKROACHDB dialect
(an alias of POSTGRES).

Optional dep: ``psycopg2-binary``. Its extra is ``cockroachdb``.

Its settings are in ``recorders.kinds``.
"""

from __future__ import annotations

import importlib.util
from collections.abc import Mapping
from typing import Any

from ._sql_persistence import SqlPersistenceBase
from ._sql_schema import COCKROACHDB
from .postgres import for_libpq


class CockroachDBPlugin(SqlPersistenceBase):
    name: str = "cockroachdb"
    kind = "cockroachdb"
    dialect = COCKROACHDB

    def _check_dep(self) -> tuple[bool, list[str]]:
        if importlib.util.find_spec("psycopg2") is None:
            return False, ["library:psycopg2-binary"]
        return True, []

    def _open_connection(self, settings: Mapping[str, Any]) -> Any:
        import psycopg2  # type: ignore[import-not-found]

        if not settings["url"]:
            raise RuntimeError("cockroachdb: it needs `url`, or the variable CRDB_URL.")
        return psycopg2.connect(for_libpq(self.kind, settings["url"]))


def plugin() -> CockroachDBPlugin:
    return CockroachDBPlugin()
