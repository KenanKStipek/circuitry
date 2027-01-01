"""Google Cloud Storage persistence runtime plugin.

Stores one blob per run at ``runs/<run_id>.json`` in the configured
bucket. Auth via ``GOOGLE_APPLICATION_CREDENTIALS`` (service account)
or the standard Google Cloud auth chain.

Optional dep: ``google-cloud-storage``. Its extra is ``gcs``.

Its settings are in ``recorders.kinds``.
"""

from __future__ import annotations

import importlib.util
import json
from collections.abc import Mapping
from typing import Any

from ._snapshot_persistence import SnapshotPersistenceBase


class GcsPlugin(SnapshotPersistenceBase):
    name: str = "gcs"
    kind = "gcs"

    def __init__(self) -> None:
        super().__init__()
        self._client: Any = None
        self._bucket: Any = None
        self._prefix: str = "runs/"

    def _check_dep(self) -> tuple[bool, list[str]]:
        try:
            present = importlib.util.find_spec("google.cloud.storage") is not None
        except ModuleNotFoundError:
            present = False
        if not present:
            return False, ["library:google-cloud-storage"]
        return True, []

    def _init_run(self, settings: Mapping[str, Any]) -> None:
        from google.cloud import storage  # type: ignore[import-not-found]

        if not settings["bucket"]:
            raise RuntimeError("gcs: it needs `bucket`, or the variable GCS_BUCKET.")
        kwargs: dict[str, Any] = {}
        if settings["project"]:
            kwargs["project"] = settings["project"]
        self._client = storage.Client(**kwargs)
        self._bucket = self._client.bucket(settings["bucket"])
        self._prefix = settings["prefix"]
        if not self._prefix.endswith("/"):
            self._prefix = self._prefix + "/"

    def _upsert_snapshot(self, run_id: str, snapshot: dict[str, Any]) -> None:
        blob = self._bucket.blob(f"{self._prefix}{run_id}.json")
        blob.upload_from_string(
            json.dumps(snapshot, default=str),
            content_type="application/json",
        )

    def _teardown(self) -> None:
        # google-cloud-storage Client doesn't require explicit close.
        self._client = None
        self._bucket = None


def plugin() -> GcsPlugin:
    return GcsPlugin()
