"""The questions that wait for a person, as files that other programs answer.

A run that has to ask makes a folder of its own, with a folder in it for each
question that waits. Whoever shows a question reads it there (:func:`waiting_runs`)
and answers it with :func:`send`; the run looks for the answer, and takes or
refuses it (:class:`OpenQuestion`). A file is written under another name first, so
that nobody reads half of it, and an answer gets its name only if there is none
yet, so that one of several counts. A run is there as long as it holds the lock in
its folder. Nothing is ever removed that isn't of this format: the folder can be one in
which the user has other things. While a question is open, the state of the run is there as well
(:class:`~circuitry.ask.kept_state.KeptState`). So a run that has died can go on
(:func:`all_runs`): the new one takes the folder over. A question that has its answer is
put away under a name with a dot, and removed once that state has the end of its step: a
run that dies in between has the answer still. A run that goes on uses an earlier question,
and its answer, only for a step that goes on itself (:meth:`QuestionsOfRun.step_begins`).
Until then nobody sees the question. electricity has a port in
``electricity-ask/src/folder.rs``: whatever one of the two writes, the other reads.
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
from contextlib import AbstractContextManager
from dataclasses import dataclass, field, replace
from datetime import datetime, timedelta, timezone
from pathlib import Path
from typing import TYPE_CHECKING, Any, ClassVar, Literal

from ..core.whole_file import patiently

if TYPE_CHECKING:
    from .kept_state import KeptState

#: Of the files here. A reader leaves those of a newer version alone.
VERSION = 1
#: How far ahead whoever is typing holds the countdown.
HOLD = timedelta(minutes=5)
_MAX_FILE_BYTES = 64 * 1024 * 1024
#: After that, a file that isn't whole stays so: whoever wrote it has died.
_WRITTEN_WITHIN_S = 5.0
_POLL_S = 0.05
_MAX_FROM = 40

#: All that a run's folder has besides those of its questions. `run.json` goes last: as
#: long as it is there, somebody else removes what one that has died has left.
_FILES_OF_RUN = ("lock", "state.json", "run.json")
#: A power cut leaves the others whole, or as they were.
_NOT_NEEDED_AFTER_A_RESTART = frozenset({"refused.json", "clock.json", "hold.json"})
#: The other name under which a file is written.
_UNFINISHED = re.compile(r"\.[0-9a-f]{16}")
#: The folder of a question.
_NUMBERED = re.compile(r"[1-9][0-9]*")
#: One that has its answer, or that nobody asks any more.
_PUT_AWAY = re.compile(r"\.[1-9][0-9]*")
#: Of an answer that says that nobody waits for one.
_OF_THE_RUN = "run"
#: For so long, whoever has sent an answer may still look what has become of it.
_IS_READ_WITHIN_S = 60.0

NEWER_VERSION = "This question is of a newer version of Circuitry. Answer it with that one."
_WAS_CLOSED = "the run doesn't wait for this answer any more"


class FolderError(ValueError):
    """Why the folder for questions can't be used."""


class QuestionGone(Exception):
    """The question has its answer, or its run has ended."""


class GoesOnAlready(FolderError):
    """Somebody else has taken the folder of a paused run over."""

    def __init__(self) -> None:
        super().__init__("Somebody else goes on with this run already.")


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


def _new_file(path: Path, data: bytes, *, lasts: bool) -> None:
    """Raises ``FileExistsError`` if there is one, and leaves none that isn't whole. If it
    *lasts*, it is on the disk before it gets its name."""
    flags = os.O_WRONLY | os.O_CREAT | os.O_EXCL | getattr(os, "O_BINARY", 0)
    with open(os.open(path, flags, 0o600), "wb") as file:
        try:
            file.write(data)
            file.flush()
            if lasts:
                os.fsync(file.fileno())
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


def _files_of(question: Path) -> tuple[str, ...]:
    """All that the folder of a *question* has, in the order in which it goes. As long as
    somebody can see it, ``question.json`` goes first: without it, nobody waits for an
    answer. Once it is put away, the answer does: one that is there without its question has
    come too late, then, and isn't the one that counts (:func:`_came_too_late`)."""
    rest = ("refused.json", "clock.json", "hold.json")
    if _PUT_AWAY.fullmatch(question.name):
        return ("answer.json", "question.json", *rest)
    return ("question.json", "answer.json", *rest)


