from __future__ import annotations

import errno
import os
import sys
import threading
from collections.abc import Callable, Generator, Iterable
from contextlib import contextmanager
from typing import Any, TypeVar

from rich.console import Console
from rich.segment import Segment
from rich.theme import Theme

from .python_libraries import has_command

THEME = Theme(
    {
        "info": "dim cyan",
        "ok": "green",
        "warn": "yellow",
        "err": "bold red",
        "path": "magenta",
        "title": "bold white",
    }
)


#: What a terminal acts on and doesn't show, but for a line break and a tab: the
#: control characters, and those that make it write the text after them the
#: other way round.
_CONTROLS = {
    code: None
    for code in (*range(0x20), *range(0x7F, 0xA0), *range(0x202A, 0x202F), *range(0x2066, 0x206A))
    if chr(code) not in "\n\t"
}


def without_controls(text: str) -> str:
    """*text* so that a terminal can only show it. What a document says, a
    model answers or a file is called could otherwise hide a line, move the
    cursor or fill the clipboard."""
    return text if text.isprintable() else text.translate(_CONTROLS)


def print_text(text: str) -> None:
    """Print *text* as it is, or, on a terminal, what that only shows of it."""
    print(without_controls(text) if sys.stdout.isatty() else text)


def _only_shows(each: Segment) -> Segment:
    """*each* without controls, or a link: that is one, and none of ours is."""
    style = each.style.update_link(None) if each.style and each.style.link else each.style
    return Segment(without_controls(each.text), style)


class ResilientConsole(Console):
    """A ``Console`` that tolerates a gone terminal (#356 follow-up).

    A terminal hangup (SIGHUP) or a reader closing its end of a pipe makes
    the next write to stdout/stderr raise ``OSError`` (EIO) or
    ``BrokenPipeError`` (EPIPE, itself an ``OSError`` subclass) — and this
    console is also used for a container's own verbose progress reporting
    from inside its ``finally:`` (``core.dynamic`` et al.), where a print
    failure must never abort the rest of that cleanup. Best-effort: once
    nothing is reading, there is nothing useful left to do but drop the
    line and keep going.

    Overriding ``_check_buffer`` (rather than ``print``) is what actually
    covers this: it is the one place Rich funnels *every* write through --
    ``print``, ``line``, ``control``, ``print_json``, and, critically, a
    ``Live``/``Status`` region's own flush on ``__exit__`` (issue #357)
    -- while Rich's own ``_check_buffer`` only ever catches
    ``BrokenPipeError``, leaving a plain ``OSError`` (EIO) from a hung-up
    tty to escape uncaught from inside a spinner's ``with`` block, before
    `cli.app` ever reaches its own ``--out``/``--last`` writes.

    Only ``EIO``/``EPIPE`` (the gone-terminal/closed-pipe-reader cases
    above) are swallowed here -- not every ``OSError``. ``self.file`` can
    just as well be a redirected regular file or a non-blocking pipe, where
    ``ENOSPC``/``EDQUOT`` (disk full) or a transient ``EAGAIN`` is a real
    failure a caller like ``cof run --json > out.json`` needs to see, not
    one this best-effort fallback should turn into a silent, exit-0 loss of
    output (issue #357).
    """

    #: Whether what is being printed is data for a program.
    _prints_data = False

    def print_json(self, *args: Any, **kwargs: Any) -> None:
        self._prints_data = True
        try:
            super().print_json(*args, **kwargs)
        finally:
            self._prints_data = False

    def _render_buffer(self, buffer: Iterable[Segment]) -> str:
        """The text that is printed only shows (:func:`without_controls`),
        through a pager too; what this console itself has to tell the terminal
        is marked so. Data stays as it is, unless a terminal gets it."""
        if self.is_terminal or not self._prints_data:
            buffer = [
                each if each.control else _only_shows(each)
                for each in buffer
            ]
        return super()._render_buffer(buffer)

    def print(self, *objects: Any, **how: Any) -> None:
        """As ever, but a text with a command to copy isn't broken into lines."""
        if any(isinstance(each, str) and has_command(each) for each in objects):
            how.setdefault("soft_wrap", True)
        super().print(*objects, **how)

    def _check_buffer(self) -> None:
        if self.quiet:
            del self._buffer[:]
            return
        if self.is_terminal and self._buffer_index == 0 and any(each.text for each in self._buffer):
            others_write()
        try:
            self._write_buffer()
        except OSError as exc:
            if exc.errno not in (errno.EIO, errno.EPIPE):
                raise
            self._give_up_on_write()

    def _give_up_on_write(self) -> None:
        """Stop this console from writing at all, and make sure nothing
        later finds out the hard way that its fd is still broken.

        ``self.quiet = True`` stops *this* console from attempting any
        further write of its own. That alone still leaves a second trap:
        CPython's own interpreter-shutdown flush of ``sys.stdout``/
        ``sys.stderr`` runs after ``main()`` returns, completely outside
        any Python-level ``try/except`` this package could ever install
        -- if that flush also hits the same broken fd, Python discards
        whatever exit code was actually raised and replaces it with 120
        instead (see ``flush_std_files`` in CPython's own
        ``Modules/main.c``). ``dup2``-ing ``/dev/null`` onto this
        console's own fd (stdout or stderr, whichever ``self.file`` says
        this instance actually wraps -- not hardcoded to stdout the way
        Rich's own ``on_broken_pipe`` default is) makes that later
        shutdown flush a silent no-op instead of a second failure.
        """
        del self._buffer[:]
        self.quiet = True
        try:
            devnull = os.open(os.devnull, os.O_WRONLY)
            try:
                os.dup2(devnull, self.file.fileno())
            finally:
                os.close(devnull)
        except OSError:
            pass


