"""The questions that wait for a person, as files that other programs answer.

A run that has to ask makes a folder of its own, with a folder in it for each
question that waits. Whoever shows a question reads it there (:func:`waiting_runs`)
and answers it with :func:`send`; the run looks for the answer, and takes or
refuses it (:class:`OpenQuestion`). A file is written under another name first, so
that nobody reads half of it, and an answer gets its name only if there is none
yet, so that one of several counts. A run is there as long as it holds the lock in
its folder. Nothing is ever removed that isn't of this format: the folder can be one in
which the user has other things. electricity has a port in ``electricity-ask/src/folder.rs``: whatever
one of the two writes, the other reads.
"""

from __future__ import annotations

import contextlib
import json
import os
import re
import secrets
import stat
import sys
import threading
import time
from collections.abc import Callable, Iterator, Mapping, Sequence
from dataclasses import dataclass, field
from datetime import datetime, timedelta, timezone
from pathlib import Path
from typing import Any, ClassVar, Literal

#: Of the files here. A reader leaves those of a newer version alone.
VERSION = 1
#: How far ahead whoever is typing holds the countdown.
HOLD = timedelta(minutes=5)
_MAX_FILE_BYTES = 64 * 1024 * 1024
#: After that, a file that isn't whole stays so: whoever wrote it has died.
_WRITTEN_WITHIN_S = 5.0
_POLL_S = 0.05
_PATIENCE_S = 2.0
_MAX_FROM = 40

#: All that a run's folder has besides those of its questions. `run.json` goes last: as
#: long as it is there, somebody else removes what one that has died has left.
_FILES_OF_RUN = ("lock", "run.json")
#: `question.json` goes first: without it, nobody waits for an answer.
_FILES_OF_QUESTION = ("question.json", "answer.json", "refused.json", "clock.json", "hold.json")
#: The other name under which a file is written.
_UNFINISHED = re.compile(r"\.[0-9a-f]{16}")
#: The folder of a question. One with a dot before it has its answer.
_NUMBERED = re.compile(r"[1-9][0-9]*")
#: For so long, whoever has sent an answer may still look what has become of it.
_IS_READ_WITHIN_S = 60.0

NEWER_VERSION = "This question is of a newer version of Circuitry. Answer it with that one."
_WAS_CLOSED = "the run doesn't wait for this answer any more"


class FolderError(ValueError):
    """Why the folder for questions can't be used."""


class QuestionGone(Exception):
    """The question has its answer, or its run has ended."""


def questions_dir() -> Path:
    given = os.environ.get("CIRCUITRY_QUESTIONS_DIR")
    if given:
        return Path(given).absolute()
    state = os.environ.get("XDG_STATE_HOME")
    base = Path(state) if state and os.path.isabs(state) else Path.home() / ".local" / "state"
    return base / "circuitry" / "questions"


def timestamp(at: datetime | None = None) -> str:
    return (at or datetime.now(timezone.utc)).isoformat(timespec="microseconds")


def _check_private(folder: Path) -> None:
    """Raise :class:`FolderError` unless *folder* is the user's own, and closed to
    others. On Windows it is private by where it is."""
    try:
        link, found = os.lstat(folder), os.stat(folder)
    except OSError as exc:
        raise unusable(exc, folder) from exc
    if not stat.S_ISDIR(found.st_mode):
        raise _unusable(f"{folder} isn't a folder.")
    if os.name != "posix":
        return
    if {link.st_uid, found.st_uid} != {os.geteuid()}:
        raise _unusable(
            f"{folder} belongs to another user. Set CIRCUITRY_QUESTIONS_DIR to a folder of your own."
        )
    if found.st_mode & 0o077:
        raise _unusable(f"Other users can open {folder}. Run: chmod 700 '{folder}'")


def _unusable(why: str) -> FolderError:
    return FolderError(f"The folder for questions can't be used: {why}")


def unusable(exc: OSError, folder: Path) -> FolderError:
    return _unusable(f"{exc.strerror}: {folder}")


def _new_file(path: Path, data: bytes) -> None:
    """Raises ``FileExistsError`` if there is one, and leaves none that isn't whole."""
    flags = os.O_WRONLY | os.O_CREAT | os.O_EXCL | getattr(os, "O_BINARY", 0)
    with open(os.open(path, flags, 0o600), "wb") as file:
        try:
            file.write(data)
            file.flush()
        except BaseException:
            _unlink(path)
            raise


