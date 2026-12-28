"""``cof run --until``: the run ends after one step, as a success (#1106).

The step is recognised by the path that its ``effect_complete`` is fired with,
which is absolute everywhere (in a tree's branch, in a ``use``'s child, in a
reflector's plan). The list of effects that the step stands in notices it right
after the step, on the same thread, and raises ``RunStopped``: every container
around it is left unfinished and without an error, so an ordinary ``--resume``
goes on from there, and every ``finally:`` runs. What an earlier run left of the
effects after the step is dropped, or ``--resume`` would take it for this run's.

Before that, the decision that comes next in the same list is made: the
``while`` of the loop whose pass ends with the step, or the question of an
``if`` that follows it. Branches of a tree that run at the same time finish.
"""

from __future__ import annotations

import threading
from collections.abc import Callable, Mapping
from typing import Any

from .cancellation import get_token
from .disabled import is_enabled
from .resume import RegionResume

__all__ = ["RUNTIME_CONFIG_KEY", "RegionStop", "RunStopped", "StopAfter", "stop_after"]

RUNTIME_CONFIG_KEY = "_stop_after"


class RunStopped(BaseException):
    """The run has reached its ``--until``. A ``BaseException``, because no
    ``on_error`` and no ``retries`` may take it for a failure."""


class _Mark(threading.local):
    ended = False
    question_next = True


class StopAfter:
    def __init__(self, path: str, *, already_set: bool = False) -> None:
        self.path = path
        #: The step's value was given with ``--set``: it never runs, and the
        #: list that it stands in stops right after it.
        self.already_set = already_set
        #: Whether the step ended in this run.
        self.reached = already_set
        self._started = False
        #: The mark that a step's end leaves for the list around it. Each thread has its
        #: own: in passes or branches that run at the same time, the step can have one
        #: path, and it ends in each of them.
        self._here = _Mark()

    def observe(self, effect_path: str, _node: Mapping[str, Any]) -> None:
        """An ``effect_complete`` observer. A ``finally:`` step never counts."""
        if effect_path == self.path and not get_token().in_cleanup():
            self.reached = True
            self._here.ended = True
            self._here.question_next = True

    def observe_start(self, effect_path: str, _node: Mapping[str, Any]) -> None:
        self._started = self._started or effect_path == self.path

    def observe_report(self, effect_path: str, *_said: Any) -> None:
        """A report starts and completes nothing. One without a name comes with
        the path of the group around it, which has started."""
        if not self._started:
            self.observe(effect_path, {})

    def hand_on(self) -> None:
        """What this thread is running ended although the step was in it: the
        list around it stops, and asks nothing more."""
        self._here.ended = True
        self._here.question_next = False

    def take(self) -> bool:
        """True once, on the thread that the step ended on."""
        ended, self._here.ended = self._here.ended, False
        return ended

    @property
    def question_next(self) -> bool:
        """Whether the step that ``take`` told of last on this thread lets the question
        after it be asked."""
        return self._here.question_next


def stop_after(runtime_config: Mapping[str, Any]) -> StopAfter | None:
    """The step that the run stops after. None in a ``finally:``, which always
    runs whole and never takes the mark of the step that it cleans up after."""
    if get_token().in_cleanup():
        return None
    found = runtime_config.get(RUNTIME_CONFIG_KEY)
    return found if isinstance(found, StopAfter) else None


class RegionStop:
    """Watches one list of effects for the step that the run stops after.

    *region* says what of the list is reused, and *forget* drops what an earlier
    run saved of its effects from an index on."""

    def __init__(
        self,
        runtime_config: Mapping[str, Any],
        region: RegionResume,
        forget: Callable[[int], None],
    ) -> None:
        self._stop = stop_after(runtime_config)
        self._region = region
        self._forget = forget
        self._index = -1
        self.stopping = False
        self._asked = False

    def only_asks(self, effect: Any) -> bool:
        """Called before each effect: raises if the run ends here, True if
        *effect* is an ``if`` that is asked and goes no further."""
        self._index += 1
        if not self.stopping or not is_enabled(effect):
            return False
        from .conditional import ConditionalDefinition

        assert self._stop is not None
        if self._stop.question_next and isinstance(effect, ConditionalDefinition):
            self._asked = True
            return True
        raise self._ends_before(self._index)

    def _ends_before(self, index: int) -> RunStopped:
        # After a report nothing else has to run again (see `RegionResume`), so
        # an ordinary resume still reuses the effects that come next.
        if not self._region.asks_nodes:
            self._forget(index)
        return RunStopped()

    def ended_inside(self) -> None:
        """The run ended in the effect that ``only_asks`` was called for."""
        self._forget(self._index + 1)

    def after(self, *, was_set: bool = False) -> None:
        """Called after each effect; *was_set* if it is the one of ``--set``."""
        if self._asked:
            raise self._ends_before(self._index + 1)
        if self._stop is None:
            return
        if self._stop.take() or (was_set and self._stop.already_set):
            self.stopping = True

    def failed(self) -> None:
        """The list ends with an error of its own: what absorbs it ends the run."""
        if self._stop is not None and (self._stop.take() or self.stopping):
            self._stop.hand_on()

    def at_the_end(self) -> None:
        if self.stopping:
            raise RunStopped
