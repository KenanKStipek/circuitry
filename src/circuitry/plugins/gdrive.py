"""Google Drive tool plugin via google-api-python-client.

Optional deps: ``google-api-python-client``, ``google-auth``. Install
with ``pip install circuitry-cof[gdrive]``.

Auth: ``GOOGLE_APPLICATION_CREDENTIALS`` pointing to a service-account
JSON file. Drive scope:
``https://www.googleapis.com/auth/drive``.
"""

from __future__ import annotations

import importlib.util
import os
from dataclasses import dataclass
from io import BytesIO
from pathlib import Path
from typing import Any

from ..preflight import CheckResult
from .base import ToolResult, _as_int, _of_kind
from .tool_params import WRITTEN_AS_TEXT, Mode, Param, ToolParams

_SCOPES = ("https://www.googleapis.com/auth/drive",)


def _service(timeout_seconds: int) -> Any:
    from google.oauth2 import service_account  # type: ignore[import-not-found]
    from googleapiclient.discovery import build  # type: ignore[import-not-found]

    creds_path = os.environ.get("GOOGLE_APPLICATION_CREDENTIALS", "")
    if not creds_path:
        raise RuntimeError("gdrive: GOOGLE_APPLICATION_CREDENTIALS not set.")
    creds = service_account.Credentials.from_service_account_file(
        creds_path, scopes=list(_SCOPES)
    )
    return build("drive", "v3", credentials=creds, cache_discovery=False)


PARAMS = ToolParams(
    group="Messages and services",
    about="Reads and writes Google Drive.",
    modes=(
        Mode("list", "Gives the names and ids of files."),
        Mode("upload", "Puts a file from this computer into Drive."),
        Mode("download", "Saves a file from Drive on this computer."),
        Mode("delete", "Deletes a file in Drive."),
    ),
    default_mode="list",
    takes=(
        Param("query", "text", "Which files, in Drive's own search language, such as `name contains 'report'`.", modes=("list",), default_about="all that the account can see"),
        Param("page_size", "int", "How many files to give at most.", modes=("list",), default=50),
        Param("path", "text", "The path of the file to upload.", modes=("upload",), needed=True),
        Param("name", "text", "What to call it in Drive.", modes=("upload",), default_about="its own name", takes_too=WRITTEN_AS_TEXT, strict=True),
        Param("parent_id", "text", "The id of the folder in Drive to put it in.", modes=("upload",), default_about="the top folder"),
        Param("mime_type", "text", "What kind of file it is, such as `application/pdf`.", modes=("upload",), default_about="found out from its name", leaves_out=True),
        Param("file_id", "text", "Which file: the `id` that `list` gives.", modes=("download", "delete"), needed=True),
        Param("destination", "text", "The path to save the file at.", modes=("download",), needed=True),
    ),
    extra="gdrive",
    keys=("GOOGLE_APPLICATION_CREDENTIALS",),
    setup="The variable has the path of the key file of a Google service account, and the files have to be shared with that account.",
    example="""
- type: tool
  name: put_in_drive
  provider: gdrive
  params:
    mode: upload
    path: report.pdf
""",
)


@dataclass(frozen=True)
class GDrivePlugin:
    name: str = "gdrive"

    def execute(
        self,
        *,
        params: dict[str, Any],
        timeout_seconds: int = 300,
    ) -> ToolResult:
        try:
            import googleapiclient  # type: ignore[import-not-found]
            del googleapiclient
        except ImportError as exc:
            raise RuntimeError(
                "gdrive: google-api-python-client not installed. "
                "Install with: pip install google-api-python-client google-auth"
            ) from exc
        from googleapiclient.http import (  # type: ignore[import-not-found]
            MediaFileUpload,
            MediaIoBaseDownload,
        )

        mode = str(params.get("mode") or "list").lower()
        query = parent_id = None
        if mode == "list":
            query = _of_kind(params.get("query"), str, param="gdrive: params['query']")
        elif mode == "upload":
            parent_id = _of_kind(params.get("parent_id"), str, param="gdrive: params['parent_id']")
        service = _service(int(timeout_seconds))

        if mode == "list":
            kwargs: dict[str, Any] = {
                "pageSize": _as_int(params.get("page_size"), param="gdrive: params['page_size']") or 50,
                "fields": "files(id,name,mimeType,size,modifiedTime,parents)",
            }
            if query is not None:
                kwargs["q"] = query
            response = service.files().list(**kwargs).execute()
            value: Any = response.get("files") or []

        elif mode == "upload":
            path = params.get("path")
            if not isinstance(path, str) or not path:
                raise ValueError("gdrive upload requires params['path'].")
            local = Path(path).expanduser()
            metadata: dict[str, Any] = {"name": params.get("name") or local.name}
            if parent_id is not None:
                metadata["parents"] = [parent_id]
            mime = params.get("mime_type")
            media = MediaFileUpload(
                str(local), mimetype=str(mime) if isinstance(mime, str) else None
            )
            value = service.files().create(
                body=metadata, media_body=media, fields="id,name,webViewLink"
            ).execute()

        elif mode == "download":
            file_id = params.get("file_id")
            destination = params.get("destination")
            if not isinstance(file_id, str) or not file_id:
                raise ValueError("gdrive download requires params['file_id'].")
            if not isinstance(destination, str) or not destination:
                raise ValueError("gdrive download requires params['destination'].")
            request = service.files().get_media(fileId=file_id)
            buf = BytesIO()
            downloader = MediaIoBaseDownload(buf, request)
            done = False
            while not done:
                _status, done = downloader.next_chunk()
            dst = Path(destination).expanduser()
            dst.parent.mkdir(parents=True, exist_ok=True)
            dst.write_bytes(buf.getvalue())
            value = {"path": str(dst), "bytes": len(buf.getvalue())}

        elif mode == "delete":
            file_id = params.get("file_id")
            if not isinstance(file_id, str) or not file_id:
                raise ValueError("gdrive delete requires params['file_id'].")
            service.files().delete(fileId=file_id).execute()
            value = {"deleted": file_id}

        else:
            raise ValueError(f"gdrive: unknown mode {mode!r}")

        return ToolResult(
            value=value, raw={"mode": mode},
            stdout=None, stderr=None, exit_code=None,
        )

    def check(self) -> CheckResult:
        missing: list[str] = []
        if importlib.util.find_spec("googleapiclient") is None:
            missing.append("library:google-api-python-client")
        try:
            has_oauth2 = importlib.util.find_spec("google.oauth2") is not None
        except ModuleNotFoundError:
            has_oauth2 = False
        if not has_oauth2:
            missing.append("library:google-auth")
        if not os.environ.get("GOOGLE_APPLICATION_CREDENTIALS"):
            missing.append("env:GOOGLE_APPLICATION_CREDENTIALS")
        if missing:
            return CheckResult(ok=False, missing=missing)
        return CheckResult(ok=True, missing=[])
