"""The lower part of a terminal, with a form in it.

The lines of a run go on above it: they scroll in what is left of the terminal, and
the cursor stands there while the form is shown. So whoever writes, also a program that
writes to the terminal itself, writes above the form. electricity has a port in
``electricity-platform/src/screen/``.
"""

from __future__ import annotations

import atexit
import contextlib
import os
import select
import signal
import time
from collections.abc import Mapping, Sequence
from typing import Any

from .drawn import Line

#: Below this, the plain form asks.
SMALLEST = (60, 16)

_BOLD_ONLY = {
    "accent": "1", "key": "1", "dim": "2", "bold": "1", "error": "1", "chosen": "1;7", "field": "4", "caret": "7",
}  # fmt: skip
#: The terminal's own colours, which fit its background.
_SIXTEEN = {
    "accent": "1;35", "rule": "35", "key": "1;34", "dim": "2", "bold": "1", "done": "32", "error": "31",
    "chosen": "1;7;35", "field": "4", "caret": "7",
}  # fmt: skip


def _rgb(hex_color: str, *, is_ground: bool = False) -> str:
    red, green, blue = (int(hex_color[at : at + 2], 16) for at in (0, 2, 4))
    return f"{48 if is_ground else 38};2;{red};{green};{blue}"


def _all_colors(
    accent: str, key: str, dim: str, done: str, error: str, *, on_accent: str, field: str, caret: str
) -> dict[str, str]:
    return {
        "accent": f"1;{_rgb(accent)}", "rule": _rgb(accent), "key": f"1;{_rgb(key)}", "dim": _rgb(dim),
        "bold": "1", "done": _rgb(done), "error": _rgb(error),
        "chosen": f"1;{_rgb(on_accent)};{_rgb(accent, is_ground=True)}",
        "field": _rgb(field, is_ground=True), "caret": f"{_rgb(on_accent)};{_rgb(caret, is_ground=True)}",
    }  # fmt: skip


_ON_DARK = _all_colors(
    "cba6f7", "89b4fa", "8c91a8", "a6e3a1", "f38ba8", on_accent="1e1e2e", field="313244", caret="f5e0dc"
)
_ON_LIGHT = _all_colors(
    "8839ef", "1e66f5", "63677d", "2f7a1f", "d20f39", on_accent="ffffff", field="dce0e8", caret="4c4f69"
)


def is_drawable(fd: int, environ: Mapping[str, str] = os.environ) -> bool:
    """Whether a form can be drawn on the terminal *fd*, and is wanted."""
    if os.name != "posix" or environ.get("TERM", "") in ("", "dumb"):
        return False
    if environ.get("CIRCUITRY_FORMS", "").strip().lower() == "plain":
        return False
    try:
        wide, high = os.get_terminal_size(fd)
    except OSError:
        return False
    return wide >= SMALLEST[0] and high >= SMALLEST[1]


class Colors:
    """The names of the styles as this terminal has them."""

    def __init__(self, environ: Mapping[str, str] = os.environ) -> None:
        self._codes = _BOLD_ONLY if environ.get("NO_COLOR") else _SIXTEEN
        has_all = environ.get("COLORTERM", "").lower() in ("truecolor", "24bit")
        #: Whether more could be drawn if the background were known.
        self.asks_for_background = has_all and self._codes is _SIXTEEN

    def on(self, background: str) -> None:
        """*background* is ``rgb:1e1e/1e1e/2e2e``."""
        parts = background.removeprefix("rgb:").split("/")
        if not self.asks_for_background or len(parts) != 3:
            return
        try:
            red, green, blue = (int(part, 16) / (16 ** len(part) - 1) for part in parts)
        except (ValueError, ZeroDivisionError):
            return
        is_light = 0.2126 * red + 0.7152 * green + 0.0722 * blue > 0.5
        self._codes = _ON_LIGHT if is_light else _ON_DARK

    def of(self, line: Line) -> str:
        shown = []
        for text, style in line:
            code = self._codes.get(style)
            shown.append(text if code is None else f"\x1b[{code}m{text}\x1b[0m")
        return "".join(shown)


