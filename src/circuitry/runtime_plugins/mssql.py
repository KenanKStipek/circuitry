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
import re
from collections.abc import Mapping
from typing import Any
from urllib.parse import parse_qsl

from ..recorders.address import Address
from ..recorders.settings import address_in
from ._sql_persistence import SqlPersistenceBase
from ._sql_schema import MSSQL


def _for_odbc(address: Address, drivers: list[str]) -> str:
    """*address* as a connection string, with the newest driver for SQL Server there is."""
    own = [name for name in drivers if "SQL Server" in name]
    driver = max(own, key=lambda name: [int(part) for part in re.findall(r"\d+", name)], default="")
    if not driver:
        raise RuntimeError("mssql: Microsoft's ODBC driver for SQL Server isn't on this computer.")
    pairs = {
        "Driver": driver,
        "Server": address.host + (f",{address.port}" if address.port else ""),
        "Database": address.path,
        "UID": address.user,
        "PWD": address.password,
        **dict(parse_qsl(address.rest.partition("?")[2])),
    }
    return ";".join(f"{name}={{{text.replace('}', '}}')}}}" for name, text in pairs.items() if text)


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
        read = address_in(self.kind, "url", settings["url"])
        return pyodbc.connect(settings["url"] if read is None else _for_odbc(read, pyodbc.drivers()))


def plugin() -> MssqlPlugin:
    return MssqlPlugin()
