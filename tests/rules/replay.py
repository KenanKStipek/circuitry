"""The other way round (#1318): a way that the proof shows for a rule that can be broken,
made to happen.

The programs, the people and the models of a made-up document answer as it says there,
and the run has to break the rule. That isn't always possible: a condition that the
proof can't follow counts as "either way", and nobody can choose the order in which the
branches of a tree begin. These are counted.

``python -m tests.rules.replay <first seed> <how many>`` runs more of them.
"""

from __future__ import annotations

import json
import sys
import tempfile
import time
from collections import Counter
from pathlib import Path
from typing import Any, ClassVar

from circuitry.core import rules_outline
from circuitry.core.prompt import PromptDefinition
from circuitry.core.rules_outline import _Assumed
from circuitry.core.tool import ToolDefinition
from circuitry.core.yield_effect import YieldDefinition
from circuitry.rules.graph import Graph
from circuitry.rules.moves import Move, Moves
from circuitry.rules.outline import If, Loop, Step
from circuitry.rules.proof import _Search, _TooMuch
from circuitry.rules.rule import WELL, Rule

from .made_up import VALUES, Case, _when, breaks, outline_of, run_in


class CantBeMade(Exception):
    """Nobody can make a run go this way."""


class _Recorder(rules_outline._Builder):
    """Remembers which definition each part of the outline is made of."""

    made: ClassVar[list[tuple[Any, Any]]] = []

    def effect(self, effect: Any, place: Any) -> Any:
        found = super().effect(effect, place)
        self.made.append((found, effect))
        return found


class _WholeWay(_Search):
    """Looks at all steps, and keeps the way that it finds."""

    graph: Graph
    way: list[Move]

    def _look(self, moves: Moves, strict: bool) -> Any:
        found = super()._look(moves, strict)
        if found is not None:
            self.graph, self.way = moves.graph, found[0]
            self.start = moves.start
        return found


def _known_at(state: Any, node: int) -> Any:
    """What the run knows where it is at *node*."""
    at, known = state
    if at == node:
        return known
    if isinstance(at, int):
        return None
    return next((found for each in at[1] if (found := _known_at(each, node)) is not None), None)


