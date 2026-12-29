"""What the programs that a run starts have as their stdin, and in their environment.

They inherit the stdin of the run. But in a run that may ask a question, the lines
there are its answers, so every program gets an empty stdin instead: one that
reads would take them away. Each finds the id of the run in ``CIRCUITRY_RUN_ID``, so
that ``cof answer`` can tell a program from a person. electricity has a port in
``electricity-tools/src/programs_of_run.rs``.
"""

from __future__ import annotations

import os
import subprocess
from collections.abc import Iterator, Mapping
from contextlib import contextmanager
from contextvars import ContextVar
from dataclasses import dataclass

RUN_ID = "CIRCUITRY_RUN_ID"


@dataclass
class _OfRun:
    has_empty_stdin: bool = False
    run_id: str | None = None


_of_run: ContextVar[_OfRun | None] = ContextVar("programs_of_run", default=None)


@contextmanager
def programs_of_a_run() -> Iterator[None]:
    """Around a run, so that what is said here holds for this one alone, in all of
    its threads."""
    token = _of_run.set(_OfRun())
    try:
        yield
    finally:
        _of_run.reset(token)


def empty_program_stdin() -> None:
    """From here on every program that the run starts gets an empty stdin."""
    of_run = _of_run.get()
    if of_run is not None:
        of_run.has_empty_stdin = True


def tell_programs(run_id: str) -> None:
    """From here on every program that the run starts knows its id."""
    of_run = _of_run.get()
    if of_run is not None:
        of_run.run_id = run_id


def program_stdin() -> int | None:
    """The ``stdin`` of a program that is given no input, for ``Popen``."""
    of_run = _of_run.get()
    return subprocess.DEVNULL if of_run is not None and of_run.has_empty_stdin else None


def program_env(env: Mapping[str, str] | None) -> dict[str, str] | None:
    """The ``env`` of a program, for ``Popen``: *env*, or None for that of this process."""
    of_run = _of_run.get()
    if of_run is None or of_run.run_id is None:
        return None if env is None else dict(env)
    return {**(os.environ if env is None else env), RUN_ID: of_run.run_id}
