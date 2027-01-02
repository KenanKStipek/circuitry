"""What can happen next in a run, step by step.

A state is where the run is, and what it knows that a later condition reads. Where a
run is, is a node of the graph, or for branches that run at the same time the tree
with a state for each of them: none sees what another one writes before all are over.
"""

from __future__ import annotations

from collections.abc import Iterator
from typing import Any, NamedTuple

from .graph import ENDED_FAILED, ENDED_STOPPED, ENDED_WELL, LEFT_OUT, Graph, Node
from .outline import (
    STALE,
    UNKNOWN,
    UNSET,
    Answer,
    Condition,
    Loop,
    Open,
    Source,
    Step,
    Use,
)
from .rule import BEGINS, FAILED, WELL

__all__ = ["MAY_BEGIN_AGAIN", "MAY_RUN", "Event", "Move", "Moves", "Said", "State"]

#: What a step can do whose content is only known during the run.
MAY_RUN, MAY_BEGIN_AGAIN = "may run", "may begin again"
#: The run knows one value for each slot of the graph, or None if nobody reads it any more.
Known = tuple[Any, ...]
#: A node, or (the node of a tree, the states of its branches, which haven't begun).
At = Any
State = tuple[At, Known]


class Event(NamedTuple):
    """A step began or ended: what a rule can see."""

    step: Any
    what: str
    roles: tuple[int, ...]
    value: int = 0
    attempt: int = 1
    #: Another attempt follows.
    again: bool = False


class Uses(NamedTuple):
    """A value is read, and how often; or its step begins again (0 times)."""

    source: Source
    times: int
    #: Nobody has looked whether it can be as this way has it.
    is_guess: bool = False


class Said(NamedTuple):
    """What a move is about, for the way that is shown."""

    node: int
    what: str
    detail: str | int | None = None
    #: The loop has more passes than were counted here.
    is_rough: bool = False
    uses: tuple[Uses, ...] = ()
    #: What else is noted of a step that has ended.
    note: str | None = None


class Move(NamedTuple):
    said: Said
    events: tuple[Event, ...]
    to: State


