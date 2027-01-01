"""The outline of a compiled document for the proof of its ``rules:`` (#1318):
``circuitry.rules`` knows steps, values and conditions, and this module knows what the
engine makes of them.

A condition is taken apart at its ``&&``, ``||`` and ``!``. A part that compares the
value of a step with a fixed value is followed: a step's value then counts as one of
those that it is compared with, or as something else. All other parts can turn out
either way. What the whole condition gives is asked of the engine's own evaluator.
"""

from __future__ import annotations

from collections.abc import Callable, Mapping, Sequence
from dataclasses import dataclass, field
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
_EITHER = frozenset({True, False})
#: A condition with more parts that can turn out either way isn't followed.
_MOST_PARTS = 6
_MOST_VALUES = 400


# -- a CEL expression, taken apart ---------------------------------------------------


@dataclass(frozen=True)
class _Part:
    """One part of an expression: ``<path> == <literal>``, or anything else."""

    path: tuple[str, ...] = ()
    #: With the literal: `{} == 'refund'`.
    compares: str = ""
    literal: Any = None


class _Expression:
    """An expression as its parts, and the text that puts their results together."""

    def __init__(self, expr: str) -> None:
        self.parts: list[_Part] = []
        tree = cel_eval._compile(expr).runner.ast
        self.shape = self._shape(tree)
        self._known: dict[tuple[Any, ...], bool | str] = {}

    def _shape(self, node: Any) -> str:
        node = cel_eval.inner_node(node)
        kind = str(getattr(node, "data", ""))
        inner = getattr(node, "children", [])
        if kind in ("conditionalor", "conditionaland") and len(inner) == 2:
            sign = "||" if kind == "conditionalor" else "&&"
            return f"({self._shape(inner[0])} {sign} {self._shape(inner[1])})"
        if kind == "unary" and len(inner) == 2 and str(inner[0].data) == "unary_not":
            return f"!({self._shape(inner[1])})"
        self.parts.append(self._comparison(node, kind, inner) or _Part())
        return f"{{{len(self.parts) - 1}}}"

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

    def result(self, parts: Sequence[bool | str]) -> bool | str:
        """What the whole gives, if these are the results of its parts."""
        key = tuple(parts)
        if key not in self._known:
            texts = ["(1/0 == 1)" if each == "fails" else f"state.a{n}" for n, each in enumerate(key)]
            there = {f"a{n}": each for n, each in enumerate(key) if isinstance(each, bool)}
            self._known[key] = cel_eval.outcome_before_a_run(self.shape.format(*texts), there)
        return self._known[key]

    def results(self, parts: Sequence[frozenset[bool | str]]) -> frozenset[bool | str]:
        if sum(len(each) > 1 for each in parts) > _MOST_PARTS:
            return frozenset({True, False, "unset", "fails"})
        return frozenset(self.result(each) for each in product(*parts))


# -- values -------------------------------------------------------------------------


@dataclass
class _Cell:
    """The value of a step, as far as the document compares it with something."""

    number: int
    #: What it is compared with: the field, and the comparison.
    questions: dict[tuple[tuple[str, ...], str], Any] = field(default_factory=dict)
    values: list[Any] = field(default_factory=list)
    _known: dict[Any, int] = field(default_factory=dict)
    is_followed: bool = True

    def ask(self, fields: tuple[str, ...], compares: str, literal: Any) -> None:
        self.questions.setdefault((fields, compares), literal)

    def answers(self, value: Any) -> tuple[Any, ...]:
        return tuple(_answer(value, *question) for question in self.questions)

    def kind_of(self, value: Any) -> int:
        """The number of the values that every comparison answers like *value*."""
        answers = self.answers(value)
        if answers not in self._known:
            self._known[answers] = len(self.values)
            self.values.append(value)
        return self._known[answers]

    def candidates(self) -> list[Any]:
        """A value of each kind that can matter."""
        plain = [literal for (fields, _), literal in self.questions.items() if not fields]
        by_field: dict[tuple[str, ...], list[Any]] = {}
        for (fields, _), literal in self.questions.items():
            if fields:
                by_field.setdefault(fields, [_ABSENT, None, _OTHER_TEXT]).append(literal)
        maps: list[Any] = []
        count = 1
        for values in by_field.values():
            count *= len(values)
        if by_field and count <= _MOST_VALUES:
            for chosen in product(*by_field.values()):
                made = _made(dict(zip(by_field, chosen, strict=True)))
                if made is not None:
                    maps.append(made)
        elif by_field:
            self.is_followed = False
        return [*plain, *maps, _OTHER_TEXT, 0.123456789, True, False, None, [], {}]


def _made(fields: dict[tuple[str, ...], Any]) -> dict[str, Any] | None:
    """A mapping with these *fields*, or None if there is none."""
    made: dict[str, Any] = {}
    for path, value in fields.items():
        if value is _ABSENT:
            continue
        inner = made
        for name in path[:-1]:
            inner = inner.setdefault(name, {})
            if not isinstance(inner, dict):
                return None
        if path[-1] in inner:
            return None
        inner[path[-1]] = value
    return made


