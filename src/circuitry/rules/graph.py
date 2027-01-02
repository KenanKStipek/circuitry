"""The outline of a document as a graph: each node says what can happen there, and
where it goes on.

There is one graph for each rule. A step that the rule has nothing to do with only
counts as "went well" or "failed" in it, with its neighbours and with all that is in
it. ``follow_all`` leaves everything as it is.

A ``finally:`` is in the graph once for each way into it: after all went well, after
a failure, and after somebody stopped the run.
"""

from __future__ import annotations

from collections.abc import Iterable, Sequence
from dataclasses import dataclass, field, replace
from typing import NamedTuple

from .outline import (
    STALE,
    UNKNOWN,
    UNSET,
    Condition,
    Effect,
    Given,
    Group,
    If,
    Loop,
    Off,
    Open,
    Source,
    Step,
    Use,
)
from .rule import Rule

__all__ = ["Graph", "Node"]

#: Where a list of steps can end.
ENDED_WELL, ENDED_FAILED, ENDED_STOPPED, LEFT_OUT = "well", "failed", "stopped", "left out"


class _Failure(NamedTuple):
    """How something can fail that the rule has nothing to do with."""

    shown: str
    what: str
    #: The step that fails, by its ``id``.
    step: int
    #: Whether a run always comes to that step: it isn't behind a condition.
    is_sure: bool = True


@dataclass
class Node:
    #: end, choice, begin, run, mark, if, set, given, loop, passes, tree, gate, open
    kind: str
    path: str = ""
    step: Effect | None = None
    ok: int = 0
    failed: int = 0
    #: Where the run goes on if somebody stops it here. ``None``: it goes on as before.
    stop: int | None = None
    #: The same place after a stop, for what a ``finally:`` still finishes.
    twin: int | None = None
    roles: tuple[int, ...] = ()
    what: str = ""
    writes: tuple[tuple[int, int], ...] = ()
    slot: int | None = None
    #: Where it is noted how the step went.
    meta: int | None = None
    most: int = 0
    #: How many passes begin at the same time, each of which is another way.
    numbers: tuple[int, ...] = ()
    condition: Condition | None = None
    other: int = 0
    branches: tuple[int, ...] = ()
    #: The ends that each branch has for itself, in the order of ``Graph.ends``.
    outs: tuple[tuple[int, int, int, int], ...] = ()
    #: The slots that each branch writes.
    written: tuple[tuple[int, ...], ...] = ()
    mixed: frozenset[int] = frozenset()
    at_once: int = 0
    skips: bool = False
    reads: tuple[int, ...] = ()
    dead: tuple[int, ...] = ()
    #: What fails at a choice.
    fails: _Failure | None = None
    given: Given | None = None


@dataclass
class _Exits:
    ok: int
    failed: int
    stop: int | None


