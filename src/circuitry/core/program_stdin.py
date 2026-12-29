"""What the programs that a run starts have as their stdin.

They inherit that of the run. But in a run that may ask a question, the lines
there are its answers, so every program gets an empty stdin instead: one that
reads would take them away. electricity has a port in
``electricity-tools/src/program_stdin.rs``.
"""

from __future__ import annotations

import subprocess
from collections.abc import Iterator
from contextlib import contextmanager
from contextvars import ContextVar
from dataclasses import dataclass


@dataclass
class _OfRun:
    is_empty: bool = False


_of_run: ContextVar[_OfRun | None] = ContextVar("program_stdin", default=None)


@contextmanager
def program_stdin_of_a_run() -> Iterator[None]:
    """Around a run, so that :func:`empty_program_stdin` holds for this one alone,
    in all of its threads."""
    token = _of_run.set(_OfRun())
    try:
        yield
    finally:
        _of_run.reset(token)


def empty_program_stdin() -> None:
    """From here on every program that the run starts gets an empty stdin."""
    of_run = _of_run.get()
    if of_run is not None:
        of_run.is_empty = True


def program_stdin() -> int | None:
    """The ``stdin`` of a program that is given no input, for ``Popen``."""
    of_run = _of_run.get()
    return subprocess.DEVNULL if of_run is not None and of_run.is_empty else None
