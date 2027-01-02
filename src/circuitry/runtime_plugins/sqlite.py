"""SQLite persistence runtime plugin.

Persists each run as a ``runs`` row plus one ``effect_results`` row per
effect via :class:`SqlPersistenceBase`. Stdlib ``sqlite3`` only — zero
external dependencies. Suitable for single-machine development; multi-
process workloads should reach for postgres / mysql.

Loaded via ``circuitry.runtime_plugins.sqlite`` (uses the module-level
``plugin`` factory) or the explicit ``circuitry.runtime_plugins.sqlite:plugin``.

Its settings are in ``recorders.kinds``.
"""

from __future__ import annotations

import sqlite3
from collections.abc import Mapping
from pathlib import Path
from typing import Any

from ..preflight import CheckResult
from ._sql_persistence import SqlPersistenceBase
from ._sql_schema import SQLITE


class SqlitePlugin(SqlPersistenceBase):
    name: str = "sqlite"
    kind = "sqlite"
    dialect = SQLITE

    def _check_dep(self) -> tuple[bool, list[str]]:
        # sqlite3 ships with the Python stdlib.
        return True, []

    def _open_connection(self, settings: Mapping[str, Any]) -> sqlite3.Connection:
        db_path = Path(settings["path"]).expanduser()
        db_path.parent.mkdir(parents=True, exist_ok=True)
        # check_same_thread=False — on_effect_complete may fire from
        # ThreadPoolExecutor workers in tree-flow execution. The
        # base class's lock serialises access.
        return sqlite3.connect(str(db_path), check_same_thread=False)

    def _setup_connection(self, conn: sqlite3.Connection) -> None:
        conn.execute("PRAGMA foreign_keys = ON")

    def check(self) -> CheckResult:
        return CheckResult(
            ok=True,
            missing=[],
            message="sqlite uses stdlib sqlite3; persistence path is "
                    "validated when the run starts.",
        )


def plugin() -> SqlitePlugin:
    return SqlitePlugin()
