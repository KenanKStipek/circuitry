"""What a document leaves open, as the proof of its ``rules:`` sees it (#1318).

An outline has the steps of a compiled document in their order, and of each one
only what can change which steps run: whether it can fail, how often it is tried,
what it can answer. ``core.rules_outline`` makes it. Nothing in this package knows
the engine that runs a document, so that the proof can stand in another one, too.
"""

from __future__ import annotations

from collections.abc import Callable
from dataclasses import dataclass
from typing import Any, Union

__all__ = [
    "STALE",
    "UNKNOWN",
    "UNSET",
    "Answer",
    "Condition",
    "Effect",
    "Given",
    "Group",
    "If",
    "Length",
    "Loop",
    "Meta",
    "Off",
    "Open",
    "Source",
    "Step",
    "Use",
]

#: What a cell can hold besides one of its values: nothing was written there yet,
#: and nobody can say what is there.
UNSET = -1
UNKNOWN = -2
#: Written, not read: what is there is from an earlier pass, if anything is.
STALE = -3


#: What a value comes from, for two things on a way that go back to the same one: the
#: number of a cell, or a name. None: nobody can say, and so nothing is sure about it.
Source = Any


@dataclass(frozen=True)
class Answer:
    """One kind of result that a step can have."""

    #: Which value of the step's cell it is.
    value: int
    #: In words, if somebody picks it.
    said: str | None = None
    #: What ``expect`` can say of it.
    passes: frozenset[bool] = frozenset({True})
    #: What has to have a certain value for this one, and nobody has looked whether it can.
    guess: tuple[Source, ...] = ()
    #: There may be no such value: it is only known what the conditions say of it.
    is_assumed: bool = False
    #: How many questions ``expect`` asks about it.
    weight: int = 0
    #: What has to come of the condition that the step works out, for it to give this.
    needs: frozenset[str] | None = None


@dataclass(frozen=True)
class Meta:
    """What is noted of how a step went, where a condition asks for that."""

    cell: int
    well: tuple[Answer, ...]
    failed: tuple[Answer, ...]


@dataclass(frozen=True)
class Given:
    """A value that is there before a condition reads it: an input, or what a loop goes
    through. It gets one when it is first read, and keeps it."""

    cell: int
    shown: str
    answers: tuple[Answer, ...]


@dataclass(frozen=True, eq=False)
class Condition:
    """The condition of an ``if`` or a ``while``, an ``expect`` that reads more than the
    ``value`` of its step, or what the tool ``cel`` works out."""

    #: Whether a model says it.
    by_model: bool
    #: The cells it reads, and what can come of it ("yes", "no", "fails") with
    #: these values in them; and if the second argument is true, only that for which
    #: each of the *guesses* has to go one way.
    reads: tuple[int, ...]
    outcomes: Callable[..., frozenset[str]]
    #: How many questions it asks about each of them.
    weights: tuple[int, ...] = ()
    #: What its other parts read, that aren't followed.
    guesses: tuple[Source, ...] = ()
    given: tuple[Given, ...] = ()
    #: All that it goes back to: what it reads, and what that is made of.
    sources: frozenset[Source] = frozenset()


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
    #: Whether everybody knows how: a program, a model or a question can. A template
    #: that can't be filled in is another matter.
    surely_fails: bool = True
    #: The question whose answer it gives: "yes" is true, "no" is false, "empty" null.
    works_out: Condition | None = None
    #: What ``expect`` asks, if it reads more than the value.
    expects: Condition | None = None
    #: Whether what comes behind it is only reached with certain values, also of other
    #: steps.
    is_gate: bool = False
    meta: Meta | None = None
    #: What decides whether it fails, if that is the same each time for the same.
    goes_by: tuple[Source, ...] = ()


@dataclass(frozen=True, eq=False)
class Off:
    """A step that is switched off. It leaves null in its cell."""

    path: str
    shown: str
    cell: int | None = None
    meta: Meta | None = None


@dataclass(frozen=True, eq=False)
class If:
    path: str
    shown: str
    condition: Condition
    then: tuple[Effect, ...]
    other: tuple[Effect, ...]
    on_error: str = "fail"


@dataclass(frozen=True, eq=False)
class Length:
    """How many things are in the list of a loop, where something else reads it, too."""

    cell: int
    #: With this value in the cell, at least and at most (None: any number). With True, how
    #: many are in the one that stands there for all of its kind.
    of: Callable[[int, bool], tuple[int, int | None]]
    #: As many passes are counted, as that is asked about the list.
    counted: int
    given: tuple[Given, ...] = ()
    #: Whether it has to be followed all the same: it is made of a value that has a cell of
    #: its own, or not every list can be there.
    is_made: bool = False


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
    #: The list, what that is made of, and the cell of what the loop goes through.
    source: Source = None
    made_of: tuple[Source, ...] = ()
    item: int | None = None
    length: Length | None = None
    #: Whether the list is the one that stands for all of its kind.
    is_exact: bool = False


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
    inputs: tuple[int, ...] = ()
    expects: Condition | None = None
    is_gate: bool = False
    meta: Meta | None = None


@dataclass(frozen=True, eq=False)
class Open:
    """What runs here is only known during the run."""

    path: str
    shown: str
    why: str
    cell: int | None = None
    absorbs: bool = False
    attempts: int = 1
    meta: Meta | None = None


Effect = Union[Step, Off, If, Loop, Group, Use, Open]  # noqa: UP007