class Moves:
    def __init__(self, graph: Graph) -> None:
        self.graph = graph
        self.nodes = graph.nodes
        start = self._settle(graph.start, (UNSET,) * graph.slots)
        assert start is not None
        self.start: State = start

    def ended(self, state: State) -> str | None:
        """How the run has ended, if it has."""
        at = state[0]
        if isinstance(at, int) and self.nodes[at].kind == "end":
            return self.nodes[at].what
        return None

    def after(self, state: State) -> Iterator[Move]:
        """All that can happen next."""
        yield from self._after(state)
        if self.graph.with_stops and self.ended(state) is None and (stopped := self._cut(state)):
            to, events = stopped
            settled = self._settle(*to)
            if settled is not None and settled != state:
                yield Move(Said(-1, "stop"), tuple(events), settled)

    # -- one step --------------------------------------------------------------------

    def _after(self, state: State) -> Iterator[Move]:
        at, known = state
        if not isinstance(at, int):
            yield from self._after_in_tree(at, known)
            return
        node = self.nodes[at]
        for said, events, to, then in getattr(self, f"_at_{node.kind}")(at, node, known):
            settled = self._settle(to, then)
            if settled is not None:
                yield Move(said, events, settled)

    def _at_end(self, at: int, node: Node, known: Known) -> Iterator[Any]:
        yield from ()

    def _at_gate(self, at: int, node: Node, known: Known) -> Iterator[Any]:
        yield Said(at, "goes in"), (), node.ok, known

    def _at_choice(self, at: int, node: Node, known: Known) -> Iterator[Any]:
        yield Said(at, "goes well"), (), node.ok, known
        yield Said(at, "fails"), (), node.failed, known

    def _at_mark(self, at: int, node: Node, known: Known) -> Iterator[Any]:
        yield Said(at, node.what), (Event(node.step, node.what, node.roles),), node.ok, known

    def _attempt(self, node: Node, known: Known) -> int:
        return known[node.writes[0][0]] if node.writes else 1

    def _at_begin(self, at: int, node: Node, known: Known) -> Iterator[Any]:
        step = node.step
        assert isinstance(step, (Step, Use))
        attempt = self._attempt(node, known)
        began = Event(step, BEGINS, node.roles, 0, attempt)
        uses = (Uses(step.cell, 0), *(() if step.meta is None else (Uses(step.meta.cell, 0),)))
        said = Said(at, BEGINS, attempt, False, uses)
        yield said, (began,), node.ok, _put(_put(known, node.slot, UNKNOWN), node.meta, UNKNOWN)
        if node.what == "use" and self.graph.with_open:
            events = (began, Event(step, FAILED, node.roles, 0, attempt))
            for _, _, then in self._noted(node, _put(known, node.slot, 0 if step.absorbs else UNKNOWN), False):
                yield Said(at, "can't begin"), events, node.failed, then

    def _noted(
        self, node: Node, known: Known, is_well: bool
    ) -> Iterator[tuple[str | None, tuple[Uses, ...], Known]]:
        """What can be noted of the step at *node* that has ended: in words if that isn't
        clear from how it did, what a way goes by then, and what the run knows."""
        meta = None if node.meta is None or node.step is None else getattr(node.step, "meta", None)
        if meta is None:
            yield None, (), known
            return
        for answer in meta.well if is_well else meta.failed:
            uses = tuple(Uses(source, 1, True) for source in answer.guess)
            if answer.is_assumed:
                uses = (*uses, Uses(meta.cell, 0, True))
            if self._is_allowed(uses):
                yield answer.said, uses, _put(known, node.meta, answer.value)

    def _at_run(self, at: int, node: Node, known: Known) -> Iterator[Any]:
        step = node.step
        assert isinstance(step, (Step, Use))
        attempt = self._attempt(node, known)
        #: What is said of how it fails, and what that goes by.
        fails: tuple[str | None, tuple[Uses, ...]] | None = None
        sure = not self.graph.with_open
        by_itself = (Uses(step.cell, 1), *self._goes_by(step, node))
        works_out = step.works_out if isinstance(step, Step) else None
        comes: frozenset[str] = frozenset()
        asked: tuple[Uses, ...] = ()
        if works_out is not None and node.what != "failed":
            comes, asked = self._outcomes(works_out, self._values(works_out, known))
            if "fails" in comes:
                fails = None, (*by_itself, *asked)
        for answer in step.answers if node.what != "failed" else ():
            uses = (*self._uses_of(answer, step, node), *asked)
            if not self._is_allowed(uses) or (answer.needs is not None and not answer.needs & comes):
                continue
            passes = answer.passes
            if step.expects is not None:
                values = self._values(step.expects, known, step.cell, answer.value)
                can_be, more = self._outcomes(step.expects, values)
                passes, uses = frozenset(each == "yes" for each in can_be), (*uses, *more)
            if True in passes:
                event = Event(step, WELL, node.roles, answer.value, attempt)
                for note, more, then in self._noted(node, _put(known, node.slot, answer.value), True):
                    yield Said(at, WELL, answer.said, False, (*uses, *more), note), (event,), node.ok, then
            if False in passes and fails is None:
                is_asked = answer.weight > 0 or step.expects is not None
                fails = answer.said, uses if is_asked else by_itself
        if node.what == "failed" or (
            (step.surely_fails or not sure) and step.can_fail if isinstance(step, Step) else not sure
        ):
            fails = None, by_itself
        if fails is None:
            return
        why, uses = fails
        event = Event(step, FAILED, node.roles, 0, attempt)
        for note, more, then in self._noted(node, _put(known, node.slot, 0 if step.absorbs else UNKNOWN), False):
            yield Said(at, FAILED, why, False, (*uses, *more), note), (event,), node.failed, then
        if attempt < step.attempts:
            tries = node.writes[0][0]
            event = event._replace(again=True)
            yield Said(at, FAILED, why, False, uses), (event,), node.other, _put(known, tries, attempt + 1)

    def _uses_of(self, answer: Answer, step: Step | Use, node: Node) -> tuple[Uses, ...]:
        """What a way goes by that has this *answer* of *step*."""
        rule = self.graph.rule
        asked = rule is not None and rule.when is not None and 1 in node.roles
        uses = [Uses(step.cell, answer.weight + (rule.weight if rule and asked else 0))]
        guessed = list(self._goes_by(step, node))
        if node.slot is not None or asked or answer.weight or len(answer.passes) > 1:
            guessed += [Uses(source, 1, True) for source in answer.guess]
            if answer.is_assumed:
                guessed.append(Uses(step.cell, 0, True))
        return tuple(use for use in (*uses, *dict.fromkeys(guessed)) if use.times or use.is_guess)

    @staticmethod
    def _goes_by(step: Step | Use, node: Node) -> tuple[Uses, ...]:
        """What a way goes by where *step* goes well, or fails, and that matters."""
        is_asked = not step.absorbs or node.slot is not None or node.meta is not None or node.roles
        if not isinstance(step, Step) or not is_asked:
            return ()
        return tuple(Uses(source, 1, True) for source in step.goes_by)

    def _is_allowed(self, uses: tuple[Uses, ...]) -> bool:
        settled = self.graph.settled
        return not settled or not any(use.is_guess and use.source in settled for use in uses)

    def _at_given(self, at: int, node: Node, known: Known) -> Iterator[Any]:
        assert node.given is not None
        for answer in node.given.answers or (Answer(UNKNOWN),):
            # It is as this way has it, also for what is made of it.
            uses = (Uses(node.given.cell, 1), *(Uses(source, 1, True) for source in answer.guess))
            if answer.is_assumed:
                uses = (*uses, Uses(node.given.cell, 0, True))
            if self.graph.with_open or self._is_allowed(uses):
                then = _put(known, node.slot, answer.value)
                yield Said(at, "given", answer.said, False, uses), (), node.ok, then

    def _values(
        self, condition: Condition, known: Known, own: int | None = None, value: int = UNKNOWN
    ) -> tuple[int, ...]:
        """What *condition* reads, where the cell *own* has just got *value*."""
        return tuple(
            value if cell == own else known[self.graph.slots_of((cell,))[0]]
            for cell in condition.reads
        )

    def _asked_at(self, node: Node, known: Known) -> tuple[frozenset[str], tuple[Uses, ...]]:
        assert node.condition is not None
        return self._outcomes(node.condition, tuple(known[slot] for slot in node.reads))

    def _outcomes(
        self, condition: Condition, values: tuple[int, ...]
    ) -> tuple[frozenset[str], tuple[Uses, ...]]:
        """What can come of a condition, and what a way goes by that has one of it."""
        if self.graph.with_open or condition.by_model:
            return condition.outcomes(values), ()
        outcomes = condition.outcomes(values, True)
        is_open = len(outcomes) > 1
        uses = tuple(
            Uses(cell, times, is_open and value == UNKNOWN)
            for cell, times, value in zip(condition.reads, condition.weights, values, strict=True)
        )
        if is_open:
            uses = (*uses, *(Uses(source, 1, True) for source in condition.guesses))
        return outcomes if self._is_allowed(uses) else frozenset(), uses

    def _at_if(self, at: int, node: Node, known: Known) -> Iterator[Any]:
        outcomes, uses = self._asked_at(node, known)
        for what, to in (("yes", node.ok), ("no", node.other), ("fails", node.failed)):
            if what in outcomes:
                yield Said(at, what, len(outcomes), False, uses), (), to, known

    def _at_loop(self, at: int, node: Node, known: Known) -> Iterator[Any]:
        loop = node.step
        assert isinstance(loop, Loop)
        if self._is_of_no_known_list(loop):
            return
        limit = loop.items if loop.items is not None else loop.most
        counted = limit if limit is not None else loop.least
        begun = known[node.slot] if node.slot is not None else 0
        if loop.length is not None and limit is None:
            counted = loop.length.counted
        #: More than are counted may have run.
        is_rough = begun == node.most < counted
        low, high = self._things(loop, node, known)
        if loop.too_long and not begun:
            if loop.items is not None or high is None or high > (loop.most or 0):
                yield Said(at, "too long"), (), node.failed, known
            if loop.items is not None or low > (loop.most or 0):
                return
        another = over = False
        outcomes: frozenset[str] = frozenset()
        uses: tuple[Uses, ...] = ()
        if is_rough:
            another = over = True
            if loop.condition is not None:
                outcomes, uses = self._asked_at(node, known)
        elif limit is not None and begun >= limit:
            over = True
        elif loop.condition is None:
            another, over = high is None or begun < high, begun >= low
        elif begun < loop.least:
            another = True
        else:
            outcomes, uses = self._asked_at(node, known)
        then = known
        if node.slot is not None:
            then = _put(known, node.slot, min(begun + 1, node.most))
        if another or "yes" in outcomes:
            yield Said(at, "another pass", begun + 1, is_rough, uses), (), node.other, then
        if over or "no" in outcomes:
            yield Said(at, "is over", begun, is_rough, uses), (), node.ok, known
        if "fails" in outcomes:
            yield Said(at, "fails", None, is_rough, uses), (), node.failed, known

    def _is_of_no_known_list(self, loop: Loop) -> bool:
        """Whether nobody can say how many passes *loop* has, and no guess may be made."""
        if loop.condition is not None or loop.items is not None or self.graph.with_open:
            return False
        unknown = {*loop.made_of, *(() if loop.source is not None else (None,))}
        return not unknown.isdisjoint(self.graph.settled)

    def _things(self, loop: Loop, node: Node, known: Known) -> tuple[int, int | None]:
        """How many things are in the list of *loop*, at least and at most."""
        if loop.items is not None:
            return loop.items, loop.items
        value = known[node.reads[0]] if node.reads else UNKNOWN
        if loop.length is None or value == UNKNOWN:
            # Nothing is said about a list with one thing in it.
            return (1, 1) if loop.is_exact else (0, None)
        return (0, 0) if value == UNSET else loop.length.of(value, loop.is_exact)

    def _at_passes(self, at: int, node: Node, known: Known) -> Iterator[Any]:
        loop = node.step
        assert isinstance(loop, Loop)
        if self._is_of_no_known_list(loop):
            return
        low, high = self._things(loop, node, known)
        if loop.too_long:
            if loop.items is not None or high is None or high > (loop.most or 0):
                yield Said(at, "too long"), (), node.failed, known
            if loop.items is not None or low > (loop.most or 0):
                return
        entry = self.nodes[node.ok].branches[0]
        most = node.most if high is None else min(high, node.most)
        for passes in sorted({most, *(n for n in node.numbers if min(low, most) <= n <= most)}):
            to = self._enter(node.ok, (entry,) * passes, known)
            yield Said(at, "passes", passes), (), to, known

    def _at_open(self, at: int, node: Node, known: Known) -> Iterator[Any]:
        """Any of the rule's steps can run in it, as often as it likes. And if it fails, it
        may be tried again."""
        step = node.step
        assert isinstance(step, Open)
        for role in node.branches:
            for what in (BEGINS, WELL, FAILED):
                yield Said(at, MAY_RUN, role), (Event(None, what, (role,), UNKNOWN),), at, known
        known = _put(known, node.meta, UNKNOWN)
        then = _put(known, node.slot, UNKNOWN)
        yield Said(at, WELL), (Event(step, WELL, node.roles, UNKNOWN),), node.ok, then
        then = _put(known, node.slot, 0 if step.absorbs else UNKNOWN)
        yield Said(at, FAILED), (Event(step, FAILED, node.roles),), node.failed, then
        attempt = self._attempt(node, known)
        if node.writes and attempt < step.attempts:
            events = (
                Event(step, FAILED, node.roles, 0, attempt, again=True),
                Event(step, BEGINS, node.roles, 0, attempt + 1),
            )
            yield Said(at, MAY_BEGIN_AGAIN), events, at, _put(known, node.writes[0][0], attempt + 1)

    # -- at the same time ------------------------------------------------------------

    def _enter(self, at: int, entries: tuple[int, ...], known: Known) -> At:
        """The tree *at* before any of its branches has begun. Which have is only
        noted where it matters: for a limit, and for what a failure leaves out."""
        tree = self.nodes[at]
        notes = tree.skips or tree.at_once < len(entries)
        waiting = frozenset(range(len(entries))) if notes else frozenset()
        return at, tuple((entry, known) for entry in entries), waiting

    def _may_move(self, tree: Node, at: At) -> Iterator[int]:
        running = [n for n, state in enumerate(at[1]) if self.ended(state) is None]
        if tree.at_once == 1:
            yield from running[:1]
            return
        # Branches in which nothing of an order matters run one after the other.
        alone = next((n for n in running if n not in tree.mixed), None)
        if alone is not None:
            yield alone
            return
        for before, n in enumerate(running):
            if before < tree.at_once or n not in at[2]:
                yield n

    def _after_in_tree(self, at: At, known: Known) -> Iterator[Move]:
        tree = self.nodes[at[0]]
        has_failed = tree.skips and any(self.ended(each) == ENDED_FAILED for each in at[1])
        # With one worker, nothing can begin between a failure and the word of it.
        is_over = has_failed and tree.at_once == 1
        for n in self._may_move(tree, at):
            before = at[1][n]
            for said, events, to in () if is_over else self._after(before):
                yield from self._with(at, known, n, said, events, to)
            # A branch that isn't mixed with the others can be left out because of one that
            # only comes later here. Without any, the run never comes out of the tree.
            is_in_order = tree.at_once == 1 or n in tree.mixed
            if tree.skips and n in at[2] and (has_failed or not is_in_order):
                out = (self.graph.ends[3], before[1])
                yield from self._with(at, known, n, Said(at[0], LEFT_OUT, n), (), out)

    def _with(
        self, at: At, known: Known, n: int, said: Said, events: tuple[Event, ...], to: State
    ) -> Iterator[Move]:
        branches = (*at[1][:n], to, *at[1][n + 1 :])
        settled = self._settle((at[0], branches, at[2] - {n}), known)
        if settled is not None:
            yield Move(said, events, settled)

    # -- where nothing is open --------------------------------------------------------

    def _settle(self, at: At, known: Known) -> State | None:
        """Goes on as long as there is only one way, and nothing to be seen on it.
        None if a run never comes here."""
        while True:
            if not isinstance(at, int):
                branches = []
                for inner, its in at[1]:
                    settled = self._settle(inner, its)
                    if settled is None:
                        return None
                    branches.append(settled)
                joined = self._join(at[0], tuple(branches), known)
                if joined is None:
                    return None
                if joined[0] == "wait":
                    left = tuple(branches) if self.graph.follow_all else self._merged(at[0], branches)
                    if len(left) > 1 and self.nodes[at[0]].what == "passes" and not (
                        self.nodes[at[0]].mixed or self.graph.follow_all
                    ):
                        # One pass that is over says what there is to say of all.
                        over = [n for n, state in enumerate(left) if self.ended(state)]
                        over.sort(key=lambda n: self.ended(left[n]) == ENDED_WELL)
                        keep = [n for n in range(len(left)) if n not in over[1:]]
                        left = tuple(left[n] for n in keep)
                        branches = [branches[n] for n in keep]
                        at = (at[0], left, frozenset(keep.index(n) for n in at[2] if n in keep))
                    waiting = at[2] and frozenset(
                        n for n in at[2] if self.ended(branches[n]) is None
                    )
                    return (at[0], left, waiting), self._alive(at[0], known)
                at, known = joined
                continue
            node = self.nodes[at]
            if node.kind == "set":
                for slot, value in node.writes:
                    if value != STALE:
                        known = _put(known, slot, value)
                    elif known[slot] not in (UNSET, None):
                        known = _put(known, slot, UNKNOWN)
                at = node.ok
            elif (node.kind == "gate" and not self.graph.with_stops) or (
                node.kind == "given" and known[node.slot] != UNSET  # type: ignore[index]
            ):
                at = node.ok
            elif node.kind == "tree":
                at = self._enter(at, node.branches, known)
            else:
                return at, self._alive(at, known)

    def _alive(self, at: int, known: Known) -> Known:
        dead = self.nodes[at].dead
        if not dead or all(known[slot] is None for slot in dead):
            return known
        then = list(known)
        for slot in dead:
            then[slot] = None
        return tuple(then)

    def _merged(self, at: int, branches: list[State]) -> tuple[State, ...]:
        """*branches*, where only one of those that are over says how they have ended.
        After the tree nobody asks which of them has failed, and each of them would
        double the states."""
        tree = self.nodes[at]
        nothing = (None,) * self.graph.slots
        ends = [self.ended(state) for state in branches]
        over: list[tuple[int, tuple[int, int, int, int], bool]] = []
        for n, (node, _) in enumerate(branches):
            if ends[n] is None:
                continue
            own = tree.outs[min(n, len(tree.outs) - 1)]
            written = tree.written[min(n, len(tree.written) - 1)]
            is_read = not set(written) <= set(self.nodes[own[0]].dead)
            # One that never began hasn't written what is read later.
            if node in own or not is_read:
                over.append((n, own, is_read))
        if not over:
            return tuple(branches)
        ways = (ENDED_STOPPED, ENDED_FAILED, LEFT_OUT, ENDED_WELL)
        worst = next(way for way in ways if way in ends)
        merged = list(branches)
        for n, own, is_read in over:
            merged[n] = (own[0], merged[n][1] if is_read else nothing)
        if all(self.ended(state) != worst for state in merged):
            # None is left out of those whose results are read: they aren't merged.
            n, own = next((n, own) for n, own, is_read in over if worst != LEFT_OUT or not is_read)
            end = next(end for end in own if self.nodes[end].what == worst)
            merged[n] = (end, merged[n][1])
        return tuple(merged)

    def _join(self, at: int, branches: tuple[State, ...], known: Known) -> Any:
        """Where the run goes on after a tree, with what its branches wrote."""
        tree = self.nodes[at]
        ends = [self.ended(state) for state in branches]
        if None in ends:
            return "wait", None
        if ENDED_STOPPED in ends:
            to = tree.stop
            if to is None:
                return None
        elif ENDED_FAILED in ends:
            to = tree.failed
        elif LEFT_OUT in ends:
            return None  # Nothing is left out unless another one has failed.
        else:
            to = tree.ok
        if tree.what != "passes":
            wrote: dict[int, set[Any]] = {}
            for n, slots in enumerate(tree.written):
                # Those that never began have the ends of the whole run.
                if branches[n][0] not in self.graph.ends:
                    for slot in slots:
                        wrote.setdefault(slot, set()).add(branches[n][1][slot])
            for slot, values in wrote.items():
                known = _put(known, slot, values.pop() if len(values) == 1 else UNKNOWN)
        return to, known

    # -- a stop -------------------------------------------------------------------------

    def _cut(self, state: State) -> tuple[State, list[Event]] | None:
        """*state* after somebody has stopped the run: only the ``finally:`` of what
        has begun still runs, and one that runs already ends as it would have."""
        at, known = state
        events: list[Event] = []
        if isinstance(at, int):
            node = self.nodes[at]
            if node.twin is not None:
                return (node.twin, known), events
            if node.kind == "end":
                return None if node.what == ENDED_STOPPED else (state, events)
            if node.stop is None:
                return None
            if node.kind in ("run", "open") and node.roles:
                events.append(Event(node.step, FAILED, node.roles))
            return (node.stop, known), events
        tree = self.nodes[at[0]]
        moving = None
        if tree.twin is None and tree.at_once != 1:
            moving = next((n for n in self._may_move(tree, at) if n not in tree.mixed), None)
        branches, changed = [], False
        for n, branch in enumerate(at[1]):
            cut = None
            # Those that run one after the other here, each ran on its own in truth.
            if moving is None or n == moving:
                cut = self._cut(branch)
                if n in at[2] and tree.twin is None:
                    cut = (self.graph.ends[2], branch[1]), []
            if cut is not None and cut[0] != branch:
                changed = True
                events.extend(cut[1])
            branches.append(cut[0] if cut is not None else branch)
        if not changed and tree.twin is None:
            return None
        to = tree.twin if tree.twin is not None else at[0]
        return ((to, tuple(branches), at[2]), known), events


def _put(known: Known, slot: int | None, value: Any) -> Known:
    if slot is None or known[slot] == value:
        return known
    return (*known[:slot], value, *known[slot + 1 :])