def remove_question(folder: Path) -> None:
    """It is put away first. If the run is killed in between, or somebody answers just then,
    nothing is left that looks like an open question and has only half of its files. What
    somebody else has put there stays where it was."""
    if not _is_folder(folder):
        return
    away = _put_away(folder)
    _remove(away, _files_of(away))
    if away != folder and _is_folder(away):
        with contextlib.suppress(OSError):
            away.rename(folder)


def _put_away(question: Path) -> Path:
    """In one step: nobody sees it any more, or puts an answer into it. Gives the place
    where it is then."""
    if _PUT_AWAY.fullmatch(question.name):
        return question
    away = question.with_name(f".{question.name}")
    try:
        patiently(lambda: question.rename(away))
    except OSError:
        return question
    return away


def _remove_run(folder: Path) -> None:
    """For the folder of a run that has ended. It stays as long as somebody may look
    there what has become of their answer: they remove it then."""
    if not _is_folder(folder):
        return
    asked = [child for child in _children(folder) if _NUMBERED.fullmatch(child.name.removeprefix("."))]
    if any(_may_be_read(question) for question in asked if not _PUT_AWAY.fullmatch(question.name)):
        return
    for question in asked:
        remove_question(question)
    _remove(folder, _FILES_OF_RUN)


def _may_be_read(question: Path) -> bool:
    for name in ("answer.json", "refused.json") if _is_folder(question) else ():
        with contextlib.suppress(OSError):
            if abs(time.time() - os.lstat(question / name).st_mtime) < _IS_READ_WITHIN_S:
                return True
    return False


@contextlib.contextmanager
def _under_another_name(
    folder: Path, data: Mapping[str, Any] | str, *, lasts: bool
) -> Iterator[tuple[Path, bytes]]:
    text = (data if isinstance(data, str) else json.dumps(data)).encode()
    path = folder / f".{secrets.token_hex(8)}"
    try:
        _new_file(path, text, lasts=lasts)
        yield path, text
    finally:
        _unlink(path)


def put(folder: Path, name: str, data: Mapping[str, Any] | str) -> None:
    """In place in one step: a reader sees all of it, or what was there before."""
    lasts = name not in _NOT_NEEDED_AFTER_A_RESTART
    with _under_another_name(folder, data, lasts=lasts) as (written, _text):
        patiently(lambda: os.replace(written, folder / name))


def _put_first(folder: Path, name: str, data: Mapping[str, Any]) -> bool:
    """Whether it is there now: False if another one was there before."""
    with _under_another_name(folder, data, lasts=True) as (written, text):
        try:
            os.link(written, folder / name)
        except FileExistsError:
            return False
        except FileNotFoundError:
            raise
        except OSError:
            # A disk without hard links. Others may see half of this one.
            try:
                _new_file(folder / name, text, lasts=True)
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


#: How long the run that goes on with a paused one waits for its lock. Whoever lists the runs has it
#: for a moment, to see whether the run is there.
_LOOKED_AT_S = 1.0


