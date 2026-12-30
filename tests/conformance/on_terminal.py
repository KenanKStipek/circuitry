"""A program on a terminal of its own, for the tests that type into one."""

from __future__ import annotations

import codecs
import os
import re
import select
import struct
import subprocess
import sys
import time
from collections.abc import Callable, Mapping, Sequence
from pathlib import Path

from .screen import Screen

SECONDS = 60
#: Makes the terminal the one that its keys, such as Ctrl-C, belong to.
_OWN = "import fcntl, os, sys, termios; os.setsid(); fcntl.ioctl(0, termios.TIOCSCTTY, 0); os.execvp(sys.argv[1], sys.argv[1:])"
#: A shell with one program: it takes the terminal back while that is stopped by
#: Ctrl-Z, and any line brings it to the front again, after ``bg`` the second one.
#: Without a parent that knows of jobs, the system doesn't stop a program.
_SHELL = """
import fcntl, os, signal, sys, termios
os.setsid()
fcntl.ioctl(0, termios.TIOCSCTTY, 0)
signal.signal(signal.SIGTTOU, signal.SIG_IGN)
job = os.fork()
if not job:
    os.setpgid(0, 0)
    os.tcsetpgrp(0, os.getpid())
    signal.signal(signal.SIGTTOU, signal.SIG_DFL)
    os.execvp(sys.argv[1], sys.argv[1:])
def end(*_):
    os.killpg(job, signal.SIGKILL)
    os._exit(1)
signal.signal(signal.SIGTERM, end)
while True:
    _, status = os.waitpid(job, os.WUNTRACED)
    os.tcsetpgrp(0, os.getpgrp())
    if not os.WIFSTOPPED(status):
        sys.exit(os.waitstatus_to_exitcode(status))
    os.write(2, b"[stopped]\\n")
    typed = os.read(0, 100)
    if typed == b"bg\\n":
        os.killpg(job, signal.SIGCONT)
        os.read(0, 100)
    os.tcsetpgrp(0, job)
    try:
        os.killpg(job, signal.SIGCONT)
    except (PermissionError, ProcessLookupError):
        pass  # It has ended.
"""
#: Those of a test.
_OPEN: list[OnTerminal] = []
_ESCAPES = re.compile(r"\x1b\[[0-9;?]*[A-Za-z]")


