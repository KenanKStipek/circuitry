"""Textual terminal UI for Circuitry.

The UI itself lives behind the optional ``tui`` extra so the base install
stays dependency-light. Nothing in this module imports ``textual`` at
import time — :func:`textual_available` probes for it, and the app is
imported lazily inside :func:`run_tui`.
"""

from __future__ import annotations

import importlib.util
import sys
from typing import IO, Any

from ..python_libraries import how_to_add

__all__ = [
    "how_to_get_textual",
    "run_tui",
    "should_launch_tui",
    "textual_available",
]


def how_to_get_textual() -> str:
    """What ``cof tui`` says where the library isn't installed."""
    return f"The Circuitry TUI needs the library textual.\n\n{how_to_add('textual')}"


def textual_available() -> bool:
    """Return True when the optional ``textual`` dependency is importable."""
    try:
        return importlib.util.find_spec("textual") is not None
    except (ImportError, ValueError):
        # A partially-installed or shadowed ``textual`` raises rather than
        # returning None; treat it the same as "not installed".
        return False


def _isatty(stream: IO[Any] | None) -> bool:
    """True when ``stream`` is a live terminal, tolerating odd streams."""
    isatty = getattr(stream, "isatty", None)
    if isatty is None:
        return False
    try:
        return bool(isatty())
    except (OSError, ValueError):
        # Closed or detached streams (pytest capture, daemonized runs).
        return False


def should_launch_tui() -> bool:
    """Decide whether a bare ``cof`` invocation should open the TUI.

    Both ends of the pipe must be a terminal — ``cof | cat`` and
    ``cof < file`` keep the plain CLI behaviour — and the optional extra
    must be installed.
    """
    return _isatty(sys.stdin) and _isatty(sys.stdout) and textual_available()


def run_tui() -> None:
    """Launch the Textual app. Requires the ``tui`` extra to be installed.

    Console logging is detached for the lifetime of the app so a stray
    ``logger.info`` cannot paint over the frame; file handlers keep receiving
    every record, and the original handlers are restored on exit.
    """
    from .app import CircuitryApp
    from .log import tui_logging

    with tui_logging():
        CircuitryApp().run()
