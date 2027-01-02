"""Whether the rules of a document hold in every run that it leaves open (#1318).

Every state that a run can come to is visited once, the nearest first, so the way
that is found for a rule that can be broken is the shortest one.
"""

from __future__ import annotations

import time
from collections import deque
from collections.abc import Sequence
from dataclasses import dataclass, field

from .graph import Graph
from .moves import MAY_BEGIN_AGAIN, MAY_RUN, Move, Moves, State
from .outline import Group, Loop, Source
from .rule import FAILED, WELL, Rule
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
    #: For a rule that can be broken: how. For one that can't be decided: how it could be.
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
        doubtful = search.run()
        found = doubtful
        # A way on which one value has to answer two questions, and nobody knows whether it
        # can, breaks no rule for sure. Another one can do without that.
        while found and search.guesses and not search.guesses <= search.settled:
            search.settled |= search.guesses
            found = search.run()
        if found and not search.guesses:
            return Verdict(rule, BROKEN, found, states=search.states)
        search.settled = frozenset()
        if found := doubtful or search.run(with_open=True):
            if opens := [name for name in search.unsure if name]:
                reason, found = " and ".join(dict.fromkeys(opens)), ()
            else:
                reason = "nobody can say before a run whether this can happen"
            return Verdict(rule, UNDECIDED, found, reason, states=search.states)
        stopped = search.run(with_open=True, with_stops=True)
    except _TooMuch:
        reason = "there are too many ways through the document to look at all of them"
        return Verdict(rule, UNDECIDED, reason=reason, states=search.states)
    return Verdict(rule, HOLDS, unless_stopped=stopped is not None, states=search.states)


class _Search:
    def __init__(self, root: Group, rule: Rule, passes: int, until: float, limit: int, follow_all: bool = False) -> None:
        self.follow_all = follow_all
        self.root, self.rule, self.passes = root, rule, passes
        self.until, self.limit = until, limit
        self.states = 0
        self.unsure: list[str] = []
        #: What the way that was found last goes by, and nobody knows whether it can be so.
        self.guesses: frozenset[Source] = frozenset()
        #: What no guess is made about.
        self.settled: frozenset[Source] = frozenset()
        #: Steps that the rule has nothing to do with, and a way went by how one failed that
        #: a run only comes to with certain values.
        self.followed: frozenset[int] = frozenset()

    def run(self, *, with_open: bool = False, with_stops: bool = False) -> tuple[Line, ...] | None:
        """The shortest way that breaks the rule, or None if there is none.

        *with_open*: whatever isn't known can turn out against the rule, also the
        steps that a model writes during the run. Without it, a rule is only broken
        by a way that there is for sure."""
        passes = self.passes
        while True:
            graph = Graph(
                self.root, self.rule, passes, with_stops, with_open, self.follow_all,
                settled=self.settled, followed=self.followed,
            )  # fmt: skip
            moves = Moves(graph)
            found = self._look(moves, with_open)
            if found is None:
                return None
            way, before = found
            if behind := _behind_a_condition(graph, way) - self.followed:
                self.followed |= behind
                continue
            if not any(move.said.is_rough for move in way):
                self.unsure = [
                    f"{graph.nodes[move.said.node].path}: {step.why}"
                    for move in way
                    if move.said.what in (MAY_RUN, MAY_BEGIN_AGAIN)
                    and (step := graph.nodes[move.said.node].step) is not None
                    and hasattr(step, "why")
                ]
                self.guesses = frozenset() if with_open else _doubtful(graph, way)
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


def _behind_a_condition(graph: Graph, way: list[Move]) -> frozenset[int]:
    """What fails on *way* without a word of the values that it takes to come there."""
    nodes = (graph.nodes[move.said.node] for move in way if move.said.what == "fails")
    fails = (node.fails for node in nodes if node.kind == "choice" and node.fails is not None)
    return frozenset(each.step for each in fails if not each.is_sure)


