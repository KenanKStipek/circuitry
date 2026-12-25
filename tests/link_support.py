"""A link that can't be read, though the system opens what is behind it."""

from __future__ import annotations

import errno
import os
import sys
from pathlib import Path

import pytest


def forbid_reading(link: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    """Take *link*'s permissions away, which links have on macOS. Elsewhere,
    only ``os.readlink`` says so."""
    if sys.platform == "darwin":
        os.lchmod(link, 0)
        return
    readlink = os.readlink

    def refuses(path: str | os.PathLike[str], **more: int) -> str:
        if os.fspath(path) == str(link):
            raise PermissionError(errno.EACCES, os.strerror(errno.EACCES), str(link))
        return readlink(path, **more)

    monkeypatch.setattr(os, "readlink", refuses)