class _Lock:
    """Held as long as this process lives, whatever it has started."""

    #: What a forked child has to close: it would hold them as well.
    _held: ClassVar[set[_Lock]] = set()

    def __init__(self, path: Path) -> None:
        self._fd: int | None = os.open(path, os.O_RDWR | os.O_CREAT, 0o600)
        if not _try_lock(self._fd, shared=False):
            self.release()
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
    what ``run.json`` has, besides what is known here. With *kept*, the state of the
    run is there as long as a question is open, so that the run can go on after a
    restart."""

    def __init__(
        self,
        run_id: str,
        about: Callable[[], Mapping[str, Any]],
        *,
        kept: KeptState | None = None,
    ) -> None:
        self.run_id = run_id
        self._about = about
        self._kept = kept
        #: The questions of the run that this one goes on with, by the paths of their steps,
        #: and those of the steps that have gone on since.
        self._earlier: dict[str, list[WaitingQuestion]] = {}
        self._of_its_step: dict[str, WaitingQuestion] = {}
        self._folder: Path | None = None
        self._lock: _Lock | None = None
        self._count = 0
        self._making = threading.Lock()

    def take_over(self, paused: WaitingRun) -> None:
        """Go on with *paused*: its folder is that of this run from now on, with the
        questions in it. Raises :class:`GoesOnAlready` if somebody was faster."""
        folder = paused.folder
        lock = _lock_of_paused(folder)
        own = folder.with_name(self.run_id)
        try:
            if not paused.can_go_on():
                raise GoesOnAlready
            # Before the folder has its new name: `continues` says whose it is until then.
            put(folder, "run.json", {**self._run_json(), "continues": folder.name})
            if os.name == "posix":
                folder.rename(own)
            else:
                # Windows renames no folder in which a file is open.
                lock.release()
                patiently(lambda: folder.rename(own))
                lock = _lock_of_paused(own)
        except (OSError, FolderError) as exc:
            lock.release()
            raise _why_not_taken(folder, exc) from exc
        # Also those that are closed, and only there for whoever has sent an answer.
        numbers = (child.name.removeprefix(".") for child in _children(own))
        self._count = max((int(number) for number in numbers if _NUMBERED.fullmatch(number)), default=0)
        try:
            self._earlier = self._left_in(own)
        except OSError as exc:
            lock.release()
            raise unusable(exc, own) from exc
        self._folder, self._lock = own, lock
        if self._kept is not None:
            self._kept.keep_until_the_end(own)

    def _left_in(self, own: Path) -> dict[str, list[WaitingQuestion]]:
        """The questions that wait for their steps to begin, by the paths of these. The
        passes of a loop without a name can have several at one path. One that was answered,
        and whose step has ended, goes: the run before this one has died before it could
        remove it. So does what isn't a whole question: that run has died while it made or
        removed it."""
        left: dict[str, list[WaitingQuestion]] = {}
        for question in [*_questions_in(own, is_paused=True), *_answered_in(own)]:
            path = str(question.data.get("path"))
            if question.is_answered and self._kept is not None and self._kept.has_the_end_of(question):
                remove_question(question.folder)
            else:
                left.setdefault(path, []).append(_put_back(question))
        whole = {question.folder for here in left.values() for question in here}
        for child in _children(own):
            if _NUMBERED.fullmatch(child.name.removeprefix(".")) and child not in whole:
                remove_question(child)
        return left

    def step_begins(self, path: str, *, goes_on: bool, asked: str | None) -> list[WaitingQuestion]:
        """The step at *path* begins. Only if it *goes_on* where the run before this one left
        it, the question that it had open then counts for it. *asked* is the id of that, if
        the state had it already. Gives those that count for no step any more: whoever has
        answered them has seen something else."""
        with self._making:
            earlier = self._earlier.pop(path, [])
            if path in self._of_its_step:
                earlier.append(self._of_its_step.pop(path))
            if goes_on:
                own = [each for each in earlier if asked is None or _number(each.data.get("id")) == _number(asked)]
                if len(own) == 1:
                    self._of_its_step[path] = own[0]
                    earlier.remove(own[0])
            return earlier

    def needs_no_person(self, path: str) -> None:
        """The step at *path* has its answer from elsewhere."""
        with self._making:
            earlier = self._of_its_step.pop(path, None)
        if earlier is not None:
            remove_question(earlier.folder)

    def has_answer(self, path: str, form: Mapping[str, Any]) -> bool:
        """Whether somebody has answered this question while no run was there."""
        earlier = self._of_its_step.get(path)
        return earlier is not None and earlier.is_answered and earlier.data.get("form") == form

    def ask(
        self,
        question: Mapping[str, Any],
        *,
        opening: Callable[[], AbstractContextManager[Callable[[], None]]] = lambda: contextlib.nullcontext(_nothing),
    ) -> OpenQuestion:
        """*question* is what ``question.json`` has, besides its version and id. If it
        outlives a restart, *opening* is around the moment in which others begin to see
        it, and gives what is called before it goes."""
        question = dict(question)
        with self._making:
            is_counted = False
            try:
                run = self._folder or self._make()
                is_kept = self._kept is not None and self._kept.open_question(run)
                is_counted = True
                with opening() if is_kept else contextlib.nullcontext(_nothing) as on_closing:
                    opened = self._ask_again(question) or self._ask_first(run, question)
            except OSError as exc:
                if self._kept is not None and is_counted:
                    self._kept.close_question()
                raise unusable(exc, self._folder or questions_dir()) from exc
        opened.outlives_restart = is_kept
        opened.on_closing = on_closing
        if self._kept is not None:
            opened.on_answered = self._kept.goes_with_its_end
            opened.on_closed = self._kept.close_question
        return opened

    def _ask_first(self, run: Path, question: dict[str, Any]) -> OpenQuestion:
        self._count += 1
        folder = run / str(self._count)
        _make_folder(folder)
        opened = OpenQuestion(folder, f"{self.run_id}/{self._count}", question)
        put(folder, "question.json", opened.data)
        return opened

    def _ask_again(self, question: dict[str, Any]) -> OpenQuestion | None:
        """The question that the run before this one had open at the same step, if that goes
        on. If the form is another one now, that one goes, and its answer is only filled in."""
        earlier = self._of_its_step.pop(question["path"], None)
        if earlier is None:
            return None
        folder, filled_in = earlier.folder, earlier.data.get("filled_in")
        is_the_same = question["form"] == earlier.data.get("form")
        if not is_the_same:
            sent = _read(folder / "answer.json")
            filled_in = sent.get("answer") if isinstance(sent, dict) else filled_in
        if filled_in is not None:
            question["filled_in"] = filled_in
        if not is_the_same:
            # In one step: nobody answers it any more, and no answer to it is one to this.
            remove_question(_put_away(folder))
            return None
        question["asked_at"] = earlier.data.get("asked_at", question["asked_at"])
        left = earlier.remaining_ms()
        for name in ("hold.json", "refused.json"):
            _unlink(folder / name)
        opened = OpenQuestion(folder, f"{self.run_id}/{folder.name}", question)
        opened.remaining_ms = None if left is None else left[0]
        put(folder, "question.json", opened.data)
        return opened

    def _run_json(self) -> dict[str, Any]:
        return {"v": VERSION, "run_id": self.run_id, **self._about(), "pid": os.getpid()}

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
            put(folder, "run.json", self._run_json())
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
        # Before the lock: without its state, nobody takes the run for a paused one.
        if self._kept is not None:
            self._kept.close()
        for question in [*self._of_its_step.values(), *(each for left in self._earlier.values() for each in left)]:
            remove_question(question.folder)
        # In this order: whoever has read it removes it, and then looks for the lock.
        if lock is not None:
            lock.release()
        _remove_run(folder)


def _nothing() -> None:
    pass


def _number(question_id: Any) -> str:
    """Of a question in the folder of its run. It stays the same when another run goes on
    with it, whose own id is in front of it then."""
    return str(question_id).rpartition("/")[2]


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

    def __init__(self, folder: Path, question_id: str, question: Mapping[str, Any]) -> None:
        self.folder = folder
        self.id = question_id
        #: What ``question.json`` has.
        self.data = {"v": VERSION, "id": question_id, **question}
        #: What the run before this one had left of the countdown.
        self.remaining_ms: int | None = None
        #: Whether the state of the run is beside it.
        self.outlives_restart = False
        #: Called before the question goes, and after it has gone.
        self.on_closing: Callable[[], None] = _nothing
        self.on_closed: Callable[[], None] = _nothing
        #: Removes the question, which has its answer and is put away already.
        self.on_answered: Callable[[WaitingQuestion], None] = lambda question: remove_question(question.folder)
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
        put(self.folder, "refused.json", {**sent.as_file(), "errors": list(errors)})
        _unlink(self.folder / "answer.json")

    def take(self) -> None:
        """The answer counts, and nobody sees the question any more. It is removed when
        its step has ended (:class:`~circuitry.ask.kept_state.KeptState`)."""
        self._goes(self.on_answered)

    def _goes(self, remove: Callable[[WaitingQuestion], None]) -> None:
        self.on_closing()
        was_open, self._is_open = self._is_open, False
        remove(WaitingQuestion(_put_away(self.folder), self.data))
        if was_open:
            self.on_closed()

    def close(self) -> None:
        """Nobody waits for it any more. Whoever has sent an answer in this moment
        reads that it wasn't taken."""
        if not self._is_open:
            return
        self.on_closing()
        try:
            if self.send(None, source=_OF_THE_RUN):
                self._goes(lambda question: remove_question(question.folder))
                return
            sent = self.answer() or Sent(None, "", "")
            # First: whoever reads why their answer wasn't taken removes what is left of a
            # question that has gone, and nothing of one that is still open.
            _unlink(self.folder / "question.json")
            self.refuse(sent, [_WAS_CLOSED])
            self._is_open = False
            self.on_closed()
        except OSError:
            self._goes(lambda question: remove_question(question.folder))

    def write_clock(self, remaining_ms: int, *, stands: bool) -> None:
        put(self.folder, "clock.json", {"remaining_ms": remaining_ms, "at": timestamp(), "stands": stands})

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
    #: Whether its run isn't there, so that nobody takes an answer yet.
    is_paused: bool = False

    @property
    def is_answered(self) -> bool:
        return os.path.lexists(self.folder / "answer.json")

    @property
    def is_of_a_newer_version(self) -> bool:
        return not _is_known(self.data)

    def remaining_ms(self) -> tuple[int, bool] | None:
        """How long the countdown still takes, and if it stands, as it does while no
        run is there. None without one."""
        clock = _read(self.folder / "clock.json")
        if not isinstance(clock, dict):
            return None
        at, remaining, stands = _moment(clock.get("at")), clock.get("remaining_ms"), clock.get("stands") is True
        stands = stands or self.is_paused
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
    #: Whether it isn't there, and can go on.
    is_paused: bool = False

    def is_there(self) -> bool:
        return _is_held(self.folder / "lock")

    def can_go_on(self) -> bool:
        """If it isn't there any more: whether another one can go on with what it has left,
        as its files are now."""
        return _can_go_on(self.folder, _read(self.folder / "run.json"))


