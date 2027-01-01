"""The outline of a compiled document for the proof of its ``rules:`` (#1318):
``circuitry.rules`` knows steps, values and conditions, and this module knows what the
engine makes of them.

A condition is taken apart at its ``&&``, ``||`` and ``!``. A part that compares the
value of a step with a fixed value is followed: a step's value then counts as one of
those that it is compared with, or as something else. All other parts can turn out
either way. What a comparison gives for a value, and what ``&&``, ``||`` and ``!`` make
of two results, is asked of the engine's own evaluator.
"""

from __future__ import annotations

import json
from collections.abc import Callable, Mapping, Sequence
from dataclasses import dataclass, field
from functools import cache
from itertools import product
from pathlib import Path
from typing import TYPE_CHECKING, Any

from ..rules.outline import (
    UNKNOWN,
    UNSET,
    Answer,
    Condition,
    Effect,
    Group,
    If,
    Loop,
    Off,
    Open,
)
from ..rules.outline import Step as StepOutline
from ..rules.outline import Use as UseOutline
from ..rules.rule import Rule
from . import cel_eval
from .conditional import ConditionalDefinition
from .document_text import Document
from .dynamic import DynamicDefinition, region_effect_names
from .expect import ExpectDef
from .loop import LoopDefinition
from .prompt import PromptDefinition
from .reflector import ReflectorDefinition
from .report import ReportDefinition
from .tool import ToolDefinition
from .use import UseDefinition
from .yield_effect import YieldDefinition

if TYPE_CHECKING:  # pragma: no cover - typing only
    from ..cli.library_sources import LibraryRegistry

__all__ = ["document_outline"]

#: A pass of a named loop, and the document that a ``use`` runs, in the path of a cell.
_PASS, _CHILD = "last", "()"
_MANY = 1_000_000
_OTHER_TEXT = "\x00 another text"
_ABSENT = object()
#: A number that no condition can read: the one that does so fails.
_TOO_LARGE = 2**70
_EITHER = frozenset({True, False})
_MOST_VALUES = 1000


# -- a CEL expression, taken apart ---------------------------------------------------


@dataclass(frozen=True)
class _Part:
    """One part of an expression: ``<path> == <literal>``, or anything else."""

    path: tuple[str, ...] = ()
    #: With the literal: `{} == 'refund'`.
    compares: str = ""
    literal: Any = None
    #: What it always gives: for ``true`` or ``false`` by itself.
    always: bool | None = None


#: What a part or a whole can give: true, false, or one of the words that
#: ``cel_eval.outcome_before_a_run`` has.
_Results = frozenset[bool | str]
#: The number of a part, or a sign with its one or two sides.
_Tree = int | tuple[Any, ...]

#: A comparison whose value nobody knows, and a part that isn't one.
_UNSURE: _Results = frozenset({True, False, "unset"})
_ANYTHING: _Results = frozenset({True, False, "unset", "fails", "raises"})


@cache
def _of_sides(sign: str, *sides: bool | str) -> bool | str:
    """What ``&&``, ``||`` or ``!`` makes of these results."""
    texts = ["(1/0 == 1)" if side == "fails" else f"state.a{n}" for n, side in enumerate(sides)]
    there = {f"a{n}": side for n, side in enumerate(sides) if isinstance(side, bool)}
    expr = f"!{texts[0]}" if sign == "!" else f"{texts[0]} {sign} {texts[1]}"
    return cel_eval.outcome_before_a_run(expr, there)


