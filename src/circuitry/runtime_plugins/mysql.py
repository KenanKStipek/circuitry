"""MySQL B-prime persistence runtime plugin.

Optional dep: ``mysql-connector-python``. Its extra is ``mysql``.

Its settings are in ``recorders.kinds``.
"""

from __future__ import annotations

import importlib.util
from collections.abc import Mapping
from typing import Any

from ..recorders.settings import address_in
from ._sql_persistence import SqlPersistenceBase
from ._sql_schema import MYSQL


def _connection_of(settings: Mapping[str, Any]) -> dict[str, Any]:
    """What the driver calls the address, or the settings that say it in parts."""
    if settings["url"]:
        read = address_in("mysql", "url", settings["url"])
        assert read is not None  # MySQL has no addresses in pairs.
        found = {
            "host": read.host,
            "port": read.port,
            "user": read.user,
            "password": read.password,
            "database": read.path,
        }
    else:
        found = {name: settings[name] for name in ("host", "user", "password", "database", "port")}
    return {name: value for name, value in found.items() if value}


class MysqlPlugin(SqlPersistenceBase):
    name: str = "mysql"
    kind = "mysql"
    dialect = MYSQL

    def _check_dep(self) -> tuple[bool, list[str]]:
        # find_spec raises ModuleNotFoundError when the parent
        # package is absent — wrap defensively.
        try:
            present = importlib.util.find_spec("mysql.connector") is not None
        except ModuleNotFoundError:
            present = False
        if not present:
            return False, ["library:mysql-connector-python"]
        return True, []

    def _open_connection(self, settings: Mapping[str, Any]) -> Any:
        import mysql.connector  # type: ignore[import-not-found]

        kwargs = _connection_of(settings)
        if not kwargs:
            raise RuntimeError(
                "mysql: it needs `url`, or `host` and `database`, or the variables "
                "MYSQL_URL, or MYSQL_HOST and MYSQL_DATABASE."
            )
        return mysql.connector.connect(**kwargs)


def plugin() -> MysqlPlugin:
    return MysqlPlugin()