class OnTerminal:
    """*program* with its stdin and its stderr on a terminal. What it writes to stdout
    goes to *stdout*, or to the terminal, too. *has_shell* is for a program that is
    stopped by Ctrl-Z."""

    def __init__(
        self,
        program: Sequence[str],
        *,
        cwd: Path,
        env: Mapping[str, str],
        stdout: Path | None = None,
        size: tuple[int, int] | None = None,
        has_shell: bool = False,
    ) -> None:
        import pty

        self._keys, theirs = pty.openpty()
        self._name = os.ttyname(theirs)
        #: What stands on it, if it has a *size*: its columns and its lines.
        self.now: Screen | None = None
        if size is not None:
            self.now = Screen(*size)
            self.resize(size)
        out = theirs if stdout is None else os.open(stdout, os.O_WRONLY | os.O_CREAT | os.O_TRUNC)
        self.process = subprocess.Popen(
            [sys.executable, "-c", _SHELL if has_shell else _OWN, *program], cwd=cwd, env=env, stdin=theirs, stdout=out, stderr=theirs
        )
        for fd in {theirs, out}:
            os.close(fd)
        self._shown = b""
        self._decoder = codecs.getincrementaldecoder("utf-8")("replace")
        self._is_open = True
        self._has_shell = has_shell
        _OPEN.append(self)

    @property
    def written(self) -> str:
        """All that was written to it, as it came."""
        return self._shown.decode("utf-8", "replace")

    @property
    def screen(self) -> str:
        """All that was shown and typed, without what moves the cursor or colors it."""
        text = self.written.replace("\r\n", "\n")
        return _ESCAPES.sub("", text)

    def _read(self, seconds: float) -> bool:
        """False once the program has closed its side. What the others show meanwhile is
        read, too: a program waits as soon as its terminal takes no more."""
        for other in _OPEN:
            if other is not self:
                other._read_own(0)
        return self._read_own(seconds)

    def _read_own(self, seconds: float) -> bool:
        if select.select([self._keys], [], [], seconds)[0]:
            try:
                read = os.read(self._keys, 65536)
            except OSError:
                read = b""
            self._shown += read
            if self.now is not None:
                self.now.feed(self._decoder.decode(read))
            return bool(read)
        return True

    def see(self, text: str, *, count: int = 1) -> None:
        """Wait until *text* was shown *count* times."""
        deadline = time.monotonic() + SECONDS
        while self.screen.count(text) < count:
            goes_on = self._read(0.1)
            if not goes_on or time.monotonic() > deadline:
                raise AssertionError(f"{text!r} never came {count} times. There is:\n{self.screen}")

    def shows(self, *texts: str, without: str | None = None) -> str:
        """Wait until all of *texts* stand there at once, and *without* doesn't."""
        assert self.now is not None
        deadline = time.monotonic() + SECONDS
        # A form is drawn with ``wraps`` off: until it is on again, a line can be missing.
        while (
            not self.now.wraps
            or not all(text in str(self.now) for text in texts)
            or (without and without in str(self.now))
        ):
            goes_on = self._read(0.05)
            if not goes_on or time.monotonic() > deadline:
                raise AssertionError(f"{texts} never stood there without {without}. There is:\n{self.now}")
        return str(self.now)

    def gets(self, codes: str) -> None:
        """Wait until *codes*, which :meth:`see` doesn't look at, were written."""
        deadline = time.monotonic() + SECONDS
        while codes not in self.written:
            goes_on = self._read(0.05)
            if not goes_on or time.monotonic() > deadline:
                raise AssertionError(f"{codes!r} never came. There is:\n{self.written[-3000:]!r}")

    def waits_for(self, is_there: Callable[[], bool], what: str) -> None:
        """Read on until something that isn't on the terminal *is_there*."""
        deadline = time.monotonic() + SECONDS
        while not is_there():
            goes_on = self._read(0.05)
            if not goes_on or time.monotonic() > deadline:
                raise AssertionError(f"it never came that {what}. There is:\n{self.screen}")

    def write_from_elsewhere(self, text: str) -> None:
        """As a program that writes to the terminal itself."""
        with open(self._name, "w", encoding="utf-8") as terminal:
            terminal.write(text)

    def resize(self, size: tuple[int, int]) -> None:
        import fcntl
        import termios

        columns, lines = size
        fcntl.ioctl(self._keys, termios.TIOCSWINSZ, struct.pack("HHHH", lines, columns, 0, 0))
        if self.now is not None:
            self.now.resize(columns, lines)

    def settings(self) -> list[object]:
        """Those of the terminal, which a program can change."""
        import termios

        found = termios.tcgetattr(self._keys)
        # macOS notes there that it reads again what was typed before.
        found[3] &= ~termios.PENDIN
        return found

    def type(self, text: str) -> None:
        sent = text.encode()
        # The program may have to write before it reads on.
        for at in range(0, len(sent), 500):
            os.write(self._keys, sent[at : at + 500])
            if len(sent) > 500:
                self._read(0.01)

    def answer(self, prompt: str, line: str, *, count: int = 1) -> None:
        """Type *line* once *prompt* is there."""
        self.see(prompt, count=count)
        self.type(f"{line}\n")

    def hang_up(self) -> None:
        """Close the terminal."""
        self._is_open = False
        _OPEN.remove(self)
        os.close(self._keys)

    def ends(self) -> int:
        """Its exit code."""
        deadline = time.monotonic() + SECONDS
        while self.process.poll() is None:
            if self._is_open:
                self._read(0.05)
            else:
                time.sleep(0.05)
            if time.monotonic() > deadline:
                raise AssertionError(f"it never ended. There is:\n{self.screen}")
        while self._is_open and select.select([self._keys], [], [], 0)[0] and self._read(0):
            pass
        return self.process.returncode

    def close(self) -> None:
        if self.process.poll() is None:
            if self._has_shell:
                # It ends its program, too, which is in a group of its own.
                self.process.terminate()
                time.sleep(0.2)
            self.process.kill()
            deadline = time.monotonic() + SECONDS
            while self.process.poll() is None and time.monotonic() < deadline:
                # macOS doesn't end a program before all that it wrote was read.
                if not self._is_open or not self._read(0.05):
                    time.sleep(0.05)
        if self._is_open:
            self.hang_up()