def _is_known(data: Mapping[str, Any]) -> bool:
    return type(data.get("v")) is int and data["v"] == VERSION


def _can_go_on(folder: Path, about: Any) -> bool:
    """Whether a run that isn't there any more has left all that another one needs. One
    that a step of a run had started goes with that run."""
    return (
        isinstance(about, dict)
        and _is_known(about)
        and "within" not in about
        and os.path.isfile(folder / "state.json")
        # A run that has gone on already mustn't do again what it did since.
        and ("continues" in about or any(_questions_in(folder)) or any(_answered_in(folder)))
    )


def _questions_in(folder: Path, *, is_paused: bool = False) -> list[WaitingQuestion]:
    numbered = (it for it in _children(folder) if _NUMBERED.fullmatch(it.name) and _is_folder(it))
    found = ((it, _read(it / "question.json")) for it in sorted(numbered, key=lambda it: int(it.name)))
    return [WaitingQuestion(it, data, is_paused) for it, data in found if isinstance(data, dict)]


def _answered_in(folder: Path) -> Iterator[WaitingQuestion]:
    """The questions that were put away with their answers, and not removed: the run has
    died before it had saved the end of their steps, or just then."""
    for child in _children(folder):
        if _PUT_AWAY.fullmatch(child.name) and _is_folder(child):
            data, sent = _read(child / "question.json"), _read(child / "answer.json")
            if isinstance(data, dict) and isinstance(sent, dict) and sent.get("from") != _OF_THE_RUN:
                yield WaitingQuestion(child, data, is_paused=True)


