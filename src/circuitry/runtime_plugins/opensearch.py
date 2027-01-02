"""OpenSearch persistence runtime plugin.

Optional dep: ``opensearch-py``. Its extra is ``opensearch``.

OpenSearch is API-compatible with the older Elasticsearch versions but
maintained separately by the OSS community. The plugin shape mirrors
the elasticsearch plugin — same snapshot semantics, different driver.

Its settings are in ``recorders.kinds``.
"""

from __future__ import annotations

import importlib.util
from collections.abc import Mapping
from typing import Any

from ..recorders.settings import address_in
from ._snapshot_persistence import SnapshotPersistenceBase


class OpensearchPlugin(SnapshotPersistenceBase):
    name: str = "opensearch"
    kind = "opensearch"

    def __init__(self) -> None:
        super().__init__()
        self._client: Any = None
        self._index: str = ""

    def _check_dep(self) -> tuple[bool, list[str]]:
        if importlib.util.find_spec("opensearchpy") is None:
            return False, ["library:opensearch-py"]
        return True, []

    def _init_run(self, settings: Mapping[str, Any]) -> None:
        from opensearchpy import OpenSearch  # type: ignore[import-not-found]

        if not settings["url"]:
            raise RuntimeError("opensearch: it needs `url`, or the variable OPENSEARCH_URL.")
        read = address_in(self.kind, "url", settings["url"])
        assert read is not None  # OpenSearch has no addresses in pairs.
        is_secure = read.scheme == "https"
        kwargs: dict[str, Any] = {
            "hosts": [{"host": read.host, "port": read.port or (443 if is_secure else 9200)}],
            "use_ssl": is_secure,
        }
        user = settings["user"] or read.user
        password = settings["password"] or read.password
        if user and password:
            kwargs["http_auth"] = (user, password)
        self._client = OpenSearch(**kwargs)
        self._index = settings["index"]

    def _upsert_snapshot(self, run_id: str, snapshot: dict[str, Any]) -> None:
        self._client.index(index=self._index, id=run_id, body=snapshot)

    def _teardown(self) -> None:
        if self._client is not None:
            try:
                self._client.close()
            except Exception:
                pass
            self._client = None


def plugin() -> OpensearchPlugin:
    return OpensearchPlugin()
