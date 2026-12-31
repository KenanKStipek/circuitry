"""How a run waits for the answer of a person.

:class:`People` puts the question into the folder of the run
(:mod:`~circuitry.ask.folder`), says on stderr that it waits, and looks for an
answer there. All that answers a question goes through that folder, its countdown
too. electricity has a port in ``electricity-ask/src/waiting.rs``.
"""

from __future__ import annotations

import contextlib
import sys
import threading
import time
from collections import Counter
from collections.abc import Callable, Iterator, Mapping
from dataclasses import dataclass
from datetime import datetime
from typing import Any

from ..core.cancellation import deferred_signal_region, get_token, process_token
from .drawn import Clock
from .drawn_terminal import DrawnTerminal
from .folder import (
    OpenQuestion,
    QuestionsOfRun,
    Sent,
    hold,
    let_go,
    remove_question,
    timestamp,
    unusable,
)
from .form import Form, Places, check_answer, default_answer, joined
from .plain import PlainForm, introduction
from .terminal import LATER_KEY, Asked, Terminal, Typed, announcement

#: How often a question that waits looks for its answer, and for a stop.
_POLL_S = 0.1
_CLOCK_MAY_BE_OFF_MS = 1000
#: How old ``clock.json`` gets: of a run that has died, nobody knows when it did.
_CLOCK_IS_WRITTEN_EVERY_S = 10

FOLDER_REMOVED = "somebody has removed the folder of this question, so nobody can answer it"


@dataclass(frozen=True)
class Question:
    """What a step asks, for those who answer it."""

    form: Form
    places: Places | None = None
    #: Whether a model wrote it.
    by_model: bool = False
    #: Called with ``meta.question`` as it is while it waits.
    on_open: Callable[[dict[str, Any]], None] = lambda record: None


@dataclass(frozen=True)
class Waited:
    """The answer of a person, or of the countdown."""

    given: Any
    source: str
    record: dict[str, Any]
    waited_ms: int
    #: If it was given while the run wasn't there.
    answered_at: str | None = None


class Countdown:
    """The time that a question still has. *now* gives seconds that only go
    forward, and don't while the computer sleeps."""

    def __init__(self, remaining_ms: int, *, now: Callable[[], float] = time.monotonic) -> None:
        self._now = now
        self._remaining_s = remaining_ms / 1000
        self._seen = now()
        #: What a reader of ``clock.json`` goes by: what was left, when, and if it stood.
        self._written: tuple[int, float, bool] | None = None

    def tick(self, *, stands: bool) -> None:
        now = self._now()
        if not stands:
            self._remaining_s -= now - self._seen
        self._seen = now

    @property
    def remaining_ms(self) -> int:
        return max(0, round(self._remaining_s * 1000))

    def has_to_be_written(self, *, stands: bool, wall: float) -> bool:
        """Whether a reader is more than a second off by now. *wall* is the time of
        day, in seconds, which readers have to go by."""
        if self._written is not None:
            remaining, at, stood = self._written
            passed_ms = 0 if stood else max(0.0, wall - at) * 1000
            is_old = not stands and wall - at > _CLOCK_IS_WRITTEN_EVERY_S
            if not is_old and stood is stands and abs(remaining - passed_ms - self.remaining_ms) <= _CLOCK_MAY_BE_OFF_MS:
                return False
        self._written = (self.remaining_ms, wall, stands)
        return True


class PausedTime:
    """The time in which a question was open and no step did anything."""

    def __init__(self, *, now: Callable[[], float] = time.monotonic) -> None:
        self._now = now
        self._lock = threading.Lock()
        self._running: Counter[str] = Counter()
        self._asking: Counter[str] = Counter()
        #: The seconds up to the last change, and since when it is paused again. One
        #: value, so that it is read without the lock: the handler of a signal does.
        self._paused: tuple[float, float | None] = (0.0, None)

    def on_start(self, path: str, _node: Mapping[str, Any]) -> None:
        self._change(self._running, path, 1)

    def on_complete(self, path: str, _node: Mapping[str, Any]) -> None:
        self._change(self._running, path, -1)

    @contextlib.contextmanager
    def asking(self, path: str) -> Iterator[None]:
        self._change(self._asking, path, 1)
        try:
            yield
        finally:
            self._change(self._asking, path, -1)

    @property
    def is_paused(self) -> bool:
        return self._paused[1] is not None

    @property
    def seconds(self) -> float:
        seconds, since = self._paused
        return seconds if since is None else seconds + self._now() - since

    def _change(self, of: Counter[str], path: str, by: int) -> None:
        with self._lock:
            of[path] += by
            if of[path] <= 0:
                del of[path]
            is_paused = bool(self._asking) and self._nothing_runs()
            if is_paused is not (self._paused[1] is not None):
                self._paused = (self.seconds, self._now() if is_paused else None)

    def _nothing_runs(self) -> bool:
        """Every step that runs has asked, or has another one in it that runs."""
        around = {
            path[:at] for path in self._running for at, char in enumerate(path) if char == "."
        }
        return all(
            path in around or count <= self._asking[path] for path, count in self._running.items()
        )


