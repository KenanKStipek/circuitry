"""JSONL append-log persistence runtime plugin.

Stdlib only — no external dependencies. Unlike the document/KV/object
storage plugins, it appends one line per lifecycle event to a
local file rather than rewriting a full-state snapshot. The on-disk
record is an event stream, not the latest state, which makes it well
suited for after-the-fact analysis (grep, jq) and CI logs.

Per-event lines look like:
    {"event": "run_start",   "run_id": "...", "started_at": ..., ...}
    {"event": "effect_complete", "run_id": "...", "effect_path": ..., ...}
    {"event": "report", "run_id": "...", "path": ..., "level": ..., "message": ..., ...}
    {"event": "run_success", "run_id": "...", "ended_at": ...}
    {"event": "run_failure", "run_id": "...", "ended_at": ..., "error": ...}

Its settings are in ``recorders.kinds``.
"""

from __future__ import annotations

import json
import logging
import threading
from datetime import datetime, timezone
from pathlib import Path
from typing import Any

from ..preflight import CheckResult
from ..recorders.settings import Recorder

logger = logging.getLogger(__name__)


def _now_iso() -> str:
    return datetime.now(timezone.utc).isoformat()


class JsonlFilePlugin(Recorder):
    name: str = "jsonl-file"
    kind = "jsonl"

    def __init__(self) -> None:
        self._lock = threading.Lock()
        self._path: Path | None = None
        self._include_effects: bool = True
        self._label: str | None = None

    def on_run_start(self, *, state: dict[str, Any], context: Any) -> None:
        del state
        with self._lock:
            settings = self.settings(context.runtime_config)
            self._path = Path(settings["path"]).expanduser()
            self._label = context.label
            self._path.parent.mkdir(parents=True, exist_ok=True)
            self._include_effects = settings["include_effects"]
            self._append({
                "event": "run_start",
                "run_id": context.run_id,
                "orchestration_path": str(context.orchestration_path),
                "started_at": _now_iso(),
            })

    def on_effect_complete(
        self,
        *,
        state: dict[str, Any],
        context: Any,
        effect_path: str,
        effect_result: dict[str, Any],
    ) -> None:
        del state
        if not self._include_effects:
            return
        with self._lock:
            meta = effect_result.get("meta") if isinstance(effect_result, dict) else {}
            meta = meta if isinstance(meta, dict) else {}
            self._append({
                "event": "effect_complete",
                "run_id": context.run_id,
                "effect_path": effect_path,
                "value": effect_result.get("value") if isinstance(effect_result, dict) else None,
                "tokens_sent": meta.get("tokens_sent"),
                "tokens_received": meta.get("tokens_received"),
                "error": meta.get("error"),
                "completed_at": meta.get("completed_at") or _now_iso(),
            })

    def on_report(
        self, *, state: dict[str, Any], context: Any, report: dict[str, Any]
    ) -> None:
        del state
        with self._lock:
            line = {
                "event": "report",
                "run_id": context.run_id,
                "path": report.get("path"),
                "level": report.get("level"),
                "message": report.get("message"),
                "timestamp": report.get("ts") or _now_iso(),
            }
            if "data_truncated" in report:
                line["data_truncated"] = report["data_truncated"]
            elif "data" in report:
                line["data"] = report["data"]
            self._append(line)

    def on_run_success(self, *, state: dict[str, Any], context: Any) -> None:
        del state
        with self._lock:
            self._append({
                "event": "run_success",
                "run_id": context.run_id,
                "ended_at": _now_iso(),
            })

    def on_run_failure(
        self, *, state: dict[str, Any], context: Any, error: str
    ) -> None:
        del state
        with self._lock:
            self._append({
                "event": "run_failure",
                "run_id": context.run_id,
                "ended_at": _now_iso(),
                "error": error,
            })

    def check(self) -> CheckResult:
        return CheckResult(
            ok=True,
            missing=[],
            message="jsonl-file uses stdlib only; the target path is "
                    "validated when the run starts.",
        )

    def _append(self, record: dict[str, Any]) -> None:
        if self._path is None:
            return
        if self._label:
            record["label"] = self._label
        line = json.dumps(record, default=str) + "\n"
        # Open / append per record so partial runs aren't lost on
        # crash and so concurrent writers (different runs sharing the
        # same file) don't lose lines.
        with open(self._path, "a", encoding="utf-8") as fh:
            fh.write(line)


def plugin() -> JsonlFilePlugin:
    return JsonlFilePlugin()
