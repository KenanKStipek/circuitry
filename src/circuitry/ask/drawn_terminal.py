"""The terminal of a run, on which its questions are drawn (:mod:`~circuitry.ask.drawn`)
and answered key by key.

As :class:`~circuitry.ask.terminal.Terminal`, it has no thread of its own, and one
question is shown at a time, the oldest first. The form stands below the lines of the
run (:mod:`~circuitry.ask.screen`). While none is shown, the terminal has the settings
that it had before. electricity has a port in ``electricity-ask/src/drawn_terminal.rs``.
"""

from __future__ import annotations

import contextlib
import os
import select
import shlex
import shutil
import subprocess
import tempfile
import threading
import time
from collections.abc import Callable
from dataclasses import dataclass, field
from datetime import datetime
from pathlib import Path
from typing import Any

from .. import output
from ..core.cancellation import deferred_signal_region, process_token
from .drawn import DrawnForm, Key, answered, put_off
from .keys import Keys
from .screen import Colors, Screen, is_in_front
from .terminal import Asked, Typed, announcement

#: How often the clock of a form is looked at.
_CLOCK_S = 0.2
#: How often whoever works in an editor counts as typing.
_EDITING_S = 30.0
_CLOSES_S = 2.0
#: How long the end of this program waits for the end of an editor.
_CLOSES_AT_THE_END_S = 0.3
#: The Ctrl-C that has ended an editor can still be on its way to this program.
_ON_ITS_WAY_S = 0.05
_ASK_FOR_BACKGROUND = "\x1b]11;?\x1b\\"


@dataclass
class _Editor:
    program: subprocess.Popen[bytes]
    file: Path
    counted_at: float


@dataclass
class _Shown:
    """The question that is on the screen."""

    asked: Asked
    form: DrawnForm
    keys: Keys = field(default_factory=Keys)
    size: tuple[int, int] = (0, 0)
    looked_at: float = 0.0
    editor: _Editor | None = None


def _file_with(text: str) -> Path:
    """In a folder of its own."""
    folder = Path(tempfile.mkdtemp(prefix="circuitry-answer-"))
    try:
        file = folder / "answer.txt"
        file.write_text(text, encoding="utf-8")
    except OSError:
        shutil.rmtree(folder, ignore_errors=True)
        raise
    return file


