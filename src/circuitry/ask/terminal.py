"""The terminal of a run, on which its questions are answered in plain text.

One question is shown at a time, the oldest first, and only one reads what is
typed. :class:`Terminal` has no thread of its own: each question that waits calls
:meth:`Terminal.turn` now and then, and the one whose turn it is shows itself, or
takes the lines that are there. So nothing is read while no question is shown.
What others write meanwhile stands above: the question is then shown again.
electricity has a port in ``electricity-ask/src/terminal.rs``.
"""

from __future__ import annotations

import contextlib
import os
import queue
import select
import sys
import threading
import time
from collections.abc import Callable, Mapping
from dataclasses import dataclass, field
from typing import TYPE_CHECKING, Any, Protocol, TextIO

from .. import output
from ..core.cancellation import deferred_signal_region
from .drawn import Clock
from .form import Places
from .plain import PlainForm, has_its_answer

if TYPE_CHECKING:
    from .drawn_terminal import DrawnTerminal

#: The key that ends the input, and with it puts a question off.
LATER_KEY = "Ctrl-Z and Enter" if sys.platform == "win32" else "Ctrl-D"
#: How long others may write before the question is shown again below that.
_SETTLES_S = 1.0
#: A gap between two turns that says that the program was stopped, or the computer slept.
_WAS_AWAY_S = 5.0


class Input(Protocol):
    """What somebody types."""

    def is_ours(self) -> bool:
        """False if this program is in the background and must not read."""

    def is_there(self) -> bool:
        """If :meth:`line` gives something without waiting."""

    def line(self) -> str | None:
        """A line without its line break, or None for the end of the input. Raises
        ``ValueError`` if it isn't text, and ``OSError`` if the terminal has gone."""

    def discard(self) -> None:
        """Forget what was typed so far."""


@dataclass(eq=False)
class Asked:
    """A question that waits, as this terminal knows it."""

    path: str
    title: str
    introduction: str
    form: PlainForm
    #: What else can be done if it is put off, or can't be shown. None if this
    #: program ends then.
    elsewhere: str | None
    is_put_off: bool = False
    was_announced: bool = False
    #: The question as ``question.json`` has it, the files that its answer can name,
    #: the time, and the command that answers it elsewhere: for the form that is drawn.
    question: Mapping[str, Any] = field(default_factory=dict)
    places: Places | None = None
    clock: Callable[[], Clock] = lambda: Clock(0)
    command: str | None = None
    #: What Ctrl-C does, as ``esc`` does, if it doesn't stop the run.
    ctrl_c: str | None = None


@dataclass(frozen=True)
class Typed:
    """What somebody did in a turn."""

    is_put_off: bool = False
    is_answered: bool = False
    answer: Any = None


@dataclass
class _Screen:
    #: The question that is shown.
    shows: Asked | None = None
    #: If the cursor stands behind its prompt.
    is_at_prompt: bool = False
    #: When somebody else wrote below it first.
    disturbed_at: float | None = None
    last_turn: float = 0.0


class Terminal:
    def __init__(
        self,
        typed: Input,
        write: Callable[[str], None],
        *,
        now: Callable[[], float] = time.monotonic,
    ) -> None:
        self._input = typed
        self._write_out = write
        self._now = now
        self._open: list[Asked] = []
        self._screen = _Screen()
        self._has_gone = False
        self._lock = threading.Lock()

    def ask(self, asked: Asked) -> None:
        with deferred_signal_region(), self._lock:
            self._open.append(asked)

    def turn(self, asked: Asked) -> Typed | None:
        """Show *asked* if it is the one to be shown, and take what was typed."""
        with deferred_signal_region(), self._lock:
            try:
                return self._turn(asked)
            except OSError:
                # Nobody is there any more. The question waits for the others.
                self._has_gone = True
                self._leave()
                return None

    def wait(self, asked: Asked, seconds: float) -> None:
        """Until the next turn of *asked*."""
        time.sleep(seconds)

    def came_to(self, asked: Asked, value: Any, *, source: str | None) -> str:
        """The line that stays of *asked*."""
        return has_its_answer(asked.path, asked.question["form"], value, source=source)

    def refused(self, asked: Asked, why: str) -> None:
        """The run hasn't taken the answer that was typed."""
        with deferred_signal_region(), self._lock, contextlib.suppress(OSError):
            self._show(asked, asked.form.refused(why))

    def close(self, asked: Asked, said: str | None) -> None:
        """*asked* doesn't wait any more, or never came to it. *said* is the line that
        stays of it."""
        with deferred_signal_region(), self._lock, contextlib.suppress(OSError):
            if asked not in self._open:
                return
            self._open.remove(asked)
            is_shown = self._screen.shows is asked
            if said is not None and not self._has_gone:
                self.others_write()
                self._write(f"{said}\n")
            elif is_shown:
                self.others_write()
            if is_shown:
                if self._input.is_ours():
                    # What is typed there must not answer the next question.
                    self._input.discard()
                self._leave()

    def stop(self) -> None:
        """The run has ended, and asks nothing any more."""
        if output.before_others_write == self.others_write:
            output.before_others_write = None

    def others_write(self) -> None:
        """Somebody else is about to write on this terminal. Takes no lock: whoever
        writes may hold one that this terminal waits for."""
        if self._screen.is_at_prompt:
            self._screen.is_at_prompt = False
            self._screen.disturbed_at = self._now()
            with contextlib.suppress(OSError):
                self._write("\n")

    def _turn(self, asked: Asked) -> Typed | None:
        if self._has_gone:
            return None
        now = self._now()
        was_away = now - self._screen.last_turn > _WAS_AWAY_S
        self._screen.last_turn = now
        if not self._input.is_ours():
            if not asked.was_announced:
                asked.was_announced = True
                self.others_write()
                self._write(announcement(asked))
            self._leave()
            return None
        current = next((each for each in self._open if not each.is_put_off), None)
        if current is None:
            if asked is self._open[0] and self._input.is_there() and self._line() is not None:
                asked.is_put_off = False
            return None
        if asked is not current:
            return None
        disturbed_at = self._screen.disturbed_at
        if self._screen.shows is not asked:
            self._input.discard()
            bell = "" if asked.was_announced else "\a"
            asked.was_announced = True
            self._show(asked, f"{bell}{asked.introduction}{asked.form.asked()}")
        elif was_away or (disturbed_at is not None and now - disturbed_at >= _SETTLES_S):
            self._show(asked, asked.form.asked())
        return self._take(asked)

    def _take(self, asked: Asked) -> Typed | None:
        typed = None
        while self._input.is_there():
            line = self._line()
            if line is None:
                asked.is_put_off = True
                again = " Enter shows it again." if all(each.is_put_off for each in self._open) else ""
                self.others_write()
                if asked.elsewhere is not None:
                    self._write(f"Put off.{again}\n{asked.elsewhere}\n")
                self._leave()
                return Typed(is_put_off=True)
            self._screen.is_at_prompt = False
            if isinstance(line, ValueError):
                shown = f"That can't be taken: {line}\n{asked.form.asked()}"
            else:
                reply = asked.form.take(line)
                if reply.is_answered:
                    return Typed(is_answered=True, answer=reply.answer)
                shown = reply.text
            self._show(asked, shown)
            typed = Typed()
        return typed

    def _line(self) -> str | ValueError | None:
        try:
            return self._input.line()
        except ValueError as exc:
            return exc

    def _show(self, asked: Asked, text: str) -> None:
        self.others_write()
        output.hide_live_regions()
        self._write(text)
        self._screen.shows = asked
        self._screen.is_at_prompt = True
        self._screen.disturbed_at = None

    def _leave(self) -> None:
        """No question is shown now."""
        self._screen = _Screen(last_turn=self._screen.last_turn)
        output.show_live_regions()

    def _write(self, text: str) -> None:
        self._write_out(text)