def _answer(value: Any, fields: tuple[str, ...], compares: str) -> bool | str:
    """What ``state.<step>.value<fields> <compares>`` gives for *value*."""
    there = {} if value is _ABSENT else {"step": {"value": value}}
    return cel_eval.outcome_before_a_run(
        f"{'.'.join(('state', 'step', 'value', *fields))} {compares}", there
    )


_UNSURE: frozenset[bool | str] = frozenset({True, False, "unset"})
_ANYTHING: frozenset[bool | str] = frozenset({True, False, "unset", "fails"})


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

    def condition(self, expr: str, strict: bool, place: _Place) -> Condition:
        expression = self.expression(expr)
        read: list[tuple[_Cell, tuple[str, ...], str] | None] = []
        cells: list[int] = []
        for part in expression.parts:
            found = self._find(part.path, place) if part.path else None
            if found is None:
                read.append(None)
                continue
            found[0].ask(found[1], part.compares, part.literal)
            read.append((found[0], found[1], part.compares))
            if found[0].number not in cells:
                cells.append(found[0].number)

        def outcomes(values: tuple[int, ...]) -> frozenset[str]:
            now = dict(zip(cells, values, strict=True))
            parts = []
            for part, known in zip(expression.parts, read, strict=True):
                if known is None:
                    is_sure = part.path[:1] == ("state",)
                    parts.append(_UNSURE if is_sure else _ANYTHING)
                    continue
                cell, fields, compares = known
                value = now[cell.number]
                if value == UNKNOWN or not cell.is_followed:
                    parts.append(_UNSURE)
                else:
                    there = _ABSENT if value == UNSET else cell.values[value]
                    parts.append(frozenset({_answer(there, fields, compares)}))
            as_word = {True: "yes", False: "no", "unset": "fails" if strict else "no"}
            return frozenset(as_word.get(each, "fails") for each in expression.results(parts))

        seen: dict[tuple[int, ...], frozenset[str]] = {}

        def remembered(values: tuple[int, ...]) -> frozenset[str]:
            if values not in seen:
                seen[values] = outcomes(values)
            return seen[values]

        return Condition(False, tuple(cells), remembered)

    def says(self, expr: str, cell: _Cell | None, value: int, root: str = "value") -> frozenset[bool]:
        """What an expression about ``value`` says of one of the values of *cell*."""
        expression = self.expression(expr)
        parts = []
        for part in expression.parts:
            if part.path[:1] != (root,) or cell is None or not cell.is_followed or value < 0:
                parts.append(_ANYTHING)
            else:
                said = _answer(cell.values[value], part.path[1:], part.compares)
                parts.append(frozenset({"fails" if said == "unset" else said}))
        return frozenset(each is True for each in expression.results(parts))

    def _ask_of(self, expr: str, cell: _Cell) -> None:
        for part in self.expression(expr).parts:
            if part.path[:1] == ("value",):
                cell.ask(part.path[1:], part.compares, part.literal)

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
                words = f"{said}: {value}"
            elif cell.questions and not isinstance(value, (dict, list)):
                known = value != _OTHER_TEXT and value in cell.questions.values()
                words = f"gives {value}" if known else "gives something else"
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
            answers = self.answers(cell, values, None, "")
            return StepOutline(path, shown, answers, number, 1, not fixed, absorbs)
        if isinstance(effect, PromptDefinition):
            if self.prompts_can_plan:
                why = "a model can take it apart into steps of its own during the run"
                return Open(path, shown, why, number, absorbs)
            is_bool = effect.prompt_type == "boolean"
            answers = self.answers(
                cell, [True, False] if is_bool else None, None, "the model says" if is_bool else ""
            )
            return StepOutline(path, shown, answers, number, attempts, True, absorbs)
        assert isinstance(effect, ToolDefinition)
        if effect.expect is not None and effect.expect.mode == "cel":
            self._ask_of(effect.expect.expr or "", cell)
        options = _options(effect)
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
        child, folder, came_in, around = found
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
                self._children[key] = compile_orchestration(
                    orch=doc or {}, document_dir=folder, confinement_root=root,
                    trusted=True, file_cache=self.file_cache,
                )  # fmt: skip
            except Exception:
                # It can't run either. That is for another check to say.
                self._children[key] = "its document can't be read before the run"
        made = self._children[key]
        return made if isinstance(made, str) else (made, *where)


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
    place = _Place(frames=((names, ()),), folder=folder, came_in=came_in)
    # First to know which steps there are, then with what each value is compared: a
    # condition can read a step that stands further down.
    for _ in range(3):
        for cell in builder.cells.values():
            cell.values.clear()
            cell._known.clear()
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