@dataclass
class Graph:
    """*passes* is how far the passes of a loop are counted one by one. Without a rule,
    everything that happens is to be seen."""

    root: Group
    rule: Rule | None
    passes: int
    with_stops: bool = False
    #: Whether what nobody knows yet can run the steps of the rule.
    with_open: bool = False
    follow_all: bool = False
    #: What a way may make no guess about.
    settled: frozenset[Source] = frozenset()
    #: Steps that are followed, whatever the rule has to do with them.
    followed: frozenset[int] = frozenset()
    nodes: list[Node] = field(default_factory=list)
    slots: int = 0
    start: int = 0
    #: Loops with more passes than are counted.
    has_more: bool = False
    ends: tuple[int, int, int, int] = (0, 1, 2, 3)

    def __post_init__(self) -> None:
        self._cells: dict[int, int] = {}
        self._inside: dict[int, tuple[bool, bool]] = {}
        self._fails: dict[int, _Failure | None] = {}
        self._needed: set[int] = set()
        #: What the other parts of these conditions read, which nobody follows.
        self._guessed: set[Source] = set()
        #: All that is asked on a way, and what that is made of.
        self._asked: set[Source] = set()
        #: The loops over the list in a cell.
        self._loops: dict[int, set[int]] = {}
        self._kept: dict[int, bool] = {}
        self._find_needed()
        ends = self.ends = self._ends()
        self.start = self._group(self.root, _Exits(ends[0], ends[1], ends[2]))
        self._find_dead()

    # -- what matters for the rule ------------------------------------------------

    def roles(self, effect: Effect) -> tuple[bool, bool]:
        """Whether the rule's steps are *effect* or in it."""
        found = self._inside.get(id(effect))
        if found is None:
            found = self._own_roles(effect)
            for child in _children(effect):
                inner = self.roles(child)
                found = (found[0] or inner[0], found[1] or inner[1])
            self._inside[id(effect)] = found
        return found

    def _own_roles(self, effect: Effect) -> tuple[bool, bool]:
        if self.rule is None:
            return False, False
        own = self.rule.roles_of(effect)
        if isinstance(effect, Open) and self.with_open:
            inner = self.rule.roles_inside(effect.path)
            own = (own[0] or inner[0], own[1] or inner[1])
        return own

    def _find_needed(self) -> None:
        """The cells that a condition reads which has to be followed, until no more
        are found."""
        while True:
            before = len(self._needed) + len(self._guessed) + len(self._asked)
            self._kept.clear()
            self._look(self.root)
            if len(self._needed) + len(self._guessed) + len(self._asked) == before:
                return

    def _look(self, effect: Effect) -> None:
        if not self.keeps(effect):
            return
        for condition in _asked_by(effect):
            self._needed.update(condition.reads)
            self._guessed.update(condition.guesses)
            self._asked.update(condition.sources - {None})
        if isinstance(effect, Loop) and effect.condition is None:
            self._asked.update({effect.source, *effect.made_of} - {None})
        if isinstance(effect, (Step, Use)) and self._own_roles(effect)[1]:
            made_of = {source for answer in effect.answers for source in answer.guess}
            self._asked.update({effect.cell, *made_of} - {None})
        elif not self._asked.isdisjoint(own := _own_cells(effect)):
            self._asked.update(own)  # How it went says something of its value, too.
        if isinstance(effect, Loop) and effect.length is not None:
            # What one loop alone asks, each list can answer as it likes.
            loops = self._loops.setdefault(effect.length.cell, set())
            loops.add(id(effect))
            if len(loops) > 1 or effect.length.is_made:
                self._needed.add(effect.length.cell)
        for child in _children(effect):
            self._look(child)

    def keeps(self, effect: Effect) -> bool:
        if self.follow_all or id(effect) in self.followed:
            return True
        kept = self._kept.get(id(effect))
        if kept is None:
            kept = (
                any(self._own_roles(effect))
                or not self._needed.isdisjoint(_own_cells(effect))
                or self._is_gate(effect)
                or any(self.keeps(child) for child in _children(effect))
            )
            self._kept[id(effect)] = kept
        return kept

    def _is_gate(self, effect: Effect) -> bool:
        """Whether the run only goes on behind it with some values that matter, or never."""
        if isinstance(effect, Loop) and effect.condition is None:
            # One whose list is too long fails.
            can_fail = effect.too_long and effect.items is None and effect.on_error == "fail"
            return can_fail and not self._asked.isdisjoint({effect.source, *effect.made_of})
        if isinstance(effect, Loop):
            return self._matters(effect.condition)
        if isinstance(effect, If):
            return effect.on_error == "fail" and self._matters(effect.condition, if_it_fails=True)
        if not isinstance(effect, (Step, Use)) or effect.absorbs:
            return False
        if any(self._matters(condition, if_it_fails=True) for condition in _asked_by(effect)):
            return True
        if isinstance(effect, Step) and not self._asked.isdisjoint(effect.goes_by):
            return True
        is_asked = any(answer.weight or False in answer.passes for answer in effect.answers)
        never = not any(True in answer.passes for answer in effect.answers)
        return effect.is_gate or never or (is_asked and effect.cell in self._asked)

    def _matters(self, condition: Condition | None, *, if_it_fails: bool = False) -> bool:
        """Whether *condition* asks about a value that something else asks about, too. Then not
        every one can be there where the run goes on. *if_it_fails*: if that is why."""
        if condition is None or condition.by_model or (if_it_fails and not _can_fail(condition, False)):
            return False
        return not self._asked.isdisjoint(condition.sources)

    def first_failure(self, effect: Effect) -> _Failure | None:
        """The first step that can make *effect* fail, and how, if there is one: better one
        that a run always comes to."""
        if id(effect) not in self._fails:
            self._fails[id(effect)] = self._first_failure(effect)
        return self._fails[id(effect)]

    def _first_failure(self, effect: Effect) -> _Failure | None:
        if isinstance(effect, Off):
            return None
        if isinstance(effect, Step):
            is_sure = effect.can_fail and (self.with_open or effect.surely_fails)
            if effect.absorbs or not (is_sure or (effect.works_out and _can_fail(effect.works_out, True))):
                return None
            return _Failure(effect.shown, "fails", id(effect), is_sure)
        if isinstance(effect, Use) and not self.with_open and not effect.absorbs:
            if effect.expects or any(False in answer.passes for answer in effect.answers):
                return _Failure(effect.shown, "fails", id(effect))
            return self.first_failure(effect.child)
        if isinstance(effect, (Use, Open)):
            return None if effect.absorbs else _Failure(effect.shown, "fails", id(effect))
        inside = self._first_of(_children(effect))
        if isinstance(effect, Group):
            return None if effect.absorbs else inside
        condition = effect.condition
        by_model = condition is not None and condition.by_model
        own = None
        if effect.on_error != "fail":
            # An `if` takes only the failure of its question, a loop all of them.
            if isinstance(effect, Loop):
                return None
        elif isinstance(effect, Loop) and effect.too_long and self.with_open:
            own = _Failure(effect.shown, "its list is longer than max_iterations", id(effect), False)
        elif condition is not None and _can_fail(condition, not self.with_open):
            what = "question" if by_model else "condition"
            own = _Failure(effect.shown, f"the {what} fails", id(effect), by_model)
        always = by_model or (isinstance(effect, Loop) and max(effect.least, effect.items or 0) > 0)
        if inside is not None and not always:
            inside = inside._replace(is_sure=False)
        return _first_sure((own, inside))

    def _first_of(self, effects: Iterable[Effect]) -> _Failure | None:
        return _first_sure(self.first_failure(effect) for effect in effects)

    # -- nodes ---------------------------------------------------------------------

    def _add(self, node: Node) -> int:
        self.nodes.append(node)
        return len(self.nodes) - 1

    def _ends(self) -> tuple[int, int, int, int]:
        ways = (ENDED_WELL, ENDED_FAILED, ENDED_STOPPED, LEFT_OUT)
        return tuple(self._add(Node("end", what=way)) for way in ways)  # type: ignore[return-value]

    def _slot_of(self, cell: int | None) -> int | None:
        if cell is None or (cell not in self._needed and not self.follow_all):
            return None
        if cell not in self._cells:
            self._cells[cell] = self._new_slot()
        return self._cells[cell]

    def _slot_of_meta(self, effect: Step | Use | Open | Off) -> int | None:
        return None if effect.meta is None else self._slot_of(effect.meta.cell)

    def _new_slot(self) -> int:
        self.slots += 1
        return self.slots - 1

    def slots_of(self, cells: Iterable[int]) -> tuple[int, ...]:
        found = (self._slot_of(cell) for cell in cells)
        return tuple(slot for slot in found if slot is not None)

    # -- lists of steps --------------------------------------------------------------

    def _chain(self, effects: Sequence[Effect], to: _Exits) -> int:
        """*effects* one after the other. What the rule has nothing to do with is one
        choice, for as many in a row as there are."""
        runs: list[list[Effect]] = []
        for effect in effects:
            if runs and not self.keeps(effect) and not self.keeps(runs[-1][0]):
                runs[-1].append(effect)
            else:
                runs.append([effect])
        ok = to.ok
        for run in reversed(runs):
            here = _Exits(ok, to.failed, to.stop)
            if self.keeps(run[0]):
                ok = self._effect(run[0], here)
            else:
                ok = self._choice(self._first_of(run), here)
        return ok

    def _choice(self, fails: _Failure | None, to: _Exits) -> int:
        if fails is None:
            return to.ok
        return self._add(Node("choice", ok=to.ok, failed=to.failed, stop=to.stop, fails=fails))

    def _with_cleanup(self, cleanup: Sequence[Effect], to: _Exits) -> _Exits:
        """Where a body goes whose ``finally:`` is *cleanup*, and that goes to *to*."""
        if not any(self.keeps(effect) for effect in cleanup) and not any(
            self.first_failure(effect) for effect in cleanup
        ):
            return to
        stop, places = to.stop, None
        if stop is not None:
            first = len(self.nodes)
            stop = self._chain(cleanup, _Exits(stop, stop, None))
            places = range(first, len(self.nodes))
        entries = []
        for ok in (to.ok, to.failed):
            first = len(self.nodes)
            entries.append(self._chain(cleanup, _Exits(ok, to.failed, None)))
            if places is not None:
                for node, twin in zip(self.nodes[first:], places, strict=True):
                    node.twin = twin
        return _Exits(entries[0], entries[1], stop)

    def _marked(self, effect: Effect, to: _Exits) -> tuple[_Exits, tuple[int, ...]]:
        """The exits of a container that the rule names: its end is one of them."""
        roles = self._roles_as_numbers(effect)
        if not roles:
            return to, roles

        def mark(goes_to: int, what: str, stop: int | None) -> int:
            return self._add(
                Node("mark", effect.path, effect, ok=goes_to, stop=stop, roles=roles, what=what)
            )

        # If somebody stops the run while it ends, it has failed.
        stop = mark(to.stop, "failed", to.stop) if to.stop is not None else None
        return _Exits(mark(to.ok, "well", stop), mark(to.failed, "failed", stop), stop), roles

    def _passed_over(self, effect: Effect, to: _Exits) -> int:
        """Its question has failed, and the run goes on all the same."""
        return self._marked(effect, _Exits(to.ok, to.ok, None))[0].failed

    def _roles_as_numbers(self, effect: Effect) -> tuple[int, ...]:
        if self.rule is None:
            return (0,)
        own = self.rule.roles_of(effect)
        return tuple(role for role, is_it in enumerate(own) if is_it)

    def _begun(self, effect: Effect, entry: int, roles: tuple[int, ...], stop: int | None) -> int:
        if not roles:
            return entry
        return self._add(
            Node("mark", effect.path, effect, ok=entry, stop=stop, roles=roles, what="begins")
        )

    # -- steps -----------------------------------------------------------------------

    def _effect(self, effect: Effect, to: _Exits) -> int:
        if isinstance(effect, Step):
            return self._step(effect, to)
        if isinstance(effect, Off):
            slot, meta = self._slot_of(effect.cell), self._slot_of_meta(effect)
            noted = UNKNOWN if effect.meta is None else effect.meta.well[0].value
            writes = ((slot, 0), (meta, noted))
            return self._set(tuple((at, value) for at, value in writes if at is not None), to.ok)
        if isinstance(effect, If):
            return self._if(effect, to)
        if isinstance(effect, Loop):
            return self._loop(effect, to)
        if isinstance(effect, Group):
            return self._group(effect, to)
        if isinstance(effect, Use):
            return self._use(effect, to)
        return self._open(effect, to)

    def _set(self, writes: tuple[tuple[int, int], ...], ok: int) -> int:
        return self._add(Node("set", writes=writes, ok=ok)) if writes else ok

    def _step(self, step: Step, to: _Exits) -> int:
        roles = self._roles_as_numbers(step)
        slot, meta = self._slot_of(step.cell), self._slot_of_meta(step)
        tries = self._new_slot() if step.attempts > 1 else None
        run = self._add(
            Node(
                "run", step.path, step, ok=to.ok, stop=to.stop, roles=roles, slot=slot, meta=meta,
                failed=to.ok if step.absorbs else to.failed,
            )
        )  # fmt: skip
        begin = self._add(
            Node("begin", step.path, step, ok=run, stop=to.stop, roles=roles, slot=slot, meta=meta)
        )
        self.nodes[run].other = begin
        self._read(run)
        if tries is None:
            return self._give(_given(step), begin, to.stop)
        self.nodes[run].writes = self.nodes[begin].writes = ((tries, step.attempts),)
        return self._give(_given(step), self._set(((tries, 1),), begin), to.stop)

    def _if(self, effect: If, to: _Exits) -> int:
        inner, roles = self._marked(effect, to)
        other = self._chain(effect.other, inner)
        failed = inner.failed if effect.on_error == "fail" else self._passed_over(effect, to)
        if effect.on_error == "continue":
            failed = self._chain(effect.other, _Exits(failed, inner.failed, inner.stop))
        entry = self._add(
            Node(
                "if", effect.path, effect, stop=inner.stop,
                ok=self._chain(effect.then, inner), other=other, failed=failed,
                condition=effect.condition,
            )
        )  # fmt: skip
        self._read(entry)
        entry = self._give(effect.condition.given, entry, inner.stop)
        return self._begun(effect, entry, roles, to.stop)

    def _give(self, values: Iterable[Given], to: int, stop: int | None) -> int:
        """Before *to*, each of *values* that has none yet gets one."""
        for given in values:
            slot = self._slot_of(given.cell)
            if slot is not None:
                to = self._add(Node("given", given.shown, ok=to, stop=stop, slot=slot, given=given))
        return to

    def _given_in(self, effects: Iterable[Effect]) -> dict[int, Given]:
        """The values that conditions in *effects* read and that are there before: in
        branches that run at the same time, all have to find the same."""
        found: dict[int, Given] = {}
        for effect in effects:
            if not self.keeps(effect):
                continue
            found.update((given.cell, given) for given in _given(effect))
            inner = self._given_in(_children(effect))
            for cell in _own_values(effect):
                inner.pop(cell, None)
            found.update(inner)
        return found

    def _read(self, node: int) -> None:
        condition, step = self.nodes[node].condition, self.nodes[node].step
        if condition is not None:
            self.nodes[node].reads = self.slots_of(condition.reads)
        elif isinstance(step, Loop) and step.length is not None:
            self.nodes[node].reads = self.slots_of((step.length.cell,))
        elif isinstance(step, (Step, Use)):
            read = [cell for condition in _asked_by(step) for cell in condition.reads]
            self.nodes[node].reads = self.slots_of(cell for cell in read if cell != step.cell)

    def _loop(self, loop: Loop, to: _Exits) -> int:
        is_over_list = loop.condition is None and loop.items is None
        if is_over_list and loop.source is not None and loop.source in self.settled:
            loop = replace(loop, is_exact=True)
        inner, roles = self._marked(loop, to)
        cells = self.slots_of(loop.cells)
        empty = tuple((slot, UNSET) for slot in cells)
        unknown = tuple((slot, UNKNOWN) for slot in cells)
        start = unknown if loop.again else empty
        # A pass that fails is no failure of the loop then, but its condition is one.
        failed = inner.failed if loop.on_error == "fail" else self._passed_over(loop, to)
        if loop.at_once:
            entry = self._passes(loop, inner, failed, cells)
            entry = self._set(start, entry)
        else:
            limit = loop.items if loop.items is not None else loop.most
            counted = limit if limit is not None else loop.least
            if limit is None and loop.length is not None:
                counted = loop.length.counted
            elif limit is None and loop.is_exact:
                counted = 1
            self.has_more = self.has_more or counted > self.passes
            count = self._new_slot() if counted else None
            top = self._add(
                Node(
                    "loop", loop.path, loop, ok=inner.ok, failed=failed, stop=inner.stop,
                    condition=loop.condition, slot=count, most=min(counted, self.passes),
                )
            )  # fmt: skip
            self._read(top)
            top, question = self._give(_given(loop), top, inner.stop), top
            after_failure = {"fail": inner.failed, "break": inner.ok}.get(loop.on_error, top)
            # A condition reads the pass before one that fails, and `last` is that.
            after_failure = self._set(unknown, after_failure)
            stop = None if inner.stop is None else self._set(unknown, inner.stop)
            body = self._chain(loop.body, _Exits(top, after_failure, stop))
            stale = tuple((slot, STALE) for slot in self.slots_of(loop.stale))
            if (item := self._slot_of(loop.item)) is not None:
                body = self._set(((item, UNSET),), body)
            self.nodes[question].other = self._set(empty if loop.is_named else stale, body)
            before = ((count, 0),) if count is not None else ()
            # Its first question finds nothing of its body by the short name, even if a
            # step of that path ran before the loop.
            first = start if loop.is_named else tuple((slot, STALE) for slot in cells)
            entry = self._set((*first, *before), top)
        return self._begun(loop, entry, roles, to.stop)

    def _passes(self, loop: Loop, to: _Exits, too_long: int, cells: tuple[int, ...]) -> int:
        """Passes that run at the same time. They don't see what the others do, so a
        few of them are enough to break a rule in every way that many can: the one
        that runs the step, the one that had ended last before it, and one that
        fails. To count a step takes as many passes as it may run, and one more."""
        ends = self._ends()
        body = self._chain(loop.body, _Exits(ends[0], ends[1], ends[2]))
        if (item := self._slot_of(loop.item)) is not None:
            body = self._set(((item, UNSET),), body)
        enough = 3
        if self.follow_all:
            enough = self.passes
        elif self.rule is not None and self.rule.at_most is not None:
            enough = self.rule.at_most + 2
        limit = loop.items if loop.items is not None else loop.most
        most = enough if limit is None else min(limit, enough)
        numbers = list(range(0 if loop.items is None else most, most + 1))
        if not self.follow_all and self.rule is not None and self.rule.at_most is not None:
            # What breaks it with some passes does so with more of them, too.
            numbers = [n for n in numbers if n in (0, most) or n == self.rule.at_most + 1]
        roles = [self.roles(step) for step in loop.body]
        own, other = any(role[0] for role in roles), any(role[1] for role in roles)
        tree = self._add(
            Node(
                "tree", loop.path, loop, ok=to.ok, stop=to.stop,
                failed=to.failed if loop.on_error == "fail" else to.ok,
                branches=(body,), outs=(ends,), at_once=loop.at_once,
                mixed=frozenset(range(most)) if self._has_order(own, other) else frozenset(),
                written=((),), what="passes",
            )
        )  # fmt: skip
        self.nodes[tree].ok = self._set(tuple((slot, UNKNOWN) for slot in cells), to.ok)
        passes = self._add(
            Node(
                "passes", loop.path, loop, ok=tree, failed=too_long, stop=to.stop,
                numbers=tuple(numbers), most=most,
            )
        )  # fmt: skip
        self._read(passes)
        return self._give(self._given_in((loop,)).values(), passes, to.stop)

    def _has_order(self, own: bool, other: bool) -> bool:
        """Whether it matters for the rule in which order steps of two branches run."""
        if self.follow_all:
            return True
        return self.rule is not None and self.rule.other is not None and own and other

    def _group(self, group: Group, to: _Exits) -> int:
        failed = to.ok if group.absorbs else to.failed
        inner, roles = self._marked(group, _Exits(to.ok, failed, to.stop))
        body = self._with_cleanup(group.cleanup, inner)
        if group.at_once:
            entry = self._tree(group, body)
        else:
            entry = self._chain(group.steps, body)
        if self.with_stops and body.stop != inner.stop:
            # Before it has begun, nobody has to clean up.
            entry = self._add(Node("gate", group.path, group, ok=entry, stop=to.stop))
        return self._begun(group, entry, roles, to.stop)

    def _tree(self, group: Group, to: _Exits) -> int:
        entries, outs, written, roles = [], [], [], []
        for step in group.steps:
            ends = self._ends()
            entries.append(self._chain((step,), _Exits(ends[0], ends[1], ends[2])))
            outs.append(ends)
            written.append(self.slots_of(_cells_in(step)))
            roles.append(self.roles(step))
        concerned = [n for n, has in enumerate(roles) if any(has)]
        mixed: Iterable[int] = ()
        if self.follow_all:
            mixed = range(len(entries))
        elif len(concerned) > 1 and self._has_order(
            any(own for own, _ in roles), any(other for _, other in roles)
        ):
            mixed = concerned
        elif (
            len(concerned) > 1 and self.rule is not None and self.rule.only_after is not None
            and sum(other for _, other in roles) > 1
        ):  # fmt: skip
            mixed = concerned  # The last of them decides what comes later.
        tree = self._add(
            Node(
                "tree", group.path, group, ok=to.ok, failed=to.failed, stop=to.stop,
                branches=tuple(entries), outs=tuple(outs), written=tuple(written),
                mixed=frozenset(mixed), at_once=group.at_once, skips=group.stop_on_error,
            )
        )  # fmt: skip
        return self._give(self._given_in(group.steps).values(), tree, to.stop)

    def _use(self, use: Use, to: _Exits) -> int:
        """It can fail before its document begins, and is tried once then; and after
        that has ended, when its outputs or ``expect`` aren't as they have to be."""
        roles = self._roles_as_numbers(use)
        slot, meta = self._slot_of(use.cell), self._slot_of_meta(use)
        tries = self._new_slot() if use.attempts > 1 else None
        failed = to.ok if use.absorbs else to.failed
        entry = self._add(Node("run", use.path, use, ok=to.ok, failed=failed, stop=to.stop,
                               roles=roles, slot=slot, meta=meta, what="after"))  # fmt: skip
        begin = self._add(Node("begin", use.path, use, stop=to.stop, roles=roles,
                               failed=failed, slot=slot, meta=meta, what="use"))  # fmt: skip
        over = self._add(Node("run", use.path, use, failed=failed, stop=to.stop, roles=roles,
                              slot=slot, meta=meta, what="failed", other=begin))  # fmt: skip
        self.nodes[entry].other = begin
        self._read(entry)
        stop = to.stop
        if stop is not None and roles:
            stop = self._add(
                Node("mark", use.path, use, ok=stop, stop=stop, roles=roles, what="failed")
            )
        child = self._group(use.child, _Exits(entry, over, stop))
        empty = tuple((slot, UNSET) for slot in self.slots_of(use.cells))
        self.nodes[begin].ok = self._set(empty, child)
        inputs = tuple((slot, UNSET) for slot in self.slots_of(use.inputs))
        if tries is None:
            return self._give(_given(use), self._set(inputs, begin), to.stop)
        for node in (entry, begin, over):
            self.nodes[node].writes = ((tries, use.attempts),)
        return self._give(_given(use), self._set((*inputs, (tries, 1)), begin), to.stop)

    def _open(self, effect: Open, to: _Exits) -> int:
        roles = self._roles_as_numbers(effect)
        slot = self._slot_of(effect.cell)
        inside = (False, False)
        if self.with_open and self.rule is not None:
            inside = self.rule.roles_inside(effect.path)
        # Whether it is tried again, nobody knows either.
        is_tried_again = effect.attempts > 1 and bool(roles) and self.with_open
        tries = ((self._new_slot(), effect.attempts),) if is_tried_again else ()
        run = self._add(
            Node(
                "open", effect.path, effect, ok=to.ok, stop=to.stop, roles=roles, slot=slot,
                meta=self._slot_of_meta(effect), writes=tries,
                failed=to.ok if effect.absorbs else to.failed,
                branches=tuple(role for role, is_in in enumerate(inside) if is_in),
            )
        )  # fmt: skip
        run = self._set(tuple((slot, 1) for slot, _ in tries), run)
        return self._begun(effect, run, roles, to.stop)

    # -- what is still read ---------------------------------------------------------

    def _find_dead(self) -> None:
        """The slots that nobody reads any more after a node, so that two states
        which differ only in them count as one."""
        reads = [0] * len(self.nodes)
        writes = [0] * len(self.nodes)
        after: list[tuple[int, ...]] = []
        for n, node in enumerate(self.nodes):
            kills = 0
            used = _bits(node.reads)
            if node.kind == "set":
                kills = _bits(slot for slot, value in node.writes if value != STALE)
            elif node.writes:  # How often it was tried.
                used |= _bits(slot for slot, _ in node.writes)
            if node.kind in ("loop", "given") and node.slot is not None:
                used |= 1 << node.slot
            reads[n], writes[n] = used, kills
            after.append(tuple(_next(node)))
        live = list(reads)
        before: list[list[int]] = [[] for _ in self.nodes]
        for n, targets in enumerate(after):
            for target in targets:
                before[target].append(n)
        # The ends of a branch: what is read after the whole tree.
        for node in self.nodes:
            if node.kind == "tree":
                for end in {end for ends in node.outs for end in ends}:
                    for goes_to in (node.ok, node.failed, node.stop):
                        if goes_to is not None:
                            before[goes_to].append(end)
                            after[end] = (*after[end], goes_to)
        todo = list(range(len(self.nodes)))
        while todo:
            n = todo.pop()
            now = reads[n]
            for target in after[n]:
                now |= live[target]
            now = reads[n] | (now & ~writes[n])
            if now != live[n]:
                live[n] = now
                todo.extend(before[n])
        for n, node in enumerate(self.nodes):
            node.dead = tuple(slot for slot in range(self.slots) if not live[n] >> slot & 1)


