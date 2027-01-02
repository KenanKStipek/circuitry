"""S3 persistence runtime plugin.

Stores one blob per run at ``runs/<run_id>.json`` in the configured
bucket. The tool ``s3``, which a step uses, is another thing.

Optional dep: ``boto3``. Its extra is ``s3-runtime``.

Its settings are in ``recorders.kinds``.
"""

from __future__ import annotations

import importlib.util
import json
from collections.abc import Mapping
from typing import Any

from ._snapshot_persistence import SnapshotPersistenceBase


class S3Plugin(SnapshotPersistenceBase):
    name: str = "s3"
    kind = "s3"

    def __init__(self) -> None:
        super().__init__()
        self._client: Any = None
        self._bucket: str | None = None
        self._prefix: str = "runs/"

    def _check_dep(self) -> tuple[bool, list[str]]:
        if importlib.util.find_spec("boto3") is None:
            return False, ["library:boto3"]
        return True, []

    def _init_run(self, settings: Mapping[str, Any]) -> None:
        import boto3  # type: ignore[import-not-found]

        if not settings["bucket"]:
            raise RuntimeError("s3: it needs `bucket`, or the variable S3_BUCKET.")
        kwargs: dict[str, Any] = {}
        if settings["region"]:
            kwargs["region_name"] = settings["region"]
        self._client = boto3.client("s3", **kwargs)
        self._bucket = settings["bucket"]
        self._prefix = settings["prefix"]
        if not self._prefix.endswith("/"):
            self._prefix = self._prefix + "/"

    def _upsert_snapshot(self, run_id: str, snapshot: dict[str, Any]) -> None:
        key = f"{self._prefix}{run_id}.json"
        body = json.dumps(snapshot, default=str).encode("utf-8")
        self._client.put_object(
            Bucket=self._bucket, Key=key, Body=body,
            ContentType="application/json",
        )

    def _teardown(self) -> None:
        # boto3 clients are stateless wrappers over botocore.
        self._client = None


def plugin() -> S3Plugin:
    return S3Plugin()
