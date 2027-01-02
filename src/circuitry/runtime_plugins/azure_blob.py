"""Azure Blob Storage persistence runtime plugin.

Stores one blob per run at ``runs/<run_id>.json`` in the configured
container.

Optional dep: ``azure-storage-blob``. Its extra is ``azure-blob``.

Its settings are in ``recorders.kinds``.
"""

from __future__ import annotations

import importlib.util
import json
from collections.abc import Mapping
from typing import Any

from ..python_libraries import how_to_add
from ..recorders.settings import address_in
from ._snapshot_persistence import SnapshotPersistenceBase


class AzureBlobPlugin(SnapshotPersistenceBase):
    name: str = "azure-blob"
    kind = "azure_blob"

    def __init__(self) -> None:
        super().__init__()
        self._service: Any = None
        self._container_client: Any = None
        self._prefix: str = "runs/"

    def _check_dep(self) -> tuple[bool, list[str]]:
        try:
            present = importlib.util.find_spec("azure.storage.blob") is not None
        except ModuleNotFoundError:
            present = False
        if not present:
            return False, ["library:azure-storage-blob"]
        return True, []

    def _init_run(self, settings: Mapping[str, Any]) -> None:
        from azure.storage.blob import (
            BlobServiceClient,  # type: ignore[import-not-found]
        )

        if not settings["container"]:
            raise RuntimeError(
                "azure_blob: it needs `container`, or the variable AZURE_BLOB_CONTAINER."
            )
        if settings["url"]:
            address_in(self.kind, "url", settings["url"])
            self._service = BlobServiceClient.from_connection_string(
                settings["url"]
            )
        elif settings["account_url"]:
            try:
                from azure.identity import (  # type: ignore[import-not-found]
                    DefaultAzureCredential,
                )
                creds = DefaultAzureCredential()
            except ImportError as exc:
                raise RuntimeError(
                    "azure_blob: `account_url` needs azure-identity. "
                    f"{how_to_add('azure-identity')}"
                ) from exc
            self._service = BlobServiceClient(
                account_url=settings["account_url"], credential=creds
            )
        else:
            raise RuntimeError(
                "azure_blob: it needs `url` or `account_url`, or one of the variables "
                "AZURE_STORAGE_CONNECTION_STRING and AZURE_STORAGE_ACCOUNT_URL."
            )
        self._container_client = self._service.get_container_client(
            settings["container"]
        )
        self._prefix = settings["prefix"]
        if not self._prefix.endswith("/"):
            self._prefix = self._prefix + "/"

    def _upsert_snapshot(self, run_id: str, snapshot: dict[str, Any]) -> None:
        blob = self._container_client.get_blob_client(
            f"{self._prefix}{run_id}.json"
        )
        body = json.dumps(snapshot, default=str).encode("utf-8")
        blob.upload_blob(body, overwrite=True)

    def _teardown(self) -> None:
        if self._service is not None:
            try:
                self._service.close()
            except Exception:
                pass
            self._service = None
            self._container_client = None


def plugin() -> AzureBlobPlugin:
    return AzureBlobPlugin()