def _unlink(path: Path) -> None:
    with contextlib.suppress(OSError):
        path.unlink()


def _is_folder(path: Path) -> bool:
    """Whether it is one itself, and no link to one."""
    try:
        found = os.lstat(path)
    except OSError:
        return False
    is_link = getattr(found, "st_file_attributes", 0) & stat.FILE_ATTRIBUTE_REPARSE_POINT
    return stat.S_ISDIR(found.st_mode) and not is_link


def _remove(folder: Path, names: Sequence[str]) -> None:
    """The files with these *names* go, and those that were never finished. The folder
    goes only if there was nothing else in it."""
    if not _is_folder(folder):
        return
    for child in _children(folder):
        if _UNFINISHED.fullmatch(child.name):
            _unlink(child)
    for name in names:
        _unlink(folder / name)
    with contextlib.suppress(OSError):
        folder.rmdir()


def _remove_question(folder: Path) -> None:
    _remove(folder, _FILES_OF_QUESTION)


def _remove_run(folder: Path) -> None:
    """For the folder of a run that has ended. It stays as long as somebody may look
    there what has become of their answer: they remove it then."""
    if not _is_folder(folder):
        return
    asked = [child for child in _children(folder) if _NUMBERED.fullmatch(child.name.removeprefix("."))]
    if any(_may_be_read(question) for question in asked):
        return
    for question in asked:
        _remove_question(question)
    _remove(folder, _FILES_OF_RUN)


def _may_be_read(question: Path) -> bool:
    for name in ("answer.json", "refused.json") if _is_folder(question) else ():
        with contextlib.suppress(OSError):
            if abs(time.time() - os.lstat(question / name).st_mtime) < _IS_READ_WITHIN_S:
                return True
    return False


@contextlib.contextmanager
def _under_another_name(folder: Path, data: Mapping[str, Any]) -> Iterator[tuple[Path, bytes]]:
    text = json.dumps(data).encode()
    path = folder / f".{secrets.token_hex(8)}"
    try:
        _new_file(path, text)
        yield path, text
    finally:
        _unlink(path)


def _patiently(change: Callable[[], object]) -> None:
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


def _put(folder: Path, name: str, data: Mapping[str, Any]) -> None:
    with _under_another_name(folder, data) as (written, _text):
        _patiently(lambda: os.replace(written, folder / name))


def _put_first(folder: Path, name: str, data: Mapping[str, Any]) -> bool:
    """Whether it is there now: False if another one was there before."""
    with _under_another_name(folder, data) as (written, text):
        try:
            os.link(written, folder / name)
        except FileExistsError:
            return False
        except FileNotFoundError:
            raise
        except OSError:
            # A disk without hard links. Others may see half of this one.
            try:
                _new_file(folder / name, text)
            except FileExistsError:
                return False
    return True


@dataclass(frozen=True)
class _Unread:
    """A file that is there, and has nothing that can be read."""

    why: str
    #: When it was last written, if that may still go on.
    changed: float | None = None


def _read(path: Path) -> dict[str, Any] | _Unread | None:
    """None if it isn't there."""
    flags = os.O_RDONLY | getattr(os, "O_NOFOLLOW", 0) | getattr(os, "O_NONBLOCK", 0)
    try:
        fd = os.open(path, flags | getattr(os, "O_BINARY", 0))
    except (FileNotFoundError, NotADirectoryError):
        return None
    except OSError as exc:
        return _Unread("it is a link" if path.is_symlink() else f"it can't be read: {exc.strerror}")
    found = os.fstat(fd)
    if not stat.S_ISREG(found.st_mode):
        os.close(fd)
        return _Unread("it isn't a file")
    with open(fd, "rb") as file:
        if found.st_size > _MAX_FILE_BYTES:
            return _Unread("it is longer than 64 MiB")
        text = file.read()
    try:
        data = json.loads(text.decode("utf-8"))
    except (ValueError, RecursionError):
        return _Unread("it isn't JSON", changed=found.st_mtime)
    return data if isinstance(data, dict) else _Unread("it isn't a JSON object")


class _Lock:
    """Held as long as this process lives, whatever it has started."""

    #: What a forked child has to close: it would hold them as well.
    _held: ClassVar[set[_Lock]] = set()

    def __init__(self, path: Path) -> None:
        self._fd: int | None = os.open(path, os.O_RDWR | os.O_CREAT, 0o600)
        if not _try_lock(self._fd, shared=False):
            raise _unusable(f"another program holds {path}.")
        _Lock._held.add(self)

    def release(self) -> None:
        _Lock._held.discard(self)
        fd, self._fd = self._fd, None
        if fd is not None:
            os.close(fd)

    @classmethod
    def release_all(cls) -> None:
        for lock in list(cls._held):
            lock.release()


