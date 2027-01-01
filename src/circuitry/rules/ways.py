"""A way through a document in everyday words: only what matters for the rule."""

from __future__ import annotations

from typing import Any, NamedTuple

from .graph import Graph, Node
from .moves import Move
from .outline import If, Loop, Use
from .rule import BEGINS, FAILED, WELL, Rule

__all__ = ["Line", "lines_of"]


class Line(NamedTuple):
    step: str
    what: str


def lines_of(graph: Graph, rule: Rule, way: list[Move], known: int) -> tuple[Line, ...]:
    """*way* as it is shown. *known*: what the rule knew before the last step of it."""
    lines: list[Line] = []
    #: Where the line of a step is that runs now.
    running: dict[str, int] = {}
    for move in way:
        said = move.said
        if said.node < 0:
            lines.append(Line("somebody", "stops the run"))
            continue
        node = graph.nodes[said.node]
        shown = getattr(node.step, "shown", node.path)
        if said.what == BEGINS and node.kind == "begin":
            running[shown] = len(lines)
            again = int(said.detail or 1)
            what = f"runs for the {_TIMES.get(again, f'{again}th')} time" if again > 1 else "runs"
            lines.append(Line(shown, f"{what}, after a failure" if again > 1 else what))
            continue
        if said.what in (WELL, FAILED) and node.kind == "run":
            what = str(said.detail) if said.detail else "ends"
            if said.what == FAILED:
                what = "fails" if not said.detail else f"{said.detail}, and that isn't expected"
            at = running.pop(shown, None)
            if at is not None and at == len(lines) - 1:
                if what != "ends":
                    begun = lines[at].what
                    lines[at] = Line(shown, what if begun == "runs" else f"{begun}, and {what}")
            elif what != "ends" or isinstance(node.step, Use) is False:
                lines.append(Line(shown, what))
            continue
        line = _line(node, said.what, said.detail, shown)
        if line is not None:
            lines.append(line)
    why = rule.why(known)
    if way and way[-1].events and rule.sees(known, 0, BEGINS)[1]:
        # The last step breaks it.
        event = way[-1].events[0]
        shown = getattr(event.step, "shown", rule.step)
        if lines and lines[-1].step == shown:
            lines.pop()
        lines.append(Line(shown, why))
    else:
        lines.append(Line("the end", why))
    return tuple(lines)


_TIMES = {2: "second", 3: "third", 4: "fourth", 5: "fifth"}


def _line(node: Node, what: str, detail: Any, shown: str) -> Line | None:
    if node.kind == "choice":
        return Line(node.fails, "fails") if what == "fails" else None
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
