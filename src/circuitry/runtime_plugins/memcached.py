"""Memcached persistence runtime plugin.

Optional dep: ``pymemcache``. Its extra is ``memcached``.

Stores the JSON-serialised snapshot at ``run:<run_id>`` with optional
expiration. Memcached has no native iteration / scan, so this is best
suited as ephemeral cache rather than authoritative storage.

Its settings are in ``recorders.kinds``.
"""

from __future__ import annotations

import importlib.util
import json
from collections.abc import Mapping
from typing import Any

from ..recorders.settings import address_in
from ._snapshot_persistence import SnapshotPersistenceBase


class MemcachedPlugin(SnapshotPersistenceBase):
    name: str = "memcached"
    kind = "memcached"

    def __init__(self) -> None:
        super().__init__()
        self._client: Any = None
        self._ttl: int = 0

    def _check_dep(self) -> tuple[bool, list[str]]:
        if importlib.util.find_spec("pymemcache") is None:
            return False, ["library:pymemcache"]
        return True, []

    def _init_run(self, settings: Mapping[str, Any]) -> None:
        from pymemcache.client.base import Client  # type: ignore[import-not-found]

        read = address_in(self.kind, "url", settings["url"])
        assert read is not None  # Memcached has no addresses in pairs.
        self._client = Client((read.host, read.port or 11211))
        # (For pymemcache, 0 is for ever.)
        self._ttl = settings["ttl_seconds"] or 0

    def _upsert_snapshot(self, run_id: str, snapshot: dict[str, Any]) -> None:
        payload = json.dumps(snapshot, default=str)
        self._client.set(f"run:{run_id}", payload, expire=self._ttl)

    def _teardown(self) -> None:
        if self._client is not None:
            try:
                self._client.close()
            except Exception:
                pass
            self._client = None


def plugin() -> MemcachedPlugin:
    return MemcachedPlugin()