def _bits(slots: Iterable[int]) -> int:
    found = 0
    for slot in slots:
        found |= 1 << slot
    return found


def _next(node: Node) -> Iterable[int]:
    if node.kind == "end":
        return ()
    found = {node.ok}
    if node.kind in ("choice", "run", "if", "loop", "passes", "tree", "open") or (
        node.kind == "begin" and node.what == "use"
    ):
        found.add(node.failed)
    if node.kind in ("if", "loop") or (node.kind == "run" and node.writes):
        found.add(node.other)
    found.update(node.branches if node.kind == "tree" else ())
    return [*found, *(to for to in (node.stop, node.twin) if to is not None)]


def _children(effect: Effect) -> tuple[Effect, ...]:
    if isinstance(effect, If):
        return (*effect.then, *effect.other)
    if isinstance(effect, Loop):
        return effect.body
    if isinstance(effect, Group):
        return (*effect.steps, *effect.cleanup)
    if isinstance(effect, Use):
        return (effect.child,)
    return ()


def _asked_by(effect: Effect) -> tuple[Condition, ...]:
    """What an ``if`` or a loop asks, or a step while it runs: for its value, and with
    ``expect``."""
    if isinstance(effect, (If, Loop)):
        return () if effect.condition is None else (effect.condition,)
    if not isinstance(effect, (Step, Use)):
        return ()
    found = (effect.works_out if isinstance(effect, Step) else None, effect.expects)
    return tuple(condition for condition in found if condition is not None)