class _Plan:
    def __init__(self, case: Case, search: _WholeWay, cells: dict[int, Any]) -> None:
        self.case, self.cells = case, cells
        self.programs: dict[str, list[str]] = {}
        self.models: dict[str, list[str]] = {}
        self.answers: dict[str, list[Any]] = {}
        self.least: dict[str, int] = {}
        self.exact: dict[str, int] = {}
        #: Why a run may go another way all the same.
        self.unsure: set[str] = set()
        made = {id(outline): definition for outline, definition in _Recorder.made}
        lines = 0
        #: Where the passes are that run now, by the cell of what they go through.
        self.passing: dict[int | None, tuple[str, int]] = {}
        self.things: dict[tuple[str, int], Any] = {}
        self.given: dict[str, Any] = {}
        self.of_inputs: dict[str, Any] = {}
        state = search.start
        for move in search.way:
            node = search.graph.nodes[move.said.node]
            what, step = move.said.what, node.step
            definition = made.get(id(step))
            if not isinstance(state[0], int):
                self.unsure.add("order")
            if node.kind == "given":
                self._give(move, node)
            elif node.kind in ("if", "loop", "passes"):
                self._decide(move, node, _known_at(state, move.said.node), definition)
            elif node.kind == "begin" and node.what == "use" and what == "can't begin":
                raise CantBeMade("a use that fails before it begins")
            elif node.kind == "run" and not isinstance(step, Step):
                if what != WELL and node.what != "failed":
                    raise CantBeMade("the outputs of a use")
                if what != WELL and move.events[0].attempt < step.attempts:
                    self.unsure.add("a use that is tried again")
            elif node.kind == "open":
                raise CantBeMade("steps that nobody knows")
            elif node.kind == "begin" and self._is_program(definition):
                lines += 1
            elif node.kind == "run":
                self._went(what == WELL, step, definition)
                value = self._value(move, definition) if what == WELL and not isinstance(
                    definition, YieldDefinition
                ) else None
                if self._is_program(definition):
                    if what != WELL:
                        value = "-"
                    elif "parse" in definition.params:
                        value = json.dumps(value, separators=(",", ":"))
                    self.programs.setdefault(step.path, []).append(f"{value} {lines}")
                    lines += 1
                    self._ask(move, node, _known_at(state, move.said.node), search.graph)
                    event = move.events[0]
                    if what != WELL and not event.again:
                        # The model lets it fail for good at once. A program is tried again.
                        for _ in range(step.attempts - event.attempt):
                            self.programs[step.path].append(f"- {lines + 1}")
                            lines += 2
                elif isinstance(definition, ToolDefinition) and definition.provider == "cel":
                    self._ask(move, node, _known_at(state, move.said.node), search.graph)
                elif isinstance(definition, ToolDefinition):
                    if value is None:
                        raise CantBeMade("a question that fails")
                    self.answers.setdefault(f"prime.{step.path}", []).append(value)
                elif isinstance(definition, PromptDefinition):
                    said = {True: "yes", False: "no", None: "fails"}[value]
                    self._model(definition.template, said)
                else:
                    assert isinstance(definition, YieldDefinition)
            state = move.to

    def _ask(self, move: Move, node: Any, known: Any, graph: Graph) -> None:
        """Whether a step that asks the state while it runs can only go as it does here."""
        step, event = node.step, move.events[0]
        is_sure = step.works_out is not None or not step.answers[0].guess
        for condition in (step.works_out, step.expects if event.what == WELL else None):
            if condition is not None:
                values = tuple(
                    event.value if cell == step.cell else known[graph.slots_of((cell,))[0]]
                    for cell in condition.reads
                )
                is_sure = is_sure and len(condition.outcomes(values)) == 1
        if not is_sure:
            self.unsure.add("either way")

    def _went(self, is_well: bool, step: Any, definition: Any) -> None:
        """A program here fails with 1, and that is all that can be made to happen."""
        params = getattr(definition, "params", None) or {}
        answers = () if step.meta is None else step.meta.well if is_well else step.meta.failed
        if len(answers) > 1 or "allow_nonzero" in params:
            self.unsure.add("how a program ends")
        if "{{" in getattr(definition, "template", ""):
            self.unsure.add("what is passed on")

    @staticmethod
    def _is_program(definition: Any) -> bool:
        return isinstance(definition, ToolDefinition) and definition.provider == "shell"

    def _value(self, move: Move, definition: Any) -> Any:
        event = move.events[0]
        cell = self.cells[event.step.cell]
        answers = cell.answers(cell.values[event.value])
        can = ["c", "a", "b", True, False]
        if isinstance(definition, PromptDefinition):
            can = [True, False]
        elif definition is not None and definition.provider == "ask":
            can = definition.params["options"]
        elif self._is_program(definition):
            can = [*VALUES, "c"] if "parse" in definition.params else ["c", "a", "b"]
        for value in can:
            if cell.answers(value) == answers:
                return value
        raise CantBeMade("a value that no program gives")

    def _give(self, move: Move, node: Any) -> None:
        """What an input is on the way, or what a pass is about."""
        number = next(each.value for each in node.given.answers if each.said == move.said.detail)
        value = self.cells[node.given.cell].values[number] if number >= 0 else _Assumed(None, {})
        if node.path.startswith("input."):
            if isinstance(value, _Assumed):
                raise CantBeMade("a value that nobody knows")
            self.given[node.path.partition(".")[2]] = value
            self.of_inputs[node.path.partition(".")[2]] = self.cells[node.given.cell]
        elif ":" in node.path:
            # It is made of something else, which would have to be looked up.
            self.unsure.add("an input of a used document")
        elif node.given.cell not in self.passing:
            raise CantBeMade("a pass among others")
        elif node.given.cell in self.passing:
            where = self.passing[node.given.cell]
            if isinstance(value, _Assumed) or self.things.setdefault(where, value) is not value:
                raise CantBeMade("a value that nobody knows")

    def _model(self, template: str, said: str) -> None:
        self.models.setdefault(template.split()[-1], []).append(said)

    def _decide(self, move: Move, node: Any, known: Any, definition: Any) -> None:
        what, loop = move.said.what, node.step
        if isinstance(loop, Loop) and loop.condition is None:
            name = definition.each_def.in_path.partition(".")[2]
            if name not in self.case.inputs and name.endswith("value"):
                self.unsure.add("how long the list of a step is")
            number = int(move.said.detail or 0) if what != "too long" else (loop.most or 0) + 1
            if what == "another pass":
                if loop.items is None:
                    begun = self.passing.get(loop.item, (name, -1))[1]
                    self.passing[loop.item] = name, number - 1 if loop.most else begun + 1
                self.least[name] = max(number, self.least.get(name, 0))
            elif self.exact.setdefault(name, number) != number:
                raise CantBeMade("a list with two lengths")
            return
        assert isinstance(loop, (If, Loop)) and node.condition is not None
        if what not in ("yes", "no", "fails", "another pass", "is over"):
            return
        said = {"another pass": "yes", "is over": "no"}.get(what, what)
        if isinstance(loop, Loop):
            begun = known[node.slot] if node.slot is not None else 0
            if (said == "yes" and begun < loop.least) or (said == "no" and begun == loop.most):
                return  # Nobody has asked.
        if node.condition.by_model:
            asks = definition.condition if isinstance(loop, If) else definition.while_def
            self._model(asks.template, said)
        elif len(node.condition.outcomes(tuple(known[slot] for slot in node.reads))) > 1:
            self.unsure.add("either way")

    def write(self, folder: Path) -> None:
        for name, number in {**self.least, **self.exact}.items():
            if name not in self.case.inputs:
                continue  # The document writes it out.
            if number < self.least.get(name, 0):
                raise CantBeMade("a list with two lengths")
            self.case.inputs[name] = [self.things.get((name, n), n) for n in range(number)]
        for name, value in self.given.items():
            looped = self.case.inputs.pop(name, None)
            if value is rules_outline._ABSENT:
                continue
            if name in self.least or name in self.exact:
                # The loops say how long it is, and what they read in it.
                cell = self.of_inputs[name]
                if cell.answers(looped) != cell.answers(value):
                    raise CantBeMade("a list with two lengths")
            else:
                looped = value
            self.case.inputs[name] = looped
        self.case.plan = self.models
        for path, answers in self.answers.items():
            self.case.answers[path] = [*answers, *self.case.answers[path]]
        (folder / "plan").mkdir()
        for path, lines in self.programs.items():
            (folder / "plan" / path).write_text("".join(f"{line}\n" for line in lines))