class _Expression:
    """An expression as its parts, and how their results are put together."""

    def __init__(self, expr: str) -> None:
        self.parts: list[_Part] = []
        self.tree = self._tree(cel_eval._compile(expr).runner.ast)

    def _tree(self, node: Any) -> _Tree:
        node = cel_eval.inner_node(node)
        kind = str(getattr(node, "data", ""))
        inner = getattr(node, "children", [])
        if kind in ("conditionalor", "conditionaland") and len(inner) == 2:
            sign = "||" if kind == "conditionalor" else "&&"
            return sign, self._tree(inner[0]), self._tree(inner[1])
        if kind == "unary" and len(inner) == 2 and str(inner[0].data) == "unary_not":
            return "!", self._tree(inner[1])
        part = self._comparison(node, kind, inner) or _Part()
        if kind == "literal" and str(inner[0]) in ("true", "false"):
            part = _Part(always=str(inner[0]) == "true")
        self.parts.append(part)
        return len(self.parts) - 1

    @staticmethod
    def _comparison(node: Any, kind: str, inner: Any) -> _Part | None:
        if kind != "relation" or len(inner) != 2:
            return None
        sign = {"relation_eq": "==", "relation_ne": "!="}.get(str(inner[0].data))
        if sign is None:
            return None
        sides = [cel_eval.inner_node(inner[0].children[0]), cel_eval.inner_node(inner[1])]
        paths = [cel_eval._dotted_chain(side) for side in sides]
        for path, literal in (paths, sides[::-1]), (paths[::-1], sides):
            if path[0] is not None and str(getattr(literal[0], "data", "")) == "literal":
                text = str(literal[0].children[0])
                value = cel_eval.evaluate_cel_names(text, {})
                return _Part(tuple(path[0]), f"{sign} {text}", value)
        return None

    def results(self, parts: Sequence[_Results]) -> _Results:
        """What the whole can give, if these are the results that its parts can have."""
        raises = any("raises" in each for each in parts)
        if any(each == {"raises"} for each in parts):
            return frozenset({"fails"})
        found = self._results(self.tree, [each - {"raises"} for each in parts])
        return found | {"fails"} if raises else found

    def _results(self, tree: _Tree, parts: Sequence[_Results]) -> _Results:
        if isinstance(tree, int):
            return parts[tree]
        sign, *sides = tree
        each = [self._results(side, parts) for side in sides]
        return frozenset(_of_sides(sign, *chosen) for chosen in product(*each))


# -- values [REDACTED]


@dataclass(frozen=True)
class _Question:
    """A comparison of a value, or of a field in it, with a literal."""

    #: What it is bound as: "state" in an ``if`` or a ``while``, where null counts as
    #: not there, or "value" in an ``expect`` or a ``when``, where it is a value.
    root: str
    fields: tuple[str, ...]
    compares: str

    def answer(self, value: Any) -> bool | str:
        if self.root == "value":
            text = ".".join(("value", *self.fields))
            return cel_eval.outcome_before_a_run(f"{text} {self.compares}", None, {"value": value})
        there = {} if value is _ABSENT else {"step": {"value": value}}
        text = ".".join(("state", "step", "value", *self.fields))
        return cel_eval.outcome_before_a_run(f"{text} {self.compares}", there)


