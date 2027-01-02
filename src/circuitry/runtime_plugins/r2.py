"""Cloudflare R2 persistence runtime plugin.

R2 is S3-API-compatible — same boto3 driver, just a different endpoint
and Cloudflare account-scoped credentials.

Optional dep: ``boto3``. Its extra is ``r2``.

Its settings are in ``recorders.kinds``.
"""

from __future__ import annotations

import importlib.util
import json
from collections.abc import Mapping
from typing import Any

from ._snapshot_persistence import SnapshotPersistenceBase


class R2Plugin(SnapshotPersistenceBase):
    name: str = "r2"
    kind = "r2"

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

        for required in ("account_id", "access_key_id", "secret_access_key", "bucket"):
            if not settings[required]:
                raise RuntimeError(
                    f"r2: it needs `{required}`, or the variable R2_{required.upper()}."
                )
        self._client = boto3.client(
            "s3",
            endpoint_url=settings["endpoint_url"]
            or f"https://{settings['account_id']}.r2.cloudflarestorage.com",
            aws_access_key_id=settings["access_key_id"],
            aws_secret_access_key=settings["secret_access_key"],
            region_name="auto",
        )
        self._bucket = settings["bucket"]
        self._prefix = settings["prefix"]
        if not self._prefix.endswith("/"):
            self._prefix = self._prefix + "/"

    def _upsert_snapshot(self, run_id: str, snapshot: dict[str, Any]) -> None:
        body = json.dumps(snapshot, default=str).encode("utf-8")
        self._client.put_object(
            Bucket=self._bucket,
            Key=f"{self._prefix}{run_id}.json",
            Body=body,
            ContentType="application/json",
        )

    def _teardown(self) -> None:
        self._client = None


def plugin() -> R2Plugin:
    return R2Plugin()
