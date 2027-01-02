"""MongoDB persistence runtime plugin.

Optional dep: ``pymongo``. Its extra is ``mongodb``.

Stores one document per run, keyed by ``_id = run_id``, in the
configured collection. Uses ``replace_one(..., upsert=True)`` so the
final-status snapshot replaces the in-progress one.

Its settings are in ``recorders.kinds``.
"""

from __future__ import annotations

import importlib.util
from collections.abc import Mapping
from typing import Any

from ..recorders.settings import address_in
from ._snapshot_persistence import SnapshotPersistenceBase


class MongodbPlugin(SnapshotPersistenceBase):
    name: str = "mongodb"
    kind = "mongodb"

    def __init__(self) -> None:
        super().__init__()
        self._client: Any = None
        self._collection: Any = None

    def _check_dep(self) -> tuple[bool, list[str]]:
        if importlib.util.find_spec("pymongo") is None:
            return False, ["library:pymongo"]
        return True, []

    def _init_run(self, settings: Mapping[str, Any]) -> None:
        from pymongo import MongoClient  # type: ignore[import-not-found]

        address_in(self.kind, "url", settings["url"])
        self._client = MongoClient(settings["url"])
        self._collection = self._client[settings["database"]][settings["collection"]]

    def _upsert_snapshot(self, run_id: str, snapshot: dict[str, Any]) -> None:
        # Use _id = run_id so MongoDB's natural unique index handles
        # deduplication. Copy the snapshot to avoid mutating the caller's
        # dict with the _id field.
        doc = dict(snapshot)
        doc["_id"] = run_id
        self._collection.replace_one({"_id": run_id}, doc, upsert=True)

    def _teardown(self) -> None:
        if self._client is not None:
            try:
                self._client.close()
            except Exception:
                pass
            self._client = None
            self._collection = None


def plugin() -> MongodbPlugin:
    return MongodbPlugin()