def _put_back(question: WaitingQuestion) -> WaitingQuestion:
    folder = question.folder.with_name(question.folder.name.removeprefix("."))
    if folder != question.folder:
        patiently(lambda: question.folder.rename(folder))
    return replace(question, folder=folder)


def waiting_runs() -> list[WaitingRun]:
    """The runs that are there and have a question open, the oldest first."""
    return [run for run in all_runs() if not run.is_paused]


def all_runs() -> list[WaitingRun]:
    """These, and the paused ones: they have died while a question was open, or after
    they had gone on once, and can go on. The folder of any other one that isn't there is
    removed, unless it is of another version. What isn't the folder of a run is left
    alone."""
    runs = [run for run in _runs() if run.questions or run.is_paused]
    return sorted(runs, key=lambda run: (str(run.data.get("started_at")), run.folder.name))


def run_that_goes_on_with(earlier: WaitingRun) -> WaitingRun | None:
    """The one that has taken the folder of *earlier* over, with what it asks now. None
    if there is none, or if it has ended."""
    name = earlier.folder.name
    return next((run for run in _runs() if run.data.get("continues") == name != run.folder.name), None)


def _runs() -> list[WaitingRun]:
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
        if not isinstance(about, dict) or folder.name not in (about.get("run_id"), about.get("continues")):
            continue
        asks_as = about.get("run_id")
        # Its new name, if another run has died while it took the folder over.
        about = {**about, "run_id": folder.name}
        run = WaitingRun(folder, about, is_paused=not _is_held(folder / "lock"))
        if run.is_paused and not _can_go_on(folder, about):
            if _is_known(about) and not run.is_there():
                _remove_run(folder)
            continue
        questions = _questions_in(folder, is_paused=run.is_paused)
        if "continues" in about and not run.is_paused:
            # The others are of the run before it. It isn't known yet if a step asks them again.
            questions = [each for each in questions if str(each.data.get("id")).startswith(f"{asks_as}/")]
        run.questions.extend(questions)
        runs.append(run)
    return runs


