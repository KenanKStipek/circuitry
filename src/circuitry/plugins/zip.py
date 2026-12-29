"""Zip archive tool plugin via stdlib zipfile.

Refuses absolute or ``..``-containing entries on extract (zip-slip).
"""

from __future__ import annotations

import zipfile
from dataclasses import dataclass
from pathlib import Path
from typing import Any

from ..core.prompt_files import followed, leads_into
from ..preflight import CheckResult
from .base import ToolResult
from .tool_params import Mode, Param, ToolParams


def _safe_member_path(name: str, dest: Path) -> Path:
    if name.startswith("/") or ".." in Path(name).parts:
        raise ValueError(f"zip: refusing unsafe member path {name!r}")
    dest = followed(dest)
    target = dest / name
    if not leads_into(target, dest):
        raise ValueError(f"zip: refusing escape for {name!r}")
    return target


PARAMS = ToolParams(
    group="Files and archives",
    about="Packs and unpacks zip archives.",
    modes=(
        Mode("create", "Packs files and folders into a new archive."),
        Mode("extract", "Unpacks an archive."),
        Mode("list", "Gives the names of what is in an archive."),
    ),
    default_mode="create",
    takes=(
        Param("archive", "text", "The path of the archive.", needed=True),
        Param("sources", "list[text]", "The paths of what to pack.", modes=("create",), needed=True),
        Param("arcnames", "list[text]", "What to call each of the `sources` in the archive, in the same order.", modes=("create",), default_about="the last part of each path"),
        Param("destination", "text", "The folder to unpack into.", modes=("extract",), default=".", takes_too=("any",)),
    ),
    example="""
- type: tool
  name: unpacked
  provider: zip
  params:
    mode: extract
    archive: photos.zip
    destination: photos
""",
)


@dataclass(frozen=True)
class ZipPlugin:
    name: str = "zip"

    def execute(
        self,
        *,
        params: dict[str, Any],
        timeout_seconds: int = 300,
    ) -> ToolResult:
        del timeout_seconds
        mode = str(params.get("mode") or "create").lower()
        archive_param = params.get("archive")
        if not isinstance(archive_param, str) or not archive_param:
            raise ValueError("zip requires params['archive'].")
        archive = Path(archive_param).expanduser()

        if mode == "create":
            sources = params.get("sources") or []
            if not isinstance(sources, list) or not sources:
                raise ValueError("zip: create requires params['sources'] non-empty.")
            arcnames = params.get("arcnames")
            if arcnames is not None and (
                not isinstance(arcnames, list) or len(arcnames) != len(sources)
            ):
                raise ValueError(
                    "zip: arcnames must be same-length list as sources."
                )
            archive.parent.mkdir(parents=True, exist_ok=True)
            with zipfile.ZipFile(archive, "w", zipfile.ZIP_DEFLATED) as zf:
                for i, src in enumerate(sources):
                    src_path = Path(src).expanduser()
                    arcname = arcnames[i] if arcnames else src_path.name
                    if src_path.is_dir():
                        for sub in src_path.rglob("*"):
                            if sub.is_file():
                                zf.write(
                                    sub,
                                    arcname=str(Path(arcname) / sub.relative_to(src_path)),
                                )
                    else:
                        zf.write(src_path, arcname=arcname)
            return ToolResult(
                value=str(archive),
                raw={"sources": len(sources)},
                stdout=None, stderr=None, exit_code=None,
            )

        if mode == "list":
            with zipfile.ZipFile(archive, "r") as zf:
                names = zf.namelist()
            return ToolResult(
                value=names, raw={"count": len(names)},
                stdout=None, stderr=None, exit_code=None,
            )

        if mode == "extract":
            dest_param = params.get("destination") or "."
            dest = Path(str(dest_param)).expanduser()
            dest.mkdir(parents=True, exist_ok=True)
            extracted: list[str] = []
            with zipfile.ZipFile(archive, "r") as zf:
                for name in zf.namelist():
                    _safe_member_path(name, dest)
                    extracted.append(name)
                zf.extractall(dest)
            return ToolResult(
                value=str(dest), raw={"extracted": extracted},
                stdout=None, stderr=None, exit_code=None,
            )

        raise ValueError(f"zip: unknown mode {mode!r}")

    def check(self) -> CheckResult:
        return CheckResult(ok=True, missing=[])
