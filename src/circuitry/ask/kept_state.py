"""The state of a run, kept beside its open questions.

When a step begins, and whenever nothing begins any more (a question, the pause between two
tries, a long step in another branch), ``state.json`` in the folder of the run's questions
(:mod:`~circuitry.ask.folder`) has every end and every try that came before. Another run goes
on from it when the computer restarts, or the run is killed, and nothing is done twice. It
has the text that ``--live-state`` writes.

What is handed over (``Store.on_write``) is written. What isn't is named where it is handed
over (``Store.set``, *passing*), so that a mark which somebody forgets costs a little time,
and never a step. electricity has a port in ``electricity-ask/src/kept_state.rs``, which
writes when a step begins and when all of the run waits.
"""

from __future__ import annotations

import logging
import os
import threading
from collections.abc import Callable
from pathlib import Path
from typing import Any

from ..core.cancellation import deferred_signal_region
from ..core.saved_state import dumps_saved_state
from ..core.store import is_passing
from .folder import put

logger = logging.getLogger(__name__)

_FILE = "state.json"


class KeptState:
    """Called as ``Store.on_write``. *lock* is the one of the store: who holds it can read
    the state."""

    def __init__(self, *, lock: threading.RLock, on_failure: Callable[[str], None]) -> None:
        self._lock = lock
        self._on_failure = on_failure
        #: None if nobody could know that this run asks something.
        self._state: dict[str, Any] | None = None
        self._is_written = False
        self._folder: Path | None = None
        self._open_questions = 0
        self._until_the_end = False
        self._has_failed = False

    def on_write(self, state: dict[str, Any]) -> None:
        with deferred_signal_region(), self._lock:
            self._state = state
            if not is_passing():
                self._write()

    def keep_until_the_end(self, folder: Path) -> None:
        """For a run that goes on, whose ``state.json`` is there already."""
        with deferred_signal_region(), self._lock:
            self._folder, self._until_the_end = folder, True
            self._write()

    def open_question(self, folder: Path) -> bool:
        """Whether the state is there now, for a question that is about to be asked."""
        with deferred_signal_region(), self._lock:
            self._folder = folder
            self._open_questions += 1
            self._write()
            return self._is_written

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
        self._is_written = False

    def _write(self) -> None:
        if self._state is None or self._folder is None or self._has_failed:
            return
        if not self._open_questions and not self._until_the_end:
            return
        try:
            put(self._folder, _FILE, dumps_saved_state(self._state) + "\n")
            self._is_written = True
        except Exception as exc:
            logger.debug("could not write %s", self._folder / _FILE, exc_info=True)
            # An old one would have a later run do again what is done.
            self._remove()
            self._has_failed = True
            self._on_failure(
                "The state of this run can't be saved beside its question, so the question "
                f"won't outlive a restart of the computer: {exc}"
            )
