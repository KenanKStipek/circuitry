"""Files of which nobody ever finds half: each is written under another name beside its
place, and then renamed.

:func:`write_whole` is for a file that the user has named, which can be anything:
``--out``. :func:`replace_file` is for the files that are Circuitry's own. electricity has
a port in ``electricity-platform/src/private_files``.
"""

from __future__ import annotations

import contextlib
import errno
import os
import secrets
import stat
import sys
import time
from collections.abc import Callable
from pathlib import Path

_PATIENCE_S = 2.0
_POLL_S = 0.05
#: What was there can only be lost if it is written over when there is no room, or the disk fails.
_NO_ROOM = frozenset({errno.ENOSPC, errno.EDQUOT, errno.EFBIG, errno.EIO})
#: As many links as Linux follows.
_MAX_LINKS = 40
#: Another program can replace the file just when this one looks what is there.
_MAX_TRIES = 100


def patiently(change: Callable[[], object]) -> None:
    """On Windows a file that somebody reads can't be replaced or renamed."""
    deadline = time.monotonic() + _PATIENCE_S
    while True:
        try:
            change()
            return
        except PermissionError:
            if os.name == "posix" or time.monotonic() >= deadline:
                raise
        time.sleep(_POLL_S)


def replace_file(
    path: Path,
    text: str,
    *,
    mode: int = 0o600,
    owned_as: os.stat_result | None = None,
    lasts: bool = False,
) -> None:
    """Puts a new file with *text* where *path* is, in one step.

    It has the permissions *mode*, less those that the umask takes away; or the owner and
    the permissions of *owned_as*, before it gets its name. If it *lasts*, it is on the
    disk by then. Nobody can have put a link where it is written: the name is random, and
    the file must be a new one.
    """
    beside = path.with_name(f".{path.name}.{secrets.token_hex(8)}.tmp")
    flags = os.O_WRONLY | os.O_CREAT | os.O_EXCL | getattr(os, "O_BINARY", 0)
    file = os.open(beside, flags, mode if owned_as is None else 0o600)
    try:
        with os.fdopen(file, "w", encoding="utf-8") as stream:
            stream.write(text)
            stream.flush()
            if owned_as is not None and os.name == "posix":
                _own_as(file, owned_as)
            if lasts:
                os.fsync(file)
        patiently(lambda: os.replace(beside, path))
    except BaseException:
        with contextlib.suppress(OSError):
            beside.unlink()
        raise


def _own_as(file: int, before: os.stat_result) -> None:
    now = os.fstat(file)
    if (now.st_uid, now.st_gid) != (before.st_uid, before.st_gid):
        os.fchown(file, before.st_uid, before.st_gid)
    if _has_access_list(file):
        raise OSError(errno.ENOTSUP, "The folder gives its new files an access control list")
    os.fchmod(file, stat.S_IMODE(before.st_mode))


def _has_access_list(file: int | Path) -> bool:
    """Whether Linux keeps an access control list for *file*, or doesn't say. The group's
    part of its permissions is then what anybody in the list can have at most: without the
    list, or with another one, they would be for others than before."""
    if sys.platform == "linux":
        try:
            os.getxattr(file, "system.posix_acl_access")
        except OSError as exc:
            return exc.errno not in (errno.ENODATA, errno.ENOTSUP)
        return True
    return False


def write_whole(path: Path, text: str) -> None:
    """Writes *text* to *path*: whoever ends the program meanwhile leaves the old file or
    the new one.

    A link stays, and the file behind it is replaced. A file that is there keeps its owner
    and its permissions, and a new one gets the usual ones. What can't be replaced is
    written in place: a device, a pipe, a file in a folder where none may be created, one
    with an access control list. But when the disk is full, the old file stays. An ``OSError`` names *path*.
    """
    path.parent.mkdir(parents=True, exist_ok=True)
    try:
        if _replaced(path, text):
            return
    except OSError as exc:
        if exc.errno in _NO_ROOM:
            raise OSError(exc.errno, exc.strerror, str(path)) from exc
    try:
        path.write_text(text, encoding="utf-8")
    except OSError as exc:
        # An error of the writing itself has no name in it.
        exc.filename = str(path)
        raise


def _replaced(path: Path, text: str) -> bool:
    for _ in range(_MAX_TRIES):
        file = _file_behind(path)
        if file is None:
            return False
        try:
            # Through *path*: the system may refuse to follow a link that another user has made.
            before = os.stat(path)
            if os.name == "posix":
                os.close(os.open(path, os.O_WRONLY))
            is_the_same = os.path.samestat(before, os.lstat(file))
        except FileNotFoundError:
            replace_file(file, text, mode=0o666, lasts=True)
            return True
        if is_the_same:
            if _has_access_list(file):
                return False
            replace_file(file, text, owned_as=before, lasts=True)
            return True
    return False


def _file_behind(path: Path) -> Path | None:
    """The file to which the links from *path* lead, which needn't be there yet. None if
    something else is there, or a link of the system's own to what a program has open:
    ``/dev/stdout``."""
    for _ in range(_MAX_LINKS):
        folder = Path(os.path.realpath(path.parent))
        path = folder / path.name
        try:
            found = os.lstat(path)
        except FileNotFoundError:
            return path
        if not stat.S_ISLNK(found.st_mode):
            return path if stat.S_ISREG(found.st_mode) else None
        if folder.parts[:2] in (("/", "dev"), ("/", "proc")):
            return None
        path = folder / os.readlink(path)
    return None


def why_not_written(path: Path) -> str | None:
    """Why :func:`write_whole` can't write to *path*, as far as that shows without trying,
    or None. A pipe or a device isn't opened: that can wait, or do something."""
    try:
        found = os.stat(path)
    except FileNotFoundError:
        return _why_not_made(path)
    except OSError as exc:
        return exc.strerror
    if stat.S_ISDIR(found.st_mode):
        return os.strerror(errno.EISDIR)
    if stat.S_ISREG(found.st_mode):
        try:
            os.close(os.open(path, os.O_WRONLY))
        except OSError as exc:
            return exc.strerror
    return None


def _why_not_made(path: Path) -> str | None:
    file = _file_behind(path)
    folder = path.parent if file is None else file.parent
    if not path.is_symlink():
        # The folders that aren't there are made with the file.
        while not folder.exists() and folder != folder.parent:
            folder = folder.parent
    if not folder.exists():
        return os.strerror(errno.ENOENT)
    if not folder.is_dir():
        return os.strerror(errno.ENOTDIR)
    if not os.access(folder, os.W_OK | os.X_OK):
        return os.strerror(errno.EACCES)
    return None
