"""SQL Server (MSSQL) B-prime persistence runtime plugin.

Optional dep: ``mssql-python``, as for the tool ``sql``. It brings Microsoft's ODBC
driver along. Its extra is ``mssql``. ``pyodbc``, with an ODBC driver that is on the
computer, goes on working for now, where it is there alone, and for an address
that only it can use.

Its settings are in ``recorders.kinds``.

Schema notes:
  * SQL Server's autoincrement is ``BIGINT IDENTITY(1,1) PRIMARY KEY``.
  * JSON columns are ``NVARCHAR(MAX)`` with JSON validation handled by
    SQL Server functions; the plugin just stores text.
"""

from __future__ import annotations

import importlib
import re
from collections.abc import Mapping
from typing import Any
from urllib.parse import parse_qsl

from ..plugins.sql.mssql import KIND, connection_text, pairs_of
from ..recorders.address import Address, pairs_in
from ..recorders.settings import address_in
from ._sql_persistence import WithDriverOfTheTool
from ._sql_schema import MSSQL

#: The first ODBC driver that encrypts a connection where the address doesn't say it. It is
#: also the one that ``mssql-python`` has.
_ENCRYPTS = 18


def _newest(drivers: list[str]) -> str:
    """The newest driver for SQL Server there is, or nothing."""
    own = [name for name in drivers if "SQL Server" in name]
    return max(own, key=lambda name: [int(part) for part in re.findall(r"\d+", name)], default="")


def _for_odbc(address: Address, driver: str = "") -> str:
    """*address* as a connection string."""
    pairs = {
        "Driver": driver,
        "Server": address.host + (f",{address.port}" if address.port else ""),
        "Database": address.path,
        "UID": address.user,
        "PWD": address.password,
        **dict(parse_qsl(address.rest.partition("?")[2])),
    }
    return ";".join(f"{name}={{{text.replace('}', '}}')}}}" for name, text in pairs.items() if text)


def _is_of_old_driver(text: str) -> bool:
    """Whether the connection string *text* names an ODBC driver that doesn't encrypt
    without being told to."""
    for name, driver in pairs_in(text):
        if name.lower() == "driver":
            version = re.search(r"\d+", driver)
            return version is None or int(version[0]) < _ENCRYPTS
    return False


class MssqlPlugin(WithDriverOfTheTool):
    name: str = "mssql"
    kind = "mssql"
    dialect = MSSQL
    of_tool = KIND
    old_module = "pyodbc"

    def _open_connection(self, settings: Mapping[str, Any]) -> Any:
        url = settings["url"]
        if not url:
            raise RuntimeError("mssql: it needs `url`, or the variable MSSQL_URL.")
        read = address_in(self.kind, "url", url)
        library, is_old = self._driver()
        if is_old:
            driver = _newest(library.drivers()) if read is not None else ""
            if read is not None and not driver:
                raise RuntimeError("mssql: Microsoft's ODBC driver for SQL Server isn't on this computer.")
            connection = library.connect(url if read is None else _for_odbc(read, driver))
            self.notice = self._of_old_driver()
            return connection

        pairs = pairs_of(url if read is None else _for_odbc(read))
        pyodbc, for_pyodbc = self._for_pyodbc(url, read)
        if for_pyodbc and "encrypt" not in pairs and _is_of_old_driver(for_pyodbc):
            connection = pyodbc.connect(for_pyodbc)
            self.notice = self._of_address(
                "has no `Encrypt` in it, and the ODBC driver on this computer doesn't encrypt without it, "
                f"but {self.of_tool.package} does",
                "Put `Encrypt` into the address, as `yes` or `no`.",
            )
            return connection
        try:
            return library.connect(connection_text(pairs))
        except library.ConnectionStringParseError:
            # (It is raised before anything is sent.)
            unknown = f"has a setting in it that {self.of_tool.package} doesn't know"
            instead = f"Write it like {self.of_tool.schemes[0]}://user:password@host:1433/database."
            if not for_pyodbc:
                # Its own words have that setting, which can be a piece of a password with a `;`.
                raise RuntimeError(f"mssql: the address {unknown}. {instead}") from None
            connection = pyodbc.connect(for_pyodbc)
            self.notice = self._of_address(unknown, instead)
            return connection

    def _for_pyodbc(self, url: str, read: Address | None) -> tuple[Any, str]:
        """``pyodbc``, where it is there beside the new driver, and the address for it. The
        address is empty where it can't be used."""
        try:
            pyodbc = importlib.import_module(self.old_module)
        except (ImportError, OSError):
            return None, ""
        if read is None:
            return pyodbc, url
        driver = _newest(pyodbc.drivers())
        return pyodbc, _for_odbc(read, driver) if driver else ""

    def _of_address(self, why: str, what_to_do: str) -> str:
        return (
            f"mssql: the address {why}. So this run is written down with the library {self.old_module}, "
            f"which a later version of cof won't use any more. {what_to_do}"
        )


def plugin() -> MssqlPlugin:
    return MssqlPlugin()
