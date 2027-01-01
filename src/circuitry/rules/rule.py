"""A rule as a small machine beside the run: it sees each step begin and end, and
says when the rule is broken."""

from __future__ import annotations

from collections.abc import Callable
from dataclasses import dataclass

from .outline import Effect, If, Loop, Off

__all__ = ["BEGINS", "FAILED", "WELL", "Rule"]

#: What a step can do that a rule sees.
BEGINS, WELL, FAILED = "begins", "well", "failed"

# What `only_after` knows of the other step.
_NOT_YET, _ALLOWED, _FAILED, _NOT_SO = range(4)
_ORDINALS = ("", "first", "second", "third", "fourth", "fifth", "sixth", "seventh", "eighth")


def ordinal(n: int) -> str:
    """"second", "9th", "21st"."""
    if n < len(_ORDINALS):
        return _ORDINALS[n]
    ending = {1: "st", 2: "nd", 3: "rd"}.get(n % 10, "th") if n // 10 % 10 != 1 else "th"
    return f"{n}{ending}"


def _always_so(_cell: int | None, _value: int) -> frozenset[bool]:
    return frozenset({True})


@dataclass(frozen=True)
class Rule:
    step: str
    only_after: str | None = None
    when: str | None = None
    at_most: int | None = None
    always_after: str | None = None
    #: What ``when`` can say of a value (the cell, and which of its values).
    met: Callable[[int | None, int], frozenset[bool]] = _always_so
    #: How many questions it asks.
    weight: int = 1

    def __str__(self) -> str:
        if self.only_after is not None:
            when = f" ({self.when})" if self.when else ""
            return f"{self.step} runs only after {self.only_after}{when}"
        if self.at_most is not None:
            often = {0: "never runs", 1: "runs at most once"}.get(self.at_most)
            return f"{self.step} {often or f'runs at most {self.at_most} times'}"
        if self.always_after is not None:
            return f"{self.step} always runs after {self.always_after}"
        return f"{self.step} always runs"

    @property
    def other(self) -> str | None:
        """The second step that it names."""
        return self.only_after or self.always_after

    def roles_of(self, effect: Effect) -> tuple[bool, bool]:
        """Whether *effect* is the step of the rule, and whether it is the other one."""
        if isinstance(effect, Off) or (isinstance(effect, (If, Loop)) and not effect.path):
            return False, False
        return _is(effect.path, self.step), _is(effect.path, self.other)

    def roles_inside(self, path: str) -> tuple[bool, bool]:
        """The same for a step that nobody knows yet, somewhere in *path*."""
        return tuple(  # type: ignore[return-value]
            name is not None and ("." not in name or name.startswith(f"{path}."))
            for name in (self.step, self.other)
        )

    #: What it knows before the first step.
    start = 0

    def is_settled(self, now: int) -> bool:
        """Whether nothing can break it any more."""
        return self.only_after is None and self.at_most is None and (
            self.always_after is None and now == 1
        )  # fmt: skip

    def sees(self, now: int, role: int, what: str, is_met: bool = True) -> tuple[int, bool]:
        """What it knows after *what* of the step (*role* 0) or the other one (1),
        and whether that breaks it."""
        if self.only_after is not None:
            if role == 0:
                return now, what == BEGINS and now != _ALLOWED
            if what == BEGINS:
                return now, False
            return (_FAILED if what == FAILED else _ALLOWED if is_met else _NOT_SO), False
        if self.at_most is not None:
            now += role == 0 and what == BEGINS
            return now, now > self.at_most
        if self.always_after is not None:
            if role == 0:
                return (0 if what == BEGINS else now), False
            return 1, False
        return (1 if role == 0 and what == BEGINS else now), False

    def is_broken_at_the_end(self, now: int) -> bool:
        if self.always_after is not None:
            return now == 1
        return self.only_after is None and self.at_most is None and now == 0

    def why(self, now: int) -> str:
        """Why it is broken, when it knew *now* before the last step."""
        if self.only_after is not None:
            return {
                _NOT_YET: f"runs, and {self.only_after} hasn't ended before",
                _FAILED: f"runs, and {self.only_after} has failed",
                _NOT_SO: f"runs, and the last result of {self.only_after} wasn't so",
            }[now]
        if self.at_most == 0:
            return "runs"
        if self.at_most is not None:
            return f"runs for the {ordinal(self.at_most + 1)} time"
        if self.always_after is not None:
            return f"{self.step} never ran after {self.always_after}"
        return f"{self.step} never ran"


def _is(path: str, name: str | None) -> bool:
    if name is None:
        return False
    return path == name if "." in name else path.rpartition(".")[2] == name
