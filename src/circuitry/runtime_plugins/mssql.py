"""SQL Server (MSSQL) B-prime persistence runtime plugin.

Optional dep: ``pyodbc`` plus an ODBC driver for SQL Server (e.g.
``msodbcsql18`` on Linux, the bundled driver on Windows).
Its extra is ``mssql``.

Its settings are in ``recorders.kinds``.

Schema notes:
  * SQL Server's autoincrement is ``BIGINT IDENTITY(1,1) PRIMARY KEY``.
  * JSON columns are ``NVARCHAR(MAX)`` with JSON validation handled by
    SQL Server functions; the plugin just stores text.
"""

from __future__ import annotations

import importlib.util
from collections.abc import Mapping
from typing import Any

from ..recorders.settings import address_in
from ._sql_persistence import SqlPersistenceBase
from ._sql_schema import MSSQL


class MssqlPlugin(SqlPersistenceBase):
    name: str = "mssql"
    kind = "mssql"
    dialect = MSSQL

    def _check_dep(self) -> tuple[bool, list[str]]:
        if importlib.util.find_spec("pyodbc") is None:
            return False, ["library:pyodbc"]
        return True, []

    def _open_connection(self, settings: Mapping[str, Any]) -> Any:
        import pyodbc  # type: ignore[import-not-found]

        if not settings["url"]:
            raise RuntimeError("mssql: it needs `url`, or the variable MSSQL_URL.")
        address_in(self.kind, "url", settings["url"])
        return pyodbc.connect(settings["url"])


def plugin() -> MssqlPlugin:
    return MssqlPlugin()
