"""Redis persistence runtime plugin.

Optional dep: ``redis``. Its extra is ``redis``.

Stores the JSON-serialised snapshot at ``run:<run_id>`` with optional
TTL.

Its settings are in ``recorders.kinds``.
"""

from __future__ import annotations

import importlib.util
import json
from collections.abc import Mapping
from typing import Any

from ..recorders.settings import address_in
from ._snapshot_persistence import SnapshotPersistenceBase


class RedisPlugin(SnapshotPersistenceBase):
    name: str = "redis"
    kind = "redis"

    def __init__(self) -> None:
        super().__init__()
        self._client: Any = None
        self._ttl: int | None = None
        self._key_prefix: str = ""

    def _check_dep(self) -> tuple[bool, list[str]]:
        if importlib.util.find_spec("redis") is None:
            return False, ["library:redis"]
        return True, []

    def _init_run(self, settings: Mapping[str, Any]) -> None:
        import redis  # type: ignore[import-not-found]

        address_in(self.kind, "url", settings["url"])
        self._client = redis.from_url(settings["url"])
        self._key_prefix = settings["key_prefix"] or ""
        self._ttl = settings["ttl_seconds"]

    def _key_for(self, run_id: str) -> str:
        return f"{self._key_prefix}run:{run_id}"

    def _upsert_snapshot(self, run_id: str, snapshot: dict[str, Any]) -> None:
        payload = json.dumps(snapshot, default=str)
        if self._ttl is not None and self._ttl > 0:
            self._client.set(self._key_for(run_id), payload, ex=self._ttl)
        else:
            self._client.set(self._key_for(run_id), payload)

    def _teardown(self) -> None:
        if self._client is not None:
            try:
                self._client.close()
            except Exception:
                pass
            self._client = None


def plugin() -> RedisPlugin:
    return RedisPlugin()