def _doubtful(graph: Graph, way: list[Move]) -> frozenset[Source]:
    """What would have to answer more than one question on *way* as it is there, and nobody
    has looked whether it can. One question, each value can answer as it likes."""
    times: dict[Source, int] = {}
    guessed: set[Source] = set()
    found: set[Source] = set()
    lists: dict[Source, _List] = {}
    #: The lists that were gone through, each with what it is made of.
    made_of: dict[Source, tuple[Source, ...]] = {}
    #: What a step has asked that has ended well, by its cell: what is made of its value
    #: doesn't ask that once more.
    has_asked: dict[Source, set[Source]] = {}
    #: The loops over a list that go on, with their passes so far.
    begun: dict[int, int] = {}
    for move in way:
        said = move.said
        node = graph.nodes[said.node] if said.node >= 0 else None
        uses = [(use.source, use.times, use.is_guess) for use in said.uses]
        loop = node.step if node is not None and node.kind in ("loop", "passes") else None
        if not isinstance(loop, Loop) or loop.condition is not None or loop.items is not None:
            loop = None
        elif node is not None and not node.reads and loop.source not in made_of:
            # How many things are in it, and which, is one question to all of these. (Of a
            # list whose value is followed, that value has asked it.)
            made_of[loop.source] = loop.made_of
            uses += [(each, 1, True) for each in loop.made_of]
            if loop.is_exact:  # That it is a list, and has one thing in it.
                uses.append((loop.source, 1, True))
        if loop is not None and not loop.is_exact:
            if loop.source not in lists:
                uses.append((loop.source, 1, True))
            there = lists.setdefault(loop.source, _List())
            there.loops += said.node not in begun
            if said.node not in begun:
                there.runs[loop.item] = there.loops
            passes = begun.pop(said.node, 0)
            if said.what == "another pass":
                begun[said.node] = passes + 1
                there.least = max(there.least, passes + 1)
            elif said.what == "too long":
                there.least = max(there.least, (loop.most or 0) + 1)
            else:
                there.lengths.add(int(said.detail or 0) if said.what == "passes" else passes)
            if there.is_odd():
                found.add(loop.source)
        elif node is not None and node.kind == "given":
            for source, _, _ in uses:
                # Two things in a list can be as different as they like. But the next loop
                # over it finds the same ones.
                if (of := _item_of(source)) in lists and node.given is not None:
                    lists[of].read_in.add(lists[of].runs.get(node.given.cell, 0))
                    if len(lists[of].read_in) > 1:
                        found.add(source)
            uses = [use for use in uses if _item_of(use[0]) not in lists]
        if said.what in (FAILED, "fails"):
            begun.clear()  # It can be the end of any of them.
        through = {it for source, _, is_guess in uses if is_guess for it in has_asked.get(source, ())}
        uses = [use for use in uses if not (use[2] and use[0] in through)]
        if said.what == WELL and node is not None and (cell := getattr(node.step, "cell", None)) is not None:
            has_asked[cell] = {source for source, _, is_guess in uses if is_guess and source != cell}
        for source, often, is_guess in uses:
            if not often and not is_guess:
                # Its step runs again. In branches, that can be another one.
                if isinstance(move.to[0], int):
                    times.pop(source, None)
                    guessed.discard(source)
                    has_asked.pop(source, None)
                    lists.pop(source, None)
                    made_of = {
                        of: behind for of, behind in made_of.items()
                        if of != source and source not in behind
                    }  # fmt: skip
                continue
            times[source] = times.get(source, 0) + often
            if is_guess:
                guessed.add(source)
            if source in guessed and (source is None or times[source] > 1):
                found.add(source)
    return frozenset(found)


@dataclass
class _List:
    """What the loops on a way say of a list that they go through."""

    loops: int = 0
    lengths: set[int] = field(default_factory=set)
    least: int = 0
    #: Which of the loops it was that gave a cell what is in there.
    runs: dict[int | None, int] = field(default_factory=dict)
    #: In which of the loops something in it was read.
    read_in: set[int] = field(default_factory=set)

    def is_odd(self) -> bool:
        return len(self.lengths) > 1 or any(length < self.least for length in self.lengths)


def _item_of(source: Source) -> Source:
    """The list, if *source* is what a loop over it goes through."""
    return source[1] if isinstance(source, tuple) else None
