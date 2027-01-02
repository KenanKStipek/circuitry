"""Google Firestore persistence runtime plugin.

Optional dep: ``google-cloud-firestore``. Its extra is ``firestore``.

Stores one document per run at ``<collection>/<run_id>``. Auth via
``GOOGLE_APPLICATION_CREDENTIALS`` (service account) or the standard
Google Cloud auth chain.

Its settings are in ``recorders.kinds``.
"""

from __future__ import annotations

import importlib.util
from collections.abc import Mapping
from typing import Any

from ._snapshot_persistence import SnapshotPersistenceBase


class FirestorePlugin(SnapshotPersistenceBase):
    name: str = "firestore"
    kind = "firestore"

    def __init__(self) -> None:
        super().__init__()
        self._client: Any = None
        self._collection: Any = None

    def _check_dep(self) -> tuple[bool, list[str]]:
        try:
            present = importlib.util.find_spec("google.cloud.firestore") is not None
        except ModuleNotFoundError:
            present = False
        if not present:
            return False, ["library:google-cloud-firestore"]
        return True, []

    def _init_run(self, settings: Mapping[str, Any]) -> None:
        from google.cloud import firestore  # type: ignore[import-not-found]

        kwargs: dict[str, Any] = {}
        if settings["project"]:
            kwargs["project"] = settings["project"]
        if settings["database"] and settings["database"] != "(default)":
            kwargs["database"] = settings["database"]
        self._client = firestore.Client(**kwargs)
        self._collection = self._client.collection(settings["collection"])

    def _upsert_snapshot(self, run_id: str, snapshot: dict[str, Any]) -> None:
        # set() with no merge=True replaces the entire document — matches
        # the snapshot semantic.
        self._collection.document(run_id).set(snapshot)

    def _teardown(self) -> None:
        if self._client is not None:
            try:
                self._client.close()
            except Exception:
                pass
            self._client = None
            self._collection = None


def plugin() -> FirestorePlugin:
    return FirestorePlugin()
