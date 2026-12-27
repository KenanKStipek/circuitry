from __future__ import annotations

import json
import re
from collections.abc import Mapping
from copy import deepcopy
from dataclasses import dataclass
from datetime import datetime, timezone
from pathlib import Path
from typing import Any
from uuid import uuid4

from ..cli.config import CircuitryConfig, load_user_env, resolve_config
from ..cli.runtime_shim import RunRequest, RunResult, run
from ..core.prompt_files import NotFollowed, real_path
from ..core.saved_state import dumps_saved_state
from ..core.state_ns import migrate_legacy_state
from ..core.use import _resolve_dot_path

#: A caller-supplied `x-request-id`'s own accepted shape — generous enough
#: for a UUID, a ULID, or a short human-chosen tracking id, bounded so it
#: can't carry arbitrary-length or control-character content into a response
#: header or persisted run state.
_REQUEST_ID_RE = re.compile(r"^[A-Za-z0-9_-]{1,128}$")


@dataclass(frozen=True)
class RestResponse:
    status_code: int
    body: dict[str, Any]
    headers: dict[str, str]


class RestTriggerService:
    """Minimal REST trigger interface for orchestration execution.

    *config*, when omitted, is never a bare, allowlist-open
    ``CircuitryConfig()``: it is resolved the same way ``cof run`` resolves
    one for a document under *orchestration_root* — global config, then a
    project config discovered under *orchestration_root* if trusted (#284's
    trust rules; an untrusted discovered project config is skipped, same as
    the CLI), then environment variables. This makes a host's
    ``runtime.plugins.shell.allowed_commands`` pin (and every other host
    setting: adapters, enabled_tools/adapters/plugins, persistence) apply to
    REST runs, and ensures preflight — gated on a non-``None`` config —
    always runs for a non-dry-run REST request. An embedder that passes an
    explicit *config* has that win outright, with no resolution.

    *out_root* is the folder that a request's ``out_path`` writes below.
    Without one, no request can write its state. It has to be apart from
    *orchestration_root*: what callers write must never be a document that
    they can run, nor replace one.
    """

    def __init__(
        self,
        *,
        auth_token: str | None = None,
        allow_unauthenticated: bool = False,
        config: CircuitryConfig | None = None,
        orchestration_root: Path | str | None = None,
        out_root: Path | str | None = None,
    ) -> None:
        if not auth_token and not allow_unauthenticated:
            raise ValueError(
                "RestTriggerService requires auth_token, or "
                "allow_unauthenticated=True to explicitly opt into running "
                "without one."
            )
        # A host entry point, like the CLI and the MCP server — load the
        # same private `.env` `cof setup` writes, or a key entered there
        # never reaches an adapter a triggered run resolves (#348).
        load_user_env()
        self._auth_token = auth_token
        self._orchestration_root = (
            Path(orchestration_root) if orchestration_root is not None else Path.cwd()
        ).resolve()
        self._out_root = real_path(out_root) if out_root is not None else None
        if self._out_root is not None and (
            _is_at_or_below(self._out_root, self._orchestration_root)
            or _is_at_or_below(self._orchestration_root, self._out_root)
        ):
            raise ValueError(
                "'out_root' has to be a folder outside of 'orchestration_root': a "
                "caller could write a document there and run it."
            )
        self._config = (
            config if config is not None else resolve_config(cwd=self._orchestration_root)
        )

    def handle_http_request(
        self,
        *,
        method: str,
        path: str,
        headers: Mapping[str, str],
        body: bytes | str,
    ) -> RestResponse:
        request_id = self._request_id_from_headers(headers)

        if method.upper() != "POST" or path != "/v1/triggers/run":
            return self._response(
                status_code=404,
                request_id=request_id,
                body={"ok": False, "error": "Not found."},
            )

        auth_error = self._validate_auth(headers)
        if auth_error is not None:
            return self._response(
                status_code=401,
                request_id=request_id,
                body={"ok": False, "error": auth_error},
            )

        payload_or_error = self._parse_payload(body)
        if isinstance(payload_or_error, str):
            return self._response(
                status_code=400,
                request_id=request_id,
                body={"ok": False, "error": payload_or_error},
            )
        payload = payload_or_error

        validation_error = self._validate_payload(payload)
        if validation_error is not None:
            return self._response(
                status_code=400,
                request_id=request_id,
                body={"ok": False, "error": validation_error},
            )

        initial_state = self._state_with_trigger_metadata(
            payload=payload, request_id=request_id, path=path
        )

        req = RunRequest(
            orchestration_path=real_path(
                self._orchestration_root / payload["orchestration_path"]
            ),
            state_path=None,
            out_path=(
                real_path(self._out_root / payload["out_path"])
                if self._out_root is not None and payload.get("out_path")
                else None
            ),
            dry_run=bool(payload.get("dry_run", False)),
            validate_only=bool(payload.get("validate_only", False)),
            initial_state=initial_state,
            verbose=bool(payload.get("verbose", False)),
            config=self._config,
        )

        result = run(req)
        runtime = result.state.setdefault("runtime", {})
        trigger = runtime.setdefault("trigger", {})
        trigger.update(
            {
                "interface": "rest",
                "request_id": request_id,
                "status": "succeeded" if result.ok else "failed",
                "completed_at": _now_iso(),
                "error": result.error,
            }
        )

        last_run = runtime.get("last_run")
        run_id = last_run.get("run_id") if isinstance(last_run, dict) else None
        write_error = self._write_state(result)

        if result.ok and write_error is None:
            return self._response(
                status_code=200,
                request_id=request_id,
                body={
                    "ok": True,
                    "status": "succeeded",
                    "run_id": run_id,
                    **_interface_outputs(result),
                    "runtime": {
                        "trigger": trigger,
                        "last_run": runtime.get("last_run"),
                    },
                },
            )

        return self._response(
            status_code=500,
            request_id=request_id,
            body={
                "ok": False,
                "status": "failed",
                "run_id": run_id,
                "error": "\n".join(filter(None, [result.error, write_error])),
                "runtime": {
                    "trigger": trigger,
                    "last_run": runtime.get("last_run"),
                },
            },
        )

    def _write_state(self, result: RunResult) -> str | None:
        """Write the state to the request's ``out_path`` as ``cof run --out``
        does, after a failed run too; what went wrong, or ``None``."""
        if result.out_path is None:
            return None
        # Asked again: a step of the run can have put a link there since.
        if self._out_root is None or not _is_confined(str(result.out_path), self._out_root):
            return (
                "The state was not written: 'out_path' no longer resolves inside the "
                "service's folder for results."
            )
        try:
            result.out_path.parent.mkdir(parents=True, exist_ok=True)
            result.out_path.write_text(dumps_saved_state(result.state) + "\n", encoding="utf-8")
        except OSError as e:
            return f"The state could not be written to 'out_path': {e.strerror or e}"
        return None

    def _validate_auth(self, headers: Mapping[str, str]) -> str | None:
        if not self._auth_token:
            return None

        header_value = _header_value(headers, "authorization")
        expected = f"Bearer {self._auth_token}"
        if header_value != expected:
            return "Unauthorized: bearer token is missing or invalid."
        return None

    def _parse_payload(self, body: bytes | str) -> dict[str, Any] | str:
        raw = body.decode("utf-8") if isinstance(body, bytes) else body
        if not raw.strip():
            return "Request body must be a JSON object."

        try:
            decoded = json.loads(raw)
        except json.JSONDecodeError:
            return "Request body must be valid JSON."

        if not isinstance(decoded, dict):
            return "Request body must be a JSON object."

        return decoded

    def _validate_payload(self, payload: dict[str, Any]) -> str | None:
        orch_path = payload.get("orchestration_path")
        if not isinstance(orch_path, str) or not orch_path.strip():
            return "Field 'orchestration_path' is required and must be a non-empty string."
        if not _is_confined(orch_path, self._orchestration_root):
            return (
                "Field 'orchestration_path' must resolve inside the service's "
                f"orchestration root ({self._orchestration_root})."
            )
        # A caller-supplied nonexistent path is a 400 caller error, the same
        # as the "missing field" case above — without this, FileNotFoundError
        # surfaces through the generic run-failure path as a 500 (#265 part 5).
        if not real_path(self._orchestration_root / orch_path).is_file():
            return f"Field 'orchestration_path' does not exist: {orch_path}"

        if "state" in payload and not isinstance(payload["state"], dict):
            return "Field 'state' must be a JSON object when provided."

        for bool_field in ("dry_run", "validate_only", "verbose"):
            if bool_field in payload and not isinstance(payload[bool_field], bool):
                return f"Field '{bool_field}' must be a boolean when provided."

        if "out_path" in payload:
            out_path = payload["out_path"]
            if not isinstance(out_path, str):
                return "Field 'out_path' must be a string when provided."
            if self._out_root is None:
                return (
                    "Field 'out_path' isn't allowed: this service has no folder for "
                    "results (its owner can set 'out_root')."
                )
            if not _is_confined(out_path, self._out_root):
                return (
                    "Field 'out_path' must resolve inside the service's folder for "
                    f"results ({self._out_root})."
                )
            target = real_path(self._out_root / out_path)
            if out_path and (target == self._out_root or target.is_dir()):
                return f"Field 'out_path' is a folder, not a file: {out_path}"

        return None

    def _state_with_trigger_metadata(
        self, *, payload: dict[str, Any], request_id: str, path: str
    ) -> dict[str, Any]:
        # The caller's `state` payload is caller input: bare root keys are
        # wrapped under the `input` namespace before the run sees them.
        initial_state = migrate_legacy_state(deepcopy(payload.get("state", {})))
        runtime = initial_state.setdefault("runtime", {})
        # The answer's `run_id` is this run's, never one that the caller sent.
        runtime.pop("last_run", None)
        runtime["trigger"] = {
            "interface": "rest",
            "request_id": request_id,
            "path": path,
            "received_at": _now_iso(),
            "status": "started",
            "error": None,
            "completed_at": None,
        }
        return initial_state

    def _response(
        self, *, status_code: int, request_id: str, body: dict[str, Any]
    ) -> RestResponse:
        envelope = {"request_id": request_id, **body}
        return RestResponse(
            status_code=status_code,
            body=envelope,
            headers={
                "content-type": "application/json",
                "x-request-id": request_id,
            },
        )

    def _request_id_from_headers(self, headers: Mapping[str, str]) -> str:
        # A client-supplied value is echoed in the response header and
        # persisted in run state (runtime.trigger.request_id) — bound its
        # length and charset so neither can be used to smuggle oversized or
        # control/header-injection-shaped content through either sink.
        # Anything else (missing, too long, outside the charset) gets a
        # fresh UUID instead of being rejected outright.
        header_request_id = _header_value(headers, "x-request-id")
        if header_request_id and _REQUEST_ID_RE.fullmatch(header_request_id):
            return header_request_id
        return str(uuid4())