def _lock_of_paused(folder: Path) -> _Lock:
    until = time.monotonic() + _LOOKED_AT_S
    while True:
        try:
            return _Lock(folder / "lock")
        except FolderError as exc:
            if time.monotonic() >= until:
                raise _why_not_taken(folder, exc) from exc
        except OSError as exc:
            raise _why_not_taken(folder, exc) from exc
        time.sleep(0.01)


def _why_not_taken(folder: Path, exc: OSError | FolderError) -> FolderError:
    """A full disk, for example, is nobody who was faster."""
    if isinstance(exc, OSError) and not _has_gone(folder, exc):
        return unusable(exc, folder)
    return GoesOnAlready()


def forget(run: WaitingRun) -> None:
    """Remove a paused *run*, with its questions. Raises :class:`GoesOnAlready` if it is
    there again."""
    lock = _lock_of_paused(run.folder)
    _unlink(run.folder / "state.json")
    for child in _children(run.folder):
        if _NUMBERED.fullmatch(child.name.removeprefix(".")):
            remove_question(child)
    lock.release()
    _remove_run(run.folder)


def leave_answer(question: WaitingQuestion, answer: Any, *, source: str) -> Outcome:
    """Put the *answer* beside a question whose run isn't there. The run that goes on
    with it uses the answer."""
    if question.is_of_a_newer_version:
        raise FolderError(NEWER_VERSION)
    try:
        is_first = _put_first(question.folder, "answer.json", Sent(answer, source, timestamp()).as_file())
    except OSError as exc:
        if not _has_gone(question.folder, exc):
            raise unusable(exc, question.folder) from exc
        return Outcome("gone")
    return Outcome("waits" if is_first else "another")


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


def _was_the_last(folder: Path, sent: Sent) -> bool:
    """Whether *sent* is the answer that a question refused when it closed. If not, somebody
    else has yet to read there why theirs wasn't taken."""
    # In this order: the other one is in `refused.json` before it isn't in `answer.json`.
    there = _read(folder / "answer.json")
    is_alone = there is None or sent.is_in(there)
    return is_alone and sent.is_in(_read(folder / "refused.json"))


def _came_too_late(folder: Path, sent: Sent) -> bool:
    """Whether another answer had been taken when *sent* got there, which was never seen in
    *folder*: the system had found that before it was put away, and so *sent* is in there,
    without the question."""
    away = folder.with_name(f".{folder.name}")
    answer, asked = away / "answer.json", away / "question.json"

    def is_left_over() -> bool:
        return os.path.lexists(answer) and not os.path.lexists(asked)

    if not is_left_over():
        return False
    # A run of Circuitry 0.5.0 or earlier removes the one that counts right after its question,
    # so that can look so for a moment. It isn't opened until that is over: Windows removes no
    # file that is open here.
    time.sleep(_POLL_S)
    if not is_left_over() or not sent.is_in(_read(answer)):
        return False
    remove_question(away)
    return True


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
    is_in_time = False
    while True:
        was_there = run.is_there()
        # In this order: a refused answer is in `refused.json` before it isn't in
        # `answer.json` any more, and a question that has gone has taken it. One that
        # closes goes before it refuses the answer that is there.
        is_waiting = sent.is_in(_read(question.folder / "answer.json"))
        is_in_time = is_in_time or is_waiting
        refused = _read(question.folder / "refused.json")
        is_open = os.path.exists(question.folder / "question.json")
        if isinstance(refused, dict) and sent.is_in(refused):
            if not is_open and _was_the_last(question.folder, sent):
                remove_question(question.folder)
                # One that was killed may have another question, and goes on with that.
                if not run.is_there() and not run.can_go_on():
                    _remove_run(run.folder)
            errors = refused.get("errors")
            return Outcome("refused", tuple(map(str, errors)) if isinstance(errors, list) else ())
        if not is_waiting and is_open:
            # Another one was refused since, and its reasons are there.
            return Outcome("refused")
        if not is_waiting:
            is_late = not is_in_time and _came_too_late(question.folder, sent)
            return Outcome("another" if is_late else "taken")
        if not was_there:
            return Outcome("gone")
        if time.monotonic() >= deadline:
            return Outcome("waits")
        time.sleep(_POLL_S)


def hold(question: WaitingQuestion | OpenQuestion, *, by: str) -> None:
    """The countdown stands from now on: with each key that somebody types."""
    until = timestamp(datetime.now(timezone.utc) + HOLD)
    with contextlib.suppress(OSError):
        put(question.folder, "hold.json", {"by": by, "until": until})


def let_go(question: WaitingQuestion | OpenQuestion) -> None:
    _unlink(question.folder / "hold.json")
