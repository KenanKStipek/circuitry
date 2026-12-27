"""ResilientConsole must survive a hung-up tty during a Live/Status region, not
just a plain ``print`` (issue #357), but must not swallow an
unrelated OSError from a redirected file or pipe (issue #357)."""

from __future__ import annotations

import errno
import io
import json
import logging
import os
import re

import pytest
from rich.syntax import Syntax
from rich.table import Table

from circuitry.cli.logging_setup import configure_cli_logging, reset_cli_logging
from circuitry.output import ResilientConsole, console, console_on_stderr


class _HungUpTTY(io.TextIOBase):
    """A file-like object whose every write fails like a terminal that just
    hung up (EIO), not like a closed pipe (EPIPE)."""

    def __init__(self) -> None:
        self._devnull_fd = os.open(os.devnull, os.O_WRONLY)

    def write(self, text: str) -> int:
        raise OSError(errno.EIO, "Input/output error")

    def isatty(self) -> bool:
        return True

    def fileno(self) -> int:
        return self._devnull_fd

    def flush(self) -> None:
        pass

    def close(self) -> None:
        os.close(self._devnull_fd)
        super().close()


class _FullDisk(io.TextIOBase):
    """A file-like object whose every write fails like a full disk
    (ENOSPC) -- a real failure, not a gone reader."""

    def __init__(self) -> None:
        self._devnull_fd = os.open(os.devnull, os.O_WRONLY)

    def write(self, text: str) -> int:
        raise OSError(errno.ENOSPC, "No space left on device")

    def isatty(self) -> bool:
        return False

    def fileno(self) -> int:
        return self._devnull_fd

    def flush(self) -> None:
        pass

    def close(self) -> None:
        os.close(self._devnull_fd)
        super().close()


def test_status_survives_a_terminal_hangup() -> None:
    """A spinner's own flush on exit must not let a plain OSError (EIO)
    escape -- Rich's own `_check_buffer` only ever catches `BrokenPipeError`,
    which would otherwise skip `cof run`'s `--out`/`--last` writes and its
    exit-130/143/129 mapping (issue #357)."""
    tty = _HungUpTTY()
    console = ResilientConsole(file=tty, force_terminal=True)
    try:
        with console.status("[cyan]Running…[/cyan]"):
            pass
        console.print("after the hangup")
        console.line()
    finally:
        tty.close()
    assert console.quiet is True


def test_print_survives_a_terminal_hangup() -> None:
    tty = _HungUpTTY()
    console = ResilientConsole(file=tty, force_terminal=True)
    try:
        console.print("hello")
    finally:
        tty.close()
    assert console.quiet is True


def test_print_does_not_swallow_a_full_disk() -> None:
    """A write failing for a reason other than a gone terminal/reader (here,
    `ENOSPC`) must still raise -- only `EIO`/`EPIPE` are best-effort
    (issue #357)."""
    disk = _FullDisk()
    console = ResilientConsole(file=disk, force_terminal=False)
    try:
        with pytest.raises(OSError) as exc_info:
            console.print("hello")
        assert exc_info.value.errno == errno.ENOSPC
    finally:
        disk.close()
    assert console.quiet is False


#: Puts text in the clipboard, clears the screen, starts a colour.
CONTROLS = "\x1b]52;c;ZWNobyBoaQ==\x1b\\\x07\x1b[2J\r\x9b31m\x7f\u202e\u2066"


def test_what_is_printed_only_shows_on_a_terminal() -> None:
    shown = io.StringIO()
    console = ResilientConsole(file=shown, force_terminal=True, color_system="standard", width=80)
    table = Table()
    table.add_column("x")
    table.add_row(f"cell{CONTROLS}")
    console.print(f"[red]an[/red] error{CONTROLS}\tand\nmore")
    console.print(table)
    console.print(Syntax(f"# source{CONTROLS}", "yaml"))
    text = shown.getvalue()
    # The console's own colours are there, and of the text only what shows.
    assert "\x1b[31man\x1b[0m" in text
    words = re.sub(r"\x1b\[[0-9;]*m", "", text)
    assert {c for c in words if not c.isprintable()} == {"\n"}
    for word in ("error]52;c;", "cell]52;c;", "# source]52;c;"):
        assert word in words


def test_a_link_in_a_style_does_not_reach_the_terminal() -> None:
    """Its address is written as it is, and the terminal acts on it."""
    shown = io.StringIO()
    console = ResilientConsole(file=shown, force_terminal=True, color_system="standard", width=80)
    console.print("[red link=x\x1b\\\x1bc]a[/] [link=https://x.test]b[/link]")
    assert shown.getvalue() == "\x1b[31ma\x1b[0m b\n"


def test_data_that_goes_elsewhere_is_left_as_it_is() -> None:
    written = io.StringIO()
    ResilientConsole(file=written).print_json('{"a": "x\x85\x7f"}')
    assert json.loads(written.getvalue()) == {"a": "x\x85\x7f"}


def test_a_warning_on_stderr_only_shows(capsys: pytest.CaptureFixture[str]) -> None:
    configure_cli_logging()
    try:
        logging.getLogger("circuitry.x").warning("named %s", CONTROLS)
    finally:
        reset_cli_logging()
    assert capsys.readouterr().err == "WARNING: named ]52;c;ZWNobyBoaQ==\\[2J31m\n"


def test_console_on_stderr_asks_that_stream_whether_it_shows_colour(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """stdout is a terminal, stderr a file: no escape sequence goes there."""

    class _Terminal(io.StringIO):
        def isatty(self) -> bool:
            return True

    out, err = _Terminal(), io.StringIO()
    monkeypatch.setenv("TERM", "xterm-256color")
    monkeypatch.delenv("NO_COLOR", raising=False)
    monkeypatch.setattr("sys.stdout", out)
    monkeypatch.setattr("sys.stderr", err)
    monkeypatch.setattr(console, "_color_system", console._detect_color_system())

    with console_on_stderr():
        console.print("[green]a step[/green]")
    console.print("[green]the rest[/green]")

    assert err.getvalue() == "a step\n"
    assert "the rest" in out.getvalue()
    assert "\x1b[" in out.getvalue()