class People:
    """Whoever answers the questions of one run. Without a *terminal*, one line on
    stderr says of each that it waits."""

    def __init__(
        self,
        folder: QuestionsOfRun,
        *,
        document: str,
        paused: PausedTime,
        terminal: Terminal | DrawnTerminal | None = None,
        on_ask: Callable[[str, int | None], None] = lambda path, countdown_ms: None,
        on_warning: Callable[[str], None] = lambda text: None,
        now: Callable[[], float] = time.monotonic,
    ) -> None:
        self._folder = folder
        self._document = document
        self._paused = paused
        self._terminal = terminal
        self._on_ask = on_ask
        self._on_warning = on_warning
        self._now = now

    def step_begins(self, path: str, *, goes_on: bool, asked: str | None, began_again: str) -> None:
        """The step at *path* begins, before anything of that is saved. An answer from before
        the restart counts only if it *goes_on* there. If not, *began_again* says why."""
        gone = self._folder.step_begins(path, goes_on=goes_on, asked=asked)
        if any(question.is_answered for question in gone):
            text = (
                f"{path}: the answer from before the restart isn't used, because {began_again}. "
                "The question is asked again."
            )
            say(f"Warning: {text}\n")
            self._on_warning(text)
        for question in gone:
            remove_question(question.folder)

    def needs_no_person(self, path: str) -> None:
        self._folder.needs_no_person(path)

    def has_answer(self, path: str, question: Question) -> bool:
        """Whether the question was answered while no run was there."""
        return self._folder.has_answer(path, question.form.data)

    def wait(self, path: str, question: Question) -> Waited | None:
        """The answer to *question*, of the step at *path*. A stop ends this: with
        its exception, or with None in a ``finally:``. Raises ``ValueError`` if
        nobody can answer, or the countdown has ended without a whole answer."""
        token = get_token()
        token.check()
        asked_at, started = timestamp(), self._now()
        countdown_ms = question.form.countdown_ms
        data = {
            "path": path,
            "asked_at": asked_at,
            "document": self._document,
            "by_model": question.by_model,
            **({} if countdown_ms is None else {"countdown_ms": countdown_ms}),
            "form": question.form.data,
        }
        with process_token().waiting_for_a_person():
            return self._wait(path, question, data, started)

    def _wait(
        self, path: str, question: Question, data: Mapping[str, Any], started: float
    ) -> Waited | None:
        asked_now = data["asked_at"]
        countdown_ms = question.form.countdown_ms
        with deferred_signal_region():
            opened = self._folder.ask(
                data, opening=lambda: process_token().opening_a_question(self._last_words(path))
            )
        data = opened.data
        asked_at, was_asked_before = data["asked_at"], data["asked_at"] != asked_now
        if countdown_ms is not None and opened.remaining_ms is not None:
            countdown_ms = min(countdown_ms, opened.remaining_ms)
        countdown = None if countdown_ms is None else Countdown(countdown_ms, now=self._now)
        asked = self._shown_as(data, question)
        asked.clock = lambda: Clock(
            waited_s=int(self._now() - started),
            remaining_ms=None if countdown is None else countdown.remaining_ms,
            stands=countdown is not None and opened.is_held(),
            is_paused=self._paused.is_paused,
        )
        said = None
        try:
            if countdown is not None:
                _keep(countdown, opened)
            record = {"id": opened.id, "asked_at": asked_at}
            sent = opened.answer()
            if sent is not None and (given := self._taken(opened, question, sent)) is not None:
                # From the time when no run was there.
                waited_ms = _ms_between(asked_at, sent.at)
                return Waited(given[0], sent.source, record, waited_ms, answered_at=sent.at)
            question.on_open(dict(record))
            self._on_ask(path, countdown_ms)
            if self._terminal is None:
                say(announcement(asked))
            else:
                self._terminal.ask(asked)
            with self._paused.asking(path):
                taken = self._answer(opened, question, countdown, asked)
            if taken is None:
                return None
            given, source, value = taken
            elsewhere = None if source == "terminal" else source
            if self._terminal is not None:
                said = self._terminal.came_to(asked, value, source=elsewhere)
            # 0 says that nobody was waited for, however quick somebody was.
            waited_ms = max(1, round((self._now() - started) * 1000))
            if was_asked_before:
                waited_ms = _ms_between(asked_at, timestamp())
            return Waited(given, source, record, waited_ms)
        except FileNotFoundError:
            raise ValueError(FOLDER_REMOVED) from None
        except OSError as exc:
            raise unusable(exc, opened.folder) from exc
        finally:
            opened.close()
            if self._terminal is not None:
                self._terminal.close(asked, said)

    def close(self) -> None:
        """The run has ended."""
        with deferred_signal_region():
            self._folder.close()
        if self._terminal is not None:
            self._terminal.stop()

    def _shown_as(self, data: Mapping[str, Any], question: Question) -> Asked:
        command = f"cof answer {self._folder.run_id[:8]}"
        elsewhere = f"Answer it from another terminal with: {command}"
        how = f"{LATER_KEY} puts it off, and Ctrl-C stops the run.\n{elsewhere}"
        return Asked(
            path=data["path"],
            title=question.form.data["title"],
            introduction=introduction(data, how=how, places=question.places),
            form=PlainForm(question.form.data, places=question.places, filled_in=data.get("filled_in")),
            elsewhere=elsewhere,
            question=data,
            places=question.places,
            command=command,
        )

    def _last_words(self, path: str) -> str:
        return (
            f"\n{self._document} is paused, not running: {path} still waits for an answer.\n"
            f"Answer it with: cof answer {self._folder.run_id[:8]}\n"
        )

    def _taken(
        self, opened: OpenQuestion, question: Question, sent: Sent, asked: Asked | None = None
    ) -> tuple[Any, str, Any] | None:
        """What was given, where, and the value that it comes to. None if it was refused."""
        if sent.unread is not None:
            value, errors = None, [sent.unread]
        else:
            value, problems = check_answer(question.form.data, sent.given, places=question.places)
            errors = [problem.sentence() for problem in problems]
        if not errors:
            opened.take()
            return sent.given, sent.source, value
        opened.refuse(sent, errors)
        if sent.source == "terminal" and self._terminal is not None and asked is not None:
            self._terminal.refused(asked, joined(errors))
        return None

    def _answer(
        self, opened: OpenQuestion, question: Question, countdown: Countdown | None, asked: Asked
    ) -> tuple[Any, str, Any] | None:
        """What was given, where, and the value that it comes to."""
        token = get_token()
        form, places = question.form.data, question.places
        typed: Typed | None = None
        while True:
            token.check()
            if token.is_set():
                return None
            sent = opened.answer()
            if sent is not None:
                taken = self._taken(opened, question, sent, asked)
                if taken is not None:
                    return taken
                continue
            if self._terminal is not None:
                typed = typed or _turn(self._terminal, asked, opened)
                # Not sent if there is another one, which may be refused yet.
                if typed is not None and opened.send(typed.answer, source="terminal"):
                    typed = None
                    continue
            if countdown is not None:
                _keep(countdown, opened)
                if countdown.remaining_ms == 0:
                    value, problems = default_answer(form, places=places)
                    if problems:
                        why = joined(problem.sentence() for problem in problems)
                        raise ValueError(f"the countdown is over, and the defaults are no answer: {why}")
                    opened.send(value, source="countdown")
                    continue
            if not opened.is_there():
                raise ValueError(FOLDER_REMOVED)
            if self._terminal is None:
                time.sleep(_POLL_S)
            else:
                self._terminal.wait(asked, _POLL_S)


def _ms_between(start: str, end: str) -> int:
    try:
        passed = datetime.fromisoformat(end) - datetime.fromisoformat(start)
    except (TypeError, ValueError):
        return 1
    return max(1, round(passed.total_seconds() * 1000))


def _turn(terminal: Terminal | DrawnTerminal, asked: Asked, opened: OpenQuestion) -> Typed | None:
    """The answer, if somebody has typed all of it."""
    typed = terminal.turn(asked)
    if typed is None or typed.is_answered:
        return typed
    if (opened.folder / "clock.json").exists():
        let_go(opened) if typed.is_put_off else hold(opened, by="terminal")
    return None


def _keep(countdown: Countdown, opened: OpenQuestion) -> None:
    stands = opened.is_held()
    countdown.tick(stands=stands)
    if countdown.has_to_be_written(stands=stands, wall=time.time()):
        with contextlib.suppress(OSError):
            opened.write_clock(countdown.remaining_ms, stands=stands)


def say(text: str) -> None:
    """On stderr, if anybody is there to read it."""
    with contextlib.suppress(OSError, ValueError, AttributeError):
        sys.stderr.write(text)
        sys.stderr.flush()