if hasattr(os, "register_at_fork"):
    os.register_at_fork(after_in_child=_Lock.release_all)


if sys.platform != "win32":
    import fcntl

    def _try_lock(fd: int, *, shared: bool) -> bool:
        try:
            fcntl.flock(fd, (fcntl.LOCK_SH if shared else fcntl.LOCK_EX) | fcntl.LOCK_NB)
        except BlockingIOError:
            return False
        return True
else:

    import msvcrt

    def _try_lock(fd: int, *, shared: bool) -> bool:
        del shared
        os.lseek(fd, 0, os.SEEK_SET)
        try:
            msvcrt.locking(fd, msvcrt.LK_NBLCK, 1)
        except OSError:
            return False
        return True


def _is_held(path: Path) -> bool:
    try:
        fd = os.open(path, os.O_RDWR | getattr(os, "O_NOFOLLOW", 0))
    except OSError:
        return False
    try:
        return not _try_lock(fd, shared=True)
    except OSError:
        # A disk without locks: it isn't known to be gone.
        return True
    finally:
        os.close(fd)


# --- The run -----------------------------------------------------------------


class QuestionsOfRun:
    """The folder of one run, which is made for its first question. *about* gives
    what ``run.json`` has, besides what is known here."""

    def __init__(self, run_id: str, about: Callable[[], Mapping[str, Any]]) -> None:
        self.run_id = run_id
        self._about = about
        self._folder: Path | None = None
        self._lock: _Lock | None = None
        self._count = 0
        self._making = threading.Lock()

    def ask(self, question: Mapping[str, Any]) -> OpenQuestion:
        """*question* is what ``question.json`` has, besides its version and id."""
        with self._making:
            try:
                run = self._folder or self._make()
                self._count += 1
                folder = run / str(self._count)
                _make_folder(folder)
                identified = {"v": VERSION, "id": f"{self.run_id}/{self._count}", **question}
                _put(folder, "question.json", identified)
            except OSError as exc:
                raise unusable(exc, self._folder or questions_dir()) from exc
        return OpenQuestion(folder, identified["id"])

    def _make(self) -> Path:
        parent = questions_dir()
        parent.parent.mkdir(parents=True, exist_ok=True)
        with contextlib.suppress(FileExistsError):
            _make_folder(parent)
        _check_private(parent)
        waiting_runs()  # Which removes what others have left.
        folder = parent / self.run_id
        lock = None
        _make_folder(folder)
        try:
            lock = _Lock(folder / "lock")
            # After the lock: a run that has this file, and doesn't hold its lock, is gone.
            about = {"v": VERSION, "run_id": self.run_id, **self._about(), "pid": os.getpid()}
            _put(folder, "run.json", about)
        except BaseException:
            if lock is not None:
                lock.release()
            _remove_run(folder)
            raise
        self._folder, self._lock = folder, lock
        return folder

    def close(self) -> None:
        """The folder goes, unless somebody has yet to read why their answer wasn't
        taken: they remove it."""
        folder, self._folder = self._folder, None
        lock, self._lock = self._lock, None
        if folder is None:
            return
        # In this order: whoever has read it removes it, and then looks for the lock.
        if lock is not None:
            lock.release()
        _remove_run(folder)


def _make_folder(folder: Path) -> None:
    folder.mkdir(mode=0o700)


def _children(folder: Path) -> list[Path]:
    try:
        return list(folder.iterdir())
    except OSError:
        return []


@dataclass(frozen=True)
class Sent:
    """An answer that somebody has sent."""

    given: Any
    source: str
    at: str
    #: Why it can't be read.
    unread: str | None = None

    def as_file(self) -> dict[str, Any]:
        return {"v": VERSION, "answer": self.given, "from": self.source, "at": self.at}

    def is_in(self, file: Any) -> bool:
        return isinstance(file, dict) and (file.get("from"), file.get("at")) == (self.source, self.at)