class Screen:
    """*typed* and *shown* are the terminal, as a file to read from and one to write to."""

    def __init__(self, typed: int, shown: int) -> None:
        self._typed, self.shown = typed, shown
        self._pid = os.getpid()
        #: The settings of the terminal before a form was on it, while one is.
        self._before: list[Any] | None = None
        self._last_before: list[Any] | None = None
        self._is_lent = False
        self._size = (0, 0)
        self._lines: list[str] = []
        self._is_over = False
        atexit.register(self.put_back_at_the_end)

    @property
    def is_taken(self) -> bool:
        return self._before is not None

    def size(self) -> tuple[int, int]:
        """The columns and the lines. Two lines stay for the run."""
        wide, high = os.get_terminal_size(self.shown)
        return wide, max(1, high - 2)

    def take(self, *, first: str = "") -> None:
        """Keys come one by one from now on. *first* is written before anything else."""
        import termios

        if self._is_over or self._before is not None:
            return
        if self._is_lent:
            self.put_back()
        try:
            before = termios.tcgetattr(self._typed)
            now = termios.tcgetattr(self._typed)
            now[0] &= ~(termios.IXON | termios.ICRNL | termios.INLCR | termios.IGNCR)
            now[3] &= ~(termios.ICANON | termios.ECHO | termios.IEXTEN)
            now[6][termios.VMIN], now[6][termios.VTIME] = 1, 0
            # Ctrl-C is the signal that it always is. Ctrl-Z has to put the terminal
            # back first, so it comes as a key.
            for key in (termios.VSUSP, termios.VQUIT, getattr(termios, "VDSUSP", None)):
                if key is not None:
                    now[6][key] = self._no_key()
            self._before = self._last_before = before
            termios.tcsetattr(self._typed, termios.TCSANOW, now)
        except termios.error as exc:
            self._before = None
            raise OSError(*exc.args) from exc
        self._size, self._lines = (0, 0), []
        self._write(f"{first}\x1b[?25l\x1b[?2004h")

    def _no_key(self) -> bytes:
        off = os.fpathconf(self._typed, "PC_VDISABLE") if "PC_VDISABLE" in os.pathconf_names else 0
        return bytes([off & 0xFF])

    def lend(self) -> None:
        """To an editor, until :meth:`put_back` or :meth:`take`. The terminal is as it
        was, but for the key that ends every program in front at once (Ctrl-\\)."""
        import termios

        self.put_back()
        if self._last_before is None or not is_in_front(self._typed):
            return
        *others, keys = self._last_before
        keys = [*keys]
        keys[termios.VQUIT] = self._no_key()
        self._is_lent = True
        with contextlib.suppress(termios.error):
            termios.tcsetattr(self._typed, termios.TCSANOW, [*others, keys])

    def draw(self, lines: Sequence[str], *, is_whole: bool) -> None:
        """*lines* is what stands at the bottom now. Unless *is_whole*, only what has
        changed is written."""
        if self._is_over or self._before is None:
            return
        wide, high = os.get_terminal_size(self.shown)
        lines = lines[: max(1, high - 2)]
        parts = []
        if (wide, high) != self._size or len(lines) > len(self._lines):
            parts.append(_room_for(len(lines), high))
            is_whole = True
        elif len(lines) < len(self._lines):
            parts.append(f"\x1b7{_region(high - len(lines))}\x1b8")
            is_whole = True
        # What was the form is a part of the run's lines now.
        freed = range(high - len(self._lines), high - len(lines)) if (wide, high) == self._size else range(0)
        top = high - len(lines)
        rows = [f"\x1b[{row + 1};1H\x1b[K" for row in freed]
        rows += [
            # Not behind it: that would erase the last cell of a line that is full.
            f"\x1b[{top + at + 1};1H\x1b[K{line}"
            for at, line in enumerate(lines)
            if is_whole or line != self._lines[at]
        ]
        self._size, self._lines = (wide, high), list(lines)
        if rows:
            parts.append(f"\x1b7\x1b[0m\x1b[?7l{''.join(rows)}\x1b[?7h\x1b8")
        self._write("".join(parts))

    def put_back(self) -> None:
        """The terminal is as it was before :meth:`take`, and the form is gone. Takes no
        lock, and can be called at any moment."""
        was_taken, self._before = self._before is not None, None
        was_lent, self._is_lent = self._is_lent, False
        if not (was_taken or was_lent) or os.getpid() != self._pid:
            return
        if not is_in_front(self._typed):
            # The terminal is another program's now, which has settings of its own.
            return
        import termios

        if was_taken:
            with contextlib.suppress(OSError):
                self._write("\x1b[?2004l\x1b7\x1b[r\x1b8\x1b[J\x1b[?25h")
        if self._last_before is not None:
            with contextlib.suppress(termios.error):
                termios.tcsetattr(self._typed, termios.TCSANOW, self._last_before)

    def lose(self) -> None:
        """Another program has the terminal now, with settings of its own."""
        self._before = None

    def settle(self) -> None:
        """An editor was ended before it could put the terminal back."""
        if self._last_before is not None and is_in_front(self._typed):
            import termios

            with contextlib.suppress(OSError):
                self._write("\x1b[?1049l\x1b[r\x1b[?25h\n")
            with contextlib.suppress(termios.error):
                termios.tcsetattr(self._typed, termios.TCSANOW, self._last_before)

    def put_back_at_the_end(self) -> None:
        """This program ends, and nothing is drawn any more."""
        self._is_over = True
        self.put_back()

    def pause_program(self) -> None:
        """What Ctrl-Z does. Returns once the program goes on."""
        self.put_back()
        os.kill(0, signal.SIGTSTP)
        # The system can take a moment to stop every thread.
        time.sleep(0.05)

    def write(self, text: str) -> None:
        if not self._is_over:
            self._write(text)

    def _write(self, text: str) -> None:
        left = memoryview(text.encode("utf-8", "replace"))
        while left:
            try:
                left = left[os.write(self.shown, left) :]
            except BlockingIOError:
                select.select([], [self.shown], [], 1.0)


def is_in_front(fd: int) -> bool:
    """False if this program is in the background of the terminal *fd*."""
    try:
        return os.tcgetpgrp(fd) == os.getpgrp()
    except OSError:
        # Not the one that this program was started from: nothing stops it.
        return True


def _region(last: int) -> str:
    """The lines up to *last* scroll. It moves the cursor to the first one."""
    return f"\x1b[1;{last}r"


def _room_for(count: int, high: int) -> str:
    """From the cursor on, which stands behind the lines of the run: the old form goes,
    and *count* lines below it are free, whichever line it stands in."""
    down = "\x1bD" * count
    return f"\x1b7\x1b[r\x1b8\x1b[J{down}\x1b[{count}A\x1b7{_region(high - count)}\x1b8"
