"""DuckDB B-prime persistence runtime plugin.

Optional dep: ``duckdb``. Its extra is ``duckdb``.

Embedded analytical database — single-file storage like sqlite, but
column-oriented and ANSI-SQL-richer. Useful for in-place analytics on
the persisted ``runs`` / ``effect_results`` tables.

Its settings are in ``recorders.kinds``.

Auto-increment for ``effect_results.id`` is implemented via a DuckDB
``CREATE SEQUENCE`` (in ``DUCKDB.pre_ddl``) referenced by the column's
``DEFAULT nextval(...)``.
"""

from __future__ import annotations

import importlib.util
from collections.abc import Mapping
from pathlib import Path
from typing import Any

from ._sql_persistence import SqlPersistenceBase
from ._sql_schema import DUCKDB


class DuckdbPlugin(SqlPersistenceBase):
    name: str = "duckdb"
    kind = "duckdb"
    dialect = DUCKDB

    def _check_dep(self) -> tuple[bool, list[str]]:
        if importlib.util.find_spec("duckdb") is None:
            return False, ["library:duckdb"]
        return True, []

    def _open_connection(self, settings: Mapping[str, Any]) -> Any:
        import duckdb  # type: ignore[import-not-found]

        db_path = Path(settings["path"]).expanduser()
        db_path.parent.mkdir(parents=True, exist_ok=True)
        return duckdb.connect(str(db_path))


def plugin() -> DuckdbPlugin:
    return DuckdbPlugin()