class OpenQuestion:
    """A question of this run."""

    def __init__(self, folder: Path, question_id: str) -> None:
        self.folder = folder
        self.id = question_id
        self._is_open = True

    def is_there(self) -> bool:
        """False if somebody has removed its folder."""
        return os.path.exists(self.folder / "question.json")

    def answer(self) -> Sent | None:
        """The answer that is there. It has to be taken or refused."""
        found = _read(self.folder / "answer.json")
        if found is None:
            return None
        if isinstance(found, _Unread):
            if found.changed is not None and abs(time.time() - found.changed) < _WRITTEN_WITHIN_S:
                return None
            return Sent(None, "", "", unread=found.why)
        source, at = found.get("from"), found.get("at")
        sent = Sent(
            found.get("answer"),
            source if isinstance(source, str) else "",
            at if isinstance(at, str) else "",
        )
        if found.get("v") != VERSION:
            why = f"it is of version {json.dumps(found.get('v'))}, and this run reads version {VERSION}"
        elif "answer" not in found:
            why = "it has no 'answer'"
        elif not sent.source or len(sent.source) > _MAX_FROM or not sent.source.isprintable():
            why = "its 'from' has to say where it comes from"
        else:
            return sent
        return Sent(sent.given, sent.source, sent.at, unread=why)

    def send(self, answer: Any, *, source: str) -> bool:
        """An answer of the run's own, from its terminal or its countdown. False if
        there is one already."""
        return _put_first(self.folder, "answer.json", Sent(answer, source, timestamp()).as_file())

    def refuse(self, sent: Sent, errors: Sequence[str]) -> None:
        """The question stays open."""
        _put(self.folder, "refused.json", {**sent.as_file(), "errors": list(errors)})
        _unlink(self.folder / "answer.json")

    def take(self) -> None:
        """The question goes, and with it the answer, which counts."""
        self._is_open = False
        gone = self.folder.with_name(f".{self.folder.name}")
        try:
            _patiently(lambda: self.folder.rename(gone))
        except OSError:
            gone = self.folder
        _remove_question(gone)

    def close(self) -> None:
        """Nobody waits for it any more. Whoever has sent an answer in this moment
        reads that it wasn't taken."""
        if not self._is_open:
            return
        try:
            if self.send(None, source="run"):
                self.take()
                return
            sent = self.answer() or Sent(None, "", "")
            self.refuse(sent, [_WAS_CLOSED])
            self._is_open = False
            _unlink(self.folder / "question.json")
        except OSError:
            self.take()

    def write_clock(self, remaining_ms: int, *, stands: bool) -> None:
        _put(self.folder, "clock.json", {"remaining_ms": remaining_ms, "at": timestamp(), "stands": stands})

    def is_held(self) -> bool:
        """If somebody is typing an answer."""
        found = _read(self.folder / "hold.json")
        until = _moment(found.get("until")) if isinstance(found, dict) else None
        if until is None:
            return False
        # One further ahead is of a clock that was set back.
        return timedelta() < until - datetime.now(timezone.utc) <= HOLD + timedelta(minutes=1)


def _moment(text: Any) -> datetime | None:
    try:
        at = datetime.fromisoformat(text.replace("Z", "+00:00"))
    except (AttributeError, ValueError):
        return None
    return at if at.tzinfo is not None else None


# --- Whoever answers -----------------------------------------------------------


@dataclass(frozen=True)
class WaitingQuestion:
    folder: Path
    #: What ``question.json`` has.
    data: dict[str, Any]

    @property
    def is_of_a_newer_version(self) -> bool:
        return not _is_known(self.data)

    def remaining_ms(self) -> tuple[int, bool] | None:
        """How long the countdown still takes, and if it stands. None without one."""
        clock = _read(self.folder / "clock.json")
        if not isinstance(clock, dict):
            return None
        at, remaining, stands = _moment(clock.get("at")), clock.get("remaining_ms"), clock.get("stands") is True
        if at is None or not isinstance(remaining, int):
            return None
        passed = timedelta() if stands else max(timedelta(), datetime.now(timezone.utc) - at)
        return max(0, remaining - round(passed.total_seconds() * 1000)), stands


@dataclass(frozen=True)
class WaitingRun:
    folder: Path
    #: What ``run.json`` has.
    data: dict[str, Any]
    questions: list[WaitingQuestion] = field(default_factory=list)

    def is_there(self) -> bool:
        return _is_held(self.folder / "lock")


def _is_known(data: Mapping[str, Any]) -> bool:
    return type(data.get("v")) is int and data["v"] == VERSION