console = ResilientConsole(theme=THEME)

#: Set while a question can be on the terminal (``ask.terminal``): it stands at the
#: end of a line then, and is shown again below what somebody else writes.
before_others_write: Callable[[], None] | None = None

#: Set once a form was drawn on the terminal (``ask.screen``). Whoever ends this program
#: without its cleanup calls it: a shell can't be used with the settings of a form.
put_terminal_back: Callable[[], None] | None = None


def others_write() -> None:
    """To call before anything but a question is written on the terminal."""
    if before_others_write is not None:
        before_others_write()


@contextmanager
def console_on_stderr() -> Generator[None, None, None]:
    """What a run itself prints on ``console``, which is what ``--verbose``
    shows, goes to stderr meanwhile: stdout is for the value of ``--tail``, or
    for JSON."""
    before = console.stderr, console._color_system
    console.stderr = True
    # Rich asks only once, and the other stream may not be a terminal.
    console._color_system = console._detect_color_system()
    try:
        yield
    finally:
        console.stderr, console._color_system = before


T = TypeVar("T")

#: Guards every interactive live region this process ever opens on
#: ``console`` — a loop's progress status line, a tree loop's iteration
#: tracker, a prompt/tool spinner. Rich renders one live region per console;
#: nesting them is unsafe to rely on (some rich versions raise
#: ``LiveError`` instead of stacking harmlessly), so rather than depend on
#: that, at most one region may be active across the whole process at a
#: time. Ownership is decided and released while holding the lock, but the
#: live region itself is entered and exited *outside* the lock — holding a
#: non-reentrant lock across a caller's ``with`` body would deadlock the
#: next live region requested on the same thread (#271/#331).
#: Whichever region claims the console first wins; everything that would
#: nest under it is silently skipped (``None``, no crash, no garbled
#: output) rather than queued or raised.
_live_region_lock = threading.Lock()
_live_region_active = False


@contextmanager
def live_region(make_live: Callable[[], T]) -> Generator[T | None, None, None]:
    """Claim the single process-wide live-region slot, or yield ``None`` if
    another live region already holds it. ``make_live`` is called (and its
    result entered as a context manager) only once ownership is secured."""
    global _live_region_active
    with _live_region_lock:
        owner = not _live_region_active
        if owner:
            _live_region_active = True
    if not owner:
        yield None
        return
    try:
        with hidden_by_questions(make_live()) as entered:
            yield entered
    finally:
        with _live_region_lock:
            _live_region_active = False


_lives_lock = threading.Lock()
_lives: list[Any] = []
_lives_are_hidden = False


@contextmanager
def hidden_by_questions(live: Any) -> Generator[Any, None, None]:
    """Show *live*, a ``Live`` or a ``Status`` of Rich, but not while a question is
    on the terminal: it would draw over it."""
    with _lives_lock:
        _lives.append(live)
        if not _lives_are_hidden:
            live.__enter__()
    try:
        yield live
    finally:
        with _lives_lock:
            _lives.remove(live)
        live.__exit__(*sys.exc_info())


def hide_live_regions() -> None:
    global _lives_are_hidden
    with _lives_lock:
        if not _lives_are_hidden:
            _lives_are_hidden = True
            for live in reversed(_lives):
                live.stop()
                # Else it goes up by its old height when it is shown again, over what
                # was written since.
                rendered = getattr(getattr(live, "_live", live), "_live_render", None)
                if rendered is not None:
                    rendered._shape = None


def show_live_regions() -> None:
    global _lives_are_hidden
    with _lives_lock:
        if _lives_are_hidden:
            _lives_are_hidden = False
            for live in _lives:
                live.start()