@dataclass
class _Cell:
    """The value of a step, as far as the document compares it with something."""

    number: int
    #: What it is compared with, and the literal of each.
    questions: dict[_Question, Any] = field(default_factory=dict)
    values: list[Any] = field(default_factory=list)
    is_followed: bool = True
    #: Whether it can only be a text, or null.
    is_text: bool = False
    #: Whether every condition can read it, whatever it is: no number is too large.
    is_readable: bool = False
    _known: dict[Any, int] = field(default_factory=dict)
    _said: dict[tuple[_Question, str], bool | str] = field(default_factory=dict)

    def answer(self, question: _Question, value: Any) -> bool | str:
        read = _read_in(value, question.fields)
        key = (question, repr(read))
        if key not in self._said:
            self._said[key] = question.answer(read)
        return self._said[key]

    def answers(self, value: Any, below: tuple[str, ...] = ()) -> tuple[Any, ...]:
        return tuple(
            self.answer(question, value)
            for question in self.questions
            if question.fields[: len(below)] == below
        )

    def kind_of(self, value: Any) -> int:
        """The number of the values that every comparison answers like *value*."""
        answers = self.answers(value)
        if answers not in self._known:
            self._known[answers] = len(self.values)
            self.values.append(value)
        return self._known[answers]

    def start_again(self) -> None:
        self.values.clear()
        self._known.clear()

    def candidates(self) -> list[Any]:
        """A value of each kind that can matter."""
        if self.is_text:
            texts = [text for text in self.questions.values() if isinstance(text, str)]
            return [*texts, _OTHER_TEXT, None]
        found = self._kinds(())
        if found is None:
            self.is_followed = False
            return [None]
        return found

    def _kinds(self, at: tuple[str, ...]) -> list[Any] | None:
        """What there can be in the field *at*: one value for each way in which the
        questions about it, and about what is in it, can be answered. None if there
        are too many."""
        literals = [it for question, it in self.questions.items() if question.fields == at]
        inside = dict.fromkeys(
            question.fields[len(at)]
            for question in self.questions
            if len(question.fields) > len(at) and question.fields[: len(at)] == at
        )
        found = [*literals, _OTHER_TEXT, 0.123456789, True, False, None, [], {}, _TOO_LARGE]
        if inside:
            maps: list[dict[str, Any]] = [{}]
            for name in inside:
                values = self._kinds((*at, name))
                if values is None or len(maps) * (len(values) + 1) > _MOST_VALUES:
                    return None
                maps = [
                    one if value is _ABSENT else {**one, name: value}
                    for one in maps
                    for value in (_ABSENT, *values)
                ]
            found += maps
            if literals:
                # In a field that nobody reads, it is read with the whole.
                found += [{**one, _OTHER_TEXT: _TOO_LARGE} for one in maps]
        kinds: dict[Any, Any] = {}
        for value in found:
            whole = value
            for name in reversed(at):
                whole = {name: whole}
            kinds.setdefault(self.answers(whole, at), value)
        return list(kinds.values())


def _read_in(value: Any, fields: tuple[str, ...]) -> Any:
    """*value* without what a comparison of these *fields* doesn't look at."""
    if not isinstance(value, (dict, list)):
        return value
    if not fields:
        return _TOO_LARGE if _has_too_large(value) else type(value)()
    if isinstance(value, list):
        return []
    return {fields[0]: _read_in(value[fields[0]], fields[1:])} if fields[0] in value else {}


def _has_too_large(value: Any) -> bool:
    inner = value.values() if isinstance(value, dict) else value if isinstance(value, list) else ()
    return value == _TOO_LARGE or any(_has_too_large(each) for each in inner)


# -- the document ---------------------------------------------------------------------


@dataclass(frozen=True)
class _Place:
    """Where a step stands: its path, and what it can read from there."""

    names: tuple[str, ...] = ()
    cells: tuple[str, ...] = ()
    #: The names that ``state.prime`` has there, innermost first, with the cell
    #: paths of the containers that they are in.
    frames: tuple[tuple[frozenset[str], tuple[str, ...]], ...] = ()
    #: Named loops whose passes run now: nobody reads ``last`` there.
    open_loops: tuple[tuple[str, ...], ...] = ()
    #: Whether it is in the body of a loop without a name.
    in_unnamed: bool = False
    folder: Path | None = None
    came_in: Path | None = None
    around: tuple[Path, ...] = ()
    lists: Mapping[str, int] = field(default_factory=dict)
    #: The inputs that can only be a text, or true or false.
    plain_inputs: frozenset[str] = frozenset()

    def but(self, **changes: Any) -> _Place:
        return _Place(**{**self.__dict__, **changes})


