"""The state of a run, kept beside its open questions.

When the computer restarts, or the run is killed, ``state.json`` in the folder of its
questions (:mod:`~circuitry.ask.folder`) is what another run goes on from. It has the
text that ``--live-state`` writes. A step that has finished is in it before the next one
of its branch begins, so that nothing is done twice. electricity has a port in
``electricity-ask/src/kept_state.rs``.
"""

from __future__ import annotations

import logging
import os
import threading
from collections.abc import Callable, Mapping
from pathlib import Path
from typing import Any

from ..core.cancellation import deferred_signal_region
from ..core.saved_state import dumps_saved_state
from .folder import put

logger = logging.getLogger(__name__)

_FILE = "state.json"


class KeptState:
    """Called as ``Store.on_write``, and as an observer of the steps that begin and finish.
    *lock* is the one of the store: who holds it can read the state."""

    def __init__(self, *, lock: threading.RLock, on_failure: Callable[[str], None]) -> None:
        self._lock = lock
        self._on_failure = on_failure
        #: None if nobody could know that this run asks something.
        self._state: dict[str, Any] | None = None
        #: The threads that have finished a step, and whether they have begun the next one.
        #: What they hand over is written until then: the end of the step, and what comes of
        #: it without another step, like a try of a `use` that failed or a plan that was made.
        self._finished: dict[int, bool] = {}
        #: Counts what was handed over, to write only what is new.
        self._version = 0
        self._written: int | None = None
        self._folder: Path | None = None
        self._open_questions = 0
        self._until_the_end = False
        self._has_failed = False

    def on_start(self, _path: str, _node: Mapping[str, Any]) -> None:
        """Called before the state in which the step begins is handed over."""
        if threading.get_ident() in self._finished:
            self._finished[threading.get_ident()] = True

    def on_complete(self, _path: str, _node: Mapping[str, Any]) -> None:
        self._finished[threading.get_ident()] = False

    def on_write(self, state: dict[str, Any]) -> None:
        with deferred_signal_region(), self._lock:
            self._state = state
            has_begun = self._finished.get(threading.get_ident())
            if has_begun is not None:
                self._version += 1
            if has_begun:
                del self._finished[threading.get_ident()]
            self._write_what_is_new()

    def keep_until_the_end(self, folder: Path) -> None:
        """For a run that goes on, whose ``state.json`` is there already."""
        with deferred_signal_region(), self._lock:
            self._folder, self._until_the_end = folder, True
            self._write_what_is_new()

    def open_question(self, folder: Path) -> bool:
        """Whether the state is there now, for a question that is about to be asked."""
        with deferred_signal_region(), self._lock:
            self._folder = folder
            self._open_questions += 1
            self._write_what_is_new()
            return self._written is not None

    def close_question(self) -> None:
        with deferred_signal_region(), self._lock:
            self._open_questions -= 1
            if not self._open_questions and not self._until_the_end:
                self._remove()

    def close(self) -> None:
        """The run has ended."""
        with deferred_signal_region(), self._lock:
            self._remove()
            self._folder = None

    def _remove(self) -> None:
        if self._folder is not None:
            try:
                os.unlink(self._folder / _FILE)
            except OSError:
                pass
        self._written = None

    def _write_what_is_new(self) -> None:
        if self._state is None or self._folder is None or self._written == self._version or self._has_failed:
            return
        if not self._open_questions and not self._until_the_end:
            return
        try:
            put(self._folder, _FILE, dumps_saved_state(self._state) + "\n")
            self._written = self._version
        except Exception as exc:
            logger.debug("could not write %s", self._folder / _FILE, exc_info=True)
            # An old one would have a later run do again what is done.
            self._remove()
            self._has_failed = True
            self._on_failure(
                "The state of this run can't be saved beside its question, so the question "
                f"won't outlive a restart of the computer: {exc}"
            )