def make_happen(seed: int, number: int, folder: Path) -> str:
    """Rule *number* of the document of *seed*, broken by a run if the proof says that it
    can be: "holds", "broken", or why no run could be made that breaks it."""
    case = Case(seed)
    document = case.write(folder)
    _Recorder.made = []
    usual, rules_outline._Builder = rules_outline._Builder, _Recorder  # type: ignore[misc]
    try:
        root, rules, builder = outline_of(document, case.rules())
    finally:
        rules_outline._Builder = usual  # type: ignore[misc]
    rule: Rule = rules[number]
    search = _WholeWay(root, rule, (rule.at_most or 0) + 3, time.monotonic() + 10, 100_000, True)
    try:
        if search.run() is None:
            return "holds"
        plan = _Plan(case, search, {cell.number: cell for cell in builder.cells.values()})
        plan.write(folder)
    except _TooMuch:
        return "too much"
    except CantBeMade as reason:
        return str(reason)
    seen, _, log = run_in(folder, case, document)
    if breaks(rule, seen, log, _when):
        return "broken"
    if any(step.startswith(f"{path}.") for path in plan.programs for step in case.paths):
        # Of which of them is what the programs noted?
        plan.unsure.add("a program and a loop of one name")
    way = [(m.said.what, search.graph.nodes[m.said.node].path, m.said.detail) for m in search.way]
    assert plan.unsure, (
        f"seed {seed}: no run breaks {rule}\n{way}\n{seen}\n{plan.programs} {plan.models} {plan.exact}\n"
        f"{document.read_text()}\n{case.files}"
    )
    return " and ".join(sorted(plan.unsure))


if __name__ == "__main__":
    first, count = int(sys.argv[1]), int(sys.argv[2])
    results: Counter[str] = Counter()
    for tried in range(first, first + count):
        for nth in range(4):
            with tempfile.TemporaryDirectory() as folder_made:
                try:
                    results[make_happen(tried, nth, Path(folder_made).resolve())] += 1
                except AssertionError as problem:
                    results["BAD"] += 1
                    print(str(problem)[:3500], "\n")
        if results["BAD"] > 4:
            break
    print(dict(results))
