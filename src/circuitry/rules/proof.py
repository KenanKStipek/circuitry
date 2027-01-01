"""Whether the rules of a document hold in every run that it leaves open (#1318).

Every state that a run can come to is visited once, the nearest first, so the way
that is found for a rule that can be broken is the shortest one.
"""

from __future__ import annotations

import time
from collections import deque
from collections.abc import Sequence
from dataclasses import dataclass

from .graph import Graph
from .moves import Move, Moves, State
from .outline import Group
from .rule import WELL, Rule
from .ways import Line, lines_of

__all__ = ["BROKEN", "HOLDS", "UNDECIDED", "Verdict", "prove"]

HOLDS, BROKEN, UNDECIDED = "holds", "broken", "undecided"
#: For all rules of a document together.
TIME_LIMIT = 10.0
#: As many states as fit into some hundred megabytes.
STATE_LIMIT = 400_000


@dataclass(frozen=True)
class Verdict:
    rule: Rule
    result: str
    #: For a rule that can be broken: how.
    way: tuple[Line, ...] = ()
    #: For one that can't be decided: why.
    reason: str = ""
    #: Whether it holds only as long as nobody stops the run.
    unless_stopped: bool = False
    states: int = 0


class _TooMuch(Exception):
    """There are more ways than the limits allow to look at."""


def prove(
    root: Group, rules: Sequence[Rule], *, seconds: float = TIME_LIMIT, states: int = STATE_LIMIT
) -> list[Verdict]:
    until = time.monotonic() + seconds
    verdicts = []
    for left, rule in zip(range(len(rules), 0, -1), rules, strict=True):
        # One that takes too long leaves the others their part of the time.
        now = time.monotonic()
        verdicts.append(_prove(root, rule, now + max(0.0, until - now) / left, states))
    return verdicts


def _prove(root: Group, rule: Rule, until: float, limit: int) -> Verdict:
    passes = (rule.at_most or 0) + 2
    search = _Search(root, rule, passes, until, limit)
    try:
        if found := search.run():
            return Verdict(rule, BROKEN, found, states=search.states)
        if found := search.run(with_open=True):
            opens = [name for name in search.unsure if name]
            return Verdict(rule, UNDECIDED, reason=_why(rule, opens), states=search.states)
        stopped = search.run(with_open=True, with_stops=True)
    except _TooMuch:
        reason = "there are too many ways through the document to look at all of them"
        return Verdict(rule, UNDECIDED, reason=reason, states=search.states)
    return Verdict(rule, HOLDS, unless_stopped=stopped is not None, states=search.states)


def _why(rule: Rule, opens: list[str]) -> str:
    if opens:
        return " and ".join(dict.fromkeys(opens))
    return f"what {rule.when!r} says isn't known before a run"


class _Search:
    def __init__(self, root: Group, rule: Rule, passes: int, until: float, limit: int, follow_all: bool = False) -> None:
        self.follow_all = follow_all
        self.root, self.rule, self.passes = root, rule, passes
        self.until, self.limit = until, limit
        self.states = 0
        self.unsure: list[str] = []

    def run(self, *, with_open: bool = False, with_stops: bool = False) -> tuple[Line, ...] | None:
        """The shortest way that breaks the rule, or None if there is none.

        *with_open*: whatever isn't known can turn out against the rule, also the
        steps that a model writes during the run. Without it, a rule is only broken
        by a way that there is for sure."""
        passes = self.passes
        while True:
            graph = Graph(self.root, self.rule, passes, with_stops, with_open, self.follow_all)
            moves = Moves(graph)
            found = self._look(moves, with_open)
            if found is None:
                return None
            way, before = found
            if not any(move.said.is_rough for move in way):
                self.unsure = [
                    f"{graph.nodes[move.said.node].path}: {step.why}"
                    for move in way
                    if move.said.what == "may run"
                    and (step := graph.nodes[move.said.node].step) is not None
                    and hasattr(step, "why")
                ]
                return lines_of(graph, self.rule, way, before)
            # A loop has more passes in it than it may have been counted for.
            passes *= 2

    def _look(self, moves: Moves, strict: bool) -> tuple[list[Move], int] | None:
        rule = self.rule
        start = (moves.start, rule.start)
        came_from: dict[tuple[State, int], tuple[tuple[State, int], Move] | None] = {start: None}
        todo = deque([start])
        work = size = 0
        while todo:
            here = todo.popleft()
            state, now = here
            if moves.ended(state) is not None:
                if rule.is_broken_at_the_end(now):
                    return _way(came_from, here), now
                continue
            if rule.is_settled(now):
                continue
            self.states += 1
            # One with hundreds of branches takes as much as many others.
            work += 1 + (0 if isinstance(state[0], int) else len(state[0][1]))
            if work >= 256:
                size, work = size + work // 16, 0
                if time.monotonic() > self.until or len(came_from) + size > self.limit:
                    raise _TooMuch
            for move in moves.after(state):
                then, is_broken, before = now, False, now
                for event in move.events:
                    for role in event.roles:
                        is_met = True
                        if event.what == WELL and role == 1 and rule.when is not None:
                            said = rule.met(getattr(event.step, "cell", None), event.value)
                            is_met = all(said) if strict else any(said)
                        before = then
                        then, is_broken = rule.sees(then, role, event.what, is_met)
                        if is_broken:
                            return [*_way(came_from, here), move], before
                there = (move.to, then)
                if there not in came_from:
                    came_from[there] = (here, move)
                    todo.append(there)
                    if len(came_from) > self.limit:
                        raise _TooMuch
        return None


def _way(came_from: dict, state: object) -> list[Move]:
    moves = []
    while (found := came_from[state]) is not None:
        state, move = found
        moves.append(move)
    return moves[::-1]