def waiting_runs() -> list[WaitingRun]:
    """The runs that are there and have a question open, the oldest first. The
    folder of one that isn't there any more is removed, unless it is of another
    version. What isn't the folder of a run is left alone."""
    parent = questions_dir()
    try:
        os.stat(parent)
    except FileNotFoundError:
        return []
    except OSError as exc:
        raise unusable(exc, parent) from exc
    _check_private(parent)
    runs = []
    for folder in _children(parent):
        about = _read(folder / "run.json") if _is_folder(folder) else None
        if not isinstance(about, dict) or about.get("run_id") != folder.name:
            continue
        run = WaitingRun(folder, about)
        if not run.is_there():
            if _is_known(about):
                _remove_run(folder)
            continue
        numbered = sorted(
            (child for child in _children(folder) if _NUMBERED.fullmatch(child.name) and _is_folder(child)),
            key=lambda it: int(it.name),
        )
        for child in numbered:
            question = _read(child / "question.json")
            if isinstance(question, dict):
                run.questions.append(WaitingQuestion(child, question))
        if run.questions:
            runs.append(run)
    return sorted(runs, key=lambda run: (str(run.data.get("started_at")), run.folder.name))


@dataclass(frozen=True)
class Outcome:
    """What became of an answer that was sent. ``another``: somebody else was
    faster. ``gone``: the run has ended without taking it. ``waits``: the run
    hasn't looked at it yet."""

    kind: Literal["taken", "refused", "another", "gone", "waits"]
    errors: tuple[str, ...] = ()


def _has_gone(folder: Path, exc: OSError) -> bool:
    """Whether a file couldn't be written because the *folder* isn't there any more.
    macOS says "Invalid argument" of one that goes at the same moment."""
    if isinstance(exc, (FileNotFoundError, NotADirectoryError)):
        return True
    try:
        os.lstat(folder)
    except FileNotFoundError:
        return True
    except OSError:
        pass
    return False


def _has_been_refused(folder: Path) -> bool:
    """Whether the answer in the way is one that its run has refused: it says so
    first and then clears the answer away, and the question is open again."""
    there = _read(folder / "answer.json")
    if there is None:
        return True
    refused = _read(folder / "refused.json")
    return (
        isinstance(there, dict)
        and isinstance(refused, dict)
        and (there.get("from"), there.get("at")) == (refused.get("from"), refused.get("at"))
    )


def send(run: WaitingRun, question: WaitingQuestion, answer: Any, *, source: str, wait_s: float = 10) -> Outcome:
    """Answer *question*, and wait until its run has looked at the answer. Raises
    :class:`FolderError` if the answer can't be written."""
    if question.is_of_a_newer_version or not _is_known(run.data):
        raise FolderError(NEWER_VERSION)
    sent = Sent(answer, source, timestamp())
    deadline = time.monotonic() + wait_s
    try:
        while not _put_first(question.folder, "answer.json", sent.as_file()):
            if not _has_been_refused(question.folder) or time.monotonic() >= deadline:
                return Outcome("another")
            if not run.is_there():
                return Outcome("gone")
            time.sleep(_POLL_S)
    except OSError as exc:
        if not _has_gone(question.folder, exc):
            raise unusable(exc, question.folder) from exc
        return Outcome("another" if run.is_there() else "gone")
    while True:
        was_there = run.is_there()
        # In this order: a refused answer is in `refused.json` before it isn't in
        # `answer.json` any more, and a question that has gone has taken it.
        is_waiting = sent.is_in(_read(question.folder / "answer.json"))
        is_open = os.path.exists(question.folder / "question.json")
        refused = _read(question.folder / "refused.json")
        if isinstance(refused, dict) and sent.is_in(refused):
            if not is_open:
                _remove_question(question.folder)
                if not run.is_there():
                    _remove_run(run.folder)
            errors = refused.get("errors")
            return Outcome("refused", tuple(map(str, errors)) if isinstance(errors, list) else ())
        if not is_waiting:
            # Still open: another one was refused since, and its reasons are there.
            return Outcome("refused" if is_open else "taken")
        if not was_there:
            return Outcome("gone")
        if time.monotonic() >= deadline:
            return Outcome("waits")
        time.sleep(_POLL_S)


def hold(question: WaitingQuestion | OpenQuestion, *, by: str) -> None:
    """The countdown stands from now on: with each key that somebody types."""
    until = timestamp(datetime.now(timezone.utc) + HOLD)
    with contextlib.suppress(OSError):
        _put(question.folder, "hold.json", {"by": by, "until": until})


def let_go(question: WaitingQuestion | OpenQuestion) -> None:
    _unlink(question.folder / "hold.json")