def announcement(asked: Asked) -> str:
    return f"{asked.path} waits for an answer: {asked.title}\n{asked.elsewhere or ''}\n"


class _UnixInput:
    """A terminal that gives whole lines, as it does unless a program changes it."""

    def __init__(self, fd: int) -> None:
        self._fd = fd

    def is_ours(self) -> bool:
        try:
            return os.tcgetpgrp(self._fd) == os.getpgrp()
        except OSError:
            # Not the one that this program was started from: nothing stops it from reading.
            return True

    def is_there(self) -> bool:
        return bool(select.select([self._fd], [], [], 0)[0])

    def line(self) -> str | None:
        read = os.read(self._fd, 65536)
        if not read:
            return None
        try:
            return read.decode("utf-8").rstrip("\r\n")
        except UnicodeDecodeError:
            raise ValueError("it isn't UTF-8 text") from None

    def discard(self) -> None:
        import termios

        with contextlib.suppress(termios.error):
            termios.tcflush(self._fd, termios.TCIFLUSH)


class _WindowsInput:
    """A console, which can't say if a line is there: a thread waits for it. The
    one that was asked for while a question was shown answers the next one."""

    def __init__(self, stream: TextIO) -> None:
        self._stream = stream
        self._lines: queue.SimpleQueue[str | OSError] = queue.SimpleQueue()
        self._is_reading = False

    def is_ours(self) -> bool:
        return True

    def is_there(self) -> bool:
        if not self._is_reading and self._lines.empty():
            self._is_reading = True
            threading.Thread(target=self._read, name="ask-terminal", daemon=True).start()
        return not self._lines.empty()

    def _read(self) -> None:
        try:
            line: str | OSError = self._stream.readline()
        except (OSError, ValueError) as exc:
            line = OSError(str(exc))
        self._lines.put(line)
        self._is_reading = False

    def line(self) -> str | None:
        line = self._lines.get()
        if isinstance(line, OSError):
            raise line
        return line.rstrip("\r\n") if line else None

    def discard(self) -> None:
        while not self._lines.empty():
            self._lines.get()


def own_terminal() -> Terminal | DrawnTerminal | None:
    """The terminal that this program was started in, or None if its stdin or its
    stderr isn't one. On one that can't draw a form, or for somebody who wants none,
    the questions are plain text."""
    # A spinner that is shown stands in for it.
    stderr = getattr(sys.stderr, "rich_proxied_file", sys.stderr)
    try:
        fd = sys.stdin.fileno()
        if not os.isatty(fd) or not os.isatty(stderr.fileno()):
            return None
    except (AttributeError, OSError, ValueError):
        return None

    from .screen import is_drawable

    if is_drawable(stderr.fileno()):
        from .drawn_terminal import DrawnTerminal

        stderr.flush()
        return DrawnTerminal(fd, stderr.fileno())

    def write(text: str) -> None:
        bell = "\a" if text.startswith("\a") else ""
        stderr.write(bell + output.without_controls(text))
        stderr.flush()

    typed: Input = _WindowsInput(sys.stdin) if os.name == "nt" else _UnixInput(fd)
    terminal = Terminal(typed, write)
    output.before_others_write = terminal.others_write
    return terminal