class _Builder:
    def __init__(
        self,
        rules: Sequence[Rule],
        runtime: dict[str, Any] | None,
        registry: LibraryRegistry | None,
        file_cache: dict[Path, bytes] | None,
    ) -> None:
        self.rules, self.runtime, self.registry = rules, runtime, registry
        self.file_cache = file_cache
        self.cells: dict[tuple[str, ...], _Cell] = {}
        #: Where a group or a loop leaves something of its own.
        self.containers: set[tuple[str, ...]] = set()
        self._children: dict[Any, Any] = {}
        self._expressions: dict[str, _Expression] = {}
        complexity = (runtime or {}).get("complexity")
        plans = complexity.get("decomposition") if isinstance(complexity, Mapping) else None
        self.prompts_can_plan = bool(isinstance(plans, Mapping) and plans.get("enabled"))

    # -- values

    def expression(self, expr: str) -> _Expression:
        if expr not in self._expressions:
            self._expressions[expr] = _Expression(expr)
        return self._expressions[expr]

    def cell(self, path: tuple[str, ...]) -> _Cell:
        return self.cells.setdefault(path, _Cell(len(self.cells)))

    def _find(self, path: tuple[str, ...], place: _Place) -> tuple[_Cell, tuple[str, ...]] | None:
        """The cell that *path*, as it is in an expression, reads at *place*, and
        the field in it. None if that can't be told for sure."""
        if path[:2] != ("state", "prime") or "value" not in path[3:]:
            return None
        at = path.index("value", 3)
        names, fields = path[2:at], path[at + 1 :]
        found = {(*before, *names) for there, before in place.frames if names[0] in there}
        if len(found) != 1:
            return None
        whole = found.pop()
        direct = {before for there, before in place.frames if names[0] in there}
        for loop in place.open_loops:
            if whole[: len(loop)] == loop and all(len(before) < len(loop) for before in direct):
                return None
        cell = self.cells.get(whole) if whole not in self.containers else None
        return None if cell is None or not cell.is_followed else (cell, fields)

    def _not_followed(self, path: tuple[str, ...], place: _Place) -> _Results:
        """What a comparison of *path* can give, of whose value nothing is known."""
        if path[:1] != ("state",):
            return _ANYTHING
        readable = False
        if path[1:2] == ("input",):
            readable = len(path) == 3 and path[2] in place.plain_inputs
        elif path[1:2] in (("iter",), ("runtime",)):
            readable = True
        elif "meta" in path[3:]:
            readable = path[path.index("meta", 3) + 1 :][:1] != ("raw",)
        elif path[1:2] == ("prime",) and "value" in path[3:]:
            name = path[path.index("value", 3) - 1]
            same = [at for at in (*self.cells, *self.containers) if at[-1] == name]
            readable = bool(same) and all(
                at in self.cells and self.cells[at].is_readable for at in same
            )
        return _UNSURE if readable else _UNSURE | {"raises"}

    def condition(self, expr: str, strict: bool, place: _Place) -> Condition:
        expression = self.expression(expr)
        #: For each part what it can give, or where it reads it.
        read: list[_Results | tuple[_Cell, _Question]] = []
        cells: list[int] = []
        for part in expression.parts:
            if part.always is not None:
                read.append(frozenset({part.always}))
                continue
            found = self._find(part.path, place) if part.path else None
            if found is None:
                read.append(self._not_followed(part.path, place))
                continue
            cell, fields = found
            question = _Question("state", fields, part.compares)
            cell.questions.setdefault(question, part.literal)
            read.append((cell, question))
            if cell.number not in cells:
                cells.append(cell.number)

        def outcomes(values: tuple[int, ...]) -> frozenset[str]:
            now = dict(zip(cells, values, strict=True))
            parts: list[_Results] = []
            for known in read:
                if isinstance(known, frozenset):
                    parts.append(known)
                    continue
                cell, question = known
                value = now[cell.number]
                if value == UNKNOWN or not cell.is_followed:
                    parts.append(_UNSURE if cell.is_readable else _UNSURE | {"raises"})
                else:
                    there = _ABSENT if value == UNSET else cell.values[value]
                    parts.append(frozenset({cell.answer(question, there)}))
            as_word = {True: "yes", False: "no", "unset": "fails" if strict else "no"}
            return frozenset(as_word.get(each, "fails") for each in expression.results(parts))

        seen: dict[tuple[int, ...], frozenset[str]] = {}

        def remembered(values: tuple[int, ...]) -> frozenset[str]:
            if values not in seen:
                seen[values] = outcomes(values)
            return seen[values]

        return Condition(False, tuple(cells), remembered)

    def says(self, expr: str, cell: _Cell | None, value: int) -> frozenset[bool]:
        """What an expression about ``value`` says of one of the values of *cell*."""
        expression = self.expression(expr)
        parts: list[_Results] = []
        for part in expression.parts:
            if part.always is not None:
                parts.append(frozenset({part.always}))
            elif part.path[:1] != ("value",) or cell is None or not cell.is_followed or value < 0:
                parts.append(_ANYTHING)
            else:
                question = _Question("value", part.path[1:], part.compares)
                parts.append(frozenset({cell.answer(question, cell.values[value])}))
        return frozenset(each is True for each in expression.results(parts))

    def _ask_of(self, expr: str, cell: _Cell) -> None:
        for part in self.expression(expr).parts:
            if part.path[:1] == ("value",):
                question = _Question("value", part.path[1:], part.compares)
                cell.questions.setdefault(question, part.literal)

    def answers(
        self, cell: _Cell, values: Sequence[Any] | None, expect: ExpectDef | None, said: str
    ) -> tuple[Answer, ...]:
        """The kinds of results that a step can have, whose values are *values*, or
        any if that is None."""
        candidates = cell.candidates() if values is None else list(values)
        found: dict[int, Answer] = {}
        for value in candidates:
            number = cell.kind_of(value)
            if number in found:
                continue
            passes = frozenset({True})
            if expect is not None:
                passes = _EITHER
                if expect.mode == "cel":
                    passes = self.says(expect.expr or "", cell, number)
            words = None
            if values is not None and said:
                words = f"{said}: {_as_written(value)}"
            elif cell.questions and not isinstance(value, (dict, list)):
                known = any(repr(value) == repr(one) for one in cell.questions.values())
                words = f"gives {_as_written(value)}" if known else "gives something else"
                if value == _TOO_LARGE:
                    words = "gives a number that is too large for a condition"
            found[number] = Answer(number, words, passes)
        return tuple(found.values())

    # -- steps

    def group(self, effects: Any, place: _Place) -> tuple[Effect, ...]:
        return tuple(self.effect(effect, place) for effect in effects)

    def effect(self, effect: Any, place: _Place) -> Effect:
        name = effect.name if isinstance(getattr(effect, "name", None), str) else None
        names = (*place.names, name) if name else place.names
        path = ".".join(names) if name else ""
        kind = {ConditionalDefinition: "if", LoopDefinition: "loop", ReportDefinition: "report"}
        shown = ".".join(names) or kind.get(type(effect), "a step")
        cell = None
        cells = (*place.cells, name) if name else place.cells
        is_leaf = isinstance(
            effect, (PromptDefinition, ToolDefinition, YieldDefinition, UseDefinition)
        )
        if name and is_leaf:
            cell = self.cell(cells)
            cell.kind_of(None)  # What a step leaves that is switched off, or passed over.
            for rule in self.rules:
                if rule.when is not None and rule.roles_of(StepOutline(path, shown))[1]:
                    self._ask_of(rule.when, cell)
        elif name:
            self.containers.add(cells)
        number = cell.number if cell is not None else None
        if not getattr(effect, "enabled", True):
            return Off(path, shown, number)
        inner = place.but(names=names, cells=cells)
        absorbs = getattr(effect, "on_error", "fail") != "fail"
        retries = getattr(effect, "retries", None)
        attempts = max(1, retries.max_attempts) if retries is not None else 1

        if isinstance(effect, DynamicDefinition):
            return self.dynamic(effect, path, shown, inner)
        if isinstance(effect, ConditionalDefinition):
            return self.conditional(effect, path, shown, inner)
        if isinstance(effect, LoopDefinition):
            return self.loop(effect, path, shown, inner)
        if isinstance(effect, ReflectorDefinition):
            return Open(path, shown, "a model writes its steps during the run", number)
        if isinstance(effect, ReportDefinition) or cell is None:
            return StepOutline(path, shown, can_fail=False)
        if isinstance(effect, UseDefinition):
            return self.use(effect, path, shown, inner, cell, attempts, absorbs)
        if isinstance(effect, YieldDefinition):
            fixed = "{{" not in effect.template
            values: list[Any] | None = [effect.template] if fixed else None
            cell.is_text = cell.is_readable = True
            answers = self.answers(cell, values, None, "")
            return StepOutline(path, shown, answers, number, 1, not fixed, absorbs)
        if isinstance(effect, PromptDefinition):
            if self.prompts_can_plan:
                why = "a model can take it apart into steps of its own during the run"
                return Open(path, shown, why, number, absorbs)
            is_bool = effect.prompt_type == "boolean"
            cell.is_text = effect.prompt_type == "text"
            cell.is_readable = cell.is_text or is_bool
            answers = self.answers(
                cell, [True, False] if is_bool else None, None, "the model says" if is_bool else ""
            )
            return StepOutline(path, shown, answers, number, attempts, True, absorbs)
        assert isinstance(effect, ToolDefinition)
        if effect.expect is not None and effect.expect.mode == "cel":
            self._ask_of(effect.expect.expr or "", cell)
        options = _options(effect)
        cell.is_text = _gives_text(effect)
        cell.is_readable = cell.is_text or options is not None
        said = "somebody answers" if options is not None else ""
        answers = self.answers(cell, options, effect.expect, said)
        if effect.provider == "ask":
            attempts = 1
        return StepOutline(path, shown, answers, number, attempts, True, absorbs)

    def dynamic(self, effect: DynamicDefinition, path: str, shown: str, place: _Place) -> Group:
        steps = self.group(effect.effects, place)
        cleanup = self.group(effect.finally_effects, place)
        at_once = 0
        if effect.flow == "tree":
            at_once = max(1, effect.max_concurrency or _MANY)
        return Group(
            path, shown, steps, cleanup, at_once, effect.stop_on_error, effect.on_error != "fail"
        )

    def _decides(
        self, mode: str, expr: str | None, strict: bool, place: _Place
    ) -> Condition:
        if mode == "cel":
            return self.condition(expr or "", strict, place)
        return Condition(True, (), lambda _: frozenset({"yes", "no", "fails"}))

    def conditional(
        self, effect: ConditionalDefinition, path: str, shown: str, place: _Place
    ) -> If:
        # The condition is read before the `if` has anything of its own.
        condition = self._decides(
            effect.condition.mode, effect.condition.expr, effect.condition.strict, place
        )
        branches = []
        for steps in (effect.then_effects, effect.else_effects):
            frame = (region_effect_names(steps), place.cells)
            branches.append(self.group(steps, place.but(frames=(frame, *place.frames))))
        return If(path, shown, condition, branches[0], branches[1], effect.on_error)

    def loop(self, effect: LoopDefinition, path: str, shown: str, place: _Place) -> Loop:
        is_named = bool(path)
        cells = (*place.cells, _PASS) if is_named else place.cells
        inner = place.but(
            cells=cells,
            frames=((region_effect_names(effect.body), cells), *place.frames),
            open_loops=(*place.open_loops, cells) if is_named else place.open_loops,
            in_unnamed=not is_named,
        )
        body = self.group(effect.body, inner)
        condition, items, too_long = None, None, False
        most = effect.max_iterations
        if effect.while_def is not None:
            by = effect.while_def
            condition = self._decides(by.mode, by.expr, by.strict, inner)
        elif effect.each_def is not None:
            items = place.lists.get(effect.each_def.in_path)
            if most is not None and not effect.each_def.truncate:
                too_long = items is None or items > most
            if items is not None and most is not None:
                items = min(items, most)
        at_once = max(1, effect.max_concurrency or _MANY) if effect.flow == "tree" else 0
        direct = {(*cells, name) for name in region_effect_names(effect.body)}
        own = {
            path: cell.number for path, cell in self.cells.items()
            if path[: len(cells)] == cells and path[len(cells) : len(cells) + 1]
            and path[len(cells)] in region_effect_names(effect.body)
        }  # fmt: skip
        return Loop(
            path, shown, body, condition, items, too_long, effect.min_iterations, most,
            effect.on_error, at_once, tuple(own.values()), is_named,
            tuple(number for path, number in own.items() if path not in direct),
            place.in_unnamed,
        )  # fmt: skip

    def use(
        self, effect: UseDefinition, path: str, shown: str, place: _Place,
        cell: _Cell, attempts: int, absorbs: bool,
    ) -> Effect:  # fmt: skip
        found = self._child(effect, place)
        if isinstance(found, str):
            return Open(path, shown, found, cell.number, absorbs)
        (child, plain_inputs), folder, came_in, around = found
        if effect.expect is not None and effect.expect.mode == "cel":
            self._ask_of(effect.expect.expr or "", cell)
        cells = (*place.cells, _CHILD)
        names = region_effect_names(child.effects) | region_effect_names(child.finally_effects)
        inner = _Place(
            place.names, cells, ((names, cells),), (), False, folder, came_in, around,
            {
                f"input.{name}": len(value)
                for name, value in (effect.inputs or {}).items()
                if isinstance(value, list)
            },
            plain_inputs,
        )  # fmt: skip
        group = self.dynamic(child, "", shown, inner)
        own = tuple(c.number for p, c in self.cells.items() if p[: len(cells)] == cells)
        answers = self.answers(cell, None, effect.expect, "")
        return UseOutline(path, shown, group, answers, cell.number, attempts, absorbs, own)

    def _child(self, effect: UseDefinition, place: _Place) -> Any:
        """The document that *effect* runs, compiled, with the place of what is in it;
        or why nobody knows it before a run."""
        from .compiler import compile_orchestration
        from .cycle_check import _parse_inline, follow_use, load_orch

        during = "what it runs is only known during the run"
        if effect.force_generated:
            return "a model writes its document during the run"
        if effect.inline is not None or effect.inline_document is not None:
            text = effect.inline
            doc = effect.inline_document
            if doc is None:
                doc = None if text is None or "{{" in text else _parse_inline(text)
            if doc is None or "{{" in (text or ""):
                return during
            where: tuple[Path | None, Path | None, tuple[Path, ...]] = (
                place.folder, place.came_in, place.around,
            )  # fmt: skip
            key: Any = id(effect)
        else:
            kinds = (("ref", effect.ref), ("path", effect.path), ("orchestration", effect.orchestration))
            kind, value = next(((k, v) for k, v in kinds if v), ("", ""))
            if not value or "{{" in value:
                return during
            found = follow_use(
                kind, value.strip(), parent_dir=place.folder, came_in=place.came_in,
                registry=self.registry, runtime=self.runtime,
            )  # fmt: skip
            if found is None or found.outside or found.path in place.around:
                return "its document can't be read before the run"
            doc = load_orch(found.named, file_cache=self.file_cache)
            where = (found.path.parent, found.came_in, (*place.around, found.path))
            key = found.path
        if key not in self._children:
            from ..cli.library_sources import child_confinement_root

            # A document in another one has no folder of its own for the file of a prompt.
            folder = where[0] if effect.inline is None and effect.inline_document is None else None
            try:
                root = folder and child_confinement_root(
                    folder, runtime=self.runtime, came_in=where[1]
                )
                made = compile_orchestration(
                    orch=doc or {}, document_dir=folder, confinement_root=root,
                    trusted=True, file_cache=self.file_cache,
                )  # fmt: skip
                self._children[key] = made, _plain_inputs(doc or {})
            except Exception:
                # It can't run either. That is for another check to say.
                self._children[key] = "its document can't be read before the run"
        child = self._children[key]
        return child if isinstance(child, str) else (child, *where)


