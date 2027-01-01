"""What a document leaves open, as the proof of its ``rules:`` sees it (#1318).

An outline has the steps of a compiled document in their order, and of each one
only what can change which steps run: whether it can fail, how often it is tried,
what it can answer. ``core.rules_outline`` makes it. Nothing in this package knows
the engine that runs a document, so that the proof can stand in another one, too.
"""

from __future__ import annotations

from collections.abc import Callable
from dataclasses import dataclass
from typing import Union

__all__ = [
    "STALE",
    "UNKNOWN",
    "UNSET",
    "Answer",
    "Condition",
    "Effect",
    "Group",
    "If",
    "Loop",
    "Off",
    "Open",
    "Step",
    "Use",
]

#: What a cell can hold besides one of its values: nothing was written there yet,
#: and nobody can say what is there.
UNSET = -1
UNKNOWN = -2
#: Written, not read: what is there is from an earlier pass, if anything is.
STALE = -3


@dataclass(frozen=True)
class Answer:
    """One kind of result that a step can have."""

    #: Which value of the step's cell it is.
    value: int
    #: In words, if somebody picks it.
    said: str | None = None
    #: What ``expect`` can say of it.
    passes: frozenset[bool] = frozenset({True})


@dataclass(frozen=True, eq=False)
class Condition:
    """The condition of an ``if`` or a ``while``."""

    #: Whether a model says it.
    by_model: bool
    #: The cells it reads, and what can come of it ("yes", "no", "fails") with
    #: these values in them.
    reads: tuple[int, ...]
    outcomes: Callable[[tuple[int, ...]], frozenset[str]]


@dataclass(frozen=True, eq=False)
class Step:
    """A prompt, a tool, a yield or a report."""

    path: str
    shown: str
    answers: tuple[Answer, ...] = (Answer(0),)
    cell: int | None = None
    attempts: int = 1
    can_fail: bool = True
    absorbs: bool = False


@dataclass(frozen=True, eq=False)
class Off:
    """A step that is switched off. It leaves null in its cell."""

    path: str
    shown: str
    cell: int | None = None


@dataclass(frozen=True, eq=False)
class If:
    path: str
    shown: str
    condition: Condition
    then: tuple[Effect, ...]
    other: tuple[Effect, ...]
    on_error: str = "fail"


@dataclass(frozen=True, eq=False)
class Loop:
    path: str
    shown: str
    body: tuple[Effect, ...]
    #: None for a loop over a list.
    condition: Condition | None
    #: How long the list is, if that is known, and whether it is too long, or can be.
    items: int | None = None
    too_long: bool = False
    least: int = 0
    most: int | None = None
    on_error: str = "fail"
    #: How many passes run at the same time. 0: one after the other.
    at_once: int = 0
    #: The cells of its body, and whether each pass begins with empty ones.
    cells: tuple[int, ...] = ()
    is_named: bool = True
    #: Those in which an earlier pass can have left something, without a name.
    stale: tuple[int, ...] = ()
    #: Whether it can begin again with what it left itself.
    again: bool = False


@dataclass(frozen=True, eq=False)
class Group:
    path: str
    shown: str
    steps: tuple[Effect, ...]
    cleanup: tuple[Effect, ...] = ()
    #: How many branches run at the same time. 0: one step after the other.
    at_once: int = 0
    stop_on_error: bool = False
    absorbs: bool = False


@dataclass(frozen=True, eq=False)
class Use:
    path: str
    shown: str
    child: Group
    answers: tuple[Answer, ...] = (Answer(0),)
    cell: int | None = None
    attempts: int = 1
    absorbs: bool = False
    cells: tuple[int, ...] = ()


@dataclass(frozen=True, eq=False)
class Open:
    """What runs here is only known during the run."""

    path: str
    shown: str
    why: str
    cell: int | None = None
    absorbs: bool = False


Effect = Union[Step, Off, If, Loop, Group, Use, Open]  # noqa: UP007