def _is_confined(raw: str, root: Path) -> bool:
    """Whether *raw*, a path from *root* or an absolute one, leads to something
    below *root*. A malformed path (e.g. one with an embedded NUL byte) doesn't."""
    try:
        return real_path(root / raw).is_relative_to(root)
    except (OSError, ValueError, NotFollowed):
        return False


def _is_at_or_below(folder: Path, other: Path) -> bool:
    """Whether *folder* is *other* or below it, by whatever name: where a file
    system ignores case, two spellings are one folder."""
    for each in (folder, *folder.parents):
        if each == other:
            return True
        try:
            if each.samefile(other):
                return True
        except OSError:  # One of them isn't there.
            continue
    return False


def _interface_outputs(result: RunResult) -> dict[str, Any]:
    """``outputs``, by the names the document's ``interface.outputs`` declares,
    or nothing when it declares none: a caller isn't the document's owner, so
    the rest of the state stays out of the answer."""
    if not result.declared_outputs:
        return {}
    outputs = {
        name: _resolve_dot_path(result.state, path)
        for name, path in result.declared_outputs.items()
    }
    # As JSON has them, like the state that `--json` prints.
    return {"outputs": json.loads(dumps_saved_state(outputs))}


def _header_value(headers: Mapping[str, str], name: str) -> str | None:
    for key, value in headers.items():
        if key.lower() == name.lower() and isinstance(value, str):
            return value
    return None


def _now_iso() -> str:
    return datetime.now(timezone.utc).isoformat()