def _given(effect: Effect) -> tuple[Given, ...]:
    """The values that are there before *effect* asks for them."""
    if isinstance(effect, Loop) and effect.condition is None:
        return effect.length.given if effect.length is not None else ()
    return tuple(given for condition in _asked_by(effect) for given in condition.given)


def _own_values(effect: Effect) -> tuple[int, ...]:
    """What is given anew each time that *effect*, or a pass of it, begins."""
    if isinstance(effect, Use):
        return effect.inputs
    return (effect.item,) if isinstance(effect, Loop) and effect.item is not None else ()


def _own_cells(effect: Effect) -> tuple[int, ...]:
    """What *effect* writes itself: its value, and how it went."""
    meta = getattr(effect, "meta", None)
    cells = (getattr(effect, "cell", None), None if meta is None else meta.cell)
    return tuple(cell for cell in cells if cell is not None)


def _cells_in(effect: Effect) -> list[int]:
    found = list(_own_cells(effect))
    for child in _children(effect):
        found.extend(_cells_in(child))
    return found


def _first_sure(failures: Iterable[_Failure | None]) -> _Failure | None:
    found = [each for each in failures if each is not None]
    return next((each for each in found if each.is_sure), found[0] if found else None)


def _can_fail(condition: Condition, sure: bool) -> bool:
    if sure and not condition.by_model and (condition.guesses or sum(condition.weights) > 1):
        return False  # One question about one value can be answered by it as it likes.
    return "fails" in condition.outcomes(tuple(UNKNOWN for _ in condition.reads), sure)
