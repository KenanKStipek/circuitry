"""A program on a terminal of its own, for the tests that type into one."""

from __future__ import annotations

import os
import re
import select
import subprocess
import sys
import time
from collections.abc import Mapping, Sequence
from pathlib import Path

SECONDS = 60
#: Makes the terminal the one that its keys, such as Ctrl-C, belong to.
_OWN = "import fcntl, os, sys, termios; os.setsid(); fcntl.ioctl(0, termios.TIOCSCTTY, 0); os.execvp(sys.argv[1], sys.argv[1:])"
_ESCAPES = re.compile(r"\x1b\[[0-9;?]*[A-Za-z]")


class OnTerminal:
    """*program* with its stdin and its stderr on a terminal. What it writes to stdout
    goes to *stdout*, or to the terminal, too."""

    def __init__(
        self, program: Sequence[str], *, cwd: Path, env: Mapping[str, str], stdout: Path | None = None
    ) -> None:
        import pty

        self._keys, theirs = pty.openpty()
        out = theirs if stdout is None else os.open(stdout, os.O_WRONLY | os.O_CREAT | os.O_TRUNC)
        self.process = subprocess.Popen(
            [sys.executable, "-c", _OWN, *program], cwd=cwd, env=env, stdin=theirs, stdout=out, stderr=theirs
        )
        for fd in {theirs, out}:
            os.close(fd)
        self._shown = b""
        self._is_open = True

    @property
    def screen(self) -> str:
        """All that was shown and typed, without what moves the cursor or colors it."""
        text = self._shown.decode("utf-8", "replace").replace("\r\n", "\n")
        return _ESCAPES.sub("", text)

    def _read(self, seconds: float) -> bool:
        """False once the program has closed its side."""
        if select.select([self._keys], [], [], seconds)[0]:
            try:
                read = os.read(self._keys, 65536)
            except OSError:
                read = b""
            self._shown += read
            return bool(read)
        return True

    def see(self, text: str, *, count: int = 1) -> None:
        """Wait until *text* was shown *count* times."""
        deadline = time.monotonic() + SECONDS
        while self.screen.count(text) < count:
            goes_on = self._read(0.1)
            if not goes_on or time.monotonic() > deadline:
                raise AssertionError(f"{text!r} never came {count} times. There is:\n{self.screen}")

    def type(self, text: str) -> None:
        os.write(self._keys, text.encode())

    def answer(self, prompt: str, line: str, *, count: int = 1) -> None:
        """Type *line* once *prompt* is there."""
        self.see(prompt, count=count)
        self.type(f"{line}\n")

    def hang_up(self) -> None:
        """Close the terminal."""
        self._is_open = False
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
            self.process.kill()
            self.process.wait()
        if self._is_open:
            self.hang_up()
