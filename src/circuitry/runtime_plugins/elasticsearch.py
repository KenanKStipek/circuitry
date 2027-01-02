"""Elasticsearch persistence runtime plugin.

Optional dep: ``elasticsearch``. Its extra is ``elasticsearch``.

Indexes one document per run at ``<index>/_doc/<run_id>``. Uses
``client.index(...)`` so subsequent writes for the same run_id
overwrite (Elasticsearch routes by ``_id`` and replaces the document).

Its settings are in ``recorders.kinds``.
"""

from __future__ import annotations

import importlib.util
from collections.abc import Mapping
from typing import Any

from ..recorders.settings import address_in
from ._snapshot_persistence import SnapshotPersistenceBase


class ElasticsearchPlugin(SnapshotPersistenceBase):
    name: str = "elasticsearch"
    kind = "elasticsearch"

    def __init__(self) -> None:
        super().__init__()
        self._client: Any = None
        self._index: str = ""

    def _check_dep(self) -> tuple[bool, list[str]]:
        if importlib.util.find_spec("elasticsearch") is None:
            return False, ["library:elasticsearch"]
        return True, []

    def _init_run(self, settings: Mapping[str, Any]) -> None:
        from elasticsearch import Elasticsearch  # type: ignore[import-not-found]

        if not settings["url"]:
            raise RuntimeError("elasticsearch: it needs `url`, or the variable ES_URL.")
        address_in(self.kind, "url", settings["url"])
        kwargs: dict[str, Any] = {"hosts": [settings["url"]]}
        if settings["api_key"]:
            kwargs["api_key"] = settings["api_key"]
        self._client = Elasticsearch(**kwargs)
        self._index = settings["index"]

    def _upsert_snapshot(self, run_id: str, snapshot: dict[str, Any]) -> None:
        # client.index() with an explicit id replaces the document on
        # subsequent writes — exactly the snapshot semantic we want.
        self._client.index(index=self._index, id=run_id, document=snapshot)

    def _teardown(self) -> None:
        if self._client is not None:
            try:
                self._client.close()
            except Exception:
                pass
            self._client = None


def plugin() -> ElasticsearchPlugin:
    return ElasticsearchPlugin()
