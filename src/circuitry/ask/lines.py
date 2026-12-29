"""The lines that answer the questions of a run, from stdin or another stream.

One thread reads for the whole run, one line for each question, in the order in
which they are asked. It reads nothing before the first of them, and never more
than the line that is needed, byte by byte: the rest stays for whoever reads the
stream next. electricity has a port in ``electricity-ask/src/lines.rs``.
"""

from __future__ import annotations

import os
import sys
import threading
import time
from collections.abc import Callable
from functools import partial
from queue import Empty, SimpleQueue

from ..core.cancellation import deferred_signal_region, get_token

MAX_LINE_BYTES = 1024 * 1024
_BYTE_ORDER_MARK = b"\xef\xbb\xbf"
#: How often a question that waits looks for a stop.
_POLL_SECONDS = 0.01
#: How long it waits for a line before it says so.
_SILENCE_SECONDS = 1.0

#: A line, None at the end of the stream, or why there is no line.
_Line = str | None | ValueError


class Lines:
    """*read_byte* gives the stream's next byte, or none at its end. It may block."""

    def __init__(self, read_byte: Callable[[], bytes]) -> None:
        self._stream = _Stream(read_byte)
        # No lock of Python's own: a signal's handler can raise while the main
        # thread holds one, and it stays taken then. These two are in C.
        self._asked: SimpleQueue[SimpleQueue[_Line]] = SimpleQueue()
        self._not_started = threading.Lock()

    def next(self, on_silence: Callable[[], None] = lambda: None) -> str | None:
        """The next line without its line break, or None after the last one.
        Raises ``ValueError`` for one that can't be taken; it isn't given again.
        *on_silence* is called once if no line has come for a second.

        A stop ends the wait: with its exception, or with None in a ``finally:``.
        """
        if self._not_started.acquire(blocking=False):
            with deferred_signal_region():
                threading.Thread(target=self._read, name="ask-lines", daemon=True).start()
        mine: SimpleQueue[_Line] = SimpleQueue()
        self._asked.put(mine)
        token = get_token()
        silence_ends = time.monotonic() + _SILENCE_SECONDS
        is_silent = False
        while True:
            token.check()
            if token.is_set():
                return None
            try:
                line = mine.get_nowait()
            except Empty:
                # Not `get(timeout=...)`: if a signal comes while it waits, and its
                # handler takes longer than what is left, it waits for ever.
                time.sleep(_POLL_SECONDS)
                if not is_silent and time.monotonic() >= silence_ends:
                    is_silent = True
                    on_silence()
                continue
            if isinstance(line, ValueError):
                raise line
            return line

    def _read(self) -> None:
        while True:
            asked = self._asked.get()
            try:
                asked.put(self._stream.next())
            except ValueError as exc:
                asked.put(exc)
            except OSError as exc:
                asked.put(ValueError(f"it can't be read: {exc.strerror}"))


class _Stream:
    def __init__(self, read_byte: Callable[[], bytes]) -> None:
        self._read_byte = read_byte
        self._is_first = True
        self._has_ended = False
        #: If the rest of a line that was too long is still there.
        self._is_inside_a_line = False

    def next(self) -> str | None:
        while self._is_inside_a_line:
            self._is_inside_a_line = self._byte() not in (b"", b"\n")
        line = bytearray()
        while (byte := self._byte()) not in (b"", b"\n"):
            line += byte
            if len(line) > MAX_LINE_BYTES:
                self._is_inside_a_line = True
                raise ValueError("it is longer than 1 MiB")
        if self._is_first:
            self._is_first = False
            line = line.removeprefix(_BYTE_ORDER_MARK)
        if self._has_ended and not line:
            return None
        try:
            return line.removesuffix(b"\r").decode("utf-8")
        except UnicodeDecodeError:
            raise ValueError("it isn't UTF-8 text") from None

    def _byte(self) -> bytes:
        byte = b"" if self._has_ended else self._read_byte()
        self._has_ended = not byte
        return byte


def stdin_lines() -> Lines | None:
    """The lines of stdin, or None if it is a terminal, or closed."""
    try:
        fd = sys.stdin.fileno()
        if os.isatty(fd):
            return None
    except (AttributeError, OSError, ValueError):
        return None
    return Lines(partial(_read_byte, fd))


def _read_byte(fd: int) -> bytes:
    while True:
        try:
            return os.read(fd, 1)
        except BlockingIOError:
            # Whoever shares the pipe has set it to not wait.
            time.sleep(0.05)