def _as_written(value: Any) -> str:
    return value if isinstance(value, str) else json.dumps(value, default=str)


def _gives_text(effect: ToolDefinition) -> bool:
    """Whether the value of a tool can only be a text, or null."""
    params = effect.params or {}
    if effect.params_json:
        return False
    if effect.provider == "shell":
        return "parse" not in params
    options = params.get("options")
    if options is not None and not (
        isinstance(options, list)
        and all(isinstance(each.get("value") if isinstance(each, dict) else each, str) for each in options)
    ):  # fmt: skip
        return False
    return effect.provider == "ask" and "question" in params and (
        params.get("type", "string") == "string" and "fields" not in params
    )  # fmt: skip


def _plain_inputs(document: Mapping[str, Any]) -> frozenset[str]:
    """The inputs of *document* that a run refuses if they aren't a text, or a boolean."""
    interface = document.get("interface")
    inputs = interface.get("inputs") if isinstance(interface, Mapping) else None
    return frozenset(
        name
        for name, one in (inputs.items() if isinstance(inputs, Mapping) else ())
        if isinstance(one, Mapping) and one.get("type") in ("string", "boolean")
    )


def _options(effect: ToolDefinition) -> list[Any] | None:
    """What a question can only be answered with."""
    params = effect.params or {}
    options = params.get("options")
    if effect.provider != "ask" or effect.params_json or not isinstance(options, list):
        return None
    if params.get("other") or params.get("required") is False or params.get("type") == "array":
        return None
    values = [each.get("value") if isinstance(each, Mapping) else each for each in options]
    if not values or any(each is None or "{{" in str(each) for each in values):
        return None
    return values