class DrawnTerminal:
    def __init__(
        self, typed: int, shown: int, *, now: Callable[[], float] = time.monotonic, colors: Colors | None = None
    ) -> None:
        self._typed = typed
        self._screen = Screen(typed, shown)
        self._colors = colors or Colors()
        self._now = now
        self._open: list[Asked] = []
        #: By the ``id`` of each open question.
        self._forms: dict[int, DrawnForm] = {}
        self._shows: _Shown | None = None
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
        """Until something is typed, or *seconds* are over."""
        shows = self._shows
        if shows is None or shows.asked is not asked or shows.editor is not None or not self._screen.is_taken:
            time.sleep(seconds)
            return
        with contextlib.suppress(OSError, ValueError):
            select.select([self._typed], [], [], seconds)

    def refused(self, asked: Asked, why: str) -> None:
        """The run hasn't taken the answer that was typed."""
        with deferred_signal_region(), self._lock, contextlib.suppress(OSError):
            if self._shows is not None and self._shows.asked is asked:
                self._shows.form.refused(why)
                self._draw(self._shows)

    def came_to(self, asked: Asked, value: Any, *, source: str | None) -> str:
        """The line that stays of *asked*."""
        try:
            wide = os.get_terminal_size(self._typed).columns
        except OSError:
            wide = 80
        path, form = asked.question["path"], asked.question["form"]
        return self._colors.of(answered(path, form, value, source=source, wide=wide))

    def close(self, asked: Asked, said: str | None) -> None:
        """*asked* doesn't wait any more, or never came to it. *said* is the line that
        stays of it."""
        with deferred_signal_region(), self._lock, contextlib.suppress(OSError):
            if asked not in self._open:
                return
            self._open.remove(asked)
            self._forms.pop(id(asked), None)
            if self._shows is not None and self._shows.asked is asked:
                if is_in_front(self._typed):
                    self._discard()
                self._leave(said)
            elif said is not None:
                self._say(said)

    def stop(self) -> None:
        """The run has ended, and asks nothing any more."""
        self._leave()
        if output.put_terminal_back == self._end_at_once:
            output.put_terminal_back = None

    def _turn(self, asked: Asked) -> Typed | None:
        if self._has_gone:
            return None
        shows = self._shows
        if shows is not None and shows.editor is not None:
            return self._edited(shows, shows.editor) if shows.asked is asked else None
        if not is_in_front(self._typed):
            if not asked.was_announced:
                asked.was_announced = True
                self._screen.write(announcement(asked))
            # Its settings are those of another program by now.
            self._screen.lose()
            return None
        current = next((each for each in self._open if not each.is_put_off), None)
        if current is None:
            if asked is self._open[0] and self._has_line():
                asked.is_put_off = False
            return None
        if asked is not current:
            return None
        if shows is None or shows.asked is not asked:
            shows = self._show(asked)
        elif not self._screen.is_taken:
            self._screen.take()
            self._draw(shows)
        return self._take(shows)

    def _show(self, asked: Asked) -> _Shown:
        self._discard()
        output.hide_live_regions()
        size = self._screen.size()
        today = datetime.now().astimezone().date()
        # What was typed before it was put off is still there.
        form = self._forms.setdefault(id(asked), DrawnForm(asked.question, size=size, today=today, places=asked.places))
        form.resize(size)
        if asked.ctrl_c is not None:
            form.ctrl_c_does(asked.ctrl_c, as_esc=True)
        self._shows = _Shown(asked, form, size=size)
        bell = "" if asked.was_announced else "\a"
        asked.was_announced = True
        output.put_terminal_back = self._end_at_once
        self._screen.take(first=bell)
        if self._colors.asks_for_background:
            self._screen.write(_ASK_FOR_BACKGROUND)
        self._draw(self._shows)
        return self._shows

    def _draw(self, shows: _Shown, *, is_whole: bool = True) -> None:
        shows.looked_at = self._now()
        lines = shows.form.lines(shows.asked.clock())
        self._screen.draw([self._colors.of(line) for line in lines], is_whole=is_whole)

    def _take(self, shows: _Shown) -> Typed | None:
        size = self._screen.size()
        if size != shows.size:
            shows.size = size
            shows.form.resize(size)
            self._draw(shows)
        keys = self._read(shows.keys)
        typed = None
        for key in keys:
            if key.name == "background":
                self._colors.on(key.text)
                continue
            if key.name == "ctrl+z":
                self._screen.pause_program()
                return Typed()
            typed = Typed()
            did = shows.form.key(key)
            if did.kind == "answer":
                self._draw(shows)
                return Typed(is_answered=True, answer=did.answer)
            if did.kind == "later":
                self._put_off(shows.asked)
                return Typed(is_put_off=True)
            if did.kind == "editor":
                self._edit(shows)
                return typed
        if keys:
            self._draw(shows)
        elif self._now() - shows.looked_at >= _CLOCK_S:
            self._draw(shows, is_whole=False)
        return typed

    def _read(self, keys: Keys) -> list[Key]:
        found: list[Key] = []
        has_read = False
        while select.select([self._typed], [], [], 0)[0]:
            read = os.read(self._typed, 65536)
            if not read:
                raise OSError("the terminal has gone")
            has_read = True
            found += keys.take(read)
        return found if has_read else keys.nothing_follows()

    def _put_off(self, asked: Asked) -> None:
        asked.is_put_off = True
        # Enter is for the next question if there is one.
        is_last = all(each.is_put_off for each in self._open)
        line = put_off(asked.question["path"], how=asked.command, is_next=is_last)
        self._leave(None if asked.command is None else self._colors.of(line))

    def _leave(self, said: str | None = None) -> None:
        """No question is shown now. *said* is a line that stays."""
        if self._shows is not None and self._shows.editor is not None:
            self._end(self._shows.editor)
        self._shows = None
        self._screen.put_back()
        self._say(said)

    def _say(self, line: str | None) -> None:
        output.hide_live_regions()
        if line is not None and not self._has_gone:
            with contextlib.suppress(OSError):
                self._screen.write(f"{line}\n")
        if self._shows is None:
            output.show_live_regions()

    def _end_at_once(self) -> None:
        """This program ends without its cleanup. Takes no lock."""
        shows = self._shows
        if shows is not None and shows.editor is not None:
            program = shows.editor.program
            program.terminate()
            deadline = time.monotonic() + _CLOSES_AT_THE_END_S
            while program.poll() is None and time.monotonic() < deadline:
                time.sleep(0.01)
            self._screen.settle()
            shutil.rmtree(shows.editor.file.parent, ignore_errors=True)
        self._screen.put_back_at_the_end()

    def _has_line(self) -> bool:
        """If somebody has pressed enter, while every question was put off."""
        if not select.select([self._typed], [], [], 0)[0]:
            return False
        return bool(os.read(self._typed, 65536))

    def _discard(self) -> None:
        """What is typed before a question is there must not answer it."""
        import termios

        with contextlib.suppress(termios.error):
            termios.tcflush(self._typed, termios.TCIFLUSH)

    # A text in an editor.

    def _edit(self, shows: _Shown) -> None:
        command = os.environ.get("VISUAL") or os.environ.get("EDITOR") or "vi"
        try:
            file = _file_with(shows.form.text_to_edit())
        except OSError as exc:
            shows.form.not_edited(f"There can't be a file for the editor: {exc.strerror}.")
            self._draw(shows)
            return
        self._screen.lend()
        process_token().has_editor = True
        try:
            # stdout can be a file.
            shown = self._screen.shown
            program = subprocess.Popen([*shlex.split(command), str(file)], stdin=self._typed, stdout=shown, stderr=shown)
        except (OSError, ValueError) as exc:
            process_token().has_editor = False
            shutil.rmtree(file.parent, ignore_errors=True)
            why = exc.strerror if isinstance(exc, OSError) else str(exc)
            shows.form.not_edited(f"The editor '{command}' can't be opened: {why}. Set VISUAL or EDITOR to another one.")
            self._screen.take()
            self._draw(shows)
            return
        shows.editor = _Editor(program, file, self._now())

    def _edited(self, shows: _Shown, editor: _Editor) -> Typed | None:
        if editor.program.poll() is None:
            if self._now() - editor.counted_at < _EDITING_S:
                return None
            editor.counted_at = self._now()
            return Typed()
        try:
            shows.form.edited(editor.file.read_text(encoding="utf-8"))
        except (OSError, ValueError):
            shows.form.not_edited("The editor has left no text that can be read.")
        shows.editor = None
        self._end(editor)
        self._screen.take()
        self._draw(shows)
        return Typed()

    def _end(self, editor: _Editor) -> None:
        try:
            if editor.program.poll() is None:
                editor.program.terminate()
                with contextlib.suppress(subprocess.TimeoutExpired):
                    editor.program.wait(_CLOSES_S)
                self._screen.settle()
            time.sleep(_ON_ITS_WAY_S)
        finally:
            process_token().has_editor = False
            shutil.rmtree(editor.file.parent, ignore_errors=True)
