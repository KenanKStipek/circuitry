"""A way through a document in everyday words: only what matters for the rule."""

from __future__ import annotations

import re
from typing import Any, NamedTuple

from .graph import Graph, Node
from .moves import Move
from .outline import If, Loop, Source, Use
from .rule import BEGINS, FAILED, WELL, Rule, ordinal

__all__ = ["Line", "lines_of"]


class Line(NamedTuple):
    step: str
    what: str


def lines_of(graph: Graph, rule: Rule, way: list[Move], known: int) -> tuple[Line, ...]:
    """*way* as it is shown. *known*: what the rule knew before the last step of it."""
    lines: list[Line] = []
    asked = _asked_on(graph, way)
    #: Where the line of a step is that runs now.
    running: dict[str, int] = {}
    #: The loops that have begun a pass and aren't over.
    passing: dict[int, str] = {}
    for move in way:
        said = move.said
        if said.node < 0:
            lines.append(Line("somebody", "stops the run"))
            continue
        node = graph.nodes[said.node]
        if node.kind == "given":
            lines.append(Line(node.path, str(said.detail or "is something else")))
            continue
        shown = getattr(node.step, "shown", node.path)
        if said.what == BEGINS and node.kind == "begin":
            running[shown] = len(lines)
            again = int(said.detail or 1)
            what = f"runs for the {ordinal(again)} time" if again > 1 else "runs"
            lines.append(Line(shown, f"{what}, after a failure" if again > 1 else what))
            continue
        if said.what in (WELL, FAILED) and node.kind == "run":
            is_asked = asked is None or getattr(node.step, "cell", None) in asked
            what = str(said.detail) if said.detail and is_asked else "ends"
            if said.what == FAILED:
                what = "fails" if not said.detail else f"{said.detail}, and that isn't expected"
            if said.note:
                what = f"{what}, with {said.note}"
            at = running.pop(shown, None)
            if at is not None and at == len(lines) - 1:
                if what != "ends":
                    begun = lines[at].what
                    lines[at] = Line(shown, what if begun == "runs" else f"{begun}, and {what}")
            elif what != "ends" or isinstance(node.step, Use) is False:
                lines.append(Line(shown, what))
            continue
        detail = said.detail
        if node.kind == "loop" and said.what in ("another pass", "is over", "fails"):
            if said.what == "another pass":
                # A loop that isn't counted doesn't know which pass it is.
                detail = 2 if said.node in passing else 1
                passing = {at: it for at, it in passing.items() if not it.startswith(f"{shown}.")}
                passing[said.node] = shown
            else:
                passing.pop(said.node, None)
        line = _line(node, said.what, detail, shown)
        if line is not None:
            lines.append(line)
    why = rule.why(known)
    if way and way[-1].events and rule.sees(known, 0, BEGINS)[1]:
        # The last step breaks it.
        event = way[-1].events[0]
        shown = getattr(event.step, "shown", rule.step)
        if lines and lines[-1].step == shown:
            lines.pop()
        last = Line(shown, why)
    else:
        last = Line("the end", why)
    return (*_without_repeats(lines), last)


def _asked_on(graph: Graph, way: list[Move]) -> set[Source] | None:
    """Whose values something on *way* asks for. None if all may matter."""
    if graph.with_open:
        return None
    loops = (graph.nodes[move.said.node].step for move in way if move.said.node >= 0)
    lists = {loop.length.cell for loop in loops if isinstance(loop, Loop) and loop.length is not None}
    return lists | {use.source for move in way for use in move.said.uses if use.times and not use.is_guess}


_NUMBER = re.compile(r"for the \S+ time")


def _without_repeats(lines: list[Line]) -> list[Line]:
    """*lines*, where what comes three times or more in a row is there once, and
    one line says how often it comes again."""

    def same(line: Line) -> tuple[str, str]:
        what = line.what.replace("another pass", "a pass begins")
        return line.step, _NUMBER.sub("again", what)

    size = 1
    # The short ones first: a loop in a loop is one block of the outer one.
    while 3 * size <= len(lines):
        kept: list[Line] = []
        keys = [same(line) for line in lines]
        at = 0
        while at < len(lines):
            block, times = keys[at : at + size], 1
            while len(block) == size and keys[at + times * size : at + (times + 1) * size] == block:
                times += 1
            if times < 3:
                kept.append(lines[at])
                at += 1
                continue
            kept += lines[at : at + size]
            kept.append(Line(lines[at].step, f"the same {times - 1} more times"))
            at += times * size
        lines, size = kept, size + 1
    return lines


def _line(node: Node, what: str, detail: Any, shown: str) -> Line | None:
    if node.kind == "choice":
        return Line(node.fails.shown, node.fails.what) if what == "fails" and node.fails else None
    if what == "left out":
        step = getattr(node.step, "steps", ())[detail]
        return Line(getattr(step, "shown", ""), "is left out, because another branch has failed")
    if node.kind in ("if", "loop") and isinstance(node.step, (If, Loop)):
        by_model = node.condition is not None and node.condition.by_model
        if what in ("yes", "no"):
            return Line(shown, f"the model says {what}" if by_model else f"the condition is {_BOOL[what]}")
        if what == "fails":
            return Line(shown, "the question fails" if by_model else "the condition fails")
        if what == "too long":
            return Line(shown, "its list is longer than max_iterations")
        if what == "another pass":
            return Line(shown, "a pass begins" if detail == 1 else "another pass")
        if what == "is over":
            return Line(shown, "is over" if detail else "has no pass")
    if node.kind == "passes":
        if what == "too long":
            return Line(shown, "its list is longer than max_iterations")
        number = "one pass" if detail == 1 else f"{detail} passes at the same time"
        return Line(shown, number if detail else "has no pass")
    if what == "can't begin":
        return Line(shown, "fails before it begins")
    if node.kind == "open":
        return Line(shown, {WELL: "runs", FAILED: "fails"}.get(what, what))
    return None


_BOOL = {"yes": "true", "no": "false"}