def _outline(
    root: DynamicDefinition,
    rules: Sequence[Mapping[str, Any]],
    *,
    root_path: Document | None,
    interface: Mapping[str, Any] | None = None,
    runtime: dict[str, Any] | None = None,
    came_in: Path | None = None,
    registry: LibraryRegistry | None = None,
    file_cache: dict[Path, bytes] | None = None,
) -> tuple[Group, list[Rule], _Builder]:
    """The outline of the compiled document *root*, and its *rules*, which are
    those of ``rules:`` and name steps that are there."""
    from ..cli.library_sources import LibrarySourceError
    from .cycle_check import _start
    from .library_ref import build_registry

    try:
        registry = registry or build_registry(runtime)
    except LibrarySourceError:
        pass  # Where it matters, another check says it.
    folder, came_in = _start(root_path, came_in, registry=registry, runtime=runtime)
    made: list[Rule] = []
    builder = _Builder(made, runtime, registry, file_cache)

    def met(when: str) -> Callable[[int | None, int], frozenset[bool]]:
        by_number = {cell.number: cell for cell in builder.cells.values()}
        seen: dict[tuple[int | None, int], frozenset[bool]] = {}

        def says(cell: int | None, value: int) -> frozenset[bool]:
            if (cell, value) not in seen:
                one = by_number.get(cell) if cell is not None else None
                seen[cell, value] = builder.says(when, one, value)
            return seen[cell, value]

        return says

    for rule in rules:
        keys = ("only_after", "when", "at_most", "always_after")
        made.append(Rule(rule["step"], **{key: rule[key] for key in keys if key in rule}))
    names = region_effect_names(root.effects) | region_effect_names(root.finally_effects)
    place = _Place(
        frames=((names, ()),), folder=folder, came_in=came_in,
        plain_inputs=_plain_inputs({"interface": interface}),
    )  # fmt: skip
    # First to know which steps there are, then with what each value is compared: a
    # condition can read a step that stands further down.
    for _ in range(3):
        for cell in builder.cells.values():
            cell.start_again()
        group = builder.dynamic(root, "", "the document", place)
    return group, [
        Rule(r.step, r.only_after, r.when, r.at_most, r.always_after, met(r.when))
        if r.when is not None
        else r
        for r in made
    ], builder


def document_outline(
    root: DynamicDefinition, rules: Sequence[Mapping[str, Any]], **where: Any
) -> tuple[Group, list[Rule]]:
    return _outline(root, rules, **where)[:2]
