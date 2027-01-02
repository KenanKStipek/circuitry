"""CouchDB persistence runtime plugin.

Talks to CouchDB's HTTP API directly via ``requests`` — no separate
SDK required. Stores one document per run at ``<db>/<run_id>``.
CouchDB's MVCC needs the previous ``_rev`` field on updates; the
plugin tracks it across the run's lifecycle.

Optional dep: ``requests``. Its extra is ``couchdb``.

Its settings are in ``recorders.kinds``.
"""

from __future__ import annotations

import importlib.util
from collections.abc import Mapping
from dataclasses import replace
from typing import Any
from urllib.parse import quote

from ..recorders.settings import address_in
from ._snapshot_persistence import SnapshotPersistenceBase


def _address_of(settings: Mapping[str, Any]) -> str:
    """The address of the database, or nothing where nobody says it."""
    if settings["url"]:
        address_in("couchdb", "url", settings["url"])
        return str(settings["url"]).rstrip("/")
    if not settings["host"] or not settings["database"]:
        return ""
    read = address_in("couchdb", "host", settings["host"])
    assert read is not None  # CouchDB has no addresses in pairs.
    own = replace(
        read, user=settings["user"] or read.user, password=settings["password"] or read.password
    )
    return f"{own.text().rstrip('/')}/{settings['database']}"


class CouchdbPlugin(SnapshotPersistenceBase):
    name: str = "couchdb"
    kind = "couchdb"

    def __init__(self) -> None:
        super().__init__()
        self._db_url: str = ""
        self._timeout_seconds: int = 30
        self._rev: str | None = None
        self._session: Any = None

    def _check_dep(self) -> tuple[bool, list[str]]:
        if importlib.util.find_spec("requests") is None:
            return False, ["library:requests"]
        return True, []

    def _init_run(self, settings: Mapping[str, Any]) -> None:
        import requests  # type: ignore[import-not-found]

        self._db_url = _address_of(settings)
        if not self._db_url:
            raise RuntimeError(
                "couchdb: it needs `url`, or `host` and `database`, or the variables "
                "COUCHDB_URL, or COUCHDB_HOST and COUCHDB_DATABASE."
            )
        self._session = requests.Session()
        self._rev = None

    def _upsert_snapshot(self, run_id: str, snapshot: dict[str, Any]) -> None:
        doc = dict(snapshot)
        if self._rev is not None:
            doc["_rev"] = self._rev
        encoded_id = quote(run_id, safe="")
        url = f"{self._db_url}/{encoded_id}"
        resp = self._session.put(url, json=doc, timeout=self._timeout_seconds)
        if resp.status_code >= 400:
            raise RuntimeError(
                f"couchdb upsert failed (HTTP {resp.status_code}): {resp.text[:500]}"
            )
        body = resp.json() if resp.text else {}
        self._rev = body.get("rev") or self._rev

    def _teardown(self) -> None:
        if self._session is not None:
            try:
                self._session.close()
            except Exception:
                pass
            self._session = None
            self._rev = None


def plugin() -> CouchdbPlugin:
    return CouchdbPlugin()
